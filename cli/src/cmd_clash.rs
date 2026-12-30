//! Clash CLI subcommand handler supporting:
//! - Full offline Scene/BIM IR clash detection
//! - Cross-model `--set-a` vs `--set-b` clash detection
//! - Live Revit (`--revit`) + linked models + optional 3D screenshot capture
//! - Fast O(M log N) incremental `--base` spawn clash checking
//! - UNIX filter mode (`--filter`) injecting IR v0.2 `annotations[]` & `diagnostics[]` to stdout

use crate::cli_args::{ClashArgs, Cli};
use crate::cmd_sync::{check_rpc_ok, pipe_err};
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use crate::metrics::load_metrics_input;
use crate::{clash, ir, paths, pipe};
use serde::Serialize;
use serde_json::{json, Value};
use std::fs;
use std::time::UNIX_EPOCH;

fn to_json_line<T: Serialize>(value: &T) -> Result<String, CliError> {
    serde_json::to_string(value).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "JSON_SERIALIZE_ERROR",
            format!("Failed serializing clash output to JSON: {}", e),
        )
    })
}

fn ensure_default_rule(cfg: &mut clash::ClashMatrixConfig, c: &ClashArgs) {
    if cfg.rules.is_empty() {
        let mode = c.mode.clone().unwrap_or_else(|| "all".into());
        cfg.rules.push(clash::ClashRule {
            name: "Default All".into(),
            mode,
            tolerance_mm: c.tolerance_mm,
            clearance_mm: c.clearance_mm,
            severity: None,
            set_a: clash::SetFilter::default(),
            set_b: clash::SetFilter::default(),
        });
    }
}

