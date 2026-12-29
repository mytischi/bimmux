//! BIMCraft `Note` (`category: "text"`) <-> IR v0.4 `text_note` conversion and surgical patching.
//!
//! Includes a direct port of BIMCraft `text::remap` so editing only `text` in IR keeps
//! formatting `runs` intact and valid for BIMCraft `Model::check()`.

use crate::drawings::identity::{resolve_export_identity, DrawingSidecar};
use crate::drawings::types::{ensure_text_type_guid, resolve_lib_name, AnnotationTypeGuids, TypeRefUsage};
use crate::drawings::views::{ViewFrameKind, WrittenViewTarget};
use crate::drawings::{angles_close_deg, normalize_newlines, pts2_close_mm, CoordXform, COORD_TOL_MM};
use bimmux_ir::errors::CliError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Character formatting overrides on a note run (mirrors BIMCraft `text::Format`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RunFormat {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
}

impl RunFormat {
    fn is_empty(&self) -> bool {
        self.bold.is_none() && self.italic.is_none() && self.underline.is_none()
    }
}

/// Formatting run on a BIMCraft note (mirrors BIMCraft `text::Run`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteRun {
    pub from: usize,
    pub to: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
}

impl NoteRun {
    fn format(&self) -> RunFormat {
        RunFormat {
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
        }
    }
}

fn expand_formats(runs: &[NoteRun], len: usize) -> Vec<RunFormat> {
    let mut out = vec![RunFormat::default(); len];
    for r in runs {
        let end = r.to.min(len);
        if r.from < end {
            for slot in &mut out[r.from..end] {
                *slot = r.format();
            }
        }
    }
    out
}

fn collapse_runs(formats: &[RunFormat]) -> Vec<NoteRun> {
    let mut out: Vec<NoteRun> = Vec::new();
    for (i, f) in formats.iter().enumerate() {
        if f.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(r) if r.to == i && r.format() == *f => r.to = i + 1,
            _ => out.push(NoteRun {
                from: i,
                to: i + 1,
                bold: f.bold,
                italic: f.italic,
                underline: f.underline,
            }),
        }
    }
    out
}

/// Port of BIMCraft `text::remap`: preserves `runs` of `old` on unchanged prefix/suffix
/// characters in `new`, inheriting the preceding character's formatting for inserted text.
pub fn remap_runs(old: &str, new: &str, runs_of_old: &[NoteRun]) -> Vec<NoteRun> {
    if runs_of_old.is_empty() {
        return Vec::new();
    }
    let a: Vec<char> = old.chars().collect();
    let b: Vec<char> = new.chars().collect();
    let before = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let after = a[before..]
        .iter()
        .rev()
        .zip(b[before..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let was = expand_formats(runs_of_old, a.len());
    let typed = before
        .checked_sub(1)
        .and_then(|i| was.get(i))
        .copied()
        .unwrap_or_default();
    let mid_len = b.len().saturating_sub(before + after);
    let mut now = Vec::with_capacity(b.len());
    now.extend_from_slice(&was[..before]);
    now.extend(std::iter::repeat_n(typed, mid_len));
    now.extend_from_slice(&was[a.len().saturating_sub(after)..]);
    collapse_runs(&now)
}

fn read_p2(val: Option<&Value>) -> Option<[f64; 2]> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    if x.is_finite() && y.is_finite() {
        Some([x, y])
    } else {
        None
    }
}

fn shift_point_for_export(p: [f64; 2], frame: ViewFrameKind, origin_shift: [f64; 3]) -> [f64; 2] {
    match frame {
        ViewFrameKind::Plan => [p[0] - origin_shift[0], p[1] - origin_shift[1]],
        ViewFrameKind::Section => [p[0], p[1] - origin_shift[2]],
        ViewFrameKind::Drafting | ViewFrameKind::Sheet => p,
    }
}

fn leader_kind_str(raw: Option<&str>) -> &'static str {
    match raw.unwrap_or("straight") {
        "two_segment" => "two_segment",
        "curved" => "curved",
        _ => "straight",
    }
}

