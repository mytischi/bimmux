//! Sync & query command handlers: `plan`, `apply`, `pull`, `catalog`, `capture`,
//! `ping`, `info`, `doctor`, and out-of-band IR RPC payload preparation.

mod diagnostics;
mod format;
mod only_filter;
mod preflight;
#[cfg(test)]
mod tests;

pub use diagnostics::{run_doctor, run_info, run_ping};
#[allow(unused_imports)]
pub(crate) use diagnostics::{
    build_doctor_protocol_checks, enrich_ping_response, extract_doctor_base_point,
    format_doctor_base_point_line, format_doctor_protocol_lines, format_ping_human,
};
pub use format::format_failed_elements_error_extra;
#[allow(unused_imports)]
pub(crate) use format::{
    format_baseline_diff_lines, format_failed_elements_lines, format_kept_levels_lines,
    format_plan_family_actions_lines, format_plan_lossy_line, format_plan_warnings_lines,
    print_apply_human, print_plan_human,
};
#[allow(unused_imports)]
pub(crate) use only_filter::{filter_ir_by_only, sync_key_glob_matches, OnlyFilterOutcome};
#[allow(unused_imports)]
pub(crate) use preflight::{
    decode_shared_params_bytes, enforce_guards_for_target, enforce_guards_for_target_at,
    enforce_guards_preflight, enforce_guards_preflight_at, enforce_project_write_mode,
    is_valid_shared_params_text, resolve_and_validate_shared_params, validate_shared_params_file,
};

use crate::apply_batches;
use crate::cli_args::{CaptureArgs, Cli, FamilyPolicy, PullArgs};
use crate::errors::{
    CliError, EXIT_INTERNAL, EXIT_OK, EXIT_PARTIAL, EXIT_VALIDATION_OR_DIFF,
};
use crate::{family_map, ir, paths, pipe, update};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

const DEFAULT_OOB_THRESHOLD_BYTES: usize = 2 * 1024 * 1024;
static OOB_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn pipe_err(msg: String) -> CliError {
    CliError::unreachable(
        "PIPE_ERROR",
        msg,
        "Verify Revit is running and responsive via 'bimmux targets' or restart with 'bimmux up'.",
    )
}

pub(crate) fn check_rpc_ok(resp: &Value) -> Result<(), CliError> {
    if resp.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    Err(CliError::from_rpc(resp))
}

pub(crate) fn output_rpc(resp: &Value, json_mode: bool, label: &str) -> Result<u8, CliError> {
    check_rpc_ok(resp)?;
    if json_mode {
        println!("{}", serde_json::to_string(resp).unwrap());
    } else {
        let lat = resp["latency_ms"].as_f64().unwrap_or(0.0);
        println!("[{}] ok ({:.2} ms)", label, lat);
        println!("{}", serde_json::to_string_pretty(&resp["result"]).unwrap());
    }
    Ok(EXIT_OK)
}

pub fn run_pull(cli: &Cli, p: &PullArgs) -> Result<u8, CliError> {
    let target = pipe::resolve_target(cli.target.as_deref())?;
    let resp = if p.catalog {
        pipe::call_pipe(
            &target.meta.pipe_name,
            "catalog",
            json!({ "limit": 200, "expected_doc": cli.doc.as_deref().unwrap_or("") }),
            15000,
        )
    } else {
        let cats: Vec<String> = p
            .categories
            .as_deref()
            .map(|s| {
                s.split(',')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let extra_params: Vec<String> = p
            .params
            .as_deref()
            .map(|s| {
                s.split(',')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        pipe::call_pipe(
            &target.meta.pipe_name,
            "pull",
            json!({
                "categories": cats,
                "tracked_only": p.tracked_only,
                "include_inserts": p.include_inserts,
                "inserts_as_instances": p.inserts_as_instances,
                "include_links": p.include_links,
                "include_quantities": p.quantities,
                "include_drawings": p.drawings,
                "extra_params": extra_params,
                "units": p.units,
                "origin": p.origin,
                "expected_doc": cli.doc.as_deref().unwrap_or("")
            }),
            60000,
        )
    }
    .map_err(pipe_err)?;

    check_rpc_ok(&resp)?;
    let payload = resp.get("result").cloned().unwrap_or(Value::Null);
    let serialized = if p.ndjson && !p.catalog {
        ir::serialize_ndjson(&payload).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "SERIALIZATION_ERROR",
                format!("Failed serializing Scene/BIM IR as NDJSON: {}", e),
            )
        })?
    } else if p.out.is_some() {
        serde_json::to_string_pretty(&payload).unwrap()
    } else {
        serde_json::to_string(&payload).unwrap()
    };

    if let Some(out_path) = &p.out {
        let file_bytes = if p.ndjson && !p.catalog {
            format!("{}\n", serialized)
        } else {
            serialized
        };
        fs::write(out_path, &file_bytes).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "IO_ERROR",
                format!("Failed writing '{}': {}", out_path.display(), e),
            )
        })?;
        eprintln!("Wrote {} bytes -> {}", file_bytes.len(), out_path.display());
    } else {
        println!("{}", serialized);
    }
    Ok(EXIT_OK)
}

