//! CLI entrypoint for `bimmux metrics` — delegates the pure-Rust metrics engine to
//! `bimmux_workspace::metrics` (shared in-process with `bimmux-cockpit`).

use crate::cli_args::MetricsArgs;
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK};
use crate::ir;
use crate::project::load_dashboard_yaml;
use bimmux_workspace::config::discover_workspace;
use bimmux_workspace::metrics::{
    build_source_facts, compute_metrics_report_resolved, print_metrics_human,
    resolve_dashboard_layers, resolve_workspace_metrics_config,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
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

    let ws = discover_workspace(discover_start)?;
    let (classify_rules, mut dash, _, _) =
        resolve_workspace_metrics_config(discover_start, None, None)?;

    let mut base_dashboard_path = ws.as_ref().and_then(|w| w.dashboard_path.clone());
    let project_path = ws.as_ref().and_then(|w| w.project_path.clone());

    for sp in &args.specs {
        let extra = load_dashboard_yaml(sp)?;
        if extra.title.is_some() {
            dash.title = extra.title;
        }
        if extra.preset.is_some() {
            dash.preset = extra.preset;
        }
        if extra.story_height_mm.is_some() {
            dash.story_height_mm = extra.story_height_mm;
        }
        if !extra.extends.is_empty() {
            let sp_dir = sp.parent();
            for ext in extra.extends {
                if let Some(dir) = sp_dir.filter(|_| ext.starts_with("./") || ext.starts_with("../")) {
                    let abs = dir.join(&ext);
                    dash.extends.push(abs.to_string_lossy().to_string());
                } else {
                    dash.extends.push(ext);
                }
            }
        }
        for h in extra.hide {
            if !dash.hide.contains(&h) {
                dash.hide.push(h);
            }
        }
        for id in extra.order {
            if !dash.order.contains(&id) {
                dash.order.push(id);
            }
        }
        for (k, v) in extra.metrics {
            dash.metrics.insert(k, v);
        }
        if !extra.layout.is_empty() {
            dash.layout = extra.layout;
        }
        if base_dashboard_path.is_none() {
            base_dashboard_path = Some(sp.clone());
        }
    }

    let resolved = resolve_dashboard_layers(
        args.preset.as_deref(),
        &dash,
        base_dashboard_path.as_deref(),
        project_path.as_deref(),
        args.story_height_mm,
    )?;

    let only_set: HashSet<String> = args
        .only
        .iter()
        .flat_map(|s| s.split(','))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let prev_report = if let Some(ref prev_path) = args.prev {
        let prev_ir = ir::load_ir(Some(prev_path))?;
        let prev_bytes = serde_json::to_vec(&prev_ir.doc).unwrap_or_default();
        let prev_sha = format!("{:x}", Sha256::digest(&prev_bytes));
        let prev_facts = build_source_facts(
            &prev_ir.doc,
            &classify_rules,
            resolved.story_height_mm,
            args.source_scope.as_deref(),
            None,
            None,
        );
        Some(compute_metrics_report_resolved(
            &[&prev_facts],
            &resolved,
            &only_set,
            None,
            args.exec,
            true,
            input_path_hint,
            prev_sha,
            Some(&prev_ir.doc),
        )?)
    } else {
        None
    };

    let ir_bytes = serde_json::to_vec(&ir_doc).unwrap_or_default();
    let ir_sha = format!("{:x}", Sha256::digest(&ir_bytes));
    let facts = build_source_facts(
        &ir_doc,
        &classify_rules,
        resolved.story_height_mm,
        args.source_scope.as_deref(),
        None,
        None,
    );
    let report = compute_metrics_report_resolved(
        &[&facts],
        &resolved,
        &only_set,
        prev_report.as_ref(),
        args.exec,
        args.no_keys,
        input_path_hint,
        ir_sha,
        Some(&ir_doc),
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
