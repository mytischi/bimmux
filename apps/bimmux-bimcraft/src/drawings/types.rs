//! Annotation types (`annotation_types[]`) conversion between BIMCraft `.bimc` and IR v0.4.
//!
//! Covers all 5 IR v0.4 annotation type kinds:
//! - `text` (`text_types` / library kind `text-type`)
//! - `line_pattern` (`line_patterns` / library kind `line-pattern`)
//! - `line_style` (`line_styles` / library kind `line-style`)
//! - `fill_pattern` (`fill_patterns` / library kind `fill-pattern`)
//! - `filled_region` (`region_types` / library kind `filled-region-type`)

use crate::bimcraft::deterministic_guid;
use crate::json_mut::object_mut;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};

/// Tracks which annotation types are referenced by emitted drawing items.
#[derive(Default, Debug)]
pub struct TypeRefUsage {
    pub text_types: BTreeSet<String>,
    pub line_styles: BTreeSet<String>,
    pub region_types: BTreeSet<String>,
}

/// Library GUID lookup tables populated when merging IR `annotation_types[]` into a `.bimc` project.
#[derive(Default, Debug)]
pub struct AnnotationTypeGuids {
    pub text_types: HashMap<String, String>,
    pub line_patterns: HashMap<String, String>,
    pub line_styles: HashMap<String, String>,
    pub fill_patterns: HashMap<String, String>,
    pub region_types: HashMap<String, String>,
}

/// Resolve a BIMCraft reference string (which may be a library GUID or a literal name) to a name.
pub fn resolve_lib_name<'a>(
    raw: &'a str,
    guid_to_name: &'a HashMap<String, String>,
) -> &'a str {
    guid_to_name
        .get(raw)
        .map(String::as_str)
        .unwrap_or(raw)
}

fn read_rgb3(val: Option<&Value>, fallback: [u8; 3]) -> [u8; 3] {
    let Some(arr) = val.and_then(Value::as_array) else {
        return fallback;
    };
    if arr.len() != 3 {
        return fallback;
    }
    let ch = |idx: usize| -> u8 {
        arr[idx]
            .as_u64()
            .map(|n| n.min(255) as u8)
            .or_else(|| arr[idx].as_f64().map(|f| f.round().clamp(0.0, 255.0) as u8))
            .unwrap_or(fallback[idx])
    };
    [ch(0), ch(1), ch(2)]
}

fn is_valid_line_segment(seg: &Value) -> bool {
    if let Some(s) = seg.as_str() {
        return s == "dot";
    }
    let Some(obj) = seg.as_object() else {
        return false;
    };
    if obj.len() != 1 {
        return false;
    }
    if let Some(v) = obj.get("dash").or_else(|| obj.get("space")).or_else(|| obj.get("dot_length")) {
        return v.as_f64().is_some_and(|x| x.is_finite() && x > 0.0);
    }
    if let Some(off) = obj.get("offset").and_then(Value::as_object) {
        let len_ok = off.get("length").and_then(Value::as_f64).is_some_and(|x| x.is_finite() && x > 0.0);
        let cnt_ok = off.get("count").and_then(Value::as_u64).is_some_and(|c| (2..=9).contains(&c));
        let dist_ok = off.get("distance").and_then(Value::as_f64).is_some_and(|x| x.is_finite() && x > 0.0);
        return len_ok && cnt_ok && dist_ok;
    }
    if let Some(wz) = obj.get("wave").or_else(|| obj.get("zigzag")).and_then(Value::as_object) {
        let len_ok = wz.get("length").and_then(Value::as_f64).is_some_and(|x| x.is_finite() && x > 0.0);
        let freq_ok = wz.get("frequency").and_then(Value::as_f64).is_some_and(|x| x.is_finite() && x > 0.0);
        let amp_ok = wz.get("amplitude").and_then(Value::as_f64).is_some_and(|x| x.is_finite() && x > 0.0);
        return len_ok && freq_ok && amp_ok;
    }
    if let Some(txt) = obj.get("text").and_then(Value::as_object) {
        let len_ok = txt.get("length").and_then(Value::as_f64).is_some_and(|x| x.is_finite() && x > 0.0);
        let sz_ok = txt.get("size").and_then(Value::as_f64).is_some_and(|x| x.is_finite() && x > 0.0);
        let s_ok = txt.get("text").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
        return len_ok && sz_ok && s_ok;
    }
    false
}

