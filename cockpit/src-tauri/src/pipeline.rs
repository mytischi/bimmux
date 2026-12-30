//! Non-blocking federated project ingestion, per-source dual ETag caching, shared `f64` `origin_m`,
//! metrics/BPV1/cross-model clash pipeline, Cross-Tab diff, and per-source notify v8 watchers.

pub use bimmux_ir::paths::clean_windows_path;
use crate::issues;
use crate::scene_enrich;
use crate::state::{
    bimmux_data_dir, compute_script_trust_hash, is_script_trusted, now_ms, sha256_hex, AppState,
    CachedSourceFacts, DrawingDefectSummary, DrawingSheetSummary, DrawingsSummary,
    MetricHistorySample, ProjectSourceRuntime, ProjectSourceSummary, ProjectTabRuntime,
    ProjectTabSummary, SavedSourceEntry, SavedWorkspaceEntry, UntrustedScriptInfo,
    MAX_SPARKLINE_SAMPLES,
};
use bimmux_geom::bpv1::{has_rigid_transform, transform_point_mm, AUTO_REBASE_THRESHOLD_M};
use bimmux_workspace::config::{
    default_international_classify_rules, load_project_yaml, ProjectConfig, SourceDef, TargetDef,
    PROJECT_SCHEMA_V1,
};
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const BASELINE_COMPARE_ID: &str = "__baseline__";

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SourcePatchReq {
    pub label: Option<String>,
    pub discipline: Option<String>,
    pub sync_role: Option<String>,
    pub offset_mm: Option<[f64; 3]>,
    pub rotation_deg: Option<f64>,
    pub watching: Option<bool>,
    pub order: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ClashRunOptions {
    /// `"cross_model"` (default when `sources.len() > 1`), `"all"`, or `"pair"`.
    pub scope: Option<String>,
    /// Explicit `[source_a_id, source_b_id]` when `scope == "pair"`.
    pub pair: Option<[String; 2]>,
}

#[derive(Debug, Clone)]
enum RefreshTarget {
    /// Initial background load spawned when a tab opens; skipped if another refresh already ran.
    InitialOnly,
    /// Re-ingest every source from disk.
    All,
    /// Re-ingest only this source (plus any unloaded sources).
    Only(String),
    /// Ingest only sources without cached IR yet; keep already-loaded IRs in RAM.
    MissingOnly,
}

#[derive(Debug, Clone)]
struct ResolvedSourceSpec {
    id: String,
    label: String,
    path: PathBuf,
    discipline: String,
    sync_role: String,
    order: usize,
    watching: bool,
    offset_mm: [f64; 3],
    rotation_deg: f64,
    run_argv: Vec<String>,
}

pub fn make_cmd(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn watcher_key(project_id: &str, source_id: &str) -> String {
    format!("{}::{}", project_id, source_id)
}

pub fn default_sync_role_for_kind(kind: &str) -> &'static str {
    if kind.eq_ignore_ascii_case("ifc") {
        "reference"
    } else {
        "editable"
    }
}

pub fn infer_discipline_from_path(path: &Path) -> &'static str {
    let stem = clean_stem(path).to_lowercase();
    let tokens: Vec<&str> = stem
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let has = |list: &[&str]| tokens.iter().any(|t| list.contains(t));
    if has(&[
        "mep", "ov", "vk", "eom", "ss", "hvac", "plumb", "plumbing", "elec", "electrical",
        "mech", "mechanical", "ов", "вк", "эом", "сс", "иос", "тм", "овик",
    ]) {
        "mep"
    } else if has(&[
        "kr", "str", "struct", "structural", "kj", "km", "кж", "км", "кр", "крд", "констр",
    ]) {
        "struct"
    } else if has(&["site", "gp", "topo", "landscape", "гп", "генплан", "пзу"]) {
        "site"
    } else if has(&["ar", "arch", "architecture", "ар", "арх", "аи"]) {
        "arch"
    } else {
        "other"
    }
}

fn clean_stem(path: &Path) -> String {
    let raw = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "model".to_string());
    raw.strip_suffix(".ir")
        .or_else(|| raw.strip_suffix(".IR"))
        .unwrap_or(&raw)
        .to_string()
}

fn slugify_source_id(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "model".to_string()
    } else {
        trimmed.chars().take(32).collect()
    }
}

fn make_unique_source_id(existing: &HashSet<String>, path: &Path, preferred: Option<&str>) -> String {
    let base = preferred
        .map(slugify_source_id)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| slugify_source_id(&clean_stem(path)));
    if !existing.contains(&base) {
        return base;
    }
    for n in 2..1000 {
        let cand = format!("{}_{}", base, n);
        if !existing.contains(&cand) {
            return cand;
        }
    }
    format!("{}_{}", base, now_ms())
}

fn normalize_discipline(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "arch" | "ar" => "arch".to_string(),
        "struct" | "kr" | "str" => "struct".to_string(),
        "mep" | "hvac" => "mep".to_string(),
        "site" | "gp" => "site".to_string(),
        _ => "other".to_string(),
    }
}

fn normalize_sync_role(raw: &str) -> String {
    if raw.trim().eq_ignore_ascii_case("editable") {
        "editable".to_string()
    } else {
        "reference".to_string()
    }
}

fn make_source_runtime(spec: &ResolvedSourceSpec) -> ProjectSourceRuntime {
    let kind = detect_source_kind(&spec.path);
    ProjectSourceRuntime {
        summary: ProjectSourceSummary {
            id: spec.id.clone(),
            label: spec.label.clone(),
            path: spec.path.to_string_lossy().to_string(),
            kind,
            discipline: spec.discipline.clone(),
            sync_role: spec.sync_role.clone(),
            order: spec.order,
            watching: spec.watching,
            offset_mm: spec.offset_mm,
            rotation_deg: spec.rotation_deg,
            revision: 0,
            geom_etag: String::new(),
            meta_etag: String::new(),
            loading: true,
            stale: false,
            last_error: None,
            elements_count: 0,
            bbox_min_m: None,
            bbox_max_m: None,
            has_bpv1: false,
        },
        ir_doc: None,
        prebuilt_meshes: None,
        basepoint: None,
        metrics_facts: None,
        bpv1_bytes: None,
        bpv1_origin_m: None,
        bpv1_offset_mm: [0.0, 0.0, 0.0],
        bpv1_rotation_deg: 0.0,
        bpv1_key_prefix: None,
        bpv1_geom_etag: String::new(),
        scene_json: None,
        scene_meta_etag: String::new(),
        scene_offset_mm: [0.0, 0.0, 0.0],
        scene_rotation_deg: 0.0,
        scene_key_prefix: None,
        scene_label: String::new(),
        scene_discipline: String::new(),
        skipped_without_geometry: 0,
        run_argv: spec.run_argv.clone(),
    }
}

fn sync_project_summary_from_sources(rt: &mut ProjectTabRuntime) {
    rt.sources.sort_by_key(|s| s.summary.order);
    for (idx, src) in rt.sources.iter_mut().enumerate() {
        src.summary.order = idx;
    }
    if rt.sources.is_empty() {
        return;
    }
    let primary_idx = rt
        .sources
        .iter()
        .position(|s| s.summary.id == rt.summary.primary_source_id)
        .unwrap_or(0);
    rt.summary.primary_source_id = rt.sources[primary_idx].summary.id.clone();
    rt.summary.source_path = rt.sources[primary_idx].summary.path.clone();
    rt.summary.source_kind = rt.sources[primary_idx].summary.kind.clone();
    rt.summary.watching = rt.sources.iter().any(|s| s.summary.watching);
    rt.summary.elements_count = rt.sources.iter().map(|s| s.summary.elements_count).sum();
    rt.summary.sources = rt.sources.iter().map(|s| s.summary.clone()).collect();
    rt.ir_doc = rt.sources[primary_idx].ir_doc.clone();
    rt.bpv1_bytes = rt.sources[primary_idx].bpv1_bytes.clone();
}

pub async fn open_project_tab(
    state: Arc<AppState>,
    raw_path: String,
    custom_name: Option<String>,
    preset_override: Option<String>,
    auto_watch: bool,
) -> Result<ProjectTabSummary, String> {
    open_project_tab_internal(
        state,
        vec![raw_path],
        custom_name,
        preset_override,
        auto_watch,
        None,
        None,
    )
    .await
}

pub async fn open_project_tab_multi(
    state: Arc<AppState>,
    raw_paths: Vec<String>,
    custom_name: Option<String>,
    preset_override: Option<String>,
    auto_watch: bool,
) -> Result<ProjectTabSummary, String> {
    if raw_paths.is_empty() {
        return Err("At least one model path or folder is required.".to_string());
    }
    open_project_tab_internal(
        state,
        raw_paths,
        custom_name,
        preset_override,
        auto_watch,
        None,
        None,
    )
    .await
}

pub async fn restore_saved_workspace(
    state: Arc<AppState>,
    entry: SavedWorkspaceEntry,
) -> Result<ProjectTabSummary, String> {
    let existing_sources: Vec<SavedSourceEntry> = entry
        .sources
        .into_iter()
        .filter(|s| Path::new(&s.path).exists())
        .collect();
    let probe_path = existing_sources
        .first()
        .map(|s| Path::new(s.path.as_str()))
        .unwrap_or_else(|| Path::new(entry.path.as_str()));
    // Disk `.bimmux/dashboard.yaml` always wins over stale `cockpit_workspaces.json` preset on restart
    let has_disk_dashboard = bimmux_workspace::config::discover_workspace(probe_path)
        .ok()
        .flatten()
        .and_then(|w| w.dashboard_path)
        .is_some();
    let preset_fallback = if has_disk_dashboard { None } else { entry.preset };
    if existing_sources.is_empty() {
        return open_project_tab_internal(
            state,
            vec![entry.path],
            entry.name,
            preset_fallback,
            entry.watching.unwrap_or(false),
            entry.id,
            None,
        )
        .await;
    }
    let paths: Vec<String> = existing_sources.iter().map(|s| s.path.clone()).collect();
    open_project_tab_internal(
        state,
        paths,
        entry.name,
        preset_fallback,
        entry.watching.unwrap_or(false),
        entry.id,
        Some(existing_sources),
    )
    .await
}

async fn open_project_tab_internal(
    state: Arc<AppState>,
    raw_paths: Vec<String>,
    custom_name: Option<String>,
    preset_override: Option<String>,
    auto_watch: bool,
    forced_project_id: Option<String>,
    saved_sources_override: Option<Vec<SavedSourceEntry>>,
) -> Result<ProjectTabSummary, String> {
    let mut canon_paths = Vec::new();
    let mut seen_paths = HashSet::new();
    for raw in raw_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let p = PathBuf::from(trimmed);
        if !p.exists() {
            return Err(format!("Path does not exist: '{}'", raw));
        }
        let canon = clean_windows_path(&fs::canonicalize(&p).unwrap_or(p));
        let key = canon.to_string_lossy().to_lowercase();
        if seen_paths.insert(key) {
            canon_paths.push(canon);
        }
    }
    if canon_paths.is_empty() {
        return Err("No valid model path provided.".to_string());
    }

    let (
        root_dir,
        mut resolved_sources,
        primary_source_id,
        proj_name,
        detected_preset,
        story_height_mm,
        baseline_path,
        target_mode,
        has_project_yaml,
        dashboard_yaml,
        controls_schema,
        untrusted,
    ) = if canon_paths.len() == 1 && saved_sources_override.is_none() {
        resolve_workspace_entry(&canon_paths[0], custom_name, preset_override, auto_watch)?
    } else {
        resolve_multi_entry(
            &canon_paths,
            custom_name,
            preset_override,
            auto_watch,
            saved_sources_override.as_deref(),
        )?
    };

    // Stable project id:
    // - Saved multi-file workspaces keep their persisted ID.
    // - Single-source tabs keep the legacy deterministic `p-<sha256(source_path)>` ID.
    // - Ad-hoc multi-file projects hash the sorted paths with a `fed::` domain separator so they
    //   never collide with a single-file tab of their first source!
    let id = if let Some(fid) = forced_project_id.filter(|s| !s.trim().is_empty()) {
        fid
    } else if resolved_sources.len() == 1 && canon_paths.len() == 1 {
        format!(
            "p-{}",
            &sha256_hex(
                resolved_sources[0]
                    .path
                    .to_string_lossy()
                    .to_lowercase()
                    .as_bytes()
            )[..10]
        )
    } else {
        let mut sorted: Vec<String> = resolved_sources
            .iter()
            .map(|s| s.path.to_string_lossy().to_lowercase())
            .collect();
        sorted.sort();
        let key = format!("fed::{}", sorted.join("|"));
        format!("p-{}", &sha256_hex(key.as_bytes())[..10])
    };

    // If already open, return existing summary
    {
        let map = state.projects.read().await;
        if let Some(existing) = map.get(&id) {
            return Ok(existing.summary.clone());
        }
    }

    resolved_sources.sort_by_key(|s| s.order);
    let source_runtimes: Vec<ProjectSourceRuntime> =
        resolved_sources.iter().map(make_source_runtime).collect();
    let primary_idx = source_runtimes
        .iter()
        .position(|s| s.summary.id == primary_source_id)
        .unwrap_or(0);
    let primary_path = source_runtimes[primary_idx].summary.path.clone();
    let primary_kind = source_runtimes[primary_idx].summary.kind.clone();
    let any_watching = source_runtimes.iter().any(|s| s.summary.watching);

    let git_branch = detect_git_branch(&root_dir);
    let issues_open = issues::load_issues(&root_dir)
        .map(|st| st.issues.iter().filter(|i| i.status != "resolved").count())
        .unwrap_or(0);
    let metrics_source_id = dashboard_yaml
        .get("metrics_source_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && source_runtimes.iter().any(|src| src.summary.id == *s))
        .map(String::from);

    let summary = ProjectTabSummary {
        id: id.clone(),
        name: proj_name,
        root_dir: root_dir.to_string_lossy().to_string(),
        source_path: primary_path,
        source_kind: primary_kind,
        sources: source_runtimes.iter().map(|s| s.summary.clone()).collect(),
        primary_source_id: source_runtimes[primary_idx].summary.id.clone(),
        coord_warning: None,
        target_mode,
        metrics_source_id,
        has_project_yaml,
        dashboard_path: bimmux_workspace::config::discover_workspace(&root_dir)
            .ok()
            .flatten()
            .and_then(|w| w.dashboard_path)
            .map(|p| p.to_string_lossy().to_string()),
        config_layers: Vec::new(),
        preset: detected_preset,
        story_height_mm,
        watching: any_watching,
        revision: 0,
        geom_etag: String::new(),
        meta_etag: String::new(),
        loading: true,
        last_error: None,
        metrics_error: None,
        git_branch,
        compare_project_id: None,
        baseline_path,
        target_revit_pid: None,
        target_doc: None,
        has_untrusted_scripts: untrusted.iter().any(|u| !u.trusted),
        elements_count: 0,
        clashes_total: 0,
        clashes_errors: 0,
        drawings_sheets_count: 0,
        drawings_defects_count: 0,
        issues_open,
        updated_at_ms: now_ms(),
        scene_ready: false,
        scene_revision: 0,
    };

    let config_sig = disk_config_sig(&root_dir, &[]);
    let rt = ProjectTabRuntime {
        summary: summary.clone(),
        sources: source_runtimes,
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
        dashboard_yaml,
        config_sig,
        config_dependencies: Vec::new(),
        controls_schema,
        history: VecDeque::with_capacity(MAX_SPARKLINE_SAMPLES),
        untrusted_scripts: untrusted,
    };

    let watched_ids: Vec<String> = rt
        .sources
        .iter()
        .filter(|s| s.summary.watching)
        .map(|s| s.summary.id.clone())
        .collect();

    {
        let mut map = state.projects.write().await;
        let mut order = state.project_order.write().await;
        map.insert(id.clone(), rt);
        if !order.contains(&id) {
            order.push(id.clone());
        }
    }

    state.save_workspaces_to_disk().await;
    state.emit_ws(
        "project.opened",
        Some(&id),
        serde_json::to_value(&summary).unwrap_or(Value::Null),
    );

    for sid in watched_ids {
        let _ = set_source_watch(state.clone(), &id, &sid, true).await;
    }
    // Always watch `.bimmux/dashboard.yaml` & `project.yaml` (even when model source watch is off)
    let _ = start_project_config_watch(state.clone(), &id).await;

    let st_bg = state.clone();
    let id_bg = id.clone();
    tokio::spawn(async move {
        let _ = refresh_project_with_target(st_bg, &id_bg, RefreshTarget::InitialOnly, false).await;
    });

    Ok(summary)
}

pub async fn close_project_tab(state: Arc<AppState>, project_id: &str) -> Result<(), String> {
    let _ = set_project_watch(state.clone(), project_id, false).await;
    {
        let mut cw = state.config_watchers.lock().await;
        cw.remove(project_id);
    }
    {
        let mut locks = state.refresh_locks.lock().await;
        locks.remove(project_id);
    }
    {
        let mut map = state.projects.write().await;
        let mut order = state.project_order.write().await;
        map.remove(project_id);
        order.retain(|x| x != project_id);
    }
    state.save_workspaces_to_disk().await;
    state.emit_ws("project.closed", Some(project_id), json!({ "id": project_id }));
    Ok(())
}

