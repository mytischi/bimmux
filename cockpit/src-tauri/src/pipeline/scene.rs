//! Federation coordinate math, dual ETag computation, and viewer scene/BPV1 assembly.

use crate::scene_enrich;
use crate::state::{sha256_hex, ProjectSourceRuntime, ProjectTabRuntime};
use bimmux_geom::bpv1::{has_rigid_transform, transform_point_mm, AUTO_REBASE_THRESHOLD_M};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

pub(super) fn compute_project_etags(sources: &[ProjectSourceRuntime]) -> (String, String) {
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

pub(super) fn extract_scene_geom_bbox_m(scene: &Value) -> Option<([f64; 3], [f64; 3])> {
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

pub(super) fn detect_coord_drift_warning(sources: &[ProjectSourceRuntime]) -> Option<String> {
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

pub(super) fn compute_shared_project_origin_m(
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

pub(super) fn r4(v: f64) -> f64 {
    let rv = (v * 10_000.0).round() / 10_000.0;
    if rv == 0.0 { 0.0 } else { rv }
}

pub(super) fn build_source_basepoints_json(sources: &[ProjectSourceRuntime]) -> Vec<Value> {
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

pub(super) fn build_combined_scene_json(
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

#[cfg(test)]
pub(super) fn compile_bpv1_in_process(ir_doc: &Value) -> Result<Vec<u8>, String> {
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
