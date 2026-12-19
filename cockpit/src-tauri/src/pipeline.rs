//! Non-blocking project ingestion, dual ETag caching, metrics/BPV1/clash pipeline, Cross-Tab diff, and notify v8 watcher.

use crate::issues;
use crate::state::{
    compute_script_trust_hash, is_script_trusted, now_ms, sha256_hex, AppState,
    MetricHistorySample, ProjectTabRuntime, ProjectTabSummary, UntrustedScriptInfo,
    MAX_SPARKLINE_SAMPLES,
};
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn make_cmd(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Strip the Windows verbatim prefix that `fs::canonicalize()` adds, so paths shown in the UI and
/// saved to `cockpit_workspaces.json` read `D:\dir` / `\\server\share` instead of `\\?\D:\dir`.
/// Verbatim forms with no plain equivalent (e.g. `\\?\Volume{guid}`) are returned unchanged.
pub fn clean_windows_path(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{}", rest));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        if rest.as_bytes().get(1) == Some(&b':') {
            return PathBuf::from(rest);
        }
    }
    p.to_path_buf()
}

pub async fn open_project_tab(
    state: Arc<AppState>,
    raw_path: String,
    custom_name: Option<String>,
    preset_override: Option<String>,
    auto_watch: bool,
) -> Result<ProjectTabSummary, String> {
    let input_path = PathBuf::from(raw_path.trim());
    if !input_path.exists() {
        return Err(format!("Path does not exist: '{}'", raw_path));
    }
    let canon = clean_windows_path(&fs::canonicalize(&input_path).unwrap_or(input_path));

    let (root_dir, source_path, proj_name, detected_preset, story_height_mm, dashboard_yaml, controls_schema, untrusted) =
        resolve_workspace_entry(&canon, custom_name, preset_override)?;

    let source_kind = detect_source_kind(&source_path);
    let id = format!(
        "p-{}",
        &sha256_hex(source_path.to_string_lossy().to_lowercase().as_bytes())[..10]
    );

    // If already open, just return existing summary & trigger refresh
    {
        let map = state.projects.read().await;
        if let Some(existing) = map.get(&id) {
            return Ok(existing.summary.clone());
        }
    }

    let git_branch = detect_git_branch(&root_dir);
    let issues_open = issues::load_issues(&root_dir)
        .issues
        .iter()
        .filter(|i| i.status != "resolved")
        .count();

    let summary = ProjectTabSummary {
        id: id.clone(),
        name: proj_name,
        root_dir: root_dir.to_string_lossy().to_string(),
        source_path: source_path.to_string_lossy().to_string(),
        source_kind,
        preset: detected_preset,
        story_height_mm,
        watching: auto_watch,
        revision: 0,
        geom_etag: String::new(),
        meta_etag: String::new(),
        loading: true,
        last_error: None,
        git_branch,
        compare_project_id: None,
        target_revit_pid: None,
        target_doc: None,
        has_untrusted_scripts: untrusted.iter().any(|u| !u.trusted),
        elements_count: 0,
        clashes_total: 0,
        clashes_errors: 0,
        issues_open,
        updated_at_ms: now_ms(),
        scene_ready: false,
        scene_revision: 0,
    };

    let rt = ProjectTabRuntime {
        summary: summary.clone(),
        ir_doc: None,
        scene_json: None,
        bpv1_bytes: None,
        metrics_report: None,
        clash_report: None,
        map_check_report: None,
        dashboard_yaml,
        controls_schema,
        history: VecDeque::with_capacity(MAX_SPARKLINE_SAMPLES),
        untrusted_scripts: untrusted,
    };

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

    if auto_watch {
        let _ = set_project_watch(state.clone(), &id, true).await;
    }

    let st_bg = state.clone();
    let id_bg = id.clone();
    tokio::spawn(async move {
        let _ = refresh_project(st_bg, &id_bg, false).await;
    });

    Ok(summary)
}

