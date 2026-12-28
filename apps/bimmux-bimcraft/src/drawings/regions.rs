//! BIMCraft `FilledRegion` (`category: "region"`) <-> IR v0.4 `filled_region`.
//!
//! Converts BIMCraft `sketch: Vec<SketchLine>` into closed IR `loops: Vec<Vec<Curve2>>`
//! and patches `--base` sketches surgically, preserving `pattern_origin`, `pattern_angle`,
//! and per-sketch-line `id`, `guid`, `style`, and `invisible` metadata.

use crate::drawings::identity::{resolve_export_identity, DrawingSidecar};
use crate::drawings::lines::{
    bimc_curve_fields_to_ir_curves, curves_approx_eq, untransform_curve2_to_bimc_mm,
    write_single_curve2_to_bimc_fields,
};
use crate::drawings::types::{
    ensure_line_style_guid, ensure_region_type_guid, resolve_lib_name, AnnotationTypeGuids,
    TypeRefUsage,
};
use crate::drawings::views::{ViewFrameKind, WrittenViewTarget};
use crate::drawings::{CoordXform, COORD_TOL_MM};
use bimmux_ir::drawing::{Curve2, P2};
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const LOOP_CLOSE_TOL_MM: f64 = 5.0;

fn dist2(a: P2, b: P2) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn ellipse_point(centre: P2, radii: P2, rotation_deg: f64, angle_deg: f64) -> P2 {
    let (sr, cr) = rotation_deg.to_radians().sin_cos();
    let (st, ct) = angle_deg.to_radians().sin_cos();
    let lx = radii[0] * ct;
    let ly = radii[1] * st;
    [
        centre[0] + lx * cr - ly * sr,
        centre[1] + lx * sr + ly * cr,
    ]
}

fn is_self_closed(c: &Curve2) -> bool {
    match c {
        Curve2::Circle { .. } => true,
        Curve2::Ellipse { span_deg: None, .. } => true,
        Curve2::Ellipse {
            span_deg: Some([s0, s1]),
            ..
        } => (s1 - s0).abs() >= 360.0 - 1e-6,
        Curve2::Spline { control_points, .. } => {
            control_points
                .first()
                .zip(control_points.last())
                .is_some_and(|(a, b)| dist2(*a, *b) <= LOOP_CLOSE_TOL_MM)
        }
        Curve2::Line { .. } | Curve2::Arc { .. } => false,
    }
}

fn curve_endpoints(c: &Curve2) -> Option<(P2, P2)> {
    match c {
        Curve2::Line { start, end } | Curve2::Arc { start, end, .. } => Some((*start, *end)),
        Curve2::Ellipse {
            centre,
            radii,
            rotation_deg,
            span_deg: Some([s0, s1]),
        } => Some((
            ellipse_point(*centre, *radii, *rotation_deg, *s0),
            ellipse_point(*centre, *radii, *rotation_deg, *s1),
        )),
        Curve2::Spline { control_points, .. } => {
            Some((*control_points.first()?, *control_points.last()?))
        }
        Curve2::Circle { .. }
        | Curve2::Ellipse {
            span_deg: None, ..
        } => None,
    }
}

fn reverse_curve2(c: &Curve2) -> Curve2 {
    match c {
        Curve2::Line { start, end } => Curve2::Line {
            start: *end,
            end: *start,
        },
        Curve2::Arc { start, mid, end } => Curve2::Arc {
            start: *end,
            mid: *mid,
            end: *start,
        },
        Curve2::Circle { .. } => c.clone(),
        Curve2::Ellipse {
            centre,
            radii,
            rotation_deg,
            span_deg,
        } => Curve2::Ellipse {
            centre: *centre,
            radii: *radii,
            rotation_deg: *rotation_deg,
            span_deg: span_deg.map(|[a, b]| [b, a]),
        },
        Curve2::Spline {
            control_points,
            knots,
        } => {
            let rev_knots = knots.as_ref().map(|ks| {
                let lo = ks.first().copied().unwrap_or(0.0);
                let hi = ks.last().copied().unwrap_or(1.0);
                ks.iter().rev().map(|k| lo + hi - k).collect()
            });
            Curve2::Spline {
                control_points: control_points.iter().rev().copied().collect(),
                knots: rev_knots,
            }
        }
    }
}

