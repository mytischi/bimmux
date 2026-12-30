//! Pure-Rust IFC2x3 / IFC4 / IFC4X3 -> Scene/BIM IR importer powered by `ifc-lite-core`
//! and `ifc-lite-geometry` (zero Python, zero `ifcopenshell`, zero C++ OpenCASCADE).

use crate::mesh::{attach_mesh_geometry, round4, sanitize_key, MeshStats};
use bimmux_geom::{
    summarize_parts_mm, PrebuiltElementGeom, PrebuiltMeshMap, PrebuiltMeshPart,
    PrebuiltMeshSummary,
};
use bimmux_ir::errors::sha256_hex;
use ifc_lite_core::{
    build_entity_index, declared_schema_bounded, has_geometry_by_name, AttributeValue,
    ColumnarEntityIndex, DecodedEntity, EntityDecoder, EntityIndex, EntityScanner,
    GeoRefExtractor, IfcType,
};
use ifc_lite_geometry::{GeometryRouter, ResolvedTextureMap, RouterConfig};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// Windows-1251 (CP1251) mapping for bytes 0x80..=0xBF.
/// Bytes 0xC0..=0xDF map linearly to U+0410..=U+042F (А..Я);
/// bytes 0xE0..=0xFF map linearly to U+0430..=U+044F (а..я).
const CP1251_80_BF: [char; 64] = [
    '\u{0402}', '\u{0403}', '\u{201A}', '\u{0453}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{20AC}', '\u{2030}', '\u{0409}', '\u{2039}', '\u{040A}', '\u{040C}', '\u{040B}', '\u{040F}',
    '\u{0452}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{FFFD}', '\u{2122}', '\u{0459}', '\u{203A}', '\u{045A}', '\u{045C}', '\u{045B}', '\u{045F}',
    '\u{00A0}', '\u{040E}', '\u{045E}', '\u{0408}', '\u{00A4}', '\u{0490}', '\u{00A6}', '\u{00A7}',
    '\u{0401}', '\u{00A9}', '\u{0404}', '\u{00AB}', '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{0407}',
    '\u{00B0}', '\u{00B1}', '\u{0406}', '\u{0456}', '\u{0491}', '\u{00B5}', '\u{00B6}', '\u{00B7}',
    '\u{0451}', '\u{2116}', '\u{0454}', '\u{00BB}', '\u{0458}', '\u{0405}', '\u{0455}', '\u{0457}',
];

/// Decode raw IFC file bytes as UTF-8, falling back cleanly to Windows-1251 (CP1251)
/// for legacy Cyrillic / Russian BIM exports that are not valid UTF-8.
pub fn decode_ifc_bytes(raw: Vec<u8>) -> String {
    match String::from_utf8(raw) {
        Ok(s) => s.strip_prefix('\u{feff}').map(String::from).unwrap_or(s),
        Err(e) => {
            let bytes = e.into_bytes();
            let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
            let mut out = String::with_capacity(slice.len());
            for &b in slice {
                let ch = if b < 0x80 {
                    b as char
                } else if b < 0xC0 {
                    CP1251_80_BF[(b - 0x80) as usize]
                } else if b < 0xE0 {
                    char::from_u32(0x0410 + (b - 0xC0) as u32).unwrap_or('\u{FFFD}')
                } else {
                    char::from_u32(0x0430 + (b - 0xE0) as u32).unwrap_or('\u{FFFD}')
                };
                out.push(ch);
            }
            out
        }
    }
}

fn ifc_category_for(cls_name: &str) -> &'static str {
    match cls_name {
        "IfcWall" | "IfcWallStandardCase" | "IfcWallElementedCase" | "IfcCurtainWall" => {
            "OST_Walls"
        }
        "IfcSlab" | "IfcSlabStandardCase" | "IfcSlabElementedCase" => "OST_Floors",
        "IfcRoof" => "OST_Roofs",
        "IfcColumn" | "IfcColumnStandardCase" => "OST_Columns",
        "IfcBeam"
        | "IfcBeamStandardCase"
        | "IfcMember"
        | "IfcMemberStandardCase"
        | "IfcPlate"
        | "IfcPlateStandardCase" => "OST_StructuralFraming",
        "IfcFooting" | "IfcPile" => "OST_StructuralFoundation",
        "IfcWindow" | "IfcWindowStandardCase" => "OST_Windows",
        "IfcDoor" | "IfcDoorStandardCase" => "OST_Doors",
        "IfcStair" | "IfcStairFlight" => "OST_Stairs",
        "IfcRamp" | "IfcRampFlight" => "OST_Ramps",
        "IfcRailing" => "OST_StairsRailing",
        "IfcCovering" => "OST_Ceilings",
        "IfcSpace" => "OST_Rooms",
        "IfcSite" | "IfcGeographicElement" => "OST_Site",
        "IfcFurniture" | "IfcFurnishingElement" => "OST_Furniture",
        "IfcPipeSegment" | "IfcPipeFitting" => "OST_PipeCurves",
        "IfcDuctSegment" | "IfcDuctFitting" => "OST_DuctCurves",
        "IfcCableCarrierSegment" | "IfcCableCarrierFitting" => "OST_CableTray",
        "IfcSanitaryTerminal" => "OST_PlumbingFixtures",
        "IfcLightFixture" => "OST_LightingFixtures",
        "IfcFlowTerminal"
        | "IfcFlowController"
        | "IfcAirTerminal"
        | "IfcEnergyConversionDevice"
        | "IfcDistributionElement"
        | "IfcDistributionFlowElement"
        | "IfcDistributionControlElement" => "OST_MechanicalEquipment",
        _ => "OST_GenericModel",
    }
}

fn is_skipped_by_default(cls_name: &str) -> bool {
    matches!(
        cls_name,
        "IfcSpace"
            | "IfcOpeningElement"
            | "IfcProject"
            | "IfcSite"
            | "IfcBuilding"
            | "IfcBuildingStorey"
    )
}

fn attr_to_json_scalar(attr: &AttributeValue) -> Option<Value> {
    match attr {
        AttributeValue::String(s) => Some(Value::String(s.clone())),
        AttributeValue::Integer(i) => Some(json!(i)),
        AttributeValue::Float(f) if f.is_finite() => Some(json!(round4(*f))),
        AttributeValue::Enum(e) => match e.to_ascii_uppercase().as_str() {
            "T" | "TRUE" => Some(Value::Bool(true)),
            "F" | "FALSE" => Some(Value::Bool(false)),
            _ => Some(Value::String(e.clone())),
        },
        AttributeValue::Typed { value, .. } => attr_to_json_scalar(value),
        _ => None,
    }
}

fn attr_to_f64(attr: &AttributeValue) -> Option<f64> {
    match attr {
        AttributeValue::Float(f) if f.is_finite() => Some(*f),
        AttributeValue::Integer(i) => Some(*i as f64),
        AttributeValue::Typed { value, .. } => attr_to_f64(value),
        _ => None,
    }
}

fn si_prefix_factor(prefix: Option<&str>) -> f64 {
    match prefix.map(|p| p.to_ascii_uppercase()).as_deref() {
        Some("EXA") => 1e18,
        Some("PETA") => 1e15,
        Some("TERA") => 1e12,
        Some("GIGA") => 1e9,
        Some("MEGA") => 1e6,
        Some("KILO") => 1e3,
        Some("HECTO") => 1e2,
        Some("DECA") => 1e1,
        Some("DECI") => 1e-1,
        Some("CENTI") => 1e-2,
        Some("MILLI") => 1e-3,
        Some("MICRO") => 1e-6,
        Some("NANO") => 1e-9,
        _ => 1.0,
    }
}

struct UnitScales {
    length_to_m: f64,
    area_to_m2: f64,
    volume_to_m3: f64,
}

fn resolve_named_unit_scale(
    unit_ent: &DecodedEntity,
    decoder: &mut EntityDecoder,
) -> Option<(String, f64)> {
    match unit_ent.ifc_type {
        IfcType::IfcSIUnit => {
            let utype = unit_ent.get_enum(1)?.to_ascii_uppercase();
            let pref = unit_ent.get_enum(2);
            let base = si_prefix_factor(pref);
            let factor = match utype.as_str() {
                "LENGTHUNIT" => base,
                "AREAUNIT" => base * base,
                "VOLUMEUNIT" => base * base * base,
                _ => return None,
            };
            Some((utype, factor))
        }
        IfcType::IfcConversionBasedUnit => {
            let utype = unit_ent.get_enum(1)?.to_ascii_uppercase();
            let name = unit_ent.get_string(2).unwrap_or("").to_ascii_uppercase();
            if let Some(mwu_id) = unit_ent.get_ref(3) {
                if let Ok(mwu) = decoder.decode_by_id(mwu_id) {
                    if let Some(val) = mwu.get(0).and_then(attr_to_f64) {
                        let base_factor = mwu
                            .get_ref(1)
                            .and_then(|uid| decoder.decode_by_id(uid).ok())
                            .and_then(|ue| resolve_named_unit_scale(&ue, decoder))
                            .map(|(_, f)| f)
                            .unwrap_or(1.0);
                        let combined = val * base_factor;
                        if combined.is_finite() && combined > 0.0 {
                            return Some((utype, combined));
                        }
                    }
                }
            }
            let fallback = match (utype.as_str(), name.as_str()) {
                ("LENGTHUNIT", n) if n.contains("FOOT") || n.contains("FEET") => 0.3048,
                ("LENGTHUNIT", n) if n.contains("INCH") => 0.0254,
                ("AREAUNIT", n) if n.contains("FOOT") || n.contains("FEET") => 0.09290304,
                ("AREAUNIT", n) if n.contains("INCH") => 0.00064516,
                ("VOLUMEUNIT", n) if n.contains("FOOT") || n.contains("FEET") => 0.028316846592,
                ("VOLUMEUNIT", n) if n.contains("INCH") => 1.6387064e-5,
                _ => return None,
            };
            Some((utype, fallback))
        }
        _ => None,
    }
}

fn extract_unit_scales(
    project_id: Option<u32>,
    file_to_m: f64,
    decoder: &mut EntityDecoder,
) -> UnitScales {
    let mut scales = UnitScales {
        length_to_m: file_to_m,
        area_to_m2: 1.0,
        volume_to_m3: 1.0,
    };
    let Some(pid) = project_id else {
        return scales;
    };
    let Ok(proj) = decoder.decode_by_id(pid) else {
        return scales;
    };
    let Some(ua_id) = proj.get_ref(8) else {
        return scales;
    };
    let Ok(ua) = decoder.decode_by_id(ua_id) else {
        return scales;
    };
    let Some(unit_ids) = ua.get_refs(0) else {
        return scales;
    };
    for uid in unit_ids {
        if let Ok(uent) = decoder.decode_by_id(uid) {
            if let Some((utype, factor)) = resolve_named_unit_scale(&uent, decoder) {
                match utype.as_str() {
                    "AREAUNIT" => scales.area_to_m2 = factor,
                    "VOLUMEUNIT" => scales.volume_to_m3 = factor,
                    "LENGTHUNIT" if factor > 0.0 => scales.length_to_m = factor,
                    _ => {}
                }
            }
        }
    }
    scales
}

