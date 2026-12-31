//! Drafting view 2D content bounding-box calculation for viewport framing alignment.

use super::read_p2;
use crate::drawings::identity::same_guid;
use crate::drawings::types::resolve_lib_name;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Approximate character advance in units of cap height for proportional sans-serif fonts
/// (Arial / IBM Plex Sans) as laid out by BIMCraft `text::layout`.
fn approx_char_advance_cap(ch: char) -> f64 {
    match ch {
        '\t' => 4.0 * 0.38,
        ' ' => 0.38,
        'i' | 'l' | 'I' | 'j' | 'f' | 't' | 'r' | '1' | '.' | ',' | ':' | ';' | '!' | '|'
        | '\'' | '"' | '(' | ')' | '[' | ']' | '-' | '/' => 0.42,
        'm' | 'w' | 'M' | 'W' | 'ж' | 'м' | 'ф' | 'ш' | 'щ' | 'ю' | 'Ж' | 'М' | 'Ф' | 'Ш'
        | 'Щ' | 'Ю' | '@' | '%' => 1.10,
        '0'..='9' => 0.78,
        c if ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{3040}'..='\u{30FF}').contains(&c)
            || ('\u{AC00}'..='\u{D7AF}').contains(&c) =>
        {
            1.30
        }
        c if c.is_uppercase() => 0.90,
        _ => 0.70,
    }
}

/// Sample interior points of a BIMCraft circular arc from `a` to `b` sweeping `sweep_deg` CCW.
fn extend_bbox_with_arc(
    a: [f64; 2],
    b: [f64; 2],
    sweep_deg: f64,
    add: &mut impl FnMut([f64; 2]),
) {
    if !sweep_deg.is_finite() || sweep_deg.abs() <= 1e-6 || sweep_deg.abs() >= 359.999 {
        return;
    }
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let chord = dx.hypot(dy);
    if chord <= 1e-9 {
        return;
    }
    let sweep_rad = sweep_deg.to_radians();
    let half_rad = sweep_rad * 0.5;
    let tan_half = half_rad.tan();
    let h = if tan_half.abs() < 1e-9 {
        0.0
    } else {
        (chord * 0.5) / tan_half
    };
    let ux = dx / chord;
    let uy = dy / chord;
    let cx = (a[0] + b[0]) * 0.5 - h * uy;
    let cy = (a[1] + b[1]) * 0.5 + h * ux;
    let r = (a[0] - cx).hypot(a[1] - cy);
    if !r.is_finite() || r <= 1e-9 {
        return;
    }
    let a0 = (a[1] - cy).atan2(a[0] - cx);
    const SAMPLES: usize = 16;
    for k in 1..SAMPLES {
        let ang = a0 + sweep_rad * (k as f64 / SAMPLES as f64);
        add([cx + r * ang.cos(), cy + r * ang.sin()]);
    }
}