pub async fn set_project_watch(
    state: Arc<AppState>,
    project_id: &str,
    enabled: bool,
) -> Result<bool, String> {
    if !enabled {
        let prefix = format!("{}::", project_id);
        {
            let mut watchers = state.watchers.lock().await;
            watchers.retain(|k, _| k != project_id && !k.starts_with(&prefix));
        }
        if let Some(rt) = state.projects.write().await.get_mut(project_id) {
            for src in &mut rt.sources {
                src.summary.watching = false;
            }
            sync_project_summary_from_sources(rt);
            rt.summary.watching = false;
            state.emit_ws(
                "project.state",
                Some(project_id),
                serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
            );
        }
        state.save_workspaces_to_disk().await;
        return Ok(false);
    }

    let source_ids: Vec<String> = {
        let map = state.projects.read().await;
        let rt = map
            .get(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        rt.sources.iter().map(|s| s.summary.id.clone()).collect()
    };

    for sid in source_ids {
        let _ = set_source_watch(state.clone(), project_id, &sid, true).await;
    }

    let watching = state
        .projects
        .read()
        .await
        .get(project_id)
        .map(|rt| rt.summary.watching)
        .unwrap_or(false);
    Ok(watching)
}

pub async fn set_source_watch(
    state: Arc<AppState>,
    project_id: &str,
    source_id: &str,
    enabled: bool,
) -> Result<bool, String> {
    let wkey = watcher_key(project_id, source_id);
    if !enabled {
        {
            let mut watchers = state.watchers.lock().await;
            watchers.remove(&wkey);
        }
        if let Some(rt) = state.projects.write().await.get_mut(project_id) {
            if let Some(src) = rt.sources.iter_mut().find(|s| s.summary.id == source_id) {
                src.summary.watching = false;
            }
            sync_project_summary_from_sources(rt);
            state.emit_ws(
                "project.state",
                Some(project_id),
                serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
            );
        }
        state.save_workspaces_to_disk().await;
        return Ok(false);
    }

    let (source_path, root_dir) = {
        let map = state.projects.read().await;
        let rt = map
            .get(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        let src = rt
            .sources
            .iter()
            .find(|s| s.summary.id == source_id)
            .ok_or_else(|| format!("Source '{}' not found", source_id))?;
        (
            PathBuf::from(&src.summary.path),
            PathBuf::from(&rt.summary.root_dir),
        )
    };

    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(16);
    let src_name = source_path
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    let mut watcher = RecommendedWatcher::new(
        move |res: Result<Event, notify::Error>| {
            if let Ok(ev) = res {
                let relevant = ev.paths.iter().any(|p| {
                    let s = p.to_string_lossy().to_lowercase();
                    if s.contains("\\.git\\")
                        || s.ends_with(".tmp")
                        || s.ends_with(".skb")
                        || s.ends_with(".lck")
                    {
                        return false;
                    }
                    let fname = p
                        .file_name()
                        .map(|n| n.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    // Never re-ingest 3D geometry on dashboard.yaml / project.yaml edits:
                    // the dedicated config watcher handles metrics-only hot-reload instantaneously.
                    fname == src_name || fname == "family-map.yaml"
                });
                if relevant {
                    let _ = tx.try_send(());
                }
            }
        },
        Config::default(),
    )
    .map_err(|e| format!("Watcher init failed: {}", e))?;

    let watch_dir = source_path.parent().unwrap_or(&root_dir);
    watcher
        .watch(watch_dir, RecursiveMode::NonRecursive)
        .map_err(|e| format!("Watch failed on '{}': {}", watch_dir.display(), e))?;
    let bm_dir = root_dir.join(".bimmux");
    if bm_dir.is_dir() && bm_dir != watch_dir {
        let _ = watcher.watch(&bm_dir, RecursiveMode::NonRecursive);
    }

    {
        let mut watchers = state.watchers.lock().await;
        watchers.insert(wkey, watcher);
    }
    if let Some(rt) = state.projects.write().await.get_mut(project_id) {
        if let Some(src) = rt.sources.iter_mut().find(|s| s.summary.id == source_id) {
            src.summary.watching = true;
        }
        sync_project_summary_from_sources(rt);
        state.emit_ws(
            "project.state",
            Some(project_id),
            serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
        );
    }
    state.save_workspaces_to_disk().await;

    let st_bg = state.clone();
    let pid_bg = project_id.to_string();
    let sid_bg = source_id.to_string();
    let watch_src = source_path.clone();
    tokio::spawn(async move {
        while rx.recv().await.is_some() {
            tokio::time::sleep(Duration::from_millis(140)).await;
            while rx.try_recv().is_ok() {}
            wait_for_file_size_stable(&watch_src).await;
            while rx.try_recv().is_ok() {}
            let _ = refresh_project_source(st_bg.clone(), &pid_bg, &sid_bg).await;
        }
    });

    Ok(true)
}

pub async fn add_project_sources(
    state: Arc<AppState>,
    project_id: &str,
    raw_paths: Vec<String>,
) -> Result<ProjectTabSummary, String> {
    if raw_paths.is_empty() {
        return Err("No model paths provided.".to_string());
    }
    let mut added_ids = Vec::new();
    let auto_watch: bool;

    {
        let mut map = state.projects.write().await;
        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        auto_watch = rt.summary.watching;

        let mut existing_ids: HashSet<String> =
            rt.sources.iter().map(|s| s.summary.id.clone()).collect();
        let mut existing_paths: HashSet<String> = rt
            .sources
            .iter()
            .map(|s| s.summary.path.to_lowercase())
            .collect();

        for raw in raw_paths {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let p = PathBuf::from(trimmed);
            if !p.is_file() {
                return Err(format!("Model file does not exist: '{}'", raw));
            }
            let canon = clean_windows_path(&fs::canonicalize(&p).unwrap_or(p));
            let key = canon.to_string_lossy().to_lowercase();
            if !existing_paths.insert(key) {
                continue; // Already in project
            }
            let sid = make_unique_source_id(&existing_ids, &canon, None);
            existing_ids.insert(sid.clone());
            let kind = detect_source_kind(&canon);
            let spec = ResolvedSourceSpec {
                id: sid.clone(),
                label: clean_stem(&canon),
                discipline: infer_discipline_from_path(&canon).to_string(),
                path: canon,
                sync_role: default_sync_role_for_kind(&kind).to_string(),
                order: rt.sources.len(),
                watching: auto_watch,
                offset_mm: [0.0, 0.0, 0.0],
                rotation_deg: 0.0,
                run_argv: Vec::new(),
            };
            rt.sources.push(make_source_runtime(&spec));
            added_ids.push(sid);
        }

        if added_ids.is_empty() {
            return Ok(rt.summary.clone());
        }
        sync_project_summary_from_sources(rt);
        state.emit_ws(
            "project.state",
            Some(project_id),
            serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
        );
    }

    state.save_workspaces_to_disk().await;
    if auto_watch {
        for sid in &added_ids {
            let _ = set_source_watch(state.clone(), project_id, sid, true).await;
        }
    }

    refresh_project_with_target(state, project_id, RefreshTarget::MissingOnly, false).await
}

/// Remove a source from a federated project WITHOUT deleting any file on disk.
pub async fn remove_project_source(
    state: Arc<AppState>,
    project_id: &str,
    source_id: &str,
) -> Result<ProjectTabSummary, String> {
    let _ = set_source_watch(state.clone(), project_id, source_id, false).await;
    {
        let mut map = state.projects.write().await;
        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        if rt.sources.len() <= 1 {
            return Err(
                "Cannot remove the last model from a project. Close the project tab instead."
                    .to_string(),
            );
        }
        let before = rt.sources.len();
        rt.sources.retain(|s| s.summary.id != source_id);
        if rt.sources.len() == before {
            return Err(format!("Source '{}' not found", source_id));
        }
        if rt.summary.metrics_source_id.as_deref() == Some(source_id) {
            rt.summary.metrics_source_id = None;
        }
        sync_project_summary_from_sources(rt);
        state.emit_ws(
            "project.state",
            Some(project_id),
            serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
        );
    }
    state.save_workspaces_to_disk().await;
    refresh_project_with_target(state, project_id, RefreshTarget::MissingOnly, false).await
}

pub async fn patch_project_source(
    state: Arc<AppState>,
    project_id: &str,
    source_id: &str,
    patch: SourcePatchReq,
) -> Result<ProjectTabSummary, String> {
    let mut needs_rebuild = false;
    let watch_change = patch.watching;

    {
        let mut map = state.projects.write().await;
        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        let src = rt
            .sources
            .iter_mut()
            .find(|s| s.summary.id == source_id)
            .ok_or_else(|| format!("Source '{}' not found", source_id))?;

        if let Some(lbl) = patch.label.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            if src.summary.label != lbl {
                src.summary.label = lbl;
                needs_rebuild = true;
            }
        }
        if let Some(disc) = patch.discipline {
            let norm = normalize_discipline(&disc);
            if src.summary.discipline != norm {
                src.summary.discipline = norm;
                needs_rebuild = true;
            }
        }
        if let Some(role) = patch.sync_role {
            src.summary.sync_role = normalize_sync_role(&role);
        }
        if let Some(off) = patch.offset_mm {
            if off.iter().all(|v| v.is_finite()) && src.summary.offset_mm != off {
                src.summary.offset_mm = off;
                needs_rebuild = true;
            }
        }
        if let Some(rot) = patch.rotation_deg {
            if rot.is_finite() && (src.summary.rotation_deg - rot).abs() > 1e-9 {
                src.summary.rotation_deg = rot;
                needs_rebuild = true;
            }
        }
        if let Some(ord) = patch.order {
            src.summary.order = ord;
        }
        sync_project_summary_from_sources(rt);
    }

    if let Some(w) = watch_change {
        let _ = set_source_watch(state.clone(), project_id, source_id, w).await;
    }

    state.save_workspaces_to_disk().await;
    if needs_rebuild {
        return refresh_project_with_target(state, project_id, RefreshTarget::MissingOnly, false)
            .await;
    }

    let map = state.projects.read().await;
    let sum = map
        .get(project_id)
        .map(|rt| rt.summary.clone())
        .ok_or_else(|| "Project not found".to_string())?;
    state.emit_ws(
        "project.state",
        Some(project_id),
        serde_json::to_value(&sum).unwrap_or(Value::Null),
    );
    Ok(sum)
}

pub async fn reorder_project_sources(
    state: Arc<AppState>,
    project_id: &str,
    ids: &[String],
) -> Result<ProjectTabSummary, String> {
    let summary = {
        let mut map = state.projects.write().await;
        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        let mut next: Vec<ProjectSourceRuntime> = Vec::with_capacity(rt.sources.len());
        let mut remaining = std::mem::take(&mut rt.sources);
        for want_id in ids {
            if let Some(pos) = remaining.iter().position(|s| &s.summary.id == want_id) {
                next.push(remaining.remove(pos));
            }
        }
        next.extend(remaining);
        for (i, s) in next.iter_mut().enumerate() {
            s.summary.order = i;
        }
        rt.sources = next;
        sync_project_summary_from_sources(rt);
        rt.summary.clone()
    };
    state.save_workspaces_to_disk().await;
    state.emit_ws(
        "project.state",
        Some(project_id),
        serde_json::to_value(&summary).unwrap_or(Value::Null),
    );
    Ok(summary)
}

/// Explicitly persist the current project federation into `.bimmux/project.yaml`.
pub async fn save_project_config_yaml(
    state: Arc<AppState>,
    project_id: &str,
) -> Result<ProjectTabSummary, String> {
    let (root_dir, name, primary_id, sources_snap) = {
        let map = state.projects.read().await;
        let rt = map
            .get(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        (
            PathBuf::from(&rt.summary.root_dir),
            rt.summary.name.clone(),
            rt.summary.primary_source_id.clone(),
            rt.sources.clone(),
        )
    };

    let bm_dir = root_dir.join(".bimmux");
    fs::create_dir_all(&bm_dir).map_err(|e| format!("Failed creating .bimmux dir: {}", e))?;
    let proj_path = bm_dir.join("project.yaml");

    let mut cfg = if proj_path.is_file() {
        load_project_yaml(&proj_path).unwrap_or_default()
    } else {
        ProjectConfig {
            schema: PROJECT_SCHEMA_V1.to_string(),
            name: name.clone(),
            target: Some(TargetDef {
                mode: "read_only".to_string(),
                ..Default::default()
            }),
            classify: default_international_classify_rules(),
            ..Default::default()
        }
    };
    if cfg.schema.is_empty() {
        cfg.schema = PROJECT_SCHEMA_V1.to_string();
    }
    if cfg.name.is_empty() {
        cfg.name = name;
    }
    if cfg.target.is_none() {
        cfg.target = Some(TargetDef {
            mode: "read_only".to_string(),
            ..Default::default()
        });
    }

    let canon_root = clean_windows_path(&fs::canonicalize(&root_dir).unwrap_or(root_dir.clone()));
    let mut new_sources: BTreeMap<String, SourceDef> = BTreeMap::new();
    let mut loaded: Vec<String> = Vec::with_capacity(sources_snap.len());
    for (idx, src) in sources_snap.iter().enumerate() {
        let src_p = PathBuf::from(&src.summary.path);
        let file_str = src_p
            .strip_prefix(&canon_root)
            .ok()
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| src.summary.path.clone());
        let prev = cfg.sources.get(&src.summary.id);
        new_sources.insert(
            src.summary.id.clone(),
            SourceDef {
                file: Some(file_str),
                watch: prev.map(|p| p.watch.clone()).unwrap_or_default(),
                run: prev.map(|p| p.run.clone()).unwrap_or_default(),
                format: Some(src.summary.kind.clone()),
                label: Some(src.summary.label.clone()),
                discipline: Some(src.summary.discipline.clone()),
                sync_role: Some(src.summary.sync_role.clone()),
                order: Some(idx),
                offset_mm: src.summary.offset_mm,
                rotation_deg: src.summary.rotation_deg,
                color_rgb: prev.and_then(|p| p.color_rgb),
            },
        );
        loaded.push(src.summary.id.clone());
    }
    cfg.sources = new_sources;
    cfg.loaded = loaded;
    cfg.active = Some(primary_id);

    let yaml = serde_yaml_ng::to_string(&cfg).map_err(|e| e.to_string())?;
    fs::write(
        &proj_path,
        format!("# bimmux federated project configuration\n{}", yaml),
    )
    .map_err(|e| format!("Failed writing '{}': {}", proj_path.display(), e))?;

    let target_mode = cfg
        .target
        .as_ref()
        .map(|t| t.mode.clone())
        .unwrap_or_else(|| "read_only".to_string());

    let summary = {
        let mut map = state.projects.write().await;
        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| "Project not found".to_string())?;
        rt.summary.has_project_yaml = true;
        rt.summary.target_mode = target_mode;
        rt.summary.updated_at_ms = now_ms();
        rt.summary.clone()
    };
    state.emit_ws(
        "project.state",
        Some(project_id),
        serde_json::to_value(&summary).unwrap_or(Value::Null),
    );
    state
        .push_activity(
            "ok",
            Some(project_id),
            format!("Saved .bimmux/project.yaml ({} models)", summary.sources.len()),
        )
        .await;
    Ok(summary)
}

pub async fn set_metrics_source_scope(
    state: Arc<AppState>,
    project_id: &str,
    source_id: Option<String>,
) -> Result<ProjectTabSummary, String> {
    let clean_sid = source_id.and_then(|s| {
        let t = s.trim().to_string();
        (!t.is_empty()).then_some(t)
    });

    enum ScopePlan {
        Hit {
            summary: ProjectTabSummary,
            root_dir: PathBuf,
            dash_val: Value,
        },
        Compute {
            root_dir: PathBuf,
            preset: String,
            story_height_mm: f64,
            dash_val: Value,
            dash_sig: String,
            sources_input: Vec<MetricsSourceInput>,
            compare_ir: Option<Arc<Value>>,
            compare_sig: String,
            is_multi: bool,
        },
        NoIr {
            summary: ProjectTabSummary,
            root_dir: PathBuf,
            dash_val: Value,
        },
    }

    let plan = {
        let mut map = state.projects.write().await;
        let (
            root_dir,
            preset,
            story_height_mm,
            dash_val,
            dash_sig,
            single_src,
            compare_id,
            baseline_ir,
            has_any_ir,
        ) = {
            let rt = map
                .get_mut(project_id)
                .ok_or_else(|| format!("Project '{}' not found", project_id))?;
            if let Some(ref sid) = clean_sid {
                if !rt.sources.iter().any(|s| &s.summary.id == sid) {
                    return Err(format!("Source '{}' not found", sid));
                }
            }
            rt.summary.metrics_source_id = clean_sid.clone();
            if let Some(obj) = rt.dashboard_yaml.as_object_mut() {
                match &clean_sid {
                    Some(sid) => {
                        obj.insert("metrics_source_id".into(), Value::String(sid.clone()));
                    }
                    None => {
                        obj.remove("metrics_source_id");
                    }
                }
            }
            let d_sig = dashboard_metrics_sig(&rt.dashboard_yaml);
            let any_ir = rt.sources.iter().any(|s| s.ir_doc.is_some());
            (
                PathBuf::from(&rt.summary.root_dir),
                rt.summary.preset.clone(),
                rt.summary.story_height_mm,
                rt.dashboard_yaml.clone(),
                d_sig,
                rt.sources.len() == 1,
                rt.summary.compare_project_id.clone(),
                rt.baseline_ir_doc.clone(),
                any_ir,
            )
        };

        let (compare_ir, compare_sig) = if single_src {
            match compare_id.as_deref() {
                Some(BASELINE_COMPARE_ID) => {
                    let sig = baseline_ir
                        .as_ref()
                        .map(|_| "baseline".to_string())
                        .unwrap_or_else(|| "none".to_string());
                    (baseline_ir, sig)
                }
                Some(cid) => {
                    let c_ir = map.get(cid).and_then(|c| c.ir_doc.clone());
                    let sig = map
                        .get(cid)
                        .map(|c| format!("{}:{}:{}", cid, c.summary.geom_etag, c.summary.meta_etag))
                        .unwrap_or_else(|| "none".to_string());
                    (c_ir, sig)
                }
                None => (None, "none".to_string()),
            }
        } else {
            (None, "none".to_string())
        };

        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;

        if !has_any_ir {
            rt.summary.updated_at_ms = now_ms();
            ScopePlan::NoIr {
                summary: rt.summary.clone(),
                root_dir,
                dash_val,
            }
        } else {
            let cache_key = build_metrics_cache_key(
                clean_sid.as_deref(),
                &rt.sources,
                &compare_sig,
                &preset,
                story_height_mm,
                &dash_sig,
            );
            if let Some(cached) = rt.metrics_cache.get(&cache_key).cloned() {
                rt.summary.metrics_error = None;
                rt.metrics_report = Some(cached.clone());
                rt.summary.updated_at_ms = now_ms();
                state.emit_ws(
                    "metrics.updated",
                    Some(project_id),
                    json!({
                        "revision": rt.summary.revision,
                        "metrics": cached,
                        "history": rt.history,
                    }),
                );
                state.emit_ws(
                    "project.state",
                    Some(project_id),
                    serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
                );
                ScopePlan::Hit {
                    summary: rt.summary.clone(),
                    root_dir,
                    dash_val,
                }
            } else {
                let inputs = collect_metrics_inputs(&rt.sources);
                ScopePlan::Compute {
                    root_dir,
                    preset,
                    story_height_mm,
                    dash_val,
                    dash_sig,
                    sources_input: inputs,
                    compare_ir,
                    compare_sig,
                    is_multi: rt.sources.len() > 1,
                }
            }
        }
    };

    let persist_dash_if_exists = |root_dir: &Path, dash_val: &Value| {
        let dash_path = root_dir.join(".bimmux").join("dashboard.yaml");
        if dash_path.is_file() {
            if let Ok(yaml_str) = serde_yaml_ng::to_string(dash_val) {
                let _ = fs::write(
                    &dash_path,
                    format!(
                        "# bimmux Cockpit dashboard (managed by UI or text)\n{}",
                        yaml_str
                    ),
                );
            }
        }
    };

    match plan {
        ScopePlan::Hit {
            summary,
            root_dir,
            dash_val,
        }
        | ScopePlan::NoIr {
            summary,
            root_dir,
            dash_val,
        } => {
            persist_dash_if_exists(&root_dir, &dash_val);
            if let Some(rt) = state.projects.write().await.get_mut(project_id) {
                rt.config_sig = disk_config_sig(&root_dir, &rt.config_dependencies);
            }
            Ok(summary)
        }
        ScopePlan::Compute {
            root_dir,
            preset,
            story_height_mm,
            dash_val,
            dash_sig,
            sources_input,
            compare_ir,
            compare_sig,
            is_multi,
        } => {
            persist_dash_if_exists(&root_dir, &dash_val);
            if let Some(rt) = state.projects.write().await.get_mut(project_id) {
                rt.config_sig = disk_config_sig(&root_dir, &rt.config_dependencies);
            }
            let root_c = root_dir.clone();
            let preset_c = preset.clone();
            let scope_c = clean_sid.clone();
            let cmp_sig_c = compare_sig.clone();
            let dash_sig_c = dash_sig.clone();
            let batch_res = tokio::task::spawn_blocking(move || {
                compute_scoped_metrics_in_process(
                    &sources_input,
                    scope_c.as_deref(),
                    compare_ir.as_deref(),
                    &cmp_sig_c,
                    &root_c,
                    &preset_c,
                    story_height_mm,
                    &dash_sig_c,
                    is_multi,
                    is_multi,
                )
            })
            .await
            .map_err(|e| e.to_string())?;

            let mut map = state.projects.write().await;
            if let Some(rt) = map.get_mut(project_id) {
                match batch_res {
                    Ok(out) => {
                        apply_metrics_compute_output(rt, &out);
                        rt.summary.metrics_error = None;
                        rt.metrics_report = Some(out.active_report.clone());
                        state.emit_ws(
                            "metrics.updated",
                            Some(project_id),
                            json!({
                                "revision": rt.summary.revision,
                                "metrics": out.active_report,
                                "history": rt.history,
                            }),
                        );
                    }
                    Err(e) => {
                        rt.summary.metrics_error = Some(e);
                    }
                }
                rt.summary.updated_at_ms = now_ms();
                state.emit_ws(
                    "project.state",
                    Some(project_id),
                    serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
                );
                return Ok(rt.summary.clone());
            }
            Err("Project not found".to_string())
        }
    }
}

pub async fn refresh_project(
    state: Arc<AppState>,
    project_id: &str,
    force_geometry: bool,
) -> Result<ProjectTabSummary, String> {
    refresh_project_with_target(state, project_id, RefreshTarget::All, force_geometry).await
}

pub async fn refresh_project_source(
    state: Arc<AppState>,
    project_id: &str,
    source_id: &str,
) -> Result<ProjectTabSummary, String> {
    refresh_project_with_target(
        state,
        project_id,
        RefreshTarget::Only(source_id.to_string()),
        false,
    )
    .await
}

/// Full reactive federated pipeline for a project tab:
/// - Never merges raw IR JSONs (each source stores its own pristine `ir_doc`).
/// - Isolates per-source failures (`stale: true` + `last_error`, keeping last valid geometry & sibling sources intact).
/// - Computes one shared `f64` `origin_m` across all loaded sources and detects coordinate drift (`coord_warning`).
/// - Compiles BPV1 + metadata scene JSON only for sources whose geometry/transform/origin/prefix changed.
async fn refresh_project_with_target(
    state: Arc<AppState>,
    project_id: &str,
    target: RefreshTarget,
    force_geometry: bool,
) -> Result<ProjectTabSummary, String> {
    let refresh_lock = state.project_refresh_lock(project_id).await;
    let _refresh_guard = refresh_lock.lock().await;
    let t0 = std::time::Instant::now();

    let (
        root_dir,
        preset,
        story_height_mm,
        prev_geom_etag,
        prev_meta_etag,
        has_scene,
        compare_id,
        baseline_path,
        metrics_source_id,
        sources_to_ingest,
    ) = {
        let mut map = state.projects.write().await;
        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        if matches!(target, RefreshTarget::InitialOnly)
            && (rt.summary.revision > 0 || rt.summary.scene_ready)
        {
            return Ok(rt.summary.clone());
        }
        rt.summary.loading = true;
        rt.summary.last_error = None;
        rt.summary.metrics_error = None;

        let mut to_ingest = Vec::new();
        for src in &mut rt.sources {
            let should_ingest = match &target {
                RefreshTarget::InitialOnly | RefreshTarget::All => true,
                RefreshTarget::Only(sid) => src.summary.id == *sid || src.ir_doc.is_none(),
                RefreshTarget::MissingOnly => src.ir_doc.is_none(),
            };
            if should_ingest {
                src.summary.loading = true;
                to_ingest.push((
                    src.summary.id.clone(),
                    PathBuf::from(&src.summary.path),
                    src.summary.kind.clone(),
                ));
            }
        }
        sync_project_summary_from_sources(rt);
        state.emit_ws(
            "project.state",
            Some(project_id),
            serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
        );
        (
            PathBuf::from(&rt.summary.root_dir),
            rt.summary.preset.clone(),
            rt.summary.story_height_mm,
            rt.summary.geom_etag.clone(),
            rt.summary.meta_etag.clone(),
            rt.scene_json.is_some(),
            rt.summary.compare_project_id.clone(),
            rt.summary.baseline_path.clone(),
            rt.summary.metrics_source_id.clone(),
            to_ingest,
        )
    };

    let bimmux_bin = state.bimmux_bin.clone();
    let repo_root = state.repo_root.clone();

    // Stage 1: Ingest each targeted source independently (never merging raw IR JSONs!)
    let mut ingest_errors: Vec<(String, String)> = Vec::new();
    for (sid, src_path, src_kind) in sources_to_ingest {
        let fname = src_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        state.emit_ws(
            "project.progress",
            Some(project_id),
            json!({ "stage": "reading", "detail": fname, "source_id": sid }),
        );
        let bin = bimmux_bin.clone();
        let rr = repo_root.clone();
        let sp = src_path.clone();
        let sk = src_kind.clone();
        let res = tokio::task::spawn_blocking(move || ingest_source_to_ir(&bin, &rr, &sp, &sk))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);

        match res {
            Ok(ingested) => {
                let ir_doc = ingested.ir_doc;
                let el_count = ir_doc
                    .get("elements")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let g_etag = ingested
                    .fast_geom_etag
                    .unwrap_or_else(|| bimmux_ir::ir::compute_document_geom_etag(&ir_doc));
                let m_etag =
                    sha256_hex(&serde_json::to_vec(&ir_doc).unwrap_or_default())[..16].to_string();

                let mut map = state.projects.write().await;
                if let Some(rt) = map.get_mut(project_id) {
                    if let Some(src) = rt.sources.iter_mut().find(|s| s.summary.id == sid) {
                        src.ir_doc = Some(Arc::new(ir_doc));
                        src.prebuilt_meshes = ingested.prebuilt_meshes.map(Arc::new);
                        src.basepoint = ingested.basepoint;
                        src.metrics_facts = None;
                        src.skipped_without_geometry = ingested.skipped;
                        src.summary.revision += 1;
                        src.summary.elements_count = el_count;
                        src.summary.geom_etag = g_etag;
                        src.summary.meta_etag = m_etag;
                        src.summary.loading = false;
                        src.summary.stale = false;
                        src.summary.last_error = None;
                    }
                    sync_project_summary_from_sources(rt);
                }
            }
            Err(err) => {
                // Partial-failure isolation: keep last valid ir_doc / bpv1_bytes / scene_json!
                let mut map = state.projects.write().await;
                if let Some(rt) = map.get_mut(project_id) {
                    if let Some(src) = rt.sources.iter_mut().find(|s| s.summary.id == sid) {
                        src.summary.loading = false;
                        src.summary.stale = true;
                        src.summary.last_error = Some(err.clone());
                    }
                    sync_project_summary_from_sources(rt);
                }
                ingest_errors.push((sid.clone(), err.clone()));
                state
                    .push_activity(
                        "error",
                        Some(project_id),
                        format!("Ingest failed ({}): {}", sid, err),
                    )
                    .await;
            }
        }
    }

    // Check if ANY source has a valid IR document; only abort completely if zero sources are usable.
    let (any_valid_ir, is_multi, primary_source_id, total_elements, total_skipped, sources_snapshot) = {
        let map = state.projects.read().await;
        let Some(rt) = map.get(project_id) else {
            return Err("Project removed during refresh".to_string());
        };
        let any_ok = rt.sources.iter().any(|s| s.ir_doc.is_some());
        let multi = rt.sources.len() > 1;
        let total_els: usize = rt.sources.iter().map(|s| s.summary.elements_count).sum();
        let total_skip: usize = rt.sources.iter().map(|s| s.skipped_without_geometry).sum();
        (
            any_ok,
            multi,
            rt.summary.primary_source_id.clone(),
            total_els,
            total_skip,
            rt.sources.clone(),
        )
    };

    if !any_valid_ir {
        let combined_err = ingest_errors
            .first()
            .map(|(_, e)| e.clone())
            .unwrap_or_else(|| "Failed ingesting project sources".to_string());
        let mut map = state.projects.write().await;
        if let Some(rt) = map.get_mut(project_id) {
            rt.summary.loading = false;
            rt.summary.last_error = Some(combined_err.clone());
            rt.summary.updated_at_ms = now_ms();
            state.emit_ws(
                "project.state",
                Some(project_id),
                serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
            );
        }
        return Err(combined_err);
    }

    // Fetch optional baseline IR for single-source compare mode
    let (compare_ir, compare_sig): (Option<Arc<Value>>, String) = if !is_multi {
        if compare_id.as_deref() == Some(BASELINE_COMPARE_ID) {
            if let Some(ref bp) = baseline_path {
                let bin = bimmux_bin.clone();
                let rr = repo_root.clone();
                let bpath = PathBuf::from(bp);
                let bkind = detect_source_kind(&bpath);
                let loaded = tokio::task::spawn_blocking(move || {
                    ingest_source_to_ir(&bin, &rr, &bpath, &bkind)
                })
                .await
                .map_err(|e| e.to_string())?;
                match loaded {
                    Ok(ingested) => {
                        let doc_arc = Arc::new(ingested.ir_doc);
                        if let Some(rt) = state.projects.write().await.get_mut(project_id) {
                            rt.baseline_ir_doc = Some(doc_arc.clone());
                        }
                        (Some(doc_arc), "baseline".to_string())
                    }
                    Err(err) => {
                        state
                            .push_activity(
                                "warn",
                                Some(project_id),
                                format!("Baseline load failed: {}", err),
                            )
                            .await;
                        if let Some(rt) = state.projects.write().await.get_mut(project_id) {
                            rt.baseline_ir_doc = None;
                        }
                        (None, "none".to_string())
                    }
                }
            } else {
                (None, "none".to_string())
            }
        } else if let Some(ref cid) = compare_id {
            if let Some(rt) = state.projects.write().await.get_mut(project_id) {
                rt.baseline_ir_doc = None;
            }
            let map = state.projects.read().await;
            let c_ir = map.get(cid).and_then(|c| c.ir_doc.clone());
            let c_sig = map
                .get(cid)
                .map(|c| format!("{}:{}:{}", cid, c.summary.geom_etag, c.summary.meta_etag))
                .unwrap_or_else(|| "none".to_string());
            (c_ir, c_sig)
        } else {
            if let Some(rt) = state.projects.write().await.get_mut(project_id) {
                rt.baseline_ir_doc = None;
            }
            (None, "none".to_string())
        }
    } else {
        (None, "none".to_string())
    };

    // Compute IR v0.4 drawings summary & 2D layout audit defects across loaded sources.
    let drawings_summary = {
        let sources_for_drawings = sources_snapshot.clone();
        tokio::task::spawn_blocking(move || extract_project_drawings_summary(&sources_for_drawings))
            .await
            .map_err(|e| e.to_string())?
    };
    {
        let mut map = state.projects.write().await;
        if let Some(rt) = map.get_mut(project_id) {
            rt.summary.drawings_sheets_count = drawings_summary
                .as_ref()
                .map_or(0, |d| d.sheets_count);
            rt.summary.drawings_defects_count = drawings_summary
                .as_ref()
                .map_or(0, |d| d.defects.len());
            rt.drawings_summary = drawings_summary;
        }
    }

    // Compute project-level ETags (single-source with identity transform preserves exact legacy ETags!)
    let (project_geom_etag, project_meta_etag) = compute_project_etags(&sources_snapshot);
    let geom_changed = force_geometry || !has_scene || project_geom_etag != prev_geom_etag;
    let meta_changed = project_meta_etag != prev_meta_etag;

    // Stage 2a: Run scoped metrics in-process (zero subprocess, zero IR clone, pre-warm all scopes!)
    state.emit_ws(
        "project.progress",
        Some(project_id),
        json!({ "stage": "metrics", "detail": format!("{} els", total_elements) }),
    );
    let dash_sig = {
        let map = state.projects.read().await;
        map.get(project_id)
            .map(|rt| dashboard_metrics_sig(&rt.dashboard_yaml))
            .unwrap_or_default()
    };
    let metrics_inputs = collect_metrics_inputs(&sources_snapshot);
    let metrics_batch_res = if !metrics_inputs.is_empty() {
        let cmp_c = compare_ir.clone();
        let cmp_sig_c = compare_sig.clone();
        let root_c = root_dir.clone();
        let preset_c = preset.clone();
        let scope_c = metrics_source_id.clone();
        let dash_sig_c = dash_sig.clone();
        tokio::task::spawn_blocking(move || {
            compute_scoped_metrics_in_process(
                &metrics_inputs,
                scope_c.as_deref(),
                cmp_c.as_deref(),
                &cmp_sig_c,
                &root_c,
                &preset_c,
                story_height_mm,
                &dash_sig_c,
                is_multi,
                is_multi,
            )
        })
        .await
        .map_err(|e| e.to_string())?
    } else {
        Err("No loaded model IR for metrics".to_string())
    };

    let (metrics_out, metrics_err) = match metrics_batch_res {
        Ok(out) => (Some(out), None),
        Err(e) => (None, Some(e)),
    };
    let t_metrics_ms = t0.elapsed().as_millis();

    {
        let mut map = state.projects.write().await;
        if let Some(rt) = map.get_mut(project_id) {
            rt.summary.revision += 1;
            rt.summary.elements_count = total_elements;
            rt.summary.geom_etag = project_geom_etag.clone();
            rt.summary.meta_etag = project_meta_etag.clone();
            rt.summary.metrics_error = metrics_err.clone();
            if let Some(ref out) = metrics_out {
                apply_metrics_compute_output(rt, out);
                let mv = &out.active_report;
                rt.metrics_report = Some(mv.clone());
                let mut sample_vals = BTreeMap::new();
                if let Some(arr) = mv.get("metrics").and_then(Value::as_array) {
                    for m in arr {
                        if let (Some(mid), Some(v)) = (
                            m.get("id").and_then(Value::as_str),
                            m.get("value").and_then(Value::as_f64),
                        ) {
                            sample_vals.insert(mid.to_string(), v);
                        }
                    }
                }
                if rt.history.len() >= MAX_SPARKLINE_SAMPLES {
                    rt.history.pop_front();
                }
                rt.history.push_back(MetricHistorySample {
                    ts_ms: now_ms(),
                    revision: rt.summary.revision,
                    values: sample_vals,
                });
                state.emit_ws(
                    "metrics.updated",
                    Some(project_id),
                    json!({
                        "revision": rt.summary.revision,
                        "metrics": mv,
                        "history": rt.history,
                    }),
                );
            }
        }
    }

    if let Some(ref err) = metrics_err {
        state
            .push_activity("warn", Some(project_id), format!("Metrics failed: {}", err))
            .await;
    }

    // Stage 2b: Per-source scene JSON -> Shared `f64` `origin_m` + `coord_warning` -> Per-source BPV1
    let mut any_scene_rebuilt = false;
    let mut any_bpv_rebuilt = false;

    if geom_changed || meta_changed {
        state.emit_ws(
            "project.progress",
            Some(project_id),
            json!({ "stage": "geometry", "detail": format!("{} els", total_elements) }),
        );

        // Pass 1: Build/reuse per-source metadata-only scene JSON & extract exact world bboxes
        type SourceSceneUpdate = (String, Value, Option<([f64; 3], [f64; 3])>);
        let mut updated_scenes: Vec<SourceSceneUpdate> = Vec::new();
        for src in &sources_snapshot {
            let Some(ref ir) = src.ir_doc else { continue };
            let desired_prefix = is_multi.then(|| src.summary.id.clone());
            let need_scene = force_geometry
                || src.scene_json.is_none()
                || src.scene_meta_etag != src.summary.meta_etag
                || src.scene_offset_mm != src.summary.offset_mm
                || (src.scene_rotation_deg - src.summary.rotation_deg).abs() > 1e-9
                || src.scene_key_prefix != desired_prefix
                || src.scene_label != src.summary.label
                || src.scene_discipline != src.summary.discipline
                || (!is_multi && compare_ir.is_some());

            if need_scene {
                let ir_c = ir.clone();
                let pb_c = src.prebuilt_meshes.clone();
                let cmp_c = if !is_multi { compare_ir.clone() } else { None };
                let opts = bimmux_geom::scene::SceneOptions {
                    include_meshes: false,
                    offset_mm: src.summary.offset_mm,
                    rotation_deg: src.summary.rotation_deg,
                    key_prefix: desired_prefix.clone(),
                    source_id: Some(src.summary.id.clone()),
                    source_label: Some(src.summary.label.clone()),
                    source_discipline: Some(src.summary.discipline.clone()),
                    ..Default::default()
                };
                let sc = tokio::task::spawn_blocking(move || {
                    let prepped = scene_enrich::prepare_ir_for_geometry(&ir_c);
                    let mut out = bimmux_geom::scene::ir_to_viewer_scene_with_prebuilt(
                        prepped.as_ref(),
                        cmp_c.as_deref(),
                        None,
                        pb_c.as_deref(),
                        &opts,
                    );
                    scene_enrich::enrich_scene_from_ir(
                        &mut out,
                        prepped.as_ref(),
                        pb_c.as_deref(),
                        &opts,
                    );
                    Ok::<Value, String>(out)
                })
                .await
                .map_err(|e| e.to_string())??;
                let bb = extract_scene_geom_bbox_m(&sc);
                updated_scenes.push((src.summary.id.clone(), sc, bb));
                any_scene_rebuilt = true;
            } else if let Some(ref existing) = src.scene_json {
                let bb = src
                    .summary
                    .bbox_min_m
                    .zip(src.summary.bbox_max_m)
                    .or_else(|| extract_scene_geom_bbox_m(existing));
                updated_scenes.push((src.summary.id.clone(), existing.clone(), bb));
            }
        }

        // Persist updated per-source scenes & bboxes, then compute shared `origin_m` + `coord_warning`
        let (project_origin_m, coord_warning, sources_for_bpv) = {
            let mut map = state.projects.write().await;
            let Some(rt) = map.get_mut(project_id) else {
                return Err("Project removed during refresh".to_string());
            };
            let desired_multi = rt.sources.len() > 1;
            for (sid, sc, bb) in updated_scenes {
                if let Some(src) = rt.sources.iter_mut().find(|s| s.summary.id == sid) {
                    src.scene_json = Some(sc);
                    src.scene_meta_etag = src.summary.meta_etag.clone();
                    src.scene_offset_mm = src.summary.offset_mm;
                    src.scene_rotation_deg = src.summary.rotation_deg;
                    src.scene_key_prefix = desired_multi.then(|| src.summary.id.clone());
                    src.scene_label = src.summary.label.clone();
                    src.scene_discipline = src.summary.discipline.clone();
                    src.summary.bbox_min_m = bb.map(|(mn, _)| mn);
                    src.summary.bbox_max_m = bb.map(|(_, mx)| mx);
                }
            }
            let warn = detect_coord_drift_warning(&rt.sources);
            let origin_m =
                compute_shared_project_origin_m(&rt.sources, &primary_source_id, warn.is_some());
            rt.project_origin_m = origin_m;
            rt.summary.coord_warning = warn.clone();
            (origin_m, warn, rt.sources.clone())
        };

        // Pass 2: Compile/reuse per-source BPV1 with exact shared `project_origin_m`
        let mut updated_bpvs: Vec<(String, Option<Vec<u8>>, Option<Value>)> = Vec::new();
        for src in &sources_for_bpv {
            let Some(ref ir) = src.ir_doc else { continue };
            let desired_prefix = is_multi.then(|| src.summary.id.clone());
            let origin_changed = src.bpv1_origin_m.is_none_or(|prev| {
                (prev[0] - project_origin_m[0]).abs() > 1e-6
                    || (prev[1] - project_origin_m[1]).abs() > 1e-6
                    || (prev[2] - project_origin_m[2]).abs() > 1e-6
            });
            let need_bpv = force_geometry
                || src.bpv1_bytes.is_none()
                || src.bpv1_geom_etag != src.summary.geom_etag
                || origin_changed
                || src.bpv1_offset_mm != src.summary.offset_mm
                || (src.bpv1_rotation_deg - src.summary.rotation_deg).abs() > 1e-9
                || src.bpv1_key_prefix != desired_prefix;

            if need_bpv {
                let ir_c = ir.clone();
                let pb_c = src.prebuilt_meshes.clone();
                let pack_opts = bimmux_geom::bpv1::PackOptions {
                    y_up: true,
                    origin_override_m: Some(project_origin_m),
                    offset_mm: src.summary.offset_mm,
                    rotation_deg: src.summary.rotation_deg,
                    key_prefix: desired_prefix.clone(),
                    source_id: Some(src.summary.id.clone()),
                    source_label: Some(src.summary.label.clone()),
                    source_discipline: Some(src.summary.discipline.clone()),
                    ..Default::default()
                };
                let bpv_res = tokio::task::spawn_blocking(move || {
                    let prepped = scene_enrich::prepare_ir_for_geometry(&ir_c);
                    bimmux_geom::bpv1::pack_ir_to_bpv1_with_prebuilt(
                        prepped.as_ref(),
                        pb_c.as_deref(),
                        &pack_opts,
                    )
                    .map(|(b, _)| b)
                    .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);

                match bpv_res {
                    Ok(bytes) => {
                        updated_bpvs.push((src.summary.id.clone(), Some(bytes), None));
                        any_bpv_rebuilt = true;
                    }
                    Err(_) => {
                        // Fallback to inline meshes in scene JSON if BPV1 compilation fails
                        let ir_fb = ir.clone();
                        let pb_fb = src.prebuilt_meshes.clone();
                        let cmp_fb = if !is_multi { compare_ir.clone() } else { None };
                        let sc_opts = bimmux_geom::scene::SceneOptions {
                            include_meshes: true,
                            offset_mm: src.summary.offset_mm,
                            rotation_deg: src.summary.rotation_deg,
                            key_prefix: desired_prefix.clone(),
                            source_id: Some(src.summary.id.clone()),
                            source_label: Some(src.summary.label.clone()),
                            source_discipline: Some(src.summary.discipline.clone()),
                            ..Default::default()
                        };
                        let fb_scene = tokio::task::spawn_blocking(move || {
                            let prepped = scene_enrich::prepare_ir_for_geometry(&ir_fb);
                            let mut out = bimmux_geom::scene::ir_to_viewer_scene_with_prebuilt(
                                prepped.as_ref(),
                                cmp_fb.as_deref(),
                                None,
                                pb_fb.as_deref(),
                                &sc_opts,
                            );
                            scene_enrich::enrich_scene_from_ir(
                                &mut out,
                                prepped.as_ref(),
                                pb_fb.as_deref(),
                                &sc_opts,
                            );
                            out
                        })
                        .await
                        .ok();
                        updated_bpvs.push((src.summary.id.clone(), None, fb_scene));
                    }
                }
            }
        }

        // Assemble final combined scene JSON & commit state
        let mut map = state.projects.write().await;
        if let Some(rt) = map.get_mut(project_id) {
            let desired_multi = rt.sources.len() > 1;
            for (sid, bpv_opt, fb_scene) in updated_bpvs {
                if let Some(src) = rt.sources.iter_mut().find(|s| s.summary.id == sid) {
                    if let Some(b) = bpv_opt {
                        src.bpv1_bytes = Some(b);
                        src.summary.has_bpv1 = true;
                        src.bpv1_origin_m = Some(project_origin_m);
                        src.bpv1_offset_mm = src.summary.offset_mm;
                        src.bpv1_rotation_deg = src.summary.rotation_deg;
                        src.bpv1_key_prefix = desired_multi.then(|| src.summary.id.clone());
                        src.bpv1_geom_etag = src.summary.geom_etag.clone();
                    } else if let Some(sc) = fb_scene {
                        src.scene_json = Some(sc);
                        src.summary.has_bpv1 = src.bpv1_bytes.is_some();
                    }
                }
            }
            for src in &mut rt.sources {
                src.summary.loading = false;
            }
            sync_project_summary_from_sources(rt);
            rt.summary.coord_warning = coord_warning;

            let combined = build_combined_scene_json(
                &rt.summary.name,
                &rt.sources,
                &rt.summary.primary_source_id,
                rt.project_origin_m,
            );
            rt.scene_json = Some(combined);
            rt.summary.scene_ready = true;
            rt.summary.scene_revision += 1;
            rt.summary.loading = false;
            rt.summary.updated_at_ms = now_ms();
            if !ingest_errors.is_empty() && rt.sources.len() == 1 {
                rt.summary.last_error = Some(ingest_errors[0].1.clone());
            }

            state.emit_ws(
                "project.state",
                Some(project_id),
                serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
            );
            state.emit_ws(
                "scene.ready",
                Some(project_id),
                json!({
                    "revision": rt.summary.revision,
                    "scene_revision": rt.summary.scene_revision,
                    "geom_etag": rt.summary.geom_etag,
                    "meta_etag": rt.summary.meta_etag,
                    "has_bpv1": rt.sources.iter().any(|s| s.bpv1_bytes.is_some()),
                }),
            );
        }
    } else {
        let mut map = state.projects.write().await;
        if let Some(rt) = map.get_mut(project_id) {
            for src in &mut rt.sources {
                src.summary.loading = false;
            }
            sync_project_summary_from_sources(rt);
            rt.summary.scene_ready = rt.scene_json.is_some();
            rt.summary.loading = false;
            rt.summary.updated_at_ms = now_ms();
            state.emit_ws(
                "project.state",
                Some(project_id),
                serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
            );
        }
    }

    let total_ms = t0.elapsed().as_millis();
    let skip_note = if total_skipped > 0 {
        format!(" ({} without geometry)", total_skipped)
    } else {
        String::new()
    };
    state
        .push_activity(
            if ingest_errors.is_empty() { "ok" } else { "warn" },
            Some(project_id),
            format!(
                "Loaded {} els{}, metrics {}ms, total {}ms{}",
                total_elements,
                skip_note,
                t_metrics_ms,
                total_ms,
                if any_bpv_rebuilt {
                    ", BPV1 ready"
                } else if any_scene_rebuilt {
                    ", meta updated"
                } else {
                    ", geom cached"
                }
            ),
        )
        .await;

    let map = state.projects.read().await;
    map.get(project_id)
        .map(|rt| rt.summary.clone())
        .ok_or_else(|| "Project removed during refresh".to_string())
}

pub async fn run_project_clash(
    state: Arc<AppState>,
    project_id: &str,
    opts: ClashRunOptions,
) -> Result<Value, String> {
    struct ClashSrc {
        id: String,
        label: String,
        ir_doc: Arc<Value>,
        prebuilt_meshes: Option<Arc<bimmux_geom::PrebuiltMeshMap>>,
        offset_mm: [f64; 3],
        rotation_deg: f64,
    }

    let sources: Vec<ClashSrc> = {
        let map = state.projects.read().await;
        let rt = map
            .get(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        rt.sources
            .iter()
            .filter_map(|s| {
                s.ir_doc.as_ref().map(|ir| ClashSrc {
                    id: s.summary.id.clone(),
                    label: s.summary.label.clone(),
                    ir_doc: ir.clone(),
                    prebuilt_meshes: s.prebuilt_meshes.clone(),
                    offset_mm: s.summary.offset_mm,
                    rotation_deg: s.summary.rotation_deg,
                })
            })
            .collect()
    };

    if sources.is_empty() {
        return Err("Project IR not loaded yet".to_string());
    }

    let is_multi = sources.len() > 1;
    let effective_scope = if !is_multi {
        "all".to_string()
    } else {
        opts.scope
            .as_deref()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| matches!(s.as_str(), "cross_model" | "all" | "pair"))
            .unwrap_or_else(|| "cross_model".to_string())
    };
    let pair_opt = opts.pair.clone();

    if effective_scope == "pair" {
        let Some([ref sa, ref sb]) = pair_opt else {
            return Err("Clash scope 'pair' requires pair: [source_a, source_b].".to_string());
        };
        if !sources.iter().any(|s| &s.id == sa) || !sources.iter().any(|s| &s.id == sb) {
            return Err(format!(
                "Clash pair [{}, {}] references an unknown or unloaded source.",
                sa, sb
            ));
        }
    }

    let scope_for_res = effective_scope.clone();
    let pair_for_res = pair_opt.clone();

    let mut res = tokio::task::spawn_blocking(move || {
        let mut all_bodies = Vec::new();
        for src in &sources {
            if effective_scope == "pair" {
                if let Some([ref sa, ref sb]) = pair_opt {
                    if &src.id != sa && &src.id != sb {
                        continue;
                    }
                }
            }
            let mut bodies = bimmux_clash::bodies_from_ir_with_prebuilt(
                &src.ir_doc,
                &src.id,
                None,
                src.prebuilt_meshes.as_deref(),
            );
            if has_rigid_transform(src.offset_mm, src.rotation_deg) {
                bimmux_clash::transform_clash_bodies(&mut bodies, src.offset_mm, src.rotation_deg);
            }
            for b in &mut bodies {
                b.link_name = src.label.clone();
                if is_multi {
                    b.sync_key = format!("{}::{}", src.id, b.sync_key);
                    b.id = b.sync_key.clone();
                    if let Some(ref h) = b.host_sync_key {
                        let ph = format!("{}::{}", src.id, h);
                        b.host_sync_key = Some(ph.clone());
                        b.host_id = Some(ph);
                    }
                    b.connected_keys = b
                        .connected_keys
                        .iter()
                        .map(|ck| format!("{}::{}", src.id, ck))
                        .collect();
                }
            }
            all_bodies.extend(bodies);
        }

        let mut cfg = bimmux_clash::ClashMatrixConfig::default();
        if effective_scope == "pair" {
            if let Some([ref sa, ref sb]) = pair_opt {
                let la = sources
                    .iter()
                    .find(|s| &s.id == sa)
                    .map(|s| s.label.as_str())
                    .unwrap_or(sa);
                let lb = sources
                    .iter()
                    .find(|s| &s.id == sb)
                    .map(|s| s.label.as_str())
                    .unwrap_or(sb);
                cfg.rules.push(bimmux_clash::ClashRule {
                    name: format!("{} × {}", la, lb),
                    mode: "all".to_string(),
                    tolerance_mm: 5.0,
                    clearance_mm: 0.0,
                    severity: None,
                    set_a: bimmux_clash::SetFilter {
                        sources: vec![sa.clone()],
                        ..Default::default()
                    },
                    set_b: bimmux_clash::SetFilter {
                        sources: vec![sb.clone()],
                        ..Default::default()
                    },
                });
            }
        } else if effective_scope == "cross_model" && is_multi {
            for i in 0..sources.len() {
                for j in (i + 1)..sources.len() {
                    cfg.rules.push(bimmux_clash::ClashRule {
                        name: format!("{} × {}", sources[i].label, sources[j].label),
                        mode: "all".to_string(),
                        tolerance_mm: 5.0,
                        clearance_mm: 0.0,
                        severity: None,
                        set_a: bimmux_clash::SetFilter {
                            sources: vec![sources[i].id.clone()],
                            ..Default::default()
                        },
                        set_b: bimmux_clash::SetFilter {
                            sources: vec![sources[j].id.clone()],
                            ..Default::default()
                        },
                    });
                }
            }
        }

        let report = bimmux_clash::run_clash_detection(&all_bodies, &cfg);
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;

    if let Some(obj) = res.as_object_mut() {
        obj.insert("scope".into(), Value::String(scope_for_res));
        if let Some(pair) = pair_for_res {
            obj.insert("pair".into(), json!(pair));
        }
    }

    let summary = res.get("summary");
    let total = summary
        .and_then(|s| s.get("total_clashes").or_else(|| s.get("total")))
        .and_then(Value::as_u64)
        .unwrap_or_else(|| {
            res.get("clashes")
                .and_then(Value::as_array)
                .map(|a| a.len() as u64)
                .unwrap_or(0)
        }) as usize;
    let errors = summary
        .and_then(|s| {
            s.get("errors").and_then(Value::as_u64).or_else(|| {
                s.get("by_severity").map(|sev| {
                    let e1 = sev.get("error").and_then(Value::as_u64).unwrap_or(0);
                    let e2 = sev.get("fail").and_then(Value::as_u64).unwrap_or(0);
                    let e3 = sev.get("critical").and_then(Value::as_u64).unwrap_or(0);
                    let e4 = sev.get("major").and_then(Value::as_u64).unwrap_or(0);
                    e1 + e2 + e3 + e4
                })
            })
        })
        .unwrap_or(0) as usize;

    {
        let mut map = state.projects.write().await;
        if let Some(rt) = map.get_mut(project_id) {
            rt.clash_report = Some(res.clone());
            rt.summary.clashes_total = total;
            rt.summary.clashes_errors = errors;
            state.emit_ws("clash.updated", Some(project_id), res.clone());
            state.emit_ws(
                "project.state",
                Some(project_id),
                serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
            );
        }
    }
    state
        .push_activity(
            if errors > 0 { "warn" } else { "ok" },
            Some(project_id),
            format!("Clash check: {} total ({} errors)", total, errors),
        )
        .await;
    Ok(res)
}

pub async fn run_project_map_check(state: Arc<AppState>, project_id: &str) -> Result<Value, String> {
    let (ir_doc, source_path, root_dir) = {
        let map = state.projects.read().await;
        let rt = map
            .get(project_id)
            .ok_or_else(|| "Project not found".to_string())?;
        (
            rt.ir_doc
                .clone()
                .ok_or_else(|| "Project IR not loaded yet".to_string())?,
            PathBuf::from(&rt.summary.source_path),
            PathBuf::from(&rt.summary.root_dir),
        )
    };
    let bin = state.bimmux_bin.clone();
    let res = tokio::task::spawn_blocking(move || {
        let low = source_path.to_string_lossy().to_lowercase();
        let (input_path, tmp_ir) = if low.ends_with(".bimc")
            || low.ends_with(".bimcraft")
            || low.ends_with(".ir.json")
        {
            (source_path, None)
        } else {
            let p = std::env::temp_dir().join(format!("bimmux_mapchk_{}.ir.json", now_ms()));
            fs::write(&p, serde_json::to_vec(&ir_doc).unwrap_or_default())
                .map_err(|e| e.to_string())?;
            (p.clone(), Some(p))
        };
        let out = make_cmd(&bin)
            .args(["map", "check", &input_path.to_string_lossy(), "--json"])
            .current_dir(&root_dir)
            .output()
            .map_err(|e| format!("Failed spawning bimmux map check: {}", e))?;
        if let Some(p) = tmp_ir {
            let _ = fs::remove_file(p);
        }
        let text = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str::<Value>(&text).map_err(|e| {
            format!(
                "bimmux map check error: {} ({})",
                e,
                String::from_utf8_lossy(&out.stderr).trim()
            )
        })
    })
    .await
    .map_err(|e| e.to_string())??;

    if let Some(rt) = state.projects.write().await.get_mut(project_id) {
        rt.map_check_report = Some(res.clone());
    }
    Ok(res)
}

pub async fn update_project_dashboard(
    state: Arc<AppState>,
    project_id: &str,
    new_dashboard: Value,
) -> Result<ProjectTabSummary, String> {
    let (root_dir, target_dash_path) = {
        let mut map = state.projects.write().await;
        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| "Project not found".to_string())?;
        if let Some(p) = new_dashboard.get("preset").and_then(Value::as_str) {
            rt.summary.preset = p.to_string();
        }
        if let Some(sh) = new_dashboard.get("story_height_mm").and_then(Value::as_f64) {
            rt.summary.story_height_mm = sh.clamp(1500.0, 12000.0);
        }
        if let Some(sid) = new_dashboard.get("metrics_source_id") {
            rt.summary.metrics_source_id = sid
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && rt.sources.iter().any(|src| src.summary.id == *s))
                .map(String::from);
        }
        rt.dashboard_yaml = new_dashboard.clone();
        let rdir = PathBuf::from(&rt.summary.root_dir);
        let bound = rt
            .summary
            .dashboard_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                bimmux_workspace::config::discover_workspace(&rdir)
                    .ok()
                    .flatten()
                    .and_then(|w| w.dashboard_path)
            })
            .unwrap_or_else(|| rdir.join(".bimmux").join("dashboard.yaml"));
        (rdir, bound)
    };

    // Persist ONLY `.bimmux/dashboard.yaml` atomically (never touches hand-written `project.yaml`)
    let yaml_str = serde_yaml_ng::to_string(&new_dashboard).map_err(|e| e.to_string())?;
    bimmux_workspace::config::atomic_write_text(
        &target_dash_path,
        &format!("# bimmux Cockpit dashboard (managed by UI or text)\n{}", yaml_str),
    )?;

    if let Some(rt) = state.projects.write().await.get_mut(project_id) {
        rt.summary.dashboard_path = Some(clean_windows_path(&target_dash_path).to_string_lossy().to_string());
    }

    // Recompute metrics in-process without touching 3D geometry, loading state, or scene_revision
    let _ = reload_project_dashboard_from_disk(state.clone(), project_id, true).await?;

    let summary = state
        .projects
        .read()
        .await
        .get(project_id)
        .map(|rt| rt.summary.clone())
        .ok_or_else(|| format!("Project '{}' not found", project_id))?;
    let _ = root_dir;
    state.save_workspaces_to_disk().await;
    Ok(summary)
}

