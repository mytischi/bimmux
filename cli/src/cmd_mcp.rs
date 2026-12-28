//! Native Rust stdio MCP facade (`bimmux mcp`) replacing `mcp/bimmux_mcp.py`.
//!
//! Exposes 4 compact tools without pushing raw geometry arrays through LLM context:
//!   1. `bimmux_status`  — doctor + live targets + recent error logs in one call
//!   2. `bimmux_sync`    — plan or apply an on-disk IR file or direct producer CLI command
//!   3. `bimmux_inspect` — run `bimmux-audit`, `bimmux-inspect`, or native Revit `bimmux capture`
//!   4. `bimmux_export`  — ProSheets-class read-only batch PDF/DWG/PNG/CSV/IFC/NWC export
//!
//! Protocol: MCP stdio JSON-RPC 2.0 (newline-delimited JSON per MCP 2024-11-05).

use crate::cmd_sync::{enforce_guards_preflight, enforce_project_write_mode};
use crate::errors::{now_ms, CliError};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const PROTOCOL_VERSION: &str = "2024-11-05";

const FORBIDDEN_SHELL_PATTERNS: &[&str] = &[
    "&&", "||", ";", "|", ">", "<", "`", "$(", "\n", "\r", "\0",
];

fn server_info() -> Value {
    json!({
        "name": "bimmux-mcp",
        "version": env!("CARGO_PKG_VERSION"),
    })
}

fn tools_schema() -> Value {
    json!([
        {
            "name": "bimmux_status",
            "description": "Inspect live Revit targets, bimmux doctor diagnostics, read-only guards, and recent audit error logs in one compact call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "error_tail": {
                        "type": "integer",
                        "default": 5,
                        "description": "Number of recent error log entries to include."
                    }
                }
            }
        },
        {
            "name": "bimmux_sync",
            "description": "Run `bimmux plan` or `bimmux apply` against Revit using an on-disk Scene/BIM IR file OR a direct producer CLI command (keeps raw geometry out-of-band). `apply` requires `doc` and is blocked unless the workspace `.bimmux/project.yaml` allows it (`target.mode: writable`).",
            "inputSchema": {
                "type": "object",
                "required": ["mode"],
                "if": { "required": ["mode"], "properties": { "mode": { "const": "apply" } } },
                "then": { "required": ["doc"] },
                "properties": {
                    "mode": { "type": "string", "enum": ["plan", "apply"] },
                    "ir_path": { "type": "string", "description": "Path to an existing Scene/BIM IR JSON file on disk." },
                    "producer_cmd": { "type": "string", "description": "Direct producer CLI command emitting Scene/BIM IR JSON on stdout (no shell operators; e.g. `python gen.py` or `bimmux-rhino read a.3dm`)." },
                    "target": { "type": "string", "description": "Revit target selector (e.g. '2024', '2026', 'pid:12345')." },
                    "doc": { "type": "string", "description": "Active Revit document substring/wildcard (--doc safety guard). Required when mode is 'apply'." },
                    "only": { "type": "array", "items": { "type": "string", "minLength": 1 }, "minItems": 1, "description": "Sync only elements whose sync_key matches these masks, plus their dependencies (bimmux --only, e.g. 'wall/*')." },
                    "prune": { "type": "boolean", "default": false },
                    "fallback_types": { "type": "boolean", "default": false },
                    "colors": { "type": "boolean", "default": false },
                    "shared_params": { "type": "string", "description": "Path to a Revit shared parameter file (.txt) used to bind missing parameters." }
                }
            }
        },
        {
            "name": "bimmux_inspect",
            "description": "Self-verify 3D geometry via native `bimmux audit`, offline headless `bimmux render` PNG, optional 6-view `bimmux-inspect`, or native Revit `bimmux capture` PNG.",
            "inputSchema": {
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": { "type": "string", "enum": ["audit", "render", "inspect_6view", "revit_capture"] },
                    "ir_path": { "type": "string", "description": "Scene/BIM IR file path (required for audit / render / inspect_6view)." },
                    "prev_ir_path": { "type": "string", "description": "Optional previous IR file path for geometric/visual diff." },
                    "out_png": { "type": "string", "description": "Output PNG file path (for render, inspect_6view, or revit_capture)." },
                    "target": { "type": "string", "description": "Revit target (for revit_capture)." },
                    "doc": { "type": "string", "description": "Required Revit --doc (for revit_capture)." },
                    "view": { "type": "string", "default": "iso3d", "description": "Camera view preset (iso/plan/top/front for render; iso3d/top/front/active/named for revit_capture)." },
                    "sync_keys": { "type": "array", "items": { "type": "string" }, "description": "Optional sync_keys to frame with SectionBox (revit_capture)." }
                }
            }
        },
        {
            "name": "bimmux_export",
            "description": "ProSheets-class read-only-safe batch documentation export from Revit (PDF, DWG, PNG, CSV, IFC, NWC, ZIP).",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "plan", "run"] },
                    "target": { "type": "string" },
                    "doc": { "type": "string" },
                    "profile_path": { "type": "string", "description": "Optional YAML/JSON export profile path." },
                    "out_dir": { "type": "string", "description": "Output directory (required for plan/run unless set in profile)." },
                    "formats": { "type": "string", "description": "Comma-separated formats: pdf,dwg,png,csv,ifc,nwc." },
                    "kind": { "type": "string", "enum": ["sheets", "views", "schedules", "all"] },
                    "combine": { "type": "boolean", "default": false },
                    "zip": { "type": "boolean", "default": false }
                }
            }
        }
    ])
}

