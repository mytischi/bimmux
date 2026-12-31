use super::*;
use crate::errors::EXIT_REVIT_API;

#[test]
fn prepare_ir_rpc_params_switches_inline_vs_out_of_band() {
    let ir_doc = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [{ "sync_key": "level/L1", "kind": "level", "elevation": 0 }]
    });

    let mut base_small = Map::new();
    base_small.insert("prune".into(), Value::Bool(false));
    let (params_inline, tmp_inline) =
        prepare_ir_rpc_params_with_threshold(&ir_doc, base_small, 1024 * 1024)
            .expect("inline params");
    assert!(tmp_inline.is_none());
    assert_eq!(params_inline["ir"], ir_doc);
    assert!(params_inline.get("ir_path").is_none());

    let mut base_big = Map::new();
    base_big.insert("prune".into(), Value::Bool(true));
    let (params_oob, tmp_oob) =
        prepare_ir_rpc_params_with_threshold(&ir_doc, base_big, 16).expect("oob params");
    let tmp_path = tmp_oob.expect("temp file should be created");
    assert!(tmp_path.exists());
    assert!(params_oob.get("ir").is_none());
    assert_eq!(params_oob["delete_after_read"], Value::Bool(true));
    assert_eq!(
        params_oob["ir_path"].as_str().unwrap(),
        tmp_path.to_string_lossy()
    );

    let disk_raw = fs::read_to_string(&tmp_path).expect("read temp IR");
    let disk_val: Value = serde_json::from_str(&disk_raw).expect("valid JSON on disk");
    assert_eq!(disk_val, ir_doc);
    let _ = fs::remove_file(&tmp_path);
}

#[test]
fn arc119_apply_timeout_ms_cli_arg_and_pipe_margin() {
    use crate::cli_args::Commands;
    use clap::Parser;

    let parsed_default = Cli::try_parse_from(["bimmux", "apply", "model.ir.json"]).unwrap();
    match parsed_default.command {
        Commands::Apply { timeout_ms, .. } => assert_eq!(timeout_ms, 120_000),
        _ => panic!("expected Apply"),
    }

    let parsed_custom =
        Cli::try_parse_from(["bimmux", "apply", "model.ir.json", "--timeout-ms", "600000"])
            .unwrap();
    match parsed_custom.command {
        Commands::Apply { timeout_ms, .. } => {
            assert_eq!(timeout_ms, 600_000);
            assert_eq!(apply_pipe_timeout_ms(timeout_ms), 605_000);
        }
        _ => panic!("expected Apply"),
    }
    assert_eq!(apply_pipe_timeout_ms(50), 6_000);
}

