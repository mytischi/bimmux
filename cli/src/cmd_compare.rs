//! Cross-format 3D BIM model comparison (`bimmux compare <source> <target>`).
//!
//! Supports `.bimc`, `.ifc`, `.glb`, `.gltf`, `.obj`, `.stl`, Scene/BIM IR (`.json`/`.ndjson`/stdin),
//! and live Revit (`revit` or `revit:<target>`) on either side.
//!
//! Pairs elements in strict priority order (GUID -> `sync_key` -> spatial proximity within
//! `--match-radius-mm`, strongly preferring same normalized kind), detects missing, extra,
//! shifted, volume-changed, and class-changed elements, and buckets identical shifts into
//! concise `shifted_groups`.

use crate::cli_args::{Cli, CompareArgs};
use crate::cmd_sync::{check_rpc_ok, pipe_err};
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use crate::plugin::read_bimcraft_via_plugin;
use crate::{clash, ir, pipe};
use bimmux_geom::{
    extract_curve_loop_xy, merge_parts_to_raw_mesh, mesh_is_closed, mesh_signed_volume,
    parse_curve_endpoints, parse_inline_mesh_parts, parse_pt3, resolve_element_mesh,
    PrebuiltMeshMap, RawMesh,
};
use bimmux_import::{build_ir_from_file, ImportFileOptions};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const DEFAULT_QUANT_MIN_MM: f64 = 5.0;
const MAX_SAMPLE_KEYS_PER_GROUP: usize = 5;
const MAX_HUMAN_DETAIL_LINES: usize = 20;
const MIN_POSITIVE_VOLUME_MM3: f64 = 1e-3;

