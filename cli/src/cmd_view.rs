//! Native Rust `bimmux view` command — standalone read-only 3D WebGPU/WebGL viewer,
//! offline zero-CDN HTML exporter, and headless Chromium screenshot engine.
//!
//! Replaces `ui/bimmux_view.py` (841 LOC) and `ui/viewer_engine.py` + `ui/viewer_v03.py` (~3,970 LOC).

use crate::bimcraft;
use crate::cli_args::ViewArgs;
use crate::errors::CliError;
use bimmux_geom::scene::{ir_to_viewer_scene, SceneOptions};
use bimmux_viewer::{
    capture_viewer_screenshot, find_viewer_asset, is_loopback_host, parse_screenshot_size,
    render_viewer_html, run_in_process_clash, serve_viewer, IrReloadFn, RenderHtmlOptions,
    ScreenshotOptions, ViewerRouterState, ViewerSceneStore, ViewerStoreConfig, CAMERA_VIEWS,
};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tokio::net::TcpListener;

fn is_bimcraft_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("bimc") || ext.eq_ignore_ascii_case("bimcraft")
        })
}

fn load_ir_from_path(path: &Path, family_map: Option<&Path>) -> Result<Value, String> {
    if is_bimcraft_path(path) {
        let map_paths: Vec<PathBuf> = family_map.map(|p| vec![p.to_path_buf()]).unwrap_or_default();
        let mut ir = bimcraft::convert_bimc_file(path, None, "internal", None, false)
            .map_err(|e| e.message.clone())?;
        if !map_paths.is_empty() {
            let prof = crate::family_map::resolve_family_map_cascade(&map_paths, path.parent(), true)
                .map_err(|e| e.message.clone())?;
            if !prof.is_empty() {
                let _ = crate::family_map::apply_family_map_to_ir(&mut ir, &prof);
            }
        }
        return Ok(ir);
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed reading '{}': {}", path.display(), e))?;
    let doc: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid JSON in '{}': {}", path.display(), e))?;
    if !doc.is_object() {
        return Err("IR input must be a JSON object.".to_string());
    }
    Ok(doc)
}

fn load_ir_source(source: &str, family_map: Option<&Path>) -> Result<Value, CliError> {
    if source == "-" {
        let mut raw = String::new();
        io::stdin()
            .read_to_string(&mut raw)
            .map_err(|e| CliError::new(1, "INPUT_ERROR", format!("Failed reading stdin: {}", e)))?;
        let doc: Value = serde_json::from_str(&raw)
            .map_err(|e| CliError::new(1, "INPUT_ERROR", format!("Invalid JSON on stdin: {}", e)))?;
        if !doc.is_object() {
            return Err(CliError::new(
                1,
                "INPUT_ERROR",
                "IR input must be a JSON object.",
            ));
        }
        return Ok(doc);
    }
    load_ir_from_path(Path::new(source), family_map)
        .map_err(|msg| CliError::new(1, "INPUT_ERROR", msg))
}

fn open_in_browser(url_or_path: &str) {
    #[cfg(windows)]
    {
        let _ = Command::new("cmd")
            .args(["/C", "start", "", url_or_path])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(url_or_path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(url_or_path).spawn();
    }
}

pub fn run_view(args: &ViewArgs) -> Result<u8, CliError> {
    let bind_host = args.host.trim();
    if args.out.is_none()
        && args.screenshot.is_none()
        && !args.scene_json
        && !is_loopback_host(bind_host)
        && !args.allow_lan
    {
        return Err(CliError::new(
            2,
            "UNSAFE_BIND_HOST",
            format!(
                "Refusing to bind non-loopback host {:?} without --allow-lan; use 127.0.0.1/localhost or pass --allow-lan for read-only team viewing.",
                args.host
            ),
        ));
    }

    let mode_norm = args.mode.trim().to_ascii_lowercase();
    if !matches!(
        mode_norm.as_str(),
        "auto" | "kind" | "annotations" | "diff" | "level"
    ) {
        return Err(CliError::new(
            2,
            "INVALID_ARGUMENT",
            format!(
                "Invalid --mode {:?}; expected one of: auto, kind, annotations, diff, level.",
                args.mode
            ),
        ));
    }

    let ir_doc = load_ir_source(&args.input, args.family_map.as_deref())?;
    let compare_doc = match &args.compare {
        Some(p) => Some(load_ir_source(&p.to_string_lossy(), args.family_map.as_deref())?),
        None => None,
    };
    let base_doc = match &args.base {
        Some(p) => Some(load_ir_source(&p.to_string_lossy(), args.family_map.as_deref())?),
        None => None,
    };

    let mode_opt = (mode_norm != "auto").then_some(mode_norm.clone());

    // 1. Direct JSON scene output mode (for pipes / tests / tooling)
    if args.scene_json {
        let clash_report = args
            .clash
            .then(|| run_in_process_clash(&ir_doc, base_doc.as_ref(), args.no_joint_exclusions));
        let scene = ir_to_viewer_scene(
            &ir_doc,
            compare_doc.as_ref(),
            clash_report.as_ref(),
            &SceneOptions {
                title: args.title.clone(),
                default_mode: mode_opt,
                include_meshes: true,
            },
        );
        println!(
            "{}",
            serde_json::to_string(&scene).unwrap_or_else(|_| "{}".to_string())
        );
        return Ok(0);
    }

    // 2. Self-contained offline HTML export mode (zero CDN, optional inlined Three.js bundle)
    if let Some(ref out_path) = args.out {
        let clash_report = args
            .clash
            .then(|| run_in_process_clash(&ir_doc, base_doc.as_ref(), args.no_joint_exclusions));
        let scene = ir_to_viewer_scene(
            &ir_doc,
            compare_doc.as_ref(),
            clash_report.as_ref(),
            &SceneOptions {
                title: args.title.clone(),
                default_mode: mode_opt,
                include_meshes: true,
            },
        );
        let inline_three = find_viewer_asset("bimmux-three.js", None)
            .and_then(|p| fs::read_to_string(p).ok());
        let html_str = render_viewer_html(&RenderHtmlOptions {
            scene: Some(&scene),
            title: args.title.as_deref(),
            inline_three_js: inline_three.as_deref(),
            ..Default::default()
        });
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| CliError::new(1, "IO_ERROR", e.to_string()))?;
            }
        }
        fs::write(out_path, html_str.as_bytes())
            .map_err(|e| CliError::new(1, "IO_ERROR", e.to_string()))?;
        let resolved = fs::canonicalize(out_path).unwrap_or_else(|_| out_path.clone());
        let resolved_clean = bimmux_ir::paths::clean_windows_path(&resolved);

        println!(
            "{}",
            json!({
                "ok": true,
                "mode": "html",
                "out": resolved_clean.to_string_lossy(),
                "elements": scene.get("elements").and_then(Value::as_array).map_or(0, Vec::len),
                "issues": scene.get("summary").and_then(|s| s.get("issues")).and_then(|i| i.get("total")).and_then(Value::as_u64).unwrap_or(0),
                "clashes": scene.get("clash_status").and_then(|c| c.get("total")).and_then(Value::as_u64).unwrap_or(0),
                "clash_errors": scene.get("clash_status").and_then(|c| c.get("errors")).and_then(Value::as_u64).unwrap_or(0),
                "default_mode": scene.get("default_mode").and_then(Value::as_str).unwrap_or("kind"),
            })
        );
        if !args.no_browser {
            open_in_browser(&resolved_clean.to_string_lossy());
        }
        return Ok(0);
    }

    let map_clone = args.family_map.clone();
    let loader: IrReloadFn = Arc::new(move |p: &Path| load_ir_from_path(p, map_clone.as_deref()));

    // 3. Headless WebGL PNG screenshot mode
    if let Some(ref shot_path) = args.screenshot {
        let (shot_w, shot_h) = parse_screenshot_size(&args.size)
            .map_err(|msg| CliError::new(2, "INVALID_ARGUMENT", msg))?;
        let view_norm = args.view.trim().to_ascii_lowercase();
        if !CAMERA_VIEWS.contains(&view_norm.as_str()) {
            return Err(CliError::new(
                2,
                "INVALID_ARGUMENT",
                format!("Invalid --view {:?}; supported: {}", args.view, CAMERA_VIEWS.join(", ")),
            ));
        }
        let theme_norm = args.theme.trim().to_ascii_lowercase();
        if theme_norm != "dark" && theme_norm != "light" {
            return Err(CliError::new(
                2,
                "INVALID_ARGUMENT",
                format!("Invalid --theme {:?}; expected 'dark' or 'light'.", args.theme),
            ));
        }
        let store = Arc::new(ViewerSceneStore::new(
            ir_doc,
            ViewerStoreConfig {
                input_path: None,
                compare_path: None,
                compare_doc,
                base_path: None,
                base_doc,
                auto_clash: args.clash,
                no_joint_exclusions: args.no_joint_exclusions,
                title: args.title.clone(),
                default_mode: Some(mode_norm),
                watch: false,
                loader: Some(loader),
            },
        ));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| CliError::new(1, "RUNTIME_ERROR", e.to_string()))?;
        let meta = rt
            .block_on(capture_viewer_screenshot(
                store,
                &ScreenshotOptions {
                    out_path: shot_path,
                    view: &view_norm,
                    width: shot_w,
                    height: shot_h,
                    ortho: args.ortho,
                    hide_ui: args.hide_ui,
                    theme: &theme_norm,
                    browser_bin: args.browser_bin.as_deref(),
                    hint_root: None,
                },
            ))
            .map_err(|msg| {
                let code = if msg.contains("No Chromium/Chrome/Edge") {
                    "BROWSER_NOT_FOUND"
                } else {
                    "SCREENSHOT_ERROR"
                };
                CliError::new(1, code, msg)
            })?;
        println!("{}", meta);
        return Ok(0);
    }

    // 4. Live read-only Axum HTTP server mode
    let input_path = (args.input != "-").then(|| PathBuf::from(&args.input));
    let watch_enabled = args.watch && input_path.is_some();
    let watch_poll_ms = if watch_enabled { 1000 } else { 0 };
    let store = Arc::new(ViewerSceneStore::new(
        ir_doc,
        ViewerStoreConfig {
            input_path,
            compare_path: args.compare.clone(),
            compare_doc,
            base_path: args.base.clone(),
            base_doc,
            auto_clash: args.clash,
            no_joint_exclusions: args.no_joint_exclusions,
            title: args.title.clone(),
            default_mode: Some(mode_norm),
            watch: watch_enabled,
            loader: Some(loader),
        },
    ));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| CliError::new(1, "RUNTIME_ERROR", e.to_string()))?;

    rt.block_on(async move {
        let bind_addr: SocketAddr = format!("{}:{}", bind_host, args.port)
            .parse()
            .or_else(|_| {
                let ip = if bind_host.eq_ignore_ascii_case("localhost") {
                    "127.0.0.1"
                } else {
                    bind_host
                };
                format!("{}:{}", ip, args.port).parse()
            })
            .map_err(|e| CliError::new(2, "INVALID_HOST", format!("Invalid host/port: {}", e)))?;

        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|e| CliError::new(1, "BIND_ERROR", format!("Failed binding {}: {}", bind_addr, e)))?;
        let actual_port = listener
            .local_addr()
            .map_err(|e| CliError::new(1, "BIND_ERROR", e.to_string()))?
            .port();
        let display_host = if bind_host == "0.0.0.0" {
            "127.0.0.1"
        } else {
            bind_host
        };
        let url = format!("http://{}:{}/", display_host, actual_port);
        let (payload, _, _) = store.snapshot();

        println!(
            "{}",
            json!({
                "ok": true,
                "mode": "server",
                "url": url,
                "host": bind_host,
                "port": actual_port,
                "watch": watch_poll_ms > 0,
                "elements": payload.get("elements").and_then(Value::as_array).map_or(0, Vec::len),
                "clash_checked": payload.get("clash_status").and_then(|c| c.get("checked")).and_then(Value::as_bool).unwrap_or(false),
                "clashes": payload.get("clash_status").and_then(|c| c.get("total")).and_then(Value::as_u64).unwrap_or(0),
                "default_mode": payload.get("default_mode").and_then(Value::as_str).unwrap_or("kind"),
            })
        );
        let _ = io::Write::flush(&mut io::stdout());

        if !args.no_browser {
            open_in_browser(&url);
        }

        serve_viewer(
            listener,
            ViewerRouterState {
                store,
                watch_poll_ms,
                hint_root: None,
            },
        )
        .await
        .map_err(|e| CliError::new(1, "SERVER_ERROR", e))?;
        Ok(0)
    })
}
