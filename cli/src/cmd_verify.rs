//! ARC-141: Read-only verification of Scene/BIM IR against live Revit geometry (`bimmux verify`).
//!
//! Reuses `pull_clash_geometry` (read-only, safe under `bimmux guard lock`) to pull world-space
//! triangulated geometry, analytical solid volumes, materials, and base points from Revit, and
//! compares each IR element by `sync_key` against expected geometry built with `bimmux-geom`.

use crate::cli_args::{Cli, VerifyArgs};
use crate::cmd_sync::{check_rpc_ok, pipe_err};
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use crate::{family_map, ir, pipe};
use bimmux_geom::{
    axis_box, box_prism_along_segment, build_family_instance_v03_parts, build_plain_wall_meshes,
    classify_family_tier, curtain_parts, extract_curve_loop_xy,
    extruded_polygon_prism_with_holes, mesh_is_closed, mesh_signed_volume,
    oriented_prism_along_segment_3d, parse_curve_endpoints, parse_pt3, resolve_beam_dims_mm,
    resolve_column_dims_mm, resolve_constrained_height_mm, resolve_element_mesh,
    resolve_slab_thickness_with_source, resolve_wall_thickness_with_source, subtract_mesh,
    wall_curve_mesh, IrV03Context, RawMesh,
};
use bimmux_ir::defaults::geometry_defaults;
use bimmux_ir::expr::eval_visible_cond;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

pub const DEFAULT_BBOX_TOL_MM: f64 = 1.0;
pub const DEFAULT_VOLUME_TOL_PCT: f64 = 0.5;

#[derive(Debug, Clone)]
pub struct VerifyOptions {
    pub bbox_tol_mm: f64,
    pub volume_tol_pct: f64,
    pub check_materials: bool,
}

