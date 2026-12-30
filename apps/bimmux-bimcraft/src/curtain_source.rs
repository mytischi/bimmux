//! Carries BIMCraft curtain wall patterns and per-wall edits through the IR.
//!
//! The IR keeps one mullion type per direction and one panel type per wall type, which is what Revit gets.
//! BIMCraft walls hold more: a type per cell, removed grid segments, replaced panels, lines added by hand.
//! Reading stores that source next to the simplified spec; writing puts it back while the spec is unchanged.

use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

pub const TYPE_KEY: &str = "bimcraft_curtain_layout";
pub const WALL_KEY: &str = "bimcraft_curtain_edits";

/// Kept by the writer itself: the cells of doors, windows, and walls standing in the grid.
const DERIVED: [&str; 2] = ["openings", "walled"];

/// The `types` table of a library kind a curtain wall refers to.
fn table_of(kind: &str) -> Option<&'static str> {
    match kind {
        "type:mullion" => Some("mullion"),
        "type:cornermullion" => Some("corner_mullion"),
        "type:curtainpanel" => Some("curtain_panel"),
        "type:wall" => Some("wall"),
        _ => None,
    }
}

fn each_string(v: &Value, f: &mut dyn FnMut(&str)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter().for_each(|x| each_string(x, f)),
        Value::Object(m) => m.values().for_each(|x| each_string(x, f)),
        _ => {}
    }
}

fn map_strings(v: &mut Value, f: &dyn Fn(&str) -> Option<String>) {
    match v {
        Value::String(s) => {
            if let Some(n) = f(s) {
                *s = n;
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| map_strings(x, f)),
        Value::Object(m) => m.values_mut().for_each(|x| map_strings(x, f)),
        _ => {}
    }
}

/// Element ids belong to the source project; parts keep their GUIDs and BIMCraft numbers them again.
fn drop_ids(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(drop_ids),
        Value::Object(m) => {
            m.remove("id");
            m.values_mut().for_each(drop_ids);
        }
        _ => {}
    }
}

/// Equal up to the last digits a number loses in JSON.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            (x.as_f64().unwrap_or(f64::NAN) - y.as_f64().unwrap_or(f64::NAN)).abs() < 1e-6
        }
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, p)| y.get(k).is_some_and(|q| same(p, q)))
        }
        _ => a == b,
    }
}

/// The library types `v` names by GUID, each with its definition: GUIDs differ in the written project.
fn refs(project: &Map<String, Value>, v: &Value) -> Value {
    let mut out = Map::new();
    let Some(library) = project.get("library").and_then(Value::as_object) else { return Value::Object(out) };
    let text = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    each_string(v, &mut |s| {
        if out.contains_key(s) {
            return;
        }
        let entry = library.values().find(|e| e.get("guid").and_then(Value::as_str) == Some(s));
        let named = |table: &str| project.get("types").and_then(|t| t.get(table)).is_some_and(|t| t.get(s).is_some());
        let (kind, name) = match entry {
            Some(e) => (text(e, "kind"), text(e, "name")),
            // Older projects name the type itself.
            None if named("mullion") => ("type:mullion".to_string(), s.to_string()),
            None if named("curtain_panel") => ("type:curtainpanel".to_string(), s.to_string()),
            None => return,
        };
        let Some(table) = table_of(&kind) else { return };
        let mut item = json!({ "kind": kind, "name": name });
        // Wall types travel as IR system types of their own.
        if table != "wall" {
            if let Some(def) = project.get("types").and_then(|t| t.get(table)).and_then(|t| t.get(&name)) {
                let mut def = def.clone();
                let mat = def.get("material").and_then(Value::as_str).and_then(|m| {
                    library.values().find(|e| e.get("guid").and_then(Value::as_str) == Some(m)).map(|e| text(e, "name"))
                });
                if let Some(m) = mat {
                    def["material"] = json!(m);
                }
                item["def"] = def;
            }
        }
        out.insert(s.to_string(), item);
    });
    Value::Object(out)
}

/// Adds the full pattern of each curtain wall type to its IR system type.
pub fn attach_layouts(project: &Map<String, Value>, system_types: &mut [Value]) {
    for st in system_types {
        let Some(spec) = st.get("curtain").cloned() else { continue };
        let Some(source) = st
            .get("name")
            .and_then(Value::as_str)
            .and_then(|n| project.get("types")?.get("wall")?.get(n))
            .filter(|t| t.get("curtain").is_some_and(Value::is_object))
        else {
            continue;
        };
        let layout = &source["curtain"];
        st["extensions"][TYPE_KEY] = json!({
            "spec": spec,
            "thickness": source.get("thickness").cloned().unwrap_or(json!(0.0)),
            "layout": layout,
            "refs": refs(project, layout),
        });
    }
}

