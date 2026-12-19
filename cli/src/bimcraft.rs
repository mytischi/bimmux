use crate::cli_args::{BimcraftAction, BimcraftArgs};
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK};
use crate::ir::{serialize_ndjson, validate_and_enrich_ir};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;

fn err_internal(code: &str, msg: impl Into<String>, hint: &str, ctx: Option<Value>) -> CliError {
    let e = CliError::new(EXIT_INTERNAL, code, msg).with_hint(hint);
    match ctx {
        Some(c) => e.with_context(c),
        None => e,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FamilyMapFile {
    #[serde(default = "default_map_version")]
    pub map_version: String,
    #[serde(default)]
    pub library_root: Option<String>,
    #[serde(default)]
    pub revit_version: Option<String>,
    #[serde(default)]
    pub families: BTreeMap<String, FamilyMapRule>,
    #[serde(default)]
    pub categories: BTreeMap<String, FamilyMapRule>,
}

fn default_map_version() -> String {
    "0.1".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FamilyMapRule {
    #[serde(default)]
    pub map_id: Option<String>,
    #[serde(default)]
    pub target_family: Option<String>,
    #[serde(default)]
    pub target_type: Option<String>,
    #[serde(default)]
    pub library_path: Option<String>,
    #[serde(default)]
    pub policy: Vec<String>,
    #[serde(default)]
    pub param_map: BTreeMap<String, String>,
}

pub fn run_bimcraft(args: &BimcraftArgs, json_mode: bool) -> Result<u8, CliError> {
    match &args.action {
        BimcraftAction::Read {
            file,
            map,
            origin,
            only_ids,
            ndjson,
            include_unused_families,
            out,
        } => {
            let family_map = match map {
                Some(p) => Some(load_family_map(p)?),
                None => None,
            };
            let id_filter = parse_id_filter(only_ids.as_deref());
            let mut ir = convert_bimc_file(
                file,
                family_map.as_ref(),
                origin,
                id_filter.as_ref(),
                *include_unused_families,
            )?;
            validate_and_enrich_ir(&mut ir)?;

            let rendered = if *ndjson {
                serialize_ndjson(&ir).map_err(|e| {
                    err_internal("NDJSON_SERIALIZE_ERROR", e, "Retry without --ndjson.", None)
                })?
            } else {
                serde_json::to_string_pretty(&ir).map_err(|e| {
                    err_internal(
                        "JSON_SERIALIZE_ERROR",
                        format!("Failed serializing IR v0.3 JSON: {}", e),
                        "Check input .bimc for non-finite coordinates.",
                        None,
                    )
                })?
            };

            if let Some(out_path) = out {
                if let Some(parent) = out_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = fs::create_dir_all(parent);
                    }
                }
                fs::write(out_path, rendered.as_bytes()).map_err(|e| {
                    err_internal(
                        "WRITE_FAILED",
                        format!("Failed writing '{}': {}", out_path.display(), e),
                        "Verify output path permissions.",
                        Some(json!({ "path": out_path.display().to_string() })),
                    )
                })?;

                let el_count = ir
                    .get("elements")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let fam_count = ir
                    .get("family_definitions")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let sys_count = ir
                    .get("system_types")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                if json_mode {
                    println!(
                        "{}",
                        serde_json::to_string(&json!({
                            "ok": true,
                            "out": out_path.display().to_string(),
                            "schema_version": "0.3",
                            "elements": el_count,
                            "family_definitions": fam_count,
                            "system_types": sys_count,
                        }))
                        .unwrap()
                    );
                } else {
                    println!(
                        "Wrote IR v0.3 -> {} ({} elements, {} family definitions, {} system types)",
                        out_path.display(),
                        el_count,
                        fam_count,
                        sys_count
                    );
                }
            } else {
                println!("{}", rendered);
            }

            Ok(EXIT_OK)
        }
        BimcraftAction::InitMap {
            csv,
            out,
            revit_ver,
            library_root,
        } => run_init_map(csv, out, revit_ver, library_root.as_deref(), json_mode),
    }
}

fn parse_id_filter(raw: Option<&str>) -> Option<HashSet<String>> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    let set: HashSet<String> = text
        .split([',', ';', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if set.is_empty() {
        None
    } else {
        Some(set)
    }
}

fn load_family_map(path: &Path) -> Result<FamilyMapFile, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        err_internal(
            "MAP_READ_FAILED",
            format!("Failed reading family map '{}': {}", path.display(), e),
            "Pass a valid YAML or JSON file to --map.",
            Some(json!({ "path": path.display().to_string() })),
        )
    })?;
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.starts_with('{') {
        serde_json::from_str::<FamilyMapFile>(trimmed).map_err(|e| {
            CliError::validation(
                "INVALID_FAMILY_MAP",
                format!("Invalid JSON family map '{}': {}", path.display(), e),
                "Check family_map.yaml syntax against adapters/bimcraft/family_map.example.yaml.",
                None,
            )
        })
    } else {
        serde_yaml_ng::from_str::<FamilyMapFile>(trimmed).map_err(|e| {
            CliError::validation(
                "INVALID_FAMILY_MAP",
                format!("Invalid YAML family map '{}': {}", path.display(), e),
                "Check family_map.yaml syntax against adapters/bimcraft/family_map.example.yaml.",
                None,
            )
        })
    }
}

/// Unpack a BIMCraft `.bimc` (ZIP container with `project.json` OR plain UTF-8 JSON) to parsed JSON.
pub fn read_bimc_json(path: &Path) -> Result<Value, CliError> {
    let bytes = fs::read(path).map_err(|e| {
        err_internal(
            "BIMC_READ_FAILED",
            format!("Failed reading BIMCraft file '{}': {}", path.display(), e),
            "Check that the .bimc path exists and is readable.",
            Some(json!({ "path": path.display().to_string() })),
        )
    })?;

    let json_text = if bytes.len() >= 4 && &bytes[0..4] == b"PK\x03\x04" {
        let cursor = std::io::Cursor::new(bytes);
        let mut archive = zip::ZipArchive::new(cursor).map_err(|e| {
            CliError::validation(
                "INVALID_BIMC_ZIP",
                format!("Failed opening .bimc ZIP archive '{}': {}", path.display(), e),
                "Ensure the file was saved cleanly by BIMCraft.",
                None,
            )
        })?;
        let mut entry = archive.by_name("project.json").map_err(|e| {
            CliError::validation(
                "MISSING_PROJECT_JSON",
                format!("ZIP '{}' does not contain project.json: {}", path.display(), e),
                "Pass a valid BIMCraft .bimc project file.",
                None,
            )
        })?;
        let mut s = String::new();
        entry.read_to_string(&mut s).map_err(|e| {
            CliError::validation(
                "BIMC_INFLATE_FAILED",
                format!("Failed inflating project.json from '{}': {}", path.display(), e),
                "Verify the .bimc file is not corrupted.",
                None,
            )
        })?;
        s
    } else {
        String::from_utf8(bytes).map_err(|e| {
            CliError::validation(
                "INVALID_BIMC_UTF8",
                format!("File '{}' is neither a ZIP .bimc nor UTF-8 JSON: {}", path.display(), e),
                "Pass a valid BIMCraft .bimc or .bimcraft file.",
                None,
            )
        })?
    };

    serde_json::from_str::<Value>(json_text.trim_start_matches('\u{feff}')).map_err(|e| {
        CliError::validation(
            "INVALID_BIMC_JSON",
            format!("Failed parsing BIMCraft project.json in '{}': {}", path.display(), e),
            "Verify the file is a valid BIMCraft project.",
            None,
        )
    })
}

struct LevelInfo {
    sync_key: String,
    name: String,
    elevation: f64,
}

struct WallInfo {
    sync_key: String,
    start: [f64; 2],
    end: [f64; 2],
    level_name: String,
    level_elev: f64,
    base_offset: f64,
}

fn short_guid_slug(guid: &str, fallback_id: &str) -> String {
    let hex: String = guid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(12)
        .collect::<String>()
        .to_lowercase();
    if !hex.is_empty() {
        hex
    } else {
        fallback_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect()
    }
}

fn sanitize_key_token(raw: &str) -> String {
    let out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

fn map_bimcraft_category_to_revit(cat: &str) -> (&'static str, &'static str) {
    match cat.trim().to_ascii_lowercase().as_str() {
        "door" => ("OST_Doors", "wall_opening"),
        "window" => ("OST_Windows", "wall_opening"),
        "furniture" => ("OST_Furniture", "level"),
        "casework" => ("OST_Casework", "level"),
        "plumbing" | "drain" => ("OST_PlumbingFixtures", "level"),
        "pipefitting" => ("OST_PipeFitting", "level"),
        "pipeaccessory" => ("OST_PipeAccessory", "level"),
        "lighting" => ("OST_LightingFixtures", "level"),
        "equipment" | "rack" => ("OST_MechanicalEquipment", "level"),
        "outlet" | "switch" | "dataoutlet" | "voiceoutlet" | "patchpanel" | "inspectionbox" => {
            ("OST_ElectricalFixtures", "level")
        }
        "airterminal" => ("OST_DuctTerminal", "level"),
        "profile" => ("OST_ProfileFamilies", "profile"),
        _ => ("OST_GenericModel", "level"),
    }
}

fn strip_family_prefix<'a>(family_name: &str, type_label: &'a str) -> &'a str {
    let prefix = format!("{}: ", family_name);
    if let Some(rest) = type_label.strip_prefix(&prefix) {
        rest
    } else if let Some((_, rest)) = type_label.split_once(": ") {
        rest
    } else {
        type_label
    }
}

fn get_point2(val: Option<&Value>) -> Option<[f64; 2]> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?])
}

fn polygon_to_curve_loop(pts: &[[f64; 2]], z: f64) -> Option<Vec<Value>> {
    if pts.len() < 3 {
        return None;
    }
    let mut clean: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if let Some(&last) = clean.last() {
            if (p[0] - last[0]).hypot(p[1] - last[1]) < 1e-4 {
                continue;
            }
        }
        clean.push(p);
    }
    if clean.len() >= 2 {
        let first = clean[0];
        let last = *clean.last().unwrap();
        if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-4 {
            clean.pop();
        }
    }
    if clean.len() < 3 {
        return None;
    }

    let mut curves = Vec::with_capacity(clean.len());
    for i in 0..clean.len() {
        let a = clean[i];
        let b = clean[(i + 1) % clean.len()];
        if (b[0] - a[0]).hypot(b[1] - a[1]) < 1e-3 {
            continue;
        }
        curves.push(json!({
            "type": "line",
            "start": [a[0], a[1], z],
            "end": [b[0], b[1], z],
        }));
    }
    if curves.len() >= 3 {
        Some(curves)
    } else {
        None
    }
}

fn build_box_mesh(width: f64, depth: f64, height: f64) -> Value {
    let hw = (width.max(40.0)) * 0.5;
    let hd = (depth.max(40.0)) * 0.5;
    let h = height.max(40.0);
    build_box_mesh_bounds(-hw, hw, -hd, hd, 0.0, h)
}

