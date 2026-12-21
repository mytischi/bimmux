//! Pure-Rust IFC2x3 / IFC4 / IFC4X3 -> Scene/BIM IR importer powered by `ifc-lite-core`
//! and `ifc-lite-geometry` (zero Python, zero `ifcopenshell`, zero C++ OpenCASCADE).

use crate::mesh::{attach_mesh_geometry, round4, sanitize_key, MeshStats};
use ifc_lite_core::{
    build_entity_index, declared_schema_bounded, has_geometry_by_name, AttributeValue,
    EntityDecoder, EntityScanner, IfcType,
};
use ifc_lite_geometry::GeometryRouter;
use rustc_hash::FxHashMap;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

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
        "IfcSite" | "IfcGeographicElement" => "OST_Site",
        "IfcFurniture" | "IfcFurnishingElement" => "OST_Furniture",
        "IfcPipeSegment" | "IfcPipeFitting" => "OST_PipeCurves",
        "IfcDuctSegment" | "IfcDuctFitting" => "OST_DuctCurves",
        "IfcCableCarrierSegment" | "IfcCableCarrierFitting" => "OST_CableTray",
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
) -> Result<(Vec<Value>, Value), String> {
    let content = fs::read_to_string(path)
        .map_err(|e| format!("Failed reading IFC '{}': {}", path.display(), e))?;
    let schema_name = declared_schema_bounded(content.as_bytes())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "IFC4".to_string());

    let index = build_entity_index(&content);
    let mut decoder = EntityDecoder::with_index(&content, index);
    let router = GeometryRouter::with_units(&content, &mut decoder);
    let file_to_m = router.unit_scale();
    let geom_scale = if opts.out_units == "mm" { 1000.0 } else { 1.0 };
    let storey_scale = file_to_m * geom_scale;

    // Pass 1: Scan STEP entities to gather storeys, spatial containment, voids, psets, types, and products
    let mut storey_ids: Vec<u32> = Vec::new();
    let mut rel_contain_ids: Vec<u32> = Vec::new();
    let mut rel_void_ids: Vec<u32> = Vec::new();
    let mut rel_pset_ids: Vec<u32> = Vec::new();
    let mut rel_type_ids: Vec<u32> = Vec::new();
    let mut product_ids: Vec<(u32, String)> = Vec::new();

    let mut scanner = EntityScanner::new(&content);
    while let Some((id, type_name, _, _)) = scanner.next_entity() {
        let ifc_type = IfcType::from_str(type_name);
        match ifc_type {
            IfcType::IfcBuildingStorey => storey_ids.push(id),
            IfcType::IfcRelContainedInSpatialStructure => rel_contain_ids.push(id),
            IfcType::IfcRelVoidsElement => rel_void_ids.push(id),
            IfcType::IfcRelDefinesByProperties => rel_pset_ids.push(id),
            IfcType::IfcRelDefinesByType => rel_type_ids.push(id),
            _ => {
                if has_geometry_by_name(type_name) {
                    product_ids.push((id, ifc_type.name().to_string()));
                }
            }
        }
    }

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

    // Build element -> storey map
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

    // Build host -> opening void index for CSG boolean wall/slab cuts
    let mut void_index: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for rid in rel_void_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            if let (Some(host_id), Some(op_id)) = (rel.get_ref(4), rel.get_ref(5)) {
                void_index.entry(host_id).or_default().push(op_id);
            }
        }
    }

    // Build element -> Pset_* map
    let mut elem_psets: HashMap<u32, BTreeMap<String, Value>> = HashMap::new();
    for rid in rel_pset_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            let (Some(obj_ids), Some(pdef_id)) = (rel.get_refs(4), rel.get_ref(5)) else {
                continue;
            };
            let Ok(pdef) = decoder.decode_by_id(pdef_id) else {
                continue;
            };
            if pdef.ifc_type != IfcType::IfcPropertySet {
                continue;
            }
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
    }

    // Build element -> type_name map
    let mut elem_types: HashMap<u32, String> = HashMap::new();
    for rid in rel_type_ids {
        if let Ok(rel) = decoder.decode_by_id(rid) {
            if let (Some(obj_ids), Some(tid)) = (rel.get_refs(4), rel.get_ref(5)) {
                if let Ok(tent) = decoder.decode_by_id(tid) {
                    if let Some(tname) = tent.get_string(2).filter(|s| !s.trim().is_empty()) {
                        let tstr = tname.trim().to_string();
                        for oid in obj_ids {
                            elem_types.insert(oid, tstr.clone());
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

    // 1. Optional IR 'level' elements from IfcBuildingStorey
    if opts.include_levels {
        for (_, sid) in &storeys_list {
            if let Some(st) = storeys_by_id.get(sid) {
                let sk = unique_key(&format!("ifc:level/{}", st.name));
                elements.push(json!({
                    "sync_key": sk,
                    "kind": "level",
                    "name": st.name,
                    "elevation": round4(st.elev_out),
                    "extensions": {
                        "ifc": {
                            "global_id": st.global_id,
                            "class": "IfcBuildingStorey",
                        }
                    }
                }));
            }
        }
    }

    // 2. Geometric products -> tessellated meshes with CSG opening cuts
    let mut class_counts: BTreeMap<String, usize> = BTreeMap::new();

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
        // Representation attribute is index 6 on IfcProduct
        if ent.get_ref(6).is_none() {
            continue;
        }

        let mesh_res = if void_index.contains_key(&pid) {
            router.process_element_with_voids(&ent, &mut decoder, &void_index)
        } else {
            router.process_element(&ent, &mut decoder)
        };
        let Ok(mesh) = mesh_res else {
            continue;
        };
        if mesh.positions.len() < 9 || mesh.indices.len() < 3 {
            continue;
        }

        let mut verts: Vec<[f64; 3]> = Vec::with_capacity(mesh.positions.len() / 3);
        for chunk in mesh.positions.as_chunks::<3>().0 {
            verts.push([
                round4(chunk[0] as f64 * geom_scale + opts.offset[0]),
                round4(chunk[1] as f64 * geom_scale + opts.offset[1]),
                round4(chunk[2] as f64 * geom_scale + opts.offset[2]),
            ]);
        }
        let n_v = verts.len();
        let mut faces: Vec<[usize; 3]> = Vec::with_capacity(mesh.indices.len() / 3);
        for tri in mesh.indices.as_chunks::<3>().0 {
            let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
            if a < n_v && b < n_v && c < n_v && a != b && b != c && a != c {
                faces.push([a, b, c]);
            }
        }
        if faces.is_empty() {
            continue;
        }

        *class_counts.entry(cls_name.clone()).or_insert(0) += 1;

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
    });
    Ok((elements, meta))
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
#40=IFCWALL('0000000000000000000040',$,'NorthWall',$,'Basic Wall 200',#21,#36,'W-01',.STANDARD.);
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
        let (els, meta) = parse_ifc(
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
        assert_eq!(els.len(), 2); // level + wall
        let wall = els.iter().find(|e| e["name"] == "NorthWall").unwrap();
        assert_eq!(wall["category"], "OST_Walls");
        assert_eq!(wall["layer"], "Level 1/IfcWall");
        assert_eq!(wall["parameters"]["Pset_WallCommon.FireRating"], "REI60");
        assert!(!wall["mesh"]["vertices"].as_array().unwrap().is_empty());
        assert!(stats.total_faces >= 12);
        let mn = stats.bbox_min.unwrap();
        let mx = stats.bbox_max.unwrap();
        // Verify Z-up mm extrusion: X in [0..4000], Y in [-100..100], Z in [0..3000]
        assert!((mn[0] - 0.0).abs() < 1.0 && (mx[0] - 4000.0).abs() < 1.0, "X bbox={:?}..{:?}", mn, mx);
        assert!((mn[1] - -100.0).abs() < 1.0 && (mx[1] - 100.0).abs() < 1.0, "Y bbox={:?}..{:?}", mn, mx);
        assert!((mn[2] - 0.0).abs() < 1.0 && (mx[2] - 3000.0).abs() < 1.0, "Z bbox={:?}..{:?}", mn, mx);
    }
}
