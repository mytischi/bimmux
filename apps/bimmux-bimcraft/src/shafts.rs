//! BIMCraft `shaft` cutting for floors, ceilings, roofs, and toposolids (ARC-164).
//!
//! Matches BIMCraft's `Model::less_shafts` vertical-overlap semantics (`TOL = 1.0 mm`):
//! a shaft cuts every horizontal/sloped slab whose Z-span strictly overlaps the shaft's
//! `[bottom_z, top_z]` by more than `1.0 mm`, subtracting the shaft's plan footprint
//! (minus any `shaft.openings`) using pure-Rust 2D polygon booleans (`i_overlay`).

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay::ContourDirection;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::core::solver::Solver;
use i_overlay::float::overlay::{FloatOverlay, OverlayOptions};
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Matches BIMCraft `crate::model::TOL` (1.0 mm).
pub const BIMCRAFT_TOL_MM: f64 = 1.0;

/// Minimum contour area (mm^2) retained after boolean operations (matches BIMCraft's `> 1.0`).
const MIN_AREA_MM2: f64 = 1.0;

/// Minimum edge length (mm) kept in cleaned Revit-compatible sketch loops.
const MIN_EDGE_MM: f64 = 0.5;

/// A collected BIMCraft shaft ready for vertical overlap testing and 2D subtraction.
#[derive(Clone, Debug)]
pub struct ShaftInfo {
    pub guid: String,
    /// Shaft bottom elevation in internal project mm (before `origin_shift[2]`).
    pub bottom_z: f64,
    /// Shaft top elevation in internal project mm (before `origin_shift[2]`).
    pub top_z: f64,
    /// Original outer boundary in shifted XY coordinates (used for sloped-plane Z evaluation).
    pub boundary_xy: Vec<[f64; 2]>,
    /// Effective 2D cut shapes (`boundary \ openings`) in shifted XY coordinates.
    /// Each shape is `[outer_ccw, hole_cw_1, ...]`.
    pub cut_shapes: Vec<Vec<Vec<[f64; 2]>>>,
    /// `[min_x, min_y, max_x, max_y]` in shifted XY coordinates.
    pub plan_bbox: [f64; 4],
}

/// Vertical Z-extent of a slab for shaft intersection testing (in internal project mm).
#[derive(Clone, Copy, Debug)]
pub enum SlabZSpec {
    /// Horizontal slab spanning `[bottom_z, top_z]`.
    Flat { bottom_z: f64, top_z: f64 },
    /// Sloped plane `bottom(x, y) = z0 + gx * x + gy * y` with plumb thickness `rise`.
    /// Coordinates `(x, y)` must match `ShaftInfo::boundary_xy` (shifted XY frame).
    SlopedPlane { z0: f64, gx: f64, gy: f64, rise: f64 },
}

impl SlabZSpec {
    /// Returns true iff `sh` cuts this slab according to BIMCraft `Model::less_shafts`:
    /// `lo < sh.top_z - TOL && hi + rise > sh.bottom_z + TOL`.
    pub fn overlaps_shaft(&self, sh: &ShaftInfo) -> bool {
        if sh.top_z <= sh.bottom_z + 1e-6 {
            return false;
        }
        match *self {
            SlabZSpec::Flat { bottom_z, top_z } => {
                bottom_z < sh.top_z - BIMCRAFT_TOL_MM && top_z > sh.bottom_z + BIMCRAFT_TOL_MM
            }
            SlabZSpec::SlopedPlane { z0, gx, gy, rise } => {
                let mut lo = f64::INFINITY;
                let mut hi = f64::NEG_INFINITY;
                for &[x, y] in &sh.boundary_xy {
                    let z = z0 + gx * x + gy * y;
                    lo = lo.min(z);
                    hi = hi.max(z);
                }
                if !(lo.is_finite() && hi.is_finite()) {
                    return false;
                }
                lo < sh.top_z - BIMCRAFT_TOL_MM && (hi + rise) > sh.bottom_z + BIMCRAFT_TOL_MM
            }
        }
    }
}

/// One valid closed slab piece resulting from shaft subtraction.
#[derive(Clone, Debug)]
pub struct CutSlabPart {
    /// Counter-clockwise outer boundary ring.
    pub boundary: Vec<[f64; 2]>,
    /// Clockwise inner opening rings (disjoint from outer boundary and from each other).
    pub openings: Vec<Vec<[f64; 2]>>,
}

/// Outcome of cutting a slab by all applicable shafts.
#[derive(Clone, Debug)]
pub enum SlabCutResult {
    /// No shaft overlapped this slab in height and plan area.
    Unchanged,
    /// At least one shaft cut this slab. `parts` may be empty (fully removed),
    /// length 1 (notched/holed), or length >= 2 (split into disjoint slabs).
    Cut {
        parts: Vec<CutSlabPart>,
        shaft_guids: Vec<String>,
        had_touching_loops: bool,
    },
}

fn overlay_opts() -> OverlayOptions<f64, i64> {
    let mut opts = OverlayOptions::<f64, i64>::default();
    opts.output_direction = ContourDirection::CounterClockwise;
    opts.preserve_input_collinear = false;
    opts.preserve_output_collinear = false;
    opts.min_output_area = MIN_AREA_MM2;
    opts.ogc = false;
    opts.clean_result = true;
    opts
}

pub fn signed_area_2d(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut acc = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        acc += a[0] * b[1] - b[0] * a[1];
    }
    0.5 * acc
}

pub fn ensure_ccw(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut v = clean_ring(pts);
    if signed_area_2d(&v) < 0.0 {
        v.reverse();
    }
    v
}

pub fn ensure_cw(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut v = clean_ring(pts);
    if signed_area_2d(&v) > 0.0 {
        v.reverse();
    }
    v
}

fn clean_ring(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut out: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if !(p[0].is_finite() && p[1].is_finite()) {
            continue;
        }
        if let Some(&prev) = out.last() {
            if (p[0] - prev[0]).hypot(p[1] - prev[1]) < MIN_EDGE_MM {
                continue;
            }
        }
        out.push(p);
    }
    while out.len() >= 2 {
        let first = out[0];
        let last = *out.last().unwrap();
        if (first[0] - last[0]).hypot(first[1] - last[1]) < MIN_EDGE_MM {
            out.pop();
        } else {
            break;
        }
    }
    // Remove collinear consecutive vertices so Revit sketches stay clean.
    let mut changed = true;
    while changed && out.len() >= 3 {
        changed = false;
        let n = out.len();
        for i in 0..n {
            let prev = out[(i + n - 1) % n];
            let curr = out[i];
            let next = out[(i + 1) % n];
            let ux = curr[0] - prev[0];
            let uy = curr[1] - prev[1];
            let vx = next[0] - curr[0];
            let vy = next[1] - curr[1];
            let u_len = ux.hypot(uy);
            let v_len = vx.hypot(vy);
            if u_len < MIN_EDGE_MM || v_len < MIN_EDGE_MM {
                out.remove(i);
                changed = true;
                break;
            }
            let cross = (ux * vy - uy * vx).abs();
            let dot = ux * vx + uy * vy;
            // Distance from `curr` to line `prev->next` < 1e-4 mm and moving forward
            if dot > 0.0 && cross / (u_len * v_len) < 1e-7 {
                out.remove(i);
                changed = true;
                break;
            }
        }
    }
    out
}

fn ring_bbox(pts: &[[f64; 2]]) -> [f64; 4] {
    let mut mn_x = f64::INFINITY;
    let mut mn_y = f64::INFINITY;
    let mut mx_x = f64::NEG_INFINITY;
    let mut mx_y = f64::NEG_INFINITY;
    for &[x, y] in pts {
        mn_x = mn_x.min(x);
        mn_y = mn_y.min(y);
        mx_x = mx_x.max(x);
        mx_y = mx_y.max(y);
    }
    [mn_x, mn_y, mx_x, mx_y]
}

fn bboxes_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    !(a[2] < b[0] - 1e-3 || a[0] > b[2] + 1e-3 || a[3] < b[1] - 1e-3 || a[1] > b[3] + 1e-3)
}

fn shapes_area(shapes: &[Vec<Vec<[f64; 2]>>]) -> f64 {
    let mut total = 0.0;
    for shape in shapes {
        if let Some((outer, holes)) = shape.split_first() {
            total += signed_area_2d(outer).abs();
            for h in holes {
                total -= signed_area_2d(h).abs();
            }
        }
    }
    total.max(0.0)
}

fn parse_pt2(val: &Value) -> Option<[f64; 2]> {
    let arr = val.as_array()?;
    if arr.len() >= 2 {
        let x = arr[0].as_f64()?;
        let y = arr[1].as_f64()?;
        if x.is_finite() && y.is_finite() {
            return Some([x, y]);
        }
    }
    None
}