/// Compute a tight 2D content bounding box (`[[x0, y0], [x1, y1]]` in 1:1 drafting-view mm)
/// for a BIMCraft `DraftingView`, accounting for all hosted lines, arcs, filled regions,
/// annotation symbols, dimensions, and the full rendered width/height of `text` notes (#59).
///
/// BIMCraft's uncropped `render::drafting_extent` only reads `Note.at` + `Note.leader` (ignoring
/// text glyph extent) and adds ±1000 mm padding, which shifts right-extending text drafting
/// viewports relative to Revit's `Viewport.GetBoxCenter()`. Writing an explicit `crop` computed
/// from the full content bounds aligns BIMCraft's viewport center with Revit.
pub(crate) fn compute_drafting_content_crop(
    project: &Map<String, Value>,
    draft_guid: &str,
    eff_scale: f64,
    base_guid_to_name: &HashMap<String, String>,
) -> Option<[[f64; 2]; 2]> {
    let elems = project.get("elements").and_then(Value::as_object)?;
    let scale = if eff_scale.is_finite() && eff_scale > 0.0 {
        eff_scale
    } else {
        1.0
    };

    // Build combined GUID -> name lookup (base + current project.library)
    let mut guid_to_name = base_guid_to_name.clone();
    if let Some(lib) = project.get("library").and_then(Value::as_object) {
        for entry in lib.values() {
            if let (Some(g), Some(n)) = (
                entry.get("guid").and_then(Value::as_str),
                entry.get("name").and_then(Value::as_str),
            ) {
                guid_to_name.insert(g.to_string(), n.to_string());
            }
        }
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut any = false;

    let mut add = |p: [f64; 2]| {
        if p[0].is_finite() && p[1].is_finite() {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
            any = true;
        }
    };

    let add_curve_obj = |obj: &Map<String, Value>, add: &mut dyn FnMut([f64; 2])| {
        if let (Some(a), Some(b)) = (read_p2(obj.get("start")), read_p2(obj.get("end"))) {
            add(a);
            add(b);
            if let Some(t) = read_p2(obj.get("through")) {
                add(t);
            }
            if let Some(sw) = obj.get("arc").and_then(Value::as_f64) {
                extend_bbox_with_arc(a, b, sw, &mut |p| add(p));
            }
        }
        if let Some(pts_arr) = obj.get("points").and_then(Value::as_array) {
            let pts: Vec<[f64; 2]> = pts_arr.iter().filter_map(|v| read_p2(Some(v))).collect();
            for &p in &pts {
                add(p);
            }
            if let Some(arcs_arr) = obj.get("arcs").and_then(Value::as_array) {
                let closed = obj.get("closed").and_then(Value::as_bool).unwrap_or(false);
                for (i, arc_val) in arcs_arr.iter().enumerate() {
                    if let Some(sw) = arc_val.as_f64() {
                        if let Some(&a) = pts.get(i) {
                            let b_opt = pts.get(i + 1).copied().or_else(|| {
                                if closed && i + 1 == pts.len() {
                                    pts.first().copied()
                                } else {
                                    None
                                }
                            });
                            if let Some(b) = b_opt {
                                extend_bbox_with_arc(a, b, sw, &mut |p| add(p));
                            }
                        }
                    }
                }
            }
        }
        for arr_key in ["fit", "control"] {
            if let Some(arr) = obj.get(arr_key).and_then(Value::as_array) {
                for v in arr {
                    if let Some(p) = read_p2(Some(v)) {
                        add(p);
                    }
                }
            }
        }
        if let Some(c) = read_p2(obj.get("centre")) {
            if let Some(r) = obj
                .get("radius")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
            {
                add([c[0] - r, c[1] - r]);
                add([c[0] + r, c[1] + r]);
            } else if let Some(radii) = read_p2(obj.get("radii")) {
                let rmax = radii[0].abs().max(radii[1].abs());
                if rmax > 0.0 {
                    add([c[0] - rmax, c[1] - rmax]);
                    add([c[0] + rmax, c[1] + rmax]);
                }
            }
        }
    };

    for el in elems.values() {
        let Some(obj) = el.as_object() else {
            continue;
        };
        let cat = obj.get("category").and_then(Value::as_str).unwrap_or("");
        let belongs = obj
            .get("view")
            .and_then(Value::as_str)
            .is_some_and(|v| same_guid(v, draft_guid));
        if !belongs {
            continue;
        }
        match cat {
            "line" => {
                add_curve_obj(obj, &mut add);
            }
            "region" => {
                if let Some(sketch) = obj.get("sketch").and_then(Value::as_array) {
                    for seg in sketch {
                        if let Some(seg_obj) = seg.as_object() {
                            add_curve_obj(seg_obj, &mut add);
                        }
                    }
                }
            }
            "text" => {
                if let Some(leader) = read_p2(obj.get("leader")) {
                    add(leader);
                }
                let Some(at) = read_p2(obj.get("at")) else {
                    continue;
                };
                add(at);

                let raw_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
                let type_name = resolve_lib_name(raw_type, &guid_to_name);
                let tt = project
                    .get("text_types")
                    .and_then(|m| m.get(type_name))
                    .and_then(Value::as_object);

                let size_mm = obj
                    .get("size")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| {
                        tt.and_then(|t| t.get("size"))
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    })
                    .unwrap_or(2.5);
                let width_factor = tt
                    .and_then(|t| t.get("width_factor"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(1.0);
                let letter_spacing = tt
                    .and_then(|t| t.get("letter_spacing"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                let border_pad = if tt
                    .and_then(|t| t.get("border"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    tt.and_then(|t| t.get("border_offset"))
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .unwrap_or(1.0)
                } else {
                    0.0
                };

                let raw_text = obj.get("text").and_then(Value::as_str).unwrap_or("");
                let norm = raw_text.replace("\r\n", "\n").replace('\r', "\n");
                let mut max_w_paper = 0.0_f64;
                let mut line_count = 0usize;
                for line in norm.split('\n') {
                    line_count += 1;
                    let mut adv_sum = 0.0_f64;
                    let mut char_count = 0usize;
                    for ch in line.chars() {
                        adv_sum += approx_char_advance_cap(ch);
                        char_count += 1;
                    }
                    let line_w = (adv_sum * size_mm * width_factor
                        + (char_count.saturating_sub(1) as f64) * letter_spacing)
                        .max(0.0);
                    max_w_paper = max_w_paper.max(line_w);
                }
                let line_count = line_count.max(1);
                // Matches BIMCraft `text::layout` (`LINE_PITCH = 1.6`, descender = `0.3 * size`).
                let text_h_paper = ((line_count - 1) as f64 * 1.6 + 1.3) * size_mm;

                // In BIMCraft `NoteFrame`, `at` is top-left; text extends +X right and -Y down.
                let lx0 = -border_pad * scale;
                let lx1 = (max_w_paper + border_pad) * scale;
                let ly1 = (0.2 * size_mm + border_pad) * scale;
                let ly0 = -(text_h_paper + border_pad) * scale;

                let angle_rad = obj
                    .get("angle")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0)
                    .to_radians();
                let (sin_a, cos_a) = angle_rad.sin_cos();
                for (dx, dy) in [(lx0, ly0), (lx1, ly0), (lx1, ly1), (lx0, ly1)] {
                    add([
                        at[0] + dx * cos_a - dy * sin_a,
                        at[1] + dx * sin_a + dy * cos_a,
                    ]);
                }
            }
            "annotation" => {
                if let Some(at) = read_p2(obj.get("at")) {
                    add(at);
                    let angle_rad = obj
                        .get("angle")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0)
                        .to_radians();
                    let mirrored = obj.get("mirrored").and_then(Value::as_bool).unwrap_or(false);
                    let (sin_a, cos_a) = angle_rad.sin_cos();
                    let raw_fam = obj.get("family").and_then(Value::as_str).unwrap_or("");
                    let fam_name = resolve_lib_name(raw_fam, &guid_to_name);
                    if let Some(fam) = project
                        .get("families")
                        .and_then(|f| f.get(fam_name))
                        .and_then(Value::as_object)
                    {
                        let k = if fam
                            .get("scale_with_view")
                            .and_then(Value::as_bool)
                            .unwrap_or(true)
                        {
                            scale
                        } else {
                            1.0
                        };
                        if let Some(syms) = fam.get("symbols").and_then(Value::as_array) {
                            for sym in syms {
                                if let Some(line_pts) = sym.get("line").and_then(Value::as_array) {
                                    for pt_v in line_pts {
                                        if let Some(q) = read_p2(Some(pt_v)) {
                                            let qy = if mirrored { -q[1] } else { q[1] };
                                            add([
                                                at[0] + (q[0] * cos_a - qy * sin_a) * k,
                                                at[1] + (q[0] * sin_a + qy * cos_a) * k,
                                            ]);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(end_p) = read_p2(obj.get("end")) {
                    add(end_p);
                }
            }
            "dimension" => {
                if let Some(at) = read_p2(obj.get("at")) {
                    add(at);
                }
                if let Some(refs) = obj.get("refs").and_then(Value::as_array) {
                    for r in refs {
                        if let Some(ro) = r.as_object() {
                            for pk in ["point", "at", "start", "end"] {
                                if let Some(p) = read_p2(ro.get(pk)) {
                                    add(p);
                                }
                            }
                        }
                    }
                }
            }
            "spot" | "tag" => {
                if let Some(at) = read_p2(obj.get("at")) {
                    add(at);
                }
                if let Some(end_p) = read_p2(obj.get("end")) {
                    add(end_p);
                }
            }
            _ => {}
        }
    }

    if !any {
        return None;
    }
    if max_x - min_x < 1.0 {
        let mid = 0.5 * (min_x + max_x);
        min_x = mid - 0.5;
        max_x = mid + 0.5;
    }
    if max_y - min_y < 1.0 {
        let mid = 0.5 * (min_y + max_y);
        min_y = mid - 0.5;
        max_y = mid + 0.5;
    }
    if min_x.is_finite()
        && min_y.is_finite()
        && max_x.is_finite()
        && max_y.is_finite()
        && min_x < max_x - 1e-3
        && min_y < max_y - 1e-3
    {
        Some([[min_x, min_y], [max_x, max_y]])
    } else {
        None
    }
}