impl Default for VerifyOptions {
    fn default() -> Self {
        Self {
            bbox_tol_mm: DEFAULT_BBOX_TOL_MM,
            volume_tol_pct: DEFAULT_VOLUME_TOL_PCT,
            check_materials: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct BasePointMm {
    #[serde(default)]
    pub x_mm: f64,
    #[serde(default)]
    pub y_mm: f64,
    #[serde(default)]
    pub z_mm: f64,
    #[serde(default)]
    pub angle_deg: f64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RevitVerifySnapshot {
    #[serde(default)]
    pub document: String,
    #[serde(default)]
    pub project_base_point: Option<BasePointMm>,
    #[serde(default)]
    pub survey_point: Option<BasePointMm>,
    #[serde(default)]
    pub elements: Vec<RevitElementSnapshot>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RevitElementSnapshot {
    #[serde(default)]
    pub sync_key: String,
    #[serde(default)]
    pub element_id: i64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub family_name: String,
    #[serde(default)]
    pub type_name: String,
    #[serde(default)]
    pub has_geometry: bool,
    #[serde(default)]
    pub is_curtain_wall: bool,
    #[serde(default)]
    pub solid_volume_mm3: Option<f64>,
    #[serde(default)]
    pub computed_volume_mm3: Option<f64>,
    #[serde(default)]
    pub materials: Vec<String>,
    #[serde(default)]
    pub joined_ids: Vec<String>,
    #[serde(default)]
    pub vertices: Vec<f64>,
    #[serde(default)]
    pub indices: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyTolerances {
    pub bbox_mm: f64,
    pub volume_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifySummary {
    pub matched_ok: usize,
    pub differing: usize,
    pub missing_in_revit: usize,
    pub no_body: usize,
    pub skipped: usize,
    pub volume_compared: usize,
    pub volume_skipped: usize,
    pub materials_compared: usize,
    pub materials_mismatch: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DifferingElement {
    pub sync_key: String,
    pub kind: String,
    pub revit_id: i64,
    pub reasons: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox_diff_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ir_bbox_mm: Option<[f64; 6]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revit_bbox_mm: Option<[f64; 6]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ir_volume_mm3: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ir_union_volume_mm3: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revit_volume_mm3: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_diff_pct: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ir_materials: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub revit_materials: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_materials: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissingInRevit {
    pub sync_key: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkippedElement {
    pub sync_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revit_id: Option<i64>,
    pub kind: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub performed: bool,
    pub passed: bool,
    pub document: String,
    pub origin: String,
    pub project_base_point_mm: [f64; 3],
    pub tolerances: VerifyTolerances,
    pub summary: VerifySummary,
    pub differing: Vec<DifferingElement>,
    pub missing_in_revit: Vec<MissingInRevit>,
    pub skipped: Vec<SkippedElement>,
}

pub fn run_verify(cli: &Cli, args: &VerifyArgs, json_mode: bool) -> Result<u8, CliError> {
    if args.bbox_tol_mm < 0.0 || !args.bbox_tol_mm.is_finite() {
        return Err(CliError::validation(
            "INVALID_TOLERANCE",
            "--bbox-tol-mm must be a non-negative finite number.",
            "Pass e.g. --bbox-tol-mm 1.0.",
            None,
        ));
    }
    if args.volume_tol_pct < 0.0 || !args.volume_tol_pct.is_finite() {
        return Err(CliError::validation(
            "INVALID_TOLERANCE",
            "--volume-tol-pct must be a non-negative finite number.",
            "Pass e.g. --volume-tol-pct 0.5.",
            None,
        ));
    }

    let mut loaded = ir::load_ir(args.input.as_deref())?;
    let hint_dir = if loaded.base_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&loaded.base_dir))
    };
    let resolved_map =
        family_map::resolve_family_map_cascade(&args.maps, hint_dir.as_deref(), args.no_auto_map)?;
    if !resolved_map.is_empty() && loaded.doc.get("family_definitions").is_some() {
        family_map::apply_family_map_to_ir(&mut loaded.doc, &resolved_map);
        ir::validate_and_enrich_ir(&mut loaded.doc)?;
    }

    let target = pipe::resolve_target(cli.target.as_deref())?;
    let cache_path = std::env::temp_dir().join(format!(
        "bimmux_verify_cache_{}_{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));

    let ir_sync_keys: Vec<String> = loaded
        .doc
        .get("elements")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.get("sync_key").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let timeout_ms = args.timeout_ms.max(1000);
    let resp = pipe::call_pipe(
        &target.meta.pipe_name,
        "pull_clash_geometry",
        json!({
            "out_path": cache_path.to_string_lossy(),
            "include_links": false,
            "tracked_only": true,
            "verify_mode": true,
            "sync_keys": ir_sync_keys,
            "timeout_ms": timeout_ms,
            "expected_doc": cli.doc.as_deref().unwrap_or("")
        }),
        timeout_ms.saturating_add(5000),
    )
    .map_err(pipe_err)?;
    check_rpc_ok(&resp)?;

    let raw_bytes = fs::read(&cache_path).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "IO_ERROR",
            format!(
                "Failed reading Revit verify snapshot '{}': {}",
                cache_path.display(),
                e
            ),
        )
    });
    let _ = fs::remove_file(&cache_path);
    let raw_bytes = raw_bytes?;

    let snapshot: RevitVerifySnapshot = serde_json::from_slice(&raw_bytes).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "SNAPSHOT_PARSE_ERROR",
            format!("Failed parsing Revit geometry snapshot: {}", e),
        )
    })?;

    let opts = VerifyOptions {
        bbox_tol_mm: args.bbox_tol_mm,
        volume_tol_pct: args.volume_tol_pct,
        check_materials: !args.no_materials,
    };

    let report = verify_ir_against_revit(&loaded.doc, &snapshot, &opts);

    if json_mode {
        println!("{}", serde_json::to_string(&report).unwrap());
    } else {
        print_verify_human(&report);
    }

    if report.passed {
        Ok(EXIT_OK)
    } else {
        Ok(EXIT_VALIDATION_OR_DIFF)
    }
}

pub fn print_verify_human(report: &VerifyReport) {
    let status = if report.passed { "PASSED" } else { "FAILED" };
    println!(
        "VERIFY {} on '{}' (origin: {}, tol: bbox <= {:.2} mm, vol <= {:.2}%)",
        status,
        report.document,
        report.origin,
        report.tolerances.bbox_mm,
        report.tolerances.volume_pct
    );
    if report
        .project_base_point_mm
        .iter()
        .any(|v| v.abs() > 1e-3)
    {
        println!(
            "  project_base_point_mm=[{:.1}, {:.1}, {:.1}]",
            report.project_base_point_mm[0],
            report.project_base_point_mm[1],
            report.project_base_point_mm[2]
        );
    }
    println!(
        "  matched_ok={}, differing={}, missing_in_revit={}, no_body={}, skipped={}, volume_compared={}, volume_skipped={}, materials_compared={}, materials_mismatch={}",
        report.summary.matched_ok,
        report.summary.differing,
        report.summary.missing_in_revit,
        report.summary.no_body,
        report.summary.skipped,
        report.summary.volume_compared,
        report.summary.volume_skipped,
        report.summary.materials_compared,
        report.summary.materials_mismatch
    );
    if !report.missing_in_revit.is_empty() {
        println!("  missing in Revit ({}):", report.missing_in_revit.len());
        for m in &report.missing_in_revit {
            println!("    - sync_key={} kind={}", m.sync_key, m.kind);
        }
    }
    if !report.differing.is_empty() {
        println!("  differing elements ({}):", report.differing.len());
        for d in &report.differing {
            let mut details = Vec::new();
            if let Some(bd) = d.bbox_diff_mm {
                details.push(format!("bbox_diff={:.2} mm", bd));
            }
            if let Some(vp) = d.volume_diff_pct {
                details.push(format!("vol_diff={:.2}%", vp));
            }
            if !d.missing_materials.is_empty() {
                details.push(format!("missing_mats={:?}", d.missing_materials));
            }
            let detail_str = if details.is_empty() {
                String::new()
            } else {
                format!(" {}", details.join(", "))
            };
            println!(
                "    - sync_key={} revit_id={} kind={} [{}]{}",
                d.sync_key,
                d.revit_id,
                d.kind,
                d.reasons.join("+"),
                detail_str
            );
        }
    }
    if !report.skipped.is_empty() {
        println!("  skipped elements ({}):", report.skipped.len());
        for s in &report.skipped {
            let id_part = s
                .revit_id
                .map(|id| format!(" revit_id={}", id))
                .unwrap_or_default();
            println!(
                "    - sync_key={}{} kind={}: {}",
                s.sync_key, id_part, s.kind, s.reason
            );
        }
    }
}

// ------------------------------------------------------------------
// Pure comparison engine (unit-tested without Revit)
// ------------------------------------------------------------------

struct CoordFrame {
    origin: String,
    pbp: [f64; 3],
    origin_base: [f64; 3],
    offset_mm: [f64; 3],
    cos_r: f64,
    sin_r: f64,
}

impl CoordFrame {
    fn from_ir_and_snapshot(ir: &Value, snapshot: &RevitVerifySnapshot, scale: f64) -> Self {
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

        let cs = ir.get("coord_system");
        let origin = cs
            .and_then(|c| c.get("origin"))
            .and_then(Value::as_str)
            .unwrap_or("project_base")
            .trim()
            .to_lowercase();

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
            origin,
            pbp,
            origin_base,
            offset_mm,
            cos_r,
            sin_r,
        }
    }

    /// Transform an IR coordinate point (in mm) into Revit Project Coordinates (mm relative to Project Base Point).
    fn ir_to_project(&self, p: [f64; 3]) -> [f64; 3] {
        let rx = p[0] * self.cos_r - p[1] * self.sin_r;
        let ry = p[0] * self.sin_r + p[1] * self.cos_r;
        [
            rx + self.origin_base[0] + self.offset_mm[0] - self.pbp[0],
            ry + self.origin_base[1] + self.offset_mm[1] - self.pbp[1],
            p[2] + self.origin_base[2] + self.offset_mm[2] - self.pbp[2],
        ]
    }

    /// Transform a Revit internal coordinate point (in mm) into Revit Project Coordinates.
    fn revit_internal_to_project(&self, p: [f64; 3]) -> [f64; 3] {
        [p[0] - self.pbp[0], p[1] - self.pbp[1], p[2] - self.pbp[2]]
    }

    fn transform_ir_mesh(&self, mesh: RawMesh) -> RawMesh {
        let verts = mesh.0.into_iter().map(|p| self.ir_to_project(p)).collect();
        (verts, mesh.1)
    }
}

enum ExpectedGeom {
    NonSolid,
    OpeningOnlyFamily,
    LibraryUnknown(&'static str),
    Comparable {
        parts: Vec<RawMesh>,
        override_volume_mm3: Option<f64>,
        expected_materials: Vec<String>,
    },
}

/// Pure function comparing a Scene/BIM IR document against a Revit geometry snapshot.
pub fn verify_ir_against_revit(
    ir: &Value,
    snapshot: &RevitVerifySnapshot,
    opts: &VerifyOptions,
) -> VerifyReport {
    let scale = match ir.get("units").and_then(Value::as_str).unwrap_or("mm") {
        "m" => 1000.0,
        _ => 1.0,
    };
    let frame = CoordFrame::from_ir_and_snapshot(ir, snapshot, scale);

    let elements = ir
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Build level map (in IR coordinates, mm)
    let mut level_z: HashMap<String, f64> = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            let elev = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(name) = el.get("name").and_then(Value::as_str) {
                level_z.insert(name.to_lowercase(), elev);
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                level_z.insert(sk.to_lowercase(), elev);
            }
        }
    }

    let v03_ctx = IrV03Context::from_doc(ir, scale, &level_z);

    // Collect hosted slab openings
    let mut slab_openings_by_host: HashMap<String, Vec<Vec<[f64; 2]>>> = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) != Some("opening") {
            continue;
        }
        let (Some(host_sk), Some(bnd)) = (
            el.get("host_sync_key").and_then(Value::as_str),
            el.get("boundary").and_then(Value::as_array),
        ) else {
            continue;
        };
        let host_low = host_sk.trim().to_lowercase();
        if !v03_ctx.host_walls.contains_key(&host_low) {
            let (pts_xy, _) = extract_curve_loop_xy(bnd, scale);
            if pts_xy.len() >= 3 {
                slab_openings_by_host
                    .entry(host_low)
                    .or_default()
                    .push(pts_xy);
            }
        }
    }

    // Index Revit snapshot elements by sync_key
    let mut revit_by_key: HashMap<&str, &RevitElementSnapshot> = HashMap::new();
    for rel in &snapshot.elements {
        if !rel.sync_key.is_empty() {
            revit_by_key.insert(rel.sync_key.as_str(), rel);
        }
    }

    let mut matched_ok = 0usize;
    let mut no_body = 0usize;
    let mut volume_compared = 0usize;
    let mut volume_skipped = 0usize;
    let mut materials_compared = 0usize;
    let mut materials_mismatch = 0usize;

    let mut differing: Vec<DifferingElement> = Vec::new();
    let mut missing_in_revit: Vec<MissingInRevit> = Vec::new();
    let mut skipped: Vec<SkippedElement> = Vec::new();

    for (idx, el) in elements.iter().enumerate() {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("el_{}", idx));

        let revit_el = revit_by_key.get(sync_key.as_str()).copied();

        let expected = build_expected_element(
            el,
            &sync_key,
            &kind,
            scale,
            &level_z,
            &v03_ctx,
            &slab_openings_by_host,
        );

        match expected {
            ExpectedGeom::NonSolid => {
                skipped.push(SkippedElement {
                    sync_key,
                    revit_id: revit_el.map(|r| r.element_id),
                    kind,
                    reason: "non_solid_kind".to_string(),
                });
                continue;
            }
            ExpectedGeom::OpeningOnlyFamily => {
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };
                skipped.push(SkippedElement {
                    sync_key,
                    revit_id: Some(rel.element_id),
                    kind,
                    reason: "opening_only_family".to_string(),
                });
                continue;
            }
            ExpectedGeom::LibraryUnknown(reason) => {
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };
                if !revit_has_body(rel) {
                    no_body += 1;
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons: vec!["no_body".to_string()],
                        bbox_diff_mm: None,
                        ir_bbox_mm: None,
                        revit_bbox_mm: None,
                        ir_volume_mm3: None,
                        ir_union_volume_mm3: None,
                        revit_volume_mm3: None,
                        volume_diff_pct: None,
                        ir_materials: Vec::new(),
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                    });
                    continue;
                }
                skipped.push(SkippedElement {
                    sync_key,
                    revit_id: Some(rel.element_id),
                    kind,
                    reason: reason.to_string(),
                });
                continue;
            }
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3,
                expected_materials,
            } => {
                let Some(rel) = revit_el else {
                    missing_in_revit.push(MissingInRevit { sync_key, kind });
                    continue;
                };

                let transformed_parts: Vec<RawMesh> = parts
                    .into_iter()
                    .map(|m| frame.transform_ir_mesh(m))
                    .filter(|m| !m.0.is_empty() && !m.1.is_empty())
                    .collect();

                if transformed_parts.is_empty() {
                    skipped.push(SkippedElement {
                        sync_key,
                        revit_id: Some(rel.element_id),
                        kind,
                        reason: "no_ir_mesh".to_string(),
                    });
                    continue;
                }

                if !revit_has_body(rel) {
                    no_body += 1;
                    let ir_bbox = parts_bbox(&transformed_parts).map(round_bbox);
                    let (ir_sum_vol, ir_union_vol) =
                        compute_expected_volumes(&transformed_parts, override_volume_mm3);
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons: vec!["no_body".to_string()],
                        bbox_diff_mm: None,
                        ir_bbox_mm: ir_bbox,
                        revit_bbox_mm: None,
                        ir_volume_mm3: ir_sum_vol.map(round2),
                        ir_union_volume_mm3: ir_union_vol.map(round2),
                        revit_volume_mm3: Some(0.0),
                        volume_diff_pct: None,
                        ir_materials: expected_materials,
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                    });
                    continue;
                }

                let Some(ir_bbox) = parts_bbox(&transformed_parts) else {
                    skipped.push(SkippedElement {
                        sync_key,
                        revit_id: Some(rel.element_id),
                        kind,
                        reason: "no_ir_mesh".to_string(),
                    });
                    continue;
                };

                let Some(revit_bbox) = revit_project_bbox(rel, &frame) else {
                    no_body += 1;
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons: vec!["no_body".to_string()],
                        bbox_diff_mm: None,
                        ir_bbox_mm: Some(round_bbox(ir_bbox)),
                        revit_bbox_mm: None,
                        ir_volume_mm3: None,
                        ir_union_volume_mm3: None,
                        revit_volume_mm3: None,
                        volume_diff_pct: None,
                        ir_materials: expected_materials,
                        revit_materials: rel.materials.clone(),
                        missing_materials: Vec::new(),
                    });
                    continue;
                };

                let mut reasons: Vec<String> = Vec::new();

                // 1. Bounding box comparison in project coordinates
                let bbox_diff = max_bbox_diff_mm(ir_bbox, revit_bbox);
                if bbox_diff > opts.bbox_tol_mm {
                    reasons.push("bbox".to_string());
                }

                // 2. Volume comparison (accepting either sum or union of parts)
                let (ir_sum_vol, ir_union_vol) =
                    compute_expected_volumes(&transformed_parts, override_volume_mm3);
                let revit_vol = resolve_revit_volume(rel);

                let vol_diff_pct = match (ir_sum_vol, revit_vol) {
                    (Some(sum_v), Some(rv)) if sum_v > 1.0 && rv > 1.0 => {
                        volume_compared += 1;
                        let diff_sum = ((rv - sum_v).abs() / sum_v) * 100.0;
                        let best = match ir_union_vol {
                            Some(uv) if uv > 1.0 => {
                                let diff_union = ((rv - uv).abs() / uv) * 100.0;
                                diff_sum.min(diff_union)
                            }
                            _ => diff_sum,
                        };
                        if best > opts.volume_tol_pct {
                            reasons.push("volume".to_string());
                        }
                        Some(round3(best))
                    }
                    _ => {
                        volume_skipped += 1;
                        None
                    }
                };

                // 3. Materials comparison
                let mut missing_materials: Vec<String> = Vec::new();
                if opts.check_materials && !expected_materials.is_empty() {
                    materials_compared += 1;
                    let revit_mat_set: HashSet<String> = rel
                        .materials
                        .iter()
                        .map(|m| m.trim().to_lowercase())
                        .filter(|m| !m.is_empty())
                        .collect();
                    for exp_m in &expected_materials {
                        if !revit_mat_set.contains(&exp_m.to_lowercase()) {
                            missing_materials.push(exp_m.clone());
                        }
                    }
                    if !missing_materials.is_empty() {
                        materials_mismatch += 1;
                        reasons.push("materials".to_string());
                    }
                }

                if reasons.is_empty() {
                    matched_ok += 1;
                } else {
                    differing.push(DifferingElement {
                        sync_key,
                        kind,
                        revit_id: rel.element_id,
                        reasons,
                        bbox_diff_mm: Some(round3(bbox_diff)),
                        ir_bbox_mm: Some(round_bbox(ir_bbox)),
                        revit_bbox_mm: Some(round_bbox(revit_bbox)),
                        ir_volume_mm3: ir_sum_vol.map(round2),
                        ir_union_volume_mm3: ir_union_vol.map(round2),
                        revit_volume_mm3: revit_vol.map(round2),
                        volume_diff_pct: vol_diff_pct,
                        ir_materials: expected_materials,
                        revit_materials: rel.materials.clone(),
                        missing_materials,
                    });
                }
            }
        }
    }

    differing.sort_by(|a, b| a.sync_key.cmp(&b.sync_key));
    missing_in_revit.sort_by(|a, b| a.sync_key.cmp(&b.sync_key));
    skipped.sort_by(|a, b| {
        (a.sync_key.as_str(), a.reason.as_str()).cmp(&(b.sync_key.as_str(), b.reason.as_str()))
    });

    let passed = differing.is_empty() && missing_in_revit.is_empty();

    VerifyReport {
        ok: true,
        performed: true,
        passed,
        document: snapshot.document.clone(),
        origin: frame.origin,
        project_base_point_mm: [
            round3(frame.pbp[0]),
            round3(frame.pbp[1]),
            round3(frame.pbp[2]),
        ],
        tolerances: VerifyTolerances {
            bbox_mm: opts.bbox_tol_mm,
            volume_pct: opts.volume_tol_pct,
        },
        summary: VerifySummary {
            matched_ok,
            differing: differing.len(),
            missing_in_revit: missing_in_revit.len(),
            no_body,
            skipped: skipped.len(),
            volume_compared,
            volume_skipped,
            materials_compared,
            materials_mismatch,
        },
        differing,
        missing_in_revit,
        skipped,
    }
}

