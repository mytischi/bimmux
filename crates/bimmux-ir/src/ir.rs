use crate::errors::{sha256_hex as sha256_hex_bytes, CliError};
use crate::paths::clean_windows_path;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const EXCLUDED_HASH_KEYS: &[&str] = &["revit", "layer", "extensions", "annotations", "content_hash"];
#[allow(dead_code)]
const EXCLUDED_GEOM_HASH_KEYS: &[&str] = &[
    "revit",
    "layer",
    "extensions",
    "annotations",
    "content_hash",
    "parameters",
];

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitHashes {
    pub full_hash: String,
    pub geometry_hash: String,
    pub meta_hash: String,
    pub encoded: String,
}

pub struct LoadedIr {
    pub doc: Value,
    pub base_dir: String,
}

pub fn load_ir(input: Option<&Path>) -> Result<LoadedIr, CliError> {
    let (raw, base_dir) = match input {
        Some(p) if p != Path::new("-") => {
            let content = fs::read_to_string(p).map_err(|e| {
                CliError::validation(
                    "IR_FILE_READ_ERROR",
                    format!("Failed reading IR file '{}': {}", p.display(), e),
                    "Check that the input file path exists and is readable UTF-8 JSON.",
                    Some(json!({ "path": p.to_string_lossy() })),
                )
            })?;
            let abs = clean_windows_path(&fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
            let clean_dir = abs
                .parent()
                .map(|d| d.to_string_lossy().to_string())
                .unwrap_or_default();
            (content, clean_dir)
        }
        _ => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf).map_err(|e| {
                CliError::validation(
                    "IR_STDIN_READ_ERROR",
                    format!("Failed reading IR from stdin: {}", e),
                    "Pipe UTF-8 Scene/BIM IR JSON into stdin or pass an explicit file path.",
                    None,
                )
            })?;
            let cwd = std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .to_string_lossy()
                .to_string();
            (buf, cwd)
        }
    };

    let mut doc: Value = parse_ir_or_ndjson(&raw)?;
    validate_and_enrich_ir(&mut doc)?;
    Ok(LoadedIr { doc, base_dir })
}

/// Parse either standard Scene/BIM IR JSON or streaming NDJSON (line 1 header envelope with
/// `schema_version`, subsequent lines individual JSON element objects).
pub fn parse_ir_or_ndjson(raw: &str) -> Result<Value, CliError> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    let first_err = match serde_json::from_str::<Value>(trimmed) {
        Ok(mut val) => {
            if let Some(obj) = val.as_object_mut() {
                if obj.get("ndjson").and_then(Value::as_bool) == Some(true)
                    && !obj.contains_key("elements")
                {
                    obj.insert("elements".to_string(), Value::Array(Vec::new()));
                }
            }
            return Ok(val);
        }
        Err(e) => e,
    };

    let lines: Vec<(usize, &str)> = trimmed
        .lines()
        .enumerate()
        .filter_map(|(i, l)| {
            let t = l.trim();
            if t.is_empty() {
                None
            } else {
                Some((i + 1, t))
            }
        })
        .collect();

    let invalid_json = || {
        CliError::validation(
            "INVALID_JSON",
            format!("Invalid Scene/BIM IR JSON: {}", first_err),
            "Ensure the input is valid UTF-8 JSON or NDJSON (on PowerShell 5.1 avoid '>' redirection which writes UTF-16; use '--out' instead).",
            None,
        )
    };

    if lines.len() < 2 {
        return Err(invalid_json());
    }

    let mut header = match serde_json::from_str::<Value>(lines[0].1) {
        Ok(Value::Object(map)) if map.contains_key("schema_version") => map,
        _ => return Err(invalid_json()),
    };

    let mut elements: Vec<Value> = match header.remove("elements") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr,
        Some(_) => {
            return Err(CliError::validation(
                "INVALID_IR",
                "NDJSON header 'elements' field must be an array when present.",
                "Emit \"elements\": [] or omit 'elements' in the NDJSON header line.",
                Some(json!({ "line": lines[0].0, "path": "$.elements" })),
            ));
        }
    };

    for &(line_no, line_str) in &lines[1..] {
        let val = serde_json::from_str::<Value>(line_str).map_err(|e| {
            CliError::validation(
                "INVALID_JSON",
                format!("Invalid NDJSON element at line {}: {}", line_no, e),
                "Each line after the NDJSON header must be a valid compact JSON element object.",
                Some(json!({ "line": line_no })),
            )
        })?;
        if !val.is_object() {
            return Err(CliError::validation(
                "INVALID_IR",
                format!("NDJSON line {} must be a JSON object.", line_no),
                "Each line after the NDJSON header must be an element object with 'sync_key' and 'kind'.",
                Some(json!({ "line": line_no })),
            ));
        }
        elements.push(val);
    }

    header.insert("elements".to_string(), Value::Array(elements));
    Ok(Value::Object(header))
}

/// Serialize a Scene/BIM IR document into streaming NDJSON:
/// line 1 = header envelope with `"elements": []` (preserving schema_version, units,
/// coord_system, source, diagnostics, extensions, and any other top-level metadata),
/// lines 2..N = each element compact JSON on its own line.
pub fn serialize_ndjson(doc: &Value) -> Result<String, String> {
    let obj = doc
        .as_object()
        .ok_or_else(|| "Scene/BIM IR root must be a JSON object.".to_string())?;

    let elements: &[Value] = match obj.get("elements") {
        Some(Value::Array(arr)) => arr.as_slice(),
        None => &[],
        Some(_) => return Err("Scene/BIM IR 'elements' field must be an array.".to_string()),
    };

    let mut header = obj.clone();
    header.insert("elements".to_string(), Value::Array(Vec::new()));

    let mut out = serde_json::to_string(&Value::Object(header))
        .map_err(|e| format!("Failed serializing NDJSON header: {}", e))?;

    for el in elements {
        out.push('\n');
        let line = serde_json::to_string(el)
            .map_err(|e| format!("Failed serializing NDJSON element: {}", e))?;
        out.push_str(&line);
    }

    Ok(out)
}

pub fn validate_and_enrich_ir(doc: &mut Value) -> Result<(), CliError> {
    let obj = doc.as_object_mut().ok_or_else(|| {
        CliError::validation(
            "INVALID_IR",
            "Scene/BIM IR root must be a JSON object.",
            "Expected {\"schema_version\":\"0.1\",\"units\":\"mm\",\"elements\":[...]}",
            None,
        )
    })?;

    let ver = obj.get("schema_version").and_then(Value::as_str).unwrap_or("").to_string();
    if !matches!(ver.as_str(), "0.1" | "0.2" | "0.3" | "0.4") {
        return Err(CliError::validation(
            "INVALID_SCHEMA_VERSION",
            format!(
                "Unsupported or missing schema_version '{}'; expected '0.1', '0.2', '0.3', or '0.4'.",
                ver
            ),
            "Set top-level \"schema_version\": \"0.1\", \"0.2\", \"0.3\", or \"0.4\".",
            Some(json!({ "path": "$.schema_version", "got": ver })),
        ));
    }

    if ver != "0.4" {
        for forbidden_key in ["drawings", "annotation_types"] {
            if obj.contains_key(forbidden_key) {
                return Err(CliError::validation(
                    "DRAWING_REQUIRES_V04",
                    format!(
                        "Top-level '{}' requires schema_version '0.4' (got '{}').",
                        forbidden_key, ver
                    ),
                    "Set top-level \"schema_version\": \"0.4\" when including 'drawings' or 'annotation_types'.",
                    Some(json!({
                        "path": format!("$.{}", forbidden_key),
                        "schema_version": ver
                    })),
                ));
            }
        }
    }

    let units = obj.get("units").and_then(Value::as_str).unwrap_or("").to_string();
    if units != "mm" && units != "m" {
        return Err(CliError::validation(
            "INVALID_UNITS",
            format!("Unsupported units '{}'; expected 'mm' or 'm'.", units),
            "Set top-level \"units\": \"mm\" or \"m\".",
            Some(json!({ "path": "$.units", "got": units })),
        ));
    }
    let to_mm = if units == "m" { 1000.0 } else { 1.0 };

    if let Some(pi_val) = obj.get("project_info").filter(|v| !v.is_null()) {
        let Some(pi_obj) = pi_val.as_object() else {
            return Err(CliError::validation(
                "INVALID_IR",
                "Top-level 'project_info' must be a JSON object.",
                "Use {\"parameters\": {\"Project Name\": \"...\"}} for top-level 'project_info'.",
                Some(json!({ "path": "$.project_info" })),
            ));
        };
        if let Some(params_val) = pi_obj.get("parameters").filter(|v| !v.is_null()) {
            if !params_val.is_object() {
                return Err(CliError::validation(
                    "INVALID_IR",
                    "'project_info.parameters' must be a JSON object.",
                    "Provide a map of parameter names to values under 'project_info.parameters'.",
                    Some(json!({ "path": "$.project_info.parameters" })),
                ));
            }
        }
    }

    let elements = obj.get_mut("elements").and_then(Value::as_array_mut).ok_or_else(|| {
        CliError::validation(
            "INVALID_IR",
            "Scene/BIM IR requires an 'elements' array.",
            "Add top-level \"elements\": [...].",
            Some(json!({ "path": "$.elements" })),
        )
    })?;

    let mut seen_keys = HashSet::new();
    for (idx, item) in elements.iter_mut().enumerate() {
        let el = item.as_object_mut().ok_or_else(|| {
            CliError::validation(
                "INVALID_IR",
                format!("elements[{}] must be a JSON object.", idx),
                "Each entry in elements[] must be an object with 'sync_key' and 'kind'.",
                Some(json!({ "path": format!("$.elements[{}]", idx) })),
            )
        })?;

        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                CliError::validation(
                    "MISSING_SYNC_KEY",
                    format!("elements[{}] is missing required 'sync_key'.", idx),
                    "Provide a unique deterministic string 'sync_key' (e.g. 'wall/north').",
                    Some(json!({ "path": format!("$.elements[{}].sync_key", idx) })),
                )
            })?
            .to_string();

        if sync_key.is_empty() {
            return Err(CliError::validation(
                "MISSING_SYNC_KEY",
                format!("elements[{}] has an empty 'sync_key'.", idx),
                "Provide a non-empty deterministic string 'sync_key'.",
                Some(json!({ "path": format!("$.elements[{}].sync_key", idx) })),
            ));
        }

        if !seen_keys.insert(sync_key.clone()) {
            return Err(CliError::validation(
                "DUPLICATE_SYNC_KEY",
                format!("Duplicate sync_key in IR document: '{}'.", sync_key),
                "Every element in elements[] must have a unique 'sync_key' for idempotent ExtensibleStorage tracking.",
                Some(json!({ "path": format!("$.elements[{}].sync_key", idx), "sync_key": sync_key })),
            ));
        }

        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                CliError::validation(
                    "MISSING_KIND",
                    format!("Element '{}' is missing required 'kind'.", sync_key),
                    "Set 'kind' to level, grid, wall, floor, roof, ceiling, toposolid, column, beam, stair, ramp, railing, opening, property_line, family_instance, component_family, direct_shape, pipe, duct, cable_tray, conduit, or mep_equipment.",
                    Some(json!({ "path": format!("$.elements[{}].kind", idx), "sync_key": sync_key })),
                )
            })?
            .to_ascii_lowercase();

        if crate::drawing::is_drawing_kind(&kind) {
            return Err(CliError::validation(
                "DRAWING_KIND_IN_ELEMENTS",
                format!(
                    "Drawing kind '{}' for '{}' is not allowed inside 'elements[]'.",
                    kind, sync_key
                ),
                "Move 2D views into top-level 'drawings.views[]' and 2D items into 'drawings.items[]' with schema_version '0.4'.",
                Some(json!({
                    "path": format!("$.elements[{}].kind", idx),
                    "sync_key": sync_key,
                    "kind": kind
                })),
            ));
        }

        // Fast client-side pre-flight geometry validation (catches common agent errors in <1 ms before hitting Revit)
        preflight_validate_element(idx, &sync_key, &kind, el, to_mm)?;
        crate::lossy::validate_element_lossy(idx, &sync_key, el)?;

        let has_valid_hash = el
            .get("content_hash")
            .and_then(Value::as_str)
            .map(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
            .unwrap_or(false);

        if !has_valid_hash {
            let hash = compute_canonical_hash(el);
            el.insert("content_hash".to_string(), Value::String(hash));
        }
    }

    if ver == "0.4" {
        crate::drawing::validate_and_enrich_drawings(obj, &mut seen_keys, to_mm)?;
    }

    Ok(())
}

