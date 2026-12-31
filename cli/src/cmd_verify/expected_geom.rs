use super::compare::{CoordFrame, ExpectedGeom};
use super::normalize::{
    lookup_level_z, normalize_railing_for_geom, normalize_ramp_for_geom, normalize_stair_for_geom,
    resolve_column_base_z_mm, resolve_level_offset_z_mm,
};
use super::RevitElementSnapshot;
use bimmux_geom::railings::{build_railing_mesh_v03, resolve_railing_spec};
use bimmux_geom::{
    box_prism_along_segment, build_family_instance_v03_parts, build_plain_wall_meshes,
    build_property_line_mesh, build_ramp_mesh, build_stair_mesh, build_toposolid_mesh,
    classify_family_tier, column_prism, curtain_parts, extract_curve_loop_xy,
    extruded_polygon_prism_with_holes, mesh_is_closed, mesh_signed_volume,
    oriented_prism_along_segment_3d, parse_curve_endpoints, parse_pt3, resolve_beam_dims_mm,
    resolve_column_dims_mm, resolve_constrained_height_mm, resolve_element_mesh,
    resolve_slab_thickness_with_source, resolve_wall_thickness_with_source, subtract_mesh,
    wall_curve_mesh, IrV03Context, RawMesh,
};
use bimmux_ir::defaults::geometry_defaults;
use bimmux_ir::expr::eval_visible_cond;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_expected_element(
    el: &Value,
    sync_key: &str,
    kind: &str,
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context,
    slab_openings_by_host: &HashMap<String, Vec<Vec<[f64; 2]>>>,
    slab_top_z_by_key: &HashMap<String, f64>,
) -> ExpectedGeom {
    if matches!(kind, "level" | "grid" | "room" | "area" | "opening" | "room_separator") {
        return ExpectedGeom::NonSolid;
    }

    let defs = geometry_defaults();
    let lvl_z_opt = lookup_level_z(el, level_z);
    let lvl_z = lvl_z_opt.unwrap_or(0.0);
    let type_name = el
        .get("type_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    match kind {
        "wall" => {
            let sk_lower = sync_key.trim().to_lowercase();
            let curtain = v03_ctx
                .host_walls
                .get(&sk_lower)
                .filter(|hw| hw.arc.is_none())
                .and_then(|hw| Some((hw, curtain_parts(el, &v03_ctx.curtain, scale)?)));
            if let Some((hw, boxes)) = curtain {
                let mut mats = BTreeSet::new();
                let mut parts = Vec::with_capacity(boxes.len());
                for part in boxes {
                    if let Some(ref m) = part.material {
                        if !m.trim().is_empty() {
                            mats.insert(m.trim().to_string());
                        }
                    }
                    parts.push(part.mesh(hw.p0, hw.dir_xy));
                }
                return ExpectedGeom::Comparable {
                    parts,
                    override_volume_mm3: None,
                    expected_materials: mats.into_iter().collect(),
                };
            }

            let resolved_t =
                resolve_wall_thickness_with_source(el, scale, Some(&v03_ctx.system_types_mm), None);
            if resolved_t.used_default && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }

            let mut parts = Vec::new();
            if let Some(hw) = v03_ctx.host_walls.get(&sk_lower) {
                parts.extend(build_plain_wall_meshes(&sk_lower, hw, v03_ctx));
            } else if let Some(curve) = el.get("curve") {
                if let Some((mut p0, mut p1)) = parse_curve_endpoints(curve, scale) {
                    let base_off =
                        el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                    let z_base = resolve_level_offset_z_mm(lvl_z_opt, base_off, Some(p0[2]));
                    p0[2] = z_base;
                    p1[2] = z_base;
                    let h = resolve_constrained_height_mm(
                        el,
                        p0[2],
                        level_z,
                        scale,
                        defs.wall_default_height_mm,
                    );
                    if let Some(m) = wall_curve_mesh(curve, p0, p1, scale, resolved_t.mm, 0.0, h) {
                        parts.push(m);
                    }
                }
            }
            let expected_materials = collect_system_element_materials(el, kind, v03_ctx);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        "floor" | "roof" | "ceiling" | "toposolid" => {
            let resolved_t = resolve_slab_thickness_with_source(
                el,
                kind,
                scale,
                Some(&v03_ctx.system_types_mm),
                None,
            );
            if resolved_t.used_default && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }
            let mut parts = Vec::new();
            let bnd_opt = el.get("boundary").and_then(Value::as_array);
            if bnd_opt.is_some() || (kind == "roof" && bimmux_geom::roof_has_extrusion(el)) {
                let (pts_xy, first_z) = bnd_opt
                    .map(|b| extract_curve_loop_xy(b, scale))
                    .unwrap_or_default();
                let mut holes_xy: Vec<Vec<[f64; 2]>> = Vec::new();
                if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                    for op in openings {
                        let loop_arr = op
                            .as_array()
                            .or_else(|| op.get("boundary").and_then(Value::as_array));
                        if let Some(segs) = loop_arr {
                            let (h_pts, _) = extract_curve_loop_xy(segs, scale);
                            if h_pts.len() >= 3 {
                                holes_xy.push(h_pts);
                            }
                        }
                    }
                }
                if let Some(extra) = slab_openings_by_host.get(&sync_key.to_lowercase()) {
                    holes_xy.extend(extra.iter().cloned());
                }
                let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                let z_top = resolve_level_offset_z_mm(lvl_z_opt, off, first_z);
                let mesh_opt = if kind == "toposolid" {
                    build_toposolid_mesh(&pts_xy, &holes_xy, el, scale, z_top, resolved_t.mm)
                } else if kind == "roof" {
                    bimmux_geom::build_roof_mesh_from_ir(el, &holes_xy, scale, z_top, resolved_t.mm)
                } else {
                    let (z0, z1) = if kind == "ceiling" {
                        (z_top, z_top + resolved_t.mm)
                    } else {
                        (z_top - resolved_t.mm, z_top)
                    };
                    extruded_polygon_prism_with_holes(&pts_xy, &holes_xy, z0, z1)
                };
                if let Some(m) = mesh_opt {
                    parts.push(m);
                }
            }
            let expected_materials = collect_system_element_materials(el, kind, v03_ctx);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        // A strip without volume: position and size are compared, volume is not.
        "property_line" => ExpectedGeom::Comparable {
            parts: build_property_line_mesh(el, scale).into_iter().collect(),
            override_volume_mm3: None,
            expected_materials: collect_direct_material(el),
        },
        "column" => {
            if let Some(fam_ref) = el
                .get("family_ref")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return build_family_expected(el, fam_ref, scale, lvl_z, v03_ctx);
            }
            if !has_known_section_dims(el, type_name) && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }
            let mut parts = Vec::new();
            if let Some(bp) = el.get("base_point").and_then(|p| parse_pt3(p, scale)) {
                let base_off =
                    el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                let z0 = resolve_column_base_z_mm(lvl_z_opt, base_off, bp[2]);
                let h = resolve_constrained_height_mm(
                    el,
                    z0,
                    level_z,
                    scale,
                    defs.column_default_height_mm,
                );
                let (col_w, col_d) = resolve_column_dims_mm(el, scale, None);
                if let Some(m) = column_prism(el, bp, col_w, col_d, z0, h) {
                    parts.push(m);
                }
            }
            let expected_materials = collect_direct_material(el);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        "beam" => {
            if let Some(fam_ref) = el
                .get("family_ref")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return build_family_expected(el, fam_ref, scale, lvl_z, v03_ctx);
            }
            if !has_known_section_dims(el, type_name) && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }
            let mut parts = Vec::new();
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let (beam_w, beam_d) = resolve_beam_dims_mm(el, scale, None);
                    if let Some(m) = box_prism_along_segment(p0, p1, beam_w, -beam_d, 0.0) {
                        parts.push(m);
                    }
                }
            }
            let expected_materials = collect_direct_material(el);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        "stair" => {
            let norm_el = normalize_stair_for_geom(el, scale, level_z);
            let parts = build_stair_mesh(&norm_el, scale, level_z).into_iter().collect();
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_direct_material(el),
            }
        }
        "ramp" => {
            let norm_el = normalize_ramp_for_geom(el, scale, level_z);
            let parts = build_ramp_mesh(&norm_el, scale, level_z).into_iter().collect();
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_direct_material(el),
            }
        }
        "railing" => {
            let norm_el =
                normalize_railing_for_geom(el, scale, level_z, v03_ctx, slab_top_z_by_key);
            let parts = build_railing_mesh_v03(&norm_el, scale, level_z, v03_ctx)
                .into_iter()
                .collect();
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_railing_materials(el, v03_ctx),
            }
        }
        "family_instance" | "door" | "window" | "mep_equipment" => {
            if let Some(fam_ref) = el
                .get("family_ref")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return build_family_expected(el, fam_ref, scale, lvl_z, v03_ctx);
            }
            if let Some(m) = resolve_element_mesh(el, scale) {
                return ExpectedGeom::Comparable {
                    parts: vec![m],
                    override_volume_mm3: None,
                    expected_materials: collect_direct_material(el),
                };
            }
            ExpectedGeom::LibraryUnknown("library_family_geometry_unknown")
        }
        "pipe" | "duct" | "cable_tray" | "conduit" => {
            let mut parts = Vec::new();
            let mut override_vol = None;
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let diam = el.get("diameter_mm").and_then(Value::as_f64);
                    let w_opt = el.get("width_mm").and_then(Value::as_f64);
                    let h_opt = el.get("height_mm").and_then(Value::as_f64);
                    let d = diam.unwrap_or(100.0);
                    let w = w_opt.unwrap_or(d);
                    let h = h_opt.unwrap_or(d);
                    if let Some(m) = oriented_prism_along_segment_3d(p0, p1, w, h) {
                        parts.push(m);
                    }
                    if diam.is_some() && w_opt.is_none() && h_opt.is_none() {
                        let dx = p1[0] - p0[0];
                        let dy = p1[1] - p0[1];
                        let dz = p1[2] - p0[2];
                        let len = (dx * dx + dy * dy + dz * dz).sqrt();
                        override_vol = Some(std::f64::consts::PI * (d * 0.5).powi(2) * len);
                    }
                }
            }
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: override_vol,
                expected_materials: collect_direct_material(el),
            }
        }
        "direct_shape" | "component_family" => {
            let parts = resolve_element_mesh(el, scale).into_iter().collect();
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_direct_material(el),
            }
        }
        "mass" => {
            let mut parts = Vec::new();
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let mut pts_xy: Vec<[f64; 2]> = Vec::new();
                let mut first_z = lvl_z;
                for item in bnd {
                    if let Some(p) = parse_pt3(item, scale) {
                        if pts_xy.is_empty() {
                            first_z = p[2];
                        }
                        pts_xy.push([p[0], p[1]]);
                    }
                }
                if pts_xy.len() < 3 {
                    let (loop_pts, z_opt) = extract_curve_loop_xy(bnd, scale);
                    if loop_pts.len() >= 3 {
                        pts_xy = loop_pts;
                        if let Some(z) = z_opt {
                            first_z = z;
                        }
                    }
                }
                let h = el.get("height").and_then(Value::as_f64).unwrap_or(3000.0) * scale;
                if pts_xy.len() >= 3 {
                    if let Some(m) =
                        extruded_polygon_prism_with_holes(&pts_xy, &[], first_z, first_z + h)
                    {
                        parts.push(m);
                    }
                }
            }
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_direct_material(el),
            }
        }
        _ => ExpectedGeom::LibraryUnknown("unsupported_kind"),
    }
}

