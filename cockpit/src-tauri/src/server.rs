//! Embedded `axum` HTTP + WebSocket server for Desktop Loopback AND LAN Read-Only Review modes.

use crate::issues::{self, AddCommentReq, CreateIssueReq, UpdateIssueReq};
use crate::pipeline;
use crate::revit::{self, RevitApplyReq, RevitGuardReq, RevitPlanReq, RevitPullReq};
use crate::state::{
    now_ms, save_trust_record, AppState, LanShareInfo, ServerAccessMode, TrustRecord,
};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;

#[derive(Clone)]
pub struct RouterCtx {
    pub state: Arc<AppState>,
    pub mode: ServerAccessMode,
    pub bound_port: u16,
    pub lan_token: Option<String>,
    pub dist_dir: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct OpenProjectReq {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    paths: Option<Vec<String>>,
    name: Option<String>,
    preset: Option<String>,
    #[serde(default)]
    watch: bool,
}

#[derive(Debug, Deserialize)]
struct AddSourcesReq {
    paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ReorderSourcesReq {
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct MetricsScopeReq {
    source_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ReorderProjectsReq {
    ids: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ReloadDashboardReq {
    project_id: Option<String>,
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WatchToggleReq {
    enabled: bool,
}

#[derive(Debug, Deserialize)]
struct CompareReq {
    compare_project_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TrustApproveReq {
    project_id: String,
    script_id: String,
}

#[derive(Debug, Deserialize)]
struct LanStartReq {
    port: Option<u16>,
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CaptureReq {
    target_pid: u32,
    expected_doc: String,
}

#[derive(Debug, Deserialize)]
struct SaveUserPresetReq {
    title: Option<String>,
    project_id: String,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Debug, Deserialize, Default)]
struct OpenDashboardFileReq {
    #[serde(default)]
    target: Option<String>,
}

pub fn build_router(ctx: RouterCtx) -> Router {
    let api = Router::new()
        .route("/health", get(api_health))
        .route("/metric-presets", get(api_list_metric_presets))
        .route(
            "/metric-presets/{slug}",
            put(api_save_metric_preset).delete(api_delete_metric_preset),
        )
        .route("/projects", get(api_list_projects))
        .route("/projects/open", post(api_open_project))
        .route("/projects/reorder", post(api_reorder_projects))
        .route("/projects/reload-dashboard", post(api_reload_dashboards))
        .route("/projects/{id}", delete(api_close_project))
        .route("/projects/{id}/detail", get(api_project_detail))
        .route("/projects/{id}/refresh", post(api_refresh_project))
        .route("/projects/{id}/watch", post(api_toggle_watch))
        .route("/projects/{id}/compare", post(api_set_compare))
        .route("/projects/{id}/scene", get(api_project_scene))
        .route("/projects/{id}/scene.bin", get(api_project_scene_bin))
        .route("/projects/{id}/sources", post(api_add_sources))
        .route("/projects/{id}/sources/reorder", post(api_reorder_sources))
        .route(
            "/projects/{id}/sources/{sid}",
            patch(api_patch_source).delete(api_delete_source),
        )
        .route(
            "/projects/{id}/sources/{sid}/refresh",
            post(api_refresh_source),
        )
        .route(
            "/projects/{id}/sources/{sid}/scene.bin",
            get(api_source_scene_bin),
        )
        .route("/projects/{id}/save-config", post(api_save_config))
        .route("/projects/{id}/metrics-scope", post(api_set_metrics_scope))
        .route("/projects/{id}/metrics", get(api_project_metrics))
        .route("/projects/{id}/dashboard", put(api_update_dashboard))
        .route(
            "/projects/{id}/open-dashboard-file",
            post(api_open_dashboard_file),
        )
        .route("/projects/{id}/clash", post(api_run_clash))
        .route("/projects/{id}/map-check", get(api_map_check))
        .route("/projects/{id}/issues", get(api_list_issues).post(api_create_issue))
        .route("/projects/{id}/issues/export.bcf", get(api_export_bcf))
        .route("/projects/{id}/issues/{issue_id}", patch(api_update_issue))
        .route("/projects/{id}/issues/{issue_id}/comments", post(api_add_comment))
        .route("/revit/targets", get(api_revit_targets))
        .route("/revit/guard", post(api_revit_guard))
        .route("/revit/pull", post(api_revit_pull))
        .route("/revit/plan", post(api_revit_plan))
        .route("/revit/apply", post(api_revit_apply))
        .route("/revit/capture", post(api_revit_capture))
        .route("/trust/approve", post(api_trust_approve))
        .route("/lan/status", get(api_lan_status))
        .route("/lan/start", post(api_lan_start))
        .route("/lan/stop", post(api_lan_stop))
        .route("/activity", get(api_activity));

    Router::new()
        .nest("/api", api)
        .route("/ws", get(ws_handler))
        .route("/viewer", get(serve_viewer_html))
        .route("/favicon.ico", get(|| async { StatusCode::NO_CONTENT }))
        .route("/favicon.svg", get(serve_favicon_svg))
        .route("/assets/bimmux-webgpu.js", get(serve_webgpu_js))
        .route("/assets/bimmux-three.js", get(serve_three_js))
        .route("/", get(serve_spa_index))
        .route("/assets/{*file}", get(serve_spa_asset))
        .layer(middleware::from_fn_with_state(ctx.clone(), security_envelope_mw))
        .with_state(ctx)
}

pub async fn start_loopback_server(
    state: Arc<AppState>,
    dist_dir: Option<PathBuf>,
) -> Result<(u16, tokio::task::JoinHandle<()>), String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| format!("Failed binding loopback server: {}", e))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    *state.local_port.write().await = port;

    let ctx = RouterCtx {
        state: state.clone(),
        mode: ServerAccessMode::DesktopLocal,
        bound_port: port,
        lan_token: None,
        dist_dir,
    };
    let app = build_router(ctx);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((port, handle))
}

pub async fn start_lan_readonly_server(
    state: Arc<AppState>,
    bind_port: u16,
    lan_token: Option<String>,
    dist_dir: Option<PathBuf>,
) -> Result<(LanShareInfo, tokio::sync::oneshot::Sender<()>), String> {
    let addr = SocketAddr::from(([0, 0, 0, 0], bind_port));
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("Failed binding LAN review server on {}: {}", addr, e))?;
    let actual_port = listener.local_addr().map_err(|e| e.to_string())?.port();

    let lan_ip = detect_lan_ipv4().unwrap_or_else(|| "127.0.0.1".to_string());
    let url = match &lan_token {
        Some(tok) if !tok.is_empty() => format!("http://{}:{}/#token={}", lan_ip, actual_port, tok),
        _ => format!("http://{}:{}/", lan_ip, actual_port),
    };

    let info = LanShareInfo {
        active: true,
        url: Some(url.clone()),
        bind: Some(format!("0.0.0.0:{}", actual_port)),
        token: lan_token.clone(),
        read_only: true,
    };

    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let ctx = RouterCtx {
        state: state.clone(),
        mode: ServerAccessMode::LanReadOnly,
        bound_port: actual_port,
        lan_token,
        dist_dir,
    };
    let app = build_router(ctx);

    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
    });

    Ok((info, tx))
}

pub fn detect_lan_ipv4() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() => Some(v4.to_string()),
        _ => None,
    }
}

