//! Shared read-only 3D WebGPU/WebGL viewer server, offline HTML exporter, and headless
//! screenshot capture engine used by both `bimmux view` and `bimmux-cockpit`.
//!
//! Replaces `ui/bimmux_view.py` (841 LOC) and `render_viewer_html` in `ui/viewer_engine.py`
//! with a single zero-Python, zero-CDN Rust implementation.

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use bimmux_clash::{
    bodies_from_ir, incremental_to_clash_report, run_clash_detection, run_incremental_clash,
    ClashMatrixConfig,
};
use bimmux_geom::bpv1::{pack_ir_to_bpv1, PackOptions};
use bimmux_geom::scene::{ir_to_viewer_scene, SceneOptions, VIEWER_SCHEMA_VERSION};
use bimmux_ir::errors::{now_ms, sha256_hex};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;
use tokio::net::TcpListener;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Embedded copy of `ui/viewer_template.html` so standalone `bimmux.exe` works from any folder.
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

pub fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.trim().to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1" | "[::1]"
    )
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
            // Release install layout: <install>/bin/bimmux.exe -> <install>/app/ui/webgpu/dist/
            candidates.push(
                bin_dir
                    .join("..")
                    .join("app")
                    .join("ui")
                    .join("webgpu")
                    .join("dist")
                    .join(asset_name),
            );
            // Repo cargo target/release/bimmux.exe -> <repo>/ui/webgpu/dist/
            candidates.push(
                bin_dir
                    .join("..")
                    .join("..")
                    .join("ui")
                    .join("webgpu")
                    .join("dist")
                    .join(asset_name),
            );
            // Cargo unit test binary target/debug/deps/... -> <repo>/ui/webgpu/dist/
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
    /// Optional local `bimmux-three.js` source to inline for 100% air-gapped `--out preview.html`.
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
        .unwrap_or("bimmux 3D Viewer");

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
            // Prevent any literal `</script` sequence inside minified JS from breaking HTML parsing.
            let safe_js = js.replace("</script", "<\\/script").replace("</SCRIPT", "<\\/SCRIPT");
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
    let bodies = bodies_from_ir(ir_doc, "viewer");
    if let Some(base) = base_doc {
        let base_bodies = bodies_from_ir(base, "base");
        let inc = run_incremental_clash(&base_bodies, &bodies, &cfg);
        let full = incremental_to_clash_report(&inc, cfg.cluster_radius_mm);
        serde_json::to_value(&full).unwrap_or_else(|_| json!({}))
    } else {
        let report = run_clash_detection(&bodies, &cfg);
        serde_json::to_value(&report).unwrap_or_else(|_| json!({}))
    }
}

pub type IrReloadFn = Arc<dyn Fn(&Path) -> Result<Value, String> + Send + Sync>;

type FileSig = Option<(u128, u64)>;

fn file_signature(path: Option<&Path>) -> FileSig {
    let meta = fs::metadata(path?).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((mtime_ns, meta.len()))
}

fn compute_etag(bytes: &[u8]) -> String {
    format!("\"{}\"", &sha256_hex(bytes)[..16])
}

struct StoreInner {
    raw_doc: Value,
    compare_doc: Option<Value>,
    base_doc: Option<Value>,
    clash_report: Option<Value>,
    payload: Value,
    payload_bytes: Vec<u8>,
    etag: String,
    bpv_cache: HashMap<(String, bool), Vec<u8>>,
    last_sig: (FileSig, FileSig, FileSig),
}

pub struct ViewerStoreConfig {
    pub input_path: Option<PathBuf>,
    pub compare_path: Option<PathBuf>,
    pub compare_doc: Option<Value>,
    pub base_path: Option<PathBuf>,
    pub base_doc: Option<Value>,
    pub auto_clash: bool,
    pub no_joint_exclusions: bool,
    pub title: Option<String>,
    pub default_mode: Option<String>,
    pub watch: bool,
    pub loader: Option<IrReloadFn>,
}

