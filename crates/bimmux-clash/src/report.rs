//! Human reporting, BCF/HTML/CSV side-artifact bridge, and UNIX filter Scene/BIM IR
//! annotation & diagnostic injection (`bimmux clash --filter`).

use super::engine::{cluster_findings, is_blocking_clash};
use super::export as bcf;
use super::types::{ClashFinding, ClashReport, ClashSummary, IncrementalClashReport};
use bimmux_ir::errors::CliError;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

const COLOR_FAIL_RGB: [u8; 3] = [220, 38, 38];
const COLOR_WARN_RGB: [u8; 3] = [234, 179, 8];

/// Write optional disk artifacts (`--bcf`, `--csv`, `--html`) without writing to stdout.
pub fn write_side_artifacts(
    report: &ClashReport,
    bcf_path: Option<&Path>,
    csv_path: Option<&Path>,
    html_path: Option<&Path>,
) -> Result<(), CliError> {
    if let Some(p) = bcf_path {
        bcf::write_bcf_zip(p, report)?;
    }
    if let Some(p) = csv_path {
        bcf::write_csv_report(p, report)?;
    }
    if let Some(p) = html_path {
        bcf::write_html_report(p, report)?;
    }
    Ok(())
}

/// Convert an `IncrementalClashReport` into a standard `ClashReport` so BCF/HTML/CSV
/// side-artifacts can also be emitted in `--base` incremental mode.
pub fn incremental_to_clash_report(
    inc: &IncrementalClashReport,
    cluster_radius_mm: f64,
) -> ClashReport {
    let mut clashes: Vec<ClashFinding> = Vec::with_capacity(inc.errors.len() + inc.warnings.len());
    clashes.extend(inc.errors.iter().cloned());
    clashes.extend(inc.warnings.iter().cloned());
    let clusters = cluster_findings(&mut clashes, cluster_radius_mm.max(100.0));

    let mut by_type: HashMap<String, usize> = HashMap::new();
    let mut by_rule: HashMap<String, usize> = HashMap::new();
    let mut by_severity: HashMap<String, usize> = HashMap::new();
    for f in &clashes {
        *by_type.entry(f.clash_type.clone()).or_insert(0) += 1;
        *by_rule.entry(f.rule.clone()).or_insert(0) += 1;
        *by_severity.entry(f.severity.clone()).or_insert(0) += 1;
    }

    ClashReport {
        ok: inc.ok,
        units: "mm".into(),
        summary: ClashSummary {
            bodies_checked: inc.checked_new + inc.base_bodies,
            broad_phase_pairs: clashes.len(),
            total_clashes: clashes.len(),
            clusters: clusters.len(),
            excluded_joints: inc.excluded_joints,
            by_type,
            by_rule,
            by_severity,
            engine: "parry3d-f64 + rstar + rayon (incremental)".into(),
            elapsed_ms: inc.elapsed_ms,
        },
        clusters,
        clashes,
        geometry_warnings: inc.geometry_warnings.clone(),
    }
}

fn build_element_annotation(f: &ClashFinding, other_sync_key: &str, is_error: bool) -> Value {
    let (status, color) = if is_error {
        ("fail", COLOR_FAIL_RGB)
    } else {
        ("warn", COLOR_WARN_RGB)
    };
    json!({
        "filter": "bimmux-clash",
        "domain": "clash",
        "status": status,
        "metrics": {
            "clash_kind": f.clash_type,
            "penetration_mm": f.penetration_mm,
            "other_sync_key": other_sync_key,
            "distance_mm": f.clearance_mm.unwrap_or(0.0)
        },
        "message": f.message,
        "color_rgb": [color[0], color[1], color[2]]
    })
}