fn split_quoted_tokens(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quote: Option<char> = None;
    let mut has_token = false;

    for ch in input.chars() {
        match in_quote {
            Some(q) => {
                if ch == q {
                    in_quote = None;
                } else {
                    cur.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    in_quote = Some(ch);
                    has_token = true;
                } else if ch.is_whitespace() {
                    if has_token {
                        tokens.push(std::mem::take(&mut cur));
                        has_token = false;
                    }
                } else {
                    cur.push(ch);
                    has_token = true;
                }
            }
        }
    }

    if let Some(q) = in_quote {
        return Err(format!("Unclosed quote '{}' in producer_cmd", q));
    }
    if has_token {
        tokens.push(cur);
    }
    Ok(tokens)
}

fn resolve_executable(program: &str) -> Option<PathBuf> {
    let p = Path::new(program);
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    // Check sibling install directory next to bimmux.exe first
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let direct = dir.join(program);
            if direct.is_file() {
                return Some(direct);
            }
            #[cfg(windows)]
            for ext in [".exe", ".cmd", ".bat"] {
                let cand = dir.join(format!("{}{}", program, ext));
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    // Search PATH
    if let Some(path_var) = std::env::var_os("PATH") {
        #[cfg(windows)]
        let exts: Vec<String> = std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_string())
            .split(';')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .collect();

        for dir in std::env::split_paths(&path_var) {
            let direct = dir.join(program);
            if direct.is_file() {
                return Some(direct);
            }
            #[cfg(windows)]
            {
                let has_ext = p.extension().is_some();
                if !has_ext {
                    for ext in &exts {
                        let cand = dir.join(format!("{}{}", program, ext));
                        if cand.is_file() {
                            return Some(cand);
                        }
                    }
                }
            }
        }
    }
    None
}

pub fn parse_safe_producer_cmd(prod_cmd: &str) -> Result<Vec<String>, Value> {
    if prod_cmd.trim().is_empty() {
        return Err(json!({
            "ok": false,
            "error": {
                "code": "UNSAFE_PRODUCER_CMD",
                "message": "producer_cmd must be a non-empty command string."
            }
        }));
    }

    for pat in FORBIDDEN_SHELL_PATTERNS {
        if prod_cmd.contains(pat) {
            return Err(json!({
                "ok": false,
                "error": {
                    "code": "UNSAFE_PRODUCER_CMD",
                    "message": format!("Shell operator or metacharacter {:?} is forbidden in producer_cmd; pass a single direct executable and arguments.", pat)
                }
            }));
        }
    }

    let mut argv = split_quoted_tokens(prod_cmd).map_err(|msg| {
        json!({
            "ok": false,
            "error": {
                "code": "UNSAFE_PRODUCER_CMD",
                "message": format!("Failed to parse producer_cmd: {}", msg)
            }
        })
    })?;

    if argv.is_empty() || argv[0].is_empty() {
        return Err(json!({
            "ok": false,
            "error": {
                "code": "UNSAFE_PRODUCER_CMD",
                "message": "producer_cmd parsed to an empty command."
            }
        }));
    }

    if argv.iter().any(|tok| tok == "&") {
        return Err(json!({
            "ok": false,
            "error": {
                "code": "UNSAFE_PRODUCER_CMD",
                "message": "Shell operator '&' is forbidden in producer_cmd; pass a single direct executable and arguments."
            }
        }));
    }

    if let Some(resolved) = resolve_executable(&argv[0]) {
        argv[0] = resolved.to_string_lossy().to_string();
    } else {
        return Err(json!({
            "ok": false,
            "error": {
                "code": "PRODUCER_NOT_FOUND",
                "message": format!("Producer executable not found on PATH: {:?}", argv[0])
            }
        }));
    }

    Ok(argv)
}