/// Convert a BIMCraft `FilledRegion.sketch` array into closed IR `loops: Vec<Vec<Curve2>>`.
pub fn bimc_sketch_to_loops(
    sketch: &[Value],
    frame: ViewFrameKind,
    origin_shift: [f64; 3],
) -> Option<Vec<Vec<Curve2>>> {
    let mut loops: Vec<Vec<Curve2>> = Vec::new();
    let mut open_segs: Vec<Curve2> = Vec::new();

    for sl in sketch {
        let is_closed_poly = sl.get("points").is_some()
            && sl.get("closed").and_then(Value::as_bool) == Some(true);
        let curves = bimc_curve_fields_to_ir_curves(sl, frame, origin_shift)?;
        if is_closed_poly {
            if !curves.is_empty() {
                loops.push(curves);
            }
            continue;
        }
        for c in curves {
            if is_self_closed(&c) {
                loops.push(vec![c]);
            } else {
                open_segs.push(c);
            }
        }
    }

    // Chain open segments head-to-tail into closed loops
    while !open_segs.is_empty() {
        let first = open_segs.remove(0);
        let (mut chain_start, mut chain_end) = curve_endpoints(&first)?;
        let mut chain = vec![first];

        loop {
            if chain.len() >= 2 && dist2(chain_end, chain_start) <= LOOP_CLOSE_TOL_MM {
                break;
            }
            let found = open_segs.iter().enumerate().find_map(|(i, seg)| {
                let (s, e) = curve_endpoints(seg)?;
                if dist2(chain_end, s) <= LOOP_CLOSE_TOL_MM {
                    Some((i, false, false))
                } else if dist2(chain_end, e) <= LOOP_CLOSE_TOL_MM {
                    Some((i, false, true))
                } else if dist2(chain_start, e) <= LOOP_CLOSE_TOL_MM {
                    Some((i, true, false))
                } else if dist2(chain_start, s) <= LOOP_CLOSE_TOL_MM {
                    Some((i, true, true))
                } else {
                    None
                }
            });
            let Some((idx, prepend, flip)) = found else {
                break;
            };
            let raw = open_segs.remove(idx);
            let seg = if flip { reverse_curve2(&raw) } else { raw };
            let (s, e) = curve_endpoints(&seg)?;
            if prepend {
                chain.insert(0, seg);
                chain_start = s;
            } else {
                chain.push(seg);
                chain_end = e;
            }
        }

        if dist2(chain_end, chain_start) > LOOP_CLOSE_TOL_MM {
            return None;
        }
        loops.push(chain);
    }

    (!loops.is_empty()).then_some(loops)
}

fn loops_approx_eq(a: &[Vec<Curve2>], b: &[Vec<Curve2>], tol_mm: f64) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(la, lb)| curves_approx_eq(la, lb, tol_mm))
}

/// Export a BIMCraft `FilledRegion` (`category: "region"`) to IR v0.4 `filled_region`.
#[allow(clippy::too_many_arguments)]
pub fn extract_filled_region(
    id_str: &str,
    el: &Value,
    view_key: &str,
    frame: ViewFrameKind,
    origin_shift: [f64; 3],
    guid_to_name: &HashMap<String, String>,
    default_region_type: &str,
    sidecar: Option<&DrawingSidecar>,
    usage: &mut TypeRefUsage,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Value>, CliError> {
    let raw_guid = el.get("guid").and_then(Value::as_str);
    let label = format!("region id={id_str}");
    let (sync_key, revit_uid) =
        resolve_export_identity("filled_region", raw_guid, &label, sidecar)?;

    let Some(sketch) = el.get("sketch").and_then(Value::as_array) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft filled region (id={id_str}) with missing sketch."),
            "metrics": { "bimcraft_id": id_str, "category": "region" }
        }));
        return Ok(None);
    };

    let Some(loops) = bimc_sketch_to_loops(sketch, frame, origin_shift) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft filled region (id={id_str}) whose sketch did not close into valid 2D loops."),
            "metrics": { "bimcraft_id": id_str, "category": "region" }
        }));
        return Ok(None);
    };

    let raw_type = el.get("type").and_then(Value::as_str).unwrap_or("");
    let type_name = if raw_type.is_empty() {
        default_region_type.to_string()
    } else {
        resolve_lib_name(raw_type, guid_to_name).to_string()
    };
    usage.region_types.insert(type_name.clone());

    let boundary_style = el
        .get("line_style")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|raw| {
            let name = resolve_lib_name(raw, guid_to_name).to_string();
            usage.line_styles.insert(name.clone());
            name
        });

    let loops_json = serde_json::to_value(&loops).map_err(|e| {
        CliError::validation(
            "INVALID_DRAWING",
            format!("Failed serializing filled region loops for id={id_str}: {e}"),
            "Check sketch coordinates for non-finite values.",
            None,
        )
    })?;

    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sync_key));
    obj.insert("kind".to_string(), json!("filled_region"));
    if let Some(uid) = revit_uid {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert("view_key".to_string(), json!(view_key));
    obj.insert("type_name".to_string(), json!(type_name));
    match boundary_style {
        Some(bs) => {
            obj.insert("boundary_style".to_string(), json!(bs));
        }
        None => {
            obj.insert("boundary_style".to_string(), Value::Null);
        }
    }
    obj.insert("loops".to_string(), loops_json);

    Ok(Some(Value::Object(obj)))
}

/// Rebuild a BIMCraft `sketch: Vec<SketchLine>` from IR `loops` (already in BIMCraft internal mm),
/// reusing `id`, `guid`, `style`, and `invisible` from `old_sketch` by index when available.
fn build_bimc_sketch_from_loops(
    loops_mm: &[Vec<Curve2>],
    old_sketch: Option<&[Value]>,
) -> Vec<Value> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    for lp in loops_mm {
        for c in lp {
            let mut sl = Map::new();
            if let Some(prev) = old_sketch.and_then(|s| s.get(idx)).and_then(Value::as_object) {
                for keep in ["id", "guid", "style", "invisible"] {
                    if let Some(v) = prev.get(keep) {
                        sl.insert(keep.to_string(), v.clone());
                    }
                }
            }
            write_single_curve2_to_bimc_fields(&mut sl, c);
            out.push(Value::Object(sl));
            idx += 1;
        }
    }
    out
}

