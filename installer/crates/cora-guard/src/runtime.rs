use anyhow::{anyhow, Context, Result};
use cora_crypto::{
    get_disk_device_info, get_pc_device_info, open_license, BindMode, LicensePayload,
};
use rand::RngCore;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs::{self, File};
use std::io::Write;
use std::net::TcpListener;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EXT_VERSION: &str = "1.0.3";

#[derive(Debug, Clone, Deserialize)]
pub struct AppConfig {
    pub puerto: u16,
    pub tokens_contexto: u32,
    pub tokens_respuesta: u32,
    pub modelo_preferido: Option<String>,
    pub modelo_preferido_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HudEvent {
    pub phase: String,
    pub status: String, // loading | active | stopped | blocked | error
    pub percent: u8,
    pub message: String,
    pub log: Option<String>,
    pub lock_badge: String,
    pub device_label: String,
}

#[derive(Default)]
pub struct GuardState {
    pub child: Mutex<Option<Child>>,
    pub cancel_flag: AtomicBool,
    pub running: AtomicBool,
    pub last_port: Mutex<Option<u16>>,
}

pub fn attach_parent_console() {
    unsafe {
        let _ = windows_sys::Win32::System::Console::AttachConsole(u32::MAX);
    }
}

pub fn resolve_root_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("Resolviendo ruta de Cora.exe")?;
    Ok(exe
        .parent()
        .ok_or_else(|| anyhow!("No se pudo determinar la carpeta del ejecutable"))?
        .to_path_buf())
}

pub fn verify_runtime_license(root: &Path) -> Result<(BindMode, LicensePayload)> {
    let lic_path = root.join("cora").join("licencia.enc");
    let bytes = fs::read(&lic_path).with_context(|| {
        format!(
            "No se encontro licencia de seguridad en {}",
            lic_path.display()
        )
    })?;
    let mut detected_mode = BindMode::Pc;
    let payload = open_license(&bytes, |mode| {
        detected_mode = mode;
        match mode {
            BindMode::Pc => Ok(get_pc_device_info()?.fingerprint),
            BindMode::Usb => {
                let info = get_disk_device_info(root)?;
                Ok(info.fingerprint)
            }
        }
    })?;
    Ok((detected_mode, payload))
}

fn write_utf8_no_bom(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = File::create(path)?;
    f.write_all(content.as_bytes())?;
    Ok(())
}

pub fn ensure_offline_settings(root: &Path) -> Result<()> {
    let settings_path = root
        .join("VSCode")
        .join("data")
        .join("user-data")
        .join("User")
        .join("settings.json");

    let mut obj: Map<String, Value> = if settings_path.is_file() {
        let raw = fs::read_to_string(&settings_path).unwrap_or_default();
        let clean = raw.trim_start_matches('\u{feff}').trim();
        if clean.is_empty() {
            Map::new()
        } else {
            serde_json::from_str::<Map<String, Value>>(clean).unwrap_or_default()
        }
    } else {
        Map::new()
    };

    let defaults = [
        ("telemetry.telemetryLevel", json!("off")),
        ("update.mode", json!("none")),
        ("extensions.autoCheckUpdates", json!(false)),
        ("extensions.autoUpdate", json!(false)),
        ("workbench.enableExperiments", json!(false)),
        ("workbench.startupEditor", json!("none")),
        ("git.autofetch", json!(false)),
        ("workbench.settings.enableNaturalLanguageSearch", json!(false)),
        ("security.workspace.trust.enabled", json!(false)),
        ("security.workspace.trust.startupPrompt", json!("never")),
        ("chat.defaultModel", json!("cora-local")),
        ("chat.utilityModel", json!("customendpoint/cora-local")),
        ("chat.utilitySmallModel", json!("customendpoint/cora-local")),
        ("chat.viewSessions.orientation", json!("stacked")),
        ("github.copilot.chat.localeOverride", json!("es")),
        ("github.copilot.chat.cloudAgent.enabled", json!(false)),
        ("github.copilot.chat.backgroundAgent.enabled", json!(false)),
        ("github.copilot.chat.githubMcpServer.enabled", json!(false)),
        ("github.copilot.chat.organizationCustomAgents.enabled", json!(false)),
        ("github.copilot.chat.organizationInstructions.enabled", json!(false)),
        ("github.copilot.chat.codeGeneration.useInstructionFiles", json!(true)),
        ("files.autoSave", json!("afterDelay")),
        ("explorer.confirmDelete", json!(false)),
    ];

    for (k, v) in defaults {
        obj.entry(k).or_insert(v);
    }

    let formatted = serde_json::to_string_pretty(&Value::Object(obj))?;
    write_utf8_no_bom(&settings_path, &formatted)
}

