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
use bimmux_geom::section::{SectionAxis, SectionCutPlane};
use bimmux_ir::errors::now_ms;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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

/// Close-up crop window in model millimeters for `bimmux render --crop`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RenderCrop {
    /// 2D rectangle `[u0, v0, u1, v1]` in model mm on the cut/view plane's axes:
    /// - `--plan-cut` / `top` / `plan` / `bottom`: `x0,y0,x1,y1`
    /// - `--section y=...` / `front` / `south` / `back` / `north`: `x0,z0,x1,z1`
    /// - `--section x=...` / `left` / `west` / `right` / `east`: `y0,z0,y1,z1`
    Rect2d { u0: f64, v0: f64, u1: f64, v1: f64 },
    /// 3D model bounding box `[x0, y0, z0, x1, y1, z1]` in model mm.
    Box3d { min: [f64; 3], max: [f64; 3] },
}

/// Parse `--crop` specification: either 4 comma-separated numbers `u0,v0,u1,v1` (2D frame in mm)
/// or 6 comma-separated numbers `x0,y0,z0,x1,y1,z1` (3D box in mm).
pub fn parse_crop_spec(raw: &str) -> Result<RenderCrop, String> {
    let nums: Result<Vec<f64>, _> = raw
        .split(',')
        .map(|s| s.trim().parse::<f64>())
        .collect();
    let vals = nums.map_err(|_| {
        format!(
            "Invalid --crop {:?}; expected 'u0,v0,u1,v1' or 'x0,y0,z0,x1,y1,z1' in millimeters.",
            raw
        )
    })?;
    if vals.iter().any(|v| !v.is_finite()) {
        return Err(format!("Invalid --crop {:?}; all coordinates must be finite.", raw));
    }
    match vals.as_slice() {
        [a0, b0, a1, b1] => {
            let (u0, u1) = (a0.min(*a1), a0.max(*a1));
            let (v0, v1) = (b0.min(*b1), b0.max(*b1));
            if u1 - u0 < 1.0 || v1 - v0 < 1.0 {
                return Err(format!(
                    "Invalid --crop {:?}; crop width and height must each be >= 1 mm.",
                    raw
                ));
            }
            Ok(RenderCrop::Rect2d { u0, v0, u1, v1 })
        }
        [x0, y0, z0, x1, y1, z1] => {
            let mn = [x0.min(*x1), y0.min(*y1), z0.min(*z1)];
            let mx = [x0.max(*x1), y0.max(*y1), z0.max(*z1)];
            if (mx[0] - mn[0]) < 1.0 && (mx[1] - mn[1]) < 1.0 && (mx[2] - mn[2]) < 1.0 {
                return Err(format!(
                    "Invalid --crop {:?}; 3D crop box must have non-zero extent.",
                    raw
                ));
            }
            Ok(RenderCrop::Box3d { min: mn, max: mx })
        }
        _ => Err(format!(
            "Invalid --crop {:?}; expected 4 numbers (u0,v0,u1,v1) or 6 numbers (x0,y0,z0,x1,y1,z1) in mm.",
            raw
        )),
    }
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
    pub section: Option<SectionCutPlane>,
    pub crop: Option<RenderCrop>,
    pub show_zones: bool,
}

struct OneShotAssets {
    html: Vec<u8>,
    scene_json: Vec<u8>,
    bpv1_yup: Option<Vec<u8>>,
    bpv1_zup: Option<Vec<u8>>,
    webgpu_js: Option<Vec<u8>>,
    three_js: Option<Vec<u8>>,
    /// Rendering engine reported by the page once the model is on screen (`/api/ready?engine=<name>`).
    ready_engine: Mutex<Option<String>>,
}