/// Part parameters live on `curtain` without changing the grid or cell edits.
fn strip_part_params(v: &Value) -> Value {
    let Some(m) = v.as_object() else {
        return v.clone();
    };
    if !m.contains_key("mullion_parameters")
        && !m.contains_key("panel_parameters")
        && !m.contains_key("panel_parameters_by_type")
    {
        return v.clone();
    }
    let mut out = m.clone();
    out.remove("mullion_parameters");
    out.remove("panel_parameters");
    out.remove("panel_parameters_by_type");
    Value::Object(out)
}

/// What this wall does apart from its type, if anything.
pub fn wall_edits(project: &Map<String, Value>, wall: &Value, spec: &Value) -> Option<Value> {
    let mut edits = wall.get("curtain")?.as_object()?.clone();
    edits.retain(|k, _| !DERIVED.contains(&k.as_str()));
    if edits.is_empty() {
        return None;
    }
    let mut edits = Value::Object(edits);
    drop_ids(&mut edits);
    let refs = refs(project, &edits);
    Some(json!({ "spec": strip_part_params(spec), "edits": edits, "refs": refs }))
}

fn is_custom_profile_def(def: &Value) -> bool {
    let Some(profile) = def.get("profile").and_then(Value::as_object) else {
        return false;
    };
    profile.get("curves").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
        || profile.get("sketch").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
        || profile.get("segments").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
        || profile.get("polygon").and_then(Value::as_array).is_some_and(|a| a.len() >= 3)
        || profile.get("points").and_then(Value::as_array).is_some_and(|a| a.len() >= 3)
        || profile
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| !k.eq_ignore_ascii_case("rectangular"))
}

/// Converts an IR `system_types` entry (`kind: "mullion"`) into a BIMCraft `types.mullion[name]` definition,
/// preserving custom `profile_curves` / `profile_polygon`, `offset_x_mm`, `offset_y_mm`, and `angle_deg`.
#[allow(dead_code)]
pub fn mullion_type_to_bimcraft(st: &Value, mat_ref: &str) -> Value {
    let width = st
        .get("width_mm")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(50.0);
    let depth = st
        .get("depth_mm")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(150.0);
    let offset_x = st
        .get("offset_x_mm")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let offset_y = st
        .get("offset_y_mm")
        .or_else(|| st.get("offset_mm"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let angle_deg = st
        .get("angle_deg")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && v.abs() > 1e-3);

    let curves = st
        .get("profile_curves")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());
    let polygon = st
        .get("profile_polygon")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 3);

    let profile = if curves.is_some() || polygon.is_some() {
        let mut p = Map::new();
        p.insert("kind".to_string(), json!("custom"));
        p.insert("width".to_string(), json!(width));
        p.insert("depth".to_string(), json!(depth));
        if let Some(c) = curves {
            p.insert("curves".to_string(), Value::Array(c.clone()));
        }
        if let Some(poly) = polygon {
            p.insert("polygon".to_string(), Value::Array(poly.clone()));
        }
        Value::Object(p)
    } else {
        json!({ "kind": "rectangular", "width": width, "depth": depth })
    };

    let mut out = json!({
        "profile": profile,
        "offset_x": offset_x,
        "offset_y": offset_y,
        "material": mat_ref
    });
    if let Some(ang) = angle_deg {
        out["angle"] = json!(ang);
    }
    out
}

/// Applies IR `system_types` entries with `kind == "mullion"` onto `project.types.mullion`,
/// upgrading rectangular stubs with custom `profile_curves`/`profile_polygon`, dual-axis offsets, and `angle_deg`.
#[allow(dead_code)]
pub fn apply_mullion_system_types(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    system_types: &[Value],
    material: fn(&mut Map<String, Value>, &mut u64, &str) -> String,
    library_entry: fn(&mut Map<String, Value>, &mut u64, &str, &str) -> String,
) {
    for st in system_types {
        if st.get("kind").and_then(Value::as_str) != Some("mullion") {
            continue;
        }
        let Some(name) = st.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let mat_ref = st
            .get("material")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|m| material(project, next_id, m))
            .unwrap_or_default();
        let def = mullion_type_to_bimcraft(st, &mat_ref);
        if let Some(lib) = ensure_child_map(project, "library") {
            let _ = library_entry(lib, next_id, "type:mullion", name);
        }
        if let Some(types) = ensure_child_map(project, "types") {
            if let Some(mullions) = ensure_child_map(types, "mullion") {
                mullions.insert(name.to_string(), def);
            }
        }
    }
}