/// Export a BIMCraft `Note` record (`category: "text"`) to IR v0.4 `text_note`.
/// Returns `Ok(None)` when skipped with a diagnostic (e.g. blank text).
#[allow(clippy::too_many_arguments)]
pub fn extract_text_note(
    id_str: &str,
    el: &Value,
    view_key: &str,
    frame: ViewFrameKind,
    origin_shift: [f64; 3],
    guid_to_name: &HashMap<String, String>,
    default_text_type: &str,
    sidecar: Option<&DrawingSidecar>,
    usage: &mut TypeRefUsage,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Value>, CliError> {
    let raw_guid = el.get("guid").and_then(Value::as_str);
    let label = format!("text id={id_str}");
    let (sync_key, revit_uid) = resolve_export_identity("text_note", raw_guid, &label, sidecar)?;

    let raw_text = el.get("text").and_then(Value::as_str).unwrap_or("");
    let text = normalize_newlines(raw_text);
    if text.trim().is_empty() {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped blank BIMCraft text note (id={id_str})."),
            "metrics": { "bimcraft_id": id_str, "category": "text" }
        }));
        return Ok(None);
    }
    if text.chars().count() > 4000 {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft text note (id={id_str}) exceeding 4000 characters."),
            "metrics": { "bimcraft_id": id_str, "category": "text" }
        }));
        return Ok(None);
    }

    let Some(raw_at) = read_p2(el.get("at")) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft text note (id={id_str}) with missing or non-finite 'at'."),
            "metrics": { "bimcraft_id": id_str, "category": "text" }
        }));
        return Ok(None);
    };
    let at = shift_point_for_export(raw_at, frame, origin_shift);

    let raw_type = el.get("type").and_then(Value::as_str).unwrap_or("");
    let resolved_type = if raw_type.is_empty() {
        default_text_type.to_string()
    } else {
        resolve_lib_name(raw_type, guid_to_name).to_string()
    };
    usage.text_types.insert(resolved_type.clone());

    let angle_deg = el
        .get("angle")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);

    let size_mm = el
        .get("size")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0);

    let leader = read_p2(el.get("leader")).map(|lp| {
        let to = shift_point_for_export(lp, frame, origin_shift);
        let style = leader_kind_str(el.get("leader_kind").and_then(Value::as_str));
        json!({ "to": to, "style": style })
    });

    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sync_key));
    obj.insert("kind".to_string(), json!("text_note"));
    if let Some(uid) = revit_uid {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert("view_key".to_string(), json!(view_key));
    obj.insert("at".to_string(), json!(at));
    obj.insert("text".to_string(), json!(text));
    obj.insert("type_name".to_string(), json!(resolved_type));
    if let Some(sz) = size_mm {
        obj.insert("size_mm".to_string(), json!(sz));
    } else {
        obj.insert("size_mm".to_string(), Value::Null);
    }
    obj.insert("angle_deg".to_string(), json!(angle_deg));
    match leader {
        Some(l) => {
            obj.insert("leader".to_string(), l);
        }
        None => {
            obj.insert("leader".to_string(), Value::Null);
        }
    }
    Ok(Some(Value::Object(obj)))
}

