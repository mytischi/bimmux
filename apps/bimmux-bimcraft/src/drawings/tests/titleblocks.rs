//! Title block synthesis, parameter bindings, and sheet metadata/date extraction tests.

use super::*;

#[test]
fn s5_s10_synthesized_titleblock_and_north_arrow_emit_real_geometry_and_stub_warn() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:stub-families" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "revit/floor_plan/L1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                {
                    "sync_key": "revit/sheet/A101",
                    "kind": "sheet",
                    "number": "A-101",
                    "name": "Floor Plan & Elevations",
                    "size": "A3",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "titleblock": { "family_name": "A3 Metric Title Block", "type_name": "A3 Landscape" },
                    "parameters": {
                        "Drawn By": "Architect A",
                        "Checked By": "Reviewer B"
                    }
                },
                {
                    "sync_key": "revit/sheet/SMALL",
                    "kind": "sheet",
                    "number": "S-1",
                    "name": "Small Sheet",
                    "size": "Custom",
                    "width_mm": 120.0,
                    "height_mm": 100.0,
                    "titleblock": { "family_name": "Compact TB", "type_name": "Mini" }
                }
            ],
            "items": [
                {
                    "sync_key": "revit/sym/north-en",
                    "kind": "annotation_symbol",
                    "view_key": "revit/sheet/A101",
                    "family_name": "M_North Arrow 1",
                    "type_name": "Standard",
                    "at": [60.0, 250.0]
                },
                {
                    "sync_key": "revit/sym/north-ru",
                    "kind": "annotation_symbol",
                    "view_key": "revit/floor_plan/L1",
                    "family_name": "Стрелка Севера",
                    "type_name": "Default",
                    "at": [500.0, 500.0]
                },
                {
                    "sync_key": "revit/sym/generic",
                    "kind": "annotation_symbol",
                    "view_key": "revit/sheet/A101",
                    "family_name": "Custom Datum Marker",
                    "type_name": "Type 1",
                    "at": [100.0, 250.0]
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let fams = res.project["families"].as_object().unwrap();

    // 1. Starter Title Block has outer paper border, inner margin border, ISO box dividers,
    //    Drawn By / Checked By parameters, and labels for Sheet Number, Sheet Name, Scale, Drawn By, Checked By, Date.
    let tb = &fams["A3 Metric Title Block"];
    assert_eq!(tb["category"], "title_block");
    let tb_params = tb["parameters"].as_array().unwrap();
    assert!(tb_params.iter().any(|p| p["name"] == "Sheet Width"));
    assert!(tb_params.iter().any(|p| p["name"] == "Sheet Height"));
    assert!(tb_params.iter().any(|p| p["name"] == "Drawn By" && p["instance"] == true));
    assert!(tb_params.iter().any(|p| p["name"] == "Checked By" && p["instance"] == true));

    let tb_syms = tb["symbols"].as_array().unwrap();
    assert!(tb_syms.len() >= 18, "title block must include borders, dividers, captions, and dynamic labels");
    let label_params: HashSet<String> = tb_syms
        .iter()
        .filter_map(|s| s.get("text")?.get("parts")?.as_array())
        .flatten()
        .filter_map(|p| p.get("parameter").and_then(Value::as_str).map(str::to_string))
        .collect();
    for expected in ["Sheet Number", "Sheet Name", "Scale", "Drawn By", "Checked By", "Sheet Issue Date"] {
        assert!(
            label_params.contains(expected),
            "title block missing label for '{expected}'; found {label_params:?}"
        );
    }

    // Small sheet title block still synthesizes cleanly without error
    assert!(fams.contains_key("Compact TB"));

    // 2. North Arrow (EN & RU) has full circle arc (0..360), crosshairs, fill arrow, and "N" text
    for fam_name in ["M_North Arrow 1", "Стрелка Севера"] {
        let na = &fams[fam_name];
        assert_eq!(na["category"], "annotation");
        let syms = na["symbols"].as_array().unwrap();
        assert!(syms.iter().any(|s| s.get("arc").is_some()), "{fam_name} needs compass ring arc");
        assert!(syms.iter().any(|s| s.get("fill").is_some()), "{fam_name} needs filled directional pointer");
        assert!(
            syms.iter().any(|s| s.get("text").and_then(|t| t.get("value")).and_then(Value::as_str) == Some("N")),
            "{fam_name} needs 'N' label"
        );
    }

    // 3. Explicit BIMCRAFT_DRAWING_STUB_FAMILY warnings emitted for every synthesized family
    let stub_warns: Vec<&Value> = res
        .diagnostics
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_DRAWING_STUB_FAMILY" && d["level"] == "warn")
        .collect();
    assert_eq!(stub_warns.len(), 5, "2 title blocks + 3 annotation symbols must emit stub warnings");
    assert!(stub_warns.iter().any(|d| d["metrics"]["family_name"] == "M_North Arrow 1" && d["metrics"]["preset"] == "north_arrow"));
    assert!(stub_warns.iter().any(|d| d["metrics"]["family_name"] == "Custom Datum Marker" && d["metrics"]["preset"] == "generic_crosshair"));
}

#[test]
fn s5_titleblock_populates_project_info_drawn_checked_and_issue_date() {
    // S5 regression test:
    // 1. `project_info` populates `project.name` (instead of `source.id`) and writes the singleton
    //    `category: "project"` element with `number`, `client`, etc. so BIMCraft renders
    //    `Project Name` and `Project Number` in the starter ISO title block.
    // 2. Both English (`Drawn By`, `Checked By`, `Sheet Issue Date`) and localized Russian
    //    (`Чертил`, `Проверил`, `Дата утверждения листа`) sheet parameters populate
    //    BIMCraft's sheet-scoped project parameters, `sheet.params`, and `sheet.fields["DATE"]`.
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:verify_v3_enu" },
        "project_info": {
            "parameters": {
                "Project Name": "Office Pavilion",
                "Project Number": "PRJ-2026-07",
                "Client Name": "City Corp",
                "Project Status": "Schematic"
            }
        },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "views": [
                {
                    "sync_key": "revit/sheet/A101",
                    "kind": "sheet",
                    "number": "A101",
                    "name": "Ground Floor Plan",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "titleblock": { "family_name": "A3 Metric Title Block", "type_name": "A3" },
                    "parameters": {
                        "Drawn By": "Architect A",
                        "Checked By": "Reviewer B",
                        "Sheet Issue Date": "2026-06-15"
                    }
                },
                {
                    "sync_key": "revit/sheet/A102",
                    "kind": "sheet",
                    "number": "A102",
                    "name": "План этажа",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "titleblock": { "family_name": "A3 Metric Title Block", "type_name": "A3" },
                    "parameters": {
                        "Чертил": "Author C",
                        "Проверил": "Reviewer D",
                        "Дата утверждения листа": "2026-07-01"
                    }
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let proj = &res.project;

    // Project Name comes from project_info (NOT source.id "revit:verify_v3_enu")
    assert_eq!(proj["name"], "Office Pavilion");

    // Singleton ProjectInfo element (`category: "project"`) holds Project Number & Client Name
    let elems = proj["elements"].as_object().unwrap();
    let proj_infos: Vec<&Value> = elems
        .values()
        .filter(|e| e["category"] == "project")
        .collect();
    assert_eq!(proj_infos.len(), 1, "must emit exactly one project info element");
    assert_eq!(proj_infos[0]["number"], "PRJ-2026-07");
    assert_eq!(proj_infos[0]["client"], "City Corp");
    assert_eq!(proj_infos[0]["status"], "Schematic");

    // `Drawn By` and `Checked By` are registered as sheet-scoped project parameters
    let pdefs = proj["parameters"].as_object().unwrap();
    for pname in ["Drawn By", "Checked By"] {
        let cats = pdefs[pname]["categories"].as_array().unwrap();
        assert!(
            cats.iter().any(|c| c == "sheet"),
            "parameter '{pname}' must target 'sheet' category so BIMCraft title_block::values_on binds it"
        );
    }

    // Resolve parameter GUIDs from library
    let lib = proj["library"].as_object().unwrap();
    let param_guid = |want_name: &str| -> String {
        lib.values()
            .find(|e| e["kind"] == "parameter" && e["name"] == want_name)
            .and_then(|e| e["guid"].as_str())
            .unwrap_or_else(|| panic!("missing library parameter entry for '{want_name}'"))
            .to_string()
    };
    let drawn_guid = param_guid("Drawn By");
    let checked_guid = param_guid("Checked By");

    let sh_en = elems
        .values()
        .find(|e| e["category"] == "sheet" && e["number"] == "A101")
        .expect("sheet A101");
    assert_eq!(sh_en["params"][&drawn_guid], "Architect A");
    assert_eq!(sh_en["params"][&checked_guid], "Reviewer B");
    assert_eq!(sh_en["fields"]["DATE"], "2026-06-15");

    let sh_ru = elems
        .values()
        .find(|e| e["category"] == "sheet" && e["number"] == "A102")
        .expect("sheet A102");
    assert_eq!(sh_ru["params"][&drawn_guid], "Author C");
    assert_eq!(sh_ru["params"][&checked_guid], "Reviewer D");
    assert_eq!(sh_ru["fields"]["DATE"], "2026-07-01");
}

#[test]
fn s5_base_titleblock_param_binding_validates_scope_kind_and_roundtrips() {
    // PR #52 review Finding 3:
    // - `--base` titleblock-scoped parameters must validate `scope == "instance"` on the project
    //   parameter, `instance == true` on the titleblock family parameter, and `kind` compatibility,
    //   emitting `BIMCRAFT_DRAWING_SKIPPED` on mismatch.
    // - Updating a `titleblock`-only parameter removes any stale `sheet.params` value; updating a
    //   dual `["titleblock", "sheet"]` parameter keeps `sheet.params` in sync so round-trip
    //   `extract_sheet` reads back the updated values rather than stale ones.
    let base = json!({
        "format": 22,
        "name": "Office Base",
        "uid": 95203,
        "next_id": 100100,
        "units": "mm",
        "materials": {},
        "types": {
            "wall": {}, "floor": {}, "door": {}, "window": {},
            "column": {}, "roof": {}, "ceiling": {}, "railing": {}, "toposolid": {}
        },
        "parameters": {
            "Drawn By": { "kind": "text", "scope": "instance", "categories": ["titleblock"] },
            "Checked By": { "kind": "text", "scope": "instance", "categories": ["titleblock", "sheet"] },
            "TB Code": { "kind": "integer", "scope": "instance", "categories": ["titleblock"] },
            "Fixed Stamp": { "kind": "text", "scope": "instance", "categories": ["titleblock"] },
            "Type Scoped": { "kind": "text", "scope": "type", "categories": ["titleblock"] }
        },
        "families": {
            "Office TB": {
                "category": "title_block",
                "parameters": [
                    { "name": "Sheet Width", "kind": "length", "value": 420.0 },
                    { "name": "Sheet Height", "kind": "length", "value": 297.0 },
                    { "name": "Drawn By", "kind": "text", "instance": true, "value": "" },
                    { "name": "Checked By", "kind": "text", "instance": true, "value": "" },
                    { "name": "TB Code", "kind": "integer", "instance": true, "value": 0 },
                    { "name": "Fixed Stamp", "kind": "text", "instance": false, "value": "ISSUED" },
                    { "name": "Type Scoped", "kind": "text", "instance": true, "value": "" }
                ],
                "types": { "A3": { "Sheet Width": 420.0, "Sheet Height": 297.0 } },
                "symbols": []
            }
        },
        "library": {
            "1": { "kind": "family", "name": "Office TB", "guid": "fam-tb" },
            "2": { "kind": "family-type", "name": "Office TB: A3", "guid": "ft-tb-a3" },
            "3": { "kind": "parameter", "name": "Drawn By", "guid": "p-drawn" },
            "4": { "kind": "parameter", "name": "Checked By", "guid": "p-checked" },
            "5": { "kind": "family-parameter", "name": "Office TB: Drawn By", "guid": "fp-drawn" },
            "6": { "kind": "family-parameter", "name": "Office TB: Checked By", "guid": "fp-checked" }
        },
        "elements": {
            "10": { "guid": "11111111-1111-5111-8111-111111111110", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "20": {
                "guid": "11111111-1111-5111-8111-111111111120",
                "category": "sheet",
                "number": "A101",
                "name": "Ground Floor",
                "size": "A3",
                "params": {
                    "p-checked": "Stale Checked"
                }
            },
            "21": {
                "guid": "11111111-1111-5111-8111-111111111121",
                "category": "annotation",
                "view": "11111111-1111-5111-8111-111111111120",
                "family": "fam-tb",
                "type": "ft-tb-a3",
                "at": [0.0, 0.0],
                "params": {
                    "fp-drawn": "Stale Drawn",
                    "fp-checked": "Stale Checked"
                }
            }
        }
    });

    let mut base_sidecar = DrawingSidecar::default();
    base_sidecar.upsert(
        "revit/sheet/A101".to_string(),
        "sheet".to_string(),
        "11111111-1111-5111-8111-111111111120".to_string(),
        None,
        None,
    );

    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:tb-base-binding" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "views": [
                {
                    "sync_key": "revit/sheet/A101",
                    "kind": "sheet",
                    "number": "A101",
                    "name": "Ground Floor",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "titleblock": { "family_name": "Office TB", "type_name": "A3" },
                    "parameters": {
                        "Drawn By": "New Architect",
                        "Checked By": "New Reviewer",
                        "TB Code": "not-an-integer",
                        "Fixed Stamp": "Should Skip Type Param",
                        "Type Scoped": "Should Skip Project Scope"
                    }
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_options(
        &ir,
        Some(base),
        None,
        BimcWriteOptions {
            base_sidecar: Some(base_sidecar),
            prune_drawings: false,
        },
    )
    .unwrap();

    let elems = res.project["elements"].as_object().unwrap();
    let sheet_el = &elems["20"];
    let tb_el = &elems["21"];

    // 1. Valid titleblock instance params updated on tb_el; stale sheet.params cleaned/synced
    assert_eq!(tb_el["params"]["fp-drawn"], "New Architect");
    assert_eq!(tb_el["params"]["fp-checked"], "New Reviewer");
    assert!(
        sheet_el["params"].get("p-drawn").is_none(),
        "titleblock-only stale sheet param must be removed: {:?}",
        sheet_el["params"]
    );
    assert_eq!(
        sheet_el["params"]["p-checked"], "New Reviewer",
        "dual titleblock+sheet param must stay synced on sheet.params"
    );

    // 2. Invalid scope/kind params must NOT be written and must emit BIMCRAFT_DRAWING_SKIPPED
    assert_eq!(
        tb_el["params"].as_object().unwrap().len(),
        2,
        "invalid scope/kind params must not be written to tb_el.params: {:?}",
        tb_el["params"]
    );
    let skipped: Vec<&Value> = res
        .diagnostics
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_DRAWING_SKIPPED")
        .collect();
    for bad_param in ["TB Code", "Fixed Stamp", "Type Scoped"] {
        assert!(
            skipped.iter().any(|d| d["metrics"]["parameter"] == bad_param),
            "expected BIMCRAFT_DRAWING_SKIPPED for '{bad_param}'; got {skipped:#?}"
        );
    }

    // 3. Round-trip read back through convert_bimc_project_with_drawings must report updated values
    let read_ir = convert_bimc_project_with_drawings(
        &res.project,
        None,
        None,
        "origin",
        None,
        false,
        true,
        res.sidecar.as_ref(),
    )
    .unwrap();
    let views = read_ir["drawings"]["views"].as_array().unwrap();
    let rt_sheet = views
        .iter()
        .find(|v| v["kind"] == "sheet" && v["number"] == "A101")
        .expect("roundtrip sheet A101");
    assert_eq!(rt_sheet["parameters"]["Drawn By"], "New Architect");
    assert_eq!(rt_sheet["parameters"]["Checked By"], "New Reviewer");
}

#[test]
fn russian_sheet_drawn_by_priority_prefers_chertil_over_razrabotal_both_orders() {
    // Regression: Russian Revit sheets carry BOTH `"Чертил"` (SHEET_DRAWN_BY) AND
    // `"Разработал"` (SHEET_DESIGNED_BY, default "Проектировщик"). Because "Разработал"
    // sorts before "Чертил" in BTreeMap, "Чертил" must win via explicit priority regardless
    // of key insertion/sort order.
    let build_ir = |params_a: Value, params_b: Value, params_c: Value, params_d: Value| {
        json!({
            "schema_version": "0.4",
            "units": "mm",
            "source": { "id": "revit:ru_sheet_priority" },
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
            ],
            "drawings": {
                "views": [
                    {
                        "sync_key": "revit/sheet/A101",
                        "kind": "sheet",
                        "number": "A101",
                        "name": "Order Razrabotal First",
                        "width_mm": 420.0,
                        "height_mm": 297.0,
                        "parameters": params_a
                    },
                    {
                        "sync_key": "revit/sheet/A102",
                        "kind": "sheet",
                        "number": "A102",
                        "name": "Order Chertil First",
                        "width_mm": 420.0,
                        "height_mm": 297.0,
                        "parameters": params_b
                    },
                    {
                        "sync_key": "revit/sheet/A103",
                        "kind": "sheet",
                        "number": "A103",
                        "name": "English Overrides Russian",
                        "width_mm": 420.0,
                        "height_mm": 297.0,
                        "parameters": params_c
                    },
                    {
                        "sync_key": "revit/sheet/A104",
                        "kind": "sheet",
                        "number": "A104",
                        "name": "Fallback Only",
                        "width_mm": 420.0,
                        "height_mm": 297.0,
                        "parameters": params_d
                    }
                ],
                "items": []
            }
        })
    };

    // Order 1: "Разработал" inserted before "Чертил", "Утвердил" before "Проверил"
    let mut map_a = serde_json::Map::new();
    map_a.insert("Разработал".to_string(), json!("Проектировщик"));
    map_a.insert("Чертил".to_string(), json!("QA Engineer"));
    map_a.insert("Утвердил".to_string(), json!("Утверждающий"));
    map_a.insert("Проверил".to_string(), json!("QA Reviewer"));

    // Order 2: Reverse insertion ("Чертил" before "Разработал", "Проверил" before "Утвердил")
    let mut map_b = serde_json::Map::new();
    map_b.insert("Чертил".to_string(), json!("QA Engineer"));
    map_b.insert("Разработал".to_string(), json!("Проектировщик"));
    map_b.insert("Проверил".to_string(), json!("QA Reviewer"));
    map_b.insert("Утвердил".to_string(), json!("Утверждающий"));

    // Order 3: snake_case English beats Russian "Чертил" / "Проверил"
    let map_c = json!({
        "drawn_by": "Lead Author",
        "Чертил": "QA Engineer",
        "Разработал": "Проектировщик",
        "checked_by": "Lead Checker",
        "Проверил": "QA Reviewer",
        "Утвердил": "Утверждающий"
    });

    // Order 4: Designed By ("Разработал") and Approved By ("Утвердил") MUST NOT cross-role
    // fall back to Drawn By / Checked By when true aliases are absent (#57).
    let map_d = json!({
        "Разработал": "Designer B",
        "Утвердил": "Approver A"
    });

    let ir = build_ir(Value::Object(map_a), Value::Object(map_b), map_c, map_d);
    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let proj = &res.project;
    let elems = proj["elements"].as_object().unwrap();
    let lib = proj["library"].as_object().unwrap();

    let param_guid = |want_name: &str| -> String {
        lib.values()
            .find(|e| e["kind"] == "parameter" && e["name"] == want_name)
            .and_then(|e| e["guid"].as_str())
            .unwrap_or_else(|| panic!("missing library parameter entry for '{want_name}'"))
            .to_string()
    };
    let drawn_guid = param_guid("Drawn By");
    let checked_guid = param_guid("Checked By");

    let sheet_by_num = |num: &str| -> &Value {
        elems
            .values()
            .find(|e| e["category"] == "sheet" && e["number"] == num)
            .unwrap_or_else(|| panic!("missing sheet {num}"))
    };

    for num in ["A101", "A102"] {
        let sh = sheet_by_num(num);
        assert_eq!(
            sh["params"][&drawn_guid], "QA Engineer",
            "sheet {num}: 'Чертил' must win over 'Разработал'"
        );
        assert_eq!(
            sh["params"][&checked_guid], "QA Reviewer",
            "sheet {num}: 'Проверил' must win over 'Утвердил'"
        );
    }

    let sh_en = sheet_by_num("A103");
    assert_eq!(sh_en["params"][&drawn_guid], "Lead Author");
    assert_eq!(sh_en["params"][&checked_guid], "Lead Checker");

    let sh_fb = sheet_by_num("A104");
    assert!(
        sh_fb["params"].get(&drawn_guid).is_none(),
        "sheet A104: 'Разработал' must NOT fall back to 'Drawn By' (#57)"
    );
    assert!(
        sh_fb["params"].get(&checked_guid).is_none(),
        "sheet A104: 'Утвердил' must NOT fall back to 'Checked By' (#57)"
    );
}

#[test]
fn issue_57_blank_checked_by_and_drawn_by_never_fall_back_to_approved_or_designed_by() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:issue_57_no_cross_role_fallback" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "views": [
                {
                    "sync_key": "revit/sheet/S101",
                    "kind": "sheet",
                    "number": "S101",
                    "name": "Blank Russian Roles With Approver And Designer",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "parameters": {
                        "Проверил": "",
                        "Утвердил": "Approver A",
                        "Чертил": "",
                        "Разработал": "Designer B"
                    }
                },
                {
                    "sync_key": "revit/sheet/S102",
                    "kind": "sheet",
                    "number": "S102",
                    "name": "Whitespace Roles With Other Aliases",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "parameters": {
                        "Кем проверено": "   ",
                        "Approved By": "Approver C",
                        "Чертил": "  ",
                        "Designed By": "Designer C",
                        "Кем разработано": "Designer D",
                        "Выполнил": "Designer E"
                    }
                },
                {
                    "sync_key": "revit/sheet/S103",
                    "kind": "sheet",
                    "number": "S103",
                    "name": "Omitted Roles With Only Approver And Designer",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "parameters": {
                        "Approved By": "Approver F",
                        "Designed By": "Designer F",
                        "Утвердил": "Approver G",
                        "Разработал": "Designer G",
                        "Кем разработано": "Designer H",
                        "Выполнил": "Designer I"
                    }
                },
                {
                    "sync_key": "revit/sheet/S104",
                    "kind": "sheet",
                    "number": "S104",
                    "name": "True Aliases Still Populate",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "parameters": {
                        "Кем проверено": "Checker K",
                        "Чертил": "Drafter L"
                    }
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let elems = res.project["elements"].as_object().unwrap();
    let lib = res.project["library"].as_object().unwrap();

    let find_param_guid = |want_name: &str| -> Option<String> {
        lib.values()
            .find(|e| e["kind"] == "parameter" && e["name"] == want_name)
            .and_then(|e| e["guid"].as_str())
            .map(str::to_string)
    };
    let drawn_guid = find_param_guid("Drawn By").expect("Drawn By library entry");
    let checked_guid = find_param_guid("Checked By").expect("Checked By library entry");

    let sheet_by_num = |num: &str| -> &Value {
        elems
            .values()
            .find(|e| e["category"] == "sheet" && e["number"] == num)
            .unwrap_or_else(|| panic!("missing sheet {num}"))
    };

    // S101: blank "Проверил": "" + "Утвердил": "Approver A" -> Checked By empty;
    //       blank "Чертил": "" + "Разработал": "Designer B" -> Drawn By empty.
    let s101 = sheet_by_num("S101");
    assert_eq!(
        s101["params"].get(&checked_guid).and_then(Value::as_str).unwrap_or(""),
        "",
        "blank 'Проверил' must leave Checked By empty and NOT fall back to 'Утвердил'"
    );
    assert_eq!(
        s101["params"].get(&drawn_guid).and_then(Value::as_str).unwrap_or(""),
        "",
        "blank 'Чертил' must leave Drawn By empty and NOT fall back to 'Разработал'"
    );

    // S102: whitespace-only true aliases -> normalized to empty string, never cross-role fallback
    let s102 = sheet_by_num("S102");
    assert_eq!(
        s102["params"].get(&checked_guid).and_then(Value::as_str).unwrap_or(""),
        "",
        "whitespace-only 'Кем проверено' must leave Checked By empty"
    );
    assert_eq!(
        s102["params"].get(&drawn_guid).and_then(Value::as_str).unwrap_or(""),
        "",
        "whitespace-only 'Чертил' must leave Drawn By empty"
    );

    // S103: omitted Checked By / Drawn By -> absent (blank) even when Approver/Designer are populated
    let s103 = sheet_by_num("S103");
    assert!(
        s103["params"].get(&checked_guid).is_none(),
        "omitted Checked By must stay absent when only Approved By / Утвердил exist"
    );
    assert!(
        s103["params"].get(&drawn_guid).is_none(),
        "omitted Drawn By must stay absent when only Designed By / Разработал / Кем разработано / Выполнил exist"
    );

    // S104: true same-role aliases still populate Drawn By / Checked By
    let s104 = sheet_by_num("S104");
    assert_eq!(s104["params"][&checked_guid], "Checker K");
    assert_eq!(s104["params"][&drawn_guid], "Drafter L");
}

#[test]
fn extract_sheet_reads_format23_native_date_fallback_into_sheet_issue_date() {
    let proj = json!({
        "format": 23,
        "name": "Format23 Sheet Date Test",
        "uid": 95400,
        "next_id": 100100,
        "units": "mm",
        "materials": {},
        "types": { "wall": {}, "floor": {}, "door": {}, "window": {}, "column": {}, "roof": {}, "ceiling": {}, "railing": {}, "toposolid": {} },
        "families": {},
        "library": {
            "1": { "kind": "parameter", "name": "Sheet Issue Date", "guid": "p-issue-date" }
        },
        "parameters": {},
        "elements": {
            "100001": {
                "guid": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1",
                "category": "sheet",
                "number": "A201",
                "name": "Native Date Only",
                "size": "A3",
                "orientation": "landscape",
                "date": "2026-09-15"
            },
            "100002": {
                "guid": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2",
                "category": "sheet",
                "number": "A202",
                "name": "Param Wins Over Native Date",
                "size": "A3",
                "orientation": "landscape",
                "date": "2026-09-15",
                "params": {
                    "p-issue-date": "2026-10-01"
                }
            },
            "100003": {
                "guid": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3",
                "category": "sheet",
                "number": "A203",
                "name": "Legacy Fields DATE Preserved",
                "size": "A3",
                "orientation": "landscape",
                "date": "2026-09-15",
                "fields": {
                    "DATE": "2026-08-20"
                }
            }
        }
    });

    let ir = convert_bimc_project_with_drawings(
        &proj,
        None,
        None,
        "internal",
        None,
        false,
        true,
        None,
    )
    .unwrap();
    let views = ir["drawings"]["views"].as_array().unwrap();

    let s201 = views.iter().find(|v| v["number"] == "A201").expect("A201");
    assert_eq!(
        s201["parameters"]["Sheet Issue Date"], "2026-09-15",
        "FORMAT 23+ sheet.date must populate Sheet Issue Date when params/fields are absent"
    );

    let s202 = views.iter().find(|v| v["number"] == "A202").expect("A202");
    assert_eq!(
        s202["parameters"]["Sheet Issue Date"], "2026-10-01",
        "explicit params['Sheet Issue Date'] must take precedence over sheet.date"
    );

    let s203 = views.iter().find(|v| v["number"] == "A203").expect("A203");
    assert_eq!(s203["parameters"]["DATE"], "2026-08-20");
    assert!(
        s203["parameters"].get("Sheet Issue Date").is_none(),
        "when legacy fields['DATE'] is set, sheet.date fallback should not duplicate it"
    );
}
