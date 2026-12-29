//! BIMCraft `Sheet` (`category: "sheet"`), title blocks (`title_block` family annotations and
//! legacy FORMAT <= 21 `title_blocks`), and `Viewport` (`category: "viewport"`) <-> IR v0.4
//! `DrawingView::Sheet` and `DrawingItem::Viewport`.
//!
//! All sheet and viewport coordinates are paper millimetres and are NEVER shifted or rotated
//! by `coord_system` or scaled by document `units`.

use crate::drawings::identity::{
    normalize_guid_hex, resolve_export_identity, same_guid, DrawingSidecar,
};
use crate::drawings::types::{ensure_drawing_library_entry, resolve_lib_name};
use crate::drawings::views::{
    alloc_fresh_element_id, find_element_id_by_guid, materialize_primary_ceiling_planview,
    resolve_drawing_slot, AppliedViews, ExportedViewTarget, ViewExportOutput, ViewFrameKind,
    WrittenViewTarget,
};
use crate::drawings::{angles_close_deg, pts2_close_mm, COORD_TOL_MM};
use crate::guids::GuidIndex;
use crate::json_mut::object_mut;
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Minimum custom paper side in BIMCraft (mm).
pub const MIN_PAPER_MM: f64 = 100.0;
/// Maximum custom paper side in BIMCraft (mm, ARCH E = 48 in).
pub const MAX_PAPER_MM: f64 = 1219.2;
/// Default viewport title template in BIMCraft.
const DEFAULT_TITLE_TEXT: &str = "{View Name}";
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

fn format_mm_compact(v: f64) -> String {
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
fn resolve_bimc_sheet_paper(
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

/// Strip `"<family>: "` prefix from a BIMCraft `family-type` or `family-parameter` library name.
pub fn strip_family_prefix<'a>(family_name: &str, resolved_name: &'a str) -> &'a str {
    let prefix = format!("{family_name}: ");
    resolved_name.strip_prefix(&prefix).unwrap_or(resolved_name)
}

/// Returns `true` if `raw_family` (GUID or literal name) refers to a `category: "title_block"`
/// family inside `root.families`.
pub fn is_title_block_family(
    root: &Map<String, Value>,
    raw_family: &str,
    guid_to_name: &HashMap<String, String>,
) -> bool {
    let fam_name = resolve_lib_name(raw_family, guid_to_name);
    root.get("families")
        .and_then(|f| f.get(fam_name))
        .and_then(|fv| fv.get("category"))
        .and_then(Value::as_str)
        == Some("title_block")
}

/// Scan `sorted_entries` for FORMAT 22 title-block `Element::Annotation` records placed on sheets.
/// Returns `(by_sheet_hex -> (id_str, el), consumed_element_ids)`.
pub fn collect_title_block_annotations<'a>(
    root: &Map<String, Value>,
    sorted_entries: &[(&'a String, &'a Value)],
    guid_to_name: &HashMap<String, String>,
) -> (HashMap<String, (&'a String, &'a Value)>, HashSet<String>) {
    let mut by_sheet_hex: HashMap<String, (&'a String, &'a Value)> = HashMap::new();
    let mut consumed_ids: HashSet<String> = HashSet::new();
    for (id_str, el) in sorted_entries {
        if el.get("category").and_then(Value::as_str) != Some("annotation") {
            continue;
        }
        let raw_fam = el.get("family").and_then(Value::as_str).unwrap_or("");
        if !is_title_block_family(root, raw_fam, guid_to_name) {
            continue;
        }
        let raw_view = el.get("view").and_then(Value::as_str).unwrap_or("");
        if let Some(sheet_hex) = normalize_guid_hex(raw_view) {
            by_sheet_hex.entry(sheet_hex).or_insert((*id_str, *el));
            consumed_ids.insert((*id_str).clone());
        }
    }
    (by_sheet_hex, consumed_ids)
}

/// Extract `[Sheet Width, Sheet Height]` from a BIMCraft `title_block` family type, if valid.
fn title_block_family_paper(
    root: &Map<String, Value>,
    fam_name: &str,
    type_name: &str,
) -> Option<[f64; 2]> {
    let fam = root.get("families")?.get(fam_name)?;
    let mut default_w: Option<f64> = None;
    let mut default_h: Option<f64> = None;
    if let Some(params) = fam.get("parameters").and_then(Value::as_array) {
        for p in params {
            let pname = p.get("name").and_then(Value::as_str).unwrap_or("");
            if let Some(v) = p.get("value").and_then(Value::as_f64).filter(|x| x.is_finite()) {
                if pname == "Sheet Width" {
                    default_w = Some(v);
                } else if pname == "Sheet Height" {
                    default_h = Some(v);
                }
            }
        }
    }
    let t_vals = fam.get("types").and_then(|t| t.get(type_name));
    let w = t_vals
        .and_then(|tv| tv.get("Sheet Width"))
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .or(default_w)?;
    let h = t_vals
        .and_then(|tv| tv.get("Sheet Height"))
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .or(default_h)?;
    if w > 0.0 && h > 0.0 {
        Some([w, h])
    } else {
        None
    }
}