pub fn sync_instructions(root: &Path) -> Result<()> {
    let src = root.join("cora").join("contexto.md");
    let dst = root
        .join("proyectos")
        .join(".github")
        .join("copilot-instructions.md");
    let raw = fs::read_to_string(&src).with_context(|| format!("Leyendo {}", src.display()))?;
    let clean = raw.trim_start_matches('\u{feff}');
    if clean.trim().is_empty() {
        return Err(anyhow!("cora/contexto.md esta vacio."));
    }
    write_utf8_no_bom(&dst, clean)
}

pub fn repair_portable_extensions(ext_dir: &Path) -> Result<()> {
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
    let out = serde_json::to_string(&fixed)?;
    write_utf8_no_bom(&manifest, &out)
}

fn encode_file_uri_path(win_path: &str) -> String {
    let slash = win_path.replace('\\', "/");
    let mut chars = slash.chars();
    let mut out = String::with_capacity(slash.len() + 16);
    if let (Some(drive), Some(':')) = (chars.next(), chars.next()) {
        out.push(drive.to_ascii_lowercase());
        out.push_str("%3A");
    } else {
        return slash.replace('%', "%25").replace(' ', "%20").replace('#', "%23").replace('?', "%3F");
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

    write_utf8_no_bom(&manifest, &serde_json::to_string(&entries)?)?;
    repair_portable_extensions(ext_dir)
}

pub fn ensure_extension_installed(root: &Path) -> Result<()> {
    let data_dir = root.join("VSCode").join("data");
    let user_data = data_dir.join("user-data");
    let ext_dir = data_dir.join("extensions");
    let tmp_dir = data_dir.join("tmp");
    fs::create_dir_all(user_data.join("User"))?;
    fs::create_dir_all(&ext_dir)?;
    fs::create_dir_all(&tmp_dir)?;

    let expected_pkg = ext_dir
        .join(format!("usb-local.cora-local-{EXT_VERSION}"))
        .join("package.json");
    if !expected_pkg.is_file() {
        let vsix = root
            .join("cora")
            .join(format!("cora-local-{EXT_VERSION}.vsix"));
        if !vsix.is_file() {
            return Err(anyhow!("Falta el paquete {}", vsix.display()));
        }
        install_vsix_native(&vsix, &ext_dir)?;
    }
    repair_portable_extensions(&ext_dir)
}

pub fn prepare_environment(root: &Path) -> Result<()> {
    fs::create_dir_all(root.join("proyectos"))?;
    ensure_offline_settings(root)?;
    sync_instructions(root)?;
    ensure_extension_installed(root)?;
    Ok(())
}

fn find_gguf_models(ia_dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![ia_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file() {
                let name = ent.file_name().to_string_lossy().to_string();
                let lower = name.to_ascii_lowercase();
                if lower.ends_with(".gguf") && !lower.contains("mmproj") {
                    if let Some(pos) = lower.rfind("-of-") {
                        let before = &lower[..pos];
                        if before.ends_with("-00001") {
                            found.push(p);
                        }
                    } else {
                        found.push(p);
                    }
                }
            }
        }
    }
    found.sort();
    found
}

fn select_model(root: &Path, cfg: &AppConfig) -> Result<PathBuf> {
    let models = find_gguf_models(&root.join("ia"));
    if models.is_empty() {
        return Err(anyhow!("No hay modelos GGUF en ia\\modelos."));
    }
    let chosen = if let Some(ref pref) = cfg.modelo_preferido {
        models
            .iter()
            .find(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().eq_ignore_ascii_case(pref))
                    .unwrap_or(false)
            })
            .cloned()
            .ok_or_else(|| anyhow!("No se encontro el modelo preferido: {pref}"))?
    } else {
        models[0].clone()
    };

    if let Some(expected_bytes) = cfg.modelo_preferido_bytes {
        let actual = fs::metadata(&chosen)?.len();
        if actual != expected_bytes {
            return Err(anyhow!(
                "El modelo {} esta incompleto ({actual} vs {expected_bytes} bytes).",
                chosen.display()
            ));
        }
    }
    Ok(chosen)
}

fn is_port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

