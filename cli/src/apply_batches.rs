//! Applies a large model to Revit in several calls (ARC-119).
//!
//! The daemon commits what it finished within the time budget and returns a resume token. Finished
//! parts stay in the model, so an interrupted run goes on from there when the same command is repeated.

use std::fs;

use serde_json::{json, Map, Value};

use crate::cmd_sync::{apply_pipe_timeout_ms, check_rpc_ok, pipe_err, prepare_ir_rpc_params};
use crate::errors::CliError;
use crate::pipe;

pub(crate) const DEFAULT_BATCH_SECONDS: u64 = 30;

/// Parts in a row without any progress after which the apply stops with an error instead of looping forever.
const MAX_IDLE_PARTS: u32 = 3;

/// One line about a finished part. It goes to stderr, so `--json` output on stdout stays clean.
pub(crate) fn progress_line(batch: &Value) -> String {
    let n = |k: &str| batch[k].as_u64().unwrap_or(0);
    let elements = format!("{}/{} elements are in the model", n("elements_done"), n("elements_total"));
    if n("families_done") < n("families_total") {
        return format!(
            "Applied part: families prepared {0}/{2}, loaded {1}/{2}; {3}...",
            n("families_prepared"), n("families_done"), n("families_total"), elements
        );
    }
    format!("Applied part: {elements}...")
}

/// Progress of a part, or `None` for an older daemon that does not report families.
fn progress_of(batch: &Value) -> Option<(u64, u64, u64)> {
    Some((
        batch["elements_done"].as_u64()?,
        batch["families_prepared"].as_u64()?,
        batch["families_done"].as_u64()?,
    ))
}

/// Sends `apply` until the daemon reports the model as complete and returns one merged response.
/// `batch_seconds == 0` applies everything in one transaction. `on_progress` gets the state of every unfinished part.
pub(crate) fn call_apply(
    pipe_name: &str,
    ir_doc: &Value,
    mut base_params: Map<String, Value>,
    timeout_ms: u64,
    batch_seconds: u64,
    mut on_progress: impl FnMut(&Value),
) -> Result<Value, CliError> {
    base_params.insert("timeout_ms".into(), json!(timeout_ms));
    if batch_seconds > 0 {
        let budget_ms = batch_seconds.saturating_mul(1000).min(timeout_ms / 2).max(1);
        base_params.insert("batch_budget_ms".into(), json!(budget_ms));
    }
    let (mut params, tmp) = prepare_ir_rpc_params(ir_doc, base_params)?;
    if tmp.is_some() {
        // The same file serves every call; it is removed below.
        params["delete_after_read"] = Value::Bool(false);
    }
    let res = run_batches(&mut params, &mut on_progress, |p| {
        pipe::call_pipe(pipe_name, "apply", p.clone(), apply_pipe_timeout_ms(timeout_ms))
            .map_err(pipe_err)
    });
    if let Some(tmp) = tmp {
        let _ = fs::remove_file(tmp);
    }
    res
}

fn run_batches(
    params: &mut Value,
    on_progress: &mut impl FnMut(&Value),
    mut call: impl FnMut(&Value) -> Result<Value, CliError>,
) -> Result<Value, CliError> {
    let mut merged: Option<Value> = None;
    let mut last_progress = None;
    let mut idle_parts = 0;
    loop {
        let resp = match call(params).and_then(|r| check_rpc_ok(&r).map(|_| r)) {
            Ok(r) => r,
            Err(e) => return Err(with_applied_parts(e, merged.as_ref())),
        };
        let batch = resp["result"]["batch"].clone();
        match merged.as_mut() {
            Some(acc) => merge_response(acc, resp),
            None => merged = Some(resp),
        }
        if batch["complete"].as_bool() != Some(false) {
            break;
        }
        on_progress(&batch);
        let progress = progress_of(&batch);
        idle_parts = if progress.is_some() && progress == last_progress { idle_parts + 1 } else { 0 };
        last_progress = progress;
        if idle_parts >= MAX_IDLE_PARTS {
            let err = CliError::new(
                5,
                "APPLY_STALLED",
                format!("{MAX_IDLE_PARTS} parts in a row added nothing to the model. {}", progress_line(&batch)),
            );
            return Err(with_applied_parts(err, merged.as_ref()));
        }
        params["resume"] = batch["resume"].clone();
        // Later parts must land in the document the first part went to, even if another one becomes active.
        if let Some(title) = merged.as_ref().and_then(|m| m["result"]["document"].as_str()) {
            if params["expected_doc"].as_str().unwrap_or("").is_empty() {
                params["expected_doc"] = json!(title);
            }
        }
    }
    let mut out = merged.unwrap_or(Value::Null);
    if let Some(b) = out["result"]["batch"].as_object_mut() {
        b.remove("resume");
        b.remove("stopped_at");
    }
    Ok(out)
}