fn build_expected_element(
    el: &Value,
    sync_key: &str,
    kind: &str,
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context,
    slab_openings_by_host: &HashMap<String, Vec<Vec<[f64; 2]>>>,
) -> ExpectedGeom {
    if matches!(
        kind,
        "level" | "grid" | "room" | "area" | "opening" | "property_line"
    ) {
        return ExpectedGeom::NonSolid;
    }

    let defs = geometry_defaults();
    let level = el.get("level").and_then(Value::as_str).unwrap_or("");
    let lvl_z = level_z.get(&level.to_lowercase()).copied().unwrap_or(0.0);
    let type_name = el
        .get("type_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    match kind {
        "wall" => {
            let sk_lower = sync_key.trim().to_lowercase();
            let curtain = v03_ctx
                .host_walls
                .get(&sk_lower)
                .filter(|hw| hw.arc.is_none())
                .and_then(|hw| Some((hw, curtain_parts(el, &v03_ctx.curtain, scale)?)));
            if let Some((hw, boxes)) = curtain {
                let mut mats = BTreeSet::new();
                let mut parts = Vec::with_capacity(boxes.len());
                for part in boxes {
                    if let Some(ref m) = part.material {
                        if !m.trim().is_empty() {
                            mats.insert(m.trim().to_string());
                        }
                    }
                    parts.push(part.mesh(hw.p0, hw.dir_xy));
                }
                return ExpectedGeom::Comparable {
                    parts,
                    override_volume_mm3: None,
                    expected_materials: mats.into_iter().collect(),
                };
            }

            let resolved_t =
                resolve_wall_thickness_with_source(el, scale, Some(&v03_ctx.system_types_mm), None);
            if resolved_t.used_default && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }

            let mut parts = Vec::new();
            if let Some(hw) = v03_ctx.host_walls.get(&sk_lower) {
                parts.extend(build_plain_wall_meshes(&sk_lower, hw, v03_ctx));
            } else if let Some(curve) = el.get("curve") {
                if let Some((mut p0, mut p1)) = parse_curve_endpoints(curve, scale) {
                    let base_off =
                        el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                    p0[2] += base_off;
                    p1[2] += base_off;
                    let h = resolve_constrained_height_mm(
                        el,
                        p0[2],
                        level_z,
                        scale,
                        defs.wall_default_height_mm,
                    );
                    if let Some(m) = wall_curve_mesh(curve, p0, p1, scale, resolved_t.mm, 0.0, h) {
                        parts.push(m);
                    }
                }
            }
            let expected_materials = collect_system_element_materials(el, kind, v03_ctx);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        "floor" | "roof" | "ceiling" | "toposolid" => {
            let resolved_t = resolve_slab_thickness_with_source(
                el,
                kind,
                scale,
                Some(&v03_ctx.system_types_mm),
                None,
            );
            if resolved_t.used_default && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }
            let mut parts = Vec::new();
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let (pts_xy, first_z) = extract_curve_loop_xy(bnd, scale);
                let mut holes_xy: Vec<Vec<[f64; 2]>> = Vec::new();
                if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                    for op in openings {
                        let loop_arr = op
                            .as_array()
                            .or_else(|| op.get("boundary").and_then(Value::as_array));
                        if let Some(segs) = loop_arr {
                            let (h_pts, _) = extract_curve_loop_xy(segs, scale);
                            if h_pts.len() >= 3 {
                                holes_xy.push(h_pts);
                            }
                        }
                    }
                }
                if let Some(extra) = slab_openings_by_host.get(&sync_key.to_lowercase()) {
                    holes_xy.extend(extra.iter().cloned());
                }
                let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                let z_top = if !level.is_empty() && level_z.contains_key(&level.to_lowercase()) {
                    lvl_z + off
                } else {
                    first_z.unwrap_or(0.0) + off
                };
                let (z0, z1) = if kind == "roof" || kind == "ceiling" {
                    (z_top, z_top + resolved_t.mm)
                } else {
                    (z_top - resolved_t.mm, z_top)
                };
                if let Some(m) = extruded_polygon_prism_with_holes(&pts_xy, &holes_xy, z0, z1) {
                    parts.push(m);
                }
            }
            let expected_materials = collect_system_element_materials(el, kind, v03_ctx);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        "column" => {
            if let Some(fam_ref) = el
                .get("family_ref")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return build_family_expected(el, fam_ref, scale, lvl_z, v03_ctx);
            }
            if !has_known_section_dims(el, type_name) && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }
            let mut parts = Vec::new();
            if let Some(bp) = el.get("base_point").and_then(|p| parse_pt3(p, scale)) {
                let z0 = if bp[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                    lvl_z
                } else {
                    bp[2]
                };
                let h = resolve_constrained_height_mm(
                    el,
                    z0,
                    level_z,
                    scale,
                    defs.column_default_height_mm,
                );
                let (col_w, col_d) = resolve_column_dims_mm(el, scale, None);
                let hw = col_w * 0.5;
                let hd = col_d * 0.5;
                let rot_deg = el
                    .get("rotation_deg")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                if rot_deg.abs() > 1e-4 {
                    let (sr, cr) = rot_deg.to_radians().sin_cos();
                    let corners = [[-hw, -hd], [hw, -hd], [hw, hd], [-hw, hd]];
                    let pts_xy: Vec<[f64; 2]> = corners
                        .iter()
                        .map(|&[lx, ly]| [bp[0] + lx * cr - ly * sr, bp[1] + lx * sr + ly * cr])
                        .collect();
                    if let Some(m) = extruded_polygon_prism_with_holes(&pts_xy, &[], z0, z0 + h) {
                        parts.push(m);
                    }
                } else {
                    parts.push(axis_box(
                        [bp[0] - hw, bp[1] - hd, z0.min(z0 + h)],
                        [bp[0] + hw, bp[1] + hd, z0.max(z0 + h)],
                    ));
                }
            }
            let expected_materials = collect_direct_material(el);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        "beam" => {
            if let Some(fam_ref) = el
                .get("family_ref")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return build_family_expected(el, fam_ref, scale, lvl_z, v03_ctx);
            }
            if !has_known_section_dims(el, type_name) && !type_name.is_empty() {
                return ExpectedGeom::LibraryUnknown("library_type_geometry_unknown");
            }
            let mut parts = Vec::new();
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let (beam_w, beam_d) = resolve_beam_dims_mm(el, scale, None);
                    if let Some(m) = box_prism_along_segment(p0, p1, beam_w, -beam_d, 0.0) {
                        parts.push(m);
                    }
                }
            }
            let expected_materials = collect_direct_material(el);
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials,
            }
        }
        "family_instance" | "door" | "window" | "mep_equipment" => {
            if let Some(fam_ref) = el
                .get("family_ref")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return build_family_expected(el, fam_ref, scale, lvl_z, v03_ctx);
            }
            if let Some(m) = resolve_element_mesh(el, scale) {
                return ExpectedGeom::Comparable {
                    parts: vec![m],
                    override_volume_mm3: None,
                    expected_materials: collect_direct_material(el),
                };
            }
            ExpectedGeom::LibraryUnknown("library_family_geometry_unknown")
        }
        "pipe" | "duct" | "cable_tray" | "conduit" => {
            let mut parts = Vec::new();
            let mut override_vol = None;
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let diam = el.get("diameter_mm").and_then(Value::as_f64);
                    let w_opt = el.get("width_mm").and_then(Value::as_f64);
                    let h_opt = el.get("height_mm").and_then(Value::as_f64);
                    let d = diam.unwrap_or(100.0);
                    let w = w_opt.unwrap_or(d);
                    let h = h_opt.unwrap_or(d);
                    if let Some(m) = oriented_prism_along_segment_3d(p0, p1, w, h) {
                        parts.push(m);
                    }
                    if diam.is_some() && w_opt.is_none() && h_opt.is_none() {
                        let dx = p1[0] - p0[0];
                        let dy = p1[1] - p0[1];
                        let dz = p1[2] - p0[2];
                        let len = (dx * dx + dy * dy + dz * dz).sqrt();
                        override_vol = Some(std::f64::consts::PI * (d * 0.5).powi(2) * len);
                    }
                }
            }
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: override_vol,
                expected_materials: collect_direct_material(el),
            }
        }
        "direct_shape" | "component_family" => {
            let parts = resolve_element_mesh(el, scale).into_iter().collect();
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_direct_material(el),
            }
        }
        "mass" => {
            let mut parts = Vec::new();
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let mut pts_xy: Vec<[f64; 2]> = Vec::new();
                let mut first_z = lvl_z;
                for item in bnd {
                    if let Some(p) = parse_pt3(item, scale) {
                        if pts_xy.is_empty() {
                            first_z = p[2];
                        }
                        pts_xy.push([p[0], p[1]]);
                    }
                }
                if pts_xy.len() < 3 {
                    let (loop_pts, z_opt) = extract_curve_loop_xy(bnd, scale);
                    if loop_pts.len() >= 3 {
                        pts_xy = loop_pts;
                        if let Some(z) = z_opt {
                            first_z = z;
                        }
                    }
                }
                let h = el.get("height").and_then(Value::as_f64).unwrap_or(3000.0) * scale;
                if pts_xy.len() >= 3 {
                    if let Some(m) =
                        extruded_polygon_prism_with_holes(&pts_xy, &[], first_z, first_z + h)
                    {
                        parts.push(m);
                    }
                }
            }
            ExpectedGeom::Comparable {
                parts,
                override_volume_mm3: None,
                expected_materials: collect_direct_material(el),
            }
        }
        _ => ExpectedGeom::LibraryUnknown("unsupported_kind"),
    }
}

