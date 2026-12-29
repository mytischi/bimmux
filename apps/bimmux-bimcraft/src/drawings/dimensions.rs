//! BIMCraft `Dimension` (`category: "dimension"`) <-> IR v0.4 `DrawingItem::Dimension`
//! for `aligned` and `linear` dimensions (ARC-215a).
//!
//! - Phase 3 kinds (`angular`, `radial`, `diameter`, `arc_length`) emit a clear diagnostic
//!   and mark `drawings.complete = false` on export / skip on write.
//! - Constraints (`locked`, `equal`, `alignment`) are explicitly NOT synced per non-goals:
//!   on export a non-fatal info diagnostic is emitted when present, and on `--base` write
//!   they are preserved untouched on the base record.
//! - Per-segment `texts[]` (`SegmentText`) are carried under `extensions.segment_texts`
//!   so output strictly satisfies `schema/scene-ir.v0.4.json` (`additionalProperties: false`
//!   on `dimension`) while round-tripping losslessly.

use crate::drawings::identity::{resolve_export_identity, same_guid, DrawingSidecar};
use crate::drawings::refs::{
    bimc_refs_semantically_eq, read_p2, shift_p2, ExportRefIndex, ResolvedHint, WriteTargetIndex,
};
use crate::drawings::types::resolve_lib_name;
use crate::drawings::views::{ViewFrameKind, WrittenViewTarget};
use crate::drawings::{pts2_close_mm, CoordXform, COORD_TOL_MM};
use crate::json_mut::object_mut;
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const DEFAULT_DIM_TYPE: &str = "Diagonal - 2.5mm Arial";
const ARROW_DIM_TYPE: &str = "Arrow - 2.5mm Arial";

fn line_intersection_2d(
    a: [f64; 2],
    b: [f64; 2],
    c: [f64; 2],
    d: [f64; 2],
) -> Option<[f64; 2]> {
    let r = [b[0] - a[0], b[1] - a[1]];
    let s = [d[0] - c[0], d[1] - c[1]];
    let denom = r[0] * s[1] - r[1] * s[0];
    if denom.abs() <= 1e-9 {
        return None;
    }
    let qp = [c[0] - a[0], c[1] - a[1]];
    let t = (qp[0] * s[1] - qp[1] * s[0]) / denom;
    let p = [a[0] + t * r[0], a[1] + t * r[1]];
    if p[0].is_finite() && p[1].is_finite() {
        Some(p)
    } else {
        None
    }
}

/// Compute analytical segment check distances (mm) for an aligned/linear dimension
/// from its resolved 2D reference hints (mirrors BIMCraft `Model::dimension_values`).
fn compute_measured_distances(
    orient: Option<&str>,
    line_at: [f64; 2],
    hints: &[ResolvedHint],
) -> Vec<f64> {
    let raw_dir = match orient {
        Some("horizontal") => Some([1.0, 0.0]),
        Some("vertical") => Some([0.0, 1.0]),
        _ => {
            // Aligned: perpendicular to first line hint, else along first two distinct points
            let from_line = hints.iter().find_map(|h| match *h {
                ResolvedHint::Line([a, b]) => {
                    let dx = b[0] - a[0];
                    let dy = b[1] - a[1];
                    let len = dx.hypot(dy);
                    if len > 1e-6 {
                        Some([-dy / len, dx / len])
                    } else {
                        None
                    }
                }
                ResolvedHint::Point(_) => None,
            });
            from_line.or_else(|| {
                let first = hints.first().map(|h| match *h {
                    ResolvedHint::Point(p) => p,
                    ResolvedHint::Line([a, _]) => a,
                })?;
                hints.iter().skip(1).find_map(|h| {
                    let p = match *h {
                        ResolvedHint::Point(p) => p,
                        ResolvedHint::Line([a, _]) => a,
                    };
                    let dx = p[0] - first[0];
                    let dy = p[1] - first[1];
                    let len = dx.hypot(dy);
                    if len > 1e-6 {
                        Some([dx / len, dy / len])
                    } else {
                        None
                    }
                })
            })
        }
    };

    let Some(mut n) = raw_dir else {
        return Vec::new();
    };
    // Canonical direction: eastward, or northward when running vertically
    if n[0] < -1e-9 || (n[0].abs() <= 1e-9 && n[1] < 0.0) {
        n = [-n[0], -n[1]];
    }

    let dim_line_b = [line_at[0] + n[0], line_at[1] + n[1]];
    let mut stations: Vec<f64> = Vec::with_capacity(hints.len());
    for h in hints {
        let pt = match *h {
            ResolvedHint::Point(p) => p,
            ResolvedHint::Line([a, b]) => {
                if (b[0] - a[0]).hypot(b[1] - a[1]) <= 1e-9 {
                    a
                } else {
                    line_intersection_2d(line_at, dim_line_b, a, b).unwrap_or(a)
                }
            }
        };
        let s = (pt[0] - line_at[0]) * n[0] + (pt[1] - line_at[1]) * n[1];
        if s.is_finite() {
            stations.push(s);
        }
    }
    if stations.len() < 2 {
        return Vec::new();
    }
    stations.sort_by(|a, b| a.total_cmp(b));
    stations
        .windows(2)
        .map(|w| (w[1] - w[0]).max(0.0))
        .collect()
}

