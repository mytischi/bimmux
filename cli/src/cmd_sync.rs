//! Sync & query command handlers: `plan`, `apply`, `pull`, `catalog`, `capture`,
//! `ping`, `info`, `doctor`, and out-of-band IR RPC payload preparation.

use crate::apply_batches;
use crate::cli_args::{CaptureArgs, Cli, FamilyPolicy, PullArgs};
use crate::errors::{
    CliError, EXIT_INTERNAL, EXIT_OK, EXIT_PARTIAL, EXIT_REVIT_API, EXIT_VALIDATION_OR_DIFF,
};
use crate::{family_map, ir, paths, pipe, update};
use bimmux_rpc::guards::{
    check_document_guard_at, guards_file_path, is_doc_guarded, load_guards_config, load_guards_from,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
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

pub(crate) fn enrich_ping_response(resp: &Value) -> (Value, bimmux_rpc::ProtocolCheck) {
    let daemon_version = bimmux_rpc::extract_protocol_version(resp);
    let check = bimmux_rpc::check_protocol_version(daemon_version);
    let mut enriched = resp.clone();
    if let Some(obj) = enriched.as_object_mut() {
        obj.insert(
            "cli_protocol_version".into(),
            json!(bimmux_rpc::PROTOCOL_VERSION),
        );
        obj.insert(
            "daemon_protocol_version".into(),
            match daemon_version {
                Some(v) => json!(v),
                None => Value::Null,
            },
        );
        obj.insert("protocol_compatible".into(), json!(check.is_compatible()));
        if let Some(warn) = check.warning() {
            obj.insert("protocol_warning".into(), json!(warn));
        }
    }
    (enriched, check)
}

pub(crate) fn format_ping_human(
    resp: &Value,
    check: &bimmux_rpc::ProtocolCheck,
) -> Result<String, CliError> {
    let lat = resp
        .get("latency_ms")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let pretty_result = serde_json::to_string_pretty(resp.get("result").unwrap_or(&Value::Null))
        .map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "SERIALIZATION_ERROR",
                format!("Failed serializing ping response: {}", e),
            )
        })?;
    let protocol_line = match check {
        bimmux_rpc::ProtocolCheck::Compatible => format!(
            "Protocol: v{} (compatible with CLI v{})",
            bimmux_rpc::PROTOCOL_VERSION,
            bimmux_rpc::PROTOCOL_VERSION
        ),
        bimmux_rpc::ProtocolCheck::Missing => format!(
            "Protocol: unknown (CLI expects v{}) [WARN]\nWARNING: {}",
            bimmux_rpc::PROTOCOL_VERSION,
            check.message()
        ),
        bimmux_rpc::ProtocolCheck::Mismatch { cli, daemon } => format!(
            "Protocol: daemon v{} != CLI v{} [MISMATCH]\nWARNING: {}",
            daemon,
            cli,
            check.message()
        ),
    };
    Ok(format!(
        "[ping] ok ({:.2} ms)\n{}\n{}",
        lat, protocol_line, pretty_result
    ))
}

pub(crate) fn build_doctor_protocol_checks(targets: &[&pipe::LiveTarget]) -> Vec<Value> {
    targets
        .iter()
        .map(|t| {
            let daemon_version = t.live_protocol_version.or(t.meta.protocol_version);
            let check = bimmux_rpc::check_protocol_version(daemon_version);
            json!({
                "pid": t.meta.pid,
                "revit_version": t.meta.revit_version,
                "daemon_version": t.meta.daemon_version,
                "cli_protocol_version": bimmux_rpc::PROTOCOL_VERSION,
                "daemon_protocol_version": daemon_version,
                "compatible": check.is_compatible(),
                "status": check.status_str(),
                "message": check.message(),
            })
        })
        .collect()
}

pub(crate) fn format_doctor_protocol_lines(protocol_checks: &[Value]) -> Vec<String> {
    if protocol_checks.is_empty() {
        return vec![format!(
            "Protocol     : CLI v{} (no live Revit daemons)",
            bimmux_rpc::PROTOCOL_VERSION
        )];
    }

    protocol_checks
        .iter()
        .map(|entry| {
            let pid = entry.get("pid").and_then(Value::as_u64).unwrap_or(0);
            let revit_ver = entry
                .get("revit_version")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("unknown");
            let status = entry
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("error");
            let cli_proto = entry
                .get("cli_protocol_version")
                .and_then(Value::as_u64)
                .unwrap_or(u64::from(bimmux_rpc::PROTOCOL_VERSION));
            let msg = entry.get("message").and_then(Value::as_str).unwrap_or("");
            match status {
                "ok" => {
                    let daemon_proto = entry
                        .get("daemon_protocol_version")
                        .and_then(Value::as_u64)
                        .unwrap_or(cli_proto);
                    format!(
                        "Protocol     : [OK] PID {} (Revit {}) daemon v{} == CLI v{}",
                        pid, revit_ver, daemon_proto, cli_proto
                    )
                }
                "warn" => format!(
                    "Protocol     : [WARN] PID {} (Revit {}) - {}",
                    pid, revit_ver, msg
                ),
                _ => format!(
                    "Protocol     : [ERROR] PID {} (Revit {}) - {}",
                    pid, revit_ver, msg
                ),
            }
        })
        .collect()
}

pub fn run_ping(cli: &Cli, json_mode: bool) -> Result<u8, CliError> {
    let target = pipe::resolve_target(cli.target.as_deref())?;
    let resp = pipe::call_pipe(&target.meta.pipe_name, "ping", json!({}), 2000).map_err(pipe_err)?;
    check_rpc_ok(&resp)?;
    let (enriched, check) = enrich_ping_response(&resp);
    if json_mode {
        let serialized = serde_json::to_string(&enriched).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "SERIALIZATION_ERROR",
                format!("Failed serializing ping response: {}", e),
            )
        })?;
        println!("{}", serialized);
    } else {
        println!("{}", format_ping_human(&enriched, &check)?);
    }
    Ok(EXIT_OK)
}

pub fn run_info(cli: &Cli, timeout_ms: u64, strict_ui: bool, json_mode: bool) -> Result<u8, CliError> {
    let target = pipe::resolve_target(cli.target.as_deref())?;
    let resp = pipe::call_pipe(
        &target.meta.pipe_name,
        "info",
        json!({ "timeout_ms": timeout_ms, "strict_ui": strict_ui }),
        timeout_ms + 2000,
    )
    .map_err(pipe_err)?;
    output_rpc(&resp, json_mode, "info")
}

pub fn run_doctor(target_selector: Option<&str>, json_mode: bool) -> Result<u8, CliError> {
    // Strictly read-only: never mutate installed Revit DLLs during a diagnostic check.
    let update_status = update::cached_update_check(None, false);
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    let mut versions = Vec::new();
    let mut pending_years: Vec<String> = Vec::new();
    for yr in ["2024", "2025", "2026"] {
        let exe = paths::revit_exe_path(yr);
        let addin_dir = PathBuf::from(&appdata)
            .join("Autodesk")
            .join("Revit")
            .join("Addins")
            .join(yr);
        let manifest = addin_dir.join(format!("Bimmux.R{}.addin", &yr[2..]));
        let dll = addin_dir.join("Bimmux").join("Bimmux.RevitDaemon.dll");
        let pending_dll = addin_dir
            .join("Bimmux")
            .join("Bimmux.RevitDaemon.dll.pending");
        let is_pending = pending_dll.exists();
        if is_pending {
            pending_years.push(yr.to_string());
        }
        versions.push(json!({
            "year": yr,
            "revit_installed": exe.exists(),
            "revit_exe": exe.to_string_lossy(),
            "manifest_installed": manifest.exists(),
            "dll_installed": dll.exists(),
            "dll_update_pending": is_pending,
            "dll_path": dll.to_string_lossy()
        }));
    }

    let targets = pipe::probe_targets().unwrap_or_default();
    let live_targets: Vec<&pipe::LiveTarget> = targets.iter().filter(|t| t.alive).collect();
    let live_count = live_targets.len();

    // ARC-146: Read Project Base Point shift & rotation for open document(s) (read-only info RPC).
    let inspect_targets: Vec<&pipe::LiveTarget> = match target_selector {
        Some(sel) => pipe::select_target(
            &live_targets.iter().map(|t| (*t).clone()).collect::<Vec<_>>(),
            Some(sel),
        )
        .ok()
        .and_then(|chosen| live_targets.iter().copied().find(|t| t.meta.pid == chosen.meta.pid))
        .into_iter()
        .collect(),
        None => live_targets.clone(),
    };
    let protocol_checks = build_doctor_protocol_checks(&inspect_targets);
    let protocol_compatible = protocol_checks
        .iter()
        .all(|c| c.get("compatible").and_then(Value::as_bool) == Some(true));

    let mut document_base_points: Vec<Value> = Vec::new();
    for t in &inspect_targets {
        if let Ok(resp) = pipe::call_pipe(
            &t.meta.pipe_name,
            "info",
            json!({ "timeout_ms": 2000, "strict_ui": false }),
            2500,
        ) {
            if let Some(entry) = extract_doctor_base_point(&resp, t.meta.pid) {
                document_base_points.push(entry);
            }
        }
    }
    let primary_base_point = if document_base_points.len() == 1 {
        Some(document_base_points[0].clone())
    } else {
        None
    };

    let py_ok = Command::new("python")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let rhino3dm_ok = Command::new("python")
        .args(["-c", "import rhino3dm"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    let rhinocode_exe = paths::find_rhinocode_exe();
    let rhinocode_live_count = rhinocode_exe
        .as_ref()
        .and_then(|exe| Command::new(exe).arg("list").output().ok())
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| l.contains("rhinocode_remotepipe_"))
                .count()
        })
        .unwrap_or(0);
    let guards_cfg = load_guards_config();
    let skills = update::inspect_installed_skills();
    let bin_report = update::inspect_installed_binaries();

    let report = json!({
        "ok": true,
        "revit_connected": live_count > 0,
        "version": update::CURRENT_VERSION,
        "cli_protocol_version": bimmux_rpc::PROTOCOL_VERSION,
        "protocol_compatible": protocol_compatible,
        "protocol_checks": protocol_checks,
        "update": update_status,
        "skills": skills,
        "binaries": bin_report.binaries,
        "version_warnings": bin_report.warnings,
        "applied_pending_revit_years": Vec::<String>::new(),
        "pending_revit_years": pending_years,
        "revit_versions": versions,
        "live_daemons": live_count,
        "targets": targets,
        "project_base_point": primary_base_point,
        "document_base_points": document_base_points,
        "python_available": py_ok,
        "rhino3dm_available": rhino3dm_ok,
        "rhinocode_exe": rhinocode_exe.as_ref().map(|p| p.to_string_lossy().to_string()),
        "rhinocode_live_instances": rhinocode_live_count,
        "guards": guards_cfg
    });

    if json_mode {
        let serialized = serde_json::to_string(&report).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "SERIALIZATION_ERROR",
                format!("Failed serializing doctor report: {}", e),
            )
        })?;
        println!("{}", serialized);
    } else {
        println!("bimmux doctor (v{})", update::CURRENT_VERSION);
        if let Some(revit_versions) = report.get("revit_versions").and_then(Value::as_array) {
            for v in revit_versions {
                let pending_tag = if v.get("dll_update_pending").and_then(Value::as_bool)
                    == Some(true)
                {
                    " [update pending restart]"
                } else {
                    ""
                };
                println!(
                    "  Revit {} : exe={} manifest={} dll={}{}",
                    v.get("year").and_then(Value::as_str).unwrap_or("-"),
                    v.get("revit_installed").unwrap_or(&Value::Null),
                    v.get("manifest_installed").unwrap_or(&Value::Null),
                    v.get("dll_installed").unwrap_or(&Value::Null),
                    pending_tag
                );
            }
        }
        println!("  Live daemons : {}", live_count);
        for line in format_doctor_protocol_lines(&protocol_checks) {
            println!("  {}", line);
        }
        for bp_entry in &document_base_points {
            if let Some(line) = format_doctor_base_point_line(bp_entry) {
                println!("  {}", line);
            }
        }
        println!("  Python       : {} (rhino3dm={})", py_ok, rhino3dm_ok);
        println!(
            "  RhinoCode    : {} (live instances={})",
            rhinocode_exe
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| "not found".into()),
            rhinocode_live_count
        );
        if let Some(err_msg) = guards_cfg.get("error").and_then(Value::as_str) {
            println!("  Guards (R/O) : ERROR (fail-closed) - {}", err_msg);
        } else {
            let g_docs = guards_cfg["read_only_docs"]
                .as_array()
                .map(|a| a.len())
                .unwrap_or(0);
            let g_pids = guards_cfg["read_only_pids"]
                .as_array()
                .map(|a| a.len())
                .unwrap_or(0);
            let g_vers = guards_cfg["read_only_versions"]
                .as_array()
                .map(|a| a.len())
                .unwrap_or(0);
            println!(
                "  Guards (R/O) : docs={} pids={} versions={}",
                g_docs, g_pids, g_vers
            );
        }
        update::print_skills_human(&skills);
        update::print_binaries_human(&bin_report);
        if update_status.update_available {
            if let Some(ref latest) = update_status.latest_version {
                println!("  Update       : v{} available -> run 'bimmux update'", latest);
            }
        } else if let Some(ref latest) = update_status.latest_version {
            println!("  Update       : up to date (v{})", latest);
        }
        if !pending_years.is_empty() {
            println!(
                "  Staged DLLs  : pending Revit {} update -> run 'bimmux update --apply-pending'",
                pending_years.join(", ")
            );
        }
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