fn inject_annotations_and_summary(
    doc: &mut Value,
    findings_with_severity: &[(&ClashFinding, bool)],
    excluded_joints: usize,
    geometry_warnings: &[String],
) -> (usize, usize) {
    let mut per_key: HashMap<String, Vec<Value>> = HashMap::new();
    let mut errors_count = 0usize;
    let mut warnings_count = 0usize;

    for &(f, is_err) in findings_with_severity {
        if is_err {
            errors_count += 1;
        } else {
            warnings_count += 1;
        }
        let key_a = f.element_a.sync_key.as_str();
        let key_b = f.element_b.sync_key.as_str();
        if !key_a.is_empty() {
            per_key
                .entry(key_a.to_string())
                .or_default()
                .push(build_element_annotation(f, key_b, is_err));
        }
        if !key_b.is_empty() && key_b != key_a {
            per_key
                .entry(key_b.to_string())
                .or_default()
                .push(build_element_annotation(f, key_a, is_err));
        }
    }

    if let Some(elements) = doc.get_mut("elements").and_then(Value::as_array_mut) {
        for el in elements {
            let sync_key = el
                .get("sync_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(new_anns) = per_key.get(&sync_key) {
                if let Some(obj) = el.as_object_mut() {
                    if !obj.get("annotations").map(Value::is_array).unwrap_or(false) {
                        obj.insert("annotations".into(), Value::Array(Vec::new()));
                    }
                    if let Some(arr) = obj.get_mut("annotations").and_then(Value::as_array_mut) {
                        arr.extend(new_anns.iter().cloned());
                    }
                }
            }
        }
    }

    let total = errors_count + warnings_count;
    let level = if errors_count > 0 {
        "error"
    } else if warnings_count > 0 {
        "warn"
    } else {
        "info"
    };
    let message = if total == 0 {
        format!(
            "Clash check passed: 0 clashes ({} joints excluded).",
            excluded_joints
        )
    } else {
        format!(
            "Clash check found {} clash(es): {} error(s), {} warning(s) ({} joints excluded).",
            total, errors_count, warnings_count, excluded_joints
        )
    };
    let diag = json!({
        "filter": "bimmux-clash",
        "level": level,
        "code": "CLASH_SUMMARY",
        "message": message,
        "metrics": {
            "total": total,
            "errors": errors_count,
            "warnings": warnings_count,
            "excluded_joints": excluded_joints
        }
    });

    if let Some(root) = doc.as_object_mut() {
        if !root.get("diagnostics").map(Value::is_array).unwrap_or(false) {
            root.insert("diagnostics".into(), Value::Array(Vec::new()));
        }
        if let Some(arr) = root.get_mut("diagnostics").and_then(Value::as_array_mut) {
            for w in geometry_warnings {
                arr.push(json!({
                    "filter": "bimmux-clash",
                    "level": "warn",
                    "code": "CLASH_MISSING_GEOMETRY",
                    "message": w
                }));
            }
            arr.push(diag);
        }
    }

    (errors_count, warnings_count)
}

/// Inject valid `scene-ir.v0.2.json` `annotations[]` onto clashing elements and append
/// a `CLASH_SUMMARY` entry to `doc["diagnostics"]` for a full `ClashReport`.
/// Returns `(errors_count, warnings_count)`.
pub fn annotate_ir_with_clashes(doc: &mut Value, report: &ClashReport) -> (usize, usize) {
    let items: Vec<(&ClashFinding, bool)> = report
        .clashes
        .iter()
        .map(|f| (f, is_blocking_clash(f)))
        .collect();
    inject_annotations_and_summary(
        doc,
        &items,
        report.summary.excluded_joints,
        &report.geometry_warnings,
    )
}

/// Inject valid `scene-ir.v0.2.json` `annotations[]` onto clashing elements and append
/// a `CLASH_SUMMARY` entry to `doc["diagnostics"]` for an `IncrementalClashReport`.
/// Returns `(errors_count, warnings_count)`.
pub fn annotate_ir_with_incremental_clashes(
    doc: &mut Value,
    report: &IncrementalClashReport,
) -> (usize, usize) {
    let mut items: Vec<(&ClashFinding, bool)> =
        Vec::with_capacity(report.errors.len() + report.warnings.len());
    for f in &report.errors {
        items.push((f, true));
    }
    for f in &report.warnings {
        items.push((f, false));
    }
    inject_annotations_and_summary(doc, &items, report.excluded_joints, &report.geometry_warnings)
}

