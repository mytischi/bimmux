//! Post-compilation scene enrichment for Cockpit:
//! - Multi-material `direct_shape` (`mesh_parts`) material-to-color resolution and Inspector metadata.
//! - Curtain wall sub-element metadata (`curtain_subparts` and per-type breakdown) matching
//!   `bimmux_geom::curtain::curtain_parts` chunk ordering 1-to-1 for per-mullion/panel picking.
//! - Lossy / simplified element detection from `el.lossy`, `el.extensions.lossy`,
//!   `family_definitions[].lossy`, and IR diagnostics (`BIMCRAFT_LOSSY_SUMMARY`,
//!   `BIMCRAFT_CURTAIN_SIMPLIFIED`, `BIMCRAFT_FORM_CURVE_TESSELLATED`, etc.).

use bimmux_geom::bpv1::{prefix_sync_key, transform_point_mm};
use bimmux_geom::curtain::read_cell;
use bimmux_geom::prebuilt::PrebuiltMeshMap;
use bimmux_geom::primitives::parse_curve_endpoints;
use bimmux_geom::scene::SceneOptions;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

const CURTAIN_SIDES: [&str; 6] = ["left", "right", "bottom", "top", "vertical", "horizontal"];

fn r1(v: f64) -> f64 {
    let rv = (v * 10.0).round() / 10.0;
    if rv == 0.0 {
        0.0
    } else {
        rv
    }
}

fn r4(v: f64) -> f64 {
    let rv = (v * 10_000.0).round() / 10_000.0;
    if rv == 0.0 {
        0.0
    } else {
        rv
    }
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn number(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn parse_rgb_array(v: Option<&Value>) -> Option<[u8; 3]> {
    let arr = v.and_then(Value::as_array)?;
    if arr.len() < 3 {
        return None;
    }
    Some([
        arr[0].as_u64().unwrap_or(180).min(255) as u8,
        arr[1].as_u64().unwrap_or(180).min(255) as u8,
        arr[2].as_u64().unwrap_or(180).min(255) as u8,
    ])
}

/// Deterministic pleasant architectural swatch for unnamed/uncolored materials so distinct
/// materials on a multi-material `direct_shape` remain visually distinguishable.
fn fallback_material_color(material_name: &str, part_index: usize) -> ([u8; 3], f32) {
    let low = material_name.trim().to_lowercase();
    if low.contains("glass") || low.contains("glaz") || low.contains("стекл") {
        return ([132, 206, 238], 0.42);
    }
    if low.contains("metal")
        || low.contains("steel")
        || low.contains("alum")
        || low.contains("chrome")
        || low.contains("iron")
        || low.contains("метал")
        || low.contains("стал")
        || low.contains("алюм")
    {
        return ([148, 160, 176], 1.0);
    }
    if low.contains("wood")
        || low.contains("oak")
        || low.contains("timber")
        || low.contains("walnut")
        || low.contains("дерев")
    {
        return ([178, 136, 94], 1.0);
    }
    if low.contains("brick") || low.contains("terracotta") || low.contains("кирпич") {
        return ([176, 102, 82], 1.0);
    }
    if low.contains("concrete") || low.contains("stone") || low.contains("бетон") {
        return ([166, 170, 176], 1.0);
    }
    if low.contains("copper") || low.contains("brass") || low.contains("bronze") {
        return ([186, 134, 84], 1.0);
    }
    const PALETTE: [[u8; 3]; 8] = [
        [156, 172, 190],
        [188, 162, 128],
        [136, 176, 160],
        [176, 148, 168],
        [192, 146, 122],
        [138, 164, 196],
        [168, 178, 138],
        [176, 166, 152],
    ];
    let mut hash: usize = part_index.wrapping_mul(31);
    for b in low.bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(b as usize);
    }
    (PALETTE[hash % PALETTE.len()], 1.0)
}

fn build_material_lookup(ir_doc: &Value) -> HashMap<String, ([u8; 3], f32)> {
    let mut materials = HashMap::new();
    let Some(arr) = ir_doc.get("materials").and_then(Value::as_array) else {
        return materials;
    };
    for m in arr {
        let Some(name) = text(m, "name") else {
            continue;
        };
        let rgb = parse_rgb_array(m.get("color_rgb")).unwrap_or([186, 192, 200]);
        let opacity = if let Some(op) = number(m, "opacity") {
            (op as f32).clamp(0.08, 1.0)
        } else {
            let transp = number(m, "transparency").unwrap_or(0.0);
            let mut op = if transp > 1.0 {
                (1.0 - transp / 100.0) as f32
            } else if transp > 0.0 {
                (1.0 - transp) as f32
            } else {
                1.0
            };
            let low = name.to_lowercase();
            if low.contains("glass") || low.contains("glaz") || low.contains("стекл") {
                op = op.min(0.42);
            }
            op.clamp(0.18, 1.0)
        };
        materials.insert(name.to_lowercase(), (rgb, opacity));
    }
    materials
}

fn resolve_part_color(
    part: &Value,
    idx: usize,
    materials: &HashMap<String, ([u8; 3], f32)>,
) -> ([u8; 3], f32) {
    let explicit_rgb = parse_rgb_array(part.get("color_rgb"));
    let explicit_op = number(part, "opacity").map(|v| (v as f32).clamp(0.05, 1.0));
    let mat_name = text(part, "material").or_else(|| text(part, "material_name"));

    if let (Some(rgb), Some(op)) = (explicit_rgb, explicit_op) {
        return (rgb, op);
    }
    if let Some(ref mn) = mat_name {
        if let Some(&(m_rgb, m_op)) = materials.get(&mn.to_lowercase()) {
            return (explicit_rgb.unwrap_or(m_rgb), explicit_op.unwrap_or(m_op));
        }
        let (f_rgb, f_op) = fallback_material_color(mn, idx);
        return (explicit_rgb.unwrap_or(f_rgb), explicit_op.unwrap_or(f_op));
    }
    if let Some(rgb) = explicit_rgb {
        return (rgb, explicit_op.unwrap_or(1.0));
    }
    let name_hint = text(part, "name").unwrap_or_default();
    let (f_rgb, f_op) = fallback_material_color(&name_hint, idx);
    (f_rgb, explicit_op.unwrap_or(f_op))
}

/// Resolve per-part material names on `direct_shape`/`component_family` `mesh_parts` into
/// concrete `color_rgb` and `opacity` fields before passing IR to `bimmux_geom` BPV1/scene
/// compilation. Returns `Cow::Borrowed` when no element needs resolution.
pub fn prepare_ir_for_geometry(ir_doc: &Value) -> Cow<'_, Value> {
    let Some(els) = ir_doc.get("elements").and_then(Value::as_array) else {
        return Cow::Borrowed(ir_doc);
    };
    let needs_patch = els.iter().any(|el| {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "direct_shape" | "component_family") {
            return false;
        }
        el.get("mesh_parts")
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                parts
                    .iter()
                    .any(|p| p.get("color_rgb").is_none() || p.get("opacity").is_none())
            })
    });
    if !needs_patch {
        return Cow::Borrowed(ir_doc);
    }

    let materials = build_material_lookup(ir_doc);
    let mut cloned = ir_doc.clone();
    if let Some(arr) = cloned.get_mut("elements").and_then(Value::as_array_mut) {
        for el in arr {
            let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
            if !matches!(kind, "direct_shape" | "component_family") {
                continue;
            }
            let Some(parts) = el.get_mut("mesh_parts").and_then(Value::as_array_mut) else {
                continue;
            };
            for (idx, part) in parts.iter_mut().enumerate() {
                let (rgb, op) = resolve_part_color(part, idx, &materials);
                if let Some(obj) = part.as_object_mut() {
                    if !obj.contains_key("color_rgb") {
                        obj.insert("color_rgb".into(), json!(rgb));
                    }
                    if !obj.contains_key("opacity") {
                        obj.insert("opacity".into(), json!(r4(op as f64)));
                    }
                }
            }
        }
    }
    Cow::Owned(cloned)
}

// ---------------------------------------------------------------------------
// Curtain wall sub-element metadata (matches bimmux_geom::curtain::curtain_parts 1-to-1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct EnrichCurtainBar {
    type_name: String,
    width_mm: f64,
    depth_mm: f64,
    offset_mm: f64,
    material: Option<String>,
}