/// Thread-safe read-only scene store with optional file watching, in-process BPV1 cache, and live clash.
pub struct ViewerSceneStore {
    input_path: Option<PathBuf>,
    compare_path: Option<PathBuf>,
    base_path: Option<PathBuf>,
    auto_clash: bool,
    no_joint_exclusions: bool,
    title: Option<String>,
    default_mode: Option<String>,
    watch: bool,
    loader: IrReloadFn,
    inner: Mutex<StoreInner>,
}

fn default_json_loader(path: &Path) -> Result<Value, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("Failed reading {}: {}", path.display(), e))?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON in {}: {}", path.display(), e))?;
    if !val.is_object() {
        return Err("IR input must be a JSON object.".to_string());
    }
    Ok(val)
}

impl ViewerSceneStore {
    pub fn new(initial_doc: Value, cfg: ViewerStoreConfig) -> Self {
        let initial_clash = if cfg.auto_clash {
            Some(run_in_process_clash(
                &initial_doc,
                cfg.base_doc.as_ref(),
                cfg.no_joint_exclusions,
            ))
        } else {
            None
        };
        let last_sig = (
            file_signature(cfg.input_path.as_deref()),
            file_signature(cfg.compare_path.as_deref()),
            file_signature(cfg.base_path.as_deref()),
        );
        let (payload, payload_bytes, etag) = Self::compile_scene(
            &initial_doc,
            cfg.compare_doc.as_ref(),
            initial_clash.as_ref(),
            cfg.title.as_deref(),
            cfg.default_mode.as_deref(),
        );
        let watch = cfg.watch && cfg.input_path.is_some();
        Self {
            input_path: cfg.input_path,
            compare_path: cfg.compare_path,
            base_path: cfg.base_path,
            auto_clash: cfg.auto_clash,
            no_joint_exclusions: cfg.no_joint_exclusions,
            title: cfg.title,
            default_mode: cfg.default_mode,
            watch,
            loader: cfg.loader.unwrap_or_else(|| Arc::new(default_json_loader)),
            inner: Mutex::new(StoreInner {
                raw_doc: initial_doc,
                compare_doc: cfg.compare_doc,
                base_doc: cfg.base_doc,
                clash_report: initial_clash,
                payload,
                payload_bytes,
                etag,
                bpv_cache: HashMap::new(),
                last_sig,
            }),
        }
    }

