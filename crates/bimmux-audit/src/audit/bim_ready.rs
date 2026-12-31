//! BIM-Ready profile checks (all 7 rules) and regex-free key/insert classifiers.

use super::geometry::{
    as_pt3_m, check_curve_short_segments, check_loop_short_segments, iter_element_points_m,
    round_n, v3_add, v3_norm, v3_scale, v3_sub, FLOAT_EPS_M,
};
use super::{AuditContext, DefectRecorder};
use serde_json::{json, Value};
use std::collections::HashSet;

fn non_empty_str(val: Option<&Value>) -> bool {
    val.and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

// ---------------------------------------------------------------------------
// Deterministic key & hosted insert pattern classifiers (regex-free)
// ---------------------------------------------------------------------------

fn is_uuid_or_hex32_token(tok: &str) -> bool {
    let b = tok.as_bytes();
    if b.len() == 32 && b.iter().all(|c| c.is_ascii_hexdigit()) {
        return true;
    }
    if b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
    {
        return b.iter().enumerate().all(|(i, c)| {
            matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit()
        });
    }
    false
}

fn contains_uuid_or_hex32(sk: &str) -> bool {
    // Split on '/', ':', '_', '.' (keep '-' inside UUID candidates first)
    for part in sk.split(['/', ':', '_', '.']) {
        if is_uuid_or_hex32_token(part) {
            return true;
        }
        // Also check sub-parts split on '-' for standalone 32-hex tokens
        for sub in part.split('-') {
            if sub.len() == 32 && sub.bytes().all(|c| c.is_ascii_hexdigit()) {
                return true;
            }
        }
    }
    false
}

fn is_generic_autoname(s: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "obj",
        "mesh",
        "box",
        "cube",
        "body",
        "solid",
        "brep",
        "item",
        "group",
        "component",
        "layer",
        "element",
        "elem",
        "unnamed",
        "default",
    ];
    let lower = s.to_ascii_lowercase();
    for pref in PREFIXES {
        if let Some(rest) = lower.strip_prefix(pref) {
            let digits = rest
                .strip_prefix(['_', '.', '-', ' '])
                .unwrap_or(rest);
            if !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn classify_non_deterministic_key(sync_key: &str) -> Option<&'static str> {
    let sk = sync_key.trim();
    if sk.is_empty() {
        return Some("empty_sync_key");
    }
    if contains_uuid_or_hex32(sk) {
        return Some("uuid_or_hex_guid");
    }
    if is_generic_autoname(sk) {
        return Some("generic_auto_name");
    }
    if let Some(leaf) = sk.rsplit(['/', ':']).next() {
        if !leaf.is_empty() && is_generic_autoname(leaf) {
            return Some("generic_auto_name");
        }
    }
    None
}

fn has_door_or_window_word(raw: &str) -> bool {
    // 1. Whole-word ASCII match: door, doors, window, windows
    let lower = raw.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for word in ["doors", "door", "windows", "window"] {
        let mut start = 0;
        while let Some(pos) = lower[start..].find(word) {
            let abs = start + pos;
            let end = abs + word.len();
            let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphabetic();
            let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphabetic();
            if before_ok && after_ok {
                return true;
            }
            start = abs + 1;
        }
    }
    // 2. CamelCase `Door` / `Window` not preceded by `out` (case-sensitive)
    for word in ["Door", "Window"] {
        let mut start = 0;
        while let Some(pos) = raw[start..].find(word) {
            let abs = start + pos;
            let preceded_by_out = abs >= 3 && raw[abs - 3..abs].eq_ignore_ascii_case("out");
            if !preceded_by_out {
                return true;
            }
            start = abs + 1;
        }
    }
    // 3. Cyrillic door/window substrings
    let unicode_low = raw.to_lowercase();
    unicode_low.contains("двер") || unicode_low.contains("окн") || unicode_low.contains("окон")
}

fn looks_like_hosted_insert(el: &Value) -> bool {
    let raw_cat = el
        .get("category")
        .or_else(|| el.get("revit").and_then(|r| r.get("category")))
        .and_then(Value::as_str)
        .unwrap_or("");
    let cat_low = raw_cat.trim().to_lowercase();
    if matches!(
        cat_low.as_str(),
        "ost_doors" | "ost_windows" | "doors" | "windows"
    ) {
        return true;
    }
    for field in [
        Some(raw_cat),
        el.get("family_name").and_then(Value::as_str),
        el.get("type_name").and_then(Value::as_str),
        el.get("sync_key").and_then(Value::as_str),
        el.get("name").and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    {
        if !field.trim().is_empty() && has_door_or_window_word(field) {
            return true;
        }
    }
    false
}

fn native_direct_shape_suggested_kind(cat: &str) -> Option<&'static str> {
    match cat.trim().to_lowercase().as_str() {
        "ost_walls" | "walls" | "wall" => Some("wall"),
        "ost_floors" | "floors" | "floor" => Some("floor"),
        "ost_roofs" | "roofs" | "roof" => Some("roof"),
        "ost_ceilings" | "ceilings" | "ceiling" => Some("ceiling"),
        "ost_columns" | "ost_structuralcolumns" | "columns" | "structural columns" | "column" => {
            Some("column")
        }
        "ost_structuralframing" | "structural framing" | "beams" | "beam" => Some("beam"),
        "ost_stairs" | "stairs" | "stair" => Some("stair"),
        "ost_ramps" | "ramps" | "ramp" => Some("ramp"),
        "ost_stairsrailing" | "ost_railings" | "railings" | "railing" => Some("railing"),
        _ => None,
    }
}

pub(super) fn check_bim_ready_profile(
    ctx: &AuditContext<'_>,
    recorder: &mut DefectRecorder<'_>,
) {
    let elements = ctx.elements;
    let levels_z = ctx.levels_z;
    let scale = ctx.scale;
    let max_origin_m = ctx.max_origin_m;
    let min_seg_mm = ctx.min_seg_mm;
    let min_seg_m = ctx.min_seg_m;

    let mut declared_levels: HashSet<String> = HashSet::new();
    let mut all_sync_keys: HashSet<String> = HashSet::new();
    for el in elements {
        if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
            let t = sk.trim();
            if !t.is_empty() {
                all_sync_keys.insert(t.to_string());
            }
        }
        if el
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k.eq_ignore_ascii_case("level"))
        {
            for cand in [
                el.get("name"),
                el.get("sync_key"),
                el.get("parameters").and_then(|p| p.get("name")),
                el.get("params").and_then(|p| p.get("name")),
            ] {
                if let Some(s) = cand.and_then(Value::as_str) {
                    let t = s.trim();
                    if !t.is_empty() {
                        declared_levels.insert(t.to_lowercase());
                    }
                }
            }
        }
    }

    for (idx, el) in elements.iter().enumerate() {
        let base = format!("$.elements[{}]", idx);
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();

        // 5.1 LARGE_COORDINATES (fail)
        let mut worst_3d = 0.0f64;
        let mut worst_xy = 0.0f64;
        let mut worst_path: Option<String> = None;
        let mut worst_pt: Option<[f64; 3]> = None;
        for (pt_path, pt_m) in iter_element_points_m(el, idx, scale) {
            let d_xy = pt_m[0].hypot(pt_m[1]);
            let d_3d = v3_norm(pt_m);
            if (d_xy > max_origin_m + FLOAT_EPS_M || d_3d > max_origin_m + FLOAT_EPS_M)
                && d_3d > worst_3d
            {
                worst_3d = d_3d;
                worst_xy = d_xy;
                worst_path = Some(pt_path);
                worst_pt = Some(pt_m);
            }
        }
        if let (Some(wp), Some(wpt)) = (worst_path, worst_pt) {
            recorder.record(
                idx,
                "LARGE_COORDINATES",
                "fail",
                Some(wpt),
                format!(
                    "Element '{}' has coordinates {:.1}m from origin (XY={:.1}m), exceeding {:.0}m limit.",
                    sk, worst_3d, worst_xy, max_origin_m
                ),
                json!({
                    "distance_m": round_n(worst_3d, 3),
                    "xy_distance_m": round_n(worst_xy, 3),
                    "max_allowed_m": max_origin_m,
                }),
                Some(wp),
                Some("Translate geometry near Project Base Point (0, 0, 0) within 500 m; store any real-world survey/GIS shift in coord_system.offset.".to_string()),
            );
        }

        // 5.2 NON_DETERMINISTIC_KEY (warn)
        if let Some(reason) = classify_non_deterministic_key(sk) {
            recorder.record(
                idx,
                "NON_DETERMINISTIC_KEY",
                "warn",
                None,
                format!(
                    "Element sync_key '{}' looks non-deterministic or auto-generated ({}).",
                    sk, reason
                ),
                json!({ "sync_key": sk, "reason": reason }),
                Some(format!("{}.sync_key", base)),
                Some("Use a deterministic, hierarchical sync_key (e.g. 'arch/L1/wall/north_01') so Revit ExtensibleStorage tracking stays idempotent.".to_string()),
            );
        }

        // 5.3 SHORT_SEGMENT (fail)
        let mut short_hits: Vec<(String, f64, [f64; 3])> = Vec::new();
        if let Some(curve) = el.get("curve").filter(|c| c.is_object()) {
            short_hits.extend(check_curve_short_segments(
                curve,
                &format!("{}.curve", base),
                scale,
                min_seg_m,
            ));
        } else if matches!(
            kind.as_str(),
            "wall" | "beam" | "grid" | "pipe" | "duct" | "cable_tray" | "conduit"
        ) {
            if let (Some(p0), Some(p1)) = (
                as_pt3_m(el.get("start"), scale),
                as_pt3_m(el.get("end"), scale),
            ) {
                let seg_len = v3_norm(v3_sub(p1, p0));
                if seg_len < min_seg_m - FLOAT_EPS_M {
                    short_hits.push((base.clone(), seg_len, v3_scale(v3_add(p0, p1), 0.5)));
                }
            }
        }

        if kind == "column" {
            let p0 = as_pt3_m(el.get("base_point").or_else(|| el.get("base")), scale);
            let p1 = as_pt3_m(el.get("top_point").or_else(|| el.get("top")), scale);
            if let (Some(a), Some(b)) = (p0, p1) {
                let seg_len = v3_norm(v3_sub(b, a));
                if seg_len < min_seg_m - FLOAT_EPS_M {
                    short_hits.push((base.clone(), seg_len, v3_scale(v3_add(a, b), 0.5)));
                }
            } else if let Some(a) = p0 {
                let tk = el
                    .get("top_level")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                if let Some(&tz) = levels_z.get(&tk) {
                    let seg_len = (tz - a[2]).abs();
                    if seg_len < min_seg_m - FLOAT_EPS_M {
                        short_hits.push((format!("{}.top_level", base), seg_len, a));
                    }
                } else if let Some(h) = el.get("height").and_then(Value::as_f64) {
                    let seg_len = (h * scale).abs();
                    if seg_len < min_seg_m - FLOAT_EPS_M {
                        short_hits.push((format!("{}.height", base), seg_len, a));
                    }
                }
            }
        }

        for loop_field in ["boundary", "profile"] {
            if let Some(lv) = el.get(loop_field).filter(|v| v.is_array()) {
                short_hits.extend(check_loop_short_segments(
                    lv,
                    &format!("{}.{}", base, loop_field),
                    scale,
                    min_seg_m,
                ));
            }
        }

        for multi_field in ["openings", "sub_divisions"] {
            if let Some(loops) = el.get(multi_field).and_then(Value::as_array) {
                for (oi, sub) in loops.iter().enumerate() {
                    short_hits.extend(check_loop_short_segments(
                        sub,
                        &format!("{}.{}[{}]", base, multi_field, oi),
                        scale,
                        min_seg_m,
                    ));
                }
            }
        }

        for poly_field in ["polyline", "points"] {
            if poly_field == "points" && kind == "toposolid" {
                continue;
            }
            if let Some(arr) = el.get(poly_field).and_then(Value::as_array) {
                if arr.len() >= 2 {
                    let parsed: Vec<Option<[f64; 3]>> =
                        arr.iter().map(|p| as_pt3_m(Some(p), scale)).collect();
                    if parsed.iter().all(Option::is_some) {
                        let valid: Vec<[f64; 3]> = parsed.into_iter().flatten().collect();
                        for pi in 0..(valid.len() - 1) {
                            let seg_len = v3_norm(v3_sub(valid[pi + 1], valid[pi]));
                            if seg_len < min_seg_m - FLOAT_EPS_M {
                                short_hits.push((
                                    format!("{}.{}[{}]", base, poly_field, pi),
                                    seg_len,
                                    v3_scale(v3_add(valid[pi], valid[pi + 1]), 0.5),
                                ));
                            }
                        }
                    }
                }
            }
        }

        for (seg_path, seg_len_m, seg_loc_m) in short_hits {
            let len_mm = round_n(seg_len_m * 1000.0, 3);
            recorder.record(
                idx,
                "SHORT_SEGMENT",
                "fail",
                Some(seg_loc_m),
                format!(
                    "Segment at {} has length {:.3}mm (< {:.1}mm BIM-ready minimum).",
                    seg_path, len_mm, min_seg_mm
                ),
                json!({ "length_mm": len_mm, "min_mm": min_seg_mm }),
                Some(seg_path),
                Some(format!(
                    "Remove degenerate micro-segments or increase segment length to >= {} mm ({} m), comfortably above Revit's ShortCurveTolerance (~0.8 mm).",
                    min_seg_mm, min_seg_m
                )),
            );
        }

        // 5.4 MISSING_LEVEL_DECLARATION (warn)
        if kind != "level" {
            for lvl_field in ["level", "top_level"] {
                if let Some(lv) = el.get(lvl_field).and_then(Value::as_str) {
                    let trimmed = lv.trim();
                    if !trimmed.is_empty() && !declared_levels.contains(&trimmed.to_lowercase())
                    {
                        recorder.record(
                            idx,
                            "MISSING_LEVEL_DECLARATION",
                            "warn",
                            None,
                            format!(
                                "Element '{}' references undeclared {} '{}' (no kind='level' element declares it).",
                                sk, lvl_field, trimmed
                            ),
                            json!({ "field": lvl_field, "referenced_level": trimmed }),
                            Some(format!("{}.{}", base, lvl_field)),
                            Some(format!(
                                "Declare a kind='level' element for '{}' before referencing it in '{}', or use a level name from 'bimmux pull --catalog'.",
                                trimmed, lvl_field
                            )),
                        );
                    }
                }
            }
        }

        // 5.5 DIRECT_SHAPE_OVERUSE (warn)
        if kind == "direct_shape" {
            let cat_raw = el
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if let Some(suggested) = native_direct_shape_suggested_kind(cat_raw) {
                recorder.record(
                    idx,
                    "DIRECT_SHAPE_OVERUSE",
                    "warn",
                    None,
                    format!(
                        "DirectShape '{}' uses native category '{}'; use parametric kind='{}' instead.",
                        sk, cat_raw, suggested
                    ),
                    json!({ "category": cat_raw, "suggested_kind": suggested }),
                    Some(format!("{}.category", base)),
                    Some(format!(
                        "Replace direct_shape with native parametric kind='{}' (centerline, structural axis, or closed boundary loop); reserve direct_shape for sculptural/freeform geometry only.",
                        suggested
                    )),
                );
            }
        }

        // 5.6 UNHOSTED_INSERT (fail on broken host_sync_key; warn on unhosted door/window family_instance)
        if let Some(hk_raw) = el.get("host_sync_key").and_then(Value::as_str) {
            let hk = hk_raw.trim();
            if !hk.is_empty() && !all_sync_keys.contains(hk) {
                recorder.record(
                    idx,
                    "UNHOSTED_INSERT",
                    "fail",
                    None,
                    format!(
                        "Element '{}' references host_sync_key '{}' which does not exist in elements[].",
                        sk, hk
                    ),
                    json!({ "host_sync_key": hk, "reason": "missing_host" }),
                    Some(format!("{}.host_sync_key", base)),
                    Some(format!(
                        "Declare the host element with sync_key='{}' in elements[] or fix host_sync_key to match an existing host wall/slab.",
                        hk
                    )),
                );
            }
        } else if kind == "family_instance" && looks_like_hosted_insert(el) {
            let fam_hint = el
                .get("family_name")
                .or_else(|| el.get("category"))
                .and_then(Value::as_str)
                .unwrap_or("family_instance");
            recorder.record(
                idx,
                "UNHOSTED_INSERT",
                "warn",
                None,
                format!(
                    "Hosted architectural insert '{}' ({}) is missing host_sync_key.",
                    sk, fam_hint
                ),
                json!({ "reason": "missing_host_sync_key" }),
                Some(format!("{}.host_sync_key", base)),
                Some("Specify host_sync_key pointing to the host wall so Revit hosts the door/window automatically instead of floating or requiring manual boolean wall cuts.".to_string()),
            );
        }

        // 5.7 MISSING_TYPE_NAME (warn)
        if matches!(
            kind.as_str(),
            "wall" | "floor" | "roof" | "ceiling" | "column" | "beam" | "family_instance"
        ) && !non_empty_str(el.get("type_name"))
        {
            recorder.record(
                idx,
                "MISSING_TYPE_NAME",
                "warn",
                None,
                format!("Native '{}' element '{}' is missing a concrete type_name.", kind, sk),
                json!({ "missing_field": "type_name", "kind": kind }),
                Some(format!("{}.type_name", base)),
                Some("Query 'bimmux pull --catalog' and bind a real Revit type_name from the target template instead of leaving type_name empty.".to_string()),
            );
        }
        if matches!(kind.as_str(), "column" | "beam" | "family_instance")
            && !non_empty_str(el.get("family_name"))
        {
            recorder.record(
                idx,
                "MISSING_TYPE_NAME",
                "warn",
                None,
                format!("Native '{}' element '{}' is missing a concrete family_name.", kind, sk),
                json!({ "missing_field": "family_name", "kind": kind }),
                Some(format!("{}.family_name", base)),
                Some("Query 'bimmux pull --catalog' and bind a real Revit family_name from the target template instead of leaving family_name empty.".to_string()),
            );
        }
    }
}