fn is_internal_param_key(name: &str) -> bool {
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

fn resolve_unique_sheet_number(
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

/// Find an existing FORMAT 22 title block `Element::Annotation` on `sheet_guid`, if any.
fn find_title_block_annotation_on_sheet(
    project: &Map<String, Value>,
    sheet_guid: &str,
    guid_to_name: &HashMap<String, String>,
) -> Option<(String, Map<String, Value>)> {
    let elems = project.get("elements").and_then(Value::as_object)?;
    for (id_s, el) in elems {
        if el.get("category").and_then(Value::as_str) != Some("annotation") {
            continue;
        }
        let view_g = el.get("view").and_then(Value::as_str).unwrap_or("");
        if !same_guid(view_g, sheet_guid) {
            continue;
        }
        let raw_fam = el.get("family").and_then(Value::as_str).unwrap_or("");
        if is_title_block_family(project, raw_fam, guid_to_name) {
            if let Some(obj) = el.as_object() {
                return Some((id_s.clone(), obj.clone()));
            }
        }
    }
    None
}

/// Ensure a valid BIMCraft FORMAT 22 `title_block` family and type exist in `project.families`
/// and `project.library`, returning `(resolved_family_name, family_guid, family_type_guid)`.
fn ensure_title_block_family_and_type(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    desired_family: &str,
    desired_type: &str,
    paper_mm: [f64; 2],
    diagnostics: &mut Vec<Value>,
) -> (String, String, String) {
    let fam_base = desired_family.trim();
    let fam_base = if fam_base.is_empty() {
        "Title Block"
    } else {
        fam_base
    };
    let type_name = desired_type.trim();
    let type_name = if type_name.is_empty() {
        "Default"
    } else {
        type_name
    };

    // Avoid colliding with an existing non-title_block family
    let resolved_fam = {
        let existing_cat = project
            .get("families")
            .and_then(|f| f.get(fam_base))
            .and_then(|fv| fv.get("category"))
            .and_then(Value::as_str);
        match existing_cat {
            None | Some("title_block") => fam_base.to_string(),
            Some(other) => {
                let mut cand = format!("{fam_base} (Title Block)");
                let mut n = 2usize;
                while project
                    .get("families")
                    .and_then(|f| f.get(&cand))
                    .and_then(|fv| fv.get("category"))
                    .and_then(Value::as_str)
                    .is_some_and(|c| c != "title_block")
                {
                    cand = format!("{fam_base} (Title Block {n})");
                    n += 1;
                }
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_VIEW_RENAMED",
                    "message": format!(
                        "Title block family '{fam_base}' collided with existing '{other}' family; created '{cand}'."
                    ),
                    "metrics": { "original_family": fam_base, "resolved_family": cand }
                }));
                cand
            }
        }
    };

    let w = paper_mm[0].clamp(MIN_PAPER_MM, MAX_PAPER_MM);
    let h = paper_mm[1].clamp(MIN_PAPER_MM, MAX_PAPER_MM);

    let fam_exists = project
        .get("families")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key(&resolved_fam));

    if !fam_exists {
        // Synthesize a valid BIMCraft FORMAT 22 starter ISO-style title block family:
        // - Outer paper boundary [0, 0]..[Sheet Width, Sheet Height]
        // - Inner architectural margin border (20 mm left binding margin, 10 mm top/right/bottom,
        //   clamped gracefully for small paper sizes)
        // - Bottom-right ISO title block box (185 x 55 mm, scaled/clamped to fit small sheets)
        //   with dividers and BIMCraft labels referencing Sheet Number, Sheet Name, Scale,
        //   Drawn By, Checked By, Sheet Issue Date, Project Name, and Project Number.
        let left_m = if w >= 200.0 {
            20.0
        } else {
            (w * 0.08).clamp(5.0, 20.0)
        };
        let edge_m = if w.min(h) >= 200.0 {
            10.0
        } else {
            (w.min(h) * 0.05).clamp(5.0, 10.0)
        };
        let avail_w = (w - left_m - edge_m).max(20.0);
        let avail_h = (h - 2.0 * edge_m).max(20.0);
        let box_w = 185.0_f64.min(avail_w * 0.85).max(40.0_f64.min(avail_w));
        let box_h = 55.0_f64.min(avail_h * 0.45).max(24.0_f64.min(avail_h));
        let scale_f = (box_w / 185.0).min(box_h / 55.0).clamp(0.45, 1.0);

        let x_from_right = |offset: f64| -> Value {
            let d = edge_m + offset;
            json!(format!("Sheet Width - {}", format_mm_compact(d)))
        };
        let top_expr = format!("Sheet Height - {}", format_mm_compact(edge_m));
        let right_expr = format!("Sheet Width - {}", format_mm_compact(edge_m));
        let box_left = x_from_right(box_w);
        let box_top = edge_m + box_h;

        // Horizontal rows inside title block:
        //   [edge_m .. row1_y]:           bottom metadata strip (Scale | Drawn By | Checked By | Date)
        //   [row1_y .. row2_y]:           Sheet Name (left) + Sheet Number (right, spanning bottom+mid)
        //   [row2_y .. box_top]:          Project Name (left) + Project Number (right)
        let row1_y = edge_m + box_h * (17.0 / 55.0);
        let row2_y = edge_m + box_h * (38.0 / 55.0);
        let num_col_w = box_w * (50.0 / 185.0);
        let left_zone_w = box_w - num_col_w;
        let col1_from_right = num_col_w + left_zone_w * (100.0 / 135.0);
        let col2_from_right = num_col_w + left_zone_w * (65.0 / 135.0);
        let col3_from_right = num_col_w + left_zone_w * (30.0 / 135.0);
        let pad_x = 3.0 * scale_f;

        let caption_h = (1.6 * scale_f).max(1.2);
        let meta_h = (2.2 * scale_f).max(1.5);
        let title_h = (3.5 * scale_f).max(2.0);
        let proj_h = (4.0 * scale_f).max(2.2);
        let sheet_num_h = (6.5 * scale_f).max(3.2);

        let static_label = |at: [Value; 2], height: f64, align: &str, text: &str| -> Value {
            json!({
                "text": {
                    "at": at,
                    "height": height,
                    "value": text,
                    "align": align,
                    "valign": "top"
                }
            })
        };
        let param_label =
            |at: [Value; 2], height: f64, align: &str, valign: &str, param: &str, sample: &str| -> Value {
                json!({
                    "text": {
                        "at": at,
                        "height": height,
                        "value": "",
                        "align": align,
                        "valign": valign,
                        "parts": [{ "parameter": param, "sample": sample }]
                    }
                })
            };

        let symbols = vec![
            // Outer paper boundary
            json!({
                "line": [
                    [0.0, 0.0],
                    ["Sheet Width", 0.0],
                    ["Sheet Width", "Sheet Height"],
                    [0.0, "Sheet Height"],
                    [0.0, 0.0]
                ],
                "style": "Thin Lines"
            }),
            // Inner architectural margin border
            json!({
                "line": [
                    [left_m, edge_m],
                    [&right_expr, edge_m],
                    [&right_expr, &top_expr],
                    [left_m, &top_expr],
                    [left_m, edge_m]
                ],
                "style": "Wide Lines"
            }),
            // Title block outer box (bottom-right corner inside border)
            json!({
                "line": [
                    [&box_left, edge_m],
                    [&box_left, box_top],
                    [&right_expr, box_top]
                ],
                "style": "Wide Lines"
            }),
            // Horizontal dividers
            json!({
                "line": [[&box_left, row2_y], [x_from_right(0.0), row2_y]],
                "style": "Medium Lines"
            }),
            json!({
                "line": [[&box_left, row1_y], [x_from_right(num_col_w), row1_y]],
                "style": "Thin Lines"
            }),
            // Vertical dividers
            json!({
                "line": [[x_from_right(num_col_w), edge_m], [x_from_right(num_col_w), box_top]],
                "style": "Medium Lines"
            }),
            json!({
                "line": [[x_from_right(col1_from_right), edge_m], [x_from_right(col1_from_right), row1_y]],
                "style": "Thin Lines"
            }),
            json!({
                "line": [[x_from_right(col2_from_right), edge_m], [x_from_right(col2_from_right), row1_y]],
                "style": "Thin Lines"
            }),
            json!({
                "line": [[x_from_right(col3_from_right), edge_m], [x_from_right(col3_from_right), row1_y]],
                "style": "Thin Lines"
            }),
            // Project band (top row)
            static_label([x_from_right(box_w - pad_x), json!(box_top - 2.0 * scale_f)], caption_h, "left", "PROJECT"),
            param_label([x_from_right(box_w - pad_x), json!(row2_y + 3.0 * scale_f)], proj_h, "left", "bottom", "Project Name", "PROJECT"),
            static_label([x_from_right(num_col_w - pad_x), json!(box_top - 2.0 * scale_f)], caption_h, "left", "PROJECT NO."),
            param_label([x_from_right(num_col_w - pad_x), json!(row2_y + 3.0 * scale_f)], meta_h, "left", "bottom", "Project Number", "0001"),
            // Sheet Name (middle-left) & Sheet Number (right large cell)
            static_label([x_from_right(box_w - pad_x), json!(row2_y - 2.0 * scale_f)], caption_h, "left", "SHEET NAME"),
            param_label([x_from_right(box_w - pad_x), json!(row1_y + 4.0 * scale_f)], title_h, "left", "bottom", "Sheet Name", "SHEET NAME"),
            static_label([x_from_right(num_col_w - pad_x), json!(row2_y - 2.0 * scale_f)], caption_h, "left", "SHEET NO."),
            param_label([x_from_right(num_col_w * 0.5), json!(edge_m + (row2_y - edge_m) * 0.42)], sheet_num_h, "center", "middle", "Sheet Number", "A-101"),
            // Bottom metadata cells: Scale | Drawn By | Checked By | Date
            static_label([x_from_right(box_w - pad_x), json!(row1_y - 2.0 * scale_f)], caption_h, "left", "SCALE"),
            param_label([x_from_right(box_w - pad_x), json!(edge_m + 3.0 * scale_f)], meta_h, "left", "bottom", "Scale", "1 : 100"),
            static_label([x_from_right(col1_from_right - pad_x), json!(row1_y - 2.0 * scale_f)], caption_h, "left", "DRAWN BY"),
            param_label([x_from_right(col1_from_right - pad_x), json!(edge_m + 3.0 * scale_f)], meta_h, "left", "bottom", "Drawn By", "AUTHOR"),
            static_label([x_from_right(col2_from_right - pad_x), json!(row1_y - 2.0 * scale_f)], caption_h, "left", "CHECKED BY"),
            param_label([x_from_right(col2_from_right - pad_x), json!(edge_m + 3.0 * scale_f)], meta_h, "left", "bottom", "Checked By", "CHECKER"),
            static_label([x_from_right(col3_from_right - pad_x), json!(row1_y - 2.0 * scale_f)], caption_h, "left", "DATE"),
            param_label([x_from_right(col3_from_right - pad_x), json!(edge_m + 3.0 * scale_f)], meta_h, "left", "bottom", "Sheet Issue Date", "2026-01-01"),
        ];

        let fam_def = json!({
            "category": "title_block",
            "parameters": [
                { "name": "Sheet Width", "kind": "length", "value": w },
                { "name": "Sheet Height", "kind": "length", "value": h },
                { "name": "Drawn By", "kind": "text", "instance": true, "value": "" },
                { "name": "Checked By", "kind": "text", "instance": true, "value": "" },
                { "name": "Sheet Issue Date", "kind": "text", "instance": true, "value": "" }
            ],
            "types": {
                type_name: {
                    "Sheet Width": w,
                    "Sheet Height": h
                }
            },
            "symbols": symbols
        });
        object_mut(project, "families").insert(resolved_fam.clone(), fam_def);

        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_STUB_FAMILY",
            "message": format!(
                "Synthesized starter ISO title block family '{resolved_fam}' (type '{type_name}', {}x{} mm) because it was not present in --base.",
                format_mm_compact(w),
                format_mm_compact(h)
            ),
            "metrics": {
                "kind": "title_block",
                "family_name": resolved_fam,
                "type_name": type_name,
                "width_mm": w,
                "height_mm": h
            }
        }));
    } else if let Some(fam_obj) = project
        .get_mut("families")
        .and_then(Value::as_object_mut)
        .and_then(|m| m.get_mut(&resolved_fam))
        .and_then(Value::as_object_mut)
    {
        let types_map = object_mut(fam_obj, "types");
        types_map.entry(type_name.to_string()).or_insert_with(|| {
            json!({
                "Sheet Width": w,
                "Sheet Height": h
            })
        });
    }

    let fam_guid = ensure_drawing_library_entry(project, next_id, "family", &resolved_fam);
    let full_type_name = format!("{resolved_fam}: {type_name}");
    let type_guid = ensure_drawing_library_entry(project, next_id, "family-type", &full_type_name);
    (resolved_fam, fam_guid, type_guid)
}

/// Maps sheet parameter keys (English, snake_case, and localized Russian) to canonical
/// BIMCraft title-block parameter names with explicit precedence (lower priority number wins).
///
/// Only true same-role aliases are mapped — cross-role fallbacks are intentionally forbidden
/// (#57): `Approved By` / `Утвердил` MUST NOT populate `Checked By`, and `Designed By` /
/// `Разработал` / `Кем разработано` / `Выполнил` MUST NOT populate `Drawn By`.
///
/// Priority order:
/// - `"Drawn By"`: `Drawn By`/`drawn_by` (0) > `Чертил` (`SHEET_DRAWN_BY`, 1)
/// - `"Checked By"`: `Checked By`/`checked_by` (0) > `Проверил`/`Кем проверено` (1)
/// - `"Sheet Issue Date"`: `Sheet Issue Date`/`sheet_issue_date` (0) > `Issue Date`/`issue_date` (1) > `Дата утверждения листа`/`Дата выпуска листа` (2)
fn canonical_sheet_tb_param(raw_key: &str) -> Option<(&'static str, u8)> {
    match raw_key.trim().to_lowercase().as_str() {
        "drawn by" | "drawn_by" => Some(("Drawn By", 0)),
        "чертил" => Some(("Drawn By", 1)),
        "checked by" | "checked_by" => Some(("Checked By", 0)),
        "проверил" | "кем проверено" => Some(("Checked By", 1)),
        "sheet issue date" | "sheet_issue_date" => Some(("Sheet Issue Date", 0)),
        "issue date" | "issue_date" => Some(("Sheet Issue Date", 1)),
        "дата утверждения листа" | "дата выпуска листа" => Some(("Sheet Issue Date", 2)),
        _ => None,
    }
}

struct ProjectParamMeta {
    scope: String,
    kind: String,
    targets_titleblock: bool,
    targets_sheet: bool,
}

fn get_project_param_meta(
    project: &Map<String, Value>,
    param_name: &str,
) -> Option<ProjectParamMeta> {
    let obj = project
        .get("parameters")
        .and_then(|p| p.get(param_name))
        .and_then(Value::as_object)?;
    let scope = obj
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("instance")
        .to_string();
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("text")
        .to_string();
    let cats = obj.get("categories").and_then(Value::as_array);
    let targets_titleblock =
        cats.is_some_and(|a| a.iter().any(|c| c.as_str() == Some("titleblock")));
    let targets_sheet = cats.is_some_and(|a| a.iter().any(|c| c.as_str() == Some("sheet")));
    Some(ProjectParamMeta {
        scope,
        kind,
        targets_titleblock,
        targets_sheet,
    })
}

