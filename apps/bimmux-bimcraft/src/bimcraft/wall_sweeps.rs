use super::helpers::{deterministic_guid, WallInfo};
use super::wall_profile::{clean_profile_coord, polygon_signed_area_2d, Arc2d};
use crate::json_mut::object_mut;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const MIN_SEG_LEN_MM: f64 = 0.5;

pub(super) fn is_bimc_wall_sweep_category(cat: &str) -> bool {
    matches!(
        cat.trim().to_ascii_lowercase().as_str(),
        "wall_sweep" | "wallsweep" | "wall_reveal" | "wallreveal"
    )
}

fn pt2_from_val(v: Option<&Value>) -> Option<[f64; 2]> {
    let arr = v?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64().filter(|n| n.is_finite())?;
    let y = arr[1].as_f64().filter(|n| n.is_finite())?;
    Some([clean_profile_coord(x), clean_profile_coord(y)])
}

fn round3(v: f64) -> f64 {
    let r = (v * 1000.0).round() / 1000.0;
    if r.abs() < 1e-9 { 0.0 } else { r }
}

fn resolve_sweep_type_def<'a>(
    root: &'a Map<String, Value>,
    raw_ref: &str,
    guid_to_name: &HashMap<String, String>,
) -> (Option<String>, Option<&'a Value>) {
    let trimmed = raw_ref.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    let resolved_name = guid_to_name
        .get(trimmed)
        .cloned()
        .unwrap_or_else(|| trimmed.to_string());

    if let Some(types_obj) = root.get("types").and_then(Value::as_object) {
        for bucket in [
            "wall_sweep",
            "wallsweep",
            "wall_reveal",
            "wallreveal",
            "profile",
        ] {
            if let Some(map) = types_obj.get(bucket).and_then(Value::as_object) {
                if let Some(val) = map.get(&resolved_name).or_else(|| map.get(trimmed)) {
                    return (Some(resolved_name), Some(val));
                }
                for (k, val) in map {
                    if val.get("guid").and_then(Value::as_str) == Some(trimmed) {
                        return (Some(k.clone()), Some(val));
                    }
                }
            }
        }
    }

    if let Some(profs) = root.get("profiles").and_then(Value::as_object) {
        if let Some(val) = profs.get(&resolved_name).or_else(|| profs.get(trimmed)) {
            return (Some(resolved_name), Some(val));
        }
        for (k, val) in profs {
            if val.get("guid").and_then(Value::as_str) == Some(trimmed) {
                return (Some(k.clone()), Some(val));
            }
        }
    }

    (Some(resolved_name), None)
}

fn tessellate_profile_curves_2d(curves: &[Value]) -> Vec<[f64; 2]> {
    let mut pts: Vec<[f64; 2]> = Vec::new();
    let push = |out: &mut Vec<[f64; 2]>, p: [f64; 2]| {
        if out
            .last()
            .is_some_and(|&prev| (prev[0] - p[0]).hypot(prev[1] - p[1]) < 1e-3)
        {
            return;
        }
        out.push(p);
    };
    for seg in curves {
        let ct = seg.get("type").and_then(Value::as_str).unwrap_or("");
        let (Some(s), Some(e)) = (pt2_from_val(seg.get("start")), pt2_from_val(seg.get("end")))
        else {
            continue;
        };
        if ct.eq_ignore_ascii_case("arc") {
            if let Some(m) = pt2_from_val(seg.get("mid")) {
                if let Some(arc) = bimmux_geom::fit_arc_2d(s, m, e) {
                    let steps = ((arc.sweep.abs().to_degrees() / 10.0).ceil() as usize).clamp(4, 32);
                    for k in 0..steps {
                        push(&mut pts, arc.point_at_t(k as f64 / steps as f64));
                    }
                    continue;
                }
            }
        }
        push(&mut pts, s);
    }
    if pts.len() >= 2 {
        if let (Some(&first), Some(&last)) = (pts.first(), pts.last()) {
            if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
                pts.pop();
            }
        }
    }
    pts
}

struct ExtractedSweepProfile {
    curves: Option<Vec<Value>>,
    polygon: Option<Vec<[f64; 2]>>,
    width_mm: Option<f64>,
    height_mm: Option<f64>,
    profile_name: Option<String>,
}

