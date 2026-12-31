use super::curtain::{check_element_curtain_type_mismatches, collect_expected_curtain_type_specs};
use super::expected_geom::{
    build_expected_element, compute_expected_volumes, parts_bbox, resolve_revit_volume,
    revit_has_body, revit_project_bbox,
};
use super::joined_walls::{reconcile_joined_wall_groups, JoinedWallRecord};
use super::normalize::{collect_slab_top_z_by_key, normalize_ir_for_geom};
use super::{
    DifferingElement, DrawingsVerifyStatus, MissingInRevit, RevitElementSnapshot,
    RevitVerifySnapshot, SkippedElement, VerifyOptions, VerifyReport, VerifySummary,
    VerifyTolerances, VerifyWarning,
};
use bimmux_geom::{extract_curve_loop_xy, is_round_column, IrV03Context, RawMesh};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

// ------------------------------------------------------------------
// Pure comparison engine (unit-tested without Revit)
// ------------------------------------------------------------------

pub(super) struct CoordFrame {
    origin: String,
    pbp: [f64; 3],
    origin_base: [f64; 3],
    offset_mm: [f64; 3],
    cos_r: f64,
    sin_r: f64,
}

impl CoordFrame {
    pub(super) fn from_ir_and_snapshot(ir: &Value, snapshot: &RevitVerifySnapshot, scale: f64) -> Self {
        let pbp = snapshot
            .project_base_point
            .as_ref()
            .map(|p| [p.x_mm, p.y_mm, p.z_mm])
            .unwrap_or([0.0; 3]);
        let sp = snapshot
            .survey_point
            .as_ref()
            .map(|p| [p.x_mm, p.y_mm, p.z_mm])
            .unwrap_or([0.0; 3]);

        let cs = ir.get("coord_system");
        let origin = cs
            .and_then(|c| c.get("origin"))
            .and_then(Value::as_str)
            .unwrap_or("project_base")
            .trim()
            .to_lowercase();

        let origin_base = match origin.as_str() {
            "internal" => [0.0; 3],
            "survey" => sp,
            _ => pbp,
        };

        let offset_mm = cs
            .and_then(|c| c.get("offset"))
            .and_then(Value::as_array)
            .filter(|a| a.len() == 3)
            .map(|a| {
                [
                    a[0].as_f64().unwrap_or(0.0) * scale,
                    a[1].as_f64().unwrap_or(0.0) * scale,
                    a[2].as_f64().unwrap_or(0.0) * scale,
                ]
            })
            .unwrap_or([0.0; 3]);

        let rot_deg = cs
            .and_then(|c| c.get("rotation_deg"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let (sin_r, cos_r) = rot_deg.to_radians().sin_cos();

        Self {
            origin,
            pbp,
            origin_base,
            offset_mm,
            cos_r,
            sin_r,
        }
    }

    /// Transform an IR coordinate point (in mm) into Revit Project Coordinates (mm relative to Project Base Point).
    pub(super) fn ir_to_project(&self, p: [f64; 3]) -> [f64; 3] {
        let rx = p[0] * self.cos_r - p[1] * self.sin_r;
        let ry = p[0] * self.sin_r + p[1] * self.cos_r;
        [
            rx + self.origin_base[0] + self.offset_mm[0] - self.pbp[0],
            ry + self.origin_base[1] + self.offset_mm[1] - self.pbp[1],
            p[2] + self.origin_base[2] + self.offset_mm[2] - self.pbp[2],
        ]
    }

    /// Transform a Revit internal coordinate point (in mm) into Revit Project Coordinates.
    pub(super) fn revit_internal_to_project(&self, p: [f64; 3]) -> [f64; 3] {
        [p[0] - self.pbp[0], p[1] - self.pbp[1], p[2] - self.pbp[2]]
    }

    pub(super) fn transform_ir_mesh(&self, mesh: RawMesh) -> RawMesh {
        let verts = mesh.0.into_iter().map(|p| self.ir_to_project(p)).collect();
        (verts, mesh.1)
    }
}

pub(super) enum ExpectedGeom {
    NonSolid,
    OpeningOnlyFamily,
    LibraryUnknown(&'static str),
    Comparable {
        parts: Vec<RawMesh>,
        override_volume_mm3: Option<f64>,
        expected_materials: Vec<String>,
    },
}

fn non_assignable_family_category_recommendation(requested_cat: &str) -> Option<&'static str> {
    match requested_cat.trim().to_ascii_lowercase().as_str() {
        "ost_stairs" | "ost_stairsruns" | "ost_stairslandings" | "ost_stairsstringercarriage" => {
            Some("Use native kind: \"stair\" for straight/standard flights, or accept OST_GenericModel for custom sculptural stair geometry.")
        }
        "ost_walls" | "ost_stackedwalls" => {
            Some("Use native kind: \"wall\" for walls, or keep OST_GenericModel for custom wall-like components.")
        }
        "ost_floors" | "ost_flooropening" => {
            Some("Use native kind: \"floor\" for floor slabs, or keep OST_GenericModel for custom slab components.")
        }
        "ost_roofs" | "ost_roofsoffit" | "ost_fascia" | "ost_gutter" => {
            Some("Use native kind: \"roof\" for roofs, or keep OST_GenericModel for custom roof components.")
        }
        "ost_ceilings" => {
            Some("Use native kind: \"ceiling\" for ceilings, or keep OST_GenericModel for custom ceiling elements.")
        }
        "ost_ramps" => {
            Some("Use native kind: \"ramp\" for ramps, or keep OST_GenericModel for custom ramp geometry.")
        }
        "ost_stairsrailing" | "ost_railings" | "ost_railinghandrail" | "ost_railingtoprail" => {
            Some("Use native kind: \"railing\" for railings, or keep OST_GenericModel for custom balustrade components.")
        }
        "ost_toposolid" | "ost_topography" | "ost_buildingpad" => {
            Some("Use native kind: \"toposolid\" for terrain, or keep OST_GenericModel for custom site solids.")
        }
        "ost_rooms" | "ost_areas" | "ost_mepspaces" => {
            Some("Use native kind: \"room\" or \"area\" for spatial elements.")
        }
        "ost_curtainwallmullions" | "ost_curtaingrids" => {
            Some("Use native curtain wall system_types (kind: \"mullion\") or OST_ProfileFamilies for custom mullion profiles.")
        }
        "ost_levels" | "ost_grids" => Some("Use native kind: \"level\" or \"grid\" for datums."),
        "ost_shaftopening" | "ost_siteproperty" => {
            Some("Use native kind: \"opening\" or \"property_line\" instead.")
        }
        "ost_pipecurves" | "ost_flexpipecurves" | "ost_ductcurves" | "ost_flexductcurves"
        | "ost_cabletray" | "ost_conduit" => {
            Some("Use native MEP kinds (pipe, duct, cable_tray, conduit) or a loadable fitting/equipment category.")
        }
        _ => None,
    }
}

fn check_family_category_fallback(
    el: &Value,
    sync_key: &str,
    kind: &str,
    rel: &RevitElementSnapshot,
    fam_cat_by_key: &HashMap<String, (String, String)>,
    fam_cat_by_name: &HashMap<String, (String, String)>,
) -> Option<VerifyWarning> {
    let resolved = el
        .get("family_ref")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .and_then(|k| fam_cat_by_key.get(&k).cloned())
        .or_else(|| {
            el.get("family_name")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .and_then(|n| fam_cat_by_name.get(&n).cloned())
        })
        .or_else(|| {
            if kind == "component_family" {
                let cat = el.get("category").and_then(Value::as_str)?.trim();
                let name = el
                    .get("family_name")
                    .or_else(|| el.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or(sync_key)
                    .trim();
                Some((name.to_string(), cat.to_string()))
            } else {
                None
            }
        });

    let (fam_name, req_cat) = resolved?;
    let recommendation = non_assignable_family_category_recommendation(&req_cat)?;
    let actual_cat = rel.category.trim();
    if actual_cat.eq_ignore_ascii_case(&req_cat) {
        return None;
    }
    let is_fallback = actual_cat.eq_ignore_ascii_case("OST_GenericModel")
        || (actual_cat.is_empty()
            && matches!(rel.kind.as_str(), "family_instance" | "component_family" | ""));
    if !is_fallback {
        return None;
    }
    let actual_display = if actual_cat.is_empty() {
        "OST_GenericModel"
    } else {
        actual_cat
    };
    Some(VerifyWarning {
        code: "FAMILY_CATEGORY_NOT_ASSIGNABLE".to_string(),
        severity: "warning".to_string(),
        sync_key: sync_key.to_string(),
        family: Some(fam_name.clone()),
        requested_category: Some(req_cat.clone()),
        actual_category: Some(actual_display.to_string()),
        message: format!(
            "Family '{}' ({}) requested Revit category '{}', which cannot be assigned to a loadable .rfa family; Revit holds '{}'.",
            fam_name, sync_key, req_cat, actual_display
        ),
        recommendation: Some(recommendation.to_string()),
    })
}

fn supports_room_bounding_kind(kind: &str) -> bool {
    matches!(kind, "wall" | "floor" | "ceiling" | "roof" | "column")
}

fn check_room_bounding_mismatch(
    el: &Value,
    kind: &str,
    rel: &RevitElementSnapshot,
    compared: &mut usize,
    mismatch: &mut usize,
) -> Option<(bool, bool)> {
    if !supports_room_bounding_kind(kind) {
        return None;
    }
    let actual_rb = rel.room_bounding?;
    *compared += 1;
    let expected_rb = el
        .get("room_bounding")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if expected_rb != actual_rb {
        *mismatch += 1;
        Some((expected_rb, actual_rb))
    } else {
        None
    }
}

/// Pure function comparing a Scene/BIM IR document against a Revit geometry snapshot.
pub fn verify_ir_against_revit(
    ir: &Value,
    snapshot: &RevitVerifySnapshot,
    opts: &VerifyOptions,
) -> VerifyReport {
    let scale = match ir.get("units").and_then(Value::as_str).unwrap_or("mm") {
        "m" => 1000.0,
        _ => 1.0,
    };
    let frame = CoordFrame::from_ir_and_snapshot(ir, snapshot, scale);

    let elements = ir
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Build level map (in IR coordinates, mm)
    let mut level_z: HashMap<String, f64> = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            let elev = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(name) = el.get("name").and_then(Value::as_str) {
                level_z.insert(name.to_lowercase(), elev);
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                level_z.insert(sk.to_lowercase(), elev);
            }
        }
    }

    let norm_ir = normalize_ir_for_geom(ir, scale, &level_z);
    let v03_ctx = IrV03Context::from_doc(&norm_ir, scale, &level_z);
    let slab_top_z_by_key = collect_slab_top_z_by_key(elements, scale, &level_z, &v03_ctx);
    let expected_curtain_types = collect_expected_curtain_type_specs(ir);

    // Collect hosted slab openings
    let mut slab_openings_by_host: HashMap<String, Vec<Vec<[f64; 2]>>> = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) != Some("opening") {
            continue;
        }
        let (Some(host_sk), Some(bnd)) = (
            el.get("host_sync_key").and_then(Value::as_str),
            el.get("boundary").and_then(Value::as_array),
        ) else {
            continue;
        };
        let host_low = host_sk.trim().to_lowercase();
        if !v03_ctx.host_walls.contains_key(&host_low) {
            let (pts_xy, _) = extract_curve_loop_xy(bnd, scale);
            if pts_xy.len() >= 3 {
                slab_openings_by_host
                    .entry(host_low)
                    .or_default()
                    .push(pts_xy);
            }
        }
    }

    // Index family_definitions categories by key and name for ARC-254 non-assignable category checks
    let mut fam_cat_by_key: HashMap<String, (String, String)> = HashMap::new();
    let mut fam_cat_by_name: HashMap<String, (String, String)> = HashMap::new();
    if let Some(fdefs) = ir.get("family_definitions").and_then(Value::as_array) {
        for fd in fdefs {
            let cat = fd
                .get("category")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if cat.is_empty() {
                continue;
            }
            let key = fd
                .get("key")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let name = fd
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(key);
            if !key.is_empty() {
                fam_cat_by_key.insert(
                    key.to_ascii_lowercase(),
                    (name.to_string(), cat.to_string()),
                );
            }
            if !name.is_empty() {
                fam_cat_by_name.insert(
                    name.to_ascii_lowercase(),
                    (name.to_string(), cat.to_string()),
                );
            }
        }
    }

    // Index Revit snapshot elements by sync_key
    let mut revit_by_key: HashMap<&str, &RevitElementSnapshot> = HashMap::new();
    for rel in &snapshot.elements {
        if !rel.sync_key.is_empty() {
            revit_by_key.insert(rel.sync_key.as_str(), rel);
        }
    }

    let mut matched_ok = 0usize;
    let mut matched_via_wall_joins = 0usize;
    let mut no_body = 0usize;
    let mut volume_compared = 0usize;
    let mut volume_skipped = 0usize;
    let mut materials_compared = 0usize;
    let mut materials_mismatch = 0usize;
    let mut room_bounding_compared = 0usize;
    let mut room_bounding_mismatch = 0usize;

    let mut differing: Vec<DifferingElement> = Vec::new();
    let mut missing_in_revit: Vec<MissingInRevit> = Vec::new();
    let mut skipped: Vec<SkippedElement> = Vec::new();
    let mut warnings: Vec<VerifyWarning> = Vec::new();

    // Per-wall records for straight plain walls with `join_ends: true` so joined corners
    // (mitre in IR vs butt joint in Revit) and mid-span X crossings can be verified by group.
    let mut joined_wall_records: HashMap<String, JoinedWallRecord<'_>> = HashMap::new();

    for (idx, el) in elements.iter().enumerate() {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("el_{}", idx));

        let revit_el = revit_by_key.get(sync_key.as_str()).copied();
        if let Some(rel) = revit_el {
            if let Some(warn) = check_family_category_fallback(
                el,
                &sync_key,
                &kind,
                rel,
                &fam_cat_by_key,
                &fam_cat_by_name,
            ) {
                warnings.push(warn);
            }
        }

        let expected = build_expected_element(
            el,
            &sync_key,
            &kind,
            scale,
            &level_z,
            &v03_ctx,
            &slab_openings_by_host,
            &slab_top_z_by_key,
        );

        match expected {
            ExpectedGeom::NonSolid => {
                // Levels, grids, rooms, areas, and openings are tracked in Revit; verify presence
                // even though they have no 3D solid body to compare.
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };
                skipped.push(SkippedElement {
                    sync_key,
                    revit_id: Some(rel.element_id),
                    kind,
                    reason: "non_solid_kind".to_string(),
                });
                continue;
            }
            ExpectedGeom::OpeningOnlyFamily => {
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };
                skipped.push(SkippedElement {
                    sync_key,
                    revit_id: Some(rel.element_id),
                    kind,
                    reason: "opening_only_family".to_string(),
                });
                continue;
            }
            ExpectedGeom::LibraryUnknown(reason) => {
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };
                let rb_mismatch = check_room_bounding_mismatch(
                    el,
                    &kind,
                    rel,
                    &mut room_bounding_compared,
                    &mut room_bounding_mismatch,
                );
                if !revit_has_body(rel) {
                    no_body += 1;
                    let mut reasons = vec!["no_body".to_string()];
                    if rb_mismatch.is_some() {
                        reasons.push("room_bounding".to_string());
                    }
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: None,
                        ir_bbox_mm: None,
                        revit_bbox_mm: None,
                        ir_volume_mm3: None,
                        ir_union_volume_mm3: None,
                        revit_volume_mm3: None,
                        volume_diff_pct: None,
                        ir_materials: Vec::new(),
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                        ir_room_bounding: rb_mismatch.map(|(exp, _)| exp),
                        revit_room_bounding: rb_mismatch.map(|(_, act)| act),
                        curtain_type_mismatches: Vec::new(),
                    });
                    continue;
                }
                let curtain_type_mismatches = check_element_curtain_type_mismatches(
                    el,
                    &kind,
                    rel,
                    &expected_curtain_types,
                    &v03_ctx.curtain,
                );
                if rb_mismatch.is_some() || !curtain_type_mismatches.is_empty() {
                    let mut reasons = Vec::new();
                    if rb_mismatch.is_some() {
                        reasons.push("room_bounding".to_string());
                    }
                    if !curtain_type_mismatches.is_empty() {
                        reasons.push("curtain_type".to_string());
                    }
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: None,
                        ir_bbox_mm: None,
                        revit_bbox_mm: None,
                        ir_volume_mm3: None,
                        ir_union_volume_mm3: None,
                        revit_volume_mm3: None,
                        volume_diff_pct: None,
                        ir_materials: Vec::new(),
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                        ir_room_bounding: rb_mismatch.map(|(exp, _)| exp),
                        revit_room_bounding: rb_mismatch.map(|(_, act)| act),
                        curtain_type_mismatches,
                    });
                    continue;
                }
                skipped.push(SkippedElement {
                    sync_key,
                    revit_id: Some(rel.element_id),
                    kind,
                    reason: reason.to_string(),
                });
                continue;
            }
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3,
                expected_materials,
            } => {
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };

                let rb_mismatch = check_room_bounding_mismatch(
                    el,
                    &kind,
                    rel,
                    &mut room_bounding_compared,
                    &mut room_bounding_mismatch,
                );

                let transformed_parts: Vec<RawMesh> = parts
                    .into_iter()
                    .map(|m| frame.transform_ir_mesh(m))
                    .filter(|m| !m.0.is_empty() && !m.1.is_empty())
                    .collect();

                if transformed_parts.is_empty() {
                    if let Some((exp_rb, act_rb)) = rb_mismatch {
                        differing.push(DifferingElement {
                            sync_key,
                            kind,
                            revit_id: rel.element_id,
                            reasons: vec!["room_bounding".to_string()],
                            bbox_diff_mm: None,
                            ir_bbox_mm: None,
                            revit_bbox_mm: None,
                            ir_volume_mm3: None,
                            ir_union_volume_mm3: None,
                            revit_volume_mm3: None,
                            volume_diff_pct: None,
                            ir_materials: expected_materials,
                            revit_materials: rel.materials.clone(),
                            missing_materials: Vec::new(),
                            ir_room_bounding: Some(exp_rb),
                            revit_room_bounding: Some(act_rb),
                            curtain_type_mismatches: Vec::new(),
                        });
                    } else {
                        skipped.push(SkippedElement {
                            sync_key,
                            revit_id: Some(rel.element_id),
                            kind,
                            reason: "no_ir_mesh".to_string(),
                        });
                    }
                    continue;
                }

                if !revit_has_body(rel) {
                    no_body += 1;
                    let ir_bbox = parts_bbox(&transformed_parts).map(round_bbox);
                    let (ir_sum_vol, ir_union_vol) =
                        compute_expected_volumes(&transformed_parts, override_volume_mm3);
                    let mut reasons = vec!["no_body".to_string()];
                    if rb_mismatch.is_some() {
                        reasons.push("room_bounding".to_string());
                    }
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: None,
                        ir_bbox_mm: ir_bbox,
                        revit_bbox_mm: None,
                        ir_volume_mm3: ir_sum_vol.map(round2),
                        ir_union_volume_mm3: ir_union_vol.map(round2),
                        revit_volume_mm3: Some(0.0),
                        volume_diff_pct: None,
                        ir_materials: expected_materials,
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                        ir_room_bounding: rb_mismatch.map(|(exp, _)| exp),
                        revit_room_bounding: rb_mismatch.map(|(_, act)| act),
                        curtain_type_mismatches: Vec::new(),
                    });
                    continue;
                }

                let Some(ir_bbox) = parts_bbox(&transformed_parts) else {
                    if let Some((exp_rb, act_rb)) = rb_mismatch {
                        differing.push(DifferingElement {
                            sync_key,
                            kind,
                            revit_id: rel.element_id,
                            reasons: vec!["room_bounding".to_string()],
                            bbox_diff_mm: None,
                            ir_bbox_mm: None,
                            revit_bbox_mm: None,
                            ir_volume_mm3: None,
                            ir_union_volume_mm3: None,
                            revit_volume_mm3: None,
                            volume_diff_pct: None,
                            ir_materials: expected_materials,
                            revit_materials: rel.materials.clone(),
                            missing_materials: Vec::new(),
                            ir_room_bounding: Some(exp_rb),
                            revit_room_bounding: Some(act_rb),
                            curtain_type_mismatches: Vec::new(),
                        });
                    } else {
                        skipped.push(SkippedElement {
                            sync_key,
                            revit_id: Some(rel.element_id),
                            kind,
                            reason: "no_ir_mesh".to_string(),
                        });
                    }
                    continue;
                };

                let Some(revit_bbox) = revit_project_bbox(rel, &frame) else {
                    no_body += 1;
                    let mut reasons = vec!["no_body".to_string()];
                    if rb_mismatch.is_some() {
                        reasons.push("room_bounding".to_string());
                    }
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: None,
                        ir_bbox_mm: Some(round_bbox(ir_bbox)),
                        revit_bbox_mm: None,
                        ir_volume_mm3: None,
                        ir_union_volume_mm3: None,
                        revit_volume_mm3: None,
                        volume_diff_pct: None,
                        ir_materials: expected_materials,
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                        ir_room_bounding: rb_mismatch.map(|(exp, _)| exp),
                        revit_room_bounding: rb_mismatch.map(|(_, act)| act),
                        curtain_type_mismatches: Vec::new(),
                    });
                    continue;
                };

                let mut reasons: Vec<String> = Vec::new();

                // 1. Bounding box comparison in project coordinates
                let mut bbox_diff = max_bbox_diff_mm(ir_bbox, revit_bbox);
                if is_round_column(el) {
                    bbox_diff = round_bbox_diff_mm(ir_bbox, revit_bbox);
                }
                if bbox_diff > opts.bbox_tol_mm {
                    reasons.push("bbox".to_string());
                }

                // 2. Volume comparison (accepting either sum or union of parts)
                let (ir_sum_vol, ir_union_vol) =
                    compute_expected_volumes(&transformed_parts, override_volume_mm3);
                let revit_vol = resolve_revit_volume(rel);

                let vol_diff_pct = match (ir_sum_vol, revit_vol) {
                    (Some(sum_v), Some(rv)) if sum_v > 1.0 && rv > 1.0 => {
                        volume_compared += 1;
                        let diff_sum = ((rv - sum_v).abs() / sum_v) * 100.0;
                        let best = match ir_union_vol {
                            Some(uv) if uv > 1.0 => {
                                let diff_union = ((rv - uv).abs() / uv) * 100.0;
                                diff_sum.min(diff_union)
                            }
                            _ => diff_sum,
                        };
                        if best > opts.volume_tol_pct {
                            reasons.push("volume".to_string());
                        }
                        Some(round3(best))
                    }
                    _ => {
                        volume_skipped += 1;
                        None
                    }
                };

                // 3. Materials comparison
                let mut missing_materials: Vec<String> = Vec::new();
                if opts.check_materials && !expected_materials.is_empty() {
                    materials_compared += 1;
                    let revit_mat_set: HashSet<String> = rel
                        .materials
                        .iter()
                        .map(|m| m.trim().to_lowercase())
                        .filter(|m| !m.is_empty())
                        .collect();
                    for exp_m in &expected_materials {
                        if !revit_mat_set.contains(&exp_m.to_lowercase()) {
                            missing_materials.push(exp_m.clone());
                        }
                    }
                    if !missing_materials.is_empty() {
                        materials_mismatch += 1;
                        reasons.push("materials".to_string());
                    }
                }

                // 4. Room-bounding flag comparison
                if rb_mismatch.is_some() {
                    reasons.push("room_bounding".to_string());
                }

                // 5. Curtain wall type composition comparison (when live Revit provides curtain_type_info)
                let curtain_type_mismatches = check_element_curtain_type_mismatches(
                    el,
                    &kind,
                    rel,
                    &expected_curtain_types,
                    &v03_ctx.curtain,
                );
                if !curtain_type_mismatches.is_empty() {
                    reasons.push("curtain_type".to_string());
                }

                let sk_lower = sync_key.trim().to_lowercase();
                let is_straight_joined_wall = kind == "wall"
                    && v03_ctx
                        .host_walls
                        .get(&sk_lower)
                        .is_some_and(|hw| hw.join_ends && !hw.is_curtain && hw.arc.is_none());

                if reasons.is_empty() {
                    matched_ok += 1;
                    if is_straight_joined_wall {
                        joined_wall_records.insert(
                            sk_lower,
                            JoinedWallRecord {
                                sync_key,
                                ir_parts: transformed_parts,
                                ir_bbox,
                                revit_bbox,
                                revit_el: rel,
                                revit_vol,
                                had_material_mismatch: false,
                                had_room_bounding_mismatch: false,
                                passed_strictly: true,
                            },
                        );
                    }
                } else {
                    let had_mat_mismatch = !missing_materials.is_empty();
                    let had_rb_mismatch = rb_mismatch.is_some();
                    if is_straight_joined_wall {
                        joined_wall_records.insert(
                            sk_lower,
                            JoinedWallRecord {
                                sync_key: sync_key.clone(),
                                ir_parts: transformed_parts,
                                ir_bbox,
                                revit_bbox,
                                revit_el: rel,
                                revit_vol,
                                had_material_mismatch: had_mat_mismatch,
                                had_room_bounding_mismatch: had_rb_mismatch,
                                passed_strictly: false,
                            },
                        );
                    }
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: Some(round3(bbox_diff)),
                        ir_bbox_mm: Some(round_bbox(ir_bbox)),
                        revit_bbox_mm: Some(round_bbox(revit_bbox)),
                        ir_volume_mm3: ir_sum_vol.map(round2),
                        ir_union_volume_mm3: ir_union_vol.map(round2),
                        revit_volume_mm3: revit_vol.map(round2),
                        volume_diff_pct: vol_diff_pct,
                        ir_materials: expected_materials,
                        revit_materials: rel.materials.clone(),
                        missing_materials,
                        ir_room_bounding: rb_mismatch.map(|(exp, _)| exp),
                        revit_room_bounding: rb_mismatch.map(|(_, act)| act),
                        curtain_type_mismatches,
                    });
                }
            }
        }
    }

    // Reconcile connected groups of joined straight walls (mitre in IR vs butt/crossing cut in Revit)
    if joined_wall_records.len() >= 2 {
        let promoted = reconcile_joined_wall_groups(
            &v03_ctx.host_walls,
            &joined_wall_records,
            &frame,
            opts,
        );
        if !promoted.is_empty() {
            differing.retain(|d| !promoted.contains(&d.sync_key));
            matched_ok += promoted.len();
            matched_via_wall_joins += promoted.len();
        }
    }

    differing.sort_by(|a, b| a.sync_key.cmp(&b.sync_key));
    missing_in_revit.sort_by(|a, b| a.sync_key.cmp(&b.sync_key));
    skipped.sort_by(|a, b| {
        (a.sync_key.as_str(), a.reason.as_str()).cmp(&(b.sync_key.as_str(), b.reason.as_str()))
    });
    warnings.sort_by(|a, b| {
        (a.sync_key.as_str(), a.code.as_str()).cmp(&(b.sync_key.as_str(), b.code.as_str()))
    });

    let passed = differing.is_empty() && missing_in_revit.is_empty();

    let drawings = ir.get("drawings").and_then(Value::as_object).map(|drw| {
        let views = drw
            .get("views")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let items = drw
            .get("items")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        DrawingsVerifyStatus {
            views,
            items,
            status: "not_verified".to_string(),
        }
    });

    VerifyReport {
        ok: true,
        performed: true,
        passed,
        document: snapshot.document.clone(),
        origin: frame.origin,
        project_base_point_mm: [
            round3(frame.pbp[0]),
            round3(frame.pbp[1]),
            round3(frame.pbp[2]),
        ],
        tolerances: VerifyTolerances {
            bbox_mm: opts.bbox_tol_mm,
            volume_pct: opts.volume_tol_pct,
        },
        summary: VerifySummary {
            matched_ok,
            matched_via_wall_joins,
            differing: differing.len(),
            missing_in_revit: missing_in_revit.len(),
            no_body,
            skipped: skipped.len(),
            volume_compared,
            volume_skipped,
            materials_compared,
            materials_mismatch,
            room_bounding_compared,
            room_bounding_mismatch,
        },
        drawings,
        drawing_qa: None,
        differing,
        missing_in_revit,
        skipped,
        warnings,
    }
}


pub(super) fn max_bbox_diff_mm(a: [f64; 6], b: [f64; 6]) -> f64 {
    (0..6)
        .map(|k| (a[k] - b[k]).abs())
        .fold(0.0f64, f64::max)
}

/// Revit measures a cylinder by its facets, whose chords stay inside the circle, by up to 1 % of the radius.
/// Only that inward difference in plan is forgiven: a shifted or a larger column still sticks out on one side.
pub(super) fn round_bbox_diff_mm(ir: [f64; 6], revit: [f64; 6]) -> f64 {
    let mut seen = revit;
    for k in 0..2 {
        let sag = (ir[k + 3] - ir[k]) * 0.5 * 0.01;
        seen[k] = if (0.0..=sag).contains(&(revit[k] - ir[k])) { ir[k] } else { revit[k] };
        seen[k + 3] = if (0.0..=sag).contains(&(ir[k + 3] - revit[k + 3])) { ir[k + 3] } else { revit[k + 3] };
    }
    max_bbox_diff_mm(ir, seen)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round_bbox(b: [f64; 6]) -> [f64; 6] {
    [
        round3(b[0]),
        round3(b[1]),
        round3(b[2]),
        round3(b[3]),
        round3(b[4]),
        round3(b[5]),
    ]
}
