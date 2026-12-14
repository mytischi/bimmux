use crate::errors::CliError;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const EXCLUDED_HASH_KEYS: &[&str] = &["revit", "layer", "extensions", "annotations", "content_hash"];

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
            let abs = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            let dir = abs
                .parent()
                .map(|d| d.to_string_lossy().to_string())
                .unwrap_or_default();
            // Strip \\?\ extended path prefix from canonicalize on Windows so Revit ShapeImporter handles paths cleanly
            let clean_dir = dir.strip_prefix(r"\\?\").unwrap_or(&dir).to_string();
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

    let mut doc: Value = serde_json::from_str(&raw).map_err(|e| {
        CliError::validation(
            "INVALID_JSON",
            format!("Invalid Scene/BIM IR JSON: {}", e),
            "Ensure the input is valid UTF-8 JSON (on PowerShell 5.1 avoid '>' redirection which writes UTF-16; use '--out' instead).",
            None,
        )
    })?;

    validate_and_enrich_ir(&mut doc)?;
    Ok(LoadedIr { doc, base_dir })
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

    let ver = obj.get("schema_version").and_then(Value::as_str).unwrap_or("");
    if ver != "0.1" {
        return Err(CliError::validation(
            "INVALID_SCHEMA_VERSION",
            format!("Unsupported or missing schema_version '{}'; expected '0.1'.", ver),
            "Set top-level \"schema_version\": \"0.1\".",
            Some(json!({ "path": "$.schema_version", "got": ver })),
        ));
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
                    "Set 'kind' to level, grid, wall, floor, roof, ceiling, toposolid, column, beam, opening, family_instance, component_family, or direct_shape.",
                    Some(json!({ "path": format!("$.elements[{}].kind", idx), "sync_key": sync_key })),
                )
            })?
            .to_ascii_lowercase();

        // Fast client-side pre-flight geometry validation (catches common agent errors in <1 ms before hitting Revit)
        preflight_validate_element(idx, &sync_key, &kind, el, to_mm)?;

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
                    "Provide 'geometry_ref' ({format:'3dm'|'sat', path:...}) or inline 'mesh' ({vertices, faces}).",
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
        _ => {}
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

fn validate_curve(path: &str, sync_key: &str, c: &Map<String, Value>, to_mm: f64) -> Result<(), CliError> {
    let ct = c.get("type").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
    if ct == "line" {
        let p0 = parse_pt3(c.get("start")).ok_or_else(|| {
            CliError::validation("INVALID_GEOMETRY", format!("Line curve at {} has invalid 'start'.", path), "Provide [x, y, z] numeric array.", Some(json!({ "path": path, "sync_key": sync_key })))
        })?;
        let p1 = parse_pt3(c.get("end")).ok_or_else(|| {
            CliError::validation("INVALID_GEOMETRY", format!("Line curve at {} has invalid 'end'.", path), "Provide [x, y, z] numeric array.", Some(json!({ "path": path, "sync_key": sync_key })))
        })?;
        let len_mm = dist3(p0, p1) * to_mm;
        if len_mm < 1.0 {
            return Err(CliError::validation(
                "SHORT_CURVE",
                format!("Element '{}' line segment at {} is {:.3} mm (< 1.0 mm Revit minimum).", sync_key, path, len_mm),
                "Remove degenerate segments or increase curve length to >= 1.0 mm before applying to Revit.",
                Some(json!({ "path": path, "sync_key": sync_key, "length_mm": (len_mm * 1000.0).round() / 1000.0, "min_mm": 1.0 })),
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

/// Computes canonical SHA-256 matching ElementTracker.cs and schema/unix-contract.md.
pub fn compute_canonical_hash(element: &Map<String, Value>) -> String {
    let mut out = String::with_capacity(512);
    write_canonical_map(element, &mut out, true);
    let mut hasher = Sha256::new();
    hasher.update(out.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{:02x}", b);
    }
    hex
}

fn write_canonical_map(map: &Map<String, Value>, out: &mut String, exclude_top_level: bool) {
    out.push('{');
    let mut keys: Vec<&String> = map
        .keys()
        .filter(|k| !exclude_top_level || !EXCLUDED_HASH_KEYS.contains(&k.as_str()))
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
        Value::Object(m) => write_canonical_map(m, out, false),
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
}