#[derive(Debug, Clone)]
struct EnrichCurtainPanel {
    type_name: String,
    thickness_mm: f64,
    offset_mm: f64,
    material: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct EnrichCurtainType {
    bars: HashMap<String, EnrichCurtainBar>,
    panel: Option<EnrichCurtainPanel>,
}

#[derive(Debug, Clone, Default)]
struct EnrichCurtainCatalog {
    types: HashMap<String, EnrichCurtainType>,
    bars_by_name: HashMap<String, EnrichCurtainBar>,
    panels_by_name: HashMap<String, EnrichCurtainPanel>,
    filled: HashMap<String, HashSet<(usize, usize)>>,
}

impl EnrichCurtainCatalog {
    fn from_doc(doc: &Value) -> Self {
        let mut out = Self::default();
        let empty = Vec::new();
        let types = doc
            .get("system_types")
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        for t in types {
            let Some(raw_name) = text(t, "name") else {
                continue;
            };
            let key = raw_name.to_lowercase();
            match t.get("kind").and_then(Value::as_str) {
                Some("mullion") => {
                    out.bars_by_name.insert(
                        key,
                        EnrichCurtainBar {
                            type_name: raw_name,
                            width_mm: number(t, "width_mm").unwrap_or(50.0),
                            depth_mm: number(t, "depth_mm").unwrap_or(100.0),
                            offset_mm: number(t, "offset_mm").unwrap_or(0.0),
                            material: text(t, "material"),
                        },
                    );
                }
                Some("curtain_panel") => {
                    out.panels_by_name.insert(
                        key,
                        EnrichCurtainPanel {
                            type_name: raw_name,
                            thickness_mm: number(t, "thickness_mm").unwrap_or(25.0),
                            offset_mm: number(t, "offset_mm").unwrap_or(0.0),
                            material: text(t, "material"),
                        },
                    );
                }
                _ => {}
            }
        }
        for t in types {
            let (Some(name), Some(spec)) = (text(t, "name"), t.get("curtain")) else {
                continue;
            };
            let mut ct = EnrichCurtainType {
                panel: text(spec, "panel")
                    .and_then(|p| out.panels_by_name.get(&p.to_lowercase()).cloned()),
                ..Default::default()
            };
            for side in CURTAIN_SIDES {
                if let Some(bar) = spec
                    .get("mullions")
                    .and_then(|m| text(m, side))
                    .and_then(|b| out.bars_by_name.get(&b.to_lowercase()))
                {
                    ct.bars.insert(side.to_string(), bar.clone());
                }
            }
            out.types.insert(name.to_lowercase(), ct);
        }
        for el in doc
            .get("elements")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
        {
            if let (Some(host), Some(cell)) = (
                text(el, "host_sync_key"),
                el.get("cell").and_then(read_cell),
            ) {
                out.filled
                    .entry(host.to_lowercase())
                    .or_default()
                    .insert(cell);
            }
        }
        out
    }
}

fn build_level_z_mm(ir_doc: &Value, scale: f64) -> HashMap<String, f64> {
    let mut map = HashMap::new();
    let Some(els) = ir_doc.get("elements").and_then(Value::as_array) else {
        return map;
    };
    for el in els {
        if el
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k.eq_ignore_ascii_case("level"))
        {
            let elev_mm = number(el, "elevation").unwrap_or(0.0) * scale;
            if let Some(name) = text(el, "name") {
                map.insert(name.to_lowercase(), elev_mm);
            }
            if let Some(sk) = text(el, "sync_key") {
                map.insert(sk.to_lowercase(), elev_mm);
            }
        }
    }
    map
}

fn wall_straight_frame_mm(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Option<([f64; 3], [f64; 2])> {
    if el
        .get("profile")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return None;
    }
    let curve = el.get("curve")?;
    if curve
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("arc"))
    {
        return None;
    }
    let (mut p0, mut p1) = parse_curve_endpoints(curve, scale)?;
    let level = text(el, "level").unwrap_or_default();
    let lvl_z = level_z.get(&level.to_lowercase()).copied().unwrap_or(0.0);
    let has_level = !level.is_empty() && level_z.contains_key(&level.to_lowercase());
    let base_off = number(el, "base_offset").unwrap_or(0.0) * scale;
    if has_level {
        let target_z = lvl_z + base_off;
        if (p0[2].abs() < 1e-3 && p1[2].abs() < 1e-3)
            || ((p0[2] - target_z).abs() < 1.0 && (p1[2] - target_z).abs() < 1.0)
            || base_off.abs() > 1e-3
        {
            p0[2] = target_z;
            p1[2] = target_z;
        }
    } else {
        p0[2] += base_off;
        p1[2] += base_off;
    }
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let len = dx.hypot(dy);
    if len < 5.0 {
        return None;
    }
    Some((p0, [dx / len, dy / len]))
}

fn curtain_box_world_bbox_m(
    min_local: [f64; 3],
    max_local: [f64; 3],
    p0: [f64; 3],
    dir: [f64; 2],
    offset_mm: [f64; 3],
    rotation_deg: f64,
) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    for a in [min_local[0], max_local[0]] {
        for n in [min_local[1], max_local[1]] {
            for up in [min_local[2], max_local[2]] {
                let raw_mm = [
                    p0[0] + dir[0] * a - dir[1] * n,
                    p0[1] + dir[1] * a + dir[0] * n,
                    p0[2] + up,
                ];
                let world_mm = transform_point_mm(raw_mm, offset_mm, rotation_deg);
                for k in 0..3 {
                    let vm = world_mm[k] * 0.001;
                    mn[k] = mn[k].min(vm);
                    mx[k] = mx[k].max(vm);
                }
            }
        }
    }
    let bmin = [r4(mn[0]), r4(mn[1]), r4(mn[2])];
    let bmax = [r4(mx[0]), r4(mx[1]), r4(mx[2])];
    let center = [
        r4((mn[0] + mx[0]) * 0.5),
        r4((mn[1] + mx[1]) * 0.5),
        r4((mn[2] + mx[2]) * 0.5),
    ];
    (bmin, bmax, center)
}

struct CurtainBuildContext<'a> {
    catalog: &'a EnrichCurtainCatalog,
    materials: &'a HashMap<String, ([u8; 3], f32)>,
    scale: f64,
    level_z: &'a HashMap<String, f64>,
    opts: &'a SceneOptions,
}

struct ResolvedBar<'a> {
    bar: &'a EnrichCurtainBar,
    side: &'static str,
    type_name: String,
    material: Option<String>,
    lo: f64,
    hi: f64,
}

struct OwnPanelEntry<'a> {
    resolved: Option<&'a EnrichCurtainPanel>,
    raw_type: Option<String>,
}

