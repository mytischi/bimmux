//! Diagnostic and inspection commands: `ping`, `info`, `doctor`, protocol checks,
//! and project base point formatting.

use super::{check_rpc_ok, output_rpc, pipe_err};
use crate::cli_args::Cli;
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK};
use crate::{paths, pipe, update};
use bimmux_rpc::guards::load_guards_config;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;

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