/// Extract all referenced `annotation_types[]` from a BIMCraft project in deterministic order,
/// resolving transitive pattern references (`line_style -> line_pattern`, `filled_region -> fill_pattern`).
pub fn extract_annotation_types(
    root: &Map<String, Value>,
    guid_to_name: &HashMap<String, String>,
    usage: &TypeRefUsage,
    diagnostics: &mut Vec<Value>,
) -> Vec<Value> {
    let text_types_map = root.get("text_types").and_then(Value::as_object);
    let line_patterns_map = root.get("line_patterns").and_then(Value::as_object);
    let line_styles_map = root.get("line_styles").and_then(Value::as_object);
    let fill_patterns_map = root.get("fill_patterns").and_then(Value::as_object);
    let region_types_map = root.get("region_types").and_then(Value::as_object);

    let mut needed_line_patterns: BTreeSet<String> = BTreeSet::new();
    let mut needed_fill_patterns: BTreeSet<String> = BTreeSet::new();

    // Collect transitive line_pattern refs from used line_styles
    for style_name in &usage.line_styles {
        if let Some(st) = line_styles_map.and_then(|m| m.get(style_name)) {
            if let Some(raw_pat) = st.get("pattern").and_then(Value::as_str) {
                let pat_name = resolve_lib_name(raw_pat, guid_to_name);
                if !pat_name.is_empty() && !pat_name.eq_ignore_ascii_case("solid") {
                    needed_line_patterns.insert(pat_name.to_string());
                }
            }
        }
    }

    // Collect transitive fill_pattern refs from used region_types
    for region_name in &usage.region_types {
        if let Some(rt) = region_types_map.and_then(|m| m.get(region_name)) {
            for field in ["foreground", "background"] {
                if let Some(raw_fp) = rt.get(field).and_then(Value::as_str) {
                    let fp_name = resolve_lib_name(raw_fp, guid_to_name);
                    if !fp_name.is_empty() {
                        needed_fill_patterns.insert(fp_name.to_string());
                    }
                }
            }
        }
    }

    let mut out: Vec<Value> = Vec::new();

    // 1. text types
    for name in &usage.text_types {
        let def = text_types_map.and_then(|m| m.get(name));
        let font = def
            .and_then(|d| d.get("font"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Arial");
        let size_mm = def
            .and_then(|d| d.get("size"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(2.5);
        let bold = def.and_then(|d| d.get("bold")).and_then(Value::as_bool).unwrap_or(false);
        let italic = def.and_then(|d| d.get("italic")).and_then(Value::as_bool).unwrap_or(false);
        let underline = def.and_then(|d| d.get("underline")).and_then(Value::as_bool).unwrap_or(false);
        let width_factor = def
            .and_then(|d| d.get("width_factor"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0);
        let letter_spacing_mm = def
            .and_then(|d| d.get("letter_spacing"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let color_rgb = read_rgb3(def.and_then(|d| d.get("color")), [0, 0, 0]);
        let border = def.and_then(|d| d.get("border")).and_then(Value::as_bool).unwrap_or(false);
        let border_offset_mm = def
            .and_then(|d| d.get("border_offset"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(1.0);
        let raw_border_pen = def
            .and_then(|d| d.get("border_pen"))
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let border_pen = if raw_border_pen == 0 {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "info",
                "code": "DRAWING_TYPE_SIMPLIFIED",
                "message": format!("Text type '{}' border_pen 0 (hairline) clamped to 1 for IR v0.4.", name),
                "metrics": { "kind": "text", "name": name, "original_pen": 0 }
            }));
            1u64
        } else {
            raw_border_pen
        };

        out.push(json!({
            "kind": "text",
            "name": name,
            "font": font,
            "size_mm": size_mm,
            "bold": bold,
            "italic": italic,
            "underline": underline,
            "width_factor": width_factor,
            "letter_spacing_mm": letter_spacing_mm,
            "color_rgb": color_rgb,
            "border": border,
            "border_offset_mm": border_offset_mm,
            "border_pen": border_pen
        }));
    }

    // 2. line_patterns (referenced by line_styles)
    let mut emitted_line_patterns: BTreeSet<String> = BTreeSet::new();
    for name in &needed_line_patterns {
        let segs_opt = line_patterns_map
            .and_then(|m| m.get(name))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|s| is_valid_line_segment(s))
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty());

        let segments = match segs_opt {
            Some(s) => s,
            None => default_line_pattern_segments(name),
        };
        emitted_line_patterns.insert(name.clone());
        out.push(json!({
            "kind": "line_pattern",
            "name": name,
            "segments": segments
        }));
    }

    // 3. line_styles
    for name in &usage.line_styles {
        let def = line_styles_map.and_then(|m| m.get(name));
        let raw_pen = def.and_then(|d| d.get("pen")).and_then(Value::as_u64).unwrap_or(1);
        let pen = if raw_pen == 0 {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "info",
                "code": "DRAWING_TYPE_SIMPLIFIED",
                "message": format!("Line style '{}' pen 0 (hairline) clamped to 1 for IR v0.4.", name),
                "metrics": { "kind": "line_style", "name": name, "original_pen": 0 }
            }));
            1u64
        } else {
            raw_pen
        };
        let color_rgb = read_rgb3(def.and_then(|d| d.get("color")), [0, 0, 0]);
        let pattern: Option<String> = def
            .and_then(|d| d.get("pattern"))
            .and_then(Value::as_str)
            .map(|raw| resolve_lib_name(raw, guid_to_name))
            .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("solid"))
            .filter(|p| emitted_line_patterns.contains(*p))
            .map(str::to_string);

        out.push(json!({
            "kind": "line_style",
            "name": name,
            "pen": pen,
            "color_rgb": color_rgb,
            "pattern": pattern
        }));
    }

    // 4. fill_patterns (referenced by region_types)
    let mut emitted_fill_patterns: BTreeSet<String> = BTreeSet::new();
    for name in &needed_fill_patterns {
        let def = fill_patterns_map.and_then(|m| m.get(name));
        let target = match def.and_then(|d| d.get("target")).and_then(Value::as_str) {
            Some(t) if t.eq_ignore_ascii_case("model") => "model",
            _ => "drafting",
        };
        let mut lines_out: Vec<Value> = Vec::new();
        if let Some(lines) = def.and_then(|d| d.get("lines")).and_then(Value::as_array) {
            for l in lines {
                let angle_deg = l.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
                let origin = l
                    .get("origin")
                    .and_then(Value::as_array)
                    .and_then(|a| {
                        if a.len() >= 2 {
                            Some([a[0].as_f64()?, a[1].as_f64()?])
                        } else {
                            None
                        }
                    })
                    .unwrap_or([0.0, 0.0]);
                let shift = l.get("shift").and_then(Value::as_f64).unwrap_or(0.0);
                let spacing = l
                    .get("spacing")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(1.5);
                let dashes: Vec<f64> = l
                    .get("dashes")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_f64).filter(|v| v.is_finite()).collect())
                    .unwrap_or_default();
                if angle_deg.is_finite()
                    && origin[0].is_finite()
                    && origin[1].is_finite()
                    && shift.is_finite()
                {
                    lines_out.push(json!({
                        "angle_deg": angle_deg,
                        "origin": origin,
                        "shift": shift,
                        "spacing": spacing,
                        "dashes": dashes
                    }));
                }
            }
        }
        emitted_fill_patterns.insert(name.clone());
        out.push(json!({
            "kind": "fill_pattern",
            "name": name,
            "target": target,
            "lines": lines_out
        }));
    }

    // 5. filled_region types
    for name in &usage.region_types {
        let def = region_types_map.and_then(|m| m.get(name));
        let foreground: Option<String> = def
            .and_then(|d| d.get("foreground"))
            .and_then(Value::as_str)
            .map(|raw| resolve_lib_name(raw, guid_to_name))
            .filter(|p| !p.is_empty() && emitted_fill_patterns.contains(*p))
            .map(str::to_string);
        let background: Option<String> = def
            .and_then(|d| d.get("background"))
            .and_then(Value::as_str)
            .map(|raw| resolve_lib_name(raw, guid_to_name))
            .filter(|p| !p.is_empty() && emitted_fill_patterns.contains(*p))
            .map(str::to_string);
        let fg_rgb = read_rgb3(def.and_then(|d| d.get("foreground_color")), [0, 0, 0]);
        let bg_rgb = read_rgb3(def.and_then(|d| d.get("background_color")), [0, 0, 0]);
        let masking = def.and_then(|d| d.get("masking")).and_then(Value::as_bool).unwrap_or(false);

        out.push(json!({
            "kind": "filled_region",
            "name": name,
            "foreground": foreground,
            "foreground_color_rgb": fg_rgb,
            "background": background,
            "background_color_rgb": bg_rgb,
            "masking": masking
        }));
    }

    out
}