fn find_effective_config_paths(root_dir: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let data_dir = clean_windows_path(&bimmux_data_dir());
    let mut cur = clean_windows_path(&fs::canonicalize(root_dir).unwrap_or_else(|_| root_dir.to_path_buf()));
    loop {
        let bm = cur.join(".bimmux");
        if bm != data_dir {
            let dp = bm.join("dashboard.yaml");
            let pp = bm.join("project.yaml");
            if dp.is_file() || pp.is_file() {
                return (dp.is_file().then_some(dp), pp.is_file().then_some(pp));
            }
        }
        if !cur.pop() {
            break;
        }
    }
    (None, None)
}

fn disk_config_sig(root_dir: &Path, extra_deps: &[PathBuf]) -> String {
    let (dash_p, proj_p) = find_effective_config_paths(root_dir);
    let mut buf = Vec::new();
    let mut append_file = |p: &Path| {
        buf.extend_from_slice(p.to_string_lossy().as_bytes());
        buf.push(0u8);
        if let Ok(bytes) = fs::read(p) {
            buf.extend_from_slice(&bytes);
        }
        buf.push(0xffu8);
    };
    if let Some(ref dp) = dash_p {
        append_file(dp);
    }
    if let Some(ref pp) = proj_p {
        append_file(pp);
    }
    for dep in extra_deps {
        append_file(dep);
    }
    sha256_hex(&buf)[..24].to_string()
}