pub(crate) fn call_plan(
    pipe_name: &str,
    ir_doc: &Value,
    base_params: Map<String, Value>,
    pipe_timeout_ms: u64,
) -> Result<Value, CliError> {
    let (rpc_params, oob_tmp) = prepare_ir_rpc_params(ir_doc, base_params)?;
    let pipe_res = pipe::call_pipe(pipe_name, "plan", rpc_params, pipe_timeout_ms);
    if let Some(tmp) = oob_tmp {
        let _ = fs::remove_file(tmp);
    }
    let resp = pipe_res.map_err(pipe_err)?;
    check_rpc_ok(&resp)?;
    Ok(resp)
}

pub(crate) fn normalize_delete_keys(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for entry in raw {
        for part in entry.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

pub(crate) fn prepare_baseline_rpc_params_with_threshold(
    baseline_path: Option<&Path>,
    delete_keys: &[String],
    base_params: &mut Map<String, Value>,
    threshold: usize,
) -> Result<Option<PathBuf>, CliError> {
    let normalized_keys = normalize_delete_keys(delete_keys);
    if !normalized_keys.is_empty() && baseline_path.is_none() {
        return Err(CliError::validation(
            "DELETE_KEYS_REQUIRES_BASELINE",
            "--delete-keys requires --baseline <file.ir.json>.",
            "Pass --baseline <file.ir.json> alongside --delete-keys, or use --prune for tracked-element cleanup.",
            None,
        ));
    }

    let Some(bp) = baseline_path else {
        return Ok(None);
    };

    let loaded_baseline = ir::load_ir(Some(bp))?;
    let serialized = serde_json::to_string(&loaded_baseline.doc).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "SERIALIZATION_ERROR",
            format!("Failed serializing baseline IR payload: {}", e),
        )
    })?;

    if !normalized_keys.is_empty() {
        base_params.insert("explicit_delete_keys".into(), json!(normalized_keys));
    }

    if serialized.len() > threshold {
        let ts = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
            + OOB_TEMP_SEQ.fetch_add(1, Ordering::Relaxed) as u128;
        let tmp_path = std::env::temp_dir().join(format!(
            "bimmux_baseline_{}_{}.json",
            std::process::id(),
            ts
        ));
        fs::write(&tmp_path, serialized.as_bytes()).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "IO_ERROR",
                format!(
                    "Failed writing out-of-band baseline IR payload '{}': {}",
                    tmp_path.display(),
                    e
                ),
            )
        })?;
        base_params.insert(
            "baseline_path".into(),
            Value::String(tmp_path.to_string_lossy().to_string()),
        );
        base_params.insert("baseline_delete_after_read".into(), Value::Bool(false));
        Ok(Some(tmp_path))
    } else {
        base_params.insert("baseline_ir".into(), loaded_baseline.doc);
        Ok(None)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_plan(
    cli: &Cli,
    input: Option<&Path>,
    prune: bool,
    fallback_types: bool,
    no_annotations: bool,
    detailed_exitcode: bool,
    maps: &[PathBuf],
    no_auto_map: bool,
    only: &[String],
    shared_params: Option<&Path>,
    families: FamilyPolicy,
    baseline: Option<&Path>,
    delete_keys: &[String],
    keep_existing_levels: bool,
    json_mode: bool,
) -> Result<u8, CliError> {
    let mut loaded = ir::load_ir(input)?;
    let hint_dir = if loaded.base_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&loaded.base_dir))
    };
    let resolved_shared_params =
        resolve_and_validate_shared_params(shared_params, hint_dir.as_deref())?;
    let resolved_map =
        family_map::resolve_family_map_cascade(maps, hint_dir.as_deref(), no_auto_map)?;
    if !resolved_map.is_empty() && loaded.doc.get("family_definitions").is_some() {
        family_map::apply_family_map_to_ir(&mut loaded.doc, &resolved_map);
        ir::validate_and_enrich_ir(&mut loaded.doc)?;
    }

    let only_outcome = if !only.is_empty() {
        let outcome = filter_ir_by_only(&loaded.doc, only, prune)?;
        loaded.doc = outcome.filtered_ir.clone();
        Some(outcome)
    } else {
        None
    };

    let client_lossy = bimmux_ir::summarize_lossy_elements(&loaded.doc);

    let mut base_params = Map::new();
    let baseline_tmp = prepare_baseline_rpc_params_with_threshold(
        baseline,
        delete_keys,
        &mut base_params,
        oob_threshold_bytes(),
    )?;

    let target = match pipe::resolve_target(cli.target.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            if let Some(tmp) = baseline_tmp {
                let _ = fs::remove_file(tmp);
            }
            return Err(e);
        }
    };
    let ir_ver_warn = update::check_ir_source_version(
        &loaded.doc,
        update::CURRENT_VERSION,
        target.meta.daemon_version.as_deref(),
    );
    base_params.insert("prune".into(), Value::Bool(prune));
    base_params.insert("fallback_types".into(), Value::Bool(fallback_types));
    base_params.insert("apply_annotations".into(), Value::Bool(!no_annotations));
    base_params.insert(
        "family_policy".into(),
        Value::String(families.as_str().to_string()),
    );
    base_params.insert(
        "keep_existing_levels".into(),
        Value::Bool(keep_existing_levels),
    );
    base_params.insert(
        "expected_doc".into(),
        Value::String(cli.doc.as_deref().unwrap_or("").to_string()),
    );
    if let Some(ref sp) = resolved_shared_params {
        base_params.insert("shared_params".into(), Value::String(sp.clone()));
    }
    if let Some(ref outcome) = only_outcome {
        base_params.insert("only_patterns".into(), json!(outcome.patterns));
        if !outcome.unmatched_patterns.is_empty() {
            base_params.insert(
                "unmatched_ir_only_patterns".into(),
                json!(outcome.unmatched_patterns),
            );
        }
    }
    let plan_res = call_plan(&target.meta.pipe_name, &loaded.doc, base_params, 35000);
    if let Some(tmp) = baseline_tmp {
        let _ = fs::remove_file(tmp);
    }
    let mut resp = plan_res?;
    if let Some(res_obj) = resp.get_mut("result").and_then(Value::as_object_mut) {
        if let Some(ref outcome) = only_outcome {
            res_obj.insert("only_filter".into(), outcome.summary_json.clone());
        }
        if !res_obj.contains_key("lossy_summary") && !client_lossy.is_empty() {
            res_obj.insert("lossy_summary".into(), client_lossy.to_json());
        }
    }
    if let Some(ref w) = ir_ver_warn {
        update::attach_ir_version_warning(&mut resp, w);
    }
    let res = &resp["result"];
    if json_mode {
        let serialized = serde_json::to_string(&resp).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "SERIALIZATION_ERROR",
                format!("Failed serializing plan response: {}", e),
            )
        })?;
        println!("{}", serialized);
    } else {
        if let Some(ref w) = ir_ver_warn {
            eprintln!("Warning [{}]: {} {}", w.code, w.message, w.hint);
        }
        print_plan_human(res, resp["latency_ms"].as_f64().unwrap_or(0.0));
    }

    let has_changes = res["has_changes"].as_bool().unwrap_or(false);
    let missing_lvls = res["missing_levels"].as_array().map(|a| a.len()).unwrap_or(0);
    let missing_types = res["missing_types"].as_array().map(|a| a.len()).unwrap_or(0);
    if detailed_exitcode
        && (has_changes || missing_lvls > 0 || (!fallback_types && missing_types > 0))
    {
        return Ok(EXIT_VALIDATION_OR_DIFF);
    }
    Ok(EXIT_OK)
}

