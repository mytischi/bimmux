//! Curtain walls from `wall.curtain` (cell sizes) and the `curtain` system type: mullions and panels as separate boxes,
//! with the cells taken by hosted doors and windows left open.

use crate::primitives::{axis_box, extruded_polygon_prism_with_holes, fit_arc_2d, RawMesh};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

const SIDES: [&str; 6] = ["left", "right", "bottom", "top", "vertical", "horizontal"];

#[derive(Debug, Clone)]
pub struct CurtainBar {
    pub name: String,
    pub width_mm: f64,
    pub depth_mm: f64,
    pub offset_mm: f64,
    pub offset_x_mm: f64,
    pub offset_y_mm: f64,
    pub angle_deg: f64,
    pub profile_polygon: Option<Vec<[f64; 2]>>,
    pub material: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CurtainPanel {
    pub name: String,
    pub thickness_mm: f64,
    pub offset_mm: f64,
    pub material: Option<String>,
}

/// A curtain wall type of `system_types[]` with its mullion and panel types looked up.
#[derive(Debug, Clone, Default)]
pub struct CurtainType {
    pub bars: HashMap<String, CurtainBar>,
    pub bar_names: HashMap<String, String>,
    pub has_mullions_spec: bool,
    pub panel: Option<CurtainPanel>,
    pub panel_name: Option<String>,
    pub continuous: String,
}

/// Everything the document says about curtain walls, by lowercase names and keys.
#[derive(Debug, Clone, Default)]
pub struct CurtainCatalog {
    pub types: HashMap<String, CurtainType>,
    pub mullions: HashMap<String, CurtainBar>,
    pub panels: HashMap<String, CurtainPanel>,
    /// Cells filled by doors and windows, by host wall `sync_key`.
    pub filled: HashMap<String, HashSet<(usize, usize)>>,
}

/// Expected mullion and panel counts grouped by type name for verification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CurtainPartCounts {
    pub check_mullions: bool,
    pub check_panels: bool,
    pub mullions_by_type: BTreeMap<String, usize>,
    pub panels_by_type: BTreeMap<String, usize>,
}

/// One part of a curtain wall in wall coordinates: along the wall, across it (left is positive), and up from its base.
#[derive(Debug, Clone)]
pub struct CurtainPart {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub material: Option<String>,
    pub is_panel: bool,
    pub custom_mesh: Option<RawMesh>,
}

fn parse_pt2(v: Option<&Value>) -> Option<[f64; 2]> {
    let arr = v?.as_array()?;
    let u = arr.first()?.as_f64()?;
    let w = arr.get(1)?.as_f64()?;
    (u.is_finite() && w.is_finite()).then_some([u, w])
}

fn parse_mullion_profile_polygon(t: &Value) -> Option<Vec<[f64; 2]>> {
    if let Some(curves) = t.get("profile_curves").and_then(Value::as_array) {
        if !curves.is_empty() {
            let mut pts: Vec<[f64; 2]> = Vec::new();
            let push_pt = |out: &mut Vec<[f64; 2]>, p: [f64; 2]| {
                if out
                    .last()
                    .is_some_and(|l| (l[0] - p[0]).hypot(l[1] - p[1]) < 1e-3)
                {
                    return;
                }
                out.push(p);
            };
            for seg in curves {
                let (Some(start), Some(end)) = (parse_pt2(seg.get("start")), parse_pt2(seg.get("end"))) else {
                    continue;
                };
                push_pt(&mut pts, start);
                if seg.get("type").and_then(Value::as_str) == Some("arc") {
                    if let Some(mid) = parse_pt2(seg.get("mid")) {
                        if let Some(arc) = fit_arc_2d(start, mid, end) {
                            let steps = ((arc.sweep.abs() / (std::f64::consts::FRAC_PI_2 / 8.0)).ceil()
                                as usize)
                                .clamp(4, 64);
                            for i in 1..steps {
                                let a = arc.start_ang + arc.sweep * (i as f64 / steps as f64);
                                push_pt(
                                    &mut pts,
                                    [
                                        arc.center[0] + arc.radius * a.cos(),
                                        arc.center[1] + arc.radius * a.sin(),
                                    ],
                                );
                            }
                        }
                    }
                }
                push_pt(&mut pts, end);
            }
            if pts.len() >= 2 {
                if let (Some(first), Some(last)) = (pts.first().copied(), pts.last().copied()) {
                    if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
                        pts.pop();
                    }
                }
            }
            if pts.len() >= 3 {
                return Some(pts);
            }
        }
    }

    if let Some(raw_poly) = t.get("profile_polygon").and_then(Value::as_array) {
        let mut pts: Vec<[f64; 2]> = raw_poly.iter().filter_map(|v| parse_pt2(Some(v))).collect();
        if pts.len() >= 2 {
            if let (Some(first), Some(last)) = (pts.first().copied(), pts.last().copied()) {
                if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
                    pts.pop();
                }
            }
        }
        if pts.len() >= 3 {
            return Some(pts);
        }
    }

    None
}

fn poly_bbox_2d(poly: &[[f64; 2]]) -> Option<(f64, f64, f64, f64)> {
    let first = *poly.first()?;
    let (mut min_u, mut max_u, mut min_v, mut max_v) = (first[0], first[0], first[1], first[1]);
    for &[u, v] in &poly[1..] {
        min_u = min_u.min(u);
        max_u = max_u.max(u);
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    Some((min_u, max_u, min_v, max_v))
}

fn transform_profile_2d(poly: &[[f64; 2]], mirrored: bool, angle_deg: f64) -> Vec<[f64; 2]> {
    let mut pts: Vec<[f64; 2]> = if mirrored {
        poly.iter().rev().map(|&[u, v]| [-u, v]).collect()
    } else {
        poly.to_vec()
    };
    if angle_deg.is_finite() && angle_deg.abs() > 1e-6 {
        let rad = angle_deg.to_radians();
        let (s, c) = rad.sin_cos();
        for p in &mut pts {
            let (u, v) = (p[0], p[1]);
            p[0] = u * c - v * s;
            p[1] = u * s + v * c;
        }
    }
    pts
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn number(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn is_empty_panel_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.eq_ignore_ascii_case("empty")
        || trimmed.eq_ignore_ascii_case("empty system panel: empty")
        || trimmed.eq_ignore_ascii_case("empty panel")
}

/// `{column, row}` of a door's `cell` or of an entry of `curtain.panels` / `curtain.remove_mullions`.
pub fn read_cell(v: &Value) -> Option<(usize, usize)> {
    Some((
        v.get("column").and_then(Value::as_u64)? as usize,
        v.get("row").and_then(Value::as_u64)? as usize,
    ))
}

/// Resolves interior removed grid segments from both `removed_grid_segments` and `merged_cells`.
/// Each returned tuple is `(is_vertical, interior_line_index_1_based, segment_index)`.
pub fn curtain_removed_grid_segments(spec: &Value, cols: usize, rows: usize) -> HashSet<(bool, usize, usize)> {
    let mut out = HashSet::new();
    for r in spec
        .get("removed_grid_segments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (Some(axis), Some(line_idx), Some(seg_idx)) = (
            r.get("axis").and_then(Value::as_str),
            r.get("line_index").and_then(Value::as_u64).map(|x| x as usize),
            r.get("segment_index").and_then(Value::as_u64).map(|x| x as usize),
        ) else {
            continue;
        };
        match axis {
            "v" if line_idx + 1 < cols && seg_idx < rows => {
                out.insert((true, line_idx + 1, seg_idx));
            }
            "u" if line_idx + 1 < rows && seg_idx < cols => {
                out.insert((false, line_idx + 1, seg_idx));
            }
            _ => {}
        }
    }
    for mc in spec
        .get("merged_cells")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (Some(col), Some(row), Some(cs), Some(rs)) = (
            mc.get("column").and_then(Value::as_u64).map(|x| x as usize),
            mc.get("row").and_then(Value::as_u64).map(|x| x as usize),
            mc.get("col_span").and_then(Value::as_u64).map(|x| x as usize),
            mc.get("row_span").and_then(Value::as_u64).map(|x| x as usize),
        ) else {
            continue;
        };
        if cs < 1 || rs < 1 {
            continue;
        }
        for dc in 0..cs.saturating_sub(1) {
            for dr in 0..rs {
                if col + dc + 1 < cols && row + dr < rows {
                    out.insert((true, col + dc + 1, row + dr));
                }
            }
        }
        for dr in 0..rs.saturating_sub(1) {
            for dc in 0..cs {
                if row + dr + 1 < rows && col + dc < cols {
                    out.insert((false, row + dr + 1, col + dc));
                }
            }
        }
    }
    out
}