fn extract_sweep_profile_from_source(
    src: &Value,
    root: &Map<String, Value>,
    guid_to_name: &HashMap<String, String>,
) -> Result<ExtractedSweepProfile, String> {
    let mut profile_name: Option<String> = None;
    let raw_profile = src.get("profile").unwrap_or(&Value::Null);

    // If `profile` is a string name/GUID, resolve against `types` / `profiles`.
    let resolved_profile_val: &Value = if let Some(prof_ref) = raw_profile.as_str() {
        let (pname, pval) = resolve_sweep_type_def(root, prof_ref, guid_to_name);
        profile_name = pname;
        pval.unwrap_or(&Value::Null)
    } else {
        raw_profile
    };

    let mut curves: Vec<Value> = Vec::new();

    // 1. Circular shorthand: { kind: "circular" | "round", radius | diameter }
    if resolved_profile_val
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|k| k.eq_ignore_ascii_case("circular") || k.eq_ignore_ascii_case("round"))
    {
        let r = resolved_profile_val
            .get("radius")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > MIN_SEG_LEN_MM)
            .or_else(|| {
                resolved_profile_val
                    .get("diameter")
                    .or_else(|| resolved_profile_val.get("width"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > MIN_SEG_LEN_MM)
                    .map(|d| d * 0.5)
            });
        if let Some(r) = r {
            let rr = round3(r);
            curves.push(json!({ "type": "arc", "start": [rr, 0.0], "mid": [0.0, rr], "end": [-rr, 0.0] }));
            curves.push(json!({ "type": "arc", "start": [-rr, 0.0], "mid": [0.0, -rr], "end": [rr, 0.0] }));
        }
    }

    // 2. Explicit 2D curve segments
    let raw_curves = resolved_profile_val
        .get("curves")
        .or_else(|| resolved_profile_val.get("sketch"))
        .or_else(|| resolved_profile_val.get("segments"))
        .or_else(|| resolved_profile_val.get("profile_curves"))
        .or_else(|| src.get("profile_curves"))
        .and_then(Value::as_array);
    if curves.is_empty() {
        if let Some(segs) = raw_curves {
            for seg in segs {
                let st = seg
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if matches!(
                    st.as_str(),
                    "nurbs" | "spline" | "ellipse" | "elliptical_arc" | "bezier"
                ) {
                    return Err(format!(
                        "unsupported curve type '{}' in wall sweep profile",
                        st
                    ));
                }
                if st == "circle"
                    || (seg.get("radius").is_some()
                        && (seg.get("center").is_some() || seg.get("centre").is_some()))
                {
                    let c = pt2_from_val(seg.get("center").or_else(|| seg.get("centre")))
                        .unwrap_or([0.0, 0.0]);
                    let Some(r) = seg
                        .get("radius")
                        .or_else(|| seg.get("r"))
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > MIN_SEG_LEN_MM)
                    else {
                        return Err("invalid circle radius in wall sweep profile".to_string());
                    };
                    curves.push(json!({
                        "type": "arc",
                        "start": [round3(c[0] + r), round3(c[1])],
                        "mid": [round3(c[0]), round3(c[1] + r)],
                        "end": [round3(c[0] - r), round3(c[1])],
                    }));
                    curves.push(json!({
                        "type": "arc",
                        "start": [round3(c[0] - r), round3(c[1])],
                        "mid": [round3(c[0]), round3(c[1] - r)],
                        "end": [round3(c[0] + r), round3(c[1])],
                    }));
                    continue;
                }
                let (Some(start), Some(end)) =
                    (pt2_from_val(seg.get("start")), pt2_from_val(seg.get("end")))
                else {
                    return Err("curve segment in wall sweep profile missing start/end".to_string());
                };
                if (end[0] - start[0]).hypot(end[1] - start[1]) < 1e-4 {
                    continue;
                }
                if let Some(mid) = pt2_from_val(seg.get("mid")) {
                    if bimmux_geom::fit_arc_2d(start, mid, end).is_some() {
                        curves.push(json!({ "type": "arc", "start": start, "mid": mid, "end": end }));
                        continue;
                    }
                    return Err("collinear or invalid arc midpoint in wall sweep profile".to_string());
                }
                let turn_deg = seg
                    .get("turn_deg")
                    .or_else(|| seg.get("turn"))
                    .or_else(|| seg.get("arc_deg"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .or_else(|| {
                        seg.get("bulge")
                            .and_then(Value::as_f64)
                            .filter(|b| b.is_finite() && b.abs() > 1e-6)
                            .map(|b| (4.0 * b.atan()).to_degrees())
                    });
                if let Some(td) = turn_deg {
                    if let Some(arc) = Arc2d::from_start_end_turn(start, end, td) {
                        let m = arc.mid();
                        curves.push(json!({
                            "type": "arc",
                            "start": start,
                            "mid": [round3(m[0]), round3(m[1])],
                            "end": end,
                        }));
                        continue;
                    }
                    return Err("invalid arc turn angle in wall sweep profile".to_string());
                }
                if st == "arc" {
                    return Err("arc segment in wall sweep profile missing mid or turn/bulge".to_string());
                }
                curves.push(json!({ "type": "line", "start": start, "end": end }));
            }
        }
    }

    // 3. Explicit 2D polygon: profile as [[u, v], ...] or profile.polygon / profile.points / profile_polygon
    let raw_poly = resolved_profile_val
        .as_array()
        .or_else(|| resolved_profile_val.get("polygon").and_then(Value::as_array))
        .or_else(|| resolved_profile_val.get("points").and_then(Value::as_array))
        .or_else(|| {
            resolved_profile_val
                .get("profile_polygon")
                .and_then(Value::as_array)
        })
        .or_else(|| src.get("profile_polygon").and_then(Value::as_array));

    let mut polygon: Vec<[f64; 2]> = Vec::new();
    if let Some(arr) = raw_poly {
        for item in arr {
            if let Some(p) = pt2_from_val(Some(item)) {
                if polygon
                    .last()
                    .is_some_and(|&prev| (prev[0] - p[0]).hypot(prev[1] - p[1]) < 1e-3)
                {
                    continue;
                }
                polygon.push(p);
            } else {
                return Err("invalid vertex in wall sweep profile polygon".to_string());
            }
        }
        if polygon.len() >= 2 {
            if let (Some(&first), Some(&last)) = (polygon.first(), polygon.last()) {
                if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
                    polygon.pop();
                }
            }
        }
    }

    // 4. Rectangular shorthand: width/depth/projection + height
    let read_dim = |obj: &Value, keys: &[&str]| -> Option<f64> {
        for k in keys {
            if let Some(v) = obj
                .get(*k)
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite() && *n > MIN_SEG_LEN_MM)
            {
                return Some(v);
            }
        }
        None
    };
    let size_pair = resolved_profile_val
        .get("size")
        .or_else(|| src.get("size"))
        .and_then(|v| pt2_from_val(Some(v)))
        .filter(|[w, h]| *w > MIN_SEG_LEN_MM && *h > MIN_SEG_LEN_MM);
    let width_mm = read_dim(
        resolved_profile_val,
        &["width", "width_mm", "depth", "depth_mm", "projection", "projection_mm"],
    )
    .or_else(|| {
        read_dim(
            src,
            &["width", "width_mm", "depth", "depth_mm", "projection", "projection_mm"],
        )
    })
    .or_else(|| size_pair.map(|s| s[0]));
    let height_mm = read_dim(resolved_profile_val, &["height", "height_mm"])
        .or_else(|| read_dim(src, &["height", "height_mm"]))
        .or_else(|| size_pair.map(|s| s[1]));

    if polygon.len() < 3 && !curves.is_empty() {
        polygon = tessellate_profile_curves_2d(&curves);
    }
    if polygon.len() < 3 {
        if let (Some(w), Some(h)) = (width_mm, height_mm) {
            polygon = vec![[0.0, 0.0], [round3(w), 0.0], [round3(w), round3(h)], [0.0, round3(h)]];
        }
    }

    if polygon.len() < 3 || polygon_signed_area_2d(&polygon).abs() <= 1.0 {
        return Err("wall sweep has no valid non-degenerate 2D cross-section profile".to_string());
    }

    Ok(ExtractedSweepProfile {
        curves: (!curves.is_empty()).then_some(curves),
        polygon: Some(polygon),
        width_mm,
        height_mm,
        profile_name,
    })
}

