use super::family_sketch::{
    is_bimc_datum_guid, BIMC_PLANE_FRONT_BACK, BIMC_PLANE_LEFT_RIGHT, BIMC_PLANE_REF_LEVEL,
};
use super::write_params::{ensure_library_entry, is_bimcraft_nameable};
use super::write_types::{ensure_bimc_material, ir_value_as_mm};
use crate::json_mut::object_mut;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) fn expr_json_from_ir(v: &Value) -> Option<Value> {
    if let Some(n) = v.as_f64() {
        return n.is_finite().then(|| json!(n));
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(n) = trimmed.parse::<f64>() {
            if n.is_finite() {
                return Some(json!(n));
            }
        }
        return Some(json!(trimmed));
    }
    None
}

pub(super) const BIMC_MAX_TRIANGLES_PER_FORM: usize = 100_000;
pub(super) const BIMC_MAX_SKETCH_LINES: usize = 1000;

pub(super) fn category_str_is_door(cat: &str) -> bool {
    let low = cat.to_lowercase();
    low.contains("door") || low.contains("двер")
}

pub(super) fn category_str_is_window(cat: &str) -> bool {
    let low = cat.to_lowercase();
    low.contains("window") || low.contains("окн")
}

pub(super) fn map_revit_category_to_bimcraft(revit_cat: &str) -> &'static str {
    match revit_cat.trim() {
        "OST_Doors" => "door",
        "OST_Windows" => "window",
        "OST_Columns" => "column",
        "OST_StructuralColumns" => "structuralcolumn",
        "OST_StructuralFraming" => "beam",
        "OST_StructuralFoundation" => "generic",
        "OST_Furniture" | "OST_FurnitureSystems" => "furniture",
        "OST_Casework" => "casework",
        "OST_PlumbingFixtures" => "plumbing",
        "OST_PipeFitting" => "pipefitting",
        "OST_PipeAccessory" => "pipeaccessory",
        "OST_DuctFitting" => "ductfitting",
        "OST_DuctAccessory" => "ductaccessory",
        "OST_DuctTerminal" => "airterminal",
        "OST_CableTrayFitting" => "cabletrayfitting",
        "OST_ConduitFitting" => "conduitfitting",
        "OST_AudioVisualDevices" => "audiovisual",
        "OST_FireProtection" => "fireprotection",
        "OST_FireAlarmDevices" => "firealarm",
        "OST_Sprinklers" => "irrigationsprinkler",
        "OST_LightingFixtures" => "lighting",
        "OST_MechanicalEquipment" => "mechanical",
        "OST_ElectricalEquipment" => "equipment",
        "OST_ElectricalFixtures" => "outlet",
        "OST_SpecialityEquipment" => "specialty",
        "OST_Planting" => "planting",
        "OST_Site" | "OST_Parking" => "site",
        "OST_Entourage" => "entourage",
        "OST_ProfileFamilies" => "profile",
        "OST_GenericModel" => "generic",
        _ => "generic",
    }
}

/// Exact canonical lowercase tokens accepted by upstream BIMCraft `family::Category` serde enum.
pub(super) fn is_valid_bimc_family_category(cat: &str) -> bool {
    matches!(
        cat,
        "column"
            | "structuralcolumn"
            | "beam"
            | "furniture"
            | "casework"
            | "plumbing"
            | "drain"
            | "pipefitting"
            | "pipeaccessory"
            | "ductfitting"
            | "ductaccessory"
            | "airterminal"
            | "cabletrayfitting"
            | "conduitfitting"
            | "audiovisual"
            | "fireprotection"
            | "firealarm"
            | "irrigationsprinkler"
            | "irrigationvalve"
            | "mechanical"
            | "equipment"
            | "outlet"
            | "switch"
            | "earthing"
            | "inspectionbox"
            | "lighting"
            | "specialty"
            | "planting"
            | "site"
            | "entourage"
            | "generic"
            | "dataoutlet"
            | "voiceoutlet"
            | "patchpanel"
            | "rack"
            | "door"
            | "window"
    )
}

fn normalize_bimc_component_category_token(raw: &str) -> Option<&'static str> {
    let norm = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    let canonical = match norm.as_str() {
        "column" | "columns" => "column",
        "structuralcolumn" | "structural_column" | "structural_columns" => "structuralcolumn",
        "beam" | "beams" | "structural_framing" | "structuralframing" => "beam",
        "furniture" | "furniture_system" | "furniture_systems" => "furniture",
        "casework" => "casework",
        "plumbing" | "plumbing_fixture" | "plumbing_fixtures" => "plumbing",
        "drain" => "drain",
        "pipefitting" | "pipe_fitting" | "pipe_fittings" => "pipefitting",
        "pipeaccessory" | "pipe_accessory" | "pipe_accessories" => "pipeaccessory",
        "ductfitting" | "duct_fitting" | "duct_fittings" => "ductfitting",
        "ductaccessory" | "duct_accessory" | "duct_accessories" => "ductaccessory",
        "airterminal" | "air_terminal" | "air_terminals" => "airterminal",
        "cabletrayfitting" | "cable_tray_fitting" | "cable_tray_fittings" => "cabletrayfitting",
        "conduitfitting" | "conduit_fitting" | "conduit_fittings" => "conduitfitting",
        "audiovisual" | "audio_visual" => "audiovisual",
        "fireprotection" | "fire_protection" => "fireprotection",
        "firealarm" | "fire_alarm" => "firealarm",
        "irrigationsprinkler" | "irrigation_sprinkler" => "irrigationsprinkler",
        "irrigationvalve" | "irrigation_valve" => "irrigationvalve",
        "mechanical" | "mechanical_equipment" | "mechanicalequipment" => "mechanical",
        "equipment" | "electrical" | "electrical_equipment" | "electricalequipment" => "equipment",
        "outlet" | "electrical_fixture" | "electrical_fixtures" | "electricalfixture"
        | "electricalfixtures" => "outlet",
        "switch" => "switch",
        "earthing" => "earthing",
        "inspectionbox" => "inspectionbox",
        "lighting" | "lighting_fixture" | "lighting_fixtures" => "lighting",
        "specialty" | "specialty_equipment" | "speciality" | "speciality_equipment" => "specialty",
        "planting" => "planting",
        "site" | "parking" => "site",
        "entourage" => "entourage",
        "dataoutlet" => "dataoutlet",
        "voiceoutlet" => "voiceoutlet",
        "patchpanel" => "patchpanel",
        "rack" => "rack",
        "generic" | "generic_model" | "generic_models" | "structural_foundation"
        | "foundation" => "generic",
        _ => return None,
    };
    is_valid_bimc_family_category(canonical).then_some(canonical)
}

