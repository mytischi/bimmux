//! Scene/BIM IR v0.3 geometry compiler for `bimmux pack-scene` (BPV1 / WebGPU).
//!
//! Evaluates decoupled `materials[]`, `system_types[]`, and `family_definitions[]`
//! (`parametric.forms` with exact 3D AABB Void cuts & conditional visibility, recursive
//! `nested_instances[]`, 4-point `adaptive` surfaces, `baked` meshes, host-wall opening cuts,
//! and 3D MEP `connectors[]`).

use crate::primitives::{
    arc_wall_subsegment_prism, axis_box, build_blend_prism_mesh, extract_stair_or_ramp_flights,
    extrude_wall_profile_mesh, extruded_polygon_prism_with_holes, fit_arc_2d, parse_arc_mid,
    parse_curve_endpoints, parse_inline_mesh, parse_pt3, parse_wall_profile_2d,
    resolve_constrained_height_mm, ArcParams2d, HostFlightSegment, RawMesh, SketchCurve2dEval,
    WallProfile2d,
};
use bimmux_ir::defaults::geometry_defaults;
pub use bimmux_ir::expr::{eval_formula_val, eval_visible_cond};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

pub const ROLE_SOLID: u32 = 0;
pub const ROLE_CONNECTOR: u32 = 2;

#[derive(Debug, Clone)]
pub struct HostWallInfo {
    pub p0: [f64; 3],
    pub p1: [f64; 3],
    pub dir_xy: [f64; 2],
    pub left_normal_xy: [f64; 2],
    pub len_mm: f64,
    pub thickness_mm: f64,
    pub height_mm: f64,
    pub level_z: f64,
    pub arc: Option<ArcParams2d>,
    pub join_ends: bool,
    pub is_curtain: bool,
    pub profile: Option<WallProfile2d>,
}

#[derive(Debug, Clone)]
pub struct WallOpeningBox {
    pub u_min: f64,
    pub u_max: f64,
    pub z_min: f64,
    pub z_max: f64,
}

#[derive(Debug, Clone)]
struct InstanceFrame {
    origin: [f64; 3],
    ax: [f64; 3],
    ay: [f64; 3],
    az: [f64; 3],
}

impl InstanceFrame {
    fn identity() -> Self {
        Self {
            origin: [0.0, 0.0, 0.0],
            ax: [1.0, 0.0, 0.0],
            ay: [0.0, 1.0, 0.0],
            az: [0.0, 0.0, 1.0],
        }
    }

    fn from_pos_rot(origin: [f64; 3], rot_deg: f64, mirrored: bool) -> Self {
        let (sr, cr) = rot_deg.to_radians().sin_cos();
        let sx = if mirrored { -1.0 } else { 1.0 };
        Self {
            origin,
            ax: [cr * sx, sr * sx, 0.0],
            ay: [-sr, cr, 0.0],
            az: [0.0, 0.0, 1.0],
        }
    }

    fn transform_pt(&self, p: [f64; 3]) -> [f64; 3] {
        [
            self.origin[0] + self.ax[0] * p[0] + self.ay[0] * p[1] + self.az[0] * p[2],
            self.origin[1] + self.ax[1] * p[0] + self.ay[1] * p[1] + self.az[1] * p[2],
            self.origin[2] + self.ax[2] * p[0] + self.ay[2] * p[1] + self.az[2] * p[2],
        ]
    }

    fn transform_dir(&self, d: [f64; 3]) -> [f64; 3] {
        [
            self.ax[0] * d[0] + self.ay[0] * d[1] + self.az[0] * d[2],
            self.ax[1] * d[0] + self.ay[1] * d[1] + self.az[1] * d[2],
            self.ax[2] * d[0] + self.ay[2] * d[1] + self.az[2] * d[2],
        ]
    }

    fn compose_child(&self, child: &InstanceFrame) -> InstanceFrame {
        InstanceFrame {
            origin: self.transform_pt(child.origin),
            ax: self.transform_dir(child.ax),
            ay: self.transform_dir(child.ay),
            az: self.transform_dir(child.az),
        }
    }

    fn is_reflected(&self) -> bool {
        let cx = self.ax[1] * self.ay[2] - self.ax[2] * self.ay[1];
        let cy = self.ax[2] * self.ay[0] - self.ax[0] * self.ay[2];
        let cz = self.ax[0] * self.ay[1] - self.ax[1] * self.ay[0];
        cx * self.az[0] + cy * self.az[1] + cz * self.az[2] < 0.0
    }

    fn transform_mesh(&self, raw: RawMesh) -> RawMesh {
        let flip = self.is_reflected();
        let verts: Vec<[f64; 3]> = raw.0.into_iter().map(|v| self.transform_pt(v)).collect();
        let tris: Vec<[u32; 3]> = if flip {
            raw.1.into_iter().map(|[a, b, c]| [a, c, b]).collect()
        } else {
            raw.1
        };
        (verts, tris)
    }
}

pub struct IrV03Context<'a> {
    pub schema_version: String,
    pub materials: HashMap<String, ([u8; 3], f32)>,
    pub system_types: HashMap<(String, String), (f64, Option<String>)>,
    pub system_types_mm: HashMap<(String, String), f64>,
    pub system_type_layers: HashMap<(String, String), Vec<Value>>,
    pub family_defs: HashMap<String, &'a Value>,
    pub family_defs_list: Vec<&'a Value>,
    pub host_walls: HashMap<String, HostWallInfo>,
    pub wall_join_index: crate::wall_joins::WallJoinIndex,
    pub host_flights: HashMap<String, Vec<HostFlightSegment>>,
    pub host_stairs: HashMap<String, crate::railings::HostStairGround>,
    pub wall_openings: HashMap<String, Vec<WallOpeningBox>>,
    pub level_z: HashMap<String, f64>,
    pub curtain: crate::curtain::CurtainCatalog,
    pub railings: crate::railings::RailingCatalog,
}

#[derive(Debug, Clone)]
pub struct V03FamilyDetails {
    pub parts: Vec<(RawMesh, u32, [f32; 4])>,
    pub symbols_2d_world: Vec<Value>,
    pub nested_children: Vec<Value>,
    pub connectors: Vec<Value>,
    pub dimensions: Map<String, Value>,
    pub family_tier: String,
    pub family_category: String,
    pub hosting: String,
    pub resolve_meta: Map<String, Value>,
    pub type_parameters: Map<String, Value>,
}

pub fn classify_family_tier(fdef: &Value, el: Option<&Value>) -> String {
    if fdef
        .get("provenance")
        .and_then(|p| p.get("has_mesh_only"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return "provenance_guard".to_string();
    }
    if fdef.get("adaptive").is_some_and(|v| !v.is_null())
        || el.is_some_and(|e| e.get("adaptive_points").and_then(Value::as_array).is_some_and(|a| !a.is_empty()))
    {
        return "adaptive".to_string();
    }
    if let Some(res) = fdef.get("resolve").and_then(Value::as_object) {
        if res.get("target_family").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
            || res.get("library_path").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        {
            return "tier1_library".to_string();
        }
    }
    if fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return "tier2_parametric".to_string();
    }
    if fdef
        .get("baked")
        .and_then(Value::as_object)
        .is_some_and(|m| !m.is_empty())
    {
        return "tier3_baked".to_string();
    }
    "parametric".to_string()
}

fn r4_v03(v: f64) -> f64 {
    let rv = (v * 10_000.0).round() / 10_000.0;
    if rv == 0.0 {
        0.0
    } else {
        rv
    }
}

fn format_param_display(val: &Value) -> String {
    if let Some(obj) = val.as_object() {
        if let Some(inner) = obj.get("value") {
            let unit = obj
                .get("unit")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let s = if let Some(f) = inner.as_f64() {
                if (f - f.round()).abs() < 1e-6 {
                    format!("{}", f.round() as i64)
                } else {
                    format!("{:.2}", f)
                }
            } else if let Some(st) = inner.as_str() {
                st.to_string()
            } else {
                inner.to_string()
            };
            return if unit.is_empty() {
                s
            } else {
                format!("{} {}", s, unit)
            };
        }
    }
    if let Some(f) = val.as_f64() {
        if (f - f.round()).abs() < 1e-6 {
            return format!("{}", f.round() as i64);
        }
        return format!("{:.2}", f);
    }
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    val.to_string()
}

impl<'a> IrV03Context<'a> {
    pub fn from_doc(doc: &'a Value, scale: f64, level_z: &HashMap<String, f64>) -> Self {
        let mut materials = HashMap::new();
        if let Some(mats) = doc.get("materials").and_then(Value::as_array) {
            for m in mats {
                let Some(name) = m.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let rgb = m
                    .get("color_rgb")
                    .and_then(Value::as_array)
                    .filter(|a| a.len() >= 3)
                    .map(|a| {
                        [
                            a[0].as_u64().unwrap_or(180).min(255) as u8,
                            a[1].as_u64().unwrap_or(180).min(255) as u8,
                            a[2].as_u64().unwrap_or(180).min(255) as u8,
                        ]
                    })
                    .unwrap_or([186, 192, 200]);
                let transp = m
                    .get("transparency")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let mut opacity = if transp > 1.0 {
                    (1.0 - transp / 100.0) as f32
                } else if transp > 0.0 {
                    (1.0 - transp) as f32
                } else {
                    1.0
                };
                if name.to_lowercase().contains("glass")
                    || name.to_lowercase().contains("glaz")
                    || name.to_lowercase().contains("стекл")
                {
                    opacity = opacity.min(0.42);
                }
                opacity = opacity.clamp(0.18, 1.0);
                materials.insert(name.trim().to_lowercase(), (rgb, opacity));
            }
        }

        let schema_version = doc
            .get("schema_version")
            .and_then(Value::as_str)
            .unwrap_or("0.1")
            .to_string();

        let mut system_types: HashMap<(String, String), (f64, Option<String>)> = HashMap::new();
        let mut system_type_layers: HashMap<(String, String), Vec<Value>> = HashMap::new();
        if let Some(stypes) = doc.get("system_types").and_then(Value::as_array) {
            for st in stypes {
                let kind = st
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase();
                let name = st
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                if kind.is_empty() || name.is_empty() {
                    continue;
                }
                let layers = st.get("layers").and_then(Value::as_array);
                let mut layer_sum = 0.0;
                let mut layers_norm = Vec::new();
                if let Some(arr) = layers {
                    for l in arr {
                        let lt = l.get("thickness_mm").and_then(Value::as_f64).unwrap_or(0.0);
                        layer_sum += lt;
                        let mname = l
                            .get("material")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let mrgb = materials
                            .get(&mname.to_lowercase())
                            .map(|(rgb, _)| *rgb)
                            .unwrap_or([176, 184, 196]);
                        layers_norm.push(json!({
                            "function": l.get("function").and_then(Value::as_str).unwrap_or("structure"),
                            "material": mname,
                            "thickness_mm": (lt * 10.0).round() / 10.0,
                            "color_rgb": mrgb,
                        }));
                    }
                }
                let thick = st
                    .get("thickness_mm")
                    .and_then(Value::as_f64)
                    .filter(|&v| v > 0.0)
                    .unwrap_or(layer_sum);
                let ext_mat = layers
                    .and_then(|arr| arr.first())
                    .and_then(|l| l.get("material"))
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string());
                if !layers_norm.is_empty() {
                    system_type_layers.insert((kind.clone(), name.clone()), layers_norm);
                }
                if thick > 0.0 {
                    system_types.insert((kind, name), (thick, ext_mat));
                }
            }
        }

        let curtain = crate::curtain::CurtainCatalog::from_doc(doc);
        let railings = crate::railings::RailingCatalog::from_doc(doc);
        for (name, ct) in &curtain.types {
            let thick = ct.thickness_mm();
            if thick > 0.0 {
                let material = ct.panel.as_ref().and_then(|p| p.material.clone());
                system_types.insert(("wall".to_string(), name.clone()), (thick, material));
            }
        }

        let system_types_mm: HashMap<(String, String), f64> = system_types
            .iter()
            .map(|(k, (t, _))| (k.clone(), *t))
            .collect();

        let mut family_defs: HashMap<String, &'a Value> = HashMap::new();
        let mut family_defs_list: Vec<&'a Value> = Vec::new();
        if let Some(fdefs) = doc.get("family_definitions").and_then(Value::as_array) {
            for fd in fdefs {
                family_defs_list.push(fd);
                if let Some(k) = fd.get("key").and_then(Value::as_str) {
                    family_defs.insert(k.trim().to_lowercase(), fd);
                }
                if let Some(n) = fd.get("name").and_then(Value::as_str) {
                    family_defs.entry(n.trim().to_lowercase()).or_insert(fd);
                }
            }
        }

