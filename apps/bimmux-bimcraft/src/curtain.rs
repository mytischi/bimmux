//! BIMCraft curtain walls -> IR `wall.curtain` + `system_types`: the grid laid out as BIMCraft lays it, one mullion per side
//! and direction on the wall type, exceptions on the wall, and doors and windows that fill a cell.
//!
//! The IR wall curve is BIMCraft's grid plane, where its doors and windows stand; mullion and panel offsets are given from there.

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const SAME: f64 = 1e-3;
const MANUAL_LINE: i64 = 1_000_000_000;
const STOREY_ROWS: i64 = 1_000_000;
const MAX_CELLS: f64 = 20_000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub from: f64,
    pub to: f64,
    seg: usize,
    index: i64,
    whole: bool,
    manual: bool,
}

fn num(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0)
}

fn round(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn fmt(v: f64) -> String {
    let r = (v * 10.0).round() / 10.0;
    format!("{r}")
}

fn segments(d: &Value) -> Vec<f64> {
    d.get("segments").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default()
}

/// The stretches a pattern direction divides `length` into: repeated from its start, middle or end, or stretched to fit.
fn divide(d: &Value, length: f64) -> Vec<Span> {
    let segs = segments(d);
    let module: f64 = segs.iter().sum();
    if segs.is_empty() || segs.iter().any(|s| !(s.is_finite() && *s > 0.0)) || length <= SAME {
        return Vec::new();
    }
    if length / module * segs.len() as f64 > MAX_CELLS {
        return Vec::new();
    }
    let count = segs.len() as i64;
    let mut out = Vec::new();
    if d.get("fit").and_then(Value::as_str) == Some("evenly") {
        let modules = (length / module).round().max(1.0);
        let total = modules * module;
        let mut gone = 0.0;
        for k in 0..modules as i64 {
            for (seg, size) in segs.iter().enumerate() {
                let from = length * (gone / total);
                gone += size;
                let last = k + 1 == modules as i64 && seg + 1 == segs.len();
                let to = if last { length } else { length * (gone / total) };
                out.push(Span { from, to, seg, index: k * count + seg as i64, whole: length >= total - SAME, manual: false });
            }
        }
        return out;
    }
    let origin = match d.get("justify").and_then(Value::as_str).unwrap_or("start") {
        "end" => length,
        "centre" => (length - ((length + SAME) / module).floor().max(1.0) * module) / 2.0,
        "centre-line" => length / 2.0,
        _ => 0.0,
    };
    let mut k = (-origin / module).floor() as i64;
    loop {
        let mut at = origin + k as f64 * module;
        if at >= length - SAME {
            return out;
        }
        for (seg, size) in segs.iter().enumerate() {
            let (a, b) = (at, at + size);
            at = b;
            if b > SAME && a < length - SAME {
                out.push(Span {
                    from: if a <= SAME { 0.0 } else { a },
                    to: if b >= length - SAME { length } else { b },
                    seg,
                    index: k * count + seg as i64,
                    whole: a >= -SAME && b <= length + SAME,
                    manual: false,
                });
            }
        }
        k += 1;
    }
}

/// Rows start again at each level the wall holds when its type anchors them.
fn divide_rows(layout: &Value, edits: Option<&Value>, height: f64) -> Vec<Span> {
    let rows = layout.get("rows").unwrap_or(&Value::Null);
    let levels: Vec<f64> = edits
        .filter(|_| layout.get("anchor_rows").and_then(Value::as_bool).unwrap_or(false))
        .and_then(|e| e.get("levels"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_f64).filter(|z| *z > SAME && *z < height - SAME).collect())
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut from = 0.0;
    for (storey, to) in levels.into_iter().chain([height]).enumerate() {
        if to > from + SAME {
            out.extend(divide(rows, to - from).into_iter().map(|r| Span {
                from: r.from + from,
                to: r.to + from,
                index: r.index + storey as i64 * STOREY_ROWS,
                ..r
            }));
            from = to;
        }
    }
    out
}

/// Grid lines added or moved by hand.
fn by_hand(spans: &mut Vec<Span>, edits: Option<&Value>, way: &str, length: f64, count: usize) {
    let mut mine: Vec<&Value> = edits
        .and_then(|e| e.get("grids"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|g| g.get("way").and_then(Value::as_str).unwrap_or("vertical") == way).collect())
        .unwrap_or_default();
    for g in &mine {
        let moved = g.get("moved").and_then(Value::as_i64);
        if let Some(k) = moved.and_then(|i| spans.iter().position(|s| s.index == i)).filter(|k| *k > 0) {
            spans[k - 1].to = spans[k].to;
            spans[k - 1].whole = false;
            spans.remove(k);
        }
    }
    mine.sort_by(|a, b| num(a.get("at")).total_cmp(&num(b.get("at"))));
    for g in mine {
        let at = num(g.get("at"));
        if !(at > SAME && at < length - SAME) {
            continue;
        }
        let Some(k) = spans.iter().position(|s| s.from < at - SAME && at + SAME < s.to) else { continue };
        let old = spans[k];
        spans[k].to = at;
        spans[k].whole = false;
        spans.insert(
            k + 1,
            Span {
                from: at,
                to: old.to,
                seg: g.get("seg").and_then(Value::as_u64).map_or(old.seg, |x| x as usize % count.max(1)),
                index: MANUAL_LINE.saturating_add(g.get("number").and_then(Value::as_i64).unwrap_or(0)),
                whole: false,
                manual: true,
            },
        );
    }
}

/// Remove Last Interior Grid: an end cell too small for a panel goes to its neighbour.
fn absorb_ends(spans: &mut Vec<Span>, too_small: impl Fn(&Span, bool, bool) -> bool) {
    let n = spans.len();
    if n >= 2 && !spans[n - 1].whole && too_small(&spans[n - 1], false, true) {
        spans[n - 2].to = spans[n - 1].to;
        spans.pop();
    }
    if spans.len() >= 2 && !spans[0].whole && too_small(&spans[0], true, false) {
        spans[1].from = spans[0].from;
        spans.remove(0);
    }
}

/// A mullion type as the pattern names it, with its width.
#[derive(Clone, Debug, PartialEq)]
struct Bar {
    name: String,
    width: f64,
}

#[derive(Clone, Debug)]
pub struct CurtainType {
    layout: Value,
    pub thickness: f64,
    /// Reach from BIMCraft's grid plane toward the exterior (`envelope.0`), mm.
    pub front: f64,
    vertical: Option<Bar>,
    horizontal: Option<Bar>,
    /// left, right, bottom, top
    borders: [Option<Bar>; 4],
    /// BIMCraft mullion type name -> IR bar of this wall type.
    mullion_bars: HashMap<String, Bar>,
    panel: Option<String>,
    /// BIMCraft panel type -> IR panel type of this wall type.
    panel_names: HashMap<String, String>,
    continuous: String,
    min_panel: f64,
}

/// One clear cell a door or window fills.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellBox {
    pub column: usize,
    pub row: usize,
    /// Along the wall from its start, and up from its base, mm.
    pub left: f64,
    pub bottom: f64,
    pub width: f64,
    pub height: f64,
}

