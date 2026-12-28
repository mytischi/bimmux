//! Scene/BIM IR v0.4 2D drawings & annotation types data model and preflight validation.
//!
//! These structs validate and classify `annotation_types[]` and `drawings { complete, views[], items[] }`.
//! The IR document itself stays a `serde_json::Value` and is never re-serialized from these structs,
//! so unknown fields and the absent-vs-null distinction survive pass-through filters verbatim.

use crate::errors::CliError;
use crate::ir::compute_canonical_hash;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;

pub type P2 = [f64; 2];

pub const DRAWING_VIEW_KINDS: &[&str] = &[
    "floor_plan",
    "ceiling_plan",
    "section",
    "elevation",
    "detail",
    "drafting",
    "sheet",
];

pub const DRAWING_ITEM_KINDS: &[&str] = &[
    "text_note",
    "detail_line",
    "filled_region",
    "revision_cloud",
    "tag",
    "spot",
    "dimension",
    "viewport",
    "annotation_symbol",
];

/// Returns `true` if `kind` is a 2D drawing view or drawing item kind (forbidden in `elements[]`).
pub fn is_drawing_kind(kind: &str) -> bool {
    let k = kind.trim().to_ascii_lowercase();
    DRAWING_VIEW_KINDS.contains(&k.as_str()) || DRAWING_ITEM_KINDS.contains(&k.as_str())
}