#[test]
fn project_target_mode_gates_apply_and_watch_apply() {
    use clap::Parser;

    let dir = std::env::temp_dir().join(format!(
        "bimmux_apply_mode_{}_{}",
        std::process::id(),
        crate::errors::now_ms()
    ));
    fs::create_dir_all(dir.join(".bimmux")).unwrap();
    let ir_path = dir.join("model.ir.json");
    fs::write(
        &ir_path,
        r#"{"schema_version":"0.1","units":"mm","elements":[{"sync_key":"level/L1","kind":"level","name":"L1","elevation":0}]}"#,
    )
    .unwrap();
    let set_mode = |mode: &str| {
        fs::write(
            dir.join(".bimmux").join("project.yaml"),
            format!("schema: bimmux.project/1\nname: test\ntarget:\n  mode: {mode}\n"),
        )
        .unwrap();
    };
    // PID 0 never matches a Revit instance, so an allowed apply stops before any write.
    let cli = Cli::try_parse_from(["bimmux", "--target", "pid:0", "ping"]).unwrap();
    let apply = || {
        run_apply(
            &cli,
            Some(&ir_path),
            false,
            false,
            false,
            false,
            false,
            &[],
            true,
            1000,
            0,
            &[],
            None,
            FamilyPolicy::Existing,
            false,
            None,
            &[],
            false,
            false,
            true,
        )
        .unwrap_err()
    };
    let watch_apply = || {
        let mut opts = crate::cmd_misc::WatchOptions::new(&ir_path);
        opts.apply = true;
        opts.no_auto_map = true;
        opts.once = true;
        crate::cmd_misc::run_watch(&cli, &opts).unwrap_err()
    };

    set_mode("read_only");
    for err in [apply(), watch_apply()] {
        assert_eq!(err.code, "READ_ONLY_GUARD");
        assert_eq!(err.exit_code, EXIT_REVIT_API);
        assert!(err.hint.as_deref().unwrap().contains("mode: writable"));
    }

    set_mode("writable");
    for err in [apply(), watch_apply()] {
        assert!(
            matches!(err.code.as_str(), "DAEMON_UNREACHABLE" | "TARGET_NOT_FOUND"),
            "writable must reach target resolution, got {}",
            err.code
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn guards_preflight_and_target_checks_fail_closed_and_block_locked_targets() {
    let dir = std::env::temp_dir().join(format!(
        "bimmux_sync_guards_{}_{}",
        std::process::id(),
        crate::errors::now_ms()
    ));
    fs::create_dir_all(&dir).unwrap();
    let guards_path = dir.join("guards.json");

    let mk_target = |pid: u32, ver: &str, doc: &str| pipe::LiveTarget {
        meta: pipe::InstanceMeta {
            schema_version: None,
            protocol_version: Some(u64::from(bimmux_rpc::PROTOCOL_VERSION)),
            pid,
            pipe_name: format!("bimmux_test_{pid}"),
            daemon_version: None,
            target_framework: None,
            revit_version: Some(ver.to_string()),
            revit_build: None,
            revit_name: None,
            started_at: None,
            initialized: Some(true),
            active_document: Some(doc.to_string()),
            open_documents: None,
            open_documents_count: None,
        },
        alive: true,
        ping_ms: Some(1.0),
        live_active_document: Some(doc.to_string()),
        live_initialized: Some(true),
        live_protocol_version: Some(u64::from(bimmux_rpc::PROTOCOL_VERSION)),
    };
    let target = mk_target(4242, "2026", "SAMPLE_01.rvt");

    // Missing guards.json -> allowed.
    assert!(enforce_guards_preflight_at(&guards_path, Some("SAMPLE_01.rvt"), "apply").is_ok());
    assert!(enforce_guards_for_target_at(&guards_path, &target, Some("SAMPLE_01.rvt"), "apply").is_ok());

    // Corrupt guards.json -> fails closed with GUARDS_FILE_CORRUPT.
    fs::write(&guards_path, "{ truncated").unwrap();
    let pre_err = enforce_guards_preflight_at(&guards_path, Some("SAMPLE_01.rvt"), "apply").unwrap_err();
    assert_eq!(pre_err.code, "GUARDS_FILE_CORRUPT");
    assert!(pre_err.message.contains("guards.json"));
    let tgt_err = enforce_guards_for_target_at(&guards_path, &target, None, "apply").unwrap_err();
    assert_eq!(tgt_err.code, "GUARDS_FILE_CORRUPT");
    assert!(tgt_err.message.contains("guards.json"));

    // Valid rules lock by doc pattern, PID, or Revit version.
    fs::write(
        &guards_path,
        r#"{"read_only_docs":["SAMPLE_*"],"read_only_pids":["9001"],"read_only_versions":["2024"]}"#,
    )
    .unwrap();
    let doc_pre = enforce_guards_preflight_at(&guards_path, Some("SAMPLE_01.rvt"), "apply").unwrap_err();
    assert_eq!(doc_pre.code, "READ_ONLY_GUARD");
    assert_eq!(doc_pre.exit_code, EXIT_REVIT_API);
    assert!(doc_pre.hint.as_deref().unwrap().contains("guard unlock"));

    assert!(enforce_guards_preflight_at(&guards_path, Some("SANDBOX.rvt"), "apply").is_ok());
    assert_eq!(
        enforce_guards_for_target_at(&guards_path, &target, None, "apply").unwrap_err().code,
        "READ_ONLY_GUARD"
    );
    assert_eq!(
        enforce_guards_for_target_at(&guards_path, &mk_target(9001, "2026", "SANDBOX.rvt"), None, "apply")
            .unwrap_err()
            .code,
        "READ_ONLY_GUARD"
    );
    assert_eq!(
        enforce_guards_for_target_at(&guards_path, &mk_target(1000, "2024", "SANDBOX.rvt"), None, "apply")
            .unwrap_err()
            .code,
        "READ_ONLY_GUARD"
    );
    assert!(
        enforce_guards_for_target_at(&guards_path, &mk_target(1000, "2026", "SANDBOX.rvt"), None, "apply")
            .is_ok()
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn arc143_only_filter_pulls_host_inserts_levels_types_nested_families_and_materials() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "materials": [
            { "name": "Concrete", "rgb": [180, 180, 180] },
            { "name": "Wood", "rgb": [150, 100, 60] },
            { "name": "Brass", "rgb": [200, 170, 50] },
            { "name": "Glass", "rgb": [160, 210, 230] },
            { "name": "UnusedMat", "rgb": [10, 10, 10] }
        ],
        "system_types": [
            { "kind": "wall", "name": "Wall200", "layers": [{ "thickness_mm": 200.0, "material": "Concrete" }] },
            { "kind": "wall", "name": "UnusedWall", "layers": [{ "thickness_mm": 100.0, "material": "UnusedMat" }] },
            { "kind": "mullion", "name": "M50", "width_mm": 50.0, "depth_mm": 100.0, "material": "Brass" },
            { "kind": "curtain_panel", "name": "P24", "thickness_mm": 24.0, "material": "Glass" },
            { "kind": "wall", "name": "Storefront", "curtain": { "panel": "P24", "mullions": { "left": "M50" } } }
        ],
        "family_definitions": [
            {
                "key": "fam/handle",
                "name": "Handle",
                "parametric": { "forms": [{ "kind": "box_extrusion", "material": "Brass" }] }
            },
            {
                "key": "fam/door",
                "name": "DoorFam",
                "parametric": { "forms": [{ "kind": "box_extrusion", "material": "Wood" }] },
                "nested_instances": [{ "family_ref": "fam/handle" }]
            },
            {
                "key": "fam/unused",
                "name": "UnusedFam",
                "parametric": { "forms": [{ "kind": "box_extrusion", "material": "UnusedMat" }] }
            }
        ],
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "level/L2", "kind": "level", "name": "L2", "elevation": 3000.0 },
            { "sync_key": "level/L3", "kind": "level", "name": "L3", "elevation": 6000.0 },
            { "sync_key": "wall/W1", "kind": "wall", "level": "L1", "top_level": "L2", "type_name": "Wall200" },
            { "sync_key": "door/D1", "kind": "family_instance", "host_sync_key": "wall/W1", "level": "L1", "family_ref": "fam/door" },
            { "sync_key": "win/Win1", "kind": "family_instance", "host_sync_key": "wall/W1", "level": "L1", "family_ref": "fam/unused" },
            { "sync_key": "wall/W2", "kind": "wall", "level": "L1", "type_name": "Storefront" },
            { "sync_key": "door/D2", "kind": "family_instance", "host_sync_key": "wall/W2", "level": "L1", "family_ref": "fam/door" },
            { "sync_key": "wall/W3", "kind": "wall", "level": "L3", "type_name": "UnusedWall" }
        ]
    });

    // Case 1: Select only door/D1 -> pulls host wall/W1, levels L1+L2, Wall200, fam/door + nested fam/handle, Concrete+Wood+Brass.
    // Does NOT pull sibling win/Win1 on host wall/W1, nor wall/W2, wall/W3, L3, UnusedMat, fam/unused!
    let out_door = filter_ir_by_only(&ir, &["door/D1".to_string()], false).unwrap();
    let elems: Vec<&str> = out_door.filtered_ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["sync_key"].as_str().unwrap())
        .collect();
    assert_eq!(elems, vec!["level/L1", "level/L2", "wall/W1", "door/D1"]);
    let fdefs: Vec<&str> = out_door.filtered_ir["family_definitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["key"].as_str().unwrap())
        .collect();
    assert_eq!(fdefs, vec!["fam/handle", "fam/door"]);
    let stypes: Vec<&str> = out_door.filtered_ir["system_types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(stypes, vec!["Wall200"]);
    let mats: Vec<&str> = out_door.filtered_ir["materials"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(mats, vec!["Concrete", "Wood", "Brass"]);
    assert_eq!(out_door.summary_json["matched_elements"], json!(["door/D1"]));
    let added_deps = out_door.summary_json["added_dependencies"]["elements"]
        .as_array()
        .unwrap();
    assert_eq!(added_deps.len(), 3);
    assert!(added_deps.iter().any(|d| d["sync_key"] == "wall/W1" && d["reason"] == "host"));

    // Case 2: Select chosen wall/W2 -> pulls its insert door/D2, curtain mullion/panel types, nested family, Glass+Brass+Wood
    let out_wall = filter_ir_by_only(&ir, &["wall/W2".to_string()], false).unwrap();
    let elems2: Vec<&str> = out_wall.filtered_ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["sync_key"].as_str().unwrap())
        .collect();
    assert_eq!(elems2, vec!["level/L1", "wall/W2", "door/D2"]);
    let stypes2: Vec<&str> = out_wall.filtered_ir["system_types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(stypes2, vec!["M50", "P24", "Storefront"]);

    // Case 3: Unmatched mask is an error when !allow_empty_for_prune
    let err = filter_ir_by_only(&ir, &["nonexistent/*".to_string()], false)
        .err()
        .expect("unmatched mask must error");
    assert_eq!(err.code, "ONLY_NO_MATCHES");

    // Case 4: With prune enabled, unmatched IR mask is forwarded in unmatched_patterns for Revit check
    let out_prune = filter_ir_by_only(&ir, &["wall/old_*".to_string()], true).unwrap();
    assert_eq!(out_prune.unmatched_patterns, vec!["wall/old_*".to_string()]);
    assert!(out_prune.filtered_ir["elements"].as_array().unwrap().is_empty());
}

#[test]
fn arc143_cli_args_repeatable_only_on_plan_and_apply() {
    use crate::cli_args::Commands;
    use clap::Parser;

    let p = Cli::try_parse_from([
        "bimmux", "plan", "m.ir.json", "--only", "wall/*", "--only", "door/D?", "--prune",
        "--no-annotations",
    ])
    .unwrap();
    match p.command {
        Commands::Plan { only, prune, no_annotations, .. } => {
            assert_eq!(only, vec!["wall/*", "door/D?"]);
            assert!(prune);
            assert!(no_annotations);
        }
        _ => panic!("expected Plan"),
    }

    let a = Cli::try_parse_from([
        "bimmux",
        "apply",
        "m.ir.json",
        "--only",
        "bimcraft/wall/*",
        "--batch-seconds",
        "15",
    ])
    .unwrap();
    match a.command {
        Commands::Apply {
            only,
            batch_seconds,
            ..
        } => {
            assert_eq!(only, vec!["bimcraft/wall/*"]);
            assert_eq!(batch_seconds, 15);
        }
        _ => panic!("expected Apply"),
    }
}

#[test]
fn arc146_doctor_base_point_extraction_and_plan_warning_formatting() {
    // Shifted base point extracted from info response
    let info_shifted = json!({
        "ok": true,
        "result": {
            "active_document_info": {
                "title": "BuildingA",
                "project_base_point": {
                    "x_mm": 100.0,
                    "y_mm": -200.0,
                    "z_mm": 500.0,
                    "angle_deg": 15.25
                }
            }
        }
    });
    let bp = extract_doctor_base_point(&info_shifted, 1234).expect("base point");
    assert_eq!(bp["shifted"], true);
    assert_eq!(bp["z_mm"], 500.0);
    assert_eq!(bp["angle_deg"], 15.25);
    let line = format_doctor_base_point_line(&bp).unwrap();
    assert!(line.contains("X=100.0 mm"));
    assert!(line.contains("Z=500.0 mm"));
    assert!(line.contains("rotation=15.25 deg"));
    assert!(line.contains("[shifted]"));

    // Zero shift -> shifted=false, no [shifted] tag, and plan warnings empty produces zero lines
    let info_zero = json!({
        "ok": true,
        "result": {
            "active_document_info": {
                "title": "BuildingZero",
                "project_base_point": { "x_mm": 0.0, "y_mm": 0.0, "z_mm": 0.0, "angle_deg": 0.0 }
            }
        }
    });
    let bp0 = extract_doctor_base_point(&info_zero, 1234).expect("zero bp");
    assert_eq!(bp0["shifted"], false);
    let line0 = format_doctor_base_point_line(&bp0).unwrap();
    assert!(!line0.contains("[shifted]"));
    assert!(format_plan_warnings_lines(&json!([])).is_empty());

    // Non-empty plan warnings include base point shift and constant level shift messages
    let warns = json!([
        {
            "severity": "warning",
            "code": "PROJECT_BASE_POINT_SHIFTED",
            "message": "Project Base Point is shifted (X=0.0 mm, Y=0.0 mm, Z=500.0 mm, rotation=0.00 deg); input IR uses origin='internal'.",
            "hint": "Verify level heights."
        },
        {
            "severity": "warning",
            "code": "LEVEL_ELEVATION_CONSTANT_SHIFT",
            "message": "IR levels (origin='internal') differ from same-named Revit levels by a constant -500.0 mm across 2 level(s) (L1, L2)."
        }
    ]);
    let wlines = format_plan_warnings_lines(&warns);
    assert!(wlines.iter().any(|l| l.contains("PROJECT_BASE_POINT_SHIFTED") && l.contains("origin='internal'")));
    assert!(wlines.iter().any(|l| l.contains("LEVEL_ELEVATION_CONSTANT_SHIFT") && l.contains("-500.0 mm")));
}

#[test]
fn arc198_shared_params_validation_project_yaml_and_cli_override() {
    use crate::cli_args::Commands;
    use clap::Parser;

    let spf_text = "# test\r\n*META\tVERSION\tMINVERSION\r\nMETA\t2\t1\r\n*GROUP\tID\tNAME\r\nGROUP\t1\tCommon\r\n*PARAM\tGUID\tNAME\tDATATYPE\tDATACATEGORY\tGROUP\tVISIBLE\r\nPARAM\t11111111-1111-1111-1111-111111111111\tTest_Code\tTEXT\t\t1\t1\r\n";

    let dir = std::env::temp_dir().join(format!("bimmux_arc198_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join(".bimmux")).unwrap();
    fs::create_dir_all(dir.join("params")).unwrap();

    // UTF-16 LE with BOM
    let utf16_path = dir.join("params").join("utf16.txt");
    let mut utf16_bytes = vec![0xFFu8, 0xFEu8];
    for u in spf_text.encode_utf16() {
        utf16_bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(&utf16_path, &utf16_bytes).unwrap();

    // UTF-8 without BOM
    let utf8_path = dir.join("params").join("utf8.txt");
    fs::write(&utf8_path, spf_text.as_bytes()).unwrap();

    // Invalid text file
    let bad_path = dir.join("params").join("not_spf.txt");
    fs::write(&bad_path, b"just some plain notes\nno headers here\n").unwrap();

    // Project config referencing params/utf16.txt relative to project folder
    fs::write(
        dir.join(".bimmux").join("project.yaml"),
        "schema: bimmux.project/1\nname: test\nshared_params: params/utf16.txt\n",
    )
    .unwrap();

    // Validate UTF-16 LE and UTF-8 files
    let ok16 = validate_shared_params_file(&utf16_path).expect("UTF-16 LE valid");
    assert!(Path::new(&ok16).is_absolute());
    let ok8 = validate_shared_params_file(&utf8_path).expect("UTF-8 valid");
    assert!(Path::new(&ok8).is_absolute());

    // Missing file -> exit 2, SHARED_PARAMS_NOT_FOUND
    let err_missing = validate_shared_params_file(&dir.join("missing.txt")).unwrap_err();
    assert_eq!(err_missing.exit_code, EXIT_VALIDATION_OR_DIFF);
    assert_eq!(err_missing.code, "SHARED_PARAMS_NOT_FOUND");
    assert!(err_missing.hint.is_some());

    // Non-SPF file -> exit 2, INVALID_SHARED_PARAMS_FILE
    let err_bad = validate_shared_params_file(&bad_path).unwrap_err();
    assert_eq!(err_bad.exit_code, EXIT_VALIDATION_OR_DIFF);
    assert_eq!(err_bad.code, "INVALID_SHARED_PARAMS_FILE");
    assert!(err_bad.hint.is_some());

    // project.yaml discovery picks params/utf16.txt relative to project root
    let from_yaml = resolve_and_validate_shared_params(None, Some(&dir.join("params")))
        .expect("from project.yaml")
        .expect("some path");
    assert!(from_yaml.ends_with("utf16.txt"));

    // CLI --shared-params wins over project.yaml
    let from_cli =
        resolve_and_validate_shared_params(Some(&utf8_path), Some(&dir.join("params")))
            .expect("cli override")
            .expect("some path");
    assert!(from_cli.ends_with("utf8.txt"));

    // CLI argument parsing for plan, apply, watch
    let p_plan = Cli::try_parse_from(["bimmux", "plan", "a.ir.json", "--shared-params", "p.txt"]).unwrap();
    match p_plan.command {
        Commands::Plan { shared_params, .. } => assert_eq!(shared_params, Some(PathBuf::from("p.txt"))),
        _ => panic!("expected Plan"),
    }
    let p_apply = Cli::try_parse_from(["bimmux", "apply", "a.ir.json", "--shared-params", "p.txt"]).unwrap();
    match p_apply.command {
        Commands::Apply { shared_params, .. } => assert_eq!(shared_params, Some(PathBuf::from("p.txt"))),
        _ => panic!("expected Apply"),
    }
    let p_watch = Cli::try_parse_from(["bimmux", "watch", "a.ir.json", "--shared-params", "p.txt"]).unwrap();
    match p_watch.command {
        Commands::Watch { shared_params, .. } => assert_eq!(shared_params, Some(PathBuf::from("p.txt"))),
        _ => panic!("expected Watch"),
    }

    // --only strips project_info so ProjectInformation is skipped
    let ir_with_pi = json!({
        "schema_version": "0.3",
        "units": "mm",
        "project_info": { "parameters": { "Project Name": "Alpha" } },
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "wall/W1", "kind": "wall", "level": "L1", "curve": { "type": "line", "start": [0,0,0], "end": [3000,0,0] } }
        ]
    });
    let filtered = filter_ir_by_only(&ir_with_pi, &["wall/W1".into()], false).unwrap();
    assert!(filtered.filtered_ir.get("project_info").is_none());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn arc214_only_filter_handles_v04_drawings_dependencies_and_forces_complete_false() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "materials": [
            { "name": "Concrete", "rgb": [180, 180, 180] }
        ],
        "system_types": [
            { "kind": "wall", "name": "Wall200", "layers": [{ "thickness_mm": 200.0, "material": "Concrete" }] }
        ],
        "annotation_types": [
            { "kind": "text", "name": "Note 2.5", "size_mm": 2.5 },
            { "kind": "text", "name": "Unused Text", "size_mm": 5.0 },
            { "kind": "line_pattern", "name": "Dash", "segments": [{ "dash": 3.0 }, { "space": 1.5 }] },
            { "kind": "line_pattern", "name": "UnusedPat", "segments": [{ "dash": 1.0 }, { "space": 1.0 }] },
            { "kind": "line_style", "name": "Thin Dash", "pen": 1, "pattern": "Dash" },
            { "kind": "fill_pattern", "name": "Diag", "target": "drafting", "lines": [] },
            { "kind": "filled_region", "name": "Hatch", "foreground": "Diag" }
        ],
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "level/L2", "kind": "level", "name": "Level 2", "elevation": 3000.0 },
            { "sync_key": "wall/W1", "kind": "wall", "level": "Level 1", "type_name": "Wall200" },
            { "sync_key": "wall/W2", "kind": "wall", "level": "Level 2", "type_name": "Wall200" }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "view/plan_l1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                { "sync_key": "view/detail_1", "kind": "detail", "name": "D1", "parent_view_key": "view/plan_l1", "region": [[0.0, 0.0], [1000.0, 1000.0]], "scale": 20.0 },
                { "sync_key": "view/sheet_a101", "kind": "sheet", "number": "A-101", "name": "Plans", "width_mm": 841.0, "height_mm": 594.0 },
                { "sync_key": "view/unused_plan", "kind": "floor_plan", "name": "Level 2", "level": "Level 2", "primary": true }
            ],
            "items": [
                { "sync_key": "item/region_1", "kind": "filled_region", "view_key": "view/detail_1", "type_name": "Hatch", "boundary_style": "Thin Dash", "loops": [[{ "type": "circle", "centre": [0.0, 0.0], "radius": 200.0 }]] },
                { "sync_key": "item/tag_1", "kind": "tag", "view_key": "view/plan_l1", "target_key": "wall/W1", "at": [500.0, 500.0] },
                { "sync_key": "item/vp_1", "kind": "viewport", "sheet_key": "view/sheet_a101", "view_key": "view/detail_1", "center_mm": [400.0, 300.0] },
                { "sync_key": "item/note_unused", "kind": "text_note", "view_key": "view/unused_plan", "at": [0.0, 0.0], "text": "Unused", "type_name": "Unused Text" }
            ]
        }
    });

    // 1. Select region in detail view -> pulls detail_1, parent plan_l1, level/L1, and Hatch+Diag+Thin Dash+Dash
    let out_reg = filter_ir_by_only(&ir, &["item/region_1".to_string()], false).unwrap();
    assert_eq!(out_reg.filtered_ir["drawings"]["complete"], false);
    let views: Vec<&str> = out_reg.filtered_ir["drawings"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["sync_key"].as_str().unwrap())
        .collect();
    assert_eq!(views, vec!["view/plan_l1", "view/detail_1"]);
    let items: Vec<&str> = out_reg.filtered_ir["drawings"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["sync_key"].as_str().unwrap())
        .collect();
    assert_eq!(items, vec!["item/region_1"]);
    let elems: Vec<&str> = out_reg.filtered_ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["sync_key"].as_str().unwrap())
        .collect();
    assert_eq!(elems, vec!["level/L1"]);
    let ann_names: Vec<&str> = out_reg.filtered_ir["annotation_types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(ann_names, vec!["Dash", "Thin Dash", "Diag", "Hatch"]);

    // 2. Select tag -> pulls owning plan_l1, target wall/W1, level/L1, Wall200, Concrete
    let out_tag = filter_ir_by_only(&ir, &["item/tag_1".to_string()], false).unwrap();
    assert_eq!(out_tag.filtered_ir["drawings"]["complete"], false);
    let tag_elems: Vec<&str> = out_tag.filtered_ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["sync_key"].as_str().unwrap())
        .collect();
    assert_eq!(tag_elems, vec!["level/L1", "wall/W1"]);
    assert_eq!(out_tag.filtered_ir["materials"].as_array().unwrap().len(), 1);

    // 3. Select viewport -> pulls sheet_a101, detail_1, parent plan_l1, and level/L1
    let out_vp = filter_ir_by_only(&ir, &["item/vp_1".to_string()], false).unwrap();
    assert_eq!(out_vp.filtered_ir["drawings"]["complete"], false);
    let vp_views: Vec<&str> = out_vp.filtered_ir["drawings"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["sync_key"].as_str().unwrap())
        .collect();
    assert_eq!(vp_views, vec!["view/plan_l1", "view/detail_1", "view/sheet_a101"]);

    // 4. Select only 3D wall/W2 -> forces drawings.complete=false and strips unmatched drawings
    let out_3d = filter_ir_by_only(&ir, &["wall/W2".to_string()], false).unwrap();
    assert_eq!(out_3d.filtered_ir["drawings"]["complete"], false);
    assert!(out_3d.filtered_ir["drawings"]["views"].as_array().unwrap().is_empty());
    assert!(out_3d.filtered_ir["drawings"]["items"].as_array().unwrap().is_empty());
    assert!(out_3d.filtered_ir["annotation_types"].as_array().unwrap().is_empty());
}

