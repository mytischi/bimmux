//! Shared zero-CDN Viewport Stage HTML renderer and synchronous headless Chromium
//! screenshot engine used by `bimmux render` and `bimmux-cockpit`.
//!
//! Zero `tokio` and zero `axum` dependencies: Cockpit owns the interactive web/desktop
//! server, while `bimmux render` uses a tiny stdlib loopback socket for one-shot headless
//! Chromium PNG captures.

use bimmux_clash::{
    bodies_from_ir_with_diagnostics, incremental_to_clash_report, run_clash_detection,
    run_incremental_clash, ClashMatrixConfig,
};
use bimmux_geom::bpv1::{pack_ir_to_bpv1, PackOptions};
use bimmux_geom::scene::{ir_to_viewer_scene, SceneOptions};
use bimmux_ir::errors::now_ms;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Embedded copy of `ui/viewer_template.html` so standalone binaries work from any folder.
pub const VIEWER_TEMPLATE_HTML: &str = include_str!("../../../ui/viewer_template.html");

pub const CAMERA_VIEWS: &[&str] = &[
    "iso", "iso_ne", "iso_nw", "iso_sw", "top", "plan", "bottom", "front", "south", "back",
    "north", "right", "east", "left", "west",
];

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Escape characters that can prematurely close an HTML `<script>` tag or break JS parsing.
pub fn escape_json_for_script_tag(raw_json: &str) -> String {
    raw_json
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Escape plain text for safe insertion into HTML `<title>` or attributes.
pub fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

/// Locate a built viewer JS bundle (`bimmux-webgpu.js` or `bimmux-three.js`) across dev & installed layouts.
pub fn find_viewer_asset(asset_name: &str, hint_root: Option<&Path>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(root) = hint_root {
        candidates.push(root.join("ui").join("webgpu").join("dist").join(asset_name));
        candidates.push(
            root.join("app")
                .join("ui")
                .join("webgpu")
                .join("dist")
                .join(asset_name),
        );
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            candidates.push(
                bin_dir
                    .join("..")
                    .join("app")
                    .join("ui")
                    .join("webgpu")
                    .join("dist")
                    .join(asset_name),
            );
            candidates.push(
                bin_dir
                    .join("..")
                    .join("..")
                    .join("ui")
                    .join("webgpu")
                    .join("dist")
                    .join(asset_name),
            );
            candidates.push(
                bin_dir
                    .join("..")
                    .join("..")
                    .join("..")
                    .join("ui")
                    .join("webgpu")
                    .join("dist")
                    .join(asset_name),
            );
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("ui").join("webgpu").join("dist").join(asset_name));
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(local_app)
                .join("bimmux")
                .join("app")
                .join("ui")
                .join("webgpu")
                .join("dist")
                .join(asset_name),
        );
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Load `ui/viewer_template.html` from disk if present under `hint_root`, else use the embedded copy.
pub fn load_viewer_template(hint_root: Option<&Path>) -> String {
    if let Some(root) = hint_root {
        let disk = root.join("ui").join("viewer_template.html");
        if let Ok(text) = fs::read_to_string(&disk) {
            return text;
        }
    }
    VIEWER_TEMPLATE_HTML.to_string()
}

#[derive(Debug, Clone, Default)]
pub struct RenderHtmlOptions<'a> {
    pub scene: Option<&'a Value>,
    pub api_url: Option<&'a str>,
    pub bin_api_url: Option<&'a str>,
    pub webgpu_asset_url: Option<&'a str>,
    pub three_asset_url: Option<&'a str>,
    pub clash_api_url: Option<&'a str>,
    pub watch_poll_ms: u64,
    pub embedded_mode: bool,
    pub readonly: bool,
    pub title: Option<&'a str>,
    /// Optional local `bimmux-three.js` source to inline for air-gapped rendering.
    pub inline_three_js: Option<&'a str>,
    /// Optional repo root override for live-editing `ui/viewer_template.html`.
    pub hint_root: Option<&'a Path>,
}