    fn compile_scene(
        doc: &Value,
        compare_doc: Option<&Value>,
        clash_report: Option<&Value>,
        title: Option<&str>,
        default_mode: Option<&str>,
    ) -> (Value, Vec<u8>, String) {
        let mode_opt = default_mode
            .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("auto"))
            .map(String::from);
        let opts = SceneOptions {
            title: title.map(String::from),
            default_mode: mode_opt,
            include_meshes: true,
        };
        let mut scene = ir_to_viewer_scene(doc, compare_doc, clash_report, &opts);
        let raw_bytes = serde_json::to_vec(&scene).unwrap_or_else(|_| b"{}".to_vec());
        let etag = compute_etag(&raw_bytes);
        if let Some(obj) = scene.as_object_mut() {
            obj.insert("_etag".into(), Value::String(etag.clone()));
        }
        let payload_bytes = serde_json::to_vec(&scene).unwrap_or(raw_bytes);
        (scene, payload_bytes, etag)
    }

    pub fn maybe_reload(&self) {
        if !self.watch {
            return;
        }
        let Some(ref in_path) = self.input_path else {
            return;
        };
        let cur_sig = (
            file_signature(Some(in_path.as_path())),
            file_signature(self.compare_path.as_deref()),
            file_signature(self.base_path.as_deref()),
        );
        {
            let guard = self.inner.lock().unwrap();
            if cur_sig == guard.last_sig {
                return;
            }
        }

        let Ok(doc) = (self.loader)(in_path) else {
            return;
        };
        let comp = match &self.compare_path {
            Some(cp) => match (self.loader)(cp) {
                Ok(v) => Some(v),
                Err(_) => return,
            },
            None => self.inner.lock().unwrap().compare_doc.clone(),
        };
        let base = match &self.base_path {
            Some(bp) => match (self.loader)(bp) {
                Ok(v) => Some(v),
                Err(_) => return,
            },
            None => self.inner.lock().unwrap().base_doc.clone(),
        };
        let clash_rep = if self.auto_clash {
            Some(run_in_process_clash(
                &doc,
                base.as_ref(),
                self.no_joint_exclusions,
            ))
        } else {
            None
        };
        let (payload, payload_bytes, etag) = Self::compile_scene(
            &doc,
            comp.as_ref(),
            clash_rep.as_ref(),
            self.title.as_deref(),
            self.default_mode.as_deref(),
        );
        let mut guard = self.inner.lock().unwrap();
        guard.raw_doc = doc;
        guard.compare_doc = comp;
        guard.base_doc = base;
        guard.clash_report = clash_rep;
        guard.payload = payload;
        guard.payload_bytes = payload_bytes;
        guard.etag = etag;
        guard.bpv_cache.clear();
        guard.last_sig = cur_sig;
    }

    pub fn snapshot(&self) -> (Value, Vec<u8>, String) {
        self.maybe_reload();
        let guard = self.inner.lock().unwrap();
        (
            guard.payload.clone(),
            guard.payload_bytes.clone(),
            guard.etag.clone(),
        )
    }

    pub fn snapshot_binary(&self, y_up: bool) -> Result<(Vec<u8>, String), String> {
        self.maybe_reload();
        let (etag, raw_doc) = {
            let guard = self.inner.lock().unwrap();
            if let Some(cached) = guard.bpv_cache.get(&(guard.etag.clone(), y_up)) {
                return Ok((cached.clone(), guard.etag.clone()));
            }
            (guard.etag.clone(), guard.raw_doc.clone())
        };
        let opts = PackOptions {
            y_up,
            ..Default::default()
        };
        let (bpv_bytes, _) = pack_ir_to_bpv1(&raw_doc, &opts).map_err(|e| e.to_string())?;
        let mut guard = self.inner.lock().unwrap();
        if guard.etag == etag {
            guard.bpv_cache.insert((etag.clone(), y_up), bpv_bytes.clone());
        }
        Ok((bpv_bytes, etag))
    }

    pub fn run_live_clash(&self, no_joint_exclusions: Option<bool>) -> (Value, Vec<u8>, String) {
        self.maybe_reload();
        let (raw_doc, base_doc, compare_doc) = {
            let guard = self.inner.lock().unwrap();
            (
                guard.raw_doc.clone(),
                guard.base_doc.clone(),
                guard.compare_doc.clone(),
            )
        };
        let use_no_joints = no_joint_exclusions.unwrap_or(self.no_joint_exclusions);
        let report = run_in_process_clash(&raw_doc, base_doc.as_ref(), use_no_joints);
        let (payload, payload_bytes, etag) = Self::compile_scene(
            &raw_doc,
            compare_doc.as_ref(),
            Some(&report),
            self.title.as_deref(),
            self.default_mode.as_deref(),
        );
        let mut guard = self.inner.lock().unwrap();
        guard.clash_report = Some(report);
        guard.payload = payload.clone();
        guard.payload_bytes = payload_bytes.clone();
        guard.etag = etag.clone();
        guard.bpv_cache.clear();
        (payload, payload_bytes, etag)
    }

    pub fn reset_live_clash(&self) -> (Value, Vec<u8>, String) {
        self.maybe_reload();
        let mut guard = self.inner.lock().unwrap();
        let (payload, payload_bytes, etag) = Self::compile_scene(
            &guard.raw_doc,
            guard.compare_doc.as_ref(),
            None,
            self.title.as_deref(),
            self.default_mode.as_deref(),
        );
        guard.clash_report = None;
        guard.payload = payload.clone();
        guard.payload_bytes = payload_bytes.clone();
        guard.etag = etag.clone();
        guard.bpv_cache.clear();
        (payload, payload_bytes, etag)
    }
}