fn build_family_expected(
    el: &Value,
    fam_ref: &str,
    scale: f64,
    lvl_z: f64,
    v03_ctx: &IrV03Context,
) -> ExpectedGeom {
    let Some(fdef) = v03_ctx.family_defs.get(&fam_ref.to_lowercase()).copied() else {
        return ExpectedGeom::LibraryUnknown("library_family_geometry_unknown");
    };
    let tier = classify_family_tier(fdef, Some(el));
    if tier == "tier1_library" || tier == "provenance_guard" {
        return ExpectedGeom::LibraryUnknown("library_family_geometry_unknown");
    }

    let has_forms = fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_nested = fdef
        .get("nested_instances")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_baked = fdef
        .get("baked")
        .and_then(Value::as_object)
        .is_some_and(|o| !o.is_empty());
    let has_opening_cut = fdef
        .get("parametric")
        .and_then(|p| p.get("opening_cut"))
        .is_some_and(|v| !v.is_null());

    if !has_forms && !has_nested && !has_baked && has_opening_cut {
        return ExpectedGeom::OpeningOnlyFamily;
    }

    let compiled = build_family_instance_v03_parts(el, v03_ctx, scale, lvl_z, [1.0; 4]);
    let parts: Vec<RawMesh> = compiled.into_iter().map(|(m, _, _)| m).collect();
    let expected_materials = collect_family_materials(el, fdef, v03_ctx, 0);

    ExpectedGeom::Comparable {
        parts,
        override_volume_mm3: None,
        expected_materials,
    }
}

