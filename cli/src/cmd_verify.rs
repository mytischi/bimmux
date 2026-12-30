//! ARC-141: Read-only verification of Scene/BIM IR against live Revit geometry (`bimmux verify`).
//!
//! Reuses `pull_clash_geometry` (read-only, safe under `bimmux guard lock`) to pull world-space
//! triangulated geometry, analytical solid volumes, materials, and base points from Revit, and
//! compares each IR element by `sync_key` against expected geometry built with `bimmux-geom`.

use crate::cli_args::{Cli, VerifyArgs};
use crate::cmd_sync::{check_rpc_ok, pipe_err};
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use crate::{family_map, ir, pipe};
use bimmux_geom::railings::{build_railing_mesh_v03, resolve_railing_spec};
use bimmux_geom::{
    box_prism_along_segment, build_family_instance_v03_parts, build_plain_wall_meshes,
    build_property_line_mesh, build_ramp_mesh, build_stair_mesh, build_toposolid_mesh,
    classify_family_tier, column_prism, curtain_expected_part_counts, curtain_parts,
    extract_curve_loop_xy, extruded_polygon_prism_with_holes, is_round_column, mesh_is_closed,
    mesh_signed_volume, oriented_prism_along_segment_3d, parse_curve_endpoints, parse_pt3,
    resolve_beam_dims_mm, resolve_column_dims_mm, resolve_constrained_height_mm,
    resolve_element_mesh, resolve_slab_thickness_with_source, resolve_wall_thickness_with_source,
    subtract_mesh, wall_curve_mesh, wall_joined_peers, CurtainCatalog, HostWallInfo, IrV03Context,
    RawMesh,
};
use bimmux_ir::defaults::geometry_defaults;
use bimmux_ir::expr::eval_visible_cond;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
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
}

pub fn resolve_drawing_qa_origin(
    cli_origin: Option<&str>,
    ir: Option<&Value>,
) -> Result<String, CliError> {
    let raw = cli_origin
        .or_else(|| {
            ir.and_then(|doc| doc.get("coord_system"))
                .and_then(|cs| cs.get("origin"))
                .and_then(Value::as_str)
        })
        .unwrap_or("project_base")
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "project_base" | "internal" | "survey" => Ok(raw),
        _ => Err(CliError::validation(
            "INVALID_ORIGIN",
            format!(
                "--origin must be one of 'project_base', 'internal', or 'survey' (got '{}').",
                raw
            ),
            "Pass --origin project_base, --origin internal, or --origin survey.",
            None,
        )),
    }
}

pub fn extract_expected_tags_from_ir(ir: &Value) -> Map<String, Value> {
    let mut expected = Map::new();
    let Some(items) = ir
        .get("drawings")
        .and_then(|d| d.get("items"))
        .and_then(Value::as_array)
    else {
        return expected;
    };
    for item in items {
        if item.get("kind").and_then(Value::as_str) != Some("tag") {
            continue;
        }
        let Some(sync_key) = item
            .get("sync_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(measured) = item
            .get("measured_text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        expected.insert(sync_key.to_string(), Value::String(measured.to_string()));
    }
    expected
}

pub fn parse_drawing_qa_result(result: &Value) -> Result<DrawingQaReport, CliError> {
    let obj = result.as_object().ok_or_else(|| {
        CliError::new(
            EXIT_INTERNAL,
            "DRAWING_QA_PARSE_ERROR",
            "Revit drawing_qa RPC returned a non-object result payload.",
        )
    })?;

    let document = obj
        .get("document")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let findings = obj
        .get("findings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let door_hinges = obj
        .get("door_hinges")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut error_findings = 0usize;
    let mut warning_findings = 0usize;
    for finding in &findings {
        let sev = finding
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or("warning")
            .trim();
        if sev.eq_ignore_ascii_case("error") {
            error_findings += 1;
        } else {
            warning_findings += 1;
        }
    }

    let summary_obj = obj.get("summary").and_then(Value::as_object);
    let summary_errors = summary_obj
        .and_then(|s| s.get("errors"))
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(0);
    let summary_warnings = summary_obj
        .and_then(|s| s.get("warnings"))
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(0);
    let sheets_checked = summary_obj
        .and_then(|s| s.get("sheets_checked"))
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(0);
    let views_checked = summary_obj
        .and_then(|s| s.get("views_checked"))
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(0);

    let errors = summary_errors.max(error_findings);
    let warnings = summary_warnings.max(warning_findings);
    let raw_passed = obj
        .get("passed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let passed = raw_passed && errors == 0;

    Ok(DrawingQaReport {
        ok: true,
        performed: true,
        passed,
        document,
        summary: DrawingQaSummary {
            errors,
            warnings,
            sheets_checked,
            views_checked,
        },
        findings,
        door_hinges,
    })
}

pub fn drawing_qa_exit_code(report: &DrawingQaReport) -> u8 {
    if report.passed && report.summary.errors == 0 {
        EXIT_OK
    } else {
        EXIT_VALIDATION_OR_DIFF
    }
}

pub fn attach_drawing_qa(report: &mut VerifyReport, qa: DrawingQaReport) {
    let qa_passed = drawing_qa_exit_code(&qa) == EXIT_OK;
    if let Some(ref mut drw) = report.drawings {
        drw.status = if qa_passed { "passed" } else { "failed" }.to_string();
    }
    report.passed = report.passed && qa_passed;
    report.drawing_qa = Some(qa);
}

pub fn format_drawing_qa_human(report: &DrawingQaReport) -> String {
    let mut out = String::new();
    let status = if drawing_qa_exit_code(report) == EXIT_OK {
        "PASSED"
    } else {
        "FAILED"
    };
    let doc_label = if report.document.is_empty() {
        "<unnamed>"
    } else {
        report.document.as_str()
    };
    let _ = writeln!(
        out,
        "DRAWING QA {} on '{}' (sheets={}, views={}, errors={}, warnings={}, door_hinges={})",
        status,
        doc_label,
        report.summary.sheets_checked,
        report.summary.views_checked,
        report.summary.errors,
        report.summary.warnings,
        report.door_hinges.len()
    );
    if !report.findings.is_empty() {
        let _ = writeln!(out, "  findings ({}):", report.findings.len());
        for f in &report.findings {
            let sev = f
                .get("severity")
                .and_then(Value::as_str)
                .unwrap_or("warning")
                .to_ascii_uppercase();
            let rule = f.get("rule").and_then(Value::as_str).unwrap_or("?");
            let code = f.get("code").and_then(Value::as_str).unwrap_or("FINDING");
            let msg = f.get("message").and_then(Value::as_str).unwrap_or("");
            let mut loc_parts: Vec<String> = Vec::new();
            if let Some(sn) = f
                .get("sheet_number")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                loc_parts.push(format!("sheet={}", sn));
            }
            if let Some(vn) = f
                .get("view_name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                loc_parts.push(format!("view={}", vn));
            }
            if let Some(sk) = f
                .get("sync_key")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                loc_parts.push(format!("key={}", sk));
            }
            if loc_parts.is_empty() {
                let _ = writeln!(out, "    - [{}] {} {}: {}", sev, rule, code, msg);
            } else {
                let _ = writeln!(
                    out,
                    "    - [{}] {} {} ({}): {}",
                    sev,
                    rule,
                    code,
                    loc_parts.join(", "),
                    msg
                );
            }
        }
    }
    if !report.door_hinges.is_empty() {
        let resolved = report
            .door_hinges
            .iter()
            .filter(|d| {
                d.get("hinge_xy_mm")
                    .map(|v| !v.is_null())
                    .unwrap_or(false)
            })
            .count();
        let _ = writeln!(
            out,
            "  door_hinges: {} checked ({} resolved)",
            report.door_hinges.len(),
            resolved
        );
    }
    out
}

fn call_live_drawing_qa(
    pipe_name: &str,
    expected_doc: &str,
    origin: &str,
    expected_tags: Option<&Map<String, Value>>,
    timeout_ms: u64,
) -> Result<DrawingQaReport, CliError> {
    let mut params = Map::new();
    params.insert("timeout_ms".to_string(), json!(timeout_ms));
    params.insert("expected_doc".to_string(), json!(expected_doc));
    params.insert("origin".to_string(), json!(origin));
    if let Some(tags) = expected_tags {
        if !tags.is_empty() {
            params.insert("expected_tags".to_string(), Value::Object(tags.clone()));
        }
    }
    let resp = pipe::call_pipe(
        pipe_name,
        "drawing_qa",
        Value::Object(params),
        timeout_ms.saturating_add(5000),
    )
    .map_err(pipe_err)?;
    check_rpc_ok(&resp)?;
    parse_drawing_qa_result(&resp["result"])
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

// ------------------------------------------------------------------
// Pure comparison engine (unit-tested without Revit)
// ------------------------------------------------------------------

struct CoordFrame {
    origin: String,
    pbp: [f64; 3],
    origin_base: [f64; 3],
    offset_mm: [f64; 3],
    cos_r: f64,
    sin_r: f64,
}

impl CoordFrame {
    fn from_ir_and_snapshot(ir: &Value, snapshot: &RevitVerifySnapshot, scale: f64) -> Self {
        let pbp = snapshot
            .project_base_point
            .as_ref()
            .map(|p| [p.x_mm, p.y_mm, p.z_mm])
            .unwrap_or([0.0; 3]);
        let sp = snapshot
            .survey_point
            .as_ref()
            .map(|p| [p.x_mm, p.y_mm, p.z_mm])
            .unwrap_or([0.0; 3]);

        let cs = ir.get("coord_system");
        let origin = cs
            .and_then(|c| c.get("origin"))
            .and_then(Value::as_str)
            .unwrap_or("project_base")
            .trim()
            .to_lowercase();

        let origin_base = match origin.as_str() {
            "internal" => [0.0; 3],
            "survey" => sp,
            _ => pbp,
        };

        let offset_mm = cs
            .and_then(|c| c.get("offset"))
            .and_then(Value::as_array)
            .filter(|a| a.len() == 3)
            .map(|a| {
                [
                    a[0].as_f64().unwrap_or(0.0) * scale,
                    a[1].as_f64().unwrap_or(0.0) * scale,
                    a[2].as_f64().unwrap_or(0.0) * scale,
                ]
            })
            .unwrap_or([0.0; 3]);

        let rot_deg = cs
            .and_then(|c| c.get("rotation_deg"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let (sin_r, cos_r) = rot_deg.to_radians().sin_cos();

        Self {
            origin,
            pbp,
            origin_base,
            offset_mm,
            cos_r,
            sin_r,
        }
    }

    /// Transform an IR coordinate point (in mm) into Revit Project Coordinates (mm relative to Project Base Point).
    fn ir_to_project(&self, p: [f64; 3]) -> [f64; 3] {
        let rx = p[0] * self.cos_r - p[1] * self.sin_r;
        let ry = p[0] * self.sin_r + p[1] * self.cos_r;
        [
            rx + self.origin_base[0] + self.offset_mm[0] - self.pbp[0],
            ry + self.origin_base[1] + self.offset_mm[1] - self.pbp[1],
            p[2] + self.origin_base[2] + self.offset_mm[2] - self.pbp[2],
        ]
    }

    /// Transform a Revit internal coordinate point (in mm) into Revit Project Coordinates.
    fn revit_internal_to_project(&self, p: [f64; 3]) -> [f64; 3] {
        [p[0] - self.pbp[0], p[1] - self.pbp[1], p[2] - self.pbp[2]]
    }

    fn transform_ir_mesh(&self, mesh: RawMesh) -> RawMesh {
        let verts = mesh.0.into_iter().map(|p| self.ir_to_project(p)).collect();
        (verts, mesh.1)
    }
}

const CURTAIN_PANEL_THICKNESS_TOL_MM: f64 = 1.0;

#[derive(Debug, Clone, Default)]
struct ExpectedCurtainTypeSpec {
    has_mullions_spec: bool,
    v_interior_mullion: Option<String>,
    v_border1_mullion: Option<String>,
    v_border2_mullion: Option<String>,
    h_interior_mullion: Option<String>,
    h_border1_mullion: Option<String>,
    h_border2_mullion: Option<String>,
    panel_type: Option<String>,
    panel_thickness_mm: Option<f64>,
}

fn clean_opt_name(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("<none>") || s.eq_ignore_ascii_case("none") {
        None
    } else {
        Some(s.to_string())
    }
}

fn collect_expected_curtain_type_specs(ir: &Value) -> HashMap<String, ExpectedCurtainTypeSpec> {
    let mut specs = HashMap::new();
    let Some(sys_types) = ir.get("system_types").and_then(Value::as_array) else {
        return specs;
    };

    let mut panel_thickness_by_name: HashMap<String, f64> = HashMap::new();
    for st in sys_types {
        if st
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k.trim().eq_ignore_ascii_case("curtain_panel"))
        {
            if let (Some(name), Some(thick)) = (
                st.get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                st.get("thickness_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite()),
            ) {
                panel_thickness_by_name.insert(name.to_lowercase(), thick);
            }
        }
    }

    for st in sys_types {
        let kind = st
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if kind != "wall" && kind != "curtain_wall" {
            continue;
        }
        let Some(name) = st
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(curtain) = st.get("curtain").and_then(Value::as_object) else {
            continue;
        };

        let mullions = curtain.get("mullions").and_then(Value::as_object);
        let read_mullion = |key: &str| -> Option<String> {
            mullions
                .and_then(|m| m.get(key))
                .and_then(Value::as_str)
                .and_then(|s| clean_opt_name(Some(s)))
        };
        let panel_type = curtain
            .get("panel")
            .and_then(Value::as_str)
            .and_then(|s| clean_opt_name(Some(s)));
        let panel_thickness_mm = curtain
            .get("panel_thickness_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .or_else(|| {
                panel_type
                    .as_deref()
                    .and_then(|p| panel_thickness_by_name.get(&p.to_lowercase()).copied())
            });

        let has_mullions_spec = mullions.is_some();
        if !has_mullions_spec && panel_type.is_none() && panel_thickness_mm.is_none() {
            continue;
        }

        specs.insert(
            name.to_lowercase(),
            ExpectedCurtainTypeSpec {
                has_mullions_spec,
                v_interior_mullion: read_mullion("vertical"),
                v_border1_mullion: read_mullion("left"),
                v_border2_mullion: read_mullion("right"),
                h_interior_mullion: read_mullion("horizontal"),
                h_border1_mullion: read_mullion("bottom"),
                h_border2_mullion: read_mullion("top"),
                panel_type,
                panel_thickness_mm,
            },
        );
    }

    specs
}

fn is_empty_panel_alias(name: &str) -> bool {
    let t = name.trim();
    t.eq_ignore_ascii_case("empty")
        || t.eq_ignore_ascii_case("empty system panel: empty")
        || t.eq_ignore_ascii_case("empty panel")
}

fn curtain_type_names_match(expected: &str, actual: &str) -> bool {
    if expected.eq_ignore_ascii_case(actual) {
        return true;
    }
    if is_empty_panel_alias(expected) && is_empty_panel_alias(actual) {
        return true;
    }
    if let Some((_, suffix)) = expected.split_once(':') {
        if suffix.trim().eq_ignore_ascii_case(actual) {
            return true;
        }
    }
    if let Some((_, suffix)) = actual.split_once(':') {
        if expected.eq_ignore_ascii_case(suffix.trim()) {
            return true;
        }
    }
    false
}

fn compare_curtain_type_composition(
    expected: &ExpectedCurtainTypeSpec,
    actual: &CurtainTypeInfoSnapshot,
) -> Vec<String> {
    let mut mismatches = Vec::new();

    if expected.has_mullions_spec {
        let slots = [
            (
                "v_interior_mullion",
                expected.v_interior_mullion.as_deref(),
                actual.v_interior_mullion.as_deref(),
            ),
            (
                "v_border1_mullion",
                expected.v_border1_mullion.as_deref(),
                actual.v_border1_mullion.as_deref(),
            ),
            (
                "v_border2_mullion",
                expected.v_border2_mullion.as_deref(),
                actual.v_border2_mullion.as_deref(),
            ),
            (
                "h_interior_mullion",
                expected.h_interior_mullion.as_deref(),
                actual.h_interior_mullion.as_deref(),
            ),
            (
                "h_border1_mullion",
                expected.h_border1_mullion.as_deref(),
                actual.h_border1_mullion.as_deref(),
            ),
            (
                "h_border2_mullion",
                expected.h_border2_mullion.as_deref(),
                actual.h_border2_mullion.as_deref(),
            ),
        ];

        for (slot, exp_raw, act_raw) in slots {
            let exp = clean_opt_name(exp_raw);
            let act = clean_opt_name(act_raw);
            match (exp.as_deref(), act.as_deref()) {
                (Some(e), Some(a)) => {
                    if !curtain_type_names_match(e, a) {
                        mismatches.push(format!("{slot}: expected '{e}', got '{a}'"));
                    }
                }
                (Some(e), None) => {
                    mismatches.push(format!("{slot}: expected '{e}', got <none>"));
                }
                (None, Some(a)) => {
                    mismatches.push(format!("{slot}: expected <none>, got '{a}'"));
                }
                (None, None) => {}
            }
        }
    }

    if let Some(exp_panel) = expected.panel_type.as_deref() {
        let act_panel = clean_opt_name(actual.panel_type.as_deref());
        match act_panel.as_deref() {
            Some(a) if curtain_type_names_match(exp_panel, a) => {}
            Some(a) => {
                mismatches.push(format!("panel_type: expected '{exp_panel}', got '{a}'"));
            }
            None => {
                mismatches.push(format!("panel_type: expected '{exp_panel}', got <none>"));
            }
        }
    }

    if let (Some(exp_th), Some(act_th)) = (expected.panel_thickness_mm, actual.panel_thickness_mm) {
        if exp_th.is_finite()
            && act_th.is_finite()
            && (act_th - exp_th).abs() > CURTAIN_PANEL_THICKNESS_TOL_MM
        {
            mismatches.push(format!(
                "panel_thickness_mm: expected {exp_th:.1} mm, got {act_th:.1} mm"
            ));
        }
    }

    mismatches
}

fn compare_curtain_part_count_map(
    label: &str,
    expected: &BTreeMap<String, usize>,
    actual: &HashMap<String, usize>,
    mismatches: &mut Vec<String>,
) {
    let mut matched_actual: HashSet<String> = HashSet::new();
    for (exp_name, &exp_count) in expected {
        let mut act_count = 0usize;
        for (act_name, &cnt) in actual {
            if curtain_type_names_match(exp_name, act_name) {
                act_count += cnt;
                matched_actual.insert(act_name.clone());
            }
        }
        if act_count != exp_count {
            mismatches.push(format!(
                "{label}['{exp_name}']: expected {exp_count}, got {act_count}"
            ));
        }
    }
    let mut unexpected: Vec<(&String, &usize)> = actual
        .iter()
        .filter(|(k, &cnt)| cnt > 0 && !matched_actual.contains(*k))
        .collect();
    unexpected.sort_by(|a, b| a.0.cmp(b.0));
    for (act_name, &act_count) in unexpected {
        mismatches.push(format!(
            "{label}['{act_name}']: expected 0, got {act_count}"
        ));
    }
}

fn check_element_curtain_type_mismatches(
    el: &Value,
    kind: &str,
    rel: &RevitElementSnapshot,
    curtain_specs: &HashMap<String, ExpectedCurtainTypeSpec>,
    curtain_catalog: &CurtainCatalog,
) -> Vec<String> {
    if kind != "wall" && kind != "curtain_wall" {
        return Vec::new();
    }
    let Some(ref info) = rel.curtain_type_info else {
        return Vec::new();
    };
    let mut mismatches = Vec::new();
    if let Some(type_name) = el
        .get("type_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(expected) = curtain_specs.get(&type_name.to_lowercase()) {
            mismatches.extend(compare_curtain_type_composition(expected, info));
        }
    }

    if info.has_part_counts
        || !info.mullion_counts_by_type.is_empty()
        || !info.panel_counts_by_type.is_empty()
    {
        if let Some(expected_counts) = curtain_expected_part_counts(el, curtain_catalog) {
            if expected_counts.check_mullions {
                compare_curtain_part_count_map(
                    "mullion_count",
                    &expected_counts.mullions_by_type,
                    &info.mullion_counts_by_type,
                    &mut mismatches,
                );
            }
            if expected_counts.check_panels {
                compare_curtain_part_count_map(
                    "panel_count",
                    &expected_counts.panels_by_type,
                    &info.panel_counts_by_type,
                    &mut mismatches,
                );
            }
        }
    }

    mismatches
}

enum ExpectedGeom {
    NonSolid,
    OpeningOnlyFamily,
    LibraryUnknown(&'static str),
    Comparable {
        parts: Vec<RawMesh>,
        override_volume_mm3: Option<f64>,
        expected_materials: Vec<String>,
    },
}

fn supports_room_bounding_kind(kind: &str) -> bool {
    matches!(kind, "wall" | "floor" | "ceiling" | "roof" | "column")
}

fn check_room_bounding_mismatch(
    el: &Value,
    kind: &str,
    rel: &RevitElementSnapshot,
    compared: &mut usize,
    mismatch: &mut usize,
) -> Option<(bool, bool)> {
    if !supports_room_bounding_kind(kind) {
        return None;
    }
    let actual_rb = rel.room_bounding?;
    *compared += 1;
    let expected_rb = el
        .get("room_bounding")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if expected_rb != actual_rb {
        *mismatch += 1;
        Some((expected_rb, actual_rb))
    } else {
        None
    }
}

/// Pure function comparing a Scene/BIM IR document against a Revit geometry snapshot.
pub fn verify_ir_against_revit(
    ir: &Value,
    snapshot: &RevitVerifySnapshot,
    opts: &VerifyOptions,
) -> VerifyReport {
    let scale = match ir.get("units").and_then(Value::as_str).unwrap_or("mm") {
        "m" => 1000.0,
        _ => 1.0,
    };
    let frame = CoordFrame::from_ir_and_snapshot(ir, snapshot, scale);

    let elements = ir
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Build level map (in IR coordinates, mm)
    let mut level_z: HashMap<String, f64> = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            let elev = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(name) = el.get("name").and_then(Value::as_str) {
                level_z.insert(name.to_lowercase(), elev);
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                level_z.insert(sk.to_lowercase(), elev);
            }
        }
    }

    let norm_ir = normalize_ir_for_geom(ir, scale, &level_z);
    let v03_ctx = IrV03Context::from_doc(&norm_ir, scale, &level_z);
    let slab_top_z_by_key = collect_slab_top_z_by_key(elements, scale, &level_z, &v03_ctx);
    let expected_curtain_types = collect_expected_curtain_type_specs(ir);

    // Collect hosted slab openings
    let mut slab_openings_by_host: HashMap<String, Vec<Vec<[f64; 2]>>> = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) != Some("opening") {
            continue;
        }
        let (Some(host_sk), Some(bnd)) = (
            el.get("host_sync_key").and_then(Value::as_str),
            el.get("boundary").and_then(Value::as_array),
        ) else {
            continue;
        };
        let host_low = host_sk.trim().to_lowercase();
        if !v03_ctx.host_walls.contains_key(&host_low) {
            let (pts_xy, _) = extract_curve_loop_xy(bnd, scale);
            if pts_xy.len() >= 3 {
                slab_openings_by_host
                    .entry(host_low)
                    .or_default()
                    .push(pts_xy);
            }
        }
    }

    // Index Revit snapshot elements by sync_key
    let mut revit_by_key: HashMap<&str, &RevitElementSnapshot> = HashMap::new();
    for rel in &snapshot.elements {
        if !rel.sync_key.is_empty() {
            revit_by_key.insert(rel.sync_key.as_str(), rel);
        }
    }

    let mut matched_ok = 0usize;
    let mut matched_via_wall_joins = 0usize;
    let mut no_body = 0usize;
    let mut volume_compared = 0usize;
    let mut volume_skipped = 0usize;
    let mut materials_compared = 0usize;
    let mut materials_mismatch = 0usize;
    let mut room_bounding_compared = 0usize;
    let mut room_bounding_mismatch = 0usize;

    let mut differing: Vec<DifferingElement> = Vec::new();
    let mut missing_in_revit: Vec<MissingInRevit> = Vec::new();
    let mut skipped: Vec<SkippedElement> = Vec::new();

    // Per-wall records for straight plain walls with `join_ends: true` so joined corners
    // (mitre in IR vs butt joint in Revit) and mid-span X crossings can be verified by group.
    let mut joined_wall_records: HashMap<String, JoinedWallRecord<'_>> = HashMap::new();

    for (idx, el) in elements.iter().enumerate() {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("el_{}", idx));

        let revit_el = revit_by_key.get(sync_key.as_str()).copied();

        let expected = build_expected_element(
            el,
            &sync_key,
            &kind,
            scale,
            &level_z,
            &v03_ctx,
            &slab_openings_by_host,
            &slab_top_z_by_key,
        );

        match expected {
            ExpectedGeom::NonSolid => {
                // Levels, grids, rooms, areas, and openings are tracked in Revit; verify presence
                // even though they have no 3D solid body to compare.
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };
                skipped.push(SkippedElement {
                    sync_key,
                    revit_id: Some(rel.element_id),
                    kind,
                    reason: "non_solid_kind".to_string(),
                });
                continue;
            }
            ExpectedGeom::OpeningOnlyFamily => {
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };
                skipped.push(SkippedElement {
                    sync_key,
                    revit_id: Some(rel.element_id),
                    kind,
                    reason: "opening_only_family".to_string(),
                });
                continue;
            }
            ExpectedGeom::LibraryUnknown(reason) => {
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };
                let rb_mismatch = check_room_bounding_mismatch(
                    el,
                    &kind,
                    rel,
                    &mut room_bounding_compared,
                    &mut room_bounding_mismatch,
                );
                if !revit_has_body(rel) {
                    no_body += 1;
                    let mut reasons = vec!["no_body".to_string()];
                    if rb_mismatch.is_some() {
                        reasons.push("room_bounding".to_string());
                    }
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: None,
                        ir_bbox_mm: None,
                        revit_bbox_mm: None,
                        ir_volume_mm3: None,
                        ir_union_volume_mm3: None,
                        revit_volume_mm3: None,
                        volume_diff_pct: None,
                        ir_materials: Vec::new(),
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                        ir_room_bounding: rb_mismatch.map(|(exp, _)| exp),
                        revit_room_bounding: rb_mismatch.map(|(_, act)| act),
                        curtain_type_mismatches: Vec::new(),
                    });
                    continue;
                }
                let curtain_type_mismatches = check_element_curtain_type_mismatches(
                    el,
                    &kind,
                    rel,
                    &expected_curtain_types,
                    &v03_ctx.curtain,
                );
                if rb_mismatch.is_some() || !curtain_type_mismatches.is_empty() {
                    let mut reasons = Vec::new();
                    if rb_mismatch.is_some() {
                        reasons.push("room_bounding".to_string());
                    }
                    if !curtain_type_mismatches.is_empty() {
                        reasons.push("curtain_type".to_string());
                    }
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: None,
                        ir_bbox_mm: None,
                        revit_bbox_mm: None,
                        ir_volume_mm3: None,
                        ir_union_volume_mm3: None,
                        revit_volume_mm3: None,
                        volume_diff_pct: None,
                        ir_materials: Vec::new(),
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                        ir_room_bounding: rb_mismatch.map(|(exp, _)| exp),
                        revit_room_bounding: rb_mismatch.map(|(_, act)| act),
                        curtain_type_mismatches,
                    });
                    continue;
                }
                skipped.push(SkippedElement {
                    sync_key,
                    revit_id: Some(rel.element_id),
                    kind,
                    reason: reason.to_string(),
                });
                continue;
            }
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3,
                expected_materials,
            } => {
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };

                let rb_mismatch = check_room_bounding_mismatch(
                    el,
                    &kind,
                    rel,
                    &mut room_bounding_compared,
                    &mut room_bounding_mismatch,
                );

                let transformed_parts: Vec<RawMesh> = parts
                    .into_iter()
                    .map(|m| frame.transform_ir_mesh(m))
                    .filter(|m| !m.0.is_empty() && !m.1.is_empty())
                    .collect();

                if transformed_parts.is_empty() {
                    if let Some((exp_rb, act_rb)) = rb_mismatch {
                        differing.push(DifferingElement {
                            sync_key,
                            kind,
                            revit_id: rel.element_id,
                            reasons: vec!["room_bounding".to_string()],
                            bbox_diff_mm: None,
                            ir_bbox_mm: None,
                            revit_bbox_mm: None,
                            ir_volume_mm3: None,
                            ir_union_volume_mm3: None,
                            revit_volume_mm3: None,
                            volume_diff_pct: None,
                            ir_materials: expected_materials,
                            revit_materials: rel.materials.clone(),
                            missing_materials: Vec::new(),
                            ir_room_bounding: Some(exp_rb),
                            revit_room_bounding: Some(act_rb),
                            curtain_type_mismatches: Vec::new(),
                        });
                    } else {
                        skipped.push(SkippedElement {
                            sync_key,
                            revit_id: Some(rel.element_id),
                            kind,
                            reason: "no_ir_mesh".to_string(),
                        });
                    }
                    continue;
                }

                if !revit_has_body(rel) {
                    no_body += 1;
                    let ir_bbox = parts_bbox(&transformed_parts).map(round_bbox);
                    let (ir_sum_vol, ir_union_vol) =
                        compute_expected_volumes(&transformed_parts, override_volume_mm3);
                    let mut reasons = vec!["no_body".to_string()];
                    if rb_mismatch.is_some() {
                        reasons.push("room_bounding".to_string());
                    }
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: None,
                        ir_bbox_mm: ir_bbox,
                        revit_bbox_mm: None,
                        ir_volume_mm3: ir_sum_vol.map(round2),
                        ir_union_volume_mm3: ir_union_vol.map(round2),
                        revit_volume_mm3: Some(0.0),
                        volume_diff_pct: None,
                        ir_materials: expected_materials,
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                        ir_room_bounding: rb_mismatch.map(|(exp, _)| exp),
                        revit_room_bounding: rb_mismatch.map(|(_, act)| act),
                        curtain_type_mismatches: Vec::new(),
                    });
                    continue;
                }

                let Some(ir_bbox) = parts_bbox(&transformed_parts) else {
                    if let Some((exp_rb, act_rb)) = rb_mismatch {
                        differing.push(DifferingElement {
                            sync_key,
                            kind,
                            revit_id: rel.element_id,
                            reasons: vec!["room_bounding".to_string()],
                            bbox_diff_mm: None,
                            ir_bbox_mm: None,
                            revit_bbox_mm: None,
                            ir_volume_mm3: None,
                            ir_union_volume_mm3: None,
                            revit_volume_mm3: None,
                            volume_diff_pct: None,
                            ir_materials: expected_materials,
                            revit_materials: rel.materials.clone(),
                            missing_materials: Vec::new(),
                            ir_room_bounding: Some(exp_rb),
                            revit_room_bounding: Some(act_rb),
                            curtain_type_mismatches: Vec::new(),
                        });
                    } else {
                        skipped.push(SkippedElement {
                            sync_key,
                            revit_id: Some(rel.element_id),
                            kind,
                            reason: "no_ir_mesh".to_string(),
                        });
                    }
                    continue;
                };

                let Some(revit_bbox) = revit_project_bbox(rel, &frame) else {
                    no_body += 1;
                    let mut reasons = vec!["no_body".to_string()];
                    if rb_mismatch.is_some() {
                        reasons.push("room_bounding".to_string());
                    }
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: None,
                        ir_bbox_mm: Some(round_bbox(ir_bbox)),
                        revit_bbox_mm: None,
                        ir_volume_mm3: None,
                        ir_union_volume_mm3: None,
                        revit_volume_mm3: None,
                        volume_diff_pct: None,
                        ir_materials: expected_materials,
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                        ir_room_bounding: rb_mismatch.map(|(exp, _)| exp),
                        revit_room_bounding: rb_mismatch.map(|(_, act)| act),
                        curtain_type_mismatches: Vec::new(),
                    });
                    continue;
                };

                let mut reasons: Vec<String> = Vec::new();

                // 1. Bounding box comparison in project coordinates
                let mut bbox_diff = max_bbox_diff_mm(ir_bbox, revit_bbox);
                if is_round_column(el) {
                    bbox_diff = round_bbox_diff_mm(ir_bbox, revit_bbox);
                }
                if bbox_diff > opts.bbox_tol_mm {
                    reasons.push("bbox".to_string());
                }

                // 2. Volume comparison (accepting either sum or union of parts)
                let (ir_sum_vol, ir_union_vol) =
                    compute_expected_volumes(&transformed_parts, override_volume_mm3);
                let revit_vol = resolve_revit_volume(rel);

                let vol_diff_pct = match (ir_sum_vol, revit_vol) {
                    (Some(sum_v), Some(rv)) if sum_v > 1.0 && rv > 1.0 => {
                        volume_compared += 1;
                        let diff_sum = ((rv - sum_v).abs() / sum_v) * 100.0;
                        let best = match ir_union_vol {
                            Some(uv) if uv > 1.0 => {
                                let diff_union = ((rv - uv).abs() / uv) * 100.0;
                                diff_sum.min(diff_union)
                            }
                            _ => diff_sum,
                        };
                        if best > opts.volume_tol_pct {
                            reasons.push("volume".to_string());
                        }
                        Some(round3(best))
                    }
                    _ => {
                        volume_skipped += 1;
                        None
                    }
                };

                // 3. Materials comparison
                let mut missing_materials: Vec<String> = Vec::new();
                if opts.check_materials && !expected_materials.is_empty() {
                    materials_compared += 1;
                    let revit_mat_set: HashSet<String> = rel
                        .materials
                        .iter()
                        .map(|m| m.trim().to_lowercase())
                        .filter(|m| !m.is_empty())
                        .collect();
                    for exp_m in &expected_materials {
                        if !revit_mat_set.contains(&exp_m.to_lowercase()) {
                            missing_materials.push(exp_m.clone());
                        }
                    }
                    if !missing_materials.is_empty() {
                        materials_mismatch += 1;
                        reasons.push("materials".to_string());
                    }
                }

                // 4. Room-bounding flag comparison
                if rb_mismatch.is_some() {
                    reasons.push("room_bounding".to_string());
                }

                // 5. Curtain wall type composition comparison (when live Revit provides curtain_type_info)
                let curtain_type_mismatches = check_element_curtain_type_mismatches(
                    el,
                    &kind,
                    rel,
                    &expected_curtain_types,
                    &v03_ctx.curtain,
                );
                if !curtain_type_mismatches.is_empty() {
                    reasons.push("curtain_type".to_string());
                }

                let sk_lower = sync_key.trim().to_lowercase();
                let is_straight_joined_wall = kind == "wall"
                    && v03_ctx
                        .host_walls
                        .get(&sk_lower)
                        .is_some_and(|hw| hw.join_ends && !hw.is_curtain && hw.arc.is_none());

                if reasons.is_empty() {
                    matched_ok += 1;
                    if is_straight_joined_wall {
                        joined_wall_records.insert(
                            sk_lower,
                            JoinedWallRecord {
                                sync_key,
                                ir_parts: transformed_parts,
                                ir_bbox,
                                revit_bbox,
                                revit_el: rel,
                                revit_vol,
                                had_material_mismatch: false,
                                had_room_bounding_mismatch: false,
                                passed_strictly: true,
                            },
                        );
                    }
                } else {
                    let had_mat_mismatch = !missing_materials.is_empty();
                    let had_rb_mismatch = rb_mismatch.is_some();
                    if is_straight_joined_wall {
                        joined_wall_records.insert(
                            sk_lower,
                            JoinedWallRecord {
                                sync_key: sync_key.clone(),
                                ir_parts: transformed_parts,
                                ir_bbox,
                                revit_bbox,
                                revit_el: rel,
                                revit_vol,
                                had_material_mismatch: had_mat_mismatch,
                                had_room_bounding_mismatch: had_rb_mismatch,
                                passed_strictly: false,
                            },
                        );
                    }
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: Some(round3(bbox_diff)),
                        ir_bbox_mm: Some(round_bbox(ir_bbox)),
                        revit_bbox_mm: Some(round_bbox(revit_bbox)),
                        ir_volume_mm3: ir_sum_vol.map(round2),
                        ir_union_volume_mm3: ir_union_vol.map(round2),
                        revit_volume_mm3: revit_vol.map(round2),
                        volume_diff_pct: vol_diff_pct,
                        ir_materials: expected_materials,
                        revit_materials: rel.materials.clone(),
                        missing_materials,
                        ir_room_bounding: rb_mismatch.map(|(exp, _)| exp),
                        revit_room_bounding: rb_mismatch.map(|(_, act)| act),
                        curtain_type_mismatches,
                    });
                }
            }
        }
    }

    // Reconcile connected groups of joined straight walls (mitre in IR vs butt/crossing cut in Revit)
    if joined_wall_records.len() >= 2 {
        let promoted = reconcile_joined_wall_groups(
            &v03_ctx.host_walls,
            &joined_wall_records,
            &frame,
            opts,
        );
        if !promoted.is_empty() {
            differing.retain(|d| !promoted.contains(&d.sync_key));
            matched_ok += promoted.len();
            matched_via_wall_joins += promoted.len();
        }
    }

    differing.sort_by(|a, b| a.sync_key.cmp(&b.sync_key));
    missing_in_revit.sort_by(|a, b| a.sync_key.cmp(&b.sync_key));
    skipped.sort_by(|a, b| {
        (a.sync_key.as_str(), a.reason.as_str()).cmp(&(b.sync_key.as_str(), b.reason.as_str()))
    });

    let passed = differing.is_empty() && missing_in_revit.is_empty();

    let drawings = ir.get("drawings").and_then(Value::as_object).map(|drw| {
        let views = drw
            .get("views")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let items = drw
            .get("items")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        DrawingsVerifyStatus {
            views,
            items,
            status: "not_verified".to_string(),
        }
    });

    VerifyReport {
        ok: true,
        performed: true,
        passed,
        document: snapshot.document.clone(),
        origin: frame.origin,
        project_base_point_mm: [
            round3(frame.pbp[0]),
            round3(frame.pbp[1]),
            round3(frame.pbp[2]),
        ],
        tolerances: VerifyTolerances {
            bbox_mm: opts.bbox_tol_mm,
            volume_pct: opts.volume_tol_pct,
        },
        summary: VerifySummary {
            matched_ok,
            matched_via_wall_joins,
            differing: differing.len(),
            missing_in_revit: missing_in_revit.len(),
            no_body,
            skipped: skipped.len(),
            volume_compared,
            volume_skipped,
            materials_compared,
            materials_mismatch,
            room_bounding_compared,
            room_bounding_mismatch,
        },
        drawings,
        drawing_qa: None,
        differing,
        missing_in_revit,
        skipped,
    }
}

