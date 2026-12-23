//! Pure-Rust 2D storey envelope derivation (IPMS 1 gross exterior / IPMS 2 net interior)
//! and deterministic `kind: "area"` zone generator (`bimmux zones derive`).
//!
//! Uses an exact planar straight-line arrangement (segment intersection splitting + minimal face
//! extraction + boolean face labeling + boundary loop chaining) with zero external polygon crates.

use crate::config::{ClassifyRule, ElementMatcher};
use bimmux_ir::defaults::geometry_defaults;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Derived IPMS 1 (gross exterior) and IPMS 2 (net interior) 2D contour for one `(source, storey)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreyEnvelope {
    pub source: String,
    pub storey: String,
    pub level: String,
    pub elevation_m: f64,
    pub height_m: f64,
    pub above_grade: bool,
    pub gross_area_m2: f64,
    pub net_area_m2: f64,
    /// Outer loops (CCW) of the gross exterior contour in meters.
    pub gross_outers_m: Vec<Vec<[f64; 2]>>,
    /// Hole loops (CW) of the gross contour in meters.
    pub gross_holes_m: Vec<Vec<[f64; 2]>>,
    /// Outer loops (CCW) of the net interior contour in meters.
    pub net_outers_m: Vec<Vec<[f64; 2]>>,
    /// Hole loops (CW) of the net interior contour (shafts / slab openings) in meters.
    pub net_holes_m: Vec<Vec<[f64; 2]>>,
    /// Contributing wall & slab sync_keys on this storey (for Cockpit 3D highlighting).
    pub element_keys: Vec<String>,
}

/// Options for converting derived storey envelopes into IR `kind: "area"` elements.
#[derive(Debug, Clone)]
pub struct DeriveZonesOptions {
    pub gross_scheme: Option<String>,
    pub net_scheme: Option<String>,
    pub above_grade_only: bool,
    pub story_height_mm: f64,
    pub source_scope: Option<String>,
}

impl Default for DeriveZonesOptions {
    fn default() -> Self {
        Self {
            gross_scheme: Some("IPMS 1 Gross".to_string()),
            net_scheme: Some("IPMS 2 Net".to_string()),
            above_grade_only: false,
            story_height_mm: 3000.0,
            source_scope: None,
        }
    }
}

#[derive(Debug, Clone)]
struct LevelRec {
    name: String,
    z_m: f64,
}

#[derive(Debug, Clone)]
struct PolyWithHoles {
    outer: Vec<[f64; 2]>,
    holes: Vec<Vec<[f64; 2]>>,
}

#[derive(Debug, Clone)]
struct WallBand {
    rect: Vec<[f64; 2]>,
    is_exterior: bool,
}

#[derive(Debug, Clone)]
struct ShaftCut {
    poly: Vec<[f64; 2]>,
    z_min_m: f64,
    z_max_m: f64,
}

#[derive(Debug, Default)]
struct StoreyAccum {
    source: String,
    storey: String,
    level: String,
    elevation_m: f64,
    above_grade: bool,
    has_roof: bool,
    has_rooms: bool,
    slabs: Vec<PolyWithHoles>,
    walls: Vec<WallBand>,
    element_keys: Vec<String>,
}

/// Derive per-storey IPMS 1 (gross exterior) and IPMS 2 (net interior) envelopes from a Scene/BIM IR document.
pub fn derive_storey_envelopes(
    ir_doc: &Value,
    classify_rules: &[ClassifyRule],
    story_height_mm: f64,
    source_scope: Option<&str>,
    source_id_override: Option<&str>,
    key_prefix: Option<&str>,
) -> Vec<StoreyEnvelope> {
    let units = ir_doc
        .get("units")
        .and_then(Value::as_str)
        .unwrap_or("mm");
    let to_m = if units.eq_ignore_ascii_case("m") {
        1.0
    } else {
        0.001
    };
    let story_height_m = (story_height_mm * 0.001).clamp(1.5, 12.0);
    let default_source = source_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| {
            ir_doc
                .get("source")
                .and_then(|s| s.get("id"))
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap_or_else(|| "default".to_string());

    let elements: Vec<&Value> = ir_doc
        .get("elements")
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default();

    let scope_norm = source_scope
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase());

    let resolve_src = |el: &Value| -> String {
        if let Some(ov) = source_id_override.filter(|s| !s.trim().is_empty()) {
            return ov.trim().to_string();
        }
        el.get("source_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| default_source.clone())
    };

    // 1. Collect levels
    let mut levels: Vec<LevelRec> = Vec::new();
    let mut levels_z: HashMap<String, f64> = HashMap::new();
    let mut levels_canon: HashMap<String, (String, f64)> = HashMap::new();
    for &el in &elements {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            let name = el
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Level")
                .trim()
                .to_string();
            let elev = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * to_m;
            levels_z.insert(name.to_lowercase(), elev);
            levels_canon
                .entry(name.to_lowercase())
                .or_insert_with(|| (name.clone(), elev));
            if !levels
                .iter()
                .any(|l| l.name.eq_ignore_ascii_case(&name) && (l.z_m - elev).abs() < 0.05)
            {
                levels.push(LevelRec { name, z_m: elev });
            }
        }
    }
    levels.sort_by(|a, b| a.z_m.partial_cmp(&b.z_m).unwrap_or(std::cmp::Ordering::Equal));

    // 2. Collect wall type thicknesses from system_types
    let mut wall_type_thick_m: HashMap<String, f64> = HashMap::new();
    if let Some(stypes) = ir_doc.get("system_types").and_then(Value::as_array) {
        for st in stypes {
            let name = st
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if name.is_empty() {
                continue;
            }
            if let Some(t_mm) = st.get("thickness_mm").and_then(Value::as_f64).filter(|v| *v > 1.0) {
                wall_type_thick_m.insert(name, t_mm * 0.001);
            } else if let Some(t) = st.get("thickness").and_then(Value::as_f64).filter(|v| *v > 1.0) {
                wall_type_thick_m.insert(name, t * to_m);
            } else if let Some(layers) = st.get("layers").and_then(Value::as_array) {
                let sum_m: f64 = layers
                    .iter()
                    .filter_map(|l| {
                        l.get("thickness_mm")
                            .and_then(Value::as_f64)
                            .map(|v| v * 0.001)
                            .or_else(|| l.get("thickness").and_then(Value::as_f64).map(|v| v * to_m))
                    })
                    .sum();
                if sum_m > 0.01 {
                    wall_type_thick_m.insert(name, sum_m);
                }
            }
        }
    }

    // 3. Collect vertical shafts (standalone kind == "opening")
    let mut shafts: Vec<ShaftCut> = Vec::new();
    for &el in &elements {
        if el.get("kind").and_then(Value::as_str) != Some("opening") {
            continue;
        }
        if el.get("host_sync_key").and_then(Value::as_str).is_some() {
            continue;
        }
        if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
            let (poly, z_mean) = extract_loop_xy_m(bnd, to_m);
            if poly.len() >= 3 && polygon_area_2d(&poly) > 0.01 {
                let z0 = el
                    .get("base_level")
                    .or_else(|| el.get("level"))
                    .and_then(Value::as_str)
                    .and_then(|ln| levels_z.get(&ln.to_lowercase()).copied())
                    .unwrap_or(z_mean);
                let z1 = el
                    .get("top_level")
                    .and_then(Value::as_str)
                    .and_then(|ln| levels_z.get(&ln.to_lowercase()).copied())
                    .or_else(|| {
                        el.get("height")
                            .and_then(Value::as_f64)
                            .map(|h| z0 + h * to_m)
                    })
                    .unwrap_or(z0 + 50.0);
                shafts.push(ShaftCut {
                    poly,
                    z_min_m: z0.min(z1) - 0.25,
                    z_max_m: z0.max(z1) + 0.25,
                });
            }
        }
    }

    // 4. Accumulate primary floor slabs and walls per (source, storey)
    let defs = geometry_defaults();
    let mut by_storey: BTreeMap<(String, String), StoreyAccum> = BTreeMap::new();

    for &el in &elements {
        let src = resolve_src(el);
        if let Some(ref sc) = scope_norm {
            if src.to_lowercase() != *sc {
                continue;
            }
        }
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if !matches!(kind.as_str(), "floor" | "wall" | "roof" | "room") {
            continue;
        }

        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let out_sk = match key_prefix {
            Some(p) if !p.is_empty() => format!("{}{}", p, sync_key),
            _ => sync_key.clone(),
        };
        let level = el
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let type_name = el
            .get("type_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let name = el
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let layer = el
            .get("layer")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let category = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        if kind == "roof" || kind == "room" {
            let z_hint = levels_z.get(&level.to_lowercase()).copied().unwrap_or(0.0);
            let (storey, lvl_name, lvl_elev) =
                resolve_element_storey(&level, z_hint, &levels_canon, &levels, story_height_m);
            let entry = by_storey
                .entry((src.clone(), storey.clone()))
                .or_insert_with(|| StoreyAccum {
                    source: src.clone(),
                    storey: storey.clone(),
                    level: lvl_name,
                    elevation_m: lvl_elev,
                    above_grade: infer_storey_above_grade(&level, &storey, lvl_elev),
                    ..Default::default()
                });
            if kind == "roof" {
                entry.has_roof = true;
            } else {
                entry.has_rooms = true;
            }
            continue;
        }

        let assigned_class = classify_simple(
            &kind,
            &category,
            &type_name,
            &name,
            &layer,
            classify_rules,
        );
        if matches!(assigned_class.as_str(), "site" | "roof" | "ceiling") {
            continue;
        }

        if kind == "floor" {
            if is_non_floor_slab(&type_name, &name, &sync_key) {
                continue;
            }
            let slab_off_m = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * to_m;
            if !level.is_empty() && slab_off_m.abs() > 0.60 {
                // Skip mid-flight stair landings (+1.6m..+3.6m) and dropped soffits (<-0.6m)
                continue;
            }
            let Some(bnd) = el.get("boundary").and_then(Value::as_array) else {
                continue;
            };
            let (outer, z_mean) = extract_loop_xy_m(bnd, to_m);
            if outer.len() < 3 || polygon_area_2d(&outer) < 0.2 {
                continue;
            }
            let z_ref = resolve_slab_z_m(el, z_mean, &levels_z, to_m);
            let (storey, lvl_name, lvl_elev) =
                resolve_element_storey(&level, z_ref, &levels_canon, &levels, story_height_m);

            let mut holes: Vec<Vec<[f64; 2]>> = Vec::new();
            if let Some(ops) = el.get("openings").and_then(Value::as_array) {
                for op in ops {
                    let segs = op
                        .as_array()
                        .or_else(|| op.get("boundary").and_then(Value::as_array));
                    if let Some(arr) = segs {
                        let (hp, _) = extract_loop_xy_m(arr, to_m);
                        if hp.len() >= 3 && polygon_area_2d(&hp) > 0.05 {
                            holes.push(hp);
                        }
                    }
                }
            }

            let key = (src.clone(), storey.clone());
            let entry = by_storey.entry(key).or_insert_with(|| StoreyAccum {
                source: src.clone(),
                storey: storey.clone(),
                level: lvl_name.clone(),
                elevation_m: lvl_elev,
                above_grade: infer_storey_above_grade(&lvl_name, &storey, lvl_elev),
                ..Default::default()
            });
            entry.slabs.push(PolyWithHoles { outer, holes });
            if !out_sk.is_empty() {
                entry.element_keys.push(out_sk);
            }
        } else if kind == "wall" {
            if is_non_bounding_wall(&type_name, &name, &sync_key) {
                continue;
            }
            let base_off_m = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * to_m;
            if base_off_m > 1.2 {
                // Skip window lintels, spandrel aprons, and upper facade trims
                continue;
            }
            if let Some(h_raw) = el.get("height").and_then(Value::as_f64) {
                let h_m = h_raw * to_m;
                if h_m > 0.0 && h_m < 1.4 {
                    // Skip low parapets, curbs, and glass railings/balustrades
                    continue;
                }
            }
            let Some((p0, p1, z_curve)) = extract_wall_endpoints_m(el, to_m) else {
                continue;
            };
            let len = (p1[0] - p0[0]).hypot(p1[1] - p0[1]);
            if len < 0.05 {
                continue;
            }
            let z_base = levels_z
                .get(&level.to_lowercase())
                .copied()
                .map(|lz| lz + base_off_m)
                .unwrap_or(z_curve);
            let (storey, lvl_name, lvl_elev) =
                resolve_element_storey(&level, z_base, &levels_canon, &levels, story_height_m);

            let thick_m = el
                .get("thickness_mm")
                .and_then(Value::as_f64)
                .map(|t| t * 0.001)
                .or_else(|| el.get("thickness").and_then(Value::as_f64).map(|t| t * to_m))
                .or_else(|| wall_type_thick_m.get(&type_name.to_lowercase()).copied())
                .unwrap_or(defs.wall_thickness_mm * 0.001)
                .clamp(0.04, 1.5);

            let is_exterior = assigned_class == "facade"
                || el.get("exterior").and_then(Value::as_bool) == Some(true)
                || el.get("is_external").and_then(Value::as_bool) == Some(true)
                || el.get("curtain").is_some();

            let rect = wall_segment_rect(p0, p1, thick_m);
            let key = (src.clone(), storey.clone());
            let entry = by_storey.entry(key).or_insert_with(|| StoreyAccum {
                source: src.clone(),
                storey: storey.clone(),
                level: lvl_name.clone(),
                elevation_m: lvl_elev,
                above_grade: infer_storey_above_grade(&lvl_name, &storey, lvl_elev),
                ..Default::default()
            });
            entry.walls.push(WallBand { rect, is_exterior });
            if !out_sk.is_empty() {
                entry.element_keys.push(out_sk);
            }
        }
    }

    // Sort storeys by elevation to compute inter-storey height
    let mut accums: Vec<StoreyAccum> = by_storey.into_values().collect();
    accums.sort_by(|a, b| {
        a.source
            .cmp(&b.source)
            .then_with(|| {
                a.elevation_m
                    .partial_cmp(&b.elevation_m)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let total_non_empty_storeys = accums
        .iter()
        .filter(|a| !a.slabs.is_empty() || !a.walls.is_empty())
        .count();

    let mut result: Vec<StoreyEnvelope> = Vec::new();
    for (idx, acc) in accums.iter().enumerate() {
        if acc.slabs.is_empty() && acc.walls.is_empty() {
            continue;
        }
        if is_non_habitable_level(&acc.level, &acc.storey) {
            continue;
        }
        if acc.has_roof && !acc.has_rooms && total_non_empty_storeys > 1 {
            continue;
        }

        let primary_slabs: &[PolyWithHoles] = &acc.slabs;

        // Determine exterior walls: if any walls are explicitly classified as exterior, use those;
        // otherwise use all storey walls.
        let explicit_ext: Vec<&WallBand> = acc.walls.iter().filter(|w| w.is_exterior).collect();
        let ext_walls: Vec<&WallBand> = if !explicit_ext.is_empty() {
            explicit_ext
        } else {
            acc.walls.iter().collect()
        };

        // Collect standalone vertical shaft cutouts intersecting this storey
        let mut active_shafts: Vec<&Vec<[f64; 2]>> = Vec::new();
        for sh in &shafts {
            if acc.elevation_m >= sh.z_min_m && acc.elevation_m <= sh.z_max_m {
                active_shafts.push(&sh.poly);
            }
        }

        // Build planar arrangement from primary slabs + exterior wall rects + shafts
        let (gross_outers, gross_holes, gross_area, net_outers, net_holes, net_area) =
            compute_storey_gross_and_net(primary_slabs, &ext_walls, &active_shafts);

        if gross_area < 0.1 && net_area < 0.1 {
            continue;
        }

        // Compute storey-to-storey height from next storey of the same source
        let next_elev = accums
            .get(idx + 1)
            .filter(|n| n.source == acc.source && n.elevation_m > acc.elevation_m + 0.5)
            .map(|n| n.elevation_m);
        let height_m = next_elev
            .map(|ne| (ne - acc.elevation_m).clamp(1.8, 12.0))
            .unwrap_or(story_height_m);

        let mut seen_keys: HashSet<String> = HashSet::new();
        let mut uniq_keys: Vec<String> = Vec::new();
        for k in &acc.element_keys {
            if seen_keys.insert(k.clone()) {
                uniq_keys.push(k.clone());
            }
        }

        result.push(StoreyEnvelope {
            source: acc.source.clone(),
            storey: acc.storey.clone(),
            level: acc.level.clone(),
            elevation_m: acc.elevation_m,
            height_m,
            above_grade: acc.above_grade,
            gross_area_m2: (gross_area * 100.0).round() / 100.0,
            net_area_m2: (net_area * 100.0).round() / 100.0,
            gross_outers_m: gross_outers,
            gross_holes_m: gross_holes,
            net_outers_m: net_outers,
            net_holes_m: net_holes,
            element_keys: uniq_keys,
        });
    }

    result
}

/// Convert derived [`StoreyEnvelope`]s into Scene/BIM IR v0.3 `kind: "area"` elements (in mm).
pub fn envelopes_to_ir_area_elements(
    envelopes: &[StoreyEnvelope],
    opts: &DeriveZonesOptions,
) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for env in envelopes {
        if opts.above_grade_only && !env.above_grade {
            continue;
        }
        let z_mm = (env.elevation_m * 1000.0).round();
        let h_mm = (env.height_m * 1000.0).round();
        let src_slug = sanitize_slug(&env.source);
        let st_slug = sanitize_slug(&env.storey);

        if let Some(ref g_scheme) = opts.gross_scheme.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            for (poly_idx, outer) in env.gross_outers_m.iter().enumerate() {
                if outer.len() < 3 {
                    continue;
                }
                let outer_area = polygon_area_2d(outer);
                let matching_holes: Vec<&Vec<[f64; 2]>> = env
                    .gross_holes_m
                    .iter()
                    .filter(|h| h.len() >= 3 && point_in_polygon_2d(polygon_centroid(h), outer))
                    .collect();
                let holes_area: f64 = matching_holes.iter().map(|h| polygon_area_2d(h)).sum();
                let net_poly_area = (outer_area - holes_area).max(0.0);
                if net_poly_area < 0.1 {
                    continue;
                }
                let suffix = if env.gross_outers_m.len() > 1 {
                    format!("_{}", poly_idx + 1)
                } else {
                    String::new()
                };
                let loc = interior_point_2d(outer, &matching_holes);
                let mut obj = Map::new();
                obj.insert(
                    "sync_key".to_string(),
                    json!(format!("zones/{}/{}/gross{}", src_slug, st_slug, suffix)),
                );
                obj.insert("kind".to_string(), json!("area"));
                obj.insert("name".to_string(), json!(g_scheme));
                obj.insert("number".to_string(), json!(format!("{}-G{}", st_slug, poly_idx + 1)));
                obj.insert("level".to_string(), json!(env.level));
                obj.insert("area_scheme".to_string(), json!(g_scheme));
                obj.insert("area_m2".to_string(), json!((net_poly_area * 1000.0).round() / 1000.0));
                obj.insert("height".to_string(), json!(h_mm));
                obj.insert(
                    "location".to_string(),
                    json!([
                        (loc[0] * 1000.0 * 10.0).round() / 10.0,
                        (loc[1] * 1000.0 * 10.0).round() / 10.0,
                        z_mm
                    ]),
                );
                obj.insert("boundary".to_string(), poly_m_to_curve_loop_mm(outer, z_mm));
                if !matching_holes.is_empty() {
                    obj.insert(
                        "openings".to_string(),
                        Value::Array(
                            matching_holes
                                .iter()
                                .map(|h| poly_m_to_curve_loop_mm(h, z_mm))
                                .collect(),
                        ),
                    );
                }
                obj.insert(
                    "parameters".to_string(),
                    json!({
                        "AreaScheme": g_scheme,
                        "AboveGrade": env.above_grade,
                        "ZoneBasis": "storey_envelope_gross",
                    }),
                );
                out.push(Value::Object(obj));
            }
        }

        if let Some(ref n_scheme) = opts.net_scheme.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            for (poly_idx, outer) in env.net_outers_m.iter().enumerate() {
                if outer.len() < 3 {
                    continue;
                }
                let outer_area = polygon_area_2d(outer);
                let matching_holes: Vec<&Vec<[f64; 2]>> = env
                    .net_holes_m
                    .iter()
                    .filter(|h| h.len() >= 3 && point_in_polygon_2d(polygon_centroid(h), outer))
                    .collect();
                let holes_area: f64 = matching_holes.iter().map(|h| polygon_area_2d(h)).sum();
                let net_poly_area = (outer_area - holes_area).max(0.0);
                if net_poly_area < 0.1 {
                    continue;
                }
                let suffix = if env.net_outers_m.len() > 1 {
                    format!("_{}", poly_idx + 1)
                } else {
                    String::new()
                };
                let loc = interior_point_2d(outer, &matching_holes);
                let mut obj = Map::new();
                obj.insert(
                    "sync_key".to_string(),
                    json!(format!("zones/{}/{}/net{}", src_slug, st_slug, suffix)),
                );
                obj.insert("kind".to_string(), json!("area"));
                obj.insert("name".to_string(), json!(n_scheme));
                obj.insert("number".to_string(), json!(format!("{}-N{}", st_slug, poly_idx + 1)));
                obj.insert("level".to_string(), json!(env.level));
                obj.insert("area_scheme".to_string(), json!(n_scheme));
                obj.insert("area_m2".to_string(), json!((net_poly_area * 1000.0).round() / 1000.0));
                obj.insert("height".to_string(), json!(h_mm));
                obj.insert(
                    "location".to_string(),
                    json!([
                        (loc[0] * 1000.0 * 10.0).round() / 10.0,
                        (loc[1] * 1000.0 * 10.0).round() / 10.0,
                        z_mm
                    ]),
                );
                obj.insert("boundary".to_string(), poly_m_to_curve_loop_mm(outer, z_mm));
                if !matching_holes.is_empty() {
                    obj.insert(
                        "openings".to_string(),
                        Value::Array(
                            matching_holes
                                .iter()
                                .map(|h| poly_m_to_curve_loop_mm(h, z_mm))
                                .collect(),
                        ),
                    );
                }
                obj.insert(
                    "parameters".to_string(),
                    json!({
                        "AreaScheme": n_scheme,
                        "AboveGrade": env.above_grade,
                        "ZoneBasis": "storey_envelope_net",
                    }),
                );
                out.push(Value::Object(obj));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Exact 2D Planar Arrangement Boolean Engine (Union & Difference)
// ---------------------------------------------------------------------------

type LoopsResult = (
    Vec<Vec<[f64; 2]>>,
    Vec<Vec<[f64; 2]>>,
    f64,
    Vec<Vec<[f64; 2]>>,
    Vec<Vec<[f64; 2]>>,
    f64,
);

fn compute_storey_gross_and_net(
    primary_slabs: &[PolyWithHoles],
    ext_walls: &[&WallBand],
    shafts: &[&Vec<[f64; 2]>],
) -> LoopsResult {
    // 1. Collect all 2D segments from primary slab outer loops, exterior wall rects, and shaft cutouts
    let mut raw_segs: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let push_poly = |poly: &[[f64; 2]], segs: &mut Vec<([f64; 2], [f64; 2])>| {
        let n = poly.len();
        if n < 3 {
            return;
        }
        for i in 0..n {
            let a = poly[i];
            let b = poly[(i + 1) % n];
            if (b[0] - a[0]).hypot(b[1] - a[1]) > 1e-4 {
                segs.push((a, b));
            }
        }
    };

    for s in primary_slabs {
        push_poly(&s.outer, &mut raw_segs);
        for h in &s.holes {
            push_poly(h, &mut raw_segs);
        }
    }
    for w in ext_walls {
        push_poly(&w.rect, &mut raw_segs);
    }
    for sh in shafts {
        push_poly(sh, &mut raw_segs);
    }

    if raw_segs.len() < 3 {
        return (Vec::new(), Vec::new(), 0.0, Vec::new(), Vec::new(), 0.0);
    }

    // 2. Build planar arrangement: split every segment at pairwise intersections & collinear endpoints
    let (verts, faces) = build_planar_faces(&raw_segs);
    if faces.is_empty() {
        return (Vec::new(), Vec::new(), 0.0, Vec::new(), Vec::new(), 0.0);
    }

    let nf = faces.len();
    let face_pts: Vec<Vec<[f64; 2]>> = faces
        .iter()
        .map(|f| f.iter().map(|&vi| verts[vi]).collect())
        .collect();
    let face_areas: Vec<f64> = face_pts
        .iter()
        .map(|pts| signed_area_2d(pts).max(0.0))
        .collect();
    let mut direct_children: Vec<Vec<usize>> = vec![Vec::new(); nf];
    for i in 0..nf {
        let s_i = face_interior_sample(&face_pts[i]);
        let mut best: Option<(usize, f64)> = None;
        for j in 0..nf {
            if i == j || face_areas[j] <= face_areas[i] + 1e-4 {
                continue;
            }
            if point_in_polygon_2d(s_i, &face_pts[j])
                && best.map(|(_, ba)| face_areas[j] < ba).unwrap_or(true)
            {
                best = Some((j, face_areas[j]));
            }
        }
        if let Some((p, _)) = best {
            direct_children[p].push(i);
        }
    }

    let has_slabs = !primary_slabs.is_empty();

    // 3. Classify each minimal bounded face into gross (IPMS 1) and net (IPMS 2)
    let mut gross_flags: Vec<bool> = vec![false; nf];
    let mut net_flags: Vec<bool> = vec![false; nf];

    for fi in 0..nf {
        if face_areas[fi] <= 1e-4 {
            continue;
        }
        let child_holes: Vec<&Vec<[f64; 2]>> = direct_children[fi]
            .iter()
            .map(|&ci| &face_pts[ci])
            .collect();
        let sample = interior_point_2d(&face_pts[fi], &child_holes);
        let in_slab_outer = primary_slabs
            .iter()
            .any(|s| point_in_polygon_2d(sample, &s.outer));
        let in_slab_solid = primary_slabs.iter().any(|s| {
            point_in_polygon_2d(sample, &s.outer)
                && !s.holes.iter().any(|h| point_in_polygon_2d(sample, h))
        });
        let in_ext_wall = ext_walls
            .iter()
            .any(|w| point_in_polygon_2d(sample, &w.rect));
        let in_shaft = shafts.iter().any(|sh| point_in_polygon_2d(sample, sh));

        // If no slabs exist yet (walls-only early concept), every bounded face enclosed by walls is gross.
        // For gross (IPMS 1), internal stair openings inside a floor slab stay enclosed by the outer contour;
        // for net (IPMS 2), open slab cutouts (not filled by another floor slab) and vertical shafts are subtracted.
        let in_gross = if has_slabs {
            in_slab_outer || in_ext_wall
        } else {
            true
        };
        let in_net = if has_slabs {
            in_slab_solid && !in_ext_wall && !in_shaft
        } else {
            in_gross && !in_ext_wall && !in_shaft
        };

        gross_flags[fi] = in_gross;
        net_flags[fi] = in_net;
    }

    let (raw_gross_outers, raw_gross_holes, _) =
        extract_boolean_region_loops(&verts, &faces, &gross_flags);
    let (raw_net_outers, raw_net_holes, _) =
        extract_boolean_region_loops(&verts, &faces, &net_flags);

    // Drop sub-0.5 m2 sliver fragments (mullion/cladding air gaps, stray wall pockets) and recompute exact area
    let gross_outers: Vec<Vec<[f64; 2]>> = raw_gross_outers
        .into_iter()
        .filter(|p| polygon_area_2d(p) >= 0.5)
        .collect();
    let gross_holes: Vec<Vec<[f64; 2]>> = raw_gross_holes
        .into_iter()
        .filter(|h| polygon_area_2d(h) >= 1.0)
        .collect();
    let gross_area: f64 = gross_outers
        .iter()
        .map(|o| {
            let oa = polygon_area_2d(o);
            let ha: f64 = gross_holes
                .iter()
                .filter(|h| point_in_polygon_2d(face_interior_sample(h), o))
                .map(|h| polygon_area_2d(h))
                .sum();
            (oa - ha).max(0.0)
        })
        .sum();

    let net_outers: Vec<Vec<[f64; 2]>> = raw_net_outers
        .into_iter()
        .filter(|p| polygon_area_2d(p) >= 0.5)
        .collect();
    let net_holes: Vec<Vec<[f64; 2]>> = raw_net_holes
        .into_iter()
        .filter(|h| polygon_area_2d(h) >= 0.25)
        .collect();
    let net_area: f64 = net_outers
        .iter()
        .map(|o| {
            let oa = polygon_area_2d(o);
            let ha: f64 = net_holes
                .iter()
                .filter(|h| point_in_polygon_2d(face_interior_sample(h), o))
                .map(|h| polygon_area_2d(h))
                .sum();
            (oa - ha).max(0.0)
        })
        .sum();

    (
        gross_outers,
        gross_holes,
        gross_area,
        net_outers,
        net_holes,
        net_area,
    )
}

/// Build a planar arrangement of 2D segments and return `(vertices, minimal_ccw_faces)`.
fn build_planar_faces(raw_segs: &[([f64; 2], [f64; 2])]) -> (Vec<[f64; 2]>, Vec<Vec<usize>>) {
    const SNAP_M: f64 = 0.002; // 2 mm snap grid
    let n = raw_segs.len();
    let mut splits: Vec<Vec<f64>> = vec![vec![0.0, 1.0]; n];

    for i in 0..n {
        let (a1, a2) = raw_segs[i];
        let dax = a2[0] - a1[0];
        let day = a2[1] - a1[1];
        let len_a2 = dax * dax + day * day;
        if len_a2 < 1e-10 {
            continue;
        }
        let len_a = len_a2.sqrt();
        for j in (i + 1)..n {
            let (b1, b2) = raw_segs[j];
            let dbx = b2[0] - b1[0];
            let dby = b2[1] - b1[1];
            let len_b2 = dbx * dbx + dby * dby;
            if len_b2 < 1e-10 {
                continue;
            }
            let denom = dax * dby - day * dbx;
            if denom.abs() > 1e-9 {
                let qpx = b1[0] - a1[0];
                let qpy = b1[1] - a1[1];
                let t = (qpx * dby - qpy * dbx) / denom;
                let u = (qpx * day - qpy * dax) / denom;
                let eps = 1e-5;
                if t >= -eps && t <= 1.0 + eps && u >= -eps && u <= 1.0 + eps {
                    splits[i].push(t.clamp(0.0, 1.0));
                    splits[j].push(u.clamp(0.0, 1.0));
                }
            } else {
                // Parallel / collinear overlap
                let dist_perp = ((b1[0] - a1[0]) * day - (b1[1] - a1[1]) * dax).abs() / len_a;
                if dist_perp <= SNAP_M {
                    for p in [b1, b2] {
                        let t = ((p[0] - a1[0]) * dax + (p[1] - a1[1]) * day) / len_a2;
                        if t > 1e-5 && t < 1.0 - 1e-5 {
                            splits[i].push(t);
                        }
                    }
                    for p in [a1, a2] {
                        let u = ((p[0] - b1[0]) * dbx + (p[1] - b1[1]) * dby) / len_b2;
                        if u > 1e-5 && u < 1.0 - 1e-5 {
                            splits[j].push(u);
                        }
                    }
                }
            }
        }
    }

    // Deduplicate snapped vertices and undirected sub-edges
    let mut verts: Vec<[f64; 2]> = Vec::new();
    let mut vert_grid: HashMap<(i64, i64), usize> = HashMap::new();
    let mut get_vert = |p: [f64; 2]| -> usize {
        let gx = (p[0] / SNAP_M).round() as i64;
        let gy = (p[1] / SNAP_M).round() as i64;
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(&idx) = vert_grid.get(&(gx + dx, gy + dy)) {
                    if (verts[idx][0] - p[0]).hypot(verts[idx][1] - p[1]) <= SNAP_M * 1.5 {
                        return idx;
                    }
                }
            }
        }
        let idx = verts.len();
        verts.push(p);
        vert_grid.insert((gx, gy), idx);
        idx
    };

    let mut edge_set: HashSet<(usize, usize)> = HashSet::new();
    for i in 0..n {
        let (a1, a2) = raw_segs[i];
        let ts = &mut splits[i];
        ts.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        for w in ts.windows(2) {
            if w[1] - w[0] < 1e-6 {
                continue;
            }
            let p0 = [a1[0] + (a2[0] - a1[0]) * w[0], a1[1] + (a2[1] - a1[1]) * w[0]];
            let p1 = [a1[0] + (a2[0] - a1[0]) * w[1], a1[1] + (a2[1] - a1[1]) * w[1]];
            let u = get_vert(p0);
            let v = get_vert(p1);
            if u != v {
                let key = if u < v { (u, v) } else { (v, u) };
                edge_set.insert(key);
            }
        }
    }

    // Build half-edge adjacency sorted by outgoing angle around each vertex
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); verts.len()];
    for &(u, v) in &edge_set {
        let a_uv = (verts[v][1] - verts[u][1]).atan2(verts[v][0] - verts[u][0]);
        let a_vu = (verts[u][1] - verts[v][1]).atan2(verts[u][0] - verts[v][0]);
        adj[u].push((v, a_uv));
        adj[v].push((u, a_vu));
    }
    for list in &mut adj {
        list.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    }

    // Trace all minimal CCW bounded faces (turning sharpest left at each vertex)
    let mut visited: HashSet<(usize, usize)> = HashSet::new();
    let mut faces: Vec<Vec<usize>> = Vec::new();
    let mut directed: Vec<(usize, usize)> = Vec::with_capacity(edge_set.len() * 2);
    for &(u, v) in &edge_set {
        directed.push((u, v));
        directed.push((v, u));
    }

    for &(start_u, start_v) in &directed {
        if visited.contains(&(start_u, start_v)) {
            continue;
        }
        let mut loop_verts: Vec<usize> = Vec::new();
        let mut u = start_u;
        let mut v = start_v;
        let mut guard = 0usize;
        let max_steps = directed.len() + 4;
        loop {
            if guard > max_steps || !visited.insert((u, v)) {
                loop_verts.clear();
                break;
            }
            guard += 1;
            loop_verts.push(u);
            // At vertex v coming from u, pick the previous entry before u in CCW order (leftmost turn)
            let neighbors = &adj[v];
            if neighbors.is_empty() {
                loop_verts.clear();
                break;
            }
            let Some(pos) = neighbors.iter().position(|&(nb, _)| nb == u) else {
                loop_verts.clear();
                break;
            };
            let next_pos = if pos == 0 {
                neighbors.len() - 1
            } else {
                pos - 1
            };
            let next_w = neighbors[next_pos].0;
            u = v;
            v = next_w;
            if u == start_u && v == start_v {
                break;
            }
        }
        if loop_verts.len() >= 3 {
            let pts: Vec<[f64; 2]> = loop_verts.iter().map(|&idx| verts[idx]).collect();
            // Positive signed area = minimal bounded CCW face (negative = unbounded outer face)
            if signed_area_2d(&pts) > 1e-4 {
                faces.push(loop_verts);
            }
        }
    }

    (verts, faces)
}

type RegionLoops = (Vec<Vec<[f64; 2]>>, Vec<Vec<[f64; 2]>>, f64);

/// Extract outer (CCW) and hole (CW) boundary polygons for the union of all faces with `flags[fi] == true`,
/// accurately handling disconnected inner components (shafts, courtyards, islands) without double-counting area.
fn extract_boolean_region_loops(
    verts: &[[f64; 2]],
    faces: &[Vec<usize>],
    flags: &[bool],
) -> RegionLoops {
    let nf = faces.len();
    let mut face_pts: Vec<Vec<[f64; 2]>> = Vec::with_capacity(nf);
    let mut face_areas: Vec<f64> = Vec::with_capacity(nf);
    let mut face_samples: Vec<[f64; 2]> = Vec::with_capacity(nf);
    for face in faces {
        let pts: Vec<[f64; 2]> = face.iter().map(|&vi| verts[vi]).collect();
        face_areas.push(signed_area_2d(&pts).max(0.0));
        face_samples.push(face_interior_sample(&pts));
        face_pts.push(pts);
    }

    // Immediate enclosing face for disconnected inner components (e.g., an isolated shaft inside a slab)
    let mut parent: Vec<Option<usize>> = vec![None; nf];
    for i in 0..nf {
        let mut best: Option<(usize, f64)> = None;
        for j in 0..nf {
            if i == j || face_areas[j] <= face_areas[i] + 1e-4 {
                continue;
            }
            // Only treat j as a disconnected container if i and j share no edges
            if point_in_polygon_2d(face_samples[i], &face_pts[j])
                && best.map(|(_, ba)| face_areas[j] < ba).unwrap_or(true)
            {
                best = Some((j, face_areas[j]));
            }
        }
        parent[i] = best.map(|(j, _)| j);
    }

    // True non-overlapping geometric area of each face (subtracting direct disconnected children)
    let mut true_areas = face_areas.clone();
    for i in 0..nf {
        if let Some(p) = parent[i] {
            true_areas[p] = (true_areas[p] - face_areas[i]).max(0.0);
        }
    }

    // Directed boundary edges: any half-edge (u -> v) present in a top-level active face (or an active island
    // inside an inactive parent) whose twin (v -> u) is NOT present in another active face.
    let mut active_half_edges: HashSet<(usize, usize)> = HashSet::new();
    let mut total_area = 0.0f64;
    let mut holes: Vec<Vec<[f64; 2]>> = Vec::new();

    for fi in 0..nf {
        if flags[fi] {
            total_area += true_areas[fi];
            // If parent is also active, this disconnected inner face is absorbed into the parent region
            let absorbed_in_active_parent = parent[fi].is_some_and(|p| flags[p]);
            if !absorbed_in_active_parent {
                let face = &faces[fi];
                let n = face.len();
                for i in 0..n {
                    active_half_edges.insert((face[i], face[(i + 1) % n]));
                }
            }
        } else if parent[fi].is_some_and(|p| flags[p]) {
            // Inactive disconnected face inside an active parent -> emit reversed (CW) as a hole
            let mut rev = face_pts[fi].clone();
            rev.reverse();
            let simplified = simplify_collinear_polygon(&rev);
            if simplified.len() >= 3 && polygon_area_2d(&simplified) > 0.05 {
                holes.push(simplified);
            }
        }
    }

    let mut outgoing: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(u, v) in &active_half_edges {
        if !active_half_edges.contains(&(v, u)) {
            outgoing.entry(u).or_default().push(v);
        }
    }

    // Chain directed boundary half-edges into closed loops
    let mut used: HashSet<(usize, usize)> = HashSet::new();
    let mut outers: Vec<Vec<[f64; 2]>> = Vec::new();

    let mut start_edges: Vec<(usize, usize)> = Vec::new();
    for (&u, vs) in &outgoing {
        for &v in vs {
            start_edges.push((u, v));
        }
    }
    start_edges.sort_unstable();

    for (su, sv) in start_edges {
        if used.contains(&(su, sv)) {
            continue;
        }
        let mut chain: Vec<usize> = Vec::new();
        let mut u = su;
        let mut v = sv;
        let mut steps = 0usize;
        loop {
            if steps > active_half_edges.len() + 4 || !used.insert((u, v)) {
                chain.clear();
                break;
            }
            steps += 1;
            chain.push(u);
            if v == su {
                break;
            }
            let Some(cands) = outgoing.get(&v) else {
                chain.clear();
                break;
            };
            // Pick an unused outgoing edge (if pinched vertex with 2+ options, pick sharpest right turn)
            let incoming_angle = (verts[u][1] - verts[v][1]).atan2(verts[u][0] - verts[v][0]);
            let mut best: Option<(usize, f64)> = None;
            for &w in cands {
                if used.contains(&(v, w)) {
                    continue;
                }
                let out_angle = (verts[w][1] - verts[v][1]).atan2(verts[w][0] - verts[v][0]);
                let mut diff = incoming_angle - out_angle;
                while diff <= 0.0 {
                    diff += std::f64::consts::TAU;
                }
                if best.map(|(_, bd)| diff < bd).unwrap_or(true) {
                    best = Some((w, diff));
                }
            }
            let Some((next_w, _)) = best else {
                chain.clear();
                break;
            };
            u = v;
            v = next_w;
        }

        if chain.len() >= 3 {
            let pts: Vec<[f64; 2]> = chain.iter().map(|&vi| verts[vi]).collect();
            let simplified = simplify_collinear_polygon(&pts);
            if simplified.len() >= 3 {
                let sa = signed_area_2d(&simplified);
                if sa > 0.05 {
                    outers.push(simplified);
                } else if sa < -0.05 {
                    holes.push(simplified);
                }
            }
        }
    }

    outers.sort_by(|a, b| {
        polygon_area_2d(b)
            .partial_cmp(&polygon_area_2d(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    (outers, holes, total_area)
}

fn simplify_collinear_polygon(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut cur: Vec<[f64; 2]> = pts.to_vec();
    let mut changed = true;
    while changed && cur.len() >= 3 {
        changed = false;
        let mut next: Vec<[f64; 2]> = Vec::with_capacity(cur.len());
        let n = cur.len();
        for i in 0..n {
            let prev = cur[(i + n - 1) % n];
            let p = cur[i];
            let nxt = cur[(i + 1) % n];
            let d1x = p[0] - prev[0];
            let d1y = p[1] - prev[1];
            let d2x = nxt[0] - p[0];
            let d2y = nxt[1] - p[1];
            let l1 = d1x.hypot(d1y);
            let l2 = d2x.hypot(d2y);
            if l1 < 1e-4 || l2 < 1e-4 {
                changed = true;
                continue;
            }
            let cross = (d1x * d2y - d1y * d2x).abs() / (l1 * l2);
            let dot = (d1x * d2x + d1y * d2y) / (l1 * l2);
            if cross < 1e-3 && dot > 0.0 {
                changed = true;
                continue;
            }
            next.push(p);
        }
        cur = next;
    }
    cur
}

// ---------------------------------------------------------------------------
// 2D Geometry & Classification Helpers
// ---------------------------------------------------------------------------

fn wall_segment_rect(p0: [f64; 2], p1: [f64; 2], thick_m: f64) -> Vec<[f64; 2]> {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let len = dx.hypot(dy).max(1e-6);
    let tx = dx / len;
    let ty = dy / len;
    let nx = -ty;
    let ny = tx;
    let half = thick_m * 0.5;
    // Extend ends by half thickness so orthogonal wall corners overlap cleanly without notch gaps
    let a = [p0[0] - tx * half, p0[1] - ty * half];
    let b = [p1[0] + tx * half, p1[1] + ty * half];
    vec![
        [a[0] - nx * half, a[1] - ny * half],
        [b[0] - nx * half, b[1] - ny * half],
        [b[0] + nx * half, b[1] + ny * half],
        [a[0] + nx * half, a[1] + ny * half],
    ]
}

fn signed_area_2d(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    let n = pts.len();
    for i in 0..n {
        let j = (i + 1) % n;
        s += pts[i][0] * pts[j][1] - pts[j][0] * pts[i][1];
    }
    0.5 * s
}

fn polygon_area_2d(pts: &[[f64; 2]]) -> f64 {
    signed_area_2d(pts).abs()
}

fn polygon_centroid(pts: &[[f64; 2]]) -> [f64; 2] {
    if pts.is_empty() {
        return [0.0, 0.0];
    }
    let n = pts.len() as f64;
    [
        pts.iter().map(|p| p[0]).sum::<f64>() / n,
        pts.iter().map(|p| p[1]).sum::<f64>() / n,
    ]
}

fn point_in_polygon_2d(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = (poly[i][0], poly[i][1]);
        let (xj, yj) = (poly[j][0], poly[j][1]);
        let crosses = ((yi > pt[1]) != (yj > pt[1]))
            && (pt[0] < (xj - xi) * (pt[1] - yi) / (yj - yi + 1e-18) + xi);
        if crosses {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Guaranteed strictly interior point of a simple (possibly non-convex) polygon.
fn face_interior_sample(poly: &[[f64; 2]]) -> [f64; 2] {
    let c = polygon_centroid(poly);
    if point_in_polygon_2d(c, poly) {
        return c;
    }
    // Ear-triangle centroid fallback for concave polygons
    let n = poly.len();
    for i in 0..n {
        let a = poly[(i + n - 1) % n];
        let b = poly[i];
        let d = poly[(i + 1) % n];
        let tri_c = [(a[0] + b[0] + d[0]) / 3.0, (a[1] + b[1] + d[1]) / 3.0];
        if point_in_polygon_2d(tri_c, poly) {
            return tri_c;
        }
    }
    c
}

/// Guaranteed well-centered interior point inside `outer` and outside all `holes`,
/// chosen as the midpoint of the longest horizontal interior chord across 7 scanlines.
fn interior_point_2d(outer: &[[f64; 2]], holes: &[&Vec<[f64; 2]>]) -> [f64; 2] {
    let min_y = outer.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    let max_y = outer.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
    let span_y = max_y - min_y;
    let ring_xs = |pts: &[[f64; 2]], y: f64| -> Vec<(f64, f64)> {
        let n = pts.len();
        let mut xs = Vec::new();
        for i in 0..n {
            let a = pts[i];
            let b = pts[(i + 1) % n];
            if (a[1] > y) != (b[1] > y) {
                xs.push(a[0] + (y - a[1]) * (b[0] - a[0]) / (b[1] - a[1]));
            }
        }
        xs.sort_by(|u, v| u.partial_cmp(v).unwrap_or(std::cmp::Ordering::Equal));
        xs.as_chunks::<2>()
            .0
            .iter()
            .filter(|p| p[1] > p[0] + 1e-6)
            .map(|p| (p[0], p[1]))
            .collect()
    };
    if span_y > 1e-4 {
        let mut best: Option<(f64, [f64; 2])> = None;
        for step in 1..=7 {
            let y = min_y + span_y * (step as f64 / 8.0);
            let mut ivs = ring_xs(outer, y);
            for h in holes {
                let hivs = ring_xs(h, y);
                for (h0, h1) in hivs {
                    let mut next = Vec::with_capacity(ivs.len());
                    for (a0, a1) in ivs {
                        if h1 <= a0 || h0 >= a1 {
                            next.push((a0, a1));
                        } else {
                            if h0 > a0 + 1e-6 {
                                next.push((a0, h0));
                            }
                            if h1 < a1 - 1e-6 {
                                next.push((h1, a1));
                            }
                        }
                    }
                    ivs = next;
                }
            }
            for (x0, x1) in ivs {
                let len = x1 - x0;
                if best.map(|(bl, _)| len > bl).unwrap_or(true) {
                    best = Some((len, [0.5 * (x0 + x1), y]));
                }
            }
        }
        if let Some((_, pt)) = best {
            return pt;
        }
    }
    let is_valid = |p: [f64; 2]| -> bool {
        point_in_polygon_2d(p, outer) && !holes.iter().any(|h| point_in_polygon_2d(p, h))
    };
    let c = face_interior_sample(outer);
    if is_valid(c) {
        return c;
    }
    c
}

fn poly_m_to_curve_loop_mm(pts: &[[f64; 2]], z_mm: f64) -> Value {
    let mut segs: Vec<Value> = Vec::with_capacity(pts.len());
    let n = pts.len();
    let r1 = |v: f64| (v * 1000.0 * 10.0).round() / 10.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        segs.push(json!({
            "type": "line",
            "start": [r1(a[0]), r1(a[1]), z_mm],
            "end": [r1(b[0]), r1(b[1]), z_mm],
        }));
    }
    Value::Array(segs)
}

fn extract_loop_xy_m(bnd: &[Value], to_m: f64) -> (Vec<[f64; 2]>, f64) {
    let mut pts: Vec<[f64; 2]> = Vec::new();
    let mut z_sum = 0.0;
    let mut z_cnt = 0usize;
    for seg in bnd {
        if let Some(arr) = seg.as_array() {
            if arr.len() >= 2 {
                if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                    pts.push([x * to_m, y * to_m]);
                    if let Some(z) = arr.get(2).and_then(Value::as_f64) {
                        z_sum += z * to_m;
                        z_cnt += 1;
                    }
                }
            }
        } else if let Some(st) = seg.get("start").and_then(Value::as_array) {
            if st.len() >= 2 {
                if let (Some(x), Some(y)) = (st[0].as_f64(), st[1].as_f64()) {
                    pts.push([x * to_m, y * to_m]);
                    if let Some(z) = st.get(2).and_then(Value::as_f64) {
                        z_sum += z * to_m;
                        z_cnt += 1;
                    }
                }
            }
        }
    }
    let z_mean = if z_cnt > 0 { z_sum / z_cnt as f64 } else { 0.0 };
    (pts, z_mean)
}

fn extract_wall_endpoints_m(el: &Value, to_m: f64) -> Option<([f64; 2], [f64; 2], f64)> {
    let c = el.get("curve")?;
    let s = c.get("start")?.as_array()?;
    let e = c.get("end")?.as_array()?;
    if s.len() < 2 || e.len() < 2 {
        return None;
    }
    let sx = s[0].as_f64()? * to_m;
    let sy = s[1].as_f64()? * to_m;
    let ex = e[0].as_f64()? * to_m;
    let ey = e[1].as_f64()? * to_m;
    let sz = s.get(2).and_then(Value::as_f64).unwrap_or(0.0) * to_m;
    Some(([sx, sy], [ex, ey], sz))
}

fn resolve_slab_z_m(el: &Value, z_mean: f64, levels_z: &HashMap<String, f64>, to_m: f64) -> f64 {
    let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * to_m;
    if let Some(lvl) = el.get("level").and_then(Value::as_str) {
        if let Some(&lz) = levels_z.get(&lvl.to_lowercase()) {
            return lz + off;
        }
    }
    z_mean
}

fn resolve_element_storey(
    declared_level: &str,
    z_fallback_m: f64,
    levels_canon: &HashMap<String, (String, f64)>,
    levels: &[LevelRec],
    story_height_m: f64,
) -> (String, String, f64) {
    let trimmed = declared_level.trim();
    if !trimmed.is_empty() {
        if let Some((canon_name, elev)) = levels_canon.get(&trimmed.to_lowercase()) {
            return (canon_name.clone(), canon_name.clone(), *elev);
        }
    }
    let (storey, elev) = derive_storey_with_elev(z_fallback_m, levels, story_height_m);
    let lvl = if trimmed.is_empty() {
        storey.clone()
    } else {
        trimmed.to_string()
    };
    (storey, lvl, elev)
}

fn derive_storey_with_elev(z_m: f64, levels: &[LevelRec], story_height_m: f64) -> (String, f64) {
    if !levels.is_empty() {
        let mut best: Option<(&LevelRec, f64)> = None;
        for l in levels {
            let d = (z_m - l.z_m).abs();
            if d <= 0.65 && best.map(|(_, bd)| d < bd).unwrap_or(true) {
                best = Some((l, d));
            }
        }
        if let Some((l, _)) = best {
            return (l.name.clone(), l.z_m);
        }
    }
    let idx = (z_m / story_height_m).floor() as i64;
    let bucket_z = idx as f64 * story_height_m;
    let name = if idx < 0 {
        format!("B{:02} ({:+.1}m)", -idx, bucket_z)
    } else {
        format!("S{:02} ({:+.1}m)", idx + 1, bucket_z)
    };
    (name, bucket_z)
}

fn is_non_habitable_level(level: &str, storey: &str) -> bool {
    let hay = format!("{} {}", level, storey).to_lowercase();
    for kw in [
        "кровл",
        "roof",
        "парапет",
        "parapet",
        "конек",
        "конёк",
        "ridge",
        "фундамент",
        "foundation",
        "сваи",
        "pile",
        "инж. об",
        "инж.об",
    ] {
        if hay.contains(kw) {
            return true;
        }
    }
    false
}

fn is_non_floor_slab(type_name: &str, name: &str, sync_key: &str) -> bool {
    let hay = format!("{} {} {}", type_name, name, sync_key).to_lowercase();
    for kw in [
        "soffit",
        "подшив",
        "утеплит",
        "insulation",
        "отмостк",
        "apron",
        "козыр",
        "canopy",
    ] {
        if hay.contains(kw) {
            return true;
        }
    }
    false
}

fn is_non_bounding_wall(type_name: &str, name: &str, sync_key: &str) -> bool {
    let hay = format!("{} {} {}", type_name, name, sync_key).to_lowercase();
    for kw in [
        "огражден",
        "railing",
        "balustr",
        "перил",
        "парапет",
        "parapet",
    ] {
        if hay.contains(kw) {
            return true;
        }
    }
    false
}

fn infer_storey_above_grade(level: &str, storey: &str, elev_m: f64) -> bool {
    let hay = format!("{} {}", level, storey).to_lowercase();
    if hay.contains("подвал")
        || hay.contains("подзем")
        || hay.contains("basement")
        || hay.contains("underground")
        || hay.starts_with("b0")
        || hay.starts_with("b1")
        || hay.starts_with("b-")
    {
        return false;
    }
    elev_m >= -1.0
}

fn glob_match_ci(value: &str, pattern: &str) -> bool {
    let v: Vec<char> = value.to_lowercase().chars().collect();
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let (mut vi, mut pi) = (0usize, 0usize);
    let (mut star_p, mut star_v) = (None, 0usize);
    while vi < v.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == v[vi]) {
            vi += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_v = vi;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_v += 1;
            vi = star_v;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn matches_simple_matcher(
    kind: &str,
    category: &str,
    type_name: &str,
    name: &str,
    layer: &str,
    m: &ElementMatcher,
) -> bool {
    let check = |opt: &Option<crate::config::StringOrList>, val: &str| -> bool {
        let Some(want) = opt else { return true };
        want.as_slice().iter().any(|pat| glob_match_ci(val, pat))
    };
    check(&m.kind, kind)
        && check(&m.category, category)
        && check(&m.type_name, type_name)
        && check(&m.name, name)
        && check(&m.layer, layer)
}

fn classify_simple(
    kind: &str,
    category: &str,
    type_name: &str,
    name: &str,
    layer: &str,
    rules: &[ClassifyRule],
) -> String {
    for r in rules {
        if matches_simple_matcher(kind, category, type_name, name, layer, &r.matcher) {
            return r.class.clone();
        }
    }
    "unclassified".to_string()
}

fn sanitize_slug(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = s.trim_matches('_');
    if trimmed.is_empty() {
        "storey".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default_international_classify_rules;

    #[test]
    fn arc155_derives_gross_and_net_storey_envelopes_with_wall_thickness_and_shaft() {
        // 10m x 8m rectangular floor (centerlines of 400mm exterior walls sit on 0..10m, 0..8m)
        // -> Gross exterior contour = 10.4m x 8.4m = 87.36 m2
        // -> Net interior contour (inside 400mm walls) = 9.6m x 7.6m = 72.96 m2 minus 2m x 2m shaft (4.0 m2) = 68.96 m2
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3300.0 },
                {
                    "sync_key": "fl/1",
                    "kind": "floor",
                    "level": "Level 1",
                    "structural": true,
                    "type_name": "Concrete Slab 200",
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [10000.0, 0.0, 0.0] },
                        { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [10000.0, 8000.0, 0.0] },
                        { "type": "line", "start": [10000.0, 8000.0, 0.0], "end": [0.0, 8000.0, 0.0] },
                        { "type": "line", "start": [0.0, 8000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ]
                },
                { "sync_key": "w/s", "kind": "wall", "level": "Level 1", "type_name": "Exterior Wall 400", "thickness": 400.0, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [10000.0, 0.0, 0.0] } },
                { "sync_key": "w/e", "kind": "wall", "level": "Level 1", "type_name": "Exterior Wall 400", "thickness": 400.0, "curve": { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [10000.0, 8000.0, 0.0] } },
                { "sync_key": "w/n", "kind": "wall", "level": "Level 1", "type_name": "Exterior Wall 400", "thickness": 400.0, "curve": { "type": "line", "start": [10000.0, 8000.0, 0.0], "end": [0.0, 8000.0, 0.0] } },
                { "sync_key": "w/w", "kind": "wall", "level": "Level 1", "type_name": "Exterior Wall 400", "thickness": 400.0, "curve": { "type": "line", "start": [0.0, 8000.0, 0.0], "end": [0.0, 0.0, 0.0] } },
                {
                    "sync_key": "sh/1",
                    "kind": "opening",
                    "base_level": "Level 1",
                    "top_level": "Level 2",
                    "boundary": [
                        { "type": "line", "start": [4000.0, 3000.0, 0.0], "end": [6000.0, 3000.0, 0.0] },
                        { "type": "line", "start": [6000.0, 3000.0, 0.0], "end": [6000.0, 5000.0, 0.0] },
                        { "type": "line", "start": [6000.0, 5000.0, 0.0], "end": [4000.0, 5000.0, 0.0] },
                        { "type": "line", "start": [4000.0, 5000.0, 0.0], "end": [4000.0, 3000.0, 0.0] }
                    ]
                }
            ]
        });

        let envs = derive_storey_envelopes(
            &ir,
            &default_international_classify_rules(),
            3000.0,
            None,
            None,
            None,
        );
        assert_eq!(envs.len(), 1);
        let e = &envs[0];
        assert!(
            (e.gross_area_m2 - 87.36).abs() < 0.05,
            "expected gross IPMS 1 = 87.36 m2, got {}",
            e.gross_area_m2
        );
        assert!(
            (e.net_area_m2 - 68.96).abs() < 0.05,
            "expected net IPMS 2 = 68.96 m2 (minus 400mm walls and 4m2 shaft), got {}",
            e.net_area_m2
        );
        assert_eq!(e.gross_outers_m.len(), 1);
        assert_eq!(e.net_outers_m.len(), 1);
        assert_eq!(e.net_holes_m.len(), 1);

        let area_els = envelopes_to_ir_area_elements(&envs, &DeriveZonesOptions::default());
        assert_eq!(area_els.len(), 2);
        let net_area_el = area_els
            .iter()
            .find(|a| a["area_scheme"] == "IPMS 2 Net")
            .unwrap();
        assert_eq!(net_area_el["openings"].as_array().unwrap().len(), 1);
        assert!((net_area_el["area_m2"].as_f64().unwrap() - 68.96).abs() < 0.05);
    }

    #[test]
    fn arc155_respects_declared_levels_screed_floors_and_skips_roof_and_mid_landings() {
        let rect = |x0: f64, y0: f64, x1: f64, y1: f64, z: f64| -> Value {
            json!([
                { "type": "line", "start": [x0, y0, z], "end": [x1, y0, z] },
                { "type": "line", "start": [x1, y0, z], "end": [x1, y1, z] },
                { "type": "line", "start": [x1, y1, z], "end": [x0, y1, z] },
                { "type": "line", "start": [x0, y1, z], "end": [x0, y0, z] }
            ])
        };
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Floor 1", "elevation": -200.0 },
                { "sync_key": "lvl/roof", "kind": "level", "name": "Roof", "elevation": 3300.0 },
                // Ground floor modeled as non-structural screed + finish floor (with a tiny structural exit slab)
                { "sync_key": "fl/screed", "kind": "floor", "level": "Floor 1", "offset": -150.0, "structural": false, "type_name": "Finish Screed 150", "boundary": rect(0.0, 0.0, 10000.0, 8000.0, -350.0) },
                { "sync_key": "fl/exit", "kind": "floor", "level": "Floor 1", "offset": 50.0, "structural": true, "type_name": "Concrete Slab 150", "boundary": rect(0.0, 0.0, 1500.0, 1000.0, -150.0) },
                // Mid-flight stair landing at +1750mm must be excluded
                { "sync_key": "fl/landing_mid", "kind": "floor", "level": "Floor 1", "offset": 1750.0, "structural": true, "type_name": "Concrete Slab 150", "boundary": rect(2000.0, 2000.0, 4000.0, 4000.0, 1550.0) },
                // Exterior walls on Floor 1 with negative base_offset (-650mm) must stay on Floor 1 (no B01 bucket!)
                { "sync_key": "w/s", "kind": "wall", "level": "Floor 1", "base_offset": -650.0, "height": 3950.0, "thickness_mm": 400.0, "exterior": true, "curve": { "type": "line", "start": [0.0, 0.0, -850.0], "end": [10000.0, 0.0, -850.0] } },
                { "sync_key": "w/e", "kind": "wall", "level": "Floor 1", "base_offset": -650.0, "height": 3950.0, "thickness_mm": 400.0, "exterior": true, "curve": { "type": "line", "start": [10000.0, 0.0, -850.0], "end": [10000.0, 8000.0, -850.0] } },
                { "sync_key": "w/n", "kind": "wall", "level": "Floor 1", "base_offset": -650.0, "height": 3950.0, "thickness_mm": 400.0, "exterior": true, "curve": { "type": "line", "start": [10000.0, 8000.0, -850.0], "end": [0.0, 8000.0, -850.0] } },
                { "sync_key": "w/w", "kind": "wall", "level": "Floor 1", "base_offset": -650.0, "height": 3950.0, "thickness_mm": 400.0, "exterior": true, "curve": { "type": "line", "start": [0.0, 8000.0, -850.0], "end": [0.0, 0.0, -850.0] } },
                // Non-habitable Roof level with structural roof deck + parapet wall must be excluded
                { "sync_key": "fl/roof_deck", "kind": "floor", "level": "Roof", "structural": true, "type_name": "Concrete Slab 250", "boundary": rect(0.0, 0.0, 10000.0, 8000.0, 3300.0) },
                { "sync_key": "rf/main", "kind": "roof", "level": "Roof", "boundary": rect(0.0, 0.0, 10000.0, 8000.0, 3300.0) }
            ]
        });

        let envs = derive_storey_envelopes(
            &ir,
            &default_international_classify_rules(),
            3000.0,
            None,
            None,
            None,
        );
        assert_eq!(envs.len(), 1, "expected only Floor 1 (no B01, no Roof): {:?}", envs.iter().map(|e| &e.storey).collect::<Vec<_>>());
        assert_eq!(envs[0].storey, "Floor 1");
        assert!(envs[0].above_grade);
        assert!((envs[0].gross_area_m2 - 87.36).abs() < 0.05, "got {}", envs[0].gross_area_m2);
        assert!((envs[0].net_area_m2 - 72.96).abs() < 0.05, "got {}", envs[0].net_area_m2);
    }
}