pub struct CurtainPlan {
    pub spec: Value,
    pub thickness: f64,
    pub notes: Vec<String>,
    columns: Vec<Span>,
    rows: Vec<Span>,
    /// Width of the mullion on [grid line][cell along it], 0 with none.
    vertical: Vec<Vec<f64>>,
    horizontal: Vec<Vec<f64>>,
}

impl CurtainPlan {
    /// The cell BIMCraft calls (`column`, `row`), as the IR counts it.
    pub fn cell(&self, column: i64, row: i64) -> Option<CellBox> {
        let c = self.columns.iter().position(|s| s.index == column)?;
        let r = self.rows.iter().position(|s| s.index == row)?;
        let (nc, nr) = (self.columns.len(), self.rows.len());
        // A border mullion stands inside the wall, one on a grid line is centred on it.
        let part = |w: f64, line: usize, last: usize| if line == 0 || line == last { w } else { w / 2.0 };
        let left = self.columns[c].from + part(self.vertical[c][r], c, nc);
        let right = self.columns[c].to - part(self.vertical[c + 1][r], c + 1, nc);
        let bottom = self.rows[r].from + part(self.horizontal[r][c], r, nr);
        let top = self.rows[r].to - part(self.horizontal[r + 1][c], r + 1, nr);
        Some(CellBox { column: c, row: r, left, bottom, width: right - left, height: top - bottom })
    }
}

/// The most used value; of two used alike, the first.
fn most_used(values: impl Iterator<Item = String>) -> Option<String> {
    let mut seen: Vec<(String, usize)> = Vec::new();
    for v in values {
        match seen.iter_mut().find(|(n, _)| *n == v) {
            Some((_, k)) => *k += 1,
            None => seen.push((v, 1)),
        }
    }
    let best = seen.iter().map(|(_, k)| *k).max()?;
    seen.into_iter().find(|(_, k)| *k == best).map(|(n, _)| n)
}

pub struct CurtainTypes {
    types: HashMap<String, CurtainType>,
    names: HashMap<String, String>,
    pub warnings: Vec<Value>,
}

impl CurtainTypes {
    pub fn get(&self, type_name: &str) -> Option<&CurtainType> {
        self.types.get(type_name)
    }

    fn resolve(&self, raw: &str) -> String {
        self.names.get(raw).cloned().unwrap_or_else(|| raw.to_string())
    }

    /// Reads `types.wall[..].curtain` with the mullion and panel types they use, and adds the IR system types.
    /// `used` holds the wall types that stand in the model: BIMCraft's stock curtain type is in every project and
    /// must not reach Revit unless a wall has it.
    pub fn read(
        types: &Map<String, Value>,
        names: &HashMap<String, String>,
        used: &HashSet<String>,
        system_types: &mut Vec<Value>,
    ) -> Self {
        let mut out = CurtainTypes { types: HashMap::new(), names: names.clone(), warnings: Vec::new() };
        let table = |k: &str| types.get(k).and_then(Value::as_object).cloned().unwrap_or_default();
        let (mullions, panels) = (table("mullion"), table("curtain_panel"));
        // IR type name -> offset: one BIMCraft type in walls of other depths stands elsewhere, so it needs a type of its own.
        let mut taken: BTreeMap<String, i64> = BTreeMap::new();
        let mut name_for = |kind: &str, name: &str, offset: f64| -> (String, bool) {
            let key = (offset * 1000.0).round() as i64;
            for candidate in [name.to_string(), format!("{name} offset {}", fmt(offset))] {
                match taken.get(&format!("{kind}/{candidate}")) {
                    None => {
                        taken.insert(format!("{kind}/{candidate}"), key);
                        return (candidate, true);
                    }
                    Some(k) if *k == key => return (candidate, false),
                    _ => {}
                }
            }
            (name.to_string(), false)
        };
        let mut shifted: BTreeSet<String> = BTreeSet::new();
        let mut wall_types = Vec::new();

        for (type_name, val) in &table("wall") {
            let Some(layout) = val.get("curtain").filter(|c| c.is_object() && used.contains(type_name)) else { continue };
            let pick = |v: Option<&Value>| v.and_then(|p| p.get("type")).and_then(Value::as_str).map(|n| out.resolve(n));
            let grid = |k: &str| -> Vec<Option<String>> {
                layout
                    .get(k)
                    .and_then(Value::as_array)
                    .map(|rows| rows.iter().filter_map(Value::as_array).flatten().map(|p| pick(Some(p))).collect())
                    .unwrap_or_default()
            };
            let (v_all, h_all) = (grid("vertical"), grid("horizontal"));
            let border = |side: &str| pick(layout.get("borders").and_then(|b| b.get(side)));
            let sides = ["left", "right", "bottom", "top"].map(border);
            let mut panel_list: Vec<String> = layout
                .get("panels")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter().filter_map(Value::as_array).flatten().filter_map(Value::as_str).map(|n| out.resolve(n)).collect()
                })
                .unwrap_or_default();
            let default_panel = layout.get("default_panel").and_then(Value::as_str).map(|n| out.resolve(n));
            let (vertical, horizontal) =
                (most_used(v_all.iter().flatten().cloned()), most_used(h_all.iter().flatten().cloned()));