fn default_line_pattern_segments(name: &str) -> Vec<Value> {
    match name.to_ascii_lowercase().as_str() {
        "hidden" => vec![json!({"dash": 1.5}), json!({"space": 1.0})],
        "dot" => vec![json!("dot"), json!({"space": 1.0})],
        "centre" | "center" => vec![
            json!({"dash": 10.0}),
            json!({"space": 1.5}),
            json!({"dash": 2.0}),
            json!({"space": 1.5}),
        ],
        "dash dot" => vec![
            json!({"dash": 5.0}),
            json!({"space": 1.5}),
            json!("dot"),
            json!({"space": 1.5}),
        ],
        _ => vec![json!({"dash": 3.0}), json!({"space": 1.5})],
    }
}

/// Allocate or find a library entry without colliding with either `library` or `elements` IDs.
pub fn ensure_drawing_library_entry(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    kind: &str,
    name: &str,
) -> String {
    if let Some(lib) = project.get("library").and_then(Value::as_object) {
        for entry in lib.values() {
            if entry.get("kind").and_then(Value::as_str) == Some(kind)
                && entry.get("name").and_then(Value::as_str) == Some(name)
            {
                if let Some(g) = entry.get("guid").and_then(Value::as_str) {
                    return g.to_string();
                }
            }
        }
    }
    let guid = deterministic_guid(kind, name);
    loop {
        let id_s = next_id.to_string();
        let taken_lib = project
            .get("library")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&id_s));
        let taken_el = project
            .get("elements")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&id_s));
        if !taken_lib && !taken_el {
            break;
        }
        *next_id += 1;
    }
    let id_s = next_id.to_string();
    *next_id += 1;
    object_mut(project, "library").insert(
        id_s,
        json!({
            "kind": kind,
            "name": name,
            "guid": guid
        }),
    );
    guid
}