/// Groups `(column, row)` cells connected across removed interior grid segments into logical merged panels.
/// Each component is sorted by `(column, row)` so `component[0]` is its canonical anchor.
pub fn curtain_merged_components(
    cols: usize,
    rows: usize,
    removed_grid: &HashSet<(bool, usize, usize)>,
) -> Vec<Vec<(usize, usize)>> {
    let mut visited = vec![vec![false; rows]; cols];
    let mut components = Vec::new();
    for c in 0..cols {
        for r in 0..rows {
            if visited[c][r] {
                continue;
            }
            let mut comp = Vec::new();
            let mut q = VecDeque::new();
            visited[c][r] = true;
            q.push_back((c, r));
            while let Some((cc, rr)) = q.pop_front() {
                comp.push((cc, rr));
                if cc + 1 < cols && !visited[cc + 1][rr] && removed_grid.contains(&(true, cc + 1, rr)) {
                    visited[cc + 1][rr] = true;
                    q.push_back((cc + 1, rr));
                }
                if cc > 0 && !visited[cc - 1][rr] && removed_grid.contains(&(true, cc, rr)) {
                    visited[cc - 1][rr] = true;
                    q.push_back((cc - 1, rr));
                }
                if rr + 1 < rows && !visited[cc][rr + 1] && removed_grid.contains(&(false, rr + 1, cc)) {
                    visited[cc][rr + 1] = true;
                    q.push_back((cc, rr + 1));
                }
                if rr > 0 && !visited[cc][rr - 1] && removed_grid.contains(&(false, rr, cc)) {
                    visited[cc][rr - 1] = true;
                    q.push_back((cc, rr - 1));
                }
            }
            comp.sort();
            components.push(comp);
        }
    }
    components
}

fn side_key(c: usize, r: usize, side: &str) -> Option<(bool, usize, usize)> {
    match side {
        "left" => Some((true, c, r)),
        "right" => Some((true, c + 1, r)),
        "bottom" => Some((false, r, c)),
        "top" => Some((false, r + 1, c)),
        _ => None,
    }
}

impl CurtainCatalog {
    pub fn from_doc(doc: &Value) -> Self {
        let mut out = Self::default();
        let empty = Vec::new();
        let types = doc.get("system_types").and_then(Value::as_array).unwrap_or(&empty);
        for t in types {
            let Some(raw_name) = text(t, "name") else {
                continue;
            };
            let key = raw_name.to_lowercase();
            match t.get("kind").and_then(Value::as_str) {
                Some("mullion") => {
                    let profile_polygon = parse_mullion_profile_polygon(t);
                    let prof_bbox = profile_polygon.as_deref().and_then(poly_bbox_2d);
                    let offset_mm = number(t, "offset_mm").unwrap_or(0.0);
                    let offset_x_mm = number(t, "offset_x_mm").unwrap_or(0.0);
                    let offset_y_mm = number(t, "offset_y_mm").unwrap_or(offset_mm);
                    let angle_deg = number(t, "angle_deg").unwrap_or(0.0);
                    let width_mm = number(t, "width_mm")
                        .filter(|v| *v > 0.0)
                        .or_else(|| prof_bbox.map(|(u0, u1, _, _)| (u1 - u0).max(1.0)))
                        .unwrap_or(50.0);
                    let depth_mm = number(t, "depth_mm")
                        .filter(|v| *v > 0.0)
                        .or_else(|| prof_bbox.map(|(_, _, v0, v1)| (v1 - v0).max(1.0)))
                        .unwrap_or(100.0);
                    out.mullions.insert(
                        key,
                        CurtainBar {
                            name: raw_name,
                            width_mm,
                            depth_mm,
                            offset_mm,
                            offset_x_mm,
                            offset_y_mm,
                            angle_deg,
                            profile_polygon,
                            material: text(t, "material"),
                        },
                    );
                }
                Some("curtain_panel") => {
                    out.panels.insert(
                        key,
                        CurtainPanel {
                            name: raw_name,
                            thickness_mm: number(t, "thickness_mm").unwrap_or(25.0),
                            offset_mm: number(t, "offset_mm").unwrap_or(0.0),
                            material: text(t, "material"),
                        },
                    );
                }
                _ => {}
            }
        }
        for t in types {
            let (Some(name), Some(spec)) = (text(t, "name"), t.get("curtain")) else {
                continue;
            };
            let panel_name = text(spec, "panel");
            let has_mullions_spec = spec.get("mullions").and_then(Value::as_object).is_some();
            let mut ct = CurtainType {
                has_mullions_spec,
                panel: panel_name
                    .as_deref()
                    .and_then(|p| out.panels.get(&p.to_lowercase()).cloned()),
                panel_name,
                continuous: text(spec, "continuous")
                    .map(|s| s.to_lowercase())
                    .filter(|s| s == "horizontal" || s == "vertical")
                    .unwrap_or_else(|| "vertical".to_string()),
                ..Default::default()
            };
            for side in SIDES {
                if let Some(bar_name) = spec.get("mullions").and_then(|m| text(m, side)) {
                    ct.bar_names.insert(side.to_string(), bar_name.clone());
                    if let Some(bar) = out.mullions.get(&bar_name.to_lowercase()) {
                        ct.bars.insert(side.to_string(), bar.clone());
                    }
                }
            }
            out.types.insert(name.to_lowercase(), ct);
        }
        for el in doc.get("elements").and_then(Value::as_array).unwrap_or(&empty) {
            if let (Some(host), Some(cell)) = (text(el, "host_sync_key"), el.get("cell").and_then(read_cell)) {
                out.filled.entry(host.to_lowercase()).or_default().insert(cell);
            }
        }
        out
    }
}