fn collect_tb_family_params(
    project: &Map<String, Value>,
    fam_name: &str,
) -> HashMap<String, (String, bool)> {
    let mut out = HashMap::new();
    if let Some(params) = project
        .get("families")
        .and_then(|f| f.get(fam_name))
        .and_then(|fv| fv.get("parameters"))
        .and_then(Value::as_array)
    {
        for p in params {
            if let Some(n) = p.get("name").and_then(Value::as_str) {
                let kind = p
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("text")
                    .to_string();
                let is_instance = p.get("instance").and_then(Value::as_bool).unwrap_or(false);
                out.insert(n.to_string(), (kind, is_instance));
            }
        }
    }
    out
}

fn infer_project_param_kind(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "yesno",
        Value::Number(_) => "number",
        _ => "text",
    }
}

fn value_matches_project_param_kind(kind: &str, v: &Value) -> bool {
    match kind {
        "text" => v.is_string(),
        "yesno" => v.is_boolean(),
        "integer" => v.as_i64().is_some() || v.as_u64().is_some(),
        "number" | "length" | "area" | "volume" | "angle" => {
            v.as_f64().is_some_and(f64::is_finite)
        }
        _ => false,
    }
}

/// Ensure a project parameter exists for `"sheet"` instances in `project.parameters` and `library`,
/// returning `Some(param_guid)` if compatible with `value`.
fn ensure_sheet_project_parameter(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    param_name: &str,
    value: &Value,
    diagnostics: &mut Vec<Value>,
) -> Option<String> {
    let trimmed = param_name.trim();
    if trimmed.is_empty() || is_internal_param_key(trimmed) {
        return None;
    }

    let existing_meta = project
        .get("parameters")
        .and_then(|p| p.get(trimmed))
        .and_then(Value::as_object)
        .map(|o| {
            let scope = o
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("instance")
                .to_string();
            let kind = o
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("text")
                .to_string();
            (scope, kind)
        });

    if let Some((scope, kind)) = existing_meta {
        if scope != "instance" {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped sheet parameter '{trimmed}': existing BIMCraft parameter has scope '{scope}' (expected 'instance')."),
                "metrics": { "parameter": trimmed }
            }));
            return None;
        }
        if !value_matches_project_param_kind(&kind, value) {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped sheet parameter '{trimmed}': value does not match existing BIMCraft parameter kind '{kind}'."),
                "metrics": { "parameter": trimmed, "kind": kind }
            }));
            return None;
        }
        // Ensure "sheet" is in categories
        if let Some(pobj) = project
            .get_mut("parameters")
            .and_then(Value::as_object_mut)
            .and_then(|m| m.get_mut(trimmed))
            .and_then(Value::as_object_mut)
        {
            let mut cats: Vec<String> = pobj
                .get("categories")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if !cats.iter().any(|c| c == "sheet") {
                cats.push("sheet".to_string());
                pobj.insert("categories".to_string(), json!(cats));
            }
        }
    } else {
        let kind = infer_project_param_kind(value);
        object_mut(project, "parameters").insert(
            trimmed.to_string(),
            json!({
                "kind": kind,
                "scope": "instance",
                "categories": ["sheet"]
            }),
        );
    }

    let param_guid = ensure_drawing_library_entry(project, next_id, "parameter", trimmed);
    Some(param_guid)
}

