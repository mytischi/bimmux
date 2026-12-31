// ---------------------------------------------------------------------------
// Unit Tests (Council Regressions: Moriyama, SketchUp Z-Slice, Shafts, Cycles, Security)
// ---------------------------------------------------------------------------


use super::*;
use crate::config::{
    default_international_classify_rules, DashboardConfig, ElementMatcher, MetricSpec, StringOrList,
};
use serde_json::json;
use std::fs;

fn rect_boundary(x0: f64, y0: f64, x1: f64, y1: f64, z: f64) -> Value {
    json!([
        {"type":"line","start":[x0,y0,z],"end":[x1,y0,z]},
        {"type":"line","start":[x1,y0,z],"end":[x1,y1,z]},
        {"type":"line","start":[x1,y1,z],"end":[x0,y1,z]},
        {"type":"line","start":[x0,y1,z],"end":[x0,y0,z]}
    ])
}

fn closed_box_mesh(x0: f64, y0: f64, z0: f64, x1: f64, y1: f64, z1: f64) -> Value {
    json!({
        "vertices": [
            [x0,y0,z0],[x1,y0,z0],[x1,y1,z0],[x0,y1,z0],
            [x0,y0,z1],[x1,y0,z1],[x1,y1,z1],[x0,y1,z1]
        ],
        "faces": [
            [0,3,2,1],[4,5,6,7],
            [0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]
        ]
    })
}

#[test]
fn metrics_excludes_site_asphalt_dedups_finish_floor_subtracts_shafts_and_returns_unavailable_nia() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "source": { "id": "moriyama-like" },
        "elements": [
            {"sync_key":"lvl/1","kind":"level","name":"1F","elevation":0.0},
            {"sync_key":"lvl/2","kind":"level","name":"2F","elevation":3000.0},
            // Asphalt paving must be excluded from GFA
            {"sync_key":"site/asphalt","kind":"floor","level":"1F","type_name":"Asphalt Paving 100mm","boundary":rect_boundary(0.0,0.0,10000.0,8000.0,0.0)},
            // Structural slab 1F (100 m2) + non-structural finish floor on same storey (must NOT double-count!)
            {"sync_key":"flr/1f_struct","kind":"floor","level":"1F","structural":true,"type_name":"Composite Deck 160mm","boundary":rect_boundary(0.0,0.0,10000.0,10000.0,0.0)},
            {"sync_key":"flr/1f_finish","kind":"floor","level":"1F","structural":false,"type_name":"Oak Floor 80mm","boundary":rect_boundary(0.0,0.0,10000.0,10000.0,0.0)},
            // 2F slab declared on "1F" with offset +3000 mm -> storey MUST derive as 2F from Z!
            {"sync_key":"flr/2f","kind":"floor","level":"1F","offset":3000.0,"structural":true,"type_name":"Composite Deck 160mm","boundary":rect_boundary(0.0,0.0,10000.0,10000.0,3000.0)},
            // Vertical elevator shaft 2x3m = 6 m2 cutting BOTH 1F and 2F
            {"sync_key":"open/shaft1","kind":"opening","base_level":"1F","top_level":"2F","boundary":rect_boundary(2000.0,2000.0,4000.0,5000.0,0.0)}
        ]
    });

    let report = compute_metrics_report(
        &ir,
        "iso-9836",
        &default_international_classify_rules(),
        &DashboardConfig::default(),
        3000.0,
        &HashSet::new(),
        None,
        false,
        false,
        None,
    )
    .unwrap();

    let by_id: HashMap<&str, &MetricResult> =
        report.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

    // GFA = (100 - 6) + (100 - 6) = 188 m2 (NOT 380 m2 with asphalt + finish floor!)
    let gfa = by_id["gfa"];
    assert!((gfa.value.unwrap() - 188.0).abs() < 0.2, "gfa={:?}", gfa.value);
    assert_eq!(gfa.breakdown.len(), 2, "must split into 1F and 2F by Z");
    assert!(gfa.breakdown.iter().any(|b| b.key == "2F"));

    // NIA must be unavailable (null), never 0 m2
    let nia = by_id["nia"];
    assert_eq!(nia.value, None);
    assert_eq!(nia.status, "unavailable");
}

#[test]
fn metrics_slices_sketchup_direct_shape_massing_by_storey_instead_of_surface_area() {
    // 10m x 8m x 9m watertight SketchUp massing on Level 1 (surface area = 484 m2, 3 storeys = 240 m2!)
    let ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "source": { "id": "sketchup:concept.skp" },
        "elements": [
            {"sync_key":"lvl/1","kind":"level","name":"Level 1","elevation":0.0},
            {
                "sync_key":"skp/mass_1",
                "kind":"direct_shape",
                "category":"OST_GenericModel",
                "level":"Level 1",
                "layer":"Massing",
                "mesh": closed_box_mesh(0.0, 0.0, 0.0, 10000.0, 8000.0, 9000.0)
            }
        ]
    });

    let report = compute_metrics_report(
        &ir,
        "iso-9836",
        &default_international_classify_rules(),
        &DashboardConfig::default(),
        3000.0,
        &HashSet::new(),
        None,
        false,
        false,
        None,
    )
    .unwrap();

    let by_id: HashMap<&str, &MetricResult> =
        report.metrics.iter().map(|m| (m.id.as_str(), m)).collect();
    let gfa = by_id["gfa"];
    assert_eq!(gfa.basis, "approximate");
    assert_eq!(gfa.tier, "B");
    assert!((gfa.value.unwrap() - 240.0).abs() < 0.5, "gfa={:?}", gfa.value);
    assert_eq!(gfa.breakdown.len(), 3);
}