pub(crate) fn decode_shared_params_bytes(bytes: &[u8]) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        if !rest.len().is_multiple_of(2) {
            return None;
        }
        let (chunks, _) = rest.as_chunks::<2>();
        let units: Vec<u16> = chunks
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16(&units).ok();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        if !rest.len().is_multiple_of(2) {
            return None;
        }
        let (chunks, _) = rest.as_chunks::<2>();
        let units: Vec<u16> = chunks
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return String::from_utf16(&units).ok();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(rest).ok().map(String::from);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        if !s.contains('\0') {
            return Some(s.to_string());
        }
    }
    // Fallback for BOM-less UTF-16 LE
    if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
        let odd_nulls = bytes.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
        if odd_nulls > bytes.len() / 6 {
            let (chunks, _) = bytes.as_chunks::<2>();
            let units: Vec<u16> = chunks
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            return String::from_utf16(&units).ok();
        }
    }
    None
}

pub(crate) fn is_valid_shared_params_text(text: &str) -> bool {
    let mut has_meta = false;
    let mut has_param = false;
    for raw_line in text.lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let first = cols.next().unwrap_or("").trim();
        if first.eq_ignore_ascii_case("*META") {
            has_meta = true;
        } else if first.eq_ignore_ascii_case("*PARAM") {
            let rest: Vec<&str> = cols.map(str::trim).collect();
            let has_guid = rest.iter().any(|c| c.eq_ignore_ascii_case("GUID"));
            let has_name = rest.iter().any(|c| c.eq_ignore_ascii_case("NAME"));
            let has_type = rest.iter().any(|c| c.eq_ignore_ascii_case("DATATYPE"));
            if has_guid && has_name && has_type {
                has_param = true;
            }
        }
        if has_meta && has_param {
            return true;
        }
    }
    false
}

pub(crate) fn validate_shared_params_file(path: &Path) -> Result<String, CliError> {
    let abs_path = fs::canonicalize(path)
        .map(|p| paths::clean_windows_path(&p))
        .unwrap_or_else(|_| paths::clean_windows_path(Path::new(&paths::abs_path_string(path))));
    let abs_str = abs_path.to_string_lossy().to_string();

    if !abs_path.is_file() {
        return Err(CliError::validation(
            "SHARED_PARAMS_NOT_FOUND",
            format!("Shared parameter file not found: '{}'.", abs_str),
            "Pass an existing Revit shared parameter .txt file to --shared-params or fix shared_params in .bimmux/project.yaml.",
            Some(json!({ "path": abs_str })),
        ));
    }

    let bytes = fs::read(&abs_path).map_err(|e| {
        CliError::validation(
            "SHARED_PARAMS_READ_ERROR",
            format!("Failed reading shared parameter file '{}': {}", abs_str, e),
            "Check file read permissions for the --shared-params path.",
            Some(json!({ "path": abs_str })),
        )
    })?;

    let text = decode_shared_params_bytes(&bytes).ok_or_else(|| {
        CliError::validation(
            "INVALID_SHARED_PARAMS_FILE",
            format!("'{}' is not a readable UTF-16 or UTF-8 Revit shared parameter file.", abs_str),
            "Save the shared parameter file from Revit as UTF-16 LE (with BOM) or UTF-8 text.",
            Some(json!({ "path": abs_str })),
        )
    })?;

    if !is_valid_shared_params_text(&text) {
        return Err(CliError::validation(
            "INVALID_SHARED_PARAMS_FILE",
            format!("'{}' is not a Revit shared parameter file (missing *META / *PARAM headers).", abs_str),
            "Pass a tab-separated Revit shared parameter .txt file containing *META, *GROUP, and *PARAM sections.",
            Some(json!({ "path": abs_str })),
        ));
    }

    Ok(abs_str)
}

pub(crate) fn resolve_and_validate_shared_params(
    cli_override: Option<&Path>,
    hint_dir: Option<&Path>,
) -> Result<Option<String>, CliError> {
    if let Some(p) = cli_override {
        return validate_shared_params_file(p).map(Some);
    }

    let start = hint_dir
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok());
    if let Some(start_path) = start {
        if let Some(ws) = bimmux_workspace::config::discover_workspace(&start_path)? {
            if let Some(raw) = ws
                .project
                .shared_params
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let cand = Path::new(raw);
                let resolved = if cand.is_absolute() {
                    cand.to_path_buf()
                } else {
                    ws.root.join(cand)
                };
                return validate_shared_params_file(&resolved).map(Some);
            }
        }
    }

    Ok(None)
}

/// Refuse to write to Revit when the `.bimmux/project.yaml` around the input or around the
/// current directory does not say `target.mode: writable`.
pub(crate) fn enforce_project_write_mode(
    input_dir: Option<&Path>,
    operation: &str,
) -> Result<(), CliError> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let starts: Vec<&Path> = input_dir.into_iter().chain([cwd.as_path()]).collect();
    let Some(block) = bimmux_workspace::config::find_target_write_block(&starts)? else {
        return Ok(());
    };
    let path = block.project_path.to_string_lossy().to_string();
    Err(CliError::new(
        EXIT_REVIT_API,
        "READ_ONLY_GUARD",
        format!(
            "'{}' is blocked: '{}' sets target.mode: {}.",
            operation, path, block.mode
        ),
    )
    .with_hint(format!(
        "If the project owner allows writing to Revit, set 'mode: writable' under 'target:' in '{}'. \
         'plan', 'pull', 'verify' and 'export' work without it.",
        path
    ))
    .with_context(json!({ "project_path": path, "target_mode": block.mode })))
}

fn read_only_guard_err(
    guards_path: &Path,
    operation: &str,
    pid: Option<u32>,
    revit_version: Option<&str>,
    document: Option<&str>,
) -> CliError {
    let mut ctx = Map::new();
    ctx.insert(
        "guards_path".into(),
        Value::String(guards_path.to_string_lossy().to_string()),
    );
    if let Some(p) = pid {
        ctx.insert("pid".into(), json!(p));
    }
    if let Some(v) = revit_version {
        ctx.insert("revit_version".into(), Value::String(v.to_string()));
    }
    if let Some(d) = document {
        ctx.insert("document".into(), Value::String(d.to_string()));
    }
    let subject = match (document, pid, revit_version) {
        (Some(d), _, _) => format!("document '{}'", d),
        (None, Some(p), _) => format!("Revit PID {}", p),
        (None, None, Some(v)) => format!("Revit {}", v),
        (None, None, None) => "target".to_string(),
    };
    CliError::new(
        EXIT_REVIT_API,
        "READ_ONLY_GUARD",
        format!(
            "'{}' is blocked: {} is locked read-only by '{}'.",
            operation,
            subject,
            guards_path.display()
        ),
    )
    .with_hint(
        "Run 'bimmux guard status' to inspect active rules or 'bimmux guard unlock' to allow writes. Read-only commands (info, pull, plan, export, capture --view active) remain allowed.",
    )
    .with_context(Value::Object(ctx))
}

/// Strictly validate `guards.json` (fail-closed) before a mutating CLI operation, and block
/// early if `expected_doc` already matches an active `read_only_docs` rule.
pub(crate) fn enforce_guards_preflight(
    expected_doc: Option<&str>,
    operation: &str,
) -> Result<(), CliError> {
    enforce_guards_preflight_at(&guards_file_path(), expected_doc, operation)
}

pub(crate) fn enforce_guards_preflight_at(
    guards_path: &Path,
    expected_doc: Option<&str>,
    operation: &str,
) -> Result<(), CliError> {
    let cfg = load_guards_from(guards_path)?;
    if let Some(doc) = expected_doc.map(str::trim).filter(|s| !s.is_empty()) {
        let docs_only = json!({
            "read_only_docs": cfg["read_only_docs"],
            "read_only_pids": [],
            "read_only_versions": []
        });
        if is_doc_guarded(&docs_only, 0, None, Some(doc)) {
            return Err(read_only_guard_err(
                guards_path,
                operation,
                None,
                None,
                Some(doc),
            ));
        }
    }
    Ok(())
}

/// Strictly validate `guards.json` (fail-closed) against a resolved live Revit target and
/// refuse mutating RPCs if the target's PID, Revit version, active document, or `--doc` is locked.
pub(crate) fn enforce_guards_for_target(
    target: &pipe::LiveTarget,
    expected_doc: Option<&str>,
    operation: &str,
) -> Result<(), CliError> {
    enforce_guards_for_target_at(&guards_file_path(), target, expected_doc, operation)
}

