//! Structured lossy-simplification metadata on Scene/BIM IR elements (ARC-244).
//!
//! Elements may declare lossy simplification via top-level `el["lossy"]` or
//! `el["extensions"]["lossy"]`, accepting either `true` or an object
//! `{ "reasons": ["..."], "summary": "..." }`.

use crate::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// Normalized lossy simplification metadata extracted from a single IR element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LossyInfo {
    pub reasons: Vec<String>,
    pub summary: Option<String>,
}

/// Aggregated lossy simplification summary across an IR document or element slice.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LossySummary {
    pub count: usize,
    pub by_reason: BTreeMap<String, usize>,
    pub sync_keys: Vec<String>,
}

impl LossySummary {
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Returns reasons sorted by descending count, then alphabetically by reason key.
    pub fn sorted_reasons(&self) -> Vec<(&str, usize)> {
        let mut pairs: Vec<(&str, usize)> = self
            .by_reason
            .iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect();
        pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        pairs
    }

    /// Concise human-readable plan summary line:
    /// `Lossy: 12 element(s) simplified (8 curtain_mullion_override, 4 form_curve_tessellated)`
    pub fn format_human_line(&self) -> Option<String> {
        if self.count == 0 {
            return None;
        }
        let breakdown = self.format_reason_breakdown(usize::MAX);
        if breakdown.is_empty() {
            Some(format!("Lossy: {} element(s) simplified", self.count))
        } else {
            Some(format!(
                "Lossy: {} element(s) simplified ({})",
                self.count, breakdown
            ))
        }
    }

    /// Single-sentence error message for `REVIT_LOSSY_BLOCKED`.
    pub fn format_blocked_message(&self) -> String {
        let breakdown = self.format_reason_breakdown(5);
        if breakdown.is_empty() {
            format!(
                "Refused to apply: {} targeted element(s) are marked lossy/simplified; fix the source geometry or re-run with --allow-lossy.",
                self.count
            )
        } else {
            format!(
                "Refused to apply: {} targeted element(s) are marked lossy/simplified ({}); fix the source geometry or re-run with --allow-lossy.",
                self.count, breakdown
            )
        }
    }

    pub fn format_reason_breakdown(&self, limit: usize) -> String {
        let pairs = self.sorted_reasons();
        if pairs.is_empty() {
            return String::new();
        }
        let shown: Vec<String> = pairs
            .iter()
            .take(limit)
            .map(|(reason, cnt)| format!("{} {}", cnt, reason))
            .collect();
        if pairs.len() > limit {
            format!("{}, +{} more", shown.join(", "), pairs.len() - limit)
        } else {
            shown.join(", ")
        }
    }

    pub fn to_json(&self) -> Value {
        let mut by_reason_map = Map::new();
        for (reason, cnt) in self.sorted_reasons() {
            by_reason_map.insert(reason.to_string(), json!(cnt));
        }
        json!({
            "count": self.count,
            "by_reason": Value::Object(by_reason_map),
            "sync_keys": self.sync_keys,
        })
    }
}

fn parse_single_lossy_value(val: &Value) -> Option<LossyInfo> {
    match val {
        Value::Null | Value::Bool(false) => None,
        Value::Bool(true) => Some(LossyInfo {
            reasons: vec!["unspecified".to_string()],
            summary: None,
        }),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(LossyInfo {
                    reasons: vec![trimmed.to_string()],
                    summary: None,
                })
            }
        }
        Value::Object(obj) => {
            if obj.get("lossy").and_then(Value::as_bool) == Some(false)
                || obj.get("simplified").and_then(Value::as_bool) == Some(false)
            {
                return None;
            }
            let mut reasons = Vec::new();
            if let Some(arr) = obj.get("reasons").and_then(Value::as_array) {
                for item in arr {
                    if let Some(r) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        if !reasons.iter().any(|existing: &String| existing == r) {
                            reasons.push(r.to_string());
                        }
                    }
                }
            }
            if let Some(single) = obj
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !reasons.iter().any(|existing| existing == single) {
                    reasons.push(single.to_string());
                }
            }
            let summary = obj
                .get("summary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let explicitly_true = obj.get("simplified").and_then(Value::as_bool) == Some(true)
                || obj.get("lossy").and_then(Value::as_bool) == Some(true);

            if reasons.is_empty() && summary.is_none() && !explicitly_true {
                return None;
            }
            if reasons.is_empty() {
                reasons.push("unspecified".to_string());
            }
            Some(LossyInfo { reasons, summary })
        }
        _ => None,
    }
}