/// Merge top-level IR v0.4 `annotation_types[]` into the BIMCraft project without wiping
/// existing user styles. Existing styles with matching names are preserved untouched unless
/// absent; new styles are added and registered in `library`.
pub fn merge_annotation_types_into_bimc(
    ir_types: &[Value],
    project: &mut Map<String, Value>,
    next_id: &mut u64,
) -> AnnotationTypeGuids {
    let mut guids = AnnotationTypeGuids::default();

    // Seed maps from any already-present entries in `project`
    seed_existing_library_guids(project, &mut guids);

    // Pass 1: independent types (text, line_pattern, fill_pattern)
    for item in ir_types {
        let Some(kind) = item.get("kind").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = item.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        match kind {
            "text" => {
                let g = ensure_drawing_library_entry(project, next_id, "text-type", name);
                guids.text_types.insert(name.to_string(), g);
                let map = object_mut(project, "text_types");
                map.entry(name.to_string()).or_insert_with(|| build_bimc_text_type(item));
            }
            "line_pattern" => {
                if name.eq_ignore_ascii_case("solid") {
                    continue;
                }
                let g = ensure_drawing_library_entry(project, next_id, "line-pattern", name);
                guids.line_patterns.insert(name.to_string(), g);
                let map = object_mut(project, "line_patterns");
                map.entry(name.to_string()).or_insert_with(|| build_bimc_line_pattern(item));
            }
            "fill_pattern" => {
                let g = ensure_drawing_library_entry(project, next_id, "fill-pattern", name);
                guids.fill_patterns.insert(name.to_string(), g);
                let map = object_mut(project, "fill_patterns");
                map.entry(name.to_string()).or_insert_with(|| build_bimc_fill_pattern(item));
            }
            _ => {}
        }
    }

    // Pass 2: dependent types (line_style -> line_pattern, filled_region -> fill_pattern)
    for item in ir_types {
        let Some(kind) = item.get("kind").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = item.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        match kind {
            "line_style" => {
                let pat_guid = item
                    .get("pattern")
                    .and_then(Value::as_str)
                    .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("solid"))
                    .map(|p| {
                        ensure_line_pattern_exists(project, next_id, p, &mut guids)
                    });
                let g = ensure_drawing_library_entry(project, next_id, "line-style", name);
                guids.line_styles.insert(name.to_string(), g);
                let map = object_mut(project, "line_styles");
                map.entry(name.to_string())
                    .or_insert_with(|| build_bimc_line_style(item, pat_guid.as_deref()));
            }
            "filled_region" => {
                let fg_guid = item
                    .get("foreground")
                    .and_then(Value::as_str)
                    .filter(|p| !p.is_empty())
                    .map(|p| ensure_fill_pattern_exists(project, next_id, p, &mut guids));
                let bg_guid = item
                    .get("background")
                    .and_then(Value::as_str)
                    .filter(|p| !p.is_empty())
                    .map(|p| ensure_fill_pattern_exists(project, next_id, p, &mut guids));
                let g = ensure_drawing_library_entry(project, next_id, "filled-region-type", name);
                guids.region_types.insert(name.to_string(), g);
                let map = object_mut(project, "region_types");
                map.entry(name.to_string()).or_insert_with(|| {
                    build_bimc_region_type(item, fg_guid.as_deref(), bg_guid.as_deref())
                });
            }
            _ => {}
        }
    }

    guids
}