/// Start an always-on lightweight watcher for `.bimmux/dashboard.yaml`, `.bimmux/project.yaml`
/// (walking ancestors so a parent `.bimmux/` created later is picked up automatically), and the
/// user presets directory (`user_presets_dir()`).
pub async fn start_project_config_watch(
    state: Arc<AppState>,
    project_id: &str,
) -> Result<(), String> {
    let root_dir = {
        let map = state.projects.read().await;
        let rt = map
            .get(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        PathBuf::from(&rt.summary.root_dir)
    };
    if !root_dir.is_dir() {
        return Ok(());
    }

    let presets_dir = bimmux_workspace::config::user_presets_dir();
    let _ = fs::create_dir_all(&presets_dir);
    let presets_dir_lc = presets_dir.to_string_lossy().to_lowercase();

    let (tx, mut rx) = tokio::sync::mpsc::channel::<bool>(16);
    let p_lc_for_cb = presets_dir_lc.clone();
    let mut watcher = RecommendedWatcher::new(
        move |res: Result<Event, notify::Error>| {
            if let Ok(ev) = res {
                let mut is_preset_ev = false;
                let relevant = ev.paths.iter().any(|p| {
                    let s = p.to_string_lossy().to_lowercase();
                    if s.contains("\\.git\\") || s.contains(".tmp.") || s.ends_with(".tmp") || s.ends_with(".lck") {
                        return false;
                    }
                    let fname = p
                        .file_name()
                        .map(|n| n.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    if s.starts_with(&p_lc_for_cb) && fname.ends_with(".dashboard.yaml") {
                        is_preset_ev = true;
                        return true;
                    }
                    fname == ".bimmux"
                        || fname == "dashboard.yaml"
                        || fname == "project.yaml"
                        || fname.ends_with(".dashboard.yaml")
                });
                if relevant {
                    let _ = tx.try_send(is_preset_ev);
                }
            }
        },
        Config::default(),
    )
    .map_err(|e| format!("Config watcher init failed: {}", e))?;

    // Collect root_dir + up to 6 ancestor directories (skipping global user data dir)
    let data_dir = clean_windows_path(&bimmux_data_dir());
    let mut ancestor_dirs: Vec<PathBuf> = Vec::new();
    let mut cur = clean_windows_path(&fs::canonicalize(&root_dir).unwrap_or_else(|_| root_dir.clone()));
    for _ in 0..7 {
        if cur.is_dir() {
            ancestor_dirs.push(cur.clone());
        }
        if !cur.pop() {
            break;
        }
    }

    let mut watched_bm: HashSet<PathBuf> = HashSet::new();
    for anc in &ancestor_dirs {
        let _ = watcher.watch(anc, RecursiveMode::NonRecursive);
        let bm = anc.join(".bimmux");
        if bm != data_dir && bm.is_dir() && watcher.watch(&bm, RecursiveMode::NonRecursive).is_ok() {
            watched_bm.insert(bm);
        }
    }
    if presets_dir.is_dir() {
        let _ = watcher.watch(&presets_dir, RecursiveMode::NonRecursive);
    }

    {
        let mut cw = state.config_watchers.lock().await;
        cw.insert(project_id.to_string(), watcher);
    }

    let st_bg = state.clone();
    let pid_bg = project_id.to_string();
    let anc_bg = ancestor_dirs;
    let data_bg = data_dir;
    tokio::spawn(async move {
        let mut watched_bm_bg = watched_bm;
        while let Some(mut preset_changed) = rx.recv().await {
            tokio::time::sleep(Duration::from_millis(160)).await;
            while let Ok(more_preset) = rx.try_recv() {
                preset_changed |= more_preset;
            }
            // Attach watch to any newly created `.bimmux/` folder along the ancestor chain
            {
                let mut cw = st_bg.config_watchers.lock().await;
                if let Some(w) = cw.get_mut(&pid_bg) {
                    for anc in &anc_bg {
                        let bm = anc.join(".bimmux");
                        if bm != data_bg
                            && bm.is_dir()
                            && !watched_bm_bg.contains(&bm)
                            && w.watch(&bm, RecursiveMode::NonRecursive).is_ok()
                        {
                            watched_bm_bg.insert(bm);
                        }
                    }
                }
            }
            if preset_changed {
                st_bg.emit_ws(
                    "presets.changed",
                    None,
                    json!({ "presets": bimmux_workspace::config::list_user_presets() }),
                );
            }
            let _ = reload_project_dashboard_from_disk(st_bg.clone(), &pid_bg, preset_changed).await;
        }
    });

    Ok(())
}

/// Reload `.bimmux/dashboard.yaml` and `.bimmux/project.yaml` classification rules for a single
/// open tab and recompute metrics in-process from cached `SourceFacts` (milliseconds, zero IFC re-import).
pub async fn reload_project_dashboard_from_disk(
    state: Arc<AppState>,
    project_id: &str,
    force: bool,
) -> Result<Value, String> {
    let (root_dir, cur_sig, proj_name, cur_deps) = {
        let map = state.projects.read().await;
        let rt = map
            .get(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        (
            PathBuf::from(&rt.summary.root_dir),
            rt.config_sig.clone(),
            rt.summary.name.clone(),
            rt.config_dependencies.clone(),
        )
    };

    let new_sig = disk_config_sig(&root_dir, &cur_deps);
    if !force && new_sig == cur_sig {
        let map = state.projects.read().await;
        if let Some(rt) = map.get(project_id) {
            return Ok(json!({
                "project_id": project_id,
                "name": rt.summary.name,
                "root_dir": rt.summary.root_dir,
                "preset": rt.summary.preset,
                "unchanged": true,
                "metrics_error": rt.summary.metrics_error,
                "metrics": rt.metrics_report,
            }));
        }
        return Err(format!("Project '{}' not found", project_id));
    }

    let (dash_path_opt, proj_path_opt) = find_effective_config_paths(&root_dir);
    let has_project_yaml = proj_path_opt.is_some();

    let parsed_dash: Result<Value, String> = if let Some(ref dp) = dash_path_opt {
        fs::read_to_string(dp)
            .map_err(|e| format!("Failed reading '{}': {}", dp.display(), e))
            .and_then(|raw| {
                serde_yaml_ng::from_str::<Value>(&raw)
                    .map_err(|e| format!("Invalid '{}': {}", dp.display(), e))
            })
    } else {
        Ok(json!({
            "schema": "bimmux.dashboard/1",
            "preset": "iso-9836",
            "story_height_mm": 3000.0,
            "metrics": {}
        }))
    };

    let new_dash = match parsed_dash {
        Ok(v) => v,
        Err(err_msg) => {
            // Keep the last good metrics_report intact while surfacing the YAML parse error!
            let (summary_json, kept_metrics, dash_val) = {
                let mut map = state.projects.write().await;
                if let Some(rt) = map.get_mut(project_id) {
                    rt.config_sig = new_sig;
                    rt.summary.has_project_yaml = has_project_yaml;
                    rt.summary.dashboard_path = dash_path_opt
                        .as_ref()
                        .map(|p| p.to_string_lossy().to_string());
                    rt.summary.metrics_error = Some(err_msg.clone());
                    rt.summary.updated_at_ms = now_ms();
                    let sj = serde_json::to_value(&rt.summary).unwrap_or(Value::Null);
                    state.emit_ws("project.state", Some(project_id), sj.clone());
                    state.emit_ws(
                        "metrics.updated",
                        Some(project_id),
                        json!({
                            "revision": rt.summary.revision,
                            "metrics": rt.metrics_report,
                            "history": rt.history,
                            "dashboard": rt.dashboard_yaml,
                            "summary": sj,
                        }),
                    );
                    (sj, rt.metrics_report.clone(), rt.dashboard_yaml.clone())
                } else {
                    (Value::Null, None, Value::Null)
                }
            };
            let _ = (summary_json, dash_val);
            return Ok(json!({
                "project_id": project_id,
                "name": proj_name,
                "root_dir": root_dir.to_string_lossy(),
                "metrics_error": err_msg,
                "metrics": kept_metrics,
            }));
        }
    };

    let default_preset_for_dash = if new_dash
        .get("extends")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        "none"
    } else {
        "iso-9836"
    };

    let (
        preset,
        story_height_mm,
        metrics_source_id,
        dash_sig,
        sources_input,
        compare_ir,
        compare_sig,
        is_multi,
    ) = {
        let mut map = state.projects.write().await;
        let (single_src, compare_id, baseline_ir) = {
            let rt = map
                .get_mut(project_id)
                .ok_or_else(|| format!("Project '{}' not found", project_id))?;
            rt.dashboard_yaml = new_dash.clone();
            rt.config_sig = new_sig;
            rt.summary.has_project_yaml = has_project_yaml;
            rt.summary.dashboard_path = dash_path_opt
                .as_ref()
                .map(|p| p.to_string_lossy().to_string());
            rt.summary.preset = new_dash
                .get("preset")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default_preset_for_dash)
                .to_string();
            rt.summary.story_height_mm = new_dash
                .get("story_height_mm")
                .and_then(Value::as_f64)
                .unwrap_or(3000.0)
                .clamp(1500.0, 12000.0);
            if let Some(sid) = new_dash.get("metrics_source_id") {
                rt.summary.metrics_source_id = sid
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && rt.sources.iter().any(|src| src.summary.id == *s))
                    .map(String::from);
            }
            rt.metrics_cache.clear();
            (
                rt.sources.len() == 1,
                rt.summary.compare_project_id.clone(),
                rt.baseline_ir_doc.clone(),
            )
        };

        let (compare_ir, compare_sig) = if single_src {
            match compare_id.as_deref() {
                Some(BASELINE_COMPARE_ID) => {
                    let sig = baseline_ir
                        .as_ref()
                        .map(|_| "baseline".to_string())
                        .unwrap_or_else(|| "none".to_string());
                    (baseline_ir, sig)
                }
                Some(cid) => {
                    let c_ir = map.get(cid).and_then(|c| c.ir_doc.clone());
                    let sig = map
                        .get(cid)
                        .map(|c| format!("{}:{}:{}", cid, c.summary.geom_etag, c.summary.meta_etag))
                        .unwrap_or_else(|| "none".to_string());
                    (c_ir, sig)
                }
                None => (None, "none".to_string()),
            }
        } else {
            (None, "none".to_string())
        };

        let rt = map
            .get(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        (
            rt.summary.preset.clone(),
            rt.summary.story_height_mm,
            rt.summary.metrics_source_id.clone(),
            dashboard_metrics_sig(&rt.dashboard_yaml),
            collect_metrics_inputs(&rt.sources),
            compare_ir,
            compare_sig,
            rt.sources.len() > 1,
        )
    };

    if sources_input.is_empty() {
        let mut map = state.projects.write().await;
        if let Some(rt) = map.get_mut(project_id) {
            rt.summary.updated_at_ms = now_ms();
            state.emit_ws(
                "project.state",
                Some(project_id),
                serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
            );
            return Ok(json!({
                "project_id": project_id,
                "name": rt.summary.name,
                "root_dir": rt.summary.root_dir,
                "preset": rt.summary.preset,
                "metrics_error": rt.summary.metrics_error,
                "metrics": rt.metrics_report,
            }));
        }
        return Err(format!("Project '{}' not found", project_id));
    }

    let root_c = root_dir.clone();
    let preset_c = preset.clone();
    let scope_c = metrics_source_id.clone();
    let cmp_sig_c = compare_sig.clone();
    let dash_sig_c = dash_sig.clone();
    let batch_res = tokio::task::spawn_blocking(move || {
        compute_scoped_metrics_in_process(
            &sources_input,
            scope_c.as_deref(),
            compare_ir.as_deref(),
            &cmp_sig_c,
            &root_c,
            &preset_c,
            story_height_mm,
            &dash_sig_c,
            is_multi,
            is_multi,
        )
    })
    .await
    .map_err(|e| e.to_string())?;

    let (result_json, activity_msg) = {
        let mut map = state.projects.write().await;
        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        let msg = match batch_res {
            Ok(out) => {
                apply_metrics_compute_output(rt, &out);
                let mv = &out.active_report;
                rt.summary.metrics_error = None;
                rt.metrics_report = Some(mv.clone());
                let mut sample_vals = BTreeMap::new();
                let mut count = 0usize;
                if let Some(arr) = mv.get("metrics").and_then(Value::as_array) {
                    count = arr.len();
                    for m in arr {
                        if let (Some(mid), Some(v)) = (
                            m.get("id").and_then(Value::as_str),
                            m.get("value").and_then(Value::as_f64),
                        ) {
                            sample_vals.insert(mid.to_string(), v);
                        }
                    }
                }
                if !sample_vals.is_empty() {
                    if rt.history.len() >= MAX_SPARKLINE_SAMPLES {
                        rt.history.pop_front();
                    }
                    rt.history.push_back(MetricHistorySample {
                        ts_ms: now_ms(),
                        revision: rt.summary.revision,
                        values: sample_vals,
                    });
                }
                rt.summary.updated_at_ms = now_ms();
                let sj = serde_json::to_value(&rt.summary).unwrap_or(Value::Null);
                state.emit_ws(
                    "metrics.updated",
                    Some(project_id),
                    json!({
                        "revision": rt.summary.revision,
                        "metrics": mv,
                        "history": rt.history,
                        "dashboard": rt.dashboard_yaml,
                        "summary": sj,
                    }),
                );
                format!("Reloaded dashboard ({} metrics)", count)
            }
            Err(e) => {
                rt.summary.metrics_error = Some(e.clone());
                rt.summary.updated_at_ms = now_ms();
                let sj = serde_json::to_value(&rt.summary).unwrap_or(Value::Null);
                state.emit_ws(
                    "metrics.updated",
                    Some(project_id),
                    json!({
                        "revision": rt.summary.revision,
                        "metrics": rt.metrics_report,
                        "history": rt.history,
                        "dashboard": rt.dashboard_yaml,
                        "summary": sj,
                    }),
                );
                format!("Dashboard reload failed: {}", e)
            }
        };
        state.emit_ws(
            "project.state",
            Some(project_id),
            serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
        );
        (
            json!({
                "project_id": project_id,
                "name": rt.summary.name,
                "root_dir": rt.summary.root_dir,
                "preset": rt.summary.preset,
                "metrics_error": rt.summary.metrics_error,
                "metrics": rt.metrics_report,
            }),
            msg,
        )
    };

    state.push_activity("info", Some(project_id), activity_msg).await;
    Ok(result_json)
}

/// Reload `.bimmux/dashboard.yaml` for a specific tab (`project_id` or `path`) or all open tabs.
pub async fn reload_matching_dashboards(
    state: Arc<AppState>,
    project_id: Option<&str>,
    path: Option<&str>,
) -> Result<Vec<Value>, String> {
    let target_ids: Vec<String> = {
        let map = state.projects.read().await;
        let order = state.project_order.read().await;
        let ordered_ids: Vec<String> = if order.is_empty() {
            map.keys().cloned().collect()
        } else {
            order
                .iter()
                .filter(|id| map.contains_key(*id))
                .cloned()
                .collect()
        };

        if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
            if map.contains_key(pid) {
                vec![pid.to_string()]
            } else {
                return Err(format!("Project '{}' not found", pid));
            }
        } else if let Some(raw_p) = path.map(str::trim).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(raw_p);
            let canon = clean_windows_path(&fs::canonicalize(&p).unwrap_or(p));
            let want_str = canon.to_string_lossy().to_lowercase();
            let presets_dir = bimmux_workspace::config::user_presets_dir();
            let is_user_preset = canon.starts_with(&presets_dir);
            // If caller passed `<parent>/.bimmux/dashboard.yaml` or `<parent>/.bimmux`, also derive `<parent>`
            let effective_ws_root = if canon
                .file_name()
                .map(|n| n.to_string_lossy().eq_ignore_ascii_case("dashboard.yaml")
                    || n.to_string_lossy().eq_ignore_ascii_case("project.yaml"))
                .unwrap_or(false)
            {
                canon
                    .parent()
                    .and_then(|bm| {
                        if bm.file_name().map(|n| n == ".bimmux").unwrap_or(false) {
                            bm.parent()
                        } else {
                            Some(bm)
                        }
                    })
                    .map(Path::to_path_buf)
            } else if canon.file_name().map(|n| n == ".bimmux").unwrap_or(false) {
                canon.parent().map(Path::to_path_buf)
            } else {
                None
            };

            let mut matched = Vec::new();
            for id in &ordered_ids {
                if let Some(rt) = map.get(id) {
                    if is_user_preset {
                        matched.push(id.clone());
                        continue;
                    }
                    let root_p = PathBuf::from(&rt.summary.root_dir);
                    let root_s = root_p.to_string_lossy().to_lowercase();
                    let src_hit = rt.sources.iter().any(|s| {
                        let sp = PathBuf::from(&s.summary.path);
                        sp.to_string_lossy().to_lowercase() == want_str
                            || effective_ws_root.as_ref().is_some_and(|wr| sp.starts_with(wr))
                    });
                    let dep_hit = rt
                        .config_dependencies
                        .iter()
                        .any(|d| d.to_string_lossy().to_lowercase() == want_str);
                    let dir_hit = root_s == want_str
                        || canon.starts_with(&root_p)
                        || root_p.starts_with(&canon)
                        || effective_ws_root
                            .as_ref()
                            .is_some_and(|wr| root_p.starts_with(wr) || wr.starts_with(&root_p));
                    if src_hit || dep_hit || dir_hit {
                        matched.push(id.clone());
                    }
                }
            }
            if matched.is_empty() {
                return Err(format!(
                    "No open Cockpit tab matches path '{}'.",
                    raw_p
                ));
            }
            matched
        } else {
            ordered_ids
        }
    };

    let mut out = Vec::with_capacity(target_ids.len());
    for id in target_ids {
        out.push(reload_project_dashboard_from_disk(state.clone(), &id, true).await?);
    }
    Ok(out)
}

/// Save a project's metrics as a reusable local preset in `user_presets_dir()`.
pub async fn save_project_as_user_preset(
    state: Arc<AppState>,
    slug: &str,
    title: Option<String>,
    project_id: &str,
    mode: &str,
    overwrite: bool,
) -> Result<bimmux_workspace::config::UserPresetInfo, String> {
    let (root_dir, cur_preset, cur_dash, story_h) = {
        let map = state.projects.read().await;
        let rt = map
            .get(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        (
            PathBuf::from(&rt.summary.root_dir),
            rt.summary.preset.clone(),
            rt.dashboard_yaml.clone(),
            rt.summary.story_height_mm,
        )
    };

    let mut cfg: bimmux_workspace::config::DashboardConfig =
        serde_json::from_value(cur_dash).unwrap_or_default();
    if mode.eq_ignore_ascii_case("effective") {
        let (_, _, resolved) = bimmux_workspace::metrics::resolve_workspace_dashboard(
            &root_dir,
            Some(&cur_preset),
            Some(story_h),
        )
        .map_err(|e| e.message.clone())?;
        cfg.preset = Some("none".to_string());
        cfg.extends.clear();
        cfg.metrics = resolved.specs;
        cfg.order = resolved.order;
        cfg.hide = resolved.hidden.into_iter().collect();
        cfg.story_height_mm = Some(resolved.story_height_mm);
    } else {
        // "own": preserve only the workspace's own metrics & extends as a standalone preset
        cfg.preset = Some("none".to_string());
        cfg.story_height_mm = Some(story_h);
    }

    let info = bimmux_workspace::config::save_user_preset(slug, title, cfg, overwrite)
        .map_err(|e| e.message.clone())?;
    state.emit_ws(
        "presets.changed",
        None,
        json!({ "presets": bimmux_workspace::config::list_user_presets() }),
    );
    Ok(info)
}

/// Delete a local user preset, refusing with 409-style message if an open tab uses it.
pub async fn delete_user_preset_guarded(
    state: Arc<AppState>,
    slug: &str,
) -> Result<(), (u16, String)> {
    let want_ref = format!("user:{}", slug.trim().to_lowercase());
    let in_use: Vec<String> = {
        let map = state.projects.read().await;
        map.values()
            .filter(|rt| rt.summary.preset.eq_ignore_ascii_case(&want_ref))
            .map(|rt| rt.summary.name.clone())
            .collect()
    };
    if !in_use.is_empty() {
        return Err((
            409,
            format!(
                "Preset '{}' is currently active in open tab(s): {}.",
                want_ref,
                in_use.join(", ")
            ),
        ));
    }
    bimmux_workspace::config::delete_user_preset(slug).map_err(|e| (400, e.message.clone()))?;
    state.emit_ws(
        "presets.changed",
        None,
        json!({ "presets": bimmux_workspace::config::list_user_presets() }),
    );
    Ok(())
}

/// Open the tab's active `.bimmux/dashboard.yaml` (or local presets folder) in the OS shell.
pub async fn open_dashboard_target_in_os(
    state: Arc<AppState>,
    project_id: &str,
    target: &str,
) -> Result<String, String> {
    let path = if target.eq_ignore_ascii_case("presets") {
        let dir = bimmux_workspace::config::user_presets_dir();
        let _ = fs::create_dir_all(&dir);
        dir
    } else {
        let (root_dir, bound) = {
            let map = state.projects.read().await;
            let rt = map
                .get(project_id)
                .ok_or_else(|| format!("Project '{}' not found", project_id))?;
            (
                PathBuf::from(&rt.summary.root_dir),
                rt.summary.dashboard_path.clone(),
            )
        };
        let p = bound
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| find_effective_config_paths(&root_dir).0)
            .unwrap_or_else(|| root_dir.join(".bimmux").join("dashboard.yaml"));
        if target.eq_ignore_ascii_case("folder") {
            let folder = p.parent().unwrap_or(&root_dir).to_path_buf();
            let _ = fs::create_dir_all(&folder);
            folder
        } else {
            if !p.is_file() {
                let default_yaml = "# bimmux Cockpit dashboard\nschema: bimmux.dashboard/1\npreset: iso-9836\nmetrics: {}\n";
                bimmux_workspace::config::atomic_write_text(&p, default_yaml)?;
            }
            p
        }
    };

    let clean = clean_windows_path(&path);
    let path_str = clean.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd");
        cmd.creation_flags(CREATE_NO_WINDOW)
            .args(["/C", "start", "", &path_str]);
        cmd.spawn()
            .map_err(|e| format!("Failed opening '{}': {}", path_str, e))?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&path_str)
            .spawn()
            .map_err(|e| format!("Failed opening '{}': {}", path_str, e))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(&path_str)
            .spawn()
            .map_err(|e| format!("Failed opening '{}': {}", path_str, e))?;
    }
    Ok(path_str)
}