/// Resolve expected element Z datum (mm) matching `revit-daemon` `apply`:
/// - When `level` is defined in IR (`Some(lz)`), Revit binds the element to that level and
///   applies `offset_mm` (`base_offset` / `offset`) once (`lz + offset_mm`), regardless of
///   whether the IR curve/boundary/path Z is `0`, `lz`, or already `lz + offset_mm`.
/// - When `level` is NOT defined in IR (`None`):
///   - If the curve/boundary/path carries a non-zero Z (`|geom_z| > 1e-3`), treat that Z as
///     already absolute (`level_z + offset_mm`) so `offset_mm` is not double-added.
///   - Otherwise (flat Z=0 or missing Z without a level), apply `offset_mm` relative to `0.0`.
fn resolve_level_offset_z_mm(
    level_z_opt: Option<f64>,
    offset_mm: f64,
    geom_z_opt: Option<f64>,
) -> f64 {
    if let Some(lz) = level_z_opt {
        return lz + offset_mm;
    }
    match geom_z_opt {
        Some(gz) if gz.abs() > 1e-3 => gz,
        _ => offset_mm,
    }
}

/// Resolve vertical column base Z (mm) matching `revit-daemon` `ComputeVerticalColumnBaseOffsetFt`:
/// - When `level` is in IR (`Some(lz)`): if `base_point.z` is `0` or equals `lz`, apply `base_offset`
///   to `lz`; otherwise `base_point.z` already carries the absolute base elevation.
/// - When `level` is not in IR (`None`): if `base_point.z` is non-zero, keep it as absolute;
///   otherwise apply `base_offset` relative to `0.0`.
fn resolve_column_base_z_mm(level_z_opt: Option<f64>, base_off_mm: f64, bp_z_mm: f64) -> f64 {
    if let Some(lz) = level_z_opt {
        if bp_z_mm.abs() < 1e-3 || (bp_z_mm - lz).abs() < 1e-3 {
            lz + base_off_mm
        } else {
            bp_z_mm
        }
    } else if bp_z_mm.abs() > 1e-3 {
        bp_z_mm
    } else {
        base_off_mm
    }
}

fn lookup_level_z(el: &Value, level_z: &HashMap<String, f64>) -> Option<f64> {
    el.get("level")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .and_then(|s| level_z.get(&s.to_lowercase()).copied())
}

fn set_point_z(pt: &mut Value, z_doc: f64) {
    if let Some(arr) = pt.as_array_mut() {
        if arr.len() >= 3 {
            arr[2] = json!(z_doc);
        } else if arr.len() == 2 {
            arr.push(json!(z_doc));
        }
    }
}

fn set_curve_z(curve: &mut Value, z_doc: f64) {
    if let Some(obj) = curve.as_object_mut() {
        for key in ["start", "mid", "end"] {
            if let Some(pt) = obj.get_mut(key) {
                set_point_z(pt, z_doc);
            }
        }
        if let Some(cps) = obj.get_mut("control_points").and_then(Value::as_array_mut) {
            for cp in cps {
                set_point_z(cp, z_doc);
            }
        }
    }
}

fn first_stair_z_mm(el: &Value, scale: f64) -> Option<f64> {
    let pt_z = |v: &Value| -> Option<f64> {
        v.as_array()
            .and_then(|a| a.get(2))
            .and_then(Value::as_f64)
            .filter(|z| z.is_finite())
            .map(|z| z * scale)
    };
    el.get("runs")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|r| {
            r.get("base_elevation")
                .and_then(Value::as_f64)
                .filter(|z| z.is_finite())
                .map(|z| z * scale)
                .or_else(|| r.get("start").and_then(pt_z))
        })
        .or_else(|| el.get("start").and_then(pt_z))
}

fn first_ramp_z_mm(el: &Value, scale: f64) -> Option<f64> {
    let pt_z = |v: &Value| -> Option<f64> {
        v.as_array()
            .and_then(|a| a.get(2))
            .and_then(Value::as_f64)
            .filter(|z| z.is_finite())
            .map(|z| z * scale)
    };
    el.get("curve")
        .and_then(|c| parse_curve_endpoints(c, scale))
        .map(|(p0, _)| p0[2])
        .or_else(|| el.get("start").and_then(pt_z))
        .or_else(|| {
            el.get("boundary")
                .and_then(Value::as_array)
                .and_then(|bnd| extract_curve_loop_xy(bnd, scale).1)
        })
}

fn wall_needs_v03_z_norm(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Option<f64> {
    let (p0, p1) = el
        .get("curve")
        .and_then(|c| parse_curve_endpoints(c, scale))?;
    let lvl_z_opt = lookup_level_z(el, level_z);
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    let target_z = resolve_level_offset_z_mm(lvl_z_opt, base_off, Some(p0[2]));

    // `IrV03Context::from_doc` computes:
    // - when `level` is in `level_z`: `wall_level_z = lvl_z`, `p0[2] = target_z` (when curve Z
    //   matches `target_z`, is 0, or `base_off != 0`). Setting curve Z to `target_z` ensures
    //   exact parity even when `base_off == 0` and curve Z differed from `lvl_z`.
    // - when `level` is NOT in `level_z`: `wall_level_z = p0[2]`, then `p0[2] += base_off`.
    //   Pre-subtracting `base_off` yields `wall_level_z = target_z - base_off` (so hosted
    //   doors/windows resolve `sill_height` from the inferred level) and `p0[2] = target_z`.
    let desired_curve_z = if lvl_z_opt.is_some() {
        target_z
    } else {
        target_z - base_off
    };

    ((p0[2] - desired_curve_z).abs() > 1e-3 || (p1[2] - desired_curve_z).abs() > 1e-3)
        .then_some(desired_curve_z)
}

fn normalize_stair_for_geom<'a>(
    el: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    if lookup_level_z(el, level_z).is_none()
        && base_off.abs() > 1e-3
        && first_stair_z_mm(el, scale).is_some_and(|z| z.abs() > 1e-3)
    {
        let mut cloned = el.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("base_offset".to_string(), json!(0.0));
        }
        return Cow::Owned(cloned);
    }
    Cow::Borrowed(el)
}

fn normalize_ramp_for_geom<'a>(
    el: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let lvl_z_opt = lookup_level_z(el, level_z);
    let has_base_off_key = el.get("base_offset").is_some();
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    if lvl_z_opt.is_some() && !has_base_off_key {
        let mut cloned = el.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("base_offset".to_string(), json!(0.0));
        }
        return Cow::Owned(cloned);
    }
    if lvl_z_opt.is_none()
        && base_off.abs() > 1e-3
        && first_ramp_z_mm(el, scale).is_some_and(|z| z.abs() > 1e-3)
    {
        let mut cloned = el.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("base_offset".to_string(), json!(0.0));
        }
        return Cow::Owned(cloned);
    }
    Cow::Borrowed(el)
}

fn normalize_ir_for_geom<'a>(
    ir: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let Some(elements) = ir.get("elements").and_then(Value::as_array) else {
        return Cow::Borrowed(ir);
    };

    let needs_norm = elements.iter().any(|el| {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind.eq_ignore_ascii_case("wall") {
            wall_needs_v03_z_norm(el, scale, level_z).is_some()
        } else if kind.eq_ignore_ascii_case("stair") {
            matches!(normalize_stair_for_geom(el, scale, level_z), Cow::Owned(_))
        } else if kind.eq_ignore_ascii_case("ramp") {
            matches!(normalize_ramp_for_geom(el, scale, level_z), Cow::Owned(_))
        } else {
            false
        }
    });

    if !needs_norm {
        return Cow::Borrowed(ir);
    }

    let mut cloned = ir.clone();
    if let Some(els) = cloned.get_mut("elements").and_then(Value::as_array_mut) {
        for el in els {
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match kind.as_str() {
                "wall" => {
                    if let Some(desired_z) = wall_needs_v03_z_norm(el, scale, level_z) {
                        if let Some(curve) = el.get_mut("curve") {
                            set_curve_z(curve, desired_z / scale);
                        }
                    }
                }
                "stair" => {
                    if let Cow::Owned(norm) = normalize_stair_for_geom(el, scale, level_z) {
                        *el = norm;
                    }
                }
                "ramp" => {
                    if let Cow::Owned(norm) = normalize_ramp_for_geom(el, scale, level_z) {
                        *el = norm;
                    }
                }
                _ => {}
            }
        }
    }
    Cow::Owned(cloned)
}

fn collect_slab_top_z_by_key(
    elements: &[Value],
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context<'_>,
) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    for el in elements {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if kind != "floor" && kind != "roof" {
            continue;
        }
        if kind == "roof" && bimmux_geom::roof_has_positive_slope(el) {
            continue;
        }
        let Some(sk) = el
            .get("sync_key")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let first_z = el
            .get("boundary")
            .and_then(Value::as_array)
            .and_then(|bnd| extract_curve_loop_xy(bnd, scale).1);
        let lvl_z_opt = lookup_level_z(el, level_z);
        let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
        let z_top = resolve_level_offset_z_mm(lvl_z_opt, off, first_z);
        let top_surface_z = if kind == "roof" {
            let thick = resolve_slab_thickness_with_source(
                el,
                &kind,
                scale,
                Some(&v03_ctx.system_types_mm),
                None,
            )
            .mm;
            z_top + thick
        } else {
            z_top
        };
        out.insert(sk, top_surface_z);
    }
    out
}

fn normalize_railing_for_geom<'a>(
    el: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context<'_>,
    slab_top_z_by_key: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let host_key_lc = el
        .get("host_sync_key")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let is_flight_hosted = host_key_lc.as_deref().is_some_and(|hk| {
        v03_ctx.host_flights.contains_key(hk) || v03_ctx.host_stairs.contains_key(hk)
    });
    if is_flight_hosted {
        return Cow::Borrowed(el);
    }

    let Some(path_arr) = el
        .get("path")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    else {
        return Cow::Borrowed(el);
    };

    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    let mut inspect_pt = |v: &Value| {
        if let Some(arr) = v.as_array() {
            if let Some(z) = arr.get(2).and_then(Value::as_f64).filter(|z| z.is_finite()) {
                let zm = z * scale;
                z_min = z_min.min(zm);
                z_max = z_max.max(zm);
            }
        }
    };
    for seg in path_arr {
        for k in ["start", "mid", "end"] {
            if let Some(v) = seg.get(k) {
                inspect_pt(v);
            }
        }
        if let Some(cps) = seg.get("control_points").and_then(Value::as_array) {
            for cp in cps {
                inspect_pt(cp);
            }
        }
    }

    let flat_z = if z_min.is_finite() && z_max.is_finite() {
        if (z_max - z_min) > 1e-3 {
            return Cow::Borrowed(el);
        }
        Some(z_min)
    } else {
        None
    };

    let lvl_z_opt = lookup_level_z(el, level_z);
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    let target_base_z = if let Some(host_top_z) = host_key_lc
        .as_deref()
        .and_then(|hk| slab_top_z_by_key.get(hk).copied())
    {
        host_top_z + base_off
    } else {
        resolve_level_offset_z_mm(lvl_z_opt, base_off, flat_z)
    };

    // Bake `target_base_z` into the path and clear `base_offset`/`level` so both
    // `build_typed_railing_mesh` and legacy `build_railing_mesh` place the railing at
    // `target_base_z` (including when `target_base_z == 0.0`) without double-adding `base_offset`.
    let mut cloned = el.clone();
    if let Some(obj) = cloned.as_object_mut() {
        if let Some(segs) = obj.get_mut("path").and_then(Value::as_array_mut) {
            let z_doc = target_base_z / scale;
            for seg in segs {
                set_curve_z(seg, z_doc);
            }
        }
        obj.insert("base_offset".to_string(), json!(0.0));
        obj.remove("level");
    }
    Cow::Owned(cloned)
}