#[test]
fn ping_protocol_version_enrichment_and_human_formatting() {
    // Compatible daemon (v1)
    let ok_resp = json!({
        "id": "cli-1",
        "ok": true,
        "latency_ms": 0.42,
        "result": {
            "pid": 1001,
            "protocol_version": 1,
            "revit_version": "2026"
        }
    });
    let (ok_json, ok_check) = enrich_ping_response(&ok_resp);
    assert_eq!(ok_check, bimmux_rpc::ProtocolCheck::Compatible);
    assert_eq!(ok_json["cli_protocol_version"], 1);
    assert_eq!(ok_json["daemon_protocol_version"], 1);
    assert_eq!(ok_json["protocol_compatible"], true);
    assert!(ok_json.get("protocol_warning").is_none());
    let ok_human = format_ping_human(&ok_json, &ok_check).expect("format ok ping");
    assert!(ok_human.contains("Protocol: v1 (compatible with CLI v1)"));
    assert!(!ok_human.contains("WARNING:"));

    // Older daemon without protocol_version (Missing)
    let missing_resp = json!({
        "id": "cli-2",
        "ok": true,
        "latency_ms": 0.55,
        "result": {
            "pid": 1002,
            "revit_version": "2024"
        }
    });
    let (missing_json, missing_check) = enrich_ping_response(&missing_resp);
    assert_eq!(missing_check, bimmux_rpc::ProtocolCheck::Missing);
    assert_eq!(missing_json["cli_protocol_version"], 1);
    assert!(missing_json["daemon_protocol_version"].is_null());
    assert_eq!(missing_json["protocol_compatible"], false);
    assert!(missing_json["protocol_warning"]
        .as_str()
        .expect("warning string")
        .contains("bimmux update"));
    let missing_human =
        format_ping_human(&missing_json, &missing_check).expect("format missing ping");
    assert!(missing_human.contains("[WARN]"));
    assert!(missing_human.contains("WARNING:"));

    // Mismatched daemon (v2)
    let mismatch_resp = json!({
        "id": "cli-3",
        "ok": true,
        "latency_ms": 0.75,
        "result": {
            "pid": 1003,
            "protocol_version": 2,
            "revit_version": "2026"
        }
    });
    let (mismatch_json, mismatch_check) = enrich_ping_response(&mismatch_resp);
    assert_eq!(
        mismatch_check,
        bimmux_rpc::ProtocolCheck::Mismatch { cli: 1, daemon: 2 }
    );
    assert_eq!(mismatch_json["cli_protocol_version"], 1);
    assert_eq!(mismatch_json["daemon_protocol_version"], 2);
    assert_eq!(mismatch_json["protocol_compatible"], false);
    assert!(mismatch_json["protocol_warning"]
        .as_str()
        .expect("warning string")
        .contains("v2"));
    let mismatch_human =
        format_ping_human(&mismatch_json, &mismatch_check).expect("format mismatch ping");
    assert!(mismatch_human.contains("[MISMATCH]"));
    assert!(mismatch_human.contains("WARNING:"));
}