// ---------------------------------------------------------------------------
// Federation Math, Scene Assembly & Scoped Metrics Helpers
// ---------------------------------------------------------------------------

fn compute_project_etags(sources: &[ProjectSourceRuntime]) -> (String, String) {
    if sources.len() == 1
        && !has_rigid_transform(sources[0].summary.offset_mm, sources[0].summary.rotation_deg)
    {
        return (
            sources[0].summary.geom_etag.clone(),
            sources[0].summary.meta_etag.clone(),
        );
    }
    let mut g_buf = String::new();
    let mut m_buf = String::new();
    for s in sources {
        g_buf.push_str(&format!(
            "{}:{}:{:.3},{:.3},{:.3}:{:.4}|",
            s.summary.id,
            s.summary.geom_etag,
            s.summary.offset_mm[0],
            s.summary.offset_mm[1],
            s.summary.offset_mm[2],
            s.summary.rotation_deg
        ));
        m_buf.push_str(&format!(
            "{}:{}:{}:{}:{:.3},{:.3},{:.3}:{:.4}|",
            s.summary.id,
            s.summary.meta_etag,
            s.summary.label,
            s.summary.discipline,
            s.summary.offset_mm[0],
            s.summary.offset_mm[1],
            s.summary.offset_mm[2],
            s.summary.rotation_deg
        ));
    }
    (
        sha256_hex(g_buf.as_bytes())[..16].to_string(),
        sha256_hex(m_buf.as_bytes())[..16].to_string(),
    )
}

fn extract_scene_geom_bbox_m(scene: &Value) -> Option<([f64; 3], [f64; 3])> {
    let els = scene.get("elements").and_then(Value::as_array)?;
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for el in els {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            continue;
        }
        let Some(bb) = el.get("bbox_m") else { continue };
        let (Some(b0), Some(b1)) = (
            bb.get("min").and_then(Value::as_array),
            bb.get("max").and_then(Value::as_array),
        ) else {
            continue;
        };
        if b0.len() < 3 || b1.len() < 3 {
            continue;
        }
        let (Some(x0), Some(y0), Some(z0), Some(x1), Some(y1), Some(z1)) = (
            b0[0].as_f64(),
            b0[1].as_f64(),
            b0[2].as_f64(),
            b1[0].as_f64(),
            b1[1].as_f64(),
            b1[2].as_f64(),
        ) else {
            continue;
        };
        if (x1 - x0).abs() < 1e-6 && (y1 - y0).abs() < 1e-6 && (z1 - z0).abs() < 1e-6 {
            continue;
        }
        mn[0] = mn[0].min(x0);
        mn[1] = mn[1].min(y0);
        mn[2] = mn[2].min(z0);
        mx[0] = mx[0].max(x1);
        mx[1] = mx[1].max(y1);
        mx[2] = mx[2].max(z1);
        any = true;
    }
    any.then_some((mn, mx))
}

fn detect_coord_drift_warning(sources: &[ProjectSourceRuntime]) -> Option<String> {
    let boxes: Vec<(&str, [f64; 3], [f64; 3])> = sources
        .iter()
        .filter_map(|s| {
            let mn = s.summary.bbox_min_m?;
            let mx = s.summary.bbox_max_m?;
            Some((s.summary.label.as_str(), mn, mx))
        })
        .collect();
    if boxes.len() < 2 {
        return None;
    }
    let diag = |mn: [f64; 3], mx: [f64; 3]| {
        ((mx[0] - mn[0]).powi(2) + (mx[1] - mn[1]).powi(2) + (mx[2] - mn[2]).powi(2)).sqrt()
    };
    let mut worst: Option<(f64, &str, &str)> = None;
    for i in 0..boxes.len() {
        for j in (i + 1)..boxes.len() {
            let (la, a0, a1) = boxes[i];
            let (lb, b0, b1) = boxes[j];
            let dx = (a0[0] - b1[0]).max(b0[0] - a1[0]).max(0.0);
            let dy = (a0[1] - b1[1]).max(b0[1] - a1[1]).max(0.0);
            let dz = (a0[2] - b1[2]).max(b0[2] - a1[2]).max(0.0);
            let sep_m = (dx * dx + dy * dy + dz * dz).sqrt();
            let combined_size = (diag(a0, a1) + diag(b0, b1)).max(1.0);
            let drifted = sep_m > 500.0 || (sep_m > 100.0 && sep_m > 10.0 * combined_size);
            if drifted && worst.is_none_or(|(d, _, _)| sep_m > d) {
                worst = Some((sep_m, la, lb));
            }
        }
    }
    worst.map(|(sep_m, la, lb)| {
        format!(
            "Coordinate drift detected: '{}' and '{}' are {:.0} m apart. Adjust model offset in Models panel.",
            la, lb, sep_m
        )
    })
}

fn compute_shared_project_origin_m(
    sources: &[ProjectSourceRuntime],
    primary_source_id: &str,
    has_coord_drift: bool,
) -> [f64; 3] {
    if has_coord_drift {
        // Anchor at the primary source when sibling coordinates are drifted far apart so the
        // primary model stays crisp at float32 origin while all sources share one exact frame.
        if let Some(p) = sources
            .iter()
            .find(|s| s.summary.id == primary_source_id)
            .or_else(|| sources.first())
        {
            if let (Some(mn), Some(mx)) = (p.summary.bbox_min_m, p.summary.bbox_max_m) {
                let c = [
                    (mn[0] + mx[0]) * 0.5,
                    (mn[1] + mx[1]) * 0.5,
                    (mn[2] + mx[2]) * 0.5,
                ];
                if c[0].abs().max(c[1].abs()).max(c[2].abs()) > AUTO_REBASE_THRESHOLD_M {
                    return c;
                }
            }
        }
        return [0.0, 0.0, 0.0];
    }

    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for s in sources {
        if let (Some(b0), Some(b1)) = (s.summary.bbox_min_m, s.summary.bbox_max_m) {
            any = true;
            for k in 0..3 {
                mn[k] = mn[k].min(b0[k]);
                mx[k] = mx[k].max(b1[k]);
            }
        }
    }
    if !any {
        return [0.0, 0.0, 0.0];
    }
    let centroid = [
        (mn[0] + mx[0]) * 0.5,
        (mn[1] + mx[1]) * 0.5,
        (mn[2] + mx[2]) * 0.5,
    ];
    let max_abs = centroid[0]
        .abs()
        .max(centroid[1].abs())
        .max(centroid[2].abs());
    if max_abs > AUTO_REBASE_THRESHOLD_M {
        centroid
    } else {
        [0.0, 0.0, 0.0]
    }
}

fn r4(v: f64) -> f64 {
    let rv = (v * 10_000.0).round() / 10_000.0;
    if rv == 0.0 { 0.0 } else { rv }
}

fn build_source_basepoints_json(sources: &[ProjectSourceRuntime]) -> Vec<Value> {
    sources
        .iter()
        .map(|s| {
            let raw_origin_m = s
                .basepoint
                .as_ref()
                .map(|b| b.origin_m)
                .unwrap_or([0.0, 0.0, 0.0]);
            let world_mm = transform_point_mm(
                [
                    raw_origin_m[0] * 1000.0,
                    raw_origin_m[1] * 1000.0,
                    raw_origin_m[2] * 1000.0,
                ],
                s.summary.offset_mm,
                s.summary.rotation_deg,
            );
            let file_label = Path::new(&s.summary.path)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.trim().is_empty())
                .map(String::from)
                .unwrap_or_else(|| s.summary.label.clone());
            let mut obj = Map::new();
            obj.insert("source_id".into(), Value::String(s.summary.id.clone()));
            obj.insert("label".into(), Value::String(file_label));
            obj.insert("short_label".into(), Value::String(s.summary.label.clone()));
            obj.insert(
                "discipline".into(),
                Value::String(s.summary.discipline.clone()),
            );
            obj.insert(
                "position_m".into(),
                json!([
                    r4(world_mm[0] * 0.001),
                    r4(world_mm[1] * 0.001),
                    r4(world_mm[2] * 0.001),
                ]),
            );
            obj.insert(
                "origin_source".into(),
                Value::String(
                    s.basepoint
                        .as_ref()
                        .map(|b| b.source.clone())
                        .unwrap_or_else(|| "origin".to_string()),
                ),
            );
            obj.insert("offset_mm".into(), json!(s.summary.offset_mm));
            obj.insert("rotation_deg".into(), json!(r4(s.summary.rotation_deg)));
            if let Some(ref bp) = s.basepoint {
                if let Some(ref crs) = bp.crs_name {
                    obj.insert("crs_name".into(), Value::String(crs.clone()));
                }
                if let Some(mc) = bp.map_coords_m {
                    obj.insert("map_coords_m".into(), json!(mc));
                }
                if let Some(tn) = bp.true_north_deg {
                    obj.insert("true_north_deg".into(), json!(tn));
                }
            }
            Value::Object(obj)
        })
        .collect()
}

fn build_combined_scene_json(
    project_name: &str,
    sources: &[ProjectSourceRuntime],
    primary_source_id: &str,
    origin_m: [f64; 3],
) -> Value {
    let basepoints = build_source_basepoints_json(sources);
    let source_meta: Vec<Value> = sources
        .iter()
        .map(|s| {
            json!({
                "id": s.summary.id,
                "label": s.summary.label,
                "discipline": s.summary.discipline,
                "kind": s.summary.kind,
                "geom_etag": s.summary.geom_etag,
                "meta_etag": s.summary.meta_etag,
                "has_bpv1": s.bpv1_bytes.is_some(),
                "bbox_m": s.summary.bbox_min_m.zip(s.summary.bbox_max_m).map(|(mn, mx)| json!({ "min": mn, "max": mx })),
            })
        })
        .collect();

    if sources.len() == 1 {
        if let Some(ref sc) = sources[0].scene_json {
            let mut single = sc.clone();
            if let Some(obj) = single.as_object_mut() {
                obj.insert("primary_source_id".into(), Value::String(primary_source_id.to_string()));
                obj.insert("origin_m".into(), json!(origin_m));
                obj.insert("sources".into(), Value::Array(source_meta));
                obj.insert("basepoints".into(), Value::Array(basepoints));
            }
            return single;
        }
    }

    let mut elements: Vec<Value> = Vec::new();
    let mut levels: Vec<(f64, Value)> = Vec::new();
    let mut seen_levels: HashSet<(String, i64)> = HashSet::new();
    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_discipline: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_level: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_source: BTreeMap<String, usize> = BTreeMap::new();
    let mut issues: Vec<Value> = Vec::new();
    let mut diagnostics: Vec<Value> = Vec::new();
    let mut s_min = [f64::INFINITY; 3];
    let mut s_max = [f64::NEG_INFINITY; 3];
    let mut has_geom = false;
    let mut issue_fail = 0usize;
    let mut issue_warn = 0usize;
    let mut ann_fail = 0usize;
    let mut ann_warn = 0usize;

    for src in sources {
        let Some(ref sc) = src.scene_json else { continue };
        if let (Some(b0), Some(b1)) = (src.summary.bbox_min_m, src.summary.bbox_max_m) {
            has_geom = true;
            for k in 0..3 {
                s_min[k] = s_min[k].min(b0[k]);
                s_max[k] = s_max[k].max(b1[k]);
            }
        }
        if let Some(lvls) = sc.get("levels").and_then(Value::as_array) {
            for lv in lvls {
                let name = lv.get("name").and_then(Value::as_str).unwrap_or("Level");
                let elev = lv.get("elevation_m").and_then(Value::as_f64).unwrap_or(0.0);
                let key = (name.to_lowercase(), (elev * 1000.0).round() as i64);
                if seen_levels.insert(key) {
                    levels.push((elev, lv.clone()));
                }
            }
        }
        if let Some(els) = sc.get("elements").and_then(Value::as_array) {
            for el in els {
                let k = el.get("kind").and_then(Value::as_str).unwrap_or("other");
                let d = el.get("discipline").and_then(Value::as_str).unwrap_or("other");
                let lv = el
                    .get("level")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("(none)");
                *by_kind.entry(k.to_string()).or_insert(0) += 1;
                *by_discipline.entry(d.to_string()).or_insert(0) += 1;
                *by_level.entry(lv.to_string()).or_insert(0) += 1;
                *by_source.entry(src.summary.label.clone()).or_insert(0) += 1;
                match el.get("annotation_status").and_then(Value::as_str) {
                    Some("fail") => ann_fail += 1,
                    Some("warn") => ann_warn += 1,
                    _ => {}
                }
                elements.push(el.clone());
            }
        }
        if let Some(iss) = sc.get("issues").and_then(Value::as_array) {
            for it in iss {
                match it.get("status").and_then(Value::as_str) {
                    Some("fail") => issue_fail += 1,
                    Some("warn") => issue_warn += 1,
                    _ => {}
                }
                issues.push(it.clone());
            }
        }
        if let Some(diags) = sc.get("diagnostics").and_then(Value::as_array) {
            diagnostics.extend(diags.iter().cloned());
        }
    }

    if !has_geom {
        s_min = [0.0, 0.0, 0.0];
        s_max = [10.0, 10.0, 3.0];
    }
    levels.sort_by(|a, b| a.0.total_cmp(&b.0));
    let levels_list: Vec<Value> = levels.into_iter().map(|(_, v)| v).collect();

    let bbox_m = json!({
        "min": [r4(s_min[0]), r4(s_min[1]), r4(s_min[2])],
        "max": [r4(s_max[0]), r4(s_max[1]), r4(s_max[2])],
        "center": [
            r4((s_min[0] + s_max[0]) * 0.5),
            r4((s_min[1] + s_max[1]) * 0.5),
            r4((s_min[2] + s_max[2]) * 0.5),
        ],
        "size": [
            r4(s_max[0] - s_min[0]),
            r4(s_max[1] - s_min[1]),
            r4(s_max[2] - s_min[2]),
        ],
    });

    let lossy_summary = scene_enrich::merge_lossy_summaries(
        sources.iter().filter_map(|s| s.scene_json.as_ref()),
    );

    json!({
        "viewer_schema_version": bimmux_geom::scene::VIEWER_SCHEMA_VERSION,
        "title": format!("bimmux — {}", project_name),
        "units_source": "mm",
        "units_scene": "m",
        "default_mode": "kind",
        "has_diff": false,
        "has_annotations": !issues.is_empty() || ann_fail > 0 || ann_warn > 0,
        "clash_status": {
            "checked": false,
            "total": 0,
            "errors": 0,
            "warnings": 0,
            "excluded_joints": 0,
            "elapsed_ms": 0.0,
            "engine": "",
        },
        "clashes": [],
        "bbox_m": bbox_m,
        "origin_m": origin_m,
        "primary_source_id": primary_source_id,
        "sources": source_meta,
        "basepoints": basepoints,
        "levels": levels_list,
        "summary": {
            "total": elements.len(),
            "by_kind": by_kind,
            "by_discipline": by_discipline,
            "by_level": by_level,
            "by_source": by_source,
            "diff": {
                "added": 0,
                "modified_geom": 0,
                "modified_meta": 0,
                "removed": 0,
                "unchanged": elements.len(),
            },
            "issues": {
                "fail": issue_fail,
                "warn": issue_warn,
                "total": issue_fail + issue_warn,
            },
            "annotations_fail": ann_fail,
            "annotations_warn": ann_warn,
        },
        "issues": issues,
        "elements": elements,
        "diagnostics": diagnostics,
        "lossy_summary": lossy_summary,
        "v03": {},
    })
}

const MAX_METRICS_CACHE_ENTRIES: usize = 64;

struct MetricsSourceInput {
    id: String,
    geom_etag: String,
    meta_etag: String,
    ir_doc: Arc<Value>,
    prebuilt_meshes: Option<Arc<bimmux_geom::PrebuiltMeshMap>>,
    cached_facts: Option<CachedSourceFacts>,
}

struct MetricsComputeOutput {
    active_report: Value,
    cached_reports: Vec<(String, Value)>,
    updated_facts: Vec<(String, CachedSourceFacts)>,
    dashboard_path: Option<String>,
    config_layers: Vec<Value>,
    dependencies: Vec<PathBuf>,
    resolved_sig: String,
}

fn dashboard_metrics_sig(dashboard_yaml: &Value) -> String {
    let raw = serde_json::to_vec(dashboard_yaml).unwrap_or_default();
    sha256_hex(&raw)[..16].to_string()
}

fn collect_metrics_inputs(sources: &[ProjectSourceRuntime]) -> Vec<MetricsSourceInput> {
    sources
        .iter()
        .filter_map(|s| {
            s.ir_doc.as_ref().map(|ir| MetricsSourceInput {
                id: s.summary.id.clone(),
                geom_etag: s.summary.geom_etag.clone(),
                meta_etag: s.summary.meta_etag.clone(),
                ir_doc: ir.clone(),
                prebuilt_meshes: s.prebuilt_meshes.clone(),
                cached_facts: s.metrics_facts.clone(),
            })
        })
        .collect()
}

fn sources_sig_for_scope(
    sources: &[(String, String, String)],
    scope: Option<&str>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (id, g, m) in sources {
        if scope.is_none() || scope == Some(id.as_str()) {
            parts.push(format!("{}:{}:{}", id, g, m));
        }
    }
    parts.join("|")
}

fn build_metrics_cache_key_from_sigs(
    scope: Option<&str>,
    sources_sig: &str,
    compare_sig: &str,
    preset: &str,
    story_height_mm: f64,
    dash_sig: &str,
) -> String {
    format!(
        "{}|{}|{}|{}|{:.0}|{}",
        scope.unwrap_or("__all__"),
        sources_sig,
        compare_sig,
        preset,
        story_height_mm.round(),
        dash_sig
    )
}

fn build_metrics_cache_key(
    scope: Option<&str>,
    sources: &[ProjectSourceRuntime],
    compare_sig: &str,
    preset: &str,
    story_height_mm: f64,
    dash_sig: &str,
) -> String {
    let tuples: Vec<(String, String, String)> = sources
        .iter()
        .filter(|s| s.ir_doc.is_some())
        .map(|s| {
            (
                s.summary.id.clone(),
                s.summary.geom_etag.clone(),
                s.summary.meta_etag.clone(),
            )
        })
        .collect();
    let s_sig = sources_sig_for_scope(&tuples, scope);
    build_metrics_cache_key_from_sigs(scope, &s_sig, compare_sig, preset, story_height_mm, dash_sig)
}

fn apply_metrics_compute_output(rt: &mut ProjectTabRuntime, out: &MetricsComputeOutput) {
    for (sid, cf) in &out.updated_facts {
        if let Some(src) = rt.sources.iter_mut().find(|s| &s.summary.id == sid) {
            src.metrics_facts = Some(cf.clone());
        }
    }
    rt.summary.dashboard_path = out.dashboard_path.clone();
    rt.summary.config_layers = out.config_layers.clone();
    rt.config_dependencies = out.dependencies.clone();
    if rt.metrics_cache.len() + out.cached_reports.len() > MAX_METRICS_CACHE_ENTRIES {
        rt.metrics_cache.clear();
    }
    for (k, v) in &out.cached_reports {
        rt.metrics_cache.insert(k.clone(), v.clone());
    }
    let _ = &out.resolved_sig;
}

#[allow(clippy::too_many_arguments)]
fn compute_scoped_metrics_in_process(
    sources: &[MetricsSourceInput],
    active_scope: Option<&str>,
    compare_ir: Option<&Value>,
    compare_sig: &str,
    root_dir: &Path,
    preset: &str,
    story_height_mm: f64,
    dash_sig: &str,
    is_multi: bool,
    prewarm_all_scopes: bool,
) -> Result<MetricsComputeOutput, String> {
    if sources.is_empty() {
        return Err("No loaded model IR for metrics".to_string());
    }

    let (classify_rules, _dash, resolved) =
        bimmux_workspace::metrics::resolve_workspace_dashboard(
            root_dir,
            Some(preset),
            Some(story_height_mm),
        )
        .map_err(|e| e.message.clone())?;
    let effective_story_h = resolved.story_height_mm;
    let effective_dash_sig = format!("{}:{}", dash_sig, resolved.sig);

    let rules_sig = sha256_hex(
        serde_json::to_string(&classify_rules)
            .unwrap_or_default()
            .as_bytes(),
    )[..16]
        .to_string();

    let mut facts_by_id: Vec<(String, Arc<bimmux_workspace::metrics::SourceFacts>)> =
        Vec::with_capacity(sources.len());
    let mut updated_facts: Vec<(String, CachedSourceFacts)> = Vec::new();
    let tuples: Vec<(String, String, String)> = sources
        .iter()
        .map(|s| (s.id.clone(), s.geom_etag.clone(), s.meta_etag.clone()))
        .collect();

    for src in sources {
        let facts_key = format!(
            "{}|{}|{}|{:.0}|{}|{}",
            src.id,
            src.geom_etag,
            src.meta_etag,
            effective_story_h.round(),
            is_multi,
            rules_sig
        );
        if let Some(ref cf) = src.cached_facts {
            if cf.cache_key == facts_key {
                facts_by_id.push((src.id.clone(), cf.facts.clone()));
                continue;
            }
        }
        let prefix = is_multi.then(|| format!("{}::", src.id));
        let facts = Arc::new(bimmux_workspace::metrics::build_source_facts_with_prebuilt(
            &src.ir_doc,
            &classify_rules,
            effective_story_h,
            None,
            is_multi.then_some(src.id.as_str()),
            prefix.as_deref(),
            src.prebuilt_meshes.as_deref(),
        ));
        updated_facts.push((
            src.id.clone(),
            CachedSourceFacts {
                cache_key: facts_key,
                facts: facts.clone(),
            },
        ));
        facts_by_id.push((src.id.clone(), facts));
    }

    let only_set = HashSet::new();
    let prev_report = if !is_multi {
        if let Some(cmp_doc) = compare_ir {
            let cmp_facts = bimmux_workspace::metrics::build_source_facts(
                cmp_doc,
                &classify_rules,
                effective_story_h,
                None,
                None,
                None,
            );
            Some(
                bimmux_workspace::metrics::compute_metrics_report_resolved(
                    &[&cmp_facts],
                    &resolved,
                    &only_set,
                    None,
                    false,
                    true,
                    None,
                    sha256_hex(compare_sig.as_bytes()),
                    None,
                )
                .map_err(|e| e.message.clone())?,
            )
        } else {
            None
        }
    } else {
        None
    };

    let eval_scope = |scope: Option<&str>| -> Result<(String, Value), String> {
        let selected: Vec<&bimmux_workspace::metrics::SourceFacts> = facts_by_id
            .iter()
            .filter(|(id, _)| scope.is_none() || scope == Some(id.as_str()))
            .map(|(_, f)| f.as_ref())
            .collect();
        if selected.is_empty() {
            return Err("No loaded source matches metrics scope".to_string());
        }
        let s_sig = sources_sig_for_scope(&tuples, scope);
        let cache_key = build_metrics_cache_key_from_sigs(
            scope,
            &s_sig,
            compare_sig,
            preset,
            effective_story_h,
            &effective_dash_sig,
        );
        let ir_sha = sha256_hex(s_sig.as_bytes());
        let rep = bimmux_workspace::metrics::compute_metrics_report_resolved(
            &selected,
            &resolved,
            &only_set,
            prev_report.as_ref(),
            false,
            false,
            None,
            ir_sha,
            None,
        )
        .map_err(|e| e.message.clone())?;
        let val = serde_json::to_value(&rep).map_err(|e| e.to_string())?;
        Ok((cache_key, val))
    };

    let mut cached_reports: Vec<(String, Value)> = Vec::new();
    let (active_key, active_report) = eval_scope(active_scope)?;
    cached_reports.push((active_key, active_report.clone()));

    if prewarm_all_scopes && is_multi {
        if active_scope.is_some() {
            if let Ok(entry) = eval_scope(None) {
                cached_reports.push(entry);
            }
        }
        for (sid, _) in &facts_by_id {
            if active_scope != Some(sid.as_str()) {
                if let Ok(entry) = eval_scope(Some(sid.as_str())) {
                    cached_reports.push(entry);
                }
            }
        }
    }

    let config_layers: Vec<Value> = resolved
        .layers
        .iter()
        .filter_map(|l| serde_json::to_value(l).ok())
        .collect();

    Ok(MetricsComputeOutput {
        active_report,
        cached_reports,
        updated_facts,
        dashboard_path: resolved
            .dashboard_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
        config_layers,
        dependencies: resolved.dependencies,
        resolved_sig: resolved.sig,
    })
}