fn build_family_expected(
    el: &Value,
    fam_ref: &str,
    scale: f64,
    lvl_z: f64,
    v03_ctx: &IrV03Context,
) -> ExpectedGeom {
    let Some(fdef) = v03_ctx.family_defs.get(&fam_ref.to_lowercase()).copied() else {
        return ExpectedGeom::LibraryUnknown("library_family_geometry_unknown");
    };
    let tier = classify_family_tier(fdef, Some(el));
    if tier == "tier1_library" || tier == "provenance_guard" {
        return ExpectedGeom::LibraryUnknown("library_family_geometry_unknown");
    }

    let has_forms = fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_nested = fdef
        .get("nested_instances")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_baked = fdef
        .get("baked")
        .and_then(Value::as_object)
        .is_some_and(|o| !o.is_empty());
    let has_opening_cut = fdef
        .get("parametric")
        .and_then(|p| p.get("opening_cut"))
        .is_some_and(|v| !v.is_null());

    if !has_forms && !has_nested && !has_baked && has_opening_cut {
        return ExpectedGeom::OpeningOnlyFamily;
    }

    let compiled = build_family_instance_v03_parts(el, v03_ctx, scale, lvl_z, [1.0; 4]);
    let parts: Vec<RawMesh> = compiled.into_iter().map(|(m, _, _)| m).collect();
    let expected_materials = collect_family_materials(el, fdef, v03_ctx, 0);

    ExpectedGeom::Comparable {
        parts,
        override_volume_mm3: None,
        expected_materials,
    }
}