fn self_bimmux_exe() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "bimmux".to_string())
}

fn make_subprocess(program: &str) -> Command {
    let resolved = resolve_executable(program)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| program.to_string());
    #[cfg(windows)]
    {
        let lower = resolved.to_ascii_lowercase();
        if lower.ends_with(".cmd") || lower.ends_with(".bat") {
            let mut c = Command::new("cmd.exe");
            c.args(["/C", &resolved]);
            c.creation_flags(CREATE_NO_WINDOW);
            return c;
        }
    }
    let mut c = Command::new(resolved);
    #[cfg(windows)]
    {
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

fn run_cli(cmd: &[String], stdin_text: Option<&str>) -> Result<(i32, Value, String), String> {
    let mut proc = make_subprocess(&cmd[0]);
    proc.args(&cmd[1..])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_text.is_some() {
        proc.stdin(Stdio::piped());
    } else {
        proc.stdin(Stdio::null());
    }
    let mut child = proc
        .spawn()
        .map_err(|e| format!("Failed to spawn '{}': {}", cmd[0], e))?;
    if let Some(text) = stdin_text {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("Failed waiting for '{}': {}", cmd[0], e))?;
    let rc = out.status.code().unwrap_or(1);
    let raw_out = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let parsed = if raw_out.is_empty() {
        json!({})
    } else {
        serde_json::from_str(&raw_out).unwrap_or_else(|_| {
            let snip: String = raw_out.chars().take(2000).collect();
            json!({ "raw_stdout": snip })
        })
    };
    Ok((rc, parsed, stderr))
}

fn invalid_params(message: impl Into<String>) -> Value {
    json!({
        "ok": false,
        "error": { "code": "INVALID_PARAMS", "message": message.into() }
    })
}

fn non_empty_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

struct SyncRequest<'a> {
    mode: &'a str,
    only: Vec<&'a str>,
}

/// Validate `bimmux_sync` arguments and the workspace write mode before anything runs.
fn sync_preflight(args: &Value) -> Result<SyncRequest<'_>, Value> {
    let Some(mode) = args.get("mode").and_then(Value::as_str) else {
        return Err(invalid_params("Missing required 'mode' ('plan' or 'apply')."));
    };
    if mode != "plan" && mode != "apply" {
        return Err(invalid_params(format!(
            "Invalid mode '{}'; expected 'plan' or 'apply'.",
            mode
        )));
    }

    // A malformed `only` must never silently widen the sync to the whole model.
    let only = match args.get("only").filter(|v| !v.is_null()) {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .filter(|items| !items.is_empty())
            .and_then(|items| {
                items
                    .iter()
                    .map(|v| v.as_str().filter(|s| !s.trim().is_empty()))
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| {
                invalid_params(
                    "'only' must be a non-empty array of sync_key masks; omit it to sync everything.",
                )
            })?,
    };

    if mode == "apply" {
        let doc = non_empty_str(args, "doc").ok_or_else(|| {
            invalid_params(
                "'doc' is required when mode is 'apply': pass the active Revit document name or a wildcard.",
            )
        })?;
        // A producer command streams IR over stdin, so only the current directory applies to it.
        let ir_dir = match args.get("producer_cmd").filter(|v| !v.is_null()) {
            Some(_) => None,
            None => non_empty_str(args, "ir_path").and_then(|p| Path::new(p).parent()),
        };
        enforce_project_write_mode(ir_dir, "bimmux_sync apply").map_err(|e| e.to_json_envelope())?;
        enforce_guards_preflight(Some(doc), "bimmux_sync apply").map_err(|e| e.to_json_envelope())?;
    }

    Ok(SyncRequest { mode, only })
}