#[test]
fn doctor_protocol_checks_cover_ok_warn_error_and_empty() {
    let mk = |pid: u32, ver: &str, meta_proto: Option<u64>, live_proto: Option<u64>| {
        pipe::LiveTarget {
            meta: pipe::InstanceMeta {
                schema_version: Some("0.1".into()),
                protocol_version: meta_proto,
                pid,
                pipe_name: format!("bimmux-revit-{pid}"),
                daemon_version: Some("0.9.1".into()),
                target_framework: Some("net8.0-windows".into()),
                revit_version: Some(ver.into()),
                revit_build: None,
                revit_name: None,
                started_at: None,
                initialized: Some(true),
                active_document: Some("Sample.rvt".into()),
                open_documents: None,
                open_documents_count: Some(1),
            },
            alive: true,
            ping_ms: Some(0.5),
            live_initialized: Some(true),
            live_active_document: Some("Sample.rvt".into()),
            live_protocol_version: live_proto,
        }
    };

    // Empty live targets
    let empty_checks = build_doctor_protocol_checks(&[]);
    assert!(empty_checks.is_empty());
    let empty_lines = format_doctor_protocol_lines(&empty_checks);
    assert_eq!(empty_lines.len(), 1);
    assert!(empty_lines[0].contains("CLI v1"));

    // Mixed targets: ok (live=1), ok via registry fallback (live=None, meta=1), warn (missing), error (mismatch=2)
    let t_ok = mk(101, "2026", Some(1), Some(1));
    let t_fallback = mk(102, "2025", Some(1), None);
    let t_warn = mk(103, "2024", None, None);
    let t_err = mk(104, "2026", Some(1), Some(2));
    let refs = vec![&t_ok, &t_fallback, &t_warn, &t_err];

    let checks = build_doctor_protocol_checks(&refs);
    assert_eq!(checks.len(), 4);

    assert_eq!(checks[0]["status"], "ok");
    assert_eq!(checks[0]["compatible"], true);
    assert_eq!(checks[0]["daemon_protocol_version"], 1);

    assert_eq!(checks[1]["status"], "ok");
    assert_eq!(checks[1]["compatible"], true);
    assert_eq!(checks[1]["daemon_protocol_version"], 1);

    assert_eq!(checks[2]["status"], "warn");
    assert_eq!(checks[2]["compatible"], false);
    assert!(checks[2]["daemon_protocol_version"].is_null());

    assert_eq!(checks[3]["status"], "error");
    assert_eq!(checks[3]["compatible"], false);
    assert_eq!(checks[3]["daemon_protocol_version"], 2);

    let lines = format_doctor_protocol_lines(&checks);
    assert_eq!(lines.len(), 4);
    assert!(lines[0].contains("[OK]") && lines[0].contains("PID 101"));
    assert!(lines[1].contains("[OK]") && lines[1].contains("PID 102"));
    assert!(lines[2].contains("[WARN]") && lines[2].contains("PID 103"));
    assert!(lines[3].contains("[ERROR]") && lines[3].contains("PID 104"));
}

