//! Shared target and reference resolution between BIMCraft and IR v0.4 drawings
//! (`tag`, `spot`, and `dimension`).
//!
//! - Export (`ExportRefIndex`): maps every exported 3D model element (routing split slabs
//!   to part 0) and every exported `detail_line` from its BIMCraft GUID to its IR `sync_key`,
//!   maps BIMCraft `Reference` (`Face` + `End`) into IR `DimRef { target_key, anchor, hint }`,
//!   and computes analytical 2D `Hint` geometry in view coordinates (plan or section).
//! - Import (`WriteTargetIndex`): maps IR `sync_key` back to BIMCraft element GUIDs across
//!   3D model elements and written `detail_line` items, and converts IR `DimRef` back into
//!   BIMCraft `Reference` records.

use crate::drawings::identity::{normalize_guid_hex, same_guid};
use crate::drawings::types::resolve_lib_name;
use crate::drawings::views::ViewFrameKind;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Canonical lookup key for a BIMCraft element GUID (32 lowercase hex digits for UUIDs,
/// or trimmed lowercase fallback for synthetic short test IDs).
pub fn canonical_guid_key(raw: &str) -> String {
    normalize_guid_hex(raw).unwrap_or_else(|| raw.trim().to_ascii_lowercase())
}

/// Typed 2D geometric hint computed in IR view coordinates (already shifted by `origin_shift`).
#[derive(Clone, Copy, Debug)]
pub enum ResolvedHint {
    Line([[f64; 2]; 2]),
    Point([f64; 2]),
}

impl ResolvedHint {
    pub fn to_json(self) -> Value {
        match self {
            Self::Line([a, b]) => json!({ "line": [a, b] }),
            Self::Point(p) => json!({ "point": p }),
        }
    }
}

/// Error returned when a BIMCraft drawing reference cannot be exported to IR v0.4.
#[derive(Clone, Debug)]
pub enum RefResolutionError {
    UnresolvedTarget { guid: String },
    LinkedRefUnsupported { link_guid: String, target_guid: String },
    InvalidFace { raw: String },
    InvalidRef { reason: String },
}

impl RefResolutionError {
    pub fn message(&self) -> String {
        match self {
            Self::UnresolvedTarget { guid } => {
                format!("referenced element GUID '{guid}' was not exported to IR")
            }
            Self::LinkedRefUnsupported {
                link_guid,
                target_guid,
            } => {
                format!(
                    "linked model reference (link='{link_guid}', element='{target_guid}') is not supported in Phase 2a"
                )
            }
            Self::InvalidFace { raw } => format!("unsupported reference face '{raw}'"),
            Self::InvalidRef { reason } => reason.clone(),
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::LinkedRefUnsupported { .. } => "BIMCRAFT_DRAWING_UNSUPPORTED",
            Self::UnresolvedTarget { .. }
            | Self::InvalidFace { .. }
            | Self::InvalidRef { .. } => "BIMCRAFT_DRAWING_SKIPPED",
        }
    }
}

pub fn read_p2(val: Option<&Value>) -> Option<[f64; 2]> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    if x.is_finite() && y.is_finite() {
        Some([x, y])
    } else {
        None
    }
}

pub fn shift_p2(p: [f64; 2], frame: ViewFrameKind, origin_shift: [f64; 3]) -> [f64; 2] {
    match frame {
        ViewFrameKind::Plan => [p[0] - origin_shift[0], p[1] - origin_shift[1]],
        ViewFrameKind::Section => [p[0], p[1] - origin_shift[2]],
        ViewFrameKind::Drafting | ViewFrameKind::Sheet => p,
    }
}

/// Straight or circular-arc 2D wall axis matching BIMCraft's `walls::Axis`.
#[derive(Clone, Copy, Debug)]
struct WallAxis2d {
    start: [f64; 2],
    end: [f64; 2],
    arc_deg: f64,
}

impl WallAxis2d {
    fn from_wall(el: &Value) -> Option<Self> {
        let start = read_p2(el.get("start"))?;
        let end = read_p2(el.get("end"))?;
        let arc_deg = el
            .get("arc")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        Some(Self {
            start,
            end,
            arc_deg,
        })
    }

    fn arc_geom(&self) -> Option<([f64; 2], f64, f64, f64)> {
        if self.arc_deg.abs() <= 1e-6 {
            return None;
        }
        let dx = self.end[0] - self.start[0];
        let dy = self.end[1] - self.start[1];
        let chord = dx.hypot(dy);
        if chord <= 1e-9 {
            return None;
        }
        let sweep = self.arc_deg.to_radians();
        let half = sweep * 0.5;
        let sin_h = half.sin();
        if sin_h.abs() <= 1e-9 {
            return None;
        }
        let radius = (chord * 0.5) / sin_h.abs();
        let mx = (self.start[0] + self.end[0]) * 0.5;
        let my = (self.start[1] + self.end[1]) * 0.5;
        let ux = dx / chord;
        let uy = dy / chord;
        let d_center = (chord * 0.5) / half.tan();
        let cx = mx - uy * d_center;
        let cy = my + ux * d_center;
        let a0 = (self.start[1] - cy).atan2(self.start[0] - cx);
        Some(([cx, cy], radius, a0, sweep))
    }

    fn length(&self) -> f64 {
        if let Some((_, r, _, sweep)) = self.arc_geom() {
            r * sweep.abs()
        } else {
            (self.end[0] - self.start[0]).hypot(self.end[1] - self.start[1])
        }
    }

    fn at(&self, along: f64, across: f64) -> [f64; 2] {
        if let Some(([cx, cy], r, a0, sweep)) = self.arc_geom() {
            let theta = a0 + sweep.signum() * (along / r.max(1e-9));
            let rad = r - sweep.signum() * across;
            [cx + rad * theta.cos(), cy + rad * theta.sin()]
        } else {
            let dx = self.end[0] - self.start[0];
            let dy = self.end[1] - self.start[1];
            let len = dx.hypot(dy);
            if len <= 1e-9 {
                return self.start;
            }
            let ux = dx / len;
            let uy = dy / len;
            let px = -uy;
            let py = ux;
            [
                self.start[0] + ux * along + px * across,
                self.start[1] + uy * along + py * across,
            ]
        }
    }
}