#[test]
fn metrics_computes_wwr_prev_deltas_rejects_cycles_and_blocks_shell_exec() {
    let ir_v1 = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            {"sync_key":"lvl/1","kind":"level","name":"L1","elevation":0.0},
            {"sync_key":"lvl/2","kind":"level","name":"L2","elevation":3000.0},
            {"sync_key":"w/1","kind":"wall","level":"L1","top_level":"L2","height":8000.0,"type_name":"Exterior 300","curve":{"type":"line","start":[0,0,0],"end":[10000,0,0]}},
            {"sync_key":"win/1","kind":"window","level":"L1","host_sync_key":"w/1","width_mm":3000.0,"height_mm":2000.0}
        ]
    });
    let ir_v2 = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            {"sync_key":"lvl/1","kind":"level","name":"L1","elevation":0.0},
            {"sync_key":"lvl/2","kind":"level","name":"L2","elevation":3000.0},
            {"sync_key":"w/1","kind":"wall","level":"L1","top_level":"L2","height":8000.0,"type_name":"Exterior 300","curve":{"type":"line","start":[0,0,0],"end":[10000,0,0]}},
            {"sync_key":"win/1","kind":"window","level":"L1","host_sync_key":"w/1","width_mm":6000.0,"height_mm":2000.0}
        ]
    });

    let rules = default_international_classify_rules();
    let dash = DashboardConfig::default();
    let r1 = compute_metrics_report(&ir_v1, "iso-9836", &rules, &dash, 3000.0, &HashSet::new(), None, false, false, None).unwrap();
    let r2 = compute_metrics_report(&ir_v2, "iso-9836", &rules, &dash, 3000.0, &HashSet::new(), Some(&r1), false, false, None).unwrap();

    let by_id: HashMap<&str, &MetricResult> = r2.metrics.iter().map(|m| (m.id.as_str(), m)).collect();
    // Wall uses top_level (3m * 10m = 30 m2), NOT stale height (8m * 10m = 80 m2)!
    assert!((by_id["facade_area"].value.unwrap() - 30.0).abs() < 0.05);
    // Glazing = 6 * 2 = 12 m2 -> WWR = 40% (delta +20% from v1's 20%)
    assert!((by_id["wwr"].value.unwrap() - 40.0).abs() < 0.05);
    assert!((by_id["wwr"].delta.as_ref().unwrap().abs - 20.0).abs() < 0.05);

    // Formula cycle must error cleanly
    let mut cyc_dash = DashboardConfig::default();
    cyc_dash.metrics.insert("a".into(), MetricSpec { formula: Some("b + 1".into()), ..Default::default() });
    cyc_dash.metrics.insert("b".into(), MetricSpec { formula: Some("a + 1".into()), ..Default::default() });
    assert!(compute_metrics_report(&ir_v1, "iso-9836", &rules, &cyc_dash, 3000.0, &HashSet::new(), None, false, false, None).is_err());

    // External command safety denylist
    assert!(validate_external_argv(&["powershell".into(), "-Command".into(), "dir".into()]).is_err());
    assert!(validate_external_argv(&["python".into(), "-c".into(), "print(1)".into()]).is_err());
    assert!(validate_external_argv(&["python".into(), "metrics/custom.py".into(), "-".into()]).is_ok());
}