pub(super) fn resolve_bimc_component_category(fdef: Option<&Value>) -> &'static str {
    if let Some(fd) = fdef {
        if let Some(bc) = fd
            .get("source_meta")
            .and_then(|m| m.get("bimcraft_category"))
            .and_then(Value::as_str)
            .map(str::trim)
        {
            // Never return door/window/annotation/title_block/profile for a placed Component.
            if let Some(canonical) = normalize_bimc_component_category_token(bc) {
                return canonical;
            }
        }
        if let Some(rc) = fd.get("category").and_then(Value::as_str) {
            let mapped = map_revit_category_to_bimcraft(rc);
            if !matches!(mapped, "door" | "window" | "profile") {
                return mapped;
            }
        }
    }
    "generic"
}

pub(super) fn bimc_host_for_ir_form(pf: &Value, valid_plane_guids: &HashSet<String>) -> Value {
    if let Some(hp) = pf
        .get("host_plane")
        .and_then(Value::as_str)
        .filter(|g| valid_plane_guids.contains(*g))
    {
        return json!({ "plane": hp });
    }
    let plane_guid = match pf
        .get("plane")
        .and_then(Value::as_str)
        .unwrap_or("xy")
        .to_ascii_lowercase()
        .as_str()
    {
        "xz" => BIMC_PLANE_FRONT_BACK,
        "yz" => BIMC_PLANE_LEFT_RIGHT,
        _ => BIMC_PLANE_REF_LEVEL,
    };
    json!({ "plane": plane_guid })
}

pub(super) fn resolve_bimc_form_material(
    pf: &Value,
    material_param_names: &HashSet<String>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
) -> Option<String> {
    if let Some(mp) = pf
        .get("material_param")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && material_param_names.contains(*s))
    {
        return Some(mp.to_string());
    }
    pf.get("material")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|mname| ensure_bimc_material(project, next_id, mname))
}

pub(super) fn ir_curves_to_bimc_sketch(curves: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    let read_pt2_expr = |v: Option<&Value>| -> Option<[Value; 2]> {
        let a = v?.as_array()?;
        if a.len() < 2 {
            return None;
        }
        Some([expr_json_from_ir(&a[0])?, expr_json_from_ir(&a[1])?])
    };
    for c in curves {
        let ctype = c.get("type").and_then(Value::as_str).unwrap_or("line");
        match ctype {
            "circle" => {
                let Some(center) = read_pt2_expr(c.get("center").or_else(|| c.get("centre"))) else {
                    continue;
                };
                let Some(radius) = c.get("radius").and_then(expr_json_from_ir) else {
                    continue;
                };
                if radius.as_f64().is_some_and(|r| r <= 1e-4) {
                    continue;
                }
                out.push(json!({ "centre": center, "radius": radius }));
            }
            "arc" => {
                let (Some(s), Some(e)) = (read_pt2_expr(c.get("start")), read_pt2_expr(c.get("end")))
                else {
                    continue;
                };
                let turn = c
                    .get("turn_deg")
                    .or_else(|| c.get("turn"))
                    .and_then(expr_json_from_ir)
                    .or_else(|| {
                        let (Some(sx), Some(sy), Some(ex), Some(ey)) =
                            (s[0].as_f64(), s[1].as_f64(), e[0].as_f64(), e[1].as_f64())
                        else {
                            return None;
                        };
                        let m = c.get("mid").and_then(Value::as_array)?;
                        if m.len() < 2 {
                            return None;
                        }
                        let (mx, my) = (m[0].as_f64()?, m[1].as_f64()?);
                        let arc_p = bimmux_geom::fit_arc_2d([sx, sy], [mx, my], [ex, ey])?;
                        let deg = arc_p.sweep.to_degrees();
                        (deg.is_finite() && deg.abs() > 1e-4 && deg.abs() < 359.999)
                            .then(|| json!(deg))
                    });
                let mut line = Map::new();
                line.insert("start".to_string(), json!(s));
                line.insert("end".to_string(), json!(e));
                if let Some(t) = turn {
                    if !t.as_f64().is_some_and(|d| d.abs() <= 1e-4) {
                        line.insert("turn".to_string(), t);
                    }
                }
                out.push(Value::Object(line));
            }
            "elliptical_arc" => {
                // Tessellate elliptical arcs to straight chords (BIMCraft FormLine supports lines/arcs/circles).
                let Some(ca) = c
                    .get("center")
                    .or_else(|| c.get("centre"))
                    .and_then(Value::as_array)
                else {
                    continue;
                };
                if ca.len() < 2 {
                    continue;
                }
                let (Some(cx), Some(cy), Some(rx), Some(ry)) = (
                    ca[0].as_f64().or_else(|| ca[0].as_str().and_then(|s| s.parse().ok())),
                    ca[1].as_f64().or_else(|| ca[1].as_str().and_then(|s| s.parse().ok())),
                    c.get("rx").and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))),
                    c.get("ry").and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))),
                ) else {
                    continue;
                };
                let rot = c
                    .get("rotation_deg")
                    .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                    .unwrap_or(0.0)
                    .to_radians();
                let a0 = c
                    .get("start_deg")
                    .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                    .unwrap_or(0.0);
                let a1 = c
                    .get("end_deg")
                    .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                    .unwrap_or(360.0);
                let n = (((a1 - a0).abs() / 15.0).ceil() as usize).clamp(8, 48);
                let (sr, cr) = rot.sin_cos();
                let pt_at = |deg: f64| -> [f64; 2] {
                    let r = deg.to_radians();
                    let lx = rx * r.cos();
                    let ly = ry * r.sin();
                    [cx + lx * cr - ly * sr, cy + lx * sr + ly * cr]
                };
                for k in 0..n {
                    let p0 = pt_at(a0 + (a1 - a0) * (k as f64) / (n as f64));
                    let p1 = pt_at(a0 + (a1 - a0) * ((k + 1) as f64) / (n as f64));
                    if (p1[0] - p0[0]).hypot(p1[1] - p0[1]) > 1e-4 {
                        out.push(json!({ "start": p0, "end": p1 }));
                    }
                }
            }
            _ => {
                let (Some(s), Some(e)) = (read_pt2_expr(c.get("start")), read_pt2_expr(c.get("end")))
                else {
                    continue;
                };
                if let (Some(sx), Some(sy), Some(ex), Some(ey)) =
                    (s[0].as_f64(), s[1].as_f64(), e[0].as_f64(), e[1].as_f64())
                {
                    if (ex - sx).hypot(ey - sy) <= 1e-4 {
                        continue;
                    }
                }
                out.push(json!({ "start": s, "end": e }));
            }
        }
    }
    out
}