impl CurtainType {
    /// How far the type reaches across the wall, mm.
    pub fn thickness_mm(&self) -> f64 {
        self.bars
            .values()
            .map(|b| b.depth_mm)
            .chain(self.panel.iter().map(|p| p.thickness_mm))
            .fold(0.0, f64::max)
    }
}

/// Thickness of a curtain wall type in `doc.system_types[]`, mm.
pub fn curtain_type_thickness_mm(doc: &Value, name: &str) -> Option<f64> {
    CurtainCatalog::from_doc(doc)
        .types
        .get(&name.trim().to_lowercase())
        .map(CurtainType::thickness_mm)
        .filter(|t| *t > 0.0)
}

/// Computes expected mullion counts by type and panel counts by type for one curtain wall element.
pub fn curtain_expected_part_counts(el: &Value, catalog: &CurtainCatalog) -> Option<CurtainPartCounts> {
    let spec = el.get("curtain")?;
    let ct = catalog.types.get(&text(el, "type_name")?.to_lowercase())?;
    let cols = spec.get("columns")?.as_array()?.len();
    let rows = spec.get("rows")?.as_array()?.len();
    if cols == 0 || rows == 0 {
        return None;
    }

    let key = text(el, "sync_key").unwrap_or_default().to_lowercase();
    let none = HashSet::new();
    let filled = catalog.filled.get(&key).unwrap_or(&none);

    let mut removed: HashSet<(bool, usize, usize)> = HashSet::new();
    for r in spec.get("remove_mullions").and_then(Value::as_array).into_iter().flatten() {
        if let (Some((c, w)), Some(side)) = (read_cell(r), r.get("side").and_then(Value::as_str)) {
            if let Some(k) = side_key(c, w, side) {
                removed.insert(k);
            }
        }
    }
    let removed_grid = curtain_removed_grid_segments(spec, cols, rows);

    let mut mullion_overrides: HashMap<(bool, usize, usize), String> = HashMap::new();
    for ov in spec.get("mullion_types").and_then(Value::as_array).into_iter().flatten() {
        if let (Some((c, w)), Some(side), Some(mtype)) = (
            read_cell(ov),
            ov.get("side").and_then(Value::as_str),
            text(ov, "type"),
        ) {
            if let Some(k) = side_key(c, w, side) {
                mullion_overrides.insert(k, mtype);
            }
        }
    }

    let side_of = |vertical: bool, line: usize| -> &'static str {
        match (vertical, line) {
            (true, 0) => "left",
            (true, l) if l == cols => "right",
            (true, _) => "vertical",
            (false, 0) => "bottom",
            (false, l) if l == rows => "top",
            (false, _) => "horizontal",
        }
    };

    let mut counts = CurtainPartCounts {
        check_mullions: ct.has_mullions_spec,
        check_panels: false,
        ..Default::default()
    };
    if ct.has_mullions_spec {
        for line in 0..=cols {
            for r in 0..rows {
                let k = (true, line, r);
                if removed.contains(&k) || removed_grid.contains(&k) {
                    continue;
                }
                if let Some(name) = mullion_overrides
                    .get(&k)
                    .or_else(|| ct.bar_names.get(side_of(true, line)))
                {
                    *counts.mullions_by_type.entry(name.clone()).or_insert(0) += 1;
                }
            }
        }
        for line in 0..=rows {
            for c in 0..cols {
                let k = (false, line, c);
                if removed.contains(&k) || removed_grid.contains(&k) {
                    continue;
                }
                if let Some(name) = mullion_overrides
                    .get(&k)
                    .or_else(|| ct.bar_names.get(side_of(false, line)))
                {
                    *counts.mullions_by_type.entry(name.clone()).or_insert(0) += 1;
                }
            }
        }
    }

    let own_panels: HashMap<(usize, usize), String> = spec
        .get("panels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| Some((read_cell(p)?, text(p, "type")?)))
        .collect();

    let mut all_panels_known = true;
    let mut non_filled_components = 0usize;
    for comp in curtain_merged_components(cols, rows, &removed_grid) {
        if comp.iter().any(|cell| filled.contains(cell)) {
            continue;
        }
        non_filled_components += 1;
        let panel_name = comp
            .iter()
            .find_map(|cell| own_panels.get(cell).cloned())
            .or_else(|| ct.panel_name.clone());
        if let Some(name) = panel_name {
            let normalized = if is_empty_panel_name(&name) {
                "Empty".to_string()
            } else {
                name
            };
            *counts.panels_by_type.entry(normalized).or_insert(0) += 1;
        } else {
            all_panels_known = false;
        }
    }
    counts.check_panels =
        ct.panel_name.is_some() || (non_filled_components > 0 && all_panels_known);

    Some(counts)
}

