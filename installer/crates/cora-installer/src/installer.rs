use anyhow::{anyhow, Context, Result};
use cora_crypto::{
    get_disk_device_info, get_pc_device_info, open_license, seal_license, sha256_file, BindMode,
    DeviceInfo, LicensePayload,
};
use reqwest::blocking::Client;
use reqwest::header::{RANGE, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

const EXT_VERSION: &str = "1.0.3";
const REPO_ZIP_URL: &str = "https://github.com/skrifna4-lab/cora-local/archive/refs/heads/main.zip";
const VSCODE_URL: &str = "https://code.visualstudio.com/sha/download?build=stable&os=win32-x64-archive";
const LLAMA_RELEASE_API: &str = "https://api.github.com/repos/ggml-org/llama.cpp/releases/latest";
const QWEN_URL: &str =
    "https://huggingface.co/Qwen/Qwen3-4B-GGUF/resolve/main/Qwen3-4B-Q4_K_M.gguf";
const QWEN_EXPECTED_BYTES: u64 = 2_497_280_256;
const MAX_DOWNLOAD_RETRIES: u32 = 8;

const CORA_EXE_BYTES: &[u8] = include_bytes!("../embedded/Cora.exe");

#[derive(Debug, Clone, Serialize)]
pub struct InstallEvent {
    pub screen: String, // progress | done | error
    pub stage: u8,
    pub video: String,
    pub subtitle: String,
    pub title: String,
    pub detail: String,
    pub percent: f32,
    pub speed: String,
    pub code_line: Option<String>,
    pub device_summary: String,
    pub resolved_dest: String,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

pub fn resolve_install_root(selected: &Path) -> PathBuf {
    let raw = selected.to_string_lossy();
    let trimmed = raw.trim().trim_end_matches(['\\', '/']);
    let base = if trimmed.len() == 2 && trimmed.ends_with(':') {
        PathBuf::from(format!("{trimmed}\\"))
    } else if trimmed.is_empty() {
        PathBuf::from("C:\\")
    } else {
        PathBuf::from(trimmed)
    };

    let already_cora = base
        .file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("cora"))
        .unwrap_or(false);
    if already_cora {
        base
    } else {
        base.join("Cora")
    }
}

fn timestamp_iso_approx() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix-{secs}")
}

pub fn inspect_target_device(dest: &Path, mode: BindMode) -> Result<DeviceInfo> {
    match mode {
        BindMode::Pc => get_pc_device_info(),
        BindMode::Usb => get_disk_device_info(dest),
    }
}

pub fn seal_cora_license(dest: &Path, mode: BindMode) -> Result<DeviceInfo> {
    let info = inspect_target_device(dest, mode)?;
    if mode == BindMode::Usb && !info.is_removable {
        return Err(anyhow!(
            "La unidad {} no es un USB o disco externo removible ({}). Elige un USB o usa modo PC.",
            info.drive_letter.as_deref().unwrap_or("?"),
            info.label
        ));
    }

    let vsix_path = dest
        .join("cora")
        .join(format!("cora-local-{EXT_VERSION}.vsix"));
    let vsix_sha = if vsix_path.is_file() {
        sha256_file(&vsix_path)?
    } else {
        "none".to_string()
    };

    let payload = LicensePayload {
        mode: mode.as_str().to_string(),
        device_label: info.label.clone(),
        installed_at: timestamp_iso_approx(),
        vsix_sha256: vsix_sha,
        version: EXT_VERSION.to_string(),
    };

    let sealed = seal_license(mode, &info.fingerprint, &payload)?;
    let lic_path = dest.join("cora").join("licencia.enc");
    if let Some(parent) = lic_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&lic_path, &sealed).with_context(|| format!("Escribiendo {}", lic_path.display()))?;

    let verify_bytes = fs::read(&lic_path)?;
    let _ = open_license(&verify_bytes, |m| {
        let check = inspect_target_device(dest, m)?;
        Ok(check.fingerprint)
    })?;

    Ok(info)
}

pub fn deploy_cora_exe(dest: &Path) -> Result<()> {
    let exe_path = dest.join("Cora.exe");
    fs::write(&exe_path, CORA_EXE_BYTES)
        .with_context(|| format!("Escribiendo {}", exe_path.display()))?;
    let _ = fs::remove_file(dest.join("cora.bat"));
    let _ = fs::remove_file(dest.join("cora").join("iniciar.ps1"));
    Ok(())
}