fn has_known_section_dims(el: &Value, type_name: &str) -> bool {
    const DIM_KEYS: &[&str] = &[
        "width_mm",
        "depth_mm",
        "thickness_mm",
        "diameter_mm",
        "height_mm",
        "width",
        "depth",
        "thickness",
        "diameter",
    ];
    if DIM_KEYS
        .iter()
        .any(|k| el.get(*k).and_then(Value::as_f64).is_some_and(|v| v > 0.0))
    {
        return true;
    }
    if let Some(params) = el.get("parameters").and_then(Value::as_object) {
        if params.iter().any(|(k, v)| {
            let kl = k.to_lowercase();
            matches!(
                kl.as_str(),
                "width_mm" | "width" | "depth_mm" | "depth" | "diameter" | "b" | "h"
            ) && v.as_f64().is_some_and(|n| n > 0.0)
        }) {
            return true;
        }
    }
    // Check simple rectangular "WxH" pattern in type_name (e.g., "400x400", "300x600mm")
    let lower = type_name.to_lowercase();
    for sep in ['x', '×', '*'] {
        if let Some((a, b)) = lower.split_once(sep) {
            let a_num: String = a
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let b_num: String = b
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if a_num.parse::<f64>().is_ok_and(|v| v >= 20.0)
                && b_num.parse::<f64>().is_ok_and(|v| v >= 20.0)
            {
                // Avoid steel profiles like "W310x38.7" where the second number is kg/m
                if !lower.starts_with('w') && !lower.starts_with("ipe") && !lower.starts_with("heb")
                {
                    return true;
                }
            }
        }
    }
    false
}

