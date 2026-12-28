//! Typed view of `elements[].annotations[]` and the severity order shared by everything that picks a color.
//!
//! Unknown fields are kept in [`IrAnnotation::extra`], as `schema/unix-contract.md` asks for.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::collections::BTreeMap;

/// One item of `elements[].annotations[]`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IrAnnotation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_parameters: Option<Map<String, Value>>,
    /// As written in the file; use [`IrAnnotation::rgb`] for a valid color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_rgb: Option<Vec<Number>>,
    /// Every other field (`filter`, `domain`, `metrics`, ...), preserved as is.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl IrAnnotation {
    /// Rank of a known `severity`, else of `status`.
    pub fn rank(&self) -> u8 {
        match severity_rank(self.severity.as_deref().unwrap_or("")) {
            0 => severity_rank(self.status.as_deref().unwrap_or("")),
            r => r,
        }
    }

    /// `color_rgb` rounded and clamped to `0..=255`; `None` unless it has exactly three channels.
    pub fn rgb(&self) -> Option<[u8; 3]> {
        let [r, g, b] = self.color_rgb.as_deref()? else {
            return None;
        };
        let channel = |n: &Number| n.as_f64().map(|v| v.clamp(0.0, 255.0).round() as u8);
        Some([channel(r)?, channel(g)?, channel(b)?])
    }
}

/// `critical/fatal/error/fail` (4) > `warn/warning` (3) > `info/notice` (2) > `ok/pass` (1) > unknown (0).
///
/// Mirrored by `BimBuilder.AnnotationSeverityRank` in the Revit daemon.
pub fn severity_rank(label: &str) -> u8 {
    match label.trim().to_ascii_lowercase().as_str() {
        "critical" | "fatal" | "error" | "fail" => 4,
        "warn" | "warning" => 3,
        "info" | "notice" => 2,
        "ok" | "pass" => 1,
        _ => 0,
    }
}

/// Annotations of an IR element in file order. An item of the wrong shape is an `Err` with the reason.
pub fn element_annotations(
    element: &Value,
) -> impl Iterator<Item = Result<IrAnnotation, serde_json::Error>> + '_ {
    element
        .get("annotations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(IrAnnotation::deserialize)
}

/// Color of the most severe annotation that has a valid one, the first on ties.
pub fn winning_color<'a>(annotations: impl IntoIterator<Item = &'a IrAnnotation>) -> Option<[u8; 3]> {
    let mut best: Option<(u8, [u8; 3])> = None;
    for ann in annotations {
        let Some(rgb) = ann.rgb() else { continue };
        let rank = ann.rank();
        if best.is_none_or(|(best_rank, _)| rank > best_rank) {
            best = Some((rank, rgb));
        }
    }
    best.map(|(_, rgb)| rgb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(el: &Value) -> Vec<IrAnnotation> {
        element_annotations(el).map(Result::unwrap).collect()
    }

    #[test]
    fn unknown_fields_and_number_formats_survive_a_round_trip() {
        let raw = json!({
            "filter": "bimmux-clash", "domain": "clash", "status": "fail",
            "metrics": { "penetration_mm": 12.5 }, "message": "Hits a beam",
            "color_rgb": [234, 67, 53], "write_parameters": { "Clash": true, "Depth": 12.5 },
            "future_field": [1, { "a": null }]
        });
        let ann: IrAnnotation = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(ann.extra["filter"], "bimmux-clash");
        assert_eq!(ann.rgb(), Some([234, 67, 53]));
        assert_eq!(serde_json::to_value(&ann).unwrap(), raw);
    }

    #[test]
    fn severity_order_is_shared_and_case_insensitive() {
        for (labels, rank) in [
            (&["critical", "FATAL", "error", " fail "][..], 4),
            (&["warn", "Warning"][..], 3),
            (&["info", "notice"][..], 2),
            (&["ok", "pass"][..], 1),
            (&["", "whatever"][..], 0),
        ] {
            for l in labels {
                assert_eq!(severity_rank(l), rank, "{l}");
            }
        }
        let ann = |v: Value| serde_json::from_value::<IrAnnotation>(v).unwrap().rank();
        assert_eq!(ann(json!({ "severity": "warning", "status": "fail" })), 3);
        assert_eq!(ann(json!({ "severity": "odd", "status": "fail" })), 4);
    }

    #[test]
    fn winning_color_takes_the_most_severe_valid_color_and_the_first_on_ties() {
        let el = json!({ "annotations": [
            { "status": "ok", "color_rgb": [0, 255, 0] },
            { "status": "fail" },
            { "status": "fail", "color_rgb": [1, 2] },
            { "status": "warn", "color_rgb": [300, -5, 10.6] },
            { "status": "warning", "color_rgb": [9, 9, 9] }
        ]});
        assert_eq!(winning_color(&parse(&el)), Some([255, 0, 11]));
        assert_eq!(winning_color(&parse(&json!({}))), None);
    }

    #[test]
    fn a_malformed_item_does_not_hide_the_others() {
        let el = json!({ "annotations": [ "text", { "color_rgb": "red" }, { "status": "ok" } ]});
        let items: Vec<_> = element_annotations(&el).collect();
        assert_eq!(items.iter().filter(|r| r.is_err()).count(), 2);
        assert!(items[2].is_ok());
    }
}
