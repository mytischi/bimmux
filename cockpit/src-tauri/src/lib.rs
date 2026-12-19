//! Tauri v2 desktop bootstrap + thin OS IPC bridge over the embedded Rust axum server.

pub mod issues;
pub mod pipeline;
pub mod revit;
pub mod server;
pub mod state;

use serde::Serialize;
use state::{generate_token, load_saved_workspaces, AppState};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{Manager, State as TauriState};

#[derive(Debug, Clone, Serialize)]
pub struct DesktopBootstrap {
    pub http_base: String,
    pub ws_url: String,
    pub token: String,
    pub is_tauri: bool,
    pub version: String,
}

pub struct TauriBridgeState {
    pub app_state: Arc<AppState>,
}

#[tauri::command]
async fn get_bootstrap(bridge: TauriState<'_, TauriBridgeState>) -> Result<DesktopBootstrap, String> {
    let port = *bridge.app_state.local_port.read().await;
    Ok(DesktopBootstrap {
        http_base: format!("http://127.0.0.1:{}", port),
        ws_url: format!("ws://127.0.0.1:{}/ws?token={}", port, bridge.app_state.session_token),
        token: bridge.app_state.session_token.clone(),
        is_tauri: true,
        version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

#[tauri::command]
fn open_in_folder(path: String) -> Result<(), String> {
    let p = PathBuf::from(&path);
    let target = if p.is_file() {
        p.parent().unwrap_or(&p).to_path_buf()
    } else {
        p
    };
    #[cfg(windows)]
    {
        std::process::Command::new("explorer")
            .arg(target)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn resolve_cockpit_dist_dir(app_root: &std::path::Path) -> Option<PathBuf> {
    let cands = [
        app_root.join("cockpit").join("dist"),
        app_root.join("dist"),
        PathBuf::from("dist"),
        PathBuf::from("../dist"),
    ];
    cands.into_iter().find(|p| p.join("index.html").is_file())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let session_token = generate_token();
    let app_state = AppState::new(session_token, None);
    let dist_dir = resolve_cockpit_dist_dir(&app_state.repo_root);

    let st_boot = app_state.clone();
    let st_poll = app_state.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(TauriBridgeState {
            app_state: app_state.clone(),
        })
        .setup(move |app| {
            // Start embedded Rust axum server on 127.0.0.1:0 inside Tauri's async runtime
            let st_srv = st_boot.clone();
            let dist = dist_dir.clone();
            tauri::async_runtime::block_on(async move {
                let (port, _handle) = server::start_loopback_server(st_srv.clone(), dist)
                    .await
                    .expect("Failed starting embedded bimmux Cockpit server");
                st_srv
                    .push_activity("ok", None, format!("Cockpit local server ready on 127.0.0.1:{}", port))
                    .await;

                // Re-open persisted workspaces asynchronously
                let saved = load_saved_workspaces();
                for entry in saved {
                    if PathBuf::from(&entry.path).exists() {
                        let _ = pipeline::open_project_tab(
                            st_srv.clone(),
                            entry.path,
                            entry.name,
                            entry.preset,
                            entry.watching.unwrap_or(false),
                        )
                        .await;
                    }
                }
            });

            // Non-blocking background Revit target health poller (every 4s)
            tauri::async_runtime::spawn(async move {
                loop {
                    let _ = revit::poll_revit_targets(st_poll.clone()).await;
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                }
            });

            if let Some(win) = app.get_webview_window("main") {
                let _ = win.set_title("bimmux Cockpit — {arch++}");
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![get_bootstrap, open_in_folder])
        .run(tauri::generate_context!())
        .expect("error while running bimmux Cockpit");
}