fn build_box_mesh_bounds(x0: f64, x1: f64, y0: f64, y1: f64, z0: f64, z1: f64) -> Value {
    let (xa, xb) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
    let (ya, yb) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
    let (za, zb) = if z0 <= z1 { (z0, z1) } else { (z1, z0) };
    let xb = if (xb - xa) < 1.0 { xa + 1.0 } else { xb };
    let yb = if (yb - ya) < 1.0 { ya + 1.0 } else { yb };
    let zb = if (zb - za) < 1.0 { za + 1.0 } else { zb };
    json!({
        "vertices": [
            [xa, ya, za],
            [xb, ya, za],
            [xb, yb, za],
            [xa, yb, za],
            [xa, ya, zb],
            [xb, ya, zb],
            [xb, yb, zb],
            [xa, yb, zb]
        ],
        "faces": [
            [0, 3, 2], [0, 2, 1],
            [4, 5, 6], [4, 6, 7],
            [0, 1, 5], [0, 5, 4],
            [1, 2, 6], [1, 6, 5],
            [2, 3, 7], [2, 7, 6],
            [3, 0, 4], [3, 4, 7]
        ]
    })
}

fn merge_box_meshes(boxes: &[[f64; 6]]) -> Value {
    let mut vertices: Vec<Value> = Vec::with_capacity(boxes.len() * 8);
    let mut faces: Vec<Value> = Vec::with_capacity(boxes.len() * 12);
    for (idx, b) in boxes.iter().enumerate() {
        let base = idx * 8;
        let (xa, xb) = if b[0] <= b[1] { (b[0], b[1]) } else { (b[1], b[0]) };
        let (ya, yb) = if b[2] <= b[3] { (b[2], b[3]) } else { (b[3], b[2]) };
        let (za, zb) = if b[4] <= b[5] { (b[4], b[5]) } else { (b[5], b[4]) };
        let xb = if (xb - xa) < 1.0 { xa + 1.0 } else { xb };
        let yb = if (yb - ya) < 1.0 { ya + 1.0 } else { yb };
        let zb = if (zb - za) < 1.0 { za + 1.0 } else { zb };
        vertices.extend([
            json!([xa, ya, za]),
            json!([xb, ya, za]),
            json!([xb, yb, za]),
            json!([xa, yb, za]),
            json!([xa, ya, zb]),
            json!([xb, ya, zb]),
            json!([xb, yb, zb]),
            json!([xa, yb, zb]),
        ]);
        for f in [
            [0, 3, 2], [0, 2, 1],
            [4, 5, 6], [4, 6, 7],
            [0, 1, 5], [0, 5, 4],
            [1, 2, 6], [1, 6, 5],
            [2, 3, 7], [2, 7, 6],
            [3, 0, 4], [3, 4, 7],
        ] {
            faces.push(json!([base + f[0], base + f[1], base + f[2]]));
        }
    }
    json!({ "vertices": vertices, "faces": faces })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaneAxis {
    Xy,
    Xz,
    Yz,
}

fn value_to_expr_string(val: &Value) -> Option<String> {
    if let Some(n) = val.as_f64() {
        if !n.is_finite() {
            return None;
        }
        if (n - n.round()).abs() < 1e-6 {
            Some(format!("{}", n.round() as i64))
        } else {
            let s = format!("{:.4}", n);
            Some(s.trim_end_matches('0').trim_end_matches('.').to_string())
        }
    } else {
        val.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }
}

fn negate_expr(expr: &str) -> String {
    let t = expr.trim();
    if t == "0" || t == "0.0" || t == "-0" || t == "-0.0" {
        "0".to_string()
    } else if let Ok(n) = t.parse::<f64>() {
        let neg = -n;
        if (neg - neg.round()).abs() < 1e-6 {
            format!("{}", neg.round() as i64)
        } else {
            format!("{}", neg)
        }
    } else {
        format!("-({})", t)
    }
}

fn extract_plane_axes(fam_val: &Value) -> HashMap<String, PlaneAxis> {
    let mut map = HashMap::new();
    if let Some(planes) = fam_val.get("planes").and_then(Value::as_array) {
        for p in planes {
            let Some(guid) = p.get("guid").and_then(Value::as_str) else {
                continue;
            };
            let axis = match p.get("reference").and_then(Value::as_str).unwrap_or("") {
                "bottom" | "top" => PlaneAxis::Xy,
                "center_front_back" | "front" | "back" => PlaneAxis::Xz,
                "center_left_right" | "left" | "right" => PlaneAxis::Yz,
                _ => {
                    if p.get("level").and_then(Value::as_bool).unwrap_or(false) {
                        PlaneAxis::Xy
                    } else if let (Some(s), Some(e), Some(u)) = (
                        p.get("start").and_then(Value::as_array),
                        p.get("end").and_then(Value::as_array),
                        p.get("up").and_then(Value::as_array),
                    ) {
                        if s.len() == 3 && e.len() == 3 && u.len() == 3 {
                            let dx = e[0].as_f64().unwrap_or(0.0) - s[0].as_f64().unwrap_or(0.0);
                            let dy = e[1].as_f64().unwrap_or(0.0) - s[1].as_f64().unwrap_or(0.0);
                            let dz = e[2].as_f64().unwrap_or(0.0) - s[2].as_f64().unwrap_or(0.0);
                            let ux = u[0].as_f64().unwrap_or(0.0);
                            let uy = u[1].as_f64().unwrap_or(0.0);
                            let uz = u[2].as_f64().unwrap_or(0.0);
                            let nx = (dy * uz - dz * uy).abs();
                            let ny = (dz * ux - dx * uz).abs();
                            let nz = (dx * uy - dy * ux).abs();
                            if nz >= nx && nz >= ny {
                                PlaneAxis::Xy
                            } else if ny >= nx {
                                PlaneAxis::Xz
                            } else {
                                PlaneAxis::Yz
                            }
                        } else {
                            PlaneAxis::Xy
                        }
                    } else {
                        PlaneAxis::Xy
                    }
                }
            };
            map.insert(guid.to_string(), axis);
        }
    }
    map
}

fn extract_rect_uv_exprs(
    sketch: &[Value],
    vars: &HashMap<String, f64>,
) -> Option<(String, String, String, String)> {
    if sketch.len() != 4 {
        return None;
    }
    let mut u_vals: Vec<(f64, String)> = Vec::new();
    let mut v_vals: Vec<(f64, String)> = Vec::new();

    for seg in sketch {
        if seg.get("arc").is_some() || seg.get("radius").is_some() || seg.get("centre").is_some() {
            return None;
        }
        let s = seg.get("start")?.as_array()?;
        let e = seg.get("end")?.as_array()?;
        if s.len() < 2 || e.len() < 2 {
            return None;
        }
        let su = eval_simple_expr(&s[0], vars)?;
        let sv = eval_simple_expr(&s[1], vars)?;
        let eu = eval_simple_expr(&e[0], vars)?;
        let ev = eval_simple_expr(&e[1], vars)?;
        // Must be axis-aligned in sketch UV
        if (eu - su).abs() > 0.2 && (ev - sv).abs() > 0.2 {
            return None;
        }
        let su_str = value_to_expr_string(&s[0])?;
        let sv_str = value_to_expr_string(&s[1])?;
        let eu_str = value_to_expr_string(&e[0])?;
        let ev_str = value_to_expr_string(&e[1])?;

        for (uv, us) in [(su, su_str), (eu, eu_str)] {
            if !u_vals.iter().any(|(x, _)| (x - uv).abs() < 0.2) {
                u_vals.push((uv, us));
            }
        }
        for (vv, vs) in [(sv, sv_str), (ev, ev_str)] {
            if !v_vals.iter().any(|(y, _)| (y - vv).abs() < 0.2) {
                v_vals.push((vv, vs));
            }
        }
    }

    if u_vals.len() != 2 || v_vals.len() != 2 {
        return None;
    }
    u_vals.sort_by(|a, b| a.0.total_cmp(&b.0));
    v_vals.sort_by(|a, b| a.0.total_cmp(&b.0));
    if (u_vals[1].0 - u_vals[0].0) < 0.5 || (v_vals[1].0 - v_vals[0].0) < 0.5 {
        return None;
    }
    Some((
        u_vals[0].1.clone(),
        u_vals[1].1.clone(),
        v_vals[0].1.clone(),
        v_vals[1].1.clone(),
    ))
}

fn eval_form_box_for_vars(
    form: &Value,
    plane_axes: &HashMap<String, PlaneAxis>,
    vars: &HashMap<String, f64>,
) -> Option<[f64; 6]> {
    let sketch = form.get("sketch")?.as_array()?;
    let host_guid = form
        .get("host")
        .and_then(|h| h.get("plane"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let axis = plane_axes.get(host_guid).copied().unwrap_or(PlaneAxis::Xy);
    let from_v = eval_simple_expr(form.get("from")?, vars)?;
    let to_v = eval_simple_expr(form.get("to")?, vars)?;

    let mut min_u = f64::INFINITY;
    let mut max_u = f64::NEG_INFINITY;
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for seg in sketch {
        for key in ["start", "end"] {
            if let Some(arr) = seg.get(key).and_then(Value::as_array) {
                if arr.len() >= 2 {
                    if let (Some(u), Some(v)) = (eval_simple_expr(&arr[0], vars), eval_simple_expr(&arr[1], vars)) {
                        min_u = min_u.min(u);
                        max_u = max_u.max(u);
                        min_v = min_v.min(v);
                        max_v = max_v.max(v);
                    }
                }
            }
        }
    }
    if !min_u.is_finite() || !min_v.is_finite() {
        return None;
    }
    let (x0, x1, y0, y1, z0, z1) = match axis {
        PlaneAxis::Xy => (min_u, max_u, min_v, max_v, from_v.min(to_v), from_v.max(to_v)),
        PlaneAxis::Xz => (min_u, max_u, (-to_v).min(-from_v), (-to_v).max(-from_v), min_v, max_v),
        PlaneAxis::Yz => (from_v.min(to_v), from_v.max(to_v), min_u, max_u, min_v, max_v),
    };
    Some([x0, x1, y0, y1, z0, z1])
}

fn boxes_overlap(a: &[f64; 6], b: &[f64; 6]) -> bool {
    let eps = 0.1;
    (a[1] - b[0]) > eps
        && (b[1] - a[0]) > eps
        && (a[3] - b[2]) > eps
        && (b[3] - a[2]) > eps
        && (a[5] - b[4]) > eps
        && (b[5] - a[4]) > eps
}

fn infer_form_subcategory(
    bc_cat: &str,
    mat_param: Option<&str>,
    mat_name: Option<&str>,
) -> Option<&'static str> {
    if bc_cat != "door" && bc_cat != "window" {
        return None;
    }
    if let Some(mn) = mat_name {
        if mn.to_ascii_lowercase().contains("glass") {
            return Some("glass");
        }
    }
    if let Some(mp) = mat_param {
        let low = mp.to_ascii_lowercase();
        if low.contains("frame") {
            return Some("frame");
        }
        if low.contains("leaf") || low.contains("panel") {
            return Some("panel");
        }
        if low.contains("glass") || low.contains("glaz") {
            return Some("glass");
        }
    }
    None
}

fn extract_parametric_family_spec(
    fam_val: &Value,
    bc_cat: &str,
    default_vars: &HashMap<String, f64>,
    material_param_names: &HashSet<String>,
    guid_to_name: &HashMap<String, String>,
) -> Option<Value> {
    let forms_arr = fam_val.get("forms").and_then(Value::as_array)?;
    if forms_arr.is_empty() {
        return None;
    }

    let plane_axes = extract_plane_axes(fam_val);
    let mut forms_out: Vec<Value> = Vec::with_capacity(forms_arr.len());
    let mut prior_solids: Vec<(String, [f64; 6])> = Vec::new();

    for (idx, form) in forms_arr.iter().enumerate() {
        let form_id = format!("form_{}", idx);
        let is_void = form.get("void").and_then(Value::as_bool).unwrap_or(false);
        let host_guid = form
            .get("host")
            .and_then(|h| h.get("plane"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let axis = plane_axes.get(host_guid).copied().unwrap_or(PlaneAxis::Xy);

        let raw_mat = form.get("material").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let (mat_param, mat_name) = match raw_mat {
            Some(m) if material_param_names.contains(m) => (Some(m.to_string()), None),
            Some(m) => {
                let resolved = guid_to_name.get(m).cloned().unwrap_or_else(|| m.to_string());
                (None, Some(resolved))
            }
            None => (None, None),
        };
        let subcat = infer_form_subcategory(bc_cat, mat_param.as_deref(), mat_name.as_deref());
        let visible_expr = form
            .get("visible")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let eval_bbox = eval_form_box_for_vars(form, &plane_axes, default_vars);
        let mut cuts_ids: Vec<String> = Vec::new();
        if is_void {
            if let Some(vb) = eval_bbox {
                for (sid, sb) in &prior_solids {
                    if boxes_overlap(&vb, sb) {
                        cuts_ids.push(sid.clone());
                    }
                }
            }
        } else if let Some(sb) = eval_bbox {
            prior_solids.push((form_id.clone(), sb));
        }

        let sketch = form.get("sketch").and_then(Value::as_array);
        let rect_uv = sketch.and_then(|sk| extract_rect_uv_exprs(sk, default_vars));
        let from_str = form.get("from").and_then(value_to_expr_string);
        let to_str = form.get("to").and_then(value_to_expr_string);

        if let (Some((u0, u1, v0, v1)), Some(f_expr), Some(t_expr)) = (rect_uv, from_str, to_str) {
            let (mut x0, mut x1, mut y0, mut y1, mut z0, mut z1) = match axis {
                PlaneAxis::Xy => (u0, u1, v0, v1, f_expr, t_expr),
                PlaneAxis::Xz => (u0, u1, negate_expr(&t_expr), negate_expr(&f_expr), v0, v1),
                PlaneAxis::Yz => (f_expr, t_expr, u0, u1, v0, v1),
            };

            // Ensure min < max ordering under default values
            if let (Some(a), Some(b)) = (
                eval_simple_expr(&Value::String(x0.clone()), default_vars),
                eval_simple_expr(&Value::String(x1.clone()), default_vars),
            ) {
                if a > b {
                    std::mem::swap(&mut x0, &mut x1);
                }
            }
            if let (Some(a), Some(b)) = (
                eval_simple_expr(&Value::String(y0.clone()), default_vars),
                eval_simple_expr(&Value::String(y1.clone()), default_vars),
            ) {
                if a > b {
                    std::mem::swap(&mut y0, &mut y1);
                }
            }
            if let (Some(a), Some(b)) = (
                eval_simple_expr(&Value::String(z0.clone()), default_vars),
                eval_simple_expr(&Value::String(z1.clone()), default_vars),
            ) {
                if a > b {
                    std::mem::swap(&mut z0, &mut z1);
                }
            }

            let mut fo = Map::new();
            fo.insert("id".to_string(), json!(form_id));
            fo.insert("kind".to_string(), json!("box_extrusion"));
            fo.insert("is_void".to_string(), json!(is_void));
            if !cuts_ids.is_empty() {
                fo.insert("cuts_form_ids".to_string(), json!(cuts_ids));
            }
            fo.insert("x0".to_string(), json!(x0));
            fo.insert("x1".to_string(), json!(x1));
            fo.insert("y0".to_string(), json!(y0));
            fo.insert("y1".to_string(), json!(y1));
            fo.insert("z0".to_string(), json!(z0));
            fo.insert("z1".to_string(), json!(z1));
            if let Some(vis) = visible_expr {
                fo.insert("visible".to_string(), json!(vis));
            }
            if let Some(mp) = mat_param {
                fo.insert("material_param".to_string(), json!(mp));
            }
            if let Some(mn) = mat_name {
                fo.insert("material".to_string(), json!(mn));
            }
            if let Some(sc) = subcat {
                fo.insert("subcategory".to_string(), json!(sc));
            }
            if let Some(bb) = eval_bbox {
                fo.insert(
                    "fallback_mesh".to_string(),
                    build_box_mesh_bounds(bb[0], bb[1], bb[2], bb[3], bb[4], bb[5]),
                );
            }
            forms_out.push(Value::Object(fo));
        } else if let Some(bb) = eval_bbox {
            let mut fo = Map::new();
            fo.insert("id".to_string(), json!(form_id));
            fo.insert("kind".to_string(), json!("polygon_extrusion"));
            fo.insert("is_void".to_string(), json!(is_void));
            if let Some(mp) = mat_param {
                fo.insert("material_param".to_string(), json!(mp));
            }
            if let Some(mn) = mat_name {
                fo.insert("material".to_string(), json!(mn));
            }
            fo.insert(
                "fallback_mesh".to_string(),
                build_box_mesh_bounds(bb[0], bb[1], bb[2], bb[3], bb[4], bb[5]),
            );
            forms_out.push(Value::Object(fo));
        }
    }

    if forms_out.is_empty() {
        return None;
    }

    // Preserve parametric 2D symbolic curves (exact formulas for flexing Door swings!)
    let mut param_syms: Vec<Value> = Vec::new();
    if let Some(syms) = fam_val.get("symbols").and_then(Value::as_array) {
        for sym in syms {
            let subcat = sym.get("subcategory").and_then(Value::as_str);
            if let Some(line_arr) = sym.get("line").and_then(Value::as_array) {
                if line_arr.len() == 2 {
                    if let (Some(a), Some(b)) = (line_arr[0].as_array(), line_arr[1].as_array()) {
                        if a.len() >= 2 && b.len() >= 2 {
                            if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                                value_to_expr_string(&a[0]),
                                value_to_expr_string(&a[1]),
                                value_to_expr_string(&b[0]),
                                value_to_expr_string(&b[1]),
                            ) {
                                let mut so = Map::new();
                                so.insert("type".to_string(), json!("line"));
                                so.insert("x0".to_string(), json!(x0));
                                so.insert("y0".to_string(), json!(y0));
                                so.insert("x1".to_string(), json!(x1));
                                so.insert("y1".to_string(), json!(y1));
                                if let Some(sc) = subcat {
                                    so.insert("subcategory".to_string(), json!(sc));
                                }
                                param_syms.push(Value::Object(so));
                            }
                        }
                    }
                }
            } else if let Some(arc_obj) = sym.get("arc").and_then(Value::as_object) {
                if let Some(c_arr) = arc_obj.get("centre").and_then(Value::as_array) {
                    if c_arr.len() >= 2 {
                        if let (Some(cx), Some(cy), Some(rad)) = (
                            value_to_expr_string(&c_arr[0]),
                            value_to_expr_string(&c_arr[1]),
                            arc_obj.get("radius").and_then(value_to_expr_string),
                        ) {
                            let mut so = Map::new();
                            so.insert("type".to_string(), json!("arc"));
                            so.insert("cx".to_string(), json!(cx));
                            so.insert("cy".to_string(), json!(cy));
                            so.insert("radius".to_string(), json!(rad));
                            so.insert(
                                "start_deg".to_string(),
                                json!(arc_obj.get("from").and_then(Value::as_f64).unwrap_or(0.0)),
                            );
                            so.insert(
                                "end_deg".to_string(),
                                json!(arc_obj.get("to").and_then(Value::as_f64).unwrap_or(90.0)),
                            );
                            if let Some(sc) = subcat {
                                so.insert("subcategory".to_string(), json!(sc));
                            }
                            param_syms.push(Value::Object(so));
                        }
                    }
                }
            }
        }
    }

    let mut spec = Map::new();
    spec.insert("forms".to_string(), Value::Array(forms_out));
    if !param_syms.is_empty() {
        spec.insert("symbols_2d".to_string(), Value::Array(param_syms));
    }
    spec.insert("flex_tolerance_mm".to_string(), json!(5.0));
    Some(Value::Object(spec))
}

fn eval_simple_expr(val: &Value, vars: &HashMap<String, f64>) -> Option<f64> {
    if let Some(n) = val.as_f64() {
        return Some(n);
    }
    let expr = val.as_str()?.trim();
    if let Ok(n) = expr.parse::<f64>() {
        return Some(n);
    }
    // Lightweight recursive-descent evaluator for BIMCraft starter formulas like
    // "-Width / 2 + Frame Width" or "Width - 2 * Frame Width".
    let mut replaced = expr.to_string();
    // Sort variable names longest-first to avoid partial matches ("Width" inside "Frame Width").
    let mut names: Vec<(&String, &f64)> = vars.iter().collect();
    names.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    for (k, v) in names {
        if replaced.contains(k.as_str()) {
            replaced = replaced.replace(k.as_str(), &format!("({:.6})", v));
        }
    }
    eval_arith(&replaced)
}

fn eval_arith(s: &str) -> Option<f64> {
    let tokens = tokenize_arith(s)?;
    let mut pos = 0usize;
    let val = parse_add_sub(&tokens, &mut pos)?;
    if pos == tokens.len() && val.is_finite() {
        Some(val)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
enum ArithTok {
    Num(f64),
    Ident(String),
    Comma,
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
}

fn tokenize_arith(s: &str) -> Option<Vec<ArithTok>> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '+' => {
                out.push(ArithTok::Plus);
                i += 1;
            }
            '-' => {
                out.push(ArithTok::Minus);
                i += 1;
            }
            '*' => {
                out.push(ArithTok::Star);
                i += 1;
            }
            '/' => {
                out.push(ArithTok::Slash);
                i += 1;
            }
            '(' => {
                out.push(ArithTok::LParen);
                i += 1;
            }
            ')' => {
                out.push(ArithTok::RParen);
                i += 1;
            }
            ',' => {
                out.push(ArithTok::Comma);
                i += 1;
            }
            '0'..='9' | '.' => {
                let start = i;
                while i < bytes.len() && ((bytes[i] as char).is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                let num: f64 = s[start..i].parse().ok()?;
                out.push(ArithTok::Num(num));
            }
            'a'..='z' | 'A'..='Z' | '_' => {
                let start = i;
                while i < bytes.len()
                    && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_')
                {
                    i += 1;
                }
                out.push(ArithTok::Ident(s[start..i].to_ascii_lowercase()));
            }
            _ => return None,
        }
    }
    Some(out)
}

fn parse_add_sub(toks: &[ArithTok], pos: &mut usize) -> Option<f64> {
    let mut lhs = parse_mul_div(toks, pos)?;
    while *pos < toks.len() {
        match toks[*pos] {
            ArithTok::Plus => {
                *pos += 1;
                lhs += parse_mul_div(toks, pos)?;
            }
            ArithTok::Minus => {
                *pos += 1;
                lhs -= parse_mul_div(toks, pos)?;
            }
            _ => break,
        }
    }
    Some(lhs)
}

fn parse_mul_div(toks: &[ArithTok], pos: &mut usize) -> Option<f64> {
    let mut lhs = parse_unary(toks, pos)?;
    while *pos < toks.len() {
        match toks[*pos] {
            ArithTok::Star => {
                *pos += 1;
                lhs *= parse_unary(toks, pos)?;
            }
            ArithTok::Slash => {
                *pos += 1;
                let rhs = parse_unary(toks, pos)?;
                if rhs.abs() < 1e-12 {
                    return None;
                }
                lhs /= rhs;
            }
            _ => break,
        }
    }
    Some(lhs)
}

fn parse_unary(toks: &[ArithTok], pos: &mut usize) -> Option<f64> {
    if *pos >= toks.len() {
        return None;
    }
    match toks[*pos] {
        ArithTok::Plus => {
            *pos += 1;
            parse_unary(toks, pos)
        }
        ArithTok::Minus => {
            *pos += 1;
            Some(-parse_unary(toks, pos)?)
        }
        ArithTok::Num(n) => {
            *pos += 1;
            Some(n)
        }
        ArithTok::Ident(ref name) => {
            let fn_name = name.clone();
            *pos += 1;
            match toks.get(*pos) {
                Some(ArithTok::LParen) => *pos += 1,
                _ => return None,
            }
            let first = parse_add_sub(toks, pos)?;
            match fn_name.as_str() {
                "abs" => {
                    if !matches!(toks.get(*pos), Some(ArithTok::RParen)) {
                        return None;
                    }
                    *pos += 1;
                    Some(first.abs())
                }
                "sqrt" => {
                    if !matches!(toks.get(*pos), Some(ArithTok::RParen)) || first < 0.0 {
                        return None;
                    }
                    *pos += 1;
                    Some(first.sqrt())
                }
                "min" | "max" => {
                    if !matches!(toks.get(*pos), Some(ArithTok::Comma)) {
                        return None;
                    }
                    *pos += 1;
                    let second = parse_add_sub(toks, pos)?;
                    if !matches!(toks.get(*pos), Some(ArithTok::RParen)) {
                        return None;
                    }
                    *pos += 1;
                    Some(if fn_name == "min" { first.min(second) } else { first.max(second) })
                }
                _ => None,
            }
        }
        ArithTok::LParen => {
            *pos += 1;
            let inner = parse_add_sub(toks, pos)?;
            match toks.get(*pos) {
                Some(ArithTok::RParen) => {
                    *pos += 1;
                    Some(inner)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

pub fn convert_bimc_file(
    path: &Path,
    family_map: Option<&FamilyMapFile>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
) -> Result<Value, CliError> {
    let project = read_bimc_json(path)?;
    convert_bimc_project(
        &project,
        Some(path),
        family_map,
        origin_mode,
        only_ids,
        include_unused_families,
    )
}

pub fn convert_bimc_project(
    project: &Value,
    source_path: Option<&Path>,
    family_map: Option<&FamilyMapFile>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
) -> Result<Value, CliError> {
    let root = project.as_object().ok_or_else(|| {
        CliError::validation(
            "INVALID_BIMC",
            "BIMCraft project root must be a JSON object.",
            "Pass a valid .bimc project file.",
            None,
        )
    })?;

    let project_uid = root
        .get("uid")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => "default".to_string(),
        })
        .unwrap_or_else(|| "default".to_string());
    let source_id = format!("bimcraft:{}", sanitize_key_token(&project_uid));

    // 1. Build GUID -> (kind, name) index from `library`
    let mut guid_to_name: HashMap<String, String> = HashMap::new();
    let mut guid_to_kind: HashMap<String, String> = HashMap::new();
    if let Some(lib_obj) = root.get("library").and_then(Value::as_object) {
        for entry in lib_obj.values() {
            if let (Some(g), Some(n)) = (
                entry.get("guid").and_then(Value::as_str),
                entry.get("name").and_then(Value::as_str),
            ) {
                guid_to_name.insert(g.to_string(), n.to_string());
                if let Some(k) = entry.get("kind").and_then(Value::as_str) {
                    guid_to_kind.insert(g.to_string(), k.to_string());
                }
            }
        }
    }

    // 2. Materials
    let mut materials_out: Vec<Value> = Vec::new();
    if let Some(mats_obj) = root.get("materials").and_then(Value::as_object) {
        for (mat_name, mat_val) in mats_obj {
            let mut m = Map::new();
            m.insert("name".to_string(), json!(mat_name));
            if let Some(rgb) = mat_val.get("color").and_then(Value::as_array) {
                if rgb.len() == 3 {
                    m.insert("color_rgb".to_string(), Value::Array(rgb.clone()));
                }
            }
            if let Some(tr) = mat_val.get("transparency").and_then(Value::as_f64) {
                let pct = if tr <= 1.0 && tr > 0.0 {
                    (tr * 100.0).round() as i64
                } else {
                    tr.round() as i64
                };
                m.insert("transparency".to_string(), json!(pct.clamp(0, 100)));
            }
            if let Some(d) = mat_val.get("density").and_then(Value::as_f64) {
                if d >= 0.0 {
                    m.insert("density_kg_m3".to_string(), json!(d));
                }
            }
            materials_out.push(Value::Object(m));
        }
    }

    // 3. Compound System Types (`types.wall`, `types.floor`, `types.roof`, `types.ceiling`)
    let mut system_types_out: Vec<Value> = Vec::new();
    let mut curtain_wall_types: HashMap<String, (Vec<f64>, Vec<f64>)> = HashMap::new();
    if let Some(types_obj) = root.get("types").and_then(Value::as_object) {
        for sys_kind in ["wall", "floor", "roof", "ceiling"] {
            if let Some(kind_map) = types_obj.get(sys_kind).and_then(Value::as_object) {
                for (t_name, t_val) in kind_map {
                    if sys_kind == "wall" {
                        if let Some(curtain) = t_val.get("curtain").and_then(Value::as_object) {
                            let u_seg = curtain
                                .get("columns")
                                .and_then(|c| c.get("segments"))
                                .and_then(Value::as_array)
                                .map(|a| a.iter().filter_map(Value::as_f64).collect::<Vec<_>>())
                                .unwrap_or_default();
                            let v_seg = curtain
                                .get("rows")
                                .and_then(|r| r.get("segments"))
                                .and_then(Value::as_array)
                                .map(|a| a.iter().filter_map(Value::as_f64).collect::<Vec<_>>())
                                .unwrap_or_default();
                            curtain_wall_types.insert(t_name.clone(), (u_seg, v_seg));
                            continue;
                        }
                    }

                    let mut st = Map::new();
                    st.insert("kind".to_string(), json!(sys_kind));
                    st.insert("name".to_string(), json!(t_name));
                    if let Some(th) = t_val.get("thickness").and_then(Value::as_f64) {
                        if th > 0.0 {
                            st.insert("thickness_mm".to_string(), json!(th));
                        }
                    }
                    if let Some(layers) = t_val.get("layers").and_then(Value::as_array) {
                        let mut out_layers = Vec::new();
                        for l in layers {
                            let fn_raw = l
                                .get("function")
                                .and_then(Value::as_str)
                                .unwrap_or("structure")
                                .to_ascii_lowercase();
                            let norm_fn = match fn_raw.as_str() {
                                "structure" | "substrate" | "thermal" | "membrane" | "finish"
                                | "finish1" | "finish2" => fn_raw,
                                "insulation" => "thermal".to_string(),
                                _ => "structure".to_string(),
                            };
                            let thick = l.get("thickness").and_then(Value::as_f64).unwrap_or(0.0);
                            let mut lo = Map::new();
                            lo.insert("function".to_string(), json!(norm_fn));
                            lo.insert("thickness_mm".to_string(), json!(thick.max(0.0)));
                            if let Some(m_ref) = l.get("material").and_then(Value::as_str) {
                                let resolved = guid_to_name
                                    .get(m_ref)
                                    .cloned()
                                    .unwrap_or_else(|| m_ref.to_string());
                                lo.insert("material".to_string(), json!(resolved));
                            }
                            if l.get("variable").and_then(Value::as_bool).unwrap_or(false) {
                                lo.insert("variable".to_string(), json!(true));
                            }
                            out_layers.push(Value::Object(lo));
                        }
                        if !out_layers.is_empty() {
                            st.insert("layers".to_string(), Value::Array(out_layers));
                        }
                    }
                    system_types_out.push(Value::Object(st));
                }
            }
        }
    }

    // 4. First pass over `elements`: collect levels and walls for cross-references
    let elements_map = root
        .get("elements")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            CliError::validation(
                "MISSING_ELEMENTS",
                "BIMCraft project.json does not contain an 'elements' object.",
                "Verify the .bimc project file.",
                None,
            )
        })?;

    // Sort element keys numerically when possible for deterministic output
    let mut sorted_entries: Vec<(&String, &Value)> = elements_map.iter().collect();
    sorted_entries.sort_by(|a, b| {
        let na = a.0.parse::<u64>().ok();
        let nb = b.0.parse::<u64>().ok();
        match (na, nb) {
            (Some(x), Some(y)) => x.cmp(&y),
            _ => a.0.cmp(b.0),
        }
    });

    let mut levels_by_guid: HashMap<String, LevelInfo> = HashMap::new();
    let mut default_level_name = "Level 1".to_string();
    let mut default_level_elev = 0.0f64;

    for (id_str, el) in &sorted_entries {
        if el.get("category").and_then(Value::as_str) == Some("level") {
            let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
            let name = el
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Level 1")
                .to_string();
            let elev = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0);
            let sk = format!("bimcraft/level/{}", short_guid_slug(guid, id_str));
            if levels_by_guid.is_empty() {
                default_level_name = name.clone();
                default_level_elev = elev;
            }
            levels_by_guid.insert(
                guid.to_string(),
                LevelInfo {
                    sync_key: sk,
                    name,
                    elevation: elev,
                },
            );
        }
    }

    let mut walls_by_guid: HashMap<String, WallInfo> = HashMap::new();
    for (id_str, el) in &sorted_entries {
        if el.get("category").and_then(Value::as_str) == Some("wall") {
            let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
            let start = get_point2(el.get("start")).unwrap_or([0.0, 0.0]);
            let end = get_point2(el.get("end")).unwrap_or([1000.0, 0.0]);
            let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
            let (lvl_name, lvl_elev) = levels_by_guid
                .get(lvl_guid)
                .map(|l| (l.name.clone(), l.elevation))
                .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
            let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
            let sk = format!("bimcraft/wall/{}", short_guid_slug(guid, id_str));
            walls_by_guid.insert(
                guid.to_string(),
                WallInfo {
                    sync_key: sk,
                    start,
                    end,
                    level_name: lvl_name,
                    level_elev: lvl_elev,
                    base_offset,
                },
            );
        }
    }

    // Helper: resolve origin offset when --origin project_base is requested
    let origin_shift = if origin_mode.eq_ignore_ascii_case("project_base") {
        root.get("coordinates")
            .and_then(|c| c.get("base"))
            .and_then(Value::as_array)
            .and_then(|a| {
                if a.len() == 3 {
                    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
                } else {
                    None
                }
            })
            .unwrap_or([0.0, 0.0, 0.0])
    } else {
        [0.0, 0.0, 0.0]
    };

    let mut elements_out: Vec<Value> = Vec::new();
    let mut referenced_families: BTreeSet<String> = BTreeSet::new();
    let mut diagnostics_out: Vec<Value> = Vec::new();
    let mut skipped_non_model = 0usize;

    for (id_str, el) in &sorted_entries {
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();

        // Always include levels & walls referenced by selected items if filter is active
        if let Some(filter) = only_ids {
            if !filter.contains(*id_str) && cat != "level" && cat != "wall" {
                continue;
            }
        }

        let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
        let slug = short_guid_slug(guid, id_str);

        match cat.as_str() {
            "level" => {
                let info = &levels_by_guid[guid];
                elements_out.push(json!({
                    "sync_key": info.sync_key,
                    "kind": "level",
                    "name": info.name,
                    "elevation": info.elevation - origin_shift[2],
                    "extensions": { "bimcraft_id": id_str, "bimcraft_guid": guid }
                }));
            }
            "grid" => {
                if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end")))
                {
                    let name = el.get("name").and_then(Value::as_str).unwrap_or(id_str);
                    elements_out.push(json!({
                        "sync_key": format!("bimcraft/grid/{}", slug),
                        "kind": "grid",
                        "name": name,
                        "curve": {
                            "type": "line",
                            "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], 0.0],
                            "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], 0.0],
                        },
                        "extensions": { "bimcraft_id": id_str, "bimcraft_guid": guid }
                    }));
                }
            }
            "wall" => {
                if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end")))
                {
                    let winfo = &walls_by_guid[guid];
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| "Generic - 200mm".to_string());
                    let top_level = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .and_then(|g| levels_by_guid.get(g))
                        .map(|l| l.name.clone());
                    let height = el.get("height").and_then(Value::as_f64).unwrap_or(3000.0);
                    let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let z = winfo.level_elev + base_offset - origin_shift[2];

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(winfo.sync_key));
                    obj.insert("kind".to_string(), json!("wall"));
                    obj.insert("name".to_string(), json!(format!("Wall {}", id_str)));
                    obj.insert("level".to_string(), json!(winfo.level_name));
                    if let Some(tl) = top_level {
                        obj.insert("top_level".to_string(), json!(tl));
                    }
                    obj.insert("height".to_string(), json!(height.max(100.0)));
                    obj.insert("base_offset".to_string(), json!(base_offset));
                    obj.insert("top_offset".to_string(), json!(top_offset));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert(
                        "curve".to_string(),
                        json!({
                            "type": "line",
                            "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], z],
                            "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], z],
                        }),
                    );

                    if let Some((u_segs, v_segs)) = curtain_wall_types.get(&type_name) {
                        let wall_len = (e[0] - s[0]).hypot(e[1] - s[1]);
                        if let Some(&step_u) = u_segs.first() {
                            if step_u > 50.0 && wall_len > step_u {
                                let mut u_offs = Vec::new();
                                let mut cur = step_u;
                                while cur < wall_len - 50.0 {
                                    u_offs.push(cur);
                                    cur += step_u;
                                }
                                if !u_offs.is_empty() {
                                    obj.insert("curtain_u_offsets".to_string(), json!(u_offs));
                                }
                            }
                        }
                        if let Some(&step_v) = v_segs.first() {
                            if step_v > 50.0 && height > step_v {
                                let mut v_offs = Vec::new();
                                let mut cur = step_v;
                                while cur < height - 50.0 {
                                    v_offs.push(cur);
                                    cur += step_v;
                                }
                                if !v_offs.is_empty() {
                                    obj.insert("curtain_v_offsets".to_string(), json!(v_offs));
                                }
                            }
                        }
                    }

                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "floor" | "roof" | "ceiling" => {
                let pts: Vec<[f64; 2]> = el
                    .get("boundary")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|p| get_point2(Some(p)))
                            .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                            .collect()
                    })
                    .unwrap_or_default();
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                let offset = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                let z = lvl_elev + offset - origin_shift[2];

                if let Some(loop_curves) = polygon_to_curve_loop(&pts, z) {
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| format!("Generic - {}", cat));

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(format!("bimcraft/{}/{}", cat, slug)));
                    obj.insert("kind".to_string(), json!(cat));
                    obj.insert("name".to_string(), json!(format!("{} {}", cat, id_str)));
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert("offset".to_string(), json!(offset));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert("boundary".to_string(), Value::Array(loop_curves));
                    if cat == "roof" {
                        if let Some(slope) = el.get("slope").and_then(Value::as_f64) {
                            if (0.0..90.0).contains(&slope) {
                                obj.insert("slope_deg".to_string(), json!(slope));
                            }
                        }
                    }
                    if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                        let mut out_ops = Vec::new();
                        for op in openings {
                            let opts: Vec<[f64; 2]> = op
                                .as_array()
                                .map(|a| {
                                    a.iter()
                                        .filter_map(|p| get_point2(Some(p)))
                                        .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                                        .collect()
                                })
                                .unwrap_or_default();
                            if let Some(op_loop) = polygon_to_curve_loop(&opts, z) {
                                out_ops.push(Value::Array(op_loop));
                            }
                        }
                        if !out_ops.is_empty() {
                            obj.insert("openings".to_string(), Value::Array(out_ops));
                        }
                    }
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "door" | "window" => {
                let host_guid = el.get("host").and_then(Value::as_str).unwrap_or("");
                if let Some(wall) = walls_by_guid.get(host_guid) {
                    let dx = wall.end[0] - wall.start[0];
                    let dy = wall.end[1] - wall.start[1];
                    let len = dx.hypot(dy).max(1e-6);
                    let ux = dx / len;
                    let uy = dy / len;
                    let offset = el.get("offset").and_then(Value::as_f64).unwrap_or(len * 0.5);
                    let sill = el.get("sill").and_then(Value::as_f64).unwrap_or(0.0);
                    let px = wall.start[0] + ux * offset - origin_shift[0];
                    let py = wall.start[1] + uy * offset - origin_shift[1];
                    let sill_above_level = wall.base_offset + sill;
                    let pz = wall.level_elev + sill_above_level - origin_shift[2];

                    let fam_guid = el.get("family").and_then(Value::as_str).unwrap_or("");
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let fam_name = guid_to_name
                        .get(fam_guid)
                        .cloned()
                        .unwrap_or_else(|| if cat == "door" { "Single Door".to_string() } else { "Fixed Window".to_string() });
                    let raw_type = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| "Default".to_string());
                    let type_name = strip_family_prefix(&fam_name, &raw_type).to_string();
                    let fam_ref = format!("{}/{}", source_id, sanitize_key_token(&fam_name));
                    referenced_families.insert(fam_name.clone());

                    let flip_facing = el.get("flip_facing").and_then(Value::as_bool).unwrap_or(false);
                    let flip_hand = el.get("flip_hand").and_then(Value::as_bool).unwrap_or(false);
                    // Wall exterior normal is left of start->end = (-uy, ux)
                    let f_sign = if flip_facing { -1.0 } else { 1.0 };
                    let h_sign = if flip_hand { -1.0 } else { 1.0 };

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(format!("bimcraft/{}/{}", cat, slug)));
                    obj.insert("kind".to_string(), json!("family_instance"));
                    obj.insert("name".to_string(), json!(format!("{} {}", fam_name, type_name)));
                    obj.insert("family_ref".to_string(), json!(fam_ref));
                    obj.insert("type_ref".to_string(), json!(type_name));
                    obj.insert("family_name".to_string(), json!(fam_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert("level".to_string(), json!(wall.level_name));
                    obj.insert("host_sync_key".to_string(), json!(wall.sync_key));
                    obj.insert("location".to_string(), json!([px, py, pz]));
                    obj.insert("sill_height".to_string(), json!(sill_above_level));
                    obj.insert("facing".to_string(), json!([-uy * f_sign, ux * f_sign, 0.0]));
                    obj.insert("hand".to_string(), json!([ux * h_sign, uy * h_sign, 0.0]));
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid, "bimcraft_category": cat }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "component" => {
                if let Some(at) = get_point2(el.get("at")) {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let offset = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let angle = el.get("angle").and_then(Value::as_f64).unwrap_or(0.0);

                    let fam_guid = el.get("family").and_then(Value::as_str).unwrap_or("");
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let fam_name = guid_to_name
                        .get(fam_guid)
                        .cloned()
                        .unwrap_or_else(|| "GenericComponent".to_string());
                    let raw_type = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| "Default".to_string());
                    let type_name = strip_family_prefix(&fam_name, &raw_type).to_string();
                    let fam_ref = format!("{}/{}", source_id, sanitize_key_token(&fam_name));
                    referenced_families.insert(fam_name.clone());

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(format!("bimcraft/comp/{}", slug)));
                    obj.insert("kind".to_string(), json!("family_instance"));
                    obj.insert("name".to_string(), json!(format!("{} {}", fam_name, type_name)));
                    obj.insert("family_ref".to_string(), json!(fam_ref));
                    obj.insert("type_ref".to_string(), json!(type_name));
                    obj.insert("family_name".to_string(), json!(fam_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert(
                        "location".to_string(),
                        json!([
                            at[0] - origin_shift[0],
                            at[1] - origin_shift[1],
                            lvl_elev + offset - origin_shift[2]
                        ]),
                    );
                    obj.insert("rotation_deg".to_string(), json!(angle));
                    if el.get("mirrored").and_then(Value::as_bool).unwrap_or(false) {
                        obj.insert("mirrored".to_string(), json!(true));
                    }
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid, "bimcraft_category": "component" }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "column" | "structuralcolumn" => {
                if let Some(at) = get_point2(el.get("at")) {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let top_level = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .and_then(|g| levels_by_guid.get(g))
                        .map(|l| l.name.clone());
                    let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let height = el.get("height").and_then(Value::as_f64).unwrap_or(3000.0);
                    let angle = el.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| "Rectangular 400 x 400".to_string());

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(format!("bimcraft/col/{}", slug)));
                    obj.insert("kind".to_string(), json!("column"));
                    obj.insert("name".to_string(), json!(format!("Column {}", id_str)));
                    obj.insert("level".to_string(), json!(lvl_name));
                    if let Some(tl) = top_level {
                        obj.insert("top_level".to_string(), json!(tl));
                    }
                    obj.insert("height".to_string(), json!(height.max(100.0)));
                    obj.insert("rotation_deg".to_string(), json!(angle));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert("structural".to_string(), json!(cat == "structuralcolumn"));
                    obj.insert(
                        "base_point".to_string(),
                        json!([
                            at[0] - origin_shift[0],
                            at[1] - origin_shift[1],
                            lvl_elev + base_offset - origin_shift[2]
                        ]),
                    );
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "beam" => {
                if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end")))
                {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let z0 = lvl_elev + el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) - origin_shift[2];
                    let z1 = lvl_elev
                        + el.get("end_offset")
                            .and_then(Value::as_f64)
                            .unwrap_or_else(|| el.get("offset").and_then(Value::as_f64).unwrap_or(0.0))
                        - origin_shift[2];
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| "Steel Beam".to_string());

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(format!("bimcraft/beam/{}", slug)));
                    obj.insert("kind".to_string(), json!("beam"));
                    obj.insert("name".to_string(), json!(format!("Beam {}", id_str)));
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert(
                        "curve".to_string(),
                        json!({
                            "type": "line",
                            "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], z0],
                            "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], z1],
                        }),
                    );
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "pipe" | "duct" | "cabletray" | "conduit" => {
                if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end")))
                {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let off0 = el.get("offset").and_then(Value::as_f64).unwrap_or(2600.0);
                    let off1 = el.get("end_offset").and_then(Value::as_f64).unwrap_or(off0);
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| "Default".to_string());
                    let ir_kind = if cat == "cabletray" { "cable_tray" } else { cat.as_str() };

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(format!("bimcraft/{}/{}", ir_kind, slug)));
                    obj.insert("kind".to_string(), json!(ir_kind));
                    obj.insert("name".to_string(), json!(format!("{} {}", ir_kind, id_str)));
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    if let Some(sys) = el.get("system").and_then(Value::as_str) {
                        if !sys.is_empty() {
                            obj.insert("system_type".to_string(), json!(sys));
                        }
                    }
                    obj.insert(
                        "curve".to_string(),
                        json!({
                            "type": "line",
                            "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], lvl_elev + off0 - origin_shift[2]],
                            "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], lvl_elev + off1 - origin_shift[2]],
                        }),
                    );
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "room" => {
                if let Some(pt) = get_point2(el.get("point")) {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(format!("bimcraft/room/{}", slug)));
                    obj.insert("kind".to_string(), json!("room"));
                    obj.insert(
                        "name".to_string(),
                        json!(el.get("name").and_then(Value::as_str).unwrap_or("Room")),
                    );
                    obj.insert(
                        "number".to_string(),
                        json!(el.get("number").and_then(Value::as_str).unwrap_or(id_str)),
                    );
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert(
                        "location".to_string(),
                        json!([
                            pt[0] - origin_shift[0],
                            pt[1] - origin_shift[1],
                            lvl_elev - origin_shift[2]
                        ]),
                    );
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            // Deliberately skip Element::Nested (avoid 2x schedule double-counting in Revit)
            // and 2D view/sheet/annotation objects (authored natively in Revit/bimplot).
            "nested" | "dimension" | "tag" | "elevation" | "section" | "sheet" | "annotation"
            | "viewport" | "text" | "spot" | "schedule" | "view3d" => {
                skipped_non_model += 1;
            }
            _ => {
                skipped_non_model += 1;
            }
        }
    }

    // 5. Build decoupled `family_definitions[]` for referenced (or all) BIMCraft families
    let mut family_defs_out: Vec<Value> = Vec::new();
    if let Some(fams_obj) = root.get("families").and_then(Value::as_object) {
        let mut fam_names: Vec<&String> = fams_obj.keys().collect();
        fam_names.sort();

        for fam_name in fam_names {
            if !include_unused_families && !referenced_families.contains(fam_name) {
                continue;
            }
            let fam_val = &fams_obj[fam_name];
            let bc_cat = fam_val
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("generic");
            if bc_cat.eq_ignore_ascii_case("title_block")
                || bc_cat.eq_ignore_ascii_case("annotation")
            {
                continue;
            }

            let (revit_cat, hosting) = map_bimcraft_category_to_revit(bc_cat);
            let def_key = format!("{}/{}", source_id, sanitize_key_token(fam_name));

            // Collect parameters & default numeric vars
            let mut default_vars: HashMap<String, f64> = HashMap::new();
            default_vars.insert("Wall Thickness".to_string(), 200.0);
            let mut material_param_names: HashSet<String> = HashSet::new();
            let mut params_out: Vec<Value> = Vec::new();
            if let Some(p_arr) = fam_val.get("parameters").and_then(Value::as_array) {
                for p in p_arr {
                    let Some(p_name) = p.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let p_kind = p.get("kind").and_then(Value::as_str).unwrap_or("length");
                    if p_kind.eq_ignore_ascii_case("material") {
                        material_param_names.insert(p_name.to_string());
                    }
                    let is_inst = p.get("instance").and_then(Value::as_bool).unwrap_or(false);
                    let mut pd = Map::new();
                    pd.insert("key".to_string(), json!(sanitize_key_token(p_name)));
                    pd.insert("name".to_string(), json!(p_name));
                    pd.insert("spec".to_string(), json!(p_kind));
                    pd.insert(
                        "scope".to_string(),
                        json!(if is_inst { "instance" } else { "type" }),
                    );
                    if let Some(shared_guid) = p.get("shared").and_then(Value::as_str) {
                        pd.insert("guid".to_string(), json!(shared_guid));
                    }
                    if let Some(formula) = p.get("formula").and_then(Value::as_str) {
                        pd.insert("formula".to_string(), json!(formula));
                    }
                    if let Some(v) = p.get("value") {
                        if let Some(n) = v.as_f64() {
                            default_vars.insert(p_name.to_string(), n);
                            if p_kind == "length" {
                                pd.insert("default".to_string(), json!({ "value": n, "unit": "mm" }));
                            } else {
                                pd.insert("default".to_string(), json!(n));
                            }
                        } else if let Some(s) = v.as_str() {
                            let resolved = guid_to_name.get(s).cloned().unwrap_or_else(|| s.to_string());
                            pd.insert("default".to_string(), json!(resolved));
                        } else if let Some(b) = v.as_bool() {
                            pd.insert("default".to_string(), json!(b));
                        }
                    }
                    params_out.push(Value::Object(pd));
                }
            }

            // Extract Tier-2 parametric geometry spec (forms + flexing 2D symbols)
            let parametric_val = extract_parametric_family_spec(
                fam_val,
                bc_cat,
                &default_vars,
                &material_param_names,
                &guid_to_name,
            );
            let plane_axes_for_baked = extract_plane_axes(fam_val);

            // Collect types + per-type baked multi-form fallback geometry (Tier 3)
            let mut types_out: Vec<Value> = Vec::new();
            let mut baked_map = Map::new();
            if let Some(t_map) = fam_val.get("types").and_then(Value::as_object) {
                for (t_name, t_vals) in t_map {
                    let mut type_vars = default_vars.clone();
                    let mut out_vals = Map::new();
                    if let Some(tv_obj) = t_vals.as_object() {
                        for (k, v) in tv_obj {
                            if let Some(n) = v.as_f64() {
                                type_vars.insert(k.clone(), n);
                                out_vals.insert(k.clone(), json!({ "value": n, "unit": "mm" }));
                            } else if let Some(s) = v.as_str() {
                                let resolved = guid_to_name.get(s).cloned().unwrap_or_else(|| s.to_string());
                                out_vals.insert(k.clone(), json!(resolved));
                            } else if let Some(b) = v.as_bool() {
                                out_vals.insert(k.clone(), json!(b));
                            }
                        }
                    }
                    let mut evaluated_boxes: Vec<[f64; 6]> = Vec::new();
                    if let Some(forms_arr) = fam_val.get("forms").and_then(Value::as_array) {
                        for form in forms_arr {
                            if form.get("void").and_then(Value::as_bool).unwrap_or(false) {
                                continue;
                            }
                            if let Some(bb) = eval_form_box_for_vars(form, &plane_axes_for_baked, &type_vars) {
                                evaluated_boxes.push(bb);
                            }
                        }
                    }
                    let baked_mesh = if !evaluated_boxes.is_empty() {
                        merge_box_meshes(&evaluated_boxes)
                    } else {
                        let w = type_vars
                            .get("Width")
                            .or_else(|| type_vars.get("Diameter"))
                            .copied()
                            .unwrap_or(600.0);
                        let d = type_vars
                            .get("Depth")
                            .or_else(|| type_vars.get("Thickness"))
                            .or_else(|| type_vars.get("Diameter"))
                            .copied()
                            .unwrap_or(if bc_cat == "door" || bc_cat == "window" { 150.0 } else { 600.0 });
                        let h = type_vars.get("Height").copied().unwrap_or(900.0);
                        build_box_mesh(w, d, h)
                    };

                    baked_map.insert(
                        t_name.clone(),
                        json!({
                            "mesh": baked_mesh,
                        }),
                    );
                    types_out.push(json!({
                        "key": t_name,
                        "name": t_name,
                        "values": Value::Object(out_vals),
                    }));
                }
            }

            // Extract 2D GOST Symbolic Curves (`symbols[]`) evaluated at default dimensions
            let mut symbols_2d_out: Vec<Value> = Vec::new();
            if let Some(syms) = fam_val.get("symbols").and_then(Value::as_array) {
                for sym in syms {
                    let subcat = sym.get("subcategory").and_then(Value::as_str);
                    if let Some(line_arr) = sym.get("line").and_then(Value::as_array) {
                        if line_arr.len() == 2 {
                            let p0 = line_arr[0].as_array();
                            let p1 = line_arr[1].as_array();
                            if let (Some(a), Some(b)) = (p0, p1) {
                                if a.len() >= 2 && b.len() >= 2 {
                                    if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                                        eval_simple_expr(&a[0], &default_vars),
                                        eval_simple_expr(&a[1], &default_vars),
                                        eval_simple_expr(&b[0], &default_vars),
                                        eval_simple_expr(&b[1], &default_vars),
                                    ) {
                                        let mut so = Map::new();
                                        so.insert("type".to_string(), json!("line"));
                                        so.insert("start".to_string(), json!([x0, y0]));
                                        so.insert("end".to_string(), json!([x1, y1]));
                                        if let Some(sc) = subcat {
                                            so.insert("subcategory".to_string(), json!(sc));
                                        }
                                        symbols_2d_out.push(Value::Object(so));
                                    }
                                }
                            }
                        }
                    } else if let Some(arc_obj) = sym.get("arc").and_then(Value::as_object) {
                        if let Some(c_arr) = arc_obj.get("centre").and_then(Value::as_array) {
                            if c_arr.len() >= 2 {
                                if let (Some(cx), Some(cy), Some(r)) = (
                                    eval_simple_expr(&c_arr[0], &default_vars),
                                    eval_simple_expr(&c_arr[1], &default_vars),
                                    arc_obj
                                        .get("radius")
                                        .and_then(|rv| eval_simple_expr(rv, &default_vars)),
                                ) {
                                    if r > 1.0 {
                                        let a0 = arc_obj.get("from").and_then(Value::as_f64).unwrap_or(0.0);
                                        let a1 = arc_obj.get("to").and_then(Value::as_f64).unwrap_or(90.0);
                                        let mut so = Map::new();
                                        so.insert("type".to_string(), json!("arc"));
                                        so.insert("center".to_string(), json!([cx, cy]));
                                        so.insert("radius".to_string(), json!(r));
                                        so.insert("start_deg".to_string(), json!(a0));
                                        so.insert("end_deg".to_string(), json!(a1));
                                        if let Some(sc) = subcat {
                                            so.insert("subcategory".to_string(), json!(sc));
                                        }
                                        symbols_2d_out.push(Value::Object(so));
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Resolve Tier 1 library mapping from `--map family_map.yaml` (exact family name -> category fallback)
            let resolve_val = build_resolve_block(fam_name, bc_cat, family_map);

            let mut fd = Map::new();
            fd.insert("key".to_string(), json!(def_key));
            fd.insert("name".to_string(), json!(fam_name));
            fd.insert("category".to_string(), json!(revit_cat));
            fd.insert("hosting".to_string(), json!(hosting));
            fd.insert("resolve".to_string(), resolve_val);
            fd.insert("parameters".to_string(), Value::Array(params_out));
            fd.insert("types".to_string(), Value::Array(types_out));
            if !symbols_2d_out.is_empty() {
                fd.insert("symbols_2d".to_string(), Value::Array(symbols_2d_out));
            }
            if let Some(param_spec) = parametric_val {
                fd.insert("parametric".to_string(), param_spec);
            }
            if !baked_map.is_empty() {
                fd.insert("baked".to_string(), Value::Object(baked_map));
            }
            family_defs_out.push(Value::Object(fd));
        }
    }

    if skipped_non_model > 0 {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "info",
            "code": "BIMCRAFT_SKIPPED_NON_MODEL",
            "message": format!("Skipped {} non-3D/view/annotation/nested items during BIMCraft -> IR v0.3 conversion.", skipped_non_model),
            "metrics": { "skipped": skipped_non_model }
        }));
    }

    let mut source_obj = Map::new();
    source_obj.insert("id".to_string(), json!(source_id));
    source_obj.insert("tool".to_string(), json!("bimcraft"));
    if let Some(p) = source_path {
        source_obj.insert("file".to_string(), json!(p.display().to_string()));
    }

    let mut extensions = Map::new();
    if let Some(coords) = root.get("coordinates") {
        extensions.insert("bimcraft_coordinates".to_string(), coords.clone());
    }
    if let Some(geo) = root.get("georeference") {
        extensions.insert("georeference".to_string(), geo.clone());
    }

    let mut ir = Map::new();
    ir.insert("schema_version".to_string(), json!("0.3"));
    ir.insert("units".to_string(), json!("mm"));
    ir.insert(
        "coord_system".to_string(),
        json!({
            "origin": if origin_mode.eq_ignore_ascii_case("project_base") { "project_base" } else { "internal" },
            "offset": [0.0, 0.0, 0.0],
            "rotation_deg": 0.0
        }),
    );
    ir.insert("source".to_string(), Value::Object(source_obj));
    if !materials_out.is_empty() {
        ir.insert("materials".to_string(), Value::Array(materials_out));
    }
    if !system_types_out.is_empty() {
        ir.insert("system_types".to_string(), Value::Array(system_types_out));
    }
    if !family_defs_out.is_empty() {
        ir.insert("family_definitions".to_string(), Value::Array(family_defs_out));
    }
    ir.insert("elements".to_string(), Value::Array(elements_out));
    if !diagnostics_out.is_empty() {
        ir.insert("diagnostics".to_string(), Value::Array(diagnostics_out));
    }
    if !extensions.is_empty() {
        ir.insert("extensions".to_string(), Value::Object(extensions));
    }

    Ok(Value::Object(ir))
}

fn attach_bimcraft_params(
    out_el: &mut Map<String, Value>,
    src_el: &Value,
    guid_to_name: &HashMap<String, String>,
) {
    let mut params = Map::new();
    if let Some(mark) = src_el.get("mark").and_then(Value::as_str) {
        if !mark.is_empty() {
            params.insert("Mark".to_string(), json!(mark));
        }
    }
    if let Some(p_obj) = src_el.get("params").and_then(Value::as_object) {
        for (k, v) in p_obj {
            let p_name = guid_to_name.get(k).cloned().unwrap_or_else(|| k.clone());
            if v.is_string() || v.is_number() || v.is_boolean() {
                params.insert(p_name, v.clone());
            }
        }
    }
    if !params.is_empty() {
        out_el.insert("parameters".to_string(), Value::Object(params));
    }
}

fn build_resolve_block(
    fam_name: &str,
    bc_cat: &str,
    family_map: Option<&FamilyMapFile>,
) -> Value {
    let matched_rule = family_map.and_then(|fm| {
        fm.families
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(fam_name))
            .map(|(_, r)| (fm, r))
            .or_else(|| {
                fm.categories
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(bc_cat))
                    .map(|(_, r)| (fm, r))
            })
    });

    if let Some((fm, rule)) = matched_rule {
        let mut r = Map::new();
        let policy: Vec<String> = if rule.policy.is_empty() {
            vec![
                "library".to_string(),
                "parametric".to_string(),
                "baked".to_string(),
            ]
        } else {
            rule.policy.clone()
        };
        r.insert("policy".to_string(), json!(policy));
        if let Some(mid) = &rule.map_id {
            r.insert("map_id".to_string(), json!(mid));
        }
        if let Some(tf) = &rule.target_family {
            r.insert("target_family".to_string(), json!(tf));
        }
        if let Some(tt) = &rule.target_type {
            r.insert("target_type".to_string(), json!(tt));
        }
        if let Some(lp) = &rule.library_path {
            let full = match &fm.library_root {
                Some(root) if !Path::new(lp).is_absolute() => {
                    Path::new(root).join(lp).display().to_string()
                }
                _ => lp.clone(),
            };
            r.insert("library_path".to_string(), json!(full));
        }
        if !rule.param_map.is_empty() {
            r.insert("param_map".to_string(), json!(rule.param_map));
        }
        Value::Object(r)
    } else {
        json!({ "policy": ["library", "parametric", "baked"] })
    }
}

/// Generate a starter `family_map.yaml` seeded from a studio `families.csv` index
/// (`id,lib,rev,status,path,file,title,category,revit_ver,...`).
fn run_init_map(
    csv_path: &Path,
    out_path: &Path,
    revit_ver: &str,
    library_root: Option<&str>,
    json_mode: bool,
) -> Result<u8, CliError> {
    let raw = fs::read_to_string(csv_path).map_err(|e| {
        err_internal(
            "CSV_READ_FAILED",
            format!("Failed reading families CSV '{}': {}", csv_path.display(), e),
            "Pass path to your studio families.csv index.",
            None,
        )
    })?;

    let inferred_root = library_root.map(str::to_string).unwrap_or_else(|| {
        csv_path
            .parent()
            .and_then(Path::parent)
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    });

    let mut map = FamilyMapFile {
        map_version: "0.1".to_string(),
        library_root: if inferred_root.is_empty() {
            None
        } else {
            Some(inferred_root)
        },
        revit_version: Some(revit_ver.to_string()),
        families: BTreeMap::new(),
        categories: BTreeMap::new(),
    };

    let mut lines = raw.lines();
    let header_line = lines.next().unwrap_or("");
    let headers: Vec<String> = parse_csv_row(header_line)
        .into_iter()
        .map(|h| h.trim().trim_start_matches('\u{feff}').to_ascii_lowercase())
        .collect();

    let idx_of = |name: &str| headers.iter().position(|h| h == name);
    let i_id = idx_of("id");
    let i_path = idx_of("path");
    let i_title = idx_of("title");
    let i_cat = idx_of("category");
    let i_ver = idx_of("revit_ver");

    let mut matched_rows = 0usize;

    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let cols = parse_csv_row(line);
        let ver = i_ver.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("");
        if !ver.is_empty() && ver.trim() != revit_ver.trim() {
            continue;
        }
        let rfa_path = i_path.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("").trim();
        let title = i_title.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("").trim();
        let cat = i_cat.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("").trim();
        let id = i_id.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("").trim();
        if rfa_path.is_empty() || title.is_empty() {
            continue;
        }

        let bc_cat = match cat {
            "Двери" | "Doors" => Some("door"),
            "Окна" | "Windows" => Some("window"),
            "Мебель" | "Furniture" => Some("furniture"),
            "Сантехнические приборы" | "Plumbing Fixtures" => Some("plumbing"),
            "Осветительные приборы" | "Lighting Fixtures" => Some("lighting"),
            "Электрические приборы" | "Electrical Fixtures" => Some("outlet"),
            "Оборудование" | "Mechanical Equipment" => Some("equipment"),
            _ => None,
        };

        if let Some(bc_key) = bc_cat {
            matched_rows += 1;
            map.categories.entry(bc_key.to_string()).or_insert_with(|| {
                let mut param_map = BTreeMap::new();
                if bc_key == "door" || bc_key == "window" {
                    param_map.insert("Width".to_string(), "Ширина".to_string());
                    param_map.insert("Height".to_string(), "Высота".to_string());
                }
                FamilyMapRule {
                    map_id: if id.is_empty() { None } else { Some(id.to_string()) },
                    target_family: Some(title.to_string()),
                    target_type: None,
                    library_path: Some(rfa_path.to_string()),
                    policy: vec![
                        "library".to_string(),
                        "parametric".to_string(),
                        "baked".to_string(),
                    ],
                    param_map,
                }
            });
        }
    }

    let yaml = serde_yaml_ng::to_string(&map).map_err(|e| {
        err_internal(
            "YAML_SERIALIZE_ERROR",
            format!("Failed serializing family_map.yaml: {}", e),
            "Check CSV input characters.",
            None,
        )
    })?;

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    fs::write(out_path, yaml.as_bytes()).map_err(|e| {
        err_internal(
            "WRITE_FAILED",
            format!("Failed writing '{}': {}", out_path.display(), e),
            "Check output path permissions.",
            None,
        )
    })?;

    if json_mode {
        println!(
            "{}",
            serde_json::to_string(&json!({
                "ok": true,
                "out": out_path.display().to_string(),
                "revit_ver": revit_ver,
                "categories_mapped": map.categories.len(),
                "matching_rows_scanned": matched_rows,
            }))
            .unwrap()
        );
    } else {
        println!(
            "Generated {} ({} categories mapped from {} matching Revit {} rows)",
            out_path.display(),
            map.categories.len(),
            matched_rows,
            revit_ver
        );
    }

    Ok(EXIT_OK)
}

fn parse_csv_row(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == ',' {
            fields.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    fields.push(cur);
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_minimal_bimcraft_project_to_ir_v03() {
        let project = json!({
            "uid": 424242,
            "materials": {
                "Brick": { "color": [178, 92, 70], "density": 1800.0 }
            },
            "types": {
                "wall": {
                    "Ext 300": {
                        "thickness": 300.0,
                        "layers": [
                            { "function": "finish", "material": "mat-guid-1", "thickness": 100.0 },
                            { "function": "structure", "material": "mat-guid-1", "thickness": 200.0 }
                        ]
                    }
                }
            },
            "library": {
                "1": { "kind": "material", "name": "Brick", "guid": "mat-guid-1" },
                "2": { "kind": "type:wall", "name": "Ext 300", "guid": "wtype-1" },
                "3": { "kind": "family", "name": "Single Door", "guid": "fam-door-1" },
                "4": { "kind": "family-type", "name": "Single Door: 900 x 2100", "guid": "ftype-door-1" }
            },
            "families": {
                "Single Door": {
                    "category": "door",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 900.0 },
                        { "name": "Height", "kind": "length", "value": 2100.0 },
                        { "name": "Frame Width", "kind": "length", "value": 50.0 }
                    ],
                    "types": {
                        "900 x 2100": { "Width": 900.0, "Height": 2100.0 }
                    },
                    "symbols": [
                        {
                            "line": [["-Width / 2 + Frame Width", "Wall Thickness / 2"], ["-Width / 2 + Frame Width", "Wall Thickness / 2 + Width - 2 * Frame Width"]],
                            "subcategory": "Opening"
                        },
                        {
                            "arc": { "centre": ["-Width / 2 + Frame Width", "Wall Thickness / 2"], "radius": "Width - 2 * Frame Width", "from": 0.0, "to": 90.0 },
                            "subcategory": "Opening"
                        }
                    ]
                }
            },
            "elements": {
                "100000": { "guid": "lvl-guid-01", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "100001": { "guid": "wall-guid-01", "category": "wall", "type": "wtype-1", "level": "lvl-guid-01", "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3000.0, "base_offset": 150.0 },
                "100002": { "guid": "door-guid-01", "category": "door", "family": "fam-door-1", "type": "ftype-door-1", "host": "wall-guid-01", "offset": 2000.0, "sill": 0.0, "mark": "D-01", "flip_facing": false, "flip_hand": false },
                "100003": { "guid": "nested-guid-01", "category": "nested", "host": "door-guid-01" }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        assert_eq!(ir["schema_version"], "0.3");
        assert_eq!(ir["materials"].as_array().unwrap().len(), 1);
        assert_eq!(ir["system_types"].as_array().unwrap().len(), 1);
        assert_eq!(ir["family_definitions"].as_array().unwrap().len(), 1);

        let fdef = &ir["family_definitions"][0];
        assert_eq!(fdef["category"], "OST_Doors");
        assert_eq!(fdef["hosting"], "wall_opening");
        let syms = fdef["symbols_2d"].as_array().unwrap();
        assert_eq!(syms.len(), 2);
        assert_eq!(syms[0]["type"], "line");
        assert!((syms[0]["start"][0].as_f64().unwrap() - (-400.0)).abs() < 1e-6);
        assert_eq!(syms[1]["type"], "arc");
        assert!((syms[1]["radius"].as_f64().unwrap() - 800.0).abs() < 1e-6);

        // Nested element must be excluded (only level + wall + door = 3 elements)
        let els = ir["elements"].as_array().unwrap();
        assert_eq!(els.len(), 3);
        let door = els.iter().find(|e| e["kind"] == "family_instance").unwrap();
        assert_eq!(door["sill_height"], 150.0);
        assert_eq!(door["location"][0], 2000.0);
        assert_eq!(door["location"][2], 150.0);
        assert_eq!(door["parameters"]["Mark"], "D-01");
    }

    #[test]
    fn emits_parametric_forms_voids_xz_planes_and_min_exprs() {
        let project = json!({
            "uid": 777,
            "materials": {
                "Timber": { "color": [170, 125, 80] },
                "Glass": { "color": [166, 200, 228], "transparency": 70 }
            },
            "library": {
                "1": { "kind": "material", "name": "Timber", "guid": "m-timber" },
                "2": { "kind": "material", "name": "Glass", "guid": "m-glass" },
                "3": { "kind": "family", "name": "Casement Window", "guid": "f-win" },
                "4": { "kind": "family-type", "name": "Casement Window: 1200 x 1500", "guid": "ft-win" },
                "5": { "kind": "family", "name": "Bed", "guid": "f-bed" },
                "6": { "kind": "family-type", "name": "Bed: 1600 x 2000", "guid": "ft-bed" }
            },
            "families": {
                "Casement Window": {
                    "category": "window",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 1200.0 },
                        { "name": "Height", "kind": "length", "value": 1500.0 },
                        { "name": "Frame Width", "kind": "length", "value": 50.0 },
                        { "name": "Frame Depth", "kind": "length", "value": 90.0 },
                        { "name": "Frame Material", "kind": "material", "value": "m-timber" }
                    ],
                    "types": { "1200 x 1500": { "Width": 1200.0, "Height": 1500.0 } },
                    "planes": [
                        { "guid": "p-xy", "name": "Ref. Level", "reference": "bottom", "level": true }
                    ],
                    "forms": [
                        {
                            "host": { "plane": "p-xy" },
                            "sketch": [
                                { "start": ["-Width / 2", "-min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2 + Frame Width", "-min(Frame Depth, Wall Thickness) / 2"] },
                                { "start": ["-Width / 2 + Frame Width", "-min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2 + Frame Width", "min(Frame Depth, Wall Thickness) / 2"] },
                                { "start": ["-Width / 2 + Frame Width", "min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2", "min(Frame Depth, Wall Thickness) / 2"] },
                                { "start": ["-Width / 2", "min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2", "-min(Frame Depth, Wall Thickness) / 2"] }
                            ],
                            "from": "0",
                            "to": "Height",
                            "material": "Frame Material"
                        },
                        {
                            "host": { "plane": "p-xy" },
                            "sketch": [
                                { "start": ["-Width / 2 + Frame Width", "-20"], "end": ["-1", "-20"] },
                                { "start": ["-1", "-20"], "end": ["-1", "20"] },
                                { "start": ["-1", "20"], "end": ["-Width / 2 + Frame Width", "20"] },
                                { "start": ["-Width / 2 + Frame Width", "20"], "end": ["-Width / 2 + Frame Width", "-20"] }
                            ],
                            "from": "Frame Width",
                            "to": "Height - Frame Width",
                            "material": "Frame Material"
                        },
                        {
                            "host": { "plane": "p-xy" },
                            "void": true,
                            "sketch": [
                                { "start": ["-Width / 2 + Frame Width + 40", "-30"], "end": ["-21", "-30"] },
                                { "start": ["-21", "-30"], "end": ["-21", "30"] },
                                { "start": ["-21", "30"], "end": ["-Width / 2 + Frame Width + 40", "30"] },
                                { "start": ["-Width / 2 + Frame Width + 40", "30"], "end": ["-Width / 2 + Frame Width + 40", "-30"] }
                            ],
                            "from": "Frame Width + 40",
                            "to": "Height - Frame Width - 40"
                        },
                        {
                            "host": { "plane": "p-xy" },
                            "sketch": [
                                { "start": ["-Width / 2 + Frame Width + 40", "-3"], "end": ["-21", "-3"] },
                                { "start": ["-21", "-3"], "end": ["-21", "3"] },
                                { "start": ["-21", "3"], "end": ["-Width / 2 + Frame Width + 40", "3"] },
                                { "start": ["-Width / 2 + Frame Width + 40", "3"], "end": ["-Width / 2 + Frame Width + 40", "-3"] }
                            ],
                            "from": "Frame Width + 40",
                            "to": "Height - Frame Width - 40",
                            "material": "m-glass"
                        }
                    ]
                },
                "Bed": {
                    "category": "furniture",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 1600.0 },
                        { "name": "Height", "kind": "length", "value": 450.0 },
                        { "name": "Headboard Height", "kind": "length", "value": 900.0 },
                        { "name": "Material", "kind": "material", "value": "m-timber" }
                    ],
                    "types": { "1600 x 2000": {} },
                    "planes": [
                        { "guid": "p-xy", "name": "Ref. Level", "reference": "bottom", "level": true },
                        { "guid": "p-xz", "name": "Center (Front/Back)", "reference": "center_front_back" }
                    ],
                    "forms": [
                        {
                            "host": { "plane": "p-xz" },
                            "sketch": [
                                { "start": ["-(Width / 2)", 0.0], "end": ["Width / 2", 0.0] },
                                { "start": ["Width / 2", 0.0], "end": ["Width / 2", "Headboard Height"] },
                                { "start": ["Width / 2", "Headboard Height"], "end": ["-(Width / 2)", "Headboard Height"] },
                                { "start": ["-(Width / 2)", "Headboard Height"], "end": ["-(Width / 2)", 0.0] }
                            ],
                            "from": 0.0,
                            "to": 60.0,
                            "material": "Material"
                        },
                        {
                            "host": { "plane": "p-xy" },
                            "visible": "Width > 1200",
                            "sketch": [
                                { "start": ["-(Width) / 2 + 80", -500.0], "end": ["-40", -500.0] },
                                { "start": ["-40", -500.0], "end": ["-40", -100.0] },
                                { "start": ["-40", -100.0], "end": ["-(Width) / 2 + 80", -100.0] },
                                { "start": ["-(Width) / 2 + 80", -100.0], "end": ["-(Width) / 2 + 80", -500.0] }
                            ],
                            "from": "Height",
                            "to": "Height + 120",
                            "material": "m-timber"
                        }
                    ]
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "wall-1", "category": "wall", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0 },
                "3": { "guid": "win-1", "category": "window", "family": "f-win", "type": "ft-win", "host": "wall-1", "offset": 2500.0, "sill": 900.0 },
                "4": { "guid": "bed-1", "category": "component", "family": "f-bed", "type": "ft-bed", "level": "lvl-1", "at": [2000.0, 2000.0] }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let fdefs = ir["family_definitions"].as_array().unwrap();
        let win = fdefs.iter().find(|f| f["name"] == "Casement Window").unwrap();
        assert_eq!(win["resolve"]["policy"], json!(["library", "parametric", "baked"]));
        let wforms = win["parametric"]["forms"].as_array().unwrap();
        assert_eq!(wforms.len(), 4);
        assert_eq!(wforms[0]["kind"], "box_extrusion");
        assert_eq!(wforms[0]["material_param"], "Frame Material");
        assert_eq!(wforms[0]["subcategory"], "frame");
        assert_eq!(wforms[2]["is_void"], true);
        assert_eq!(wforms[2]["cuts_form_ids"], json!(["form_1"]));
        assert_eq!(wforms[3]["material"], "Glass");
        assert_eq!(wforms[3]["subcategory"], "glass");

        let bed = fdefs.iter().find(|f| f["name"] == "Bed").unwrap();
        let bforms = bed["parametric"]["forms"].as_array().unwrap();
        assert_eq!(bforms.len(), 2);
        // Xz plane has normal -Y, so from=0..to=60 maps to y0=-60, y1=0 and z0=0..z1=Headboard Height!
        assert_eq!(bforms[0]["y0"], "-60");
        assert_eq!(bforms[0]["y1"], "0");
        assert_eq!(bforms[0]["z1"], "Headboard Height");
        assert_eq!(bforms[1]["visible"], "Width > 1200");
    }
}
