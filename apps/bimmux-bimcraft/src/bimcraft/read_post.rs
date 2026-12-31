use super::family_emit::is_roundtrip_meta_param;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) const LOSSY_SIMPLIFICATION_CODES: &[&str] = &[
    "BIMCRAFT_FORM_CURVE_TESSELLATED",
    "BIMCRAFT_WALL_PROFILE_UNSUPPORTED",
    "BIMCRAFT_WALL_SWEEP_UNSUPPORTED",
    "BIMCRAFT_ROOF_SLOPE_UNSUPPORTED",
    "BIMCRAFT_FAMILY_PARAMETRIC_DROPPED",
    "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
    "BIMCRAFT_CURTAIN_MULLION_SHIFT",
    "BIMCRAFT_CURTAIN_MIXED_MULLIONS",
    "BIMCRAFT_CURTAIN_SIMPLIFIED",
    "BIMCRAFT_RAILING_EXTRA_HOSTS_UNSUPPORTED",
    "BIMCRAFT_RAILING_SURFACE_HOST_UNSUPPORTED",
    "BIMCRAFT_RAILING_STAIR_HOST_APPROXIMATED",
];

pub(super) fn collect_mullion_names_in_curtain_layout(
    layout: &Value,
    guid_to_name: &HashMap<String, String>,
    out: &mut BTreeSet<String>,
) {
    let resolve = |raw: &str| -> String {
        guid_to_name
            .get(raw)
            .cloned()
            .unwrap_or_else(|| raw.to_string())
    };
    for grid_key in ["vertical", "horizontal"] {
        if let Some(rows) = layout.get(grid_key).and_then(Value::as_array) {
            for row in rows {
                if let Some(cells) = row.as_array() {
                    for cell in cells {
                        if let Some(t) = cell.get("type").and_then(Value::as_str) {
                            out.insert(resolve(t));
                        }
                    }
                }
            }
        }
    }
    if let Some(borders) = layout.get("borders").and_then(Value::as_object) {
        for side_val in borders.values() {
            if let Some(t) = side_val.get("type").and_then(Value::as_str) {
                out.insert(resolve(t));
            }
        }
    }
}