#[allow(clippy::too_many_arguments)]
fn build_expected_element(
    el: &Value,
    sync_key: &str,
    kind: &str,
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context,
    slab_openings_by_host: &HashMap<String, Vec<Vec<[f64; 2]>>>,
    slab_top_z_by_key: &HashMap<String, f64>,
) -> ExpectedGeom {
    if matches!(kind, "level" | "grid" | "room" | "area" | "opening" | "room_separator") {
        return ExpectedGeom::NonSolid;
    }

    let defs = geometry_defaults();
    let lvl_z_opt = lookup_level_z(el, level_z);
    let lvl_z = lvl_z_opt.unwrap_or(0.0);
    let type_name = el
        .get("type_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    match kind {
        "wall" => {
            let sk_lower = sync_key.trim().to_lowercase();
            let curtain = v03_ctx
                .host_walls
                .get(&sk_lower)
                .filter(|hw| hw.arc.is_none())
                .and_then(|hw| Some((hw, curtain_parts(el, &v03_ctx.curtain, scale)?)));
            if let Some((hw, boxes)) = curtain {
                let mut mats = BTreeSet::new();
                let mut parts = Vec::with_capacity(boxes.len());
                for part in boxes {
                    if let Some(ref m) = part.material {
                        if !m.trim().is_empty() {
                            mats.insert(m.trim().to_string());
                        }
                    }
                    parts.push(part.mesh(hw.p0, hw.dir_xy));
                }
                return ExpectedGeom::Comparable {
                    parts,
                    override_volume_mm3: None,
                    expected_materials: mats.into_iter().collect(),
                };
            }

            let resolved_t =
                resolve_wall_thickness_with_source(el, scale, Some(&v03_ctx.system_types_mm), None);
            if resolved_t.used_default && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }

            let mut parts = Vec::new();
            if let Some(hw) = v03_ctx.host_walls.get(&sk_lower) {
                parts.extend(build_plain_wall_meshes(&sk_lower, hw, v03_ctx));
            } else if let Some(curve) = el.get("curve") {
                if let Some((mut p0, mut p1)) = parse_curve_endpoints(curve, scale) {
                    let base_off =
                        el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                    let z_base = resolve_level_offset_z_mm(lvl_z_opt, base_off, Some(p0[2]));
                    p0[2] = z_base;
                    p1[2] = z_base;
                    let h = resolve_constrained_height_mm(
                        el,
                        p0[2],
                        level_z,
                        scale,
                        defs.wall_default_height_mm,
                    );
                    if let Some(m) = wall_curve_mesh(curve, p0, p1, scale, resolved_t.mm, 0.0, h) {
                        parts.push(m);
                    }
                }
            }
            let expected_materials = collect_system_element_materials(el, kind, v03_ctx);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        "floor" | "roof" | "ceiling" | "toposolid" => {
            let resolved_t = resolve_slab_thickness_with_source(
                el,
                kind,
                scale,
                Some(&v03_ctx.system_types_mm),
                None,
            );
            if resolved_t.used_default && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }
            let mut parts = Vec::new();
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let (pts_xy, first_z) = extract_curve_loop_xy(bnd, scale);
                let mut holes_xy: Vec<Vec<[f64; 2]>> = Vec::new();
                if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                    for op in openings {
                        let loop_arr = op
                            .as_array()
                            .or_else(|| op.get("boundary").and_then(Value::as_array));
                        if let Some(segs) = loop_arr {
                            let (h_pts, _) = extract_curve_loop_xy(segs, scale);
                            if h_pts.len() >= 3 {
                                holes_xy.push(h_pts);
                            }
                        }
                    }
                }
                if let Some(extra) = slab_openings_by_host.get(&sync_key.to_lowercase()) {
                    holes_xy.extend(extra.iter().cloned());
                }
                let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                let z_top = resolve_level_offset_z_mm(lvl_z_opt, off, first_z);
                let mesh_opt = if kind == "toposolid" {
                    build_toposolid_mesh(&pts_xy, &holes_xy, el, scale, z_top, resolved_t.mm)
                } else if kind == "roof" {
                    bimmux_geom::build_roof_mesh_from_ir(el, &holes_xy, scale, z_top, resolved_t.mm)
                } else {
                    let (z0, z1) = if kind == "ceiling" {
                        (z_top, z_top + resolved_t.mm)
                    } else {
                        (z_top - resolved_t.mm, z_top)
                    };
                    extruded_polygon_prism_with_holes(&pts_xy, &holes_xy, z0, z1)
                };
                if let Some(m) = mesh_opt {
                    parts.push(m);
                }
            }
            let expected_materials = collect_system_element_materials(el, kind, v03_ctx);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        // A strip without volume: position and size are compared, volume is not.
        "property_line" => ExpectedGeom::Comparable {
            parts: build_property_line_mesh(el, scale).into_iter().collect(),
            override_volume_mm3: None,
            expected_materials: collect_direct_material(el),
        },
        "column" => {
            if let Some(fam_ref) = el
                .get("family_ref")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return build_family_expected(el, fam_ref, scale, lvl_z, v03_ctx);
            }
            if !has_known_section_dims(el, type_name) && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }
            let mut parts = Vec::new();
            if let Some(bp) = el.get("base_point").and_then(|p| parse_pt3(p, scale)) {
                let base_off =
                    el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                let z0 = resolve_column_base_z_mm(lvl_z_opt, base_off, bp[2]);
                let h = resolve_constrained_height_mm(
                    el,
                    z0,
                    level_z,
                    scale,
                    defs.column_default_height_mm,
                );
                let (col_w, col_d) = resolve_column_dims_mm(el, scale, None);
                if let Some(m) = column_prism(el, bp, col_w, col_d, z0, h) {
                    parts.push(m);
                }
            }
            let expected_materials = collect_direct_material(el);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        "beam" => {
            if let Some(fam_ref) = el
                .get("family_ref")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return build_family_expected(el, fam_ref, scale, lvl_z, v03_ctx);
            }
            if !has_known_section_dims(el, type_name) && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }
            let mut parts = Vec::new();
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let (beam_w, beam_d) = resolve_beam_dims_mm(el, scale, None);
                    if let Some(m) = box_prism_along_segment(p0, p1, beam_w, -beam_d, 0.0) {
                        parts.push(m);
                    }
                }
            }
            let expected_materials = collect_direct_material(el);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        "stair" => {
            let norm_el = normalize_stair_for_geom(el, scale, level_z);
            let parts = build_stair_mesh(&norm_el, scale, level_z).into_iter().collect();
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_direct_material(el),
            }
        }
        "ramp" => {
            let norm_el = normalize_ramp_for_geom(el, scale, level_z);
            let parts = build_ramp_mesh(&norm_el, scale, level_z).into_iter().collect();
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_direct_material(el),
            }
        }
        "railing" => {
            let norm_el =
                normalize_railing_for_geom(el, scale, level_z, v03_ctx, slab_top_z_by_key);
            let parts = build_railing_mesh_v03(&norm_el, scale, level_z, v03_ctx)
                .into_iter()
                .collect();
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_railing_materials(el, v03_ctx),
            }
        }
        "family_instance" | "door" | "window" | "mep_equipment" => {
            if let Some(fam_ref) = el
                .get("family_ref")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return build_family_expected(el, fam_ref, scale, lvl_z, v03_ctx);
            }
            if let Some(m) = resolve_element_mesh(el, scale) {
                return ExpectedGeom::Comparable {
                    parts: vec![m],
                    override_volume_mm3: None,
                    expected_materials: collect_direct_material(el),
                };
            }
            ExpectedGeom::LibraryUnknown("library_family_geometry_unknown")
        }
        "pipe" | "duct" | "cable_tray" | "conduit" => {
            let mut parts = Vec::new();
            let mut override_vol = None;
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let diam = el.get("diameter_mm").and_then(Value::as_f64);
                    let w_opt = el.get("width_mm").and_then(Value::as_f64);
                    let h_opt = el.get("height_mm").and_then(Value::as_f64);
                    let d = diam.unwrap_or(100.0);
                    let w = w_opt.unwrap_or(d);
                    let h = h_opt.unwrap_or(d);
                    if let Some(m) = oriented_prism_along_segment_3d(p0, p1, w, h) {
                        parts.push(m);
                    }
                    if diam.is_some() && w_opt.is_none() && h_opt.is_none() {
                        let dx = p1[0] - p0[0];
                        let dy = p1[1] - p0[1];
                        let dz = p1[2] - p0[2];
                        let len = (dx * dx + dy * dy + dz * dz).sqrt();
                        override_vol = Some(std::f64::consts::PI * (d * 0.5).powi(2) * len);
                    }
                }
            }
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: override_vol,
                expected_materials: collect_direct_material(el),
            }
        }
        "direct_shape" | "component_family" => {
            let parts = resolve_element_mesh(el, scale).into_iter().collect();
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_direct_material(el),
            }
        }
        "mass" => {
            let mut parts = Vec::new();
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let mut pts_xy: Vec<[f64; 2]> = Vec::new();
                let mut first_z = lvl_z;
                for item in bnd {
                    if let Some(p) = parse_pt3(item, scale) {
                        if pts_xy.is_empty() {
                            first_z = p[2];
                        }
                        pts_xy.push([p[0], p[1]]);
                    }
                }
                if pts_xy.len() < 3 {
                    let (loop_pts, z_opt) = extract_curve_loop_xy(bnd, scale);
                    if loop_pts.len() >= 3 {
                        pts_xy = loop_pts;
                        if let Some(z) = z_opt {
                            first_z = z;
                        }
                    }
                }
                let h = el.get("height").and_then(Value::as_f64).unwrap_or(3000.0) * scale;
                if pts_xy.len() >= 3 {
                    if let Some(m) =
                        extruded_polygon_prism_with_holes(&pts_xy, &[], first_z, first_z + h)
                    {
                        parts.push(m);
                    }
                }
            }
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_direct_material(el),
            }
        }
        _ => ExpectedGeom::LibraryUnknown("unsupported_kind"),
    }
}

fn build_family_expected(
    el: &Value,
    fam_ref: &str,
    scale: f64,
    lvl_z: f64,
    v03_ctx: &IrV03Context,
) -> ExpectedGeom {
    let Some(fdef) = v03_ctx.family_defs.get(&fam_ref.to_lowercase()).copied() else {
        return ExpectedGeom::LibraryUnknown("library_family_geometry_unknown");
    };
    let tier = classify_family_tier(fdef, Some(el));
    if tier == "tier1_library" || tier == "provenance_guard" {
        return ExpectedGeom::LibraryUnknown("library_family_geometry_unknown");
    }

    let has_forms = fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_nested = fdef
        .get("nested_instances")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_baked = fdef
        .get("baked")
        .and_then(Value::as_object)
        .is_some_and(|o| !o.is_empty());
    let has_opening_cut = fdef
        .get("parametric")
        .and_then(|p| p.get("opening_cut"))
        .is_some_and(|v| !v.is_null());

    if !has_forms && !has_nested && !has_baked && has_opening_cut {
        return ExpectedGeom::OpeningOnlyFamily;
    }

    let compiled = build_family_instance_v03_parts(el, v03_ctx, scale, lvl_z, [1.0; 4]);
    let parts: Vec<RawMesh> = compiled.into_iter().map(|(m, _, _)| m).collect();
    let expected_materials = collect_family_materials(el, fdef, v03_ctx, 0);

    ExpectedGeom::Comparable {
        parts,
        override_volume_mm3: None,
        expected_materials,
    }
}

fn has_known_section_dims(el: &Value, type_name: &str) -> bool {
    const DIM_KEYS: &[&str] = &[
        "width_mm",
        "depth_mm",
        "thickness_mm",
        "diameter_mm",
        "height_mm",
        "width",
        "depth",
        "thickness",
        "diameter",
    ];
    if DIM_KEYS
        .iter()
        .any(|k| el.get(*k).and_then(Value::as_f64).is_some_and(|v| v > 0.0))
    {
        return true;
    }
    if let Some(params) = el.get("parameters").and_then(Value::as_object) {
        if params.iter().any(|(k, v)| {
            let kl = k.to_lowercase();
            matches!(
                kl.as_str(),
                "width_mm" | "width" | "depth_mm" | "depth" | "diameter" | "b" | "h"
            ) && v.as_f64().is_some_and(|n| n > 0.0)
        }) {
            return true;
        }
    }
    // Check simple rectangular "WxH" pattern in type_name (e.g., "400x400", "300x600mm")
    let lower = type_name.to_lowercase();
    for sep in ['x', '×', '*'] {
        if let Some((a, b)) = lower.split_once(sep) {
            let a_num: String = a
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let b_num: String = b
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if a_num.parse::<f64>().is_ok_and(|v| v >= 20.0)
                && b_num.parse::<f64>().is_ok_and(|v| v >= 20.0)
            {
                // Avoid steel profiles like "W310x38.7" where the second number is kg/m
                if !lower.starts_with('w') && !lower.starts_with("ipe") && !lower.starts_with("heb")
                {
                    return true;
                }
            }
        }
    }
    false
}

fn collect_direct_material(el: &Value) -> Vec<String> {
    let mut out = BTreeSet::new();
    if let Some(m) = el
        .get("material")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert(m.to_string());
    }
    out.into_iter().collect()
}

fn collect_railing_materials(el: &Value, v03_ctx: &IrV03Context) -> Vec<String> {
    let mut out: BTreeSet<String> = collect_direct_material(el).into_iter().collect();
    if let Some(spec) = resolve_railing_spec(el, &v03_ctx.railings) {
        let names = (spec.rails.iter().map(|r| r.material.as_str()))
            .chain(spec.posts.iter().map(|p| p.material.as_str()))
            .chain(spec.panel.iter().map(|p| p.material.as_str()));
        out.extend(names.map(str::trim).filter(|m| !m.is_empty()).map(str::to_string));
    }
    out.into_iter().collect()
}

fn collect_system_element_materials(el: &Value, kind: &str, v03_ctx: &IrV03Context) -> Vec<String> {
    let mut out = BTreeSet::new();
    if let Some(m) = el
        .get("material")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert(m.to_string());
    }
    if let Some(tname) = el
        .get("type_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let key = (kind.to_lowercase(), tname.to_lowercase());
        if let Some(layers) = v03_ctx.system_type_layers.get(&key) {
            for layer in layers {
                if let Some(m) = layer
                    .get("material")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    out.insert(m.to_string());
                }
            }
        } else if let Some((_, Some(mat))) = v03_ctx.system_types.get(&key) {
            if !mat.trim().is_empty() {
                out.insert(mat.trim().to_string());
            }
        }
    }
    out.into_iter().collect()
}

fn collect_family_materials(
    el: &Value,
    fdef: &Value,
    v03_ctx: &IrV03Context,
    depth: usize,
) -> Vec<String> {
    if depth > 8 {
        return Vec::new();
    }
    let mut out = BTreeSet::new();

    // Build simple numeric parameter map for evaluating form `visible` conditions
    let mut vars: HashMap<String, f64> = HashMap::new();
    if let Some(params) = fdef.get("parameters").and_then(Value::as_array) {
        for p in params {
            if let (Some(n), Some(v)) = (
                p.get("name").and_then(Value::as_str),
                p.get("default").and_then(Value::as_f64),
            ) {
                vars.insert(n.to_lowercase(), v);
            }
        }
    }
    if let Some(inst_params) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in inst_params {
            if let Some(n) = v.as_f64() {
                vars.insert(k.to_lowercase(), n);
            }
        }
    }

    // Collect string material overrides from element & family parameters
    let mut mat_params: HashMap<String, String> = HashMap::new();
    if let Some(params) = fdef.get("parameters").and_then(Value::as_array) {
        for p in params {
            if let (Some(n), Some(s)) = (
                p.get("name").and_then(Value::as_str),
                p.get("default").and_then(Value::as_str),
            ) {
                if !s.trim().is_empty() {
                    mat_params.insert(n.to_lowercase(), s.trim().to_string());
                }
            }
        }
    }
    if let Some(inst_params) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in inst_params {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                mat_params.insert(k.to_lowercase(), s.to_string());
            }
        }
    }

    if let Some(forms) = fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
    {
        for form in forms {
            if form.get("is_void").and_then(Value::as_bool) == Some(true)
                || form
                    .get("role")
                    .and_then(Value::as_str)
                    .is_some_and(|r| r.eq_ignore_ascii_case("void"))
            {
                continue;
            }
            if !eval_visible_cond(form.get("visible"), &vars) {
                continue;
            }
            if let Some(mp) = form
                .get("material_param")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(resolved) = mat_params.get(&mp.to_lowercase()) {
                    out.insert(resolved.clone());
                    continue;
                }
            }
            if let Some(m) = form
                .get("material")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.insert(m.to_string());
            }
        }
    }

    if let Some(nested) = fdef.get("nested_instances").and_then(Value::as_array) {
        for child in nested {
            if !eval_visible_cond(child.get("visible"), &vars) {
                continue;
            }
            if let Some(child_ref) = child.get("family_ref").and_then(Value::as_str) {
                if let Some(child_def) = v03_ctx.family_defs.get(&child_ref.to_lowercase()).copied()
                {
                    for m in collect_family_materials(child, child_def, v03_ctx, depth + 1) {
                        out.insert(m);
                    }
                }
            }
        }
    }

    if out.is_empty() {
        if let Some(m) = el
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.insert(m.to_string());
        }
    }

    out.into_iter().collect()
}

fn revit_has_body(rel: &RevitElementSnapshot) -> bool {
    if rel.has_geometry {
        return true;
    }
    rel.vertices.len() >= 9 && rel.indices.len() >= 3
}

