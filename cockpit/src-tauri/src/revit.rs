//! Live Revit target discovery, Guard controls, Pull, and 4-Gate safe Sync (Plan -> plan_ticket -> Apply).

use crate::pipeline::make_cmd;
use crate::state::{
    generate_token, now_secs, sha256_hex, AppState, PlanTicket, ProjectSourceRuntime,
    ProjectTabRuntime, PLAN_TICKET_TTL_SECS,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

#[derive(Debug, Deserialize)]
pub struct RevitPlanReq {
    pub project_id: String,
    #[serde(default)]
    pub source_id: Option<String>,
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

/// Resolve exactly ONE editable source for Revit Plan/Apply, enforcing all federation guardrails:
/// - Multi-source projects must resolve to a single explicit/editable source (never merged IR).
/// - Reference / `.ifc` sources are refused unless explicitly marked `sync_role == "editable"`.
/// - `prune: true` in multi-source projects requires an explicit `source_id`.
pub(crate) fn resolve_revit_sync_source<'a>(
    rt: &'a ProjectTabRuntime,
    requested_sid: Option<&str>,
    prune: bool,
) -> Result<&'a ProjectSourceRuntime, String> {
    let clean_req = requested_sid.map(str::trim).filter(|s| !s.is_empty());
    let is_multi = rt.sources.len() > 1;

    if is_multi && prune && clean_req.is_none() {
        return Err(
            "Prune is blocked in multi-model projects unless scoped to one explicit editable source."
                .to_string(),
        );
    }

    let src = if let Some(sid) = clean_req {
        rt.sources
            .iter()
            .find(|s| s.summary.id == sid)
            .ok_or_else(|| format!("Source '{}' not found in project.", sid))?
    } else if !is_multi {
        rt.sources
            .first()
            .ok_or_else(|| "Project has no loaded source.".to_string())?
    } else {
        // Multi-source default: primary source if editable, else unique editable source, else refuse.
        if let Some(primary) = rt
            .sources
            .iter()
            .find(|s| s.summary.id == rt.summary.primary_source_id && s.summary.sync_role == "editable")
        {
            primary
        } else {
            let editables: Vec<&ProjectSourceRuntime> = rt
                .sources
                .iter()
                .filter(|s| s.summary.sync_role == "editable")
                .collect();
            if editables.len() == 1 {
                editables[0]
            } else {
                return Err(
                    "Multi-model project requires selecting one explicit editable source before Revit sync."
                        .to_string(),
                );
            }
        }
    };

    if src.summary.sync_role != "editable" {
        return Err(format!(
            "Source '{}' ({}) is marked as '{}' (read-only reference) and cannot sync to Revit. Change its sync role to 'editable' in Models panel if intentional.",
            src.summary.label, src.summary.kind, src.summary.sync_role
        ));
    }

    Ok(src)
}