pub(super) fn ir_profile_to_bimc_sketch(profile: &[Value], holes: Option<&[Value]>) -> Vec<Value> {
    let mut out = Vec::new();
    let mut push_ring = |ring: &[Value]| {
        let mut pts: Vec<[Value; 2]> = Vec::with_capacity(ring.len());
        for p in ring {
            let Some(a) = p.as_array() else {
                continue;
            };
            if a.len() < 2 {
                continue;
            }
            let (Some(u), Some(v)) = (expr_json_from_ir(&a[0]), expr_json_from_ir(&a[1])) else {
                continue;
            };
            if let Some(prev) = pts.last() {
                if let (Some(pu), Some(pv), Some(cu), Some(cv)) =
                    (prev[0].as_f64(), prev[1].as_f64(), u.as_f64(), v.as_f64())
                {
                    if (cu - pu).hypot(cv - pv) <= 1e-4 {
                        continue;
                    }
                }
            }
            pts.push([u, v]);
        }
        if let [first, .., last] = &pts[..] {
            if let (Some(fu), Some(fv), Some(lu), Some(lv)) = (
                first[0].as_f64(),
                first[1].as_f64(),
                last[0].as_f64(),
                last[1].as_f64(),
            ) {
                if (lu - fu).hypot(lv - fv) <= 1e-4 {
                    pts.pop();
                }
            }
        }
        if pts.len() < 3 {
            return;
        }
        for i in 0..pts.len() {
            let a = &pts[i];
            let b = &pts[(i + 1) % pts.len()];
            out.push(json!({ "start": [a[0], a[1]], "end": [b[0], b[1]] }));
        }
    };
    push_ring(profile);
    if let Some(h_arr) = holes {
        for h in h_arr {
            if let Some(ha) = h.as_array() {
                push_ring(ha);
            }
        }
    }
    out
}

pub(super) fn ir_mesh_to_bimc_tris(mesh: &Value) -> Vec<Value> {
    let Some(verts) = mesh.get("vertices").and_then(Value::as_array) else {
        return Vec::new();
    };
    let pts: Vec<[f64; 3]> = verts
        .iter()
        .filter_map(|v| {
            let a = v.as_array()?;
            if a.len() < 3 {
                return None;
            }
            let (x, y, z) = (a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?);
            if x.is_finite()
                && y.is_finite()
                && z.is_finite()
                && x.abs() <= 1e9
                && y.abs() <= 1e9
                && z.abs() <= 1e9
            {
                Some([x, y, z])
            } else {
                None
            }
        })
        .collect();
    if pts.len() < 3 {
        return Vec::new();
    }
    let mut tris = Vec::new();
    // Standard IR v0.3 inline_mesh uses `faces: [[i, j, k], ...]` (triangles or quads).
    if let Some(faces) = mesh.get("faces").and_then(Value::as_array) {
        for f in faces {
            let Some(fa) = f.as_array() else {
                continue;
            };
            if fa.len() == 3 {
                if let (Some(i0), Some(i1), Some(i2)) =
                    (fa[0].as_u64(), fa[1].as_u64(), fa[2].as_u64())
                {
                    if let (Some(&a), Some(&b), Some(&c)) =
                        (pts.get(i0 as usize), pts.get(i1 as usize), pts.get(i2 as usize))
                    {
                        tris.push(json!([a, b, c]));
                    }
                }
            } else if fa.len() >= 4 {
                let idxs: Vec<usize> = fa
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|i| i as usize)
                    .collect();
                if idxs.len() >= 4 {
                    for k in 1..idxs.len() - 1 {
                        if let (Some(&a), Some(&b), Some(&c)) =
                            (pts.get(idxs[0]), pts.get(idxs[k]), pts.get(idxs[k + 1]))
                        {
                            tris.push(json!([a, b, c]));
                        }
                    }
                }
            }
        }
    } else if let Some(indices) = mesh.get("indices").and_then(Value::as_array) {
        let idxs: Vec<usize> = indices
            .iter()
            .filter_map(Value::as_u64)
            .map(|i| i as usize)
            .collect();
        for tri in idxs.as_chunks::<3>().0 {
            if let (Some(&a), Some(&b), Some(&c)) =
                (pts.get(tri[0]), pts.get(tri[1]), pts.get(tri[2]))
            {
                tris.push(json!([a, b, c]));
            }
        }
    }
    tris
}