#[test]
fn custom_tep_parking_areascheme_and_apartments_distinct_coeff() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            {"sync_key":"lvl/p1","kind":"level","name":"B1 Parking","elevation":-3300.0},
            {"sync_key":"lvl/1","kind":"level","name":"1F","elevation":0.0},
            {"sync_key":"lvl/2","kind":"level","name":"2F","elevation":3300.0},
            // Parking slots
            {"sync_key":"pk/1","kind":"family_instance","category":"OST_Parking","level":"B1 Parking","type_name":"Parking 5.3x2.5"},
            {"sync_key":"pk/2","kind":"family_instance","category":"OST_Parking","level":"B1 Parking","type_name":"Parking 5.3x2.5"},
            {"sync_key":"pk/3","kind":"family_instance","category":"OST_Parking","level":"B1 Parking","type_name":"Parking EV"},
            // Revit Areas in TWO separate AreaSchemes (must NOT be double-counted)
            {"sync_key":"ar/spp1","kind":"area","name":"СПП 1 эт","level":"1F","area_scheme":"СПП / ГНС","area_m2":600.0},
            {"sync_key":"ar/spp2","kind":"area","name":"СПП 2 эт","level":"2F","area_scheme":"СПП / ГНС","area_m2":600.0},
            {"sync_key":"ar/gross1","kind":"area","name":"Общая 1 эт","level":"1F","area_scheme":"Общая площадь","area_m2":720.0},
            // Rooms for apartment mix (2x 1K + 1x 2K = 3 unique apartments across 5 rooms, with balcony 0.3 & loggia 0.5)
            {"sync_key":"rm/101a","kind":"room","name":"Жилая","level":"2F","area_m2":28.0,"parameters":{"Apt_No":"101","Apt_Type":"1К","Area_Coeff":1.0}},
            {"sync_key":"rm/101b","kind":"room","name":"Балкон","level":"2F","area_m2":4.0,"parameters":{"Apt_No":"101","Apt_Type":"1К","Area_Coeff":0.3}},
            {"sync_key":"rm/102a","kind":"room","name":"Жилая","level":"2F","area_m2":32.0,"parameters":{"Apt_No":"102","Apt_Type":"1К","Area_Coeff":1.0}},
            {"sync_key":"rm/103a","kind":"room","name":"Гостиная","level":"2F","area_m2":54.0,"parameters":{"Apt_No":"103","Apt_Type":"2К","Area_Coeff":1.0}},
            {"sync_key":"rm/103b","kind":"room","name":"Лоджия","level":"2F","area_m2":6.0,"parameters":{"Apt_No":"103","Apt_Type":"2К","Area_Coeff":0.5}}
        ]
    });

    let mut dash = DashboardConfig::default();
    dash.metrics.insert(
        "parking_slots".into(),
        MetricSpec {
            label: Some("Parking slots".into()),
            agg: Some("count".into()),
            of: Some(StringOrList::One("count".into())),
            filter: Some(ElementMatcher {
                category: Some(StringOrList::One("OST_Parking".into())),
                ..Default::default()
            }),
            by: Some("storey".into()),
            unit: Some("count".into()),
            ..Default::default()
        },
    );
    dash.metrics.insert(
        "spp_gns".into(),
        MetricSpec {
            label: Some("СПП в ГНС".into()),
            agg: Some("sum".into()),
            of: Some(StringOrList::One("area_plan".into())),
            filter: Some(ElementMatcher {
                kind: Some(StringOrList::One("area".into())),
                params: BTreeMap::from([(
                    "AreaScheme".into(),
                    StringOrList::One("СПП / ГНС".into()),
                )]),
                ..Default::default()
            }),
            by: Some("storey".into()),
            unit: Some("m2".into()),
            ..Default::default()
        },
    );
    dash.metrics.insert(
        "apartments_count".into(),
        MetricSpec {
            label: Some("Квартирография (шт)".into()),
            agg: Some("distinct".into()),
            of: Some(StringOrList::One("param:Apt_No".into())),
            filter: Some(ElementMatcher {
                kind: Some(StringOrList::One("room".into())),
                ..Default::default()
            }),
            by: Some("param:Apt_Type".into()),
            unit: Some("count".into()),
            ..Default::default()
        },
    );
    dash.metrics.insert(
        "sellable_area".into(),
        MetricSpec {
            label: Some("Продаваемая площадь (с коэф.)".into()),
            agg: Some("sum".into()),
            of: Some(StringOrList::One("area_plan".into())),
            coeff_param: Some("Area_Coeff".into()),
            filter: Some(ElementMatcher {
                kind: Some(StringOrList::One("room".into())),
                ..Default::default()
            }),
            by: Some("param:Apt_Type".into()),
            unit: Some("m2".into()),
            ..Default::default()
        },
    );

    let report = compute_metrics_report(
        &ir,
        "iso-9836",
        &default_international_classify_rules(),
        &dash,
        3000.0,
        &HashSet::new(),
        None,
        false,
        false,
        None,
    )
    .unwrap();
    let by_id: HashMap<&str, &MetricResult> =
        report.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

    assert_eq!(by_id["parking_slots"].value, Some(3.0));
    assert!((by_id["spp_gns"].value.unwrap() - 1200.0).abs() < 0.01);
    assert_eq!(by_id["apartments_count"].value, Some(3.0));
    let apt_bd: HashMap<&str, f64> = by_id["apartments_count"]
        .breakdown
        .iter()
        .map(|b| (b.key.as_str(), b.value))
        .collect();
    assert_eq!(apt_bd.get("1К"), Some(&2.0));
    assert_eq!(apt_bd.get("2К"), Some(&1.0));

    // 1K: 28 + 4*0.3 + 32 = 61.2; 2K: 54 + 6*0.5 = 57.0 -> total = 118.2 m2
    assert!((by_id["sellable_area"].value.unwrap() - 118.2).abs() < 0.01);
    let area_bd: HashMap<&str, f64> = by_id["sellable_area"]
        .breakdown
        .iter()
        .map(|b| (b.key.as_str(), b.value))
        .collect();
    assert!((area_bd["1К"] - 61.2).abs() < 0.01);
    assert!((area_bd["2К"] - 57.0).abs() < 0.01);
}

