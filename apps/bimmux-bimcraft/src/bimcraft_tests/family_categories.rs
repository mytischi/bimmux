use super::*;
use crate::bimcraft::family_emit::map_bimcraft_family_category;
use crate::bimcraft::family_write::{
    is_valid_bimc_family_category, map_revit_category_to_bimcraft, resolve_bimc_component_category,
};

fn make_box_family(category: &str) -> Value {
    json!({
        "category": category,
        "parameters": [
            { "name": "Width", "kind": "length", "value": 600.0 }
        ],
        "types": { "Default": { "Width": 600.0 } },
        "planes": [
            { "guid": "p-xy", "name": "Ref. Level", "reference": "bottom", "level": true }
        ],
        "forms": [{
            "host": { "plane": "p-xy" },
            "sketch": [
                { "start": [-300.0, -300.0], "end": [300.0, -300.0] },
                { "start": [300.0, -300.0], "end": [300.0, 300.0] },
                { "start": [300.0, 300.0], "end": [-300.0, 300.0] },
                { "start": [-300.0, 300.0], "end": [-300.0, -300.0] }
            ],
            "from": 0.0,
            "to": 900.0
        }]
    })
}

#[test]
fn arc257_maps_all_bimcraft_loadable_family_categories_without_fallback_warning() {
    let cases: &[(&str, &str, &str)] = &[
        ("Column_Custom", "column", "OST_Columns"),
        ("StructCol_Custom", "structural_column", "OST_StructuralColumns"),
        ("StructCol_Exact", "structuralcolumn", "OST_StructuralColumns"),
        ("Beam_Custom", "beam", "OST_StructuralFraming"),
        ("AHU_Unit", "mechanical", "OST_MechanicalEquipment"),
        ("Chiller_Unit", "mechanical_equipment", "OST_MechanicalEquipment"),
        ("Desk_Unit", "furniture", "OST_Furniture"),
        ("Cabinet_Unit", "casework", "OST_Casework"),
        ("Sink_Unit", "plumbing", "OST_PlumbingFixtures"),
        ("WC_Unit", "plumbing_fixture", "OST_PlumbingFixtures"),
        ("Basin_Unit", "plumbing_fixtures", "OST_PlumbingFixtures"),
        ("Kitchen_Hood", "specialty", "OST_SpecialityEquipment"),
        ("Lab_Bench", "specialty_equipment", "OST_SpecialityEquipment"),
        ("Tree_Unit", "planting", "OST_Planting"),
        ("Bollard_Unit", "site", "OST_Site"),
        ("Figure_Unit", "entourage", "OST_Entourage"),
        ("Lamp_Unit", "lighting", "OST_LightingFixtures"),
        ("Sconce_Unit", "lighting_fixture", "OST_LightingFixtures"),
        ("Track_Unit", "lighting_fixtures", "OST_LightingFixtures"),
        ("Board_Unit", "equipment", "OST_ElectricalEquipment"),
        ("Panel_Unit", "electrical", "OST_ElectricalEquipment"),
        ("Switchgear_Unit", "electrical_equipment", "OST_ElectricalEquipment"),
        ("Outlet_Unit", "outlet", "OST_ElectricalFixtures"),
        ("Socket_Unit", "electrical_fixture", "OST_ElectricalFixtures"),
        ("Dimmer_Unit", "electrical_fixtures", "OST_ElectricalFixtures"),
        ("CableTrayFit_Unit", "cabletrayfitting", "OST_CableTrayFitting"),
        ("ConduitFit_Unit", "conduitfitting", "OST_ConduitFitting"),
        ("AV_Unit", "audiovisual", "OST_AudioVisualDevices"),
        ("FireProt_Unit", "fireprotection", "OST_FireProtection"),
        ("FireAlarm_Unit", "firealarm", "OST_FireAlarmDevices"),
        ("Sprinkler_Unit", "irrigationsprinkler", "OST_Sprinklers"),
        ("Valve_Unit", "irrigationvalve", "OST_PipeAccessory"),
        ("Generic_Box", "generic", "OST_GenericModel"),
        ("Generic_Model_Box", "generic_model", "OST_GenericModel"),
    ];

    let mut library = Map::new();
    let mut families = Map::new();
    let mut elements = Map::new();
    elements.insert(
        "1".to_string(),
        json!({ "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 }),
    );

    let mut next_lib = 1usize;
    for (idx, (fam_name, bc_cat, _)) in cases.iter().enumerate() {
        let fam_guid = format!("f-{idx}");
        let ft_guid = format!("ft-{idx}");
        library.insert(
            next_lib.to_string(),
            json!({ "kind": "family", "name": fam_name, "guid": fam_guid }),
        );
        next_lib += 1;
        library.insert(
            next_lib.to_string(),
            json!({ "kind": "family-type", "name": format!("{fam_name}: Default"), "guid": ft_guid }),
        );
        next_lib += 1;
        families.insert((*fam_name).to_string(), make_box_family(bc_cat));
        elements.insert(
            (idx + 2).to_string(),
            json!({
                "guid": format!("el-{idx}"),
                "category": "component",
                "family": fam_guid,
                "type": ft_guid,
                "level": "lvl-1",
                "at": [(idx as f64) * 1500.0, 0.0]
            }),
        );
    }

    let project = json!({
        "uid": 25701,
        "library": library,
        "families": families,
        "elements": elements
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let fdefs = ir["family_definitions"].as_array().unwrap();
    for (fam_name, bc_cat, expected_ost) in cases {
        let fd = fdefs
            .iter()
            .find(|f| f["name"].as_str() == Some(*fam_name))
            .unwrap_or_else(|| panic!("missing family_definition for {fam_name}"));
        assert_eq!(
            fd["category"].as_str(),
            Some(*expected_ost),
            "category mismatch for BIMCraft '{bc_cat}' ({fam_name})"
        );
    }

    let diags = ir
        .get("diagnostics")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let fallback_warns: Vec<&Value> = diags
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_FAMILY_CATEGORY_FALLBACK")
        .collect();
    assert!(
        fallback_warns.is_empty(),
        "known categories must not emit BIMCRAFT_FAMILY_CATEGORY_FALLBACK: {fallback_warns:?}"
    );
}

#[test]
fn arc257_emits_structured_warning_on_unmapped_family_category_and_not_on_empty() {
    let project = json!({
        "uid": 25702,
        "library": {
            "1": { "kind": "family", "name": "Mystery_Part", "guid": "f-unk" },
            "2": { "kind": "family-type", "name": "Mystery_Part: Default", "guid": "ft-unk" },
            "3": { "kind": "family", "name": "Uncategorized_Part", "guid": "f-empty" },
            "4": { "kind": "family-type", "name": "Uncategorized_Part: Default", "guid": "ft-empty" }
        },
        "families": {
            "Mystery_Part": make_box_family("escalator_custom"),
            "Uncategorized_Part": {
                "types": { "Default": {} },
                "forms": []
            },
            "Baluster_Part": {
                "category": "baluster",
                "types": { "Default": {} },
                "forms": []
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": {
                "guid": "el-unk",
                "category": "component",
                "family": "f-unk",
                "type": "ft-unk",
                "level": "lvl-1",
                "at": [0.0, 0.0]
            },
            "3": {
                "guid": "el-empty",
                "category": "component",
                "family": "f-empty",
                "type": "ft-empty",
                "level": "lvl-1",
                "at": [2000.0, 0.0]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, true).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let fdefs = ir["family_definitions"].as_array().unwrap();
    assert!(
        fdefs.iter().all(|f| f["name"] != "Baluster_Part"),
        "baluster families should be skipped without emitting family_definitions or fallback warnings"
    );
    let mystery = fdefs
        .iter()
        .find(|f| f["name"] == "Mystery_Part")
        .unwrap();
    assert_eq!(mystery["category"], "OST_GenericModel");

    let diags = ir["diagnostics"].as_array().unwrap();
    let warns: Vec<&Value> = diags
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_FAMILY_CATEGORY_FALLBACK")
        .collect();
    assert_eq!(warns.len(), 1, "expected exactly 1 fallback warning: {warns:?}");
    let w = warns[0];
    assert_eq!(w["level"], "warn");
    assert_eq!(w["metrics"]["family"], "Mystery_Part");
    assert_eq!(w["metrics"]["source_category"], "escalator_custom");
    assert_eq!(w["metrics"]["fallback_category"], "OST_GenericModel");
    let msg = w["message"].as_str().unwrap();
    assert!(msg.contains("Mystery_Part"));
    assert!(msg.contains("escalator_custom"));
    assert!(msg.contains("OST_GenericModel"));
}

#[test]
fn arc257_bidirectional_roundtrip_revit_ost_to_bimcraft_and_back() {
    let roundtrip_ost = [
        ("OST_Doors", "door"),
        ("OST_Windows", "window"),
        ("OST_Columns", "column"),
        ("OST_StructuralColumns", "structuralcolumn"),
        ("OST_StructuralFraming", "beam"),
        ("OST_MechanicalEquipment", "mechanical"),
        ("OST_Furniture", "furniture"),
        ("OST_Casework", "casework"),
        ("OST_PlumbingFixtures", "plumbing"),
        ("OST_DuctFitting", "ductfitting"),
        ("OST_DuctAccessory", "ductaccessory"),
        ("OST_DuctTerminal", "airterminal"),
        ("OST_CableTrayFitting", "cabletrayfitting"),
        ("OST_ConduitFitting", "conduitfitting"),
        ("OST_AudioVisualDevices", "audiovisual"),
        ("OST_FireProtection", "fireprotection"),
        ("OST_FireAlarmDevices", "firealarm"),
        ("OST_Sprinklers", "irrigationsprinkler"),
        ("OST_SpecialityEquipment", "specialty"),
        ("OST_Planting", "planting"),
        ("OST_Site", "site"),
        ("OST_Entourage", "entourage"),
        ("OST_LightingFixtures", "lighting"),
        ("OST_ElectricalEquipment", "equipment"),
        ("OST_ElectricalFixtures", "outlet"),
        ("OST_GenericModel", "generic"),
    ];

    for (ost, expected_bc) in roundtrip_ost {
        let bc = map_revit_category_to_bimcraft(ost);
        assert_eq!(bc, expected_bc, "OST -> BIMCraft mismatch for {ost}");
        assert!(
            is_valid_bimc_family_category(bc),
            "emitted BIMCraft token '{bc}' for {ost} must be a valid BIMCraft Category variant"
        );
        let (back_ost, _, mapped) = map_bimcraft_family_category(bc);
        assert!(mapped, "BIMCraft '{bc}' must map without fallback");
        assert_eq!(back_ost, ost, "round-trip mismatch for {ost} -> {bc}");
    }

    // Categories without dedicated BIMCraft variants map to valid BIMCraft tokens (never invalid serde strings)
    assert_eq!(map_revit_category_to_bimcraft("OST_StructuralFoundation"), "generic");
    assert_eq!(map_revit_category_to_bimcraft("OST_Parking"), "site");

    // Verify full IR -> BIMCraft write -> IR read roundtrip for component families
    let ir_in = json!({
        "schema_version": "0.3",
        "units": "mm",
        "source": { "id": "sample" },
        "family_definitions": [
            {
                "key": "sample/Column_Custom",
                "name": "Column_Custom",
                "category": "OST_Columns",
                "hosting": "level",
                "types": [{ "key": "Default", "name": "Default", "values": {} }],
                "baked": { "Default": { "mesh": { "vertices": [[0,0,0],[300,0,0],[300,300,0],[0,300,0],[0,0,3000],[300,0,3000],[300,300,3000],[0,300,3000]], "faces": [[0,1,2],[0,2,3],[4,5,6],[4,6,7]] } } }
            },
            {
                "key": "sample/StructCol_Custom",
                "name": "StructCol_Custom",
                "category": "OST_StructuralColumns",
                "hosting": "level",
                "types": [{ "key": "Default", "name": "Default", "values": {} }],
                "baked": { "Default": { "mesh": { "vertices": [[0,0,0],[400,0,0],[400,400,0],[0,400,0],[0,0,3000],[400,0,3000],[400,400,3000],[0,400,3000]], "faces": [[0,1,2],[0,2,3],[4,5,6],[4,6,7]] } } }
            },
            {
                "key": "sample/AHU_Unit",
                "name": "AHU_Unit",
                "category": "OST_MechanicalEquipment",
                "hosting": "level",
                "types": [{ "key": "Default", "name": "Default", "values": {} }],
                "baked": { "Default": { "mesh": { "vertices": [[0,0,0],[1000,0,0],[1000,800,0],[0,800,0],[0,0,600],[1000,0,600],[1000,800,600],[0,800,600]], "faces": [[0,1,2],[0,2,3],[4,5,6],[4,6,7]] } } }
            },
            {
                "key": "sample/Panel_Unit",
                "name": "Panel_Unit",
                "category": "OST_ElectricalEquipment",
                "hosting": "level",
                "types": [{ "key": "Default", "name": "Default", "values": {} }],
                "baked": { "Default": { "mesh": { "vertices": [[0,0,0],[600,0,0],[600,250,0],[0,250,0],[0,0,800],[600,0,800],[600,250,800],[0,250,800]], "faces": [[0,1,2],[0,2,3],[4,5,6],[4,6,7]] } } }
            },
            {
                "key": "sample/Kitchen_Hood",
                "name": "Kitchen_Hood",
                "category": "OST_SpecialityEquipment",
                "hosting": "level",
                "types": [{ "key": "Default", "name": "Default", "values": {} }],
                "baked": { "Default": { "mesh": { "vertices": [[0,0,0],[900,0,0],[900,500,0],[0,500,0],[0,0,400],[900,0,400],[900,500,400],[0,500,400]], "faces": [[0,1,2],[0,2,3],[4,5,6],[4,6,7]] } } }
            }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "el/col", "kind": "family_instance", "family_ref": "sample/Column_Custom", "family_name": "Column_Custom", "type_name": "Default", "level": "Level 1", "location": [0.0, 0.0, 0.0] },
            { "sync_key": "el/scol", "kind": "family_instance", "family_ref": "sample/StructCol_Custom", "family_name": "StructCol_Custom", "type_name": "Default", "level": "Level 1", "location": [1000.0, 0.0, 0.0] },
            { "sync_key": "el/ahu", "kind": "family_instance", "family_ref": "sample/AHU_Unit", "family_name": "AHU_Unit", "type_name": "Default", "level": "Level 1", "location": [2000.0, 0.0, 0.0] },
            { "sync_key": "el/panel", "kind": "family_instance", "family_ref": "sample/Panel_Unit", "family_name": "Panel_Unit", "type_name": "Default", "level": "Level 1", "location": [3000.0, 0.0, 0.0] },
            { "sync_key": "el/hood", "kind": "family_instance", "family_ref": "sample/Kitchen_Hood", "family_name": "Kitchen_Hood", "type_name": "Default", "level": "Level 1", "location": [4000.0, 0.0, 0.0] }
        ]
    });

    let (bimc, _, _) = convert_ir_to_bimc_project(&ir_in, None, Some("Roundtrip")).unwrap();
    assert_eq!(bimc["families"]["Column_Custom"]["category"], "column");
    assert_eq!(bimc["families"]["StructCol_Custom"]["category"], "structuralcolumn");
    assert_eq!(bimc["families"]["AHU_Unit"]["category"], "mechanical");
    assert_eq!(bimc["families"]["Panel_Unit"]["category"], "equipment");
    assert_eq!(bimc["families"]["Kitchen_Hood"]["category"], "specialty");

    // resolve_bimc_component_category preserves canonical tokens and normalizes aliases to valid BIMCraft tokens
    assert_eq!(
        resolve_bimc_component_category(Some(&json!({
            "category": "OST_MechanicalEquipment",
            "source_meta": { "bimcraft_category": "mechanical" }
        }))),
        "mechanical"
    );
    assert_eq!(
        resolve_bimc_component_category(Some(&json!({
            "category": "OST_StructuralColumns",
            "source_meta": { "bimcraft_category": "structural_column" }
        }))),
        "structuralcolumn"
    );
    assert_eq!(
        resolve_bimc_component_category(Some(&json!({
            "category": "OST_ElectricalEquipment",
            "source_meta": { "bimcraft_category": "electrical_equipment" }
        }))),
        "equipment"
    );
    assert_eq!(
        resolve_bimc_component_category(Some(&json!({
            "category": "OST_ElectricalFixtures",
            "source_meta": { "bimcraft_category": "electrical_fixture" }
        }))),
        "outlet"
    );
    assert_eq!(
        resolve_bimc_component_category(Some(&json!({
            "category": "OST_Columns"
        }))),
        "column"
    );

    let ir_back = convert_bimc_project(&bimc, None, None, "internal", None, false).unwrap();
    let fdefs_back = ir_back["family_definitions"].as_array().unwrap();
    assert_eq!(
        fdefs_back.iter().find(|f| f["name"] == "Column_Custom").unwrap()["category"],
        "OST_Columns"
    );
    assert_eq!(
        fdefs_back.iter().find(|f| f["name"] == "StructCol_Custom").unwrap()["category"],
        "OST_StructuralColumns"
    );
    assert_eq!(
        fdefs_back.iter().find(|f| f["name"] == "AHU_Unit").unwrap()["category"],
        "OST_MechanicalEquipment"
    );
    assert_eq!(
        fdefs_back.iter().find(|f| f["name"] == "Panel_Unit").unwrap()["category"],
        "OST_ElectricalEquipment"
    );
    assert_eq!(
        fdefs_back.iter().find(|f| f["name"] == "Kitchen_Hood").unwrap()["category"],
        "OST_SpecialityEquipment"
    );
}
