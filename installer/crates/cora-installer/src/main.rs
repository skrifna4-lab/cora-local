#![windows_subsystem = "windows"]

mod installer;

use cora_crypto::{verify_password, BindMode};
use installer::{
    inspect_target_device, resolve_install_root, run_full_install, seal_only_cli, InstallEvent,
};
use serde::Deserialize;
use std::borrow::Cow;
use std::path::PathBuf;
use std::process::Command;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::http::{header, Request, Response, StatusCode};
use wry::{WebContext, WebViewBuilder};

const UI_HTML: &str = include_str!("ui.html");
const V01: &[u8] = include_bytes!("../../../../assets/videos/01_bienvenida.webm");
const V02: &[u8] = include_bytes!("../../../../assets/videos/02_preparando.webm");
const V03: &[u8] = include_bytes!("../../../../assets/videos/03_vscode.webm");
const V04: &[u8] = include_bytes!("../../../../assets/videos/04_llamacpp.webm");
const V05: &[u8] = include_bytes!("../../../../assets/videos/05_modelo.webm");
const V06: &[u8] = include_bytes!("../../../../assets/videos/06_listo.webm");

#[derive(Debug)]
enum UiMsg {
    Ipc(String),
    InspectJson(String),
    Install(InstallEvent),
    AuthFailed,
}

#[derive(Deserialize)]
struct IpcInput {
    action: String,
    password: Option<String>,
    dest: Option<String>,
    mode: Option<String>,
}

fn serve_range_bytes(
    req: &Request<Vec<u8>>,
    bytes: &'static [u8],
    mime: &str,
) -> Response<Cow<'static, [u8]>> {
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

fn parse_mode(s: Option<&str>) -> BindMode {
    match s.unwrap_or("pc") {
        "usb" => BindMode::Usb,
        _ => BindMode::Pc,
    }
}

fn try_cli_seal() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    let idx = args.iter().position(|a| a == "--seal-only")?;
    let dest = PathBuf::from(args.get(idx + 1)?);
    let mode_idx = args.iter().position(|a| a == "--mode")?;
    let mode = parse_mode(args.get(mode_idx + 1).map(|s| s.as_str()));
    let pw_idx = args.iter().position(|a| a == "--password")?;
    let pw = args.get(pw_idx + 1)?;
    match seal_only_cli(&dest, mode, pw) {
        Ok(info) => {
            println!("SEALED: {} [{}]", info.label, info.fingerprint);
            Some(0)
        }
        Err(e) => {
            eprintln!("SEAL ERROR: {e}");
            Some(2)
        }
    }
}