fn seed_existing_library_guids(project: &Map<String, Value>, guids: &mut AnnotationTypeGuids) {
    let Some(lib) = project.get("library").and_then(Value::as_object) else {
        return;
    };
    for entry in lib.values() {
        let (Some(k), Some(n), Some(g)) = (
            entry.get("kind").and_then(Value::as_str),
            entry.get("name").and_then(Value::as_str),
            entry.get("guid").and_then(Value::as_str),
        ) else {
            continue;
        };
        match k {
            "text-type" => {
                guids.text_types.insert(n.to_string(), g.to_string());
            }
            "line-pattern" => {
                guids.line_patterns.insert(n.to_string(), g.to_string());
            }
            "line-style" => {
                guids.line_styles.insert(n.to_string(), g.to_string());
            }
            "fill-pattern" => {
                guids.fill_patterns.insert(n.to_string(), g.to_string());
            }
            "filled-region-type" => {
                guids.region_types.insert(n.to_string(), g.to_string());
            }
            _ => {}
        }
    }
}

fn ensure_line_pattern_exists(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    name: &str,
    guids: &mut AnnotationTypeGuids,
) -> String {
    if let Some(g) = guids.line_patterns.get(name) {
        return g.clone();
    }
    let g = ensure_drawing_library_entry(project, next_id, "line-pattern", name);
    guids.line_patterns.insert(name.to_string(), g.clone());
    let map = object_mut(project, "line_patterns");
    map.entry(name.to_string())
        .or_insert_with(|| Value::Array(default_line_pattern_segments(name)));
    g
}