fn wall_face_offsets(el: &Value, thickness: f64) -> (f64, f64) {
    let t = thickness.max(0.0);
    let loc = el
        .get("location")
        .and_then(Value::as_str)
        .unwrap_or("centerline")
        .to_ascii_lowercase();
    match loc.as_str() {
        "exterior-finish" | "exterior-core" | "exterior" | "left" => (0.0, -t),
        "interior-finish" | "interior-core" | "interior" | "right" => (t, 0.0),
        _ => (t * 0.5, -t * 0.5),
    }
}

fn line_intersection_2d(
    a: [f64; 2],
    b: [f64; 2],
    c: [f64; 2],
    d: [f64; 2],
) -> Option<[f64; 2]> {
    let r = [b[0] - a[0], b[1] - a[1]];
    let s = [d[0] - c[0], d[1] - c[1]];
    let denom = r[0] * s[1] - r[1] * s[0];
    if denom.abs() <= 1e-9 {
        return None;
    }
    let qp = [c[0] - a[0], c[1] - a[1]];
    let t = (qp[0] * s[1] - qp[1] * s[0]) / denom;
    let p = [a[0] + t * r[0], a[1] + t * r[1]];
    if p[0].is_finite() && p[1].is_finite() {
        Some(p)
    } else {
        None
    }
}

fn thickness_from_type_obj(t_val: &Value) -> f64 {
    let mut th = t_val.get("thickness").and_then(Value::as_f64).unwrap_or(0.0);
    if th <= 0.0 {
        if let Some(layers) = t_val.get("layers").and_then(Value::as_array) {
            th = layers
                .iter()
                .filter_map(|l| l.get("thickness").and_then(Value::as_f64))
                .filter(|v| v.is_finite() && *v > 0.0)
                .sum();
        }
    }
    th
}

/// Export-side unified index of BIMCraft GUID -> IR `sync_key` and element geometry metadata.
pub struct ExportRefIndex<'a> {
    guid_to_sync_key: HashMap<String, String>,
    guid_to_element: HashMap<String, &'a Value>,
    level_elev_by_guid: HashMap<String, f64>,
    section_lines: HashMap<String, ([f64; 2], [f64; 2])>,
    wall_thickness_by_name: HashMap<String, f64>,
    slab_thickness_by_cat_name: HashMap<(String, String), f64>,
    column_size_by_cat_name: HashMap<(String, String), (f64, f64, bool)>,
    opening_size_by_cat_name: HashMap<(String, String), (f64, f64)>,
    family_type_size: HashMap<(String, String), (f64, f64)>,
    guid_to_name: &'a HashMap<String, String>,
    root: &'a Map<String, Value>,
}

