//! CLI entrypoint for `bimmux metrics` — delegates the pure-Rust metrics engine to
//! `bimmux_workspace::metrics` (shared in-process with `bimmux-cockpit`).

use crate::cli_args::MetricsArgs;
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK};
use crate::ir;
use crate::plugin::read_bimcraft_via_plugin;
use crate::project::load_dashboard_yaml;
use bimmux_geom::PrebuiltMeshMap;
use bimmux_import::{build_ir_from_file, ImportFileOptions};
use bimmux_workspace::config::discover_workspace;
use bimmux_workspace::metrics::{
    build_source_facts_with_prebuilt, compute_metrics_report_resolved, print_metrics_human,
    resolve_dashboard_layers, resolve_workspace_metrics_config,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

const EXIT_THRESHOLD: u8 = 2;

/// Load Scene/BIM IR directly from `.ir.json` / stdin, OR automatically ingest `.ifc`, `.bimc`,
/// `.obj`, `.stl`, `.glb`, `.gltf` without requiring a manual `bimmux-import read | ...` pipe.
pub(crate) fn load_metrics_input(
    path: Option<&Path>,
    prebuilt_only: bool,
) -> Result<(Value, Option<PrebuiltMeshMap>), CliError> {
    if let Some(p) = path.filter(|p| p.as_os_str() != "-") {
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(ext.as_str(), "bimc" | "bimcraft") {
            let doc = read_bimcraft_via_plugin(p)?;
            return Ok((doc, None));
        }
        if matches!(ext.as_str(), "ifc" | "obj" | "stl" | "glb" | "gltf") {
            if !p.exists() {
                return Err(CliError::validation(
                    "INPUT_NOT_FOUND",
                    format!("Model file not found: '{}'.", p.display()),
                    "Check the input file path.",
                    None,
                ));
            }
            let mut opts = ImportFileOptions::for_cockpit(
                p.to_path_buf(),
                std::env::temp_dir().join("bimmux_cli_metrics_blobs"),
            );
            opts.prebuilt_meshes_only = prebuilt_only;
            let imported = build_ir_from_file(&opts).map_err(|e| {
                CliError::new(
                    EXIT_INTERNAL,
                    "MODEL_IMPORT_FAILED",
                    format!("Failed importing '{}': {}", p.display(), e),
                )
            })?;
            return Ok((imported.ir_doc, imported.prebuilt_meshes));
        }
    }
    let loaded = ir::load_ir(path)?;
    Ok((loaded.doc, None))
}

pub fn run_metrics(args: &MetricsArgs, json_mode: bool) -> Result<u8, CliError> {
    let (mut ir_doc, prebuilt) = load_metrics_input(args.input.as_deref(), !args.filter)?;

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
        let (prev_doc, prev_prebuilt) = load_metrics_input(Some(prev_path), true)?;
        let prev_bytes = serde_json::to_vec(&prev_doc).unwrap_or_default();
        let prev_sha = format!("{:x}", Sha256::digest(&prev_bytes));
        let prev_facts = build_source_facts_with_prebuilt(
            &prev_doc,
            &classify_rules,
            resolved.story_height_mm,
            args.source_scope.as_deref(),
            None,
            None,
            prev_prebuilt.as_ref(),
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
            Some(&prev_doc),
        )?)
    } else {
        None
    };

    let ir_bytes = serde_json::to_vec(&ir_doc).unwrap_or_default();
    let ir_sha = format!("{:x}", Sha256::digest(&ir_bytes));
    let facts = build_source_facts_with_prebuilt(
        &ir_doc,
        &classify_rules,
        resolved.story_height_mm,
        args.source_scope.as_deref(),
        None,
        None,
        prebuilt.as_ref(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use bimmux_workspace::config::{default_international_classify_rules, DashboardConfig};

    #[test]
    fn arc153_load_metrics_input_reads_ifc_directly_and_computes_metrics() {
        let ifc = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');
FILE_NAME('direct_metrics.ifc','2026-01-01T00:00:00',(''),(''),'','','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'TestProj',$,$,$,$,(#2),#3);
#2=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.0E-5,#4,$);
#3=IFCUNITASSIGNMENT((#5,#6,#7));
#4=IFCAXIS2PLACEMENT3D(#8,$,$);
#5=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);
#6=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);
#7=IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);
#8=IFCCARTESIANPOINT((0.,0.,0.));
#9=IFCSITE('0000000000000000000002',$,'Site',$,$,#10,$,$,.ELEMENT.,$,$,$,$,$);
#10=IFCLOCALPLACEMENT($,#4);
#11=IFCBUILDING('0000000000000000000003',$,'Bldg',$,$,#12,$,$,.ELEMENT.,$,$,$);
#12=IFCLOCALPLACEMENT(#10,#4);
#13=IFCBUILDINGSTOREY('0000000000000000000004',$,'Level 1',$,$,#14,$,$,.ELEMENT.,0.);
#14=IFCLOCALPLACEMENT(#12,#4);
#15=IFCRELAGGREGATES('0000000000000000000005',$,$,$,#1,(#9));
#16=IFCRELAGGREGATES('0000000000000000000006',$,$,$,#9,(#11));
#17=IFCRELAGGREGATES('0000000000000000000007',$,$,$,#11,(#13));
#20=IFCCARTESIANPOINT((5.,4.,0.));
#21=IFCAXIS2PLACEMENT2D(#20,$);
#22=IFCRECTANGLEPROFILEDEF(.AREA.,$,#21,10.,8.);
#23=IFCDIRECTION((0.,0.,1.));
#24=IFCEXTRUDEDAREASOLID(#22,#4,#23,0.2);
#25=IFCSHAPEREPRESENTATION(#2,'Body','SweptSolid',(#24));
#26=IFCPRODUCTDEFINITIONSHAPE($,$,(#25));
#27=IFCLOCALPLACEMENT(#14,#4);
#28=IFCSLAB('0000000000000000000008',$,'Slab 1',$,'Concrete 200',#27,#26,$,.FLOOR.);
#29=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000009',$,$,$,(#28),#13);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join(format!(
            "bimmux_arc153_direct_ifc_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&tmp);
        let ifc_path = tmp.join("direct_metrics.ifc");
        fs::write(&ifc_path, ifc).unwrap();

        let (ir_doc, prebuilt) = load_metrics_input(Some(&ifc_path), true).unwrap();
        let rules = default_international_classify_rules();
        let dash = DashboardConfig::default();
        let resolved = resolve_dashboard_layers(Some("iso-9836"), &dash, None, None, None).unwrap();
        let facts = build_source_facts_with_prebuilt(
            &ir_doc,
            &rules,
            resolved.story_height_mm,
            None,
            None,
            None,
            prebuilt.as_ref(),
        );
        let report = compute_metrics_report_resolved(
            &[&facts],
            &resolved,
            &HashSet::new(),
            None,
            false,
            true,
            Some(&ifc_path),
            "test-sha".to_string(),
            Some(&ir_doc),
        )
        .unwrap();
        let gfa = report.metrics.iter().find(|m| m.id == "gfa").unwrap();
        assert!(
            (gfa.value.unwrap() - 80.0).abs() < 0.2,
            "expected direct IFC GFA ~80 m2, got {:?}",
            gfa.value
        );

        // Must not create sidecar .bimmux/blobs next to the IFC file
        assert!(!tmp.join(".bimmux").exists());
        let _ = fs::remove_dir_all(&tmp);
    }
}