/// Render `viewer_template.html` with XSS-safe JSON bootstrap and zero external CDN links.
pub fn render_viewer_html(opts: &RenderHtmlOptions<'_>) -> String {
    let tpl = load_viewer_template(opts.hint_root);
    let effective_title = opts
        .title
        .or_else(|| {
            opts.scene
                .and_then(|s| s.get("title"))
                .and_then(Value::as_str)
        })
        .unwrap_or("bimmux Viewport Stage");

    let mut config = json!({
        "scene": opts.scene,
        "apiUrl": opts.api_url,
        "binApiUrl": opts.bin_api_url,
        "webgpuAssetUrl": opts.webgpu_asset_url,
        "threeAssetUrl": opts.three_asset_url,
        "clashApiUrl": opts.clash_api_url,
        "watchPollMs": opts.watch_poll_ms,
        "embeddedMode": opts.embedded_mode,
        "title": effective_title,
    });
    if opts.readonly {
        config["readonly"] = Value::Bool(true);
    }

    let raw_json = serde_json::to_string(&config).unwrap_or_else(|_| "{}".to_string());
    let safe_json = escape_json_for_script_tag(&raw_json);
    let safe_title = escape_html(effective_title);

    let three_inline_block = match opts.inline_three_js {
        Some(js) if !js.trim().is_empty() => {
            let safe_js = js
                .replace("</script", "<\\/script")
                .replace("</SCRIPT", "<\\/SCRIPT");
            format!("<script type=\"module\">\n{}\n</script>", safe_js)
        }
        _ => String::new(),
    };

    tpl.replace("<!-- __BIMMUX_THREE_INLINE__ -->", &three_inline_block)
        .replace("__BIMMUX_BOOTSTRAP__", &safe_json)
        .replace("__BIMMUX_VIEW_BOOTSTRAP__", &safe_json)
        .replace("__BIMMUX_TITLE__", &safe_title)
        .replace("__BIMMUX_VIEW_TITLE__", &safe_title)
}

/// Run in-process full or incremental Rust clash detection (`parry3d-f64` + `rstar` + `rayon`).
pub fn run_in_process_clash(
    ir_doc: &Value,
    base_doc: Option<&Value>,
    no_joint_exclusions: bool,
) -> Value {
    let mut cfg = ClashMatrixConfig::default();
    if no_joint_exclusions {
        cfg.ignore_construction_joints = false;
    }
    let res = bodies_from_ir_with_diagnostics(ir_doc, "viewer", None, None);
    if let Some(base) = base_doc {
        let base_res = bodies_from_ir_with_diagnostics(base, "base", None, None);
        let mut inc = run_incremental_clash(&base_res.bodies, &res.bodies, &cfg);
        inc.geometry_warnings.extend(base_res.warnings);
        inc.geometry_warnings.extend(res.warnings);
        let full = incremental_to_clash_report(&inc, cfg.cluster_radius_mm);
        serde_json::to_value(&full).unwrap_or_else(|_| json!({}))
    } else {
        let mut report = run_clash_detection(&res.bodies, &cfg);
        report.geometry_warnings = res.warnings;
        serde_json::to_value(&report).unwrap_or_else(|_| json!({}))
    }
}

/// Parse `<width>x<height>` (e.g. `1440x900` or `1920×1080`) within safe Chromium bounds (`320..=4096`).
pub fn parse_screenshot_size(raw: &str) -> Result<(u32, u32), String> {
    let clean = raw.trim().to_ascii_lowercase().replace('×', "x");
    let parts: Vec<&str> = clean.split('x').collect();
    if parts.len() != 2 {
        return Err(format!(
            "Invalid --size {:?}; expected WxH such as 1440x900.",
            raw
        ));
    }
    let w: u32 = parts[0]
        .trim()
        .parse()
        .map_err(|_| format!("Invalid --size {:?}; expected WxH such as 1440x900.", raw))?;
    let h: u32 = parts[1]
        .trim()
        .parse()
        .map_err(|_| format!("Invalid --size {:?}; expected WxH such as 1440x900.", raw))?;
    if !(320..=4096).contains(&w) || !(240..=4096).contains(&h) {
        return Err(format!(
            "Screenshot size {}x{} out of range (320..4096 x 240..4096).",
            w, h
        ));
    }
    Ok((w, h))
}

