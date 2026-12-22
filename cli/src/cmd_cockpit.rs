//! Launch `bimmux-cockpit` or hand off a model file / stdin IR stream into an already-running
//! Cockpit desktop window via its local API (`%LOCALAPPDATA%\bimmux\cockpit\instance.json`).

use crate::cli_args::CockpitArgs;
use crate::errors::CliError;
use crate::plugin;
use bimmux_ir::errors::now_ms;
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn cockpit_instance_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    base.join("bimmux").join("cockpit").join("instance.json")
}

/// Send an HTTP POST JSON request to a live local Cockpit desktop instance (`instance.json`).
fn post_to_running_cockpit(api_path: &str, payload: &Value) -> Option<(u16, u16, String)> {
    let raw = fs::read_to_string(cockpit_instance_path()).ok()?;
    let info: Value = serde_json::from_str(&raw).ok()?;
    let port = info.get("port")?.as_u64()? as u16;
    let token = info.get("token").and_then(Value::as_str).unwrap_or("");
    if port == 0 {
        return None;
    }

    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(300)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let body = serde_json::to_string(payload).ok()?;

    let mut req = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        api_path,
        port,
        body.len()
    );
    if !token.is_empty() {
        req.push_str(&format!("X-Bimmux-Token: {}\r\n", token));
    }
    req.push_str("\r\n");
    req.push_str(&body);

    stream.write_all(req.as_bytes()).ok()?;
    stream.flush().ok()?;

    let mut resp = Vec::new();
    let _ = stream.read_to_end(&mut resp);
    let text = String::from_utf8_lossy(&resp);
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())?;
    let resp_body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.trim().to_string())
        .unwrap_or_default();
    Some((port, status, resp_body))
}

/// Try opening `abs_path` as a new tab in a live local Cockpit desktop instance via HTTP POST.
fn try_open_in_running_cockpit(abs_path: &Path, watch: bool) -> Option<(u16, String)> {
    let payload = json!({
        "path": abs_path.to_string_lossy(),
        "watch": watch,
    });
    let (port, status, resp_body) = post_to_running_cockpit("/api/projects/open", &payload)?;
    if status == 200 || status == 201 {
        Some((port, resp_body))
    } else {
        None
    }
}

fn run_cockpit_reload(path_arg: Option<&str>, json_mode: bool) -> Result<u8, CliError> {
    let resolved_path = match path_arg {
        Some(raw) => {
            let p = PathBuf::from(raw);
            let abs = if p.exists() {
                fs::canonicalize(&p).unwrap_or(p)
            } else {
                p
            };
            Some(abs.to_string_lossy().to_string())
        }
        None => None,
    };

    let payload = json!({ "path": resolved_path });
    let Some((port, status, resp_body)) =
        post_to_running_cockpit("/api/projects/reload-dashboard", &payload)
    else {
        return Err(CliError::new(
            3,
            "COCKPIT_NOT_RUNNING",
            "No running local bimmux Cockpit instance found to reload.",
        )
        .with_hint(
            "Launch Cockpit first (`bimmux cockpit <model>`), or compute metrics offline with `bimmux metrics <model> --json`.",
        ));
    };

    let parsed = serde_json::from_str::<Value>(&resp_body).unwrap_or(Value::Null);
    if status != 200 || parsed.get("ok").and_then(Value::as_bool) != Some(true) {
        let msg = parsed
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("Failed to reload Cockpit dashboard.");
        return Err(CliError::new(2, "COCKPIT_RELOAD_FAILED", msg.to_string()));
    }

    if json_mode {
        println!(
            "{}",
            json!({
                "ok": true,
                "action": "reloaded_cockpit_dashboard",
                "port": port,
                "reloaded": parsed.get("reloaded").cloned().unwrap_or(json!([])),
            })
        );
    } else {
        let items = parsed
            .get("reloaded")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        println!(
            "Reloaded dashboard in bimmux Cockpit (127.0.0.1:{}): {} project(s)",
            port,
            items.len()
        );
        for item in items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("project");
            if let Some(err) = item.get("metrics_error").and_then(Value::as_str) {
                println!("  [{}] ERROR: {}", name, err);
            } else if let Some(metrics) = item
                .get("metrics")
                .and_then(|m| m.get("metrics"))
                .and_then(Value::as_array)
            {
                println!("  [{}] {} metrics computed", name, metrics.len());
                for m in metrics {
                    let id = m.get("id").and_then(Value::as_str).unwrap_or("");
                    let label = m.get("label").and_then(Value::as_str).unwrap_or(id);
                    let unit = m.get("unit").and_then(Value::as_str).unwrap_or("");
                    match m.get("value").and_then(Value::as_f64) {
                        Some(v) => println!("    - {} ({}): {:.2} {}", label, id, v, unit),
                        None => println!("    - {} ({}): unavailable", label, id),
                    }
                }
            }
        }
    }
    Ok(0)
}