#[derive(Debug, Clone)]
pub struct CompareOptions {
    pub shift_tolerance_mm: f64,
    pub volume_tolerance_pct: f64,
    pub match_radius_mm: f64,
    pub only: Vec<String>,
    pub ignore_kind: Vec<String>,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self {
            shift_tolerance_mm: 5.0,
            volume_tolerance_pct: 5.0,
            match_radius_mm: 15_000.0,
            only: Vec::new(),
            ignore_kind: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchBy {
    Guid,
    SyncKey,
    Proximity,
}

impl MatchBy {
    fn as_str(self) -> &'static str {
        match self {
            MatchBy::Guid => "guid",
            MatchBy::SyncKey => "sync_key",
            MatchBy::Proximity => "proximity",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompareItem {
    pub sync_key: String,
    pub guid: Option<String>,
    pub all_guids: Vec<String>,
    pub name: String,
    pub kind: String,
    pub raw_class: String,
    pub has_geometry: bool,
    pub aabb_min: [f64; 3],
    pub aabb_max: [f64; 3],
    pub centroid: [f64; 3],
    pub volume_mm3: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareSideMeta {
    pub input: String,
    pub format: String,
    pub element_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareTolerances {
    pub shift_tolerance_mm: f64,
    pub volume_tolerance_pct: f64,
    pub match_radius_mm: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareSummary {
    pub source_elements: usize,
    pub target_elements: usize,
    pub paired: usize,
    pub paired_by_guid: usize,
    pub paired_by_sync_key: usize,
    pub paired_by_proximity: usize,
    pub identical: usize,
    pub differences: usize,
    pub missing: usize,
    pub extra: usize,
    pub shifted: usize,
    pub shifted_groups: usize,
    pub volume_changed: usize,
    pub class_changed: usize,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShiftGroup {
    pub kind: String,
    pub count: usize,
    pub dx_mm: f64,
    pub dy_mm: f64,
    pub dz_mm: f64,
    pub dist_mm: f64,
    pub sample_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShiftedElement {
    pub sync_key: String,
    pub target_sync_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guid: Option<String>,
    pub kind: String,
    pub dx_mm: f64,
    pub dy_mm: f64,
    pub dz_mm: f64,
    pub dist_mm: f64,
    pub bbox_delta_mm: f64,
    pub match_by: MatchBy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnmatchedElement {
    pub sync_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guid: Option<String>,
    pub kind: String,
    pub raw_class: String,
    pub name: String,
    pub centroid_mm: [f64; 3],
    pub aabb_min_mm: [f64; 3],
    pub aabb_max_mm: [f64; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_mm3: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VolumeChangedElement {
    pub sync_key: String,
    pub target_sync_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guid: Option<String>,
    pub kind: String,
    pub source_volume_mm3: f64,
    pub target_volume_mm3: f64,
    pub delta_pct: f64,
    pub match_by: MatchBy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassChangedElement {
    pub sync_key: String,
    pub target_sync_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guid: Option<String>,
    pub source_kind: String,
    pub target_kind: String,
    pub source_raw_class: String,
    pub target_raw_class: String,
    pub match_by: MatchBy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareReport {
    pub ok: bool,
    pub matched: bool,
    pub source: CompareSideMeta,
    pub target: CompareSideMeta,
    pub tolerances: CompareTolerances,
    pub summary: CompareSummary,
    pub shifted_groups: Vec<ShiftGroup>,
    pub shifted: Vec<ShiftedElement>,
    pub missing: Vec<UnmatchedElement>,
    pub extra: Vec<UnmatchedElement>,
    pub volume_changed: Vec<VolumeChangedElement>,
    pub class_changed: Vec<ClassChangedElement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RevitBasePointMm {
    #[serde(default)]
    x_mm: f64,
    #[serde(default)]
    y_mm: f64,
    #[serde(default)]
    z_mm: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct RevitCompareSnapshot {
    #[serde(default)]
    pub(crate) document: String,
    #[serde(default)]
    project_base_point: Option<RevitBasePointMm>,
    #[serde(default)]
    survey_point: Option<RevitBasePointMm>,
    #[serde(default)]
    elements: Vec<RevitCompareElement>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RevitCompareElement {
    #[serde(default)]
    id: String,
    #[serde(default)]
    sync_key: String,
    #[serde(default)]
    unique_id: String,
    #[serde(default)]
    ifc_guid: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    solid_volume_mm3: Option<f64>,
    #[serde(default)]
    computed_volume_mm3: Option<f64>,
    #[serde(default)]
    vertices: Vec<f64>,
    #[serde(default)]
    indices: Vec<u32>,
}

enum LoadedPayload {
    Ir {
        doc: Value,
        prebuilt: Option<PrebuiltMeshMap>,
    },
    RevitSnapshot(RevitCompareSnapshot),
}

struct LoadedSide {
    payload: LoadedPayload,
    meta: CompareSideMeta,
}

struct CoordFrame {
    pbp: [f64; 3],
    origin_base: [f64; 3],
    offset_mm: [f64; 3],
    cos_r: f64,
    sin_r: f64,
}

impl CoordFrame {
    fn from_ir_and_snapshot(ir_doc: &Value, snapshot: &RevitCompareSnapshot) -> Self {
        let units = ir_doc.get("units").and_then(Value::as_str).unwrap_or("mm");
        let scale = if units.eq_ignore_ascii_case("m") {
            1000.0
        } else {
            1.0
        };
        let pbp = snapshot
            .project_base_point
            .as_ref()
            .map(|p| [p.x_mm, p.y_mm, p.z_mm])
            .unwrap_or([0.0; 3]);
        let sp = snapshot
            .survey_point
            .as_ref()
            .map(|p| [p.x_mm, p.y_mm, p.z_mm])
            .unwrap_or([0.0; 3]);

        let cs = ir_doc.get("coord_system");
        let origin = cs
            .and_then(|c| c.get("origin"))
            .and_then(Value::as_str)
            .unwrap_or("project_base")
            .trim()
            .to_ascii_lowercase();

        let origin_base = match origin.as_str() {
            "internal" => [0.0; 3],
            "survey" => sp,
            _ => pbp,
        };

        let offset_mm = cs
            .and_then(|c| c.get("offset"))
            .and_then(Value::as_array)
            .filter(|a| a.len() == 3)
            .map(|a| {
                [
                    a[0].as_f64().unwrap_or(0.0) * scale,
                    a[1].as_f64().unwrap_or(0.0) * scale,
                    a[2].as_f64().unwrap_or(0.0) * scale,
                ]
            })
            .unwrap_or([0.0; 3]);

        let rot_deg = cs
            .and_then(|c| c.get("rotation_deg"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let (sin_r, cos_r) = rot_deg.to_radians().sin_cos();

        Self {
            pbp,
            origin_base,
            offset_mm,
            cos_r,
            sin_r,
        }
    }

    /// Transform an IR coordinate point (mm) into Revit Project Coordinates (relative to PBP).
    fn ir_to_project(&self, p: [f64; 3]) -> [f64; 3] {
        let rx = p[0] * self.cos_r - p[1] * self.sin_r;
        let ry = p[0] * self.sin_r + p[1] * self.cos_r;
        [
            rx + self.origin_base[0] + self.offset_mm[0] - self.pbp[0],
            ry + self.origin_base[1] + self.offset_mm[1] - self.pbp[1],
            p[2] + self.origin_base[2] + self.offset_mm[2] - self.pbp[2],
        ]
    }
}

fn apply_coord_frame_to_items(items: &mut [CompareItem], frame: &CoordFrame) {
    for item in items.iter_mut() {
        if !item.has_geometry {
            continue;
        }
        item.centroid = frame.ir_to_project(item.centroid);
        let mn = item.aabb_min;
        let mx = item.aabb_max;
        let mut new_min = [f64::INFINITY; 3];
        let mut new_max = [f64::NEG_INFINITY; 3];
        for &x in &[mn[0], mx[0]] {
            for &y in &[mn[1], mx[1]] {
                for &z in &[mn[2], mx[2]] {
                    let tp = frame.ir_to_project([x, y, z]);
                    for k in 0..3 {
                        new_min[k] = new_min[k].min(tp[k]);
                        new_max[k] = new_max[k].max(tp[k]);
                    }
                }
            }
        }
        item.aabb_min = new_min;
        item.aabb_max = new_max;
    }
}

fn round2(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn round3(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let r = (v * 1000.0).round() / 1000.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn round_pt3(p: [f64; 3]) -> [f64; 3] {
    [round2(p[0]), round2(p[1]), round2(p[2])]
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn format_signed_mm(v: f64) -> String {
    let r = round2(v);
    if r > 0.0 {
        format!("+{:.1}", r)
    } else if r < 0.0 {
        format!("{:.1}", r)
    } else {
        "0.0".to_string()
    }
}

/// Parse `"revit"` or `"revit:<target>"` case-insensitively without slicing multibyte UTF-8.
fn parse_revit_spec(raw: &str) -> Option<Option<&str>> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("revit") {
        return Some(None);
    }
    if trimmed
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("revit:"))
    {
        let suffix = trimmed.get(6..).map(str::trim).unwrap_or("");
        if suffix.is_empty() {
            return Some(None);
        }
        return Some(Some(suffix));
    }
    None
}

fn remap_input_error(err: CliError) -> CliError {
    // Keep exit code 2 exclusively for model differences; report invalid inputs / I/O as exit 1.
    if err.exit_code == EXIT_VALIDATION_OR_DIFF {
        let mut remapped = CliError::new(EXIT_INTERNAL, err.code.clone(), err.message.clone());
        if let Some(ref hint) = err.hint {
            remapped = remapped.with_hint(hint.clone());
        }
        if let Some(ref ctx) = err.context {
            remapped = remapped.with_context(ctx.clone());
        }
        remapped
    } else {
        err
    }
}

fn load_revit_side(
    raw: &str,
    target_selector: Option<&str>,
    expected_doc: Option<&str>,
) -> Result<LoadedSide, CliError> {
    let target = pipe::resolve_target(target_selector)?;
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let cache_path = std::env::temp_dir().join(format!(
        "bimmux_compare_revit_{}_{}.json",
        std::process::id(),
        ts_ms
    ));

    let resp = pipe::call_pipe(
        &target.meta.pipe_name,
        "pull_clash_geometry",
        json!({
            "out_path": cache_path.to_string_lossy(),
            "include_links": false,
            "tracked_only": false,
            "categories": [],
            "sync_keys": [],
            "expected_doc": expected_doc.unwrap_or("")
        }),
        125_000,
    )
    .map_err(pipe_err)?;
    check_rpc_ok(&resp)?;

    let raw_bytes = fs::read(&cache_path).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "IO_ERROR",
            format!(
                "Failed reading Revit compare geometry snapshot '{}': {}",
                cache_path.display(),
                e
            ),
        )
    });
    let _ = fs::remove_file(&cache_path);
    let raw_bytes = raw_bytes?;

    let snapshot: RevitCompareSnapshot = serde_json::from_slice(&raw_bytes).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "SNAPSHOT_PARSE_ERROR",
            format!("Failed parsing Revit geometry snapshot: {}", e),
        )
    })?;

    let doc_name = (!snapshot.document.trim().is_empty())
        .then(|| snapshot.document.clone())
        .or_else(|| target.live_active_document.clone())
        .or_else(|| target.meta.active_document.clone());

    Ok(LoadedSide {
        payload: LoadedPayload::RevitSnapshot(snapshot),
        meta: CompareSideMeta {
            input: raw.to_string(),
            format: "revit".to_string(),
            element_count: 0,
            document: doc_name,
        },
    })
}

fn load_compare_side(
    raw: &str,
    cli: &Cli,
    side_doc: Option<&str>,
) -> Result<LoadedSide, CliError> {
    if let Some(revit_suffix) = parse_revit_spec(raw) {
        let selector = revit_suffix.or(cli.target.as_deref());
        let doc_filter = side_doc.or(cli.doc.as_deref());
        return load_revit_side(raw, selector, doc_filter);
    }

    if raw == "-" {
        let loaded = ir::load_ir(None).map_err(remap_input_error)?;
        return Ok(LoadedSide {
            payload: LoadedPayload::Ir {
                doc: loaded.doc,
                prebuilt: None,
            },
            meta: CompareSideMeta {
                input: "-".to_string(),
                format: "ir".to_string(),
                element_count: 0,
                document: None,
            },
        });
    }

    let path = Path::new(raw);
    if !path.exists() {
        return Err(CliError::new(
            EXIT_INTERNAL,
            "INPUT_NOT_FOUND",
            format!("Model file not found: '{}'.", path.display()),
        )
        .with_hint("Check the file path or pass 'revit[:<target>]' for a live Revit model."));
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "bimc" | "bimcraft" => {
            let doc = read_bimcraft_via_plugin(path).map_err(remap_input_error)?;
            Ok(LoadedSide {
                payload: LoadedPayload::Ir {
                    doc,
                    prebuilt: None,
                },
                meta: CompareSideMeta {
                    input: raw.to_string(),
                    format: "bimc".to_string(),
                    element_count: 0,
                    document: None,
                },
            })
        }
        "ifc" | "glb" | "gltf" | "obj" | "stl" => {
            let mut opts = ImportFileOptions::for_cockpit(
                path.to_path_buf(),
                std::env::temp_dir().join("bimmux_cli_compare_blobs"),
            );
            opts.prebuilt_meshes_only = true;
            let imported = build_ir_from_file(&opts).map_err(|e| {
                CliError::new(
                    EXIT_INTERNAL,
                    "MODEL_IMPORT_FAILED",
                    format!("Failed importing '{}': {}", path.display(), e),
                )
            })?;
            Ok(LoadedSide {
                payload: LoadedPayload::Ir {
                    doc: imported.ir_doc,
                    prebuilt: imported.prebuilt_meshes,
                },
                meta: CompareSideMeta {
                    input: raw.to_string(),
                    format: ext,
                    element_count: 0,
                    document: None,
                },
            })
        }
        "json" | "ndjson" => {
            let loaded = ir::load_ir(Some(path)).map_err(remap_input_error)?;
            Ok(LoadedSide {
                payload: LoadedPayload::Ir {
                    doc: loaded.doc,
                    prebuilt: None,
                },
                meta: CompareSideMeta {
                    input: raw.to_string(),
                    format: if ext == "ndjson" { "ndjson" } else { "ir" }.to_string(),
                    element_count: 0,
                    document: None,
                },
            })
        }
        _ => Err(CliError::new(
            EXIT_INTERNAL,
            "UNSUPPORTED_FORMAT",
            format!("Unsupported model format '{}'.", raw),
        )
        .with_hint(
            "Supported inputs: .bimc, .ifc, .glb, .gltf, .obj, .stl, .json, .ndjson, '-', or 'revit[:<target>]'.",
        )),
    }
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Standard 22-character buildingSMART IFC GlobalIds use a case-sensitive base64 alphabet
/// (`0-9A-Za-z_$`, no hyphens). Hex UUIDs and Revit UniqueIds remain case-insensitive.
fn is_ifc_base64_guid(s: &str) -> bool {
    s.len() == 22
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
}

fn normalize_guid_key(s: &str) -> String {
    if is_ifc_base64_guid(s) {
        s.to_string()
    } else {
        s.to_ascii_lowercase()
    }
}

fn collect_guid_keys(candidates: impl IntoIterator<Item = Option<String>>) -> (Option<String>, Vec<String>) {
    let mut primary: Option<String> = None;
    let mut seen: HashSet<String> = HashSet::new();
    let mut keys: Vec<String> = Vec::new();

    for cand in candidates.into_iter().flatten() {
        if primary.is_none() {
            primary = Some(cand.clone());
        }
        let key = normalize_guid_key(&cand);
        if seen.insert(key.clone()) {
            keys.push(key);
        }
    }

    (primary, keys)
}

fn extract_guids(el: &Value) -> (Option<String>, Vec<String>) {
    let ext = el.get("extensions");
    let candidates = [
        non_empty_str(el.get("revit").and_then(|r| r.get("unique_id"))),
        non_empty_str(ext.and_then(|x| x.get("ifc_global_id"))),
        non_empty_str(
            ext.and_then(|x| x.get("ifc"))
                .and_then(|i| i.get("global_id")),
        ),
        non_empty_str(el.get("ifc_guid")),
        non_empty_str(ext.and_then(|x| x.get("bimcraft_guid"))),
        non_empty_str(
            ext.and_then(|x| x.get("bimcraft"))
                .and_then(|b| b.get("guid")),
        ),
        non_empty_str(el.get("guid")),
        non_empty_str(el.get("global_id")),
    ];

    collect_guid_keys(candidates)
}

fn map_ifc_class(cls: &str) -> Option<&'static str> {
    match cls.trim().to_ascii_lowercase().as_str() {
        "ifcwall" | "ifcwallstandardcase" | "ifcwallementedcase" | "ifccurtainwall" => Some("wall"),
        "ifcwindow" | "ifcwindowstandardcase" => Some("window"),
        "ifcdoor" | "ifcdoorstandardcase" => Some("door"),
        "ifcslab" | "ifcslabstandardcase" | "ifcslabelementedcase" => Some("floor"),
        "ifcroof" => Some("roof"),
        "ifccovering" => Some("ceiling"),
        "ifccolumn" | "ifccolumnstandardcase" => Some("column"),
        "ifcbeam" | "ifcbeamstandardcase" | "ifcmember" | "ifcmemberstandardcase" | "ifcplate" => {
            Some("beam")
        }
        "ifcstair" | "ifcstairflight" => Some("stair"),
        "ifcramp" | "ifcrampflight" => Some("ramp"),
        "ifcrailing" => Some("railing"),
        "ifcfooting" | "ifcpile" => Some("foundation"),
        "ifcfurniture" | "ifcfurnishingelement" => Some("furniture"),
        "ifcspace" => Some("room"),
        "ifcsite" | "ifcgeographicelement" => Some("toposolid"),
        "ifcexternalspatialelement" => Some("property_line"),
        "ifcpipesegment" | "ifcpipefitting" => Some("pipe"),
        "ifcductsegment" | "ifcductfitting" => Some("duct"),
        "ifccablecarriersegment" | "ifccablecarrierfitting" => Some("cable_tray"),
        "ifccablesegment" | "ifcconduitsegment" => Some("conduit"),
        "ifcflowterminal"
        | "ifcflowcontroller"
        | "ifcairterminal"
        | "ifcenergyconversiondevice"
        | "ifcdistributionelement"
        | "ifcdistributionflowelement"
        | "ifcdistributioncontrolelement"
        | "ifcsanitaryterminal"
        | "ifclightfixture" => Some("mep_equipment"),
        "ifcbuildingelementproxy" => Some("generic_model"),
        _ => None,
    }
}

fn map_category(cat: &str) -> Option<&'static str> {
    match cat.trim().to_lowercase().as_str() {
        "ost_walls" | "walls" | "wall" | "стены" => Some("wall"),
        "ost_windows" | "windows" | "window" | "окна" => Some("window"),
        "ost_doors" | "doors" | "door" | "двери" => Some("door"),
        "ost_floors" | "floors" | "floor" | "slabs" | "slab" | "перекрытия" => Some("floor"),
        "ost_roofs" | "roofs" | "roof" | "крыши" => Some("roof"),
        "ost_ceilings" | "ceilings" | "ceiling" | "потолки" => Some("ceiling"),
        "ost_columns"
        | "ost_structuralcolumns"
        | "columns"
        | "structural columns"
        | "column"
        | "колонны"
        | "несущие колонны" => Some("column"),
        "ost_structuralframing" | "structural framing" | "beams" | "beam" | "каркас несущий" => {
            Some("beam")
        }
        "ost_stairs" | "stairs" | "stair" | "лестницы" => Some("stair"),
        "ost_ramps" | "ramps" | "ramp" | "пандусы" => Some("ramp"),
        "ost_stairsrailing" | "ost_railings" | "railings" | "railing" | "ограждения" => {
            Some("railing")
        }
        "ost_structuralfoundation"
        | "structural foundations"
        | "foundation"
        | "фундамент несущей конструкции" => Some("foundation"),
        "ost_furniture" | "furniture" | "мебель" => Some("furniture"),
        "ost_rooms" | "rooms" | "room" | "помещения" => Some("room"),
        "ost_areas" | "areas" | "area" | "зоны" => Some("area"),
        "ost_toposolid" | "ost_topography" | "toposolid" | "топоповерхность" | "топография" => {
            Some("toposolid")
        }
        "ost_site" | "site" | "генплан" => Some("site"),
        "ost_pipecurves" | "ost_pipefitting" | "pipes" | "pipe" | "трубы" => Some("pipe"),
        "ost_ductcurves" | "ost_ductfitting" | "ducts" | "duct" | "воздуховоды" => Some("duct"),
        "ost_cabletray"
        | "ost_cabletrayfitting"
        | "cable trays"
        | "cable_tray"
        | "кабельные лотки" => Some("cable_tray"),
        "ost_conduit" | "ost_conduitfitting" | "conduits" | "conduit" | "короба" => Some("conduit"),
        "ost_mechanicalequipment"
        | "ost_plumbingfixtures"
        | "ost_lightingfixtures"
        | "ost_electricalequipment"
        | "mechanical equipment"
        | "оборудование" => Some("mep_equipment"),
        "ost_genericmodel"
        | "generic models"
        | "generic_model"
        | "обобщенные модели"
        | "обобщённые модели" => Some("generic_model"),
        "ost_curtainwallpanels" | "curtain panels" | "панели витража" => Some("curtain_panel"),
        "ost_curtainwallmullions" | "curtain wall mullions" | "импосты витража" => {
            Some("curtain_mullion")
        }
        _ => None,
    }
}

pub fn normalize_kind_token(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(mapped) = map_ifc_class(trimmed) {
        return mapped.to_string();
    }
    if let Some(mapped) = map_category(trimmed) {
        return mapped.to_string();
    }
    let low = trimmed.to_ascii_lowercase();
    match low.as_str() {
        "slab" => "floor".to_string(),
        "curtain_wall" => "wall".to_string(),
        "direct_shape" | "component" | "component_family" | "family_instance" | "" => {
            "generic_model".to_string()
        }
        _ => low,
    }
}

fn normalize_element_kind(
    el: &Value,
    family_def_categories: &HashMap<String, String>,
) -> (String, String) {
    let ir_kind = non_empty_str(el.get("kind")).unwrap_or_default();
    let ir_kind_low = ir_kind.to_ascii_lowercase();

    let ifc_class = non_empty_str(el.get("extensions").and_then(|x| x.get("ifc_class")))
        .or_else(|| {
            non_empty_str(
                el.get("extensions")
                    .and_then(|x| x.get("ifc"))
                    .and_then(|i| i.get("class")),
            )
        })
        .or_else(|| non_empty_str(el.get("ifc_class")));

    // Look up `family_ref` in `family_def_categories` first, falling back to `family_name` on map miss.
    let fdef_cat = non_empty_str(el.get("family_ref"))
        .and_then(|k| family_def_categories.get(&k.to_ascii_lowercase()).cloned())
        .or_else(|| {
            non_empty_str(el.get("family_name"))
                .and_then(|k| family_def_categories.get(&k.to_ascii_lowercase()).cloned())
        });

    let bimcraft_cat = non_empty_str(
        el.get("extensions")
            .and_then(|x| x.get("bimcraft_category")),
    );

    let category = non_empty_str(el.get("category"))
        .or_else(|| non_empty_str(el.get("revit").and_then(|r| r.get("category"))))
        .or(fdef_cat);

    let is_generic_container = matches!(
        ir_kind_low.as_str(),
        "" | "direct_shape" | "component" | "component_family" | "family_instance"
    );

    let raw_class = if let Some(ref ic) = ifc_class {
        ic.clone()
    } else if is_generic_container {
        category
            .clone()
            .or_else(|| {
                bimcraft_cat
                    .as_deref()
                    .and_then(|bc| map_category(bc).map(|_| bc.to_string()))
            })
            .or_else(|| (!ir_kind.is_empty()).then(|| ir_kind.clone()))
            .unwrap_or_else(|| "generic_model".to_string())
    } else {
        ir_kind.clone()
    };

    let normalized = if is_generic_container {
        ifc_class
            .as_deref()
            .and_then(map_ifc_class)
            .or_else(|| category.as_deref().and_then(map_category))
            .or_else(|| bimcraft_cat.as_deref().and_then(map_category))
            .unwrap_or("generic_model")
            .to_string()
    } else if ir_kind_low == "slab" {
        "floor".to_string()
    } else if ir_kind_low == "curtain_wall" {
        "wall".to_string()
    } else {
        ir_kind_low
    };

    (normalized, raw_class)
}

fn parse_positive_f64(val: Option<&Value>) -> Option<f64> {
    let v = val.and_then(Value::as_f64)?;
    if v.is_finite() && v > 0.0 {
        Some(v)
    } else {
        None
    }
}

fn extract_quantity_volume_mm3(el: &Value) -> Option<f64> {
    if let Some(q) = el.get("quantities").and_then(Value::as_object) {
        if let Some(v_mm3) = parse_positive_f64(q.get("volume_mm3")) {
            return Some(v_mm3);
        }
        if let Some(v_m3) = parse_positive_f64(q.get("volume_m3")) {
            return Some(v_m3 * 1e9);
        }
    }
    if let Some(ifc_q) = el
        .get("extensions")
        .and_then(|x| x.get("ifc"))
        .and_then(|i| i.get("quantities"))
        .and_then(Value::as_object)
    {
        for suffix in [".NetVolume", ".GrossVolume", "NetVolume", "GrossVolume"] {
            for (k, v) in ifc_q {
                if k.ends_with(suffix) {
                    if let Some(v_m3) = parse_positive_f64(Some(v)) {
                        return Some(v_m3 * 1e9);
                    }
                }
            }
        }
    }
    None
}

fn clash_body_volume_mm3(body: &clash::ClashBody) -> Option<f64> {
    let verts: Vec<[f64; 3]> = body
        .mesh
        .vertices()
        .iter()
        .map(|v| [v.x, v.y, v.z])
        .collect();
    let tris: Vec<[u32; 3]> = body.mesh.indices().to_vec();
    if verts.len() < 4 || tris.len() < 4 {
        return None;
    }
    let raw: RawMesh = (verts, tris);
    if !mesh_is_closed(&raw) {
        return None;
    }
    let vol = mesh_signed_volume(&raw).abs();
    if vol.is_finite() && vol > MIN_POSITIVE_VOLUME_MM3 {
        Some(vol)
    } else {
        None
    }
}

struct MeshGeomSummary {
    aabb_min: [f64; 3],
    aabb_max: [f64; 3],
    centroid: [f64; 3],
    volume_mm3: Option<f64>,
}

fn raw_mesh_geom(raw: &RawMesh) -> Option<MeshGeomSummary> {
    let (verts, tris) = raw;
    if verts.len() < 3 || tris.is_empty() {
        return None;
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    for v in verts {
        if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
            return None;
        }
        for k in 0..3 {
            mn[k] = mn[k].min(v[k]);
            mx[k] = mx[k].max(v[k]);
        }
    }
    let c = [
        (mn[0] + mx[0]) * 0.5,
        (mn[1] + mx[1]) * 0.5,
        (mn[2] + mx[2]) * 0.5,
    ];
    let vol = if verts.len() >= 4 && tris.len() >= 4 && mesh_is_closed(raw) {
        let v = mesh_signed_volume(raw).abs();
        (v.is_finite() && v > MIN_POSITIVE_VOLUME_MM3).then_some(v)
    } else {
        None
    };
    Some(MeshGeomSummary {
        aabb_min: mn,
        aabb_max: mx,
        centroid: c,
        volume_mm3: vol,
    })
}

fn fallback_inline_mesh_geom(el: &Value, scale: f64) -> Option<MeshGeomSummary> {
    let raw = parse_inline_mesh_parts(el, scale)
        .and_then(|mp| merge_parts_to_raw_mesh(&mp))
        .or_else(|| resolve_element_mesh(el, scale))?;
    raw_mesh_geom(&raw)
}

fn parse_param_length_mm(
    params: Option<&Map<String, Value>>,
    keys: &[&str],
    scale: f64,
) -> Option<f64> {
    let map = params?;
    for &wanted in keys {
        let entry = map.get(wanted).or_else(|| {
            map.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(wanted))
                .map(|(_, v)| v)
        });
        let Some(val) = entry else {
            continue;
        };
        if let Some(num) = val.as_f64() {
            if num.is_finite() && num > 0.0 {
                return Some(num * scale);
            }
        } else if let Some(obj) = val.as_object() {
            if let Some(num) = obj.get("value").and_then(Value::as_f64) {
                if num.is_finite() && num > 0.0 {
                    let unit = obj
                        .get("unit")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    let factor = match unit.as_str() {
                        "mm" => 1.0,
                        "cm" => 10.0,
                        "m" => 1000.0,
                        "in" => 25.4,
                        "ft" => 304.8,
                        _ => scale,
                    };
                    return Some(num * factor);
                }
            }
        }
    }
    None
}

fn parse_opening_dims_mm(el: &Value) -> (Option<f64>, Option<f64>) {
    let Some(arr) = el
        .get("extensions")
        .and_then(|x| x.get("opening_dims_mm"))
        .and_then(Value::as_array)
    else {
        return (None, None);
    };
    let w = arr
        .first()
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0);
    let h = arr
        .get(1)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0);
    (w, h)
}

fn fallback_bbox_for_element(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Option<([f64; 3], [f64; 3])> {
    // 1. Explicit bbox_min / bbox_max or bbox.{min,max}
    let bmin = el
        .get("bbox_min")
        .or_else(|| el.get("bbox").and_then(|b| b.get("min")))
        .and_then(|v| parse_pt3(v, scale));
    let bmax = el
        .get("bbox_max")
        .or_else(|| el.get("bbox").and_then(|b| b.get("max")))
        .and_then(|v| parse_pt3(v, scale));
    if let (Some(mn), Some(mx)) = (bmin, bmax) {
        let min = [mn[0].min(mx[0]), mn[1].min(mx[1]), mn[2].min(mx[2])];
        let max = [mn[0].max(mx[0]), mn[1].max(mx[1]), mn[2].max(mx[2])];
        return Some((min, max));
    }

    let level = non_empty_str(el.get("level")).unwrap_or_default();
    let lvl_z = level_z.get(&level.to_ascii_lowercase()).copied();
    let params = el.get("parameters").and_then(Value::as_object);

    // 2. Polygon boundary BEFORE `location` so room/area polygons (which also carry a user-clicked
    //    `location` tag point) use their true polygon bounding box instead of a zero-area vertical line.
    if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
        let (pts, first_z) = extract_curve_loop_xy(bnd, scale);
        if !pts.is_empty() {
            let mut xmin = f64::INFINITY;
            let mut xmax = f64::NEG_INFINITY;
            let mut ymin = f64::INFINITY;
            let mut ymax = f64::NEG_INFINITY;
            for p in &pts {
                xmin = xmin.min(p[0]);
                xmax = xmax.max(p[0]);
                ymin = ymin.min(p[1]);
                ymax = ymax.max(p[1]);
            }
            let z0 = lvl_z.or(first_z).unwrap_or(0.0);
            let h = parse_positive_f64(el.get("height_mm"))
                .or_else(|| parse_positive_f64(el.get("height")).map(|v| v * scale))
                .or_else(|| parse_param_length_mm(params, &["Height", "Unbounded Height"], scale))
                .unwrap_or(0.0);
            return Some(([xmin, ymin, z0], [xmax, ymax, z0 + h]));
        }
    }

    // 3. Point-based element (`location` or `base_point`, e.g. parametric window/door/family_instance)
    if let Some(mut loc) = el
        .get("location")
        .or_else(|| el.get("base_point"))
        .and_then(|p| parse_pt3(p, scale))
    {
        if loc[2].abs() < 1e-3 {
            if let Some(lz) = lvl_z {
                loc[2] = lz;
            }
        }
        let sill = el
            .get("sill_height")
            .and_then(Value::as_f64)
            .map(|v| v * scale)
            .or_else(|| el.get("sill_height_mm").and_then(Value::as_f64))
            .unwrap_or(0.0);
        if sill.abs() > 1e-3 && lvl_z.is_some_and(|lz| (loc[2] - lz).abs() < 1e-3) {
            loc[2] += sill;
        }
        let (open_w, open_h) = parse_opening_dims_mm(el);
        let w = parse_positive_f64(el.get("width_mm"))
            .or_else(|| parse_positive_f64(el.get("width")).map(|v| v * scale))
            .or(open_w)
            .or_else(|| parse_param_length_mm(params, &["Width", "Rough Width"], scale));
        let d = parse_positive_f64(el.get("depth_mm"))
            .or_else(|| parse_positive_f64(el.get("thickness_mm")))
            .or_else(|| parse_positive_f64(el.get("depth")).map(|v| v * scale))
            .or_else(|| parse_positive_f64(el.get("thickness")).map(|v| v * scale))
            .or_else(|| parse_param_length_mm(params, &["Depth", "Thickness"], scale));
        let h = parse_positive_f64(el.get("height_mm"))
            .or_else(|| parse_positive_f64(el.get("height")).map(|v| v * scale))
            .or(open_h)
            .or_else(|| parse_param_length_mm(params, &["Height", "Rough Height"], scale));
        let hw = w.unwrap_or(0.0) * 0.5;
        let hd = d.unwrap_or(0.0) * 0.5;
        let hz = h.unwrap_or(0.0);
        return Some((
            [loc[0] - hw, loc[1] - hd, loc[2]],
            [loc[0] + hw, loc[1] + hd, loc[2] + hz],
        ));
    }

    // 4. Curve endpoints fallback
    if let Some(curve) = el.get("curve") {
        if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
            return Some((
                [p0[0].min(p1[0]), p0[1].min(p1[1]), p0[2].min(p1[2])],
                [p0[0].max(p1[0]), p0[1].max(p1[1]), p0[2].max(p1[2])],
            ));
        }
    }

    None
}

fn parse_kind_filters(raw_list: &[String]) -> HashSet<String> {
    raw_list
        .iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_kind_token)
        .collect()
}

pub fn extract_compare_items(
    doc: &Value,
    side_label: &str,
    prebuilt: Option<&PrebuiltMeshMap>,
    only_kinds: &HashSet<String>,
    ignore_kinds: &HashSet<String>,
) -> (Vec<CompareItem>, Vec<String>) {
    let units = doc.get("units").and_then(Value::as_str).unwrap_or("mm");
    let scale = if units.eq_ignore_ascii_case("m") {
        1000.0
    } else {
        1.0
    };

    let Some(elements) = doc.get("elements").and_then(Value::as_array) else {
        return (Vec::new(), Vec::new());
    };

    // Level elevations for fallback point/boundary placement
    let mut level_z: HashMap<String, f64> = HashMap::new();
    for el in elements {
        if el
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k.eq_ignore_ascii_case("level"))
        {
            let z = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(n) = non_empty_str(el.get("name")) {
                level_z.insert(n.to_ascii_lowercase(), z);
            }
            if let Some(sk) = non_empty_str(el.get("sync_key")) {
                level_z.insert(sk.to_ascii_lowercase(), z);
            }
        }
    }

    // Family definition categories (IR v0.3): index `key`, `family_name`, and `name`.
    let mut family_def_categories: HashMap<String, String> = HashMap::new();
    if let Some(fdefs) = doc.get("family_definitions").and_then(Value::as_object) {
        for (fname, fdef) in fdefs {
            if let Some(cat) = non_empty_str(fdef.get("category")) {
                family_def_categories.insert(fname.trim().to_ascii_lowercase(), cat.clone());
                for field in ["key", "family_name", "name"] {
                    if let Some(alias) = non_empty_str(fdef.get(field)) {
                        family_def_categories
                            .entry(alias.to_ascii_lowercase())
                            .or_insert_with(|| cat.clone());
                    }
                }
            }
        }
    } else if let Some(fdefs) = doc.get("family_definitions").and_then(Value::as_array) {
        for fdef in fdefs {
            let Some(cat) = non_empty_str(fdef.get("category")) else {
                continue;
            };
            if let Some(key) = non_empty_str(fdef.get("key")) {
                family_def_categories.insert(key.to_ascii_lowercase(), cat.clone());
            }
            for field in ["family_name", "name"] {
                if let Some(alias) = non_empty_str(fdef.get(field)) {
                    family_def_categories
                        .entry(alias.to_ascii_lowercase())
                        .or_insert_with(|| cat.clone());
                }
            }
        }
    }

    // Build closed 3D meshes via bimmux-clash for parametric + mesh + IFC prebuilt elements
    let bodies_res = clash::bodies_from_ir_with_diagnostics(doc, side_label, None, prebuilt);
    let mut bodies_by_key: HashMap<String, &clash::ClashBody> =
        HashMap::with_capacity(bodies_res.bodies.len());
    for b in &bodies_res.bodies {
        bodies_by_key.entry(b.sync_key.clone()).or_insert(b);
    }

    let mut items = Vec::with_capacity(elements.len());
    let warnings = Vec::new();

    for (idx, el) in elements.iter().enumerate() {
        let raw_ir_kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        // Skip non-physical datum/void markers unless explicitly requested via --only
        if matches!(raw_ir_kind.as_str(), "level" | "grid" | "opening")
            && !only_kinds.contains(&raw_ir_kind)
        {
            continue;
        }

        let (kind, raw_class) = normalize_element_kind(el, &family_def_categories);

        if !only_kinds.is_empty() && !only_kinds.contains(&kind) {
            continue;
        }
        if ignore_kinds.contains(&kind) {
            continue;
        }

        let sync_key = non_empty_str(el.get("sync_key")).unwrap_or_else(|| format!("el_{}", idx));
        let name = non_empty_str(el.get("name")).unwrap_or_else(|| sync_key.clone());
        let (guid, all_guids) = extract_guids(el);

        let qty_vol = extract_quantity_volume_mm3(el);
        let prebuilt_entry = prebuilt.and_then(|pm| pm.get(&sync_key));

        let (has_geometry, aabb_min, aabb_max, centroid, volume_mm3) =
            if let Some(body) = bodies_by_key.get(&sync_key) {
                let vol = prebuilt_entry
                    .and_then(|pe| pe.summary.closed_volume_m3)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| v * 1e9)
                    .or_else(|| clash_body_volume_mm3(body))
                    .or(qty_vol);
                (true, body.aabb_min, body.aabb_max, body.centroid, vol)
            } else if let Some(pe) = prebuilt_entry {
                let b0 = pe.summary.bbox_min_m;
                let b1 = pe.summary.bbox_max_m;
                let mn = [b0[0] * 1000.0, b0[1] * 1000.0, b0[2] * 1000.0];
                let mx = [b1[0] * 1000.0, b1[1] * 1000.0, b1[2] * 1000.0];
                let c = [
                    (mn[0] + mx[0]) * 0.5,
                    (mn[1] + mx[1]) * 0.5,
                    (mn[2] + mx[2]) * 0.5,
                ];
                let vol = pe
                    .summary
                    .closed_volume_m3
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| v * 1e9)
                    .or(qty_vol);
                (true, mn, mx, c, vol)
            } else if let Some(mg) = fallback_inline_mesh_geom(el, scale) {
                (true, mg.aabb_min, mg.aabb_max, mg.centroid, mg.volume_mm3.or(qty_vol))
            } else if let Some((mn, mx)) = fallback_bbox_for_element(el, scale, &level_z) {
                let c = [
                    (mn[0] + mx[0]) * 0.5,
                    (mn[1] + mx[1]) * 0.5,
                    (mn[2] + mx[2]) * 0.5,
                ];
                (true, mn, mx, c, qty_vol)
            } else {
                (false, [0.0; 3], [0.0; 3], [0.0; 3], qty_vol)
            };

        items.push(CompareItem {
            sync_key,
            guid,
            all_guids,
            name,
            kind,
            raw_class,
            has_geometry,
            aabb_min,
            aabb_max,
            centroid,
            volume_mm3,
        });
    }

    (items, warnings)
}

fn pick_best_unmatched_candidate(
    src: &CompareItem,
    candidates: &[usize],
    target_items: &[CompareItem],
    target_matched: &[bool],
) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for &ti in candidates {
        if target_matched.get(ti).copied().unwrap_or(true) {
            continue;
        }
        let Some(tgt) = target_items.get(ti) else {
            continue;
        };
        let d = if src.has_geometry && tgt.has_geometry {
            dist3(src.centroid, tgt.centroid)
        } else {
            0.0
        };
        match best {
            None => best = Some((ti, d)),
            Some((_, best_d)) if d < best_d => best = Some((ti, d)),
            _ => {}
        }
    }
    best.map(|(ti, _)| ti)
}

fn run_proximity_pass(
    source_items: &[CompareItem],
    target_items: &[CompareItem],
    source_matched: &mut [bool],
    target_matched: &mut [bool],
    match_radius_mm: f64,
    same_kind_only: bool,
    pairs: &mut Vec<(usize, usize, MatchBy)>,
) {
    if !match_radius_mm.is_finite() || match_radius_mm < 0.0 {
        return;
    }

    let unmatched_src: Vec<usize> = source_items
        .iter()
        .enumerate()
        .filter(|(i, it)| !source_matched[*i] && it.has_geometry)
        .map(|(i, _)| i)
        .collect();
    let unmatched_tgt: Vec<usize> = target_items
        .iter()
        .enumerate()
        .filter(|(i, it)| !target_matched[*i] && it.has_geometry)
        .map(|(i, _)| i)
        .collect();

    if unmatched_src.is_empty() || unmatched_tgt.is_empty() {
        return;
    }

    let cell_size = match_radius_mm.max(1.0);
    let can_use_grid = unmatched_tgt.iter().all(|&ti| {
        let c = target_items[ti].centroid;
        c[0].is_finite()
            && c[1].is_finite()
            && c[2].is_finite()
            && (c[0] / cell_size).abs() < 1e12
            && (c[1] / cell_size).abs() < 1e12
            && (c[2] / cell_size).abs() < 1e12
    }) && unmatched_src.iter().all(|&si| {
        let c = source_items[si].centroid;
        c[0].is_finite()
            && c[1].is_finite()
            && c[2].is_finite()
            && (c[0] / cell_size).abs() < 1e12
            && (c[1] / cell_size).abs() < 1e12
            && (c[2] / cell_size).abs() < 1e12
    });

    let cell_of = |c: [f64; 3]| -> (i64, i64, i64) {
        (
            (c[0] / cell_size).floor() as i64,
            (c[1] / cell_size).floor() as i64,
            (c[2] / cell_size).floor() as i64,
        )
    };

    let mut candidates: Vec<(f64, usize, usize)> = Vec::new();
    let radius_sq = match_radius_mm * match_radius_mm;

    if can_use_grid {
        let mut grid: HashMap<(i64, i64, i64), Vec<usize>> = HashMap::new();
        for &ti in &unmatched_tgt {
            grid.entry(cell_of(target_items[ti].centroid))
                .or_default()
                .push(ti);
        }
        for &si in &unmatched_src {
            let src = &source_items[si];
            let (cx, cy, cz) = cell_of(src.centroid);
            for ox in -1..=1 {
                for oy in -1..=1 {
                    for oz in -1..=1 {
                        if let Some(bucket) = grid.get(&(cx + ox, cy + oy, cz + oz)) {
                            for &ti in bucket {
                                let tgt = &target_items[ti];
                                if same_kind_only && src.kind != tgt.kind {
                                    continue;
                                }
                                let dx = tgt.centroid[0] - src.centroid[0];
                                let dy = tgt.centroid[1] - src.centroid[1];
                                let dz = tgt.centroid[2] - src.centroid[2];
                                let d2 = dx * dx + dy * dy + dz * dz;
                                if d2 <= radius_sq + 1e-9 {
                                    candidates.push((d2.sqrt(), si, ti));
                                }
                            }
                        }
                    }
                }
            }
        }
    } else {
        for &si in &unmatched_src {
            let src = &source_items[si];
            for &ti in &unmatched_tgt {
                let tgt = &target_items[ti];
                if same_kind_only && src.kind != tgt.kind {
                    continue;
                }
                let dx = tgt.centroid[0] - src.centroid[0];
                let dy = tgt.centroid[1] - src.centroid[1];
                let dz = tgt.centroid[2] - src.centroid[2];
                let d2 = dx * dx + dy * dy + dz * dz;
                if d2 <= radius_sq + 1e-9 {
                    candidates.push((d2.sqrt(), si, ti));
                }
            }
        }
    }

    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));

    for (_, si, ti) in candidates {
        if !source_matched[si] && !target_matched[ti] {
            source_matched[si] = true;
            target_matched[ti] = true;
            pairs.push((si, ti, MatchBy::Proximity));
        }
    }
}

pub fn compare_items(
    source_items: &[CompareItem],
    target_items: &[CompareItem],
    mut source_meta: CompareSideMeta,
    mut target_meta: CompareSideMeta,
    opts: &CompareOptions,
    warnings: Vec<String>,
) -> CompareReport {
    let t0 = Instant::now();
    source_meta.element_count = source_items.len();
    target_meta.element_count = target_items.len();

    let mut source_matched = vec![false; source_items.len()];
    let mut target_matched = vec![false; target_items.len()];
    let mut pairs: Vec<(usize, usize, MatchBy)> = Vec::new();

    // Pass 1: Exact GUID match (case-insensitive)
    let mut tgt_by_guid: HashMap<String, Vec<usize>> = HashMap::new();
    for (ti, item) in target_items.iter().enumerate() {
        for g in &item.all_guids {
            tgt_by_guid.entry(g.clone()).or_default().push(ti);
        }
    }
    for (si, src) in source_items.iter().enumerate() {
        if src.all_guids.is_empty() {
            continue;
        }
        let mut matched_ti: Option<usize> = None;
        for g in &src.all_guids {
            if let Some(cands) = tgt_by_guid.get(g) {
                if let Some(ti) =
                    pick_best_unmatched_candidate(src, cands, target_items, &target_matched)
                {
                    matched_ti = Some(ti);
                    break;
                }
            }
        }
        if let Some(ti) = matched_ti {
            source_matched[si] = true;
            target_matched[ti] = true;
            pairs.push((si, ti, MatchBy::Guid));
        }
    }

    // Pass 2: Exact sync_key match
    let mut tgt_by_sk: HashMap<&str, Vec<usize>> = HashMap::new();
    for (ti, item) in target_items.iter().enumerate() {
        if !target_matched[ti] && !item.sync_key.is_empty() {
            tgt_by_sk
                .entry(item.sync_key.as_str())
                .or_default()
                .push(ti);
        }
    }
    for (si, src) in source_items.iter().enumerate() {
        if source_matched[si] || src.sync_key.is_empty() {
            continue;
        }
        if let Some(cands) = tgt_by_sk.get(src.sync_key.as_str()) {
            if let Some(ti) =
                pick_best_unmatched_candidate(src, cands, target_items, &target_matched)
            {
                source_matched[si] = true;
                target_matched[ti] = true;
                pairs.push((si, ti, MatchBy::SyncKey));
            }
        }
    }

    // Pass 3a: Spatial proximity fallback (same normalized kind first)
    run_proximity_pass(
        source_items,
        target_items,
        &mut source_matched,
        &mut target_matched,
        opts.match_radius_mm,
        true,
        &mut pairs,
    );

    // Pass 3b: Spatial proximity fallback (any kind for remaining unmatched)
    run_proximity_pass(
        source_items,
        target_items,
        &mut source_matched,
        &mut target_matched,
        opts.match_radius_mm,
        false,
        &mut pairs,
    );

    let mut paired_by_guid = 0usize;
    let mut paired_by_sync_key = 0usize;
    let mut paired_by_proximity = 0usize;
    let mut identical = 0usize;

    let mut shifted: Vec<ShiftedElement> = Vec::new();
    let mut volume_changed: Vec<VolumeChangedElement> = Vec::new();
    let mut class_changed: Vec<ClassChangedElement> = Vec::new();

    for &(si, ti, match_by) in &pairs {
        match match_by {
            MatchBy::Guid => paired_by_guid += 1,
            MatchBy::SyncKey => paired_by_sync_key += 1,
            MatchBy::Proximity => paired_by_proximity += 1,
        }
        let src = &source_items[si];
        let tgt = &target_items[ti];
        let guid = src.guid.clone().or_else(|| tgt.guid.clone());
        let mut any_diff = false;

        if src.has_geometry && tgt.has_geometry {
            let dx = tgt.centroid[0] - src.centroid[0];
            let dy = tgt.centroid[1] - src.centroid[1];
            let dz = tgt.centroid[2] - src.centroid[2];
            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
            let bbox_delta = (0..3)
                .map(|axis| {
                    (tgt.aabb_min[axis] - src.aabb_min[axis])
                        .abs()
                        .max((tgt.aabb_max[axis] - src.aabb_max[axis]).abs())
                })
                .fold(0.0_f64, f64::max);
            if dist > opts.shift_tolerance_mm {
                any_diff = true;
                shifted.push(ShiftedElement {
                    sync_key: src.sync_key.clone(),
                    target_sync_key: tgt.sync_key.clone(),
                    guid: guid.clone(),
                    kind: src.kind.clone(),
                    dx_mm: round2(dx),
                    dy_mm: round2(dy),
                    dz_mm: round2(dz),
                    dist_mm: round2(dist),
                    bbox_delta_mm: round2(bbox_delta),
                    match_by,
                });
            }
        }

        if let (Some(vs), Some(vt)) = (src.volume_mm3, tgt.volume_mm3) {
            if vs > MIN_POSITIVE_VOLUME_MM3 && vt > MIN_POSITIVE_VOLUME_MM3 {
                let delta_pct = ((vt - vs) / vs) * 100.0;
                if delta_pct.abs() > opts.volume_tolerance_pct {
                    any_diff = true;
                    volume_changed.push(VolumeChangedElement {
                        sync_key: src.sync_key.clone(),
                        target_sync_key: tgt.sync_key.clone(),
                        guid: guid.clone(),
                        kind: src.kind.clone(),
                        source_volume_mm3: round2(vs),
                        target_volume_mm3: round2(vt),
                        delta_pct: round2(delta_pct),
                        match_by,
                    });
                }
            }
        }

        if src.kind != tgt.kind {
            any_diff = true;
            class_changed.push(ClassChangedElement {
                sync_key: src.sync_key.clone(),
                target_sync_key: tgt.sync_key.clone(),
                guid,
                source_kind: src.kind.clone(),
                target_kind: tgt.kind.clone(),
                source_raw_class: src.raw_class.clone(),
                target_raw_class: tgt.raw_class.clone(),
                match_by,
            });
        }

        if !any_diff {
            identical += 1;
        }
    }

    let missing: Vec<UnmatchedElement> = source_items
        .iter()
        .enumerate()
        .filter(|(i, _)| !source_matched[*i])
        .map(|(_, it)| UnmatchedElement {
            sync_key: it.sync_key.clone(),
            guid: it.guid.clone(),
            kind: it.kind.clone(),
            raw_class: it.raw_class.clone(),
            name: it.name.clone(),
            centroid_mm: round_pt3(it.centroid),
            aabb_min_mm: round_pt3(it.aabb_min),
            aabb_max_mm: round_pt3(it.aabb_max),
            volume_mm3: it.volume_mm3.map(round2),
        })
        .collect();

    let extra: Vec<UnmatchedElement> = target_items
        .iter()
        .enumerate()
        .filter(|(i, _)| !target_matched[*i])
        .map(|(_, it)| UnmatchedElement {
            sync_key: it.sync_key.clone(),
            guid: it.guid.clone(),
            kind: it.kind.clone(),
            raw_class: it.raw_class.clone(),
            name: it.name.clone(),
            centroid_mm: round_pt3(it.centroid),
            aabb_min_mm: round_pt3(it.aabb_min),
            aabb_max_mm: round_pt3(it.aabb_max),
            volume_mm3: it.volume_mm3.map(round2),
        })
        .collect();

    // Bucket shifted elements with identical quantized (dx, dy, dz) and same kind
    let quant_step = opts.shift_tolerance_mm.max(DEFAULT_QUANT_MIN_MM);
    let mut group_buckets: BTreeMap<(String, i64, i64, i64), Vec<&ShiftedElement>> =
        BTreeMap::new();
    for s in &shifted {
        let bx = (s.dx_mm / quant_step).round() as i64;
        let by = (s.dy_mm / quant_step).round() as i64;
        let bz = (s.dz_mm / quant_step).round() as i64;
        group_buckets
            .entry((s.kind.clone(), bx, by, bz))
            .or_default()
            .push(s);
    }

    let mut shifted_groups: Vec<ShiftGroup> = group_buckets
        .into_iter()
        .map(|((kind, _, _, _), members)| {
            let count = members.len();
            let inv = 1.0 / (count as f64);
            let mean_dx = members.iter().map(|m| m.dx_mm).sum::<f64>() * inv;
            let mean_dy = members.iter().map(|m| m.dy_mm).sum::<f64>() * inv;
            let mean_dz = members.iter().map(|m| m.dz_mm).sum::<f64>() * inv;
            let mean_dist = (mean_dx * mean_dx + mean_dy * mean_dy + mean_dz * mean_dz).sqrt();
            let mut keys: Vec<String> = members.iter().map(|m| m.sync_key.clone()).collect();
            keys.sort();
            keys.truncate(MAX_SAMPLE_KEYS_PER_GROUP);
            ShiftGroup {
                kind,
                count,
                dx_mm: round2(mean_dx),
                dy_mm: round2(mean_dy),
                dz_mm: round2(mean_dz),
                dist_mm: round2(mean_dist),
                sample_keys: keys,
            }
        })
        .collect();

    shifted_groups.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| b.dist_mm.total_cmp(&a.dist_mm))
            .then_with(|| a.kind.cmp(&b.kind))
    });

    let differences =
        missing.len() + extra.len() + shifted.len() + volume_changed.len() + class_changed.len();
    let elapsed_ms = round3(t0.elapsed().as_secs_f64() * 1000.0);

    let summary = CompareSummary {
        source_elements: source_items.len(),
        target_elements: target_items.len(),
        paired: pairs.len(),
        paired_by_guid,
        paired_by_sync_key,
        paired_by_proximity,
        identical,
        differences,
        missing: missing.len(),
        extra: extra.len(),
        shifted: shifted.len(),
        shifted_groups: shifted_groups.len(),
        volume_changed: volume_changed.len(),
        class_changed: class_changed.len(),
        elapsed_ms,
    };

    CompareReport {
        ok: true,
        matched: differences == 0,
        source: source_meta,
        target: target_meta,
        tolerances: CompareTolerances {
            shift_tolerance_mm: opts.shift_tolerance_mm,
            volume_tolerance_pct: opts.volume_tolerance_pct,
            match_radius_mm: opts.match_radius_mm,
        },
        summary,
        shifted_groups,
        shifted,
        missing,
        extra,
        volume_changed,
        class_changed,
        warnings,
    }
}

