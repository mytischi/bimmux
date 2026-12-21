//! Live Revit target discovery, Guard controls, Pull, and 4-Gate safe Sync (Plan -> plan_ticket -> Apply).

use crate::pipeline::make_cmd;
use crate::state::{generate_token, now_secs, sha256_hex, AppState, PlanTicket, PLAN_TICKET_TTL_SECS};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

#[derive(Debug, Deserialize)]
pub struct RevitPlanReq {
    pub project_id: String,
    pub target_pid: u32,
    pub expected_doc: String,
    #[serde(default)]
    pub prune: bool,
    #[serde(default = "default_true")]
    pub fallback_types: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct RevitApplyReq {
    pub ticket: String,
    #[serde(default)]
    pub confirm_deletes: bool,
}

#[derive(Debug, Deserialize)]
pub struct RevitGuardReq {
    pub action: String, // "lock" | "unlock"
    pub doc_pattern: String,
}

#[derive(Debug, Deserialize)]
pub struct RevitPullReq {
    pub target_pid: u32,
    pub expected_doc: Option<String>,
    pub out_path: String,
    #[serde(default = "default_true")]
    pub quantities: bool,
    #[serde(default = "default_true")]
    pub inserts_as_instances: bool,
}

pub async fn poll_revit_targets(state: Arc<AppState>) -> Value {
    // In-process Named Pipe discovery via `bimmux-rpc` (zero `bimmux.exe` subprocess spawns).
    // Uses fast <2ms background-thread `ping`, and caches Revit UI-thread `info` per
    // `(pid, live_active_document)` so idle polling never floods Revit's UI thread or events.jsonl.
    let cached_snapshot: std::collections::HashMap<u32, (Option<String>, Value)> =
        state.revit_info_cache.lock().await.clone();

    let (res, updated_cache) = tokio::task::spawn_blocking(move || {
        let live_targets = bimmux_rpc::pipe::probe_targets().unwrap_or_default();
        let guards_cfg = bimmux_rpc::guards::load_guards_config();
        let mut next_cache: std::collections::HashMap<u32, (Option<String>, Value)> =
            std::collections::HashMap::new();
        let mut items = Vec::new();

        for t in live_targets.into_iter().filter(|t| t.alive) {
            let pid = t.meta.pid;
            let active_doc = t
                .live_active_document
                .clone()
                .or_else(|| t.meta.active_document.clone());

            let mut info_val = match cached_snapshot.get(&pid) {
                Some((prev_doc, prev_info)) if prev_doc == &active_doc => prev_info.clone(),
                _ => bimmux_rpc::pipe::call_pipe(
                    &t.meta.pipe_name,
                    "info",
                    json!({ "timeout_ms": 1500, "strict_ui": false }),
                    2500,
                )
                .unwrap_or_else(|_| {
                    json!({
                        "ok": true,
                        "result": {
                            "active_doc": active_doc.clone().unwrap_or_default(),
                            "is_workshared": false,
                            "is_read_only": false,
                            "read_only_guarded": false,
                        }
                    })
                }),
            };

            // Normalize `active_doc` + refresh live `read_only_guarded` flag without touching Revit UI thread.
            if let Some(res_obj) = info_val.get_mut("result").and_then(Value::as_object_mut) {
                let doc_name = res_obj
                    .get("active_doc")
                    .or_else(|| res_obj.get("active_document"))
                    .and_then(Value::as_str)
                    .map(String::from)
                    .or_else(|| active_doc.clone())
                    .unwrap_or_default();
                res_obj.insert("active_doc".to_string(), Value::String(doc_name.clone()));
                let guarded = bimmux_rpc::guards::is_doc_guarded(
                    &guards_cfg,
                    pid,
                    t.meta.revit_version.as_deref(),
                    (!doc_name.is_empty()).then_some(doc_name.as_str()),
                );
                res_obj.insert("read_only_guarded".to_string(), Value::Bool(guarded));
            }

            next_cache.insert(pid, (active_doc, info_val.clone()));

            items.push(json!({
                "pid": pid,
                "revit_version": t.meta.revit_version,
                "pipe_name": t.meta.pipe_name,
                "ping_ms": t.ping_ms,
                "info": info_val,
            }));
        }

        (json!({ "ok": true, "targets": items }), next_cache)
    })
    .await
    .unwrap_or_else(|_| (json!({ "ok": true, "targets": [] }), std::collections::HashMap::new()));

    *state.revit_info_cache.lock().await = updated_cache;
    *state.revit_targets.write().await = res.clone();
    state.emit_ws("revit.targets", None, res.clone());
    res
}

pub async fn run_revit_guard(state: Arc<AppState>, req: RevitGuardReq) -> Result<Value, String> {
    let is_unlock = req.action == "unlock";
    let sub = if is_unlock { "unlock" } else { "lock" };
    let doc = req.doc_pattern.trim().to_string();
    if doc.is_empty() {
        return Err("Document pattern is required.".to_string());
    }
    let doc_clone = doc.clone();
    let cfg = tokio::task::spawn_blocking(move || {
        if is_unlock {
            bimmux_rpc::guards::unlock_guard(Some(&doc_clone), None, None, false)
        } else {
            bimmux_rpc::guards::lock_guard(Some(&doc_clone), None, None)
        }
    })
    .await
    .map_err(|e| e.to_string())??;

    let res = json!({
        "ok": true,
        "path": bimmux_rpc::guards::guards_file_path().to_string_lossy(),
        "guards": cfg
    });

    let _ = poll_revit_targets(state.clone()).await;
    state
        .push_activity("info", None, format!("Revit guard {}: {}", sub, req.doc_pattern))
        .await;
    Ok(res)
}

/// Gate 1-3: Require explicit target PID + expected_doc, check workshared/guard state,
/// execute `bimmux plan`, and issue a short-lived signed `plan_ticket`.
pub async fn run_revit_plan(state: Arc<AppState>, req: RevitPlanReq) -> Result<Value, String> {
    if req.target_pid == 0 {
        return Err("Select an explicit Revit PID target before planning.".to_string());
    }
    if req.expected_doc.trim().is_empty() {
        return Err("Explicit expected_doc pinning is mandatory before Plan/Apply.".to_string());
    }

    let (ir_doc, root_dir) = {
        let map = state.projects.read().await;
        let rt = map
            .get(&req.project_id)
            .ok_or_else(|| format!("Project '{}' not found", req.project_id))?;
        (
            rt.ir_doc
                .clone()
                .ok_or_else(|| "Project IR not loaded yet".to_string())?,
            PathBuf::from(&rt.summary.root_dir),
        )
    };

    let ir_bytes = serde_json::to_vec(&ir_doc).unwrap_or_default();
    let ir_sha = sha256_hex(&ir_bytes);
    let bin = state.bimmux_bin.clone();
    let pid_arg = format!("pid:{}", req.target_pid);
    let doc_arg = req.expected_doc.clone();
    let prune = req.prune;
    let fallback = req.fallback_types;

    let plan_json = tokio::task::spawn_blocking(move || {
        let mut args = vec![
            "--target".to_string(),
            pid_arg,
            "--doc".to_string(),
            doc_arg,
            "plan".to_string(),
            "-".to_string(),
            "--json".to_string(),
        ];
        if prune {
            args.push("--prune".to_string());
        }
        if fallback {
            args.push("--fallback-types".to_string());
        }
        let mut child = make_cmd(&bin)
            .args(&args)
            .current_dir(&root_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed spawning bimmux plan: {}", e))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&ir_bytes);
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        serde_json::from_slice::<Value>(&out.stdout).map_err(|e| {
            format!(
                "bimmux plan failed: {} ({})",
                e,
                String::from_utf8_lossy(&out.stderr).trim()
            )
        })
    })
    .await
    .map_err(|e| e.to_string())??;

    // Check if the target Revit document is workshared or guarded (Gate 2)
    let is_guarded_or_workshared = {
        let targets = state.revit_targets.read().await;
        targets
            .get("targets")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|t| t.get("pid").and_then(Value::as_u64) == Some(req.target_pid as u64))
            })
            .map(|t| {
                let info = t.get("info").and_then(|i| i.get("result")).unwrap_or(t);
                info.get("read_only_guarded").and_then(Value::as_bool) == Some(true)
                    || info.get("is_workshared").and_then(Value::as_bool) == Some(true)
                    || info.get("is_read_only").and_then(Value::as_bool) == Some(true)
            })
            .unwrap_or(false)
    };

    let delete_count = plan_json
        .get("result")
        .and_then(|r| r.get("summary"))
        .and_then(|s| s.get("delete"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;

    let ticket_id = generate_token();
    let ticket = PlanTicket {
        ticket: ticket_id.clone(),
        project_id: req.project_id.clone(),
        ir_sha256: ir_sha,
        target_pid: req.target_pid,
        expected_doc: req.expected_doc.clone(),
        prune: req.prune,
        fallback_types: req.fallback_types,
        delete_count,
        created_at_secs: now_secs(),
    };

    {
        let mut store = state.plan_tickets.lock().await;
        let now = now_secs();
        store.retain(|_, v| now.saturating_sub(v.created_at_secs) <= PLAN_TICKET_TTL_SECS);
        store.insert(ticket_id.clone(), ticket);
    }

    state
        .push_activity(
            "info",
            Some(&req.project_id),
            format!("Revit plan ready for '{}' (pid:{})", req.expected_doc, req.target_pid),
        )
        .await;

    Ok(json!({
        "ok": true,
        "plan": plan_json,
        "plan_ticket": ticket_id,
        "expires_in_s": PLAN_TICKET_TTL_SECS,
        "delete_count": delete_count,
        "requires_delete_confirm": req.prune && delete_count > 0,
        "workshared_or_guarded": is_guarded_or_workshared,
    }))
}

/// Gate 4: Validate short-lived `plan_ticket`, verify IR hash hasn't drifted since Plan,
/// verify explicit delete confirmation if `--prune`, and run `bimmux apply`.
pub async fn run_revit_apply(state: Arc<AppState>, req: RevitApplyReq) -> Result<Value, String> {
    let ticket = {
        let mut store = state.plan_tickets.lock().await;
        store
            .remove(&req.ticket)
            .ok_or_else(|| "Invalid or expired plan_ticket. Run Plan first.".to_string())?
    };

    if now_secs().saturating_sub(ticket.created_at_secs) > PLAN_TICKET_TTL_SECS {
        return Err("plan_ticket expired (>120s). Run a fresh Plan before Apply.".to_string());
    }
    if ticket.prune && ticket.delete_count > 0 && !req.confirm_deletes {
        return Err(format!(
            "Explicit delete confirmation required to prune {} tracked element(s).",
            ticket.delete_count
        ));
    }

    let (ir_doc, root_dir) = {
        let map = state.projects.read().await;
        let rt = map
            .get(&ticket.project_id)
            .ok_or_else(|| "Project no longer open".to_string())?;
        (
            rt.ir_doc
                .clone()
                .ok_or_else(|| "Project IR missing".to_string())?,
            PathBuf::from(&rt.summary.root_dir),
        )
    };

    let ir_bytes = serde_json::to_vec(&ir_doc).unwrap_or_default();
    if sha256_hex(&ir_bytes) != ticket.ir_sha256 {
        return Err("Model IR changed since Plan was generated. Run a fresh Plan first.".to_string());
    }

    let bin = state.bimmux_bin.clone();
    let pid_arg = format!("pid:{}", ticket.target_pid);
    let doc_arg = ticket.expected_doc.clone();
    let prune = ticket.prune;
    let fallback = ticket.fallback_types;

    let apply_json = tokio::task::spawn_blocking(move || {
        let mut args = vec![
            "--target".to_string(),
            pid_arg,
            "--doc".to_string(),
            doc_arg,
            "apply".to_string(),
            "-".to_string(),
            "--json".to_string(),
        ];
        if prune {
            args.push("--prune".to_string());
        }
        if fallback {
            args.push("--fallback-types".to_string());
        }
        let mut child = make_cmd(&bin)
            .args(&args)
            .current_dir(&root_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed spawning bimmux apply: {}", e))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&ir_bytes);
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        serde_json::from_slice::<Value>(&out.stdout).map_err(|e| {
            format!(
                "bimmux apply failed: {} ({})",
                e,
                String::from_utf8_lossy(&out.stderr).trim()
            )
        })
    })
    .await
    .map_err(|e| e.to_string())??;

    state
        .push_activity(
            "ok",
            Some(&ticket.project_id),
            format!("Applied to Revit '{}' (pid:{})", ticket.expected_doc, ticket.target_pid),
        )
        .await;
    Ok(apply_json)
}

pub async fn run_revit_pull(state: Arc<AppState>, req: RevitPullReq) -> Result<Value, String> {
    if req.target_pid == 0 {
        return Err("Select a Revit PID target.".to_string());
    }
    let bin = state.bimmux_bin.clone();
    let out_path = PathBuf::from(req.out_path.trim());
    let pid_arg = format!("pid:{}", req.target_pid);
    let doc_arg = req.expected_doc.clone().unwrap_or_default();

    let res = tokio::task::spawn_blocking(move || {
        let mut args = vec!["--target".to_string(), pid_arg];
        if !doc_arg.is_empty() {
            args.push("--doc".to_string());
            args.push(doc_arg);
        }
        args.push("pull".to_string());
        if req.quantities {
            args.push("--quantities".to_string());
        }
        if req.inserts_as_instances {
            args.push("--inserts-as-instances".to_string());
        }
        args.push("--out".to_string());
        args.push(out_path.to_string_lossy().to_string());
        let out = make_cmd(&bin)
            .args(&args)
            .output()
            .map_err(|e| format!("Failed spawning bimmux pull: {}", e))?;
        if !out.status.success() {
            return Err(format!(
                "bimmux pull failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(json!({ "ok": true, "out": out_path.to_string_lossy() }))
    })
    .await
    .map_err(|e| e.to_string())??;

    state
        .push_activity("ok", None, format!("Pulled Revit model -> {}", req.out_path))
        .await;
    Ok(res)
}

pub async fn run_revit_capture(
    state: Arc<AppState>,
    target_pid: u32,
    expected_doc: &str,
) -> Result<Vec<u8>, String> {
    let bin = state.bimmux_bin.clone();
    let pid_arg = format!("pid:{}", target_pid);
    let doc_arg = expected_doc.to_string();
    let tmp_png = std::env::temp_dir().join(format!("bimmux_cap_{}.png", now_secs()));
    let tmp_str = tmp_png.to_string_lossy().to_string();

    tokio::task::spawn_blocking(move || {
        let mut args = vec!["--target".to_string(), pid_arg];
        if !doc_arg.is_empty() {
            args.push("--doc".to_string());
            args.push(doc_arg);
        }
        args.extend(["capture".to_string(), "--out".to_string(), tmp_str]);
        let out = make_cmd(&bin)
            .args(&args)
            .output()
            .map_err(|e| format!("Failed spawning bimmux capture: {}", e))?;
        if !out.status.success() || !tmp_png.is_file() {
            return Err(format!(
                "bimmux capture failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let bytes = std::fs::read(&tmp_png).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&tmp_png);
        Ok(bytes)
    })
    .await
    .map_err(|e| e.to_string())?
}