fn preflight_validate_element(idx: usize, sync_key: &str, kind: &str, el: &Map<String, Value>, to_mm: f64) -> Result<(), CliError> {
    let base_path = format!("$.elements[{}]", idx);
    match kind {
        "wall" => {
            let has_curve = el.get("curve").and_then(Value::as_object).is_some();
            let has_profile = el.get("profile").and_then(Value::as_array).map(|a| !a.is_empty()).unwrap_or(false);
            if !has_curve && !has_profile {
                return Err(CliError::validation(
                    "INVALID_GEOMETRY",
                    format!("Wall '{}' requires either 'curve' or 'profile'.", sync_key),
                    "Add a 'curve' ({type:'line'|'arc'|'nurbs', ...}) or closed 3D 'profile' curve loop.",
                    Some(json!({ "path": base_path, "sync_key": sync_key })),
                ));
            }
            if let Some(c) = el.get("curve").and_then(Value::as_object) {
                validate_curve(&format!("{}.curve", base_path), sync_key, c, to_mm)?;
            }
            if let Some(prof) = el.get("profile").and_then(Value::as_array) {
                validate_curve_loop(&format!("{}.profile", base_path), sync_key, prof, to_mm)?;
            }
            if let Some(cw) = el.get("curtain").filter(|v| !v.is_null()) {
                validate_curtain(&base_path, sync_key, el, cw, to_mm)?;
            }
        }
        "family_instance" => {
            if let Some(cell) = el.get("cell").filter(|v| !v.is_null()) {
                if cell_address(cell).is_none() {
                    return Err(CliError::validation(
                        "INVALID_CURTAIN_CELL",
                        format!("'{}' has an invalid 'cell'.", sync_key),
                        "Set 'cell': {\"column\": 0, \"row\": 0}: non-negative integers, counted from the wall start and base.",
                        Some(json!({ "path": format!("{}.cell", base_path), "sync_key": sync_key })),
                    ));
                }
                if el.get("host_sync_key").and_then(Value::as_str).is_none() {
                    return Err(CliError::validation(
                        "INVALID_CURTAIN_CELL",
                        format!("'{}' has a 'cell' but no 'host_sync_key'.", sync_key),
                        "Set 'host_sync_key' to the curtain wall whose cell it fills.",
                        Some(json!({ "path": base_path, "sync_key": sync_key })),
                    ));
                }
            }
        }
        "beam" | "grid" => {
            let c = el.get("curve").and_then(Value::as_object).ok_or_else(|| {
                CliError::validation(
                    "INVALID_GEOMETRY",
                    format!("{} '{}' requires a 'curve' object.", kind, sync_key),
                    "Add 'curve': {type: 'line', start: [x,y,z], end: [x,y,z]}.",
                    Some(json!({ "path": format!("{}.curve", base_path), "sync_key": sync_key })),
                )
            })?;
            validate_curve(&format!("{}.curve", base_path), sync_key, c, to_mm)?;
        }
        "floor" | "roof" | "ceiling" | "toposolid" | "opening" => {
            if kind == "roof" && el.get("extrusion").is_some_and(Value::is_object) {
                validate_roof_extrusion(
                    &format!("{}.extrusion", base_path),
                    sync_key,
                    &el["extrusion"],
                    to_mm,
                )?;
            } else {
                let bnd = el.get("boundary").and_then(Value::as_array).ok_or_else(|| {
                    CliError::validation(
                        "INVALID_GEOMETRY",
                        format!("{} '{}' requires a closed 'boundary' curve loop.", kind, sync_key),
                        "Add 'boundary': [ {type:'line', start:..., end:...}, ... ] forming a closed loop.",
                        Some(json!({ "path": format!("{}.boundary", base_path), "sync_key": sync_key })),
                    )
                })?;
                validate_curve_loop(&format!("{}.boundary", base_path), sync_key, bnd, to_mm)?;
            }
        }
        "property_line" => {
            let path = format!("{}.boundary", base_path);
            let bnd = el.get("boundary").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            let corners = if bnd.iter().any(Value::is_object) {
                validate_curve_loop(&path, sync_key, bnd, to_mm)?;
                let mut corners = 0;
                for (i, c) in bnd.iter().enumerate() {
                    let kind = c.get("type").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
                    let has = |key: &str| parse_pt3(c.get(key)).is_some();
                    corners += match kind.as_str() {
                        "line" => 1,
                        "arc" if has("start") && has("mid") && has("end") => 2,
                        _ => {
                            return Err(CliError::validation(
                                "INVALID_GEOMETRY",
                                format!("property_line '{}' accepts only lines and arcs, see {}[{}].", sync_key, path, i),
                                "Use {type:'line', start, end} or {type:'arc', start, mid, end}; replace a spline by points [x, y, z].",
                                Some(json!({ "path": format!("{}[{}]", path, i), "sync_key": sync_key })),
                            ))
                        }
                    };
                }
                // One curve cannot close a loop.
                if bnd.len() < 2 { 0 } else { corners }
            } else {
                bnd.iter().filter(|p| parse_pt3(Some(p)).is_some()).count()
            };
            if corners < 3 {
                return Err(CliError::validation(
                    "INVALID_GEOMETRY",
                    format!("property_line '{}' requires a 'boundary' with at least 3 points.", sync_key),
                    "Add 'boundary': [[x, y, z], ...] with the terrain height of every point.",
                    Some(json!({ "path": format!("{}.boundary", base_path), "sync_key": sync_key })),
                ));
            }
            validate_optional_positive_dim(&base_path, sync_key, el, "height")?;
        }
        "column" => {
            if parse_pt3(el.get("base_point")).is_none() {
                return Err(CliError::validation(
                    "INVALID_GEOMETRY",
                    format!("Column '{}' requires 'base_point' as [x, y, z].", sync_key),
                    "Set 'base_point': [x, y, z] in document units.",
                    Some(json!({ "path": format!("{}.base_point", base_path), "sync_key": sync_key })),
                ));
            }
        }
        "direct_shape" | "component_family" => {
            let has_ref = el.get("geometry_ref").and_then(Value::as_object).is_some();
            let has_mesh = el.get("mesh").and_then(Value::as_object).is_some();
            if !has_ref && !has_mesh {
                return Err(CliError::validation(
                    "INVALID_GEOMETRY",
                    format!("{} '{}' requires either 'geometry_ref' or 'mesh'.", kind, sync_key),
                    "Provide 'geometry_ref' ({format:'3dm'|'sat'|'obj', path:...}) or inline 'mesh' ({vertices, faces}).",
                    Some(json!({ "path": base_path, "sync_key": sync_key })),
                ));
            }
            if let Some(m) = el.get("mesh").and_then(Value::as_object) {
                let v_cnt = m.get("vertices").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                let f_cnt = m.get("faces").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                if v_cnt < 3 || f_cnt < 1 {
                    return Err(CliError::validation(
                        "INVALID_GEOMETRY",
                        format!("{} '{}' mesh requires >= 3 vertices and >= 1 face (got {} verts, {} faces).", kind, sync_key, v_cnt, f_cnt),
                        "Check mesh vertices[] and faces[] arrays.",
                        Some(json!({ "path": format!("{}.mesh", base_path), "sync_key": sync_key })),
                    ));
                }
            }
        }
        "pipe" | "duct" | "cable_tray" | "conduit" => {
            let c = el.get("curve").and_then(Value::as_object).ok_or_else(|| {
                CliError::validation(
                    "INVALID_GEOMETRY",
                    format!("MEP {} '{}' requires a 'curve' object.", kind, sync_key),
                    "Add 'curve': {type: 'line', start: [x,y,z], end: [x,y,z]}.",
                    Some(json!({ "path": format!("{}.curve", base_path), "sync_key": sync_key })),
                )
            })?;
            let min_mm = crate::defaults::geometry_defaults().short_segment_min_mm;
            validate_curve_min(&format!("{}.curve", base_path), sync_key, c, to_mm, min_mm)?;
            validate_optional_positive_dim(&base_path, sync_key, el, "diameter_mm")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "width_mm")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "height_mm")?;
            if let Some(val) = el.get("insulation_mm").filter(|v| !v.is_null()) {
                let ok = val.as_f64().map(|n| n.is_finite() && n >= 0.0).unwrap_or(false);
                if !ok {
                    return Err(CliError::validation(
                        "INVALID_GEOMETRY",
                        format!("MEP {} '{}' has invalid 'insulation_mm' (must be >= 0).", kind, sync_key),
                        "Specify a non-negative number for 'insulation_mm' in millimeters.",
                        Some(json!({ "path": format!("{}.insulation_mm", base_path), "sync_key": sync_key })),
                    ));
                }
            }
        }
        "stair" => {
            let runs = el.get("runs").and_then(Value::as_array);
            let has_runs = runs.is_some_and(|a| !a.is_empty());
            let start_pt = parse_pt3(el.get("start"));
            let end_pt = parse_pt3(el.get("end"));
            let has_len = el
                .get("length")
                .and_then(Value::as_f64)
                .is_some_and(|n| n.is_finite() && n > 0.0);
            if !has_runs && !(start_pt.is_some() && (end_pt.is_some() || has_len)) {
                return Err(CliError::validation(
                    "INVALID_GEOMETRY",
                    format!(
                        "Stair '{}' requires either non-empty 'runs' or shorthand 'start' + ('end' or 'length').",
                        sync_key
                    ),
                    "Provide 'runs': [{type:'straight', start:[x,y,z], end:[x,y,z]}] or shorthand 'start' and 'end' (or 'angle_deg' + 'length').",
                    Some(json!({ "path": base_path, "sync_key": sync_key })),
                ));
            }
            if let Some(runs_arr) = runs {
                for (ri, run) in runs_arr.iter().enumerate() {
                    let rpath = format!("{}.runs[{}]", base_path, ri);
                    let Some(robj) = run.as_object() else {
                        return Err(CliError::validation(
                            "INVALID_GEOMETRY",
                            format!("Stair '{}' run at {} must be a JSON object.", sync_key, rpath),
                            "Provide a straight run {type:'straight', start, end} or sketched run {type:'sketched', boundary}.",
                            Some(json!({ "path": rpath, "sync_key": sync_key })),
                        ));
                    };
                    let rtype = robj
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("straight")
                        .to_ascii_lowercase();
                    if rtype == "sketched" {
                        let bnd = robj.get("boundary").and_then(Value::as_array).ok_or_else(|| {
                            CliError::validation(
                                "INVALID_GEOMETRY",
                                format!("Sketched stair run '{}' at {} requires a closed 'boundary' curve loop.", sync_key, rpath),
                                "Add 'boundary': [ {type:'line', start:..., end:...}, ... ] forming a closed loop.",
                                Some(json!({ "path": format!("{}.boundary", rpath), "sync_key": sync_key })),
                            )
                        })?;
                        validate_curve_loop(&format!("{}.boundary", rpath), sync_key, bnd, to_mm)?;
                    } else {
                        let (Some(p0), Some(p1)) = (parse_pt3(robj.get("start")), parse_pt3(robj.get("end"))) else {
                            return Err(CliError::validation(
                                "INVALID_GEOMETRY",
                                format!("Straight stair run '{}' at {} requires 'start' and 'end' as [x, y, z].", sync_key, rpath),
                                "Provide numeric [x, y, z] arrays for 'start' and 'end'.",
                                Some(json!({ "path": rpath, "sync_key": sync_key })),
                            ));
                        };
                        let len_mm = ((p1[0] - p0[0]).hypot(p1[1] - p0[1])) * to_mm;
                        if len_mm < 1.0 {
                            return Err(CliError::validation(
                                "SHORT_CURVE",
                                format!("Stair '{}' run at {} has horizontal length {:.3} mm (< 1.0 mm minimum).", sync_key, rpath, len_mm),
                                "Increase horizontal distance between run 'start' and 'end'.",
                                Some(json!({ "path": rpath, "sync_key": sync_key, "length_mm": len_mm })),
                            ));
                        }
                    }
                    validate_optional_positive_dim(&rpath, sync_key, robj, "width")?;
                    validate_optional_positive_dim(&rpath, sync_key, robj, "riser_count")?;
                    validate_optional_positive_dim(&rpath, sync_key, robj, "tread_depth")?;
                }
            }
            if let (Some(p0), Some(p1)) = (start_pt, end_pt) {
                let len_mm = ((p1[0] - p0[0]).hypot(p1[1] - p0[1])) * to_mm;
                if len_mm < 1.0 {
                    return Err(CliError::validation(
                        "SHORT_CURVE",
                        format!("Stair '{}' shorthand start->end horizontal length is {:.3} mm (< 1.0 mm minimum).", sync_key, len_mm),
                        "Increase horizontal distance between 'start' and 'end'.",
                        Some(json!({ "path": base_path, "sync_key": sync_key, "length_mm": len_mm })),
                    ));
                }
            }
            if let Some(landings) = el.get("landings").and_then(Value::as_array) {
                for (li, landing) in landings.iter().enumerate() {
                    let lpath = format!("{}.landings[{}]", base_path, li);
                    let bnd = landing.get("boundary").and_then(Value::as_array).ok_or_else(|| {
                        CliError::validation(
                            "INVALID_GEOMETRY",
                            format!("Stair '{}' landing at {} requires a closed 'boundary' curve loop.", sync_key, lpath),
                            "Add 'boundary': [ {type:'line', start:..., end:...}, ... ] forming a closed loop.",
                            Some(json!({ "path": format!("{}.boundary", lpath), "sync_key": sync_key })),
                        )
                    })?;
                    validate_curve_loop(&format!("{}.boundary", lpath), sync_key, bnd, to_mm)?;
                }
            }
            validate_optional_positive_dim(&base_path, sync_key, el, "width")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "height")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "tread_depth")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "waist_thickness")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "riser_count")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "length")?;
        }
        "ramp" => {
            let has_curve = el.get("curve").and_then(Value::as_object).is_some();
            let has_boundary = el
                .get("boundary")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            let has_runs = el
                .get("runs")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            let has_shorthand = parse_pt3(el.get("start")).is_some()
                && (parse_pt3(el.get("end")).is_some()
                    || el
                        .get("length")
                        .and_then(Value::as_f64)
                        .is_some_and(|n| n.is_finite() && n > 0.0));
            if !has_curve && !has_boundary && !has_runs && !has_shorthand {
                return Err(CliError::validation(
                    "INVALID_GEOMETRY",
                    format!(
                        "Ramp '{}' requires 'curve', 'boundary', 'runs', or shorthand 'start' + ('end' or 'length').",
                        sync_key
                    ),
                    "Add 'curve': {type:'line', start:[x,y,z], end:[x,y,z]} or closed 'boundary' curve loop.",
                    Some(json!({ "path": base_path, "sync_key": sync_key })),
                ));
            }
            if let Some(c) = el.get("curve").and_then(Value::as_object) {
                validate_curve(&format!("{}.curve", base_path), sync_key, c, to_mm)?;
            }
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                validate_curve_loop(&format!("{}.boundary", base_path), sync_key, bnd, to_mm)?;
            }
            if let Some(sa) = el.get("slope_arrow").and_then(Value::as_object) {
                validate_curve(&format!("{}.slope_arrow", base_path), sync_key, sa, to_mm)?;
            }
            if let Some(runs_arr) = el.get("runs").and_then(Value::as_array) {
                for (ri, run) in runs_arr.iter().enumerate() {
                    let rpath = format!("{}.runs[{}]", base_path, ri);
                    if let Some(robj) = run.as_object() {
                        if let Some(bnd) = robj.get("boundary").and_then(Value::as_array) {
                            validate_curve_loop(&format!("{}.boundary", rpath), sync_key, bnd, to_mm)?;
                        } else if let (Some(p0), Some(p1)) =
                            (parse_pt3(robj.get("start")), parse_pt3(robj.get("end")))
                        {
                            let len_mm = ((p1[0] - p0[0]).hypot(p1[1] - p0[1])) * to_mm;
                            if len_mm < 1.0 {
                                return Err(CliError::validation(
                                    "SHORT_CURVE",
                                    format!("Ramp '{}' run at {} has horizontal length {:.3} mm (< 1.0 mm minimum).", sync_key, rpath, len_mm),
                                    "Increase horizontal distance between run 'start' and 'end'.",
                                    Some(json!({ "path": rpath, "sync_key": sync_key, "length_mm": len_mm })),
                                ));
                            }
                        }
                    }
                }
            }
            if let Some(landings) = el.get("landings").and_then(Value::as_array) {
                for (li, landing) in landings.iter().enumerate() {
                    let lpath = format!("{}.landings[{}]", base_path, li);
                    if let Some(bnd) = landing.get("boundary").and_then(Value::as_array) {
                        validate_curve_loop(&format!("{}.boundary", lpath), sync_key, bnd, to_mm)?;
                    }
                }
            }
            validate_optional_positive_dim(&base_path, sync_key, el, "width")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "thickness")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "height")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "slope")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "length")?;
        }
        "railing" => {
            let path_arr = el.get("path").and_then(Value::as_array);
            let has_path = path_arr.is_some_and(|a| !a.is_empty());
            let has_host = el
                .get("host_sync_key")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            if !has_path && !has_host {
                return Err(CliError::validation(
                    "INVALID_GEOMETRY",
                    format!(
                        "Railing '{}' requires either non-empty 'path' curves or 'host_sync_key'.",
                        sync_key
                    ),
                    "Add 'path': [ {type:'line', start:[x,y,z], end:[x,y,z]} ] or set 'host_sync_key' to a stair or ramp.",
                    Some(json!({ "path": base_path, "sync_key": sync_key })),
                ));
            }
            if let Some(segs) = path_arr {
                for (si, seg) in segs.iter().enumerate() {
                    let spath = format!("{}.path[{}]", base_path, si);
                    let c = seg.as_object().ok_or_else(|| {
                        CliError::validation(
                            "INVALID_GEOMETRY",
                            format!("Railing '{}' path segment at {} must be a curve object.", sync_key, spath),
                            "Expected {type:'line'|'arc'|'nurbs', ...}.",
                            Some(json!({ "path": spath, "sync_key": sync_key })),
                        )
                    })?;
                    validate_curve(&spath, sync_key, c, to_mm)?;
                }
            }
            validate_optional_positive_dim(&base_path, sync_key, el, "height")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "thickness_mm")?;
        }
        "mep_equipment" => {
            if parse_pt3(el.get("location")).is_none() {
                return Err(CliError::validation(
                    "INVALID_GEOMETRY",
                    format!("MEP equipment '{}' requires 'location' as [x, y, z].", sync_key),
                    "Set 'location': [x, y, z] in document units.",
                    Some(json!({ "path": format!("{}.location", base_path), "sync_key": sync_key })),
                ));
            }
            validate_optional_positive_dim(&base_path, sync_key, el, "width_mm")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "depth_mm")?;
            validate_optional_positive_dim(&base_path, sync_key, el, "height_mm")?;
        }
        _ => {}
    }
    Ok(())
}

