//! CLI entrypoint for `bimmux metrics` — delegates the pure-Rust metrics engine to
//! `bimmux_workspace::metrics` (shared in-process with `bimmux-cockpit`).

use crate::cli_args::MetricsArgs;
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK};
use crate::ir;
use crate::project::load_dashboard_yaml;
use bimmux_workspace::metrics::{
    compute_metrics_report_scoped, print_metrics_human, resolve_workspace_metrics_config,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

const EXIT_THRESHOLD: u8 = 2;

pub fn run_metrics(args: &MetricsArgs, json_mode: bool) -> Result<u8, CliError> {
    let loaded = ir::load_ir(args.input.as_deref())?;
    let mut ir_doc = loaded.doc;

    let input_path_hint = args.input.as_deref().filter(|p| p.as_os_str() != "-");
    let discover_start = args
        .project
        .as_deref()
        .or(input_path_hint)
        .unwrap_or_else(|| Path::new("."));

    let (classify_rules, mut dash, _, _) =
        resolve_workspace_metrics_config(discover_start, None, None)?;

    for sp in &args.specs {
        let extra = load_dashboard_yaml(sp)?;
        if extra.preset.is_some() {
            dash.preset = extra.preset;
        }
        if extra.story_height_mm.is_some() {
            dash.story_height_mm = extra.story_height_mm;
        }
        for (k, v) in extra.metrics {
            dash.metrics.insert(k, v);
        }
        if !extra.layout.is_empty() {
            dash.layout = extra.layout;
        }
    }

    let preset_name = args
        .preset
        .clone()
        .or_else(|| dash.preset.clone())
        .unwrap_or_else(|| "iso-9836".to_string());
    let story_height_mm = args
        .story_height_mm
        .or(dash.story_height_mm)
        .unwrap_or(3000.0)
        .clamp(1500.0, 12000.0);

    let only_set: HashSet<String> = args
        .only
        .iter()
        .flat_map(|s| s.split(','))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let prev_report = if let Some(ref prev_path) = args.prev {
        let prev_ir = ir::load_ir(Some(prev_path))?;
        Some(compute_metrics_report_scoped(
            &prev_ir.doc,
            &preset_name,
            &classify_rules,
            &dash,
            story_height_mm,
            &only_set,
            None,
            args.exec,
            true,
            input_path_hint,
            args.source_scope.as_deref(),
        )?)
    } else {
        None
    };

    let report = compute_metrics_report_scoped(
        &ir_doc,
        &preset_name,
        &classify_rules,
        &dash,
        story_height_mm,
        &only_set,
        prev_report.as_ref(),
        args.exec,
        args.no_keys,
        input_path_hint,
        args.source_scope.as_deref(),
    )?;

    if let Some(ref rep_path) = args.report {
        if let Some(parent) = rep_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        fs::write(rep_path, serde_json::to_string_pretty(&report).unwrap() + "\n").map_err(
            |e| CliError::new(EXIT_INTERNAL, "METRICS_WRITE_FAILED", e.to_string()),
        )?;
    }

    let exit_code = match args.fail_on.as_deref() {
        Some("fail") if report.summary.fail > 0 => EXIT_THRESHOLD,
        Some("warn") if report.summary.fail > 0 || report.summary.warn > 0 => EXIT_THRESHOLD,
        _ => EXIT_OK,
    };

    if args.filter {
        let diag = json!({
            "filter": "bimmux-metrics",
            "level": if report.summary.fail > 0 { "error" } else if report.summary.warn > 0 { "warning" } else { "info" },
            "code": "BIMMUX_METRICS_SUMMARY",
            "message": format!(
                "Computed {} metrics (preset={}): {} ok, {} warn, {} fail, {} unavailable.",
                report.summary.total,
                report.preset,
                report.summary.ok,
                report.summary.warn,
                report.summary.fail,
                report.summary.unavailable
            ),
            "metrics": serde_json::to_value(&report).unwrap_or(Value::Null),
        });
        if let Some(obj) = ir_doc.as_object_mut() {
            let entry = obj
                .entry("diagnostics".to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = entry.as_array_mut() {
                arr.push(diag);
            }
        }
        let serialized = serde_json::to_string_pretty(&ir_doc).unwrap() + "\n";
        if let Some(ref out_path) = args.out {
            fs::write(out_path, serialized).map_err(|e| {
                CliError::new(EXIT_INTERNAL, "METRICS_WRITE_FAILED", e.to_string())
            })?;
        } else {
            print!("{}", serialized);
        }
        return Ok(exit_code);
    }

    if let Some(ref out_path) = args.out {
        fs::write(out_path, serde_json::to_string_pretty(&report).unwrap() + "\n").map_err(
            |e| CliError::new(EXIT_INTERNAL, "METRICS_WRITE_FAILED", e.to_string()),
        )?;
        if json_mode {
            println!(
                "{}",
                json!({ "ok": exit_code == EXIT_OK, "out": out_path.to_string_lossy(), "summary": report.summary })
            );
        } else {
            eprintln!("Wrote metrics report -> {}", out_path.display());
        }
        return Ok(exit_code);
    }

    if json_mode {
        println!("{}", serde_json::to_string(&report).unwrap());
    } else {
        print_metrics_human(&report);
    }

    Ok(exit_code)
}
