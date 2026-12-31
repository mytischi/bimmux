//! Multithreaded Rust binary scene compiler (`bimmux pack-scene`) -> `BPV1` format.
//!
//! Compiles Scene/BIM IR v0.1/v0.2 JSON into a 4-byte-aligned binary buffer
//! directly sliceable as zero-copy `Float32Array` / `Uint32Array` in browsers
//! (compatible with both `@ifc-lite/renderer/core` `MeshData[]` and Three.js).

use crate::prebuilt::{parse_inline_mesh_parts, PrebuiltMeshMap};
use crate::primitives::{
    axis_box, box_prism_along_segment, build_ramp_mesh, build_stair_mesh, column_prism,
    extract_curve_loop_xy, extrude_wall_profile_mesh, extruded_polygon_prism_with_holes,
    non_neg_f64, oriented_prism_along_segment_3d, parse_curve_endpoints, parse_pt3,
    parse_wall_profile_2d, positive_f64, resolve_beam_dims_mm, resolve_column_dims_mm,
    resolve_constrained_height_mm, resolve_element_mesh, resolve_slab_thickness_with_source,
    resolve_wall_thickness_with_source, wall_curve_mesh, RawMesh,
};
use crate::railings::build_railing_parts_v03;
use crate::v03::{build_family_instance_v03_parts, IrV03Context};
use crate::wall_joins::build_plain_wall_meshes;
use bimmux_ir::defaults::geometry_defaults;
use bimmux_ir::errors::{CliError, EXIT_INTERNAL, EXIT_VALIDATION_OR_DIFF as EXIT_INPUT_ERROR};
use rayon::prelude::*;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

pub const BPV1_MAGIC: &[u8; 4] = b"BPV1";
pub const BPV1_VERSION: u32 = 1;
pub const BPV1_HEADER_BYTES: usize = 104;
pub const BPV1_MESH_DESC_BYTES: usize = 44;

const FLAG_HAS_NORMALS: u32 = 1 << 0;
const FLAG_ORIGIN_REBASED: u32 = 1 << 1;
const FLAG_Y_UP: u32 = 1 << 2;
const FLAG_OUTWARD_ORIENTED: u32 = 1 << 3;

pub(crate) const ROLE_SOLID: u32 = 0;
pub(crate) const ROLE_INSULATION: u32 = 1;

pub const AUTO_REBASE_THRESHOLD_M: f64 = 500.0;

/// Insulation sleeves stop this far short of the pipe/duct ends. Coplanar end caps on the solid and
/// its sleeve z-fight, which makes the run read as an inside-out, open-ended tube.
const INSULATION_END_INSET_MM: f64 = 2.0;

/// Returns true if a non-zero translation or Z-rotation is configured.
pub fn has_rigid_transform(offset_mm: [f64; 3], rotation_deg: f64) -> bool {
    offset_mm[0].abs() > 1e-9
        || offset_mm[1].abs() > 1e-9
        || offset_mm[2].abs() > 1e-9
        || rotation_deg.abs() > 1e-9
}

/// Rotate `pt` (mm) around +Z in the XY plane by `rotation_deg`, then add `offset_mm` in f64.
pub fn transform_point_mm(pt: [f64; 3], offset_mm: [f64; 3], rotation_deg: f64) -> [f64; 3] {
    let (x, y) = if rotation_deg.abs() > 1e-9 {
        let (s, c) = rotation_deg.to_radians().sin_cos();
        (pt[0] * c - pt[1] * s, pt[0] * s + pt[1] * c)
    } else {
        (pt[0], pt[1])
    };
    [x + offset_mm[0], y + offset_mm[1], pt[2] + offset_mm[2]]
}

/// Apply rigid Z-rotation + translation in mm to a `RawMesh` in-place in f64.
pub fn transform_raw_mesh_mm(mesh: &mut RawMesh, offset_mm: [f64; 3], rotation_deg: f64) {
    if !has_rigid_transform(offset_mm, rotation_deg) {
        return;
    }
    let has_rot = rotation_deg.abs() > 1e-9;
    let (s, c) = if has_rot {
        rotation_deg.to_radians().sin_cos()
    } else {
        (0.0, 1.0)
    };
    for v in &mut mesh.0 {
        if has_rot {
            let x = v[0] * c - v[1] * s;
            let y = v[0] * s + v[1] * c;
            v[0] = x + offset_mm[0];
            v[1] = y + offset_mm[1];
        } else {
            v[0] += offset_mm[0];
            v[1] += offset_mm[1];
        }
        v[2] += offset_mm[2];
    }
}

/// Namespace `raw_key` as `<prefix>::<raw_key>` when a non-empty prefix is provided.
pub fn prefix_sync_key(prefix: Option<&str>, raw_key: &str) -> String {
    match prefix {
        Some(p) if !p.is_empty() => format!("{}::{}", p, raw_key),
        _ => raw_key.to_string(),
    }
}