impl<'a> ExportRefIndex<'a> {
    pub fn build(
        root: &'a Map<String, Value>,
        sorted_entries: &[(&'a String, &'a Value)],
        exported_elements: &[Value],
        guid_to_name: &'a HashMap<String, String>,
    ) -> Self {
        let mut guid_to_sync_key: HashMap<String, String> = HashMap::new();
        let mut guid_split_part: HashMap<String, u64> = HashMap::new();

        for el in exported_elements {
            let Some(sk) = el.get("sync_key").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(raw_guid) = el
                .get("extensions")
                .and_then(|x| x.get("bimcraft_guid"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let key = canonical_guid_key(raw_guid);
            let split_part = el
                .get("extensions")
                .and_then(|x| x.get("bimcraft_split_part"))
                .and_then(Value::as_u64)
                .unwrap_or(0);

            // Split slabs ALWAYS route drawing references to part 0.
            let should_insert = match guid_split_part.get(&key) {
                None => true,
                Some(&prev_part) => split_part < prev_part,
            };
            if should_insert {
                guid_split_part.insert(key.clone(), split_part);
                guid_to_sync_key.insert(key, sk.to_string());
            }
        }

        let mut guid_to_element: HashMap<String, &'a Value> = HashMap::new();
        let mut level_elev_by_guid: HashMap<String, f64> = HashMap::new();
        let mut section_lines: HashMap<String, ([f64; 2], [f64; 2])> = HashMap::new();

        for (_, el) in sorted_entries {
            let Some(raw_guid) = el.get("guid").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let key = canonical_guid_key(raw_guid);
            guid_to_element.insert(key.clone(), *el);

            let cat = el
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if cat == "level" {
                let elev = el
                    .get("elevation")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                level_elev_by_guid.insert(key, elev);
            } else if matches!(cat.as_str(), "section" | "elevation") {
                if let (Some(s), Some(e)) = (read_p2(el.get("start")), read_p2(el.get("end"))) {
                    section_lines.insert(key, (s, e));
                }
            }
        }
        // Detail views whose parent is a section or elevation inherit their parent's cut line
        // so dimensions in section/elevation details resolve 2D hints accurately.
        for (_, el) in sorted_entries {
            if el.get("category").and_then(Value::as_str) != Some("detail") {
                continue;
            }
            let Some(raw_guid) = el.get("guid").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(parent_raw) = el.get("parent").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            if let Some(&line) = section_lines.get(&canonical_guid_key(parent_raw)) {
                section_lines.insert(canonical_guid_key(raw_guid), line);
            }
        }

        // Parse type dimensions from root.types and root.families
        let mut wall_thickness_by_name: HashMap<String, f64> = HashMap::new();
        let mut slab_thickness_by_cat_name: HashMap<(String, String), f64> = HashMap::new();
        let mut column_size_by_cat_name: HashMap<(String, String), (f64, f64, bool)> = HashMap::new();
        let mut opening_size_by_cat_name: HashMap<(String, String), (f64, f64)> = HashMap::new();

        if let Some(types_obj) = root.get("types").and_then(Value::as_object) {
            if let Some(walls) = types_obj.get("wall").and_then(Value::as_object) {
                for (name, val) in walls {
                    let t = thickness_from_type_obj(val);
                    if t > 0.0 {
                        wall_thickness_by_name.insert(name.clone(), t);
                    }
                }
            }
            for cat in ["floor", "ceiling", "roof", "toposolid"] {
                if let Some(map) = types_obj.get(cat).and_then(Value::as_object) {
                    for (name, val) in map {
                        let t = thickness_from_type_obj(val);
                        if t > 0.0 {
                            slab_thickness_by_cat_name.insert((cat.to_string(), name.clone()), t);
                        }
                    }
                }
            }
            for cat in ["column", "structuralcolumn", "footing"] {
                if let Some(map) = types_obj.get(cat).and_then(Value::as_object) {
                    for (name, val) in map {
                        let w = val
                            .get("width")
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                            .unwrap_or(300.0);
                        let d = val
                            .get("depth")
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                            .unwrap_or(w);
                        let round = val.get("round").and_then(Value::as_bool).unwrap_or(false);
                        column_size_by_cat_name.insert((cat.to_string(), name.clone()), (w, d, round));
                    }
                }
            }
            for cat in ["door", "window"] {
                if let Some(map) = types_obj.get(cat).and_then(Value::as_object) {
                    for (name, val) in map {
                        let w = val
                            .get("width")
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                            .unwrap_or(900.0);
                        let h = val
                            .get("height")
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                            .unwrap_or(2100.0);
                        opening_size_by_cat_name.insert((cat.to_string(), name.clone()), (w, h));
                    }
                }
            }
        }

        let mut family_type_size: HashMap<(String, String), (f64, f64)> = HashMap::new();
        if let Some(fams) = root.get("families").and_then(Value::as_object) {
            for (fam_name, fam_val) in fams {
                let mut def_w = 900.0;
                let mut def_h = 2100.0;
                if let Some(params) = fam_val.get("parameters").and_then(Value::as_array) {
                    for p in params {
                        let pname = p.get("name").and_then(Value::as_str).unwrap_or("");
                        if let Some(v) = p.get("value").and_then(Value::as_f64).filter(|x| *x > 0.0) {
                            if pname.eq_ignore_ascii_case("width") {
                                def_w = v;
                            } else if pname.eq_ignore_ascii_case("height") {
                                def_h = v;
                            }
                        }
                    }
                }
                family_type_size.insert((fam_name.clone(), String::new()), (def_w, def_h));
                if let Some(types) = fam_val.get("types").and_then(Value::as_object) {
                    for (t_name, t_vals) in types {
                        let w = t_vals
                            .get("Width")
                            .or_else(|| t_vals.get("width"))
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                            .unwrap_or(def_w);
                        let h = t_vals
                            .get("Height")
                            .or_else(|| t_vals.get("height"))
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                            .unwrap_or(def_h);
                        family_type_size.insert((fam_name.clone(), t_name.clone()), (w, h));
                        family_type_size.insert(
                            (fam_name.clone(), format!("{fam_name}: {t_name}")),
                            (w, h),
                        );
                    }
                }
            }
        }

        Self {
            guid_to_sync_key,
            guid_to_element,
            level_elev_by_guid,
            section_lines,
            wall_thickness_by_name,
            slab_thickness_by_cat_name,
            column_size_by_cat_name,
            opening_size_by_cat_name,
            family_type_size,
            guid_to_name,
            root,
        }
    }

    /// Register an exported `detail_line` so dimensions referencing it resolve cleanly.
    pub fn register_detail_line(&mut self, bimc_guid: &str, sync_key: String) {
        if !bimc_guid.trim().is_empty() {
            self.guid_to_sync_key
                .insert(canonical_guid_key(bimc_guid), sync_key);
        }
    }

    pub fn resolve_target_key(&self, bimc_guid: &str) -> Option<&str> {
        if bimc_guid.trim().is_empty() {
            return None;
        }
        self.guid_to_sync_key
            .get(&canonical_guid_key(bimc_guid))
            .map(String::as_str)
    }

    pub fn element_by_guid(&self, bimc_guid: &str) -> Option<&'a Value> {
        self.guid_to_element
            .get(&canonical_guid_key(bimc_guid))
            .copied()
    }

    pub fn section_line(&self, view_guid: &str) -> Option<([f64; 2], [f64; 2])> {
        self.section_lines
            .get(&canonical_guid_key(view_guid))
            .copied()
    }

    pub fn guid_to_name(&self) -> &'a HashMap<String, String> {
        self.guid_to_name
    }