pub(super) fn stamp_lossy_tags_and_summary(
    root: &Map<String, Value>,
    guid_to_name: &HashMap<String, String>,
    system_types_out: &[Value],
    elements_out: &mut [Value],
    diagnostics_out: &mut Vec<Value>,
) {
    let mut by_sync_key: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_bimc_id: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_fam_name: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_fam_key: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_curtain_wall_type: HashMap<String, Vec<usize>> = HashMap::new();

    for (idx, el) in elements_out.iter().enumerate() {
        if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
            by_sync_key.entry(sk.to_string()).or_default().push(idx);
        }
        if let Some(ext) = el.get("extensions").and_then(Value::as_object) {
            if let Some(bid) = ext.get("bimcraft_id").and_then(Value::as_str) {
                by_bimc_id.entry(bid.to_string()).or_default().push(idx);
            }
            if let Some(bf) = ext.get("bimcraft_family").and_then(Value::as_str) {
                by_fam_name.entry(bf.to_string()).or_default().push(idx);
            }
        }
        if let Some(fname) = el.get("family_name").and_then(Value::as_str) {
            by_fam_name.entry(fname.to_string()).or_default().push(idx);
        }
        if let Some(fref) = el.get("family_ref").and_then(Value::as_str) {
            by_fam_key.entry(fref.to_string()).or_default().push(idx);
        }
        if el.get("kind").and_then(Value::as_str) == Some("wall")
            && el.get("curtain").is_some()
        {
            if let Some(tn) = el.get("type_name").and_then(Value::as_str) {
                by_curtain_wall_type
                    .entry(tn.to_string())
                    .or_default()
                    .push(idx);
            }
        }
    }

    // Map each BIMCraft mullion type name -> set of curtain wall type names that use it.
    let mut mullion_to_wall_types: HashMap<String, BTreeSet<String>> = HashMap::new();
    if let Some(wtypes) = root
        .get("types")
        .and_then(|t| t.get("wall"))
        .and_then(Value::as_object)
    {
        for (wt_name, wt_val) in wtypes {
            if let Some(layout) = wt_val.get("curtain").filter(|v| v.is_object()) {
                let mut mnames = BTreeSet::new();
                collect_mullion_names_in_curtain_layout(layout, guid_to_name, &mut mnames);
                for mn in mnames {
                    mullion_to_wall_types
                        .entry(mn)
                        .or_default()
                        .insert(wt_name.clone());
                }
            }
        }
    }
    for st in system_types_out {
        if st.get("kind").and_then(Value::as_str) != Some("wall") {
            continue;
        }
        let Some(wt_name) = st.get("name").and_then(Value::as_str) else {
            continue;
        };
        if let Some(mulls) = st
            .get("curtain")
            .and_then(|c| c.get("mullions"))
            .and_then(Value::as_object)
        {
            for mval in mulls.values().filter_map(Value::as_str) {
                mullion_to_wall_types
                    .entry(mval.to_string())
                    .or_default()
                    .insert(wt_name.to_string());
                if let Some((base, _)) = mval.rsplit_once(" (") {
                    mullion_to_wall_types
                        .entry(base.to_string())
                        .or_default()
                        .insert(wt_name.to_string());
                }
            }
        }
    }

    let mut per_element_reasons: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    let mut per_element_messages: BTreeMap<usize, Vec<String>> = BTreeMap::new();

    for diag in diagnostics_out.iter() {
        let Some(code) = diag.get("code").and_then(Value::as_str) else {
            continue;
        };
        if !LOSSY_SIMPLIFICATION_CODES.contains(&code) {
            continue;
        }
        let msg = diag
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(code)
            .trim()
            .to_string();
        let metrics = diag.get("metrics").and_then(Value::as_object);
        let mut targets: BTreeSet<usize> = BTreeSet::new();

        if let Some(sk) = metrics
            .and_then(|m| m.get("sync_key"))
            .and_then(Value::as_str)
            .or_else(|| diag.get("sync_key").and_then(Value::as_str))
        {
            if let Some(idxs) = by_sync_key.get(sk) {
                targets.extend(idxs.iter().copied());
            }
        }
        if targets.is_empty() {
            if let Some(bid) = metrics
                .and_then(|m| m.get("bimcraft_id"))
                .and_then(Value::as_str)
            {
                if let Some(idxs) = by_bimc_id.get(bid) {
                    targets.extend(idxs.iter().copied());
                }
            }
        }

        if matches!(
            code,
            "BIMCRAFT_FORM_CURVE_TESSELLATED"
                | "BIMCRAFT_FAMILY_PARAMETRIC_DROPPED"
                | "BIMCRAFT_UNSUPPORTED_FAMILY_FORM"
        ) {
            if let Some(fkey) = metrics
                .and_then(|m| m.get("family_key"))
                .and_then(Value::as_str)
            {
                if let Some(idxs) = by_fam_key.get(fkey) {
                    targets.extend(idxs.iter().copied());
                }
            }
            for k in ["family", "family_name"] {
                if let Some(fname) = metrics.and_then(|m| m.get(k)).and_then(Value::as_str) {
                    if let Some(idxs) = by_fam_name.get(fname) {
                        targets.extend(idxs.iter().copied());
                    }
                }
            }
        } else if code == "BIMCRAFT_CURTAIN_MULLION_SHIFT" {
            if let Some(mtypes) = metrics
                .and_then(|m| m.get("types"))
                .and_then(Value::as_array)
            {
                for mt in mtypes.iter().filter_map(Value::as_str) {
                    if let Some(wtypes) = mullion_to_wall_types.get(mt) {
                        for wt in wtypes {
                            if let Some(idxs) = by_curtain_wall_type.get(wt) {
                                targets.extend(idxs.iter().copied());
                            }
                        }
                    }
                }
            }
        } else if code == "BIMCRAFT_CURTAIN_MIXED_MULLIONS" {
            if let Some(wtypes) = metrics
                .and_then(|m| m.get("types"))
                .and_then(Value::as_array)
            {
                for wt in wtypes.iter().filter_map(Value::as_str) {
                    if let Some(idxs) = by_curtain_wall_type.get(wt) {
                        targets.extend(idxs.iter().copied());
                    }
                }
            }
        }

        for idx in targets {
            per_element_reasons
                .entry(idx)
                .or_default()
                .insert(code.to_string());
            let msgs = per_element_messages.entry(idx).or_default();
            if !msg.is_empty() && !msgs.contains(&msg) {
                msgs.push(msg.clone());
            }
        }
    }

    if per_element_reasons.is_empty() {
        return;
    }

    let mut counts_by_reason: BTreeMap<String, usize> = BTreeMap::new();
    for (&idx, reasons) in &per_element_reasons {
        for r in reasons {
            *counts_by_reason.entry(r.clone()).or_insert(0) += 1;
        }
        let reasons_vec: Vec<String> = reasons.iter().cloned().collect();
        let summary = per_element_messages
            .get(&idx)
            .map(|m| m.join("; "))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| reasons_vec.join(", "));
        let lossy_obj = json!({
            "reasons": reasons_vec,
            "summary": summary,
        });
        if let Some(obj) = elements_out.get_mut(idx).and_then(Value::as_object_mut) {
            obj.insert("lossy".to_string(), lossy_obj.clone());
            let ext_entry = obj
                .entry("extensions".to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(ext_obj) = ext_entry.as_object_mut() {
                ext_obj.insert("lossy".to_string(), lossy_obj);
            }
        }
    }

    let total_simplified = per_element_reasons.len();
    let breakdown = counts_by_reason
        .iter()
        .map(|(code, count)| format!("{code}: {count}"))
        .collect::<Vec<_>>()
        .join(", ");
    diagnostics_out.push(json!({
        "filter": "bimmux-bimcraft",
        "level": "warn",
        "code": "BIMCRAFT_LOSSY_SUMMARY",
        "message": format!(
            "Simplified {total_simplified} element(s) during BIMCraft -> IR conversion ({breakdown})."
        ),
        "metrics": {
            "simplified_elements": total_simplified,
            "counts_by_reason": counts_by_reason,
        }
    }));
}

