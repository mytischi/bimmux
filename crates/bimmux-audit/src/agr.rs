//! Data-driven Moscow AGR / RUS_* / MSSK parameter readiness filter (`bimmux agr`).
//!
//! Replaces `filters/bimmux_agr.py` with a zero-Python filter backed by `schema/agr-rules.json`
//! (overridable via `--rules <path>`).

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const DEFAULT_AGR_RULES_JSON: &str = include_str!("../../../schema/agr-rules.json");

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AgrRules {
    #[serde(default = "default_stage")]
    pub default_stage: String,
    #[serde(default = "default_seg_min")]
    pub mssk_segment_min: usize,
    #[serde(default = "default_seg_max")]
    pub mssk_segment_max: usize,
    #[serde(default)]
    pub default_mssk_hints: BTreeMap<String, String>,
    #[serde(default)]
    pub type_name_required_kinds: Vec<String>,
    #[serde(default)]
    pub skip_kinds: Vec<String>,
}

fn default_stage() -> String {
    "АГР".to_string()
}
fn default_seg_min() -> usize {
    3
}
fn default_seg_max() -> usize {
    5
}

pub fn default_agr_rules() -> AgrRules {
    serde_json::from_str(DEFAULT_AGR_RULES_JSON).expect("embedded schema/agr-rules.json must be valid")
}

pub fn load_agr_rules(path: Option<&Path>) -> Result<AgrRules, String> {
    match path {
        Some(p) => {
            let raw = fs::read_to_string(p)
                .map_err(|e| format!("Failed reading AGR rules '{}': {}", p.display(), e))?;
            serde_json::from_str(&raw)
                .map_err(|e| format!("Invalid AGR rules JSON '{}': {}", p.display(), e))
        }
        None => Ok(default_agr_rules()),
    }
}

#[derive(Debug, Clone)]
pub struct AgrOptions {
    pub stage: Option<String>,
    pub enrich: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgrReport {
    pub ok_count: usize,
    pub warn_count: usize,
    pub fail_count: usize,
    pub enriched: bool,
}

/// Validate `^\d{2}(\.\d{2}){min-1,max-1}$` without pulling in a regex engine.
pub fn is_valid_mssk_code(code: &str, min_segments: usize, max_segments: usize) -> bool {
    let parts: Vec<&str> = code.split('.').collect();
    if parts.len() < min_segments || parts.len() > max_segments {
        return false;
    }
    parts
        .iter()
        .all(|seg| seg.len() == 2 && seg.bytes().all(|b| b.is_ascii_digit()))
}

fn non_empty_value_str(val: Option<&Value>) -> Option<String> {
    let v = val?;
    match v {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub fn agr_check(doc: &mut Value, rules: &AgrRules, opts: &AgrOptions) -> AgrReport {
    let stage = opts
        .stage
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&rules.default_stage)
        .to_string();

    let mut ok_c = 0usize;
    let mut warn_c = 0usize;
    let fail_c = 0usize;

    if let Some(elements) = doc.get_mut("elements").and_then(Value::as_array_mut) {
        for el in elements.iter_mut() {
            let Some(obj) = el.as_object_mut() else {
                continue;
            };
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            if rules.skip_kinds.iter().any(|k| k.eq_ignore_ascii_case(&kind)) {
                continue;
            }

            let has_type_name = obj
                .get("type_name")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());

            if !obj.get("parameters").is_some_and(Value::is_object) {
                obj.insert("parameters".into(), Value::Object(Map::new()));
            }
            let params = obj
                .get_mut("parameters")
                .and_then(Value::as_object_mut)
                .unwrap();

            let mut missing: Vec<String> = Vec::new();

            if non_empty_value_str(params.get("RUS_Stage")).is_none() {
                if opts.enrich {
                    params.insert("RUS_Stage".into(), Value::String(stage.clone()));
                } else {
                    missing.push("RUS_Stage".to_string());
                }
            }

            let mut mssk = non_empty_value_str(params.get("RUS_MSSK_Code"))
                .or_else(|| non_empty_value_str(params.get("МССК")))
                .unwrap_or_default();
            if mssk.is_empty() {
                if opts.enrich {
                    if let Some(hint) = rules.default_mssk_hints.get(&kind) {
                        params.insert("RUS_MSSK_Code".into(), Value::String(hint.clone()));
                        mssk = hint.clone();
                    } else {
                        missing.push("RUS_MSSK_Code".to_string());
                    }
                } else {
                    missing.push("RUS_MSSK_Code".to_string());
                }
            } else if !is_valid_mssk_code(&mssk, rules.mssk_segment_min, rules.mssk_segment_max) {
                missing.push(format!("RUS_MSSK_Code(invalid:{})", mssk));
            }

            let resolved_stage = non_empty_value_str(params.get("RUS_Stage")).unwrap_or_default();

            if !has_type_name
                && rules
                    .type_name_required_kinds
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(&kind))
            {
                missing.push("type_name".to_string());
            }

            let (status, msg, rgb) = if missing.is_empty() {
                ok_c += 1;
                (
                    "ok",
                    format!(
                        "AGR parameter readiness OK (RUS_Stage={}, MSSK={}).",
                        resolved_stage, mssk
                    ),
                    [76, 183, 130],
                )
            } else {
                warn_c += 1;
                (
                    "warn",
                    format!(
                        "AGR pre-check missing: {}. Run agr-mcp/agr-check (ARC-24) for full IDS validation.",
                        missing.join(", ")
                    ),
                    [245, 166, 35],
                )
            };

            let ann = json!({
                "filter": "bimmux-agr",
                "domain": "agr",
                "status": status,
                "metrics": {
                    "missing_count": missing.len(),
                    "missing": missing.join(", "),
                },
                "message": msg,
                "color_rgb": rgb,
            });
            if !obj.get("annotations").is_some_and(Value::is_array) {
                obj.insert("annotations".into(), Value::Array(Vec::new()));
            }
            if let Some(anns) = obj.get_mut("annotations").and_then(Value::as_array_mut) {
                anns.push(ann);
            }
        }
    }

