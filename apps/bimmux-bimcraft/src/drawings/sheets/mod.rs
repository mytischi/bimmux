//! BIMCraft `Sheet` (`category: "sheet"`), title blocks (`title_block` family annotations and
//! legacy FORMAT <= 21 `title_blocks`), and `Viewport` (`category: "viewport"`) <-> IR v0.4
//! `DrawingView::Sheet` and `DrawingItem::Viewport`.
//!
//! All sheet and viewport coordinates are paper millimetres and are NEVER shifted or rotated
//! by `coord_system` or scaled by document `units`.

mod apply;
mod drafting_crop;
mod titleblock;
mod viewports;

pub use apply::apply_sheet;
#[allow(unused_imports)]
pub(crate) use drafting_crop::compute_drafting_content_crop;
pub use titleblock::{collect_title_block_annotations, is_title_block_family, strip_family_prefix};
pub use viewports::{apply_viewport, extract_viewport, ViewportPlacementTracker};
#[allow(unused_imports)]
pub use viewports::ViewportRecord;

use crate::drawings::identity::{resolve_export_identity, DrawingSidecar};
use crate::drawings::types::resolve_lib_name;
use crate::drawings::views::{ExportedViewTarget, ViewFrameKind};
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use titleblock::title_block_family_paper;

/// Minimum custom paper side in BIMCraft (mm).
pub const MIN_PAPER_MM: f64 = 100.0;
/// Maximum custom paper side in BIMCraft (mm, ARCH E = 48 in).
pub const MAX_PAPER_MM: f64 = 1219.2;
/// Default viewport title template in BIMCraft.
pub(super) const DEFAULT_TITLE_TEXT: &str = "{View Name}";
/// Parameter keys internal to BIMCraft / bimmux that should not be mirrored as user sheet fields.
const INTERNAL_PARAM_KEYS: &[&str] = &[
    "bimmux_sync_key",
    "bimpipe_sync_key",
    "revit_unique_id",
    "phase_created",
    "phase_demolished",
    "design_option",
    "paint",
    "mass",
];

const NAMED_PAPERS: &[(&str, [f64; 2])] = &[
    ("A0", [1189.0, 841.0]),
    ("A1", [841.0, 594.0]),
    ("A2", [594.0, 420.0]),
    ("A3", [420.0, 297.0]),
    ("A4", [297.0, 210.0]),
    ("B1", [1000.0, 707.0]),
    ("B2", [707.0, 500.0]),
    ("B3", [500.0, 353.0]),
    ("B4", [353.0, 250.0]),
    ("ARCH A", [304.8, 228.6]),
    ("ARCH B", [457.2, 304.8]),
    ("ARCH C", [609.6, 457.2]),
    ("ARCH D", [914.4, 609.6]),
    ("ARCH E", [1219.2, 914.4]),
    ("ARCH E1", [1066.8, 762.0]),
    ("ARCH E2", [965.2, 660.4]),
    ("ARCH E3", [990.6, 685.8]),
    ("ANSI A", [279.4, 215.9]),
    ("ANSI B", [431.8, 279.4]),
    ("ANSI C", [558.8, 431.8]),
    ("ANSI D", [863.6, 558.8]),
    ("ANSI E", [1117.6, 863.6]),
    ("SUPER B", [482.6, 330.2]),
];