/// Apply a single IR v0.4 `DrawingView::Sheet` to `project` (surgical `--base` patching + title block).
/// Returns `Ok(Some((target, is_updated)))` or `Ok(None)` if skipped.
#[allow(clippy::too_many_arguments)]
pub fn apply_sheet(
    view: &Map<String, Value>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
    base_sidecar: Option<&DrawingSidecar>,
    out_sidecar: &mut DrawingSidecar,
    base_guid_to_name: &HashMap<String, String>,
    used_sheet_numbers: &mut HashMap<String, String>,
    guid_index: &GuidIndex,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<(WrittenViewTarget, bool)>, CliError> {
    let sync_key = view.get("sync_key").and_then(Value::as_str).unwrap_or("");
    let revit_uid = view
        .get("revit")
        .and_then(|r| r.get("unique_id"))
        .and_then(Value::as_str);

    let (existing_id, guid) = resolve_drawing_slot(
        project,
        sync_key,
        revit_uid,
        source_id,
        base_sidecar,
        guid_index,
    );
    let existing_rec = existing_id
        .as_deref()
        .and_then(|id| project.get("elements").and_then(|e| e.get(id)))
        .and_then(Value::as_object)
        .cloned();

    if let Some(ref base) = existing_rec {
        let base_cat = base.get("category").and_then(Value::as_str).unwrap_or("");
        if base_cat != "sheet" {
            return Err(CliError::validation(
                "DRAWING_KIND_CONFLICT",
                format!(
                    "View '{sync_key}' is 'sheet' in IR, but matched base BIMCraft record is '{base_cat}'."
                ),
                "Use a distinct sync_key instead of reusing a record of a different category.",
                Some(json!({ "sync_key": sync_key, "incoming_kind": "sheet", "base_kind": base_cat })),
            ));
        }
    }

    let raw_number = view
        .get("number")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("S-01");
    let raw_name = view
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_number);
    let (Some(width_mm), Some(height_mm)) = (
        view.get("width_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0),
        view.get("height_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0),
    ) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped sheet '{sync_key}': missing positive width_mm/height_mm."),
            "metrics": { "sync_key": sync_key, "kind": "sheet" }
        }));
        return Ok(None);
    };

    let (resolved_number, was_renumbered) =
        resolve_unique_sheet_number(raw_number, existing_id.as_deref(), used_sheet_numbers);
    if was_renumbered {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_VIEW_RENAMED",
            "message": format!(
                "Renumbered sheet '{sync_key}' from '{raw_number}' to '{resolved_number}' to satisfy BIMCraft unique sheet numbers."
            ),
            "metrics": {
                "sync_key": sync_key,
                "kind": "sheet",
                "original_number": raw_number,
                "resolved_number": resolved_number
            }
        }));
    }

    let (bimc_size, bimc_orient, paper_mm, clamped) = resolve_bimc_sheet_paper(
        view.get("size").and_then(Value::as_str),
        view.get("orientation").and_then(Value::as_str),
        width_mm,
        height_mm,
    );
    if clamped {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_VIEW_ADJUSTED",
            "message": format!(
                "Clamped sheet '{sync_key}' paper dimensions from {width_mm}x{height_mm} mm to {}x{} mm (BIMCraft limits: {MIN_PAPER_MM}..={MAX_PAPER_MM} mm).",
                paper_mm[0], paper_mm[1]
            ),
            "metrics": { "sync_key": sync_key, "kind": "sheet" }
        }));
    }

    let old_number = existing_rec
        .as_ref()
        .and_then(|b| b.get("number"))
        .and_then(Value::as_str)
        .map(str::to_string);

    // Build / patch Sheet record
    let (id_str, mut rec, is_upd) = if let Some(base) = existing_rec {
        let mut rec = base.clone();
        if base.get("number").and_then(Value::as_str) != Some(resolved_number.as_str()) {
            rec.insert("number".to_string(), json!(resolved_number));
        }
        if base.get("name").and_then(Value::as_str) != Some(raw_name) {
            rec.insert("name".to_string(), json!(raw_name));
        }
        let cur_size = base.get("size").and_then(Value::as_str).unwrap_or("");
        let cur_orient = base
            .get("orientation")
            .and_then(Value::as_str)
            .unwrap_or("landscape");
        let cur_paper = parse_bimc_paper_mm(cur_size, cur_orient);
        let paper_matches = cur_paper.is_some_and(|cp| {
            (cp[0] - paper_mm[0]).abs() <= 0.5 && (cp[1] - paper_mm[1]).abs() <= 0.5
        }) && cur_orient.eq_ignore_ascii_case(bimc_orient);
        if !paper_matches {
            rec.insert("size".to_string(), json!(bimc_size));
            if bimc_orient == "portrait" {
                rec.insert("orientation".to_string(), json!("portrait"));
            } else {
                rec.remove("orientation");
            }
        }
        let id = existing_id.unwrap_or_else(|| alloc_fresh_element_id(project, next_id));
        (id, rec, true)
    } else {
        let id = alloc_fresh_element_id(project, next_id);
        let mut rec = Map::new();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!("sheet"));
        rec.insert("number".to_string(), json!(resolved_number));
        rec.insert("name".to_string(), json!(raw_name));
        rec.insert("size".to_string(), json!(bimc_size));
        if bimc_orient == "portrait" {
            rec.insert("orientation".to_string(), json!("portrait"));
        }
        (id, rec, false)
    };

    // Build combined lookup map (base + current library) for resolving titleblock/param GUIDs
    let mut cur_guid_to_name = base_guid_to_name.clone();
    if let Some(lib) = project.get("library").and_then(Value::as_object) {
        for entry in lib.values() {
            if let (Some(g), Some(n)) = (
                entry.get("guid").and_then(Value::as_str),
                entry.get("name").and_then(Value::as_str),
            ) {
                cur_guid_to_name.insert(g.to_string(), n.to_string());
            }
        }
    }

    // Handle `titleblock` on this sheet (FORMAT 22 title-block family annotation)
    let existing_tb = find_title_block_annotation_on_sheet(project, &guid, &cur_guid_to_name);
    let mut active_tb_fam_params: HashMap<String, (String, bool)> = HashMap::new();
    let mut active_tb_info: Option<(String, String)> = None;

    match view.get("titleblock") {
        None => {
            if let Some((ref tb_id, ref tb_obj)) = existing_tb {
                let raw_fam = tb_obj.get("family").and_then(Value::as_str).unwrap_or("");
                let fam_name = resolve_lib_name(raw_fam, &cur_guid_to_name).to_string();
                active_tb_info = Some((tb_id.clone(), fam_name.clone()));
                active_tb_fam_params = collect_tb_family_params(project, &fam_name);
            }
        }
        Some(Value::Null) => {
            if let Some((tb_id, _)) = existing_tb {
                if let Some(elems) = project.get_mut("elements").and_then(Value::as_object_mut) {
                    elems.remove(&tb_id);
                }
            }
        }
        Some(Value::Object(tb_ref)) => {
            let want_fam = tb_ref
                .get("family_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let want_type = tb_ref
                .get("type_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !want_fam.is_empty() && !want_type.is_empty() {
                if let Some((tb_id, mut tb_rec)) = existing_tb {
                    let cur_fam_raw = tb_rec.get("family").and_then(Value::as_str).unwrap_or("");
                    let cur_fam_name = resolve_lib_name(cur_fam_raw, &cur_guid_to_name).to_string();
                    let cur_type_raw = tb_rec.get("type").and_then(Value::as_str).unwrap_or("");
                    let cur_type_resolved = resolve_lib_name(cur_type_raw, &cur_guid_to_name);
                    let cur_type_name =
                        strip_family_prefix(&cur_fam_name, cur_type_resolved).to_string();
                    let final_fam = if cur_fam_name != want_fam || cur_type_name != want_type {
                        let (rf, fg, tg) = ensure_title_block_family_and_type(
                            project,
                            next_id,
                            want_fam,
                            want_type,
                            paper_mm,
                            diagnostics,
                        );
                        if cur_fam_name != rf {
                            // Clear stale family-parameter GUIDs belonging to the old title block family
                            tb_rec.remove("params");
                        }
                        tb_rec.insert("family".to_string(), json!(fg));
                        tb_rec.insert("type".to_string(), json!(tg));
                        object_mut(project, "elements").insert(tb_id.clone(), Value::Object(tb_rec));
                        rf
                    } else {
                        cur_fam_name
                    };
                    active_tb_info = Some((tb_id, final_fam.clone()));
                    active_tb_fam_params = collect_tb_family_params(project, &final_fam);
                } else {
                    let (rf, fg, tg) = ensure_title_block_family_and_type(
                        project,
                        next_id,
                        want_fam,
                        want_type,
                        paper_mm,
                        diagnostics,
                    );
                    let tb_guid = guid_index.claim_generated(
                        "titleblock",
                        &format!("{source_id}:{sync_key}:titleblock"),
                    );
                    let tb_id = alloc_fresh_element_id(project, next_id);
                    let mut tb_rec = Map::new();
                    tb_rec.insert("guid".to_string(), json!(tb_guid));
                    tb_rec.insert("category".to_string(), json!("annotation"));
                    tb_rec.insert("view".to_string(), json!(guid));
                    tb_rec.insert("family".to_string(), json!(fg));
                    tb_rec.insert("type".to_string(), json!(tg));
                    tb_rec.insert("at".to_string(), json!([0.0, 0.0]));
                    object_mut(project, "elements").insert(tb_id.clone(), Value::Object(tb_rec));
                    active_tb_info = Some((tb_id, rf.clone()));
                    active_tb_fam_params = collect_tb_family_params(project, &rf);
                }
            }
        }
        _ => {}
    }

    // Collect effective sheet parameters from `view.parameters` plus optional top-level
    // `drawn_by` / `checked_by` / `issue_date` fields, mirroring true same-role localized/alias keys
    // (e.g. Russian "Чертил" -> "Drawn By", "Проверил" -> "Checked By", "Дата утверждения листа" ->
    // "Sheet Issue Date") onto canonical title block label names using explicit priority rather than
    // map iteration order. Blank/omitted roles remain blank without cross-role fallback (#57).
    let mut effective_params: Vec<(String, Value)> = Vec::new();
    let mut seen_param_keys: HashSet<String> = HashSet::new();
    let mut best_canonical_aliases: HashMap<&'static str, (u8, Value)> = HashMap::new();

    let mut consider_alias = |canon: &'static str, prio: u8, val: Value| {
        let is_blank = val.as_str().is_some_and(|s| s.trim().is_empty());
        let normalized_val = if is_blank { json!("") } else { val };
        let effective_prio = prio.saturating_add(if is_blank { 10 } else { 0 });
        match best_canonical_aliases.get_mut(canon) {
            Some((cur_prio, cur_val)) => {
                if effective_prio < *cur_prio {
                    *cur_prio = effective_prio;
                    *cur_val = normalized_val;
                }
            }
            None => {
                best_canonical_aliases.insert(canon, (effective_prio, normalized_val));
            }
        }
    };

    if let Some(ir_params) = view.get("parameters").and_then(Value::as_object) {
        for (k, v) in ir_params {
            if v.is_null() || is_internal_param_key(k) {
                continue;
            }
            let scalar = if let Some(obj) = v.as_object() {
                if let Some(inner) = obj.get("value") {
                    inner
                } else {
                    continue;
                }
            } else {
                v
            };
            if !(scalar.is_string() || scalar.is_number() || scalar.is_boolean()) {
                continue;
            }
            seen_param_keys.insert(k.clone());
            effective_params.push((k.clone(), scalar.clone()));
            if let Some((canon, prio)) = canonical_sheet_tb_param(k) {
                if canon != k.as_str() {
                    consider_alias(canon, prio, scalar.clone());
                }
            }
        }
    }
    for (top_key, canon, prio) in [
        ("drawn_by", "Drawn By", 0u8),
        ("checked_by", "Checked By", 0u8),
        ("issue_date", "Sheet Issue Date", 1u8),
    ] {
        if let Some(v) = view.get(top_key).filter(|v| v.is_string()) {
            consider_alias(canon, prio, v.clone());
        }
    }
    for canon in ["Drawn By", "Checked By", "Sheet Issue Date"] {
        if !seen_param_keys.contains(canon) {
            if let Some((_, val)) = best_canonical_aliases.remove(canon) {
                seen_param_keys.insert(canon.to_string());
                effective_params.push((canon.to_string(), val));
            }
        }
    }

    // Apply `parameters` onto `sheet.params` (and title block annotation `params` when a `--base`
    // project parameter targets `titleblock`, plus `sheet.fields["DATE"]` for `Sheet Issue Date`).
    if !effective_params.is_empty() {
        // Index existing sheet params by resolved parameter name
        let mut existing_key_by_name: HashMap<String, String> = HashMap::new();
        if let Some(cur_params) = rec.get("params").and_then(Value::as_object) {
            for pk in cur_params.keys() {
                let pname = resolve_lib_name(pk, &cur_guid_to_name).to_string();
                existing_key_by_name.insert(pname, pk.clone());
            }
        }

        let mut params_map = rec
            .get("params")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut params_changed = false;

        // Check if a parameter came from the title block annotation itself (and is already equal there)
        let tb_param_values: HashMap<String, Value> = {
            let mut m = HashMap::new();
            if let Some((_, tb_obj)) =
                find_title_block_annotation_on_sheet(project, &guid, &cur_guid_to_name)
            {
                let raw_fam = tb_obj.get("family").and_then(Value::as_str).unwrap_or("");
                let fam_name = resolve_lib_name(raw_fam, &cur_guid_to_name);
                if let Some(tbp) = tb_obj.get("params").and_then(Value::as_object) {
                    for (pk, pv) in tbp {
                        let resolved = resolve_lib_name(pk, &cur_guid_to_name);
                        let pname = strip_family_prefix(fam_name, resolved).trim();
                        if !pname.is_empty() {
                            m.insert(pname.to_string(), pv.clone());
                        }
                    }
                }
            }
            m
        };

        for (k, scalar) in &effective_params {
            // Mirror non-empty `Sheet Issue Date` onto both native `sheet.date` (FORMAT 23+ built-in
            // `Date` label) and FORMAT 22 `sheet.fields["DATE"]` while keeping the `Sheet Issue Date`
            // sheet parameter for the synthesized starter title block label.
            if k == "Sheet Issue Date" {
                if let Some(date_str) = scalar.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    rec.insert("date".to_string(), json!(date_str));
                    let fields_map = rec
                        .entry("fields".to_string())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Some(fm) = fields_map.as_object_mut() {
                        fm.insert("DATE".to_string(), json!(date_str));
                    }
                }
            }

            // When an existing `--base` project parameter targets `titleblock`, BIMCraft's
            // `title_block::values_on` reads the value from the placed title block annotation's
            // `params` (keyed by `family-parameter` GUID), not from `sheet.params`. Validate both
            // project and family parameter scope/kind before writing, and keep `sheet.params` in
            // sync (or clear a stale titleblock-only sheet entry) so round-trip read sees the update.
            if let Some((fam_kind, fam_is_instance)) = active_tb_fam_params.get(k) {
                if let Some(pm) = get_project_param_meta(project, k) {
                    if pm.targets_titleblock {
                        if let Some((ref tb_id, ref tb_fam_name)) = active_tb_info {
                            if pm.scope != "instance" {
                                diagnostics.push(json!({
                                    "filter": "bimmux-bimcraft",
                                    "level": "warn",
                                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                                    "message": format!("Skipped title block parameter '{k}': existing BIMCraft parameter has scope '{}' (expected 'instance').", pm.scope),
                                    "metrics": { "family": tb_fam_name, "parameter": k }
                                }));
                                continue;
                            }
                            if !*fam_is_instance {
                                diagnostics.push(json!({
                                    "filter": "bimmux-bimcraft",
                                    "level": "warn",
                                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                                    "message": format!("Skipped title block parameter '{k}' on family '{tb_fam_name}': existing family parameter is type-scoped, not an instance parameter."),
                                    "metrics": { "family": tb_fam_name, "parameter": k, "kind": fam_kind }
                                }));
                                continue;
                            }
                            if !value_matches_project_param_kind(&pm.kind, scalar)
                                || !value_matches_project_param_kind(fam_kind, scalar)
                            {
                                diagnostics.push(json!({
                                    "filter": "bimmux-bimcraft",
                                    "level": "warn",
                                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                                    "message": format!("Skipped title block parameter '{k}' on family '{tb_fam_name}': value does not match existing BIMCraft parameter kind '{fam_kind}'."),
                                    "metrics": { "family": tb_fam_name, "parameter": k, "kind": fam_kind }
                                }));
                                continue;
                            }
                            let fp_guid = ensure_drawing_library_entry(
                                project,
                                next_id,
                                "family-parameter",
                                &format!("{tb_fam_name}: {k}"),
                            );
                            if let Some(tb_el) = project
                                .get_mut("elements")
                                .and_then(Value::as_object_mut)
                                .and_then(|elems| elems.get_mut(tb_id))
                                .and_then(Value::as_object_mut)
                            {
                                let tbp = tb_el
                                    .entry("params".to_string())
                                    .or_insert_with(|| Value::Object(Map::new()));
                                if let Some(m) = tbp.as_object_mut() {
                                    m.insert(fp_guid, scalar.clone());
                                }
                            }
                            if let Some(existing_key) = existing_key_by_name.get(k) {
                                if pm.targets_sheet {
                                    if params_map.get(existing_key) != Some(scalar) {
                                        params_map.insert(existing_key.clone(), scalar.clone());
                                        params_changed = true;
                                    }
                                } else if params_map.remove(existing_key).is_some() {
                                    params_changed = true;
                                }
                            }
                            continue;
                        }
                    }
                }
            }

            // If this parameter is already stored with the exact same value on the sheet's title block
            // annotation (and not on the sheet itself), don't duplicate it onto `sheet.params`.
            if !existing_key_by_name.contains_key(k)
                && tb_param_values.get(k) == Some(scalar)
                && active_tb_fam_params
                    .get(k)
                    .is_some_and(|(_, is_inst)| *is_inst)
            {
                continue;
            }
            if let Some(existing_key) = existing_key_by_name.get(k) {
                if params_map.get(existing_key) != Some(scalar)
                    && ensure_sheet_project_parameter(
                        project,
                        next_id,
                        k,
                        scalar,
                        diagnostics,
                    )
                    .is_some()
                {
                    params_map.insert(existing_key.clone(), scalar.clone());
                    params_changed = true;
                }
            } else if let Some(p_guid) =
                ensure_sheet_project_parameter(project, next_id, k, scalar, diagnostics)
            {
                params_map.insert(p_guid, scalar.clone());
                params_changed = true;
            }
        }

        if params_changed {
            if params_map.is_empty() {
                rec.remove("params");
            } else {
                rec.insert("params".to_string(), Value::Object(params_map));
            }
        }
    }

    if let Some(old) = old_number.as_deref() {
        if old != resolved_number
            && used_sheet_numbers
                .get(old)
                .is_some_and(|owner| owner == &id_str)
        {
            used_sheet_numbers.remove(old);
        }
    }
    used_sheet_numbers.insert(resolved_number, id_str.clone());

    object_mut(project, "elements").insert(id_str, Value::Object(rec));

    if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
        out_sidecar.upsert(
            sync_key.to_string(),
            "sheet".to_string(),
            guid.clone(),
            revit_uid,
            None,
        );
    }

    let target = WrittenViewTarget {
        bimc_view_guid: guid,
        alt_bimc_view_guid: None,
        level_guid: None,
        is_explicit_planview: false,
        is_detail: false,
        ceiling: false,
        frame: ViewFrameKind::Sheet,
    };
    Ok(Some((target, is_upd)))
}