fn build_curtain_subparts(
    ir_el: &Value,
    final_sync_key: &str,
    wall_color_rgb: [u8; 3],
    wall_opacity: f32,
    ctx: &CurtainBuildContext<'_>,
) -> Option<(Vec<Value>, Value)> {
    let spec = ir_el.get("curtain")?;
    let type_name = text(ir_el, "type_name")?;
    let ct = ctx.catalog.types.get(&type_name.to_lowercase())?;
    let (p0, dir) = wall_straight_frame_mm(ir_el, ctx.scale, ctx.level_z)?;

    let lines = |key: &str| -> Option<Vec<f64>> {
        let mut at = vec![0.0];
        for s in spec.get(key)?.as_array()? {
            at.push(at[at.len() - 1] + s.as_f64()? * ctx.scale);
        }
        (at.len() > 1).then_some(at)
    };
    let (u, z) = (lines("columns")?, lines("rows")?);
    let (cols, rows) = (u.len() - 1, z.len() - 1);
    let raw_key = text(ir_el, "sync_key").unwrap_or_default().to_lowercase();
    let empty_filled = HashSet::new();
    let filled = ctx.catalog.filled.get(&raw_key).unwrap_or(&empty_filled);

    let mut removed: HashSet<(bool, usize, usize)> = HashSet::new();
    for r in spec
        .get("remove_mullions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let (Some((c, w)), Some(side)) = (read_cell(r), r.get("side").and_then(Value::as_str)) {
            match side {
                "left" => {
                    removed.insert((true, c, w));
                }
                "right" => {
                    removed.insert((true, c + 1, w));
                }
                "bottom" => {
                    removed.insert((false, w, c));
                }
                "top" => {
                    removed.insert((false, w + 1, c));
                }
                _ => {}
            }
        }
    }

    // Optional per-segment mullion type overrides (supports future ARC-239/242 IR extensions).
    // Key: (is_vertical, line, segment) -> overridden mullion type name.
    let mut mullion_overrides: HashMap<(bool, usize, usize), String> = HashMap::new();
    if let Some(ov_arr) = spec.get("mullions").and_then(Value::as_array) {
        for ov in ov_arr {
            let Some(ov_type) = text(ov, "type").or_else(|| text(ov, "type_name")) else {
                continue;
            };
            if let (Some((c, r)), Some(side)) = (read_cell(ov), text(ov, "side")) {
                match side.as_str() {
                    "left" => {
                        mullion_overrides.insert((true, c, r), ov_type);
                    }
                    "right" => {
                        mullion_overrides.insert((true, c + 1, r), ov_type);
                    }
                    "bottom" => {
                        mullion_overrides.insert((false, r, c), ov_type);
                    }
                    "top" => {
                        mullion_overrides.insert((false, r + 1, c), ov_type);
                    }
                    _ => {}
                }
            } else if let (Some(line), Some(seg)) = (
                ov.get("line")
                    .or_else(|| ov.get("grid_line"))
                    .and_then(Value::as_u64)
                    .map(|n| n as usize),
                ov.get("segment")
                    .or_else(|| ov.get("index"))
                    .and_then(Value::as_u64)
                    .map(|n| n as usize),
            ) {
                let is_vert = ov
                    .get("is_vertical")
                    .and_then(Value::as_bool)
                    .or_else(|| {
                        text(ov, "direction")
                            .or_else(|| text(ov, "orientation"))
                            .map(|d| d.eq_ignore_ascii_case("vertical") || d.eq_ignore_ascii_case("v"))
                    })
                    .unwrap_or(true);
                mullion_overrides.insert((is_vert, line, seg), ov_type);
            }
        }
    }

    let side_of = |vertical: bool, line: usize| -> &'static str {
        match (vertical, line) {
            (true, 0) => "left",
            (true, l) if l == cols => "right",
            (true, _) => "vertical",
            (false, 0) => "bottom",
            (false, l) if l == rows => "top",
            (false, _) => "horizontal",
        }
    };

    // Keep box geometry aligned with `bimmux_geom::curtain::curtain_parts` so `part_index` matches
    // BPV1 mesh chunk indices 1-to-1, while honoring per-segment mullion type name metadata.
    let bar_for = |vertical: bool, line: usize, at: usize| -> Option<ResolvedBar<'_>> {
        if removed.contains(&(vertical, line, at)) {
            return None;
        }
        let side = side_of(vertical, line);
        let base_bar = ct.bars.get(side)?;
        let axis = if vertical { &u } else { &z };
        let p = axis[line];
        let (lo, hi) = if line == 0 {
            (p, p + base_bar.width_mm)
        } else if line == axis.len() - 1 {
            (p - base_bar.width_mm, p)
        } else {
            (p - base_bar.width_mm / 2.0, p + base_bar.width_mm / 2.0)
        };
        let (resolved_name, resolved_mat) =
            if let Some(ov_name) = mullion_overrides.get(&(vertical, line, at)) {
                if let Some(ov_bar) = ctx.catalog.bars_by_name.get(&ov_name.to_lowercase()) {
                    (
                        ov_bar.type_name.clone(),
                        ov_bar.material.clone().or_else(|| base_bar.material.clone()),
                    )
                } else {
                    (ov_name.clone(), base_bar.material.clone())
                }
            } else {
                (base_bar.type_name.clone(), base_bar.material.clone())
            };
        Some(ResolvedBar {
            bar: base_bar,
            side,
            type_name: resolved_name,
            material: resolved_mat,
            lo,
            hi,
        })
    };

    let lookup_mat_rgb = |mat_opt: Option<&str>, is_panel: bool| -> ([u8; 3], f32) {
        if let Some(m) = mat_opt {
            if let Some(&(rgb, op)) = ctx.materials.get(&m.to_lowercase()) {
                return (rgb, op);
            }
        }
        if is_panel {
            (wall_color_rgb, wall_opacity)
        } else {
            (wall_color_rgb, 1.0)
        }
    };

    let mut subparts: Vec<Value> = Vec::new();
    let mut mullion_groups: BTreeMap<String, (String, [u8; 3], Vec<String>)> = BTreeMap::new();
    let mut panel_groups: BTreeMap<String, (String, [u8; 3], Vec<String>)> = BTreeMap::new();

    // 1. Vertical mullions (exact same order as bimmux_geom::curtain::curtain_parts)
    for line in 0..=cols {
        for r in 0..rows {
            if let Some(rb) = bar_for(true, line, r) {
                let (u0, u1, z0, z1) = (rb.lo, rb.hi, z[r], z[r + 1]);
                if u1 - u0 > 0.1 && z1 - z0 > 0.1 {
                    let part_index = subparts.len();
                    let subpart_id = format!("{}::mullion:v:{}:{}", final_sync_key, line, r);
                    let min_l = [u0, rb.bar.offset_mm - rb.bar.depth_mm / 2.0, z0];
                    let max_l = [u1, rb.bar.offset_mm + rb.bar.depth_mm / 2.0, z1];
                    let (bmin, bmax, center) = curtain_box_world_bbox_m(
                        min_l,
                        max_l,
                        p0,
                        dir,
                        ctx.opts.offset_mm,
                        ctx.opts.rotation_deg,
                    );
                    let (rgb, op) = lookup_mat_rgb(rb.material.as_deref(), false);
                    let mat_str = rb.material.unwrap_or_default();
                    let col_idx = line.min(cols.saturating_sub(1));
                    mullion_groups
                        .entry(rb.type_name.clone())
                        .or_insert_with(|| (mat_str.clone(), rgb, Vec::new()))
                        .2
                        .push(subpart_id.clone());
                    subparts.push(json!({
                        "subpart_id": subpart_id,
                        "part_index": part_index,
                        "parent_sync_key": final_sync_key,
                        "kind": "mullion",
                        "orientation": "vertical",
                        "side": rb.side,
                        "grid_line": line,
                        "segment": r,
                        "cell": { "column": col_idx, "row": r },
                        "type_name": rb.type_name,
                        "material": mat_str,
                        "color_rgb": rgb,
                        "opacity": r4(op as f64),
                        "dimensions_mm": {
                            "width_mm": r1(u1 - u0),
                            "depth_mm": r1(rb.bar.depth_mm),
                            "height_mm": r1(z1 - z0),
                            "length_mm": r1(z1 - z0),
                        },
                        "bbox_m": { "min": bmin, "max": bmax },
                        "center_m": center,
                    }));
                }
            }
        }
    }

    let clear_u = |c: usize, r: usize| {
        (
            bar_for(true, c, r).map_or(u[c], |rb| rb.hi),
            bar_for(true, c + 1, r).map_or(u[c + 1], |rb| rb.lo),
        )
    };

    // 2. Horizontal mullions (exact same order as bimmux_geom::curtain::curtain_parts)
    for line in 0..=rows {
        for c in 0..cols {
            if let Some(rb) = bar_for(false, line, c) {
                let below = clear_u(c, line.saturating_sub(1));
                let above = clear_u(c, line.min(rows - 1));
                let (u0, u1, z0, z1) = (below.0.max(above.0), below.1.min(above.1), rb.lo, rb.hi);
                if u1 - u0 > 0.1 && z1 - z0 > 0.1 {
                    let part_index = subparts.len();
                    let subpart_id = format!("{}::mullion:h:{}:{}", final_sync_key, line, c);
                    let min_l = [u0, rb.bar.offset_mm - rb.bar.depth_mm / 2.0, z0];
                    let max_l = [u1, rb.bar.offset_mm + rb.bar.depth_mm / 2.0, z1];
                    let (bmin, bmax, center) = curtain_box_world_bbox_m(
                        min_l,
                        max_l,
                        p0,
                        dir,
                        ctx.opts.offset_mm,
                        ctx.opts.rotation_deg,
                    );
                    let (rgb, op) = lookup_mat_rgb(rb.material.as_deref(), false);
                    let mat_str = rb.material.unwrap_or_default();
                    let row_idx = line.min(rows.saturating_sub(1));
                    mullion_groups
                        .entry(rb.type_name.clone())
                        .or_insert_with(|| (mat_str.clone(), rgb, Vec::new()))
                        .2
                        .push(subpart_id.clone());
                    subparts.push(json!({
                        "subpart_id": subpart_id,
                        "part_index": part_index,
                        "parent_sync_key": final_sync_key,
                        "kind": "mullion",
                        "orientation": "horizontal",
                        "side": rb.side,
                        "grid_line": line,
                        "segment": c,
                        "cell": { "column": c, "row": row_idx },
                        "type_name": rb.type_name,
                        "material": mat_str,
                        "color_rgb": rgb,
                        "opacity": r4(op as f64),
                        "dimensions_mm": {
                            "width_mm": r1(z1 - z0),
                            "depth_mm": r1(rb.bar.depth_mm),
                            "height_mm": r1(z1 - z0),
                            "length_mm": r1(u1 - u0),
                        },
                        "bbox_m": { "min": bmin, "max": bmax },
                        "center_m": center,
                    }));
                }
            }
        }
    }

    // 3. Curtain panels (exact same order as bimmux_geom::curtain::curtain_parts)
    let own_panels: HashMap<(usize, usize), OwnPanelEntry<'_>> = spec
        .get("panels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let cell = read_cell(p)?;
            let raw_t = text(p, "type");
            let resolved = raw_t
                .as_ref()
                .and_then(|t| ctx.catalog.panels_by_name.get(&t.to_lowercase()));
            Some((
                cell,
                OwnPanelEntry {
                    resolved,
                    raw_type: raw_t,
                },
            ))
        })
        .collect();

    for c in 0..cols {
        for r in 0..rows {
            if filled.contains(&(c, r)) {
                continue;
            }
            let own_entry = own_panels.get(&(c, r));
            let Some(p) = own_entry
                .and_then(|e| e.resolved)
                .or(ct.panel.as_ref())
            else {
                continue;
            };
            let tname = own_entry
                .and_then(|e| {
                    e.resolved
                        .map(|rp| rp.type_name.clone())
                        .or_else(|| e.raw_type.clone())
                })
                .unwrap_or_else(|| p.type_name.clone());
            let (u0, u1) = clear_u(c, r);
            let z0 = bar_for(false, r, c).map_or(z[r], |rb| rb.hi);
            let z1 = bar_for(false, r + 1, c).map_or(z[r + 1], |rb| rb.lo);
            if u1 - u0 > 0.1 && z1 - z0 > 0.1 {
                let part_index = subparts.len();
                let subpart_id = format!("{}::panel:{}:{}", final_sync_key, c, r);
                let min_l = [u0, p.offset_mm - p.thickness_mm / 2.0, z0];
                let max_l = [u1, p.offset_mm + p.thickness_mm / 2.0, z1];
                let (bmin, bmax, center) = curtain_box_world_bbox_m(
                    min_l,
                    max_l,
                    p0,
                    dir,
                    ctx.opts.offset_mm,
                    ctx.opts.rotation_deg,
                );
                let (rgb, op) = lookup_mat_rgb(p.material.as_deref(), true);
                let mat_str = p.material.clone().unwrap_or_default();
                panel_groups
                    .entry(tname.clone())
                    .or_insert_with(|| (mat_str.clone(), rgb, Vec::new()))
                    .2
                    .push(subpart_id.clone());
                subparts.push(json!({
                    "subpart_id": subpart_id,
                    "part_index": part_index,
                    "parent_sync_key": final_sync_key,
                    "kind": "panel",
                    "cell": { "column": c, "row": r },
                    "type_name": tname,
                    "material": mat_str,
                    "color_rgb": rgb,
                    "opacity": r4(op as f64),
                    "dimensions_mm": {
                        "width_mm": r1(u1 - u0),
                        "height_mm": r1(z1 - z0),
                        "depth_mm": r1(p.thickness_mm),
                        "thickness_mm": r1(p.thickness_mm),
                    },
                    "bbox_m": { "min": bmin, "max": bmax },
                    "center_m": center,
                }));
            }
        }
    }

    if subparts.is_empty() {
        return None;
    }

    let mullions_by_type: Vec<Value> = mullion_groups
        .into_iter()
        .map(|(tname, (mat, rgb, ids))| {
            json!({
                "type_name": tname,
                "material": mat,
                "color_rgb": rgb,
                "count": ids.len(),
                "subpart_ids": ids,
            })
        })
        .collect();
    let panels_by_type: Vec<Value> = panel_groups
        .into_iter()
        .map(|(tname, (mat, rgb, ids))| {
            json!({
                "type_name": tname,
                "material": mat,
                "color_rgb": rgb,
                "count": ids.len(),
                "subpart_ids": ids,
            })
        })
        .collect();
    let mullions_total: usize = mullions_by_type
        .iter()
        .filter_map(|v| v.get("count").and_then(Value::as_u64))
        .map(|n| n as usize)
        .sum();
    let panels_total: usize = panels_by_type
        .iter()
        .filter_map(|v| v.get("count").and_then(Value::as_u64))
        .map(|n| n as usize)
        .sum();

    let breakdown = json!({
        "columns": cols,
        "rows": rows,
        "mullions_total": mullions_total,
        "panels_total": panels_total,
        "mullions_by_type": mullions_by_type,
        "panels_by_type": panels_by_type,
    });
    Some((subparts, breakdown))
}

