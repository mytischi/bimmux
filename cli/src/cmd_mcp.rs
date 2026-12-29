//! Native Rust stdio MCP facade (`bimmux mcp`) replacing `mcp/bimmux_mcp.py`.
//!
//! Exposes 4 compact tools without pushing raw geometry arrays through LLM context:
//!   1. `bimmux_status`  — doctor + live targets + read-only guards + recent error logs in one call
//!   2. `bimmux_sync`    — plan or apply an on-disk IR/`.bimc` file or direct producer CLI command
//!   3. `bimmux_inspect` — read-only inspection: `audit`, `render`, `inspect_6view`, `revit_capture`, `pull`, `clash`, `verify` (incl. live `drawing_qa`), `metrics`, `zones`, `guard`
//!   4. `bimmux_export`  — ProSheets-class read-only batch PDF/DWG/PNG/CSV/IFC/NWC export
//!
//! Protocol: MCP stdio JSON-RPC 2.0 (newline-delimited JSON per MCP 2024-11-05).

use crate::cmd_sync::{enforce_guards_preflight, enforce_project_write_mode};
use crate::errors::{now_ms, CliError};
use crate::{family_map, ir, paths, plugin};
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

fn extend_obj(dst: &mut serde_json::Map<String, Value>, src: Value) {
    if let Value::Object(map) = src {
        dst.extend(map);
    }
}

fn inspect_tool_schema() -> Value {
    let mut props = serde_json::Map::new();
    extend_obj(
        &mut props,
        json!({
            "mode": {
                "type": "string",
                "enum": [
                    "audit",
                    "render",
                    "inspect_6view",
                    "revit_capture",
                    "pull",
                    "clash",
                    "verify",
                    "metrics",
                    "zones",
                    "guard"
                ]
            },
            "ir_path": { "type": "string", "description": "Model/IR file path (required for audit, render, inspect_6view, metrics, zones; optional for clash and verify)." },
            "prev_ir_path": { "type": "string", "description": "Optional previous IR file path for geometric/visual/metrics diff." },
            "out_png": { "type": "string", "description": "Output PNG file path (for render, inspect_6view, or revit_capture)." },
            "out_path": { "type": "string", "description": "Output file path on disk (for pull, zones, or metrics; keeps raw geometry out-of-band)." },
            "target": { "type": "string", "description": "Revit target (for revit_capture, pull, clash --revit, verify)." },
            "doc": { "type": "string", "description": "Revit --doc guard (for revit_capture, pull, clash --revit, verify)." },
            "view": { "type": "string", "default": "iso3d", "description": "Camera view preset (iso/plan/top/front for render; iso3d/top/front/active/named for revit_capture)." },
            "sync_keys": { "type": "array", "items": { "type": "string" }, "description": "Optional sync_keys to frame with SectionBox (revit_capture) or filter (clash --revit)." }
        }),
    );
    extend_obj(
        &mut props,
        json!({
            "profile": { "type": "string", "enum": ["standard", "bim-ready"], "description": "Audit rule profile (for audit mode)." },
            "fail_on": { "type": "string", "enum": ["none", "fail", "warn"], "description": "Failure threshold (for audit or metrics mode)." },
            "section": { "type": "string", "description": "Vertical section cut in mm, e.g. 'x=2000' or 'y=3000:-' (render mode; mutually exclusive with plan_cut)." },
            "plan_cut": { "type": "number", "description": "Horizontal plan cut elevation Z in mm (render mode; mutually exclusive with section)." },
            "crop": { "type": "string", "description": "Close-up crop window in mm: 'u0,v0,u1,v1' or 'x0,y0,z0,x1,y1,z1' (render mode)." },
            "show_zones": { "type": "boolean", "default": false, "description": "Show room/area zone volumes in rendered PNG (render mode)." },
            "clash": { "type": "boolean", "default": false, "description": "Highlight clash beacons in rendered PNG (render mode)." },
            "size": { "type": "string", "description": "Render viewport WxH in pixels, e.g. '1600x1000' (render mode)." },
            "theme": { "type": "string", "enum": ["dark", "light"], "description": "Render color theme (render mode)." },
            "ortho": { "type": "boolean", "default": false, "description": "Use orthographic projection (render mode)." }
        }),
    );
    extend_obj(
        &mut props,
        json!({
            "catalog": { "type": "boolean", "default": false, "description": "Pull project catalog instead of IR elements (pull mode)." },
            "drawings": { "type": "boolean", "default": false, "description": "Include 2D drawings in pull (IR v0.4), or run live Revit drawing_qa RPC (R1-R7) in verify." },
            "categories": { "type": "string", "description": "Comma-separated Revit categories (pull or clash --revit)." },
            "tracked_only": { "type": "boolean", "default": false, "description": "Only bimmux-tracked Revit elements (pull or clash --revit)." },
            "include_links": { "type": "boolean", "default": false, "description": "Include linked Revit models (pull mode)." },
            "quantities": { "type": "boolean", "default": false, "description": "Include native Revit SI quantities (pull mode)." },
            "include_inserts": { "type": "boolean", "default": false, "description": "Include hosted wall inserts (pull mode)." },
            "inserts_as_instances": { "type": "boolean", "default": false, "description": "Emit hosted wall inserts as standalone family_instance elements (pull mode)." },
            "origin": { "type": "string", "enum": ["project_base", "internal", "survey"], "description": "Coordinate origin (pull or verify mode)." }
        }),
    );
    extend_obj(
        &mut props,
        json!({
            "revit": { "type": "boolean", "default": false, "description": "Pull live triangulated geometry from Revit for clash checking (clash mode)." },
            "no_links": { "type": "boolean", "default": false, "description": "Exclude linked Revit models during live clash (clash mode)." },
            "set_a": { "type": "string", "description": "First IR file for cross-model clash checking (clash mode)." },
            "set_b": { "type": "string", "description": "Second IR file for cross-model clash checking (clash mode)." },
            "base_ir_path": { "type": "string", "description": "Frozen base IR file for incremental clash checking (clash mode)." },
            "incremental": { "type": "boolean", "default": false, "description": "Explicit incremental spawn clash mode requiring base_ir_path (clash mode)." },
            "matrix_path": { "type": "string", "description": "YAML/JSON clash matrix file path (clash mode)." },
            "catalog_path": { "type": "string", "description": "Revit catalog JSON path for offline IR dimensions (clash mode)." },
            "gaps": { "type": "boolean", "default": false, "description": "Exact 3D gap search mode (clash mode)." },
            "tolerance_mm": { "type": "number", "minimum": 0, "description": "Hard clash penetration tolerance in mm (clash mode)." },
            "clearance_mm": { "type": "number", "minimum": 0, "description": "Soft/clearance clash distance threshold in mm (clash mode)." },
            "min_gap_mm": { "type": "number", "minimum": 0, "description": "Minimum gap distance in mm in gaps mode (clash mode)." },
            "max_gap_mm": { "type": "number", "minimum": 0, "description": "Maximum gap distance in mm in gaps mode (clash mode)." },
            "bcf_path": { "type": "string", "description": "Output BCF 2.1 archive path (.bcfzip) (clash mode)." },
            "html_path": { "type": "string", "description": "Output interactive HTML clash report path (clash mode)." },
            "csv_path": { "type": "string", "description": "Output CSV clash table path (clash mode)." },
            "fail_on_clash": { "type": "boolean", "default": false, "description": "Exit with code 2 when clashes/gaps are detected (clash mode)." }
        }),
    );
    extend_obj(
        &mut props,
        json!({
            "bbox_tol_mm": { "type": "number", "minimum": 0, "description": "Max bounding-box tolerance in mm (verify mode)." },
            "volume_tol_pct": { "type": "number", "minimum": 0, "description": "Max volume tolerance in percent (verify mode)." },
            "no_materials": { "type": "boolean", "default": false, "description": "Skip material comparison (verify mode)." },
            "timeout_ms": { "type": "integer", "minimum": 1000, "description": "Timeout in ms for live Revit verification (verify mode)." },
            "preset": { "type": "string", "description": "Metrics preset: iso-9836, envelope, volumes, qa, none, or user:<slug> (metrics mode)." },
            "source_scope": { "type": "string", "description": "Source ID scope filter for federated IR (metrics or zones mode)." },
            "only": { "type": "array", "items": { "type": "string", "minLength": 1 }, "description": "Metric IDs to compute (metrics mode)." },
            "no_keys": { "type": "boolean", "default": false, "description": "Omit element_keys[] arrays for compact metrics output (metrics mode)." },
            "filter": { "type": "boolean", "default": false, "description": "Append derived area zones onto the input IR (zones mode)." },
            "gross_scheme": { "type": "string", "description": "AreaScheme name for IPMS 1 gross zones (zones mode)." },
            "net_scheme": { "type": "string", "description": "AreaScheme name for IPMS 2 net zones (zones mode)." },
            "only_gross": { "type": "boolean", "default": false, "description": "Emit only gross exterior IPMS 1 zones (zones mode)." },
            "only_net": { "type": "boolean", "default": false, "description": "Emit only net interior IPMS 2 zones (zones mode)." },
            "above_grade_only": { "type": "boolean", "default": false, "description": "Emit zones only for above-grade storeys (zones mode)." }
        }),
    );
    json!({
        "name": "bimmux_inspect",
        "description": "Read-only BIM inspection & verification: `audit` (standard/bim-ready + IR v0.4 drawings), `render` (headless PNG with section/plan-cut/crop/zones), `inspect_6view`, `revit_capture`, `pull` (catalog or out-of-band IR/drawings), `clash` (offline/live/gaps/BCF), `verify` (3D geometry + live `drawing_qa` RPC when `drawings: true`), `metrics`, `zones` (IPMS 1/2 derivation), and `guard` (read-only lock status).",
        "inputSchema": {
            "type": "object",
            "required": ["mode"],
            "properties": Value::Object(props)
        }
    })
}

