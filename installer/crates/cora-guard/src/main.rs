#![windows_subsystem = "windows"]

mod runtime;

use cora_crypto::BindMode;
use runtime::{
    attach_parent_console, deploy_sequence, launch_vscode_window, prepare_environment,
    resolve_root_dir, stop_managed_server, verify_runtime_license, GuardState, HudEvent,
};
use serde::Deserialize;
use std::borrow::Cow;
use std::sync::Arc;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::WindowBuilder;
use wry::http::{header, Request, Response, StatusCode};
use wry::{WebContext, WebViewBuilder};

const HUD_HTML: &str = include_str!("hud.html");
const HUD_VIDEO: &[u8] = include_bytes!("../../../../assets/videos/07_desplegando.webm");

#[derive(Debug)]
enum UserEvent {
    Hud(HudEvent),
}

#[derive(Deserialize)]
struct IpcCmd {
    action: String,
}

fn serve_range_bytes(req: &Request<Vec<u8>>, bytes: &'static [u8], mime: &str) -> Response<Cow<'static, [u8]>> {
    let total = bytes.len();
    if let Some(range_val) = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Some(spec) = range_val.strip_prefix("bytes=") {
            let parts: Vec<&str> = spec.split('-').collect();
            if let Ok(start) = parts[0].parse::<usize>() {
                let end = parts
                    .get(1)
                    .and_then(|s| if s.is_empty() { None } else { s.parse::<usize>().ok() })
                    .unwrap_or_else(|| total.saturating_sub(1))
                    .min(total.saturating_sub(1));
                if start <= end && start < total {
                    return Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(header::CONTENT_TYPE, mime)
                        .header(header::ACCEPT_RANGES, "bytes")
                        .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total}"))
                        .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                        .body(Cow::Borrowed(&bytes[start..=end]))
                        .unwrap();
                }
            }
        }
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, total.to_string())
        .body(Cow::Borrowed(bytes))
        .unwrap()
}