#[test]
fn ifc4_80m2_slab_plus_walls_reports_exact_80m2_gfa_and_excludes_walls() {
    let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('slab_and_walls.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'TestProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#25=IFCDIRECTION((0.,0.,1.));
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,10000.,8000.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((5000.,4000.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#25,200.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCSLAB('0000000000000000000040',$,'Slab-80m2',$,'Floor 200',#21,#36,'S-1',.FLOOR.);
#50=IFCRECTANGLEPROFILEDEF(.AREA.,$,#51,10000.,200.);
#51=IFCAXIS2PLACEMENT2D(#52,$);
#52=IFCCARTESIANPOINT((5000.,0.));
#54=IFCEXTRUDEDAREASOLID(#50,#11,#25,3000.);
#55=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#54));
#56=IFCPRODUCTDEFINITIONSHAPE($,$,(#55));
#60=IFCWALL('0000000000000000000060',$,'SouthWall',$,'Ext Wall 200',#21,#56,'W-1',.STANDARD.);
#70=IFCRECTANGLEPROFILEDEF(.AREA.,$,#71,10000.,200.);
#71=IFCAXIS2PLACEMENT2D(#72,$);
#72=IFCCARTESIANPOINT((5000.,8000.));
#74=IFCEXTRUDEDAREASOLID(#70,#11,#25,3000.);
#75=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#74));
#76=IFCPRODUCTDEFINITIONSHAPE($,$,(#75));
#80=IFCWALL('0000000000000000000080',$,'NorthWall',$,'Ext Wall 200',#21,#76,'W-2',.STANDARD.);
#90=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000090',$,$,$,(#40,#60,#80),#20);
ENDSEC;
END-ISO-10303-21;
"#;
    let tmp = std::env::temp_dir().join("bimmux_metrics_ifc4_80m2.ifc");
    fs::write(&tmp, ifc_step).unwrap();
    let res = bimmux_import::build_ir_from_file(&bimmux_import::ImportFileOptions::for_cockpit(
        tmp.clone(),
        std::env::temp_dir().join("bimmux_metrics_ifc4_blobs"),
    ))
    .unwrap();
    let _ = fs::remove_file(&tmp);

    let facts = build_source_facts_with_prebuilt(
        &res.ir_doc,
        &default_international_classify_rules(),
        3000.0,
        None,
        None,
        None,
        res.prebuilt_meshes.as_ref(),
    );
    let report = compute_metrics_report_from_facts(
        &[&facts],
        "iso-9836",
        &DashboardConfig::default(),
        3000.0,
        &HashSet::new(),
        None,
        false,
        false,
        None,
        "test-ifc4-80m2".to_string(),
        None,
    )
    .unwrap();
    let by_id: HashMap<&str, &MetricResult> =
        report.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

    let gfa = by_id["gfa"];
    assert!(
        (gfa.value.unwrap_or(-1.0) - 80.0).abs() < 0.2,
        "Expected GFA == 80.0 m2 (walls excluded), got {:?}",
        gfa.value
    );
    assert_eq!(gfa.coverage.measured, 1, "Only the 1 slab should be measured in GFA");
    assert!(
        by_id["facade_area"].value.unwrap_or(0.0) > 55.0,
        "Walls should report facade elevation area (~60 m2), got {:?}",
        by_id["facade_area"].value
    );
}

#[test]
fn ifc4_walls_only_without_slabs_reports_unavailable_gfa_never_wall_footprint() {
    let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('walls_only.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'WallsOnly',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#25=IFCDIRECTION((0.,0.,1.));
#50=IFCRECTANGLEPROFILEDEF(.AREA.,$,#51,10000.,200.);
#51=IFCAXIS2PLACEMENT2D(#52,$);
#52=IFCCARTESIANPOINT((5000.,0.));
#54=IFCEXTRUDEDAREASOLID(#50,#11,#25,3000.);
#55=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#54));
#56=IFCPRODUCTDEFINITIONSHAPE($,$,(#55));
#60=IFCWALL('0000000000000000000060',$,'WallA',$,'Ext Wall 200',#21,#56,'W-1',.STANDARD.);
#70=IFCRECTANGLEPROFILEDEF(.AREA.,$,#71,10000.,200.);
#71=IFCAXIS2PLACEMENT2D(#72,$);
#72=IFCCARTESIANPOINT((5000.,8000.));
#74=IFCEXTRUDEDAREASOLID(#70,#11,#25,3000.);
#75=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#74));
#76=IFCPRODUCTDEFINITIONSHAPE($,$,(#75));
#80=IFCWALL('0000000000000000000080',$,'WallB',$,'Ext Wall 200',#21,#76,'W-2',.STANDARD.);
#90=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000090',$,$,$,(#60,#80),#20);
ENDSEC;
END-ISO-10303-21;
"#;
    let tmp = std::env::temp_dir().join("bimmux_metrics_ifc4_walls_only.ifc");
    fs::write(&tmp, ifc_step).unwrap();
    let res = bimmux_import::build_ir_from_file(&bimmux_import::ImportFileOptions::for_cockpit(
        tmp.clone(),
        std::env::temp_dir().join("bimmux_metrics_ifc4_blobs"),
    ))
    .unwrap();
    let _ = fs::remove_file(&tmp);

    let facts = build_source_facts_with_prebuilt(
        &res.ir_doc,
        &default_international_classify_rules(),
        3000.0,
        None,
        None,
        None,
        res.prebuilt_meshes.as_ref(),
    );
    let report = compute_metrics_report_from_facts(
        &[&facts],
        "iso-9836",
        &DashboardConfig::default(),
        3000.0,
        &HashSet::new(),
        None,
        false,
        false,
        None,
        "test-ifc4-80m2".to_string(),
        None,
    )
    .unwrap();
    let by_id: HashMap<&str, &MetricResult> =
        report.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

    let gfa = by_id["gfa"];
    assert_eq!(gfa.value, None, "Walls-only IFC must NOT report GFA (got {:?})", gfa.value);
    assert_eq!(gfa.status, "unavailable");
}

#[test]
fn scoped_metrics_prevent_ar_kr_slab_gfa_doubling_and_support_by_source() {
    let ir = json!({
        "schema_version": "0.2",
        "units": "mm",
        "source": { "id": "federated" },
        "elements": [
            {"sync_key":"ar::lvl/1","source_id":"ar","kind":"level","name":"Level 1","elevation":0.0},
            {"sync_key":"kr::lvl/1","source_id":"kr","kind":"level","name":"Level 1","elevation":0.0},
            {"sync_key":"ar::flr/1","source_id":"ar","kind":"floor","level":"Level 1","structural":true,"boundary":rect_boundary(0.0,0.0,10000.0,10000.0,0.0)},
            {"sync_key":"kr::flr/1","source_id":"kr","kind":"floor","level":"Level 1","structural":true,"boundary":rect_boundary(0.0,0.0,10000.0,10000.0,0.0)}
        ]
    });

    let rules = default_international_classify_rules();
    let mut dash = DashboardConfig::default();
    dash.metrics.insert(
        "gfa_by_source".into(),
        MetricSpec {
            label: Some("GFA by Source".into()),
            agg: Some("sum".into()),
            of: Some(StringOrList::One("area_plan".into())),
            filter: Some(ElementMatcher {
                class: Some(StringOrList::One("gfa_slab".into())),
                ..Default::default()
            }),
            by: Some("source".into()),
            unit: Some("m2".into()),
            ..Default::default()
        },
    );
    dash.metrics.insert(
        "ar_only_gfa".into(),
        MetricSpec {
            label: Some("AR GFA".into()),
            agg: Some("sum".into()),
            of: Some(StringOrList::One("area_plan".into())),
            filter: Some(ElementMatcher {
                source: Some(StringOrList::One("ar".into())),
                class: Some(StringOrList::One("gfa_slab".into())),
                ..Default::default()
            }),
            unit: Some("m2".into()),
            ..Default::default()
        },
    );

    // Unscoped ("All models"): sees both slabs (200 m2) and splits 100/100 by source, while ElementMatcher.source="ar" gets 100 m2
    let all_rep = compute_metrics_report_scoped(
        &ir,
        "iso-9836",
        &rules,
        &dash,
        3000.0,
        &HashSet::new(),
        None,
        false,
        false,
        None,
        None,
    )
    .unwrap();
    let all_by_id: HashMap<&str, &MetricResult> =
        all_rep.metrics.iter().map(|m| (m.id.as_str(), m)).collect();
    assert!((all_by_id["gfa"].value.unwrap() - 200.0).abs() < 0.05);
    assert!((all_by_id["ar_only_gfa"].value.unwrap() - 100.0).abs() < 0.05);
    let bd: HashMap<&str, f64> = all_by_id["gfa_by_source"]
        .breakdown
        .iter()
        .map(|b| (b.key.as_str(), b.value))
        .collect();
    assert!((bd["ar"] - 100.0).abs() < 0.05);
    assert!((bd["kr"] - 100.0).abs() < 0.05);

    // Single-source scope ("ar"): built-in GFA gives exact 100 m2 without KR slab doubling!
    let ar_rep = compute_metrics_report_scoped(
        &ir,
        "iso-9836",
        &rules,
        &DashboardConfig::default(),
        3000.0,
        &HashSet::new(),
        None,
        false,
        false,
        None,
        Some("ar"),
    )
    .unwrap();
    let ar_by_id: HashMap<&str, &MetricResult> =
        ar_rep.metrics.iter().map(|m| (m.id.as_str(), m)).collect();
    assert!((ar_by_id["gfa"].value.unwrap() - 100.0).abs() < 0.05);
}

#[test]
fn not_exclusion_matcher_and_ifc_zone_qto_gross_area_tep_metrics() {
    let ir = json!({
        "schema_version": "0.2",
        "units": "mm",
        "source": { "id": "ar_tep" },
        "elements": [
            {"sync_key":"lvl/b1","kind":"level","name":"Подвал -1","elevation":-3000.0},
            {"sync_key":"lvl/1","kind":"level","name":"Этаж 1","elevation":0.0},
            {
                "sync_key":"sp/apt1",
                "kind":"room",
                "name":"Квартира 1",
                "level":"Этаж 1",
                "area_m2": 50.0,
                "parameters": {
                    "IfcZone": "СПП в ГНС, Общая площадь",
                    "ADSK_Коэффициент площади": 1.0
                },
                "extensions": {
                    "ifc": {
                        "quantities": {
                            "Qto_SpaceBaseQuantities.NetFloorArea": 50.0,
                            "Qto_SpaceBaseQuantities.GrossFloorArea": 58.0
                        }
                    }
                }
            },
            {
                "sync_key":"sp/loggia1",
                "kind":"room",
                "name":"Лоджия 1",
                "level":"Этаж 1",
                "area_m2": 6.0,
                "parameters": {
                    "IfcZone": "Общая площадь",
                    "ADSK_Коэффициент площади": 0.5
                },
                "extensions": {
                    "ifc": {
                        "quantities": {
                            "Qto_SpaceBaseQuantities.NetFloorArea": 6.0,
                            "Qto_SpaceBaseQuantities.GrossFloorArea": 6.5
                        }
                    }
                }
            },
            {
                "sync_key":"sp/shaft1",
                "kind":"room",
                "name":"Шахта вентиляции",
                "level":"Этаж 1",
                "area_m2": 4.0,
                "parameters": { "IfcZone": "Общая площадь" }
            },
            {
                "sync_key":"sp/tech_b1",
                "kind":"room",
                "name":"Техпомещение",
                "level":"Подвал -1",
                "area_m2": 30.0,
                "parameters": { "IfcZone": "Общая площадь" }
            }
        ]
    });

    let dash_yaml = r#"
schema: bimmux.dashboard/1
preset: iso-9836
metrics:
  spp_gns:
    label: "СПП в ГНС"
    agg: sum
    of: param:GrossFloorArea
    where:
      kind: room
      params:
        IfcZone: "*СПП*"
    by: storey
    unit: m2
  total_area:
    label: "Общая площадь"
    agg: sum
    of: area_plan
    where:
      kind: room
      not:
        - level: "*Подвал*"
        - name: ["*Шахта*", "*Тех*"]
    coeff_param: "ADSK_Коэффициент площади"
    by: storey
    unit: m2
  single_not_check:
    label: "Без шахт"
    agg: sum
    of: area_plan
    where:
      kind: room
      exclude:
        name: "*Шахта*"
    unit: m2
  empty_not_guard:
    label: "Пустой not"
    agg: count
    of: count
    where:
      kind: room
      not: {}
    unit: count
"#;
    let dash: DashboardConfig = serde_yaml_ng::from_str(dash_yaml).unwrap();
    let rules = default_international_classify_rules();
    let rep = compute_metrics_report_scoped(
        &ir,
        "iso-9836",
        &rules,
        &dash,
        3000.0,
        &HashSet::new(),
        None,
        false,
        false,
        None,
        None,
    )
    .unwrap();
    let by_id: HashMap<&str, &MetricResult> =
        rep.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

    // СПП в ГНС uses GrossFloorArea (58.0) filtered by IfcZone "*СПП*"
    assert!((by_id["spp_gns"].value.unwrap() - 58.0).abs() < 1e-3);
    // Общая площадь = 50*1.0 + 6*0.5 = 53.0 (excludes Подвал -1 AND Шахта!)
    assert!((by_id["total_area"].value.unwrap() - 53.0).abs() < 1e-3);
    // Single `exclude:` alias removes only Шахта (50 + 6 + 30 = 86.0)
    assert!((by_id["single_not_check"].value.unwrap() - 86.0).abs() < 1e-3);
    // Empty `not: {}` must NOT exclude anything (all 4 rooms remain)
    assert!((by_id["empty_not_guard"].value.unwrap() - 4.0).abs() < 1e-3);
}

#[test]
fn arc150_pset_short_aliases_and_overlapping_ifc_space_zone_dedup() {
    let rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
        serde_json::json!([
            {"type": "line", "start": [x0, y0, 0.0], "end": [x1, y0, 0.0]},
            {"type": "line", "start": [x1, y0, 0.0], "end": [x1, y1, 0.0]},
            {"type": "line", "start": [x1, y1, 0.0], "end": [x0, y1, 0.0]},
            {"type": "line", "start": [x0, y1, 0.0], "end": [x0, y0, 0.0]}
        ])
    };
    let ir = serde_json::json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            // Two atomic rooms inside a 10m x 10m floor plate
            {
                "sync_key": "ifc:IfcSpace/r1",
                "kind": "room",
                "name": "Office",
                "level": "Level 1",
                "area_m2": 60.0,
                "location": [3000.0, 5000.0, 0.0],
                "boundary": rect(0.0, 0.0, 6000.0, 10000.0),
                "extensions": { "ifc": { "class": "IfcSpace", "psets": { "CustomSet.DeclaredArea": 60.2, "CustomSet.IsBasement": false } } }
            },
            {
                "sync_key": "ifc:IfcSpace/r2",
                "kind": "room",
                "name": "Lobby",
                "level": "Level 1",
                "area_m2": 30.0,
                "location": [8000.0, 5000.0, 0.0],
                "boundary": rect(6000.0, 0.0, 10000.0, 7500.0),
                "extensions": { "ifc": { "class": "IfcSpace", "psets": { "CustomSet.DeclaredArea": 30.1, "CustomSet.IsBasement": false } } }
            },
            // Aggregate Gross Area envelope exported as IfcSpace spanning across both rooms
            {
                "sync_key": "ifc:IfcSpace/zone_gross",
                "kind": "room",
                "name": "Gross Area Zone",
                "level": "Level 1",
                "area_m2": 110.0,
                "location": [5000.0, 5000.0, 0.0],
                "boundary": rect(-500.0, -500.0, 10500.0, 10500.0),
                "extensions": { "ifc": { "class": "IfcSpace", "psets": { "CustomSet.DeclaredArea": 110.5, "CustomSet.IsBasement": false } } }
            }
        ]
    });

    let dash_yaml = r#"
schema: bimmux.dashboard/1
preset: iso-9836
metrics:
  gross_zone_declared:
    label: "Gross Zone (short alias)"
    agg: sum
    of: param:DeclaredArea
    where:
      kind: [room, area]
      name: "*Gross Area*"
      params:
        IsBasement: "false"
    unit: m2
"#;
    let dash: DashboardConfig = serde_yaml_ng::from_str(dash_yaml).unwrap();
    let rules = default_international_classify_rules();
    let rep = compute_metrics_report_scoped(
        &ir,
        "iso-9836",
        &rules,
        &dash,
        3000.0,
        &HashSet::new(),
        None,
        false,
        false,
        None,
        None,
    )
    .unwrap();
    let by_id: HashMap<&str, &MetricResult> =
        rep.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

    // Built-in `nia` must exclude the overlapping aggregate Gross Area Zone (60 + 30 = 90.0, NOT 200.0!)
    assert!(
        (by_id["nia"].value.unwrap() - 90.0).abs() < 1e-3,
        "nia should be 90.0 without aggregate zone double-count, got {:?}",
        by_id["nia"].value
    );
    // Custom metric using short Pset aliases (`param:DeclaredArea` and `params.IsBasement`) must still read the zone!
    assert!(
        (by_id["gross_zone_declared"].value.unwrap() - 110.5).abs() < 1e-3,
        "gross_zone_declared={:?}",
        by_id["gross_zone_declared"].value
    );
}