fn materialize_input_path(input: &str) -> Result<PathBuf, CliError> {
    if input == "-" {
        let mut raw = String::new();
        io::stdin()
            .read_to_string(&mut raw)
            .map_err(|e| CliError::new(1, "INPUT_ERROR", format!("Failed reading stdin: {}", e)))?;
        let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
            CliError::new(
                2,
                "INVALID_JSON",
                format!("Stdin must be valid Scene/BIM IR JSON: {}", e),
            )
        })?;
        if !parsed.is_object() {
            return Err(CliError::new(
                2,
                "INVALID_JSON",
                "Stdin Scene/BIM IR must be a JSON object.",
            ));
        }
        let dir = std::env::temp_dir().join("bimmux_cockpit_pipes");
        fs::create_dir_all(&dir)
            .map_err(|e| CliError::new(1, "IO_ERROR", e.to_string()))?;
        let path = dir.join(format!("pipe_{}_{}.ir.json", std::process::id(), now_ms()));
        fs::write(&path, raw)
            .map_err(|e| CliError::new(1, "IO_ERROR", e.to_string()))?;
        return Ok(path);
    }

    let p = PathBuf::from(input);
    if !p.exists() {
        return Err(CliError::new(
            2,
            "INPUT_NOT_FOUND",
            format!("Input path does not exist: {}", p.display()),
        ));
    }
    Ok(fs::canonicalize(&p).unwrap_or(p))
}

pub fn run_cockpit(args: &CockpitArgs, json_mode: bool) -> Result<u8, CliError> {
    // Support both `bimmux cockpit --reload [path]` and `bimmux cockpit reload`
    if args.reload {
        return run_cockpit_reload(args.input.as_deref(), json_mode);
    }
    if args
        .input
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case("reload") && !Path::new(s).exists())
        .unwrap_or(false)
    {
        return run_cockpit_reload(None, json_mode);
    }

    let resolved_input = match args.input.as_deref() {
        Some(s) => Some(materialize_input_path(s)?),
        None => None,
    };

    // Fast path: if opening a file in interactive desktop mode and Cockpit is already running,
    // push it straight into a live tab without spawning a second window.
    if !args.headless && !args.lan {
        if let Some(ref p) = resolved_input {
            if let Some((port, resp)) = try_open_in_running_cockpit(p, args.watch) {
                if json_mode {
                    let parsed = serde_json::from_str::<Value>(&resp).unwrap_or(Value::Null);
                    println!(
                        "{}",
                        json!({
                            "ok": true,
                            "action": "opened_in_running_cockpit",
                            "port": port,
                            "path": p.to_string_lossy(),
                            "project": parsed,
                        })
                    );
                } else {
                    println!(
                        "Opened in running bimmux Cockpit (127.0.0.1:{}): {}",
                        port,
                        p.display()
                    );
                }
                return Ok(0);
            }
        }
    }

    let Some(cockpit_exe) = plugin::find_external_plugin("cockpit") else {
        return Err(CliError::new(
            2,
            "COCKPIT_NOT_FOUND",
            "bimmux-cockpit executable not found in bimmux bin directory or PATH.",
        )
        .with_hint(
            "Install or build 'bimmux-cockpit' (`cargo build --release -p bimmux-cockpit --features custom-protocol`).",
        ));
    };

    let mut cmd = Command::new(&cockpit_exe);
    if args.headless {
        cmd.arg("--headless");
    }
    if args.lan {
        cmd.arg("--lan");
    }
    if let Some(port) = args.port {
        cmd.args(["--port", &port.to_string()]);
    }
    if let Some(ref tok) = args.token {
        cmd.args(["--token", tok]);
    }
    if args.no_token {
        cmd.arg("--no-token");
    }
    if args.watch {
        cmd.arg("--watch");
    }
    if let Some(ref p) = resolved_input {
        if args.headless || args.lan {
            cmd.args(["--project", &p.to_string_lossy()]);
        } else {
            cmd.args(["--open", &p.to_string_lossy()]);
        }
    }

    if args.headless || args.lan {
        let status = cmd
            .status()
            .map_err(|e| CliError::new(1, "LAUNCH_ERROR", format!("Failed running bimmux-cockpit: {}", e)))?;
        return Ok(status.code().unwrap_or(1) as u8);
    }

    cmd.spawn()
        .map_err(|e| CliError::new(1, "LAUNCH_ERROR", format!("Failed launching bimmux-cockpit: {}", e)))?;

    if json_mode {
        println!(
            "{}",
            json!({
                "ok": true,
                "action": "launched_cockpit",
                "binary": cockpit_exe.to_string_lossy(),
                "path": resolved_input.as_ref().map(|p| p.to_string_lossy().to_string()),
            })
        );
    } else if let Some(ref p) = resolved_input {
        println!("Launched bimmux Cockpit with {}", p.display());
    } else {
        println!("Launched bimmux Cockpit.");
    }
    Ok(0)
}
