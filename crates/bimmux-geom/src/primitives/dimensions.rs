//! Real element dimensions, type-name parsing, and Revit catalog dimension hints (in mm).

use bimmux_ir::defaults::geometry_defaults;
use bimmux_ir::errors::CliError;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Real-world element thicknesses & cross-section sizes in millimeters keyed by lowercase
/// `type_name` (and optionally `"family:type"`).
#[derive(Debug, Clone, Default)]
pub struct DimensionHints {
    pub wall_thickness_mm: HashMap<String, f64>,
    pub slab_thickness_mm: HashMap<String, f64>,
    pub section_dims_mm: HashMap<String, (f64, f64)>,
}

/// Backwards-compatible alias for catalog dimension hints.
#[allow(dead_code)]
pub type CatalogDimHints = DimensionHints;

impl DimensionHints {
    pub fn lookup_wall_thickness(&self, family: &str, type_name: &str) -> Option<f64> {
        let t = type_name.trim().to_lowercase();
        if t.is_empty() {
            return None;
        }
        let f = family.trim().to_lowercase();
        if !f.is_empty() {
            let key = format!("{}:{}", f, t);
            if let Some(&v) = self.wall_thickness_mm.get(&key) {
                return Some(v);
            }
        }
        self.wall_thickness_mm.get(&t).copied()
    }

    pub fn lookup_slab_thickness(&self, family: &str, type_name: &str) -> Option<f64> {
        let t = type_name.trim().to_lowercase();
        if t.is_empty() {
            return None;
        }
        let f = family.trim().to_lowercase();
        if !f.is_empty() {
            let key = format!("{}:{}", f, t);
            if let Some(&v) = self.slab_thickness_mm.get(&key) {
                return Some(v);
            }
        }
        self.slab_thickness_mm.get(&t).copied()
    }

    pub fn lookup_section_dims(&self, family: &str, type_name: &str) -> Option<(f64, f64)> {
        let t = type_name.trim().to_lowercase();
        if t.is_empty() {
            return None;
        }
        let f = family.trim().to_lowercase();
        if !f.is_empty() {
            let key = format!("{}:{}", f, t);
            if let Some(&v) = self.section_dims_mm.get(&key) {
                return Some(v);
            }
        }
        self.section_dims_mm.get(&t).copied()
    }
}

// ---------------------------------------------------------------------------
// Real Element Dimensions & Optional Catalog Hints
// ---------------------------------------------------------------------------

