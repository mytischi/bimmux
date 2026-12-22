//! Sync & query command handlers: `plan`, `apply`, `pull`, `catalog`, `capture`,
//! `ping`, `info`, `doctor`, and out-of-band IR RPC payload preparation.

use crate::apply_batches;
use crate::cli_args::{CaptureArgs, Cli, PullArgs};
use crate::errors::{
    CliError, EXIT_INTERNAL, EXIT_OK, EXIT_PARTIAL, EXIT_VALIDATION_OR_DIFF,
};
use crate::{family_map, ir, paths, pipe, update};
use bimmux_rpc::guards::load_guards_config;
use serde_json::{json, Map, Value};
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

pub fn run_ping(cli: &Cli, json_mode: bool) -> Result<u8, CliError> {
    let target = pipe::resolve_target(cli.target.as_deref())?;
    let resp = pipe::call_pipe(&target.meta.pipe_name, "ping", json!({}), 2000).map_err(pipe_err)?;
    output_rpc(&resp, json_mode, "ping")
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

pub fn run_doctor(json_mode: bool) -> Result<u8, CliError> {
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
    let live_count = targets.iter().filter(|t| t.alive).count();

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
        "update": update_status,
        "skills": skills,
        "binaries": bin_report.binaries,
        "version_warnings": bin_report.warnings,
        "applied_pending_revit_years": Vec::<String>::new(),
        "pending_revit_years": pending_years,
        "revit_versions": versions,
        "live_daemons": live_count,
        "targets": targets,
        "python_available": py_ok,
        "rhino3dm_available": rhino3dm_ok,
        "rhinocode_exe": rhinocode_exe.as_ref().map(|p| p.to_string_lossy().to_string()),
        "rhinocode_live_instances": rhinocode_live_count,
        "guards": guards_cfg
    });

    if json_mode {
        println!("{}", serde_json::to_string(&report).unwrap());
    } else {
        println!("bimmux doctor (v{})", update::CURRENT_VERSION);
        for v in report["revit_versions"].as_array().unwrap() {
            let pending_tag = if v["dll_update_pending"].as_bool() == Some(true) {
                " [update pending restart]"
            } else {
                ""
            };
            println!(
                "  Revit {} : exe={} manifest={} dll={}{}",
                v["year"].as_str().unwrap(),
                v["revit_installed"],
                v["manifest_installed"],
                v["dll_installed"],
                pending_tag
            );
        }
        println!("  Live daemons : {}", live_count);
        println!("  Python       : {} (rhino3dm={})", py_ok, rhino3dm_ok);
        println!(
            "  RhinoCode    : {} (live instances={})",
            rhinocode_exe
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| "not found".into()),
            rhinocode_live_count
        );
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

#[allow(clippy::too_many_arguments)]
pub fn run_plan(
    cli: &Cli,
    input: Option<&Path>,
    prune: bool,
    fallback_types: bool,
    detailed_exitcode: bool,
    maps: &[PathBuf],
    no_auto_map: bool,
    json_mode: bool,
) -> Result<u8, CliError> {
    let mut loaded = ir::load_ir(input)?;
    let hint_dir = if loaded.base_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&loaded.base_dir))
    };
    let resolved_map =
        family_map::resolve_family_map_cascade(maps, hint_dir.as_deref(), no_auto_map)?;
    if !resolved_map.is_empty() && loaded.doc.get("family_definitions").is_some() {
        family_map::apply_family_map_to_ir(&mut loaded.doc, &resolved_map);
        ir::validate_and_enrich_ir(&mut loaded.doc)?;
    }
    let target = pipe::resolve_target(cli.target.as_deref())?;
    let ir_ver_warn = update::check_ir_source_version(
        &loaded.doc,
        update::CURRENT_VERSION,
        target.meta.daemon_version.as_deref(),
    );
    let mut base_params = Map::new();
    base_params.insert("prune".into(), Value::Bool(prune));
    base_params.insert("fallback_types".into(), Value::Bool(fallback_types));
    base_params.insert(
        "expected_doc".into(),
        Value::String(cli.doc.as_deref().unwrap_or("").to_string()),
    );
    let mut resp = call_plan(&target.meta.pipe_name, &loaded.doc, base_params, 35000)?;
    if let Some(ref w) = ir_ver_warn {
        update::attach_ir_version_warning(&mut resp, w);
    }
    let res = &resp["result"];
    if json_mode {
        println!("{}", serde_json::to_string(&resp).unwrap());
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
    json_mode: bool,
) -> Result<u8, CliError> {
    let effective_timeout_ms = timeout_ms.max(1000);
    let mut loaded = ir::load_ir(input)?;
    let hint_dir = if loaded.base_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&loaded.base_dir))
    };
    let resolved_map =
        family_map::resolve_family_map_cascade(maps, hint_dir.as_deref(), no_auto_map)?;
    if !resolved_map.is_empty() && loaded.doc.get("family_definitions").is_some() {
        family_map::apply_family_map_to_ir(&mut loaded.doc, &resolved_map);
        ir::validate_and_enrich_ir(&mut loaded.doc)?;
    }
    let target = pipe::resolve_target(cli.target.as_deref())?;
    let ir_ver_warn = update::check_ir_source_version(
        &loaded.doc,
        update::CURRENT_VERSION,
        target.meta.daemon_version.as_deref(),
    );
    let mut base_params = Map::new();
    base_params.insert("prune".into(), Value::Bool(prune));
    base_params.insert("fallback_types".into(), Value::Bool(fallback_types));
    base_params.insert("apply_annotations".into(), Value::Bool(!no_annotations));
    base_params.insert("apply_colors".into(), Value::Bool(colors));
    base_params.insert("base_dir".into(), Value::String(loaded.base_dir));
    base_params.insert(
        "expected_doc".into(),
        Value::String(cli.doc.as_deref().unwrap_or("").to_string()),
    );
    let mut resp = apply_batches::call_apply(
        &target.meta.pipe_name,
        &loaded.doc,
        base_params,
        effective_timeout_ms,
        batch_seconds,
        |done, total| {
            if !json_mode {
                eprintln!("Applied part: {}/{} elements are in the model...", done, total);
            }
        },
    )?;
    if let Some(ref w) = ir_ver_warn {
        update::attach_ir_version_warning(&mut resp, w);
    }
    let res = &resp["result"];
    if json_mode {
        println!("{}", serde_json::to_string(&resp).unwrap());
    } else {
        print_apply_human(
            res,
            &resp["warnings"],
            resp["latency_ms"].as_f64().unwrap_or(0.0),
        );
    }

    let failed = res["summary"]["failed"].as_u64().unwrap_or(0);
    let fallback_used = res["results"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .any(|r| r["used_mesh_fallback"].as_bool() == Some(true))
        })
        .unwrap_or(false);

    if failed > 0 || (strict && fallback_used) {
        return Ok(EXIT_PARTIAL);
    }
    Ok(EXIT_OK)
}

pub fn run_capture(cli: &Cli, c: &CaptureArgs, json_mode: bool) -> Result<u8, CliError> {
    let target = pipe::resolve_target(cli.target.as_deref())?;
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
    if let Some(ml) = res["missing_levels"].as_array() {
        if !ml.is_empty() {
            println!("  ! Missing levels: {:?}", ml);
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
}