/// Extract structured `lossy` metadata from an IR element (`el["lossy"]` and/or `el["extensions"]["lossy"]`).
pub fn extract_element_lossy(el: &Value) -> Option<LossyInfo> {
    let top = el.get("lossy").and_then(parse_single_lossy_value);
    let ext = el
        .get("extensions")
        .and_then(Value::as_object)
        .and_then(|e| e.get("lossy"))
        .and_then(parse_single_lossy_value);

    match (top, ext) {
        (None, None) => None,
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (Some(a), Some(b)) => {
            let mut reasons = Vec::new();
            for r in a.reasons.into_iter().chain(b.reasons) {
                if !reasons.iter().any(|existing| existing == &r) {
                    reasons.push(r);
                }
            }
            if reasons.len() > 1 {
                reasons.retain(|r| r != "unspecified");
            }
            let summary = a.summary.or(b.summary);
            Some(LossyInfo { reasons, summary })
        }
    }
}

fn validate_single_lossy_field(path: &str, sync_key: &str, val: &Value) -> Result<(), CliError> {
    match val {
        Value::Null | Value::Bool(_) => Ok(()),
        Value::String(s) if !s.trim().is_empty() => Ok(()),
        Value::Object(obj) => {
            if let Some(reasons) = obj.get("reasons").filter(|v| !v.is_null()) {
                let Some(arr) = reasons.as_array() else {
                    return Err(CliError::validation(
                        "INVALID_LOSSY_METADATA",
                        format!(
                            "Element '{}' has non-array '{}.reasons'.",
                            sync_key, path
                        ),
                        "Use \"lossy\": true or \"lossy\": {\"reasons\": [\"...\"], \"summary\": \"...\"}.",
                        Some(json!({ "path": format!("{}.reasons", path), "sync_key": sync_key })),
                    ));
                };
                for (ri, item) in arr.iter().enumerate() {
                    let valid = item.as_str().is_some_and(|s| !s.trim().is_empty());
                    if !valid {
                        return Err(CliError::validation(
                            "INVALID_LOSSY_METADATA",
                            format!(
                                "Element '{}' has invalid non-string or empty entry at '{}.reasons[{}]'.",
                                sync_key, path, ri
                            ),
                            "Each entry in 'lossy.reasons' must be a non-empty string.",
                            Some(json!({
                                "path": format!("{}.reasons[{}]", path, ri),
                                "sync_key": sync_key
                            })),
                        ));
                    }
                }
            }
            if let Some(summary) = obj.get("summary").filter(|v| !v.is_null()) {
                if !summary.is_string() {
                    return Err(CliError::validation(
                        "INVALID_LOSSY_METADATA",
                        format!("Element '{}' has non-string '{}.summary'.", sync_key, path),
                        "Set 'lossy.summary' to a string describing the simplification.",
                        Some(json!({ "path": format!("{}.summary", path), "sync_key": sync_key })),
                    ));
                }
            }
            Ok(())
        }
        _ => Err(CliError::validation(
            "INVALID_LOSSY_METADATA",
            format!("Element '{}' has invalid '{}' value.", sync_key, path),
            "Set 'lossy' to a boolean (true/false) or an object {\"reasons\": [...], \"summary\": \"...\"}.",
            Some(json!({ "path": path, "sync_key": sync_key })),
        )),
    }
}

/// Validate `el["lossy"]` and `el["extensions"]["lossy"]` during IR preflight validation.
pub(crate) fn validate_element_lossy(
    idx: usize,
    sync_key: &str,
    el: &Map<String, Value>,
) -> Result<(), CliError> {
    if let Some(top_lossy) = el.get("lossy") {
        validate_single_lossy_field(&format!("$.elements[{}].lossy", idx), sync_key, top_lossy)?;
    }
    if let Some(ext_lossy) = el
        .get("extensions")
        .and_then(Value::as_object)
        .and_then(|ext| ext.get("lossy"))
    {
        validate_single_lossy_field(
            &format!("$.elements[{}].extensions.lossy", idx),
            sync_key,
            ext_lossy,
        )?;
    }
    Ok(())
}

/// Summarize lossy elements in a slice of IR elements.
pub fn summarize_lossy_slice(elements: &[Value]) -> LossySummary {
    let mut summary = LossySummary::default();
    for el in elements {
        let Some(info) = extract_element_lossy(el) else {
            continue;
        };
        summary.count += 1;
        if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
            summary.sync_keys.push(sk.to_string());
        }
        for reason in info.reasons {
            *summary.by_reason.entry(reason).or_insert(0) += 1;
        }
    }
    summary
}

/// Summarize lossy elements across a Scene/BIM IR document (`doc["elements"]`).
pub fn summarize_lossy_elements(doc: &Value) -> LossySummary {
    let elements = doc
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    summarize_lossy_slice(elements)
}