fn parse_ring_shifted(arr: &[Value], shift: [f64; 2]) -> Vec<[f64; 2]> {
    arr.iter()
        .filter_map(parse_pt2)
        .map(|p| [p[0] - shift[0], p[1] - shift[1]])
        .collect()
}

/// Subtract `holes` from `outer` using `i_overlay` (`i64`, `FillRule::NonZero`).
fn subtract_rings(outer: &[[f64; 2]], holes: &[Vec<[f64; 2]>]) -> Vec<Vec<Vec<[f64; 2]>>> {
    let outer_ccw = ensure_ccw(outer);
    if outer_ccw.len() < 3 || signed_area_2d(&outer_ccw).abs() < MIN_AREA_MM2 {
        return Vec::new();
    }
    let mut region: Vec<Vec<Vec<[f64; 2]>>> = vec![vec![outer_ccw]];
    let clip_ccw: Vec<Vec<[f64; 2]>> = holes
        .iter()
        .map(|h| ensure_ccw(h))
        .filter(|h| h.len() >= 3 && signed_area_2d(h).abs() >= MIN_AREA_MM2)
        .collect();
    if !clip_ccw.is_empty() {
        let mut ov = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip_custom(
            &region,
            &clip_ccw,
            overlay_opts(),
            Solver::AUTO,
        );
        region = ov.overlay(OverlayRule::Difference, FillRule::NonZero);
    }
    region
}

/// Collect all valid `shaft` elements from a BIMCraft project's sorted element entries.
/// `level_elev_by_guid` maps level GUID -> internal elevation (mm).
pub fn collect_shafts(
    sorted_entries: &[(&String, &Value)],
    level_elev_by_guid: &HashMap<String, f64>,
    default_level_elev: f64,
    origin_shift_xy: [f64; 2],
) -> Vec<ShaftInfo> {
    let mut shafts = Vec::new();
    for (_id_str, el) in sorted_entries {
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if cat != "shaft" {
            continue;
        }
        let Some(bnd_arr) = el.get("boundary").and_then(Value::as_array) else {
            continue;
        };
        let boundary_xy = ensure_ccw(&parse_ring_shifted(bnd_arr, origin_shift_xy));
        if boundary_xy.len() < 3 || signed_area_2d(&boundary_xy).abs() < MIN_AREA_MM2 {
            continue;
        }
        let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
        let lvl_elev = level_elev_by_guid
            .get(lvl_guid)
            .copied()
            .unwrap_or(default_level_elev);
        let base_offset = el
            .get("base_offset")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let height = el.get("height").and_then(Value::as_f64).unwrap_or(0.0);
        let bottom_z = lvl_elev + base_offset;
        let top_z = el
            .get("top_level")
            .and_then(Value::as_str)
            .and_then(|g| level_elev_by_guid.get(g).copied())
            .unwrap_or(bottom_z + height);
        if !(bottom_z.is_finite() && top_z.is_finite()) || top_z <= bottom_z + 1e-6 {
            continue;
        }

        let openings: Vec<Vec<[f64; 2]>> = el
            .get("openings")
            .and_then(Value::as_array)
            .map(|ops| {
                ops.iter()
                    .filter_map(Value::as_array)
                    .map(|a| parse_ring_shifted(a, origin_shift_xy))
                    .filter(|r| r.len() >= 3)
                    .collect()
            })
            .unwrap_or_default();

        let cut_shapes = subtract_rings(&boundary_xy, &openings);
        if cut_shapes.is_empty() {
            continue;
        }
        let plan_bbox = ring_bbox(&boundary_xy);
        let guid = el
            .get("guid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        shafts.push(ShaftInfo {
            guid,
            bottom_z,
            top_z,
            boundary_xy,
            cut_shapes,
            plan_bbox,
        });
    }
    shafts
}

/// Build the vertical Z-span specification of a BIMCraft `floor`, `ceiling`, or `roof`.
pub fn slab_z_spec_from_bimc(
    cat: &str,
    el: &Value,
    lvl_elev: f64,
    offset: f64,
    thickness: f64,
    boundary_xy: &[[f64; 2]],
    origin_shift_xy: [f64; 2],
) -> SlabZSpec {
    let t = thickness.max(0.0);
    match cat {
        "floor" => {
            let top_ref = lvl_elev + offset;
            let slope = el.get("slope").and_then(Value::as_f64).unwrap_or(0.0);
            if slope.abs() > 1e-6 {
                if let Some(arr) = el.get("arrow").and_then(Value::as_array) {
                    if arr.len() == 2 {
                        if let (Some(tail_raw), Some(head_raw)) =
                            (parse_pt2(&arr[0]), parse_pt2(&arr[1]))
                        {
                            let tail = [
                                tail_raw[0] - origin_shift_xy[0],
                                tail_raw[1] - origin_shift_xy[1],
                            ];
                            let head = [
                                head_raw[0] - origin_shift_xy[0],
                                head_raw[1] - origin_shift_xy[1],
                            ];
                            let dx = head[0] - tail[0];
                            let dy = head[1] - tail[1];
                            let len = dx.hypot(dy);
                            if len > 1e-6 {
                                let rad = slope.to_radians();
                                let tan_s = rad.tan();
                                let cos_s = rad.cos().abs().max(1e-6);
                                let gx = (dx / len) * tan_s;
                                let gy = (dy / len) * tan_s;
                                let depth = t / cos_s;
                                let z0_top = top_ref - (gx * tail[0] + gy * tail[1]);
                                return SlabZSpec::SlopedPlane {
                                    z0: z0_top - depth,
                                    gx,
                                    gy,
                                    rise: depth,
                                };
                            }
                        }
                    }
                }
            }
            SlabZSpec::Flat {
                bottom_z: top_ref - t,
                top_z: top_ref,
            }
        }
        "ceiling" => {
            let bottom_z = lvl_elev + offset;
            SlabZSpec::Flat {
                bottom_z,
                top_z: bottom_z + t,
            }
        }
        "roof" => {
            let bottom_z = lvl_elev + offset;
            let slope = el.get("slope").and_then(Value::as_f64).unwrap_or(0.0);
            if slope > 1e-6 && slope < 89.0 && !boundary_xy.is_empty() {
                let bb = ring_bbox(boundary_xy);
                let half_span = 0.5 * (bb[2] - bb[0]).min(bb[3] - bb[1]).max(0.0);
                let rad = slope.to_radians();
                let rise = t / rad.cos().max(1e-6) + half_span * rad.tan();
                SlabZSpec::Flat {
                    bottom_z,
                    top_z: bottom_z + rise,
                }
            } else {
                SlabZSpec::Flat {
                    bottom_z,
                    top_z: bottom_z + t,
                }
            }
        }
        _ => {
            let top_ref = lvl_elev + offset;
            SlabZSpec::Flat {
                bottom_z: top_ref - t,
                top_z: top_ref,
            }
        }
    }
}

/// Detect whether any two loops in `part` share a vertex or edge (which Revit sketches reject).
fn loops_touch(outer: &[[f64; 2]], holes: &[Vec<[f64; 2]>]) -> bool {
    if holes.is_empty() {
        return false;
    }
    let eps = 0.25;
    let pt_near_ring = |p: [f64; 2], ring: &[[f64; 2]]| -> bool {
        for i in 0..ring.len() {
            let a = ring[i];
            let b = ring[(i + 1) % ring.len()];
            if point_to_segment_dist(p, a, b) <= eps {
                return true;
            }
        }
        false
    };
    for (hi, h) in holes.iter().enumerate() {
        if h.iter().any(|&p| pt_near_ring(p, outer)) || outer.iter().any(|&p| pt_near_ring(p, h)) {
            return true;
        }
        for other in holes.iter().skip(hi + 1) {
            if h.iter().any(|&p| pt_near_ring(p, other))
                || other.iter().any(|&p| pt_near_ring(p, h))
            {
                return true;
            }
        }
    }
    false
}

fn point_to_segment_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let len_sq = abx * abx + aby * aby;
    if len_sq < 1e-12 {
        return (p[0] - a[0]).hypot(p[1] - a[1]);
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / len_sq).clamp(0.0, 1.0);
    let qx = a[0] + t * abx;
    let qy = a[1] + t * aby;
    (p[0] - qx).hypot(p[1] - qy)
}