fn cell_address(v: &Value) -> Option<(u64, u64)> {
    Some((v.get("column")?.as_u64()?, v.get("row")?.as_u64()?))
}

/// `wall.curtain`: cell sizes must fill the wall, or the doors in it would get other sizes than the IR says.
fn validate_curtain(base_path: &str, sync_key: &str, el: &Map<String, Value>, cw: &Value, to_mm: f64) -> Result<(), CliError> {
    let fail = |at: &str, msg: String, hint: &str| {
        Err(CliError::validation(
            "INVALID_CURTAIN_GRID",
            format!("Curtain wall '{}': {}", sync_key, msg),
            hint,
            Some(json!({ "path": format!("{}.curtain{}", base_path, at), "sync_key": sync_key })),
        ))
    };
    let line_length = el.get("curve").filter(|c| c.get("type").and_then(Value::as_str).unwrap_or("line") == "line").and_then(|c| {
        let (a, b) = (parse_pt3(c.get("start"))?, parse_pt3(c.get("end"))?);
        Some((b[0] - a[0]).hypot(b[1] - a[1]))
    });
    // With a top level, Revit takes the height from the levels.
    let height = if el.get("top_level").is_some_and(|v| !v.is_null()) { None } else { el.get("height").and_then(Value::as_f64) };
    let mut counts = [1usize; 2];
    for (i, (axis, total)) in [("columns", line_length), ("rows", height)].into_iter().enumerate() {
        let Some(raw) = cw.get(axis).filter(|v| !v.is_null()) else { continue };
        let sizes: Option<Vec<f64>> = raw.as_array().map(|a| a.iter().map(|v| v.as_f64().unwrap_or(f64::NAN)).collect());
        let Some(sizes) = sizes.filter(|s| s.iter().all(|x| x.is_finite() && *x * to_mm > 1.0)) else {
            return fail(&format!(".{axis}"), format!("'{axis}' must be a list of positive cell sizes."), "Give each cell size between grid line axes, in document units.");
        };
        if sizes.is_empty() {
            continue;
        }
        counts[i] = sizes.len();
        if let Some(total) = total {
            let sum: f64 = sizes.iter().sum();
            if ((sum - total) * to_mm).abs() > 1.0 {
                return fail(
                    &format!(".{axis}"),
                    format!("'{axis}' add up to {sum:.3}, but the wall is {total:.3}."),
                    "Cell sizes run between grid line axes and the outer edges of the wall; they must add up to its length or height.",
                );
            }
        }
    }
    for key in ["panels", "remove_mullions"] {
        for (i, item) in cw.get(key).and_then(Value::as_array).into_iter().flatten().enumerate() {
            let inside = cell_address(item).is_some_and(|(c, r)| (c as usize) < counts[0] && (r as usize) < counts[1]);
            let side_ok = key == "panels"
                || item.get("side").and_then(Value::as_str).is_some_and(|s| ["bottom", "top", "left", "right"].contains(&s));
            if !inside || !side_ok {
                return fail(
                    &format!(".{key}[{i}]"),
                    format!("'{key}[{i}]' names no cell or side of this wall."),
                    "Use column and row from 0, and for remove_mullions a side: bottom, top, left or right.",
                );
            }
        }
    }
    for key in ["mullion_parameters", "panel_parameters"] {
        if let Some(raw) = cw.get(key).filter(|v| !v.is_null()) {
            if !raw.is_object() {
                return fail(
                    &format!(".{key}"),
                    format!("'{key}' must be a JSON object."),
                    "Provide a map of parameter names to values, using the same value forms as element 'parameters'.",
                );
            }
        }
    }
    if let Some(raw) = cw.get("panel_parameters_by_type").filter(|v| !v.is_null()) {
        let Some(by_type) = raw.as_object() else {
            return fail(
                ".panel_parameters_by_type",
                "'panel_parameters_by_type' must be a JSON object keyed by panel type name.".to_string(),
                "Provide {\"<panel type>\": {\"<param>\": <value>}} using the same value forms as element 'parameters'.",
            );
        };
        for (ptype, pmap) in by_type {
            if !pmap.is_null() && !pmap.is_object() {
                return fail(
                    &format!(".panel_parameters_by_type.{ptype}"),
                    format!("'panel_parameters_by_type.{ptype}' must be a JSON object."),
                    "Provide a map of parameter names to values for each panel type.",
                );
            }
        }
    }
    Ok(())
}