// ---------------------------------------------------------------------------
// Viewports (`Element::Viewport` <-> IR v0.4 `DrawingItem::Viewport`)
// ---------------------------------------------------------------------------

/// Export a BIMCraft `Viewport` (`category: "viewport"`) to IR v0.4 `DrawingItem::Viewport`.
/// Paper-mm `center_mm` is never shifted by `origin_shift`.
#[allow(clippy::too_many_arguments)]
pub fn extract_viewport(
    id_str: &str,
    el: &Value,
    view_export: &ViewExportOutput,
    sidecar: Option<&DrawingSidecar>,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Value>, CliError> {
    let raw_guid = el.get("guid").and_then(Value::as_str);
    let label = format!("viewport id={id_str}");
    let (sync_key, revit_uid) = resolve_export_identity("viewport", raw_guid, &label, sidecar)?;

    let sheet_guid = el.get("sheet").and_then(Value::as_str).unwrap_or("");
    let Some(sheet_target) = view_export
        .resolve_item_view(sheet_guid, false)
        .filter(|t| t.frame == ViewFrameKind::Sheet)
    else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft viewport (id={id_str}): sheet '{sheet_guid}' is not an exported sheet."),
            "metrics": { "bimcraft_id": id_str, "category": "viewport", "sheet": sheet_guid }
        }));
        return Ok(None);
    };

    let view_guid = el.get("view").and_then(Value::as_str).unwrap_or("");
    let Some(view_target) = view_export
        .resolve_item_view(view_guid, false)
        .filter(|t| t.frame != ViewFrameKind::Sheet)
    else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped BIMCraft viewport (id={id_str}): target view '{view_guid}' is not an exported drawing view."),
            "metrics": { "bimcraft_id": id_str, "category": "viewport", "view": view_guid }
        }));
        return Ok(None);
    };

    let Some(center_mm) = read_p2(el.get("at")) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft viewport (id={id_str}) with missing or non-finite 'at'."),
            "metrics": { "bimcraft_id": id_str, "category": "viewport" }
        }));
        return Ok(None);
    };

    let rotation_deg = el
        .get("angle")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let scale = el
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0);
    let detail_number = el.get("detail_number").and_then(Value::as_u64);

    let title_visible = el
        .get("title_visible")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let title_offset = read_p2(el.get("title_offset")).unwrap_or([0.0, 0.0]);
    let title_text = el
        .get("title_text")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_TITLE_TEXT);
    let has_custom_title = !title_visible
        || title_offset[0].abs() > 1e-6
        || title_offset[1].abs() > 1e-6
        || title_text != DEFAULT_TITLE_TEXT;

    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sync_key));
    obj.insert("kind".to_string(), json!("viewport"));
    if let Some(uid) = revit_uid {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert("sheet_key".to_string(), json!(sheet_target.sync_key));
    obj.insert("view_key".to_string(), json!(view_target.sync_key));
    obj.insert("center_mm".to_string(), json!(center_mm));
    obj.insert("rotation_deg".to_string(), json!(rotation_deg));
    match scale {
        Some(s) => {
            obj.insert("scale".to_string(), json!(s));
        }
        None => {
            obj.insert("scale".to_string(), Value::Null);
        }
    }
    match detail_number {
        Some(n) => {
            obj.insert("detail_number".to_string(), json!(n));
        }
        None => {
            obj.insert("detail_number".to_string(), Value::Null);
        }
    }
    if has_custom_title {
        let mut to = Map::new();
        to.insert("visible".to_string(), json!(title_visible));
        to.insert("offset_mm".to_string(), json!(title_offset));
        to.insert("text".to_string(), json!(title_text));
        obj.insert("title".to_string(), Value::Object(to));
    } else {
        obj.insert("title".to_string(), Value::Null);
    }

    Ok(Some(Value::Object(obj)))
}

/// Tracking state for BIMCraft viewport invariants across a project write.
pub struct ViewportPlacementTracker {
    /// Normalized placed view GUID -> owning viewport element ID.
    pub placed_views: HashMap<String, String>,
    /// `(normalized_sheet_guid, detail_number)` -> owning viewport element ID.
    pub used_detail_numbers: HashMap<(String, u64), String>,
}

impl ViewportPlacementTracker {
    pub fn from_project(project: &Map<String, Value>) -> Self {
        let mut placed_views = HashMap::new();
        let mut used_detail_numbers = HashMap::new();
        if let Some(elems) = project.get("elements").and_then(Value::as_object) {
            for (id_s, el) in elems {
                if el.get("category").and_then(Value::as_str) != Some("viewport") {
                    continue;
                }
                if let Some(vg) = el
                    .get("view")
                    .and_then(Value::as_str)
                    .and_then(normalize_guid_hex)
                {
                    placed_views.entry(vg).or_insert_with(|| id_s.clone());
                }
                if let (Some(sg), Some(dn)) = (
                    el.get("sheet")
                        .and_then(Value::as_str)
                        .and_then(normalize_guid_hex),
                    el.get("detail_number").and_then(Value::as_u64),
                ) {
                    used_detail_numbers
                        .entry((sg, dn))
                        .or_insert_with(|| id_s.clone());
                }
            }
        }
        Self {
            placed_views,
            used_detail_numbers,
        }
    }
}

fn default_scale_for_bimc_view(project: &Map<String, Value>, view_guid: &str) -> f64 {
    let Some(id) = find_element_id_by_guid(project, view_guid) else {
        return 100.0;
    };
    let Some(el) = project.get("elements").and_then(|e| e.get(&id)) else {
        return 100.0;
    };
    if let Some(s) = el
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && (1.0..=100_000.0).contains(v))
    {
        return s;
    }
    if let Some(s) = el
        .get("graphics")
        .and_then(|g| g.get("scale"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && (1.0..=100_000.0).contains(v))
    {
        return s;
    }
    100.0
}

fn bimc_element_category_by_guid<'a>(
    project: &'a Map<String, Value>,
    guid: &str,
) -> Option<&'a str> {
    let id = find_element_id_by_guid(project, guid)?;
    project
        .get("elements")
        .and_then(|e| e.get(&id))
        .and_then(|el| el.get("category"))
        .and_then(Value::as_str)
}

/// Approximate character advance in units of cap height for proportional sans-serif fonts
/// (Arial / IBM Plex Sans) as laid out by BIMCraft `text::layout`.
fn approx_char_advance_cap(ch: char) -> f64 {
    match ch {
        '\t' => 4.0 * 0.38,
        ' ' => 0.38,
        'i' | 'l' | 'I' | 'j' | 'f' | 't' | 'r' | '1' | '.' | ',' | ':' | ';' | '!' | '|'
        | '\'' | '"' | '(' | ')' | '[' | ']' | '-' | '/' => 0.42,
        'm' | 'w' | 'M' | 'W' | 'ж' | 'м' | 'ф' | 'ш' | 'щ' | 'ю' | 'Ж' | 'М' | 'Ф' | 'Ш'
        | 'Щ' | 'Ю' | '@' | '%' => 1.10,
        '0'..='9' => 0.78,
        c if ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{3040}'..='\u{30FF}').contains(&c)
            || ('\u{AC00}'..='\u{D7AF}').contains(&c) =>
        {
            1.30
        }
        c if c.is_uppercase() => 0.90,
        _ => 0.70,
    }
}