/// Subtract all overlapping shafts from a slab's outer boundary and existing sketch openings.
pub fn cut_slab_by_shafts(
    outer: &[[f64; 2]],
    existing_openings: &[Vec<[f64; 2]>],
    slab_z: SlabZSpec,
    shafts: &[ShaftInfo],
) -> SlabCutResult {
    if shafts.is_empty() || outer.len() < 3 {
        return SlabCutResult::Unchanged;
    }
    let slab_bb = ring_bbox(outer);
    let applicable: Vec<&ShaftInfo> = shafts
        .iter()
        .filter(|sh| bboxes_overlap(slab_bb, sh.plan_bbox) && slab_z.overlaps_shaft(sh))
        .collect();
    if applicable.is_empty() {
        return SlabCutResult::Unchanged;
    }

    let mut region = subtract_rings(outer, existing_openings);
    if region.is_empty() {
        return SlabCutResult::Unchanged;
    }

    let mut applied_guids: Vec<String> = Vec::new();
    for sh in applicable {
        let before = shapes_area(&region);
        if before < MIN_AREA_MM2 {
            break;
        }
        let mut ov = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip_custom(
            &region,
            &sh.cut_shapes,
            overlay_opts(),
            Solver::AUTO,
        );
        let next = ov.overlay(OverlayRule::Difference, FillRule::NonZero);
        let after = shapes_area(&next);
        if after < before - MIN_AREA_MM2 {
            applied_guids.push(sh.guid.clone());
            region = next;
        }
    }

    if applied_guids.is_empty() {
        return SlabCutResult::Unchanged;
    }

    let mut parts: Vec<CutSlabPart> = Vec::with_capacity(region.len());
    let mut had_touching_loops = false;
    for shape in region {
        let Some((raw_outer, raw_holes)) = shape.split_first() else {
            continue;
        };
        let bnd = ensure_ccw(raw_outer);
        if bnd.len() < 3 || signed_area_2d(&bnd).abs() < MIN_AREA_MM2 {
            continue;
        }
        let mut holes: Vec<Vec<[f64; 2]>> = Vec::new();
        for h in raw_holes {
            let hc = ensure_cw(h);
            if hc.len() >= 3 && signed_area_2d(&hc).abs() >= MIN_AREA_MM2 {
                holes.push(hc);
            }
        }
        if loops_touch(&bnd, &holes) {
            had_touching_loops = true;
        }
        parts.push(CutSlabPart {
            boundary: bnd,
            openings: holes,
        });
    }

    // Deterministic ordering of split pieces (largest area first, then min-x, min-y)
    parts.sort_by(|a, b| {
        let aa = signed_area_2d(&a.boundary).abs();
        let ba = signed_area_2d(&b.boundary).abs();
        ba.total_cmp(&aa).then_with(|| {
            let abb = ring_bbox(&a.boundary);
            let bbb = ring_bbox(&b.boundary);
            abb[0].total_cmp(&bbb[0]).then_with(|| abb[1].total_cmp(&bbb[1]))
        })
    });

    SlabCutResult::Cut {
        parts,
        shaft_guids: applied_guids,
        had_touching_loops,
    }
}

/// Emit diagnostics for split, removed, or vertex-touching shaft-cut slabs.
pub fn push_shaft_cut_diagnostics(
    diagnostics_out: &mut Vec<Value>,
    cat: &str,
    id_str: &str,
    sync_key: &str,
    parts_len: usize,
    had_touching_loops: bool,
    shaft_guids: &[String],
) {
    if parts_len == 0 {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_SHAFT_REMOVED_SLAB",
            "message": format!(
                "{} '{}' (bimcraft_id: {}) was completely removed by overlapping shaft(s) and omitted from IR.",
                cat, sync_key, id_str
            ),
            "metrics": {
                "category": cat,
                "sync_key": sync_key,
                "bimcraft_id": id_str,
                "shaft_guids": shaft_guids
            }
        }));
    } else if parts_len > 1 {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_SHAFT_SPLIT_SLAB",
            "message": format!(
                "{} '{}' (bimcraft_id: {}) was split into {} disjoint parts by overlapping shaft(s); emitted as separate IR elements sharing bimcraft_guid.",
                cat, sync_key, id_str, parts_len
            ),
            "metrics": {
                "category": cat,
                "sync_key": sync_key,
                "bimcraft_id": id_str,
                "parts": parts_len,
                "shaft_guids": shaft_guids
            }
        }));
    }
    if had_touching_loops {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_SHAFT_TOUCHING_LOOPS",
            "message": format!(
                "{} '{}' (bimcraft_id: {}) has a shaft-cut loop touching another loop at a point; Revit sketches may reject vertex-touching loops.",
                cat, sync_key, id_str
            ),
            "metrics": {
                "category": cat,
                "sync_key": sync_key,
                "bimcraft_id": id_str,
                "shaft_guids": shaft_guids
            }
        }));
    }
}

/// Symmetric difference area (mm^2) between two multi-part 2D slab regions.
/// Used by `bimcraft write --base` to detect whether an IR slab is still geometrically
/// identical to the shaft-cut base slab (preserving live shafts without doubling cuts).
pub fn symmetric_diff_area_mm2(
    parts_a: &[CutSlabPart],
    parts_b: &[CutSlabPart],
) -> f64 {
    let to_shapes = |parts: &[CutSlabPart]| -> Vec<Vec<Vec<[f64; 2]>>> {
        let mut out = Vec::new();
        for p in parts {
            out.extend(subtract_rings(&p.boundary, &p.openings));
        }
        out
    };
    let a = to_shapes(parts_a);
    let b = to_shapes(parts_b);
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    if a.is_empty() {
        return shapes_area(&b);
    }
    if b.is_empty() {
        return shapes_area(&a);
    }
    let mut ov = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip_custom(
        &a,
        &b,
        overlay_opts(),
        Solver::AUTO,
    );
    let xor = ov.overlay(OverlayRule::Xor, FillRule::NonZero);
    shapes_area(&xor)
}

/// Filter out IR slab openings that are already completely covered by live shafts in `--base`,
/// preventing duplicate opening + shaft cuts when a shaft-cut slab was edited in Revit.
pub fn filter_openings_covered_by_shafts(
    openings: &[Vec<[f64; 2]>],
    slab_z: SlabZSpec,
    shafts: &[ShaftInfo],
) -> Vec<Vec<[f64; 2]>> {
    let active_cuts: Vec<Vec<Vec<[f64; 2]>>> = shafts
        .iter()
        .filter(|sh| slab_z.overlaps_shaft(sh))
        .flat_map(|sh| sh.cut_shapes.iter().cloned())
        .collect();
    if active_cuts.is_empty() {
        return openings.to_vec();
    }
    let mut kept = Vec::new();
    for op in openings {
        let op_ccw = ensure_ccw(op);
        if op_ccw.len() < 3 || signed_area_2d(&op_ccw).abs() < MIN_AREA_MM2 {
            continue;
        }
        let op_shape = vec![vec![op_ccw]];
        let mut ov = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip_custom(
            &op_shape,
            &active_cuts,
            overlay_opts(),
            Solver::AUTO,
        );
        let remaining = ov.overlay(OverlayRule::Difference, FillRule::NonZero);
        if shapes_area(&remaining) > MIN_AREA_MM2 {
            kept.push(op.clone());
        }
    }
    kept
}

/// Extract a slab type thickness table `(kind_lower, name_or_guid) -> thickness_mm` from `.bimc` root.
pub fn build_slab_thickness_map(root: &Map<String, Value>) -> HashMap<(String, String), f64> {
    let mut out: HashMap<(String, String), f64> = HashMap::new();
    let Some(types_obj) = root.get("types").and_then(Value::as_object) else {
        return out;
    };
    for kind in ["floor", "roof", "ceiling", "toposolid"] {
        let Some(kind_map) = types_obj.get(kind).and_then(Value::as_object) else {
            continue;
        };
        for (t_name, t_val) in kind_map {
            let mut th = t_val.get("thickness").and_then(Value::as_f64).unwrap_or(0.0);
            if th <= 0.0 {
                if let Some(layers) = t_val.get("layers").and_then(Value::as_array) {
                    th = layers
                        .iter()
                        .filter_map(|l| l.get("thickness").and_then(Value::as_f64))
                        .filter(|v| *v > 0.0)
                        .sum();
                }
            }
            if th > 0.0 {
                out.insert((kind.to_string(), t_name.clone()), th);
                if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
                    out.insert((kind.to_string(), g.to_string()), th);
                }
            }
        }
    }
    out
}

/// Resolve slab thickness from `slab_type_thick_mm` using either library GUID or type name.
pub fn resolve_bimc_slab_thickness(
    slab_type_thick_mm: &HashMap<(String, String), f64>,
    guid_to_name: &HashMap<String, String>,
    kind: &str,
    type_ref: &str,
) -> f64 {
    if let Some(&t) = slab_type_thick_mm.get(&(kind.to_string(), type_ref.to_string())) {
        return t;
    }
    if let Some(name) = guid_to_name.get(type_ref) {
        if let Some(&t) = slab_type_thick_mm.get(&(kind.to_string(), name.clone())) {
            return t;
        }
    }
    0.0
}