/// Strict Security Envelope (Council Lens C):
/// - Desktop mode: verify `Host == 127.0.0.1:<port>` on ALL methods (blocks DNS rebinding),
///   enforce `X-Bimmux-Token` / query token on `/api/*` & `/ws`, allow only trusted Tauri/loopback CORS.
/// - LAN Read-Only mode: allow LAN browser access (with optional token), hard-block ALL write/Revit/FS routes.
async fn security_envelope_mw(
    State(ctx): State<RouterCtx>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let headers = req.headers().clone();

    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // Handle CORS preflight cleanly for Tauri WebView2 -> loopback HTTP calls
    if method == Method::OPTIONS {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        apply_safe_cors(&mut resp, &ctx, origin.as_deref());
        return resp;
    }

    // 1. Desktop loopback Host verification on EVERY method (GET + POST + WS)
    if ctx.mode == ServerAccessMode::DesktopLocal {
        let host = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let ok_host = host == format!("127.0.0.1:{}", ctx.bound_port)
            || host == format!("localhost:{}", ctx.bound_port);
        if !ok_host {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "ok": false, "error": { "code": "FORBIDDEN_HOST", "message": "Invalid Host header." } })),
            )
                .into_response();
        }
    }

    // 2. Token check on `/api/*` and `/ws`
    let needs_auth = path.starts_with("/api/") || path == "/ws";
    if needs_auth && path != "/api/health" {
        let expected = match ctx.mode {
            ServerAccessMode::DesktopLocal => Some(ctx.state.session_token.as_str()),
            ServerAccessMode::LanReadOnly => ctx.lan_token.as_deref().filter(|s| !s.is_empty()),
        };
        if let Some(exp) = expected {
            let hdr_tok = headers
                .get("x-bimmux-token")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let q_tok = extract_query_param(&query, "token").unwrap_or_default();
            if hdr_tok != exp && q_tok != exp {
                let mut resp = (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "ok": false, "error": { "code": "UNAUTHORIZED", "message": "Missing or invalid X-Bimmux-Token." } })),
                )
                    .into_response();
                apply_safe_cors(&mut resp, &ctx, origin.as_deref());
                return resp;
            }
        }
    }

    // 3. LAN Read-Only hard gate: block Revit writes, FS open/close, tab reorder, dashboard mutations,
    //    trust writes, LAN toggles, compare/refresh, ALL mutating /sources routes, /save-config, /metrics-scope.
    if ctx.mode == ServerAccessMode::LanReadOnly {
        let blocked = path.starts_with("/api/revit/")
            || path.starts_with("/api/trust/")
            || path.starts_with("/api/lan/")
            || path == "/api/projects/open"
            || path == "/api/projects/reorder"
            || path == "/api/projects/reload-dashboard"
            || (method == Method::DELETE && path.starts_with("/api/projects/"))
            || (method == Method::PUT && path.ends_with("/dashboard"))
            || (method != Method::GET && path.starts_with("/api/metric-presets"))
            || (method == Method::POST && path.ends_with("/open-dashboard-file"))
            || (method == Method::POST && path.ends_with("/watch"))
            || (method == Method::POST && path.ends_with("/compare"))
            || (method == Method::POST && path.ends_with("/refresh"))
            || (method == Method::POST && path.ends_with("/save-config"))
            || (method == Method::POST && path.ends_with("/metrics-scope"))
            || (method != Method::GET && path.contains("/sources"));
        if blocked {
            let mut resp = (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "ok": false,
                    "error": {
                        "code": "LAN_READ_ONLY",
                        "message": "Disabled in LAN Read-Only Review mode. Only viewing, metrics, and BCF tickets are enabled on LAN."
                    }
                })),
            )
                .into_response();
            apply_safe_cors(&mut resp, &ctx, origin.as_deref());
            return resp;
        }
    }

    let mut resp = next.run(req).await;
    apply_safe_cors(&mut resp, &ctx, origin.as_deref());
    resp
}

fn apply_safe_cors(resp: &mut Response, ctx: &RouterCtx, origin: Option<&str>) {
    let Some(orig) = origin else { return };
    let allowed = match ctx.mode {
        ServerAccessMode::DesktopLocal => {
            orig == format!("http://127.0.0.1:{}", ctx.bound_port)
                || orig == format!("http://localhost:{}", ctx.bound_port)
                || orig == "http://tauri.localhost"
                || orig == "https://tauri.localhost"
                || orig == "tauri://localhost"
                || orig == "http://localhost:1422"
                || orig == "http://127.0.0.1:1422"
        }
        ServerAccessMode::LanReadOnly => orig.starts_with("http://") || orig.starts_with("https://"),
    };
    if allowed {
        if let Ok(val) = HeaderValue::from_str(orig) {
            let h = resp.headers_mut();
            h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, val);
            h.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
            );
            h.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Content-Type, X-Bimmux-Token"),
            );
        }
    }
}

fn extract_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v.to_string());
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// API Handlers
// ---------------------------------------------------------------------------

async fn api_health(State(ctx): State<RouterCtx>) -> Json<Value> {
    let lan = ctx.state.lan_handle.lock().await.info.clone();
    let targets = ctx.state.revit_targets.read().await.clone();
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "mode": match ctx.mode {
            ServerAccessMode::DesktopLocal => "desktop",
            ServerAccessMode::LanReadOnly => "lan_readonly",
        },
        "read_only": ctx.mode == ServerAccessMode::LanReadOnly,
        "lan": lan,
        "revit_targets": targets,
        "bimmux_bin": ctx.state.bimmux_bin.to_string_lossy(),
    }))
}