/// `part` of a stored source with the GUIDs of the project being written; adds the types it needs.
fn restore(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source: &Value,
    part: &str,
    material: fn(&mut Map<String, Value>, &mut u64, &str) -> String,
    library_entry: fn(&mut Map<String, Value>, &mut u64, &str, &str) -> String,
) -> Option<Value> {
    fn child<'a>(m: &'a mut Map<String, Value>, k: &str) -> Option<&'a mut Map<String, Value>> {
        m.entry(k.to_string()).or_insert_with(|| json!({})).as_object_mut()
    }
    let mut out = source.get(part)?.clone();
    let mut guids: Map<String, Value> = Map::new();
    for (old, item) in source.get("refs").and_then(Value::as_object).into_iter().flatten() {
        let (kind, name) = (item.get("kind")?.as_str()?, item.get("name")?.as_str()?);
        let table = table_of(kind)?;
        if let Some(mut def) = item.get("def").cloned() {
            let has = project.get("types").and_then(|t| t.get(table)).and_then(|t| t.get(name)).cloned();
            match has {
                // Restore dual-axis offsets, angle, and custom profiles onto rectangular stubs created by Pass A.
                Some(mut have) if table == "mullion" => {
                    let mut updated = false;
                    if have.get("offset_x").is_none_or(|v| v.as_f64() == Some(0.0)) {
                        if let Some(ox) = def.get("offset_x").cloned() {
                            have["offset_x"] = ox;
                            updated = true;
                        }
                    }
                    if have.get("offset_y").is_none_or(|v| v.as_f64() == Some(0.0)) {
                        if let Some(oy) = def.get("offset_y").cloned() {
                            have["offset_y"] = oy;
                            updated = true;
                        }
                    }
                    if have.get("angle").is_none() {
                        if let Some(ang) = def.get("angle").cloned() {
                            have["angle"] = ang;
                            updated = true;
                        }
                    }
                    if !is_custom_profile_def(&have) && is_custom_profile_def(&def) {
                        if let Some(prof) = def.get("profile").cloned() {
                            have["profile"] = prof;
                            updated = true;
                        }
                    }
                    if updated {
                        child(child(project, "types")?, table)?.insert(name.to_string(), have);
                    }
                }
                Some(_) => {}
                None => {
                    if let Some(m) = def.get("material").and_then(Value::as_str).filter(|m| !m.is_empty()) {
                        let m = m.to_string();
                        def["material"] = json!(material(project, next_id, &m));
                    }
                    child(child(project, "types")?, table)?.insert(name.to_string(), def);
                }
            }
        }
        let guid = library_entry(child(project, "library")?, next_id, kind, name);
        guids.insert(old.clone(), json!(guid));
    }
    map_strings(&mut out, &|s| guids.get(s).and_then(Value::as_str).map(str::to_string));
    Some(out)
}

/// The BIMCraft wall type of an IR curtain type as it was read; `None` when the spec was changed or came from elsewhere.
pub fn restore_type(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    system_type: &Value,
    material: fn(&mut Map<String, Value>, &mut u64, &str) -> String,
    library_entry: fn(&mut Map<String, Value>, &mut u64, &str, &str) -> String,
) -> Option<Value> {
    let source = system_type.get("extensions")?.get(TYPE_KEY)?;
    if !same(source.get("spec")?, system_type.get("curtain")?) {
        return None;
    }
    let layout = restore(project, next_id, source, "layout", material, library_entry)?;
    Some(json!({ "thickness": source.get("thickness")?, "curtain": layout }))
}

fn is_empty_panel_type(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.eq_ignore_ascii_case("empty")
        || trimmed.eq_ignore_ascii_case("empty system panel: empty")
        || trimmed.eq_ignore_ascii_case("empty panel")
}

fn ensure_child_map<'a>(m: &'a mut Map<String, Value>, k: &str) -> Option<&'a mut Map<String, Value>> {
    m.entry(k.to_string()).or_insert_with(|| json!({})).as_object_mut()
}