#[derive(Clone)]
pub struct ViewerRouterState {
    pub store: Arc<ViewerSceneStore>,
    pub watch_poll_ms: u64,
    pub hint_root: Option<PathBuf>,
}

async fn reject_mutation() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(json!({
            "ok": false,
            "error": {
                "code": "READ_ONLY",
                "message": "bimmux view is strictly read-only (GET only)."
            }
        })),
    )
        .into_response()
}

async fn handle_index(
    State(st): State<ViewerRouterState>,
    Query(qs): Query<HashMap<String, String>>,
) -> Response {
    let (payload, _, _) = st.store.snapshot();
    let embedded = qs.get("embedded").is_some_and(|v| v == "1");
    let has_webgpu = find_viewer_asset("bimmux-webgpu.js", st.hint_root.as_deref()).is_some();
    let has_three = find_viewer_asset("bimmux-three.js", st.hint_root.as_deref()).is_some();
    let html_doc = render_viewer_html(&RenderHtmlOptions {
        scene: None,
        api_url: Some("/api/scene"),
        bin_api_url: Some("/api/scene.bin"),
        webgpu_asset_url: has_webgpu.then_some("/assets/bimmux-webgpu.js"),
        three_asset_url: has_three.then_some("/assets/bimmux-three.js"),
        clash_api_url: Some("/api/clash"),
        watch_poll_ms: st.watch_poll_ms,
        embedded_mode: embedded,
        readonly: false,
        title: payload.get("title").and_then(Value::as_str),
        inline_three_js: None,
        hint_root: st.hint_root.as_deref(),
    });
    let mut resp = Html(html_doc).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

async fn serve_js_asset(st: &ViewerRouterState, asset_name: &str, code: &str) -> Response {
    let Some(path) = find_viewer_asset(asset_name, st.hint_root.as_deref()) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({
                "ok": false,
                "error": {
                    "code": code,
                    "message": format!("Viewer asset '{}' not built (run npm run build in ui/webgpu).", asset_name)
                }
            })),
        )
            .into_response();
    };
    match fs::read(&path) {
        Ok(bytes) => {
            let mut resp = (StatusCode::OK, bytes).into_response();
            let h = resp.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/javascript; charset=utf-8"),
            );
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": { "code": "ASSET_IO_ERROR", "message": e.to_string() } })),
        )
            .into_response(),
    }
}

async fn handle_webgpu_js(State(st): State<ViewerRouterState>) -> Response {
    serve_js_asset(&st, "bimmux-webgpu.js", "WEBGPU_BUNDLE_NOT_FOUND").await
}

async fn handle_three_js(State(st): State<ViewerRouterState>) -> Response {
    serve_js_asset(&st, "bimmux-three.js", "THREE_BUNDLE_NOT_FOUND").await
}

async fn handle_scene(
    State(st): State<ViewerRouterState>,
    headers: HeaderMap,
    Query(qs): Query<HashMap<String, String>>,
) -> Response {
    let (_, body, etag) = st.store.snapshot();
    let inm = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    if !inm.is_empty() && inm == etag {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        if let Ok(ev) = HeaderValue::from_str(&etag) {
            resp.headers_mut().insert(header::ETAG, ev);
        }
        return resp;
    }
    if let Some(q_etag) = qs.get("etag").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if q_etag == etag {
            let mut resp = (
                StatusCode::OK,
                Json(json!({ "unchanged": true, "_etag": etag })),
            )
                .into_response();
            if let Ok(ev) = HeaderValue::from_str(&etag) {
                resp.headers_mut().insert(header::ETAG, ev);
            }
            return resp;
        }
    }
    let mut resp = (StatusCode::OK, body).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(ev) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, ev);
    }
    resp
}