/// Sample interior points of a BIMCraft circular arc from `a` to `b` sweeping `sweep_deg` CCW.
fn extend_bbox_with_arc(
    a: [f64; 2],
    b: [f64; 2],
    sweep_deg: f64,
    add: &mut impl FnMut([f64; 2]),
) {
    if !sweep_deg.is_finite() || sweep_deg.abs() <= 1e-6 || sweep_deg.abs() >= 359.999 {
        return;
    }
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let chord = dx.hypot(dy);
    if chord <= 1e-9 {
        return;
    }
    let sweep_rad = sweep_deg.to_radians();
    let half_rad = sweep_rad * 0.5;
    let tan_half = half_rad.tan();
    let h = if tan_half.abs() < 1e-9 {
        0.0
    } else {
        (chord * 0.5) / tan_half
    };
    let ux = dx / chord;
    let uy = dy / chord;
    let cx = (a[0] + b[0]) * 0.5 - h * uy;
    let cy = (a[1] + b[1]) * 0.5 + h * ux;
    let r = (a[0] - cx).hypot(a[1] - cy);
    if !r.is_finite() || r <= 1e-9 {
        return;
    }
    let a0 = (a[1] - cy).atan2(a[0] - cx);
    const SAMPLES: usize = 16;
    for k in 1..SAMPLES {
        let ang = a0 + sweep_rad * (k as f64 / SAMPLES as f64);
        add([cx + r * ang.cos(), cy + r * ang.sin()]);
    }
}

