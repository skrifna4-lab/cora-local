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
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EXT_VERSION: &str = "1.0.3";
const REPO_ZIP_URL: &str = "https://github.com/skrifna4-lab/cora-local/archive/refs/heads/main.zip";
const VSCODE_URL: &str = "https://code.visualstudio.com/sha/download?build=stable&os=win32-x64-archive";
const LLAMA_RELEASE_API: &str = "https://api.github.com/repos/ggml-org/llama.cpp/releases/latest";
const QWEN_URL: &str =
    "https://huggingface.co/Qwen/Qwen3-4B-GGUF/resolve/main/Qwen3-4B-Q4_K_M.gguf";
const QWEN_EXPECTED_BYTES: u64 = 2_497_280_256;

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

    // Verify immediately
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
    // Remove legacy .bat / .ps1 launchers so no exposed scripts remain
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

fn download_with_progress<F>(
    client: &Client,
    url: &str,
    dest_path: &Path,
    allow_resume: bool,
    pct_start: f32,
    pct_end: f32,
    mut on_tick: F,
) -> Result<()>
where
    F: FnMut(f32, String),
{
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let existing_len = if allow_resume && dest_path.is_file() {
        fs::metadata(dest_path).map(|m| m.len()).unwrap_or(0)
    } else {
        0
    };

    let mut req = client.get(url).header(USER_AGENT, "Cora-Installer/1.0.3");
    if existing_len > 0 {
        req = req.header(RANGE, format!("bytes={existing_len}-"));
    }

    let mut resp = req.send().with_context(|| format!("Descargando {url}"))?;
    let status = resp.status().as_u16();
    if status == 416 && existing_len > 0 {
        on_tick(pct_end, "Descarga previa completa".into());
        return Ok(());
    }
    if !resp.status().is_success() {
        return Err(anyhow!("Error HTTP {status} descargando {url}"));
    }

    let (mut file, mut downloaded, total_bytes) = if status == 206 && existing_len > 0 {
        let remain = resp.content_length().unwrap_or(0);
        let mut f = OpenOptions::new().write(true).open(dest_path)?;
        f.seek(SeekFrom::End(0))?;
        (f, existing_len, existing_len + remain)
    } else {
        let total = resp.content_length().unwrap_or(0);
        let f = File::create(dest_path)?;
        (f, 0u64, total)
    };

    let mut buf = vec![0u8; 65536];
    let t0 = Instant::now();
    let mut last_ui = Instant::now();
    let start_offset = downloaded;

    loop {
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        downloaded += n as u64;

        if last_ui.elapsed() >= Duration::from_millis(160) {
            let elapsed = t0.elapsed().as_secs_f32().max(0.1);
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
                format!("{mb_sec:.1} MB/s · {dl_mb:.1} / {tot_mb:.1} MB")
            } else {
                format!("{mb_sec:.1} MB/s · {dl_mb:.1} MB")
            };
            on_tick(pct, speed_txt);
            last_ui = Instant::now();
        }
    }
    file.flush()?;
    on_tick(pct_end, "Descarga verificada".into());
    Ok(())
}