pub fn seal_only_cli(dest: &Path, mode: BindMode, password: &str) -> Result<DeviceInfo> {
    if !cora_crypto::verify_password(password) {
        return Err(anyhow!("Clave de acceso incorrecta."));
    }
    deploy_cora_exe(dest)?;
    seal_cora_license(dest, mode)
}

fn format_eta(secs: u64) -> String {
    if secs >= 3600 {
        format!("~{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("~{}m {}s", secs / 60, secs % 60)
    } else {
        format!("~{}s", secs)
    }
}

fn download_resumable_once<F>(
    client: &Client,
    url: &str,
    part_path: &Path,
    expected_exact: Option<u64>,
    pct_start: f32,
    pct_end: f32,
    on_tick: &mut F,
) -> Result<()>
where
    F: FnMut(f32, String, Option<String>),
{
    if let Some(parent) = part_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let existing_len = if part_path.is_file() {
        fs::metadata(part_path).map(|m| m.len()).unwrap_or(0)
    } else {
        0
    };

    if let Some(exp) = expected_exact {
        if existing_len == exp {
            on_tick(pct_end, "Descarga previa verificada".into(), None);
            return Ok(());
        }
        if existing_len > exp {
            let _ = fs::remove_file(part_path);
        }
    }

    let existing_len = if part_path.is_file() {
        fs::metadata(part_path).map(|m| m.len()).unwrap_or(0)
    } else {
        0
    };

    let mut req = client.get(url).header(USER_AGENT, "Cora-Installer/1.0.3");
    if existing_len > 0 {
        req = req.header(RANGE, format!("bytes={existing_len}-"));
    }

    let mut resp = req.send().with_context(|| format!("Conectando con {url}"))?;
    let status = resp.status().as_u16();
    if status == 416 && existing_len > 0 {
        on_tick(pct_end, "Archivo ya descargado".into(), None);
        return Ok(());
    }
    if !resp.status().is_success() {
        return Err(anyhow!("HTTP {status} descargando {url}"));
    }

    let (mut file, mut downloaded, total_bytes) = if status == 206 && existing_len > 0 {
        let remain = resp.content_length().unwrap_or(0);
        let mut f = OpenOptions::new().write(true).open(part_path)?;
        f.seek(SeekFrom::End(0))?;
        on_tick(
            pct_start,
            format!("Reanudando desde {:.1} MB...", existing_len as f32 / (1024.0 * 1024.0)),
            Some(format!("> Reanudando descarga desde {:.1} MB (HTTP 206)", existing_len as f32 / (1024.0 * 1024.0))),
        );
        (f, existing_len, if remain > 0 { existing_len + remain } else { expected_exact.unwrap_or(0) })
    } else {
        let total = resp.content_length().or(expected_exact).unwrap_or(0);
        let f = File::create(part_path)?;
        (f, 0u64, total)
    };

    let mut buf = vec![0u8; 65536];
    let t0 = Instant::now();
    let mut last_ui = Instant::now();
    let start_offset = downloaded;

    loop {
        let n = resp.read(&mut buf).context("Leyendo flujo de red")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        downloaded += n as u64;

        if last_ui.elapsed() >= Duration::from_millis(180) {
            let elapsed = t0.elapsed().as_secs_f32().max(0.2);
            let mb_sec = ((downloaded - start_offset) as f32 / (1024.0 * 1024.0)) / elapsed;
            let dl_mb = downloaded as f32 / (1024.0 * 1024.0);
            let pct = if total_bytes > 0 {
                let frac = (downloaded as f32 / total_bytes as f32).clamp(0.0, 1.0);
                pct_start + (pct_end - pct_start) * frac
            } else {
                (pct_start + pct_end) * 0.5
            };
            let speed_txt = if total_bytes > 0 {
                let tot_mb = total_bytes as f32 / (1024.0 * 1024.0);
                let eta_txt = if mb_sec > 0.05 && total_bytes > downloaded {
                    let rem_mb = (total_bytes - downloaded) as f32 / (1024.0 * 1024.0);
                    format!(" · {}", format_eta((rem_mb / mb_sec) as u64))
                } else {
                    String::new()
                };
                format!("{mb_sec:.1} MB/s · {dl_mb:.1}/{tot_mb:.1} MB{eta_txt}")
            } else {
                format!("{mb_sec:.1} MB/s · {dl_mb:.1} MB")
            };
            on_tick(pct, speed_txt, None);
            last_ui = Instant::now();
        }
    }
    file.flush()?;
    if total_bytes > 0 && downloaded < total_bytes {
        return Err(anyhow!(
            "Descarga cortada ({downloaded}/{total_bytes} bytes)."
        ));
    }
    on_tick(pct_end, "Descarga completa".into(), None);
    Ok(())
}

fn download_resilient<F>(
    client: &Client,
    url: &str,
    final_path: &Path,
    part_path: &Path,
    expected_exact: Option<u64>,
    verify_zip: bool,
    pct_start: f32,
    pct_end: f32,
    mut on_tick: F,
) -> Result<()>
where
    F: FnMut(f32, String, Option<String>),
{
    for attempt in 1..=MAX_DOWNLOAD_RETRIES {
        match download_resumable_once(
            client,
            url,
            part_path,
            expected_exact,
            pct_start,
            pct_end,
            &mut on_tick,
        ) {
            Ok(()) => {
                if verify_zip {
                    let check = File::open(part_path)
                        .ok()
                        .and_then(|f| ZipArchive::new(f).ok())
                        .is_some();
                    if !check {
                        let _ = fs::remove_file(part_path);
                        on_tick(
                            pct_start,
                            format!("ZIP danado; reintentando ({attempt}/{MAX_DOWNLOAD_RETRIES})..."),
                            Some(format!("> ZIP corrupto detectado, reintentando descarga limpia ({attempt}/{MAX_DOWNLOAD_RETRIES})")),
                        );
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                }
                if let Some(exp) = expected_exact {
                    let len = fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
                    if len != exp {
                        let _ = fs::remove_file(part_path);
                        return Err(anyhow!("Tamano invalido ({len} vs {exp} bytes)."));
                    }
                }
                if final_path.exists() {
                    let _ = fs::remove_file(final_path);
                }
                fs::rename(part_path, final_path)?;
                return Ok(());
            }
            Err(err) => {
                if attempt == MAX_DOWNLOAD_RETRIES {
                    return Err(err);
                }
                let mb_done = fs::metadata(part_path)
                    .map(|m| m.len() as f32 / (1024.0 * 1024.0))
                    .unwrap_or(0.0);
                let wait_s = (attempt * 2).min(12) as u64;
                on_tick(
                    pct_start,
                    format!("Reintentando ({attempt}/{MAX_DOWNLOAD_RETRIES}) desde {mb_done:.1} MB..."),
                    Some(format!("> Conexion interrumpida ({err}). Reintento {attempt}/{MAX_DOWNLOAD_RETRIES} en {wait_s}s...")),
                );
                std::thread::sleep(Duration::from_secs(wait_s));
            }
        }
    }
    Err(anyhow!("Se agotaron los reintentos de descarga."))
}

fn extract_zip_all(zip_path: &Path, dest_dir: &Path) -> Result<()> {
    let file = File::open(zip_path).with_context(|| format!("Abriendo {}", zip_path.display()))?;
    let mut archive = ZipArchive::new(file).context("Leyendo archivo ZIP")?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let out_path = dest_dir.join(enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out = File::create(&out_path)?;
            std::io::copy(&mut entry, &mut out)?;
        }
    }
    Ok(())
}

fn encode_file_uri_path(win_path: &str) -> String {
    let slash = win_path.replace('\\', "/");
    let mut chars = slash.chars();
    let mut out = String::with_capacity(slash.len() + 16);
    if let (Some(drive), Some(':')) = (chars.next(), chars.next()) {
        out.push(drive.to_ascii_lowercase());
        out.push_str("%3A");
    } else {
        return slash
            .replace('%', "%25")
            .replace(' ', "%20")
            .replace('#', "%23")
            .replace('?', "%3F");
    }
    for ch in chars {
        match ch {
            '%' => out.push_str("%25"),
            ' ' => out.push_str("%20"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            _ => out.push(ch),
        }
    }
    out
}

fn repair_extensions_json(ext_dir: &Path) -> Result<()> {
    let manifest = ext_dir.join("extensions.json");
    if !manifest.is_file() {
        return Ok(());
    }
    let raw = fs::read_to_string(&manifest)?;
    let clean = raw.trim_start_matches('\u{feff}').trim();
    if clean.is_empty() {
        return Ok(());
    }
    let entries: Vec<Value> = serde_json::from_str(clean).unwrap_or_default();
    let mut fixed = Vec::new();
    for mut entry in entries {
        let Some(rel) = entry
            .get("relativeLocation")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
        else {
            continue;
        };
        let folder = ext_dir.join(&rel);
        if !folder.is_dir() {
            continue;
        }
        let fs_path = folder.to_string_lossy().replace('/', "\\");
        let unix_path = format!("/{}", fs_path.replace('\\', "/"));
        let external = format!("file:///{}", encode_file_uri_path(&fs_path));
        if let Some(obj) = entry.as_object_mut() {
            obj.insert(
                "location".into(),
                json!({
                    "$mid": 1,
                    "fsPath": fs_path,
                    "_sep": 1,
                    "external": external,
                    "path": unix_path,
                    "scheme": "file"
                }),
            );
        }
        fixed.push(entry);
    }
    fs::write(&manifest, serde_json::to_string(&fixed)?)?;
    Ok(())
}

pub fn install_vsix_native(vsix_path: &Path, ext_dir: &Path) -> Result<()> {
    let target_rel = format!("usb-local.cora-local-{EXT_VERSION}");
    let target_dir = ext_dir.join(&target_rel);

    if let Ok(rd) = fs::read_dir(ext_dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with("usb-local.cora-local-") && ent.path().is_dir() {
                let _ = fs::remove_dir_all(ent.path());
            }
        }
    }
    fs::create_dir_all(&target_dir)?;

    let file = File::open(vsix_path).with_context(|| format!("Abriendo {}", vsix_path.display()))?;
    let mut archive = ZipArchive::new(file).context("Leyendo paquete VSIX como ZIP")?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let rel_str = enclosed.to_string_lossy().replace('\\', "/");
        let out_rel = if rel_str == "extension.vsixmanifest" {
            PathBuf::from(".vsixmanifest")
        } else if let Some(sub) = rel_str.strip_prefix("extension/") {
            if sub.is_empty() || entry.is_dir() {
                continue;
            }
            PathBuf::from(sub.replace('/', "\\"))
        } else {
            continue;
        };

        let out_path = target_dir.join(out_rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out)?;
    }

    let manifest = ext_dir.join("extensions.json");
    let mut entries: Vec<Value> = if manifest.is_file() {
        let raw = fs::read_to_string(&manifest).unwrap_or_default();
        let clean = raw.trim_start_matches('\u{feff}').trim();
        if clean.is_empty() {
            Vec::new()
        } else {
            serde_json::from_str(clean).unwrap_or_default()
        }
    } else {
        Vec::new()
    };

    entries.retain(|e| {
        e.pointer("/identifier/id")
            .and_then(|v| v.as_str())
            .map(|id| !id.eq_ignore_ascii_case("usb-local.cora-local"))
            .unwrap_or(true)
    });

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    entries.push(json!({
        "identifier": { "id": "usb-local.cora-local" },
        "version": EXT_VERSION,
        "relativeLocation": target_rel,
        "metadata": {
            "isApplicationScoped": false,
            "isMachineScoped": false,
            "isBuiltin": false,
            "installedTimestamp": ts,
            "pinned": true,
            "source": "vsix"
        }
    }));

    fs::write(&manifest, serde_json::to_string(&entries)?)?;
    repair_extensions_json(ext_dir)
}