/// Synthesizes BIMCraft wall-level `curtain` edits (`parts`, `removed`, `joins`) directly from IR `wall.curtain`
/// when no stored `bimcraft_curtain_edits` extension is present (for example IR pulled from Revit or authored directly).
fn synthesize_edits_from_ir(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    wall: &Value,
    library_entry: fn(&mut Map<String, Value>, &mut u64, &str, &str) -> String,
) -> Option<Value> {
    let spec = wall.get("curtain").and_then(Value::as_object)?;
    let mut parts: Vec<Value> = Vec::new();
    let mut seen_parts: BTreeSet<(String, i64, i64)> = BTreeSet::new();

    // 1. Per-segment mullion type overrides -> BIMCraft `parts`
    for item in spec.get("mullion_types").and_then(Value::as_array).into_iter().flatten() {
        let (Some(col), Some(row), Some(side), Some(mtype)) = (
            item.get("column").and_then(Value::as_i64),
            item.get("row").and_then(Value::as_i64),
            item.get("side").and_then(Value::as_str),
            item.get("type").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()),
        ) else {
            continue;
        };
        let (part, c, r) = match side {
            "left" => ("vertical", col, row),
            "right" => ("vertical", col + 1, row),
            "bottom" => ("horizontal", col, row),
            "top" => ("horizontal", col, row + 1),
            _ => continue,
        };
        if !seen_parts.insert((part.to_string(), c, r)) {
            continue;
        }
        let has_mullion = project
            .get("types")
            .and_then(|t| t.get("mullion"))
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(mtype));
        if !has_mullion {
            if let Some(types) = ensure_child_map(project, "types") {
                if let Some(mullions) = ensure_child_map(types, "mullion") {
                    mullions.insert(
                        mtype.to_string(),
                        json!({
                            "profile": { "kind": "rectangular", "width": 50.0, "depth": 100.0 },
                            "offset_x": 0.0,
                            "offset_y": 0.0,
                            "material": ""
                        }),
                    );
                }
            }
        }
        let guid = ensure_child_map(project, "library")
            .map(|lib| library_entry(lib, next_id, "type:mullion", mtype))
            .unwrap_or_else(|| mtype.to_string());
        let mut entry = json!({
            "at": { "part": part, "column": c, "row": r },
            "type": guid
        });
        if let Some(rot) = item
            .get("rotation_deg")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && v.abs() > 1e-3)
        {
            entry["rotation_deg"] = json!(rot);
        }
        if item.get("mirrored").and_then(Value::as_bool) == Some(true) {
            entry["mirrored"] = json!(true);
        }
        parts.push(entry);
    }

    // 2. Removed mullions -> BIMCraft `parts` with `type: null`
    for item in spec.get("remove_mullions").and_then(Value::as_array).into_iter().flatten() {
        let (Some(col), Some(row), Some(side)) = (
            item.get("column").and_then(Value::as_i64),
            item.get("row").and_then(Value::as_i64),
            item.get("side").and_then(Value::as_str),
        ) else {
            continue;
        };
        let (part, c, r) = match side {
            "left" => ("vertical", col, row),
            "right" => ("vertical", col + 1, row),
            "bottom" => ("horizontal", col, row),
            "top" => ("horizontal", col, row + 1),
            _ => continue,
        };
        if !seen_parts.insert((part.to_string(), c, r)) {
            continue;
        }
        parts.push(json!({
            "at": { "part": part, "column": c, "row": r },
            "type": Value::Null
        }));
    }

    // 3. Per-cell panel overrides -> BIMCraft `parts`
    for item in spec.get("panels").and_then(Value::as_array).into_iter().flatten() {
        let (Some(col), Some(row), Some(ptype)) = (
            item.get("column").and_then(Value::as_i64),
            item.get("row").and_then(Value::as_i64),
            item.get("type").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()),
        ) else {
            continue;
        };
        if !seen_parts.insert(("panel".to_string(), col, row)) {
            continue;
        }
        if is_empty_panel_type(ptype) {
            parts.push(json!({
                "at": { "part": "panel", "column": col, "row": row },
                "type": Value::Null
            }));
        } else {
            let has_panel = project
                .get("types")
                .and_then(|t| t.get("curtain_panel"))
                .and_then(Value::as_object)
                .is_some_and(|m| m.contains_key(ptype));
            if !has_panel {
                if let Some(types) = ensure_child_map(project, "types") {
                    if let Some(panels) = ensure_child_map(types, "curtain_panel") {
                        panels.insert(
                            ptype.to_string(),
                            json!({ "thickness": 24.0, "offset": 0.0, "material": "" }),
                        );
                    }
                }
            }
            let guid = ensure_child_map(project, "library")
                .map(|lib| library_entry(lib, next_id, "type:curtainpanel", ptype))
                .unwrap_or_else(|| ptype.to_string());
            parts.push(json!({
                "at": { "part": "panel", "column": col, "row": row },
                "type": guid
            }));
        }
    }

    // 4. Removed interior grid segments & merged_cells -> BIMCraft `removed`
    let mut removed_set: BTreeSet<(String, i64, i64)> = BTreeSet::new();
    for item in spec.get("removed_grid_segments").and_then(Value::as_array).into_iter().flatten() {
        let (Some(axis), Some(line_idx), Some(seg_idx)) = (
            item.get("axis").and_then(Value::as_str),
            item.get("line_index").and_then(Value::as_i64),
            item.get("segment_index").and_then(Value::as_i64),
        ) else {
            continue;
        };
        match axis {
            "v" => {
                removed_set.insert(("vertical".to_string(), line_idx + 1, seg_idx));
            }
            "u" => {
                removed_set.insert(("horizontal".to_string(), seg_idx, line_idx + 1));
            }
            _ => {}
        }
    }
    for mc in spec.get("merged_cells").and_then(Value::as_array).into_iter().flatten() {
        let (Some(col), Some(row), Some(cs), Some(rs)) = (
            mc.get("column").and_then(Value::as_i64),
            mc.get("row").and_then(Value::as_i64),
            mc.get("col_span").and_then(Value::as_i64),
            mc.get("row_span").and_then(Value::as_i64),
        ) else {
            continue;
        };
        if cs < 1 || rs < 1 {
            continue;
        }
        for dc in 0..(cs - 1) {
            for dr in 0..rs {
                removed_set.insert(("vertical".to_string(), col + dc + 1, row + dr));
            }
        }
        for dr in 0..(rs - 1) {
            for dc in 0..cs {
                removed_set.insert(("horizontal".to_string(), col + dc, row + dr + 1));
            }
        }
    }
    let removed: Vec<Value> = removed_set
        .into_iter()
        .map(|(part, c, r)| json!({ "part": part, "column": c, "row": r }))
        .collect();

    // 5. Per-node mullion join order -> BIMCraft `joins`
    let mut joins: Vec<Value> = Vec::new();
    for j in spec.get("mullion_joins").and_then(Value::as_array).into_iter().flatten() {
        let (Some(u), Some(v), Some(cont)) = (
            j.get("u_index").and_then(Value::as_i64),
            j.get("v_index").and_then(Value::as_i64),
            j.get("continuous").and_then(Value::as_str).filter(|s| *s == "vertical" || *s == "horizontal"),
        ) else {
            continue;
        };
        joins.push(json!({ "column": v, "row": u, "continuous": cont }));
    }

    if parts.is_empty() && removed.is_empty() && joins.is_empty() {
        return None;
    }

    let mut out = Map::new();
    if !parts.is_empty() {
        out.insert("parts".to_string(), Value::Array(parts));
    }
    if !removed.is_empty() {
        out.insert("removed".to_string(), Value::Array(removed));
    }
    if !joins.is_empty() {
        out.insert("joins".to_string(), Value::Array(joins));
    }
    Some(Value::Object(out))
}

/// The edits of one wall. `Err` when it has them, but its grid was changed since and they no longer fit.
pub fn restore_edits(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    wall: &Value,
    material: fn(&mut Map<String, Value>, &mut u64, &str) -> String,
    library_entry: fn(&mut Map<String, Value>, &mut u64, &str, &str) -> String,
) -> Result<Option<Value>, ()> {
    let Some(source) = wall.get("extensions").and_then(|x| x.get(WALL_KEY)) else {
        return Ok(synthesize_edits_from_ir(project, next_id, wall, library_entry));
    };
    match (source.get("spec"), wall.get("curtain")) {
        (Some(a), Some(b)) if same(&strip_part_params(a), &strip_part_params(b)) => {
            restore(project, next_id, source, "edits", material, library_entry).map(Some).ok_or(())
        }
        _ => Err(()),
    }
}
