use super::roofs::clean_polygon_ring_2d;
use bimmux_ir::errors::{CliError, EXIT_INTERNAL};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub(super) fn attach_bimc_room_bounding(obj: &mut Map<String, Value>, el: &Value) {
    if el.get("room_bounding").and_then(Value::as_bool) == Some(false) {
        obj.insert("room_bounding".to_string(), json!(false));
    }
}

pub(super) fn apply_ir_room_bounding_to_bimc(rec: &mut Map<String, Value>, el: &Value) {
    if el.get("room_bounding").and_then(Value::as_bool) == Some(false) {
        rec.insert("room_bounding".to_string(), json!(false));
    } else {
        rec.remove("room_bounding");
    }
}

pub(super) fn err_internal(code: &str, msg: impl Into<String>, hint: &str, ctx: Option<Value>) -> CliError {
    let e = CliError::new(EXIT_INTERNAL, code, msg).with_hint(hint);
    match ctx {
        Some(c) => e.with_context(c),
        None => e,
    }
}

pub(super) struct LevelInfo {
    pub(super) sync_key: String,
    pub(super) name: String,
    pub(super) elevation: f64,
}

pub(super) struct WallInfo {
    pub(super) sync_key: String,
    pub(super) start: [f64; 2],
    pub(super) end: [f64; 2],
    pub(super) arc_deg: f64,
    /// Scale factor from BIMCraft location-line arc length to IR centreline arc length
    /// (1.0 for straight walls; `r_mid / r_loc` for shifted arc walls).
    pub(super) loc_to_mid_ratio: f64,
    pub(super) level_name: String,
    pub(super) level_elev: f64,
    pub(super) base_offset: f64,
}

pub(super) struct FlightHostInfo {
    pub(super) sync_key: String,
    pub(super) level_name: String,
    pub(super) level_elev: f64,
    pub(super) flights: Vec<([f64; 3], [f64; 3], f64)>,
    pub(super) left_rail_line: Vec<[f64; 3]>,
    pub(super) right_rail_line: Vec<[f64; 3]>,
    pub(super) stair_walk: Vec<([f64; 2], f64)>,
    pub(super) stair_width: f64,
    pub(super) stair_ground: Option<bimmux_geom::railings::HostStairGround>,
    pub(super) stair_unsupported_reason: Option<String>,
}

/// Resolve an element's vertical height (mm) from `top_level` + `top_offset` or explicit `height`.
/// Returns `(height_mm, non_positive_raw)`:
/// - Any finite positive height passes through unchanged (no silent 100 mm floor).
/// - Omitted height falls back to `default_mm` without warning.
/// - Explicit zero/negative (or inverted `top_level`) height returns `Some(raw)` so callers warn.
pub(super) fn resolve_bimc_height(
    el: &Value,
    base_z: f64,
    levels: &HashMap<String, LevelInfo>,
    default_mm: f64,
) -> (f64, Option<f64>) {
    let top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
    if let Some(tl) = el
        .get("top_level")
        .and_then(Value::as_str)
        .and_then(|g| levels.get(g))
    {
        let dh = (tl.elevation + top_offset) - base_z;
        if dh.is_finite() && dh > 0.0 {
            return (dh, None);
        }
        return (dh, Some(dh));
    }
    if let Some(h) = el.get("height").and_then(Value::as_f64) {
        if h.is_finite() && h > 0.0 {
            return (h, None);
        }
        return (h, Some(h));
    }
    (default_mm, None)
}

