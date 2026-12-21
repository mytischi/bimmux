//! Tauri v2 desktop bootstrap + thin OS IPC bridge over the embedded Rust axum server.

pub mod issues;
pub mod pipeline;
pub mod revit;
pub mod server;
pub mod state;

use serde::Serialize;
use state::{generate_short_pin, generate_token, load_saved_workspaces, AppState, ServerAccessMode};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{Manager, State as TauriState};
use tokio::net::TcpListener;

#[derive(Debug, Clone, Default)]
pub struct DesktopOptions {
    pub open_paths: Vec<PathBuf>,
    pub watch: bool,
}

#[derive(Debug, Clone)]
pub struct HeadlessOptions {
    pub lan: bool,
    pub port: u16,
    pub token: Option<String>,
    pub no_token: bool,
    pub projects: Vec<PathBuf>,
    pub watch: bool,
}

/// Run the headless web / LAN read-only review server (`bimmux-cockpit --headless`).
pub fn run_headless(opts: HeadlessOptions) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed creating Tokio runtime for headless Cockpit server");

    rt.block_on(async move {
        let mode = if opts.lan {
            ServerAccessMode::LanReadOnly
        } else {
            ServerAccessMode::DesktopLocal
        };

        let lan_tok = if opts.lan {
            if opts.no_token {
                None
            } else {
                Some(opts.token.clone().unwrap_or_else(generate_short_pin))
            }
        } else {
            None
        };

        let session_tok = if opts.lan {
            lan_tok.clone().unwrap_or_default()
        } else {
            opts.token.unwrap_or_else(generate_token)
        };

        let state = AppState::new(session_tok.clone(), lan_tok.clone());
        let dist_dir = resolve_cockpit_dist_dir(&state.repo_root);

        for p in &opts.projects {
            match pipeline::open_project_tab(
                state.clone(),
                p.to_string_lossy().to_string(),
                None,
                None,
                opts.watch,
            )
            .await
            {
                Ok(sum) => eprintln!("[cockpit] Loaded tab '{}' ({})", sum.name, sum.source_path),
                Err(e) => eprintln!("[cockpit] Failed loading '{}': {}", p.display(), e),
            }
        }

        if mode == ServerAccessMode::DesktopLocal {
            let st_poll = state.clone();
            tokio::spawn(async move {
                loop {
                    let _ = revit::poll_revit_targets(st_poll.clone()).await;
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                }
            });
        }

        let addr = if opts.lan {
            SocketAddr::from(([0, 0, 0, 0], opts.port))
        } else {
            SocketAddr::from(([127, 0, 0, 1], opts.port))
        };

        let listener = TcpListener::bind(addr)
            .await
            .expect("Failed binding Cockpit server port");
        let bound_port = listener.local_addr().unwrap().port();
        *state.local_port.write().await = bound_port;

        let display_host = if opts.lan {
            server::detect_lan_ipv4().unwrap_or_else(|| "127.0.0.1".to_string())
        } else {
            "127.0.0.1".to_string()
        };
        let frag = if session_tok.is_empty() {
            String::new()
        } else {
            format!("#token={}", session_tok)
        };
        println!(
            "{}",
            serde_json::json!({
                "ok": true,
                "mode": if opts.lan { "lan_readonly" } else { "desktop_web" },
                "url": format!("http://{}:{}/{}", display_host, bound_port, frag),
                "port": bound_port,
                "read_only": opts.lan,
            })
        );
        eprintln!(
            "bimmux Cockpit ({}) listening on http://{}:{}/{}",
            if opts.lan {
                "LAN READ-ONLY REVIEW"
            } else {
                "LOCAL"
            },
            display_host,
            bound_port,
            frag
        );

        let ctx = server::RouterCtx {
            state,
            mode,
            bound_port,
            lan_token: lan_tok,
            dist_dir,
        };
        let app = server::build_router(ctx);
        axum::serve(listener, app).await.expect("Server error");
    });
}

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

pub fn cockpit_instance_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    base.join("bimmux").join("cockpit").join("instance.json")
}

fn write_instance_file(path: &std::path::Path, port: u16, token: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = serde_json::json!({
        "pid": std::process::id(),
        "port": port,
        "token": token,
    });
    let _ = std::fs::write(
        path,
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string()),
    );
}

fn cleanup_instance_file(path: &std::path::Path, expected_port: u16) {
    if let Ok(raw) = std::fs::read_to_string(path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if val.get("port").and_then(|v| v.as_u64()) == Some(expected_port as u64) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    run_with_options(DesktopOptions::default());
}

pub fn run_with_options(opts: DesktopOptions) {
    let session_token = generate_token();
    let app_state = AppState::new(session_token.clone(), None);
    let dist_dir = resolve_cockpit_dist_dir(&app_state.repo_root);

    let st_boot = app_state.clone();
    let st_poll = app_state.clone();
    let instance_path = cockpit_instance_path();
    let instance_path_boot = instance_path.clone();
    let instance_token = session_token;
    let bound_port_slot = Arc::new(std::sync::atomic::AtomicU16::new(0));
    let bound_port_boot = bound_port_slot.clone();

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
            let cli_open = opts.open_paths.clone();
            let cli_watch = opts.watch;
            tauri::async_runtime::block_on(async move {
                let (port, _handle) = server::start_loopback_server(st_srv.clone(), dist)
                    .await
                    .expect("Failed starting embedded bimmux Cockpit server");
                bound_port_boot.store(port, std::sync::atomic::Ordering::Relaxed);
                write_instance_file(&instance_path_boot, port, &instance_token);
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

                // Open any files passed via `--open <path>` / `bimmux cockpit <file>`
                for path in cli_open {
                    if path.exists() {
                        let _ = pipeline::open_project_tab(
                            st_srv.clone(),
                            path.to_string_lossy().to_string(),
                            None,
                            None,
                            cli_watch,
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

    let p = bound_port_slot.load(std::sync::atomic::Ordering::Relaxed);
    if p != 0 {
        cleanup_instance_file(&instance_path, p);
    }
}

#[cfg(test)]
mod instance_tests {
    use super::*;

    #[test]
    fn instance_file_write_and_port_guarded_cleanup() {
        let dir = std::env::temp_dir().join(format!("bimmux_cockpit_inst_{}", std::process::id()));
        let path = dir.join("instance.json");
        write_instance_file(&path, 45123, "tok_abc");
        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed["port"].as_u64(), Some(45123));
        assert_eq!(parsed["token"].as_str(), Some("tok_abc"));

        // Mismatched port must NOT delete another running instance's file
        cleanup_instance_file(&path, 49999);
        assert!(path.is_file());

        // Matching port cleans up cleanly
        cleanup_instance_file(&path, 45123);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