async fn handle_scene_bin(
    State(st): State<ViewerRouterState>,
    headers: HeaderMap,
    Query(qs): Query<HashMap<String, String>>,
) -> Response {
    let y_up = qs
        .get("yup")
        .map(|s| s.trim().to_ascii_lowercase())
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"));
    let (_, _, cur_etag) = st.store.snapshot();
    let inm = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    let q_etag = qs.get("etag").map(|s| s.trim()).unwrap_or("");
    if (!inm.is_empty() && inm == cur_etag) || (!q_etag.is_empty() && q_etag == cur_etag) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        if let Ok(ev) = HeaderValue::from_str(&cur_etag) {
            resp.headers_mut().insert(header::ETAG, ev);
        }
        return resp;
    }
    let store = st.store.clone();
    let res = tokio::task::spawn_blocking(move || store.snapshot_binary(y_up))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    match res {
        Ok((bytes, etag)) => {
            let mut resp = (StatusCode::OK, bytes).into_response();
            let h = resp.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            h.insert("x-bimmux-format", HeaderValue::from_static("BPV1"));
            h.insert(
                "x-bimmux-up",
                HeaderValue::from_static(if y_up { "y" } else { "z" }),
            );
            if let Ok(ev) = HeaderValue::from_str(&etag) {
                h.insert(header::ETAG, ev);
            }
            resp
        }
        Err(msg) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": { "code": "PACK_SCENE_ERROR", "message": msg } })),
        )
            .into_response(),
    }
}

async fn handle_clash(
    State(st): State<ViewerRouterState>,
    Query(qs): Query<HashMap<String, String>>,
) -> Response {
    let reset = qs
        .get("reset")
        .map(|s| s.trim().to_ascii_lowercase())
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"));
    let store = st.store.clone();
    let (body, etag) = if reset {
        let (_, b, e) = store.reset_live_clash();
        (b, e)
    } else {
        let no_joints = qs.get("no_joint_exclusions").map(|s| {
            matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        });
        match tokio::task::spawn_blocking(move || store.run_live_clash(no_joints)).await {
            Ok((_, b, e)) => (b, e),
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": { "code": "CLASH_ERROR", "message": e.to_string() } })),
                )
                    .into_response();
            }
        }
    };
    let mut resp = (StatusCode::OK, body).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(ev) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, ev);
    }
    resp
}

async fn handle_health(State(st): State<ViewerRouterState>) -> Response {
    let (payload, _, etag) = st.store.snapshot();
    let elements = payload
        .get("elements")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let clash_checked = payload
        .get("clash_status")
        .and_then(|c| c.get("checked"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_webgpu = find_viewer_asset("bimmux-webgpu.js", st.hint_root.as_deref()).is_some();
    let has_three = find_viewer_asset("bimmux-three.js", st.hint_root.as_deref()).is_some();
    Json(json!({
        "ok": true,
        "viewer_schema_version": VIEWER_SCHEMA_VERSION,
        "binary_endpoint": "/api/scene.bin",
        "webgpu_bundle": has_webgpu,
        "three_bundle": has_three,
        "elements": elements,
        "clash_checked": clash_checked,
        "etag": etag,
    }))
    .into_response()
}

async fn handle_fallback(method: Method) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return reject_mutation().await;
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "ok": false, "error": { "code": "NOT_FOUND", "message": "Not found" } })),
    )
        .into_response()
}

/// Build the strictly read-only Axum router for `bimmux view`.
pub fn build_viewer_router(state: ViewerRouterState) -> Router {
    Router::new()
        .route(
            "/",
            get(handle_index)
                .post(reject_mutation)
                .put(reject_mutation)
                .delete(reject_mutation)
                .patch(reject_mutation),
        )
        .route("/assets/bimmux-webgpu.js", get(handle_webgpu_js))
        .route("/assets/bimmux-three.js", get(handle_three_js))
        .route(
            "/api/scene",
            get(handle_scene)
                .post(reject_mutation)
                .put(reject_mutation)
                .delete(reject_mutation)
                .patch(reject_mutation),
        )
        .route(
            "/api/scene.bin",
            get(handle_scene_bin)
                .post(reject_mutation)
                .put(reject_mutation)
                .delete(reject_mutation)
                .patch(reject_mutation),
        )
        .route(
            "/api/clash",
            get(handle_clash)
                .post(reject_mutation)
                .put(reject_mutation)
                .delete(reject_mutation)
                .patch(reject_mutation),
        )
        .route("/api/health", get(handle_health))
        .fallback(handle_fallback)
        .with_state(state)
}