// ---------------------------------------------------------------------------
// DirectShape multi-material mesh_parts metadata
// ---------------------------------------------------------------------------

fn build_mesh_parts_meta(
    ir_el: &Value,
    raw_sync_key: &str,
    materials: &HashMap<String, ([u8; 3], f32)>,
    prebuilt: Option<&PrebuiltMeshMap>,
) -> Option<Vec<Value>> {
    if let Some(parts) = ir_el.get("mesh_parts").and_then(Value::as_array) {
        if !parts.is_empty() {
            let mut out = Vec::with_capacity(parts.len());
            for (idx, part) in parts.iter().enumerate() {
                let (rgb, op) = resolve_part_color(part, idx, materials);
                let name = text(part, "name").unwrap_or_else(|| format!("Part {}", idx + 1));
                let material = text(part, "material")
                    .or_else(|| text(part, "material_name"))
                    .unwrap_or_default();
                let v_count = part
                    .get("vertices")
                    .and_then(Value::as_array)
                    .map(|a| {
                        if a.first().is_some_and(Value::is_array) {
                            a.len()
                        } else {
                            a.len() / 3
                        }
                    })
                    .unwrap_or(0);
                let t_count = part
                    .get("faces")
                    .or_else(|| part.get("indices"))
                    .and_then(Value::as_array)
                    .map(|a| {
                        if a.first().is_some_and(Value::is_array) {
                            a.len()
                        } else {
                            a.len() / 3
                        }
                    })
                    .unwrap_or(0);
                out.push(json!({
                    "index": idx,
                    "name": name,
                    "material": material,
                    "color_rgb": rgb,
                    "opacity": r4(op as f64),
                    "vertices_count": v_count,
                    "triangles_count": t_count,
                }));
            }
            return Some(out);
        }
    }

    if let Some(pg) = prebuilt.and_then(|map| map.get(raw_sync_key)) {
        if pg.parts.len() > 1 {
            let mut out = Vec::with_capacity(pg.parts.len());
            for (idx, p) in pg.parts.iter().enumerate() {
                let rgba = p.color_rgba.unwrap_or([0.72, 0.75, 0.80, 1.0]);
                let rgb = [
                    (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                ];
                out.push(json!({
                    "index": idx,
                    "name": format!("Part {}", idx + 1),
                    "material": "",
                    "color_rgb": rgb,
                    "opacity": r4(rgba[3] as f64),
                    "vertices_count": p.mesh.0.len(),
                    "triangles_count": p.mesh.1.len(),
                }));
            }
            return Some(out);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Lossy / Simplified element detection & summary (ARC-244 Cockpit UI)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LossyRecord {
    code: String,
    reason: String,
    detail: String,
}

fn is_lossy_diagnostic_code(code: &str) -> bool {
    let up = code.trim().to_uppercase();
    matches!(
        up.as_str(),
        "BIMCRAFT_LOSSY_SUMMARY"
            | "BIMCRAFT_CURTAIN_SIMPLIFIED"
            | "BIMCRAFT_FORM_CURVE_TESSELLATED"
            | "BIMCRAFT_CURTAIN_EDITS_DROPPED"
            | "BIMCRAFT_CURTAIN_MIXED_MULLIONS"
            | "BIMCRAFT_CURTAIN_MULLION_SHIFT"
    ) || up.contains("LOSSY")
        || up.contains("SIMPLIFIED")
        || up.contains("TESSELLATED")
        || up.contains("APPROXIMAT")
}

fn humanize_lossy_code(code: &str) -> String {
    match code.trim().to_uppercase().as_str() {
        "BIMCRAFT_CURTAIN_SIMPLIFIED" => "Curtain wall simplified".to_string(),
        "BIMCRAFT_FORM_CURVE_TESSELLATED" => "Curved form tessellated".to_string(),
        "BIMCRAFT_CURTAIN_EDITS_DROPPED" => "Curtain edits dropped".to_string(),
        "BIMCRAFT_CURTAIN_MIXED_MULLIONS" => "Mixed curtain mullions simplified".to_string(),
        "BIMCRAFT_CURTAIN_MULLION_SHIFT" => "Curtain mullion shift simplified".to_string(),
        "BIMCRAFT_LOSSY_SUMMARY" => "Simplified geometry".to_string(),
        "" => "Simplified element".to_string(),
        other => other
            .to_lowercase()
            .replace('_', " ")
            .split_whitespace()
            .enumerate()
            .map(|(i, w)| {
                if i == 0 {
                    let mut chars = w.chars();
                    match chars.next() {
                        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                        None => String::new(),
                    }
                } else {
                    w.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn extract_lossy_records_from_value(val: &Value) -> Vec<LossyRecord> {
    let mut out = Vec::new();
    match val {
        Value::Bool(true) => {
            out.push(LossyRecord {
                code: "LOSSY_ELEMENT".to_string(),
                reason: "Simplified element".to_string(),
                detail: String::new(),
            });
        }
        Value::String(s) if !s.trim().is_empty() => {
            let trimmed = s.trim().to_string();
            out.push(LossyRecord {
                code: "LOSSY_ELEMENT".to_string(),
                reason: trimmed.clone(),
                detail: trimmed,
            });
        }
        Value::Array(arr) => {
            for item in arr {
                out.extend(extract_lossy_records_from_value(item));
            }
        }
        Value::Object(obj) => {
            if obj.get("is_lossy").and_then(Value::as_bool) == Some(false)
                || obj.get("simplified").and_then(Value::as_bool) == Some(false)
            {
                return out;
            }
            if let Some(reasons) = obj.get("reasons").and_then(Value::as_array) {
                if !reasons.is_empty() {
                    for r in reasons {
                        out.extend(extract_lossy_records_from_value(r));
                    }
                    return out;
                }
            }
            let code = obj
                .get("code")
                .or_else(|| obj.get("kind"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("LOSSY_ELEMENT")
                .to_string();
            let reason = obj
                .get("reason")
                .or_else(|| obj.get("label"))
                .or_else(|| obj.get("summary"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| humanize_lossy_code(&code));
            let detail = obj
                .get("detail")
                .or_else(|| obj.get("message"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            out.push(LossyRecord {
                code,
                reason,
                detail,
            });
        }
        _ => {}
    }
    out
}

fn collect_string_array(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .or_else(|| text(item, "sync_key"))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Enrich a compiled per-source `ViewerScenePayload` JSON in-place using the source's raw `ir_doc`:
/// - `curtain_subparts` + `curtain_breakdown` on curtain wall elements
/// - `mesh_parts_meta` on multi-material `direct_shape` / `component_family` elements
/// - `lossy` + `lossy_reasons` on simplified elements and top-level `lossy_summary`
pub fn enrich_scene_from_ir(
    scene_json: &mut Value,
    ir_doc: &Value,
    prebuilt: Option<&PrebuiltMeshMap>,
    opts: &SceneOptions,
) {
    let units = ir_doc
        .get("units")
        .and_then(Value::as_str)
        .unwrap_or("mm")
        .to_lowercase();
    let scale = if units == "m" { 1000.0 } else { 1.0 };
    let level_z = build_level_z_mm(ir_doc, scale);
    let materials = build_material_lookup(ir_doc);
    let curtain_catalog = EnrichCurtainCatalog::from_doc(ir_doc);

    // Index raw IR elements by prefixed sync_key, bimcraft_id, and family_name
    let mut ir_by_final_key: HashMap<String, &Value> = HashMap::new();
    let mut bimcraft_id_to_keys: HashMap<String, Vec<String>> = HashMap::new();
    let mut family_name_to_keys: HashMap<String, Vec<String>> = HashMap::new();
    let mut family_ref_to_keys: HashMap<String, Vec<String>> = HashMap::new();

    if let Some(ir_els) = ir_doc.get("elements").and_then(Value::as_array) {
        for el in ir_els {
            let Some(raw_sk) = text(el, "sync_key") else {
                continue;
            };
            let final_sk = prefix_sync_key(opts.key_prefix.as_deref(), &raw_sk);
            ir_by_final_key.insert(final_sk.clone(), el);
            if let Some(bc_id) = el
                .get("extensions")
                .and_then(|x| x.get("bimcraft_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                bimcraft_id_to_keys
                    .entry(bc_id.to_lowercase())
                    .or_default()
                    .push(final_sk.clone());
            }
            if let Some(fname) = text(el, "family_name") {
                family_name_to_keys
                    .entry(fname.to_lowercase())
                    .or_default()
                    .push(final_sk.clone());
            }
            if let Some(fref) = text(el, "family_ref") {
                family_ref_to_keys
                    .entry(fref.to_lowercase())
                    .or_default()
                    .push(final_sk.clone());
            }
        }
    }

    // Collect family_definition-level lossy metadata
    let mut lossy_by_key: BTreeMap<String, Vec<LossyRecord>> = BTreeMap::new();
    if let Some(fdefs) = ir_doc.get("family_definitions").and_then(Value::as_array) {
        for fd in fdefs {
            let mut recs = Vec::new();
            if let Some(lv) = fd.get("lossy") {
                recs.extend(extract_lossy_records_from_value(lv));
            }
            if let Some(lv) = fd.get("extensions").and_then(|x| x.get("lossy")) {
                recs.extend(extract_lossy_records_from_value(lv));
            }
            if recs.is_empty() {
                continue;
            }
            if let Some(fkey) = text(fd, "key") {
                if let Some(keys) = family_ref_to_keys.get(&fkey.to_lowercase()) {
                    for sk in keys {
                        lossy_by_key.entry(sk.clone()).or_default().extend(recs.clone());
                    }
                }
            }
            if let Some(fname) = text(fd, "name") {
                if let Some(keys) = family_name_to_keys.get(&fname.to_lowercase()) {
                    for sk in keys {
                        lossy_by_key.entry(sk.clone()).or_default().extend(recs.clone());
                    }
                }
            }
        }
    }

    // Inspect IR diagnostics for lossy signals:
    // - `summary_by_reason` holds per-reason total floors from `BIMCRAFT_LOSSY_SUMMARY.metrics.by_reason`.
    // - `direct_unattributed` counts individual unattributed lossy diagnostics (no matching scene element).
    let mut summary_by_reason: BTreeMap<String, (String, String, usize)> = BTreeMap::new();
    let mut direct_unattributed: BTreeMap<String, (String, String, usize)> = BTreeMap::new();
    let mut summary_reported_count: usize = 0;

    if let Some(diags) = ir_doc.get("diagnostics").and_then(Value::as_array) {
        for d in diags {
            let code = text(d, "code").unwrap_or_default();
            if !is_lossy_diagnostic_code(&code) {
                continue;
            }
            let message = text(d, "message").unwrap_or_default();
            let metrics = d.get("metrics").and_then(Value::as_object);
            let mut matched_keys: Vec<String> = Vec::new();

            if let Some(m) = metrics {
                for single_field in ["sync_key", "element_key", "element"] {
                    if let Some(raw_k) = m.get(single_field).and_then(Value::as_str).map(str::trim) {
                        if !raw_k.is_empty() {
                            matched_keys.push(prefix_sync_key(opts.key_prefix.as_deref(), raw_k));
                        }
                    }
                }
                for list_field in ["sync_keys", "element_keys", "elements"] {
                    for raw_k in collect_string_array(m.get(list_field)) {
                        matched_keys.push(prefix_sync_key(opts.key_prefix.as_deref(), &raw_k));
                    }
                }
                if let Some(bc_id) = m.get("bimcraft_id").and_then(Value::as_str).map(str::trim) {
                    if let Some(keys) = bimcraft_id_to_keys.get(&bc_id.to_lowercase()) {
                        matched_keys.extend(keys.iter().cloned());
                    }
                }
                if let Some(fam) = m.get("family").and_then(Value::as_str).map(str::trim) {
                    if let Some(keys) = family_name_to_keys.get(&fam.to_lowercase()) {
                        matched_keys.extend(keys.iter().cloned());
                    }
                }
                if code.eq_ignore_ascii_case("BIMCRAFT_LOSSY_SUMMARY") {
                    if let Some(cnt) = m
                        .get("count")
                        .or_else(|| m.get("total"))
                        .or_else(|| m.get("lossy_count"))
                        .and_then(Value::as_u64)
                    {
                        summary_reported_count = summary_reported_count.max(cnt as usize);
                    }
                    if let Some(by_r) = m.get("by_reason").and_then(Value::as_object) {
                        for (rk, rv) in by_r {
                            let c = rv.as_u64().unwrap_or(0) as usize;
                            if c > 0 {
                                let entry = summary_by_reason
                                    .entry(rk.clone())
                                    .or_insert_with(|| (humanize_lossy_code(rk), message.clone(), 0));
                                entry.2 = entry.2.max(c);
                            }
                        }
                    }
                }
            }

            let notes_detail = metrics
                .and_then(|m| m.get("notes"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| message.clone());

            let rec = LossyRecord {
                code: code.clone(),
                reason: humanize_lossy_code(&code),
                detail: notes_detail,
            };

            if !matched_keys.is_empty() {
                matched_keys.sort();
                matched_keys.dedup();
                for sk in matched_keys {
                    lossy_by_key.entry(sk).or_default().push(rec.clone());
                }
            } else if !code.eq_ignore_ascii_case("BIMCRAFT_LOSSY_SUMMARY") {
                let entry = direct_unattributed
                    .entry(code.clone())
                    .or_insert_with(|| (rec.reason.clone(), rec.detail.clone(), 0));
                entry.2 += 1;
            }
        }
    }

    // Enrich each compiled element in `scene_json["elements"]`
    if let Some(scene_els) = scene_json.get_mut("elements").and_then(Value::as_array_mut) {
        for cel in scene_els {
            let Some(sk) = text(cel, "sync_key") else {
                continue;
            };
            let Some(ir_el) = ir_by_final_key.get(&sk).copied() else {
                continue;
            };
            let raw_sk = text(ir_el, "sync_key").unwrap_or_else(|| sk.clone());
            let kind = cel
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let wall_rgb = parse_rgb_array(cel.get("color_rgb")).unwrap_or([180, 180, 180]);
            let wall_op = number(cel, "opacity").unwrap_or(1.0) as f32;

            // 1. Curtain wall sub-parts + type breakdown
            if kind == "wall" && ir_el.get("curtain").is_some_and(|v| !v.is_null()) {
                let cw_ctx = CurtainBuildContext {
                    catalog: &curtain_catalog,
                    materials: &materials,
                    scale,
                    level_z: &level_z,
                    opts,
                };
                if let Some((subparts, breakdown)) =
                    build_curtain_subparts(ir_el, &sk, wall_rgb, wall_op, &cw_ctx)
                {
                    if let Some(obj) = cel.as_object_mut() {
                        obj.insert("curtain_subparts".into(), Value::Array(subparts));
                        obj.insert("curtain_breakdown".into(), breakdown);
                    }
                }
            }

            // 2. Multi-material direct_shape / component_family mesh_parts metadata
            if matches!(kind.as_str(), "direct_shape" | "component_family") {
                if let Some(meta) = build_mesh_parts_meta(ir_el, &raw_sk, &materials, prebuilt) {
                    if let Some(obj) = cel.as_object_mut() {
                        obj.insert("mesh_parts_meta".into(), Value::Array(meta));
                    }
                }
            }

            // 3. Per-element lossy metadata (`el.lossy` + `el.extensions.lossy`)
            let mut el_records = Vec::new();
            if let Some(lv) = ir_el.get("lossy") {
                let extracted = extract_lossy_records_from_value(lv);
                if !extracted.is_empty() {
                    if let Some(obj) = cel.as_object_mut() {
                        obj.insert("lossy".into(), lv.clone());
                    }
                    el_records.extend(extracted);
                }
            }
            if let Some(ext_lv) = ir_el.get("extensions").and_then(|x| x.get("lossy")) {
                el_records.extend(extract_lossy_records_from_value(ext_lv));
            }
            if !el_records.is_empty() {
                lossy_by_key.entry(sk.clone()).or_default().extend(el_records);
            }

            if let Some(recs) = lossy_by_key.get(&sk) {
                let mut seen: HashSet<(String, String)> = HashSet::new();
                let deduped: Vec<Value> = recs
                    .iter()
                    .filter(|r| seen.insert((r.code.clone(), r.reason.clone())))
                    .map(|r| {
                        json!({
                            "code": r.code,
                            "reason": r.reason,
                            "detail": r.detail,
                        })
                    })
                    .collect();
                if !deduped.is_empty() {
                    if let Some(obj) = cel.as_object_mut() {
                        obj.insert("lossy_reasons".into(), Value::Array(deduped));
                    }
                }
            }
        }
    }

    // Build top-level `lossy_summary`
    struct ReasonBucket {
        label: String,
        detail: String,
        keys: Vec<String>,
        direct_unattributed: usize,
        summary_floor: usize,
    }
    let mut reason_buckets: BTreeMap<String, ReasonBucket> = BTreeMap::new();
    let mut all_element_keys: Vec<String> = Vec::new();

    for (sk, recs) in &lossy_by_key {
        all_element_keys.push(sk.clone());
        let mut seen_codes: HashSet<String> = HashSet::new();
        for r in recs {
            let bucket_key = if r.code == "LOSSY_ELEMENT" {
                format!("LOSSY:{}", r.reason)
            } else {
                r.code.clone()
            };
            if !seen_codes.insert(bucket_key.clone()) {
                continue;
            }
            let entry = reason_buckets
                .entry(bucket_key)
                .or_insert_with(|| ReasonBucket {
                    label: r.reason.clone(),
                    detail: r.detail.clone(),
                    keys: Vec::new(),
                    direct_unattributed: 0,
                    summary_floor: 0,
                });
            if entry.detail.is_empty() && !r.detail.is_empty() {
                entry.detail = r.detail.clone();
            }
            entry.keys.push(sk.clone());
        }
    }
    for (code, (label, detail, cnt)) in direct_unattributed {
        let entry = reason_buckets
            .entry(code)
            .or_insert_with(|| ReasonBucket {
                label,
                detail: detail.clone(),
                keys: Vec::new(),
                direct_unattributed: 0,
                summary_floor: 0,
            });
        if entry.detail.is_empty() && !detail.is_empty() {
            entry.detail = detail;
        }
        entry.direct_unattributed += cnt;
    }
    for (code, (label, detail, floor)) in summary_by_reason {
        let entry = reason_buckets
            .entry(code)
            .or_insert_with(|| ReasonBucket {
                label,
                detail: detail.clone(),
                keys: Vec::new(),
                direct_unattributed: 0,
                summary_floor: 0,
            });
        if entry.detail.is_empty() && !detail.is_empty() {
            entry.detail = detail;
        }
        entry.summary_floor = entry.summary_floor.max(floor);
    }

    let mut unattributed_total = 0usize;
    let reasons_json: Vec<Value> = reason_buckets
        .into_iter()
        .map(|(code, b)| {
            let clean_code = code.strip_prefix("LOSSY:").unwrap_or(&code).to_string();
            let extra_unattrib = b
                .direct_unattributed
                .max(b.summary_floor.saturating_sub(b.keys.len()));
            unattributed_total += extra_unattrib;
            let count = b.keys.len() + extra_unattrib;
            json!({
                "code": clean_code,
                "label": b.label,
                "detail": b.detail,
                "count": count,
                "element_keys": b.keys,
            })
        })
        .collect();

    let count = (all_element_keys.len() + unattributed_total).max(summary_reported_count);
    let summary = json!({
        "count": count,
        "element_keys": all_element_keys,
        "reasons": reasons_json,
    });
    if let Some(obj) = scene_json.as_object_mut() {
        obj.insert("lossy_summary".into(), summary);
    }
}

/// Merge `lossy_summary` objects across federated sources in `build_combined_scene_json`.
pub fn merge_lossy_summaries<'a>(scenes: impl IntoIterator<Item = &'a Value>) -> Value {
    struct MergeReasonBucket {
        label: String,
        detail: String,
        keys: Vec<String>,
        unattributed_sum: usize,
    }
    let mut element_keys: Vec<String> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut total_unattributed_floor = 0usize;
    let mut by_reason: BTreeMap<String, MergeReasonBucket> = BTreeMap::new();

    for sc in scenes {
        let Some(ls) = sc.get("lossy_summary").and_then(Value::as_object) else {
            continue;
        };
        let src_keys = collect_string_array(ls.get("element_keys"));
        let src_count = ls.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
        if src_count > src_keys.len() {
            total_unattributed_floor += src_count - src_keys.len();
        }
        for k in src_keys {
            if seen_keys.insert(k.clone()) {
                element_keys.push(k);
            }
        }
        if let Some(reasons) = ls.get("reasons").and_then(Value::as_array) {
            for r in reasons {
                let code = text(r, "code").unwrap_or_else(|| "LOSSY_ELEMENT".to_string());
                let label = text(r, "label").unwrap_or_else(|| humanize_lossy_code(&code));
                let detail = text(r, "detail").unwrap_or_default();
                let rkeys = collect_string_array(r.get("element_keys"));
                let rcnt = r.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
                let src_unattrib = rcnt.saturating_sub(rkeys.len());
                let entry = by_reason
                    .entry(format!("{}::{}", code, label))
                    .or_insert_with(|| MergeReasonBucket {
                        label,
                        detail: detail.clone(),
                        keys: Vec::new(),
                        unattributed_sum: 0,
                    });
                if entry.detail.is_empty() && !detail.is_empty() {
                    entry.detail = detail;
                }
                for rk in rkeys {
                    if !entry.keys.contains(&rk) {
                        entry.keys.push(rk);
                    }
                }
                entry.unattributed_sum += src_unattrib;
            }
        }
    }

    let mut max_reason_count = 0usize;
    let reasons_json: Vec<Value> = by_reason
        .into_iter()
        .map(|(k, b)| {
            let code = k.split("::").next().unwrap_or("LOSSY_ELEMENT");
            let count = b.keys.len() + b.unattributed_sum;
            max_reason_count = max_reason_count.max(count);
            json!({
                "code": code,
                "label": b.label,
                "detail": b.detail,
                "count": count,
                "element_keys": b.keys,
            })
        })
        .collect();

    let count = (element_keys.len() + total_unattributed_floor).max(max_reason_count);
    let mut out = Map::new();
    out.insert("count".into(), json!(count));
    out.insert("element_keys".into(), json!(element_keys));
    out.insert("reasons".into(), json!(reasons_json));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bimmux_geom::bpv1::{pack_ir_to_bpv1, PackOptions};
    use bimmux_geom::scene::ir_to_viewer_scene;

    fn synthetic_curtain_multimat_lossy_ir() -> Value {
        json!({
            "schema_version": "0.4",
            "units": "mm",
            "materials": [
                { "name": "Mat_Alum", "color_rgb": [110, 120, 132] },
                { "name": "Mat_Glass", "color_rgb": [132, 206, 238], "transparency": 60 },
                { "name": "Mat_Spandrel", "color_rgb": [72, 82, 96] },
                { "name": "Part_Metal", "color_rgb": [168, 174, 184] },
                { "name": "Part_Glazing", "color_rgb": [120, 198, 235], "opacity": 0.4 }
            ],
            "system_types": [
                {
                    "kind": "wall",
                    "name": "CW_Standard",
                    "curtain": {
                        "panel": "Panel_Glass",
                        "mullions": {
                            "left": "Mullion_Border",
                            "right": "Mullion_Border",
                            "bottom": "Mullion_Border",
                            "top": "Mullion_Border",
                            "vertical": "Mullion_Rect",
                            "horizontal": "Mullion_Rect"
                        }
                    }
                },
                { "kind": "mullion", "name": "Mullion_Border", "width_mm": 60, "depth_mm": 120, "material": "Mat_Alum" },
                { "kind": "mullion", "name": "Mullion_Rect", "width_mm": 50, "depth_mm": 100, "material": "Mat_Alum" },
                { "kind": "curtain_panel", "name": "Panel_Glass", "thickness_mm": 24, "material": "Mat_Glass" },
                { "kind": "curtain_panel", "name": "Panel_Solid", "thickness_mm": 40, "material": "Mat_Spandrel" }
            ],
            "elements": [
                { "kind": "level", "sync_key": "lvl/L1", "name": "Level 1", "elevation": 0.0 },
                {
                    "kind": "wall",
                    "sync_key": "wall/CW_1",
                    "name": "CW_Standard",
                    "type_name": "CW_Standard",
                    "level": "Level 1",
                    "height": 2800.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [3000, 0, 0] },
                    "curtain": {
                        "columns": [1000, 1000, 1000],
                        "rows": [2100, 700],
                        "panels": [{ "column": 0, "row": 1, "type": "Panel_Solid" }],
                        "remove_mullions": [{ "column": 1, "row": 0, "side": "bottom" }]
                    },
                    "extensions": { "bimcraft_id": "cw-101" }
                },
                {
                    "kind": "direct_shape",
                    "sync_key": "ds/Canopy_1",
                    "name": "Canopy_Assembly",
                    "level": "Level 1",
                    "lossy": { "code": "CURVE_APPROX", "reason": "Freeform surface tessellated" },
                    "mesh_parts": [
                        {
                            "name": "Frame",
                            "material": "Part_Metal",
                            "vertices": [[0,0,0],[1000,0,0],[1000,200,0],[0,200,0],[0,0,100],[1000,0,100],[1000,200,100],[0,200,100]],
                            "faces": [[0,2,1],[0,3,2],[4,5,6],[4,6,7],[0,1,5],[0,5,4],[2,3,7],[2,7,6],[0,4,7],[0,7,3],[1,2,6],[1,6,5]]
                        },
                        {
                            "name": "Glazing",
                            "material": "Part_Glazing",
                            "vertices": [[0,0,100],[1000,0,100],[1000,200,100],[0,200,100],[0,0,120],[1000,0,120],[1000,200,120],[0,200,120]],
                            "faces": [[0,2,1],[0,3,2],[4,5,6],[4,6,7],[0,1,5],[0,5,4],[2,3,7],[2,7,6],[0,4,7],[0,7,3],[1,2,6],[1,6,5]]
                        }
                    ]
                }
            ],
            "diagnostics": [
                {
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_CURTAIN_SIMPLIFIED",
                    "message": "Curtain wall cw-101 simplified",
                    "metrics": { "bimcraft_id": "cw-101", "notes": ["Mixed mullions collapsed"] }
                }
            ]
        })
    }

    #[test]
    fn curtain_subparts_match_bpv1_chunk_count_and_breakdowns() {
        let ir = synthetic_curtain_multimat_lossy_ir();
        let prepped = prepare_ir_for_geometry(&ir);
        let opts = SceneOptions::default();
        let mut scene = ir_to_viewer_scene(prepped.as_ref(), None, None, &opts);
        enrich_scene_from_ir(&mut scene, prepped.as_ref(), None, &opts);

        let cw = scene["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["sync_key"] == "wall/CW_1")
            .unwrap();
        let subparts = cw["curtain_subparts"].as_array().unwrap();
        let meshes = cw["meshes"].as_array().unwrap();
        assert_eq!(
            subparts.len(),
            meshes.len(),
            "curtain_subparts must align 1-to-1 with compiled mesh chunks"
        );
        let bd = &cw["curtain_breakdown"];
        assert_eq!(bd["columns"], 3);
        assert_eq!(bd["rows"], 2);
        assert_eq!(bd["panels_total"], 6);
        // 4 vertical lines * 2 rows = 8 vertical mullions; 3 horizontal lines * 3 cols - 1 removed = 8 horizontal mullions => 16
        assert_eq!(bd["mullions_total"], 16);

        let panel_types = bd["panels_by_type"].as_array().unwrap();
        let glass = panel_types
            .iter()
            .find(|p| p["type_name"] == "Panel_Glass")
            .unwrap();
        let solid = panel_types
            .iter()
            .find(|p| p["type_name"] == "Panel_Solid")
            .unwrap();
        assert_eq!(glass["count"], 5);
        assert_eq!(solid["count"], 1);
    }

    #[test]
    fn direct_shape_mesh_parts_resolve_materials_and_pack_distinct_colors() {
        let ir = synthetic_curtain_multimat_lossy_ir();
        let prepped = prepare_ir_for_geometry(&ir);

        let (_, stats) = pack_ir_to_bpv1(prepped.as_ref(), &PackOptions { y_up: true, ..Default::default() })
            .expect("BPV1 pack should succeed");
        assert!(stats.meshes >= 18);

        let opts = SceneOptions::default();
        let mut scene = ir_to_viewer_scene(prepped.as_ref(), None, None, &opts);
        enrich_scene_from_ir(&mut scene, prepped.as_ref(), None, &opts);

        let ds = scene["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["sync_key"] == "ds/Canopy_1")
            .unwrap();
        let meta = ds["mesh_parts_meta"].as_array().unwrap();
        assert_eq!(meta.len(), 2);
        assert_eq!(meta[0]["material"], "Part_Metal");
        assert_eq!(meta[0]["color_rgb"], json!([168, 174, 184]));
        assert_eq!(meta[1]["material"], "Part_Glazing");
        assert_eq!(meta[1]["color_rgb"], json!([120, 198, 235]));
        assert_eq!(ds["meshes"].as_array().unwrap().len(), 2);
        assert_ne!(
            ds["meshes"][0]["color_rgb"],
            ds["meshes"][1]["color_rgb"],
            "each DirectShape part must carry its own resolved material color"
        );
    }

    #[test]
    fn lossy_summary_combines_element_lossy_and_diagnostics() {
        let ir = synthetic_curtain_multimat_lossy_ir();
        let opts = SceneOptions::default();
        let mut scene = ir_to_viewer_scene(&ir, None, None, &opts);
        enrich_scene_from_ir(&mut scene, &ir, None, &opts);

        let ls = &scene["lossy_summary"];
        assert_eq!(ls["count"], 2);
        let keys: Vec<&str> = ls["element_keys"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(keys.contains(&"wall/CW_1"));
        assert!(keys.contains(&"ds/Canopy_1"));
        assert_eq!(ls["reasons"].as_array().unwrap().len(), 2);

        let merged = merge_lossy_summaries([&scene]);
        assert_eq!(merged["count"], 2);
    }

    #[test]
    fn curtain_per_segment_mullion_override_and_federated_prefix() {
        let mut ir = synthetic_curtain_multimat_lossy_ir();
        ir["system_types"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "kind": "mullion", "name": "Mullion_Heavy", "width_mm": 80, "depth_mm": 160, "material": "Mat_Alum" }));
        ir["elements"][1]["curtain"]["mullions"] = json!([
            { "column": 1, "row": 0, "side": "left", "type": "Mullion_Heavy" },
            { "column": 1, "row": 1, "side": "left", "type": "Mullion_Heavy" }
        ]);

        let opts = SceneOptions {
            key_prefix: Some("arch".to_string()),
            offset_mm: [10000.0, 0.0, 0.0],
            ..Default::default()
        };
        let mut scene = ir_to_viewer_scene(&ir, None, None, &opts);
        enrich_scene_from_ir(&mut scene, &ir, None, &opts);

        let cw = scene["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["sync_key"] == "arch::wall/CW_1")
            .unwrap();
        let subparts = cw["curtain_subparts"].as_array().unwrap();
        assert!(subparts
            .iter()
            .all(|sp| sp["parent_sync_key"] == "arch::wall/CW_1"));
        // Offset +10m along X must be applied to every subpart bbox
        assert!(subparts[0]["bbox_m"]["min"][0].as_f64().unwrap() >= 9.9);

        let m_types = cw["curtain_breakdown"]["mullions_by_type"].as_array().unwrap();
        let heavy = m_types
            .iter()
            .find(|m| m["type_name"] == "Mullion_Heavy")
            .unwrap();
        assert_eq!(heavy["count"], 2);
    }

    #[test]
    fn lossy_detects_extensions_family_defs_and_grouped_summary() {
        let ir = json!({
            "schema_version": "0.4",
            "units": "mm",
            "family_definitions": [
                {
                    "key": "fam/ArchPanel",
                    "name": "ArchPanel",
                    "category": "OST_GenericModel",
                    "lossy": { "code": "ARC_TESSELLATED", "reason": "Arc sketch tessellated" }
                }
            ],
            "elements": [
                { "kind": "level", "sync_key": "lvl/L1", "name": "Level 1", "elevation": 0.0 },
                {
                    "kind": "wall",
                    "sync_key": "wall/W_ExtLossy",
                    "level": "Level 1",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [3000, 0, 0] },
                    "extensions": { "lossy": "Curved wall approximated" }
                },
                {
                    "kind": "family_instance",
                    "sync_key": "fi/Arch_1",
                    "level": "Level 1",
                    "family_ref": "fam/ArchPanel",
                    "family_name": "ArchPanel",
                    "location": [1000, 1000, 0]
                },
                {
                    "kind": "wall",
                    "sync_key": "wall/W_Clean",
                    "level": "Level 1",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0, 3000, 0], "end": [3000, 3000, 0] },
                    "lossy": false
                }
            ],
            "diagnostics": [
                {
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_FORM_CURVE_TESSELLATED",
                    "message": "Family 'ArchPanel' form 'f1' tessellated",
                    "metrics": { "family": "ArchPanel", "form_id": "f1" }
                },
                {
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_LOSSY_SUMMARY",
                    "message": "3 elements simplified",
                    "metrics": { "count": 3, "by_reason": { "OTHER_APPROX": 1 } }
                }
            ]
        });

        let opts = SceneOptions::default();
        let mut scene = ir_to_viewer_scene(&ir, None, None, &opts);
        enrich_scene_from_ir(&mut scene, &ir, None, &opts);

        let ls = &scene["lossy_summary"];
        assert_eq!(ls["count"], 3);
        let keys: Vec<&str> = ls["element_keys"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(keys.contains(&"wall/W_ExtLossy"));
        assert!(keys.contains(&"fi/Arch_1"));
        assert!(!keys.contains(&"wall/W_Clean"));
    }

    #[test]
    fn merge_lossy_summaries_preserves_attributed_and_unattributed_reason_counts() {
        let s1 = json!({
            "lossy_summary": {
                "count": 3,
                "element_keys": ["a::w1"],
                "reasons": [
                    {
                        "code": "BIMCRAFT_CURTAIN_SIMPLIFIED",
                        "label": "Curtain wall simplified",
                        "detail": "Mixed mullions collapsed",
                        "count": 3,
                        "element_keys": ["a::w1"]
                    }
                ]
            }
        });
        let single_merged = merge_lossy_summaries([&s1]);
        assert_eq!(single_merged["count"], 3);
        assert_eq!(single_merged["reasons"][0]["count"], 3);

        let s2 = json!({
            "lossy_summary": {
                "count": 4,
                "element_keys": ["b::w1", "b::w2"],
                "reasons": [
                    {
                        "code": "BIMCRAFT_CURTAIN_SIMPLIFIED",
                        "label": "Curtain wall simplified",
                        "detail": "Mixed mullions collapsed",
                        "count": 4,
                        "element_keys": ["b::w1", "b::w2"]
                    }
                ]
            }
        });
        let two_merged = merge_lossy_summaries([&s1, &s2]);
        assert_eq!(two_merged["count"], 7);
        assert_eq!(two_merged["reasons"][0]["count"], 7);
        assert_eq!(
            two_merged["reasons"][0]["element_keys"].as_array().unwrap().len(),
            3
        );
    }

    #[test]
    fn unattributed_lossy_diagnostics_without_summary_still_increment_top_count() {
        let ir = json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/L1", "name": "Level 1", "elevation": 0.0 },
                {
                    "kind": "wall",
                    "sync_key": "wall/W1",
                    "level": "Level 1",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [3000, 0, 0] }
                }
            ],
            "diagnostics": [
                {
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_CURTAIN_EDITS_DROPPED",
                    "message": "Curtain wall manual edits dropped",
                    "metrics": {}
                },
                {
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_FORM_CURVE_TESSELLATED",
                    "message": "Unplaced family arc tessellated",
                    "metrics": { "family": "UnplacedFamily", "form_id": "f1" }
                }
            ]
        });

        let opts = SceneOptions::default();
        let mut scene = ir_to_viewer_scene(&ir, None, None, &opts);
        enrich_scene_from_ir(&mut scene, &ir, None, &opts);

        let ls = &scene["lossy_summary"];
        assert_eq!(ls["count"], 2);
        assert_eq!(ls["element_keys"].as_array().unwrap().len(), 0);
        assert_eq!(ls["reasons"].as_array().unwrap().len(), 2);

        let merged = merge_lossy_summaries([&scene]);
        assert_eq!(merged["count"], 2);
    }
}