/// Normalize a list of BIMCraft `SegmentText` JSON objects, omitting empty fields and empty entries.
fn normalize_segment_texts(raw: Option<&Value>) -> Vec<Value> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(seg) = obj.get("segment").and_then(Value::as_u64) else {
            continue;
        };
        let mut clean = Map::new();
        clean.insert("segment".to_string(), json!(seg));
        let mut has_any = false;
        for field in ["prefix", "suffix", "above", "below", "replace"] {
            if let Some(s) = obj.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                clean.insert(field.to_string(), json!(s));
                has_any = true;
            }
        }
        if has_any {
            out.push(Value::Object(clean));
        }
    }
    out
}

/// Ensure a named dimension type exists in `project.dimension_types` so BIMCraft `Model::check()` passes.
fn ensure_dimension_type_in_project(project: &mut Map<String, Value>, type_name: &str) {
    let trimmed = type_name.trim();
    if trimmed.is_empty() {
        return;
    }
    let already_has_map = project.contains_key("dimension_types");
    if !already_has_map && (trimmed == DEFAULT_DIM_TYPE || trimmed == ARROW_DIM_TYPE) {
        return;
    }
    let map = object_mut(project, "dimension_types");
    if !already_has_map {
        map.entry(DEFAULT_DIM_TYPE.to_string())
            .or_insert_with(|| json!({}));
        map.entry(ARROW_DIM_TYPE.to_string())
            .or_insert_with(|| json!({ "tick": "arrow", "tick_size": 2.5 }));
    }
    map.entry(trimmed.to_string())
        .or_insert_with(|| json!({}));
}

fn rotate_orient_if_orthogonal(
    orient: &str,
    xform: &CoordXform,
    frame: ViewFrameKind,
) -> (&'static str, bool) {
    let base_is_horiz = !orient.eq_ignore_ascii_case("vertical");
    if frame != ViewFrameKind::Plan {
        return (if base_is_horiz { "horizontal" } else { "vertical" }, false);
    }
    let deg = xform.rotation_deg.rem_euclid(180.0);
    let is_0 = deg <= 0.01 || (180.0 - deg) <= 0.01;
    let is_90 = (deg - 90.0).abs() <= 0.01;
    let non_orthogonal = !is_0 && !is_90;
    let is_horiz = if is_90 { !base_is_horiz } else { base_is_horiz };
    (
        if is_horiz { "horizontal" } else { "vertical" },
        non_orthogonal,
    )
}