/// Compute a tight 2D content bounding box (`[[x0, y0], [x1, y1]]` in 1:1 drafting-view mm)
/// for a BIMCraft `DraftingView`, accounting for all hosted lines, arcs, filled regions,
/// annotation symbols, dimensions, and the full rendered width/height of `text` notes (#59).
///
/// BIMCraft's uncropped `render::drafting_extent` only reads `Note.at` + `Note.leader` (ignoring
/// text glyph extent) and adds ±1000 mm padding, which shifts right-extending text drafting
/// viewports relative to Revit's `Viewport.GetBoxCenter()`. Writing an explicit `crop` computed
/// from the full content bounds aligns BIMCraft's viewport center with Revit.
pub(crate) fn compute_drafting_content_crop(
    project: &Map<String, Value>,
    draft_guid: &str,
    eff_scale: f64,
    base_guid_to_name: &HashMap<String, String>,
) -> Option<[[f64; 2]; 2]> {
    let elems = project.get("elements").and_then(Value::as_object)?;
    let scale = if eff_scale.is_finite() && eff_scale > 0.0 {
        eff_scale
    } else {
        1.0
    };

    // Build combined GUID -> name lookup (base + current project.library)
    let mut guid_to_name = base_guid_to_name.clone();
    if let Some(lib) = project.get("library").and_then(Value::as_object) {
        for entry in lib.values() {
            if let (Some(g), Some(n)) = (
                entry.get("guid").and_then(Value::as_str),
                entry.get("name").and_then(Value::as_str),
            ) {
                guid_to_name.insert(g.to_string(), n.to_string());
            }
        }
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut any = false;

    let mut add = |p: [f64; 2]| {
        if p[0].is_finite() && p[1].is_finite() {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
            any = true;
        }
    };

    let add_curve_obj = |obj: &Map<String, Value>, add: &mut dyn FnMut([f64; 2])| {
        if let (Some(a), Some(b)) = (read_p2(obj.get("start")), read_p2(obj.get("end"))) {
            add(a);
            add(b);
            if let Some(t) = read_p2(obj.get("through")) {
                add(t);
            }
            if let Some(sw) = obj.get("arc").and_then(Value::as_f64) {
                extend_bbox_with_arc(a, b, sw, &mut |p| add(p));
            }
        }
        if let Some(pts_arr) = obj.get("points").and_then(Value::as_array) {
            let pts: Vec<[f64; 2]> = pts_arr.iter().filter_map(|v| read_p2(Some(v))).collect();
            for &p in &pts {
                add(p);
            }
            if let Some(arcs_arr) = obj.get("arcs").and_then(Value::as_array) {
                let closed = obj.get("closed").and_then(Value::as_bool).unwrap_or(false);
                for (i, arc_val) in arcs_arr.iter().enumerate() {
                    if let Some(sw) = arc_val.as_f64() {
                        if let Some(&a) = pts.get(i) {
                            let b_opt = pts.get(i + 1).copied().or_else(|| {
                                if closed && i + 1 == pts.len() {
                                    pts.first().copied()
                                } else {
                                    None
                                }
                            });
                            if let Some(b) = b_opt {
                                extend_bbox_with_arc(a, b, sw, &mut |p| add(p));
                            }
                        }
                    }
                }
            }
        }
        for arr_key in ["fit", "control"] {
            if let Some(arr) = obj.get(arr_key).and_then(Value::as_array) {
                for v in arr {
                    if let Some(p) = read_p2(Some(v)) {
                        add(p);
                    }
                }
            }
        }
        if let Some(c) = read_p2(obj.get("centre")) {
            if let Some(r) = obj
                .get("radius")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
            {
                add([c[0] - r, c[1] - r]);
                add([c[0] + r, c[1] + r]);
            } else if let Some(radii) = read_p2(obj.get("radii")) {
                let rmax = radii[0].abs().max(radii[1].abs());
                if rmax > 0.0 {
                    add([c[0] - rmax, c[1] - rmax]);
                    add([c[0] + rmax, c[1] + rmax]);
                }
            }
        }
    };

    for el in elems.values() {
        let Some(obj) = el.as_object() else {
            continue;
        };
        let cat = obj.get("category").and_then(Value::as_str).unwrap_or("");
        let belongs = obj
            .get("view")
            .and_then(Value::as_str)
            .is_some_and(|v| same_guid(v, draft_guid));
        if !belongs {
            continue;
        }
        match cat {
            "line" => {
                add_curve_obj(obj, &mut add);
            }
            "region" => {
                if let Some(sketch) = obj.get("sketch").and_then(Value::as_array) {
                    for seg in sketch {
                        if let Some(seg_obj) = seg.as_object() {
                            add_curve_obj(seg_obj, &mut add);
                        }
                    }
                }
            }
            "text" => {
                if let Some(leader) = read_p2(obj.get("leader")) {
                    add(leader);
                }
                let Some(at) = read_p2(obj.get("at")) else {
                    continue;
                };
                add(at);

                let raw_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
                let type_name = resolve_lib_name(raw_type, &guid_to_name);
                let tt = project
                    .get("text_types")
                    .and_then(|m| m.get(type_name))
                    .and_then(Value::as_object);

                let size_mm = obj
                    .get("size")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| {
                        tt.and_then(|t| t.get("size"))
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    })
                    .unwrap_or(2.5);
                let width_factor = tt
                    .and_then(|t| t.get("width_factor"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(1.0);
                let letter_spacing = tt
                    .and_then(|t| t.get("letter_spacing"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                let border_pad = if tt
                    .and_then(|t| t.get("border"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    tt.and_then(|t| t.get("border_offset"))
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .unwrap_or(1.0)
                } else {
                    0.0
                };

                let raw_text = obj.get("text").and_then(Value::as_str).unwrap_or("");
                let norm = raw_text.replace("\r\n", "\n").replace('\r', "\n");
                let mut max_w_paper = 0.0_f64;
                let mut line_count = 0usize;
                for line in norm.split('\n') {
                    line_count += 1;
                    let mut adv_sum = 0.0_f64;
                    let mut char_count = 0usize;
                    for ch in line.chars() {
                        adv_sum += approx_char_advance_cap(ch);
                        char_count += 1;
                    }
                    let line_w = (adv_sum * size_mm * width_factor
                        + (char_count.saturating_sub(1) as f64) * letter_spacing)
                        .max(0.0);
                    max_w_paper = max_w_paper.max(line_w);
                }
                let line_count = line_count.max(1);
                // Matches BIMCraft `text::layout` (`LINE_PITCH = 1.6`, descender = `0.3 * size`).
                let text_h_paper = ((line_count - 1) as f64 * 1.6 + 1.3) * size_mm;

                // In BIMCraft `NoteFrame`, `at` is top-left; text extends +X right and -Y down.
                let lx0 = -border_pad * scale;
                let lx1 = (max_w_paper + border_pad) * scale;
                let ly1 = (0.2 * size_mm + border_pad) * scale;
                let ly0 = -(text_h_paper + border_pad) * scale;

                let angle_rad = obj
                    .get("angle")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0)
                    .to_radians();
                let (sin_a, cos_a) = angle_rad.sin_cos();
                for (dx, dy) in [(lx0, ly0), (lx1, ly0), (lx1, ly1), (lx0, ly1)] {
                    add([
                        at[0] + dx * cos_a - dy * sin_a,
                        at[1] + dx * sin_a + dy * cos_a,
                    ]);
                }
            }
            "annotation" => {
                if let Some(at) = read_p2(obj.get("at")) {
                    add(at);
                    let angle_rad = obj
                        .get("angle")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0)
                        .to_radians();
                    let mirrored = obj.get("mirrored").and_then(Value::as_bool).unwrap_or(false);
                    let (sin_a, cos_a) = angle_rad.sin_cos();
                    let raw_fam = obj.get("family").and_then(Value::as_str).unwrap_or("");
                    let fam_name = resolve_lib_name(raw_fam, &guid_to_name);
                    if let Some(fam) = project
                        .get("families")
                        .and_then(|f| f.get(fam_name))
                        .and_then(Value::as_object)
                    {
                        let k = if fam
                            .get("scale_with_view")
                            .and_then(Value::as_bool)
                            .unwrap_or(true)
                        {
                            scale
                        } else {
                            1.0
                        };
                        if let Some(syms) = fam.get("symbols").and_then(Value::as_array) {
                            for sym in syms {
                                if let Some(line_pts) = sym.get("line").and_then(Value::as_array) {
                                    for pt_v in line_pts {
                                        if let Some(q) = read_p2(Some(pt_v)) {
                                            let qy = if mirrored { -q[1] } else { q[1] };
                                            add([
                                                at[0] + (q[0] * cos_a - qy * sin_a) * k,
                                                at[1] + (q[0] * sin_a + qy * cos_a) * k,
                                            ]);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(end_p) = read_p2(obj.get("end")) {
                    add(end_p);
                }
            }
            "dimension" => {
                if let Some(at) = read_p2(obj.get("at")) {
                    add(at);
                }
                if let Some(refs) = obj.get("refs").and_then(Value::as_array) {
                    for r in refs {
                        if let Some(ro) = r.as_object() {
                            for pk in ["point", "at", "start", "end"] {
                                if let Some(p) = read_p2(ro.get(pk)) {
                                    add(p);
                                }
                            }
                        }
                    }
                }
            }
            "spot" | "tag" => {
                if let Some(at) = read_p2(obj.get("at")) {
                    add(at);
                }
                if let Some(end_p) = read_p2(obj.get("end")) {
                    add(end_p);
                }
            }
            _ => {}
        }
    }

    if !any {
        return None;
    }
    if max_x - min_x < 1.0 {
        let mid = 0.5 * (min_x + max_x);
        min_x = mid - 0.5;
        max_x = mid + 0.5;
    }
    if max_y - min_y < 1.0 {
        let mid = 0.5 * (min_y + max_y);
        min_y = mid - 0.5;
        max_y = mid + 0.5;
    }
    if min_x.is_finite()
        && min_y.is_finite()
        && max_x.is_finite()
        && max_y.is_finite()
        && min_x < max_x - 1e-3
        && min_y < max_y - 1e-3
    {
        Some([[min_x, min_y], [max_x, max_y]])
    } else {
        None
    }
}

/// Element ID and BIMCraft JSON record produced by `apply_viewport`.
pub type ViewportRecord = (String, Map<String, Value>);

/// Create or surgically patch a BIMCraft `Viewport` (`category: "viewport"`) from an IR v0.4
/// `DrawingItem::Viewport`. Paper-mm `center_mm` is NEVER shifted or rotated.
#[allow(clippy::too_many_arguments)]
pub fn apply_viewport(
    item: &Map<String, Value>,
    applied_views: &mut AppliedViews,
    tracker: &mut ViewportPlacementTracker,
    guid: &str,
    existing_id: Option<&str>,
    existing_rec: Option<&Map<String, Value>>,
    base_guid_to_name: &HashMap<String, String>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
    guid_index: &GuidIndex,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<ViewportRecord>, CliError> {
    let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
    let sheet_key = item.get("sheet_key").and_then(Value::as_str).unwrap_or("");
    let view_key = item.get("view_key").and_then(Value::as_str).unwrap_or("");

    let Some(sheet_target) = applied_views
        .by_sync_key
        .get(sheet_key)
        .filter(|t| t.frame == ViewFrameKind::Sheet)
        .cloned()
    else {
        let code = if applied_views.unsupported_view_keys.contains(sheet_key) {
            "BIMCRAFT_DRAWING_UNSUPPORTED"
        } else {
            "BIMCRAFT_DRAWING_SKIPPED"
        };
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": code,
            "message": format!("Skipped viewport '{sync_key}': sheet_key '{sheet_key}' did not resolve to a written sheet."),
            "metrics": { "sync_key": sync_key, "kind": "viewport", "sheet_key": sheet_key }
        }));
        return Ok(None);
    };

    if applied_views.unsupported_view_keys.contains(view_key) {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped viewport '{sync_key}': target view '{view_key}' is unsupported in BIMCraft."),
            "metrics": { "sync_key": sync_key, "kind": "viewport", "view_key": view_key }
        }));
        return Ok(None);
    }

    let Some(mut view_target) = applied_views
        .by_sync_key
        .get(view_key)
        .filter(|t| t.frame != ViewFrameKind::Sheet)
        .cloned()
    else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped viewport '{sync_key}': view_key '{view_key}' did not resolve to a written view."),
            "metrics": { "sync_key": sync_key, "kind": "viewport", "view_key": view_key }
        }));
        return Ok(None);
    };

    // BIMCraft `Viewport` has no `ceiling` flag, so placing a ceiling plan on a sheet requires
    // an explicit primary ceiling `PlanView` GUID distinct from the level GUID (floor plan).
    if view_target.ceiling && !view_target.is_explicit_planview {
        if let Some(updated_target) = materialize_primary_ceiling_planview(
            view_key,
            &view_target,
            project,
            next_id,
            source_id,
            guid_index,
        ) {
            applied_views
                .by_sync_key
                .insert(view_key.to_string(), updated_target.clone());
            view_target = updated_target;
        }
    }

    let Some(center_mm) = read_p2(item.get("center_mm")) else {
        return Err(CliError::validation(
            "INVALID_DRAWING",
            format!("Viewport '{sync_key}' is missing finite 'center_mm'."),
            "Provide [x_mm, y_mm] for viewport.center_mm.",
            None,
        ));
    };

    // Resolve target view GUID (preserving existing Level vs primary PlanView GUID on --base match)
    let want_view_guid = if let Some(base) = existing_rec {
        let cur_v = base.get("view").and_then(Value::as_str).unwrap_or("");
        if same_guid(cur_v, &view_target.bimc_view_guid)
            || (!view_target.ceiling
                && view_target
                    .alt_bimc_view_guid
                    .as_deref()
                    .is_some_and(|alt| same_guid(cur_v, alt)))
        {
            cur_v.to_string()
        } else {
            view_target.bimc_view_guid.clone()
        }
    } else {
        view_target.bimc_view_guid.clone()
    };

    let view_hex = normalize_guid_hex(&want_view_guid)
        .unwrap_or_else(|| want_view_guid.to_ascii_lowercase());
    let sheet_hex = normalize_guid_hex(&sheet_target.bimc_view_guid)
        .unwrap_or_else(|| sheet_target.bimc_view_guid.to_ascii_lowercase());

    // BIMCraft invariant: a view may be placed on at most one sheet across the whole project!
    // Check both the chosen GUID and any logical alias (e.g. Level GUID vs primary PlanView GUID).
    let mut candidate_view_hexes = vec![view_hex.clone()];
    let primary_hex = normalize_guid_hex(&view_target.bimc_view_guid)
        .unwrap_or_else(|| view_target.bimc_view_guid.to_ascii_lowercase());
    if primary_hex != view_hex {
        candidate_view_hexes.push(primary_hex);
    }
    if !view_target.ceiling {
        if let Some(alt) = view_target.alt_bimc_view_guid.as_deref() {
            let alt_hex = normalize_guid_hex(alt).unwrap_or_else(|| alt.to_ascii_lowercase());
            if !candidate_view_hexes.contains(&alt_hex) {
                candidate_view_hexes.push(alt_hex);
            }
        }
    }
    for check_hex in &candidate_view_hexes {
        if let Some(other_id) = tracker.placed_views.get(check_hex) {
            if existing_id.is_none_or(|sid| sid != other_id) {
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                    "message": format!(
                        "Skipped viewport '{sync_key}': view '{view_key}' is already placed on a sheet (BIMCraft allows each view on at most one sheet)."
                    ),
                    "metrics": { "sync_key": sync_key, "kind": "viewport", "view_key": view_key }
                }));
                return Ok(None);
            }
        }
    }

    let raw_rot = item
        .get("rotation_deg")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let angle = normalize_bimc_angle_deg(raw_rot);
    let ir_scale = item
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|s| s.clamp(1.0, 100_000.0));

    // BIMCraft invariant: `detail_number` is ONLY valid as a positive integer (>= 1) on a `section`
    // viewport and unique per sheet (`Model::check()`). Validate both explicit IR values and any
    // retained `--base` value when IR omits `detail_number`.
    //
    // For non-section viewports (`elevation`, `detail`, `drafting`, `level`, `planview`) where IR
    // passes a positive `detail_number`:
    // - Preserve the detail number in the rendered viewport title via `title_text: "{n} {View Name}"`
    //   when no explicit title text was supplied (#61).
    // - Backfill the target view's own `number` field on views that carry one (`elevation`, `detail`,
    //   `drafting`) when unset and unique (never on `level` or `planview`).
    let target_cat = bimc_element_category_by_guid(project, &want_view_guid).map(str::to_string);
    let target_is_section = target_cat.as_deref() == Some("section");
    let target_supports_view_number =
        matches!(target_cat.as_deref(), Some("elevation" | "detail" | "drafting"));
    let target_supports_title_detail_number = target_supports_view_number
        || matches!(target_cat.as_deref(), Some("level" | "planview"));
    let mut non_section_detail_number: Option<u64> = None;

    // For drafting views without an explicit IR/native crop, synthesize a content crop that includes
    // the full rendered width & height of `text` notes so BIMCraft's viewport framing centers on the
    // true content bbox rather than `Note.at` + ±1000 mm padding (#59).
    if target_cat.as_deref() == Some("drafting")
        && !applied_views.explicit_crop_drafting_keys.contains(view_key)
    {
        let eff_scale =
            ir_scale.unwrap_or_else(|| default_scale_for_bimc_view(project, &want_view_guid));
        if let Some(crop) =
            compute_drafting_content_crop(project, &want_view_guid, eff_scale, base_guid_to_name)
        {
            if let Some(target_id) = find_element_id_by_guid(project, &want_view_guid) {
                if let Some(target_el) = project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .and_then(|elems| elems.get_mut(&target_id))
                    .and_then(Value::as_object_mut)
                {
                    target_el.insert("crop".to_string(), json!(crop));
                }
            }
        }
    }

    let mut validate_detail_number = |n: u64, from_ir: bool, diagnostics: &mut Vec<Value>| -> Option<u64> {
        if n == 0 || !target_is_section {
            let cat_label = target_cat.as_deref().unwrap_or("view");
            if from_ir && n > 0 && target_supports_title_detail_number {
                non_section_detail_number = Some(n);
            }
            let level = if from_ir && n > 0 && target_supports_view_number {
                "warn"
            } else {
                "info"
            };
            let msg = if target_supports_view_number && n > 0 {
                format!(
                    "Omitted viewport.detail_number={n} on {cat_label} viewport '{sync_key}': BIMCraft Model::check() permits Viewport.detail_number on section viewports only; populated {cat_label}.number and viewport title_text instead (note: BIMCraft callout/elevation marks do not render '{n}/<sheet>' inside bubbles)."
                )
            } else if target_supports_title_detail_number && from_ir && n > 0 {
                format!(
                    "Omitted viewport.detail_number={n} on {cat_label} viewport '{sync_key}': BIMCraft Model::check() permits Viewport.detail_number on section viewports only; populated viewport title_text instead."
                )
            } else {
                format!(
                    "Omitted detail_number={n} on viewport '{sync_key}': BIMCraft allows positive detail_number on section viewports only."
                )
            };
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": level,
                "code": "DRAWING_TYPE_SIMPLIFIED",
                "message": msg,
                "metrics": {
                    "sync_key": sync_key,
                    "detail_number": n,
                    "target_category": cat_label,
                    "bimcraft_limitation": "viewport_detail_number_section_only"
                }
            }));
            None
        } else if tracker
            .used_detail_numbers
            .get(&(sheet_hex.clone(), n))
            .is_some_and(|owner| existing_id.is_none_or(|sid| sid != owner))
        {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "DRAWING_TYPE_SIMPLIFIED",
                "message": format!(
                    "Omitted duplicate detail_number={n} on viewport '{sync_key}' (already used on sheet '{sheet_key}')."
                ),
                "metrics": { "sync_key": sync_key, "detail_number": n }
            }));
            None
        } else {
            Some(n)
        }
    };
    let validated_detail_number: Option<u64> = match item.get("detail_number") {
        None => existing_rec
            .and_then(|b| b.get("detail_number"))
            .and_then(Value::as_u64)
            .and_then(|n| validate_detail_number(n, false, diagnostics)),
        Some(Value::Null) => None,
        Some(v) => v
            .as_u64()
            .and_then(|n| validate_detail_number(n, true, diagnostics)),
    };

    // When IR supplied a positive `detail_number` on an `elevation`, `detail`, or `drafting`
    // viewport, backfill the target view's own `number` field if currently empty (respecting
    // BIMCraft elevation number uniqueness). Never write `number` on `level` or `planview`.
    if target_supports_view_number {
        if let Some(n) = non_section_detail_number {
            let num_str = n.to_string();
            if let Some(target_id) = find_element_id_by_guid(project, &want_view_guid) {
                let can_assign_number = if target_cat.as_deref() == Some("elevation") {
                    !project
                        .get("elements")
                        .and_then(Value::as_object)
                        .is_some_and(|elems| {
                            elems.iter().any(|(eid, el)| {
                                eid != &target_id
                                    && el.get("category").and_then(Value::as_str) == Some("elevation")
                                    && el.get("number").and_then(Value::as_str).map(str::trim)
                                        == Some(num_str.as_str())
                            })
                        })
                } else {
                    true
                };
                if can_assign_number {
                    if let Some(target_el) = project
                        .get_mut("elements")
                        .and_then(Value::as_object_mut)
                        .and_then(|elems| elems.get_mut(&target_id))
                        .and_then(Value::as_object_mut)
                    {
                        let cur_empty = target_el
                            .get("number")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .is_none_or(str::is_empty);
                        if cur_empty {
                            target_el.insert("number".to_string(), json!(num_str));
                        }
                    }
                }
            }
        }
    }

    let id_str = existing_id
        .map(str::to_string)
        .unwrap_or_else(|| alloc_fresh_element_id(project, next_id));

    let ir_has_explicit_title_text = item
        .get("title")
        .and_then(Value::as_object)
        .and_then(|to| to.get("text"))
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());

    let mut rec = if let Some(base) = existing_rec {
        let mut rec = base.clone();

        // Release old tracker slots if sheet/view/detail_number changed
        if let Some(old_vg) = base
            .get("view")
            .and_then(Value::as_str)
            .and_then(normalize_guid_hex)
        {
            if old_vg != view_hex
                && tracker
                    .placed_views
                    .get(&old_vg)
                    .is_some_and(|o| o == &id_str)
            {
                tracker.placed_views.remove(&old_vg);
            }
        }
        if let (Some(old_sg), Some(old_dn)) = (
            base.get("sheet")
                .and_then(Value::as_str)
                .and_then(normalize_guid_hex),
            base.get("detail_number").and_then(Value::as_u64),
        ) {
            if (old_sg != sheet_hex || validated_detail_number != Some(old_dn))
                && tracker
                    .used_detail_numbers
                    .get(&(old_sg.clone(), old_dn))
                    .is_some_and(|o| o == &id_str)
            {
                tracker.used_detail_numbers.remove(&(old_sg, old_dn));
            }
        }

        if !same_guid(
            base.get("sheet").and_then(Value::as_str).unwrap_or(""),
            &sheet_target.bimc_view_guid,
        ) {
            rec.insert("sheet".to_string(), json!(sheet_target.bimc_view_guid));
        }
        if !same_guid(
            base.get("view").and_then(Value::as_str).unwrap_or(""),
            &want_view_guid,
        ) {
            rec.insert("view".to_string(), json!(want_view_guid));
        }
        if !read_p2(base.get("at"))
            .is_some_and(|p| pts2_close_mm(p, center_mm, COORD_TOL_MM))
        {
            rec.insert("at".to_string(), json!(center_mm));
        }
        if let Some(s) = ir_scale {
            let cur_s = base.get("scale").and_then(Value::as_f64);
            if cur_s.is_none_or(|c| (c - s).abs() > 1e-6) {
                rec.insert("scale".to_string(), json!(s));
            }
        }
        if item.contains_key("rotation_deg") {
            let cur_a = base.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
            if !angles_close_deg(cur_a, angle) {
                if angle.abs() <= 1e-9 {
                    rec.remove("angle");
                } else {
                    rec.insert("angle".to_string(), json!(angle));
                }
            }
        }
        match validated_detail_number {
            Some(n) => {
                if base.get("detail_number").and_then(Value::as_u64) != Some(n) {
                    rec.insert("detail_number".to_string(), json!(n));
                }
            }
            None => {
                rec.remove("detail_number");
            }
        }
        patch_viewport_title(&mut rec, base, item.get("title"));
        rec
    } else {
        let scale = ir_scale.unwrap_or_else(|| default_scale_for_bimc_view(project, &want_view_guid));
        let mut rec = Map::new();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!("viewport"));
        rec.insert("sheet".to_string(), json!(sheet_target.bimc_view_guid));
        rec.insert("view".to_string(), json!(want_view_guid));
        rec.insert("at".to_string(), json!(center_mm));
        rec.insert("scale".to_string(), json!(scale));
        if angle.abs() > 1e-9 {
            rec.insert("angle".to_string(), json!(angle));
        }
        if let Some(n) = validated_detail_number {
            rec.insert("detail_number".to_string(), json!(n));
        }
        apply_new_viewport_title(&mut rec, item.get("title"));
        rec
    };

    // Preserve the detail number in the rendered viewport title on non-section viewports
    // (`level`, `planview`, `elevation`, `detail`, `drafting`) — matching BIMCraft's section
    // viewport convention `{n} {View Name}` — when no explicit custom title text was supplied
    // by IR or already set on `--base` (#61).
    if let Some(n) = non_section_detail_number {
        let base_has_custom_title = existing_rec
            .and_then(|b| b.get("title_text"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty() && s != DEFAULT_TITLE_TEXT);
        if !ir_has_explicit_title_text && !base_has_custom_title {
            rec.insert("title_text".to_string(), json!(format!("{n} {{View Name}}")));
        }
    }

    tracker.placed_views.insert(view_hex, id_str.clone());
    if let Some(n) = rec.get("detail_number").and_then(Value::as_u64) {
        tracker
            .used_detail_numbers
            .insert((sheet_hex, n), id_str.clone());
    }

    Ok(Some((id_str, rec)))
}