    if let Some(root) = doc.as_object_mut() {
        if !root.get("diagnostics").is_some_and(Value::is_array) {
            root.insert("diagnostics".into(), Value::Array(Vec::new()));
        }
        if let Some(diags) = root.get_mut("diagnostics").and_then(Value::as_array_mut) {
            diags.push(json!({
                "filter": "bimmux-agr",
                "level": if warn_c > 0 { "warn" } else { "info" },
                "code": "AGR_PRECHECK_SUMMARY",
                "message": format!(
                    "AGR parameter readiness: {} ok, {} warn, {} fail (enrich={}).",
                    ok_c, warn_c, fail_c, opts.enrich
                ),
                "metrics": {
                    "ok": ok_c,
                    "warn": warn_c,
                    "fail": fail_c,
                    "enriched": opts.enrich,
                }
            }));
        }
    }

    AgrReport {
        ok_count: ok_c,
        warn_count: warn_c,
        fail_count: fail_c,
        enriched: opts.enrich,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agr_warns_enriches_and_rejects_bad_mssk() {
        let rules = default_agr_rules();
        assert!(is_valid_mssk_code("02.01.00.00", 3, 5));
        assert!(is_valid_mssk_code("02.01.00", 3, 5));
        assert!(!is_valid_mssk_code("BAD-CODE", 3, 5));

        let mut doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                { "sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0 },
                { "sync_key": "wall/W1", "kind": "wall", "type_name": "Generic - 200mm", "curve": { "type": "line", "start": [0,0,0], "end": [4000,0,0] } }
            ]
        });

        let r1 = agr_check(&mut doc, &rules, &AgrOptions { stage: None, enrich: false });
        assert_eq!(r1.warn_count, 1);
        assert_eq!(r1.ok_count, 0);

        let mut doc2 = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                { "sync_key": "wall/W1", "kind": "wall", "type_name": "Generic - 200mm" }
            ]
        });
        let r2 = agr_check(&mut doc2, &rules, &AgrOptions { stage: None, enrich: true });
        assert_eq!(r2.ok_count, 1);
        assert_eq!(r2.warn_count, 0);
        assert_eq!(doc2["elements"][0]["parameters"]["RUS_Stage"], "АГР");
        assert_eq!(doc2["elements"][0]["parameters"]["RUS_MSSK_Code"], "02.01.00.00");
    }
}