fn parse_pt3(val: Option<&Value>) -> Option<[f64; 3]> {
    let arr = val?.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?, arr[2].as_f64()?])
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn curve_endpoints(c: &Map<String, Value>) -> Option<([f64; 3], [f64; 3])> {
    let ct = c.get("type").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
    match ct.as_str() {
        "line" | "arc" => Some((parse_pt3(c.get("start"))?, parse_pt3(c.get("end"))?)),
        "nurbs" => {
            let pts = c.get("control_points")?.as_array()?;
            if pts.len() < 2 {
                return None;
            }
            Some((parse_pt3(pts.first())?, parse_pt3(pts.last())?))
        }
        _ => None,
    }
}

fn validate_optional_positive_dim(
    base_path: &str,
    sync_key: &str,
    el: &Map<String, Value>,
    field: &str,
) -> Result<(), CliError> {
    if let Some(val) = el.get(field).filter(|v| !v.is_null()) {
        let ok = val.as_f64().map(|n| n.is_finite() && n > 0.0).unwrap_or(false);
        if !ok {
            return Err(CliError::validation(
                "INVALID_GEOMETRY",
                format!("Element '{}' has non-positive or invalid '{}' value.", sync_key, field),
                format!("Provide a strictly positive number (> 0) for '{}'.", field),
                Some(json!({ "path": format!("{}.{}", base_path, field), "sync_key": sync_key })),
            ));
        }
    }
    Ok(())
}

fn validate_curve(path: &str, sync_key: &str, c: &Map<String, Value>, to_mm: f64) -> Result<(), CliError> {
    validate_curve_min(path, sync_key, c, to_mm, 1.0)
}

fn validate_curve_min(
    path: &str,
    sync_key: &str,
    c: &Map<String, Value>,
    to_mm: f64,
    min_mm: f64,
) -> Result<(), CliError> {
    let ct = c.get("type").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
    if ct == "line" {
        let p0 = parse_pt3(c.get("start")).ok_or_else(|| {
            CliError::validation("INVALID_GEOMETRY", format!("Line curve at {} has invalid 'start'.", path), "Provide [x, y, z] numeric array.", Some(json!({ "path": path, "sync_key": sync_key })))
        })?;
        let p1 = parse_pt3(c.get("end")).ok_or_else(|| {
            CliError::validation("INVALID_GEOMETRY", format!("Line curve at {} has invalid 'end'.", path), "Provide [x, y, z] numeric array.", Some(json!({ "path": path, "sync_key": sync_key })))
        })?;
        let len_mm = dist3(p0, p1) * to_mm;
        if len_mm < min_mm {
            return Err(CliError::validation(
                "SHORT_CURVE",
                format!("Element '{}' line segment at {} is {:.3} mm (< {:.1} mm minimum).", sync_key, path, len_mm, min_mm),
                format!("Remove degenerate segments or increase curve length to >= {:.1} mm before applying to Revit.", min_mm),
                Some(json!({ "path": path, "sync_key": sync_key, "length_mm": (len_mm * 1000.0).round() / 1000.0, "min_mm": min_mm })),
            ));
        }
    }
    Ok(())
}

fn validate_curve_loop(path: &str, sync_key: &str, segs: &[Value], to_mm: f64) -> Result<(), CliError> {
    if segs.is_empty() {
        return Err(CliError::validation(
            "UNCLOSED_LOOP",
            format!("Element '{}' has an empty curve loop at {}.", sync_key, path),
            "Provide at least 1 closed curve or >= 3 connected line/arc segments.",
            Some(json!({ "path": path, "sync_key": sync_key })),
        ));
    }
    let mut endpoints = Vec::with_capacity(segs.len());
    for (i, seg) in segs.iter().enumerate() {
        let c = seg.as_object().ok_or_else(|| {
            CliError::validation("INVALID_GEOMETRY", format!("Curve segment {}[{}] must be an object.", path, i), "Expected {type:'line'|'arc'|'nurbs', ...}.", Some(json!({ "path": format!("{}[{}]", path, i), "sync_key": sync_key })))
        })?;
        validate_curve(&format!("{}[{}]", path, i), sync_key, c, to_mm)?;
        if let Some(ep) = curve_endpoints(c) {
            endpoints.push(ep);
        }
    }
    if endpoints.len() == segs.len() && endpoints.len() >= 2 {
        for i in 0..endpoints.len() {
            let next = (i + 1) % endpoints.len();
            let gap_mm = dist3(endpoints[i].1, endpoints[next].0) * to_mm;
            if gap_mm > 5.0 {
                return Err(CliError::validation(
                    "UNCLOSED_LOOP",
                    format!(
                        "Element '{}' curve loop at {} has a {:.1} mm open gap between segment {} end and segment {} start.",
                        sync_key, path, gap_mm, i, next
                    ),
                    "Connect consecutive curve endpoints head-to-tail within 1.5 mm to form a watertight Revit CurveLoop.",
                    Some(json!({
                        "path": path,
                        "sync_key": sync_key,
                        "segment_a": i,
                        "segment_b": next,
                        "gap_mm": (gap_mm * 10.0).round() / 10.0
                    })),
                ));
            }
        }
    }
    Ok(())
}

fn validate_roof_extrusion(
    path: &str,
    sync_key: &str,
    ext: &Value,
    to_mm: f64,
) -> Result<(), CliError> {
    let obj = ext.as_object().ok_or_else(|| {
        CliError::validation(
            "INVALID_GEOMETRY",
            format!("Roof '{}' 'extrusion' must be an object.", sync_key),
            "Provide { origin, normal, extrusion_start, extrusion_end, profile: [...] }.",
            Some(json!({ "path": path, "sync_key": sync_key })),
        )
    })?;
    if parse_pt3(obj.get("origin")).is_none() {
        return Err(CliError::validation(
            "INVALID_GEOMETRY",
            format!("Roof '{}' extrusion at {} requires a 3D 'origin' point.", sync_key, path),
            "Provide 'origin': [x, y, z].",
            Some(json!({ "path": format!("{}.origin", path), "sync_key": sync_key })),
        ));
    }
    let Some(normal) = parse_pt3(obj.get("normal")) else {
        return Err(CliError::validation(
            "INVALID_GEOMETRY",
            format!("Roof '{}' extrusion at {} requires a 3D 'normal' vector.", sync_key, path),
            "Provide unit 'normal': [nx, ny, nz].",
            Some(json!({ "path": format!("{}.normal", path), "sync_key": sync_key })),
        ));
    };
    let nlen = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    if !nlen.is_finite() || nlen < 1e-6 {
        return Err(CliError::validation(
            "INVALID_GEOMETRY",
            format!("Roof '{}' extrusion at {} has a zero-length 'normal'.", sync_key, path),
            "Provide a non-zero unit extrusion direction vector.",
            Some(json!({ "path": format!("{}.normal", path), "sync_key": sync_key })),
        ));
    }
    let start = obj
        .get("extrusion_start")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| {
            CliError::validation(
                "INVALID_GEOMETRY",
                format!("Roof '{}' extrusion at {} requires numeric 'extrusion_start'.", sync_key, path),
                "Provide numeric 'extrusion_start' in document units.",
                Some(json!({ "path": format!("{}.extrusion_start", path), "sync_key": sync_key })),
            )
        })?;
    let end = obj
        .get("extrusion_end")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| {
            CliError::validation(
                "INVALID_GEOMETRY",
                format!("Roof '{}' extrusion at {} requires numeric 'extrusion_end'.", sync_key, path),
                "Provide numeric 'extrusion_end' in document units.",
                Some(json!({ "path": format!("{}.extrusion_end", path), "sync_key": sync_key })),
            )
        })?;
    if (end - start).abs() * to_mm < 1.0 {
        return Err(CliError::validation(
            "INVALID_GEOMETRY",
            format!(
                "Roof '{}' extrusion at {} has near-zero depth ({:.3} mm).",
                sync_key,
                path,
                (end - start).abs() * to_mm
            ),
            "Ensure |extrusion_end - extrusion_start| >= 1.0 mm.",
            Some(json!({ "path": path, "sync_key": sync_key })),
        ));
    }
    let segs = obj
        .get("profile")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            CliError::validation(
                "INVALID_GEOMETRY",
                format!("Roof '{}' extrusion at {} requires a non-empty 'profile' curve array.", sync_key, path),
                "Provide 'profile': [ {type:'line'|'arc', ...}, ... ].",
                Some(json!({ "path": format!("{}.profile", path), "sync_key": sync_key })),
            )
        })?;
    let mut endpoints = Vec::with_capacity(segs.len());
    for (i, seg) in segs.iter().enumerate() {
        let c = seg.as_object().ok_or_else(|| {
            CliError::validation(
                "INVALID_GEOMETRY",
                format!("Extrusion profile curve {}.profile[{}] must be an object.", path, i),
                "Expected {type:'line'|'arc'|'nurbs', ...}.",
                Some(json!({ "path": format!("{}.profile[{}]", path, i), "sync_key": sync_key })),
            )
        })?;
        validate_curve(&format!("{}.profile[{}]", path, i), sync_key, c, to_mm)?;
        if let Some(ep) = curve_endpoints(c) {
            endpoints.push(ep);
        }
    }
    if endpoints.len() == segs.len() && endpoints.len() >= 2 {
        for i in 0..(endpoints.len() - 1) {
            let gap_mm = dist3(endpoints[i].1, endpoints[i + 1].0) * to_mm;
            if gap_mm > 5.0 {
                return Err(CliError::validation(
                    "INVALID_GEOMETRY",
                    format!(
                        "Roof '{}' extrusion profile at {}.profile has a {:.1} mm gap between segment {} and segment {}.",
                        sync_key, path, gap_mm, i, i + 1
                    ),
                    "Connect consecutive extrusion profile curves head-to-tail within 5 mm.",
                    Some(json!({
                        "path": format!("{}.profile", path),
                        "sync_key": sync_key,
                        "segment_a": i,
                        "segment_b": i + 1,
                        "gap_mm": (gap_mm * 10.0).round() / 10.0
                    })),
                ));
            }
        }
    }
    Ok(())
}

fn sha256_hex(input: &str) -> String {
    sha256_hex_bytes(input.as_bytes())
}