pub(super) fn read_p2(val: Option<&Value>) -> Option<[f64; 2]> {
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

/// Normalize an angle in degrees into BIMCraft's required `[0, 360)` range.
pub fn normalize_bimc_angle_deg(degrees: f64) -> f64 {
    if !degrees.is_finite() {
        return 0.0;
    }
    let a = degrees.rem_euclid(360.0);
    if (a - 360.0).abs() <= 1e-9 || a.abs() <= 1e-9 {
        0.0
    } else {
        a
    }
}

fn canonical_paper_name(raw: &str) -> String {
    let upper = raw.trim().to_ascii_uppercase();
    let iso = upper
        .strip_prefix("ISO")
        .map(str::trim_start)
        .unwrap_or(&upper);
    match iso {
        "A0" | "A1" | "A2" | "A3" | "A4" | "B1" | "B2" | "B3" | "B4" => iso.to_string(),
        "ARCHA" => "ARCH A".to_string(),
        "ARCHB" => "ARCH B".to_string(),
        "ARCHC" => "ARCH C".to_string(),
        "ARCHD" => "ARCH D".to_string(),
        "ARCHE" => "ARCH E".to_string(),
        "ARCHE1" => "ARCH E1".to_string(),
        "ARCHE2" => "ARCH E2".to_string(),
        "ARCHE3" => "ARCH E3".to_string(),
        "ANSIA" | "LETTER" => "ANSI A".to_string(),
        "ANSIB" | "TABLOID" | "LEDGER" => "ANSI B".to_string(),
        "ANSIC" => "ANSI C".to_string(),
        "ANSID" => "ANSI D".to_string(),
        "ANSIE" => "ANSI E".to_string(),
        "SUPERB" | "SUPER-B" => "SUPER B".to_string(),
        _ => upper,
    }
}

/// Look up a BIMCraft named paper size, returning `(canonical_name, [landscape_w, landscape_h])`.
pub fn lookup_named_paper(raw: &str) -> Option<(&'static str, [f64; 2])> {
    let canon = canonical_paper_name(raw);
    NAMED_PAPERS
        .iter()
        .copied()
        .find(|(name, _)| *name == canon.as_str())
}

/// Compute paper `[width_mm, height_mm]` for a BIMCraft `Sheet` (`size` + `orientation`),
/// matching BIMCraft `Sheet::paper()`.
pub fn parse_bimc_paper_mm(size: &str, orientation: &str) -> Option<[f64; 2]> {
    let base = if let Some((_, dims)) = lookup_named_paper(size) {
        dims
    } else {
        let upper = size.trim().to_ascii_uppercase();
        let (w_s, h_s) = upper.split_once(['X', '×'])?;
        let w: f64 = w_s.trim().parse().ok()?;
        let h: f64 = h_s.trim().parse().ok()?;
        if !(w.is_finite()
            && h.is_finite()
            && (MIN_PAPER_MM..=MAX_PAPER_MM).contains(&w)
            && (MIN_PAPER_MM..=MAX_PAPER_MM).contains(&h))
        {
            return None;
        }
        [w, h]
    };
    if orientation.eq_ignore_ascii_case("portrait") {
        Some([base[1], base[0]])
    } else {
        Some(base)
    }
}

pub(super) fn format_mm_compact(v: f64) -> String {
    let rounded = (v * 100.0).round() / 100.0;
    if (rounded - rounded.round()).abs() <= 1e-6 {
        format!("{}", rounded.round() as i64)
    } else {
        let mut s = format!("{rounded:.2}");
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
        s
    }
}

/// Resolve IR sheet `(size, orientation, width_mm, height_mm)` into a valid BIMCraft
/// `(size_str, orientation_str, [clamped_w, clamped_h], was_clamped)`.
pub(super) fn resolve_bimc_sheet_paper(
    ir_size: Option<&str>,
    ir_orient: Option<&str>,
    raw_width_mm: f64,
    raw_height_mm: f64,
) -> (String, &'static str, [f64; 2], bool) {
    let w = raw_width_mm.clamp(MIN_PAPER_MM, MAX_PAPER_MM);
    let h = raw_height_mm.clamp(MIN_PAPER_MM, MAX_PAPER_MM);
    let clamped = (w - raw_width_mm).abs() > 1e-6 || (h - raw_height_mm).abs() > 1e-6;

    let orient: &'static str = match ir_orient.map(str::trim) {
        Some(o) if o.eq_ignore_ascii_case("portrait") => "portrait",
        Some(o) if o.eq_ignore_ascii_case("landscape") => "landscape",
        _ => {
            if h > w + 0.5 {
                "portrait"
            } else {
                "landscape"
            }
        }
    };

    // 1. Explicit named size whose dimensions match (w, h) under `orient`
    if let Some(sz) = ir_size.map(str::trim).filter(|s| !s.is_empty()) {
        if !sz.eq_ignore_ascii_case("custom") {
            if let Some((canon, dims)) = lookup_named_paper(sz) {
                let expected = if orient == "portrait" {
                    [dims[1], dims[0]]
                } else {
                    dims
                };
                if (expected[0] - w).abs() <= 1.0 && (expected[1] - h).abs() <= 1.0 {
                    return (canon.to_string(), orient, [w, h], clamped);
                }
            }
        }
    }

    // 2. When IR size was omitted (not explicitly "Custom"), match a standard named paper
    let explicit_custom = ir_size
        .map(str::trim)
        .is_some_and(|s| s.eq_ignore_ascii_case("custom"));
    if !explicit_custom {
        for &(canon, dims) in NAMED_PAPERS {
            let expected = if orient == "portrait" {
                [dims[1], dims[0]]
            } else {
                dims
            };
            if (expected[0] - w).abs() <= 0.5 && (expected[1] - h).abs() <= 0.5 {
                return (canon.to_string(), orient, [w, h], clamped);
            }
        }
    }

    // 3. Custom "W x H": remember BIMCraft `Sheet::paper()` swaps W & H when `orientation == "portrait"`!
    let custom_str = if orient == "portrait" {
        format!("{} x {}", format_mm_compact(h), format_mm_compact(w))
    } else {
        format!("{} x {}", format_mm_compact(w), format_mm_compact(h))
    };
    (custom_str, orient, [w, h], clamped)
}