fn has_known_section_dims(el: &Value, type_name: &str) -> bool {
    const DIM_KEYS: &[&str] = &[
        "width_mm",
        "depth_mm",
        "thickness_mm",
        "diameter_mm",
        "height_mm",
        "width",
        "depth",
        "thickness",
        "diameter",
    ];
    if DIM_KEYS
        .iter()
        .any(|k| el.get(*k).and_then(Value::as_f64).is_some_and(|v| v > 0.0))
    {
        return true;
    }
    if let Some(params) = el.get("parameters").and_then(Value::as_object) {
        if params.iter().any(|(k, v)| {
            let kl = k.to_lowercase();
            matches!(
                kl.as_str(),
                "width_mm" | "width" | "depth_mm" | "depth" | "diameter" | "b" | "h"
            ) && v.as_f64().is_some_and(|n| n > 0.0)
        }) {
            return true;
        }
    }
    // Check simple rectangular "WxH" pattern in type_name (e.g., "400x400", "300x600mm")
    let lower = type_name.to_lowercase();
    for sep in ['x', '×', '*'] {
        if let Some((a, b)) = lower.split_once(sep) {
            let a_num: String = a
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let b_num: String = b
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if a_num.parse::<f64>().is_ok_and(|v| v >= 20.0)
                && b_num.parse::<f64>().is_ok_and(|v| v >= 20.0)
            {
                // Avoid steel profiles like "W310x38.7" where the second number is kg/m
                if !lower.starts_with('w') && !lower.starts_with("ipe") && !lower.starts_with("heb")
                {
                    return true;
                }
            }
        }
    }
    false
}

fn collect_direct_material(el: &Value) -> Vec<String> {
    let mut out = BTreeSet::new();
    if let Some(m) = el
        .get("material")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert(m.to_string());
    }
    out.into_iter().collect()
}

fn collect_system_element_materials(el: &Value, kind: &str, v03_ctx: &IrV03Context) -> Vec<String> {
    let mut out = BTreeSet::new();
    if let Some(m) = el
        .get("material")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert(m.to_string());
    }
    if let Some(tname) = el
        .get("type_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let key = (kind.to_lowercase(), tname.to_lowercase());
        if let Some(layers) = v03_ctx.system_type_layers.get(&key) {
            for layer in layers {
                if let Some(m) = layer
                    .get("material")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    out.insert(m.to_string());
                }
            }
        } else if let Some((_, Some(mat))) = v03_ctx.system_types.get(&key) {
            if !mat.trim().is_empty() {
                out.insert(mat.trim().to_string());
            }
        }
    }
    out.into_iter().collect()
}

fn collect_family_materials(
    el: &Value,
    fdef: &Value,
    v03_ctx: &IrV03Context,
    depth: usize,
) -> Vec<String> {
    if depth > 8 {
        return Vec::new();
    }
    let mut out = BTreeSet::new();

    // Build simple numeric parameter map for evaluating form `visible` conditions
    let mut vars: HashMap<String, f64> = HashMap::new();
    if let Some(params) = fdef.get("parameters").and_then(Value::as_array) {
        for p in params {
            if let (Some(n), Some(v)) = (
                p.get("name").and_then(Value::as_str),
                p.get("default").and_then(Value::as_f64),
            ) {
                vars.insert(n.to_lowercase(), v);
            }
        }
    }
    if let Some(inst_params) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in inst_params {
            if let Some(n) = v.as_f64() {
                vars.insert(k.to_lowercase(), n);
            }
        }
    }

    // Collect string material overrides from element & family parameters
    let mut mat_params: HashMap<String, String> = HashMap::new();
    if let Some(params) = fdef.get("parameters").and_then(Value::as_array) {
        for p in params {
            if let (Some(n), Some(s)) = (
                p.get("name").and_then(Value::as_str),
                p.get("default").and_then(Value::as_str),
            ) {
                if !s.trim().is_empty() {
                    mat_params.insert(n.to_lowercase(), s.trim().to_string());
                }
            }
        }
    }
    if let Some(inst_params) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in inst_params {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                mat_params.insert(k.to_lowercase(), s.to_string());
            }
        }
    }

    if let Some(forms) = fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
    {
        for form in forms {
            if form.get("is_void").and_then(Value::as_bool) == Some(true)
                || form
                    .get("role")
                    .and_then(Value::as_str)
                    .is_some_and(|r| r.eq_ignore_ascii_case("void"))
            {
                continue;
            }
            if !eval_visible_cond(form.get("visible"), &vars) {
                continue;
            }
            if let Some(mp) = form
                .get("material_param")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(resolved) = mat_params.get(&mp.to_lowercase()) {
                    out.insert(resolved.clone());
                    continue;
                }
            }
            if let Some(m) = form
                .get("material")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.insert(m.to_string());
            }
        }
    }

    if let Some(nested) = fdef.get("nested_instances").and_then(Value::as_array) {
        for child in nested {
            if !eval_visible_cond(child.get("visible"), &vars) {
                continue;
            }
            if let Some(child_ref) = child.get("family_ref").and_then(Value::as_str) {
                if let Some(child_def) = v03_ctx.family_defs.get(&child_ref.to_lowercase()).copied()
                {
                    for m in collect_family_materials(child, child_def, v03_ctx, depth + 1) {
                        out.insert(m);
                    }
                }
            }
        }
    }

    if out.is_empty() {
        if let Some(m) = el
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.insert(m.to_string());
        }
    }

    out.into_iter().collect()
}

fn revit_has_body(rel: &RevitElementSnapshot) -> bool {
    if rel.has_geometry {
        return true;
    }
    rel.vertices.len() >= 9 && rel.indices.len() >= 3
}

