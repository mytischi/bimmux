//! Pure-Rust IFC2x3 / IFC4 / IFC4X3 -> Scene/BIM IR importer powered by `ifc-lite-core`
//! and `ifc-lite-geometry` (zero Python, zero `ifcopenshell`, zero C++ OpenCASCADE).

use crate::mesh::{attach_mesh_geometry, round4, sanitize_key, MeshStats};
use ifc_lite_core::{
    build_entity_index, declared_schema_bounded, has_geometry_by_name, AttributeValue,
    DecodedEntity, EntityDecoder, EntityScanner, IfcType,
};
use ifc_lite_geometry::{GeometryRouter, RouterConfig};
use rustc_hash::FxHashMap;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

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
        "IfcWall" | "IfcWallStandardCase" | "IfcCurtainWall" => "OST_Walls",
        "IfcSlab" => "OST_Floors",
        "IfcRoof" => "OST_Roofs",
        "IfcColumn" => "OST_Columns",
        "IfcBeam" | "IfcMember" | "IfcPlate" => "OST_StructuralFraming",
        "IfcFooting" | "IfcPile" => "OST_StructuralFoundation",
        "IfcWindow" => "OST_Windows",
        "IfcDoor" => "OST_Doors",
        "IfcStair" | "IfcStairFlight" => "OST_Stairs",
        "IfcRamp" => "OST_Ramps",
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
            for sid in ent.get_refs(0)? {
                if let Some(app) = extract_style_appearance(sid, decoder, depth + 1) {
                    return Some(app);
                }
            }
            None
        }
        IfcType::IfcSurfaceStyle => {
            for sid in ent.get_refs(2)? {
                if let Some(app) = extract_style_appearance(sid, decoder, depth + 1) {
                    return Some(app);
                }
            }
            None
        }
        IfcType::IfcSurfaceStyleRendering | IfcType::IfcSurfaceStyleShading => {
            let col_id = ent.get_ref(0)?;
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
    for sid in style_ids {
        if let Some(app) = extract_style_appearance(sid, decoder, 0) {
            return Some(app);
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

/// Summary statistics from [`parse_ifc`], including counts of skipped elements without geometry.
#[derive(Debug, Clone, Default)]
pub struct IfcParseStats {
    pub total_products: usize,
    pub exported_products: usize,
    pub exported_spaces: usize,
    pub exported_levels: usize,
    pub skipped_no_geometry: usize,
    pub skipped_mesh_failed: usize,
}

impl IfcParseStats {
    pub fn skipped_without_geometry(&self) -> usize {
        self.skipped_no_geometry + self.skipped_mesh_failed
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
}

pub fn parse_ifc(
    path: &Path,
    opts: &IfcImportOptions<'_>,
    mesh_stats: &mut MeshStats,
) -> Result<(Vec<Value>, Value, IfcParseStats), String> {
    let raw_bytes = fs::read(path)
        .map_err(|e| format!("Failed reading IFC '{}': {}", path.display(), e))?;
    let content = decode_ifc_bytes(raw_bytes);
    let schema_name = declared_schema_bounded(content.as_bytes())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "IFC4".to_string());

    let index = build_entity_index(&content);
    let mut decoder = EntityDecoder::with_index(&content, index);

    // Probe unit scale and large-coordinate RTC offset (e.g. MSK/UTM survey coordinates).
    let probe_router = GeometryRouter::with_units(&content, &mut decoder);
    let file_to_m = probe_router.unit_scale();
    let rtc = probe_router
        .detect_rtc_offset_for_file(content.as_bytes(), &mut decoder)
        .map(|v| v.offset())
        .unwrap_or((0.0, 0.0, 0.0));

    // Build router with BOTH model-wide RTC offset AND per-element f64 local frames so that
    // survey coordinates (e.g. X=400 km, Y=6200 km) never lose f32 precision on thin walls/columns.
    let mut router = GeometryRouter::from_config(RouterConfig {
        unit_scale: file_to_m,
        rtc_offset: rtc,
        local_frame: Some(true),
        ..RouterConfig::default()
    });
    router.enable_content_dedup_shared(GeometryRouter::new_dedup_cache());

    let geom_scale = if opts.out_units == "mm" { 1000.0 } else { 1.0 };
    let storey_scale = file_to_m * geom_scale;

    // Pass 1: Scan STEP entities to gather storeys, spaces, spatial containment/aggregation,
    // voids, psets/quantities, types, materials, styles, and geometric products.
    let mut project_id: Option<u32> = None;
    let mut storey_ids: Vec<u32> = Vec::new();
    let mut space_ids: Vec<u32> = Vec::new();
    let mut rel_contain_ids: Vec<u32> = Vec::new();
    let mut rel_agg_ids: Vec<u32> = Vec::new();
    let mut rel_void_ids: Vec<u32> = Vec::new();
    let mut rel_pset_ids: Vec<u32> = Vec::new();
    let mut rel_type_ids: Vec<u32> = Vec::new();
    let mut rel_mat_ids: Vec<u32> = Vec::new();
    let mut styled_item_ids: Vec<u32> = Vec::new();
    let mut mat_rep_ids: Vec<u32> = Vec::new();
    let mut product_ids: Vec<(u32, String)> = Vec::new();

    let mut scanner = EntityScanner::new(&content);
    while let Some((id, type_name, _, _)) = scanner.next_entity() {
        let ifc_type = IfcType::from_str(type_name);
        match ifc_type {
            IfcType::IfcProject => {
                if project_id.is_none() {
                    project_id = Some(id);
                }
            }
            IfcType::IfcBuildingStorey => storey_ids.push(id),
            IfcType::IfcSpace => space_ids.push(id),
            IfcType::IfcRelContainedInSpatialStructure => rel_contain_ids.push(id),
            IfcType::IfcRelAggregates => rel_agg_ids.push(id),
            IfcType::IfcRelVoidsElement => rel_void_ids.push(id),
            IfcType::IfcRelDefinesByProperties => rel_pset_ids.push(id),
            IfcType::IfcRelDefinesByType => rel_type_ids.push(id),
            IfcType::IfcRelAssociatesMaterial => rel_mat_ids.push(id),
            IfcType::IfcStyledItem => styled_item_ids.push(id),
            IfcType::IfcMaterialDefinitionRepresentation => mat_rep_ids.push(id),
            _ => {
                if has_geometry_by_name(type_name) {
                    product_ids.push((id, ifc_type.name().to_string()));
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

    // Build host -> opening void index for CSG boolean wall/slab cuts
    let mut void_index: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for rid in rel_void_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            if let (Some(host_id), Some(op_id)) = (rel.get_ref(4), rel.get_ref(5)) {
                void_index.entry(host_id).or_default().push(op_id);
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

    // Build object/type -> (material_name, primary_material_id) from IfcRelAssociatesMaterial
    let mut elem_materials: HashMap<u32, (String, Option<u32>)> = HashMap::new();
    for rid in rel_mat_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            if let (Some(obj_ids), Some(mat_id)) = (rel.get_refs(4), rel.get_ref(5)) {
                if let Some(mat_info) = resolve_material_select(mat_id, &mut decoder) {
                    for oid in obj_ids {
                        elem_materials.entry(oid).or_insert_with(|| mat_info.clone());
                    }
                }
            }
        }
    }

    // Build representation item -> surface appearance from IfcStyledItem
    let mut item_styles: HashMap<u32, SurfaceAppearance> = HashMap::new();
    for sid in styled_item_ids {
        if let Ok(ent) = decoder.decode_by_id(sid) {
            if let Some(target_item) = ent.get_ref(0) {
                if let Some(app) = extract_styled_item_appearance(&ent, &mut decoder) {
                    item_styles.entry(target_item).or_insert(app);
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

    // 2. IfcSpace -> IR `kind: "room"` (for NIA / Placed Rooms without blocking 3D walls)
    let include_spaces = opts
        .class_filter
        .map(|cf| cf.contains("IfcSpace"))
        .unwrap_or(true);
    if include_spaces {
        for sp_id in space_ids {
            let Ok(ent) = decoder.decode_by_id(sp_id) else {
                continue;
            };
            let gid = ent
                .get_string(0)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("id_{}", sp_id));
            let sk = unique_key(&format!("ifc:IfcSpace/{}", gid));
            let raw_name = ent.get_string(2).map(str::trim).filter(|s| !s.is_empty());
            let long_name = ent.get_string(7).map(str::trim).filter(|s| !s.is_empty());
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
            if let Some(ln) = long_name {
                ifc_ext.insert("long_name".into(), Value::String(ln.to_string()));
            }

            let mut revit_params = Map::new();
            if let Some(rn) = raw_name {
                revit_params.insert("Number".into(), Value::String(rn.to_string()));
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
            }

            // If IfcSpace has no declared Qto_* area, derive floor area from its 3D representation
            // (without emitting a solid 3D mesh that would block interior walls in the viewport).
            if area_m2_opt.is_none() && ent.get_ref(6).is_some() {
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
                    let derived_a = compute_upward_area_m2(&sp_verts_m, &sp_faces);
                    if derived_a > 0.01 {
                        area_m2_opt = Some(round4(derived_a));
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
            el.insert("extensions".into(), json!({ "ifc": Value::Object(ifc_ext) }));

            *class_counts.entry("IfcSpace".to_string()).or_insert(0) += 1;
            ifc_stats.exported_spaces += 1;
            elements.push(Value::Object(el));
        }
    }

    // 3. Geometric products -> tessellated meshes with CSG opening cuts & f64 survey-coordinate reconstruction
    for (pid, cls_name) in product_ids {
        if let Some(cf) = opts.class_filter {
            if !cf.contains(&cls_name) {
                continue;
            }
        } else if is_skipped_by_default(&cls_name) {
            continue;
        }

        let Ok(ent) = decoder.decode_by_id(pid) else {
            continue;
        };
        ifc_stats.total_products += 1;

        // Representation attribute is index 6 on IfcProduct
        if ent.get_ref(6).is_none() {
            ifc_stats.skipped_no_geometry += 1;
            continue;
        }

        let parts_res = if void_index.contains_key(&pid) {
            router.process_element_with_voids_parts(&ent, &mut decoder, &void_index)
        } else {
            router.process_element_parts(&ent, &mut decoder)
        };
        let Ok(parts) = parts_res else {
            ifc_stats.skipped_mesh_failed += 1;
            continue;
        };

        let mut verts: Vec<[f64; 3]> = Vec::new();
        let mut faces: Vec<[usize; 3]> = Vec::new();
        for part in parts {
            if part.positions.len() < 9 || part.indices.len() < 3 {
                continue;
            }
            let base_v = verts.len();
            let (rx, ry, rz) = if part.rtc_applied { rtc } else { (0.0, 0.0, 0.0) };
            for chunk in part.positions.as_chunks::<3>().0 {
                // Reconstruct world coordinates in full f64 precision BEFORE unit scaling/offset!
                let wx_m = chunk[0] as f64 + part.origin[0] + rx;
                let wy_m = chunk[1] as f64 + part.origin[1] + ry;
                let wz_m = chunk[2] as f64 + part.origin[2] + rz;
                verts.push([
                    round4(wx_m * geom_scale + opts.offset[0]),
                    round4(wy_m * geom_scale + opts.offset[1]),
                    round4(wz_m * geom_scale + opts.offset[2]),
                ]);
            }
            let end_v = verts.len();
            for tri in part.indices.as_chunks::<3>().0 {
                let (a, b, c) = (
                    base_v + tri[0] as usize,
                    base_v + tri[1] as usize,
                    base_v + tri[2] as usize,
                );
                if a < end_v && b < end_v && c < end_v && a != b && b != c && a != c {
                    faces.push([a, b, c]);
                }
            }
        }
        if faces.is_empty() {
            ifc_stats.skipped_mesh_failed += 1;
            continue;
        }

        *class_counts.entry(cls_name.clone()).or_insert(0) += 1;
        ifc_stats.exported_products += 1;

        let storey_name = elem_storey
            .get(&pid)
            .and_then(|sid| storeys_by_id.get(sid))
            .map(|s| s.name.as_str())
            .unwrap_or(opts.default_level);

        let gid = ent
            .get_string(0)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("id_{}", pid));
        let sk = unique_key(&format!("ifc:{}/{}", cls_name, gid));
        let elem_name = ent
            .get_string(2)
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .unwrap_or_else(|| sk.clone());

        let mut ifc_ext = Map::new();
        ifc_ext.insert("global_id".into(), Value::String(gid.clone()));
        ifc_ext.insert("class".into(), Value::String(cls_name.clone()));
        ifc_ext.insert("storey".into(), Value::String(storey_name.to_string()));
        if let Some(tag) = ent.get_string(7).filter(|s| !s.is_empty()) {
            ifc_ext.insert("tag".into(), Value::String(tag.to_string()));
        }
        if let Some(ot) = ent.get_string(4).filter(|s| !s.is_empty()) {
            ifc_ext.insert("object_type".into(), Value::String(ot.to_string()));
        }

        let mut summary_bits = vec![cls_name.clone(), format!("GlobalId={}", gid)];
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
        el.insert("ifc_guid".into(), Value::String(gid));
        el.insert("category".into(), Value::String(revit_cat.into()));
        el.insert(
            "layer".into(),
            Value::String(format!("{}/{}", storey_name, cls_name)),
        );
        if let Some(tname) = ent
            .get_string(4)
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .or_else(|| elem_types.get(&pid).cloned())
        {
            el.insert("type_name".into(), Value::String(tname));
        }

        // Material association (instance first, then IfcTypeObject fallback)
        let mat_info = elem_materials
            .get(&pid)
            .or_else(|| elem_type_ids.get(&pid).and_then(|tid| elem_materials.get(tid)))
            .cloned();
        let primary_mat_id = mat_info.as_ref().and_then(|(_, mid)| *mid);
        if let Some((ref mat_name, _)) = mat_info {
            el.insert("material".into(), Value::String(mat_name.clone()));
        }

        // Optional explicit IFC surface style color/opacity
        if let Some(app) = resolve_product_appearance(
            &ent,
            &item_styles,
            &mat_styles,
            primary_mat_id,
            &mut decoder,
        ) {
            el.insert("color_rgb".into(), json!(app.rgb));
            if let Some(op) = app.opacity {
                el.insert("opacity".into(), json!(round4(op)));
            }
        }

        // Qto_* quantities -> extensions.ifc.quantities AND top-level quantities
        if let Some(q) = elem_quantities.get(&pid) {
            if let Some(ext_q) = q.to_ext_json() {
                ifc_ext.insert("quantities".into(), ext_q);
            }
            if let Some(top_q) = q.to_top_level_json(&cls_name) {
                el.insert("quantities".into(), top_q);
            }
        }

        el.insert("parameters".into(), Value::Object(revit_params));
        el.insert("extensions".into(), json!({ "ifc": Value::Object(ifc_ext) }));

        attach_mesh_geometry(
            &mut el,
            &verts,
            &faces,
            opts.blobs_dir,
            opts.inline_face_limit,
            mesh_stats,
            opts.write_blobs,
        )?;
        elements.push(Value::Object(el));
    }

    let meta = json!({
        "schema": schema_name,
        "engine": "ifc-lite",
        "storeys": storeys_list.len(),
        "classes": class_counts,
        "skipped_without_geometry": ifc_stats.skipped_without_geometry(),
    });
    Ok((elements, meta, ifc_stats))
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
}