/// Gate 1-3: Require explicit target PID + expected_doc, resolve single editable source,
/// check workshared/guard/project read_only state, execute `bimmux plan`, and issue a short-lived `plan_ticket`.
pub async fn run_revit_plan(state: Arc<AppState>, req: RevitPlanReq) -> Result<Value, String> {
    if req.target_pid == 0 {
        return Err("Select an explicit Revit PID target before planning.".to_string());
    }
    if req.expected_doc.trim().is_empty() {
        return Err("Explicit expected_doc pinning is mandatory before Plan/Apply.".to_string());
    }

    let (ir_doc, root_dir, resolved_source_id, resolved_source_label, project_read_only, is_multi) = {
        let map = state.projects.read().await;
        let rt = map
            .get(&req.project_id)
            .ok_or_else(|| format!("Project '{}' not found", req.project_id))?;
        let src = resolve_revit_sync_source(rt, req.source_id.as_deref(), req.prune)?;
        let ir = src
            .ir_doc
            .clone()
            .ok_or_else(|| format!("Source '{}' IR not loaded yet", src.summary.label))?;
        (
            ir,
            PathBuf::from(&rt.summary.root_dir),
            src.summary.id.clone(),
            src.summary.label.clone(),
            rt.summary.target_mode.eq_ignore_ascii_case("read_only"),
            rt.sources.len() > 1,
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
        source_id: resolved_source_id.clone(),
        multi_source: is_multi,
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
            format!(
                "Revit plan ready for '{}' [{}] (pid:{})",
                req.expected_doc, resolved_source_label, req.target_pid
            ),
        )
        .await;

    Ok(json!({
        "ok": true,
        "plan": plan_json,
        "plan_ticket": ticket_id,
        "source_id": resolved_source_id,
        "source_label": resolved_source_label,
        "expires_in_s": PLAN_TICKET_TTL_SECS,
        "delete_count": delete_count,
        "requires_delete_confirm": req.prune && (delete_count > 0 || is_multi),
        "workshared_or_guarded": is_guarded_or_workshared || project_read_only,
        "project_read_only": project_read_only,
    }))
}

/// Gate 4: Validate short-lived `plan_ticket`, enforce `target.mode != read_only`, verify exact
/// `source_id` & single-source IR hash haven't drifted since Plan, verify delete confirm, and apply.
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
    if ticket.prune && (ticket.delete_count > 0 || ticket.multi_source) && !req.confirm_deletes {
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
        if rt.summary.target_mode.eq_ignore_ascii_case("read_only") {
            return Err(
                "Project .bimmux/project.yaml sets target.mode = read_only. Revit Apply is blocked."
                    .to_string(),
            );
        }
        let src = rt
            .sources
            .iter()
            .find(|s| s.summary.id == ticket.source_id)
            .ok_or_else(|| {
                format!(
                    "Planned source '{}' is no longer in this project. Run a fresh Plan.",
                    ticket.source_id
                )
            })?;
        if src.summary.sync_role != "editable" {
            return Err(format!(
                "Source '{}' is now marked '{}' (read-only). Revit Apply is blocked.",
                src.summary.label, src.summary.sync_role
            ));
        }
        (
            src.ir_doc
                .clone()
                .ok_or_else(|| "Planned source IR missing".to_string())?,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ProjectSourceSummary, ProjectTabSummary};

    fn make_source(id: &str, kind: &str, role: &str, ir: Value) -> ProjectSourceRuntime {
        ProjectSourceRuntime {
            summary: ProjectSourceSummary {
                id: id.to_string(),
                label: id.to_uppercase(),
                path: format!("{}.{}", id, kind),
                kind: kind.to_string(),
                discipline: "arch".to_string(),
                sync_role: role.to_string(),
                order: 0,
                watching: false,
                offset_mm: [0.0, 0.0, 0.0],
                rotation_deg: 0.0,
                revision: 1,
                geom_etag: "g".to_string(),
                meta_etag: "m".to_string(),
                loading: false,
                stale: false,
                last_error: None,
                elements_count: 1,
                bbox_min_m: None,
                bbox_max_m: None,
                has_bpv1: false,
            },
            ir_doc: Some(Arc::new(ir)),
            prebuilt_meshes: None,
            basepoint: None,
            metrics_facts: None,
            bpv1_bytes: None,
            bpv1_origin_m: None,
            bpv1_offset_mm: [0.0, 0.0, 0.0],
            bpv1_rotation_deg: 0.0,
            bpv1_key_prefix: None,
            bpv1_geom_etag: String::new(),
            scene_json: None,
            scene_meta_etag: String::new(),
            scene_offset_mm: [0.0, 0.0, 0.0],
            scene_rotation_deg: 0.0,
            scene_key_prefix: None,
            scene_label: String::new(),
            scene_discipline: String::new(),
            skipped_without_geometry: 0,
            run_argv: Vec::new(),
        }
    }

    fn make_runtime(target_mode: &str, sources: Vec<ProjectSourceRuntime>) -> ProjectTabRuntime {
        let primary = sources.first().map(|s| s.summary.id.clone()).unwrap_or_default();
        let summary = ProjectTabSummary {
            id: "p-test".to_string(),
            name: "Test".to_string(),
            root_dir: ".".to_string(),
            source_path: "ar.ir.json".to_string(),
            source_kind: "ir".to_string(),
            sources: sources.iter().map(|s| s.summary.clone()).collect(),
            primary_source_id: primary,
            coord_warning: None,
            target_mode: target_mode.to_string(),
            metrics_source_id: None,
            has_project_yaml: true,
            dashboard_path: None,
            config_layers: Vec::new(),
            preset: "iso-9836".to_string(),
            story_height_mm: 3000.0,
            watching: false,
            revision: 1,
            geom_etag: "g".to_string(),
            meta_etag: "m".to_string(),
            loading: false,
            last_error: None,
            metrics_error: None,
            git_branch: None,
            compare_project_id: None,
            baseline_path: None,
            target_revit_pid: None,
            target_doc: None,
            has_untrusted_scripts: false,
            elements_count: sources.len(),
            clashes_total: 0,
            clashes_errors: 0,
            drawings_sheets_count: 0,
            drawings_defects_count: 0,
            issues_open: 0,
            updated_at_ms: 0,
            scene_ready: true,
            scene_revision: 1,
        };
        ProjectTabRuntime {
            summary,
            sources,
            project_origin_m: [0.0, 0.0, 0.0],
            ir_doc: None,
            baseline_ir_doc: None,
            scene_json: None,
            bpv1_bytes: None,
            metrics_report: None,
            metrics_cache: Default::default(),
            clash_report: None,
            map_check_report: None,
            drawings_summary: None,
            dashboard_yaml: Value::Null,
            config_sig: String::new(),
            config_dependencies: Vec::new(),
            controls_schema: None,
            history: Default::default(),
            untrusted_scripts: Vec::new(),
        }
    }

    #[test]
    fn revit_guardrails_block_reference_ifc_and_unscoped_multi_prune() {
        let ar = make_source("ar", "ir", "editable", json!({"elements":[{"sync_key":"w1"}]}));
        let mep_ifc = make_source("mep", "ifc", "reference", json!({"elements":[{"sync_key":"p1"}]}));
        let rt = make_runtime("writable", vec![ar, mep_ifc]);

        // Reference IFC source is blocked even if explicitly requested
        let err_ref = resolve_revit_sync_source(&rt, Some("mep"), false).unwrap_err();
        assert!(err_ref.contains("reference"), "got: {}", err_ref);

        // Unscoped prune in multi-source project is blocked
        let err_prune = resolve_revit_sync_source(&rt, None, true).unwrap_err();
        assert!(err_prune.contains("Prune is blocked"), "got: {}", err_prune);

        // Explicit editable source resolves cleanly (even with prune=true; apply still requires confirm_deletes)
        let ok_src = resolve_revit_sync_source(&rt, Some("ar"), true).unwrap();
        assert_eq!(ok_src.summary.id, "ar");
    }

    #[tokio::test]
    async fn revit_apply_enforces_project_read_only_and_source_id_ir_hash_binding() {
        let ir_ar = json!({"schema_version":"0.2","units":"mm","elements":[{"sync_key":"w1"}]});
        let ir_kr = json!({"schema_version":"0.2","units":"mm","elements":[{"sync_key":"c1"}]});
        let sha_ar = sha256_hex(&serde_json::to_vec(&ir_ar).unwrap());

        // 1. target.mode == "read_only" blocks Apply!
        let state = AppState::new("t".to_string(), None);
        let rt_ro = make_runtime(
            "read_only",
            vec![make_source("ar", "ir", "editable", ir_ar.clone())],
        );
        state.projects.write().await.insert("p-test".to_string(), rt_ro);
        state.plan_tickets.lock().await.insert(
            "tk-ro".to_string(),
            PlanTicket {
                ticket: "tk-ro".to_string(),
                project_id: "p-test".to_string(),
                source_id: "ar".to_string(),
                multi_source: false,
                ir_sha256: sha_ar.clone(),
                target_pid: 1234,
                expected_doc: "Model.rvt".to_string(),
                prune: false,
                fallback_types: true,
                delete_count: 0,
                created_at_secs: now_secs(),
            },
        );
        let err_ro = run_revit_apply(
            state.clone(),
            RevitApplyReq {
                ticket: "tk-ro".to_string(),
                confirm_deletes: false,
            },
        )
        .await
        .unwrap_err();
        assert!(err_ro.contains("read_only"), "got: {}", err_ro);

        // 2. IR drift on planned source_id blocks Apply!
        {
            let mut map = state.projects.write().await;
            let rt = map.get_mut("p-test").unwrap();
            rt.summary.target_mode = "writable".to_string();
            rt.sources[0].ir_doc = Some(Arc::new(ir_kr));
        }
        state.plan_tickets.lock().await.insert(
            "tk-drift".to_string(),
            PlanTicket {
                ticket: "tk-drift".to_string(),
                project_id: "p-test".to_string(),
                source_id: "ar".to_string(),
                multi_source: false,
                ir_sha256: sha_ar,
                target_pid: 1234,
                expected_doc: "Model.rvt".to_string(),
                prune: false,
                fallback_types: true,
                delete_count: 0,
                created_at_secs: now_secs(),
            },
        );
        let err_drift = run_revit_apply(
            state.clone(),
            RevitApplyReq {
                ticket: "tk-drift".to_string(),
                confirm_deletes: false,
            },
        )
        .await
        .unwrap_err();
        assert!(err_drift.contains("IR changed"), "got: {}", err_drift);

        // 3. Multi-source prune requires explicit confirm_deletes!
        state.plan_tickets.lock().await.insert(
            "tk-prune".to_string(),
            PlanTicket {
                ticket: "tk-prune".to_string(),
                project_id: "p-test".to_string(),
                source_id: "ar".to_string(),
                multi_source: true,
                ir_sha256: "any".to_string(),
                target_pid: 1234,
                expected_doc: "Model.rvt".to_string(),
                prune: true,
                fallback_types: true,
                delete_count: 0,
                created_at_secs: now_secs(),
            },
        );
        let err_confirm = run_revit_apply(
            state.clone(),
            RevitApplyReq {
                ticket: "tk-prune".to_string(),
                confirm_deletes: false,
            },
        )
        .await
        .unwrap_err();
        assert!(err_confirm.contains("confirmation required"), "got: {}", err_confirm);
    }
}