pub(crate) fn apply_pipe_timeout_ms(daemon_timeout_ms: u64) -> u64 {
    daemon_timeout_ms.max(1000).saturating_add(5000)
}

pub(crate) fn normalize_apply_failed_elements(resp: &mut Value, keep_going: bool) {
    let Some(res_obj) = resp.get_mut("result").and_then(Value::as_object_mut) else {
        return;
    };

    let mut normalized: Vec<Value> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    let mut push_item = |sync_key: &str, kind: &str, code: &str, message: &str| {
        if !sync_key.is_empty() && !seen_keys.insert(sync_key.to_string()) {
            return;
        }
        let eff_code = if code.trim().is_empty() {
            "REVIT_API_ERROR"
        } else {
            code.trim()
        };
        normalized.push(json!({
            "sync_key": sync_key,
            "kind": kind,
            "code": eff_code,
            "message": message,
        }));
    };

    if let Some(arr) = res_obj.get("failed_elements").and_then(Value::as_array) {
        for item in arr {
            let sk = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
            let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
            let code = item
                .get("code")
                .or_else(|| item.get("error_code"))
                .and_then(Value::as_str)
                .unwrap_or("REVIT_API_ERROR");
            let msg = item
                .get("message")
                .or_else(|| item.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("");
            push_item(sk, kind, code, msg);
        }
    }

    if let Some(arr) = res_obj.get("results").and_then(Value::as_array) {
        for item in arr {
            if item.get("action").and_then(Value::as_str) != Some("failed") {
                continue;
            }
            let sk = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
            let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
            let code = item
                .get("error_code")
                .or_else(|| item.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("REVIT_API_ERROR");
            let msg = item
                .get("error")
                .or_else(|| item.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("");
            push_item(sk, kind, code, msg);
        }
    }

    let norm_len = normalized.len() as u64;
    res_obj.insert("failed_elements".into(), Value::Array(normalized));
    if !res_obj.contains_key("keep_going") {
        res_obj.insert("keep_going".into(), Value::Bool(keep_going));
    }

    let (created, updated, adopted, recreated, failed_count) =
        if let Some(sum) = res_obj.get_mut("summary").and_then(Value::as_object_mut) {
            let skipped = sum.get("skipped").and_then(Value::as_u64).unwrap_or(0);
            if !sum.contains_key("noop") {
                sum.insert("noop".into(), json!(skipped));
            }
            let cur_failed = sum.get("failed").and_then(Value::as_u64).unwrap_or(0);
            let eff_failed = cur_failed.max(norm_len);
            sum.insert("failed".into(), json!(eff_failed));
            (
                sum.get("created").and_then(Value::as_u64).unwrap_or(0),
                sum.get("updated").and_then(Value::as_u64).unwrap_or(0),
                sum.get("adopted").and_then(Value::as_u64).unwrap_or(0),
                sum.get("recreated").and_then(Value::as_u64).unwrap_or(0),
                eff_failed,
            )
        } else {
            (0, 0, 0, 0, norm_len)
        };

    let partial_success =
        failed_count > 0 && (created + updated + adopted + recreated) > 0;
    res_obj.insert("partial_success".into(), Value::Bool(partial_success));
}

#[allow(clippy::too_many_arguments)]
pub fn run_apply(
    cli: &Cli,
    input: Option<&Path>,
    prune: bool,
    fallback_types: bool,
    no_annotations: bool,
    colors: bool,
    strict: bool,
    maps: &[PathBuf],
    no_auto_map: bool,
    timeout_ms: u64,
    batch_seconds: u64,
    only: &[String],
    shared_params: Option<&Path>,
    families: FamilyPolicy,
    allow_lossy: bool,
    baseline: Option<&Path>,
    delete_keys: &[String],
    keep_existing_levels: bool,
    keep_going: bool,
    json_mode: bool,
) -> Result<u8, CliError> {
    let effective_timeout_ms = timeout_ms.max(1000);
    let mut loaded = ir::load_ir(input)?;
    let hint_dir = if loaded.base_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&loaded.base_dir))
    };
    enforce_project_write_mode(hint_dir.as_deref(), "apply")?;
    enforce_guards_preflight(cli.doc.as_deref(), "apply")?;
    let resolved_shared_params =
        resolve_and_validate_shared_params(shared_params, hint_dir.as_deref())?;
    let resolved_map =
        family_map::resolve_family_map_cascade(maps, hint_dir.as_deref(), no_auto_map)?;
    if !resolved_map.is_empty() && loaded.doc.get("family_definitions").is_some() {
        family_map::apply_family_map_to_ir(&mut loaded.doc, &resolved_map);
        ir::validate_and_enrich_ir(&mut loaded.doc)?;
    }

    let only_outcome = if !only.is_empty() {
        let outcome = filter_ir_by_only(&loaded.doc, only, prune)?;
        loaded.doc = outcome.filtered_ir.clone();
        Some(outcome)
    } else {
        None
    };

    let mut base_params = Map::new();
    let baseline_tmp = prepare_baseline_rpc_params_with_threshold(
        baseline,
        delete_keys,
        &mut base_params,
        oob_threshold_bytes(),
    )?;

    let target = match pipe::resolve_target(cli.target.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            if let Some(tmp) = baseline_tmp {
                let _ = fs::remove_file(tmp);
            }
            return Err(e);
        }
    };
    if let Err(e) = enforce_guards_for_target(&target, cli.doc.as_deref(), "apply") {
        if let Some(tmp) = baseline_tmp {
            let _ = fs::remove_file(tmp);
        }
        return Err(e);
    }
    let ir_ver_warn = update::check_ir_source_version(
        &loaded.doc,
        update::CURRENT_VERSION,
        target.meta.daemon_version.as_deref(),
    );
    base_params.insert("prune".into(), Value::Bool(prune));
    base_params.insert("fallback_types".into(), Value::Bool(fallback_types));
    base_params.insert("apply_annotations".into(), Value::Bool(!no_annotations));
    base_params.insert("apply_colors".into(), Value::Bool(colors));
    base_params.insert(
        "family_policy".into(),
        Value::String(families.as_str().to_string()),
    );
    base_params.insert("allow_lossy".into(), Value::Bool(allow_lossy));
    base_params.insert(
        "keep_existing_levels".into(),
        Value::Bool(keep_existing_levels),
    );
    base_params.insert("keep_going".into(), Value::Bool(keep_going));
    base_params.insert("base_dir".into(), Value::String(loaded.base_dir));
    base_params.insert(
        "expected_doc".into(),
        Value::String(cli.doc.as_deref().unwrap_or("").to_string()),
    );
    if let Some(ref sp) = resolved_shared_params {
        base_params.insert("shared_params".into(), Value::String(sp.clone()));
    }
    if let Some(ref outcome) = only_outcome {
        base_params.insert("only_patterns".into(), json!(outcome.patterns));
        if !outcome.unmatched_patterns.is_empty() {
            base_params.insert(
                "unmatched_ir_only_patterns".into(),
                json!(outcome.unmatched_patterns),
            );
        }
    }
    let apply_res = apply_batches::call_apply(
        &target.meta.pipe_name,
        &loaded.doc,
        base_params,
        effective_timeout_ms,
        batch_seconds,
        |batch| eprintln!("{}", apply_batches::progress_line(batch)),
    );
    if let Some(tmp) = baseline_tmp {
        let _ = fs::remove_file(tmp);
    }
    let mut resp = apply_res?;
    normalize_apply_failed_elements(&mut resp, keep_going);
    if let Some(ref outcome) = only_outcome {
        if let Some(res_obj) = resp.get_mut("result").and_then(Value::as_object_mut) {
            res_obj.insert("only_filter".into(), outcome.summary_json.clone());
        }
    }
    if let Some(ref w) = ir_ver_warn {
        update::attach_ir_version_warning(&mut resp, w);
    }
    let res = &resp["result"];
    if json_mode {
        let serialized = serde_json::to_string(&resp).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "SERIALIZATION_ERROR",
                format!("Failed serializing apply response: {}", e),
            )
        })?;
        println!("{}", serialized);
    } else {
        print_apply_human(
            res,
            &resp["warnings"],
            resp["latency_ms"].as_f64().unwrap_or(0.0),
        );
    }

    let failed = res["summary"]["failed"].as_u64().unwrap_or(0);
    let failed_elements_count = res["failed_elements"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    let drawings_failed = res
        .get("drawings")
        .and_then(Value::as_object)
        .and_then(|d| d.get("summary").and_then(Value::as_object).or(Some(d)))
        .and_then(|s| s.get("failed"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let fallback_used = res["results"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .any(|r| r["used_mesh_fallback"].as_bool() == Some(true))
        })
        .unwrap_or(false);

    if failed > 0 || failed_elements_count > 0 || drawings_failed > 0 || (strict && fallback_used) {
        return Ok(EXIT_PARTIAL);
    }
    Ok(EXIT_OK)
}

pub fn run_capture(cli: &Cli, c: &CaptureArgs, json_mode: bool) -> Result<u8, CliError> {
    let view_mode = c.view.trim().to_ascii_lowercase();
    let mutates_view = view_mode != "active" && view_mode != "named";
    if mutates_view {
        enforce_guards_preflight(cli.doc.as_deref(), "capture")?;
    }
    let target = pipe::resolve_target(cli.target.as_deref())?;
    if mutates_view {
        enforce_guards_for_target(&target, cli.doc.as_deref(), "capture")?;
    }
    let keys: Vec<String> = c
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
        "capture_views",
        json!({
            "out_path": paths::abs_path_string(&c.out),
            "view_mode": c.view,
            "view_name": c.view_name.as_deref().unwrap_or(""),
            "width_px": c.width,
            "display_style": c.style,
            "detail_level": c.detail,
            "sync_keys": keys,
            "padding_mm": c.padding_mm,
            "section_box": !c.no_section_box,
            "tracked_only_box": !c.all_elements,
            "expected_doc": cli.doc.as_deref().unwrap_or("")
        }),
        65000,
    )
    .map_err(pipe_err)?;

    check_rpc_ok(&resp)?;
    if json_mode {
        println!("{}", serde_json::to_string(&resp).unwrap());
    } else {
        let res = &resp["result"];
        println!(
            "Captured '{}' ({}, {} px, {} bytes, section_box={}) -> {} ({:.1} ms)",
            res["view_name"].as_str().unwrap_or("?"),
            res["display_style"].as_str().unwrap_or("?"),
            res["width_px"].as_u64().unwrap_or(0),
            res["file_size_bytes"].as_u64().unwrap_or(0),
            res["section_box_applied"].as_bool().unwrap_or(false),
            res["path"].as_str().unwrap_or("?"),
            resp["latency_ms"].as_f64().unwrap_or(0.0),
        );
    }
    Ok(EXIT_OK)
}