pub async fn close_project_tab(state: Arc<AppState>, project_id: &str) -> Result<(), String> {
    let _ = set_project_watch(state.clone(), project_id, false).await;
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
        let mut watchers = state.watchers.lock().await;
        watchers.remove(project_id);
        if let Some(rt) = state.projects.write().await.get_mut(project_id) {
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

    let (source_path, root_dir) = {
        let map = state.projects.read().await;
        let rt = map
            .get(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        (
            PathBuf::from(&rt.summary.source_path),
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
                    fname == src_name
                        || fname == "dashboard.yaml"
                        || fname == "project.yaml"
                        || fname == "family-map.yaml"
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
        watchers.insert(project_id.to_string(), watcher);
    }
    if let Some(rt) = state.projects.write().await.get_mut(project_id) {
        rt.summary.watching = true;
        state.emit_ws(
            "project.state",
            Some(project_id),
            serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
        );
    }
    state.save_workspaces_to_disk().await;

    let st_bg = state.clone();
    let pid_bg = project_id.to_string();
    tokio::spawn(async move {
        while rx.recv().await.is_some() {
            // Trailing 140 ms write-quiescence debounce
            tokio::time::sleep(Duration::from_millis(140)).await;
            while rx.try_recv().is_ok() {}
            let _ = refresh_project(st_bg.clone(), &pid_bg, false).await;
        }
    });

    Ok(true)
}

/// Full reactive pipeline for a project tab:
/// Stage 1: Ingest IR -> Dual ETag (`geom_etag`, `meta_etag`)
/// Stage 2a: Rust `bimmux metrics` -> WS `metrics.updated` (fast!)
/// Stage 2b: If `geom_etag` changed -> Rust `pack-scene --yup` + viewer scene JSON
///           -> `scene_ready` + `scene_revision` -> WS `project.state` + `scene.ready`
/// Stage 2c: Optional compare delta against `compare_project_id`
pub async fn refresh_project(
    state: Arc<AppState>,
    project_id: &str,
    force_geometry: bool,
) -> Result<ProjectTabSummary, String> {
    let t0 = std::time::Instant::now();
    let (source_path, root_dir, source_kind, preset, story_height_mm, prev_geom_etag, has_scene, compare_id) = {
        let mut map = state.projects.write().await;
        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;
        rt.summary.loading = true;
        rt.summary.last_error = None;
        state.emit_ws(
            "project.state",
            Some(project_id),
            serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
        );
        (
            PathBuf::from(&rt.summary.source_path),
            PathBuf::from(&rt.summary.root_dir),
            rt.summary.source_kind.clone(),
            rt.summary.preset.clone(),
            rt.summary.story_height_mm,
            rt.summary.geom_etag.clone(),
            rt.scene_json.is_some(),
            rt.summary.compare_project_id.clone(),
        )
    };

    let bimmux_bin = state.bimmux_bin.clone();
    let repo_root = state.repo_root.clone();

    // Stage 1: Ingest IR JSON
    let ir_res = {
        let bin = bimmux_bin.clone();
        let src = source_path.clone();
        let sk = source_kind.clone();
        let rr = repo_root.clone();
        tokio::task::spawn_blocking(move || ingest_source_to_ir(&bin, &rr, &src, &sk))
            .await
            .map_err(|e| e.to_string())?
    };

    let ir_doc = match ir_res {
        Ok(doc) => doc,
        Err(err) => {
            let mut map = state.projects.write().await;
            if let Some(rt) = map.get_mut(project_id) {
                rt.summary.loading = false;
                rt.summary.last_error = Some(err.clone());
                rt.summary.updated_at_ms = now_ms();
                state.emit_ws(
                    "project.state",
                    Some(project_id),
                    serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
                );
            }
            state
                .push_activity("error", Some(project_id), format!("Ingest failed: {}", err))
                .await;
            return Err(err);
        }
    };

    let elements_count = ir_doc
        .get("elements")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let geom_etag = compute_geom_etag(&ir_doc);
    let meta_etag = sha256_hex(&serde_json::to_vec(&ir_doc).unwrap_or_default())[..16].to_string();
    // `geom_etag` is stored before Stage 2b finishes, so a missing scene must still trigger a build.
    let geom_changed = force_geometry || !has_scene || geom_etag != prev_geom_etag;

    // Fetch optional baseline IR from compared tab for delta calculation
    let compare_ir: Option<Value> = if let Some(ref cid) = compare_id {
        state
            .projects
            .read()
            .await
            .get(cid)
            .and_then(|c| c.ir_doc.clone())
    } else {
        None
    };

    // Stage 2a: Run `bimmux metrics` (fast, <20 ms)
    let metrics_res = {
        let bin = bimmux_bin.clone();
        let ir_c = ir_doc.clone();
        let cmp_c = compare_ir.clone();
        let root_c = root_dir.clone();
        let preset_c = preset.clone();
        tokio::task::spawn_blocking(move || {
            run_bimmux_metrics(&bin, &ir_c, cmp_c.as_ref(), &root_c, &preset_c, story_height_mm)
        })
        .await
        .map_err(|e| e.to_string())?
    };

    let metrics_val = metrics_res.ok();
    let t_metrics_ms = t0.elapsed().as_millis();

    // Update sparkline history & push metrics immediately (`t1`)
    {
        let mut map = state.projects.write().await;
        if let Some(rt) = map.get_mut(project_id) {
            rt.summary.revision += 1;
            rt.summary.elements_count = elements_count;
            rt.summary.geom_etag = geom_etag.clone();
            rt.summary.meta_etag = meta_etag.clone();
            rt.ir_doc = Some(ir_doc.clone());
            if let Some(ref mv) = metrics_val {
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

    // Stage 2b: Compile BPV1 binary scene + viewer scene JSON (skip if geom_etag unchanged!)
    if geom_changed {
        let bin1 = bimmux_bin.clone();
        let ir1 = ir_doc.clone();
        let bpv_task = tokio::task::spawn_blocking(move || run_bimmux_pack_scene(&bin1, &ir1));

        let rr2 = repo_root.clone();
        let ir2 = ir_doc.clone();
        let cmp2 = compare_ir.clone();
        let scene_task =
            tokio::task::spawn_blocking(move || build_viewer_scene_json(&rr2, &ir2, cmp2.as_ref()));

        let (bpv_res, scene_res) = tokio::join!(bpv_task, scene_task);
        let bpv_bytes = bpv_res.ok().and_then(Result::ok);
        let scene_res = scene_res.map_err(|e| e.to_string()).and_then(|r| r);

        let mut map = state.projects.write().await;
        if let Some(rt) = map.get_mut(project_id) {
            if let Some(b) = bpv_bytes {
                rt.bpv1_bytes = Some(b);
            }
            let scene_stored = match scene_res {
                Ok(s) => {
                    rt.scene_json = Some(s);
                    rt.summary.scene_ready = true;
                    rt.summary.scene_revision += 1;
                    true
                }
                Err(e) => {
                    rt.summary.last_error = Some(format!("Scene build failed: {}", e));
                    false
                }
            };
            rt.summary.loading = false;
            rt.summary.updated_at_ms = now_ms();
            state.emit_ws(
                "project.state",
                Some(project_id),
                serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
            );
            if scene_stored {
                state.emit_ws(
                    "scene.ready",
                    Some(project_id),
                    json!({
                        "revision": rt.summary.revision,
                        "scene_revision": rt.summary.scene_revision,
                        "geom_etag": rt.summary.geom_etag,
                        "meta_etag": rt.summary.meta_etag,
                        "has_bpv1": rt.bpv1_bytes.is_some(),
                    }),
                );
            }
        }
    } else {
        let mut map = state.projects.write().await;
        if let Some(rt) = map.get_mut(project_id) {
            // Geometry unchanged: the cached scene stays valid, so no `scene_revision` bump.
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
    state
        .push_activity(
            "ok",
            Some(project_id),
            format!(
                "Loaded {} els, metrics {}ms, total {}ms{}",
                elements_count,
                t_metrics_ms,
                total_ms,
                if geom_changed { ", BPV1 ready" } else { ", geom cached" }
            ),
        )
        .await;

    let map = state.projects.read().await;
    map.get(project_id)
        .map(|rt| rt.summary.clone())
        .ok_or_else(|| "Project removed during refresh".to_string())
}

pub async fn run_project_clash(state: Arc<AppState>, project_id: &str) -> Result<Value, String> {
    let ir_doc = {
        let map = state.projects.read().await;
        map.get(project_id)
            .and_then(|rt| rt.ir_doc.clone())
            .ok_or_else(|| "Project IR not loaded yet".to_string())?
    };
    let bin = state.bimmux_bin.clone();
    let res = tokio::task::spawn_blocking(move || {
        let mut child = make_cmd(&bin)
            .args(["clash", "-", "--json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed spawning bimmux clash: {}", e))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&serde_json::to_vec(&ir_doc).unwrap_or_default());
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str::<Value>(&text)
            .map_err(|e| format!("bimmux clash JSON error: {} ({})", e, String::from_utf8_lossy(&out.stderr)))
    })
    .await
    .map_err(|e| e.to_string())??;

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
                    e1 + e2 + e3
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
    let root_dir = {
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
        rt.dashboard_yaml = new_dashboard.clone();
        PathBuf::from(&rt.summary.root_dir)
    };

    // Persist ONLY `.bimmux/dashboard.yaml` (never touches hand-written `project.yaml`)
    let dash_path = root_dir.join(".bimmux").join("dashboard.yaml");
    if let Some(parent) = dash_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let yaml_str = serde_yaml_ng::to_string(&new_dashboard).map_err(|e| e.to_string())?;
    fs::write(
        &dash_path,
        format!("# bimmux Cockpit dashboard (managed by UI or text)\n{}", yaml_str),
    )
    .map_err(|e| e.to_string())?;

    refresh_project(state, project_id, false).await
}

// ---------------------------------------------------------------------------
// Internal Subprocess & Workspace Helpers
// ---------------------------------------------------------------------------

#[allow(clippy::type_complexity)]
fn resolve_workspace_entry(
    canon: &Path,
    custom_name: Option<String>,
    preset_override: Option<String>,
) -> Result<
    (
        PathBuf,
        PathBuf,
        String,
        String,
        f64,
        Value,
        Option<Value>,
        Vec<UntrustedScriptInfo>,
    ),
    String,
> {
    let (root_dir, mut source_path) = if canon.is_dir() {
        let root = canon.to_path_buf();
        let src = pick_primary_source_in_dir(&root)?;
        (root, src)
    } else {
        let parent = canon.parent().unwrap_or(canon).to_path_buf();
        (find_workspace_root(&parent).unwrap_or(parent), canon.to_path_buf())
    };

    let proj_yaml_path = root_dir.join(".bimmux").join("project.yaml");
    let dash_yaml_path = root_dir.join(".bimmux").join("dashboard.yaml");

    let proj_val: Value = fs::read_to_string(&proj_yaml_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let dash_val: Value = fs::read_to_string(&dash_yaml_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or_else(|| json!({ "schema": "bimmux.dashboard/1", "preset": "iso-9836", "story_height_mm": 3000.0, "metrics": {} }));

    if canon.is_dir() {
        if let Some(active) = proj_val.get("active").and_then(Value::as_str) {
            if let Some(f) = proj_val
                .get("sources")
                .and_then(|s| s.get(active))
                .and_then(|sd| sd.get("file"))
                .and_then(Value::as_str)
            {
                let cand = root_dir.join(f);
                if cand.is_file() {
                    source_path = cand;
                }
            }
        }
    }

    let name = custom_name
        .or_else(|| {
            proj_val
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
        })
        .unwrap_or_else(|| {
            let raw = source_path
                .file_stem()
                .or_else(|| root_dir.file_name())
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Project".to_string());
            raw.strip_suffix(".ir")
                .or_else(|| raw.strip_suffix(".IR"))
                .unwrap_or(&raw)
                .to_string()
        });

    let preset = preset_override
        .or_else(|| dash_val.get("preset").and_then(Value::as_str).map(String::from))
        .unwrap_or_else(|| "iso-9836".to_string());
    let story_h = dash_val
        .get("story_height_mm")
        .and_then(Value::as_f64)
        .unwrap_or(3000.0);

    // Optional migrated `params.schema.json` controls (replaces bimmux-ui sliders)
    let controls_schema = proj_val
        .get("controls")
        .and_then(|c| c.get("schema"))
        .and_then(Value::as_str)
        .and_then(|rel| fs::read_to_string(root_dir.join(rel)).ok())
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());

    // Audit external scripts for SHA-256 Trust Gate
    let mut untrusted = Vec::new();
    if let Some(metrics_obj) = dash_val.get("metrics").and_then(Value::as_object) {
        for (mid, mspec) in metrics_obj {
            if let Some(run_arr) = mspec.get("run").and_then(Value::as_array) {
                let argv: Vec<String> = run_arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect();
                if !argv.is_empty() {
                    let hash = compute_script_trust_hash(&root_dir, &argv);
                    let trusted = is_script_trusted(&root_dir, &argv, &hash);
                    untrusted.push(UntrustedScriptInfo {
                        id: format!("metric:{}", mid),
                        argv,
                        sha256: hash,
                        trusted,
                    });
                }
            }
        }
    }

    Ok((
        root_dir,
        source_path,
        name,
        preset,
        story_h,
        dash_val,
        controls_schema,
        untrusted,
    ))
}

fn find_workspace_root(start: &Path) -> Option<PathBuf> {
    let mut cur = start.to_path_buf();
    loop {
        if cur.join(".bimmux").is_dir() || cur.join(".git").exists() {
            return Some(cur);
        }
        if !cur.pop() {
            return None;
        }
    }
}

fn pick_primary_source_in_dir(dir: &Path) -> Result<PathBuf, String> {
    let exts = ["bimc", "bimcraft", "ir.json", "skp", "3dm", "json"];
    let entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    for ext in exts {
        if let Some(hit) = entries.iter().find(|p| {
            let s = p.to_string_lossy().to_lowercase();
            s.ends_with(&format!(".{}", ext)) && !s.ends_with("package.json") && !s.ends_with("tsconfig.json")
        }) {
            return Ok(hit.clone());
        }
    }
    Err(format!(
        "No .bimc, .ir.json, .skp, or .3dm model file found in '{}'",
        dir.display()
    ))
}

fn detect_source_kind(path: &Path) -> String {
    let low = path.to_string_lossy().to_lowercase();
    if low.ends_with(".bimc") || low.ends_with(".bimcraft") {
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

fn ingest_source_to_ir(
    bimmux_bin: &Path,
    repo_root: &Path,
    source_path: &Path,
    source_kind: &str,
) -> Result<Value, String> {
    match source_kind {
        "bimcraft" => {
            let out = make_cmd(bimmux_bin)
                .args(["bimcraft", "read", &source_path.to_string_lossy()])
                .output()
                .map_err(|e| format!("Failed spawning bimmux bimcraft read: {}", e))?;
            if !out.status.success() {
                return Err(format!(
                    "bimmux bimcraft read failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
        }
        "sketchup" => {
            let script = repo_root
                .join("adapters")
                .join("sketchup")
                .join("bimmux_sketchup.py");
            let out = make_cmd(Path::new("python"))
                .args(["-X", "utf8", script.to_string_lossy().as_ref(), "read", &source_path.to_string_lossy()])
                .output()
                .map_err(|e| format!("Failed spawning bimmux-sketchup: {}", e))?;
            if !out.status.success() {
                return Err(format!(
                    "bimmux-sketchup read failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
        }
        "rhino" => {
            let script = repo_root
                .join("adapters")
                .join("rhino")
                .join("bimmux_rhino.py");
            let out = make_cmd(Path::new("python"))
                .args(["-X", "utf8", script.to_string_lossy().as_ref(), "read", &source_path.to_string_lossy()])
                .output()
                .map_err(|e| format!("Failed spawning bimmux-rhino: {}", e))?;
            if !out.status.success() {
                return Err(format!(
                    "bimmux-rhino read failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
        }
        _ => {
            let raw = fs::read_to_string(source_path).map_err(|e| e.to_string())?;
            serde_json::from_str(&raw).map_err(|e| format!("Invalid IR JSON: {}", e))
        }
    }
}

fn run_bimmux_metrics(
    bimmux_bin: &Path,
    ir_doc: &Value,
    compare_ir: Option<&Value>,
    root_dir: &Path,
    preset: &str,
    story_height_mm: f64,
) -> Result<Value, String> {
    let mut tmp_prev: Option<PathBuf> = None;
    let mut args = vec![
        "metrics".to_string(),
        "-".to_string(),
        "--json".to_string(),
        "--project".to_string(),
        root_dir.to_string_lossy().to_string(),
        "--preset".to_string(),
        preset.to_string(),
        "--story-height-mm".to_string(),
        format!("{:.0}", story_height_mm),
    ];

    if let Some(prev_doc) = compare_ir {
        let p = std::env::temp_dir().join(format!("bimmux_prev_{}.ir.json", now_ms()));
        if fs::write(&p, serde_json::to_vec(prev_doc).unwrap_or_default()).is_ok() {
            args.push("--prev".to_string());
            args.push(p.to_string_lossy().to_string());
            tmp_prev = Some(p);
        }
    }

    let mut child = make_cmd(bimmux_bin)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed spawning bimmux metrics: {}", e))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&serde_json::to_vec(ir_doc).unwrap_or_default());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if let Some(p) = tmp_prev {
        let _ = fs::remove_file(p);
    }
    if out.stdout.is_empty() {
        return Err(format!(
            "bimmux metrics failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
}

fn run_bimmux_pack_scene(bimmux_bin: &Path, ir_doc: &Value) -> Result<Vec<u8>, String> {
    let mut child = make_cmd(bimmux_bin)
        .args(["pack-scene", "-", "-o", "-", "--y-up"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed spawning bimmux pack-scene: {}", e))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&serde_json::to_vec(ir_doc).unwrap_or_default());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() || out.stdout.len() < 32 {
        return Err(format!(
            "pack-scene failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

fn build_viewer_scene_json(
    repo_root: &Path,
    ir_doc: &Value,
    compare_ir: Option<&Value>,
) -> Result<Value, String> {
    let ui_dir = repo_root.join("ui");
    if ui_dir.join("viewer_engine.py").is_file() {
        let mut tmp_cmp: Option<PathBuf> = None;
        let cmp_arg = if let Some(cdoc) = compare_ir {
            let p = std::env::temp_dir().join(format!("bimmux_cmp_{}.ir.json", now_ms()));
            if fs::write(&p, serde_json::to_vec(cdoc).unwrap_or_default()).is_ok() {
                tmp_cmp = Some(p.clone());
                p.to_string_lossy().to_string()
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        let py_code = r#"
import json, sys
sys.path.insert(0, sys.argv[1])
import viewer_engine
doc = json.loads(sys.stdin.read())
cmp_doc = json.load(open(sys.argv[2], encoding="utf-8")) if len(sys.argv) > 2 and sys.argv[2] else None
scene = viewer_engine.ir_to_viewer_scene(doc, compare_doc=cmp_doc)
sys.stdout.write(json.dumps(scene, ensure_ascii=False))
"#;
        let mut child = make_cmd(Path::new("python"))
            .args(["-X", "utf8", "-c", py_code, &ui_dir.to_string_lossy(), &cmp_arg])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("python viewer_engine spawn failed: {}", e))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&serde_json::to_vec(ir_doc).unwrap_or_default());
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if let Some(p) = tmp_cmp {
            let _ = fs::remove_file(p);
        }
        if out.status.success() && !out.stdout.is_empty() {
            if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
                return Ok(v);
            }
        }
    }

    // Minimal zero-Python fallback scene envelope (WebGPU BPV1 renders geometry directly from pack-scene)
    let els = ir_doc
        .get("elements")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut by_level: HashMap<String, usize> = HashMap::new();
    let wrapped: Vec<Value> = els
        .into_iter()
        .map(|el| {
            let lv = el
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("(none)")
                .to_string();
            *by_level.entry(lv.clone()).or_insert(0) += 1;
            json!({
                "sync_key": el.get("sync_key").and_then(Value::as_str).unwrap_or(""),
                "kind": el.get("kind").and_then(Value::as_str).unwrap_or("other"),
                "name": el.get("name").and_then(Value::as_str).unwrap_or(""),
                "type_name": el.get("type_name").and_then(Value::as_str).unwrap_or(""),
                "level": lv,
                "discipline": "arch",
                "color_rgb": [180, 186, 196],
                "opacity": 1.0,
                "meshes": [],
                "lines": [],
            })
        })
        .collect();
    Ok(json!({
        "viewer_schema_version": "0.1",
        "units_scene": "m",
        "default_mode": "kind",
        "title": ir_doc.get("source").and_then(|s| s.get("id")).and_then(Value::as_str).unwrap_or("bimmux"),
        "elements": wrapped,
        "bbox_m": { "min": [0,0,0], "max": [10,10,3], "center": [5,5,1.5], "size": [10,10,3] },
        "summary": { "total": by_level.values().sum::<usize>(), "by_level": by_level, "issues": { "total": 0 } },
        "clash_status": { "checked": false, "total": 0, "errors": 0, "warnings": 0 },
    }))
}

fn compute_geom_etag(ir_doc: &Value) -> String {
    // Hash geometry-defining keys while ignoring volatile timestamps / annotations / clash payloads
    let mut buf = Vec::new();
    if let Some(u) = ir_doc.get("units") {
        let _ = serde_json::to_writer(&mut buf, u);
    }
    if let Some(st) = ir_doc.get("system_types") {
        let _ = serde_json::to_writer(&mut buf, st);
    }
    if let Some(fd) = ir_doc.get("family_definitions") {
        let _ = serde_json::to_writer(&mut buf, fd);
    }
    if let Some(els) = ir_doc.get("elements").and_then(Value::as_array) {
        for el in els {
            for k in [
                "sync_key",
                "kind",
                "level",
                "top_level",
                "elevation",
                "height",
                "offset",
                "thickness_mm",
                "base_point",
                "width_mm",
                "height_mm",
                "depth_mm",
                "diameter_mm",
                "insulation_mm",
                "curve",
                "boundary",
                "openings",
                "location",
                "rotation_deg",
                "mesh",
                "adaptive_points",
                "host_sync_key",
                "host_face",
                "family_ref",
                "type_name",
            ] {
                if let Some(v) = el.get(k) {
                    buf.extend_from_slice(k.as_bytes());
                    let _ = serde_json::to_writer(&mut buf, v);
                }
            }
        }
    }
    sha256_hex(&buf)[..16].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    /// for the first model AND for one opened next to it.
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
            assert!(state.projects.read().await[&opened.id].scene_json.is_some());

            // Unchanged geometry keeps the scene; changed geometry bumps scene_revision.
            let same = refresh_project(state.clone(), &opened.id, false).await.unwrap();
            assert!(same.scene_ready);
            assert_eq!(same.scene_revision, 1);
            write_ir(4000.0);
            let changed = refresh_project(state.clone(), &opened.id, false).await.unwrap();
            assert!(changed.scene_ready);
            assert_eq!(changed.scene_revision, 2);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
