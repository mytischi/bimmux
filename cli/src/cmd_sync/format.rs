//! Human-readable output formatters for `plan` and `apply`.

use crate::errors::CliError;
use serde_json::Value;

pub(crate) fn format_failed_elements_lines(
    failed_elements: &Value,
    include_keep_going_hint: bool,
) -> Vec<String> {
    let Some(arr) = failed_elements.as_array() else {
        return Vec::new();
    };
    if arr.is_empty() {
        return Vec::new();
    }

    let mut group_order: Vec<String> = Vec::new();
    let mut groups: std::collections::HashMap<String, Vec<&Value>> =
        std::collections::HashMap::new();

    for item in arr {
        let raw_kind = item
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let kind = if raw_kind.is_empty() {
            "unknown".to_string()
        } else {
            raw_kind.to_string()
        };
        if !groups.contains_key(&kind) {
            group_order.push(kind.clone());
        }
        groups.entry(kind).or_default().push(item);
    }

    let mut lines = Vec::new();
    lines.push(format!("  Failed elements ({}):", arr.len()));
    for kind in &group_order {
        let Some(items) = groups.get(kind) else {
            continue;
        };
        lines.push(format!("    [{}] ({}):", kind, items.len()));
        for item in items {
            let sk = item
                .get("sync_key")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("(unknown)");
            let code = item
                .get("code")
                .or_else(|| item.get("error_code"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("REVIT_API_ERROR");
            let msg = item
                .get("message")
                .or_else(|| item.get("error"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if msg.is_empty() {
                lines.push(format!("      - {} [{}]", sk, code));
            } else {
                lines.push(format!("      - {} [{}]: {}", sk, code, msg));
            }
        }
    }
    if include_keep_going_hint {
        lines.push(
            "  Hint: pass --keep-going to commit valid elements while skipping failures."
                .to_string(),
        );
    }
    lines
}

pub fn format_failed_elements_error_extra(err: &CliError) -> Option<String> {
    let failed = err
        .context
        .as_ref()
        .and_then(|c| c.get("failed_elements"))?;
    let hint_already_mentions = err
        .hint
        .as_deref()
        .is_some_and(|h| h.contains("--keep-going"));
    let lines = format_failed_elements_lines(failed, !hint_already_mentions);
    if lines.is_empty() {
        return None;
    }
    let mut out = lines.join("\n");
    out.push('\n');
    Some(out)
}

pub(crate) fn format_plan_lossy_line(res: &Value) -> Option<String> {
    res.get("lossy_summary")
        .and_then(bimmux_ir::format_lossy_summary_line)
}

pub(crate) fn format_plan_family_actions_lines(res: &Value) -> Vec<String> {
    let Some(arr) = res.get("family_actions").and_then(Value::as_array) else {
        return Vec::new();
    };
    if arr.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(arr.len() + 2);
    lines.push(format!("  Families ({}):", arr.len()));
    lines.push(format!(
        "    {:<30} {:<15} {:>9}  {}",
        "family", "action", "instances", "bbox_diff_mm"
    ));
    for item in arr {
        let family = item
            .get("family")
            .and_then(Value::as_str)
            .unwrap_or("?");
        let action = item
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("?");
        let count = item
            .get("instance_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let diff_str = match item.get("bbox_diff_mm") {
            Some(Value::Object(d)) => {
                let dx = d.get("dx_mm").and_then(Value::as_f64).unwrap_or(0.0);
                let dy = d.get("dy_mm").and_then(Value::as_f64).unwrap_or(0.0);
                let dz = d.get("dz_mm").and_then(Value::as_f64).unwrap_or(0.0);
                let orig = d
                    .get("origin_delta_mm")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let swapped = if d.get("orientation_swapped").and_then(Value::as_bool) == Some(true)
                {
                    " [rotated]"
                } else {
                    ""
                };
                format!(
                    "dx={:.1}, dy={:.1}, dz={:.1}, origin={:.1}{}",
                    dx, dy, dz, orig, swapped
                )
            }
            Some(Value::Number(n)) => n
                .as_f64()
                .map(|v| format!("{:.1}", v))
                .unwrap_or_else(|| "-".to_string()),
            _ => "-".to_string(),
        };
        lines.push(format!(
            "    {:<30} {:<15} {:>9}  {}",
            family, action, count, diff_str
        ));
    }
    lines
}

pub(crate) fn format_baseline_diff_lines(res: &Value) -> Vec<String> {
    let Some(bd) = res.get("baseline_diff").and_then(Value::as_object) else {
        return Vec::new();
    };
    let summary = bd.get("summary").and_then(Value::as_object);
    let unchanged = summary
        .and_then(|s| s.get("unchanged"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let changed = summary
        .and_then(|s| s.get("changed"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let added = summary
        .and_then(|s| s.get("added"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let removed = summary
        .and_then(|s| s.get("removed"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let explicit_deletes = summary
        .and_then(|s| s.get("explicit_deletes"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let mut lines = Vec::new();
    lines.push(format!(
        "  Baseline diff: ={} unchanged (skipped), ~{} changed, +{} added, -{} removed ({} explicit delete(s))",
        unchanged, changed, added, removed, explicit_deletes
    ));
    if let Some(changed_arr) = bd.get("changed").and_then(Value::as_array) {
        for item in changed_arr.iter().take(15) {
            let sk = item
                .get("sync_key")
                .and_then(Value::as_str)
                .unwrap_or("?");
            let fields: Vec<&str> = item
                .get("changed_fields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let prot: Vec<&str> = item
                .get("protected_fields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let prot_note = if prot.is_empty() {
                String::new()
            } else {
                format!(" [protected: {}]", prot.join(", "))
            };
            lines.push(format!(
                "    ~ {} changed: {}{}",
                sk,
                fields.join(", "),
                prot_note
            ));
        }
    }
    lines
}

pub(crate) fn format_kept_levels_lines(res: &Value) -> Vec<String> {
    let Some(kl) = res.get("kept_levels").and_then(Value::as_object) else {
        return Vec::new();
    };
    let deltas = kl
        .get("level_deltas")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let comp_count = kl
        .get("compensated_elements")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if deltas.is_empty() {
        return vec!["  Kept existing levels (--keep-existing-levels): 0 level elevation delta(s)".to_string()];
    }
    let mut lines = Vec::with_capacity(deltas.len() + 1);
    lines.push(format!(
        "  Kept existing levels (--keep-existing-levels): {} level delta(s), {} element(s) compensated",
        deltas.len(),
        comp_count
    ));
    for d in deltas {
        let name = d
            .get("level_name")
            .and_then(Value::as_str)
            .unwrap_or("?");
        let ir_z = d
            .get("ir_elevation_mm")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let rvt_z = d
            .get("revit_elevation_mm")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let dz = d.get("delta_z_mm").and_then(Value::as_f64).unwrap_or(0.0);
        let elem_cnt = d
            .get("compensated_elements")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mon_tag = if d.get("is_monitored").and_then(Value::as_bool) == Some(true) {
            " [monitored]"
        } else {
            ""
        };
        lines.push(format!(
            "    - {}: IR {:.1} mm vs Revit {:.1} mm (delta {:+.1} mm, {} element(s) compensated){}",
            name, ir_z, rvt_z, dz, elem_cnt, mon_tag
        ));
    }
    lines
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
    for line in format_baseline_diff_lines(res) {
        println!("{}", line);
    }
    for line in format_kept_levels_lines(res) {
        println!("{}", line);
    }
    if let Some(lossy_line) = format_plan_lossy_line(res) {
        println!("  {}", lossy_line);
    }
    for line in format_plan_family_actions_lines(res) {
        println!("{}", line);
    }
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
    for line in format_plan_warnings_lines(&res["warnings"]) {
        println!("{}", line);
    }
    if let Some(sp) = res["shared_params_to_create"].as_array() {
        if !sp.is_empty() {
            println!("  Shared parameters to bind ({}):", sp.len());
            for item in sp {
                let name = item["name"].as_str().unwrap_or("");
                let binding = item["binding"].as_str().unwrap_or("instance");
                let act = item["action"].as_str().unwrap_or("create");
                let cats: Vec<&str> = item["categories"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let sym = if act == "add_categories" { "~" } else { "+" };
                println!("    {} {} ({}): {}", sym, name, binding, cats.join(", "));
            }
        }
    }
    if let Some(pi) = res.get("project_info") {
        if pi["action"].as_str() == Some("update") {
            let changed: Vec<&str> = pi["changed_parameters"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            println!(
                "  ~ project_info ({} parameter(s): {})",
                changed.len(),
                changed.join(", ")
            );
        }
    }
    if let Some(ml) = res["missing_levels"].as_array() {
        if !ml.is_empty() {
            println!("  ! Missing levels: {:?}", ml);
        }
    }
    if let Some(drw) = res.get("drawings").and_then(Value::as_object) {
        let ds = drw.get("summary").unwrap_or(&res["drawings"]);
        println!(
            "  Drawings: +{} create, ~{} update, @{} adopt, -{} delete, ={} noop (views {}, items {})",
            ds["create"].as_u64().unwrap_or(0),
            ds["update"].as_u64().unwrap_or(0),
            ds["adopt"].as_u64().unwrap_or(0),
            ds["delete"].as_u64().unwrap_or(0),
            ds["noop"].as_u64().unwrap_or(0),
            drw.get("views").and_then(Value::as_u64).unwrap_or(0),
            drw.get("items").and_then(Value::as_u64).unwrap_or(0),
        );
    }
    if let Some(only_f) = res.get("only_filter") {
        let matched = only_f["matched_elements"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        let matched_dv = only_f["matched_drawing_views"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        let matched_di = only_f["matched_drawing_items"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        let dep_elems = only_f["added_dependencies"]["elements"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let dep_views = only_f["added_dependencies"]["drawing_views"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if matched_dv > 0 || matched_di > 0 || !dep_views.is_empty() {
            println!(
                "  Filter (--only): {} matched element(s), {} view(s), {} item(s); {} added element(s), {} added view(s)",
                matched,
                matched_dv,
                matched_di,
                dep_elems.len(),
                dep_views.len()
            );
        } else {
            println!(
                "  Filter (--only): {} matched element(s), {} added dependency element(s)",
                matched,
                dep_elems.len()
            );
        }
        if !dep_elems.is_empty() || !dep_views.is_empty() {
            println!("  Added dependencies:");
            for d in dep_elems {
                println!(
                    "    - {} ({}, {})",
                    d["sync_key"].as_str().unwrap_or(""),
                    d["kind"].as_str().unwrap_or(""),
                    d["reason"].as_str().unwrap_or("dependency")
                );
            }
            for d in dep_views {
                println!(
                    "    - {} ({}, {})",
                    d["sync_key"].as_str().unwrap_or(""),
                    d["kind"].as_str().unwrap_or(""),
                    d["reason"].as_str().unwrap_or("view")
                );
            }
        }
        for (label, key) in [
            ("types", "system_types"),
            ("families", "family_definitions"),
            ("materials", "materials"),
            ("annotation_types", "annotation_types"),
        ] {
            if let Some(arr) = only_f["added_dependencies"][key].as_array() {
                if !arr.is_empty() {
                    let names: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                    println!("    - {}: {}", label, names.join(", "));
                }
            }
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
    let partial_tag = if res["partial_success"].as_bool() == Some(true) {
        " [partial]"
    } else {
        ""
    };
    let keep_going = res["keep_going"].as_bool().unwrap_or(false);
    println!(
        "Apply on '{}' ({:.1} ms){}: +{} created, ~{} updated, @{} adopted, ↻{} recreated, -{} deleted, ={} skipped, !{} failed",
        res["document"].as_str().unwrap_or("?"),
        latency_ms,
        partial_tag,
        s["created"].as_u64().unwrap_or(0),
        s["updated"].as_u64().unwrap_or(0),
        s["adopted"].as_u64().unwrap_or(0),
        s["recreated"].as_u64().unwrap_or(0),
        s["deleted"].as_u64().unwrap_or(0),
        s["skipped"].as_u64().unwrap_or(0),
        s["failed"].as_u64().unwrap_or(0),
    );
    for line in format_failed_elements_lines(&res["failed_elements"], !keep_going) {
        println!("{}", line);
    }
    for line in format_baseline_diff_lines(res) {
        println!("{}", line);
    }
    for line in format_kept_levels_lines(res) {
        println!("{}", line);
    }
    if let Some(sp) = res["shared_params_created"].as_array() {
        if !sp.is_empty() {
            let names: Vec<&str> = sp
                .iter()
                .filter_map(|item| item["name"].as_str())
                .take(5)
                .collect();
            let suffix = if sp.len() > 5 { ", ..." } else { "" };
            println!(
                "  Shared params: bound {} parameter(s) ({}{})",
                sp.len(),
                names.join(", "),
                suffix
            );
        }
    }
    if let Some(pi) = res.get("project_info") {
        let upd = pi["updated"].as_u64().unwrap_or(0);
        if upd > 0 {
            println!("  Project info: updated {} parameter(s)", upd);
        }
    }
    if let Some(drw) = res.get("drawings").and_then(Value::as_object) {
        let ds = drw.get("summary").unwrap_or(&res["drawings"]);
        println!(
            "  Drawings: +{} created, ~{} updated, @{} adopted, -{} deleted, ={} skipped, !{} failed",
            ds["created"].as_u64().unwrap_or(0),
            ds["updated"].as_u64().unwrap_or(0),
            ds["adopted"].as_u64().unwrap_or(0),
            ds["deleted"].as_u64().unwrap_or(0),
            ds["skipped"].as_u64().unwrap_or(0),
            ds["failed"].as_u64().unwrap_or(0),
        );
    }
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

pub(crate) fn format_plan_warnings_lines(warnings: &Value) -> Vec<String> {
    let Some(arr) = warnings.as_array() else {
        return Vec::new();
    };
    if arr.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    lines.push(format!("  Warnings ({}):", arr.len()));
    for w in arr.iter().take(15) {
        let code = w["code"].as_str().unwrap_or("");
        let code_part = if code.is_empty() {
            String::new()
        } else {
            format!(" ({})", code)
        };
        let sk = w["sync_key"].as_str().unwrap_or("");
        let sk_part = if sk.is_empty() {
            String::new()
        } else {
            format!("{} ", sk)
        };
        lines.push(format!(
            "    [{}]{} {}{}",
            w["severity"].as_str().unwrap_or("warn"),
            code_part,
            sk_part,
            w["message"].as_str().unwrap_or("")
        ));
        if let Some(hint) = w["hint"].as_str() {
            if !hint.is_empty() {
                lines.push(format!("      hint: {}", hint));
            }
        }
    }
    lines
}