/// Strip a `/part_<N>` suffix emitted when a shaft split a slab into disjoint pieces.
pub fn strip_split_part_suffix(sync_key: &str) -> &str {
    if let Some((base, suffix)) = sync_key.rsplit_once("/part_") {
        if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
            return base;
        }
    }
    sync_key
}

/// Index of a slab part emitted by the reader when a shaft split the slab (`0` = the part that keeps the slab record).
pub fn split_part_index(el: &Value) -> Option<u64> {
    el.get("extensions")?.get("bimcraft_split_part")?.as_u64()
}

fn bimcraft_guid(el: &Value) -> Option<&str> {
    el.get("extensions")
        .and_then(|x| x.get("bimcraft_guid"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// After a split slab was saved as separate records, a new shaft may split one of them again. Move the keys of the
/// new parts past the keys that are already taken.
pub fn dedupe_split_part_keys(elements: &mut [Value]) {
    fn key(el: &Value) -> Option<String> {
        el.get("sync_key").and_then(Value::as_str).map(str::to_string)
    }
    let is_new_part = |el: &Value| split_part_index(el).is_some_and(|i| i > 0);
    if !elements.iter().any(is_new_part) {
        return;
    }
    let mut taken: HashSet<String> = elements.iter().filter(|e| !is_new_part(e)).filter_map(key).collect();
    for el in elements.iter_mut().filter(|e| is_new_part(e)) {
        let Some(sk) = key(el) else { continue };
        let base = strip_split_part_suffix(&sk);
        let mut free = sk.clone();
        let mut n = split_part_index(el).unwrap_or(1) + 1;
        while !taken.insert(free.clone()) {
            n += 1;
            free = format!("{}/part_{}", base, n);
        }
        if free != sk {
            el["sync_key"] = Value::String(free);
        }
    }
}

/// The first part of a split slab keeps the record of the slab. When the IR no longer has that part, the first
/// remaining one takes its place: otherwise the uncut slab would stay in the file under the remaining parts.
/// Parts of a base slab that are absent from the IR are reported.
pub fn promote_split_parts<'a>(
    ir_elements: &'a [Value],
    base_id_by_guid: &HashMap<String, String>,
    diagnostics: &mut Vec<Value>,
) -> Cow<'a, [Value]> {
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, el) in ir_elements.iter().enumerate() {
        if let (Some(g), Some(_)) = (bimcraft_guid(el), split_part_index(el)) {
            groups.entry(g).or_default().push(i);
        }
    }
    let mut promoted: Vec<usize> = Vec::new();
    for (guid, idxs) in &groups {
        if idxs.iter().all(|&i| split_part_index(&ir_elements[i]) != Some(0)) {
            promoted.push(idxs[0]);
        }
        let first = &ir_elements[idxs[0]];
        let total = first
            .get("extensions")
            .and_then(|x| x.get("bimcraft_split_count"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        if idxs.len() < total && base_id_by_guid.contains_key(*guid) {
            let sk = first.get("sync_key").and_then(Value::as_str).unwrap_or("");
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_WRITE_SPLIT_PARTS_MISSING",
                "message": format!(
                    "Slab '{}' is split by a shaft into {} parts, but the input has {}: the absent parts are removed from the slab.",
                    strip_split_part_suffix(sk), total, idxs.len()
                ),
                "metrics": { "sync_key": sk, "bimcraft_guid": guid, "parts": idxs.len(), "expected_parts": total }
            }));
        }
    }
    if promoted.is_empty() {
        return Cow::Borrowed(ir_elements);
    }
    let mut owned = ir_elements.to_vec();
    for i in promoted {
        owned[i]["extensions"]["bimcraft_split_part"] = json!(0);
    }
    Cow::Owned(owned)
}

/// Record of the base file an IR slab belongs to: its own one, or the slab it was cut from.
pub struct SlabRecordRef {
    pub id: String,
    /// The record carries the `sync_key` of the element itself, so the element is not a part of another slab.
    pub own: bool,
}

pub fn find_slab_record(
    el: &Value,
    sk: &str,
    by_sync_key: &HashMap<String, String>,
    by_guid: &crate::guids::GuidIndex,
) -> Option<SlabRecordRef> {
    if let Some(id) = by_sync_key.get(sk) {
        return Some(SlabRecordRef { id: id.clone(), own: true });
    }
    bimcraft_guid(el)
        .and_then(|g| by_guid.get(g))
        // A copy of a slab has the GUID of the slab too, but is not cut from it.
        .filter(|id| split_part_index(el).is_some() || by_guid.is_id_free(id, sk))
        .or_else(|| by_sync_key.get(strip_split_part_suffix(sk)))
        .map(|id| SlabRecordRef { id: id.clone(), own: false })
}

/// Start of a new record for a part cut off from `base`: everything the IR does not carry, without the identity,
/// the outline and the parameters of the base slab.
pub fn seed_split_part_record(base: &Map<String, Value>) -> Map<String, Value> {
    let mut rec = base.clone();
    for key in ["guid", "boundary", "openings", "shape", "params"] {
        rec.remove(key);
    }
    rec
}

/// Terrain records of the base file with the elevation of their flat top, by GUID.
fn base_terrains_by_guid(project: &Map<String, Value>) -> HashMap<&str, (&Map<String, Value>, f64)> {
    let records = || project.get("elements").and_then(Value::as_object).into_iter().flat_map(|m| m.values());
    let of = |rec: &Value, cat: &str| rec.get("category").and_then(Value::as_str) == Some(cat);
    let num = |rec: &Value, key: &str| rec.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    records()
        .filter(|r| of(r, "toposolid"))
        .filter_map(|r| {
            let level = r.get("level").and_then(Value::as_str);
            let elevation = records()
                .find(|l| of(l, "level") && l.get("guid").and_then(Value::as_str) == level)
                .map_or(0.0, |l| num(l, "elevation"));
            Some((r.get("guid")?.as_str()?, (r.as_object()?, elevation + num(r, "offset"))))
        })
        .collect()
}

/// Properties that must agree in all parts before they can share one slab record.
fn shared_slab_props(el: &Value) -> Vec<Value> {
    [
        "type_name",
        "level",
        "offset",
        "structural",
        "slope_deg",
        "edge_slopes",
        "material",
        "parameters",
    ]
    .iter()
    .map(|k| el.get(*k).cloned().unwrap_or(Value::Null))
    .collect()
}

/// Build `ShaftInfo` list from a `.bimc` project object (used in `bimcraft write --base`).
pub fn collect_base_shafts_from_project(project: &Map<String, Value>) -> Vec<ShaftInfo> {
    let Some(elems) = project.get("elements").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut level_elev_by_guid: HashMap<String, f64> = HashMap::new();
    let mut default_elev = 0.0;
    let mut has_default = false;
    for el in elems.values() {
        if el.get("category").and_then(Value::as_str) == Some("level") {
            if let (Some(g), Some(elev)) = (
                el.get("guid").and_then(Value::as_str),
                el.get("elevation").and_then(Value::as_f64),
            ) {
                if !has_default {
                    default_elev = elev;
                    has_default = true;
                }
                level_elev_by_guid.insert(g.to_string(), elev);
            }
        }
    }
    let entries: Vec<(&String, &Value)> = elems.iter().collect();
    collect_shafts(&entries, &level_elev_by_guid, default_elev, [0.0, 0.0])
}

/// Extract base slab `(boundary, openings)` from an existing `.bimc` element record.
pub fn extract_base_slab_geometry(rec: &Map<String, Value>) -> Option<CutSlabPart> {
    let bnd = rec
        .get("boundary")
        .and_then(Value::as_array)
        .map(|a| parse_ring_shifted(a, [0.0, 0.0]))?;
    if bnd.len() < 3 {
        return None;
    }
    let ops: Vec<Vec<[f64; 2]>> = rec
        .get("openings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_array)
                .map(|a| parse_ring_shifted(a, [0.0, 0.0]))
                .filter(|r| r.len() >= 3)
                .collect()
        })
        .unwrap_or_default();
    Some(CutSlabPart {
        boundary: bnd,
        openings: ops,
    })
}

/// Decision made by `WriteBaseShaftContext` when writing an IR slab into a `.bimc` project.
pub enum SlabWriteAction {
    /// Skip writing a secondary `/part_N` element because the base slab + live shafts already match.
    SkipSecondarySplitPart,
    /// Preserve the base slab's uncut `boundary`, `openings`, and `sketch` (live shafts stay active).
    PreserveBaseGeometry,
    /// Write updated `boundary` and `openings` (filtering out holes already covered by live shafts).
    WriteGeometry {
        boundary: Vec<[f64; 2]>,
        openings: Vec<Vec<[f64; 2]>>,
    },
}

