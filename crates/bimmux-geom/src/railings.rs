//! Typed railing geometry builder and stair/ramp railing path follower (Scene/BIM IR v0.3).
//!
//! Evaluates structured `system_types[kind == "railing"].railing` specifications (rails, posts,
//! balusters, infill panel, transitions, and per-part edits) into watertight, outward-oriented
//! 3D meshes matching BIMCraft's railing solids. Railings without a typed specification fall
//! back to the legacy default builder in `primitives::build_railing_mesh`.

use crate::primitives::{
    build_railing_mesh, extract_curve_loop_xy, extruded_polygon_prism_with_holes, fit_arc_2d,
    merge_raw_meshes, parse_curve_endpoints, parse_pt3, positive_f64,
    resolve_constrained_height_mm, HostFlightSegment, RawMesh,
};
use crate::v03::IrV03Context;
use bimmux_ir::defaults::geometry_defaults;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Default BIMCraft inset from stair/ramp edge to railing centerline (`RAILING_INSET`), mm.
pub const DEFAULT_RAILING_EDGE_INSET_MM: f64 = 50.0;
const MAX_BALUSTERS: f64 = 2000.0;
const MAX_SAMPLES: usize = 4000;
const FINE_MM: f64 = 20.0;
const JUMP_MM: f64 = 0.5;
const CORNER_DEG: f64 = 30.0;
const RAIL_STRAY_MM: f64 = 0.5;
const RAIL_ARC_STEP_RAD: f64 = 0.15;
const CIRCLE_SIDES: usize = 24;
const NEAR_RUN_MM: f64 = 1.0;
const NEAR_PAD_MM: f64 = 60.0;
pub const DEFAULT_TOP_RAIL_NAME: &str = "Top Rail";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PartShape {
    #[default]
    Rectangle,
    Circle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PostKind {
    #[default]
    Post,
    Baluster,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Placing {
    #[default]
    Spread,
    Start,
    Centre,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RailingTransition {
    #[default]
    #[serde(alias = "slope")]
    Continuous,
    Gooseneck,
    Separate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RailingPartKind {
    #[default]
    Rail,
    Post,
    Baluster,
    Panel,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RailSpec {
    pub name: String,
    pub shape: PartShape,
    pub width_mm: f64,
    pub depth_mm: f64,
    pub height_mm: f64,
    pub offset_mm: f64,
    pub bend_mm: f64,
    pub corner_mm: f64,
    pub extend_start_mm: f64,
    pub extend_end_mm: f64,
    pub material: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PostSpec {
    pub name: String,
    pub kind: PostKind,
    pub shape: PartShape,
    pub width_mm: f64,
    pub depth_mm: f64,
    pub spacing_mm: f64,
    pub steps: u32,
    pub skip_ends: bool,
    pub skip_landings: bool,
    pub flight_ends: bool,
    pub justify: Placing,
    pub shift_mm: f64,
    pub single: bool,
    pub bottom_rail: Option<String>,
    pub bottom_offset_mm: f64,
    pub top_rail: Option<String>,
    pub top_offset_mm: f64,
    pub offset_mm: f64,
    pub material: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelSpec {
    pub thickness_mm: f64,
    pub offset_mm: f64,
    pub bottom_mm: f64,
    pub top_rail: Option<String>,
    pub top_gap_mm: f64,
    pub side_gap_mm: f64,
    pub material: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RailingTypeSpec {
    pub height_mm: f64,
    pub spacing_mm: f64,
    pub edge_inset_mm: f64,
    pub transition: RailingTransition,
    pub extra_mm: f64,
    pub extension_mm: f64,
    pub rails: Vec<RailSpec>,
    pub posts: Vec<PostSpec>,
    pub panel: Option<PanelSpec>,
}

impl Default for RailingTypeSpec {
    fn default() -> Self {
        Self {
            height_mm: 1000.0,
            spacing_mm: 0.0,
            edge_inset_mm: DEFAULT_RAILING_EDGE_INSET_MM,
            transition: RailingTransition::Continuous,
            extra_mm: 200.0,
            extension_mm: 50.0,
            rails: Vec::new(),
            posts: Vec::new(),
            panel: None,
        }
    }
}

impl RailingTypeSpec {
    /// Resolved height: highest rail's top, or `height_mm` when no rails are present.
    pub fn effective_height_mm(&self) -> f64 {
        self.rails
            .iter()
            .map(|r| r.height_mm)
            .reduce(f64::max)
            .unwrap_or(self.height_mm)
    }

    /// Representative thickness for legacy IR `thickness_mm`: widest rail, else widest post/panel, else 50 mm.
    pub fn representative_thickness_mm(&self) -> f64 {
        let (rails, posts, panel) = self.stack();
        rails
            .iter()
            .map(|r| r.width_mm)
            .reduce(f64::max)
            .or_else(|| posts.iter().map(|p| p.width_mm).reduce(f64::max))
            .or_else(|| panel.as_ref().map(|p| p.thickness_mm))
            .filter(|v| v.is_finite() && *v > 1.0)
            .unwrap_or(50.0)
    }

    /// Expand a legacy (`rails`/`posts`/`panel` all empty) spec into the canonical 50 mm square
    /// top rail + 20 mm balusters spaced at `spacing_mm`, matching BIMCraft `railings::stack`.
    pub fn stack(&self) -> (Vec<RailSpec>, Vec<PostSpec>, Option<PanelSpec>) {
        if !self.rails.is_empty() || !self.posts.is_empty() || self.panel.is_some() {
            return (self.rails.clone(), self.posts.clone(), self.panel.clone());
        }
        let rail = RailSpec {
            name: DEFAULT_TOP_RAIL_NAME.to_string(),
            shape: PartShape::Rectangle,
            width_mm: 50.0,
            depth_mm: 50.0,
            height_mm: self.height_mm,
            ..RailSpec::default()
        };
        let baluster = (self.spacing_mm > 0.0).then(|| PostSpec {
            name: "Baluster".to_string(),
            kind: PostKind::Baluster,
            shape: PartShape::Rectangle,
            width_mm: 20.0,
            depth_mm: 20.0,
            spacing_mm: self.spacing_mm,
            top_rail: Some(DEFAULT_TOP_RAIL_NAME.to_string()),
            ..PostSpec::default()
        });
        (vec![rail], baluster.into_iter().collect(), None)
    }

    /// Parse a `RailingTypeSpec` from an IR `railing_type_spec` JSON object.
    pub fn from_ir_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let height_mm = obj
            .get("height_mm")
            .or_else(|| obj.get("height"))
            .and_then(Value::as_f64)
            .filter(|h| h.is_finite() && *h > 0.0)
            .unwrap_or(0.0);
        let spacing_mm = obj
            .get("spacing_mm")
            .or_else(|| obj.get("spacing"))
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && *s >= 0.0)
            .unwrap_or(0.0);
        let edge_inset_mm = obj
            .get("edge_inset_mm")
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && *s >= 0.0)
            .unwrap_or(DEFAULT_RAILING_EDGE_INSET_MM);
        let transition = match obj
            .get("transition")
            .and_then(Value::as_str)
            .unwrap_or("continuous")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "gooseneck" => RailingTransition::Gooseneck,
            "separate" => RailingTransition::Separate,
            _ => RailingTransition::Continuous,
        };
        let extra_mm = obj
            .get("extra_mm")
            .or_else(|| obj.get("extra"))
            .and_then(Value::as_f64)
            .filter(|x| x.is_finite() && *x >= 0.0)
            .unwrap_or(200.0);
        let extension_mm = obj
            .get("extension_mm")
            .or_else(|| obj.get("extension"))
            .and_then(Value::as_f64)
            .filter(|x| x.is_finite() && *x >= 0.0)
            .unwrap_or(50.0);

        let mut rails = Vec::new();
        if let Some(arr) = obj.get("rails").and_then(Value::as_array) {
            for rv in arr {
                let Some(ro) = rv.as_object() else { continue };
                let width_mm = ro
                    .get("width_mm")
                    .or_else(|| ro.get("width"))
                    .and_then(Value::as_f64)
                    .filter(|w| w.is_finite() && *w > 0.0);
                let h = ro
                    .get("height_mm")
                    .or_else(|| ro.get("height"))
                    .and_then(Value::as_f64)
                    .filter(|h| h.is_finite() && *h > 0.0);
                let (Some(width_mm), Some(h)) = (width_mm, h) else { continue };
                let shape = parse_shape(ro.get("shape").and_then(Value::as_str));
                let depth_mm = ro
                    .get("depth_mm")
                    .or_else(|| ro.get("depth"))
                    .and_then(Value::as_f64)
                    .filter(|d| d.is_finite() && *d >= 0.0)
                    .unwrap_or(0.0);
                rails.push(RailSpec {
                    name: ro
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(DEFAULT_TOP_RAIL_NAME)
                        .to_string(),
                    shape,
                    width_mm,
                    depth_mm,
                    height_mm: h,
                    offset_mm: num_f64(ro.get("offset_mm").or_else(|| ro.get("offset")), 0.0),
                    bend_mm: num_f64(ro.get("bend_mm").or_else(|| ro.get("bend")), 0.0).max(0.0),
                    corner_mm: num_f64(ro.get("corner_mm").or_else(|| ro.get("corner")), 0.0)
                        .max(0.0),
                    extend_start_mm: num_f64(
                        ro.get("extend_start_mm").or_else(|| ro.get("extend_start")),
                        0.0,
                    )
                    .max(0.0),
                    extend_end_mm: num_f64(
                        ro.get("extend_end_mm").or_else(|| ro.get("extend_end")),
                        0.0,
                    )
                    .max(0.0),
                    material: ro
                        .get("material")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }

        let mut posts = Vec::new();
        if let Some(arr) = obj.get("posts").and_then(Value::as_array) {
            for pv in arr {
                let Some(po) = pv.as_object() else { continue };
                let Some(width_mm) = po
                    .get("width_mm")
                    .or_else(|| po.get("width"))
                    .and_then(Value::as_f64)
                    .filter(|w| w.is_finite() && *w > 0.0)
                else {
                    continue;
                };
                let kind = match po
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("post")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "baluster" => PostKind::Baluster,
                    _ => PostKind::Post,
                };
                let shape = parse_shape(po.get("shape").and_then(Value::as_str));
                let justify = match po
                    .get("justify")
                    .and_then(Value::as_str)
                    .unwrap_or("spread")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "start" => Placing::Start,
                    "centre" | "center" => Placing::Centre,
                    "end" => Placing::End,
                    _ => Placing::Spread,
                };
                posts.push(PostSpec {
                    name: po.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    kind,
                    shape,
                    width_mm,
                    depth_mm: num_f64(po.get("depth_mm").or_else(|| po.get("depth")), 0.0).max(0.0),
                    spacing_mm: num_f64(po.get("spacing_mm").or_else(|| po.get("spacing")), 0.0)
                        .max(0.0),
                    steps: po.get("steps").and_then(Value::as_u64).unwrap_or(0) as u32,
                    skip_ends: po.get("skip_ends").and_then(Value::as_bool).unwrap_or(false),
                    skip_landings: po
                        .get("skip_landings")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    flight_ends: po
                        .get("flight_ends")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    justify,
                    shift_mm: num_f64(po.get("shift_mm").or_else(|| po.get("shift")), 0.0),
                    single: po.get("single").and_then(Value::as_bool).unwrap_or(false),
                    bottom_rail: po
                        .get("bottom_rail")
                        .or_else(|| po.get("bottom"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    bottom_offset_mm: num_f64(
                        po.get("bottom_offset_mm").or_else(|| po.get("bottom_offset")),
                        0.0,
                    ),
                    top_rail: po
                        .get("top_rail")
                        .or_else(|| po.get("top"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    top_offset_mm: num_f64(
                        po.get("top_offset_mm").or_else(|| po.get("top_offset")),
                        0.0,
                    ),
                    offset_mm: num_f64(po.get("offset_mm").or_else(|| po.get("offset")), 0.0),
                    material: po
                        .get("material")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }

        let panel = obj.get("panel").and_then(Value::as_object).and_then(|pn| {
            let thickness_mm = pn
                .get("thickness_mm")
                .or_else(|| pn.get("thickness"))
                .and_then(Value::as_f64)
                .filter(|t| t.is_finite() && *t > 0.0)?;
            Some(PanelSpec {
                thickness_mm,
                offset_mm: num_f64(pn.get("offset_mm").or_else(|| pn.get("offset")), 0.0),
                bottom_mm: num_f64(pn.get("bottom_mm").or_else(|| pn.get("bottom")).or_else(|| pn.get("bottom_offset_mm")), 0.0),
                top_rail: pn
                    .get("top_rail")
                    .or_else(|| pn.get("top"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                top_gap_mm: num_f64(pn.get("top_gap_mm").or_else(|| pn.get("top_gap")), 0.0),
                side_gap_mm: num_f64(pn.get("side_gap_mm").or_else(|| pn.get("side_gap")), 0.0),
                material: pn
                    .get("material")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
        });

        let resolved_h = if height_mm > 0.0 {
            height_mm
        } else {
            rails
                .iter()
                .map(|r| r.height_mm)
                .reduce(f64::max)
                .unwrap_or(0.0)
        };
        if resolved_h <= 0.0 && rails.is_empty() && posts.is_empty() && panel.is_none() {
            return None;
        }
        Some(Self {
            height_mm: resolved_h,
            spacing_mm,
            edge_inset_mm,
            transition,
            extra_mm,
            extension_mm,
            rails,
            posts,
            panel,
        })
    }

    /// Serialize to canonical Scene/BIM IR v0.3 `railing_type_spec` JSON object.
    /// Legacy types (`rails`/`posts`/`panel` all empty) are emitted with their canonical expanded
    /// `rails` & `posts` so Revit and every downstream consumer see explicit member dimensions.
    pub fn to_ir_value(&self) -> Value {
        let (rails, posts, panel) = self.stack();
        let mut obj = Map::new();
        obj.insert("height_mm".to_string(), json!(self.effective_height_mm()));
        if self.spacing_mm > 0.0 {
            obj.insert("spacing_mm".to_string(), json!(self.spacing_mm));
        }
        if (self.edge_inset_mm - DEFAULT_RAILING_EDGE_INSET_MM).abs() > 1e-6 {
            obj.insert("edge_inset_mm".to_string(), json!(self.edge_inset_mm));
        }
        if self.transition != RailingTransition::Continuous {
            obj.insert("transition".to_string(), json!(self.transition));
        }
        if (self.extra_mm - 200.0).abs() > 1e-6 {
            obj.insert("extra_mm".to_string(), json!(self.extra_mm));
        }
        if (self.extension_mm - 50.0).abs() > 1e-6 {
            obj.insert("extension_mm".to_string(), json!(self.extension_mm));
        }

        let rails_json: Vec<Value> = rails
            .iter()
            .map(|r| {
                let mut m = Map::new();
                m.insert("name".to_string(), json!(r.name));
                if r.shape != PartShape::Rectangle {
                    m.insert("shape".to_string(), json!(r.shape));
                }
                m.insert("width_mm".to_string(), json!(r.width_mm));
                let d = section_depth(r.shape, r.width_mm, r.depth_mm);
                m.insert("depth_mm".to_string(), json!(d));
                m.insert("height_mm".to_string(), json!(r.height_mm));
                if r.offset_mm.abs() > 1e-6 {
                    m.insert("offset_mm".to_string(), json!(r.offset_mm));
                }
                if r.bend_mm > 1e-6 {
                    m.insert("bend_mm".to_string(), json!(r.bend_mm));
                }
                if r.corner_mm > 1e-6 {
                    m.insert("corner_mm".to_string(), json!(r.corner_mm));
                }
                if r.extend_start_mm > 1e-6 {
                    m.insert("extend_start_mm".to_string(), json!(r.extend_start_mm));
                }
                if r.extend_end_mm > 1e-6 {
                    m.insert("extend_end_mm".to_string(), json!(r.extend_end_mm));
                }
                if !r.material.is_empty() {
                    m.insert("material".to_string(), json!(r.material));
                }
                Value::Object(m)
            })
            .collect();
        obj.insert("rails".to_string(), Value::Array(rails_json));

        let posts_json: Vec<Value> = posts
            .iter()
            .map(|p| {
                let mut m = Map::new();
                if !p.name.is_empty() {
                    m.insert("name".to_string(), json!(p.name));
                }
                m.insert("kind".to_string(), json!(p.kind));
                if p.shape != PartShape::Rectangle {
                    m.insert("shape".to_string(), json!(p.shape));
                }
                m.insert("width_mm".to_string(), json!(p.width_mm));
                let d = section_depth(p.shape, p.width_mm, p.depth_mm);
                m.insert("depth_mm".to_string(), json!(d));
                if p.spacing_mm > 0.0 {
                    m.insert("spacing_mm".to_string(), json!(p.spacing_mm));
                }
                if p.steps > 0 {
                    m.insert("steps".to_string(), json!(p.steps));
                }
                if p.skip_ends {
                    m.insert("skip_ends".to_string(), json!(true));
                }
                if p.skip_landings {
                    m.insert("skip_landings".to_string(), json!(true));
                }
                if p.flight_ends {
                    m.insert("flight_ends".to_string(), json!(true));
                }
                if p.justify != Placing::Spread {
                    m.insert("justify".to_string(), json!(p.justify));
                }
                if p.shift_mm.abs() > 1e-6 {
                    m.insert("shift_mm".to_string(), json!(p.shift_mm));
                }
                if p.single {
                    m.insert("single".to_string(), json!(true));
                }
                if let Some(ref br) = p.bottom_rail {
                    m.insert("bottom_rail".to_string(), json!(br));
                }
                if p.bottom_offset_mm.abs() > 1e-6 {
                    m.insert("bottom_offset_mm".to_string(), json!(p.bottom_offset_mm));
                }
                if let Some(ref tr) = p.top_rail {
                    m.insert("top_rail".to_string(), json!(tr));
                }
                if p.top_offset_mm.abs() > 1e-6 {
                    m.insert("top_offset_mm".to_string(), json!(p.top_offset_mm));
                }
                if p.offset_mm.abs() > 1e-6 {
                    m.insert("offset_mm".to_string(), json!(p.offset_mm));
                }
                if !p.material.is_empty() {
                    m.insert("material".to_string(), json!(p.material));
                }
                Value::Object(m)
            })
            .collect();
        obj.insert("posts".to_string(), Value::Array(posts_json));

        if let Some(ref pn) = panel {
            let mut m = Map::new();
            m.insert("thickness_mm".to_string(), json!(pn.thickness_mm));
            if pn.offset_mm.abs() > 1e-6 {
                m.insert("offset_mm".to_string(), json!(pn.offset_mm));
            }
            if pn.bottom_mm.abs() > 1e-6 {
                m.insert("bottom_mm".to_string(), json!(pn.bottom_mm));
            }
            if let Some(ref tr) = pn.top_rail {
                m.insert("top_rail".to_string(), json!(tr));
            }
            if pn.top_gap_mm.abs() > 1e-6 {
                m.insert("top_gap_mm".to_string(), json!(pn.top_gap_mm));
            }
            if pn.side_gap_mm.abs() > 1e-6 {
                m.insert("side_gap_mm".to_string(), json!(pn.side_gap_mm));
            }
            if !pn.material.is_empty() {
                m.insert("material".to_string(), json!(pn.material));
            }
            obj.insert("panel".to_string(), Value::Object(m));
        }

        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RailingPartEdit {
    pub kind: RailingPartKind,
    pub name: String,
    pub index: usize,
    pub excluded: bool,
    pub height_mm: Option<f64>,
    pub extend_start_mm: f64,
    pub extend_end_mm: f64,
    pub material: Option<String>,
}

impl RailingPartEdit {
    pub fn from_ir_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let kind = match obj
            .get("kind")
            .and_then(Value::as_str)?
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "rail" => RailingPartKind::Rail,
            "post" => RailingPartKind::Post,
            "baluster" => RailingPartKind::Baluster,
            "panel" => RailingPartKind::Panel,
            _ => return None,
        };
        Some(Self {
            kind,
            name: obj.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            index: obj.get("index").and_then(Value::as_u64).unwrap_or(0) as usize,
            excluded: obj.get("excluded").and_then(Value::as_bool).unwrap_or(false),
            height_mm: obj
                .get("height_mm")
                .or_else(|| obj.get("height"))
                .and_then(Value::as_f64)
                .filter(|h| h.is_finite() && *h > 0.0),
            extend_start_mm: num_f64(
                obj.get("extend_start_mm").or_else(|| obj.get("extend_start")),
                0.0,
            ),
            extend_end_mm: num_f64(
                obj.get("extend_end_mm").or_else(|| obj.get("extend_end")),
                0.0,
            ),
            material: obj
                .get("material")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }
}

/// Catalog of `system_types` entries with `kind == "railing"`, keyed by lowercase trimmed name.
#[derive(Clone, Debug, Default)]
pub struct RailingCatalog {
    by_name: HashMap<String, RailingTypeSpec>,
}

impl RailingCatalog {
    pub fn from_doc(doc: &Value) -> Self {
        let mut by_name = HashMap::new();
        if let Some(stypes) = doc.get("system_types").and_then(Value::as_array) {
            for st in stypes {
                let kind = st.get("kind").and_then(Value::as_str).unwrap_or("");
                if !kind.eq_ignore_ascii_case("railing") {
                    continue;
                }
                let Some(name) = st
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if let Some(spec) = st.get("railing").and_then(RailingTypeSpec::from_ir_value) {
                    by_name.insert(name, spec);
                }
            }
        }
        Self { by_name }
    }

    pub fn get(&self, type_name: &str) -> Option<&RailingTypeSpec> {
        self.by_name.get(&type_name.trim().to_lowercase())
    }
}

/// Straight stair run geometry in mm, mirroring BIMCraft's `stairs::Run`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StairRunGround {
    pub start: [f64; 2],
    pub u: [f64; 2],
    pub length: f64,
    pub z: (f64, f64),
    pub risers: u32,
    pub width: f64,
}

impl StairRunGround {
    pub fn going(&self) -> f64 {
        if self.risers > 1 {
            self.length / f64::from(self.risers - 1)
        } else {
            0.0
        }
    }
}

/// Flat landing or winder tread pad in mm, mirroring BIMCraft's `stairs::Pad`.
#[derive(Clone, Debug, PartialEq)]
pub struct StairPadGround {
    pub ring: Vec<[f64; 2]>,
    pub z: f64,
    pub tread: bool,
}

/// Stair host ground representation for computing exact nosing lines, tread elevations, and
/// landing boundaries for hosted railings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostStairGround {
    pub runs: Vec<StairRunGround>,
    pub pads: Vec<StairPadGround>,
    pub rise: f64,
}

impl HostStairGround {
    /// Extract stair runs and landing pads from an IR `stair` element.
    pub fn from_ir_stair(
        el: &Value,
        scale: f64,
        level_z: &HashMap<String, f64>,
    ) -> Option<Self> {
        let defs = geometry_defaults();
        let default_width = positive_f64(el.get("width"))
            .map(|v| v * scale)
            .unwrap_or(defs.stair_width_mm);
        let default_tread = positive_f64(el.get("tread_depth"))
            .map(|v| v * scale)
            .unwrap_or(defs.stair_tread_depth_mm);

        let first_run_z = el
            .get("runs")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|r| {
                r.get("base_elevation")
                    .and_then(Value::as_f64)
                    .map(|z| z * scale)
                    .or_else(|| r.get("start").and_then(|p| pt2_z_mm(p, scale)).and_then(|(_, z)| z))
            })
            .or_else(|| el.get("start").and_then(|p| pt2_z_mm(p, scale)).and_then(|(_, z)| z));

        let base_z = resolve_stair_base_z(el, scale, level_z, first_run_z);
        let total_height = resolve_constrained_height_mm(
            el,
            base_z,
            level_z,
            scale,
            defs.wall_default_height_mm,
        )
        .abs();

        let total_risers_opt = el
            .get("riser_count")
            .and_then(Value::as_u64)
            .filter(|&n| n >= 1)
            .map(|n| n as u32);

        let mut runs_out: Vec<StairRunGround> = Vec::new();
        let mut pads_out: Vec<StairPadGround> = Vec::new();
        let mut run_top_zs: Vec<f64> = Vec::new();

        if let Some(runs) = el.get("runs").and_then(Value::as_array).filter(|a| !a.is_empty()) {
            let mut weights: Vec<f64> = Vec::with_capacity(runs.len());
            for run in runs {
                let w = run
                    .get("riser_count")
                    .and_then(Value::as_f64)
                    .filter(|&v| v > 0.0)
                    .or_else(|| {
                        let (s, _) = pt2_z_mm(run.get("start")?, scale)?;
                        let (e, _) = pt2_z_mm(run.get("end")?, scale)?;
                        let l = (e[0] - s[0]).hypot(e[1] - s[1]);
                        (l > 1.0).then_some(l / default_tread.max(1.0))
                    })
                    .unwrap_or(1.0);
                weights.push(w);
            }
            let weight_sum: f64 = weights.iter().sum::<f64>().max(1e-6);
            let mut cur_z = base_z;
            for (ri, run) in runs.iter().enumerate() {
                let run_rise = total_height * (weights[ri] / weight_sum);
                let run_z0 = run
                    .get("base_elevation")
                    .and_then(Value::as_f64)
                    .map(|z| z * scale)
                    .unwrap_or(cur_z);
                let run_z1 = if ri + 1 == runs.len() {
                    (base_z + total_height).max(run_z0 + 1.0)
                } else {
                    run_z0 + run_rise
                };
                cur_z = run_z1;
                run_top_zs.push(run_z1);

                if let (Some((s, _)), Some((e, _))) = (
                    run.get("start").and_then(|v| pt2_z_mm(v, scale)),
                    run.get("end").and_then(|v| pt2_z_mm(v, scale)),
                ) {
                    let dx = e[0] - s[0];
                    let dy = e[1] - s[1];
                    let len = dx.hypot(dy);
                    if len > 1e-6 {
                        let w = positive_f64(run.get("width"))
                            .map(|v| v * scale)
                            .unwrap_or(default_width);
                        let r_cnt = run
                            .get("riser_count")
                            .and_then(Value::as_u64)
                            .filter(|&n| n >= 1)
                            .map(|n| n as u32)
                            .unwrap_or_else(|| {
                                ((run_z1 - run_z0).abs() / defs.stair_riser_height_mm)
                                    .round()
                                    .max(1.0) as u32
                            });
                        runs_out.push(StairRunGround {
                            start: s,
                            u: [dx / len, dy / len],
                            length: len,
                            z: (run_z0, run_z1),
                            risers: r_cnt,
                            width: w,
                        });
                    }
                }
            }
            if let Some(landings) = el.get("landings").and_then(Value::as_array) {
                for (li, landing) in landings.iter().enumerate() {
                    if let Some(bnd) = landing.get("boundary").and_then(Value::as_array) {
                        let (pts_xy, bnd_z) = extract_curve_loop_xy(bnd, scale);
                        if pts_xy.len() >= 3 {
                            let elev = landing
                                .get("elevation")
                                .and_then(Value::as_f64)
                                .map(|v| v * scale)
                                .or_else(|| run_top_zs.get(li).copied())
                                .or(bnd_z)
                                .unwrap_or(base_z + total_height * 0.5);
                            pads_out.push(StairPadGround {
                                ring: pts_xy,
                                z: elev,
                                tread: false,
                            });
                        }
                    }
                }
            }
        } else if let Some((s, _)) = el.get("start").and_then(|v| pt2_z_mm(v, scale)) {
            let r_cnt = total_risers_opt.unwrap_or_else(|| {
                (total_height / defs.stair_riser_height_mm)
                    .round()
                    .max(1.0) as u32
            });
            let e = el
                .get("end")
                .and_then(|v| pt2_z_mm(v, scale))
                .map(|(p, _)| p)
                .unwrap_or_else(|| {
                    let ang_deg = el
                        .get("angle_deg")
                        .or_else(|| el.get("angle"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let len = positive_f64(el.get("length"))
                        .map(|v| v * scale)
                        .unwrap_or_else(|| f64::from(r_cnt.saturating_sub(1).max(1)) * default_tread);
                    let (sa, ca) = ang_deg.to_radians().sin_cos();
                    [s[0] + len * ca, s[1] + len * sa]
                });
            let dx = e[0] - s[0];
            let dy = e[1] - s[1];
            let len = dx.hypot(dy);
            if len > 1e-6 {
                runs_out.push(StairRunGround {
                    start: s,
                    u: [dx / len, dy / len],
                    length: len,
                    z: (base_z, base_z + total_height),
                    risers: r_cnt,
                    width: default_width,
                });
            }
        }

        if runs_out.is_empty() && pads_out.is_empty() {
            return None;
        }
        let rise = total_risers_opt
            .filter(|&n| n > 0)
            .map(|n| total_height / f64::from(n))
            .or_else(|| {
                runs_out
                    .first()
                    .filter(|r| r.risers > 0)
                    .map(|r| (r.z.1 - r.z.0) / f64::from(r.risers))
            })
            .unwrap_or(defs.stair_riser_height_mm);
        Some(Self {
            runs: runs_out,
            pads: pads_out,
            rise,
        })
    }

    pub fn pitch(&self) -> f64 {
        self.runs
            .iter()
            .filter(|r| r.risers > 1 && r.going() > 0.0)
            .map(|r| (r.z.1 - r.z.0) / f64::from(r.risers) / r.going())
            .fold(0.0, f64::max)
    }

    fn on_run(&self, p: [f64; 2]) -> Option<(f64, usize, &StairRunGround)> {
        self.runs.iter().enumerate().find_map(|(i, r)| {
            let d = sub2(p, r.start);
            let a = dot2(d, r.u);
            let c = dot2(d, perp2(r.u));
            (a >= -1e-6
                && a <= r.length + 1e-6
                && c.abs() <= r.width / 2.0 + NEAR_RUN_MM
                && r.risers > 1)
                .then_some((a, i, r))
        })
    }

    fn under(&self, p: [f64; 2], lift: f64) -> Option<(Under, f64, f64)> {
        if let Some((a, ri, r)) = self.on_run(p) {
            let each = (r.z.1 - r.z.0) / f64::from(r.risers);
            let going = r.going();
            let k = if going > 0.0 {
                (a / going).floor().clamp(0.0, f64::from(r.risers - 2))
            } else {
                0.0
            };
            let z = (r.z.0 + each * (k + 1.0)).min(r.z.1) + lift;
            return Some((Under::Step(ri, k as usize), z, each));
        }
        let near = self
            .pads
            .iter()
            .position(|q| point_in_poly(&q.ring, p))
            .or_else(|| {
                self.pads
                    .iter()
                    .enumerate()
                    .map(|(j, q)| (j, edge_distance(&q.ring, p)))
                    .filter(|(_, d)| *d <= NEAR_PAD_MM)
                    .min_by(|x, y| x.1.total_cmp(&y.1))
                    .map(|(j, _)| j)
            })?;
        let pad = self.pads.get(near)?;
        let z = pad.z + lift;
        Some(if pad.tread {
            (Under::Step(self.runs.len() + near, 0), z, self.rise)
        } else {
            (Under::Landing(near), z, 0.0)
        })
    }

    fn at(&self, p: [f64; 2], lift: f64) -> Option<f64> {
        self.under(p, lift).map(|(_, z, _)| z)
    }

    fn stretches(&self, plan: &[[f64; 2]], lift: f64) -> Vec<Stretch> {
        if self.runs.is_empty() && self.pads.is_empty() {
            return Vec::new();
        }
        type UnderHit = Option<(Under, f64, f64)>;
        let total: f64 = plan.windows(2).map(|w| dist2(w[0], w[1])).sum();
        let step = FINE_MM.max(total / MAX_SAMPLES as f64);
        let key = |u: &UnderHit| u.map(|(k, ..)| k);
        let mut out: Vec<Stretch> = Vec::new();
        let mut open: Option<(f64, UnderHit)> = None;
        let mut s0 = 0.0;
        for w in plan.windows(2) {
            let (a, b) = (w[0], w[1]);
            let len = dist2(a, b);
            if len < 1e-9 {
                continue;
            }
            let n = (len / step).ceil().max(1.0) as usize;
            let mut was: Option<(f64, UnderHit)> = None;
            for k in 0..=n {
                let t = k as f64 / n as f64;
                let here = self.under(lerp2(a, b, t), lift);
                let s = s0 + len * t;
                match open {
                    None => open = Some((s, here)),
                    Some((from, u)) if key(&u) != key(&here) => {
                        let (mut lo, mut hi) = (was.map_or(t, |(tw, _)| tw), t);
                        for _ in 0..32 {
                            let mid = (lo + hi) / 2.0;
                            if key(&self.under(lerp2(a, b, mid), lift)) == key(&u) {
                                lo = mid;
                            } else {
                                hi = mid;
                            }
                        }
                        let at = s0 + len * (lo + hi) / 2.0;
                        let (under, z, rise) =
                            u.map_or((None, 0.0, 0.0), |(k, z, r)| (Some(k), z, r));
                        out.push(Stretch {
                            from,
                            to: at,
                            under,
                            z,
                            rise,
                        });
                        open = Some((at, here));
                    }
                    _ => {}
                }
                was = Some((t, here));
            }
            s0 += len;
        }
        if let Some((from, u)) = open {
            let (under, z, rise) = u.map_or((None, 0.0, 0.0), |(k, z, r)| (Some(k), z, r));
            out.push(Stretch {
                from,
                to: s0,
                under,
                z,
                rise,
            });
        }
        out.retain(|x| x.to - x.from > 1e-6);
        out
    }
}

/// Exact port of BIMCraft `stairs::offset`: offset 3D polyline `d` to its left in XY, mitring corners.
pub fn offset_polyline_2d_z(line: &[([f64; 2], f64)], d: f64) -> Vec<([f64; 2], f64)> {
    let mut pts: Vec<([f64; 2], f64)> = line.to_vec();
    pts.dedup_by(|b, a| dist2(a.0, b.0) < 1e-9);
    let dirs: Vec<[f64; 2]> = pts
        .windows(2)
        .map(|w| unit2(sub2(w[1].0, w[0].0)))
        .collect();
    pts.iter()
        .enumerate()
        .map(|(i, &(p, z))| {
            let before = i.checked_sub(1).and_then(|j| dirs.get(j)).copied();
            let after = dirs.get(i).copied();
            let shift = match (before, after) {
                (Some(a), Some(b)) if dot2(a, b) > -1.0 + 1e-9 => {
                    mul2(add2(perp2(a), perp2(b)), d / (1.0 + dot2(a, b)))
                }
                (Some(a), _) | (None, Some(a)) => mul2(perp2(a), d),
                (None, None) => [0.0, 0.0],
            };
            (add2(p, shift), z)
        })
        .collect()
}

/// Compute the 3D railing line following a stair host (`HostStairGround`), matching BIMCraft's
/// `railings::follow` (nosing lines, flat landings, `envelope`/`upright` transitions, `straighten`).
pub fn follow_stair_ground(
    ground: &HostStairGround,
    plan: &[[f64; 2]],
    lift: f64,
    fallback: f64,
    spec: &RailingTypeSpec,
) -> Vec<([f64; 2], f64)> {
    let stretches = ground.stretches(plan, lift);
    if stretches.is_empty() {
        return plan.iter().map(|p| (*p, fallback)).collect();
    }
    let mut own: Vec<(f64, [f64; 2])> = Vec::with_capacity(plan.len());
    let mut s = 0.0;
    for (i, p) in plan.iter().enumerate() {
        if let Some(q) = i.checked_sub(1).and_then(|j| plan.get(j)) {
            s += dist2(*q, *p);
        }
        own.push((s, *p));
    }
    let at = |s: f64| -> [f64; 2] {
        let k = own
            .partition_point(|(a, _)| *a <= s)
            .clamp(1, own.len().saturating_sub(1).max(1));
        match (own.get(k - 1), own.get(k)) {
            (Some(&(sa, a)), Some(&(sb, b))) if sb - sa > 1e-12 => {
                lerp2(a, b, ((s - sa) / (sb - sa)).clamp(0.0, 1.0))
            }
            (Some(&(_, a)), _) => a,
            _ => [0.0, 0.0],
        }
    };
    let first = stretches
        .iter()
        .find(|x| x.under.is_some())
        .map_or(fallback, |x| x.z);
    let mut line: Vec<FollowPoint> = Vec::with_capacity(plan.len() + 4 * stretches.len());
    let mut held = first;
    let push = |line: &mut Vec<FollowPoint>, s: f64, z: f64, corner: bool| {
        let p = at(s);
        if let Some(last) = line.last_mut() {
            if dist2(last.0, p) < 1e-6 && (last.1 - z).abs() < 1e-6 {
                last.2 |= corner;
                return;
            }
        }
        line.push((p, z, corner));
    };

    for (i, x) in stretches.iter().enumerate() {
        let corners: Vec<f64> = own
            .iter()
            .map(|(s, _)| *s)
            .filter(|s| *s > x.from + 1e-6 && *s < x.to - 1e-6)
            .collect();
        let (from, to) = (
            if i == 0 { x.from } else { x.from + JUMP_MM / 2.0 },
            if i + 1 == stretches.len() {
                x.to
            } else {
                x.to - JUMP_MM / 2.0
            },
        );
        let z_at = |s: f64| -> f64 {
            match x.under {
                Some(Under::Step(..)) => {
                    let (za, zb) = nosed(&stretches, i);
                    let (a, b) = (x.from, x.to);
                    if b - a > 1e-9 {
                        za + (zb - za) * ((s - a) / (b - a)).clamp(0.0, 1.0)
                    } else {
                        za
                    }
                }
                Some(Under::Landing(..)) => x.z,
                None => held,
            }
        };
        let mut points: Vec<(f64, bool)> =
            vec![(from, own.iter().any(|(s, _)| (*s - x.from).abs() < 1e-6))];
        points.extend(corners.into_iter().map(|s| (s, true)));
        points.push((to, own.iter().any(|(s, _)| (*s - x.to).abs() < 1e-6)));
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (s, corner) in points {
            let z = z_at(s);
            push(&mut line, s, z, corner);
        }
        if x.under.is_some() {
            held = z_at(to);
        }
    }

    let steepest = match ground.pitch() {
        p if p > 0.0 => p,
        _ => stretches
            .iter()
            .filter(|x| x.is_step() && x.to - x.from > 1.0)
            .map(|x| x.rise / (x.to - x.from))
            .fold(0.0, f64::max),
    };
    if steepest > 0.0 && spec.transition != RailingTransition::Continuous {
        line = upright(line, spec.extension_mm.max(0.0));
    } else if steepest > 0.0 {
        line = envelope(line, steepest, spec.extra_mm.max(0.0));
    }
    straighten(&line, 0.5)
}

fn resolve_railing_host_and_spec<'a>(
    el: &Value,
    v03_ctx: &'a IrV03Context<'_>,
) -> (Option<&'a [HostFlightSegment]>, Option<&'a HostStairGround>, Option<RailingTypeSpec>) {
    let hk = el.get("host_sync_key").and_then(Value::as_str).map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());
    let flights = hk.as_deref().and_then(|k| v03_ctx.host_flights.get(k)).map(Vec::as_slice);
    let stair = hk.as_deref().and_then(|k| v03_ctx.host_stairs.get(k));
    (flights, stair, resolve_railing_spec(el, &v03_ctx.railings))
}

fn rgba_to_rgb_u8(c: [f32; 4]) -> [u8; 3] {
    [
        (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

/// Build colored, grouped railing mesh parts using IR v0.3 materials on rails, posts, balusters,
/// panels, and `part_edits` (falling back to element-level `material` / default railing color only
/// when no part material is specified).
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_railing_parts_v03(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context<'_>,
    fallback_rgba: [f32; 4],
    color_rgb: &mut [u8; 3],
    opacity: &mut f32,
    effective_material: &mut String,
) -> Vec<(RawMesh, u32, [f32; 4])> {
    let (host_flights, host_stair, spec) = resolve_railing_host_and_spec(el, v03_ctx);
    let Some(spec) = spec else {
        return build_railing_mesh(el, scale, level_z, host_flights)
            .map(|m| vec![(m, crate::bpv1::ROLE_SOLID, fallback_rgba)])
            .unwrap_or_default();
    };
    let raw_parts = build_typed_railing_parts(el, scale, level_z, host_flights, &spec, host_stair);
    if raw_parts.is_empty() {
        return Vec::new();
    }
    let el_has_override = el.get("color_rgb").is_some()
        || el.get("opacity").is_some()
        || el.get("material").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
    let default_solid_rgba = if !el_has_override && spec.panel.is_some() && fallback_rgba[3] < 0.75 {
        let (c, op, _) = crate::bpv1::kind_style("railing");
        [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, op]
    } else {
        fallback_rgba
    };
    let mut order: Vec<([u8; 3], u16)> = Vec::new();
    let mut grouped = HashMap::new();
    let mut first_mat: Option<String> = None;
    for (mesh, part_kind, mat_name) in raw_parts {
        let trimmed = mat_name.trim();
        let part_fb = if part_kind == RailingPartKind::Panel { fallback_rgba } else { default_solid_rgba };
        let rgba = if !trimmed.is_empty() {
            if first_mat.is_none() {
                first_mat = Some(trimmed.to_string());
            }
            if let Some((rgb, op)) = v03_ctx.lookup_material(trimmed) {
                [rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0, op]
            } else {
                let lc = trimmed.to_lowercase();
                if lc.contains("glass") || lc.contains("glaz") || lc.contains("стекл") {
                    [132.0 / 255.0, 206.0 / 255.0, 238.0 / 255.0, 0.42]
                } else {
                    part_fb
                }
            }
        } else {
            part_fb
        };
        let key = (rgba_to_rgb_u8(rgba), (rgba[3].clamp(0.0, 1.0) * 1000.0).round() as u16);
        if !grouped.contains_key(&key) {
            order.push(key);
        }
        grouped.entry(key).or_insert_with(|| (rgba, Vec::new())).1.push(mesh);
    }
    let mut out = Vec::with_capacity(order.len());
    for key in order {
        if let Some((rgba, meshes)) = grouped.remove(&key) {
            if let Some(merged) = merge_raw_meshes(meshes) {
                out.push((merged, crate::bpv1::ROLE_SOLID, rgba));
            }
        }
    }
    if let Some((_, _, first_c)) = out.first() {
        *color_rgb = rgba_to_rgb_u8(*first_c);
        *opacity = first_c[3];
    }
    if effective_material.is_empty() {
        if let Some(m) = first_mat {
            *effective_material = m;
        }
    }
    out
}

/// Build a railing mesh using IR v0.3 context (`system_types[kind == "railing"]`, inline
/// `railing_type`, and host stair ground). When no typed railing spec is present, falls back to
/// the exact legacy default builder `primitives::build_railing_mesh`.
pub fn build_railing_mesh_v03(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context<'_>,
) -> Option<RawMesh> {
    let (host_flights, host_stair, spec) = resolve_railing_host_and_spec(el, v03_ctx);
    match spec {
        Some(ref s) => build_typed_railing_mesh(el, scale, level_z, host_flights, s, host_stair),
        None => build_railing_mesh(el, scale, level_z, host_flights),
    }
}

/// Resolve an element's `RailingTypeSpec` from inline `el["railing_type"]` or
/// `catalog.get(el["type_name"])`.
pub fn resolve_railing_spec(el: &Value, catalog: &RailingCatalog) -> Option<RailingTypeSpec> {
    if let Some(inline) = el.get("railing_type").and_then(RailingTypeSpec::from_ir_value) {
        return Some(inline);
    }
    catalog.get(el.get("type_name").and_then(Value::as_str)?).cloned()
}

/// Build per-part watertight, outward-oriented 3D meshes tagged with `(part_kind, material_name)`.
pub(crate) fn build_typed_railing_parts(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    host_flights: Option<&[HostFlightSegment]>,
    spec: &RailingTypeSpec,
    host_stair: Option<&HostStairGround>,
) -> Vec<(RawMesh, RailingPartKind, String)> {
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    let flip = el.get("flip").and_then(Value::as_bool).unwrap_or(false);
    let edge_inset = el
        .get("edge_inset_mm")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(spec.edge_inset_mm);
    let lvl = el.get("level").and_then(Value::as_str).unwrap_or("");
    let lvl_z_opt = (!lvl.is_empty()).then(|| level_z.get(&lvl.to_lowercase()).copied()).flatten();
    let chains = extract_railing_chains(el, scale, lvl_z_opt, base_off, edge_inset, host_flights, host_stair, spec);
    if chains.is_empty() {
        return Vec::new();
    }
    let edits: Vec<RailingPartEdit> = el
        .get("part_edits")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(RailingPartEdit::from_ir_value).collect())
        .unwrap_or_default();
    chains
        .into_iter()
        .flat_map(|chain| build_chain_parts(spec, chain, host_stair, host_flights, base_off, flip, &edits))
        .collect()
}

/// Build a watertight, outward-oriented 3D mesh for a typed `railing` element following
/// BIMCraft's exact rails/posts/balusters/panel construction.
pub fn build_typed_railing_mesh(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    host_flights: Option<&[HostFlightSegment]>,
    spec: &RailingTypeSpec,
    host_stair: Option<&HostStairGround>,
) -> Option<RawMesh> {
    let meshes: Vec<RawMesh> = build_typed_railing_parts(el, scale, level_z, host_flights, spec, host_stair)
        .into_iter()
        .map(|(m, _, _)| m)
        .collect();
    merge_raw_meshes(meshes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Under {
    Step(usize, usize),
    Landing(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Stretch {
    from: f64,
    to: f64,
    under: Option<Under>,
    z: f64,
    rise: f64,
}

impl Stretch {
    fn is_step(&self) -> bool {
        matches!(self.under, Some(Under::Step(..)))
    }

    fn is_landing(&self) -> bool {
        matches!(self.under, Some(Under::Landing(..)))
    }
}

struct RailLine {
    pts: Vec<([f64; 2], f64)>,
    at: Vec<f64>,
}

impl RailLine {
    fn new(mut pts: Vec<([f64; 2], f64)>) -> Self {
        pts.dedup_by(|b, a| dist2(a.0, b.0) < 1e-6);
        let mut at = Vec::with_capacity(pts.len());
        let mut s = 0.0;
        for (i, p) in pts.iter().enumerate() {
            if let Some(q) = i.checked_sub(1).and_then(|j| pts.get(j)) {
                s += dist2(q.0, p.0);
            }
            at.push(s);
        }
        Self { pts, at }
    }

    fn length(&self) -> f64 {
        self.at.last().copied().unwrap_or(0.0)
    }

    fn point(&self, s: f64) -> Option<([f64; 2], f64, [f64; 2])> {
        let n = self.pts.len();
        if n < 2 {
            return None;
        }
        let i = self.at.partition_point(|a| *a <= s).clamp(1, n - 1);
        let (&(a, za), &(b, zb)) = (self.pts.get(i - 1)?, self.pts.get(i)?);
        let (sa, sb) = (*self.at.get(i - 1)?, *self.at.get(i)?);
        let k = if sb - sa > 1e-9 {
            ((s - sa) / (sb - sa)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some((lerp2(a, b, k), za + (zb - za) * k, unit2(sub2(b, a))))
    }

    fn stations(&self) -> Vec<f64> {
        let mut out = vec![0.0];
        let cos_limit = CORNER_DEG.to_radians().cos();
        for (i, w) in self.pts.windows(3).enumerate() {
            let [(a, _), (b, _), (c, _)] = w else { continue };
            if dot2(unit2(sub2(*b, *a)), unit2(sub2(*c, *b))) < cos_limit {
                if let Some(&st) = self.at.get(i + 1) {
                    out.push(st);
                }
            }
        }
        out.push(self.length());
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PartKey {
    kind: RailingPartKind,
    name: String,
    index: usize,
    material: String,
}

enum BuiltPart {
    Sweep {
        path: Vec<[f64; 3]>,
        profile: Vec<(f64, f64)>,
        key: PartKey,
    },
    UprightBox {
        center: [f64; 2],
        u: [f64; 2],
        width: f64,
        depth: f64,
        bottom: f64,
        top: f64,
        key: PartKey,
    },
    UprightTube {
        center: [f64; 2],
        radius: f64,
        bottom: f64,
        top: f64,
        key: PartKey,
    },
    PanelPrism {
        ring: [[f64; 2]; 4],
        z_bot: [f64; 4],
        z_top: [f64; 4],
        key: PartKey,
    },
}

fn build_chain_parts(
    spec: &RailingTypeSpec,
    chain: Vec<([f64; 2], f64)>,
    host_stair: Option<&HostStairGround>,
    host_flights: Option<&[HostFlightSegment]>,
    lift: f64,
    flip: bool,
    edits: &[RailingPartEdit],
) -> Vec<(RawMesh, RailingPartKind, String)> {
    let (mut rails, mut posts, mut panel) = spec.stack();
    if flip {
        for r in &mut rails {
            r.offset_mm = -r.offset_mm;
        }
        for p in &mut posts {
            p.offset_mm = -p.offset_mm;
        }
        if let Some(ref mut pn) = panel {
            pn.offset_mm = -pn.offset_mm;
        }
    }
    let top_h = spec.effective_height_mm();
    let line = RailLine::new(chain);
    if line.length() <= 1e-6 {
        return Vec::new();
    }

    let mut built: Vec<BuiltPart> = Vec::new();

    // 1. Rails
    for r in &rails {
        let d = section_depth(r.shape, r.width_mm, r.depth_mm);
        let round = r.shape == PartShape::Circle;
        let moved = offset_polyline_2d_z(&line.pts, r.offset_mm);
        let profile = if round {
            circle_profile(r.width_mm / 2.0)
        } else {
            rect_profile(r.width_mm, d)
        };
        let pieces = rail_paths(&moved, r, spec.transition == RailingTransition::Separate);
        let last = pieces.len().saturating_sub(1);
        for (k, path) in pieces.into_iter().enumerate() {
            let path = extend_path(
                &path,
                if k == 0 { r.extend_start_mm } else { 0.0 },
                if k == last { r.extend_end_mm } else { 0.0 },
            );
            built.push(BuiltPart::Sweep {
                path,
                profile: profile.clone(),
                key: PartKey { kind: RailingPartKind::Rail, name: r.name.clone(), index: k, material: r.material.clone() },
            });
        }
    }

    // 2. Posts and balusters
    let rail_by_name = |name: &Option<String>| -> Option<&RailSpec> {
        name.as_ref().and_then(|n| rails.iter().find(|r| &r.name == n))
    };
    let plan: Vec<[f64; 2]> = line.pts.iter().map(|(p, _)| *p).collect();
    let stretches = host_stair
        .map(|g| g.stretches(&plan, lift))
        .unwrap_or_default();
    let stations = line.stations();

    let mut uprights: Vec<(usize, &PostSpec, f64)> = Vec::new();
    for (pi, p) in posts.iter().enumerate().filter(|(_, p)| p.kind == PostKind::Post) {
        let depth = section_depth(p.shape, p.width_mm, p.depth_mm);
        for s in post_places(p, depth, &line, &stations, &stretches) {
            uprights.push((pi, p, s));
        }
    }
    let mut at_posts: Vec<f64> = uprights.iter().map(|(_, _, s)| *s).collect();
    at_posts.sort_by(f64::total_cmp);
    at_posts.dedup_by(|a, b| (*a - *b).abs() < 1.0);
    let posted = !at_posts.is_empty();
    let bays: Vec<(f64, f64)> = if posted {
        at_posts
            .windows(2)
            .filter_map(|w| Some((*w.first()?, *w.get(1)?)))
            .collect()
    } else {
        stations
            .windows(2)
            .filter_map(|w| Some((*w.first()?, *w.get(1)?)))
            .collect()
    };
    let post_half = posts
        .iter()
        .filter(|p| p.kind == PostKind::Post)
        .map(|p| section_depth(p.shape, p.width_mm, p.depth_mm) / 2.0)
        .fold(0.0, f64::max);

    for (bi, b) in posts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.kind == PostKind::Baluster)
    {
        let spread = b.justify == Placing::Spread && !b.single;
        if !posted && spread {
            uprights.extend(stations.iter().map(|s| (bi, b, *s)));
        }
        let clear = if posted {
            post_half + section_depth(b.shape, b.width_mm, b.depth_mm) / 2.0
        } else {
            0.0
        };
        for &(s0, s1) in &bays {
            let placed = if spread {
                inside(s0, s1, b.spacing_mm)
            } else {
                placing(s0 + clear, s1 - clear, b)
            };
            uprights.extend(placed.into_iter().map(|s| (bi, b, s)));
        }
    }
    uprights.truncate(MAX_BALUSTERS as usize);
    uprights.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.total_cmp(&b.2)));

    let mut counted: Vec<usize> = vec![0; posts.len()];
    for (pi, p, s) in uprights {
        let Some((at, z, u)) = line.point(s) else { continue };
        let index = counted.get(pi).copied().unwrap_or(0);
        if let Some(c) = counted.get_mut(pi) {
            *c += 1;
        }
        let c = add2(at, mul2(perp2(u), p.offset_mm));
        let ground_at = |pt: [f64; 2]| -> Option<f64> {
            if let Some(g) = host_stair {
                return g.at(pt, lift);
            }
            if let Some(flights) = host_flights {
                return ramp_flights_ground_at(flights, pt, lift);
            }
            None
        };
        let bottom = match (p.kind, rail_by_name(&p.bottom_rail)) {
            (PostKind::Baluster, Some(r)) => z + r.height_mm + p.bottom_offset_mm,
            _ if p.bottom_offset_mm > 0.0 => z + p.bottom_offset_mm,
            _ => {
                ground_at(c)
                    .or_else(|| ground_at(at))
                    .unwrap_or(z)
                    + p.bottom_offset_mm
            }
        };
        let up = match rail_by_name(&p.top_rail) {
            Some(r) => {
                z + r.height_mm - section_depth(r.shape, r.width_mm, r.depth_mm) + p.top_offset_mm
            }
            None => z + top_h + p.top_offset_mm,
        };
        if up - bottom < 1.0 {
            continue;
        }
        let kind = if p.kind == PostKind::Post {
            RailingPartKind::Post
        } else {
            RailingPartKind::Baluster
        };
        let key = PartKey { kind, name: p.name.clone(), index, material: p.material.clone() };
        match p.shape {
            PartShape::Circle => {
                built.push(BuiltPart::UprightTube {
                    center: c,
                    radius: p.width_mm / 2.0,
                    bottom,
                    top: up,
                    key,
                });
            }
            PartShape::Rectangle => {
                built.push(BuiltPart::UprightBox {
                    center: c,
                    u,
                    width: p.width_mm,
                    depth: section_depth(p.shape, p.width_mm, p.depth_mm),
                    bottom,
                    top: up,
                    key,
                });
            }
        }
    }

    // 3. Infill panel
    if let Some(ref pn) = panel {
        let rise = match rail_by_name(&pn.top_rail) {
            Some(r) => {
                r.height_mm - section_depth(r.shape, r.width_mm, r.depth_mm) - pn.top_gap_mm
            }
            None => top_h - pn.top_gap_mm,
        };
        for (bay, &(s0, s1)) in bays.iter().enumerate() {
            let (a, b) = if posted {
                (s0 + post_half + pn.side_gap_mm, s1 - post_half - pn.side_gap_mm)
            } else {
                (s0 + pn.side_gap_mm, s1 - pn.side_gap_mm)
            };
            if b - a < 1.0 || rise - pn.bottom_mm < 1.0 {
                continue;
            }
            let mut cuts: Vec<f64> = vec![a, b];
            cuts.extend(
                line.at
                    .iter()
                    .copied()
                    .filter(|s| *s > a + 1e-6 && *s < b - 1e-6),
            );
            cuts.extend(
                stretches
                    .iter()
                    .flat_map(|x| [x.from, x.to])
                    .filter(|s| *s > a + 1e-6 && *s < b - 1e-6),
            );
            cuts.sort_by(f64::total_cmp);
            cuts.dedup_by(|x, y| (*x - *y).abs() < 1e-3);
            for w in cuts.windows(2) {
                let &[sp, sq] = w else { continue };
                let (Some((p, zp, _)), Some((q, zq, _))) = (line.point(sp), line.point(sq)) else {
                    continue;
                };
                let len = dist2(p, q);
                if len < 1e-6 {
                    continue;
                }
                let u = mul2(sub2(q, p), 1.0 / len);
                let n = mul2(perp2(u), pn.thickness_mm / 2.0);
                let off = mul2(perp2(u), pn.offset_mm);
                let ring = [
                    sub2(add2(p, off), n),
                    sub2(add2(q, off), n),
                    add2(add2(q, off), n),
                    add2(add2(p, off), n),
                ];
                let near = ((sq - sp) / 2.0).min(0.01);
                let fp = nosing_line_z(&line, &stretches, sp + near).unwrap_or(zp);
                let fq = nosing_line_z(&line, &stretches, sq - near).unwrap_or(zq);
                let zb0 = fp + pn.bottom_mm;
                let zb1 = fq + pn.bottom_mm;
                let zt0 = zp + rise;
                let zt1 = zq + rise;
                if zt0 - zb0 < 1e-3 || zt1 - zb1 < 1e-3 {
                    continue;
                }
                built.push(BuiltPart::PanelPrism {
                    ring,
                    z_bot: [zb0, zb1, zb1, zb0],
                    z_top: [zt0, zt1, zt1, zt0],
                    key: PartKey { kind: RailingPartKind::Panel, name: String::new(), index: bay, material: pn.material.clone() },
                });
            }
        }
    }

    // 4. Apply per-part edits
    if !edits.is_empty() {
        built.retain(|part| {
            let k = part_key(part);
            !edits.iter().any(|e| {
                e.excluded && e.kind == k.kind && e.name == k.name && e.index == k.index
            })
        });
        for part in &mut built {
            let k = part_key(part).clone();
            let Some(e) = edits
                .iter()
                .find(|e| e.kind == k.kind && e.name == k.name && e.index == k.index)
            else {
                continue;
            };
            match part {
                BuiltPart::Sweep { path, key, .. } => {
                    *path = extend_path(path, e.extend_start_mm, e.extend_end_mm);
                    if let Some(ref m) = e.material { key.material = m.clone(); }
                }
                BuiltPart::UprightBox { bottom, top, key, .. }
                | BuiltPart::UprightTube { bottom, top, key, .. } => {
                    if let Some(h) = e.height_mm { *top = *bottom + h; }
                    if let Some(ref m) = e.material { key.material = m.clone(); }
                }
                BuiltPart::PanelPrism { key, .. } => {
                    if let Some(ref m) = e.material { key.material = m.clone(); }
                }
            }
        }
    }

    // 5. Tessellate into outward-oriented watertight RawMesh parts tagged with part kind & material
    let mut meshes = Vec::with_capacity(built.len());
    for part in built {
        match part {
            BuiltPart::Sweep { path, profile, key } => {
                if let Some(m) = sweep_mesh(&path, &profile) {
                    meshes.push((m, key.kind, key.material));
                }
            }
            BuiltPart::UprightBox { center, u, width, depth, bottom, top, key } => {
                let a = mul2(u, depth / 2.0);
                let n = mul2(perp2(u), width / 2.0);
                let footprint = [
                    sub2(sub2(center, a), n),
                    sub2(add2(center, a), n),
                    add2(add2(center, a), n),
                    add2(sub2(center, a), n),
                ];
                if let Some(m) = extruded_polygon_prism_with_holes(&footprint, &[], bottom, top) {
                    meshes.push((m, key.kind, key.material));
                }
            }
            BuiltPart::UprightTube { center, radius, bottom, top, key } => {
                if let Some(m) = vertical_tube_mesh(center, radius, bottom, top) {
                    meshes.push((m, key.kind, key.material));
                }
            }
            BuiltPart::PanelPrism { ring, z_bot, z_top, key } => {
                if let Some(m) = sloped_quad_prism_mesh(ring, z_bot, z_top) {
                    meshes.push((m, key.kind, key.material));
                }
            }
        }
    }
    meshes
}

fn part_key(p: &BuiltPart) -> &PartKey {
    match p {
        BuiltPart::Sweep { key, .. }
        | BuiltPart::UprightBox { key, .. }
        | BuiltPart::UprightTube { key, .. }
        | BuiltPart::PanelPrism { key, .. } => key,
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_railing_chains(
    el: &Value,
    scale: f64,
    lvl_z_opt: Option<f64>,
    base_off: f64,
    edge_inset: f64,
    host_flights: Option<&[HostFlightSegment]>,
    host_stair: Option<&HostStairGround>,
    spec: &RailingTypeSpec,
) -> Vec<Vec<([f64; 2], f64)>> {
    if let Some(path_arr) = el.get("path").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        let mut raw_segs: Vec<([f64; 3], [f64; 3])> = Vec::new();
        for seg in path_arr {
            let ct = seg
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("line")
                .to_ascii_lowercase();
            let parse_pt = |v: &Value| -> Option<[f64; 3]> {
                let p = parse_pt3(v, scale)?;
                let has_explicit_z = v.as_array().is_some_and(|a| a.len() >= 3);
                let z = if has_explicit_z {
                    p[2] + base_off
                } else {
                    lvl_z_opt.unwrap_or(p[2]) + base_off
                };
                Some([p[0], p[1], z])
            };
            if ct == "arc" {
                if let (Some(a), Some(m), Some(b)) = (
                    seg.get("start").and_then(parse_pt),
                    seg.get("mid").and_then(parse_pt),
                    seg.get("end").and_then(parse_pt),
                ) {
                    if let Some(arc) = fit_arc_2d([a[0], a[1]], [m[0], m[1]], [b[0], b[1]]) {
                        let steps = ((arc.sweep.abs() / RAIL_ARC_STEP_RAD).ceil() as usize).max(8);
                        let mut prev = a;
                        for k in 1..=steps {
                            let t = k as f64 / steps as f64;
                            let xy = arc.point_at_t(t);
                            let cur = [xy[0], xy[1], a[2] + t * (b[2] - a[2])];
                            raw_segs.push((prev, cur));
                            prev = cur;
                        }
                    } else {
                        raw_segs.push((a, b));
                    }
                }
            } else if let (Some(a), Some(b)) = (
                seg.get("start").and_then(parse_pt),
                seg.get("end").and_then(parse_pt),
            ) {
                raw_segs.push((a, b));
            } else if let Some((p0, p1)) = parse_curve_endpoints(seg, scale) {
                raw_segs.push((
                    [p0[0], p0[1], p0[2] + base_off],
                    [p1[0], p1[1], p1[2] + base_off],
                ));
            }
        }
        let mut chains: Vec<Vec<([f64; 2], f64)>> = Vec::new();
        for (a, b) in raw_segs {
            let pa = ([a[0], a[1]], a[2]);
            let pb = ([b[0], b[1]], b[2]);
            if dist2(pa.0, pb.0) < 1e-6 && (pa.1 - pb.1).abs() < 1e-6 {
                continue;
            }
            let append_to_last = chains.last().and_then(|c| c.last()).is_some_and(|&(lp, lz)| {
                let dxy = dist2(lp, pa.0);
                let dz = (lz - pa.1).abs();
                (dxy < 1e-2 && dz < 1e-2) || (dxy <= 1.0 + 1e-3 && dz > 1.0)
            });
            if append_to_last {
                if let Some(last_chain) = chains.last_mut() {
                    if let Some(&(lp, lz)) = last_chain.last() {
                        if dist2(lp, pa.0) >= 1e-6 || (lz - pa.1).abs() >= 1e-6 {
                            last_chain.push(pa);
                        }
                    }
                    last_chain.push(pb);
                }
            } else {
                chains.push(vec![pa, pb]);
            }
        }
        return chains;
    }

    // Fallback when `path` is omitted on a hosted railing: derive from `host_flights` using `edge_inset`.
    if let Some(flights) = host_flights {
        let side = el
            .get("side")
            .and_then(Value::as_str)
            .unwrap_or("both")
            .trim()
            .to_ascii_lowercase();
        let want_left = side != "right";
        let want_right = side != "left";
        let mut chains = Vec::new();
        let mut left_walk: Vec<([f64; 2], f64)> = Vec::new();
        let mut right_walk: Vec<([f64; 2], f64)> = Vec::new();
        for fl in flights {
            let d = sub2([fl.p1[0], fl.p1[1]], [fl.p0[0], fl.p0[1]]);
            let len = len2(d);
            if len < 1.0 {
                continue;
            }
            let left_n = perp2(mul2(d, 1.0 / len));
            let lat = (fl.width_mm * 0.5 - edge_inset).max(0.0);
            if want_left {
                left_walk.push((add2([fl.p0[0], fl.p0[1]], mul2(left_n, lat)), fl.p0[2] + base_off));
                left_walk.push((add2([fl.p1[0], fl.p1[1]], mul2(left_n, lat)), fl.p1[2] + base_off));
            }
            if want_right {
                right_walk.push((sub2([fl.p0[0], fl.p0[1]], mul2(left_n, lat)), fl.p0[2] + base_off));
                right_walk.push((sub2([fl.p1[0], fl.p1[1]], mul2(left_n, lat)), fl.p1[2] + base_off));
            }
        }
        for walk in [left_walk, right_walk] {
            if walk.len() < 2 {
                continue;
            }
            if let Some(st) = host_stair {
                let plan: Vec<[f64; 2]> = walk.iter().map(|(p, _)| *p).collect();
                let fb = lvl_z_opt.unwrap_or(walk[0].1) + base_off;
                chains.push(follow_stair_ground(st, &plan, base_off, fb, spec));
            } else {
                chains.push(walk);
            }
        }
        return chains;
    }

    Vec::new()
}

// -----------------------------------------------------------------------------
// BIMCraft railing path solver & mitred sweep (exact port of railings/path.rs)
// -----------------------------------------------------------------------------

fn section_depth(shape: PartShape, width: f64, depth: f64) -> f64 {
    match shape {
        PartShape::Circle => width,
        PartShape::Rectangle if depth > 0.0 => depth,
        PartShape::Rectangle => width,
    }
}

fn circle_profile(r: f64) -> Vec<(f64, f64)> {
    (0..CIRCLE_SIDES)
        .map(|k| {
            let t = std::f64::consts::TAU * k as f64 / CIRCLE_SIDES as f64;
            (r * t.cos(), r * t.sin())
        })
        .collect()
}

fn rect_profile(w: f64, d: f64) -> Vec<(f64, f64)> {
    let (a, b) = (w / 2.0, d / 2.0);
    vec![(a, -b), (a, b), (-a, b), (-a, -b)]
}

fn rail_paths(line: &[([f64; 2], f64)], r: &RailSpec, apart: bool) -> Vec<Vec<[f64; 3]>> {
    if !apart {
        return vec![rail_path(line, r)];
    }
    let mut out = Vec::new();
    let mut from = 0usize;
    for i in 0..line.len().saturating_sub(1) {
        let (a, b) = (line[i], line[i + 1]);
        if dist2(a.0, b.0) <= 1.0 + 1e-9 && (a.1 - b.1).abs() > 1.0 {
            if let Some(piece) = line.get(from..=i).filter(|p| p.len() >= 2) {
                out.push(rail_path(piece, r));
            }
            from = i + 1;
        }
    }
    if let Some(piece) = line.get(from..).filter(|p| p.len() >= 2) {
        out.push(rail_path(piece, r));
    }
    out
}

fn rail_path(line: &[([f64; 2], f64)], r: &RailSpec) -> Vec<[f64; 3]> {
    let d = section_depth(r.shape, r.width_mm, r.depth_mm);
    let raw: Vec<[f64; 3]> = line
        .iter()
        .map(|&(p, z)| [p[0], p[1], z + r.height_mm - d / 2.0])
        .collect();
    let kept = lowered(&simplify_path(&raw), d / 2.0);
    round_path(
        &kept,
        r.corner_mm,
        r.bend_mm,
        if r.shape == PartShape::Circle {
            r.width_mm
        } else {
            r.width_mm.max(d)
        },
    )
}

fn extend_path(path: &[[f64; 3]], start: f64, end: f64) -> Vec<[f64; 3]> {
    let mut out = path.to_vec();
    let way = |a: [f64; 3], q: Option<&[f64; 3]>| q.map(|q| unit2(sub2([q[0], q[1]], [a[0], a[1]])));
    let off = |a: [f64; 3]| move |q: &&[f64; 3]| dist2([q[0], q[1]], [a[0], a[1]]) > 1e-6;
    if start > 0.0 {
        if let Some(&a) = path.first() {
            if let Some(u) = way(a, path.iter().find(off(a))) {
                out.insert(0, [a[0] - u[0] * start, a[1] - u[1] * start, a[2]]);
            }
        }
    }
    if end > 0.0 {
        if let Some(&a) = path.last() {
            if let Some(u) = way(a, path.iter().rev().find(off(a))) {
                out.push([a[0] - u[0] * end, a[1] - u[1] * end, a[2]]);
            }
        }
    }
    out
}

fn lowered(pts: &[[f64; 3]], half: f64) -> Vec<[f64; 3]> {
    let drop = |i: usize| -> Option<f64> {
        let (a, b) = (*pts.get(i)?, *pts.get(i + 1)?);
        let run = dist2([a[0], a[1]], [b[0], b[1]]);
        let k = if run > 1e-6 {
            len3(sub3(b, a)) / run
        } else {
            f64::INFINITY
        };
        Some(if k > 2.0 { 0.0 } else { half * (k - 1.0) })
    };
    let grade = |i: usize| -> Option<f64> {
        let (a, b) = (*pts.get(i)?, *pts.get(i + 1)?);
        let run = dist2([a[0], a[1]], [b[0], b[1]]);
        (run > 1e-6)
            .then(|| (b[2] - a[2]) / run)
            .filter(|g| g.abs() <= 2.0)
    };
    (0..pts.len())
        .filter_map(|j| {
            let p = *pts.get(j)?;
            let before = j.checked_sub(1);
            match (before.and_then(drop), drop(j)) {
                (Some(da), Some(db)) => {
                    let (Some(ga), Some(gb)) = (before.and_then(grade), grade(j)) else {
                        return Some([p[0], p[1], p[2] - da.max(db)]);
                    };
                    let (a, b) = (*pts.get(j - 1)?, *pts.get(j + 1)?);
                    let u = unit2(sub2([p[0], p[1]], [a[0], a[1]]));
                    let v = unit2(sub2([b[0], b[1]], [p[0], p[1]]));
                    if (ga - gb).abs() < 1e-9 || dot2(u, v) < 0.99995 {
                        return Some([p[0], p[1], p[2] - da.max(db)]);
                    }
                    let reach =
                        dist2([p[0], p[1]], [a[0], a[1]]).min(dist2([b[0], b[1]], [p[0], p[1]]))
                            / 2.0;
                    let t = ((da - db) / (ga - gb)).clamp(-reach, reach);
                    let at = add2([p[0], p[1]], mul2(u, t));
                    Some([at[0], at[1], p[2] - da + ga * t])
                }
                (Some(x), None) | (None, Some(x)) => Some([p[0], p[1], p[2] - x]),
                (None, None) => Some(p),
            }
        })
        .collect()
}

fn simplify_path(pts: &[[f64; 3]]) -> Vec<[f64; 3]> {
    let mut out: Vec<[f64; 3]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if out.last().is_none_or(|&q| len3(sub3(p, q)) > 1e-6) {
            out.push(p);
        }
    }
    let n = out.len();
    if n < 3 {
        return out;
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    for i in 1..n - 1 {
        let (a, b, c) = (out[i - 1], out[i], out[i + 1]);
        let u = unit2(sub2([b[0], b[1]], [a[0], a[1]]));
        let v = unit2(sub2([c[0], c[1]], [b[0], b[1]]));
        if dot2(u, v) < 0.99995 && len2(u) > 0.0 && len2(v) > 0.0 {
            keep[i] = true;
        }
    }
    let fixed: Vec<usize> = (0..n).filter(|&i| keep[i]).collect();
    for w in fixed.windows(2) {
        let &[a, b] = w else { continue };
        let mut stack = vec![(a, b)];
        while let Some((a, b)) = stack.pop() {
            let (pa, pb) = (out[a], out[b]);
            let ab = sub3(pb, pa);
            let ab2 = dot3(ab, ab);
            let far = (a + 1..b)
                .map(|i| {
                    let p = out[i];
                    let t = if ab2 > 1e-12 {
                        (dot3(sub3(p, pa), ab) / ab2).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    (i, len3(sub3(p, add3(pa, mul3(ab, t)))))
                })
                .max_by(|x, y| x.1.total_cmp(&y.1));
            if let Some((i, d)) = far {
                if d > RAIL_STRAY_MM {
                    keep[i] = true;
                    stack.push((a, i));
                    stack.push((i, b));
                }
            }
        }
    }
    out.into_iter()
        .zip(keep)
        .filter(|(_, k)| *k)
        .map(|(p, _)| p)
        .collect()
}

fn round_path(pts: &[[f64; 3]], corner: f64, bend: f64, thick: f64) -> Vec<[f64; 3]> {
    let n = pts.len();
    if n < 3 || (corner <= 0.0 && bend <= 0.0) {
        return pts.to_vec();
    }
    let mut out = Vec::with_capacity(n * 4);
    out.push(pts[0]);
    for i in 1..n - 1 {
        let (a, b, c) = (pts[i - 1], pts[i], pts[i + 1]);
        let (u, v) = (unit3(sub3(b, a)), unit3(sub3(c, b)));
        let turns = dot2(
            unit2(sub2([b[0], b[1]], [a[0], a[1]])),
            unit2(sub2([c[0], c[1]], [b[0], b[1]])),
        ) < 0.99995;
        let radius = if turns { corner } else { bend };
        let angle = dot3(u, v).clamp(-1.0, 1.0).acos();
        if radius <= 0.0 || angle < 1e-3 || angle > std::f64::consts::PI - 0.05 {
            out.push(b);
            continue;
        }
        let reach = (radius * (angle / 2.0).tan())
            .min(len3(sub3(b, a)) / 2.0)
            .min(len3(sub3(c, b)) / 2.0);
        let r = reach / (angle / 2.0).tan();
        if r < thick / 2.0 {
            out.push(b);
            continue;
        }
        let (start, end) = (sub3(b, mul3(u, reach)), add3(b, mul3(v, reach)));
        let inward = unit3(sub3(v, u));
        let centre = add3(b, mul3(inward, r / (angle / 2.0).cos()));
        let (from, to) = (sub3(start, centre), sub3(end, centre));
        let steps = (angle / RAIL_ARC_STEP_RAD).ceil().max(1.0) as usize;
        for k in 0..=steps {
            let t = k as f64 / steps as f64;
            let wa = ((1.0 - t) * angle).sin() / angle.sin();
            let wb = (t * angle).sin() / angle.sin();
            out.push(add3(centre, add3(mul3(from, wa), mul3(to, wb))));
        }
    }
    out.push(pts[n - 1]);
    out
}

fn sweep_mesh(path: &[[f64; 3]], profile: &[(f64, f64)]) -> Option<RawMesh> {
    if profile.len() < 3 {
        return None;
    }
    let mut pts: Vec<[f64; 3]> = Vec::with_capacity(path.len());
    for &p in path {
        if pts.last().is_none_or(|&q| len3(sub3(p, q)) > 1e-6) {
            pts.push(p);
        }
    }
    if pts.len() < 2 {
        return None;
    }
    let mut frames: Vec<([f64; 3], [f64; 3], [f64; 3])> = Vec::with_capacity(pts.len() - 1);
    let mut across_was = [0.0, 1.0, 0.0];
    for w in pts.windows(2) {
        let d = unit3(sub3(w[1], w[0]));
        let flat = [-d[1], d[0], 0.0];
        let across = if len3(flat) > 1e-3 {
            unit3(flat)
        } else {
            across_was
        };
        across_was = across;
        frames.push((d, across, unit3(cross3(d, across))));
    }

    let ring_at = |p: [f64; 3], f: ([f64; 3], [f64; 3], [f64; 3]), normal: Option<[f64; 3]>| -> Vec<[f64; 3]> {
        profile
            .iter()
            .map(|&(a, b)| {
                let o = add3(mul3(f.1, a), mul3(f.2, b));
                let at = add3(p, o);
                match normal {
                    Some(n) if dot3(n, f.0).abs() > 1e-6 => {
                        add3(at, mul3(f.0, -dot3(n, o) / dot3(n, f.0)))
                    }
                    _ => at,
                }
            })
            .collect()
    };
    let halving = |a: Option<&([f64; 3], [f64; 3], [f64; 3])>,
                   b: Option<&([f64; 3], [f64; 3], [f64; 3])>|
     -> Option<[f64; 3]> { Some(unit3(add3(a?.0, b?.0))) };

    type SweepSectionPair = (Vec<[f64; 3]>, Vec<[f64; 3]>);
    let parts: Vec<SweepSectionPair> = (0..frames.len())
        .map(|j| {
            let (f, p, q) = (frames[j], pts[j], pts[j + 1]);
            let before = j.checked_sub(1).and_then(|i| frames.get(i));
            (
                ring_at(p, f, halving(before, Some(&f))),
                ring_at(q, f, halving(Some(&f), frames.get(j + 1))),
            )
        })
        .collect();

    let (first, last) = (parts.first()?, parts.last()?);
    let n = profile.len();
    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut tris: Vec<[u32; 3]> = Vec::new();

    let push_cap = |verts: &mut Vec<[f64; 3]>, tris: &mut Vec<[u32; 3]>, r: &[[f64; 3]], forward: bool| {
        let c = mul3(
            r.iter().fold([0.0; 3], |s, &q| add3(s, q)),
            1.0 / n as f64,
        );
        let ci = verts.len() as u32;
        verts.push(c);
        let base = verts.len() as u32;
        verts.extend_from_slice(r);
        for k in 0..n {
            let k0 = base + k as u32;
            let k1 = base + ((k + 1) % n) as u32;
            if forward {
                tris.push([ci, k0, k1]);
            } else {
                tris.push([ci, k1, k0]);
            }
        }
    };

    push_cap(&mut verts, &mut tris, &first.0, false);
    push_cap(&mut verts, &mut tris, &last.1, true);
    for w in parts.windows(2) {
        let (a, b) = (&w[0].1, &w[1].0);
        if a.iter().zip(b).any(|(p, q)| len3(sub3(*p, *q)) > 1e-6) {
            push_cap(&mut verts, &mut tris, a, true);
            push_cap(&mut verts, &mut tris, b, false);
        }
    }
    for (ra, rb) in &parts {
        let ba = verts.len() as u32;
        verts.extend_from_slice(ra);
        let bb = verts.len() as u32;
        verts.extend_from_slice(rb);
        for k in 0..n {
            let kn = (k + 1) % n;
            let a0 = ba + k as u32;
            let a1 = ba + kn as u32;
            let b0 = bb + k as u32;
            let b1 = bb + kn as u32;
            tris.push([a0, a1, b0]);
            tris.push([a1, b1, b0]);
        }
    }
    (!tris.is_empty()).then_some((verts, tris))
}

fn vertical_tube_mesh(center: [f64; 2], radius: f64, z0: f64, z1: f64) -> Option<RawMesh> {
    if radius <= 1e-6 || z1 - z0 <= 1e-6 {
        return None;
    }
    let n = CIRCLE_SIDES;
    let mut verts = Vec::with_capacity(2 * n + 2);
    let mut tris = Vec::with_capacity(4 * n);
    let bot_c = 0u32;
    verts.push([center[0], center[1], z0]);
    let top_c = 1u32;
    verts.push([center[0], center[1], z1]);
    let bot_ring = 2u32;
    for k in 0..n {
        let t = std::f64::consts::TAU * k as f64 / n as f64;
        verts.push([center[0] + radius * t.cos(), center[1] + radius * t.sin(), z0]);
    }
    let top_ring = bot_ring + n as u32;
    for k in 0..n {
        let t = std::f64::consts::TAU * k as f64 / n as f64;
        verts.push([center[0] + radius * t.cos(), center[1] + radius * t.sin(), z1]);
    }
    for k in 0..n {
        let kn = ((k + 1) % n) as u32;
        let b0 = bot_ring + k as u32;
        let b1 = bot_ring + kn;
        let t0 = top_ring + k as u32;
        let t1 = top_ring + kn;
        // Bottom cap (-Z)
        tris.push([bot_c, b1, b0]);
        // Top cap (+Z)
        tris.push([top_c, t0, t1]);
        // Side quad (outward)
        tris.push([b0, b1, t1]);
        tris.push([b0, t1, t0]);
    }
    Some((verts, tris))
}

fn sloped_quad_prism_mesh(ring: [[f64; 2]; 4], z_bot: [f64; 4], z_top: [f64; 4]) -> Option<RawMesh> {
    let mut verts = Vec::with_capacity(8);
    for i in 0..4 {
        verts.push([ring[i][0], ring[i][1], z_bot[i]]);
    }
    for i in 0..4 {
        verts.push([ring[i][0], ring[i][1], z_top[i]]);
    }
    // Ensure ring is CCW in XY so bottom is -Z, top is +Z, sides are outward.
    let area2 = (ring[1][0] - ring[0][0]) * (ring[2][1] - ring[0][1])
        - (ring[1][1] - ring[0][1]) * (ring[2][0] - ring[0][0]);
    if area2.abs() < 1e-6 {
        return None;
    }
    let mut tris = Vec::with_capacity(12);
    if area2 > 0.0 {
        tris.push([0, 3, 2]);
        tris.push([0, 2, 1]);
        tris.push([4, 5, 6]);
        tris.push([4, 6, 7]);
        for i in 0..4u32 {
            let j = (i + 1) % 4;
            tris.push([i, j, 4 + j]);
            tris.push([i, 4 + j, 4 + i]);
        }
    } else {
        tris.push([0, 1, 2]);
        tris.push([0, 2, 3]);
        tris.push([4, 7, 6]);
        tris.push([4, 6, 5]);
        for i in 0..4u32 {
            let j = (i + 1) % 4;
            tris.push([i, 4 + j, j]);
            tris.push([i, 4 + i, 4 + j]);
        }
    }
    Some((verts, tris))
}

// -----------------------------------------------------------------------------
// Post & baluster placement, nosing line, and stair height transition envelope
// -----------------------------------------------------------------------------

fn inside(a: f64, b: f64, spacing: f64) -> Vec<f64> {
    if spacing <= 0.0 || b - a <= spacing {
        return Vec::new();
    }
    let n = ((b - a) / spacing - 1e-9).ceil().min(MAX_BALUSTERS) as usize;
    (1..n).map(|i| a + (b - a) * i as f64 / n as f64).collect()
}

fn placing(a: f64, z: f64, b: &PostSpec) -> Vec<f64> {
    if z < a {
        return Vec::new();
    }
    let mid = (a + z) / 2.0;
    let first = match b.justify {
        Placing::Start => a + b.shift_mm,
        Placing::End => z - b.shift_mm,
        Placing::Centre | Placing::Spread => mid + b.shift_mm,
    };
    if b.single || b.spacing_mm <= 0.0 {
        return (first >= a - 1e-6 && first <= z + 1e-6)
            .then_some(first)
            .into_iter()
            .collect();
    }
    let step = b.spacing_mm;
    let back = ((first - a) / step).floor().max(0.0);
    let from = first - back * step;
    let n = (((z - from) / step).floor() + 1.0).clamp(0.0, MAX_BALUSTERS) as usize;
    (0..n)
        .map(|k| from + k as f64 * step)
        .filter(|s| *s >= a - 1e-6 && *s <= z + 1e-6)
        .collect()
}

fn post_places(
    p: &PostSpec,
    depth: f64,
    line: &RailLine,
    stations: &[f64],
    stretches: &[Stretch],
) -> Vec<f64> {
    let len = line.length();
    let half = depth / 2.0;
    let over = |s: f64| stretches.iter().find(|x| s >= x.from - 1e-6 && s <= x.to + 1e-6);
    let mut fixed: Vec<f64> = Vec::new();
    if !p.skip_ends {
        fixed.extend([0.0, len]);
    }
    for &c in stations.iter().filter(|c| **c > 1e-6 && **c < len - 1e-6) {
        match over(c) {
            Some(x) if x.is_landing() && p.skip_landings => {}
            Some(x) if x.is_step() => {}
            _ => fixed.push(c),
        }
    }
    if !p.skip_landings {
        for x in stretches.iter().filter(|x| x.is_landing()) {
            if x.to - x.from <= 2.0 * depth + 20.0 {
                let corner = stations.iter().copied().find(|c| *c > x.from && *c < x.to);
                fixed.push(corner.unwrap_or((x.from + x.to) / 2.0));
            } else {
                fixed.extend([x.from + half, x.to - half]);
            }
        }
    }
    let mut flights: Vec<Vec<f64>> = Vec::new();
    for (i, x) in stretches.iter().enumerate() {
        if !x.is_step() {
            continue;
        }
        let mid = (x.from + x.to) / 2.0;
        let joined = i
            .checked_sub(1)
            .and_then(|j| stretches.get(j))
            .is_some_and(|y| y.is_step() && (y.to - x.from).abs() < 1e-3);
        match flights.last_mut() {
            Some(f) if joined => f.push(mid),
            _ => flights.push(vec![mid]),
        }
    }
    if p.flight_ends {
        for f in &flights {
            if let Some(&first) = f.first() {
                fixed.push(first);
            }
            if let Some(&last) = f.last() {
                fixed.push(last);
            }
        }
    }
    fixed.sort_by(f64::total_cmp);
    fixed.dedup_by(|a, b| (*a - *b).abs() < depth.max(1.0));
    let mut here = fixed.clone();
    if p.steps > 0 {
        let mut k = 0;
        let mut count = 0;
        for &s in flights.iter().flatten() {
            let mut on_post = false;
            while let Some(&f) = fixed.get(k) {
                if f > s + half.max(1.0) {
                    break;
                }
                on_post |= (f - s).abs() <= half.max(1.0);
                count = 0;
                k += 1;
            }
            if on_post {
                continue;
            }
            count += 1;
            if count == p.steps as usize {
                here.push(s);
                count = 0;
            }
        }
    }
    here.sort_by(f64::total_cmp);
    here.dedup_by(|a, b| (*a - *b).abs() < depth.max(1.0));
    let mut filled = here.clone();
    for w in here.windows(2) {
        let &[a, b] = w else { continue };
        if p.steps > 0 && over((a + b) / 2.0).is_some_and(Stretch::is_step) {
            continue;
        }
        filled.extend(inside(a, b, p.spacing_mm));
    }
    filled.sort_by(f64::total_cmp);
    filled
        .into_iter()
        .filter(|s| *s >= -1e-6 && *s <= len + 1e-6)
        .collect()
}

fn nosed(all: &[Stretch], i: usize) -> (f64, f64) {
    let Some(x) = all.get(i) else { return (0.0, 0.0) };
    let side = |j: Option<usize>| -> Option<f64> {
        let y = all.get(j?)?;
        y.under.is_some().then_some(y.z.max(x.z))
    };
    let next = |j: usize, k: usize| -> Option<f64> {
        let (y, z) = (all.get(j)?, all.get(k)?);
        let w = all.get(i)?;
        (y.is_step() && z.under.is_some() && y.to - y.from > 1.0).then(|| {
            let far = z.z.max(y.z);
            let near = w.z.max(y.z);
            (far - near) / (y.to - y.from)
        })
    };
    let len = x.to - x.from;
    let (a, b) = (side(i.checked_sub(1)), side(Some(i + 1)));
    match (a, b) {
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => {
            let k = i.checked_sub(2).and_then(|k| next(i - 1, k)).map(|g| -g);
            (
                a,
                k.map_or(
                    if a > x.z + 0.5 { x.z } else { x.z + x.rise },
                    |g| a + g * len,
                ),
            )
        }
        (None, Some(b)) => {
            let k = next(i + 1, i + 2);
            (
                k.map_or(
                    if b > x.z + 0.5 { x.z } else { x.z + x.rise },
                    |g| b - g * len,
                ),
                b,
            )
        }
        (None, None) => (x.z, x.z),
    }
}

fn nosing_line_z(line: &RailLine, stretches: &[Stretch], s: f64) -> Option<f64> {
    let i = stretches
        .iter()
        .position(|x| s >= x.from - 1e-6 && s <= x.to + 1e-6)?;
    let x = stretches.get(i)?;
    match x.under? {
        Under::Step(..) => {
            let (za, zb) = nosed(stretches, i);
            let k = if x.to - x.from > 1e-9 {
                ((s - x.from) / (x.to - x.from)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            Some(za + (zb - za) * k)
        }
        Under::Landing(..) => Some(x.z),
    }
    .or_else(|| line.point(s).map(|(_, z, _)| z))
}

type FollowPoint = ([f64; 2], f64, bool);
type Walked = (Vec<(usize, f64)>, Option<(usize, FollowPoint)>);

fn envelope(mut line: Vec<FollowPoint>, steepest: f64, extra: f64) -> Vec<FollowPoint> {
    let n = line.len();
    let mut along = vec![0.0; n];
    for i in 1..n {
        along[i] = along[i - 1] + dist2(line[i].0, line[i - 1].0);
    }
    let z: Vec<f64> = line.iter().map(|q| q.1).collect();
    let jumps: Vec<usize> = (0..n.saturating_sub(1))
        .filter(|&i| {
            let run = along[i + 1] - along[i];
            run > 1e-6 && (z[i + 1] - z[i]).abs() > 2.0 * steepest * run + 1.0
        })
        .collect();
    let mut inserts: Vec<(usize, FollowPoint)> = Vec::new();
    for i in jumps {
        let up = z[i + 1] > z[i];
        let (high, beyond) = if up { (i + 1, i + 2) } else { (i, i.wrapping_sub(1)) };
        let (Some(&zh), Some(&sh)) = (z.get(high), along.get(high)) else { continue };
        let fall = match (z.get(beyond), along.get(beyond)) {
            (Some(&zb), Some(&sb)) if (sb - sh).abs() > 1e-6 => (zb - zh) / (sb - sh).abs(),
            _ => 0.0,
        };
        let step = (z[i + 1] - z[i]).abs();
        let going = step / steepest.max(1e-9);
        let reach = 1.5 * going;
        let order: Vec<usize> = if up {
            (0..=i).rev().collect()
        } else {
            (i + 1..n).collect()
        };
        let walk = |(rate, own): (f64, bool)| -> Option<Walked> {
            let mut raised = Vec::new();
            let mut before: Option<usize> = None;
            for &j in &order {
                let away = (along[j] - sh).abs();
                let e = zh - rate * away;
                if e > z[j] + 1e-9 {
                    if if own { e - z[j] > extra + 1e-6 } else { away > reach } {
                        return None;
                    }
                    raised.push((j, e));
                    before = Some(j);
                    continue;
                }
                let meet = before.map(|k| {
                    let (dj, dk) = (e - z[j], zh - rate * (along[k] - sh).abs() - z[k]);
                    let t = if (dk - dj).abs() > 1e-12 {
                        -dj / (dk - dj)
                    } else {
                        0.0
                    };
                    (
                        j.max(k),
                        (lerp2(line[j].0, line[k].0, t), z[j] + (z[k] - z[j]) * t, false),
                    )
                });
                return Some((raised, meet));
            }
            Some((raised, None))
        };
        let run_on = (fall > 1e-3 && step <= extra + 1e-6).then_some((fall, true));
        let found = run_on
            .into_iter()
            .chain([2.0, 3.0, 5.0, 8.0].map(|k| (k * steepest, false)))
            .find_map(walk);
        if let Some((raised, meet)) = found {
            for (j, e) in raised {
                if let Some(q) = line.get_mut(j) {
                    q.1 = q.1.max(e);
                }
            }
            if let Some(m) = meet {
                inserts.push(m);
            }
        }
    }
    inserts.sort_by_key(|q| std::cmp::Reverse(q.0));
    for (at, point) in inserts {
        line.insert(at.min(line.len()), point);
    }
    line
}

fn upright(line: Vec<FollowPoint>, overhang: f64) -> Vec<FollowPoint> {
    let n = line.len();
    let mut along = vec![0.0; n];
    for i in 1..n {
        along[i] = along[i - 1] + dist2(line[i].0, line[i - 1].0);
    }
    let total = along.last().copied().unwrap_or(0.0);
    let mut jumps: Vec<(f64, (f64, f64), f64, f64)> = Vec::new();
    for i in 1..n {
        let (q, p) = (&line[i - 1], &line[i]);
        if dist2(p.0, q.0) <= 1.0 + 1e-9 && (p.1 - q.1).abs() > 1.0 {
            let mid = (along[i - 1] + along[i]) / 2.0;
            let at = if p.1 > q.1 {
                mid - overhang
            } else {
                mid + overhang
            };
            let at = at.clamp(JUMP_MM, (total - JUMP_MM).max(JUMP_MM));
            let held = if at < mid { (at, mid) } else { (mid, at) };
            jumps.push((at, held, q.1, p.1));
        }
    }
    if jumps.is_empty() || overhang <= 0.0 {
        return line;
    }
    let point = |s: f64| -> ([f64; 2], [f64; 2]) {
        let k = along
            .partition_point(|a| *a <= s)
            .clamp(1, n.saturating_sub(1).max(1));
        let (Some(&(a, ..)), Some(&(b, ..))) = (line.get(k - 1), line.get(k)) else {
            return ([0.0, 0.0], [1.0, 0.0]);
        };
        let sa = along.get(k - 1).copied().unwrap_or(0.0);
        let sb = along.get(k).copied().unwrap_or(0.0);
        let t = if sb > sa { (s - sa) / (sb - sa) } else { 0.0 };
        (lerp2(a, b, t), unit2(sub2(b, a)))
    };
    let mut out: Vec<FollowPoint> = Vec::with_capacity(n + 2 * jumps.len());
    let mut next = jumps.iter().peekable();
    for (i, &(p, z, own)) in line.iter().enumerate() {
        let s = along[i];
        while let Some(&&(at, _, before, after)) = next.peek() {
            if at > s {
                break;
            }
            let (q, u) = point(at);
            out.push((sub2(q, mul2(u, JUMP_MM / 2.0)), before, false));
            out.push((add2(q, mul2(u, JUMP_MM / 2.0)), after, false));
            next.next();
        }
        let z = jumps.iter().fold(z, |z, &(_, (lo, hi), before, after)| {
            if s > lo - 1e-9 && s < hi + 1e-9 {
                z.max(before.max(after))
            } else {
                z
            }
        });
        out.push((p, z, own));
    }
    out
}

fn straighten(line: &[FollowPoint], extra: f64) -> Vec<([f64; 2], f64)> {
    let n = line.len();
    let pts: Vec<([f64; 2], f64)> = line.iter().map(|&(p, z, _)| (p, z)).collect();
    if n < 3 {
        return pts;
    }
    let mut at = vec![0.0; n];
    for i in 1..n {
        at[i] = at[i - 1] + dist2(pts[i].0, pts[i - 1].0);
    }
    let is_upright =
        |i: usize| dist2(pts[i].0, pts[i + 1].0) <= 1.0 + 1e-9 && (pts[i].1 - pts[i + 1].1).abs() > 1.0;
    let turns = |i: usize| {
        let u = unit2(sub2(pts[i].0, pts[i - 1].0));
        let v = unit2(sub2(pts[i + 1].0, pts[i].0));
        i + 1 < n && dot2(u, v) < 0.9998
    };
    let mut out = vec![pts[0]];
    let (mut start, mut zs) = (0usize, pts[0].1);
    while start < n - 1 {
        if is_upright(start) {
            start += 1;
            zs = pts[start].1;
            out.push(pts[start]);
            continue;
        }
        let (mut lo, mut hi) = (f64::MIN, f64::MAX);
        let (mut end, mut slope) = (start + 1, 0.0);
        for j in start + 1..n {
            if j > start + 1 && is_upright(j - 1) {
                break;
            }
            let ds = at[j] - at[start];
            if ds <= 1e-9 {
                continue;
            }
            let nlo = lo.max((pts[j].1 - zs) / ds);
            let nhi = hi.min((pts[j].1 + extra - zs) / ds);
            if nlo > nhi + 1e-9 && j > start + 1 {
                break;
            }
            lo = nlo;
            hi = nhi.max(nlo);
            end = j;
            slope = nlo;
            if j + 1 < n && turns(j) {
                break;
            }
        }
        let z = zs + slope * (at[end] - at[start]);
        out.push((pts[end].0, z.max(pts[end].1)));
        start = end;
        zs = z.max(pts[end].1);
    }
    out
}

// -----------------------------------------------------------------------------
// Small 2D/3D math & JSON helpers
// -----------------------------------------------------------------------------

fn parse_shape(s: Option<&str>) -> PartShape {
    match s.unwrap_or("rectangle").trim().to_ascii_lowercase().as_str() {
        "circle" | "round" => PartShape::Circle,
        _ => PartShape::Rectangle,
    }
}

fn num_f64(v: Option<&Value>, default: f64) -> f64 {
    v.and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(default)
}

fn pt2_z_mm(v: &Value, scale: f64) -> Option<([f64; 2], Option<f64>)> {
    let arr = v.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()? * scale;
    let y = arr[1].as_f64()? * scale;
    let z = arr.get(2).and_then(Value::as_f64).map(|zv| zv * scale);
    Some(([x, y], z))
}

fn resolve_stair_base_z(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    fallback_z: Option<f64>,
) -> f64 {
    let lvl_z = el
        .get("level")
        .and_then(Value::as_str)
        .and_then(|l| level_z.get(&l.trim().to_lowercase()).copied());
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    if let Some(lz) = lvl_z {
        lz + base_off
    } else {
        fallback_z.unwrap_or(0.0) + base_off
    }
}

fn add2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] { [a[0] + b[0], a[1] + b[1]] }
fn sub2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] { [a[0] - b[0], a[1] - b[1]] }
fn mul2(a: [f64; 2], k: f64) -> [f64; 2] { [a[0] * k, a[1] * k] }
fn dot2(a: [f64; 2], b: [f64; 2]) -> f64 { a[0] * b[0] + a[1] * b[1] }
fn len2(a: [f64; 2]) -> f64 { a[0].hypot(a[1]) }
fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 { (a[0] - b[0]).hypot(a[1] - b[1]) }
fn unit2(a: [f64; 2]) -> [f64; 2] { let l = len2(a); if l > 1e-12 { [a[0] / l, a[1] / l] } else { [0.0, 0.0] } }
fn perp2(a: [f64; 2]) -> [f64; 2] { [-a[1], a[0]] }
fn lerp2(a: [f64; 2], b: [f64; 2], t: f64) -> [f64; 2] { [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t] }
fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] { [a[0] + b[0], a[1] + b[1], a[2] + b[2]] }
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] { [a[0] - b[0], a[1] - b[1], a[2] - b[2]] }
fn mul3(a: [f64; 3], k: f64) -> [f64; 3] { [a[0] * k, a[1] * k, a[2] * k] }
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] { [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]] }
fn len3(a: [f64; 3]) -> f64 { dot3(a, a).sqrt() }
fn unit3(a: [f64; 3]) -> [f64; 3] { let l = len3(a); if l > 1e-12 { mul3(a, 1.0 / l) } else { [0.0; 3] } }

fn point_in_poly(ring: &[[f64; 2]], p: [f64; 2]) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (ring[i], ring[j]);
        if dist_to_segment(p, a, b) < 1e-6 {
            return true;
        }
        if ((a[1] > p[1]) != (b[1] > p[1]))
            && (p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0])
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn dist_to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let ab = sub2(b, a);
    let ab2 = dot2(ab, ab);
    let t = if ab2 > 1e-12 {
        (dot2(sub2(p, a), ab) / ab2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    dist2(p, add2(a, mul2(ab, t)))
}

fn ramp_flights_ground_at(
    flights: &[HostFlightSegment],
    p: [f64; 2],
    lift: f64,
) -> Option<f64> {
    flights
        .iter()
        .filter_map(|fl| {
            let a = [fl.p0[0], fl.p0[1]];
            let b = [fl.p1[0], fl.p1[1]];
            let ab = sub2(b, a);
            let ab2 = dot2(ab, ab);
            let k = if ab2 > 1e-12 {
                (dot2(sub2(p, a), ab) / ab2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let proj = add2(a, mul2(ab, k));
            let d = dist2(p, proj);
            let half = fl.width_mm * 0.5;
            (d <= half + NEAR_RUN_MM).then_some((d, fl.p0[2] + (fl.p1[2] - fl.p0[2]) * k + lift))
        })
        .min_by(|x, y| x.0.total_cmp(&y.0))
        .map(|(_, z)| z)
}

fn edge_distance(ring: &[[f64; 2]], p: [f64; 2]) -> f64 {
    let n = ring.len();
    if n < 2 {
        return f64::MAX;
    }
    (0..n)
        .map(|k| dist_to_segment(p, ring[k], ring[(k + 1) % n]))
        .fold(f64::MAX, f64::min)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csg::{mesh_is_closed, mesh_signed_volume};

    fn bbox(m: &RawMesh) -> [f64; 6] {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for v in &m.0 {
            for k in 0..3 {
                lo[k] = lo[k].min(v[k]);
                hi[k] = hi[k].max(v[k]);
            }
        }
        [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]]
    }

    #[test]
    fn arc185_typed_legacy_railing_matches_analytical_bbox_and_volume() {
        let spec = RailingTypeSpec {
            height_mm: 1000.0,
            spacing_mm: 120.0,
            ..RailingTypeSpec::default()
        };
        let el = json!({
            "sync_key": "railing/path_01",
            "kind": "railing",
            "level": "L1",
            "base_offset": 200.0,
            "path": [
                { "type": "line", "start": [0.0, 10000.0, 0.0], "end": [4000.0, 10000.0, 0.0] },
                { "type": "line", "start": [4000.0, 10000.0, 0.0], "end": [4000.0, 13000.0, 0.0] }
            ]
        });
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);
        let mesh = build_typed_railing_mesh(&el, 1.0, &lvl_z, None, &spec, None).expect("mesh");
        assert!(mesh_is_closed(&mesh), "typed railing mesh must be watertight");
        let bb = bbox(&mesh);
        assert!((bb[0] - (-10.0)).abs() < 0.1, "min_x={}", bb[0]);
        assert!((bb[1] - 9975.0).abs() < 0.1, "min_y={}", bb[1]);
        assert!((bb[2] - 200.0).abs() < 0.1, "min_z={}", bb[2]);
        assert!((bb[3] - 4025.0).abs() < 0.1, "max_x={}", bb[3]);
        assert!((bb[4] - 13010.0).abs() < 0.1, "max_y={}", bb[4]);
        assert!((bb[5] - 1200.0).abs() < 0.1, "max_z={}", bb[5]);
        assert!(mesh_signed_volume(&mesh) > 3e7);
    }

    #[test]
    fn arc185_panel_and_multi_rail_and_circle_posts_are_watertight() {
        let spec = RailingTypeSpec {
            height_mm: 1000.0,
            rails: vec![
                RailSpec {
                    name: "Top Rail".to_string(),
                    shape: PartShape::Circle,
                    width_mm: 50.0,
                    depth_mm: 50.0,
                    height_mm: 1000.0,
                    extend_start_mm: 100.0,
                    extend_end_mm: 100.0,
                    ..RailSpec::default()
                },
                RailSpec {
                    name: "Mid Rail".to_string(),
                    shape: PartShape::Rectangle,
                    width_mm: 40.0,
                    depth_mm: 20.0,
                    height_mm: 500.0,
                    offset_mm: 30.0,
                    ..RailSpec::default()
                },
            ],
            posts: vec![PostSpec {
                name: "Post".to_string(),
                kind: PostKind::Post,
                shape: PartShape::Circle,
                width_mm: 48.0,
                depth_mm: 48.0,
                spacing_mm: 1200.0,
                top_rail: Some("Top Rail".to_string()),
                ..PostSpec::default()
            }],
            panel: Some(PanelSpec {
                thickness_mm: 12.0,
                bottom_mm: 100.0,
                top_rail: Some("Top Rail".to_string()),
                top_gap_mm: 20.0,
                side_gap_mm: 20.0,
                ..PanelSpec::default()
            }),
            ..RailingTypeSpec::default()
        };
        let el = json!({
            "sync_key": "railing/glass_01",
            "kind": "railing",
            "level": "L1",
            "flip": true,
            "path": [
                { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2400.0, 0.0, 0.0] }
            ]
        });
        let lvl_z = HashMap::from([("l1".to_string(), 0.0)]);
        let mesh = build_typed_railing_mesh(&el, 1.0, &lvl_z, None, &spec, None).expect("mesh");
        assert!(mesh_is_closed(&mesh), "panel+circle railing must be watertight");
        let bb = bbox(&mesh);
        assert!((bb[0] - (-100.0)).abs() < 0.2, "extend_start min_x={}", bb[0]);
        assert!((bb[3] - 2500.0).abs() < 0.2, "extend_end max_x={}", bb[3]);
        // Flipped Mid Rail offset = -30 mm, width 40 mm -> min_y = -50 mm
        assert!((bb[1] - (-50.0)).abs() < 0.2, "flipped offset min_y={}", bb[1]);
        assert!(mesh_signed_volume(&mesh) > 1e7);
    }

    #[test]
    fn arc185_untyped_railing_keeps_legacy_defaults() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [{
                "sync_key": "railing/legacy",
                "kind": "railing",
                "level": "L1",
                "path": [{ "type": "line", "start": [0.0, 0.0, 0.0], "end": [2400.0, 0.0, 0.0] }]
            }]
        });
        let lvl_z = HashMap::from([("l1".to_string(), 0.0)]);
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);
        let el = &doc["elements"][0];
        let m_v03 = build_railing_mesh_v03(el, 1.0, &lvl_z, &ctx).expect("v03 mesh");
        let m_legacy = build_railing_mesh(el, 1.0, &lvl_z, None).expect("legacy mesh");
        assert_eq!(m_v03.0.len(), m_legacy.0.len());
        assert_eq!(m_v03.1.len(), m_legacy.1.len());
        assert!((mesh_signed_volume(&m_v03) - mesh_signed_volume(&m_legacy)).abs() < 1e-6);
    }

    #[test]
    fn arc185_stair_hosted_railing_stands_on_treads_and_matches_nosing_bbox() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "system_types": [{
                "kind": "railing",
                "name": "Guard - 1000mm",
                "height_mm": 1000.0,
                "thickness_mm": 50.0,
                "railing": {
                    "height_mm": 1000.0,
                    "spacing_mm": 120.0,
                    "rails": [{
                        "name": "Top Rail",
                        "width_mm": 50.0,
                        "depth_mm": 50.0,
                        "height_mm": 1000.0
                    }],
                    "posts": [{
                        "name": "Baluster",
                        "kind": "baluster",
                        "width_mm": 20.0,
                        "depth_mm": 20.0,
                        "spacing_mm": 120.0,
                        "top_rail": "Top Rail"
                    }]
                }
            }],
            "elements": [
                {
                    "sync_key": "stair/s1",
                    "kind": "stair",
                    "level": "L1",
                    "height": 1500.0,
                    "width": 1200.0,
                    "riser_count": 10,
                    "tread_depth": 300.0,
                    "runs": [{
                        "type": "straight",
                        "start": [0.0, 0.0, 0.0],
                        "end": [2700.0, 0.0, 0.0],
                        "width": 1200.0,
                        "riser_count": 10,
                        "base_elevation": 0.0
                    }]
                },
                {
                    "sync_key": "railing/s1_left",
                    "kind": "railing",
                    "level": "L1",
                    "type_name": "Guard - 1000mm",
                    "host_sync_key": "stair/s1",
                    "side": "left",
                    "path": [{
                        "type": "line",
                        "start": [0.0, 550.0, 150.0],
                        "end": [2700.0, 550.0, 1500.0]
                    }]
                }
            ]
        });
        let lvl_z = HashMap::from([("l1".to_string(), 0.0)]);
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);
        let mesh = build_railing_mesh_v03(&doc["elements"][1], 1.0, &lvl_z, &ctx).expect("mesh");
        assert!(mesh_is_closed(&mesh), "stair railing mesh must be watertight");
        let bb = bbox(&mesh);
        assert!((bb[0] - (-11.18)).abs() < 0.2, "min_x={}", bb[0]);
        assert!((bb[1] - 525.0).abs() < 0.1, "min_y={}", bb[1]);
        assert!((bb[2] - 150.0).abs() < 0.1, "min_z={}", bb[2]);
        assert!((bb[3] - 2711.18).abs() < 0.2, "max_x={}", bb[3]);
        assert!((bb[4] - 575.0).abs() < 0.1, "max_y={}", bb[4]);
        assert!((bb[5] - 2494.41).abs() < 0.2, "max_z={}", bb[5]);
        assert!(mesh_signed_volume(&mesh) > 1.5e7);
    }

    #[test]
    fn arc185_gooseneck_and_separate_transitions_are_watertight() {
        let ground = HostStairGround {
            runs: vec![
                StairRunGround {
                    start: [0.0, 0.0],
                    u: [1.0, 0.0],
                    length: 1200.0,
                    z: (0.0, 750.0),
                    risers: 5,
                    width: 1200.0,
                },
                StairRunGround {
                    start: [2400.0, 0.0],
                    u: [1.0, 0.0],
                    length: 1200.0,
                    z: (750.0, 1500.0),
                    risers: 5,
                    width: 1200.0,
                },
            ],
            pads: vec![StairPadGround {
                ring: vec![
                    [1200.0, -600.0],
                    [2400.0, -600.0],
                    [2400.0, 600.0],
                    [1200.0, 600.0],
                ],
                z: 750.0,
                tread: false,
            }],
            rise: 150.0,
        };
        let plan = [[0.0, 550.0], [3600.0, 550.0]];
        for transition in [
            RailingTransition::Continuous,
            RailingTransition::Gooseneck,
            RailingTransition::Separate,
        ] {
            let spec = RailingTypeSpec {
                height_mm: 1000.0,
                transition,
                rails: vec![RailSpec {
                    name: "Top Rail".to_string(),
                    width_mm: 50.0,
                    depth_mm: 50.0,
                    height_mm: 1000.0,
                    ..RailSpec::default()
                }],
                posts: vec![PostSpec {
                    name: "Post".to_string(),
                    kind: PostKind::Post,
                    width_mm: 50.0,
                    depth_mm: 50.0,
                    spacing_mm: 1200.0,
                    top_rail: Some("Top Rail".to_string()),
                    ..PostSpec::default()
                }],
                ..RailingTypeSpec::default()
            };
            let followed = follow_stair_ground(&ground, &plan, 0.0, 0.0, &spec);
            assert!(followed.len() >= 3);
            let mut segs = Vec::new();
            for w in followed.windows(2) {
                segs.push(json!({
                    "type": "line",
                    "start": [w[0].0[0], w[0].0[1], w[0].1],
                    "end": [w[1].0[0], w[1].0[1], w[1].1]
                }));
            }
            let el = json!({
                "sync_key": "railing/tr",
                "kind": "railing",
                "level": "L1",
                "path": segs
            });
            let lvl_z = HashMap::from([("l1".to_string(), 0.0)]);
            let mesh = build_typed_railing_mesh(&el, 1.0, &lvl_z, None, &spec, Some(&ground))
                .expect("transition mesh");
            assert!(mesh_is_closed(&mesh), "{transition:?} mesh must be watertight");
            assert!(mesh_signed_volume(&mesh) > 1e7);
        }
    }
}