fn spawn_deploy(
    root: std::path::PathBuf,
    state: Arc<GuardState>,
    proxy: EventLoopProxy<UserEvent>,
    lock_badge: String,
    device_label: String,
) {
    std::thread::spawn(move || {
        let p = proxy.clone();
        let res = deploy_sequence(&root, &state, &lock_badge, &device_label, |ev| {
            let _ = p.send_event(UserEvent::Hud(ev));
        });
        if let Err(err) = res {
            stop_managed_server(&root, &state);
            let _ = proxy.send_event(UserEvent::Hud(HudEvent {
                phase: "ERROR EN DESPLIEGUE".into(),
                status: "error".into(),
                percent: 0,
                message: err.to_string(),
                log: Some(format!("> [ERROR] {err}")),
                lock_badge,
                device_label,
            }));
        }
    });
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--check-license") {
        attach_parent_console();
        let Ok(root) = resolve_root_dir() else {
            eprintln!("{{\"valid\":false,\"error\":\"root\"}}");
            std::process::exit(5);
        };
        match verify_runtime_license(&root) {
            Ok((mode, payload)) => {
                println!(
                    "{{\"valid\":true,\"mode\":\"{}\",\"device\":\"{}\"}}",
                    mode.as_str(),
                    payload.device_label.replace('"', "'")
                );
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("{{\"valid\":false,\"error\":\"{}\"}}", e.to_string().replace('"', "'"));
                std::process::exit(5);
            }
        }
    }

    if args.iter().any(|a| a == "--prepare") {
        attach_parent_console();
        let root = resolve_root_dir().unwrap();
        if let Err(e) = verify_runtime_license(&root).and_then(|_| prepare_environment(&root)) {
            eprintln!("ERROR: {e}");
            std::process::exit(5);
        }
        println!("OK");
        std::process::exit(0);
    }

    let root = resolve_root_dir().expect("No se pudo obtener carpeta de Cora.exe");
    let state = Arc::new(GuardState::default());

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("Cora // Control")
        .with_inner_size(LogicalSize::new(580.0, 320.0))
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .build(&event_loop)
        .expect("Creando ventana de Cora");

    let wv2_dir = std::env::temp_dir().join("cora-hud-wv2");
    let mut web_context = WebContext::new(Some(wv2_dir));

    let root_ipc = root.clone();
    let state_ipc = state.clone();
    let proxy_ipc = proxy.clone();

    let webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_transparent(true)
        .with_custom_protocol("cora".into(), |_id, req| {
            let path = req.uri().path();
            if path == "/video/hud.webm" {
                serve_range_bytes(&req, HUD_VIDEO, "video/webm")
            } else {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                    .body(Cow::Borrowed(HUD_HTML.as_bytes()))
                    .unwrap()
            }
        })
        .with_ipc_handler(move |req| {
            let Ok(cmd) = serde_json::from_str::<IpcCmd>(req.body()) else {
                return;
            };
            let _ = proxy_ipc.send_event(UserEvent::Hud(HudEvent {
                phase: format!("IPC:{}", cmd.action),
                status: "_cmd".into(),
                percent: 0,
                message: cmd.action,
                log: None,
                lock_badge: String::new(),
                device_label: String::new(),
            }));
        })
        .with_url("http://cora.localhost/")
        .build(&window)
        .expect("Creando WebView2 para Cora");

    // Verify license on worker thread so WMI COM runs outside STA thread
    let root_init = root.clone();
    let state_init = state.clone();
    let proxy_init = proxy.clone();
    let license_info: Arc<std::sync::Mutex<Option<(String, String, bool)>>> =
        Arc::new(std::sync::Mutex::new(None));
    let license_info_w = license_info.clone();

    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(350));
        match verify_runtime_license(&root_init) {
            Ok((mode, payload)) => {
                let badge = match mode {
                    BindMode::Usb => "USB LOCK".to_string(),
                    BindMode::Pc => "PC LOCK".to_string(),
                };
                if let Ok(mut g) = license_info_w.lock() {
                    *g = Some((badge.clone(), payload.device_label.clone(), true));
                }
                let _ = proxy_init.send_event(UserEvent::Hud(HudEvent {
                    phase: "LICENCIA VERIFICADA".into(),
                    status: "loading".into(),
                    percent: 5,
                    message: format!("Dispositivo autorizado: {}", payload.device_label),
                    log: Some(format!("> Licencia AES-256-GCM valida ({badge})")),
                    lock_badge: badge.clone(),
                    device_label: payload.device_label.clone(),
                }));
                spawn_deploy(
                    root_init,
                    state_init,
                    proxy_init,
                    badge,
                    payload.device_label,
                );
            }
            Err(err) => {
                if let Ok(mut g) = license_info_w.lock() {
                    *g = Some(("BLOQUEADA".into(), String::new(), false));
                }
                let _ = proxy_init.send_event(UserEvent::Hud(HudEvent {
                    phase: "ACCESO BLOQUEADO".into(),
                    status: "blocked".into(),
                    percent: 0,
                    message: err.to_string(),
                    log: Some(format!("> [BLOQUEO] {err}")),
                    lock_badge: "BLOQUEADA".into(),
                    device_label: String::new(),
                }));
            }
        }
    });

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                stop_managed_server(&root_ipc, &state_ipc);
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::Hud(ev)) => {
                if ev.status == "_cmd" {
                    let info = license_info.lock().ok().and_then(|g| g.clone());
                    let is_valid = info.as_ref().map(|x| x.2).unwrap_or(false);
                    match ev.message.as_str() {
                        "drag" => {
                            let _ = window.drag_window();
                        }
                        "minimize" => {
                            window.set_minimized(true);
                        }
                        "close" => {
                            stop_managed_server(&root_ipc, &state_ipc);
                            *control_flow = ControlFlow::Exit;
                        }
                        "stop_ai" => {
                            stop_managed_server(&root_ipc, &state_ipc);
                            if let Some((badge, label, true)) = info {
                                let payload = HudEvent {
                                    phase: "CORA APAGADA".into(),
                                    status: "stopped".into(),
                                    percent: 0,
                                    message: "Servidor IA detenido y sesion limpiada.".into(),
                                    log: Some("> IA local detenida correctamente.".into()),
                                    lock_badge: badge,
                                    device_label: label,
                                };
                                if let Ok(js) = serde_json::to_string(&payload) {
                                    let _ = webview.evaluate_script(&format!("window.updateHud({js});"));
                                }
                            }
                        }
                        "open_vscode" if is_valid => {
                            let _ = launch_vscode_window(&root_ipc);
                        }
                        "start" if is_valid => {
                            stop_managed_server(&root_ipc, &state_ipc);
                            if let Some((badge, label, true)) = info {
                                spawn_deploy(
                                    root_ipc.clone(),
                                    state_ipc.clone(),
                                    proxy.clone(),
                                    badge,
                                    label,
                                );
                            }
                        }
                        _ => {}
                    }
                    return;
                }
                if let Ok(js) = serde_json::to_string(&ev) {
                    let _ = webview.evaluate_script(&format!("window.updateHud({js});"));
                }
            }
            _ => {}
        }
    });
}
