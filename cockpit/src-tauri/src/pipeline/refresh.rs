//! Reactive federated refresh pipeline, clash detection, and map checks.

use super::ingest::{
    detect_source_kind, extract_project_drawings_summary, ingest_source_to_ir,
};
use super::metrics::{
    apply_metrics_compute_output, collect_metrics_inputs, compute_scoped_metrics_in_process,
    dashboard_metrics_sig,
};
use super::scene::{
    build_combined_scene_json, compute_project_etags, compute_shared_project_origin_m,
    detect_coord_drift_warning, extract_scene_geom_bbox_m,
};
use super::{
    make_cmd, sync_project_summary_from_sources, ClashRunOptions, RefreshTarget,
    BASELINE_COMPARE_ID,
};
use crate::scene_enrich;
use crate::state::{
    now_ms, sha256_hex, AppState, MetricHistorySample, ProjectTabSummary, MAX_SPARKLINE_SAMPLES,
};
use bimmux_geom::bpv1::has_rigid_transform;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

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
pub(super) async fn refresh_project_with_target(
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