/// Canonical 16-char geometry ETag for an entire Scene/BIM IR document.
///
/// Covers `units`, `system_types`, `family_definitions`, `materials`, and every element's
/// canonical `geometry_hash` (so edits to `base_offset`, `top_offset`, `profile`, `geometry_ref`,
/// `mirrored`, etc. always invalidate cached scenes — while volatile keys like `revit`,
/// `annotations`, `content_hash`, and non-geometric `parameters` do not).
/// For parametric `family_instance` / `component_family` elements, `parameters` are also included
/// because v0.3 family parameters drive solid/void dimensions.
pub fn compute_document_geom_etag(ir_doc: &Value) -> String {
    let mut canon = String::with_capacity(1024);
    canon.push('{');
    for (idx, top_key) in ["units", "system_types", "family_definitions", "materials"]
        .iter()
        .enumerate()
    {
        if idx > 0 {
            canon.push(',');
        }
        write_json_str(top_key, &mut canon);
        canon.push(':');
        if let Some(v) = ir_doc.get(*top_key) {
            write_canonical_value(v, &mut canon);
        } else {
            canon.push_str("null");
        }
    }
    canon.push_str(",\"elements\":[");
    if let Some(els) = ir_doc.get("elements").and_then(Value::as_array) {
        for (i, el) in els.iter().enumerate() {
            if i > 0 {
                canon.push(',');
            }
            if let Some(obj) = el.as_object() {
                let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
                let is_parametric_family = matches!(
                    kind,
                    "family_instance" | "component_family" | "door" | "window"
                );
                let excluded = if is_parametric_family {
                    EXCLUDED_HASH_KEYS
                } else {
                    EXCLUDED_GEOM_HASH_KEYS
                };
                if is_parametric_family {
                    write_canonical_map(obj, &mut canon, excluded);
                } else {
                    write_canonical_geom_map(obj, &mut canon, excluded);
                }
            } else {
                write_canonical_value(el, &mut canon);
            }
        }
    }
    canon.push_str("]}");
    sha256_hex(&canon)[..16].to_string()
}

/// Computes canonical SHA-256 matching ElementTracker.cs and schema/unix-contract.md.
pub fn compute_canonical_hash(element: &Map<String, Value>) -> String {
    let mut out = String::with_capacity(512);
    write_canonical_map(element, &mut out, EXCLUDED_HASH_KEYS);
    sha256_hex(&out)
}

/// Computes split canonical hashes matching ElementTracker.ComputeHashes in revit-daemon/ElementTracker.cs:
/// - `full_hash` (64-char hex): all non-excluded fields (excluding annotations)
/// - `geometry_hash` (32-char hex): geometry/structural/type fields (excluding parameters and annotations)
/// - `meta_hash` (32-char hex): parameters + annotations[].write_parameters in order
/// - `encoded`: "v2:<full64>:<geom32>:<meta32>"
#[allow(dead_code)]
pub fn compute_split_hashes(element: &Map<String, Value>) -> SplitHashes {
    let full_hash = compute_canonical_hash(element);

    let mut geom_out = String::with_capacity(512);
    write_canonical_geom_map(element, &mut geom_out, EXCLUDED_GEOM_HASH_KEYS);
    let geometry_hash = sha256_hex(&geom_out)[..32].to_string();

    let params = element
        .get("parameters")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let mut write_params = Vec::new();
    if let Some(anns) = element.get("annotations").and_then(Value::as_array) {
        for ann in anns {
            if let Some(wp) = ann
                .as_object()
                .and_then(|o| o.get("write_parameters"))
                .and_then(Value::as_object)
                .filter(|wp| !wp.is_empty())
            {
                write_params.push(Value::Object(wp.clone()));
            }
        }
    }

    let mut meta_map = Map::new();
    meta_map.insert("parameters".to_string(), Value::Object(params));
    meta_map.insert("write_parameters".to_string(), Value::Array(write_params));
    if let Some(cw) = element.get("curtain").and_then(Value::as_object) {
        if let Some(mp) = cw
            .get("mullion_parameters")
            .and_then(Value::as_object)
            .filter(|m| !m.is_empty())
        {
            meta_map.insert(
                "curtain_mullion_parameters".to_string(),
                Value::Object(mp.clone()),
            );
        }
        if let Some(pp) = cw
            .get("panel_parameters")
            .and_then(Value::as_object)
            .filter(|m| !m.is_empty())
        {
            meta_map.insert(
                "curtain_panel_parameters".to_string(),
                Value::Object(pp.clone()),
            );
        }
        if let Some(pbt) = cw
            .get("panel_parameters_by_type")
            .and_then(Value::as_object)
            .filter(|m| !m.is_empty())
        {
            meta_map.insert(
                "curtain_panel_parameters_by_type".to_string(),
                Value::Object(pbt.clone()),
            );
        }
    }

    let mut meta_out = String::with_capacity(256);
    write_canonical_map(&meta_map, &mut meta_out, &[]);
    let meta_hash = sha256_hex(&meta_out)[..32].to_string();

    let encoded = format!("v2:{}:{}:{}", full_hash, geometry_hash, meta_hash);
    SplitHashes {
        full_hash,
        geometry_hash,
        meta_hash,
        encoded,
    }
}

const EXCLUDED_CURTAIN_GEOM_KEYS: &[&str] = &[
    "mullion_parameters",
    "panel_parameters",
    "panel_parameters_by_type",
];

fn write_canonical_geom_map(map: &Map<String, Value>, out: &mut String, excluded_keys: &[&str]) {
    out.push('{');
    let mut keys: Vec<&String> = map
        .keys()
        .filter(|k| !excluded_keys.contains(&k.as_str()))
        .filter(|k| {
            if k.as_str() == "curtain" {
                if let Some(cw) = map[*k].as_object() {
                    return cw
                        .keys()
                        .any(|ck| !EXCLUDED_CURTAIN_GEOM_KEYS.contains(&ck.as_str()));
                }
            }
            true
        })
        .collect();
    keys.sort();

    for (i, k) in keys.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_json_str(k, out);
        out.push(':');
        if k.as_str() == "curtain" {
            if let Some(cw) = map[*k].as_object() {
                write_canonical_map(cw, out, EXCLUDED_CURTAIN_GEOM_KEYS);
                continue;
            }
        }
        write_canonical_value(&map[*k], out);
    }
    out.push('}');
}

fn write_canonical_map(map: &Map<String, Value>, out: &mut String, excluded_keys: &[&str]) {
    out.push('{');
    let mut keys: Vec<&String> = map
        .keys()
        .filter(|k| !excluded_keys.contains(&k.as_str()))
        .collect();
    keys.sort();

    for (i, k) in keys.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_json_str(k, out);
        out.push(':');
        write_canonical_value(&map[*k], out);
    }
    out.push('}');
}

fn write_canonical_value(val: &Value, out: &mut String) {
    match val {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::String(s) => write_json_str(s, out),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else if let Some(f) = n.as_f64() {
                let mut rounded = (f * 10000.0).round() / 10000.0;
                if rounded == 0.0 {
                    rounded = 0.0;
                }
                if (rounded - rounded.trunc()).abs() < 1e-9 && rounded.abs() < 1e15 {
                    out.push_str(&(rounded.trunc() as i64).to_string());
                } else {
                    let s = format!("{:.4}", rounded);
                    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
                    out.push_str(trimmed);
                }
            }
        }
        Value::Array(arr) => {
            out.push('[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical_value(item, out);
            }
            out.push(']');
        }
        Value::Object(m) => write_canonical_map(m, out, &[]),
    }
}