async fn api_list_projects(State(ctx): State<RouterCtx>) -> Json<Value> {
    let order = ctx.state.project_order.read().await.clone();
    let map = ctx.state.projects.read().await;
    let items: Vec<Value> = order
        .iter()
        .filter_map(|id| map.get(id))
        .map(|rt| serde_json::to_value(&rt.summary).unwrap_or(Value::Null))
        .collect();
    Json(json!({ "ok": true, "projects": items }))
}

async fn api_open_project(
    State(ctx): State<RouterCtx>,
    Json(req): Json<OpenProjectReq>,
) -> impl IntoResponse {
    let paths: Vec<String> = match req.paths {
        Some(list) if !list.is_empty() => list,
        _ => match req.path {
            Some(p) if !p.trim().is_empty() => vec![p],
            _ => Vec::new(),
        },
    };
    let res = if paths.len() == 1 {
        pipeline::open_project_tab(
            ctx.state.clone(),
            paths[0].clone(),
            req.name,
            req.preset,
            req.watch,
        )
        .await
    } else {
        pipeline::open_project_tab_multi(ctx.state.clone(), paths, req.name, req.preset, req.watch)
            .await
    };
    match res {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "OPEN_FAILED", "message": e } })),
        ),
    }
}

async fn api_add_sources(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<AddSourcesReq>,
) -> impl IntoResponse {
    match pipeline::add_project_sources(ctx.state.clone(), &id, req.paths).await {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "SOURCE_ADD_FAILED", "message": e } })),
        ),
    }
}

async fn api_delete_source(
    State(ctx): State<RouterCtx>,
    AxumPath((id, sid)): AxumPath<(String, String)>,
) -> impl IntoResponse {
    match pipeline::remove_project_source(ctx.state.clone(), &id, &sid).await {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "SOURCE_REMOVE_FAILED", "message": e } })),
        ),
    }
}

async fn api_patch_source(
    State(ctx): State<RouterCtx>,
    AxumPath((id, sid)): AxumPath<(String, String)>,
    Json(req): Json<pipeline::SourcePatchReq>,
) -> impl IntoResponse {
    match pipeline::patch_project_source(ctx.state.clone(), &id, &sid, req).await {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "SOURCE_PATCH_FAILED", "message": e } })),
        ),
    }
}

async fn api_reorder_sources(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<ReorderSourcesReq>,
) -> impl IntoResponse {
    match pipeline::reorder_project_sources(ctx.state.clone(), &id, &req.ids).await {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "SOURCE_REORDER_FAILED", "message": e } })),
        ),
    }
}

async fn api_refresh_source(
    State(ctx): State<RouterCtx>,
    AxumPath((id, sid)): AxumPath<(String, String)>,
) -> impl IntoResponse {
    match pipeline::refresh_project_source(ctx.state.clone(), &id, &sid).await {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "SOURCE_REFRESH_FAILED", "message": e } })),
        ),
    }
}

async fn api_source_scene_bin(
    State(ctx): State<RouterCtx>,
    AxumPath((id, sid)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let map = ctx.state.projects.read().await;
    let Some(rt) = map.get(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(src) = rt.sources.iter().find(|s| s.summary.id == sid) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let etag_raw = format!(
        "{}:{:.3},{:.3},{:.3}:{:.4}:{}",
        src.summary.geom_etag,
        src.summary.offset_mm[0],
        src.summary.offset_mm[1],
        src.summary.offset_mm[2],
        src.summary.rotation_deg,
        src.bpv1_key_prefix.as_deref().unwrap_or("")
    );
    let etag_hash = crate::state::sha256_hex(etag_raw.as_bytes());
    let etag_val = format!("\"{}\"", &etag_hash[..16]);
    if let Some(inm) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        if inm == etag_val {
            return StatusCode::NOT_MODIFIED.into_response();
        }
    }
    let Some(ref bytes) = src.bpv1_bytes else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp = (StatusCode::OK, bytes.clone()).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert("x-bimmux-format", HeaderValue::from_static("BPV1"));
    if let Ok(ev) = HeaderValue::from_str(&etag_val) {
        h.insert(header::ETAG, ev);
    }
    resp
}

async fn api_save_config(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    match pipeline::save_project_config_yaml(ctx.state.clone(), &id).await {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "SAVE_CONFIG_FAILED", "message": e } })),
        ),
    }
}

async fn api_set_metrics_scope(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<MetricsScopeReq>,
) -> impl IntoResponse {
    match pipeline::set_metrics_source_scope(ctx.state.clone(), &id, req.source_id).await {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "METRICS_SCOPE_FAILED", "message": e } })),
        ),
    }
}

async fn api_reorder_projects(
    State(ctx): State<RouterCtx>,
    Json(req): Json<ReorderProjectsReq>,
) -> Json<Value> {
    let projects = ctx.state.reorder_projects(&req.ids).await;
    ctx.state.save_workspaces_to_disk().await;
    let ids: Vec<&str> = projects.iter().map(|p| p.id.as_str()).collect();
    ctx.state
        .emit_ws("projects.reordered", None, json!({ "ids": ids, "projects": projects }));
    Json(json!({ "ok": true, "projects": projects }))
}

async fn api_close_project(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    match pipeline::close_project_tab(ctx.state.clone(), &id).await {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "CLOSE_FAILED", "message": e } })),
        ),
    }
}

async fn api_project_detail(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    let map = ctx.state.projects.read().await;
    let Some(rt) = map.get(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": { "code": "NOT_FOUND", "message": "Project not found" } })),
        );
    };
    let (issues_list, issues_error) =
        match issues::load_issues(std::path::Path::new(&rt.summary.root_dir)) {
            Ok(store) => (store.issues, None),
            Err(e) => (Vec::new(), Some(e)),
        };
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "summary": rt.summary,
            "metrics": rt.metrics_report,
            "history": rt.history,
            "clash": rt.clash_report,
            "map_check": rt.map_check_report,
            "drawings": rt.drawings_summary,
            "dashboard": rt.dashboard_yaml,
            "controls_schema": rt.controls_schema,
            "untrusted_scripts": rt.untrusted_scripts,
            "issues": issues_list,
            "issues_error": issues_error,
            "has_bpv1": rt.bpv1_bytes.is_some(),
        })),
    )
}