/// Serve the read-only viewer router on an already-bound `TcpListener` until Ctrl+C.
pub async fn serve_viewer(
    listener: TcpListener,
    state: ViewerRouterState,
) -> Result<(), String> {
    let app = build_viewer_router(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| e.to_string())
}

/// Parse 'WxH' screenshot dimensions (e.g. '1440x900'), validated within 320..3840 x 240..2160.
pub fn parse_screenshot_size(raw: &str) -> Result<(u32, u32), String> {
    let text = raw.trim().to_ascii_lowercase().replace('×', "x");
    let parts: Vec<&str> = text.split('x').collect();
    if parts.len() != 2 {
        return Err(format!(
            "Invalid --size {:?}; expected WxH (e.g. 1440x900).",
            raw
        ));
    }
    let w: u32 = parts[0]
        .parse()
        .map_err(|_| format!("Invalid --size {:?}; expected WxH (e.g. 1440x900).", raw))?;
    let h: u32 = parts[1]
        .parse()
        .map_err(|_| format!("Invalid --size {:?}; expected WxH (e.g. 1440x900).", raw))?;
    if !(320..=3840).contains(&w) || !(240..=2160).contains(&h) {
        return Err(format!(
            "Screenshot --size {}x{} out of supported bounds (320..3840 x 240..2160).",
            w, h
        ));
    }
    Ok((w, h))
}

