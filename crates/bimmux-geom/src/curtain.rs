//! Curtain walls from `wall.curtain` (cell sizes) and the `curtain` system type: mullions and panels as separate boxes,
//! with the cells taken by hosted doors and windows left open.

use crate::primitives::{axis_box, RawMesh};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const SIDES: [&str; 6] = ["left", "right", "bottom", "top", "vertical", "horizontal"];

#[derive(Debug, Clone)]
pub struct CurtainBar {
    pub width_mm: f64,
    pub depth_mm: f64,
    pub offset_mm: f64,
    pub material: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CurtainPanel {
    pub thickness_mm: f64,
    pub offset_mm: f64,
    pub material: Option<String>,
}

/// A curtain wall type of `system_types[]` with its mullion and panel types looked up.
#[derive(Debug, Clone, Default)]
pub struct CurtainType {
    pub bars: HashMap<String, CurtainBar>,
    pub panel: Option<CurtainPanel>,
}

/// Everything the document says about curtain walls, by lowercase names and keys.
#[derive(Debug, Clone, Default)]
pub struct CurtainCatalog {
    pub types: HashMap<String, CurtainType>,
    pub panels: HashMap<String, CurtainPanel>,
    /// Cells filled by doors and windows, by host wall `sync_key`.
    pub filled: HashMap<String, HashSet<(usize, usize)>>,
}

/// One box of a curtain wall in wall coordinates: along the wall, across it (left is positive), and up from its base.
#[derive(Debug, Clone)]
pub struct CurtainPart {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub material: Option<String>,
    pub is_panel: bool,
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

/// `{column, row}` of a door's `cell` or of an entry of `curtain.panels` / `curtain.remove_mullions`.
pub fn read_cell(v: &Value) -> Option<(usize, usize)> {
    Some((
        v.get("column").and_then(Value::as_u64)? as usize,
        v.get("row").and_then(Value::as_u64)? as usize,
    ))
}

impl CurtainCatalog {
    pub fn from_doc(doc: &Value) -> Self {
        let mut out = Self::default();
        let empty = Vec::new();
        let types = doc.get("system_types").and_then(Value::as_array).unwrap_or(&empty);
        let mut bars: HashMap<String, CurtainBar> = HashMap::new();
        for t in types {
            let Some(name) = text(t, "name").map(|n| n.to_lowercase()) else {
                continue;
            };
            match t.get("kind").and_then(Value::as_str) {
                Some("mullion") => {
                    bars.insert(
                        name,
                        CurtainBar {
                            width_mm: number(t, "width_mm").unwrap_or(50.0),
                            depth_mm: number(t, "depth_mm").unwrap_or(100.0),
                            offset_mm: number(t, "offset_mm").unwrap_or(0.0),
                            material: text(t, "material"),
                        },
                    );
                }
                Some("curtain_panel") => {
                    out.panels.insert(
                        name,
                        CurtainPanel {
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
            let mut ct = CurtainType {
                panel: text(spec, "panel").and_then(|p| out.panels.get(&p.to_lowercase()).cloned()),
                ..Default::default()
            };
            for side in SIDES {
                if let Some(bar) = spec
                    .get("mullions")
                    .and_then(|m| text(m, side))
                    .and_then(|b| bars.get(&b.to_lowercase()))
                {
                    ct.bars.insert(side.to_string(), bar.clone());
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
            match side {
                "left" => removed.insert((true, c, w)),
                "right" => removed.insert((true, c + 1, w)),
                "bottom" => removed.insert((false, w, c)),
                "top" => removed.insert((false, w + 1, c)),
                _ => false,
            };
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
    // The mullion on a stretch of a line, with its extent square to the line: borders lie inside the wall.
    let bar = |vertical: bool, line: usize, at: usize| -> Option<(&CurtainBar, f64, f64)> {
        if removed.contains(&(vertical, line, at)) {
            return None;
        }
        let b = ct.bars.get(side_of(vertical, line))?;
        let axis = if vertical { &u } else { &z };
        let p = axis[line];
        let (lo, hi) = if line == 0 {
            (p, p + b.width_mm)
        } else if line == axis.len() - 1 {
            (p - b.width_mm, p)
        } else {
            (p - b.width_mm / 2.0, p + b.width_mm / 2.0)
        };
        Some((b, lo, hi))
    };

    let mut parts = Vec::new();
    let mut add_bar = |b: &CurtainBar, u0: f64, u1: f64, z0: f64, z1: f64| {
        if u1 - u0 > 0.1 && z1 - z0 > 0.1 {
            parts.push(CurtainPart {
                min: [u0, b.offset_mm - b.depth_mm / 2.0, z0],
                max: [u1, b.offset_mm + b.depth_mm / 2.0, z1],
                material: b.material.clone(),
                is_panel: false,
            });
        }
    };
    // Verticals run through, horizontals fit between them.
    for line in 0..=cols {
        for r in 0..rows {
            if let Some((b, lo, hi)) = bar(true, line, r) {
                add_bar(b, lo, hi, z[r], z[r + 1]);
            }
        }
    }
    let clear_u = |c: usize, r: usize| {
        (
            bar(true, c, r).map_or(u[c], |(_, _, hi)| hi),
            bar(true, c + 1, r).map_or(u[c + 1], |(_, lo, _)| lo),
        )
    };
    for line in 0..=rows {
        for c in 0..cols {
            if let Some((b, lo, hi)) = bar(false, line, c) {
                let (below, above) = (clear_u(c, line.saturating_sub(1)), clear_u(c, line.min(rows - 1)));
                add_bar(b, below.0.max(above.0), below.1.min(above.1), lo, hi);
            }
        }
    }

    let own: HashMap<(usize, usize), Option<&CurtainPanel>> = spec
        .get("panels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| Some((read_cell(p)?, text(p, "type").and_then(|t| catalog.panels.get(&t.to_lowercase())))))
        .collect();
    for c in 0..cols {
        for r in 0..rows {
            if filled.contains(&(c, r)) {
                continue;
            }
            // A panel type that is not in the document (a Revit family) is drawn as the typical one.
            let Some(p) = own.get(&(c, r)).copied().flatten().or(ct.panel.as_ref()) else {
                continue;
            };
            let (u0, u1) = clear_u(c, r);
            let z0 = bar(false, r, c).map_or(z[r], |(_, _, hi)| hi);
            let z1 = bar(false, r + 1, c).map_or(z[r + 1], |(_, lo, _)| lo);
            if u1 - u0 > 0.1 && z1 - z0 > 0.1 {
                parts.push(CurtainPart {
                    min: [u0, p.offset_mm - p.thickness_mm / 2.0, z0],
                    max: [u1, p.offset_mm + p.thickness_mm / 2.0, z1],
                    material: p.material.clone(),
                    is_panel: true,
                });
            }
        }
    }
    (!parts.is_empty()).then_some(parts)
}

impl CurtainPart {
    /// The box in model coordinates for a straight wall from `p0` along the unit vector `dir`.
    pub fn mesh(&self, p0: [f64; 3], dir: [f64; 2]) -> RawMesh {
        let (verts, tris) = axis_box(self.min, self.max);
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
}
