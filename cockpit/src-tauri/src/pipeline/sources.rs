//! Project tab lifecycle, file watchers, and federated source management.

use super::dashboard::{disk_config_sig, start_project_config_watch};
use super::ingest::{
    detect_git_branch, detect_source_kind, resolve_multi_entry, resolve_workspace_entry,
    wait_for_file_size_stable,
};
use super::refresh::{refresh_project_source, refresh_project_with_target};
use super::{
    clean_stem, clean_windows_path, default_sync_role_for_kind, infer_discipline_from_path,
    make_source_runtime, make_unique_source_id, normalize_discipline, normalize_sync_role,
    sync_project_summary_from_sources, watcher_key, RefreshTarget, ResolvedSourceSpec,
    SourcePatchReq,
};
use crate::issues;
use crate::state::{
    now_ms, sha256_hex, AppState, ProjectSourceRuntime, ProjectTabRuntime, ProjectTabSummary,
    SavedSourceEntry, SavedWorkspaceEntry, MAX_SPARKLINE_SAMPLES,
};
use bimmux_workspace::config::{
    default_international_classify_rules, load_project_yaml, ProjectConfig, SourceDef, TargetDef,
    PROJECT_SCHEMA_V1,
};
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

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