        let mut host_walls: HashMap<String, HostWallInfo> = HashMap::new();
        let elements = doc
            .get("elements")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        for el in elements {
            let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
            if !kind.eq_ignore_ascii_case("wall") {
                continue;
            }
            let Some(sk) = el.get("sync_key").and_then(Value::as_str) else {
                continue;
            };
            let level = el.get("level").and_then(Value::as_str).unwrap_or("");
            let lvl_z = level_z.get(&level.to_lowercase()).copied().unwrap_or(0.0);
            let has_level = !level.is_empty() && level_z.contains_key(&level.to_lowercase());
            let thick = crate::primitives::resolve_wall_thickness_with_source(
                el,
                scale,
                Some(&system_types_mm),
                None,
            )
            .mm;
            let type_name_low = el
                .get("type_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let is_curtain = el.get("curtain").is_some_and(|v| !v.is_null())
                || curtain.types.contains_key(&type_name_low);

            // Non-empty `profile` takes precedence over `curve` (matching Revit Wall.Create(doc, profile, ...)).
            if let Some(prof) = el
                .get("profile")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
                .and_then(|segs| parse_wall_profile_2d(segs, el.get("curve"), scale))
            {
                let p0 = prof.origin;
                let p1 = [
                    prof.origin[0] + prof.u_axis[0] * prof.len_mm,
                    prof.origin[1] + prof.u_axis[1] * prof.len_mm,
                    prof.origin[2] + prof.u_axis[2] * prof.len_mm,
                ];
                let u_xy_len = prof.u_axis[0].hypot(prof.u_axis[1]);
                let dir_xy = if u_xy_len > 1e-6 {
                    [prof.u_axis[0] / u_xy_len, prof.u_axis[1] / u_xy_len]
                } else {
                    [1.0, 0.0]
                };
                let left_normal_xy = [-dir_xy[1], dir_xy[0]];
                let wall_level_z = if has_level { lvl_z } else { p0[2] };
                host_walls.insert(
                    sk.trim().to_lowercase(),
                    HostWallInfo {
                        p0,
                        p1,
                        dir_xy,
                        left_normal_xy,
                        len_mm: prof.len_mm,
                        thickness_mm: thick,
                        height_mm: prof.height_mm,
                        level_z: wall_level_z,
                        arc: None,
                        join_ends: false,
                        is_curtain,
                        profile: Some(prof),
                    },
                );
                continue;
            }

            let Some((mut p0, mut p1)) = el
                .get("curve")
                .and_then(|c| parse_curve_endpoints(c, scale))
            else {
                continue;
            };
            let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            let wall_level_z = if has_level { lvl_z } else { p0[2] };
            if has_level {
                let target_z = lvl_z + base_off;
                if (p0[2].abs() < 1e-3 && p1[2].abs() < 1e-3)
                    || ((p0[2] - target_z).abs() < 1.0 && (p1[2] - target_z).abs() < 1.0)
                    || base_off.abs() > 1e-3
                {
                    p0[2] = target_z;
                    p1[2] = target_z;
                }
            } else {
                p0[2] += base_off;
                p1[2] += base_off;
            }
            let dx = p1[0] - p0[0];
            let dy = p1[1] - p0[1];
            let len_mm = dx.hypot(dy);
            if len_mm < 5.0 {
                continue;
            }
            let h = resolve_constrained_height_mm(
                el,
                p0[2],
                level_z,
                scale,
                geometry_defaults().wall_default_height_mm,
            );
            let arc_params = el
                .get("curve")
                .and_then(|c| parse_arc_mid(c, scale))
                .and_then(|pm| fit_arc_2d([p0[0], p0[1]], [pm[0], pm[1]], [p1[0], p1[1]]));
            let wall_len_mm = arc_params.map(|a| a.arc_length()).unwrap_or(len_mm);
            let dir_xy = [dx / len_mm, dy / len_mm];
            let left_normal_xy = [-dir_xy[1], dir_xy[0]];
            let join_ends = el
                .get("join_ends")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            host_walls.insert(
                sk.trim().to_lowercase(),
                HostWallInfo {
                    p0,
                    p1,
                    dir_xy,
                    left_normal_xy,
                    len_mm: wall_len_mm,
                    thickness_mm: thick,
                    height_mm: h,
                    level_z: wall_level_z,
                    arc: arc_params,
                    join_ends,
                    is_curtain,
                    profile: None,
                },
            );
        }

        // Collect wall openings from hosted doors / windows / plain wall openings so host walls render & clash with real cutouts
        let mut wall_openings: HashMap<String, Vec<WallOpeningBox>> = HashMap::new();
        for el in elements {
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let Some(host_sk) = el.get("host_sync_key").and_then(Value::as_str) else {
                continue;
            };
            let host_key = host_sk.trim().to_lowercase();
            let Some(wall) = host_walls.get(&host_key) else {
                continue;
            };

            if kind == "opening" {
                if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    if let Some(op) = project_opening_boundary_onto_wall(bnd, scale, wall) {
                        let entry = wall_openings.entry(host_key).or_default();
                        let dup = entry.iter().any(|e| {
                            (e.u_min - op.u_min).abs() < 1.0
                                && (e.u_max - op.u_max).abs() < 1.0
                                && (e.z_min - op.z_min).abs() < 1.0
                                && (e.z_max - op.z_max).abs() < 1.0
                        });
                        if !dup {
                            entry.push(op);
                        }
                    }
                }
                continue;
            }

            if kind != "family_instance" && kind != "door" && kind != "window" {
                continue;
            }
            if el.get("host_face").is_some() {
                continue;
            }
            let fdef = lookup_fdef(&family_defs, el);
            let is_opening = kind == "door"
                || kind == "window"
                || fdef.is_some_and(|fd| {
                    let h = fd.get("hosting").and_then(Value::as_str).unwrap_or("");
                    let c = fd.get("category").and_then(Value::as_str).unwrap_or("");
                    h.eq_ignore_ascii_case("wall_opening")
                        || c.eq_ignore_ascii_case("OST_Doors")
                        || c.eq_ignore_ascii_case("OST_Windows")
                });
            if !is_opening {
                continue;
            }
            let Some(loc) = el.get("location").and_then(|p| parse_pt3(p, scale)) else {
                continue;
            };
            let (num_vars, _, _) = fdef
                .map(|fd| build_param_env(fd, el, Some(wall.thickness_mm)))
                .unwrap_or_default();
            let width = find_var_ci(&num_vars, "Width")
                .or_else(|| el.get("width_mm").and_then(Value::as_f64))
                .unwrap_or(900.0);
            let height = find_var_ci(&num_vars, "Height")
                .or_else(|| el.get("height_mm").and_then(Value::as_f64))
                .unwrap_or(2100.0);
            let el_level_z = el
                .get("level")
                .and_then(Value::as_str)
                .and_then(|l| level_z.get(&l.to_lowercase()).copied())
                .unwrap_or(wall.level_z);
            let sill_from_base = el
                .get("sill_height")
                .and_then(Value::as_f64)
                .map(|v| el_level_z + v * scale - wall.p0[2])
                .unwrap_or_else(|| loc[2] - wall.p0[2]);
            let u = if let Some(arc) = wall.arc {
                arc.parameter_for_point([loc[0], loc[1]]) * wall.len_mm
            } else {
                (loc[0] - wall.p0[0]) * wall.dir_xy[0] + (loc[1] - wall.p0[1]) * wall.dir_xy[1]
            };
            let u_min = (u - width * 0.5).max(0.0);
            let u_max = (u + width * 0.5).min(wall.len_mm);
            let z_min = sill_from_base.max(0.0);
            let z_max = (sill_from_base + height).min(wall.height_mm);
            if u_max - u_min > 50.0 && z_max - z_min > 50.0 {
                let entry = wall_openings.entry(host_key).or_default();
                let dup = entry.iter().any(|e| {
                    (e.u_min - u_min).abs() < 1.0
                        && (e.u_max - u_max).abs() < 1.0
                        && (e.z_min - z_min).abs() < 1.0
                        && (e.z_max - z_max).abs() < 1.0
                });
                if !dup {
                    entry.push(WallOpeningBox {
                        u_min,
                        u_max,
                        z_min,
                        z_max,
                    });
                }
            }
        }

        let mut host_flights: HashMap<String, Vec<HostFlightSegment>> = HashMap::new();
        let mut host_stairs: HashMap<String, crate::railings::HostStairGround> = HashMap::new();
        for el in elements {
            let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
            if !kind.eq_ignore_ascii_case("stair") && !kind.eq_ignore_ascii_case("ramp") {
                continue;
            }
            let Some(sk) = el.get("sync_key").and_then(Value::as_str) else {
                continue;
            };
            let sk_lc = sk.trim().to_lowercase();
            let flights = extract_stair_or_ramp_flights(el, scale, level_z);
            if !flights.is_empty() {
                host_flights.insert(sk_lc.clone(), flights);
            }
            if kind.eq_ignore_ascii_case("stair") {
                if let Some(st_ground) =
                    crate::railings::HostStairGround::from_ir_stair(el, scale, level_z)
                {
                    host_stairs.insert(sk_lc, st_ground);
                }
            }
        }

        let wall_join_index = crate::wall_joins::WallJoinIndex::build(&host_walls);

        Self {
            schema_version,
            materials,
            system_types,
            system_types_mm,
            system_type_layers,
            family_defs,
            family_defs_list,
            host_walls,
            wall_join_index,
            host_flights,
            host_stairs,
            wall_openings,
            level_z: level_z.clone(),
            curtain,
            railings,
        }
    }

    pub fn lookup_system_type(&self, kind: &str, type_name: &str) -> Option<(f64, Option<&str>)> {
        let key = (kind.to_lowercase(), type_name.trim().to_lowercase());
        self.system_types
            .get(&key)
            .map(|(t, m)| (*t, m.as_deref()))
    }

    pub fn lookup_system_type_layers(&self, kind: &str, type_name: &str) -> Vec<Value> {
        let key = (kind.to_lowercase(), type_name.trim().to_lowercase());
        self.system_type_layers
            .get(&key)
            .cloned()
            .unwrap_or_default()
    }

    pub fn lookup_material(&self, name: &str) -> Option<([u8; 3], f32)> {
        self.materials.get(&name.trim().to_lowercase()).copied()
    }

    pub fn build_v03_summary(&self, ir_doc: &Value, compiled_elements: &[Value]) -> Value {
        let mut tiers: BTreeMap<String, usize> = BTreeMap::new();
        let mut nested_total = 0usize;
        let mut conns_total = 0usize;
        let mut sym2d_total = 0usize;
        for cel in compiled_elements {
            if let Some(t) = cel.get("family_tier").and_then(Value::as_str) {
                *tiers.entry(t.to_string()).or_insert(0) += 1;
            }
            nested_total += cel
                .get("nested_children")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            conns_total += cel
                .get("connectors")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            sym2d_total += cel
                .get("symbols_2d_world")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
        }

        let mut suppressed_nested = 0u64;
        let mut skipped_non_model = 0u64;
        if let Some(diags) = ir_doc.get("diagnostics").and_then(Value::as_array) {
            for diag in diags {
                if let Some(metrics) = diag.get("metrics").and_then(Value::as_object) {
                    if let Some(n) = metrics.get("skipped_nested_elements").and_then(Value::as_u64)
                    {
                        suppressed_nested += n;
                    }
                    if let Some(n) = metrics.get("skipped").and_then(Value::as_u64) {
                        skipped_non_model += n;
                    }
                }
            }
        }

        let fam_summaries: Vec<Value> = self
            .family_defs_list
            .iter()
            .map(|fd| {
                json!({
                    "key": fd.get("key").and_then(Value::as_str).unwrap_or(""),
                    "name": fd.get("name").and_then(Value::as_str).unwrap_or(""),
                    "category": fd.get("category").and_then(Value::as_str).unwrap_or(""),
                    "hosting": fd.get("hosting").and_then(Value::as_str).unwrap_or("level"),
                    "tier": classify_family_tier(fd, None),
                    "shared": fd.get("shared").and_then(Value::as_bool).unwrap_or(false),
                    "types_count": fd.get("types").and_then(Value::as_array).map_or(0, Vec::len),
                    "nested_count": fd.get("nested_instances").and_then(Value::as_array).map_or(0, Vec::len),
                    "connectors_count": fd.get("connectors").and_then(Value::as_array).map_or(0, Vec::len),
                    "symbols_2d_count": fd
                        .get("parametric")
                        .and_then(|p| p.get("symbols_2d"))
                        .and_then(Value::as_array)
                        .filter(|a| !a.is_empty())
                        .or_else(|| fd.get("symbols_2d").and_then(Value::as_array))
                        .map_or(0, Vec::len),
                })
            })
            .collect();

        json!({
            "schema_version": self.schema_version,
            "materials_count": self.materials.len(),
            "system_types_count": self.system_types.len(),
            "family_definitions_count": self.family_defs_list.len(),
            "nested_instances_count": nested_total,
            "connectors_count": conns_total,
            "symbols_2d_count": sym2d_total,
            "suppressed_nested_elements": suppressed_nested,
            "skipped_non_model": skipped_non_model,
            "family_tiers": tiers,
            "families": fam_summaries,
        })
    }
}

fn lookup_fdef<'a>(
    family_defs: &HashMap<String, &'a Value>,
    el: &Value,
) -> Option<&'a Value> {
    if let Some(fref) = el.get("family_ref").and_then(Value::as_str) {
        if let Some(&fd) = family_defs.get(&fref.trim().to_lowercase()) {
            return Some(fd);
        }
    }
    if let Some(fname) = el.get("family_name").and_then(Value::as_str) {
        if let Some(&fd) = family_defs.get(&fname.trim().to_lowercase()) {
            return Some(fd);
        }
    }
    None
}

fn unwrap_num(val: &Value) -> Option<f64> {
    if let Some(obj) = val.as_object() {
        let inner = obj.get("value")?.as_f64()?;
        let unit = obj.get("unit").and_then(Value::as_str).unwrap_or("");
        return Some(match unit {
            "m" => inner * 1000.0,
            "cm" => inner * 10.0,
            _ => inner,
        });
    }
    val.as_f64()
}

fn unwrap_str(val: &Value) -> Option<String> {
    if let Some(obj) = val.as_object() {
        return obj.get("value").and_then(Value::as_str).map(str::to_string);
    }
    val.as_str().map(str::to_string)
}

fn unwrap_bool(val: &Value) -> Option<bool> {
    if let Some(obj) = val.as_object() {
        return obj.get("value").and_then(Value::as_bool);
    }
    val.as_bool()
}

fn find_var_ci(vars: &HashMap<String, f64>, key: &str) -> Option<f64> {
    if let Some(&v) = vars.get(key) {
        return Some(v);
    }
    let kl = key.to_lowercase();
    vars.iter()
        .find(|(k, _)| k.to_lowercase() == kl)
        .map(|(_, &v)| v)
}

fn find_bool_ci(vars: &HashMap<String, bool>, key: &str) -> Option<bool> {
    if let Some(&v) = vars.get(key) {
        return Some(v);
    }
    let kl = key.to_lowercase();
    vars.iter()
        .find(|(k, _)| k.to_lowercase() == kl)
        .map(|(_, &v)| v)
}

fn find_str_ci<'a>(vars: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    if let Some(v) = vars.get(key) {
        return Some(v.as_str());
    }
    let kl = key.to_lowercase();
    vars.iter()
        .find(|(k, _)| k.to_lowercase() == kl)
        .map(|(_, v)| v.as_str())
}

fn insert_ci<T>(map: &mut HashMap<String, T>, key: &str, val: T) {
    if map.contains_key(key) {
        map.insert(key.to_string(), val);
        return;
    }
    let kl = key.to_lowercase();
    if let Some(existing) = map.keys().find(|k| k.to_lowercase() == kl).cloned() {
        map.insert(existing, val);
    } else {
        map.insert(key.to_string(), val);
    }
}

fn remove_ci<T>(map: &mut HashMap<String, T>, key: &str) {
    if map.remove(key).is_some() {
        return;
    }
    let kl = key.to_lowercase();
    if let Some(existing) = map.keys().find(|k| k.to_lowercase() == kl).cloned() {
        map.remove(&existing);
    }
}

fn build_param_env(
    fdef: &Value,
    el: &Value,
    host_wall_thick_mm: Option<f64>,
) -> (
    HashMap<String, f64>,
    HashMap<String, String>,
    HashMap<String, bool>,
) {
    let mut num_vars = HashMap::new();
    let mut str_vars = HashMap::new();
    let mut bool_vars = HashMap::new();

    if let Some(wt) = host_wall_thick_mm {
        num_vars.insert("Wall Thickness".to_string(), wt);
        num_vars.insert("Wall_Thickness".to_string(), wt);
    } else {
        num_vars.insert("Wall Thickness".to_string(), 200.0);
    }

    if let Some(params) = fdef.get("parameters").and_then(Value::as_array) {
        for p in params {
            let Some(name) = p.get("name").and_then(Value::as_str) else {
                continue;
            };
            if let Some(def) = p.get("default") {
                if let Some(b) = unwrap_bool(def) {
                    insert_ci(&mut bool_vars, name, b);
                } else if let Some(n) = unwrap_num(def) {
                    insert_ci(&mut num_vars, name, n);
                } else if let Some(s) = unwrap_str(def) {
                    insert_ci(&mut str_vars, name, s);
                }
            }
        }
    }

    // Match type_ref / type_name against fdef.types[]
    let want_type = el
        .get("type_ref")
        .and_then(Value::as_str)
        .or_else(|| el.get("type_name").and_then(Value::as_str))
        .unwrap_or("")
        .trim();
    if let Some(types) = fdef.get("types").and_then(Value::as_array) {
        let matched_type = types
            .iter()
            .find(|t| {
                let k = t.get("key").and_then(Value::as_str).unwrap_or("");
                let n = t.get("name").and_then(Value::as_str).unwrap_or("");
                !want_type.is_empty()
                    && (k.eq_ignore_ascii_case(want_type) || n.eq_ignore_ascii_case(want_type))
            })
            .or_else(|| types.first());
        if let Some(tdef) = matched_type {
            if let Some(vals) = tdef.get("values").and_then(Value::as_object) {
                for (k, v) in vals {
                    if let Some(b) = unwrap_bool(v) {
                        remove_ci(&mut num_vars, k);
                        insert_ci(&mut bool_vars, k, b);
                    } else if let Some(n) = unwrap_num(v) {
                        remove_ci(&mut bool_vars, k);
                        insert_ci(&mut num_vars, k, n);
                    } else if let Some(s) = unwrap_str(v) {
                        insert_ci(&mut str_vars, k, s);
                    }
                }
            }
        }
    }

    // Instance parameter overrides
    if let Some(inst_params) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in inst_params {
            if let Some(b) = unwrap_bool(v) {
                remove_ci(&mut num_vars, k);
                insert_ci(&mut bool_vars, k, b);
            } else if let Some(n) = unwrap_num(v) {
                remove_ci(&mut bool_vars, k);
                insert_ci(&mut num_vars, k, n);
            } else if let Some(s) = unwrap_str(v) {
                insert_ci(&mut str_vars, k, s);
            }
        }
    }

    (num_vars, str_vars, bool_vars)
}

const DEFAULT_DOT_SYMBOL_RADIUS_MM: f64 = 15.0;