pub(super) fn short_guid_slug(guid: &str, fallback_id: &str) -> String {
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

pub(super) fn transliterate_cyrillic(c: char) -> Option<&'static str> {
    Some(match c {
        'А' => "A",
        'а' => "a",
        'Б' => "B",
        'б' => "b",
        'В' => "V",
        'в' => "v",
        'Г' => "G",
        'г' => "g",
        'Д' => "D",
        'д' => "d",
        'Е' => "E",
        'е' => "e",
        'Ё' => "Yo",
        'ё' => "yo",
        'Ж' => "Zh",
        'ж' => "zh",
        'З' => "Z",
        'з' => "z",
        'И' => "I",
        'и' => "i",
        'Й' => "Y",
        'й' => "y",
        'К' => "K",
        'к' => "k",
        'Л' => "L",
        'л' => "l",
        'М' => "M",
        'м' => "m",
        'Н' => "N",
        'н' => "n",
        'О' => "O",
        'о' => "o",
        'П' => "P",
        'п' => "p",
        'Р' => "R",
        'р' => "r",
        'С' => "S",
        'с' => "s",
        'Т' => "T",
        'т' => "t",
        'У' => "U",
        'у' => "u",
        'Ф' => "F",
        'ф' => "f",
        'Х' => "Kh",
        'х' => "kh",
        'Ц' => "Ts",
        'ц' => "ts",
        'Ч' => "Ch",
        'ч' => "ch",
        'Ш' => "Sh",
        'ш' => "sh",
        'Щ' => "Shch",
        'щ' => "shch",
        'Ъ' | 'ъ' | 'Ь' | 'ь' => "",
        'Ы' => "Y",
        'ы' => "y",
        'Э' => "E",
        'э' => "e",
        'Ю' => "Yu",
        'ю' => "yu",
        'Я' => "Ya",
        'я' => "ya",
        'Є' => "Ye",
        'є' => "ye",
        'І' => "I",
        'і' => "i",
        'Ї' => "Yi",
        'ї' => "yi",
        'Ґ' => "G",
        'ґ' => "g",
        'Ў' => "U",
        'ў' => "u",
        _ => return None,
    })
}

/// Deterministic, ASCII-safe slug derived from a level or grid name (ARC-138).
/// Pure schema-safe ASCII names (`[A-Za-z0-9._-]`, <= 64 bytes) stay verbatim;
/// any transformed name (spaces, punctuation, Cyrillic/Unicode, > 64 bytes) is
/// transliterated and suffixed with an 8-hex SHA-256 of the exact original name
/// so distinct names that collapse to one stem (e.g. Latin "A" vs Cyrillic "А",
/// "Level 1" vs "Level_1") never produce equal keys.
pub(super) fn stable_datum_slug(raw: &str) -> String {
    let is_safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if !raw.is_empty() && raw.len() <= 64 && raw.chars().all(is_safe) {
        return raw.to_string();
    }

    let mut stem = String::new();
    let mut prev_sep = false;
    for c in raw.chars() {
        if is_safe(c) {
            stem.push(c);
            prev_sep = false;
        } else if let Some(tr) = transliterate_cyrillic(c) {
            if !tr.is_empty() {
                stem.push_str(tr);
                prev_sep = false;
            }
        } else if !prev_sep {
            stem.push('_');
            prev_sep = true;
        }
    }
    let stem = stem.trim_matches('_');
    let stem_trunc: String = stem.chars().take(48).collect();
    let stem_clean = stem_trunc.trim_end_matches('_');

    let digest = Sha256::digest(raw.as_bytes());
    let hash8 = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );
    if stem_clean.is_empty() {
        format!("item_{}", hash8)
    } else {
        format!("{}_{}", stem_clean, hash8)
    }
}

pub(super) fn assign_unique_datum_key(base_key: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base_key.to_string()) {
        return base_key.to_string();
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{}_{}", base_key, n);
        if used.insert(cand.clone()) {
            return cand;
        }
        n += 1;
    }
}

pub(super) fn sanitize_key_token(raw: &str) -> String {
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
    if raw.is_ascii() {
        if trimmed.is_empty() {
            "item".to_string()
        } else {
            trimmed.chars().take(48).collect()
        }
    } else {
        let digest = Sha256::digest(raw.as_bytes());
        let hash8 = format!(
            "{:02x}{:02x}{:02x}{:02x}",
            digest[0], digest[1], digest[2], digest[3]
        );
        if trimmed.is_empty() {
            format!("item_{}", hash8)
        } else {
            let stem: String = trimmed.chars().take(39).collect();
            let stem = stem.trim_end_matches('_');
            if stem.is_empty() {
                format!("item_{}", hash8)
            } else {
                format!("{}_{}", stem, hash8)
            }
        }
    }
}

pub(super) fn map_bimcraft_category_to_revit(cat: &str) -> (&'static str, &'static str) {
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

pub(super) fn strip_family_prefix<'a>(family_name: &str, type_label: &'a str) -> &'a str {
    let prefix = format!("{}: ", family_name);
    if let Some(rest) = type_label.strip_prefix(&prefix) {
        rest
    } else if let Some((_, rest)) = type_label.split_once(": ") {
        rest
    } else {
        type_label
    }
}