/// Boxes of a curtain wall, or `None` when the element has no cell sizes or its type is not in the document
/// (the wall is then shown as a plain one).
pub fn curtain_parts(el: &Value, catalog: &CurtainCatalog, scale: f64) -> Option<Vec<CurtainPart>> {
    let spec = el.get("curtain")?;
    let ct = catalog.types.get(&text(el, "type_name")?.to_lowercase())?;
    let lines = |key: &str| -> Option<Vec<f64>> {
        let mut at = vec![0.0];
        for s in spec.get(key)?.as_array()? {
            at.push(at[at.len() - 1] + s.as_f64()? * scale);
        }
        (at.len() > 1).then_some(at)
    };
    let (u, z) = (lines("columns")?, lines("rows")?);
    let (cols, rows) = (u.len() - 1, z.len() - 1);
    let key = text(el, "sync_key").unwrap_or_default().to_lowercase();
    let none = HashSet::new();
    let filled = catalog.filled.get(&key).unwrap_or(&none);

    // Sides without a mullion: (is_vertical, line, position along the line).
    let mut removed: HashSet<(bool, usize, usize)> = HashSet::new();
    for r in spec.get("remove_mullions").and_then(Value::as_array).into_iter().flatten() {
        if let (Some((c, w)), Some(side)) = (read_cell(r), r.get("side").and_then(Value::as_str)) {
            if let Some(k) = side_key(c, w, side) {
                removed.insert(k);
            }
        }
    }
    let removed_grid = curtain_removed_grid_segments(spec, cols, rows);

    struct MullionOverride<'a> {
        bar: &'a CurtainBar,
        rotation_deg: Option<f64>,
        mirrored: bool,
    }
    // Per-segment mullion overrides.
    let mut mullion_overrides: HashMap<(bool, usize, usize), MullionOverride<'_>> = HashMap::new();
    for ov in spec.get("mullion_types").and_then(Value::as_array).into_iter().flatten() {
        if let (Some((c, w)), Some(side), Some(mtype)) = (
            read_cell(ov),
            ov.get("side").and_then(Value::as_str),
            text(ov, "type"),
        ) {
            if let (Some(k), Some(bar)) = (side_key(c, w, side), catalog.mullions.get(&mtype.to_lowercase())) {
                let rotation_deg = number(ov, "rotation_deg");
                let mirrored = ov.get("mirrored").and_then(Value::as_bool).unwrap_or(false);
                mullion_overrides.insert(k, MullionOverride { bar, rotation_deg, mirrored });
            }
        }
    }

    // Per-node join order overrides: (u_index, v_index) -> is_vertical_continuous.
    let default_vert_cont = ct.continuous != "horizontal";
    let mut node_vert_cont: HashMap<(usize, usize), bool> = HashMap::new();
    for j in spec.get("mullion_joins").and_then(Value::as_array).into_iter().flatten() {
        let (Some(u_idx), Some(v_idx), Some(cont)) = (
            j.get("u_index").and_then(Value::as_u64).map(|x| x as usize),
            j.get("v_index").and_then(Value::as_u64).map(|x| x as usize),
            j.get("continuous").and_then(Value::as_str),
        ) else {
            continue;
        };
        if u_idx <= rows && v_idx <= cols {
            match cont {
                "vertical" => {
                    node_vert_cont.insert((u_idx, v_idx), true);
                }
                "horizontal" => {
                    node_vert_cont.insert((u_idx, v_idx), false);
                }
                _ => {}
            }
        }
    }
    let vert_cont_at = |u_idx: usize, v_idx: usize| -> bool {
        node_vert_cont.get(&(u_idx, v_idx)).copied().unwrap_or(default_vert_cont)
    };

    let side_of = |vertical: bool, line: usize| -> &'static str {
        match (vertical, line) {
            (true, 0) => "left",
            (true, l) if l == cols => "right",
            (true, _) => "vertical",
            (false, 0) => "bottom",
            (false, l) if l == rows => "top",
            (false, _) => "horizontal",
        }
    };
    // The mullion on a stretch of a line, with its extent square to the line (borders lie inside the wall)
    // and optional transformed 2D cross-section polygon in (cross-axis, depth-axis) wall-local coordinates.
    struct PlacedBar<'a> {
        bar: &'a CurtainBar,
        lo: f64,
        hi: f64,
        v_lo: f64,
        v_hi: f64,
        poly: Option<Vec<[f64; 2]>>,
    }

    let bar = |vertical: bool, line: usize, at: usize| -> Option<PlacedBar<'_>> {
        let k = (vertical, line, at);
        if removed.contains(&k) || removed_grid.contains(&k) {
            return None;
        }
        let (b, seg_rot, mirrored) = match mullion_overrides.get(&k) {
            Some(ov) => (ov.bar, ov.rotation_deg, ov.mirrored),
            None => (ct.bars.get(side_of(vertical, line))?, None, false),
        };
        let axis = if vertical { &u } else { &z };
        let p = axis[line];
        let is_first = line == 0;
        let is_last = line == axis.len() - 1;
        // Canonical IR contract: per-segment rotation_deg is an absolute angle overriding the type's angle_deg.
        let total_angle = seg_rot.unwrap_or(b.angle_deg);
        let ox = b.offset_x_mm;
        let oy = b.offset_y_mm;

        if b.profile_polygon.is_some() || total_angle.abs() > 1e-4 {
            let base_poly: Vec<[f64; 2]> = match &b.profile_polygon {
                Some(poly) => poly.clone(),
                None => {
                    let hw = b.width_mm * 0.5;
                    let hd = b.depth_mm * 0.5;
                    vec![[-hw, -hd], [hw, -hd], [hw, hd], [-hw, hd]]
                }
            };
            let transformed = transform_profile_2d(&base_poly, mirrored, total_angle);
            let (min_u, max_u, min_v, max_v) = poly_bbox_2d(&transformed)?;
            let shift_u = if is_first {
                p - min_u + ox
            } else if is_last {
                p - max_u + ox
            } else {
                p + ox
            };
            let shifted: Vec<[f64; 2]> = transformed
                .into_iter()
                .map(|[pu, pv]| [pu + shift_u, pv + oy])
                .collect();
            Some(PlacedBar {
                bar: b,
                lo: min_u + shift_u,
                hi: max_u + shift_u,
                v_lo: min_v + oy,
                v_hi: max_v + oy,
                poly: Some(shifted),
            })
        } else {
            let (lo, hi) = if is_first {
                (p + ox, p + b.width_mm + ox)
            } else if is_last {
                (p - b.width_mm + ox, p + ox)
            } else {
                (p - b.width_mm / 2.0 + ox, p + b.width_mm / 2.0 + ox)
            };
            Some(PlacedBar {
                bar: b,
                lo,
                hi,
                v_lo: oy - b.depth_mm / 2.0,
                v_hi: oy + b.depth_mm / 2.0,
                poly: None,
            })
        }
    };

    let mut parts = Vec::new();
    let mut add_bar = |pb: &PlacedBar<'_>, vertical: bool, a0: f64, a1: f64| {
        let (u0, u1, z0, z1) = if vertical {
            (pb.lo, pb.hi, a0, a1)
        } else {
            (a0, a1, pb.lo, pb.hi)
        };
        if u1 - u0 > 0.1 && z1 - z0 > 0.1 {
            let custom_mesh = pb.poly.as_ref().and_then(|poly| {
                if vertical {
                    extruded_polygon_prism_with_holes(poly, &[], z0, z1)
                } else {
                    // Poly is in (z, n), extruded along a (u0..u1); swap axes (z, n, a) -> (a, n, z)
                    // and reverse triangle winding so outward normals stay positive.
                    extruded_polygon_prism_with_holes(poly, &[], u0, u1).map(|(verts, tris)| {
                        let mapped_verts = verts
                            .into_iter()
                            .map(|[z_c, n_c, a_c]| [a_c, n_c, z_c])
                            .collect();
                        let mapped_tris = tris
                            .into_iter()
                            .map(|[i0, i1, i2]| [i0, i2, i1])
                            .collect();
                        (mapped_verts, mapped_tris)
                    })
                }
            });
            parts.push(CurtainPart {
                min: [u0, pb.v_lo, z0],
                max: [u1, pb.v_hi, z1],
                material: pb.bar.material.clone(),
                is_panel: false,
                custom_mesh,
            });
        }
    };

    // Vertical mullions, trimmed at nodes where horizontal is continuous.
    for line in 0..=cols {
        for r in 0..rows {
            if let Some(pb) = bar(true, line, r) {
                let mut z0 = z[r];
                let mut z1 = z[r + 1];
                if !vert_cont_at(r, line) {
                    if line > 0 {
                        if let Some(hb) = bar(false, r, line - 1) {
                            z0 = z0.max(hb.hi);
                        }
                    }
                    if line < cols {
                        if let Some(hb) = bar(false, r, line) {
                            z0 = z0.max(hb.hi);
                        }
                    }
                }
                if !vert_cont_at(r + 1, line) {
                    if line > 0 {
                        if let Some(hb) = bar(false, r + 1, line - 1) {
                            z1 = z1.min(hb.lo);
                        }
                    }
                    if line < cols {
                        if let Some(hb) = bar(false, r + 1, line) {
                            z1 = z1.min(hb.lo);
                        }
                    }
                }
                add_bar(&pb, true, z0, z1);
            }
        }
    }

    let clear_u = |c: usize, r: usize| {
        (
            bar(true, c, r).map_or(u[c], |pb| pb.hi),
            bar(true, c + 1, r).map_or(u[c + 1], |pb| pb.lo),
        )
    };
    let clear_z = |c: usize, r: usize| {
        (
            bar(false, r, c).map_or(z[r], |pb| pb.hi),
            bar(false, r + 1, c).map_or(z[r + 1], |pb| pb.lo),
        )
    };

    // Horizontal mullions, trimmed at nodes where vertical is continuous.
    for line in 0..=rows {
        for c in 0..cols {
            if let Some(pb) = bar(false, line, c) {
                let mut u0 = u[c];
                let mut u1 = u[c + 1];
                if vert_cont_at(line, c) {
                    if line > 0 {
                        if let Some(vb) = bar(true, c, line - 1) {
                            u0 = u0.max(vb.hi);
                        }
                    }
                    if line < rows {
                        if let Some(vb) = bar(true, c, line) {
                            u0 = u0.max(vb.hi);
                        }
                    }
                }
                if vert_cont_at(line, c + 1) {
                    if line > 0 {
                        if let Some(vb) = bar(true, c + 1, line - 1) {
                            u1 = u1.min(vb.lo);
                        }
                    }
                    if line < rows {
                        if let Some(vb) = bar(true, c + 1, line) {
                            u1 = u1.min(vb.lo);
                        }
                    }
                }
                add_bar(&pb, false, u0, u1);
            }
        }
    }

    let own: HashMap<(usize, usize), String> = spec
        .get("panels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| Some((read_cell(p)?, text(p, "type")?)))
        .collect();

    for comp in curtain_merged_components(cols, rows, &removed_grid) {
        if comp.iter().any(|cell| filled.contains(cell)) {
            continue;
        }
        let override_name = comp.iter().find_map(|cell| own.get(cell));
        if override_name.is_some_and(|n| is_empty_panel_name(n)) {
            continue;
        }
        // A panel type that is not in the document (a Revit family) is drawn as the typical one.
        let Some(p) = override_name
            .and_then(|n| catalog.panels.get(&n.to_lowercase()))
            .or(ct.panel.as_ref())
        else {
            continue;
        };

        let c_min = comp.iter().map(|(c, _)| *c).min().unwrap_or(0);
        let c_max = comp.iter().map(|(c, _)| *c).max().unwrap_or(0);
        let r_min = comp.iter().map(|(_, r)| *r).min().unwrap_or(0);
        let r_max = comp.iter().map(|(_, r)| *r).max().unwrap_or(0);

        let all_interior_segments_removed = (c_min + 1..=c_max)
            .all(|c| (r_min..=r_max).all(|r| removed_grid.contains(&(true, c, r))))
            && (r_min + 1..=r_max)
                .all(|r| (c_min..=c_max).all(|c| removed_grid.contains(&(false, r, c))));

        let (ref_u0, _) = clear_u(c_min, r_min);
        let (_, ref_u1) = clear_u(c_max, r_min);
        let (ref_z0, _) = clear_z(c_min, r_min);
        let (_, ref_z1) = clear_z(c_min, r_max);
        let uniform_outer_edges = (r_min..=r_max).all(|r| {
            let (cu0, _) = clear_u(c_min, r);
            let (_, cu1) = clear_u(c_max, r);
            (cu0 - ref_u0).abs() <= 1e-6 && (cu1 - ref_u1).abs() <= 1e-6
        }) && (c_min..=c_max).all(|c| {
            let (cz0, _) = clear_z(c, r_min);
            let (_, cz1) = clear_z(c, r_max);
            (cz0 - ref_z0).abs() <= 1e-6 && (cz1 - ref_z1).abs() <= 1e-6
        });

        let is_clean_rect = comp.len() == (c_max - c_min + 1) * (r_max - r_min + 1)
            && all_interior_segments_removed
            && uniform_outer_edges;

        if is_clean_rect {
            if ref_u1 - ref_u0 > 0.1 && ref_z1 - ref_z0 > 0.1 {
                parts.push(CurtainPart {
                    min: [ref_u0, p.offset_mm - p.thickness_mm / 2.0, ref_z0],
                    max: [ref_u1, p.offset_mm + p.thickness_mm / 2.0, ref_z1],
                    material: p.material.clone(),
                    is_panel: true,
                    custom_mesh: None,
                });
            }
        } else {
            // General non-rectangular, U-cut, or stepped-border merged cell:
            // emit non-overlapping per-cell boxes that meet seamlessly at removed lines.
            for &(c, r) in &comp {
                let (u0, u1) = clear_u(c, r);
                let (z0, z1) = clear_z(c, r);
                if u1 - u0 > 0.1 && z1 - z0 > 0.1 {
                    parts.push(CurtainPart {
                        min: [u0, p.offset_mm - p.thickness_mm / 2.0, z0],
                        max: [u1, p.offset_mm + p.thickness_mm / 2.0, z1],
                        material: p.material.clone(),
                        is_panel: true,
                        custom_mesh: None,
                    });
                }
            }
        }
    }
    (!parts.is_empty()).then_some(parts)
}

