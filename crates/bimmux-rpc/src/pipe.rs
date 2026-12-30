use bimmux_ir::errors::{CliError, EXIT_UNREACHABLE, EXIT_VALIDATION_OR_DIFF};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceMeta {
    pub schema_version: Option<String>,
    #[serde(default)]
    pub protocol_version: Option<u64>,
    pub pid: u32,
    pub pipe_name: String,
    pub daemon_version: Option<String>,
    pub target_framework: Option<String>,
    pub revit_version: Option<String>,
    pub revit_build: Option<String>,
    pub revit_name: Option<String>,
    pub started_at: Option<String>,
    pub initialized: Option<bool>,
    pub active_document: Option<String>,
    pub open_documents: Option<Vec<String>>,
    pub open_documents_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveTarget {
    pub meta: InstanceMeta,
    pub alive: bool,
    pub ping_ms: Option<f64>,
    pub live_initialized: Option<bool>,
    pub live_active_document: Option<String>,
    pub live_protocol_version: Option<u64>,
}

pub fn instances_dir() -> Result<PathBuf, String> {
    let local_app_data = std::env::var("LOCALAPPDATA")
        .map_err(|_| "LOCALAPPDATA environment variable is not set.".to_string())?;
    Ok(PathBuf::from(local_app_data).join("bimmux").join("instances"))
}

pub fn discover_instances() -> Result<Vec<InstanceMeta>, String> {
    let dir = instances_dir()?;
    if !dir.exists() {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    let entries = fs::read_dir(&dir)
        .map_err(|e| format!("Failed reading '{}': {}", dir.display(), e))?;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(meta) = serde_json::from_str::<InstanceMeta>(&raw) {
                out.push(meta);
            }
        }
    }

    out.sort_by_key(|m| m.pid);
    Ok(out)
}

