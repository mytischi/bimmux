//! Dashboard YAML editing, live config file watcher, disk reload, and user presets.

use super::metrics::{
    apply_metrics_compute_output, collect_metrics_inputs, compute_scoped_metrics_in_process,
    dashboard_metrics_sig,
};
use super::{clean_windows_path, BASELINE_COMPARE_ID};
use crate::state::{
    bimmux_data_dir, now_ms, sha256_hex, AppState, MetricHistorySample, ProjectTabSummary,
    MAX_SPARKLINE_SAMPLES,
};
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

#[cfg(windows)]
use super::CREATE_NO_WINDOW;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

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

pub(super) fn find_effective_config_paths(root_dir: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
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

pub(super) fn disk_config_sig(root_dir: &Path, extra_deps: &[PathBuf]) -> String {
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