fn which_in_path(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_string())
        .split(';')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();
    for dir in std::env::split_paths(&path_var) {
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        #[cfg(windows)]
        if p.extension().is_none() {
            for ext in &exts {
                let cand = dir.join(format!("{}{}", name, ext));
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

/// Locate a Chromium-compatible browser (Chrome, Edge, Chromium) for headless WebGL capture.
pub fn find_headless_browser(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(exp) = explicit {
        if exp.is_file() {
            return Some(exp.to_path_buf());
        }
        return which_in_path(&exp.to_string_lossy());
    }
    if let Ok(env_bin) = std::env::var("BIMMUX_BROWSER_BIN") {
        let trimmed = env_bin.trim();
        if !trimmed.is_empty() {
            let cand = PathBuf::from(trimmed);
            if cand.is_file() {
                return Some(cand);
            }
            if let Some(found) = which_in_path(trimmed) {
                return Some(found);
            }
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
        let pf86 =
            std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
        candidates.push(PathBuf::from(&pf).join(r"Google\Chrome\Application\chrome.exe"));
        candidates.push(PathBuf::from(&pf86).join(r"Google\Chrome\Application\chrome.exe"));
        candidates.push(PathBuf::from(&pf86).join(r"Microsoft\Edge\Application\msedge.exe"));
        candidates.push(PathBuf::from(&pf).join(r"Microsoft\Edge\Application\msedge.exe"));
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            candidates
                .push(PathBuf::from(&local_app).join(r"Google\Chrome\Application\chrome.exe"));
            candidates.push(PathBuf::from(&local_app).join(r"Chromium\Application\chrome.exe"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        candidates.push(PathBuf::from(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        ));
        candidates.push(PathBuf::from(
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ));
        candidates.push(PathBuf::from(
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ));
    }
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    for exe in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "chrome",
        "msedge",
    ] {
        if let Some(found) = which_in_path(exe) {
            return Some(found);
        }
    }
    None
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

/// Spin up an ephemeral loopback viewer server and capture a real WebGL PNG via headless Chromium.
pub async fn capture_viewer_screenshot(
    store: Arc<ViewerSceneStore>,
    opts: &ScreenshotOptions<'_>,
) -> Result<Value, String> {
    let browser = find_headless_browser(opts.browser_bin).ok_or_else(|| {
        "No Chromium/Chrome/Edge browser found for --screenshot (install Chrome/Edge/Chromium or pass --browser-bin / BIMMUX_BROWSER_BIN).".to_string()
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

    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| format!("Failed binding temporary screenshot server: {}", e))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let app = build_viewer_router(ViewerRouterState {
        store: store.clone(),
        watch_poll_ms: 0,
        hint_root: opts.hint_root.map(Path::to_path_buf),
    });
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });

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
        "bimmux_shot_{}_{}",
        std::process::id(),
        now_ms()
    ));
    let _ = fs::create_dir_all(&prof_dir);

    let browser_c = browser.clone();
    let prof_c = prof_dir.clone();
    let out_c = out_abs.clone();
    let w = opts.width;
    let h = opts.height;
    let run_res = tokio::task::spawn_blocking(move || {
        let mut cmd = Command::new(&browser_c);
        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.args([
            "--headless=new",
            &format!("--user-data-dir={}", prof_c.display()),
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-gpu-sandbox",
            "--enable-webgl",
            "--use-gl=angle",
            "--use-angle=swiftshader",
            "--enable-unsafe-swiftshader",
            &format!("--window-size={},{}", w, h),
            "--virtual-time-budget=6000",
            &format!("--screenshot={}", out_c.display()),
            &target_url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        cmd.output()
    })
    .await
    .map_err(|e| e.to_string())?;

    let _ = shutdown_tx.send(());
    let _ = srv_handle.await;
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
            "Headless browser screenshot failed (rc={:?}): {}",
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
            "Captured file {} is not a valid PNG image.",
            out_abs.display()
        ));
    }

    let (payload, _, _) = store.snapshot();
    Ok(json!({
        "ok": true,
        "mode": "screenshot",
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
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    async fn raw_http(port: u16, req: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf).await;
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

    #[tokio::test]
    async fn viewer_server_serves_scene_bpv1_clash_and_blocks_post() {
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                {
                    "kind": "wall", "sync_key": "w1", "height": 3000.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] }
                },
                {
                    "kind": "pipe", "sync_key": "p1", "diameter_mm": 120.0,
                    "curve": { "type": "line", "start": [2000, -1000, 1500], "end": [2000, 1000, 1500] }
                }
            ]
        });
        let store = Arc::new(ViewerSceneStore::new(
            doc,
            ViewerStoreConfig {
                input_path: None,
                compare_path: None,
                compare_doc: None,
                base_path: None,
                base_doc: None,
                auto_clash: false,
                no_joint_exclusions: false,
                title: Some("Smoke".into()),
                default_mode: None,
                watch: false,
                loader: None,
            },
        ));
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = build_viewer_router(ViewerRouterState {
            store,
            watch_poll_ms: 0,
            hint_root: None,
        });
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (st_health, body_health) =
            raw_http(port, "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .await;
        assert_eq!(st_health, 200);
        assert!(body_health.contains("\"elements\":2"));

        let (st_bin, body_bin) = raw_http(
            port,
            "GET /api/scene.bin?yup=1 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert_eq!(st_bin, 200);
        assert!(body_bin.contains("x-bimmux-format: BPV1"));
        assert!(body_bin.contains("BPV1"));

        let (st_clash, body_clash) = raw_http(
            port,
            "GET /api/clash HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert_eq!(st_clash, 200);
        assert!(body_clash.contains("\"checked\":true"));

        let (st_post, body_post) = raw_http(
            port,
            "POST /api/scene HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        )
        .await;
        assert_eq!(st_post, 405);
        assert!(body_post.contains("READ_ONLY"));

        handle.abort();
    }
}