pub fn compare_ir_docs(
    source_doc: &Value,
    source_prebuilt: Option<&PrebuiltMeshMap>,
    source_meta: CompareSideMeta,
    target_doc: &Value,
    target_prebuilt: Option<&PrebuiltMeshMap>,
    target_meta: CompareSideMeta,
    opts: &CompareOptions,
) -> CompareReport {
    let only_kinds = parse_kind_filters(&opts.only);
    let ignore_kinds = parse_kind_filters(&opts.ignore_kind);

    let (source_items, mut warnings) =
        extract_compare_items(source_doc, "source", source_prebuilt, &only_kinds, &ignore_kinds);
    let (target_items, tgt_warnings) =
        extract_compare_items(target_doc, "target", target_prebuilt, &only_kinds, &ignore_kinds);
    warnings.extend(tgt_warnings);

    compare_items(
        &source_items,
        &target_items,
        source_meta,
        target_meta,
        opts,
        warnings,
    )
}

fn validate_options(args: &CompareArgs) -> Result<CompareOptions, CliError> {
    if !args.shift_tolerance_mm.is_finite() || args.shift_tolerance_mm < 0.0 {
        return Err(CliError::new(
            EXIT_INTERNAL,
            "INVALID_ARGUMENT",
            format!(
                "--shift-tolerance-mm must be a finite number >= 0 (got {}).",
                args.shift_tolerance_mm
            ),
        ));
    }
    if !args.volume_tolerance_pct.is_finite() || args.volume_tolerance_pct < 0.0 {
        return Err(CliError::new(
            EXIT_INTERNAL,
            "INVALID_ARGUMENT",
            format!(
                "--volume-tolerance-pct must be a finite number >= 0 (got {}).",
                args.volume_tolerance_pct
            ),
        ));
    }
    if !args.match_radius_mm.is_finite() || args.match_radius_mm < 0.0 {
        return Err(CliError::new(
            EXIT_INTERNAL,
            "INVALID_ARGUMENT",
            format!(
                "--match-radius-mm must be a finite number >= 0 (got {}).",
                args.match_radius_mm
            ),
        ));
    }
    if args.source == "-" && args.target == "-" {
        return Err(CliError::new(
            EXIT_INTERNAL,
            "INVALID_ARGUMENT",
            "Cannot read both <source> and <target> from stdin ('-').",
        ));
    }
    Ok(CompareOptions {
        shift_tolerance_mm: args.shift_tolerance_mm,
        volume_tolerance_pct: args.volume_tolerance_pct,
        match_radius_mm: args.match_radius_mm,
        only: args.only.clone(),
        ignore_kind: args.ignore_kind.clone(),
    })
}