pub(super) fn push_bimc_mesh_forms(
    tris: Vec<Value>,
    mat_guid: Option<&str>,
    visible_expr: Option<&str>,
    is_void: bool,
    forms_out: &mut Vec<Value>,
) {
    if tris.is_empty() {
        return;
    }
    for chunk in tris.chunks(BIMC_MAX_TRIANGLES_PER_FORM) {
        let mut fo = Map::new();
        fo.insert("mesh".to_string(), Value::Array(chunk.to_vec()));
        if is_void {
            fo.insert("void".to_string(), json!(true));
        }
        if let Some(m) = mat_guid.filter(|s| !s.is_empty()) {
            fo.insert("material".to_string(), json!(m));
        }
        if let Some(v) = visible_expr.filter(|s| !s.is_empty()) {
            fo.insert("visible".to_string(), json!(v));
        }
        forms_out.push(Value::Object(fo));
    }
}

pub(super) type BakedMeshGroup = (Vec<Value>, Option<String>);

pub(super) fn extract_baked_mesh_groups(
    entry: &Value,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
) -> Vec<BakedMeshGroup> {
    let mut groups = Vec::new();
    let mut handle_one = |obj: &Value, proj: &mut Map<String, Value>, nid: &mut u64| {
        let Some(mesh) = obj.get("mesh") else {
            return;
        };
        let tris = ir_mesh_to_bimc_tris(mesh);
        if tris.is_empty() {
            return;
        }
        let mat_guid = obj
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|m| ensure_bimc_material(proj, nid, m));
        groups.push((tris, mat_guid));
    };
    if let Some(arr) = entry.as_array() {
        for item in arr {
            handle_one(item, project, next_id);
        }
    } else if entry.is_object() {
        handle_one(entry, project, next_id);
    }
    groups
}