/// Discover a Chromium / Chrome / Edge binary for headless rendering.
pub fn find_headless_browser(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    if let Ok(env_p) = std::env::var("BIMMUX_BROWSER_BIN") {
        let p = PathBuf::from(env_p.trim());
        if p.is_file() {
            return Some(p);
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        for env_key in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
            if let Ok(root) = std::env::var(env_key) {
                let r = PathBuf::from(root);
                candidates.push(r.join("Google\\Chrome\\Application\\chrome.exe"));
                candidates.push(r.join("Microsoft\\Edge\\Application\\msedge.exe"));
                candidates.push(r.join("Chromium\\Application\\chrome.exe"));
                candidates.push(r.join("BraveSoftware\\Brave-Browser\\Application\\brave.exe"));
            }
        }
    }
    #[cfg(not(windows))]
    {
        for p in [
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ] {
            candidates.push(PathBuf::from(p));
        }
    }

    for p in candidates {
        if p.is_file() {
            return Some(p);
        }
    }

    if let Ok(path_env) = std::env::var("PATH") {
        let names: &[&str] = if cfg!(windows) {
            &["chrome.exe", "msedge.exe", "chromium.exe"]
        } else {
            &[
                "google-chrome",
                "chromium",
                "chromium-browser",
                "microsoft-edge",
            ]
        };
        for dir in std::env::split_paths(&path_env) {
            for name in names {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

pub struct RenderSceneInput<'a> {
    pub ir_doc: &'a Value,
    pub compare_doc: Option<&'a Value>,
    pub base_doc: Option<&'a Value>,
    pub run_clash: bool,
    pub no_joint_exclusions: bool,
    pub title: Option<&'a str>,
    pub default_mode: Option<&'a str>,
}

pub struct ScreenshotOptions<'a> {
    pub out_path: &'a Path,
    pub view: &'a str,
    pub width: u32,
    pub height: u32,
    pub ortho: bool,
    pub hide_ui: bool,
    pub theme: &'a str,
    pub browser_bin: Option<&'a Path>,
    pub hint_root: Option<&'a Path>,
}

struct OneShotAssets {
    html: Vec<u8>,
    scene_json: Vec<u8>,
    bpv1_yup: Option<Vec<u8>>,
    bpv1_zup: Option<Vec<u8>>,
    webgpu_js: Option<Vec<u8>>,
    three_js: Option<Vec<u8>>,
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        status,
        content_type,
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn handle_one_shot_connection(mut stream: TcpStream, assets: Arc<OneShotAssets>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut buf = [0u8; 4096];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let req_line = String::from_utf8_lossy(&buf[..n])
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    if method != "GET" && method != "HEAD" {
        write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "application/json",
            &[],
            br#"{"ok":false,"error":{"code":"READ_ONLY"}}"#,
        );
        return;
    }

    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let head_only = method == "HEAD";

    match path {
        "/" | "/index.html" => {
            let body = if head_only { &[][..] } else { &assets.html[..] };
            write_http_response(&mut stream, "200 OK", "text/html; charset=utf-8", &[], body);
        }
        "/api/scene" => {
            let body = if head_only {
                &[][..]
            } else {
                &assets.scene_json[..]
            };
            write_http_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                &[],
                body,
            );
        }
        "/api/scene.bin" => {
            let want_yup = query.split('&').any(|kv| kv == "yup=1" || kv == "yup=true");
            let chosen = if want_yup {
                assets.bpv1_yup.as_deref()
            } else {
                assets.bpv1_zup.as_deref()
            };
            if let Some(bytes) = chosen {
                let body = if head_only { &[][..] } else { bytes };
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/octet-stream",
                    &[("X-Bimmux-Format", "BPV1")],
                    body,
                );
            } else {
                write_http_response(
                    &mut stream,
                    "404 Not Found",
                    "application/json",
                    &[],
                    br#"{"ok":false,"error":"bpv1_unavailable"}"#,
                );
            }
        }
        "/bimmux-webgpu.js" => {
            if let Some(bytes) = assets.webgpu_js.as_deref() {
                let body = if head_only { &[][..] } else { bytes };
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/javascript; charset=utf-8",
                    &[],
                    body,
                );
            } else {
                write_http_response(&mut stream, "404 Not Found", "text/plain", &[], b"not found");
            }
        }
        "/bimmux-three.js" => {
            if let Some(bytes) = assets.three_js.as_deref() {
                let body = if head_only { &[][..] } else { bytes };
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/javascript; charset=utf-8",
                    &[],
                    body,
                );
            } else {
                write_http_response(&mut stream, "404 Not Found", "text/plain", &[], b"not found");
            }
        }
        _ => {
            write_http_response(&mut stream, "404 Not Found", "text/plain", &[], b"not found");
        }
    }
}

fn spawn_one_shot_server(
    assets: Arc<OneShotAssets>,
) -> Result<(u16, Arc<AtomicBool>, thread::JoinHandle<()>), String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("Failed binding temporary render socket: {}", e))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("Failed setting nonblocking socket: {}", e))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = stop.clone();

    let handle = thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let a = assets.clone();
                    thread::spawn(move || handle_one_shot_connection(stream, a));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(12));
                }
                Err(_) => break,
            }
        }
    });
    Ok((port, stop, handle))
}