pub(crate) fn extract_revit_snapshot_items(
    snapshot: &RevitCompareSnapshot,
    only_kinds: &HashSet<String>,
    ignore_kinds: &HashSet<String>,
) -> Vec<CompareItem> {
    let pbp = snapshot
        .project_base_point
        .as_ref()
        .map(|p| [p.x_mm, p.y_mm, p.z_mm])
        .unwrap_or([0.0; 3]);

    let mut items = Vec::with_capacity(snapshot.elements.len());
    for (idx, el) in snapshot.elements.iter().enumerate() {
        let raw_kind_low = el.kind.trim().to_ascii_lowercase();
        if matches!(raw_kind_low.as_str(), "level" | "grid" | "opening")
            && !only_kinds.contains(&raw_kind_low)
        {
            continue;
        }

        let cat = el.category.trim();
        let is_generic = matches!(
            raw_kind_low.as_str(),
            "" | "direct_shape" | "component" | "component_family" | "family_instance"
        );

        let kind = if is_generic {
            map_category(cat).unwrap_or("generic_model").to_string()
        } else if raw_kind_low == "slab" {
            "floor".to_string()
        } else if raw_kind_low == "curtain_wall" {
            "wall".to_string()
        } else {
            raw_kind_low.clone()
        };

        let raw_class = if !cat.is_empty() && is_generic {
            cat.to_string()
        } else if !el.kind.trim().is_empty() {
            el.kind.trim().to_string()
        } else if !cat.is_empty() {
            cat.to_string()
        } else {
            "generic_model".to_string()
        };

        if !only_kinds.is_empty() && !only_kinds.contains(&kind) {
            continue;
        }
        if ignore_kinds.contains(&kind) {
            continue;
        }

        let sync_key = if !el.sync_key.trim().is_empty() {
            el.sync_key.trim().to_string()
        } else if !el.id.trim().is_empty() {
            el.id.trim().to_string()
        } else {
            format!("revit/{}", idx)
        };
        let name = if !el.name.trim().is_empty() {
            el.name.trim().to_string()
        } else {
            sync_key.clone()
        };

        let uid_opt = (!el.unique_id.trim().is_empty()).then(|| el.unique_id.trim().to_string());
        let ifc_opt = (!el.ifc_guid.trim().is_empty()).then(|| el.ifc_guid.trim().to_string());
        let (guid, all_guids) = collect_guid_keys([uid_opt, ifc_opt]);

        let explicit_vol = el
            .solid_volume_mm3
            .filter(|v| v.is_finite() && *v > MIN_POSITIVE_VOLUME_MM3)
            .or_else(|| {
                el.computed_volume_mm3
                    .filter(|v| v.is_finite() && *v > MIN_POSITIVE_VOLUME_MM3)
            });

        let (has_geometry, aabb_min, aabb_max, centroid, volume_mm3) =
            if el.vertices.len() >= 9 && el.indices.len() >= 3 {
                let verts: Vec<[f64; 3]> = el
                    .vertices
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|p| [p[0] - pbp[0], p[1] - pbp[1], p[2] - pbp[2]])
                    .collect();
                let tris: Vec<[u32; 3]> = el.indices.as_chunks::<3>().0.to_vec();
                let raw: RawMesh = (verts, tris);
                if let Some(mg) = raw_mesh_geom(&raw) {
                    (
                        true,
                        mg.aabb_min,
                        mg.aabb_max,
                        mg.centroid,
                        explicit_vol.or(mg.volume_mm3),
                    )
                } else {
                    (false, [0.0; 3], [0.0; 3], [0.0; 3], explicit_vol)
                }
            } else {
                (false, [0.0; 3], [0.0; 3], [0.0; 3], explicit_vol)
            };

        items.push(CompareItem {
            sync_key,
            guid,
            all_guids,
            name,
            kind,
            raw_class,
            has_geometry,
            aabb_min,
            aabb_max,
            centroid,
            volume_mm3,
        });
    }
    items
}

