use super::{DrawingQaReport, DrawingQaSummary, VerifyReport};
use crate::cmd_sync::{check_rpc_ok, pipe_err};
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use crate::pipe;
use serde_json::{json, Map, Value};
use std::fmt::Write as _;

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

pub(super) fn call_live_drawing_qa(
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
