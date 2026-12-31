//! 3D spatial & topology record extraction and cross-element checks (standard profile).

use super::geometry::{
    as_pt3_m, curve_pts_m, dist_2d, loop_to_polygon_2d, point_near_segment_2d,
    polygons_overlap_area_m2, round_n, v3_add, v3_norm, v3_scale, v3_sub, Poly2D, FLOAT_EPS_M,
};
use super::{AuditContext, DefectRecorder};
use serde_json::{json, Value};

fn declared_area_m2(el: &Value) -> Option<f64> {
    let parse_f64 = |v: &Value| -> Option<f64> {
        if let Some(n) = v.as_f64() {
            return n.is_finite().then_some(n);
        }
        if let Some(s) = v.as_str() {
            return s.trim().replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite());
        }
        None
    };
    for key in ["area_m2", "area"] {
        if let Some(v) = el.get(key).and_then(parse_f64) {
            if v > 0.0 {
                return Some(v);
            }
        }
    }
    for container in ["quantities", "parameters", "params"] {
        if let Some(obj) = el.get(container).and_then(Value::as_object) {
            for key in [
                "Area",
                "area",
                "area_m2",
                "RUS_Area",
                "GrossFloorArea",
                "NetFloorArea",
                "Qto_SpaceBaseQuantities.GrossFloorArea",
                "Qto_SpaceBaseQuantities.NetFloorArea",
            ] {
                if let Some(v) = obj.get(key).and_then(parse_f64) {
                    if v > 0.0 {
                        return Some(v);
                    }
                }
            }
        }
    }
    None
}