async fn api_refresh_project(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    match pipeline::refresh_project(ctx.state.clone(), &id, true).await {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "REFRESH_FAILED", "message": e } })),
        ),
    }
}

async fn api_toggle_watch(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<WatchToggleReq>,
) -> impl IntoResponse {
    match pipeline::set_project_watch(ctx.state.clone(), &id, req.enabled).await {
        Ok(on) => (StatusCode::OK, Json(json!({ "ok": true, "watching": on }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "WATCH_FAILED", "message": e } })),
        ),
    }
}

async fn api_set_compare(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<CompareReq>,
) -> impl IntoResponse {
    let next_cmp = req.compare_project_id.filter(|s| !s.is_empty());
    {
        let mut map = ctx.state.projects.write().await;
        let Some(rt) = map.get_mut(&id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": { "code": "NOT_FOUND", "message": "Project not found" } })),
            );
        };
        if next_cmp.as_deref() == Some(pipeline::BASELINE_COMPARE_ID)
            && rt.summary.baseline_path.is_none()
        {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": { "code": "NO_BASELINE", "message": "No baseline file configured in .bimmux/project.yaml" } })),
            );
        }
        rt.summary.compare_project_id = next_cmp;
    }
    match pipeline::refresh_project(ctx.state.clone(), &id, true).await {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "COMPARE_FAILED", "message": e } })),
        ),
    }
}

async fn api_project_scene(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let want_meshes = q
        .get("meshes")
        .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"));
    let (scene_opt, rt_clone, compare_ir_opt, meta_etag) = {
        let map = ctx.state.projects.read().await;
        let Some(rt) = map.get(&id) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let cmp_ir = match rt.summary.compare_project_id.as_deref() {
            Some(pipeline::BASELINE_COMPARE_ID) => rt.baseline_ir_doc.clone(),
            Some(cid) => map.get(cid).and_then(|c| c.ir_doc.clone()),
            None => None,
        };
        (
            rt.scene_json.clone(),
            (want_meshes == Some(true)).then(|| rt.clone()),
            cmp_ir,
            rt.summary.meta_etag.clone(),
        )
    };
    let Some(mut scene) = scene_opt else {
        return (
            StatusCode::ACCEPTED,
            Json(json!({ "ok": false, "loading": true })),
        )
            .into_response();
    };
    if want_meshes == Some(false) {
        if let Some(els) = scene.get_mut("elements").and_then(Value::as_array_mut) {
            for el in els {
                if let Some(obj) = el.as_object_mut() {
                    obj.insert("meshes".into(), Value::Array(Vec::new()));
                }
            }
        }
    } else if want_meshes == Some(true) {
        let has_any_mesh = scene
            .get("elements")
            .and_then(Value::as_array)
            .is_some_and(|els| {
                els.iter().any(|e| {
                    e.get("meshes")
                        .and_then(Value::as_array)
                        .is_some_and(|m| !m.is_empty())
                })
            });
        if !has_any_mesh {
            if let Some(rt_full) = rt_clone {
                if let Ok(Ok(full_scene)) = tokio::task::spawn_blocking(move || {
                    pipeline::build_project_scene_with_meshes(&rt_full, compare_ir_opt.as_deref())
                })
                .await
                {
                    scene = full_scene;
                }
            }
        }
    }
    let mut resp = Json(scene).into_response();
    if let Ok(etag) = HeaderValue::from_str(&format!("\"{}\"", meta_etag)) {
        resp.headers_mut().insert(header::ETAG, etag);
    }
    resp
}

async fn api_project_scene_bin(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let map = ctx.state.projects.read().await;
    let Some(rt) = map.get(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let etag_val = format!("\"{}\"", rt.summary.geom_etag);
    if let Some(inm) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        if inm == etag_val {
            return StatusCode::NOT_MODIFIED.into_response();
        }
    }
    let Some(ref bytes) = rt.bpv1_bytes else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp = (StatusCode::OK, bytes.clone()).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert("x-bimmux-format", HeaderValue::from_static("BPV1"));
    if let Ok(ev) = HeaderValue::from_str(&etag_val) {
        h.insert(header::ETAG, ev);
    }
    resp
}

async fn api_project_metrics(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    let map = ctx.state.projects.read().await;
    let Some(rt) = map.get(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false })));
    };
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "metrics": rt.metrics_report,
            "history": rt.history,
            "dashboard": rt.dashboard_yaml,
        })),
    )
}

async fn api_update_dashboard(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    match pipeline::update_project_dashboard(ctx.state.clone(), &id, body).await {
        Ok(sum) => (StatusCode::OK, Json(json!({ "ok": true, "project": sum }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "DASHBOARD_UPDATE_FAILED", "message": e } })),
        ),
    }
}

async fn api_reload_dashboards(
    State(ctx): State<RouterCtx>,
    body: Option<Json<ReloadDashboardReq>>,
) -> impl IntoResponse {
    let req = body.map(|Json(r)| r).unwrap_or_default();
    match pipeline::reload_matching_dashboards(
        ctx.state.clone(),
        req.project_id.as_deref(),
        req.path.as_deref(),
    )
    .await
    {
        Ok(reloaded) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "reloaded": reloaded })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": { "code": "DASHBOARD_RELOAD_FAILED", "message": e }
            })),
        ),
    }
}

async fn api_list_metric_presets() -> impl IntoResponse {
    let builtin = vec![
        json!({ "id": "iso-9836", "label": "ISO 9836 / IPMS" }),
        json!({ "id": "envelope", "label": "Envelope & WWR" }),
        json!({ "id": "volumes", "label": "Volumes & MEP" }),
        json!({ "id": "qa", "label": "Model QA" }),
    ];
    let user = bimmux_workspace::config::list_user_presets();
    let presets_dir = bimmux_workspace::config::user_presets_dir()
        .to_string_lossy()
        .to_string();
    Json(json!({
        "ok": true,
        "builtin": builtin,
        "user": user,
        "presets_dir": presets_dir,
    }))
}

async fn api_save_metric_preset(
    State(ctx): State<RouterCtx>,
    AxumPath(slug): AxumPath<String>,
    Json(req): Json<SaveUserPresetReq>,
) -> impl IntoResponse {
    let mode = req.mode.as_deref().unwrap_or("own");
    match pipeline::save_project_as_user_preset(
        ctx.state.clone(),
        &slug,
        req.title,
        &req.project_id,
        mode,
        req.overwrite,
    )
    .await
    {
        Ok(preset) => (StatusCode::OK, Json(json!({ "ok": true, "preset": preset }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "PRESET_SAVE_FAILED", "message": e } })),
        ),
    }
}