fn build_sync_command(
    bimmux: String,
    args: &Value,
    request: &SyncRequest<'_>,
    input_arg: String,
) -> Vec<String> {
    let mode = request.mode;
    let mut cmd = vec![bimmux, "--json".into()];
    if let Some(t) = args.get("target").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        cmd.push("--target".into());
        cmd.push(t.into());
    }
    if let Some(d) = args.get("doc").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        cmd.push("--doc".into());
        cmd.push(d.into());
    }
    cmd.push(mode.into());
    cmd.push(input_arg);
    // `--only=<mask>` keeps a mask that starts with '-' from being read as an option.
    cmd.extend(request.only.iter().map(|p| format!("--only={}", p)));
    if args.get("prune").and_then(Value::as_bool) == Some(true) {
        cmd.push("--prune".into());
    }
    if args.get("fallback_types").and_then(Value::as_bool) == Some(true) {
        cmd.push("--fallback-types".into());
    }
    if mode == "apply" && args.get("colors").and_then(Value::as_bool) == Some(true) {
        cmd.push("--colors".into());
    }
    if let Some(sp) = args
        .get("shared_params")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cmd.push("--shared-params".into());
        cmd.push(sp.into());
    }
    cmd
}

pub fn handle_tool(name: &str, args: &Value) -> Value {
    let bimmux = self_bimmux_exe();

    match name {
        "bimmux_status" => {
            let tail = args
                .get("error_tail")
                .and_then(Value::as_i64)
                .unwrap_or(5)
                .clamp(0, 500);
            let doc_cmd = vec![bimmux.clone(), "--json".into(), "doctor".into()];
            let (rc_d, doc_res, err_d) = match run_cli(&doc_cmd, None) {
                Ok(v) => v,
                Err(e) => {
                    return json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                }
            };
            let logs_cmd = vec![
                bimmux,
                "--json".into(),
                "logs".into(),
                "--errors".into(),
                "--tail".into(),
                tail.to_string(),
            ];
            let (_, logs_res, _) = run_cli(&logs_cmd, None).unwrap_or((0, json!({}), String::new()));
            let entries = logs_res
                .get("entries")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let mut out = json!({
                "ok": rc_d == 0,
                "doctor": doc_res,
                "recent_errors": entries,
            });
            if !err_d.is_empty() {
                out["stderr"] = Value::String(err_d);
            }
            out
        }

        "bimmux_sync" => {
            let request = match sync_preflight(args) {
                Ok(r) => r,
                Err(e) => return e,
            };

            let mut stdin_ir: Option<String> = None;
            let input_arg: String;

            if let Some(prod_val) = args.get("producer_cmd").filter(|v| !v.is_null()) {
                let Some(prod_str) = prod_val.as_str() else {
                    return json!({
                        "ok": false,
                        "error": { "code": "UNSAFE_PRODUCER_CMD", "message": "producer_cmd must be a non-empty command string." }
                    });
                };
                let argv = match parse_safe_producer_cmd(prod_str) {
                    Ok(a) => a,
                    Err(e) => return e,
                };
                let mut proc = make_subprocess(&argv[0]);
                proc.args(&argv[1..])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let out = match proc.output() {
                    Ok(o) => o,
                    Err(e) => {
                        return json!({
                            "ok": false,
                            "error": { "code": "PRODUCER_FAILED", "message": e.to_string() }
                        })
                    }
                };
                if !out.status.success() {
                    let err_msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let out_msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    return json!({
                        "ok": false,
                        "error": {
                            "code": "PRODUCER_FAILED",
                            "message": if !err_msg.is_empty() { err_msg } else { out_msg }
                        }
                    });
                }
                stdin_ir = Some(String::from_utf8_lossy(&out.stdout).to_string());
                input_arg = "-".to_string();
            } else if let Some(ir_path) = args
                .get("ir_path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                input_arg = ir_path.to_string();
            } else {
                return json!({
                    "ok": false,
                    "error": { "code": "INVALID_PARAMS", "message": "Pass either ir_path or producer_cmd." }
                });
            }

            let cmd = build_sync_command(bimmux, args, &request, input_arg);

            match run_cli(&cmd, stdin_ir.as_deref()) {
                Ok((rc, res, err)) => {
                    let mut out = json!({
                        "exit_code": rc,
                        "response": res,
                    });
                    if rc == 5 {
                        out["partial_apply"] = Value::Bool(true);
                    }
                    if !err.is_empty() {
                        out["stderr"] = Value::String(err);
                    }
                    out
                }
                Err(e) => json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } }),
            }
        }

        "bimmux_inspect" => {
            let Some(mode) = args.get("mode").and_then(Value::as_str) else {
                return json!({
                    "ok": false,
                    "error": { "code": "INVALID_PARAMS", "message": "Missing required 'mode'." }
                });
            };
            if mode == "revit_capture" {
                let out_png = args
                    .get("out_png")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| {
                        std::env::temp_dir()
                            .join("bimmux_mcp_capture.png")
                            .to_string_lossy()
                            .to_string()
                    });
                let mut cmd = vec![bimmux, "--json".into()];
                if let Some(t) = args.get("target").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    cmd.push("--target".into());
                    cmd.push(t.into());
                }
                if let Some(d) = args.get("doc").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    cmd.push("--doc".into());
                    cmd.push(d.into());
                }
                let view = args
                    .get("view")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("iso3d");
                cmd.extend([
                    "capture".into(),
                    "--out".into(),
                    out_png.clone(),
                    "--view".into(),
                    view.into(),
                ]);
                if let Some(sks) = args.get("sync_keys").and_then(Value::as_array) {
                    let joined: Vec<String> = sks
                        .iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect();
                    if !joined.is_empty() {
                        cmd.push("--sync-keys".into());
                        cmd.push(joined.join(","));
                    }
                }
                return match run_cli(&cmd, None) {
                    Ok((rc, res, err)) => json!({
                        "exit_code": rc,
                        "out_png": out_png,
                        "response": res,
                        "stderr": err,
                    }),
                    Err(e) => {
                        json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                    }
                };
            }

            let Some(ir_path) = args
                .get("ir_path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return json!({
                    "ok": false,
                    "error": { "code": "INVALID_PARAMS", "message": "ir_path is required for audit/inspect_6view." }
                });
            };

            if mode == "audit" {
                let rep = std::env::temp_dir()
                    .join(format!("bimmux_mcp_aud_{}_{}.json", std::process::id(), now_ms()));
                let mut cmd = vec![
                    bimmux,
                    "audit".into(),
                    ir_path.into(),
                    "--report".into(),
                    rep.to_string_lossy().to_string(),
                ];
                if let Some(prev) = args
                    .get("prev_ir_path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    cmd.push("--prev".into());
                    cmd.push(prev.into());
                }
                let res = run_cli(&cmd, None);
                let report = std::fs::read_to_string(&rep)
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok());
                let _ = std::fs::remove_file(&rep);
                return match res {
                    Ok((rc, _, err)) => json!({
                        "exit_code": rc,
                        "audit": report.unwrap_or_else(|| json!({ "stderr": err })),
                    }),
                    Err(e) => {
                        json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                    }
                };
            }

            if mode == "render" {
                let out_png = args
                    .get("out_png")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| {
                        std::env::temp_dir()
                            .join("bimmux_mcp_render.png")
                            .to_string_lossy()
                            .to_string()
                    });
                let view_raw = args
                    .get("view")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("iso");
                let view = if view_raw == "iso3d" { "iso" } else { view_raw };
                let mut cmd = vec![
                    bimmux,
                    "render".into(),
                    ir_path.into(),
                    "--out".into(),
                    out_png.clone(),
                    "--view".into(),
                    view.into(),
                ];
                if let Some(prev) = args
                    .get("prev_ir_path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    cmd.push("--compare".into());
                    cmd.push(prev.into());
                }
                return match run_cli(&cmd, None) {
                    Ok((rc, res, err)) => json!({
                        "exit_code": rc,
                        "out_png": out_png,
                        "response": res,
                        "stderr": err,
                    }),
                    Err(e) => {
                        json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                    }
                };
            }

            // inspect_6view
            let out_png = args
                .get("out_png")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| {
                    std::env::temp_dir()
                        .join("bimmux_mcp_6view.png")
                        .to_string_lossy()
                        .to_string()
                });
            let manifest_path = Path::new(&out_png).with_extension("json");
            let manifest_str = manifest_path.to_string_lossy().to_string();
            let mut cmd = vec![
                "bimmux-inspect".into(),
                ir_path.into(),
                "--out".into(),
                out_png.clone(),
                "--manifest".into(),
                manifest_str.clone(),
            ];
            if let Some(prev) = args
                .get("prev_ir_path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                cmd.push("--diff".into());
                cmd.push(prev.into());
            }
            match run_cli(&cmd, None) {
                Ok((rc, _, err)) => {
                    let summary = std::fs::read_to_string(&manifest_path)
                        .ok()
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        .and_then(|v| v.get("summary").cloned())
                        .unwrap_or(Value::Null);
                    json!({
                        "exit_code": rc,
                        "out_png": out_png,
                        "manifest_path": manifest_str,
                        "summary": summary,
                        "stderr": err,
                    })
                }
                Err(e) => json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } }),
            }
        }

        "bimmux_export" => {
            let Some(action) = args.get("action").and_then(Value::as_str) else {
                return json!({
                    "ok": false,
                    "error": { "code": "INVALID_PARAMS", "message": "Missing required 'action' ('list', 'plan', or 'run')." }
                });
            };
            let mut cmd = vec![bimmux, "--json".into()];
            if let Some(t) = args.get("target").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                cmd.push("--target".into());
                cmd.push(t.into());
            }
            if let Some(d) = args.get("doc").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                cmd.push("--doc".into());
                cmd.push(d.into());
            }
            cmd.push("export".into());
            if action == "list" {
                cmd.push("--list".into());
            } else {
                if action == "plan" {
                    cmd.push("--plan".into());
                }
                if let Some(p) = args.get("profile_path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    cmd.push("--profile".into());
                    cmd.push(p.into());
                }
                if let Some(o) = args.get("out_dir").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    cmd.push("--out".into());
                    cmd.push(o.into());
                }
                if let Some(f) = args.get("formats").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    cmd.push("--formats".into());
                    cmd.push(f.into());
                }
                if let Some(k) = args.get("kind").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    cmd.push("--kind".into());
                    cmd.push(k.into());
                }
                if args.get("combine").and_then(Value::as_bool) == Some(true) {
                    cmd.push("--combine".into());
                }
                if args.get("zip").and_then(Value::as_bool) == Some(true) {
                    cmd.push("--zip".into());
                }
            }
            match run_cli(&cmd, None) {
                Ok((rc, res, err)) => {
                    let mut out = json!({ "exit_code": rc, "response": res });
                    if !err.is_empty() {
                        out["stderr"] = Value::String(err);
                    }
                    out
                }
                Err(e) => json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } }),
            }
        }

        _ => json!({
            "ok": false,
            "error": {
                "code": "UNKNOWN_TOOL",
                "message": format!("Unknown tool '{}'", name)
            }
        }),
    }
}