/// Create or surgically patch a BIMCraft `FilledRegion` (`category: "region"`) from an IR v0.4 `filled_region`.
#[allow(clippy::too_many_arguments)]
pub fn apply_filled_region(
    item: &Map<String, Value>,
    target_view: &WrittenViewTarget,
    guid: &str,
    existing_rec: Option<&Map<String, Value>>,
    base_guid_to_name: &HashMap<String, String>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    type_guids: &mut AnnotationTypeGuids,
    xform: &CoordXform,
    unit_scale: f64,
) -> Result<Map<String, Value>, CliError> {
    let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
    let raw_loops = item.get("loops").cloned().ok_or_else(|| {
        CliError::validation(
            "INVALID_DRAWING",
            format!("Filled region '{sync_key}' is missing 'loops'."),
            "Provide at least one closed loop in 'loops'.",
            None,
        )
    })?;
    let parsed_loops: Vec<Vec<Curve2>> = serde_json::from_value(raw_loops).map_err(|e| {
        CliError::validation(
            "INVALID_DRAWING",
            format!("Invalid loops on filled region '{sync_key}': {e}"),
            "Check Curve2 definitions against scene-ir.v0.4.json.",
            None,
        )
    })?;
    let loops_mm: Vec<Vec<Curve2>> = parsed_loops
        .iter()
        .map(|lp| {
            lp.iter()
                .map(|c| untransform_curve2_to_bimc_mm(c, target_view.frame, xform, unit_scale))
                .collect()
        })
        .collect();

    let ir_type_name = item
        .get("type_name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Solid Black");

    if let Some(base) = existing_rec {
        let mut rec = base.clone();

        // View & ceiling
        let cur_view = base.get("view").and_then(Value::as_str).unwrap_or("");
        let cur_ceiling = base.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
        if !target_view.matches_bimc_view(cur_view, cur_ceiling) {
            rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
            if target_view.ceiling {
                rec.insert("ceiling".to_string(), json!(true));
            } else {
                rec.remove("ceiling");
            }
        }

        // Filled region type
        let cur_type_raw = base.get("type").and_then(Value::as_str).unwrap_or("");
        let cur_type_name = resolve_lib_name(cur_type_raw, base_guid_to_name);
        if cur_type_name != ir_type_name {
            let tg = ensure_region_type_guid(project, next_id, ir_type_name, type_guids);
            rec.insert("type".to_string(), json!(tg));
        }

        // Boundary style (absent = keep current; explicit null = invisible; string = update if changed)
        match item.get("boundary_style") {
            None => {}
            Some(Value::Null) => {
                rec.remove("line_style");
            }
            Some(v) => {
                if let Some(bs) = v.as_str().filter(|s| !s.trim().is_empty()) {
                    let cur_bs_raw = base.get("line_style").and_then(Value::as_str).unwrap_or("");
                    let cur_bs_name = if cur_bs_raw.is_empty() {
                        ""
                    } else {
                        resolve_lib_name(cur_bs_raw, base_guid_to_name)
                    };
                    if cur_bs_name != bs {
                        let sg = ensure_line_style_guid(project, next_id, bs, type_guids);
                        rec.insert("line_style".to_string(), json!(sg));
                    }
                }
            }
        }

        // Sketch geometry (surgical: compare against base exported in internal mm)
        let base_sketch = base.get("sketch").and_then(Value::as_array);
        let base_loops = base_sketch
            .and_then(|s| bimc_sketch_to_loops(s, target_view.frame, [0.0, 0.0, 0.0]));
        let geom_same = base_loops
            .as_deref()
            .is_some_and(|bl| loops_approx_eq(bl, &loops_mm, COORD_TOL_MM));
        if !geom_same {
            let new_sketch =
                build_bimc_sketch_from_loops(&loops_mm, base_sketch.map(Vec::as_slice));
            rec.insert("sketch".to_string(), Value::Array(new_sketch));
        }

        return Ok(rec);
    }

    // Create new BIMCraft FilledRegion
    let tg = ensure_region_type_guid(project, next_id, ir_type_name, type_guids);
    let mut rec = Map::new();
    rec.insert("guid".to_string(), json!(guid));
    rec.insert("category".to_string(), json!("region"));
    rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
    if target_view.ceiling {
        rec.insert("ceiling".to_string(), json!(true));
    }
    rec.insert("type".to_string(), json!(tg));
    if let Some(bs) = item
        .get("boundary_style")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let sg = ensure_line_style_guid(project, next_id, bs, type_guids);
        rec.insert("line_style".to_string(), json!(sg));
    }
    let sketch = build_bimc_sketch_from_loops(&loops_mm, None);
    rec.insert("sketch".to_string(), Value::Array(sketch));
    Ok(rec)
}