async fn api_delete_metric_preset(
    State(ctx): State<RouterCtx>,
    AxumPath(slug): AxumPath<String>,
) -> impl IntoResponse {
    match pipeline::delete_user_preset_guarded(ctx.state.clone(), &slug).await {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))),
        Err((409, msg)) => (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": { "code": "PRESET_IN_USE", "message": msg } })),
        ),
        Err((_, msg)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "PRESET_DELETE_FAILED", "message": msg } })),
        ),
    }
}

async fn api_open_dashboard_file(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<OpenDashboardFileReq>>,
) -> impl IntoResponse {
    let target = body
        .and_then(|Json(r)| r.target)
        .unwrap_or_else(|| "file".to_string());
    match pipeline::open_dashboard_target_in_os(ctx.state.clone(), &id, &target).await {
        Ok(path) => (StatusCode::OK, Json(json!({ "ok": true, "path": path }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "OPEN_DASHBOARD_FAILED", "message": e } })),
        ),
    }
}

async fn api_run_clash(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<pipeline::ClashRunOptions>>,
) -> impl IntoResponse {
    let opts = body.map(|Json(o)| o).unwrap_or_default();
    match pipeline::run_project_clash(ctx.state.clone(), &id, opts).await {
        Ok(rep) => (StatusCode::OK, Json(json!({ "ok": true, "clash": rep }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "CLASH_FAILED", "message": e } })),
        ),
    }
}

async fn api_map_check(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    match pipeline::run_project_map_check(ctx.state.clone(), &id).await {
        Ok(rep) => (StatusCode::OK, Json(json!({ "ok": true, "map_check": rep }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "MAP_CHECK_FAILED", "message": e } })),
        ),
    }
}

// --- BCF-Compatible 3D Review Tickets (enabled in BOTH Desktop AND LAN Review Mode!) ---

async fn api_list_issues(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    let root = {
        let map = ctx.state.projects.read().await;
        map.get(&id).map(|rt| PathBuf::from(&rt.summary.root_dir))
    };
    let Some(root_dir) = root else {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false })));
    };
    match issues::load_issues(&root_dir) {
        Ok(data) => (StatusCode::OK, Json(json!({ "ok": true, "issues": data.issues }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": { "code": "ISSUES_CORRUPT", "message": e } })),
        ),
    }
}

/// Ticket writes can wait for a file lock, so they run off the async executor.
async fn run_issue_write<T: Send + 'static>(
    write: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(write)
        .await
        .map_err(|e| format!("Ticket write failed: {}", e))?
}

/// Broadcast the stored tickets after a change. They are read while holding the projects write
/// lock, so concurrent requests cannot send an older list after a newer one.
async fn publish_issues(ctx: &RouterCtx, id: &str, root_dir: &std::path::Path, send_state: bool) {
    let mut projects = ctx.state.projects.write().await;
    let Ok(all) = issues::load_issues(root_dir) else {
        return;
    };
    if let Some(rt) = projects.get_mut(id) {
        rt.summary.issues_open = all.issues.iter().filter(|i| i.status != "resolved").count();
        if send_state {
            ctx.state.emit_ws(
                "project.state",
                Some(id),
                serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
            );
        }
    }
    ctx.state
        .emit_ws("issues.updated", Some(id), json!({ "issues": all.issues }));
}

async fn api_create_issue(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<CreateIssueReq>,
) -> impl IntoResponse {
    let root = {
        let map = ctx.state.projects.read().await;
        map.get(&id).map(|rt| PathBuf::from(&rt.summary.root_dir))
    };
    let Some(root_dir) = root else {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false })));
    };
    let dir = root_dir.clone();
    match run_issue_write(move || issues::create_issue(&dir, req)).await {
        Ok(ticket) => {
            publish_issues(&ctx, &id, &root_dir, true).await;
            (StatusCode::CREATED, Json(json!({ "ok": true, "issue": ticket })))
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "ISSUE_CREATE_FAILED", "message": e } })),
        ),
    }
}

async fn api_update_issue(
    State(ctx): State<RouterCtx>,
    AxumPath((id, issue_id)): AxumPath<(String, String)>,
    Json(req): Json<UpdateIssueReq>,
) -> impl IntoResponse {
    let root = {
        let map = ctx.state.projects.read().await;
        map.get(&id).map(|rt| PathBuf::from(&rt.summary.root_dir))
    };
    let Some(root_dir) = root else {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false })));
    };
    let dir = root_dir.clone();
    match run_issue_write(move || issues::update_issue(&dir, &issue_id, req)).await {
        Ok(ticket) => {
            publish_issues(&ctx, &id, &root_dir, false).await;
            (StatusCode::OK, Json(json!({ "ok": true, "issue": ticket })))
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "ISSUE_UPDATE_FAILED", "message": e } })),
        ),
    }
}

async fn api_add_comment(
    State(ctx): State<RouterCtx>,
    AxumPath((id, issue_id)): AxumPath<(String, String)>,
    Json(req): Json<AddCommentReq>,
) -> impl IntoResponse {
    let root = {
        let map = ctx.state.projects.read().await;
        map.get(&id).map(|rt| PathBuf::from(&rt.summary.root_dir))
    };
    let Some(root_dir) = root else {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false })));
    };
    let dir = root_dir.clone();
    match run_issue_write(move || issues::add_comment(&dir, &issue_id, req)).await {
        Ok(ticket) => {
            publish_issues(&ctx, &id, &root_dir, false).await;
            (StatusCode::OK, Json(json!({ "ok": true, "issue": ticket })))
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "COMMENT_FAILED", "message": e } })),
        ),
    }
}

