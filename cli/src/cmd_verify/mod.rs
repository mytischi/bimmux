//! ARC-141: Read-only verification of Scene/BIM IR against live Revit geometry (`bimmux verify`).
//!
//! Reuses `pull_clash_geometry` (read-only, safe under `bimmux guard lock`) to pull world-space
//! triangulated geometry, analytical solid volumes, materials, and base points from Revit, and
//! compares each IR element by `sync_key` against expected geometry built with `bimmux-geom`.

mod compare;
mod curtain;
mod drawing_qa;
mod expected_geom;
mod joined_walls;
mod normalize;
#[cfg(test)]
mod tests;

pub use compare::verify_ir_against_revit;
pub use drawing_qa::{
    attach_drawing_qa, drawing_qa_exit_code, extract_expected_tags_from_ir,
    format_drawing_qa_human, resolve_drawing_qa_origin,
};
#[allow(unused_imports)]
pub use drawing_qa::parse_drawing_qa_result;

use self::drawing_qa::call_live_drawing_qa;
use crate::cli_args::{Cli, VerifyArgs};
use crate::cmd_sync::{check_rpc_ok, pipe_err};
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use crate::{family_map, ir, pipe};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

pub const DEFAULT_BBOX_TOL_MM: f64 = 1.0;
pub const DEFAULT_VOLUME_TOL_PCT: f64 = 0.5;

#[derive(Debug, Clone)]
pub struct VerifyOptions {
    pub bbox_tol_mm: f64,
    pub volume_tol_pct: f64,
    pub check_materials: bool,
}