fn strip_outer_not_parens(s: &str) -> Option<&str> {
    let t = s.trim();
    let prefix = t.get(..3)?;
    if !prefix.eq_ignore_ascii_case("not") {
        return None;
    }
    let rest = t.get(3..)?.trim_start();
    if !rest.starts_with('(') || !rest.ends_with(')') {
        return None;
    }
    let mut depth = 0i32;
    for (idx, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 && idx < rest.len() - 1 {
                    return None;
                }
            }
            _ => {}
        }
    }
    if depth == 0 {
        Some(&rest[1..rest.len() - 1])
    } else {
        None
    }
}

fn eval_symbol_visible_str(
    raw: &str,
    num_vars: &HashMap<String, f64>,
    bool_vars: &HashMap<String, bool>,
) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("true") {
        return true;
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return false;
    }
    if let Some(inner) = strip_outer_not_parens(trimmed) {
        return !eval_symbol_visible_str(inner, num_vars, bool_vars);
    }
    if let Some(rest) = trimmed.strip_prefix('!') {
        if !rest.starts_with('=') {
            return !eval_symbol_visible_str(rest, num_vars, bool_vars);
        }
    }

    let mut merged = num_vars.clone();
    for (k, &b) in bool_vars {
        if find_var_ci(&merged, k).is_none() {
            merged.insert(k.clone(), if b { 1.0 } else { 0.0 });
        }
    }

    for op in ["<=", ">=", "!=", "==", "<", ">", "="] {
        if let Some(idx) = trimmed.find(op) {
            let lhs = bimmux_ir::expr::eval_formula_str(&trimmed[..idx], &merged).ok();
            let rhs = bimmux_ir::expr::eval_formula_str(&trimmed[idx + op.len()..], &merged).ok();
            if let (Some(a), Some(b)) = (lhs, rhs) {
                return match op {
                    "<=" => a <= b + 1e-6,
                    ">=" => a >= b - 1e-6,
                    "!=" => (a - b).abs() > 1e-6,
                    "==" | "=" => (a - b).abs() <= 1e-6,
                    "<" => a < b - 1e-6,
                    ">" => a > b + 1e-6,
                    _ => true,
                };
            }
        }
    }

    if let Some(b) = find_bool_ci(bool_vars, trimmed) {
        return b;
    }
    if let Ok(v) = bimmux_ir::expr::eval_formula_str(trimmed, &merged) {
        return v.abs() > 1e-9;
    }
    true
}

fn eval_symbol_visible(
    val: Option<&Value>,
    num_vars: &HashMap<String, f64>,
    bool_vars: &HashMap<String, bool>,
) -> bool {
    let Some(v) = val else {
        return true;
    };
    if let Some(b) = v.as_bool() {
        return b;
    }
    if let Some(n) = v.as_f64() {
        return n.abs() > 1e-9;
    }
    if let Some(s) = v.as_str() {
        return eval_symbol_visible_str(s, num_vars, bool_vars);
    }
    true
}

fn eval_symbol_point_2d(
    sym: &Value,
    x_keys: &[&str],
    y_keys: &[&str],
    arr_keys: &[&str],
    vars: &HashMap<String, f64>,
) -> Option<(f64, f64)> {
    for (&xk, &yk) in x_keys.iter().zip(y_keys.iter()) {
        if let (Some(xv), Some(yv)) = (sym.get(xk), sym.get(yk)) {
            if let (Some(x), Some(y)) = (
                eval_formula_val(Some(xv), vars),
                eval_formula_val(Some(yv), vars),
            ) {
                return Some((x, y));
            }
        }
    }
    for &ak in arr_keys {
        if let Some(arr) = sym.get(ak).and_then(Value::as_array) {
            if arr.len() >= 2 {
                if let (Some(x), Some(y)) = (
                    eval_formula_val(Some(&arr[0]), vars),
                    eval_formula_val(Some(&arr[1]), vars),
                ) {
                    return Some((x, y));
                }
            }
        }
    }
    None
}

