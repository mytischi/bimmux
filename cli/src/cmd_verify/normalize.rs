use bimmux_geom::{
    extract_curve_loop_xy, parse_curve_endpoints, resolve_slab_thickness_with_source, IrV03Context,
};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashMap;

/// Resolve expected element Z datum (mm) matching `revit-daemon` `apply`:
/// - When `level` is defined in IR (`Some(lz)`), Revit binds the element to that level and
///   applies `offset_mm` (`base_offset` / `offset`) once (`lz + offset_mm`), regardless of
///   whether the IR curve/boundary/path Z is `0`, `lz`, or already `lz + offset_mm`.
/// - When `level` is NOT defined in IR (`None`):
///   - If the curve/boundary/path carries a non-zero Z (`|geom_z| > 1e-3`), treat that Z as
///     already absolute (`level_z + offset_mm`) so `offset_mm` is not double-added.
///   - Otherwise (flat Z=0 or missing Z without a level), apply `offset_mm` relative to `0.0`.
pub(super) fn resolve_level_offset_z_mm(
    level_z_opt: Option<f64>,
    offset_mm: f64,
    geom_z_opt: Option<f64>,
) -> f64 {
    if let Some(lz) = level_z_opt {
        return lz + offset_mm;
    }
    match geom_z_opt {
        Some(gz) if gz.abs() > 1e-3 => gz,
        _ => offset_mm,
    }
}

/// Resolve vertical column base Z (mm) matching `revit-daemon` `ComputeVerticalColumnBaseOffsetFt`:
/// - When `level` is in IR (`Some(lz)`): if `base_point.z` is `0` or equals `lz`, apply `base_offset`
///   to `lz`; otherwise `base_point.z` already carries the absolute base elevation.
/// - When `level` is not in IR (`None`): if `base_point.z` is non-zero, keep it as absolute;
///   otherwise apply `base_offset` relative to `0.0`.
pub(super) fn resolve_column_base_z_mm(level_z_opt: Option<f64>, base_off_mm: f64, bp_z_mm: f64) -> f64 {
    if let Some(lz) = level_z_opt {
        if bp_z_mm.abs() < 1e-3 || (bp_z_mm - lz).abs() < 1e-3 {
            lz + base_off_mm
        } else {
            bp_z_mm
        }
    } else if bp_z_mm.abs() > 1e-3 {
        bp_z_mm
    } else {
        base_off_mm
    }
}

pub(super) fn lookup_level_z(el: &Value, level_z: &HashMap<String, f64>) -> Option<f64> {
    el.get("level")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .and_then(|s| level_z.get(&s.to_lowercase()).copied())
}

fn set_point_z(pt: &mut Value, z_doc: f64) {
    if let Some(arr) = pt.as_array_mut() {
        if arr.len() >= 3 {
            arr[2] = json!(z_doc);
        } else if arr.len() == 2 {
            arr.push(json!(z_doc));
        }
    }
}

fn set_curve_z(curve: &mut Value, z_doc: f64) {
    if let Some(obj) = curve.as_object_mut() {
        for key in ["start", "mid", "end"] {
            if let Some(pt) = obj.get_mut(key) {
                set_point_z(pt, z_doc);
            }
        }
        if let Some(cps) = obj.get_mut("control_points").and_then(Value::as_array_mut) {
            for cp in cps {
                set_point_z(cp, z_doc);
            }
        }
    }
}

fn first_stair_z_mm(el: &Value, scale: f64) -> Option<f64> {
    let pt_z = |v: &Value| -> Option<f64> {
        v.as_array()
            .and_then(|a| a.get(2))
            .and_then(Value::as_f64)
            .filter(|z| z.is_finite())
            .map(|z| z * scale)
    };
    el.get("runs")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|r| {
            r.get("base_elevation")
                .and_then(Value::as_f64)
                .filter(|z| z.is_finite())
                .map(|z| z * scale)
                .or_else(|| r.get("start").and_then(pt_z))
        })
        .or_else(|| el.get("start").and_then(pt_z))
}