/// Create or surgically patch a BIMCraft `Note` (`category: "text"`) from an IR v0.4 `text_note`.
#[allow(clippy::too_many_arguments)]
pub fn apply_text_note(
    item: &Map<String, Value>,
    target_view: &WrittenViewTarget,
    guid: &str,
    existing_rec: Option<&Map<String, Value>>,
    base_guid_to_name: &HashMap<String, String>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    type_guids: &mut AnnotationTypeGuids,
    xform: &CoordXform,
    unit_scale: f64,
) -> Result<Map<String, Value>, CliError> {
    let Some(ir_at_raw) = read_p2(item.get("at")) else {
        return Err(CliError::validation(
            "INVALID_DRAWING",
            "text_note is missing finite 'at' coordinates.",
            "Provide [x, y] for text_note.at.",
            None,
        ));
    };
    let eff_scale = if target_view.frame == ViewFrameKind::Sheet {
        1.0
    } else {
        unit_scale
    };
    let at_mm = xform.untransform_view_p2(
        [ir_at_raw[0] * eff_scale, ir_at_raw[1] * eff_scale],
        target_view.frame,
    );
    let ir_text = normalize_newlines(item.get("text").and_then(Value::as_str).unwrap_or(""));
    let ir_type_name = item
        .get("type_name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("2.5mm");
    let ir_angle = xform.untransform_view_angle(
        item.get("angle_deg").and_then(Value::as_f64).unwrap_or(0.0),
        target_view.frame,
    );

    if let Some(base) = existing_rec {
        // Surgical patch: keep untouched BIMCraft fields (`runs`, `override_format`, etc.)
        let mut rec = base.clone();

        // View & ceiling (treat primary plan Level GUID and primary PlanView GUID as equivalent)
        let cur_view = base.get("view").and_then(Value::as_str).unwrap_or("");
        let cur_ceiling = base.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
        if !target_view.matches_bimc_view(cur_view, cur_ceiling) {
            rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
            if target_view.ceiling {
                rec.insert("ceiling".to_string(), json!(true));
            } else {
                rec.remove("ceiling");
            }
        }

        // `at`
        let cur_at = read_p2(base.get("at"));
        if !cur_at.is_some_and(|p| pts2_close_mm(p, at_mm, COORD_TOL_MM)) {
            rec.insert("at".to_string(), json!(at_mm));
        }

        // `text` + remap `runs` when text changes
        let cur_text = normalize_newlines(base.get("text").and_then(Value::as_str).unwrap_or(""));
        if cur_text != ir_text {
            rec.insert("text".to_string(), json!(ir_text));
            if let Some(runs_val) = base.get("runs") {
                if let Ok(old_runs) = serde_json::from_value::<Vec<NoteRun>>(runs_val.clone()) {
                    let remapped = remap_runs(&cur_text, &ir_text, &old_runs);
                    if remapped.is_empty() {
                        rec.remove("runs");
                    } else if let Ok(v) = serde_json::to_value(&remapped) {
                        rec.insert("runs".to_string(), v);
                    }
                }
            }
        }

        // `type` (only update if resolved name differs)
        let cur_type_raw = base.get("type").and_then(Value::as_str).unwrap_or("");
        let cur_type_name = resolve_lib_name(cur_type_raw, base_guid_to_name);
        if cur_type_name != ir_type_name {
            let tg = ensure_text_type_guid(project, next_id, ir_type_name, type_guids);
            rec.insert("type".to_string(), json!(tg));
        }

        // `size_mm`: absent keeps current, explicit null clears, value updates if changed
        match item.get("size_mm") {
            None => {}
            Some(Value::Null) => {
                rec.remove("size");
            }
            Some(v) => {
                if let Some(sz) = v.as_f64().filter(|x| x.is_finite() && *x > 0.0) {
                    let cur_sz = base.get("size").and_then(Value::as_f64);
                    if cur_sz.is_none_or(|c| (c - sz).abs() > 1e-3) {
                        rec.insert("size".to_string(), json!(sz));
                    }
                }
            }
        }

        // `angle`
        if item.contains_key("angle_deg") {
            let cur_angle = base.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
            if !angles_close_deg(cur_angle, ir_angle) {
                rec.insert("angle".to_string(), json!(ir_angle));
            }
        }

        // `leader`: absent keeps current, explicit null clears, object updates if changed
        match item.get("leader") {
            None => {}
            Some(Value::Null) => {
                rec.remove("leader");
                rec.remove("leader_kind");
            }
            Some(Value::Object(lo)) => {
                if let Some(raw_to) = read_p2(lo.get("to")) {
                    let to_mm = xform.untransform_view_p2(
                        [raw_to[0] * eff_scale, raw_to[1] * eff_scale],
                        target_view.frame,
                    );
                    let cur_to = read_p2(base.get("leader"));
                    if !cur_to.is_some_and(|p| pts2_close_mm(p, to_mm, COORD_TOL_MM)) {
                        rec.insert("leader".to_string(), json!(to_mm));
                    }
                }
                if let Some(style_val) = lo.get("style") {
                    let style = leader_kind_str(style_val.as_str());
                    let cur_style = leader_kind_str(base.get("leader_kind").and_then(Value::as_str));
                    if cur_style != style {
                        if style == "straight" {
                            rec.remove("leader_kind");
                        } else {
                            rec.insert("leader_kind".to_string(), json!(style));
                        }
                    }
                }
            }
            _ => {}
        }

        return Ok(rec);
    }

    // Create new BIMCraft Note
    let tg = ensure_text_type_guid(project, next_id, ir_type_name, type_guids);
    let mut rec = Map::new();
    rec.insert("guid".to_string(), json!(guid));
    rec.insert("category".to_string(), json!("text"));
    rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
    if target_view.ceiling {
        rec.insert("ceiling".to_string(), json!(true));
    }
    rec.insert("at".to_string(), json!(at_mm));
    rec.insert("text".to_string(), json!(ir_text));
    rec.insert("type".to_string(), json!(tg));
    if let Some(sz) = item
        .get("size_mm")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite() && *x > 0.0)
    {
        rec.insert("size".to_string(), json!(sz));
    }
    if ir_angle.abs() > 1e-9 {
        rec.insert("angle".to_string(), json!(ir_angle));
    }
    if let Some(lo) = item.get("leader").and_then(Value::as_object) {
        if let Some(raw_to) = read_p2(lo.get("to")) {
            let to_mm = xform.untransform_view_p2(
                [raw_to[0] * eff_scale, raw_to[1] * eff_scale],
                target_view.frame,
            );
            rec.insert("leader".to_string(), json!(to_mm));
            let style = leader_kind_str(lo.get("style").and_then(Value::as_str));
            if style != "straight" {
                rec.insert("leader_kind".to_string(), json!(style));
            }
        }
    }
    Ok(rec)
}