fn tools_schema() -> Value {
    let status_tool = json!({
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
    });
    let sync_tool = json!({
        "name": "bimmux_sync",
        "description": "Run `bimmux plan` or `bimmux apply` against Revit using an on-disk Scene/BIM IR (or .bimc) file OR a direct producer CLI command (keeps raw geometry out-of-band). `apply` requires `doc` and is blocked unless the workspace `.bimmux/project.yaml` allows it (`target.mode: writable`).",
        "inputSchema": {
            "type": "object",
            "required": ["mode"],
            "if": { "required": ["mode"], "properties": { "mode": { "const": "apply" } } },
            "then": { "required": ["doc"] },
            "properties": {
                "mode": { "type": "string", "enum": ["plan", "apply"] },
                "ir_path": { "type": "string", "description": "Path to an existing Scene/BIM IR JSON or .bimc file on disk." },
                "producer_cmd": { "type": "string", "description": "Direct producer CLI command emitting Scene/BIM IR JSON on stdout (no shell operators; e.g. `python gen.py` or `bimmux-rhino read a.3dm`)." },
                "target": { "type": "string", "description": "Revit target selector (e.g. '2024', '2026', 'pid:12345')." },
                "doc": { "type": "string", "description": "Active Revit document substring/wildcard (--doc safety guard). Required when mode is 'apply'." },
                "only": { "type": "array", "items": { "type": "string", "minLength": 1 }, "minItems": 1, "description": "Sync only elements whose sync_key matches these masks, plus their dependencies (bimmux --only, e.g. 'wall/*')." },
                "prune": { "type": "boolean", "default": false },
                "fallback_types": { "type": "boolean", "default": false },
                "no_annotations": { "type": "boolean", "default": false, "description": "Skip writing annotations[].write_parameters into Revit parameters (and ignore them during plan)." },
                "colors": { "type": "boolean", "default": false, "description": "Apply annotations[].color_rgb graphic overrides in the active Revit view (apply mode only)." },
                "drawings": { "type": "boolean", "default": false, "description": "Include 2D drawing views, annotations, and annotation types when syncing a .bimc file (IR v0.4)." },
                "batch_seconds": { "type": "integer", "minimum": 0, "description": "Commit large models in parts of about this many seconds (0 = single transaction; apply mode only)." },
                "timeout_ms": { "type": "integer", "minimum": 1000, "description": "Timeout in milliseconds to wait for Revit UI execution of one part (apply mode only)." },
                "shared_params": { "type": "string", "description": "Path to a Revit shared parameter file (.txt) used to bind missing parameters." }
            }
        }
    });
    let export_tool = json!({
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
    });
    Value::Array(vec![status_tool, sync_tool, inspect_tool_schema(), export_tool])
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
    run_cli_in_dir(cmd, stdin_text, None)
}

fn run_cli_in_dir(
    cmd: &[String],
    stdin_text: Option<&str>,
    cwd: Option<&Path>,
) -> Result<(i32, Value, String), String> {
    let mut proc = make_subprocess(&cmd[0]);
    proc.args(&cmd[1..])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        proc.current_dir(dir);
    }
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
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn opt_u64(args: &Value, key: &str, min_val: u64) -> Result<Option<u64>, Value> {
    let Some(val) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(n) = val.as_u64() else {
        return Err(invalid_params(format!(
            "'{}' must be an integer >= {}.",
            key, min_val
        )));
    };
    if n < min_val {
        return Err(invalid_params(format!(
            "'{}' must be >= {} (got {}).",
            key, min_val, n
        )));
    }
    Ok(Some(n))
}

fn opt_non_neg_f64(args: &Value, key: &str) -> Result<Option<f64>, Value> {
    let Some(val) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(n) = val.as_f64().filter(|x| x.is_finite() && *x >= 0.0) else {
        return Err(invalid_params(format!(
            "'{}' must be a non-negative finite number.",
            key
        )));
    };
    Ok(Some(n))
}

fn opt_finite_f64(args: &Value, key: &str) -> Result<Option<f64>, Value> {
    let Some(val) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(n) = val.as_f64().filter(|x| x.is_finite()) else {
        return Err(invalid_params(format!(
            "'{}' must be a finite number.",
            key
        )));
    };
    Ok(Some(n))
}

fn opt_origin(args: &Value) -> Result<Option<&str>, Value> {
    let Some(raw) = non_empty_str(args, "origin") else {
        return Ok(None);
    };
    match raw {
        "project_base" | "internal" | "survey" => Ok(Some(raw)),
        _ => Err(invalid_params(format!(
            "Invalid origin '{}'; expected 'project_base', 'internal', or 'survey'.",
            raw
        ))),
    }
}

fn push_global_target_doc(cmd: &mut Vec<String>, args: &Value) {
    if let Some(t) = non_empty_str(args, "target") {
        cmd.push("--target".into());
        cmd.push(t.into());
    }
    if let Some(d) = non_empty_str(args, "doc") {
        cmd.push("--doc".into());
        cmd.push(d.into());
    }
}

fn is_bimc_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bimc") || e.eq_ignore_ascii_case("bimcraft"))
}

struct SyncRequest<'a> {
    mode: &'a str,
    only: Vec<&'a str>,
    batch_seconds: Option<u64>,
    timeout_ms: Option<u64>,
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

    let batch_seconds = opt_u64(args, "batch_seconds", 0)?;
    let timeout_ms = opt_u64(args, "timeout_ms", 1000)?;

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

    Ok(SyncRequest {
        mode,
        only,
        batch_seconds,
        timeout_ms,
    })
}

fn resolve_bimc_parent_dir(path: &Path) -> Option<PathBuf> {
    let abs = std::fs::canonicalize(path)
        .map(|p| paths::clean_windows_path(&p))
        .unwrap_or_else(|_| paths::clean_windows_path(Path::new(&paths::abs_path_string(path))));
    abs.parent()
        .filter(|d| !d.as_os_str().is_empty() && d.is_dir())
        .map(Path::to_path_buf)
}

fn resolve_shared_params_for_child_cwd(args: &Value, changing_cwd: bool) -> Option<String> {
    let sp = non_empty_str(args, "shared_params")?;
    let p = Path::new(sp);
    if changing_cwd && !p.is_absolute() {
        Some(paths::abs_path_string(p))
    } else {
        Some(sp.to_string())
    }
}