#[derive(Debug, Clone)]
pub struct PackOptions {
    pub y_up: bool,
    pub crease_deg: f32,
    pub no_rebase: bool,
    pub force_rebase: bool,
    pub origin_override_m: Option<[f64; 3]>,
    pub offset_mm: [f64; 3],
    pub rotation_deg: f64,
    pub key_prefix: Option<String>,
    pub source_id: Option<String>,
    pub source_label: Option<String>,
    pub source_discipline: Option<String>,
    /// Optional section / plan cut plane: clips every mesh and generates solid planar caps.
    pub section_plane: Option<crate::section::SectionCutPlane>,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            y_up: false,
            crease_deg: 32.0,
            no_rebase: false,
            force_rebase: false,
            origin_override_m: None,
            offset_mm: [0.0, 0.0, 0.0],
            rotation_deg: 0.0,
            key_prefix: None,
            source_id: None,
            source_label: None,
            source_discipline: None,
            section_plane: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PackStats {
    pub elements: usize,
    pub meshes: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub bytes: usize,
    pub origin_m: [f64; 3],
    pub origin_rebased: bool,
    pub up_axis: &'static str,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
struct PackedEntityMeta {
    express_id: u32,
    sync_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw_sync_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_discipline: Option<String>,
    kind: String,
    discipline: String,
    level: String,
    name: String,
    type_name: String,
    family_name: String,
    material: String,
    color_rgb: [u8; 3],
    opacity: f32,
    bbox_m: PackedBBox,
}

#[derive(Debug, Clone, Serialize)]
struct PackedBBox {
    min: [f64; 3],
    max: [f64; 3],
}

#[derive(Debug, Clone)]
pub(crate) struct ElementBuildOutput {
    pub sync_key: String,
    pub kind: String,
    pub discipline: String,
    pub level: String,
    pub name: String,
    pub type_name: String,
    pub family_name: String,
    pub material: String,
    pub color_rgb: [u8; 3],
    pub opacity: f32,
    /// One or more raw meshes in mm + (role_flags, color_rgba)
    pub parts: Vec<(RawMesh, u32, [f32; 4])>,
    pub aabb_min_m: [f64; 3],
    pub aabb_max_m: [f64; 3],
}

#[derive(Debug, Clone)]
struct PackedMeshChunk {
    express_id: u32,
    role_flags: u32,
    color_rgba: [f32; 4],
    positions: Vec<f32>,
    normals: Vec<f32>,
    indices: Vec<u32>,
}

pub(crate) fn kind_style(kind: &str) -> ([u8; 3], f32, &'static str) {
    match kind {
        "wall" => ([218, 222, 228], 1.0, "arch"),
        "floor" => ([110, 178, 212], 1.0, "arch"),
        "roof" => ([180, 128, 235], 1.0, "arch"),
        "ceiling" => ([203, 213, 225], 0.92, "arch"),
        "toposolid" => ([140, 168, 134], 1.0, "site"),
        "property_line" => ([214, 69, 65], 0.85, "site"),
        "room_separator" => ([196, 88, 214], 0.88, "arch"),
        "column" => ([148, 163, 184], 1.0, "struct"),
        "beam" => ([120, 144, 176], 1.0, "struct"),
        "stair" => ([182, 188, 196], 1.0, "arch"),
        "ramp" => ([178, 184, 192], 1.0, "arch"),
        "railing" => ([120, 145, 168], 0.92, "arch"),
        "door" => ([217, 155, 96], 0.96, "arch"),
        "window" => ([125, 200, 235], 0.42, "arch"),
        "pipe" => ([56, 189, 248], 1.0, "mep"),
        "duct" => ([52, 211, 153], 1.0, "mep"),
        "cable_tray" => ([251, 191, 36], 1.0, "mep"),
        "conduit" => ([249, 115, 22], 1.0, "mep"),
        "mep_equipment" => ([167, 139, 250], 0.95, "mep"),
        "direct_shape" | "component_family" => ([184, 192, 204], 1.0, "arch"),
        "family_instance" => ([180, 188, 198], 1.0, "arch"),
        _ => ([176, 184, 196], 1.0, "other"),
    }
}

fn direct_shape_bim_style(el: &Value) -> Option<([u8; 3], f32, &'static str)> {
    let ifc_class = el
        .get("extensions")
        .and_then(|x| x.get("ifc"))
        .and_then(|i| {
            i.get("class")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    i.get("type_class")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                })
        })
        .or_else(|| {
            el.get("ifc_class")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or("");
    let cat = el.get("category").and_then(Value::as_str).unwrap_or("");

    match ifc_class {
        "IfcCurtainWall" | "IfcWindow" => return Some(kind_style("window")),
        "IfcDoor" => return Some(kind_style("door")),
        "IfcWall" | "IfcWallStandardCase" => return Some(kind_style("wall")),
        "IfcSlab" => return Some(kind_style("floor")),
        "IfcRoof" => return Some(kind_style("roof")),
        "IfcCovering" => return Some(kind_style("ceiling")),
        "IfcColumn" => return Some(kind_style("column")),
        "IfcBeam" | "IfcMember" | "IfcPlate" => return Some(kind_style("beam")),
        "IfcFooting" | "IfcPile" => return Some(([130, 142, 158], 1.0, "struct")),
        "IfcSite" | "IfcGeographicElement" => return Some(kind_style("toposolid")),
        "IfcPipeSegment" | "IfcPipeFitting" => return Some(kind_style("pipe")),
        "IfcDuctSegment" | "IfcDuctFitting" => return Some(kind_style("duct")),
        "IfcCableCarrierSegment" | "IfcCableCarrierFitting" => return Some(kind_style("cable_tray")),
        "IfcFlowTerminal"
        | "IfcFlowController"
        | "IfcAirTerminal"
        | "IfcSanitaryTerminal"
        | "IfcLightFixture"
        | "IfcEnergyConversionDevice"
        | "IfcDistributionElement"
        | "IfcDistributionFlowElement"
        | "IfcDistributionControlElement" => return Some(kind_style("mep_equipment")),
        "IfcFurniture" | "IfcFurnishingElement" => return Some(([196, 172, 144], 1.0, "arch")),
        "IfcStair" | "IfcStairFlight" | "IfcRamp" | "IfcRailing" => {
            return Some(([172, 182, 196], 1.0, "arch"))
        }
        _ => {}
    }

    match cat {
        "OST_Walls" => Some(kind_style("wall")),
        "OST_Floors" => Some(kind_style("floor")),
        "OST_Roofs" => Some(kind_style("roof")),
        "OST_Ceilings" => Some(kind_style("ceiling")),
        "OST_Columns" | "OST_StructuralColumns" => Some(kind_style("column")),
        "OST_StructuralFraming" => Some(kind_style("beam")),
        "OST_StructuralFoundation" => Some(([130, 142, 158], 1.0, "struct")),
        "OST_Doors" => Some(kind_style("door")),
        "OST_Windows" | "OST_CurtainWallPanels" => Some(kind_style("window")),
        "OST_PipeCurves" | "OST_PipeFitting" => Some(kind_style("pipe")),
        "OST_DuctCurves" | "OST_DuctFitting" => Some(kind_style("duct")),
        "OST_CableTray" | "OST_CableTrayFitting" => Some(kind_style("cable_tray")),
        "OST_Conduit" => Some(kind_style("conduit")),
        "OST_MechanicalEquipment"
        | "OST_ElectricalEquipment"
        | "OST_PlumbingFixtures"
        | "OST_LightingFixtures" => Some(kind_style("mep_equipment")),
        "OST_Site" | "OST_Toposolid" => Some(kind_style("toposolid")),
        "OST_Furniture" | "OST_Casework" => Some(([196, 172, 144], 1.0, "arch")),
        "OST_Stairs" | "OST_Ramps" | "OST_StairsRailing" => Some(([172, 182, 196], 1.0, "arch")),
        _ => None,
    }
}

pub(crate) fn infer_color_and_opacity(el: &Value, kind: &str) -> ([u8; 3], f32, &'static str) {
    let (mut rgb, mut opacity, mut discipline) = kind_style(kind);
    if matches!(kind, "direct_shape" | "component_family") {
        if let Some((b_rgb, b_op, b_disc)) = direct_shape_bim_style(el) {
            rgb = b_rgb;
            opacity = b_op;
            discipline = b_disc;
        }
    }
    let hay = format!(
        "{} {} {} {} {}",
        el.get("type_name").and_then(Value::as_str).unwrap_or(""),
        el.get("family_name").and_then(Value::as_str).unwrap_or(""),
        el.get("name").and_then(Value::as_str).unwrap_or(""),
        el.get("material").and_then(Value::as_str).unwrap_or(""),
        el.get("sync_key").and_then(Value::as_str).unwrap_or("")
    )
    .to_lowercase();

    let has_token = |tok: &str| {
        hay.split(|c: char| !c.is_alphanumeric())
            .any(|w| w == tok)
    };
    if hay.contains("glass") || hay.contains("glaz") || hay.contains("стекл") {
        rgb = [132, 206, 238];
        opacity = 0.42;
        if el
            .get("extensions")
            .and_then(|x| x.get("ifc"))
            .and_then(|i| i.get("class"))
            .and_then(Value::as_str)
            == Some("IfcPlate")
        {
            discipline = "arch";
        }
    } else if has_token("tree")
        || has_token("trees")
        || has_token("plant")
        || has_token("planting")
        || has_token("foliage")
        || has_token("shrub")
        || has_token("hedge")
    {
        rgb = [148, 166, 138];
        opacity = 1.0;
    }

    if let Some(arr) = el.get("color_rgb").and_then(Value::as_array) {
        if arr.len() >= 3 {
            rgb = [
                arr[0].as_u64().unwrap_or(rgb[0] as u64).min(255) as u8,
                arr[1].as_u64().unwrap_or(rgb[1] as u64).min(255) as u8,
                arr[2].as_u64().unwrap_or(rgb[2] as u64).min(255) as u8,
            ];
        }
    }
    if let Some(op) = el.get("opacity").and_then(Value::as_f64) {
        opacity = (op as f32).clamp(0.05, 1.0);
    }
    (rgb, opacity, discipline)
}

/// Build a closed `segments`-sided cylinder in mm along segment `p0 -> p1`.
pub(crate) fn cylinder_along_segment_3d_pub(
    p0: [f64; 3],
    p1: [f64; 3],
    radius: f64,
    segments: usize,
) -> Option<RawMesh> {
    cylinder_along_segment_3d(p0, p1, radius, segments)
}

fn cylinder_along_segment_3d(
    p0: [f64; 3],
    p1: [f64; 3],
    radius: f64,
    segments: usize,
) -> Option<RawMesh> {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let dz = p1[2] - p0[2];
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    if len < 1e-3 || radius <= 1e-3 || segments < 6 {
        return None;
    }
    let d = [dx / len, dy / len, dz / len];
    let ref_v = if d[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    // u = normalize(ref x d)
    let ux = ref_v[1] * d[2] - ref_v[2] * d[1];
    let uy = ref_v[2] * d[0] - ref_v[0] * d[2];
    let uz = ref_v[0] * d[1] - ref_v[1] * d[0];
    let u_len = (ux * ux + uy * uy + uz * uz).sqrt();
    if u_len < 1e-9 {
        return None;
    }
    let u = [ux / u_len, uy / u_len, uz / u_len];
    let v = [
        d[1] * u[2] - d[2] * u[1],
        d[2] * u[0] - d[0] * u[2],
        d[0] * u[1] - d[1] * u[0],
    ];

    let mut verts = Vec::with_capacity(segments * 2 + 2);
    for i in 0..segments {
        let ang = (std::f64::consts::TAU * i as f64) / segments as f64;
        let (sa, ca) = ang.sin_cos();
        let ox = (u[0] * ca + v[0] * sa) * radius;
        let oy = (u[1] * ca + v[1] * sa) * radius;
        let oz = (u[2] * ca + v[2] * sa) * radius;
        verts.push([p0[0] + ox, p0[1] + oy, p0[2] + oz]);
    }
    for i in 0..segments {
        let ang = (std::f64::consts::TAU * i as f64) / segments as f64;
        let (sa, ca) = ang.sin_cos();
        let ox = (u[0] * ca + v[0] * sa) * radius;
        let oy = (u[1] * ca + v[1] * sa) * radius;
        let oz = (u[2] * ca + v[2] * sa) * radius;
        verts.push([p1[0] + ox, p1[1] + oy, p1[2] + oz]);
    }
    let c0 = verts.len() as u32;
    verts.push(p0);
    let c1 = verts.len() as u32;
    verts.push(p1);

    let mut indices = Vec::with_capacity(segments * 4);
    for i in 0..segments {
        let j = (i + 1) % segments;
        let a0 = i as u32;
        let b0 = j as u32;
        let a1 = (segments + i) as u32;
        let b1 = (segments + j) as u32;
        indices.push([a0, b0, b1]);
        indices.push([a0, b1, a1]);
        indices.push([c0, b0, a0]);
        indices.push([c1, a1, b1]);
    }
    Some((verts, indices))
}

/// Shorten a segment at both ends (see [`INSULATION_END_INSET_MM`]), by at most 10% per end.
fn inset_segment_ends(p0: [f64; 3], p1: [f64; 3], inset: f64) -> ([f64; 3], [f64; 3]) {
    let d = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len < 1e-3 {
        return (p0, p1);
    }
    let t = (inset / len).min(0.1);
    (
        [p0[0] + d[0] * t, p0[1] + d[1] * t, p0[2] + d[2] * t],
        [p1[0] - d[0] * t, p1[1] - d[1] * t, p1[2] - d[2] * t],
    )
}

/// Re-wind every closed shell of a mesh so its triangles face outward.
///
/// Needed for geometry whose winding comes from outside the parametric generators (inline IR
/// meshes, baked family meshes, adaptive slabs). Open or non-orientable patches have no defined
/// outside and keep their authored winding. A shell nested in an oppositely wound one is a cavity
/// and stays facing into the void.
pub(crate) fn orient_closed_shells_outward(mesh: &mut RawMesh) {
    struct Shell {
        tris: Vec<(usize, bool)>,
        authored_volume: f64,
        volume: f64,
        min: [f64; 3],
        max: [f64; 3],
    }

    let (verts, tris) = mesh;
    let n_verts = verts.len();
    if tris.iter().flatten().any(|&i| i as usize >= n_verts)
        || verts.iter().flatten().any(|c| !c.is_finite())
    {
        return;
    }

    // Weld coincident positions (0.01 mm) so flat-shaded split vertices still share edges.
    let mut weld: HashMap<[i64; 3], u32> = HashMap::with_capacity(n_verts);
    let mut welded: Vec<u32> = Vec::with_capacity(n_verts);
    for v in verts.iter() {
        let next = weld.len() as u32;
        let key = v.map(|c| (c * 100.0).round() as i64);
        welded.push(*weld.entry(key).or_insert(next));
    }
    let corners: Vec<[u32; 3]> = tris.iter().map(|t| t.map(|i| welded[i as usize])).collect();
    let is_degenerate = |c: &[u32; 3]| c[0] == c[1] || c[1] == c[2] || c[0] == c[2];

    // Undirected edge -> (triangle, runs low->high)
    let mut edges: HashMap<(u32, u32), Vec<(usize, bool)>> = HashMap::with_capacity(tris.len() * 2);
    for (t, c) in corners.iter().enumerate() {
        if is_degenerate(c) {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (c[k], c[(k + 1) % 3]);
            edges.entry((a.min(b), a.max(b))).or_default().push((t, a < b));
        }
    }

    let signed_volume = |t: [u32; 3], o: [f64; 3]| -> f64 {
        let [a, b, c] = t.map(|i| {
            let v = verts[i as usize];
            [v[0] - o[0], v[1] - o[1], v[2] - o[2]]
        });
        (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            / 6.0
    };

    let mut seen = vec![false; tris.len()];
    let mut shells: Vec<Shell> = Vec::new();
    for seed in 0..tris.len() {
        if seen[seed] || is_degenerate(&corners[seed]) {
            continue;
        }
        // Flood across 2-manifold edges, flipping neighbours that disagree with the seed.
        seen[seed] = true;
        let mut patch = vec![(seed, false)];
        let mut balance: BTreeMap<(u32, u32), i32> = BTreeMap::new();
        let mut cursor = 0;
        while cursor < patch.len() {
            let (t, flip) = patch[cursor];
            cursor += 1;
            let c = corners[t];
            for k in 0..3 {
                let (a, b) = (c[k], c[(k + 1) % 3]);
                let key = (a.min(b), a.max(b));
                *balance.entry(key).or_default() += if (a < b) != flip { 1 } else { -1 };
                if let [x, y] = edges[&key][..] {
                    let other = if x.0 == t { y } else { x };
                    if !seen[other.0] {
                        seen[other.0] = true;
                        patch.push((other.0, flip ^ (other.1 == (a < b))));
                    }
                }
            }
        }
        if balance.values().any(|&n| n != 0) {
            continue;
        }

        let origin = verts[tris[seed][0] as usize];
        let mut shell = Shell {
            tris: patch,
            authored_volume: 0.0,
            volume: 0.0,
            min: origin,
            max: origin,
        };
        for &(t, flip) in &shell.tris {
            let v = signed_volume(tris[t], origin);
            shell.authored_volume += v;
            shell.volume += if flip { -v } else { v };
            for i in tris[t] {
                let p = verts[i as usize];
                for (k, &c) in p.iter().enumerate() {
                    shell.min[k] = shell.min[k].min(c);
                    shell.max[k] = shell.max[k].max(c);
                }
            }
        }
        if shell.volume.abs() > 1e-6 {
            shells.push(shell);
        }
    }

    for s in &shells {
        let is_cavity = shells.iter().any(|o| {
            o.authored_volume * s.authored_volume < 0.0
                && (0..3).all(|k| o.min[k] < s.min[k] && o.max[k] > s.max[k])
        });
        let invert = (s.volume > 0.0) == is_cavity;
        for &(t, flip) in &s.tris {
            if flip != invert {
                tris[t].swap(1, 2);
            }
        }
    }
}

pub(crate) fn build_element_meshes(
    idx: usize,
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    hosted_openings: &HashMap<String, Vec<Vec<[f64; 2]>>>,
    v03_ctx: &IrV03Context,
    prebuilt: Option<&PrebuiltMeshMap>,
) -> Option<ElementBuildOutput> {
    let defs = geometry_defaults();
    let kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    if kind == "level" || kind == "grid" || kind == "opening" {
        return None;
    }

    let sync_key = el
        .get("sync_key")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("el_{}", idx));
    let name = el
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&sync_key)
        .to_string();
    let level = el
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let lvl_z = level_z.get(&level.to_lowercase()).copied().unwrap_or(0.0);
    let type_name = el
        .get("type_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let family_name = el
        .get("family_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let material = el
        .get("material")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let (mut color_rgb, mut opacity, discipline) = infer_color_and_opacity(el, &kind);
    let mut effective_material = material.clone();
    if !effective_material.is_empty() {
        if let Some((mrgb, mop)) = v03_ctx.lookup_material(&effective_material) {
            if el.get("color_rgb").is_none() {
                color_rgb = mrgb;
            }
            if el.get("opacity").is_none() {
                opacity = mop;
            }
        }
    } else if let Some((_, Some(ext_mat))) = v03_ctx.lookup_system_type(&kind, &type_name) {
        effective_material = ext_mat.to_string();
        if let Some((mrgb, mop)) = v03_ctx.lookup_material(ext_mat) {
            if el.get("color_rgb").is_none() {
                color_rgb = mrgb;
            }
            if el.get("opacity").is_none() {
                opacity = mop;
            }
        }
    }
    let solid_rgba = [
        color_rgb[0] as f32 / 255.0,
        color_rgb[1] as f32 / 255.0,
        color_rgb[2] as f32 / 255.0,
        opacity,
    ];
    let insul_rgba = [
        (color_rgb[0].saturating_add(45)) as f32 / 255.0,
        (color_rgb[1].saturating_add(45)) as f32 / 255.0,
        (color_rgb[2].saturating_add(45)) as f32 / 255.0,
        opacity.min(0.30),
    ];

    let mut parts: Vec<(RawMesh, u32, [f32; 4])> = Vec::new();

    match kind.as_str() {
        "wall" => {
            let wall_thick = resolve_wall_thickness_with_source(
                el,
                scale,
                Some(&v03_ctx.system_types_mm),
                None,
            )
            .mm;
            let sk_lower = sync_key.trim().to_lowercase();
            let curtain = v03_ctx
                .host_walls
                .get(&sk_lower)
                .filter(|hw| hw.arc.is_none() && hw.profile.is_none())
                .and_then(|hw| Some((hw, crate::curtain::curtain_parts(el, &v03_ctx.curtain, scale)?)));
            if let Some((hw, boxes)) = curtain {
                for part in boxes {
                    let rgba = part
                        .material
                        .as_deref()
                        .and_then(|m| v03_ctx.lookup_material(m))
                        .map(|(c, op)| [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, op])
                        .unwrap_or(if part.is_panel {
                            solid_rgba
                        } else {
                            [solid_rgba[0], solid_rgba[1], solid_rgba[2], 1.0]
                        });
                    parts.push((part.mesh(hw.p0, hw.dir_xy), ROLE_SOLID, rgba));
                }
            } else if let Some(hw) = v03_ctx.host_walls.get(&sk_lower) {
                for m in build_plain_wall_meshes(&sk_lower, hw, v03_ctx) {
                    parts.push((m, ROLE_SOLID, solid_rgba));
                }
            } else if let Some(prof) = el
                .get("profile")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
                .and_then(|segs| parse_wall_profile_2d(segs, el.get("curve"), scale))
            {
                if let Some(m) = extrude_wall_profile_mesh(&prof, wall_thick, &[]) {
                    parts.push((m, ROLE_SOLID, solid_rgba));
                }
            } else if let Some(curve) = el.get("curve") {
                if let Some((mut p0, mut p1)) = parse_curve_endpoints(curve, scale) {
                    let base_off =
                        el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                    let has_lvl =
                        !level.is_empty() && level_z.contains_key(&level.to_lowercase());
                    if has_lvl {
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
                    let h = resolve_constrained_height_mm(
                        el,
                        p0[2],
                        level_z,
                        scale,
                        defs.wall_default_height_mm,
                    );
                    if let Some(m) = wall_curve_mesh(curve, p0, p1, scale, wall_thick, 0.0, h) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                }
            }
        }
        "floor" | "roof" | "ceiling" | "toposolid" => {
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let (pts_xy, first_z) = extract_curve_loop_xy(bnd, scale);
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
                if let Some(extra) = hosted_openings.get(&sync_key.to_lowercase()) {
                    holes_xy.extend(extra.iter().cloned());
                }
                let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                let z_top = if !level.is_empty() && level_z.contains_key(&level.to_lowercase()) {
                    lvl_z + off
                } else {
                    first_z.unwrap_or(0.0) + off
                };
                let thick = resolve_slab_thickness_with_source(
                    el,
                    &kind,
                    scale,
                    Some(&v03_ctx.system_types_mm),
                    None,
                )
                .mm;
                let mesh_opt = if kind == "toposolid" {
                    crate::toposolid::build_toposolid_mesh(&pts_xy, &holes_xy, el, scale, z_top, thick)
                } else if kind == "roof" {
                    crate::roof::build_roof_mesh_from_ir(el, &holes_xy, scale, z_top, thick)
                } else {
                    extruded_polygon_prism_with_holes(&pts_xy, &holes_xy, z_top - thick, z_top)
                };
                if let Some(m) = mesh_opt {
                    parts.push((m, ROLE_SOLID, solid_rgba));
                }
            }
        }
        "property_line" => {
            if let Some(m) = crate::property_line::build_property_line_mesh(el, scale) {
                parts.push((m, ROLE_SOLID, solid_rgba));
            }
        }
        "room_separator" => {
            if let Some(m) = crate::room_separator::build_room_separator_mesh(el, scale, level_z) {
                parts.push((m, ROLE_SOLID, solid_rgba));
            }
        }
        "column" => {
            if let Some(bp) = el.get("base_point").and_then(|p| parse_pt3(p, scale)) {
                let z0 = if bp[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                    lvl_z
                } else {
                    bp[2]
                };
                let h = resolve_constrained_height_mm(
                    el,
                    z0,
                    level_z,
                    scale,
                    defs.column_default_height_mm,
                );
                let (col_w, col_d) = resolve_column_dims_mm(el, scale, None);
                if let Some(m) = column_prism(el, bp, col_w, col_d, z0, h) {
                    parts.push((m, ROLE_SOLID, solid_rgba));
                }
            }
        }
        "beam" => {
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let (beam_w, beam_d) = resolve_beam_dims_mm(el, scale, None);
                    if let Some(m) = box_prism_along_segment(p0, p1, beam_w, -beam_d, 0.0) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                }
            }
        }
        "stair" => {
            if let Some(m) = build_stair_mesh(el, scale, level_z) {
                parts.push((m, ROLE_SOLID, solid_rgba));
            }
        }
        "ramp" => {
            if let Some(m) = build_ramp_mesh(el, scale, level_z) {
                parts.push((m, ROLE_SOLID, solid_rgba));
            }
        }
        "railing" => {
            parts.extend(build_railing_parts_v03(
                el, scale, level_z, v03_ctx, solid_rgba, &mut color_rgb, &mut opacity, &mut effective_material,
            ));
        }
        "pipe" => {
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let diam = positive_f64(el.get("diameter_mm")).unwrap_or(defs.pipe_diameter_mm);
                    let ins = non_neg_f64(el.get("insulation_mm")).unwrap_or(0.0);
                    if let Some(m) = cylinder_along_segment_3d(p0, p1, diam * 0.5, 12) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                    if ins > 1.0 {
                        let (i0, i1) = inset_segment_ends(p0, p1, INSULATION_END_INSET_MM);
                        if let Some(im) =
                            cylinder_along_segment_3d(i0, i1, diam * 0.5 + ins, 12)
                        {
                            parts.push((im, ROLE_INSULATION, insul_rgba));
                        }
                    }
                }
            }
        }
        "duct" => {
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let shape = el
                        .get("shape")
                        .and_then(Value::as_str)
                        .unwrap_or("rectangular");
                    let ins = non_neg_f64(el.get("insulation_mm")).unwrap_or(0.0);
                    let (i0, i1) = inset_segment_ends(p0, p1, INSULATION_END_INSET_MM);
                    if shape.eq_ignore_ascii_case("round") {
                        let d =
                            positive_f64(el.get("diameter_mm")).unwrap_or(defs.duct_diameter_mm);
                        if let Some(m) = cylinder_along_segment_3d(p0, p1, d * 0.5, 12) {
                            parts.push((m, ROLE_SOLID, solid_rgba));
                        }
                        if ins > 1.0 {
                            if let Some(im) =
                                cylinder_along_segment_3d(i0, i1, d * 0.5 + ins, 12)
                            {
                                parts.push((im, ROLE_INSULATION, insul_rgba));
                            }
                        }
                    } else {
                        let bw = positive_f64(el.get("width_mm")).unwrap_or(defs.duct_width_mm);
                        let bh = positive_f64(el.get("height_mm")).unwrap_or(defs.duct_height_mm);
                        if let Some(m) = oriented_prism_along_segment_3d(p0, p1, bw, bh) {
                            parts.push((m, ROLE_SOLID, solid_rgba));
                        }
                        if ins > 1.0 {
                            if let Some(im) = oriented_prism_along_segment_3d(
                                i0,
                                i1,
                                bw + 2.0 * ins,
                                bh + 2.0 * ins,
                            ) {
                                parts.push((im, ROLE_INSULATION, insul_rgba));
                            }
                        }
                    }
                }
            }
        }
        "cable_tray" => {
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let w = positive_f64(el.get("width_mm")).unwrap_or(defs.cable_tray_width_mm);
                    let h = positive_f64(el.get("height_mm")).unwrap_or(defs.cable_tray_height_mm);
                    if let Some(m) = oriented_prism_along_segment_3d(p0, p1, w, h) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                }
            }
        }
        "conduit" => {
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let d =
                        positive_f64(el.get("diameter_mm")).unwrap_or(defs.conduit_diameter_mm);
                    if let Some(m) = cylinder_along_segment_3d(p0, p1, d * 0.5, 10) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                }
            }
        }
        "mep_equipment" => {
            if let Some(loc) = el.get("location").and_then(|p| parse_pt3(p, scale)) {
                let w = positive_f64(el.get("width_mm")).unwrap_or(defs.mep_equipment_size_mm[0]);
                let d = positive_f64(el.get("depth_mm")).unwrap_or(defs.mep_equipment_size_mm[1]);
                let h = positive_f64(el.get("height_mm")).unwrap_or(defs.mep_equipment_size_mm[2]);
                let hw = w * 0.5;
                let hd = d * 0.5;
                let z0 = if loc[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                    lvl_z
                } else {
                    loc[2]
                };
                parts.push((
                    axis_box(
                        [loc[0] - hw, loc[1] - hd, z0],
                        [loc[0] + hw, loc[1] + hd, z0 + h],
                    ),
                    ROLE_SOLID,
                    solid_rgba,
                ));
            }
        }
        "direct_shape" | "component_family" => {
            if let Some(pg) = prebuilt.and_then(|map| map.get(&sync_key)) {
                for p in &pg.parts {
                    parts.push((
                        p.mesh.clone(),
                        ROLE_SOLID,
                        p.color_rgba.unwrap_or(solid_rgba),
                    ));
                }
            } else if let Some(mp) = parse_inline_mesh_parts(el, scale) {
                for p in mp {
                    parts.push((p.mesh, ROLE_SOLID, p.color_rgba.unwrap_or(solid_rgba)));
                }
            } else if let Some(m) = resolve_element_mesh(el, scale) {
                parts.push((m, ROLE_SOLID, solid_rgba));
            }
        }
        "family_instance" | "door" | "window" => {
            let v03_parts =
                build_family_instance_v03_parts(el, v03_ctx, scale, lvl_z, solid_rgba);
            if !v03_parts.is_empty() {
                let first_c = v03_parts[0].2;
                color_rgb = [
                    (first_c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (first_c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (first_c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                ];
                opacity = first_c[3];
                parts.extend(v03_parts);
            } else if let Some(loc) = el.get("location").and_then(|p| parse_pt3(p, scale)) {
                let w = positive_f64(el.get("width_mm")).unwrap_or(if kind == "door" {
                    900.0
                } else if kind == "window" {
                    1200.0
                } else {
                    500.0
                });
                let d = positive_f64(el.get("depth_mm"))
                    .or_else(|| positive_f64(el.get("thickness_mm")))
                    .unwrap_or(if kind == "family_instance" {
                        500.0
                    } else {
                        160.0
                    });
                let h = positive_f64(el.get("height_mm")).unwrap_or(if kind == "door" {
                    2100.0
                } else if kind == "window" {
                    1400.0
                } else {
                    500.0
                });
                parts.push((
                    axis_box(
                        [loc[0] - w * 0.5, loc[1] - d * 0.5, loc[2]],
                        [loc[0] + w * 0.5, loc[1] + d * 0.5, loc[2] + h],
                    ),
                    ROLE_SOLID,
                    solid_rgba,
                ));
            }
        }
        "room" | "area" => {
            let default_h_mm = if kind == "room" { 2800.0 } else { 2400.0 };
            // Viewport visualization bounds for non-solid spatial volumes (keeps rooms/areas pickable).
            let h_mm = positive_f64(el.get("height"))
                .map(|h| (h * scale).clamp(50.0, 20000.0))
                .unwrap_or(default_h_mm);
            // Keep rooms/areas in the crisp opaque GPU batch; the viewer hides them by default
            // and reveals them cleanly when highlighted by a metric, isolated, or selected.
            opacity = 0.92;
            let space_rgba = [
                color_rgb[0] as f32 / 255.0,
                color_rgb[1] as f32 / 255.0,
                color_rgb[2] as f32 / 255.0,
                opacity,
            ];
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let (outer, bnd_z_mm) = extract_curve_loop_xy(bnd, scale);
                let z0_mm = bnd_z_mm.unwrap_or(lvl_z);
                let mut holes: Vec<Vec<[f64; 2]>> = Vec::new();
                if let Some(ops) = el.get("openings").and_then(Value::as_array) {
                    for op in ops {
                        let segs = op
                            .as_array()
                            .or_else(|| op.get("boundary").and_then(Value::as_array));
                        if let Some(s) = segs {
                            let (h, _) = extract_curve_loop_xy(s, scale);
                            if h.len() >= 3 {
                                holes.push(h);
                            }
                        }
                    }
                }
                if outer.len() >= 3 {
                    if let Some(m) =
                        extruded_polygon_prism_with_holes(&outer, &holes, z0_mm, z0_mm + h_mm)
                    {
                        parts.push((m, ROLE_SOLID, space_rgba));
                    }
                }
            } else if let Some(loc) = el.get("location").and_then(|p| parse_pt3(p, scale)) {
                parts.push((
                    axis_box(
                        [loc[0] - 400.0, loc[1] - 400.0, loc[2]],
                        [loc[0] + 400.0, loc[1] + 400.0, loc[2] + 800.0],
                    ),
                    ROLE_SOLID,
                    space_rgba,
                ));
            }
        }
        _ => {}
    }

    if parts.is_empty() {
        return None;
    }
    if matches!(
        kind.as_str(),
        "direct_shape" | "component_family" | "family_instance" | "door" | "window" | "room" | "area"
    ) {
        for (mesh, _, _) in &mut parts {
            orient_closed_shells_outward(mesh);
        }
    }

    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut has_valid = false;
    for (raw, _, _) in &parts {
        if raw.0.len() < 3 || raw.1.is_empty() {
            continue;
        }
        for v in &raw.0 {
            if v[0].is_finite() && v[1].is_finite() && v[2].is_finite() {
                has_valid = true;
                for k in 0..3 {
                    let vm = v[k] * 0.001;
                    if vm < mn[k] {
                        mn[k] = vm;
                    }
                    if vm > mx[k] {
                        mx[k] = vm;
                    }
                }
            }
        }
    }
    if !has_valid {
        return None;
    }

    Some(ElementBuildOutput {
        sync_key,
        kind,
        discipline: discipline.to_string(),
        level,
        name,
        type_name,
        family_name,
        material: effective_material,
        color_rgb,
        opacity,
        parts,
        aabb_min_m: mn,
        aabb_max_m: mx,
    })
}