pub(super) fn is_internal_param_key(name: &str) -> bool {
    INTERNAL_PARAM_KEYS
        .iter()
        .any(|k| k.eq_ignore_ascii_case(name))
}

fn to_ir_parameter_value(val: &Value) -> Option<Value> {
    match val {
        Value::String(_) | Value::Bool(_) | Value::Null => Some(val.clone()),
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()).map(|_| val.clone()),
        _ => None,
    }
}

/// Export a BIMCraft `Sheet` (`category: "sheet"`) to IR v0.4 `DrawingView::Sheet`.
#[allow(clippy::too_many_arguments)]
pub fn extract_sheet(
    id_str: &str,
    el: &Value,
    root: &Map<String, Value>,
    guid_to_name: &HashMap<String, String>,
    title_block_ann: Option<(&String, &Value)>,
    sidecar: Option<&DrawingSidecar>,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<(Value, ExportedViewTarget)>, CliError> {
    let raw_guid = el.get("guid").and_then(Value::as_str);
    let label = format!("sheet id={id_str}");
    let (sync_key, revit_uid) = resolve_export_identity("sheet", raw_guid, &label, sidecar)?;

    let number = el
        .get("number")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id_str);
    let name = el
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(number);

    let raw_size = el.get("size").and_then(Value::as_str).unwrap_or("A3");
    let raw_orient = el
        .get("orientation")
        .and_then(Value::as_str)
        .unwrap_or("landscape");
    let orientation = if raw_orient.eq_ignore_ascii_case("portrait") {
        "portrait"
    } else {
        "landscape"
    };

    // Resolve title block: prefer FORMAT 22 title-block family annotation, fallback to legacy FORMAT <= 21 field.
    let mut tb_paper: Option<[f64; 2]> = None;
    let mut parameters = Map::new();

    // 1. Sheet's own `params`
    if let Some(params_obj) = el.get("params").and_then(Value::as_object) {
        for (pk, pv) in params_obj {
            let pname = resolve_lib_name(pk, guid_to_name).trim();
            if pname.is_empty() || is_internal_param_key(pname) {
                continue;
            }
            if let Some(ir_v) = to_ir_parameter_value(pv) {
                parameters.insert(pname.to_string(), ir_v);
            }
        }
    }
    // 2. Legacy FORMAT <= 21 `fields`
    if let Some(fields_obj) = el.get("fields").and_then(Value::as_object) {
        for (fk, fv) in fields_obj {
            let fname = fk.trim();
            if fname.is_empty() || is_internal_param_key(fname) {
                continue;
            }
            if let Some(ir_v) = to_ir_parameter_value(fv) {
                parameters.entry(fname.to_string()).or_insert(ir_v);
            }
        }
    }

    let titleblock_val: Value = if let Some((_, tb_el)) = title_block_ann {
        let raw_fam = tb_el.get("family").and_then(Value::as_str).unwrap_or("");
        let fam_name = resolve_lib_name(raw_fam, guid_to_name).trim().to_string();
        let raw_type = tb_el.get("type").and_then(Value::as_str).unwrap_or("");
        let resolved_type = resolve_lib_name(raw_type, guid_to_name);
        let type_name = strip_family_prefix(&fam_name, resolved_type)
            .trim()
            .to_string();
        if !fam_name.is_empty() && !type_name.is_empty() {
            tb_paper = title_block_family_paper(root, &fam_name, &type_name);
            if let Some(tb_params) = tb_el.get("params").and_then(Value::as_object) {
                for (pk, pv) in tb_params {
                    let resolved = resolve_lib_name(pk, guid_to_name);
                    let pname = strip_family_prefix(&fam_name, resolved).trim();
                    if pname.is_empty() || is_internal_param_key(pname) {
                        continue;
                    }
                    if let Some(ir_v) = to_ir_parameter_value(pv) {
                        parameters.entry(pname.to_string()).or_insert(ir_v);
                    }
                }
            }
            json!({
                "family_name": fam_name,
                "type_name": type_name
            })
        } else {
            Value::Null
        }
    } else if let Some(raw_tb) = el
        .get("title_block")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
    {
        let tb_name = resolve_lib_name(raw_tb, guid_to_name).trim();
        if !tb_name.is_empty() {
            let type_name = lookup_named_paper(raw_size)
                .map(|(n, _)| n.to_string())
                .unwrap_or_else(|| tb_name.to_string());
            json!({
                "family_name": tb_name,
                "type_name": type_name
            })
        } else {
            Value::Null
        }
    } else {
        Value::Null
    };

    let Some([width_mm, height_mm]) =
        tb_paper.or_else(|| parse_bimc_paper_mm(raw_size, orientation))
    else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft sheet (id={id_str}, number='{number}'): unrecognized paper size '{raw_size}'."),
            "metrics": { "bimcraft_id": id_str, "category": "sheet", "size": raw_size }
        }));
        return Ok(None);
    };

    let ir_size_label = if let Some((canon, dims)) = lookup_named_paper(raw_size) {
        let expected = if orientation == "portrait" {
            [dims[1], dims[0]]
        } else {
            dims
        };
        if (expected[0] - width_mm).abs() <= 1.0 && (expected[1] - height_mm).abs() <= 1.0 {
            canon.to_string()
        } else {
            "Custom".to_string()
        }
    } else {
        "Custom".to_string()
    };

    // 3. FORMAT 23+ native `sheet.date` fallback when neither `params["Sheet Issue Date"]`
    //    (including title-block params) nor legacy `fields["DATE"]` is set.
    let has_sheet_issue_date = parameters
        .get("Sheet Issue Date")
        .is_some_and(|v| !v.as_str().is_some_and(|s| s.trim().is_empty()));
    let has_fields_date = el
        .get("fields")
        .and_then(Value::as_object)
        .and_then(|f| f.get("DATE"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if !has_sheet_issue_date && !has_fields_date {
        if let Some(date_str) = el
            .get("date")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parameters.insert("Sheet Issue Date".to_string(), json!(date_str));
        }
    }

    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sync_key));
    obj.insert("kind".to_string(), json!("sheet"));
    if let Some(uid) = revit_uid {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert("number".to_string(), json!(number));
    obj.insert("name".to_string(), json!(name));
    obj.insert("size".to_string(), json!(ir_size_label));
    obj.insert("orientation".to_string(), json!(orientation));
    obj.insert("width_mm".to_string(), json!(width_mm));
    obj.insert("height_mm".to_string(), json!(height_mm));
    obj.insert("titleblock".to_string(), titleblock_val);
    obj.insert("parameters".to_string(), Value::Object(parameters));

    let target = ExportedViewTarget {
        sync_key,
        frame: ViewFrameKind::Sheet,
    };
    Ok(Some((Value::Object(obj), target)))
}

/// Collect existing sheet numbers in `project.elements` (`number -> element_id`).
pub fn collect_existing_sheet_numbers(project: &Map<String, Value>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(elems) = project.get("elements").and_then(Value::as_object) {
        for (id_s, el) in elems {
            if el.get("category").and_then(Value::as_str) == Some("sheet") {
                if let Some(num) = el
                    .get("number")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    map.entry(num.to_string()).or_insert_with(|| id_s.clone());
                }
            }
        }
    }
    map
}

pub(super) fn resolve_unique_sheet_number(
    desired: &str,
    self_id: Option<&str>,
    used_sheet_numbers: &HashMap<String, String>,
) -> (String, bool) {
    let base = desired.trim();
    let base = if base.is_empty() { "S-01" } else { base };
    let is_available = |cand: &str| {
        used_sheet_numbers
            .get(cand)
            .is_none_or(|owner| self_id.is_some_and(|sid| sid == owner))
    };
    if is_available(base) {
        return (base.to_string(), false);
    }
    let mut suffix = 2usize;
    loop {
        let cand = format!("{base} ({suffix})");
        if is_available(&cand) {
            return (cand, true);
        }
        suffix += 1;
    }
}