fn area_scheme_str(el: &Value) -> String {
    if let Some(s) = el.get("area_scheme").and_then(Value::as_str) {
        let t = s.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    for container in ["parameters", "params"] {
        if let Some(obj) = el.get(container).and_then(Value::as_object) {
            for key in ["AreaScheme", "area_scheme", "Area Scheme"] {
                if let Some(s) = obj.get(key).and_then(Value::as_str) {
                    let t = s.trim();
                    if !t.is_empty() {
                        return t.to_string();
                    }
                }
            }
        }
    }
    String::new()
}

struct WallRec {
    idx: usize,
    sync_key: String,
    p0: [f64; 3],
    p1: [f64; 3],
    base_z: f64,
    top_z: f64,
    thickness_m: f64,
}

struct SlabRec {
    sync_key: String,
    kind: String,
    level_lower: String,
    poly: Poly2D,
    openings: Vec<Poly2D>,
    bottom_z: f64,
    top_z: f64,
}

struct RoomRec {
    idx: usize,
    sync_key: String,
    name: String,
    level_raw: String,
    level_lower: String,
    loc_m: Option<[f64; 3]>,
    poly: Option<Poly2D>,
}

struct AreaRec {
    idx: usize,
    sync_key: String,
    level_raw: String,
    level_lower: String,
    scheme_raw: String,
    scheme_lower: String,
    poly: Poly2D,
    openings: Vec<Poly2D>,
    z_m: f64,
}

fn slab_covers_wall_xy(s: &SlabRec, mid_xy: [f64; 2], wall_half_thick_m: f64) -> bool {
    // Only consider a slab to cover the wall in plan if the wall solid actually overlaps the slab
    // (tolerance = half wall thickness minus 5mm, so exterior insulation/cladding outside the slab
    // edge or touching face-to-face is excluded while bearing walls centered on the edge remain covered).
    let tol_m = if wall_half_thick_m > 0.005 {
        wall_half_thick_m - 0.005
    } else {
        0.001
    };
    if !s.poly.contains_point_buffered(mid_xy, tol_m) {
        return false;
    }
    for op in &s.openings {
        if op.contains_point(mid_xy) && op.dist_to_boundary(mid_xy) > wall_half_thick_m {
            return false;
        }
    }
    true
}

fn dist_z_to_slab(z: f64, s: &SlabRec) -> f64 {
    if z < s.bottom_z {
        s.bottom_z - z
    } else if z > s.top_z {
        z - s.top_z
    } else {
        0.0
    }
}

struct ColRec {
    idx: usize,
    sync_key: String,
    p0: [f64; 3],
    p1: [f64; 3],
}

struct BeamRec {
    idx: usize,
    sync_key: String,
    p0: [f64; 3],
    p1: [f64; 3],
}


pub(super) struct SpatialScene {
    walls: Vec<WallRec>,
    slabs: Vec<SlabRec>,
    columns: Vec<ColRec>,
    beams: Vec<BeamRec>,
    rooms: Vec<RoomRec>,
    areas: Vec<AreaRec>,
    pub(super) total_wall_len_m: f64,
    pub(super) total_floor_area_m2: f64,
}

pub(super) fn collect_spatial_scene(
    ctx: &AuditContext<'_>,
    recorder: &mut DefectRecorder<'_>,
) -> SpatialScene {
    let elements = ctx.elements;
    let levels_z = ctx.levels_z;
    let sys_thick_mm = ctx.sys_thick_mm;
    let defs = ctx.defs;
    let units = ctx.units;
    let scale = ctx.scale;
    let scale_mm = ctx.scale_mm;
    let loop_gap_m = ctx.loop_gap_m;

    let mut walls: Vec<WallRec> = Vec::new();
    let mut slabs: Vec<SlabRec> = Vec::new();
    let mut columns: Vec<ColRec> = Vec::new();
    let mut beams: Vec<BeamRec> = Vec::new();
    let mut rooms: Vec<RoomRec> = Vec::new();
    let mut areas: Vec<AreaRec> = Vec::new();
    let mut total_wall_len_m = 0.0f64;
    let mut total_floor_area_m2 = 0.0f64;

    for (idx, el) in elements.iter().enumerate() {
        let sk = el
            .get("sync_key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();

        match kind.as_str() {
            "wall" => {
                let cpts = el
                    .get("curve")
                    .map(|c| curve_pts_m(c, scale))
                    .unwrap_or_default();
                if cpts.len() >= 2 {
                    let p0 = cpts[0];
                    let p1 = *cpts.last().unwrap();
                    let len = dist_2d([p0[0], p0[1]], [p1[0], p1[1]]);
                    total_wall_len_m += len;
                    let lvl_str = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let lvl_z = levels_z.get(&lvl_str.to_lowercase()).copied();
                    let base_off =
                        el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let base_z = p0[2] + base_off * scale;
                    let tk = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_lowercase();
                    let top_z = if let Some(&tz) = levels_z.get(&tk) {
                        tz + el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale
                    } else {
                        let def_h = if units == "mm" {
                            defs.wall_default_height_mm
                        } else {
                            defs.wall_default_height_mm / 1000.0
                        };
                        let h_m = el.get("height").and_then(Value::as_f64).unwrap_or(def_h) * scale;
                        lvl_z.unwrap_or(base_z) + base_off * scale + h_m
                    };

                    if len < 0.10 {
                        recorder.record(
                            idx,
                            "TINY_ELEMENT",
                            "warn",
                            Some(v3_scale(v3_add(p0, p1), 0.5)),
                            format!("Wall length {:.0}mm is below 100mm minimum.", len * 1000.0),
                            json!({ "length_mm": round_n(len * 1000.0, 1) }),
                            None,
                            None,
                        );
                    }
                    if let Some(lz) = lvl_z {
                        if (p0[2] - lz).abs() > 0.05 && base_off == 0.0 {
                            let dz_mm = round_n((p0[2] - lz) * 1000.0, 1);
                            recorder.record(
                                idx,
                                "FLOATING_ELEMENT",
                                "fail",
                                Some([(p0[0] + p1[0]) * 0.5, (p0[1] + p1[1]) * 0.5, p0[2]]),
                                format!(
                                    "Wall curve Z={:.0}mm differs from level '{}' (Z={:.0}mm) by {:+.0}mm.",
                                    p0[2] * 1000.0,
                                    lvl_str,
                                    lz * 1000.0,
                                    dz_mm
                                ),
                                json!({ "z_delta_mm": dz_mm }),
                                None,
                                None,
                            );
                        }
                    }
                    let wall_h = top_z - lvl_z.unwrap_or(base_z);
                    if wall_h > 0.0 && wall_h < 2.4 {
                        recorder.record(
                            idx,
                            "CLEAR_HEIGHT",
                            "warn",
                            Some([(p0[0] + p1[0]) * 0.5, (p0[1] + p1[1]) * 0.5, top_z]),
                            format!(
                                "Wall height {:.0}mm is below 2400mm architectural clear height.",
                                wall_h * 1000.0
                            ),
                            json!({ "height_mm": round_n(wall_h * 1000.0, 1) }),
                            None,
                            None,
                        );
                    }

                    let wall_thick_m = bimmux_geom::resolve_wall_thickness_with_source(
                        el,
                        scale_mm,
                        Some(sys_thick_mm),
                        None,
                    )
                    .mm / 1000.0;
                    walls.push(WallRec {
                        idx,
                        sync_key: sk,
                        p0,
                        p1,
                        base_z,
                        top_z,
                        thickness_m: wall_thick_m,
                    });
                }
            }
            "floor" | "roof" | "ceiling" => {
                let (poly_opt, gap) = el
                    .get("boundary")
                    .map(|b| loop_to_polygon_2d(b, scale))
                    .unwrap_or((None, 0.0));
                let lvl_str = el.get("level").and_then(Value::as_str).unwrap_or("");
                let z_lvl = levels_z.get(&lvl_str.to_lowercase()).copied().unwrap_or(0.0)
                    + el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                let ctr = poly_opt
                    .as_ref()
                    .map(|p| [p.centroid[0], p.centroid[1], z_lvl])
                    .unwrap_or([0.0, 0.0, z_lvl]);
                if gap > loop_gap_m + FLOAT_EPS_M {
                    recorder.record(
                        idx,
                        "SLAB_GEOMETRY",
                        "fail",
                        Some(ctr),
                        format!("Slab boundary loop has open gap of {:.1}mm.", gap * 1000.0),
                        json!({ "gap_mm": round_n(gap * 1000.0, 1) }),
                        None,
                        None,
                    );
                }
                if let Some(poly) = poly_opt {
                    if !poly.valid {
                        recorder.record(
                            idx,
                            "SLAB_GEOMETRY",
                            "fail",
                            Some(ctr),
                            "Slab boundary polygon is self-intersecting / invalid.".to_string(),
                            json!({}),
                            None,
                            None,
                        );
                    } else {
                        if kind == "floor" {
                            total_floor_area_m2 += poly.area;
                        }
                        let mut valid_openings = Vec::new();
                        if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                            for (oi, op) in openings.iter().enumerate() {
                                let (op_poly_opt, op_gap) = loop_to_polygon_2d(op, scale);
                                if let Some(op_poly) = op_poly_opt {
                                    if op_gap > loop_gap_m + FLOAT_EPS_M || !op_poly.valid {
                                        recorder.record(
                                            idx,
                                            "SLAB_GEOMETRY",
                                            "fail",
                                            Some(ctr),
                                            format!(
                                                "Opening #{} loop is invalid or unclosed (gap={:.1}mm).",
                                                oi,
                                                op_gap * 1000.0
                                            ),
                                            json!({}),
                                            None,
                                            None,
                                        );
                                    } else if !poly.contains_opening(&op_poly, 0.01) {
                                        recorder.record(
                                            idx,
                                            "SLAB_GEOMETRY",
                                            "fail",
                                            Some([op_poly.centroid[0], op_poly.centroid[1], z_lvl]),
                                            format!(
                                                "Opening #{} lies outside parent slab boundary.",
                                                oi
                                            ),
                                            json!({}),
                                            None,
                                            None,
                                        );
                                    } else {
                                        if kind == "floor" {
                                            total_floor_area_m2 -= op_poly.area;
                                        }
                                        valid_openings.push(op_poly);
                                    }
                                }
                            }
                        }
                        let slab_thick_m = bimmux_geom::resolve_slab_thickness_with_source(
                            el,
                            &kind,
                            scale_mm,
                            Some(sys_thick_mm),
                            None,
                        )
                        .mm / 1000.0;
                        let (bottom_z, top_z) = if kind == "roof" {
                            (z_lvl, z_lvl + slab_thick_m)
                        } else {
                            (z_lvl - slab_thick_m, z_lvl)
                        };
                        slabs.push(SlabRec {
                            sync_key: sk,
                            kind,
                            level_lower: lvl_str.trim().to_lowercase(),
                            poly,
                            openings: valid_openings,
                            bottom_z,
                            top_z,
                        });
                    }
                }
            }
            "column" => {
                if let Some(p0) = as_pt3_m(el.get("base_point").or_else(|| el.get("base")), scale) {
                    let lvl_str = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let lvl_z = levels_z.get(&lvl_str.to_lowercase()).copied();
                    let tk = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_lowercase();
                    let p1 = if let Some(tp) =
                        as_pt3_m(el.get("top_point").or_else(|| el.get("top")), scale)
                    {
                        tp
                    } else if let Some(&tz) = levels_z.get(&tk) {
                        let top_off = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                        [p0[0], p0[1], tz + top_off]
                    } else {
                        let def_h = if units == "mm" {
                            defs.column_default_height_mm
                        } else {
                            defs.column_default_height_mm / 1000.0
                        };
                        [
                            p0[0],
                            p0[1],
                            p0[2]
                                + el.get("height").and_then(Value::as_f64).unwrap_or(def_h) * scale,
                        ]
                    };
                    if let Some(lz) = lvl_z {
                        if (p0[2] - lz).abs() > 0.05 {
                            let dz_mm = round_n((p0[2] - lz) * 1000.0, 1);
                            recorder.record(
                                idx,
                                "FLOATING_ELEMENT",
                                "fail",
                                Some(p0),
                                format!(
                                    "Column base Z={:.0}mm floats {:+.0}mm off level '{}' (Z={:.0}mm).",
                                    p0[2] * 1000.0,
                                    dz_mm,
                                    lvl_str,
                                    lz * 1000.0
                                ),
                                json!({ "z_delta_mm": dz_mm }),
                                None,
                                None,
                            );
                        }
                    }
                    columns.push(ColRec {
                        idx,
                        sync_key: sk,
                        p0,
                        p1,
                    });
                }
            }
            "beam" => {
                let cpts = el
                    .get("curve")
                    .map(|c| curve_pts_m(c, scale))
                    .unwrap_or_default();
                if cpts.len() >= 2 {
                    beams.push(BeamRec {
                        idx,
                        sync_key: sk,
                        p0: cpts[0],
                        p1: *cpts.last().unwrap(),
                    });
                }
            }
            "room" => {
                let lvl_str = el.get("level").and_then(Value::as_str).unwrap_or("").trim();
                let lvl_low = lvl_str.to_lowercase();
                let name = el
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let loc_m = as_pt3_m(el.get("location").or_else(|| el.get("point")), scale);
                let has_boundary = el
                    .get("boundary")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty());
                let (poly_opt, gap) = el
                    .get("boundary")
                    .map(|b| loop_to_polygon_2d(b, scale))
                    .unwrap_or((None, 0.0));
                let has_valid_boundary = poly_opt
                    .as_ref()
                    .is_some_and(|p| p.valid && p.area > 1e-4)
                    && gap <= loop_gap_m + FLOAT_EPS_M;
                let decl_area = declared_area_m2(el);
                if !has_valid_boundary && decl_area.is_none() {
                    let z_lvl = levels_z.get(&lvl_low).copied().unwrap_or(0.0);
                    let pt = loc_m.or_else(|| {
                        poly_opt
                            .as_ref()
                            .map(|p| [p.centroid[0], p.centroid[1], z_lvl])
                    });
                    recorder.record(
                        idx,
                        "ROOM_UNENCLOSED",
                        "warn",
                        pt,
                        format!(
                            "Room '{}' ({}) has no closed boundary and zero/missing area.",
                            if name.is_empty() { &sk } else { &name },
                            sk
                        ),
                        json!({
                            "level": lvl_str,
                            "has_boundary": has_boundary,
                            "boundary_gap_mm": round_n(gap * 1000.0, 1),
                        }),
                        None,
                        None,
                    );
                }
                rooms.push(RoomRec {
                    idx,
                    sync_key: sk,
                    name,
                    level_raw: lvl_str.to_string(),
                    level_lower: lvl_low,
                    loc_m,
                    poly: poly_opt.filter(|p| p.valid && p.area > 1e-4),
                });
            }
            "area" => {
                let lvl_str = el.get("level").and_then(Value::as_str).unwrap_or("").trim();
                let lvl_low = lvl_str.to_lowercase();
                let scheme_raw = area_scheme_str(el);
                let scheme_lower = scheme_raw.to_lowercase();
                let (poly_opt, gap) = el
                    .get("boundary")
                    .map(|b| loop_to_polygon_2d(b, scale))
                    .unwrap_or((None, 0.0));
                if let Some(poly) = poly_opt.filter(|p| p.valid && p.area > 1e-4) {
                    if gap <= loop_gap_m + FLOAT_EPS_M {
                        let mut valid_openings = Vec::new();
                        if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                            for op in openings {
                                let (op_poly_opt, op_gap) = loop_to_polygon_2d(op, scale);
                                if let Some(op_poly) = op_poly_opt.filter(|p| p.valid && p.area > 1e-4) {
                                    if op_gap <= loop_gap_m + FLOAT_EPS_M {
                                        valid_openings.push(op_poly);
                                    }
                                }
                            }
                        }
                        let z_m = levels_z.get(&lvl_low).copied().unwrap_or(0.0);
                        areas.push(AreaRec {
                            idx,
                            sync_key: sk,
                            level_raw: lvl_str.to_string(),
                            level_lower: lvl_low,
                            scheme_raw,
                            scheme_lower,
                            poly,
                            openings: valid_openings,
                            z_m,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    SpatialScene {
        walls,
        slabs,
        columns,
        beams,
        rooms,
        areas,
        total_wall_len_m,
        total_floor_area_m2,
    }
}

pub(super) fn check_spatial_topology(
    scene: &SpatialScene,
    ctx: &AuditContext<'_>,
    recorder: &mut DefectRecorder<'_>,
) {
    let walls = &scene.walls;
    let slabs = &scene.slabs;
    let columns = &scene.columns;
    let beams = &scene.beams;
    let rooms = &scene.rooms;
    let areas = &scene.areas;
    let levels_z = ctx.levels_z;

    // 1. Check Z-gaps between wall tops and overhead structural floor/roof slab undersides.
    // Suspended ceilings are excluded (walls normally run past them to the slab above).
    // Among candidate slabs covering the wall in plan, pick the one closest to the WALL TOP
    // so floor screeds or intermediate landings near the wall base do not mask the real overhead slab.
    for w in walls {
        let mid_xy = [(w.p0[0] + w.p1[0]) * 0.5, (w.p0[1] + w.p1[1]) * 0.5];
        let wall_half_thick_m = w.thickness_m * 0.5;
        let candidates: Vec<&SlabRec> = slabs
            .iter()
            .filter(|s| {
                s.kind != "ceiling"
                    && s.top_z > w.base_z + 0.5
                    && slab_covers_wall_xy(s, mid_xy, wall_half_thick_m)
            })
            .collect();
        let overhead_slab = candidates.iter().copied().min_by(|a, b| {
            dist_z_to_slab(w.top_z, a)
                .partial_cmp(&dist_z_to_slab(w.top_z, b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if let Some(s) = overhead_slab {
            let gap_to_bottom_m = s.bottom_z - w.top_z;
            let protrusion_above_top_m = w.top_z - s.top_z;
            if (0.02..=1.2).contains(&gap_to_bottom_m) {
                recorder.record(
                    w.idx,
                    "Z_GAP_TO_SLAB",
                    "warn",
                    Some([mid_xy[0], mid_xy[1], w.top_z]),
                    format!(
                        "Wall top (Z={:.0}mm) stops {:.0}mm short of overhead {} '{}' underside (Z={:.0}mm).",
                        w.top_z * 1000.0,
                        gap_to_bottom_m * 1000.0,
                        s.kind,
                        s.sync_key,
                        s.bottom_z * 1000.0
                    ),
                    json!({
                        "z_gap_mm": round_n(gap_to_bottom_m * 1000.0, 1),
                        "slab_sync_key": s.sync_key,
                    }),
                    None,
                    None,
                );
            } else if protrusion_above_top_m > 0.15 && protrusion_above_top_m <= 1.2 {
                // Parapets along the perimeter of a roof (or topmost slab when roof build-up is a floor)
                // intentionally rise above the slab top and are not 3D clashes.
                let is_topmost = !candidates.iter().any(|other| other.top_z > s.top_z + 0.05);
                let perim_tol = w.thickness_m + 0.15;
                let strictly_deep_inside = |pt: [f64; 2]| -> bool {
                    s.poly.contains_point(pt) && s.poly.dist_to_boundary(pt) > perim_tol
                };
                let on_perimeter = !strictly_deep_inside([w.p0[0], w.p0[1]])
                    && !strictly_deep_inside(mid_xy)
                    && !strictly_deep_inside([w.p1[0], w.p1[1]]);
                let is_parapet = (s.kind == "roof" || is_topmost) && on_perimeter;
                if !is_parapet {
                    recorder.record(
                        w.idx,
                        "CLASH_3D",
                        "warn",
                        Some([mid_xy[0], mid_xy[1], s.top_z]),
                        format!(
                            "Wall top (Z={:.0}mm) protrudes {:.0}mm above overhead {} '{}' (Z={:.0}mm).",
                            w.top_z * 1000.0,
                            protrusion_above_top_m * 1000.0,
                            s.kind,
                            s.sync_key,
                            s.top_z * 1000.0
                        ),
                        json!({ "protrusion_mm": round_n(protrusion_above_top_m * 1000.0, 1) }),
                        None,
                        None,
                    );
                }
            }
        }
    }

    // 2. Check wall corner micro-gaps (15mm .. 450mm) and exact/near duplicates
    for i in 0..walls.len() {
        for j in (i + 1)..walls.len() {
            let wi = &walls[i];
            let wj = &walls[j];
            if (wi.base_z - wj.base_z).abs() > 0.5 {
                continue;
            }
            let z_overlap = wi.top_z.min(wj.top_z) - wi.base_z.max(wj.base_z);
            let vi = [wi.p1[0] - wi.p0[0], wi.p1[1] - wi.p0[1]];
            let vj = [wj.p1[0] - wj.p0[0], wj.p1[1] - wj.p0[1]];
            let li = vi[0].hypot(vi[1]);
            let lj = vj[0].hypot(vj[1]);
            let mut parallel_non_overlapping = false;
            if li > 1e-6 && lj > 1e-6 {
                let ui = [vi[0] / li, vi[1] / li];
                let uj = [vj[0] / lj, vj[1] / lj];
                let cos_angle = (ui[0] * uj[0] + ui[1] * uj[1]).abs();
                if cos_angle > 0.998 {
                    let perp0 = ((wj.p0[0] - wi.p0[0]) * (-ui[1])
                        + (wj.p0[1] - wi.p0[1]) * ui[0])
                        .abs();
                    let perp1 = ((wj.p1[0] - wi.p0[0]) * (-ui[1])
                        + (wj.p1[1] - wi.p0[1]) * ui[0])
                        .abs();
                    let perp_dist_m = 0.5 * (perp0 + perp1);
                    let touch_dist_m = 0.5 * (wi.thickness_m + wj.thickness_m);
                    // Face-to-face touching or separated layers (within 5mm tolerance) are NOT duplicates.
                    if perp_dist_m >= touch_dist_m - 0.005 {
                        parallel_non_overlapping = true;
                        let t0 = (wj.p0[0] - wi.p0[0]) * ui[0] + (wj.p0[1] - wi.p0[1]) * ui[1];
                        let t1 = (wj.p1[0] - wi.p0[0]) * ui[0] + (wj.p1[1] - wi.p0[1]) * ui[1];
                        let along_overlap_m = t0.max(t1).min(li) - t0.min(t1).max(0.0);
                        if along_overlap_m > 0.05 {
                            // Side-by-side parallel wall layers: neither duplicate nor unclosed corner.
                            continue;
                        }
                    }
                }
            }
            let d_same = dist_2d([wi.p0[0], wi.p0[1]], [wj.p0[0], wj.p0[1]])
                .max(dist_2d([wi.p1[0], wi.p1[1]], [wj.p1[0], wj.p1[1]]));
            let d_rev = dist_2d([wi.p0[0], wi.p0[1]], [wj.p1[0], wj.p1[1]])
                .max(dist_2d([wi.p1[0], wi.p1[1]], [wj.p0[0], wj.p0[1]]));
            let d_min = d_same.min(d_rev);
            if !parallel_non_overlapping && d_min < 0.15 && z_overlap > 0.005 {
                let mut mid = v3_scale(v3_add(wi.p0, wi.p1), 0.5);
                mid[2] = (wi.base_z + wi.top_z) * 0.5;
                recorder.record(
                    wj.idx,
                    "DUPLICATE_OVERLAP",
                    "fail",
                    Some(mid),
                    format!(
                        "Wall overlaps almost identically with '{}' (offset {:.0}mm).",
                        wi.sync_key,
                        d_min * 1000.0
                    ),
                    json!({
                        "other_sync_key": wi.sync_key,
                        "offset_mm": round_n(d_min * 1000.0, 1),
                    }),
                    None,
                    None,
                );
                continue;
            }
            for pa in [wi.p0, wi.p1] {
                for pb in [wj.p0, wj.p1] {
                    let dist = dist_2d([pa[0], pa[1]], [pb[0], pb[1]]);
                    if dist > 0.015
                        && dist <= 0.45
                        && !point_near_segment_2d(pa, wj.p0, wj.p1, 0.015)
                        && !point_near_segment_2d(pb, wi.p0, wi.p1, 0.015)
                    {
                        let mut gap_pt = v3_scale(v3_add(pa, pb), 0.5);
                        gap_pt[2] = wi.base_z + 1.5;
                        recorder.record(
                            wi.idx,
                            "WALL_CORNER_GAP",
                            "warn",
                            Some(gap_pt),
                            format!(
                                "Unclosed corner gap of {:.0}mm between '{}' and '{}'.",
                                dist * 1000.0,
                                wi.sync_key,
                                wj.sync_key
                            ),
                            json!({
                                "gap_mm": round_n(dist * 1000.0, 1),
                                "other_sync_key": wj.sync_key,
                            }),
                            None,
                            None,
                        );
                    }
                }
            }
        }
    }

    // 3. Check unsupported / floating beams
    for (bi, b) in beams.iter().enumerate() {
        let mut supported = [false, false];
        for (end_idx, pt) in [b.p0, b.p1].into_iter().enumerate() {
            for c in columns {
                if dist_2d([pt[0], pt[1]], [c.p1[0], c.p1[1]]) <= 0.25
                    && (pt[2] - c.p1[2]).abs() <= 0.30
                {
                    supported[end_idx] = true;
                    break;
                }
            }
            if !supported[end_idx] {
                for w in walls {
                    if pt[2] >= w.base_z - 0.2
                        && pt[2] <= w.top_z + 0.3
                        && point_near_segment_2d(pt, w.p0, w.p1, 0.25)
                    {
                        supported[end_idx] = true;
                        break;
                    }
                }
            }
            if !supported[end_idx] {
                for (bj, ob) in beams.iter().enumerate() {
                    if bi == bj {
                        continue;
                    }
                    if (pt[2] - ob.p0[2]).abs() <= 0.25
                        && point_near_segment_2d(pt, ob.p0, ob.p1, 0.25)
                    {
                        supported[end_idx] = true;
                        break;
                    }
                }
            }
        }
        if !supported[0] && !supported[1] {
            let mid = v3_scale(v3_add(b.p0, b.p1), 0.5);
            recorder.record(
                b.idx,
                "FLOATING_ELEMENT",
                "fail",
                Some(mid),
                format!(
                    "Beam '{}' has neither end supported by a column, structural wall, or girder (Z={:.0}mm).",
                    b.sync_key,
                    mid[2] * 1000.0
                ),
                json!({ "z_mm": round_n(mid[2] * 1000.0, 1) }),
                None,
                None,
            );
        }
    }

    // 4. Check duplicate columns
    for i in 0..columns.len() {
        for j in (i + 1)..columns.len() {
            let d = v3_norm(v3_sub(columns[i].p0, columns[j].p0));
            if d < 0.20 {
                recorder.record(
                    columns[j].idx,
                    "DUPLICATE_OVERLAP",
                    "fail",
                    Some(columns[j].p0),
                    format!(
                        "Column overlaps with '{}' (distance {:.0}mm).",
                        columns[i].sync_key,
                        d * 1000.0
                    ),
                    json!({
                        "other_sync_key": columns[i].sync_key,
                        "distance_mm": round_n(d * 1000.0, 1),
                    }),
                    None,
                    None,
                );
            }
        }
    }

    // 4b. Check room floor support (ROOM_NO_FLOOR_BELOW) when floor slabs exist on the room's level
    let floor_slabs: Vec<&SlabRec> = slabs.iter().filter(|s| s.kind == "floor").collect();
    if !floor_slabs.is_empty() {
        for r in rooms {
            let ref_xy = if let Some(pt) = r.loc_m {
                [pt[0], pt[1]]
            } else if let Some(ref poly) = r.poly {
                poly.centroid
            } else {
                continue;
            };
            let mut candidates: Vec<&SlabRec> = if !r.level_lower.is_empty() {
                floor_slabs
                    .iter()
                    .copied()
                    .filter(|s| s.level_lower == r.level_lower)
                    .collect()
            } else {
                Vec::new()
            };
            if candidates.is_empty() {
                let r_z = levels_z
                    .get(&r.level_lower)
                    .copied()
                    .or_else(|| r.loc_m.map(|p| p[2]));
                if let Some(rz) = r_z {
                    candidates = floor_slabs
                        .iter()
                        .copied()
                        .filter(|s| (s.top_z - rz).abs() <= 0.50)
                        .collect();
                }
            }
            if candidates.is_empty() {
                continue;
            }
            let supported = candidates.iter().any(|s| {
                s.poly.contains_point_buffered(ref_xy, 0.15)
                    && !s
                        .openings
                        .iter()
                        .any(|op| op.contains_point(ref_xy) && op.dist_to_boundary(ref_xy) > 0.05)
            });
            if !supported {
                let z = r
                    .loc_m
                    .map(|p| p[2])
                    .or_else(|| levels_z.get(&r.level_lower).copied())
                    .unwrap_or(0.0);
                recorder.record(
                    r.idx,
                    "ROOM_NO_FLOOR_BELOW",
                    "warn",
                    Some([ref_xy[0], ref_xy[1], z]),
                    format!(
                        "Room '{}' ({}) on level '{}' lies outside all floor slabs (or inside a slab opening) on that level.",
                        if r.name.is_empty() { &r.sync_key } else { &r.name },
                        r.sync_key,
                        r.level_raw
                    ),
                    json!({
                        "level": r.level_raw,
                        "floor_slabs_on_level": candidates.len(),
                    }),
                    None,
                    None,
                );
            }
        }
    }

    // 4c. Check overlapping area zones within the same (level, area_scheme)
    for i in 0..areas.len() {
        for j in (i + 1)..areas.len() {
            let a = &areas[i];
            let b = &areas[j];
            if a.level_lower != b.level_lower || a.scheme_lower != b.scheme_lower {
                continue;
            }
            let overlap_m2 = polygons_overlap_area_m2(&a.poly, &a.openings, &b.poly, &b.openings);
            if overlap_m2 > 0.25 {
                let mid = [
                    0.5 * (a.poly.centroid[0] + b.poly.centroid[0]),
                    0.5 * (a.poly.centroid[1] + b.poly.centroid[1]),
                    b.z_m,
                ];
                recorder.record(
                    b.idx,
                    "AREA_SCHEME_OVERLAP",
                    "warn",
                    Some(mid),
                    format!(
                        "Area '{}' overlaps '{}' in scheme '{}' on level '{}' by {:.2} m2.",
                        b.sync_key,
                        a.sync_key,
                        if b.scheme_raw.is_empty() { "default" } else { &b.scheme_raw },
                        b.level_raw,
                        overlap_m2
                    ),
                    json!({
                        "other_sync_key": a.sync_key,
                        "area_scheme": b.scheme_raw,
                        "level": b.level_raw,
                        "overlap_area_m2": round_n(overlap_m2, 2),
                    }),
                    None,
                    None,
                );
            }
        }
    }
}