#[test]
fn arc241_arc244_cli_flags_and_plan_human_formatting() {
    use crate::cli_args::{Commands, FamilyPolicy};
    use clap::Parser;

    // Default --families is existing on plan and apply; --allow-lossy defaults to false
    let p_def = Cli::try_parse_from(["bimmux", "plan", "sample.ir.json"]).unwrap();
    match p_def.command {
        Commands::Plan { families, .. } => assert_eq!(families, FamilyPolicy::Existing),
        _ => panic!("expected Plan"),
    }
    let a_def = Cli::try_parse_from(["bimmux", "apply", "sample.ir.json"]).unwrap();
    match a_def.command {
        Commands::Apply {
            families,
            allow_lossy,
            ..
        } => {
            assert_eq!(families, FamilyPolicy::Existing);
            assert!(!allow_lossy);
        }
        _ => panic!("expected Apply"),
    }

    // Explicit --families new / replace and --allow-lossy
    let p_new =
        Cli::try_parse_from(["bimmux", "plan", "sample.ir.json", "--families", "new"]).unwrap();
    match p_new.command {
        Commands::Plan { families, .. } => assert_eq!(families, FamilyPolicy::New),
        _ => panic!("expected Plan"),
    }
    let a_rep = Cli::try_parse_from([
        "bimmux",
        "apply",
        "sample.ir.json",
        "--families",
        "replace",
        "--allow-lossy",
    ])
    .unwrap();
    match a_rep.command {
        Commands::Apply {
            families,
            allow_lossy,
            ..
        } => {
            assert_eq!(families, FamilyPolicy::Replace);
            assert!(allow_lossy);
        }
        _ => panic!("expected Apply"),
    }

    // Invalid --families value rejected by clap
    assert!(
        Cli::try_parse_from(["bimmux", "apply", "sample.ir.json", "--families", "invalid"])
            .is_err()
    );

    // Plan human formatting for lossy_summary and family_actions
    let plan_res = json!({
        "lossy_summary": {
            "count": 12,
            "by_reason": {
                "curtain_mullion_override": 8,
                "form_curve_tessellated": 4
            }
        },
        "family_actions": [
            {
                "family": "Pilaster_A",
                "action": "reuse_native",
                "instance_count": 4,
                "bbox_diff_mm": {
                    "dx_mm": 12.5,
                    "dy_mm": 0.0,
                    "dz_mm": 8.0,
                    "origin_delta_mm": 6.2,
                    "orientation_swapped": false
                }
            },
            {
                "family": "CW_Standard",
                "action": "create_new",
                "instance_count": 2
            }
        ]
    });

    let lossy_line = format_plan_lossy_line(&plan_res).expect("lossy line");
    assert_eq!(
        lossy_line,
        "Lossy: 12 element(s) simplified (8 curtain_mullion_override, 4 form_curve_tessellated)"
    );

    let fam_lines = format_plan_family_actions_lines(&plan_res);
    assert_eq!(fam_lines.len(), 4);
    assert!(fam_lines[0].contains("Families (2)"));
    assert!(fam_lines[2].contains("Pilaster_A") && fam_lines[2].contains("reuse_native"));
    assert!(fam_lines[2].contains("dx=12.5, dy=0.0, dz=8.0, origin=6.2"));
    assert!(fam_lines[3].contains("CW_Standard") && fam_lines[3].contains("create_new"));
}