fn write_json_str(s: &str, out: &mut String) {
    let encoded = serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string());
    out.push_str(&encoded);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_hash_ignores_volatile_fields_and_key_order() {
        let a = json!({
            "sync_key": "wall/1",
            "kind": "wall",
            "height": 3600.0,
            "layer": "A-WALL",
            "revit": { "element_id": 123 }
        });
        let b = json!({
            "kind": "wall",
            "height": 3600,
            "sync_key": "wall/1",
            "annotations": [{ "filter": "struct", "domain": "structural", "status": "ok" }]
        });
        assert_eq!(
            compute_canonical_hash(a.as_object().unwrap()),
            compute_canonical_hash(b.as_object().unwrap())
        );
    }

    #[test]
    fn validates_duplicate_sync_keys() {
        let mut bad = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "elevation": 0 },
                { "sync_key": "level/L1", "kind": "level", "elevation": 3000 }
            ]
        });
        assert!(validate_and_enrich_ir(&mut bad).is_err());
    }

    #[test]
    fn preflight_checks_curtain_grid_and_cells() {
        let check = |curtain: Value, cell: Value| {
            let mut ir = json!({
                "schema_version": "0.3",
                "units": "mm",
                "elements": [
                    { "sync_key": "wall/cw", "kind": "wall", "level": "Level 1", "height": 2800, "curtain": curtain,
                      "curve": { "type": "line", "start": [0, 0, 0], "end": [2400, 1800, 0] } },
                    { "sync_key": "door/a", "kind": "family_instance", "host_sync_key": "wall/cw", "cell": cell, "location": [0, 0, 0] }
                ]
            });
            validate_and_enrich_ir(&mut ir).map(|_| ()).map_err(|e| e.code.clone())
        };
        let good = json!({ "columns": [800, 1000, 1200], "rows": [2150, 650],
            "remove_mullions": [{ "column": 1, "row": 0, "side": "bottom" }],
            "mullion_parameters": { "RUS_Name": "Mullion", "Test_Len": { "value": 50, "unit": "mm" } },
            "panel_parameters": { "RUS_Name": "Glazing", "bip:ALL_MODEL_MARK": "P-1" },
            "panel_parameters_by_type": { "Solid": { "RUS_Name": "Spandrel" } } });
        let cell = json!({ "column": 1, "row": 0 });
        assert!(check(good.clone(), cell.clone()).is_ok());
        assert_eq!(check(good, json!({ "column": -1, "row": 0 })).unwrap_err(), "INVALID_CURTAIN_CELL");
        for bad in [
            json!({ "columns": [800, 1000] }),
            json!({ "rows": [2150, 600] }),
            json!({ "columns": [3000, 0] }),
            json!({ "columns": [1500, 1500], "panels": [{ "column": 2, "row": 0, "type": "x" }] }),
            json!({ "remove_mullions": [{ "column": 0, "row": 0, "side": "sill" }] }),
            json!({ "columns": [3000], "rows": [2800], "mullion_parameters": ["bad"] }),
            json!({ "columns": [3000], "rows": [2800], "panel_parameters": "bad" }),
            json!({ "columns": [3000], "rows": [2800], "panel_parameters_by_type": "bad" }),
            json!({ "columns": [3000], "rows": [2800], "panel_parameters_by_type": { "Solid": "bad" } }),
        ] {
            assert_eq!(check(bad.clone(), cell.clone()).unwrap_err(), "INVALID_CURTAIN_GRID", "{bad}");
        }
    }

    #[test]
    fn split_hashes_isolate_curtain_part_parameters_from_geometry() {
        let base = json!({
            "sync_key": "wall/cw_01",
            "kind": "wall",
            "level": "L1",
            "height": 2800,
            "curve": { "type": "line", "start": [0, 0, 0], "end": [3000, 0, 0] },
            "curtain": { "columns": [1500, 1500], "rows": [2800] },
            "parameters": { "Mark": "CW-1" }
        });
        let h0 = compute_split_hashes(base.as_object().unwrap());

        let mut with_parts = base.clone();
        with_parts["curtain"]["mullion_parameters"] = json!({ "RUS_Name": "Mullion" });
        with_parts["curtain"]["panel_parameters"] = json!({ "RUS_Name": "Panel" });
        let h1 = compute_split_hashes(with_parts.as_object().unwrap());
        assert_eq!(h1.geometry_hash, h0.geometry_hash);
        assert_ne!(h1.meta_hash, h0.meta_hash);
        assert_ne!(h1.full_hash, h0.full_hash);

        let mut changed_parts = with_parts.clone();
        changed_parts["curtain"]["mullion_parameters"]["RUS_Name"] = json!("Mullion-2");
        let h2 = compute_split_hashes(changed_parts.as_object().unwrap());
        assert_eq!(h2.geometry_hash, h0.geometry_hash);
        assert_ne!(h2.meta_hash, h1.meta_hash);
        assert_ne!(h2.full_hash, h1.full_hash);

        let mut with_by_type = changed_parts.clone();
        with_by_type["curtain"]["panel_parameters_by_type"] =
            json!({ "Solid": { "RUS_Name": "Spandrel" } });
        let h3 = compute_split_hashes(with_by_type.as_object().unwrap());
        assert_eq!(h3.geometry_hash, h0.geometry_hash);
        assert_ne!(h3.meta_hash, h2.meta_hash);
        assert_ne!(h3.full_hash, h2.full_hash);
    }

    #[test]
    fn preflight_catches_short_curve_and_unclosed_loop() {
        let mut short = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "wall/tiny",
                "kind": "wall",
                "level": "Level 1",
                "curve": { "type": "line", "start": [0, 0, 0], "end": [0.3, 0, 0] }
            }]
        });
        let err = validate_and_enrich_ir(&mut short).expect_err("should catch SHORT_CURVE");
        assert_eq!(err.code, "SHORT_CURVE");
        assert!(err.hint.is_some());

        let mut open = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "slab/open",
                "kind": "floor",
                "level": "Level 1",
                "boundary": [
                    { "type": "line", "start": [0, 0, 0], "end": [5000, 0, 0] },
                    { "type": "line", "start": [5000, 0, 0], "end": [5000, 4000, 0] },
                    { "type": "line", "start": [5000, 4000, 0], "end": [0, 3800, 0] }
                ]
            }]
        });
        let err2 = validate_and_enrich_ir(&mut open).expect_err("should catch UNCLOSED_LOOP");
        assert_eq!(err2.code, "UNCLOSED_LOOP");
        assert!(err2.context.as_ref().unwrap()["gap_mm"].as_f64().unwrap() > 100.0);
    }

    #[test]
    fn canonical_hash_matches_cross_language_golden_vector() {
        // Golden vector mirrored verbatim in tests/validate_schema.py and aligned with ElementTracker.cs.
        let golden = json!({
            "sync_key": "wall/golden_01",
            "kind": "wall",
            "name": "Стена наружная 200мм",
            "height": 3600.0,
            "base_offset": -0.0,
            "top_offset": -0.00001,
            "curve": {
                "type": "line",
                "start": [0.0, 1.00005, 0.0],
                "end": [6000.0, -1.00005, 0.0]
            },
            "parameters": {
                "Mark": "W-01",
                "МССК": "01.02.03"
            },
            "layer": "A-WALL-IGNORED",
            "revit": { "element_id": 99999 },
            "extensions": { "custom": true },
            "annotations": [
                {
                    "filter": "bimmux-struct",
                    "domain": "structural",
                    "status": "warn",
                    "color_rgb": [255, 165, 0],
                    "write_parameters": { "Comments": "Проверка прогиба: 1.0001" }
                }
            ]
        });

        let split = compute_split_hashes(golden.as_object().unwrap());
        assert_eq!(
            split.full_hash,
            "334d9c823dd1c09915414176bc1a852be3a7e4447b5562d9df83a5f674f47175"
        );
        assert_eq!(split.geometry_hash, "81895b3d457a288557f397eee696aa43");
        assert_eq!(split.meta_hash, "c5fd4693c37d223fd7075cb9287eb4a4");
        assert_eq!(
            split.encoded,
            "v2:334d9c823dd1c09915414176bc1a852be3a7e4447b5562d9df83a5f674f47175:81895b3d457a288557f397eee696aa43:c5fd4693c37d223fd7075cb9287eb4a4"
        );

        // Equivalent pre-normalized values (integer 3600, 0, rounded 1.0001 / -1.0001) must match identically.
        let normalized_equiv = json!({
            "kind": "wall",
            "sync_key": "wall/golden_01",
            "name": "Стена наружная 200мм",
            "height": 3600,
            "base_offset": 0,
            "top_offset": 0,
            "curve": {
                "end": [6000, -1.0001, 0],
                "start": [0, 1.0001, 0],
                "type": "line"
            },
            "parameters": {
                "МССК": "01.02.03",
                "Mark": "W-01"
            }
        });
        let equiv_split = compute_split_hashes(normalized_equiv.as_object().unwrap());
        assert_eq!(equiv_split.full_hash, split.full_hash);
        assert_eq!(equiv_split.geometry_hash, split.geometry_hash);
        // annotations[].write_parameters changed -> meta_hash differs while geometry_hash stays stable!
        assert_ne!(equiv_split.meta_hash, split.meta_hash);
    }

    #[test]
    fn split_hashes_isolate_geometry_from_params_and_annotation_write_params() {
        let base = json!({
            "sync_key": "slab/L02",
            "kind": "floor",
            "level": "L02",
            "boundary": [
                { "type": "line", "start": [0, 0, 0], "end": [5000, 0, 0] },
                { "type": "line", "start": [5000, 0, 0], "end": [5000, 4000, 0] },
                { "type": "line", "start": [5000, 4000, 0], "end": [0, 4000, 0] },
                { "type": "line", "start": [0, 4000, 0], "end": [0, 0, 0] }
            ],
            "parameters": { "Mark": "S-01" }
        });
        let h_base = compute_split_hashes(base.as_object().unwrap());

        // Adding annotation without write_parameters leaves all hashes unchanged.
        let mut with_info_ann = base.clone();
        with_info_ann["annotations"] = json!([{
            "filter": "bimmux-insolation",
            "domain": "insolation",
            "status": "ok",
            "color_rgb": [0, 200, 0]
        }]);
        let h_info = compute_split_hashes(with_info_ann.as_object().unwrap());
        assert_eq!(h_info, h_base);

        // Adding write_parameters changes meta_hash only; geometry_hash and full_hash remain unchanged.
        let mut with_wp = base.clone();
        with_wp["annotations"] = json!([{
            "filter": "bimmux-agr",
            "domain": "agr",
            "status": "ok",
            "write_parameters": { "Comments": "АГР ОК" }
        }]);
        let h_wp = compute_split_hashes(with_wp.as_object().unwrap());
        assert_eq!(h_wp.geometry_hash, h_base.geometry_hash);
        assert_eq!(h_wp.full_hash, h_base.full_hash);
        assert_ne!(h_wp.meta_hash, h_base.meta_hash);

        // Changing parameters changes meta_hash and full_hash, keeping geometry_hash stable.
        let mut with_param = base.clone();
        with_param["parameters"]["Mark"] = json!("S-02");
        let h_param = compute_split_hashes(with_param.as_object().unwrap());
        assert_eq!(h_param.geometry_hash, h_base.geometry_hash);
        assert_ne!(h_param.meta_hash, h_base.meta_hash);
        assert_ne!(h_param.full_hash, h_base.full_hash);

        // Changing geometry changes geometry_hash and full_hash, keeping meta_hash stable.
        let mut with_geom = base.clone();
        with_geom["boundary"][0]["end"] = json!([6000, 0, 0]);
        let h_geom = compute_split_hashes(with_geom.as_object().unwrap());
        assert_ne!(h_geom.geometry_hash, h_base.geometry_hash);
        assert_eq!(h_geom.meta_hash, h_base.meta_hash);
        assert_ne!(h_geom.full_hash, h_base.full_hash);
    }

    #[test]
    fn ndjson_roundtrip_validation_and_content_hash_enrichment() {
        let original = json!({
            "schema_version": "0.1",
            "units": "mm",
            "coord_system": { "origin": "project_base" },
            "source": { "id": "test:ndjson", "tool": "unit-test" },
            "diagnostics": [{ "filter": "precheck", "level": "info", "message": "ok" }],
            "extensions": { "custom_meta": 42 },
            "elements": [
                {
                    "sync_key": "level/L01",
                    "kind": "level",
                    "name": "Level 1",
                    "elevation": 0
                },
                {
                    "sync_key": "wall/arc_01",
                    "kind": "wall",
                    "level": "Level 1",
                    "height": 3200,
                    "curve": {
                        "type": "arc",
                        "start": [0, 0, 0],
                        "mid": [2000, 1000, 0],
                        "end": [4000, 0, 0]
                    }
                },
                {
                    "sync_key": "mesh/blob_01",
                    "kind": "direct_shape",
                    "category": "OST_GenericModel",
                    "geometry_ref": {
                        "format": "obj",
                        "path": ".bimmux/blobs/deadbeef.obj",
                        "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                    }
                }
            ]
        });

        let ndjson = serialize_ndjson(&original).expect("serialize_ndjson should succeed");
        let lines: Vec<&str> = ndjson.lines().collect();
        assert_eq!(lines.len(), 4, "1 header line + 3 element lines");

        let header: Value = serde_json::from_str(lines[0]).expect("header line valid JSON");
        assert_eq!(header["schema_version"], "0.1");
        assert_eq!(header["units"], "mm");
        assert_eq!(header["source"]["id"], "test:ndjson");
        assert_eq!(header["extensions"]["custom_meta"], 42);
        assert_eq!(header["diagnostics"].as_array().unwrap().len(), 1);
        assert_eq!(header["elements"].as_array().unwrap().len(), 0);

        let mut parsed = parse_ir_or_ndjson(&ndjson).expect("parse_ir_or_ndjson should succeed");
        assert_eq!(parsed, original);

        validate_and_enrich_ir(&mut parsed).expect("enriched NDJSON IR should validate");
        for el in parsed["elements"].as_array().unwrap() {
            let map = el.as_object().unwrap();
            let h = map["content_hash"].as_str().expect("content_hash populated");
            assert_eq!(h.len(), 64);
            assert_eq!(h, compute_canonical_hash(map));
        }
    }

    #[test]
    fn ndjson_handles_empty_bom_blank_lines_and_rejects_malformed() {
        let empty_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": []
        });
        let nd_empty = serialize_ndjson(&empty_doc).expect("empty serialize");
        assert_eq!(nd_empty.lines().count(), 1);
        let parsed_empty = parse_ir_or_ndjson(&nd_empty).expect("empty parse");
        assert_eq!(parsed_empty, empty_doc);

        // BOM + omitted elements in header + blank lines
        let raw = "\u{feff}{\"schema_version\":\"0.1\",\"units\":\"mm\"}\n\n{\"sync_key\":\"level/L1\",\"kind\":\"level\",\"elevation\":0}\n\n";
        let mut parsed = parse_ir_or_ndjson(raw).expect("BOM/blank-line NDJSON should parse");
        assert_eq!(parsed["elements"].as_array().unwrap().len(), 1);
        validate_and_enrich_ir(&mut parsed).expect("should validate");

        // Malformed element line reports line number
        let bad_line = "{\"schema_version\":\"0.1\",\"units\":\"mm\",\"elements\":[]}\n{not valid json}";
        let err = parse_ir_or_ndjson(bad_line).expect_err("malformed line should fail");
        assert_eq!(err.code, "INVALID_JSON");
        assert_eq!(err.context.as_ref().unwrap()["line"], 2);

        // Non-object element line
        let non_obj = "{\"schema_version\":\"0.1\",\"units\":\"mm\",\"elements\":[]}\n[1,2,3]";
        let err2 = parse_ir_or_ndjson(non_obj).expect_err("non-object line should fail");
        assert_eq!(err2.code, "INVALID_IR");
    }

    #[test]
    fn validates_ir_v02_mep_primitives_and_rejects_short_or_nonpositive() {
        let mut valid_v02 = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "mep/pipe_01",
                    "kind": "pipe",
                    "level": "L1",
                    "diameter_mm": 100,
                    "insulation_mm": 20,
                    "curve": { "type": "line", "start": [0, 0, 2600], "end": [4000, 0, 2600] }
                },
                {
                    "sync_key": "mep/duct_01",
                    "kind": "duct",
                    "level": "L1",
                    "shape": "rectangular",
                    "width_mm": 400,
                    "height_mm": 250,
                    "curve": { "type": "line", "start": [0, 1000, 2800], "end": [5000, 1000, 2800] }
                },
                {
                    "sync_key": "mep/tray_01",
                    "kind": "cable_tray",
                    "level": "L1",
                    "width_mm": 300,
                    "height_mm": 100,
                    "curve": { "type": "line", "start": [0, 2000, 2700], "end": [5000, 2000, 2700] }
                },
                {
                    "sync_key": "mep/cond_01",
                    "kind": "conduit",
                    "level": "L1",
                    "diameter_mm": 32,
                    "curve": { "type": "line", "start": [0, 2500, 2700], "end": [3000, 2500, 2700] }
                },
                {
                    "sync_key": "mep/ahu_01",
                    "kind": "mep_equipment",
                    "level": "L1",
                    "location": [0, 1000, 2800],
                    "width_mm": 1200,
                    "depth_mm": 800,
                    "height_mm": 900
                }
            ]
        });
        validate_and_enrich_ir(&mut valid_v02).expect("valid v0.2 MEP IR should pass");

        // Short MEP pipe segment (< 5mm short_segment_min_mm) must fail with SHORT_CURVE
        let mut short_pipe = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [{
                "sync_key": "mep/pipe_short",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": 100,
                "curve": { "type": "line", "start": [0, 0, 2600], "end": [3.5, 0, 2600] }
            }]
        });
        let err_short = validate_and_enrich_ir(&mut short_pipe).expect_err("short MEP segment should fail");
        assert_eq!(err_short.code, "SHORT_CURVE");
        assert_eq!(err_short.context.as_ref().unwrap()["min_mm"], 5.0);

        // Non-positive diameter_mm must fail with INVALID_GEOMETRY
        let mut bad_diam = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [{
                "sync_key": "mep/pipe_bad_d",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": -50,
                "curve": { "type": "line", "start": [0, 0, 2600], "end": [3000, 0, 2600] }
            }]
        });
        let err_d = validate_and_enrich_ir(&mut bad_diam).expect_err("negative diameter should fail");
        assert_eq!(err_d.code, "INVALID_GEOMETRY");
    }

    #[test]
    fn validates_stair_ramp_and_railing_preflight() {
        let mut valid = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000 },
                {
                    "sync_key": "stair/main",
                    "kind": "stair",
                    "level": "L1",
                    "top_level": "L2",
                    "width": 1200,
                    "runs": [{ "type": "straight", "start": [0, 0, 0], "end": [4500, 0, 0], "riser_count": 18 }]
                },
                {
                    "sync_key": "ramp/entry",
                    "kind": "ramp",
                    "level": "L1",
                    "width": 1500,
                    "height": 600,
                    "curve": { "type": "line", "start": [0, 3000, 0], "end": [7200, 3000, 600] }
                },
                {
                    "sync_key": "rail/hosted",
                    "kind": "railing",
                    "level": "L1",
                    "host_sync_key": "stair/main",
                    "side": "left"
                },
                {
                    "sync_key": "rail/free",
                    "kind": "railing",
                    "level": "L2",
                    "path": [{ "type": "line", "start": [0, 0, 3000], "end": [4000, 0, 3000] }]
                }
            ]
        });
        validate_and_enrich_ir(&mut valid).expect("valid stair/ramp/railing IR should pass");

        let mut bad_stair = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [{ "sync_key": "stair/empty", "kind": "stair", "level": "L1" }]
        });
        assert_eq!(
            validate_and_enrich_ir(&mut bad_stair).unwrap_err().code,
            "INVALID_GEOMETRY"
        );

        let mut bad_ramp = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [{ "sync_key": "ramp/empty", "kind": "ramp", "level": "L1" }]
        });
        assert_eq!(
            validate_and_enrich_ir(&mut bad_ramp).unwrap_err().code,
            "INVALID_GEOMETRY"
        );

        let mut bad_rail = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [{ "sync_key": "rail/empty", "kind": "railing", "level": "L1" }]
        });
        assert_eq!(
            validate_and_enrich_ir(&mut bad_rail).unwrap_err().code,
            "INVALID_GEOMETRY"
        );
    }

    #[test]
    fn validates_and_roundtrips_top_level_project_info() {
        let mut doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "project_info": {
                "parameters": {
                    "Project Name": "Block A",
                    "Test_Flag": true,
                    "Test_Stage": 2
                }
            },
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0, "parameters": { "Test_Flag": false } }
            ]
        });
        validate_and_enrich_ir(&mut doc).expect("valid project_info should pass");

        let nd = serialize_ndjson(&doc).expect("serialize ndjson");
        let parsed = parse_ir_or_ndjson(&nd).expect("parse ndjson");
        assert_eq!(parsed["project_info"]["parameters"]["Project Name"], "Block A");

        let mut bad_pi = json!({
            "schema_version": "0.3",
            "units": "mm",
            "project_info": "not-an-object",
            "elements": []
        });
        assert_eq!(validate_and_enrich_ir(&mut bad_pi).unwrap_err().code, "INVALID_IR");

        let mut bad_pi_params = json!({
            "schema_version": "0.3",
            "units": "mm",
            "project_info": { "parameters": [1, 2, 3] },
            "elements": []
        });
        assert_eq!(validate_and_enrich_ir(&mut bad_pi_params).unwrap_err().code, "INVALID_IR");
    }

    #[test]
    fn property_line_needs_three_points_and_a_positive_height() {
        let check = |boundary: Value, height: Value| {
            let mut doc = json!({ "schema_version": "0.3", "units": "mm", "elements": [
                { "sync_key": "site/plot", "kind": "property_line", "boundary": boundary, "height": height }
            ]});
            validate_and_enrich_ir(&mut doc).map_err(|e| e.code.clone())
        };
        let ring = json!([[0, 0, 0], [9000, 0, 100], [9000, 6000, 200]]);
        assert!(check(ring.clone(), Value::Null).is_ok());
        assert!(check(ring.clone(), json!(500)).is_ok());
        assert!(check(ring, json!(0)).is_err());
        assert!(check(json!([[0, 0, 0], [9000, 0, 100]]), Value::Null).is_err());
        assert!(check(json!([[0, 0], [9000, 0], [9000, 6000]]), Value::Null).is_err());

        let line = |a: [i32; 3], b: [i32; 3]| json!({ "type": "line", "start": a, "end": b });
        let arc = |a: [i32; 3], m: [i32; 3], b: [i32; 3]| json!({ "type": "arc", "start": a, "mid": m, "end": b });
        let (a, b, top, low) = ([0, 0, 0], [9000, 0, 0], [4500, 4500, 0], [4500, -4500, 0]);
        assert!(check(json!([arc(a, top, b), arc(b, low, a)]), Value::Null).is_ok());
        assert!(check(json!([arc(a, top, b), line(b, a)]), Value::Null).is_ok());
        assert!(check(json!([line(a, b), line(b, a)]), Value::Null).is_err());
        assert!(check(json!([arc(a, top, b)]), Value::Null).is_err());
        assert!(check(json!([arc(a, top, b), line([9000, 500, 0], a)]), Value::Null).is_err());
        assert!(check(json!([{ "type": "arc", "start": a, "end": b }, line(b, a)]), Value::Null).is_err());
        let spline = json!({ "type": "nurbs", "degree": 1, "knots": [0, 0, 1, 1, 1], "control_points": [a, top, b] });
        assert_eq!(check(json!([spline, line(b, a)]), Value::Null).unwrap_err(), "INVALID_GEOMETRY");
    }

    fn sample_v04_doc() -> Value {
        json!({
            "schema_version": "0.4",
            "units": "mm",
            "coord_system": { "origin": "project_base", "offset": [0, 0, 0], "rotation_deg": 0 },
            "source": { "id": "sample:drawings" },
            "annotation_types": [
                {
                    "kind": "text",
                    "name": "Note 2.5",
                    "font": "Arial",
                    "size_mm": 2.5,
                    "bold": false,
                    "color_rgb": [0, 0, 0]
                },
                {
                    "kind": "line_pattern",
                    "name": "Dash",
                    "segments": [{ "dash": 3.0 }, { "space": 1.5 }]
                },
                {
                    "kind": "line_style",
                    "name": "Thin Dash",
                    "pen": 1,
                    "color_rgb": [0, 0, 0],
                    "pattern": "Dash"
                },
                {
                    "kind": "fill_pattern",
                    "name": "Diagonal Up",
                    "target": "drafting",
                    "lines": [{ "angle_deg": 45.0, "origin": [0.0, 0.0], "shift": 0.0, "spacing": 1.5, "dashes": [] }]
                },
                {
                    "kind": "filled_region",
                    "name": "Hatch",
                    "foreground": "Diagonal Up",
                    "foreground_color_rgb": [0, 0, 0],
                    "background": null,
                    "background_color_rgb": [255, 255, 255],
                    "masking": false
                }
            ],
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "wall/W1",
                    "kind": "wall",
                    "level": "Level 1",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
                }
            ],
            "drawings": {
                "complete": true,
                "views": [
                    {
                        "sync_key": "view/floor_plan/00000000000000000000000000000001",
                        "kind": "floor_plan",
                        "name": "Level 1",
                        "level": "Level 1",
                        "primary": true,
                        "parent_view_key": null,
                        "scale": 100.0,
                        "crop": [[0.0, 0.0], [12000.0, 9000.0]],
                        "crop_visible": true
                    },
                    {
                        "sync_key": "view/ceiling_plan/00000000000000000000000000000002",
                        "kind": "ceiling_plan",
                        "name": "Level 1 RCP",
                        "level": "Level 1",
                        "primary": true,
                        "scale": 100.0
                    },
                    {
                        "sync_key": "view/section/00000000000000000000000000000003",
                        "kind": "section",
                        "name": "A",
                        "number": "1",
                        "line": { "start": [0.0, 3000.0], "end": [12000.0, 3000.0] },
                        "near": 0.0,
                        "far": 8000.0,
                        "z_range": [-500.0, 9500.0],
                        "scale": 50.0,
                        "crop_visible": true
                    },
                    {
                        "sync_key": "view/sheet/00000000000000000000000000000004",
                        "kind": "sheet",
                        "number": "A-101",
                        "name": "Plans",
                        "size": "A1",
                        "orientation": "landscape",
                        "width_mm": 841.0,
                        "height_mm": 594.0
                    }
                ],
                "items": [
                    {
                        "sync_key": "item/text_note/00000000000000000000000000000011",
                        "kind": "text_note",
                        "view_key": "view/floor_plan/00000000000000000000000000000001",
                        "at": [1000.0, 2000.0],
                        "text": "Line 1\nLine 2",
                        "type_name": "Note 2.5",
                        "size_mm": null,
                        "angle_deg": 0.0,
                        "leader": { "to": [500.0, 1500.0], "style": "straight" }
                    },
                    {
                        "sync_key": "item/detail_line/00000000000000000000000000000012",
                        "kind": "detail_line",
                        "view_key": "view/floor_plan/00000000000000000000000000000001",
                        "style": "Thin Dash",
                        "curves": [
                            { "type": "line", "start": [0.0, 0.0], "end": [1000.0, 0.0] },
                            { "type": "arc", "start": [1000.0, 0.0], "mid": [1200.0, 200.0], "end": [1000.0, 400.0] }
                        ]
                    },
                    {
                        "sync_key": "item/filled_region/00000000000000000000000000000013",
                        "kind": "filled_region",
                        "view_key": "view/floor_plan/00000000000000000000000000000001",
                        "type_name": "Hatch",
                        "boundary_style": null,
                        "loops": [[{ "type": "circle", "centre": [0.0, 0.0], "radius": 250.0 }]]
                    },
                    {
                        "sync_key": "item/revision_cloud/00000000000000000000000000000014",
                        "kind": "revision_cloud",
                        "view_key": "view/section/00000000000000000000000000000003",
                        "style": "Thin Dash",
                        "curves": [{ "type": "line", "start": [0.0, 0.0], "end": [1500.0, 0.0] }],
                        "arc_length": 400.0,
                        "revision": "B"
                    },
                    {
                        "sync_key": "item/tag/00000000000000000000000000000015",
                        "kind": "tag",
                        "view_key": "view/floor_plan/00000000000000000000000000000001",
                        "target_key": "ext/door/not_in_elements",
                        "at": [2000.0, 500.0],
                        "leader": false,
                        "field": "Mark",
                        "measured_text": "D-01"
                    },
                    {
                        "sync_key": "item/viewport/00000000000000000000000000000016",
                        "kind": "viewport",
                        "sheet_key": "view/sheet/00000000000000000000000000000004",
                        "view_key": "view/floor_plan/00000000000000000000000000000001",
                        "center_mm": [400.0, 300.0],
                        "rotation_deg": 0.0,
                        "scale": 100.0
                    }
                ]
            }
        })
    }

    #[test]
    fn v04_drawings_validate_enrich_hashes_preserve_nulls_ndjson_and_etag() {
        let mut v04 = sample_v04_doc();
        // Keep a matching v0.3 document without drawings/annotation_types to verify ETag invariance.
        let mut v03 = v04.clone();
        v03["schema_version"] = json!("0.3");
        v03.as_object_mut().unwrap().remove("drawings");
        v03.as_object_mut().unwrap().remove("annotation_types");

        assert_eq!(
            compute_document_geom_etag(&v04),
            compute_document_geom_etag(&v03),
            "v0.4 drawings/annotation_types must not change 3D geometry ETag"
        );

        validate_and_enrich_ir(&mut v04).expect("valid v0.4 document should pass");
        assert_eq!(
            compute_document_geom_etag(&v04),
            compute_document_geom_etag(&v03)
        );

        // Verify canonical content_hash populated on every view and item
        for v in v04["drawings"]["views"].as_array().unwrap() {
            let m = v.as_object().unwrap();
            let h = m["content_hash"].as_str().expect("view content_hash");
            assert_eq!(h.len(), 64);
            assert_eq!(h, compute_canonical_hash(m));
        }
        for it in v04["drawings"]["items"].as_array().unwrap() {
            let m = it.as_object().unwrap();
            let h = m["content_hash"].as_str().expect("item content_hash");
            assert_eq!(h.len(), 64);
            assert_eq!(h, compute_canonical_hash(m));
        }

        // Absent vs explicit null preserved (not re-serialized from typed structs)
        assert!(v04["drawings"]["items"][0]["size_mm"].is_null());
        assert!(v04["drawings"]["views"][1].get("parent_view_key").is_none());

        // NDJSON keeps drawings and annotation_types in header line
        let nd = serialize_ndjson(&v04).expect("serialize v0.4 ndjson");
        let lines: Vec<&str> = nd.lines().collect();
        assert_eq!(lines.len(), 3, "1 header + 2 elements");
        let header: Value = serde_json::from_str(lines[0]).unwrap();
        assert!(header.get("drawings").is_some());
        assert!(header.get("annotation_types").is_some());
        let parsed = parse_ir_or_ndjson(&nd).expect("parse v0.4 ndjson");
        assert_eq!(parsed, v04);
    }

    #[test]
    fn v04_version_gates_and_drawing_kind_in_elements_rejected() {
        for ver in ["0.1", "0.2", "0.3"] {
            let mut with_drawings = json!({
                "schema_version": ver,
                "units": "mm",
                "elements": [],
                "drawings": { "complete": false, "views": [], "items": [] }
            });
            let err = validate_and_enrich_ir(&mut with_drawings).unwrap_err();
            assert_eq!(err.code, "DRAWING_REQUIRES_V04", "ver={ver}");
            assert_eq!(err.exit_code, crate::errors::EXIT_VALIDATION_OR_DIFF);

            let mut with_types = json!({
                "schema_version": ver,
                "units": "mm",
                "elements": [],
                "annotation_types": []
            });
            let err2 = validate_and_enrich_ir(&mut with_types).unwrap_err();
            assert_eq!(err2.code, "DRAWING_REQUIRES_V04", "ver={ver}");
            assert_eq!(err2.exit_code, crate::errors::EXIT_VALIDATION_OR_DIFF);
        }

        for bad_kind in ["floor_plan", "section", "sheet", "text_note", "detail_line", "dimension", "viewport"] {
            let mut doc = json!({
                "schema_version": "0.4",
                "units": "mm",
                "elements": [{ "sync_key": "bad/1", "kind": bad_kind }]
            });
            let err = validate_and_enrich_ir(&mut doc).unwrap_err();
            assert_eq!(err.code, "DRAWING_KIND_IN_ELEMENTS", "kind={bad_kind}");
            assert_eq!(err.exit_code, crate::errors::EXIT_VALIDATION_OR_DIFF);
        }
    }

    #[test]
    fn v04_preflight_catches_duplicates_missing_refs_cycles_and_bad_geometry() {
        // 1. Cross-array duplicate sync_key (elements vs views, views vs items)
        let mut dup_ev = sample_v04_doc();
        dup_ev["drawings"]["views"][0]["sync_key"] = json!("level/L1");
        assert_eq!(validate_and_enrich_ir(&mut dup_ev).unwrap_err().code, "DUPLICATE_SYNC_KEY");

        let mut dup_vi = sample_v04_doc();
        dup_vi["drawings"]["items"][0]["sync_key"] = dup_vi["drawings"]["views"][0]["sync_key"].clone();
        assert_eq!(validate_and_enrich_ir(&mut dup_vi).unwrap_err().code, "DUPLICATE_SYNC_KEY");

        // 2. Missing view_key
        let mut miss_view = sample_v04_doc();
        miss_view["drawings"]["items"][0]["view_key"] = json!("view/does_not_exist");
        assert_eq!(validate_and_enrich_ir(&mut miss_view).unwrap_err().code, "DRAWING_VIEW_MISSING");

        // 3. Missing annotation type
        let mut miss_type = sample_v04_doc();
        miss_type["drawings"]["items"][0]["type_name"] = json!("NoSuchTextType");
        assert_eq!(validate_and_enrich_ir(&mut miss_type).unwrap_err().code, "DRAWING_TYPE_MISSING");

        // 4. Parent view cycle
        let mut cycle = sample_v04_doc();
        let k0 = cycle["drawings"]["views"][0]["sync_key"].clone();
        let k1 = cycle["drawings"]["views"][1]["sync_key"].clone();
        cycle["drawings"]["views"][0]["parent_view_key"] = k1;
        cycle["drawings"]["views"][1]["parent_view_key"] = k0;
        assert_eq!(validate_and_enrich_ir(&mut cycle).unwrap_err().code, "INVALID_DRAWING");

        // 5. Viewport sheet_key pointing to non-sheet
        let mut bad_vp = sample_v04_doc();
        bad_vp["drawings"]["items"][5]["sheet_key"] = bad_vp["drawings"]["views"][1]["sync_key"].clone();
        assert_eq!(validate_and_enrich_ir(&mut bad_vp).unwrap_err().code, "INVALID_DRAWING");

        // 6. Blank and oversized text_note
        let mut blank_tn = sample_v04_doc();
        blank_tn["drawings"]["items"][0]["text"] = json!("   \n\t ");
        assert_eq!(validate_and_enrich_ir(&mut blank_tn).unwrap_err().code, "INVALID_DRAWING");

        let mut long_tn = sample_v04_doc();
        long_tn["drawings"]["items"][0]["text"] = json!("a".repeat(4001));
        assert_eq!(validate_and_enrich_ir(&mut long_tn).unwrap_err().code, "INVALID_DRAWING");

        // 7. Short 2D curve (< 1 mm)
        let mut short_curve = sample_v04_doc();
        short_curve["drawings"]["items"][1]["curves"][0]["end"] = json!([0.5, 0.0]);
        assert_eq!(validate_and_enrich_ir(&mut short_curve).unwrap_err().code, "INVALID_DRAWING");

        // 8. Paper mm curve on sheet even when document units are meters
        let mut sheet_line_m = json!({
            "schema_version": "0.4",
            "units": "m",
            "annotation_types": [{ "kind": "line_style", "name": "S1", "pen": 1 }],
            "elements": [],
            "drawings": {
                "complete": false,
                "views": [{
                    "sync_key": "view/sheet/s1",
                    "kind": "sheet",
                    "number": "A-01",
                    "name": "Cover",
                    "width_mm": 841.0,
                    "height_mm": 594.0
                }],
                "items": [{
                    "sync_key": "item/dl/short_on_sheet",
                    "kind": "detail_line",
                    "view_key": "view/sheet/s1",
                    "style": "S1",
                    "curves": [{ "type": "line", "start": [0.0, 0.0], "end": [0.5, 0.0] }]
                }]
            }
        });
        assert_eq!(
            validate_and_enrich_ir(&mut sheet_line_m).unwrap_err().code,
            "INVALID_DRAWING",
            "0.5 paper mm on a sheet must fail even when units='m'"
        );

        // 9. Open region loop (> 5 mm)
        let mut open_region = sample_v04_doc();
        open_region["drawings"]["items"][2]["loops"] = json!([[
            { "type": "line", "start": [0.0, 0.0], "end": [1000.0, 0.0] },
            { "type": "line", "start": [1000.0, 0.0], "end": [1000.0, 1000.0] },
            { "type": "line", "start": [1000.0, 1000.0], "end": [0.0, 10.0] }
        ]]);
        assert_eq!(validate_and_enrich_ir(&mut open_region).unwrap_err().code, "INVALID_DRAWING");

        // 10. Section near >= far and short section line
        let mut bad_sec = sample_v04_doc();
        bad_sec["drawings"]["views"][2]["near"] = json!(8000.0);
        bad_sec["drawings"]["views"][2]["far"] = json!(8000.0);
        assert_eq!(validate_and_enrich_ir(&mut bad_sec).unwrap_err().code, "INVALID_DRAWING");

        let mut short_sec = sample_v04_doc();
        short_sec["drawings"]["views"][2]["line"]["end"] = json!([0.5, 3000.0]);
        assert_eq!(validate_and_enrich_ir(&mut short_sec).unwrap_err().code, "INVALID_DRAWING");

        // 11. Reserved "Solid" line pattern name
        let mut solid_pat = sample_v04_doc();
        solid_pat["annotation_types"][1]["name"] = json!("Solid");
        assert_eq!(validate_and_enrich_ir(&mut solid_pat).unwrap_err().code, "INVALID_DRAWING");

        // 12. Elevation host_view_key self-reference / cycle
        let mut self_elev = json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [],
            "drawings": {
                "complete": false,
                "views": [{
                    "sync_key": "view/elev/self",
                    "kind": "elevation",
                    "name": "North",
                    "line": { "start": [0.0, 0.0], "end": [5000.0, 0.0] },
                    "host_view_key": "view/elev/self"
                }],
                "items": []
            }
        });
        assert_eq!(validate_and_enrich_ir(&mut self_elev).unwrap_err().code, "INVALID_DRAWING");
    }
}