/// Export a BIMCraft `Dimension` record (`category: "dimension"`) to IR v0.4 `DrawingItem::Dimension`.
/// Returns `Ok(None)` when skipped with a diagnostic (caller marks `drawings.complete = false`).
#[allow(clippy::too_many_arguments)]
pub fn extract_dimension(
    id_str: &str,
    el: &Value,
    view_key: &str,
    effective_view_guid: &str,
    frame: ViewFrameKind,
    origin_shift: [f64; 3],
    refs: &ExportRefIndex<'_>,
    sidecar: Option<&DrawingSidecar>,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Value>, CliError> {
    if frame == ViewFrameKind::Sheet {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped BIMCraft dimension (id={id_str}): dimensions are not supported on sheets."),
            "metrics": { "bimcraft_id": id_str, "category": "dimension" }
        }));
        return Ok(None);
    }

    let raw_guid = el.get("guid").and_then(Value::as_str);
    let label_ctx = format!("dimension id={id_str}");
    let (sync_key, revit_uid) =
        resolve_export_identity("dimension", raw_guid, &label_ctx, sidecar)?;

    let dim_kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("aligned")
        .to_ascii_lowercase();
    if !matches!(dim_kind.as_str(), "aligned" | "linear") {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped BIMCraft dimension (id={id_str}, kind='{dim_kind}'): only aligned and linear dimensions are supported in IR v0.4 Phase 2a."),
            "metrics": { "bimcraft_id": id_str, "category": "dimension", "dim_kind": dim_kind }
        }));
        return Ok(None);
    }

    let orient: Option<&str> = if dim_kind == "linear" {
        match el
            .get("orient")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("horizontal") => Some("horizontal"),
            Some("vertical") => Some("vertical"),
            other => {
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                    "message": format!("Skipped BIMCraft linear dimension (id={id_str}) with missing or invalid 'orient' ({other:?})."),
                    "metrics": { "bimcraft_id": id_str, "category": "dimension" }
                }));
                return Ok(None);
            }
        }
    } else {
        None
    };

    let Some(raw_at) = read_p2(el.get("at")) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft dimension (id={id_str}) with missing or non-finite 'at'."),
            "metrics": { "bimcraft_id": id_str, "category": "dimension" }
        }));
        return Ok(None);
    };
    let line_at = shift_p2(raw_at, frame, origin_shift);

    let Some(raw_refs) = el.get("refs").and_then(Value::as_array) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft dimension (id={id_str}) with missing 'refs'."),
            "metrics": { "bimcraft_id": id_str, "category": "dimension" }
        }));
        return Ok(None);
    };
    if raw_refs.len() < 2 {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft dimension (id={id_str}) with fewer than 2 references."),
            "metrics": { "bimcraft_id": id_str, "category": "dimension", "ref_count": raw_refs.len() }
        }));
        return Ok(None);
    }

    let section_line = if frame == ViewFrameKind::Section {
        refs.section_line(effective_view_guid)
    } else {
        None
    };

    let mut ir_refs: Vec<Value> = Vec::with_capacity(raw_refs.len());
    let mut hints: Vec<ResolvedHint> = Vec::with_capacity(raw_refs.len());
    for (idx, r) in raw_refs.iter().enumerate() {
        match refs.reference_to_ir_dim_ref(r, frame, section_line, origin_shift) {
            Ok((dim_ref, hint)) => {
                ir_refs.push(dim_ref);
                hints.push(hint);
            }
            Err(err) => {
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": err.code(),
                    "message": format!("Skipped BIMCraft dimension (id={id_str}, ref[{idx}]): {}.", err.message()),
                    "metrics": { "bimcraft_id": id_str, "category": "dimension", "ref_index": idx }
                }));
                return Ok(None);
            }
        }
    }

    // Non-goal constraints (`locked`, `equal`, `alignment`): emit non-fatal info diagnostic,
    // never sync into IR, and preserve untouched on `--base` write.
    let has_locked = el.get("locked").is_some_and(|v| {
        v.as_bool() == Some(true) || v.as_array().is_some_and(|a| !a.is_empty())
    });
    let has_equal = el.get("equal").and_then(Value::as_bool) == Some(true);
    let has_alignment = el.get("alignment").and_then(Value::as_bool) == Some(true);
    if has_locked || has_equal || has_alignment {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "info",
            "code": "BIMCRAFT_DIMENSION_CONSTRAINTS_NOT_SYNCED",
            "message": format!(
                "Dimension (id={id_str}) carries constraint flags (locked={has_locked}, equal={has_equal}, alignment={has_alignment}) that are not synced to IR; they will be preserved on --base write."
            ),
            "metrics": {
                "bimcraft_id": id_str,
                "sync_key": sync_key,
                "locked": has_locked,
                "equal": has_equal,
                "alignment": has_alignment
            }
        }));
    }

    let measured = compute_measured_distances(orient, line_at, &hints);
    let type_name = el
        .get("type")
        .and_then(Value::as_str)
        .map(|raw| resolve_lib_name(raw, refs.guid_to_name()).trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let prefix = el.get("prefix").and_then(Value::as_str).unwrap_or("");
    let suffix = el.get("suffix").and_then(Value::as_str).unwrap_or("");
    let above = el.get("above").and_then(Value::as_str).unwrap_or("");
    let below = el.get("below").and_then(Value::as_str).unwrap_or("");
    let replace = el.get("replace").and_then(Value::as_str).unwrap_or("");
    let equality = el
        .get("equality")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let segment_texts = normalize_segment_texts(el.get("texts"));

    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sync_key));
    obj.insert("kind".to_string(), json!("dimension"));
    if let Some(uid) = revit_uid {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert("view_key".to_string(), json!(view_key));
    obj.insert("dim_kind".to_string(), json!(dim_kind));
    match orient {
        Some(o) => {
            obj.insert("orient".to_string(), json!(o));
        }
        None => {
            obj.insert("orient".to_string(), Value::Null);
        }
    }
    obj.insert("refs".to_string(), Value::Array(ir_refs));
    obj.insert("line_at".to_string(), json!(line_at));
    match type_name {
        Some(tn) => {
            obj.insert("type_name".to_string(), json!(tn));
        }
        None => {
            obj.insert("type_name".to_string(), Value::Null);
        }
    }
    obj.insert("prefix".to_string(), json!(prefix));
    obj.insert("suffix".to_string(), json!(suffix));
    obj.insert("above".to_string(), json!(above));
    obj.insert("below".to_string(), json!(below));
    obj.insert("replace".to_string(), json!(replace));
    obj.insert("equality".to_string(), json!(equality));
    obj.insert("measured".to_string(), json!(measured));
    if !segment_texts.is_empty() {
        obj.insert(
            "extensions".to_string(),
            json!({ "segment_texts": segment_texts }),
        );
    }

    Ok(Some(Value::Object(obj)))
}