#[test]
fn arc243_arc249_cli_flags_baseline_payload_and_human_formatting() {
    use crate::cli_args::Commands;
    use clap::Parser;

    // 1. Clap parsing on plan and apply
    let p = Cli::try_parse_from([
        "bimmux",
        "plan",
        "incoming.ir.json",
        "--baseline",
        "baseline.ir.json",
        "--delete-keys",
        "wall/old_1,uid-2",
        "--delete-keys",
        "wall/old_3",
        "--keep-existing-levels",
    ])
    .unwrap();
    match p.command {
        Commands::Plan {
            baseline,
            delete_keys,
            keep_existing_levels,
            ..
        } => {
            assert_eq!(baseline, Some(PathBuf::from("baseline.ir.json")));
            assert_eq!(delete_keys, vec!["wall/old_1,uid-2", "wall/old_3"]);
            assert!(keep_existing_levels);
        }
        _ => panic!("expected Plan"),
    }

    let a = Cli::try_parse_from([
        "bimmux",
        "apply",
        "incoming.ir.json",
        "--baseline",
        "baseline.ir.json",
        "--delete-keys",
        "wall/old_1",
        "--keep-existing-levels",
    ])
    .unwrap();
    match a.command {
        Commands::Apply {
            baseline,
            delete_keys,
            keep_existing_levels,
            ..
        } => {
            assert_eq!(baseline, Some(PathBuf::from("baseline.ir.json")));
            assert_eq!(delete_keys, vec!["wall/old_1"]);
            assert!(keep_existing_levels);
        }
        _ => panic!("expected Apply"),
    }

    // 2. normalize_delete_keys splits CSV, trims, and deduplicates
    let norm = normalize_delete_keys(&[
        " wall/W1 , uid-2 ".to_string(),
        "wall/W1".to_string(),
        " , wall/W3 ".to_string(),
    ]);
    assert_eq!(norm, vec!["wall/W1", "uid-2", "wall/W3"]);

    // 3. --delete-keys without --baseline fails validation
    let mut empty_params = Map::new();
    let err = prepare_baseline_rpc_params_with_threshold(
        None,
        &["wall/W1".to_string()],
        &mut empty_params,
        1024,
    )
    .unwrap_err();
    assert_eq!(err.code, "DELETE_KEYS_REQUIRES_BASELINE");
    assert_eq!(err.exit_code, EXIT_VALIDATION_OR_DIFF);

    // 4. Inline vs out-of-band baseline payload
    let dir = std::env::temp_dir().join(format!(
        "bimmux_arc243_{}_{}",
        std::process::id(),
        crate::errors::now_ms()
    ));
    fs::create_dir_all(&dir).unwrap();
    let baseline_file = dir.join("baseline.ir.json");
    fs::write(
        &baseline_file,
        r#"{"schema_version":"0.3","units":"mm","elements":[{"sync_key":"wall/W1","kind":"wall","level":"Level 1","type_name":"Wall_A","curve":{"type":"line","start":[0,0,0],"end":[4000,0,0]}}]}"#,
    )
    .unwrap();

    let mut inline_params = Map::new();
    let tmp_none = prepare_baseline_rpc_params_with_threshold(
        Some(&baseline_file),
        &["wall/old_1,uid-2".to_string()],
        &mut inline_params,
        1024 * 1024,
    )
    .unwrap();
    assert!(tmp_none.is_none());
    assert!(inline_params.contains_key("baseline_ir"));
    assert_eq!(
        inline_params["explicit_delete_keys"],
        json!(["wall/old_1", "uid-2"])
    );

    let mut oob_params = Map::new();
    let tmp_some = prepare_baseline_rpc_params_with_threshold(
        Some(&baseline_file),
        &[],
        &mut oob_params,
        16,
    )
    .unwrap();
    let tmp_path = tmp_some.expect("baseline OOB temp file should be created");
    assert!(tmp_path.exists());
    assert!(oob_params.get("baseline_ir").is_none());
    assert_eq!(oob_params["baseline_delete_after_read"], Value::Bool(false));
    let _ = fs::remove_file(&tmp_path);
    let _ = fs::remove_dir_all(&dir);

    // 5. Human output formatting for baseline_diff and kept_levels
    let res = json!({
        "baseline_diff": {
            "enabled": true,
            "summary": {
                "unchanged": 10,
                "changed": 1,
                "added": 2,
                "removed": 3,
                "explicit_deletes": 1
            },
            "changed": [
                {
                    "sync_key": "cw/facade_01",
                    "changed_fields": ["parameters.Mark"],
                    "protected_fields": ["curtain.panels", "workset"]
                }
            ]
        },
        "kept_levels": {
            "enabled": true,
            "compensated_elements": 6,
            "level_deltas": [
                {
                    "level_name": "Level 1",
                    "ir_elevation_mm": 150.0,
                    "revit_elevation_mm": 0.0,
                    "delta_z_mm": 150.0,
                    "is_monitored": true,
                    "compensated_elements": 4
                }
            ]
        }
    });

    let bd_lines = format_baseline_diff_lines(&res);
    assert_eq!(bd_lines.len(), 2);
    assert!(bd_lines[0].contains("=10 unchanged (skipped)"));
    assert!(bd_lines[0].contains("1 explicit delete(s)"));
    assert!(bd_lines[1].contains("cw/facade_01") && bd_lines[1].contains("curtain.panels"));

    let kl_lines = format_kept_levels_lines(&res);
    assert_eq!(kl_lines.len(), 2);
    assert!(kl_lines[0].contains("1 level delta(s), 6 element(s) compensated"));
    assert!(kl_lines[1].contains("Level 1") && kl_lines[1].contains("+150.0 mm") && kl_lines[1].contains("[monitored]"));
}