fn main() {
    if let Some(code) = try_cli_seal() {
        std::process::exit(code);
    }

    let event_loop = EventLoopBuilder::<UiMsg>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("Instalar Cora // Cyberpunk Deployer")
        .with_inner_size(LogicalSize::new(940.0, 540.0))
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .build(&event_loop)
        .expect("Creando ventana del instalador");

    let wv2_dir = std::env::temp_dir().join("cora-installer-wv2");
    let mut web_context = WebContext::new(Some(wv2_dir));
    let proxy_ipc = proxy.clone();

    let webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_transparent(true)
        .with_custom_protocol("cora".into(), |_id, req| {
            let path = req.uri().path();
            match path {
                "/video/01_bienvenida.webm" => serve_range_bytes(&req, V01, "video/webm"),
                "/video/02_preparando.webm" => serve_range_bytes(&req, V02, "video/webm"),
                "/video/03_vscode.webm" => serve_range_bytes(&req, V03, "video/webm"),
                "/video/04_llamacpp.webm" => serve_range_bytes(&req, V04, "video/webm"),
                "/video/05_modelo.webm" => serve_range_bytes(&req, V05, "video/webm"),
                "/video/06_listo.webm" => serve_range_bytes(&req, V06, "video/webm"),
                _ => Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                    .body(Cow::Borrowed(UI_HTML.as_bytes()))
                    .unwrap(),
            }
        })
        .with_ipc_handler(move |req| {
            let _ = proxy_ipc.send_event(UiMsg::Ipc(req.body().to_string()));
        })
        .with_url("http://cora.localhost/")
        .build(&window)
        .expect("Creando WebView2 para instalador");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            Event::UserEvent(msg) => match msg {
                UiMsg::Ipc(raw) => {
                    let Ok(cmd) = serde_json::from_str::<IpcInput>(&raw) else {
                        return;
                    };
                    match cmd.action.as_str() {
                        "drag" => {
                            let _ = window.drag_window();
                        }
                        "minimize" => window.set_minimized(true),
                        "close" => *control_flow = ControlFlow::Exit,
                        "pick_folder" => {
                            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                                if let Ok(js) =
                                    serde_json::to_string(&folder.to_string_lossy().to_string())
                                {
                                    let _ = webview
                                        .evaluate_script(&format!("window.onFolderPicked({js});"));
                                }
                            }
                        }
                        "inspect_target" => {
                            let raw_dest = PathBuf::from(cmd.dest.unwrap_or_else(|| "C:\\".into()));
                            let resolved = resolve_install_root(&raw_dest);
                            let mode = parse_mode(cmd.mode.as_deref());
                            let p = proxy.clone();
                            std::thread::spawn(move || {
                                let resolved_str = resolved.to_string_lossy().to_string();
                                let json = match inspect_target_device(&resolved, mode) {
                                    Ok(info) => serde_json::json!({
                                        "ok": true,
                                        "label": info.label,
                                        "fingerprint": info.fingerprint,
                                        "is_removable": info.is_removable,
                                        "resolved_dest": resolved_str
                                    }),
                                    Err(e) => serde_json::json!({
                                        "ok": false,
                                        "error": e.to_string(),
                                        "resolved_dest": resolved_str
                                    }),
                                };
                                let _ = p.send_event(UiMsg::InspectJson(json.to_string()));
                            });
                        }
                        "start_install" => {
                            let pw = cmd.password.unwrap_or_default();
                            if !verify_password(&pw) {
                                let _ = proxy.send_event(UiMsg::AuthFailed);
                                return;
                            }
                            let raw_dest = PathBuf::from(cmd.dest.unwrap_or_else(|| "C:\\".into()));
                            let resolved = resolve_install_root(&raw_dest);
                            let resolved_str = resolved.to_string_lossy().to_string();
                            let mode = parse_mode(cmd.mode.as_deref());
                            let p = proxy.clone();
                            std::thread::spawn(move || {
                                let p_emit = p.clone();
                                if let Err(err) = run_full_install(resolved, mode, |ev| {
                                    let _ = p_emit.send_event(UiMsg::Install(ev));
                                }) {
                                    let _ = p.send_event(UiMsg::Install(InstallEvent {
                                        screen: "error".into(),
                                        stage: 1,
                                        video: "01_bienvenida.webm".into(),
                                        subtitle: String::new(),
                                        title: "ERROR EN INSTALACION".into(),
                                        detail: err.to_string(),
                                        percent: 0.0,
                                        speed: "Interrumpido".into(),
                                        code_line: None,
                                        device_summary: String::new(),
                                        resolved_dest: resolved_str,
                                    }));
                                }
                            });
                        }
                        "launch_cora" => {
                            let dest = PathBuf::from(cmd.dest.unwrap_or_else(|| "C:\\Cora".into()));
                            let exe = dest.join("Cora.exe");
                            let _ = Command::new(&exe).current_dir(&dest).spawn();
                            *control_flow = ControlFlow::Exit;
                        }
                        _ => {}
                    }
                }
                UiMsg::InspectJson(js) => {
                    let _ = webview.evaluate_script(&format!("window.onInspectResult({js});"));
                }
                UiMsg::AuthFailed => {
                    let _ = webview.evaluate_script("window.onAuthFailed();");
                }
                UiMsg::Install(ev) => {
                    if let Ok(js) = serde_json::to_string(&ev) {
                        let _ = webview.evaluate_script(&format!("window.onInstallEvent({js});"));
                    }
                }
            },
            _ => {}
        }
    });
}