fn compare_loaded_sides(src: LoadedSide, tgt: LoadedSide, opts: &CompareOptions) -> CompareReport {
    let only_kinds = parse_kind_filters(&opts.only);
    let ignore_kinds = parse_kind_filters(&opts.ignore_kind);

    match (src.payload, tgt.payload) {
        (
            LoadedPayload::Ir {
                doc: src_doc,
                prebuilt: src_pb,
            },
            LoadedPayload::Ir {
                doc: tgt_doc,
                prebuilt: tgt_pb,
            },
        ) => compare_ir_docs(
            &src_doc,
            src_pb.as_ref(),
            src.meta,
            &tgt_doc,
            tgt_pb.as_ref(),
            tgt.meta,
            opts,
        ),
        (
            LoadedPayload::Ir {
                doc: src_doc,
                prebuilt: src_pb,
            },
            LoadedPayload::RevitSnapshot(tgt_snap),
        ) => {
            let (mut si, w) = extract_compare_items(
                &src_doc,
                "source",
                src_pb.as_ref(),
                &only_kinds,
                &ignore_kinds,
            );
            let frame = CoordFrame::from_ir_and_snapshot(&src_doc, &tgt_snap);
            apply_coord_frame_to_items(&mut si, &frame);
            let ti = extract_revit_snapshot_items(&tgt_snap, &only_kinds, &ignore_kinds);
            compare_items(&si, &ti, src.meta, tgt.meta, opts, w)
        }
        (
            LoadedPayload::RevitSnapshot(src_snap),
            LoadedPayload::Ir {
                doc: tgt_doc,
                prebuilt: tgt_pb,
            },
        ) => {
            let si = extract_revit_snapshot_items(&src_snap, &only_kinds, &ignore_kinds);
            let (mut ti, w) = extract_compare_items(
                &tgt_doc,
                "target",
                tgt_pb.as_ref(),
                &only_kinds,
                &ignore_kinds,
            );
            let frame = CoordFrame::from_ir_and_snapshot(&tgt_doc, &src_snap);
            apply_coord_frame_to_items(&mut ti, &frame);
            compare_items(&si, &ti, src.meta, tgt.meta, opts, w)
        }
        (LoadedPayload::RevitSnapshot(src_snap), LoadedPayload::RevitSnapshot(tgt_snap)) => {
            let si = extract_revit_snapshot_items(&src_snap, &only_kinds, &ignore_kinds);
            let ti = extract_revit_snapshot_items(&tgt_snap, &only_kinds, &ignore_kinds);
            compare_items(&si, &ti, src.meta, tgt.meta, opts, Vec::new())
        }
    }
}

pub fn execute_compare(cli: &Cli, args: &CompareArgs) -> Result<(CompareReport, u8), CliError> {
    let opts = validate_options(args)?;
    let src = load_compare_side(&args.source, cli, args.source_doc.as_deref())?;
    let tgt = load_compare_side(&args.target, cli, args.target_doc.as_deref())?;

    let report = compare_loaded_sides(src, tgt, &opts);
    let code = if report.summary.differences == 0 {
        EXIT_OK
    } else {
        EXIT_VALIDATION_OR_DIFF
    };
    Ok((report, code))
}

pub fn format_compare_human(report: &CompareReport) -> String {
    let mut out = String::new();
    let s = &report.summary;
    out.push_str(&format!(
        "bimmux compare: {} ({}, {} elements) vs {} ({}, {} elements)\n",
        report.source.input,
        report.source.format,
        s.source_elements,
        report.target.input,
        report.target.format,
        s.target_elements
    ));
    out.push_str(&format!(
        "  Paired: {} (guid={}, sync_key={}, proximity={}) | Identical: {} | Differences: {} [{:.1} ms]\n",
        s.paired,
        s.paired_by_guid,
        s.paired_by_sync_key,
        s.paired_by_proximity,
        s.identical,
        s.differences,
        s.elapsed_ms
    ));

    if s.differences == 0 {
        out.push_str(&format!(
            "  OK: models match within tolerances (shift <= {:.1} mm, volume <= {:.1}%).\n",
            report.tolerances.shift_tolerance_mm, report.tolerances.volume_tolerance_pct
        ));
        return out;
    }

    if !report.shifted_groups.is_empty() {
        out.push_str(&format!(
            "\nShifted ({} elements in {} group{}):\n",
            s.shifted,
            report.shifted_groups.len(),
            if report.shifted_groups.len() == 1 {
                ""
            } else {
                "s"
            }
        ));
        for g in &report.shifted_groups {
            let ellipsis = if g.count > g.sample_keys.len() {
                ", ..."
            } else {
                ""
            };
            out.push_str(&format!(
                "  {}x {} shifted by dx={}, dy={}, dz={} mm (dist={:.1} mm) [e.g. {}{}]\n",
                g.count,
                g.kind,
                format_signed_mm(g.dx_mm),
                format_signed_mm(g.dy_mm),
                format_signed_mm(g.dz_mm),
                g.dist_mm,
                g.sample_keys.join(", "),
                ellipsis
            ));
        }
    }

    if !report.missing.is_empty() {
        out.push_str(&format!("\nMissing in target ({}):\n", report.missing.len()));
        for m in report.missing.iter().take(MAX_HUMAN_DETAIL_LINES) {
            out.push_str(&format!(
                "  - [{}] {} ({}) at ({:.1}, {:.1}, {:.1}) mm\n",
                m.kind,
                m.sync_key,
                m.raw_class,
                m.centroid_mm[0],
                m.centroid_mm[1],
                m.centroid_mm[2]
            ));
        }
        if report.missing.len() > MAX_HUMAN_DETAIL_LINES {
            out.push_str(&format!(
                "  ... and {} more missing\n",
                report.missing.len() - MAX_HUMAN_DETAIL_LINES
            ));
        }
    }

    if !report.extra.is_empty() {
        out.push_str(&format!("\nExtra in target ({}):\n", report.extra.len()));
        for e in report.extra.iter().take(MAX_HUMAN_DETAIL_LINES) {
            out.push_str(&format!(
                "  + [{}] {} ({}) at ({:.1}, {:.1}, {:.1}) mm\n",
                e.kind,
                e.sync_key,
                e.raw_class,
                e.centroid_mm[0],
                e.centroid_mm[1],
                e.centroid_mm[2]
            ));
        }
        if report.extra.len() > MAX_HUMAN_DETAIL_LINES {
            out.push_str(&format!(
                "  ... and {} more extra\n",
                report.extra.len() - MAX_HUMAN_DETAIL_LINES
            ));
        }
    }

    if !report.volume_changed.is_empty() {
        out.push_str(&format!(
            "\nVolume changed ({}):\n",
            report.volume_changed.len()
        ));
        for v in report.volume_changed.iter().take(MAX_HUMAN_DETAIL_LINES) {
            let sign = if v.delta_pct > 0.0 { "+" } else { "" };
            out.push_str(&format!(
                "  ~ [{}] {} -> {} ({:.1} -> {:.1} mm3, {}{:.1}%, by {})\n",
                v.kind,
                v.sync_key,
                v.target_sync_key,
                v.source_volume_mm3,
                v.target_volume_mm3,
                sign,
                v.delta_pct,
                v.match_by.as_str()
            ));
        }
        if report.volume_changed.len() > MAX_HUMAN_DETAIL_LINES {
            out.push_str(&format!(
                "  ... and {} more volume changes\n",
                report.volume_changed.len() - MAX_HUMAN_DETAIL_LINES
            ));
        }
    }

    if !report.class_changed.is_empty() {
        out.push_str(&format!(
            "\nClass changed ({}):\n",
            report.class_changed.len()
        ));
        for c in report.class_changed.iter().take(MAX_HUMAN_DETAIL_LINES) {
            out.push_str(&format!(
                "  ! {} -> {}: {} ({}) -> {} ({}) [by {}]\n",
                c.sync_key,
                c.target_sync_key,
                c.source_kind,
                c.source_raw_class,
                c.target_kind,
                c.target_raw_class,
                c.match_by.as_str()
            ));
        }
        if report.class_changed.len() > MAX_HUMAN_DETAIL_LINES {
            out.push_str(&format!(
                "  ... and {} more class changes\n",
                report.class_changed.len() - MAX_HUMAN_DETAIL_LINES
            ));
        }
    }

    out
}