pub fn run_full_install<F>(selected_dest: PathBuf, mode: BindMode, mut emit: F) -> Result<DeviceInfo>
where
    F: FnMut(InstallEvent),
{
    let dest = resolve_install_root(&selected_dest);
    let dest_str = dest.to_string_lossy().to_string();

    let client = Client::builder()
        .timeout(None)
        .connect_timeout(Duration::from_secs(25))
        .tcp_keepalive(Some(Duration::from_secs(15)))
        .build()?;

    let dl_dir = dest.join("cora").join(".descargas");
    fs::create_dir_all(&dl_dir)?;

    let make_ev = |stage: u8,
                   video: &str,
                   subtitle: &str,
                   title: &str,
                   detail: &str,
                   percent: f32,
                   speed: &str,
                   code_line: Option<String>| InstallEvent {
        screen: "progress".into(),
        stage,
        video: video.to_string(),
        subtitle: subtitle.to_string(),
        title: title.to_string(),
        detail: detail.to_string(),
        percent,
        speed: speed.to_string(),
        code_line,
        device_summary: String::new(),
        resolved_dest: dest_str.clone(),
    };

    // STAGE 1: Repo + Folders
    emit(make_ev(
        1,
        "02_preparando.webm",
        "Perfecto, clave verificada. Creando carpeta Cora y descargando base desde GitHub...",
        "PREPARANDO CARPETA CORA Y REPOSITORIO",
        &format!("Carpeta unica: {dest_str}"),
        3.0,
        "Conectando a GitHub...",
        Some(format!("mkdir -p {dest_str}\\{{cora,ia\\modelos,VSCode\\data,proyectos}}")),
    ));

    for sub in [
        "cora\\extension-src",
        "ia\\modelos",
        "VSCode\\data\\user-data\\User",
        "VSCode\\data\\extensions",
        "VSCode\\data\\tmp",
        "proyectos\\.github",
    ] {
        fs::create_dir_all(dest.join(sub))?;
    }

    let repo_zip = dl_dir.join("cora-repo.zip");
    let repo_part = dl_dir.join("cora-repo.zip.part");
    if !repo_zip.is_file() {
        download_resilient(
            &client,
            REPO_ZIP_URL,
            &repo_zip,
            &repo_part,
            None,
            true,
            4.0,
            11.0,
            |pct, spd, log| {
                emit(make_ev(
                    1,
                    "02_preparando.webm",
                    "Descargando configuracion y extension oficial desde skrifna4-lab/cora-local...",
                    "DESCARGANDO REPOSITORIO OFICIAL",
                    "GET github.com/skrifna4-lab/cora-local",
                    pct,
                    &spd,
                    log,
                ));
            },
        )?;
    }

    emit(make_ev(
        1,
        "02_preparando.webm",
        "Extrayendo extension compilada, contexto e instrucciones offline...",
        "EXTRAYENDO PAYLOAD DE CORA",
        "Sincronizando cora/ y proyectos/.github/",
        13.0,
        "Extrayendo...",
        Some("unzip cora-local-main.zip -> payload/cora/* + payload/proyectos/*".into()),
    ));

    {
        let f = File::open(&repo_zip)?;
        let mut archive = ZipArchive::new(f)?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let Some(enclosed) = entry.enclosed_name() else {
                continue;
            };
            let rel_str = enclosed.to_string_lossy().replace('\\', "/");
            let rest = rel_str.split_once('/').map(|x| x.1).unwrap_or("");
            if let Some(sub) = rest.strip_prefix("payload/") {
                if sub.is_empty() || entry.is_dir() {
                    continue;
                }
                let out_path = if sub == "cora/settings.json" {
                    dest.join("VSCode")
                        .join("data")
                        .join("user-data")
                        .join("User")
                        .join("settings.json")
                } else {
                    dest.join(sub.replace('/', "\\"))
                };
                if let Some(p) = out_path.parent() {
                    fs::create_dir_all(p)?;
                }
                let mut out = File::create(&out_path)?;
                std::io::copy(&mut entry, &mut out)?;
            }
        }
    }

    // STAGE 2: VS Code Portable + Native VSIX Install
    let code_exe = dest.join("VSCode").join("Code.exe");
    if code_exe.is_file() {
        emit(make_ev(
            2,
            "03_vscode.webm",
            "Visual Studio Code portable ya existe en Cora. Verificando extension...",
            "VS CODE PORTABLE DETECTADO",
            "Omitiendo descarga duplicada",
            38.0,
            "Listo",
            Some("check VSCode\\Code.exe => OK (reutilizando binario existente)".into()),
        ));
    } else {
        emit(make_ev(
            2,
            "03_vscode.webm",
            "Descargando Visual Studio Code portable oficial en modo sin conexion...",
            "DESCARGANDO VISUAL STUDIO CODE",
            "win32-x64-archive (Microsoft CDN)",
            16.0,
            "Iniciando descarga...",
            Some("GET https://code.visualstudio.com/sha/download?os=win32-x64-archive".into()),
        ));
        let vscode_zip = dl_dir.join("vscode-portable.zip");
        let vscode_part = dl_dir.join("vscode-portable.zip.part");
        if !vscode_zip.is_file() {
            download_resilient(
                &client,
                VSCODE_URL,
                &vscode_zip,
                &vscode_part,
                None,
                true,
                16.0,
                34.0,
                |pct, spd, log| {
                    emit(make_ev(
                        2,
                        "03_vscode.webm",
                        "Descargando Visual Studio Code portable oficial...",
                        "DESCARGANDO VISUAL STUDIO CODE",
                        "Archivo ZIP oficial win32-x64",
                        pct,
                        &spd,
                        log,
                    ));
                },
            )?;
        }
        emit(make_ev(
            2,
            "03_vscode.webm",
            "Extrayendo Visual Studio Code portable...",
            "EXTRAYENDO VS CODE PORTABLE",
            "Descomprimiendo binarios en VSCode/",
            36.0,
            "Extrayendo...",
            Some("extract vscode-portable.zip -> VSCode/".into()),
        ));
        extract_zip_all(&vscode_zip, &dest.join("VSCode"))?;
        let _ = fs::remove_file(&vscode_zip);
    }

    let ext_dir = dest.join("VSCode").join("data").join("extensions");
    let vsix_path = dest.join("cora").join(format!("cora-local-{EXT_VERSION}.vsix"));
    if vsix_path.is_file() {
        emit(make_ev(
            2,
            "03_vscode.webm",
            "Instalando la extension Cora Local 1.0.3 directamente en VS Code...",
            "INSTALANDO EXTENSION CORA",
            &format!("cora-local-{EXT_VERSION}.vsix (instalacion nativa)"),
            40.0,
            "Instalando VSIX...",
            Some(format!("install_vsix_native(cora-local-{EXT_VERSION}.vsix) -> extensions.json")),
        ));
        install_vsix_native(&vsix_path, &ext_dir)?;
    }

    // STAGE 3: llama.cpp
    let llama_exe = dest.join("ia").join("llama-server.exe");
    if llama_exe.is_file() {
        emit(make_ev(
            3,
            "04_llamacpp.webm",
            "El motor llama.cpp ya existe en ia/. Continuando con el modelo...",
            "MOTOR LLAMA.CPP DETECTADO",
            "ia/llama-server.exe verificado",
            56.0,
            "Listo",
            Some("check ia\\llama-server.exe => OK".into()),
        ));
    } else {
        emit(make_ev(
            3,
            "04_llamacpp.webm",
            "Consultando la ultima version oficial de llama.cpp para Windows x64...",
            "INSTALANDO MOTOR LLAMA.CPP",
            "GET api.github.com/repos/ggml-org/llama.cpp/releases/latest",
            43.0,
            "Consultando release...",
            Some("GET ggml-org/llama.cpp/releases/latest -> bin-win-cpu-x64.zip".into()),
        ));
        let rel: GithubRelease = client
            .get(LLAMA_RELEASE_API)
            .header(USER_AGENT, "Cora-Installer/1.0.3")
            .send()?
            .json()?;
        let asset = rel
            .assets
            .iter()
            .find(|a| a.name.ends_with("bin-win-cpu-x64.zip"))
            .ok_or_else(|| anyhow!("No se encontro bin-win-cpu-x64.zip en release {}", rel.tag_name))?;

        let llama_zip = dl_dir.join("llama-cpp.zip");
        let llama_part = dl_dir.join("llama-cpp.zip.part");
        if !llama_zip.is_file() {
            download_resilient(
                &client,
                &asset.browser_download_url,
                &llama_zip,
                &llama_part,
                None,
                true,
                45.0,
                54.0,
                |pct, spd, log| {
                    emit(make_ev(
                        3,
                        "04_llamacpp.webm",
                        &format!("Descargando {} ({})...", asset.name, rel.tag_name),
                        "DESCARGANDO LLAMA.CPP",
                        &asset.name,
                        pct,
                        &spd,
                        log,
                    ));
                },
            )?;
        }
        emit(make_ev(
            3,
            "04_llamacpp.webm",
            "Extrayendo llama-server.exe y librerias CPU en ia/...",
            "EXTRAYENDO LLAMA.CPP",
            "Descomprimiendo en ia/",
            56.0,
            "Extrayendo...",
            Some(format!("extract {} -> ia/", asset.name)),
        ));
        extract_zip_all(&llama_zip, &dest.join("ia"))?;
        let _ = fs::remove_file(&llama_zip);
    }

    // STAGE 4: Qwen3-4B-Q4_K_M.gguf
    let model_dest = dest.join("ia").join("modelos").join("Qwen3-4B-Q4_K_M.gguf");
    let model_part = dl_dir.join("Qwen3-4B-Q4_K_M.gguf.part");
    let legacy_part = dest.join("ia").join("modelos").join("Qwen3-4B-Q4_K_M.gguf.part");
    if legacy_part.is_file() && !model_part.is_file() {
        let _ = fs::rename(&legacy_part, &model_part);
    }
    let already_ok = model_dest.is_file()
        && fs::metadata(&model_dest)
            .map(|m| m.len() == QWEN_EXPECTED_BYTES)
            .unwrap_or(false);

    if already_ok {
        emit(make_ev(
            4,
            "05_modelo.webm",
            "El modelo Qwen3-4B ya esta completo. Avanzando al sellado criptografico...",
            "MODELO QWEN3-4B VERIFICADO",
            "2,497,280,256 bytes completos",
            93.0,
            "Verificado",
            Some("verify Qwen3-4B-Q4_K_M.gguf => 2497280256 bytes OK".into()),
        ));
    } else {
        emit(make_ev(
            4,
            "05_modelo.webm",
            "Descargando el modelo de inteligencia artificial Qwen3-4B (~2.33 GB)...",
            "DESCARGANDO MODELO QWEN3-4B",
            "Qwen/Qwen3-4B-GGUF · reanudacion HTTP Range + 8 reintentos",
            59.0,
            "Conectando con Hugging Face...",
            Some("GET huggingface.co/Qwen/Qwen3-4B-GGUF/resolve/main/Qwen3-4B-Q4_K_M.gguf".into()),
        ));
        download_resilient(
            &client,
            QWEN_URL,
            &model_dest,
            &model_part,
            Some(QWEN_EXPECTED_BYTES),
            false,
            59.0,
            93.0,
            |pct, spd, log| {
                emit(make_ev(
                    4,
                    "05_modelo.webm",
                    "Descargando Qwen3-4B-Q4_K_M.gguf... reanudacion automatica activa.",
                    "DESCARGANDO MODELO QWEN3-4B",
                    "ia/modelos/Qwen3-4B-Q4_K_M.gguf",
                    pct,
                    &spd,
                    log,
                ));
            },
        )?;
    }

    // STAGE 5: Deploy Cora.exe + Seal AES-256-GCM Hardware License
    emit(make_ev(
        5,
        "06_listo.webm",
        "Desplegando Cora.exe y sellando la licencia cifrada AES-256-GCM al hardware...",
        "CIFRANDO Y VINCULANDO HARDWARE",
        "Generando cora/licencia.enc (AES-256-GCM)",
        96.0,
        "Cifrando...",
        Some("seal_license(AES-256-GCM, PBKDF2-100k, hardware_fingerprint) -> cora/licencia.enc".into()),
    ));

    deploy_cora_exe(&dest)?;
    let info = seal_cora_license(&dest, mode)?;
    let _ = fs::remove_dir_all(&dl_dir);

    emit(InstallEvent {
        screen: "done".into(),
        stage: 5,
        video: "06_listo.webm".into(),
        subtitle: "¡Instalacion completada al cien por ciento! Tu licencia ya quedo vinculada de forma segura.".into(),
        title: "CORA INSTALADA Y PROTEGIDA".into(),
        detail: format!("Vinculada a: {}", info.label),
        percent: 100.0,
        speed: "100% Completo".into(),
        code_line: Some(format!("> OK · Cora.exe + licencia.enc listos en {dest_str}")),
        device_summary: format!("Modo {} · {}", mode.as_str().to_uppercase(), info.label),
        resolved_dest: dest_str,
    });

    Ok(info)
}