pub(super) const MULLION_PARAM_PREFIX: &str = "mullion__";
pub(super) const PANEL_PARAM_PREFIX: &str = "panel__";

/// BIMCraft parameter names hold only letters, digits, `_` and spaces, so a panel type name is spelled with these.
pub(super) fn curtain_type_in_param_name(type_name: &str) -> String {
    let mut out = String::new();
    for c in type_name.chars() {
        match c {
            '+' => out.push_str("plus"),
            '-' => out.push_str("minus"),
            c if c.is_alphanumeric() || c == '_' || c == ' ' => out.push(c),
            _ => out.push('_'),
        }
    }
    out
}

/// Moves `mullion__X`, `panel__X` and `panel__<type>__X` of a curtain wall from its parameters to its curtain object.
pub(super) fn split_curtain_part_params(out_el: &mut Map<String, Value>, project: &Map<String, Value>) {
    if !out_el.get("curtain").is_some_and(Value::is_object) {
        return;
    }
    let Some(params) = out_el.get_mut("parameters").and_then(Value::as_object_mut) else {
        return;
    };
    let part_names: Vec<String> = params
        .keys()
        .filter(|k| k.starts_with(MULLION_PARAM_PREFIX) || k.starts_with(PANEL_PARAM_PREFIX))
        .cloned()
        .collect();
    if part_names.is_empty() {
        return;
    }
    // A cell holds a panel type or a basic wall type.
    let known_types: Vec<(String, String)> = ["curtain_panel", "wall"]
        .iter()
        .filter_map(|c| project.get("types")?.get(*c)?.as_object())
        .flat_map(|m| m.keys())
        .map(|name| (format!("{}__", curtain_type_in_param_name(name)), name.clone()))
        .collect();

    let mut mullions = Map::new();
    let mut panels = Map::new();
    let mut by_type: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for name in part_names {
        let Some(v) = params.remove(&name) else {
            continue;
        };
        if let Some(sub) = name.strip_prefix(MULLION_PARAM_PREFIX) {
            mullions.insert(sub.to_string(), v);
            continue;
        }
        let rest = &name[PANEL_PARAM_PREFIX.len()..];
        let longest = known_types
            .iter()
            .filter(|(enc, _)| rest.len() > enc.len() && rest.starts_with(enc.as_str()))
            .map(|(enc, _)| enc.len())
            .max();
        if let Some(len) = longest {
            for (_, type_name) in known_types
                .iter()
                .filter(|(enc, _)| enc.len() == len && rest.starts_with(enc.as_str()))
            {
                by_type
                    .entry(type_name.clone())
                    .or_default()
                    .insert(rest[len..].to_string(), v.clone());
            }
        } else if let Some((type_name, sub)) = rest.rsplit_once("__") {
            // Unknown type: kept, so that `apply` can warn about it.
            by_type
                .entry(type_name.to_string())
                .or_default()
                .insert(sub.to_string(), v);
        } else {
            panels.insert(rest.to_string(), v);
        }
    }
    if params.is_empty() {
        out_el.remove("parameters");
    }
    let Some(cw) = out_el.get_mut("curtain").and_then(Value::as_object_mut) else {
        return;
    };
    if !mullions.is_empty() {
        cw.insert("mullion_parameters".to_string(), Value::Object(mullions));
    }
    if !panels.is_empty() {
        cw.insert("panel_parameters".to_string(), Value::Object(panels));
    }
    if !by_type.is_empty() {
        cw.insert("panel_parameters_by_type".to_string(), json!(by_type));
    }
}