fn collect_direct_material(el: &Value) -> Vec<String> {
    let mut out = BTreeSet::new();
    if let Some(m) = el
        .get("material")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert(m.to_string());
    }
    out.into_iter().collect()
}

fn collect_railing_materials(el: &Value, v03_ctx: &IrV03Context) -> Vec<String> {
    let mut out: BTreeSet<String> = collect_direct_material(el).into_iter().collect();
    if let Some(spec) = resolve_railing_spec(el, &v03_ctx.railings) {
        let names = (spec.rails.iter().map(|r| r.material.as_str()))
            .chain(spec.posts.iter().map(|p| p.material.as_str()))
            .chain(spec.panel.iter().map(|p| p.material.as_str()));
        out.extend(names.map(str::trim).filter(|m| !m.is_empty()).map(str::to_string));
    }
    out.into_iter().collect()
}

fn collect_system_element_materials(el: &Value, kind: &str, v03_ctx: &IrV03Context) -> Vec<String> {
    let mut out = BTreeSet::new();
    if let Some(m) = el
        .get("material")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert(m.to_string());
    }
    if let Some(tname) = el
        .get("type_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let key = (kind.to_lowercase(), tname.to_lowercase());
        if let Some(layers) = v03_ctx.system_type_layers.get(&key) {
            for layer in layers {
                if let Some(m) = layer
                    .get("material")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    out.insert(m.to_string());
                }
            }
        } else if let Some((_, Some(mat))) = v03_ctx.system_types.get(&key) {
            if !mat.trim().is_empty() {
                out.insert(mat.trim().to_string());
            }
        }
    }
    out.into_iter().collect()
}