fn first_ramp_z_mm(el: &Value, scale: f64) -> Option<f64> {
    let pt_z = |v: &Value| -> Option<f64> {
        v.as_array()
            .and_then(|a| a.get(2))
            .and_then(Value::as_f64)
            .filter(|z| z.is_finite())
            .map(|z| z * scale)
    };
    el.get("curve")
        .and_then(|c| parse_curve_endpoints(c, scale))
        .map(|(p0, _)| p0[2])
        .or_else(|| el.get("start").and_then(pt_z))
        .or_else(|| {
            el.get("boundary")
                .and_then(Value::as_array)
                .and_then(|bnd| extract_curve_loop_xy(bnd, scale).1)
        })
}

fn wall_needs_v03_z_norm(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Option<f64> {
    let (p0, p1) = el
        .get("curve")
        .and_then(|c| parse_curve_endpoints(c, scale))?;
    let lvl_z_opt = lookup_level_z(el, level_z);
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    let target_z = resolve_level_offset_z_mm(lvl_z_opt, base_off, Some(p0[2]));

    // `IrV03Context::from_doc` computes:
    // - when `level` is in `level_z`: `wall_level_z = lvl_z`, `p0[2] = target_z` (when curve Z
    //   matches `target_z`, is 0, or `base_off != 0`). Setting curve Z to `target_z` ensures
    //   exact parity even when `base_off == 0` and curve Z differed from `lvl_z`.
    // - when `level` is NOT in `level_z`: `wall_level_z = p0[2]`, then `p0[2] += base_off`.
    //   Pre-subtracting `base_off` yields `wall_level_z = target_z - base_off` (so hosted
    //   doors/windows resolve `sill_height` from the inferred level) and `p0[2] = target_z`.
    let desired_curve_z = if lvl_z_opt.is_some() {
        target_z
    } else {
        target_z - base_off
    };

    ((p0[2] - desired_curve_z).abs() > 1e-3 || (p1[2] - desired_curve_z).abs() > 1e-3)
        .then_some(desired_curve_z)
}

pub(super) fn normalize_stair_for_geom<'a>(
    el: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    if lookup_level_z(el, level_z).is_none()
        && base_off.abs() > 1e-3
        && first_stair_z_mm(el, scale).is_some_and(|z| z.abs() > 1e-3)
    {
        let mut cloned = el.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("base_offset".to_string(), json!(0.0));
        }
        return Cow::Owned(cloned);
    }
    Cow::Borrowed(el)
}

pub(super) fn normalize_ramp_for_geom<'a>(
    el: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let lvl_z_opt = lookup_level_z(el, level_z);
    let has_base_off_key = el.get("base_offset").is_some();
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    if lvl_z_opt.is_some() && !has_base_off_key {
        let mut cloned = el.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("base_offset".to_string(), json!(0.0));
        }
        return Cow::Owned(cloned);
    }
    if lvl_z_opt.is_none()
        && base_off.abs() > 1e-3
        && first_ramp_z_mm(el, scale).is_some_and(|z| z.abs() > 1e-3)
    {
        let mut cloned = el.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("base_offset".to_string(), json!(0.0));
        }
        return Cow::Owned(cloned);
    }
    Cow::Borrowed(el)
}

pub(super) fn normalize_ir_for_geom<'a>(
    ir: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let Some(elements) = ir.get("elements").and_then(Value::as_array) else {
        return Cow::Borrowed(ir);
    };

    let needs_norm = elements.iter().any(|el| {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind.eq_ignore_ascii_case("wall") {
            wall_needs_v03_z_norm(el, scale, level_z).is_some()
        } else if kind.eq_ignore_ascii_case("stair") {
            matches!(normalize_stair_for_geom(el, scale, level_z), Cow::Owned(_))
        } else if kind.eq_ignore_ascii_case("ramp") {
            matches!(normalize_ramp_for_geom(el, scale, level_z), Cow::Owned(_))
        } else {
            false
        }
    });

    if !needs_norm {
        return Cow::Borrowed(ir);
    }

    let mut cloned = ir.clone();
    if let Some(els) = cloned.get_mut("elements").and_then(Value::as_array_mut) {
        for el in els {
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match kind.as_str() {
                "wall" => {
                    if let Some(desired_z) = wall_needs_v03_z_norm(el, scale, level_z) {
                        if let Some(curve) = el.get_mut("curve") {
                            set_curve_z(curve, desired_z / scale);
                        }
                    }
                }
                "stair" => {
                    if let Cow::Owned(norm) = normalize_stair_for_geom(el, scale, level_z) {
                        *el = norm;
                    }
                }
                "ramp" => {
                    if let Cow::Owned(norm) = normalize_ramp_for_geom(el, scale, level_z) {
                        *el = norm;
                    }
                }
                _ => {}
            }
        }
    }
    Cow::Owned(cloned)
}