/// Format a concise `Lossy: ...` line from a JSON `lossy_summary` object (as emitted by RPC `plan`).
pub fn format_lossy_summary_line(lossy_summary: &Value) -> Option<String> {
    let obj = lossy_summary.as_object()?;
    let count = obj.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
    if count == 0 {
        return None;
    }
    let mut by_reason = BTreeMap::new();
    if let Some(br) = obj.get("by_reason").and_then(Value::as_object) {
        for (k, v) in br {
            if let Some(c) = v.as_u64().filter(|&n| n > 0) {
                by_reason.insert(k.clone(), c as usize);
            }
        }
    }
    let summary = LossySummary {
        count,
        by_reason,
        sync_keys: Vec::new(),
    };
    summary.format_human_line()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::validate_and_enrich_ir;

    #[test]
    fn extracts_top_level_and_extension_lossy_variants() {
        let el_bool = json!({ "sync_key": "w/1", "kind": "wall", "lossy": true });
        let info = extract_element_lossy(&el_bool).expect("bool true is lossy");
        assert_eq!(info.reasons, vec!["unspecified"]);
        assert_eq!(info.summary, None);

        let el_false = json!({ "sync_key": "w/2", "kind": "wall", "lossy": false });
        assert!(extract_element_lossy(&el_false).is_none());

        let el_obj = json!({
            "sync_key": "w/3",
            "kind": "wall",
            "lossy": {
                "reasons": ["curtain_mullion_override", "form_curve_tessellated"],
                "summary": "Mullions simplified"
            }
        });
        let info3 = extract_element_lossy(&el_obj).expect("object lossy");
        assert_eq!(
            info3.reasons,
            vec!["curtain_mullion_override", "form_curve_tessellated"]
        );
        assert_eq!(info3.summary.as_deref(), Some("Mullions simplified"));

        let el_ext = json!({
            "sync_key": "w/4",
            "kind": "wall",
            "extensions": {
                "lossy": {
                    "reasons": ["form_curve_tessellated"]
                }
            }
        });
        let info4 = extract_element_lossy(&el_ext).expect("extensions.lossy");
        assert_eq!(info4.reasons, vec!["form_curve_tessellated"]);

        let el_empty_obj = json!({
            "sync_key": "w/5",
            "kind": "wall",
            "extensions": { "lossy": { "reasons": [] } }
        });
        assert!(extract_element_lossy(&el_empty_obj).is_none());
    }

    #[test]
    fn summarizes_and_formats_lossy_counts_deterministically() {
        let mut elements = Vec::new();
        for i in 0..8 {
            elements.push(json!({
                "sync_key": format!("cw/{i}"),
                "kind": "wall",
                "lossy": { "reasons": ["curtain_mullion_override"] }
            }));
        }
        for i in 0..4 {
            elements.push(json!({
                "sync_key": format!("fam/{i}"),
                "kind": "family_instance",
                "extensions": { "lossy": { "reasons": ["form_curve_tessellated"] } }
            }));
        }
        elements.push(json!({ "sync_key": "w/clean", "kind": "wall" }));

        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": elements
        });
        let summary = summarize_lossy_elements(&doc);
        assert_eq!(summary.count, 12);
        assert_eq!(
            summary.format_human_line().as_deref(),
            Some("Lossy: 12 element(s) simplified (8 curtain_mullion_override, 4 form_curve_tessellated)")
        );
        let json_val = summary.to_json();
        assert_eq!(json_val["count"], 12);
        assert_eq!(
            format_lossy_summary_line(&json_val).as_deref(),
            Some("Lossy: 12 element(s) simplified (8 curtain_mullion_override, 4 form_curve_tessellated)")
        );
        let blocked = summary.format_blocked_message();
        assert!(blocked.contains("12 targeted element(s)"));
        assert!(blocked.contains("8 curtain_mullion_override"));
        assert!(blocked.contains("--allow-lossy"));
    }

    #[test]
    fn validate_ir_accepts_valid_lossy_and_rejects_malformed_lossy() {
        let mut valid_doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "level/L1",
                    "kind": "level",
                    "name": "Level 1",
                    "elevation": 0.0,
                    "lossy": { "reasons": ["manual_override"], "summary": "Rounded elevation" }
                },
                {
                    "sync_key": "level/L2",
                    "kind": "level",
                    "name": "Level 2",
                    "elevation": 3000.0,
                    "extensions": { "lossy": true }
                }
            ]
        });
        validate_and_enrich_ir(&mut valid_doc).expect("valid lossy metadata should pass");

        let mut bad_doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "level/L1",
                    "kind": "level",
                    "name": "Level 1",
                    "elevation": 0.0,
                    "lossy": { "reasons": "not_an_array" }
                }
            ]
        });
        let err = validate_and_enrich_ir(&mut bad_doc).expect_err("malformed lossy should fail");
        assert_eq!(err.code, "INVALID_LOSSY_METADATA");
    }
}