fn extract_zip_all(zip_path: &Path, dest_dir: &Path, strip_first_component: bool) -> Result<()> {
    let file = File::open(zip_path).with_context(|| format!("Abriendo {}", zip_path.display()))?;
    let mut archive = ZipArchive::new(file).context("Leyendo archivo ZIP")?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let rel = if strip_first_component {
            let mut comps = enclosed.components();
            let _ = comps.next();
            let rest: PathBuf = comps.collect();
            if rest.as_os_str().is_empty() {
                continue;
            }
            rest
        } else {
            enclosed.to_path_buf()
        };

        let out_path = dest_dir.join(rel);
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
        let external = format!("file:///{}", fs_path.replace('\\', "/").replace(' ', "%20"));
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

pub fn run_full_install<F>(dest: PathBuf, mode: BindMode, mut emit: F) -> Result<DeviceInfo>
where
    F: FnMut(InstallEvent),
{
    let client = Client::builder()
        .timeout(Duration::from_secs(600))
        .connect_timeout(Duration::from_secs(20))
        .build()?;

    let tmp_work = std::env::temp_dir().join("cora-install-work");
    fs::create_dir_all(&tmp_work)?;

    // STAGE 1: Repo + Folders
    emit(InstallEvent {
        screen: "progress".into(),
        stage: 1,
        video: "02_preparando.webm".into(),
        subtitle: "Perfecto, clave verificada. Creando carpetas y descargando base desde GitHub...".into(),
        title: "PREPARANDO ESTRUCTURA Y REPOSITORIO".into(),
        detail: format!("Destino: {}", dest.display()),
        percent: 3.0,
        speed: "Conectando a GitHub...".into(),
        code_line: Some(format!("mkdir -p {}\\{{cora,ia\\modelos,VSCode\\data,proyectos}}", dest.display())),
        device_summary: String::new(),
    });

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

    let repo_zip = tmp_work.join("cora-repo.zip");
    download_with_progress(&client, REPO_ZIP_URL, &repo_zip, false, 4.0, 11.0, |pct, spd| {
        emit(InstallEvent {
            screen: "progress".into(),
            stage: 1,
            video: "02_preparando.webm".into(),
            subtitle: "Descargando configuracion y extension oficial desde skrifna4-lab/cora-local...".into(),
            title: "DESCARGANDO REPOSITORIO OFICIAL".into(),
            detail: "GET github.com/skrifna4-lab/cora-local".into(),
            percent: pct,
            speed: spd,
            code_line: None,
            device_summary: String::new(),
        });
    })?;

    emit(InstallEvent {
        screen: "progress".into(),
        stage: 1,
        video: "02_preparando.webm".into(),
        subtitle: "Extrayendo extension compilada, contexto e instrucciones offline...".into(),
        title: "EXTRAYENDO PAYLOAD DE CORA".into(),
        detail: "Sincronizando cora/ y proyectos/.github/".into(),
        percent: 13.0,
        speed: "Extrayendo...".into(),
        code_line: Some("unzip cora-local-main.zip -> payload/cora/* + payload/proyectos/*".into()),
        device_summary: String::new(),
    });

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

    // STAGE 2: VS Code Portable
    let code_exe = dest.join("VSCode").join("Code.exe");
    if code_exe.is_file() {
        emit(InstallEvent {
            screen: "progress".into(),
            stage: 2,
            video: "03_vscode.webm".into(),
            subtitle: "Visual Studio Code portable ya existe en el destino. Verificando extension Cora...".into(),
            title: "VS CODE PORTABLE DETECTADO".into(),
            detail: "Omitiendo descarga duplicada".into(),
            percent: 38.0,
            speed: "Listo".into(),
            code_line: Some("check VSCode\\Code.exe => OK (reutilizando binario existente)".into()),
            device_summary: String::new(),
        });
    } else {
        emit(InstallEvent {
            screen: "progress".into(),
            stage: 2,
            video: "03_vscode.webm".into(),
            subtitle: "Descargando Visual Studio Code portable oficial en modo sin conexion...".into(),
            title: "DESCARGANDO VISUAL STUDIO CODE".into(),
            detail: "win32-x64-archive (Microsoft CDN)".into(),
            percent: 16.0,
            speed: "Iniciando descarga...".into(),
            code_line: Some("GET https://code.visualstudio.com/sha/download?os=win32-x64-archive".into()),
            device_summary: String::new(),
        });
        let vscode_zip = tmp_work.join("vscode-portable.zip");
        download_with_progress(&client, VSCODE_URL, &vscode_zip, false, 16.0, 34.0, |pct, spd| {
            emit(InstallEvent {
                screen: "progress".into(),
                stage: 2,
                video: "03_vscode.webm".into(),
                subtitle: "Descargando Visual Studio Code portable oficial...".into(),
                title: "DESCARGANDO VISUAL STUDIO CODE".into(),
                detail: "Archivo ZIP oficial win32-x64".into(),
                percent: pct,
                speed: spd,
                code_line: None,
                device_summary: String::new(),
            });
        })?;
        emit(InstallEvent {
            screen: "progress".into(),
            stage: 2,
            video: "03_vscode.webm".into(),
            subtitle: "Extrayendo Visual Studio Code portable...".into(),
            title: "EXTRAYENDO VS CODE PORTABLE".into(),
            detail: "Descomprimiendo binarios en VSCode/".into(),
            percent: 36.0,
            speed: "Extrayendo...".into(),
            code_line: Some("extract vscode-portable.zip -> VSCode/".into()),
            device_summary: String::new(),
        });
        extract_zip_all(&vscode_zip, &dest.join("VSCode"), false)?;
        let _ = fs::remove_file(&vscode_zip);
    }

    // Install VSIX
    let ext_dir = dest.join("VSCode").join("data").join("extensions");
    let user_data = dest.join("VSCode").join("data").join("user-data");
    let vsix_path = dest.join("cora").join(format!("cora-local-{EXT_VERSION}.vsix"));
    let expected_ext = ext_dir
        .join(format!("usb-local.cora-local-{EXT_VERSION}"))
        .join("package.json");
    if !expected_ext.is_file() && vsix_path.is_file() {
        emit(InstallEvent {
            screen: "progress".into(),
            stage: 2,
            video: "03_vscode.webm".into(),
            subtitle: "Instalando la extension Cora Local 1.0.3 dentro de VS Code...".into(),
            title: "INSTALANDO EXTENSION CORA".into(),
            detail: format!("cora-local-{EXT_VERSION}.vsix"),
            percent: 40.0,
            speed: "Instalando VSIX...".into(),
            code_line: Some(format!("code.cmd --install-extension cora-local-{EXT_VERSION}.vsix")),
            device_summary: String::new(),
        });
        let code_cmd = dest.join("VSCode").join("bin").join("code.cmd");
        let st = Command::new("cmd")
            .args(["/C", &code_cmd.to_string_lossy()])
            .arg(format!("--user-data-dir={}", user_data.display()))
            .arg(format!("--extensions-dir={}", ext_dir.display()))
            .arg("--install-extension")
            .arg(&vsix_path)
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !st.success() {
            return Err(anyhow!("Fallo al instalar cora-local-{EXT_VERSION}.vsix."));
        }
    }
    repair_extensions_json(&ext_dir)?;

    // STAGE 3: llama.cpp
    let llama_exe = dest.join("ia").join("llama-server.exe");
    if llama_exe.is_file() {
        emit(InstallEvent {
            screen: "progress".into(),
            stage: 3,
            video: "04_llamacpp.webm".into(),
            subtitle: "El motor llama.cpp ya existe en ia/. Continuando con el modelo...".into(),
            title: "MOTOR LLAMA.CPP DETECTADO".into(),
            detail: "ia/llama-server.exe verificado".into(),
            percent: 56.0,
            speed: "Listo".into(),
            code_line: Some("check ia\\llama-server.exe => OK".into()),
            device_summary: String::new(),
        });
    } else {
        emit(InstallEvent {
            screen: "progress".into(),
            stage: 3,
            video: "04_llamacpp.webm".into(),
            subtitle: "Consultando la ultima version oficial de llama.cpp para Windows x64...".into(),
            title: "INSTALANDO MOTOR LLAMA.CPP".into(),
            detail: "GET api.github.com/repos/ggml-org/llama.cpp/releases/latest".into(),
            percent: 43.0,
            speed: "Consultando release...".into(),
            code_line: Some("GET ggml-org/llama.cpp/releases/latest -> bin-win-cpu-x64.zip".into()),
            device_summary: String::new(),
        });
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

        let llama_zip = tmp_work.join("llama-cpp.zip");
        download_with_progress(&client, &asset.browser_download_url, &llama_zip, false, 45.0, 54.0, |pct, spd| {
            emit(InstallEvent {
                screen: "progress".into(),
                stage: 3,
                video: "04_llamacpp.webm".into(),
                subtitle: format!("Descargando {} ({})...", asset.name, rel.tag_name),
                title: "DESCARGANDO LLAMA.CPP".into(),
                detail: asset.name.clone(),
                percent: pct,
                speed: spd,
                code_line: None,
                device_summary: String::new(),
            });
        })?;
        emit(InstallEvent {
            screen: "progress".into(),
            stage: 3,
            video: "04_llamacpp.webm".into(),
            subtitle: "Extrayendo llama-server.exe y librerias CPU en ia/...".into(),
            title: "EXTRAYENDO LLAMA.CPP".into(),
            detail: "Descomprimiendo en ia/".into(),
            percent: 56.0,
            speed: "Extrayendo...".into(),
            code_line: Some(format!("extract {} -> ia/", asset.name)),
            device_summary: String::new(),
        });
        extract_zip_all(&llama_zip, &dest.join("ia"), false)?;
        let _ = fs::remove_file(&llama_zip);
    }

    // STAGE 4: Qwen3-4B-Q4_K_M.gguf
    let model_dest = dest.join("ia").join("modelos").join("Qwen3-4B-Q4_K_M.gguf");
    let model_part = dest.join("ia").join("modelos").join("Qwen3-4B-Q4_K_M.gguf.part");
    let already_ok = model_dest.is_file()
        && fs::metadata(&model_dest)
            .map(|m| m.len() == QWEN_EXPECTED_BYTES)
            .unwrap_or(false);

    if already_ok {
        emit(InstallEvent {
            screen: "progress".into(),
            stage: 4,
            video: "05_modelo.webm".into(),
            subtitle: "El modelo Qwen3-4B ya esta completo. Avanzando al sellado criptografico...".into(),
            title: "MODELO QWEN3-4B VERIFICADO".into(),
            detail: "2,497,280,256 bytes completos".into(),
            percent: 93.0,
            speed: "Verificado".into(),
            code_line: Some("verify Qwen3-4B-Q4_K_M.gguf => 2497280256 bytes OK".into()),
            device_summary: String::new(),
        });
    } else {
        emit(InstallEvent {
            screen: "progress".into(),
            stage: 4,
            video: "05_modelo.webm".into(),
            subtitle: "Descargando el modelo de inteligencia artificial Qwen3-4B (~2.38 GB)...".into(),
            title: "DESCARGANDO MODELO QWEN3-4B".into(),
            detail: "Qwen/Qwen3-4B-GGUF · reanudacion HTTP Range activa".into(),
            percent: 59.0,
            speed: "Conectando con Hugging Face...".into(),
            code_line: Some("GET huggingface.co/Qwen/Qwen3-4B-GGUF/resolve/main/Qwen3-4B-Q4_K_M.gguf".into()),
            device_summary: String::new(),
        });
        download_with_progress(&client, QWEN_URL, &model_part, true, 59.0, 93.0, |pct, spd| {
            emit(InstallEvent {
                screen: "progress".into(),
                stage: 4,
                video: "05_modelo.webm".into(),
                subtitle: "Descargando Qwen3-4B-Q4_K_M.gguf... puedes ver el avance en vivo.".into(),
                title: "DESCARGANDO MODELO QWEN3-4B".into(),
                detail: "ia/modelos/Qwen3-4B-Q4_K_M.gguf".into(),
                percent: pct,
                speed: spd,
                code_line: None,
                device_summary: String::new(),
            });
        })?;
        let part_len = fs::metadata(&model_part).map(|m| m.len()).unwrap_or(0);
        if part_len != QWEN_EXPECTED_BYTES {
            return Err(anyhow!(
                "El modelo descargado mide {part_len} bytes (esperado {QWEN_EXPECTED_BYTES})."
            ));
        }
        if model_dest.exists() {
            let _ = fs::remove_file(&model_dest);
        }
        fs::rename(&model_part, &model_dest)?;
    }

    // STAGE 5: Deploy Cora.exe + Seal AES-256-GCM Hardware License
    emit(InstallEvent {
        screen: "progress".into(),
        stage: 5,
        video: "06_listo.webm".into(),
        subtitle: "Desplegando Cora.exe y sellando la licencia cifrada AES-256-GCM al hardware...".into(),
        title: "CIFRANDO Y VINCULANDO HARDWARE".into(),
        detail: "Generando cora/licencia.enc (AES-256-GCM)".into(),
        percent: 96.0,
        speed: "Cifrando...".into(),
        code_line: Some("seal_license(AES-256-GCM, PBKDF2-100k, hardware_fingerprint) -> cora/licencia.enc".into()),
        device_summary: String::new(),
    });

    deploy_cora_exe(&dest)?;
    let info = seal_cora_license(&dest, mode)?;
    let _ = fs::remove_file(&repo_zip);

    emit(InstallEvent {
        screen: "done".into(),
        stage: 5,
        video: "06_listo.webm".into(),
        subtitle: "¡Instalacion completada al cien por ciento! Tu licencia ya quedo vinculada de forma segura.".into(),
        title: "CORA INSTALADA Y PROTEGIDA".into(),
        detail: format!("Vinculada a: {}", info.label),
        percent: 100.0,
        speed: "100% Completo".into(),
        code_line: Some(format!("> OK · Cora.exe + licencia.enc listos en {}", dest.display())),
        device_summary: format!("Modo {} · {}", mode.as_str().to_uppercase(), info.label),
    });

    Ok(info)
}