            // How far the pattern's parts reach either side of BIMCraft's grid plane (its `envelope`).
            // The IR wall curve follows the grid plane, where curtain doors/windows and Revit's curtain grid stand.
            let mut reach: Option<(f64, f64)> = None;
            let mut add = |offset: f64, size: f64| {
                let (front, back) = (offset + size / 2.0, size / 2.0 - offset);
                reach = Some(reach.map_or((front, back), |(f, b)| (f.max(front), b.max(back))));
            };
            for n in &panel_list {
                if let Some(p) = panels.get(n) {
                    add(num(p.get("offset")), num(p.get("thickness")));
                }
            }
            for n in v_all.iter().chain(&h_all).chain(&sides).flatten() {
                if let Some(m) = mullions.get(n) {
                    add(num(m.get("offset_y")), num(m.get("profile").and_then(|p| p.get("depth"))));
                }
            }
            let (front, back) = reach.unwrap_or((0.0, 0.0));

            let mut mullion_bars: HashMap<String, Bar> = HashMap::new();
            let mut bar = |name: Option<String>, out: &mut Vec<Value>| -> Option<Bar> {
                let name = name?;
                if let Some(existing) = mullion_bars.get(&name) {
                    return Some(existing.clone());
                }
                let m = mullions.get(&name)?;
                let profile = m.get("profile").unwrap_or(&Value::Null);
                if num(m.get("offset_x")).abs() > SAME {
                    shifted.insert(name.clone());
                }
                let offset = round(num(m.get("offset_y")));
                let width = num(profile.get("width"));
                let (ir_name, new) = name_for("mullion", &name, offset);
                if new {
                    let mut def = json!({
                        "kind": "mullion", "name": ir_name, "width_mm": width,
                        "depth_mm": num(profile.get("depth")), "offset_mm": offset,
                    });
                    if let Some(mat) = m.get("material").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        def["material"] = json!(names.get(mat).map_or(mat, String::as_str));
                    }
                    out.push(def);
                }
                let b = Bar { name: ir_name, width };
                mullion_bars.insert(name, b.clone());
                Some(b)
            };
            let vertical = bar(vertical, system_types);
            let horizontal = bar(horizontal, system_types);
            let borders = sides.map(|s| bar(s, system_types));
            // Register all remaining project mullion types so mixed patterns and per-segment overrides resolve to IR system types.
            let mut extra_mullions: Vec<String> = v_all
                .iter()
                .chain(&h_all)
                .flatten()
                .cloned()
                .chain(mullions.keys().cloned())
                .collect();
            extra_mullions.sort();
            extra_mullions.dedup();
            for m_name in extra_mullions {
                let _ = bar(Some(m_name), system_types);
            }

            let panel = default_panel.clone().or_else(|| most_used(panel_list.iter().cloned()));
            panel_list.extend(default_panel);
            // A wall may give one cell any panel type of the project.
            panel_list.extend(panels.keys().cloned());
            let mut panel_names = HashMap::new();
            for n in panel_list {
                let Some(p) = panels.get(&n) else { continue };
                if panel_names.contains_key(&n) {
                    continue;
                }
                let offset = round(num(p.get("offset")));
                let (ir_name, new) = name_for("panel", &n, offset);
                if new {
                    let mut def = json!({
                        "kind": "curtain_panel", "name": ir_name,
                        "thickness_mm": num(p.get("thickness")), "offset_mm": offset,
                    });
                    if let Some(mat) = p.get("material").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        def["material"] = json!(names.get(mat).map_or(mat, String::as_str));
                    }
                    system_types.push(def);
                }
                panel_names.insert(n, ir_name);
            }
            let panel = panel.and_then(|n| panel_names.get(&n).cloned());

            let mut picks = Map::new();
            for (side, b) in ["left", "right", "bottom", "top", "vertical", "horizontal"]
                .iter()
                .zip(borders.iter().chain([&vertical, &horizontal]))
            {
                if let Some(b) = b {
                    picks.insert(side.to_string(), json!(b.name));
                }
            }
            let mut curtain = Map::new();
            curtain.insert("mullions".into(), Value::Object(picks));
            if let Some(p) = &panel {
                curtain.insert("panel".into(), json!(p));
            }
            let continuous = if layout.get("continuous").and_then(Value::as_str) == Some("horizontal") {
                curtain.insert("continuous".into(), json!("horizontal"));
                "horizontal".to_string()
            } else {
                "vertical".to_string()
            };
            wall_types.push(json!({ "kind": "wall", "name": type_name, "curtain": curtain }));

            let min_panel = layout.get("min_panel").and_then(Value::as_f64).unwrap_or(50.0);
            let thickness = val.get("thickness").and_then(Value::as_f64).filter(|t| *t > 0.0).unwrap_or(front + back);
            out.types.insert(
                type_name.clone(),
                CurtainType {
                    layout: layout.clone(),
                    thickness,
                    front,
                    vertical,
                    horizontal,
                    borders,
                    mullion_bars,
                    panel,
                    panel_names,
                    continuous,
                    min_panel,
                },
            );
        }
        system_types.extend(wall_types);
        if !shifted.is_empty() {
            out.warn(
                "BIMCRAFT_CURTAIN_MULLION_SHIFT",
                format!(
                    "Mullion types shifted along the wall face are placed on their grid line: {}.",
                    shifted.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
                json!({ "types": shifted }),
            );
        }
        out
    }

    fn warn(&mut self, code: &str, message: String, metrics: Value) {
        self.warnings.push(json!({
            "filter": "bimmux-bimcraft", "level": "warn", "code": code, "message": message, "metrics": metrics,
        }));
    }

    /// The grid, panels and missing mullions of one wall `length` by `height`. `ratio`: how much longer the IR curve is than
    /// the location line, on a curved wall.
    pub fn plan(&self, type_name: &str, wall: &Value, length: f64, height: f64, ratio: f64) -> Option<CurtainPlan> {
        let t = self.types.get(type_name)?;
        let edits = wall.get("curtain").filter(|c| c.is_object());
        let col_pattern = t.layout.get("columns").unwrap_or(&Value::Null);
        let row_pattern = t.layout.get("rows").unwrap_or(&Value::Null);
        let mut columns = divide(col_pattern, length);
        let mut rows = divide_rows(&t.layout, edits, height);
        if columns.is_empty() || rows.is_empty() {
            return None;
        }
        let mut notes = Vec::new();
        by_hand(&mut columns, edits, "vertical", length, segments(col_pattern).len());
        for s in &mut columns {
            (s.from, s.to) = (s.from * ratio, s.to * ratio);
        }
        by_hand(&mut rows, edits, "horizontal", height, segments(row_pattern).len());

        let width = |b: &Option<Bar>| b.as_ref().map_or(0.0, |b| b.width);
        let edge = |inner: &Option<Bar>, border: &Option<Bar>, at_border: bool| {
            if at_border { width(border) } else { width(inner) / 2.0 }
        };
        let flag = |k: &str| edits.and_then(|e| e.get(k)).and_then(Value::as_bool).unwrap_or(false);
        let small = |s: &Span, first: bool, last: bool, inner: &Option<Bar>, a: &Option<Bar>, z: &Option<Bar>| {
            s.to - s.from - edge(inner, a, first) - edge(inner, z, last) <= t.min_panel
        };
        if flag("absorb_columns") {
            absorb_ends(&mut columns, |s, f, l| small(s, f, l, &t.vertical, &t.borders[0], &t.borders[1]));
        }
        if flag("absorb_rows") {
            absorb_ends(&mut rows, |s, f, l| small(s, f, l, &t.horizontal, &t.borders[2], &t.borders[3]));
        }

        let turned = num(t.layout.get("angle")) != 0.0;
        let staggered = [col_pattern, row_pattern].iter().any(|d| {
            d.get("offsets").and_then(Value::as_array).is_some_and(|a| a.iter().filter_map(Value::as_f64).any(|o| o != 0.0))
        });
        if turned || staggered {
            notes.push("its turned or staggered grid is laid out straight".to_string());
        }

        // Exceptions by BIMCraft address: a type name, or nothing.
        let mut parts: HashMap<(String, i64, i64), Option<String>> = HashMap::new();
        for p in edits.and_then(|e| e.get("parts")).and_then(Value::as_array).into_iter().flatten() {
            if let Some(at) = address(p.get("at").unwrap_or(p)) {
                parts.insert(at, p.get("type").and_then(Value::as_str).map(|n| self.resolve(n)));
            }
        }
        let gone: BTreeSet<(String, i64, i64)> = edits
            .and_then(|e| e.get("removed"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(address)
            .collect();

        let (nc, nr) = (columns.len(), rows.len());
        let past = |spans: &[Span]| spans.iter().filter(|s| !s.manual).map(|s| s.index + 1).max().unwrap_or(0);
        let index = |spans: &[Span], i: usize| spans.get(i).map_or_else(|| past(spans), |s| s.index);
        let pattern_bar = |grid: &str, r: usize, c: usize, fallback: &Option<Bar>| -> Option<Bar> {
            let entry = t.layout.get(grid).and_then(|g| g.get(r)).and_then(|x| x.get(c))?;
            let obj = entry.as_object()?;
            if let Some(raw_name) = obj.get("type").and_then(Value::as_str) {
                let resolved = self.resolve(raw_name);
                t.mullion_bars.get(&resolved).cloned().or_else(|| fallback.clone())
            } else {
                fallback.clone()
            }
        };

        let mut unresolved_mullions = false;
        let mut missing: Vec<Value> = Vec::new();
        let mut mullion_types: Vec<Value> = Vec::new();
        let mut removed_grid_segments: Vec<Value> = Vec::new();

        let mut vertical = vec![vec![0.0; nr]; nc + 1];
        for (i, line) in vertical.iter_mut().enumerate() {
            for (r, cell) in line.iter_mut().enumerate() {
                let default_bar = match i {
                    0 => &t.borders[0],
                    _ if i == nc => &t.borders[1],
                    _ => &t.vertical,
                };
                let at = ("vertical".to_string(), index(&columns, i), rows[r].index);
                if gone.contains(&at) {
                    if i > 0 && i < nc {
                        removed_grid_segments.push(json!({
                            "axis": "v",
                            "line_index": i - 1,
                            "segment_index": r
                        }));
                    } else if default_bar.is_some() {
                        let (column, side) = if i == nc { (nc - 1, "right") } else { (i, "left") };
                        missing.push(json!({ "column": column, "row": r, "side": side }));
                    }
                    continue;
                }
                let actual: Option<Bar> = match parts.get(&at) {
                    Some(None) => None,
                    Some(Some(raw_type)) => match t.mullion_bars.get(raw_type) {
                        Some(bar) => Some(bar.clone()),
                        None => {
                            unresolved_mullions = true;
                            default_bar.clone()
                        }
                    },
                    None => match i {
                        0 => t.borders[0].clone(),
                        _ if i == nc => t.borders[1].clone(),
                        _ if columns[i].manual => t.vertical.clone(),
                        _ => pattern_bar("vertical", rows[r].seg, columns[i].seg, &t.vertical),
                    },
                };
                match actual {
                    Some(bar) => {
                        *cell = bar.width;
                        if default_bar.as_ref().map(|d| d.name.as_str()) != Some(bar.name.as_str()) {
                            let (column, side) = if i == nc { (nc - 1, "right") } else { (i, "left") };
                            mullion_types.push(json!({
                                "column": column,
                                "row": r,
                                "side": side,
                                "type": bar.name
                            }));
                        }
                    }
                    None => {
                        if default_bar.is_some() {
                            let (column, side) = if i == nc { (nc - 1, "right") } else { (i, "left") };
                            missing.push(json!({ "column": column, "row": r, "side": side }));
                        }
                    }
                }
            }
        }
        let mut horizontal = vec![vec![0.0; nc]; nr + 1];
        for (j, line) in horizontal.iter_mut().enumerate() {
            for (c, cell) in line.iter_mut().enumerate() {
                let default_bar = match j {
                    0 => &t.borders[2],
                    _ if j == nr => &t.borders[3],
                    _ => &t.horizontal,
                };
                let at = ("horizontal".to_string(), columns[c].index, index(&rows, j));
                if gone.contains(&at) {
                    if j > 0 && j < nr {
                        removed_grid_segments.push(json!({
                            "axis": "u",
                            "line_index": j - 1,
                            "segment_index": c
                        }));
                    } else if default_bar.is_some() {
                        let (row, side) = if j == nr { (nr - 1, "top") } else { (j, "bottom") };
                        missing.push(json!({ "column": c, "row": row, "side": side }));
                    }
                    continue;
                }
                let actual: Option<Bar> = match parts.get(&at) {
                    Some(None) => None,
                    Some(Some(raw_type)) => match t.mullion_bars.get(raw_type) {
                        Some(bar) => Some(bar.clone()),
                        None => {
                            unresolved_mullions = true;
                            default_bar.clone()
                        }
                    },
                    None => match j {
                        0 => t.borders[2].clone(),
                        _ if j == nr => t.borders[3].clone(),
                        _ if rows[j].manual => t.horizontal.clone(),
                        _ => pattern_bar("horizontal", rows[j].seg, columns[c].seg, &t.horizontal),
                    },
                };
                match actual {
                    Some(bar) => {
                        *cell = bar.width;
                        if default_bar.as_ref().map(|d| d.name.as_str()) != Some(bar.name.as_str()) {
                            let (row, side) = if j == nr { (nr - 1, "top") } else { (j, "bottom") };
                            mullion_types.push(json!({
                                "column": c,
                                "row": row,
                                "side": side,
                                "type": bar.name
                            }));
                        }
                    }
                    None => {
                        if default_bar.is_some() {
                            let (row, side) = if j == nr { (nr - 1, "top") } else { (j, "bottom") };
                            missing.push(json!({ "column": c, "row": row, "side": side }));
                        }
                    }
                }
            }
        }
        if unresolved_mullions {
            notes.push("mullions with an unknown type keep the type's own mullion".to_string());
        }

        // Per-node join order overrides (from BIMCraft `joins` or `mullion_joins`).
        let mut join_map: BTreeMap<(usize, usize), String> = BTreeMap::new();
        let line_pos = |spans: &[Span], target_idx: i64| -> Option<usize> {
            if let Some(pos) = spans.iter().position(|s| s.index == target_idx) {
                Some(pos)
            } else if target_idx == past(spans) {
                Some(spans.len())
            } else {
                None
            }
        };
        let raw_joins = edits
            .and_then(|e| e.get("joins").or_else(|| e.get("mullion_joins")))
            .and_then(Value::as_array);
        for item in raw_joins.into_iter().flatten() {
            let cont_raw = item
                .get("continuous")
                .or_else(|| item.get("join"))
                .and_then(Value::as_str);
            let Some(cont) = cont_raw.filter(|s| *s == "vertical" || *s == "horizontal") else {
                continue;
            };
            let coords = if let (Some(u), Some(v)) = (
                item.get("u_index").and_then(Value::as_u64),
                item.get("v_index").and_then(Value::as_u64),
            ) {
                let (u, v) = (u as usize, v as usize);
                (u <= nr && v <= nc).then_some((u, v))
            } else {
                let at_obj = item.get("at").unwrap_or(item);
                match (
                    at_obj.get("column").and_then(Value::as_i64),
                    at_obj.get("row").and_then(Value::as_i64),
                ) {
                    (Some(col_idx), Some(row_idx)) => {
                        match (line_pos(&rows, row_idx), line_pos(&columns, col_idx)) {
                            (Some(u), Some(v)) => Some((u, v)),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            };
            if let Some((u, v)) = coords {
                if cont != t.continuous {
                    join_map.insert((u, v), cont.to_string());
                } else {
                    join_map.remove(&(u, v));
                }
            }
        }
        let mullion_joins: Vec<Value> = join_map
            .into_iter()
            .map(|((u, v), cont)| json!({ "u_index": u, "v_index": v, "continuous": cont }))
            .collect();

        let mut panels: Vec<Value> = Vec::new();
        let mut unresolved_panels = 0usize;
        for (r, row) in rows.iter().enumerate() {
            for (c, column) in columns.iter().enumerate() {
                let filled = |k: &str| {
                    edits.and_then(|e| e.get(k)).and_then(Value::as_array).is_some_and(|a| {
                        a.iter().any(|x| x.get(0).and_then(Value::as_i64) == Some(column.index) && x.get(1).and_then(Value::as_i64) == Some(row.index))
                    })
                };
                if filled("openings") || filled("walled") {
                    continue;
                }
                let name = match parts.get(&("panel".to_string(), column.index, row.index)) {
                    Some(n) => n.clone(),
                    None => t
                        .layout
                        .get("panels")
                        .and_then(|g| g.get(row.seg))
                        .and_then(|x| x.get(column.seg))
                        .and_then(Value::as_str)
                        .or_else(|| t.layout.get("default_panel").and_then(Value::as_str))
                        .map(|n| self.resolve(n)),
                };
                match name {
                    None => {
                        if t.panel.is_some() {
                            panels.push(json!({ "column": c, "row": r, "type": "Empty" }));
                        }
                    }
                    Some(raw_n) => match t.panel_names.get(&raw_n) {
                        None => unresolved_panels += 1,
                        Some(n) if Some(n) != t.panel.as_ref() => {
                            panels.push(json!({ "column": c, "row": r, "type": n }));
                        }
                        _ => {}
                    },
                }
            }
        }
        if unresolved_panels > 0 && t.panel.is_some() {
            notes.push(format!("{unresolved_panels} cell(s) with an unknown panel type get the type's panel"));
        }
        if edits.and_then(|e| e.get("walled")).and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
            notes.push("cells filled by a wall get the type's panel behind it".to_string());
        }

        let sizes = |spans: &[Span]| spans.iter().map(|s| round(s.to - s.from)).collect::<Vec<_>>();
        let mut spec = json!({ "columns": sizes(&columns), "rows": sizes(&rows) });
        if !panels.is_empty() {
            spec["panels"] = Value::Array(panels);
        }
        if !missing.is_empty() {
            spec["remove_mullions"] = Value::Array(missing);
        }
        if !mullion_types.is_empty() {
            spec["mullion_types"] = Value::Array(mullion_types);
        }
        if !removed_grid_segments.is_empty() {
            fn seg_sort_key(v: &Value) -> (&str, u64, u64) {
                (
                    v.get("axis").and_then(Value::as_str).unwrap_or(""),
                    v.get("line_index").and_then(Value::as_u64).unwrap_or(0),
                    v.get("segment_index").and_then(Value::as_u64).unwrap_or(0),
                )
            }
            removed_grid_segments.sort_by(|a, b| seg_sort_key(a).cmp(&seg_sort_key(b)));
            spec["removed_grid_segments"] = Value::Array(removed_grid_segments);
        }
        if !mullion_joins.is_empty() {
            spec["mullion_joins"] = Value::Array(mullion_joins);
        }
        Some(CurtainPlan { spec, thickness: t.thickness, notes, columns, rows, vertical, horizontal })
    }
}

fn address(v: &Value) -> Option<(String, i64, i64)> {
    Some((v.get("part")?.as_str()?.to_string(), v.get("column")?.as_i64()?, v.get("row")?.as_i64()?))
}

/// How far to the left of its location line the middle of a curtain wall lies.
pub fn middle_offset(wall: &Value, thickness: f64) -> f64 {
    match wall.get("location").and_then(Value::as_str).unwrap_or("centre") {
        "exterior-finish" | "exterior-core" => -thickness / 2.0,
        "interior-finish" | "interior-core" => thickness / 2.0,
        _ => 0.0,
    }
}

/// How far to the left of its location line BIMCraft's curtain grid plane lies (`walls::faces.0 - envelope.0`).
pub fn grid_plane_offset(wall: &Value, thickness: f64, front: f64) -> f64 {
    let ext = match wall.get("location").and_then(Value::as_str).unwrap_or("centre") {
        "exterior-finish" | "exterior-core" => 0.0,
        "interior-finish" | "interior-core" => thickness,
        _ => thickness / 2.0,
    };
    ext - front
}

// ----------------------------------------------------------------------------------------------------------------------
// Families that fill cells
// ----------------------------------------------------------------------------------------------------------------------

/// Doors and windows of one family that fill curtain wall cells: a definition apart from the one for ordinary walls,
/// with a type for each clear cell size.
#[derive(Default)]
pub struct CellFamilies {
    /// (family, wall thickness in 0.1 mm) -> its types.
    used: BTreeMap<(String, i64), CellTypes>,
}

/// IR type name -> (BIMCraft type, width, height)
type CellTypes = BTreeMap<String, (String, f64, f64)>;

const WALL_THICKNESS: &str = "Wall Thickness";

impl CellFamilies {
    /// Notes an insert and gives its IR family and type names.
    pub fn add(&mut self, family: &str, family_val: Option<&Value>, type_name: &str, cell: &CellBox, thickness: f64) -> (String, String) {
        // Only a family that measures its wall differs from one curtain wall to another.
        let depth = if family_val.is_some_and(|f| f.to_string().contains(WALL_THICKNESS)) { (thickness * 10.0).round() as i64 } else { 0 };
        let ir_type = format!("{type_name} {}x{}", fmt(cell.width), fmt(cell.height));
        self.used
            .entry((family.to_string(), depth))
            .or_default()
            .insert(ir_type.clone(), (type_name.to_string(), round(cell.width), round(cell.height)));
        (Self::name(family, depth), ir_type)
    }

    fn name(family: &str, depth: i64) -> String {
        if depth == 0 { format!("{family} (curtain)") } else { format!("{family} (curtain {})", depth as f64 / 10.0) }
    }

    /// (IR family name, BIMCraft family with a type for each cell size) for each family that fills a cell.
    pub fn definitions(&self, families: &Map<String, Value>, type_label: impl Fn(&str, &str) -> String) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        for ((family, depth), types) in &self.used {
            let Some(base) = families.get(family) else { continue };
            let mut fam = base.clone();
            if *depth != 0 {
                put_thickness(&mut fam, &format!("{}", *depth as f64 / 10.0));
            }
            let own = base.get("types").and_then(Value::as_object);
            let mut map = Map::new();
            for (ir_type, (bc_type, width, height)) in types {
                let mut values = own
                    .and_then(|t| t.get(bc_type).or_else(|| t.iter().find(|(k, _)| type_label(family, k) == *bc_type).map(|(_, v)| v)))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                values.insert("Width".into(), json!(width));
                values.insert("Height".into(), json!(height));
                map.insert(ir_type.clone(), Value::Object(values));
            }
            fam["types"] = Value::Object(map);
            // Meshes for forms Revit can't build are made at the defaults: make those a size that is used.
            if let Some((_, width, height)) = types.values().next() {
                for p in fam.get_mut("parameters").and_then(Value::as_array_mut).into_iter().flatten() {
                    match p.get("name").and_then(Value::as_str) {
                        Some("Width") => p["value"] = json!(width),
                        Some("Height") => p["value"] = json!(height),
                        _ => {}
                    }
                }
            }
            out.push((Self::name(family, *depth), fam));
        }
        out
    }
}

/// Curtain panel families have no host wall to measure, so expressions get its thickness as a number.
fn put_thickness(v: &mut Value, thickness: &str) {
    match v {
        Value::String(s) if s.contains(WALL_THICKNESS) => *s = s.replace(WALL_THICKNESS, thickness),
        Value::Array(a) => a.iter_mut().for_each(|x| put_thickness(x, thickness)),
        Value::Object(o) => o.values_mut().for_each(|x| put_thickness(x, thickness)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(columns: Value) -> CurtainTypes {
        let bar = json!({ "type": "50 x 150" });
        let types = json!({
            "mullion": { "50 x 150": { "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 }, "offset_y": 50.0, "material": "m1" } },
            "curtain_panel": { "Glazed": { "thickness": 24.0 }, "Spandrel": { "thickness": 24.0 } },
            "wall": {
                "Brick": { "thickness": 200.0 },
                "SF": { "thickness": 150.0, "curtain": {
                    "columns": columns, "rows": { "segments": [2200.0, 800.0] },
                    "panels": [["Glazed", "Glazed"], ["Glazed", "Glazed"]],
                    "vertical": [[bar, bar], [bar, bar]], "horizontal": [[bar, bar], [bar, bar]],
                    "borders": { "left": bar, "right": bar, "bottom": bar, "top": bar }
                } }
            }
        });
        let names = HashMap::from([("m1".to_string(), "Metal".to_string())]);
        let mut system = Vec::new();
        let unused = HashSet::from(["Brick".to_string()]);
        CurtainTypes::read(types.as_object().unwrap(), &names, &unused, &mut system);
        assert!(system.is_empty(), "a curtain type no wall has stays out: {system:?}");
        let used = HashSet::from(["SF".to_string()]);
        let out = CurtainTypes::read(types.as_object().unwrap(), &names, &used, &mut system);
        assert_eq!(system.len(), 4, "a mullion, two panels and the wall type: {system:?}");
        assert_eq!(system[0]["material"], "Metal");
        assert_eq!(system[0]["offset_mm"], 50.0, "mullion offset is from BIMCraft's grid plane");
        assert_eq!(system[1]["offset_mm"], 0.0);
        assert_eq!(system[3]["curtain"]["mullions"]["vertical"], "50 x 150");
        out
    }

    /// Expected numbers are what `bimcraft-cli curtain_parts` gives for the same wall.
    #[test]
    fn lays_the_grid_out_as_bimcraft_does_and_finds_the_clear_cell() {
        let t = types(json!({ "segments": [1500.0, 1000.0], "justify": "centre" }));
        let wall = json!({ "curtain": {
            "parts": [
                { "at": { "part": "horizontal", "column": 1, "row": 0 }, "type": null },
                { "at": { "part": "panel", "column": 2, "row": 0 }, "type": "Spandrel" },
                { "at": { "part": "vertical", "column": 3, "row": 1 }, "type": null }
            ],
            "openings": [[1, 0]]
        } });
        let p = t.plan("SF", &wall, 6000.0, 3000.0, 1.0).unwrap();
        assert_eq!(p.spec["columns"], json!([500.0, 1500.0, 1000.0, 1500.0, 1000.0, 500.0]));
        assert_eq!(p.spec["rows"], json!([2200.0, 800.0]));
        assert_eq!(p.spec["panels"], json!([{ "column": 3, "row": 0, "type": "Spandrel" }]));
        assert_eq!(
            p.spec["remove_mullions"],
            json!([{ "column": 4, "row": 1, "side": "left" }, { "column": 2, "row": 0, "side": "bottom" }])
        );
        assert_eq!(p.cell(1, 0), Some(CellBox { column: 2, row: 0, left: 2025.0, bottom: 0.0, width: 950.0, height: 2175.0 }));
        assert!(p.cell(9, 0).is_none());
        assert!(t.plan("Brick", &wall, 6000.0, 3000.0, 1.0).is_none());
    }

    #[test]
    fn fits_evenly_and_keeps_lines_moved_by_hand() {
        let t = types(json!({ "segments": [1200.0], "fit": "evenly" }));
        let p = t.plan("SF", &json!({}), 5000.0, 3000.0, 1.0).unwrap();
        assert_eq!(p.spec["columns"], json!([1250.0, 1250.0, 1250.0, 1250.0]));
        let moved = json!({ "curtain": { "grids": [
            { "way": "vertical", "at": 1400.0, "number": 0, "moved": 1 },
            { "way": "horizontal", "at": 400.0, "number": 0 }
        ] } });
        let p = t.plan("SF", &moved, 5000.0, 3000.0, 1.0).unwrap();
        assert_eq!(p.spec["columns"], json!([1400.0, 1100.0, 1250.0, 1250.0]));
        assert_eq!(p.spec["rows"], json!([400.0, 1800.0, 800.0]));
        assert_eq!(p.cell(MANUAL_LINE, 0).map(|c| c.column), Some(1));
    }

    #[test]
    fn a_family_in_a_cell_gets_its_size_and_the_wall_thickness() {
        let families = json!({ "Door": { "category": "door",
            "forms": [{ "to": "Height", "sketch": [{ "start": ["-Width / 2", "-Wall Thickness / 2"] }] }],
            "types": { "900": { "Width": 900.0, "Height": 2100.0, "Frame": 40.0 } } } });
        let families = families.as_object().unwrap();
        let mut cells = CellFamilies::default();
        let cell = CellBox { column: 1, row: 0, left: 0.0, bottom: 0.0, width: 950.0, height: 2175.0 };
        let (family, ty) = cells.add("Door", families.get("Door"), "900", &cell, 150.0);
        assert_eq!((family.as_str(), ty.as_str()), ("Door (curtain 150)", "900 950x2175"));
        let defs = cells.definitions(families, |_, t| t.to_string());
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].1["types"], json!({ "900 950x2175": { "Width": 950.0, "Height": 2175.0, "Frame": 40.0 } }));
        assert_eq!(defs[0].1["forms"][0]["sketch"][0]["start"][1], "-150 / 2");
    }

    #[test]
    fn grid_plane_offset_matches_bimcraft_envelope_for_all_locations_and_mullions() {
        let v_bar = json!({ "type": "V_220" });
        let h_bar = json!({ "type": "H_100" });
        let types = json!({
            "mullion": {
                "V_220": { "profile": { "kind": "rectangular", "width": 60.0, "depth": 220.0 }, "offset_y": 90.0 },
                "H_100": { "profile": { "kind": "rectangular", "width": 40.0, "depth": 100.0 }, "offset_y": -30.0 }
            },
            "curtain_panel": {
                "Glazed_Off": { "thickness": 24.0, "offset": 15.0 }
            },
            "wall": {
                "TwoThick": {
                    "thickness": 280.0,
                    "curtain": {
                        "columns": { "segments": [1000.0] }, "rows": { "segments": [2400.0] },
                        "panels": [["Glazed_Off"]],
                        "vertical": [[v_bar]], "horizontal": [[h_bar]],
                        "borders": { "left": v_bar, "right": v_bar, "bottom": h_bar, "top": h_bar }
                    }
                },
                "NoMull": {
                    "thickness": 24.0,
                    "curtain": {
                        "columns": { "segments": [1000.0] }, "rows": { "segments": [2400.0] },
                        "panels": [["Glazed_Off"]],
                        "vertical": [[null]], "horizontal": [[null]],
                        "borders": { "left": null, "right": null, "bottom": null, "top": null }
                    }
                }
            }
        });
        let used = HashSet::from(["TwoThick".to_string(), "NoMull".to_string()]);
        let mut system = Vec::new();
        let ct = CurtainTypes::read(types.as_object().unwrap(), &HashMap::new(), &used, &mut system);

        let two = ct.get("TwoThick").unwrap();
        assert_eq!((two.thickness, two.front), (280.0, 200.0));
        assert_eq!(grid_plane_offset(&json!({ "location": "exterior-finish" }), two.thickness, two.front), -200.0);
        assert_eq!(grid_plane_offset(&json!({ "location": "interior-finish" }), two.thickness, two.front), 80.0);
        assert_eq!(grid_plane_offset(&json!({ "location": "centre" }), two.thickness, two.front), -60.0);
        assert_eq!(grid_plane_offset(&json!({}), two.thickness, two.front), -60.0);

        let nm = ct.get("NoMull").unwrap();
        assert_eq!((nm.thickness, nm.front), (24.0, 27.0));
        assert_eq!(grid_plane_offset(&json!({ "location": "exterior-finish" }), nm.thickness, nm.front), -27.0);
        assert_eq!(grid_plane_offset(&json!({ "location": "interior-finish" }), nm.thickness, nm.front), -3.0);
        assert_eq!(grid_plane_offset(&json!({ "location": "centre" }), nm.thickness, nm.front), -15.0);

        // Mullion and panel offsets stay relative to the grid plane, so shared types are not duplicated.
        let offsets: HashMap<String, f64> = system
            .iter()
            .filter(|s| matches!(s["kind"].as_str(), Some("mullion" | "curtain_panel")))
            .map(|s| (s["name"].as_str().unwrap().to_string(), s["offset_mm"].as_f64().unwrap()))
            .collect();
        assert_eq!(offsets.get("V_220"), Some(&90.0));
        assert_eq!(offsets.get("H_100"), Some(&-30.0));
        assert_eq!(offsets.get("Glazed_Off"), Some(&15.0));
    }
}

#[cfg(test)]
#[path = "curtain_tests.rs"]
mod curtain_tests;