fn ensure_fill_pattern_exists(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    name: &str,
    guids: &mut AnnotationTypeGuids,
) -> String {
    if let Some(g) = guids.fill_patterns.get(name) {
        return g.clone();
    }
    let g = ensure_drawing_library_entry(project, next_id, "fill-pattern", name);
    guids.fill_patterns.insert(name.to_string(), g.clone());
    let map = object_mut(project, "fill_patterns");
    map.entry(name.to_string())
        .or_insert_with(|| json!({ "target": "drafting" }));
    g
}

/// Ensure a text type exists in `project.text_types` and `library`, returning its library GUID.
pub fn ensure_text_type_guid(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    name: &str,
    guids: &mut AnnotationTypeGuids,
) -> String {
    if let Some(g) = guids.text_types.get(name) {
        if project
            .get("text_types")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(name))
        {
            return g.clone();
        }
    }
    let g = ensure_drawing_library_entry(project, next_id, "text-type", name);
    guids.text_types.insert(name.to_string(), g.clone());
    let map = object_mut(project, "text_types");
    map.entry(name.to_string()).or_insert_with(|| {
        json!({
            "font": "Arial",
            "size": 2.5,
            "color": [0, 0, 0],
            "border_offset": 1.0,
            "border_pen": 1
        })
    });
    g
}

/// Ensure a line style exists in `project.line_styles` and `library`, returning its library GUID.
pub fn ensure_line_style_guid(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    name: &str,
    guids: &mut AnnotationTypeGuids,
) -> String {
    if let Some(g) = guids.line_styles.get(name) {
        if project
            .get("line_styles")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(name))
        {
            return g.clone();
        }
    }
    let g = ensure_drawing_library_entry(project, next_id, "line-style", name);
    guids.line_styles.insert(name.to_string(), g.clone());
    let map = object_mut(project, "line_styles");
    map.entry(name.to_string()).or_insert_with(|| {
        json!({
            "pen": 1,
            "color": [0, 0, 0]
        })
    });
    g
}

/// Ensure a filled region type exists in `project.region_types` and `library`, returning its library GUID.
pub fn ensure_region_type_guid(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    name: &str,
    guids: &mut AnnotationTypeGuids,
) -> String {
    if let Some(g) = guids.region_types.get(name) {
        if project
            .get("region_types")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(name))
        {
            return g.clone();
        }
    }
    let g = ensure_drawing_library_entry(project, next_id, "filled-region-type", name);
    guids.region_types.insert(name.to_string(), g.clone());
    let map = object_mut(project, "region_types");
    map.entry(name.to_string()).or_insert_with(|| {
        json!({
            "foreground_color": [0, 0, 0],
            "background_color": [0, 0, 0]
        })
    });
    g
}

fn build_bimc_text_type(item: &Value) -> Value {
    let font = item
        .get("font")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Arial");
    let size = item
        .get("size_mm")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(2.5)
        .clamp(0.1, 100.0);
    let mut obj = Map::new();
    obj.insert("font".to_string(), json!(font));
    obj.insert("size".to_string(), json!(size));
    if item.get("bold").and_then(Value::as_bool) == Some(true) {
        obj.insert("bold".to_string(), json!(true));
    }
    if item.get("italic").and_then(Value::as_bool) == Some(true) {
        obj.insert("italic".to_string(), json!(true));
    }
    if item.get("underline").and_then(Value::as_bool) == Some(true) {
        obj.insert("underline".to_string(), json!(true));
    }
    if let Some(wf) = item
        .get("width_factor")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && (*v - 1.0).abs() > 1e-9)
    {
        obj.insert("width_factor".to_string(), json!(wf.clamp(0.1, 10.0)));
    }
    if let Some(ls) = item
        .get("letter_spacing_mm")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && v.abs() > 1e-9)
    {
        obj.insert("letter_spacing".to_string(), json!(ls.clamp(-2.0, 20.0)));
    }
    obj.insert(
        "color".to_string(),
        json!(read_rgb3(item.get("color_rgb"), [0, 0, 0])),
    );
    if item.get("border").and_then(Value::as_bool) == Some(true) {
        obj.insert("border".to_string(), json!(true));
    }
    let bo = item
        .get("border_offset_mm")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(1.0)
        .clamp(0.0, 50.0);
    obj.insert("border_offset".to_string(), json!(bo));
    let bp = item
        .get("border_pen")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .clamp(0, 16);
    obj.insert("border_pen".to_string(), json!(bp));
    Value::Object(obj)
}

