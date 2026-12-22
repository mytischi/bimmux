//! Clash CLI subcommand handler supporting:
//! - Full offline Scene/BIM IR clash detection
//! - Cross-model `--set-a` vs `--set-b` clash detection
//! - Live Revit (`--revit`) + linked models + optional 3D screenshot capture
//! - Fast O(M log N) incremental `--base` spawn clash checking
//! - UNIX filter mode (`--filter`) injecting IR v0.2 `annotations[]` & `diagnostics[]` to stdout

use crate::cli_args::{ClashArgs, Cli};
use crate::cmd_sync::{check_rpc_ok, pipe_err};
use crate::errors::{CliError, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use crate::{clash, ir, paths, pipe};
use serde_json::{json, Value};
use std::fs;
use std::time::UNIX_EPOCH;

fn ensure_default_rule(cfg: &mut clash::ClashMatrixConfig, c: &ClashArgs) {
    if cfg.rules.is_empty() {
        let mode = c.mode.clone().unwrap_or_else(|| "all".into());
        cfg.rules.push(clash::ClashRule {
            name: "Default All".into(),
            mode,
            tolerance_mm: c.tolerance_mm,
            clearance_mm: c.clearance_mm,
            severity: None,
            exclude: false,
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
        let base_loaded = ir::load_ir(Some(base_path.as_path()))?;
        let mut new_loaded = ir::load_ir(c.input.as_deref())?;
        let base_res =
            clash::bodies_from_ir_with_diagnostics(&base_loaded.doc, "base", dim_hints.as_ref(), None);
        let new_res = clash::bodies_from_ir_with_diagnostics(
            &new_loaded.doc,
            "candidate",
            dim_hints.as_ref(),
            None,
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
                clash::annotate_ir_with_incremental_clashes(&mut new_loaded.doc, &report);
            println!("{}", serde_json::to_string(&new_loaded.doc).unwrap());
            if c.fail_on_clash && errors_count > 0 {
                return Ok(EXIT_VALIDATION_OR_DIFF);
            }
            return Ok(EXIT_OK);
        }

        if json_mode {
            println!("{}", serde_json::to_string(&report).unwrap());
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
        println!("{}", serde_json::to_string(&loaded.doc).unwrap());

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
        let loaded_a = ir::load_ir(Some(pa))?;
        let loaded_b = ir::load_ir(Some(pb))?;
        let res_a =
            clash::bodies_from_ir_with_diagnostics(&loaded_a.doc, "set_a", dim_hints.as_ref(), None);
        let res_b =
            clash::bodies_from_ir_with_diagnostics(&loaded_b.doc, "set_b", dim_hints.as_ref(), None);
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
                exclude: false,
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
        let loaded = ir::load_ir(c.input.as_deref())?;
        let res =
            clash::bodies_from_ir_with_diagnostics(&loaded.doc, "ir", dim_hints.as_ref(), None);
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
            println!("{}", serde_json::to_string(&report).unwrap());
        } else {
            clash::print_gap_human(&report);
        }
        if c.fail_on_clash && report.summary.total_gaps > 0 {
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
        println!("{}", serde_json::to_string(&report).unwrap());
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