async fn api_export_bcf(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let info = {
        let map = ctx.state.projects.read().await;
        map.get(&id)
            .map(|rt| (rt.summary.name.clone(), PathBuf::from(&rt.summary.root_dir)))
    };
    let Some((name, root_dir)) = info else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let data = match issues::load_issues(&root_dir) {
        Ok(d) => d,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    };
    match issues::export_bcf21_zip(&name, &data) {
        Ok(bytes) => {
            let mut resp = (StatusCode::OK, bytes).into_response();
            let h = resp.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
            let fname = format!("attachment; filename=\"{}-issues.bcf\"", name.replace('"', ""));
            if let Ok(val) = HeaderValue::from_str(&fname) {
                h.insert(header::CONTENT_DISPOSITION, val);
            }
            resp
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

// --- Revit 4-Gate Sync ---

async fn api_revit_targets(State(ctx): State<RouterCtx>) -> Json<Value> {
    Json(revit::poll_revit_targets(ctx.state.clone()).await)
}

async fn api_revit_guard(
    State(ctx): State<RouterCtx>,
    Json(req): Json<RevitGuardReq>,
) -> impl IntoResponse {
    match revit::run_revit_guard(ctx.state.clone(), req).await {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "GUARD_FAILED", "message": e } })),
        ),
    }
}

async fn api_revit_pull(
    State(ctx): State<RouterCtx>,
    Json(req): Json<RevitPullReq>,
) -> impl IntoResponse {
    match revit::run_revit_pull(ctx.state.clone(), req).await {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "PULL_FAILED", "message": e } })),
        ),
    }
}

async fn api_revit_plan(
    State(ctx): State<RouterCtx>,
    Json(req): Json<RevitPlanReq>,
) -> impl IntoResponse {
    match revit::run_revit_plan(ctx.state.clone(), req).await {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "PLAN_FAILED", "message": e } })),
        ),
    }
}

async fn api_revit_apply(
    State(ctx): State<RouterCtx>,
    Json(req): Json<RevitApplyReq>,
) -> impl IntoResponse {
    match revit::run_revit_apply(ctx.state.clone(), req).await {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(e) => (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": { "code": "APPLY_REJECTED", "message": e } })),
        ),
    }
}

async fn api_revit_capture(
    State(ctx): State<RouterCtx>,
    Json(req): Json<CaptureReq>,
) -> Response {
    match revit::run_revit_capture(ctx.state.clone(), req.target_pid, &req.expected_doc).await {
        Ok(png) => {
            let mut resp = (StatusCode::OK, png).into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
            resp
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "CAPTURE_FAILED", "message": e } })),
        )
            .into_response(),
    }
}

// --- SHA-256 Trust Gate ---

async fn api_trust_approve(
    State(ctx): State<RouterCtx>,
    Json(req): Json<TrustApproveReq>,
) -> impl IntoResponse {
    let mut map = ctx.state.projects.write().await;
    let Some(rt) = map.get_mut(&req.project_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false })));
    };
    let root = fs::canonicalize(&rt.summary.root_dir)
        .unwrap_or_else(|_| PathBuf::from(&rt.summary.root_dir))
        .to_string_lossy()
        .to_string();
    let Some(script) = rt
        .untrusted_scripts
        .iter_mut()
        .find(|s| s.id == req.script_id)
    else {
        return (StatusCode::NOT_FOUND, Json(json!({ "ok": false })));
    };
    let rec = TrustRecord {
        project_root: root,
        argv: script.argv.clone(),
        sha256: script.sha256.clone(),
        approved_at_ms: now_ms(),
    };
    if let Err(e) = save_trust_record(rec) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": { "code": "TRUST_SAVE_FAILED", "message": e } })),
        );
    }
    script.trusted = true;
    rt.summary.has_untrusted_scripts = rt.untrusted_scripts.iter().any(|u| !u.trusted);
    (StatusCode::OK, Json(json!({ "ok": true })))
}

// --- LAN Read-Only Share Controls (Desktop only) ---

async fn api_lan_status(State(ctx): State<RouterCtx>) -> Json<Value> {
    let info = ctx.state.lan_handle.lock().await.info.clone();
    Json(json!({ "ok": true, "lan": info }))
}

async fn api_lan_start(
    State(ctx): State<RouterCtx>,
    Json(req): Json<LanStartReq>,
) -> impl IntoResponse {
    let mut guard = ctx.state.lan_handle.lock().await;
    if guard.info.active {
        return (StatusCode::OK, Json(json!({ "ok": true, "lan": guard.info })));
    }
    let port = req.port.unwrap_or(8780);
    let tok = Some(
        req.token
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(crate::state::generate_short_pin),
    );
    match start_lan_readonly_server(ctx.state.clone(), port, tok, ctx.dist_dir.clone()).await {
        Ok((info, tx)) => {
            guard.info = info.clone();
            guard.shutdown_tx = Some(tx);
            ctx.state.emit_ws(
                "lan.status",
                None,
                serde_json::to_value(&info).unwrap_or(Value::Null),
            );
            (StatusCode::OK, Json(json!({ "ok": true, "lan": info })))
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": { "code": "LAN_START_FAILED", "message": e } })),
        ),
    }
}

async fn api_lan_stop(State(ctx): State<RouterCtx>) -> Json<Value> {
    let mut guard = ctx.state.lan_handle.lock().await;
    if let Some(tx) = guard.shutdown_tx.take() {
        let _ = tx.send(());
    }
    guard.info = LanShareInfo {
        active: false,
        url: None,
        bind: None,
        token: None,
        read_only: true,
    };
    ctx.state.emit_ws(
        "lan.status",
        None,
        serde_json::to_value(&guard.info).unwrap_or(Value::Null),
    );
    Json(json!({ "ok": true, "lan": guard.info }))
}

async fn api_activity(State(ctx): State<RouterCtx>) -> Json<Value> {
    let log = ctx.state.activity.lock().await;
    Json(json!({ "ok": true, "entries": *log }))
}

// --- WebSocket Live Push ---

async fn ws_handler(ws: WebSocketUpgrade, State(ctx): State<RouterCtx>) -> Response {
    ws.on_upgrade(move |socket| handle_ws_client(socket, ctx.state))
}