pub fn probe_targets() -> Result<Vec<LiveTarget>, String> {
    let metas = discover_instances()?;
    let mut targets = Vec::with_capacity(metas.len());

    for meta in metas {
        let started = Instant::now();
        match call_pipe(&meta.pipe_name, "ping", json!({}), 600) {
            Ok(resp) => {
                let rtt = (started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
                let res = resp.get("result");
                let init = res.and_then(|r| r.get("initialized")).and_then(Value::as_bool);
                let active_doc = res
                    .and_then(|r| r.get("active_document"))
                    .and_then(Value::as_str)
                    .map(|s| s.to_string());
                let live_protocol_version = res
                    .and_then(|r| r.get("protocol_version"))
                    .and_then(Value::as_u64);
                targets.push(LiveTarget {
                    meta,
                    alive: true,
                    ping_ms: Some(rtt),
                    live_initialized: init,
                    live_active_document: active_doc,
                    live_protocol_version,
                });
            }
            Err(_) => {
                targets.push(LiveTarget {
                    meta,
                    alive: false,
                    ping_ms: None,
                    live_initialized: None,
                    live_active_document: None,
                    live_protocol_version: None,
                });
            }
        }
    }

    Ok(targets)
}

pub fn resolve_target(selector: Option<&str>) -> Result<LiveTarget, CliError> {
    let targets: Vec<LiveTarget> = probe_targets()
        .map_err(|e| CliError::unreachable("DISCOVERY_ERROR", e, "Check %LOCALAPPDATA%\\bimmux\\instances permissions."))?
        .into_iter()
        .filter(|t| t.alive)
        .collect();

    select_target(&targets, selector)
}

pub fn select_target(targets: &[LiveTarget], selector: Option<&str>) -> Result<LiveTarget, CliError> {
    if targets.is_empty() {
        return Err(CliError::unreachable(
            "DAEMON_UNREACHABLE",
            "No live Bimmux Revit Daemon found.",
            "Run 'bimmux up --revit 2024' (or start Revit with the Bimmux add-in installed), then verify with 'bimmux targets'.",
        ));
    }

    let targets_summary = || -> Value {
        Value::Array(
            targets
                .iter()
                .map(|t| {
                    json!({
                        "pid": t.meta.pid,
                        "revit_version": t.meta.revit_version,
                        "active_document": t.live_active_document
                    })
                })
                .collect(),
        )
    };

    match selector {
        None => {
            if targets.len() > 1 {
                return Err(CliError::new(
                    EXIT_VALIDATION_OR_DIFF,
                    "AMBIGUOUS_TARGET",
                    format!(
                        "Multiple live Revit instances ({}) are running and no --target was specified.",
                        targets.len()
                    ),
                )
                .with_hint("Pass --target <year|pid> (e.g. '--target 2024' or '--target pid:12345') and optionally --doc <name>.")
                .with_context(json!({ "targets": targets_summary() })));
            }
            Ok(targets[0].clone())
        }
        Some(sel) => {
            let trimmed = sel.trim();
            if let Some(pid_str) = trimmed.strip_prefix("pid:") {
                let pid: u32 = pid_str.parse().map_err(|_| {
                    CliError::validation(
                        "INVALID_TARGET",
                        format!("Invalid target PID '{}'.", trimmed),
                        "Pass '--target pid:<numeric_pid>' (check PIDs via 'bimmux targets').",
                        None,
                    )
                })?;
                return targets
                    .iter()
                    .find(|t| t.meta.pid == pid)
                    .cloned()
                    .ok_or_else(|| {
                        CliError::new(EXIT_UNREACHABLE, "TARGET_NOT_FOUND", format!("No live Revit daemon with PID {}.", pid))
                            .with_hint("Run 'bimmux targets' to list running Revit PIDs.")
                            .with_retryable(true)
                            .with_context(json!({ "requested": trimmed, "targets": targets_summary() }))
                    });
            }
            if let Ok(pid) = trimmed.parse::<u32>() {
                if let Some(by_pid) = targets.iter().find(|t| t.meta.pid == pid) {
                    return Ok(by_pid.clone());
                }
            }
            let ver = trimmed.strip_prefix("revit:").unwrap_or(trimmed);
            let matches: Vec<&LiveTarget> = targets
                .iter()
                .filter(|t| t.meta.revit_version.as_deref() == Some(ver))
                .collect();
            if matches.len() > 1 {
                return Err(CliError::new(
                    EXIT_VALIDATION_OR_DIFF,
                    "AMBIGUOUS_TARGET",
                    format!("Multiple live Revit {} instances are running.", ver),
                )
                .with_hint("Disambiguate with '--target pid:<n>' from 'bimmux targets'.")
                .with_context(json!({ "targets": targets_summary() })));
            }
            matches.into_iter().next().cloned().ok_or_else(|| {
                CliError::new(
                    EXIT_UNREACHABLE,
                    "TARGET_NOT_FOUND",
                    format!("No live Revit daemon matching target '{}'.", trimmed),
                )
                .with_hint(format!(
                    "Start Revit {} via 'bimmux up --revit {}' or pick one of the live targets.",
                    ver, ver
                ))
                .with_retryable(true)
                .with_context(json!({ "requested": trimmed, "targets": targets_summary() }))
            })
        }
    }
}

pub fn call_pipe(
    pipe_name: &str,
    method: &str,
    params: Value,
    connect_timeout_ms: u64,
) -> Result<Value, String> {
    let pipe_path = format!(r"\\.\pipe\{}", pipe_name);
    let deadline = Instant::now() + Duration::from_millis(connect_timeout_ms);

    let mut pipe = loop {
        match OpenOptions::new().read(true).write(true).open(&pipe_path) {
            Ok(f) => break f,
            Err(e) => {
                // ERROR_PIPE_BUSY = 231 on Windows
                let is_busy = e.raw_os_error() == Some(231);
                if is_busy && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(25));
                    continue;
                }
                return Err(format!("Failed connecting to '{}': {}", pipe_path, e));
            }
        }
    };

    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let req = json!({
        "id": format!("cli-{}-{}", std::process::id(), ts_ms),
        "method": method,
        "params": params
    });
    let mut line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    line.push('\n');

    pipe.write_all(line.as_bytes())
        .map_err(|e| format!("Failed writing RPC request: {}", e))?;
    pipe.flush()
        .map_err(|e| format!("Failed flushing RPC request: {}", e))?;

    let mut reader = BufReader::new(pipe);
    let mut resp_line = String::new();
    let n = reader
        .read_line(&mut resp_line)
        .map_err(|e| format!("Failed reading RPC response: {}", e))?;

    if n == 0 {
        return Err("Daemon closed Named Pipe without a response.".to_string());
    }

    serde_json::from_str(&resp_line)
        .map_err(|e| format!("Malformed JSON response from daemon: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_target(pid: u32, ver: &str, doc: &str) -> LiveTarget {
        LiveTarget {
            meta: InstanceMeta {
                schema_version: Some("0.1".into()),
                protocol_version: Some(u64::from(crate::PROTOCOL_VERSION)),
                pid,
                pipe_name: format!("bimmux-revit-{}", pid),
                daemon_version: Some("0.1.0".into()),
                target_framework: Some("net48".into()),
                revit_version: Some(ver.into()),
                revit_build: None,
                revit_name: None,
                started_at: None,
                initialized: Some(true),
                active_document: Some(doc.into()),
                open_documents: None,
                open_documents_count: Some(1),
            },
            alive: true,
            ping_ms: Some(0.5),
            live_initialized: Some(true),
            live_active_document: Some(doc.into()),
            live_protocol_version: Some(u64::from(crate::PROTOCOL_VERSION)),
        }
    }

    #[test]
    fn rejects_ambiguous_target_when_multiple_revits_running() {
        let targets = vec![
            fake_target(1001, "2024", "test_box"),
            fake_target(2002, "2026", "TOWER_A_PROD"),
        ];
        let err = select_target(&targets, None).expect_err("should reject ambiguous target");
        assert_eq!(err.code, "AMBIGUOUS_TARGET");
        assert!(!err.retryable);
        assert!(err.hint.is_some());
        assert_eq!(err.context.as_ref().unwrap()["targets"].as_array().unwrap().len(), 2);

        // Explicit --target 2024 still resolves cleanly
        let ok = select_target(&targets, Some("2024")).expect("explicit 2024 should resolve");
        assert_eq!(ok.meta.pid, 1001);
    }

    #[test]
    fn instance_meta_deserializes_with_and_without_protocol_version() {
        let with_proto: InstanceMeta = serde_json::from_str(
            r#"{"schema_version":"0.1","protocol_version":1,"pid":1234,"pipe_name":"bimmux-revit-1234"}"#,
        )
        .expect("deserialize with protocol_version");
        assert_eq!(with_proto.protocol_version, Some(1));

        let legacy: InstanceMeta = serde_json::from_str(
            r#"{"schema_version":"0.1","pid":1234,"pipe_name":"bimmux-revit-1234"}"#,
        )
        .expect("deserialize legacy without protocol_version");
        assert_eq!(legacy.protocol_version, None);
    }
}