pub(super) fn collect_slab_top_z_by_key(
    elements: &[Value],
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context<'_>,
) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    for el in elements {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if kind != "floor" && kind != "roof" {
            continue;
        }
        if kind == "roof"
            && (bimmux_geom::roof_has_positive_slope(el) || bimmux_geom::roof_has_extrusion(el))
        {
            continue;
        }
        let Some(sk) = el
            .get("sync_key")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let first_z = el
            .get("boundary")
            .and_then(Value::as_array)
            .and_then(|bnd| extract_curve_loop_xy(bnd, scale).1);
        let lvl_z_opt = lookup_level_z(el, level_z);
        let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
        let z_top = resolve_level_offset_z_mm(lvl_z_opt, off, first_z);
        let top_surface_z = if kind == "roof" {
            let thick = resolve_slab_thickness_with_source(
                el,
                &kind,
                scale,
                Some(&v03_ctx.system_types_mm),
                None,
            )
            .mm;
            z_top + thick
        } else {
            z_top
        };
        out.insert(sk, top_surface_z);
    }
    out
}

pub(super) fn normalize_railing_for_geom<'a>(
    el: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context<'_>,
    slab_top_z_by_key: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let host_key_lc = el
        .get("host_sync_key")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let is_flight_hosted = host_key_lc.as_deref().is_some_and(|hk| {
        v03_ctx.host_flights.contains_key(hk) || v03_ctx.host_stairs.contains_key(hk)
    });
    if is_flight_hosted {
        return Cow::Borrowed(el);
    }

    let Some(path_arr) = el
        .get("path")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    else {
        return Cow::Borrowed(el);
    };

    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    let mut inspect_pt = |v: &Value| {
        if let Some(arr) = v.as_array() {
            if let Some(z) = arr.get(2).and_then(Value::as_f64).filter(|z| z.is_finite()) {
                let zm = z * scale;
                z_min = z_min.min(zm);
                z_max = z_max.max(zm);
            }
        }
    };
    for seg in path_arr {
        for k in ["start", "mid", "end"] {
            if let Some(v) = seg.get(k) {
                inspect_pt(v);
            }
        }
        if let Some(cps) = seg.get("control_points").and_then(Value::as_array) {
            for cp in cps {
                inspect_pt(cp);
            }
        }
    }

    let flat_z = if z_min.is_finite() && z_max.is_finite() {
        if (z_max - z_min) > 1e-3 {
            return Cow::Borrowed(el);
        }
        Some(z_min)
    } else {
        None
    };

    let lvl_z_opt = lookup_level_z(el, level_z);
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    let target_base_z = if let Some(host_top_z) = host_key_lc
        .as_deref()
        .and_then(|hk| slab_top_z_by_key.get(hk).copied())
    {
        host_top_z + base_off
    } else {
        resolve_level_offset_z_mm(lvl_z_opt, base_off, flat_z)
    };

    // Bake `target_base_z` into the path and clear `base_offset`/`level` so both
    // `build_typed_railing_mesh` and legacy `build_railing_mesh` place the railing at
    // `target_base_z` (including when `target_base_z == 0.0`) without double-adding `base_offset`.
    let mut cloned = el.clone();
    if let Some(obj) = cloned.as_object_mut() {
        if let Some(segs) = obj.get_mut("path").and_then(Value::as_array_mut) {
            let z_doc = target_base_z / scale;
            for seg in segs {
                set_curve_z(seg, z_doc);
            }
        }
        obj.insert("base_offset".to_string(), json!(0.0));
        obj.remove("level");
    }
    Cow::Owned(cloned)
}