async fn handle_ws_client(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.ws_tx.subscribe();

    let send_task = tokio::spawn(async move {
        while let Ok(ev) = rx.recv().await {
            if let Ok(txt) = serde_json::to_string(&ev) {
                if sender.send(Message::Text(txt.into())).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Some(Ok(msg)) = receiver.next().await {
        if matches!(msg, Message::Close(_)) {
            break;
        }
    }
    send_task.abort();
}

// --- Embedded Shared `bimmux-view` Stage & SPA Assets ---

async fn serve_viewer_html(
    State(ctx): State<RouterCtx>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let tok = q.get("token").cloned().unwrap_or_default();
    let pid = q.get("project").cloned().unwrap_or_default();
    let qs = if tok.is_empty() {
        String::new()
    } else {
        format!("?token={}", tok)
    };
    let api_url = (!pid.is_empty()).then(|| format!("/api/projects/{}/scene{}", pid, qs));
    let bin_url = (!pid.is_empty()).then(|| format!("/api/projects/{}/scene.bin{}", pid, qs));
    let has_webgpu =
        bimmux_viewer::find_viewer_asset("bimmux-webgpu.js", Some(&ctx.state.repo_root)).is_some();
    let has_three =
        bimmux_viewer::find_viewer_asset("bimmux-three.js", Some(&ctx.state.repo_root)).is_some();

    let html = bimmux_viewer::render_viewer_html(&bimmux_viewer::RenderHtmlOptions {
        scene: None,
        api_url: api_url.as_deref(),
        bin_api_url: bin_url.as_deref(),
        webgpu_asset_url: has_webgpu.then_some("/assets/bimmux-webgpu.js"),
        three_asset_url: has_three.then_some("/assets/bimmux-three.js"),
        clash_api_url: None,
        watch_poll_ms: 0,
        embedded_mode: false,
        readonly: true,
        title: Some("bimmux Cockpit Viewport"),
        inline_three_js: None,
        hint_root: Some(&ctx.state.repo_root),
    });
    Html(html).into_response()
}

/// Escape characters that can prematurely close an HTML `<script type="application/json">` tag
/// or break JS parsing (`<`, `>`, `&`, U+2028, U+2029).
#[cfg(test)]
fn escape_json_for_script_tag(raw_json: &str) -> String {
    bimmux_viewer::escape_json_for_script_tag(raw_json)
}

async fn serve_favicon_svg(State(ctx): State<RouterCtx>) -> Response {
    let mut candidates = Vec::new();
    if let Some(ref dist) = ctx.dist_dir {
        candidates.push(dist.join("favicon.svg"));
    }
    candidates.push(ctx.state.repo_root.join("cockpit").join("public").join("favicon.svg"));
    for p in candidates {
        if let Ok(bytes) = fs::read(&p) {
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("image/svg+xml; charset=utf-8"),
            );
            return resp;
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn serve_viewer_js_asset(ctx: &RouterCtx, asset_name: &str) -> Response {
    let Some(p) = bimmux_viewer::find_viewer_asset(asset_name, Some(&ctx.state.repo_root)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match fs::read(&p) {
        Ok(bytes) => {
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/javascript; charset=utf-8"),
            );
            resp
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn serve_webgpu_js(State(ctx): State<RouterCtx>) -> Response {
    serve_viewer_js_asset(&ctx, "bimmux-webgpu.js").await
}

async fn serve_three_js(State(ctx): State<RouterCtx>) -> Response {
    serve_viewer_js_asset(&ctx, "bimmux-three.js").await
}

async fn serve_spa_index(State(ctx): State<RouterCtx>) -> Response {
    let Some(ref dist) = ctx.dist_dir else {
        return Html("<html><body style='background:#07080b;color:#e5e7eb;font-family:monospace;padding:32px'>bimmux Cockpit API server running. Build frontend with <code>npm run build</code> inside <code>cockpit/</code>.</body></html>").into_response();
    };
    match fs::read_to_string(dist.join("index.html")) {
        Ok(html) => Html(html).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn serve_spa_asset(
    State(ctx): State<RouterCtx>,
    AxumPath(file): AxumPath<String>,
) -> Response {
    if file.contains("..") || file.starts_with('/') || file.starts_with('\\') {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(ref dist) = ctx.dist_dir else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let full = dist.join("assets").join(&file);
    match fs::read(&full) {
        Ok(bytes) => {
            let mime = if file.ends_with(".js") {
                "application/javascript; charset=utf-8"
            } else if file.ends_with(".css") {
                "text/css; charset=utf-8"
            } else if file.ends_with(".woff2") {
                "font/woff2"
            } else if file.ends_with(".svg") {
                "image/svg+xml"
            } else if file.ends_with(".png") {
                "image/png"
            } else {
                "application/octet-stream"
            };
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            resp
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ProjectTabRuntime;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    async fn raw_http(port: u16, req_str: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(req_str.as_bytes()).await.unwrap();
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

    async fn spawn_test_server(mode: ServerAccessMode, lan_token: Option<String>) -> (u16, String) {
        let (port, token, _) = spawn_test_server_with_state(mode, lan_token).await;
        (port, token)
    }

    async fn spawn_test_server_with_state(
        mode: ServerAccessMode,
        lan_token: Option<String>,
    ) -> (u16, String, Arc<AppState>) {
        let token = "test-session-token-123456".to_string();
        let state = AppState::new(token.clone(), lan_token.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ctx = RouterCtx {
            state: state.clone(),
            mode,
            bound_port: port,
            lan_token,
            dist_dir: None,
        };
        let app = build_router(ctx);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (port, token, state)
    }

    async fn add_test_project(state: &AppState, id: &str) {
        let summary = serde_json::from_value(json!({
            "id": id, "name": id, "root_dir": "", "source_path": format!("{}.ir.json", id),
            "source_kind": "ir", "preset": "iso-9836", "story_height_mm": 3000.0,
            "watching": false, "revision": 0, "geom_etag": "", "meta_etag": "", "loading": false,
            "has_untrusted_scripts": false, "elements_count": 0, "clashes_total": 0,
            "clashes_errors": 0, "issues_open": 0, "updated_at_ms": 0
        }))
        .unwrap();
        let rt = ProjectTabRuntime {
            summary,
            sources: Vec::new(),
            project_origin_m: [0.0, 0.0, 0.0],
            ir_doc: None,
            baseline_ir_doc: None,
            scene_json: None,
            bpv1_bytes: None,
            metrics_report: None,
            metrics_cache: HashMap::new(),
            clash_report: None,
            map_check_report: None,
            drawings_summary: None,
            dashboard_yaml: Value::Null,
            config_sig: String::new(),
            config_dependencies: Vec::new(),
            controls_schema: None,
            history: Default::default(),
            untrusted_scripts: Vec::new(),
        };
        state.projects.write().await.insert(id.to_string(), rt);
        state.project_order.write().await.push(id.to_string());
    }

    async fn post_reorder(port: u16, token: &str, body: &str) -> (u16, String) {
        raw_http(
            port,
            &format!(
                "POST /api/projects/reorder HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Bimmux-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                port, token, body.len(), body
            ),
        )
        .await
    }

    #[tokio::test]
    async fn reorder_projects_works_on_desktop_and_is_blocked_on_lan() {
        let (port, token, state) =
            spawn_test_server_with_state(ServerAccessMode::DesktopLocal, None).await;
        for id in ["a", "b", "c", "d"] {
            add_test_project(&state, id).await;
        }
        let mut rx = state.ws_tx.subscribe();

        // Unknown + duplicate ids are ignored; omitted "a" and "d" are appended, never lost.
        let (st, text) = post_reorder(port, &token, r#"{"ids":["c","nope","b","c"]}"#).await;
        assert_eq!(st, 200, "{}", text);
        assert_eq!(*state.project_order.read().await, ["c", "b", "a", "d"]);
        let json_body: Value =
            serde_json::from_str(text.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(json_body["ok"], true);
        let got: Vec<&str> = json_body["projects"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p["id"].as_str())
            .collect();
        assert_eq!(got, ["c", "b", "a", "d"]);

        let ev = rx.recv().await.unwrap();
        assert_eq!(ev.kind, "projects.reordered");
        assert_eq!(ev.payload["ids"], json!(["c", "b", "a", "d"]));

        let (port, _, state) = spawn_test_server_with_state(
            ServerAccessMode::LanReadOnly,
            Some("TESTPIN123".to_string()),
        )
        .await;
        for id in ["a", "b"] {
            add_test_project(&state, id).await;
        }
        let (st, text) = post_reorder(port, "TESTPIN123", r#"{"ids":["b","a"]}"#).await;
        assert_eq!(st, 403, "{}", text);
        assert!(text.contains("LAN_READ_ONLY"));
        assert_eq!(*state.project_order.read().await, ["a", "b"]);
    }

    #[tokio::test]
    async fn desktop_security_envelope_enforces_host_and_token() {
        let (port, token) = spawn_test_server(ServerAccessMode::DesktopLocal, None).await;

        // 1. Spoofed Host header -> 403 FORBIDDEN_HOST (blocks DNS rebinding)
        let (st, body) = raw_http(
            port,
            &format!(
                "GET /api/projects HTTP/1.1\r\nHost: evil.attacker.tld\r\nX-Bimmux-Token: {}\r\nConnection: close\r\n\r\n",
                token
            ),
        )
        .await;
        assert_eq!(st, 403, "expected 403 for spoofed Host, got: {}", body);
        assert!(body.contains("FORBIDDEN_HOST"));

        // 2. Valid Host, missing token -> 401 UNAUTHORIZED
        let (st2, body2) = raw_http(
            port,
            &format!(
                "GET /api/projects HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
                port
            ),
        )
        .await;
        assert_eq!(st2, 401, "expected 401 without token, got: {}", body2);
        assert!(body2.contains("UNAUTHORIZED"));

        // 3. Valid Host + valid X-Bimmux-Token -> 200 OK
        let (st3, body3) = raw_http(
            port,
            &format!(
                "GET /api/projects HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Bimmux-Token: {}\r\nConnection: close\r\n\r\n",
                port, token
            ),
        )
        .await;
        assert_eq!(st3, 200, "expected 200 with valid Host & token, got: {}", body3);
        assert!(body3.contains("\"projects\""));
    }

    #[tokio::test]
    async fn lan_readonly_blocks_writes_and_revit_while_allowing_reads() {
        let lan_pin = "TESTPIN123".to_string();
        let (port, _) =
            spawn_test_server(ServerAccessMode::LanReadOnly, Some(lan_pin.clone())).await;

        // Health reports read_only: true
        let (st_h, body_h) = raw_http(
            port,
            &format!(
                "GET /api/health HTTP/1.1\r\nHost: 192.168.1.50:{}\r\nConnection: close\r\n\r\n",
                port
            ),
        )
        .await;
        assert_eq!(st_h, 200);
        assert!(body_h.contains("\"read_only\":true"));

        // Read projects with valid LAN token -> 200 OK
        let (st_r, _) = raw_http(
            port,
            &format!(
                "GET /api/projects HTTP/1.1\r\nHost: 192.168.1.50:{}\r\nX-Bimmux-Token: {}\r\nConnection: close\r\n\r\n",
                port, lan_pin
            ),
        )
        .await;
        assert_eq!(st_r, 200);

        // Dangerous routes MUST be hard-blocked with 403 LAN_READ_ONLY
        for (method, path) in [
            ("POST", "/api/revit/apply"),
            ("POST", "/api/projects/open"),
            ("PUT", "/api/projects/p1/dashboard"),
            ("PUT", "/api/metric-presets/custom"),
            ("DELETE", "/api/metric-presets/custom"),
            ("POST", "/api/projects/p1/open-dashboard-file"),
            ("POST", "/api/trust/approve"),
            ("POST", "/api/projects/p1/compare"),
            ("DELETE", "/api/projects/p1"),
            ("POST", "/api/projects/p1/sources"),
            ("PATCH", "/api/projects/p1/sources/ar"),
            ("DELETE", "/api/projects/p1/sources/ar"),
            ("POST", "/api/projects/p1/sources/reorder"),
            ("POST", "/api/projects/p1/sources/ar/refresh"),
            ("POST", "/api/projects/p1/save-config"),
            ("POST", "/api/projects/p1/metrics-scope"),
        ] {
            let (st_b, body_b) = raw_http(
                port,
                &format!(
                    "{} {} HTTP/1.1\r\nHost: 192.168.1.50:{}\r\nX-Bimmux-Token: {}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
                    method, path, port, lan_pin
                ),
            )
            .await;
            assert_eq!(
                st_b, 403,
                "expected 403 LAN_READ_ONLY on {} {}, got {}: {}",
                method, path, st_b, body_b
            );
            assert!(body_b.contains("LAN_READ_ONLY"));
        }
    }

    #[test]
    fn bootstrap_script_escape_blocks_script_tag_breakout() {
        let evil = r#"{"apiUrl":"/api/projects/</script><script>alert(1)</script>/scene&x=1"}"#;
        let safe = escape_json_for_script_tag(evil);
        assert!(!safe.contains("</script>"));
        assert!(!safe.contains('<'));
        assert!(!safe.contains('>'));
        assert!(!safe.contains('&'));
        // Still valid JSON when decoded back
        let parsed: Value = serde_json::from_str(&safe).unwrap();
        assert!(parsed["apiUrl"].as_str().unwrap().contains("</script>"));
    }
}