fn prepare_bimc_sync_ir(path: &Path, mut doc: Value) -> Result<String, Value> {
    let resolved_map = family_map::resolve_family_map_cascade(&[], path.parent(), false)
        .map_err(|e| e.to_json_envelope())?;
    if !resolved_map.is_empty() && doc.get("family_definitions").is_some() {
        let _ = family_map::apply_family_map_to_ir(&mut doc, &resolved_map);
    }
    ir::validate_and_enrich_ir(&mut doc).map_err(|e| e.to_json_envelope())?;
    serde_json::to_string(&doc).map_err(|e| {
        json!({
            "ok": false,
            "error": { "code": "SERIALIZE_ERROR", "message": e.to_string() }
        })
    })
}

fn build_sync_command_with_options(
    bimmux: String,
    args: &Value,
    request: &SyncRequest<'_>,
    input_arg: String,
    no_auto_map: bool,
    shared_params: Option<String>,
) -> Vec<String> {
    let mode = request.mode;
    let mut cmd = vec![bimmux, "--json".into()];
    push_global_target_doc(&mut cmd, args);
    cmd.push(mode.into());
    cmd.push(input_arg);
    // `--only=<mask>` keeps a mask that starts with '-' from being read as an option.
    cmd.extend(request.only.iter().map(|p| format!("--only={}", p)));
    if no_auto_map {
        cmd.push("--no-auto-map".into());
    }
    if args.get("prune").and_then(Value::as_bool) == Some(true) {
        cmd.push("--prune".into());
    }
    if args.get("fallback_types").and_then(Value::as_bool) == Some(true) {
        cmd.push("--fallback-types".into());
    }
    if args.get("no_annotations").and_then(Value::as_bool) == Some(true) {
        cmd.push("--no-annotations".into());
    }
    if mode == "apply" && args.get("colors").and_then(Value::as_bool) == Some(true) {
        cmd.push("--colors".into());
    }
    if mode == "apply" {
        if let Some(bs) = request.batch_seconds {
            cmd.push("--batch-seconds".into());
            cmd.push(bs.to_string());
        }
        if let Some(tm) = request.timeout_ms {
            cmd.push("--timeout-ms".into());
            cmd.push(tm.to_string());
        }
    }
    if let Some(sp) = shared_params {
        cmd.push("--shared-params".into());
        cmd.push(sp);
    }
    cmd
}

#[cfg(test)]
fn build_sync_command(
    bimmux: String,
    args: &Value,
    request: &SyncRequest<'_>,
    input_arg: String,
) -> Vec<String> {
    let sp = resolve_shared_params_for_child_cwd(args, false);
    build_sync_command_with_options(bimmux, args, request, input_arg, false, sp)
}

fn build_audit_command(bimmux: String, args: &Value, report_path: &Path) -> Result<Vec<String>, Value> {
    let Some(ir_path) = non_empty_str(args, "ir_path") else {
        return Err(invalid_params("'ir_path' is required for audit mode."));
    };
    let mut cmd = vec![
        bimmux,
        "audit".into(),
        ir_path.into(),
        "--report".into(),
        report_path.to_string_lossy().to_string(),
    ];
    if let Some(prev) = non_empty_str(args, "prev_ir_path") {
        cmd.push("--prev".into());
        cmd.push(prev.into());
    }
    if let Some(profile) = non_empty_str(args, "profile") {
        if !matches!(profile, "standard" | "bim-ready") {
            return Err(invalid_params(format!(
                "Invalid audit profile '{}'; expected 'standard' or 'bim-ready'.",
                profile
            )));
        }
        cmd.push("--profile".into());
        cmd.push(profile.into());
    }
    if let Some(fail_on) = non_empty_str(args, "fail_on") {
        if !matches!(fail_on, "none" | "fail" | "warn") {
            return Err(invalid_params(format!(
                "Invalid fail_on '{}'; expected 'none', 'fail', or 'warn'.",
                fail_on
            )));
        }
        cmd.push("--fail-on".into());
        cmd.push(fail_on.into());
    }
    Ok(cmd)
}

fn build_render_command(bimmux: String, args: &Value, out_png: &str) -> Result<Vec<String>, Value> {
    let Some(ir_path) = non_empty_str(args, "ir_path") else {
        return Err(invalid_params("'ir_path' is required for render mode."));
    };
    let section = non_empty_str(args, "section");
    let plan_cut = opt_finite_f64(args, "plan_cut")?;
    if section.is_some() && plan_cut.is_some() {
        return Err(invalid_params(
            "Cannot combine 'section' and 'plan_cut' in the same render; pass only one cut plane.",
        ));
    }
    let view_raw = non_empty_str(args, "view").unwrap_or("iso");
    let view = if view_raw == "iso3d" { "iso" } else { view_raw };
    let mut cmd = vec![
        bimmux,
        "render".into(),
        ir_path.into(),
        "--out".into(),
        out_png.into(),
        "--view".into(),
        view.into(),
    ];
    if let Some(prev) = non_empty_str(args, "prev_ir_path") {
        cmd.push("--compare".into());
        cmd.push(prev.into());
    }
    if let Some(sec) = section {
        cmd.push(format!("--section={}", sec));
    }
    if let Some(pc) = plan_cut {
        cmd.push(format!("--plan-cut={}", pc));
    }
    if let Some(crop) = non_empty_str(args, "crop") {
        cmd.push(format!("--crop={}", crop));
    }
    if args.get("show_zones").and_then(Value::as_bool) == Some(true) {
        cmd.push("--show-zones".into());
    }
    if args.get("clash").and_then(Value::as_bool) == Some(true) {
        cmd.push("--clash".into());
    }
    if let Some(size) = non_empty_str(args, "size") {
        cmd.push("--size".into());
        cmd.push(size.into());
    }
    if let Some(theme) = non_empty_str(args, "theme") {
        if !matches!(theme, "dark" | "light") {
            return Err(invalid_params(format!(
                "Invalid theme '{}'; expected 'dark' or 'light'.",
                theme
            )));
        }
        cmd.push("--theme".into());
        cmd.push(theme.into());
    }
    if args.get("ortho").and_then(Value::as_bool) == Some(true) {
        cmd.push("--ortho".into());
    }
    Ok(cmd)
}

fn build_pull_command(
    bimmux: String,
    args: &Value,
    resolved_out_path: Option<&str>,
) -> Result<Vec<String>, Value> {
    let catalog = args.get("catalog").and_then(Value::as_bool) == Some(true);
    let drawings = args.get("drawings").and_then(Value::as_bool) == Some(true);
    if catalog && drawings {
        return Err(invalid_params(
            "Cannot combine 'catalog: true' with 'drawings: true' in pull mode.",
        ));
    }
    let origin = opt_origin(args)?;

    let mut cmd = vec![bimmux, "--json".into()];
    push_global_target_doc(&mut cmd, args);
    cmd.push("pull".into());
    if catalog {
        cmd.push("--catalog".into());
    } else {
        if drawings {
            cmd.push("--drawings".into());
        }
        if let Some(cats) = non_empty_str(args, "categories") {
            cmd.push("--categories".into());
            cmd.push(cats.into());
        }
        if args.get("tracked_only").and_then(Value::as_bool) == Some(true) {
            cmd.push("--tracked-only".into());
        }
        if args.get("include_links").and_then(Value::as_bool) == Some(true) {
            cmd.push("--include-links".into());
        }
        if args.get("quantities").and_then(Value::as_bool) == Some(true) {
            cmd.push("--quantities".into());
        }
        if args.get("include_inserts").and_then(Value::as_bool) == Some(true) {
            cmd.push("--include-inserts".into());
        }
        if args.get("inserts_as_instances").and_then(Value::as_bool) == Some(true) {
            cmd.push("--inserts-as-instances".into());
        }
        if let Some(orig) = origin {
            cmd.push("--origin".into());
            cmd.push(orig.into());
        }
    }
    if let Some(out) = resolved_out_path {
        cmd.push("--out".into());
        cmd.push(out.into());
    }
    Ok(cmd)
}