    pub fn root(&self) -> &'a Map<String, Value> {
        self.root
    }

    pub fn level_elevation(&self, level_guid: &str) -> f64 {
        self.level_elev_by_guid
            .get(&canonical_guid_key(level_guid))
            .copied()
            .unwrap_or(0.0)
    }

    /// Resolve the owning level GUID of a BIMCraft element (mirrors BIMCraft `Model::level_of`).
    pub fn host_level_guid(&self, host_guid: &str) -> Option<String> {
        let el = self.element_by_guid(host_guid)?;
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        match cat.as_str() {
            "door" | "window" => {
                let wall_guid = el.get("host").and_then(Value::as_str)?;
                let wall = self.element_by_guid(wall_guid)?;
                wall.get("level")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }
            "railing" => {
                if let Some(hg) = el.get("host").and_then(Value::as_str) {
                    if let Some(lg) = self.host_level_guid(hg) {
                        return Some(lg);
                    }
                }
                el.get("level").and_then(Value::as_str).map(str::to_string)
            }
            _ => el.get("level").and_then(Value::as_str).map(str::to_string),
        }
    }

    /// Compute the plan anchor point of a BIMCraft element in internal mm
    /// (mirrors BIMCraft `Model::anchor`).
    pub fn host_anchor_plan(&self, host_guid: &str) -> Option<[f64; 2]> {
        let el = self.element_by_guid(host_guid)?;
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        match cat.as_str() {
            "door" | "window" => {
                let wall_guid = el.get("host").and_then(Value::as_str)?;
                let wall = self.element_by_guid(wall_guid)?;
                let axis = WallAxis2d::from_wall(wall)?;
                let offset = el
                    .get("offset")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or_else(|| axis.length() * 0.5);
                Some(axis.at(offset, 0.0))
            }
            "wall" => {
                let axis = WallAxis2d::from_wall(el)?;
                Some(axis.at(axis.length() * 0.5, 0.0))
            }
            "column" | "structuralcolumn" | "footing" | "component" | "northarrow" => {
                read_p2(el.get("at"))
            }
            "room" => read_p2(el.get("point")),
            "beam" | "stripfooting" | "pipe" | "duct" | "conduit" | "cabletray" | "wire"
            | "downconductor" | "groundconductor" | "cable" | "grid" | "roomseparator" => {
                let a = read_p2(el.get("start"))?;
                let b = read_p2(el.get("end"))?;
                Some([(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5])
            }
            "stair" | "ramp" => read_p2(el.get("start")).or_else(|| {
                el.get("runs")
                    .and_then(Value::as_array)
                    .and_then(|r| r.first())
                    .and_then(|r| read_p2(r.get("start")))
            }),
            "floor" | "ceiling" | "roof" | "toposolid" => {
                let bnd = el.get("boundary").and_then(Value::as_array)?;
                let pts: Vec<[f64; 2]> = bnd.iter().filter_map(|p| read_p2(Some(p))).collect();
                if pts.is_empty() {
                    return None;
                }
                let inv = 1.0 / (pts.len() as f64);
                let sx: f64 = pts.iter().map(|p| p[0]).sum();
                let sy: f64 = pts.iter().map(|p| p[1]).sum();
                Some([sx * inv, sy * inv])
            }
            "propertyline" => {
                let pts_arr = el.get("points").and_then(Value::as_array)?;
                let pts: Vec<[f64; 2]> = pts_arr.iter().filter_map(|p| read_p2(Some(p))).collect();
                if pts.is_empty() {
                    return None;
                }
                let inv = 1.0 / (pts.len() as f64);
                Some([
                    pts.iter().map(|p| p[0]).sum::<f64>() * inv,
                    pts.iter().map(|p| p[1]).sum::<f64>() * inv,
                ])
            }
            _ => None,
        }
    }

    fn wall_thickness(&self, el: &Value) -> f64 {
        let raw = el.get("type").and_then(Value::as_str).unwrap_or("");
        let name = resolve_lib_name(raw, self.guid_to_name);
        self.wall_thickness_by_name
            .get(name)
            .copied()
            .unwrap_or(200.0)
    }

    fn slab_thickness(&self, cat: &str, el: &Value) -> f64 {
        let raw = el.get("type").and_then(Value::as_str).unwrap_or("");
        let name = resolve_lib_name(raw, self.guid_to_name);
        self.slab_thickness_by_cat_name
            .get(&(cat.to_string(), name.to_string()))
            .copied()
            .unwrap_or(200.0)
    }

    fn column_size(&self, cat: &str, el: &Value) -> (f64, f64, bool) {
        let raw = el.get("type").and_then(Value::as_str).unwrap_or("");
        let name = resolve_lib_name(raw, self.guid_to_name);
        self.column_size_by_cat_name
            .get(&(cat.to_string(), name.to_string()))
            .copied()
            .unwrap_or((300.0, 300.0, false))
    }

    fn opening_size(&self, cat: &str, el: &Value) -> (f64, f64) {
        let raw_type = el.get("type").and_then(Value::as_str).unwrap_or("");
        let type_name = resolve_lib_name(raw_type, self.guid_to_name);
        if let Some(&sz) = self
            .opening_size_by_cat_name
            .get(&(cat.to_string(), type_name.to_string()))
        {
            return sz;
        }
        let raw_fam = el.get("family").and_then(Value::as_str).unwrap_or("");
        let fam_name = resolve_lib_name(raw_fam, self.guid_to_name);
        if let Some(&sz) = self
            .family_type_size
            .get(&(fam_name.to_string(), type_name.to_string()))
            .or_else(|| self.family_type_size.get(&(fam_name.to_string(), String::new())))
        {
            return sz;
        }
        if cat == "window" {
            (1200.0, 1200.0)
        } else {
            (900.0, 2100.0)
        }
    }

    /// Estimate the vertical `[bottom_z, top_z]` span of a model element in internal mm.
    pub fn element_z_span(&self, bimc_guid: &str) -> Option<(f64, f64)> {
        let el = self.element_by_guid(bimc_guid)?;
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        match cat.as_str() {
            "level" => {
                let z = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0);
                Some((z, z))
            }
            "wall" => {
                let lvl = el.get("level").and_then(Value::as_str).unwrap_or("");
                let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                let top_off = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
                let bottom = self.level_elevation(lvl) + base_off;
                let top = el
                    .get("top_level")
                    .and_then(Value::as_str)
                    .map(|tl| self.level_elevation(tl) + top_off)
                    .unwrap_or_else(|| {
                        let h = el.get("height").and_then(Value::as_f64).unwrap_or(3000.0);
                        bottom + h
                    });
                Some((bottom, top))
            }
            "floor" | "toposolid" => {
                let lvl = el.get("level").and_then(Value::as_str).unwrap_or("");
                let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                let top = self.level_elevation(lvl) + off;
                let t = self.slab_thickness(&cat, el);
                Some((top - t, top))
            }
            "ceiling" | "roof" => {
                let lvl = el.get("level").and_then(Value::as_str).unwrap_or("");
                let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                let bottom = self.level_elevation(lvl) + off;
                let t = self.slab_thickness(&cat, el);
                Some((bottom, bottom + t))
            }
            "column" | "structuralcolumn" | "footing" => {
                let lvl = el.get("level").and_then(Value::as_str).unwrap_or("");
                let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                let top_off = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
                let bottom = self.level_elevation(lvl) + base_off;
                let top = el
                    .get("top_level")
                    .and_then(Value::as_str)
                    .map(|tl| self.level_elevation(tl) + top_off)
                    .unwrap_or_else(|| {
                        let h = el.get("height").and_then(Value::as_f64).unwrap_or(3000.0);
                        bottom + h
                    });
                Some((bottom, top))
            }
            "door" | "window" => {
                let wall_guid = el.get("host").and_then(Value::as_str)?;
                let wall = self.element_by_guid(wall_guid)?;
                let lvl = wall.get("level").and_then(Value::as_str).unwrap_or("");
                let sill = el.get("sill").and_then(Value::as_f64).unwrap_or(0.0);
                let (_, h) = self.opening_size(&cat, el);
                let bottom = self.level_elevation(lvl) + sill;
                Some((bottom, bottom + h))
            }
            _ => None,
        }
    }

    /// Compute the 2D reference line `(a, b)` in BIMCraft internal plan coordinates.
    fn plan_reference_line(&self, el: &Value, face: &str) -> Option<([f64; 2], [f64; 2])> {
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        match cat.as_str() {
            "grid" => {
                let a = read_p2(el.get("start"))?;
                let b = read_p2(el.get("end"))?;
                Some((a, b))
            }
            "wall" => {
                let axis = WallAxis2d::from_wall(el)?;
                let (ext, int) = wall_face_offsets(el, self.wall_thickness(el));
                let len = axis.length();
                match face {
                    "centre" => Some((axis.at(0.0, (ext + int) * 0.5), axis.at(len, (ext + int) * 0.5))),
                    "left" => Some((axis.at(0.0, ext), axis.at(len, ext))),
                    "right" => Some((axis.at(0.0, int), axis.at(len, int))),
                    "start" => Some((axis.at(0.0, int), axis.at(0.0, ext))),
                    "end" => Some((axis.at(len, int), axis.at(len, ext))),
                    _ => None,
                }
            }
            "door" | "window" => {
                let wall_guid = el.get("host").and_then(Value::as_str)?;
                let wall = self.element_by_guid(wall_guid)?;
                let axis = WallAxis2d::from_wall(wall)?;
                let (ext, int) = wall_face_offsets(wall, self.wall_thickness(wall));
                let (w, _) = self.opening_size(&cat, el);
                let mid = el
                    .get("offset")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or_else(|| axis.length() * 0.5);
                let along = match face {
                    "centre" => mid,
                    "start" => mid - w * 0.5,
                    "end" => mid + w * 0.5,
                    _ => return None,
                };
                Some((axis.at(along, int), axis.at(along, ext)))
            }
            "column" | "structuralcolumn" | "footing" => {
                let at = read_p2(el.get("at"))?;
                let angle_deg = el.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
                let (sin_a, cos_a) = angle_deg.to_radians().sin_cos();
                let u = [cos_a, sin_a];
                let v = [-sin_a, cos_a];
                let (width, depth, _round) = self.column_size(&cat, el);
                let hw = width * 0.5;
                let hd = depth * 0.5;
                let pt = |du: f64, dv: f64| [at[0] + u[0] * du + v[0] * dv, at[1] + u[1] * du + v[1] * dv];
                match face {
                    "centre" => Some((pt(-hw, 0.0), pt(hw, 0.0))),
                    "across" => Some((pt(0.0, -hd), pt(0.0, hd))),
                    "left" => Some((pt(-hw, hd), pt(hw, hd))),
                    "right" => Some((pt(-hw, -hd), pt(hw, -hd))),
                    "start" => Some((pt(-hw, -hd), pt(-hw, hd))),
                    "end" => Some((pt(hw, -hd), pt(hw, hd))),
                    _ => None,
                }
            }
            "line" => {
                let a = read_p2(el.get("start"))?;
                let b = read_p2(el.get("end"))?;
                let dx = b[0] - a[0];
                let dy = b[1] - a[1];
                let len = dx.hypot(dy);
                if len <= 1e-9 {
                    return None;
                }
                let nx = (-dy / len) * 100.0;
                let ny = (dx / len) * 100.0;
                match face {
                    "centre" => Some((a, b)),
                    "start" => Some(([a[0] - nx, a[1] - ny], [a[0] + nx, a[1] + ny])),
                    "end" => Some(([b[0] - nx, b[1] - ny], [b[0] + nx, b[1] + ny])),
                    _ => None,
                }
            }
            "beam" | "stripfooting" | "pipe" | "duct" | "conduit" | "cabletray"
            | "roomseparator" => {
                let a = read_p2(el.get("start"))?;
                let b = read_p2(el.get("end"))?;
                Some((a, b))
            }
            _ => None,
        }
    }

    fn plan_outline_points(&self, el: &Value) -> Vec<[f64; 2]> {
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        match cat.as_str() {
            "wall" => {
                if let Some(axis) = WallAxis2d::from_wall(el) {
                    let (ext, int) = wall_face_offsets(el, self.wall_thickness(el));
                    let l = axis.length();
                    return vec![
                        axis.at(0.0, ext),
                        axis.at(l, ext),
                        axis.at(l, int),
                        axis.at(0.0, int),
                    ];
                }
            }
            "floor" | "ceiling" | "roof" | "toposolid" => {
                if let Some(arr) = el.get("boundary").and_then(Value::as_array) {
                    return arr.iter().filter_map(|p| read_p2(Some(p))).collect();
                }
            }
            "column" | "structuralcolumn" | "footing" => {
                if let Some(at) = read_p2(el.get("at")) {
                    let angle_deg = el.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
                    let (s, c) = angle_deg.to_radians().sin_cos();
                    let (w, d, _) = self.column_size(&cat, el);
                    let hw = w * 0.5;
                    let hd = d * 0.5;
                    let pt = |du: f64, dv: f64| [at[0] + c * du - s * dv, at[1] + s * du + c * dv];
                    return vec![pt(-hw, -hd), pt(hw, -hd), pt(hw, hd), pt(-hw, hd)];
                }
            }
            "door" | "window" => {
                if let Some(wg) = el.get("host").and_then(Value::as_str) {
                    if let Some(wall) = self.element_by_guid(wg) {
                        if let Some(axis) = WallAxis2d::from_wall(wall) {
                            let (ext, int) = wall_face_offsets(wall, self.wall_thickness(wall));
                            let (w, _) = self.opening_size(&cat, el);
                            let mid = el
                                .get("offset")
                                .and_then(Value::as_f64)
                                .unwrap_or_else(|| axis.length() * 0.5);
                            return vec![
                                axis.at(mid - w * 0.5, ext),
                                axis.at(mid + w * 0.5, ext),
                                axis.at(mid + w * 0.5, int),
                                axis.at(mid - w * 0.5, int),
                            ];
                        }
                    }
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// Compute the 2D geometric hint for a BIMCraft reference in IR view coordinates.
    fn compute_hint(
        &self,
        target_guid: &str,
        face: &str,
        point_end: Option<&str>,
        frame: ViewFrameKind,
        section_line: Option<([f64; 2], [f64; 2])>,
        origin_shift: [f64; 3],
    ) -> ResolvedHint {
        let Some(el) = self.element_by_guid(target_guid) else {
            return ResolvedHint::Point([0.0, 0.0]);
        };
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();

        match frame {
            ViewFrameKind::Plan => {
                if let Some((a, b)) = self.plan_reference_line(el, face) {
                    let sa = shift_p2(a, frame, origin_shift);
                    let sb = shift_p2(b, frame, origin_shift);
                    return match point_end {
                        Some("start") => ResolvedHint::Point(sa),
                        Some("end") => ResolvedHint::Point(sb),
                        _ => ResolvedHint::Line([sa, sb]),
                    };
                }
                if let Some(anchor) = self.host_anchor_plan(target_guid) {
                    let sp = shift_p2(anchor, frame, origin_shift);
                    return ResolvedHint::Point(sp);
                }
                ResolvedHint::Point([0.0, 0.0])
            }
            ViewFrameKind::Section => {
                // Detail lines in a section view already store section-local (along, z) coordinates
                if cat == "line" {
                    if let Some((a, b)) = self.plan_reference_line(el, face) {
                        let sa = shift_p2(a, frame, origin_shift);
                        let sb = shift_p2(b, frame, origin_shift);
                        return match point_end {
                            Some("start") => ResolvedHint::Point(sa),
                            Some("end") => ResolvedHint::Point(sb),
                            _ => ResolvedHint::Line([sa, sb]),
                        };
                    }
                }
                let Some((s0, s1)) = section_line else {
                    return ResolvedHint::Point([0.0, 0.0]);
                };
                let dx = s1[0] - s0[0];
                let dy = s1[1] - s0[1];
                let slen = dx.hypot(dy);
                if slen <= 1e-9 {
                    return ResolvedHint::Point([0.0, 0.0]);
                }
                let u = [dx / slen, dy / slen];
                let along = |p: [f64; 2]| (p[0] - s0[0]) * u[0] + (p[1] - s0[1]) * u[1];

                if cat == "level" {
                    let z = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0)
                        - origin_shift[2];
                    return ResolvedHint::Line([[0.0, z], [slen, z]]);
                }
                if cat == "grid" {
                    if let (Some(ga), Some(gb)) = (read_p2(el.get("start")), read_p2(el.get("end"))) {
                        if let Some(hit) = line_intersection_2d(s0, s1, ga, gb) {
                            let x = along(hit);
                            return ResolvedHint::Line([[x, 0.0], [x, 1000.0]]);
                        }
                    }
                }
                if let Some((bot, top)) = self.element_z_span(target_guid) {
                    let bz = bot - origin_shift[2];
                    let tz = top - origin_shift[2];
                    let pts = self.plan_outline_points(el);
                    let (x0, x1) = if !pts.is_empty() {
                        let lo = pts.iter().map(|p| along(*p)).fold(f64::INFINITY, f64::min);
                        let hi = pts.iter().map(|p| along(*p)).fold(f64::NEG_INFINITY, f64::max);
                        (lo, hi)
                    } else {
                        (0.0, slen)
                    };
                    match face {
                        "top" => return ResolvedHint::Line([[x0, tz], [x1, tz]]),
                        "bottom" => return ResolvedHint::Line([[x0, bz], [x1, bz]]),
                        _ => {
                            if let Some((a, b)) = self.plan_reference_line(el, face) {
                                let x = line_intersection_2d(s0, s1, a, b)
                                    .map(along)
                                    .unwrap_or_else(|| along(a));
                                return ResolvedHint::Line([[x, bz], [x, tz]]);
                            }
                        }
                    }
                }
                ResolvedHint::Point([0.0, 0.0])
            }
            ViewFrameKind::Drafting => {
                // Drafting views are 1:1 view-local mm (never shifted by `origin_shift`).
                if let Some((a, b)) = self.plan_reference_line(el, face) {
                    return match point_end {
                        Some("start") => ResolvedHint::Point(a),
                        Some("end") => ResolvedHint::Point(b),
                        _ => ResolvedHint::Line([a, b]),
                    };
                }
                ResolvedHint::Point([0.0, 0.0])
            }
            ViewFrameKind::Sheet => ResolvedHint::Point([0.0, 0.0]),
        }
    }

    /// Convert one BIMCraft `Reference` JSON object into an IR v0.4 `DimRef` plus typed `ResolvedHint`.
    pub fn reference_to_ir_dim_ref(
        &self,
        raw_ref: &Value,
        frame: ViewFrameKind,
        section_line: Option<([f64; 2], [f64; 2])>,
        origin_shift: [f64; 3],
    ) -> Result<(Value, ResolvedHint), RefResolutionError> {
        let Some(obj) = raw_ref.as_object() else {
            return Err(RefResolutionError::InvalidRef {
                reason: "dimension reference is not a JSON object".to_string(),
            });
        };
        let target_guid = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| RefResolutionError::InvalidRef {
                reason: "dimension reference is missing 'id'".to_string(),
            })?;

        if let Some(link_guid) = obj
            .get("link")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Err(RefResolutionError::LinkedRefUnsupported {
                link_guid: link_guid.to_string(),
                target_guid: target_guid.to_string(),
            });
        }

        let target_key = self
            .resolve_target_key(target_guid)
            .ok_or_else(|| RefResolutionError::UnresolvedTarget {
                guid: target_guid.to_string(),
            })?;

        let (ir_face, ir_index) = parse_bimc_face(obj.get("face"))?;
        let ir_point = match obj.get("point").and_then(Value::as_str) {
            None => None,
            Some(p) if p.eq_ignore_ascii_case("start") => Some("start"),
            Some(p) if p.eq_ignore_ascii_case("end") => Some("end"),
            Some(other) => {
                return Err(RefResolutionError::InvalidRef {
                    reason: format!("unsupported reference endpoint '{other}'"),
                });
            }
        };

        let hint = self.compute_hint(
            target_guid,
            ir_face,
            ir_point,
            frame,
            section_line,
            origin_shift,
        );

        let anchor = json!({
            "face": ir_face,
            "index": ir_index,
            "point": ir_point
        });
        let dim_ref = json!({
            "target_key": target_key,
            "link_key": Value::Null,
            "anchor": anchor,
            "hint": hint.to_json()
        });
        Ok((dim_ref, hint))
    }
}