pub fn dispatch(req: &Value) -> Option<Value> {
    let req_id = req.get("id");
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params");

    match method {
        "notifications/initialized" => None,
        "initialize" => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id.cloned().unwrap_or(Value::Null),
            "result": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": server_info(),
            }
        })),
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id.cloned().unwrap_or(Value::Null),
            "result": {}
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id.cloned().unwrap_or(Value::Null),
            "result": { "tools": tools_schema() }
        })),
        "tools/call" => {
            let tool_name = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let empty_args = json!({});
            let tool_args = params
                .and_then(|p| p.get("arguments"))
                .unwrap_or(&empty_args);
            let payload = handle_tool(tool_name, tool_args);
            let is_err = payload.get("ok").and_then(Value::as_bool) == Some(false)
                || payload
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .is_some_and(|rc| rc != 0 && rc != 5);
            let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id.cloned().unwrap_or(Value::Null),
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_err,
                }
            }))
        }
        _ => {
            let id = req_id.filter(|v| !v.is_null())?;
            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {}", method),
                }
            }))
        }
    }
}

pub fn run_mcp() -> Result<u8, CliError> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(e) => return Err(CliError::new(1, "MCP_IO_ERROR", e.to_string())),
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(resp) = dispatch(&req) {
            if let Ok(s) = serde_json::to_string(&resp) {
                let _ = writeln!(out, "{}", s);
                let _ = out.flush();
            }
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_initialize_ping_tools_list_and_unknown_method() {
        let init = dispatch(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" })).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(init["result"]["serverInfo"]["name"], "bimmux-mcp");

        let ping = dispatch(&json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" })).unwrap();
        assert_eq!(ping["result"], json!({}));

        let notif = dispatch(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        assert!(notif.is_none());

        let tools = dispatch(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" })).unwrap();
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec!["bimmux_status", "bimmux_sync", "bimmux_inspect", "bimmux_export"]
        );
        let sync_tool = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "bimmux_sync")
            .unwrap();
        assert!(sync_tool["inputSchema"]["properties"]
            .get("shared_params")
            .is_some());

        let unk = dispatch(&json!({ "jsonrpc": "2.0", "id": 4, "method": "foo/bar" })).unwrap();
        assert_eq!(unk["error"]["code"], -32601);
    }

    #[test]
    fn mcp_sync_enforces_project_target_mode_doc_and_only() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_mcp_mode_{}_{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(dir.join(".bimmux")).unwrap();
        let ir_path = dir.join("model.ir.json").to_string_lossy().to_string();
        let set_mode = |mode: &str| {
            std::fs::write(
                dir.join(".bimmux").join("project.yaml"),
                format!("schema: bimmux.project/1\nname: test\ntarget:\n  mode: {mode}\n"),
            )
            .unwrap();
        };
        let args = |mode: &str| json!({ "mode": mode, "ir_path": ir_path, "doc": "sample" });
        let code_of = |a: Value| sync_preflight(&a).err().map(|e| e["error"]["code"].clone());

        set_mode("read_only");
        assert!(sync_preflight(&args("plan")).is_ok());
        assert_eq!(code_of(args("apply")), Some(json!("READ_ONLY_GUARD")));
        // The real tool call stops here too, before spawning anything.
        assert_eq!(
            handle_tool("bimmux_sync", &args("apply"))["error"]["code"],
            "READ_ONLY_GUARD"
        );

        set_mode("writable");
        assert!(sync_preflight(&args("apply")).is_ok());

        for doc in [Value::Null, json!(""), json!("  ")] {
            let mut a = args("apply");
            a["doc"] = doc;
            assert_eq!(code_of(a), Some(json!("INVALID_PARAMS")));
        }
        assert!(sync_preflight(&json!({ "mode": "plan", "ir_path": ir_path })).is_ok());

        for bad in [json!([]), json!("wall/*"), json!(["wall/*", ""]), json!([1])] {
            let mut a = args("apply");
            a["only"] = bad;
            assert_eq!(code_of(a), Some(json!("INVALID_PARAMS")));
        }
        let mut a = args("apply");
        a["only"] = json!(["wall/*", "door/D1"]);
        let request = sync_preflight(&a).expect("valid only");
        let cmd = build_sync_command("bimmux".into(), &a, &request, ir_path.clone());
        assert!(cmd.ends_with(&["--only=wall/*".to_string(), "--only=door/D1".to_string()]));

        let tools = tools_schema();
        let schema = &tools[1]["inputSchema"];
        assert_eq!(schema["then"]["required"], json!(["doc"]));
        assert!(schema["properties"].get("only").is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_blocks_shell_injection_in_producer_cmd() {
        for bad in [
            "echo hi && calc",
            "echo hi || calc",
            "echo hi; calc",
            "echo hi | cat",
            "echo hi > out.txt",
            "echo hi < in.txt",
            "echo `whoami`",
            "echo $(whoami)",
            "echo hi & calc",
            "echo \"unclosed",
            "   ",
        ] {
            let err = parse_safe_producer_cmd(bad).unwrap_err();
            assert_eq!(
                err["error"]["code"], "UNSAFE_PRODUCER_CMD",
                "Expected UNSAFE_PRODUCER_CMD for {:?}",
                bad
            );
        }

        let resp = dispatch(&json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "bimmux_sync",
                "arguments": { "mode": "plan", "producer_cmd": "echo hi && whoami" }
            }
        }))
        .unwrap();
        assert_eq!(resp["result"]["isError"], true);
        let body: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["code"], "UNSAFE_PRODUCER_CMD");
    }
}