pub fn print_clash_human(report: &ClashReport) {
    let s = &report.summary;
    let joint_note = if s.excluded_joints > 0 {
        format!(", {} joints excluded", s.excluded_joints)
    } else {
        String::new()
    };
    println!(
        "Clash Check [{}] ({:.2} ms): {} bodies, {} pairs -> {} clashes in {} clusters{}",
        s.engine,
        s.elapsed_ms,
        s.bodies_checked,
        s.broad_phase_pairs,
        s.total_clashes,
        s.clusters,
        joint_note
    );
    if !s.by_type.is_empty() {
        println!("  By type    : {:?}", s.by_type);
    }
    for f in report.clashes.iter().take(20) {
        let metric = if let Some(c) = f.clearance_mm {
            if f.clash_type == "clearance" {
                format!("clearance={:.1}mm", c)
            } else {
                format!("pen={:.1}mm", f.penetration_mm)
            }
        } else {
            format!("pen={:.1}mm", f.penetration_mm)
        };
        println!(
            "  [{} {} {}] {} ({}) <-> {} ({}) @ [{:.0}, {:.0}, {:.0}] ({})",
            f.id,
            f.cluster_id,
            f.clash_type.to_uppercase(),
            f.element_a.name,
            f.element_a.kind,
            f.element_b.name,
            f.element_b.kind,
            f.location_mm[0],
            f.location_mm[1],
            f.location_mm[2],
            metric
        );
    }
    if report.clashes.len() > 20 {
        println!(
            "  ... and {} more clashes (use --json, --html, or --bcf)",
            report.clashes.len() - 20
        );
    }
    for w in report.geometry_warnings.iter().take(10) {
        println!("  [WARN] {}", w);
    }
    if report.geometry_warnings.len() > 10 {
        println!(
            "  ... and {} more geometry warnings",
            report.geometry_warnings.len() - 10
        );
    }
}

pub fn print_incremental_clash_human(report: &IncrementalClashReport) {
    println!(
        "Incremental Clash [{}] ({:.2} ms): {} new vs {} base -> {} errors, {} warnings, {} joints excluded",
        report.status.to_uppercase(),
        report.elapsed_ms,
        report.checked_new,
        report.base_bodies,
        report.errors.len(),
        report.warnings.len(),
        report.excluded_joints
    );
    let print_list = |label: &str, items: &[ClashFinding]| {
        for f in items.iter().take(10) {
            let metric = if f.clash_type == "clearance" {
                format!("clearance={:.1}mm", f.clearance_mm.unwrap_or(0.0))
            } else {
                format!("pen={:.1}mm", f.penetration_mm)
            };
            println!(
                "  [{} {} {}] {} ({}) <-> {} ({}) @ [{:.0}, {:.0}, {:.0}] ({})",
                label,
                f.id,
                f.clash_type.to_uppercase(),
                f.element_a.name,
                f.element_a.kind,
                f.element_b.name,
                f.element_b.kind,
                f.location_mm[0],
                f.location_mm[1],
                f.location_mm[2],
                metric
            );
        }
        if items.len() > 10 {
            println!(
                "  ... and {} more {} (use --json for full output)",
                items.len() - 10,
                label.to_lowercase()
            );
        }
    };
    if !report.errors.is_empty() {
        print_list("ERR", &report.errors);
    }
    if !report.warnings.is_empty() {
        print_list("WARN", &report.warnings);
    }
    for w in report.geometry_warnings.iter().take(10) {
        println!("  [WARN] {}", w);
    }
    if report.geometry_warnings.len() > 10 {
        println!(
            "  ... and {} more geometry warnings",
            report.geometry_warnings.len() - 10
        );
    }
}