pub(super) struct BuiltBimcForms {
    pub(super) forms: Vec<Value>,
    /// Optional synthetic integer type parameter `(param_name, type_name -> index)` when
    /// baked-only families have distinct meshes across multiple types.
    pub(super) type_variant_selector: Option<(String, BTreeMap<String, i64>)>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_bimc_forms_from_ir_def(
    fdef: &Value,
    type_name: &str,
    material_param_names: &HashSet<String>,
    valid_plane_guids: &HashSet<String>,
    existing_param_names: &HashSet<String>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
) -> BuiltBimcForms {
    let mut forms_out = Vec::new();
    if let Some(pforms) = fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
    {
        for pf in pforms {
            // Skip secondary loop pieces whose parent multi-loop sketch was already emitted via `curves`.
            if pf
                .get("curves_merged_into")
                .and_then(Value::as_str)
                .is_some()
            {
                continue;
            }
            let kind = pf.get("kind").and_then(Value::as_str).unwrap_or("");
            let is_void = pf.get("is_void").and_then(Value::as_bool).unwrap_or(false);
            let void_cuts = if is_void {
                pf.get("cuts")
                    .and_then(Value::as_str)
                    .filter(|s| matches!(*s, "both" | "host" | "forms"))
            } else {
                None
            };
            let visible_expr = pf
                .get("visible")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mat_ref = resolve_bimc_form_material(pf, material_param_names, project, next_id);

            match kind {
                "box_extrusion" => {
                    let (Some(x0), Some(x1), Some(y0), Some(y1), Some(z0), Some(z1)) = (
                        pf.get("x0").and_then(expr_json_from_ir),
                        pf.get("x1").and_then(expr_json_from_ir),
                        pf.get("y0").and_then(expr_json_from_ir),
                        pf.get("y1").and_then(expr_json_from_ir),
                        pf.get("z0").and_then(expr_json_from_ir),
                        pf.get("z1").and_then(expr_json_from_ir),
                    ) else {
                        if let Some(fm) = pf.get("fallback_mesh") {
                            let tris = ir_mesh_to_bimc_tris(fm);
                            push_bimc_mesh_forms(
                                tris,
                                mat_ref.as_deref(),
                                visible_expr,
                                is_void,
                                &mut forms_out,
                            );
                        }
                        continue;
                    };
                    if let (Some(nx0), Some(nx1), Some(ny0), Some(ny1), Some(nz0), Some(nz1)) = (
                        x0.as_f64(),
                        x1.as_f64(),
                        y0.as_f64(),
                        y1.as_f64(),
                        z0.as_f64(),
                        z1.as_f64(),
                    ) {
                        if (nx1 - nx0).abs() <= 1e-3
                            || (ny1 - ny0).abs() <= 1e-3
                            || (nz1 - nz0).abs() <= 1e-3
                        {
                            continue;
                        }
                    }
                    let mut fo = Map::new();
                    fo.insert("host".to_string(), json!({ "plane": BIMC_PLANE_REF_LEVEL }));
                    fo.insert(
                        "sketch".to_string(),
                        json!([
                            { "start": [x0.clone(), y0.clone()], "end": [x1.clone(), y0.clone()] },
                            { "start": [x1.clone(), y0.clone()], "end": [x1.clone(), y1.clone()] },
                            { "start": [x1.clone(), y1.clone()], "end": [x0.clone(), y1.clone()] },
                            { "start": [x0.clone(), y1.clone()], "end": [x0, y0] }
                        ]),
                    );
                    fo.insert("from".to_string(), z0);
                    fo.insert("to".to_string(), z1);
                    if is_void {
                        fo.insert("void".to_string(), json!(true));
                        if let Some(vc) = void_cuts {
                            fo.insert("cuts".to_string(), json!(vc));
                        }
                    }
                    if let Some(vis) = visible_expr {
                        fo.insert("visible".to_string(), json!(vis));
                    }
                    if let Some(m) = mat_ref {
                        fo.insert("material".to_string(), json!(m));
                    }
                    forms_out.push(Value::Object(fo));
                }
                "polygon_extrusion" => {
                    let from_v = pf
                        .get("from")
                        .and_then(expr_json_from_ir)
                        .unwrap_or_else(|| json!(0.0));
                    let to_v = pf
                        .get("to")
                        .and_then(expr_json_from_ir)
                        .unwrap_or_else(|| json!(0.0));
                    let sketch = if let Some(curves) = pf.get("curves").and_then(Value::as_array) {
                        let mut s = ir_curves_to_bimc_sketch(curves);
                        if let Some(vloops) = pf.get("void_loops").and_then(Value::as_array) {
                            for vl in vloops {
                                if let Some(v_arr) = vl.as_array() {
                                    s.extend(ir_curves_to_bimc_sketch(v_arr));
                                }
                            }
                        }
                        s
                    } else if let Some(prof) = pf.get("profile").and_then(Value::as_array) {
                        ir_profile_to_bimc_sketch(
                            prof,
                            pf.get("holes").and_then(Value::as_array).map(Vec::as_slice),
                        )
                    } else {
                        Vec::new()
                    };
                    let degenerate_span = from_v
                        .as_f64()
                        .zip(to_v.as_f64())
                        .is_some_and(|(a, b)| (b - a).abs() <= 1e-3);
                    if !sketch.is_empty()
                        && sketch.len() <= BIMC_MAX_SKETCH_LINES
                        && !degenerate_span
                    {
                        let mut fo = Map::new();
                        fo.insert(
                            "host".to_string(),
                            bimc_host_for_ir_form(pf, valid_plane_guids),
                        );
                        fo.insert("sketch".to_string(), Value::Array(sketch));
                        fo.insert("from".to_string(), from_v);
                        fo.insert("to".to_string(), to_v);
                        if is_void {
                            fo.insert("void".to_string(), json!(true));
                            if let Some(vc) = void_cuts {
                                fo.insert("cuts".to_string(), json!(vc));
                            }
                        }
                        if let Some(vis) = visible_expr {
                            fo.insert("visible".to_string(), json!(vis));
                        }
                        if let Some(m) = mat_ref {
                            fo.insert("material".to_string(), json!(m));
                        }
                        forms_out.push(Value::Object(fo));
                    } else if let Some(fm) = pf.get("fallback_mesh") {
                        let tris = ir_mesh_to_bimc_tris(fm);
                        push_bimc_mesh_forms(
                            tris,
                            mat_ref.as_deref(),
                            visible_expr,
                            is_void,
                            &mut forms_out,
                        );
                    }
                }
                "blend" => {
                    let from_v = pf
                        .get("from")
                        .and_then(expr_json_from_ir)
                        .unwrap_or_else(|| json!(0.0));
                    let to_v = pf
                        .get("to")
                        .and_then(expr_json_from_ir)
                        .unwrap_or_else(|| json!(0.0));
                    let bot_sketch = if let Some(bc) =
                        pf.get("bottom_curves").and_then(Value::as_array)
                    {
                        ir_curves_to_bimc_sketch(bc)
                    } else if let Some(bp) = pf.get("bottom_profile").and_then(Value::as_array) {
                        ir_profile_to_bimc_sketch(bp, None)
                    } else {
                        Vec::new()
                    };
                    let top_sketch = if let Some(tc) =
                        pf.get("top_curves").and_then(Value::as_array)
                    {
                        ir_curves_to_bimc_sketch(tc)
                    } else if let Some(tp) = pf.get("top_profile").and_then(Value::as_array) {
                        ir_profile_to_bimc_sketch(tp, None)
                    } else {
                        Vec::new()
                    };
                    let degenerate_span = from_v
                        .as_f64()
                        .zip(to_v.as_f64())
                        .is_some_and(|(a, b)| (b - a).abs() <= 1e-3);
                    if !bot_sketch.is_empty()
                        && !top_sketch.is_empty()
                        && bot_sketch.len() <= BIMC_MAX_SKETCH_LINES
                        && top_sketch.len() <= BIMC_MAX_SKETCH_LINES
                        && !degenerate_span
                    {
                        let mut fo = Map::new();
                        fo.insert(
                            "host".to_string(),
                            bimc_host_for_ir_form(pf, valid_plane_guids),
                        );
                        fo.insert("sketch".to_string(), Value::Array(bot_sketch));
                        fo.insert("top".to_string(), Value::Array(top_sketch));
                        fo.insert("from".to_string(), from_v);
                        fo.insert("to".to_string(), to_v);
                        if is_void {
                            fo.insert("void".to_string(), json!(true));
                            if let Some(vc) = void_cuts {
                                fo.insert("cuts".to_string(), json!(vc));
                            }
                        }
                        if let Some(vis) = visible_expr {
                            fo.insert("visible".to_string(), json!(vis));
                        }
                        if let Some(m) = mat_ref {
                            fo.insert("material".to_string(), json!(m));
                        }
                        forms_out.push(Value::Object(fo));
                    } else if let Some(fm) = pf.get("fallback_mesh") {
                        let tris = ir_mesh_to_bimc_tris(fm);
                        push_bimc_mesh_forms(
                            tris,
                            mat_ref.as_deref(),
                            visible_expr,
                            is_void,
                            &mut forms_out,
                        );
                    }
                }
                _ => {
                    if let Some(fm) = pf.get("fallback_mesh") {
                        let tris = ir_mesh_to_bimc_tris(fm);
                        push_bimc_mesh_forms(
                            tris,
                            mat_ref.as_deref(),
                            visible_expr,
                            is_void,
                            &mut forms_out,
                        );
                    }
                }
            }
        }
    }
    if !forms_out.is_empty() {
        return BuiltBimcForms {
            forms: forms_out,
            type_variant_selector: None,
        };
    }

    // Fallback: baked triangle mesh(es) from IR family_definitions (supports both single object
    // and multi-material array entries, `faces` and `indices`, and distinct per-type baked meshes).
    let Some(baked_map) = fdef.get("baked").and_then(Value::as_object) else {
        return BuiltBimcForms {
            forms: forms_out,
            type_variant_selector: None,
        };
    };

    let mut per_type_groups: Vec<(String, Vec<BakedMeshGroup>)> = Vec::new();
    for (tn, entry) in baked_map {
        let groups = extract_baked_mesh_groups(entry, project, next_id);
        if !groups.is_empty() {
            per_type_groups.push((tn.clone(), groups));
        }
    }
    if per_type_groups.is_empty() {
        return BuiltBimcForms {
            forms: forms_out,
            type_variant_selector: None,
        };
    }

    // Check if all baked types share identical geometry/materials; if so, emit once without selector.
    let all_same = per_type_groups
        .iter()
        .skip(1)
        .all(|(_, g)| *g == per_type_groups[0].1);

    if all_same || per_type_groups.len() == 1 {
        let chosen = per_type_groups
            .iter()
            .find(|(tn, _)| tn == type_name)
            .unwrap_or(&per_type_groups[0]);
        for (tris, mat_guid) in &chosen.1 {
            push_bimc_mesh_forms(tris.clone(), mat_guid.as_deref(), None, false, &mut forms_out);
        }
        return BuiltBimcForms {
            forms: forms_out,
            type_variant_selector: None,
        };
    }

    // Multiple types with distinct baked meshes: gate each type's mesh forms with an integer selector.
    let mut sel_name = "BimmuxTypeIndex".to_string();
    let mut suffix = 1usize;
    while existing_param_names.contains(&sel_name) {
        suffix += 1;
        sel_name = format!("BimmuxTypeIndex_{}", suffix);
    }
    let mut map_out: BTreeMap<String, i64> = BTreeMap::new();
    let mut unique_groups: Vec<(i64, Vec<BakedMeshGroup>)> = Vec::new();
    for (tn, groups) in per_type_groups {
        if let Some((idx, _)) = unique_groups.iter().find(|(_, g)| *g == groups) {
            map_out.insert(tn, *idx);
        } else {
            let idx = (unique_groups.len() + 1) as i64;
            map_out.insert(tn, idx);
            unique_groups.push((idx, groups));
        }
    }
    for (idx, groups) in unique_groups {
        let vis = format!("{} = {}", sel_name, idx);
        for (tris, mat_guid) in groups {
            push_bimc_mesh_forms(
                tris,
                mat_guid.as_deref(),
                Some(&vis),
                false,
                &mut forms_out,
            );
        }
    }
    BuiltBimcForms {
        forms: forms_out,
        type_variant_selector: Some((sel_name, map_out)),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn ensure_bimc_family_and_type(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    fam_name: &str,
    type_name: &str,
    cat_s: &str,
    fdef: Option<&Value>,
    opening_dims: Option<(f64, f64, f64)>,
    work_plane_based: bool,
) -> (String, String) {
    let is_hosted = matches!(cat_s, "door" | "window");
    let already_exists = project
        .get("families")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key(fam_name));

    if !already_exists {
        let mut params_out: Vec<Value> = Vec::new();
        let mut param_names: HashSet<String> = HashSet::new();
        let mut type_param_kinds: HashMap<String, &'static str> = HashMap::new();
        let mut material_param_names: HashSet<String> = HashSet::new();

        if let Some(fd) = fdef {
            if let Some(params) = fd.get("parameters").and_then(Value::as_array) {
                for p in params {
                    let pname = p
                        .get("name")
                        .or_else(|| p.get("key"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if pname.is_empty()
                        || !is_bimcraft_nameable(pname)
                        || (is_hosted && pname == "Wall Thickness")
                        || !param_names.insert(pname.to_string())
                    {
                        continue;
                    }
                    let spec = p.get("spec").and_then(Value::as_str).unwrap_or("length");
                    let kind = match spec {
                        "length" => "length",
                        "number" => "number",
                        "integer" => "integer",
                        "area" => "area",
                        "volume" => "volume",
                        "angle" => "angle",
                        "yes_no" | "boolean" | "yesno" => "yesno",
                        "material" => "material",
                        "url" => "url",
                        "family_type" | "familytype" => "familytype",
                        _ => "text",
                    };
                    if kind == "material" {
                        material_param_names.insert(pname.to_string());
                    }
                    let is_instance = p.get("scope").and_then(Value::as_str) == Some("instance");
                    let formula_opt = p
                        .get("formula")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|f| {
                            !f.is_empty()
                                && !matches!(kind, "material" | "text" | "url" | "familytype")
                        });
                    let mut po = Map::new();
                    po.insert("name".to_string(), json!(pname));
                    po.insert("kind".to_string(), json!(kind));
                    if kind == "familytype" {
                        let of_cat = p
                            .get("family_type_category")
                            .and_then(Value::as_str)
                            .map(map_revit_category_to_bimcraft)
                            .unwrap_or("generic");
                        po.insert("of".to_string(), json!(of_cat));
                    }
                    if is_instance {
                        po.insert("instance".to_string(), json!(true));
                    } else if formula_opt.is_none() {
                        type_param_kinds.insert(pname.to_string(), kind);
                    }
                    if let Some(f) = formula_opt {
                        po.insert("formula".to_string(), json!(f));
                    }
                    if let Some(dv) = p.get("default") {
                        match kind {
                            "length" | "number" | "area" | "volume" | "angle" => {
                                if let Some(mm) = ir_value_as_mm(dv, 1.0) {
                                    po.insert("value".to_string(), json!(mm));
                                }
                            }
                            "integer" => {
                                if let Some(mm) = ir_value_as_mm(dv, 1.0) {
                                    po.insert("value".to_string(), json!(mm.round() as i64));
                                }
                            }
                            "yesno" => {
                                if let Some(b) = dv
                                    .as_bool()
                                    .or_else(|| dv.get("value").and_then(Value::as_bool))
                                {
                                    po.insert("value".to_string(), json!(b));
                                }
                            }
                            "material" => {
                                if let Some(ms) = dv
                                    .as_str()
                                    .or_else(|| dv.get("value").and_then(Value::as_str))
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    let mg = ensure_bimc_material(project, next_id, ms);
                                    po.insert("value".to_string(), json!(mg));
                                }
                            }
                            _ => {
                                if let Some(raw_v) = dv.get("value") {
                                    po.insert("value".to_string(), raw_v.clone());
                                } else if !dv.is_object() {
                                    po.insert("value".to_string(), dv.clone());
                                }
                            }
                        }
                    }
                    params_out.push(Value::Object(po));
                }
            }
        }

        if is_hosted {
            let (dw, dh, _) = opening_dims.unwrap_or((900.0, 2100.0, 0.0));
            for (req, def_v) in [("Width", dw), ("Height", dh)] {
                if !param_names.contains(req) {
                    params_out.push(json!({
                        "name": req,
                        "kind": "length",
                        "value": def_v
                    }));
                    param_names.insert(req.to_string());
                    type_param_kinds.insert(req.to_string(), "length");
                }
            }
        }

        // Collect custom non-datum reference planes from IR parametric spec if present.
        let mut custom_planes_out: Vec<Value> = Vec::new();
        let mut valid_plane_guids: HashSet<String> = HashSet::from([
            BIMC_PLANE_REF_LEVEL.to_string(),
            BIMC_PLANE_FRONT_BACK.to_string(),
            BIMC_PLANE_LEFT_RIGHT.to_string(),
        ]);
        if let Some(planes_arr) = fdef
            .and_then(|fd| fd.get("parametric"))
            .and_then(|p| p.get("planes"))
            .and_then(Value::as_array)
        {
            let mut seen_names: HashSet<String> = HashSet::from([
                "Ref. Level".to_string(),
                "Center (Front/Back)".to_string(),
                "Center (Left/Right)".to_string(),
            ]);
            for p in planes_arr {
                let Some(pg) = p.get("guid").and_then(Value::as_str).filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if is_bimc_datum_guid(pg) || valid_plane_guids.contains(pg) {
                    continue;
                }
                let (Some(s), Some(e), Some(u)) = (
                    p.get("start").and_then(Value::as_array),
                    p.get("end").and_then(Value::as_array),
                    p.get("up").and_then(Value::as_array),
                ) else {
                    continue;
                };
                if s.len() < 3 || e.len() < 3 || u.len() < 3 {
                    continue;
                }
                let mut po = Map::new();
                po.insert("guid".to_string(), json!(pg));
                if let Some(n) = p
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !seen_names.contains(*s))
                {
                    seen_names.insert(n.to_string());
                    po.insert("name".to_string(), json!(n));
                }
                po.insert("start".to_string(), json!([s[0], s[1], s[2]]));
                po.insert("end".to_string(), json!([e[0], e[1], e[2]]));
                po.insert("up".to_string(), json!([u[0], u[1], u[2]]));
                po.insert("reference".to_string(), json!("weak"));
                valid_plane_guids.insert(pg.to_string());
                custom_planes_out.push(Value::Object(po));
            }
        }

        let built = fdef
            .map(|fd| {
                build_bimc_forms_from_ir_def(
                    fd,
                    type_name,
                    &material_param_names,
                    &valid_plane_guids,
                    &param_names,
                    project,
                    next_id,
                )
            })
            .unwrap_or(BuiltBimcForms {
                forms: Vec::new(),
                type_variant_selector: None,
            });

        if let Some((ref sel_name, _)) = built.type_variant_selector {
            params_out.push(json!({
                "name": sel_name,
                "kind": "integer",
                "value": 1
            }));
            param_names.insert(sel_name.clone());
            type_param_kinds.insert(sel_name.clone(), "integer");
        }

        let mut types_map = Map::new();
        if let Some(fd) = fdef {
            if let Some(t_arr) = fd.get("types").and_then(Value::as_array) {
                for t in t_arr {
                    let Some(tn) = t
                        .get("name")
                        .or_else(|| t.get("key"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let mut tv = Map::new();
                    if let Some(vals) = t.get("values").and_then(Value::as_object) {
                        for (k, v) in vals {
                            let Some(&pkind) = type_param_kinds.get(k) else {
                                continue;
                            };
                            match pkind {
                                "length" | "number" | "area" | "volume" | "angle" => {
                                    if let Some(mm) = ir_value_as_mm(v, 1.0) {
                                        tv.insert(k.clone(), json!(mm));
                                    }
                                }
                                "integer" => {
                                    if let Some(mm) = ir_value_as_mm(v, 1.0) {
                                        tv.insert(k.clone(), json!(mm.round() as i64));
                                    }
                                }
                                "yesno" => {
                                    if let Some(b) = v
                                        .as_bool()
                                        .or_else(|| v.get("value").and_then(Value::as_bool))
                                    {
                                        tv.insert(k.clone(), json!(b));
                                    }
                                }
                                "material" => {
                                    if let Some(ms) = v
                                        .as_str()
                                        .or_else(|| v.get("value").and_then(Value::as_str))
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                    {
                                        let mg = ensure_bimc_material(project, next_id, ms);
                                        tv.insert(k.clone(), json!(mg));
                                    }
                                }
                                "familytype" => {}
                                _ => {
                                    if let Some(s) = v.as_str() {
                                        tv.insert(k.clone(), json!(s));
                                    }
                                }
                            }
                        }
                    }
                    if is_hosted {
                        let (dw, dh, _) = opening_dims.unwrap_or((900.0, 2100.0, 0.0));
                        if type_param_kinds.contains_key("Width") {
                            tv.entry("Width".to_string()).or_insert_with(|| json!(dw));
                        }
                        if type_param_kinds.contains_key("Height") {
                            tv.entry("Height".to_string()).or_insert_with(|| json!(dh));
                        }
                    }
                    if let Some((ref sel_name, ref sel_map)) = built.type_variant_selector {
                        if let Some(&idx) = sel_map.get(tn) {
                            tv.insert(sel_name.clone(), json!(idx));
                        }
                    }
                    types_map.insert(tn.to_string(), Value::Object(tv));
                }
            }
        }

        if !types_map.contains_key(type_name) {
            let mut tv = Map::new();
            if let Some((w, h, _)) = opening_dims {
                if is_hosted {
                    if type_param_kinds.contains_key("Width") {
                        tv.insert("Width".to_string(), json!(w));
                    }
                    if type_param_kinds.contains_key("Height") {
                        tv.insert("Height".to_string(), json!(h));
                    }
                }
            }
            if let Some((ref sel_name, ref sel_map)) = built.type_variant_selector {
                let idx = sel_map.get(type_name).copied().unwrap_or(1);
                tv.insert(sel_name.clone(), json!(idx));
            }
            types_map.insert(type_name.to_string(), Value::Object(tv));
        }

        let mut fam_obj = Map::new();
        fam_obj.insert("category".to_string(), json!(cat_s));
        if let Some(fd) = fdef {
            if let Some(op) = fd
                .get("source_meta")
                .and_then(|m| m.get("bimcraft_operation"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if is_hosted && !(cat_s == "window" && matches!(op, "sectional" | "roller")) {
                    fam_obj.insert("operation".to_string(), json!(op));
                }
            }
        }
        if !params_out.is_empty() {
            fam_obj.insert("parameters".to_string(), Value::Array(params_out));
        }
        fam_obj.insert("types".to_string(), Value::Object(types_map));
        if !custom_planes_out.is_empty() {
            fam_obj.insert("planes".to_string(), Value::Array(custom_planes_out));
        }
        if !built.forms.is_empty() {
            fam_obj.insert("forms".to_string(), Value::Array(built.forms));
        }
        if let Some(fd) = fdef {
            let syms_out = crate::symbols_2d::reconstruct_bimc_symbols_from_ir_def(fd, cat_s);
            if !syms_out.is_empty() {
                fam_obj.insert("symbols".to_string(), Value::Array(syms_out));
            }
        }
        if work_plane_based
            || fdef
                .and_then(|fd| fd.get("work_plane_based"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            fam_obj.insert("work_plane_based".to_string(), json!(true));
        }
        object_mut(project, "families")
            .insert(fam_name.to_string(), Value::Object(fam_obj));
    } else if let Some(fam_obj) = project
        .get_mut("families")
        .and_then(Value::as_object_mut)
        .and_then(|m| m.get_mut(fam_name))
        .and_then(Value::as_object_mut)
    {
        // Existing family (e.g. from --base or an earlier element): never overwrite!
        // Only add the requested type if missing, setting valid type-scoped parameters.
        let type_param_names: HashSet<String> = fam_obj
            .get("parameters")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|p| {
                        !p.get("instance").and_then(Value::as_bool).unwrap_or(false)
                            && !p.get("reporting").and_then(Value::as_bool).unwrap_or(false)
                            && p.get("formula").and_then(Value::as_str).is_none()
                    })
                    .filter_map(|p| p.get("name").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let types_map = object_mut(fam_obj, "types");
        if !types_map.contains_key(type_name) {
            let mut tv = Map::new();
            if let Some((w, h, _)) = opening_dims {
                if is_hosted {
                    if type_param_names.contains("Width") {
                        tv.insert("Width".to_string(), json!(w));
                    }
                    if type_param_names.contains("Height") {
                        tv.insert("Height".to_string(), json!(h));
                    }
                }
            }
            types_map.insert(type_name.to_string(), Value::Object(tv));
        }
        let has_existing_symbols = fam_obj
            .get("symbols")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        if !has_existing_symbols {
            if let Some(fd) = fdef {
                let syms_out = crate::symbols_2d::reconstruct_bimc_symbols_from_ir_def(fd, cat_s);
                if !syms_out.is_empty() {
                    fam_obj.insert("symbols".to_string(), Value::Array(syms_out));
                }
            }
        }
    }

    let lib = object_mut(project, "library");
    let fam_guid = ensure_library_entry(lib, next_id, "family", fam_name);
    let ft_guid = ensure_library_entry(
        lib,
        next_id,
        "family-type",
        &format!("{}: {}", fam_name, type_name),
    );
    (fam_guid, ft_guid)
}
