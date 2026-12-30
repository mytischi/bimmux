//! Native Rust `bimmux audit` UNIX filter command (`standard` & `bim-ready` profiles).

use crate::cli_args::AuditArgs;
use crate::errors::CliError;
use bimmux_audit::{audit_scene_with_config, AuditConfig, VALID_PROFILES};
use serde_json::Value;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

fn read_json_input(input: Option<&Path>) -> Result<Value, CliError> {
    let raw = match input {
        Some(p) if p.as_os_str() != "-" => fs::read_to_string(p).map_err(|e| {
            CliError::new(
                1,
                "INPUT_ERROR",
                format!("Failed reading '{}': {}", p.display(), e),
            )
        })?,
        _ => {
            let mut s = String::new();
            io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| CliError::new(1, "INPUT_ERROR", format!("Failed reading stdin: {}", e)))?;
            s
        }
    };
    serde_json::from_str(&raw)
        .map_err(|e| CliError::new(1, "INVALID_JSON", format!("Invalid Scene/BIM IR JSON: {}", e)))
}

fn write_json_output(doc: &Value, out: Option<&Path>) -> Result<(), CliError> {
    if let Some(p) = out {
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| CliError::new(1, "IO_ERROR", e.to_string()))?;
            }
        }
        let pretty = serde_json::to_string_pretty(doc)
            .map_err(|e| CliError::new(1, "SERIALIZE_ERROR", e.to_string()))?;
        fs::write(p, format!("{}\n", pretty))
            .map_err(|e| CliError::new(1, "IO_ERROR", e.to_string()))?;
    } else {
        let compact = serde_json::to_string(doc)
            .map_err(|e| CliError::new(1, "SERIALIZE_ERROR", e.to_string()))?;
        let stdout = io::stdout();
        let mut lock = stdout.lock();
        let _ = writeln!(lock, "{}", compact);
        let _ = lock.flush();
    }
    Ok(())
}

pub fn run_audit(args: &AuditArgs) -> Result<u8, CliError> {
    if !VALID_PROFILES.contains(&args.profile.as_str()) {
        return Err(CliError::new(
            2,
            "INVALID_ARGUMENT",
            format!(
                "Unsupported profile '{}'; expected one of {:?}.",
                args.profile, VALID_PROFILES
            ),
        ));
    }
    if !matches!(args.fail_on.as_str(), "none" | "fail" | "warn") {
        return Err(CliError::new(
            2,
            "INVALID_ARGUMENT",
            format!(
                "Invalid --fail-on '{}'; expected 'none', 'fail', or 'warn'.",
                args.fail_on
            ),
        ));
    }

    if !args.level_tolerance_mm.is_finite() || args.level_tolerance_mm < 0.0 {
        return Err(CliError::new(
            2,
            "INVALID_ARGUMENT",
            format!(
                "Invalid --level-tolerance-mm '{}'; expected a finite value >= 0.",
                args.level_tolerance_mm
            ),
        ));
    }

    let mut doc = read_json_input(args.input.as_deref())?;
    let prev_doc = match &args.prev {
        Some(p) => Some(read_json_input(Some(p.as_path()))?),
        None => None,
    };

    let config = AuditConfig {
        level_tolerance_mm: args.level_tolerance_mm,
    };
    let report = audit_scene_with_config(&mut doc, prev_doc.as_ref(), &args.profile, &config)
        .map_err(|msg| CliError::new(2, "AUDIT_ERROR", msg))?;

    if let Some(ref rep_path) = args.report {
        if let Some(parent) = rep_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| CliError::new(1, "IO_ERROR", e.to_string()))?;
            }
        }
        let rep_pretty = serde_json::to_string_pretty(&report)
            .map_err(|e| CliError::new(1, "SERIALIZE_ERROR", e.to_string()))?;
        fs::write(rep_path, format!("{}\n", rep_pretty))
            .map_err(|e| CliError::new(1, "IO_ERROR", e.to_string()))?;
    }

    let s = &report["summary"];
    let fails = s["fail"].as_u64().unwrap_or(0);
    let warns = s["warn"].as_u64().unwrap_or(0);
    eprintln!(
        "[bimmux-audit] profile={} checked={} fail={} warn={} codes={} walls={}m area={}m2",
        args.profile,
        s["elements_checked"].as_u64().unwrap_or(0),
        fails,
        warns,
        s["by_code"],
        s["total_wall_length_m"],
        s["total_floor_area_m2"]
    );
    if let Some(defects) = report.get("defects").and_then(Value::as_array) {
        for d in defects {
            let status = d["status"].as_str().unwrap_or("info").to_ascii_uppercase();
            let code = d["code"].as_str().unwrap_or("");
            let message = d["message"].as_str().unwrap_or("");
            if let Some(cnt) = d.get("count").and_then(Value::as_u64).filter(|&c| c > 1) {
                eprintln!("  [{}] {} (x{}): {}", status, code, cnt, message);
            } else {
                eprintln!(
                    "  [{}] {} ({} @ {}): {}",
                    status,
                    code,
                    d["sync_key"].as_str().unwrap_or(""),
                    d["path"].as_str().unwrap_or(""),
                    message
                );
            }
        }
    }

    if args.report_only {
        let rep_out = serde_json::to_string(&report)
            .map_err(|e| CliError::new(1, "SERIALIZE_ERROR", e.to_string()))?;
        println!("{}", rep_out);
    } else {
        write_json_output(&doc, args.out.as_deref())?;
    }

    if args.fail_on == "fail" && fails > 0 {
        return Ok(2);
    }
    if args.fail_on == "warn" && (fails > 0 || warns > 0) {
        return Ok(2);
    }
    Ok(0)
}