impl CurtainPart {
    /// The mesh in model coordinates for a straight wall from `p0` along the unit vector `dir`.
    pub fn mesh(&self, p0: [f64; 3], dir: [f64; 2]) -> RawMesh {
        let (verts, tris) = match &self.custom_mesh {
            Some((v, t)) => (v.clone(), t.clone()),
            None => axis_box(self.min, self.max),
        };
        let verts = verts
            .into_iter()
            .map(|[a, n, up]| [p0[0] + dir[0] * a - dir[1] * n, p0[1] + dir[1] * a + dir[0] * n, p0[2] + up])
            .collect();
        (verts, tris)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn doc() -> Value {
        json!({
            "system_types": [
                {"kind": "wall", "name": "SF", "curtain": {"panel": "G", "mullions": {
                    "left": "B", "right": "B", "bottom": "B", "top": "B", "vertical": "B", "horizontal": "B"}}},
                {"kind": "mullion", "name": "B", "width_mm": 50, "depth_mm": 100},
                {"kind": "curtain_panel", "name": "G", "thickness_mm": 24}
            ],
            "elements": [
                {"sync_key": "w", "kind": "wall", "type_name": "SF",
                 "curtain": {"columns": [800, 1000, 1200], "rows": [2150, 650],
                             "remove_mullions": [{"column": 1, "row": 0, "side": "bottom"}]}},
                {"sync_key": "d", "kind": "family_instance", "host_sync_key": "w", "cell": {"column": 1, "row": 0}}
            ]
        })
    }

    #[test]
    fn door_cell_is_left_open_and_the_rest_matches_revit_clear_sizes() {
        let d = doc();
        let parts = curtain_parts(&d["elements"][0], &CurtainCatalog::from_doc(&d), 1.0).unwrap();
        let panels: Vec<_> = parts.iter().filter(|p| p.is_panel).collect();
        assert_eq!(panels.len(), 5);
        // Measured in Revit for the same wall: first panel 50..775 by 50..2125.
        assert_eq!((panels[0].min, panels[0].max), ([50.0, -12.0, 50.0], [775.0, 12.0, 2125.0]));
        // Nothing reaches into the clear opening of the door: 825..1775 from the floor to the bar above.
        for p in &parts {
            let inside = p.min[0] < 1775.0 - 1e-6 && p.max[0] > 825.0 + 1e-6 && p.min[2] < 2125.0 - 1e-6;
            assert!(!inside, "{p:?}");
        }
        assert_eq!(curtain_type_thickness_mm(&d, "sf"), Some(100.0));
    }

    #[test]
    fn boxes_do_not_overlap() {
        let d = doc();
        let parts = curtain_parts(&d["elements"][0], &CurtainCatalog::from_doc(&d), 1.0).unwrap();
        for (i, a) in parts.iter().enumerate() {
            for b in &parts[i + 1..] {
                let over = (0..3).all(|k| a.min[k] < b.max[k] - 1e-6 && b.min[k] < a.max[k] - 1e-6);
                assert!(!over, "{a:?} / {b:?}");
            }
        }
    }

    #[test]
    fn unknown_type_falls_back_to_a_plain_wall() {
        let mut d = doc();
        d["elements"][0]["type_name"] = json!("Other");
        assert!(curtain_parts(&d["elements"][0], &CurtainCatalog::from_doc(&d), 1.0).is_none());
    }

    #[test]
    fn per_segment_mullions_merged_cells_and_join_order_render_without_overlap() {
        let d = json!({
            "system_types": [
                {
                    "kind": "wall",
                    "name": "CW_Standard",
                    "curtain": {
                        "panel": "Panel_Glass",
                        "mullions": {
                            "left": "Mullion_Rect_50x150",
                            "right": "Mullion_Rect_50x150",
                            "bottom": "Mullion_Rect_50x150",
                            "top": "Mullion_Rect_50x150",
                            "vertical": "Mullion_Rect_50x150",
                            "horizontal": "Mullion_Rect_50x150"
                        }
                    }
                },
                { "kind": "mullion", "name": "Mullion_Rect_50x150", "width_mm": 50, "depth_mm": 150, "material": "Al_Std" },
                { "kind": "mullion", "name": "Mullion_Corner_L", "width_mm": 120, "depth_mm": 200, "material": "Al_Corner" },
                { "kind": "curtain_panel", "name": "Panel_Glass", "thickness_mm": 24, "material": "Glass" }
            ],
            "elements": [
                {
                    "sync_key": "cw/1",
                    "kind": "wall",
                    "type_name": "CW_Standard",
                    "curtain": {
                        "columns": [1000, 1000],
                        "rows": [1500, 1500],
                        "mullion_types": [
                            { "column": 0, "row": 0, "side": "left", "type": "Mullion_Corner_L" }
                        ],
                        "removed_grid_segments": [
                            { "axis": "v", "line_index": 0, "segment_index": 0 }
                        ],
                        "mullion_joins": [
                            { "u_index": 1, "v_index": 1, "continuous": "horizontal" }
                        ]
                    }
                }
            ]
        });
        let cat = CurtainCatalog::from_doc(&d);
        let parts = curtain_parts(&d["elements"][0], &cat, 1.0).unwrap();

        // Bottom row (0,0)+(1,0) merged into 1 panel; top row has 2 panels => 3 panels total.
        let panels: Vec<_> = parts.iter().filter(|p| p.is_panel).collect();
        assert_eq!(panels.len(), 3, "expected 1 merged bottom panel + 2 top panels: {panels:?}");
        // Merged bottom panel starts at 120 mm (Mullion_Corner_L on left) and spans to 1950 mm (50 mm right border).
        let merged = panels.iter().find(|p| p.max[0] - p.min[0] > 1500.0).unwrap();
        assert_eq!(merged.min[0], 120.0);
        assert_eq!(merged.max[0], 1950.0);
        // Corner mullion has 200 mm depth (-100..100) and Al_Corner material.
        assert!(parts.iter().any(|p| !p.is_panel && p.material.as_deref() == Some("Al_Corner") && (p.max[1] - p.min[1] - 200.0).abs() < 1e-6));

        // Zero overlapping boxes across mullions and merged panels.
        for (i, a) in parts.iter().enumerate() {
            for b in &parts[i + 1..] {
                let over = (0..3).all(|k| a.min[k] < b.max[k] - 1e-6 && b.min[k] < a.max[k] - 1e-6);
                assert!(!over, "overlap between {a:?} and {b:?}");
            }
        }

        // Expected part counts match: 10 standard mullions, 1 corner mullion, 3 glass panels.
        let counts = curtain_expected_part_counts(&d["elements"][0], &cat).unwrap();
        assert_eq!(counts.mullions_by_type.get("Mullion_Corner_L"), Some(&1));
        assert_eq!(counts.mullions_by_type.get("Mullion_Rect_50x150"), Some(&10));
        assert_eq!(counts.panels_by_type.get("Panel_Glass"), Some(&3));
    }

    #[test]
    fn u_cut_merged_component_does_not_overlap_intact_interior_mullion() {
        // 2x2 grid with 3 of 4 interior segments removed: vertical (line 0, seg 1) stays intact!
        let d = json!({
            "system_types": [
                {
                    "kind": "wall",
                    "name": "CW_Standard",
                    "curtain": {
                        "panel": "Panel_Glass",
                        "mullions": {
                            "left": "Mullion_Rect_50x150",
                            "right": "Mullion_Rect_50x150",
                            "bottom": "Mullion_Rect_50x150",
                            "top": "Mullion_Rect_50x150",
                            "vertical": "Mullion_Rect_50x150",
                            "horizontal": "Mullion_Rect_50x150"
                        }
                    }
                },
                { "kind": "mullion", "name": "Mullion_Rect_50x150", "width_mm": 50, "depth_mm": 150 },
                { "kind": "curtain_panel", "name": "Panel_Glass", "thickness_mm": 24 }
            ],
            "elements": [
                {
                    "sync_key": "cw/u_cut",
                    "kind": "wall",
                    "type_name": "CW_Standard",
                    "curtain": {
                        "columns": [1000, 1000],
                        "rows": [1500, 1500],
                        "removed_grid_segments": [
                            { "axis": "v", "line_index": 0, "segment_index": 0 },
                            { "axis": "u", "line_index": 0, "segment_index": 0 },
                            { "axis": "u", "line_index": 0, "segment_index": 1 }
                        ]
                    }
                }
            ]
        });
        let cat = CurtainCatalog::from_doc(&d);
        let parts = curtain_parts(&d["elements"][0], &cat, 1.0).unwrap();
        // Intact interior vertical mullion at u=975..1025, z=1500..3000 must exist and NOT overlap any panel!
        assert!(
            parts.iter().any(|p| !p.is_panel && (p.min[0] - 975.0).abs() < 1e-6 && (p.max[0] - 1025.0).abs() < 1e-6 && (p.min[2] - 1500.0).abs() < 1e-6),
            "intact interior mullion must be present"
        );
        for (i, a) in parts.iter().enumerate() {
            for b in &parts[i + 1..] {
                let over = (0..3).all(|k| a.min[k] < b.max[k] - 1e-6 && b.min[k] < a.max[k] - 1e-6);
                assert!(!over, "overlap between {a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn merged_panel_with_stepped_border_mullion_widths_has_zero_gap_and_zero_overlap() {
        // Vertically merged (0,0)+(0,1) where (0,0) left has 120 mm corner mullion and (0,1) left has 50 mm mullion.
        let d = json!({
            "system_types": [
                {
                    "kind": "wall",
                    "name": "CW_Standard",
                    "curtain": {
                        "panel": "Panel_Glass",
                        "mullions": {
                            "left": "Mullion_Rect_50x150",
                            "right": "Mullion_Rect_50x150",
                            "bottom": "Mullion_Rect_50x150",
                            "top": "Mullion_Rect_50x150",
                            "vertical": "Mullion_Rect_50x150",
                            "horizontal": "Mullion_Rect_50x150"
                        }
                    }
                },
                { "kind": "mullion", "name": "Mullion_Rect_50x150", "width_mm": 50, "depth_mm": 150 },
                { "kind": "mullion", "name": "Mullion_Corner_L", "width_mm": 120, "depth_mm": 150 },
                { "kind": "curtain_panel", "name": "Panel_Glass", "thickness_mm": 24 }
            ],
            "elements": [
                {
                    "sync_key": "cw/stepped",
                    "kind": "wall",
                    "type_name": "CW_Standard",
                    "curtain": {
                        "columns": [1000],
                        "rows": [1500, 1500],
                        "mullion_types": [
                            { "column": 0, "row": 0, "side": "left", "type": "Mullion_Corner_L" }
                        ],
                        "removed_grid_segments": [
                            { "axis": "u", "line_index": 0, "segment_index": 0 }
                        ]
                    }
                }
            ]
        });
        let cat = CurtainCatalog::from_doc(&d);
        let parts = curtain_parts(&d["elements"][0], &cat, 1.0).unwrap();
        let panels: Vec<_> = parts.iter().filter(|p| p.is_panel).collect();
        assert_eq!(panels.len(), 2, "stepped border must emit two flush panel boxes: {panels:?}");
        let lower = panels.iter().find(|p| p.min[2] < 500.0).unwrap();
        let upper = panels.iter().find(|p| p.min[2] >= 1499.0).unwrap();
        // Lower box flush against 120 mm corner mullion; upper box flush against 50 mm mullion (zero 70 mm gap!).
        assert!((lower.min[0] - 120.0).abs() < 1e-6, "lower left edge should be 120 mm: {lower:?}");
        assert!((upper.min[0] - 50.0).abs() < 1e-6, "upper left edge should be 50 mm (no 70 mm gap): {upper:?}");
        assert!((lower.max[2] - upper.min[2]).abs() < 1e-6, "vertical seam must be flush");
        for (i, a) in parts.iter().enumerate() {
            for b in &parts[i + 1..] {
                let over = (0..3).all(|k| a.min[k] < b.max[k] - 1e-6 && b.min[k] < a.max[k] - 1e-6);
                assert!(!over, "overlap between {a:?} and {b:?}");
            }
        }
    }

    fn signed_volume(mesh: &RawMesh) -> f64 {
        let (verts, tris) = mesh;
        let mut vol6 = 0.0;
        for &[i0, i1, i2] in tris {
            let a = verts[i0 as usize];
            let b = verts[i1 as usize];
            let c = verts[i2 as usize];
            vol6 += a[0] * (b[1] * c[2] - b[2] * c[1])
                - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]);
        }
        vol6 / 6.0
    }

    #[test]
    fn custom_profile_curves_with_arcs_offsets_rotation_and_mirror_extrude_valid_meshes() {
        let d = json!({
            "system_types": [
                {
                    "kind": "wall",
                    "name": "CW_Corner",
                    "curtain": {
                        "panel": "Panel_Glass",
                        "mullions": {
                            "left": "Mullion_L_Profile",
                            "right": "Mullion_L_Profile",
                            "bottom": "Mullion_Bevel_Arc",
                            "top": "Mullion_Bevel_Arc",
                            "vertical": "Mullion_Bevel_Arc",
                            "horizontal": "Mullion_Bevel_Arc"
                        }
                    }
                },
                {
                    "kind": "mullion",
                    "name": "Mullion_L_Profile",
                    "width_mm": 120,
                    "depth_mm": 120,
                    "offset_x_mm": 15,
                    "offset_y_mm": 10,
                    "profile_polygon": [[0, 0], [120, 0], [120, 40], [40, 40], [40, 120], [0, 120]],
                    "material": "Al_Corner"
                },
                {
                    "kind": "mullion",
                    "name": "Mullion_Bevel_Arc",
                    "width_mm": 50,
                    "depth_mm": 125,
                    "offset_y_mm": 20,
                    "profile_curves": [
                        { "type": "line", "start": [-25, -60], "end": [25, -60] },
                        { "type": "line", "start": [25, -60], "end": [25, 40] },
                        { "type": "arc", "start": [25, 40], "mid": [0, 65], "end": [-25, 40] },
                        { "type": "line", "start": [-25, 40], "end": [-25, -60] }
                    ],
                    "material": "Al_Std"
                },
                { "kind": "curtain_panel", "name": "Panel_Glass", "thickness_mm": 24 }
            ],
            "elements": [
                {
                    "sync_key": "cw/custom",
                    "kind": "wall",
                    "type_name": "CW_Corner",
                    "curtain": {
                        "columns": [1200, 1200],
                        "rows": [3000],
                        "mullion_types": [
                            { "column": 1, "row": 0, "side": "right", "type": "Mullion_L_Profile", "mirrored": true },
                            { "column": 1, "row": 0, "side": "left", "type": "Mullion_Bevel_Arc", "rotation_deg": 90.0 }
                        ]
                    }
                }
            ]
        });

        let cat = CurtainCatalog::from_doc(&d);
        let parts = curtain_parts(&d["elements"][0], &cat, 1.0).unwrap();
        let mullions: Vec<_> = parts.iter().filter(|p| !p.is_panel).collect();
        assert!(mullions.iter().all(|m| m.custom_mesh.is_some()), "all custom mullions must produce custom_mesh");

        // Every extruded custom mullion (vertical AND horizontal) must have positive outward volume.
        for m in &mullions {
            let world_mesh = m.mesh([0.0, 0.0, 0.0], [1.0, 0.0]);
            let vol = signed_volume(&world_mesh);
            assert!(vol > 1000.0, "expected positive outward volume for custom mullion, got {vol} ({m:?})");
        }

        // Left L-profile has offset_x=15, offset_y=10: min_u=15, max_u=135, min_v=10, max_v=130.
        let left_l = mullions.iter().find(|m| m.min[0] < 50.0 && m.max[2] - m.min[2] > 2000.0).unwrap();
        assert!((left_l.min[0] - 15.0).abs() < 1e-6, "offset_x_mm must shift left L-profile: {left_l:?}");
        assert!((left_l.min[1] - 10.0).abs() < 1e-6, "offset_y_mm must shift left L-profile: {left_l:?}");

        // Interior arc mullion rotated 90 deg swaps its width (50) and depth (125) extents!
        let mid_arc = mullions
            .iter()
            .find(|m| m.min[0] > 900.0 && m.max[0] < 1500.0 && m.max[2] - m.min[2] > 2000.0)
            .unwrap();
        assert!((mid_arc.max[0] - mid_arc.min[0] - 125.0).abs() < 1.0, "90 deg rotation should make U-extent ~125 mm: {mid_arc:?}");
        assert!((mid_arc.max[1] - mid_arc.min[1] - 50.0).abs() < 1.0, "90 deg rotation should make V-extent ~50 mm: {mid_arc:?}");
        assert!(mid_arc.custom_mesh.as_ref().unwrap().0.len() > 16, "arc curve must be smoothly tessellated");

        // Mirrored right L-profile vs left L-profile: verify x-mirroring of the tall leg (v=130).
        let right_l = mullions.iter().find(|m| m.min[0] > 2000.0 && m.max[2] - m.min[2] > 2000.0).unwrap();
        let left_top_avg_u: f64 = {
            let pts: Vec<f64> = left_l.custom_mesh.as_ref().unwrap().0.iter()
                .filter(|v| (v[1] - 130.0).abs() < 1e-3 && v[2].abs() < 1e-3)
                .map(|v| v[0] - left_l.min[0])
                .collect();
            pts.iter().sum::<f64>() / pts.len() as f64
        };
        let right_top_avg_u: f64 = {
            let pts: Vec<f64> = right_l.custom_mesh.as_ref().unwrap().0.iter()
                .filter(|v| (v[1] - 130.0).abs() < 1e-3 && v[2].abs() < 1e-3)
                .map(|v| v[0] - right_l.min[0])
                .collect();
            pts.iter().sum::<f64>() / pts.len() as f64
        };
        assert!(left_top_avg_u < 30.0, "unmirrored L tall leg sits on left side (avg u ~20): {left_top_avg_u}");
        assert!(right_top_avg_u > 90.0, "mirrored L tall leg sits on right side (avg u ~100): {right_top_avg_u}");
    }

    #[test]
    fn segment_rotation_deg_overrides_type_angle_deg_absolutely_without_double_counting() {
        let d = json!({
            "system_types": [
                {
                    "kind": "wall",
                    "name": "CW_Angle",
                    "curtain": {
                        "panel": "Panel_Glass",
                        "mullions": {
                            "left": "Mullion_Angled",
                            "right": "Mullion_Angled",
                            "bottom": "Mullion_Angled",
                            "top": "Mullion_Angled",
                            "vertical": "Mullion_Angled",
                            "horizontal": "Mullion_Angled"
                        }
                    }
                },
                {
                    "kind": "mullion",
                    "name": "Mullion_Angled",
                    "width_mm": 50,
                    "depth_mm": 150,
                    "angle_deg": 45.0
                },
                { "kind": "curtain_panel", "name": "Panel_Glass", "thickness_mm": 24 }
            ],
            "elements": [
                {
                    "sync_key": "cw/angle",
                    "kind": "wall",
                    "type_name": "CW_Angle",
                    "curtain": {
                        "columns": [1200, 1200],
                        "rows": [3000],
                        "mullion_types": [
                            { "column": 1, "row": 0, "side": "left", "type": "Mullion_Angled", "rotation_deg": 90.0 },
                            { "column": 1, "row": 0, "side": "right", "type": "Mullion_Angled", "rotation_deg": 0.0 }
                        ]
                    }
                }
            ]
        });

        let cat = CurtainCatalog::from_doc(&d);
        let parts = curtain_parts(&d["elements"][0], &cat, 1.0).unwrap();
        let verts: Vec<_> = parts
            .iter()
            .filter(|p| !p.is_panel && p.max[2] - p.min[2] > 2000.0)
            .collect();
        assert_eq!(verts.len(), 3);

        // Left border keeps type angle_deg=45 deg: U and V extents are both (50+150)/sqrt(2) ~= 141.42 mm.
        let left = verts.iter().find(|p| p.min[0] < 10.0).unwrap();
        let expected_45 = (50.0 + 150.0) / std::f64::consts::SQRT_2;
        assert!((left.max[0] - left.min[0] - expected_45).abs() < 0.5, "type 45 deg extent: {left:?}");

        // Interior line overrides to absolute 90 deg (NOT 45+90=135 deg!): U-extent=150 mm, V-extent=50 mm.
        let mid = verts.iter().find(|p| p.min[0] > 900.0 && p.max[0] < 1500.0).unwrap();
        assert!((mid.max[0] - mid.min[0] - 150.0).abs() < 0.5, "absolute 90 deg must not add type 45 deg: {mid:?}");
        assert!((mid.max[1] - mid.min[1] - 50.0).abs() < 0.5, "absolute 90 deg depth extent: {mid:?}");

        // Right border overrides to absolute 0 deg: U-extent=50 mm, V-extent=150 mm.
        let right = verts.iter().find(|p| p.min[0] > 2000.0).unwrap();
        assert!((right.max[0] - right.min[0] - 50.0).abs() < 0.5, "absolute 0 deg overrides type 45 deg: {right:?}");
        assert!((right.max[1] - right.min[1] - 150.0).abs() < 0.5, "absolute 0 deg depth extent: {right:?}");
    }
}