#[test]
fn arc151_presets_none_extends_hide_order_and_unknown_errors() {
    let dir = std::env::temp_dir().join(format!(
        "bimmux_arc151_presets_{}",
        bimmux_ir::errors::now_ms()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let base_path = dir.join("base.dashboard.yaml");
    std::fs::write(
        &base_path,
        r#"
schema: bimmux.dashboard/1
title: Base Layer
preset: none
metrics:
  rooms_all:
    label: All Rooms
    agg: sum
    of: area_plan
    where: { kind: room }
    unit: m2
  helper_divisor:
    label: Helper
    agg: count
    of: count
    where: { kind: room }
    unit: count
"#,
    )
    .unwrap();

    let ws_path = dir.join("dashboard.yaml");
    let ws_yaml = r#"
schema: bimmux.dashboard/1
preset: none
extends: ["./base.dashboard.yaml"]
hide: [helper_divisor]
order: [avg_room, rooms_all]
metrics:
  avg_room:
    label: Average Room
    formula: "rooms_all / helper_divisor"
    unit: m2
  bad_formula:
    label: Broken Ref
    formula: "gfa / 2"
    unit: m2
"#;
    std::fs::write(&ws_path, ws_yaml).unwrap();
    let dash: DashboardConfig = serde_yaml_ng::from_str(ws_yaml).unwrap();

    let resolved =
        resolve_dashboard_layers(None, &dash, Some(&ws_path), None, None).unwrap();
    assert_eq!(resolved.preset_label, "none");
    assert!(resolved.hidden.contains("helper_divisor"));
    assert_eq!(resolved.order[0], "avg_room");
    assert_eq!(resolved.order[1], "rooms_all");

    let ir = serde_json::json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "rm/1", "kind": "room", "name": "A", "level": "L1", "area_m2": 20.0 },
            { "sync_key": "rm/2", "kind": "room", "name": "B", "level": "L1", "area_m2": 40.0 }
        ]
    });
    let facts = build_source_facts(&ir, &default_international_classify_rules(), 3000.0, None, None, None);
    let rep = compute_metrics_report_resolved(
        &[&facts],
        &resolved,
        &HashSet::new(),
        None,
        false,
        false,
        None,
        "sha".to_string(),
        None,
    )
    .unwrap();

    // `helper_divisor` is hidden from report output, yet `avg_room` formula still evaluated using it (60 / 2 = 30.0)!
    let ids: Vec<&str> = rep.metrics.iter().map(|m| m.id.as_str()).collect();
    assert!(!ids.contains(&"helper_divisor"), "hidden metric must be omitted");
    assert_eq!(ids[0], "avg_room");
    assert_eq!(ids[1], "rooms_all");
    let avg = rep.metrics.iter().find(|m| m.id == "avg_room").unwrap();
    assert!((avg.value.unwrap() - 30.0).abs() < 1e-3);
    assert_eq!(avg.origin.as_ref().unwrap().kind, "workspace");

    // Unknown formula identifier `gfa` under `preset: none` must report `unknown_identifier`
    let bad = rep.metrics.iter().find(|m| m.id == "bad_formula").unwrap();
    assert_eq!(bad.reason_code.as_deref(), Some("unknown_identifier"));

    // Unknown preset name must return an error instead of silently falling back to iso-9836
    let err = resolve_dashboard_layers(Some("nonexistent-preset"), &DashboardConfig::default(), None, None, None);
    assert!(err.is_err(), "unknown preset must fail loudly");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn arc154_fallback_of_chain_and_above_grade_filter() {
    let yaml = r#"
schema: bimmux.dashboard/1
preset: none
metrics:
  rooms_above:
    label: Above-grade rooms
    agg: sum
    of: [param:DeclaredArea, area_plan]
    by: storey
    unit: m2
    where:
      kind: room
      above_grade: true
  rooms_below:
    label: Below-grade rooms
    agg: sum
    of: [param:DeclaredArea, area_plan]
    by: storey
    unit: m2
    where:
      kind: room
      above_grade: false
"#;
    let dash: DashboardConfig = serde_yaml_ng::from_str(yaml).unwrap();
    let resolved = resolve_dashboard_layers(None, &dash, None, None, None).unwrap();

    // 1. Model with DeclaredArea parameter + explicit RUS_BasementFloor flags -> uses DeclaredArea
    let ir_with_param = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/b1", "kind": "level", "name": "Basement -1", "elevation": -3300.0 },
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": -200.0 },
            { "sync_key": "rm/1", "kind": "room", "name": "Lobby", "level": "Level 1", "area_m2": 99.0, "parameters": { "DeclaredArea": 100.5, "RUS_BasementFloor": "false" } },
            { "sync_key": "rm/b1", "kind": "room", "name": "Parking", "level": "Basement -1", "area_m2": 200.0, "parameters": { "DeclaredArea": 205.0, "RUS_BasementFloor": "true" } }
        ]
    });
    let facts1 = build_source_facts(&ir_with_param, &default_international_classify_rules(), 3000.0, None, None, None);
    let rep1 = compute_metrics_report_resolved(&[&facts1], &resolved, &HashSet::new(), None, false, true, None, "s1".into(), None).unwrap();
    let above1 = rep1.metrics.iter().find(|m| m.id == "rooms_above").unwrap();
    let below1 = rep1.metrics.iter().find(|m| m.id == "rooms_below").unwrap();
    assert!((above1.value.unwrap() - 100.5).abs() < 1e-3);
    assert_eq!(above1.resolved_of.as_deref(), Some("param:DeclaredArea"));
    assert_eq!(above1.source_label.as_deref(), Some("DeclaredArea"));
    assert!((below1.value.unwrap() - 205.0).abs() < 1e-3);

    // 2. Raw BIMCraft-like model without DeclaredArea or RUS_BasementFloor -> falls back to area_plan & elevation >= -1.0m
    let ir_geom_only = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/b1", "kind": "level", "name": "B01", "elevation": -3300.0 },
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": -200.0 },
            { "sync_key": "rm/1", "kind": "room", "name": "Lobby", "level": "L1", "area_m2": 99.0 },
            { "sync_key": "rm/b1", "kind": "room", "name": "Parking", "level": "B01", "area_m2": 200.0 }
        ]
    });
    let facts2 = build_source_facts(&ir_geom_only, &default_international_classify_rules(), 3000.0, None, None, None);
    let rep2 = compute_metrics_report_resolved(&[&facts2], &resolved, &HashSet::new(), None, false, true, None, "s2".into(), None).unwrap();
    let above2 = rep2.metrics.iter().find(|m| m.id == "rooms_above").unwrap();
    let below2 = rep2.metrics.iter().find(|m| m.id == "rooms_below").unwrap();
    assert!((above2.value.unwrap() - 99.0).abs() < 1e-3);
    assert_eq!(above2.resolved_of.as_deref(), Some("area_plan"));
    assert_eq!(above2.source_label.as_deref(), Some("geometry"));
    assert!((below2.value.unwrap() - 200.0).abs() < 1e-3);
}

