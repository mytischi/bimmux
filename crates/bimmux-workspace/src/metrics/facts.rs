use super::helpers::{
    analyze_element_mesh_m, curve_length_m, derive_storey, extract_loop_xy_m,
    extract_params_maps, infer_above_grade, lookup_fdef, matches_element, point_in_polygon_2d,
    polygon_area_2d, polygon_intersection_area_approx, resolve_insert_height_m,
    resolve_opening_area_m2, resolve_slab_z_m, MeshStats,
};
use super::{FactRow, LevelBand, SourceFacts};
use crate::config::ClassifyRule;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
struct ShaftCutout {
    poly_xy: Vec<[f64; 2]>,
    z_min_m: f64,
    z_max_m: f64,
}

// ---------------------------------------------------------------------------
// Fact Table Builder (Semantic IR + Z-Derived Storeys + SketchUp Z-Slicing)
// ---------------------------------------------------------------------------

pub(super) struct FactContext {
    pub(super) rows: Vec<FactRow>,
    pub(super) storey_envelopes: Vec<crate::zones::StoreyEnvelope>,
    pub(super) has_semantic_gfa: bool,
    pub(super) story_height_m: f64,
}

fn element_source_id(el: &Value, doc_source_id: &str) -> String {
    el.get("source_id")
        .or_else(|| el.get("source"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| doc_source_id.to_string())
}

pub fn build_source_facts(
    ir_doc: &Value,
    classify_rules: &[ClassifyRule],
    story_height_mm: f64,
    source_scope: Option<&str>,
    source_id_override: Option<&str>,
    key_prefix: Option<&str>,
) -> SourceFacts {
    build_source_facts_with_prebuilt(
        ir_doc,
        classify_rules,
        story_height_mm,
        source_scope,
        source_id_override,
        key_prefix,
        None,
    )
}

pub fn build_source_facts_with_prebuilt(
    ir_doc: &Value,
    classify_rules: &[ClassifyRule],
    story_height_mm: f64,
    source_scope: Option<&str>,
    source_id_override: Option<&str>,
    key_prefix: Option<&str>,
    prebuilt: Option<&bimmux_geom::PrebuiltMeshMap>,
) -> SourceFacts {
    let ctx = build_fact_table_inner(
        ir_doc,
        classify_rules,
        story_height_mm,
        source_scope,
        source_id_override,
        key_prefix,
        prebuilt,
    );
    let src_id = source_id_override
        .map(String::from)
        .unwrap_or_else(|| {
            ir_doc
                .get("source")
                .and_then(|s| s.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string()
        });
    let schema_ver = ir_doc
        .get("schema_version")
        .and_then(Value::as_str)
        .unwrap_or("0.1")
        .to_string();
    let els_count = ir_doc
        .get("elements")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let storey_envelopes = crate::zones::derive_storey_envelopes(
        ir_doc,
        classify_rules,
        story_height_mm,
        source_scope,
        source_id_override,
        key_prefix,
    );
    SourceFacts {
        rows: ctx.rows,
        storey_envelopes,
        elements_count: els_count,
        has_semantic_gfa: ctx.has_semantic_gfa,
        schema_version: schema_ver,
        source_id: src_id,
    }
}

fn build_fact_table_inner(
    ir_doc: &Value,
    classify_rules: &[ClassifyRule],
    story_height_mm: f64,
    source_scope: Option<&str>,
    source_id_override: Option<&str>,
    key_prefix: Option<&str>,
    prebuilt: Option<&bimmux_geom::PrebuiltMeshMap>,
) -> FactContext {
    let to_m = match ir_doc.get("units").and_then(Value::as_str).unwrap_or("mm") {
        "m" => 1.0,
        "cm" => 0.01,
        "ft" => 0.3048,
        _ => 0.001,
    };
    let story_height_m = (story_height_mm * 0.001).max(1.5);
    let doc_source_id = source_id_override.unwrap_or_else(|| {
        ir_doc
            .get("source")
            .and_then(|s| s.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
    });
    let resolve_el_source = |el: &Value| -> String {
        if let Some(ov) = source_id_override {
            ov.to_string()
        } else {
            element_source_id(el, doc_source_id)
        }
    };
    let scope_norm = source_scope
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let all_elements = ir_doc
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let elements: Vec<&Value> = all_elements
        .iter()
        .filter(|el| {
            let Some(ref want) = scope_norm else {
                return true;
            };
            resolve_el_source(el).to_lowercase() == *want
        })
        .collect();

    // 1. Levels sorted by elevation (with per-source elevation lookup so AR/KR level names never overwrite each other)
    let mut levels: Vec<LevelBand> = Vec::new();
    let mut levels_z: HashMap<String, f64> = HashMap::new();
    let mut levels_z_by_source: HashMap<(String, String), f64> = HashMap::new();
    for &el in &elements {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            let name = el
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let z_m = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * to_m;
            if !name.is_empty() {
                let src_k = resolve_el_source(el).to_lowercase();
                levels_z_by_source.insert((src_k, name.to_lowercase()), z_m);
                levels_z.entry(name.to_lowercase()).or_insert(z_m);
                if !levels.iter().any(|l| l.name.eq_ignore_ascii_case(&name) && (l.z_m - z_m).abs() < 1e-3) {
                    levels.push(LevelBand { name, z_m });
                }
            }
        }
    }
    levels.sort_by(|a, b| a.z_m.partial_cmp(&b.z_m).unwrap_or(std::cmp::Ordering::Equal));
    let lookup_level_z = |src: &str, lvl: &str| -> Option<f64> {
        let ll = lvl.to_lowercase();
        levels_z_by_source
            .get(&(src.to_lowercase(), ll.clone()))
            .or_else(|| levels_z.get(&ll))
            .copied()
    };

    // 2. System types (compound thicknesses)
    let mut sys_thick_m: HashMap<(String, String), f64> = HashMap::new();
    for st in ir_doc
        .get("system_types")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        let k = st
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let n = st
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if k.is_empty() || n.is_empty() {
            continue;
        }
        let mut thick_mm = st
            .get("thickness_mm")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if thick_mm <= 1.0 {
            if let Some(layers) = st.get("layers").and_then(Value::as_array) {
                thick_mm = layers
                    .iter()
                    .filter_map(|l| l.get("thickness_mm").and_then(Value::as_f64))
                    .sum();
            }
        }
        if thick_mm > 1.0 {
            sys_thick_m.insert((k, n), thick_mm * 0.001);
        }
    }

    // 3. Family definitions (lookup Width/Height/Category)
    let mut fam_defs: HashMap<String, &Value> = HashMap::new();
    for fd in ir_doc
        .get("family_definitions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        if let Some(k) = fd.get("key").and_then(Value::as_str) {
            fam_defs.insert(k.trim().to_lowercase(), fd);
        }
        if let Some(n) = fd.get("name").and_then(Value::as_str) {
            fam_defs.entry(n.trim().to_lowercase()).or_insert(fd);
        }
    }

    // 4. Standalone vertical shafts (`kind == "opening"`) for subtracting from floor slabs
    let mut shafts: Vec<ShaftCutout> = Vec::new();
    for &el in &elements {
        if el.get("kind").and_then(Value::as_str) != Some("opening") {
            continue;
        }
        if el.get("host_sync_key").and_then(Value::as_str).is_some() {
            continue; // wall opening, not vertical slab shaft
        }
        if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
            let (poly, z_mean) = extract_loop_xy_m(bnd, to_m);
            if poly.len() >= 3 {
                let src = element_source_id(el, doc_source_id);
                let z0 = el
                    .get("base_level")
                    .and_then(Value::as_str)
                    .and_then(|s| lookup_level_z(&src, s))
                    .unwrap_or(z_mean - 0.5);
                let z1 = el
                    .get("top_level")
                    .and_then(Value::as_str)
                    .and_then(|s| lookup_level_z(&src, s))
                    .unwrap_or(z0 + 50.0);
                shafts.push(ShaftCutout {
                    poly_xy: poly,
                    z_min_m: z0.min(z1) - 0.25,
                    z_max_m: z0.max(z1) + 0.25,
                });
            }
        }
    }

    // 5. Hosted opening areas grouped by host wall sync_key
    let mut wall_opening_areas: HashMap<String, f64> = HashMap::new();
    for &el in &elements {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        let host_sk = el
            .get("host_sync_key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if host_sk.is_empty() {
            continue;
        }
        if matches!(kind, "door" | "window" | "family_instance") {
            let area = resolve_opening_area_m2(el, &fam_defs, to_m);
            if area > 1e-4 {
                *wall_opening_areas.entry(host_sk).or_insert(0.0) += area;
            }
        }
    }

    // 6. Track which (source, storey) have explicit structural floors (to prevent 2x finish-floor double-count!)
    let mut structural_floor_storeys: HashSet<(String, String)> = HashSet::new();
    for &el in &elements {
        if el.get("kind").and_then(Value::as_str) == Some("floor")
            && el.get("structural").and_then(Value::as_bool) == Some(true)
        {
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let src = resolve_el_source(el);
                let (_, z_mean) = extract_loop_xy_m(bnd, to_m);
                let z_ref = resolve_slab_z_m(el, z_mean, &levels_z, to_m);
                let st = derive_storey(z_ref, &levels, story_height_m);
                structural_floor_storeys.insert((src.to_lowercase(), st));
            }
        }
    }

    // Pre-index stair/ramp flight segments so hosted railings without explicit `path` compute length accurately
    let scale_mm = to_m * 1000.0;
    let lvl_z_mm_global: HashMap<String, f64> = levels_z
        .iter()
        .map(|(k, &v)| (k.clone(), v * 1000.0))
        .collect();
    let mut host_flights_by_key: HashMap<String, Vec<bimmux_geom::HostFlightSegment>> =
        HashMap::new();
    for &el in &elements {
        let k = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if matches!(k.as_str(), "stair" | "ramp") {
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let fl = bimmux_geom::extract_stair_or_ramp_flights(el, scale_mm, &lvl_z_mm_global);
                if !fl.is_empty() {
                    host_flights_by_key.insert(sk.to_string(), fl);
                }
            }
        }
    }

    // 7. Build one FactRow per non-datum model element
    struct IfcRoomFootprint {
        row_idx: usize,
        source_lc: String,
        storey: String,
        outer_xy: Vec<[f64; 2]>,
        holes_xy: Vec<Vec<[f64; 2]>>,
        centroid_xy: [f64; 2],
        area_m2: f64,
    }
    let mut ifc_room_footprints: Vec<IfcRoomFootprint> = Vec::new();
    let mut rows: Vec<FactRow> = Vec::new();
    for &el in &elements {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if matches!(kind.as_str(), "level" | "grid" | "opening") || kind.is_empty() {
            continue;
        }
        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if sync_key.is_empty() {
            continue;
        }
        let source = resolve_el_source(el);
        let name = el
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let type_name = el
            .get("type_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let layer = el
            .get("layer")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let level = el
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let structural = el.get("structural").and_then(Value::as_bool);

        let fdef = lookup_fdef(el, &fam_defs);
        let category = el
            .get("category")
            .and_then(Value::as_str)
            .or_else(|| fdef.and_then(|f| f.get("category").and_then(Value::as_str)))
            .or_else(|| {
                el.get("revit")
                    .and_then(|r| r.get("category"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("")
            .to_string();

        let (mut params, num_params) = extract_params_maps(el);

        // Native declared SI quantities (Tier C from `bimmux pull --quantities`)
        let decl_area = el
            .get("quantities")
            .and_then(|q| q.get("area_m2"))
            .and_then(Value::as_f64)
            .filter(|v| *v > 1e-6);
        let decl_vol = el
            .get("quantities")
            .and_then(|q| q.get("volume_m3"))
            .and_then(Value::as_f64)
            .filter(|v| *v > 1e-6);
        let decl_len = el
            .get("quantities")
            .and_then(|q| q.get("length_m"))
            .and_then(Value::as_f64)
            .filter(|v| *v > 1e-6);

        let mut z_min_m = lookup_level_z(&source, &level).unwrap_or(0.0);
        let mut length_m: Option<(f64, &'static str)> = decl_len.map(|v| (v, "declared"));
        let mut height_m: Option<(f64, &'static str)> = None;
        let mut area_plan_m2: Option<(f64, &'static str)> = None;
        let mut area_elevation_gross_m2: Option<(f64, &'static str)> = None;
        let mut area_elevation_net_m2: Option<(f64, &'static str)> = None;
        let mut area_surface_m2: Option<(f64, &'static str)> = None;
        let mut opening_area_m2: Option<(f64, &'static str)> = None;
        let mut volume_m3: Option<(f64, &'static str)> = decl_vol.map(|v| (v, "declared"));
        let mut massing_slices: Vec<(String, f64)> = Vec::new();
        let is_ifc = el
            .get("extensions")
            .and_then(|x| x.get("ifc"))
            .is_some();
        let mut mesh_stats_opt: Option<MeshStats> = None;

        match kind.as_str() {
            "wall" => {
                let len = el
                    .get("curve")
                    .map(|c| curve_length_m(c, to_m))
                    .unwrap_or(0.0);
                let base_off = el
                    .get("base_offset")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    * to_m;
                let top_off = el
                    .get("top_offset")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    * to_m;
                let curve_z = el
                    .get("curve")
                    .and_then(|c| c.get("start"))
                    .and_then(|p| p.get(2))
                    .and_then(Value::as_f64)
                    .map(|v| v * to_m)
                    .unwrap_or(0.0);
                let base_z = levels_z
                    .get(&level.to_lowercase())
                    .copied()
                    .unwrap_or(curve_z)
                    + base_off;

                // Authoritative height: prefer top_level over stale WALL_USER_HEIGHT_PARAM
                let top_k = el
                    .get("top_level")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase();
                let constrained_h = levels_z
                    .get(&top_k)
                    .map(|tz| (*tz + top_off) - base_z)
                    .filter(|h| *h > 0.01);
                let h_m = constrained_h
                    .or_else(|| {
                        el.get("height")
                            .and_then(Value::as_f64)
                            .map(|v| v * to_m)
                            .filter(|h| *h > 0.01)
                    })
                    .unwrap_or(3.0);

                let thick_m = el
                    .get("thickness_mm")
                    .and_then(Value::as_f64)
                    .map(|v| v * 0.001)
                    .or_else(|| {
                        sys_thick_m
                            .get(&("wall".to_string(), type_name.to_lowercase()))
                            .copied()
                    })
                    .unwrap_or(0.2);

                z_min_m = base_z;
                let z_max_m = base_z + h_m;
                if length_m.is_none() && len > 1e-4 {
                    length_m = Some((len, "derived"));
                }
                height_m = Some((z_max_m, "derived"));

                let gross = len * h_m;
                if gross > 1e-4 {
                    area_elevation_gross_m2 = Some((gross, "derived"));
                    if let Some(da) = decl_area {
                        area_elevation_net_m2 = Some((da, "declared"));
                        area_surface_m2 = Some((da, "declared"));
                    } else {
                        let mut open_a = wall_opening_areas
                            .get(&sync_key.to_lowercase())
                            .copied()
                            .unwrap_or(0.0);
                        // Also subtract inline `inserts[]` if pulled with --include-inserts (without --inserts-as-instances)
                        if open_a <= 1e-4 {
                            if let Some(ins_arr) = el.get("inserts").and_then(Value::as_array) {
                                for ins in ins_arr {
                                    let iw =
                                        ins.get("width").and_then(Value::as_f64).unwrap_or(0.0)
                                            * to_m;
                                    let ih =
                                        ins.get("height").and_then(Value::as_f64).unwrap_or(0.0)
                                            * to_m;
                                    if iw > 0.05 && ih > 0.05 {
                                        open_a += iw * ih;
                                    }
                                }
                            }
                        }
                        let net = (gross - open_a).max(0.0);
                        area_elevation_net_m2 = Some((net, "derived"));
                        area_surface_m2 = Some((net, "derived"));
                    }
                }
                if volume_m3.is_none() {
                    if let Some((net_a, _)) = area_elevation_net_m2 {
                        volume_m3 = Some((net_a * thick_m, "derived"));
                    }
                }
            }
            "floor" | "roof" | "ceiling" | "toposolid" => {
                if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (outer_xy, z_mean) = extract_loop_xy_m(bnd, to_m);
                    let z_ref = resolve_slab_z_m(el, z_mean, &levels_z, to_m);
                    let thick_m = el
                        .get("thickness_mm")
                        .and_then(Value::as_f64)
                        .map(|v| v * 0.001)
                        .or_else(|| {
                            sys_thick_m
                                .get(&(kind.clone(), type_name.to_lowercase()))
                                .copied()
                        })
                        .unwrap_or(match kind.as_str() {
                            "ceiling" => 0.02,
                            "roof" => 0.25,
                            _ => 0.2,
                        });
                    let z_max_m = if kind == "roof" {
                        z_min_m = z_ref;
                        z_ref + thick_m
                    } else {
                        z_min_m = z_ref - thick_m;
                        z_ref
                    };
                    height_m = Some((z_max_m, "derived"));

                    if let Some(da) = decl_area {
                        area_plan_m2 = Some((da, "declared"));
                        area_surface_m2 = Some((da, "declared"));
                    } else if outer_xy.len() >= 3 {
                        let mut net_area = polygon_area_2d(&outer_xy);
                        if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                            for op in openings {
                                let segs = op
                                    .as_array()
                                    .or_else(|| op.get("boundary").and_then(Value::as_array));
                                if let Some(s) = segs {
                                    let (hole, _) = extract_loop_xy_m(s, to_m);
                                    if hole.len() >= 3 {
                                        net_area = (net_area - polygon_area_2d(&hole)).max(0.0);
                                    }
                                }
                            }
                        }
                        // Subtract overlapping vertical shafts (`kind == "opening"`) from floor slabs
                        if kind == "floor" {
                            for sh in &shafts {
                                if z_ref >= sh.z_min_m && z_ref <= sh.z_max_m {
                                    let cut = polygon_intersection_area_approx(&outer_xy, &sh.poly_xy);
                                    if cut > 1e-4 {
                                        net_area = (net_area - cut).max(0.0);
                                    }
                                }
                            }
                        }
                        if net_area > 1e-4 {
                            area_plan_m2 = Some((net_area, "derived"));
                            if kind == "roof" {
                                let slope = el
                                    .get("slope_deg")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0)
                                    .clamp(0.0, 75.0);
                                let cos_s = slope.to_radians().cos().max(0.25);
                                area_surface_m2 = Some((net_area / cos_s, "derived"));
                            } else {
                                area_surface_m2 = Some((net_area, "derived"));
                            }
                        }
                    }
                    if volume_m3.is_none() {
                        if let Some((a, _)) = area_plan_m2 {
                            volume_m3 = Some((a * thick_m, "derived"));
                        }
                    }
                }
            }
            "room" | "area" => {
                if let Some(scheme) = el.get("area_scheme").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    params.entry("areascheme".to_string()).or_insert_with(|| scheme.to_string());
                    params.entry("area_scheme".to_string()).or_insert_with(|| scheme.to_string());
                }
                if let Some(a) = el
                    .get("area_m2")
                    .and_then(Value::as_f64)
                    .filter(|v| *v > 1e-6)
                    .or(decl_area)
                {
                    area_plan_m2 = Some((a, "declared"));
                } else if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (poly, z_mean) = extract_loop_xy_m(bnd, to_m);
                    if poly.len() >= 3 {
                        z_min_m = z_mean;
                        area_plan_m2 = Some((polygon_area_2d(&poly), "derived"));
                    }
                }
                if let Some(v) = el
                    .get("volume_m3")
                    .and_then(Value::as_f64)
                    .filter(|v| *v > 1e-6)
                {
                    volume_m3 = Some((v, "declared"));
                }
                if let Some(loc) = el.get("location").and_then(Value::as_array) {
                    if let Some(z) = loc.get(2).and_then(Value::as_f64) {
                        if !levels_z.contains_key(&level.to_lowercase()) {
                            z_min_m = z * to_m;
                        }
                    }
                }
            }
            "mass" => {
                let mut footprint_m2: Option<f64> = None;
                if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (poly, z_mean) = extract_loop_xy_m(bnd, to_m);
                    if poly.len() >= 3 {
                        if !levels_z.contains_key(&level.to_lowercase()) {
                            z_min_m = z_mean;
                        }
                        let a = polygon_area_2d(&poly);
                        if a > 1e-4 {
                            footprint_m2 = Some(a);
                        }
                    }
                }
                let h_m = el
                    .get("height_m")
                    .and_then(Value::as_f64)
                    .or_else(|| el.get("height").and_then(Value::as_f64).map(|v| v * to_m))
                    .unwrap_or(0.0);
                if h_m > 0.01 {
                    height_m = Some((z_min_m + h_m, "derived"));
                }
                if let Some(slices) = el.get("mass_slices").and_then(Value::as_array) {
                    let mut sum_a = 0.0;
                    for sl in slices {
                        let a = sl.get("area_m2").and_then(Value::as_f64).unwrap_or(0.0);
                        if a > 1e-4 {
                            let lbl = sl
                                .get("storey")
                                .or_else(|| sl.get("level"))
                                .and_then(Value::as_str)
                                .unwrap_or("Slice")
                                .to_string();
                            massing_slices.push((lbl, a));
                            sum_a += a;
                        }
                    }
                    if sum_a > 1e-4 {
                        area_plan_m2 = Some((sum_a, "derived"));
                    }
                }
                if area_plan_m2.is_none() {
                    if let Some(a) = el.get("area_m2").and_then(Value::as_f64).filter(|v| *v > 1e-4).or(decl_area) {
                        area_plan_m2 = Some((a, "declared"));
                    } else if let Some(fp) = footprint_m2 {
                        area_plan_m2 = Some((fp, "derived"));
                    }
                }
                if volume_m3.is_none() {
                    if let Some(v) = el.get("volume_m3").and_then(Value::as_f64).filter(|v| *v > 1e-4) {
                        volume_m3 = Some((v, "declared"));
                    } else if let Some(fp) = footprint_m2 {
                        if h_m > 0.01 {
                            volume_m3 = Some((fp * h_m, "derived"));
                        }
                    }
                }
            }
            "property_line" | "site_boundary" => {
                if let Some(a) = el.get("area_m2").and_then(Value::as_f64).filter(|v| *v > 1e-4).or(decl_area) {
                    area_plan_m2 = Some((a, "declared"));
                } else if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (poly, _) = extract_loop_xy_m(bnd, to_m);
                    if poly.len() >= 3 {
                        let a = polygon_area_2d(&poly);
                        if a > 1e-4 {
                            area_plan_m2 = Some((a, "derived"));
                        }
                    }
                }
            }
            "window" | "door" | "family_instance" | "component_family" => {
                if kind == "component_family" {
                    let prebuilt_el = prebuilt.and_then(|m| m.get(&sync_key));
                    if let Some(m_stats) = analyze_element_mesh_m(
                        el,
                        to_m,
                        &levels,
                        story_height_m,
                        !is_ifc,
                        prebuilt_el,
                    ) {
                        z_min_m = m_stats.z_min_m;
                        height_m = Some((m_stats.z_max_m, "derived"));
                        area_surface_m2 = Some((m_stats.surface_area_m2, "derived"));
                        if let Some(v) = m_stats.closed_volume_m3 {
                            if volume_m3.is_none() {
                                volume_m3 = Some((v, "derived"));
                            }
                        }
                        mesh_stats_opt = Some(m_stats);
                    }
                }
                if mesh_stats_opt.is_none() {
                    let loc_z = el
                        .get("location")
                        .and_then(Value::as_array)
                        .and_then(|a| a.get(2))
                        .and_then(Value::as_f64)
                        .map(|z| z * to_m);
                    let base_z = loc_z
                        .filter(|z| z.abs() > 1e-4)
                        .or_else(|| levels_z.get(&level.to_lowercase()).copied())
                        .unwrap_or(0.0);
                    let h_m = resolve_insert_height_m(el, &fam_defs, to_m);
                    z_min_m = base_z;
                    let z_max_m = base_z + h_m;
                    if z_max_m > 0.01 {
                        height_m = Some((z_max_m, "derived"));
                    }
                }
                let op_a = resolve_opening_area_m2(el, &fam_defs, to_m);
                if op_a > 1e-4 {
                    opening_area_m2 = Some((op_a, "derived"));
                }
            }
            "column" => {
                let bp_z = el
                    .get("base_point")
                    .and_then(Value::as_array)
                    .and_then(|a| a.get(2))
                    .and_then(Value::as_f64)
                    .map(|z| z * to_m)
                    .unwrap_or(z_min_m);
                let h_m = el
                    .get("height")
                    .and_then(Value::as_f64)
                    .map(|v| v * to_m)
                    .unwrap_or(3.0);
                z_min_m = bp_z;
                let z_max_m = bp_z + h_m;
                height_m = Some((z_max_m, "derived"));
                if length_m.is_none() {
                    length_m = Some((h_m, "derived"));
                }
                if volume_m3.is_none() {
                    let w = el.get("width_mm").and_then(Value::as_f64).unwrap_or(300.0) * 0.001;
                    let d = el.get("depth_mm").and_then(Value::as_f64).unwrap_or(300.0) * 0.001;
                    let area = if bimmux_geom::is_round_column(el) {
                        std::f64::consts::FRAC_PI_4 * w * w
                    } else {
                        w * d
                    };
                    volume_m3 = Some((area * h_m, "derived"));
                }
            }
            "beam" | "pipe" | "duct" | "conduit" | "cable_tray" => {
                let len = el
                    .get("curve")
                    .map(|c| curve_length_m(c, to_m))
                    .unwrap_or(0.0);
                if let Some(c) = el.get("curve") {
                    let z0 = c
                        .get("start")
                        .and_then(|p| p.get(2))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        * to_m;
                    let z1 = c
                        .get("end")
                        .and_then(|p| p.get(2))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        * to_m;
                    z_min_m = z0.min(z1);
                    if z0.max(z1) > 0.01 {
                        height_m = Some((z0.max(z1), "derived"));
                    }
                }
                if length_m.is_none() && len > 1e-4 {
                    length_m = Some((len, "derived"));
                }
                if kind == "beam" && volume_m3.is_none() && len > 1e-4 {
                    let w = el.get("width_mm").and_then(Value::as_f64).unwrap_or(300.0) * 0.001;
                    let d = el.get("depth_mm").and_then(Value::as_f64).unwrap_or(500.0) * 0.001;
                    volume_m3 = Some((w * d * len, "derived"));
                }
            }
            "stair" | "ramp" => {
                let scale_mm = to_m * 1000.0;
                let lvl_z_mm: HashMap<String, f64> = levels_z
                    .iter()
                    .map(|(k, &v)| (k.clone(), v * 1000.0))
                    .collect();
                let flights = bimmux_geom::extract_stair_or_ramp_flights(el, scale_mm, &lvl_z_mm);
                let mut run_len_m = 0.0;
                let mut run_area_m2 = 0.0;
                let mut min_z_mm = f64::INFINITY;
                let mut max_z_mm = f64::NEG_INFINITY;
                for fl in &flights {
                    let l_m = (fl.p1[0] - fl.p0[0]).hypot(fl.p1[1] - fl.p0[1]) * 0.001;
                    run_len_m += l_m;
                    run_area_m2 += l_m * (fl.width_mm * 0.001);
                    min_z_mm = min_z_mm.min(fl.p0[2]).min(fl.p1[2]);
                    max_z_mm = max_z_mm.max(fl.p0[2]).max(fl.p1[2]);
                }
                if let Some(landings) = el.get("landings").and_then(Value::as_array) {
                    for landing in landings {
                        if let Some(bnd) = landing.get("boundary").and_then(Value::as_array) {
                            let (poly, _) = extract_loop_xy_m(bnd, to_m);
                            if poly.len() >= 3 {
                                run_area_m2 += polygon_area_2d(&poly);
                            }
                        }
                    }
                }
                if kind == "ramp" && run_area_m2 <= 1e-4 {
                    if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                        let (poly, _) = extract_loop_xy_m(bnd, to_m);
                        if poly.len() >= 3 {
                            run_area_m2 = polygon_area_2d(&poly);
                        }
                    }
                }
                if min_z_mm.is_finite() {
                    z_min_m = min_z_mm * 0.001;
                }
                if min_z_mm.is_finite() && max_z_mm.is_finite() {
                    let rise_mm = (max_z_mm - min_z_mm).abs();
                    if rise_mm > 10.0 {
                        height_m = Some((rise_mm * 0.001, "derived"));
                    }
                }
                if length_m.is_none() && run_len_m > 1e-4 {
                    length_m = Some((run_len_m, "derived"));
                }
                if area_plan_m2.is_none() {
                    if let Some(da) = decl_area {
                        area_plan_m2 = Some((da, "declared"));
                    } else if run_area_m2 > 1e-4 {
                        area_plan_m2 = Some((run_area_m2, "derived"));
                    }
                }
                if volume_m3.is_none() {
                    let mesh_opt = if kind == "stair" {
                        bimmux_geom::build_stair_mesh(el, scale_mm, &lvl_z_mm)
                    } else {
                        bimmux_geom::build_ramp_mesh(el, scale_mm, &lvl_z_mm)
                    };
                    if let Some(m) = mesh_opt {
                        let v_m3 = bimmux_geom::mesh_signed_volume(&m).abs() * 1e-9;
                        if v_m3 > 1e-5 {
                            volume_m3 = Some((v_m3, "derived"));
                        }
                    }
                }
            }
            "railing" => {
                let mut total_len_m = 0.0;
                let mut min_z_m = f64::INFINITY;
                let mut max_z_m = f64::NEG_INFINITY;
                if let Some(segs) = el.get("path").and_then(Value::as_array) {
                    for seg in segs {
                        total_len_m += curve_length_m(seg, to_m);
                        for key in ["start", "end"] {
                            if let Some(z) = seg
                                .get(key)
                                .and_then(Value::as_array)
                                .and_then(|a| a.get(2))
                                .and_then(Value::as_f64)
                            {
                                let zm = z * to_m;
                                min_z_m = min_z_m.min(zm);
                                max_z_m = max_z_m.max(zm);
                            }
                        }
                    }
                }
                if total_len_m <= 1e-4 {
                    if let Some(hk) = el
                        .get("host_sync_key")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if let Some(flights) = host_flights_by_key.get(hk) {
                            let side = el
                                .get("side")
                                .and_then(Value::as_str)
                                .unwrap_or("left")
                                .trim()
                                .to_lowercase();
                            let side_mult = if side == "both" { 2.0 } else { 1.0 };
                            for fl in flights {
                                let dx = fl.p1[0] - fl.p0[0];
                                let dy = fl.p1[1] - fl.p0[1];
                                let dz = fl.p1[2] - fl.p0[2];
                                total_len_m += (dx * dx + dy * dy + dz * dz).sqrt() * 0.001 * side_mult;
                                min_z_m = min_z_m.min(fl.p0[2] * 0.001).min(fl.p1[2] * 0.001);
                                max_z_m = max_z_m.max(fl.p0[2] * 0.001).max(fl.p1[2] * 0.001);
                            }
                        }
                    }
                }
                let rail_h_m = el
                    .get("height")
                    .and_then(Value::as_f64)
                    .map(|v| v * to_m)
                    .unwrap_or(bimmux_ir::defaults::geometry_defaults().railing_height_mm * 0.001);
                if min_z_m.is_finite() {
                    z_min_m = min_z_m;
                }
                let top_z_m = if max_z_m.is_finite() {
                    max_z_m + rail_h_m
                } else {
                    z_min_m + rail_h_m
                };
                if top_z_m > 0.01 {
                    height_m = Some((top_z_m, "derived"));
                }
                if length_m.is_none() && total_len_m > 1e-4 {
                    length_m = Some((total_len_m, "derived"));
                }
                if area_plan_m2.is_none() {
                    if let Some(da) = decl_area {
                        area_plan_m2 = Some((da, "declared"));
                    }
                }
            }
            "direct_shape" => {
                let allow_massing_slice =
                    !is_ifc && (category.is_empty() || category.eq_ignore_ascii_case("OST_GenericModel"));
                let prebuilt_el = prebuilt.and_then(|m| m.get(&sync_key));
                if let Some(m_stats) = analyze_element_mesh_m(
                    el,
                    to_m,
                    &levels,
                    story_height_m,
                    allow_massing_slice,
                    prebuilt_el,
                ) {
                    z_min_m = m_stats.z_min_m;
                    let basis = if is_ifc { "derived" } else { "approximate" };
                    height_m = Some((m_stats.z_max_m, basis));
                    area_surface_m2 = Some((m_stats.surface_area_m2, basis));
                    if let Some(v) = m_stats.closed_volume_m3 {
                        if volume_m3.is_none() {
                            volume_m3 = Some((v, basis));
                        }
                    }
                    if !m_stats.slices.is_empty() {
                        let total_slice_a: f64 = m_stats.slices.iter().map(|(_, a)| *a).sum();
                        if total_slice_a > 1e-3 {
                            area_plan_m2 = Some((total_slice_a, "approximate"));
                        }
                        massing_slices = m_stats.slices.clone();
                    } else if !is_ifc && m_stats.xy_footprint_m2 > 1e-3 {
                        area_plan_m2 = Some((m_stats.xy_footprint_m2, "approximate"));
                    }
                    mesh_stats_opt = Some(m_stats);
                }
            }
            _ => {}
        }

        let storey = derive_storey(z_min_m, &levels, story_height_m);
        let level_elev_m = levels_z
            .get(&level.to_lowercase())
            .copied()
            .unwrap_or(z_min_m);
        let above_grade = infer_above_grade(&params, &level, &storey, level_elev_m);

        let out_sync_key = match key_prefix {
            Some(p) if !p.is_empty() => format!("{}{}", p, sync_key),
            _ => sync_key,
        };

        let mut row = FactRow {
            sync_key: out_sync_key,
            source,
            kind,
            category,
            class: String::new(),
            level,
            storey,
            type_name,
            name,
            layer,
            structural,
            above_grade,
            is_ifc,
            params,
            num_params,
            length_m,
            height_m,
            area_plan_m2,
            area_elevation_gross_m2,
            area_elevation_net_m2,
            area_surface_m2,
            opening_area_m2,
            volume_m3,
            massing_slices,
        };

        // First-match-wins classification
        let mut assigned_class = "unclassified".to_string();
        for rule in classify_rules {
            if matches_element(&row, &rule.matcher) {
                assigned_class = rule.class.clone();
                break;
            }
        }
        // Anti-double-count guard: if a storey has explicit structural floors, demote non-structural floors on that storey to finish_floor
        if assigned_class == "gfa_slab"
            && row.kind == "floor"
            && row.structural == Some(false)
            && structural_floor_storeys.contains(&(row.source.to_lowercase(), row.storey.clone()))
        {
            assigned_class = "finish_floor".to_string();
        }
        row.class = assigned_class;

        // Honest Tier C (declared Qto_*) or Tier B (mesh-derived) quantities for classified
        // direct_shape / component_family BIM elements (e.g. IFC slabs, roofs, walls, windows).
        if matches!(row.kind.as_str(), "direct_shape" | "component_family") {
            let ifc_qto = el
                .get("extensions")
                .and_then(|x| x.get("ifc"))
                .and_then(|i| i.get("quantities"))
                .and_then(Value::as_object);
            let lookup_ifc_qto = |suffix: &str| -> Option<f64> {
                let map = ifc_qto?;
                for (k, v) in map {
                    let tail = k.rsplit('.').next().unwrap_or(k);
                    if tail.eq_ignore_ascii_case(suffix) {
                        if let Some(n) = v.as_f64().filter(|n| *n > 1e-6) {
                            return Some(n);
                        }
                    }
                }
                None
            };

            match row.class.as_str() {
                "gfa_slab" | "finish_floor" => {
                    if let Some(da) = decl_area {
                        row.area_plan_m2 = Some((da, "declared"));
                        row.area_surface_m2 = Some((da, "declared"));
                    } else if let Some(ref ms) = mesh_stats_opt {
                        if ms.xy_footprint_m2 > 1e-4 {
                            row.area_plan_m2 = Some((ms.xy_footprint_m2, "derived"));
                            row.area_surface_m2 = Some((ms.upward_surface_area_m2, "derived"));
                        }
                    }
                    // Semantic slabs must never fall back to SketchUp Z-slicing proxy
                    row.massing_slices.clear();
                }
                "roof" => {
                    if let Some(da) = decl_area {
                        row.area_plan_m2 = Some((da, "declared"));
                        row.area_surface_m2 = Some((da, "declared"));
                    } else if let Some(ref ms) = mesh_stats_opt {
                        if ms.xy_footprint_m2 > 1e-4 {
                            row.area_plan_m2 = Some((ms.xy_footprint_m2, "derived"));
                            row.area_surface_m2 = Some((ms.upward_surface_area_m2, "derived"));
                        }
                    }
                    row.massing_slices.clear();
                }
                "facade" | "interior_wall" => {
                    let gsa = lookup_ifc_qto("GrossSideArea");
                    let nsa = lookup_ifc_qto("NetSideArea");
                    if let Some(g) = gsa {
                        row.area_elevation_gross_m2 = Some((g, "declared"));
                    } else if let Some(da) = decl_area {
                        row.area_elevation_gross_m2 = Some((da, "declared"));
                    } else if let Some(ref ms) = mesh_stats_opt {
                        let one_side = 0.5 * ms.vertical_area_m2;
                        if one_side > 1e-4 {
                            row.area_elevation_gross_m2 = Some((one_side, "derived"));
                        }
                    }
                    if let Some(n) = nsa {
                        row.area_elevation_net_m2 = Some((n, "declared"));
                        row.area_surface_m2 = Some((n, "declared"));
                    } else if let Some(da) = decl_area {
                        row.area_elevation_net_m2 = Some((da, "declared"));
                        row.area_surface_m2 = Some((da, "declared"));
                    } else if let Some((gross, basis)) = row.area_elevation_gross_m2 {
                        row.area_elevation_net_m2 = Some((gross, basis));
                        row.area_surface_m2 = Some((gross, basis));
                    }
                    // Walls are never floor slabs
                    row.area_plan_m2 = None;
                    row.massing_slices.clear();
                }
                "glazing" | "door" => {
                    if let Some(da) = decl_area {
                        row.opening_area_m2 = Some((da, "declared"));
                    } else if row.opening_area_m2.is_none() {
                        if let Some(ref ms) = mesh_stats_opt {
                            let h = (ms.z_max_m - ms.z_min_m).max(0.0);
                            let dx = ms.x_span_m.max(0.0);
                            let dy = ms.y_span_m.max(0.0);
                            let span = dx.max(dy);
                            let thin = dx.min(dy);
                            let area = if h > 0.05 && span > 0.05 && thin < 0.5 * span {
                                span * h
                            } else {
                                0.5 * ms.vertical_area_m2
                            };
                            if area > 1e-4 {
                                row.opening_area_m2 = Some((area, "derived"));
                            }
                        }
                    }
                    row.area_plan_m2 = None;
                    row.massing_slices.clear();
                }
                "structure" | "mep" | "ceiling" | "interior_fixture" => {
                    row.massing_slices.clear();
                    if row.is_ifc {
                        row.area_plan_m2 = decl_area.map(|da| (da, "declared"));
                    }
                }
                _ => {}
            }
        }
        let row_idx = rows.len();
        if row.is_ifc && row.kind == "room" && row.class == "room" {
            let mut outer_xy: Vec<[f64; 2]> = Vec::new();
            let mut holes_xy: Vec<Vec<[f64; 2]>> = Vec::new();
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let (poly, _) = extract_loop_xy_m(bnd, to_m);
                if poly.len() >= 3 {
                    outer_xy = poly;
                }
            }
            if let Some(ops) = el.get("openings").and_then(Value::as_array) {
                for op in ops {
                    let segs = op
                        .as_array()
                        .or_else(|| op.get("boundary").and_then(Value::as_array));
                    if let Some(s) = segs {
                        let (hp, _) = extract_loop_xy_m(s, to_m);
                        if hp.len() >= 3 {
                            holes_xy.push(hp);
                        }
                    }
                }
            }
            let centroid_opt = el
                .get("location")
                .and_then(Value::as_array)
                .and_then(|a| Some([a.first()?.as_f64()? * to_m, a.get(1)?.as_f64()? * to_m]))
                .or_else(|| {
                    if outer_xy.len() >= 3 {
                        let n = outer_xy.len() as f64;
                        let sx: f64 = outer_xy.iter().map(|p| p[0]).sum();
                        let sy: f64 = outer_xy.iter().map(|p| p[1]).sum();
                        Some([sx / n, sy / n])
                    } else {
                        None
                    }
                });
            let area_m2 = row
                .area_plan_m2
                .map(|(a, _)| a)
                .unwrap_or_else(|| polygon_area_2d(&outer_xy));
            if let Some(centroid_xy) = centroid_opt {
                if area_m2 > 1e-3 && (!outer_xy.is_empty() || centroid_xy[0].is_finite()) {
                    ifc_room_footprints.push(IfcRoomFootprint {
                        row_idx,
                        source_lc: row.source.to_lowercase(),
                        storey: row.storey.clone(),
                        outer_xy,
                        holes_xy,
                        centroid_xy,
                        area_m2,
                    });
                }
            }
        }
        rows.push(row);
    }

    // Anti-double-count guard for IFC Area Schemes exported as IfcSpace (ARC-150):
    // When an IFC space polygon (excluding holes) encloses the centroid of at least one strictly
    // smaller IFC room on the same (source, storey), classify it as `area_zone` instead of `room`
    // so built-in `nia` does not sum aggregate gross/net area zones together with atomic rooms.
    if ifc_room_footprints.len() >= 2 {
        let mut zone_row_indices: HashSet<usize> = HashSet::new();
        for (i, a) in ifc_room_footprints.iter().enumerate() {
            if a.outer_xy.len() < 3 {
                continue;
            }
            let contains_smaller = ifc_room_footprints.iter().enumerate().any(|(j, b)| {
                if i == j || a.source_lc != b.source_lc || a.storey != b.storey {
                    return false;
                }
                if !(a.area_m2 > b.area_m2 * 1.01 && a.area_m2 > b.area_m2 + 0.5) {
                    return false;
                }
                if !point_in_polygon_2d(b.centroid_xy, &a.outer_xy) {
                    return false;
                }
                !a.holes_xy
                    .iter()
                    .any(|h| point_in_polygon_2d(b.centroid_xy, h))
            });
            if contains_smaller {
                zone_row_indices.insert(a.row_idx);
            }
        }
        for idx in zone_row_indices {
            if let Some(r) = rows.get_mut(idx) {
                r.class = "area_zone".to_string();
            }
        }
    }

    let has_semantic_gfa = rows.iter().any(|r| {
        r.class == "gfa_slab"
            && (r.kind != "direct_shape"
                || r.is_ifc
                || (!r.category.is_empty() && !r.category.eq_ignore_ascii_case("OST_GenericModel")))
    });

    // If a model has NO semantic floors (e.g., pure SketchUp `.skp` massing), promote Z-sliced
    // untyped generic direct_shape volumes to `gfa_slab` proxy.
    // NEVER promote IFC elements or elements with explicit BIM `OST_*` categories (walls, columns, etc.)!
    if !has_semantic_gfa {
        for r in &mut rows {
            let is_generic_cat =
                r.category.is_empty() || r.category.eq_ignore_ascii_case("OST_GenericModel");
            if r.kind == "direct_shape"
                && !r.is_ifc
                && is_generic_cat
                && r.class != "site"
                && r.class != "glazing"
                && !r.massing_slices.is_empty()
            {
                r.class = "gfa_slab".to_string();
            }
        }
    }

    FactContext {
        rows,
        storey_envelopes: Vec::new(),
        has_semantic_gfa,
        story_height_m,
    }
}