/// Validates the IR `sync_key` contract (`^[A-Za-z0-9._:/-]+$`, 1..=200 chars).
pub fn is_valid_sync_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 200
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Obj {
    pub sync_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revit: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DrawingsDoc {
    #[serde(default)]
    pub complete: bool,
    #[serde(default)]
    pub views: Vec<DrawingView>,
    #[serde(default)]
    pub items: Vec<DrawingItem>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

pub type Drawings = DrawingsDoc;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DrawingView {
    FloorPlan(Plan),
    CeilingPlan(Plan),
    Section(Section),
    Elevation(Elevation),
    Detail(Detail),
    Drafting(Drafting),
    Sheet(Sheet),
}

pub type View = DrawingView;

impl DrawingView {
    pub fn obj(&self) -> &Obj {
        match self {
            Self::FloorPlan(v) | Self::CeilingPlan(v) => &v.obj,
            Self::Section(v) => &v.obj,
            Self::Elevation(v) => &v.section.obj,
            Self::Detail(v) => &v.obj,
            Self::Drafting(v) => &v.obj,
            Self::Sheet(v) => &v.obj,
        }
    }

    pub fn sync_key(&self) -> &str {
        &self.obj().sync_key
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::FloorPlan(_) => "floor_plan",
            Self::CeilingPlan(_) => "ceiling_plan",
            Self::Section(_) => "section",
            Self::Elevation(_) => "elevation",
            Self::Detail(_) => "detail",
            Self::Drafting(_) => "drafting",
            Self::Sheet(_) => "sheet",
        }
    }

    pub fn parent_view_key(&self) -> Option<&str> {
        match self {
            Self::FloorPlan(v) | Self::CeilingPlan(v) => v.parent_view_key.as_deref(),
            Self::Detail(v) => Some(v.parent_view_key.as_str()),
            _ => None,
        }
    }

    pub fn host_view_key(&self) -> Option<&str> {
        match self {
            Self::Elevation(v) => v.host_view_key.as_deref(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    #[serde(flatten)]
    pub obj: Obj,
    pub name: String,
    pub level: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub parent_view_key: Option<String>,
    #[serde(default)]
    pub scale: Option<f64>,
    #[serde(default)]
    pub crop: Option<[P2; 2]>,
    #[serde(default)]
    pub crop_visible: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentLine {
    pub start: P2,
    pub end: P2,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Section {
    #[serde(flatten)]
    pub obj: Obj,
    pub name: String,
    #[serde(default)]
    pub number: Option<String>,
    pub line: SegmentLine,
    #[serde(default)]
    pub near: Option<f64>,
    #[serde(default)]
    pub far: Option<f64>,
    #[serde(default)]
    pub z_range: Option<[f64; 2]>,
    #[serde(default)]
    pub scale: Option<f64>,
    #[serde(default)]
    pub crop_visible: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Elevation {
    #[serde(flatten)]
    pub section: Section,
    #[serde(default)]
    pub mark: Option<P2>,
    #[serde(default)]
    pub host_view_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Detail {
    #[serde(flatten)]
    pub obj: Obj,
    pub name: String,
    #[serde(default)]
    pub number: Option<String>,
    pub parent_view_key: String,
    pub region: [P2; 2],
    #[serde(default)]
    pub mark: Option<P2>,
    pub scale: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Drafting {
    #[serde(flatten)]
    pub obj: Obj,
    pub name: String,
    pub scale: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeRef {
    pub family_name: String,
    pub type_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sheet {
    #[serde(flatten)]
    pub obj: Obj,
    pub number: String,
    pub name: String,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub orientation: Option<String>,
    pub width_mm: f64,
    pub height_mm: f64,
    #[serde(default)]
    pub titleblock: Option<TypeRef>,
    #[serde(default)]
    pub parameters: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Curve2 {
    Line {
        start: P2,
        end: P2,
    },
    Arc {
        start: P2,
        mid: P2,
        end: P2,
    },
    Circle {
        centre: P2,
        radius: f64,
    },
    Ellipse {
        centre: P2,
        radii: P2,
        #[serde(default)]
        rotation_deg: f64,
        #[serde(default)]
        span_deg: Option<P2>,
    },
    Spline {
        control_points: Vec<P2>,
        #[serde(default)]
        knots: Option<Vec<f64>>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DrawingItem {
    TextNote(TextNote),
    DetailLine(DetailLine),
    FilledRegion(FilledRegion),
    RevisionCloud(RevisionCloud),
    Tag(Tag),
    Spot(Spot),
    Dimension(Dimension),
    Viewport(Viewport),
    AnnotationSymbol(AnnotationSymbol),
}

pub type Item = DrawingItem;

impl DrawingItem {
    pub fn obj(&self) -> &Obj {
        match self {
            Self::TextNote(i) => &i.obj,
            Self::DetailLine(i) => &i.obj,
            Self::FilledRegion(i) => &i.obj,
            Self::RevisionCloud(i) => &i.line.obj,
            Self::Tag(i) => &i.obj,
            Self::Spot(i) => &i.obj,
            Self::Dimension(i) => &i.obj,
            Self::Viewport(i) => &i.obj,
            Self::AnnotationSymbol(i) => &i.obj,
        }
    }

    pub fn sync_key(&self) -> &str {
        &self.obj().sync_key
    }

    pub fn view_key(&self) -> &str {
        match self {
            Self::TextNote(i) => &i.view_key,
            Self::DetailLine(i) => &i.view_key,
            Self::FilledRegion(i) => &i.view_key,
            Self::RevisionCloud(i) => &i.line.view_key,
            Self::Tag(i) => &i.view_key,
            Self::Spot(i) => &i.view_key,
            Self::Dimension(i) => &i.view_key,
            Self::Viewport(i) => &i.view_key,
            Self::AnnotationSymbol(i) => &i.view_key,
        }
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::TextNote(_) => "text_note",
            Self::DetailLine(_) => "detail_line",
            Self::FilledRegion(_) => "filled_region",
            Self::RevisionCloud(_) => "revision_cloud",
            Self::Tag(_) => "tag",
            Self::Spot(_) => "spot",
            Self::Dimension(_) => "dimension",
            Self::Viewport(_) => "viewport",
            Self::AnnotationSymbol(_) => "annotation_symbol",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Leader {
    pub to: P2,
    #[serde(default)]
    pub style: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextNote {
    #[serde(flatten)]
    pub obj: Obj,
    pub view_key: String,
    pub at: P2,
    pub text: String,
    pub type_name: String,
    #[serde(default)]
    pub size_mm: Option<f64>,
    #[serde(default)]
    pub angle_deg: f64,
    #[serde(default)]
    pub leader: Option<Leader>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetailLine {
    #[serde(flatten)]
    pub obj: Obj,
    pub view_key: String,
    pub style: String,
    pub curves: Vec<Curve2>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilledRegion {
    #[serde(flatten)]
    pub obj: Obj,
    pub view_key: String,
    pub type_name: String,
    #[serde(default)]
    pub boundary_style: Option<String>,
    pub loops: Vec<Vec<Curve2>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevisionCloud {
    #[serde(flatten)]
    pub line: DetailLine,
    pub arc_length: f64,
    #[serde(default)]
    pub revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tag {
    #[serde(flatten)]
    pub obj: Obj,
    pub view_key: String,
    pub target_key: String,
    pub at: P2,
    #[serde(default)]
    pub host_center: Option<P2>,
    #[serde(default)]
    pub leader: bool,
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub tag_type: Option<TypeRef>,
    #[serde(default)]
    pub measured_text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpotKind {
    Elevation,
    Coordinate,
    Slope,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Spot {
    #[serde(flatten)]
    pub obj: Obj,
    pub view_key: String,
    pub spot_kind: SpotKind,
    #[serde(default)]
    pub target_key: Option<String>,
    pub at: P2,
    #[serde(default)]
    pub end: Option<P2>,
    #[serde(default)]
    pub bend: Option<P2>,
    #[serde(default)]
    pub type_name: Option<String>,
    #[serde(default)]
    pub relative_to: Option<String>,
    #[serde(default)]
    pub measured: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Anchor {
    pub face: Face,
    #[serde(default)]
    pub index: Option<String>,
    #[serde(default)]
    pub point: Option<EndPoint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Face {
    Centre,
    Across,
    Left,
    Right,
    Start,
    End,
    Top,
    Bottom,
    Edge,
    Plane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndPoint {
    Start,
    End,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hint {
    Line([P2; 2]),
    Point(P2),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DimRef {
    pub target_key: String,
    #[serde(default)]
    pub link_key: Option<String>,
    pub anchor: Anchor,
    pub hint: Hint,
}

pub type Ref = DimRef;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DimKind {
    Aligned,
    Linear,
    Angular,
    Radial,
    Diameter,
    ArcLength,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dimension {
    #[serde(flatten)]
    pub obj: Obj,
    pub view_key: String,
    pub dim_kind: DimKind,
    #[serde(default)]
    pub orient: Option<String>,
    pub refs: Vec<DimRef>,
    pub line_at: P2,
    #[serde(default)]
    pub type_name: Option<String>,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub suffix: String,
    #[serde(default)]
    pub above: String,
    #[serde(default)]
    pub below: String,
    #[serde(default)]
    pub replace: String,
    #[serde(default)]
    pub equality: bool,
    #[serde(default)]
    pub measured: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Viewport {
    #[serde(flatten)]
    pub obj: Obj,
    pub sheet_key: String,
    pub view_key: String,
    pub center_mm: P2,
    #[serde(default)]
    pub rotation_deg: f64,
    #[serde(default)]
    pub scale: Option<f64>,
    #[serde(default)]
    pub detail_number: Option<u64>,
    #[serde(default)]
    pub title: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnotationSymbol {
    #[serde(flatten)]
    pub obj: Obj,
    pub view_key: String,
    pub family_name: String,
    pub type_name: String,
    pub at: P2,
    #[serde(default)]
    pub angle_deg: f64,
    #[serde(default)]
    pub mirrored: bool,
    #[serde(default)]
    pub parameters: Map<String, Value>,
}

// ---- Annotation types (top-level `annotation_types[]`) ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineSegment {
    Dash(f64),
    Space(f64),
    Dot,
    #[serde(rename = "dot_length")]
    DotLength(f64),
    Offset {
        length: f64,
        count: u8,
        distance: f64,
    },
    Wave {
        length: f64,
        frequency: f64,
        amplitude: f64,
    },
    Zigzag {
        length: f64,
        frequency: f64,
        amplitude: f64,
    },
    Text {
        length: f64,
        size: f64,
        text: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillPatternTarget {
    Drafting,
    Model,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FillPatternLine {
    pub angle_deg: f64,
    pub origin: P2,
    pub shift: f64,
    pub spacing: f64,
    #[serde(default)]
    pub dashes: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextTypeDef {
    pub name: String,
    #[serde(default)]
    pub font: Option<String>,
    pub size_mm: f64,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub underline: bool,
    #[serde(default)]
    pub width_factor: Option<f64>,
    #[serde(default)]
    pub letter_spacing_mm: Option<f64>,
    #[serde(default)]
    pub color_rgb: Option<[u8; 3]>,
    #[serde(default)]
    pub border: bool,
    #[serde(default)]
    pub border_offset_mm: Option<f64>,
    #[serde(default)]
    pub border_pen: Option<u32>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinePatternDef {
    pub name: String,
    pub segments: Vec<LineSegment>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LineStyleDef {
    pub name: String,
    pub pen: u32,
    #[serde(default)]
    pub color_rgb: Option<[u8; 3]>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FillPatternDef {
    pub name: String,
    pub target: FillPatternTarget,
    #[serde(default)]
    pub lines: Vec<FillPatternLine>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegionTypeDef {
    pub name: String,
    #[serde(default)]
    pub foreground: Option<String>,
    #[serde(default)]
    pub foreground_color_rgb: Option<[u8; 3]>,
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub background_color_rgb: Option<[u8; 3]>,
    #[serde(default)]
    pub masking: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AnnotationType {
    Text(TextTypeDef),
    LinePattern(LinePatternDef),
    LineStyle(LineStyleDef),
    FillPattern(FillPatternDef),
    FilledRegion(RegionTypeDef),
}

impl AnnotationType {
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::LinePattern(_) => "line_pattern",
            Self::LineStyle(_) => "line_style",
            Self::FillPattern(_) => "fill_pattern",
            Self::FilledRegion(_) => "filled_region",
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Text(t) => &t.name,
            Self::LinePattern(t) => &t.name,
            Self::LineStyle(t) => &t.name,
            Self::FillPattern(t) => &t.name,
            Self::FilledRegion(t) => &t.name,
        }
    }
}

// ---- Preflight validation & canonical hashing ----

fn invalid_drawing(path: &str, message: impl Into<String>, hint: impl Into<String>) -> CliError {
    CliError::validation(
        "INVALID_DRAWING",
        message,
        hint,
        Some(json!({ "path": path })),
    )
}

fn missing_view(path: &str, view_key: &str, sync_key: &str) -> CliError {
    CliError::validation(
        "DRAWING_VIEW_MISSING",
        format!(
            "Drawing object '{}' references missing view '{}'.",
            sync_key, view_key
        ),
        "Define the referenced view in top-level 'drawings.views[]' with a matching 'sync_key'.",
        Some(json!({ "path": path, "sync_key": sync_key, "view_key": view_key })),
    )
}

fn missing_type(path: &str, kind: &str, name: &str, owner: &str) -> CliError {
    CliError::validation(
        "DRAWING_TYPE_MISSING",
        format!(
            "'{}' references undefined {} annotation type '{}'.",
            owner, kind, name
        ),
        format!(
            "Add an entry with kind='{}' and name='{}' to top-level 'annotation_types[]'.",
            kind, name
        ),
        Some(json!({ "path": path, "kind": kind, "type_name": name })),
    )
}

fn check_p2_finite(path: &str, p: P2) -> Result<(), CliError> {
    if p[0].is_finite() && p[1].is_finite() {
        Ok(())
    } else {
        Err(invalid_drawing(
            path,
            format!("Non-finite 2D coordinate at {}.", path),
            "Provide finite numeric [x, y] coordinates.",
        ))
    }
}

fn check_f64_finite(path: &str, v: f64) -> Result<(), CliError> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(invalid_drawing(
            path,
            format!("Non-finite number at {}.", path),
            "Provide a finite number.",
        ))
    }
}

fn check_positive(path: &str, v: f64, label: &str) -> Result<(), CliError> {
    if v.is_finite() && v > 0.0 {
        Ok(())
    } else {
        Err(invalid_drawing(
            path,
            format!("'{}' at {} must be a finite number > 0.", label, path),
            format!("Set '{}' to a positive finite number.", label),
        ))
    }
}

fn dist2(a: P2, b: P2) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn ellipse_point(centre: P2, radii: P2, rotation_deg: f64, angle_deg: f64) -> P2 {
    let (sr, cr) = rotation_deg.to_radians().sin_cos();
    let (st, ct) = angle_deg.to_radians().sin_cos();
    let lx = radii[0] * ct;
    let ly = radii[1] * st;
    [
        centre[0] + lx * cr - ly * sr,
        centre[1] + lx * sr + ly * cr,
    ]
}

fn ellipse_perimeter(a: f64, b: f64) -> f64 {
    // Ramanujan approximation
    let h = ((a - b) / (a + b)).powi(2);
    PI * (a + b) * (1.0 + (3.0 * h) / (10.0 + (4.0 - 3.0 * h).sqrt()))
}

fn validate_curve2(path: &str, curve: &Curve2, scale_to_mm: f64) -> Result<(), CliError> {
    match curve {
        Curve2::Line { start, end } => {
            check_p2_finite(&format!("{}.start", path), *start)?;
            check_p2_finite(&format!("{}.end", path), *end)?;
            let len_mm = dist2(*start, *end) * scale_to_mm;
            if len_mm < 1.0 {
                return Err(invalid_drawing(
                    path,
                    format!(
                        "2D line at {} is {:.3} mm (< 1.0 mm minimum).",
                        path, len_mm
                    ),
                    "Ensure every 2D curve is at least 1 mm long (on paper for sheets).",
                ));
            }
        }
        Curve2::Arc { start, mid, end } => {
            check_p2_finite(&format!("{}.start", path), *start)?;
            check_p2_finite(&format!("{}.mid", path), *mid)?;
            check_p2_finite(&format!("{}.end", path), *end)?;
            let d1 = dist2(*start, *mid) * scale_to_mm;
            let d2 = dist2(*mid, *end) * scale_to_mm;
            if d1 + d2 < 1.0 || d1 < 1e-6 || d2 < 1e-6 {
                return Err(invalid_drawing(
                    path,
                    format!(
                        "2D arc at {} is degenerate or shorter than 1.0 mm (approx {:.3} mm).",
                        path,
                        d1 + d2
                    ),
                    "Provide distinct start, mid, and end points with arc length >= 1 mm.",
                ));
            }
        }
        Curve2::Circle { centre, radius } => {
            check_p2_finite(&format!("{}.centre", path), *centre)?;
            check_positive(&format!("{}.radius", path), *radius, "radius")?;
            let circ_mm = 2.0 * PI * *radius * scale_to_mm;
            if circ_mm < 1.0 {
                return Err(invalid_drawing(
                    path,
                    format!(
                        "2D circle at {} has circumference {:.3} mm (< 1.0 mm minimum).",
                        path, circ_mm
                    ),
                    "Increase circle radius so circumference is >= 1 mm.",
                ));
            }
        }
        Curve2::Ellipse {
            centre,
            radii,
            rotation_deg,
            span_deg,
        } => {
            check_p2_finite(&format!("{}.centre", path), *centre)?;
            check_positive(&format!("{}.radii[0]", path), radii[0], "radii[0]")?;
            check_positive(&format!("{}.radii[1]", path), radii[1], "radii[1]")?;
            check_f64_finite(&format!("{}.rotation_deg", path), *rotation_deg)?;
            let perim_mm = ellipse_perimeter(radii[0], radii[1]) * scale_to_mm;
            let frac = if let Some([s0, s1]) = span_deg {
                check_p2_finite(&format!("{}.span_deg", path), [*s0, *s1])?;
                let span = (s1 - s0).abs();
                if span <= 1e-6 {
                    return Err(invalid_drawing(
                        &format!("{}.span_deg", path),
                        format!("2D ellipse at {} has zero angular span.", path),
                        "Provide non-zero span_deg [start, end] or null for a full ellipse.",
                    ));
                }
                (span / 360.0).min(1.0)
            } else {
                1.0
            };
            let len_mm = perim_mm * frac;
            if len_mm < 1.0 {
                return Err(invalid_drawing(
                    path,
                    format!(
                        "2D ellipse at {} is {:.3} mm (< 1.0 mm minimum).",
                        path, len_mm
                    ),
                    "Increase ellipse radii or angular span so length is >= 1 mm.",
                ));
            }
        }
        Curve2::Spline {
            control_points,
            knots,
        } => {
            if control_points.len() < 2 {
                return Err(invalid_drawing(
                    &format!("{}.control_points", path),
                    format!("2D spline at {} needs at least 2 control points.", path),
                    "Provide at least 2 [x, y] control points.",
                ));
            }
            for (ci, pt) in control_points.iter().enumerate() {
                check_p2_finite(&format!("{}.control_points[{}]", path, ci), *pt)?;
            }
            if let Some(ks) = knots {
                for (ki, k) in ks.iter().enumerate() {
                    check_f64_finite(&format!("{}.knots[{}]", path, ki), *k)?;
                }
            }
            let poly_mm: f64 = control_points
                .windows(2)
                .map(|w| dist2(w[0], w[1]) * scale_to_mm)
                .sum();
            if poly_mm < 1.0 {
                return Err(invalid_drawing(
                    path,
                    format!(
                        "2D spline at {} control polygon length is {:.3} mm (< 1.0 mm minimum).",
                        path, poly_mm
                    ),
                    "Ensure spline length is >= 1 mm.",
                ));
            }
        }
    }
    Ok(())
}

fn curve2_endpoints(curve: &Curve2) -> Option<(P2, P2)> {
    match curve {
        Curve2::Line { start, end } | Curve2::Arc { start, end, .. } => Some((*start, *end)),
        Curve2::Ellipse {
            centre,
            radii,
            rotation_deg,
            span_deg: Some([s0, s1]),
        } => Some((
            ellipse_point(*centre, *radii, *rotation_deg, *s0),
            ellipse_point(*centre, *radii, *rotation_deg, *s1),
        )),
        Curve2::Spline { control_points, .. } => {
            let first = *control_points.first()?;
            let last = *control_points.last()?;
            Some((first, last))
        }
        Curve2::Circle { .. }
        | Curve2::Ellipse {
            span_deg: None, ..
        } => None,
    }
}

fn is_self_closed_curve2(curve: &Curve2, scale_to_mm: f64) -> bool {
    match curve {
        Curve2::Circle { .. } => true,
        Curve2::Ellipse { span_deg: None, .. } => true,
        Curve2::Ellipse {
            span_deg: Some([s0, s1]),
            ..
        } => (s1 - s0).abs() >= 360.0 - 1e-6,
        Curve2::Spline { control_points, .. } => {
            if let (Some(a), Some(b)) = (control_points.first(), control_points.last()) {
                dist2(*a, *b) * scale_to_mm <= 5.0
            } else {
                false
            }
        }
        Curve2::Line { .. } | Curve2::Arc { .. } => false,
    }
}

fn validate_region_loop(path: &str, segs: &[Curve2], scale_to_mm: f64) -> Result<(), CliError> {
    if segs.is_empty() {
        return Err(invalid_drawing(
            path,
            format!("Filled region loop at {} is empty.", path),
            "Provide a closed loop of 2D curves.",
        ));
    }
    for (ci, c) in segs.iter().enumerate() {
        validate_curve2(&format!("{}[{}]", path, ci), c, scale_to_mm)?;
    }
    if segs.len() == 1 {
        if is_self_closed_curve2(&segs[0], scale_to_mm) {
            return Ok(());
        }
        return Err(invalid_drawing(
            path,
            format!(
                "Single-curve filled region loop at {} is not closed within 5 mm.",
                path
            ),
            "Use a closed circle/ellipse/spline or multiple connected curves closing within 5 mm.",
        ));
    }

    let mut endpoints = Vec::with_capacity(segs.len());
    for (ci, c) in segs.iter().enumerate() {
        let Some(ep) = curve2_endpoints(c) else {
            return Err(invalid_drawing(
                &format!("{}[{}]", path, ci),
                format!(
                    "Multi-curve region loop at {} contains a closed circle/full ellipse at index {}.",
                    path, ci
                ),
                "Place full circles or ellipses in their own single-curve loop.",
            ));
        };
        endpoints.push(ep);
    }

    for i in 0..endpoints.len() {
        let next = (i + 1) % endpoints.len();
        let gap_mm = dist2(endpoints[i].1, endpoints[next].0) * scale_to_mm;
        if gap_mm > 5.0 {
            return Err(invalid_drawing(
                path,
                format!(
                    "Filled region loop at {} has a {:.2} mm open gap between curve {} and curve {} (> 5.0 mm).",
                    path, gap_mm, i, next
                ),
                "Connect consecutive curves head-to-tail within 5 mm.",
            ));
        }
    }
    Ok(())
}

fn validate_annotation_types(
    raw_types: &[Value],
) -> Result<HashSet<(String, String)>, CliError> {
    let mut parsed: Vec<(usize, AnnotationType)> = Vec::with_capacity(raw_types.len());
    let mut defined: HashSet<(String, String)> = HashSet::new();

    for (idx, val) in raw_types.iter().enumerate() {
        let path = format!("$.annotation_types[{}]", idx);
        let ann: AnnotationType = serde_json::from_value(val.clone()).map_err(|e| {
            invalid_drawing(
                &path,
                format!("Invalid annotation_type at {}: {}", path, e),
                "Check kind ('text', 'line_pattern', 'line_style', 'fill_pattern', 'filled_region') and required fields.",
            )
        })?;
        let name = ann.name().trim();
        if name.is_empty() {
            return Err(invalid_drawing(
                &format!("{}.name", path),
                format!("annotation_types[{}] has an empty name.", idx),
                "Provide a non-empty 'name' for every annotation type.",
            ));
        }
        let kind = ann.kind_str().to_string();
        if !defined.insert((kind.clone(), ann.name().to_string())) {
            return Err(invalid_drawing(
                &path,
                format!(
                    "Duplicate annotation type ({}, '{}') at {}.",
                    kind,
                    ann.name(),
                    path
                ),
                "Each annotation type identity (kind, name) must be unique.",
            ));
        }

        match &ann {
            AnnotationType::Text(t) => {
                check_positive(&format!("{}.size_mm", path), t.size_mm, "size_mm")?;
                if let Some(wf) = t.width_factor {
                    check_positive(&format!("{}.width_factor", path), wf, "width_factor")?;
                }
                if let Some(ls) = t.letter_spacing_mm {
                    check_f64_finite(&format!("{}.letter_spacing_mm", path), ls)?;
                }
                if let Some(bo) = t.border_offset_mm {
                    if !bo.is_finite() || bo < 0.0 {
                        return Err(invalid_drawing(
                            &format!("{}.border_offset_mm", path),
                            format!("border_offset_mm at {} must be finite and >= 0.", path),
                            "Use a non-negative border_offset_mm.",
                        ));
                    }
                }
                if let Some(pen) = t.border_pen {
                    if pen < 1 {
                        return Err(invalid_drawing(
                            &format!("{}.border_pen", path),
                            format!("border_pen at {} must be >= 1.", path),
                            "Set border_pen to a positive integer.",
                        ));
                    }
                }
            }
            AnnotationType::LinePattern(lp) => {
                if lp.name.trim().eq_ignore_ascii_case("solid") {
                    return Err(invalid_drawing(
                        &format!("{}.name", path),
                        "Line pattern name 'Solid' is reserved.",
                        "Choose a different line_pattern name; omit or set pattern=null on line_style for solid lines.",
                    ));
                }
                if lp.segments.is_empty() {
                    return Err(invalid_drawing(
                        &format!("{}.segments", path),
                        format!("line_pattern '{}' requires at least 1 segment.", lp.name),
                        "Add at least one dash/space/dot segment to 'segments'.",
                    ));
                }
                for (si, seg) in lp.segments.iter().enumerate() {
                    let sp = format!("{}.segments[{}]", path, si);
                    match seg {
                        LineSegment::Dash(v) | LineSegment::Space(v) | LineSegment::DotLength(v) => {
                            check_positive(&sp, *v, "segment length")?;
                        }
                        LineSegment::Dot => {}
                        LineSegment::Offset {
                            length,
                            count,
                            distance,
                        } => {
                            check_positive(&sp, *length, "offset.length")?;
                            check_positive(&sp, *distance, "offset.distance")?;
                            if !(2..=9).contains(count) {
                                return Err(invalid_drawing(
                                    &sp,
                                    format!("offset.count at {} must be between 2 and 9.", sp),
                                    "Set offset.count to an integer in 2..=9.",
                                ));
                            }
                        }
                        LineSegment::Wave {
                            length,
                            frequency,
                            amplitude,
                        }
                        | LineSegment::Zigzag {
                            length,
                            frequency,
                            amplitude,
                        } => {
                            check_positive(&sp, *length, "length")?;
                            check_positive(&sp, *frequency, "frequency")?;
                            check_positive(&sp, *amplitude, "amplitude")?;
                        }
                        LineSegment::Text { length, size, text } => {
                            check_positive(&sp, *length, "text.length")?;
                            check_positive(&sp, *size, "text.size")?;
                            if text.trim().is_empty() {
                                return Err(invalid_drawing(
                                    &sp,
                                    format!("line_pattern text segment at {} must not be blank.", sp),
                                    "Provide non-blank text for the pattern segment.",
                                ));
                            }
                        }
                    }
                }
            }
            AnnotationType::LineStyle(ls) => {
                if ls.pen < 1 {
                    return Err(invalid_drawing(
                        &format!("{}.pen", path),
                        format!("line_style '{}' pen must be >= 1.", ls.name),
                        "Set pen to a positive integer (Revit clamps to 1..16).",
                    ));
                }
            }
            AnnotationType::FillPattern(fp) => {
                for (li, line) in fp.lines.iter().enumerate() {
                    let lp = format!("{}.lines[{}]", path, li);
                    check_f64_finite(&format!("{}.angle_deg", lp), line.angle_deg)?;
                    check_p2_finite(&format!("{}.origin", lp), line.origin)?;
                    check_f64_finite(&format!("{}.shift", lp), line.shift)?;
                    check_positive(&format!("{}.spacing", lp), line.spacing, "spacing")?;
                    for (di, d) in line.dashes.iter().enumerate() {
                        check_f64_finite(&format!("{}.dashes[{}]", lp, di), *d)?;
                    }
                }
            }
            AnnotationType::FilledRegion(_) => {}
        }

        parsed.push((idx, ann));
    }

    // Second pass: resolve cross-references between annotation types
    for (idx, ann) in &parsed {
        let path = format!("$.annotation_types[{}]", idx);
        match ann {
            AnnotationType::LineStyle(ls) => {
                if let Some(pat) = ls.pattern.as_deref() {
                    if !pat.eq_ignore_ascii_case("solid")
                        && !defined.contains(&("line_pattern".to_string(), pat.to_string()))
                    {
                        return Err(missing_type(
                            &format!("{}.pattern", path),
                            "line_pattern",
                            pat,
                            &ls.name,
                        ));
                    }
                }
            }
            AnnotationType::FilledRegion(fr) => {
                if let Some(fg) = fr.foreground.as_deref() {
                    if !defined.contains(&("fill_pattern".to_string(), fg.to_string())) {
                        return Err(missing_type(
                            &format!("{}.foreground", path),
                            "fill_pattern",
                            fg,
                            &fr.name,
                        ));
                    }
                }
                if let Some(bg) = fr.background.as_deref() {
                    if !defined.contains(&("fill_pattern".to_string(), bg.to_string())) {
                        return Err(missing_type(
                            &format!("{}.background", path),
                            "fill_pattern",
                            bg,
                            &fr.name,
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    Ok(defined)
}

fn validate_section_fields(path: &str, s: &Section, to_mm: f64) -> Result<(), CliError> {
    if s.name.trim().is_empty() {
        return Err(invalid_drawing(
            &format!("{}.name", path),
            format!("Section/elevation '{}' requires a non-empty name.", s.obj.sync_key),
            "Provide a non-empty 'name'.",
        ));
    }
    check_p2_finite(&format!("{}.line.start", path), s.line.start)?;
    check_p2_finite(&format!("{}.line.end", path), s.line.end)?;
    let line_mm = dist2(s.line.start, s.line.end) * to_mm;
    if line_mm < 1.0 {
        return Err(invalid_drawing(
            &format!("{}.line", path),
            format!(
                "View '{}' section line length is {:.3} mm (< 1.0 mm minimum).",
                s.obj.sync_key, line_mm
            ),
            "Ensure the section/elevation cut line is at least 1 mm long.",
        ));
    }
    if let Some(n) = s.near {
        check_f64_finite(&format!("{}.near", path), n)?;
    }
    if let Some(f) = s.far {
        check_f64_finite(&format!("{}.far", path), f)?;
        let near = s.near.unwrap_or(0.0);
        if near >= f {
            return Err(invalid_drawing(
                &format!("{}.far", path),
                format!(
                    "View '{}' requires near ({}) < far ({}).",
                    s.obj.sync_key, near, f
                ),
                "Set 'far' strictly greater than 'near' (or null for unclipped).",
            ));
        }
    }
    if let Some([z0, z1]) = s.z_range {
        check_p2_finite(&format!("{}.z_range", path), [z0, z1])?;
        if z0 >= z1 {
            return Err(invalid_drawing(
                &format!("{}.z_range", path),
                format!(
                    "View '{}' z_range [{}, {}] requires min < max.",
                    s.obj.sync_key, z0, z1
                ),
                "Provide z_range as [z_min, z_max] with z_min < z_max (or null).",
            ));
        }
    }
    if let Some(scale) = s.scale {
        check_positive(&format!("{}.scale", path), scale, "scale")?;
    }
    Ok(())
}

fn validate_sync_key_entry(
    path: &str,
    sync_key: &str,
    seen_keys: &mut HashSet<String>,
) -> Result<(), CliError> {
    if sync_key.is_empty() {
        return Err(CliError::validation(
            "MISSING_SYNC_KEY",
            format!("Drawing object at {} has an empty 'sync_key'.", path),
            "Provide a non-empty deterministic string 'sync_key'.",
            Some(json!({ "path": format!("{}.sync_key", path) })),
        ));
    }
    if !is_valid_sync_key(sync_key) {
        return Err(invalid_drawing(
            &format!("{}.sync_key", path),
            format!(
                "Drawing object sync_key '{}' violates ^[A-Za-z0-9._:/-]+$ or 200-char limit.",
                sync_key
            ),
            "Use ASCII characters [A-Za-z0-9._:/-] up to 200 characters.",
        ));
    }
    if !seen_keys.insert(sync_key.to_string()) {
        return Err(CliError::validation(
            "DUPLICATE_SYNC_KEY",
            format!("Duplicate sync_key in IR document: '{}'.", sync_key),
            "Every entry across elements[], drawings.views[], and drawings.items[] must have a unique 'sync_key'.",
            Some(json!({ "path": format!("{}.sync_key", path), "sync_key": sync_key })),
        ));
    }
    Ok(())
}

fn ensure_content_hash(map: &mut Map<String, Value>) {
    let has_valid_hash = map
        .get("content_hash")
        .and_then(Value::as_str)
        .map(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or(false);
    if !has_valid_hash {
        let hash = compute_canonical_hash(map);
        map.insert("content_hash".to_string(), Value::String(hash));
    }
}

/// Validates v0.4 `annotation_types[]` and `drawings` (if present), enforces `sync_key` uniqueness
/// across `elements[]`, `drawings.views[]`, and `drawings.items[]`, runs drawing preflight checks,
/// and populates missing canonical `content_hash` fields in place without re-serializing objects.
pub fn validate_and_enrich_drawings(
    doc_obj: &mut Map<String, Value>,
    seen_keys: &mut HashSet<String>,
    to_mm: f64,
) -> Result<(), CliError> {
    let defined_types = if let Some(at_val) = doc_obj.get("annotation_types") {
        let arr = at_val.as_array().ok_or_else(|| {
            invalid_drawing(
                "$.annotation_types",
                "Top-level 'annotation_types' must be a JSON array.",
                "Provide an array of annotation type definitions under 'annotation_types'.",
            )
        })?;
        validate_annotation_types(arr)?
    } else {
        HashSet::new()
    };

    let Some(drw_val) = doc_obj.get_mut("drawings") else {
        return Ok(());
    };
    let drw_obj = drw_val.as_object_mut().ok_or_else(|| {
        invalid_drawing(
            "$.drawings",
            "Top-level 'drawings' must be a JSON object.",
            "Use {\"complete\": false, \"views\": [...], \"items\": [...]}.",
        )
    })?;

    if let Some(c) = drw_obj.get("complete") {
        if !c.is_boolean() {
            return Err(invalid_drawing(
                "$.drawings.complete",
                "'drawings.complete' must be a boolean.",
                "Set 'drawings.complete' to true or false.",
            ));
        }
    }

    // Parse and check views
    let mut parsed_views: Vec<(usize, DrawingView)> = Vec::new();
    let mut view_kinds: HashMap<String, &'static str> = HashMap::new();
    let mut parent_links: HashMap<String, String> = HashMap::new();

    if let Some(views_val) = drw_obj.get("views") {
        let views_arr = views_val.as_array().ok_or_else(|| {
            invalid_drawing(
                "$.drawings.views",
                "'drawings.views' must be a JSON array.",
                "Provide an array of drawing view objects under 'drawings.views'.",
            )
        })?;
        for (idx, raw) in views_arr.iter().enumerate() {
            let path = format!("$.drawings.views[{}]", idx);
            let view: DrawingView = serde_json::from_value(raw.clone()).map_err(|e| {
                invalid_drawing(
                    &path,
                    format!("Invalid drawing view at {}: {}", path, e),
                    "Check view 'kind' and required fields against scene-ir.v0.4.json.",
                )
            })?;
            validate_sync_key_entry(&path, view.sync_key(), seen_keys)?;
            view_kinds.insert(view.sync_key().to_string(), view.kind_str());
            if let Some(pk) = view.parent_view_key().or_else(|| view.host_view_key()) {
                parent_links.insert(view.sync_key().to_string(), pk.to_string());
            }
            parsed_views.push((idx, view));
        }
    }

    // Validate view references, cycles, and geometry
    for (idx, view) in &parsed_views {
        let path = format!("$.drawings.views[{}]", idx);
        match view {
            DrawingView::FloorPlan(p) | DrawingView::CeilingPlan(p) => {
                if p.name.trim().is_empty() {
                    return Err(invalid_drawing(
                        &format!("{}.name", path),
                        format!("Plan view '{}' requires a non-empty name.", p.obj.sync_key),
                        "Provide a non-empty 'name'.",
                    ));
                }
                if p.level.trim().is_empty() {
                    return Err(invalid_drawing(
                        &format!("{}.level", path),
                        format!("Plan view '{}' requires a non-empty level.", p.obj.sync_key),
                        "Provide a level name or level sync_key.",
                    ));
                }
                if let Some(ref pk) = p.parent_view_key {
                    if !view_kinds.contains_key(pk) {
                        return Err(missing_view(
                            &format!("{}.parent_view_key", path),
                            pk,
                            &p.obj.sync_key,
                        ));
                    }
                }
                if let Some(s) = p.scale {
                    check_positive(&format!("{}.scale", path), s, "scale")?;
                }
                if let Some([c0, c1]) = p.crop {
                    check_p2_finite(&format!("{}.crop[0]", path), c0)?;
                    check_p2_finite(&format!("{}.crop[1]", path), c1)?;
                    if (c1[0] - c0[0]).abs() * to_mm < 1.0 || (c1[1] - c0[1]).abs() * to_mm < 1.0 {
                        return Err(invalid_drawing(
                            &format!("{}.crop", path),
                            format!("Plan view '{}' crop box is smaller than 1 mm.", p.obj.sync_key),
                            "Provide a crop box [[min_x, min_y], [max_x, max_y]] at least 1 mm on each side.",
                        ));
                    }
                }
            }
            DrawingView::Section(s) => {
                validate_section_fields(&path, s, to_mm)?;
            }
            DrawingView::Elevation(e) => {
                validate_section_fields(&path, &e.section, to_mm)?;
                if let Some(m) = e.mark {
                    check_p2_finite(&format!("{}.mark", path), m)?;
                }
                if let Some(ref hk) = e.host_view_key {
                    if !view_kinds.contains_key(hk) {
                        return Err(missing_view(
                            &format!("{}.host_view_key", path),
                            hk,
                            &e.section.obj.sync_key,
                        ));
                    }
                }
            }
            DrawingView::Detail(d) => {
                if d.name.trim().is_empty() {
                    return Err(invalid_drawing(
                        &format!("{}.name", path),
                        format!("Detail view '{}' requires a non-empty name.", d.obj.sync_key),
                        "Provide a non-empty 'name'.",
                    ));
                }
                if !view_kinds.contains_key(&d.parent_view_key) {
                    return Err(missing_view(
                        &format!("{}.parent_view_key", path),
                        &d.parent_view_key,
                        &d.obj.sync_key,
                    ));
                }
                check_positive(&format!("{}.scale", path), d.scale, "scale")?;
                check_p2_finite(&format!("{}.region[0]", path), d.region[0])?;
                check_p2_finite(&format!("{}.region[1]", path), d.region[1])?;
                if (d.region[1][0] - d.region[0][0]).abs() * to_mm < 1.0
                    || (d.region[1][1] - d.region[0][1]).abs() * to_mm < 1.0
                {
                    return Err(invalid_drawing(
                        &format!("{}.region", path),
                        format!("Detail view '{}' region is smaller than 1 mm.", d.obj.sync_key),
                        "Provide a detail region at least 1 mm on each side.",
                    ));
                }
                if let Some(m) = d.mark {
                    check_p2_finite(&format!("{}.mark", path), m)?;
                }
            }
            DrawingView::Drafting(d) => {
                if d.name.trim().is_empty() {
                    return Err(invalid_drawing(
                        &format!("{}.name", path),
                        format!("Drafting view '{}' requires a non-empty name.", d.obj.sync_key),
                        "Provide a non-empty 'name'.",
                    ));
                }
                check_positive(&format!("{}.scale", path), d.scale, "scale")?;
            }
            DrawingView::Sheet(sh) => {
                if sh.number.trim().is_empty() {
                    return Err(invalid_drawing(
                        &format!("{}.number", path),
                        format!("Sheet '{}' requires a non-empty number.", sh.obj.sync_key),
                        "Provide a sheet number such as 'A-101'.",
                    ));
                }
                if sh.name.trim().is_empty() {
                    return Err(invalid_drawing(
                        &format!("{}.name", path),
                        format!("Sheet '{}' requires a non-empty name.", sh.obj.sync_key),
                        "Provide a non-empty sheet name.",
                    ));
                }
                check_positive(&format!("{}.width_mm", path), sh.width_mm, "width_mm")?;
                check_positive(&format!("{}.height_mm", path), sh.height_mm, "height_mm")?;
            }
        }
    }

    // Cycle check across parent_view_key chains
    for start in parent_links.keys() {
        let mut visited: HashSet<&str> = HashSet::new();
        let mut cur = start.as_str();
        while let Some(parent) = parent_links.get(cur) {
            if !visited.insert(cur) {
                return Err(invalid_drawing(
                    "$.drawings.views",
                    format!(
                        "Parent view cycle detected involving '{}'.",
                        start
                    ),
                    "Ensure parent_view_key references form an acyclic tree.",
                ));
            }
            cur = parent.as_str();
        }
    }

    // Parse and validate items
    if let Some(items_val) = drw_obj.get("items") {
        let items_arr = items_val.as_array().ok_or_else(|| {
            invalid_drawing(
                "$.drawings.items",
                "'drawings.items' must be a JSON array.",
                "Provide an array of drawing item objects under 'drawings.items'.",
            )
        })?;
        for (idx, raw) in items_arr.iter().enumerate() {
            let path = format!("$.drawings.items[{}]", idx);
            let item: DrawingItem = serde_json::from_value(raw.clone()).map_err(|e| {
                invalid_drawing(
                    &path,
                    format!("Invalid drawing item at {}: {}", path, e),
                    "Check item 'kind' and required fields against scene-ir.v0.4.json.",
                )
            })?;
            validate_sync_key_entry(&path, item.sync_key(), seen_keys)?;

            let vk = item.view_key();
            let Some(&view_kind) = view_kinds.get(vk) else {
                return Err(missing_view(
                    &format!("{}.view_key", path),
                    vk,
                    item.sync_key(),
                ));
            };
            // On a sheet, 2D coordinates are always paper mm.
            let scale_to_mm = if view_kind == "sheet" { 1.0 } else { to_mm };

            match &item {
                DrawingItem::TextNote(tn) => {
                    check_p2_finite(&format!("{}.at", path), tn.at)?;
                    check_f64_finite(&format!("{}.angle_deg", path), tn.angle_deg)?;
                    if tn.text.trim().is_empty() {
                        return Err(invalid_drawing(
                            &format!("{}.text", path),
                            format!("Text note '{}' has blank text.", tn.obj.sync_key),
                            "Provide non-blank text (1..=4000 characters).",
                        ));
                    }
                    if tn.text.chars().count() > 4000 {
                        return Err(invalid_drawing(
                            &format!("{}.text", path),
                            format!(
                                "Text note '{}' exceeds 4000 characters ({} chars).",
                                tn.obj.sync_key,
                                tn.text.chars().count()
                            ),
                            "Split or shorten text_note.text to at most 4000 characters.",
                        ));
                    }
                    if !defined_types.contains(&("text".to_string(), tn.type_name.clone())) {
                        return Err(missing_type(
                            &format!("{}.type_name", path),
                            "text",
                            &tn.type_name,
                            &tn.obj.sync_key,
                        ));
                    }
                    if let Some(sz) = tn.size_mm {
                        check_positive(&format!("{}.size_mm", path), sz, "size_mm")?;
                    }
                    if let Some(ref ldr) = tn.leader {
                        check_p2_finite(&format!("{}.leader.to", path), ldr.to)?;
                        if let Some(ref st) = ldr.style {
                            if !matches!(st.as_str(), "straight" | "two_segment" | "curved") {
                                return Err(invalid_drawing(
                                    &format!("{}.leader.style", path),
                                    format!(
                                        "Text note '{}' has invalid leader style '{}'.",
                                        tn.obj.sync_key, st
                                    ),
                                    "Use 'straight', 'two_segment', or 'curved' for leader.style.",
                                ));
                            }
                        }
                    }
                }
                DrawingItem::DetailLine(dl) => {
                    if !defined_types.contains(&("line_style".to_string(), dl.style.clone())) {
                        return Err(missing_type(
                            &format!("{}.style", path),
                            "line_style",
                            &dl.style,
                            &dl.obj.sync_key,
                        ));
                    }
                    if dl.curves.is_empty() {
                        return Err(invalid_drawing(
                            &format!("{}.curves", path),
                            format!("Detail line '{}' requires at least one curve.", dl.obj.sync_key),
                            "Add at least one curve to 'curves'.",
                        ));
                    }
                    for (ci, c) in dl.curves.iter().enumerate() {
                        validate_curve2(&format!("{}.curves[{}]", path, ci), c, scale_to_mm)?;
                    }
                }
                DrawingItem::FilledRegion(fr) => {
                    if !defined_types.contains(&("filled_region".to_string(), fr.type_name.clone())) {
                        return Err(missing_type(
                            &format!("{}.type_name", path),
                            "filled_region",
                            &fr.type_name,
                            &fr.obj.sync_key,
                        ));
                    }
                    if let Some(ref bs) = fr.boundary_style {
                        if !defined_types.contains(&("line_style".to_string(), bs.clone())) {
                            return Err(missing_type(
                                &format!("{}.boundary_style", path),
                                "line_style",
                                bs,
                                &fr.obj.sync_key,
                            ));
                        }
                    }
                    if fr.loops.is_empty() {
                        return Err(invalid_drawing(
                            &format!("{}.loops", path),
                            format!("Filled region '{}' requires at least one closed loop.", fr.obj.sync_key),
                            "Provide at least one closed 2D curve loop in 'loops'.",
                        ));
                    }
                    for (li, lp) in fr.loops.iter().enumerate() {
                        validate_region_loop(&format!("{}.loops[{}]", path, li), lp, scale_to_mm)?;
                    }
                }
                DrawingItem::RevisionCloud(rc) => {
                    if !defined_types.contains(&("line_style".to_string(), rc.line.style.clone())) {
                        return Err(missing_type(
                            &format!("{}.style", path),
                            "line_style",
                            &rc.line.style,
                            &rc.line.obj.sync_key,
                        ));
                    }
                    check_positive(&format!("{}.arc_length", path), rc.arc_length, "arc_length")?;
                    if rc.line.curves.is_empty() {
                        return Err(invalid_drawing(
                            &format!("{}.curves", path),
                            format!(
                                "Revision cloud '{}' requires at least one curve.",
                                rc.line.obj.sync_key
                            ),
                            "Add at least one curve to 'curves'.",
                        ));
                    }
                    for (ci, c) in rc.line.curves.iter().enumerate() {
                        validate_curve2(&format!("{}.curves[{}]", path, ci), c, scale_to_mm)?;
                    }
                }
                DrawingItem::Tag(t) => {
                    check_p2_finite(&format!("{}.at", path), t.at)?;
                    if let Some(hc) = t.host_center {
                        check_p2_finite(&format!("{}.host_center", path), hc)?;
                    }
                    if !is_valid_sync_key(&t.target_key) {
                        return Err(invalid_drawing(
                            &format!("{}.target_key", path),
                            format!("Tag '{}' has invalid target_key '{}'.", t.obj.sync_key, t.target_key),
                            "Provide a valid target sync_key.",
                        ));
                    }
                }
                DrawingItem::Spot(sp) => {
                    check_p2_finite(&format!("{}.at", path), sp.at)?;
                    if let Some(e) = sp.end {
                        check_p2_finite(&format!("{}.end", path), e)?;
                    }
                    if let Some(b) = sp.bend {
                        check_p2_finite(&format!("{}.bend", path), b)?;
                    }
                    if let Some(ref tk) = sp.target_key {
                        if !is_valid_sync_key(tk) {
                            return Err(invalid_drawing(
                                &format!("{}.target_key", path),
                                format!("Spot '{}' has invalid target_key '{}'.", sp.obj.sync_key, tk),
                                "Provide a valid target sync_key or null.",
                            ));
                        }
                    }
                }
                DrawingItem::Dimension(dim) => {
                    check_p2_finite(&format!("{}.line_at", path), dim.line_at)?;
                    if dim.refs.is_empty() {
                        return Err(invalid_drawing(
                            &format!("{}.refs", path),
                            format!("Dimension '{}' requires at least one reference.", dim.obj.sync_key),
                            "Provide dimension references under 'refs[]'.",
                        ));
                    }
                    for (ri, r) in dim.refs.iter().enumerate() {
                        let rp = format!("{}.refs[{}]", path, ri);
                        if !is_valid_sync_key(&r.target_key) {
                            return Err(invalid_drawing(
                                &format!("{}.target_key", rp),
                                format!(
                                    "Dimension '{}' ref[{}] has invalid target_key '{}'.",
                                    dim.obj.sync_key, ri, r.target_key
                                ),
                                "Provide a valid target sync_key.",
                            ));
                        }
                        match &r.hint {
                            Hint::Line([a, b]) => {
                                check_p2_finite(&format!("{}.hint.line[0]", rp), *a)?;
                                check_p2_finite(&format!("{}.hint.line[1]", rp), *b)?;
                            }
                            Hint::Point(p) => {
                                check_p2_finite(&format!("{}.hint.point", rp), *p)?;
                            }
                        }
                    }
                    for (mi, m) in dim.measured.iter().enumerate() {
                        check_f64_finite(&format!("{}.measured[{}]", path, mi), *m)?;
                    }
                }
                DrawingItem::Viewport(vp) => {
                    let Some(&sheet_kind) = view_kinds.get(&vp.sheet_key) else {
                        return Err(missing_view(
                            &format!("{}.sheet_key", path),
                            &vp.sheet_key,
                            &vp.obj.sync_key,
                        ));
                    };
                    if sheet_kind != "sheet" {
                        return Err(invalid_drawing(
                            &format!("{}.sheet_key", path),
                            format!(
                                "Viewport '{}' sheet_key '{}' points to a '{}' view instead of a 'sheet'.",
                                vp.obj.sync_key, vp.sheet_key, sheet_kind
                            ),
                            "Set viewport.sheet_key to the sync_key of a 'sheet' view.",
                        ));
                    }
                    if view_kind == "sheet" {
                        return Err(invalid_drawing(
                            &format!("{}.view_key", path),
                            format!(
                                "Viewport '{}' cannot place sheet '{}' onto another sheet.",
                                vp.obj.sync_key, vp.view_key
                            ),
                            "Set viewport.view_key to a non-sheet drawing view.",
                        ));
                    }
                    check_p2_finite(&format!("{}.center_mm", path), vp.center_mm)?;
                    check_f64_finite(&format!("{}.rotation_deg", path), vp.rotation_deg)?;
                    if let Some(s) = vp.scale {
                        check_positive(&format!("{}.scale", path), s, "scale")?;
                    }
                }
                DrawingItem::AnnotationSymbol(sym) => {
                    check_p2_finite(&format!("{}.at", path), sym.at)?;
                    check_f64_finite(&format!("{}.angle_deg", path), sym.angle_deg)?;
                    if sym.family_name.trim().is_empty() || sym.type_name.trim().is_empty() {
                        return Err(invalid_drawing(
                            &path,
                            format!(
                                "Annotation symbol '{}' requires non-empty family_name and type_name.",
                                sym.obj.sync_key
                            ),
                            "Provide both 'family_name' and 'type_name'.",
                        ));
                    }
                }
            }
        }
    }

    // Enrich missing canonical content_hash in place on original JSON Value objects
    if let Some(views_arr) = drw_obj.get_mut("views").and_then(Value::as_array_mut) {
        for v in views_arr.iter_mut() {
            if let Some(m) = v.as_object_mut() {
                ensure_content_hash(m);
            }
        }
    }
    if let Some(items_arr) = drw_obj.get_mut("items").and_then(Value::as_array_mut) {
        for it in items_arr.iter_mut() {
            if let Some(m) = it.as_object_mut() {
                ensure_content_hash(m);
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn serde_preserves_unknown_fields_on_views_items_and_types() {
        let elev_val = json!({
            "sync_key": "bimcraft/elevation/00000000000000000000000000000001",
            "kind": "elevation",
            "name": "North",
            "line": { "start": [0.0, 0.0], "end": [5000.0, 0.0] },
            "mark": [2500.0, -500.0],
            "host_view_key": "bimcraft/floor_plan/00000000000000000000000000000002",
            "future_view_field": { "tag": 42 }
        });
        let view: DrawingView = serde_json::from_value(elev_val).unwrap();
        let DrawingView::Elevation(el) = &view else {
            panic!("expected Elevation");
        };
        assert_eq!(el.mark, Some([2500.0, -500.0]));
        assert_eq!(
            el.host_view_key.as_deref(),
            Some("bimcraft/floor_plan/00000000000000000000000000000002")
        );
        assert_eq!(el.section.obj.extra["future_view_field"], json!({ "tag": 42 }));

        let cloud_val = json!({
            "sync_key": "bimcraft/revision_cloud/00000000000000000000000000000003",
            "kind": "revision_cloud",
            "view_key": "bimcraft/floor_plan/00000000000000000000000000000002",
            "style": "Thin Dash",
            "curves": [{ "type": "line", "start": [0.0, 0.0], "end": [1000.0, 0.0] }],
            "arc_length": 400.0,
            "revision": "B",
            "custom_prop": "keep-me"
        });
        let item: DrawingItem = serde_json::from_value(cloud_val).unwrap();
        let DrawingItem::RevisionCloud(rc) = &item else {
            panic!("expected RevisionCloud");
        };
        assert_eq!(rc.arc_length, 400.0);
        assert_eq!(rc.revision.as_deref(), Some("B"));
        assert_eq!(rc.line.obj.extra["custom_prop"], json!("keep-me"));

        let lp_val = json!({
            "kind": "line_pattern",
            "name": "Custom",
            "segments": [
                { "dash": 3.0 },
                { "space": 1.5 },
                "dot",
                { "dot_length": 1.0 },
                { "offset": { "length": 4.0, "count": 2, "distance": 0.5 } },
                { "wave": { "length": 6.0, "frequency": 2.0, "amplitude": 1.0 } },
                { "zigzag": { "length": 6.0, "frequency": 2.0, "amplitude": 1.0 } },
                { "text": { "length": 8.0, "size": 2.0, "text": "GAS" } }
            ],
            "extra_hint": true
        });
        let ann: AnnotationType = serde_json::from_value(lp_val).unwrap();
        let AnnotationType::LinePattern(lp) = ann else {
            panic!("expected LinePattern");
        };
        assert_eq!(lp.segments.len(), 8);
        assert_eq!(lp.extra["extra_hint"], json!(true));
    }
}