fn compile_symbols_2d_world(
    fdef: &Value,
    num_vars: &HashMap<String, f64>,
    bool_vars: &HashMap<String, bool>,
    world_frame: &InstanceFrame,
    doc_scale_to_mm: f64,
    plan_z_m: f64,
) -> Vec<Value> {
    let mut out = Vec::new();
    let param_syms = fdef
        .get("parametric")
        .and_then(|p| p.get("symbols_2d"))
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty());
    let (syms, sym_scale) = if let Some(ps) = param_syms {
        (ps, 1.0)
    } else if let Some(ss) = fdef.get("symbols_2d").and_then(Value::as_array) {
        (ss, doc_scale_to_mm)
    } else {
        return out;
    };

    for sym in syms {
        let vis_val = sym.get("visible").or_else(|| sym.get("visible_param"));
        if !eval_symbol_visible(vis_val, num_vars, bool_vars) {
            continue;
        }
        let stype = sym
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let subcat = sym
            .get("subcategory")
            .or_else(|| sym.get("style"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Opening");

        match stype.as_str() {
            "line" => {
                let endpoints = if let (Some(sx), Some(sy), Some(ex), Some(ey)) = (
                    eval_formula_val(sym.get("x0"), num_vars),
                    eval_formula_val(sym.get("y0"), num_vars),
                    eval_formula_val(sym.get("x1"), num_vars),
                    eval_formula_val(sym.get("y1"), num_vars),
                ) {
                    Some((sx * sym_scale, sy * sym_scale, ex * sym_scale, ey * sym_scale))
                } else if let (Some(st), Some(en)) = (
                    sym.get("start").and_then(Value::as_array),
                    sym.get("end").and_then(Value::as_array),
                ) {
                    if st.len() >= 2 && en.len() >= 2 {
                        match (
                            eval_formula_val(Some(&st[0]), num_vars),
                            eval_formula_val(Some(&st[1]), num_vars),
                            eval_formula_val(Some(&en[0]), num_vars),
                            eval_formula_val(Some(&en[1]), num_vars),
                        ) {
                            (Some(sx), Some(sy), Some(ex), Some(ey)) => {
                                Some((sx * sym_scale, sy * sym_scale, ex * sym_scale, ey * sym_scale))
                            }
                            _ => None,
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };

                if let Some((sx, sy, ex, ey)) = endpoints {
                    if (ex - sx).hypot(ey - sy) > 1e-4 {
                        let w0 = world_frame.transform_pt([sx, sy, 0.0]);
                        let w1 = world_frame.transform_pt([ex, ey, 0.0]);
                        out.push(json!({
                            "kind": "line",
                            "subcategory": subcat,
                            "points": [
                                [r4_v03(w0[0] * 0.001), r4_v03(w0[1] * 0.001), plan_z_m],
                                [r4_v03(w1[0] * 0.001), r4_v03(w1[1] * 0.001), plan_z_m],
                            ],
                        }));
                    }
                }
            }
            "arc" => {
                let ctr = eval_symbol_point_2d(
                    sym,
                    &["cx", "x"],
                    &["cy", "y"],
                    &["center", "centre"],
                    num_vars,
                );
                let rad = eval_formula_val(sym.get("radius"), num_vars).map(|r| r * sym_scale);
                let a0 = match sym.get("start_deg") {
                    Some(v) => eval_formula_val(Some(v), num_vars),
                    None => Some(0.0),
                };
                let a1 = match sym.get("end_deg") {
                    Some(v) => eval_formula_val(Some(v), num_vars),
                    None => Some(90.0),
                };
                if let (Some((cx, cy)), Some(rad), Some(a0), Some(a1)) = (ctr, rad, a0, a1) {
                    let (cx, cy) = (cx * sym_scale, cy * sym_scale);
                    if rad > 0.5 && (a1 - a0).abs() > 1e-3 {
                        let segs = if (a1 - a0).abs() > 180.0 { 36usize } else { 18usize };
                        let mut arc_pts = Vec::with_capacity(segs + 1);
                        for i in 0..=segs {
                            let ang = (a0 + (a1 - a0) * (i as f64 / segs as f64)).to_radians();
                            let lx = cx + rad * ang.cos();
                            let ly = cy + rad * ang.sin();
                            let wp = world_frame.transform_pt([lx, ly, 0.0]);
                            arc_pts.push(json!([
                                r4_v03(wp[0] * 0.001),
                                r4_v03(wp[1] * 0.001),
                                plan_z_m,
                            ]));
                        }
                        out.push(json!({
                            "kind": "arc",
                            "subcategory": subcat,
                            "points": arc_pts,
                        }));
                    }
                }
            }
            "circle" => {
                let ctr = eval_symbol_point_2d(
                    sym,
                    &["cx", "x"],
                    &["cy", "y"],
                    &["center", "centre"],
                    num_vars,
                );
                let rad = eval_formula_val(sym.get("radius"), num_vars).map(|r| r * sym_scale);
                if let (Some((cx, cy)), Some(rad)) = (ctr, rad) {
                    let (cx, cy) = (cx * sym_scale, cy * sym_scale);
                    if rad > 0.5 {
                        let segs = 36usize;
                        let mut pts = Vec::with_capacity(segs + 1);
                        for i in 0..=segs {
                            let ang = (360.0 * (i as f64 / segs as f64)).to_radians();
                            let lx = cx + rad * ang.cos();
                            let ly = cy + rad * ang.sin();
                            let wp = world_frame.transform_pt([lx, ly, 0.0]);
                            pts.push(json!([
                                r4_v03(wp[0] * 0.001),
                                r4_v03(wp[1] * 0.001),
                                plan_z_m,
                            ]));
                        }
                        out.push(json!({
                            "kind": "circle",
                            "subcategory": subcat,
                            "points": pts,
                        }));
                    }
                }
            }
            "dot" => {
                let ctr = eval_symbol_point_2d(
                    sym,
                    &["cx", "x"],
                    &["cy", "y"],
                    &["center", "centre", "at", "point"],
                    num_vars,
                );
                let rad = match sym.get("radius") {
                    Some(v) => eval_formula_val(Some(v), num_vars).map(|r| r * sym_scale),
                    None => Some(DEFAULT_DOT_SYMBOL_RADIUS_MM),
                };
                if let (Some((cx, cy)), Some(rad)) = (ctr, rad) {
                    let (cx, cy) = (cx * sym_scale, cy * sym_scale);
                    if rad > 0.1 {
                        let segs = 12usize;
                        let mut pts = Vec::with_capacity(segs + 1);
                        for i in 0..=segs {
                            let ang = (360.0 * (i as f64 / segs as f64)).to_radians();
                            let lx = cx + rad * ang.cos();
                            let ly = cy + rad * ang.sin();
                            let wp = world_frame.transform_pt([lx, ly, 0.0]);
                            pts.push(json!([
                                r4_v03(wp[0] * 0.001),
                                r4_v03(wp[1] * 0.001),
                                plan_z_m,
                            ]));
                        }
                        let wc = world_frame.transform_pt([cx, cy, 0.0]);
                        out.push(json!({
                            "kind": "dot",
                            "subcategory": subcat,
                            "center_m": [
                                r4_v03(wc[0] * 0.001),
                                r4_v03(wc[1] * 0.001),
                                plan_z_m,
                            ],
                            "radius_m": r4_v03(rad * 0.001),
                            "points": pts,
                        }));
                    }
                }
            }
            _ => {}
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Formula & visibility evaluator delegated to `bimmux_ir::expr`
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Exact 3D AABB Subtraction (solid box minus void box -> up to 6 sub-boxes)
// ---------------------------------------------------------------------------

pub fn subtract_aabb_3d(s: [f64; 6], v: [f64; 6]) -> Vec<[f64; 6]> {
    let eps = 0.5; // 0.5 mm sliver filter
    let ix0 = s[0].max(v[0]);
    let ix1 = s[1].min(v[1]);
    let iy0 = s[2].max(v[2]);
    let iy1 = s[3].min(v[3]);
    let iz0 = s[4].max(v[4]);
    let iz1 = s[5].min(v[5]);
    if ix1 <= ix0 + eps || iy1 <= iy0 + eps || iz1 <= iz0 + eps {
        return vec![s];
    }
    let mut out = Vec::with_capacity(6);
    if ix0 > s[0] + eps {
        out.push([s[0], ix0, s[2], s[3], s[4], s[5]]);
    }
    if ix1 < s[1] - eps {
        out.push([ix1, s[1], s[2], s[3], s[4], s[5]]);
    }
    if iy0 > s[2] + eps {
        out.push([ix0, ix1, s[2], iy0, s[4], s[5]]);
    }
    if iy1 < s[3] - eps {
        out.push([ix0, ix1, iy1, s[3], s[4], s[5]]);
    }
    if iz0 > s[4] + eps {
        out.push([ix0, ix1, iy0, iy1, s[4], iz0]);
    }
    if iz1 < s[5] - eps {
        out.push([ix0, ix1, iy0, iy1, iz1, s[5]]);
    }
    out
}

/// Project a closed 3D boundary loop (curve segments or 3D points) of a `kind: "opening"` element
/// onto its host wall's `(u, z)` coordinate system.
pub fn project_opening_boundary_onto_wall(
    bnd: &[Value],
    scale: f64,
    hw: &HostWallInfo,
) -> Option<WallOpeningBox> {
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    let mut pts_seen = 0usize;

    let mut push_pt = |p: [f64; 3]| {
        let u = if let Some(arc) = hw.arc {
            arc.parameter_for_point([p[0], p[1]]) * hw.len_mm
        } else {
            (p[0] - hw.p0[0]) * hw.dir_xy[0] + (p[1] - hw.p0[1]) * hw.dir_xy[1]
        };
        let z = p[2] - hw.p0[2];
        u_min = u_min.min(u);
        u_max = u_max.max(u);
        z_min = z_min.min(z);
        z_max = z_max.max(z);
        pts_seen += 1;
    };

    for item in bnd {
        if let Some((s, e)) = parse_curve_endpoints(item, scale) {
            push_pt(s);
            push_pt(e);
        } else if let Some(p) = parse_pt3(item, scale) {
            push_pt(p);
        }
    }

    if pts_seen < 3 || !u_min.is_finite() {
        return None;
    }
    let u0 = u_min.max(0.0);
    let u1 = u_max.min(hw.len_mm);
    let z0 = z_min.max(0.0);
    let z1 = z_max.min(hw.height_mm);
    if u1 - u0 > 1.0 && z1 - z0 > 1.0 {
        Some(WallOpeningBox {
            u_min: u0,
            u_max: u1,
            z_min: z0,
            z_max: z1,
        })
    } else {
        None
    }
}

/// Build a wall mesh with exact rectangular cutouts for every hosted door/window opening.
pub fn build_wall_with_openings_meshes(
    wall: &HostWallInfo,
    openings: &[WallOpeningBox],
) -> Vec<RawMesh> {
    if let Some(ref prof) = wall.profile {
        let op_rects: Vec<[f64; 4]> = openings
            .iter()
            .map(|op| [op.u_min, op.u_max, op.z_min, op.z_max])
            .collect();
        return extrude_wall_profile_mesh(prof, wall.thickness_mm, &op_rects)
            .into_iter()
            .collect();
    }
    let half_t = wall.thickness_mm * 0.5;
    let mut boxes = vec![[0.0, wall.len_mm, -half_t, half_t, 0.0, wall.height_mm]];
    for op in openings {
        let void_box = [op.u_min, op.u_max, -half_t - 50.0, half_t + 50.0, op.z_min, op.z_max];
        let mut next = Vec::with_capacity(boxes.len() + 4);
        for b in boxes {
            next.extend(subtract_aabb_3d(b, void_box));
        }
        boxes = next;
    }
    if let Some(arc) = wall.arc {
        let total_len = wall.len_mm.max(1e-6);
        return boxes
            .into_iter()
            .filter_map(|b| {
                arc_wall_subsegment_prism(
                    &arc,
                    wall.p0[2],
                    b[0] / total_len,
                    b[1] / total_len,
                    wall.thickness_mm,
                    b[4],
                    b[5],
                )
            })
            .collect();
    }
    let frame = InstanceFrame {
        origin: wall.p0,
        ax: [wall.dir_xy[0], wall.dir_xy[1], 0.0],
        ay: [wall.left_normal_xy[0], wall.left_normal_xy[1], 0.0],
        az: [0.0, 0.0, 1.0],
    };
    boxes
        .into_iter()
        .map(|b| frame.transform_mesh(axis_box([b[0], b[2], b[4]], [b[1], b[3], b[5]])))
        .collect()
}

fn resolve_form_rgba(
    form: &Value,
    ctx: &IrV03Context,
    str_vars: &HashMap<String, String>,
    fallback_rgba: [f32; 4],
) -> [f32; 4] {
    let mat_name: Option<String> = form
        .get("material_param")
        .and_then(Value::as_str)
        .and_then(|mp| find_str_ci(str_vars, mp).map(str::to_string))
        .or_else(|| {
            form.get("material")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let subcat = form
        .get("subcategory")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();

    if let Some(ref mn) = mat_name {
        if let Some((rgb, op)) = ctx.lookup_material(mn) {
            return [
                rgb[0] as f32 / 255.0,
                rgb[1] as f32 / 255.0,
                rgb[2] as f32 / 255.0,
                op,
            ];
        }
        let ml = mn.to_lowercase();
        if ml.contains("glass") || ml.contains("glaz") || ml.contains("стекл") {
            return [120.0 / 255.0, 194.0 / 255.0, 236.0 / 255.0, 0.38];
        }
        if ml.contains("wood") || ml.contains("oak") || ml.contains("timber") || ml.contains("дерев")
        {
            return [182.0 / 255.0, 134.0 / 255.0, 88.0 / 255.0, 1.0];
        }
        if ml.contains("metal") || ml.contains("steel") || ml.contains("chrome") || ml.contains("alum")
        {
            return [184.0 / 255.0, 192.0 / 255.0, 202.0 / 255.0, 1.0];
        }
        if ml.contains("fabric") || ml.contains("textile") {
            return [222.0 / 255.0, 218.0 / 255.0, 210.0 / 255.0, 1.0];
        }
    }

    if subcat == "glass" {
        return [120.0 / 255.0, 194.0 / 255.0, 236.0 / 255.0, 0.38];
    }
    if subcat == "frame" {
        return [162.0 / 255.0, 124.0 / 255.0, 88.0 / 255.0, 1.0];
    }
    if subcat == "panel" {
        return [196.0 / 255.0, 152.0 / 255.0, 108.0 / 255.0, 1.0];
    }
    fallback_rgba
}

fn connector_rgba(conn: &Value) -> [f32; 4] {
    let kind = conn
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let domain = conn
        .get("domain")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    if kind.contains("power") || kind.contains("electr") || domain.contains("electr") {
        [250.0 / 255.0, 204.0 / 255.0, 21.0 / 255.0, 0.96] // Amber electrical
    } else if kind.contains("duct") || domain.contains("hvac") {
        [52.0 / 255.0, 211.0 / 255.0, 153.0 / 255.0, 0.96] // Emerald HVAC duct
    } else {
        [56.0 / 255.0, 189.0 / 255.0, 248.0 / 255.0, 0.96] // Sky-blue Pipe
    }
}

fn build_adaptive_quad_slab(pts: &[[f64; 3]], thickness_mm: f64) -> Option<RawMesh> {
    if pts.len() < 3 {
        return None;
    }
    let a = pts[0];
    let b = pts[1];
    let c = pts[2];
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let mut nx = ab[1] * ac[2] - ab[2] * ac[1];
    let mut ny = ab[2] * ac[0] - ab[0] * ac[2];
    let mut nz = ab[0] * ac[1] - ab[1] * ac[0];
    let nlen = (nx * nx + ny * ny + nz * nz).sqrt();
    if nlen < 1e-6 {
        return None;
    }
    nx /= nlen;
    ny /= nlen;
    nz /= nlen;
    if nz < 0.0 {
        nx = -nx;
        ny = -ny;
        nz = -nz;
    }
    let ht = thickness_mm * 0.5;
    let n = pts.len();
    let mut verts = Vec::with_capacity(n * 2);
    for p in pts {
        verts.push([p[0] - nx * ht, p[1] - ny * ht, p[2] - nz * ht]);
    }
    for p in pts {
        verts.push([p[0] + nx * ht, p[1] + ny * ht, p[2] + nz * ht]);
    }
    let mut tris = Vec::new();
    // Bottom & top fan
    for i in 1..(n - 1) {
        tris.push([0, (i + 1) as u32, i as u32]);
        tris.push([n as u32, (n + i) as u32, (n + i + 1) as u32]);
    }
    // Side quads
    for i in 0..n {
        let j = (i + 1) % n;
        let b0 = i as u32;
        let b1 = j as u32;
        let t0 = (n + i) as u32;
        let t1 = (n + j) as u32;
        tris.push([b0, b1, t1]);
        tris.push([b0, t1, t0]);
    }
    Some((verts, tris))
}

fn eval_profile_loop_2d(arr: &[Value], vars: &HashMap<String, f64>) -> Option<Vec<[f64; 2]>> {
    let mut pts = Vec::with_capacity(arr.len());
    for pt in arr {
        let pair = pt.as_array()?;
        if pair.len() < 2 {
            return None;
        }
        let u = eval_formula_val(pair.first(), vars)?;
        let v = eval_formula_val(pair.get(1), vars)?;
        if !u.is_finite() || !v.is_finite() {
            return None;
        }
        pts.push([u, v]);
    }
    if pts.len() >= 3 {
        Some(pts)
    } else {
        None
    }
}

fn build_polygon_extrusion_form_mesh(form: &Value, vars: &HashMap<String, f64>) -> Option<RawMesh> {
    let outer = eval_profile_loop_2d(form.get("profile")?.as_array()?, vars)?;
    let from_v = eval_formula_val(form.get("from"), vars)?;
    let to_v = eval_formula_val(form.get("to"), vars)?;
    if !from_v.is_finite() || !to_v.is_finite() || (to_v - from_v).abs() < 0.1 {
        return None;
    }
    let mut holes: Vec<Vec<[f64; 2]>> = Vec::new();
    if let Some(holes_arr) = form.get("holes").and_then(Value::as_array) {
        for h in holes_arr {
            if let Some(h_arr) = h.as_array() {
                if let Some(h_pts) = eval_profile_loop_2d(h_arr, vars) {
                    holes.push(h_pts);
                }
            }
        }
    }
    let (verts, idx) = extruded_polygon_prism_with_holes(&outer, &holes, from_v, to_v)?;
    let plane = form
        .get("plane")
        .and_then(Value::as_str)
        .unwrap_or("xy")
        .trim()
        .to_ascii_lowercase();
    let mapped_verts: Vec<[f64; 3]> = match plane.as_str() {
        "xz" => verts.into_iter().map(|[u, v, w]| [u, -w, v]).collect(),
        "yz" => verts.into_iter().map(|[u, v, w]| [w, u, v]).collect(),
        _ => verts,
    };
    Some((mapped_verts, idx))
}

fn eval_pt2_expr(val: Option<&Value>, vars: &HashMap<String, f64>) -> Option<[f64; 2]> {
    let pair = val?.as_array()?;
    if pair.len() < 2 {
        return None;
    }
    let u = eval_formula_val(pair.first(), vars)?;
    let v = eval_formula_val(pair.get(1), vars)?;
    if u.is_finite() && v.is_finite() {
        Some([u, v])
    } else {
        None
    }
}

fn eval_sketch_curves_2d(arr: &[Value], vars: &HashMap<String, f64>) -> Option<Vec<SketchCurve2dEval>> {
    let mut out = Vec::with_capacity(arr.len());
    for seg in arr {
        let stype = seg
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match stype.as_str() {
            "line" => {
                let start = eval_pt2_expr(seg.get("start"), vars)?;
                let end = eval_pt2_expr(seg.get("end"), vars)?;
                out.push(SketchCurve2dEval::Line { start, end });
            }
            "arc" => {
                let start = eval_pt2_expr(seg.get("start"), vars)?;
                let end = eval_pt2_expr(seg.get("end"), vars)?;
                let turn_deg = if let Some(t) = eval_formula_val(seg.get("turn_deg"), vars) {
                    t
                } else {
                    let mid = eval_pt2_expr(seg.get("mid"), vars)?;
                    fit_arc_2d(start, mid, end)?.sweep.to_degrees()
                };
                if !turn_deg.is_finite() || turn_deg.abs() < 1e-4 {
                    out.push(SketchCurve2dEval::Line { start, end });
                } else {
                    out.push(SketchCurve2dEval::Arc {
                        start,
                        end,
                        turn_deg,
                    });
                }
            }
            "circle" => {
                let center = eval_pt2_expr(seg.get("center").or_else(|| seg.get("centre")), vars)?;
                let radius = eval_formula_val(seg.get("radius"), vars)?;
                if !radius.is_finite() || radius <= 0.1 {
                    return None;
                }
                out.push(SketchCurve2dEval::Circle { center, radius });
            }
            "elliptical_arc" => {
                let center = eval_pt2_expr(seg.get("center").or_else(|| seg.get("centre")), vars)?;
                let rx = eval_formula_val(seg.get("rx"), vars)?;
                let ry = eval_formula_val(seg.get("ry"), vars)?;
                if !rx.is_finite() || !ry.is_finite() || rx <= 0.1 || ry <= 0.1 {
                    return None;
                }
                let rotation_deg = eval_formula_val(seg.get("rotation_deg"), vars).unwrap_or(0.0);
                let start_deg = eval_formula_val(seg.get("start_deg"), vars).unwrap_or(0.0);
                let end_deg = eval_formula_val(seg.get("end_deg"), vars).unwrap_or(360.0);
                if (end_deg - start_deg).abs() < 1e-4 {
                    return None;
                }
                out.push(SketchCurve2dEval::EllipticalArc {
                    center,
                    rx,
                    ry,
                    rotation_deg,
                    start_deg,
                    end_deg,
                });
            }
            _ => return None,
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn poly_loop_to_lines(pts: &[[f64; 2]]) -> Vec<SketchCurve2dEval> {
    (0..pts.len())
        .map(|i| SketchCurve2dEval::Line {
            start: pts[i],
            end: pts[(i + 1) % pts.len()],
        })
        .collect()
}

fn build_blend_form_mesh(form: &Value, vars: &HashMap<String, f64>) -> Option<RawMesh> {
    let from_v = eval_formula_val(form.get("from"), vars)?;
    let to_v = eval_formula_val(form.get("to"), vars)?;
    if !from_v.is_finite() || !to_v.is_finite() || (to_v - from_v).abs() < 0.1 {
        return None;
    }
    let bottom_curves = if let Some(arr) = form.get("bottom_curves").and_then(Value::as_array) {
        eval_sketch_curves_2d(arr, vars)?
    } else {
        let arr = form.get("bottom_profile").and_then(Value::as_array)?;
        poly_loop_to_lines(&eval_profile_loop_2d(arr, vars)?)
    };
    let top_curves = if let Some(arr) = form.get("top_curves").and_then(Value::as_array) {
        eval_sketch_curves_2d(arr, vars)?
    } else {
        let arr = form.get("top_profile").and_then(Value::as_array)?;
        poly_loop_to_lines(&eval_profile_loop_2d(arr, vars)?)
    };
    let plane = form
        .get("plane")
        .and_then(Value::as_str)
        .unwrap_or("xy");
    build_blend_prism_mesh(&bottom_curves, &top_curves, plane, from_v, to_v)
}

#[allow(clippy::too_many_arguments)]
fn build_fdef_parts_recursive(
    fdef: &Value,
    num_vars: &HashMap<String, f64>,
    str_vars: &HashMap<String, String>,
    type_hint: &str,
    world_frame: &InstanceFrame,
    ctx: &IrV03Context,
    fallback_rgba: [f32; 4],
    out_parts: &mut Vec<(RawMesh, u32, [f32; 4])>,
    mut out_nested: Option<&mut Vec<Value>>,
    mut out_connectors: Option<&mut Vec<Value>>,
    depth: usize,
) {
    if depth > 4 {
        return;
    }

    let before_count = out_parts.len();

    // 1. Parametric forms (box_extrusion, polygon_extrusion, blend, fallback_mesh) with general void cuts
    if let Some(forms) = fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
    {
        enum EvalFormGeom {
            Box([f64; 6]),
            Mesh(RawMesh),
        }
        impl EvalFormGeom {
            fn to_mesh(&self) -> RawMesh {
                match self {
                    Self::Box(b) => axis_box([b[0], b[2], b[4]], [b[1], b[3], b[5]]),
                    Self::Mesh(m) => m.clone(),
                }
            }
        }
        let eval_form_geom = |f: &Value| -> Option<EvalFormGeom> {
            if let (Some(x0), Some(x1), Some(y0), Some(y1), Some(z0), Some(z1)) = (
                eval_formula_val(f.get("x0"), num_vars),
                eval_formula_val(f.get("x1"), num_vars),
                eval_formula_val(f.get("y0"), num_vars),
                eval_formula_val(f.get("y1"), num_vars),
                eval_formula_val(f.get("z0"), num_vars),
                eval_formula_val(f.get("z1"), num_vars),
            ) {
                let bx = [
                    x0.min(x1),
                    x0.max(x1),
                    y0.min(y1),
                    y0.max(y1),
                    z0.min(z1),
                    z0.max(z1),
                ];
                if bx[1] - bx[0] > 0.5 && bx[3] - bx[2] > 0.5 && bx[5] - bx[4] > 0.5 {
                    return Some(EvalFormGeom::Box(bx));
                }
            }
            if f.get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("polygon_extrusion"))
            {
                if let Some(raw) = build_polygon_extrusion_form_mesh(f, num_vars) {
                    return Some(EvalFormGeom::Mesh(raw));
                }
            }
            if f.get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("blend"))
            {
                if let Some(raw) = build_blend_form_mesh(f, num_vars) {
                    return Some(EvalFormGeom::Mesh(raw));
                }
            }
            if let Some(fm) = f.get("fallback_mesh") {
                if let Some(raw) = parse_inline_mesh(fm, 1.0) {
                    return Some(EvalFormGeom::Mesh(raw));
                }
            }
            None
        };

        struct EvalVoid {
            form_idx: usize,
            targets: Option<Vec<String>>,
            geom: EvalFormGeom,
        }

        // Collect all evaluated voids (any form kind: box_extrusion, polygon_extrusion, blend, fallback_mesh)
        let mut voids: Vec<EvalVoid> = Vec::new();
        for (f_idx, f) in forms.iter().enumerate() {
            if f.get("is_void").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            if !eval_visible_cond(f.get("visible"), num_vars) {
                continue;
            }
            if let Some(geom) = eval_form_geom(f) {
                let targets = f.get("cuts_form_ids").and_then(Value::as_array).map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                });
                voids.push(EvalVoid {
                    form_idx: f_idx,
                    targets,
                    geom,
                });
            }
        }

        for (s_idx, f) in forms.iter().enumerate() {
            if f.get("is_void").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if !eval_visible_cond(f.get("visible"), num_vars) {
                continue;
            }
            let fid = f.get("id").and_then(Value::as_str).unwrap_or("");
            let rgba = resolve_form_rgba(f, ctx, str_vars, fallback_rgba);
            let Some(solid_geom) = eval_form_geom(f) else {
                continue;
            };

            let applicable_voids: Vec<&EvalVoid> = voids
                .iter()
                .filter(|v| match &v.targets {
                    Some(tlist) => !fid.is_empty() && tlist.iter().any(|t| t == fid),
                    None => s_idx < v.form_idx,
                })
                .collect();

            match solid_geom {
                EvalFormGeom::Box(bx)
                    if applicable_voids
                        .iter()
                        .all(|v| matches!(v.geom, EvalFormGeom::Box(_))) =>
                {
                    let mut boxes = vec![bx];
                    for v in applicable_voids {
                        if let EvalFormGeom::Box(vbox) = v.geom {
                            let mut next = Vec::with_capacity(boxes.len() + 4);
                            for b in boxes {
                                next.extend(subtract_aabb_3d(b, vbox));
                            }
                            boxes = next;
                        }
                    }
                    for b in boxes {
                        let raw = axis_box([b[0], b[2], b[4]], [b[1], b[3], b[5]]);
                        out_parts.push((world_frame.transform_mesh(raw), ROLE_SOLID, rgba));
                    }
                }
                other => {
                    let mut cur = Some(other.to_mesh());
                    for v in applicable_voids {
                        let Some(solid_mesh) = cur else {
                            break;
                        };
                        let void_mesh = v.geom.to_mesh();
                        cur = crate::csg::subtract_mesh(&solid_mesh, &void_mesh);
                    }
                    if let Some(raw) = cur {
                        out_parts.push((world_frame.transform_mesh(raw), ROLE_SOLID, rgba));
                    }
                }
            }
        }
    }

    // 2. Fallback to `baked` meshes if no parametric forms emitted geometry
    if out_parts.len() == before_count {
        if let Some(baked_obj) = fdef.get("baked").and_then(Value::as_object) {
            let entry = baked_obj
                .iter()
                .find(|(k, _)| !type_hint.is_empty() && k.eq_ignore_ascii_case(type_hint))
                .or_else(|| baked_obj.get_key_value("default"))
                .or_else(|| baked_obj.iter().next())
                .map(|(_, v)| v);
            if let Some(baked_val) = entry {
                let meshes_list: Vec<&Value> = if let Some(arr) = baked_val.as_array() {
                    arr.iter().collect()
                } else if let Some(arr) = baked_val.get("solids").and_then(Value::as_array) {
                    arr.iter().collect()
                } else {
                    vec![baked_val]
                };
                for m_item in meshes_list {
                    let rgba = resolve_form_rgba(m_item, ctx, str_vars, fallback_rgba);
                    let m_src = m_item.get("mesh").unwrap_or(m_item);
                    if let Some(raw) = parse_inline_mesh(m_src, 1.0) {
                        out_parts.push((world_frame.transform_mesh(raw), ROLE_SOLID, rgba));
                    }
                }
            }
        }
    }

    // 3. Recursive `nested_instances[]` (e.g. Cabinet -> shared Pull Handle)
    if let Some(nested) = fdef.get("nested_instances").and_then(Value::as_array) {
        for ni in nested {
            if !eval_visible_cond(ni.get("visible"), num_vars) {
                continue;
            }
            let child_fdef = ni
                .get("family_ref")
                .and_then(Value::as_str)
                .and_then(|r| ctx.family_defs.get(&r.trim().to_lowercase()).copied())
                .or_else(|| {
                    ni.get("family_name")
                        .and_then(Value::as_str)
                        .and_then(|n| ctx.family_defs.get(&n.trim().to_lowercase()).copied())
                });
            let cx = eval_formula_val(ni.get("x"), num_vars).unwrap_or(0.0);
            let cy = eval_formula_val(ni.get("y"), num_vars).unwrap_or(0.0);
            let cz = eval_formula_val(ni.get("z"), num_vars).unwrap_or(0.0);
            let cang = eval_formula_val(ni.get("angle_deg"), num_vars).unwrap_or(0.0);
            let child_type_name = ni
                .get("label_param")
                .and_then(Value::as_str)
                .and_then(|lp| find_str_ci(str_vars, lp))
                .or_else(|| ni.get("type_name").and_then(Value::as_str))
                .unwrap_or("");
            let mut evaluated_bindings = Map::new();
            if let Some(child_fd) = child_fdef {
                let child_local = InstanceFrame::from_pos_rot([cx, cy, cz], cang, false);
                let child_world = world_frame.compose_child(&child_local);
                let dummy_el = json!({ "type_name": child_type_name });
                let (mut c_nums, mut c_strs, _) = build_param_env(child_fd, &dummy_el, None);
                if let Some(bindings) = ni.get("params").and_then(Value::as_object) {
                    for (k, expr_val) in bindings {
                        if let Some(v) = eval_formula_val(Some(expr_val), num_vars) {
                            c_nums.insert(k.clone(), v);
                            let vs = if (v - v.round()).abs() < 1e-6 {
                                format!("{} mm", v.round() as i64)
                            } else {
                                format!("{:.1} mm", v)
                            };
                            evaluated_bindings.insert(k.clone(), Value::String(vs));
                        } else if let Some(s) = expr_val.as_str() {
                            let resolved = find_str_ci(str_vars, s).unwrap_or(s).to_string();
                            evaluated_bindings.insert(k.clone(), Value::String(resolved.clone()));
                            c_strs.insert(k.clone(), resolved);
                        }
                    }
                }
                build_fdef_parts_recursive(
                    child_fd,
                    &c_nums,
                    &c_strs,
                    child_type_name,
                    &child_world,
                    ctx,
                    fallback_rgba,
                    out_parts,
                    out_nested.as_deref_mut(),
                    out_connectors.as_deref_mut(),
                    depth + 1,
                );
            }
            if let Some(nested_vec) = out_nested.as_deref_mut() {
                let nid = ni
                    .get("id")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| format!("nested_{}", nested_vec.len() + 1));
                let fname = ni
                    .get("family_name")
                    .and_then(Value::as_str)
                    .or_else(|| child_fdef.and_then(|c| c.get("name").and_then(Value::as_str)))
                    .unwrap_or("");
                let shared = ni
                    .get("shared")
                    .and_then(Value::as_bool)
                    .or_else(|| child_fdef.and_then(|c| c.get("shared").and_then(Value::as_bool)))
                    .unwrap_or(false);
                nested_vec.push(json!({
                    "id": nid,
                    "family_name": fname,
                    "type_name": child_type_name,
                    "shared": shared,
                    "label_param": ni.get("label_param").and_then(Value::as_str).unwrap_or(""),
                    "params": Value::Object(evaluated_bindings),
                    "depth": depth + 1,
                }));
            }
        }
    }

    // 4. Visual 3D MEP connectors defined on the family_definition
    if let Some(conns) = fdef.get("connectors").and_then(Value::as_array) {
        for (idx_c, conn) in conns.iter().enumerate() {
            let Some(at) = conn.get("at").and_then(|p| parse_pt3(p, 1.0)) else {
                continue;
            };
            let dir = conn
                .get("direction")
                .and_then(|p| parse_pt3(p, 1.0))
                .unwrap_or([0.0, 0.0, 1.0]);
            let dlen = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
            let d_unit = if dlen > 1e-6 {
                [dir[0] / dlen, dir[1] / dlen, dir[2] / dlen]
            } else {
                [0.0, 0.0, 1.0]
            };
            let raw_size = conn
                .get("size")
                .or_else(|| conn.get("diameter_mm"))
                .and_then(Value::as_f64);
            let size = raw_size.unwrap_or(28.0).clamp(20.0, 90.0);
            let r = (size * 0.65).clamp(16.0, 48.0);
            let p0 = world_frame.transform_pt(at);
            let p1 = world_frame.transform_pt([
                at[0] + d_unit[0] * 65.0,
                at[1] + d_unit[1] * 65.0,
                at[2] + d_unit[2] * 65.0,
            ]);
            let rgba = connector_rgba(conn);
            if let Some(cyl) = crate::bpv1::cylinder_along_segment_3d_pub(p0, p1, r, 10) {
                out_parts.push((cyl, ROLE_CONNECTOR, rgba));
            }
            if let Some(conn_vec) = out_connectors.as_deref_mut() {
                let wd = world_frame.transform_dir(d_unit);
                let ckind = conn
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("pipe")
                    .to_lowercase();
                let crgb = [
                    (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                ];
                conn_vec.push(json!({
                    "id": conn.get("name").and_then(Value::as_str).map(String::from)
                        .unwrap_or_else(|| format!("conn_{}", idx_c + 1)),
                    "kind": ckind,
                    "domain": conn.get("domain").or_else(|| conn.get("system")).and_then(Value::as_str).unwrap_or(&ckind),
                    "flow_direction": conn.get("flow").and_then(Value::as_str).unwrap_or(""),
                    "diameter_mm": raw_size.map(|s| (s * 10.0).round() / 10.0),
                    "voltage": conn.get("voltage").cloned().unwrap_or(Value::Null),
                    "load_va": conn.get("load_va").cloned().unwrap_or(Value::Null),
                    "point_m": [r4_v03(p0[0] * 0.001), r4_v03(p0[1] * 0.001), r4_v03(p0[2] * 0.001)],
                    "tip_m": [r4_v03(p1[0] * 0.001), r4_v03(p1[1] * 0.001), r4_v03(p1[2] * 0.001)],
                    "direction": [r4_v03(wd[0]), r4_v03(wd[1]), r4_v03(wd[2])],
                    "color_rgb": crgb,
                    "connected_to": Value::Null,
                }));
            }
        }
    }
}

/// Build rich IR v0.3 geometry parts + viewer metadata (2D plan symbols, nested children,
/// connectors, tier, resolved type parameters) for a `family_instance` / `door` / `window`.
pub fn compile_family_instance_v03_details(
    el: &Value,
    ctx: &IrV03Context,
    scale: f64,
    lvl_z: f64,
    fallback_rgba: [f32; 4],
) -> Option<V03FamilyDetails> {
    let fdef = lookup_fdef(&ctx.family_defs, el)?;
    let family_tier = classify_family_tier(fdef, Some(el));
    let family_category = fdef
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let hosting = fdef
        .get("hosting")
        .and_then(Value::as_str)
        .unwrap_or("level")
        .to_string();
    let resolve_meta = fdef
        .get("resolve")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let mut parts = Vec::new();
    let mut symbols_2d_world = Vec::new();
    let mut nested_children = Vec::new();
    let mut connectors = Vec::new();
    let mut dimensions = Map::new();
    let mut type_parameters = Map::new();

    // Adaptive component family (4-point quad/tri surface or loft)
    if let Some(apts_raw) = el.get("adaptive_points").and_then(Value::as_array) {
        let apts: Vec<[f64; 3]> = apts_raw
            .iter()
            .filter_map(|p| parse_pt3(p, scale))
            .collect();
        if apts.len() >= 3 {
            let mut rgba = fallback_rgba;
            let mut thick = 36.0;
            if let Some(form0) = fdef
                .get("adaptive")
                .and_then(|a| a.get("forms"))
                .and_then(Value::as_array)
                .and_then(|a| a.first())
            {
                let empty_str = HashMap::new();
                rgba = resolve_form_rgba(form0, ctx, &empty_str, fallback_rgba);
                if let Some(d) = form0.get("distance").and_then(Value::as_f64) {
                    if d.abs() > 5.0 {
                        thick = d.abs();
                    }
                }
            }
            if let Some(slab) = build_adaptive_quad_slab(&apts, thick) {
                parts.push((slab, ROLE_SOLID, rgba));
            }
            let pin_rgba = [100.0 / 255.0, 116.0 / 255.0, 139.0 / 255.0, 0.95];
            for p in &apts {
                parts.push((
                    axis_box(
                        [p[0] - 28.0, p[1] - 28.0, p[2] - 28.0],
                        [p[0] + 28.0, p[1] + 28.0, p[2] + 28.0],
                    ),
                    ROLE_SOLID,
                    pin_rgba,
                ));
            }
            dimensions.insert("adaptive_points".into(), json!(apts.len()));
            dimensions.insert("thickness_mm".into(), json!((thick * 10.0).round() / 10.0));
            return Some(V03FamilyDetails {
                parts,
                symbols_2d_world,
                nested_children,
                connectors,
                dimensions,
                family_tier,
                family_category,
                hosting,
                resolve_meta,
                type_parameters,
            });
        }
    }

    let host_wall = el
        .get("host_sync_key")
        .and_then(Value::as_str)
        .and_then(|k| ctx.host_walls.get(&k.trim().to_lowercase()));
    let (num_vars, str_vars, bool_vars) =
        build_param_env(fdef, el, host_wall.map(|w| w.thickness_mm));
    let mirrored = el.get("mirrored").and_then(Value::as_bool).unwrap_or(false);

    // Human-friendly type parameters + dimensions for Inspector
    if let Some(params) = fdef.get("parameters").and_then(Value::as_array) {
        for p in params {
            let Some(pn) = p.get("name").and_then(Value::as_str) else {
                continue;
            };
            if let Some(b) = find_bool_ci(&bool_vars, pn) {
                type_parameters.insert(pn.to_string(), Value::String(b.to_string()));
            } else if let Some(&v) = num_vars.get(pn) {
                let is_len = p
                    .get("spec")
                    .and_then(Value::as_str)
                    .unwrap_or("length")
                    .eq_ignore_ascii_case("length");
                let vs = if (v - v.round()).abs() < 1e-6 {
                    format!("{}", v.round() as i64)
                } else {
                    format!("{:.2}", v)
                };
                let disp = if is_len { format!("{} mm", vs) } else { vs };
                type_parameters.insert(pn.to_string(), Value::String(disp));
            } else if let Some(s) = str_vars.get(pn) {
                type_parameters.insert(pn.to_string(), Value::String(s.clone()));
            } else if let Some(def) = p.get("default") {
                type_parameters.insert(pn.to_string(), Value::String(format_param_display(def)));
            }
        }
    }
    for (dim_k, p_k) in [
        ("width_mm", "Width"),
        ("depth_mm", "Depth"),
        ("height_mm", "Height"),
    ] {
        if let Some(v) = find_var_ci(&num_vars, p_k) {
            dimensions.insert(dim_k.into(), json!((v * 10.0).round() / 10.0));
        }
    }
    if let Some(sill) = el.get("sill_height").and_then(Value::as_f64) {
        dimensions.insert("sill_mm".into(), json!((sill * scale * 10.0).round() / 10.0));
    }

    // Compute exact world-space frame (face-hosted vs wall-opening vs level-hosted)
    let world_frame = compute_family_world_frame(el, ctx, host_wall, scale, lvl_z, mirrored)?;

    let type_hint = el
        .get("type_ref")
        .and_then(Value::as_str)
        .or_else(|| el.get("type_name").and_then(Value::as_str))
        .unwrap_or("");

    build_fdef_parts_recursive(
        fdef,
        &num_vars,
        &str_vars,
        type_hint,
        &world_frame,
        ctx,
        fallback_rgba,
        &mut parts,
        Some(&mut nested_children),
        Some(&mut connectors),
        0,
    );

    // Transform native 2D Plan symbols (preferring instance-evaluated `parametric.symbols_2d`,
    // falling back to static top-level `symbols_2d` for Tier 3 baked families)
    let plan_z_m = r4_v03((lvl_z.max(world_frame.origin[2]) + 25.0) * 0.001);
    symbols_2d_world.extend(compile_symbols_2d_world(
        fdef,
        &num_vars,
        &bool_vars,
        &world_frame,
        scale,
        plan_z_m,
    ));

    Some(V03FamilyDetails {
        parts,
        symbols_2d_world,
        nested_children,
        connectors,
        dimensions,
        family_tier,
        family_category,
        hosting,
        resolve_meta,
        type_parameters,
    })
}

/// Build rich IR v0.3 geometry parts for a `family_instance` / `door` / `window`.
pub fn build_family_instance_v03_parts(
    el: &Value,
    ctx: &IrV03Context,
    scale: f64,
    lvl_z: f64,
    fallback_rgba: [f32; 4],
) -> Vec<(RawMesh, u32, [f32; 4])> {
    compile_family_instance_v03_details(el, ctx, scale, lvl_z, fallback_rgba)
        .map(|d| d.parts)
        .unwrap_or_default()
}

fn compute_family_world_frame(
    el: &Value,
    ctx: &IrV03Context,
    host_wall: Option<&HostWallInfo>,
    scale: f64,
    lvl_z: f64,
    mirrored: bool,
) -> Option<InstanceFrame> {
    if let (Some(wall), Some(hf)) = (host_wall, el.get("host_face")) {
        let face_str = hf
            .get("face")
            .and_then(Value::as_str)
            .unwrap_or("exterior")
            .to_lowercase();
        let is_ext = face_str != "interior";
        let out_n = if is_ext {
            wall.left_normal_xy
        } else {
            [-wall.left_normal_xy[0], -wall.left_normal_xy[1]]
        };
        let half_t = wall.thickness_mm * 0.5;
        let origin = if let Some(uv) = hf.get("uv").and_then(Value::as_array) {
            let u = uv.first().and_then(Value::as_f64).unwrap_or(0.0) * scale;
            let v = uv.get(1).and_then(Value::as_f64).unwrap_or(0.0) * scale;
            [
                wall.p0[0] + wall.dir_xy[0] * u + out_n[0] * half_t,
                wall.p0[1] + wall.dir_xy[1] * u + out_n[1] * half_t,
                wall.p0[2] + v,
            ]
        } else if let Some(loc) = el.get("location").and_then(|p| parse_pt3(p, scale)) {
            [
                loc[0] + out_n[0] * half_t,
                loc[1] + out_n[1] * half_t,
                if loc[2].abs() < 1e-3 { lvl_z } else { loc[2] },
            ]
        } else {
            wall.p0
        };
        let ax = if is_ext {
            [-wall.dir_xy[0], -wall.dir_xy[1], 0.0]
        } else {
            [wall.dir_xy[0], wall.dir_xy[1], 0.0]
        };
        Some(InstanceFrame {
            origin,
            ax,
            ay: [0.0, 0.0, 1.0],
            az: [out_n[0], out_n[1], 0.0],
        })
    } else if let Some(wall) = host_wall {
        let loc = el.get("location").and_then(|p| parse_pt3(p, scale))?;
        let el_level_z = el
            .get("level")
            .and_then(Value::as_str)
            .and_then(|l| ctx.level_z.get(&l.to_lowercase()).copied())
            .unwrap_or(wall.level_z);
        let sill_from_base = el
            .get("sill_height")
            .and_then(Value::as_f64)
            .map(|v| el_level_z + v * scale - wall.p0[2])
            .unwrap_or_else(|| (loc[2] - wall.p0[2]).max(0.0));
        let origin = [loc[0], loc[1], wall.p0[2] + sill_from_base];
        let (dir_xy, left_n) = if let Some(arc) = wall.arc {
            let t = arc.parameter_for_point([loc[0], loc[1]]);
            let tang = arc.tangent_at_t(t);
            (tang, [-tang[1], tang[0]])
        } else {
            (wall.dir_xy, wall.left_normal_xy)
        };
        // `hand` and `facing` say which way the hinge side and the swing go, as Revit flips the placed door.
        let against = |key: &str, axis: [f64; 2]| {
            el.get(key)
                .and_then(|v| parse_pt3(v, 1.0))
                .map(|v| v[0] * axis[0] + v[1] * axis[1])
                .filter(|d| d.abs() > 1e-6)
                .map(|d| d < 0.0)
        };
        let sx = if against("hand", dir_xy).unwrap_or(mirrored) { -1.0 } else { 1.0 };
        let sy = if against("facing", left_n).unwrap_or(false) { -1.0 } else { 1.0 };
        Some(InstanceFrame {
            origin,
            ax: [dir_xy[0] * sx, dir_xy[1] * sx, 0.0],
            ay: [left_n[0] * sy, left_n[1] * sy, 0.0],
            az: [0.0, 0.0, 1.0],
        })
    } else {
        let loc = el.get("location").and_then(|p| parse_pt3(p, scale))?;
        let z0 = if loc[2].abs() < 1e-3 && lvl_z.abs() > 1e-3 {
            lvl_z
        } else {
            loc[2]
        };
        let rot = el
            .get("rotation_deg")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        Some(InstanceFrame::from_pos_rot([loc[0], loc[1], z0], rot, mirrored))
    }
}

/// Cache of local-space merged solid meshes keyed by `(family_key, type_hint, host_wall_thick_0_1mm)`.
pub type FamilyLocalMeshCache = HashMap<(String, String, Option<i64>), Option<RawMesh>>;

fn merge_solid_parts(parts: Vec<(RawMesh, u32, [f32; 4])>) -> Option<RawMesh> {
    let mut total_v = 0usize;
    let mut total_t = 0usize;
    for ((vs, ts), role, _) in &parts {
        if *role == ROLE_SOLID {
            total_v += vs.len();
            total_t += ts.len();
        }
    }
    if total_v < 3 || total_t == 0 {
        return None;
    }
    let mut verts = Vec::with_capacity(total_v);
    let mut tris = Vec::with_capacity(total_t);
    for ((vs, ts), role, _) in parts {
        if role != ROLE_SOLID || vs.len() < 3 || ts.is_empty() {
            continue;
        }
        let base = verts.len() as u32;
        verts.extend(vs);
        for [a, b, c] in ts {
            tris.push([base + a, base + b, base + c]);
        }
    }
    if verts.len() >= 3 && !tris.is_empty() {
        Some((verts, tris))
    } else {
        None
    }
}

fn instance_overrides_family_param(el: &Value, fdef: &Value) -> bool {
    let Some(el_params) = el.get("parameters").and_then(Value::as_object) else {
        return false;
    };
    if el_params.is_empty() {
        return false;
    }
    let Some(f_params) = fdef.get("parameters").and_then(Value::as_array) else {
        return false;
    };
    for fp in f_params {
        if let Some(name) = fp.get("name").and_then(Value::as_str) {
            if el_params.keys().any(|k| k.eq_ignore_ascii_case(name)) {
                return true;
            }
        }
    }
    false
}

/// Fast solid-only world-space `RawMesh` compiler for `family_instance` / `door` / `window`,
/// suitable for 3D clash detection on thousands of elements (omits cosmetic connectors & 2D symbols,
/// and reuses cached local meshes per `(family, type, wall_thickness)` when no instance overrides exist).
pub fn build_family_instance_v03_solid_mesh(
    el: &Value,
    ctx: &IrV03Context,
    scale: f64,
    lvl_z: f64,
    local_cache: &mut FamilyLocalMeshCache,
) -> Option<RawMesh> {
    let fdef = lookup_fdef(&ctx.family_defs, el)?;

    // Adaptive component family
    if let Some(apts_raw) = el.get("adaptive_points").and_then(Value::as_array) {
        let apts: Vec<[f64; 3]> = apts_raw
            .iter()
            .filter_map(|p| parse_pt3(p, scale))
            .collect();
        if apts.len() >= 3 {
            let thick = fdef
                .get("adaptive")
                .and_then(|a| a.get("forms"))
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|f| f.get("distance"))
                .and_then(Value::as_f64)
                .filter(|d| d.abs() > 5.0)
                .map(f64::abs)
                .unwrap_or(36.0);
            return build_adaptive_quad_slab(&apts, thick);
        }
    }

    let host_wall = el
        .get("host_sync_key")
        .and_then(Value::as_str)
        .and_then(|k| ctx.host_walls.get(&k.trim().to_lowercase()));
    let mirrored = el.get("mirrored").and_then(Value::as_bool).unwrap_or(false);
    let world_frame = compute_family_world_frame(el, ctx, host_wall, scale, lvl_z, mirrored)?;

    let type_hint = el
        .get("type_ref")
        .and_then(Value::as_str)
        .or_else(|| el.get("type_name").and_then(Value::as_str))
        .unwrap_or("");
    let fallback_rgba = [0.8, 0.8, 0.8, 1.0];

    if !instance_overrides_family_param(el, fdef) {
        let fkey = fdef
            .get("key")
            .or_else(|| fdef.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let wall_bucket = host_wall.map(|w| (w.thickness_mm * 10.0).round() as i64);
        let cache_key = (fkey, type_hint.trim().to_lowercase(), wall_bucket);
        let local_mesh = local_cache
            .entry(cache_key)
            .or_insert_with(|| {
                let (num_vars, str_vars, _) =
                    build_param_env(fdef, el, host_wall.map(|w| w.thickness_mm));
                let mut parts = Vec::new();
                build_fdef_parts_recursive(
                    fdef,
                    &num_vars,
                    &str_vars,
                    type_hint,
                    &InstanceFrame::identity(),
                    ctx,
                    fallback_rgba,
                    &mut parts,
                    None,
                    None,
                    0,
                );
                merge_solid_parts(parts)
            })
            .clone()?;
        return Some(world_frame.transform_mesh(local_mesh));
    }

    let (num_vars, str_vars, _) = build_param_env(fdef, el, host_wall.map(|w| w.thickness_mm));
    let mut parts = Vec::new();
    build_fdef_parts_recursive(
        fdef,
        &num_vars,
        &str_vars,
        type_hint,
        &world_frame,
        ctx,
        fallback_rgba,
        &mut parts,
        None,
        None,
        0,
    );
    merge_solid_parts(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn aabb_void_cut_produces_exact_four_sash_rails() {
        let sash = [0.0, 500.0, -20.0, 20.0, 50.0, 1450.0];
        let void_cut = [40.0, 460.0, -30.0, 30.0, 90.0, 1410.0];
        let pieces = subtract_aabb_3d(sash, void_cut);
        assert_eq!(pieces.len(), 4); // left stile, right stile, bottom rail, top rail
    }

    #[test]
    fn formula_evaluator_handles_min_and_visible_conditions() {
        let mut vars = HashMap::new();
        vars.insert("Width".to_string(), 1600.0);
        vars.insert("Frame Depth".to_string(), 120.0);
        vars.insert("Wall Thickness".to_string(), 300.0);

        let v = eval_formula_val(
            Some(&json!("-min(Frame Depth, Wall Thickness) / 2")),
            &vars,
        );
        assert_eq!(v, Some(-60.0));
        assert!(eval_visible_cond(Some(&json!("Width > 1200")), &vars));
        assert!(!eval_visible_cond(Some(&json!("Width <= 1200")), &vars));
    }

    #[test]
    fn v03_context_cuts_wall_openings_and_builds_nested_face_adaptive_and_connectors() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "materials": [
                { "name": "Oak", "color_rgb": [180, 130, 80] },
                { "name": "Steel", "color_rgb": [190, 198, 206] },
                { "name": "Canopy Glass", "color_rgb": [120, 190, 235], "transparency": 60 }
            ],
            "system_types": [
                { "kind": "wall", "name": "Ext 300", "thickness_mm": 300.0, "layers": [{ "material": "Oak", "thickness_mm": 300.0 }] }
            ],
            "family_definitions": [
                {
                    "key": "f/handle",
                    "name": "Handle",
                    "category": "OST_GenericModel",
                    "parameters": [{ "name": "Handle Length", "default": { "value": 180.0, "unit": "mm" } }],
                    "parametric": {
                        "forms": [{
                            "id": "h0", "kind": "box_extrusion", "material": "Steel",
                            "x0": "-Handle Length / 2", "x1": "Handle Length / 2", "y0": "0", "y1": "45", "z0": "0", "z1": "24"
                        }]
                    }
                },
                {
                    "key": "f/cabinet",
                    "name": "Cabinet",
                    "category": "OST_Casework",
                    "parameters": [
                        { "name": "Width", "default": { "value": 1000.0, "unit": "mm" } },
                        { "name": "Depth", "default": { "value": 600.0, "unit": "mm" } },
                        { "name": "Height", "default": { "value": 850.0, "unit": "mm" } }
                    ],
                    "parametric": {
                        "forms": [{
                            "id": "c0", "kind": "box_extrusion", "material": "Oak",
                            "x0": "-Width / 2", "x1": "Width / 2", "y0": "-Depth / 2", "y1": "Depth / 2", "z0": "0", "z1": "Height"
                        }]
                    },
                    "nested_instances": [{
                        "id": "ni1", "family_ref": "f/handle", "x": "0", "y": "Depth / 2", "z": "Height - 140",
                        "params": { "Handle Length": "Width / 4" }
                    }]
                },
                {
                    "key": "f/sconce",
                    "name": "Sconce",
                    "category": "OST_LightingFixtures",
                    "hosting": "work_plane",
                    "parametric": {
                        "forms": [{ "id": "s0", "kind": "box_extrusion", "x0": "-120", "x1": "120", "y0": "-170", "y1": "170", "z0": "0", "z1": "120" }]
                    },
                    "connectors": [
                        { "name": "Power", "kind": "power", "at": [0.0, 0.0, 0.0], "direction": [0.0, 0.0, -1.0] },
                        { "name": "Drain", "kind": "pipe", "size": 25.0, "at": [0.0, 0.0, 120.0], "direction": [0.0, 0.0, 1.0] }
                    ]
                },
                {
                    "key": "f/canopy",
                    "name": "Canopy",
                    "category": "OST_GenericModel",
                    "hosting": "adaptive",
                    "adaptive": {
                        "forms": [{ "id": "cap", "kind": "patch", "material": "Canopy Glass" }]
                    }
                },
                {
                    "key": "f/door",
                    "name": "Door",
                    "category": "OST_Doors",
                    "hosting": "wall_opening",
                    "parameters": [
                        { "name": "Width", "default": { "value": 900.0, "unit": "mm" } },
                        { "name": "Height", "default": { "value": 2100.0, "unit": "mm" } }
                    ],
                    "parametric": {
                        "forms": [{ "id": "d0", "kind": "box_extrusion", "x0": "-Width / 2", "x1": "Width / 2", "y0": "-20", "y1": "20", "z0": "0", "z1": "Height" }]
                    }
                }
            ],
            "elements": [
                { "sync_key": "w1", "kind": "wall", "type_name": "Ext 300", "height": 3000.0, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] } },
                { "sync_key": "d1", "kind": "family_instance", "family_ref": "f/door", "host_sync_key": "w1", "location": [1000.0, 0.0, 0.0], "sill_height": 0.0 },
                { "sync_key": "cab1", "kind": "family_instance", "family_ref": "f/cabinet", "location": [2500.0, 900.0, 0.0] },
                { "sync_key": "sc1", "kind": "family_instance", "family_ref": "f/sconce", "host_sync_key": "w1", "host_face": { "face": "exterior", "uv": [2000.0, 1900.0] }, "location": [2000.0, 0.0, 1900.0] },
                { "sync_key": "can1", "kind": "family_instance", "family_ref": "f/canopy", "adaptive_points": [[500.0, 150.0, 2600.0], [3500.0, 150.0, 2600.0], [3500.0, 1550.0, 2350.0], [500.0, 1550.0, 2350.0]] }
            ]
        });

        let lvl_z = HashMap::new();
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);
        assert_eq!(ctx.host_walls["w1"].thickness_mm, 300.0);
        assert_eq!(ctx.wall_openings["w1"].len(), 1);
        let wall_parts = build_wall_with_openings_meshes(&ctx.host_walls["w1"], &ctx.wall_openings["w1"]);
        assert_eq!(wall_parts.len(), 3); // left pier, right pier, lintel above door!

        let cab_parts = build_family_instance_v03_parts(&doc["elements"][2], &ctx, 1.0, 0.0, [0.7, 0.7, 0.7, 1.0]);
        assert_eq!(cab_parts.len(), 2); // oak cabinet + nested steel handle
        let handle_max_y = cab_parts[1].0 .0.iter().map(|v| v[1]).fold(f64::NEG_INFINITY, f64::max);
        assert!((handle_max_y - 1245.0).abs() < 1e-3); // 900 + 300 + 45 = 1245!

        let sconce_parts = build_family_instance_v03_parts(&doc["elements"][3], &ctx, 1.0, 0.0, [0.8, 0.8, 0.8, 1.0]);
        assert_eq!(sconce_parts.len(), 3); // housing + power connector + pipe connector
        assert_eq!(sconce_parts[1].1, ROLE_CONNECTOR);
        let max_y_housing = sconce_parts[0].0 .0.iter().map(|v| v[1]).fold(f64::NEG_INFINITY, f64::max);
        assert!((max_y_housing - 270.0).abs() < 1e-3); // wall exterior 150 + projection 120 = 270!

        let canopy_parts = build_family_instance_v03_parts(&doc["elements"][4], &ctx, 1.0, 0.0, [0.7, 0.7, 0.7, 1.0]);
        assert_eq!(canopy_parts.len(), 5); // 1 translucent glass slab + 4 corner anchor pins
        assert!(canopy_parts[0].2[3] < 0.5); // translucent glass!
    }

    #[test]
    fn arc108_sill_height_measured_from_level_not_wall_base_offset() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "f/door",
                "name": "Door",
                "category": "OST_Doors",
                "hosting": "wall_opening",
                "parameters": [
                    { "name": "Width", "default": { "value": 900.0, "unit": "mm" } },
                    { "name": "Height", "default": { "value": 2100.0, "unit": "mm" } }
                ],
                "parametric": {
                    "forms": [{
                        "id": "d0", "kind": "box_extrusion",
                        "x0": "-Width / 2", "x1": "Width / 2",
                        "y0": "-50", "y1": "50",
                        "z0": "0", "z1": "Height"
                    }]
                }
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3000.0 },
                {
                    "sync_key": "w_neg",
                    "kind": "wall",
                    "level": "Level 1",
                    "base_offset": -650.0,
                    "height": 3650.0,
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, -650.0], "end": [5000.0, 0.0, -650.0] }
                },
                {
                    "sync_key": "d_l1",
                    "kind": "family_instance",
                    "family_ref": "f/door",
                    "level": "Level 1",
                    "host_sync_key": "w_neg",
                    "location": [2000.0, 0.0, 0.0],
                    "sill_height": 0.0
                },
                {
                    "sync_key": "w_l2",
                    "kind": "wall",
                    "level": "Level 2",
                    "base_offset": -300.0,
                    "height": 3300.0,
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0.0, 4000.0, 2700.0], "end": [5000.0, 4000.0, 2700.0] }
                },
                {
                    "sync_key": "d_l2_win",
                    "kind": "family_instance",
                    "family_ref": "f/door",
                    "level": "Level 2",
                    "host_sync_key": "w_l2",
                    "location": [2000.0, 4000.0, 3900.0],
                    "sill_height": 900.0
                }
            ]
        });

        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        lvl_z.insert("level 2".to_string(), 3000.0);
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);

        // Level 1 wall base_offset = -650, door sill_height = 0 -> opening z_min = 650 above wall base (world Z = 0)
        let op1 = &ctx.wall_openings["w_neg"][0];
        assert!((op1.z_min - 650.0).abs() < 1e-3, "opening z_min={}", op1.z_min);
        assert!((op1.z_max - 2750.0).abs() < 1e-3, "opening z_max={}", op1.z_max);

        // Door solid mesh bottom must sit at Level 1 (Z = 0), NOT at wall base (Z = -650)
        let door_parts = build_family_instance_v03_parts(&doc["elements"][3], &ctx, 1.0, 0.0, [0.7, 0.7, 0.7, 1.0]);
        let min_z = door_parts[0].0 .0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let max_z = door_parts[0].0 .0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_z - 0.0).abs() < 1e-3, "door min_z={}", min_z);
        assert!((max_z - 2100.0).abs() < 1e-3, "door max_z={}", max_z);

        // Level 2 (elev=3000) wall base_offset = -300 (wall.p0.z = 2700), sill_height = 900 -> world Z = 3900, z_min = 1200
        let op2 = &ctx.wall_openings["w_l2"][0];
        assert!((op2.z_min - 1200.0).abs() < 1e-3, "op2 z_min={}", op2.z_min);
        let win_parts = build_family_instance_v03_parts(&doc["elements"][5], &ctx, 1.0, 3000.0, [0.7, 0.7, 0.7, 1.0]);
        let w_min_z = win_parts[0].0 .0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        assert!((w_min_z - 3900.0).abs() < 1e-3, "win min_z={}", w_min_z);

        // Without sill_height, preserve location.z - wall.p0[2]
        let mut door_no_sill = doc["elements"][3].clone();
        door_no_sill.as_object_mut().unwrap().remove("sill_height");
        door_no_sill["location"] = json!([2000.0, 0.0, 150.0]);
        let ns_parts = build_family_instance_v03_parts(&door_no_sill, &ctx, 1.0, 0.0, [0.7, 0.7, 0.7, 1.0]);
        let ns_min_z = ns_parts[0].0 .0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        assert!((ns_min_z - 150.0).abs() < 1e-3, "no-sill min_z={}", ns_min_z);
    }

    #[test]
    fn arc110_top_level_takes_priority_over_stale_height_for_walls_openings_and_columns() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "f/door",
                "name": "Door",
                "category": "OST_Doors",
                "hosting": "wall_opening",
                "parameters": [
                    { "name": "Width", "default": { "value": 900.0, "unit": "mm" } },
                    { "name": "Height", "default": { "value": 2100.0, "unit": "mm" } }
                ],
                "parametric": {
                    "forms": [{
                        "id": "d0", "kind": "box_extrusion",
                        "x0": "-Width / 2", "x1": "Width / 2",
                        "y0": "-50", "y1": "50",
                        "z0": "0", "z1": "Height"
                    }]
                }
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3800.0 },
                // Wall WITH opening, stale height=3000, top_level=Level 2, base_offset=-200, top_offset=-300 -> Z=[-200, 3500]
                {
                    "sync_key": "w_open",
                    "kind": "wall",
                    "level": "Level 1",
                    "top_level": "Level 2",
                    "base_offset": -200.0,
                    "top_offset": -300.0,
                    "height": 3000.0,
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, -200.0], "end": [5000.0, 0.0, -200.0] }
                },
                {
                    "sync_key": "d_in_w",
                    "kind": "family_instance",
                    "family_ref": "f/door",
                    "level": "Level 1",
                    "host_sync_key": "w_open",
                    "location": [2000.0, 0.0, 0.0],
                    "sill_height": 0.0
                },
                // Wall WITHOUT opening, same levels/offsets
                {
                    "sync_key": "w_plain",
                    "kind": "wall",
                    "level": "Level 1",
                    "top_level": "Level 2",
                    "base_offset": -200.0,
                    "top_offset": -300.0,
                    "height": 3000.0,
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0.0, 4000.0, -200.0], "end": [5000.0, 4000.0, -200.0] }
                },
                // Column with top_level=Level 2, base_point.z=-150, top_offset=-250, stale height=3000 -> Z=[-150, 3550]
                {
                    "sync_key": "col_1",
                    "kind": "column",
                    "level": "Level 1",
                    "top_level": "Level 2",
                    "top_offset": -250.0,
                    "height": 3000.0,
                    "base_point": [2500.0, 2000.0, -150.0]
                }
            ]
        });

        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        lvl_z.insert("level 2".to_string(), 3800.0);
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);

        // 1. HostWallInfo for wall with opening must have height 3700, not stale 3000
        assert!(
            (ctx.host_walls["w_open"].height_mm - 3700.0).abs() < 1e-3,
            "w_open height_mm={}",
            ctx.host_walls["w_open"].height_mm
        );

        let z_bounds = |el: &Value| -> (f64, f64) {
            let built = crate::bpv1::build_element_meshes(0, el, 1.0, &lvl_z, &HashMap::new(), &ctx, None)
                .expect("element must build");
            let mut mn = f64::INFINITY;
            let mut mx = f64::NEG_INFINITY;
            for ((vs, _), _, _) in built.parts {
                for v in vs {
                    mn = mn.min(v[2]);
                    mx = mx.max(v[2]);
                }
            }
            (mn, mx)
        };

        let (wo_min, wo_max) = z_bounds(&doc["elements"][2]);
        assert!((wo_min - (-200.0)).abs() < 1e-3 && (wo_max - 3500.0).abs() < 1e-3, "w_open Z=[{wo_min}, {wo_max}]");

        let (wp_min, wp_max) = z_bounds(&doc["elements"][4]);
        assert!((wp_min - (-200.0)).abs() < 1e-3 && (wp_max - 3500.0).abs() < 1e-3, "w_plain Z=[{wp_min}, {wp_max}]");

        let (c_min, c_max) = z_bounds(&doc["elements"][5]);
        assert!((c_min - (-150.0)).abs() < 1e-3 && (c_max - 3550.0).abs() < 1e-3, "col_1 Z=[{c_min}, {c_max}]");

        // Legacy IR column without top_offset defaults to top_offset=0 -> Z=[0, 3800]
        let legacy_col = json!({
            "sync_key": "col_legacy",
            "kind": "column",
            "level": "Level 1",
            "top_level": "Level 2",
            "base_point": [1000.0, 2000.0, 0.0]
        });
        let (cl_min, cl_max) = z_bounds(&legacy_col);
        assert!((cl_min - 0.0).abs() < 1e-3 && (cl_max - 3800.0).abs() < 1e-3, "col_legacy Z=[{cl_min}, {cl_max}]");
    }

    #[test]
    fn arc123_v03_blend_lines_arcs_elliptical_arcs_and_unequal_segments() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [
                {
                    "key": "f/ellipse_blend",
                    "name": "EllipseBlend",
                    "category": "OST_GenericModel",
                    "parametric": {
                        "forms": [
                            {
                                "id": "b_ell",
                                "kind": "blend",
                                "plane": "xy",
                                "from": 0.0,
                                "to": 600.0,
                                "bottom_curves": [
                                    { "type": "elliptical_arc", "center": [0.0, 0.0], "rx": 200.0, "ry": 100.0, "start_deg": 0.0, "end_deg": 180.0 },
                                    { "type": "elliptical_arc", "center": [0.0, 0.0], "rx": 200.0, "ry": 100.0, "start_deg": 180.0, "end_deg": 360.0 }
                                ],
                                "top_curves": [
                                    { "type": "elliptical_arc", "center": [0.0, 0.0], "rx": 100.0, "ry": 50.0, "start_deg": 0.0, "end_deg": 180.0 },
                                    { "type": "elliptical_arc", "center": [0.0, 0.0], "rx": 100.0, "ry": 50.0, "start_deg": 180.0, "end_deg": 360.0 }
                                ]
                            }
                        ]
                    }
                },
                {
                    "key": "f/unequal_yz",
                    "name": "UnequalYZ",
                    "category": "OST_GenericModel",
                    "parametric": {
                        "forms": [
                            {
                                "id": "b_yz",
                                "kind": "blend",
                                "plane": "yz",
                                "from": 0.0,
                                "to": 500.0,
                                "bottom_curves": [
                                    { "type": "line", "start": [0.0, 0.0], "end": [200.0, 0.0] },
                                    { "type": "line", "start": [200.0, 0.0], "end": [200.0, 200.0] },
                                    { "type": "line", "start": [200.0, 200.0], "end": [0.0, 200.0] },
                                    { "type": "line", "start": [0.0, 200.0], "end": [0.0, 0.0] }
                                ],
                                "top_curves": [
                                    { "type": "line", "start": [50.0, 50.0], "end": [150.0, 50.0] },
                                    { "type": "line", "start": [150.0, 50.0], "end": [100.0, 150.0] },
                                    { "type": "line", "start": [100.0, 150.0], "end": [50.0, 50.0] }
                                ]
                            }
                        ]
                    }
                }
            ],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "inst/ell", "kind": "family_instance", "family_ref": "f/ellipse_blend", "level": "Level 1", "location": [0.0, 0.0, 0.0] },
                { "sync_key": "inst/yz", "kind": "family_instance", "family_ref": "f/unequal_yz", "level": "Level 1", "location": [0.0, 0.0, 0.0] }
            ]
        });

        let signed_vol = |m: &RawMesh| -> f64 {
            let mut vol6 = 0.0;
            for &[a, b, c] in &m.1 {
                let va = m.0[a as usize];
                let vb = m.0[b as usize];
                let vc = m.0[c as usize];
                vol6 += va[0] * (vb[1] * vc[2] - vb[2] * vc[1])
                    + va[1] * (vb[2] * vc[0] - vb[0] * vc[2])
                    + va[2] * (vb[0] * vc[1] - vb[1] * vc[0]);
            }
            vol6 / 6.0
        };

        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);

        let mut cache = FamilyLocalMeshCache::new();
        let ell_mesh = build_family_instance_v03_solid_mesh(&doc["elements"][1], &ctx, 1.0, 0.0, &mut cache)
            .expect("elliptical_arc blend must compile without fallback_mesh");
        let ell_vol = signed_vol(&ell_mesh);
        let exp_ell = 200.0 * std::f64::consts::PI * (200.0 * 100.0 + 100.0 * 50.0 + (200.0 * 100.0 * 100.0 * 50.0_f64).sqrt());
        assert!(
            (ell_vol - exp_ell).abs() / exp_ell < 0.015,
            "elliptical blend vol={ell_vol} expected={exp_ell}"
        );

        let yz_mesh = build_family_instance_v03_solid_mesh(&doc["elements"][2], &ctx, 1.0, 0.0, &mut cache)
            .expect("unequal YZ blend must compile without fallback_mesh");
        let yz_vol = signed_vol(&yz_mesh);
        assert!(yz_vol > 5_000_000.0 && yz_vol < 15_000_000.0, "yz_vol={yz_vol}");
        let max_x = yz_mesh.0.iter().map(|v| v[0]).fold(f64::NEG_INFINITY, f64::max);
        let min_x = yz_mesh.0.iter().map(|v| v[0]).fold(f64::INFINITY, f64::min);
        assert!((min_x - 0.0).abs() < 1e-3 && (max_x - 500.0).abs() < 1e-3, "YZ X bounds=[{min_x}, {max_x}]");
    }

    #[test]
    fn arc133_polygon_extrusion_cut_by_blend_void_checks_volume_closed_and_materials() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "materials": [
                { "name": "Concrete", "color_rgb": [160, 160, 165] },
                { "name": "Copper", "color_rgb": [200, 120, 60] }
            ],
            "family_definitions": [{
                "key": "f/cut_poly",
                "name": "CutPoly",
                "category": "OST_GenericModel",
                "parametric": {
                    "forms": [
                        {
                            "id": "poly_body",
                            "kind": "polygon_extrusion",
                            "plane": "xy",
                            "material": "Concrete",
                            "profile": [[0.0, 0.0], [1000.0, 0.0], [1000.0, 600.0], [600.0, 600.0], [600.0, 1000.0], [0.0, 1000.0]],
                            "from": 0.0,
                            "to": 1000.0
                        },
                        {
                            "id": "uncut_cap",
                            "kind": "box_extrusion",
                            "material": "Copper",
                            "x0": "200", "x1": "400", "y0": "150", "y1": "250", "z0": "400", "z1": "600"
                        },
                        {
                            "id": "blend_void",
                            "kind": "blend",
                            "is_void": true,
                            "cuts_form_ids": ["poly_body"],
                            "plane": "xy",
                            "from": 100.0,
                            "to": 900.0,
                            "bottom_profile": [[100.0, 100.0], [500.0, 100.0], [500.0, 300.0], [100.0, 300.0]],
                            "top_profile": [[200.0, 150.0], [400.0, 150.0], [400.0, 250.0], [200.0, 250.0]]
                        }
                    ]
                }
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "inst/1", "kind": "family_instance", "family_ref": "f/cut_poly", "level": "Level 1", "location": [0.0, 0.0, 0.0] }
            ]
        });

        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);
        let parts = build_family_instance_v03_parts(&doc["elements"][1], &ctx, 1.0, 0.0, [0.5, 0.5, 0.5, 1.0]);
        assert_eq!(parts.len(), 2, "separate bodies must stay separate with distinct materials");
        assert_ne!(parts[0].2, parts[1].2, "Concrete and Copper colors must stay distinct");
        assert!(crate::csg::mesh_is_closed(&parts[0].0), "cut polygon_extrusion must be closed");
        assert!(crate::csg::mesh_is_closed(&parts[1].0), "uncut cap must be closed");

        let exp_poly = 840_000_000.0 - (800.0 / 3.0) * 140_000.0;
        let exp_cap = 200.0 * 100.0 * 200.0;
        let v_poly = crate::csg::mesh_signed_volume(&parts[0].0);
        let v_cap = crate::csg::mesh_signed_volume(&parts[1].0);
        assert!(
            (v_poly - exp_poly).abs() / exp_poly < 1e-4,
            "v_poly={v_poly} exp={exp_poly}"
        );
        assert!(
            (v_cap - exp_cap).abs() / exp_cap < 1e-4,
            "v_cap={v_cap} exp={exp_cap} (not listed in cuts_form_ids)"
        );
    }

    #[test]
    fn arc135_wall_opening_cuts_wall_in_viewer_and_bpv1_by_exact_volume() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "wall/main",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200.0,
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [5000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "op/wall_1",
                    "kind": "opening",
                    "host_sync_key": "wall/main",
                    "boundary": [
                        { "type": "line", "start": [1500.0, 0.0, 900.0], "end": [3000.0, 0.0, 900.0] },
                        { "type": "line", "start": [3000.0, 0.0, 900.0], "end": [3000.0, 0.0, 2400.0] },
                        { "type": "line", "start": [3000.0, 0.0, 2400.0], "end": [1500.0, 0.0, 2400.0] },
                        { "type": "line", "start": [1500.0, 0.0, 2400.0], "end": [1500.0, 0.0, 900.0] }
                    ]
                }
            ]
        });

        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);
        assert_eq!(ctx.wall_openings["wall/main"].len(), 1);

        // Verify volume via build_element_meshes (used by bpv1 & Cockpit)
        let built = crate::bpv1::build_element_meshes(
            1,
            &doc["elements"][1],
            1.0,
            &lvl_z,
            &HashMap::new(),
            &ctx,
            None,
        )
        .expect("wall must build");
        assert_eq!(built.parts.len(), 4, "window-style opening cuts wall into 4 prisms");
        let total_vol: f64 = built
            .parts
            .iter()
            .map(|(m, _, _)| crate::csg::mesh_signed_volume(m))
            .sum();
        // Wall 5000x200x3000 = 3_000_000_000; opening 1500x200x1500 = 450_000_000; net = 2_550_000_000
        let expected = (5000.0 * 3000.0 - 1500.0 * 1500.0) * 200.0;
        assert!(
            (total_vol - expected).abs() / expected < 1e-6,
            "wall net volume={total_vol} expected={expected}"
        );

        // Verify viewer scene JSON does not emit a flat slab-opening ghost for the wall opening
        let scene = crate::scene::ir_to_viewer_scene(&doc, None, None, &crate::scene::SceneOptions::default());
        let op_el = scene["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["sync_key"] == "op/wall_1")
            .unwrap();
        assert_eq!(op_el["meshes"].as_array().map_or(0, Vec::len), 0);
    }

    #[test]
    fn arc213_parametric_symbols_2d_evaluates_per_instance_width() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "f/door_swing",
                "name": "Single Door",
                "category": "OST_Doors",
                "hosting": "wall_opening",
                "parameters": [
                    { "name": "Width", "spec": "length", "default": { "value": 900.0, "unit": "mm" } },
                    { "name": "Height", "spec": "length", "default": { "value": 2100.0, "unit": "mm" } }
                ],
                // Static symbols_2d pre-evaluated at default 900 mm width (should be superseded by parametric.symbols_2d)
                "symbols_2d": [
                    { "type": "line", "start": [-450.0, 0.0], "end": [-450.0, 900.0], "subcategory": "Swing" },
                    { "type": "arc", "center": [-450.0, 0.0], "radius": 900.0, "start_deg": 0.0, "end_deg": 90.0, "subcategory": "Swing" }
                ],
                "parametric": {
                    "forms": [{
                        "id": "leaf", "kind": "box_extrusion",
                        "x0": "-Width / 2", "x1": "Width / 2",
                        "y0": "-22", "y1": "22",
                        "z0": "0", "z1": "Height"
                    }],
                    "symbols_2d": [
                        { "type": "line", "x0": "-Width / 2", "y0": "0", "x1": "-Width / 2", "y1": "Width", "subcategory": "Swing" },
                        { "type": "arc", "cx": "-Width / 2", "cy": "0", "radius": "Width", "start_deg": 0.0, "end_deg": 90.0, "subcategory": "Swing" }
                    ]
                }
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                {
                    "sync_key": "wall/W1", "kind": "wall", "level": "L1", "height": 3000.0, "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "door/D1500", "kind": "family_instance", "level": "L1",
                    "family_ref": "f/door_swing", "host_sync_key": "wall/W1",
                    "location": [3000.0, 0.0, 0.0],
                    "parameters": { "Width": { "value": 1500.0, "unit": "mm" } }
                }
            ]
        });

        let scene = crate::scene::ir_to_viewer_scene(&doc, None, None, &crate::scene::SceneOptions::default());
        let door = scene["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["sync_key"] == "door/D1500")
            .unwrap();
        let syms = door["symbols_2d_world"].as_array().unwrap();
        assert_eq!(syms.len(), 2);

        // Leaf line: hinge at X = 3.0 - 0.75 = 2.25 m, leaf tip at Y = +1.50 m
        let line = &syms[0];
        assert_eq!(line["kind"], "line");
        let lpts = line["points"].as_array().unwrap();
        assert!((lpts[0][0].as_f64().unwrap() - 2.25).abs() < 1e-4);
        assert!((lpts[0][1].as_f64().unwrap() - 0.0).abs() < 1e-4);
        assert!((lpts[1][0].as_f64().unwrap() - 2.25).abs() < 1e-4);
        assert!((lpts[1][1].as_f64().unwrap() - 1.5).abs() < 1e-4);

        // Swing arc: 0 deg -> (2.25 + 1.5, 0) = (3.75, 0), 90 deg -> (2.25, 1.5)
        let arc = &syms[1];
        assert_eq!(arc["kind"], "arc");
        let apts = arc["points"].as_array().unwrap();
        assert_eq!(apts.len(), 19);
        assert!((apts[0][0].as_f64().unwrap() - 3.75).abs() < 1e-4);
        assert!((apts[0][1].as_f64().unwrap() - 0.0).abs() < 1e-4);
        assert!((apts[18][0].as_f64().unwrap() - 2.25).abs() < 1e-4);
        assert!((apts[18][1].as_f64().unwrap() - 1.5).abs() < 1e-4);
    }

    #[test]
    fn arc213_parametric_symbols_2d_circle_dot_and_conditional_visibility() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "f/fixture",
                "name": "Fixture",
                "category": "OST_LightingFixtures",
                "parameters": [
                    { "name": "Width", "spec": "length", "default": { "value": 800.0, "unit": "mm" } },
                    { "name": "Show Marker", "spec": "yesno", "default": true },
                    { "name": "Show Extra", "spec": "yesno", "default": false }
                ],
                "parametric": {
                    "forms": [{
                        "id": "body", "kind": "box_extrusion",
                        "x0": "-Width / 2", "x1": "Width / 2",
                        "y0": "-200", "y1": "200",
                        "z0": "0", "z1": "100"
                    }],
                    "symbols_2d": [
                        { "type": "circle", "cx": "0", "cy": "0", "radius": "Width / 2", "subcategory": "Plan" },
                        { "type": "dot", "x": "Width / 4", "y": "0", "radius": "25", "visible": "Show Marker", "subcategory": "Marker" },
                        { "type": "dot", "cx": "0", "cy": "0", "visible": "Width > 1000", "subcategory": "LargeOnly" },
                        { "type": "line", "x0": "-Width / 2", "y0": "0", "x1": "Width / 2", "y1": "0", "visible": "Show Extra", "subcategory": "Extra" },
                        { "type": "line", "x0": "0", "y0": "-100", "x1": "0", "y1": "100", "visible": "!Show Extra", "subcategory": "Compact" }
                    ]
                }
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                {
                    "sync_key": "fix/small", "kind": "family_instance", "level": "L1",
                    "family_ref": "f/fixture", "location": [1000.0, 2000.0, 0.0],
                    "parameters": { "Width": 800.0, "Show Marker": false }
                },
                {
                    "sync_key": "fix/large", "kind": "family_instance", "level": "L1",
                    "family_ref": "f/fixture", "location": [4000.0, 2000.0, 0.0],
                    "parameters": { "Width": 1200.0, "Show Marker": true, "Show Extra": true }
                }
            ]
        });

        let scene = crate::scene::ir_to_viewer_scene(&doc, None, None, &crate::scene::SceneOptions::default());
        let els = scene["elements"].as_array().unwrap();

        // Small instance (Width=800, Show Marker=false, Show Extra=false):
        // Expects: circle (r=400mm) + Compact line (!Show Extra == true).
        // Marker dot (Show Marker=false), LargeOnly dot (800>1000 false), Extra line (Show Extra=false) omitted!
        let small = els.iter().find(|e| e["sync_key"] == "fix/small").unwrap();
        let small_syms = small["symbols_2d_world"].as_array().unwrap();
        assert_eq!(small_syms.len(), 2, "small_syms={:?}", small_syms);
        assert_eq!(small_syms[0]["kind"], "circle");
        assert_eq!(small_syms[0]["points"].as_array().unwrap().len(), 37);
        // 0 deg point of circle at (1.0 + 0.4, 2.0) = (1.4, 2.0)
        assert!((small_syms[0]["points"][0][0].as_f64().unwrap() - 1.4).abs() < 1e-4);
        assert!((small_syms[0]["points"][0][1].as_f64().unwrap() - 2.0).abs() < 1e-4);
        assert_eq!(small_syms[1]["kind"], "line");
        assert_eq!(small_syms[1]["subcategory"], "Compact");

        // Large instance (Width=1200, Show Marker=true, Show Extra=true):
        // Expects: circle (r=600mm) + Marker dot (cx=4.3m, r=0.025m) + LargeOnly dot (default r=0.015m) + Extra line.
        // Compact line (!Show Extra == false) omitted!
        let large = els.iter().find(|e| e["sync_key"] == "fix/large").unwrap();
        let large_syms = large["symbols_2d_world"].as_array().unwrap();
        assert_eq!(large_syms.len(), 4, "large_syms={:?}", large_syms);
        assert_eq!(large_syms[0]["kind"], "circle");
        assert!((large_syms[0]["points"][0][0].as_f64().unwrap() - 4.6).abs() < 1e-4);
        assert_eq!(large_syms[1]["kind"], "dot");
        assert_eq!(large_syms[1]["subcategory"], "Marker");
        assert!((large_syms[1]["center_m"][0].as_f64().unwrap() - 4.3).abs() < 1e-4);
        assert!((large_syms[1]["radius_m"].as_f64().unwrap() - 0.025).abs() < 1e-4);
        assert_eq!(large_syms[2]["kind"], "dot");
        assert_eq!(large_syms[2]["subcategory"], "LargeOnly");
        assert!((large_syms[2]["radius_m"].as_f64().unwrap() - 0.015).abs() < 1e-4);
        assert_eq!(large_syms[3]["kind"], "line");
        assert_eq!(large_syms[3]["subcategory"], "Extra");
    }

    #[test]
    fn arc213_static_symbols_2d_fallback_works_when_parametric_absent() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "f/baked_basin",
                "name": "Baked Basin",
                "category": "OST_PlumbingFixtures",
                "baked": {
                    "Default": {
                        "mesh": {
                            "vertices": [
                                [-250.0, -200.0, 0.0], [250.0, -200.0, 0.0], [250.0, 200.0, 0.0], [-250.0, 200.0, 0.0],
                                [-250.0, -200.0, 150.0], [250.0, -200.0, 150.0], [250.0, 200.0, 150.0], [-250.0, 200.0, 150.0]
                            ],
                            "faces": [
                                [0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7],
                                [0, 1, 5], [0, 5, 4], [1, 2, 6], [1, 6, 5],
                                [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7]
                            ]
                        }
                    }
                },
                "symbols_2d": [
                    { "type": "line", "start": [-250.0, 0.0], "end": [250.0, 0.0], "subcategory": "Fixture" },
                    { "type": "circle", "center": [0.0, 0.0], "radius": 180.0, "subcategory": "Basin" },
                    { "type": "dot", "center": [0.0, -50.0], "radius": 20.0, "subcategory": "Drain" }
                ]
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                {
                    "sync_key": "plumb/B1", "kind": "family_instance", "level": "L1",
                    "family_ref": "f/baked_basin", "location": [2000.0, 1000.0, 0.0]
                }
            ]
        });

        let scene = crate::scene::ir_to_viewer_scene(&doc, None, None, &crate::scene::SceneOptions::default());
        assert_eq!(scene["v03"]["symbols_2d_count"], 3);
        let basin = scene["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["sync_key"] == "plumb/B1")
            .unwrap();
        let syms = basin["symbols_2d_world"].as_array().unwrap();
        assert_eq!(syms.len(), 3);
        assert_eq!(syms[0]["kind"], "line");
        assert_eq!(syms[1]["kind"], "circle");
        assert_eq!(syms[2]["kind"], "dot");
        assert!((syms[2]["center_m"][0].as_f64().unwrap() - 2.0).abs() < 1e-4);
        assert!((syms[2]["center_m"][1].as_f64().unwrap() - 0.95).abs() < 1e-4);
    }

    #[test]
    fn arc213_visible_handles_cyrillic_and_multibyte_without_panicking() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "f/cyr_door",
                "name": "Дверь",
                "category": "OST_Doors",
                "parameters": [
                    { "name": "Ширина", "spec": "length", "default": { "value": 900.0, "unit": "mm" } },
                    { "name": "Показать маркер", "spec": "yesno", "default": true }
                ],
                "parametric": {
                    "forms": [{
                        "id": "leaf", "kind": "box_extrusion",
                        "x0": "-Ширина / 2", "x1": "Ширина / 2",
                        "y0": "-20", "y1": "20",
                        "z0": "0", "z1": "2100"
                    }],
                    "symbols_2d": [
                        { "type": "dot", "x": "0", "y": "0", "radius": "20", "visible": "Показать маркер", "subcategory": "DirectTrue" },
                        { "type": "dot", "x": "100", "y": "0", "radius": "20", "visible": "!Показать маркер", "subcategory": "NegBang" },
                        { "type": "dot", "x": "200", "y": "0", "radius": "20", "visible": "not(Показать маркер)", "subcategory": "NegNot" },
                        { "type": "circle", "cx": "0", "cy": "0", "radius": "Ширина / 2", "visible": "Ширина > 1200", "subcategory": "WideCmp" },
                        { "type": "line", "x0": "-100", "y0": "0", "x1": "100", "y1": "0", "visible": "!Ширина > 1200", "subcategory": "NarrowCmp" }
                    ]
                }
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                {
                    "sync_key": "door/narrow", "kind": "family_instance", "level": "L1",
                    "family_ref": "f/cyr_door", "location": [1000.0, 0.0, 0.0],
                    "parameters": { "Ширина": 900.0, "Показать маркер": true }
                },
                {
                    "sync_key": "door/wide", "kind": "family_instance", "level": "L1",
                    "family_ref": "f/cyr_door", "location": [4000.0, 0.0, 0.0],
                    "parameters": { "Ширина": 1500.0, "Показать маркер": false }
                }
            ]
        });

        let scene = crate::scene::ir_to_viewer_scene(&doc, None, None, &crate::scene::SceneOptions::default());
        let els = scene["elements"].as_array().unwrap();

        // Narrow (Ширина=900, Показать маркер=true): DirectTrue + NarrowCmp
        let narrow = els.iter().find(|e| e["sync_key"] == "door/narrow").unwrap();
        let narrow_subs: Vec<&str> = narrow["symbols_2d_world"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["subcategory"].as_str().unwrap())
            .collect();
        assert_eq!(narrow_subs, vec!["DirectTrue", "NarrowCmp"]);

        // Wide (Ширина=1500, Показать маркер=false): NegBang + NegNot + WideCmp
        let wide = els.iter().find(|e| e["sync_key"] == "door/wide").unwrap();
        let wide_subs: Vec<&str> = wide["symbols_2d_world"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["subcategory"].as_str().unwrap())
            .collect();
        assert_eq!(wide_subs, vec!["NegBang", "NegNot", "WideCmp"]);

        // Direct unit tests on short / multibyte / emoji UTF-8 strings never panic
        let nums = HashMap::new();
        let bools = HashMap::new();
        for s in ["А", "Да", "Нет", "Ок", "Показать маркер", "not(А)", "!Да", "🔥"] {
            let _ = eval_symbol_visible(Some(&json!(s)), &nums, &bools);
        }
    }
}