/// Convert `RawMesh` (in mm) to origin-rebased meters (`f32`) with crease-split normals.
fn compile_crease_mesh(
    raw: &RawMesh,
    origin_m: [f64; 3],
    y_up: bool,
    crease_deg: f32,
) -> Option<(Vec<f32>, Vec<f32>, Vec<u32>)> {
    let (verts_mm, raw_tris) = raw;
    let n_verts = verts_mm.len();
    if n_verts < 3 || raw_tris.is_empty() {
        return None;
    }

    // Filter valid triangles & convert vertices in f64 (subtracting origin_m before f32 cast!)
    let mut v_local: Vec<[f32; 3]> = Vec::with_capacity(n_verts);
    for v in verts_mm {
        let rx = (v[0] * 0.001 - origin_m[0]) as f32;
        let ry = (v[1] * 0.001 - origin_m[1]) as f32;
        let rz = (v[2] * 0.001 - origin_m[2]) as f32;
        if !rx.is_finite() || !ry.is_finite() || !rz.is_finite() {
            return None;
        }
        if y_up {
            v_local.push([rx, rz, -ry]);
        } else {
            v_local.push([rx, ry, rz]);
        }
    }

    let n_v_u32 = n_verts as u32;
    let tris: Vec<[u32; 3]> = raw_tris
        .iter()
        .copied()
        .filter(|t| {
            t[0] < n_v_u32
                && t[1] < n_v_u32
                && t[2] < n_v_u32
                && t[0] != t[1]
                && t[1] != t[2]
                && t[0] != t[2]
        })
        .collect();
    if tris.is_empty() {
        return None;
    }

    let n_tris = tris.len();
    let mut face_weighted: Vec<[f32; 3]> = Vec::with_capacity(n_tris);
    let mut face_unit: Vec<[f32; 3]> = Vec::with_capacity(n_tris);
    let mut v_tris: Vec<Vec<usize>> = vec![Vec::new(); n_verts];

    for (t_idx, &[i0, i1, i2]) in tris.iter().enumerate() {
        let a = v_local[i0 as usize];
        let b = v_local[i1 as usize];
        let c = v_local[i2 as usize];
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let nx = ab[1] * ac[2] - ab[2] * ac[1];
        let ny = ab[2] * ac[0] - ab[0] * ac[2];
        let nz = ab[0] * ac[1] - ab[1] * ac[0];
        let len = (nx * nx + ny * ny + nz * nz).sqrt();
        face_weighted.push([nx, ny, nz]);
        if len > 1e-12 {
            face_unit.push([nx / len, ny / len, nz / len]);
        } else {
            face_unit.push([0.0, 0.0, 1.0]);
        }
        v_tris[i0 as usize].push(t_idx);
        v_tris[i1 as usize].push(t_idx);
        v_tris[i2 as usize].push(t_idx);
    }

    let cos_thresh = crease_deg.to_radians().cos();
    let mut has_crease = false;
    'outer: for list in &v_tris {
        if list.len() <= 1 {
            continue;
        }
        let n0 = face_unit[list[0]];
        for &tk in &list[1..] {
            let nk = face_unit[tk];
            if n0[0] * nk[0] + n0[1] * nk[1] + n0[2] * nk[2] < cos_thresh {
                has_crease = true;
                break 'outer;
            }
        }
    }

    if !has_crease {
        // Fast path: keep original indexed vertices and accumulate smooth vertex normals
        let mut positions = Vec::with_capacity(n_verts * 3);
        let mut normals = Vec::with_capacity(n_verts * 3);
        for (vi, p) in v_local.iter().enumerate() {
            positions.extend_from_slice(p);
            let mut sx = 0.0_f32;
            let mut sy = 0.0_f32;
            let mut sz = 0.0_f32;
            for &ti in &v_tris[vi] {
                let fw = face_weighted[ti];
                sx += fw[0];
                sy += fw[1];
                sz += fw[2];
            }
            let slen = (sx * sx + sy * sy + sz * sz).sqrt();
            if slen > 1e-12 {
                normals.extend_from_slice(&[sx / slen, sy / slen, sz / slen]);
            } else {
                normals.extend_from_slice(&[0.0, 0.0, 1.0]);
            }
        }
        let mut indices = Vec::with_capacity(n_tris * 3);
        for t in tris {
            indices.extend_from_slice(&t);
        }
        return Some((positions, normals, indices));
    }

    // Crease-split path: emit crisp per-corner normals and deduplicate identical (vi, normal) pairs
    // within this mesh so flat quads stay at 4 vertices instead of 6!
    let mut positions = Vec::with_capacity(n_tris * 9);
    let mut normals = Vec::with_capacity(n_tris * 9);
    let mut indices = Vec::with_capacity(n_tris * 3);
    let mut corner_map: HashMap<(u32, i32, i32, i32), u32> = HashMap::with_capacity(n_verts * 3);

    for (t_idx, &[i0, i1, i2]) in tris.iter().enumerate() {
        let u_n = face_unit[t_idx];
        for vi in [i0, i1, i2] {
            let mut sx = 0.0_f32;
            let mut sy = 0.0_f32;
            let mut sz = 0.0_f32;
            for &tk in &v_tris[vi as usize] {
                let nk = face_unit[tk];
                if u_n[0] * nk[0] + u_n[1] * nk[1] + u_n[2] * nk[2] >= cos_thresh {
                    let fw = face_weighted[tk];
                    sx += fw[0];
                    sy += fw[1];
                    sz += fw[2];
                }
            }
            let slen = (sx * sx + sy * sy + sz * sz).sqrt();
            let n = if slen > 1e-12 {
                [sx / slen, sy / slen, sz / slen]
            } else {
                u_n
            };
            let qkey = (
                vi,
                (n[0] * 1000.0).round() as i32,
                (n[1] * 1000.0).round() as i32,
                (n[2] * 1000.0).round() as i32,
            );
            let out_idx = *corner_map.entry(qkey).or_insert_with(|| {
                let next = (positions.len() / 3) as u32;
                positions.extend_from_slice(&v_local[vi as usize]);
                normals.extend_from_slice(&n);
                next
            });
            indices.push(out_idx);
        }
    }

    Some((positions, normals, indices))
}