fn oob_threshold_bytes() -> usize {
    std::env::var("BIMMUX_OOB_THRESHOLD_BYTES")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_OOB_THRESHOLD_BYTES)
}

pub(crate) fn prepare_ir_rpc_params(
    ir_doc: &Value,
    base_params: Map<String, Value>,
) -> Result<(Value, Option<PathBuf>), CliError> {
    prepare_ir_rpc_params_with_threshold(ir_doc, base_params, oob_threshold_bytes())
}

pub(crate) fn prepare_ir_rpc_params_with_threshold(
    ir_doc: &Value,
    mut base_params: Map<String, Value>,
    threshold: usize,
) -> Result<(Value, Option<PathBuf>), CliError> {
    let serialized = serde_json::to_string(ir_doc).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "SERIALIZATION_ERROR",
            format!("Failed serializing Scene/BIM IR payload: {}", e),
        )
    })?;

    if serialized.len() > threshold {
        let ts = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
            + OOB_TEMP_SEQ.fetch_add(1, Ordering::Relaxed) as u128;
        let tmp_path = std::env::temp_dir().join(format!(
            "bimmux_ir_{}_{}.json",
            std::process::id(),
            ts
        ));
        fs::write(&tmp_path, serialized.as_bytes()).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "IO_ERROR",
                format!(
                    "Failed writing out-of-band IR payload '{}': {}",
                    tmp_path.display(),
                    e
                ),
            )
        })?;
        base_params.insert(
            "ir_path".to_string(),
            Value::String(tmp_path.to_string_lossy().to_string()),
        );
        base_params.insert("delete_after_read".to_string(), Value::Bool(true));
        Ok((Value::Object(base_params), Some(tmp_path)))
    } else {
        base_params.insert("ir".to_string(), ir_doc.clone());
        Ok((Value::Object(base_params), None))
    }
}