pub fn run_compare(cli: &Cli, args: &CompareArgs, json_mode: bool) -> Result<u8, CliError> {
    let (report, exit_code) = execute_compare(cli, args)?;
    if json_mode {
        let serialized = serde_json::to_string(&report).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "SERIALIZATION_ERROR",
                format!("Failed serializing compare report: {}", e),
            )
        })?;
        println!("{}", serialized);
    } else {
        print!("{}", format_compare_human(&report));
    }
    Ok(exit_code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli_args::Commands;
    use clap::Parser;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(tag: &str) -> PathBuf {
        let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bimmux_compare_test_{}_{}_{}",
            tag,
            std::process::id(),
            n
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn box_mesh_json(min: [f64; 3], max: [f64; 3]) -> Value {
        let (verts, faces) = bimmux_geom::axis_box(min, max);
        json!({
            "vertices": verts,
            "faces": faces
        })
    }

    fn sample_cli() -> Cli {
        Cli {
            json: false,
            target: None,
            doc: None,
            command: Commands::Targets,
        }
    }

    fn default_compare_args(source: &str, target: &str) -> CompareArgs {
        CompareArgs {
            source: source.to_string(),
            target: target.to_string(),
            shift_tolerance_mm: 5.0,
            volume_tolerance_pct: 5.0,
            match_radius_mm: 15_000.0,
            only: Vec::new(),
            ignore_kind: Vec::new(),
            source_doc: None,
            target_doc: None,
        }
    }

    fn build_minimal_glb_cube(min_m: [f32; 3], max_m: [f32; 3], mesh_name: &str) -> Vec<u8> {
        let (x0, y0, z0) = (min_m[0], min_m[1], min_m[2]);
        let (x1, y1, z1) = (max_m[0], max_m[1], max_m[2]);
        let positions: [[f32; 3]; 8] = [
            [x0, y0, z0],
            [x1, y0, z0],
            [x1, y1, z0],
            [x0, y1, z0],
            [x0, y0, z1],
            [x1, y0, z1],
            [x1, y1, z1],
            [x0, y1, z1],
        ];
        // Outward-facing CCW triangles for a closed cube in right-handed glTF Y-up space
        let indices: [u16; 36] = [
            4, 5, 6, 4, 6, 7, // +Z
            1, 0, 3, 1, 3, 2, // -Z
            3, 7, 6, 3, 6, 2, // +Y
            0, 1, 5, 0, 5, 4, // -Y
            1, 2, 6, 1, 6, 5, // +X
            0, 4, 7, 0, 7, 3, // -X
        ];

        let mut bin_buf: Vec<u8> = Vec::new();
        for p in &positions {
            for &coord in p {
                bin_buf.extend_from_slice(&coord.to_le_bytes());
            }
        }
        let pos_byte_len = bin_buf.len(); // 96 bytes (aligned to 4)
        let idx_byte_offset = bin_buf.len();
        for &i in &indices {
            bin_buf.extend_from_slice(&i.to_le_bytes());
        }
        let idx_byte_len = bin_buf.len() - idx_byte_offset; // 72 bytes (aligned to 4)
        while !bin_buf.len().is_multiple_of(4) {
            bin_buf.push(0);
        }

        let gltf = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0, "name": mesh_name }],
            "meshes": [{
                "name": mesh_name,
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "indices": 1
                }]
            }],
            "buffers": [{ "byteLength": bin_buf.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": pos_byte_len },
                { "buffer": 0, "byteOffset": idx_byte_offset, "byteLength": idx_byte_len }
            ],
            "accessors": [
                {
                    "bufferView": 0,
                    "componentType": 5126,
                    "count": 8,
                    "type": "VEC3",
                    "min": [x0, y0, z0],
                    "max": [x1, y1, z1]
                },
                {
                    "bufferView": 1,
                    "componentType": 5123,
                    "count": 36,
                    "type": "SCALAR"
                }
            ]
        });

        let mut json_bytes = serde_json::to_vec(&gltf).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }

        let total_len = 12 + 8 + json_bytes.len() + 8 + bin_buf.len();
        let mut glb = Vec::with_capacity(total_len);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total_len as u32).to_le_bytes());
        // JSON chunk
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        // BIN chunk
        glb.extend_from_slice(&(bin_buf.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        glb.extend_from_slice(&bin_buf);
        glb
    }

    #[test]
    fn shifted_windows_grouped_into_single_shift_group_and_exit_2() {
        let mut src_elements = Vec::new();
        let mut tgt_elements = Vec::new();
        for i in 1..=12 {
            let x = (i as f64) * 2000.0;
            src_elements.push(json!({
                "sync_key": format!("win/{}", i),
                "kind": "window",
                "name": format!("Window {}", i),
                "mesh": box_mesh_json([x, 0.0, 900.0], [x + 1200.0, 200.0, 2400.0])
            }));
            tgt_elements.push(json!({
                "sync_key": format!("win/{}", i),
                "kind": "window",
                "name": format!("Window {}", i),
                "mesh": box_mesh_json([x, 0.0, 3900.0], [x + 1200.0, 200.0, 5400.0])
            }));
        }

        let tmp = make_temp_dir("shift_group");
        let src_path = tmp.join("source.ir.json");
        let tgt_path = tmp.join("target.ir.json");
        fs::write(
            &src_path,
            serde_json::to_string(&json!({
                "schema_version": "0.1",
                "units": "mm",
                "elements": src_elements
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &tgt_path,
            serde_json::to_string(&json!({
                "schema_version": "0.1",
                "units": "mm",
                "elements": tgt_elements
            }))
            .unwrap(),
        )
        .unwrap();

        let args = default_compare_args(&src_path.to_string_lossy(), &tgt_path.to_string_lossy());
        let (report, code) = execute_compare(&sample_cli(), &args).unwrap();

        assert_eq!(code, EXIT_VALIDATION_OR_DIFF);
        assert!(!report.matched);
        assert_eq!(report.summary.shifted, 12);
        assert_eq!(report.summary.shifted_groups, 1);
        assert_eq!(report.shifted_groups.len(), 1);
        let grp = &report.shifted_groups[0];
        assert_eq!(grp.kind, "window");
        assert_eq!(grp.count, 12);
        assert!((grp.dx_mm - 0.0).abs() < 1e-3);
        assert!((grp.dy_mm - 0.0).abs() < 1e-3);
        assert!((grp.dz_mm - 3000.0).abs() < 1e-3);
        assert!((grp.dist_mm - 3000.0).abs() < 1e-3);
        assert_eq!(grp.sample_keys.len(), MAX_SAMPLE_KEYS_PER_GROUP);

        let human = format_compare_human(&report);
        assert!(
            human.contains("12x window shifted by dx=0.0, dy=0.0, dz=+3000.0 mm (dist=3000.0 mm)"),
            "unexpected human output:\n{}",
            human
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn detects_missing_extra_volume_changed_and_class_changed() {
        let src_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/only_in_src",
                    "kind": "wall",
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] },
                    "height": 3000,
                    "thickness": 200
                },
                {
                    "sync_key": "col/vol_change",
                    "kind": "direct_shape",
                    "category": "OST_Columns",
                    "mesh": box_mesh_json([5000.0, 0.0, 0.0], [5400.0, 400.0, 3000.0])
                },
                {
                    "sync_key": "win/class_change",
                    "kind": "direct_shape",
                    "extensions": { "ifc_class": "IfcWindow", "ifc_global_id": "WIN-GUID-001" },
                    "mesh": box_mesh_json([8000.0, 0.0, 900.0], [9200.0, 200.0, 2400.0])
                }
            ]
        });

        let tgt_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/only_in_tgt",
                    "kind": "wall",
                    "curve": { "type": "line", "start": [0, 50000, 0], "end": [4000, 50000, 0] },
                    "height": 3000,
                    "thickness": 200
                },
                {
                    "sync_key": "col/vol_change",
                    "kind": "direct_shape",
                    "category": "OST_Columns",
                    // Same centroid (5200, 200, 1500), doubled cross-section -> 4x volume!
                    "mesh": box_mesh_json([4800.0, -200.0, 0.0], [5600.0, 600.0, 3000.0])
                },
                {
                    "sync_key": "proxy/renamed",
                    "kind": "direct_shape",
                    "category": "OST_GenericModel",
                    "extensions": { "ifc_global_id": "win-guid-001" },
                    "mesh": box_mesh_json([8000.0, 0.0, 900.0], [9200.0, 200.0, 2400.0])
                }
            ]
        });

        let report = compare_ir_docs(
            &src_doc,
            None,
            CompareSideMeta {
                input: "src.ir.json".into(),
                format: "ir".into(),
                element_count: 0,
                document: None,
            },
            &tgt_doc,
            None,
            CompareSideMeta {
                input: "tgt.ir.json".into(),
                format: "ir".into(),
                element_count: 0,
                document: None,
            },
            &CompareOptions::default(),
        );

        assert!(!report.matched);
        assert_eq!(report.missing.len(), 1);
        assert_eq!(report.missing[0].sync_key, "wall/only_in_src");

        assert_eq!(report.extra.len(), 1);
        assert_eq!(report.extra[0].sync_key, "wall/only_in_tgt");

        assert_eq!(report.shifted.len(), 0);

        assert_eq!(report.volume_changed.len(), 1);
        assert_eq!(report.volume_changed[0].sync_key, "col/vol_change");
        assert!((report.volume_changed[0].delta_pct - 300.0).abs() < 0.5);
        assert_eq!(report.volume_changed[0].match_by, MatchBy::SyncKey);

        assert_eq!(report.class_changed.len(), 1);
        assert_eq!(report.class_changed[0].sync_key, "win/class_change");
        assert_eq!(report.class_changed[0].source_kind, "window");
        assert_eq!(report.class_changed[0].target_kind, "generic_model");
        assert_eq!(report.class_changed[0].source_raw_class, "IfcWindow");
        assert_eq!(report.class_changed[0].target_raw_class, "OST_GenericModel");
        assert_eq!(report.class_changed[0].match_by, MatchBy::Guid);
    }

    #[test]
    fn matching_models_return_zero_differences_and_exit_0() {
        let tmp = make_temp_dir("matching");
        let a_path = tmp.join("a.ir.json");
        let b_path = tmp.join("b.ir.json");

        let doc_a = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "wall/north",
                    "kind": "wall",
                    "level": "Level 1",
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [6000, 0, 0] },
                    "height": 3000,
                    "thickness": 200
                }
            ]
        });
        let doc_b = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/north",
                    "kind": "wall",
                    // 2 mm shift is within default 5 mm tolerance
                    "curve": { "type": "line", "start": [2, 0, 0], "end": [6002, 0, 0] },
                    "height": 3000,
                    "thickness": 200
                }
            ]
        });

        fs::write(&a_path, serde_json::to_string(&doc_a).unwrap()).unwrap();
        fs::write(&b_path, serde_json::to_string(&doc_b).unwrap()).unwrap();

        let args = default_compare_args(&a_path.to_string_lossy(), &b_path.to_string_lossy());
        let (report, code) = execute_compare(&sample_cli(), &args).unwrap();

        assert_eq!(code, EXIT_OK);
        assert!(report.matched);
        assert_eq!(report.summary.differences, 0);
        assert_eq!(report.summary.identical, 1);
        assert_eq!(report.summary.paired_by_sync_key, 1);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn pairing_precedence_guid_over_sync_key_over_proximity() {
        // Source element S1 has guid G1 and sync_key "shared/key", at x=0.
        // Target has:
        //  - T_guid: guid G1, different sync_key "other/key", at x=1000 (must win via GUID!)
        //  - T_sk: no guid, sync_key "shared/key", at x=0 (must NOT steal S1; pairs with S2!)
        // Source element S2 has no guid, sync_key "shared/key", at x=5000 (pairs with T_sk via sync_key!)
        // Source element S3 has unique sync_key "s3", kind=window, at x=20000:
        //  - Target T_prox_diff_kind: kind=door at x=20010 (10mm away, different kind)
        //  - Target T_prox_same_kind: kind=window at x=20500 (500mm away, same kind -> MUST win over closer door!)
        let src_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "shared/key",
                    "kind": "column",
                    "revit": { "unique_id": "GUID-ALPHA" },
                    "mesh": box_mesh_json([0.0, 0.0, 0.0], [400.0, 400.0, 3000.0])
                },
                {
                    "sync_key": "sk/only",
                    "kind": "column",
                    "mesh": box_mesh_json([5000.0, 0.0, 0.0], [5400.0, 400.0, 3000.0])
                },
                {
                    "sync_key": "s3/win",
                    "kind": "window",
                    "mesh": box_mesh_json([20000.0, 0.0, 900.0], [21000.0, 200.0, 2100.0])
                }
            ]
        });

        let tgt_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "renamed/guid_winner",
                    "kind": "column",
                    "extensions": { "bimcraft_guid": "guid-alpha" },
                    "mesh": box_mesh_json([1000.0, 0.0, 0.0], [1400.0, 400.0, 3000.0])
                },
                {
                    "sync_key": "sk/only",
                    "kind": "column",
                    "mesh": box_mesh_json([5200.0, 0.0, 0.0], [5600.0, 400.0, 3000.0])
                },
                {
                    "sync_key": "t/closer_door",
                    "kind": "door",
                    "mesh": box_mesh_json([20010.0, 0.0, 900.0], [21010.0, 200.0, 2100.0])
                },
                {
                    "sync_key": "t/same_kind_win",
                    "kind": "window",
                    "mesh": box_mesh_json([20500.0, 0.0, 900.0], [21500.0, 200.0, 2100.0])
                }
            ]
        });

        let report = compare_ir_docs(
            &src_doc,
            None,
            CompareSideMeta {
                input: "src".into(),
                format: "ir".into(),
                element_count: 0,
                document: None,
            },
            &tgt_doc,
            None,
            CompareSideMeta {
                input: "tgt".into(),
                format: "ir".into(),
                element_count: 0,
                document: None,
            },
            &CompareOptions::default(),
        );

        assert_eq!(report.summary.paired_by_guid, 1);
        assert_eq!(report.summary.paired_by_sync_key, 1);
        assert_eq!(report.summary.paired_by_proximity, 1);

        let guid_shift = report
            .shifted
            .iter()
            .find(|s| s.sync_key == "shared/key")
            .unwrap();
        assert_eq!(guid_shift.target_sync_key, "renamed/guid_winner");
        assert_eq!(guid_shift.match_by, MatchBy::Guid);
        assert!((guid_shift.dx_mm - 1000.0).abs() < 1e-2);

        let sk_shift = report
            .shifted
            .iter()
            .find(|s| s.sync_key == "sk/only")
            .unwrap();
        assert_eq!(sk_shift.match_by, MatchBy::SyncKey);
        assert!((sk_shift.dx_mm - 200.0).abs() < 1e-2);

        let prox_shift = report
            .shifted
            .iter()
            .find(|s| s.sync_key == "s3/win")
            .unwrap();
        assert_eq!(prox_shift.target_sync_key, "t/same_kind_win");
        assert_eq!(prox_shift.match_by, MatchBy::Proximity);
        assert!((prox_shift.dx_mm - 500.0).abs() < 1e-2);
        assert!(report.class_changed.is_empty());
        assert_eq!(report.extra.len(), 1);
        assert_eq!(report.extra[0].sync_key, "t/closer_door");
    }

    #[test]
    fn real_json_vs_synthetic_glb_and_ifc_comparison() {
        let tmp = make_temp_dir("glb_ifc");

        // 1. JSON IR vs synthetic GLB cube (exact match in geometry & normalized kind generic_model)
        // glTF Y-up meters [0..1, 0..1, -1..0] -> Z-up mm (x, -z, y) = [0..1000, 0..1000, 0..1000]
        let glb_path = tmp.join("cube.glb");
        fs::write(
            &glb_path,
            build_minimal_glb_cube([0.0, 0.0, -1.0], [1.0, 1.0, 0.0], "CubeA"),
        )
        .unwrap();

        let json_cube_path = tmp.join("cube.ir.json");
        fs::write(
            &json_cube_path,
            serde_json::to_string(&json!({
                "schema_version": "0.1",
                "units": "mm",
                "elements": [{
                    "sync_key": "box/1",
                    "kind": "direct_shape",
                    "category": "OST_GenericModel",
                    "mesh": box_mesh_json([0.0, 0.0, 0.0], [1000.0, 1000.0, 1000.0])
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let args_glb = default_compare_args(
            &json_cube_path.to_string_lossy(),
            &glb_path.to_string_lossy(),
        );
        let (rep_glb, code_glb) = execute_compare(&sample_cli(), &args_glb).unwrap();
        assert_eq!(code_glb, EXIT_OK, "expected match, report={:?}", rep_glb);
        assert!(rep_glb.matched);
        assert_eq!(rep_glb.source.format, "ir");
        assert_eq!(rep_glb.target.format, "glb");
        assert_eq!(rep_glb.summary.paired_by_proximity, 1);

        // 2. JSON IR vs synthetic IFC4 slab (IfcSlab -> normalized kind "floor", exact centroid & volume!)
        // IFC slab: centered at (5m, 4m, 0m), size 10m x 8m, extruded +0.2m -> [0..10000, 0..8000, 0..200] mm
        let ifc_text = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');
FILE_NAME('compare_slab.ifc','2026-01-01T00:00:00',(''),(''),'','','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'TestProj',$,$,$,$,(#2),#3);
#2=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.0E-5,#4,$);
#3=IFCUNITASSIGNMENT((#5,#6,#7));
#4=IFCAXIS2PLACEMENT3D(#8,$,$);
#5=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);
#6=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);
#7=IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);
#8=IFCCARTESIANPOINT((0.,0.,0.));
#9=IFCSITE('0000000000000000000002',$,'Site',$,$,#10,$,$,.ELEMENT.,$,$,$,$,$);
#10=IFCLOCALPLACEMENT($,#4);
#11=IFCBUILDING('0000000000000000000003',$,'Bldg',$,$,#12,$,$,.ELEMENT.,$,$,$);
#12=IFCLOCALPLACEMENT(#10,#4);
#13=IFCBUILDINGSTOREY('0000000000000000000004',$,'Level 1',$,$,#14,$,$,.ELEMENT.,0.);
#14=IFCLOCALPLACEMENT(#12,#4);
#15=IFCRELAGGREGATES('0000000000000000000005',$,$,$,#1,(#9));
#16=IFCRELAGGREGATES('0000000000000000000006',$,$,$,#9,(#11));
#17=IFCRELAGGREGATES('0000000000000000000007',$,$,$,#11,(#13));
#20=IFCCARTESIANPOINT((5.,4.,0.));
#21=IFCAXIS2PLACEMENT2D(#20,$);
#22=IFCRECTANGLEPROFILEDEF(.AREA.,$,#21,10.,8.);
#23=IFCDIRECTION((0.,0.,1.));
#24=IFCEXTRUDEDAREASOLID(#22,#4,#23,0.2);
#25=IFCSHAPEREPRESENTATION(#2,'Body','SweptSolid',(#24));
#26=IFCPRODUCTDEFINITIONSHAPE($,$,(#25));
#27=IFCLOCALPLACEMENT(#14,#4);
#28=IFCSLAB('0000000000000000000008',$,'Slab 1',$,'Concrete 200',#27,#26,$,.FLOOR.);
#29=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000009',$,$,$,(#28),#13);
ENDSEC;
END-ISO-10303-21;
"#;
        let ifc_path = tmp.join("slab.ifc");
        fs::write(&ifc_path, ifc_text).unwrap();

        // Matching floor shifted by +500 mm in Z in IR JSON -> must pair by GUID and report +500 mm dz!
        let json_slab_path = tmp.join("slab.ir.json");
        fs::write(
            &json_slab_path,
            serde_json::to_string(&json!({
                "schema_version": "0.1",
                "units": "mm",
                "elements": [{
                    "sync_key": "floor/1",
                    "kind": "floor",
                    "extensions": { "ifc_global_id": "0000000000000000000008" },
                    "boundary": [
                        { "type": "line", "start": [0, 0, 700], "end": [10000, 0, 700] },
                        { "type": "line", "start": [10000, 0, 700], "end": [10000, 8000, 700] },
                        { "type": "line", "start": [10000, 8000, 700], "end": [0, 8000, 700] },
                        { "type": "line", "start": [0, 8000, 700], "end": [0, 0, 700] }
                    ],
                    "thickness": 200
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        // Source = IFC (z=0..200, centroid z=100), Target = IR (z=500..700, centroid z=600) -> dz = +500 mm
        let args_ifc = default_compare_args(
            &ifc_path.to_string_lossy(),
            &json_slab_path.to_string_lossy(),
        );
        let (rep_ifc, code_ifc) = execute_compare(&sample_cli(), &args_ifc).unwrap();
        assert_eq!(code_ifc, EXIT_VALIDATION_OR_DIFF);
        assert_eq!(rep_ifc.source.format, "ifc");
        assert_eq!(rep_ifc.target.format, "ir");
        assert_eq!(rep_ifc.summary.paired_by_guid, 1);
        assert_eq!(rep_ifc.class_changed.len(), 0);
        assert_eq!(rep_ifc.volume_changed.len(), 0);
        assert_eq!(rep_ifc.shifted.len(), 1);
        assert!((rep_ifc.shifted[0].dz_mm - 500.0).abs() < 1.0);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cli_parses_compare_flags_and_only_ignore_kind() {
        let cli = Cli::try_parse_from([
            "bimmux",
            "compare",
            "model_a.bimc",
            "revit:2026",
            "--json",
            "--shift-tolerance-mm",
            "10.0",
            "--volume-tolerance-pct",
            "2.5",
            "--match-radius-mm",
            "8000",
            "--only",
            "wall",
            "--only",
            "window",
            "--ignore-kind",
            "generic_model",
            "--target-doc",
            "SampleModel",
        ])
        .expect("bimmux compare flags must parse");

        assert!(cli.json);
        match cli.command {
            Commands::Compare(c) => {
                assert_eq!(c.source, "model_a.bimc");
                assert_eq!(c.target, "revit:2026");
                assert!((c.shift_tolerance_mm - 10.0).abs() < 1e-9);
                assert!((c.volume_tolerance_pct - 2.5).abs() < 1e-9);
                assert!((c.match_radius_mm - 8000.0).abs() < 1e-9);
                assert_eq!(c.only, vec!["wall", "window"]);
                assert_eq!(c.ignore_kind, vec!["generic_model"]);
                assert_eq!(c.target_doc.as_deref(), Some("SampleModel"));
            }
            _ => panic!("expected Commands::Compare"),
        }
    }

    #[test]
    fn invalid_input_returns_exit_1_not_exit_2() {
        let args = default_compare_args("nonexistent_a.ir.json", "nonexistent_b.ir.json");
        let err = execute_compare(&sample_cli(), &args).unwrap_err();
        assert_eq!(err.exit_code, EXIT_INTERNAL);
        assert_eq!(err.code, "INPUT_NOT_FOUND");
    }

    #[test]
    fn only_and_ignore_kind_filters_and_ndjson_work() {
        let tmp = make_temp_dir("filters_ndjson");
        let src_ndjson = tmp.join("source.ndjson");
        let tgt_ndjson = tmp.join("target.ndjson");

        let header = json!({ "schema_version": "0.1", "units": "mm", "elements": [] });
        let wall_el = json!({
            "sync_key": "wall/1",
            "kind": "wall",
            "curve": { "type": "line", "start": [0, 0, 0], "end": [3000, 0, 0] },
            "height": 3000,
            "thickness": 200
        });
        let win_src = json!({
            "sync_key": "win/1",
            "kind": "window",
            "mesh": box_mesh_json([1000.0, 0.0, 900.0], [2000.0, 200.0, 2100.0])
        });
        let win_tgt_shifted = json!({
            "sync_key": "win/1",
            "kind": "window",
            "mesh": box_mesh_json([1000.0, 0.0, 2900.0], [2000.0, 200.0, 4100.0])
        });

        fs::write(
            &src_ndjson,
            format!("{}\n{}\n{}\n", header, wall_el, win_src),
        )
        .unwrap();
        fs::write(
            &tgt_ndjson,
            format!("{}\n{}\n{}\n", header, wall_el, win_tgt_shifted),
        )
        .unwrap();

        // Ignoring window -> only wall compared -> exact match (exit 0)
        let mut args_ignore = default_compare_args(
            &src_ndjson.to_string_lossy(),
            &tgt_ndjson.to_string_lossy(),
        );
        args_ignore.ignore_kind = vec!["IfcWindow".to_string()];
        let (rep_ignore, code_ignore) = execute_compare(&sample_cli(), &args_ignore).unwrap();
        assert_eq!(code_ignore, EXIT_OK);
        assert_eq!(rep_ignore.source.format, "ndjson");
        assert_eq!(rep_ignore.summary.source_elements, 1);

        // Filtering --only OST_Windows -> shifted window detected (exit 2)
        let mut args_only = default_compare_args(
            &src_ndjson.to_string_lossy(),
            &tgt_ndjson.to_string_lossy(),
        );
        args_only.only = vec!["OST_Windows".to_string()];
        let (rep_only, code_only) = execute_compare(&sample_cli(), &args_only).unwrap();
        assert_eq!(code_only, EXIT_VALIDATION_OR_DIFF);
        assert_eq!(rep_only.summary.source_elements, 1);
        assert_eq!(rep_only.summary.shifted, 1);

        // parse_revit_spec edge cases including non-ASCII filenames
        assert_eq!(parse_revit_spec("revit"), Some(None));
        assert_eq!(parse_revit_spec("REVIT:"), Some(None));
        assert_eq!(parse_revit_spec("revit:2026"), Some(Some("2026")));
        assert_eq!(parse_revit_spec("revit:pid:4321"), Some(Some("pid:4321")));
        assert_eq!(parse_revit_spec("модель.ir.json"), None);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ir_v03_family_definitions_key_and_bimcraft_category_classify_windows_and_doors() {
        let src_doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [
                { "key": "fam/win_casement", "name": "Casement", "category": "OST_Windows" },
                { "key": "fam/door_single", "name": "SingleDoor", "category": "OST_Doors" }
            ],
            "elements": [
                {
                    "sync_key": "win/1",
                    "kind": "family_instance",
                    "family_ref": "fam/win_casement",
                    "family_name": "Casement",
                    "mesh": box_mesh_json([0.0, 0.0, 900.0], [1200.0, 200.0, 2400.0])
                },
                {
                    "sync_key": "door/1",
                    "kind": "family_instance",
                    "family_ref": "fam/door_single",
                    "family_name": "SingleDoor",
                    "mesh": box_mesh_json([3000.0, 0.0, 0.0], [3900.0, 200.0, 2100.0])
                },
                {
                    "sync_key": "win/fallback_name",
                    "kind": "family_instance",
                    "family_ref": "unmapped_ref",
                    "family_name": "Casement",
                    "mesh": box_mesh_json([6000.0, 0.0, 900.0], [7200.0, 200.0, 2400.0])
                },
                {
                    "sync_key": "win/bimc_cat",
                    "kind": "family_instance",
                    "extensions": { "bimcraft_category": "window" },
                    "mesh": box_mesh_json([9000.0, 0.0, 900.0], [10200.0, 200.0, 2400.0])
                }
            ]
        });

        let tgt_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "ifc/win/1",
                    "kind": "direct_shape",
                    "extensions": { "ifc": { "class": "IfcWindow" } },
                    "mesh": box_mesh_json([0.0, 0.0, 900.0], [1200.0, 200.0, 2400.0])
                },
                {
                    "sync_key": "ifc/door/1",
                    "kind": "direct_shape",
                    "extensions": { "ifc": { "class": "IfcDoor" } },
                    "mesh": box_mesh_json([3000.0, 0.0, 0.0], [3900.0, 200.0, 2100.0])
                },
                {
                    "sync_key": "ifc/win/2",
                    "kind": "direct_shape",
                    "extensions": { "ifc": { "class": "IfcWindow" } },
                    "mesh": box_mesh_json([6000.0, 0.0, 900.0], [7200.0, 200.0, 2400.0])
                },
                {
                    "sync_key": "ifc/win/3",
                    "kind": "direct_shape",
                    "extensions": { "ifc": { "class": "IfcWindow" } },
                    "mesh": box_mesh_json([9000.0, 0.0, 900.0], [10200.0, 200.0, 2400.0])
                }
            ]
        });

        // Full comparison: zero class_changed, zero shifts
        let full = compare_ir_docs(
            &src_doc,
            None,
            CompareSideMeta {
                input: "src.bimc".into(),
                format: "bimc".into(),
                element_count: 0,
                document: None,
            },
            &tgt_doc,
            None,
            CompareSideMeta {
                input: "tgt.ifc".into(),
                format: "ifc".into(),
                element_count: 0,
                document: None,
            },
            &CompareOptions::default(),
        );
        assert!(full.matched, "expected full match, got {:?}", full);
        assert_eq!(full.summary.paired, 4);
        assert!(full.class_changed.is_empty());

        // --only window keeps all 3 windows and excludes the door
        let only_win_opts = CompareOptions {
            only: vec!["window".to_string()],
            ..CompareOptions::default()
        };
        let only_win = compare_ir_docs(
            &src_doc,
            None,
            CompareSideMeta {
                input: "src.bimc".into(),
                format: "bimc".into(),
                element_count: 0,
                document: None,
            },
            &tgt_doc,
            None,
            CompareSideMeta {
                input: "tgt.ifc".into(),
                format: "ifc".into(),
                element_count: 0,
                document: None,
            },
            &only_win_opts,
        );
        assert!(only_win.matched);
        assert_eq!(only_win.summary.source_elements, 3);
        assert_eq!(only_win.summary.target_elements, 3);
    }

    #[test]
    fn revit_snapshot_extracts_3d_meshes_ifc_guid_category_and_aligns_pbp_origin() {
        // Window in Revit Internal coordinates: [5000..6200, 3000..3200, 1400..2900]
        // Project Base Point: (1000, 2000, 500) -> Project Coordinates: [4000..5200, 1000..1200, 900..2400]
        let (verts, faces) = bimmux_geom::axis_box([5000.0, 3000.0, 1400.0], [6200.0, 3200.0, 2900.0]);
        let flat_verts: Vec<f64> = verts.into_iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let flat_idx: Vec<u32> = faces.into_iter().flat_map(|t| [t[0], t[1], t[2]]).collect();
        let vol_mm3 = 1200.0 * 200.0 * 1500.0;

        let snapshot = RevitCompareSnapshot {
            document: "SampleProj.rvt".to_string(),
            project_base_point: Some(RevitBasePointMm {
                x_mm: 1000.0,
                y_mm: 2000.0,
                z_mm: 500.0,
            }),
            survey_point: None,
            elements: vec![RevitCompareElement {
                id: "host:101".to_string(),
                sync_key: String::new(),
                unique_id: "A1B2C3D4-E5F6-7890-ABCD-EF1234567890-00000065".to_string(),
                ifc_guid: "2O2Fr$t4X7Zf8NOew3FL9A".to_string(),
                name: "Window 101".to_string(),
                kind: "window".to_string(),
                category: "OST_Windows".to_string(),
                solid_volume_mm3: Some(vol_mm3),
                computed_volume_mm3: None,
                vertices: flat_verts,
                indices: flat_idx,
            }],
        };

        // 1. Compare against .bimc IR (`origin: "internal"`) at identical Revit internal coords
        let bimc_ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "coord_system": { "origin": "internal" },
            "family_definitions": [
                { "key": "fam/win", "category": "OST_Windows" }
            ],
            "elements": [{
                "sync_key": "bimc/win/1",
                "kind": "family_instance",
                "family_ref": "fam/win",
                "revit": { "unique_id": "a1b2c3d4-e5f6-7890-abcd-ef1234567890-00000065" },
                "mesh": box_mesh_json([5000.0, 3000.0, 1400.0], [6200.0, 3200.0, 2900.0])
            }]
        });
        let rep_bimc = compare_loaded_sides(
            LoadedSide {
                payload: LoadedPayload::Ir {
                    doc: bimc_ir,
                    prebuilt: None,
                },
                meta: CompareSideMeta {
                    input: "house.bimc".into(),
                    format: "bimc".into(),
                    element_count: 0,
                    document: None,
                },
            },
            LoadedSide {
                payload: LoadedPayload::RevitSnapshot(snapshot.clone()),
                meta: CompareSideMeta {
                    input: "revit".into(),
                    format: "revit".into(),
                    element_count: 0,
                    document: Some("SampleProj.rvt".into()),
                },
            },
            &CompareOptions::default(),
        );
        assert!(rep_bimc.matched, "expected zero diff for internal .bimc vs live revit, got {:?}", rep_bimc);
        assert_eq!(rep_bimc.summary.paired_by_guid, 1);

        // 2. Compare against IFC IR (`origin: "project_base"`) at (internal - PBP) with matching 22-char IFC GlobalId
        let ifc_ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "coord_system": { "origin": "project_base" },
            "elements": [{
                "sync_key": "ifc:IfcWindow/2O2Fr$t4X7Zf8NOew3FL9A",
                "kind": "direct_shape",
                "ifc_guid": "2O2Fr$t4X7Zf8NOew3FL9A",
                "extensions": { "ifc": { "class": "IfcWindow", "global_id": "2O2Fr$t4X7Zf8NOew3FL9A" } },
                "mesh": box_mesh_json([4000.0, 1000.0, 900.0], [5200.0, 1200.0, 2400.0])
            }]
        });
        let rep_ifc = compare_loaded_sides(
            LoadedSide {
                payload: LoadedPayload::Ir {
                    doc: ifc_ir,
                    prebuilt: None,
                },
                meta: CompareSideMeta {
                    input: "model.ifc".into(),
                    format: "ifc".into(),
                    element_count: 0,
                    document: None,
                },
            },
            LoadedSide {
                payload: LoadedPayload::RevitSnapshot(snapshot),
                meta: CompareSideMeta {
                    input: "revit".into(),
                    format: "revit".into(),
                    element_count: 0,
                    document: Some("SampleProj.rvt".into()),
                },
            },
            &CompareOptions::default(),
        );
        assert!(rep_ifc.matched, "expected zero diff for project_base IFC vs live revit, got {:?}", rep_ifc);
        assert_eq!(rep_ifc.summary.paired_by_guid, 1);

        // 3. Saved parametric Revit `pull` JSON with localized Russian category and `opening_dims_mm` / `parameters.Height`
        let pulled_param_ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "win/pulled",
                "kind": "family_instance",
                "revit": { "category": "Окна" },
                "location": [4600.0, 1100.0, 900.0],
                "extensions": { "opening_dims_mm": [1200.0, 1500.0] },
                "parameters": {
                    "Width": { "value": 1200.0, "unit": "mm" },
                    "Height": { "value": 1500.0, "unit": "mm" }
                }
            }]
        });
        let mesh_win_ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "win/pulled",
                "kind": "window",
                "mesh": box_mesh_json([4000.0, 1000.0, 900.0], [5200.0, 1200.0, 2400.0])
            }]
        });
        let rep_param = compare_ir_docs(
            &pulled_param_ir,
            None,
            CompareSideMeta {
                input: "pulled.ir.json".into(),
                format: "ir".into(),
                element_count: 0,
                document: None,
            },
            &mesh_win_ir,
            None,
            CompareSideMeta {
                input: "mesh.ir.json".into(),
                format: "ir".into(),
                element_count: 0,
                document: None,
            },
            &CompareOptions::default(),
        );
        assert!(
            rep_param.matched,
            "expected zero -height/2 shift and zero class_changed on parametric pulled insert, got {:?}",
            rep_param
        );
    }

    #[test]
    fn room_with_boundary_and_off_center_location_uses_polygon_bbox_not_click_point() {
        let revit_room = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "room/101",
                "kind": "room",
                "name": "Office 101",
                "location": [1000.0, 1000.0, 0.0],
                "height": 3000.0,
                "boundary": [
                    { "type": "line", "start": [0, 0, 0], "end": [10000, 0, 0] },
                    { "type": "line", "start": [10000, 0, 0], "end": [10000, 8000, 0] },
                    { "type": "line", "start": [10000, 8000, 0], "end": [0, 8000, 0] },
                    { "type": "line", "start": [0, 8000, 0], "end": [0, 0, 0] }
                ]
            }]
        });
        let ifc_space = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "room/101",
                "kind": "room",
                "name": "Office 101",
                "height": 3000.0,
                "boundary": [
                    { "type": "line", "start": [0, 0, 0], "end": [10000, 0, 0] },
                    { "type": "line", "start": [10000, 0, 0], "end": [10000, 8000, 0] },
                    { "type": "line", "start": [10000, 8000, 0], "end": [0, 8000, 0] },
                    { "type": "line", "start": [0, 8000, 0], "end": [0, 0, 0] }
                ]
            }]
        });

        let (items, _) = extract_compare_items(
            &revit_room,
            "source",
            None,
            &HashSet::new(),
            &HashSet::new(),
        );
        assert_eq!(items.len(), 1);
        assert!((items[0].aabb_min[0] - 0.0).abs() < 1e-3);
        assert!((items[0].aabb_max[0] - 10000.0).abs() < 1e-3);
        assert!((items[0].aabb_max[1] - 8000.0).abs() < 1e-3);
        assert!((items[0].centroid[0] - 5000.0).abs() < 1e-3);
        assert!((items[0].centroid[1] - 4000.0).abs() < 1e-3);
        assert!((items[0].centroid[2] - 1500.0).abs() < 1e-3);

        let report = compare_ir_docs(
            &revit_room,
            None,
            CompareSideMeta {
                input: "revit_rooms.ir.json".into(),
                format: "ir".into(),
                element_count: 0,
                document: None,
            },
            &ifc_space,
            None,
            CompareSideMeta {
                input: "ifc_spaces.ir.json".into(),
                format: "ir".into(),
                element_count: 0,
                document: None,
            },
            &CompareOptions::default(),
        );
        assert!(report.matched, "expected room polygon match, got {:?}", report);
        assert!(report.shifted.is_empty());
    }

    #[test]
    fn ifc_22_char_base64_global_ids_are_case_sensitive_while_hex_uuids_are_case_insensitive() {
        let src_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "src/elem_upper",
                    "kind": "column",
                    "extensions": { "ifc": { "global_id": "2O2Fr$t4X7Zf8NOew3FL9A" } },
                    "mesh": box_mesh_json([0.0, 0.0, 0.0], [400.0, 400.0, 3000.0])
                },
                {
                    "sync_key": "src/exact_ifc",
                    "kind": "column",
                    "extensions": { "ifc": { "global_id": "2O2Fr$t4X7Zf8NOew3FL9B" } },
                    "mesh": box_mesh_json([2000.0, 0.0, 0.0], [2400.0, 400.0, 3000.0])
                },
                {
                    "sync_key": "src/revit_uid",
                    "kind": "column",
                    "revit": { "unique_id": "A1B2C3D4-E5F6-7890-ABCD-EF1234567890-00012345" },
                    "mesh": box_mesh_json([4000.0, 0.0, 0.0], [4400.0, 400.0, 3000.0])
                }
            ]
        });

        let tgt_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "tgt/elem_lower",
                    "kind": "column",
                    // Differs ONLY by letter case in 22-char IFC base64 GlobalId ('a' vs 'A') -> distinct element!
                    "extensions": { "ifc": { "global_id": "2O2Fr$t4X7Zf8NOew3FL9a" } },
                    "mesh": box_mesh_json([50000.0, 0.0, 0.0], [50400.0, 400.0, 3000.0])
                },
                {
                    "sync_key": "tgt/exact_ifc_renamed",
                    "kind": "column",
                    "extensions": { "ifc": { "global_id": "2O2Fr$t4X7Zf8NOew3FL9B" } },
                    "mesh": box_mesh_json([2000.0, 0.0, 0.0], [2400.0, 400.0, 3000.0])
                },
                {
                    "sync_key": "tgt/revit_uid_renamed",
                    "kind": "column",
                    // Hex Revit UniqueId differing in case -> MUST still pair case-insensitively!
                    "revit": { "unique_id": "a1b2c3d4-e5f6-7890-abcd-ef1234567890-00012345" },
                    "mesh": box_mesh_json([4000.0, 0.0, 0.0], [4400.0, 400.0, 3000.0])
                }
            ]
        });

        let report = compare_ir_docs(
            &src_doc,
            None,
            CompareSideMeta {
                input: "src".into(),
                format: "ir".into(),
                element_count: 0,
                document: None,
            },
            &tgt_doc,
            None,
            CompareSideMeta {
                input: "tgt".into(),
                format: "ir".into(),
                element_count: 0,
                document: None,
            },
            &CompareOptions::default(),
        );

        assert_eq!(report.summary.paired_by_guid, 2);
        assert_eq!(report.summary.identical, 2);
        assert_eq!(report.missing.len(), 1);
        assert_eq!(report.missing[0].sync_key, "src/elem_upper");
        assert_eq!(report.extra.len(), 1);
        assert_eq!(report.extra[0].sync_key, "tgt/elem_lower");
        assert!(report.shifted.is_empty());
    }
}