pub(crate) fn build_project_scene_with_meshes(
    rt: &ProjectTabRuntime,
    compare_ir: Option<&Value>,
) -> Result<Value, String> {
    let is_multi = rt.sources.len() > 1;
    let mut temp_sources = rt.sources.clone();
    for src in &mut temp_sources {
        let Some(ref ir) = src.ir_doc else { continue };
        let opts = bimmux_geom::scene::SceneOptions {
            include_meshes: true,
            offset_mm: src.summary.offset_mm,
            rotation_deg: src.summary.rotation_deg,
            key_prefix: is_multi.then(|| src.summary.id.clone()),
            source_id: Some(src.summary.id.clone()),
            source_label: Some(src.summary.label.clone()),
            source_discipline: Some(src.summary.discipline.clone()),
            ..Default::default()
        };
        let cmp = if !is_multi { compare_ir } else { None };
        let prepped = scene_enrich::prepare_ir_for_geometry(ir);
        let mut sc = bimmux_geom::scene::ir_to_viewer_scene_with_prebuilt(
            prepped.as_ref(),
            cmp,
            None,
            src.prebuilt_meshes.as_deref(),
            &opts,
        );
        scene_enrich::enrich_scene_from_ir(
            &mut sc,
            prepped.as_ref(),
            src.prebuilt_meshes.as_deref(),
            &opts,
        );
        src.scene_json = Some(sc);
    }
    Ok(build_combined_scene_json(
        &rt.summary.name,
        &temp_sources,
        &rt.summary.primary_source_id,
        rt.project_origin_m,
    ))
}

// ---------------------------------------------------------------------------
// Internal Subprocess & Workspace Helpers
// ---------------------------------------------------------------------------

#[allow(clippy::type_complexity)]
fn resolve_workspace_entry(
    canon: &Path,
    custom_name: Option<String>,
    preset_override: Option<String>,
    auto_watch: bool,
) -> Result<
    (
        PathBuf,
        Vec<ResolvedSourceSpec>,
        String,
        String,
        String,
        f64,
        Option<String>,
        String,
        bool,
        Value,
        Option<Value>,
        Vec<UntrustedScriptInfo>,
    ),
    String,