#[test]
fn arc256_apply_keep_going_flag_normalization_and_grouped_failure_formatting() {
    use crate::cli_args::Commands;
    use clap::Parser;

    // 1. Clap parsing: default keep_going is false; --keep-going sets true; rejected on plan
    let a_def = Cli::try_parse_from(["bimmux", "apply", "batch.ir.json"]).unwrap();
    match a_def.command {
        Commands::Apply { keep_going, .. } => assert!(!keep_going),
        _ => panic!("expected Apply"),
    }
    let a_kg = Cli::try_parse_from(["bimmux", "apply", "batch.ir.json", "--keep-going"]).unwrap();
    match a_kg.command {
        Commands::Apply { keep_going, .. } => assert!(keep_going),
        _ => panic!("expected Apply"),
    }
    assert!(
        Cli::try_parse_from(["bimmux", "plan", "batch.ir.json", "--keep-going"]).is_err(),
        "--keep-going must only be accepted on apply, not plan"
    );

    // 2. Multi-batch normalization merges failed_elements + results[action=failed], sets noop & partial_success
    let mut merged_resp = json!({
        "ok": true,
        "latency_ms": 42.5,
        "result": {
            "document": "SampleModel",
            "keep_going": true,
            "summary": {
                "created": 17,
                "updated": 1,
                "adopted": 0,
                "recreated": 0,
                "deleted": 0,
                "skipped": 2,
                "failed": 2,
                "total": 22
            },
            "failed_elements": [
                {
                    "sync_key": "wall/bad-1",
                    "kind": "wall",
                    "code": "SHORT_CURVE",
                    "message": "Segment shorter than tolerance."
                }
            ],
            "results": [
                { "sync_key": "wall/ok-1", "kind": "wall", "action": "created" },
                {
                    "sync_key": "wall/bad-1",
                    "kind": "wall",
                    "action": "failed",
                    "error_code": "SHORT_CURVE",
                    "error": "Segment shorter than tolerance."
                },
                {
                    "sync_key": "railing/bad-2",
                    "kind": "railing",
                    "action": "failed",
                    "error_code": "REVIT_TRANSACTION_ROLLED_BACK",
                    "error": "Invalid railing path."
                }
            ]
        }
    });
    normalize_apply_failed_elements(&mut merged_resp, true);
    assert_eq!(merged_resp["result"]["partial_success"], true);
    assert_eq!(merged_resp["result"]["summary"]["noop"], 2);
    assert_eq!(merged_resp["result"]["summary"]["failed"], 2);
    let fe = merged_resp["result"]["failed_elements"].as_array().unwrap();
    assert_eq!(fe.len(), 2);
    assert_eq!(fe[0]["sync_key"], "wall/bad-1");
    assert_eq!(fe[0]["code"], "SHORT_CURVE");
    assert_eq!(fe[1]["sync_key"], "railing/bad-2");
    assert_eq!(fe[1]["code"], "REVIT_TRANSACTION_ROLLED_BACK");

    // All-failed batch -> partial_success must be false
    let mut all_failed = json!({
        "ok": true,
        "result": {
            "summary": { "created": 0, "updated": 0, "skipped": 0, "failed": 2, "total": 2 },
            "failed_elements": [
                { "sync_key": "wall/bad-1", "kind": "wall", "code": "SHORT_CURVE", "message": "Too short." },
                { "sync_key": "wall/bad-2", "kind": "wall", "code": "SHORT_CURVE", "message": "Too short." }
            ],
            "results": []
        }
    });
    normalize_apply_failed_elements(&mut all_failed, true);
    assert_eq!(all_failed["result"]["partial_success"], false);

    // 3. Grouped human formatting lists ALL failed sync_keys without truncation
    let many_failed: Vec<Value> = (1..=25)
        .map(|i| {
            json!({
                "sync_key": format!("wall/bad-{i}"),
                "kind": if i % 2 == 0 { "railing" } else { "wall" },
                "code": "SHORT_CURVE",
                "message": format!("Failure reason #{i}")
            })
        })
        .collect();
    let lines_with_hint = format_failed_elements_lines(&Value::Array(many_failed.clone()), true);
    let joined_hint = lines_with_hint.join("\n");
    assert!(joined_hint.contains("Failed elements (25):"));
    assert!(joined_hint.contains("[wall] (13):"));
    assert!(joined_hint.contains("[railing] (12):"));
    assert!(joined_hint.contains("wall/bad-1 [SHORT_CURVE]: Failure reason #1"));
    assert!(joined_hint.contains("wall/bad-25 [SHORT_CURVE]: Failure reason #25"));
    assert!(joined_hint.contains("--keep-going"));

    let lines_no_hint = format_failed_elements_lines(&Value::Array(many_failed), false);
    assert!(!lines_no_hint.join("\n").contains("--keep-going"));

    // 4. Atomic rollback CliError extra formatter
    let rpc_err_with_hint = json!({
        "ok": false,
        "error": {
            "code": "APPLY_ROLLED_BACK",
            "message": "Apply rolled back atomically: 2 element(s) failed (wall/bad-1, railing/bad-2).",
            "hint": "Fix the failed elements and retry, or pass --keep-going to commit valid elements while skipping failures.",
            "context": {
                "atomic_rollback": true,
                "failed_elements": [
                    { "sync_key": "wall/bad-1", "kind": "wall", "code": "SHORT_CURVE", "message": "Too short." },
                    { "sync_key": "railing/bad-2", "kind": "railing", "code": "REVIT_API_ERROR", "message": "Bad path." }
                ]
            }
        }
    });
    let cli_err = CliError::from_rpc(&rpc_err_with_hint);
    assert_eq!(cli_err.exit_code, EXIT_REVIT_API);
    let extra = format_failed_elements_error_extra(&cli_err).expect("extra failed summary");
    assert!(extra.contains("Failed elements (2):"));
    assert!(extra.contains("wall/bad-1 [SHORT_CURVE]: Too short."));
    assert!(extra.contains("railing/bad-2 [REVIT_API_ERROR]: Bad path."));
    // Hint already mentions --keep-going, so extra does not duplicate the hint line
    assert!(!extra.contains("Hint: pass --keep-going"));

    let rpc_err_no_hint = json!({
        "ok": false,
        "error": {
            "code": "REVIT_TRANSACTION_ROLLED_BACK",
            "message": "Revit transaction RolledBack.",
            "context": {
                "failed_elements": [
                    { "sync_key": "wall/bad-1", "kind": "wall", "code": "REVIT_TRANSACTION_ROLLED_BACK", "message": "Overlap." }
                ]
            }
        }
    });
    let cli_err_no_hint = CliError::from_rpc(&rpc_err_no_hint);
    let extra_with_hint = format_failed_elements_error_extra(&cli_err_no_hint).expect("extra with hint");
    assert!(extra_with_hint.contains("Hint: pass --keep-going"));
}