/// Context built once from `--base` during `bimcraft write` so shaft-cut slabs round-trip cleanly
/// without losing cuts (no `--base`) or doubling cuts (`--base` with live shafts).
pub struct WriteBaseShaftContext {
    pub base_shafts: Vec<ShaftInfo>,
    pub slab_thick_mm: HashMap<(String, String), f64>,
    pub guid_to_name: HashMap<String, String>,
    pub ir_parts_by_group: HashMap<String, Vec<CutSlabPart>>,
    /// Groups that no longer fit the base record although their outlines do: parts got different types, levels or
    /// parameters, or the terrain got other heights.
    edited_groups: HashSet<String>,
}

impl WriteBaseShaftContext {
    pub fn from_project(
        project: &Map<String, Value>,
        ir_elements: &[Value],
        unit_scale: f64,
        curve_loop_to_pts2: fn(Option<&Value>, f64) -> Vec<[f64; 2]>,
    ) -> Self {
        let base_shafts = collect_base_shafts_from_project(project);
        let slab_thick_mm = build_slab_thickness_map(project);
        let mut guid_to_name: HashMap<String, String> = HashMap::new();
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
        let mut ir_parts_by_group: HashMap<String, Vec<CutSlabPart>> = HashMap::new();
        let mut group_props: HashMap<String, Vec<Value>> = HashMap::new();
        let mut edited_groups: HashSet<String> = HashSet::new();
        let base_terrains = base_terrains_by_guid(project);
        if !base_shafts.is_empty() {
            for el in ir_elements {
                let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
                if !matches!(kind, "floor" | "roof" | "ceiling" | "toposolid") {
                    continue;
                }
                let bnd = curve_loop_to_pts2(el.get("boundary"), unit_scale);
                if bnd.len() < 3 {
                    continue;
                }
                let ops = extract_ir_openings(el, unit_scale, curve_loop_to_pts2);
                let part = CutSlabPart {
                    boundary: bnd,
                    openings: ops,
                };
                let group_keys = [
                    bimcraft_guid(el).map(|g| format!("guid:{}", g)),
                    el.get("sync_key")
                        .and_then(Value::as_str)
                        .map(|sk| format!("sk:{}", strip_split_part_suffix(sk))),
                ];
                let props = shared_slab_props(el);
                let new_heights = kind == "toposolid"
                    && bimcraft_guid(el).and_then(|g| base_terrains.get(g)).is_some_and(|(rec, z_flat)| {
                        crate::toposolid::heights_differ(el, &part, unit_scale, rec, *z_flat)
                    });
                for key in group_keys.into_iter().flatten() {
                    if new_heights {
                        edited_groups.insert(key.clone());
                    }
                    if group_props.entry(key.clone()).or_insert_with(|| props.clone()) != &props {
                        edited_groups.insert(key.clone());
                    }
                    ir_parts_by_group.entry(key).or_default().push(part.clone());
                }
            }
        }
        Self {
            base_shafts,
            slab_thick_mm,
            guid_to_name,
            ir_parts_by_group,
            edited_groups,
        }
    }