fn build_clash_command(bimmux: String, args: &Value) -> Result<Vec<String>, Value> {
    let revit = args.get("revit").and_then(Value::as_bool) == Some(true);
    let ir_path = non_empty_str(args, "ir_path");
    let set_a = non_empty_str(args, "set_a");
    let set_b = non_empty_str(args, "set_b");
    let base_ir = non_empty_str(args, "base_ir_path");
    let incremental = args.get("incremental").and_then(Value::as_bool) == Some(true);

    if set_a.is_some() != set_b.is_some() {
        return Err(invalid_params(
            "Both 'set_a' and 'set_b' are required for cross-model clash checking.",
        ));
    }
    if incremental && base_ir.is_none() {
        return Err(invalid_params(
            "'incremental: true' requires 'base_ir_path'.",
        ));
    }
    if !revit && set_a.is_none() && ir_path.is_none() {
        return Err(invalid_params(
            "Pass 'ir_path', 'set_a' + 'set_b', or 'revit: true' for clash mode.",
        ));
    }

    let tol = opt_non_neg_f64(args, "tolerance_mm")?;
    let clr = opt_non_neg_f64(args, "clearance_mm")?;
    let min_gap = opt_non_neg_f64(args, "min_gap_mm")?;
    let max_gap = opt_non_neg_f64(args, "max_gap_mm")?;
    if let (Some(mn), Some(mx)) = (min_gap, max_gap) {
        if mx <= mn {
            return Err(invalid_params(format!(
                "'max_gap_mm' ({}) must be greater than 'min_gap_mm' ({}).",
                mx, mn
            )));
        }
    }

    let mut cmd = vec![bimmux, "--json".into()];
    push_global_target_doc(&mut cmd, args);
    cmd.push("clash".into());
    if let Some(p) = ir_path {
        cmd.push(p.into());
    }
    if revit {
        cmd.push("--revit".into());
        if args.get("no_links").and_then(Value::as_bool) == Some(true) {
            cmd.push("--no-links".into());
        }
        if args.get("tracked_only").and_then(Value::as_bool) == Some(true) {
            cmd.push("--tracked-only".into());
        }
        if let Some(cats) = non_empty_str(args, "categories") {
            cmd.push("--categories".into());
            cmd.push(cats.into());
        }
        if let Some(sks) = args.get("sync_keys").and_then(Value::as_array) {
            let joined: Vec<String> = sks
                .iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from))
                .collect();
            if !joined.is_empty() {
                cmd.push("--sync-keys".into());
                cmd.push(joined.join(","));
            }
        }
    }
    if let (Some(a), Some(b)) = (set_a, set_b) {
        cmd.push("--set-a".into());
        cmd.push(a.into());
        cmd.push("--set-b".into());
        cmd.push(b.into());
    }
    if let Some(base) = base_ir {
        cmd.push("--base".into());
        cmd.push(base.into());
    }
    if incremental {
        cmd.push("--incremental".into());
    }
    if let Some(mat) = non_empty_str(args, "matrix_path") {
        cmd.push("--matrix".into());
        cmd.push(mat.into());
    }
    if let Some(cat) = non_empty_str(args, "catalog_path") {
        cmd.push("--catalog".into());
        cmd.push(cat.into());
    }
    if args.get("gaps").and_then(Value::as_bool) == Some(true) {
        cmd.push("--gaps".into());
    }
    if let Some(v) = tol {
        cmd.push("--tolerance-mm".into());
        cmd.push(v.to_string());
    }
    if let Some(v) = clr {
        cmd.push("--clearance-mm".into());
        cmd.push(v.to_string());
    }
    if let Some(v) = min_gap {
        cmd.push("--min-gap-mm".into());
        cmd.push(v.to_string());
    }
    if let Some(v) = max_gap {
        cmd.push("--max-gap-mm".into());
        cmd.push(v.to_string());
    }
    if let Some(p) = non_empty_str(args, "bcf_path") {
        cmd.push("--bcf".into());
        cmd.push(p.into());
    }
    if let Some(p) = non_empty_str(args, "html_path") {
        cmd.push("--html".into());
        cmd.push(p.into());
    }
    if let Some(p) = non_empty_str(args, "csv_path") {
        cmd.push("--csv".into());
        cmd.push(p.into());
    }
    if args.get("fail_on_clash").and_then(Value::as_bool) == Some(true) {
        cmd.push("--fail-on-clash".into());
    }
    Ok(cmd)
}

fn build_verify_command(bimmux: String, args: &Value) -> Result<Vec<String>, Value> {
    let ir_path = non_empty_str(args, "ir_path");
    let drawings = args.get("drawings").and_then(Value::as_bool) == Some(true);
    if ir_path.is_none() && !drawings {
        return Err(invalid_params(
            "Pass 'ir_path', 'drawings: true' (standalone live drawing_qa RPC), or both for verify mode.",
        ));
    }
    let origin = opt_origin(args)?;
    let bbox_tol = opt_non_neg_f64(args, "bbox_tol_mm")?;
    let vol_tol = opt_non_neg_f64(args, "volume_tol_pct")?;
    let timeout_ms = opt_u64(args, "timeout_ms", 1000)?;

    let mut cmd = vec![bimmux, "--json".into()];
    push_global_target_doc(&mut cmd, args);
    cmd.push("verify".into());
    if let Some(p) = ir_path {
        cmd.push(p.into());
    }
    if drawings {
        cmd.push("--drawings".into());
    }
    if let Some(orig) = origin {
        cmd.push("--origin".into());
        cmd.push(orig.into());
    }
    if let Some(v) = bbox_tol {
        cmd.push("--bbox-tol-mm".into());
        cmd.push(v.to_string());
    }
    if let Some(v) = vol_tol {
        cmd.push("--volume-tol-pct".into());
        cmd.push(v.to_string());
    }
    if args.get("no_materials").and_then(Value::as_bool) == Some(true) {
        cmd.push("--no-materials".into());
    }
    if let Some(tm) = timeout_ms {
        cmd.push("--timeout-ms".into());
        cmd.push(tm.to_string());
    }
    Ok(cmd)
}