pub fn stop_managed_server(root: &Path, state: &Arc<GuardState>) {
    state.cancel_flag.store(true, Ordering::SeqCst);
    if let Ok(mut guard) = state.child.lock() {
        if let Some(mut ch) = guard.take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
    cleanup_session_files(root);
    state.running.store(false, Ordering::SeqCst);
}

pub fn cleanup_session_files(root: &Path) {
    let sesion = root.join("cora").join("sesion.json");
    let chat_models = root
        .join("VSCode")
        .join("data")
        .join("user-data")
        .join("User")
        .join("chatLanguageModels.json");
    let _ = fs::remove_file(sesion);
    let _ = fs::remove_file(chat_models);
}

pub fn launch_vscode_window(root: &Path) -> Result<()> {
    let code_exe = root.join("VSCode").join("Code.exe");
    if !code_exe.is_file() {
        return Err(anyhow!("Falta {}", code_exe.display()));
    }
    let data_dir = root.join("VSCode").join("data");
    let user_data = data_dir.join("user-data");
    let ext_dir = data_dir.join("extensions");
    let tmp_dir = data_dir.join("tmp");
    let projects = root.join("proyectos");

    Command::new(&code_exe)
        .current_dir(root)
        .env("VSCODE_PORTABLE", &data_dir)
        .env("TEMP", &tmp_dir)
        .env("TMP", &tmp_dir)
        .arg(format!("--user-data-dir={}", user_data.display()))
        .arg(format!("--extensions-dir={}", ext_dir.display()))
        .arg("--use-inmemory-secretstorage")
        .arg("--disable-workspace-trust")
        .arg("--skip-welcome")
        .arg("--skip-release-notes")
        .arg("--disable-telemetry")
        .arg("--disable-updates")
        .arg("--new-window")
        .arg(&projects)
        .spawn()
        .context("Iniciando Visual Studio Code")?;
    Ok(())
}

pub fn deploy_sequence<F>(
    root: &Path,
    state: &Arc<GuardState>,
    lock_badge: &str,
    device_label: &str,
    mut emit: F,
) -> Result<()>
where
    F: FnMut(HudEvent),
{
    state.cancel_flag.store(false, Ordering::SeqCst);
    state.running.store(true, Ordering::SeqCst);

    let send = |emit: &mut F, phase: &str, status: &str, percent: u8, message: &str, log: Option<&str>| {
        emit(HudEvent {
            phase: phase.to_string(),
            status: status.to_string(),
            percent,
            message: message.to_string(),
            log: log.map(|s| s.to_string()),
            lock_badge: lock_badge.to_string(),
            device_label: device_label.to_string(),
        });
    };

    send(
        &mut emit,
        "SINCRONIZANDO ENTORNO",
        "loading",
        10,
        "Preparando extension, ajustes offline e instrucciones...",
        Some("> Verificando configuracion y extension cora-local..."),
    );

    let cfg_path = root.join("cora").join("configuracion.json");
    let cfg_raw = fs::read_to_string(&cfg_path).context("Leyendo cora/configuracion.json")?;
    let cfg: AppConfig = serde_json::from_str(cfg_raw.trim_start_matches('\u{feff}'))
        .context("Parseando configuracion.json")?;
    if cfg.puerto < 1024 || cfg.tokens_contexto < 2048 || cfg.tokens_contexto > 32768 {
        return Err(anyhow!("Parametros de configuracion fuera de rango."));
    }

    let motor_exe = root.join("ia").join("llama-server.exe");
    if !motor_exe.is_file() {
        return Err(anyhow!("Falta {}", motor_exe.display()));
    }
    let model_path = select_model(root, &cfg)?;
    let model_name = model_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "modelo.gguf".into());

    prepare_environment(root)?;
    if state.cancel_flag.load(Ordering::SeqCst) {
        return Ok(());
    }

    if !is_port_free(cfg.puerto) {
        let _ = Command::new("taskkill")
            .args(["/F", "/IM", "llama-server.exe"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        std::thread::sleep(Duration::from_millis(600));
        if !is_port_free(cfg.puerto) {
            return Err(anyhow!(
                "El puerto {} esta ocupado por otro proceso.",
                cfg.puerto
            ));
        }
    }

    let mut key_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key_bytes);
    let api_key = hex::encode(key_bytes);

    let sesion_json = serde_json::to_string_pretty(&json!({
        "puerto": cfg.puerto,
        "clave": api_key,
        "tokens_contexto": cfg.tokens_contexto,
        "tokens_respuesta": cfg.tokens_respuesta,
        "herramientas": false
    }))?;
    write_utf8_no_bom(&root.join("cora").join("sesion.json"), &sesion_json)?;

    let chat_models_json = serde_json::to_string_pretty(&json!([{
        "name": "Cora local",
        "vendor": "customendpoint",
        "apiKey": "sk-local",
        "apiType": "chat-completions",
        "models": [{
            "id": "cora-local",
            "name": "Cora",
            "url": format!("http://127.0.0.1:{}/v1/chat/completions", cfg.puerto),
            "toolCalling": false,
            "vision": false,
            "maxInputTokens": cfg.tokens_contexto.saturating_sub(cfg.tokens_respuesta + 64),
            "maxOutputTokens": cfg.tokens_respuesta,
            "modelOptions": { "temperature": 0.2 },
            "requestHeaders": { "Authorization": format!("Bearer {api_key}") }
        }]
    }]))?;
    write_utf8_no_bom(
        &root
            .join("VSCode")
            .join("data")
            .join("user-data")
            .join("User")
            .join("chatLanguageModels.json"),
        &chat_models_json,
    )?;

    send(
        &mut emit,
        "CARGANDO MOTOR IA",
        "loading",
        25,
        &format!("Iniciando {model_name} en 127.0.0.1:{}...", cfg.puerto),
        Some(&format!("> llama-server.exe -m {model_name} --port {}", cfg.puerto)),
    );

    let log_out = File::create(root.join("cora").join("servidor.out.log"))?;
    let log_err = File::create(root.join("cora").join("servidor.err.log"))?;
    let mut cmd = Command::new(&motor_exe);
    cmd.current_dir(root.join("ia"))
        .env("LLAMA_API_KEY", &api_key)
        .args([
            "-m",
            &model_path.to_string_lossy(),
            "--host",
            "127.0.0.1",
            "--port",
            &cfg.puerto.to_string(),
            "-c",
            &cfg.tokens_contexto.to_string(),
            "--parallel",
            "1",
            "--cache-ram",
            "512",
            "--no-warmup",
            "--alias",
            "cora-local",
        ]);
    if model_name.to_ascii_lowercase().contains("qwen3") {
        cmd.args(["--reasoning", "off"]);
    }
    let child = cmd
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err))
        .spawn()
        .context("Lanzando llama-server.exe")?;

    if let Ok(mut g) = state.child.lock() {
        *g = Some(child);
    }
    if let Ok(mut p) = state.last_port.lock() {
        *p = Some(cfg.puerto);
    }

    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(1500))
        .build()?;
    let health_url = format!("http://127.0.0.1:{}/health", cfg.puerto);
    let t0 = Instant::now();
    let mut ready = false;

    while t0.elapsed() < Duration::from_secs(180) {
        if state.cancel_flag.load(Ordering::SeqCst) {
            return Ok(());
        }
        if let Ok(mut g) = state.child.lock() {
            if let Some(ref mut ch) = *g {
                if let Ok(Some(exit_status)) = ch.try_wait() {
                    return Err(anyhow!(
                        "llama-server.exe se detuvo inesperadamente ({exit_status})."
                    ));
                }
            }
        }
        if let Ok(resp) = client
            .get(&health_url)
            .header("Authorization", format!("Bearer {api_key}"))
            .send()
        {
            if resp.status().as_u16() == 200 {
                ready = true;
                break;
            }
        }
        let secs = t0.elapsed().as_secs();
        let pct = (28 + (secs.min(55) * 57 / 55)) as u8;
        send(
            &mut emit,
            "DESPLEGANDO MODELO IA",
            "loading",
            pct,
            &format!("Cargando {model_name} en memoria ({secs}s)..."),
            None,
        );
        std::thread::sleep(Duration::from_millis(450));
    }

    if !ready {
        return Err(anyhow!("Tiempo agotado esperando /health de llama-server."));
    }

    send(
        &mut emit,
        "ABRIENDO VS CODE",
        "loading",
        92,
        "Modelo listo. Desplegando Visual Studio Code...",
        Some(&format!("> GET /health => 200 OK ({:.1}s)", t0.elapsed().as_secs_f32())),
    );

    launch_vscode_window(root)?;

    send(
        &mut emit,
        "CORA ACTIVA",
        "active",
        100,
        &format!("IA local en 127.0.0.1:{} · VS Code abierto.", cfg.puerto),
        Some("> Visual Studio Code lanzado en modo portable offline."),
    );

    Ok(())
}