/// Synchronously capture a headless WebGL/WebGPU PNG render of a Scene/BIM IR document
/// using Chromium/Chrome/Edge with zero `tokio`/`axum` overhead.
pub fn capture_viewer_screenshot(
    scene_input: &RenderSceneInput<'_>,
    opts: &ScreenshotOptions<'_>,
) -> Result<Value, String> {
    let browser = find_headless_browser(opts.browser_bin).ok_or_else(|| {
        "No Chromium/Chrome/Edge browser found for `bimmux render` (install Chrome/Edge/Chromium or pass --browser-bin / BIMMUX_BROWSER_BIN).".to_string()
    })?;

    if let Some(parent) = opts.out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let out_abs = if opts.out_path.is_absolute() {
        opts.out_path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(opts.out_path)
    };

    let clash_report = scene_input.run_clash.then(|| {
        run_in_process_clash(
            scene_input.ir_doc,
            scene_input.base_doc,
            scene_input.no_joint_exclusions,
        )
    });
    let payload = ir_to_viewer_scene(
        scene_input.ir_doc,
        scene_input.compare_doc,
        clash_report.as_ref(),
        &SceneOptions {
            title: scene_input.title.map(String::from),
            default_mode: scene_input.default_mode.map(String::from),
            include_meshes: true,
            ..Default::default()
        },
    );
    let scene_json = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let bpv1_yup = pack_ir_to_bpv1(
        scene_input.ir_doc,
        &PackOptions {
            y_up: true,
            ..Default::default()
        },
    )
    .ok()
    .map(|(b, _)| b);
    let bpv1_zup = pack_ir_to_bpv1(
        scene_input.ir_doc,
        &PackOptions {
            y_up: false,
            ..Default::default()
        },
    )
    .ok()
    .map(|(b, _)| b);

    let webgpu_js = find_viewer_asset("bimmux-webgpu.js", opts.hint_root)
        .and_then(|p| fs::read(p).ok());
    let three_js =
        find_viewer_asset("bimmux-three.js", opts.hint_root).and_then(|p| fs::read(p).ok());

    let html = render_viewer_html(&RenderHtmlOptions {
        scene: None,
        api_url: Some("/api/scene"),
        bin_api_url: Some("/api/scene.bin"),
        webgpu_asset_url: webgpu_js.as_ref().map(|_| "/bimmux-webgpu.js"),
        three_asset_url: three_js.as_ref().map(|_| "/bimmux-three.js"),
        clash_api_url: None,
        watch_poll_ms: 0,
        embedded_mode: true,
        readonly: true,
        title: scene_input.title,
        inline_three_js: None,
        hint_root: opts.hint_root,
    })
    .into_bytes();

    let assets = Arc::new(OneShotAssets {
        html,
        scene_json,
        bpv1_yup,
        bpv1_zup,
        webgpu_js,
        three_js,
    });

    let (port, stop, srv_handle) = spawn_one_shot_server(assets)?;

    let mut q_parts = vec![format!("view={}", opts.view)];
    if opts.view == "plan" {
        q_parts.push("plan=1".into());
        q_parts.push("ortho=1".into());
    }
    if opts.hide_ui {
        q_parts.push("ui=0".into());
    }
    if opts.ortho {
        q_parts.push("ortho=1".into());
    }
    if opts.theme == "light" || opts.theme == "dark" {
        q_parts.push(format!("theme={}", opts.theme));
    }
    let target_url = format!("http://127.0.0.1:{}/?{}", port, q_parts.join("&"));

    let prof_dir = std::env::temp_dir().join(format!(
        "bimmux_render_{}_{}",
        std::process::id(),
        now_ms()
    ));
    let _ = fs::create_dir_all(&prof_dir);

    let mut cmd = Command::new(&browser);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let run_res = cmd
        .args([
            "--headless=new",
            &format!("--user-data-dir={}", prof_dir.display()),
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-gpu-sandbox",
            "--enable-webgl",
            "--use-gl=angle",
            "--use-angle=swiftshader",
            "--enable-unsafe-swiftshader",
            &format!("--window-size={},{}", opts.width, opts.height),
            "--virtual-time-budget=6000",
            &format!("--screenshot={}", out_abs.display()),
            &target_url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();

    stop.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
    let _ = fs::remove_dir_all(&prof_dir);

    let proc_out = run_res.map_err(|e| format!("Failed launching browser: {}", e))?;
    if !proc_out.status.success() || !out_abs.is_file() {
        let err_tail = String::from_utf8_lossy(&proc_out.stderr);
        let out_tail = String::from_utf8_lossy(&proc_out.stdout);
        let msg = if !err_tail.trim().is_empty() {
            err_tail.trim()
        } else {
            out_tail.trim()
        };
        return Err(format!(
            "Headless browser render failed (rc={:?}): {}",
            proc_out.status.code(),
            if msg.is_empty() {
                "output PNG not created"
            } else {
                msg
            }
        ));
    }
    let bytes = fs::read(&out_abs).map_err(|e| e.to_string())?;
    if bytes.len() < 8 || &bytes[..8] != PNG_SIGNATURE {
        return Err(format!(
            "Rendered file {} is not a valid PNG image.",
            out_abs.display()
        ));
    }

    Ok(json!({
        "ok": true,
        "mode": "render",
        "out": out_abs.to_string_lossy(),
        "width": opts.width,
        "height": opts.height,
        "view": opts.view,
        "ortho": opts.ortho,
        "hide_ui": opts.hide_ui,
        "theme": opts.theme,
        "bytes": bytes.len(),
        "browser": browser.to_string_lossy(),
        "elements": payload.get("elements").and_then(Value::as_array).map_or(0, Vec::len),
        "issues": payload.get("summary").and_then(|s| s.get("issues")).and_then(|i| i.get("total")).and_then(Value::as_u64).unwrap_or(0),
        "clashes": payload.get("clash_status").and_then(|c| c.get("total")).and_then(Value::as_u64).unwrap_or(0),
        "clash_errors": payload.get("clash_status").and_then(|c| c.get("errors")).and_then(Value::as_u64).unwrap_or(0),
        "default_mode": payload.get("default_mode").and_then(Value::as_str).unwrap_or("kind"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_http(port: u16, req: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf);
        let text = String::from_utf8_lossy(&buf).to_string();
        let status = text
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(0);
        (status, text)
    }

    #[test]
    fn rendered_html_has_zero_external_cdns_and_escapes_script_tags() {
        let scene = json!({
            "title": "Test </script><script>alert(1)</script>",
            "elements": []
        });
        let html = render_viewer_html(&RenderHtmlOptions {
            scene: Some(&scene),
            title: Some("A & B <test>"),
            ..Default::default()
        });
        assert!(!html.contains("cdn.jsdelivr.net"));
        assert!(!html.contains("fonts.googleapis.com"));
        assert!(!html.contains("</script><script>alert(1)</script>"));
        assert!(html.contains("A &amp; B &lt;test&gt;"));
    }

    #[test]
    fn parse_screenshot_size_validates_bounds() {
        assert_eq!(parse_screenshot_size("1440x900").unwrap(), (1440, 900));
        assert_eq!(parse_screenshot_size("1920×1080").unwrap(), (1920, 1080));
        assert!(parse_screenshot_size("100x100").is_err());
        assert!(parse_screenshot_size("bad").is_err());
    }

    #[test]
    fn sync_one_shot_server_serves_scene_bpv1_and_blocks_post() {
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                {
                    "kind": "wall", "sync_key": "w1", "height": 3000.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] }
                }
            ]
        });
        let scene = ir_to_viewer_scene(&doc, None, None, &SceneOptions::default());
        let (bpv1, _) = pack_ir_to_bpv1(&doc, &PackOptions { y_up: true, ..Default::default() }).unwrap();
        let assets = Arc::new(OneShotAssets {
            html: b"<html>ok</html>".to_vec(),
            scene_json: serde_json::to_vec(&scene).unwrap(),
            bpv1_yup: Some(bpv1),
            bpv1_zup: None,
            webgpu_js: Some(b"console.log(1);".to_vec()),
            three_js: None,
        });
        let (port, stop, handle) = spawn_one_shot_server(assets).unwrap();

        let (st_scene, body_scene) =
            raw_http(port, "GET /api/scene HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        assert_eq!(st_scene, 200);
        assert!(body_scene.contains("\"w1\""));

        let (st_bin, body_bin) = raw_http(
            port,
            "GET /api/scene.bin?yup=1 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(st_bin, 200);
        assert!(body_bin.contains("X-Bimmux-Format: BPV1"));
        assert!(body_bin.contains("BPV1"));

        let (st_post, body_post) = raw_http(
            port,
            "POST /api/scene HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        );
        assert_eq!(st_post, 405);
        assert!(body_post.contains("READ_ONLY"));

        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }
}