/// Compile a Scene/BIM IR v0.1/v0.2 document into a `BPV1` binary buffer + stats.
pub fn pack_ir_to_bpv1(doc: &Value, opts: &PackOptions) -> Result<(Vec<u8>, PackStats), CliError> {
    pack_ir_to_bpv1_with_prebuilt(doc, None, opts)
}

/// Compile a Scene/BIM IR document into a `BPV1` binary buffer + stats, reading typed multi-part
/// meshes from `prebuilt` when available instead of parsing inline JSON vertex arrays.
pub fn pack_ir_to_bpv1_with_prebuilt(
    doc: &Value,
    prebuilt: Option<&PrebuiltMeshMap>,
    opts: &PackOptions,
) -> Result<(Vec<u8>, PackStats), CliError> {
    let t0 = Instant::now();
    let units = doc.get("units").and_then(Value::as_str).unwrap_or("mm");
    let scale = if units.eq_ignore_ascii_case("m") {
        1000.0
    } else {
        1.0
    };
    let elements = doc
        .get("elements")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            CliError::new(
                EXIT_INPUT_ERROR,
                "INVALID_IR",
                "Scene/BIM IR JSON is missing top-level 'elements' array.",
            )
        })?;

    let mut level_z: HashMap<String, f64> = HashMap::new();
    let mut hosted_openings: HashMap<String, Vec<Vec<[f64; 2]>>> = HashMap::new();
    for el in elements {
        let kind_str = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind_str.eq_ignore_ascii_case("level") {
            let z = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(n) = el.get("name").and_then(Value::as_str) {
                level_z.insert(n.to_lowercase(), z);
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                level_z.insert(sk.to_lowercase(), z);
            }
        } else if kind_str.eq_ignore_ascii_case("opening") {
            if let (Some(host_sk), Some(bnd)) = (
                el.get("host_sync_key").and_then(Value::as_str),
                el.get("boundary").and_then(Value::as_array),
            ) {
                let (h_pts, _) = extract_curve_loop_xy(bnd, scale);
                if h_pts.len() >= 3 {
                    hosted_openings
                        .entry(host_sk.to_lowercase())
                        .or_default()
                        .push(h_pts);
                }
            }
        }
    }

    let v03_ctx = IrV03Context::from_doc(doc, scale, &level_z);

    // Stage 1: Parallel IR -> RawMesh extraction across all CPU cores (with optional rigid transform in f64)
    let apply_xform = has_rigid_transform(opts.offset_mm, opts.rotation_deg);
    let offset_mm = opts.offset_mm;
    let rotation_deg = opts.rotation_deg;
    let section_plane = opts.section_plane;
    let built: Vec<ElementBuildOutput> = elements
        .par_iter()
        .enumerate()
        .filter_map(|(i, el)| {
            let mut out = build_element_meshes(
                i,
                el,
                scale,
                &level_z,
                &hosted_openings,
                &v03_ctx,
                prebuilt,
            )?;
            if apply_xform {
                for (raw, _, _) in &mut out.parts {
                    transform_raw_mesh_mm(raw, offset_mm, rotation_deg);
                }
            }
            if let Some(plane) = section_plane {
                let mut clipped_parts = Vec::with_capacity(out.parts.len() * 2);
                for (raw, role, rgba) in out.parts {
                    let res = crate::section::clip_and_cap_mesh(&raw, plane);
                    if let Some(body) = res.body {
                        clipped_parts.push((body, role, rgba));
                    }
                    if let Some(cap) = res.cap {
                        clipped_parts.push((cap, role, crate::section::section_cap_rgba(rgba)));
                    }
                }
                if clipped_parts.is_empty() {
                    return None;
                }
                out.parts = clipped_parts;
            }
            if apply_xform || section_plane.is_some() {
                let mut mn = [f64::INFINITY; 3];
                let mut mx = [f64::NEG_INFINITY; 3];
                for (raw, _, _) in &out.parts {
                    for v in &raw.0 {
                        if v[0].is_finite() && v[1].is_finite() && v[2].is_finite() {
                            for k in 0..3 {
                                let vm = v[k] * 0.001;
                                mn[k] = mn[k].min(vm);
                                mx[k] = mx[k].max(vm);
                            }
                        }
                    }
                }
                if mn[0].is_finite() {
                    out.aabb_min_m = mn;
                    out.aabb_max_m = mx;
                }
            }
            Some(out)
        })
        .collect();

    // Compute world-space AABB in f64 meters
    let mut bbox_min = [f64::INFINITY; 3];
    let mut bbox_max = [f64::NEG_INFINITY; 3];
    for item in &built {
        for k in 0..3 {
            if item.aabb_min_m[k] < bbox_min[k] {
                bbox_min[k] = item.aabb_min_m[k];
            }
            if item.aabb_max_m[k] > bbox_max[k] {
                bbox_max[k] = item.aabb_max_m[k];
            }
        }
    }
    if built.is_empty() {
        bbox_min = [0.0, 0.0, 0.0];
        bbox_max = [0.0, 0.0, 0.0];
    }

    let centroid = [
        (bbox_min[0] + bbox_max[0]) * 0.5,
        (bbox_min[1] + bbox_max[1]) * 0.5,
        (bbox_min[2] + bbox_max[2]) * 0.5,
    ];
    let (origin_m, origin_rebased) = if let Some(ov) = opts.origin_override_m {
        let rebased = opts.force_rebase
            || ov[0].abs() > 1e-9
            || ov[1].abs() > 1e-9
            || ov[2].abs() > 1e-9;
        (ov, rebased)
    } else {
        let max_abs = centroid[0]
            .abs()
            .max(centroid[1].abs())
            .max(centroid[2].abs());
        let rebased = !opts.no_rebase && (opts.force_rebase || max_abs > AUTO_REBASE_THRESHOLD_M);
        (
            if rebased { centroid } else { [0.0, 0.0, 0.0] },
            rebased,
        )
    };

    // Stage 2: Parallel crease-split normal compilation + f64->f32 RTE origin rebasing
    let compiled_per_entity: Vec<(PackedEntityMeta, Vec<PackedMeshChunk>)> = built
        .par_iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let express_id = (idx as u32) + 1;
            let mut chunks = Vec::with_capacity(item.parts.len());
            for (raw, role_flags, color_rgba) in &item.parts {
                if let Some((positions, normals, indices)) =
                    compile_crease_mesh(raw, origin_m, opts.y_up, opts.crease_deg)
                {
                    chunks.push(PackedMeshChunk {
                        express_id,
                        role_flags: *role_flags,
                        color_rgba: *color_rgba,
                        positions,
                        normals,
                        indices,
                    });
                }
            }
            if chunks.is_empty() {
                return None;
            }
            let prefixed_key = prefix_sync_key(opts.key_prefix.as_deref(), &item.sync_key);
            let raw_sync_key = opts
                .key_prefix
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(|_| item.sync_key.clone());
            let meta = PackedEntityMeta {
                express_id,
                sync_key: prefixed_key,
                raw_sync_key,
                source_id: opts.source_id.clone(),
                source_label: opts.source_label.clone(),
                source_discipline: opts.source_discipline.clone(),
                kind: item.kind.clone(),
                discipline: item.discipline.clone(),
                level: item.level.clone(),
                name: item.name.clone(),
                type_name: item.type_name.clone(),
                family_name: item.family_name.clone(),
                material: item.material.clone(),
                color_rgb: item.color_rgb,
                opacity: item.opacity,
                bbox_m: PackedBBox {
                    min: item.aabb_min_m,
                    max: item.aabb_max_m,
                },
            };
            Some((meta, chunks))
        })
        .collect();

    let mut entities_meta: Vec<PackedEntityMeta> = Vec::with_capacity(compiled_per_entity.len());
    let mut chunks: Vec<PackedMeshChunk> = Vec::with_capacity(compiled_per_entity.len());
    let mut total_verts: usize = 0;
    let mut total_indices: usize = 0;

    for (meta, ent_chunks) in compiled_per_entity {
        entities_meta.push(meta);
        for c in ent_chunks {
            total_verts += c.positions.len() / 3;
            total_indices += c.indices.len();
            chunks.push(c);
        }
    }

    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
    let up_axis = if opts.y_up { "y" } else { "z" };
    let mesh_count = chunks.len();
    let total_tris = total_indices / 3;

    let meta_json = json!({
        "schema_version": "bpv1",
        "units": "m",
        "up_axis": up_axis,
        "origin_m": origin_m,
        "origin_rebased": origin_rebased,
        "source": doc.get("source").cloned().unwrap_or(Value::Null),
        "bbox_m": {
            "min": bbox_min,
            "max": bbox_max,
            "center": centroid,
            "size": [
                bbox_max[0] - bbox_min[0],
                bbox_max[1] - bbox_min[1],
                bbox_max[2] - bbox_min[2],
            ],
        },
        "stats": {
            "elements": entities_meta.len(),
            "meshes": mesh_count,
            "vertices": total_verts,
            "triangles": total_tris,
        },
        "entities": entities_meta,
    });
    let meta_bytes = serde_json::to_vec(&meta_json).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "BPV1_META_ENCODE_ERROR",
            format!("Failed encoding BPV1 metadata JSON: {}", e),
        )
    })?;
    let meta_pad = (4 - (meta_bytes.len() % 4)) % 4;

    let total_bytes = BPV1_HEADER_BYTES
        + mesh_count * BPV1_MESH_DESC_BYTES
        + total_verts * 3 * 4
        + total_verts * 3 * 4
        + total_indices * 4
        + meta_bytes.len()
        + meta_pad;

    let mut out = Vec::with_capacity(total_bytes);

    // --- Header (104 bytes) ---
    let mut flags = FLAG_HAS_NORMALS | FLAG_OUTWARD_ORIENTED;
    if origin_rebased {
        flags |= FLAG_ORIGIN_REBASED;
    }
    if opts.y_up {
        flags |= FLAG_Y_UP;
    }
    out.extend_from_slice(BPV1_MAGIC);
    out.extend_from_slice(&BPV1_VERSION.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(mesh_count as u32).to_le_bytes());
    out.extend_from_slice(&(total_verts as u32).to_le_bytes());
    out.extend_from_slice(&(total_indices as u32).to_le_bytes());
    out.extend_from_slice(&(meta_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    for v in origin_m {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in bbox_min {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in bbox_max {
        out.extend_from_slice(&v.to_le_bytes());
    }
    debug_assert_eq!(out.len(), BPV1_HEADER_BYTES);

    // --- Section 1: Mesh Descriptors (M * 44 bytes) ---
    let mut v_cursor: u32 = 0;
    let mut i_cursor: u32 = 0;
    for c in &chunks {
        let v_cnt = (c.positions.len() / 3) as u32;
        let i_cnt = c.indices.len() as u32;
        out.extend_from_slice(&c.express_id.to_le_bytes());
        out.extend_from_slice(&v_cursor.to_le_bytes());
        out.extend_from_slice(&v_cnt.to_le_bytes());
        out.extend_from_slice(&i_cursor.to_le_bytes());
        out.extend_from_slice(&i_cnt.to_le_bytes());
        for ch in c.color_rgba {
            out.extend_from_slice(&ch.to_le_bytes());
        }
        out.extend_from_slice(&c.role_flags.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        v_cursor += v_cnt;
        i_cursor += i_cnt;
    }

    // --- Section 2: Positions (V * 3 * f32) ---
    for c in &chunks {
        for &f in &c.positions {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }

    // --- Section 3: Normals (V * 3 * f32) ---
    for c in &chunks {
        for &f in &c.normals {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }

    // --- Section 4: Indices (I * u32, local 0..vertex_count) ---
    for c in &chunks {
        for &idx_u32 in &c.indices {
            out.extend_from_slice(&idx_u32.to_le_bytes());
        }
    }

    // --- Section 5: Metadata JSON (UTF-8 + 0..3 pad bytes) ---
    out.extend_from_slice(&meta_bytes);
    out.resize(out.len() + meta_pad, 0);

    let stats = PackStats {
        elements: entities_meta.len(),
        meshes: mesh_count,
        vertices: total_verts,
        triangles: total_tris,
        bytes: out.len(),
        origin_m,
        origin_rebased,
        up_axis,
        elapsed_ms,
    };

    Ok((out, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn read_f32_le(buf: &[u8], off: usize) -> f32 {
        f32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn read_f64_le(buf: &[u8], off: usize) -> f64 {
        f64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    }

    #[test]
    fn bpv1_roundtrip_and_crisp_90deg_normals() {
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/0", "name": "L0", "elevation": 0.0 },
                {
                    "kind": "wall",
                    "sync_key": "wall/W1",
                    "level": "L0",
                    "height": 3000.0,
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "kind": "pipe",
                    "sync_key": "pipe/P1",
                    "level": "L0",
                    "diameter_mm": 100.0,
                    "insulation_mm": 25.0,
                    "curve": { "type": "line", "start": [0.0, 1000.0, 2000.0], "end": [3000.0, 1000.0, 2000.0] }
                }
            ]
        });

        let (buf, stats) = pack_ir_to_bpv1(&doc, &PackOptions::default()).unwrap();
        assert_eq!(&buf[0..4], BPV1_MAGIC);
        assert_eq!(read_u32_le(&buf, 4), BPV1_VERSION);
        // 1 wall mesh + 1 pipe solid + 1 pipe insulation = 3 meshes
        assert_eq!(stats.elements, 2);
        assert_eq!(stats.meshes, 3);

        // Phase 0 determinism: two consecutive packs on identical IR must be byte-for-byte identical.
        let (buf2, _) = pack_ir_to_bpv1(&doc, &PackOptions::default()).unwrap();
        assert_eq!(buf, buf2, "BPV1 binary output must be deterministic (no embedded wall-clock elapsed_ms)");
        assert_eq!(read_u32_le(&buf, 12), 3);

        let total_v = read_u32_le(&buf, 16) as usize;
        let total_i = read_u32_le(&buf, 20) as usize;
        let meta_len = read_u32_le(&buf, 24) as usize;

        let pos_off = BPV1_HEADER_BYTES + 3 * BPV1_MESH_DESC_BYTES;
        let nor_off = pos_off + total_v * 12;
        let idx_off = nor_off + total_v * 12;
        let meta_off = idx_off + total_i * 4;

        // First mesh is wall/W1: crisp 90-degree flat box -> 24 vertices, all cardinal unit normals!
        let wall_v_off = read_u32_le(&buf, BPV1_HEADER_BYTES + 4) as usize;
        let wall_v_cnt = read_u32_le(&buf, BPV1_HEADER_BYTES + 8) as usize;
        assert_eq!(wall_v_cnt, 24);
        for vi in wall_v_off..(wall_v_off + wall_v_cnt) {
            let nx = read_f32_le(&buf, nor_off + vi * 12);
            let ny = read_f32_le(&buf, nor_off + vi * 12 + 4);
            let nz = read_f32_le(&buf, nor_off + vi * 12 + 8);
            let max_c = nx.abs().max(ny.abs()).max(nz.abs());
            assert!(
                (max_c - 1.0).abs() < 1e-4,
                "Expected cardinal flat normal, got ({}, {}, {})",
                nx,
                ny,
                nz
            );
        }

        let meta: Value = serde_json::from_slice(&buf[meta_off..meta_off + meta_len]).unwrap();
        assert_eq!(meta["schema_version"], "bpv1");
        assert_eq!(meta["entities"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn bpv1_auto_rebases_msk77_survey_coordinates_and_supports_yup() {
        // Real-world MSK-77 coordinates ~2,500 km from origin in mm
        let base_x = 2_500_000_000.0;
        let base_y = 1_400_000_000.0;
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                {
                    "kind": "column",
                    "sync_key": "col/msk",
                    "base_point": [base_x, base_y, 0.0],
                    "width_mm": 400.0,
                    "depth_mm": 400.0,
                    "height": 3000.0
                }
            ]
        });

        let opts = PackOptions {
            y_up: true,
            ..Default::default()
        };
        let (buf, stats) = pack_ir_to_bpv1(&doc, &opts).unwrap();
        assert!(stats.origin_rebased);
        assert_eq!(stats.up_axis, "y");
        let flags = read_u32_le(&buf, 8);
        assert_ne!(flags & FLAG_ORIGIN_REBASED, 0);
        assert_ne!(flags & FLAG_Y_UP, 0);

        let ox = read_f64_le(&buf, 32);
        let oy = read_f64_le(&buf, 40);
        assert!((ox - 2_500_000.0).abs() < 1.0);
        assert!((oy - 1_400_000.0).abs() < 1.0);

        // Local f32 vertices must be small around origin (within ±2 m), preserving sub-mm precision!
        let pos_off = BPV1_HEADER_BYTES + BPV1_MESH_DESC_BYTES;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for vi in 0..stats.vertices {
            let x = read_f32_le(&buf, pos_off + vi * 12);
            let y = read_f32_le(&buf, pos_off + vi * 12 + 4);
            let z = read_f32_le(&buf, pos_off + vi * 12 + 8);
            assert!(x.abs() < 1.0 && z.abs() < 1.0, "Expected rebased coords, got ({x},{y},{z})");
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        // In Y-up mode, Z-height (3.0 m) maps to Y span = 3.0 m!
        assert!(((max_y - min_y) - 3.0).abs() < 1e-4);
    }

    fn build_parts(el: Value, defs: Value) -> Vec<(RawMesh, u32, [f32; 4])> {
        let doc = json!({ "units": "mm", "family_definitions": defs, "elements": [el.clone()] });
        let level_z = HashMap::new();
        let ctx = IrV03Context::from_doc(&doc, 1.0, &level_z);
        build_element_meshes(0, &el, 1.0, &level_z, &HashMap::new(), &ctx, None)
            .expect("element produced no mesh")
            .parts
    }

    /// First vertex and (unnormalized) right-hand normal of a triangle.
    fn face(mesh: &RawMesh, t: [u32; 3]) -> ([f64; 3], [f64; 3]) {
        let [a, b, c] = t.map(|i| mesh.0[i as usize]);
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let w = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        (
            a,
            [
                u[1] * w[2] - u[2] * w[1],
                u[2] * w[0] - u[0] * w[2],
                u[0] * w[1] - u[1] * w[0],
            ],
        )
    }

    /// Convex solids: every single face must satisfy `(p0 - centroid) . n > 0`.
    fn assert_convex_outward(label: &str, mesh: &RawMesh) {
        let n = mesh.0.len() as f64;
        let c = [0, 1, 2].map(|k| mesh.0.iter().map(|v| v[k]).sum::<f64>() / n);
        for &t in &mesh.1 {
            let (p, nrm) = face(mesh, t);
            let dot: f64 = (0..3).map(|k| (p[k] - c[k]) * nrm[k]).sum();
            assert!(dot > 0.0, "{label}: inward triangle {t:?} (dot={dot})");
        }
    }

    /// Any solid: watertight, coherently wound, and enclosing exactly `volume` (positive = outward).
    fn assert_closed_with_volume(label: &str, mesh: &RawMesh, volume: f64) {
        let key = |i: u32| mesh.0[i as usize].map(|c| (c * 100.0).round() as i64);
        let mut balance: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
        let mut vol = 0.0;
        for &t in &mesh.1 {
            let (p, nrm) = face(mesh, t);
            vol += (0..3).map(|k| p[k] * nrm[k]).sum::<f64>() / 6.0;
            for k in 0..3 {
                let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
                *balance.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
            }
        }
        assert!(balance.values().all(|&n| n == 0), "{label}: open or incoherent winding");
        assert!((vol - volume).abs() < volume * 1e-6, "{label}: volume {vol} != {volume}");
    }

    const DIRECTIONS: [[f64; 3]; 10] = [
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
        [1.0, 2.0, 0.5],
        [-1.0, 1.0, -2.0],
        [0.1, 0.0, 5.0],
        [0.0, -0.1, -5.0],
    ];

    #[test]
    fn linear_elements_face_outward_in_every_direction() {
        for d in DIRECTIONS {
            let curve = json!({
                "type": "line",
                "start": [500.0, -300.0, 1000.0],
                "end": [500.0 + d[0] * 900.0, -300.0 + d[1] * 900.0, 1000.0 + d[2] * 900.0]
            });
            let mut specs = vec![
                ("pipe", json!({ "diameter_mm": 150, "insulation_mm": 25 }), 2),
                ("conduit", json!({ "diameter_mm": 32 }), 1),
                ("duct", json!({ "shape": "round", "diameter_mm": 315, "insulation_mm": 20 }), 2),
                ("duct", json!({ "width_mm": 400, "height_mm": 250, "insulation_mm": 20 }), 2),
                ("cable_tray", json!({ "width_mm": 300, "height_mm": 100 }), 1),
            ];
            if d[0] != 0.0 || d[1] != 0.0 {
                specs.push(("beam", json!({ "width_mm": 300, "height_mm": 500 }), 1));
                specs.push(("wall", json!({ "thickness_mm": 200, "height": 3000 }), 1));
            }
            for (kind, mut el, want_parts) in specs {
                el["kind"] = json!(kind);
                el["sync_key"] = json!("t");
                el["curve"] = curve.clone();
                let parts = build_parts(el, Value::Null);
                assert_eq!(parts.len(), want_parts, "{kind} {d:?}");
                for (mesh, role, _) in &parts {
                    assert_convex_outward(&format!("{kind} role={role} dir={d:?}"), mesh);
                }
            }
        }
    }

    #[test]
    fn insulation_end_caps_are_not_coplanar_with_the_solid() {
        for mut el in [
            json!({ "kind": "pipe", "diameter_mm": 150, "insulation_mm": 25 }),
            json!({ "kind": "duct", "width_mm": 400, "height_mm": 250, "insulation_mm": 20 }),
            json!({ "kind": "duct", "shape": "round", "diameter_mm": 315, "insulation_mm": 20 }),
        ] {
            el["curve"] =
                json!({ "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 4600.0, 0.0] });
            let parts = build_parts(el, Value::Null);
            let assert_y_range = |m: &RawMesh, want_lo: f64, want_hi: f64| {
                let lo = m.0.iter().map(|v| v[1]).fold(f64::MAX, f64::min);
                let hi = m.0.iter().map(|v| v[1]).fold(f64::MIN, f64::max);
                assert!((lo - want_lo).abs() < 1e-6 && (hi - want_hi).abs() < 1e-6, "{lo}..{hi}");
            };
            assert_y_range(&parts[0].0, 0.0, 4600.0);
            assert_y_range(&parts[1].0, 2.0, 4598.0);
        }
    }

    #[test]
    fn boxes_face_outward_including_rotated_and_downward_columns() {
        for height in [3000.0, -3000.0] {
            for rot in [0.0, 30.0] {
                let parts = build_parts(
                    json!({ "kind": "column", "sync_key": "c", "base_point": [10.0, 20.0, 100.0],
                            "width_mm": 400, "depth_mm": 300, "height": height, "rotation_deg": rot }),
                    Value::Null,
                );
                assert_convex_outward(&format!("column h={height} rot={rot}"), &parts[0].0);
            }
        }
        let parts = build_parts(
            json!({ "kind": "mep_equipment", "sync_key": "e", "location": [0.0, 0.0, 0.0] }),
            Value::Null,
        );
        assert_convex_outward("mep_equipment", &parts[0].0);
    }

    #[test]
    fn slab_extrusions_face_outward_for_cw_and_ccw_loops() {
        let lines = |pts: &[[f64; 2]]| -> Value {
            (0..pts.len())
                .map(|i| {
                    let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                    json!({ "type": "line", "start": [a[0], a[1], 0.0], "end": [b[0], b[1], 0.0] })
                })
                .collect::<Vec<_>>()
                .into()
        };
        // Concave L (27 m2) with a 1 m2 opening; every CW/CCW combination of both loops.
        let outer = [
            [0.0, 0.0],
            [6000.0, 0.0],
            [6000.0, 3000.0],
            [3000.0, 3000.0],
            [3000.0, 6000.0],
            [0.0, 6000.0],
        ];
        let hole = [[1000.0, 1000.0], [2000.0, 1000.0], [2000.0, 2000.0], [1000.0, 2000.0]];
        let reversed = |p: &[[f64; 2]]| p.iter().rev().copied().collect::<Vec<_>>();
        for kind in ["floor", "roof", "ceiling"] {
            for o in [outer.to_vec(), reversed(&outer)] {
                for h in [hole.to_vec(), reversed(&hole)] {
                    let parts = build_parts(
                        json!({ "kind": kind, "sync_key": "s", "thickness_mm": 200,
                                "boundary": lines(&o), "openings": [lines(&h)] }),
                        Value::Null,
                    );
                    assert_closed_with_volume(kind, &parts[0].0, 26.0e6 * 200.0);
                }
            }
        }
    }

    #[test]
    fn inline_meshes_are_rewound_outward_but_cavities_and_open_shells_are_kept() {
        let cube = |lo: f64, hi: f64, invert: bool| -> RawMesh {
            let mut m = axis_box([lo; 3], [hi; 3]);
            if invert {
                m.1.iter_mut().for_each(|t| t.swap(1, 2));
            }
            m
        };
        let merge = |a: RawMesh, b: RawMesh| -> RawMesh {
            let n = a.0.len() as u32;
            let (mut v, mut t) = a;
            v.extend(b.0);
            t.extend(b.1.into_iter().map(|t| t.map(|i| i + n)));
            (v, t)
        };
        let pack = |m: &RawMesh| -> RawMesh {
            build_parts(
                json!({ "kind": "direct_shape", "sync_key": "d",
                        "mesh": { "vertices": m.0, "faces": m.1 } }),
                Value::Null,
            )
            .remove(0)
            .0
        };

        assert_closed_with_volume("inverted cube", &pack(&cube(0.0, 100.0, true)), 1.0e6);
        // One flipped triangle -> incoherent input
        let mut mixed = cube(0.0, 100.0, false);
        mixed.1[5].swap(1, 2);
        assert_closed_with_volume("mixed cube", &pack(&mixed), 1.0e6);
        // Two disjoint solids, only one inverted
        let two = merge(cube(0.0, 100.0, false), cube(500.0, 600.0, true));
        assert_closed_with_volume("two solids", &pack(&two), 2.0e6);
        // Hollow box: 100^3 - 50^3, authored correctly and fully inside-out
        for inv in [false, true] {
            let hollow = merge(cube(0.0, 100.0, inv), cube(25.0, 75.0, !inv));
            assert_closed_with_volume("hollow", &pack(&hollow), 1.0e6 - 125_000.0);
        }
        let mut open = cube(0.0, 100.0, true);
        open.1.truncate(10);
        assert_eq!(pack(&open), open);
    }

    #[test]
    fn adaptive_slab_faces_outward_for_cw_and_ccw_points() {
        let defs = json!([{ "key": "fam/panel", "name": "Panel", "adaptive": { "forms": [] } }]);
        let ccw = [[0.0, 0.0, 0.0], [2000.0, 0.0, 0.0], [2000.0, 1000.0, 0.0], [0.0, 1000.0, 0.0]];
        let mut cw = ccw;
        cw.reverse();
        for pts in [ccw, cw] {
            let parts = build_parts(
                json!({ "kind": "family_instance", "sync_key": "p", "family_ref": "fam/panel",
                        "adaptive_points": pts }),
                defs.clone(),
            );
            assert_convex_outward("adaptive slab", &parts[0].0);
        }
    }

    #[test]
    fn pack_ir_to_bpv1_loads_offloaded_obj_blob_above_2000_faces() {
        // Generate a subdivided grid mesh with 2,500 quads = 5,000 triangular faces (> 2,000 offload limit)
        let nx = 50usize;
        let ny = 50usize;
        let mut obj = String::new();
        for iy in 0..=ny {
            for ix in 0..=nx {
                obj.push_str(&format!(
                    "v {} {} {}\n",
                    (ix * 100) as f64,
                    (iy * 100) as f64,
                    0.0
                ));
            }
        }
        let stride = nx + 1;
        let mut face_count = 0usize;
        for iy in 0..ny {
            for ix in 0..nx {
                let a = iy * stride + ix + 1;
                let b = a + 1;
                let c = a + stride + 1;
                let d = a + stride;
                obj.push_str(&format!("f {} {} {}\nf {} {} {}\n", a, b, c, a, c, d));
                face_count += 2;
            }
        }
        assert!(face_count > 2000);

        let obj_path = std::env::temp_dir().join("bimmux_bpv1_offload_5000f.obj");
        std::fs::write(&obj_path, obj.as_bytes()).unwrap();

        let doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "ifc:IfcSlab/big",
                "kind": "direct_shape",
                "category": "OST_Floors",
                "name": "BigSlab",
                "extensions": { "ifc": { "class": "IfcSlab", "global_id": "big1" } },
                "geometry_ref": {
                    "format": "obj",
                    "path": obj_path.to_string_lossy(),
                }
            }]
        });

        let (bytes, stats) = pack_ir_to_bpv1(&doc, &PackOptions { y_up: true, ..Default::default() }).unwrap();
        let _ = std::fs::remove_file(&obj_path);

        assert_eq!(&bytes[0..4], b"BPV1");
        assert_eq!(stats.elements, 1);
        assert_eq!(stats.meshes, 1);
        assert_eq!(stats.triangles, face_count);
    }

    #[test]
    fn ifc_direct_shape_infers_discipline_colors_and_glass_opacity() {
        let win = json!({
            "kind": "direct_shape",
            "category": "OST_Windows",
            "name": "W-1",
            "extensions": { "ifc": { "class": "IfcWindow" } }
        });
        let (w_rgb, w_op, w_disc) = infer_color_and_opacity(&win, "direct_shape");
        assert_eq!(w_disc, "arch");
        assert!((w_op - 0.42).abs() < 1e-3);
        assert_eq!(w_rgb, [125, 200, 235]);

        let plate_glass = json!({
            "kind": "direct_shape",
            "category": "OST_StructuralFraming",
            "material": "Tempered Glass",
            "extensions": { "ifc": { "class": "IfcPlate" } }
        });
        let (_, pg_op, pg_disc) = infer_color_and_opacity(&plate_glass, "direct_shape");
        assert!((pg_op - 0.42).abs() < 1e-3);
        assert_eq!(pg_disc, "arch");

        let col = json!({
            "kind": "direct_shape",
            "category": "OST_Columns",
            "extensions": { "ifc": { "class": "IfcColumn" } }
        });
        let (c_rgb, c_op, c_disc) = infer_color_and_opacity(&col, "direct_shape");
        assert_eq!(c_disc, "struct");
        assert!((c_op - 1.0).abs() < 1e-3);
        assert_eq!(c_rgb, [148, 163, 184]);

        let pipe = json!({
            "kind": "direct_shape",
            "category": "OST_PipeCurves",
            "extensions": { "ifc": { "class": "IfcPipeSegment" } }
        });
        let (p_rgb, _, p_disc) = infer_color_and_opacity(&pipe, "direct_shape");
        assert_eq!(p_disc, "mep");
        assert_eq!(p_rgb, [56, 189, 248]);

        let site = json!({
            "kind": "direct_shape",
            "category": "OST_Site",
            "extensions": { "ifc": { "class": "IfcGeographicElement" } }
        });
        let (_, _, s_disc) = infer_color_and_opacity(&site, "direct_shape");
        assert_eq!(s_disc, "site");
    }

    #[test]
    fn bpv1_packs_room_and_area_3d_prisms() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                {
                    "sync_key": "room/101",
                    "kind": "room",
                    "name": "Office",
                    "level": "L1",
                    "height": 3000.0,
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [5000.0, 0.0, 0.0] },
                        { "type": "line", "start": [5000.0, 0.0, 0.0], "end": [5000.0, 4000.0, 0.0] },
                        { "type": "line", "start": [5000.0, 4000.0, 0.0], "end": [0.0, 4000.0, 0.0] },
                        { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ]
                },
                {
                    "sync_key": "area/gross",
                    "kind": "area",
                    "name": "Gross Zone",
                    "level": "L1",
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [10000.0, 0.0, 0.0] },
                        { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [10000.0, 8000.0, 0.0] },
                        { "type": "line", "start": [10000.0, 8000.0, 0.0], "end": [0.0, 8000.0, 0.0] },
                        { "type": "line", "start": [0.0, 8000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ]
                }
            ]
        });

        let (bytes, stats) = pack_ir_to_bpv1(&doc, &PackOptions::default()).unwrap();
        assert!(!bytes.is_empty());
        assert_eq!(stats.elements, 2, "expected room and area packed into BPV1");
        assert!(stats.meshes >= 2);
        assert!(stats.triangles >= 24);
    }

    #[test]
    fn arc252_bpv1_emits_distinct_railing_part_materials_and_glass_opacity() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "materials": [
                { "name": "Mat_DarkMetal", "color_rgb": [42, 46, 52] },
                { "name": "Mat_GlassClear", "color_rgb": [180, 218, 236], "transparency": 70 },
                { "name": "Mat_Bronze", "color_rgb": [140, 102, 64] }
            ],
            "system_types": [{
                "kind": "railing",
                "name": "Railing_Glass_Parapet",
                "height_mm": 1100.0,
                "railing": {
                    "height_mm": 1100.0,
                    "rails": [{
                        "name": "Top Rail",
                        "width_mm": 60.0,
                        "depth_mm": 40.0,
                        "height_mm": 1100.0,
                        "material": "Mat_DarkMetal"
                    }],
                    "posts": [
                        {
                            "name": "Main Post",
                            "kind": "post",
                            "width_mm": 50.0,
                            "depth_mm": 50.0,
                            "spacing_mm": 1200.0,
                            "top_rail": "Top Rail",
                            "material": "Mat_DarkMetal"
                        },
                        {
                            "name": "Accent Bar",
                            "kind": "baluster",
                            "width_mm": 16.0,
                            "depth_mm": 16.0,
                            "spacing_mm": 400.0,
                            "top_rail": "Top Rail",
                            "material": "Mat_Bronze"
                        }
                    ],
                    "panel": {
                        "thickness_mm": 14.0,
                        "bottom_mm": 60.0,
                        "top_rail": "Top Rail",
                        "top_gap_mm": 15.0,
                        "side_gap_mm": 15.0,
                        "material": "Mat_GlassClear"
                    }
                }
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "railing/glass_metal",
                    "kind": "railing",
                    "level": "Level 1",
                    "type_name": "Railing_Glass_Parapet",
                    "path": [{ "type": "line", "start": [0.0, 0.0, 0.0], "end": [2400.0, 0.0, 0.0] }]
                },
                {
                    "sync_key": "railing/default_fallback",
                    "kind": "railing",
                    "level": "Level 1",
                    "path": [{ "type": "line", "start": [0.0, 2000.0, 0.0], "end": [2400.0, 2000.0, 0.0] }]
                }
            ]
        });

        let (buf, stats) = pack_ir_to_bpv1(&doc, &PackOptions::default()).unwrap();
        assert_eq!(stats.elements, 2);
        // 3 distinct material chunks for glass_metal (DarkMetal, Bronze, GlassClear) + 1 fallback chunk = 4
        assert_eq!(stats.meshes, 4);

        let mut chunk_colors: Vec<([u8; 3], f32)> = Vec::new();
        for i in 0..stats.meshes {
            let off = BPV1_HEADER_BYTES + i * BPV1_MESH_DESC_BYTES + 20;
            let r = (read_f32_le(&buf, off) * 255.0).round() as u8;
            let g = (read_f32_le(&buf, off + 4) * 255.0).round() as u8;
            let b = (read_f32_le(&buf, off + 8) * 255.0).round() as u8;
            let a = read_f32_le(&buf, off + 12);
            chunk_colors.push(([r, g, b], a));
        }

        // Dark metal rail + posts
        assert!(chunk_colors.iter().any(|(rgb, a)| *rgb == [42, 46, 52] && (*a - 1.0).abs() < 0.01));
        // Bronze balusters
        assert!(chunk_colors.iter().any(|(rgb, a)| *rgb == [140, 102, 64] && (*a - 1.0).abs() < 0.01));
        // Clear glass panel with translucent opacity ~0.30
        assert!(chunk_colors.iter().any(|(rgb, a)| *rgb == [180, 218, 236] && *a < 0.45));
        // Untyped fallback railing keeps default steel-blue [120, 145, 168]
        assert!(chunk_colors.iter().any(|(rgb, a)| *rgb == [120, 145, 168] && (*a - 0.92).abs() < 0.02));
    }
}