fn collect_family_materials(
    el: &Value,
    fdef: &Value,
    v03_ctx: &IrV03Context,
    depth: usize,
) -> Vec<String> {
    if depth > 8 {
        return Vec::new();
    }
    let mut out = BTreeSet::new();

    // Build simple numeric parameter map for evaluating form `visible` conditions
    let mut vars: HashMap<String, f64> = HashMap::new();
    if let Some(params) = fdef.get("parameters").and_then(Value::as_array) {
        for p in params {
            if let (Some(n), Some(v)) = (
                p.get("name").and_then(Value::as_str),
                p.get("default").and_then(Value::as_f64),
            ) {
                vars.insert(n.to_lowercase(), v);
            }
        }
    }
    if let Some(inst_params) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in inst_params {
            if let Some(n) = v.as_f64() {
                vars.insert(k.to_lowercase(), n);
            }
        }
    }

    // Collect string material overrides from element & family parameters
    let mut mat_params: HashMap<String, String> = HashMap::new();
    if let Some(params) = fdef.get("parameters").and_then(Value::as_array) {
        for p in params {
            if let (Some(n), Some(s)) = (
                p.get("name").and_then(Value::as_str),
                p.get("default").and_then(Value::as_str),
            ) {
                if !s.trim().is_empty() {
                    mat_params.insert(n.to_lowercase(), s.trim().to_string());
                }
            }
        }
    }
    if let Some(inst_params) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in inst_params {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                mat_params.insert(k.to_lowercase(), s.to_string());
            }
        }
    }

    if let Some(forms) = fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
    {
        for form in forms {
            if form.get("is_void").and_then(Value::as_bool) == Some(true)
                || form
                    .get("role")
                    .and_then(Value::as_str)
                    .is_some_and(|r| r.eq_ignore_ascii_case("void"))
            {
                continue;
            }
            if !eval_visible_cond(form.get("visible"), &vars) {
                continue;
            }
            if let Some(mp) = form
                .get("material_param")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(resolved) = mat_params.get(&mp.to_lowercase()) {
                    out.insert(resolved.clone());
                    continue;
                }
            }
            if let Some(m) = form
                .get("material")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.insert(m.to_string());
            }
        }
    }

    if let Some(nested) = fdef.get("nested_instances").and_then(Value::as_array) {
        for child in nested {
            if !eval_visible_cond(child.get("visible"), &vars) {
                continue;
            }
            if let Some(child_ref) = child.get("family_ref").and_then(Value::as_str) {
                if let Some(child_def) = v03_ctx.family_defs.get(&child_ref.to_lowercase()).copied()
                {
                    for m in collect_family_materials(child, child_def, v03_ctx, depth + 1) {
                        out.insert(m);
                    }
                }
            }
        }
    }

    if out.is_empty() {
        if let Some(m) = el
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.insert(m.to_string());
        }
    }

    out.into_iter().collect()
}

pub(super) fn revit_has_body(rel: &RevitElementSnapshot) -> bool {
    if rel.has_geometry {
        return true;
    }
    rel.vertices.len() >= 9 && rel.indices.len() >= 3
}