fn revit_project_bbox(rel: &RevitElementSnapshot, frame: &CoordFrame) -> Option<[f64; 6]> {
    if rel.vertices.len() < 9 {
        return None;
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut count = 0usize;
    for &[x, y, z] in rel.vertices.as_chunks::<3>().0 {
        let p = frame.revit_internal_to_project([x, y, z]);
        if !p.iter().all(|v| v.is_finite()) {
            continue;
        }
        count += 1;
        for k in 0..3 {
            mn[k] = mn[k].min(p[k]);
            mx[k] = mx[k].max(p[k]);
        }
    }
    if count == 0 {
        return None;
    }
    Some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

fn resolve_revit_volume(rel: &RevitElementSnapshot) -> Option<f64> {
    if let Some(v) = rel.solid_volume_mm3 {
        if v.is_finite() && v > 1.0 {
            return Some(v);
        }
    }
    if let Some(v) = rel.computed_volume_mm3 {
        if v.is_finite() && v > 1.0 {
            return Some(v);
        }
    }
    // Fallback to closed mesh divergence volume from vertices/indices
    if rel.vertices.len() >= 9 && rel.indices.len() >= 3 {
        let verts: Vec<[f64; 3]> = rel.vertices.as_chunks::<3>().0.to_vec();
        let tris: Vec<[u32; 3]> = rel.indices.as_chunks::<3>().0.to_vec();
        let raw = (verts, tris);
        if mesh_is_closed(&raw) {
            let vol = mesh_signed_volume(&raw).abs();
            if vol > 1.0 {
                return Some(vol);
            }
        }
    }
    None
}

fn mesh_bbox(mesh: &RawMesh) -> Option<[f64; 6]> {
    if mesh.0.is_empty() {
        return None;
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for &p in &mesh.0 {
        if !p.iter().all(|v| v.is_finite()) {
            continue;
        }
        any = true;
        for k in 0..3 {
            mn[k] = mn[k].min(p[k]);
            mx[k] = mx[k].max(p[k]);
        }
    }
    any.then_some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

fn parts_bbox(parts: &[RawMesh]) -> Option<[f64; 6]> {
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for m in parts {
        if let Some(bb) = mesh_bbox(m) {
            any = true;
            for k in 0..3 {
                mn[k] = mn[k].min(bb[k]);
                mx[k] = mx[k].max(bb[k + 3]);
            }
        }
    }
    any.then_some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

fn bboxes_overlap(a: [f64; 6], b: [f64; 6]) -> bool {
    a[0] < b[3] - 1e-3
        && b[0] < a[3] - 1e-3
        && a[1] < b[4] - 1e-3
        && b[1] < a[4] - 1e-3
        && a[2] < b[5] - 1e-3
        && b[2] < a[5] - 1e-3
}

/// Computes `(sum_volume_mm3, union_volume_mm3)` from closed mesh parts.
/// When parts have overlapping AABBs (e.g. crossing mullions or overlapping family bodies
/// that Revit joined via `GeomCombination`/`JoinGeometry`), also computes the exact disjoint union
/// volume via sequential `bimmux_geom::subtract_mesh`.
fn compute_expected_volumes(
    parts: &[RawMesh],
    override_volume_mm3: Option<f64>,
) -> (Option<f64>, Option<f64>) {
    if let Some(v) = override_volume_mm3 {
        if v.is_finite() && v > 1.0 {
            return (Some(v), Some(v));
        }
    }
    if parts.is_empty() {
        return (None, None);
    }

    let mut sum_vol = 0.0;
    let mut part_bboxes: Vec<Option<[f64; 6]>> = Vec::with_capacity(parts.len());
    for m in parts {
        if !mesh_is_closed(m) {
            return (None, None);
        }
        let v = mesh_signed_volume(m).abs();
        sum_vol += v;
        part_bboxes.push(mesh_bbox(m));
    }
    if sum_vol <= 1.0 {
        return (None, None);
    }

    // Fast path: check if any two parts overlap
    let mut any_overlap = false;
    'outer: for i in 0..parts.len() {
        let Some(bi) = part_bboxes[i] else { continue };
        for bj in part_bboxes.iter().take(i).flatten() {
            if bboxes_overlap(bi, *bj) {
                any_overlap = true;
                break 'outer;
            }
        }
    }
    if !any_overlap || parts.len() > 64 {
        return (Some(sum_vol), Some(sum_vol));
    }

    // Exact inclusion-exclusion union volume: Vol(A0) + Vol(A1 \ A0) + ...
    let mut union_vol = 0.0;
    for i in 0..parts.len() {
        let Some(bi) = part_bboxes[i] else { continue };
        let mut current = parts[i].clone();
        let mut alive = true;
        for j in 0..i {
            let Some(bj) = part_bboxes[j] else { continue };
            if !bboxes_overlap(bi, bj) {
                continue;
            }
            match subtract_mesh(&current, &parts[j]) {
                Some(rem) if !rem.0.is_empty() && !rem.1.is_empty() => {
                    current = rem;
                }
                _ => {
                    alive = false;
                    break;
                }
            }
        }
        if alive && mesh_is_closed(&current) {
            union_vol += mesh_signed_volume(&current).abs();
        }
    }

    if union_vol > 1.0 && union_vol <= sum_vol * 1.001 {
        (Some(sum_vol), Some(union_vol))
    } else {
        (Some(sum_vol), Some(sum_vol))
    }
}

// ------------------------------------------------------------------
// Joined wall group reconciliation (ARC-141)
// ------------------------------------------------------------------

struct JoinedWallRecord<'a> {
    sync_key: String,
    ir_parts: Vec<RawMesh>,
    ir_bbox: [f64; 6],
    revit_bbox: [f64; 6],
    revit_el: &'a RevitElementSnapshot,
    revit_vol: Option<f64>,
    had_material_mismatch: bool,
    had_room_bounding_mismatch: bool,
    passed_strictly: bool,
}

#[derive(Clone, Copy)]
struct WallLocalExtents {
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
    z_min: f64,
    z_max: f64,
}

fn walls_z_overlap(a: &HostWallInfo, b: &HostWallInfo) -> bool {
    let (a0, a1) = (a.p0[2], a.p0[2] + a.height_mm);
    let (b0, b1) = (b.p0[2], b.p0[2] + b.height_mm);
    a0 < b1 - 1e-3 && b0 < a1 - 1e-3
}

/// True when two straight wall segments cross strictly in mid-span (e.g. X crossing).
fn straight_walls_cross_midspan(a: &HostWallInfo, b: &HostWallInfo) -> bool {
    if a.arc.is_some() || b.arc.is_some() || !walls_z_overlap(a, b) {
        return false;
    }
    let dax = a.p1[0] - a.p0[0];
    let day = a.p1[1] - a.p0[1];
    let dbx = b.p1[0] - b.p0[0];
    let dby = b.p1[1] - b.p0[1];
    let denom = dax * dby - day * dbx;
    if denom.abs() <= 1e-6 * dax.hypot(day) * dbx.hypot(dby) {
        return false;
    }
    let rx = b.p0[0] - a.p0[0];
    let ry = b.p0[1] - a.p0[1];
    let ta = (rx * dby - ry * dbx) / denom;
    let tb = (rx * day - ry * dax) / denom;
    let eps_a = (1.0 / a.len_mm.max(1.0)).min(0.25);
    let eps_b = (1.0 / b.len_mm.max(1.0)).min(0.25);
    ta > eps_a && ta < 1.0 - eps_a && tb > eps_b && tb < 1.0 - eps_b
}

/// True when `wall`'s start (`at_end = false`) or far end (`at_end = true`) joins `other`
/// (either endpoint-to-endpoint or T-stem onto `other`'s interior).
fn wall_end_joins_neighbour(wall: &HostWallInfo, at_end: bool, other: &HostWallInfo) -> bool {
    if !walls_z_overlap(wall, other) || wall.arc.is_some() || other.arc.is_some() {
        return false;
    }
    const JOIN_TOL: f64 = 1.0;
    let node = if at_end {
        [wall.p1[0], wall.p1[1]]
    } else {
        [wall.p0[0], wall.p0[1]]
    };

    // 1. Direct endpoint-to-endpoint meeting
    for op in [[other.p0[0], other.p0[1]], [other.p1[0], other.p1[1]]] {
        if (node[0] - op[0]).hypot(node[1] - op[1]) <= JOIN_TOL {
            return true;
        }
    }

    // 2. Cross-section end overlap (shifted-face L/T nodes, matching wall_joins.rs)
    let w_half = wall.thickness_mm * 0.5;
    let o_half = other.thickness_mm * 0.5;
    let wa0 = [
        node[0] - wall.left_normal_xy[0] * w_half,
        node[1] - wall.left_normal_xy[1] * w_half,
    ];
    let wa1 = [
        node[0] + wall.left_normal_xy[0] * w_half,
        node[1] + wall.left_normal_xy[1] * w_half,
    ];
    for o_end in [false, true] {
        let onode = if o_end {
            [other.p1[0], other.p1[1]]
        } else {
            [other.p0[0], other.p0[1]]
        };
        let ob0 = [
            onode[0] - other.left_normal_xy[0] * o_half,
            onode[1] - other.left_normal_xy[1] * o_half,
        ];
        let ob1 = [
            onode[0] + other.left_normal_xy[0] * o_half,
            onode[1] + other.left_normal_xy[1] * o_half,
        ];
        if segments_intersect_2d_tol(wa0, wa1, ob0, ob1, JOIN_TOL) {
            return true;
        }
    }

    // 3. T-stem: `node` lies on `other`'s interior strip
    let rel_x = node[0] - other.p0[0];
    let rel_y = node[1] - other.p0[1];
    let s = rel_x * other.dir_xy[0] + rel_y * other.dir_xy[1];
    let across = rel_x * other.left_normal_xy[0] + rel_y * other.left_normal_xy[1];
    s > JOIN_TOL && s < other.len_mm - JOIN_TOL && across.abs() <= o_half + JOIN_TOL
}

fn dist_pt_seg_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let l2 = abx * abx + aby * aby;
    if l2 <= 1e-12 {
        return (p[0] - a[0]).hypot(p[1] - a[1]);
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / l2).clamp(0.0, 1.0);
    (p[0] - (a[0] + abx * t)).hypot(p[1] - (a[1] + aby * t))
}

fn segments_intersect_2d_tol(
    a0: [f64; 2],
    a1: [f64; 2],
    b0: [f64; 2],
    b1: [f64; 2],
    tol: f64,
) -> bool {
    let dax = a1[0] - a0[0];
    let day = a1[1] - a0[1];
    let dbx = b1[0] - b0[0];
    let dby = b1[1] - b0[1];
    let denom = dax * dby - day * dbx;
    if denom.abs() > 1e-9 * dax.hypot(day) * dbx.hypot(dby) {
        let t = ((b0[0] - a0[0]) * dby - (b0[1] - a0[1]) * dbx) / denom;
        let p = [a0[0] + dax * t, a0[1] + day * t];
        return dist_pt_seg_2d(p, a0, a1) <= tol && dist_pt_seg_2d(p, b0, b1) <= tol;
    }
    dist_pt_seg_2d(a0, b0, b1) <= tol
        || dist_pt_seg_2d(a1, b0, b1) <= tol
        || dist_pt_seg_2d(b0, a0, a1) <= tol
        || dist_pt_seg_2d(b1, a0, a1) <= tol
}

/// Exact `(u_out_max, u_in_max)` reach at a joined wall end derived purely from the neighbour's
/// thickness and meeting angle (no guessed constants):
/// - `u_out_max`: farthest a through-wall can extend past the node onto the neighbour's outer face.
/// - `u_in_max`: farthest a butt-stopped wall's nearest corner can retract inside the node to the
///   neighbour's inner face without leaving a gap.
fn joined_end_reaches_mm(wall: &HostWallInfo, neighbour: &HostWallInfo) -> (f64, f64) {
    let sin_t = (wall.dir_xy[0] * neighbour.dir_xy[1] - wall.dir_xy[1] * neighbour.dir_xy[0]).abs();
    if sin_t <= 1e-3 {
        return (0.0, 0.0);
    }
    let cos_t = (wall.dir_xy[0] * neighbour.dir_xy[0] + wall.dir_xy[1] * neighbour.dir_xy[1]).abs();
    let max_cap = (3.0 * wall.thickness_mm.max(neighbour.thickness_mm)).min(wall.len_mm * 0.5);
    let u_out = ((neighbour.thickness_mm * 0.5 + wall.thickness_mm * 0.5 * cos_t) / sin_t)
        .min(max_cap);
    let u_in = ((neighbour.thickness_mm * 0.5 - wall.thickness_mm * 0.5 * cos_t) / sin_t)
        .max(0.0)
        .min(max_cap);
    (u_out, u_in)
}

fn project_points_to_wall_local(
    pts: impl Iterator<Item = [f64; 3]>,
    origin: [f64; 3],
    u_dir: [f64; 2],
    v_dir: [f64; 2],
) -> Option<WallLocalExtents> {
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    let mut count = 0usize;
    for p in pts {
        if !p.iter().all(|c| c.is_finite()) {
            continue;
        }
        count += 1;
        let dx = p[0] - origin[0];
        let dy = p[1] - origin[1];
        let u = dx * u_dir[0] + dy * u_dir[1];
        let v = dx * v_dir[0] + dy * v_dir[1];
        u_min = u_min.min(u);
        u_max = u_max.max(u);
        v_min = v_min.min(v);
        v_max = v_max.max(v);
        z_min = z_min.min(p[2]);
        z_max = z_max.max(p[2]);
    }
    (count > 0).then_some(WallLocalExtents {
        u_min,
        u_max,
        v_min,
        v_max,
        z_min,
        z_max,
    })
}

struct WallLocalFrame {
    origin: [f64; 3],
    u_dir: [f64; 2],
    v_dir: [f64; 2],
    len: f64,
}

impl WallLocalFrame {
    fn from_host_wall(hw: &HostWallInfo, frame: &CoordFrame) -> Option<Self> {
        let origin = frame.ir_to_project(hw.p0);
        let end_p = frame.ir_to_project(hw.p1);
        let dx = end_p[0] - origin[0];
        let dy = end_p[1] - origin[1];
        let len = dx.hypot(dy);
        if len <= 1e-6 {
            return None;
        }
        let u_dir = [dx / len, dy / len];
        let v_dir = [-u_dir[1], u_dir[0]];
        Some(Self {
            origin,
            u_dir,
            v_dir,
            len,
        })
    }

    fn contains_point_within(&self, ext: &WallLocalExtents, p: [f64; 3], tol: f64) -> bool {
        let dx = p[0] - self.origin[0];
        let dy = p[1] - self.origin[1];
        let u = dx * self.u_dir[0] + dy * self.u_dir[1];
        let v = dx * self.v_dir[0] + dy * self.v_dir[1];
        u >= ext.u_min - tol
            && u <= ext.u_max + tol
            && v >= ext.v_min - tol
            && v <= ext.v_max + tol
            && p[2] >= ext.z_min - tol
            && p[2] <= ext.z_max + tol
    }
}

struct WallLocalCheck {
    frame: WallLocalFrame,
    ir_ext: WallLocalExtents,
    rev_ext: WallLocalExtents,
}

fn check_wall_invariants(
    key: &str,
    rec: &JoinedWallRecord<'_>,
    host_walls: &HashMap<String, HostWallInfo>,
    peers: &[String],
    frame: &CoordFrame,
    bbox_tol_mm: f64,
) -> Option<WallLocalCheck> {
    if rec.had_material_mismatch || rec.had_room_bounding_mismatch {
        return None;
    }
    let hw = host_walls.get(key)?;
    let local = WallLocalFrame::from_host_wall(hw, frame)?;

    let ir_ext = project_points_to_wall_local(
        rec.ir_parts.iter().flat_map(|m| m.0.iter().copied()),
        local.origin,
        local.u_dir,
        local.v_dir,
    )?;
    let rev_ext = project_points_to_wall_local(
        rec.revit_el
            .vertices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&p| frame.revit_internal_to_project(p)),
        local.origin,
        local.u_dir,
        local.v_dir,
    )?;

    // 1. Base and top height cannot change at a wall join
    if (rev_ext.z_min - ir_ext.z_min).abs() > bbox_tol_mm
        || (rev_ext.z_max - ir_ext.z_max).abs() > bbox_tol_mm
    {
        return None;
    }

    // 2. Position of both side faces cannot change at a wall join
    if (rev_ext.v_min - ir_ext.v_min).abs() > bbox_tol_mm
        || (rev_ext.v_max - ir_ext.v_max).abs() > bbox_tol_mm
    {
        return None;
    }

    // 3. Start end (u = 0): strict if free, neighbour-derived interval if joined
    let mut start_joined = false;
    let mut start_out = 0.0f64;
    let mut start_in = 0.0f64;
    let mut end_joined = false;
    let mut end_out = 0.0f64;
    let mut end_in = 0.0f64;

    for peer_k in peers {
        let Some(other) = host_walls.get(peer_k) else {
            continue;
        };
        if wall_end_joins_neighbour(hw, false, other) {
            start_joined = true;
            let (ro, ri) = joined_end_reaches_mm(hw, other);
            start_out = start_out.max(ro);
            start_in = start_in.max(ri);
        }
        if wall_end_joins_neighbour(hw, true, other) {
            end_joined = true;
            let (ro, ri) = joined_end_reaches_mm(hw, other);
            end_out = end_out.max(ro);
            end_in = end_in.max(ri);
        }
    }

    if !start_joined {
        if (rev_ext.u_min - ir_ext.u_min).abs() > bbox_tol_mm {
            return None;
        }
    } else {
        let lo = (-start_out).min(ir_ext.u_min) - bbox_tol_mm;
        let hi = start_in.max(ir_ext.u_min) + bbox_tol_mm;
        if rev_ext.u_min < lo || rev_ext.u_min > hi {
            return None;
        }
    }

    // 4. Far end (u = len): strict if free, neighbour-derived interval if joined
    if !end_joined {
        if (rev_ext.u_max - ir_ext.u_max).abs() > bbox_tol_mm {
            return None;
        }
    } else {
        let lo = (local.len - end_in).min(ir_ext.u_max) - bbox_tol_mm;
        let hi = (local.len + end_out).max(ir_ext.u_max) + bbox_tol_mm;
        if rev_ext.u_max < lo || rev_ext.u_max > hi {
            return None;
        }
    }

    Some(WallLocalCheck {
        frame: local,
        ir_ext,
        rev_ext,
    })
}

fn union_bboxes(bboxes: impl Iterator<Item = [f64; 6]>) -> Option<[f64; 6]> {
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for b in bboxes {
        any = true;
        for k in 0..3 {
            mn[k] = mn[k].min(b[k]);
            mx[k] = mx[k].max(b[k + 3]);
        }
    }
    any.then_some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

/// Exact union volume of closed meshes via pairwise AABB-filtered `subtract_mesh`
/// (handles arbitrary connected joined wall groups without a 64-part cap).
fn compute_group_union_volume(parts: &[RawMesh]) -> Option<f64> {
    if parts.is_empty() {
        return None;
    }
    let mut bboxes: Vec<Option<[f64; 6]>> = Vec::with_capacity(parts.len());
    for m in parts {
        if !mesh_is_closed(m) {
            return None;
        }
        bboxes.push(mesh_bbox(m));
    }
    let mut union_vol = 0.0;
    for i in 0..parts.len() {
        let Some(bi) = bboxes[i] else { continue };
        let mut current = parts[i].clone();
        let mut alive = true;
        for j in 0..i {
            let Some(bj) = bboxes[j] else { continue };
            if !bboxes_overlap(bi, bj) {
                continue;
            }
            match subtract_mesh(&current, &parts[j]) {
                Some(rem) if !rem.0.is_empty() && !rem.1.is_empty() => {
                    current = rem;
                }
                _ => {
                    alive = false;
                    break;
                }
            }
        }
        if alive && mesh_is_closed(&current) {
            union_vol += mesh_signed_volume(&current).abs();
        }
    }
    (union_vol > 1.0).then_some(union_vol)
}

/// Returns the set of original `sync_key`s of walls that differed individually due to join split
/// (mitre vs butt / crossing cut) and pass both per-wall invariants and connected-group checks.
fn reconcile_joined_wall_groups(
    host_walls: &HashMap<String, HostWallInfo>,
    records: &HashMap<String, JoinedWallRecord<'_>>,
    frame: &CoordFrame,
    opts: &VerifyOptions,
) -> HashSet<String> {
    // Build full adjacency over ALL straight `join_ends: true` walls in the IR (not only those
    // present in Revit), so a missing wall in a corner breaks the component's completeness check!
    let eligible_keys: Vec<String> = host_walls
        .iter()
        .filter(|(_, hw)| hw.join_ends && !hw.is_curtain && hw.arc.is_none())
        .map(|(k, _)| k.clone())
        .collect();
    let eligible_set: HashSet<&str> = eligible_keys.iter().map(String::as_str).collect();

    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for k in &eligible_keys {
        let mut peers: BTreeSet<String> = wall_joined_peers(k, host_walls)
            .into_iter()
            .filter(|p| eligible_set.contains(p.as_str()))
            .collect();
        if let Some(hw) = host_walls.get(k) {
            for other_k in &eligible_keys {
                if other_k == k || peers.contains(other_k) {
                    continue;
                }
                if let Some(ohw) = host_walls.get(other_k) {
                    if straight_walls_cross_midspan(hw, ohw) {
                        peers.insert(other_k.clone());
                    }
                }
            }
        }
        adj.insert(k.clone(), peers.into_iter().collect());
    }

    let mut visited: HashSet<String> = HashSet::new();
    let mut promoted: HashSet<String> = HashSet::new();

    let mut sorted_keys = eligible_keys;
    sorted_keys.sort();

    for start in sorted_keys {
        if !visited.insert(start.clone()) {
            continue;
        }
        let mut comp = Vec::new();
        let mut q = VecDeque::new();
        q.push_back(start);
        while let Some(cur) = q.pop_front() {
            comp.push(cur.clone());
            if let Some(neighbors) = adj.get(&cur) {
                for nb in neighbors {
                    if visited.insert(nb.clone()) {
                        q.push_back(nb.clone());
                    }
                }
            }
        }
        if comp.len() < 2 {
            continue;
        }

        // Every wall in the joined group must be present in Revit with a body.
        if !comp.iter().all(|k| records.contains_key(k)) {
            continue;
        }

        // Only run group reconciliation if at least one wall in the group failed strict per-wall check.
        let failing_in_comp: Vec<&JoinedWallRecord<'_>> = comp
            .iter()
            .filter_map(|k| records.get(k))
            .filter(|r| !r.passed_strictly)
            .collect();
        if failing_in_comp.is_empty() {
            continue;
        }

        // 1. Per-wall invariants on every wall in the group (height, side faces, free ends, joined-end bounds, materials)
        let mut wall_checks: Vec<WallLocalCheck> = Vec::with_capacity(comp.len());
        let mut all_invariants_ok = true;
        for k in &comp {
            let rec = &records[k];
            let peers = adj.get(k).map(Vec::as_slice).unwrap_or(&[]);
            match check_wall_invariants(k, rec, host_walls, peers, frame, opts.bbox_tol_mm) {
                Some(chk) => wall_checks.push(chk),
                None => {
                    all_invariants_ok = false;
                    break;
                }
            }
        }
        if !all_invariants_ok {
            continue;
        }

        // 2. Corner coverage check: every IR vertex must be covered by at least one Revit wall prism
        //    in the group, and vice versa (catches outer corner notches even when AABB & sum of volumes match).
        let ir_covered = comp.iter().all(|k| {
            records[k].ir_parts.iter().all(|m| {
                m.0.iter().all(|&p| {
                    wall_checks
                        .iter()
                        .any(|wc| wc.frame.contains_point_within(&wc.rev_ext, p, opts.bbox_tol_mm))
                })
            })
        });
        if !ir_covered {
            continue;
        }
        let rev_covered = comp.iter().all(|k| {
            records[k]
                .revit_el
                .vertices
                .as_chunks::<3>()
                .0
                .iter()
                .all(|&raw_p| {
                    let p = frame.revit_internal_to_project(raw_p);
                    wall_checks
                        .iter()
                        .any(|wc| wc.frame.contains_point_within(&wc.ir_ext, p, opts.bbox_tol_mm))
                })
        });
        if !rev_covered {
            continue;
        }

        // 3. Overall bounding box of the group within normal bbox tolerance
        let Some(ir_group_bb) = union_bboxes(comp.iter().map(|k| records[k].ir_bbox)) else {
            continue;
        };
        let Some(rev_group_bb) = union_bboxes(comp.iter().map(|k| records[k].revit_bbox)) else {
            continue;
        };
        if max_bbox_diff_mm(ir_group_bb, rev_group_bb) > opts.bbox_tol_mm {
            continue;
        }

        // 4. Group union volume within normal volume tolerance
        let mut all_ir_parts: Vec<RawMesh> = Vec::new();
        let mut all_rev_meshes: Vec<RawMesh> = Vec::new();
        let mut rev_vol_sum = 0.0;
        let mut all_rev_vols = true;
        let mut all_rev_closed = true;
        for k in &comp {
            let rec = &records[k];
            all_ir_parts.extend(rec.ir_parts.iter().cloned());
            match rec.revit_vol {
                Some(v) if v > 1.0 => rev_vol_sum += v,
                _ => {
                    all_rev_vols = false;
                    break;
                }
            }
            if all_rev_closed {
                let verts: Vec<[f64; 3]> = rec
                    .revit_el
                    .vertices
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&p| frame.revit_internal_to_project(p))
                    .collect();
                let tris: Vec<[u32; 3]> = rec.revit_el.indices.as_chunks::<3>().0.to_vec();
                let rm = (verts, tris);
                if mesh_is_closed(&rm) {
                    all_rev_meshes.push(rm);
                } else {
                    all_rev_closed = false;
                }
            }
        }
        if !all_rev_vols {
            continue;
        }
        let Some(ir_union_vol) = compute_group_union_volume(&all_ir_parts) else {
            continue;
        };
        let group_vol_diff_pct = ((rev_vol_sum - ir_union_vol).abs() / ir_union_vol) * 100.0;
        if group_vol_diff_pct > opts.volume_tol_pct {
            continue;
        }
        if all_rev_closed && all_rev_meshes.len() == comp.len() {
            if let Some(rev_union_vol) = compute_group_union_volume(&all_rev_meshes) {
                let union_diff_pct =
                    ((rev_union_vol - ir_union_vol).abs() / ir_union_vol) * 100.0;
                if union_diff_pct > opts.volume_tol_pct {
                    continue;
                }
            }
        }

        for rec in failing_in_comp {
            promoted.insert(rec.sync_key.clone());
        }
    }

    promoted
}

fn max_bbox_diff_mm(a: [f64; 6], b: [f64; 6]) -> f64 {
    (0..6)
        .map(|k| (a[k] - b[k]).abs())
        .fold(0.0f64, f64::max)
}

/// Revit measures a cylinder by its facets, whose chords stay inside the circle, by up to 1 % of the radius.
/// Only that inward difference in plan is forgiven: a shifted or a larger column still sticks out on one side.
fn round_bbox_diff_mm(ir: [f64; 6], revit: [f64; 6]) -> f64 {
    let mut seen = revit;
    for k in 0..2 {
        let sag = (ir[k + 3] - ir[k]) * 0.5 * 0.01;
        seen[k] = if (0.0..=sag).contains(&(revit[k] - ir[k])) { ir[k] } else { revit[k] };
        seen[k + 3] = if (0.0..=sag).contains(&(ir[k + 3] - revit[k + 3])) { ir[k + 3] } else { revit[k + 3] };
    }
    max_bbox_diff_mm(ir, seen)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round_bbox(b: [f64; 6]) -> [f64; 6] {
    [
        round3(b[0]),
        round3(b[1]),
        round3(b[2]),
        round3(b[3]),
        round3(b[4]),
        round3(b[5]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use bimmux_geom::axis_box;

    fn raw_mesh_to_revit_element(
        sync_key: &str,
        element_id: i64,
        kind: &str,
        mesh: &RawMesh,
        shift_internal: [f64; 3],
        materials: &[&str],
    ) -> RevitElementSnapshot {
        let mut vertices = Vec::with_capacity(mesh.0.len() * 3);
        for &[x, y, z] in &mesh.0 {
            vertices.push(x + shift_internal[0]);
            vertices.push(y + shift_internal[1]);
            vertices.push(z + shift_internal[2]);
        }
        let mut indices = Vec::with_capacity(mesh.1.len() * 3);
        for &[a, b, c] in &mesh.1 {
            indices.push(a);
            indices.push(b);
            indices.push(c);
        }
        let vol = mesh_signed_volume(mesh).abs();
        RevitElementSnapshot {
            sync_key: sync_key.to_string(),
            element_id,
            kind: kind.to_string(),
            has_geometry: true,
            solid_volume_mm3: Some(vol),
            materials: materials.iter().map(|s| s.to_string()).collect(),
            vertices,
            indices,
            ..Default::default()
        }
    }

    #[test]
    fn round_column_bbox_forgives_facets_but_not_a_shift_or_another_size() {
        let ir = [-200.0, -200.0, 0.0, 200.0, 200.0, 3600.0];
        let diff = |b| round_bbox_diff_mm(ir, b);
        assert_eq!(diff([-200.0, -198.54, 0.0, 200.0, 198.54, 3600.0]), 0.0);
        assert!((diff([-198.5, -200.0, 0.0, 201.5, 200.0, 3600.0]) - 1.5).abs() < 1e-9);
        assert!((diff([-190.0, -190.0, 0.0, 190.0, 190.0, 3600.0]) - 10.0).abs() < 1e-9);
        assert!((diff([-200.0, -200.0, 0.0, 200.0, 200.0, 3598.0]) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn arc141_matching_walls_with_joins_and_hosted_opening_pass() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "coord_system": { "origin": "project_base" },
            "system_types": [
                { "kind": "wall", "name": "Wall200", "layers": [{ "thickness_mm": 200.0, "material": "Concrete" }] }
            ],
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "grid/A", "kind": "grid", "name": "A", "curve": { "type": "line", "start": [0,0,0], "end": [0,5000,0] } },
                { "sync_key": "room/R1", "kind": "room", "name": "Office", "level": "L1", "location": [1000,1000,0] },
                {
                    "sync_key": "wall/W1", "kind": "wall", "level": "L1", "type_name": "Wall200",
                    "height": 3000.0, "join_ends": true,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "wall/W2", "kind": "wall", "level": "L1", "type_name": "Wall200",
                    "height": 3000.0, "join_ends": true,
                    "curve": { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 4000.0, 0.0] }
                },
                {
                    "sync_key": "opening/O1", "kind": "opening", "host_sync_key": "wall/W1",
                    "location": [3000.0, 0.0, 0.0], "width": 1000.0, "height": 2100.0, "sill_height": 0.0
                }
            ]
        });

        // Build exact joined+cut meshes using bimmux-geom as ground truth for Revit snapshot
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);
        let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
        let m1 = build_plain_wall_meshes("wall/w1", &ctx.host_walls["wall/w1"], &ctx);
        let m2 = build_plain_wall_meshes("wall/w2", &ctx.host_walls["wall/w2"], &ctx);

        // Merge m1 parts into one snapshot element
        let mut verts1 = Vec::new();
        let mut idx1 = Vec::new();
        let mut vol1 = 0.0;
        for m in &m1 {
            let base = (verts1.len() / 3) as u32;
            for &[x, y, z] in &m.0 {
                verts1.extend_from_slice(&[x, y, z]);
            }
            for &[a, b, c] in &m.1 {
                idx1.extend_from_slice(&[base + a, base + b, base + c]);
            }
            vol1 += mesh_signed_volume(m).abs();
        }
        let mut r1 = RevitElementSnapshot {
            sync_key: "wall/W1".to_string(),
            element_id: 101,
            kind: "wall".to_string(),
            has_geometry: true,
            solid_volume_mm3: Some(vol1),
            materials: vec!["Concrete".to_string()],
            vertices: verts1,
            indices: idx1,
            ..Default::default()
        };
        let r2 = raw_mesh_to_revit_element("wall/W2", 102, "wall", &m2[0], [0.0; 3], &["Concrete"]);
        r1.element_id = 101;

        let snap = RevitVerifySnapshot {
            document: "TestModel".to_string(),
            elements: vec![
                r1,
                r2,
                RevitElementSnapshot {
                    sync_key: "level/L1".to_string(),
                    element_id: 103,
                    kind: "level".to_string(),
                    has_geometry: false,
                    ..Default::default()
                },
                RevitElementSnapshot {
                    sync_key: "grid/A".to_string(),
                    element_id: 104,
                    kind: "grid".to_string(),
                    has_geometry: false,
                    ..Default::default()
                },
                RevitElementSnapshot {
                    sync_key: "room/R1".to_string(),
                    element_id: 105,
                    kind: "room".to_string(),
                    has_geometry: false,
                    ..Default::default()
                },
                RevitElementSnapshot {
                    sync_key: "opening/O1".to_string(),
                    element_id: 106,
                    kind: "opening".to_string(),
                    has_geometry: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let report = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(report.passed, "report={:?}", report);
        assert_eq!(report.summary.matched_ok, 2);
        assert_eq!(report.summary.differing, 0);
        assert_eq!(report.summary.missing_in_revit, 0);
        // level, grid, room, opening are present in Revit -> skipped and NEVER counted as matched_ok
        assert_eq!(report.summary.skipped, 4);
    }

    #[test]
    fn arc141_missing_level_grid_room_opening_reported_in_missing_in_revit() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "grid/A", "kind": "grid", "name": "A", "curve": { "type": "line", "start": [0,0,0], "end": [0,5000,0] } },
                { "sync_key": "room/R1", "kind": "room", "name": "Office", "level": "L1", "location": [1000,1000,0] },
                { "sync_key": "area/A1", "kind": "area", "name": "Zone1", "level": "L1", "location": [1000,1000,0] },
                {
                    "sync_key": "wall/W1", "kind": "wall", "level": "L1", "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "opening/O1", "kind": "opening", "host_sync_key": "wall/W1",
                    "location": [2000.0, 0.0, 0.0], "width": 1000.0, "height": 2000.0, "sill_height": 0.0
                }
            ]
        });

        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);
        let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
        let m1 = build_plain_wall_meshes("wall/w1", &ctx.host_walls["wall/w1"], &ctx);
        let mut verts = Vec::new();
        let mut idx = Vec::new();
        let mut vol = 0.0;
        for m in &m1 {
            let base = (verts.len() / 3) as u32;
            for &[x, y, z] in &m.0 {
                verts.extend_from_slice(&[x, y, z]);
            }
            for &[a, b, c] in &m.1 {
                idx.extend_from_slice(&[base + a, base + b, base + c]);
            }
            vol += mesh_signed_volume(m).abs();
        }

        // Only wall/W1 and level/L1 exist in Revit; grid/A, room/R1, area/A1, opening/O1 are missing!
        let snap = RevitVerifySnapshot {
            document: "MissingNonSolidDoc".to_string(),
            elements: vec![
                RevitElementSnapshot {
                    sync_key: "wall/W1".to_string(),
                    element_id: 901,
                    kind: "wall".to_string(),
                    has_geometry: true,
                    solid_volume_mm3: Some(vol),
                    vertices: verts,
                    indices: idx,
                    ..Default::default()
                },
                RevitElementSnapshot {
                    sync_key: "level/L1".to_string(),
                    element_id: 902,
                    kind: "level".to_string(),
                    has_geometry: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let report = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(!report.passed);
        assert_eq!(report.summary.matched_ok, 1);
        assert_eq!(report.summary.skipped, 1);
        assert_eq!(report.skipped[0].sync_key, "level/L1");
        assert_eq!(report.skipped[0].revit_id, Some(902));
        let missing_keys: Vec<&str> = report
            .missing_in_revit
            .iter()
            .map(|m| m.sync_key.as_str())
            .collect();
        assert_eq!(
            missing_keys,
            vec!["area/A1", "grid/A", "opening/O1", "room/R1"]
        );
    }

    fn make_revit_prism_element(
        sync_key: &str,
        element_id: i64,
        ring_xy_internal: &[[f64; 2]],
        z0_internal: f64,
        z1_internal: f64,
        solid_volume_mm3: f64,
        materials: &[&str],
    ) -> RevitElementSnapshot {
        let mesh = extruded_polygon_prism_with_holes(ring_xy_internal, &[], z0_internal, z1_internal)
            .expect("valid prism");
        let mut el = raw_mesh_to_revit_element(
            sync_key,
            element_id,
            "wall",
            &mesh,
            [0.0; 3],
            materials,
        );
        el.solid_volume_mm3 = Some(solid_volume_mm3);
        el
    }

    fn make_revit_box_wall(
        sync_key: &str,
        element_id: i64,
        min_internal: [f64; 3],
        max_internal: [f64; 3],
        solid_volume_mm3: f64,
        materials: &[&str],
    ) -> RevitElementSnapshot {
        let mesh = axis_box(min_internal, max_internal);
        let mut el = raw_mesh_to_revit_element(
            sync_key,
            element_id,
            "wall",
            &mesh,
            [0.0; 3],
            materials,
        );
        el.solid_volume_mm3 = Some(solid_volume_mm3);
        el
    }

    fn build_measured_joins_ir() -> Value {
        json!({
            "schema_version": "0.3",
            "units": "mm",
            "coord_system": { "origin": "internal", "offset": [0, 0, 0], "rotation_deg": 0 },
            "source": { "id": "joins-live", "tool": "t" },
            "materials": [{ "name": "J C" }, { "name": "J I" }],
            "system_types": [
                { "kind": "wall", "name": "J200", "layers": [{ "thickness_mm": 200.0, "material": "J C" }] },
                { "kind": "wall", "name": "J100", "layers": [{ "thickness_mm": 100.0, "material": "J C" }] },
                { "kind": "wall", "name": "J350", "layers": [{ "thickness_mm": 150.0, "material": "J I" }, { "thickness_mm": 200.0, "material": "J C" }] }
            ],
            "elements": [
                { "sync_key": "j/l", "kind": "level", "name": "J1", "elevation": 50000.0 },
                { "sync_key": "j/rect/s", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [60000.0, 0.0, 50000.0], "end": [64000.0, 0.0, 50000.0] } },
                { "sync_key": "j/rect/e", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [64000.0, 0.0, 50000.0], "end": [64000.0, 3000.0, 50000.0] } },
                { "sync_key": "j/rect/n", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [64000.0, 3000.0, 50000.0], "end": [60000.0, 3000.0, 50000.0] } },
                { "sync_key": "j/rect/w", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [60000.0, 3000.0, 50000.0], "end": [60000.0, 0.0, 50000.0] } },
                { "sync_key": "j/T/through", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [68000.0, 0.0, 50000.0], "end": [72000.0, 0.0, 50000.0] } },
                { "sync_key": "j/T/stem", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [70000.0, 0.0, 50000.0], "end": [70000.0, 3000.0, 50000.0] } },
                { "sync_key": "j/X/a", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [76000.0, 1500.0, 50000.0], "end": [80000.0, 1500.0, 50000.0] } },
                { "sync_key": "j/X/b", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [78000.0, 0.0, 50000.0], "end": [78000.0, 3000.0, 50000.0] } },
                { "sync_key": "j/Lmix/200", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [84000.0, 0.0, 50000.0], "end": [88000.0, 0.0, 50000.0] } },
                { "sync_key": "j/Lmix/100", "kind": "wall", "level": "J1", "type_name": "J100", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [88000.0, 0.0, 50000.0], "end": [88000.0, 3000.0, 50000.0] } },
                { "sync_key": "j/Lheight/3000", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [92000.0, 0.0, 50000.0], "end": [96000.0, 0.0, 50000.0] } },
                { "sync_key": "j/Lheight/1200", "kind": "wall", "level": "J1", "type_name": "J200", "height": 1200.0, "join_ends": true, "curve": { "type": "line", "start": [96000.0, 0.0, 50000.0], "end": [96000.0, 3000.0, 50000.0] } },
                { "sync_key": "j/Llayer/a", "kind": "wall", "level": "J1", "type_name": "J350", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [100000.0, 0.0, 50000.0], "end": [104000.0, 0.0, 50000.0] } },
                { "sync_key": "j/Llayer/b", "kind": "wall", "level": "J1", "type_name": "J350", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [104000.0, 0.0, 50000.0], "end": [104000.0, 3000.0, 50000.0] } },
                { "sync_key": "j/L45/a", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [108000.0, 0.0, 50000.0], "end": [112000.0, 0.0, 50000.0] } },
                { "sync_key": "j/L45/b", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [112000.0, 0.0, 50000.0], "end": [114000.0, 2000.0, 50000.0] } },
                { "sync_key": "j/free/a", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": false, "curve": { "type": "line", "start": [116000.0, 0.0, 50000.0], "end": [120000.0, 0.0, 50000.0] } },
                { "sync_key": "j/free/b", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": false, "curve": { "type": "line", "start": [120000.0, 0.0, 50000.0], "end": [120000.0, 3000.0, 50000.0] } }
            ]
        })
    }

    #[test]
    fn arc141_joined_wall_butt_joints_and_crossings_pass_with_measured_revit_numbers() {
        let ir = build_measured_joins_ir();
        // Measured Revit 2026 butt-joint geometry & volumes with PBP = [1000, 2000, 500]
        let pbp = BasePointMm { x_mm: 1000.0, y_mm: 2000.0, z_mm: 500.0, angle_deg: 0.0 };
        let z0 = 50000.0;
        let z1 = 53000.0;
        let snap = RevitVerifySnapshot {
            document: "pbp".to_string(),
            project_base_point: Some(pbp),
            elements: vec![
                RevitElementSnapshot {
                    sync_key: "j/l".to_string(),
                    element_id: 8527,
                    kind: "level".to_string(),
                    has_geometry: false,
                    ..Default::default()
                },
                // Closed rectangle 200/200 (s runs through both ends, w stops at both ends, e & n butt one end)
                make_revit_box_wall("j/rect/s", 8558, [59900.0, -100.0, z0], [64100.0, 100.0, z1], 2_520_000_000.0, &["J C"]),
                make_revit_box_wall("j/rect/e", 8559, [63900.0, 100.0, z0], [64100.0, 3100.0, z1], 1_800_000_000.0, &["J C"]),
                make_revit_box_wall("j/rect/n", 8560, [59900.0, 2900.0, z0], [63900.0, 3100.0, z1], 2_400_000_000.0, &["J C"]),
                make_revit_box_wall("j/rect/w", 8561, [59900.0, 100.0, z0], [60100.0, 2900.0, z1], 1_680_000_000.0, &["J C"]),
                // T joint (no difference)
                make_revit_box_wall("j/T/through", 8562, [68000.0, -100.0, z0], [72000.0, 100.0, z1], 2_400_000_000.0, &["J C"]),
                make_revit_box_wall("j/T/stem", 8563, [69900.0, 100.0, z0], [70100.0, 3000.0, z1], 1_740_000_000.0, &["J C"]),
                // X crossing in mid-span (Revit cuts crossing out of b: 2.40 + 1.68 = 4.08 m3)
                make_revit_box_wall("j/X/a", 8564, [76000.0, 1400.0, z0], [80000.0, 1600.0, z1], 2_400_000_000.0, &["J C"]),
                make_revit_box_wall("j/X/b", 8565, [77900.0, 0.0, z0], [78100.0, 3000.0, z1], 1_680_000_000.0, &["J C"]),
                // L 200/100 mixed thickness
                make_revit_box_wall("j/Lmix/200", 8566, [84000.0, -100.0, z0], [88050.0, 100.0, z1], 2_430_000_000.0, &["J C"]),
                make_revit_box_wall("j/Lmix/100", 8567, [87950.0, 100.0, z0], [88050.0, 3000.0, z1], 870_000_000.0, &["J C"]),
                // L heights 3000/1200
                make_revit_box_wall("j/Lheight/3000", 8568, [92000.0, -100.0, z0], [96100.0, 100.0, z1], 2_460_000_000.0, &["J C"]),
                make_revit_box_wall("j/Lheight/1200", 8569, [95900.0, 100.0, z0], [96100.0, 3000.0, 51200.0], 696_000_000.0, &["J C"]),
                // L layered 350 mm
                make_revit_box_wall("j/Llayer/a", 8570, [100000.0, -175.0, z0], [104175.0, 175.0, z1], 4_383_750_000.0, &["J C", "J I"]),
                make_revit_box_wall("j/Llayer/b", 8571, [103825.0, 175.0, z0], [104175.0, 3000.0, z1], 2_966_250_000.0, &["J C", "J I"]),
                // L 45 degree corner (wall a runs through to b's outer face; wall b stops at a's inner face y=100)
                make_revit_prism_element(
                    "j/L45/a",
                    8572,
                    &[
                        [108000.0, -100.0],
                        [112041.421, -100.0],
                        [112241.421, 100.0],
                        [108000.0, 100.0],
                    ],
                    z0,
                    z1,
                    2_484_852_813.74,
                    &["J C"],
                ),
                make_revit_prism_element(
                    "j/L45/b",
                    8573,
                    &[
                        [112241.421, 100.0],
                        [114070.711, 1929.289],
                        [113929.289, 2070.711],
                        [111958.579, 100.0],
                    ],
                    z0,
                    z1,
                    1_612_203_461.11,
                    &["J C"],
                ),
                // Free unjoined walls (join_ends: false)
                make_revit_box_wall("j/free/a", 8574, [116000.0, -100.0, z0], [120000.0, 100.0, z1], 2_400_000_000.0, &["J C"]),
                make_revit_box_wall("j/free/b", 8575, [119900.0, 0.0, z0], [120100.0, 3000.0, z1], 1_800_000_000.0, &["J C"]),
            ],
            ..Default::default()
        };

        let report = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(report.passed, "measured joins should pass: {:?}", report);
        assert_eq!(report.summary.matched_ok, 18);
        assert_eq!(report.summary.matched_via_wall_joins, 13);
        assert_eq!(report.summary.differing, 0);
        assert_eq!(report.summary.missing_in_revit, 0);
        assert_eq!(report.summary.skipped, 1);
    }

    #[test]
    fn arc141_joined_wall_error_cases_still_fail_strictly() {
        let base_l_ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "l/a", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] } },
                { "sync_key": "l/b", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 3000.0, 0.0] } }
            ]
        });

        // Baseline valid butt joint: a runs to x=4100 (2.46 m3), b stops at y=100 (1.74 m3), sum=4.20 m3
        let good_a = make_revit_box_wall("l/a", 1, [0.0, -100.0, 0.0], [4100.0, 100.0, 3000.0], 2_460_000_000.0, &[]);
        let good_b = make_revit_box_wall("l/b", 2, [3900.0, 100.0, 0.0], [4100.0, 3000.0, 3000.0], 1_740_000_000.0, &[]);
        let good_snap = RevitVerifySnapshot { document: "GoodL".into(), elements: vec![good_a.clone(), good_b.clone()], ..Default::default() };
        let good_rep = verify_ir_against_revit(&base_l_ir, &good_snap, &VerifyOptions::default());
        assert!(good_rep.passed, "baseline L butt joint must pass: {:?}", good_rep);
        assert_eq!(good_rep.summary.matched_via_wall_joins, 2);

        // Error 1: Wall B moved 5 mm sideways (+X)
        let moved_b = make_revit_box_wall("l/b", 2, [3905.0, 100.0, 0.0], [4105.0, 3000.0, 3000.0], 1_740_000_000.0, &[]);
        let rep1 = verify_ir_against_revit(
            &base_l_ir,
            &RevitVerifySnapshot { document: "ErrSideways".into(), elements: vec![good_a.clone(), moved_b], ..Default::default() },
            &VerifyOptions::default(),
        );
        assert!(!rep1.passed, "5 mm sideways shift must fail");
        assert!(rep1.differing.iter().any(|d| d.sync_key == "l/b"));

        // Error 2: Wall B 50 mm too low
        let low_b = make_revit_box_wall("l/b", 2, [3900.0, 100.0, 0.0], [4100.0, 3000.0, 2950.0], 1_711_000_000.0, &[]);
        let rep2 = verify_ir_against_revit(
            &base_l_ir,
            &RevitVerifySnapshot { document: "ErrLow".into(), elements: vec![good_a.clone(), low_b], ..Default::default() },
            &VerifyOptions::default(),
        );
        assert!(!rep2.passed, "50 mm too low must fail");
        assert!(rep2.differing.iter().any(|d| d.sync_key == "l/b"));

        // Error 3: Wall B missing in Revit
        let rep3 = verify_ir_against_revit(
            &base_l_ir,
            &RevitVerifySnapshot { document: "ErrMissing".into(), elements: vec![good_a.clone()], ..Default::default() },
            &VerifyOptions::default(),
        );
        assert!(!rep3.passed, "missing corner wall must fail");
        assert_eq!(rep3.missing_in_revit.len(), 1);
        assert_eq!(rep3.missing_in_revit[0].sync_key, "l/b");

        // Error 4a: Real 20 mm gap in the corner (wall B stops at y=120 instead of y=100)
        let gap_b = make_revit_box_wall("l/b", 2, [3900.0, 120.0, 0.0], [4100.0, 3000.0, 3000.0], 1_728_000_000.0, &[]);
        let rep4a = verify_ir_against_revit(
            &base_l_ir,
            &RevitVerifySnapshot { document: "ErrGap".into(), elements: vec![good_a.clone(), gap_b], ..Default::default() },
            &VerifyOptions::default(),
        );
        assert!(!rep4a.passed, "20 mm corner gap must fail");

        // Error 4b: Real outer corner notch (both walls stop at centerline: a ends at x=4000, b starts at y=0 -> 100x100 notch)
        let notch_a = make_revit_box_wall("l/a", 1, [0.0, -100.0, 0.0], [4000.0, 100.0, 3000.0], 2_400_000_000.0, &[]);
        let notch_b = make_revit_box_wall("l/b", 2, [3900.0, 0.0, 0.0], [4100.0, 3000.0, 3000.0], 1_800_000_000.0, &[]);
        let rep4b = verify_ir_against_revit(
            &base_l_ir,
            &RevitVerifySnapshot { document: "ErrNotch".into(), elements: vec![notch_a, notch_b], ..Default::default() },
            &VerifyOptions::default(),
        );
        assert!(!rep4b.passed, "outer corner notch must fail even when sum of volumes matches");

        // Bonus: Walls with join_ends=false MUST keep strict per-wall comparison (no group forgiveness)
        let unjoined_ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "u/a", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": false, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] } },
                { "sync_key": "u/b", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": false, "curve": { "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 3000.0, 0.0] } }
            ]
        });
        let butt_u_a = make_revit_box_wall("u/a", 11, [0.0, -100.0, 0.0], [4100.0, 100.0, 3000.0], 2_460_000_000.0, &[]);
        let butt_u_b = make_revit_box_wall("u/b", 12, [3900.0, 100.0, 0.0], [4100.0, 3000.0, 3000.0], 1_740_000_000.0, &[]);
        let rep_unjoined = verify_ir_against_revit(
            &unjoined_ir,
            &RevitVerifySnapshot { document: "Unjoined".into(), elements: vec![butt_u_a, butt_u_b], ..Default::default() },
            &VerifyOptions::default(),
        );
        assert!(!rep_unjoined.passed, "join_ends=false walls must stay strictly compared");
        assert_eq!(rep_unjoined.summary.matched_via_wall_joins, 0);
    }

    #[test]
    fn arc141_detects_bbox_shift_volume_loss_material_mismatch_missing_and_no_body() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/shifted", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                    "material": "Brick",
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "wall/no_body", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
                },
                {
                    "sync_key": "wall/missing", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [4000.0, 4000.0, 0.0] }
                }
            ]
        });

        // Shifted by 50 mm in Z, half volume, wrong material
        let wrong_mesh = axis_box([0.0, -100.0, 50.0], [4000.0, 100.0, 3050.0]);
        let mut r_shifted = raw_mesh_to_revit_element(
            "wall/shifted",
            201,
            "wall",
            &wrong_mesh,
            [0.0; 3],
            &["Concrete"],
        );
        r_shifted.solid_volume_mm3 = Some(r_shifted.solid_volume_mm3.unwrap() * 0.5);

        let r_empty = RevitElementSnapshot {
            sync_key: "wall/no_body".to_string(),
            element_id: 202,
            kind: "wall".to_string(),
            has_geometry: false,
            ..Default::default()
        };

        let snap = RevitVerifySnapshot {
            document: "BrokenModel".to_string(),
            elements: vec![r_shifted, r_empty],
            ..Default::default()
        };

        let report = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(!report.passed);
        assert_eq!(report.summary.matched_ok, 0);
        assert_eq!(report.summary.missing_in_revit, 1);
        assert_eq!(report.missing_in_revit[0].sync_key, "wall/missing");
        assert_eq!(report.summary.no_body, 1);
        assert_eq!(report.summary.differing, 2);

        let d_shifted = report
            .differing
            .iter()
            .find(|d| d.sync_key == "wall/shifted")
            .unwrap();
        assert_eq!(d_shifted.revit_id, 201);
        assert!(d_shifted.reasons.contains(&"bbox".to_string()));
        assert!(d_shifted.reasons.contains(&"volume".to_string()));
        assert!(d_shifted.reasons.contains(&"materials".to_string()));
        assert!((d_shifted.bbox_diff_mm.unwrap() - 50.0).abs() < 1e-2);
        assert_eq!(d_shifted.missing_materials, vec!["Brick".to_string()]);

        let d_empty = report
            .differing
            .iter()
            .find(|d| d.sync_key == "wall/no_body")
            .unwrap();
        assert_eq!(d_empty.revit_id, 202);
        assert_eq!(d_empty.reasons, vec!["no_body".to_string()]);
    }

    #[test]
    fn arc141_shifted_project_base_point_handles_both_project_base_and_internal_origins() {
        let pbp = BasePointMm {
            x_mm: 1000.0,
            y_mm: 2000.0,
            z_mm: 500.0,
            angle_deg: 0.0,
        };
        let box_proj = axis_box([0.0, -100.0, 0.0], [3000.0, 100.0, 3000.0]);

        // Case 1: origin = project_base -> Revit places it at internal = project + PBP
        let ir_pbp = json!({
            "schema_version": "0.3",
            "units": "mm",
            "coord_system": { "origin": "project_base" },
            "elements": [{
                "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
            }]
        });
        let snap_pbp = RevitVerifySnapshot {
            document: "ShiftedPbp".to_string(),
            project_base_point: Some(pbp.clone()),
            elements: vec![raw_mesh_to_revit_element(
                "wall/W1",
                301,
                "wall",
                &box_proj,
                [1000.0, 2000.0, 500.0],
                &[],
            )],
            ..Default::default()
        };
        let rep1 = verify_ir_against_revit(&ir_pbp, &snap_pbp, &VerifyOptions::default());
        assert!(rep1.passed, "project_base should pass: {:?}", rep1);
        assert_eq!(rep1.project_base_point_mm, [1000.0, 2000.0, 500.0]);

        // Case 2: origin = internal -> IR coords ARE internal coords [1000..4000, 2000, 500..3500]
        let ir_internal = json!({
            "schema_version": "0.3",
            "units": "mm",
            "coord_system": { "origin": "internal" },
            "elements": [{
                "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                "curve": { "type": "line", "start": [1000.0, 2000.0, 500.0], "end": [4000.0, 2000.0, 500.0] }
            }]
        });
        let rep2 = verify_ir_against_revit(&ir_internal, &snap_pbp, &VerifyOptions::default());
        assert!(rep2.passed, "internal origin should pass: {:?}", rep2);

        // Case 3: origin = internal, but IR wrote Z=0 instead of Z=500 -> 500 mm Z mismatch detected!
        let ir_wrong_z = json!({
            "schema_version": "0.3",
            "units": "mm",
            "coord_system": { "origin": "internal" },
            "elements": [{
                "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                "curve": { "type": "line", "start": [1000.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
            }]
        });
        let rep3 = verify_ir_against_revit(&ir_wrong_z, &snap_pbp, &VerifyOptions::default());
        assert!(!rep3.passed);
        assert!((rep3.differing[0].bbox_diff_mm.unwrap() - 500.0).abs() < 1e-2);
    }

    #[test]
    fn arc141_joined_overlapping_bodies_accept_either_sum_or_union_volume() {
        // Two overlapping extrusions inside one parametric family:
        // Box A: [0..1000, 0..200, 0..200] -> vol = 40,000,000 mm^3
        // Box B: [500..1500, 0..200, 0..200] -> vol = 40,000,000 mm^3
        // Overlap: [500..1000, 0..200, 0..200] -> vol = 20,000,000 mm^3
        // Sum = 80,000,000 mm^3; Union = 60,000,000 mm^3
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "fam/overlap",
                "name": "OverlapFam",
                "category": "OST_GenericModel",
                "parametric": {
                    "forms": [
                        { "kind": "box_extrusion", "x_min": "0", "x_max": "1000", "y_min": "0", "y_max": "200", "z_min": "0", "z_max": "200", "material": "Steel" },
                        { "kind": "box_extrusion", "x_min": "500", "x_max": "1500", "y_min": "0", "y_max": "200", "z_min": "0", "z_max": "200", "material": "Steel" }
                    ]
                }
            }],
            "elements": [{
                "sync_key": "inst/1",
                "kind": "family_instance",
                "family_ref": "fam/overlap",
                "location": [0.0, 0.0, 0.0]
            }]
        });

        let union_box = axis_box([0.0, 0.0, 0.0], [1500.0, 200.0, 200.0]);
        // Revit returns union volume (60e6) -> PASS
        let r_union =
            raw_mesh_to_revit_element("inst/1", 401, "family_instance", &union_box, [0.0; 3], &["Steel"]);
        let snap_union = RevitVerifySnapshot {
            document: "UnionDoc".to_string(),
            elements: vec![r_union.clone()],
            ..Default::default()
        };
        let rep_union = verify_ir_against_revit(&ir, &snap_union, &VerifyOptions::default());
        assert!(rep_union.passed, "union volume should pass: {:?}", rep_union);

        // Revit returns sum volume (80e6) -> ALSO PASS
        let mut r_sum = r_union;
        r_sum.solid_volume_mm3 = Some(80_000_000.0);
        let snap_sum = RevitVerifySnapshot {
            document: "SumDoc".to_string(),
            elements: vec![r_sum],
            ..Default::default()
        };
        let rep_sum = verify_ir_against_revit(&ir, &snap_sum, &VerifyOptions::default());
        assert!(rep_sum.passed, "sum volume should pass: {:?}", rep_sum);
    }

    #[test]
    fn arc141_library_families_are_skipped_never_matched_but_checked_for_presence() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "fam/lib_door",
                "name": "LibDoor",
                "category": "OST_Doors",
                "resolve": { "target_family": "M_Single-Flush" }
            }],
            "elements": [
                { "sync_key": "door/present", "kind": "family_instance", "family_ref": "fam/lib_door", "location": [0,0,0] },
                { "sync_key": "door/missing", "kind": "family_instance", "family_ref": "fam/lib_door", "location": [2000,0,0] },
                { "sync_key": "furn/no_ref", "kind": "family_instance", "family_name": "Desk", "type_name": "1500mm", "location": [3000,0,0] }
            ]
        });

        let dummy_box = axis_box([0.0, 0.0, 0.0], [900.0, 100.0, 2100.0]);
        let snap = RevitVerifySnapshot {
            document: "LibDoc".to_string(),
            elements: vec![
                raw_mesh_to_revit_element("door/present", 501, "door", &dummy_box, [0.0; 3], &[]),
                raw_mesh_to_revit_element("furn/no_ref", 502, "family_instance", &dummy_box, [0.0; 3], &[]),
            ],
            ..Default::default()
        };

        let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(!rep.passed);
        assert_eq!(rep.summary.matched_ok, 0); // library families NEVER counted as matched!
        assert_eq!(rep.summary.skipped, 2);
        assert_eq!(rep.summary.missing_in_revit, 1);
        assert_eq!(rep.missing_in_revit[0].sync_key, "door/missing");
    }

    #[test]
    fn arc141_curtain_wall_with_panels_mullions_and_door_cell_passes() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "system_types": [
                { "kind": "mullion", "name": "M50x100", "width_mm": 50.0, "depth_mm": 100.0, "material": "Aluminum" },
                { "kind": "curtain_panel", "name": "Glazing24", "thickness_mm": 24.0, "material": "Glass" },
                {
                    "kind": "wall",
                    "name": "Storefront",
                    "curtain": {
                        "panel": "Glazing24",
                        "mullions": {
                            "left": "M50x100", "right": "M50x100", "bottom": "M50x100",
                            "top": "M50x100", "vertical": "M50x100", "horizontal": "M50x100"
                        }
                    }
                }
            ],
            "elements": [
                {
                    "sync_key": "cw/1",
                    "kind": "wall",
                    "type_name": "Storefront",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                    "curtain": {
                        "columns": [1000.0, 1000.0],
                        "rows": [2200.0, 800.0],
                        "remove_mullions": [{ "column": 0, "row": 0, "side": "bottom" }]
                    }
                },
                {
                    "sync_key": "cw/door1",
                    "kind": "family_instance",
                    "family_name": "CurtainDoor",
                    "type_name": "1000x2200",
                    "host_sync_key": "cw/1",
                    "cell": { "column": 0, "row": 0 }
                }
            ]
        });

        let lvl_z = HashMap::new();
        let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
        let hw = &ctx.host_walls["cw/1"];
        let cparts = curtain_parts(&ir["elements"][0], &ctx.curtain, 1.0).unwrap();
        let mut verts = Vec::new();
        let mut indices = Vec::new();
        let mut vol = 0.0;
        for part in cparts {
            let m = part.mesh(hw.p0, hw.dir_xy);
            let base = (verts.len() / 3) as u32;
            for &[x, y, z] in &m.0 {
                verts.extend_from_slice(&[x, y, z]);
            }
            for &[a, b, c] in &m.1 {
                indices.extend_from_slice(&[base + a, base + b, base + c]);
            }
            vol += mesh_signed_volume(&m).abs();
        }
        let cw_snap = RevitElementSnapshot {
            sync_key: "cw/1".to_string(),
            element_id: 601,
            kind: "wall".to_string(),
            has_geometry: true,
            is_curtain_wall: true,
            solid_volume_mm3: Some(vol),
            materials: vec!["Aluminum".to_string(), "Glass".to_string()],
            vertices: verts,
            indices,
            ..Default::default()
        };
        let door_box = axis_box([0.0, -50.0, 0.0], [1000.0, 50.0, 2200.0]);
        let door_snap =
            raw_mesh_to_revit_element("cw/door1", 602, "door", &door_box, [0.0; 3], &[]);

        let snap = RevitVerifySnapshot {
            document: "CurtainDoc".to_string(),
            elements: vec![cw_snap, door_snap],
            ..Default::default()
        };

        let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(rep.passed, "curtain wall verify should pass: {:?}", rep);
        assert_eq!(rep.summary.matched_ok, 1); // cw/1 matched
        assert_eq!(rep.summary.skipped, 1); // cw/door1 is library family without family_ref
    }

    #[test]
    fn arc141_custom_tolerances_and_opening_only_family_and_cli_args() {
        use crate::cli_args::{Cli, Commands};
        use clap::Parser;

        let parsed = Cli::try_parse_from([
            "bimmux",
            "verify",
            "model.ir.json",
            "--bbox-tol-mm",
            "2.5",
            "--volume-tol-pct",
            "1.5",
            "--no-materials",
        ])
        .unwrap();
        match parsed.command {
            Commands::Verify(v) => {
                assert_eq!(v.bbox_tol_mm, 2.5);
                assert_eq!(v.volume_tol_pct, 1.5);
                assert!(v.no_materials);
            }
            _ => panic!("expected Verify"),
        }

        // Opening-only family (plain wall opening window with empty forms) should be skipped, not no_body
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "fam/plain_opening",
                "name": "PlainOpening",
                "category": "OST_Windows",
                "parametric": {
                    "forms": [],
                    "opening_cut": { "width": "1000", "height": "2000" }
                }
            }],
            "elements": [
                {
                    "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "win/open1", "kind": "family_instance", "family_ref": "fam/plain_opening",
                    "host_sync_key": "wall/W1", "location": [1500.0, 0.0, 0.0]
                }
            ]
        });

        let lvl_z = HashMap::new();
        let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
        let w_meshes = build_plain_wall_meshes("wall/w1", &ctx.host_walls["wall/w1"], &ctx);
        // Slightly off by 1.5 mm -> fails default 1.0 mm tol, passes 2.5 mm tol
        let mut verts = Vec::new();
        let mut idx = Vec::new();
        let mut vol = 0.0;
        for m in &w_meshes {
            let base = (verts.len() / 3) as u32;
            for &[x, y, z] in &m.0 {
                verts.extend_from_slice(&[x + 1.5, y, z]);
            }
            for &[a, b, c] in &m.1 {
                idx.extend_from_slice(&[base + a, base + b, base + c]);
            }
            vol += mesh_signed_volume(m).abs();
        }
        let snap = RevitVerifySnapshot {
            document: "TolDoc".to_string(),
            elements: vec![
                RevitElementSnapshot {
                    sync_key: "wall/W1".to_string(),
                    element_id: 701,
                    kind: "wall".to_string(),
                    has_geometry: true,
                    solid_volume_mm3: Some(vol),
                    vertices: verts,
                    indices: idx,
                    ..Default::default()
                },
                RevitElementSnapshot {
                    sync_key: "win/open1".to_string(),
                    element_id: 702,
                    kind: "window".to_string(),
                    has_geometry: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let strict_rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(!strict_rep.passed);
        assert_eq!(strict_rep.summary.skipped, 1);
        assert_eq!(strict_rep.skipped[0].reason, "opening_only_family");

        let loose_rep = verify_ir_against_revit(
            &ir,
            &snap,
            &VerifyOptions {
                bbox_tol_mm: 2.5,
                volume_tol_pct: 1.5,
                check_materials: false,
            },
        );
        assert!(loose_rep.passed, "loose_rep={:?}", loose_rep);
        assert_eq!(loose_rep.summary.matched_ok, 1);
        assert_eq!(loose_rep.summary.skipped, 1);
    }

    #[test]
    fn sloped_toposolid_with_hole_verifies_exact_bbox_and_volume() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "system_types": [
                {
                    "kind": "toposolid",
                    "name": "Lawn",
                    "thickness_mm": 200.0,
                    "layers": [
                        { "function": "structure", "material": "Grass", "thickness_mm": 200.0 }
                    ]
                }
            ],
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                {
                    "kind": "toposolid",
                    "sync_key": "site/terrain",
                    "level": "Level 1",
                    "type_name": "Lawn",
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [10000.0, 0.0, 0.0] },
                        { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [10000.0, 8000.0, 0.0] },
                        { "type": "line", "start": [10000.0, 8000.0, 0.0], "end": [0.0, 8000.0, 0.0] },
                        { "type": "line", "start": [0.0, 8000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ],
                    "openings": [
                        {
                            "boundary": [
                                { "type": "line", "start": [4000.0, 3000.0, 0.0], "end": [6000.0, 3000.0, 0.0] },
                                { "type": "line", "start": [6000.0, 3000.0, 0.0], "end": [6000.0, 5000.0, 0.0] },
                                { "type": "line", "start": [6000.0, 5000.0, 0.0], "end": [4000.0, 5000.0, 0.0] },
                                { "type": "line", "start": [4000.0, 5000.0, 0.0], "end": [4000.0, 3000.0, 0.0] }
                            ]
                        }
                    ],
                    "points": [
                        [0.0, 0.0, -1000.0],
                        [0.0, 8000.0, -1000.0],
                        [10000.0, 0.0, 0.0],
                        [10000.0, 8000.0, 0.0],
                        [4000.0, 3000.0, -600.0],
                        [6000.0, 3000.0, -400.0],
                        [6000.0, 5000.0, -400.0],
                        [4000.0, 5000.0, -600.0]
                    ]
                }
            ]
        });

        let outer = vec![[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]];
        let hole = vec![[4000.0, 3000.0], [6000.0, 3000.0], [6000.0, 5000.0], [4000.0, 5000.0]];
        let sloped_mesh = build_toposolid_mesh(
            &outer,
            std::slice::from_ref(&hole),
            &ir["elements"][1],
            1.0,
            0.0,
            200.0,
        )
        .expect("sloped toposolid mesh");
        let lvl_snap = RevitElementSnapshot {
            sync_key: "lvl/1".to_string(),
            element_id: 800,
            kind: "level".to_string(),
            ..Default::default()
        };
        let sloped_snap = RevitVerifySnapshot {
            document: "TerrainDoc".to_string(),
            elements: vec![
                lvl_snap.clone(),
                raw_mesh_to_revit_element(
                    "site/terrain",
                    801,
                    "toposolid",
                    &sloped_mesh,
                    [0.0; 3],
                    &["Grass"],
                ),
            ],
            ..Default::default()
        };

        let rep = verify_ir_against_revit(&ir, &sloped_snap, &VerifyOptions::default());
        assert!(rep.passed, "sloped terrain verify should pass: {:?}", rep);
        assert_eq!(rep.summary.matched_ok, 1);
        assert_eq!(rep.summary.volume_compared, 1);
        assert_eq!(rep.summary.materials_compared, 1);
        assert_eq!(rep.summary.materials_mismatch, 0);

        // Verify that a flat prism snapshot at -200..0 fails bbox verification against the sloped IR.
        let flat_mesh =
            extruded_polygon_prism_with_holes(&outer, std::slice::from_ref(&hole), -200.0, 0.0)
                .unwrap();
        let flat_snap = RevitVerifySnapshot {
            document: "TerrainDoc".to_string(),
            elements: vec![
                lvl_snap,
                raw_mesh_to_revit_element(
                    "site/terrain",
                    801,
                    "toposolid",
                    &flat_mesh,
                    [0.0; 3],
                    &["Grass"],
                ),
            ],
            ..Default::default()
        };
        let flat_rep = verify_ir_against_revit(&ir, &flat_snap, &VerifyOptions::default());
        assert!(!flat_rep.passed, "flat prism must not match sloped terrain");
        assert_eq!(flat_rep.summary.differing, 1);
    }

    #[test]
    fn site_boundary_is_compared_by_position_and_reported_when_missing() {
        let ir = json!({
            "schema_version": "0.3", "units": "mm", "source": { "id": "sample" },
            "elements": [{ "sync_key": "site/plot", "kind": "property_line", "height": 1000.0,
                "boundary": [[0.0, 0.0, 0.0], [9000.0, 0.0, 300.0], [9000.0, 6000.0, 500.0], [0.0, 6000.0, 200.0]] }]
        });
        let mesh = build_property_line_mesh(&ir["elements"][0], 1.0).unwrap();
        let check = |elements: Vec<RevitElementSnapshot>| {
            let snap = RevitVerifySnapshot { document: "Site".to_string(), elements, ..Default::default() };
            verify_ir_against_revit(&ir, &snap, &VerifyOptions::default())
        };
        let same = check(vec![raw_mesh_to_revit_element("site/plot", 7, "property_line", &mesh, [0.0; 3], &[])]);
        assert!(same.passed, "{same:?}");
        assert_eq!((same.summary.matched_ok, same.summary.volume_compared), (1, 0));

        let mut low = mesh.clone();
        low.0.iter_mut().for_each(|p| p[2] -= 50.0);
        let moved = check(vec![raw_mesh_to_revit_element("site/plot", 7, "property_line", &low, [0.0; 3], &[])]);
        assert_eq!(moved.differing[0].reasons, ["bbox"]);
        assert_eq!(check(Vec::new()).summary.missing_in_revit, 1);
    }

    #[test]
    fn railing_is_compared_with_the_geometry_and_materials_of_its_type() {
        let ir = json!({
            "schema_version": "0.3", "units": "mm", "source": { "id": "sample" },
            "system_types": [{ "kind": "railing", "name": "Picket 900", "railing": {
                "height_mm": 900.0,
                "rails": [{ "name": "Top Rail", "width_mm": 60.0, "depth_mm": 40.0, "height_mm": 900.0, "material": "Steel" }],
                "posts": [{ "name": "Post", "kind": "post", "width_mm": 50.0, "depth_mm": 50.0, "spacing_mm": 1000.0,
                            "top_rail": "Top Rail", "material": "Oak" }]
            }}],
            "elements": [{ "sync_key": "rail/1", "kind": "railing", "type_name": "Picket 900",
                "path": [{ "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }] }]
        });
        let ctx = IrV03Context::from_doc(&ir, 1.0, &HashMap::new());
        let el = &ir["elements"][0];
        let geom = build_expected_element(
            el,
            "rail/1",
            "railing",
            1.0,
            &HashMap::new(),
            &ctx,
            &HashMap::new(),
            &HashMap::new(),
        );
        let ExpectedGeom::Comparable { parts, expected_materials, .. } = geom else {
            panic!("a typed railing must be compared");
        };
        let zs = || parts.iter().flat_map(|m| m.0.iter().map(|v| v[2]));
        assert!((zs().fold(f64::MIN, f64::max) - 900.0).abs() < 1e-6);
        assert!(zs().fold(f64::MAX, f64::min).abs() < 1e-6);
        // Rail 60x40x3000 and four posts 50x50 up to the bottom of the rail.
        let volume: f64 = parts.iter().map(|m| mesh_signed_volume(m).abs()).sum();
        assert!((volume - (7_200_000.0 + 4.0 * 50.0 * 50.0 * 860.0)).abs() < 1_000.0, "{volume}");
        assert_eq!(expected_materials, ["Oak", "Steel"]);
    }

    #[test]
    fn v04_verify_reports_drawings_not_verified_without_missing_3d_solids() {
        let ir_v04 = json!({
            "schema_version": "0.4",
            "units": "mm",
            "annotation_types": [{ "kind": "text", "name": "Note 2.5", "size_mm": 2.5 }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
            ],
            "drawings": {
                "complete": true,
                "views": [
                    { "sync_key": "view/p1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                    { "sync_key": "view/s1", "kind": "section", "name": "A", "line": { "start": [0.0, 0.0], "end": [5000.0, 0.0] } }
                ],
                "items": [
                    { "sync_key": "item/n1", "kind": "text_note", "view_key": "view/p1", "at": [100.0, 200.0], "text": "Hi", "type_name": "Note 2.5" }
                ]
            }
        });
        let snap = RevitVerifySnapshot {
            document: "DrawingsDoc".to_string(),
            elements: vec![RevitElementSnapshot {
                sync_key: "lvl/1".to_string(),
                element_id: 101,
                kind: "level".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let rep = verify_ir_against_revit(&ir_v04, &snap, &VerifyOptions::default());
        assert!(rep.passed, "drawings must not fail 3D verification: {:?}", rep);
        assert_eq!(rep.summary.missing_in_revit, 0);
        assert_eq!(
            rep.drawings,
            Some(DrawingsVerifyStatus {
                views: 2,
                items: 1,
                status: "not_verified".to_string(),
            })
        );
        let serialized = serde_json::to_value(&rep).unwrap();
        assert_eq!(
            serialized["drawings"],
            json!({ "views": 2, "items": 1, "status": "not_verified" })
        );

        // v0.3 doc without drawings omits the drawings key completely
        let ir_v03 = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
            ]
        });
        let rep03 = verify_ir_against_revit(&ir_v03, &snap, &VerifyOptions::default());
        assert!(rep03.drawings.is_none());
        assert!(serde_json::to_value(&rep03).unwrap().get("drawings").is_none());
    }

    #[test]
    fn arc213_room_separator_is_non_solid_and_verified_by_presence() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "source": { "id": "sample" },
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "sep/1",
                    "kind": "room_separator",
                    "level": "Level 1",
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
                }
            ]
        });

        let lvl_snap = RevitElementSnapshot {
            sync_key: "level/L1".to_string(),
            element_id: 1,
            kind: "level".to_string(),
            has_geometry: false,
            ..Default::default()
        };
        let sep_snap = RevitElementSnapshot {
            sync_key: "sep/1".to_string(),
            element_id: 2,
            kind: "room_separator".to_string(),
            has_geometry: false,
            ..Default::default()
        };

        let present_snap = RevitVerifySnapshot {
            document: "SepDoc".to_string(),
            elements: vec![lvl_snap.clone(), sep_snap],
            ..Default::default()
        };
        let rep_ok = verify_ir_against_revit(&ir, &present_snap, &VerifyOptions::default());
        assert!(rep_ok.passed, "tracked non-solid room_separator must pass verify: {:?}", rep_ok);
        assert!(rep_ok.differing.is_empty());
        assert_eq!(rep_ok.summary.missing_in_revit, 0);

        let missing_snap = RevitVerifySnapshot {
            document: "SepDoc".to_string(),
            elements: vec![lvl_snap],
            ..Default::default()
        };
        let rep_missing = verify_ir_against_revit(&ir, &missing_snap, &VerifyOptions::default());
        assert!(!rep_missing.passed);
        assert_eq!(rep_missing.summary.missing_in_revit, 1);
    }

    #[test]
    fn cli_parses_verify_drawings_standalone_and_with_ir() {
        use crate::cli_args::{command_name, Cli, Commands};
        use clap::Parser;

        let cli_standalone = Cli::try_parse_from([
            "bimmux",
            "--target",
            "2026",
            "--doc",
            "SampleModel",
            "verify",
            "--drawings",
            "--json",
        ])
        .unwrap();
        assert!(cli_standalone.json);
        assert_eq!(cli_standalone.target.as_deref(), Some("2026"));
        assert_eq!(cli_standalone.doc.as_deref(), Some("SampleModel"));
        assert_eq!(command_name(&cli_standalone.command), "drawing_qa");
        match cli_standalone.command {
            Commands::Verify(ref v) => {
                assert!(v.drawings);
                assert!(v.input.is_none());
                assert!(v.origin.is_none());
            }
            _ => panic!("expected Commands::Verify"),
        }

        let cli_combined = Cli::try_parse_from([
            "bimmux",
            "verify",
            "--drawings",
            "--origin",
            "internal",
            "model.ir.json",
        ])
        .unwrap();
        assert_eq!(command_name(&cli_combined.command), "verify");
        match cli_combined.command {
            Commands::Verify(ref v) => {
                assert!(v.drawings);
                assert_eq!(v.input.as_deref(), Some(std::path::Path::new("model.ir.json")));
                assert_eq!(v.origin.as_deref(), Some("internal"));
            }
            _ => panic!("expected Commands::Verify"),
        }
    }

    #[test]
    fn drawing_qa_parse_exit_codes_and_formatting_cover_pass_warn_and_error() {
        // 1. Clean pass
        let pass_payload = json!({
            "ok": true,
            "passed": true,
            "document": "SampleHouse",
            "summary": {
                "errors": 0,
                "warnings": 0,
                "sheets_checked": 2,
                "views_checked": 5
            },
            "findings": [],
            "door_hinges": [
                {
                    "sync_key": "door/D01",
                    "element_id": 1001,
                    "level": "Level 1",
                    "host_wall_sync_key": "wall/W01",
                    "hinge_xy_mm": [1200.0, 0.0],
                    "hinge_side": "start"
                }
            ]
        });
        let pass_rep = parse_drawing_qa_result(&pass_payload).unwrap();
        assert!(pass_rep.passed);
        assert_eq!(drawing_qa_exit_code(&pass_rep), EXIT_OK);
        let pass_text = format_drawing_qa_human(&pass_rep);
        assert!(pass_text.contains("DRAWING QA PASSED on 'SampleHouse'"));
        assert!(pass_text.contains("sheets=2, views=5, errors=0, warnings=0, door_hinges=1"));
        assert!(pass_text.contains("door_hinges: 1 checked (1 resolved)"));

        // 2. Warnings only -> passes (exit 0), prints R4 warning
        let warn_payload = json!({
            "ok": true,
            "passed": true,
            "document": "SampleHouse",
            "summary": {
                "errors": 0,
                "warnings": 1,
                "sheets_checked": 1,
                "views_checked": 3
            },
            "findings": [
                {
                    "source": "drawing_qa",
                    "rule": "R4",
                    "severity": "warning",
                    "code": "DRAWING_QA_ANNOTATION_OVERLAP",
                    "view_name": "Level 1",
                    "sync_key": "item/tag/1",
                    "message": "Annotations overlap by 4.20 mm2 in view 'Level 1'."
                }
            ],
            "door_hinges": []
        });
        let warn_rep = parse_drawing_qa_result(&warn_payload).unwrap();
        assert!(warn_rep.passed);
        assert_eq!(warn_rep.summary.warnings, 1);
        assert_eq!(drawing_qa_exit_code(&warn_rep), EXIT_OK);
        let warn_text = format_drawing_qa_human(&warn_rep);
        assert!(warn_text.contains("DRAWING QA PASSED"));
        assert!(warn_text.contains("[WARNING] R4 DRAWING_QA_ANNOTATION_OVERLAP"));

        // 3. Errors -> fails (exit 2), prints R1 error
        let err_payload = json!({
            "ok": true,
            "passed": false,
            "document": "SampleHouse",
            "summary": {
                "errors": 1,
                "warnings": 0,
                "sheets_checked": 1,
                "views_checked": 2
            },
            "findings": [
                {
                    "source": "drawing_qa",
                    "rule": "R1",
                    "severity": "error",
                    "code": "DRAWING_QA_VIEWPORT_OUT_OF_SHEET",
                    "sheet_number": "A-101",
                    "sync_key": "item/vp/1",
                    "message": "Viewport extends outside sheet 'A-101'."
                }
            ],
            "door_hinges": []
        });
        let err_rep = parse_drawing_qa_result(&err_payload).unwrap();
        assert!(!err_rep.passed);
        assert_eq!(err_rep.summary.errors, 1);
        assert_eq!(drawing_qa_exit_code(&err_rep), EXIT_VALIDATION_OR_DIFF);
        let err_text = format_drawing_qa_human(&err_rep);
        assert!(err_text.contains("DRAWING QA FAILED"));
        assert!(err_text.contains("[ERROR] R1 DRAWING_QA_VIEWPORT_OUT_OF_SHEET"));
        assert!(err_text.contains("sheet=A-101"));

        // 4. Fail-closed when summary.errors > 0 even if raw passed==true
        let inconsistent_a = json!({
            "ok": true,
            "passed": true,
            "document": "SampleHouse",
            "summary": { "errors": 1, "warnings": 0, "sheets_checked": 1, "views_checked": 1 },
            "findings": [],
            "door_hinges": []
        });
        let rep_a = parse_drawing_qa_result(&inconsistent_a).unwrap();
        assert!(!rep_a.passed);
        assert_eq!(drawing_qa_exit_code(&rep_a), EXIT_VALIDATION_OR_DIFF);

        // 5. Fail-closed when passed==false even if summary.errors == 0
        let inconsistent_b = json!({
            "ok": true,
            "passed": false,
            "document": "SampleHouse",
            "summary": { "errors": 0, "warnings": 0, "sheets_checked": 1, "views_checked": 1 },
            "findings": [],
            "door_hinges": []
        });
        let rep_b = parse_drawing_qa_result(&inconsistent_b).unwrap();
        assert!(!rep_b.passed);
        assert_eq!(drawing_qa_exit_code(&rep_b), EXIT_VALIDATION_OR_DIFF);
    }

    #[test]
    fn drawing_qa_attach_updates_verify_report_and_extracts_expected_tags() {
        let ir_v04 = json!({
            "schema_version": "0.4",
            "units": "mm",
            "coord_system": { "origin": "survey" },
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
            ],
            "drawings": {
                "complete": true,
                "views": [
                    { "sync_key": "view/p1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true }
                ],
                "items": [
                    { "sync_key": "item/tag/D1", "kind": "tag", "view_key": "view/p1", "target_key": "door/D1", "at": [100.0, 200.0], "measured_text": "D-01" },
                    { "sync_key": "item/note/1", "kind": "text_note", "view_key": "view/p1", "at": [0.0, 0.0], "text": "Note", "type_name": "Note 2.5" }
                ]
            }
        });

        let tags = extract_expected_tags_from_ir(&ir_v04);
        assert_eq!(tags.len(), 1);
        assert_eq!(tags.get("item/tag/D1").and_then(Value::as_str), Some("D-01"));
        assert_eq!(
            resolve_drawing_qa_origin(None, Some(&ir_v04)).unwrap(),
            "survey"
        );
        assert_eq!(
            resolve_drawing_qa_origin(Some("internal"), Some(&ir_v04)).unwrap(),
            "internal"
        );
        assert!(resolve_drawing_qa_origin(Some("bogus"), None).is_err());

        let snap = RevitVerifySnapshot {
            document: "DrawingsDoc".to_string(),
            elements: vec![RevitElementSnapshot {
                sync_key: "lvl/1".to_string(),
                element_id: 101,
                kind: "level".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut rep = verify_ir_against_revit(&ir_v04, &snap, &VerifyOptions::default());
        assert!(rep.passed);
        assert_eq!(rep.drawings.as_ref().unwrap().status, "not_verified");

        let qa_fail = parse_drawing_qa_result(&json!({
            "ok": true,
            "passed": false,
            "document": "DrawingsDoc",
            "summary": { "errors": 1, "warnings": 0, "sheets_checked": 1, "views_checked": 1 },
            "findings": [{ "rule": "R3", "severity": "error", "code": "DRAWING_QA_UNCROPPED_PLACED_PLAN", "message": "Uncropped plan" }],
            "door_hinges": []
        }))
        .unwrap();

        attach_drawing_qa(&mut rep, qa_fail);
        assert!(!rep.passed);
        assert_eq!(rep.drawings.as_ref().unwrap().status, "failed");
        assert!(rep.drawing_qa.is_some());
    }

    #[test]
    fn arc224_wall_with_negative_and_positive_base_offset_does_not_double_add() {
        let wall_elements = json!([
            {
                "sync_key": "wall/neg",
                "kind": "wall",
                "level": "Level 2",
                "base_offset": -100.0,
                "thickness_mm": 200.0,
                "height": 3100.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 4900.0], "end": [5000.0, 0.0, 4900.0] }
            },
            {
                "sync_key": "wall/pos",
                "kind": "wall",
                "level": "Level 1",
                "base_offset": 2770.0,
                "thickness_mm": 200.0,
                "height": 500.0,
                "curve": { "type": "line", "start": [0.0, 3000.0, 2770.0], "end": [4000.0, 3000.0, 2770.0] }
            }
        ]);

        let revit_neg = axis_box([0.0, -100.0, 4900.0], [5000.0, 100.0, 8000.0]);
        let revit_pos = axis_box([0.0, 2900.0, 2770.0], [4000.0, 3100.0, 3270.0]);

        // Case A: levels present in IR
        let mut els_with_lvls = vec![
            json!({ "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }),
            json!({ "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 5000.0 }),
        ];
        els_with_lvls.extend(wall_elements.as_array().unwrap().iter().cloned());
        let ir_with_lvls = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": els_with_lvls
        });
        let snap_with_lvls = RevitVerifySnapshot {
            document: "WallOffsetWithLevels".to_string(),
            elements: vec![
                RevitElementSnapshot { sync_key: "lvl/1".into(), element_id: 1, kind: "level".into(), ..Default::default() },
                RevitElementSnapshot { sync_key: "lvl/2".into(), element_id: 2, kind: "level".into(), ..Default::default() },
                raw_mesh_to_revit_element("wall/neg", 10, "wall", &revit_neg, [0.0; 3], &[]),
                raw_mesh_to_revit_element("wall/pos", 11, "wall", &revit_pos, [0.0; 3], &[]),
            ],
            ..Default::default()
        };
        let rep_a = verify_ir_against_revit(&ir_with_lvls, &snap_with_lvls, &VerifyOptions::default());
        assert!(rep_a.passed, "walls with levels in IR must not double-add base_offset: {:?}", rep_a);
        assert_eq!(rep_a.summary.matched_ok, 2);

        // Case B: levels NOT present in IR
        let ir_no_lvls = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": wall_elements
        });
        let snap_no_lvls = RevitVerifySnapshot {
            document: "WallOffsetNoLevels".to_string(),
            elements: vec![
                raw_mesh_to_revit_element("wall/neg", 10, "wall", &revit_neg, [0.0; 3], &[]),
                raw_mesh_to_revit_element("wall/pos", 11, "wall", &revit_pos, [0.0; 3], &[]),
            ],
            ..Default::default()
        };
        let rep_b = verify_ir_against_revit(&ir_no_lvls, &snap_no_lvls, &VerifyOptions::default());
        assert!(rep_b.passed, "walls without levels in IR must not double-add base_offset: {:?}", rep_b);
        assert_eq!(rep_b.summary.matched_ok, 2);

        // Case C: fallback wall path (no sync_key -> absent from host_walls) with and without level
        let wall_no_key = json!({
            "kind": "wall",
            "level": "Level 2",
            "base_offset": -100.0,
            "thickness_mm": 200.0,
            "height": 3100.0,
            "curve": { "type": "line", "start": [0.0, 0.0, 4900.0], "end": [5000.0, 0.0, 4900.0] }
        });
        let empty_doc = json!({ "schema_version": "0.3", "units": "mm", "elements": [] });
        let empty_ctx = IrV03Context::from_doc(&empty_doc, 1.0, &HashMap::new());
        for lvl_map in [HashMap::from([("level 2".to_string(), 5000.0)]), HashMap::new()] {
            let ExpectedGeom::Comparable { parts, .. } = build_expected_element(
                &wall_no_key,
                "el_0",
                "wall",
                1.0,
                &lvl_map,
                &empty_ctx,
                &HashMap::new(),
                &HashMap::new(),
            ) else {
                panic!("expected comparable wall");
            };
            let bb = parts_bbox(&parts).unwrap();
            assert!((bb[2] - 4900.0).abs() < 1e-3, "min_z={} expected 4900", bb[2]);
            assert!((bb[5] - 8000.0).abs() < 1e-3, "max_z={} expected 8000", bb[5]);
        }
    }

    #[test]
    fn arc224_window_and_door_hosted_in_offset_wall_match_revit_elevation() {
        let fdefs = json!([
            {
                "key": "f/win",
                "name": "SimpleWindow",
                "category": "OST_Windows",
                "hosting": "wall_opening",
                "parameters": [
                    { "name": "Width", "default": { "value": 1200.0, "unit": "mm" } },
                    { "name": "Height", "default": { "value": 1500.0, "unit": "mm" } }
                ],
                "parametric": {
                    "forms": [{
                        "id": "frame",
                        "kind": "box_extrusion",
                        "x0": "-Width / 2", "x1": "Width / 2",
                        "y0": "-100", "y1": "100",
                        "z0": "0", "z1": "Height"
                    }]
                }
            },
            {
                "key": "f/door",
                "name": "SimpleDoor",
                "category": "OST_Doors",
                "hosting": "wall_opening",
                "parameters": [
                    { "name": "Width", "default": { "value": 900.0, "unit": "mm" } },
                    { "name": "Height", "default": { "value": 2100.0, "unit": "mm" } }
                ],
                "parametric": {
                    "forms": [{
                        "id": "leaf",
                        "kind": "box_extrusion",
                        "x0": "-Width / 2", "x1": "Width / 2",
                        "y0": "-50", "y1": "50",
                        "z0": "0", "z1": "Height"
                    }]
                }
            }
        ]);

        let core_elements = json!([
            {
                "sync_key": "wall/W1",
                "kind": "wall",
                "level": "Level 2",
                "base_offset": -100.0,
                "thickness_mm": 200.0,
                "height": 3100.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 4900.0], "end": [6000.0, 0.0, 4900.0] }
            },
            {
                "sync_key": "win/1",
                "kind": "family_instance",
                "family_ref": "f/win",
                "level": "Level 2",
                "host_sync_key": "wall/W1",
                "location": [2000.0, 0.0, 5900.0],
                "sill_height": 900.0
            },
            {
                "sync_key": "door/1",
                "kind": "family_instance",
                "family_ref": "f/door",
                "level": "Level 2",
                "host_sync_key": "wall/W1",
                "location": [4500.0, 0.0, 5000.0],
                "sill_height": 0.0
            }
        ]);

        // Ground truth Revit geometry:
        // Wall Z=[4900, 8000], gross vol = 6000*200*3100 = 3_720_000_000 mm^3
        // Window opening [1400..2600] x [5900..7400] -> vol = 1200*200*1500 = 360_000_000 mm^3
        // Door opening   [4050..4950] x [5000..7100] -> vol = 900*200*2100  = 378_000_000 mm^3
        // Net wall vol = 2_982_000_000 mm^3
        let wall_box = axis_box([0.0, -100.0, 4900.0], [6000.0, 100.0, 8000.0]);
        let mut wall_snap = raw_mesh_to_revit_element("wall/W1", 20, "wall", &wall_box, [0.0; 3], &[]);
        wall_snap.solid_volume_mm3 = Some(2_982_000_000.0);

        let win_box = axis_box([1400.0, -100.0, 5900.0], [2600.0, 100.0, 7400.0]);
        let win_snap = raw_mesh_to_revit_element("win/1", 21, "window", &win_box, [0.0; 3], &[]);

        let door_box = axis_box([4050.0, -50.0, 5000.0], [4950.0, 50.0, 7100.0]);
        let door_snap = raw_mesh_to_revit_element("door/1", 22, "door", &door_box, [0.0; 3], &[]);

        for include_level in [true, false] {
            let mut elements = Vec::new();
            let mut snap_els = vec![wall_snap.clone(), win_snap.clone(), door_snap.clone()];
            if include_level {
                elements.push(json!({ "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 5000.0 }));
                snap_els.push(RevitElementSnapshot {
                    sync_key: "lvl/2".into(),
                    element_id: 2,
                    kind: "level".into(),
                    ..Default::default()
                });
            }
            elements.extend(core_elements.as_array().unwrap().iter().cloned());

            let ir = json!({
                "schema_version": "0.3",
                "units": "mm",
                "family_definitions": fdefs,
                "elements": elements
            });
            let snap = RevitVerifySnapshot {
                document: format!("HostedOffset_{include_level}"),
                elements: snap_els,
                ..Default::default()
            };

            let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
            assert!(
                rep.passed,
                "hosted door/window in offset wall (include_level={include_level}) must pass: {:?}",
                rep
            );
            assert_eq!(rep.summary.matched_ok, 3);
        }
    }

    #[test]
    fn arc224_railing_with_base_offset_does_not_double_add() {
        let sys_types = json!([{
            "kind": "railing",
            "name": "Guard 1000",
            "railing": {
                "height_mm": 1000.0,
                "rails": [{ "name": "Top Rail", "width_mm": 50.0, "depth_mm": 50.0, "height_mm": 1000.0 }],
                "posts": [{ "name": "Post", "kind": "post", "width_mm": 50.0, "depth_mm": 50.0, "spacing_mm": 1000.0, "top_rail": "Top Rail" }]
            }
        }]);

        // Test typed AND untyped railings across:
        // (1) level present + path.z already includes base_offset (5450)
        // (2) level present + path.z on level datum (5000, BIMCraft convention)
        // (3) level present + path.z == 0 (hand-authored)
        // (4) level absent  + path.z already includes base_offset (5450)
        let cases: &[(&str, bool, f64, f64, f64, f64)] = &[
            ("with_lvl_abs_z", true, 5000.0, 450.0, 5450.0, 5450.0),
            ("with_lvl_datum_z", true, 5000.0, 450.0, 5000.0, 5450.0),
            ("with_lvl_zero_z", true, 5000.0, 450.0, 0.0, 5450.0),
            ("with_lvl_neg_to_zero", true, 450.0, -450.0, 0.0, 0.0),
            ("no_lvl_abs_z", false, 5000.0, 450.0, 5450.0, 5450.0),
            ("no_lvl_zero_z", false, 0.0, 450.0, 0.0, 450.0),
        ];

        for &(label, has_lvl, lvl_elev, base_off, path_z, expected_min_z) in cases {
            for is_typed in [true, false] {
                let mut elements = Vec::new();
                if has_lvl {
                    elements.push(json!({ "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": lvl_elev }));
                }
                let mut rail = json!({
                    "sync_key": "rail/1",
                    "kind": "railing",
                    "level": "Level 2",
                    "base_offset": base_off,
                    "height": 1000.0,
                    "path": [{ "type": "line", "start": [0.0, 0.0, path_z], "end": [3000.0, 0.0, path_z] }]
                });
                if is_typed {
                    rail["type_name"] = json!("Guard 1000");
                }
                elements.push(rail);

                let ir = json!({
                    "schema_version": "0.3",
                    "units": "mm",
                    "system_types": if is_typed { sys_types.clone() } else { json!([]) },
                    "elements": elements
                });

                let mut level_z = HashMap::new();
                if has_lvl {
                    level_z.insert("level 2".to_string(), lvl_elev);
                }
                let norm_ir = normalize_ir_for_geom(&ir, 1.0, &level_z);
                let ctx = IrV03Context::from_doc(&norm_ir, 1.0, &level_z);
                let rail_el = ir["elements"].as_array().unwrap().last().unwrap();
                let ExpectedGeom::Comparable { parts, .. } = build_expected_element(
                    rail_el,
                    "rail/1",
                    "railing",
                    1.0,
                    &level_z,
                    &ctx,
                    &HashMap::new(),
                    &HashMap::new(),
                ) else {
                    panic!("{label} (typed={is_typed}) must produce comparable railing");
                };
                let bb = parts_bbox(&parts).expect("railing bbox");
                assert!(
                    (bb[2] - expected_min_z).abs() < 1e-2,
                    "{label} (typed={is_typed}): min_z={} expected {}",
                    bb[2],
                    expected_min_z
                );
                assert!(
                    (bb[5] - (expected_min_z + 1000.0)).abs() < 1e-2,
                    "{label} (typed={is_typed}): max_z={} expected {}",
                    bb[5],
                    expected_min_z + 1000.0
                );
            }
        }
    }

    #[test]
    fn arc224_floor_ceiling_roof_with_offset_do_not_double_add() {
        let rect_loop = |z: f64| {
            json!([
                { "type": "line", "start": [0.0, 0.0, z], "end": [4000.0, 0.0, z] },
                { "type": "line", "start": [4000.0, 0.0, z], "end": [4000.0, 3000.0, z] },
                { "type": "line", "start": [4000.0, 3000.0, z], "end": [0.0, 3000.0, z] },
                { "type": "line", "start": [0.0, 3000.0, z], "end": [0.0, 0.0, z] }
            ])
        };

        // Case A: Level 2 (5000) IN IR; boundary.z ALREADY includes offset (+200 -> 5200)
        let ir_with_lvl = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 5000.0 },
                { "sync_key": "floor/1", "kind": "floor", "level": "Level 2", "offset": 200.0, "thickness_mm": 200.0, "boundary": rect_loop(5200.0) },
                { "sync_key": "ceil/1", "kind": "ceiling", "level": "Level 2", "offset": 200.0, "thickness_mm": 50.0, "boundary": rect_loop(5200.0) },
                { "sync_key": "roof/1", "kind": "roof", "level": "Level 2", "offset": 200.0, "thickness_mm": 300.0, "boundary": rect_loop(5200.0) }
            ]
        });
        let snap_with_lvl = RevitVerifySnapshot {
            document: "SlabsWithLevel".into(),
            elements: vec![
                RevitElementSnapshot { sync_key: "lvl/2".into(), element_id: 1, kind: "level".into(), ..Default::default() },
                raw_mesh_to_revit_element("floor/1", 10, "floor", &axis_box([0.0, 0.0, 5000.0], [4000.0, 3000.0, 5200.0]), [0.0; 3], &[]),
                raw_mesh_to_revit_element("ceil/1", 11, "ceiling", &axis_box([0.0, 0.0, 5200.0], [4000.0, 3000.0, 5250.0]), [0.0; 3], &[]),
                raw_mesh_to_revit_element("roof/1", 12, "roof", &axis_box([0.0, 0.0, 5200.0], [4000.0, 3000.0, 5500.0]), [0.0; 3], &[]),
            ],
            ..Default::default()
        };
        let rep_a = verify_ir_against_revit(&ir_with_lvl, &snap_with_lvl, &VerifyOptions::default());
        assert!(rep_a.passed, "slabs with level in IR must pass: {:?}", rep_a);
        assert_eq!(rep_a.summary.matched_ok, 3);

        // Case B: Level NOT in IR; boundary.z = 2900 already includes offset = 200 (must stay 2900, NOT 3100!)
        let ir_no_lvl = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "floor/1", "kind": "floor", "level": "Level 2", "offset": 200.0, "thickness_mm": 200.0, "boundary": rect_loop(2900.0) },
                { "sync_key": "ceil/1", "kind": "ceiling", "level": "Level 2", "offset": 200.0, "thickness_mm": 50.0, "boundary": rect_loop(2900.0) },
                { "sync_key": "roof/1", "kind": "roof", "level": "Level 2", "offset": 200.0, "thickness_mm": 300.0, "boundary": rect_loop(2900.0) }
            ]
        });
        let snap_no_lvl = RevitVerifySnapshot {
            document: "SlabsNoLevel".into(),
            elements: vec![
                raw_mesh_to_revit_element("floor/1", 10, "floor", &axis_box([0.0, 0.0, 2700.0], [4000.0, 3000.0, 2900.0]), [0.0; 3], &[]),
                raw_mesh_to_revit_element("ceil/1", 11, "ceiling", &axis_box([0.0, 0.0, 2900.0], [4000.0, 3000.0, 2950.0]), [0.0; 3], &[]),
                raw_mesh_to_revit_element("roof/1", 12, "roof", &axis_box([0.0, 0.0, 2900.0], [4000.0, 3000.0, 3200.0]), [0.0; 3], &[]),
            ],
            ..Default::default()
        };
        let rep_b = verify_ir_against_revit(&ir_no_lvl, &snap_no_lvl, &VerifyOptions::default());
        assert!(rep_b.passed, "slabs without level in IR must not double-add offset: {:?}", rep_b);
        assert_eq!(rep_b.summary.matched_ok, 3);
    }

    #[test]
    fn arc224_hand_authored_zero_z_ir_still_applies_level_plus_offset() {
        let rect_zero = json!([
            { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
            { "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 3000.0, 0.0] },
            { "type": "line", "start": [4000.0, 3000.0, 0.0], "end": [0.0, 3000.0, 0.0] },
            { "type": "line", "start": [0.0, 3000.0, 0.0], "end": [0.0, 0.0, 0.0] }
        ]);
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 3000.0 },
                {
                    "sync_key": "wall/hand",
                    "kind": "wall",
                    "level": "Level 1",
                    "base_offset": 100.0,
                    "thickness_mm": 200.0,
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "floor/hand",
                    "kind": "floor",
                    "level": "Level 1",
                    "offset": 100.0,
                    "thickness_mm": 200.0,
                    "boundary": rect_zero
                },
                {
                    "sync_key": "col/hand_zero",
                    "kind": "column",
                    "level": "Level 1",
                    "base_offset": 100.0,
                    "width_mm": 400.0,
                    "depth_mm": 400.0,
                    "height": 3000.0,
                    "base_point": [1000.0, 1000.0, 0.0]
                },
                {
                    "sync_key": "col/hand_lvl",
                    "kind": "column",
                    "level": "Level 1",
                    "base_offset": 100.0,
                    "width_mm": 400.0,
                    "depth_mm": 400.0,
                    "height": 3000.0,
                    "base_point": [2000.0, 1000.0, 3000.0]
                },
                {
                    "sync_key": "col/abs",
                    "kind": "column",
                    "level": "Level 1",
                    "base_offset": 100.0,
                    "width_mm": 400.0,
                    "depth_mm": 400.0,
                    "height": 3000.0,
                    "base_point": [3000.0, 1000.0, 3100.0]
                }
            ]
        });

        let snap = RevitVerifySnapshot {
            document: "HandAuthoredZeroZ".into(),
            elements: vec![
                RevitElementSnapshot { sync_key: "lvl/1".into(), element_id: 1, kind: "level".into(), ..Default::default() },
                raw_mesh_to_revit_element("wall/hand", 10, "wall", &axis_box([0.0, -100.0, 3100.0], [4000.0, 100.0, 6100.0]), [0.0; 3], &[]),
                raw_mesh_to_revit_element("floor/hand", 11, "floor", &axis_box([0.0, 0.0, 2900.0], [4000.0, 3000.0, 3100.0]), [0.0; 3], &[]),
                raw_mesh_to_revit_element("col/hand_zero", 12, "column", &axis_box([800.0, 800.0, 3100.0], [1200.0, 1200.0, 6100.0]), [0.0; 3], &[]),
                raw_mesh_to_revit_element("col/hand_lvl", 13, "column", &axis_box([1800.0, 800.0, 3100.0], [2200.0, 1200.0, 6100.0]), [0.0; 3], &[]),
                raw_mesh_to_revit_element("col/abs", 14, "column", &axis_box([2800.0, 800.0, 3100.0], [3200.0, 1200.0, 6100.0]), [0.0; 3], &[]),
            ],
            ..Default::default()
        };

        let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(rep.passed, "hand-authored Z=0 IR with level+offset must still pass: {:?}", rep);
        assert_eq!(rep.summary.matched_ok, 5);
    }

    #[test]
    fn arc224_stair_and_ramp_without_level_do_not_double_add_base_offset() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "stair/1",
                    "kind": "stair",
                    "level": "Level 2",
                    "base_offset": 200.0,
                    "height": 1500.0,
                    "width": 1200.0,
                    "riser_count": 10,
                    "start": [0.0, 0.0, 5200.0],
                    "end": [2700.0, 0.0, 5200.0]
                },
                {
                    "sync_key": "ramp/1",
                    "kind": "ramp",
                    "level": "Level 2",
                    "base_offset": 200.0,
                    "width": 1500.0,
                    "thickness": 200.0,
                    "height": 500.0,
                    "curve": { "type": "line", "start": [0.0, 4000.0, 5200.0], "end": [6000.0, 4000.0, 5700.0] }
                }
            ]
        });

        let empty_lvls = HashMap::new();
        let norm_ir = normalize_ir_for_geom(&ir, 1.0, &empty_lvls);
        let ctx = IrV03Context::from_doc(&norm_ir, 1.0, &empty_lvls);

        let ExpectedGeom::Comparable { parts: stair_parts, .. } = build_expected_element(
            &ir["elements"][0],
            "stair/1",
            "stair",
            1.0,
            &empty_lvls,
            &ctx,
            &HashMap::new(),
            &HashMap::new(),
        ) else {
            panic!("expected stair");
        };
        let sbb = parts_bbox(&stair_parts).unwrap();
        assert!((sbb[2] - 5200.0).abs() < 1.0, "stair min_z={} expected 5200", sbb[2]);

        let ExpectedGeom::Comparable { parts: ramp_parts, .. } = build_expected_element(
            &ir["elements"][1],
            "ramp/1",
            "ramp",
            1.0,
            &empty_lvls,
            &ctx,
            &HashMap::new(),
            &HashMap::new(),
        ) else {
            panic!("expected ramp");
        };
        let rbb = parts_bbox(&ramp_parts).unwrap();
        assert!((rbb[5] - 5700.0).abs() < 1.0, "ramp max_z={} expected 5700", rbb[5]);
    }

    #[test]
    fn arc227_verify_pitched_gable_roof_matches_exact_bbox_and_volume() {
        let ir = json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/L2", "kind": "level", "name": "Level 2", "elevation": 3000.0 },
                {
                    "sync_key": "roof/gable_1",
                    "kind": "roof",
                    "level": "Level 2",
                    "offset": 0.0,
                    "thickness_mm": 250.0,
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 3000.0], "end": [8000.0, 0.0, 3000.0] },
                        { "type": "line", "start": [8000.0, 0.0, 3000.0], "end": [8000.0, 6000.0, 3000.0] },
                        { "type": "line", "start": [8000.0, 6000.0, 3000.0], "end": [0.0, 6000.0, 3000.0] },
                        { "type": "line", "start": [0.0, 6000.0, 3000.0], "end": [0.0, 0.0, 3000.0] }
                    ],
                    "edge_slopes": [
                        { "defines_slope": true, "slope_deg": 30.0 },
                        { "defines_slope": false },
                        { "defines_slope": true, "slope_deg": 30.0 },
                        { "defines_slope": false }
                    ]
                }
            ]
        });

        let roof_el = &ir["elements"][1];
        let expected_mesh = bimmux_geom::build_roof_mesh_from_ir(roof_el, &[], 1.0, 3000.0, 250.0)
            .expect("pitched roof mesh");
        let dz = 250.0 / 30.0_f64.to_radians().cos();
        let expected_top = 3000.0 + 3000.0 * 30.0_f64.to_radians().tan() + dz;
        let expected_vol = 8000.0 * 6000.0 * dz;

        let snap = RevitVerifySnapshot {
            document: "GableRoofVerify".into(),
            elements: vec![
                RevitElementSnapshot {
                    sync_key: "lvl/L2".into(),
                    element_id: 1,
                    kind: "level".into(),
                    ..Default::default()
                },
                raw_mesh_to_revit_element(
                    "roof/gable_1",
                    10,
                    "roof",
                    &expected_mesh,
                    [0.0; 3],
                    &[],
                ),
            ],
            ..Default::default()
        };

        let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(rep.passed, "pitched gable roof must pass verify: {:?}", rep);
        assert_eq!(rep.summary.matched_ok, 1);

        // Also check collect_slab_top_z_by_key skips edge_slopes-only pitched roof.
        let mut level_z = HashMap::new();
        level_z.insert("level 2".to_string(), 3000.0);
        let ctx = IrV03Context::from_doc(&ir, 1.0, &level_z);
        let flat_tops = collect_slab_top_z_by_key(ir["elements"].as_array().unwrap(), 1.0, &level_z, &ctx);
        assert!(
            !flat_tops.contains_key("roof/gable_1"),
            "edge_slopes-only pitched roof must not be treated as a flat roof top"
        );

        let ExpectedGeom::Comparable { parts, .. } = build_expected_element(
            roof_el,
            "roof/gable_1",
            "roof",
            1.0,
            &level_z,
            &ctx,
            &HashMap::new(),
            &HashMap::new(),
        ) else {
            panic!("expected comparable roof");
        };
        let bb = parts_bbox(&parts).unwrap();
        assert!((bb[2] - 3000.0).abs() < 0.2, "min_z={}", bb[2]);
        assert!((bb[5] - expected_top).abs() < 0.2, "max_z={} expected={expected_top}", bb[5]);
        let vol = parts.iter().map(|p| bimmux_geom::mesh_signed_volume(p).abs()).sum::<f64>();
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-4,
            "vol={vol} expected={expected_vol}"
        );
    }

    #[test]
    fn arc234_verify_detects_room_bounding_mismatch_and_passes_when_matching() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/non_rb_mismatch",
                    "kind": "wall",
                    "thickness_mm": 200.0,
                    "height": 3000.0,
                    "room_bounding": false,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "wall/non_rb_match",
                    "kind": "wall",
                    "thickness_mm": 200.0,
                    "height": 3000.0,
                    "room_bounding": false,
                    "curve": { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
                },
                {
                    "sync_key": "wall/default_true_match",
                    "kind": "wall",
                    "thickness_mm": 200.0,
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [4000.0, 4000.0, 0.0] }
                },
                {
                    "sync_key": "floor/default_true_mismatch",
                    "kind": "floor",
                    "thickness_mm": 200.0,
                    "offset": 0.0,
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
                        { "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 3000.0, 0.0] },
                        { "type": "line", "start": [4000.0, 3000.0, 0.0], "end": [0.0, 3000.0, 0.0] },
                        { "type": "line", "start": [0.0, 3000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ]
                },
                {
                    "sync_key": "col/lib_non_rb_mismatch",
                    "kind": "column",
                    "level": "L1",
                    "type_name": "UnknownLibCol",
                    "room_bounding": false,
                    "base_point": [1000.0, 1000.0, 0.0],
                    "height": 3000.0
                }
            ]
        });

        let wall_a_mesh = axis_box([0.0, -100.0, 0.0], [4000.0, 100.0, 3000.0]);
        let wall_b_mesh = axis_box([0.0, 1900.0, 0.0], [4000.0, 2100.0, 3000.0]);
        let wall_c_mesh = axis_box([0.0, 3900.0, 0.0], [4000.0, 4100.0, 3000.0]);
        let floor_mesh = axis_box([0.0, 0.0, -200.0], [4000.0, 3000.0, 0.0]);
        let col_mesh = axis_box([800.0, 800.0, 0.0], [1200.0, 1200.0, 3000.0]);

        let mut r_wall_mismatch = raw_mesh_to_revit_element(
            "wall/non_rb_mismatch",
            501,
            "wall",
            &wall_a_mesh,
            [0.0; 3],
            &[],
        );
        r_wall_mismatch.room_bounding = Some(true); // IR expects false

        let mut r_wall_match = raw_mesh_to_revit_element(
            "wall/non_rb_match",
            502,
            "wall",
            &wall_b_mesh,
            [0.0; 3],
            &[],
        );
        r_wall_match.room_bounding = Some(false); // matches false == false

        let mut r_wall_default = raw_mesh_to_revit_element(
            "wall/default_true_match",
            503,
            "wall",
            &wall_c_mesh,
            [0.0; 3],
            &[],
        );
        r_wall_default.room_bounding = Some(true); // matches default true == true

        let mut r_floor_mismatch = raw_mesh_to_revit_element(
            "floor/default_true_mismatch",
            504,
            "floor",
            &floor_mesh,
            [0.0; 3],
            &[],
        );
        r_floor_mismatch.room_bounding = Some(false); // IR omitted (default true), Revit has false

        let mut r_col_mismatch = raw_mesh_to_revit_element(
            "col/lib_non_rb_mismatch",
            505,
            "column",
            &col_mesh,
            [0.0; 3],
            &[],
        );
        r_col_mismatch.room_bounding = Some(true); // IR expects false even on LibraryUnknown column

        let snap = RevitVerifySnapshot {
            document: "RoomBoundingCheck".into(),
            elements: vec![
                r_wall_mismatch.clone(),
                r_wall_match.clone(),
                r_wall_default.clone(),
                r_floor_mismatch.clone(),
                r_col_mismatch.clone(),
            ],
            ..Default::default()
        };

        let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(!rep.passed);
        assert_eq!(rep.summary.matched_ok, 2);
        assert_eq!(rep.summary.room_bounding_compared, 5);
        assert_eq!(rep.summary.room_bounding_mismatch, 3);
        assert_eq!(rep.summary.differing, 3);

        let d_wall = rep
            .differing
            .iter()
            .find(|d| d.sync_key == "wall/non_rb_mismatch")
            .expect("wall mismatch");
        assert_eq!(d_wall.reasons, vec!["room_bounding".to_string()]);
        assert_eq!(d_wall.ir_room_bounding, Some(false));
        assert_eq!(d_wall.revit_room_bounding, Some(true));

        let d_floor = rep
            .differing
            .iter()
            .find(|d| d.sync_key == "floor/default_true_mismatch")
            .expect("floor mismatch");
        assert_eq!(d_floor.reasons, vec!["room_bounding".to_string()]);
        assert_eq!(d_floor.ir_room_bounding, Some(true));
        assert_eq!(d_floor.revit_room_bounding, Some(false));

        let d_col = rep
            .differing
            .iter()
            .find(|d| d.sync_key == "col/lib_non_rb_mismatch")
            .expect("column mismatch");
        assert_eq!(d_col.reasons, vec!["room_bounding".to_string()]);
        assert_eq!(d_col.ir_room_bounding, Some(false));
        assert_eq!(d_col.revit_room_bounding, Some(true));

        // Now fix all three flags in the snapshot -> verify passes cleanly!
        r_wall_mismatch.room_bounding = Some(false);
        r_floor_mismatch.room_bounding = Some(true);
        r_col_mismatch.room_bounding = Some(false);
        let snap_ok = RevitVerifySnapshot {
            document: "RoomBoundingCheckOk".into(),
            elements: vec![
                r_wall_mismatch,
                r_wall_match,
                r_wall_default,
                r_floor_mismatch,
                r_col_mismatch,
            ],
            ..Default::default()
        };
        let rep_ok = verify_ir_against_revit(&ir, &snap_ok, &VerifyOptions::default());
        assert!(rep_ok.passed, "matching room_bounding flags must pass: {:?}", rep_ok);
        assert_eq!(rep_ok.summary.matched_ok, 4);
        assert_eq!(rep_ok.summary.room_bounding_compared, 5);
        assert_eq!(rep_ok.summary.room_bounding_mismatch, 0);
        assert!(rep_ok.differing.is_empty());
    }

    #[test]
    fn arc235_verify_curtain_wall_composition_mismatch_and_match() {
        let ir = json!({
            "schema_version": "0.4",
            "units": "mm",
            "system_types": [
                { "kind": "mullion", "name": "M50x120", "width_mm": 50.0, "depth_mm": 120.0, "material": "Aluminum" },
                { "kind": "curtain_panel", "name": "Glazing40", "thickness_mm": 40.0, "material": "Glass" },
                {
                    "kind": "wall",
                    "name": "Storefront_40",
                    "curtain": {
                        "panel": "Glazing40",
                        "mullions": {
                            "left": "M50x120",
                            "right": "M50x120",
                            "bottom": "M50x120",
                            "top": "M50x120",
                            "vertical": "M50x120",
                            "horizontal": "M50x120"
                        }
                    }
                }
            ],
            "elements": [
                {
                    "sync_key": "cw/facade_1",
                    "kind": "wall",
                    "type_name": "Storefront_40",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                    "curtain": {
                        "columns": [1000.0, 1000.0],
                        "rows": [2200.0, 800.0]
                    }
                }
            ]
        });

        let lvl_z = HashMap::new();
        let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
        let hw = &ctx.host_walls["cw/facade_1"];
        let cparts = curtain_parts(&ir["elements"][0], &ctx.curtain, 1.0).unwrap();
        let mut verts = Vec::new();
        let mut indices = Vec::new();
        let mut vol = 0.0;
        for part in cparts {
            let m = part.mesh(hw.p0, hw.dir_xy);
            let base = (verts.len() / 3) as u32;
            for &[x, y, z] in &m.0 {
                verts.extend_from_slice(&[x, y, z]);
            }
            for &[a, b, c] in &m.1 {
                indices.extend_from_slice(&[base + a, base + b, base + c]);
            }
            vol += mesh_signed_volume(&m).abs();
        }

        // Case 1: Live Revit wall type is missing mullions and uses 25 mm glass -> verify MUST fail!
        let mismatched_snap = RevitVerifySnapshot {
            document: "CurtainMismatchDoc".to_string(),
            elements: vec![RevitElementSnapshot {
                sync_key: "cw/facade_1".to_string(),
                element_id: 701,
                kind: "wall".to_string(),
                type_name: "Storefront_40".to_string(),
                has_geometry: true,
                is_curtain_wall: true,
                curtain_type_info: Some(CurtainTypeInfoSnapshot {
                    type_name: "Storefront_40".to_string(),
                    panel_type: Some("Glazed".to_string()),
                    panel_thickness_mm: Some(25.0),
                    v_interior_mullion: None,
                    v_border1_mullion: None,
                    v_border2_mullion: None,
                    h_interior_mullion: None,
                    h_border1_mullion: None,
                    h_border2_mullion: None,
                    ..Default::default()
                }),
                solid_volume_mm3: Some(vol),
                materials: vec!["Aluminum".to_string(), "Glass".to_string()],
                vertices: verts.clone(),
                indices: indices.clone(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let rep_fail = verify_ir_against_revit(&ir, &mismatched_snap, &VerifyOptions::default());
        assert!(!rep_fail.passed, "mismatched curtain type composition must fail verify");
        assert_eq!(rep_fail.differing.len(), 1);
        let diff = &rep_fail.differing[0];
        assert!(diff.reasons.iter().any(|r| r == "curtain_type"));
        let joined = diff.curtain_type_mismatches.join(" | ");
        assert!(joined.contains("v_interior_mullion"), "expected v_interior mismatch: {joined}");
        assert!(joined.contains("h_interior_mullion"), "expected h_interior mismatch: {joined}");
        assert!(joined.contains("panel_type: expected 'Glazing40', got 'Glazed'"), "expected panel_type mismatch: {joined}");
        assert!(joined.contains("panel_thickness_mm: expected 40.0 mm, got 25.0 mm"), "expected thickness mismatch: {joined}");

        // Case 2: Live Revit wall type matches mullions, panel type (with family prefix), and 40 mm thickness -> PASS!
        let matching_snap = RevitVerifySnapshot {
            document: "CurtainMatchDoc".to_string(),
            elements: vec![RevitElementSnapshot {
                sync_key: "cw/facade_1".to_string(),
                element_id: 701,
                kind: "wall".to_string(),
                type_name: "Storefront_40".to_string(),
                has_geometry: true,
                is_curtain_wall: true,
                curtain_type_info: Some(CurtainTypeInfoSnapshot {
                    type_name: "Storefront_40".to_string(),
                    panel_type: Some("System Panel: Glazing40".to_string()),
                    panel_thickness_mm: Some(40.2), // within 1.0 mm tolerance
                    v_interior_mullion: Some("M50x120".to_string()),
                    v_border1_mullion: Some("M50x120".to_string()),
                    v_border2_mullion: Some("M50x120".to_string()),
                    h_interior_mullion: Some("M50x120".to_string()),
                    h_border1_mullion: Some("M50x120".to_string()),
                    h_border2_mullion: Some("M50x120".to_string()),
                    ..Default::default()
                }),
                solid_volume_mm3: Some(vol),
                materials: vec!["Aluminum".to_string(), "Glass".to_string()],
                vertices: verts,
                indices,
                ..Default::default()
            }],
            ..Default::default()
        };

        let rep_ok = verify_ir_against_revit(&ir, &matching_snap, &VerifyOptions::default());
        assert!(rep_ok.passed, "matching curtain type composition must pass verify: {:?}", rep_ok);
        assert_eq!(rep_ok.summary.matched_ok, 1);
        assert!(rep_ok.differing.is_empty());

        // Case 3: `kind: "curtain_wall"` (LibraryUnknown path) STILL flags curtain_type mismatch!
        let ir_no_grid = json!({
            "schema_version": "0.4",
            "units": "mm",
            "system_types": [
                { "kind": "curtain_panel", "name": "Glazing40", "thickness_mm": 40.0 },
                {
                    "kind": "wall",
                    "name": "Storefront_40",
                    "curtain": {
                        "panel": "Glazing40",
                        "mullions": { "vertical": "M50x120" }
                    }
                }
            ],
            "elements": [
                {
                    "sync_key": "cw/no_grid",
                    "kind": "curtain_wall",
                    "type_name": "Storefront_40",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] }
                }
            ]
        });
        let box_mesh = axis_box([0.0, -50.0, 0.0], [2000.0, 50.0, 3000.0]);
        let mut no_grid_el = raw_mesh_to_revit_element("cw/no_grid", 702, "wall", &box_mesh, [0.0; 3], &[]);
        no_grid_el.type_name = "Storefront_40".to_string();
        no_grid_el.is_curtain_wall = true;
        no_grid_el.curtain_type_info = Some(CurtainTypeInfoSnapshot {
            type_name: "Storefront_40".to_string(),
            panel_type: Some("Glazed".to_string()),
            panel_thickness_mm: Some(25.0),
            ..Default::default()
        });
        let no_grid_snap = RevitVerifySnapshot {
            document: "CurtainNoGrid".to_string(),
            elements: vec![no_grid_el],
            ..Default::default()
        };
        let rep_no_grid = verify_ir_against_revit(&ir_no_grid, &no_grid_snap, &VerifyOptions::default());
        assert!(!rep_no_grid.passed, "curtain_wall must fail on mismatched curtain_type_info");
        assert_eq!(rep_no_grid.differing.len(), 1);
        assert_eq!(rep_no_grid.differing[0].reasons, vec!["curtain_type".to_string()]);
    }

    #[test]
    fn verify_checks_curtain_mullion_and_panel_counts_by_type() {
        let ir = json!({
            "schema_version": "0.4",
            "units": "mm",
            "system_types": [
                { "kind": "mullion", "name": "Mullion_Rect_50x150", "width_mm": 50.0, "depth_mm": 150.0 },
                { "kind": "mullion", "name": "Mullion_Corner_L", "width_mm": 120.0, "depth_mm": 150.0 },
                { "kind": "curtain_panel", "name": "Panel_Glass", "thickness_mm": 24.0 },
                {
                    "kind": "wall",
                    "name": "CW_Standard",
                    "curtain": {
                        "panel": "Panel_Glass",
                        "mullions": {
                            "left": "Mullion_Rect_50x150",
                            "right": "Mullion_Rect_50x150",
                            "bottom": "Mullion_Rect_50x150",
                            "top": "Mullion_Rect_50x150",
                            "vertical": "Mullion_Rect_50x150",
                            "horizontal": "Mullion_Rect_50x150"
                        }
                    }
                }
            ],
            "elements": [
                {
                    "sync_key": "cw/counts",
                    "kind": "wall",
                    "type_name": "CW_Standard",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                    "curtain": {
                        "columns": [1000.0, 1000.0],
                        "rows": [1500.0, 1500.0],
                        "mullion_types": [
                            { "column": 0, "row": 0, "side": "left", "type": "Mullion_Corner_L" }
                        ],
                        "removed_grid_segments": [
                            { "axis": "v", "line_index": 0, "segment_index": 0 }
                        ]
                    }
                }
            ]
        });

        let v03_ctx = IrV03Context::from_doc(&ir, 1.0, &HashMap::new());
        let cw_el = &ir["elements"][0];
        let boxes = curtain_parts(cw_el, &v03_ctx.curtain, 1.0).unwrap();
        let mut combined_verts = Vec::new();
        let mut combined_tris = Vec::new();
        for part in boxes {
            let (v, t) = part.mesh([0.0, 0.0, 0.0], [1.0, 0.0]);
            let base = combined_verts.len() as u32;
            combined_verts.extend(v);
            combined_tris.extend(t.into_iter().map(|[a, b, c]| [a + base, b + base, c + base]));
        }
        let combined = (combined_verts, combined_tris);

        // Case 1: Matching counts pass.
        let mut el_ok = raw_mesh_to_revit_element("cw/counts", 801, "wall", &combined, [0.0; 3], &[]);
        el_ok.type_name = "CW_Standard".to_string();
        el_ok.is_curtain_wall = true;
        el_ok.curtain_type_info = Some(CurtainTypeInfoSnapshot {
            type_name: "CW_Standard".to_string(),
            panel_type: Some("System Panel: Panel_Glass".to_string()),
            panel_thickness_mm: Some(24.0),
            v_interior_mullion: Some("Mullion_Rect_50x150".to_string()),
            v_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
            v_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
            h_interior_mullion: Some("Mullion_Rect_50x150".to_string()),
            h_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
            h_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
            has_part_counts: true,
            mullion_counts_by_type: HashMap::from([
                ("Mullion_Corner_L".to_string(), 1),
                ("Mullion_Rect_50x150".to_string(), 10),
            ]),
            panel_counts_by_type: HashMap::from([("System Panel: Panel_Glass".to_string(), 3)]),
        });
        let snap_ok = RevitVerifySnapshot {
            document: "CurtainCountsOk".to_string(),
            elements: vec![el_ok.clone()],
            ..Default::default()
        };
        let rep_ok = verify_ir_against_revit(&ir, &snap_ok, &VerifyOptions::default());
        assert!(rep_ok.passed, "matching curtain counts must pass: {:?}", rep_ok);

        // Case 2: Missing corner mullion override and unmerged panels fail with concrete count diffs.
        let mut el_bad = el_ok;
        el_bad.curtain_type_info = Some(CurtainTypeInfoSnapshot {
            type_name: "CW_Standard".to_string(),
            panel_type: Some("System Panel: Panel_Glass".to_string()),
            panel_thickness_mm: Some(24.0),
            v_interior_mullion: Some("Mullion_Rect_50x150".to_string()),
            v_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
            v_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
            h_interior_mullion: Some("Mullion_Rect_50x150".to_string()),
            h_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
            h_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
            has_part_counts: true,
            mullion_counts_by_type: HashMap::from([("Mullion_Rect_50x150".to_string(), 12)]),
            panel_counts_by_type: HashMap::from([("System Panel: Panel_Glass".to_string(), 4)]),
        });
        let snap_bad = RevitVerifySnapshot {
            document: "CurtainCountsBad".to_string(),
            elements: vec![el_bad],
            ..Default::default()
        };
        let rep_bad = verify_ir_against_revit(&ir, &snap_bad, &VerifyOptions::default());
        assert!(!rep_bad.passed, "mismatched curtain part counts must fail");
        assert_eq!(rep_bad.differing.len(), 1);
        assert!(rep_bad.differing[0].reasons.contains(&"curtain_type".to_string()));
        let joined = rep_bad.differing[0].curtain_type_mismatches.join(" | ");
        assert!(joined.contains("mullion_count['Mullion_Corner_L']: expected 1, got 0"), "{joined}");
        assert!(joined.contains("mullion_count['Mullion_Rect_50x150']: expected 10, got 12"), "{joined}");
        assert!(joined.contains("panel_count['Panel_Glass']: expected 3, got 4"), "{joined}");
    }

    #[test]
    fn verify_skips_omitted_curtain_type_specs_and_normalizes_empty_panel_alias() {
        // Case 1: system_types[].curtain omits `panel` -> must NOT fail on panel_count['Glazed'].
        let ir_no_panel = json!({
            "schema_version": "0.4",
            "units": "mm",
            "system_types": [
                { "kind": "mullion", "name": "Mullion_Rect_50x150", "width_mm": 50.0, "depth_mm": 150.0 },
                {
                    "kind": "wall",
                    "name": "CW_NoPanel",
                    "curtain": {
                        "mullions": {
                            "left": "Mullion_Rect_50x150",
                            "right": "Mullion_Rect_50x150",
                            "bottom": "Mullion_Rect_50x150",
                            "top": "Mullion_Rect_50x150"
                        }
                    }
                }
            ],
            "elements": [
                {
                    "sync_key": "cw/no_panel",
                    "kind": "wall",
                    "type_name": "CW_NoPanel",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [1000.0, 0.0, 0.0] },
                    "curtain": { "columns": [1000.0], "rows": [3000.0] }
                }
            ]
        });
        let ctx1 = IrV03Context::from_doc(&ir_no_panel, 1.0, &HashMap::new());
        let boxes1 = curtain_parts(&ir_no_panel["elements"][0], &ctx1.curtain, 1.0).unwrap();
        let (mut v1, mut t1) = (Vec::new(), Vec::new());
        for part in boxes1 {
            let (pv, pt) = part.mesh([0.0, 0.0, 0.0], [1.0, 0.0]);
            let base = v1.len() as u32;
            v1.extend(pv);
            t1.extend(pt.into_iter().map(|[a, b, c]| [a + base, b + base, c + base]));
        }
        let mut el1 = raw_mesh_to_revit_element("cw/no_panel", 811, "wall", &(v1, t1), [0.0; 3], &[]);
        el1.type_name = "CW_NoPanel".to_string();
        el1.is_curtain_wall = true;
        el1.curtain_type_info = Some(CurtainTypeInfoSnapshot {
            type_name: "CW_NoPanel".to_string(),
            panel_type: Some("Glazed".to_string()),
            v_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
            v_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
            h_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
            h_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
            has_part_counts: true,
            mullion_counts_by_type: HashMap::from([("Mullion_Rect_50x150".to_string(), 4)]),
            panel_counts_by_type: HashMap::from([("Glazed".to_string(), 1)]),
            ..Default::default()
        });
        let rep1 = verify_ir_against_revit(
            &ir_no_panel,
            &RevitVerifySnapshot { document: "NoPanel".to_string(), elements: vec![el1], ..Default::default() },
            &VerifyOptions::default(),
        );
        assert!(rep1.passed, "omitted wall type panel must not fail verify: {:?}", rep1);

        // Case 2: system_types[].curtain omits `mullions` and uses `"Empty Panel"` alias -> must PASS!
        let ir_no_mullions = json!({
            "schema_version": "0.4",
            "units": "mm",
            "system_types": [
                { "kind": "curtain_panel", "name": "Panel_Glass", "thickness_mm": 24.0 },
                {
                    "kind": "wall",
                    "name": "CW_NoMullions",
                    "curtain": { "panel": "Panel_Glass" }
                }
            ],
            "elements": [
                {
                    "sync_key": "cw/no_mullions",
                    "kind": "wall",
                    "type_name": "CW_NoMullions",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                    "curtain": {
                        "columns": [1000.0, 1000.0],
                        "rows": [3000.0],
                        "panels": [{ "column": 1, "row": 0, "type": "Empty Panel" }]
                    }
                }
            ]
        });
        let ctx2 = IrV03Context::from_doc(&ir_no_mullions, 1.0, &HashMap::new());
        let boxes2 = curtain_parts(&ir_no_mullions["elements"][0], &ctx2.curtain, 1.0).unwrap();
        let (mut v2, mut t2) = (Vec::new(), Vec::new());
        for part in boxes2 {
            let (pv, pt) = part.mesh([0.0, 0.0, 0.0], [1.0, 0.0]);
            let base = v2.len() as u32;
            v2.extend(pv);
            t2.extend(pt.into_iter().map(|[a, b, c]| [a + base, b + base, c + base]));
        }
        let mut el2 = raw_mesh_to_revit_element("cw/no_mullions", 812, "wall", &(v2, t2), [0.0; 3], &[]);
        el2.type_name = "CW_NoMullions".to_string();
        el2.is_curtain_wall = true;
        el2.curtain_type_info = Some(CurtainTypeInfoSnapshot {
            type_name: "CW_NoMullions".to_string(),
            panel_type: Some("Panel_Glass".to_string()),
            panel_thickness_mm: Some(24.0),
            has_part_counts: true,
            mullion_counts_by_type: HashMap::from([("Mullion_Rect_50x150".to_string(), 6)]),
            panel_counts_by_type: HashMap::from([
                ("Panel_Glass".to_string(), 1),
                ("Empty".to_string(), 1),
            ]),
            ..Default::default()
        });
        let rep2 = verify_ir_against_revit(
            &ir_no_mullions,
            &RevitVerifySnapshot { document: "NoMullions".to_string(), elements: vec![el2], ..Default::default() },
            &VerifyOptions::default(),
        );
        assert!(rep2.passed, "omitted wall type mullions and Empty Panel alias must pass verify: {:?}", rep2);
    }
}