#[test]
fn arc155_metrics_storey_envelope_direct_and_fallback_chain() {
    let yaml = r#"
schema: bimmux.dashboard/1
preset: none
metrics:
  gross_zone:
    label: Gross Envelope
    agg: sum
    of: [param:DeclaredArea, area_plan, storey_envelope_gross]
    by: storey
    unit: m2
    where:
      kind: [room, area]
      name: "*GrossZone*"
      above_grade: true
  net_zone:
    label: Net Envelope
    agg: sum
    of: [param:DeclaredArea, area_plan, storey_envelope_net]
    by: storey
    unit: m2
    where:
      kind: [room, area]
      name: "*NetZone*"
      above_grade: true
"#;
    let dash: DashboardConfig = serde_yaml_ng::from_str(yaml).unwrap();
    let resolved = resolve_dashboard_layers(None, &dash, None, None, None).unwrap();

    // Model with structural slab + 400mm exterior walls + shaft, but ZERO explicit area zones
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

    let facts = build_source_facts(&ir, &default_international_classify_rules(), 3000.0, None, None, None);
    let rep = compute_metrics_report_resolved(&[&facts], &resolved, &HashSet::new(), None, false, false, None, "s".into(), None).unwrap();
    let g = rep.metrics.iter().find(|m| m.id == "gross_zone").unwrap();
    let n = rep.metrics.iter().find(|m| m.id == "net_zone").unwrap();
    assert!((g.value.unwrap() - 87.36).abs() < 0.05, "got {:?}", g.value);
    assert_eq!(g.source_label.as_deref(), Some("storey_envelope_gross"));
    assert!(!g.element_keys.is_empty());
    assert!((n.value.unwrap() - 68.96).abs() < 0.05, "got {:?}", n.value);
    assert_eq!(n.source_label.as_deref(), Some("storey_envelope_net"));
}
