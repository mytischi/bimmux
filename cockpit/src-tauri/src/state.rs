//! Core state, workspace persistence, SHA-256 trust gate, plan tickets, and WS event types.

pub use bimmux_ir::errors::{bimmux_data_dir, now_ms, now_secs, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex, RwLock};

pub const MAX_SPARKLINE_SAMPLES: usize = 60;
pub const PLAN_TICKET_TTL_SECS: u64 = 120;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricHistorySample {
    pub ts_ms: u64,
    pub revision: u64,
    pub values: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub ts_ms: u64,
    pub level: String,
    pub project_id: Option<String>,
    pub message: String,
}

fn default_target_mode_writable() -> String {
    "writable".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectSourceSummary {
    pub id: String,
    pub label: String,
    pub path: String,
    pub kind: String,
    pub discipline: String,
    /// `"editable"` or `"reference"` (`.ifc` defaults to `"reference"`).
    pub sync_role: String,
    pub order: usize,
    pub watching: bool,
    #[serde(default)]
    pub offset_mm: [f64; 3],
    #[serde(default)]
    pub rotation_deg: f64,
    pub revision: u64,
    pub geom_etag: String,
    pub meta_etag: String,
    pub loading: bool,
    #[serde(default)]
    pub stale: bool,
    pub last_error: Option<String>,
    pub elements_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox_min_m: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox_max_m: Option<[f64; 3]>,
    #[serde(default)]
    pub has_bpv1: bool,
}

#[derive(Debug, Clone)]
pub struct CachedSourceFacts {
    pub cache_key: String,
    pub facts: Arc<bimmux_workspace::metrics::SourceFacts>,
}

#[derive(Debug, Clone)]
pub struct ProjectSourceRuntime {
    pub summary: ProjectSourceSummary,
    pub ir_doc: Option<Arc<Value>>,
    pub prebuilt_meshes: Option<Arc<bimmux_geom::PrebuiltMeshMap>>,
    pub basepoint: Option<bimmux_import::IfcBasepointInfo>,
    pub metrics_facts: Option<CachedSourceFacts>,
    pub bpv1_bytes: Option<Vec<u8>>,
    pub bpv1_origin_m: Option<[f64; 3]>,
    pub bpv1_offset_mm: [f64; 3],
    pub bpv1_rotation_deg: f64,
    pub bpv1_key_prefix: Option<String>,
    pub bpv1_geom_etag: String,
    pub scene_json: Option<Value>,
    pub scene_meta_etag: String,
    pub scene_offset_mm: [f64; 3],
    pub scene_rotation_deg: f64,
    pub scene_key_prefix: Option<String>,
    pub scene_label: String,
    pub scene_discipline: String,
    pub skipped_without_geometry: usize,
    pub run_argv: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DrawingSheetSummary {
    pub sync_key: String,
    pub number: String,
    pub name: String,
    pub paper_size: String,
    pub viewport_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DrawingDefectSummary {
    pub sync_key: String,
    pub kind: String,
    pub code: String,
    pub status: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DrawingsSummary {
    pub sheets_count: usize,
    pub views_count: usize,
    pub items_count: usize,
    pub sheets: Vec<DrawingSheetSummary>,
    pub views_by_kind: BTreeMap<String, usize>,
    pub defects: Vec<DrawingDefectSummary>,
    pub defects_errors: usize,
    pub defects_warnings: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectTabSummary {
    pub id: String,
    pub name: String,
    pub root_dir: String,
    pub source_path: String,
    pub source_kind: String,
    #[serde(default)]
    pub sources: Vec<ProjectSourceSummary>,
    #[serde(default)]
    pub primary_source_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coord_warning: Option<String>,
    #[serde(default = "default_target_mode_writable")]
    pub target_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_source_id: Option<String>,
    #[serde(default)]
    pub has_project_yaml: bool,
    /// Active `.bimmux/dashboard.yaml` file path bound to this tab (may live in a parent folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboard_path: Option<String>,
    /// Ordered layer chain resolved for the active dashboard (`builtin`, `user`, `workspace`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_layers: Vec<Value>,
    pub preset: String,
    pub story_height_mm: f64,
    pub watching: bool,
    pub revision: u64,
    pub geom_etag: String,
    pub meta_etag: String,
    pub loading: bool,
    pub last_error: Option<String>,
    /// Last error returned by `bimmux metrics`, if any (cleared on success).
    #[serde(default)]
    pub metrics_error: Option<String>,
    pub git_branch: Option<String>,
    pub compare_project_id: Option<String>,
    /// Optional resolved baseline model path from `.bimmux/project.yaml` (`baseline.file` / `baseline.path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_path: Option<String>,
    pub target_revit_pid: Option<u32>,
    pub target_doc: Option<String>,
    pub has_untrusted_scripts: bool,
    pub elements_count: usize,
    pub clashes_total: usize,
    pub clashes_errors: usize,
    #[serde(default)]
    pub drawings_sheets_count: usize,
    #[serde(default)]
    pub drawings_defects_count: usize,
    pub issues_open: usize,
    pub updated_at_ms: u64,
    /// `true` once `scene_json` is populated, i.e. `GET /scene` can actually serve geometry.
    #[serde(default)]
    pub scene_ready: bool,
    /// Bumped only when a new `scene_json` is stored (unlike `revision`, which also moves on metrics).
    #[serde(default)]
    pub scene_revision: u64,
}

#[derive(Debug, Clone)]
pub struct ProjectTabRuntime {
    pub summary: ProjectTabSummary,
    pub sources: Vec<ProjectSourceRuntime>,
    pub project_origin_m: [f64; 3],
    pub ir_doc: Option<Arc<Value>>,
    /// Cached baseline IR when comparing against `BASELINE_COMPARE_ID` (`"__baseline__"`).
    pub baseline_ir_doc: Option<Arc<Value>>,
    pub scene_json: Option<Value>,
    pub bpv1_bytes: Option<Vec<u8>>,
    pub metrics_report: Option<Value>,
    /// In-memory cache of computed metrics reports keyed by `(scope, sources_sig, compare_sig, preset, story_h, dash_sig)`.
    pub metrics_cache: HashMap<String, Value>,
    pub clash_report: Option<Value>,
    pub map_check_report: Option<Value>,
    pub drawings_summary: Option<DrawingsSummary>,
    pub dashboard_yaml: Value,
    /// Hash of on-disk `.bimmux/dashboard.yaml` + `.bimmux/project.yaml` + preset dependencies.
    pub config_sig: String,
    /// Resolved file dependencies (`dashboard.yaml`, `project.yaml`, `user:<slug>`, `extends`).
    pub config_dependencies: Vec<PathBuf>,
    pub controls_schema: Option<Value>,
    pub history: VecDeque<MetricHistorySample>,
    pub untrusted_scripts: Vec<UntrustedScriptInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UntrustedScriptInfo {
    pub id: String,
    pub argv: Vec<String>,
    pub sha256: String,
    pub trusted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrustRecord {
    pub project_root: String,
    pub argv: Vec<String>,
    pub sha256: String,
    pub approved_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrustStoreFile {
    pub records: Vec<TrustRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanTicket {
    pub ticket: String,
    pub project_id: String,
    pub source_id: String,
    #[serde(default)]
    pub multi_source: bool,
    pub ir_sha256: String,
    pub target_pid: u32,
    pub expected_doc: String,
    pub prune: bool,
    pub fallback_types: bool,
    pub delete_count: usize,
    pub created_at_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSourceEntry {
    pub id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discipline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_role: Option<String>,
    #[serde(default)]
    pub order: usize,
    #[serde(default)]
    pub watching: bool,
    #[serde(default)]
    pub offset_mm: [f64; 3],
    #[serde(default)]
    pub rotation_deg: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedWorkspaceEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub path: String,
    pub name: Option<String>,
    pub preset: Option<String>,
    pub watching: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SavedSourceEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SavedWorkspacesFile {
    pub projects: Vec<SavedWorkspaceEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsEvent {
    pub kind: String,
    pub project_id: Option<String>,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanShareInfo {
    pub active: bool,
    pub url: Option<String>,
    pub bind: Option<String>,
    pub token: Option<String>,
    pub read_only: bool,
}

pub struct LanHandle {
    pub info: LanShareInfo,
    pub shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerAccessMode {
    /// Local desktop workstation (127.0.0.1, full Revit sync & local file access)
    DesktopLocal,
    /// LAN team review mode (0.0.0.0, hard read-only for Revit/FS/scripts; Tickets & Comments allowed)
    LanReadOnly,
}

pub struct AppState {
    pub session_token: String,
    pub lan_token: Option<String>,
    pub repo_root: PathBuf,
    pub bimmux_bin: PathBuf,
    pub projects: RwLock<BTreeMap<String, ProjectTabRuntime>>,
    pub project_order: RwLock<Vec<String>>,
    pub revit_targets: RwLock<Value>,
    /// Cached `info` response per `(pid -> (live_active_document, info_json))` so background
    /// polling only hits Revit's UI thread when a PID first appears or its active document changes.
    pub revit_info_cache: Mutex<HashMap<u32, (Option<String>, Value)>>,
    pub plan_tickets: Mutex<HashMap<String, PlanTicket>>,
    pub activity: Mutex<VecDeque<ActivityEntry>>,
    pub watchers: Mutex<HashMap<String, notify::RecommendedWatcher>>,
    /// Always-on lightweight `.bimmux/dashboard.yaml` & `project.yaml` watchers keyed by `project_id`.
    pub config_watchers: Mutex<HashMap<String, notify::RecommendedWatcher>>,
    /// Per-project serialization locks for `refresh_project*` so concurrent refreshes cannot interleave.
    pub refresh_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pub lan_handle: Mutex<LanHandle>,
    pub ws_tx: broadcast::Sender<WsEvent>,
    pub local_port: RwLock<u16>,
}

impl AppState {
    pub fn new(session_token: String, lan_token: Option<String>) -> Arc<Self> {
        let (ws_tx, _) = broadcast::channel(256);
        let repo_root = resolve_bimmux_app_root();
        let bimmux_bin = resolve_bimmux_binary(&repo_root);
        Arc::new(Self {
            session_token,
            lan_token,
            repo_root,
            bimmux_bin,
            projects: RwLock::new(BTreeMap::new()),
            project_order: RwLock::new(Vec::new()),
            revit_targets: RwLock::new(serde_json::json!({ "ok": true, "targets": [] })),
            revit_info_cache: Mutex::new(HashMap::new()),
            plan_tickets: Mutex::new(HashMap::new()),
            activity: Mutex::new(VecDeque::with_capacity(120)),
            watchers: Mutex::new(HashMap::new()),
            config_watchers: Mutex::new(HashMap::new()),
            refresh_locks: Mutex::new(HashMap::new()),
            lan_handle: Mutex::new(LanHandle {
                info: LanShareInfo {
                    active: false,
                    url: None,
                    bind: None,
                    token: None,
                    read_only: true,
                },
                shutdown_tx: None,
            }),
            ws_tx,
            local_port: RwLock::new(0),
        })
    }

    pub async fn push_activity(&self, level: &str, project_id: Option<&str>, message: impl Into<String>) {
        let entry = ActivityEntry {
            ts_ms: now_ms(),
            level: level.to_string(),
            project_id: project_id.map(String::from),
            message: message.into(),
        };
        {
            let mut log = self.activity.lock().await;
            if log.len() >= 100 {
                log.pop_front();
            }
            log.push_back(entry.clone());
        }
        let _ = self.ws_tx.send(WsEvent {
            kind: "activity.log".to_string(),
            project_id: entry.project_id.clone(),
            payload: serde_json::to_value(&entry).unwrap_or(Value::Null),
        });
    }

    pub fn emit_ws(&self, kind: &str, project_id: Option<&str>, payload: Value) {
        let _ = self.ws_tx.send(WsEvent {
            kind: kind.to_string(),
            project_id: project_id.map(String::from),
            payload,
        });
    }

    pub async fn project_refresh_lock(&self, project_id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.refresh_locks.lock().await;
        locks
            .entry(project_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Apply a requested tab order. Unknown and duplicate ids are ignored; open projects missing
    /// from `ids` keep their relative order at the end, so a stale client can never drop a tab.
    pub async fn reorder_projects(&self, ids: &[String]) -> Vec<ProjectTabSummary> {
        let map = self.projects.read().await;
        let mut order = self.project_order.write().await;
        let mut next: Vec<String> = Vec::with_capacity(order.len());
        for id in ids.iter().chain(order.iter()) {
            if map.contains_key(id) && !next.contains(id) {
                next.push(id.clone());
            }
        }
        *order = next;
        order
            .iter()
            .filter_map(|id| map.get(id))
            .map(|rt| rt.summary.clone())
            .collect()
    }

    pub async fn save_workspaces_to_disk(&self) {
        let order = self.project_order.read().await.clone();
        let map = self.projects.read().await;
        let mut entries = Vec::new();
        for id in order {
            if let Some(rt) = map.get(&id) {
                let saved_sources: Vec<SavedSourceEntry> = rt
                    .sources
                    .iter()
                    .map(|s| SavedSourceEntry {
                        id: s.summary.id.clone(),
                        path: s.summary.path.clone(),
                        label: Some(s.summary.label.clone()),
                        discipline: Some(s.summary.discipline.clone()),
                        sync_role: Some(s.summary.sync_role.clone()),
                        order: s.summary.order,
                        watching: s.summary.watching,
                        offset_mm: s.summary.offset_mm,
                        rotation_deg: s.summary.rotation_deg,
                    })
                    .collect();
                entries.push(SavedWorkspaceEntry {
                    id: Some(rt.summary.id.clone()),
                    path: rt.summary.source_path.clone(),
                    name: Some(rt.summary.name.clone()),
                    preset: Some(rt.summary.preset.clone()),
                    watching: Some(rt.summary.watching),
                    sources: saved_sources,
                });
            }
        }
        let path = workspaces_file_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let file = SavedWorkspacesFile { projects: entries };
        if let Ok(raw) = serde_json::to_string_pretty(&file) {
            let _ = fs::write(path, raw + "\n");
        }
    }
}

pub fn generate_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn generate_short_pin() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    format!("{:04}-{:04}", rng.gen_range(1000..9999), rng.gen_range(1000..9999))
}

pub fn workspaces_file_path() -> PathBuf {
    // Unit tests must never overwrite the developer's real saved workspace list.
    if cfg!(test) {
        return std::env::temp_dir()
            .join(format!("bimmux_test_{}", std::process::id()))
            .join("cockpit_workspaces.json");
    }
    bimmux_data_dir().join("cockpit_workspaces.json")
}

pub fn trust_store_path() -> PathBuf {
    bimmux_data_dir().join("cockpit_trust.json")
}

pub fn load_saved_workspaces() -> Vec<SavedWorkspaceEntry> {
    let p = workspaces_file_path();
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str::<SavedWorkspacesFile>(&s).ok())
        .map(|f| f.projects)
        .unwrap_or_default()
}

pub fn load_trust_store() -> TrustStoreFile {
    let p = trust_store_path();
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str::<TrustStoreFile>(&s).ok())
        .unwrap_or_default()
}

pub fn save_trust_record(rec: TrustRecord) -> Result<(), String> {
    let mut store = load_trust_store();
    store
        .records
        .retain(|r| !(r.project_root == rec.project_root && r.argv == rec.argv));
    store.records.push(rec);
    let p = trust_store_path();
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let raw = serde_json::to_string_pretty(&store).map_err(|e| e.to_string())?;
    fs::write(p, raw + "\n").map_err(|e| e.to_string())
}

pub fn compute_script_trust_hash(root_dir: &Path, argv: &[String]) -> String {
    let mut h = Sha256::new();
    h.update(serde_json::to_string(argv).unwrap_or_default().as_bytes());
    // Also hash any local script file referenced inside argv[] so `git pull` modifying a script invalidates trust!
    for arg in argv.iter().skip(1) {
        let cand = root_dir.join(arg);
        if cand.is_file() {
            if let Ok(bytes) = fs::read(&cand) {
                h.update(b"\n---FILE---\n");
                h.update(arg.as_bytes());
                h.update(b"\n");
                h.update(&bytes);
            }
        }
    }
    format!("{:x}", h.finalize())
}

pub fn is_script_trusted(root_dir: &Path, argv: &[String], sha256: &str) -> bool {
    let canon = fs::canonicalize(root_dir)
        .unwrap_or_else(|_| root_dir.to_path_buf())
        .to_string_lossy()
        .to_string();
    let store = load_trust_store();
    store
        .records
        .iter()
        .any(|r| r.project_root == canon && r.argv == argv && r.sha256 == sha256)
}

/// Locate the bimmux app/repo root containing `ui/viewer_template.html`.
pub fn resolve_bimmux_app_root() -> PathBuf {
    if let Ok(env_root) = std::env::var("BIMMUX_HOME") {
        let p = PathBuf::from(env_root);
        if p.join("ui").join("viewer_template.html").is_file() {
            return p;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(Path::to_path_buf);
        for _ in 0..6 {
            if let Some(dir) = cur {
                if dir.join("ui").join("viewer_template.html").is_file() {
                    return dir;
                }
                if dir.join("app").join("ui").join("viewer_template.html").is_file() {
                    return dir.join("app");
                }
                cur = dir.parent().map(Path::to_path_buf);
            } else {
                break;
            }
        }
    }
    let installed = bimmux_data_dir().join("app");
    if installed.join("ui").join("viewer_template.html").is_file() {
        return installed;
    }
    if let Ok(cwd) = std::env::current_dir() {
        let mut cur = Some(cwd);
        for _ in 0..5 {
            if let Some(dir) = cur {
                if dir.join("ui").join("viewer_template.html").is_file() {
                    return dir;
                }
                cur = dir.parent().map(Path::to_path_buf);
            } else {
                break;
            }
        }
    }
    PathBuf::from(".")
}

pub fn resolve_bimmux_binary(app_root: &Path) -> PathBuf {
    let candidates = [
        app_root.join("target").join("release").join("bimmux.exe"),
        app_root.join("target").join("debug").join("bimmux.exe"),
        app_root.join("cli").join("target").join("release").join("bimmux.exe"),
        app_root.join("bin").join("bimmux.exe"),
        bimmux_data_dir().join("bin").join("bimmux.exe"),
        app_root.join("cli").join("target").join("debug").join("bimmux.exe"),
    ];
    for c in candidates {
        if c.is_file() {
            return c;
        }
    }
    PathBuf::from("bimmux")
}