pub(super) fn attach_bimcraft_params(
    out_el: &mut Map<String, Value>,
    src_el: &Value,
    guid_to_name: &HashMap<String, String>,
) {
    let mut params = Map::new();
    if let Some(mark) = src_el.get("mark").and_then(Value::as_str) {
        if !mark.is_empty() {
            params.insert("Mark".to_string(), json!(mark));
        }
    }
    if let Some(p_obj) = src_el.get("params").and_then(Value::as_object) {
        for (k, v) in p_obj {
            let p_name = guid_to_name.get(k).cloned().unwrap_or_else(|| k.clone());
            if is_roundtrip_meta_param(&p_name) {
                continue;
            }
            if v.is_string() || v.is_number() || v.is_boolean() {
                params.insert(p_name, v.clone());
            }
        }
    }
    if !params.is_empty() {
        out_el.insert("parameters".to_string(), Value::Object(params));
    }
}

/// Record of a 3D model element that genuinely could not be converted and was omitted from
/// `elements[]` during `bimmux-bimcraft read` (ARC-250).
#[derive(Debug, Clone)]
pub(super) struct SkippedBimcElement {
    pub(super) bimcraft_id: String,
    pub(super) kind: String,
    pub(super) sync_key: Option<String>,
    pub(super) reason: String,
}

/// Emit one explicit `BIMCRAFT_ELEMENT_SKIPPED` diagnostic per omitted model element and one
/// grouped `BIMCRAFT_SKIPPED_SUMMARY` diagnostic whenever at least one element was skipped.
pub(super) fn emit_skipped_element_diagnostics(
    skipped: &[SkippedBimcElement],
    diagnostics_out: &mut Vec<Value>,
) {
    if skipped.is_empty() {
        return;
    }

    let mut counts_by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut bimcraft_ids: Vec<String> = Vec::with_capacity(skipped.len());

    for item in skipped {
        *counts_by_kind.entry(item.kind.clone()).or_insert(0) += 1;
        bimcraft_ids.push(item.bimcraft_id.clone());

        let mut metrics = Map::new();
        metrics.insert("bimcraft_id".to_string(), json!(item.bimcraft_id));
        metrics.insert("kind".to_string(), json!(item.kind));
        metrics.insert("reason".to_string(), json!(item.reason));
        if let Some(ref sk) = item.sync_key {
            metrics.insert("sync_key".to_string(), json!(sk));
        }

        let mut diag = Map::new();
        diag.insert("filter".to_string(), json!("bimmux-bimcraft"));
        diag.insert("level".to_string(), json!("warn"));
        diag.insert("code".to_string(), json!("BIMCRAFT_ELEMENT_SKIPPED"));
        if let Some(ref sk) = item.sync_key {
            diag.insert("sync_key".to_string(), json!(sk));
        }
        diag.insert("reason".to_string(), json!(item.reason));
        diag.insert(
            "message".to_string(),
            json!(format!(
                "Skipped {} '{}' during BIMCraft -> IR conversion: {}.",
                item.kind, item.bimcraft_id, item.reason
            )),
        );
        diag.insert("metrics".to_string(), Value::Object(metrics));
        diagnostics_out.push(Value::Object(diag));
    }

    let skipped_count = skipped.len();
    let breakdown = counts_by_kind
        .iter()
        .map(|(k, c)| format!("{k}: {c}"))
        .collect::<Vec<_>>()
        .join(", ");
    diagnostics_out.push(json!({
        "filter": "bimmux-bimcraft",
        "level": "warn",
        "code": "BIMCRAFT_SKIPPED_SUMMARY",
        "message": format!(
            "Skipped {skipped_count} model element(s) during BIMCraft -> IR conversion ({breakdown})."
        ),
        "metrics": {
            "skipped_count": skipped_count,
            "counts_by_kind": counts_by_kind,
            "bimcraft_ids": bimcraft_ids,
        }
    }));
}

/// Count skipped model elements reported in an IR document's `diagnostics[]`.
pub(super) fn count_skipped_elements_in_ir(ir: &Value) -> usize {
    let Some(diags) = ir.get("diagnostics").and_then(Value::as_array) else {
        return 0;
    };
    if let Some(summary) = diags
        .iter()
        .find(|d| d.get("code").and_then(Value::as_str) == Some("BIMCRAFT_SKIPPED_SUMMARY"))
    {
        if let Some(n) = summary
            .get("metrics")
            .and_then(|m| m.get("skipped_count"))
            .and_then(Value::as_u64)
        {
            return n as usize;
        }
    }
    diags
        .iter()
        .filter(|d| d.get("code").and_then(Value::as_str) == Some("BIMCRAFT_ELEMENT_SKIPPED"))
        .count()
}