fn push_sweep_warning(
    diagnostics_out: &mut Vec<Value>,
    wall_sync_key: Option<&str>,
    bimcraft_id: &str,
    sweep_id: &str,
    reason: &str,
) {
    let mut metrics = json!({
        "kind": "wall",
        "bimcraft_id": bimcraft_id,
        "sweep_id": sweep_id,
        "reason": reason,
    });
    if let Some(sk) = wall_sync_key {
        metrics["sync_key"] = json!(sk);
    }
    let host_label = wall_sync_key.unwrap_or("unknown");
    diagnostics_out.push(json!({
        "filter": "bimmux-bimcraft",
        "level": "warn",
        "code": "BIMCRAFT_WALL_SWEEP_UNSUPPORTED",
        "message": format!(
            "Wall sweep/reveal {} on wall '{}' could not be converted: {}.",
            sweep_id, host_label, reason
        ),
        "metrics": metrics,
    }));
}

#[allow(clippy::too_many_arguments)]
fn convert_single_bimc_sweep(
    root: &Map<String, Value>,
    raw: &Value,
    default_kind: &str,
    bimc_id: &str,
    bimc_guid: Option<&str>,
    origin_tag: &str,
    wall_sync_key: &str,
    wall_arc_deg: f64,
    wall_slant_deg: f64,
    guid_to_name: &HashMap<String, String>,
    diagnostics_out: &mut Vec<Value>,
) -> Option<Value> {
    let sweep_id = bimc_guid
        .filter(|s| !s.is_empty())
        .or_else(|| raw.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()))
        .unwrap_or(bimc_id);

    if wall_slant_deg.abs() > 1e-6 {
        push_sweep_warning(
            diagnostics_out,
            Some(wall_sync_key),
            bimc_id,
            sweep_id,
            "wall sweeps/reveals on slanted walls are not supported",
        );
        return None;
    }

    let type_ref = raw.get("type").and_then(Value::as_str).unwrap_or("");
    let (resolved_type_name, type_def) = resolve_sweep_type_def(root, type_ref, guid_to_name);

    // Resolve kind: reveal vs sweep
    let kind_raw = raw
        .get("kind")
        .or_else(|| raw.get("sweep_type"))
        .or_else(|| type_def.and_then(|t| t.get("kind")))
        .and_then(Value::as_str)
        .unwrap_or(default_kind)
        .trim()
        .to_ascii_lowercase();
    let is_reveal = kind_raw.contains("reveal")
        || raw.get("reveal").and_then(Value::as_bool) == Some(true)
        || raw.get("is_reveal").and_then(Value::as_bool) == Some(true)
        || type_def
            .and_then(|t| t.get("reveal").or_else(|| t.get("is_reveal")))
            .and_then(Value::as_bool)
            == Some(true);
    let kind_str = if is_reveal { "reveal" } else { "sweep" };

    // Orientation: horizontal vs vertical
    let orient_raw = raw
        .get("orientation")
        .or_else(|| raw.get("direction"))
        .or_else(|| type_def.and_then(|t| t.get("orientation")))
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_vertical = orient_raw.eq_ignore_ascii_case("vertical")
        || raw.get("vertical").and_then(Value::as_bool) == Some(true)
        || raw.get("is_vertical").and_then(Value::as_bool) == Some(true);
    let orientation_str = if is_vertical { "vertical" } else { "horizontal" };

    if is_vertical && wall_arc_deg.abs() > 1e-4 {
        push_sweep_warning(
            diagnostics_out,
            Some(wall_sync_key),
            bimc_id,
            sweep_id,
            "vertical wall sweeps/reveals on curved walls are not supported",
        );
        return None;
    }

    // Side: exterior vs interior
    let side_raw = raw
        .get("side")
        .or_else(|| raw.get("face"))
        .or_else(|| type_def.and_then(|t| t.get("side")))
        .and_then(Value::as_str)
        .unwrap_or("exterior")
        .trim()
        .to_ascii_lowercase();
    let side_str = match side_raw.as_str() {
        "interior" | "inside" | "inner" | "back" => "interior",
        "exterior" | "outside" | "outer" | "front" | "" => "exterior",
        other => {
            push_sweep_warning(
                diagnostics_out,
                Some(wall_sync_key),
                bimc_id,
                sweep_id,
                &format!("unrecognized wall sweep side '{}'", other),
            );
            return None;
        }
    };

    // Extract profile from instance first, falling back to type definition
    let profile_res = match extract_sweep_profile_from_source(raw, root, guid_to_name) {
        Ok(p) => Ok(p),
        Err(inst_err) => {
            if let Some(tdef) = type_def {
                extract_sweep_profile_from_source(tdef, root, guid_to_name)
                    .map_err(|t_err| format!("{}; type '{}': {}", inst_err, type_ref, t_err))
            } else {
                Err(inst_err)
            }
        }
    };
    let extracted = match profile_res {
        Ok(p) => p,
        Err(reason) => {
            push_sweep_warning(
                diagnostics_out,
                Some(wall_sync_key),
                bimc_id,
                sweep_id,
                &reason,
            );
            return None;
        }
    };

    let read_f64 = |keys: &[&str]| -> Option<f64> {
        for k in keys {
            if let Some(v) = raw.get(*k).and_then(Value::as_f64).filter(|n| n.is_finite()) {
                return Some(v);
            }
        }
        if let Some(tdef) = type_def {
            for k in keys {
                if let Some(v) = tdef.get(*k).and_then(Value::as_f64).filter(|n| n.is_finite()) {
                    return Some(v);
                }
            }
        }
        None
    };

    let elevation_mm = read_f64(&[
        "elevation_mm",
        "elevation",
        "height_offset",
        "offset_z",
        "z",
        "distance_mm",
        "distance",
    ])
    .unwrap_or(0.0);
    let distance_mm = read_f64(&["distance_mm", "distance"]);
    let offset_mm = read_f64(&[
        "offset_mm",
        "offset",
        "face_offset",
        "wall_offset",
        "perpendicular_offset",
    ])
    .unwrap_or(0.0);
    let start_mm = read_f64(&["start_mm", "start_offset", "from"]);
    let end_mm = read_f64(&["end_mm", "end_offset", "to"]);
    let setback_mm = read_f64(&["setback_mm", "setback", "default_setback"]);

    let cuts_wall = raw
        .get("cuts_wall")
        .or_else(|| type_def.and_then(|t| t.get("cuts_wall")))
        .and_then(Value::as_bool);
    let cuttable = raw
        .get("cuttable")
        .or_else(|| raw.get("is_cut_by_inserts"))
        .or_else(|| type_def.and_then(|t| t.get("cuttable")))
        .and_then(Value::as_bool);

    let material_raw = raw
        .get("material")
        .or_else(|| type_def.and_then(|t| t.get("material")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let material = material_raw.map(|m| {
        guid_to_name
            .get(m)
            .cloned()
            .unwrap_or_else(|| m.to_string())
    });

    let name = raw
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| resolved_type_name.clone())
        .or_else(|| extracted.profile_name.clone());

    let mut out = Map::new();
    out.insert("id".to_string(), json!(sweep_id));
    if let Some(ref n) = name {
        out.insert("name".to_string(), json!(n));
    }
    out.insert("kind".to_string(), json!(kind_str));
    out.insert("orientation".to_string(), json!(orientation_str));
    out.insert("side".to_string(), json!(side_str));
    out.insert("elevation_mm".to_string(), json!(round3(elevation_mm)));
    if let Some(dist) = distance_mm {
        out.insert("distance_mm".to_string(), json!(round3(dist)));
    }
    if offset_mm.abs() > 1e-6 {
        out.insert("offset_mm".to_string(), json!(round3(offset_mm)));
    }
    if let Some(s) = start_mm {
        out.insert("start_mm".to_string(), json!(round3(s)));
    }
    if let Some(e) = end_mm {
        out.insert("end_mm".to_string(), json!(round3(e)));
    }
    if let Some(sb) = setback_mm.filter(|v| v.abs() > 1e-6) {
        out.insert("setback_mm".to_string(), json!(round3(sb)));
    }
    if let Some(cw) = cuts_wall {
        out.insert("cuts_wall".to_string(), json!(cw));
    }
    if let Some(ct) = cuttable {
        out.insert("cuttable".to_string(), json!(ct));
    }
    if let Some(pname) = extracted
        .profile_name
        .or_else(|| {
            raw.get("profile_name")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or(resolved_type_name)
    {
        out.insert("profile_name".to_string(), json!(pname));
    }
    if let Some(curves) = extracted.curves {
        out.insert("profile_curves".to_string(), Value::Array(curves));
    }
    if let Some(poly) = extracted.polygon {
        out.insert("profile_polygon".to_string(), json!(poly));
    }
    if let Some(w) = extracted.width_mm {
        out.insert("width_mm".to_string(), json!(round3(w)));
    }
    if let Some(h) = extracted.height_mm {
        out.insert("height_mm".to_string(), json!(round3(h)));
    }
    if let Some(mat) = material {
        out.insert("material".to_string(), json!(mat));
    }

    let mut ext = Map::new();
    ext.insert("bimcraft_id".to_string(), json!(bimc_id));
    if let Some(g) = bimc_guid.filter(|s| !s.is_empty()) {
        ext.insert("bimcraft_guid".to_string(), json!(g));
    }
    ext.insert("bimcraft_origin".to_string(), json!(origin_tag));
    out.insert("extensions".to_string(), Value::Object(ext));

    Some(Value::Object(out))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_bimc_wall_sweeps_for_wall(
    root: &Map<String, Value>,
    wall_el: &Value,
    wall_id_str: &str,
    wall_guid: &str,
    wall_sync_key: &str,
    wall_type_name: &str,
    wall_arc_deg: f64,
    wall_slant_deg: f64,
    guid_to_name: &HashMap<String, String>,
    diagnostics_out: &mut Vec<Value>,
) -> Vec<Value> {
    let mut sweeps_out: Vec<Value> = Vec::new();

    // 1. Embedded arrays on the wall element (`sweeps`, `wall_sweeps`, `reveals`, `wall_reveals`)
    for (bucket, default_kind) in [
        ("sweeps", "sweep"),
        ("wall_sweeps", "sweep"),
        ("reveals", "reveal"),
        ("wall_reveals", "reveal"),
    ] {
        if let Some(arr) = wall_el.get(bucket).and_then(Value::as_array) {
            for (idx, item) in arr.iter().enumerate() {
                let id_lbl = format!("{}:{}:{}", wall_id_str, bucket, idx);
                let g = item.get("guid").and_then(Value::as_str);
                if let Some(sw) = convert_single_bimc_sweep(
                    root,
                    item,
                    default_kind,
                    &id_lbl,
                    g,
                    "embedded",
                    wall_sync_key,
                    wall_arc_deg,
                    wall_slant_deg,
                    guid_to_name,
                    diagnostics_out,
                ) {
                    sweeps_out.push(sw);
                }
            }
        }
    }

    // 2. Integral sweeps/reveals on the wall type (`types.wall[type_name].sweeps|reveals`)
    if let Some(wtype_val) = root
        .get("types")
        .and_then(|t| t.get("wall"))
        .and_then(|w| w.get(wall_type_name))
    {
        for (bucket, default_kind) in [("sweeps", "sweep"), ("reveals", "reveal")] {
            if let Some(arr) = wtype_val.get(bucket).and_then(Value::as_array) {
                for (idx, item) in arr.iter().enumerate() {
                    let id_lbl = format!("type:{}:{}:{}", wall_type_name, bucket, idx);
                    let g = item.get("guid").and_then(Value::as_str);
                    if let Some(sw) = convert_single_bimc_sweep(
                        root,
                        item,
                        default_kind,
                        &id_lbl,
                        g,
                        "wall_type",
                        wall_sync_key,
                        wall_arc_deg,
                        wall_slant_deg,
                        guid_to_name,
                        diagnostics_out,
                    ) {
                        sweeps_out.push(sw);
                    }
                }
            }
        }
    }

    // 3. Standalone `wall_sweep` / `wall_reveal` elements in `root.elements` hosted on this wall
    if let Some(elems) = root.get("elements").and_then(Value::as_object) {
        let mut hosted: Vec<(&String, &Value)> = elems
            .iter()
            .filter(|(_, candidate)| {
                let cat = candidate
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !is_bimc_wall_sweep_category(cat) {
                    return false;
                }
                let host = candidate
                    .get("host")
                    .or_else(|| candidate.get("wall"))
                    .or_else(|| candidate.get("host_wall"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                !host.is_empty() && (host == wall_guid || host == wall_id_str)
            })
            .collect();
        hosted.sort_by(|a, b| {
            let na = a.0.parse::<u64>().ok();
            let nb = b.0.parse::<u64>().ok();
            match (na, nb) {
                (Some(x), Some(y)) => x.cmp(&y),
                _ => a.0.cmp(b.0),
            }
        });
        for (sw_id, sw_el) in hosted {
            let cat = sw_el
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("wall_sweep")
                .to_ascii_lowercase();
            let default_kind = if cat.contains("reveal") {
                "reveal"
            } else {
                "sweep"
            };
            let g = sw_el.get("guid").and_then(Value::as_str);
            if let Some(sw) = convert_single_bimc_sweep(
                root,
                sw_el,
                default_kind,
                sw_id,
                g,
                "standalone",
                wall_sync_key,
                wall_arc_deg,
                wall_slant_deg,
                guid_to_name,
                diagnostics_out,
            ) {
                sweeps_out.push(sw);
            }
        }
    }

    sweeps_out
}

/// Handle a standalone `wall_sweep` / `wall_reveal` element encountered during the element loop:
/// if its host wall exists, it was already attached to that wall (returns `None`);
/// otherwise emits a structured warning and returns `Some(reason)` for explicit skipped reporting.
pub(super) fn handle_standalone_wall_sweep_element(
    root: &Map<String, Value>,
    id_str: &str,
    el: &Value,
    guid: &str,
    walls_by_guid: &HashMap<String, WallInfo>,
    diagnostics_out: &mut Vec<Value>,
) -> Option<String> {
    let host = el
        .get("host")
        .or_else(|| el.get("wall"))
        .or_else(|| el.get("host_wall"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let host_exists = if host.is_empty() {
        false
    } else if walls_by_guid.contains_key(host) {
        true
    } else {
        root.get("elements")
            .and_then(Value::as_object)
            .and_then(|m| m.get(host))
            .and_then(|w| w.get("guid").and_then(Value::as_str))
            .is_some_and(|wg| walls_by_guid.contains_key(wg))
    };

    if !host_exists {
        let sweep_id = if !guid.is_empty() { guid } else { id_str };
        let reason = format!("host wall '{}' was not found", host);
        push_sweep_warning(diagnostics_out, None, id_str, sweep_id, &reason);
        return Some(reason);
    }
    None
}

fn read_sweep_dim_mm(
    obj: &Map<String, Value>,
    mm_key: &str,
    unit_key: &str,
    unit_scale: f64,
) -> Option<f64> {
    if let Some(v) = obj.get(mm_key).and_then(Value::as_f64).filter(|n| n.is_finite()) {
        return Some(v);
    }
    obj.get(unit_key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map(|v| v * unit_scale)
}

fn wall_type_bucket_contains_sweep(arr: &[Value], rec: &Map<String, Value>) -> bool {
    let rec_guid = rec.get("guid").and_then(Value::as_str).filter(|s| !s.is_empty());
    let rec_kind = rec.get("kind").and_then(Value::as_str).unwrap_or("sweep");
    let rec_orient = rec.get("orientation").and_then(Value::as_str).unwrap_or("horizontal");
    let rec_side = rec.get("side").and_then(Value::as_str).unwrap_or("exterior");
    let rec_elev = rec.get("elevation").and_then(Value::as_f64).unwrap_or(0.0);
    let rec_off = rec.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
    let rec_prof = rec.get("profile");

    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if let Some(rg) = rec_guid {
            if obj.get("guid").and_then(Value::as_str) == Some(rg) {
                return true;
            }
        }
        let kind = obj.get("kind").and_then(Value::as_str).unwrap_or(rec_kind);
        let orient = obj.get("orientation").and_then(Value::as_str).unwrap_or("horizontal");
        let side = obj.get("side").and_then(Value::as_str).unwrap_or("exterior");
        let elev = obj.get("elevation").and_then(Value::as_f64).unwrap_or(0.0);
        let off = obj.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
        if kind.eq_ignore_ascii_case(rec_kind)
            && orient.eq_ignore_ascii_case(rec_orient)
            && side.eq_ignore_ascii_case(rec_side)
            && (elev - rec_elev).abs() < 1e-3
            && (off - rec_off).abs() < 1e-3
            && obj.get("profile") == rec_prof
        {
            return true;
        }
    }
    false
}

/// Write IR `wall.sweeps` back into a BIMCraft project (preserving `wall_type`, `embedded`, and
/// `standalone` origins; defaulting fresh sweeps to standalone `wall_sweep`/`wall_reveal` elements).
#[allow(clippy::too_many_arguments)]
pub(super) fn write_ir_wall_sweeps_to_bimc(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    wall_rec: &mut Map<String, Value>,
    wall_guid: &str,
    wall_sk: &str,
    wall_type_name: &str,
    el: &Value,
    unit_scale: f64,
    existing_id_by_guid: &HashMap<String, String>,
    diagnostics: &mut Vec<Value>,
) -> usize {
    let Some(raw_sweeps) = el
        .get("sweeps")
        .or_else(|| el.get("wall_sweeps"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    else {
        return 0;
    };

    let mut embedded_sweeps: Vec<Value> = Vec::new();
    let mut embedded_reveals: Vec<Value> = Vec::new();
    let mut standalone_written = 0usize;

    for (idx, sw) in raw_sweeps.iter().enumerate() {
        let Some(sw_obj) = sw.as_object() else {
            push_sweep_warning(
                diagnostics,
                Some(wall_sk),
                &format!("{}:sweep:{}", wall_sk, idx),
                &format!("sweep_{}", idx),
                "sweep entry is not a JSON object",
            );
            continue;
        };

        let origin = sw_obj
            .get("extensions")
            .and_then(|x| x.get("bimcraft_origin"))
            .and_then(Value::as_str)
            .unwrap_or("standalone");

        let kind_str = sw_obj
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("sweep")
            .trim()
            .to_ascii_lowercase();
        let is_reveal = kind_str == "reveal";
        let bimc_cat = if is_reveal { "wall_reveal" } else { "wall_sweep" };

        let orientation = sw_obj
            .get("orientation")
            .and_then(Value::as_str)
            .unwrap_or("horizontal");
        let side = sw_obj
            .get("side")
            .and_then(Value::as_str)
            .unwrap_or("exterior");
        // All `*_mm` fields are already in millimeters regardless of scene `units`;
        // only apply `unit_scale` to unitless aliases.
        let elevation = read_sweep_dim_mm(sw_obj, "elevation_mm", "elevation", unit_scale)
            .or_else(|| read_sweep_dim_mm(sw_obj, "distance_mm", "distance", unit_scale))
            .unwrap_or(0.0);
        let offset = read_sweep_dim_mm(sw_obj, "offset_mm", "offset", unit_scale).unwrap_or(0.0);

        let profile_val = if let Some(curves) = sw_obj
            .get("profile_curves")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            let mut p = Map::new();
            p.insert("curves".to_string(), Value::Array(curves.clone()));
            if let Some(poly) = sw_obj.get("profile_polygon").and_then(Value::as_array) {
                p.insert("polygon".to_string(), Value::Array(poly.clone()));
            }
            Value::Object(p)
        } else if let Some(poly) = sw_obj
            .get("profile_polygon")
            .and_then(Value::as_array)
            .filter(|a| a.len() >= 3)
        {
            Value::Array(poly.clone())
        } else if let (Some(w), Some(h)) = (
            sw_obj
                .get("width_mm")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > MIN_SEG_LEN_MM),
            sw_obj
                .get("height_mm")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > MIN_SEG_LEN_MM),
        ) {
            json!([[0.0, 0.0], [round3(w), 0.0], [round3(w), round3(h)], [0.0, round3(h)]])
        } else {
            let sid = sw_obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("sweep");
            push_sweep_warning(
                diagnostics,
                Some(wall_sk),
                sid,
                sid,
                "cannot write wall sweep without profile_curves, profile_polygon, or width_mm/height_mm",
            );
            continue;
        };

        let mut rec = Map::new();
        if let Some(name) = sw_obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            rec.insert("name".to_string(), json!(name));
        }
        rec.insert("kind".to_string(), json!(if is_reveal { "reveal" } else { "sweep" }));
        rec.insert("orientation".to_string(), json!(orientation));
        rec.insert("side".to_string(), json!(side));
        rec.insert("elevation".to_string(), json!(round3(elevation)));
        if let Some(dist) = read_sweep_dim_mm(sw_obj, "distance_mm", "distance", unit_scale) {
            rec.insert("distance".to_string(), json!(round3(dist)));
        }
        if offset.abs() > 1e-6 {
            rec.insert("offset".to_string(), json!(round3(offset)));
        }
        if let Some(s) = read_sweep_dim_mm(sw_obj, "start_mm", "start_offset", unit_scale) {
            rec.insert("start_offset".to_string(), json!(round3(s)));
        }
        if let Some(e) = read_sweep_dim_mm(sw_obj, "end_mm", "end_offset", unit_scale) {
            rec.insert("end_offset".to_string(), json!(round3(e)));
        }
        if let Some(sb) = read_sweep_dim_mm(sw_obj, "setback_mm", "setback", unit_scale)
            .filter(|v| v.abs() > 1e-6)
        {
            rec.insert("setback".to_string(), json!(round3(sb)));
        }
        if let Some(cw) = sw_obj.get("cuts_wall").and_then(Value::as_bool) {
            rec.insert("cuts_wall".to_string(), json!(cw));
        }
        if let Some(ct) = sw_obj.get("cuttable").and_then(Value::as_bool) {
            rec.insert("cuttable".to_string(), json!(ct));
        }
        if let Some(mat) = sw_obj
            .get("material")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            rec.insert("material".to_string(), json!(mat));
        }
        if let Some(pname) = sw_obj
            .get("profile_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            rec.insert("profile_name".to_string(), json!(pname));
        }
        rec.insert("profile".to_string(), profile_val);

        if origin == "wall_type" {
            if let Some(g) = sw_obj
                .get("extensions")
                .and_then(|x| x.get("bimcraft_guid"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                rec.insert("guid".to_string(), json!(g));
            }
            let bucket = if is_reveal { "reveals" } else { "sweeps" };
            let wall_types = object_mut(object_mut(&mut *project, "types"), "wall");
            let wt_entry = wall_types
                .entry(wall_type_name.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(wt_obj) = wt_entry.as_object_mut() {
                let arr_val = wt_obj
                    .entry(bucket.to_string())
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(arr) = arr_val.as_array_mut() {
                    if !wall_type_bucket_contains_sweep(arr, &rec) {
                        arr.push(Value::Object(rec));
                    }
                }
            }
        } else if origin == "embedded" {
            if is_reveal {
                embedded_reveals.push(Value::Object(rec));
            } else {
                embedded_sweeps.push(Value::Object(rec));
            }
        } else {
            let sw_guid = sw_obj
                .get("extensions")
                .and_then(|x| x.get("bimcraft_guid"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    sw_obj
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| s.len() >= 16 && s.contains('-'))
                        .map(str::to_string)
                })
                .unwrap_or_else(|| {
                    let seed = format!(
                        "{}:{}#{}:{}",
                        wall_sk,
                        bimc_cat,
                        idx,
                        sw_obj.get("id").and_then(Value::as_str).unwrap_or("")
                    );
                    deterministic_guid("wall_sweep", &seed)
                });
            let id_str = existing_id_by_guid
                .get(&sw_guid)
                .cloned()
                .unwrap_or_else(|| {
                    let id = *next_id;
                    *next_id += 1;
                    id.to_string()
                });
            rec.insert("guid".to_string(), json!(sw_guid));
            rec.insert("category".to_string(), json!(bimc_cat));
            rec.insert("host".to_string(), json!(wall_guid));
            object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
            standalone_written += 1;
        }
    }

    if !embedded_sweeps.is_empty() {
        wall_rec.insert("sweeps".to_string(), Value::Array(embedded_sweeps));
    }
    if !embedded_reveals.is_empty() {
        wall_rec.insert("reveals".to_string(), Value::Array(embedded_reveals));
    }

    standalone_written
}