/// Virtual time budget (ms) and engine override per screenshot attempt. A slow machine can use up the first budget
/// before the model is drawn; WebGL starts faster than WebGPU without a GPU.
const RENDER_ATTEMPTS: [(u32, &str); 3] = [(6_000, ""), (20_000, "&engine=webgl"), (60_000, "&engine=webgl")];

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
        "/api/ready" => {
            let engine = query.split('&').find_map(|kv| kv.strip_prefix("engine=")).unwrap_or("unknown");
            *assets.ready_engine.lock().unwrap() = Some(engine.to_string());
            write_http_response(&mut stream, "200 OK", "application/json", &[], b"{\"ok\":true}");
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
            section_plane: opts.section,
            ..Default::default()
        },
    );
    let scene_json = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let bpv1_yup = pack_ir_to_bpv1(
        scene_input.ir_doc,
        &PackOptions {
            y_up: true,
            section_plane: opts.section,
            ..Default::default()
        },
    )
    .ok()
    .map(|(b, _)| b);
    let bpv1_zup = pack_ir_to_bpv1(
        scene_input.ir_doc,
        &PackOptions {
            y_up: false,
            section_plane: opts.section,
            ..Default::default()
        },
    )
    .ok()
    .map(|(b, _)| b);

    let effective_view = opts
        .section
        .map(|s| s.view_preset())
        .unwrap_or(opts.view);
    let effective_ortho = opts.ortho || opts.section.is_some();

    let camera_override = compute_render_camera_override(
        &payload,
        effective_view,
        effective_ortho,
        opts.width,
        opts.height,
        opts.section,
        opts.crop,
    )?;

    let webgpu_js = find_viewer_asset("bimmux-webgpu.js", opts.hint_root)
        .and_then(|p| fs::read(p).ok());
    let three_js =
        find_viewer_asset("bimmux-three.js", opts.hint_root).and_then(|p| fs::read(p).ok());

    let mut html_str = render_viewer_html(&RenderHtmlOptions {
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
    });
    // Once the model is shown, set the camera (again after late layout changes) and report that the picture is complete.
    let cam_raw = camera_override
        .map(|cam| escape_json_for_script_tag(&cam.to_string()))
        .unwrap_or_else(|| "null".to_string());
    let hook = format!(
        "<script>(function(){{const st={cam_raw};const root=document.documentElement;\
         const apply=()=>{{if(st)window.postMessage({{type:\"bimmux:setCameraState\",state:st,animate:false}},\"*\");}};\
         const wait=()=>{{const engine=root.dataset.bimmuxReady;if(!engine){{setTimeout(wait,50);return;}}\
         apply();setTimeout(apply,350);setTimeout(apply,1000);setTimeout(()=>fetch(\"/api/ready?engine=\"+engine),1300);}};\
         wait();}})();</script></body>"
    );
    if html_str.contains("</body>") {
        html_str = html_str.replacen("</body>", &hook, 1);
    } else {
        html_str.push_str(&hook);
    }
    let html = html_str.into_bytes();

    let assets = Arc::new(OneShotAssets {
        html,
        scene_json,
        bpv1_yup,
        bpv1_zup,
        webgpu_js,
        three_js,
        ready_engine: Mutex::new(None),
    });

    let (port, stop, srv_handle) = spawn_one_shot_server(assets.clone())?;

    let mut q_parts = vec![format!("view={}", effective_view)];
    if effective_view == "plan" && opts.section.is_none() {
        q_parts.push("plan=1".into());
        q_parts.push("ortho=1".into());
    }
    if opts.hide_ui {
        q_parts.push("ui=0".into());
    }
    if effective_ortho {
        q_parts.push("ortho=1".into());
    }
    if opts.theme == "light" || opts.theme == "dark" {
        q_parts.push(format!("theme={}", opts.theme));
    }
    if opts.show_zones {
        q_parts.push("zones=1".into());
    }
    let target_url = format!("http://127.0.0.1:{}/?{}", port, q_parts.join("&"));

    let mut run_res = Err(std::io::Error::other("not started"));
    let mut ready_engine: Option<String> = None;
    for (budget_ms, engine_query) in RENDER_ATTEMPTS {
        let _ = fs::remove_file(&out_abs);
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
        run_res = cmd.args([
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
            &format!("--virtual-time-budget={budget_ms}"),
            &format!("--screenshot={}", out_abs.display()),
            &format!("{target_url}{engine_query}"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
        let _ = fs::remove_dir_all(&prof_dir);
        ready_engine = assets.ready_engine.lock().unwrap().take();
        if ready_engine.is_some() || run_res.is_err() {
            break;
        }
    }

    stop.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();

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

    let Some(engine) = ready_engine else {
        let _ = fs::remove_file(&out_abs);
        return Err("The model was not drawn in time, so no picture was saved. Close other heavy programs and try again.".to_string());
    };
    if engine == "canvas" && opts.section.is_some() {
        let _ = fs::remove_file(&out_abs);
        return Err("Sections need the viewer bundle (`ui/webgpu/dist`), which is missing. Reinstall bimmux or build `ui/webgpu`.".to_string());
    }

    let section_summary = opts.section.map(|s| {
        json!({
            "axis": match s.axis { SectionAxis::X => "x", SectionAxis::Y => "y", SectionAxis::Z => "z" },
            "coord_mm": s.coord_mm,
            "look_direction": s.look_direction_label(),
        })
    });
    let crop_summary = opts.crop.map(|c| match c {
        RenderCrop::Rect2d { u0, v0, u1, v1 } => json!([u0, v0, u1, v1]),
        RenderCrop::Box3d { min, max } => json!([min[0], min[1], min[2], max[0], max[1], max[2]]),
    });

    Ok(json!({
        "ok": true,
        "mode": "render",
        "out": out_abs.to_string_lossy(),
        "width": opts.width,
        "height": opts.height,
        "view": effective_view,
        "ortho": effective_ortho,
        "hide_ui": opts.hide_ui,
        "theme": opts.theme,
        "section": section_summary,
        "crop": crop_summary,
        "bytes": bytes.len(),
        "browser": browser.to_string_lossy(),
        "engine": engine,
        "elements": payload.get("elements").and_then(Value::as_array).map_or(0, Vec::len),
        "issues": payload.get("summary").and_then(|s| s.get("issues")).and_then(|i| i.get("total")).and_then(Value::as_u64).unwrap_or(0),
        "clashes": payload.get("clash_status").and_then(|c| c.get("total")).and_then(Value::as_u64).unwrap_or(0),
        "clash_errors": payload.get("clash_status").and_then(|c| c.get("errors")).and_then(Value::as_u64).unwrap_or(0),
        "default_mode": payload.get("default_mode").and_then(Value::as_str).unwrap_or("kind"),
    }))
}

/// Compute exact orthographic camera `{ pos, target, up, ortho, zoom }` in metres for
/// `--section`, `--plan-cut`, and/or `--crop`.
fn compute_render_camera_override(
    payload: &Value,
    effective_view: &str,
    effective_ortho: bool,
    width: u32,
    height: u32,
    section: Option<SectionCutPlane>,
    crop: Option<RenderCrop>,
) -> Result<Option<Value>, String> {
    if section.is_none() && crop.is_none() {
        return Ok(None);
    }

    let parse_vec3 = |val: Option<&Value>, fallback: [f64; 3]| -> [f64; 3] {
        val.and_then(Value::as_array)
            .filter(|a| a.len() >= 3)
            .and_then(|a| Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?]))
            .unwrap_or(fallback)
    };
    let bb = payload.get("bbox_m");
    let smin = parse_vec3(bb.and_then(|b| b.get("min")), [-5.0, -5.0, 0.0]);
    let smax = parse_vec3(bb.and_then(|b| b.get("max")), [5.0, 5.0, 3.0]);
    let scenter = [
        0.5 * (smin[0] + smax[0]),
        0.5 * (smin[1] + smax[1]),
        0.5 * (smin[2] + smax[2]),
    ];

    // Resolve view direction (look vector from camera toward target) and axis-aligned frame
    let (axis_opt, look_dir) = if let Some(sec) = section {
        (Some(sec.axis), sec.look_dir())
    } else {
        match effective_view {
            "top" | "plan" => (Some(SectionAxis::Z), [0.0, 0.0, -1.0]),
            "bottom" => (Some(SectionAxis::Z), [0.0, 0.0, 1.0]),
            "front" | "south" => (Some(SectionAxis::Y), [0.0, 1.0, 0.0]),
            "back" | "north" => (Some(SectionAxis::Y), [0.0, -1.0, 0.0]),
            "left" | "west" => (Some(SectionAxis::X), [1.0, 0.0, 0.0]),
            "right" | "east" => (Some(SectionAxis::X), [-1.0, 0.0, 0.0]),
            "iso_ne" => (None, [-0.72, -0.72, -0.56]),
            "iso_nw" => (None, [0.72, -0.72, -0.56]),
            "iso_sw" => (None, [0.72, 0.72, -0.56]),
            _ => (None, [-0.72, 0.72, -0.58]),
        }
    };
    let lnorm = (look_dir[0] * look_dir[0] + look_dir[1] * look_dir[1] + look_dir[2] * look_dir[2]).sqrt();
    let look = [look_dir[0] / lnorm, look_dir[1] / lnorm, look_dir[2] / lnorm];

    let (target, w_m, h_m, depth_m) = match crop {
        Some(RenderCrop::Rect2d { u0, v0, u1, v1 }) => {
            let axis = axis_opt.ok_or_else(|| {
                "4-value --crop u0,v0,u1,v1 requires --section, --plan-cut, or an axis-aligned --view (top, plan, front, back, left, right); use 6-value x0,y0,z0,x1,y1,z1 for 3D views.".to_string()
            })?;
            let (u0m, u1m, v0m, v1m) = (u0 * 0.001, u1 * 0.001, v0 * 0.001, v1 * 0.001);
            let um = 0.5 * (u0m + u1m);
            let vm = 0.5 * (v0m + v1m);
            let wm = (u1m - u0m).max(0.05);
            let hm = (v1m - v0m).max(0.05);
            match axis {
                SectionAxis::Z => ([um, vm, scenter[2]], wm, hm, (smax[2] - smin[2]).abs().max(1.0)),
                SectionAxis::Y => ([um, scenter[1], vm], wm, hm, (smax[1] - smin[1]).abs().max(1.0)),
                SectionAxis::X => ([scenter[0], um, vm], wm, hm, (smax[0] - smin[0]).abs().max(1.0)),
            }
        }
        Some(RenderCrop::Box3d { min, max }) => {
            let mn = [min[0] * 0.001, min[1] * 0.001, min[2] * 0.001];
            let mx = [max[0] * 0.001, max[1] * 0.001, max[2] * 0.001];
            let ctr = [0.5 * (mn[0] + mx[0]), 0.5 * (mn[1] + mx[1]), 0.5 * (mn[2] + mx[2])];
            let up_ref = if look[2].abs() > 0.95 { [0.0, 1.0, 0.0] } else { [0.0, 0.0, 1.0] };
            let right_raw = [
                look[1] * up_ref[2] - look[2] * up_ref[1],
                look[2] * up_ref[0] - look[0] * up_ref[2],
                look[0] * up_ref[1] - look[1] * up_ref[0],
            ];
            let rlen = (right_raw[0] * right_raw[0] + right_raw[1] * right_raw[1] + right_raw[2] * right_raw[2]).sqrt().max(1e-9);
            let right = [right_raw[0] / rlen, right_raw[1] / rlen, right_raw[2] / rlen];
            let cam_up = [
                right[1] * look[2] - right[2] * look[1],
                right[2] * look[0] - right[0] * look[2],
                right[0] * look[1] - right[1] * look[0],
            ];
            let mut max_r = 0.05f64;
            let mut max_u = 0.05f64;
            let mut max_d = 0.5f64;
            for x in [mn[0], mx[0]] {
                for y in [mn[1], mx[1]] {
                    for z in [mn[2], mx[2]] {
                        let rel = [x - ctr[0], y - ctr[1], z - ctr[2]];
                        max_r = max_r.max((rel[0] * right[0] + rel[1] * right[1] + rel[2] * right[2]).abs());
                        max_u = max_u.max((rel[0] * cam_up[0] + rel[1] * cam_up[1] + rel[2] * cam_up[2]).abs());
                        max_d = max_d.max((rel[0] * look[0] + rel[1] * look[1] + rel[2] * look[2]).abs());
                    }
                }
            }
            (ctr, max_r * 2.0, max_u * 2.0, max_d * 2.0)
        }
        None => {
            // Section or plan-cut full model framing with 8% margin
            let axis = axis_opt.unwrap_or(SectionAxis::Z);
            let pad = 1.08;
            match axis {
                SectionAxis::Z => (
                    scenter,
                    ((smax[0] - smin[0]).abs().max(0.5)) * pad,
                    ((smax[1] - smin[1]).abs().max(0.5)) * pad,
                    (smax[2] - smin[2]).abs().max(1.0),
                ),
                SectionAxis::Y => (
                    scenter,
                    ((smax[0] - smin[0]).abs().max(0.5)) * pad,
                    ((smax[2] - smin[2]).abs().max(0.5)) * pad,
                    (smax[1] - smin[1]).abs().max(1.0),
                ),
                SectionAxis::X => (
                    scenter,
                    ((smax[1] - smin[1]).abs().max(0.5)) * pad,
                    ((smax[2] - smin[2]).abs().max(0.5)) * pad,
                    (smax[0] - smin[0]).abs().max(1.0),
                ),
            }
        }
    };

    let aspect = (width.max(1) as f64) / (height.max(1) as f64);
    let tan_half_fov = 21.0_f64.to_radians().tan();
    let needed_half_h = (h_m * 0.5).max((w_m * 0.5) / aspect).max(0.05);
    let use_ortho = effective_ortho || section.is_some();
    let dist = if use_ortho {
        (depth_m + 10.0).max(needed_half_h / tan_half_fov)
    } else {
        (needed_half_h / tan_half_fov) + depth_m * 0.65
    };

    // Slight Y offset for top/bottom views keeps Three.js OrbitControls (up = +Z) oriented North-up (+Y).
    let pos = if look[2].abs() > 0.99 {
        [
            target[0],
            target[1] - dist * 0.0005,
            target[2] - look[2] * dist,
        ]
    } else {
        [
            target[0] - look[0] * dist,
            target[1] - look[1] * dist,
            target[2] - look[2] * dist,
        ]
    };

    let zoom = if use_ortho {
        let base_half_h = (dist * tan_half_fov).max(0.5);
        (base_half_h / needed_half_h).clamp(0.01, 500.0)
    } else {
        1.0
    };

    Ok(Some(json!({
        "pos": pos,
        "target": target,
        "up": [0.0, 0.0, 1.0],
        "ortho": use_ortho,
        "zoom": zoom,
    })))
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
            ready_engine: Mutex::new(None),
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

    #[test]
    fn parse_crop_spec_validates_2d_and_3d_specs() {
        assert_eq!(
            parse_crop_spec("1000,0,0,3000").unwrap(),
            RenderCrop::Rect2d {
                u0: 0.0,
                v0: 0.0,
                u1: 1000.0,
                v1: 3000.0
            }
        );
        assert_eq!(
            parse_crop_spec("0,0,0,1000,2000,3000").unwrap(),
            RenderCrop::Box3d {
                min: [0.0, 0.0, 0.0],
                max: [1000.0, 2000.0, 3000.0]
            }
        );
        assert!(parse_crop_spec("100,100,100,500").is_err());
        assert!(parse_crop_spec("1,2,3").is_err());
        assert!(parse_crop_spec("a,b,c,d").is_err());
    }

    fn decode_png_rgb(path: &Path) -> (u32, u32, Vec<[u8; 3]>) {
        let file = fs::File::open(path).expect("open png");
        let decoder = png::Decoder::new(std::io::BufReader::new(file));
        let mut reader = decoder.read_info().expect("read png info");
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).expect("decode png frame");
        let bytes = &buf[..info.buffer_size()];
        let stride = match info.color_type {
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            other => panic!("unexpected PNG color type: {:?}", other),
        };
        let mut pixels = Vec::with_capacity((info.width * info.height) as usize);
        for chunk in bytes.chunks_exact(stride) {
            pixels.push([chunk[0], chunk[1], chunk[2]]);
        }
        (info.width, info.height, pixels)
    }

    #[test]
    fn arc145_section_plan_cut_crop_compare_and_clash_pixel_check() {
        if find_headless_browser(None).is_none() {
            return;
        }
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..");
        assert!(
            find_viewer_asset("bimmux-three.js", Some(&repo_root)).is_some(),
            "viewer bundle is missing: run `npm ci && npm run build` in ui/webgpu first"
        );
        let tmp = std::env::temp_dir().join(format!("bimmux_arc145_unit_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);

        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "materials": [
                { "name": "BrickRed", "color_rgb": [210, 80, 60] },
                { "name": "ConcreteBlue", "color_rgb": [70, 140, 220] },
                { "name": "TimberGold", "color_rgb": [230, 180, 60] },
                { "name": "SteelGreen", "color_rgb": [60, 190, 110] }
            ],
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                { "kind": "level", "sync_key": "lvl/2", "name": "Level 2", "elevation": 3000.0 },
                {
                    "kind": "floor", "sync_key": "slab/base", "level": "Level 1", "thickness_mm": 300.0,
                    "material": "ConcreteBlue",
                    "boundary": [
                        { "type": "line", "start": [0, 0, 0], "end": [6000, 0, 0] },
                        { "type": "line", "start": [6000, 0, 0], "end": [6000, 4000, 0] },
                        { "type": "line", "start": [6000, 4000, 0], "end": [0, 4000, 0] },
                        { "type": "line", "start": [0, 4000, 0], "end": [0, 0, 0] }
                    ]
                },
                {
                    "kind": "floor", "sync_key": "slab/roof", "level": "Level 2", "thickness_mm": 300.0,
                    "material": "ConcreteBlue",
                    "boundary": [
                        { "type": "line", "start": [0, 0, 3000], "end": [6000, 0, 3000] },
                        { "type": "line", "start": [6000, 0, 3000], "end": [6000, 4000, 3000] },
                        { "type": "line", "start": [6000, 4000, 3000], "end": [0, 4000, 3000] },
                        { "type": "line", "start": [0, 4000, 3000], "end": [0, 0, 3000] }
                    ]
                },
                {
                    "kind": "wall", "sync_key": "wall/west", "level": "Level 1", "thickness_mm": 300.0, "height": 2700.0,
                    "material": "BrickRed", "join_ends": true,
                    "curve": { "type": "line", "start": [150, 0, 0], "end": [150, 4000, 0] }
                },
                {
                    "kind": "wall", "sync_key": "wall/east", "level": "Level 1", "thickness_mm": 300.0, "height": 2700.0,
                    "material": "TimberGold", "join_ends": true,
                    "curve": { "type": "line", "start": [5850, 0, 0], "end": [5850, 4000, 0] }
                },
                {
                    "kind": "wall", "sync_key": "wall/back", "level": "Level 1", "thickness_mm": 250.0, "height": 2700.0,
                    "material": "BrickRed", "join_ends": true,
                    "curve": { "type": "line", "start": [150, 3875, 0], "end": [5850, 3875, 0] }
                },
                {
                    "kind": "opening", "sync_key": "op/back_win", "host_sync_key": "wall/back",
                    "boundary": [
                        { "type": "line", "start": [2000, 3875, 900], "end": [4000, 3875, 900] },
                        { "type": "line", "start": [4000, 3875, 900], "end": [4000, 3875, 2200] },
                        { "type": "line", "start": [4000, 3875, 2200], "end": [2000, 3875, 2200] },
                        { "type": "line", "start": [2000, 3875, 2200], "end": [2000, 3875, 900] }
                    ]
                },
                {
                    "kind": "column", "sync_key": "col/center", "level": "Level 1",
                    "base_point": [3000, 2000, 0], "height": 2700.0, "width_mm": 400.0, "depth_mm": 400.0,
                    "material": "SteelGreen"
                }
            ]
        });

        // 1. Vertical section y=2000: solid capped blue slabs, green center column, red west wall, gold east wall
        let sec_png = tmp.join("sec_y.png");
        let summary = capture_viewer_screenshot(
            &RenderSceneInput {
                ir_doc: &doc,
                compare_doc: None,
                base_doc: None,
                run_clash: false,
                no_joint_exclusions: false,
                title: None,
                default_mode: None,
            },
            &ScreenshotOptions {
                out_path: &sec_png,
                view: "iso",
                width: 640,
                height: 480,
                ortho: false,
                hide_ui: true,
                theme: "light",
                browser_bin: None,
                hint_root: Some(&repo_root),
                section: Some(SectionCutPlane::parse_section_spec("y=2000").unwrap()),
                crop: None,
                show_zones: false,
            },
        )
        .expect("section render must succeed");
        assert_eq!(summary["ortho"], true);
        assert_eq!(summary["section"]["look_direction"], "+Y");
        assert!(
            summary["engine"] == "webgl2" || summary["engine"] == "webgpu",
            "the page must report a 3D engine, got {}",
            summary["engine"]
        );

        let (w, h, px) = decode_png_rgb(&sec_png);
        assert_eq!((w, h), (640, 480));
        let at = |x: u32, y: u32| px[(y * w + x) as usize];
        // Center pixel lies directly on the sliced green SteelGreen column cap (solid, not hollow!)
        let center_c = at(w / 2, h / 2);
        assert!(
            center_c[1] > center_c[0].saturating_add(30) && center_c[1] > center_c[2].saturating_add(15),
            "center column cap must be green, got {:?}",
            center_c
        );
        // Count distinct material pixels across the image: blue (slabs), green (column), red (brick), gold (timber)
        let blue_cnt = px.iter().filter(|p| p[2] > p[0].saturating_add(30) && p[2] > p[1].saturating_add(10)).count();
        let green_cnt = px.iter().filter(|p| p[1] > p[0].saturating_add(30) && p[1] > p[2].saturating_add(15)).count();
        let red_cnt = px.iter().filter(|p| p[0] > p[1].saturating_add(30) && p[0] > p[2].saturating_add(30)).count();
        let gold_cnt = px.iter().filter(|p| p[0] > p[2].saturating_add(40) && p[1] > p[2].saturating_add(25) && p[0].saturating_sub(p[1]) < 60).count();
        assert!(blue_cnt > 5000, "expected solid blue slab caps, got {blue_cnt}");
        assert!(green_cnt > 5000, "expected solid green column cap, got {green_cnt}");
        assert!(red_cnt > 5000, "expected brick red wall, got {red_cnt}");
        assert!(gold_cnt > 1500, "expected distinct timber gold east wall cap, got {gold_cnt}");

        // 2. Horizontal plan-cut z=1500: roof clipped away, center column capped green, floor blue around it
        let plan_png = tmp.join("plan_z.png");
        let plan_sum = capture_viewer_screenshot(
            &RenderSceneInput {
                ir_doc: &doc,
                compare_doc: None,
                base_doc: None,
                run_clash: false,
                no_joint_exclusions: false,
                title: None,
                default_mode: None,
            },
            &ScreenshotOptions {
                out_path: &plan_png,
                view: "iso",
                width: 640,
                height: 480,
                ortho: false,
                hide_ui: true,
                theme: "light",
                browser_bin: None,
                hint_root: Some(&repo_root),
                section: Some(SectionCutPlane::plan_cut(1500.0)),
                crop: None,
                show_zones: false,
            },
        )
        .expect("plan-cut render must succeed");
        assert_eq!(plan_sum["section"]["look_direction"], "-Z");
        let (pw, ph, ppx) = decode_png_rgb(&plan_png);
        let p_center = ppx[((ph / 2) * pw + (pw / 2)) as usize];
        assert!(
            p_center[1] > p_center[0].saturating_add(30) && p_center[1] > p_center[2].saturating_add(15),
            "plan-cut center must show green capped column (roof removed), got {:?}",
            p_center
        );
        // Point on floor slab away from column must be blue
        let p_floor = ppx[((ph / 2) * pw + (pw / 4)) as usize];
        assert!(
            p_floor[2] > p_floor[0].saturating_add(30),
            "plan-cut floor behind plane must be blue, got {:?}",
            p_floor
        );

        // 3. --compare and --clash work with --section
        let mut doc_v2 = doc.clone();
        doc_v2["elements"].as_array_mut().unwrap().push(json!({
            "kind": "pipe", "sync_key": "pipe/clash", "diameter_mm": 250.0,
            "curve": { "type": "line", "start": [1200, 2000, 1600], "end": [4800, 2000, 1600] }
        }));
        let clash_png = tmp.join("sec_clash.png");
        let clash_sum = capture_viewer_screenshot(
            &RenderSceneInput {
                ir_doc: &doc_v2,
                compare_doc: None,
                base_doc: None,
                run_clash: true,
                no_joint_exclusions: false,
                title: None,
                default_mode: None,
            },
            &ScreenshotOptions {
                out_path: &clash_png,
                view: "iso",
                width: 640,
                height: 480,
                ortho: false,
                hide_ui: true,
                theme: "light",
                browser_bin: None,
                hint_root: Some(&repo_root),
                section: Some(SectionCutPlane::parse_section_spec("y=2000").unwrap()),
                crop: Some(parse_crop_spec("1000,0,5000,3000").unwrap()),
                show_zones: false,
            },
        )
        .expect("section + clash + crop render must succeed");
        assert_eq!(clash_sum["clashes"], 1);
        let (_, _, cpx) = decode_png_rgb(&clash_png);
        let clash_red = cpx.iter().filter(|p| p[0] > 170 && p[1] < 80 && p[2] < 80).count();
        assert!(clash_red > 5000, "expected red clash highlight in section, got {clash_red}");

        let cmp_png = tmp.join("sec_compare.png");
        let cmp_sum = capture_viewer_screenshot(
            &RenderSceneInput {
                ir_doc: &doc_v2,
                compare_doc: Some(&doc),
                base_doc: None,
                run_clash: false,
                no_joint_exclusions: false,
                title: None,
                default_mode: None,
            },
            &ScreenshotOptions {
                out_path: &cmp_png,
                view: "iso",
                width: 640,
                height: 480,
                ortho: false,
                hide_ui: true,
                theme: "light",
                browser_bin: None,
                hint_root: Some(&repo_root),
                section: Some(SectionCutPlane::parse_section_spec("y=2000").unwrap()),
                crop: None,
                show_zones: false,
            },
        )
        .expect("section + compare render must succeed");
        assert_eq!(cmp_sum["default_mode"], "diff");
        let (_, _, dpx) = decode_png_rgb(&cmp_png);
        let diff_green = dpx.iter().filter(|p| p[1] > 120 && p[1] > p[0].saturating_add(40) && p[1] > p[2].saturating_add(40)).count();
        assert!(diff_green > 2000, "expected green added pipe in section diff, got {diff_green}");

        let _ = fs::remove_dir_all(&tmp);
    }
}