/// Adds the parts that are already in the model to an error of a later part.
fn with_applied_parts(err: CliError, merged: Option<&Value>) -> CliError {
    let Some(m) = merged else { return err };
    let batch = &m["result"]["batch"];
    let mut ctx = match err.context.clone() {
        Some(Value::Object(o)) => o,
        Some(other) => Map::from_iter([("detail".to_string(), other)]),
        None => Map::new(),
    };
    ctx.insert(
        "applied_before_error".into(),
        json!({
            "elements_done": batch["elements_done"],
            "elements_total": batch["elements_total"],
            "summary": m["result"]["summary"],
        }),
    );
    let hint = format!(
        "{} of {} elements are already in the model. Run the same command again to continue from there.{}",
        batch["elements_done"].as_u64().unwrap_or(0),
        batch["elements_total"].as_u64().unwrap_or(0),
        err.hint.as_deref().map(|h| format!(" {}", h)).unwrap_or_default()
    );
    err.with_context(Value::Object(ctx)).with_hint(hint)
}

fn merge_response(acc: &mut Value, next: Value) {
    let latency = acc["latency_ms"].as_f64().unwrap_or(0.0) + next["latency_ms"].as_f64().unwrap_or(0.0);
    acc["latency_ms"] = json!(latency);
    append_unique(&mut acc["warnings"], &next["warnings"]);

    let next_res = &next["result"];
    let res = &mut acc["result"];
    if let Some(sum) = next_res["summary"].as_object() {
        for (k, v) in sum.iter().filter(|(k, _)| k.as_str() != "total") {
            let total = res["summary"][k].as_u64().unwrap_or(0) + v.as_u64().unwrap_or(0);
            res["summary"][k] = json!(total);
        }
    }
    if let (Some(a), Some(n)) = (res["results"].as_array_mut(), next_res["results"].as_array()) {
        a.extend(n.iter().cloned());
    }
    merge_shared_params_created(res, &next_res["shared_params_created"]);
    merge_project_info(res, &next_res["project_info"]);
    merge_definitions(res, &next_res["pass0"]);
    merge_drawings(res, &next_res["drawings"]);
    res["batch"] = next_res["batch"].clone();
}

fn merge_drawings(res: &mut Value, next: &Value) {
    if next.is_null() {
        return;
    }
    if res["drawings"].is_null() {
        res["drawings"] = next.clone();
        return;
    }
    let acc = &mut res["drawings"];
    if let Some(next_sum) = next["summary"].as_object() {
        if !acc["summary"].is_object() {
            acc["summary"] = json!({});
        }
        for (k, v) in next_sum {
            let total = acc["summary"][k].as_u64().unwrap_or(0) + v.as_u64().unwrap_or(0);
            acc["summary"][k] = json!(total);
        }
    }
    if let Some(next_results) = next["results"].as_array() {
        if !acc["results"].is_array() {
            acc["results"] = json!([]);
        }
        if let Some(acc_results) = acc["results"].as_array_mut() {
            acc_results.extend(next_results.iter().cloned());
        }
    }
}