pub fn run_clash(cli: &Cli, c: &ClashArgs, json_mode: bool) -> Result<u8, CliError> {
    if c.incremental && c.base.is_none() {
        return Err(CliError::validation(
            "MISSING_BASE_IR",
            "--incremental requires --base <BASE_IR_PATH>.",
            "Pass --base <frozen_base.ir.json> alongside --incremental (and a candidate IR file or '-' for stdin).",
            None,
        ));
    }

    if c.filter && (c.revit || c.set_a.is_some() || c.set_b.is_some()) {
        return Err(CliError::validation(
            "FILTER_REQUIRES_IR_INPUT",
            "--filter operates on a Scene/BIM IR stream from [FILE | -] (optionally with --base), not --revit or --set-a/--set-b.",
            "Pipe IR into 'bimmux clash --filter -' or pass 'bimmux clash --filter model.ir.json [--base frozen.ir.json]'.",
            None,
        ));
    }

    let mut cfg = if let Some(mat_path) = &c.matrix {
        clash::load_matrix_file(mat_path)?
    } else {
        clash::ClashMatrixConfig {
            cluster_radius_mm: c.cluster_radius_mm,
            ignore_joined: !c.include_joined,
            ignore_hosted: true,
            ignore_construction_joints: !c.no_joint_exclusions,
            rules: Vec::new(),
            ignore_gap_pairs: Vec::new(),
        }
    };
    if c.include_joined {
        cfg.ignore_joined = false;
    }
    if c.no_joint_exclusions {
        cfg.ignore_construction_joints = false;
    }

    let dim_hints = match &c.catalog {
        Some(cat_path) => Some(clash::load_catalog_dimensions(cat_path)?),
        None => None,
    };

    // 1. Incremental mode (--base <frozen.ir.json>)
    if let Some(base_path) = &c.base {
        ensure_default_rule(&mut cfg, c);
        let (base_doc, base_prebuilt) = load_metrics_input(Some(base_path.as_path()), true)?;
        let (mut new_doc, new_prebuilt) = if c.filter {
            (ir::load_ir(c.input.as_deref())?.doc, None)
        } else {
            load_metrics_input(c.input.as_deref(), true)?
        };
        let base_res = clash::bodies_from_ir_with_diagnostics(
            &base_doc,
            "base",
            dim_hints.as_ref(),
            base_prebuilt.as_ref(),
        );
        let new_res = clash::bodies_from_ir_with_diagnostics(
            &new_doc,
            "candidate",
            dim_hints.as_ref(),
            new_prebuilt.as_ref(),
        );
        let mut report = clash::run_incremental_clash(&base_res.bodies, &new_res.bodies, &cfg);
        report.geometry_warnings.extend(base_res.warnings);
        report.geometry_warnings.extend(new_res.warnings);

        if c.bcf.is_some() || c.csv.is_some() || c.html.is_some() {
            let full_view = clash::incremental_to_clash_report(&report, cfg.cluster_radius_mm);
            clash::write_side_artifacts(
                &full_view,
                c.bcf.as_deref(),
                c.csv.as_deref(),
                c.html.as_deref(),
            )?;
        }

        if c.filter {
            let (errors_count, _) =
                clash::annotate_ir_with_incremental_clashes(&mut new_doc, &report);
            println!("{}", to_json_line(&new_doc)?);
            if c.fail_on_clash && errors_count > 0 {
                return Ok(EXIT_VALIDATION_OR_DIFF);
            }
            return Ok(EXIT_OK);
        }

        if json_mode {
            println!("{}", to_json_line(&report)?);
        } else {
            clash::print_incremental_clash_human(&report);
            if let Some(p) = &c.bcf {
                println!("  BCF 2.1 -> {}", p.display());
            }
            if let Some(p) = &c.html {
                println!("  HTML    -> {}", p.display());
            }
            if let Some(p) = &c.csv {
                println!("  CSV     -> {}", p.display());
            }
        }

        if c.fail_on_clash && !report.errors.is_empty() {
            return Ok(EXIT_VALIDATION_OR_DIFF);
        }
        return Ok(EXIT_OK);
    }

    // 2. UNIX filter mode on single IR document (full clash detection)
    if c.filter {
        ensure_default_rule(&mut cfg, c);
        let mut loaded = ir::load_ir(c.input.as_deref())?;
        let res =
            clash::bodies_from_ir_with_diagnostics(&loaded.doc, "ir", dim_hints.as_ref(), None);
        let mut report = clash::run_clash_detection(&res.bodies, &cfg);
        report.geometry_warnings = res.warnings;

        clash::write_side_artifacts(
            &report,
            c.bcf.as_deref(),
            c.csv.as_deref(),
            c.html.as_deref(),
        )?;

        let (errors_count, _) = clash::annotate_ir_with_clashes(&mut loaded.doc, &report);
        println!("{}", to_json_line(&loaded.doc)?);

        if c.fail_on_clash && errors_count > 0 {
            return Ok(EXIT_VALIDATION_OR_DIFF);
        }
        return Ok(EXIT_OK);
    }

    // 3. Standard report mode (live --revit, --set-a/--set-b, or single IR)
    let mut bodies: Vec<clash::ClashBody> = Vec::new();
    let mut geom_warnings: Vec<String> = Vec::new();
    let mut live_pipe_name: Option<String> = None;

    if c.revit {
        let target = pipe::resolve_target(cli.target.as_deref())?;
        live_pipe_name = Some(target.meta.pipe_name.clone());
        let cache_path = std::env::temp_dir().join(format!(
            "bimmux_clash_cache_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        ));
        let cats: Vec<String> = c
            .categories
            .as_deref()
            .map(|s| {
                s.split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let sks: Vec<String> = c
            .sync_keys
            .as_deref()
            .map(|s| {
                s.split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let resp = pipe::call_pipe(
            &target.meta.pipe_name,
            "pull_clash_geometry",
            json!({
                "out_path": cache_path.to_string_lossy(),
                "include_links": !c.no_links,
                "tracked_only": c.tracked_only,
                "categories": cats,
                "sync_keys": sks,
                "expected_doc": cli.doc.as_deref().unwrap_or("")
            }),
            125000,
        )
        .map_err(pipe_err)?;
        check_rpc_ok(&resp)?;

        let revit_bodies = clash::bodies_from_revit_cache(&cache_path)?;
        let _ = fs::remove_file(&cache_path);
        bodies.extend(revit_bodies);
    } else if c.set_a.is_some() || c.set_b.is_some() {
        let pa = c.set_a.as_deref().ok_or_else(|| {
            CliError::validation(
                "MISSING_SET_A",
                "Both --set-a and --set-b must be specified for cross-model clash checking.",
                "Pass --set-a model_a.ir.json --set-b model_b.ir.json",
                None,
            )
        })?;
        let pb = c.set_b.as_deref().ok_or_else(|| {
            CliError::validation(
                "MISSING_SET_B",
                "Both --set-a and --set-b must be specified for cross-model clash checking.",
                "Pass --set-a model_a.ir.json --set-b model_b.ir.json",
                None,
            )
        })?;
        let (doc_a, prebuilt_a) = load_metrics_input(Some(pa), true)?;
        let (doc_b, prebuilt_b) = load_metrics_input(Some(pb), true)?;
        let res_a = clash::bodies_from_ir_with_diagnostics(
            &doc_a,
            "set_a",
            dim_hints.as_ref(),
            prebuilt_a.as_ref(),
        );
        let res_b = clash::bodies_from_ir_with_diagnostics(
            &doc_b,
            "set_b",
            dim_hints.as_ref(),
            prebuilt_b.as_ref(),
        );
        bodies.extend(res_a.bodies);
        bodies.extend(res_b.bodies);
        geom_warnings.extend(res_a.warnings);
        geom_warnings.extend(res_b.warnings);

        if !c.gaps && cfg.rules.is_empty() {
            let mode = c.mode.clone().unwrap_or_else(|| {
                if c.clearance_mm > 0.0 {
                    "all".into()
                } else {
                    "hard".into()
                }
            });
            cfg.rules.push(clash::ClashRule {
                name: "set_a vs set_b".into(),
                mode,
                tolerance_mm: c.tolerance_mm,
                clearance_mm: c.clearance_mm,
                severity: None,
                set_a: clash::SetFilter {
                    sources: vec!["set_a".into()],
                    ..Default::default()
                },
                set_b: clash::SetFilter {
                    sources: vec!["set_b".into()],
                    ..Default::default()
                },
            });
        }
    } else {
        let (doc, prebuilt) = load_metrics_input(c.input.as_deref(), true)?;
        let res = clash::bodies_from_ir_with_diagnostics(
            &doc,
            "ir",
            dim_hints.as_ref(),
            prebuilt.as_ref(),
        );
        bodies.extend(res.bodies);
        geom_warnings.extend(res.warnings);
    }

    if c.gaps {
        if c.min_gap_mm < 0.0 || c.max_gap_mm <= c.min_gap_mm {
            return Err(CliError::validation(
                "INVALID_GAP_RANGE",
                format!(
                    "Invalid gap range: --min-gap-mm ({}) must be >= 0 and < --max-gap-mm ({}).",
                    c.min_gap_mm, c.max_gap_mm
                ),
                "Pass e.g. --gaps --min-gap-mm 2 --max-gap-mm 400.",
                None,
            ));
        }
        let ignore_pairs = match &c.ignore_gaps {
            Some(p) => clash::load_ignore_gap_pairs(p)?,
            None => Vec::new(),
        };
        let opts = clash::GapSearchOptions {
            min_gap_mm: c.min_gap_mm,
            max_gap_mm: c.max_gap_mm,
            ignore_pairs,
        };
        let mut report = clash::run_gap_detection(&bodies, &cfg, &opts);
        report.geometry_warnings = geom_warnings;
        if json_mode {
            println!("{}", to_json_line(&report)?);
        } else {
            clash::print_gap_human(&report);
        }
        if c.fail_on_clash && !report.ok {
            return Ok(EXIT_VALIDATION_OR_DIFF);
        }
        return Ok(EXIT_OK);
    }

    ensure_default_rule(&mut cfg, c);
    let mut report = clash::run_clash_detection(&bodies, &cfg);
    report.geometry_warnings = geom_warnings;

    // Optional native Revit 3D screenshots for top clusters (embedded into BCF 2.1)
    if let (Some(cap_dir), Some(pipe_name)) = (&c.capture_dir, &live_pipe_name) {
        let _ = fs::create_dir_all(cap_dir);
        for cl in report.clusters.iter_mut().take(c.capture_limit) {
            let mut keys: Vec<String> = Vec::new();
            for f in report
                .clashes
                .iter()
                .filter(|x| x.cluster_id == cl.cluster_id)
            {
                if !f.element_a.sync_key.is_empty() && !keys.contains(&f.element_a.sync_key) {
                    keys.push(f.element_a.sync_key.clone());
                }
                if !f.element_b.sync_key.is_empty() && !keys.contains(&f.element_b.sync_key) {
                    keys.push(f.element_b.sync_key.clone());
                }
            }
            if keys.is_empty() {
                continue;
            }
            let png = cap_dir.join(format!("{}.png", cl.cluster_id));
            let resp = pipe::call_pipe(
                pipe_name,
                "capture_views",
                json!({
                    "out_path": paths::abs_path_string(&png),
                    "view_mode": "iso3d",
                    "width_px": 1000,
                    "display_style": "shaded",
                    "detail_level": "fine",
                    "sync_keys": keys,
                    "padding_mm": 1200.0,
                    "section_box": true,
                    "tracked_only_box": false,
                    "expected_doc": cli.doc.as_deref().unwrap_or("")
                }),
                45000,
            );
            if let Ok(r) = resp {
                if r.get("ok").and_then(Value::as_bool) == Some(true) && png.exists() {
                    let s = paths::abs_path_string(&png);
                    cl.snapshot_path = Some(s.clone());
                    for f in report
                        .clashes
                        .iter_mut()
                        .filter(|x| x.cluster_id == cl.cluster_id)
                    {
                        f.snapshot_path = Some(s.clone());
                    }
                }
            }
        }
    }

    clash::write_side_artifacts(
        &report,
        c.bcf.as_deref(),
        c.csv.as_deref(),
        c.html.as_deref(),
    )?;

    if json_mode {
        println!("{}", to_json_line(&report)?);
    } else {
        clash::print_clash_human(&report);
        if let Some(p) = &c.bcf {
            println!("  BCF 2.1 -> {}", p.display());
        }
        if let Some(p) = &c.html {
            println!("  HTML    -> {}", p.display());
        }
        if let Some(p) = &c.csv {
            println!("  CSV     -> {}", p.display());
        }
    }

    if c.fail_on_clash && report.summary.total_clashes > 0 {
        return Ok(EXIT_VALIDATION_OR_DIFF);
    }
    Ok(EXIT_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arc190_cli_clash_gaps_on_synthetic_ifc_matches_ir_and_proxy_ifc_is_not_checked() {
        // 1. Synthetic IFC with IfcWall (Z=[0..2650]) + IfcSlab (Z=[2800..3000]) -> 150 mm gap
        let ifc_with_gap = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('gap_test.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'GapProj',$,$,$,$,(#10),#2);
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
#34=IFCEXTRUDEDAREASOLID(#30,#11,#25,2650.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'ShortWall',$,'Wall 200',#21,#36,'W-01',.STANDARD.);
#50=IFCCARTESIANPOINT((0.,0.,2800.));
#51=IFCAXIS2PLACEMENT3D(#50,$,$);
#52=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,4000.,1000.);
#53=IFCEXTRUDEDAREASOLID(#52,#51,#25,200.);
#54=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#53));
#55=IFCPRODUCTDEFINITIONSHAPE($,$,(#54));
#60=IFCSLAB('0000000000000000000060',$,'UpperSlab',$,'Slab 200',#21,#55,'S-01',.FLOOR.);
#70=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000070',$,$,$,(#40,#60),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp_gap = std::env::temp_dir().join(format!(
            "bimmux_arc190_gap_{}.ifc",
            std::process::id()
        ));
        fs::write(&tmp_gap, ifc_with_gap).unwrap();
        let (doc_ifc, prebuilt_ifc) = load_metrics_input(Some(tmp_gap.as_path()), true).unwrap();
        let _ = fs::remove_file(&tmp_gap);

        let bodies_ifc = clash::bodies_from_ir_with_diagnostics(
            &doc_ifc,
            "ir",
            None,
            prebuilt_ifc.as_ref(),
        )
        .bodies;
        let rep_ifc = clash::run_gap_detection(
            &bodies_ifc,
            &clash::ClashMatrixConfig::default(),
            &clash::GapSearchOptions::default(),
        );

        let ir_equiv = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                { "kind": "level", "sync_key": "lvl/2", "name": "Level 2", "elevation": 3000.0 },
                {
                    "kind": "floor", "sync_key": "slab/L2", "level": "Level 2", "thickness_mm": 200.0,
                    "boundary": [
                        { "type": "line", "start": [0.0, -500.0, 3000.0], "end": [4000.0, -500.0, 3000.0] },
                        { "type": "line", "start": [4000.0, -500.0, 3000.0], "end": [4000.0, 500.0, 3000.0] },
                        { "type": "line", "start": [4000.0, 500.0, 3000.0], "end": [0.0, 500.0, 3000.0] },
                        { "type": "line", "start": [0.0, 500.0, 3000.0], "end": [0.0, -500.0, 3000.0] }
                    ]
                },
                {
                    "kind": "wall", "sync_key": "wall/short", "level": "Level 1",
                    "thickness_mm": 200.0, "height": 2650.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                }
            ]
        });
        let bodies_ir = clash::bodies_from_ir(&ir_equiv, "ir");
        let rep_ir = clash::run_gap_detection(
            &bodies_ir,
            &clash::ClashMatrixConfig::default(),
            &clash::GapSearchOptions::default(),
        );

        assert!(rep_ifc.gaps_checked);
        assert_eq!(rep_ifc.gaps_status, "checked");
        assert_eq!(rep_ifc.gaps.len(), rep_ir.gaps.len());
        assert_eq!(rep_ifc.gaps.len(), 1);
        assert_eq!(rep_ifc.gaps[0].gap_kind, "top_to_slab");
        assert!((rep_ifc.gaps[0].gap_mm - 150.0).abs() < 0.5);

        // 2. Synthetic IFC containing only IfcBuildingElementProxy -> not_checked
        let ifc_proxy_only = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('proxy_only.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'ProxyProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#25=IFCDIRECTION((0.,0.,1.));
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,1000.,1000.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((500.,500.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#25,1000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCBUILDINGELEMENTPROXY('0000000000000000000040',$,'ProxyA',$,$,#21,#36,'P-1',.ELEMENT.);
#50=IFCCARTESIANPOINT((0.,0.,1100.));
#51=IFCAXIS2PLACEMENT3D(#50,$,$);
#53=IFCEXTRUDEDAREASOLID(#30,#51,#25,1000.);
#54=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#53));
#55=IFCPRODUCTDEFINITIONSHAPE($,$,(#54));
#60=IFCBUILDINGELEMENTPROXY('0000000000000000000060',$,'ProxyB',$,$,#21,#55,'P-2',.ELEMENT.);
#70=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000070',$,$,$,(#40,#60),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp_proxy = std::env::temp_dir().join(format!(
            "bimmux_arc190_proxy_{}.ifc",
            std::process::id()
        ));
        fs::write(&tmp_proxy, ifc_proxy_only).unwrap();
        let (doc_proxy, prebuilt_proxy) =
            load_metrics_input(Some(tmp_proxy.as_path()), true).unwrap();
        let _ = fs::remove_file(&tmp_proxy);

        let bodies_proxy = clash::bodies_from_ir_with_diagnostics(
            &doc_proxy,
            "ir",
            None,
            prebuilt_proxy.as_ref(),
        )
        .bodies;
        let rep_proxy = clash::run_gap_detection(
            &bodies_proxy,
            &clash::ClashMatrixConfig::default(),
            &clash::GapSearchOptions::default(),
        );
        assert!(!rep_proxy.gaps_checked);
        assert_eq!(rep_proxy.gaps_status, "not_checked");
        assert_eq!(rep_proxy.gaps_checked_pairs, 0);
        assert!(clash::gaps::format_gap_human(&rep_proxy)
            .to_ascii_lowercase()
            .contains("not checked"));
    }

    #[test]
    fn arc190_cli_gaps_fail_on_clash_returns_exit_2_when_not_checked() {
        use clap::Parser;

        let ifc_proxy_only = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('proxy_exit.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'ProxyProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#25=IFCDIRECTION((0.,0.,1.));
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,1000.,1000.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((500.,500.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#25,1000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCBUILDINGELEMENTPROXY('0000000000000000000040',$,'ProxyA',$,$,#21,#36,'P-1',.ELEMENT.);
#50=IFCCARTESIANPOINT((0.,0.,1100.));
#51=IFCAXIS2PLACEMENT3D(#50,$,$);
#53=IFCEXTRUDEDAREASOLID(#30,#51,#25,1000.);
#54=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#53));
#55=IFCPRODUCTDEFINITIONSHAPE($,$,(#54));
#60=IFCBUILDINGELEMENTPROXY('0000000000000000000060',$,'ProxyB',$,$,#21,#55,'P-2',.ELEMENT.);
#70=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000070',$,$,$,(#40,#60),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp_proxy = std::env::temp_dir().join(format!(
            "bimmux_arc190_proxy_exit_{}.ifc",
            std::process::id()
        ));
        fs::write(&tmp_proxy, ifc_proxy_only).unwrap();
        let path_str = tmp_proxy.to_string_lossy().to_string();

        let cli_fail = Cli::try_parse_from([
            "bimmux",
            "--json",
            "clash",
            &path_str,
            "--gaps",
            "--fail-on-clash",
        ])
        .unwrap();
        let code_fail = match &cli_fail.command {
            crate::cli_args::Commands::Clash(args) => run_clash(&cli_fail, args, true).unwrap(),
            _ => panic!("expected clash command"),
        };
        assert_eq!(
            code_fail, EXIT_VALIDATION_OR_DIFF,
            "--gaps --fail-on-clash must exit 2 when gaps_status is not_checked"
        );

        let cli_no_fail =
            Cli::try_parse_from(["bimmux", "--json", "clash", &path_str, "--gaps"]).unwrap();
        let code_no_fail = match &cli_no_fail.command {
            crate::cli_args::Commands::Clash(args) => run_clash(&cli_no_fail, args, true).unwrap(),
            _ => panic!("expected clash command"),
        };
        let _ = fs::remove_file(&tmp_proxy);
        assert_eq!(
            code_no_fail, EXIT_OK,
            "--gaps without --fail-on-clash must still exit 0"
        );
    }
}