fn patch_viewport_title(
    rec: &mut Map<String, Value>,
    base: &Map<String, Value>,
    title_val: Option<&Value>,
) {
    match title_val {
        None => {}
        Some(Value::Null) => {
            rec.remove("title_visible");
            rec.remove("title_offset");
            rec.remove("title_text");
        }
        Some(Value::Object(to)) => {
            if let Some(vis) = to.get("visible").and_then(Value::as_bool) {
                let cur = base
                    .get("title_visible")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if cur != vis {
                    if vis {
                        rec.remove("title_visible");
                    } else {
                        rec.insert("title_visible".to_string(), json!(false));
                    }
                }
            }
            if let Some(off) = read_p2(to.get("offset_mm")) {
                let cur = read_p2(base.get("title_offset")).unwrap_or([0.0, 0.0]);
                if !pts2_close_mm(cur, off, COORD_TOL_MM) {
                    if pts2_close_mm(off, [0.0, 0.0], 1e-6) {
                        rec.remove("title_offset");
                    } else {
                        rec.insert("title_offset".to_string(), json!(off));
                    }
                }
            }
            if let Some(txt) = to.get("text").and_then(Value::as_str) {
                let clean: String = txt.chars().filter(|c| !c.is_control()).collect();
                let cur = base
                    .get("title_text")
                    .and_then(Value::as_str)
                    .unwrap_or(DEFAULT_TITLE_TEXT);
                if cur != clean {
                    if clean.is_empty() || clean == DEFAULT_TITLE_TEXT {
                        rec.remove("title_text");
                    } else {
                        rec.insert("title_text".to_string(), json!(clean));
                    }
                }
            }
        }
        _ => {}
    }
}

fn apply_new_viewport_title(rec: &mut Map<String, Value>, title_val: Option<&Value>) {
    let Some(to) = title_val.and_then(Value::as_object) else {
        return;
    };
    if to.get("visible").and_then(Value::as_bool) == Some(false) {
        rec.insert("title_visible".to_string(), json!(false));
    }
    if let Some(off) = read_p2(to.get("offset_mm")) {
        if !pts2_close_mm(off, [0.0, 0.0], 1e-6) {
            rec.insert("title_offset".to_string(), json!(off));
        }
    }
    if let Some(txt) = to.get("text").and_then(Value::as_str) {
        let clean: String = txt.chars().filter(|c| !c.is_control()).collect();
        if !clean.is_empty() && clean != DEFAULT_TITLE_TEXT {
            rec.insert("title_text".to_string(), json!(clean));
        }
    }
}