fn build_bimc_line_pattern(item: &Value) -> Value {
    let segs: Vec<Value> = item
        .get("segments")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|s| is_valid_line_segment(s))
                .take(32)
                .cloned()
                .collect()
        })
        .filter(|v: &Vec<Value>| !v.is_empty())
        .unwrap_or_else(|| vec![json!({"dash": 3.0}), json!({"space": 1.5})]);
    Value::Array(segs)
}

fn build_bimc_line_style(item: &Value, pattern_guid: Option<&str>) -> Value {
    let pen = item
        .get("pen")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .clamp(0, 16);
    let mut obj = Map::new();
    obj.insert("pen".to_string(), json!(pen));
    obj.insert(
        "color".to_string(),
        json!(read_rgb3(item.get("color_rgb"), [0, 0, 0])),
    );
    if let Some(pg) = pattern_guid {
        obj.insert("pattern".to_string(), json!(pg));
    }
    Value::Object(obj)
}

fn build_bimc_fill_pattern(item: &Value) -> Value {
    let target = match item.get("target").and_then(Value::as_str) {
        Some(t) if t.eq_ignore_ascii_case("model") => "model",
        _ => "drafting",
    };
    let mut obj = Map::new();
    obj.insert("target".to_string(), json!(target));
    if let Some(lines) = item.get("lines").and_then(Value::as_array) {
        let mut out_lines = Vec::new();
        for l in lines.iter().take(256) {
            let angle = l.get("angle_deg").and_then(Value::as_f64).unwrap_or(0.0);
            let spacing = l
                .get("spacing")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(1.5)
                .clamp(0.05, 100_000.0);
            let origin = l
                .get("origin")
                .and_then(Value::as_array)
                .and_then(|a| {
                    if a.len() >= 2 {
                        Some([a[0].as_f64()?, a[1].as_f64()?])
                    } else {
                        None
                    }
                })
                .unwrap_or([0.0, 0.0]);
            let shift = l
                .get("shift")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(0.0)
                .clamp(-100_000.0, 100_000.0);
            let dashes: Vec<f64> = l
                .get("dashes")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .take(16)
                        .collect()
                })
                .unwrap_or_default();

            let mut lo = Map::new();
            lo.insert("angle".to_string(), json!(angle));
            if origin[0].abs() > 1e-9 || origin[1].abs() > 1e-9 {
                lo.insert("origin".to_string(), json!(origin));
            }
            if shift.abs() > 1e-9 {
                lo.insert("shift".to_string(), json!(shift));
            }
            lo.insert("spacing".to_string(), json!(spacing));
            if !dashes.is_empty() {
                lo.insert("dashes".to_string(), json!(dashes));
            }
            out_lines.push(Value::Object(lo));
        }
        if !out_lines.is_empty() {
            obj.insert("lines".to_string(), Value::Array(out_lines));
        }
    }
    Value::Object(obj)
}

fn build_bimc_region_type(
    item: &Value,
    fg_guid: Option<&str>,
    bg_guid: Option<&str>,
) -> Value {
    let mut obj = Map::new();
    if let Some(fg) = fg_guid {
        obj.insert("foreground".to_string(), json!(fg));
    }
    obj.insert(
        "foreground_color".to_string(),
        json!(read_rgb3(item.get("foreground_color_rgb"), [0, 0, 0])),
    );
    if let Some(bg) = bg_guid {
        obj.insert("background".to_string(), json!(bg));
    }
    obj.insert(
        "background_color".to_string(),
        json!(read_rgb3(item.get("background_color_rgb"), [0, 0, 0])),
    );
    if item.get("masking").and_then(Value::as_bool) == Some(true) {
        obj.insert("masking".to_string(), json!(true));
    }
    Value::Object(obj)
}