> {
    let root_dir = if canon.is_dir() {
        canon.to_path_buf()
    } else {
        let parent = canon.parent().unwrap_or(canon).to_path_buf();
        find_workspace_root(&parent).unwrap_or(parent)
    };

    let proj_yaml_path = root_dir.join(".bimmux").join("project.yaml");
    let dash_yaml_path = root_dir.join(".bimmux").join("dashboard.yaml");
    let has_project_yaml = proj_yaml_path.is_file();

    let proj_cfg: Option<ProjectConfig> = has_project_yaml
        .then(|| load_project_yaml(&proj_yaml_path).ok())
        .flatten();
    let proj_val: Value = fs::read_to_string(&proj_yaml_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let dash_val: Value = fs::read_to_string(&dash_yaml_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or_else(|| {
            json!({
                "schema": "bimmux.dashboard/1",
                "preset": "iso-9836",
                "story_height_mm": 3000.0,
                "metrics": {}
            })
        });

    let mut resolved_sources: Vec<ResolvedSourceSpec> = Vec::new();
    let mut primary_id = String::new();

    if canon.is_dir() {
        if let Some(ref cfg) = proj_cfg {
            let mut source_keys: Vec<String> = Vec::new();
            if !cfg.loaded.is_empty() {
                for k in &cfg.loaded {
                    if cfg.sources.contains_key(k) && !source_keys.contains(k) {
                        source_keys.push(k.clone());
                    }
                }
            } else if let Some(ref act) = cfg.active {
                if cfg.sources.contains_key(act) {
                    source_keys.push(act.clone());
                }
            } else {
                let mut pairs: Vec<(usize, String)> = cfg
                    .sources
                    .iter()
                    .enumerate()
                    .map(|(i, (k, sd))| (sd.order.unwrap_or(i), k.clone()))
                    .collect();
                pairs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                source_keys = pairs.into_iter().map(|(_, k)| k).collect();
            }

            for (idx, key) in source_keys.into_iter().enumerate() {
                if let Some(sd) = cfg.sources.get(&key) {
                    if let Some(ref rel) = sd.file {
                        let p = Path::new(rel);
                        let abs = if p.is_absolute() {
                            p.to_path_buf()
                        } else {
                            root_dir.join(p)
                        };
                        let cleaned = clean_windows_path(&fs::canonicalize(&abs).unwrap_or(abs));
                        if cleaned.is_file() {
                            let kind = sd
                                .format
                                .clone()
                                .unwrap_or_else(|| detect_source_kind(&cleaned));
                            resolved_sources.push(ResolvedSourceSpec {
                                id: key.clone(),
                                label: sd.label.clone().unwrap_or_else(|| clean_stem(&cleaned)),
                                path: cleaned.clone(),
                                discipline: sd
                                    .discipline
                                    .as_deref()
                                    .map(normalize_discipline)
                                    .unwrap_or_else(|| {
                                        infer_discipline_from_path(&cleaned).to_string()
                                    }),
                                sync_role: sd
                                    .sync_role
                                    .as_deref()
                                    .map(normalize_sync_role)
                                    .unwrap_or_else(|| {
                                        default_sync_role_for_kind(&kind).to_string()
                                    }),
                                order: sd.order.unwrap_or(idx),
                                watching: auto_watch,
                                offset_mm: sd.offset_mm,
                                rotation_deg: sd.rotation_deg,
                                run_argv: sd.run.clone(),
                            });
                        }
                    }
                }
            }
            if let Some(ref act) = cfg.active {
                if resolved_sources.iter().any(|s| &s.id == act) {
                    primary_id = act.clone();
                }
            }
        }
        if resolved_sources.is_empty() {
            let src = pick_primary_source_in_dir(&root_dir)?;
            let kind = detect_source_kind(&src);
            let sid = make_unique_source_id(&HashSet::new(), &src, None);
            primary_id = sid.clone();
            resolved_sources.push(ResolvedSourceSpec {
                id: sid,
                label: clean_stem(&src),
                path: src.clone(),
                discipline: infer_discipline_from_path(&src).to_string(),
                sync_role: default_sync_role_for_kind(&kind).to_string(),
                order: 0,
                watching: auto_watch,
                offset_mm: [0.0, 0.0, 0.0],
                rotation_deg: 0.0,
                run_argv: Vec::new(),
            });
        }
    } else {
        let kind = detect_source_kind(canon);
        let matched_def = proj_cfg.as_ref().and_then(|cfg| {
            cfg.sources.iter().find(|(_, sd)| {
                sd.file.as_deref().is_some_and(|f| {
                    let p = Path::new(f);
                    let abs = if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        root_dir.join(p)
                    };
                    let cleaned = clean_windows_path(&fs::canonicalize(&abs).unwrap_or(abs));
                    cleaned.to_string_lossy().eq_ignore_ascii_case(&canon.to_string_lossy())
                })
            })
        });
        let (sid, label, disc, role, off, rot, run_argv) = if let Some((k, sd)) = matched_def {
            (
                k.clone(),
                sd.label.clone().unwrap_or_else(|| clean_stem(canon)),
                sd.discipline
                    .as_deref()
                    .map(normalize_discipline)
                    .unwrap_or_else(|| infer_discipline_from_path(canon).to_string()),
                sd.sync_role
                    .as_deref()
                    .map(normalize_sync_role)
                    .unwrap_or_else(|| default_sync_role_for_kind(&kind).to_string()),
                sd.offset_mm,
                sd.rotation_deg,
                sd.run.clone(),
            )
        } else {
            (
                make_unique_source_id(&HashSet::new(), canon, None),
                clean_stem(canon),
                infer_discipline_from_path(canon).to_string(),
                default_sync_role_for_kind(&kind).to_string(),
                [0.0, 0.0, 0.0],
                0.0,
                Vec::new(),
            )
        };
        primary_id = sid.clone();
        resolved_sources.push(ResolvedSourceSpec {
            id: sid,
            label,
            path: canon.to_path_buf(),
            discipline: disc,
            sync_role: role,
            order: 0,
            watching: auto_watch,
            offset_mm: off,
            rotation_deg: rot,
            run_argv,
        });
    }

    if primary_id.is_empty() {
        primary_id = resolved_sources[0].id.clone();
    }

    let primary_path = &resolved_sources
        .iter()
        .find(|s| s.id == primary_id)
        .unwrap_or(&resolved_sources[0])
        .path;

    let name = custom_name
        .or_else(|| {
            proj_val
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
        })
        .unwrap_or_else(|| {
            let stem = clean_stem(primary_path);
            if !stem.is_empty() {
                stem
            } else {
                root_dir
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Project".to_string())
            }
        });

    let preset = preset_override
        .or_else(|| dash_val.get("preset").and_then(Value::as_str).map(String::from))
        .unwrap_or_else(|| "iso-9836".to_string());
    let story_h = dash_val
        .get("story_height_mm")
        .and_then(Value::as_f64)
        .unwrap_or(3000.0);

    let baseline_path = resolve_baseline_path(&proj_val, &root_dir);
    let controls_schema = resolve_controls_schema(&proj_val, &root_dir);
    let target_mode = resolve_target_mode(&proj_cfg);
    let untrusted = audit_workspace_scripts(&root_dir, &proj_val, &dash_val);

    Ok((
        root_dir,
        resolved_sources,
        primary_id,
        name,
        preset,
        story_h,
        baseline_path,
        target_mode,
        has_project_yaml,
        dash_val,
        controls_schema,
        untrusted,
    ))
}

#[allow(clippy::type_complexity)]
fn resolve_multi_entry(
    canon_paths: &[PathBuf],
    custom_name: Option<String>,
    preset_override: Option<String>,
    auto_watch: bool,
    saved_override: Option<&[SavedSourceEntry]>,
) -> Result<
    (
        PathBuf,
        Vec<ResolvedSourceSpec>,
        String,
        String,
        String,
        f64,
        Option<String>,
        String,
        bool,
        Value,
        Option<Value>,
        Vec<UntrustedScriptInfo>,
    ),
    String,
> {
    let first = &canon_paths[0];
    let parent = if first.is_dir() {
        first.to_path_buf()
    } else {
        first.parent().unwrap_or(first).to_path_buf()
    };
    let root_dir = find_workspace_root(&parent).unwrap_or(parent);
    let proj_yaml_path = root_dir.join(".bimmux").join("project.yaml");
    let dash_yaml_path = root_dir.join(".bimmux").join("dashboard.yaml");
    let has_project_yaml = proj_yaml_path.is_file();

    let proj_cfg: Option<ProjectConfig> = has_project_yaml
        .then(|| load_project_yaml(&proj_yaml_path).ok())
        .flatten();
    let proj_val: Value = fs::read_to_string(&proj_yaml_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let dash_val: Value = fs::read_to_string(&dash_yaml_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or_else(|| {
            json!({
                "schema": "bimmux.dashboard/1",
                "preset": "iso-9836",
                "story_height_mm": 3000.0,
                "metrics": {}
            })
        });

    let mut used_ids = HashSet::new();
    let mut resolved = Vec::new();
    for (idx, p) in canon_paths.iter().enumerate() {
        if !p.is_file() {
            continue;
        }
        let saved = saved_override.and_then(|list| {
            list.iter()
                .find(|s| s.path.eq_ignore_ascii_case(&p.to_string_lossy()))
        });
        let kind = detect_source_kind(p);
        let sid = make_unique_source_id(&used_ids, p, saved.map(|s| s.id.as_str()));
        used_ids.insert(sid.clone());
        resolved.push(ResolvedSourceSpec {
            id: sid,
            label: saved
                .and_then(|s| s.label.clone())
                .unwrap_or_else(|| clean_stem(p)),
            path: p.clone(),
            discipline: saved
                .and_then(|s| s.discipline.as_deref())
                .map(normalize_discipline)
                .unwrap_or_else(|| infer_discipline_from_path(p).to_string()),
            sync_role: saved
                .and_then(|s| s.sync_role.as_deref())
                .map(normalize_sync_role)
                .unwrap_or_else(|| default_sync_role_for_kind(&kind).to_string()),
            order: saved.map(|s| s.order).unwrap_or(idx),
            watching: saved.map(|s| s.watching).unwrap_or(auto_watch),
            offset_mm: saved.map(|s| s.offset_mm).unwrap_or([0.0, 0.0, 0.0]),
            rotation_deg: saved.map(|s| s.rotation_deg).unwrap_or(0.0),
            run_argv: Vec::new(),
        });
    }
    if resolved.is_empty() {
        return Err("No valid model files provided.".to_string());
    }
    resolved.sort_by_key(|s| s.order);
    let primary_id = resolved[0].id.clone();

    let name = custom_name.unwrap_or_else(|| {
        if resolved.len() > 1 {
            root_dir
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{} +{}", resolved[0].label, resolved.len() - 1))
        } else {
            resolved[0].label.clone()
        }
    });
    let preset = preset_override
        .or_else(|| dash_val.get("preset").and_then(Value::as_str).map(String::from))
        .unwrap_or_else(|| "iso-9836".to_string());
    let story_h = dash_val
        .get("story_height_mm")
        .and_then(Value::as_f64)
        .unwrap_or(3000.0);

    let baseline_path = resolve_baseline_path(&proj_val, &root_dir);
    let controls_schema = resolve_controls_schema(&proj_val, &root_dir);
    let target_mode = resolve_target_mode(&proj_cfg);
    let untrusted = audit_workspace_scripts(&root_dir, &proj_val, &dash_val);

    Ok((
        root_dir,
        resolved,
        primary_id,
        name,
        preset,
        story_h,
        baseline_path,
        target_mode,
        has_project_yaml,
        dash_val,
        controls_schema,
        untrusted,
    ))
}

fn resolve_target_mode(proj_cfg: &Option<ProjectConfig>) -> String {
    match proj_cfg.as_ref().and_then(|c| c.target.as_ref()) {
        Some(t) => {
            let m = t.mode.trim();
            if m.is_empty() {
                "read_only".to_string()
            } else {
                m.to_string()
            }
        }
        None => "writable".to_string(),
    }
}

fn resolve_baseline_path(proj_val: &Value, root_dir: &Path) -> Option<String> {
    proj_val
        .get("baseline")
        .and_then(|b| b.get("file").or_else(|| b.get("path")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|rel| {
            let p = Path::new(rel);
            let abs = if p.is_absolute() {
                p.to_path_buf()
            } else {
                root_dir.join(p)
            };
            let cleaned = clean_windows_path(&fs::canonicalize(&abs).unwrap_or(abs));
            cleaned.is_file().then(|| cleaned.to_string_lossy().to_string())
        })
}

fn resolve_controls_schema(proj_val: &Value, root_dir: &Path) -> Option<Value> {
    proj_val
        .get("controls")
        .and_then(|c| c.get("schema"))
        .and_then(Value::as_str)
        .and_then(|rel| fs::read_to_string(root_dir.join(rel)).ok())
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
}

/// Audit both `dashboard.metrics.*.run` AND `project.sources.*.run` for SHA-256 Trust Gate.
fn audit_workspace_scripts(
    root_dir: &Path,
    proj_val: &Value,
    dash_val: &Value,
) -> Vec<UntrustedScriptInfo> {
    let mut untrusted = Vec::new();
    let mut audit_argv = |id: String, run_arr: &[Value]| {
        let argv: Vec<String> = run_arr
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect();
        if !argv.is_empty() {
            let hash = compute_script_trust_hash(root_dir, &argv);
            let trusted = is_script_trusted(root_dir, &argv, &hash);
            untrusted.push(UntrustedScriptInfo {
                id,
                argv,
                sha256: hash,
                trusted,
            });
        }
    };

    if let Some(metrics_obj) = dash_val.get("metrics").and_then(Value::as_object) {
        for (mid, mspec) in metrics_obj {
            if let Some(run_arr) = mspec.get("run").and_then(Value::as_array) {
                audit_argv(format!("metric:{}", mid), run_arr);
            }
        }
    }
    if let Some(sources_obj) = proj_val.get("sources").and_then(Value::as_object) {
        for (sid, sdef) in sources_obj {
            if let Some(run_arr) = sdef.get("run").and_then(Value::as_array) {
                audit_argv(format!("source:{}", sid), run_arr);
            }
        }
    }
    untrusted
}

fn find_workspace_root(start: &Path) -> Option<PathBuf> {
    let data_dir = clean_windows_path(&bimmux_data_dir());
    // Pass 1: align 100% with `bimmux_workspace::config::discover_workspace` — climb until an
    // actual `.bimmux/project.yaml` or `.bimmux/dashboard.yaml` is found (never stop on empty `.bimmux/blobs`).
    let mut cur = clean_windows_path(&fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf()));
    let mut git_fallback: Option<PathBuf> = None;
    loop {
        let bm = cur.join(".bimmux");
        if bm != data_dir && (bm.join("project.yaml").is_file() || bm.join("dashboard.yaml").is_file()) {
            return Some(cur);
        }
        if git_fallback.is_none() && cur.join(".git").exists() {
            git_fallback = Some(cur.clone());
        }
        if !cur.pop() {
            break;
        }
    }
    git_fallback
}

async fn wait_for_file_size_stable(path: &Path) {
    let mut prev_len = fs::metadata(path).map(|m| m.len()).ok();
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let cur_len = fs::metadata(path).map(|m| m.len()).ok();
        if cur_len.is_some() && cur_len == prev_len && cur_len.unwrap_or(0) > 0 {
            return;
        }
        prev_len = cur_len;
    }
}

fn pick_primary_source_in_dir(dir: &Path) -> Result<PathBuf, String> {
    let exts = ["ifc", "bimc", "bimcraft", "ir.json", "skp", "3dm", "json"];
    let entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    for ext in exts {
        if let Some(hit) = entries.iter().find(|p| {
            let s = p.to_string_lossy().to_lowercase();
            s.ends_with(&format!(".{}", ext))
                && !s.ends_with("package.json")
                && !s.ends_with("tsconfig.json")
        }) {
            return Ok(hit.clone());
        }
    }
    Err(format!(
        "No .ifc, .bimc, .ir.json, .skp, or .3dm model file found in '{}'",
        dir.display()
    ))
}

fn detect_source_kind(path: &Path) -> String {
    let low = path.to_string_lossy().to_lowercase();
    if low.ends_with(".ifc") {
        "ifc".to_string()
    } else if low.ends_with(".bimc") || low.ends_with(".bimcraft") {
        "bimcraft".to_string()
    } else if low.ends_with(".skp") {
        "sketchup".to_string()
    } else if low.ends_with(".3dm") {
        "rhino".to_string()
    } else {
        "ir".to_string()
    }
}

fn detect_git_branch(root_dir: &Path) -> Option<String> {
    let head_path = root_dir.join(".git").join("HEAD");
    let raw = fs::read_to_string(head_path).ok()?;
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("ref: refs/heads/") {
        Some(rest.to_string())
    } else if trimmed.len() >= 7 {
        Some(trimmed[..7].to_string())
    } else {
        None
    }
}

struct IngestSourceOutput {
    ir_doc: Value,
    prebuilt_meshes: Option<bimmux_geom::PrebuiltMeshMap>,
    basepoint: Option<bimmux_import::IfcBasepointInfo>,
    skipped: usize,
    fast_geom_etag: Option<String>,
}

pub(crate) fn bimcraft_read_args(source_path: &Path, include_drawings: bool) -> Vec<String> {
    let mut args = vec!["bimcraft".to_string(), "read".to_string()];
    if include_drawings {
        args.push("--drawings".to_string());
    }
    args.push(source_path.to_string_lossy().into_owned());
    args
}

fn stderr_rejects_drawings_flag(stderr: &str) -> bool {
    let low = stderr.to_ascii_lowercase();
    low.contains("--drawings")
        && (low.contains("unexpected") || low.contains("unknown") || low.contains("unrecognized"))
}

fn format_sheet_paper_size(sheet: &Value) -> String {
    if let Some(size) = sheet
        .get("size")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return size.to_string();
    }
    if let (Some(w), Some(h)) = (
        sheet
            .get("width_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0),
        sheet
            .get("height_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0),
    ) {
        return format!("{:.0}x{:.0} mm", w, h);
    }
    String::new()
}

/// Extract an IR v0.4 `DrawingsSummary` (sheets, views by kind, item count, and `DRAWING_*` audit
/// defects) from a single IR document. Returns `None` when the document has no `drawings` object.
pub(crate) fn extract_drawings_summary_from_ir(ir_doc: &Value) -> Option<DrawingsSummary> {
    let drawings = ir_doc.get("drawings").and_then(Value::as_object)?;
    let views = drawings
        .get("views")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let items = drawings
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut viewports_per_sheet: HashMap<String, usize> = HashMap::new();
    for item in items {
        if item.get("kind").and_then(Value::as_str) == Some("viewport") {
            if let Some(sheet_key) = item
                .get("sheet_key")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                *viewports_per_sheet.entry(sheet_key.to_string()).or_insert(0) += 1;
            }
        }
    }

    let mut sheets: Vec<DrawingSheetSummary> = Vec::new();
    let mut views_by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut views_count = 0usize;

    for view in views {
        let kind = view
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("other")
            .trim()
            .to_ascii_lowercase();
        if kind == "sheet" {
            let sync_key = view
                .get("sync_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let number = view
                .get("number")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let name = view
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let paper_size = format_sheet_paper_size(view);
            let viewport_count = viewports_per_sheet.get(&sync_key).copied().unwrap_or(0);
            sheets.push(DrawingSheetSummary {
                sync_key,
                number,
                name,
                paper_size,
                viewport_count,
            });
        } else {
            views_count += 1;
            let key = if kind.is_empty() {
                "other".to_string()
            } else {
                kind
            };
            *views_by_kind.entry(key).or_insert(0) += 1;
        }
    }

    sheets.sort_by(|a, b| {
        a.number
            .cmp(&b.number)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.sync_key.cmp(&b.sync_key))
    });

    let mut defects: Vec<DrawingDefectSummary> = Vec::new();
    let mut defects_errors = 0usize;
    let mut defects_warnings = 0usize;
    for raw in bimmux_audit::audit_drawings(ir_doc) {
        let code = raw
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !code.starts_with("DRAWING_") {
            continue;
        }
        let status = raw
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("warn")
            .to_ascii_lowercase();
        if matches!(status.as_str(), "fail" | "error" | "critical") {
            defects_errors += 1;
        } else {
            defects_warnings += 1;
        }
        defects.push(DrawingDefectSummary {
            sync_key: raw
                .get("sync_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            kind: raw
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            code,
            status,
            message: raw
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            hint: raw
                .get("hint")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            path: raw
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }

    Some(DrawingsSummary {
        sheets_count: sheets.len(),
        views_count,
        items_count: items.len(),
        sheets,
        views_by_kind,
        defects,
        defects_errors,
        defects_warnings,
    })
}

pub(crate) fn extract_project_drawings_summary(
    sources: &[ProjectSourceRuntime],
) -> Option<DrawingsSummary> {
    let mut merged: Option<DrawingsSummary> = None;
    for src in sources {
        let Some(ref ir) = src.ir_doc else { continue };
        let Some(sub) = extract_drawings_summary_from_ir(ir) else {
            continue;
        };
        match &mut merged {
            None => merged = Some(sub),
            Some(acc) => {
                acc.sheets_count += sub.sheets_count;
                acc.views_count += sub.views_count;
                acc.items_count += sub.items_count;
                acc.sheets.extend(sub.sheets);
                for (k, v) in sub.views_by_kind {
                    *acc.views_by_kind.entry(k).or_insert(0) += v;
                }
                acc.defects_errors += sub.defects_errors;
                acc.defects_warnings += sub.defects_warnings;
                acc.defects.extend(sub.defects);
            }
        }
    }
    if let Some(ref mut acc) = merged {
        acc.sheets.sort_by(|a, b| {
            a.number
                .cmp(&b.number)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.sync_key.cmp(&b.sync_key))
        });
    }
    merged
}

fn ingest_source_to_ir(
    bimmux_bin: &Path,
    repo_root: &Path,
    source_path: &Path,
    source_kind: &str,
) -> Result<IngestSourceOutput, String> {
    match source_kind {
        "ifc" => {
            let cache_blobs = bimmux_data_dir().join("cache").join("blobs");
            let opts = bimmux_import::ImportFileOptions::for_cockpit(
                source_path.to_path_buf(),
                cache_blobs,
            );
            let res = bimmux_import::build_ir_from_file(&opts)?;
            let fast_geom_etag = res.file_sha256.map(|h| h[..16.min(h.len())].to_string());
            Ok(IngestSourceOutput {
                ir_doc: res.ir_doc,
                prebuilt_meshes: res.prebuilt_meshes,
                basepoint: res.basepoint,
                skipped: res.ifc_stats.skipped_without_geometry(),
                fast_geom_etag,
            })
        }
        "bimcraft" => {
            let args_v04 = bimcraft_read_args(source_path, true);
            let out = make_cmd(bimmux_bin)
                .args(&args_v04)
                .output()
                .map_err(|e| format!("Failed spawning bimmux bimcraft read: {}", e))?;
            let out = if !out.status.success()
                && stderr_rejects_drawings_flag(&String::from_utf8_lossy(&out.stderr))
            {
                let args_legacy = bimcraft_read_args(source_path, false);
                make_cmd(bimmux_bin)
                    .args(&args_legacy)
                    .output()
                    .map_err(|e| format!("Failed spawning bimmux bimcraft read: {}", e))?
            } else {
                out
            };
            if !out.status.success() {
                return Err(format!(
                    "bimmux bimcraft read failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            let doc = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
            Ok(IngestSourceOutput {
                ir_doc: doc,
                prebuilt_meshes: None,
                basepoint: None,
                skipped: 0,
                fast_geom_etag: None,
            })
        }
        "sketchup" => {
            let script = repo_root
                .join("adapters")
                .join("sketchup")
                .join("bimmux_sketchup.py");
            let out = make_cmd(Path::new("python"))
                .args([
                    "-X",
                    "utf8",
                    script.to_string_lossy().as_ref(),
                    "read",
                    &source_path.to_string_lossy(),
                ])
                .output()
                .map_err(|e| format!("Failed spawning bimmux-sketchup: {}", e))?;
            if !out.status.success() {
                return Err(format!(
                    "bimmux-sketchup read failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            let doc = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
            Ok(IngestSourceOutput {
                ir_doc: doc,
                prebuilt_meshes: None,
                basepoint: None,
                skipped: 0,
                fast_geom_etag: None,
            })
        }
        "rhino" => {
            let script = repo_root
                .join("adapters")
                .join("rhino")
                .join("bimmux_rhino.py");
            let out = make_cmd(Path::new("python"))
                .args([
                    "-X",
                    "utf8",
                    script.to_string_lossy().as_ref(),
                    "read",
                    &source_path.to_string_lossy(),
                ])
                .output()
                .map_err(|e| format!("Failed spawning bimmux-rhino: {}", e))?;
            if !out.status.success() {
                return Err(format!(
                    "bimmux-rhino read failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            let doc = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
            Ok(IngestSourceOutput {
                ir_doc: doc,
                prebuilt_meshes: None,
                basepoint: None,
                skipped: 0,
                fast_geom_etag: None,
            })
        }
        _ => {
            let raw = fs::read_to_string(source_path).map_err(|e| e.to_string())?;
            let doc = serde_json::from_str(&raw).map_err(|e| format!("Invalid IR JSON: {}", e))?;
            Ok(IngestSourceOutput {
                ir_doc: doc,
                prebuilt_meshes: None,
                basepoint: None,
                skipped: 0,
                fast_geom_etag: None,
            })
        }
    }
}

#[cfg(test)]
fn compile_bpv1_in_process(ir_doc: &Value) -> Result<Vec<u8>, String> {
    let opts = bimmux_geom::bpv1::PackOptions {
        y_up: true,
        ..Default::default()
    };
    let (bytes, _stats) =
        bimmux_geom::bpv1::pack_ir_to_bpv1(ir_doc, &opts).map_err(|e| e.to_string())?;
    Ok(bytes)
}

#[allow(dead_code)]
pub(crate) fn build_viewer_scene_json(
    ir_doc: &Value,
    compare_ir: Option<&Value>,
    include_meshes: bool,
) -> Result<Value, String> {
    let opts = bimmux_geom::scene::SceneOptions {
        include_meshes,
        ..Default::default()
    };
    let prepped = scene_enrich::prepare_ir_for_geometry(ir_doc);
    let mut out = bimmux_geom::scene::ir_to_viewer_scene(
        prepped.as_ref(),
        compare_ir,
        None,
        &opts,
    );
    scene_enrich::enrich_scene_from_ir(&mut out, prepped.as_ref(), None, &opts);
    Ok(out)
}

#[allow(dead_code)]
fn _unused_map_marker(_m: &Map<String, Value>) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_bpv1_origin(buf: &[u8]) -> [f64; 3] {
        [
            f64::from_le_bytes(buf[32..40].try_into().unwrap()),
            f64::from_le_bytes(buf[40..48].try_into().unwrap()),
            f64::from_le_bytes(buf[48..56].try_into().unwrap()),
        ]
    }

    #[test]
    fn base_offset_change_invalidates_geom_etag_and_rebuilds_bpv1() {
        let doc1 = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [{
                "kind": "wall",
                "sync_key": "wall/W1",
                "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] },
                "height": 3000.0,
                "base_offset": 0.0
            }]
        });
        let doc2 = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [{
                "kind": "wall",
                "sync_key": "wall/W1",
                "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] },
                "height": 3000.0,
                "base_offset": 500.0
            }]
        });
        assert_ne!(
            bimmux_ir::ir::compute_document_geom_etag(&doc1),
            bimmux_ir::ir::compute_document_geom_etag(&doc2),
            "base_offset edit must invalidate geom_etag"
        );
        let b1 = compile_bpv1_in_process(&doc1).unwrap();
        let b2 = compile_bpv1_in_process(&doc2).unwrap();
        assert_ne!(b1, b2);
    }

    #[test]
    fn clean_windows_path_strips_verbatim_prefixes_only() {
        for (raw, want) in [
            (r"\\?\D:\00_PROJECTS\a.ir.json", r"D:\00_PROJECTS\a.ir.json"),
            (r"\\?\UNC\srv\share\a.ir.json", r"\\srv\share\a.ir.json"),
            (r"D:\plain\a.ir.json", r"D:\plain\a.ir.json"),
            (r"\\srv\share\a.ir.json", r"\\srv\share\a.ir.json"),
            (r"\\?\Volume{0000}\a.ir.json", r"\\?\Volume{0000}\a.ir.json"),
        ] {
            assert_eq!(clean_windows_path(Path::new(raw)), PathBuf::from(want));
        }
    }

    /// `scene_ready` / `scene_revision` must never be announced before `scene_json` is servable,
    /// for the first model AND for one opened next to it. Single-source keys stay un-prefixed.
    #[tokio::test]
    async fn scene_ready_is_announced_only_with_a_servable_scene_for_every_opened_model() {
        let dir = std::env::temp_dir().join(format!("bimmux_scene_ready_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let state = AppState::new("t".to_string(), None);
        let mut rx = state.ws_tx.subscribe();

        for name in ["first", "second"] {
            let file = dir.join(format!("{}.ir.json", name));
            let write_ir = |height: f64| {
                let doc = json!({ "schema_version": "0.2", "units": "mm", "elements": [
                    { "kind": "column", "sync_key": "c", "base_point": [0, 0, 0], "height": height }
                ]});
                fs::write(&file, doc.to_string()).unwrap();
            };
            write_ir(3000.0);
            let opened =
                open_project_tab(state.clone(), file.to_string_lossy().into(), None, None, false)
                    .await
                    .unwrap();
            assert!(!opened.scene_ready);
            assert_eq!(opened.scene_revision, 0);
            assert!(!opened.source_path.contains(r"\\?\"), "{}", opened.source_path);
            assert!(!opened.root_dir.contains(r"\\?\"), "{}", opened.root_dir);

            let ready = loop {
                let ev = tokio::time::timeout(Duration::from_secs(60), rx.recv())
                    .await
                    .expect("no scene_ready project.state event")
                    .unwrap();
                if ev.project_id.as_deref() != Some(opened.id.as_str()) {
                    continue;
                }
                if ev.kind == "project.state" && ev.payload["scene_ready"] == true {
                    break ev.payload;
                }
                assert_ne!(ev.kind, "scene.ready", "scene.ready preceded scene_ready=true");
            };
            assert_eq!(ready["scene_revision"], 1);
            assert_eq!(ready["loading"], false);
            {
                let map = state.projects.read().await;
                let rt = &map[&opened.id];
                let scene = rt.scene_json.as_ref().unwrap();
                // Single-source backwards compatibility: sync_key MUST remain un-prefixed!
                assert_eq!(scene["elements"][0]["sync_key"], "c");
            }

            // Unchanged geometry keeps the scene; changed geometry bumps scene_revision.
            let same = refresh_project(state.clone(), &opened.id, false).await.unwrap();
            assert!(same.scene_ready);
            assert_eq!(same.scene_revision, 1);

            // Parameter-only edit keeps geom_etag & cached BPV1, but rebuilds scene_json and bumps scene_revision.
            let prev_geom = same.geom_etag.clone();
            let prev_meta = same.meta_etag.clone();
            let doc_meta = json!({ "schema_version": "0.2", "units": "mm", "elements": [
                {
                    "kind": "column",
                    "sync_key": "c",
                    "base_point": [0, 0, 0],
                    "height": 3000.0,
                    "parameters": { "Mark": "C-99" }
                }
            ]});
            fs::write(&file, doc_meta.to_string()).unwrap();
            let meta_only = refresh_project(state.clone(), &opened.id, false).await.unwrap();
            assert!(meta_only.scene_ready);
            assert_eq!(meta_only.geom_etag, prev_geom);
            assert_ne!(meta_only.meta_etag, prev_meta);
            assert_eq!(meta_only.scene_revision, 2);
            {
                let map = state.projects.read().await;
                let rt = &map[&opened.id];
                let mark = rt
                    .scene_json
                    .as_ref()
                    .and_then(|s| s["elements"][0]["parameters"]["Mark"].as_str());
                assert_eq!(mark, Some("C-99"));
                assert!(rt.bpv1_bytes.is_some());
            }

            write_ir(4000.0);
            let changed = refresh_project(state.clone(), &opened.id, false).await.unwrap();
            assert!(changed.scene_ready);
            assert_eq!(changed.scene_revision, 3);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn metrics_error_is_recorded_on_summary_when_metrics_compute_fails() {
        let dir = std::env::temp_dir().join(format!("bimmux_metrics_err_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".bimmux")).unwrap();
        let file = dir.join("err_test.ir.json");
        let doc = json!({ "schema_version": "0.2", "units": "mm", "elements": [
            { "kind": "column", "sync_key": "c", "base_point": [0, 0, 0], "height": 3000.0 }
        ]});
        fs::write(&file, doc.to_string()).unwrap();
        // Invalid metric ID ('bad-id' contains '-') triggers deterministic in-process validation error
        fs::write(
            dir.join(".bimmux").join("dashboard.yaml"),
            "schema: bimmux.dashboard/1\npreset: iso-9836\nmetrics:\n  bad-id:\n    agg: count\n",
        )
        .unwrap();

        let state = AppState::new("t".to_string(), None);
        let opened = open_project_tab(state.clone(), file.to_string_lossy().into(), None, None, false)
            .await
            .unwrap();
        let refreshed = refresh_project(state.clone(), &opened.id, false).await.unwrap();
        assert!(
            refreshed
                .metrics_error
                .as_deref()
                .unwrap_or("")
                .contains("invalid characters"),
            "expected metrics_error to be populated, got {:?}",
            refreshed.metrics_error
        );
        assert!(refreshed.scene_ready);

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn opens_ifc_in_process_without_sidecar_bimmux_dir_and_emits_progress() {
        let dir = std::env::temp_dir().join(format!("bimmux_cockpit_ifc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ifc_path = dir.join("model.ifc");
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('model.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'CockpitIfc',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,5000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((2500.,0.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('2O2Fr$t4X7Zf8NOew3FNr2',$,'Wall-1',$,'Ext 200',#21,#36,'W-1',.STANDARD.);
#41=IFCWALL('2O2Fr$t4X7Zf8NOew3FNr3',$,'Wall-NoGeom',$,'Ext 200',#21,$,'W-2',.STANDARD.);
#42=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000042',$,$,$,(#40,#41),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        fs::write(&ifc_path, ifc_step).unwrap();

        let state = AppState::new("t".to_string(), None);
        let mut rx = state.ws_tx.subscribe();
        let opened = open_project_tab(
            state.clone(),
            ifc_path.to_string_lossy().into(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(opened.source_kind, "ifc");

        let mut stages: Vec<String> = Vec::new();
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(60), rx.recv())
                .await
                .expect("timed out waiting for IFC scene_ready")
                .unwrap();
            if ev.project_id.as_deref() != Some(opened.id.as_str()) {
                continue;
            }
            if ev.kind == "project.progress" {
                if let Some(st) = ev.payload["stage"].as_str() {
                    stages.push(st.to_string());
                }
            }
            if ev.kind == "project.state" && ev.payload["scene_ready"] == true {
                break;
            }
        }
        assert!(stages.iter().any(|s| s == "reading"), "stages={:?}", stages);
        assert!(stages.iter().any(|s| s == "geometry"), "stages={:?}", stages);
        assert!(!dir.join(".bimmux").exists(), "Must NEVER create .bimmux/ next to user IFC");

        let map = state.projects.read().await;
        let rt = &map[&opened.id];
        assert!(rt.bpv1_bytes.is_some());
        let scene = rt.scene_json.as_ref().unwrap();
        let wall = scene["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "Wall-1")
            .unwrap();
        assert_eq!(wall["ifc_guid"], "2O2Fr$t4X7Zf8NOew3FNr2");
        assert_eq!(wall["ifc_class"], "IfcWall");
        assert_eq!(wall["level"], "Level 1");
        assert!(
            wall["meshes"].as_array().unwrap().is_empty(),
            "Cockpit scene_json should omit inline meshes when BPV1 is built"
        );

        let log = state.activity.lock().await;
        assert!(
            log.iter().any(|a| a.message.contains("1 without geometry")),
            "expected skipped-geometry count in activity log: {:?}",
            *log
        );

        drop(log);
        drop(map);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn compares_against_project_yaml_baseline_file() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_cockpit_baseline_{}_{}",
            std::process::id(),
            now_ms()
        ));
        let bm = dir.join(".bimmux");
        fs::create_dir_all(&bm).unwrap();

        let base_doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "wall", "sync_key": "wall/W1", "height": 3000.0, "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] } },
                { "kind": "wall", "sync_key": "wall/W2", "height": 3000.0, "curve": { "type": "line", "start": [0, 3000, 0], "end": [4000, 3000, 0] } }
            ]
        });
        let curr_doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "wall", "sync_key": "wall/W1", "height": 4200.0, "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] } },
                { "kind": "wall", "sync_key": "wall/W3", "height": 3000.0, "curve": { "type": "line", "start": [0, 6000, 0], "end": [4000, 6000, 0] } }
            ]
        });
        let base_file = dir.join("baseline.ir.json");
        let curr_file = dir.join("current.ir.json");
        fs::write(&base_file, base_doc.to_string()).unwrap();
        fs::write(&curr_file, curr_doc.to_string()).unwrap();
        fs::write(
            bm.join("project.yaml"),
            "schema: bimmux.project/1\nname: BaselineTest\nactive: main\nsources:\n  main:\n    file: current.ir.json\nbaseline:\n  file: baseline.ir.json\n",
        )
        .unwrap();

        let state = AppState::new("t".to_string(), None);
        let opened = open_project_tab(
            state.clone(),
            dir.to_string_lossy().into(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        assert!(
            opened
                .baseline_path
                .as_deref()
                .is_some_and(|p| p.ends_with("baseline.ir.json")),
            "expected baseline_path, got {:?}",
            opened.baseline_path
        );

        {
            let mut map = state.projects.write().await;
            map.get_mut(&opened.id).unwrap().summary.compare_project_id =
                Some(BASELINE_COMPARE_ID.to_string());
        }
        let refreshed = refresh_project(state.clone(), &opened.id, true)
            .await
            .unwrap();
        assert!(refreshed.scene_ready);
        assert_eq!(
            refreshed.compare_project_id.as_deref(),
            Some(BASELINE_COMPARE_ID)
        );

        let map = state.projects.read().await;
        let rt = &map[&opened.id];
        assert!(rt.baseline_ir_doc.is_some());
        let scene = rt.scene_json.as_ref().unwrap();
        assert_eq!(scene["has_diff"], true);
        assert_eq!(scene["summary"]["diff"]["added"], 1);
        assert_eq!(scene["summary"]["diff"]["modified_geom"], 1);
        assert_eq!(scene["summary"]["diff"]["removed"], 1);

        drop(map);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn federated_multi_source_keeps_separate_ir_shared_origin_partial_failure_and_cross_clash() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_fed_p3_{}_{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();

        // Both AR and KR live in far MSK-77 coordinates (~2,500 km), share the exact same
        // "Level 1" (at different elevations!) and colliding sync_key "el/1".
        let bx = 2_500_000_000.0;
        let by = 1_400_000_000.0;
        let ar_doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                { "kind": "wall", "sync_key": "el/1", "name": "AR Wall", "level": "Level 1", "height": 3000.0, "thickness_mm": 200.0,
                  "curve": { "type": "line", "start": [bx, by, 0.0], "end": [bx + 5000.0, by, 0.0] } },
                // Intra-AR overlapping wall (must be filtered out in cross_model clash mode!)
                { "kind": "wall", "sync_key": "el/intra", "name": "AR Intra Wall", "level": "Level 1", "height": 3000.0, "thickness_mm": 200.0,
                  "curve": { "type": "line", "start": [bx + 500.0, by - 20.0, 0.0], "end": [bx + 2500.0, by - 20.0, 0.0] } }
            ]
        });
        let mep_doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 150.0 },
                // Pipe piercing straight through AR Wall at (bx + 2500, by, 1500)
                { "kind": "pipe", "sync_key": "el/1", "name": "MEP Pipe", "level": "Level 1", "diameter_mm": 150.0,
                  "curve": { "type": "line", "start": [bx + 2500.0, by - 1500.0, 1500.0], "end": [bx + 2500.0, by + 1500.0, 1500.0] } }
            ]
        });

        let ar_file = dir.join("AR_model.ir.json");
        let mep_file = dir.join("MEP_model.ir.json");
        fs::write(&ar_file, ar_doc.to_string()).unwrap();
        fs::write(&mep_file, mep_doc.to_string()).unwrap();

        let state = AppState::new("t".to_string(), None);
        let opened = open_project_tab_multi(
            state.clone(),
            vec![
                ar_file.to_string_lossy().into(),
                mep_file.to_string_lossy().into(),
            ],
            Some("FedTest".into()),
            None,
            false,
        )
        .await
        .unwrap();
        let ready = refresh_project(state.clone(), &opened.id, false).await.unwrap();
        assert_eq!(ready.sources.len(), 2);
        assert!(ready.coord_warning.is_none());

        let (ar_id, mep_id, ar_rev_before) = {
            let map = state.projects.read().await;
            let rt = &map[&opened.id];
            let ar = &rt.sources[0];
            let mep = &rt.sources[1];
            assert_eq!(ar.summary.discipline, "arch");
            assert_eq!(mep.summary.discipline, "mep");

            // 1. Separate un-merged IR docs (colliding "Level 1" elevations & raw sync_keys preserved!)
            assert_eq!(ar.ir_doc.as_ref().unwrap()["elements"][0]["elevation"], 0.0);
            assert_eq!(mep.ir_doc.as_ref().unwrap()["elements"][0]["elevation"], 150.0);
            assert_eq!(ar.ir_doc.as_ref().unwrap()["elements"][1]["sync_key"], "el/1");
            assert_eq!(mep.ir_doc.as_ref().unwrap()["elements"][1]["sync_key"], "el/1");

            // 2. Shared f64 origin_m across both BPV1 buffers!
            let o_ar = read_bpv1_origin(ar.bpv1_bytes.as_ref().unwrap());
            let o_mep = read_bpv1_origin(mep.bpv1_bytes.as_ref().unwrap());
            assert!((o_ar[0] - 2_500_000.0).abs() < 10.0);
            assert_eq!(o_ar, o_mep, "Both sources must share identical project origin_m");

            // 3. Composite keys on combined scene_json
            let els = rt.scene_json.as_ref().unwrap()["elements"].as_array().unwrap();
            let ar_key = format!("{}::el/1", ar.summary.id);
            let mep_key = format!("{}::el/1", mep.summary.id);
            assert!(els.iter().any(|e| e["sync_key"] == ar_key && e["raw_sync_key"] == "el/1"));
            assert!(els.iter().any(|e| e["sync_key"] == mep_key && e["raw_sync_key"] == "el/1"));

            (ar.summary.id.clone(), mep.summary.id.clone(), ar.summary.revision)
        };

        // 4. Cross-model clash detection: finds AR × MEP clash and excludes intra-AR wall overlap!
        let cross_clash = run_project_clash(
            state.clone(),
            &opened.id,
            ClashRunOptions {
                scope: Some("cross_model".into()),
                pair: None,
            },
        )
        .await
        .unwrap();
        let clashes = cross_clash["clashes"].as_array().unwrap();
        assert!(!clashes.is_empty(), "Expected AR × MEP intersection clash");
        for c in clashes {
            let sa = c["element_a"]["source_set"].as_str().unwrap();
            let sb = c["element_b"]["source_set"].as_str().unwrap();
            assert_ne!(sa, sb, "cross_model must exclude intra-file clashes: {:?}", c);
            let ska = c["element_a"]["sync_key"].as_str().unwrap();
            assert!(ska.contains("::"), "multi-source clash keys must be prefixed: {}", ska);
        }

        // All-clashes mode DOES include intra-AR wall overlap too
        let all_clash = run_project_clash(
            state.clone(),
            &opened.id,
            ClashRunOptions {
                scope: Some("all".into()),
                pair: None,
            },
        )
        .await
        .unwrap();
        assert!(
            all_clash["clashes"].as_array().unwrap().len() > clashes.len(),
            "all mode should find intra-file clash in addition to cross-model clash"
        );

        // 5. Single-source reload caching + partial-failure stale isolation:
        // Corrupt MEP file -> refresh ONLY MEP -> MEP becomes stale while retaining last valid BPV1/IR,
        // and AR does NOT re-ingest (revision unchanged)!
        fs::write(&mep_file, "{ invalid json !!!").unwrap();
        let after_fail = refresh_project_source(state.clone(), &opened.id, &mep_id)
            .await
            .unwrap();
        assert!(after_fail.scene_ready);
        {
            let map = state.projects.read().await;
            let rt = &map[&opened.id];
            let ar = rt.sources.iter().find(|s| s.summary.id == ar_id).unwrap();
            let mep = rt.sources.iter().find(|s| s.summary.id == mep_id).unwrap();
            assert_eq!(ar.summary.revision, ar_rev_before, "AR must stay cached when MEP reloads");
            assert!(!ar.summary.stale);
            assert!(mep.summary.stale, "Corrupted MEP source must be marked stale");
            assert!(mep.summary.last_error.is_some());
            assert!(mep.ir_doc.is_some(), "Last valid MEP IR must be preserved");
            assert!(mep.bpv1_bytes.is_some(), "Last valid MEP BPV1 must be preserved");
        }

        // 6. Coordinate drift warning when offsetting MEP by 800 m (800_000 mm)
        let drifted = patch_project_source(
            state.clone(),
            &opened.id,
            &mep_id,
            SourcePatchReq {
                offset_mm: Some([800_000.0, 0.0, 0.0]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let cw = drifted.coord_warning.as_deref().unwrap_or("");
        assert!(
            cw.contains("AR_model") && cw.contains("MEP_model") && (cw.contains("797") || cw.contains("800")),
            "Expected coord_warning mentioning ~800 m drift, got {:?}",
            drifted.coord_warning
        );

        // 7. Removing MEP source from project must NEVER delete MEP file on disk,
        // and returning to single-source restores un-prefixed sync_keys!
        let after_rm = remove_project_source(state.clone(), &opened.id, &mep_id)
            .await
            .unwrap();
        assert_eq!(after_rm.sources.len(), 1);
        assert!(mep_file.is_file(), "DELETE /sources/{mep_id} must NEVER delete files on disk!");
        {
            let map = state.projects.read().await;
            let rt = &map[&opened.id];
            let els = rt.scene_json.as_ref().unwrap()["elements"].as_array().unwrap();
            assert!(
                els.iter().any(|e| e["sync_key"] == "el/1"),
                "Single-source project must keep un-prefixed sync_keys"
            );
            assert!(
                !els.iter().any(|e| e["sync_key"].as_str().unwrap_or("").contains("::")),
                "Single-source project must not prefix sync_keys"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn trust_gate_audits_sources_run_in_project_yaml() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_trust_src_{}_{}",
            std::process::id(),
            now_ms()
        ));
        let bm = dir.join(".bimmux");
        fs::create_dir_all(&bm).unwrap();
        let m_file = dir.join("model.ir.json");
        fs::write(
            &m_file,
            json!({"schema_version":"0.2","units":"mm","elements":[]}).to_string(),
        )
        .unwrap();
        fs::write(
            bm.join("project.yaml"),
            "schema: bimmux.project/1\nname: TrustSrc\nactive: ar\nsources:\n  ar:\n    file: model.ir.json\n    run: [\"python\", \"gen_ar.py\"]\n",
        )
        .unwrap();

        let state = AppState::new("t".to_string(), None);
        let opened = open_project_tab(state.clone(), dir.to_string_lossy().into(), None, None, false)
            .await
            .unwrap();
        assert!(opened.has_untrusted_scripts);
        let map = state.projects.read().await;
        let rt = &map[&opened.id];
        assert!(
            rt.untrusted_scripts.iter().any(|u| u.id == "source:ar" && !u.trusted),
            "Expected source:ar in untrusted_scripts, got {:?}",
            rt.untrusted_scripts
        );
        drop(map);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn metrics_scope_switching_uses_in_process_prewarmed_cache_without_subprocess() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_scope_cache_{}_{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let ar_file = dir.join("AR_slab.ir.json");
        let kr_file = dir.join("KR_slab.ir.json");
        let make_slab_doc = |src_id: &str, size_mm: f64| {
            json!({
                "schema_version": "0.2",
                "units": "mm",
                "source": { "id": src_id },
                "elements": [
                    { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                    {
                        "sync_key": "slab/1",
                        "kind": "floor",
                        "level": "L1",
                        "structural": true,
                        "type_name": "Concrete Slab 200mm",
                        "boundary": [
                            { "start": [0.0, 0.0, 0.0], "end": [size_mm, 0.0, 0.0] },
                            { "start": [size_mm, 0.0, 0.0], "end": [size_mm, 10000.0, 0.0] },
                            { "start": [size_mm, 10000.0, 0.0], "end": [0.0, 10000.0, 0.0] },
                            { "start": [0.0, 10000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                        ]
                    }
                ]
            })
        };
        // AR = 10m x 10m = 100 m2; KR = 20m x 10m = 200 m2
        fs::write(&ar_file, make_slab_doc("ar", 10000.0).to_string()).unwrap();
        fs::write(&kr_file, make_slab_doc("kr", 20000.0).to_string()).unwrap();

        let mut state = Arc::try_unwrap(AppState::new("t".to_string(), None)).ok().unwrap();
        // Prove 100% in-process execution (never spawns external bimmux binary)
        state.bimmux_bin = dir.join("nonexistent_bimmux_binary_xyz.exe");
        let state = Arc::new(state);
        let opened = open_project_tab_multi(
            state.clone(),
            vec![
                ar_file.to_string_lossy().into(),
                kr_file.to_string_lossy().into(),
            ],
            None,
            None,
            false,
        )
        .await
        .unwrap();
        let refreshed = refresh_project(state.clone(), &opened.id, false).await.unwrap();
        assert_eq!(refreshed.sources.len(), 2);
        let ar_id = refreshed.sources[0].id.clone();
        let kr_id = refreshed.sources[1].id.clone();

        let read_gfa = |rt: &ProjectTabRuntime| -> f64 {
            rt.metrics_report
                .as_ref()
                .unwrap()["metrics"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["id"] == "gfa")
                .and_then(|m| m["value"].as_f64())
                .unwrap()
        };

        // Pre-warmed cache must already hold All models + both individual scopes (3 entries)
        {
            let map = state.projects.read().await;
            let rt = &map[&opened.id];
            assert!(
                rt.metrics_cache.len() >= 3,
                "Expected prewarmed metrics_cache (>=3 entries), got {}",
                rt.metrics_cache.len()
            );
            assert!(
                rt.sources.iter().all(|s| s.metrics_facts.is_some()),
                "All sources must have cached SourceFacts"
            );
            assert!((read_gfa(rt) - 300.0).abs() < 0.1, "All models GFA should be 300 m2");
        }

        // Switch to AR -> instant cache hit, GFA = 100 m2
        set_metrics_source_scope(state.clone(), &opened.id, Some(ar_id.clone()))
            .await
            .unwrap();
        {
            let map = state.projects.read().await;
            let rt = &map[&opened.id];
            assert_eq!(rt.summary.metrics_source_id.as_deref(), Some(ar_id.as_str()));
            assert!((read_gfa(rt) - 100.0).abs() < 0.1, "AR GFA should be 100 m2");
        }

        // Switch to KR -> instant cache hit, GFA = 200 m2
        set_metrics_source_scope(state.clone(), &opened.id, Some(kr_id.clone()))
            .await
            .unwrap();
        {
            let map = state.projects.read().await;
            let rt = &map[&opened.id];
            assert_eq!(rt.summary.metrics_source_id.as_deref(), Some(kr_id.as_str()));
            assert!((read_gfa(rt) - 200.0).abs() < 0.1, "KR GFA should be 200 m2");
        }

        // Switch back to All models -> instant cache hit, GFA = 300 m2
        set_metrics_source_scope(state.clone(), &opened.id, None)
            .await
            .unwrap();
        {
            let map = state.projects.read().await;
            let rt = &map[&opened.id];
            assert!(rt.summary.metrics_source_id.is_none());
            assert!((read_gfa(rt) - 300.0).abs() < 0.1, "All models GFA should be 300 m2");
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn scene_json_exposes_transformed_ifc_site_basepoints() {
        let dir = std::env::temp_dir().join(format!("bimmux_basepoints_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ifc_path = dir.join("НН_К01_С01_АР_АГР.ifc");
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('bp.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'BpProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#13=IFCCARTESIANPOINT((10000.,0.,0.));
#14=IFCAXIS2PLACEMENT3D(#13,$,$);
#15=IFCLOCALPLACEMENT($,#14);
#16=IFCSITE('0000000000000000000016',$,'Site',$,$,#15,$,$,.ELEMENT.,$,$,$,$,$);
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#15,$,$,.ELEMENT.,0.);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,4000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((2000.,0.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'Wall-1',$,'Wall',#15,#36,'W-1',.STANDARD.);
#41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000041',$,$,$,(#40),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        fs::write(&ifc_path, ifc_step).unwrap();

        let state = AppState::new("t".to_string(), None);
        let opened = open_project_tab(
            state.clone(),
            ifc_path.to_string_lossy().into(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        refresh_project(state.clone(), &opened.id, false).await.unwrap();

        let sid = opened.primary_source_id.clone();
        // Verify initial IfcSite origin (10, 0, 0) m + filename label
        {
            let map = state.projects.read().await;
            let sc = map[&opened.id].scene_json.as_ref().unwrap();
            let bps = sc["basepoints"].as_array().unwrap();
            assert_eq!(bps.len(), 1);
            assert_eq!(bps[0]["label"], "НН_К01_С01_АР_АГР.ifc");
            assert_eq!(bps[0]["origin_source"], "ifc_site");
            assert!((bps[0]["position_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-3);
        }

        // Apply 90 deg rotation + (5000, 2000, 1000) mm offset -> (10, 0, 0) rotated 90 deg = (0, 10, 0), + (5, 2, 1) = (5, 12, 1) m
        patch_project_source(
            state.clone(),
            &opened.id,
            &sid,
            SourcePatchReq {
                offset_mm: Some([5000.0, 2000.0, 1000.0]),
                rotation_deg: Some(90.0),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        {
            let map = state.projects.read().await;
            let sc = map[&opened.id].scene_json.as_ref().unwrap();
            let pos = sc["basepoints"][0]["position_m"].as_array().unwrap();
            assert!((pos[0].as_f64().unwrap() - 5.0).abs() < 1e-3, "pos={:?}", pos);
            assert!((pos[1].as_f64().unwrap() - 12.0).abs() < 1e-3, "pos={:?}", pos);
            assert!((pos[2].as_f64().unwrap() - 1.0).abs() < 1e-3, "pos={:?}", pos);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn live_dashboard_reload_picks_up_new_dashboard_yaml_with_ifczone_and_not() {
        let dir = std::env::temp_dir().join(format!("bimmux_cockpit_dash_reload_{}", now_ms()));
        let _ = fs::create_dir_all(&dir);
        let ifc_path = dir.join("house_tep.ifc");
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition'),'2;1');
FILE_NAME('house_tep.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'Proj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3,#4));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#4=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#15=IFCLOCALPLACEMENT($,#11);
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Этаж 1',$,$,#15,$,$,.ELEMENT.,0.);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,4000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((2000.,0.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'Wall-1',$,'Wall',#15,#36,'W-1',.STANDARD.);
#41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000041',$,$,$,(#40),#20);
#90=IFCSPACE('1x$yZ9aB8cD7eF6gH5iJ4k',$,'101',$,'Жилое',#15,$,'Квартира 1',.ELEMENT.,.INTERNAL.,$);
#91=IFCSPACE('2x$yZ9aB8cD7eF6gH5iJ4k',$,'102',$,'Техническое',#15,$,'Шахта',.ELEMENT.,.INTERNAL.,$);
#92=IFCRELAGGREGATES('0000000000000000000092',$,$,$,#20,(#90,#91));
#93=IFCQUANTITYAREA('NetFloorArea',$,$,50.0,$);
#94=IFCQUANTITYAREA('GrossFloorArea',$,$,57.5,$);
#95=IFCELEMENTQUANTITY('0000000000000000000095',$,'Qto_SpaceBaseQuantities',$,$,(#93,#94));
#96=IFCRELDEFINESBYPROPERTIES('0000000000000000000096',$,$,$,(#90),#95);
#97=IFCQUANTITYAREA('NetFloorArea',$,$,4.0,$);
#98=IFCELEMENTQUANTITY('0000000000000000000098',$,'Qto_SpaceBaseQuantities',$,$,(#97));
#99=IFCRELDEFINESBYPROPERTIES('0000000000000000000099',$,$,$,(#91),#98);
#100=IFCZONE('0000000000000000000100',$,'СПП в ГНС',$,'СПП',$);
#101=IFCRELASSIGNSTOGROUP('0000000000000000000101',$,$,$,(#90),$,#100);
ENDSEC;
END-ISO-10303-21;
"#;
        fs::write(&ifc_path, ifc_step).unwrap();

        let state = AppState::new("t".to_string(), None);
        // Open with auto_watch=false and NO `.bimmux/` folder present
        let opened = open_project_tab(
            state.clone(),
            ifc_path.to_string_lossy().into(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        refresh_project(state.clone(), &opened.id, false).await.unwrap();
        let geom_etag_before = state.projects.read().await[&opened.id]
            .summary
            .geom_etag
            .clone();

        // Agent creates `.bimmux/dashboard.yaml` AFTER tab is open
        let bm_dir = dir.join(".bimmux");
        fs::create_dir_all(&bm_dir).unwrap();
        let dash_path = bm_dir.join("dashboard.yaml");
        fs::write(
            &dash_path,
            r#"schema: bimmux.dashboard/1
preset: iso-9836
metrics:
  spp_gns:
    label: "СПП в ГНС"
    agg: sum
    of: param:GrossFloorArea
    where:
      kind: room
      params:
        IfcZone: "*СПП*"
    by: storey
    unit: m2
  total_area:
    label: "Общая площадь"
    agg: sum
    of: area_plan
    where:
      kind: room
      not:
        name: "*Шахта*"
    by: storey
    unit: m2
"#,
        )
        .unwrap();

        // 1. Wait for the always-on config watcher (even though auto_watch=false and `.bimmux/` did
        //    not exist when the tab opened!) to automatically detect `.bimmux/dashboard.yaml` and recompute metrics.
        let mut auto_reloaded = false;
        for _ in 0..30 {
            {
                let map = state.projects.read().await;
                if let Some(arr) = map[&opened.id]
                    .metrics_report
                    .as_ref()
                    .and_then(|m| m["metrics"].as_array())
                {
                    if arr.iter().any(|m| m["id"] == "spp_gns") {
                        auto_reloaded = true;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            auto_reloaded,
            "Always-on config watcher must auto-reload newly created .bimmux/dashboard.yaml even when auto_watch=false"
        );

        // 2. Explicit reload API (used by `bimmux cockpit --reload`) must match by path and return exact values
        let reloaded = reload_matching_dashboards(
            state.clone(),
            None,
            Some(&dash_path.to_string_lossy()),
        )
        .await
        .unwrap();
        assert_eq!(reloaded.len(), 1);
        assert!(reloaded[0]["metrics_error"].is_null());

        let metrics_arr = reloaded[0]["metrics"]["metrics"].as_array().unwrap();
        let spp = metrics_arr.iter().find(|m| m["id"] == "spp_gns").unwrap();
        let tot = metrics_arr.iter().find(|m| m["id"] == "total_area").unwrap();
        assert!((spp["value"].as_f64().unwrap() - 57.5).abs() < 1e-3);
        assert!((tot["value"].as_f64().unwrap() - 50.0).abs() < 1e-3);

        let geom_etag_after = state.projects.read().await[&opened.id]
            .summary
            .geom_etag
            .clone();
        assert_eq!(
            geom_etag_before, geom_etag_after,
            "Dashboard reload must recompute metrics in-process without re-ingesting geometry"
        );

        let _ = close_project_tab(state.clone(), &opened.id).await;
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn arc151_parent_dashboard_with_blobs_reload_broken_yaml_and_zero_3d_touch() {
        let root = std::env::temp_dir().join(format!("bimmux_arc151_parent_{}", now_ms()));
        let child = root.join("sub");
        let _ = fs::create_dir_all(child.join(".bimmux").join("blobs"));
        let ir_path = child.join("model.ir.json");
        fs::write(
            &ir_path,
            serde_json::to_string(&json!({
                "schema_version": "0.3",
                "units": "mm",
                "elements": [
                    { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                    { "sync_key": "rm/1", "kind": "room", "name": "Hall", "level": "L1", "area_m2": 42.0 }
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        let state = AppState::new("t".to_string(), None);
        let opened = open_project_tab(
            state.clone(),
            ir_path.to_string_lossy().into(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        refresh_project(state.clone(), &opened.id, false).await.unwrap();
        let (scene_rev_before, geom_etag_before) = {
            let map = state.projects.read().await;
            let s = &map[&opened.id].summary;
            (s.scene_revision, s.geom_etag.clone())
        };

        // Create parent `.bimmux/dashboard.yaml` AFTER tab opened (while child has empty `.bimmux/blobs`)
        let parent_bm = root.join(".bimmux");
        fs::create_dir_all(&parent_bm).unwrap();
        let parent_dash = parent_bm.join("dashboard.yaml");
        fs::write(
            &parent_dash,
            r#"schema: bimmux.dashboard/1
preset: none
metrics:
  hall_area:
    label: "Hall Area"
    agg: sum
    of: area_plan
    where: { kind: room, name: "*Hall*" }
    unit: m2
"#,
        )
        .unwrap();

        // Explicit reload with `<parent>/.bimmux/dashboard.yaml` must match the child tab and pick up `preset: none`
        let reloaded = reload_matching_dashboards(
            state.clone(),
            None,
            Some(&parent_dash.to_string_lossy()),
        )
        .await
        .unwrap();
        assert_eq!(reloaded.len(), 1);
        assert!(reloaded[0]["metrics_error"].is_null(), "err={:?}", reloaded[0]["metrics_error"]);
        assert_eq!(reloaded[0]["preset"], "none");
        let arr = reloaded[0]["metrics"]["metrics"].as_array().unwrap();
        assert_eq!(arr.len(), 1, "preset: none must not pull ISO 9836 metrics: {:?}", arr);
        assert!((arr[0]["value"].as_f64().unwrap() - 42.0).abs() < 1e-3);

        // Broken YAML must surface `metrics_error` while preserving last good `metrics_report`
        fs::write(&parent_dash, "schema: bimmux.dashboard/1\nmetrics: [invalid: yaml:\n").unwrap();
        let broken = reload_project_dashboard_from_disk(state.clone(), &opened.id, true)
            .await
            .unwrap();
        assert!(broken["metrics_error"].is_string());
        assert!(
            broken["metrics"]["metrics"].is_array(),
            "last good metrics must be preserved on broken YAML"
        );

        // UI save via `update_project_dashboard` must NOT bump `scene_revision` or `geom_etag`
        let (scene_rev_pre_save, geom_etag_pre_save) = {
            let map = state.projects.read().await;
            let s = &map[&opened.id].summary;
            (s.scene_revision, s.geom_etag.clone())
        };
        let saved = update_project_dashboard(
            state.clone(),
            &opened.id,
            json!({
                "schema": "bimmux.dashboard/1",
                "preset": "none",
                "metrics": {
                    "hall_area": {
                        "label": "Hall Area",
                        "agg": "sum",
                        "of": "area_plan",
                        "where": { "kind": "room" },
                        "unit": "m2"
                    }
                }
            }),
        )
        .await
        .unwrap();
        let _ = (scene_rev_before, geom_etag_before);
        assert_eq!(saved.scene_revision, scene_rev_pre_save);
        assert_eq!(saved.geom_etag, geom_etag_pre_save);
        assert!(!saved.loading);

        let _ = close_project_tab(state.clone(), &opened.id).await;
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn concurrent_refresh_and_open_initial_load_serialize_without_double_scene_revision() {
        let root = std::env::temp_dir().join(format!(
            "bimmux_refresh_serialize_{}_{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&root).unwrap();
        let ir_path = root.join("model.ir.json");
        fs::write(
            &ir_path,
            serde_json::to_string(&json!({
                "schema_version": "0.3",
                "units": "mm",
                "elements": [
                    { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                    { "sync_key": "rm/1", "kind": "room", "name": "Hall", "level": "L1", "area_m2": 42.0 }
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        let state = AppState::new("t".to_string(), None);
        let opened = open_project_tab(
            state.clone(),
            ir_path.to_string_lossy().into(),
            None,
            None,
            false,
        )
        .await
        .unwrap();

        // Launch several concurrent refreshes right on top of open_project_tab's initial background load.
        let (r1, r2, r3) = tokio::join!(
            refresh_project(state.clone(), &opened.id, false),
            refresh_project(state.clone(), &opened.id, false),
            refresh_project(state.clone(), &opened.id, false),
        );
        let s1 = r1.unwrap();
        let s2 = r2.unwrap();
        let s3 = r3.unwrap();
        assert_eq!(s1.scene_revision, 1);
        assert_eq!(s2.scene_revision, 1);
        assert_eq!(s3.scene_revision, 1);
        assert!(!s1.loading && !s2.loading && !s3.loading);

        // Give the spawned InitialOnly task a moment to run if it had not yet acquired the lock.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let saved = update_project_dashboard(
            state.clone(),
            &opened.id,
            json!({
                "schema": "bimmux.dashboard/1",
                "preset": "none",
                "metrics": {}
            }),
        )
        .await
        .unwrap();
        assert_eq!(saved.scene_revision, 1);
        assert!(!saved.loading);

        let _ = close_project_tab(state.clone(), &opened.id).await;
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bimcraft_read_args_includes_drawings_flag_and_fallback_detection() {
        let path = Path::new("model_sample.bimc");
        assert_eq!(
            bimcraft_read_args(path, true),
            vec!["bimcraft", "read", "--drawings", "model_sample.bimc"]
        );
        assert_eq!(
            bimcraft_read_args(path, false),
            vec!["bimcraft", "read", "model_sample.bimc"]
        );
        assert!(stderr_rejects_drawings_flag(
            "error: unexpected argument '--drawings' found"
        ));
        assert!(stderr_rejects_drawings_flag(
            "error: unknown option --drawings"
        ));
        assert!(!stderr_rejects_drawings_flag(
            "error: failed to open archive model_sample.bimc"
        ));
    }

    #[test]
    fn extract_drawings_summary_counts_sheets_views_items_and_audit_defects() {
        let v03_doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": []
        });
        assert!(extract_drawings_summary_from_ir(&v03_doc).is_none());

        let v04_doc = json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
            ],
            "drawings": {
                "complete": true,
                "views": [
                    {
                        "kind": "floor_plan",
                        "sync_key": "view/plan_l1",
                        "name": "Level 1 Plan",
                        "level": "Level 1",
                        "scale": 50,
                        "crop": [[0.0, 0.0], [10000.0, 8000.0]]
                    },
                    {
                        "kind": "section",
                        "sync_key": "view/sec_a",
                        "name": "Section A-A",
                        "line": { "start": [0.0, 4000.0], "end": [10000.0, 4000.0] },
                        "near": 0.0,
                        "far": 2000.0,
                        "z_range": [0.0, 4000.0],
                        "scale": 50
                    },
                    {
                        "kind": "drafting",
                        "sync_key": "view/draft_1",
                        "name": "Wall Detail",
                        "scale": 10
                    },
                    {
                        "kind": "sheet",
                        "sync_key": "sheet/a102",
                        "number": "A-102",
                        "name": "Details",
                        "width_mm": 594.0,
                        "height_mm": 420.0
                    },
                    {
                        "kind": "sheet",
                        "sync_key": "sheet/a101",
                        "number": "A-101",
                        "name": "Very Long Architectural Floor Plans and Sections Title That Overflows Cell",
                        "size": "A1",
                        "width_mm": 841.0,
                        "height_mm": 594.0
                    }
                ],
                "items": [
                    {
                        "kind": "viewport",
                        "sync_key": "vp/plan_l1",
                        "sheet_key": "sheet/a101",
                        "view_key": "view/plan_l1",
                        "center_mm": [200.0, 300.0],
                        "scale": 50
                    },
                    {
                        "kind": "viewport",
                        "sync_key": "vp/sec_a_offsheet",
                        "sheet_key": "sheet/a101",
                        "view_key": "view/sec_a",
                        "center_mm": [900.0, 300.0],
                        "scale": 50
                    },
                    {
                        "kind": "text_note",
                        "sync_key": "note/1",
                        "view_key": "view/plan_l1",
                        "position": [1000.0, 1000.0],
                        "text": "Sample Note"
                    }
                ]
            }
        });

        let summary =
            extract_drawings_summary_from_ir(&v04_doc).expect("v0.4 drawings summary");
        assert_eq!(summary.sheets_count, 2);
        assert_eq!(summary.views_count, 3);
        assert_eq!(summary.items_count, 3);
        assert_eq!(summary.views_by_kind.get("floor_plan"), Some(&1));
        assert_eq!(summary.views_by_kind.get("section"), Some(&1));
        assert_eq!(summary.views_by_kind.get("drafting"), Some(&1));
        assert_eq!(summary.sheets[0].number, "A-101");
        assert_eq!(summary.sheets[0].paper_size, "A1");
        assert_eq!(summary.sheets[0].viewport_count, 2);
        assert_eq!(summary.sheets[1].number, "A-102");
        assert_eq!(summary.sheets[1].paper_size, "594x420 mm");
        assert_eq!(summary.sheets[1].viewport_count, 0);
        assert!(
            summary
                .defects
                .iter()
                .any(|d| d.code == "DRAWING_SHEET_TITLE_LONG"),
            "expected DRAWING_SHEET_TITLE_LONG, got {:?}",
            summary.defects
        );
        assert!(
            summary
                .defects
                .iter()
                .any(|d| d.code == "DRAWING_VIEWPORT_OUT_OF_SHEET"),
            "expected DRAWING_VIEWPORT_OUT_OF_SHEET, got {:?}",
            summary.defects
        );
        assert!(summary.defects_errors >= 1);
        assert!(summary.defects_warnings >= 1);
    }

    #[tokio::test]
    async fn refresh_project_populates_v04_drawings_summary() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_cockpit_v04_drawings_{}_{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let ir_path = dir.join("sample_v04.ir.json");
        fs::write(
            &ir_path,
            serde_json::to_string(&json!({
                "schema_version": "0.4",
                "units": "mm",
                "elements": [
                    { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
                ],
                "drawings": {
                    "complete": true,
                    "views": [
                        {
                            "kind": "floor_plan",
                            "sync_key": "view/l1",
                            "name": "Level 1",
                            "level": "Level 1",
                            "scale": 100,
                            "crop": [[0.0, 0.0], [5000.0, 5000.0]]
                        },
                        {
                            "kind": "sheet",
                            "sync_key": "sheet/s1",
                            "number": "A-001",
                            "name": "Ground Floor",
                            "size": "A2",
                            "width_mm": 594.0,
                            "height_mm": 420.0
                        }
                    ],
                    "items": [
                        {
                            "kind": "viewport",
                            "sync_key": "vp/l1",
                            "sheet_key": "sheet/s1",
                            "view_key": "view/l1",
                            "center_mm": [200.0, 200.0],
                            "scale": 100
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let state = AppState::new("t".to_string(), None);
        let opened = open_project_tab(
            state.clone(),
            ir_path.to_string_lossy().into(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        let refreshed = refresh_project(state.clone(), &opened.id, false)
            .await
            .unwrap();
        assert_eq!(refreshed.drawings_sheets_count, 1);
        assert_eq!(refreshed.drawings_defects_count, 0);

        let map = state.projects.read().await;
        let drawings = map[&opened.id]
            .drawings_summary
            .as_ref()
            .expect("drawings_summary populated");
        assert_eq!(drawings.sheets_count, 1);
        assert_eq!(drawings.views_count, 1);
        assert_eq!(drawings.items_count, 1);
        assert_eq!(drawings.sheets[0].number, "A-001");
        assert_eq!(drawings.sheets[0].viewport_count, 1);
        drop(map);

        let _ = close_project_tab(state.clone(), &opened.id).await;
        let _ = fs::remove_dir_all(&dir);
    }
}