fn merge_shared_params_created(res: &mut Value, next: &Value) {
    let Some(next_arr) = next.as_array() else { return };
    if next_arr.is_empty() {
        return;
    }
    if !res["shared_params_created"].is_array() {
        res["shared_params_created"] = json!([]);
    }
    let acc = res["shared_params_created"].as_array_mut().unwrap();
    for item in next_arr {
        let name = item["name"].as_str().unwrap_or("");
        if let Some(existing) = acc.iter_mut().find(|e| {
            e["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        }) {
            if let (Some(ecats), Some(ncats)) = (
                existing["categories"].as_array_mut(),
                item["categories"].as_array(),
            ) {
                for c in ncats {
                    if !ecats.contains(c) {
                        ecats.push(c.clone());
                    }
                }
            }
            if existing["action"].as_str() != Some("created")
                && item["action"].as_str() == Some("created")
            {
                existing["action"] = json!("created");
            }
        } else {
            acc.push(item.clone());
        }
    }
}

fn merge_project_info(res: &mut Value, next: &Value) {
    if next.is_null() {
        return;
    }
    if res["project_info"].is_null() || next["action"].as_str() == Some("updated") {
        res["project_info"] = next.clone();
    }
}

/// A family loaded in an earlier part is reported as "noop" later: the first real action wins.
fn merge_definitions(res: &mut Value, next: &Value) {
    if next.is_null() {
        return;
    }
    if res["pass0"].is_null() {
        res["pass0"] = next.clone();
        return;
    }
    let acc = &mut res["pass0"];
    for k in ["materials_created", "system_types_created"] {
        acc[k] = json!(acc[k].as_u64().unwrap_or(0) + next[k].as_u64().unwrap_or(0));
    }
    if let (Some(a), Some(n)) = (acc["families"].as_array_mut(), next["families"].as_array()) {
        for fam in n {
            match a.iter_mut().find(|f| f["key"] == fam["key"]) {
                None => a.push(fam.clone()),
                Some(old) if old["action"] == "noop" => *old = fam.clone(),
                Some(_) => {}
            }
        }
    }
}

fn append_unique(acc: &mut Value, next: &Value) {
    let Some(n) = next.as_array() else { return };
    if !acc.is_array() {
        *acc = json!([]);
    }
    let a = acc.as_array_mut().unwrap();
    for w in n {
        if w["source"].as_str() == Some("parameter_applier")
            && w["code"].as_str() == Some("PARAMETER_NOT_FOUND_OR_READ_ONLY")
        {
            let param_name = w["parameter"].as_str().unwrap_or("");
            if let Some(existing) = a.iter_mut().find(|e| {
                e["source"].as_str() == Some("parameter_applier")
                    && e["code"].as_str() == Some("PARAMETER_NOT_FOUND_OR_READ_ONLY")
                    && e["parameter"]
                        .as_str()
                        .is_some_and(|p| p.eq_ignore_ascii_case(param_name))
            }) {
                let total = existing["count"].as_u64().unwrap_or(0)
                    + w["count"].as_u64().unwrap_or(0);
                existing["count"] = json!(total);
                let mut keys: Vec<String> = existing["sync_keys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
                for k in w["sync_keys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if keys.len() >= 5 {
                        break;
                    }
                    if !keys.iter().any(|x| x == k) {
                        keys.push(k.to_string());
                    }
                }
                let sample = if total > keys.len() as u64 {
                    format!("e.g. {}, ...", keys.join(", "))
                } else {
                    keys.join(", ")
                };
                let elem_word = if total == 1 { "element" } else { "elements" };
                existing["sync_keys"] = json!(keys);
                existing["message"] = json!(format!(
                    "Parameter '{}' not found or read-only on {} {} ({}).",
                    param_name, total, elem_word, sample
                ));
                continue;
            }
        }
        if !a.contains(w) {
            a.push(w.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(done: u64, complete: bool, created: u64, families: Value) -> Value {
        json!({
            "ok": true, "latency_ms": 10.0,
            "warnings": [{ "message": "same" }],
            "result": {
                "document": "Model A",
                "summary": { "created": created, "failed": 0, "total": 5 },
                "results": (0..created).map(|i| json!({ "sync_key": format!("{done}-{i}") })).collect::<Vec<_>>(),
                "pass0": { "materials_created": 1, "system_types_created": 0, "families": families },
                "batch": {
                    "complete": complete, "elements_done": done, "elements_total": 5,
                    "resume": { "next_index": done }
                }
            }
        })
    }

    #[test]
    fn continues_from_the_resume_token_and_merges_the_parts() {
        let mut params = json!({ "expected_doc": "" });
        let mut parts = vec![
            part(5, true, 3, json!([{ "key": "a", "action": "noop" }, { "key": "b", "action": "loaded_cache" }])),
            part(2, false, 2, json!([{ "key": "a", "action": "compiled_tier2" }])),
        ];
        let mut seen = Vec::new();
        let mut progress = Vec::new();
        let out = run_batches(&mut params, &mut |b| progress.push((b["elements_done"].as_u64().unwrap(), b["elements_total"].as_u64().unwrap())), |p| {
            seen.push(p.clone());
            Ok(parts.pop().unwrap())
        })
        .unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0]["resume"].is_null());
        assert_eq!(seen[1]["resume"]["next_index"], 2);
        assert_eq!(seen[1]["expected_doc"], "Model A");
        assert_eq!(progress, vec![(2, 5)]);
        let res = &out["result"];
        assert_eq!(res["summary"]["created"], 5);
        assert_eq!(res["summary"]["total"], 5);
        assert_eq!(res["results"].as_array().unwrap().len(), 5);
        assert_eq!(res["pass0"]["families"][0]["action"], "compiled_tier2");
        assert_eq!(res["pass0"]["families"].as_array().unwrap().len(), 2);
        assert_eq!(res["batch"]["complete"], true);
        assert!(res["batch"].get("resume").is_none());
        assert_eq!(out["warnings"].as_array().unwrap().len(), 1);
        assert_eq!(out["latency_ms"], 20.0);
    }

    #[test]
    fn stops_when_parts_make_no_progress() {
        let stuck = json!({ "ok": true, "result": { "summary": {}, "batch": {
            "complete": false, "elements_done": 0, "elements_total": 9,
            "families_prepared": 4, "families_done": 1, "families_total": 8, "resume": { "next_index": 0 }
        } } });
        let mut calls = 0;
        let err = run_batches(&mut json!({}), &mut |_| {}, |_| {
            calls += 1;
            Ok(stuck.clone())
        })
        .unwrap_err();
        assert_eq!(err.code, "APPLY_STALLED");
        assert_eq!(calls, 1 + MAX_IDLE_PARTS);
        assert!(progress_line(&stuck["result"]["batch"]).contains("families prepared 4/8, loaded 1/8"));
    }

    #[test]
    fn an_older_daemon_without_batches_is_called_once() {
        let mut params = json!({});
        let mut calls = 0;
        run_batches(&mut params, &mut |_| {}, |_| {
            calls += 1;
            Ok(json!({ "ok": true, "result": { "summary": {} } }))
        })
        .unwrap();
        assert_eq!(calls, 1);
    }

    #[test]
    fn an_error_in_a_later_part_tells_what_is_already_applied() {
        let mut params = json!({});
        let mut first = true;
        let err = run_batches(&mut params, &mut |_| {}, |_| {
            if std::mem::take(&mut first) {
                Ok(part(2, false, 2, json!([])))
            } else {
                Ok(json!({ "ok": false, "error": {
                    "code": "REVIT_UI_TIMEOUT", "message": "timeout", "hint": "Wait.",
                    "context": { "timeout_status": { "still_running_in_revit": true } }
                } }))
            }
        })
        .unwrap_err();
        let ctx = err.context.clone().unwrap();
        assert_eq!(err.code, "REVIT_UI_TIMEOUT");
        assert_eq!(ctx["applied_before_error"]["elements_done"], 2);
        assert_eq!(ctx["applied_before_error"]["summary"]["created"], 2);
        assert_eq!(ctx["timeout_status"]["still_running_in_revit"], true);
        assert!(err.hint.as_deref().unwrap().starts_with("2 of 5 elements are already in the model."));
    }

    #[test]
    fn arc143_only_patterns_are_preserved_across_batched_parts_and_resume() {
        let mut params = json!({
            "expected_doc": "",
            "prune": true,
            "only_patterns": ["door/*", "wall/W1"]
        });
        let mut parts = vec![
            part(5, true, 3, json!([])),
            part(2, false, 2, json!([])),
        ];
        let mut seen = Vec::new();
        run_batches(&mut params, &mut |_| {}, |p| {
            seen.push(p.clone());
            Ok(parts.pop().unwrap())
        })
        .unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0]["only_patterns"], json!(["door/*", "wall/W1"]));
        assert_eq!(seen[1]["only_patterns"], json!(["door/*", "wall/W1"]));
        assert_eq!(seen[1]["resume"]["next_index"], 2);
    }

    #[test]
    fn arc198_batches_preserve_shared_params_and_merge_created_project_info_and_warnings() {
        let mut params = json!({
            "expected_doc": "",
            "shared_params": "C:\\params\\sp.txt"
        });
        let part1 = json!({
            "ok": true, "latency_ms": 10.0,
            "warnings": [{
                "source": "parameter_applier",
                "severity": "warning",
                "code": "PARAMETER_NOT_FOUND_OR_READ_ONLY",
                "parameter": "MissingA",
                "count": 3,
                "sync_keys": ["w/1", "w/2", "w/3"],
                "message": "Parameter 'MissingA' not found or read-only on 3 elements (w/1, w/2, w/3)."
            }],
            "result": {
                "document": "Model A",
                "summary": { "created": 2, "failed": 0, "total": 5 },
                "results": [],
                "shared_params_created": [
                    { "name": "Test_Code", "binding": "instance", "action": "created", "categories": ["OST_Walls"] }
                ],
                "project_info": { "action": "updated", "updated": 2, "unchanged": 0, "total": 2 },
                "batch": {
                    "complete": false, "elements_done": 2, "elements_total": 5,
                    "resume": { "next_index": 2, "project_info_done": true }
                }
            }
        });
        let part2 = json!({
            "ok": true, "latency_ms": 12.0,
            "warnings": [{
                "source": "parameter_applier",
                "severity": "warning",
                "code": "PARAMETER_NOT_FOUND_OR_READ_ONLY",
                "parameter": "MissingA",
                "count": 4,
                "sync_keys": ["w/4", "w/5", "w/6", "w/7"],
                "message": "Parameter 'MissingA' not found or read-only on 4 elements (w/4, w/5, w/6, w/7)."
            }],
            "result": {
                "document": "Model A",
                "summary": { "created": 3, "failed": 0, "total": 5 },
                "results": [],
                "shared_params_created": [
                    { "name": "Test_Code", "binding": "instance", "action": "categories_added", "categories": ["OST_Floors"] }
                ],
                "batch": { "complete": true, "elements_done": 5, "elements_total": 5 }
            }
        });
        let mut parts = vec![part2, part1];
        let mut seen = Vec::new();
        let out = run_batches(&mut params, &mut |_| {}, |p| {
            seen.push(p.clone());
            Ok(parts.pop().unwrap())
        })
        .unwrap();

        assert_eq!(seen[0]["shared_params"], "C:\\params\\sp.txt");
        assert_eq!(seen[1]["shared_params"], "C:\\params\\sp.txt");
        assert_eq!(seen[1]["resume"]["project_info_done"], true);

        let sp = out["result"]["shared_params_created"].as_array().unwrap();
        assert_eq!(sp.len(), 1);
        assert_eq!(sp[0]["action"], "created");
        assert_eq!(sp[0]["categories"], json!(["OST_Walls", "OST_Floors"]));
        assert_eq!(out["result"]["project_info"]["updated"], 2);

        let warns = out["warnings"].as_array().unwrap();
        assert_eq!(warns.len(), 1);
        assert_eq!(warns[0]["count"], 7);
        assert_eq!(warns[0]["sync_keys"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn arc214_batches_preserve_drawings_summary_and_failures() {
        let mut params = json!({ "expected_doc": "" });
        let part1 = json!({
            "ok": true, "latency_ms": 10.0,
            "warnings": [],
            "result": {
                "document": "Model A",
                "summary": { "created": 2, "failed": 0, "total": 4 },
                "results": [
                    { "sync_key": "wall/1", "action": "created" },
                    { "sync_key": "wall/2", "action": "created" }
                ],
                "batch": {
                    "complete": false, "elements_done": 2, "elements_total": 4,
                    "resume": { "next_index": 2 }
                }
            }
        });
        let part2 = json!({
            "ok": true, "latency_ms": 15.0,
            "warnings": [{
                "source": "drawings",
                "severity": "error",
                "code": "DRAWING_UNSUPPORTED",
                "sync_key": "tag/1",
                "message": "Unsupported drawing item kind 'tag'."
            }],
            "result": {
                "document": "Model A",
                "summary": { "created": 2, "failed": 0, "total": 4 },
                "results": [
                    { "sync_key": "wall/3", "action": "created" },
                    { "sync_key": "wall/4", "action": "created" }
                ],
                "drawings": {
                    "summary": {
                        "created": 2,
                        "updated": 0,
                        "adopted": 1,
                        "deleted": 0,
                        "skipped": 0,
                        "failed": 1,
                        "annotation_types": 3
                    },
                    "results": [
                        { "sync_key": "view/L1", "kind": "floor_plan", "action": "adopted" },
                        { "sync_key": "note/1", "kind": "text_note", "action": "created" },
                        { "sync_key": "line/1", "kind": "detail_line", "action": "created" },
                        { "sync_key": "tag/1", "kind": "tag", "action": "failed", "error_code": "DRAWING_UNSUPPORTED" }
                    ]
                },
                "batch": { "complete": true, "elements_done": 4, "elements_total": 4 }
            }
        });
        let mut parts = vec![part2, part1];
        let out = run_batches(&mut params, &mut |_| {}, |_| Ok(parts.pop().unwrap())).unwrap();

        let drw = &out["result"]["drawings"];
        assert!(drw.is_object(), "result.drawings must survive multi-batch merge");
        assert_eq!(drw["summary"]["created"], 2);
        assert_eq!(drw["summary"]["adopted"], 1);
        assert_eq!(drw["summary"]["failed"], 1);
        assert_eq!(drw["summary"]["annotation_types"], 3);
        assert_eq!(drw["results"].as_array().unwrap().len(), 4);
    }
}