fn build_metrics_command(bimmux: String, args: &Value) -> Result<Vec<String>, Value> {
    let Some(ir_path) = non_empty_str(args, "ir_path") else {
        return Err(invalid_params("'ir_path' is required for metrics mode."));
    };
    let only_ids = match args.get("only").filter(|v| !v.is_null()) {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .filter(|items| !items.is_empty())
            .and_then(|items| {
                items
                    .iter()
                    .map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| {
                invalid_params("'only' must be a non-empty array of metric IDs in metrics mode.")
            })?,
    };
    let fail_on = non_empty_str(args, "fail_on");
    if let Some(fo) = fail_on {
        if !matches!(fo, "none" | "warn" | "fail") {
            return Err(invalid_params(format!(
                "Invalid fail_on '{}'; expected 'none', 'warn', or 'fail' for metrics mode.",
                fo
            )));
        }
    }

    let mut cmd = vec![bimmux, "--json".into(), "metrics".into(), ir_path.into()];
    if let Some(preset) = non_empty_str(args, "preset") {
        cmd.push("--preset".into());
        cmd.push(preset.into());
    }
    if let Some(prev) = non_empty_str(args, "prev_ir_path") {
        cmd.push("--prev".into());
        cmd.push(prev.into());
    }
    if let Some(scope) = non_empty_str(args, "source_scope") {
        cmd.push("--source-scope".into());
        cmd.push(scope.into());
    }
    for id in only_ids {
        cmd.push("--only".into());
        cmd.push(id.into());
    }
    if args.get("no_keys").and_then(Value::as_bool) == Some(true) {
        cmd.push("--no-keys".into());
    }
    if let Some(fo) = fail_on.filter(|v| *v != "none") {
        cmd.push("--fail-on".into());
        cmd.push(fo.into());
    }
    if let Some(out) = non_empty_str(args, "out_path") {
        cmd.push("--out".into());
        cmd.push(out.into());
    }
    Ok(cmd)
}

fn build_zones_command(bimmux: String, args: &Value, out_path: &str) -> Result<Vec<String>, Value> {
    let Some(ir_path) = non_empty_str(args, "ir_path") else {
        return Err(invalid_params("'ir_path' is required for zones mode."));
    };
    let only_gross = args.get("only_gross").and_then(Value::as_bool) == Some(true);
    let only_net = args.get("only_net").and_then(Value::as_bool) == Some(true);
    if only_gross && only_net {
        return Err(invalid_params(
            "Cannot combine 'only_gross: true' and 'only_net: true' in zones mode.",
        ));
    }
    let mut cmd = vec![
        bimmux,
        "--json".into(),
        "zones".into(),
        "derive".into(),
        ir_path.into(),
        "--out".into(),
        out_path.into(),
    ];
    if args.get("filter").and_then(Value::as_bool) == Some(true) {
        cmd.push("--filter".into());
    }
    if let Some(gs) = non_empty_str(args, "gross_scheme") {
        cmd.push("--gross-scheme".into());
        cmd.push(gs.into());
    }
    if let Some(ns) = non_empty_str(args, "net_scheme") {
        cmd.push("--net-scheme".into());
        cmd.push(ns.into());
    }
    if only_gross {
        cmd.push("--only-gross".into());
    }
    if only_net {
        cmd.push("--only-net".into());
    }
    if args.get("above_grade_only").and_then(Value::as_bool) == Some(true) {
        cmd.push("--above-grade-only".into());
    }
    if let Some(scope) = non_empty_str(args, "source_scope") {
        cmd.push("--source-scope".into());
        cmd.push(scope.into());
    }
    Ok(cmd)
}

fn build_guard_status_command(bimmux: String) -> Vec<String> {
    vec![bimmux, "--json".into(), "guard".into(), "status".into()]
}

fn summarize_pulled_ir_file(path: &Path) -> Value {
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let parsed = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let Some(doc) = parsed else {
        return json!({ "bytes": bytes });
    };
    let elements_count = doc
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let drawing_views = doc
        .get("drawings")
        .and_then(|d| d.get("views"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let drawing_items = doc
        .get("drawings")
        .and_then(|d| d.get("items"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    json!({
        "schema_version": doc.get("schema_version").cloned().unwrap_or(Value::Null),
        "elements_count": elements_count,
        "drawing_views": drawing_views,
        "drawing_items": drawing_items,
        "bytes": bytes,
    })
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
            let mut child_cwd: Option<PathBuf> = None;
            let mut no_auto_map = false;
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
            } else if let Some(ir_path) = non_empty_str(args, "ir_path") {
                if is_bimc_path(ir_path) {
                    let include_drawings =
                        args.get("drawings").and_then(Value::as_bool) == Some(true);
                    let path_ref = Path::new(ir_path);
                    let doc = match plugin::read_bimcraft_via_plugin_with_options(
                        path_ref,
                        include_drawings,
                    ) {
                        Ok(d) => d,
                        Err(e) => return e.to_json_envelope(),
                    };
                    match prepare_bimc_sync_ir(path_ref, doc) {
                        Ok(s) => {
                            stdin_ir = Some(s);
                            input_arg = "-".to_string();
                            no_auto_map = true;
                            child_cwd = resolve_bimc_parent_dir(path_ref);
                        }
                        Err(e) => return e,
                    }
                } else {
                    input_arg = ir_path.to_string();
                }
            } else {
                return json!({
                    "ok": false,
                    "error": { "code": "INVALID_PARAMS", "message": "Pass either ir_path or producer_cmd." }
                });
            }

            let resolved_shared_params =
                resolve_shared_params_for_child_cwd(args, child_cwd.is_some());
            let cmd = build_sync_command_with_options(
                bimmux,
                args,
                &request,
                input_arg,
                no_auto_map,
                resolved_shared_params,
            );

            match run_cli_in_dir(&cmd, stdin_ir.as_deref(), child_cwd.as_deref()) {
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
                return invalid_params("Missing required 'mode'.");
            };
            match mode {
                "revit_capture" => {
                    let out_png = non_empty_str(args, "out_png")
                        .map(String::from)
                        .unwrap_or_else(|| {
                            std::env::temp_dir()
                                .join("bimmux_mcp_capture.png")
                                .to_string_lossy()
                                .to_string()
                        });
                    let mut cmd = vec![bimmux, "--json".into()];
                    push_global_target_doc(&mut cmd, args);
                    let view = non_empty_str(args, "view").unwrap_or("iso3d");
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
                    match run_cli(&cmd, None) {
                        Ok((rc, res, err)) => json!({
                            "exit_code": rc,
                            "out_png": out_png,
                            "response": res,
                            "stderr": err,
                        }),
                        Err(e) => {
                            json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                        }
                    }
                }

                "audit" => {
                    let rep = std::env::temp_dir()
                        .join(format!("bimmux_mcp_aud_{}_{}.json", std::process::id(), now_ms()));
                    let cmd = match build_audit_command(bimmux, args, &rep) {
                        Ok(c) => c,
                        Err(e) => return e,
                    };
                    let res = run_cli(&cmd, None);
                    let report = std::fs::read_to_string(&rep)
                        .ok()
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
                    let _ = std::fs::remove_file(&rep);
                    match res {
                        Ok((rc, _, err)) => json!({
                            "exit_code": rc,
                            "audit": report.unwrap_or_else(|| json!({ "stderr": err })),
                        }),
                        Err(e) => {
                            json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                        }
                    }
                }

                "render" => {
                    let out_png = non_empty_str(args, "out_png")
                        .map(String::from)
                        .unwrap_or_else(|| {
                            std::env::temp_dir()
                                .join("bimmux_mcp_render.png")
                                .to_string_lossy()
                                .to_string()
                        });
                    let cmd = match build_render_command(bimmux, args, &out_png) {
                        Ok(c) => c,
                        Err(e) => return e,
                    };
                    match run_cli(&cmd, None) {
                        Ok((rc, res, err)) => json!({
                            "exit_code": rc,
                            "out_png": out_png,
                            "response": res,
                            "stderr": err,
                        }),
                        Err(e) => {
                            json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                        }
                    }
                }

                "inspect_6view" => {
                    let Some(ir_path) = non_empty_str(args, "ir_path") else {
                        return invalid_params("'ir_path' is required for inspect_6view mode.");
                    };
                    let out_png = non_empty_str(args, "out_png")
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
                    if let Some(prev) = non_empty_str(args, "prev_ir_path") {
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
                        Err(e) => {
                            json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                        }
                    }
                }

                "pull" => {
                    let catalog = args.get("catalog").and_then(Value::as_bool) == Some(true);
                    let explicit_out = non_empty_str(args, "out_path").map(String::from);
                    let resolved_out = if catalog {
                        explicit_out
                    } else {
                        Some(explicit_out.unwrap_or_else(|| {
                            std::env::temp_dir()
                                .join(format!(
                                    "bimmux_mcp_pull_{}_{}.ir.json",
                                    std::process::id(),
                                    now_ms()
                                ))
                                .to_string_lossy()
                                .to_string()
                        }))
                    };
                    let cmd = match build_pull_command(bimmux, args, resolved_out.as_deref()) {
                        Ok(c) => c,
                        Err(e) => return e,
                    };
                    match run_cli(&cmd, None) {
                        Ok((rc, res, err)) => {
                            if catalog {
                                let mut out = if let Some(ref path) = resolved_out {
                                    json!({ "exit_code": rc, "out_path": path, "response": res })
                                } else {
                                    json!({ "exit_code": rc, "catalog": res })
                                };
                                if !err.is_empty() {
                                    out["stderr"] = Value::String(err);
                                }
                                out
                            } else {
                                let out_path_str = resolved_out.unwrap_or_default();
                                let mut out = if rc == 0 {
                                    json!({
                                        "exit_code": rc,
                                        "out_path": out_path_str,
                                        "summary": summarize_pulled_ir_file(Path::new(&out_path_str)),
                                    })
                                } else {
                                    json!({
                                        "exit_code": rc,
                                        "out_path": out_path_str,
                                        "response": res,
                                    })
                                };
                                if !err.is_empty() {
                                    out["stderr"] = Value::String(err);
                                }
                                out
                            }
                        }
                        Err(e) => {
                            json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                        }
                    }
                }

                "clash" => {
                    let cmd = match build_clash_command(bimmux, args) {
                        Ok(c) => c,
                        Err(e) => return e,
                    };
                    match run_cli(&cmd, None) {
                        Ok((rc, res, err)) => {
                            let mut out = json!({ "exit_code": rc, "response": res });
                            if !err.is_empty() {
                                out["stderr"] = Value::String(err);
                            }
                            out
                        }
                        Err(e) => {
                            json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                        }
                    }
                }

                "verify" => {
                    let cmd = match build_verify_command(bimmux, args) {
                        Ok(c) => c,
                        Err(e) => return e,
                    };
                    match run_cli(&cmd, None) {
                        Ok((rc, res, err)) => {
                            let mut out = json!({ "exit_code": rc, "response": res });
                            if !err.is_empty() {
                                out["stderr"] = Value::String(err);
                            }
                            out
                        }
                        Err(e) => {
                            json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                        }
                    }
                }

                "metrics" => {
                    let cmd = match build_metrics_command(bimmux, args) {
                        Ok(c) => c,
                        Err(e) => return e,
                    };
                    match run_cli(&cmd, None) {
                        Ok((rc, res, err)) => {
                            let mut out = json!({ "exit_code": rc, "response": res });
                            if !err.is_empty() {
                                out["stderr"] = Value::String(err);
                            }
                            out
                        }
                        Err(e) => {
                            json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                        }
                    }
                }

                "zones" => {
                    let out_path = non_empty_str(args, "out_path")
                        .map(String::from)
                        .unwrap_or_else(|| {
                            std::env::temp_dir()
                                .join(format!(
                                    "bimmux_mcp_zones_{}_{}.ir.json",
                                    std::process::id(),
                                    now_ms()
                                ))
                                .to_string_lossy()
                                .to_string()
                        });
                    let cmd = match build_zones_command(bimmux, args, &out_path) {
                        Ok(c) => c,
                        Err(e) => return e,
                    };
                    match run_cli(&cmd, None) {
                        Ok((rc, res, err)) => {
                            let mut out = json!({
                                "exit_code": rc,
                                "out_path": out_path,
                                "response": res,
                            });
                            if !err.is_empty() {
                                out["stderr"] = Value::String(err);
                            }
                            out
                        }
                        Err(e) => {
                            json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                        }
                    }
                }

                "guard" => {
                    let cmd = build_guard_status_command(bimmux);
                    match run_cli(&cmd, None) {
                        Ok((rc, res, err)) => {
                            let mut out = json!({ "exit_code": rc, "response": res });
                            if !err.is_empty() {
                                out["stderr"] = Value::String(err);
                            }
                            out
                        }
                        Err(e) => {
                            json!({ "ok": false, "error": { "code": "EXEC_ERROR", "message": e } })
                        }
                    }
                }

                other => invalid_params(format!(
                    "Invalid inspect mode '{}'; expected one of: audit, render, inspect_6view, revit_capture, pull, clash, verify, metrics, zones, guard.",
                    other
                )),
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

    #[test]
    fn mcp_tools_list_advertises_sync_and_inspect_parity_schemas() {
        let resp = dispatch(&json!({ "jsonrpc": "2.0", "id": 20, "method": "tools/list" })).unwrap();
        let tools = resp["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 4);

        let sync_props = &tools[1]["inputSchema"]["properties"];
        for key in ["no_annotations", "batch_seconds", "timeout_ms", "drawings"] {
            assert!(
                sync_props.get(key).is_some(),
                "bimmux_sync schema missing property '{}'",
                key
            );
        }

        let inspect_props = &tools[2]["inputSchema"]["properties"];
        let modes: Vec<&str> = inspect_props["mode"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for expected_mode in [
            "audit",
            "render",
            "inspect_6view",
            "revit_capture",
            "pull",
            "clash",
            "verify",
            "metrics",
            "zones",
            "guard",
        ] {
            assert!(
                modes.contains(&expected_mode),
                "bimmux_inspect mode enum missing '{}'",
                expected_mode
            );
        }

        for key in [
            "profile",
            "fail_on",
            "section",
            "plan_cut",
            "crop",
            "show_zones",
            "catalog",
            "drawings",
            "origin",
            "revit",
            "gaps",
            "preset",
            "gross_scheme",
            "net_scheme",
            "out_path",
            "timeout_ms",
        ] {
            assert!(
                inspect_props.get(key).is_some(),
                "bimmux_inspect schema missing property '{}'",
                key
            );
        }
    }

    #[test]
    fn mcp_sync_command_supports_no_annotations_batch_seconds_timeout_and_bimc() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_mcp_sync_opts_{}_{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(dir.join(".bimmux")).unwrap();
        std::fs::write(
            dir.join(".bimmux").join("project.yaml"),
            "schema: bimmux.project/1\nname: test\ntarget:\n  mode: writable\n",
        )
        .unwrap();
        let ir_path = dir.join("sample.ir.json").to_string_lossy().to_string();

        let apply_args = json!({
            "mode": "apply",
            "ir_path": ir_path,
            "target": "2026",
            "doc": "SampleDoc",
            "no_annotations": true,
            "colors": true,
            "batch_seconds": 15,
            "timeout_ms": 180000
        });
        let req = sync_preflight(&apply_args).expect("valid apply args");
        let cmd = build_sync_command("bimmux".into(), &apply_args, &req, ir_path.clone());
        assert!(cmd.contains(&"--no-annotations".to_string()));
        assert!(cmd.contains(&"--colors".to_string()));
        assert!(cmd.windows(2).any(|w| w == ["--batch-seconds", "15"]));
        assert!(cmd.windows(2).any(|w| w == ["--timeout-ms", "180000"]));

        // Plan mode forwards --no-annotations, but omits apply-only batch/timeout/colors flags.
        let plan_args = json!({
            "mode": "plan",
            "ir_path": ir_path,
            "no_annotations": true,
            "colors": true,
            "batch_seconds": 15,
            "timeout_ms": 180000
        });
        let plan_req = sync_preflight(&plan_args).expect("valid plan args");
        let plan_cmd = build_sync_command("bimmux".into(), &plan_args, &plan_req, ir_path.clone());
        assert!(plan_cmd.contains(&"--no-annotations".to_string()));
        assert!(!plan_cmd.contains(&"--colors".to_string()));
        assert!(!plan_cmd.contains(&"--batch-seconds".to_string()));
        assert!(!plan_cmd.contains(&"--timeout-ms".to_string()));

        // Invalid numeric params fail preflight cleanly.
        let bad_timeout = json!({ "mode": "plan", "ir_path": ir_path, "timeout_ms": 500 });
        assert_eq!(
            sync_preflight(&bad_timeout).err().unwrap()["error"]["code"],
            "INVALID_PARAMS"
        );
        let bad_batch = json!({ "mode": "plan", "ir_path": ir_path, "batch_seconds": -1 });
        assert_eq!(
            sync_preflight(&bad_batch).err().unwrap()["error"]["code"],
            "INVALID_PARAMS"
        );

        assert!(is_bimc_path("sample.bimc"));
        assert!(is_bimc_path("SAMPLE.BIMCRAFT"));
        assert!(!is_bimc_path("sample.ir.json"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_inspect_command_builders_cover_all_new_modes_and_validation() {
        // 1. audit with profile & fail_on
        let aud_cmd = build_audit_command(
            "bimmux".into(),
            &json!({
                "mode": "audit",
                "ir_path": "a.ir.json",
                "prev_ir_path": "prev.ir.json",
                "profile": "bim-ready",
                "fail_on": "fail"
            }),
            Path::new("rep.json"),
        )
        .expect("audit cmd");
        assert!(aud_cmd.windows(2).any(|w| w == ["--profile", "bim-ready"]));
        assert!(aud_cmd.windows(2).any(|w| w == ["--fail-on", "fail"]));
        assert!(aud_cmd.windows(2).any(|w| w == ["--prev", "prev.ir.json"]));
        assert_eq!(
            build_audit_command(
                "bimmux".into(),
                &json!({ "mode": "audit", "ir_path": "a.ir.json", "profile": "bogus" }),
                Path::new("rep.json"),
            )
            .unwrap_err()["error"]["code"],
            "INVALID_PARAMS"
        );

        // 2. render with section, crop, show_zones, clash, size, theme, ortho + conflict rejection
        let ren_sec = build_render_command(
            "bimmux".into(),
            &json!({
                "mode": "render",
                "ir_path": "a.ir.json",
                "section": "y=3000:-",
                "crop": "0,0,8000,4500",
                "show_zones": true,
                "clash": true,
                "size": "1600x1000",
                "theme": "light",
                "ortho": true
            }),
            "out.png",
        )
        .expect("render section cmd");
        assert!(ren_sec.contains(&"--section=y=3000:-".to_string()));
        assert!(ren_sec.contains(&"--crop=0,0,8000,4500".to_string()));
        assert!(ren_sec.contains(&"--show-zones".to_string()));
        assert!(ren_sec.contains(&"--clash".to_string()));
        assert!(ren_sec.contains(&"--ortho".to_string()));

        let ren_plan = build_render_command(
            "bimmux".into(),
            &json!({ "mode": "render", "ir_path": "a.ir.json", "plan_cut": 1500.0 }),
            "out.png",
        )
        .expect("render plan_cut cmd");
        assert!(ren_plan.contains(&"--plan-cut=1500".to_string()));

        assert_eq!(
            build_render_command(
                "bimmux".into(),
                &json!({ "mode": "render", "ir_path": "a.ir.json", "section": "x=1000", "plan_cut": 1500 }),
                "out.png",
            )
            .unwrap_err()["error"]["code"],
            "INVALID_PARAMS"
        );

        // 3. pull: catalog, IR + drawings, conflict rejection, and summary helper
        let pull_cat = build_pull_command(
            "bimmux".into(),
            &json!({ "mode": "pull", "target": "2026", "doc": "Sample", "catalog": true }),
            None,
        )
        .expect("pull catalog");
        assert!(pull_cat.contains(&"--catalog".to_string()));
        assert!(pull_cat.windows(2).any(|w| w == ["--target", "2026"]));

        let pull_drw = build_pull_command(
            "bimmux".into(),
            &json!({
                "mode": "pull",
                "target": "2026",
                "drawings": true,
                "categories": "Walls,Rooms",
                "tracked_only": true,
                "include_links": true,
                "quantities": true,
                "origin": "internal"
            }),
            Some("pulled.ir.json"),
        )
        .expect("pull drawings");
        assert!(pull_drw.contains(&"--drawings".to_string()));
        assert!(pull_drw.windows(2).any(|w| w == ["--categories", "Walls,Rooms"]));
        assert!(pull_drw.contains(&"--tracked-only".to_string()));
        assert!(pull_drw.contains(&"--include-links".to_string()));
        assert!(pull_drw.contains(&"--quantities".to_string()));
        assert!(pull_drw.windows(2).any(|w| w == ["--origin", "internal"]));
        assert!(pull_drw.windows(2).any(|w| w == ["--out", "pulled.ir.json"]));

        assert_eq!(
            build_pull_command(
                "bimmux".into(),
                &json!({ "mode": "pull", "catalog": true, "drawings": true }),
                None,
            )
            .unwrap_err()["error"]["code"],
            "INVALID_PARAMS"
        );

        // 4. clash: offline gaps, live Revit, cross-model, invalid params
        let clash_gaps = build_clash_command(
            "bimmux".into(),
            &json!({
                "mode": "clash",
                "ir_path": "a.ir.json",
                "gaps": true,
                "min_gap_mm": 2.0,
                "max_gap_mm": 400.0,
                "fail_on_clash": true
            }),
        )
        .expect("clash gaps");
        assert!(clash_gaps.contains(&"--gaps".to_string()));
        assert!(clash_gaps.windows(2).any(|w| w == ["--min-gap-mm", "2"]));
        assert!(clash_gaps.windows(2).any(|w| w == ["--max-gap-mm", "400"]));
        assert!(clash_gaps.contains(&"--fail-on-clash".to_string()));

        let clash_revit = build_clash_command(
            "bimmux".into(),
            &json!({
                "mode": "clash",
                "revit": true,
                "target": "2026",
                "doc": "Sample",
                "categories": "Walls,Floors",
                "bcf_path": "out.bcfzip"
            }),
        )
        .expect("clash revit");
        assert!(clash_revit.contains(&"--revit".to_string()));
        assert!(clash_revit.windows(2).any(|w| w == ["--bcf", "out.bcfzip"]));

        assert_eq!(
            build_clash_command("bimmux".into(), &json!({ "mode": "clash" })).unwrap_err()["error"]
                ["code"],
            "INVALID_PARAMS"
        );
        assert_eq!(
            build_clash_command(
                "bimmux".into(),
                &json!({ "mode": "clash", "ir_path": "a.ir.json", "min_gap_mm": 50, "max_gap_mm": 10 })
            )
            .unwrap_err()["error"]["code"],
            "INVALID_PARAMS"
        );

        // 5. verify: standalone live drawing_qa (`drawings: true` without `ir_path`) & combined
        let ver_drw_only = build_verify_command(
            "bimmux".into(),
            &json!({
                "mode": "verify",
                "target": "2026",
                "doc": "Sample",
                "drawings": true,
                "origin": "project_base",
                "timeout_ms": 60000
            }),
        )
        .expect("standalone verify drawings");
        assert!(ver_drw_only.contains(&"verify".to_string()));
        assert!(ver_drw_only.contains(&"--drawings".to_string()));
        assert!(ver_drw_only
            .windows(2)
            .any(|w| w == ["--origin", "project_base"]));
        assert!(ver_drw_only
            .windows(2)
            .any(|w| w == ["--timeout-ms", "60000"]));

        let ver_both = build_verify_command(
            "bimmux".into(),
            &json!({
                "mode": "verify",
                "ir_path": "m.ir.json",
                "drawings": true,
                "bbox_tol_mm": 1.5,
                "volume_tol_pct": 0.8,
                "no_materials": true
            }),
        )
        .expect("combined verify");
        assert!(ver_both.contains(&"m.ir.json".to_string()));
        assert!(ver_both.contains(&"--drawings".to_string()));
        assert!(ver_both.contains(&"--no-materials".to_string()));

        assert_eq!(
            build_verify_command("bimmux".into(), &json!({ "mode": "verify" })).unwrap_err()
                ["error"]["code"],
            "INVALID_PARAMS"
        );

        // 6. metrics
        let met_cmd = build_metrics_command(
            "bimmux".into(),
            &json!({
                "mode": "metrics",
                "ir_path": "m.ir.json",
                "preset": "iso-9836",
                "prev_ir_path": "prev.ir.json",
                "source_scope": "ar",
                "only": ["gfa", "wall_area"],
                "no_keys": true,
                "fail_on": "fail"
            }),
        )
        .expect("metrics cmd");
        assert!(met_cmd.windows(2).any(|w| w == ["--preset", "iso-9836"]));
        assert!(met_cmd.windows(2).any(|w| w == ["--source-scope", "ar"]));
        assert!(met_cmd.contains(&"--no-keys".to_string()));
        assert!(met_cmd.windows(2).any(|w| w == ["--only", "gfa"]));
        assert!(met_cmd.windows(2).any(|w| w == ["--only", "wall_area"]));

        // 7. zones
        let zones_cmd = build_zones_command(
            "bimmux".into(),
            &json!({
                "mode": "zones",
                "ir_path": "m.ir.json",
                "filter": true,
                "gross_scheme": "IPMS 1 Gross",
                "net_scheme": "IPMS 2 Net",
                "above_grade_only": true,
                "source_scope": "ar"
            }),
            "zones.ir.json",
        )
        .expect("zones cmd");
        assert!(zones_cmd.windows(2).any(|w| w == ["zones", "derive"]));
        assert!(zones_cmd.windows(2).any(|w| w == ["--out", "zones.ir.json"]));
        assert!(zones_cmd.contains(&"--filter".to_string()));
        assert!(zones_cmd.contains(&"--above-grade-only".to_string()));

        assert_eq!(
            build_zones_command(
                "bimmux".into(),
                &json!({ "mode": "zones", "ir_path": "m.ir.json", "only_gross": true, "only_net": true }),
                "zones.ir.json",
            )
            .unwrap_err()["error"]["code"],
            "INVALID_PARAMS"
        );

        // 8. guard status
        assert_eq!(
            build_guard_status_command("bimmux".into()),
            vec!["bimmux", "--json", "guard", "status"]
        );
    }

    #[test]
    fn mcp_tools_call_rejects_unknown_inspect_mode_and_summarizes_pulled_ir() {
        let resp = dispatch(&json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "bimmux_inspect",
                "arguments": { "mode": "unknown_mode" }
            }
        }))
        .unwrap();
        assert_eq!(resp["result"]["isError"], true);
        let body: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["code"], "INVALID_PARAMS");

        // Verify dispatch rejects missing verify inputs cleanly before spawning CLI.
        let ver_resp = dispatch(&json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": {
                "name": "bimmux_inspect",
                "arguments": { "mode": "verify" }
            }
        }))
        .unwrap();
        assert_eq!(ver_resp["result"]["isError"], true);
        let ver_body: Value =
            serde_json::from_str(ver_resp["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(ver_body["error"]["code"], "INVALID_PARAMS");

        // Verify out-of-band pulled IR summarizer extracts counts cleanly.
        let tmp = std::env::temp_dir().join(format!(
            "bimmux_mcp_pull_sum_{}_{}.ir.json",
            std::process::id(),
            now_ms()
        ));
        std::fs::write(
            &tmp,
            r#"{"schema_version":"0.4","elements":[{},{"sync_key":"w1"}],"drawings":{"views":[{}],"items":[{},{}]}}"#,
        )
        .unwrap();
        let sum = summarize_pulled_ir_file(&tmp);
        assert_eq!(sum["schema_version"], "0.4");
        assert_eq!(sum["elements_count"], 2);
        assert_eq!(sum["drawing_views"], 1);
        assert_eq!(sum["drawing_items"], 2);
        assert!(sum["bytes"].as_u64().unwrap() > 0);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn mcp_render_negative_plan_cut_and_crop_parse_via_clap() {
        use crate::cli_args::{Cli, Commands};
        use clap::Parser;

        let cmd = build_render_command(
            "bimmux".into(),
            &json!({
                "mode": "render",
                "ir_path": "basement.ir.json",
                "plan_cut": -1500.0,
                "crop": "-2000,-1000,4000,3000",
                "show_zones": true
            }),
            "basement.png",
        )
        .expect("negative plan_cut and crop cmd");
        assert!(cmd.contains(&"--plan-cut=-1500".to_string()));
        assert!(cmd.contains(&"--crop=-2000,-1000,4000,3000".to_string()));

        let parsed = Cli::try_parse_from(&cmd).expect("clap must accept negative plan_cut and crop");
        match parsed.command {
            Commands::Render(r) => {
                assert_eq!(r.plan_cut, Some(-1500.0));
                assert_eq!(r.crop.as_deref(), Some("-2000,-1000,4000,3000"));
                assert!(r.show_zones);
            }
            _ => panic!("expected Commands::Render"),
        }

        let sec_cmd = build_render_command(
            "bimmux".into(),
            &json!({
                "mode": "render",
                "ir_path": "basement.ir.json",
                "section": "x=-1200:-",
                "crop": "-500,-200,3000,2500"
            }),
            "sec.png",
        )
        .expect("negative section cmd");
        let parsed_sec =
            Cli::try_parse_from(&sec_cmd).expect("clap must accept negative section and crop");
        match parsed_sec.command {
            Commands::Render(r) => {
                assert_eq!(r.section.as_deref(), Some("x=-1200:-"));
                assert_eq!(r.crop.as_deref(), Some("-500,-200,3000,2500"));
            }
            _ => panic!("expected Commands::Render"),
        }
    }

    #[test]
    fn mcp_metrics_accepts_fail_on_none_and_rejects_unknown_value() {
        use crate::cli_args::Cli;
        use clap::Parser;

        let cmd = build_metrics_command(
            "bimmux".into(),
            &json!({
                "mode": "metrics",
                "ir_path": "sample.ir.json",
                "fail_on": "none"
            }),
        )
        .expect("fail_on: none must be accepted in metrics mode");
        assert!(!cmd.contains(&"--fail-on".to_string()));
        Cli::try_parse_from(&cmd).expect("metrics argv must parse cleanly");

        let err = build_metrics_command(
            "bimmux".into(),
            &json!({
                "mode": "metrics",
                "ir_path": "sample.ir.json",
                "fail_on": "bogus"
            }),
        )
        .unwrap_err();
        assert_eq!(err["error"]["code"], "INVALID_PARAMS");
    }

    #[test]
    fn mcp_bimc_sync_propagates_family_map_errors_and_avoids_double_mapping() {
        use crate::cli_args::{Cli, Commands};
        use clap::Parser;

        let dir = std::env::temp_dir().join(format!(
            "bimmux_mcp_bimc_map_{}_{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(dir.join(".bimmux")).unwrap();
        let bimc_path = dir.join("sample.bimc");
        std::fs::write(&bimc_path, "{}").unwrap();

        let sample_doc = || {
            json!({
                "schema_version": "0.3",
                "units": "mm",
                "elements": [
                    { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
                ],
                "family_definitions": [
                    {
                        "name": "SampleDoor",
                        "category": "door",
                        "parameters": [],
                        "types": {}
                    }
                ]
            })
        };

        // 1. Corrupt .bimmux/family-map.yaml must propagate as an error envelope, not be swallowed.
        std::fs::write(
            dir.join(".bimmux").join("family-map.yaml"),
            ":::not valid yaml::: [",
        )
        .unwrap();
        let err = prepare_bimc_sync_ir(&bimc_path, sample_doc()).unwrap_err();
        assert_eq!(err["ok"], false);
        assert!(err["error"]["code"].as_str().is_some());

        // 2. Valid .bimmux/family-map.yaml applies mapping and emits valid JSON.
        std::fs::write(
            dir.join(".bimmux").join("family-map.yaml"),
            "schema: bimmux.family-map/1\nname: synthetic\nrules:\n  - match:\n      family: SampleDoor\n    target_family: MappedDoor\n",
        )
        .unwrap();
        let serialized = prepare_bimc_sync_ir(&bimc_path, sample_doc())
            .expect("valid family map must succeed");
        let parsed: Value = serde_json::from_str(&serialized).unwrap();
        assert_eq!(
            parsed["family_definitions"][0]["resolve"]["target_family"],
            "MappedDoor"
        );

        // 3. Child command for .bimc sync passes --no-auto-map (preventing double/wrong-dir mapping)
        //    and resolves relative shared_params against MCP CWD before changing child_cwd.
        let parent_dir = resolve_bimc_parent_dir(&bimc_path).expect("resolved bimc parent dir");
        assert_eq!(
            std::fs::canonicalize(&parent_dir).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );

        let sync_args = json!({
            "mode": "plan",
            "ir_path": bimc_path.to_string_lossy(),
            "shared_params": "rel/shared_params.txt"
        });
        let req = sync_preflight(&sync_args).expect("valid plan preflight");
        let abs_sp = resolve_shared_params_for_child_cwd(&sync_args, true)
            .expect("resolved absolute shared_params");
        assert!(
            Path::new(&abs_sp).is_absolute(),
            "expected absolute shared_params path when changing child cwd, got '{}'",
            abs_sp
        );

        let cmd = build_sync_command_with_options(
            "bimmux".into(),
            &sync_args,
            &req,
            "-".into(),
            true,
            Some(abs_sp.clone()),
        );
        assert!(cmd.contains(&"--no-auto-map".to_string()));
        assert!(cmd.windows(2).any(|w| w == ["--shared-params", &abs_sp]));

        let cli = Cli::try_parse_from(&cmd).expect("bimc sync child command must parse via clap");
        match cli.command {
            Commands::Plan {
                no_auto_map,
                shared_params,
                ..
            } => {
                assert!(no_auto_map);
                assert_eq!(shared_params, Some(PathBuf::from(&abs_sp)));
            }
            _ => panic!("expected Commands::Plan"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