pub(super) fn revit_project_bbox(rel: &RevitElementSnapshot, frame: &CoordFrame) -> Option<[f64; 6]> {
    if rel.vertices.len() < 9 {
        return None;
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut count = 0usize;
    for &[x, y, z] in rel.vertices.as_chunks::<3>().0 {
        let p = frame.revit_internal_to_project([x, y, z]);
        if !p.iter().all(|v| v.is_finite()) {
            continue;
        }
        count += 1;
        for k in 0..3 {
            mn[k] = mn[k].min(p[k]);
            mx[k] = mx[k].max(p[k]);
        }
    }
    if count == 0 {
        return None;
    }
    Some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

pub(super) fn resolve_revit_volume(rel: &RevitElementSnapshot) -> Option<f64> {
    if let Some(v) = rel.solid_volume_mm3 {
        if v.is_finite() && v > 1.0 {
            return Some(v);
        }
    }
    if let Some(v) = rel.computed_volume_mm3 {
        if v.is_finite() && v > 1.0 {
            return Some(v);
        }
    }
    // Fallback to closed mesh divergence volume from vertices/indices
    if rel.vertices.len() >= 9 && rel.indices.len() >= 3 {
        let verts: Vec<[f64; 3]> = rel.vertices.as_chunks::<3>().0.to_vec();
        let tris: Vec<[u32; 3]> = rel.indices.as_chunks::<3>().0.to_vec();
        let raw = (verts, tris);
        if mesh_is_closed(&raw) {
            let vol = mesh_signed_volume(&raw).abs();
            if vol > 1.0 {
                return Some(vol);
            }
        }
    }
    None
}

pub(super) fn mesh_bbox(mesh: &RawMesh) -> Option<[f64; 6]> {
    if mesh.0.is_empty() {
        return None;
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for &p in &mesh.0 {
        if !p.iter().all(|v| v.is_finite()) {
            continue;
        }
        any = true;
        for k in 0..3 {
            mn[k] = mn[k].min(p[k]);
            mx[k] = mx[k].max(p[k]);
        }
    }
    any.then_some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

pub(super) fn parts_bbox(parts: &[RawMesh]) -> Option<[f64; 6]> {
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for m in parts {
        if let Some(bb) = mesh_bbox(m) {
            any = true;
            for k in 0..3 {
                mn[k] = mn[k].min(bb[k]);
                mx[k] = mx[k].max(bb[k + 3]);
            }
        }
    }
    any.then_some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

pub(super) fn bboxes_overlap(a: [f64; 6], b: [f64; 6]) -> bool {
    a[0] < b[3] - 1e-3
        && b[0] < a[3] - 1e-3
        && a[1] < b[4] - 1e-3
        && b[1] < a[4] - 1e-3
        && a[2] < b[5] - 1e-3
        && b[2] < a[5] - 1e-3
}

/// Computes `(sum_volume_mm3, union_volume_mm3)` from closed mesh parts.
/// When parts have overlapping AABBs (e.g. crossing mullions or overlapping family bodies
/// that Revit joined via `GeomCombination`/`JoinGeometry`), also computes the exact disjoint union
/// volume via sequential `bimmux_geom::subtract_mesh`.
pub(super) fn compute_expected_volumes(
    parts: &[RawMesh],
    override_volume_mm3: Option<f64>,
) -> (Option<f64>, Option<f64>) {
    if let Some(v) = override_volume_mm3 {
        if v.is_finite() && v > 1.0 {
            return (Some(v), Some(v));
        }
    }
    if parts.is_empty() {
        return (None, None);
    }

    let mut sum_vol = 0.0;
    let mut part_bboxes: Vec<Option<[f64; 6]>> = Vec::with_capacity(parts.len());
    for m in parts {
        if !mesh_is_closed(m) {
            return (None, None);
        }
        let v = mesh_signed_volume(m).abs();
        sum_vol += v;
        part_bboxes.push(mesh_bbox(m));
    }
    if sum_vol <= 1.0 {
        return (None, None);
    }

    // Fast path: check if any two parts overlap
    let mut any_overlap = false;
    'outer: for i in 0..parts.len() {
        let Some(bi) = part_bboxes[i] else { continue };
        for bj in part_bboxes.iter().take(i).flatten() {
            if bboxes_overlap(bi, *bj) {
                any_overlap = true;
                break 'outer;
            }
        }
    }
    if !any_overlap || parts.len() > 64 {
        return (Some(sum_vol), Some(sum_vol));
    }

    // Exact inclusion-exclusion union volume: Vol(A0) + Vol(A1 \ A0) + ...
    let mut union_vol = 0.0;
    for i in 0..parts.len() {
        let Some(bi) = part_bboxes[i] else { continue };
        let mut current = parts[i].clone();
        let mut alive = true;
        for j in 0..i {
            let Some(bj) = part_bboxes[j] else { continue };
            if !bboxes_overlap(bi, bj) {
                continue;
            }
            match subtract_mesh(&current, &parts[j]) {
                Some(rem) if !rem.0.is_empty() && !rem.1.is_empty() => {
                    current = rem;
                }
                _ => {
                    alive = false;
                    break;
                }
            }
        }
        if alive && mesh_is_closed(&current) {
            union_vol += mesh_signed_volume(&current).abs();
        }
    }

    if union_vol > 1.0 && union_vol <= sum_vol * 1.001 {
        (Some(sum_vol), Some(union_vol))
    } else {
        (Some(sum_vol), Some(sum_vol))
    }
}