impl Default for VerifyOptions {
    fn default() -> Self {
        Self {
            bbox_tol_mm: DEFAULT_BBOX_TOL_MM,
            volume_tol_pct: DEFAULT_VOLUME_TOL_PCT,
            check_materials: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct BasePointMm {
    #[serde(default)]
    pub x_mm: f64,
    #[serde(default)]
    pub y_mm: f64,
    #[serde(default)]
    pub z_mm: f64,
    #[serde(default)]
    pub angle_deg: f64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RevitVerifySnapshot {
    #[serde(default)]
    pub document: String,
    #[serde(default)]
    pub project_base_point: Option<BasePointMm>,
    #[serde(default)]
    pub survey_point: Option<BasePointMm>,
    #[serde(default)]
    pub elements: Vec<RevitElementSnapshot>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct CurtainTypeInfoSnapshot {
    #[serde(default)]
    pub type_name: String,
    #[serde(default)]
    pub panel_type: Option<String>,
    #[serde(default)]
    pub panel_thickness_mm: Option<f64>,
    #[serde(default)]
    pub v_interior_mullion: Option<String>,
    #[serde(default)]
    pub v_border1_mullion: Option<String>,
    #[serde(default)]
    pub v_border2_mullion: Option<String>,
    #[serde(default)]
    pub h_interior_mullion: Option<String>,
    #[serde(default)]
    pub h_border1_mullion: Option<String>,
    #[serde(default)]
    pub h_border2_mullion: Option<String>,
    #[serde(default)]
    pub has_part_counts: bool,
    #[serde(default)]
    pub mullion_counts_by_type: HashMap<String, usize>,
    #[serde(default)]
    pub panel_counts_by_type: HashMap<String, usize>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RevitElementSnapshot {
    #[serde(default)]
    pub sync_key: String,
    #[serde(default)]
    pub element_id: i64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub family_name: String,
    #[serde(default)]
    pub type_name: String,
    #[serde(default)]
    pub has_geometry: bool,
    #[serde(default)]
    pub is_curtain_wall: bool,
    #[serde(default)]
    pub room_bounding: Option<bool>,
    #[serde(default)]
    pub curtain_type_info: Option<CurtainTypeInfoSnapshot>,
    #[serde(default)]
    pub solid_volume_mm3: Option<f64>,
    #[serde(default)]
    pub computed_volume_mm3: Option<f64>,
    #[serde(default)]
    pub materials: Vec<String>,
    #[serde(default)]
    pub joined_ids: Vec<String>,
    #[serde(default)]
    pub vertices: Vec<f64>,
    #[serde(default)]
    pub indices: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyTolerances {
    pub bbox_mm: f64,
    pub volume_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifySummary {
    pub matched_ok: usize,
    pub matched_via_wall_joins: usize,
    pub differing: usize,
    pub missing_in_revit: usize,
    pub no_body: usize,
    pub skipped: usize,
    pub volume_compared: usize,
    pub volume_skipped: usize,
    pub materials_compared: usize,
    pub materials_mismatch: usize,
    pub room_bounding_compared: usize,
    pub room_bounding_mismatch: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DifferingElement {
    pub sync_key: String,
    pub kind: String,
    pub revit_id: i64,
    pub reasons: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox_diff_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ir_bbox_mm: Option<[f64; 6]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revit_bbox_mm: Option<[f64; 6]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ir_volume_mm3: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ir_union_volume_mm3: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revit_volume_mm3: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_diff_pct: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ir_materials: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub revit_materials: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_materials: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ir_room_bounding: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revit_room_bounding: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub curtain_type_mismatches: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissingInRevit {
    pub sync_key: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkippedElement {
    pub sync_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revit_id: Option<i64>,
    pub kind: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DrawingsVerifyStatus {
    pub views: usize,
    pub items: usize,
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DrawingQaSummary {
    #[serde(default)]
    pub errors: usize,
    #[serde(default)]
    pub warnings: usize,
    #[serde(default)]
    pub sheets_checked: usize,
    #[serde(default)]
    pub views_checked: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DrawingQaReport {
    pub ok: bool,
    pub performed: bool,
    pub passed: bool,
    pub document: String,
    pub summary: DrawingQaSummary,
    #[serde(default)]
    pub findings: Vec<Value>,
    #[serde(default)]
    pub door_hinges: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct VerifyWarning {
    pub code: String,
    pub severity: String,
    pub sync_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_category: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub performed: bool,
    pub passed: bool,
    pub document: String,
    pub origin: String,
    pub project_base_point_mm: [f64; 3],
    pub tolerances: VerifyTolerances,
    pub summary: VerifySummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drawings: Option<DrawingsVerifyStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drawing_qa: Option<DrawingQaReport>,
    pub differing: Vec<DifferingElement>,
    pub missing_in_revit: Vec<MissingInRevit>,
    pub skipped: Vec<SkippedElement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<VerifyWarning>,
}

pub fn run_verify(cli: &Cli, args: &VerifyArgs, json_mode: bool) -> Result<u8, CliError> {
    if args.bbox_tol_mm < 0.0 || !args.bbox_tol_mm.is_finite() {
        return Err(CliError::validation(
            "INVALID_TOLERANCE",
            "--bbox-tol-mm must be a non-negative finite number.",
            "Pass e.g. --bbox-tol-mm 1.0.",
            None,
        ));
    }
    if args.volume_tol_pct < 0.0 || !args.volume_tol_pct.is_finite() {
        return Err(CliError::validation(
            "INVALID_TOLERANCE",
            "--volume-tol-pct must be a non-negative finite number.",
            "Pass e.g. --volume-tol-pct 0.5.",
            None,
        ));
    }

    let timeout_ms = args.timeout_ms.max(1000);

    // Standalone live Revit 2D drawing QA (`bimmux verify --drawings`) when no IR input is passed.
    if args.drawings && args.input.is_none() {
        let origin = resolve_drawing_qa_origin(args.origin.as_deref(), None)?;
        let target = pipe::resolve_target(cli.target.as_deref())?;
        let qa_report = call_live_drawing_qa(
            &target.meta.pipe_name,
            cli.doc.as_deref().unwrap_or(""),
            &origin,
            None,
            timeout_ms,
        )?;
        if json_mode {
            let encoded = serde_json::to_string(&qa_report).map_err(|e| {
                CliError::new(
                    EXIT_INTERNAL,
                    "SERIALIZE_ERROR",
                    format!("Failed serializing drawing_qa report: {}", e),
                )
            })?;
            println!("{}", encoded);
        } else {
            print!("{}", format_drawing_qa_human(&qa_report));
        }
        return Ok(drawing_qa_exit_code(&qa_report));
    }

    if let Some(ref origin) = args.origin {
        let _ = resolve_drawing_qa_origin(Some(origin.as_str()), None)?;
    }

    let mut loaded = ir::load_ir(args.input.as_deref())?;
    let hint_dir = if loaded.base_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&loaded.base_dir))
    };
    let resolved_map =
        family_map::resolve_family_map_cascade(&args.maps, hint_dir.as_deref(), args.no_auto_map)?;
    if !resolved_map.is_empty() && loaded.doc.get("family_definitions").is_some() {
        family_map::apply_family_map_to_ir(&mut loaded.doc, &resolved_map);
        ir::validate_and_enrich_ir(&mut loaded.doc)?;
    }

    let target = pipe::resolve_target(cli.target.as_deref())?;
    let cache_path = std::env::temp_dir().join(format!(
        "bimmux_verify_cache_{}_{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));

    let ir_sync_keys: Vec<String> = loaded
        .doc
        .get("elements")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.get("sync_key").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let resp = pipe::call_pipe(
        &target.meta.pipe_name,
        "pull_clash_geometry",
        json!({
            "out_path": cache_path.to_string_lossy(),
            "include_links": false,
            "tracked_only": true,
            "verify_mode": true,
            "sync_keys": ir_sync_keys,
            "timeout_ms": timeout_ms,
            "expected_doc": cli.doc.as_deref().unwrap_or("")
        }),
        timeout_ms.saturating_add(5000),
    )
    .map_err(pipe_err)?;
    check_rpc_ok(&resp)?;

    let raw_bytes = fs::read(&cache_path).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "IO_ERROR",
            format!(
                "Failed reading Revit verify snapshot '{}': {}",
                cache_path.display(),
                e
            ),
        )
    });
    let _ = fs::remove_file(&cache_path);
    let raw_bytes = raw_bytes?;

    let snapshot: RevitVerifySnapshot = serde_json::from_slice(&raw_bytes).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "SNAPSHOT_PARSE_ERROR",
            format!("Failed parsing Revit geometry snapshot: {}", e),
        )
    })?;

    let opts = VerifyOptions {
        bbox_tol_mm: args.bbox_tol_mm,
        volume_tol_pct: args.volume_tol_pct,
        check_materials: !args.no_materials,
    };

    let mut report = verify_ir_against_revit(&loaded.doc, &snapshot, &opts);

    if args.drawings {
        let origin = resolve_drawing_qa_origin(args.origin.as_deref(), Some(&loaded.doc))?;
        let expected_tags = extract_expected_tags_from_ir(&loaded.doc);
        let qa_report = call_live_drawing_qa(
            &target.meta.pipe_name,
            cli.doc.as_deref().unwrap_or(""),
            &origin,
            Some(&expected_tags),
            timeout_ms,
        )?;
        attach_drawing_qa(&mut report, qa_report);
    }

    if json_mode {
        let encoded = serde_json::to_string(&report).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "SERIALIZE_ERROR",
                format!("Failed serializing verify report: {}", e),
            )
        })?;
        println!("{}", encoded);
    } else {
        print_verify_human(&report);
    }

    if report.passed {
        Ok(EXIT_OK)
    } else {
        Ok(EXIT_VALIDATION_OR_DIFF)
    }
}

pub fn print_verify_human(report: &VerifyReport) {
    let status = if report.passed { "PASSED" } else { "FAILED" };
    println!(
        "VERIFY {} on '{}' (origin: {}, tol: bbox <= {:.2} mm, vol <= {:.2}%)",
        status,
        report.document,
        report.origin,
        report.tolerances.bbox_mm,
        report.tolerances.volume_pct
    );
    if report
        .project_base_point_mm
        .iter()
        .any(|v| v.abs() > 1e-3)
    {
        println!(
            "  project_base_point_mm=[{:.1}, {:.1}, {:.1}]",
            report.project_base_point_mm[0],
            report.project_base_point_mm[1],
            report.project_base_point_mm[2]
        );
    }
    let join_note = if report.summary.matched_via_wall_joins > 0 {
        format!(" ({} via wall_joins)", report.summary.matched_via_wall_joins)
    } else {
        String::new()
    };
    println!(
        "  matched_ok={}{}, differing={}, missing_in_revit={}, no_body={}, skipped={}, volume_compared={}, volume_skipped={}, materials_compared={}, materials_mismatch={}, room_bounding_compared={}, room_bounding_mismatch={}",
        report.summary.matched_ok,
        join_note,
        report.summary.differing,
        report.summary.missing_in_revit,
        report.summary.no_body,
        report.summary.skipped,
        report.summary.volume_compared,
        report.summary.volume_skipped,
        report.summary.materials_compared,
        report.summary.materials_mismatch,
        report.summary.room_bounding_compared,
        report.summary.room_bounding_mismatch
    );
    if !report.missing_in_revit.is_empty() {
        println!("  missing in Revit ({}):", report.missing_in_revit.len());
        for m in &report.missing_in_revit {
            println!("    - sync_key={} kind={}", m.sync_key, m.kind);
        }
    }
    if !report.differing.is_empty() {
        println!("  differing elements ({}):", report.differing.len());
        for d in &report.differing {
            let mut details = Vec::new();
            if let Some(bd) = d.bbox_diff_mm {
                details.push(format!("bbox_diff={:.2} mm", bd));
            }
            if let Some(vp) = d.volume_diff_pct {
                details.push(format!("vol_diff={:.2}%", vp));
            }
            if !d.missing_materials.is_empty() {
                details.push(format!("missing_mats={:?}", d.missing_materials));
            }
            if let (Some(exp_rb), Some(act_rb)) = (d.ir_room_bounding, d.revit_room_bounding) {
                if exp_rb != act_rb {
                    details.push(format!("room_bounding: expected={}, actual={}", exp_rb, act_rb));
                }
            }
            if !d.curtain_type_mismatches.is_empty() {
                details.push(format!("curtain_type={:?}", d.curtain_type_mismatches));
            }
            let detail_str = if details.is_empty() {
                String::new()
            } else {
                format!(" {}", details.join(", "))
            };
            println!(
                "    - sync_key={} revit_id={} kind={} [{}]{}",
                d.sync_key,
                d.revit_id,
                d.kind,
                d.reasons.join("+"),
                detail_str
            );
        }
    }
    if !report.skipped.is_empty() {
        println!("  skipped elements ({}):", report.skipped.len());
        for s in &report.skipped {
            let id_part = s
                .revit_id
                .map(|id| format!(" revit_id={}", id))
                .unwrap_or_default();
            println!(
                "    - sync_key={}{} kind={}: {}",
                s.sync_key, id_part, s.kind, s.reason
            );
        }
    }
    if !report.warnings.is_empty() {
        println!("  warnings ({}):", report.warnings.len());
        for w in &report.warnings {
            println!("    - [{}] {} ({}): {}", w.severity, w.code, w.sync_key, w.message);
            if let Some(ref rec) = w.recommendation {
                println!("      recommendation: {}", rec);
            }
        }
    }
    if let Some(ref drw) = report.drawings {
        println!(
            "  drawings: views={}, items={}, status={}",
            drw.views, drw.items, drw.status
        );
    }
    if let Some(ref qa) = report.drawing_qa {
        print!("{}", format_drawing_qa_human(qa));
    }
}