/// Resolve a material name + primary `IfcMaterial` entity ID from any IFC material select:
/// `IfcMaterial`, `IfcMaterialLayerSetUsage`, `IfcMaterialLayerSet`,
/// `IfcMaterialConstituentSet`, `IfcMaterialProfileSetUsage`, `IfcMaterialProfileSet`, `IfcMaterialList`.
fn resolve_material_select(
    mat_id: u32,
    decoder: &mut EntityDecoder,
) -> Option<(String, Option<u32>)> {
    let ent = decoder.decode_by_id(mat_id).ok()?;
    match ent.ifc_type {
        IfcType::IfcMaterial => {
            let name = ent.get_string(0)?.trim();
            if name.is_empty() {
                None
            } else {
                Some((name.to_string(), Some(mat_id)))
            }
        }
        IfcType::IfcMaterialLayerSetUsage => {
            let set_id = ent.get_ref(0)?;
            resolve_material_select(set_id, decoder)
        }
        IfcType::IfcMaterialLayerSet => {
            let set_name = ent
                .get_string(1)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let mut first_mat: Option<(String, u32)> = None;
            if let Some(layer_ids) = ent.get_refs(0) {
                for lid in layer_ids {
                    if let Ok(layer) = decoder.decode_by_id(lid) {
                        if let Some(mid) = layer.get_ref(0) {
                            if let Ok(m) = decoder.decode_by_id(mid) {
                                if let Some(mn) =
                                    m.get_string(0).map(str::trim).filter(|s| !s.is_empty())
                                {
                                    first_mat = Some((mn.to_string(), mid));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            match (set_name, first_mat) {
                (Some(sn), Some((_, mid))) => Some((sn, Some(mid))),
                (Some(sn), None) => Some((sn, None)),
                (None, Some((mn, mid))) => Some((mn, Some(mid))),
                (None, None) => None,
            }
        }
        IfcType::IfcMaterialConstituentSet => {
            let set_name = ent
                .get_string(0)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let mut first_mat: Option<(String, u32)> = None;
            if let Some(c_ids) = ent.get_refs(2) {
                for cid in c_ids {
                    if let Ok(c) = decoder.decode_by_id(cid) {
                        if let Some(mid) = c.get_ref(2) {
                            if let Ok(m) = decoder.decode_by_id(mid) {
                                if let Some(mn) =
                                    m.get_string(0).map(str::trim).filter(|s| !s.is_empty())
                                {
                                    first_mat = Some((mn.to_string(), mid));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            match (set_name, first_mat) {
                (Some(sn), Some((_, mid))) => Some((sn, Some(mid))),
                (Some(sn), None) => Some((sn, None)),
                (None, Some((mn, mid))) => Some((mn, Some(mid))),
                (None, None) => None,
            }
        }
        IfcType::IfcMaterialProfileSetUsage => {
            let set_id = ent.get_ref(0)?;
            resolve_material_select(set_id, decoder)
        }
        IfcType::IfcMaterialProfileSet => {
            let set_name = ent
                .get_string(0)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let mut first_mat: Option<(String, u32)> = None;
            if let Some(p_ids) = ent.get_refs(2) {
                for pid in p_ids {
                    if let Ok(p) = decoder.decode_by_id(pid) {
                        if let Some(mid) = p.get_ref(2) {
                            if let Ok(m) = decoder.decode_by_id(mid) {
                                if let Some(mn) =
                                    m.get_string(0).map(str::trim).filter(|s| !s.is_empty())
                                {
                                    first_mat = Some((mn.to_string(), mid));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            match (set_name, first_mat) {
                (Some(sn), Some((_, mid))) => Some((sn, Some(mid))),
                (Some(sn), None) => Some((sn, None)),
                (None, Some((mn, mid))) => Some((mn, Some(mid))),
                (None, None) => None,
            }
        }
        IfcType::IfcMaterialList => {
            if let Some(m_ids) = ent.get_refs(0) {
                for mid in m_ids {
                    if let Ok(m) = decoder.decode_by_id(mid) {
                        if let Some(mn) = m.get_string(0).map(str::trim).filter(|s| !s.is_empty()) {
                            return Some((mn.to_string(), Some(mid)));
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy)]
struct SurfaceAppearance {
    rgb: [u8; 3],
    opacity: Option<f64>,
}

impl SurfaceAppearance {
    fn to_rgba_f32(self) -> [f32; 4] {
        [
            self.rgb[0] as f32 / 255.0,
            self.rgb[1] as f32 / 255.0,
            self.rgb[2] as f32 / 255.0,
            self.opacity.unwrap_or(1.0).clamp(0.05, 1.0) as f32,
        ]
    }

    fn to_rgba_key(self) -> [u8; 4] {
        let a = (self.opacity.unwrap_or(1.0).clamp(0.05, 1.0) * 255.0).round() as u8;
        [self.rgb[0], self.rgb[1], self.rgb[2], a]
    }
}

fn extract_style_appearance(
    style_id: u32,
    decoder: &mut EntityDecoder,
    depth: u8,
) -> Option<SurfaceAppearance> {
    if depth > 6 {
        return None;
    }
    let ent = decoder.decode_by_id(style_id).ok()?;
    match ent.ifc_type {
        IfcType::IfcPresentationStyleAssignment => {
            let mut best: Option<SurfaceAppearance> = None;
            for sid in ent.get_refs(0)? {
                if let Some(app) = extract_style_appearance(sid, decoder, depth + 1) {
                    if app.opacity.is_some() {
                        return Some(app);
                    }
                    if best.is_none() {
                        best = Some(app);
                    }
                }
            }
            best
        }
        IfcType::IfcSurfaceStyle => {
            // Prefer IfcSurfaceStyleRendering (carries Transparency) over plain IfcSurfaceStyleShading.
            let style_name_is_glass = ent.get_string(0).is_some_and(is_glass_name);
            let mut best: Option<SurfaceAppearance> = None;
            for sid in ent.get_refs(2)? {
                if let Some(app) = extract_style_appearance(sid, decoder, depth + 1) {
                    if app.opacity.is_some() {
                        return Some(app);
                    }
                    if best.is_none() {
                        best = Some(app);
                    }
                }
            }
            if let Some(ref mut app) = best {
                if app.opacity.is_none() && style_name_is_glass {
                    app.opacity = Some(0.38);
                }
            }
            best
        }
        IfcType::IfcSurfaceStyleRendering | IfcType::IfcSurfaceStyleShading => {
            let col_id = ent
                .get_ref(0)
                .or_else(|| (ent.ifc_type == IfcType::IfcSurfaceStyleRendering).then(|| ent.get_ref(2)).flatten())?;
            let col = decoder.decode_by_id(col_id).ok()?;
            let r = col.get(1).and_then(attr_to_f64)?;
            let g = col.get(2).and_then(attr_to_f64)?;
            let b = col.get(3).and_then(attr_to_f64)?;
            let rgb = [
                (r.clamp(0.0, 1.0) * 255.0).round() as u8,
                (g.clamp(0.0, 1.0) * 255.0).round() as u8,
                (b.clamp(0.0, 1.0) * 255.0).round() as u8,
            ];
            let opacity = ent
                .get(1)
                .and_then(attr_to_f64)
                .map(|tr| (1.0 - tr).clamp(0.05, 1.0));
            Some(SurfaceAppearance { rgb, opacity })
        }
        _ => None,
    }
}

fn extract_styled_item_appearance(
    styled_ent: &DecodedEntity,
    decoder: &mut EntityDecoder,
) -> Option<SurfaceAppearance> {
    let style_ids = styled_ent.get_refs(1)?;
    let mut best: Option<SurfaceAppearance> = None;
    for sid in style_ids {
        if let Some(app) = extract_style_appearance(sid, decoder, 0) {
            if app.opacity.is_some() {
                return Some(app);
            }
            if best.is_none() {
                best = Some(app);
            }
        }
    }
    best
}

fn extract_indexed_colour_map_appearance(
    icm: &DecodedEntity,
    decoder: &mut EntityDecoder,
) -> Option<(u32, SurfaceAppearance)> {
    let target_id = icm.get_ref(0)?;
    let opacity = icm
        .get(1)
        .and_then(attr_to_f64)
        .map(|op| op.clamp(0.05, 1.0));
    let rgb_list_id = icm.get_ref(2)?;
    let rgb_list_ent = decoder.decode_by_id(rgb_list_id).ok()?;
    let rows = rgb_list_ent.get(0)?.as_list()?;
    for row in rows {
        let Some(comps) = row.as_list() else {
            continue;
        };
        if comps.len() >= 3 {
            if let (Some(r), Some(g), Some(b)) = (
                attr_to_f64(&comps[0]),
                attr_to_f64(&comps[1]),
                attr_to_f64(&comps[2]),
            ) {
                let rgb = [
                    (r.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (g.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (b.clamp(0.0, 1.0) * 255.0).round() as u8,
                ];
                return Some((target_id, SurfaceAppearance { rgb, opacity }));
            }
        }
    }
    None
}

fn extract_material_constituents(
    mat_id: u32,
    decoder: &mut EntityDecoder,
) -> Option<HashMap<String, (String, u32)>> {
    let ent = decoder.decode_by_id(mat_id).ok()?;
    if ent.ifc_type != IfcType::IfcMaterialConstituentSet {
        return None;
    }
    let c_ids = ent.get_refs(2)?;
    let mut out = HashMap::new();
    for cid in c_ids {
        let Ok(c) = decoder.decode_by_id(cid) else {
            continue;
        };
        let Some(mid) = c.get_ref(2) else {
            continue;
        };
        let mat_name = decoder
            .decode_by_id(mid)
            .ok()
            .and_then(|m| m.get_string(0).map(str::trim).filter(|s| !s.is_empty()).map(String::from))
            .unwrap_or_default();
        if let Some(cname) = c.get_string(0).map(str::trim).filter(|s| !s.is_empty()) {
            out.insert(cname.to_lowercase(), (mat_name.clone(), mid));
        }
        if !mat_name.is_empty() {
            out.entry(mat_name.to_lowercase()).or_insert((mat_name, mid));
        }
    }
    (!out.is_empty()).then_some(out)
}

fn is_glass_name(name: &str) -> bool {
    let low = name.to_lowercase();
    low.contains("glass")
        || low.contains("glaz")
        || low.contains("стекл")
        || low.contains("витраж")
}

#[allow(clippy::too_many_arguments)]
fn resolve_submesh_appearance(
    sub_geom_id: u32,
    occurrences: &[u32],
    ids_are_materials: bool,
    elem_id: u32,
    elem_type_id: Option<u32>,
    item_styles: &HashMap<u32, SurfaceAppearance>,
    mat_styles: &HashMap<u32, SurfaceAppearance>,
    shape_aspect_items: &HashMap<u32, String>,
    elem_constituents: &HashMap<u32, HashMap<String, (String, u32)>>,
    decoder: &mut EntityDecoder,
) -> Option<SurfaceAppearance> {
    if ids_are_materials {
        return mat_styles.get(&sub_geom_id).copied();
    }
    // 1. Style attached to an IfcMappedItem occurrence (inner to outer) overrides template item style.
    for &occ_id in occurrences {
        if let Some(&app) = item_styles.get(&occ_id) {
            return Some(app);
        }
    }
    // 2. Direct IfcStyledItem or IfcIndexedColourMap on the representation item itself.
    if let Some(&app) = item_styles.get(&sub_geom_id) {
        return Some(app);
    }
    // 3. One level into wrapper geometry items (IfcFacetedBrep.Outer, IfcBooleanResult.FirstOperand, etc.).
    if !item_styles.is_empty() {
        if let Ok(item) = decoder.decode_by_id(sub_geom_id) {
            match item.ifc_type {
                IfcType::IfcFacetedBrep | IfcType::IfcFacetedBrepWithVoids => {
                    if let Some(shell_id) = item.get_ref(0) {
                        if let Some(&app) = item_styles.get(&shell_id) {
                            return Some(app);
                        }
                    }
                }
                IfcType::IfcBooleanResult | IfcType::IfcBooleanClippingResult => {
                    if let Some(op1) = item.get_ref(1) {
                        if let Some(&app) = item_styles.get(&op1) {
                            return Some(app);
                        }
                    }
                }
                IfcType::IfcShellBasedSurfaceModel | IfcType::IfcFaceBasedSurfaceModel => {
                    if let Some(refs) = item.get_refs(0) {
                        for rid in refs {
                            if let Some(&app) = item_styles.get(&rid) {
                                return Some(app);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // 4. IFC4 IfcShapeAspect -> IfcMaterialConstituentSet -> IfcMaterialDefinitionRepresentation.
    if let Some(aspect_name) = shape_aspect_items.get(&sub_geom_id) {
        let constituents = elem_constituents
            .get(&elem_id)
            .or_else(|| elem_type_id.and_then(|tid| elem_constituents.get(&tid)));
        if let Some(cmap) = constituents {
            if let Some((mat_name, mid)) = cmap.get(aspect_name) {
                if let Some(&app) = mat_styles.get(mid) {
                    return Some(app);
                }
                if is_glass_name(aspect_name) || is_glass_name(mat_name) {
                    return Some(SurfaceAppearance {
                        rgb: [132, 206, 238],
                        opacity: Some(0.38),
                    });
                }
            }
        }
        if is_glass_name(aspect_name) {
            return Some(SurfaceAppearance {
                rgb: [132, 206, 238],
                opacity: Some(0.38),
            });
        }
    }
    None
}

fn resolve_product_appearance(
    ent: &DecodedEntity,
    item_styles: &HashMap<u32, SurfaceAppearance>,
    mat_styles: &HashMap<u32, SurfaceAppearance>,
    primary_mat_id: Option<u32>,
    decoder: &mut EntityDecoder,
) -> Option<SurfaceAppearance> {
    if !item_styles.is_empty() {
        if let Some(rep_id) = ent.get_ref(6) {
            if let Ok(pds) = decoder.decode_by_id(rep_id) {
                if let Some(sreps) = pds.get_refs(2) {
                    for sr_id in sreps {
                        if let Ok(sr) = decoder.decode_by_id(sr_id) {
                            if let Some(items) = sr.get_refs(3) {
                                for iid in items {
                                    if let Some(&app) = item_styles.get(&iid) {
                                        return Some(app);
                                    }
                                    // Check one level into IfcMappedItem -> MappingSource -> MappedRepresentation -> Items
                                    if let Ok(item) = decoder.decode_by_id(iid) {
                                        if item.ifc_type == IfcType::IfcMappedItem {
                                            if let Some(src_id) = item.get_ref(0) {
                                                if let Ok(rmap) = decoder.decode_by_id(src_id) {
                                                    if let Some(mrep_id) = rmap.get_ref(1) {
                                                        if let Ok(mrep) =
                                                            decoder.decode_by_id(mrep_id)
                                                        {
                                                            if let Some(mitems) = mrep.get_refs(3) {
                                                                for miid in mitems {
                                                                    if let Some(&app) =
                                                                        item_styles.get(&miid)
                                                                    {
                                                                        return Some(app);
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    primary_mat_id.and_then(|mid| mat_styles.get(&mid).copied())
}

#[derive(Debug, Clone, Default)]
struct ElementQuantities {
    /// All parsed quantities as `"Qto_Name.QtyName" -> value_in_SI`
    raw: BTreeMap<String, f64>,
    areas: Vec<(String, f64)>,
    volumes: Vec<(String, f64)>,
    lengths: Vec<(String, f64)>,
}

impl ElementQuantities {
    fn pick_named(list: &[(String, f64)], preferred: &[&str]) -> Option<f64> {
        for &want in preferred {
            if let Some((_, v)) = list
                .iter()
                .find(|(n, v)| n.eq_ignore_ascii_case(want) && *v > 1e-6)
            {
                return Some(*v);
            }
        }
        list.iter().find(|(_, v)| *v > 1e-6).map(|(_, v)| *v)
    }

    fn to_top_level_json(&self, cls_name: &str) -> Option<Value> {
        let area_prefs: &[&str] = match cls_name {
            "IfcSpace" => &["NetFloorArea", "GrossFloorArea", "NetArea", "GrossArea", "Area"],
            "IfcSlab" | "IfcRoof" | "IfcCovering" => &[
                "NetArea",
                "GrossArea",
                "GrossFloorArea",
                "NetFloorArea",
                "Area",
            ],
            "IfcWall" | "IfcWallStandardCase" | "IfcCurtainWall" => &[
                "GrossSideArea",
                "NetSideArea",
                "NetArea",
                "GrossArea",
                "Area",
            ],
            _ => &[
                "GrossFloorArea",
                "NetFloorArea",
                "NetArea",
                "GrossArea",
                "GrossSideArea",
                "NetSideArea",
                "Area",
            ],
        };
        let area = Self::pick_named(&self.areas, area_prefs);
        let volume = Self::pick_named(&self.volumes, &["NetVolume", "GrossVolume", "Volume"]);
        let length = Self::pick_named(
            &self.lengths,
            &["Length", "GrossLength", "NetLength", "Perimeter"],
        );
        let mut obj = Map::new();
        if let Some(a) = area {
            obj.insert("area_m2".into(), json!(round4(a)));
        }
        if let Some(v) = volume {
            obj.insert("volume_m3".into(), json!(round4(v)));
        }
        if let Some(l) = length {
            obj.insert("length_m".into(), json!(round4(l)));
        }
        if obj.is_empty() {
            None
        } else {
            Some(Value::Object(obj))
        }
    }

    fn to_ext_json(&self) -> Option<Value> {
        if self.raw.is_empty() {
            return None;
        }
        let mut obj = Map::new();
        for (k, v) in &self.raw {
            obj.insert(k.clone(), json!(round4(*v)));
        }
        Some(Value::Object(obj))
    }
}

/// Extracted 2D footprint & elevation span of an `IfcSpace` solid representation (in world meters).
struct SpaceFootprint {
    outer_xy_m: Vec<[f64; 2]>,
    holes_xy_m: Vec<Vec<[f64; 2]>>,
    z_min_m: f64,
    z_max_m: f64,
    centroid_xy_m: [f64; 2],
}

/// Upward-facing projected XY area in m² for a mesh (used as fallback for `IfcSpace` without `Qto_*`).
fn compute_upward_area_m2(verts_m: &[[f64; 3]], faces: &[[usize; 3]]) -> f64 {
    let mut area = 0.0;
    for &[a, b, c] in faces {
        let p0 = verts_m[a];
        let p1 = verts_m[b];
        let p2 = verts_m[c];
        let ab = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let ac = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
        let cx = ab[1] * ac[2] - ab[2] * ac[1];
        let cy = ab[2] * ac[0] - ab[0] * ac[2];
        let cz = ab[0] * ac[1] - ab[1] * ac[0];
        let len = (cx * cx + cy * cy + cz * cz).sqrt();
        if len > 1e-9 && (cz / len) > 0.7 {
            area += 0.5 * cz.abs();
        }
    }
    area
}

fn signed_area_xy_m2(loop_xy: &[[f64; 2]]) -> f64 {
    if loop_xy.len() < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    for i in 0..loop_xy.len() {
        let a = loop_xy[i];
        let b = loop_xy[(i + 1) % loop_xy.len()];
        s += a[0] * b[1] - b[0] * a[1];
    }
    s * 0.5
}

fn simplify_collinear_xy(pts: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    if pts.len() <= 3 {
        return pts;
    }
    let mut out: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    let n = pts.len();
    for i in 0..n {
        let prev = pts[(i + n - 1) % n];
        let cur = pts[i];
        let next = pts[(i + 1) % n];
        let dx1 = cur[0] - prev[0];
        let dy1 = cur[1] - prev[1];
        let dx2 = next[0] - cur[0];
        let dy2 = next[1] - cur[1];
        let len1 = (dx1 * dx1 + dy1 * dy1).sqrt();
        let len2 = (dx2 * dx2 + dy2 * dy2).sqrt();
        if len1 < 1e-4 || len2 < 1e-4 {
            continue;
        }
        let cross = (dx1 * dy2 - dy1 * dx2).abs();
        let dot = dx1 * dx2 + dy1 * dy2;
        // Skip collinear continuation vertices (sin(theta) < 1e-3 and same direction)
        if cross / (len1 * len2) < 1e-3 && dot > 0.0 {
            continue;
        }
        out.push(cur);
    }
    if out.len() >= 3 { out } else { pts }
}

/// Extract clean 2D horizontal footprint loops (outer + holes) and Z bounds from a tessellated `IfcSpace`.
fn extract_space_footprint_m(verts_m: &[[f64; 3]], faces: &[[usize; 3]]) -> Option<SpaceFootprint> {
    if verts_m.len() < 3 || faces.is_empty() {
        return None;
    }
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for v in verts_m {
        if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
            continue;
        }
        z_min = z_min.min(v[2]);
        z_max = z_max.max(v[2]);
        min_x = min_x.min(v[0]);
        max_x = max_x.max(v[0]);
        min_y = min_y.min(v[1]);
        max_y = max_y.max(v[1]);
    }
    if !z_min.is_finite() || !z_max.is_finite() {
        return None;
    }

    type GridPt = (i64, i64);
    // Quantize XY to 0.5 mm grid so shared interior cap edges cancel even across duplicate vertices.
    let quant = |p: [f64; 3]| -> GridPt {
        ((p[0] * 2000.0).round() as i64, (p[1] * 2000.0).round() as i64)
    };

    let collect_cap_loops = |want_upward: bool| -> Vec<Vec<[f64; 2]>> {
        let mut edge_counts: HashMap<(GridPt, GridPt), i32> = HashMap::new();
        let mut coords: HashMap<GridPt, [f64; 2]> = HashMap::new();

        for &[a, b, c] in faces {
            let p0 = verts_m[a];
            let p1 = verts_m[b];
            let p2 = verts_m[c];
            let ab = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
            let ac = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
            let cx = ab[1] * ac[2] - ab[2] * ac[1];
            let cy = ab[2] * ac[0] - ab[0] * ac[2];
            let cz = ab[0] * ac[1] - ab[1] * ac[0];
            let len = (cx * cx + cy * cy + cz * cz).sqrt();
            if len <= 1e-9 {
                continue;
            }
            let nz = cz / len;
            let keep = if want_upward { nz > 0.7 } else { nz < -0.7 };
            if !keep {
                continue;
            }
            let q0 = quant(p0);
            let q1 = quant(p1);
            let q2 = quant(p2);
            if q0 == q1 || q1 == q2 || q2 == q0 {
                continue;
            }
            coords.entry(q0).or_insert([p0[0], p0[1]]);
            coords.entry(q1).or_insert([p1[0], p1[1]]);
            coords.entry(q2).or_insert([p2[0], p2[1]]);

            // Orient every cap triangle CCW in XY so shared edges always cancel oppositely.
            let tri_edges = if want_upward {
                [(q0, q1), (q1, q2), (q2, q0)]
            } else {
                [(q0, q2), (q2, q1), (q1, q0)]
            };
            for (u, v) in tri_edges {
                if let Some(rev) = edge_counts.get_mut(&(v, u)) {
                    if *rev > 0 {
                        *rev -= 1;
                        if *rev == 0 {
                            edge_counts.remove(&(v, u));
                        }
                        continue;
                    }
                }
                *edge_counts.entry((u, v)).or_insert(0) += 1;
            }
        }

        // Build adjacency list from surviving boundary half-edges
        let mut adj: HashMap<GridPt, Vec<GridPt>> = HashMap::new();
        for ((u, v), cnt) in edge_counts {
            for _ in 0..cnt {
                adj.entry(u).or_default().push(v);
            }
        }

        let mut loops: Vec<Vec<[f64; 2]>> = Vec::new();
        while let Some(&start) = adj.iter().find(|(_, vs)| !vs.is_empty()).map(|(k, _)| k) {
            let mut ring_q: Vec<GridPt> = vec![start];
            let mut cur = start;
            let mut steps = 0usize;
            while steps < 10_000 {
                steps += 1;
                let next_opt = adj.get_mut(&cur).and_then(|vs| vs.pop());
                let Some(nxt) = next_opt else {
                    break;
                };
                if nxt == start {
                    break;
                }
                ring_q.push(nxt);
                cur = nxt;
            }
            if ring_q.len() >= 3 {
                let raw_pts: Vec<[f64; 2]> = ring_q
                    .into_iter()
                    .filter_map(|q| coords.get(&q).copied())
                    .collect();
                let simp = simplify_collinear_xy(raw_pts);
                if simp.len() >= 3 && signed_area_xy_m2(&simp).abs() > 1e-4 {
                    loops.push(simp);
                }
            }
        }
        loops
    };

    let mut loops = collect_cap_loops(true);
    if loops.is_empty() {
        loops = collect_cap_loops(false);
    }

    let centroid_bbox = [(min_x + max_x) * 0.5, (min_y + max_y) * 0.5];
    if loops.is_empty() {
        // Fallback to XY bounding box rectangle when mesh has no horizontal cap faces
        if (max_x - min_x) > 0.05 && (max_y - min_y) > 0.05 {
            return Some(SpaceFootprint {
                outer_xy_m: vec![
                    [min_x, min_y],
                    [max_x, min_y],
                    [max_x, max_y],
                    [min_x, max_y],
                ],
                holes_xy_m: Vec::new(),
                z_min_m: z_min,
                z_max_m: z_max,
                centroid_xy_m: centroid_bbox,
            });
        }
        return None;
    }

    // Sort by absolute area descending: largest loop is the outer boundary, smaller negative-area loops are holes
    loops.sort_by(|a, b| {
        signed_area_xy_m2(b)
            .abs()
            .total_cmp(&signed_area_xy_m2(a).abs())
    });
    let mut outer = loops.remove(0);
    if signed_area_xy_m2(&outer) < 0.0 {
        outer.reverse();
    }
    let mut holes: Vec<Vec<[f64; 2]>> = Vec::new();
    for lp in loops {
        if signed_area_xy_m2(&lp) < -1e-4 {
            holes.push(lp);
        }
    }

    // Centroid of outer polygon (falls back to bbox center if degenerate)
    let mut cx = 0.0;
    let mut cy = 0.0;
    let area2 = signed_area_xy_m2(&outer) * 2.0;
    let centroid = if area2.abs() > 1e-6 {
        for i in 0..outer.len() {
            let a = outer[i];
            let b = outer[(i + 1) % outer.len()];
            let cr = a[0] * b[1] - b[0] * a[1];
            cx += (a[0] + b[0]) * cr;
            cy += (a[1] + b[1]) * cr;
        }
        let denom = 3.0 * area2;
        [cx / denom, cy / denom]
    } else {
        centroid_bbox
    };

    Some(SpaceFootprint {
        outer_xy_m: outer,
        holes_xy_m: holes,
        z_min_m: z_min,
        z_max_m: z_max,
        centroid_xy_m: centroid,
    })
}

fn xy_loop_to_ir_curve_loop(
    pts_xy_m: &[[f64; 2]],
    z_m: f64,
    geom_scale: f64,
    offset: [f64; 3],
) -> Vec<Value> {
    let z_out = round4(z_m * geom_scale + offset[2]);
    let n = pts_xy_m.len();
    let mut segs = Vec::with_capacity(n);
    for i in 0..n {
        let a = pts_xy_m[i];
        let b = pts_xy_m[(i + 1) % n];
        segs.push(json!({
            "type": "line",
            "start": [
                round4(a[0] * geom_scale + offset[0]),
                round4(a[1] * geom_scale + offset[1]),
                z_out
            ],
            "end": [
                round4(b[0] * geom_scale + offset[0]),
                round4(b[1] * geom_scale + offset[1]),
                z_out
            ]
        }));
    }
    segs
}

/// Summary statistics from [`parse_ifc`], including counts of skipped elements by IFC class.
#[derive(Debug, Clone, Default)]
pub struct IfcParseStats {
    pub total_products: usize,
    pub exported_products: usize,
    pub exported_spaces: usize,
    pub exported_levels: usize,
    pub skipped_no_geometry: usize,
    pub skipped_mesh_failed: usize,
    pub skipped_count: usize,
    pub skipped_classes: BTreeMap<String, usize>,
}

impl IfcParseStats {
    pub fn skipped_without_geometry(&self) -> usize {
        self.skipped_no_geometry + self.skipped_mesh_failed
    }

    fn record_skipped(&mut self, cls_name: &str) {
        *self.skipped_classes.entry(cls_name.to_string()).or_insert(0) += 1;
        self.skipped_count += 1;
    }
}

/// Model basepoint & optional georeferencing extracted from an IFC file.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IfcBasepointInfo {
    /// Model origin in world meters (Z-up) derived from `IfcSite` or `IfcBuilding` placement
    /// (falls back to `[0.0, 0.0, 0.0]`), plus any importer `--offset`.
    pub origin_m: [f64; 3],
    /// Origin provenance: `"ifc_site"`, `"ifc_building"`, or `"origin"`.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs_name: Option<String>,
    /// Projected map coordinates `(Eastings, Northings, OrthogonalHeight)` in meters if georeferenced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_coords_m: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub true_north_deg: Option<f64>,
}

/// Complete output returned by [`parse_ifc_full`].
#[derive(Debug, Clone)]
pub struct IfcParseOutput {
    pub elements: Vec<Value>,
    pub meta: Value,
    pub stats: IfcParseStats,
    pub prebuilt_meshes: Option<PrebuiltMeshMap>,
    pub basepoint: IfcBasepointInfo,
    pub file_sha256: String,
}

enum SharedEntityIndex {
    Columnar(Arc<ColumnarEntityIndex>),
    HashMap(Arc<EntityIndex>),
}

impl SharedEntityIndex {
    fn from_content(content: &str) -> Self {
        match ColumnarEntityIndex::from_scan(content.as_bytes()) {
            Ok(col) => Self::Columnar(Arc::new(col)),
            Err(_) => Self::HashMap(Arc::new(build_entity_index(content))),
        }
    }

    fn decoder<'a>(&self, content: &'a str) -> EntityDecoder<'a> {
        match self {
            Self::Columnar(idx) => EntityDecoder::with_arc_columnar_index(content, Arc::clone(idx)),
            Self::HashMap(idx) => EntityDecoder::with_arc_index(content, Arc::clone(idx)),
        }
    }
}

pub struct IfcImportOptions<'a> {
    pub out_units: &'a str,
    pub offset: [f64; 3],
    pub default_level: &'a str,
    pub class_filter: Option<&'a HashSet<String>>,
    pub as_family: bool,
    pub include_levels: bool,
    pub psets_to_params: bool,
    pub blobs_dir: &'a Path,
    pub inline_face_limit: i64,
    pub write_blobs: bool,
    pub prebuilt_meshes_only: bool,
}

pub fn parse_ifc(
    path: &Path,
    opts: &IfcImportOptions<'_>,
    mesh_stats: &mut MeshStats,
) -> Result<(Vec<Value>, Value, IfcParseStats), String> {
    let out = parse_ifc_full(path, opts, mesh_stats)?;
    Ok((out.elements, out.meta, out.stats))
}

pub fn parse_ifc_full(
    path: &Path,
    opts: &IfcImportOptions<'_>,
    mesh_stats: &mut MeshStats,
) -> Result<IfcParseOutput, String> {
    let raw_bytes = fs::read(path)
        .map_err(|e| format!("Failed reading IFC '{}': {}", path.display(), e))?;
    let file_sha256 = sha256_hex(&raw_bytes);
    let content = decode_ifc_bytes(raw_bytes);
    let schema_name = declared_schema_bounded(content.as_bytes())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "IFC4".to_string());

    let shared_index = SharedEntityIndex::from_content(&content);
    let mut decoder = shared_index.decoder(&content);

    // Probe unit scale and large-coordinate RTC offset (e.g. MSK/UTM survey coordinates).
    let probe_router = GeometryRouter::with_units(&content, &mut decoder);
    let file_to_m = probe_router.unit_scale();
    let rtc = probe_router
        .detect_rtc_offset_for_file(content.as_bytes(), &mut decoder)
        .map(|v| v.offset())
        .unwrap_or((0.0, 0.0, 0.0));

    let dedup_cache = GeometryRouter::new_dedup_cache();
    let mapped_cache = GeometryRouter::new_mapped_item_cache();
    let brep_cache = GeometryRouter::new_brep_signature_cache();

    let make_worker_router = || {
        let mut r = GeometryRouter::from_config(RouterConfig {
            unit_scale: file_to_m,
            rtc_offset: rtc,
            local_frame: Some(true),
            ..RouterConfig::default()
        });
        r.enable_content_dedup_shared(Arc::clone(&dedup_cache));
        r.enable_shared_mapped_item_cache(Arc::clone(&mapped_cache));
        r.enable_shared_brep_signature_cache(brep_cache.clone());
        r
    };
    let router = make_worker_router();

    let geom_scale = if opts.out_units == "mm" { 1000.0 } else { 1.0 };
    let offset_mm = if opts.out_units == "mm" {
        opts.offset
    } else {
        [
            opts.offset[0] * 1000.0,
            opts.offset[1] * 1000.0,
            opts.offset[2] * 1000.0,
        ]
    };
    let storey_scale = file_to_m * geom_scale;

    // Pass 1: Scan STEP entities to gather storeys, spaces, spatial containment/aggregation,
    // voids, psets/quantities, types, materials, styles, aspects, basepoints, and geometric products.
    let mut project_id: Option<u32> = None;
    let mut site_ids: Vec<u32> = Vec::new();
    let mut building_ids: Vec<u32> = Vec::new();
    let mut storey_ids: Vec<u32> = Vec::new();
    let mut space_ids: Vec<u32> = Vec::new();
    let mut zone_ids: Vec<u32> = Vec::new();
    let mut rel_contain_ids: Vec<u32> = Vec::new();
    let mut rel_agg_ids: Vec<u32> = Vec::new();
    let mut rel_group_ids: Vec<u32> = Vec::new();
    let mut rel_void_ids: Vec<u32> = Vec::new();
    let mut rel_fill_ids: Vec<u32> = Vec::new();
    let mut rel_pset_ids: Vec<u32> = Vec::new();
    let mut rel_type_ids: Vec<u32> = Vec::new();
    let mut rel_mat_ids: Vec<u32> = Vec::new();
    let mut styled_item_ids: Vec<u32> = Vec::new();
    let mut indexed_colour_map_ids: Vec<u32> = Vec::new();
    let mut shape_aspect_ids: Vec<u32> = Vec::new();
    let mut mat_rep_ids: Vec<u32> = Vec::new();
    let mut georef_candidates: Vec<(u32, IfcType)> = Vec::new();
    let mut product_ids: Vec<(u32, String)> = Vec::new();
    let mut scan_skipped_classes: BTreeMap<String, usize> = BTreeMap::new();

    let mut scanner = EntityScanner::new(&content);
    while let Some((id, type_name, _, _)) = scanner.next_entity() {
        if let Some(gt) = GeoRefExtractor::candidate_type(type_name) {
            georef_candidates.push((id, gt));
        }
        let ifc_type = IfcType::from_str(type_name);
        match ifc_type {
            IfcType::IfcProject => {
                if project_id.is_none() {
                    project_id = Some(id);
                }
            }
            IfcType::IfcSite => site_ids.push(id),
            IfcType::IfcBuilding => building_ids.push(id),
            IfcType::IfcBuildingStorey => storey_ids.push(id),
            IfcType::IfcSpace => space_ids.push(id),
            // Revit Area Schemes / zone groupings are often exported as IfcGroup (supertype of IfcZone)
            // linked to IfcSpace via IfcRelAssignsToGroup; collect both so `params.IfcZone` matches either.
            IfcType::IfcZone | IfcType::IfcGroup => zone_ids.push(id),
            IfcType::IfcRelContainedInSpatialStructure => rel_contain_ids.push(id),
            IfcType::IfcRelAggregates => rel_agg_ids.push(id),
            IfcType::IfcRelAssignsToGroup => rel_group_ids.push(id),
            IfcType::IfcRelVoidsElement => rel_void_ids.push(id),
            IfcType::IfcRelFillsElement => rel_fill_ids.push(id),
            IfcType::IfcRelDefinesByProperties => rel_pset_ids.push(id),
            IfcType::IfcRelDefinesByType => rel_type_ids.push(id),
            IfcType::IfcRelAssociatesMaterial => rel_mat_ids.push(id),
            IfcType::IfcStyledItem => styled_item_ids.push(id),
            IfcType::IfcIndexedColourMap => indexed_colour_map_ids.push(id),
            IfcType::IfcShapeAspect => shape_aspect_ids.push(id),
            IfcType::IfcMaterialDefinitionRepresentation => mat_rep_ids.push(id),
            _ => {
                if has_geometry_by_name(type_name) {
                    product_ids.push((id, ifc_type.name().to_string()));
                } else if ifc_type.is_subtype_of(IfcType::IfcProduct) {
                    // Non-meshed IFC product subtypes (e.g. IfcExternalSpatialElement,
                    // IfcFacility, IfcFacilityPart, IfcSpatialElement) are not imported into IR;
                    // record them explicitly instead of silently dropping them.
                    *scan_skipped_classes
                        .entry(ifc_type.name().to_string())
                        .or_insert(0) += 1;
                }
            }
        }
    }

    // Extract IFC model basepoint (IfcSite -> IfcBuilding -> origin) + optional georeferencing.
    let mut basepoint = IfcBasepointInfo {
        origin_m: [
            round4(offset_mm[0] * 0.001),
            round4(offset_mm[1] * 0.001),
            round4(offset_mm[2] * 0.001),
        ],
        source: "origin".to_string(),
        crs_name: None,
        map_coords_m: None,
        true_north_deg: None,
    };
    let mut resolved_bp: Option<([f64; 3], &'static str)> = None;
    for &sid in &site_ids {
        if let Ok(ent) = decoder.decode_by_id(sid) {
            if let Ok(m) = probe_router.resolve_scaled_placement(&ent, &mut decoder) {
                if m[12].is_finite() && m[13].is_finite() && m[14].is_finite() {
                    resolved_bp = Some(([m[12], m[13], m[14]], "ifc_site"));
                    break;
                }
            }
        }
    }
    if resolved_bp.is_none() {
        for &bid in &building_ids {
            if let Ok(ent) = decoder.decode_by_id(bid) {
                if let Ok(m) = probe_router.resolve_scaled_placement(&ent, &mut decoder) {
                    if m[12].is_finite() && m[13].is_finite() && m[14].is_finite() {
                        resolved_bp = Some(([m[12], m[13], m[14]], "ifc_building"));
                        break;
                    }
                }
            }
        }
    }
    if let Some((pt, src)) = resolved_bp {
        basepoint.origin_m = [
            round4(pt[0] + offset_mm[0] * 0.001),
            round4(pt[1] + offset_mm[1] * 0.001),
            round4(pt[2] + offset_mm[2] * 0.001),
        ];
        basepoint.source = src.to_string();
    }
    if !georef_candidates.is_empty() {
        if let Ok(Some(georef)) = GeoRefExtractor::extract(&mut decoder, &georef_candidates) {
            if georef.has_georef() {
                let map_scale = georef.map_unit_scale.unwrap_or(file_to_m);
                basepoint.crs_name = georef.crs_name.clone();
                basepoint.map_coords_m = Some([
                    round4(georef.eastings * map_scale),
                    round4(georef.northings * map_scale),
                    round4(georef.orthogonal_height * map_scale),
                ]);
                let rot_deg = georef.rotation().to_degrees();
                if rot_deg.is_finite() && rot_deg.abs() > 1e-4 {
                    basepoint.true_north_deg = Some(round4(rot_deg));
                }
            }
        }
    }

    let unit_scales = extract_unit_scales(project_id, file_to_m, &mut decoder);

    // Decode storeys
    struct StoreyInfo {
        name: String,
        global_id: String,
        elev_out: f64,
    }
    let mut storeys_by_id: HashMap<u32, StoreyInfo> = HashMap::new();
    let mut storeys_list: Vec<(f64, u32)> = Vec::new();
    for sid in storey_ids {
        if let Ok(ent) = decoder.decode_by_id(sid) {
            let gid = ent.get_string(0).unwrap_or("").to_string();
            let name = ent
                .get_string(2)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| ent.get_string(7).filter(|s| !s.trim().is_empty()))
                .unwrap_or(if gid.is_empty() { "Level" } else { &gid })
                .to_string();
            let raw_elev = ent.get_float(9).unwrap_or(0.0);
            let elev_out = raw_elev * storey_scale + opts.offset[2];
            storeys_list.push((raw_elev, sid));
            storeys_by_id.insert(
                sid,
                StoreyInfo {
                    name,
                    global_id: gid,
                    elev_out,
                },
            );
        }
    }
    storeys_list.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Build element -> storey map from both IfcRelContainedInSpatialStructure and IfcRelAggregates
    // (IfcSpace and sub-assemblies like stair flights / curtain-wall plates attach via IfcRelAggregates).
    let mut elem_storey: HashMap<u32, u32> = HashMap::new();
    for rid in rel_contain_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            if let (Some(elems), Some(st_id)) = (rel.get_refs(4), rel.get_ref(5)) {
                for eid in elems {
                    elem_storey.insert(eid, st_id);
                }
            }
        }
    }
    let mut parent_by_child: HashMap<u32, u32> = HashMap::new();
    for rid in rel_agg_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            if let (Some(parent_id), Some(children)) = (rel.get_ref(4), rel.get_refs(5)) {
                for cid in children {
                    parent_by_child.insert(cid, parent_id);
                    if storeys_by_id.contains_key(&parent_id) {
                        elem_storey.entry(cid).or_insert(parent_id);
                    }
                }
            }
        }
    }
    // Propagate storey membership from aggregated parents (e.g. IfcCurtainWall -> IfcPlate/IfcMember)
    let agg_children: Vec<u32> = parent_by_child.keys().copied().collect();
    for cid in agg_children {
        if elem_storey.contains_key(&cid) {
            continue;
        }
        let mut cur = cid;
        for _ in 0..6 {
            let Some(&par) = parent_by_child.get(&cur) else {
                break;
            };
            if storeys_by_id.contains_key(&par) {
                elem_storey.insert(cid, par);
                break;
            }
            if let Some(&st_id) = elem_storey.get(&par) {
                elem_storey.insert(cid, st_id);
                break;
            }
            cur = par;
        }
    }

    // Build host -> opening void index for CSG boolean wall/slab cuts AND
    // opening -> host + filling element -> host maps (IfcRelFillsElement -> IfcRelVoidsElement)
    // so hosted inserts (IfcDoor / IfcWindow) carry `host_sync_key` pointing to their host wall.
    let mut void_index: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    let mut opening_to_host: HashMap<u32, u32> = HashMap::new();
    for rid in rel_void_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            if let (Some(host_id), Some(op_id)) = (rel.get_ref(4), rel.get_ref(5)) {
                void_index.entry(host_id).or_default().push(op_id);
                opening_to_host.insert(op_id, host_id);
            }
        }
    }
    let mut elem_host_id: HashMap<u32, u32> = HashMap::new();
    for rid in rel_fill_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            if let (Some(op_id), Some(fill_id)) = (rel.get_ref(4), rel.get_ref(5)) {
                if let Some(&host_id) = opening_to_host.get(&op_id) {
                    elem_host_id.insert(fill_id, host_id);
                }
            }
        }
    }

    // Build element -> Pset_* AND element -> Qto_* quantities from IfcRelDefinesByProperties
    let mut elem_psets: HashMap<u32, BTreeMap<String, Value>> = HashMap::new();
    let mut elem_quantities: HashMap<u32, ElementQuantities> = HashMap::new();
    for rid in rel_pset_ids {
        let Ok(rel) = decoder.decode_by_id(rid) else {
            continue;
        };
        let (Some(obj_ids), Some(pdef_id)) = (rel.get_refs(4), rel.get_ref(5)) else {
            continue;
        };
        let Ok(pdef) = decoder.decode_by_id(pdef_id) else {
            continue;
        };
        match pdef.ifc_type {
            IfcType::IfcPropertySet => {
                let pset_name = pdef.get_string(2).unwrap_or("Pset").to_string();
                let Some(prop_ids) = pdef.get_refs(4) else {
                    continue;
                };
                let mut kv_pairs: Vec<(String, Value)> = Vec::new();
                for pid in prop_ids {
                    if let Ok(prop) = decoder.decode_by_id(pid) {
                        if let (Some(pname), Some(val_attr)) = (prop.get_string(0), prop.get(2)) {
                            if let Some(jval) = attr_to_json_scalar(val_attr) {
                                kv_pairs.push((format!("{}.{}", pset_name, pname), jval));
                            }
                        }
                    }
                }
                if !kv_pairs.is_empty() {
                    for oid in obj_ids {
                        let entry = elem_psets.entry(oid).or_default();
                        for (k, v) in &kv_pairs {
                            entry.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            IfcType::IfcElementQuantity => {
                let qto_name = pdef
                    .get_string(2)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Qto")
                    .to_string();
                let Some(qty_ids) = pdef.get_refs(5) else {
                    continue;
                };
                let mut parsed_areas: Vec<(String, f64)> = Vec::new();
                let mut parsed_vols: Vec<(String, f64)> = Vec::new();
                let mut parsed_lens: Vec<(String, f64)> = Vec::new();
                let mut parsed_raw: Vec<(String, f64)> = Vec::new();

                for qid in qty_ids {
                    let Ok(qent) = decoder.decode_by_id(qid) else {
                        continue;
                    };
                    let Some(qname) = qent.get_string(0).map(str::trim).filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let Some(raw_val) = qent.get(3).and_then(attr_to_f64) else {
                        continue;
                    };
                    let unit_override = qent
                        .get_ref(2)
                        .and_then(|uid| decoder.decode_by_id(uid).ok())
                        .and_then(|ue| resolve_named_unit_scale(&ue, &mut decoder))
                        .map(|(_, f)| f);
                    match qent.ifc_type {
                        IfcType::IfcQuantityArea => {
                            let val_m2 = raw_val * unit_override.unwrap_or(unit_scales.area_to_m2);
                            if val_m2.is_finite() {
                                parsed_areas.push((qname.to_string(), val_m2));
                                parsed_raw.push((format!("{}.{}", qto_name, qname), val_m2));
                            }
                        }
                        IfcType::IfcQuantityVolume => {
                            let val_m3 =
                                raw_val * unit_override.unwrap_or(unit_scales.volume_to_m3);
                            if val_m3.is_finite() {
                                parsed_vols.push((qname.to_string(), val_m3));
                                parsed_raw.push((format!("{}.{}", qto_name, qname), val_m3));
                            }
                        }
                        IfcType::IfcQuantityLength => {
                            let val_m =
                                raw_val * unit_override.unwrap_or(unit_scales.length_to_m);
                            if val_m.is_finite() {
                                parsed_lens.push((qname.to_string(), val_m));
                                parsed_raw.push((format!("{}.{}", qto_name, qname), val_m));
                            }
                        }
                        _ => {}
                    }
                }
                if !parsed_raw.is_empty() {
                    for oid in obj_ids {
                        let entry = elem_quantities.entry(oid).or_default();
                        for (k, v) in &parsed_raw {
                            entry.raw.insert(k.clone(), *v);
                        }
                        entry.areas.extend(parsed_areas.iter().cloned());
                        entry.volumes.extend(parsed_vols.iter().cloned());
                        entry.lengths.extend(parsed_lens.iter().cloned());
                    }
                }
            }
            _ => {}
        }
    }

    // Build element -> (type_id, type_name) map
    let mut elem_types: HashMap<u32, String> = HashMap::new();
    let mut elem_type_ids: HashMap<u32, u32> = HashMap::new();
    for rid in rel_type_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            if let (Some(obj_ids), Some(tid)) = (rel.get_refs(4), rel.get_ref(5)) {
                if let Ok(tent) = decoder.decode_by_id(tid) {
                    let tname_opt = tent
                        .get_string(2)
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.trim().to_string());
                    for oid in obj_ids {
                        elem_type_ids.insert(oid, tid);
                        if let Some(ref tstr) = tname_opt {
                            elem_types.insert(oid, tstr.clone());
                        }
                    }
                }
            }
        }
    }

    // Build object/type -> (material_name, primary_material_id) AND IfcMaterialConstituentSet map
    let mut elem_materials: HashMap<u32, (String, Option<u32>)> = HashMap::new();
    let mut elem_constituents: HashMap<u32, HashMap<String, (String, u32)>> = HashMap::new();
    for rid in rel_mat_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            if let (Some(obj_ids), Some(mat_id)) = (rel.get_refs(4), rel.get_ref(5)) {
                if let Some(mat_info) = resolve_material_select(mat_id, &mut decoder) {
                    for &oid in &obj_ids {
                        elem_materials.entry(oid).or_insert_with(|| mat_info.clone());
                    }
                }
                if let Some(cmap) = extract_material_constituents(mat_id, &mut decoder) {
                    for oid in obj_ids {
                        elem_constituents.entry(oid).or_insert_with(|| cmap.clone());
                    }
                }
            }
        }
    }

    // Build representation item -> surface appearance from IfcStyledItem + IfcIndexedColourMap
    let mut item_styles: HashMap<u32, SurfaceAppearance> = HashMap::new();
    for sid in styled_item_ids {
        if let Ok(ent) = decoder.decode_by_id(sid) {
            if let Some(target_item) = ent.get_ref(0) {
                if let Some(app) = extract_styled_item_appearance(&ent, &mut decoder) {
                    item_styles
                        .entry(target_item)
                        .and_modify(|prev| {
                            if prev.opacity.is_none() && app.opacity.is_some() {
                                *prev = app;
                            }
                        })
                        .or_insert(app);
                }
            }
        }
    }
    for icm_id in indexed_colour_map_ids {
        if let Ok(ent) = decoder.decode_by_id(icm_id) {
            if let Some((target_item, app)) =
                extract_indexed_colour_map_appearance(&ent, &mut decoder)
            {
                item_styles.entry(target_item).or_insert(app);
            }
        }
    }

    // Build representation item -> lowercase IfcShapeAspect.Name for IFC4 constituent styling
    let mut shape_aspect_items: HashMap<u32, String> = HashMap::new();
    for sa_id in shape_aspect_ids {
        if let Ok(sa) = decoder.decode_by_id(sa_id) {
            let Some(aname) = sa
                .get_string(1)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_lowercase)
            else {
                continue;
            };
            if let Some(sreps) = sa.get_refs(0) {
                for sr_id in sreps {
                    if let Ok(sr) = decoder.decode_by_id(sr_id) {
                        if let Some(items) = sr.get_refs(3) {
                            for iid in items {
                                shape_aspect_items.entry(iid).or_insert_with(|| aname.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    // Build IfcMaterial -> surface appearance from IfcMaterialDefinitionRepresentation
    let mut mat_styles: HashMap<u32, SurfaceAppearance> = HashMap::new();
    for mrid in mat_rep_ids {
        if let Ok(mr) = decoder.decode_by_id(mrid) {
            let (Some(reps), Some(mat_id)) = (mr.get_refs(2), mr.get_ref(3)) else {
                continue;
            };
            'rep_loop: for rep_id in reps {
                if let Ok(rep) = decoder.decode_by_id(rep_id) {
                    if let Some(items) = rep.get_refs(3) {
                        for item_id in items {
                            if let Ok(styled) = decoder.decode_by_id(item_id) {
                                if let Some(app) =
                                    extract_styled_item_appearance(&styled, &mut decoder)
                                {
                                    mat_styles.entry(mat_id).or_insert(app);
                                    break 'rep_loop;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let mut elements: Vec<Value> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut unique_key = |base: &str| -> String {
        let k = sanitize_key(base);
        if seen_keys.insert(k.clone()) {
            return k;
        }
        let mut i = 2usize;
        loop {
            let cand = format!("{}_{}", k, i);
            if seen_keys.insert(cand.clone()) {
                return cand;
            }
            i += 1;
        }
    };

    let mut ifc_stats = IfcParseStats::default();
    for (cls, cnt) in scan_skipped_classes {
        *ifc_stats.skipped_classes.entry(cls).or_insert(0) += cnt;
        ifc_stats.skipped_count += cnt;
    }
    let mut class_counts: BTreeMap<String, usize> = BTreeMap::new();

    // 1. Optional IR 'level' elements from IfcBuildingStorey
    if opts.include_levels {
        for (_, sid) in &storeys_list {
            if let Some(st) = storeys_by_id.get(sid) {
                let sk = unique_key(&format!("ifc:level/{}", st.name));
                elements.push(json!({
                    "sync_key": sk,
                    "kind": "level",
                    "name": st.name,
                    "ifc_guid": st.global_id,
                    "elevation": round4(st.elev_out),
                    "extensions": {
                        "ifc_class": "IfcBuildingStorey",
                        "ifc": {
                            "global_id": st.global_id,
                            "class": "IfcBuildingStorey",
                        }
                    }
                }));
                ifc_stats.exported_levels += 1;
            }
        }
    }

    // Build IfcZone lookup and space/element -> zone assignments via IfcRelAssignsToGroup
    #[derive(Clone)]
    struct ZoneInfo {
        id: u32,
        name: String,
        object_type: Option<String>,
    }
    let mut zones_by_id: HashMap<u32, ZoneInfo> = HashMap::new();
    for zid in zone_ids {
        if let Ok(ent) = decoder.decode_by_id(zid) {
            let zname = ent
                .get_string(2)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| ent.get_string(5).map(str::trim).filter(|s| !s.is_empty()))
                .map(String::from);
            let ztype = ent
                .get_string(4)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            if let Some(name) = zname {
                zones_by_id.insert(
                    zid,
                    ZoneInfo {
                        id: zid,
                        name,
                        object_type: ztype,
                    },
                );
            }
        }
    }
    let mut elem_zones: HashMap<u32, Vec<ZoneInfo>> = HashMap::new();
    if !zones_by_id.is_empty() {
        for rid in rel_group_ids {
            let Ok(rel) = decoder.decode_by_id(rid) else {
                continue;
            };
            let (Some(related_ids), Some(group_id)) = (rel.get_refs(4), rel.get_ref(6)) else {
                continue;
            };
            let Some(zinfo) = zones_by_id.get(&group_id) else {
                continue;
            };
            for oid in related_ids {
                let entry = elem_zones.entry(oid).or_default();
                if !entry.iter().any(|existing| existing.id == zinfo.id) {
                    entry.push(zinfo.clone());
                }
            }
        }
    }

    let insert_qto_params = |params: &mut Map<String, Value>, q: &ElementQuantities| {
        for (k, v) in &q.raw {
            if !v.is_finite() {
                continue;
            }
            let jv = json!(round4(*v));
            params.insert(k.clone(), jv.clone());
            if let Some(tail) = k.rsplit('.').next() {
                if !tail.is_empty() && tail != k {
                    params.entry(tail.to_string()).or_insert(jv);
                }
            }
        }
    };

    // 2. IfcSpace -> IR `kind: "room"` (for NIA / Placed Rooms / TEP zones without blocking 3D walls)
    let include_spaces = opts
        .class_filter
        .map(|cf| cf.contains("IfcSpace"))
        .unwrap_or(true);
    if !include_spaces {
        for _ in &space_ids {
            ifc_stats.record_skipped("IfcSpace");
        }
    }
    if include_spaces {
        for sp_id in space_ids {
            let Ok(ent) = decoder.decode_by_id(sp_id) else {
                ifc_stats.record_skipped("IfcSpace");
                continue;
            };
            let gid = ent
                .get_string(0)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("id_{}", sp_id));
            let sk = unique_key(&format!("ifc:IfcSpace/{}", gid));
            let raw_name = ent.get_string(2).map(str::trim).filter(|s| !s.is_empty());
            let description = ent.get_string(3).map(str::trim).filter(|s| !s.is_empty());
            let object_type = ent.get_string(4).map(str::trim).filter(|s| !s.is_empty());
            let long_name = ent.get_string(7).map(str::trim).filter(|s| !s.is_empty());
            let predefined_type = ent
                .get_enum(9)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("NOTDEFINED"));
            let display_name = match (long_name, raw_name) {
                (Some(ln), _) => ln.to_string(),
                (None, Some(rn)) => rn.to_string(),
                (None, None) => sk.clone(),
            };
            let storey_name = elem_storey
                .get(&sp_id)
                .and_then(|sid| storeys_by_id.get(sid))
                .map(|s| s.name.as_str())
                .unwrap_or(opts.default_level);

            let mut ifc_ext = Map::new();
            ifc_ext.insert("global_id".into(), Value::String(gid.clone()));
            ifc_ext.insert("class".into(), Value::String("IfcSpace".into()));
            ifc_ext.insert("storey".into(), Value::String(storey_name.to_string()));
            if let Some(rn) = raw_name {
                ifc_ext.insert("space_number".into(), Value::String(rn.to_string()));
            }
            if let Some(desc) = description {
                ifc_ext.insert("description".into(), Value::String(desc.to_string()));
            }
            if let Some(ot) = object_type {
                ifc_ext.insert("object_type".into(), Value::String(ot.to_string()));
            }
            if let Some(ln) = long_name {
                ifc_ext.insert("long_name".into(), Value::String(ln.to_string()));
            }
            if let Some(pt) = predefined_type {
                ifc_ext.insert("predefined_type".into(), Value::String(pt.to_string()));
            }

            let mut revit_params = Map::new();
            if let Some(rn) = raw_name {
                revit_params.insert("Number".into(), Value::String(rn.to_string()));
            }
            if let Some(ln) = long_name {
                revit_params.insert("LongName".into(), Value::String(ln.to_string()));
            }
            if let Some(desc) = description {
                revit_params.insert("Description".into(), Value::String(desc.to_string()));
            }
            if let Some(ot) = object_type {
                revit_params.insert("ObjectType".into(), Value::String(ot.to_string()));
            }
            if let Some(pt) = predefined_type {
                revit_params.insert("PredefinedType".into(), Value::String(pt.to_string()));
            }
            if let Some(zones) = elem_zones.get(&sp_id) {
                let mut zone_names: Vec<String> = Vec::new();
                let mut zone_types: Vec<String> = Vec::new();
                let mut zone_psets_obj = Map::new();
                for z in zones {
                    if !zone_names.iter().any(|x| x == &z.name) {
                        zone_names.push(z.name.clone());
                    }
                    if let Some(ref zt) = z.object_type {
                        if !zone_types.iter().any(|x| x == zt) {
                            zone_types.push(zt.clone());
                        }
                    }
                    if let Some(zps) = elem_psets.get(&z.id) {
                        for (zk, zv) in zps {
                            zone_psets_obj.insert(zk.clone(), zv.clone());
                            if opts.psets_to_params {
                                revit_params
                                    .entry(format!("IfcZone.{}", zk))
                                    .or_insert_with(|| zv.clone());
                            }
                        }
                    }
                }
                if !zone_names.is_empty() {
                    ifc_ext.insert(
                        "zones".into(),
                        Value::Array(
                            zone_names
                                .iter()
                                .cloned()
                                .map(Value::String)
                                .collect(),
                        ),
                    );
                    revit_params.insert("IfcZone".into(), Value::String(zone_names.join(", ")));
                }
                if !zone_types.is_empty() {
                    ifc_ext.insert(
                        "zone_types".into(),
                        Value::Array(
                            zone_types
                                .iter()
                                .cloned()
                                .map(Value::String)
                                .collect(),
                        ),
                    );
                    revit_params
                        .insert("IfcZoneType".into(), Value::String(zone_types.join(", ")));
                }
                if !zone_psets_obj.is_empty() {
                    ifc_ext.insert("zone_psets".into(), Value::Object(zone_psets_obj));
                }
            }
            if let Some(psets) = elem_psets.get(&sp_id) {
                let mut ps_obj = Map::new();
                for (k, v) in psets {
                    ps_obj.insert(k.clone(), v.clone());
                    if opts.psets_to_params {
                        revit_params.insert(k.clone(), v.clone());
                    }
                }
                ifc_ext.insert("psets".into(), Value::Object(ps_obj));
            }

            let mut el = Map::new();
            el.insert("sync_key".into(), Value::String(sk));
            el.insert("kind".into(), Value::String("room".into()));
            el.insert("name".into(), Value::String(display_name));
            el.insert("level".into(), Value::String(storey_name.to_string()));
            el.insert("ifc_guid".into(), Value::String(gid));
            el.insert("category".into(), Value::String("OST_Rooms".into()));
            el.insert(
                "layer".into(),
                Value::String(format!("{}/IfcSpace", storey_name)),
            );
            if let Some(tname) = object_type
                .map(String::from)
                .or_else(|| elem_types.get(&sp_id).cloned())
            {
                el.insert("type_name".into(), Value::String(tname));
            }

            let mut area_m2_opt: Option<f64> = None;
            let mut vol_m3_opt: Option<f64> = None;
            if let Some(q) = elem_quantities.get(&sp_id) {
                if let Some(ext_q) = q.to_ext_json() {
                    ifc_ext.insert("quantities".into(), ext_q);
                }
                if let Some(top_q) = q.to_top_level_json("IfcSpace") {
                    area_m2_opt = top_q.get("area_m2").and_then(Value::as_f64);
                    vol_m3_opt = top_q.get("volume_m3").and_then(Value::as_f64);
                    el.insert("quantities".into(), top_q);
                }
                if opts.psets_to_params {
                    insert_qto_params(&mut revit_params, q);
                }
            }

            // Extract 2D footprint (`boundary` + `openings`), `location` centroid, and `height` from
            // the `IfcSpace` 3D representation (ARC-149) so Cockpit can highlight/isolate spaces and zones
            // in 3D, and also derive floor area when `Qto_*` quantities are absent.
            if ent.get_ref(6).is_some() {
                if let Ok(parts) = router.process_element_parts(&ent, &mut decoder) {
                    let mut sp_verts_m: Vec<[f64; 3]> = Vec::new();
                    let mut sp_faces: Vec<[usize; 3]> = Vec::new();
                    for part in parts {
                        if part.positions.len() < 9 || part.indices.len() < 3 {
                            continue;
                        }
                        let base_v = sp_verts_m.len();
                        let (rx, ry, rz) = if part.rtc_applied { rtc } else { (0.0, 0.0, 0.0) };
                        for chunk in part.positions.as_chunks::<3>().0 {
                            sp_verts_m.push([
                                chunk[0] as f64 + part.origin[0] + rx,
                                chunk[1] as f64 + part.origin[1] + ry,
                                chunk[2] as f64 + part.origin[2] + rz,
                            ]);
                        }
                        let end_v = sp_verts_m.len();
                        for tri in part.indices.as_chunks::<3>().0 {
                            let (a, b, c) = (
                                base_v + tri[0] as usize,
                                base_v + tri[1] as usize,
                                base_v + tri[2] as usize,
                            );
                            if a < end_v && b < end_v && c < end_v && a != b && b != c && a != c {
                                sp_faces.push([a, b, c]);
                            }
                        }
                    }
                    if area_m2_opt.is_none() {
                        let derived_a = compute_upward_area_m2(&sp_verts_m, &sp_faces);
                        if derived_a > 0.01 {
                            area_m2_opt = Some(round4(derived_a));
                        }
                    }
                    if let Some(fp) = extract_space_footprint_m(&sp_verts_m, &sp_faces) {
                        let bnd_segs = xy_loop_to_ir_curve_loop(
                            &fp.outer_xy_m,
                            fp.z_min_m,
                            geom_scale,
                            opts.offset,
                        );
                        if bnd_segs.len() >= 3 {
                            el.insert("boundary".into(), Value::Array(bnd_segs));
                        }
                        if !fp.holes_xy_m.is_empty() {
                            let openings: Vec<Value> = fp
                                .holes_xy_m
                                .iter()
                                .filter(|h| h.len() >= 3)
                                .map(|h| {
                                    Value::Array(xy_loop_to_ir_curve_loop(
                                        h,
                                        fp.z_min_m,
                                        geom_scale,
                                        opts.offset,
                                    ))
                                })
                                .collect();
                            if !openings.is_empty() {
                                el.insert("openings".into(), Value::Array(openings));
                            }
                        }
                        el.insert(
                            "location".into(),
                            json!([
                                round4(fp.centroid_xy_m[0] * geom_scale + opts.offset[0]),
                                round4(fp.centroid_xy_m[1] * geom_scale + opts.offset[1]),
                                round4(fp.z_min_m * geom_scale + opts.offset[2]),
                            ]),
                        );
                        let h_m = fp.z_max_m - fp.z_min_m;
                        if h_m > 0.05 && h_m < 100.0 {
                            el.insert("height".into(), json!(round4(h_m * geom_scale)));
                        }
                    }
                }
            }

            if let Some(a) = area_m2_opt {
                el.insert("area_m2".into(), json!(round4(a)));
            }
            if let Some(v) = vol_m3_opt {
                el.insert("volume_m3".into(), json!(round4(v)));
            }
            el.insert("parameters".into(), Value::Object(revit_params));
            el.insert(
                "extensions".into(),
                json!({
                    "ifc_class": "IfcSpace",
                    "ifc": Value::Object(ifc_ext),
                }),
            );

            *class_counts.entry("IfcSpace".to_string()).or_insert(0) += 1;
            ifc_stats.exported_spaces += 1;
            elements.push(Value::Object(el));
        }
    }

    // 3. Geometric products -> parallel multi-core tessellation with per-submesh material preservation
    //    (e.g. IfcWindow opaque white frame + transparent blue glass) & f64 survey-coordinate reconstruction.
    let mut eligible_products: Vec<(u32, String)> = Vec::with_capacity(product_ids.len());
    for (pid, cls_name) in product_ids {
        // Openings actively linked via IfcRelVoidsElement are consumed as boolean void cuts
        // on their host walls/slabs rather than skipped standalone entities.
        if cls_name == "IfcOpeningElement" && opening_to_host.contains_key(&pid) {
            if opts.class_filter.is_some_and(|cf| cf.contains(&cls_name)) {
                eligible_products.push((pid, cls_name));
            }
            continue;
        }
        let keep = if let Some(cf) = opts.class_filter {
            cf.contains(&cls_name)
        } else {
            !is_skipped_by_default(&cls_name)
        };
        if keep {
            eligible_products.push((pid, cls_name));
        } else {
            ifc_stats.record_skipped(&cls_name);
        }
    }

    struct TessellatedProduct {
        pid: u32,
        cls_name: String,
        gid: String,
        raw_name: Option<String>,
        tag: Option<String>,
        object_type: Option<String>,
        parts: Vec<PrebuiltMeshPart>,
        summary: PrebuiltMeshSummary,
        elem_appearance: Option<SurfaceAppearance>,
    }

    enum ProductTaskOutcome {
        DecodeFailed(String),
        NoGeometry(String),
        MeshFailed(String),
        Built(Box<TessellatedProduct>),
    }

    struct StyledMeshBucket {
        color_key: Option<[u8; 4]>,
        appearance: Option<SurfaceAppearance>,
        verts: Vec<[f64; 3]>,
        tris: Vec<[u32; 3]>,
    }

    let empty_textures: FxHashMap<u32, ResolvedTextureMap> = FxHashMap::default();
    let outcomes: Vec<ProductTaskOutcome> = eligible_products
        .par_iter()
        .map_init(
            || (shared_index.decoder(&content), make_worker_router()),
            |(w_decoder, w_router), (pid_ref, cls_name)| {
                let pid = *pid_ref;
                let Ok(ent) = w_decoder.decode_by_id(pid) else {
                    return ProductTaskOutcome::DecodeFailed(cls_name.clone());
                };
                // Representation attribute is index 6 on IfcProduct
                if ent.get_ref(6).is_none() {
                    return ProductTaskOutcome::NoGeometry(cls_name.clone());
                }

                let styled_res = if void_index.contains_key(&pid) {
                    w_router.process_element_with_styled_submeshes_and_voids(
                        &ent,
                        w_decoder,
                        &void_index,
                    )
                } else {
                    w_router.process_element_with_styled_submeshes_textured(
                        &ent,
                        w_decoder,
                        &empty_textures,
                    )
                };
                let Ok(styled) = styled_res else {
                    return ProductTaskOutcome::MeshFailed(cls_name.clone());
                };
                let ids_are_materials = styled.ids_are_materials();

                let elem_type_id = elem_type_ids.get(&pid).copied();
                let mat_info = elem_materials
                    .get(&pid)
                    .or_else(|| elem_type_id.and_then(|tid| elem_materials.get(&tid)));
                let primary_mat_id = mat_info.and_then(|(_, mid)| *mid);

                // Merge submeshes sharing the exact same resolved RGBA key into compact parts
                // (so a 14-item IfcWindow collapses cleanly into 1 Frame part + 1 Glass part).
                let mut buckets: Vec<StyledMeshBucket> = Vec::new();
                let mut any_styled = false;
                let mut any_unstyled = false;

                for (sub, occurrences) in styled.into_iter_with_occurrences() {
                    let mesh = sub.mesh;
                    if mesh.positions.len() < 9 || mesh.indices.len() < 3 {
                        continue;
                    }
                    let sub_app = resolve_submesh_appearance(
                        sub.geometry_id,
                        &occurrences,
                        ids_are_materials,
                        pid,
                        elem_type_id,
                        &item_styles,
                        &mat_styles,
                        &shape_aspect_items,
                        &elem_constituents,
                        w_decoder,
                    );
                    if sub_app.is_some() {
                        any_styled = true;
                    } else {
                        any_unstyled = true;
                    }
                    let color_key = sub_app.map(SurfaceAppearance::to_rgba_key);
                    let bucket_idx = if let Some(idx) =
                        buckets.iter().position(|b| b.color_key == color_key)
                    {
                        idx
                    } else {
                        buckets.push(StyledMeshBucket {
                            color_key,
                            appearance: sub_app,
                            verts: Vec::new(),
                            tris: Vec::new(),
                        });
                        buckets.len() - 1
                    };
                    let bucket = &mut buckets[bucket_idx];
                    let b_verts = &mut bucket.verts;
                    let b_tris = &mut bucket.tris;
                    let base_v = b_verts.len();
                    let (rx, ry, rz) = if mesh.rtc_applied {
                        rtc
                    } else {
                        (0.0, 0.0, 0.0)
                    };
                    b_verts.reserve(mesh.positions.len() / 3);
                    for chunk in mesh.positions.as_chunks::<3>().0 {
                        // Full f64 world-space reconstruction in millimeters before any f32 packing.
                        let wx_m = chunk[0] as f64 + mesh.origin[0] + rx;
                        let wy_m = chunk[1] as f64 + mesh.origin[1] + ry;
                        let wz_m = chunk[2] as f64 + mesh.origin[2] + rz;
                        b_verts.push([
                            round4(wx_m * 1000.0 + offset_mm[0]),
                            round4(wy_m * 1000.0 + offset_mm[1]),
                            round4(wz_m * 1000.0 + offset_mm[2]),
                        ]);
                    }
                    let end_v = b_verts.len();
                    b_tris.reserve(mesh.indices.len() / 3);
                    for tri in mesh.indices.as_chunks::<3>().0 {
                        let (a, b, c) = (
                            base_v + tri[0] as usize,
                            base_v + tri[1] as usize,
                            base_v + tri[2] as usize,
                        );
                        if a < end_v && b < end_v && c < end_v && a != b && b != c && a != c {
                            b_tris.push([a as u32, b as u32, c as u32]);
                        }
                    }
                }

                // Resolve fallback appearance for unstyled submeshes / element swatch
                let fallback_app = if !any_styled {
                    resolve_product_appearance(
                        &ent,
                        &item_styles,
                        &mat_styles,
                        primary_mat_id,
                        w_decoder,
                    )
                } else if any_unstyled && !matches!(cls_name.as_str(), "IfcWindow" | "IfcCurtainWall")
                {
                    primary_mat_id.and_then(|mid| mat_styles.get(&mid).copied())
                } else {
                    None
                };

                let mut parts: Vec<PrebuiltMeshPart> = Vec::with_capacity(buckets.len());
                let mut first_opaque_app: Option<SurfaceAppearance> = None;
                let mut first_any_app: Option<SurfaceAppearance> = None;
                for bucket in buckets {
                    let app_opt = bucket.appearance;
                    let b_verts = bucket.verts;
                    let b_tris = bucket.tris;
                    if b_verts.len() < 3 || b_tris.is_empty() {
                        continue;
                    }
                    let effective_app = app_opt.or(fallback_app);
                    if let Some(a) = effective_app {
                        if first_any_app.is_none() {
                            first_any_app = Some(a);
                        }
                        if first_opaque_app.is_none() && a.opacity.unwrap_or(1.0) >= 0.72 {
                            first_opaque_app = Some(a);
                        }
                    }
                    parts.push(PrebuiltMeshPart {
                        mesh: (b_verts, b_tris),
                        color_rgba: effective_app.map(SurfaceAppearance::to_rgba_f32),
                    });
                }

                let Some(summary) = summarize_parts_mm(&parts) else {
                    return ProductTaskOutcome::MeshFailed(cls_name.clone());
                };

                // Keep element-level color_rgb unset on partially-styled windows so unstyled glass
                // parts fall back to translucent window glass instead of the frame's opaque white.
                let elem_appearance = if any_styled && any_unstyled
                    && matches!(cls_name.as_str(), "IfcWindow" | "IfcCurtainWall")
                {
                    None
                } else {
                    first_opaque_app.or(first_any_app).or(fallback_app)
                };

                let gid = ent
                    .get_string(0)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("id_{}", pid));
                let raw_name = ent
                    .get_string(2)
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from);
                let tag = ent
                    .get_string(7)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let object_type = ent
                    .get_string(4)
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from);

                ProductTaskOutcome::Built(Box::new(TessellatedProduct {
                    pid,
                    cls_name: cls_name.clone(),
                    gid,
                    raw_name,
                    tag,
                    object_type,
                    parts,
                    summary,
                    elem_appearance,
                }))
            },
        )
        .collect();

    let mut prebuilt_map: Option<PrebuiltMeshMap> = opts
        .prebuilt_meshes_only
        .then(|| HashMap::with_capacity(outcomes.len()));
    let mm_to_out = if opts.out_units == "mm" { 1.0 } else { 0.001 };
    let mut pid_to_sync_key: HashMap<u32, String> = HashMap::with_capacity(outcomes.len());
    let mut pending_host_links: Vec<(usize, u32)> = Vec::new();

    for outcome in outcomes {
        let built = match outcome {
            ProductTaskOutcome::DecodeFailed(cls_name) => {
                ifc_stats.record_skipped(&cls_name);
                continue;
            }
            ProductTaskOutcome::NoGeometry(cls_name) => {
                ifc_stats.total_products += 1;
                ifc_stats.skipped_no_geometry += 1;
                ifc_stats.record_skipped(&cls_name);
                continue;
            }
            ProductTaskOutcome::MeshFailed(cls_name) => {
                ifc_stats.total_products += 1;
                ifc_stats.skipped_mesh_failed += 1;
                ifc_stats.record_skipped(&cls_name);
                continue;
            }
            ProductTaskOutcome::Built(b) => {
                ifc_stats.total_products += 1;
                *b
            }
        };

        let pid = built.pid;
        let cls_name = built.cls_name;
        *class_counts.entry(cls_name.clone()).or_insert(0) += 1;
        ifc_stats.exported_products += 1;

        let storey_name = elem_storey
            .get(&pid)
            .and_then(|sid| storeys_by_id.get(sid))
            .map(|s| s.name.as_str())
            .unwrap_or(opts.default_level);

        let sk = unique_key(&format!("ifc:{}/{}", cls_name, built.gid));
        pid_to_sync_key.insert(pid, sk.clone());
        let elem_name = built.raw_name.unwrap_or_else(|| sk.clone());

        let mut ifc_ext = Map::new();
        ifc_ext.insert("global_id".into(), Value::String(built.gid.clone()));
        ifc_ext.insert("class".into(), Value::String(cls_name.clone()));
        ifc_ext.insert("storey".into(), Value::String(storey_name.to_string()));
        if let Some(ref tag) = built.tag {
            ifc_ext.insert("tag".into(), Value::String(tag.clone()));
        }
        if let Some(ref ot) = built.object_type {
            ifc_ext.insert("object_type".into(), Value::String(ot.clone()));
        }

        let mut summary_bits = vec![cls_name.clone(), format!("GlobalId={}", built.gid)];
        let mut revit_params = Map::new();
        if let Some(psets) = elem_psets.get(&pid) {
            let mut ps_obj = Map::new();
            for (i, (k, v)) in psets.iter().enumerate() {
                ps_obj.insert(k.clone(), v.clone());
                if i < 4 {
                    summary_bits.push(format!("{}={}", k, v));
                }
                if opts.psets_to_params {
                    revit_params.insert(k.clone(), v.clone());
                }
            }
            ifc_ext.insert("psets".into(), Value::Object(ps_obj));
        }
        let comments: String = summary_bits.join("; ").chars().take(240).collect();
        revit_params.insert("Comments".into(), Value::String(comments));

        let revit_cat = ifc_category_for(&cls_name);
        let mut el = Map::new();
        el.insert("sync_key".into(), Value::String(sk.clone()));
        if opts.as_family {
            el.insert("kind".into(), Value::String("component_family".into()));
            let fam: String = sanitize_key(&format!("IFC_{}_{}", cls_name, elem_name))
                .chars()
                .take(60)
                .collect();
            el.insert("family_name".into(), Value::String(fam));
        } else {
            el.insert("kind".into(), Value::String("direct_shape".into()));
        }
        el.insert("name".into(), Value::String(elem_name));
        el.insert("level".into(), Value::String(storey_name.to_string()));
        el.insert("ifc_guid".into(), Value::String(built.gid));
        el.insert("category".into(), Value::String(revit_cat.into()));
        el.insert(
            "layer".into(),
            Value::String(format!("{}/{}", storey_name, cls_name)),
        );
        if let Some(tname) = built
            .object_type
            .or_else(|| elem_types.get(&pid).cloned())
        {
            el.insert("type_name".into(), Value::String(tname));
        }

        // Material association (instance first, then IfcTypeObject fallback)
        let mat_info = elem_materials
            .get(&pid)
            .or_else(|| elem_type_ids.get(&pid).and_then(|tid| elem_materials.get(tid)))
            .cloned();
        if let Some((ref mat_name, _)) = mat_info {
            el.insert("material".into(), Value::String(mat_name.clone()));
        }

        // Optional explicit IFC surface style color/opacity
        if let Some(app) = built.elem_appearance {
            el.insert("color_rgb".into(), json!(app.rgb));
            if let Some(op) = app.opacity {
                el.insert("opacity".into(), json!(round4(op)));
            }
        }

        // Qto_* quantities -> extensions.ifc.quantities, top-level quantities, and numeric params
        if let Some(q) = elem_quantities.get(&pid) {
            if let Some(ext_q) = q.to_ext_json() {
                ifc_ext.insert("quantities".into(), ext_q);
            }
            if let Some(top_q) = q.to_top_level_json(&cls_name) {
                el.insert("quantities".into(), top_q);
            }
            if opts.psets_to_params {
                insert_qto_params(&mut revit_params, q);
            }
        }

        el.insert("parameters".into(), Value::Object(revit_params));
        el.insert(
            "extensions".into(),
            json!({
                "ifc_class": cls_name,
                "ifc": Value::Object(ifc_ext),
            }),
        );

        if let Some(ref mut pmap) = prebuilt_map {
            for p in &built.parts {
                mesh_stats.total_vertices += p.mesh.0.len();
                mesh_stats.total_faces += p.mesh.1.len();
            }
            let b0 = built.summary.bbox_min_m;
            let b1 = built.summary.bbox_max_m;
            mesh_stats.update_pt([b0[0] * geom_scale, b0[1] * geom_scale, b0[2] * geom_scale]);
            mesh_stats.update_pt([b1[0] * geom_scale, b1[1] * geom_scale, b1[2] * geom_scale]);
            pmap.insert(
                sk,
                PrebuiltElementGeom {
                    parts: built.parts,
                    summary: built.summary,
                },
            );
        } else {
            let total_v: usize = built.parts.iter().map(|p| p.mesh.0.len()).sum();
            let total_f: usize = built.parts.iter().map(|p| p.mesh.1.len()).sum();
            let mut combined_verts: Vec<[f64; 3]> = Vec::with_capacity(total_v);
            let mut combined_faces: Vec<[usize; 3]> = Vec::with_capacity(total_f);
            for p in &built.parts {
                let base = combined_verts.len();
                for v in &p.mesh.0 {
                    combined_verts.push([
                        round4(v[0] * mm_to_out),
                        round4(v[1] * mm_to_out),
                        round4(v[2] * mm_to_out),
                    ]);
                }
                for &[a, b, c] in &p.mesh.1 {
                    combined_faces.push([base + a as usize, base + b as usize, base + c as usize]);
                }
            }
            attach_mesh_geometry(
                &mut el,
                &combined_verts,
                &combined_faces,
                opts.blobs_dir,
                opts.inline_face_limit,
                mesh_stats,
                opts.write_blobs,
            )?;

            // When an element has multiple distinctly styled parts (e.g. window frame + glass)
            // and is kept inline, also emit `mesh_parts` so serialized JSON IR preserves every material.
            let will_offload =
                opts.inline_face_limit >= 0 && (total_f as i64) > opts.inline_face_limit;
            if built.parts.len() > 1 && !will_offload {
                let mut parts_json = Vec::with_capacity(built.parts.len());
                for p in &built.parts {
                    let pv: Vec<Value> = p
                        .mesh
                        .0
                        .iter()
                        .map(|v| {
                            json!([
                                round4(v[0] * mm_to_out),
                                round4(v[1] * mm_to_out),
                                round4(v[2] * mm_to_out),
                            ])
                        })
                        .collect();
                    let pf: Vec<Value> = p
                        .mesh
                        .1
                        .iter()
                        .map(|t| json!([t[0], t[1], t[2]]))
                        .collect();
                    let mut po = Map::new();
                    po.insert("vertices".into(), Value::Array(pv));
                    po.insert("faces".into(), Value::Array(pf));
                    if let Some(rgba) = p.color_rgba {
                        po.insert(
                            "color_rgb".into(),
                            json!([
                                (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                                (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                                (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                            ]),
                        );
                        po.insert("opacity".into(), json!(round4(rgba[3] as f64)));
                    }
                    parts_json.push(Value::Object(po));
                }
                el.insert("mesh_parts".into(), Value::Array(parts_json));
            }
        }
        let el_idx = elements.len();
        if let Some(&host_pid) = elem_host_id.get(&pid) {
            pending_host_links.push((el_idx, host_pid));
        }
        elements.push(Value::Object(el));
    }

    // Attach resolved `host_sync_key` onto IFC filling elements (IfcDoor / IfcWindow) now that
    // all host element sync_keys have been finalized regardless of STEP entity order.
    for (el_idx, host_pid) in pending_host_links {
        if let Some(host_sk) = pid_to_sync_key.get(&host_pid) {
            if let Some(obj) = elements.get_mut(el_idx).and_then(Value::as_object_mut) {
                obj.insert("host_sync_key".into(), Value::String(host_sk.clone()));
            }
        }
    }

    let meta = json!({
        "schema": schema_name,
        "engine": "ifc-lite",
        "storeys": storeys_list.len(),
        "classes": class_counts,
        "skipped_without_geometry": ifc_stats.skipped_without_geometry(),
        "skipped_count": ifc_stats.skipped_count,
        "skipped_classes": &ifc_stats.skipped_classes,
        "basepoint": &basepoint,
    });
    Ok(IfcParseOutput {
        elements,
        meta,
        stats: ifc_stats,
        prebuilt_meshes: prebuilt_map,
        basepoint,
        file_sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_ifc4_extruded_wall_with_psets_and_storey_zero_python() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('unit.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'UnitProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,4000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((2000.,0.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('2O2Fr$t4X7Zf8NOew3FNr2',$,'NorthWall',$,'Basic Wall 200',#21,#36,'W-01',.STANDARD.);
#41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000041',$,$,$,(#40),#20);
#50=IFCPROPERTYSINGLEVALUE('FireRating',$,IFCLABEL('REI60'),$);
#51=IFCPROPERTYSET('0000000000000000000051',$,'Pset_WallCommon',$,(#50));
#52=IFCRELDEFINESBYPROPERTIES('0000000000000000000052',$,$,$,(#40),#51);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join("bimmux_ifc_lite_unit.ifc");
        fs::write(&tmp, ifc_step).unwrap();
        let blobs = std::env::temp_dir().join("bimmux_ifc_lite_blobs");
        let mut stats = MeshStats::default();
        let (els, meta, ifc_stats) = parse_ifc(
            &tmp,
            &IfcImportOptions {
                out_units: "mm",
                offset: [0.0, 0.0, 0.0],
                default_level: "Level 1",
                class_filter: None,
                as_family: false,
                include_levels: true,
                psets_to_params: true,
                blobs_dir: &blobs,
                inline_face_limit: 5000,
                write_blobs: false,
                prebuilt_meshes_only: false,
            },
            &mut stats,
        )
        .unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(meta["schema"], "IFC4");
        assert_eq!(meta["engine"], "ifc-lite");
        assert_eq!(meta["storeys"], 1);
        assert_eq!(ifc_stats.skipped_without_geometry(), 0);
        assert_eq!(els.len(), 2); // level + wall
        let wall = els.iter().find(|e| e["name"] == "NorthWall").unwrap();
        assert_eq!(wall["category"], "OST_Walls");
        assert_eq!(wall["level"], "Level 1");
        // Raw GlobalId with '$' preserved verbatim!
        assert_eq!(wall["ifc_guid"], "2O2Fr$t4X7Zf8NOew3FNr2");
        assert_eq!(wall["layer"], "Level 1/IfcWall");
        assert_eq!(wall["parameters"]["Pset_WallCommon.FireRating"], "REI60");
        assert!(!wall["mesh"]["vertices"].as_array().unwrap().is_empty());
        assert!(stats.total_faces >= 12);
        let mn = stats.bbox_min.unwrap();
        let mx = stats.bbox_max.unwrap();
        assert!((mn[0] - 0.0).abs() < 1.0 && (mx[0] - 4000.0).abs() < 1.0, "X bbox={:?}..{:?}", mn, mx);
        assert!((mn[1] - -100.0).abs() < 1.0 && (mx[1] - 100.0).abs() < 1.0, "Y bbox={:?}..{:?}", mn, mx);
        assert!((mn[2] - 0.0).abs() < 1.0 && (mx[2] - 3000.0).abs() < 1.0, "Z bbox={:?}..{:?}", mn, mx);
    }

    #[test]
    fn survey_coordinates_400km_6200km_preserve_wall_and_column_dimensions() {
        // Place a 200mm thick wall (4000x200x3000 mm) and 400x400 mm column at X=400 km, Y=6200 km!
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('utm.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'SurveyProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#15=IFCCARTESIANPOINT((400000000.,6200000000.,0.));
#16=IFCAXIS2PLACEMENT3D(#15,$,$);
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#16);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,4000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((2000.,0.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'SurveyWall',$,'Wall 200',#21,#36,'W-UTM',.STANDARD.);
#45=IFCRECTANGLEPROFILEDEF(.AREA.,$,#46,400.,400.);
#46=IFCAXIS2PLACEMENT2D(#47,$);
#47=IFCCARTESIANPOINT((5000.,1000.));
#48=IFCEXTRUDEDAREASOLID(#45,#11,#33,3000.);
#49=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#48));
#50=IFCPRODUCTDEFINITIONSHAPE($,$,(#49));
#51=IFCCOLUMN('0000000000000000000051',$,'SurveyCol',$,'Col 400x400',#21,#50,'C-UTM',.COLUMN.);
#60=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000060',$,$,$,(#40,#51),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join("bimmux_ifc_survey_400km.ifc");
        fs::write(&tmp, ifc_step).unwrap();
        let blobs = std::env::temp_dir().join("bimmux_ifc_survey_blobs");
        let mut stats = MeshStats::default();
        let (els, _, _) = parse_ifc(
            &tmp,
            &IfcImportOptions {
                out_units: "mm",
                offset: [0.0, 0.0, 0.0],
                default_level: "Level 1",
                class_filter: None,
                as_family: false,
                include_levels: false,
                psets_to_params: false,
                blobs_dir: &blobs,
                inline_face_limit: -1,
                write_blobs: false,
                prebuilt_meshes_only: false,
            },
            &mut stats,
        )
        .unwrap();
        let _ = fs::remove_file(&tmp);

        let bbox_of = |name: &str| -> ([f64; 3], [f64; 3]) {
            let el = els.iter().find(|e| e["name"] == name).unwrap();
            let verts = el["mesh"]["vertices"].as_array().unwrap();
            let mut mn = [f64::INFINITY; 3];
            let mut mx = [f64::NEG_INFINITY; 3];
            for v in verts {
                let a = v.as_array().unwrap();
                for k in 0..3 {
                    let c = a[k].as_f64().unwrap();
                    mn[k] = mn[k].min(c);
                    mx[k] = mx[k].max(c);
                }
            }
            (mn, mx)
        };

        let (w_mn, w_mx) = bbox_of("SurveyWall");
        let wall_len = w_mx[0] - w_mn[0];
        let wall_thick = w_mx[1] - w_mn[1];
        let wall_h = w_mx[2] - w_mn[2];
        assert!(
            (wall_thick - 200.0).abs() <= 1.0,
            "wall thickness collapsed at survey coords: got {} mm (mn={:?}, mx={:?})",
            wall_thick,
            w_mn,
            w_mx
        );
        assert!((wall_len - 4000.0).abs() <= 1.0, "wall len={}", wall_len);
        assert!((wall_h - 3000.0).abs() <= 1.0, "wall h={}", wall_h);
        assert!((w_mn[0] - 400_000_000.0).abs() <= 1.0);
        assert!((w_mn[1] - 6_199_999_900.0).abs() <= 1.0);

        let (c_mn, c_mx) = bbox_of("SurveyCol");
        let col_x = c_mx[0] - c_mn[0];
        let col_y = c_mx[1] - c_mn[1];
        assert!(
            (col_x - 400.0).abs() <= 1.0 && (col_y - 400.0).abs() <= 1.0,
            "column collapsed at survey coords: {}x{} mm",
            col_x,
            col_y
        );
    }

    #[test]
    fn parses_materials_styles_qto_quantities_and_ifc_space_as_room() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('rich.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'RichProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3,#4,#5));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#4=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);
#5=IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Floor 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,10000.,8000.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((5000.,4000.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,200.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCSLAB('3a$bC1dE2fG3hI4jK5lM6n',$,'Slab-01',$,'Concrete Slab 200',#21,#36,'S-01',.FLOOR.);
#41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000041',$,$,$,(#40),#20);
#60=IFCMATERIAL('Cast-in-Place Concrete',$,$);
#61=IFCMATERIALLAYER(#60,200.,$);
#62=IFCMATERIALLAYERSET((#61),'Concrete 200mm',$);
#63=IFCMATERIALLAYERSETUSAGE(#62,.AXIS3.,.POSITIVE.,0.);
#64=IFCRELASSOCIATESMATERIAL('0000000000000000000064',$,$,$,(#40),#63);
#70=IFCCOLOURRGB($,0.8,0.4,0.2);
#71=IFCSURFACESTYLERENDERING(#70,0.25,$,$,$,$,$,$,.NOTDEFINED.);
#72=IFCSURFACESTYLE('Terracotta',.BOTH.,(#71));
#73=IFCSTYLEDITEM(#34,(#72),$);
#80=IFCQUANTITYAREA('NetArea',$,$,80.0,$);
#81=IFCQUANTITYVOLUME('NetVolume',$,$,16.0,$);
#82=IFCELEMENTQUANTITY('0000000000000000000082',$,'Qto_SlabBaseQuantities',$,$,(#80,#81));
#83=IFCRELDEFINESBYPROPERTIES('0000000000000000000083',$,$,$,(#40),#82);
#90=IFCSPACE('1x$yZ9aB8cD7eF6gH5iJ4k',$,'101',$,$,#21,$,'Living Room',.ELEMENT.,.INTERNAL.,$);
#91=IFCRELAGGREGATES('0000000000000000000091',$,$,$,#20,(#90));
#92=IFCQUANTITYAREA('NetFloorArea',$,$,42.5,$);
#93=IFCELEMENTQUANTITY('0000000000000000000093',$,'Qto_SpaceBaseQuantities',$,$,(#92));
#94=IFCRELDEFINESBYPROPERTIES('0000000000000000000094',$,$,$,(#90),#93);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join("bimmux_ifc_rich_unit.ifc");
        fs::write(&tmp, ifc_step).unwrap();
        let blobs = std::env::temp_dir().join("bimmux_ifc_rich_blobs");
        let mut stats = MeshStats::default();
        let (els, _, ifc_stats) = parse_ifc(
            &tmp,
            &IfcImportOptions {
                out_units: "mm",
                offset: [0.0, 0.0, 0.0],
                default_level: "Level 1",
                class_filter: None,
                as_family: false,
                include_levels: true,
                psets_to_params: true,
                blobs_dir: &blobs,
                inline_face_limit: -1,
                write_blobs: false,
                prebuilt_meshes_only: false,
            },
            &mut stats,
        )
        .unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(ifc_stats.exported_spaces, 1);
        let slab = els.iter().find(|e| e["name"] == "Slab-01").unwrap();
        assert_eq!(slab["level"], "Floor 1");
        assert_eq!(slab["ifc_guid"], "3a$bC1dE2fG3hI4jK5lM6n");
        assert_eq!(slab["material"], "Concrete 200mm");
        assert_eq!(slab["color_rgb"], json!([204, 102, 51]));
        assert!((slab["opacity"].as_f64().unwrap() - 0.75).abs() < 1e-3);
        assert!((slab["quantities"]["area_m2"].as_f64().unwrap() - 80.0).abs() < 1e-3);
        assert!((slab["quantities"]["volume_m3"].as_f64().unwrap() - 16.0).abs() < 1e-3);
        assert!(
            (slab["extensions"]["ifc"]["quantities"]["Qto_SlabBaseQuantities.NetArea"]
                .as_f64()
                .unwrap()
                - 80.0)
                .abs()
                < 1e-3
        );

        let room = els.iter().find(|e| e["kind"] == "room").unwrap();
        assert_eq!(room["name"], "Living Room");
        assert_eq!(room["level"], "Floor 1");
        assert_eq!(room["ifc_guid"], "1x$yZ9aB8cD7eF6gH5iJ4k");
        assert!((room["area_m2"].as_f64().unwrap() - 42.5).abs() < 1e-3);
        assert!((room["quantities"]["area_m2"].as_f64().unwrap() - 42.5).abs() < 1e-3);
        assert!(room.get("mesh").is_none(), "IfcSpace room must not emit blocking 3D mesh");
    }

    #[test]
    fn decodes_cp1251_cyrillic_ifc_without_utf8_failure() {
        // Construct a valid IFC4 file containing CP1251-encoded Cyrillic:
        // "Стена 200" -> [0xD1, 0xF2, 0xE5, 0xED, 0xE0, 0x20, 0x32, 0x30, 0x30]
        // "Этаж 1"    -> [0xDD, 0xF2, 0xE0, 0xE6, 0x20, 0x31]
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(
            b"ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('ViewDefinition'),'2;1');\nFILE_NAME('cp1251.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n#1=IFCPROJECT('0000000000000000000001',$,'Proj',$,$,$,$,(#10),#2);\n#2=IFCUNITASSIGNMENT((#3));\n#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);\n#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);\n#11=IFCAXIS2PLACEMENT3D(#12,$,$);\n#12=IFCCARTESIANPOINT((0.,0.,0.));\n#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'",
        );
        bytes.extend_from_slice(&[0xDD, 0xF2, 0xE0, 0xE6, 0x20, 0x31]); // Этаж 1
        bytes.extend_from_slice(
            b"',$,$,#21,$,$,.ELEMENT.,0.);\n#21=IFCLOCALPLACEMENT($,#11);\n#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,3000.,200.);\n#31=IFCAXIS2PLACEMENT2D(#32,$);\n#32=IFCCARTESIANPOINT((1500.,0.));\n#33=IFCDIRECTION((0.,0.,1.));\n#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);\n#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));\n#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n#40=IFCWALL('0000000000000000000040',$,'",
        );
        bytes.extend_from_slice(&[0xD1, 0xF2, 0xE5, 0xED, 0xE0, 0x20, 0x32, 0x30, 0x30]); // Стена 200
        bytes.extend_from_slice(
            b"',$,$,#21,#36,'W-1',.STANDARD.);\n#41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000041',$,$,$,(#40),#20);\nENDSEC;\nEND-ISO-10303-21;\n",
        );

        let tmp = std::env::temp_dir().join("bimmux_ifc_cp1251_unit.ifc");
        fs::write(&tmp, &bytes).unwrap();
        let blobs = std::env::temp_dir().join("bimmux_ifc_cp1251_blobs");
        let mut stats = MeshStats::default();
        let (els, _, _) = parse_ifc(
            &tmp,
            &IfcImportOptions {
                out_units: "mm",
                offset: [0.0, 0.0, 0.0],
                default_level: "Level 1",
                class_filter: None,
                as_family: false,
                include_levels: true,
                psets_to_params: false,
                blobs_dir: &blobs,
                inline_face_limit: -1,
                write_blobs: false,
                prebuilt_meshes_only: false,
            },
            &mut stats,
        )
        .unwrap();
        let _ = fs::remove_file(&tmp);

        let lvl = els.iter().find(|e| e["kind"] == "level").unwrap();
        assert_eq!(lvl["name"], "Этаж 1");
        let wall = els.iter().find(|e| e["kind"] == "direct_shape").unwrap();
        assert_eq!(wall["name"], "Стена 200");
        assert_eq!(wall["level"], "Этаж 1");
    }

    #[test]
    fn multi_material_ifc_window_preserves_opaque_frame_and_transparent_glass_submeshes() {
        // Real-world Revit-style IfcWindow: one IfcMappedItem pointing to an IfcRepresentationMap
        // whose Body contains an opaque white frame solid (#34) AND a translucent blue glass solid (#35),
        // each with its own IfcStyledItem. Previously, merging into one mesh + first style turned the
        // entire window (including glass) solid opaque white (ARC-100).
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('window_multimat.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'WinProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#25=IFCDIRECTION((0.,0.,1.));
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,1200.,100.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((600.,0.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#25,100.);
#36=IFCCARTESIANPOINT((0.,0.,100.));
#37=IFCAXIS2PLACEMENT3D(#36,$,$);
#38=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,1000.,24.);
#35=IFCEXTRUDEDAREASOLID(#38,#37,#25,1300.);
#50=IFCCOLOURRGB($,0.95,0.95,0.95);
#51=IFCSURFACESTYLERENDERING(#50,0.0,$,$,$,$,$,$,.NOTDEFINED.);
#52=IFCSURFACESTYLE('WhitePVC',.BOTH.,(#51));
#53=IFCSTYLEDITEM(#34,(#52),$);
#60=IFCCOLOURRGB($,0.55,0.78,0.88);
#61=IFCSURFACESTYLERENDERING(#60,0.72,$,$,$,$,$,$,.NOTDEFINED.);
#62=IFCSURFACESTYLE('ClearGlass',.BOTH.,(#61));
#63=IFCSTYLEDITEM(#35,(#62),$);
#70=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34,#35));
#71=IFCREPRESENTATIONMAP(#11,#70);
#72=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#12,1.,$);
#73=IFCMAPPEDITEM(#71,#72);
#74=IFCSHAPEREPRESENTATION(#10,'Body','MappedRepresentation',(#73));
#75=IFCPRODUCTDEFINITIONSHAPE($,$,(#74));
#80=IFCWINDOW('1W$2i3N4d5O6w7M8u9L0t1',$,'Window-01',$,'Double Glazed 1200x1400',#21,#75,'W-01',1400.,1200.,.WINDOW.,.SINGLE_PANEL.,$);
#81=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000081',$,$,$,(#80),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join("bimmux_ifc_multimat_window.ifc");
        fs::write(&tmp, ifc_step).unwrap();
        let blobs = std::env::temp_dir().join("bimmux_ifc_multimat_blobs");

        // 1. Cockpit fast path (prebuilt_meshes_only: true -> zero JSON meshes + typed parts)
        let mut stats_fast = MeshStats::default();
        let out_fast = parse_ifc_full(
            &tmp,
            &IfcImportOptions {
                out_units: "mm",
                offset: [0.0, 0.0, 0.0],
                default_level: "Level 1",
                class_filter: None,
                as_family: false,
                include_levels: false,
                psets_to_params: false,
                blobs_dir: &blobs,
                inline_face_limit: -1,
                write_blobs: false,
                prebuilt_meshes_only: true,
            },
            &mut stats_fast,
        )
        .unwrap();

        let win = out_fast.elements.iter().find(|e| e["name"] == "Window-01").unwrap();
        assert!(win.get("mesh").is_none(), "Cockpit fast path must omit JSON mesh arrays");
        let sk = win["sync_key"].as_str().unwrap();
        let prebuilt = out_fast.prebuilt_meshes.as_ref().unwrap();
        let pg = prebuilt.get(sk).expect("window missing from prebuilt_meshes");
        assert_eq!(pg.parts.len(), 2, "expected 2 styled parts (frame + glass), got {}", pg.parts.len());

        let alphas: Vec<f32> = pg.parts.iter().map(|p| p.color_rgba.unwrap()[3]).collect();
        assert!(alphas.iter().any(|&a| a > 0.95), "missing opaque frame part: {:?}", alphas);
        assert!(alphas.iter().any(|&a| a > 0.15 && a < 0.45), "missing translucent glass part: {:?}", alphas);

        // Pack into BPV1 using prebuilt_meshes and verify 2 mesh descriptors share express_id 1
        let doc = json!({ "schema_version": "0.1", "units": "mm", "elements": out_fast.elements });
        let (buf, bpv_stats) = bimmux_geom::pack_ir_to_bpv1_with_prebuilt(
            &doc,
            Some(prebuilt),
            &bimmux_geom::PackOptions { y_up: true, ..Default::default() },
        )
        .unwrap();
        assert_eq!(bpv_stats.elements, 1);
        assert_eq!(bpv_stats.meshes, 2, "BPV1 must emit 2 chunks (frame + glass)");
        let flags = u32::from_le_bytes(buf[8..12].try_into().unwrap());
        assert_ne!(flags & 8, 0, "BPV1 must set FLAG_OUTWARD_ORIENTED");
        let eid0 = u32::from_le_bytes(buf[104..108].try_into().unwrap());
        let a0 = f32::from_le_bytes(buf[136..140].try_into().unwrap());
        let eid1 = u32::from_le_bytes(buf[148..152].try_into().unwrap());
        let a1 = f32::from_le_bytes(buf[180..184].try_into().unwrap());
        assert_eq!(eid0, eid1, "both window parts must share the same express_id");
        assert!((a0 - a1).abs() > 0.5, "frame alpha ({a0}) and glass alpha ({a1}) must differ");

        // 2. CLI JSON path (prebuilt_meshes_only: false -> emits mesh_parts preserving glass)
        let mut stats_json = MeshStats::default();
        let (els_json, _, _) = parse_ifc(
            &tmp,
            &IfcImportOptions {
                out_units: "mm",
                offset: [0.0, 0.0, 0.0],
                default_level: "Level 1",
                class_filter: None,
                as_family: false,
                include_levels: false,
                psets_to_params: false,
                blobs_dir: &blobs,
                inline_face_limit: -1,
                write_blobs: false,
                prebuilt_meshes_only: false,
            },
            &mut stats_json,
        )
        .unwrap();
        let _ = fs::remove_file(&tmp);
        let win_j = els_json.iter().find(|e| e["name"] == "Window-01").unwrap();
        assert_eq!(win_j["mesh_parts"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn extracts_ifc_site_basepoint_and_map_conversion_georef() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('site_bp.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'SiteProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#13=IFCCARTESIANPOINT((12500.,-4000.,1500.));
#14=IFCAXIS2PLACEMENT3D(#13,$,$);
#15=IFCLOCALPLACEMENT($,#14);
#16=IFCSITE('0000000000000000000016',$,'MainSite',$,$,#15,$,$,.ELEMENT.,$,$,$,$,$);
#17=IFCPROJECTEDCRS('EPSG:3857',$,'WGS84',$,'Mercator',$,$);
#18=IFCMAPCONVERSION(#10,#17,418500000.,7509000000.,150000.,1.,0.,1.);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join("bimmux_ifc_site_bp.ifc");
        fs::write(&tmp, ifc_step).unwrap();
        let blobs = std::env::temp_dir().join("bimmux_ifc_site_bp_blobs");
        let mut stats = MeshStats::default();
        let out = parse_ifc_full(
            &tmp,
            &IfcImportOptions {
                out_units: "mm",
                offset: [0.0, 0.0, 0.0],
                default_level: "Level 1",
                class_filter: None,
                as_family: false,
                include_levels: false,
                psets_to_params: false,
                blobs_dir: &blobs,
                inline_face_limit: -1,
                write_blobs: false,
                prebuilt_meshes_only: true,
            },
            &mut stats,
        )
        .unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(out.basepoint.source, "ifc_site");
        assert!((out.basepoint.origin_m[0] - 12.5).abs() < 1e-3);
        assert!((out.basepoint.origin_m[1] - -4.0).abs() < 1e-3);
        assert!((out.basepoint.origin_m[2] - 1.5).abs() < 1e-3);
        assert_eq!(out.basepoint.crs_name.as_deref(), Some("EPSG:3857"));
        let mc = out.basepoint.map_coords_m.expect("map_coords_m missing");
        assert!((mc[0] - 418500.0).abs() < 1.0, "eastings={:?}", mc);
        assert!((mc[1] - 7509000.0).abs() < 1.0, "northings={:?}", mc);
    }

    #[test]
    fn ifc_space_extracts_ifczone_object_type_and_qto_numeric_params() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition'),'2;1');
FILE_NAME('space_zone.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'Proj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3,#4));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#4=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Floor 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#90=IFCSPACE('1x$yZ9aB8cD7eF6gH5iJ4k',$,'101','Living suite','Жилое помещение',#21,$,'Квартира 1',.ELEMENT.,.INTERNAL.,$);
#91=IFCRELAGGREGATES('0000000000000000000091',$,$,$,#20,(#90));
#92=IFCQUANTITYAREA('NetFloorArea',$,$,42.5,$);
#93=IFCQUANTITYAREA('GrossFloorArea',$,$,48.2,$);
#94=IFCELEMENTQUANTITY('0000000000000000000094',$,'Qto_SpaceBaseQuantities',$,$,(#92,#93));
#95=IFCRELDEFINESBYPROPERTIES('0000000000000000000095',$,$,$,(#90),#94);
#100=IFCZONE('0000000000000000000100',$,'СПП в ГНС',$,'СПП',$);
#101=IFCGROUP('0000000000000000000101',$,'Общая площадь',$,'Общая');
#102=IFCRELASSIGNSTOGROUP('0000000000000000000102',$,$,$,(#90),$,#100);
#103=IFCRELASSIGNSTOGROUP('0000000000000000000103',$,$,$,(#90),$,#101);
#104=IFCPROPERTYSINGLEVALUE('ZoneCategory',$,IFCLABEL('Надземная'),$);
#105=IFCPROPERTYSET('0000000000000000000105',$,'Pset_ZoneCommon',$,(#104));
#106=IFCRELDEFINESBYPROPERTIES('0000000000000000000106',$,$,$,(#100),#105);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join("bimmux_ifc_space_zone_unit.ifc");
        fs::write(&tmp, ifc_step).unwrap();
        let blobs = std::env::temp_dir().join("bimmux_ifc_space_zone_blobs");
        let mut stats = MeshStats::default();
        let (els, _, ifc_stats) = parse_ifc(
            &tmp,
            &IfcImportOptions {
                out_units: "mm",
                offset: [0.0, 0.0, 0.0],
                default_level: "Level 1",
                class_filter: None,
                as_family: false,
                include_levels: true,
                psets_to_params: true,
                blobs_dir: &blobs,
                inline_face_limit: -1,
                write_blobs: false,
                prebuilt_meshes_only: false,
            },
            &mut stats,
        )
        .unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(ifc_stats.exported_spaces, 1);
        let room = els.iter().find(|e| e["kind"] == "room").unwrap();
        assert_eq!(room["name"], "Квартира 1");
        assert_eq!(room["type_name"], "Жилое помещение");
        assert_eq!(room["parameters"]["ObjectType"], "Жилое помещение");
        assert_eq!(room["parameters"]["PredefinedType"], "INTERNAL");
        assert_eq!(room["parameters"]["Description"], "Living suite");
        let ifc_zone = room["parameters"]["IfcZone"].as_str().unwrap();
        assert!(ifc_zone.contains("СПП в ГНС"), "IfcZone={}", ifc_zone);
        assert!(ifc_zone.contains("Общая площадь"), "IfcZone={}", ifc_zone);
        assert_eq!(
            room["parameters"]["IfcZone.Pset_ZoneCommon.ZoneCategory"],
            "Надземная"
        );
        // Both qualified Qto_* and short alias must be numeric parameters for `of: param:...`
        assert!(
            (room["parameters"]["Qto_SpaceBaseQuantities.GrossFloorArea"]
                .as_f64()
                .unwrap()
                - 48.2)
                .abs()
                < 1e-3
        );
        assert!(
            (room["parameters"]["GrossFloorArea"].as_f64().unwrap() - 48.2).abs() < 1e-3
        );
        assert!(
            (room["parameters"]["NetFloorArea"].as_f64().unwrap() - 42.5).abs() < 1e-3
        );
        assert_eq!(
            room["extensions"]["ifc"]["zones"].as_array().unwrap().len(),
            2
        );
    }

    #[test]
    fn arc149_ifc_space_emits_boundary_location_height_and_compiles_in_3d() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition'),'2;1');
FILE_NAME('space_geom.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'Proj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3,#4));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#4=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Floor 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,6000.,4000.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((3000.,2000.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3200.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#90=IFCSPACE('1x$yZ9aB8cD7eF6gH5iJ4k',$,'101',$,'Office',#21,#36,'Main Office',.ELEMENT.,.INTERNAL.,$);
#91=IFCRELAGGREGATES('0000000000000000000091',$,$,$,#20,(#90));
#92=IFCQUANTITYAREA('NetFloorArea',$,$,24.0,$);
#93=IFCELEMENTQUANTITY('0000000000000000000093',$,'Qto_SpaceBaseQuantities',$,$,(#92));
#94=IFCRELDEFINESBYPROPERTIES('0000000000000000000094',$,$,$,(#90),#93);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join("bimmux_arc149_ifc_space_geom.ifc");
        fs::write(&tmp, ifc_step).unwrap();
        let blobs = std::env::temp_dir().join("bimmux_arc149_blobs");
        let mut stats = MeshStats::default();
        let (els, _, ifc_stats) = parse_ifc(
            &tmp,
            &IfcImportOptions {
                out_units: "mm",
                offset: [0.0, 0.0, 0.0],
                default_level: "Floor 1",
                class_filter: None,
                as_family: false,
                include_levels: true,
                psets_to_params: true,
                blobs_dir: &blobs,
                inline_face_limit: -1,
                write_blobs: false,
                prebuilt_meshes_only: false,
            },
            &mut stats,
        )
        .unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(ifc_stats.exported_spaces, 1);
        let room = els.iter().find(|e| e["kind"] == "room").unwrap();
        // Even with Qto_SpaceBaseQuantities present, boundary, location and height must be emitted
        let bnd = room["boundary"].as_array().expect("boundary must be present on IfcSpace");
        assert_eq!(bnd.len(), 4, "rectangle space should simplify to 4 line segments: {:?}", bnd);
        assert!(bnd.iter().all(|s| s["type"] == "line"));
        let loc = room["location"].as_array().expect("location centroid must be present");
        assert!((loc[0].as_f64().unwrap() - 3000.0).abs() < 2.0, "loc={:?}", loc);
        assert!((loc[1].as_f64().unwrap() - 2000.0).abs() < 2.0, "loc={:?}", loc);
        assert!((room["height"].as_f64().unwrap() - 3200.0).abs() < 2.0);
        assert!((room["area_m2"].as_f64().unwrap() - 24.0).abs() < 1e-3);

        // Must compile to 3D prism geometry in bimmux-geom so Cockpit isolation highlights it
        let ir = json!({ "schema_version": "0.3", "units": "mm", "elements": els });
        let compiled = bimmux_geom::scene::ir_to_viewer_scene(
            &ir,
            None,
            None,
            &bimmux_geom::scene::SceneOptions::default(),
        );
        let space_mesh = compiled
            .get("elements")
            .and_then(Value::as_array)
            .and_then(|arr| arr.iter().find(|e| e["kind"] == "room"));
        assert!(space_mesh.is_some(), "IfcSpace must compile to 3D geometry in bimmux-geom");
        let meshes = space_mesh.unwrap()["meshes"]
            .as_array()
            .expect("IfcSpace compiled scene element must have meshes");
        assert!(
            meshes.iter().any(|m| !m["indices"].as_array().map(|a| a.is_empty()).unwrap_or(true)),
            "IfcSpace compiled prism must contain triangles: {:?}",
            meshes
        );
    }

    #[test]
    fn arc190_reports_skipped_ifc_external_spatial_element_and_unmeshed_products() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('skipped_classes.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'SkipProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,4000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((2000.,0.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'Wall-01',$,'Wall 200',#21,#36,'W-01',.STANDARD.);
#41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000041',$,$,$,(#40),#20);
#50=IFCEXTERNALSPATIALELEMENT('0000000000000000000050',$,'ExtZone-01',$,$,#21,$,'External Zone',.EXTERNAL.);
#60=IFCBEAM('0000000000000000000060',$,'UnmeshedBeam',$,$,#21,$,'B-01',.BEAM.);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join(format!(
            "bimmux_arc190_skipped_{}.ifc",
            std::process::id()
        ));
        fs::write(&tmp, ifc_step).unwrap();
        let blobs = std::env::temp_dir().join(format!(
            "bimmux_arc190_skipped_blobs_{}",
            std::process::id()
        ));
        let mut stats = MeshStats::default();
        let (els, meta, ifc_stats) = parse_ifc(
            &tmp,
            &IfcImportOptions {
                out_units: "mm",
                offset: [0.0, 0.0, 0.0],
                default_level: "Level 1",
                class_filter: None,
                as_family: false,
                include_levels: true,
                psets_to_params: false,
                blobs_dir: &blobs,
                inline_face_limit: -1,
                write_blobs: false,
                prebuilt_meshes_only: false,
            },
            &mut stats,
        )
        .unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(
            ifc_stats.skipped_classes.get("IfcExternalSpatialElement").copied(),
            Some(1),
            "expected IfcExternalSpatialElement=1 in skipped_classes: {:?}",
            ifc_stats.skipped_classes
        );
        assert_eq!(
            ifc_stats.skipped_classes.get("IfcBeam").copied(),
            Some(1),
            "expected unmeshed IfcBeam=1 in skipped_classes: {:?}",
            ifc_stats.skipped_classes
        );
        assert_eq!(ifc_stats.skipped_count, 2);
        assert_eq!(meta["skipped_count"], 2);
        assert_eq!(meta["skipped_classes"]["IfcExternalSpatialElement"], 1);
        assert_eq!(meta["skipped_classes"]["IfcBeam"], 1);

        let wall = els.iter().find(|e| e["name"] == "Wall-01").unwrap();
        assert_eq!(wall["category"], "OST_Walls");
        assert_eq!(wall["extensions"]["ifc_class"], "IfcWall");
    }

    #[test]
    fn arc190_consumed_ifc_opening_element_void_is_not_reported_as_skipped() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('wall_with_opening.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'OpeningProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#25=IFCDIRECTION((0.,0.,1.));
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,4000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((2000.,0.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#25,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'Wall-With-Void',$,'Wall 200',#21,#36,'W-01',.STANDARD.);
#41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000041',$,$,$,(#40),#20);
#50=IFCCARTESIANPOINT((1500.,0.,900.));
#51=IFCAXIS2PLACEMENT3D(#50,$,$);
#52=IFCLOCALPLACEMENT(#21,#51);
#53=IFCRECTANGLEPROFILEDEF(.AREA.,$,#54,1000.,300.);
#54=IFCAXIS2PLACEMENT2D(#55,$);
#55=IFCCARTESIANPOINT((500.,0.));
#56=IFCEXTRUDEDAREASOLID(#53,#11,#25,1200.);
#57=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#56));
#58=IFCPRODUCTDEFINITIONSHAPE($,$,(#57));
#60=IFCOPENINGELEMENT('0000000000000000000060',$,'Opening-01',$,$,#52,#58,.OPENING.);
#61=IFCRELVOIDSELEMENT('0000000000000000000061',$,$,$,#40,#60);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join(format!(
            "bimmux_arc190_opening_void_{}.ifc",
            std::process::id()
        ));
        let blobs = std::env::temp_dir().join(format!(
            "bimmux_arc190_opening_void_blobs_{}",
            std::process::id()
        ));
        fs::write(&tmp, ifc_step).unwrap();

        // 1. Default import (no --classes filter)
        let res = crate::build_ir_from_file(&crate::ImportFileOptions::for_cockpit(
            tmp.clone(),
            blobs.clone(),
        ))
        .unwrap();
        assert_eq!(
            res.ifc_stats.skipped_count, 0,
            "consumed IfcOpeningElement must not be counted as skipped: {:?}",
            res.ifc_stats.skipped_classes
        );
        assert!(res.ifc_stats.skipped_classes.is_empty());
        assert_eq!(res.extra_meta["skipped_count"], 0);
        assert!(
            res.ir_doc.get("diagnostics").is_none(),
            "must not emit IFC_SKIPPED_CLASSES diagnostic for consumed opening: {:?}",
            res.ir_doc.get("diagnostics")
        );

        // 2. With --classes IfcWall (consumed opening still not reported as skipped)
        let mut opts_filtered = crate::ImportFileOptions::for_cockpit(tmp.clone(), blobs);
        opts_filtered.classes = Some("IfcWall".to_string());
        let res_filtered = crate::build_ir_from_file(&opts_filtered).unwrap();
        let _ = fs::remove_file(&tmp);
        assert_eq!(
            res_filtered.ifc_stats.skipped_count, 0,
            "consumed IfcOpeningElement must not be counted as skipped under --classes: {:?}",
            res_filtered.ifc_stats.skipped_classes
        );
        assert!(res_filtered.ir_doc.get("diagnostics").is_none());
    }
}