/// Map BIMCraft `Face` JSON (`"centre"`, `"left"`, `{"edge": 2}`, `{"plane": "<guid>"}`, etc.)
/// into IR v0.4 `(face_str, Option<index_str>)`.
pub fn parse_bimc_face(raw: Option<&Value>) -> Result<(&'static str, Option<String>), RefResolutionError> {
    let Some(val) = raw else {
        return Ok(("centre", None));
    };
    if let Some(s) = val.as_str() {
        return match s.to_ascii_lowercase().as_str() {
            "centre" | "center" => Ok(("centre", None)),
            "across" => Ok(("across", None)),
            "left" => Ok(("left", None)),
            "right" => Ok(("right", None)),
            "start" => Ok(("start", None)),
            "end" => Ok(("end", None)),
            "top" => Ok(("top", None)),
            "bottom" => Ok(("bottom", None)),
            _ => Err(RefResolutionError::InvalidFace {
                raw: s.to_string(),
            }),
        };
    }
    if let Some(obj) = val.as_object() {
        if let Some(edge_n) = obj.get("edge").and_then(Value::as_u64) {
            return Ok(("edge", Some(edge_n.to_string())));
        }
        if let Some(plane_guid) = obj
            .get("plane")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(("plane", Some(plane_guid.to_string())));
        }
    }
    Err(RefResolutionError::InvalidFace {
        raw: val.to_string(),
    })
}