const WALL_THICK_BOUNDS: (f64, f64) = (30.0, 1500.0);
const SLAB_THICK_BOUNDS: (f64, f64) = (40.0, 2000.0);
const EXPLICIT_THICK_BOUNDS: (f64, f64) = (f64::MIN_POSITIVE, 5000.0);
const SECTION_DIM_BOUNDS: (f64, f64) = (20.0, 2500.0);
const EXPLICIT_SECTION_DIM_BOUNDS: (f64, f64) = (f64::MIN_POSITIVE, f64::MAX);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedThickness {
    pub mm: f64,
    pub used_default: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedSectionDims {
    pub width_mm: f64,
    pub depth_mm: f64,
    pub used_default: bool,
}

/// Extract `(kind_lowercase, type_name_lowercase) -> thickness_mm` from `doc.system_types[]`.
/// Accepts any positive thickness (`> 0.0`), including thin glass/membrane/gypsum assemblies.
pub fn extract_system_type_thicknesses_mm(doc: &Value) -> HashMap<(String, String), f64> {
    let mut out = HashMap::new();
    let Some(stypes) = doc.get("system_types").and_then(Value::as_array) else {
        return out;
    };
    for st in stypes {
        let kind = st
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let name = st
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if kind.is_empty() || name.is_empty() {
            continue;
        }
        let layer_sum: f64 = st
            .get("layers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|l| l.get("thickness_mm").and_then(Value::as_f64))
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .sum()
            })
            .unwrap_or(0.0);
        let thick_mm = st
            .get("thickness_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(layer_sum);
        let thick_mm = match st.get("curtain") {
            Some(_) => crate::curtain::curtain_type_thickness_mm(doc, &name).unwrap_or(thick_mm),
            None => thick_mm,
        };
        if thick_mm.is_finite() && thick_mm > 0.0 && thick_mm <= EXPLICIT_THICK_BOUNDS.1 {
            out.insert((kind, name), thick_mm);
        }
    }
    out
}

fn is_cross_sep(c: char) -> bool {
    matches!(c, 'x' | 'X' | '×' | 'х' | 'Х')
}

fn parse_number_at(chars: &[char], start: usize) -> Option<(f64, usize)> {
    if start >= chars.len() || !chars[start].is_ascii_digit() {
        return None;
    }
    let mut end = start;
    let mut seen_dot = false;
    while end < chars.len() {
        let c = chars[end];
        if c.is_ascii_digit() {
            end += 1;
        } else if c == '.'
            && !seen_dot
            && end + 1 < chars.len()
            && chars[end + 1].is_ascii_digit()
        {
            seen_dot = true;
            end += 1;
        } else {
            break;
        }
    }
    let s: String = chars[start..end].iter().collect();
    let val = s.parse::<f64>().ok()?;
    if !val.is_finite() {
        return None;
    }
    Some((val, end))
}

fn word_before(chars: &[char], pos: usize) -> String {
    let mut j = pos;
    while j > 0
        && (chars[j - 1].is_whitespace() || matches!(chars[j - 1], '_' | '-' | ':' | '='))
    {
        j -= 1;
    }
    let end = j;
    while j > 0 && chars[j - 1].is_alphabetic() {
        j -= 1;
    }
    chars[j..end].iter().collect::<String>().to_lowercase()
}

fn word_after(chars: &[char], pos: usize) -> String {
    let mut j = pos;
    while j < chars.len() && chars[j].is_whitespace() {
        j += 1;
    }
    let start = j;
    while j < chars.len() && chars[j].is_alphanumeric() {
        j += 1;
    }
    chars[start..j].iter().collect::<String>().to_lowercase()
}

fn has_mm_suffix(chars: &[char], after_num: usize) -> bool {
    let unit = word_after(chars, after_num);
    unit == "mm" || unit == "мм"
}

fn preceded_by_cross_pair(chars: &[char], num_start: usize) -> bool {
    let mut j = num_start;
    while j > 0 && chars[j - 1].is_whitespace() {
        j -= 1;
    }
    if j == 0 || !is_cross_sep(chars[j - 1]) {
        return false;
    }
    j -= 1;
    while j > 0 && chars[j - 1].is_whitespace() {
        j -= 1;
    }
    j > 0 && chars[j - 1].is_ascii_digit()
}

fn followed_by_cross_pair(chars: &[char], num_end: usize) -> bool {
    let mut j = num_end;
    while j < chars.len() && chars[j].is_whitespace() {
        j += 1;
    }
    if j >= chars.len() || !is_cross_sep(chars[j]) {
        return false;
    }
    j += 1;
    while j < chars.len() && chars[j].is_whitespace() {
        j += 1;
    }
    j < chars.len() && chars[j].is_ascii_digit()
}

pub fn parse_single_dim_from_name(name: &str, min_mm: f64, max_mm: f64) -> Option<f64> {
    let chars: Vec<char> = name.chars().collect();
    let len = chars.len();

    let mut i = 0;
    while i < len {
        if let Some((val, end)) = parse_number_at(&chars, i) {
            let bad_prev = (i > 0 && matches!(chars[i - 1], '/' | ':' | '%' | '#' | '№'))
                || preceded_by_cross_pair(&chars, i);
            if !bad_prev
                && !followed_by_cross_pair(&chars, end)
                && has_mm_suffix(&chars, end)
                && (min_mm..=max_mm).contains(&val)
            {
                return Some(val);
            }
            i = end;
            continue;
        }
        i += 1;
    }

    const BAD_PREFIX_WORDS: &[&str] = &[
        "type", "тип", "mark", "марка", "no", "num", "id", "rev", "ver", "level", "этаж", "gost",
        "гост", "iso", "din", "en", "class", "класс", "grade", "rei", "ei", "fire", "огнест",
    ];
    const BAD_SUFFIX_WORDS: &[&str] = &[
        "m", "cm", "см", "м", "m2", "m3", "м2", "м3", "kg", "кг", "kn", "кн", "mpa", "мпа", "db",
        "дб", "min", "мин", "hr", "hrs", "ч",
    ];

    i = 0;
    while i < len {
        if let Some((val, end)) = parse_number_at(&chars, i) {
            let prev_ch = if i > 0 { Some(chars[i - 1]) } else { None };
            let next_ch = if end < len { Some(chars[end]) } else { None };

            let attached_prev = prev_ch.is_some_and(|c| {
                c.is_alphabetic() || matches!(c, '#' | '№' | '/' | ':' | '.' | '%')
            });
            let attached_next = next_ch
                .is_some_and(|c| c.is_alphabetic() || matches!(c, '%' | '/' | ':' | '.'));
            let is_year = (val - val.round()).abs() < 1e-9 && (1990.0..=2099.0).contains(&val);

            if !attached_prev
                && !attached_next
                && !is_year
                && !preceded_by_cross_pair(&chars, i)
                && !followed_by_cross_pair(&chars, end)
            {
                let prev_word = word_before(&chars, i);
                let next_word = word_after(&chars, end);
                let bad_word = BAD_PREFIX_WORDS.contains(&prev_word.as_str())
                    || BAD_SUFFIX_WORDS.contains(&next_word.as_str());
                if !bad_word && (min_mm..=max_mm).contains(&val) {
                    return Some(val);
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }

    None
}

fn parse_section_dims_from_name(name: &str, min_mm: f64, max_mm: f64) -> Option<(f64, f64)> {
    let chars: Vec<char> = name.chars().collect();
    let len = chars.len();

    let mut i = 0;
    while i < len {
        if let Some((w, end_w)) = parse_number_at(&chars, i) {
            let bad_prev = i > 0 && matches!(chars[i - 1], '/' | ':' | '#' | '№' | '.');
            if !bad_prev {
                let mut j = end_w;
                while j < len && chars[j].is_whitespace() {
                    j += 1;
                }
                if j < len && is_cross_sep(chars[j]) {
                    j += 1;
                    while j < len && chars[j].is_whitespace() {
                        j += 1;
                    }
                    if let Some((d, end_d)) = parse_number_at(&chars, j) {
                        let bad_next =
                            end_d < len && matches!(chars[end_d], '%' | '/' | ':' | '.');
                        let next_word = word_after(&chars, end_d);
                        let bad_unit = matches!(
                            next_word.as_str(),
                            "m" | "cm" | "см" | "м" | "m2" | "m3" | "kg" | "кг"
                        );
                        if !bad_next
                            && !bad_unit
                            && (min_mm..=max_mm).contains(&w)
                            && (min_mm..=max_mm).contains(&d)
                        {
                            return Some((w, d));
                        }
                    }
                }
            }
            i = end_w;
            continue;
        }
        i += 1;
    }

    parse_single_dim_from_name(name, min_mm, max_mm).map(|d| (d, d))
}

fn unit_to_mm_factor(unit: &str) -> Option<f64> {
    match unit.trim().to_lowercase().as_str() {
        "mm" | "мм" | "millimeters" | "millimetres" => Some(1.0),
        "cm" | "см" | "centimeters" | "centimetres" => Some(10.0),
        "m" | "м" | "meters" | "metres" => Some(1000.0),
        "ft" | "feet" | "foot" => Some(304.8),
        "in" | "inch" | "inches" => Some(25.4),
        _ => None,
    }
}

fn parse_param_value_mm(val: &Value, doc_scale: f64) -> Option<f64> {
    match val {
        Value::Number(n) => {
            let v = n.as_f64()?;
            if !v.is_finite() || v <= 0.0 {
                return None;
            }
            if doc_scale > 10.0 && v < 10.0 {
                Some(v * 1000.0)
            } else {
                Some(v)
            }
        }
        Value::Object(map) => {
            let v = map.get("value").and_then(Value::as_f64)?;
            if !v.is_finite() || v <= 0.0 {
                return None;
            }
            let factor = map
                .get("unit")
                .and_then(Value::as_str)
                .and_then(unit_to_mm_factor)
                .unwrap_or(1.0);
            Some(v * factor)
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            let chars: Vec<char> = trimmed.chars().collect();
            let (v, end) = parse_number_at(&chars, 0)?;
            if v <= 0.0 {
                return None;
            }
            let rest: String = chars[end..].iter().collect();
            let rest_t = rest.trim();
            if rest_t.is_empty() {
                if doc_scale > 10.0 && v < 10.0 {
                    Some(v * 1000.0)
                } else {
                    Some(v)
                }
            } else {
                unit_to_mm_factor(rest_t).map(|f| v * f)
            }
        }
        _ => None,
    }
}

fn first_bounded_f64(obj: &Value, keys: &[&str], bounds: (f64, f64)) -> Option<f64> {
    for &k in keys {
        if let Some(v) = obj
            .get(k)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && (bounds.0..=bounds.1).contains(v))
        {
            return Some(v);
        }
    }
    None
}

pub fn positive_f64(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
}

pub fn non_neg_f64(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Extract wall/slab/column/beam dimension hints from a `bimmux pull --catalog` JSON value.
pub fn parse_catalog_dimensions(doc: &Value) -> DimensionHints {
    let root = doc.get("result").filter(|v| v.is_object()).unwrap_or(doc);
    let mut hints = DimensionHints::default();

    if let Some(arr) = root.get("wall_types").and_then(Value::as_array) {
        for item in arr {
            let name = item
                .get("name")
                .or_else(|| item.get("type_name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                continue;
            }
            let thick = first_bounded_f64(
                item,
                &["thickness_mm", "width_mm", "thickness", "width"],
                EXPLICIT_THICK_BOUNDS,
            )
            .or_else(|| parse_single_dim_from_name(name, WALL_THICK_BOUNDS.0, WALL_THICK_BOUNDS.1));

            if let Some(t) = thick {
                let key = name.to_lowercase();
                hints.wall_thickness_mm.insert(key.clone(), t);
                let fam = item
                    .get("family")
                    .or_else(|| item.get("family_name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                if !fam.is_empty() {
                    hints.wall_thickness_mm.insert(format!("{}:{}", fam, key), t);
                }
            }
        }
    }

    for slab_key in [
        "floor_types",
        "roof_types",
        "ceiling_types",
        "toposolid_types",
    ] {
        if let Some(arr) = root.get(slab_key).and_then(Value::as_array) {
            for item in arr {
                let name = item
                    .get("name")
                    .or_else(|| item.get("type_name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if name.is_empty() {
                    continue;
                }
                let thick = first_bounded_f64(
                    item,
                    &["thickness_mm", "depth_mm", "height_mm", "thickness"],
                    EXPLICIT_THICK_BOUNDS,
                )
                .or_else(|| {
                    parse_single_dim_from_name(name, SLAB_THICK_BOUNDS.0, SLAB_THICK_BOUNDS.1)
                });

                if let Some(t) = thick {
                    let key = name.to_lowercase();
                    hints.slab_thickness_mm.insert(key.clone(), t);
                    let fam = item
                        .get("family")
                        .or_else(|| item.get("family_name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_lowercase();
                    if !fam.is_empty() {
                        hints.slab_thickness_mm.insert(format!("{}:{}", fam, key), t);
                    }
                }
            }
        }
    }

    if let Some(arr) = root.get("family_symbols").and_then(Value::as_array) {
        for item in arr {
            let name = item
                .get("name")
                .or_else(|| item.get("type_name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                continue;
            }
            let w = first_bounded_f64(
                item,
                &["width_mm", "b_mm", "diameter_mm", "width"],
                EXPLICIT_SECTION_DIM_BOUNDS,
            );
            let d = first_bounded_f64(
                item,
                &[
                    "depth_mm",
                    "height_mm",
                    "h_mm",
                    "thickness_mm",
                    "diameter_mm",
                    "depth",
                    "height",
                ],
                EXPLICIT_SECTION_DIM_BOUNDS,
            );
            let dims = match (w, d) {
                (Some(wv), Some(dv)) => Some((wv, dv)),
                (Some(wv), None) => Some((wv, wv)),
                (None, Some(dv)) => Some((dv, dv)),
                (None, None) => {
                    parse_section_dims_from_name(name, SECTION_DIM_BOUNDS.0, SECTION_DIM_BOUNDS.1)
                }
            };
            if let Some(pair) = dims {
                let key = name.to_lowercase();
                hints.section_dims_mm.insert(key.clone(), pair);
                let fam = item
                    .get("family")
                    .or_else(|| item.get("family_name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                if !fam.is_empty() {
                    hints.section_dims_mm.insert(format!("{}:{}", fam, key), pair);
                }
            }
        }
    }

    hints
}

/// Load a `bimmux pull --catalog` JSON file (or custom catalog JSON) into `DimensionHints`.
pub fn load_catalog_dimensions(path: &Path) -> Result<DimensionHints, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::validation(
            "CLASH_CATALOG_READ_ERROR",
            format!("Failed reading catalog file '{}': {}", path.display(), e),
            "Check that --catalog points to a valid JSON file produced by 'bimmux pull --catalog'.",
            None,
        )
    })?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| {
        CliError::validation(
            "CLASH_CATALOG_PARSE_ERROR",
            format!("Invalid catalog JSON '{}': {}", path.display(), e),
            "Ensure --catalog is valid UTF-8 JSON (from 'bimmux pull --catalog --out catalog.json').",
            None,
        )
    })?;
    Ok(parse_catalog_dimensions(&val))
}

fn lookup_element_dim_mm(
    el: &Value,
    top_mm_keys: &[&str],
    top_scaled_keys: &[&str],
    param_keys: &[&str],
    doc_scale: f64,
    bounds: (f64, f64),
) -> Option<f64> {
    if let Some(v) = first_bounded_f64(el, top_mm_keys, bounds) {
        return Some(v);
    }
    for &k in top_scaled_keys {
        if let Some(v) = el.get(k).and_then(Value::as_f64) {
            let mm = v * doc_scale;
            if mm.is_finite() && (bounds.0..=bounds.1).contains(&mm) {
                return Some(mm);
            }
        }
    }
    if let Some(params) = el.get("parameters").and_then(Value::as_object) {
        for &target in param_keys {
            for (pk, pv) in params {
                if pk.trim().to_lowercase() == target {
                    if let Some(mm) = parse_param_value_mm(pv, doc_scale)
                        .filter(|mm| (bounds.0..=bounds.1).contains(mm))
                    {
                        return Some(mm);
                    }
                }
            }
        }
    }
    None
}

/// Unified wall thickness resolver shared by clash, audit, and viewer.
/// Priority: element -> `system_types[]` -> catalog (`hints`) -> parsed `type_name` -> default.
/// Explicit element, `system_types[]`, and catalog thicknesses accept any positive value (`> 0`).
pub fn resolve_wall_thickness_with_source(
    el: &Value,
    scale: f64,
    system_types_mm: Option<&HashMap<(String, String), f64>>,
    hints: Option<&DimensionHints>,
) -> ResolvedThickness {
    if let Some(v) = lookup_element_dim_mm(
        el,
        &["thickness_mm", "width_mm"],
        &["thickness", "width"],
        &["thickness_mm", "width_mm", "thickness", "width", "толщина", "ширина"],
        scale,
        EXPLICIT_THICK_BOUNDS,
    ) {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    let fam = el.get("family_name").and_then(Value::as_str).unwrap_or("");
    let typ = el.get("type_name").and_then(Value::as_str).unwrap_or("").trim();
    if !typ.is_empty() {
        if let Some(&v) = system_types_mm
            .and_then(|st| st.get(&("wall".to_string(), typ.to_lowercase())))
            .filter(|v| v.is_finite() && **v > 0.0)
        {
            return ResolvedThickness {
                mm: v,
                used_default: false,
            };
        }
    }
    if let Some(v) = hints
        .and_then(|h| h.lookup_wall_thickness(fam, typ))
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    if let Some(v) = parse_single_dim_from_name(typ, WALL_THICK_BOUNDS.0, WALL_THICK_BOUNDS.1) {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    ResolvedThickness {
        mm: geometry_defaults().wall_thickness_mm,
        used_default: true,
    }
}

pub fn resolve_wall_thickness_mm(el: &Value, scale: f64, hints: Option<&DimensionHints>) -> f64 {
    resolve_wall_thickness_with_source(el, scale, None, hints).mm
}

/// Unified slab (`floor`, `roof`, `ceiling`, `toposolid`) thickness resolver shared by clash, audit, and viewer.
/// Priority: element -> `system_types[]` -> catalog (`hints`) -> parsed `type_name` -> default.
/// Explicit element, `system_types[]`, and catalog thicknesses accept any positive value (`> 0`).
pub fn resolve_slab_thickness_with_source(
    el: &Value,
    kind: &str,
    scale: f64,
    system_types_mm: Option<&HashMap<(String, String), f64>>,
    hints: Option<&DimensionHints>,
) -> ResolvedThickness {
    if let Some(v) = lookup_element_dim_mm(
        el,
        &["thickness_mm", "depth_mm"],
        &["thickness", "depth"],
        &[
            "thickness_mm",
            "thickness",
            "default thickness",
            "толщина",
            "толщина по умолчанию",
        ],
        scale,
        EXPLICIT_THICK_BOUNDS,
    ) {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    let fam = el.get("family_name").and_then(Value::as_str).unwrap_or("");
    let typ = el.get("type_name").and_then(Value::as_str).unwrap_or("").trim();
    if !typ.is_empty() {
        if let Some(&v) = system_types_mm
            .and_then(|st| st.get(&(kind.to_lowercase(), typ.to_lowercase())))
            .filter(|v| v.is_finite() && **v > 0.0)
        {
            return ResolvedThickness {
                mm: v,
                used_default: false,
            };
        }
    }
    if let Some(v) = hints
        .and_then(|h| h.lookup_slab_thickness(fam, typ))
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    if let Some(v) = parse_single_dim_from_name(typ, SLAB_THICK_BOUNDS.0, SLAB_THICK_BOUNDS.1) {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    let defs = geometry_defaults();
    let mm = match kind {
        "toposolid" => 600.0,
        "roof" => defs.roof_thickness_mm,
        "ceiling" => defs.ceiling_thickness_mm,
        _ => defs.floor_thickness_mm,
    };
    ResolvedThickness {
        mm,
        used_default: true,
    }
}

pub fn resolve_slab_thickness_mm(
    el: &Value,
    kind: &str,
    scale: f64,
    hints: Option<&DimensionHints>,
) -> f64 {
    resolve_slab_thickness_with_source(el, kind, scale, None, hints).mm
}

pub fn resolve_column_dims_with_source(
    el: &Value,
    scale: f64,
    hints: Option<&DimensionHints>,
) -> ResolvedSectionDims {
    let explicit_w = lookup_element_dim_mm(
        el,
        &["width_mm", "diameter_mm"],
        &["width", "diameter"],
        &["width_mm", "width", "diameter", "b", "ширина", "диаметр"],
        scale,
        EXPLICIT_SECTION_DIM_BOUNDS,
    );
    let explicit_d = lookup_element_dim_mm(
        el,
        &["depth_mm", "thickness_mm", "diameter_mm"],
        &["depth", "thickness", "diameter"],
        &["depth_mm", "depth", "thickness", "h", "толщина", "глубина"],
        scale,
        EXPLICIT_SECTION_DIM_BOUNDS,
    );
    if let (Some(w), Some(d)) = (explicit_w, explicit_d) {
        return ResolvedSectionDims {
            width_mm: w,
            depth_mm: d,
            used_default: false,
        };
    }

    let fam = el.get("family_name").and_then(Value::as_str).unwrap_or("");
    let typ = el.get("type_name").and_then(Value::as_str).unwrap_or("");
    let fallback = hints
        .and_then(|h| h.lookup_section_dims(fam, typ))
        .or_else(|| parse_section_dims_from_name(typ, SECTION_DIM_BOUNDS.0, SECTION_DIM_BOUNDS.1));

    let defs = geometry_defaults();
    match (explicit_w, explicit_d, fallback) {
        (Some(w), None, Some((_, d))) => ResolvedSectionDims {
            width_mm: w,
            depth_mm: d,
            used_default: false,
        },
        (Some(w), None, None) => ResolvedSectionDims {
            width_mm: w,
            depth_mm: w,
            used_default: false,
        },
        (None, Some(d), Some((w, _))) => ResolvedSectionDims {
            width_mm: w,
            depth_mm: d,
            used_default: false,
        },
        (None, Some(d), None) => ResolvedSectionDims {
            width_mm: d,
            depth_mm: d,
            used_default: false,
        },
        (None, None, Some((w, d))) => ResolvedSectionDims {
            width_mm: w,
            depth_mm: d,
            used_default: false,
        },
        _ => ResolvedSectionDims {
            width_mm: defs.column_width_mm,
            depth_mm: defs.column_depth_mm,
            used_default: true,
        },
    }
}

pub fn resolve_column_dims_mm(
    el: &Value,
    scale: f64,
    hints: Option<&DimensionHints>,
) -> (f64, f64) {
    let r = resolve_column_dims_with_source(el, scale, hints);
    (r.width_mm, r.depth_mm)
}

/// BIMCraft marks a round column with `extensions.bimcraft_round`; its `width_mm` is the diameter.
pub fn is_round_column(el: &Value) -> bool {
    el.get("extensions")
        .and_then(|x| x.get("bimcraft_round"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn resolve_beam_dims_mm(el: &Value, scale: f64, hints: Option<&DimensionHints>) -> (f64, f64) {
    let explicit_w = lookup_element_dim_mm(
        el,
        &["width_mm", "thickness_mm"],
        &["width", "thickness"],
        &["width_mm", "width", "b", "ширина"],
        scale,
        EXPLICIT_SECTION_DIM_BOUNDS,
    );
    let explicit_d = lookup_element_dim_mm(
        el,
        &["depth_mm", "height_mm"],
        &["depth"],
        &["depth_mm", "depth", "height", "h", "высота", "толщина"],
        scale,
        EXPLICIT_SECTION_DIM_BOUNDS,
    );
    if let (Some(w), Some(d)) = (explicit_w, explicit_d) {
        return (w, d);
    }

    let fam = el.get("family_name").and_then(Value::as_str).unwrap_or("");
    let typ = el.get("type_name").and_then(Value::as_str).unwrap_or("");
    let fallback = hints
        .and_then(|h| h.lookup_section_dims(fam, typ))
        .or_else(|| parse_section_dims_from_name(typ, SECTION_DIM_BOUNDS.0, SECTION_DIM_BOUNDS.1));

    let defs = geometry_defaults();
    let (fw, fd) = fallback.unwrap_or((defs.beam_width_mm, defs.beam_height_mm));
    (explicit_w.unwrap_or(fw), explicit_d.unwrap_or(fd))
}

/// Resolve vertical element height (mm) with uniform priority:
/// 1) `top_level` (+ optional `top_offset`) minus `base_z_mm` when > 1e-3 mm
/// 2) explicit `height` (preserving negative sign for downward columns when |h| > 1e-3 mm)
/// 3) `default_height_mm`
pub fn resolve_constrained_height_mm(
    el: &Value,
    base_z_mm: f64,
    level_z: &HashMap<String, f64>,
    scale: f64,
    default_height_mm: f64,
) -> f64 {
    if let Some(top_lvl) = el.get("top_level").and_then(Value::as_str) {
        if let Some(&tz) = level_z.get(&top_lvl.trim().to_lowercase()) {
            let top_off = el
                .get("top_offset")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                * scale;
            let dh = (tz + top_off) - base_z_mm;
            if dh.is_finite() && dh > 1e-3 {
                return dh;
            }
        }
    }
    el.get("height")
        .and_then(Value::as_f64)
        .map(|v| v * scale)
        .filter(|v| v.is_finite() && v.abs() > 1e-3)
        .unwrap_or(default_height_mm)
}