    pub fn is_secondary_split_part(el: &Value, sk: &str) -> bool {
        split_part_index(el).map_or(strip_split_part_suffix(sk) != sk, |idx| idx > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_slab_write(
        &self,
        kind: &str,
        el: &Value,
        existing_rec: Option<&Map<String, Value>>,
        own_record: bool,
        sk: &str,
        pts: Vec<[f64; 2]>,
        ir_openings: Vec<Vec<[f64; 2]>>,
        lvl_elev: f64,
        offset: f64,
    ) -> SlabWriteAction {
        if self.base_shafts.is_empty() {
            return SlabWriteAction::WriteGeometry {
                boundary: pts,
                openings: ir_openings,
            };
        }

        let Some(base_rec) = existing_rec else {
            return SlabWriteAction::WriteGeometry {
                boundary: pts,
                openings: ir_openings,
            };
        };

        let Some(base_geom) = extract_base_slab_geometry(base_rec) else {
            return SlabWriteAction::WriteGeometry {
                boundary: pts,
                openings: ir_openings,
            };
        };
        let (base_bnd, base_ops) = (base_geom.boundary, base_geom.openings);

        let base_type_ref = base_rec.get("type").and_then(Value::as_str).unwrap_or("");
        let base_thick = resolve_bimc_slab_thickness(
            &self.slab_thick_mm,
            &self.guid_to_name,
            kind,
            base_type_ref,
        );
        let base_offset = base_rec
            .get("offset")
            .and_then(Value::as_f64)
            .unwrap_or(offset);
        let base_val = Value::Object(base_rec.clone());
        let slab_z = slab_z_spec_from_bimc(
            kind,
            &base_val,
            lvl_elev,
            base_offset,
            base_thick,
            &base_bnd,
            [0.0, 0.0],
        );

        if let SlabCutResult::Cut { parts: expected_parts, .. } =
            cut_slab_by_shafts(&base_bnd, &base_ops, slab_z, &self.base_shafts)
        {
            let group_key_guid = base_rec
                .get("guid")
                .and_then(Value::as_str)
                .map(|g| format!("guid:{}", g));
            let group_key_sk = format!("sk:{}", strip_split_part_suffix(sk));
            let group_key = group_key_guid
                .filter(|k| self.ir_parts_by_group.contains_key(k))
                .unwrap_or(group_key_sk);

            if let Some(parts) = self.ir_parts_by_group.get(&group_key) {
                if !self.edited_groups.contains(&group_key)
                    && symmetric_diff_area_mm2(parts, &expected_parts) < MIN_AREA_MM2
                {
                    if !own_record && Self::is_secondary_split_part(el, sk) {
                        return SlabWriteAction::SkipSecondarySplitPart;
                    }
                    return SlabWriteAction::PreserveBaseGeometry;
                }
            }

            let filtered_ops =
                filter_openings_covered_by_shafts(&ir_openings, slab_z, &self.base_shafts);
            return SlabWriteAction::WriteGeometry {
                boundary: pts,
                openings: filtered_ops,
            };
        }

        SlabWriteAction::WriteGeometry {
            boundary: pts,
            openings: ir_openings,
        }
    }
}

pub fn extract_ir_openings(
    el: &Value,
    unit_scale: f64,
    curve_loop_to_pts2: fn(Option<&Value>, f64) -> Vec<[f64; 2]>,
) -> Vec<Vec<[f64; 2]>> {
    el.get("openings")
        .and_then(Value::as_array)
        .map(|ops| {
            ops.iter()
                .filter_map(|op| {
                    let loop_val = if op.is_array() {
                        Some(op)
                    } else {
                        op.get("boundary")
                    };
                    let pts = curve_loop_to_pts2(loop_val, unit_scale);
                    (pts.len() >= 3).then_some(pts)
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 2]> {
        vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
    }

    fn make_shaft(guid: &str, bnd: Vec<[f64; 2]>, openings: Vec<Vec<[f64; 2]>>, z0: f64, z1: f64) -> ShaftInfo {
        let cut_shapes = subtract_rings(&bnd, &openings);
        let plan_bbox = ring_bbox(&bnd);
        ShaftInfo {
            guid: guid.to_string(),
            bottom_z: z0,
            top_z: z1,
            boundary_xy: bnd,
            cut_shapes,
            plan_bbox,
        }
    }

    #[test]
    fn arc164_shaft_inside_slab_creates_single_hole() {
        let slab = rect(0.0, 0.0, 8000.0, 6000.0);
        let sh = make_shaft("s1", rect(1000.0, 1000.0, 2500.0, 2200.0), vec![], 1000.0, 6000.0);
        let res = cut_slab_by_shafts(
            &slab,
            &[],
            SlabZSpec::Flat { bottom_z: 3400.0, top_z: 3600.0 },
            &[sh],
        );
        let SlabCutResult::Cut { parts, shaft_guids, had_touching_loops } = res else {
            panic!("expected Cut");
        };
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].openings.len(), 1);
        assert_eq!(shaft_guids, vec!["s1"]);
        assert!(!had_touching_loops);
        let area = signed_area_2d(&parts[0].boundary) + signed_area_2d(&parts[0].openings[0]);
        assert!((area - (48_000_000.0 - 1_800_000.0)).abs() < 10.0, "area={}", area);
    }

    #[test]
    fn arc164_shaft_crossing_edge_notches_outline_without_hole() {
        let slab = rect(0.0, 0.0, 8000.0, 6000.0);
        let sh = make_shaft("s2", rect(7500.0, 2000.0, 9000.0, 3000.0), vec![], -500.0, 8500.0);
        let res = cut_slab_by_shafts(
            &slab,
            &[],
            SlabZSpec::Flat { bottom_z: -200.0, top_z: 0.0 },
            &[sh],
        );
        let SlabCutResult::Cut { parts, had_touching_loops, .. } = res else {
            panic!("expected Cut");
        };
        assert_eq!(parts.len(), 1);
        assert!(parts[0].openings.is_empty(), "edge-crossing shaft must notch outline, not leave a hole");
        assert!(!had_touching_loops);
        assert_eq!(parts[0].boundary.len(), 8);
        let area = signed_area_2d(&parts[0].boundary);
        assert!((area - (48_000_000.0 - 500_000.0)).abs() < 10.0, "area={}", area);
    }

    #[test]
    fn arc164_shaft_splitting_slab_yields_two_disjoint_parts() {
        let slab = rect(0.0, 0.0, 8000.0, 6000.0);
        let sh = make_shaft("s_split", rect(3500.0, -500.0, 4500.0, 6500.0), vec![], -500.0, 500.0);
        let res = cut_slab_by_shafts(
            &slab,
            &[],
            SlabZSpec::Flat { bottom_z: -200.0, top_z: 0.0 },
            &[sh],
        );
        let SlabCutResult::Cut { parts, had_touching_loops, .. } = res else {
            panic!("expected Cut");
        };
        assert_eq!(parts.len(), 2);
        assert!(!had_touching_loops);
        let total: f64 = parts.iter().map(|p| signed_area_2d(&p.boundary)).sum();
        assert!((total - 42_000_000.0).abs() < 10.0, "total={}", total);
    }

    #[test]
    fn arc164_overlapping_shafts_and_sketch_opening_merge_into_one_hole() {
        let slab = rect(0.0, 0.0, 8000.0, 6000.0);
        let existing_opening = rect(1000.0, 1000.0, 2500.0, 2500.0);
        let sh1 = make_shaft("s1", rect(2000.0, 1500.0, 3500.0, 3000.0), vec![], -500.0, 500.0);
        let sh2 = make_shaft("s2", rect(3000.0, 1500.0, 4500.0, 2500.0), vec![], -500.0, 500.0);
        let res = cut_slab_by_shafts(
            &slab,
            &[existing_opening],
            SlabZSpec::Flat { bottom_z: -200.0, top_z: 0.0 },
            &[sh1, sh2],
        );
        let SlabCutResult::Cut { parts, had_touching_loops, .. } = res else {
            panic!("expected Cut");
        };
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].openings.len(), 1, "overlapping opening + 2 shafts must merge into 1 valid hole");
        assert!(!had_touching_loops);
    }

    #[test]
    fn arc164_exact_face_touch_does_not_cut_but_partial_overlap_cuts() {
        let slab = rect(0.0, 0.0, 8000.0, 6000.0);
        let slab_z = SlabZSpec::Flat { bottom_z: -200.0, top_z: 0.0 };
        // Shaft starting at top face z = 0 -> does NOT cut
        let sh_above = make_shaft("s_above", rect(1000.0, 1000.0, 2000.0, 2000.0), vec![], 0.0, 3600.0);
        assert!(matches!(cut_slab_by_shafts(&slab, &[], slab_z, &[sh_above]), SlabCutResult::Unchanged));
        // Shaft ending at bottom face z = -200 -> does NOT cut
        let sh_below = make_shaft("s_below", rect(1000.0, 1000.0, 2000.0, 2000.0), vec![], -3000.0, -200.0);
        assert!(matches!(cut_slab_by_shafts(&slab, &[], slab_z, &[sh_below]), SlabCutResult::Unchanged));
        // Shaft ending at top face z = 0 from below -> overlaps full 200 mm -> CUTS
        let sh_to_top = make_shaft("s_to_top", rect(1000.0, 1000.0, 2000.0, 2000.0), vec![], -500.0, 0.0);
        assert!(matches!(cut_slab_by_shafts(&slab, &[], slab_z, &[sh_to_top]), SlabCutResult::Cut { .. }));
        // Shaft penetrating only 50 mm from above -> partial overlap -> CUTS
        let sh_partial = make_shaft("s_partial", rect(1000.0, 1000.0, 2000.0, 2000.0), vec![], -50.0, 3600.0);
        assert!(matches!(cut_slab_by_shafts(&slab, &[], slab_z, &[sh_partial]), SlabCutResult::Cut { .. }));
    }

    #[test]
    fn arc164_shaft_with_internal_opening_preserves_island() {
        let slab = rect(0.0, 0.0, 8000.0, 6000.0);
        let sh = make_shaft(
            "s_ring",
            rect(1000.0, 1000.0, 4000.0, 4000.0),
            vec![rect(2000.0, 2000.0, 3000.0, 3000.0)],
            -500.0,
            500.0,
        );
        let res = cut_slab_by_shafts(
            &slab,
            &[],
            SlabZSpec::Flat { bottom_z: -200.0, top_z: 0.0 },
            &[sh],
        );
        let SlabCutResult::Cut { parts, .. } = res else {
            panic!("expected Cut");
        };
        // Outer slab with 3000x3000 hole PLUS 1000x1000 island = 2 disjoint parts
        assert_eq!(parts.len(), 2);
        let net_area: f64 = parts
            .iter()
            .map(|p| {
                signed_area_2d(&p.boundary)
                    + p.openings.iter().map(|h| signed_area_2d(h)).sum::<f64>()
            })
            .sum();
        // 48m^2 - 9m^2 + 1m^2 = 40m^2
        assert!((net_area - 40_000_000.0).abs() < 10.0, "net_area={}", net_area);
    }

    #[test]
    fn arc164_convert_bimc_cuts_floor_ceiling_roof_and_roundtrips_without_loss_or_doubling() {
        use crate::bimcraft::{convert_bimc_project, convert_ir_to_bimc_project};
        use bimmux_ir::ir::validate_and_enrich_ir;

        let project = json!({
            "uid": 16401,
            "types": {
                "floor": { "Slab_200": { "thickness": 200.0 } },
                "ceiling": { "Ceil_50": { "thickness": 50.0 } },
                "roof": { "Roof_250": { "thickness": 250.0 } }
            },
            "library": {
                "1": { "kind": "type:floor", "name": "Slab_200", "guid": "tf-200" },
                "2": { "kind": "type:ceiling", "name": "Ceil_50", "guid": "tc-50" },
                "3": { "kind": "type:roof", "name": "Roof_250", "guid": "tr-250" }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3600.0 },
                "10": {
                    "guid": "fl-1", "category": "floor", "type": "tf-200", "level": "lvl-1",
                    "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]],
                    "openings": [[[1000.0, 1000.0], [2000.0, 1000.0], [2000.0, 2000.0], [1000.0, 2000.0]]]
                },
                "11": {
                    "guid": "ce-1", "category": "ceiling", "type": "tc-50", "level": "lvl-1",
                    "offset": 2600.0,
                    "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]]
                },
                "12": {
                    "guid": "rf-1", "category": "roof", "type": "tr-250", "level": "lvl-2",
                    "offset": 0.0, "slope": 0.0,
                    "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]]
                },
                // Shaft overlapping existing opening on floor + cutting ceiling + stopping at roof bottom (z=3600 -> does NOT cut roof!)
                "20": {
                    "guid": "sh-1", "category": "shaft", "level": "lvl-1",
                    "base_offset": -500.0, "height": 4100.0,
                    "boundary": [[1500.0, 1000.0], [3000.0, 1000.0], [3000.0, 2000.0], [1500.0, 2000.0]]
                },
                // Shaft crossing edge from z=-500 up to z=4500 (cuts floor, ceiling, AND roof)
                "21": {
                    "guid": "sh-2", "category": "shaft", "level": "lvl-1",
                    "base_offset": -500.0, "height": 5000.0,
                    "boundary": [[7500.0, 2000.0], [9000.0, 2000.0], [9000.0, 3000.0], [7500.0, 3000.0]]
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        // Shaft must NOT trigger unsupported 3D warning
        let diags = ir.get("diagnostics").and_then(Value::as_array);
        assert!(
            diags.is_none_or(|arr| !arr.iter().any(|d| d["code"] == "BIMCRAFT_UNSUPPORTED_3D_CATEGORY")),
            "unexpected unsupported warning: {:?}",
            diags
        );

        let els = ir["elements"].as_array().unwrap();
        let fl = els.iter().find(|e| e["kind"] == "floor").unwrap();
        let ce = els.iter().find(|e| e["kind"] == "ceiling").unwrap();
        let rf = els.iter().find(|e| e["kind"] == "roof").unwrap();

        // Floor: merged sketch opening + sh-1 into 1 hole; notched by sh-2 (8 vertices)
        assert_eq!(fl["openings"].as_array().unwrap().len(), 1);
        assert_eq!(fl["boundary"].as_array().unwrap().len(), 8);
        // Ceiling: 1 hole from sh-1, notched by sh-2 (8 vertices)
        assert_eq!(ce["openings"].as_array().unwrap().len(), 1);
        assert_eq!(ce["boundary"].as_array().unwrap().len(), 8);
        // Roof: sh-1 stops at z=3600 (exact roof underside) so NO hole; sh-2 notches edge (8 vertices)
        assert!(rf.get("openings").is_none());
        assert_eq!(rf["boundary"].as_array().unwrap().len(), 8);

        // Round-trip WITHOUT --base: openings & notched boundary preserved (not lost!)
        let (fresh_bimc, _, _) = convert_ir_to_bimc_project(&ir, None, Some("fresh")).unwrap();
        let fresh_fl = fresh_bimc["elements"]
            .as_object()
            .unwrap()
            .values()
            .find(|e| e["category"] == "floor")
            .unwrap();
        assert_eq!(fresh_fl["openings"].as_array().unwrap().len(), 1);
        assert_eq!(fresh_fl["boundary"].as_array().unwrap().len(), 8);

        // Round-trip WITH --base: base uncut boundary & original sketch opening preserved alongside live shafts (no doubling!)
        let (merged_bimc, _, _) =
            convert_ir_to_bimc_project(&ir, Some(project.clone()), None).unwrap();
        let merged_fl = &merged_bimc["elements"]["10"];
        assert_eq!(merged_fl["boundary"].as_array().unwrap().len(), 4);
        assert_eq!(merged_fl["openings"].as_array().unwrap().len(), 1);
        assert_eq!(merged_fl["openings"][0], project["elements"]["10"]["openings"][0]);
        assert_eq!(merged_bimc["elements"]["20"]["category"], "shaft");
        assert_eq!(merged_bimc["elements"]["21"]["category"], "shaft");
    }

    #[test]
    fn arc164_split_slab_emits_warning_and_verifies_against_combined_glb_node() {
        use crate::bimcraft::{convert_bimc_project, convert_ir_to_bimc_project};
        use crate::verify::{build_test_glb, verify_ir_against_glb_bytes, VerifyOptions};
        use bimmux_geom::axis_box;
        use bimmux_ir::ir::validate_and_enrich_ir;

        let project = json!({
            "uid": 16402,
            "types": { "floor": { "Slab_200": { "thickness": 200.0 } } },
            "library": { "1": { "kind": "type:floor", "name": "Slab_200", "guid": "tf-200" } },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "10": {
                    "guid": "fl-split", "category": "floor", "type": "tf-200", "level": "lvl-1",
                    "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]]
                },
                "20": {
                    "guid": "sh-split", "category": "shaft", "level": "lvl-1",
                    "base_offset": -500.0, "height": 1000.0,
                    "boundary": [[3500.0, -500.0], [4500.0, -500.0], [4500.0, 6500.0], [3500.0, 6500.0]]
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let floors: Vec<&Value> = ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "floor")
            .collect();
        assert_eq!(floors.len(), 2);

        let diags = ir["diagnostics"].as_array().unwrap();
        let split_warn = diags
            .iter()
            .find(|d| d["code"] == "BIMCRAFT_SHAFT_SPLIT_SLAB")
            .expect("expected BIMCRAFT_SHAFT_SPLIT_SLAB warning");
        assert!(split_warn["message"].as_str().unwrap().contains("10"));

        // Combined GLB mesh of the two halves under one node with guid "fl-split"
        let left = axis_box([0.0, 0.0, -200.0], [3500.0, 6000.0, 0.0]);
        let right = axis_box([4500.0, 0.0, -200.0], [8000.0, 6000.0, 0.0]);
        let mut combined_verts = left.0.clone();
        let off = combined_verts.len() as u32;
        combined_verts.extend_from_slice(&right.0);
        let mut combined_idx = left.1.clone();
        combined_idx.extend(right.1.iter().map(|[a, b, c]| [a + off, b + off, c + off]));
        let combined = (combined_verts, combined_idx);

        let glb = build_test_glb(&[("fl-split", "floor", 10, &combined)]);
        let report = verify_ir_against_glb_bytes(&ir, &glb, "split.glb", &VerifyOptions::default());
        assert!(report.passed, "expected verify pass on split slab, got: {:?}", report);
        assert_eq!(report.summary.matched_ok, 1);
        assert_eq!(report.summary.count_mismatches, 0);

        // Round-trip back into --base must keep single original floor element (no duplicate slab)
        let (merged, _, _) = convert_ir_to_bimc_project(&ir, Some(project), None).unwrap();
        let floor_count = merged["elements"]
            .as_object()
            .unwrap()
            .values()
            .filter(|e| e["category"] == "floor")
            .count();
        assert_eq!(floor_count, 1);
    }

    fn split_floor_project() -> Value {
        json!({
            "uid": 16403,
            "types": { "floor": { "Slab_200": { "thickness": 200.0 }, "Slab_300": { "thickness": 300.0 } } },
            "library": {
                "1": { "kind": "type:floor", "name": "Slab_200", "guid": "tf-200" },
                "2": { "kind": "type:floor", "name": "Slab_300", "guid": "tf-300" }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "10": {
                    "guid": "fl-split", "category": "floor", "type": "tf-200", "level": "lvl-1",
                    "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]]
                },
                "20": {
                    "guid": "sh-split", "category": "shaft", "level": "lvl-1",
                    "base_offset": -500.0, "height": 1000.0,
                    "boundary": [[3500.0, -500.0], [4500.0, -500.0], [4500.0, 6500.0], [3500.0, 6500.0]]
                }
            }
        })
    }

    fn read_ir(project: &Value) -> Value {
        let mut ir =
            crate::bimcraft::convert_bimc_project(project, None, None, "internal", None, false).unwrap();
        bimmux_ir::ir::validate_and_enrich_ir(&mut ir).unwrap();
        ir
    }

    fn save(ir: &Value, base: Option<Value>, name: Option<&str>) -> (Value, Vec<Value>) {
        let r = crate::bimcraft::convert_ir_to_bimc_project_with_diagnostics(ir, base, name).unwrap();
        (r.project, r.diagnostics)
    }

    /// `(min x, max x)` of every slab outline of `kind`, sorted.
    fn x_spans<'a>(slabs: impl Iterator<Item = &'a Value>) -> Vec<(i64, i64)> {
        fn xs(v: &Value, out: &mut Vec<f64>) {
            match v {
                Value::Object(o) => ["start", "end"].iter().filter_map(|k| o.get(*k)).for_each(|p| xs(p, out)),
                Value::Array(a) if a.first().is_some_and(Value::is_number) => out.push(a[0].as_f64().unwrap()),
                Value::Array(a) => a.iter().for_each(|p| xs(p, out)),
                _ => {}
            }
        }
        let mut spans: Vec<(i64, i64)> = slabs
            .map(|s| {
                let mut v = Vec::new();
                xs(&s["boundary"], &mut v);
                let min = v.iter().copied().fold(f64::INFINITY, f64::min);
                (min as i64, v.into_iter().fold(f64::NEG_INFINITY, f64::max) as i64)
            })
            .collect();
        spans.sort_unstable();
        spans
    }

    fn records<'a>(project: &'a Value, category: &str) -> Vec<&'a Value> {
        project["elements"].as_object().unwrap().values().filter(|e| e["category"] == category).collect()
    }

    fn ir_slabs<'a>(ir: &'a Value, kind: &str) -> Vec<&'a Value> {
        ir["elements"].as_array().unwrap().iter().filter(|e| e["kind"] == kind).collect()
    }

    fn ir_slab_mut<'a>(ir: &'a mut Value, kind: &str, part2: bool) -> &'a mut Value {
        ir["elements"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|e| e["kind"] == kind && e["sync_key"].as_str().unwrap().ends_with("/part_2") == part2)
            .unwrap()
    }

    /// Move every outline vertex at `from` to `to`.
    fn move_edge_x(slab: &mut Value, from: f64, to: f64) {
        for curve in slab["boundary"].as_array_mut().unwrap() {
            for end in ["start", "end"] {
                if curve[end][0].as_f64() == Some(from) {
                    curve[end][0] = json!(to);
                }
            }
        }
    }

    fn assert_unique(items: &[&Value], key: &str) {
        let set: HashSet<&str> = items.iter().map(|e| e[key].as_str().unwrap()).collect();
        assert_eq!(set.len(), items.len(), "duplicate {} in {:?}", key, items);
    }

    fn has_code(diags: &[Value], code: &str) -> bool {
        diags.iter().any(|d| d["code"] == code)
    }

    #[test]
    fn changed_split_slab_keeps_both_parts_with_and_without_base() {
        let project = split_floor_project();

        for base in [Some(project.clone()), None] {
            let with_base = base.is_some();
            let mut ir = read_ir(&project);
            move_edge_x(ir_slab_mut(&mut ir, "floor", false), 0.0, 500.0);
            let (saved, diags) = save(&ir, base, Some("t"));
            let floors = records(&saved, "floor");
            assert_eq!(x_spans(floors.iter().copied()), [(500, 3500), (4500, 8000)], "base: {}", with_base);
            assert_unique(&floors, "guid");
            assert!(floors.iter().any(|f| f["guid"] == "fl-split"));
            assert!(!has_code(&diags, "BIMCRAFT_WRITE_ELEMENTS_DROPPED"), "{:?}", diags);

            // The saved file reads back as the same two parts, and each of them stays editable.
            let mut again = read_ir(&saved);
            let parts = ir_slabs(&again, "floor");
            assert_eq!(x_spans(parts.iter().copied()), [(500, 3500), (4500, 8000)]);
            assert_unique(&parts, "sync_key");
            move_edge_x(ir_slab_mut(&mut again, "floor", true), 8000.0, 7000.0);
            let (saved2, _) = save(&again, Some(saved.clone()), None);
            let floors2 = records(&saved2, "floor");
            assert_eq!(x_spans(floors2.iter().copied()), [(500, 3500), (4500, 7000)], "base: {}", with_base);
            assert_unique(&floors2, "guid");
        }
    }

    #[test]
    fn unchanged_split_slab_is_not_reported_as_dropped() {
        let project = split_floor_project();
        let (saved, diags) = save(&read_ir(&project), Some(project), None);
        assert_eq!(x_spans(records(&saved, "floor").into_iter()), [(0, 8000)]);
        assert!(!has_code(&diags, "BIMCRAFT_WRITE_ELEMENTS_DROPPED"), "{:?}", diags);
        assert!(!has_code(&diags, "BIMCRAFT_WRITE_SPLIT_PARTS_MISSING"), "{:?}", diags);
    }

    #[test]
    fn split_part_with_another_type_gets_its_own_record() {
        let project = split_floor_project();
        let mut ir = read_ir(&project);
        ir_slab_mut(&mut ir, "floor", true)["type_name"] = json!("Slab_300");
        let (saved, _) = save(&ir, Some(project), None);
        let floors = records(&saved, "floor");
        assert_eq!(x_spans(floors.iter().copied()), [(0, 3500), (4500, 8000)]);
        let of = |t: &str| x_spans(floors.iter().copied().filter(|f| f["type"] == t));
        assert_eq!((of("tf-200"), of("tf-300")), (vec![(0, 3500)], vec![(4500, 8000)]));
    }

    #[test]
    fn removed_split_part_leaves_the_other_one_and_is_reported() {
        for keep_part2 in [true, false] {
            let project = split_floor_project();
            let mut ir = read_ir(&project);
            ir["elements"].as_array_mut().unwrap().retain(|e| {
                e["kind"] != "floor" || e["sync_key"].as_str().unwrap().ends_with("/part_2") == keep_part2
            });
            let (saved, diags) = save(&ir, Some(project), None);
            let left = if keep_part2 { (4500, 8000) } else { (0, 3500) };
            assert_eq!(x_spans(records(&saved, "floor").into_iter()), [left]);
            assert!(has_code(&diags, "BIMCRAFT_WRITE_SPLIT_PARTS_MISSING"), "{:?}", diags);
        }
    }

    #[test]
    fn second_split_of_a_saved_part_gets_a_free_key() {
        let project = split_floor_project();
        let mut ir = read_ir(&project);
        move_edge_x(ir_slab_mut(&mut ir, "floor", false), 0.0, 500.0);
        let (mut saved, _) = save(&ir, Some(project), None);
        saved["elements"]["21"] = json!({
            "guid": "sh-2", "category": "shaft", "level": "lvl-1", "base_offset": -500.0, "height": 1000.0,
            "boundary": [[1500.0, -500.0], [2000.0, -500.0], [2000.0, 6500.0], [1500.0, 6500.0]]
        });
        let again = read_ir(&saved);
        let parts = ir_slabs(&again, "floor");
        assert_eq!(x_spans(parts.iter().copied()), [(500, 1500), (2000, 3500), (4500, 8000)]);
        assert_unique(&parts, "sync_key");
    }

    #[test]
    fn changed_split_terrain_keeps_both_parts_with_and_without_base() {
        let mut project = split_floor_project();
        project["types"]["toposolid"] = json!({ "Soil": { "thickness": 300.0 } });
        project["elements"]["10"] = json!({
            "guid": "topo-split", "category": "toposolid", "type": "Soil", "level": "lvl-1", "offset": 0.0,
            "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]],
            "shape": { "points": [{ "at": [0.0, 0.0], "z": 0.0 }, { "at": [8000.0, 6000.0], "z": 200.0 }] }
        });
        project["elements"]["20"]["height"] = json!(2000.0);

        for base in [Some(project.clone()), None] {
            let mut ir = read_ir(&project);
            assert_eq!(ir_slabs(&ir, "toposolid").len(), 2);
            move_edge_x(ir_slab_mut(&mut ir, "toposolid", false), 0.0, 500.0);
            let (saved, diags) = save(&ir, base, Some("t"));
            let topo = records(&saved, "toposolid");
            assert_eq!(x_spans(topo.iter().copied()), [(500, 3500), (4500, 8000)]);
            assert_unique(&topo, "guid");
            assert!(topo.iter().all(|t| !t["shape"]["points"].as_array().unwrap().is_empty()));
            assert!(!has_code(&diags, "BIMCRAFT_WRITE_ELEMENTS_DROPPED"), "{:?}", diags);
        }

        // New heights inside the old outline are saved for every part.
        let mut raised = read_ir(&project);
        for p in ir_slab_mut(&mut raised, "toposolid", true)["points"].as_array_mut().unwrap() {
            p[2] = json!(p[2].as_f64().unwrap() + 500.0);
        }
        let (saved, _) = save(&raised, Some(project.clone()), None);
        let back = read_ir(&saved);
        let tops: HashSet<i64> = ir_slabs(&back, "toposolid")
            .iter()
            .map(|t| t["points"].as_array().unwrap().iter().map(|p| p[2].as_f64().unwrap() as i64).max().unwrap())
            .collect();
        assert!(tops.contains(&700), "{:?}", tops);
        assert_eq!(x_spans(ir_slabs(&back, "toposolid").into_iter()), [(0, 3500), (4500, 8000)]);

        let (kept, diags) = save(&read_ir(&project), Some(project), None);
        assert_eq!(x_spans(records(&kept, "toposolid").into_iter()), [(0, 8000)]);
        assert!(!has_code(&diags, "BIMCRAFT_WRITE_ELEMENTS_DROPPED"), "{:?}", diags);
    }

    #[test]
    fn terrain_openings_survive_and_are_reported() {
        let rect = |x0: f64, x1: f64| json!([[x0, 2000.0], [x1, 2000.0], [x1, 3000.0], [x0, 3000.0]]);
        let mut project = split_floor_project();
        project["types"]["toposolid"] = json!({ "Soil": { "thickness": 300.0 } });
        project["elements"]["10"] = json!({
            "guid": "topo", "category": "toposolid", "type": "Soil", "level": "lvl-1", "offset": 0.0,
            "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]]
        });
        project["elements"]["20"]["boundary"] = rect(3000.0, 4000.0);
        const CODE: &str = "BIMCRAFT_TERRAIN_OPENINGS_UNSUPPORTED";
        let openings = |p: &Value| ir_slabs(&read_ir(p), "toposolid")[0]["openings"].as_array().map_or(0, Vec::len);

        // The hole of a shaft: the shaft itself stays in the base file, without one the opening must stay.
        let ir = read_ir(&project);
        let (saved, diags) = save(&ir, Some(project.clone()), None);
        assert_eq!(openings(&saved), 1);
        assert!(!has_code(&diags, CODE), "{:?}", diags);
        let (saved, diags) = save(&ir, None, Some("t"));
        assert_eq!(openings(&saved), 1);
        assert!(has_code(&diags, CODE), "{:?}", diags);

        // An opening added to the IR.
        let mut ir = read_ir(&project);
        let z = |p: [f64; 2]| json!([p[0], p[1], 0.0]);
        let (a, b, c, d) = ([6000.0, 2000.0], [7000.0, 2000.0], [7000.0, 3000.0], [6000.0, 3000.0]);
        let ring: Vec<Value> = [(a, b), (b, c), (c, d), (d, a)]
            .into_iter()
            .map(|(s, e)| json!({ "type": "line", "start": z(s), "end": z(e) }))
            .collect();
        ir_slab_mut(&mut ir, "toposolid", false)["openings"].as_array_mut().unwrap().push(json!(ring));
        for base in [Some(project.clone()), None] {
            let (saved, diags) = save(&ir, base, Some("t"));
            assert_eq!(openings(&saved), 2);
            assert!(has_code(&diags, CODE), "{:?}", diags);
        }
    }
}