/// Create or surgically patch a BIMCraft `Dimension` (`category: "dimension"`) from an IR v0.4
/// `DrawingItem::Dimension`. Returns `Ok(None)` when skipped with a diagnostic.
#[allow(clippy::too_many_arguments)]
pub fn apply_dimension(
    item: &Map<String, Value>,
    target_view: &WrittenViewTarget,
    guid: &str,
    existing_rec: Option<&Map<String, Value>>,
    base_guid_to_name: &HashMap<String, String>,
    write_targets: &WriteTargetIndex,
    project: &mut Map<String, Value>,
    xform: &CoordXform,
    unit_scale: f64,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Map<String, Value>>, CliError> {
    let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
    if target_view.frame == ViewFrameKind::Sheet {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped dimension '{sync_key}': BIMCraft dimensions are not supported on sheets."),
            "metrics": { "sync_key": sync_key, "kind": "dimension" }
        }));
        return Ok(None);
    }

    let dim_kind = item
        .get("dim_kind")
        .and_then(Value::as_str)
        .unwrap_or("aligned")
        .to_ascii_lowercase();
    if !matches!(dim_kind.as_str(), "aligned" | "linear") {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped dimension '{sync_key}' (dim_kind='{dim_kind}'): only aligned and linear dimensions are supported in Phase 2a BIMCraft write."),
            "metrics": { "sync_key": sync_key, "kind": "dimension", "dim_kind": dim_kind }
        }));
        return Ok(None);
    }

    let orient: Option<&'static str> = if dim_kind == "linear" {
        let Some(raw_o) = item.get("orient").and_then(Value::as_str) else {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped linear dimension '{sync_key}': missing 'orient' ('horizontal' or 'vertical')."),
                "metrics": { "sync_key": sync_key, "kind": "dimension" }
            }));
            return Ok(None);
        };
        if !raw_o.eq_ignore_ascii_case("horizontal") && !raw_o.eq_ignore_ascii_case("vertical") {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped linear dimension '{sync_key}': invalid 'orient' '{raw_o}'."),
                "metrics": { "sync_key": sync_key, "kind": "dimension" }
            }));
            return Ok(None);
        }
        let (mapped_orient, non_orthogonal) =
            rotate_orient_if_orthogonal(raw_o, xform, target_view.frame);
        if non_orthogonal {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_ROTATION_APPROX",
                "message": format!(
                    "Linear dimension '{sync_key}' (orient='{raw_o}') encountered non-orthogonal coord_system.rotation_deg ({:.2} deg); BIMCraft linear dimensions only support horizontal/vertical axes.",
                    xform.rotation_deg
                ),
                "metrics": {
                    "sync_key": sync_key,
                    "kind": "dimension",
                    "orient": raw_o,
                    "rotation_deg": xform.rotation_deg
                }
            }));
        }
        Some(mapped_orient)
    } else {
        None
    };

    let Some(ir_at_raw) = read_p2(item.get("line_at")) else {
        return Err(CliError::validation(
            "INVALID_DRAWING",
            format!("Dimension '{sync_key}' is missing finite 'line_at' coordinates."),
            "Provide [x, y] for dimension.line_at.",
            None,
        ));
    };
    let at_mm = xform.untransform_view_p2(
        [ir_at_raw[0] * unit_scale, ir_at_raw[1] * unit_scale],
        target_view.frame,
    );

    let Some(raw_refs) = item.get("refs").and_then(Value::as_array) else {
        return Err(CliError::validation(
            "INVALID_DRAWING",
            format!("Dimension '{sync_key}' is missing 'refs'."),
            "Provide at least 2 references under dimension.refs.",
            None,
        ));
    };
    if raw_refs.len() < 2 {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped dimension '{sync_key}': aligned/linear dimensions require at least 2 references."),
            "metrics": { "sync_key": sync_key, "kind": "dimension", "ref_count": raw_refs.len() }
        }));
        return Ok(None);
    }

    let mut bimc_refs: Vec<Value> = Vec::with_capacity(raw_refs.len());
    for (idx, r) in raw_refs.iter().enumerate() {
        match write_targets.ir_dim_ref_to_bimc(r) {
            Ok(br) => bimc_refs.push(br),
            Err(reason) => {
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                    "message": format!("Skipped dimension '{sync_key}' (ref[{idx}]): {reason}."),
                    "metrics": { "sync_key": sync_key, "kind": "dimension", "ref_index": idx }
                }));
                return Ok(None);
            }
        }
    }

    let (want_level, want_view) = match target_view.frame {
        ViewFrameKind::Section | ViewFrameKind::Drafting => (
            target_view.bimc_view_guid.clone(),
            Some(target_view.bimc_view_guid.clone()),
        ),
        ViewFrameKind::Plan => {
            let Some(lvl) = target_view.level_guid.clone() else {
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                    "message": format!("Skipped dimension '{sync_key}': plan view has no resolved level GUID."),
                    "metrics": { "sync_key": sync_key, "kind": "dimension" }
                }));
                return Ok(None);
            };
            let v = target_view
                .is_explicit_planview
                .then(|| target_view.bimc_view_guid.clone());
            (lvl, v)
        }
        ViewFrameKind::Sheet => return Ok(None),
    };

    let ir_type_name = item
        .get("type_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let ir_seg_texts_opt: Option<Vec<Value>> = item
        .get("extensions")
        .and_then(|x| x.get("segment_texts"))
        .map(|v| normalize_segment_texts(Some(v)));

    if let Some(base) = existing_rec {
        // Surgical patch: clone base so `locked`, `equal`, `alignment` survive untouched!
        let mut rec = base.clone();

        // View / level / ceiling
        let cur_view_eff = base
            .get("view")
            .and_then(Value::as_str)
            .or_else(|| base.get("level").and_then(Value::as_str))
            .unwrap_or("");
        let cur_ceiling = base.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
        if !target_view.matches_bimc_view(cur_view_eff, cur_ceiling) {
            rec.insert("level".to_string(), json!(want_level));
            match want_view {
                Some(v) => {
                    rec.insert("view".to_string(), json!(v));
                }
                None => {
                    rec.remove("view");
                }
            }
            if target_view.ceiling {
                rec.insert("ceiling".to_string(), json!(true));
            } else {
                rec.remove("ceiling");
            }
        } else if target_view.frame == ViewFrameKind::Plan {
            // Ensure `level` matches if level GUID changed
            let cur_lvl = base.get("level").and_then(Value::as_str).unwrap_or("");
            if !same_guid(cur_lvl, &want_level) {
                rec.insert("level".to_string(), json!(want_level));
            }
        }

        // `kind` & `orient`
        let cur_kind = base
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("aligned")
            .to_ascii_lowercase();
        if cur_kind != dim_kind {
            rec.insert("kind".to_string(), json!(dim_kind));
        }
        match orient {
            Some(o) => {
                if base.get("orient").and_then(Value::as_str) != Some(o) {
                    rec.insert("orient".to_string(), json!(o));
                }
            }
            None => {
                rec.remove("orient");
            }
        }

        // `refs`
        let base_refs = base
            .get("refs")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if !bimc_refs_semantically_eq(base_refs, &bimc_refs) {
            rec.insert("refs".to_string(), Value::Array(bimc_refs));
        }

        // `at`
        let cur_at = read_p2(base.get("at"));
        if !cur_at.is_some_and(|p| pts2_close_mm(p, at_mm, COORD_TOL_MM)) {
            rec.insert("at".to_string(), json!(at_mm));
        }

        // `type`
        if let Some(tn) = ir_type_name {
            let cur_raw = base.get("type").and_then(Value::as_str).unwrap_or("");
            let cur_name = resolve_lib_name(cur_raw, base_guid_to_name);
            if cur_name != tn {
                ensure_dimension_type_in_project(project, tn);
                rec.insert("type".to_string(), json!(tn));
            }
        }

        // Text override fields (`prefix`, `suffix`, `above`, `below`, `replace`)
        for field in ["prefix", "suffix", "above", "below", "replace"] {
            if let Some(val) = item.get(field).and_then(Value::as_str) {
                let cur = base.get(field).and_then(Value::as_str).unwrap_or("");
                if cur != val {
                    if val.is_empty() {
                        rec.remove(field);
                    } else {
                        rec.insert(field.to_string(), json!(val));
                    }
                }
            }
        }

        // `equality` (display EQ text, distinct from `equal` constraint!)
        if let Some(eq_val) = item.get("equality").and_then(Value::as_bool) {
            let cur_eq = base
                .get("equality")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if cur_eq != eq_val {
                if eq_val {
                    rec.insert("equality".to_string(), json!(true));
                } else {
                    rec.remove("equality");
                }
            }
        }

        // Per-segment `texts[]` from `extensions.segment_texts`
        if let Some(ir_texts) = ir_seg_texts_opt {
            let cur_texts = normalize_segment_texts(base.get("texts"));
            if cur_texts != ir_texts {
                if ir_texts.is_empty() {
                    rec.remove("texts");
                } else {
                    rec.insert("texts".to_string(), Value::Array(ir_texts));
                }
            }
        }

        return Ok(Some(rec));
    }

    // Create new BIMCraft Dimension (never write `locked`, `equal`, or `alignment`)
    let type_name = ir_type_name.unwrap_or(DEFAULT_DIM_TYPE);
    ensure_dimension_type_in_project(project, type_name);

    let mut rec = Map::new();
    rec.insert("guid".to_string(), json!(guid));
    rec.insert("category".to_string(), json!("dimension"));
    rec.insert("level".to_string(), json!(want_level));
    if let Some(v) = want_view {
        rec.insert("view".to_string(), json!(v));
    }
    if target_view.ceiling {
        rec.insert("ceiling".to_string(), json!(true));
    }
    rec.insert("kind".to_string(), json!(dim_kind));
    if let Some(o) = orient {
        rec.insert("orient".to_string(), json!(o));
    }
    rec.insert("refs".to_string(), Value::Array(bimc_refs));
    rec.insert("at".to_string(), json!(at_mm));
    rec.insert("type".to_string(), json!(type_name));
    for field in ["prefix", "suffix", "above", "below", "replace"] {
        if let Some(val) = item.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            rec.insert(field.to_string(), json!(val));
        }
    }
    if item.get("equality").and_then(Value::as_bool) == Some(true) {
        rec.insert("equality".to_string(), json!(true));
    }
    if let Some(seg_texts) = ir_seg_texts_opt {
        if !seg_texts.is_empty() {
            rec.insert("texts".to_string(), Value::Array(seg_texts));
        }
    }

    Ok(Some(rec))
}