/// Compute the plan anchor of an element directly from a BIMCraft `project` map (used during write
/// to convert IR `tag.at` back into BIMCraft `tag.offset = at - host_center`).
pub fn anchor_in_project(project: &Map<String, Value>, host_guid: &str) -> Option<[f64; 2]> {
    let elems = project.get("elements").and_then(Value::as_object)?;
    let find_by_guid = |g: &str| -> Option<&Value> {
        elems.values().find(|e| {
            e.get("guid")
                .and_then(Value::as_str)
                .is_some_and(|eg| same_guid(eg, g))
        })
    };
    let el = find_by_guid(host_guid)?;
    let cat = el
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    match cat.as_str() {
        "door" | "window" => {
            let wall_guid = el.get("host").and_then(Value::as_str)?;
            let wall = find_by_guid(wall_guid)?;
            let axis = WallAxis2d::from_wall(wall)?;
            let offset = el
                .get("offset")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or_else(|| axis.length() * 0.5);
            Some(axis.at(offset, 0.0))
        }
        "wall" => {
            let axis = WallAxis2d::from_wall(el)?;
            Some(axis.at(axis.length() * 0.5, 0.0))
        }
        "column" | "structuralcolumn" | "footing" | "component" | "northarrow" => {
            read_p2(el.get("at"))
        }
        "room" => read_p2(el.get("point")),
        "beam" | "stripfooting" | "pipe" | "duct" | "conduit" | "cabletray" | "wire"
        | "downconductor" | "groundconductor" | "cable" | "grid" | "roomseparator" => {
            let a = read_p2(el.get("start"))?;
            let b = read_p2(el.get("end"))?;
            Some([(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5])
        }
        "stair" | "ramp" => read_p2(el.get("start")).or_else(|| {
            el.get("runs")
                .and_then(Value::as_array)
                .and_then(|r| r.first())
                .and_then(|r| read_p2(r.get("start")))
        }),
        "floor" | "ceiling" | "roof" | "toposolid" => {
            let bnd = el.get("boundary").and_then(Value::as_array)?;
            let pts: Vec<[f64; 2]> = bnd.iter().filter_map(|p| read_p2(Some(p))).collect();
            if pts.is_empty() {
                return None;
            }
            let inv = 1.0 / (pts.len() as f64);
            Some([
                pts.iter().map(|p| p[0]).sum::<f64>() * inv,
                pts.iter().map(|p| p[1]).sum::<f64>() * inv,
            ])
        }
        "propertyline" => {
            let pts_arr = el.get("points").and_then(Value::as_array)?;
            let pts: Vec<[f64; 2]> = pts_arr.iter().filter_map(|p| read_p2(Some(p))).collect();
            if pts.is_empty() {
                return None;
            }
            let inv = 1.0 / (pts.len() as f64);
            Some([
                pts.iter().map(|p| p[0]).sum::<f64>() * inv,
                pts.iter().map(|p| p[1]).sum::<f64>() * inv,
            ])
        }
        _ => None,
    }
}

/// Resolve the owning level GUID of a host element inside `project.elements`
/// (aligned with `ExportRefIndex::host_level_guid` / BIMCraft `Model::level_of`).
pub fn host_level_in_project(project: &Map<String, Value>, host_guid: &str) -> Option<String> {
    fn resolve_inner(elems: &Map<String, Value>, guid: &str, depth: usize) -> Option<String> {
        if depth >= 4 {
            return None;
        }
        let el = elems.values().find(|e| {
            e.get("guid")
                .and_then(Value::as_str)
                .is_some_and(|eg| same_guid(eg, guid))
        })?;
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        match cat.as_str() {
            "door" | "window" => {
                let wg = el.get("host").and_then(Value::as_str)?;
                resolve_inner(elems, wg, depth + 1)
            }
            "railing" => {
                if let Some(hg) = el.get("host").and_then(Value::as_str) {
                    if let Some(lg) = resolve_inner(elems, hg, depth + 1) {
                        return Some(lg);
                    }
                }
                el.get("level").and_then(Value::as_str).map(str::to_string)
            }
            _ => el.get("level").and_then(Value::as_str).map(str::to_string),
        }
    }
    let elems = project.get("elements").and_then(Value::as_object)?;
    resolve_inner(elems, host_guid, 0)
}

/// Write-side index mapping IR `sync_key` -> BIMCraft element GUID across 3D elements
/// and written `detail_line` items.
#[derive(Default, Debug)]
pub struct WriteTargetIndex {
    sync_key_to_guid: HashMap<String, String>,
}

impl WriteTargetIndex {
    pub fn from_map(initial: &HashMap<String, String>) -> Self {
        Self {
            sync_key_to_guid: initial.clone(),
        }
    }

    pub fn register(&mut self, sync_key: String, guid: String) {
        if !sync_key.is_empty() && !guid.is_empty() {
            self.sync_key_to_guid.insert(sync_key, guid);
        }
    }

    pub fn resolve_guid(&self, sync_key: &str) -> Option<&str> {
        self.sync_key_to_guid.get(sync_key).map(String::as_str)
    }

    /// Convert an IR v0.4 `DimRef` object back into a BIMCraft `Reference` JSON object.
    pub fn ir_dim_ref_to_bimc(&self, raw: &Value) -> Result<Value, String> {
        let Some(obj) = raw.as_object() else {
            return Err("dimension ref is not an object".to_string());
        };
        if let Some(lk) = obj
            .get("link_key")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return Err(format!(
                "linked dimension reference (link_key='{lk}') is not supported in Phase 2a"
            ));
        }
        let target_key = obj
            .get("target_key")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "dimension ref is missing 'target_key'".to_string())?;
        let target_guid = self
            .resolve_guid(target_key)
            .ok_or_else(|| format!("unresolved dimension target_key '{target_key}'"))?;

        let anchor = obj
            .get("anchor")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("dimension ref '{target_key}' is missing 'anchor'"))?;
        let face_str = anchor
            .get("face")
            .and_then(Value::as_str)
            .unwrap_or("centre")
            .to_ascii_lowercase();
        let index_str = anchor.get("index").and_then(Value::as_str);

        let bimc_face: Value = match face_str.as_str() {
            "centre" | "center" => json!("centre"),
            "across" => json!("across"),
            "left" => json!("left"),
            "right" => json!("right"),
            "start" => json!("start"),
            "end" => json!("end"),
            "top" => json!("top"),
            "bottom" => json!("bottom"),
            "edge" => {
                let n: u32 = index_str
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .ok_or_else(|| {
                        format!(
                            "dimension ref '{target_key}' with face='edge' requires numeric anchor.index"
                        )
                    })?;
                json!({ "edge": n })
            }
            "plane" => {
                let p = index_str
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        format!(
                            "dimension ref '{target_key}' with face='plane' requires GUID anchor.index"
                        )
                    })?;
                json!({ "plane": p })
            }
            other => return Err(format!("unsupported anchor.face '{other}'")),
        };

        let mut out = Map::new();
        out.insert("id".to_string(), json!(target_guid));
        out.insert("face".to_string(), bimc_face);
        if let Some(pt) = anchor
            .get("point")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
        {
            match pt.as_str() {
                "start" | "end" => {
                    out.insert("point".to_string(), json!(pt));
                }
                _ => return Err(format!("unsupported anchor.point '{pt}'")),
            }
        }
        Ok(Value::Object(out))
    }
}

/// Semantic equality check between two BIMCraft `Reference` arrays (handles UUID case/hyphen
/// normalization and default `"centre"`/`"center"` face normalization).
pub fn bimc_refs_semantically_eq(a: &[Value], b: &[Value]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).all(|(ra, rb)| {
        let id_a = ra.get("id").and_then(Value::as_str).unwrap_or("");
        let id_b = rb.get("id").and_then(Value::as_str).unwrap_or("");
        if !same_guid(id_a, id_b) {
            return false;
        }
        let face_a = parse_bimc_face(ra.get("face")).ok();
        let face_b = parse_bimc_face(rb.get("face")).ok();
        if face_a != face_b {
            return false;
        }
        let pt_a = ra.get("point").and_then(Value::as_str).map(str::to_ascii_lowercase);
        let pt_b = rb.get("point").and_then(Value::as_str).map(str::to_ascii_lowercase);
        if pt_a != pt_b {
            return false;
        }
        let link_a = ra.get("link").and_then(Value::as_str);
        let link_b = rb.get("link").and_then(Value::as_str);
        match (link_a, link_b) {
            (None, None) => true,
            (Some(x), Some(y)) => same_guid(x, y),
            _ => false,
        }
    })
}