pub(crate) fn enforce_guards_for_target_at(
    guards_path: &Path,
    target: &pipe::LiveTarget,
    expected_doc: Option<&str>,
    operation: &str,
) -> Result<(), CliError> {
    let pid = target.meta.pid;
    let ver = target.meta.revit_version.as_deref();
    let active_doc = target
        .live_active_document
        .as_deref()
        .or(target.meta.active_document.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if check_document_guard_at(guards_path, pid, ver, active_doc)? {
        return Err(read_only_guard_err(
            guards_path,
            operation,
            Some(pid),
            ver,
            active_doc,
        ));
    }
    if let Some(doc) = expected_doc.map(str::trim).filter(|s| !s.is_empty()) {
        if active_doc != Some(doc) && check_document_guard_at(guards_path, pid, ver, Some(doc))? {
            return Err(read_only_guard_err(
                guards_path,
                operation,
                Some(pid),
                ver,
                Some(doc),
            ));
        }
    }
    Ok(())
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

    if failed > 0 || drawings_failed > 0 || (strict && fallback_used) {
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

pub(crate) fn format_plan_lossy_line(res: &Value) -> Option<String> {
    res.get("lossy_summary")
        .and_then(bimmux_ir::format_lossy_summary_line)
}

pub(crate) fn format_plan_family_actions_lines(res: &Value) -> Vec<String> {
    let Some(arr) = res.get("family_actions").and_then(Value::as_array) else {
        return Vec::new();
    };
    if arr.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(arr.len() + 2);
    lines.push(format!("  Families ({}):", arr.len()));
    lines.push(format!(
        "    {:<30} {:<15} {:>9}  {}",
        "family", "action", "instances", "bbox_diff_mm"
    ));
    for item in arr {
        let family = item
            .get("family")
            .and_then(Value::as_str)
            .unwrap_or("?");
        let action = item
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("?");
        let count = item
            .get("instance_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let diff_str = match item.get("bbox_diff_mm") {
            Some(Value::Object(d)) => {
                let dx = d.get("dx_mm").and_then(Value::as_f64).unwrap_or(0.0);
                let dy = d.get("dy_mm").and_then(Value::as_f64).unwrap_or(0.0);
                let dz = d.get("dz_mm").and_then(Value::as_f64).unwrap_or(0.0);
                let orig = d
                    .get("origin_delta_mm")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let swapped = if d.get("orientation_swapped").and_then(Value::as_bool) == Some(true)
                {
                    " [rotated]"
                } else {
                    ""
                };
                format!(
                    "dx={:.1}, dy={:.1}, dz={:.1}, origin={:.1}{}",
                    dx, dy, dz, orig, swapped
                )
            }
            Some(Value::Number(n)) => n
                .as_f64()
                .map(|v| format!("{:.1}", v))
                .unwrap_or_else(|| "-".to_string()),
            _ => "-".to_string(),
        };
        lines.push(format!(
            "    {:<30} {:<15} {:>9}  {}",
            family, action, count, diff_str
        ));
    }
    lines
}

pub(crate) fn format_baseline_diff_lines(res: &Value) -> Vec<String> {
    let Some(bd) = res.get("baseline_diff").and_then(Value::as_object) else {
        return Vec::new();
    };
    let summary = bd.get("summary").and_then(Value::as_object);
    let unchanged = summary
        .and_then(|s| s.get("unchanged"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let changed = summary
        .and_then(|s| s.get("changed"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let added = summary
        .and_then(|s| s.get("added"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let removed = summary
        .and_then(|s| s.get("removed"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let explicit_deletes = summary
        .and_then(|s| s.get("explicit_deletes"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let mut lines = Vec::new();
    lines.push(format!(
        "  Baseline diff: ={} unchanged (skipped), ~{} changed, +{} added, -{} removed ({} explicit delete(s))",
        unchanged, changed, added, removed, explicit_deletes
    ));
    if let Some(changed_arr) = bd.get("changed").and_then(Value::as_array) {
        for item in changed_arr.iter().take(15) {
            let sk = item
                .get("sync_key")
                .and_then(Value::as_str)
                .unwrap_or("?");
            let fields: Vec<&str> = item
                .get("changed_fields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let prot: Vec<&str> = item
                .get("protected_fields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let prot_note = if prot.is_empty() {
                String::new()
            } else {
                format!(" [protected: {}]", prot.join(", "))
            };
            lines.push(format!(
                "    ~ {} changed: {}{}",
                sk,
                fields.join(", "),
                prot_note
            ));
        }
    }
    lines
}

pub(crate) fn format_kept_levels_lines(res: &Value) -> Vec<String> {
    let Some(kl) = res.get("kept_levels").and_then(Value::as_object) else {
        return Vec::new();
    };
    let deltas = kl
        .get("level_deltas")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let comp_count = kl
        .get("compensated_elements")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if deltas.is_empty() {
        return vec!["  Kept existing levels (--keep-existing-levels): 0 level elevation delta(s)".to_string()];
    }
    let mut lines = Vec::with_capacity(deltas.len() + 1);
    lines.push(format!(
        "  Kept existing levels (--keep-existing-levels): {} level delta(s), {} element(s) compensated",
        deltas.len(),
        comp_count
    ));
    for d in deltas {
        let name = d
            .get("level_name")
            .and_then(Value::as_str)
            .unwrap_or("?");
        let ir_z = d
            .get("ir_elevation_mm")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let rvt_z = d
            .get("revit_elevation_mm")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let dz = d.get("delta_z_mm").and_then(Value::as_f64).unwrap_or(0.0);
        let elem_cnt = d
            .get("compensated_elements")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mon_tag = if d.get("is_monitored").and_then(Value::as_bool) == Some(true) {
            " [monitored]"
        } else {
            ""
        };
        lines.push(format!(
            "    - {}: IR {:.1} mm vs Revit {:.1} mm (delta {:+.1} mm, {} element(s) compensated){}",
            name, ir_z, rvt_z, dz, elem_cnt, mon_tag
        ));
    }
    lines
}

pub(crate) fn print_plan_human(res: &Value, latency_ms: f64) {
    let s = &res["summary"];
    println!(
        "Plan on '{}' ({:.1} ms): +{} create, ~{} update, @{} adopt, -{} delete, ={} noop (total {})",
        res["document"].as_str().unwrap_or("?"),
        latency_ms,
        s["create"].as_u64().unwrap_or(0),
        s["update"].as_u64().unwrap_or(0),
        s["adopt"].as_u64().unwrap_or(0),
        s["delete"].as_u64().unwrap_or(0),
        s["noop"].as_u64().unwrap_or(0),
        s["total"].as_u64().unwrap_or(0),
    );
    for line in format_baseline_diff_lines(res) {
        println!("{}", line);
    }
    for line in format_kept_levels_lines(res) {
        println!("{}", line);
    }
    if let Some(lossy_line) = format_plan_lossy_line(res) {
        println!("  {}", lossy_line);
    }
    for line in format_plan_family_actions_lines(res) {
        println!("{}", line);
    }
    if let Some(changes) = res["changes"].as_array() {
        for c in changes {
            let act = c["action"].as_str().unwrap_or("");
            if act == "noop" {
                continue;
            }
            let sym = match act {
                "create" => "+",
                "update" | "update_params" => "~",
                "adopt" => "@",
                "conflict" => "!",
                "delete" => "-",
                _ => "?",
            };
            println!(
                "  {} {:<14} {}{}",
                sym,
                c["kind"].as_str().unwrap_or(""),
                c["sync_key"].as_str().unwrap_or(""),
                c["move_mm"]
                    .as_f64()
                    .map(|m| format!(" (existing level moves {:+.1} mm)", m))
                    .unwrap_or_default()
            );
        }
    }
    for c in res["conflicts"].as_array().into_iter().flatten() {
        println!("  ! {}", c["message"].as_str().unwrap_or(""));
        if let Some(hint) = c["hint"].as_str() {
            println!("      hint: {}", hint);
        }
    }
    for line in format_plan_warnings_lines(&res["warnings"]) {
        println!("{}", line);
    }
    if let Some(sp) = res["shared_params_to_create"].as_array() {
        if !sp.is_empty() {
            println!("  Shared parameters to bind ({}):", sp.len());
            for item in sp {
                let name = item["name"].as_str().unwrap_or("");
                let binding = item["binding"].as_str().unwrap_or("instance");
                let act = item["action"].as_str().unwrap_or("create");
                let cats: Vec<&str> = item["categories"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let sym = if act == "add_categories" { "~" } else { "+" };
                println!("    {} {} ({}): {}", sym, name, binding, cats.join(", "));
            }
        }
    }
    if let Some(pi) = res.get("project_info") {
        if pi["action"].as_str() == Some("update") {
            let changed: Vec<&str> = pi["changed_parameters"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            println!(
                "  ~ project_info ({} parameter(s): {})",
                changed.len(),
                changed.join(", ")
            );
        }
    }
    if let Some(ml) = res["missing_levels"].as_array() {
        if !ml.is_empty() {
            println!("  ! Missing levels: {:?}", ml);
        }
    }
    if let Some(drw) = res.get("drawings").and_then(Value::as_object) {
        let ds = drw.get("summary").unwrap_or(&res["drawings"]);
        println!(
            "  Drawings: +{} create, ~{} update, @{} adopt, -{} delete, ={} noop (views {}, items {})",
            ds["create"].as_u64().unwrap_or(0),
            ds["update"].as_u64().unwrap_or(0),
            ds["adopt"].as_u64().unwrap_or(0),
            ds["delete"].as_u64().unwrap_or(0),
            ds["noop"].as_u64().unwrap_or(0),
            drw.get("views").and_then(Value::as_u64).unwrap_or(0),
            drw.get("items").and_then(Value::as_u64).unwrap_or(0),
        );
    }
    if let Some(only_f) = res.get("only_filter") {
        let matched = only_f["matched_elements"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        let matched_dv = only_f["matched_drawing_views"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        let matched_di = only_f["matched_drawing_items"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        let dep_elems = only_f["added_dependencies"]["elements"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let dep_views = only_f["added_dependencies"]["drawing_views"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if matched_dv > 0 || matched_di > 0 || !dep_views.is_empty() {
            println!(
                "  Filter (--only): {} matched element(s), {} view(s), {} item(s); {} added element(s), {} added view(s)",
                matched,
                matched_dv,
                matched_di,
                dep_elems.len(),
                dep_views.len()
            );
        } else {
            println!(
                "  Filter (--only): {} matched element(s), {} added dependency element(s)",
                matched,
                dep_elems.len()
            );
        }
        if !dep_elems.is_empty() || !dep_views.is_empty() {
            println!("  Added dependencies:");
            for d in dep_elems {
                println!(
                    "    - {} ({}, {})",
                    d["sync_key"].as_str().unwrap_or(""),
                    d["kind"].as_str().unwrap_or(""),
                    d["reason"].as_str().unwrap_or("dependency")
                );
            }
            for d in dep_views {
                println!(
                    "    - {} ({}, {})",
                    d["sync_key"].as_str().unwrap_or(""),
                    d["kind"].as_str().unwrap_or(""),
                    d["reason"].as_str().unwrap_or("view")
                );
            }
        }
        for (label, key) in [
            ("types", "system_types"),
            ("families", "family_definitions"),
            ("materials", "materials"),
            ("annotation_types", "annotation_types"),
        ] {
            if let Some(arr) = only_f["added_dependencies"][key].as_array() {
                if !arr.is_empty() {
                    let names: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                    println!("    - {}: {}", label, names.join(", "));
                }
            }
        }
    }
    if let Some(mt) = res["missing_types"].as_array() {
        if !mt.is_empty() {
            println!(
                "  ! Missing types ({}) — pass --fallback-types or update mapping.yaml:",
                mt.len()
            );
            for item in mt.iter().take(10) {
                println!(
                    "    - {} ({}: {})",
                    item["sync_key"].as_str().unwrap_or(""),
                    item["kind"].as_str().unwrap_or(""),
                    item["requested"].as_str().unwrap_or("")
                );
            }
        }
    }
}

pub(crate) fn print_apply_human(res: &Value, warnings: &Value, latency_ms: f64) {
    let s = &res["summary"];
    println!(
        "Apply on '{}' ({:.1} ms): +{} created, ~{} updated, @{} adopted, ↻{} recreated, -{} deleted, ={} skipped, !{} failed",
        res["document"].as_str().unwrap_or("?"),
        latency_ms,
        s["created"].as_u64().unwrap_or(0),
        s["updated"].as_u64().unwrap_or(0),
        s["adopted"].as_u64().unwrap_or(0),
        s["recreated"].as_u64().unwrap_or(0),
        s["deleted"].as_u64().unwrap_or(0),
        s["skipped"].as_u64().unwrap_or(0),
        s["failed"].as_u64().unwrap_or(0),
    );
    for line in format_baseline_diff_lines(res) {
        println!("{}", line);
    }
    for line in format_kept_levels_lines(res) {
        println!("{}", line);
    }
    if let Some(sp) = res["shared_params_created"].as_array() {
        if !sp.is_empty() {
            let names: Vec<&str> = sp
                .iter()
                .filter_map(|item| item["name"].as_str())
                .take(5)
                .collect();
            let suffix = if sp.len() > 5 { ", ..." } else { "" };
            println!(
                "  Shared params: bound {} parameter(s) ({}{})",
                sp.len(),
                names.join(", "),
                suffix
            );
        }
    }
    if let Some(pi) = res.get("project_info") {
        let upd = pi["updated"].as_u64().unwrap_or(0);
        if upd > 0 {
            println!("  Project info: updated {} parameter(s)", upd);
        }
    }
    if let Some(drw) = res.get("drawings").and_then(Value::as_object) {
        let ds = drw.get("summary").unwrap_or(&res["drawings"]);
        println!(
            "  Drawings: +{} created, ~{} updated, @{} adopted, -{} deleted, ={} skipped, !{} failed",
            ds["created"].as_u64().unwrap_or(0),
            ds["updated"].as_u64().unwrap_or(0),
            ds["adopted"].as_u64().unwrap_or(0),
            ds["deleted"].as_u64().unwrap_or(0),
            ds["skipped"].as_u64().unwrap_or(0),
            ds["failed"].as_u64().unwrap_or(0),
        );
    }
    if let Some(arr) = warnings.as_array() {
        if !arr.is_empty() {
            println!("  Warnings ({}):", arr.len());
            for w in arr.iter().take(15) {
                let code = w["code"].as_str().unwrap_or("");
                let code_part = if code.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", code)
                };
                println!(
                    "    [{}]{} {} {}",
                    w["severity"].as_str().unwrap_or("warn"),
                    code_part,
                    w["sync_key"].as_str().unwrap_or(""),
                    w["message"].as_str().unwrap_or("")
                );
                if let Some(hint) = w["hint"].as_str() {
                    if !hint.is_empty() {
                        println!("      hint: {}", hint);
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------------
// ARC-146: Project Base Point formatting helpers for `doctor` and `plan`
// ------------------------------------------------------------------

pub(crate) fn extract_doctor_base_point(info_resp: &Value, pid: u32) -> Option<Value> {
    if info_resp.get("ok").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let active = info_resp.get("result")?.get("active_document_info")?;
    if active.is_null() {
        return None;
    }
    let bp = active.get("project_base_point")?;
    if bp.is_null() {
        return None;
    }
    let title = active.get("title").and_then(Value::as_str).unwrap_or("");
    let x_mm = bp.get("x_mm").and_then(Value::as_f64).unwrap_or(0.0);
    let y_mm = bp.get("y_mm").and_then(Value::as_f64).unwrap_or(0.0);
    let z_mm = bp.get("z_mm").and_then(Value::as_f64).unwrap_or(0.0);
    let angle_deg = bp.get("angle_deg").and_then(Value::as_f64).unwrap_or(0.0);
    let shifted = x_mm.abs() > 0.5 || y_mm.abs() > 0.5 || z_mm.abs() > 0.5 || angle_deg.abs() > 0.01;
    Some(json!({
        "pid": pid,
        "document": title,
        "x_mm": x_mm,
        "y_mm": y_mm,
        "z_mm": z_mm,
        "angle_deg": angle_deg,
        "shifted": shifted
    }))
}

pub(crate) fn format_doctor_base_point_line(bp: &Value) -> Option<String> {
    let doc = bp.get("document").and_then(Value::as_str)?;
    let x = bp.get("x_mm").and_then(Value::as_f64).unwrap_or(0.0);
    let y = bp.get("y_mm").and_then(Value::as_f64).unwrap_or(0.0);
    let z = bp.get("z_mm").and_then(Value::as_f64).unwrap_or(0.0);
    let rot = bp.get("angle_deg").and_then(Value::as_f64).unwrap_or(0.0);
    let shifted = bp.get("shifted").and_then(Value::as_bool).unwrap_or(false);
    let tag = if shifted { " [shifted]" } else { "" };
    Some(format!(
        "Base point   : '{}' X={:.1} mm, Y={:.1} mm, Z={:.1} mm, rotation={:.2} deg{}",
        doc, x, y, z, rot, tag
    ))
}

pub(crate) fn format_plan_warnings_lines(warnings: &Value) -> Vec<String> {
    let Some(arr) = warnings.as_array() else {
        return Vec::new();
    };
    if arr.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    lines.push(format!("  Warnings ({}):", arr.len()));
    for w in arr.iter().take(15) {
        let code = w["code"].as_str().unwrap_or("");
        let code_part = if code.is_empty() {
            String::new()
        } else {
            format!(" ({})", code)
        };
        let sk = w["sync_key"].as_str().unwrap_or("");
        let sk_part = if sk.is_empty() {
            String::new()
        } else {
            format!("{} ", sk)
        };
        lines.push(format!(
            "    [{}]{} {}{}",
            w["severity"].as_str().unwrap_or("warn"),
            code_part,
            sk_part,
            w["message"].as_str().unwrap_or("")
        ));
        if let Some(hint) = w["hint"].as_str() {
            if !hint.is_empty() {
                lines.push(format!("      hint: {}", hint));
            }
        }
    }
    lines
}

// ------------------------------------------------------------------
// ARC-143: `--only <sync_key glob>` partial IR filter with dependency closure
// ------------------------------------------------------------------

pub(crate) struct OnlyFilterOutcome {
    pub patterns: Vec<String>,
    pub unmatched_patterns: Vec<String>,
    pub filtered_ir: Value,
    pub summary_json: Value,
}

/// Case-insensitive glob matching (`*` matches any sequence including `/`, `?` matches one char).
pub(crate) fn sync_key_glob_matches(value: &str, pattern: &str) -> bool {
    let p_trimmed = pattern.trim();
    if p_trimmed.is_empty() {
        return false;
    }
    let v: Vec<char> = value.to_lowercase().chars().collect();
    let p: Vec<char> = p_trimmed.to_lowercase().chars().collect();
    let (mut vi, mut pi) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None::<usize>, 0usize);
    while vi < v.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == v[vi]) {
            vi += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = vi;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            vi = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub(crate) fn filter_ir_by_only(
    ir_doc: &Value,
    raw_patterns: &[String],
    allow_empty_for_prune: bool,
) -> Result<OnlyFilterOutcome, CliError> {
    let mut patterns: Vec<String> = Vec::new();
    for raw in raw_patterns {
        let p = raw.trim();
        if p.is_empty() {
            return Err(CliError::validation(
                "INVALID_ONLY_PATTERN",
                "--only pattern must not be empty.",
                "Pass a sync_key or wildcard mask, e.g. --only \"wall/*\".",
                None,
            ));
        }
        patterns.push(p.to_string());
    }

    let elements = ir_doc
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let has_drawings = ir_doc.get("drawings").is_some();
    let has_annotation_types = ir_doc.get("annotation_types").is_some();
    let drawing_views = ir_doc
        .get("drawings")
        .and_then(|d| d.get("views"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let drawing_items = ir_doc
        .get("drawings")
        .and_then(|d| d.get("items"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Build lookup indices over all IR elements and drawing views
    let mut idx_by_sync_key: HashMap<String, usize> = HashMap::new();
    let mut level_idx_by_name: HashMap<String, usize> = HashMap::new();
    let mut inserts_by_host: HashMap<String, Vec<usize>> = HashMap::new();

    for (i, el) in elements.iter().enumerate() {
        if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
            idx_by_sync_key.insert(sk.trim().to_lowercase(), i);
        }
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if kind == "level" {
            if let Some(name) = el.get("name").and_then(Value::as_str) {
                level_idx_by_name
                    .entry(name.trim().to_lowercase())
                    .or_insert(i);
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                level_idx_by_name
                    .entry(sk.trim().to_lowercase())
                    .or_insert(i);
            }
        }
        if let Some(host_sk) = el
            .get("host_sync_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            inserts_by_host
                .entry(host_sk.to_lowercase())
                .or_default()
                .push(i);
        }
    }

    let mut view_idx_by_key: HashMap<String, usize> = HashMap::new();
    for (i, view) in drawing_views.iter().enumerate() {
        if let Some(sk) = view.get("sync_key").and_then(Value::as_str) {
            view_idx_by_key.insert(sk.trim().to_lowercase(), i);
        }
    }

    // 1. Direct pattern matches across elements[], drawings.views[], and drawings.items[]
    let mut direct_indices: HashSet<usize> = HashSet::new();
    let mut direct_view_indices: HashSet<usize> = HashSet::new();
    let mut direct_item_indices: HashSet<usize> = HashSet::new();
    let mut pattern_hit_counts: Vec<usize> = vec![0; patterns.len()];
    for (i, el) in elements.iter().enumerate() {
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        for (pi, pat) in patterns.iter().enumerate() {
            if sync_key_glob_matches(sk, pat) {
                direct_indices.insert(i);
                pattern_hit_counts[pi] += 1;
            }
        }
    }
    for (i, view) in drawing_views.iter().enumerate() {
        let sk = view.get("sync_key").and_then(Value::as_str).unwrap_or("");
        for (pi, pat) in patterns.iter().enumerate() {
            if sync_key_glob_matches(sk, pat) {
                direct_view_indices.insert(i);
                pattern_hit_counts[pi] += 1;
            }
        }
    }
    for (i, item) in drawing_items.iter().enumerate() {
        let sk = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
        for (pi, pat) in patterns.iter().enumerate() {
            if sync_key_glob_matches(sk, pat) {
                direct_item_indices.insert(i);
                pattern_hit_counts[pi] += 1;
            }
        }
    }

    let unmatched_patterns: Vec<String> = patterns
        .iter()
        .enumerate()
        .filter(|(pi, _)| pattern_hit_counts[*pi] == 0)
        .map(|(_, p)| p.clone())
        .collect();

    if !allow_empty_for_prune && !unmatched_patterns.is_empty() {
        return Err(CliError::validation(
            "ONLY_NO_MATCHES",
            format!(
                "--only pattern(s) matched no elements or drawing objects in the IR: {}.",
                unmatched_patterns.join(", ")
            ),
            "Check sync_key spelling or wildcard mask (e.g. --only \"wall/*\").",
            Some(json!({ "unmatched_patterns": unmatched_patterns })),
        ));
    }

    // 2. Transitive element & drawing dependency closure
    let mut included: HashSet<usize> = direct_indices.clone();
    let mut dep_reasons: HashMap<usize, &'static str> = HashMap::new();
    let mut queue: VecDeque<usize> = direct_indices.iter().copied().collect();

    let mut included_views: HashSet<usize> = direct_view_indices.clone();
    let mut view_dep_reasons: HashMap<usize, &'static str> = HashMap::new();
    let mut view_queue: VecDeque<usize> = direct_view_indices.iter().copied().collect();

    // Drawing items pull their owning view, sheet, and referenced target elements
    for &item_idx in &direct_item_indices {
        let item = &drawing_items[item_idx];
        if let Some(vk) = item
            .get("view_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(&vi) = view_idx_by_key.get(&vk.to_lowercase()) {
                if included_views.insert(vi) {
                    view_dep_reasons.insert(vi, "view");
                    view_queue.push_back(vi);
                }
            }
        }
        if let Some(sk) = item
            .get("sheet_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(&si) = view_idx_by_key.get(&sk.to_lowercase()) {
                if included_views.insert(si) {
                    view_dep_reasons.insert(si, "sheet");
                    view_queue.push_back(si);
                }
            }
        }
        if let Some(tk) = item
            .get("target_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(&ei) = idx_by_sync_key.get(&tk.to_lowercase()) {
                if included.insert(ei) {
                    dep_reasons.insert(ei, "target");
                    queue.push_back(ei);
                }
            }
        }
        if let Some(refs) = item.get("refs").and_then(Value::as_array) {
            for r in refs {
                if let Some(tk) = r
                    .get("target_key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(&ei) = idx_by_sync_key.get(&tk.to_lowercase()) {
                        if included.insert(ei) {
                            dep_reasons.insert(ei, "target");
                            queue.push_back(ei);
                        }
                    }
                }
            }
        }
    }

    // Transitive view dependencies: parent_view_key, host_view_key, and plan level
    while let Some(vi) = view_queue.pop_front() {
        let view = &drawing_views[vi];
        for (field, reason) in [
            ("parent_view_key", "parent_view"),
            ("host_view_key", "host_view"),
        ] {
            if let Some(pk) = view
                .get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(&pi) = view_idx_by_key.get(&pk.to_lowercase()) {
                    if included_views.insert(pi) {
                        view_dep_reasons.insert(pi, reason);
                        view_queue.push_back(pi);
                    }
                }
            }
        }
        if let Some(lvl_name) = view
            .get("level")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(&lvl_idx) = level_idx_by_name.get(&lvl_name.to_lowercase()) {
                if included.insert(lvl_idx) {
                    dep_reasons.insert(lvl_idx, "level");
                    queue.push_back(lvl_idx);
                }
            }
        }
    }

    let mut kept_view_indices: Vec<usize> = included_views.iter().copied().collect();
    kept_view_indices.sort_unstable();
    let kept_views: Vec<Value> = kept_view_indices
        .iter()
        .map(|&i| drawing_views[i].clone())
        .collect();

    let mut kept_item_indices: Vec<usize> = direct_item_indices.iter().copied().collect();
    kept_item_indices.sort_unstable();
    let kept_items: Vec<Value> = kept_item_indices
        .iter()
        .map(|&i| drawing_items[i].clone())
        .collect();

    // Inserts of directly chosen walls/hosts are pulled in immediately
    for &idx in &direct_indices {
        if let Some(sk) = elements[idx].get("sync_key").and_then(Value::as_str) {
            if let Some(children) = inserts_by_host.get(&sk.trim().to_lowercase()) {
                for &ch_idx in children {
                    if included.insert(ch_idx) {
                        dep_reasons.insert(ch_idx, "insert");
                        queue.push_back(ch_idx);
                    }
                }
            }
        }
    }

    // Fixed-point expansion: host_sync_key, parent_sync_key, depends_on, level, top_level, base_level
    while let Some(idx) = queue.pop_front() {
        let el = &elements[idx];

        for (field, reason) in [
            ("host_sync_key", "host"),
            ("parent_sync_key", "host"),
        ] {
            if let Some(target_sk) = el
                .get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(&dep_idx) = idx_by_sync_key.get(&target_sk.to_lowercase()) {
                    if included.insert(dep_idx) {
                        dep_reasons.insert(dep_idx, reason);
                        queue.push_back(dep_idx);
                    }
                }
            }
        }

        if let Some(deps) = el.get("depends_on").and_then(Value::as_array) {
            for dep in deps {
                if let Some(dep_sk) = dep
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(&dep_idx) = idx_by_sync_key.get(&dep_sk.to_lowercase()) {
                        if included.insert(dep_idx) {
                            dep_reasons.insert(dep_idx, "dependency");
                            queue.push_back(dep_idx);
                        }
                    }
                }
            }
        }

        for lvl_field in ["level", "top_level", "base_level"] {
            if let Some(lvl_name) = el
                .get(lvl_field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(&lvl_idx) = level_idx_by_name.get(&lvl_name.to_lowercase()) {
                    if included.insert(lvl_idx) {
                        dep_reasons.insert(lvl_idx, "level");
                        queue.push_back(lvl_idx);
                    }
                }
            }
        }
    }

    // Preserve original element order
    let mut kept_indices: Vec<usize> = included.iter().copied().collect();
    kept_indices.sort_unstable();

    let kept_elements: Vec<Value> = kept_indices
        .iter()
        .map(|&i| elements[i].clone())
        .collect();

    // 3. Filter system_types[] (including curtain wall mullions & panels)
    let mut needed_system_types: HashSet<(String, String)> = HashSet::new();
    let mut needed_curtain_panels: HashSet<String> = HashSet::new();
    let mut needed_mullions: HashSet<String> = HashSet::new();
    let mut needed_family_refs: HashSet<String> = HashSet::new();
    let mut needed_family_names: HashSet<String> = HashSet::new();
    let mut needed_materials: HashSet<String> = HashSet::new();

    for el in &kept_elements {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if let Some(tn) = el
            .get("type_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_system_types.insert((kind.clone(), tn.to_lowercase()));
        }
        if let Some(curt) = el.get("curtain").and_then(Value::as_object) {
            if let Some(panels) = curt.get("panels").and_then(Value::as_array) {
                for p in panels {
                    if let Some(pt) = p
                        .get("type")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        needed_curtain_panels.insert(pt.to_lowercase());
                    }
                }
            }
        }
        if let Some(fref) = el
            .get("family_ref")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_family_refs.insert(fref.to_lowercase());
        }
        if let Some(fname) = el
            .get("family_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_family_names.insert(fname.to_lowercase());
        }
        if let Some(mat) = el
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_materials.insert(mat.to_lowercase());
        }
        if let Some(params) = el.get("parameters").and_then(Value::as_object) {
            for v in params.values() {
                if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    needed_materials.insert(s.to_lowercase());
                }
            }
        }
    }

    // Collect family names and annotation_types referenced by kept drawing views & items
    let mut needed_ann_types: HashSet<(String, String)> = HashSet::new();
    for v in &kept_views {
        if let Some(fname) = v
            .get("titleblock")
            .and_then(|tb| tb.get("family_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_family_names.insert(fname.to_lowercase());
        }
    }
    for item in &kept_items {
        let ikind = item
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        match ikind.as_str() {
            "text_note" => {
                if let Some(tn) = item
                    .get("type_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_ann_types.insert(("text".to_string(), tn.to_lowercase()));
                }
            }
            "detail_line" | "revision_cloud" => {
                if let Some(st) = item
                    .get("style")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_ann_types.insert(("line_style".to_string(), st.to_lowercase()));
                }
            }
            "filled_region" => {
                if let Some(tn) = item
                    .get("type_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_ann_types.insert(("filled_region".to_string(), tn.to_lowercase()));
                }
                if let Some(bs) = item
                    .get("boundary_style")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_ann_types.insert(("line_style".to_string(), bs.to_lowercase()));
                }
            }
            "annotation_symbol" => {
                if let Some(fname) = item
                    .get("family_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_family_names.insert(fname.to_lowercase());
                }
            }
            "tag" => {
                if let Some(fname) = item
                    .get("tag_type")
                    .and_then(|tt| tt.get("family_name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_family_names.insert(fname.to_lowercase());
                }
            }
            _ => {}
        }
    }

    // Transitive annotation_types[] expansion (line_style -> line_pattern, filled_region -> fill_pattern)
    let all_ann_types = ir_doc
        .get("annotation_types")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    for at in all_ann_types {
        let akind = at
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let aname = at
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if !needed_ann_types.contains(&(akind.clone(), aname)) {
            continue;
        }
        if akind == "line_style" {
            if let Some(pat) = at
                .get("pattern")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("solid"))
            {
                needed_ann_types.insert(("line_pattern".to_string(), pat.to_lowercase()));
            }
        } else if akind == "filled_region" {
            for fld in ["foreground", "background"] {
                if let Some(fp) = at
                    .get(fld)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_ann_types.insert(("fill_pattern".to_string(), fp.to_lowercase()));
                }
            }
        }
    }
    let mut kept_annotation_types: Vec<Value> = Vec::new();
    let mut kept_annotation_type_names: BTreeSet<String> = BTreeSet::new();
    for at in all_ann_types {
        let akind = at
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let aname_raw = at.get("name").and_then(Value::as_str).unwrap_or("").trim();
        if !aname_raw.is_empty()
            && needed_ann_types.contains(&(akind.clone(), aname_raw.to_lowercase()))
        {
            kept_annotation_type_names.insert(format!("{}:{}", akind, aname_raw));
            kept_annotation_types.push(at.clone());
        }
    }

    // First pass over system_types to discover curtain wall panel & mullion references
    let all_system_types = ir_doc
        .get("system_types")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    for st in all_system_types {
        let st_kind = st
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let st_name = st
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if needed_system_types.contains(&(st_kind, st_name)) {
            if let Some(curt) = st.get("curtain").and_then(Value::as_object) {
                if let Some(panel) = curt
                    .get("panel")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_curtain_panels.insert(panel.to_lowercase());
                }
                if let Some(mulls) = curt.get("mullions").and_then(Value::as_object) {
                    for v in mulls.values() {
                        if let Some(m) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            needed_mullions.insert(m.to_lowercase());
                        }
                    }
                }
            }
        }
    }

    let mut kept_system_types: Vec<Value> = Vec::new();
    let mut kept_system_type_names: BTreeSet<String> = BTreeSet::new();
    for st in all_system_types {
        let st_kind = st
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let st_name_raw = st
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let st_name = st_name_raw.to_lowercase();
        let keep = needed_system_types.contains(&(st_kind.clone(), st_name.clone()))
            || (st_kind == "curtain_panel" && needed_curtain_panels.contains(&st_name))
            || (st_kind == "mullion" && needed_mullions.contains(&st_name));
        if keep {
            if !st_name_raw.is_empty() {
                kept_system_type_names.insert(st_name_raw.to_string());
            }
            if let Some(m) = st
                .get("material")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                needed_materials.insert(m.to_lowercase());
            }
            if let Some(layers) = st.get("layers").and_then(Value::as_array) {
                for l in layers {
                    if let Some(m) = l
                        .get("material")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        needed_materials.insert(m.to_lowercase());
                    }
                }
            }
            kept_system_types.push(st.clone());
        }
    }

    // 4. Filter family_definitions[] transitively (including nested_instances[])
    let all_fdefs = ir_doc
        .get("family_definitions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut fdef_idx_by_key: HashMap<String, usize> = HashMap::new();
    let mut fdef_idx_by_name: HashMap<String, usize> = HashMap::new();
    for (i, fd) in all_fdefs.iter().enumerate() {
        if let Some(k) = fd
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            fdef_idx_by_key.insert(k.to_lowercase(), i);
        }
        if let Some(n) = fd
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            fdef_idx_by_name.entry(n.to_lowercase()).or_insert(i);
        }
    }

    let mut included_fdefs: HashSet<usize> = HashSet::new();
    let mut fdef_queue: VecDeque<usize> = VecDeque::new();
    for fref in &needed_family_refs {
        if let Some(&fi) = fdef_idx_by_key.get(fref) {
            if included_fdefs.insert(fi) {
                fdef_queue.push_back(fi);
            }
        }
    }
    for fname in &needed_family_names {
        if let Some(&fi) = fdef_idx_by_name
            .get(fname)
            .or_else(|| fdef_idx_by_key.get(fname))
        {
            if included_fdefs.insert(fi) {
                fdef_queue.push_back(fi);
            }
        }
    }

    while let Some(fi) = fdef_queue.pop_front() {
        let fd = &all_fdefs[fi];
        // Collect nested_instances[].family_ref
        if let Some(nested) = fd.get("nested_instances").and_then(Value::as_array) {
            for child in nested {
                if let Some(cref) = child
                    .get("family_ref")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(&ci) = fdef_idx_by_key.get(&cref.to_lowercase()) {
                        if included_fdefs.insert(ci) {
                            fdef_queue.push_back(ci);
                        }
                    }
                }
            }
        }
        // Collect materials referenced by this family definition
        if let Some(m) = fd
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_materials.insert(m.to_lowercase());
        }
        if let Some(forms) = fd
            .get("parametric")
            .and_then(|p| p.get("forms"))
            .and_then(Value::as_array)
        {
            for form in forms {
                if let Some(m) = form
                    .get("material")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_materials.insert(m.to_lowercase());
                }
            }
        }
        if let Some(params) = fd.get("parameters").and_then(Value::as_array) {
            for p in params {
                if let Some(s) = p
                    .get("default")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_materials.insert(s.to_lowercase());
                }
            }
        }
        if let Some(m) = fd
            .get("baked")
            .and_then(|b| b.get("material"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_materials.insert(m.to_lowercase());
        }
    }

    let mut kept_fdef_indices: Vec<usize> = included_fdefs.into_iter().collect();
    kept_fdef_indices.sort_unstable();
    let kept_fdefs: Vec<Value> = kept_fdef_indices
        .iter()
        .map(|&i| all_fdefs[i].clone())
        .collect();
    let kept_fdef_keys: Vec<String> = kept_fdefs
        .iter()
        .filter_map(|fd| {
            fd.get("key")
                .or_else(|| fd.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();

    // 5. Filter materials[]
    let mut kept_materials: Vec<Value> = Vec::new();
    let mut kept_material_names: BTreeSet<String> = BTreeSet::new();
    if let Some(mats) = ir_doc.get("materials").and_then(Value::as_array) {
        for mat in mats {
            let name_raw = mat
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !name_raw.is_empty() && needed_materials.contains(&name_raw.to_lowercase()) {
                kept_material_names.insert(name_raw.to_string());
                kept_materials.push(mat.clone());
            }
        }
    }

    // 6. Assemble filtered IR preserving all top-level metadata (skipping project_info when --only is active)
    let mut filtered = ir_doc.clone();
    if let Some(obj) = filtered.as_object_mut() {
        obj.remove("project_info");
        obj.insert("elements".into(), Value::Array(kept_elements));
        if obj.contains_key("system_types") {
            obj.insert("system_types".into(), Value::Array(kept_system_types));
        }
        if obj.contains_key("family_definitions") {
            obj.insert("family_definitions".into(), Value::Array(kept_fdefs));
        }
        if obj.contains_key("materials") {
            obj.insert("materials".into(), Value::Array(kept_materials));
        }
        if obj.contains_key("annotation_types") {
            obj.insert(
                "annotation_types".into(),
                Value::Array(kept_annotation_types),
            );
        }
        if let Some(drw_val) = obj.get_mut("drawings") {
            if let Some(drw_obj) = drw_val.as_object_mut() {
                // Filtered output is never complete, so drawing pruning is always disabled.
                drw_obj.insert("complete".into(), Value::Bool(false));
                drw_obj.insert("views".into(), Value::Array(kept_views));
                drw_obj.insert("items".into(), Value::Array(kept_items));
            } else {
                *drw_val = json!({
                    "complete": false,
                    "views": kept_views,
                    "items": kept_items
                });
            }
        }
    }

    // 7. Build summary JSON listing matched elements/drawings and added dependencies separately
    let mut matched_elements: Vec<String> = Vec::new();
    let mut added_dep_elements: Vec<Value> = Vec::new();
    for &idx in &kept_indices {
        let el = &elements[idx];
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if direct_indices.contains(&idx) {
            matched_elements.push(sk.to_string());
        } else {
            added_dep_elements.push(json!({
                "sync_key": sk,
                "kind": kind,
                "reason": dep_reasons.get(&idx).copied().unwrap_or("dependency")
            }));
        }
    }

    let mut summary_json = json!({
        "patterns": patterns,
        "matched_elements": matched_elements,
        "added_dependencies": {
            "elements": added_dep_elements,
            "system_types": kept_system_type_names.into_iter().collect::<Vec<_>>(),
            "family_definitions": kept_fdef_keys,
            "materials": kept_material_names.into_iter().collect::<Vec<_>>()
        }
    });
    if has_drawings || has_annotation_types {
        let mut matched_drawing_views: Vec<String> = Vec::new();
        let mut added_dep_views: Vec<Value> = Vec::new();
        for &vi in &kept_view_indices {
            let v = &drawing_views[vi];
            let sk = v.get("sync_key").and_then(Value::as_str).unwrap_or("");
            let kind = v.get("kind").and_then(Value::as_str).unwrap_or("");
            if direct_view_indices.contains(&vi) {
                matched_drawing_views.push(sk.to_string());
            } else {
                added_dep_views.push(json!({
                    "sync_key": sk,
                    "kind": kind,
                    "reason": view_dep_reasons.get(&vi).copied().unwrap_or("view")
                }));
            }
        }
        let matched_drawing_items: Vec<String> = kept_item_indices
            .iter()
            .filter_map(|&ii| {
                drawing_items[ii]
                    .get("sync_key")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        if let Some(sobj) = summary_json.as_object_mut() {
            sobj.insert(
                "matched_drawing_views".into(),
                json!(matched_drawing_views),
            );
            sobj.insert(
                "matched_drawing_items".into(),
                json!(matched_drawing_items),
            );
            if let Some(deps_obj) = sobj
                .get_mut("added_dependencies")
                .and_then(Value::as_object_mut)
            {
                deps_obj.insert("drawing_views".into(), Value::Array(added_dep_views));
                deps_obj.insert(
                    "annotation_types".into(),
                    json!(kept_annotation_type_names.into_iter().collect::<Vec<_>>()),
                );
            }
        }
    }

    Ok(OnlyFilterOutcome {
        patterns,
        unmatched_patterns,
        filtered_ir: filtered,
        summary_json,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_ir_rpc_params_switches_inline_vs_out_of_band() {
        let ir_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{ "sync_key": "level/L1", "kind": "level", "elevation": 0 }]
        });

        let mut base_small = Map::new();
        base_small.insert("prune".into(), Value::Bool(false));
        let (params_inline, tmp_inline) =
            prepare_ir_rpc_params_with_threshold(&ir_doc, base_small, 1024 * 1024)
                .expect("inline params");
        assert!(tmp_inline.is_none());
        assert_eq!(params_inline["ir"], ir_doc);
        assert!(params_inline.get("ir_path").is_none());

        let mut base_big = Map::new();
        base_big.insert("prune".into(), Value::Bool(true));
        let (params_oob, tmp_oob) =
            prepare_ir_rpc_params_with_threshold(&ir_doc, base_big, 16).expect("oob params");
        let tmp_path = tmp_oob.expect("temp file should be created");
        assert!(tmp_path.exists());
        assert!(params_oob.get("ir").is_none());
        assert_eq!(params_oob["delete_after_read"], Value::Bool(true));
        assert_eq!(
            params_oob["ir_path"].as_str().unwrap(),
            tmp_path.to_string_lossy()
        );

        let disk_raw = fs::read_to_string(&tmp_path).expect("read temp IR");
        let disk_val: Value = serde_json::from_str(&disk_raw).expect("valid JSON on disk");
        assert_eq!(disk_val, ir_doc);
        let _ = fs::remove_file(&tmp_path);
    }

    #[test]
    fn arc119_apply_timeout_ms_cli_arg_and_pipe_margin() {
        use crate::cli_args::Commands;
        use clap::Parser;

        let parsed_default = Cli::try_parse_from(["bimmux", "apply", "model.ir.json"]).unwrap();
        match parsed_default.command {
            Commands::Apply { timeout_ms, .. } => assert_eq!(timeout_ms, 120_000),
            _ => panic!("expected Apply"),
        }

        let parsed_custom =
            Cli::try_parse_from(["bimmux", "apply", "model.ir.json", "--timeout-ms", "600000"])
                .unwrap();
        match parsed_custom.command {
            Commands::Apply { timeout_ms, .. } => {
                assert_eq!(timeout_ms, 600_000);
                assert_eq!(apply_pipe_timeout_ms(timeout_ms), 605_000);
            }
            _ => panic!("expected Apply"),
        }
        assert_eq!(apply_pipe_timeout_ms(50), 6_000);
    }

    #[test]
    fn project_target_mode_gates_apply_and_watch_apply() {
        use clap::Parser;

        let dir = std::env::temp_dir().join(format!(
            "bimmux_apply_mode_{}_{}",
            std::process::id(),
            crate::errors::now_ms()
        ));
        fs::create_dir_all(dir.join(".bimmux")).unwrap();
        let ir_path = dir.join("model.ir.json");
        fs::write(
            &ir_path,
            r#"{"schema_version":"0.1","units":"mm","elements":[{"sync_key":"level/L1","kind":"level","name":"L1","elevation":0}]}"#,
        )
        .unwrap();
        let set_mode = |mode: &str| {
            fs::write(
                dir.join(".bimmux").join("project.yaml"),
                format!("schema: bimmux.project/1\nname: test\ntarget:\n  mode: {mode}\n"),
            )
            .unwrap();
        };
        // PID 0 never matches a Revit instance, so an allowed apply stops before any write.
        let cli = Cli::try_parse_from(["bimmux", "--target", "pid:0", "ping"]).unwrap();
        let apply = || {
            run_apply(
                &cli,
                Some(&ir_path),
                false,
                false,
                false,
                false,
                false,
                &[],
                true,
                1000,
                0,
                &[],
                None,
                FamilyPolicy::Existing,
                false,
                None,
                &[],
                false,
                true,
            )
            .unwrap_err()
        };
        let watch_apply = || {
            let mut opts = crate::cmd_misc::WatchOptions::new(&ir_path);
            opts.apply = true;
            opts.no_auto_map = true;
            opts.once = true;
            crate::cmd_misc::run_watch(&cli, &opts).unwrap_err()
        };

        set_mode("read_only");
        for err in [apply(), watch_apply()] {
            assert_eq!(err.code, "READ_ONLY_GUARD");
            assert_eq!(err.exit_code, EXIT_REVIT_API);
            assert!(err.hint.as_deref().unwrap().contains("mode: writable"));
        }

        set_mode("writable");
        for err in [apply(), watch_apply()] {
            assert!(
                matches!(err.code.as_str(), "DAEMON_UNREACHABLE" | "TARGET_NOT_FOUND"),
                "writable must reach target resolution, got {}",
                err.code
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn guards_preflight_and_target_checks_fail_closed_and_block_locked_targets() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_sync_guards_{}_{}",
            std::process::id(),
            crate::errors::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let guards_path = dir.join("guards.json");

        let mk_target = |pid: u32, ver: &str, doc: &str| pipe::LiveTarget {
            meta: pipe::InstanceMeta {
                schema_version: None,
                protocol_version: Some(u64::from(bimmux_rpc::PROTOCOL_VERSION)),
                pid,
                pipe_name: format!("bimmux_test_{pid}"),
                daemon_version: None,
                target_framework: None,
                revit_version: Some(ver.to_string()),
                revit_build: None,
                revit_name: None,
                started_at: None,
                initialized: Some(true),
                active_document: Some(doc.to_string()),
                open_documents: None,
                open_documents_count: None,
            },
            alive: true,
            ping_ms: Some(1.0),
            live_active_document: Some(doc.to_string()),
            live_initialized: Some(true),
            live_protocol_version: Some(u64::from(bimmux_rpc::PROTOCOL_VERSION)),
        };
        let target = mk_target(4242, "2026", "SAMPLE_01.rvt");

        // Missing guards.json -> allowed.
        assert!(enforce_guards_preflight_at(&guards_path, Some("SAMPLE_01.rvt"), "apply").is_ok());
        assert!(enforce_guards_for_target_at(&guards_path, &target, Some("SAMPLE_01.rvt"), "apply").is_ok());

        // Corrupt guards.json -> fails closed with GUARDS_FILE_CORRUPT.
        fs::write(&guards_path, "{ truncated").unwrap();
        let pre_err = enforce_guards_preflight_at(&guards_path, Some("SAMPLE_01.rvt"), "apply").unwrap_err();
        assert_eq!(pre_err.code, "GUARDS_FILE_CORRUPT");
        assert!(pre_err.message.contains("guards.json"));
        let tgt_err = enforce_guards_for_target_at(&guards_path, &target, None, "apply").unwrap_err();
        assert_eq!(tgt_err.code, "GUARDS_FILE_CORRUPT");
        assert!(tgt_err.message.contains("guards.json"));

        // Valid rules lock by doc pattern, PID, or Revit version.
        fs::write(
            &guards_path,
            r#"{"read_only_docs":["SAMPLE_*"],"read_only_pids":["9001"],"read_only_versions":["2024"]}"#,
        )
        .unwrap();
        let doc_pre = enforce_guards_preflight_at(&guards_path, Some("SAMPLE_01.rvt"), "apply").unwrap_err();
        assert_eq!(doc_pre.code, "READ_ONLY_GUARD");
        assert_eq!(doc_pre.exit_code, EXIT_REVIT_API);
        assert!(doc_pre.hint.as_deref().unwrap().contains("guard unlock"));

        assert!(enforce_guards_preflight_at(&guards_path, Some("SANDBOX.rvt"), "apply").is_ok());
        assert_eq!(
            enforce_guards_for_target_at(&guards_path, &target, None, "apply").unwrap_err().code,
            "READ_ONLY_GUARD"
        );
        assert_eq!(
            enforce_guards_for_target_at(&guards_path, &mk_target(9001, "2026", "SANDBOX.rvt"), None, "apply")
                .unwrap_err()
                .code,
            "READ_ONLY_GUARD"
        );
        assert_eq!(
            enforce_guards_for_target_at(&guards_path, &mk_target(1000, "2024", "SANDBOX.rvt"), None, "apply")
                .unwrap_err()
                .code,
            "READ_ONLY_GUARD"
        );
        assert!(
            enforce_guards_for_target_at(&guards_path, &mk_target(1000, "2026", "SANDBOX.rvt"), None, "apply")
                .is_ok()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn arc143_only_filter_pulls_host_inserts_levels_types_nested_families_and_materials() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "materials": [
                { "name": "Concrete", "rgb": [180, 180, 180] },
                { "name": "Wood", "rgb": [150, 100, 60] },
                { "name": "Brass", "rgb": [200, 170, 50] },
                { "name": "Glass", "rgb": [160, 210, 230] },
                { "name": "UnusedMat", "rgb": [10, 10, 10] }
            ],
            "system_types": [
                { "kind": "wall", "name": "Wall200", "layers": [{ "thickness_mm": 200.0, "material": "Concrete" }] },
                { "kind": "wall", "name": "UnusedWall", "layers": [{ "thickness_mm": 100.0, "material": "UnusedMat" }] },
                { "kind": "mullion", "name": "M50", "width_mm": 50.0, "depth_mm": 100.0, "material": "Brass" },
                { "kind": "curtain_panel", "name": "P24", "thickness_mm": 24.0, "material": "Glass" },
                { "kind": "wall", "name": "Storefront", "curtain": { "panel": "P24", "mullions": { "left": "M50" } } }
            ],
            "family_definitions": [
                {
                    "key": "fam/handle",
                    "name": "Handle",
                    "parametric": { "forms": [{ "kind": "box_extrusion", "material": "Brass" }] }
                },
                {
                    "key": "fam/door",
                    "name": "DoorFam",
                    "parametric": { "forms": [{ "kind": "box_extrusion", "material": "Wood" }] },
                    "nested_instances": [{ "family_ref": "fam/handle" }]
                },
                {
                    "key": "fam/unused",
                    "name": "UnusedFam",
                    "parametric": { "forms": [{ "kind": "box_extrusion", "material": "UnusedMat" }] }
                }
            ],
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "level/L2", "kind": "level", "name": "L2", "elevation": 3000.0 },
                { "sync_key": "level/L3", "kind": "level", "name": "L3", "elevation": 6000.0 },
                { "sync_key": "wall/W1", "kind": "wall", "level": "L1", "top_level": "L2", "type_name": "Wall200" },
                { "sync_key": "door/D1", "kind": "family_instance", "host_sync_key": "wall/W1", "level": "L1", "family_ref": "fam/door" },
                { "sync_key": "win/Win1", "kind": "family_instance", "host_sync_key": "wall/W1", "level": "L1", "family_ref": "fam/unused" },
                { "sync_key": "wall/W2", "kind": "wall", "level": "L1", "type_name": "Storefront" },
                { "sync_key": "door/D2", "kind": "family_instance", "host_sync_key": "wall/W2", "level": "L1", "family_ref": "fam/door" },
                { "sync_key": "wall/W3", "kind": "wall", "level": "L3", "type_name": "UnusedWall" }
            ]
        });

        // Case 1: Select only door/D1 -> pulls host wall/W1, levels L1+L2, Wall200, fam/door + nested fam/handle, Concrete+Wood+Brass.
        // Does NOT pull sibling win/Win1 on host wall/W1, nor wall/W2, wall/W3, L3, UnusedMat, fam/unused!
        let out_door = filter_ir_by_only(&ir, &["door/D1".to_string()], false).unwrap();
        let elems: Vec<&str> = out_door.filtered_ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["sync_key"].as_str().unwrap())
            .collect();
        assert_eq!(elems, vec!["level/L1", "level/L2", "wall/W1", "door/D1"]);
        let fdefs: Vec<&str> = out_door.filtered_ir["family_definitions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["key"].as_str().unwrap())
            .collect();
        assert_eq!(fdefs, vec!["fam/handle", "fam/door"]);
        let stypes: Vec<&str> = out_door.filtered_ir["system_types"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(stypes, vec!["Wall200"]);
        let mats: Vec<&str> = out_door.filtered_ir["materials"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["name"].as_str().unwrap())
            .collect();
        assert_eq!(mats, vec!["Concrete", "Wood", "Brass"]);
        assert_eq!(out_door.summary_json["matched_elements"], json!(["door/D1"]));
        let added_deps = out_door.summary_json["added_dependencies"]["elements"]
            .as_array()
            .unwrap();
        assert_eq!(added_deps.len(), 3);
        assert!(added_deps.iter().any(|d| d["sync_key"] == "wall/W1" && d["reason"] == "host"));

        // Case 2: Select chosen wall/W2 -> pulls its insert door/D2, curtain mullion/panel types, nested family, Glass+Brass+Wood
        let out_wall = filter_ir_by_only(&ir, &["wall/W2".to_string()], false).unwrap();
        let elems2: Vec<&str> = out_wall.filtered_ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["sync_key"].as_str().unwrap())
            .collect();
        assert_eq!(elems2, vec!["level/L1", "wall/W2", "door/D2"]);
        let stypes2: Vec<&str> = out_wall.filtered_ir["system_types"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(stypes2, vec!["M50", "P24", "Storefront"]);

        // Case 3: Unmatched mask is an error when !allow_empty_for_prune
        let err = filter_ir_by_only(&ir, &["nonexistent/*".to_string()], false)
            .err()
            .expect("unmatched mask must error");
        assert_eq!(err.code, "ONLY_NO_MATCHES");

        // Case 4: With prune enabled, unmatched IR mask is forwarded in unmatched_patterns for Revit check
        let out_prune = filter_ir_by_only(&ir, &["wall/old_*".to_string()], true).unwrap();
        assert_eq!(out_prune.unmatched_patterns, vec!["wall/old_*".to_string()]);
        assert!(out_prune.filtered_ir["elements"].as_array().unwrap().is_empty());
    }

    #[test]
    fn arc143_cli_args_repeatable_only_on_plan_and_apply() {
        use crate::cli_args::Commands;
        use clap::Parser;

        let p = Cli::try_parse_from([
            "bimmux", "plan", "m.ir.json", "--only", "wall/*", "--only", "door/D?", "--prune",
            "--no-annotations",
        ])
        .unwrap();
        match p.command {
            Commands::Plan { only, prune, no_annotations, .. } => {
                assert_eq!(only, vec!["wall/*", "door/D?"]);
                assert!(prune);
                assert!(no_annotations);
            }
            _ => panic!("expected Plan"),
        }

        let a = Cli::try_parse_from([
            "bimmux",
            "apply",
            "m.ir.json",
            "--only",
            "bimcraft/wall/*",
            "--batch-seconds",
            "15",
        ])
        .unwrap();
        match a.command {
            Commands::Apply {
                only,
                batch_seconds,
                ..
            } => {
                assert_eq!(only, vec!["bimcraft/wall/*"]);
                assert_eq!(batch_seconds, 15);
            }
            _ => panic!("expected Apply"),
        }
    }

    #[test]
    fn arc146_doctor_base_point_extraction_and_plan_warning_formatting() {
        // Shifted base point extracted from info response
        let info_shifted = json!({
            "ok": true,
            "result": {
                "active_document_info": {
                    "title": "BuildingA",
                    "project_base_point": {
                        "x_mm": 100.0,
                        "y_mm": -200.0,
                        "z_mm": 500.0,
                        "angle_deg": 15.25
                    }
                }
            }
        });
        let bp = extract_doctor_base_point(&info_shifted, 1234).expect("base point");
        assert_eq!(bp["shifted"], true);
        assert_eq!(bp["z_mm"], 500.0);
        assert_eq!(bp["angle_deg"], 15.25);
        let line = format_doctor_base_point_line(&bp).unwrap();
        assert!(line.contains("X=100.0 mm"));
        assert!(line.contains("Z=500.0 mm"));
        assert!(line.contains("rotation=15.25 deg"));
        assert!(line.contains("[shifted]"));

        // Zero shift -> shifted=false, no [shifted] tag, and plan warnings empty produces zero lines
        let info_zero = json!({
            "ok": true,
            "result": {
                "active_document_info": {
                    "title": "BuildingZero",
                    "project_base_point": { "x_mm": 0.0, "y_mm": 0.0, "z_mm": 0.0, "angle_deg": 0.0 }
                }
            }
        });
        let bp0 = extract_doctor_base_point(&info_zero, 1234).expect("zero bp");
        assert_eq!(bp0["shifted"], false);
        let line0 = format_doctor_base_point_line(&bp0).unwrap();
        assert!(!line0.contains("[shifted]"));
        assert!(format_plan_warnings_lines(&json!([])).is_empty());

        // Non-empty plan warnings include base point shift and constant level shift messages
        let warns = json!([
            {
                "severity": "warning",
                "code": "PROJECT_BASE_POINT_SHIFTED",
                "message": "Project Base Point is shifted (X=0.0 mm, Y=0.0 mm, Z=500.0 mm, rotation=0.00 deg); input IR uses origin='internal'.",
                "hint": "Verify level heights."
            },
            {
                "severity": "warning",
                "code": "LEVEL_ELEVATION_CONSTANT_SHIFT",
                "message": "IR levels (origin='internal') differ from same-named Revit levels by a constant -500.0 mm across 2 level(s) (L1, L2)."
            }
        ]);
        let wlines = format_plan_warnings_lines(&warns);
        assert!(wlines.iter().any(|l| l.contains("PROJECT_BASE_POINT_SHIFTED") && l.contains("origin='internal'")));
        assert!(wlines.iter().any(|l| l.contains("LEVEL_ELEVATION_CONSTANT_SHIFT") && l.contains("-500.0 mm")));
    }

    #[test]
    fn arc198_shared_params_validation_project_yaml_and_cli_override() {
        use crate::cli_args::Commands;
        use clap::Parser;

        let spf_text = "# test\r\n*META\tVERSION\tMINVERSION\r\nMETA\t2\t1\r\n*GROUP\tID\tNAME\r\nGROUP\t1\tCommon\r\n*PARAM\tGUID\tNAME\tDATATYPE\tDATACATEGORY\tGROUP\tVISIBLE\r\nPARAM\t11111111-1111-1111-1111-111111111111\tTest_Code\tTEXT\t\t1\t1\r\n";

        let dir = std::env::temp_dir().join(format!("bimmux_arc198_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".bimmux")).unwrap();
        fs::create_dir_all(dir.join("params")).unwrap();

        // UTF-16 LE with BOM
        let utf16_path = dir.join("params").join("utf16.txt");
        let mut utf16_bytes = vec![0xFFu8, 0xFEu8];
        for u in spf_text.encode_utf16() {
            utf16_bytes.extend_from_slice(&u.to_le_bytes());
        }
        fs::write(&utf16_path, &utf16_bytes).unwrap();

        // UTF-8 without BOM
        let utf8_path = dir.join("params").join("utf8.txt");
        fs::write(&utf8_path, spf_text.as_bytes()).unwrap();

        // Invalid text file
        let bad_path = dir.join("params").join("not_spf.txt");
        fs::write(&bad_path, b"just some plain notes\nno headers here\n").unwrap();

        // Project config referencing params/utf16.txt relative to project folder
        fs::write(
            dir.join(".bimmux").join("project.yaml"),
            "schema: bimmux.project/1\nname: test\nshared_params: params/utf16.txt\n",
        )
        .unwrap();

        // Validate UTF-16 LE and UTF-8 files
        let ok16 = validate_shared_params_file(&utf16_path).expect("UTF-16 LE valid");
        assert!(Path::new(&ok16).is_absolute());
        let ok8 = validate_shared_params_file(&utf8_path).expect("UTF-8 valid");
        assert!(Path::new(&ok8).is_absolute());

        // Missing file -> exit 2, SHARED_PARAMS_NOT_FOUND
        let err_missing = validate_shared_params_file(&dir.join("missing.txt")).unwrap_err();
        assert_eq!(err_missing.exit_code, EXIT_VALIDATION_OR_DIFF);
        assert_eq!(err_missing.code, "SHARED_PARAMS_NOT_FOUND");
        assert!(err_missing.hint.is_some());

        // Non-SPF file -> exit 2, INVALID_SHARED_PARAMS_FILE
        let err_bad = validate_shared_params_file(&bad_path).unwrap_err();
        assert_eq!(err_bad.exit_code, EXIT_VALIDATION_OR_DIFF);
        assert_eq!(err_bad.code, "INVALID_SHARED_PARAMS_FILE");
        assert!(err_bad.hint.is_some());

        // project.yaml discovery picks params/utf16.txt relative to project root
        let from_yaml = resolve_and_validate_shared_params(None, Some(&dir.join("params")))
            .expect("from project.yaml")
            .expect("some path");
        assert!(from_yaml.ends_with("utf16.txt"));

        // CLI --shared-params wins over project.yaml
        let from_cli =
            resolve_and_validate_shared_params(Some(&utf8_path), Some(&dir.join("params")))
                .expect("cli override")
                .expect("some path");
        assert!(from_cli.ends_with("utf8.txt"));

        // CLI argument parsing for plan, apply, watch
        let p_plan = Cli::try_parse_from(["bimmux", "plan", "a.ir.json", "--shared-params", "p.txt"]).unwrap();
        match p_plan.command {
            Commands::Plan { shared_params, .. } => assert_eq!(shared_params, Some(PathBuf::from("p.txt"))),
            _ => panic!("expected Plan"),
        }
        let p_apply = Cli::try_parse_from(["bimmux", "apply", "a.ir.json", "--shared-params", "p.txt"]).unwrap();
        match p_apply.command {
            Commands::Apply { shared_params, .. } => assert_eq!(shared_params, Some(PathBuf::from("p.txt"))),
            _ => panic!("expected Apply"),
        }
        let p_watch = Cli::try_parse_from(["bimmux", "watch", "a.ir.json", "--shared-params", "p.txt"]).unwrap();
        match p_watch.command {
            Commands::Watch { shared_params, .. } => assert_eq!(shared_params, Some(PathBuf::from("p.txt"))),
            _ => panic!("expected Watch"),
        }

        // --only strips project_info so ProjectInformation is skipped
        let ir_with_pi = json!({
            "schema_version": "0.3",
            "units": "mm",
            "project_info": { "parameters": { "Project Name": "Alpha" } },
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "wall/W1", "kind": "wall", "level": "L1", "curve": { "type": "line", "start": [0,0,0], "end": [3000,0,0] } }
            ]
        });
        let filtered = filter_ir_by_only(&ir_with_pi, &["wall/W1".into()], false).unwrap();
        assert!(filtered.filtered_ir.get("project_info").is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn arc214_only_filter_handles_v04_drawings_dependencies_and_forces_complete_false() {
        let ir = json!({
            "schema_version": "0.4",
            "units": "mm",
            "materials": [
                { "name": "Concrete", "rgb": [180, 180, 180] }
            ],
            "system_types": [
                { "kind": "wall", "name": "Wall200", "layers": [{ "thickness_mm": 200.0, "material": "Concrete" }] }
            ],
            "annotation_types": [
                { "kind": "text", "name": "Note 2.5", "size_mm": 2.5 },
                { "kind": "text", "name": "Unused Text", "size_mm": 5.0 },
                { "kind": "line_pattern", "name": "Dash", "segments": [{ "dash": 3.0 }, { "space": 1.5 }] },
                { "kind": "line_pattern", "name": "UnusedPat", "segments": [{ "dash": 1.0 }, { "space": 1.0 }] },
                { "kind": "line_style", "name": "Thin Dash", "pen": 1, "pattern": "Dash" },
                { "kind": "fill_pattern", "name": "Diag", "target": "drafting", "lines": [] },
                { "kind": "filled_region", "name": "Hatch", "foreground": "Diag" }
            ],
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "level/L2", "kind": "level", "name": "Level 2", "elevation": 3000.0 },
                { "sync_key": "wall/W1", "kind": "wall", "level": "Level 1", "type_name": "Wall200" },
                { "sync_key": "wall/W2", "kind": "wall", "level": "Level 2", "type_name": "Wall200" }
            ],
            "drawings": {
                "complete": true,
                "views": [
                    { "sync_key": "view/plan_l1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                    { "sync_key": "view/detail_1", "kind": "detail", "name": "D1", "parent_view_key": "view/plan_l1", "region": [[0.0, 0.0], [1000.0, 1000.0]], "scale": 20.0 },
                    { "sync_key": "view/sheet_a101", "kind": "sheet", "number": "A-101", "name": "Plans", "width_mm": 841.0, "height_mm": 594.0 },
                    { "sync_key": "view/unused_plan", "kind": "floor_plan", "name": "Level 2", "level": "Level 2", "primary": true }
                ],
                "items": [
                    { "sync_key": "item/region_1", "kind": "filled_region", "view_key": "view/detail_1", "type_name": "Hatch", "boundary_style": "Thin Dash", "loops": [[{ "type": "circle", "centre": [0.0, 0.0], "radius": 200.0 }]] },
                    { "sync_key": "item/tag_1", "kind": "tag", "view_key": "view/plan_l1", "target_key": "wall/W1", "at": [500.0, 500.0] },
                    { "sync_key": "item/vp_1", "kind": "viewport", "sheet_key": "view/sheet_a101", "view_key": "view/detail_1", "center_mm": [400.0, 300.0] },
                    { "sync_key": "item/note_unused", "kind": "text_note", "view_key": "view/unused_plan", "at": [0.0, 0.0], "text": "Unused", "type_name": "Unused Text" }
                ]
            }
        });

        // 1. Select region in detail view -> pulls detail_1, parent plan_l1, level/L1, and Hatch+Diag+Thin Dash+Dash
        let out_reg = filter_ir_by_only(&ir, &["item/region_1".to_string()], false).unwrap();
        assert_eq!(out_reg.filtered_ir["drawings"]["complete"], false);
        let views: Vec<&str> = out_reg.filtered_ir["drawings"]["views"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["sync_key"].as_str().unwrap())
            .collect();
        assert_eq!(views, vec!["view/plan_l1", "view/detail_1"]);
        let items: Vec<&str> = out_reg.filtered_ir["drawings"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["sync_key"].as_str().unwrap())
            .collect();
        assert_eq!(items, vec!["item/region_1"]);
        let elems: Vec<&str> = out_reg.filtered_ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["sync_key"].as_str().unwrap())
            .collect();
        assert_eq!(elems, vec!["level/L1"]);
        let ann_names: Vec<&str> = out_reg.filtered_ir["annotation_types"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"].as_str().unwrap())
            .collect();
        assert_eq!(ann_names, vec!["Dash", "Thin Dash", "Diag", "Hatch"]);

        // 2. Select tag -> pulls owning plan_l1, target wall/W1, level/L1, Wall200, Concrete
        let out_tag = filter_ir_by_only(&ir, &["item/tag_1".to_string()], false).unwrap();
        assert_eq!(out_tag.filtered_ir["drawings"]["complete"], false);
        let tag_elems: Vec<&str> = out_tag.filtered_ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["sync_key"].as_str().unwrap())
            .collect();
        assert_eq!(tag_elems, vec!["level/L1", "wall/W1"]);
        assert_eq!(out_tag.filtered_ir["materials"].as_array().unwrap().len(), 1);

        // 3. Select viewport -> pulls sheet_a101, detail_1, parent plan_l1, and level/L1
        let out_vp = filter_ir_by_only(&ir, &["item/vp_1".to_string()], false).unwrap();
        assert_eq!(out_vp.filtered_ir["drawings"]["complete"], false);
        let vp_views: Vec<&str> = out_vp.filtered_ir["drawings"]["views"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["sync_key"].as_str().unwrap())
            .collect();
        assert_eq!(vp_views, vec!["view/plan_l1", "view/detail_1", "view/sheet_a101"]);

        // 4. Select only 3D wall/W2 -> forces drawings.complete=false and strips unmatched drawings
        let out_3d = filter_ir_by_only(&ir, &["wall/W2".to_string()], false).unwrap();
        assert_eq!(out_3d.filtered_ir["drawings"]["complete"], false);
        assert!(out_3d.filtered_ir["drawings"]["views"].as_array().unwrap().is_empty());
        assert!(out_3d.filtered_ir["drawings"]["items"].as_array().unwrap().is_empty());
        assert!(out_3d.filtered_ir["annotation_types"].as_array().unwrap().is_empty());
    }

    #[test]
    fn ping_protocol_version_enrichment_and_human_formatting() {
        // Compatible daemon (v1)
        let ok_resp = json!({
            "id": "cli-1",
            "ok": true,
            "latency_ms": 0.42,
            "result": {
                "pid": 1001,
                "protocol_version": 1,
                "revit_version": "2026"
            }
        });
        let (ok_json, ok_check) = enrich_ping_response(&ok_resp);
        assert_eq!(ok_check, bimmux_rpc::ProtocolCheck::Compatible);
        assert_eq!(ok_json["cli_protocol_version"], 1);
        assert_eq!(ok_json["daemon_protocol_version"], 1);
        assert_eq!(ok_json["protocol_compatible"], true);
        assert!(ok_json.get("protocol_warning").is_none());
        let ok_human = format_ping_human(&ok_json, &ok_check).expect("format ok ping");
        assert!(ok_human.contains("Protocol: v1 (compatible with CLI v1)"));
        assert!(!ok_human.contains("WARNING:"));

        // Older daemon without protocol_version (Missing)
        let missing_resp = json!({
            "id": "cli-2",
            "ok": true,
            "latency_ms": 0.55,
            "result": {
                "pid": 1002,
                "revit_version": "2024"
            }
        });
        let (missing_json, missing_check) = enrich_ping_response(&missing_resp);
        assert_eq!(missing_check, bimmux_rpc::ProtocolCheck::Missing);
        assert_eq!(missing_json["cli_protocol_version"], 1);
        assert!(missing_json["daemon_protocol_version"].is_null());
        assert_eq!(missing_json["protocol_compatible"], false);
        assert!(missing_json["protocol_warning"]
            .as_str()
            .expect("warning string")
            .contains("bimmux update"));
        let missing_human =
            format_ping_human(&missing_json, &missing_check).expect("format missing ping");
        assert!(missing_human.contains("[WARN]"));
        assert!(missing_human.contains("WARNING:"));

        // Mismatched daemon (v2)
        let mismatch_resp = json!({
            "id": "cli-3",
            "ok": true,
            "latency_ms": 0.75,
            "result": {
                "pid": 1003,
                "protocol_version": 2,
                "revit_version": "2026"
            }
        });
        let (mismatch_json, mismatch_check) = enrich_ping_response(&mismatch_resp);
        assert_eq!(
            mismatch_check,
            bimmux_rpc::ProtocolCheck::Mismatch { cli: 1, daemon: 2 }
        );
        assert_eq!(mismatch_json["cli_protocol_version"], 1);
        assert_eq!(mismatch_json["daemon_protocol_version"], 2);
        assert_eq!(mismatch_json["protocol_compatible"], false);
        assert!(mismatch_json["protocol_warning"]
            .as_str()
            .expect("warning string")
            .contains("v2"));
        let mismatch_human =
            format_ping_human(&mismatch_json, &mismatch_check).expect("format mismatch ping");
        assert!(mismatch_human.contains("[MISMATCH]"));
        assert!(mismatch_human.contains("WARNING:"));
    }

    #[test]
    fn doctor_protocol_checks_cover_ok_warn_error_and_empty() {
        let mk = |pid: u32, ver: &str, meta_proto: Option<u64>, live_proto: Option<u64>| {
            pipe::LiveTarget {
                meta: pipe::InstanceMeta {
                    schema_version: Some("0.1".into()),
                    protocol_version: meta_proto,
                    pid,
                    pipe_name: format!("bimmux-revit-{pid}"),
                    daemon_version: Some("0.9.1".into()),
                    target_framework: Some("net8.0-windows".into()),
                    revit_version: Some(ver.into()),
                    revit_build: None,
                    revit_name: None,
                    started_at: None,
                    initialized: Some(true),
                    active_document: Some("Sample.rvt".into()),
                    open_documents: None,
                    open_documents_count: Some(1),
                },
                alive: true,
                ping_ms: Some(0.5),
                live_initialized: Some(true),
                live_active_document: Some("Sample.rvt".into()),
                live_protocol_version: live_proto,
            }
        };

        // Empty live targets
        let empty_checks = build_doctor_protocol_checks(&[]);
        assert!(empty_checks.is_empty());
        let empty_lines = format_doctor_protocol_lines(&empty_checks);
        assert_eq!(empty_lines.len(), 1);
        assert!(empty_lines[0].contains("CLI v1"));

        // Mixed targets: ok (live=1), ok via registry fallback (live=None, meta=1), warn (missing), error (mismatch=2)
        let t_ok = mk(101, "2026", Some(1), Some(1));
        let t_fallback = mk(102, "2025", Some(1), None);
        let t_warn = mk(103, "2024", None, None);
        let t_err = mk(104, "2026", Some(1), Some(2));
        let refs = vec![&t_ok, &t_fallback, &t_warn, &t_err];

        let checks = build_doctor_protocol_checks(&refs);
        assert_eq!(checks.len(), 4);

        assert_eq!(checks[0]["status"], "ok");
        assert_eq!(checks[0]["compatible"], true);
        assert_eq!(checks[0]["daemon_protocol_version"], 1);

        assert_eq!(checks[1]["status"], "ok");
        assert_eq!(checks[1]["compatible"], true);
        assert_eq!(checks[1]["daemon_protocol_version"], 1);

        assert_eq!(checks[2]["status"], "warn");
        assert_eq!(checks[2]["compatible"], false);
        assert!(checks[2]["daemon_protocol_version"].is_null());

        assert_eq!(checks[3]["status"], "error");
        assert_eq!(checks[3]["compatible"], false);
        assert_eq!(checks[3]["daemon_protocol_version"], 2);

        let lines = format_doctor_protocol_lines(&checks);
        assert_eq!(lines.len(), 4);
        assert!(lines[0].contains("[OK]") && lines[0].contains("PID 101"));
        assert!(lines[1].contains("[OK]") && lines[1].contains("PID 102"));
        assert!(lines[2].contains("[WARN]") && lines[2].contains("PID 103"));
        assert!(lines[3].contains("[ERROR]") && lines[3].contains("PID 104"));
    }

    #[test]
    fn arc241_arc244_cli_flags_and_plan_human_formatting() {
        use crate::cli_args::{Commands, FamilyPolicy};
        use clap::Parser;

        // Default --families is existing on plan and apply; --allow-lossy defaults to false
        let p_def = Cli::try_parse_from(["bimmux", "plan", "sample.ir.json"]).unwrap();
        match p_def.command {
            Commands::Plan { families, .. } => assert_eq!(families, FamilyPolicy::Existing),
            _ => panic!("expected Plan"),
        }
        let a_def = Cli::try_parse_from(["bimmux", "apply", "sample.ir.json"]).unwrap();
        match a_def.command {
            Commands::Apply {
                families,
                allow_lossy,
                ..
            } => {
                assert_eq!(families, FamilyPolicy::Existing);
                assert!(!allow_lossy);
            }
            _ => panic!("expected Apply"),
        }

        // Explicit --families new / replace and --allow-lossy
        let p_new =
            Cli::try_parse_from(["bimmux", "plan", "sample.ir.json", "--families", "new"]).unwrap();
        match p_new.command {
            Commands::Plan { families, .. } => assert_eq!(families, FamilyPolicy::New),
            _ => panic!("expected Plan"),
        }
        let a_rep = Cli::try_parse_from([
            "bimmux",
            "apply",
            "sample.ir.json",
            "--families",
            "replace",
            "--allow-lossy",
        ])
        .unwrap();
        match a_rep.command {
            Commands::Apply {
                families,
                allow_lossy,
                ..
            } => {
                assert_eq!(families, FamilyPolicy::Replace);
                assert!(allow_lossy);
            }
            _ => panic!("expected Apply"),
        }

        // Invalid --families value rejected by clap
        assert!(
            Cli::try_parse_from(["bimmux", "apply", "sample.ir.json", "--families", "invalid"])
                .is_err()
        );

        // Plan human formatting for lossy_summary and family_actions
        let plan_res = json!({
            "lossy_summary": {
                "count": 12,
                "by_reason": {
                    "curtain_mullion_override": 8,
                    "form_curve_tessellated": 4
                }
            },
            "family_actions": [
                {
                    "family": "Pilaster_A",
                    "action": "reuse_native",
                    "instance_count": 4,
                    "bbox_diff_mm": {
                        "dx_mm": 12.5,
                        "dy_mm": 0.0,
                        "dz_mm": 8.0,
                        "origin_delta_mm": 6.2,
                        "orientation_swapped": false
                    }
                },
                {
                    "family": "CW_Standard",
                    "action": "create_new",
                    "instance_count": 2
                }
            ]
        });

        let lossy_line = format_plan_lossy_line(&plan_res).expect("lossy line");
        assert_eq!(
            lossy_line,
            "Lossy: 12 element(s) simplified (8 curtain_mullion_override, 4 form_curve_tessellated)"
        );

        let fam_lines = format_plan_family_actions_lines(&plan_res);
        assert_eq!(fam_lines.len(), 4);
        assert!(fam_lines[0].contains("Families (2)"));
        assert!(fam_lines[2].contains("Pilaster_A") && fam_lines[2].contains("reuse_native"));
        assert!(fam_lines[2].contains("dx=12.5, dy=0.0, dz=8.0, origin=6.2"));
        assert!(fam_lines[3].contains("CW_Standard") && fam_lines[3].contains("create_new"));
    }

    #[test]
    fn arc243_arc249_cli_flags_baseline_payload_and_human_formatting() {
        use crate::cli_args::Commands;
        use clap::Parser;

        // 1. Clap parsing on plan and apply
        let p = Cli::try_parse_from([
            "bimmux",
            "plan",
            "incoming.ir.json",
            "--baseline",
            "baseline.ir.json",
            "--delete-keys",
            "wall/old_1,uid-2",
            "--delete-keys",
            "wall/old_3",
            "--keep-existing-levels",
        ])
        .unwrap();
        match p.command {
            Commands::Plan {
                baseline,
                delete_keys,
                keep_existing_levels,
                ..
            } => {
                assert_eq!(baseline, Some(PathBuf::from("baseline.ir.json")));
                assert_eq!(delete_keys, vec!["wall/old_1,uid-2", "wall/old_3"]);
                assert!(keep_existing_levels);
            }
            _ => panic!("expected Plan"),
        }

        let a = Cli::try_parse_from([
            "bimmux",
            "apply",
            "incoming.ir.json",
            "--baseline",
            "baseline.ir.json",
            "--delete-keys",
            "wall/old_1",
            "--keep-existing-levels",
        ])
        .unwrap();
        match a.command {
            Commands::Apply {
                baseline,
                delete_keys,
                keep_existing_levels,
                ..
            } => {
                assert_eq!(baseline, Some(PathBuf::from("baseline.ir.json")));
                assert_eq!(delete_keys, vec!["wall/old_1"]);
                assert!(keep_existing_levels);
            }
            _ => panic!("expected Apply"),
        }

        // 2. normalize_delete_keys splits CSV, trims, and deduplicates
        let norm = normalize_delete_keys(&[
            " wall/W1 , uid-2 ".to_string(),
            "wall/W1".to_string(),
            " , wall/W3 ".to_string(),
        ]);
        assert_eq!(norm, vec!["wall/W1", "uid-2", "wall/W3"]);

        // 3. --delete-keys without --baseline fails validation
        let mut empty_params = Map::new();
        let err = prepare_baseline_rpc_params_with_threshold(
            None,
            &["wall/W1".to_string()],
            &mut empty_params,
            1024,
        )
        .unwrap_err();
        assert_eq!(err.code, "DELETE_KEYS_REQUIRES_BASELINE");
        assert_eq!(err.exit_code, EXIT_VALIDATION_OR_DIFF);

        // 4. Inline vs out-of-band baseline payload
        let dir = std::env::temp_dir().join(format!(
            "bimmux_arc243_{}_{}",
            std::process::id(),
            crate::errors::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let baseline_file = dir.join("baseline.ir.json");
        fs::write(
            &baseline_file,
            r#"{"schema_version":"0.3","units":"mm","elements":[{"sync_key":"wall/W1","kind":"wall","level":"Level 1","type_name":"Wall_A","curve":{"type":"line","start":[0,0,0],"end":[4000,0,0]}}]}"#,
        )
        .unwrap();

        let mut inline_params = Map::new();
        let tmp_none = prepare_baseline_rpc_params_with_threshold(
            Some(&baseline_file),
            &["wall/old_1,uid-2".to_string()],
            &mut inline_params,
            1024 * 1024,
        )
        .unwrap();
        assert!(tmp_none.is_none());
        assert!(inline_params.contains_key("baseline_ir"));
        assert_eq!(
            inline_params["explicit_delete_keys"],
            json!(["wall/old_1", "uid-2"])
        );

        let mut oob_params = Map::new();
        let tmp_some = prepare_baseline_rpc_params_with_threshold(
            Some(&baseline_file),
            &[],
            &mut oob_params,
            16,
        )
        .unwrap();
        let tmp_path = tmp_some.expect("baseline OOB temp file should be created");
        assert!(tmp_path.exists());
        assert!(oob_params.get("baseline_ir").is_none());
        assert_eq!(oob_params["baseline_delete_after_read"], Value::Bool(false));
        let _ = fs::remove_file(&tmp_path);
        let _ = fs::remove_dir_all(&dir);

        // 5. Human output formatting for baseline_diff and kept_levels
        let res = json!({
            "baseline_diff": {
                "enabled": true,
                "summary": {
                    "unchanged": 10,
                    "changed": 1,
                    "added": 2,
                    "removed": 3,
                    "explicit_deletes": 1
                },
                "changed": [
                    {
                        "sync_key": "cw/facade_01",
                        "changed_fields": ["parameters.Mark"],
                        "protected_fields": ["curtain.panels", "workset"]
                    }
                ]
            },
            "kept_levels": {
                "enabled": true,
                "compensated_elements": 6,
                "level_deltas": [
                    {
                        "level_name": "Level 1",
                        "ir_elevation_mm": 150.0,
                        "revit_elevation_mm": 0.0,
                        "delta_z_mm": 150.0,
                        "is_monitored": true,
                        "compensated_elements": 4
                    }
                ]
            }
        });

        let bd_lines = format_baseline_diff_lines(&res);
        assert_eq!(bd_lines.len(), 2);
        assert!(bd_lines[0].contains("=10 unchanged (skipped)"));
        assert!(bd_lines[0].contains("1 explicit delete(s)"));
        assert!(bd_lines[1].contains("cw/facade_01") && bd_lines[1].contains("curtain.panels"));

        let kl_lines = format_kept_levels_lines(&res);
        assert_eq!(kl_lines.len(), 2);
        assert!(kl_lines[0].contains("1 level delta(s), 6 element(s) compensated"));
        assert!(kl_lines[1].contains("Level 1") && kl_lines[1].contains("+150.0 mm") && kl_lines[1].contains("[monitored]"));
    }
}