pub(super) fn get_point2(val: Option<&Value>) -> Option<[f64; 2]> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?])
}

pub(super) fn normalize_angle_rad(mut a: f64) -> f64 {
    while a <= -std::f64::consts::PI {
        a += std::f64::consts::TAU;
    }
    while a > std::f64::consts::PI {
        a -= std::f64::consts::TAU;
    }
    a
}

pub(super) fn polygon_to_curve_loop(pts: &[[f64; 2]], z: f64) -> Option<Vec<Value>> {
    if pts.len() < 3 {
        return None;
    }
    let clean = clean_polygon_ring_2d(pts);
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

pub(super) fn build_box_mesh(width: f64, depth: f64, height: f64) -> Value {
    let hw = (width.max(40.0)) * 0.5;
    let hd = (depth.max(40.0)) * 0.5;
    let h = height.max(40.0);
    build_box_mesh_bounds(-hw, hw, -hd, hd, 0.0, h)
}

pub(super) fn build_box_mesh_bounds(x0: f64, x1: f64, y0: f64, y1: f64, z0: f64, z1: f64) -> Value {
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

pub(super) fn raw_mesh_to_json(mesh: &bimmux_geom::RawMesh) -> Value {
    let vertices: Vec<Value> = mesh.0.iter().map(|v| json!([v[0], v[1], v[2]])).collect();
    let faces: Vec<Value> = mesh.1.iter().map(|f| json!([f[0], f[1], f[2]])).collect();
    json!({ "vertices": vertices, "faces": faces })
}

pub(super) fn merge_raw_meshes(meshes: &[bimmux_geom::RawMesh]) -> Value {
    let total_v: usize = meshes.iter().map(|m| m.0.len()).sum();
    let total_f: usize = meshes.iter().map(|m| m.1.len()).sum();
    let mut vertices: Vec<Value> = Vec::with_capacity(total_v);
    let mut faces: Vec<Value> = Vec::with_capacity(total_f);
    let mut base: u32 = 0;
    for (vs, fs) in meshes {
        for v in vs {
            vertices.push(json!([v[0], v[1], v[2]]));
        }
        for f in fs {
            faces.push(json!([base + f[0], base + f[1], base + f[2]]));
        }
        base += vs.len() as u32;
    }
    json!({ "vertices": vertices, "faces": faces })
}

pub(super) fn raw_mesh_bounds(mesh: &bimmux_geom::RawMesh) -> Option<[f64; 6]> {
    if mesh.0.is_empty() {
        return None;
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    for v in &mesh.0 {
        for k in 0..3 {
            mn[k] = mn[k].min(v[k]);
            mx[k] = mx[k].max(v[k]);
        }
    }
    Some([mn[0], mx[0], mn[1], mx[1], mn[2], mx[2]])
}

pub(crate) fn deterministic_guid(namespace: &str, seed: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"bimmux-bimcraft-v1:");
    h.update(namespace.as_bytes());
    h.update(b":");
    h.update(seed.as_bytes());
    let d = h.finalize();
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-5{:01x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        d[0], d[1], d[2], d[3],
        d[4], d[5],
        d[6] & 0x0f, d[7],
        (d[8] & 0x3f) | 0x80, d[9],
        d[10], d[11], d[12], d[13], d[14], d[15]
    )
}

pub(super) fn read_point3_mm(val: Option<&Value>, unit_scale: f64) -> Option<[f64; 3]> {
    let arr = val?.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    Some([
        arr[0].as_f64()? * unit_scale,
        arr[1].as_f64()? * unit_scale,
        arr[2].as_f64()? * unit_scale,
    ])
}

pub(super) fn curve_loop_to_pts2(loop_val: Option<&Value>, unit_scale: f64) -> Vec<[f64; 2]> {
    let mut pts = Vec::new();
    let Some(arr) = loop_val.and_then(Value::as_array) else {
        return pts;
    };
    for seg in arr {
        if let Some(p) = read_point3_mm(seg.get("start"), unit_scale) {
            pts.push([p[0], p[1]]);
        }
    }
    pts
}