fn revit_project_bbox(rel: &RevitElementSnapshot, frame: &CoordFrame) -> Option<[f64; 6]> {
    if rel.vertices.len() < 9 {
        return None;
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut count = 0usize;
    for &[x, y, z] in rel.vertices.as_chunks::<3>().0 {
        let p = frame.revit_internal_to_project([x, y, z]);
        if !p.iter().all(|v| v.is_finite()) {
            continue;
        }
        count += 1;
        for k in 0..3 {
            mn[k] = mn[k].min(p[k]);
            mx[k] = mx[k].max(p[k]);
        }
    }
    if count == 0 {
        return None;
    }
    Some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

fn resolve_revit_volume(rel: &RevitElementSnapshot) -> Option<f64> {
    if let Some(v) = rel.solid_volume_mm3 {
        if v.is_finite() && v > 1.0 {
            return Some(v);
        }
    }
    if let Some(v) = rel.computed_volume_mm3 {
        if v.is_finite() && v > 1.0 {
            return Some(v);
        }
    }
    // Fallback to closed mesh divergence volume from vertices/indices
    if rel.vertices.len() >= 9 && rel.indices.len() >= 3 {
        let verts: Vec<[f64; 3]> = rel.vertices.as_chunks::<3>().0.to_vec();
        let tris: Vec<[u32; 3]> = rel.indices.as_chunks::<3>().0.to_vec();
        let raw = (verts, tris);
        if mesh_is_closed(&raw) {
            let vol = mesh_signed_volume(&raw).abs();
            if vol > 1.0 {
                return Some(vol);
            }
        }
    }
    None
}

fn mesh_bbox(mesh: &RawMesh) -> Option<[f64; 6]> {
    if mesh.0.is_empty() {
        return None;
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for &p in &mesh.0 {
        if !p.iter().all(|v| v.is_finite()) {
            continue;
        }
        any = true;
        for k in 0..3 {
            mn[k] = mn[k].min(p[k]);
            mx[k] = mx[k].max(p[k]);
        }
    }
    any.then_some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

fn parts_bbox(parts: &[RawMesh]) -> Option<[f64; 6]> {
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for m in parts {
        if let Some(bb) = mesh_bbox(m) {
            any = true;
            for k in 0..3 {
                mn[k] = mn[k].min(bb[k]);
                mx[k] = mx[k].max(bb[k + 3]);
            }
        }
    }
    any.then_some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

fn bboxes_overlap(a: [f64; 6], b: [f64; 6]) -> bool {
    a[0] < b[3] - 1e-3
        && b[0] < a[3] - 1e-3
        && a[1] < b[4] - 1e-3
        && b[1] < a[4] - 1e-3
        && a[2] < b[5] - 1e-3
        && b[2] < a[5] - 1e-3
}

/// Computes `(sum_volume_mm3, union_volume_mm3)` from closed mesh parts.
/// When parts have overlapping AABBs (e.g. crossing mullions or overlapping family bodies
/// that Revit joined via `GeomCombination`/`JoinGeometry`), also computes the exact disjoint union
/// volume via sequential `bimmux_geom::subtract_mesh`.
fn compute_expected_volumes(
    parts: &[RawMesh],
    override_volume_mm3: Option<f64>,
) -> (Option<f64>, Option<f64>) {
    if let Some(v) = override_volume_mm3 {
        if v.is_finite() && v > 1.0 {
            return (Some(v), Some(v));
        }
    }
    if parts.is_empty() {
        return (None, None);
    }

    let mut sum_vol = 0.0;
    let mut part_bboxes: Vec<Option<[f64; 6]>> = Vec::with_capacity(parts.len());
    for m in parts {
        if !mesh_is_closed(m) {
            return (None, None);
        }
        let v = mesh_signed_volume(m).abs();
        sum_vol += v;
        part_bboxes.push(mesh_bbox(m));
    }
    if sum_vol <= 1.0 {
        return (None, None);
    }

    // Fast path: check if any two parts overlap
    let mut any_overlap = false;
    'outer: for i in 0..parts.len() {
        let Some(bi) = part_bboxes[i] else { continue };
        for bj in part_bboxes.iter().take(i).flatten() {
            if bboxes_overlap(bi, *bj) {
                any_overlap = true;
                break 'outer;
            }
        }
    }
    if !any_overlap || parts.len() > 64 {
        return (Some(sum_vol), Some(sum_vol));
    }

    // Exact inclusion-exclusion union volume: Vol(A0) + Vol(A1 \ A0) + ...
    let mut union_vol = 0.0;
    for i in 0..parts.len() {
        let Some(bi) = part_bboxes[i] else { continue };
        let mut current = parts[i].clone();
        let mut alive = true;
        for j in 0..i {
            let Some(bj) = part_bboxes[j] else { continue };
            if !bboxes_overlap(bi, bj) {
                continue;
            }
            match subtract_mesh(&current, &parts[j]) {
                Some(rem) if !rem.0.is_empty() && !rem.1.is_empty() => {
                    current = rem;
                }
                _ => {
                    alive = false;
                    break;
                }
            }
        }
        if alive && mesh_is_closed(&current) {
            union_vol += mesh_signed_volume(&current).abs();
        }
    }

    if union_vol > 1.0 && union_vol <= sum_vol * 1.001 {
        (Some(sum_vol), Some(union_vol))
    } else {
        (Some(sum_vol), Some(sum_vol))
    }
}

fn max_bbox_diff_mm(a: [f64; 6], b: [f64; 6]) -> f64 {
    (0..6)
        .map(|k| (a[k] - b[k]).abs())
        .fold(0.0f64, f64::max)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round_bbox(b: [f64; 6]) -> [f64; 6] {
    [
        round3(b[0]),
        round3(b[1]),
        round3(b[2]),
        round3(b[3]),
        round3(b[4]),
        round3(b[5]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_mesh_to_revit_element(
        sync_key: &str,
        element_id: i64,
        kind: &str,
        mesh: &RawMesh,
        shift_internal: [f64; 3],
        materials: &[&str],
    ) -> RevitElementSnapshot {
        let mut vertices = Vec::with_capacity(mesh.0.len() * 3);
        for &[x, y, z] in &mesh.0 {
            vertices.push(x + shift_internal[0]);
            vertices.push(y + shift_internal[1]);
            vertices.push(z + shift_internal[2]);
        }
        let mut indices = Vec::with_capacity(mesh.1.len() * 3);
        for &[a, b, c] in &mesh.1 {
            indices.push(a);
            indices.push(b);
            indices.push(c);
        }
        let vol = mesh_signed_volume(mesh).abs();
        RevitElementSnapshot {
            sync_key: sync_key.to_string(),
            element_id,
            kind: kind.to_string(),
            has_geometry: true,
            solid_volume_mm3: Some(vol),
            materials: materials.iter().map(|s| s.to_string()).collect(),
            vertices,
            indices,
            ..Default::default()
        }
    }

    #[test]
    fn arc141_matching_walls_with_joins_and_hosted_opening_pass() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "coord_system": { "origin": "project_base" },
            "system_types": [
                { "kind": "wall", "name": "Wall200", "layers": [{ "thickness_mm": 200.0, "material": "Concrete" }] }
            ],
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "grid/A", "kind": "grid", "name": "A", "curve": { "type": "line", "start": [0,0,0], "end": [0,5000,0] } },
                { "sync_key": "room/R1", "kind": "room", "name": "Office", "level": "L1", "location": [1000,1000,0] },
                {
                    "sync_key": "wall/W1", "kind": "wall", "level": "L1", "type_name": "Wall200",
                    "height": 3000.0, "join_ends": true,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "wall/W2", "kind": "wall", "level": "L1", "type_name": "Wall200",
                    "height": 3000.0, "join_ends": true,
                    "curve": { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 4000.0, 0.0] }
                },
                {
                    "sync_key": "opening/O1", "kind": "opening", "host_sync_key": "wall/W1",
                    "location": [3000.0, 0.0, 0.0], "width": 1000.0, "height": 2100.0, "sill_height": 0.0
                }
            ]
        });

        // Build exact joined+cut meshes using bimmux-geom as ground truth for Revit snapshot
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);
        let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
        let m1 = build_plain_wall_meshes("wall/w1", &ctx.host_walls["wall/w1"], &ctx);
        let m2 = build_plain_wall_meshes("wall/w2", &ctx.host_walls["wall/w2"], &ctx);

        // Merge m1 parts into one snapshot element
        let mut verts1 = Vec::new();
        let mut idx1 = Vec::new();
        let mut vol1 = 0.0;
        for m in &m1 {
            let base = (verts1.len() / 3) as u32;
            for &[x, y, z] in &m.0 {
                verts1.extend_from_slice(&[x, y, z]);
            }
            for &[a, b, c] in &m.1 {
                idx1.extend_from_slice(&[base + a, base + b, base + c]);
            }
            vol1 += mesh_signed_volume(m).abs();
        }
        let mut r1 = RevitElementSnapshot {
            sync_key: "wall/W1".to_string(),
            element_id: 101,
            kind: "wall".to_string(),
            has_geometry: true,
            solid_volume_mm3: Some(vol1),
            materials: vec!["Concrete".to_string()],
            vertices: verts1,
            indices: idx1,
            ..Default::default()
        };
        let r2 = raw_mesh_to_revit_element("wall/W2", 102, "wall", &m2[0], [0.0; 3], &["Concrete"]);
        r1.element_id = 101;

        let snap = RevitVerifySnapshot {
            document: "TestModel".to_string(),
            elements: vec![r1, r2],
            ..Default::default()
        };

        let report = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(report.passed, "report={:?}", report);
        assert_eq!(report.summary.matched_ok, 2);
        assert_eq!(report.summary.differing, 0);
        assert_eq!(report.summary.missing_in_revit, 0);
        // level, grid, room, opening are skipped and NEVER counted as matched_ok
        assert_eq!(report.summary.skipped, 4);
    }

    #[test]
    fn arc141_detects_bbox_shift_volume_loss_material_mismatch_missing_and_no_body() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/shifted", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                    "material": "Brick",
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "wall/no_body", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
                },
                {
                    "sync_key": "wall/missing", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [4000.0, 4000.0, 0.0] }
                }
            ]
        });

        // Shifted by 50 mm in Z, half volume, wrong material
        let wrong_mesh = axis_box([0.0, -100.0, 50.0], [4000.0, 100.0, 3050.0]);
        let mut r_shifted = raw_mesh_to_revit_element(
            "wall/shifted",
            201,
            "wall",
            &wrong_mesh,
            [0.0; 3],
            &["Concrete"],
        );
        r_shifted.solid_volume_mm3 = Some(r_shifted.solid_volume_mm3.unwrap() * 0.5);

        let r_empty = RevitElementSnapshot {
            sync_key: "wall/no_body".to_string(),
            element_id: 202,
            kind: "wall".to_string(),
            has_geometry: false,
            ..Default::default()
        };

        let snap = RevitVerifySnapshot {
            document: "BrokenModel".to_string(),
            elements: vec![r_shifted, r_empty],
            ..Default::default()
        };

        let report = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(!report.passed);
        assert_eq!(report.summary.matched_ok, 0);
        assert_eq!(report.summary.missing_in_revit, 1);
        assert_eq!(report.missing_in_revit[0].sync_key, "wall/missing");
        assert_eq!(report.summary.no_body, 1);
        assert_eq!(report.summary.differing, 2);

        let d_shifted = report
            .differing
            .iter()
            .find(|d| d.sync_key == "wall/shifted")
            .unwrap();
        assert_eq!(d_shifted.revit_id, 201);
        assert!(d_shifted.reasons.contains(&"bbox".to_string()));
        assert!(d_shifted.reasons.contains(&"volume".to_string()));
        assert!(d_shifted.reasons.contains(&"materials".to_string()));
        assert!((d_shifted.bbox_diff_mm.unwrap() - 50.0).abs() < 1e-2);
        assert_eq!(d_shifted.missing_materials, vec!["Brick".to_string()]);

        let d_empty = report
            .differing
            .iter()
            .find(|d| d.sync_key == "wall/no_body")
            .unwrap();
        assert_eq!(d_empty.revit_id, 202);
        assert_eq!(d_empty.reasons, vec!["no_body".to_string()]);
    }

    #[test]
    fn arc141_shifted_project_base_point_handles_both_project_base_and_internal_origins() {
        let pbp = BasePointMm {
            x_mm: 1000.0,
            y_mm: 2000.0,
            z_mm: 500.0,
            angle_deg: 0.0,
        };
        let box_proj = axis_box([0.0, -100.0, 0.0], [3000.0, 100.0, 3000.0]);

        // Case 1: origin = project_base -> Revit places it at internal = project + PBP
        let ir_pbp = json!({
            "schema_version": "0.3",
            "units": "mm",
            "coord_system": { "origin": "project_base" },
            "elements": [{
                "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
            }]
        });
        let snap_pbp = RevitVerifySnapshot {
            document: "ShiftedPbp".to_string(),
            project_base_point: Some(pbp.clone()),
            elements: vec![raw_mesh_to_revit_element(
                "wall/W1",
                301,
                "wall",
                &box_proj,
                [1000.0, 2000.0, 500.0],
                &[],
            )],
            ..Default::default()
        };
        let rep1 = verify_ir_against_revit(&ir_pbp, &snap_pbp, &VerifyOptions::default());
        assert!(rep1.passed, "project_base should pass: {:?}", rep1);
        assert_eq!(rep1.project_base_point_mm, [1000.0, 2000.0, 500.0]);

        // Case 2: origin = internal -> IR coords ARE internal coords [1000..4000, 2000, 500..3500]
        let ir_internal = json!({
            "schema_version": "0.3",
            "units": "mm",
            "coord_system": { "origin": "internal" },
            "elements": [{
                "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                "curve": { "type": "line", "start": [1000.0, 2000.0, 500.0], "end": [4000.0, 2000.0, 500.0] }
            }]
        });
        let rep2 = verify_ir_against_revit(&ir_internal, &snap_pbp, &VerifyOptions::default());
        assert!(rep2.passed, "internal origin should pass: {:?}", rep2);

        // Case 3: origin = internal, but IR wrote Z=0 instead of Z=500 -> 500 mm Z mismatch detected!
        let ir_wrong_z = json!({
            "schema_version": "0.3",
            "units": "mm",
            "coord_system": { "origin": "internal" },
            "elements": [{
                "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                "curve": { "type": "line", "start": [1000.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
            }]
        });
        let rep3 = verify_ir_against_revit(&ir_wrong_z, &snap_pbp, &VerifyOptions::default());
        assert!(!rep3.passed);
        assert!((rep3.differing[0].bbox_diff_mm.unwrap() - 500.0).abs() < 1e-2);
    }

    #[test]
    fn arc141_joined_overlapping_bodies_accept_either_sum_or_union_volume() {
        // Two overlapping extrusions inside one parametric family:
        // Box A: [0..1000, 0..200, 0..200] -> vol = 40,000,000 mm^3
        // Box B: [500..1500, 0..200, 0..200] -> vol = 40,000,000 mm^3
        // Overlap: [500..1000, 0..200, 0..200] -> vol = 20,000,000 mm^3
        // Sum = 80,000,000 mm^3; Union = 60,000,000 mm^3
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "fam/overlap",
                "name": "OverlapFam",
                "category": "OST_GenericModel",
                "parametric": {
                    "forms": [
                        { "kind": "box_extrusion", "x_min": "0", "x_max": "1000", "y_min": "0", "y_max": "200", "z_min": "0", "z_max": "200", "material": "Steel" },
                        { "kind": "box_extrusion", "x_min": "500", "x_max": "1500", "y_min": "0", "y_max": "200", "z_min": "0", "z_max": "200", "material": "Steel" }
                    ]
                }
            }],
            "elements": [{
                "sync_key": "inst/1",
                "kind": "family_instance",
                "family_ref": "fam/overlap",
                "location": [0.0, 0.0, 0.0]
            }]
        });

        let union_box = axis_box([0.0, 0.0, 0.0], [1500.0, 200.0, 200.0]);
        // Revit returns union volume (60e6) -> PASS
        let r_union =
            raw_mesh_to_revit_element("inst/1", 401, "family_instance", &union_box, [0.0; 3], &["Steel"]);
        let snap_union = RevitVerifySnapshot {
            document: "UnionDoc".to_string(),
            elements: vec![r_union.clone()],
            ..Default::default()
        };
        let rep_union = verify_ir_against_revit(&ir, &snap_union, &VerifyOptions::default());
        assert!(rep_union.passed, "union volume should pass: {:?}", rep_union);

        // Revit returns sum volume (80e6) -> ALSO PASS
        let mut r_sum = r_union;
        r_sum.solid_volume_mm3 = Some(80_000_000.0);
        let snap_sum = RevitVerifySnapshot {
            document: "SumDoc".to_string(),
            elements: vec![r_sum],
            ..Default::default()
        };
        let rep_sum = verify_ir_against_revit(&ir, &snap_sum, &VerifyOptions::default());
        assert!(rep_sum.passed, "sum volume should pass: {:?}", rep_sum);
    }

    #[test]
    fn arc141_library_families_are_skipped_never_matched_but_checked_for_presence() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "fam/lib_door",
                "name": "LibDoor",
                "category": "OST_Doors",
                "resolve": { "target_family": "M_Single-Flush" }
            }],
            "elements": [
                { "sync_key": "door/present", "kind": "family_instance", "family_ref": "fam/lib_door", "location": [0,0,0] },
                { "sync_key": "door/missing", "kind": "family_instance", "family_ref": "fam/lib_door", "location": [2000,0,0] },
                { "sync_key": "furn/no_ref", "kind": "family_instance", "family_name": "Desk", "type_name": "1500mm", "location": [3000,0,0] }
            ]
        });

        let dummy_box = axis_box([0.0, 0.0, 0.0], [900.0, 100.0, 2100.0]);
        let snap = RevitVerifySnapshot {
            document: "LibDoc".to_string(),
            elements: vec![
                raw_mesh_to_revit_element("door/present", 501, "door", &dummy_box, [0.0; 3], &[]),
                raw_mesh_to_revit_element("furn/no_ref", 502, "family_instance", &dummy_box, [0.0; 3], &[]),
            ],
            ..Default::default()
        };

        let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(!rep.passed);
        assert_eq!(rep.summary.matched_ok, 0); // library families NEVER counted as matched!
        assert_eq!(rep.summary.skipped, 2);
        assert_eq!(rep.summary.missing_in_revit, 1);
        assert_eq!(rep.missing_in_revit[0].sync_key, "door/missing");
    }

    #[test]
    fn arc141_curtain_wall_with_panels_mullions_and_door_cell_passes() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "system_types": [
                { "kind": "mullion", "name": "M50x100", "width_mm": 50.0, "depth_mm": 100.0, "material": "Aluminum" },
                { "kind": "curtain_panel", "name": "Glazing24", "thickness_mm": 24.0, "material": "Glass" },
                {
                    "kind": "wall",
                    "name": "Storefront",
                    "curtain": {
                        "panel": "Glazing24",
                        "mullions": {
                            "left": "M50x100", "right": "M50x100", "bottom": "M50x100",
                            "top": "M50x100", "vertical": "M50x100", "horizontal": "M50x100"
                        }
                    }
                }
            ],
            "elements": [
                {
                    "sync_key": "cw/1",
                    "kind": "wall",
                    "type_name": "Storefront",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                    "curtain": {
                        "columns": [1000.0, 1000.0],
                        "rows": [2200.0, 800.0],
                        "remove_mullions": [{ "column": 0, "row": 0, "side": "bottom" }]
                    }
                },
                {
                    "sync_key": "cw/door1",
                    "kind": "family_instance",
                    "family_name": "CurtainDoor",
                    "type_name": "1000x2200",
                    "host_sync_key": "cw/1",
                    "cell": { "column": 0, "row": 0 }
                }
            ]
        });

        let lvl_z = HashMap::new();
        let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
        let hw = &ctx.host_walls["cw/1"];
        let cparts = curtain_parts(&ir["elements"][0], &ctx.curtain, 1.0).unwrap();
        let mut verts = Vec::new();
        let mut indices = Vec::new();
        let mut vol = 0.0;
        for part in cparts {
            let m = part.mesh(hw.p0, hw.dir_xy);
            let base = (verts.len() / 3) as u32;
            for &[x, y, z] in &m.0 {
                verts.extend_from_slice(&[x, y, z]);
            }
            for &[a, b, c] in &m.1 {
                indices.extend_from_slice(&[base + a, base + b, base + c]);
            }
            vol += mesh_signed_volume(&m).abs();
        }
        let cw_snap = RevitElementSnapshot {
            sync_key: "cw/1".to_string(),
            element_id: 601,
            kind: "wall".to_string(),
            has_geometry: true,
            is_curtain_wall: true,
            solid_volume_mm3: Some(vol),
            materials: vec!["Aluminum".to_string(), "Glass".to_string()],
            vertices: verts,
            indices,
            ..Default::default()
        };
        let door_box = axis_box([0.0, -50.0, 0.0], [1000.0, 50.0, 2200.0]);
        let door_snap =
            raw_mesh_to_revit_element("cw/door1", 602, "door", &door_box, [0.0; 3], &[]);

        let snap = RevitVerifySnapshot {
            document: "CurtainDoc".to_string(),
            elements: vec![cw_snap, door_snap],
            ..Default::default()
        };

        let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(rep.passed, "curtain wall verify should pass: {:?}", rep);
        assert_eq!(rep.summary.matched_ok, 1); // cw/1 matched
        assert_eq!(rep.summary.skipped, 1); // cw/door1 is library family without family_ref
    }

    #[test]
    fn arc141_custom_tolerances_and_opening_only_family_and_cli_args() {
        use crate::cli_args::{Cli, Commands};
        use clap::Parser;

        let parsed = Cli::try_parse_from([
            "bimmux",
            "verify",
            "model.ir.json",
            "--bbox-tol-mm",
            "2.5",
            "--volume-tol-pct",
            "1.5",
            "--no-materials",
        ])
        .unwrap();
        match parsed.command {
            Commands::Verify(v) => {
                assert_eq!(v.bbox_tol_mm, 2.5);
                assert_eq!(v.volume_tol_pct, 1.5);
                assert!(v.no_materials);
            }
            _ => panic!("expected Verify"),
        }

        // Opening-only family (plain wall opening window with empty forms) should be skipped, not no_body
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "fam/plain_opening",
                "name": "PlainOpening",
                "category": "OST_Windows",
                "parametric": {
                    "forms": [],
                    "opening_cut": { "width": "1000", "height": "2000" }
                }
            }],
            "elements": [
                {
                    "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "win/open1", "kind": "family_instance", "family_ref": "fam/plain_opening",
                    "host_sync_key": "wall/W1", "location": [1500.0, 0.0, 0.0]
                }
            ]
        });

        let lvl_z = HashMap::new();
        let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
        let w_meshes = build_plain_wall_meshes("wall/w1", &ctx.host_walls["wall/w1"], &ctx);
        // Slightly off by 1.5 mm -> fails default 1.0 mm tol, passes 2.5 mm tol
        let mut verts = Vec::new();
        let mut idx = Vec::new();
        let mut vol = 0.0;
        for m in &w_meshes {
            let base = (verts.len() / 3) as u32;
            for &[x, y, z] in &m.0 {
                verts.extend_from_slice(&[x + 1.5, y, z]);
            }
            for &[a, b, c] in &m.1 {
                idx.extend_from_slice(&[base + a, base + b, base + c]);
            }
            vol += mesh_signed_volume(m).abs();
        }
        let snap = RevitVerifySnapshot {
            document: "TolDoc".to_string(),
            elements: vec![
                RevitElementSnapshot {
                    sync_key: "wall/W1".to_string(),
                    element_id: 701,
                    kind: "wall".to_string(),
                    has_geometry: true,
                    solid_volume_mm3: Some(vol),
                    vertices: verts,
                    indices: idx,
                    ..Default::default()
                },
                RevitElementSnapshot {
                    sync_key: "win/open1".to_string(),
                    element_id: 702,
                    kind: "window".to_string(),
                    has_geometry: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let strict_rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(!strict_rep.passed);
        assert_eq!(strict_rep.summary.skipped, 1);
        assert_eq!(strict_rep.skipped[0].reason, "opening_only_family");

        let loose_rep = verify_ir_against_revit(
            &ir,
            &snap,
            &VerifyOptions {
                bbox_tol_mm: 2.5,
                volume_tol_pct: 1.5,
                check_materials: false,
            },
        );
        assert!(loose_rep.passed, "loose_rep={:?}", loose_rep);
        assert_eq!(loose_rep.summary.matched_ok, 1);
        assert_eq!(loose_rep.summary.skipped, 1);
    }
}
