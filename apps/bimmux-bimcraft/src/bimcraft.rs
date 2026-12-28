use crate::curtain::{grid_plane_offset, middle_offset, CellFamilies, CurtainPlan, CurtainTypes};
use crate::verify::{verify_ir_against_bimcraft, VerifyOptions};
use crate::{BimcraftAction, BimcraftArgs};
use bimmux_ir::errors::{CliError, EXIT_INTERNAL, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use bimmux_workspace::family_map::{
    apply_family_map_to_ir, resolve_family_map_cascade, FamilyMapFile, LegacyFamilyMapRule,
    ResolvedFamilyMap,
};
use bimmux_ir::ir::{load_ir, serialize_ndjson, validate_and_enrich_ir};
use bimmux_ir::csv::parse_csv_row;
use bimmux_ir::expr::eval_arith;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;

fn err_internal(code: &str, msg: impl Into<String>, hint: &str, ctx: Option<Value>) -> CliError {
    let e = CliError::new(EXIT_INTERNAL, code, msg).with_hint(hint);
    match ctx {
        Some(c) => e.with_context(c),
        None => e,
    }
}

pub fn run_bimcraft(args: &BimcraftArgs, json_mode: bool) -> Result<u8, CliError> {
    match &args.action {
        BimcraftAction::Read {
            file,
            maps,
            no_auto_map,
            origin,
            only_ids,
            ndjson,
            include_unused_families,
            out,
            verify,
            verify_glb,
            verify_bbox_tol_mm,
            verify_vol_tol_pct,
            bimcraft_cli,
        } => {
            let resolved_map =
                resolve_family_map_cascade(maps, file.parent(), *no_auto_map)?;
            let map_opt = if resolved_map.is_empty() {
                None
            } else {
                Some(&resolved_map)
            };
            let id_filter = parse_id_filter(only_ids.as_deref());
            let mut ir = convert_bimc_file(
                file,
                map_opt,
                origin,
                id_filter.as_ref(),
                *include_unused_families,
            )?;
            validate_and_enrich_ir(&mut ir)?;

            let do_verify = *verify || verify_glb.is_some();
            let verify_report = if do_verify {
                let origin_shift = if origin.eq_ignore_ascii_case("project_base") {
                    ir.get("extensions")
                        .and_then(|x| x.get("bimcraft_coordinates"))
                        .and_then(|c| c.get("base"))
                        .and_then(Value::as_array)
                        .and_then(|a| {
                            if a.len() == 3 {
                                Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
                            } else {
                                None
                            }
                        })
                        .unwrap_or([0.0, 0.0, 0.0])
                } else {
                    [0.0, 0.0, 0.0]
                };
                let vopts = VerifyOptions {
                    glb_path: verify_glb.clone(),
                    bimcraft_cli: bimcraft_cli.clone(),
                    bbox_tol_mm: *verify_bbox_tol_mm,
                    vol_tol_pct: *verify_vol_tol_pct,
                    only_ids: id_filter.clone(),
                    origin_shift,
                };
                Some(verify_ir_against_bimcraft(file, &ir, &vopts))
            } else {
                None
            };

            let exit_code = match &verify_report {
                Some(rep) if !rep.passed => EXIT_VALIDATION_OR_DIFF,
                _ => EXIT_OK,
            };

            if let Some(out_path) = out {
                let rendered = if *ndjson {
                    serialize_ndjson(&ir).map_err(|e| {
                        err_internal("NDJSON_SERIALIZE_ERROR", e, "Retry without --ndjson.", None)
                    })?
                } else {
                    serde_json::to_string_pretty(&ir).map_err(|e| {
                        err_internal(
                            "JSON_SERIALIZE_ERROR",
                            format!("Failed serializing IR v0.3 JSON: {}", e),
                            "Check input .bimc for non-finite coordinates.",
                            None,
                        )
                    })?
                };
                if let Some(parent) = out_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = fs::create_dir_all(parent);
                    }
                }
                fs::write(out_path, rendered.as_bytes()).map_err(|e| {
                    err_internal(
                        "WRITE_FAILED",
                        format!("Failed writing '{}': {}", out_path.display(), e),
                        "Verify output path permissions.",
                        Some(json!({ "path": out_path.display().to_string() })),
                    )
                })?;

                let el_count = ir
                    .get("elements")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let fam_count = ir
                    .get("family_definitions")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let sys_count = ir
                    .get("system_types")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let warn_diags: Vec<&Value> = ir
                    .get("diagnostics")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter(|d| d.get("level").and_then(Value::as_str) == Some("warn"))
                            .collect()
                    })
                    .unwrap_or_default();
                if json_mode {
                    let mut summary = Map::new();
                    let ok = verify_report.as_ref().is_none_or(|r| r.passed);
                    summary.insert("ok".to_string(), json!(ok));
                    summary.insert("out".to_string(), json!(out_path.display().to_string()));
                    summary.insert("schema_version".to_string(), json!("0.3"));
                    summary.insert("elements".to_string(), json!(el_count));
                    summary.insert("family_definitions".to_string(), json!(fam_count));
                    summary.insert("system_types".to_string(), json!(sys_count));
                    summary.insert("warning_count".to_string(), json!(warn_diags.len()));
                    if !warn_diags.is_empty() {
                        summary.insert(
                            "warnings".to_string(),
                            Value::Array(warn_diags.iter().map(|d| (*d).clone()).collect()),
                        );
                    }
                    if let Some(ref rep) = verify_report {
                        summary.insert(
                            "verify".to_string(),
                            serde_json::to_value(rep).unwrap_or(Value::Null),
                        );
                    }
                    println!("{}", serde_json::to_string(&Value::Object(summary)).unwrap());
                } else {
                    println!(
                        "Wrote IR v0.3 -> {} ({} elements, {} family definitions, {} system types, {} warnings)",
                        out_path.display(),
                        el_count,
                        fam_count,
                        sys_count,
                        warn_diags.len()
                    );
                    for w in &warn_diags {
                        let code = w.get("code").and_then(Value::as_str).unwrap_or("WARN");
                        let msg = w.get("message").and_then(Value::as_str).unwrap_or("");
                        eprintln!("warn [{}]: {}", code, msg);
                    }
                    if let Some(ref rep) = verify_report {
                        rep.print_human();
                    }
                }
            } else if let Some(ref rep) = verify_report {
                if json_mode {
                    println!(
                        "{}",
                        serde_json::to_string(&json!({
                            "ok": rep.passed,
                            "verify": rep,
                        }))
                        .unwrap()
                    );
                } else {
                    rep.print_human();
                }
            } else {
                let rendered = if *ndjson {
                    serialize_ndjson(&ir).map_err(|e| {
                        err_internal("NDJSON_SERIALIZE_ERROR", e, "Retry without --ndjson.", None)
                    })?
                } else {
                    serde_json::to_string_pretty(&ir).map_err(|e| {
                        err_internal(
                            "JSON_SERIALIZE_ERROR",
                            format!("Failed serializing IR v0.3 JSON: {}", e),
                            "Check input .bimc for non-finite coordinates.",
                            None,
                        )
                    })?
                };
                println!("{}", rendered);
            }

            Ok(exit_code)
        }
        BimcraftAction::InitMap {
            csv,
            out,
            revit_ver,
            library_root,
        } => run_init_map(csv, out, revit_ver, library_root.as_deref(), json_mode),
        BimcraftAction::Write {
            out,
            input,
            base,
            plain_json,
            name,
            no_annotations,
        } => run_bimcraft_write(
            out,
            input.as_deref(),
            base.as_deref(),
            *plain_json,
            name.as_deref(),
            *no_annotations,
            json_mode,
        ),
    }
}

fn parse_id_filter(raw: Option<&str>) -> Option<HashSet<String>> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    let set: HashSet<String> = text
        .split([',', ';', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if set.is_empty() {
        None
    } else {
        Some(set)
    }
}

/// Unpack a BIMCraft `.bimc` (ZIP container with `project.json` OR plain UTF-8 JSON) to parsed JSON.
pub fn read_bimc_json(path: &Path) -> Result<Value, CliError> {
    let bytes = fs::read(path).map_err(|e| {
        err_internal(
            "BIMC_READ_FAILED",
            format!("Failed reading BIMCraft file '{}': {}", path.display(), e),
            "Check that the .bimc path exists and is readable.",
            Some(json!({ "path": path.display().to_string() })),
        )
    })?;

    let json_text = if bytes.len() >= 4 && &bytes[0..4] == b"PK\x03\x04" {
        let cursor = std::io::Cursor::new(bytes);
        let mut archive = zip::ZipArchive::new(cursor).map_err(|e| {
            CliError::validation(
                "INVALID_BIMC_ZIP",
                format!("Failed opening .bimc ZIP archive '{}': {}", path.display(), e),
                "Ensure the file was saved cleanly by BIMCraft.",
                None,
            )
        })?;
        let mut entry = archive.by_name("project.json").map_err(|e| {
            CliError::validation(
                "MISSING_PROJECT_JSON",
                format!("ZIP '{}' does not contain project.json: {}", path.display(), e),
                "Pass a valid BIMCraft .bimc project file.",
                None,
            )
        })?;
        let mut s = String::new();
        entry.read_to_string(&mut s).map_err(|e| {
            CliError::validation(
                "BIMC_INFLATE_FAILED",
                format!("Failed inflating project.json from '{}': {}", path.display(), e),
                "Verify the .bimc file is not corrupted.",
                None,
            )
        })?;
        s
    } else {
        String::from_utf8(bytes).map_err(|e| {
            CliError::validation(
                "INVALID_BIMC_UTF8",
                format!("File '{}' is neither a ZIP .bimc nor UTF-8 JSON: {}", path.display(), e),
                "Pass a valid BIMCraft .bimc or .bimcraft file.",
                None,
            )
        })?
    };

    serde_json::from_str::<Value>(json_text.trim_start_matches('\u{feff}')).map_err(|e| {
        CliError::validation(
            "INVALID_BIMC_JSON",
            format!("Failed parsing BIMCraft project.json in '{}': {}", path.display(), e),
            "Verify the file is a valid BIMCraft project.",
            None,
        )
    })
}

struct LevelInfo {
    sync_key: String,
    name: String,
    elevation: f64,
}

struct WallInfo {
    sync_key: String,
    start: [f64; 2],
    end: [f64; 2],
    arc_deg: f64,
    /// Scale factor from BIMCraft location-line arc length to IR centreline arc length
    /// (1.0 for straight walls; `r_mid / r_loc` for shifted arc walls).
    loc_to_mid_ratio: f64,
    level_name: String,
    level_elev: f64,
    base_offset: f64,
}

struct FlightHostInfo {
    sync_key: String,
    level_name: String,
    level_elev: f64,
    flights: Vec<([f64; 3], [f64; 3], f64)>,
    left_rail_line: Vec<[f64; 3]>,
    right_rail_line: Vec<[f64; 3]>,
    stair_walk: Vec<([f64; 2], f64)>,
    stair_width: f64,
    stair_ground: Option<bimmux_geom::railings::HostStairGround>,
    stair_unsupported_reason: Option<String>,
}

fn bimc_pts2_to_curve_loop(
    raw: Option<&Value>,
    z: f64,
    origin_shift: [f64; 3],
) -> Vec<Value> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    if arr.is_empty() {
        return Vec::new();
    }
    // Already IR-style curve objects
    if arr[0].is_object() {
        let mut out = Vec::with_capacity(arr.len());
        for seg in arr {
            let mut s = seg.clone();
            if let Some(obj) = s.as_object_mut() {
                for key in ["start", "mid", "end"] {
                    if let Some(pt_val) = obj.get(key) {
                        if let Some(p2) = get_point2(Some(pt_val)) {
                            let pz = pt_val
                                .as_array()
                                .and_then(|a| a.get(2))
                                .and_then(Value::as_f64)
                                .unwrap_or(z);
                            obj.insert(
                                key.to_string(),
                                json!([
                                    p2[0] - origin_shift[0],
                                    p2[1] - origin_shift[1],
                                    pz - origin_shift[2]
                                ]),
                            );
                        }
                    }
                }
            }
            out.push(s);
        }
        return out;
    }
    let pts = extract_points2_mm(raw);
    if pts.len() < 3 {
        return Vec::new();
    }
    let mut loop_curves = Vec::with_capacity(pts.len());
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        loop_curves.push(json!({
            "type": "line",
            "start": [a[0] - origin_shift[0], a[1] - origin_shift[1], z - origin_shift[2]],
            "end": [b[0] - origin_shift[0], b[1] - origin_shift[1], z - origin_shift[2]]
        }));
    }
    loop_curves
}

#[allow(clippy::type_complexity)]
fn extract_bimc_stair_flights(
    el: &Value,
    levels_by_guid: &HashMap<String, LevelInfo>,
    guid_to_name: &HashMap<String, String>,
    stair_type_waist_mm: &HashMap<String, f64>,
    default_level_name: &str,
    default_level_elev: f64,
) -> (
    String,
    f64,
    f64,
    f64,
    Option<String>,
    f64,
    f64,
    u64,
    f64,
    f64,
    Vec<([f64; 3], [f64; 3], f64)>,
) {
    let defs = bimmux_ir::defaults::geometry_defaults();
    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
    let (lvl_name, lvl_elev) = levels_by_guid
        .get(lvl_guid)
        .map(|l| (l.name.clone(), l.elevation))
        .unwrap_or_else(|| (default_level_name.to_string(), default_level_elev));
    // BIMCraft stair offsets measure DOWN from their level (model.rs: stair_span = elev - offset);
    // IR and Revit offsets measure UP from their level (z = elev + offset).
    let raw_base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
    let raw_top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
    let base_offset = if raw_base_offset == 0.0 { 0.0 } else { -raw_base_offset };
    let top_offset = if raw_top_offset == 0.0 { 0.0 } else { -raw_top_offset };
    let z_base = lvl_elev + base_offset;
    let top_lvl_info = el
        .get("top_level")
        .and_then(Value::as_str)
        .and_then(|g| levels_by_guid.get(g));
    let height = top_lvl_info
        .map(|tl| (tl.elevation + top_offset) - z_base)
        .filter(|h| *h > 10.0)
        .or_else(|| el.get("height").and_then(Value::as_f64).filter(|h| *h > 10.0))
        .unwrap_or(defs.wall_default_height_mm);
    let width = el
        .get("width")
        .and_then(Value::as_f64)
        .filter(|w| *w > 10.0)
        .unwrap_or(defs.stair_width_mm);
    let tread_depth = el
        .get("tread_depth")
        .or_else(|| el.get("tread"))
        .and_then(Value::as_f64)
        .filter(|t| *t > 10.0)
        .unwrap_or(defs.stair_tread_depth_mm);
    let riser_count = el
        .get("riser_count")
        .or_else(|| el.get("risers").filter(|v| v.is_u64() || v.is_f64()))
        .and_then(Value::as_u64)
        .filter(|&n| n >= 1)
        .or_else(|| {
            el.get("riser")
                .and_then(Value::as_f64)
                .filter(|&r| r > 1.0)
                .map(|r| ((height / r) - 1e-9).ceil().clamp(1.0, 1e6) as u64)
        })
        .unwrap_or_else(|| (height / defs.stair_riser_height_mm).round().max(1.0) as u64);
    let type_waist_mm = el.get("type").and_then(Value::as_str).and_then(|tg| {
        stair_type_waist_mm
            .get(tg)
            .or_else(|| guid_to_name.get(tg).and_then(|tn| stair_type_waist_mm.get(tn)))
            .copied()
    });
    let waist = el
        .get("waist_thickness")
        .or_else(|| el.get("thickness"))
        .and_then(Value::as_f64)
        .filter(|t| *t > 10.0)
        .or(type_waist_mm)
        .unwrap_or(defs.stair_waist_mm);

    let mut flights = Vec::new();
    if let Some(runs) = el.get("runs").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        let mut weights = Vec::with_capacity(runs.len());
        for run in runs {
            let w = run
                .get("riser_count")
                .and_then(Value::as_f64)
                .filter(|&v| v > 0.0)
                .or_else(|| {
                    let s = get_point2(run.get("start"))?;
                    let e = get_point2(run.get("end"))?;
                    let l = (e[0] - s[0]).hypot(e[1] - s[1]);
                    (l > 1.0).then_some(l / tread_depth)
                })
                .unwrap_or(1.0);
            weights.push(w);
        }
        let wsum: f64 = weights.iter().sum::<f64>().max(1e-6);
        let mut cur_z = z_base;
        for (ri, run) in runs.iter().enumerate() {
            let z0 = run
                .get("base_elevation")
                .and_then(Value::as_f64)
                .unwrap_or(cur_z);
            let z1 = if ri + 1 == runs.len() {
                (z_base + height).max(z0 + 50.0)
            } else {
                z0 + height * (weights[ri] / wsum)
            };
            cur_z = z1;
            if let (Some(s), Some(e)) = (get_point2(run.get("start")), get_point2(run.get("end"))) {
                let rw = run
                    .get("width")
                    .and_then(Value::as_f64)
                    .filter(|w| *w > 10.0)
                    .unwrap_or(width);
                flights.push(([s[0], s[1], z0], [e[0], e[1], z1], rw));
            }
        }
    } else if let Some(s) = get_point2(el.get("start")) {
        let e = get_point2(el.get("end")).unwrap_or_else(|| {
            let ang_deg = el
                .get("angle_deg")
                .or_else(|| el.get("angle"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let len = el
                .get("length")
                .and_then(Value::as_f64)
                .filter(|l| *l > 10.0)
                .unwrap_or_else(|| riser_count.saturating_sub(1).max(1) as f64 * tread_depth);
            let (sa, ca) = ang_deg.to_radians().sin_cos();
            [s[0] + len * ca, s[1] + len * sa]
        });
        flights.push(([s[0], s[1], z_base], [e[0], e[1], z_base + height], width));
    }

    (
        lvl_name,
        lvl_elev,
        base_offset,
        top_offset,
        top_lvl_info.map(|tl| tl.name.clone()),
        height,
        width,
        riser_count,
        tread_depth,
        waist,
        flights,
    )
}


#[derive(Clone, Copy, Debug)]
struct WallTypeGeom {
    thickness_mm: f64,
    /// Core layer span `(c0, c1)` measured inward from the exterior face in mm
    /// (matches BIMCraft `walls::depth`: first `structure` layer start to last `structure` layer end,
    /// or `(0.0, thickness_mm)` when the wall type has no `structure` layer).
    core_span: (f64, f64),
}

/// How far to the left of its BIMCraft location line the middle of a plain wall lies (ARC-129).
/// Matches BIMCraft `crates/core/src/walls.rs::{depth, faces, centre}`.
/// Returns `None` when the location line cannot be resolved (unknown location name, unknown wall
/// thickness for a non-centre location, or a slanted non-centre wall).
fn plain_wall_middle_offset(el: &Value, geom: Option<WallTypeGeom>) -> Option<f64> {
    let loc = el
        .get("location")
        .and_then(Value::as_str)
        .unwrap_or("centre")
        .trim()
        .to_ascii_lowercase();
    if loc == "centre" || loc == "center" {
        return Some(0.0);
    }
    if el
        .get("slant")
        .and_then(Value::as_f64)
        .is_some_and(|s| s.is_finite() && s.abs() > 1e-4)
    {
        return None;
    }
    let g = geom.filter(|g| g.thickness_mm.is_finite() && g.thickness_mm > 0.0)?;
    let (c0, c1) = g.core_span;
    let ext = match loc.as_str() {
        "core-centre" | "core-center" => (c0 + c1) * 0.5,
        "exterior-finish" => 0.0,
        "interior-finish" => g.thickness_mm,
        "exterior-core" => c0,
        "interior-core" => c1,
        _ => return None,
    };
    Some(ext - g.thickness_mm * 0.5)
}

#[derive(Debug, Clone, Copy)]
struct Arc2d {
    center: [f64; 2],
    radius: f64,
    start_ang: f64,
    sweep: f64,
}

impl Arc2d {
    /// Build a circular arc from `start` to `end` turning `arc_deg` degrees counter-clockwise
    /// (BIMCraft convention: positive `arc_deg` bulges to the right of `start -> end`).
    fn from_start_end_turn(start: [f64; 2], end: [f64; 2], arc_deg: f64) -> Option<Self> {
        if !arc_deg.is_finite() || arc_deg.abs() <= 1e-4 || arc_deg.abs() >= 359.999 {
            return None;
        }
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        let chord = dx.hypot(dy);
        if chord < 1e-4 {
            return None;
        }
        let theta = arc_deg.to_radians();
        let half = theta * 0.5;
        let left = [-dy / chord, dx / chord];
        let d_left = if (half.abs() - std::f64::consts::FRAC_PI_2).abs() < 1e-9 {
            0.0
        } else {
            (chord * 0.5) / half.tan()
        };
        let center = [
            (start[0] + end[0]) * 0.5 + left[0] * d_left,
            (start[1] + end[1]) * 0.5 + left[1] * d_left,
        ];
        let radius = (start[0] - center[0]).hypot(start[1] - center[1]);
        if !radius.is_finite() || radius < 1e-3 {
            return None;
        }
        let start_ang = (start[1] - center[1]).atan2(start[0] - center[0]);
        Some(Self {
            center,
            radius,
            start_ang,
            sweep: theta,
        })
    }

    fn arc_length(&self) -> f64 {
        self.radius * self.sweep.abs()
    }

    fn point_at_t(&self, t: f64) -> [f64; 2] {
        let ang = self.start_ang + self.sweep * t;
        [
            self.center[0] + self.radius * ang.cos(),
            self.center[1] + self.radius * ang.sin(),
        ]
    }

    fn mid(&self) -> [f64; 2] {
        self.point_at_t(0.5)
    }

    fn point_and_tangent_at_offset(&self, offset: f64) -> ([f64; 2], [f64; 2]) {
        let len = self.arc_length().max(1e-6);
        let t = (offset / len).clamp(0.0, 1.0);
        let ang = self.start_ang + self.sweep * t;
        let pt = [
            self.center[0] + self.radius * ang.cos(),
            self.center[1] + self.radius * ang.sin(),
        ];
        let sign = self.sweep.signum();
        let tang = [-sign * ang.sin(), sign * ang.cos()];
        (pt, tang)
    }

    fn tessellate_segments(&self, max_step_deg: f64) -> Vec<([f64; 2], [f64; 2])> {
        let n = ((self.sweep.abs().to_degrees() / max_step_deg.max(1.0)).ceil() as usize)
            .clamp(4, 36);
        let mut out = Vec::with_capacity(n);
        let mut prev = self.point_at_t(0.0);
        for k in 1..=n {
            let cur = self.point_at_t(k as f64 / n as f64);
            out.push((prev, cur));
            prev = cur;
        }
        out
    }
}

fn wall_length(start: [f64; 2], end: [f64; 2], arc_deg: f64) -> f64 {
    Arc2d::from_start_end_turn(start, end, arc_deg)
        .map(|a| a.arc_length())
        .unwrap_or_else(|| (end[0] - start[0]).hypot(end[1] - start[1]))
}

/// The wall line moved `shift` mm to its left; an arc keeps its centre and turn.
fn offset_wall_line(start: [f64; 2], end: [f64; 2], arc_deg: f64, shift: f64) -> ([f64; 2], [f64; 2]) {
    let moved = |p: [f64; 2], t: [f64; 2]| [p[0] - t[1] * shift, p[1] + t[0] * shift];
    if let Some(arc) = Arc2d::from_start_end_turn(start, end, arc_deg) {
        let (_, t0) = arc.point_and_tangent_at_offset(0.0);
        let (_, t1) = arc.point_and_tangent_at_offset(arc.arc_length());
        return (moved(start, t0), moved(end, t1));
    }
    let len = (end[0] - start[0]).hypot(end[1] - start[1]).max(1e-6);
    let t = [(end[0] - start[0]) / len, (end[1] - start[1]) / len];
    (moved(start, t), moved(end, t))
}

/// Resolve an element's vertical height (mm) from `top_level` + `top_offset` or explicit `height`.
/// Returns `(height_mm, non_positive_raw)`:
/// - Any finite positive height passes through unchanged (no silent 100 mm floor).
/// - Omitted height falls back to `default_mm` without warning.
/// - Explicit zero/negative (or inverted `top_level`) height returns `Some(raw)` so callers warn.
fn resolve_bimc_height(
    el: &Value,
    base_z: f64,
    levels: &HashMap<String, LevelInfo>,
    default_mm: f64,
) -> (f64, Option<f64>) {
    let top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
    if let Some(tl) = el
        .get("top_level")
        .and_then(Value::as_str)
        .and_then(|g| levels.get(g))
    {
        let dh = (tl.elevation + top_offset) - base_z;
        if dh.is_finite() && dh > 0.0 {
            return (dh, None);
        }
        return (dh, Some(dh));
    }
    if let Some(h) = el.get("height").and_then(Value::as_f64) {
        if h.is_finite() && h > 0.0 {
            return (h, None);
        }
        return (h, Some(h));
    }
    (default_mm, None)
}

fn short_guid_slug(guid: &str, fallback_id: &str) -> String {
    let hex: String = guid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(12)
        .collect::<String>()
        .to_lowercase();
    if !hex.is_empty() {
        hex
    } else {
        fallback_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect()
    }
}

fn transliterate_cyrillic(c: char) -> Option<&'static str> {
    Some(match c {
        'А' => "A",
        'а' => "a",
        'Б' => "B",
        'б' => "b",
        'В' => "V",
        'в' => "v",
        'Г' => "G",
        'г' => "g",
        'Д' => "D",
        'д' => "d",
        'Е' => "E",
        'е' => "e",
        'Ё' => "Yo",
        'ё' => "yo",
        'Ж' => "Zh",
        'ж' => "zh",
        'З' => "Z",
        'з' => "z",
        'И' => "I",
        'и' => "i",
        'Й' => "Y",
        'й' => "y",
        'К' => "K",
        'к' => "k",
        'Л' => "L",
        'л' => "l",
        'М' => "M",
        'м' => "m",
        'Н' => "N",
        'н' => "n",
        'О' => "O",
        'о' => "o",
        'П' => "P",
        'п' => "p",
        'Р' => "R",
        'р' => "r",
        'С' => "S",
        'с' => "s",
        'Т' => "T",
        'т' => "t",
        'У' => "U",
        'у' => "u",
        'Ф' => "F",
        'ф' => "f",
        'Х' => "Kh",
        'х' => "kh",
        'Ц' => "Ts",
        'ц' => "ts",
        'Ч' => "Ch",
        'ч' => "ch",
        'Ш' => "Sh",
        'ш' => "sh",
        'Щ' => "Shch",
        'щ' => "shch",
        'Ъ' | 'ъ' | 'Ь' | 'ь' => "",
        'Ы' => "Y",
        'ы' => "y",
        'Э' => "E",
        'э' => "e",
        'Ю' => "Yu",
        'ю' => "yu",
        'Я' => "Ya",
        'я' => "ya",
        'Є' => "Ye",
        'є' => "ye",
        'І' => "I",
        'і' => "i",
        'Ї' => "Yi",
        'ї' => "yi",
        'Ґ' => "G",
        'ґ' => "g",
        'Ў' => "U",
        'ў' => "u",
        _ => return None,
    })
}

/// Deterministic, ASCII-safe slug derived from a level or grid name (ARC-138).
/// Pure schema-safe ASCII names (`[A-Za-z0-9._-]`, <= 64 bytes) stay verbatim;
/// any transformed name (spaces, punctuation, Cyrillic/Unicode, > 64 bytes) is
/// transliterated and suffixed with an 8-hex SHA-256 of the exact original name
/// so distinct names that collapse to one stem (e.g. Latin "A" vs Cyrillic "А",
/// "Level 1" vs "Level_1") never produce equal keys.
fn stable_datum_slug(raw: &str) -> String {
    let is_safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if !raw.is_empty() && raw.len() <= 64 && raw.chars().all(is_safe) {
        return raw.to_string();
    }

    let mut stem = String::new();
    let mut prev_sep = false;
    for c in raw.chars() {
        if is_safe(c) {
            stem.push(c);
            prev_sep = false;
        } else if let Some(tr) = transliterate_cyrillic(c) {
            if !tr.is_empty() {
                stem.push_str(tr);
                prev_sep = false;
            }
        } else if !prev_sep {
            stem.push('_');
            prev_sep = true;
        }
    }
    let stem = stem.trim_matches('_');
    let stem_trunc: String = stem.chars().take(48).collect();
    let stem_clean = stem_trunc.trim_end_matches('_');

    let digest = Sha256::digest(raw.as_bytes());
    let hash8 = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );
    if stem_clean.is_empty() {
        format!("item_{}", hash8)
    } else {
        format!("{}_{}", stem_clean, hash8)
    }
}

fn assign_unique_datum_key(base_key: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base_key.to_string()) {
        return base_key.to_string();
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{}_{}", base_key, n);
        if used.insert(cand.clone()) {
            return cand;
        }
        n += 1;
    }
}

fn sanitize_key_token(raw: &str) -> String {
    let out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = out.trim_matches('_');
    if raw.is_ascii() {
        if trimmed.is_empty() {
            "item".to_string()
        } else {
            trimmed.chars().take(48).collect()
        }
    } else {
        let digest = Sha256::digest(raw.as_bytes());
        let hash8 = format!(
            "{:02x}{:02x}{:02x}{:02x}",
            digest[0], digest[1], digest[2], digest[3]
        );
        if trimmed.is_empty() {
            format!("item_{}", hash8)
        } else {
            let stem: String = trimmed.chars().take(39).collect();
            let stem = stem.trim_end_matches('_');
            if stem.is_empty() {
                format!("item_{}", hash8)
            } else {
                format!("{}_{}", stem, hash8)
            }
        }
    }
}

#[derive(Debug, Clone)]
struct ProjectOpeningType {
    width_mm: f64,
    height_mm: f64,
    sill_mm: Option<f64>,
    operation: Option<String>,
}

fn pick_project_opening_family_name(
    cat: &str,
    families_in: Option<&Map<String, Value>>,
) -> String {
    let base = if cat == "door" {
        "Project Door"
    } else {
        "Project Window"
    };
    let mut candidate = base.to_string();
    let mut idx = 2usize;
    while families_in.is_some_and(|f| {
        let cand_tok = sanitize_key_token(&candidate);
        f.keys()
            .any(|k| k == &candidate || sanitize_key_token(k) == cand_tok)
    }) {
        candidate = format!("{} {}", base, idx);
        idx += 1;
    }
    candidate
}

fn build_project_opening_family_definition(
    cat: &str,
    fam_name: &str,
    def_key: &str,
    selected_types: &[(&String, &ProjectOpeningType)],
) -> Value {
    let (revit_cat, hosting) = map_bimcraft_category_to_revit(cat);
    let is_window = cat == "window";
    let first = selected_types[0].1;
    let default_w = first.width_mm;
    let default_h = first.height_mm;
    let default_sill = first.sill_mm.unwrap_or(if is_window { 900.0 } else { 0.0 });
    // BIMCraft renders project-type doors/windows (no separate family) as a 50 mm panel on wall center.
    const PANEL_DEPTH_MM: f64 = 50.0;
    let half_d = PANEL_DEPTH_MM * 0.5;

    let mut params_out = vec![
        json!({
            "key": "Width",
            "name": "Width",
            "spec": "length",
            "scope": "type",
            "default": { "value": default_w, "unit": "mm" }
        }),
        json!({
            "key": "Height",
            "name": "Height",
            "spec": "length",
            "scope": "type",
            "default": { "value": default_h, "unit": "mm" }
        }),
    ];
    if is_window {
        params_out.push(json!({
            "key": "Sill_Height",
            "name": "Sill Height",
            "spec": "length",
            "scope": "type",
            "default": { "value": default_sill, "unit": "mm" }
        }));
    }

    let mut types_out = Vec::with_capacity(selected_types.len());
    let mut baked_map = Map::new();
    for (t_name, spec) in selected_types {
        let mut vals = Map::new();
        vals.insert(
            "Width".to_string(),
            json!({ "value": spec.width_mm, "unit": "mm" }),
        );
        vals.insert(
            "Height".to_string(),
            json!({ "value": spec.height_mm, "unit": "mm" }),
        );
        if is_window {
            if let Some(s) = spec.sill_mm {
                vals.insert("Sill Height".to_string(), json!({ "value": s, "unit": "mm" }));
            }
        }
        types_out.push(json!({
            "key": t_name,
            "name": t_name,
            "values": Value::Object(vals),
        }));
        let mesh = build_box_mesh_bounds(
            -spec.width_mm * 0.5,
            spec.width_mm * 0.5,
            -half_d,
            half_d,
            0.0,
            spec.height_mm,
        );
        baked_map.insert((*t_name).clone(), json!({ "mesh": mesh }));
    }

    let fallback_mesh = build_box_mesh_bounds(
        -default_w * 0.5,
        default_w * 0.5,
        -half_d,
        half_d,
        0.0,
        default_h,
    );
    let subcat = if is_window { "Glass" } else { "Panel" };
    let parametric = json!({
        "forms": [
            {
                "id": "panel",
                "kind": "box_extrusion",
                "is_void": false,
                "subcategory": subcat,
                "x0": "-Width / 2",
                "x1": "Width / 2",
                "y0": format!("-{}", half_d),
                "y1": format!("{}", half_d),
                "z0": "0",
                "z1": "Height",
                "fallback_mesh": fallback_mesh,
            }
        ]
    });

    json!({
        "key": def_key,
        "name": fam_name,
        "category": revit_cat,
        "hosting": hosting,
        "provenance": {
            "source_format": "bimcraft",
            "has_mesh_only": false,
        },
        "resolve": {
            "policy": ["library", "parametric", "baked"]
        },
        "parameters": params_out,
        "types": types_out,
        "parametric": parametric,
        "baked": Value::Object(baked_map),
    })
}

/// Returns true when a BIMCraft door/window family has no 3D forms, nested instances,
/// adaptive geometry, or 2D plan symbols, meaning it represents a plain wall opening (ARC-135).
fn is_plain_opening_family(fam_val: &Value) -> bool {
    let has_forms = fam_val
        .get("forms")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_nested = fam_val
        .get("nested_instances")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
        || fam_val
            .get("nested")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
    let has_adaptive = fam_val.get("adaptive").is_some_and(|v| !v.is_null());
    let has_symbols = fam_val
        .get("symbols")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    !has_forms && !has_nested && !has_adaptive && !has_symbols
}

/// Resolve positive `(Width, Height)` in mm for a door/window insert from family parameter
/// defaults -> family type values -> element instance overrides (matching BIMCraft `opening_dims`).
fn resolve_opening_width_height(
    fam_val: &Value,
    fam_name: &str,
    raw_type: &str,
    type_name: &str,
    el: &Value,
    guid_to_name: &HashMap<String, String>,
) -> Option<(f64, f64)> {
    let mut vars: HashMap<String, f64> = HashMap::new();
    if let Some(p_arr) = fam_val.get("parameters").and_then(Value::as_array) {
        for p in p_arr {
            if let (Some(name), Some(val)) = (
                p.get("name").and_then(Value::as_str),
                p.get("value").and_then(Value::as_f64),
            ) {
                if val.is_finite() {
                    vars.insert(name.to_string(), val);
                }
            }
        }
    } else if let Some(p_obj) = fam_val.get("parameters").and_then(Value::as_object) {
        for (name, p) in p_obj {
            if let Some(val) = p
                .get("value")
                .or_else(|| p.get("default"))
                .and_then(Value::as_f64)
            {
                if val.is_finite() {
                    vars.insert(name.clone(), val);
                }
            }
        }
    }

    if let Some(types_map) = fam_val.get("types").and_then(Value::as_object) {
        let type_vals = types_map
            .get(type_name)
            .or_else(|| types_map.get(raw_type))
            .or_else(|| {
                types_map
                    .iter()
                    .find(|(k, _)| strip_family_prefix(fam_name, k) == type_name)
                    .map(|(_, v)| v)
            });
        if let Some(tv_obj) = type_vals.and_then(Value::as_object) {
            for (k, v) in tv_obj {
                if let Some(n) = v.as_f64() {
                    if n.is_finite() {
                        vars.insert(k.clone(), n);
                    }
                }
            }
        }
    }

    if let Some(p_obj) = el.get("params").and_then(Value::as_object) {
        for (k, v) in p_obj {
            if let Some(n) = v.as_f64() {
                if n.is_finite() {
                    let pname = guid_to_name.get(k).map(String::as_str).unwrap_or(k.as_str());
                    vars.insert(pname.to_string(), n);
                }
            }
        }
    }

    let lookup = |target: &str| -> Option<f64> {
        vars.get(target).copied().or_else(|| {
            vars.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(target))
                .map(|(_, &v)| v)
        })
    };
    let width = lookup("Width")?;
    let height = lookup("Height")?;
    if width.is_finite() && height.is_finite() && width > 1.0 && height > 1.0 {
        Some((width, height))
    } else {
        None
    }
}

fn map_bimcraft_category_to_revit(cat: &str) -> (&'static str, &'static str) {
    match cat.trim().to_ascii_lowercase().as_str() {
        "door" => ("OST_Doors", "wall_opening"),
        "window" => ("OST_Windows", "wall_opening"),
        "furniture" => ("OST_Furniture", "level"),
        "casework" => ("OST_Casework", "level"),
        "plumbing" | "drain" => ("OST_PlumbingFixtures", "level"),
        "pipefitting" => ("OST_PipeFitting", "level"),
        "pipeaccessory" => ("OST_PipeAccessory", "level"),
        "lighting" => ("OST_LightingFixtures", "level"),
        "equipment" | "rack" => ("OST_MechanicalEquipment", "level"),
        "outlet" | "switch" | "dataoutlet" | "voiceoutlet" | "patchpanel" | "inspectionbox" => {
            ("OST_ElectricalFixtures", "level")
        }
        "airterminal" => ("OST_DuctTerminal", "level"),
        "profile" => ("OST_ProfileFamilies", "profile"),
        _ => ("OST_GenericModel", "level"),
    }
}

fn strip_family_prefix<'a>(family_name: &str, type_label: &'a str) -> &'a str {
    let prefix = format!("{}: ", family_name);
    if let Some(rest) = type_label.strip_prefix(&prefix) {
        rest
    } else if let Some((_, rest)) = type_label.split_once(": ") {
        rest
    } else {
        type_label
    }
}

fn get_point2(val: Option<&Value>) -> Option<[f64; 2]> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?])
}

fn normalize_angle_rad(mut a: f64) -> f64 {
    while a <= -std::f64::consts::PI {
        a += std::f64::consts::TAU;
    }
    while a > std::f64::consts::PI {
        a -= std::f64::consts::TAU;
    }
    a
}

/// Convert an enclosed 2D room boundary polygon into an IR `curve_loop` (ARC-136),
/// reconstructing `arc` segments when consecutive polygon edges lie on a known curved wall circle.
fn room_polygon_to_curve_loop(
    poly_xy: &[[f64; 2]],
    z: f64,
    origin_shift: [f64; 3],
    arc_circles: &[([f64; 2], f64)],
) -> Option<Vec<Value>> {
    if poly_xy.len() < 3 {
        return None;
    }
    let mut clean: Vec<[f64; 2]> = Vec::with_capacity(poly_xy.len());
    for &p in poly_xy {
        if let Some(&last) = clean.last() {
            if (p[0] - last[0]).hypot(p[1] - last[1]) < 1e-3 {
                continue;
            }
        }
        clean.push(p);
    }
    if clean.len() >= 2 {
        let first = clean[0];
        let last = *clean.last().unwrap();
        if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
            clean.pop();
        }
    }
    let n = clean.len();
    if n < 3 {
        return None;
    }

    let shifted = |p: [f64; 2]| [p[0] - origin_shift[0], p[1] - origin_shift[1], z];

    if arc_circles.is_empty() {
        let pts: Vec<[f64; 2]> = clean
            .iter()
            .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
            .collect();
        return polygon_to_curve_loop(&pts, z);
    }

    // Tag each edge with the best-matching curved wall circle `(circle_idx, dir_sign)` if it is a chord of that arc.
    const ARC_RADIAL_TOL: f64 = 2.0;
    let mut edge_arc: Vec<Option<(usize, i8, f64)>> = vec![None; n];
    for i in 0..n {
        let a = clean[i];
        let b = clean[(i + 1) % n];
        let chord = (b[0] - a[0]).hypot(b[1] - a[1]);
        if chord < 1.0 {
            continue;
        }
        let mut best: Option<(usize, i8, f64, f64)> = None;
        for (ci, &(c, r)) in arc_circles.iter().enumerate() {
            if r < 10.0 || chord >= r * 0.65 {
                continue;
            }
            let ra = (a[0] - c[0]).hypot(a[1] - c[1]);
            let rb = (b[0] - c[0]).hypot(b[1] - c[1]);
            let err = (ra - r).abs().max((rb - r).abs());
            if err > ARC_RADIAL_TOL {
                continue;
            }
            let aa = (a[1] - c[1]).atan2(a[0] - c[0]);
            let ab = (b[1] - c[1]).atan2(b[0] - c[0]);
            let da = normalize_angle_rad(ab - aa);
            if da.abs() < 0.005 || da.abs() > 0.65 {
                continue;
            }
            let dir = if da > 0.0 { 1i8 } else { -1i8 };
            if best.is_none_or(|(_, _, _, be)| err < be) {
                best = Some((ci, dir, da, err));
            }
        }
        if let Some((ci, dir, da, _)) = best {
            edge_arc[i] = Some((ci, dir, da));
        }
    }

    let same_tag = |x: Option<(usize, i8, f64)>, y: Option<(usize, i8, f64)>| match (x, y) {
        (Some((c1, d1, _)), Some((c2, d2, _))) => c1 == c2 && d1 == d2,
        _ => false,
    };

    // Start at a corner so we don't split a single arc across vertex 0.
    let start_v = (0..n)
        .find(|&i| !same_tag(edge_arc[(i + n - 1) % n], edge_arc[i]))
        .unwrap_or(0);

    let mut curves: Vec<Value> = Vec::with_capacity(n);
    let mut k = 0usize;
    while k < n {
        let idx = (start_v + k) % n;
        if let Some((ci, dir, _)) = edge_arc[idx] {
            let mut run_len = 1usize;
            while k + run_len < n {
                let next_idx = (start_v + k + run_len) % n;
                if same_tag(edge_arc[idx], edge_arc[next_idx]) {
                    run_len += 1;
                } else {
                    break;
                }
            }
            if run_len >= 2 {
                let (c, r) = arc_circles[ci];
                let total_da: f64 = (0..run_len)
                    .filter_map(|j| edge_arc[(start_v + k + j) % n].map(|(_, _, da)| da))
                    .sum();
                let total_abs = total_da.abs();
                if total_abs >= 1.0_f64.to_radians() {
                    // Split arcs wider than 175 deg into <= 175 deg pieces so start/mid/end is unambiguous.
                    let pieces = ((total_abs / 175.0_f64.to_radians()).ceil() as usize).max(1);
                    let p_start = clean[(start_v + k) % n];
                    let p_end = clean[(start_v + k + run_len) % n];
                    let a_start = (p_start[1] - c[1]).atan2(p_start[0] - c[0]);
                    let mut prev_pt = p_start;
                    for piece in 0..pieces {
                        let a0 = a_start + total_da * (piece as f64) / (pieces as f64);
                        let a1 = a_start + total_da * ((piece + 1) as f64) / (pieces as f64);
                        let am = (a0 + a1) * 0.5;
                        let mid_pt = [c[0] + r * am.cos(), c[1] + r * am.sin()];
                        let end_pt = if piece + 1 == pieces {
                            p_end
                        } else {
                            [c[0] + r * a1.cos(), c[1] + r * a1.sin()]
                        };
                        let _ = dir;
                        curves.push(json!({
                            "type": "arc",
                            "start": shifted(prev_pt),
                            "mid": shifted(mid_pt),
                            "end": shifted(end_pt),
                        }));
                        prev_pt = end_pt;
                    }
                    k += run_len;
                    continue;
                }
            }
        }

        let a = clean[idx];
        let b = clean[(idx + 1) % n];
        if (b[0] - a[0]).hypot(b[1] - a[1]) >= 1e-3 {
            curves.push(json!({
                "type": "line",
                "start": shifted(a),
                "end": shifted(b),
            }));
        }
        k += 1;
    }

    if curves.is_empty() {
        None
    } else {
        Some(curves)
    }
}

fn polygon_to_curve_loop(pts: &[[f64; 2]], z: f64) -> Option<Vec<Value>> {
    if pts.len() < 3 {
        return None;
    }
    let mut clean: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if let Some(&last) = clean.last() {
            if (p[0] - last[0]).hypot(p[1] - last[1]) < 1e-4 {
                continue;
            }
        }
        clean.push(p);
    }
    if clean.len() >= 2 {
        let first = clean[0];
        let last = *clean.last().unwrap();
        if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-4 {
            clean.pop();
        }
    }
    if clean.len() < 3 {
        return None;
    }

    let mut curves = Vec::with_capacity(clean.len());
    for i in 0..clean.len() {
        let a = clean[i];
        let b = clean[(i + 1) % clean.len()];
        if (b[0] - a[0]).hypot(b[1] - a[1]) < 1e-3 {
            continue;
        }
        curves.push(json!({
            "type": "line",
            "start": [a[0], a[1], z],
            "end": [b[0], b[1], z],
        }));
    }
    if curves.len() >= 3 {
        Some(curves)
    } else {
        None
    }
}

fn build_box_mesh(width: f64, depth: f64, height: f64) -> Value {
    let hw = (width.max(40.0)) * 0.5;
    let hd = (depth.max(40.0)) * 0.5;
    let h = height.max(40.0);
    build_box_mesh_bounds(-hw, hw, -hd, hd, 0.0, h)
}

fn build_box_mesh_bounds(x0: f64, x1: f64, y0: f64, y1: f64, z0: f64, z1: f64) -> Value {
    let (xa, xb) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
    let (ya, yb) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
    let (za, zb) = if z0 <= z1 { (z0, z1) } else { (z1, z0) };
    let xb = if (xb - xa) < 1.0 { xa + 1.0 } else { xb };
    let yb = if (yb - ya) < 1.0 { ya + 1.0 } else { yb };
    let zb = if (zb - za) < 1.0 { za + 1.0 } else { zb };
    json!({
        "vertices": [
            [xa, ya, za],
            [xb, ya, za],
            [xb, yb, za],
            [xa, yb, za],
            [xa, ya, zb],
            [xb, ya, zb],
            [xb, yb, zb],
            [xa, yb, zb]
        ],
        "faces": [
            [0, 3, 2], [0, 2, 1],
            [4, 5, 6], [4, 6, 7],
            [0, 1, 5], [0, 5, 4],
            [1, 2, 6], [1, 6, 5],
            [2, 3, 7], [2, 7, 6],
            [3, 0, 4], [3, 4, 7]
        ]
    })
}

fn raw_mesh_to_json(mesh: &bimmux_geom::RawMesh) -> Value {
    let vertices: Vec<Value> = mesh.0.iter().map(|v| json!([v[0], v[1], v[2]])).collect();
    let faces: Vec<Value> = mesh.1.iter().map(|f| json!([f[0], f[1], f[2]])).collect();
    json!({ "vertices": vertices, "faces": faces })
}

fn merge_raw_meshes(meshes: &[bimmux_geom::RawMesh]) -> Value {
    let total_v: usize = meshes.iter().map(|m| m.0.len()).sum();
    let total_f: usize = meshes.iter().map(|m| m.1.len()).sum();
    let mut vertices: Vec<Value> = Vec::with_capacity(total_v);
    let mut faces: Vec<Value> = Vec::with_capacity(total_f);
    let mut base: u32 = 0;
    for (vs, fs) in meshes {
        for v in vs {
            vertices.push(json!([v[0], v[1], v[2]]));
        }
        for f in fs {
            faces.push(json!([base + f[0], base + f[1], base + f[2]]));
        }
        base += vs.len() as u32;
    }
    json!({ "vertices": vertices, "faces": faces })
}

fn raw_mesh_bounds(mesh: &bimmux_geom::RawMesh) -> Option<[f64; 6]> {
    if mesh.0.is_empty() {
        return None;
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    for v in &mesh.0 {
        for k in 0..3 {
            mn[k] = mn[k].min(v[k]);
            mx[k] = mx[k].max(v[k]);
        }
    }
    Some([mn[0], mx[0], mn[1], mx[1], mn[2], mx[2]])
}

const BIMC_PLANE_REF_LEVEL: &str = "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1";
const BIMC_PLANE_FRONT_BACK: &str = "9e3c0a10-1f0b-4d8c-8a5e-0000000000a2";
const BIMC_PLANE_LEFT_RIGHT: &str = "9e3c0a10-1f0b-4d8c-8a5e-0000000000a3";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaneAxis {
    Xy,
    Xz,
    Yz,
}

impl PlaneAxis {
    fn as_str(self) -> &'static str {
        match self {
            PlaneAxis::Xy => "xy",
            PlaneAxis::Xz => "xz",
            PlaneAxis::Yz => "yz",
        }
    }
}

#[derive(Debug, Clone)]
struct RefPlaneFrame {
    origin: [f64; 3],
    x: [f64; 3],
    y: [f64; 3],
    z: [f64; 3],
    axis: PlaneAxis,
    is_datum: bool,
    raw_plane: Option<Value>,
}

impl RefPlaneFrame {
    fn from_datum(axis: PlaneAxis) -> Self {
        match axis {
            PlaneAxis::Xy => Self {
                origin: [0.0, 0.0, 0.0],
                x: [1.0, 0.0, 0.0],
                y: [0.0, 1.0, 0.0],
                z: [0.0, 0.0, 1.0],
                axis,
                is_datum: true,
                raw_plane: None,
            },
            PlaneAxis::Xz => Self {
                origin: [0.0, 0.0, 0.0],
                x: [1.0, 0.0, 0.0],
                y: [0.0, 0.0, 1.0],
                z: [0.0, -1.0, 0.0],
                axis,
                is_datum: true,
                raw_plane: None,
            },
            PlaneAxis::Yz => Self {
                origin: [0.0, 0.0, 0.0],
                x: [0.0, 1.0, 0.0],
                y: [0.0, 0.0, 1.0],
                z: [1.0, 0.0, 0.0],
                axis,
                is_datum: true,
                raw_plane: None,
            },
        }
    }

    fn point(&self, u: f64, v: f64, w: f64) -> [f64; 3] {
        [
            self.origin[0] + self.x[0] * u + self.y[0] * v + self.z[0] * w,
            self.origin[1] + self.x[1] * u + self.y[1] * v + self.z[1] * w,
            self.origin[2] + self.x[2] * u + self.y[2] * v + self.z[2] * w,
        ]
    }
}

fn is_bimc_datum_guid(guid: &str) -> bool {
    let low = guid.to_ascii_lowercase();
    low == BIMC_PLANE_REF_LEVEL || low == BIMC_PLANE_FRONT_BACK || low == BIMC_PLANE_LEFT_RIGHT
}

fn extract_plane_frames(fam_val: &Value) -> HashMap<String, RefPlaneFrame> {
    let mut map = HashMap::new();
    map.insert(
        BIMC_PLANE_REF_LEVEL.to_string(),
        RefPlaneFrame::from_datum(PlaneAxis::Xy),
    );
    map.insert(
        BIMC_PLANE_FRONT_BACK.to_string(),
        RefPlaneFrame::from_datum(PlaneAxis::Xz),
    );
    map.insert(
        BIMC_PLANE_LEFT_RIGHT.to_string(),
        RefPlaneFrame::from_datum(PlaneAxis::Yz),
    );
    let Some(planes) = fam_val.get("planes").and_then(Value::as_array) else {
        return map;
    };
    let dot3 = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross3 = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let unit3 = |a: [f64; 3]| {
        let l = dot3(a, a).sqrt();
        if l > 1e-12 {
            [a[0] / l, a[1] / l, a[2] / l]
        } else {
            [0.0; 3]
        }
    };
    let read_p3 = |v: Option<&Value>| -> Option<[f64; 3]> {
        let a = v?.as_array()?;
        if a.len() < 3 {
            return None;
        }
        Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
    };
    for p in planes {
        let Some(guid) = p.get("guid").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let low = guid.to_ascii_lowercase();
        if low == BIMC_PLANE_REF_LEVEL {
            map.insert(guid.to_string(), RefPlaneFrame::from_datum(PlaneAxis::Xy));
            continue;
        }
        if low == BIMC_PLANE_FRONT_BACK {
            map.insert(guid.to_string(), RefPlaneFrame::from_datum(PlaneAxis::Xz));
            continue;
        }
        if low == BIMC_PLANE_LEFT_RIGHT {
            map.insert(guid.to_string(), RefPlaneFrame::from_datum(PlaneAxis::Yz));
            continue;
        }
        if let (Some(s), Some(e), Some(u)) = (
            read_p3(p.get("start")),
            read_p3(p.get("end")),
            read_p3(p.get("up")),
        ) {
            let x = unit3([e[0] - s[0], e[1] - s[1], e[2] - s[2]]);
            let ux = dot3(u, x);
            let y = unit3([u[0] - x[0] * ux, u[1] - x[1] * ux, u[2] - x[2] * ux]);
            let z = cross3(x, y);
            if dot3(z, z) > 0.5 {
                let d = dot3(s, z);
                let origin = [z[0] * d, z[1] * d, z[2] * d];
                let axis = if z[2].abs() >= z[0].abs() && z[2].abs() >= z[1].abs() {
                    PlaneAxis::Xy
                } else if z[1].abs() >= z[0].abs() {
                    PlaneAxis::Xz
                } else {
                    PlaneAxis::Yz
                };
                // Check if this custom plane is geometrically identical to one of the 3 datums.
                let matches_datum = |df: &RefPlaneFrame| {
                    (origin[0] - df.origin[0]).abs() < 1e-4
                        && (origin[1] - df.origin[1]).abs() < 1e-4
                        && (origin[2] - df.origin[2]).abs() < 1e-4
                        && dot3(x, df.x) > 1.0 - 1e-6
                        && dot3(y, df.y) > 1.0 - 1e-6
                        && dot3(z, df.z) > 1.0 - 1e-6
                };
                let d_xy = RefPlaneFrame::from_datum(PlaneAxis::Xy);
                let d_xz = RefPlaneFrame::from_datum(PlaneAxis::Xz);
                let d_yz = RefPlaneFrame::from_datum(PlaneAxis::Yz);
                let is_datum = matches_datum(&d_xy) || matches_datum(&d_xz) || matches_datum(&d_yz);
                let mut raw = Map::new();
                raw.insert("guid".to_string(), json!(guid));
                if let Some(n) = p.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    raw.insert("name".to_string(), json!(n));
                }
                raw.insert("start".to_string(), json!(s));
                raw.insert("end".to_string(), json!(e));
                raw.insert("up".to_string(), json!(u));
                if let Some(r) = p.get("reference").and_then(Value::as_str) {
                    raw.insert("reference".to_string(), json!(r));
                }
                if p.get("defines_origin").and_then(Value::as_bool) == Some(true) {
                    raw.insert("defines_origin".to_string(), json!(true));
                }
                map.insert(
                    guid.to_string(),
                    RefPlaneFrame {
                        origin,
                        x,
                        y,
                        z,
                        axis,
                        is_datum,
                        raw_plane: if is_datum { None } else { Some(Value::Object(raw)) },
                    },
                );
                continue;
            }
        }
        // Fallback for minimal test planes that omit start/end/up and only set `reference`/`level`.
        let ax = match p.get("reference").and_then(Value::as_str).unwrap_or("") {
            "bottom" | "top" => PlaneAxis::Xy,
            "center_front_back" | "front" | "back" => PlaneAxis::Xz,
            "center_left_right" | "left" | "right" => PlaneAxis::Yz,
            _ => PlaneAxis::Xy,
        };
        map.insert(guid.to_string(), RefPlaneFrame::from_datum(ax));
    }
    map
}

fn resolve_form_plane_frame(
    form: &Value,
    plane_frames: &HashMap<String, RefPlaneFrame>,
) -> Option<(RefPlaneFrame, Option<String>)> {
    if let Some(host) = form.get("host").and_then(Value::as_object) {
        if host.get("line").is_some() {
            return None;
        }
        if let Some(guid) = host.get("plane").and_then(Value::as_str) {
            if let Some(frame) = plane_frames.get(guid) {
                let custom_guid = (!frame.is_datum).then(|| guid.to_string());
                return Some((frame.clone(), custom_guid));
            }
            let low = guid.to_ascii_lowercase();
            if low.ends_with("0000000000a2") {
                return Some((RefPlaneFrame::from_datum(PlaneAxis::Xz), None));
            }
            if low.ends_with("0000000000a3") {
                return Some((RefPlaneFrame::from_datum(PlaneAxis::Yz), None));
            }
            return Some((RefPlaneFrame::from_datum(PlaneAxis::Xy), None));
        }
    }
    if let Some(plane_s) = form.get("plane").and_then(Value::as_str) {
        let ax = match plane_s.to_ascii_lowercase().as_str() {
            "xz" => PlaneAxis::Xz,
            "yz" => PlaneAxis::Yz,
            _ => PlaneAxis::Xy,
        };
        return Some((RefPlaneFrame::from_datum(ax), None));
    }
    Some((RefPlaneFrame::from_datum(PlaneAxis::Xy), None))
}

/// Normalize BIMCraft `Form` sketch + `from`/`to` (supporting `sketch`, legacy `profile`/`circle`
/// shorthands, `#[serde(default)]` `from`/`to`, and legacy `plane: "xz"` negation).
fn normalize_bimc_form_sketch_and_bounds(form: &Value) -> (Option<Vec<Value>>, Value, Value) {
    let sketch = if let Some(arr) = form.get("sketch").and_then(Value::as_array) {
        if !arr.is_empty() {
            Some(arr.clone())
        } else {
            None
        }
    } else if let Some(prof) = form.get("profile").and_then(Value::as_array) {
        if prof.len() >= 3 {
            let mut lines = Vec::with_capacity(prof.len());
            for i in 0..prof.len() {
                lines.push(json!({
                    "start": prof[i],
                    "end": prof[(i + 1) % prof.len()]
                }));
            }
            Some(lines)
        } else {
            None
        }
    } else if let Some(circ) = form.get("circle").and_then(Value::as_object) {
        if let (Some(c), Some(r)) = (circ.get("centre"), circ.get("radius")) {
            Some(vec![json!({ "centre": c, "radius": r })])
        } else {
            None
        }
    } else {
        None
    };

    let raw_from = form.get("from").cloned().unwrap_or_else(|| json!(0.0));
    let raw_to = form.get("to").cloned().unwrap_or_else(|| json!(0.0));
    let uses_legacy_xz = form.get("host").is_none()
        && form
            .get("plane")
            .and_then(Value::as_str)
            .is_some_and(|p| p.eq_ignore_ascii_case("xz"));
    if uses_legacy_xz {
        let neg_val = |v: &Value| -> Value {
            if let Some(n) = v.as_f64() {
                json!(if n == 0.0 { 0.0 } else { -n })
            } else if let Some(s) = v.as_str() {
                json!(negate_expr(s))
            } else {
                v.clone()
            }
        };
        (sketch, neg_val(&raw_to), neg_val(&raw_from))
    } else {
        (sketch, raw_from, raw_to)
    }
}

fn eval_formula_params_into_vars(fam_val: &Value, vars: &mut HashMap<String, f64>) {
    let Some(p_arr) = fam_val.get("parameters").and_then(Value::as_array) else {
        return;
    };
    let formula_params: Vec<(&str, &str)> = p_arr
        .iter()
        .filter_map(|p| {
            let name = p.get("name").and_then(Value::as_str)?;
            let formula = p.get("formula").and_then(Value::as_str)?.trim();
            (!formula.is_empty()).then_some((name, formula))
        })
        .collect();
    if formula_params.is_empty() {
        return;
    }
    for _ in 0..8 {
        let mut changed = false;
        for &(name, formula) in &formula_params {
            if let Some(v) = eval_simple_expr(&Value::String(formula.to_string()), vars) {
                if v.is_finite() {
                    let prev = vars.get(name).copied();
                    if prev.is_none_or(|p| (p - v).abs() > 1e-9) {
                        vars.insert(name.to_string(), v);
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
}

fn resolve_form_plane_axis(form: &Value, plane_axes: &HashMap<String, PlaneAxis>) -> Option<PlaneAxis> {
    if let Some(host) = form.get("host").and_then(Value::as_object) {
        if host.get("line").is_some() {
            return None;
        }
        if let Some(guid) = host.get("plane").and_then(Value::as_str) {
            if let Some(&ax) = plane_axes.get(guid) {
                return Some(ax);
            }
            let low = guid.to_ascii_lowercase();
            if low.ends_with("0000000000a2") {
                return Some(PlaneAxis::Xz);
            }
            if low.ends_with("0000000000a3") {
                return Some(PlaneAxis::Yz);
            }
            return Some(PlaneAxis::Xy);
        }
    }
    if let Some(plane_s) = form.get("plane").and_then(Value::as_str) {
        return Some(match plane_s.to_ascii_lowercase().as_str() {
            "xz" => PlaneAxis::Xz,
            "yz" => PlaneAxis::Yz,
            _ => PlaneAxis::Xy,
        });
    }
    Some(PlaneAxis::Xy)
}

fn detect_unsupported_form_reason(form: &Value) -> Option<&'static str> {
    if let Some(sweep) = form.get("sweep") {
        if !sweep.is_null() {
            if sweep.get("end").is_some_and(|v| !v.is_null()) {
                return Some("swept_blend");
            }
            return Some("sweep");
        }
    }
    if form.get("host").and_then(|h| h.get("line")).is_some() {
        return Some("ref_line_host");
    }
    if form.get("axis").is_some_and(|v| !v.is_null()) {
        return Some("revolve");
    }
    if let Some(sketch) = form.get("sketch").and_then(Value::as_array) {
        if sketch
            .iter()
            .any(|seg| seg.get("axis").and_then(Value::as_bool).unwrap_or(false))
        {
            return Some("revolve");
        }
    }
    if form
        .get("twist")
        .and_then(Value::as_f64)
        .is_some_and(|t| t.is_finite() && t.abs() > 1e-6)
    {
        return Some("twist");
    }
    None
}

fn extract_bimc_sketch_curves(
    sketch: &[Value],
    vars: &HashMap<String, f64>,
) -> Option<(Vec<Value>, Vec<bimmux_geom::SketchCurve2dEval>)> {
    let mut json_curves: Vec<Value> = Vec::with_capacity(sketch.len());
    let mut eval_curves: Vec<bimmux_geom::SketchCurve2dEval> = Vec::with_capacity(sketch.len());

    for seg in sketch {
        // Elliptical arc: { centre/center, rx, ry, start_deg/from, end_deg/to, rotation_deg/angle }
        if seg.get("rx").is_some() && seg.get("ry").is_some() {
            let c_arr = seg
                .get("centre")
                .or_else(|| seg.get("center"))
                .and_then(Value::as_array)?;
            if c_arr.len() < 2 {
                return None;
            }
            let cx = eval_simple_expr(&c_arr[0], vars)?;
            let cy = eval_simple_expr(&c_arr[1], vars)?;
            let rx = eval_simple_expr(seg.get("rx")?, vars)?;
            let ry = eval_simple_expr(seg.get("ry")?, vars)?;
            if !cx.is_finite() || !cy.is_finite() || !rx.is_finite() || !ry.is_finite() || rx <= 0.1 || ry <= 0.1 {
                return None;
            }
            let rot_val = seg.get("rotation_deg").or_else(|| seg.get("angle"));
            let rot_deg = rot_val.and_then(|v| eval_simple_expr(v, vars)).unwrap_or(0.0);
            let s_val = seg.get("start_deg").or_else(|| seg.get("from"));
            let e_val = seg.get("end_deg").or_else(|| seg.get("to"));
            let start_deg = s_val.and_then(|v| eval_simple_expr(v, vars)).unwrap_or(0.0);
            let end_deg = e_val.and_then(|v| eval_simple_expr(v, vars)).unwrap_or(360.0);
            if (end_deg - start_deg).abs() < 1e-4 {
                return None;
            }
            let mut co = Map::new();
            co.insert("type".to_string(), json!("elliptical_arc"));
            co.insert(
                "center".to_string(),
                json!([
                    value_to_expr_string(&c_arr[0]).unwrap_or_else(|| fmt_num_expr(cx)),
                    value_to_expr_string(&c_arr[1]).unwrap_or_else(|| fmt_num_expr(cy)),
                ]),
            );
            co.insert(
                "rx".to_string(),
                json!(value_to_expr_string(seg.get("rx")?).unwrap_or_else(|| fmt_num_expr(rx))),
            );
            co.insert(
                "ry".to_string(),
                json!(value_to_expr_string(seg.get("ry")?).unwrap_or_else(|| fmt_num_expr(ry))),
            );
            if let Some(rv) = rot_val.and_then(value_to_expr_string) {
                co.insert("rotation_deg".to_string(), json!(rv));
            } else if rot_deg.abs() > 1e-6 {
                co.insert("rotation_deg".to_string(), json!(rot_deg));
            }
            co.insert(
                "start_deg".to_string(),
                json!(s_val.and_then(value_to_expr_string).unwrap_or_else(|| fmt_num_expr(start_deg))),
            );
            co.insert(
                "end_deg".to_string(),
                json!(e_val.and_then(value_to_expr_string).unwrap_or_else(|| fmt_num_expr(end_deg))),
            );
            json_curves.push(Value::Object(co));
            eval_curves.push(bimmux_geom::SketchCurve2dEval::EllipticalArc {
                center: [cx, cy],
                rx,
                ry,
                rotation_deg: rot_deg,
                start_deg,
                end_deg,
            });
            continue;
        }

        // Whole circle: { centre/center: [cx, cy], radius: r }
        if let (Some(c_arr), Some(r_val)) = (
            seg.get("centre")
                .or_else(|| seg.get("center"))
                .and_then(Value::as_array),
            seg.get("radius"),
        ) {
            if c_arr.len() < 2 {
                return None;
            }
            let cx = eval_simple_expr(&c_arr[0], vars)?;
            let cy = eval_simple_expr(&c_arr[1], vars)?;
            let r = eval_simple_expr(r_val, vars)?;
            if !cx.is_finite() || !cy.is_finite() || !r.is_finite() || r <= 0.1 {
                return None;
            }
            json_curves.push(json!({
                "type": "circle",
                "center": [
                    value_to_expr_string(&c_arr[0]).unwrap_or_else(|| fmt_num_expr(cx)),
                    value_to_expr_string(&c_arr[1]).unwrap_or_else(|| fmt_num_expr(cy)),
                ],
                "radius": value_to_expr_string(r_val).unwrap_or_else(|| fmt_num_expr(r)),
            }));
            eval_curves.push(bimmux_geom::SketchCurve2dEval::Circle {
                center: [cx, cy],
                radius: r,
            });
            continue;
        }

        // Line or Arc segment: { start, end, turn? | mid? }
        let s_arr = seg.get("start").and_then(Value::as_array)?;
        let e_arr = seg.get("end").and_then(Value::as_array)?;
        if s_arr.len() < 2 || e_arr.len() < 2 {
            return None;
        }
        let su = eval_simple_expr(&s_arr[0], vars)?;
        let sv = eval_simple_expr(&s_arr[1], vars)?;
        let eu = eval_simple_expr(&e_arr[0], vars)?;
        let ev = eval_simple_expr(&e_arr[1], vars)?;
        if !su.is_finite() || !sv.is_finite() || !eu.is_finite() || !ev.is_finite() {
            return None;
        }
        if (eu - su).hypot(ev - sv) < 1e-4 {
            continue;
        }
        let s_expr = json!([
            value_to_expr_string(&s_arr[0]).unwrap_or_else(|| fmt_num_expr(su)),
            value_to_expr_string(&s_arr[1]).unwrap_or_else(|| fmt_num_expr(sv)),
        ]);
        let e_expr = json!([
            value_to_expr_string(&e_arr[0]).unwrap_or_else(|| fmt_num_expr(eu)),
            value_to_expr_string(&e_arr[1]).unwrap_or_else(|| fmt_num_expr(ev)),
        ]);

        if let Some(turn_val) = seg.get("turn").or_else(|| seg.get("turn_deg")) {
            if let Some(turn_deg) = eval_simple_expr(turn_val, vars) {
                if turn_deg.is_finite() && turn_deg.abs() > 1e-4 && turn_deg.abs() < 359.999 {
                    json_curves.push(json!({
                        "type": "arc",
                        "start": s_expr,
                        "end": e_expr,
                        "turn_deg": value_to_expr_string(turn_val).unwrap_or_else(|| fmt_num_expr(turn_deg)),
                    }));
                    eval_curves.push(bimmux_geom::SketchCurve2dEval::Arc {
                        start: [su, sv],
                        end: [eu, ev],
                        turn_deg,
                    });
                    continue;
                }
            }
        }
        if let Some(m_arr) = seg.get("mid").and_then(Value::as_array) {
            if m_arr.len() >= 2 {
                if let (Some(mu), Some(mv)) = (
                    eval_simple_expr(&m_arr[0], vars),
                    eval_simple_expr(&m_arr[1], vars),
                ) {
                    if let Some(arc_p) = bimmux_geom::fit_arc_2d([su, sv], [mu, mv], [eu, ev]) {
                        json_curves.push(json!({
                            "type": "arc",
                            "start": s_expr,
                            "end": e_expr,
                            "mid": [
                                value_to_expr_string(&m_arr[0]).unwrap_or_else(|| fmt_num_expr(mu)),
                                value_to_expr_string(&m_arr[1]).unwrap_or_else(|| fmt_num_expr(mv)),
                            ],
                        }));
                        eval_curves.push(bimmux_geom::SketchCurve2dEval::Arc {
                            start: [su, sv],
                            end: [eu, ev],
                            turn_deg: arc_p.sweep.to_degrees(),
                        });
                        continue;
                    }
                }
            }
        }

        json_curves.push(json!({
            "type": "line",
            "start": s_expr,
            "end": e_expr,
        }));
        eval_curves.push(bimmux_geom::SketchCurve2dEval::Line {
            start: [su, sv],
            end: [eu, ev],
        });
    }

    if json_curves.is_empty() {
        None
    } else {
        Some((json_curves, eval_curves))
    }
}

fn fmt_num_expr(n: f64) -> String {
    if (n - n.round()).abs() < 1e-6 {
        format!("{}", n.round() as i64)
    } else {
        let s = format!("{:.4}", n);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

struct PolygonLoop2d {
    pts: Vec<[f64; 2]>,
    exprs: Vec<[String; 2]>,
}

struct PolygonSolid2d {
    outer: PolygonLoop2d,
    holes: Vec<PolygonLoop2d>,
}

struct ExtractedSketchLoops {
    solids: Vec<PolygonSolid2d>,
    used_arc_or_circle: bool,
    open_or_invalid: bool,
}

fn extract_sketch_polygon_loops(
    sketch: &[Value],
    vars: &HashMap<String, f64>,
) -> ExtractedSketchLoops {
    type OpenSketchSeg = ([f64; 2], [f64; 2], [String; 2], [String; 2]);
    let mut closed_loops: Vec<PolygonLoop2d> = Vec::new();
    let mut open_segs: Vec<OpenSketchSeg> = Vec::new();
    let mut used_arc_or_circle = false;
    let mut open_or_invalid = false;

    for seg in sketch {
        // Whole circle: { centre: [cx, cy], radius: r }
        if let (Some(c_arr), Some(r_val)) = (
            seg.get("centre").and_then(Value::as_array),
            seg.get("radius"),
        ) {
            if c_arr.len() >= 2 {
                if let (Some(cx), Some(cy), Some(r)) = (
                    eval_simple_expr(&c_arr[0], vars),
                    eval_simple_expr(&c_arr[1], vars),
                    eval_simple_expr(r_val, vars),
                ) {
                    if r > 0.1 && cx.is_finite() && cy.is_finite() && r.is_finite() {
                        const CIRCLE_SEGS: usize = 32;
                        let mut pts = Vec::with_capacity(CIRCLE_SEGS);
                        let mut exprs = Vec::with_capacity(CIRCLE_SEGS);
                        for i in 0..CIRCLE_SEGS {
                            let ang = (i as f64) * std::f64::consts::TAU / (CIRCLE_SEGS as f64);
                            let px = cx + r * ang.cos();
                            let py = cy + r * ang.sin();
                            pts.push([px, py]);
                            exprs.push([fmt_num_expr(px), fmt_num_expr(py)]);
                        }
                        closed_loops.push(PolygonLoop2d { pts, exprs });
                        used_arc_or_circle = true;
                        continue;
                    }
                }
            }
            open_or_invalid = true;
            continue;
        }

        let Some(s_arr) = seg.get("start").and_then(Value::as_array) else {
            open_or_invalid = true;
            continue;
        };
        let Some(e_arr) = seg.get("end").and_then(Value::as_array) else {
            open_or_invalid = true;
            continue;
        };
        if s_arr.len() < 2 || e_arr.len() < 2 {
            open_or_invalid = true;
            continue;
        }
        let (Some(su), Some(sv), Some(eu), Some(ev)) = (
            eval_simple_expr(&s_arr[0], vars),
            eval_simple_expr(&s_arr[1], vars),
            eval_simple_expr(&e_arr[0], vars),
            eval_simple_expr(&e_arr[1], vars),
        ) else {
            open_or_invalid = true;
            continue;
        };
        if !su.is_finite() || !sv.is_finite() || !eu.is_finite() || !ev.is_finite() {
            open_or_invalid = true;
            continue;
        }

        let s_pt = [su, sv];
        let e_pt = [eu, ev];
        let s_expr = [
            value_to_expr_string(&s_arr[0]).unwrap_or_else(|| fmt_num_expr(su)),
            value_to_expr_string(&s_arr[1]).unwrap_or_else(|| fmt_num_expr(sv)),
        ];
        let e_expr = [
            value_to_expr_string(&e_arr[0]).unwrap_or_else(|| fmt_num_expr(eu)),
            value_to_expr_string(&e_arr[1]).unwrap_or_else(|| fmt_num_expr(ev)),
        ];

        // Arc segment: { start, end, turn: degrees CCW }
        if let Some(turn_deg) = seg
            .get("turn")
            .and_then(|v| eval_simple_expr(v, vars))
            .filter(|t| t.is_finite() && t.abs() > 1e-4 && t.abs() < 359.999)
        {
            let dx = eu - su;
            let dy = ev - sv;
            let chord = dx.hypot(dy);
            if chord > 1e-4 {
                let theta = turn_deg.to_radians();
                let half = theta * 0.5;
                let left = [-dy / chord, dx / chord];
                let d_left = if (half.abs() - std::f64::consts::FRAC_PI_2).abs() < 1e-9 {
                    0.0
                } else {
                    (chord * 0.5) / half.tan()
                };
                let cx = (su + eu) * 0.5 + left[0] * d_left;
                let cy = (sv + ev) * 0.5 + left[1] * d_left;
                let r = (su - cx).hypot(sv - cy);
                let a0 = (sv - cy).atan2(su - cx);
                let n_steps = ((turn_deg.abs() / 15.0).ceil() as usize).clamp(4, 48);
                let mut prev_pt = s_pt;
                let mut prev_ex = s_expr.clone();
                for k in 1..=n_steps {
                    let (cur_pt, cur_ex) = if k == n_steps {
                        (e_pt, e_expr.clone())
                    } else {
                        let a = a0 + theta * (k as f64) / (n_steps as f64);
                        let p = [cx + r * a.cos(), cy + r * a.sin()];
                        (p, [fmt_num_expr(p[0]), fmt_num_expr(p[1])])
                    };
                    open_segs.push((prev_pt, cur_pt, prev_ex, cur_ex.clone()));
                    prev_pt = cur_pt;
                    prev_ex = cur_ex;
                }
                used_arc_or_circle = true;
                continue;
            }
        }

        if (eu - su).hypot(ev - sv) > 1e-4 {
            open_segs.push((s_pt, e_pt, s_expr, e_expr));
        }
    }

    // Chain open segments into closed loops (segments may appear in any order)
    let mut used = vec![false; open_segs.len()];
    const SNAP_TOL: f64 = 0.5;
    for start_idx in 0..open_segs.len() {
        if used[start_idx] {
            continue;
        }
        used[start_idx] = true;
        let (p0, p1, e0, e1) = open_segs[start_idx].clone();
        let mut pts = vec![p0, p1];
        let mut exprs = vec![e0, e1];
        let mut closed = false;

        loop {
            let tail = *pts.last().unwrap();
            let head = pts[0];
            if pts.len() >= 3 && (tail[0] - head[0]).hypot(tail[1] - head[1]) <= SNAP_TOL {
                pts.pop();
                exprs.pop();
                closed = true;
                break;
            }

            let mut next_match: Option<(usize, bool, f64)> = None;
            for (j, seg) in open_segs.iter().enumerate() {
                if used[j] {
                    continue;
                }
                let d_fwd = (seg.0[0] - tail[0]).hypot(seg.0[1] - tail[1]);
                if d_fwd <= SNAP_TOL && next_match.is_none_or(|(_, _, bd)| d_fwd < bd) {
                    next_match = Some((j, false, d_fwd));
                }
                let d_rev = (seg.1[0] - tail[0]).hypot(seg.1[1] - tail[1]);
                if d_rev <= SNAP_TOL && next_match.is_none_or(|(_, _, bd)| d_rev < bd) {
                    next_match = Some((j, true, d_rev));
                }
            }

            if let Some((j, rev, _)) = next_match {
                used[j] = true;
                if rev {
                    pts.push(open_segs[j].0);
                    exprs.push(open_segs[j].2.clone());
                } else {
                    pts.push(open_segs[j].1);
                    exprs.push(open_segs[j].3.clone());
                }
            } else {
                break;
            }
        }

        if closed && pts.len() >= 3 && polygon_area_xy_mm2(&pts) > 1e-3 {
            closed_loops.push(PolygonLoop2d { pts, exprs });
        } else {
            open_or_invalid = true;
        }
    }

    if closed_loops.is_empty() {
        return ExtractedSketchLoops {
            solids: Vec::new(),
            used_arc_or_circle,
            open_or_invalid: true,
        };
    }

    // Classify loops into outers (even nesting depth) and holes (odd nesting depth)
    let areas: Vec<f64> = closed_loops
        .iter()
        .map(|l| polygon_area_xy_mm2(&l.pts))
        .collect();
    let mut depths: Vec<usize> = vec![0; closed_loops.len()];
    let mut immediate_parent: Vec<Option<usize>> = vec![None; closed_loops.len()];

    for i in 0..closed_loops.len() {
        let probe = closed_loops[i].pts[0];
        let mut best_parent: Option<(usize, f64)> = None;
        for j in 0..closed_loops.len() {
            if i == j || areas[j] <= areas[i] + 1e-3 {
                continue;
            }
            if point_in_poly_2d(probe, &closed_loops[j].pts) {
                depths[i] += 1;
                if best_parent.is_none_or(|(_, ba)| areas[j] < ba) {
                    best_parent = Some((j, areas[j]));
                }
            }
        }
        immediate_parent[i] = best_parent.map(|(p, _)| p);
    }

    let mut outer_to_solid_idx: HashMap<usize, usize> = HashMap::new();
    let mut solids: Vec<PolygonSolid2d> = Vec::new();

    for (i, lp) in closed_loops.iter().enumerate() {
        if depths[i].is_multiple_of(2) {
            let mut pts = lp.pts.clone();
            let mut exprs = lp.exprs.clone();
            if signed_area_xy(&pts) < 0.0 {
                pts.reverse();
                exprs.reverse();
            }
            outer_to_solid_idx.insert(i, solids.len());
            solids.push(PolygonSolid2d {
                outer: PolygonLoop2d { pts, exprs },
                holes: Vec::new(),
            });
        }
    }
    for (i, lp) in closed_loops.iter().enumerate() {
        if depths[i] % 2 == 1 {
            if let Some(p_idx) = immediate_parent[i] {
                if let Some(&s_idx) = outer_to_solid_idx.get(&p_idx) {
                    let mut pts = lp.pts.clone();
                    let mut exprs = lp.exprs.clone();
                    if signed_area_xy(&pts) > 0.0 {
                        pts.reverse();
                        exprs.reverse();
                    }
                    solids[s_idx].holes.push(PolygonLoop2d { pts, exprs });
                }
            }
        }
    }

    ExtractedSketchLoops {
        solids,
        used_arc_or_circle,
        open_or_invalid,
    }
}

fn build_polygon_extrusion_raw_mesh_in_frame(
    solid: &PolygonSolid2d,
    frame: &RefPlaneFrame,
    from_v: f64,
    to_v: f64,
) -> Option<bimmux_geom::RawMesh> {
    let holes: Vec<Vec<[f64; 2]>> = solid.holes.iter().map(|h| h.pts.clone()).collect();
    let (verts_uvw, idx) =
        bimmux_geom::extruded_polygon_prism_with_holes(&solid.outer.pts, &holes, from_v, to_v)?;
    let verts_xyz: Vec<[f64; 3]> = verts_uvw
        .into_iter()
        .map(|[u, v, w]| frame.point(u, v, w))
        .collect();
    Some((verts_xyz, idx))
}

fn eval_form_meshes_for_vars(
    form: &Value,
    plane_frames: &HashMap<String, RefPlaneFrame>,
    vars: &HashMap<String, f64>,
) -> Vec<bimmux_geom::RawMesh> {
    if detect_unsupported_form_reason(form).is_some() {
        return Vec::new();
    }
    let (sketch_opt, from_val, to_val) = normalize_bimc_form_sketch_and_bounds(form);
    let Some(sketch) = sketch_opt else {
        return Vec::new();
    };
    let Some((frame, _)) = resolve_form_plane_frame(form, plane_frames) else {
        return Vec::new();
    };
    let (Some(from_v), Some(to_v)) = (
        eval_simple_expr(&from_val, vars),
        eval_simple_expr(&to_val, vars),
    ) else {
        return Vec::new();
    };
    if !from_v.is_finite() || !to_v.is_finite() || (to_v - from_v).abs() < 0.1 {
        return Vec::new();
    }

    if let Some(top_arr) = form
        .get("top")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        if let (Some((_, bot_eval)), Some((_, top_eval))) = (
            extract_bimc_sketch_curves(&sketch, vars),
            extract_bimc_sketch_curves(top_arr, vars),
        ) {
            if frame.is_datum {
                if let Some(m) = bimmux_geom::build_blend_prism_mesh(
                    &bot_eval,
                    &top_eval,
                    frame.axis.as_str(),
                    from_v,
                    to_v,
                ) {
                    return vec![m];
                }
            } else if let Some((verts_xy, idx)) = bimmux_geom::build_blend_prism_mesh(
                &bot_eval,
                &top_eval,
                "xy",
                from_v,
                to_v,
            ) {
                let verts = verts_xy
                    .into_iter()
                    .map(|[u, v, w]| frame.point(u, v, w))
                    .collect();
                return vec![(verts, idx)];
            }
        }
        return Vec::new();
    }

    let extracted = extract_sketch_polygon_loops(&sketch, vars);
    let mut out = Vec::with_capacity(extracted.solids.len());
    for solid in &extracted.solids {
        if let Some(m) = build_polygon_extrusion_raw_mesh_in_frame(solid, &frame, from_v, to_v) {
            out.push(m);
        }
    }
    out
}

fn value_to_expr_string(val: &Value) -> Option<String> {
    if let Some(n) = val.as_f64() {
        if !n.is_finite() {
            return None;
        }
        if (n - n.round()).abs() < 1e-6 {
            Some(format!("{}", n.round() as i64))
        } else {
            let s = format!("{:.4}", n);
            Some(s.trim_end_matches('0').trim_end_matches('.').to_string())
        }
    } else {
        val.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }
}

fn negate_expr(expr: &str) -> String {
    let t = expr.trim();
    if t == "0" || t == "0.0" || t == "-0" || t == "-0.0" {
        "0".to_string()
    } else if let Ok(n) = t.parse::<f64>() {
        let neg = -n;
        if (neg - neg.round()).abs() < 1e-6 {
            format!("{}", neg.round() as i64)
        } else {
            format!("{}", neg)
        }
    } else {
        format!("-({})", t)
    }
}

fn extract_plane_axes(fam_val: &Value) -> HashMap<String, PlaneAxis> {
    let mut map = HashMap::new();
    if let Some(planes) = fam_val.get("planes").and_then(Value::as_array) {
        for p in planes {
            let Some(guid) = p.get("guid").and_then(Value::as_str) else {
                continue;
            };
            let axis = match p.get("reference").and_then(Value::as_str).unwrap_or("") {
                "bottom" | "top" => PlaneAxis::Xy,
                "center_front_back" | "front" | "back" => PlaneAxis::Xz,
                "center_left_right" | "left" | "right" => PlaneAxis::Yz,
                _ => {
                    if p.get("level").and_then(Value::as_bool).unwrap_or(false) {
                        PlaneAxis::Xy
                    } else if let (Some(s), Some(e), Some(u)) = (
                        p.get("start").and_then(Value::as_array),
                        p.get("end").and_then(Value::as_array),
                        p.get("up").and_then(Value::as_array),
                    ) {
                        if s.len() == 3 && e.len() == 3 && u.len() == 3 {
                            let dx = e[0].as_f64().unwrap_or(0.0) - s[0].as_f64().unwrap_or(0.0);
                            let dy = e[1].as_f64().unwrap_or(0.0) - s[1].as_f64().unwrap_or(0.0);
                            let dz = e[2].as_f64().unwrap_or(0.0) - s[2].as_f64().unwrap_or(0.0);
                            let ux = u[0].as_f64().unwrap_or(0.0);
                            let uy = u[1].as_f64().unwrap_or(0.0);
                            let uz = u[2].as_f64().unwrap_or(0.0);
                            let nx = (dy * uz - dz * uy).abs();
                            let ny = (dz * ux - dx * uz).abs();
                            let nz = (dx * uy - dy * ux).abs();
                            if nz >= nx && nz >= ny {
                                PlaneAxis::Xy
                            } else if ny >= nx {
                                PlaneAxis::Xz
                            } else {
                                PlaneAxis::Yz
                            }
                        } else {
                            PlaneAxis::Xy
                        }
                    } else {
                        PlaneAxis::Xy
                    }
                }
            };
            map.insert(guid.to_string(), axis);
        }
    }
    map
}

fn extract_rect_uv_exprs(
    sketch: &[Value],
    vars: &HashMap<String, f64>,
) -> Option<(String, String, String, String)> {
    if sketch.len() != 4 {
        return None;
    }
    let mut u_vals: Vec<(f64, String)> = Vec::new();
    let mut v_vals: Vec<(f64, String)> = Vec::new();

    for seg in sketch {
        if seg.get("arc").is_some()
            || seg.get("radius").is_some()
            || seg.get("centre").is_some()
            || seg
                .get("turn")
                .and_then(Value::as_f64)
                .is_some_and(|t| t.abs() > 1e-6)
            || seg.get("axis").and_then(Value::as_bool).unwrap_or(false)
        {
            return None;
        }
        let s = seg.get("start")?.as_array()?;
        let e = seg.get("end")?.as_array()?;
        if s.len() < 2 || e.len() < 2 {
            return None;
        }
        let su = eval_simple_expr(&s[0], vars)?;
        let sv = eval_simple_expr(&s[1], vars)?;
        let eu = eval_simple_expr(&e[0], vars)?;
        let ev = eval_simple_expr(&e[1], vars)?;
        // Must be axis-aligned in sketch UV
        if (eu - su).abs() > 0.2 && (ev - sv).abs() > 0.2 {
            return None;
        }
        let su_str = value_to_expr_string(&s[0])?;
        let sv_str = value_to_expr_string(&s[1])?;
        let eu_str = value_to_expr_string(&e[0])?;
        let ev_str = value_to_expr_string(&e[1])?;

        for (uv, us) in [(su, su_str), (eu, eu_str)] {
            if !u_vals.iter().any(|(x, _)| (x - uv).abs() < 0.2) {
                u_vals.push((uv, us));
            }
        }
        for (vv, vs) in [(sv, sv_str), (ev, ev_str)] {
            if !v_vals.iter().any(|(y, _)| (y - vv).abs() < 0.2) {
                v_vals.push((vv, vs));
            }
        }
    }

    if u_vals.len() != 2 || v_vals.len() != 2 {
        return None;
    }
    u_vals.sort_by(|a, b| a.0.total_cmp(&b.0));
    v_vals.sort_by(|a, b| a.0.total_cmp(&b.0));
    if (u_vals[1].0 - u_vals[0].0) < 0.5 || (v_vals[1].0 - v_vals[0].0) < 0.5 {
        return None;
    }
    Some((
        u_vals[0].1.clone(),
        u_vals[1].1.clone(),
        v_vals[0].1.clone(),
        v_vals[1].1.clone(),
    ))
}

fn eval_form_box_for_vars(
    form: &Value,
    plane_axes: &HashMap<String, PlaneAxis>,
    vars: &HashMap<String, f64>,
) -> Option<[f64; 6]> {
    let sketch = form.get("sketch")?.as_array()?;
    let axis = resolve_form_plane_axis(form, plane_axes)?;
    let from_v = eval_simple_expr(form.get("from")?, vars)?;
    let to_v = eval_simple_expr(form.get("to")?, vars)?;

    let mut min_u = f64::INFINITY;
    let mut max_u = f64::NEG_INFINITY;
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for seg in sketch {
        for key in ["start", "end"] {
            if let Some(arr) = seg.get(key).and_then(Value::as_array) {
                if arr.len() >= 2 {
                    if let (Some(u), Some(v)) = (eval_simple_expr(&arr[0], vars), eval_simple_expr(&arr[1], vars)) {
                        min_u = min_u.min(u);
                        max_u = max_u.max(u);
                        min_v = min_v.min(v);
                        max_v = max_v.max(v);
                    }
                }
            }
        }
    }
    if !min_u.is_finite() || !min_v.is_finite() {
        return None;
    }
    let (x0, x1, y0, y1, z0, z1) = match axis {
        PlaneAxis::Xy => (min_u, max_u, min_v, max_v, from_v.min(to_v), from_v.max(to_v)),
        PlaneAxis::Xz => (min_u, max_u, (-to_v).min(-from_v), (-to_v).max(-from_v), min_v, max_v),
        PlaneAxis::Yz => (from_v.min(to_v), from_v.max(to_v), min_u, max_u, min_v, max_v),
    };
    Some([x0, x1, y0, y1, z0, z1])
}

fn boxes_overlap(a: &[f64; 6], b: &[f64; 6]) -> bool {
    let eps = 0.1;
    (a[1] - b[0]) > eps
        && (b[1] - a[0]) > eps
        && (a[3] - b[2]) > eps
        && (b[3] - a[2]) > eps
        && (a[5] - b[4]) > eps
        && (b[5] - a[4]) > eps
}

fn infer_form_subcategory(
    bc_cat: &str,
    mat_param: Option<&str>,
    mat_name: Option<&str>,
) -> Option<&'static str> {
    if bc_cat != "door" && bc_cat != "window" {
        return None;
    }
    if let Some(mn) = mat_name {
        if mn.to_ascii_lowercase().contains("glass") {
            return Some("glass");
        }
    }
    if let Some(mp) = mat_param {
        let low = mp.to_ascii_lowercase();
        if low.contains("frame") {
            return Some("frame");
        }
        if low.contains("leaf") || low.contains("panel") {
            return Some("panel");
        }
        if low.contains("glass") || low.contains("glaz") {
            return Some("glass");
        }
    }
    None
}

fn extract_parametric_family_spec(
    fam_name: &str,
    fam_val: &Value,
    bc_cat: &str,
    default_vars: &HashMap<String, f64>,
    material_param_names: &HashSet<String>,
    guid_to_name: &HashMap<String, String>,
    diagnostics_out: &mut Vec<Value>,
) -> Option<Value> {
    let forms_arr = fam_val.get("forms").and_then(Value::as_array)?;
    if forms_arr.is_empty() {
        return None;
    }

    let plane_axes = extract_plane_axes(fam_val);
    let plane_frames = extract_plane_frames(fam_val);
    let mut used_custom_planes: BTreeMap<String, Value> = BTreeMap::new();
    let mut forms_out: Vec<Value> = Vec::with_capacity(forms_arr.len());
    let mut prior_solids: Vec<(String, [f64; 6])> = Vec::new();

    for (idx, form) in forms_arr.iter().enumerate() {
        let form_id = format!("form_{}", idx);
        let is_void = form.get("void").and_then(Value::as_bool).unwrap_or(false);
        let void_cuts = if is_void {
            form.get("cuts")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "both" | "host" | "forms"))
        } else {
            None
        };

        if let Some(reason) = detect_unsupported_form_reason(form) {
            diagnostics_out.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                "message": format!(
                    "Family '{}' form '{}' uses unsupported '{}' geometry; skipped exact parametric/baked extrusion instead of substituting a bounding box.",
                    fam_name, form_id, reason
                ),
                "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": reason }
            }));
            continue;
        }

        // Mesh-only imported forms have no sketch and are handled by `extract_form_triangle_meshes`.
        let (sketch_owned, from_val, to_val) = normalize_bimc_form_sketch_and_bounds(form);
        let has_mesh_only = form
            .get("mesh")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
            && sketch_owned.is_none();
        if has_mesh_only {
            continue;
        }

        let Some((frame, custom_plane_guid)) = resolve_form_plane_frame(form, &plane_frames) else {
            diagnostics_out.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                "message": format!(
                    "Family '{}' form '{}' is hosted on an unsupported work plane/line.",
                    fam_name, form_id
                ),
                "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "host_plane" }
            }));
            continue;
        };
        let axis = frame.axis;
        if let (Some(cpg), Some(rp)) = (&custom_plane_guid, &frame.raw_plane) {
            used_custom_planes.entry(cpg.clone()).or_insert_with(|| rp.clone());
        }

        let raw_mat = form
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (mat_param, mat_name) = match raw_mat {
            Some(m) if material_param_names.contains(m) => (Some(m.to_string()), None),
            Some(m) => {
                let resolved = guid_to_name.get(m).cloned().unwrap_or_else(|| m.to_string());
                (None, Some(resolved))
            }
            None => (None, None),
        };
        let subcat = infer_form_subcategory(bc_cat, mat_param.as_deref(), mat_name.as_deref());
        let visible_expr = form
            .get("visible")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let sketch = sketch_owned.as_deref();
        let top_sketch = form
            .get("top")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty());
        let from_str = value_to_expr_string(&from_val);
        let to_str = value_to_expr_string(&to_val);

        // Blend form (`sketch` at `from` lofted to `top` at `to`)
        if let Some(top_sk) = top_sketch {
            if let (Some(bot_sk), Some(f_expr), Some(t_expr), Some(from_v), Some(to_v)) = (
                sketch,
                from_str,
                to_str,
                eval_simple_expr(&from_val, default_vars),
                eval_simple_expr(&to_val, default_vars),
            ) {
                if let (Some((bot_json, bot_eval)), Some((top_json, top_eval))) = (
                    extract_bimc_sketch_curves(bot_sk, default_vars),
                    extract_bimc_sketch_curves(top_sk, default_vars),
                ) {
                    let raw_mesh_opt = if frame.is_datum {
                        bimmux_geom::build_blend_prism_mesh(
                            &bot_eval,
                            &top_eval,
                            axis.as_str(),
                            from_v,
                            to_v,
                        )
                    } else {
                        bimmux_geom::build_blend_prism_mesh(
                            &bot_eval,
                            &top_eval,
                            "xy",
                            from_v,
                            to_v,
                        )
                        .map(|(vs, idx)| {
                            (
                                vs.into_iter().map(|[u, v, w]| frame.point(u, v, w)).collect(),
                                idx,
                            )
                        })
                    };
                    if let Some(raw_mesh) = raw_mesh_opt {
                        let mut cuts_ids: Vec<String> = Vec::new();
                        if let Some(m_bb) = raw_mesh_bounds(&raw_mesh) {
                            if is_void {
                                for (sid, sb) in &prior_solids {
                                    if boxes_overlap(&m_bb, sb) {
                                        cuts_ids.push(sid.clone());
                                    }
                                }
                            } else {
                                prior_solids.push((form_id.clone(), m_bb));
                            }
                        }

                        let mut fo = Map::new();
                        fo.insert("id".to_string(), json!(form_id));
                        fo.insert("kind".to_string(), json!("blend"));
                        fo.insert("is_void".to_string(), json!(is_void));
                        if let Some(vc) = void_cuts {
                            fo.insert("cuts".to_string(), json!(vc));
                        }
                        if !cuts_ids.is_empty() {
                            fo.insert("cuts_form_ids".to_string(), json!(cuts_ids));
                        }
                        fo.insert("plane".to_string(), json!(axis.as_str()));
                        if let Some(ref cpg) = custom_plane_guid {
                            fo.insert("host_plane".to_string(), json!(cpg));
                        }
                        fo.insert("bottom_curves".to_string(), Value::Array(bot_json));
                        fo.insert("top_curves".to_string(), Value::Array(top_json));
                        fo.insert("from".to_string(), json!(f_expr));
                        fo.insert("to".to_string(), json!(t_expr));
                        if let Some(vis) = visible_expr {
                            fo.insert("visible".to_string(), json!(vis));
                        }
                        if let Some(mp) = mat_param {
                            fo.insert("material_param".to_string(), json!(mp));
                        }
                        if let Some(mn) = mat_name {
                            fo.insert("material".to_string(), json!(mn));
                        }
                        if let Some(sc) = subcat {
                            fo.insert("subcategory".to_string(), json!(sc));
                        }
                        fo.insert("fallback_mesh".to_string(), raw_mesh_to_json(&raw_mesh));
                        forms_out.push(Value::Object(fo));
                        continue;
                    }
                }
            }
            diagnostics_out.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                "message": format!(
                    "Family '{}' form '{}' is a 'blend' whose bottom/top contours or from/to bounds could not be extracted into closed parallel loops; skipped instead of substituting a bounding box.",
                    fam_name, form_id
                ),
                "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "blend" }
            }));
            continue;
        }

        let rect_uv = if frame.is_datum {
            sketch.and_then(|sk| extract_rect_uv_exprs(sk, default_vars))
        } else {
            None
        };
        let eval_bbox = eval_form_box_for_vars(form, &plane_axes, default_vars);

        if let (Some((u0, u1, v0, v1)), Some(f_expr), Some(t_expr)) =
            (rect_uv, from_str.clone(), to_str.clone())
        {
            let mut cuts_ids: Vec<String> = Vec::new();
            if is_void {
                if let Some(vb) = eval_bbox {
                    for (sid, sb) in &prior_solids {
                        if boxes_overlap(&vb, sb) {
                            cuts_ids.push(sid.clone());
                        }
                    }
                }
            } else if let Some(sb) = eval_bbox {
                prior_solids.push((form_id.clone(), sb));
            }

            let (mut x0, mut x1, mut y0, mut y1, mut z0, mut z1) = match axis {
                PlaneAxis::Xy => (u0, u1, v0, v1, f_expr, t_expr),
                PlaneAxis::Xz => (u0, u1, negate_expr(&t_expr), negate_expr(&f_expr), v0, v1),
                PlaneAxis::Yz => (f_expr, t_expr, u0, u1, v0, v1),
            };

            // Ensure min < max ordering under default values
            if let (Some(a), Some(b)) = (
                eval_simple_expr(&Value::String(x0.clone()), default_vars),
                eval_simple_expr(&Value::String(x1.clone()), default_vars),
            ) {
                if a > b {
                    std::mem::swap(&mut x0, &mut x1);
                }
            }
            if let (Some(a), Some(b)) = (
                eval_simple_expr(&Value::String(y0.clone()), default_vars),
                eval_simple_expr(&Value::String(y1.clone()), default_vars),
            ) {
                if a > b {
                    std::mem::swap(&mut y0, &mut y1);
                }
            }
            if let (Some(a), Some(b)) = (
                eval_simple_expr(&Value::String(z0.clone()), default_vars),
                eval_simple_expr(&Value::String(z1.clone()), default_vars),
            ) {
                if a > b {
                    std::mem::swap(&mut z0, &mut z1);
                }
            }

            let mut fo = Map::new();
            fo.insert("id".to_string(), json!(form_id));
            fo.insert("kind".to_string(), json!("box_extrusion"));
            fo.insert("is_void".to_string(), json!(is_void));
            if let Some(vc) = void_cuts {
                fo.insert("cuts".to_string(), json!(vc));
            }
            if !cuts_ids.is_empty() {
                fo.insert("cuts_form_ids".to_string(), json!(cuts_ids));
            }
            fo.insert("x0".to_string(), json!(x0));
            fo.insert("x1".to_string(), json!(x1));
            fo.insert("y0".to_string(), json!(y0));
            fo.insert("y1".to_string(), json!(y1));
            fo.insert("z0".to_string(), json!(z0));
            fo.insert("z1".to_string(), json!(z1));
            if let Some(vis) = visible_expr {
                fo.insert("visible".to_string(), json!(vis));
            }
            if let Some(mp) = mat_param {
                fo.insert("material_param".to_string(), json!(mp));
            }
            if let Some(mn) = mat_name {
                fo.insert("material".to_string(), json!(mn));
            }
            if let Some(sc) = subcat {
                fo.insert("subcategory".to_string(), json!(sc));
            }
            if let Some(bb) = eval_bbox {
                fo.insert(
                    "fallback_mesh".to_string(),
                    build_box_mesh_bounds(bb[0], bb[1], bb[2], bb[3], bb[4], bb[5]),
                );
            }
            forms_out.push(Value::Object(fo));
        } else if let (Some(sk), Some(f_expr), Some(t_expr), Some(from_v), Some(to_v)) = (
            sketch,
            from_str,
            to_str,
            eval_simple_expr(&from_val, default_vars),
            eval_simple_expr(&to_val, default_vars),
        ) {
            let extracted = extract_sketch_polygon_loops(sk, default_vars);
            let exact_curves = extract_bimc_sketch_curves(sk, default_vars).map(|(jc, _)| jc);
            if extracted.used_arc_or_circle {
                diagnostics_out.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_FORM_CURVE_TESSELLATED",
                    "message": format!(
                        "Family '{}' form '{}' contains arc/circle sketch segments; tessellated to a polygon_extrusion approximation.",
                        fam_name, form_id
                    ),
                    "metrics": { "family": fam_name, "form_id": form_id }
                }));
            }
            if extracted.solids.is_empty() || (to_v - from_v).abs() < 0.1 {
                diagnostics_out.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                    "message": format!(
                        "Family '{}' form '{}' sketch could not be extracted into a closed extrusion polygon; skipped instead of substituting a bounding box.",
                        fam_name, form_id
                    ),
                    "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "invalid_sketch" }
                }));
                continue;
            }
            if extracted.open_or_invalid {
                diagnostics_out.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                    "message": format!(
                        "Family '{}' form '{}' contained unclosed or invalid sketch segments that were ignored.",
                        fam_name, form_id
                    ),
                    "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "partial_sketch" }
                }));
            }

            let multi = extracted.solids.len() > 1;
            for (s_idx, solid) in extracted.solids.iter().enumerate() {
                let Some(raw_mesh) =
                    build_polygon_extrusion_raw_mesh_in_frame(solid, &frame, from_v, to_v)
                else {
                    continue;
                };
                let sub_id = if multi {
                    format!("{}_{}", form_id, s_idx)
                } else {
                    form_id.clone()
                };
                let mut cuts_ids: Vec<String> = Vec::new();
                if let Some(m_bb) = raw_mesh_bounds(&raw_mesh) {
                    if is_void {
                        for (sid, sb) in &prior_solids {
                            if boxes_overlap(&m_bb, sb) {
                                cuts_ids.push(sid.clone());
                            }
                        }
                    } else {
                        prior_solids.push((sub_id.clone(), m_bb));
                    }
                }

                let profile_json: Vec<Value> = solid
                    .outer
                    .exprs
                    .iter()
                    .map(|p| json!([p[0], p[1]]))
                    .collect();

                let mut fo = Map::new();
                fo.insert("id".to_string(), json!(sub_id));
                fo.insert("kind".to_string(), json!("polygon_extrusion"));
                fo.insert("is_void".to_string(), json!(is_void));
                if let Some(vc) = void_cuts {
                    fo.insert("cuts".to_string(), json!(vc));
                }
                if !cuts_ids.is_empty() {
                    fo.insert("cuts_form_ids".to_string(), json!(cuts_ids));
                }
                fo.insert("plane".to_string(), json!(axis.as_str()));
                if let Some(ref cpg) = custom_plane_guid {
                    fo.insert("host_plane".to_string(), json!(cpg));
                }
                fo.insert("profile".to_string(), Value::Array(profile_json));
                if !solid.holes.is_empty() {
                    let holes_json: Vec<Value> = solid
                        .holes
                        .iter()
                        .map(|h| {
                            Value::Array(
                                h.exprs.iter().map(|p| json!([p[0], p[1]])).collect(),
                            )
                        })
                        .collect();
                    fo.insert("holes".to_string(), Value::Array(holes_json));
                }
                if let Some(ref curves_arr) = exact_curves {
                    if s_idx == 0 {
                        if extracted.used_arc_or_circle || multi || custom_plane_guid.is_some() {
                            fo.insert("curves".to_string(), Value::Array(curves_arr.clone()));
                        }
                    } else {
                        fo.insert(
                            "curves_merged_into".to_string(),
                            json!(format!("{}_0", form_id)),
                        );
                    }
                }
                fo.insert("from".to_string(), json!(f_expr));
                fo.insert("to".to_string(), json!(t_expr));
                if let Some(vis) = visible_expr {
                    fo.insert("visible".to_string(), json!(vis));
                }
                if let Some(mp) = &mat_param {
                    fo.insert("material_param".to_string(), json!(mp));
                }
                if let Some(mn) = &mat_name {
                    fo.insert("material".to_string(), json!(mn));
                }
                if let Some(sc) = subcat {
                    fo.insert("subcategory".to_string(), json!(sc));
                }
                fo.insert("fallback_mesh".to_string(), raw_mesh_to_json(&raw_mesh));
                forms_out.push(Value::Object(fo));
            }
        } else {
            diagnostics_out.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                "message": format!(
                    "Family '{}' form '{}' is missing a valid sketch or from/to extrusion bounds; skipped instead of substituting a bounding box.",
                    fam_name, form_id
                ),
                "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "missing_sketch_or_bounds" }
            }));
        }
    }

    if forms_out.is_empty() {
        return None;
    }

    // Preserve parametric 2D symbolic curves (exact formulas for flexing Door swings!)
    let mut param_syms: Vec<Value> = Vec::new();
    if let Some(syms) = fam_val.get("symbols").and_then(Value::as_array) {
        for sym in syms {
            let subcat = sym
                .get("subcategory")
                .or_else(|| sym.get("style"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(line_arr) = sym.get("line").and_then(Value::as_array) {
                if line_arr.len() >= 2 {
                    for win in line_arr.windows(2) {
                        if let (Some(a), Some(b)) = (win[0].as_array(), win[1].as_array()) {
                            if a.len() >= 2 && b.len() >= 2 {
                                if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                                    value_to_expr_string(&a[0]),
                                    value_to_expr_string(&a[1]),
                                    value_to_expr_string(&b[0]),
                                    value_to_expr_string(&b[1]),
                                ) {
                                    if x0 == x1 && y0 == y1 {
                                        continue;
                                    }
                                    let mut so = Map::new();
                                    so.insert("type".to_string(), json!("line"));
                                    so.insert("x0".to_string(), json!(x0));
                                    so.insert("y0".to_string(), json!(y0));
                                    so.insert("x1".to_string(), json!(x1));
                                    so.insert("y1".to_string(), json!(y1));
                                    if let Some(sc) = subcat {
                                        so.insert("subcategory".to_string(), json!(sc));
                                    }
                                    param_syms.push(Value::Object(so));
                                }
                            }
                        }
                    }
                }
            } else if let Some(arc_obj) = sym.get("arc").and_then(Value::as_object) {
                if let Some(c_arr) = arc_obj.get("centre").and_then(Value::as_array) {
                    if c_arr.len() >= 2 {
                        if let (Some(cx), Some(cy), Some(rad)) = (
                            value_to_expr_string(&c_arr[0]),
                            value_to_expr_string(&c_arr[1]),
                            arc_obj.get("radius").and_then(value_to_expr_string),
                        ) {
                            let mut so = Map::new();
                            so.insert("type".to_string(), json!("arc"));
                            so.insert("cx".to_string(), json!(cx));
                            so.insert("cy".to_string(), json!(cy));
                            so.insert("radius".to_string(), json!(rad));
                            so.insert(
                                "start_deg".to_string(),
                                json!(arc_obj.get("from").and_then(Value::as_f64).unwrap_or(0.0)),
                            );
                            so.insert(
                                "end_deg".to_string(),
                                json!(arc_obj.get("to").and_then(Value::as_f64).unwrap_or(90.0)),
                            );
                            if let Some(sc) = subcat {
                                so.insert("subcategory".to_string(), json!(sc));
                            }
                            param_syms.push(Value::Object(so));
                        }
                    }
                }
            }
        }
    }

    let mut spec = Map::new();
    spec.insert("forms".to_string(), Value::Array(forms_out));
    if !used_custom_planes.is_empty() {
        spec.insert(
            "planes".to_string(),
            Value::Array(used_custom_planes.into_values().collect()),
        );
    }
    if !param_syms.is_empty() {
        spec.insert("symbols_2d".to_string(), Value::Array(param_syms));
    }
    spec.insert("flex_tolerance_mm".to_string(), json!(5.0));
    Some(Value::Object(spec))
}

fn eval_simple_expr(val: &Value, vars: &HashMap<String, f64>) -> Option<f64> {
    if let Some(n) = val.as_f64() {
        return Some(n);
    }
    let expr = val.as_str()?.trim();
    if let Ok(n) = expr.parse::<f64>() {
        return Some(n);
    }
    // Lightweight recursive-descent evaluator for BIMCraft starter formulas like
    // "-Width / 2 + Frame Width" or "Width - 2 * Frame Width".
    let mut replaced = expr.to_string();
    // Sort variable names longest-first to avoid partial matches ("Width" inside "Frame Width").
    let mut names: Vec<(&String, &f64)> = vars.iter().collect();
    names.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    for (k, v) in names {
        if replaced.contains(k.as_str()) {
            replaced = replaced.replace(k.as_str(), &format!("({:.6})", v));
        }
    }
    eval_arith(&replaced)
}

// ------------------------------------------------------------------
// Helpers
// ------------------------------------------------------------------

pub fn convert_bimc_file(
    path: &Path,
    family_map: Option<&ResolvedFamilyMap>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
) -> Result<Value, CliError> {
    let project = read_bimc_json(path)?;
    convert_bimc_project(
        &project,
        Some(path),
        family_map,
        origin_mode,
        only_ids,
        include_unused_families,
    )
}

pub fn convert_bimc_project(
    project: &Value,
    source_path: Option<&Path>,
    family_map: Option<&ResolvedFamilyMap>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
) -> Result<Value, CliError> {
    let root = project.as_object().ok_or_else(|| {
        CliError::validation(
            "INVALID_BIMC",
            "BIMCraft project root must be a JSON object.",
            "Pass a valid .bimc project file.",
            None,
        )
    })?;

    let project_uid = root
        .get("uid")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => "default".to_string(),
        })
        .unwrap_or_else(|| "default".to_string());
    let source_id = format!("bimcraft:{}", sanitize_key_token(&project_uid));

    // 1. Build GUID -> (kind, name) index from `library`
    let mut guid_to_name: HashMap<String, String> = HashMap::new();
    let mut guid_to_kind: HashMap<String, String> = HashMap::new();
    if let Some(lib_obj) = root.get("library").and_then(Value::as_object) {
        for entry in lib_obj.values() {
            if let (Some(g), Some(n)) = (
                entry.get("guid").and_then(Value::as_str),
                entry.get("name").and_then(Value::as_str),
            ) {
                guid_to_name.insert(g.to_string(), n.to_string());
                if let Some(k) = entry.get("kind").and_then(Value::as_str) {
                    guid_to_kind.insert(g.to_string(), k.to_string());
                }
            }
        }
    }

    // 2. Materials
    let mut materials_out: Vec<Value> = Vec::new();
    if let Some(mats_obj) = root.get("materials").and_then(Value::as_object) {
        for (mat_name, mat_val) in mats_obj {
            let mut m = Map::new();
            m.insert("name".to_string(), json!(mat_name));
            if let Some(rgb) = mat_val.get("color").and_then(Value::as_array) {
                if rgb.len() == 3 {
                    m.insert("color_rgb".to_string(), Value::Array(rgb.clone()));
                }
            }
            if let Some(tr) = mat_val.get("transparency").and_then(Value::as_f64) {
                let pct = if tr <= 1.0 && tr > 0.0 {
                    (tr * 100.0).round() as i64
                } else {
                    tr.round() as i64
                };
                m.insert("transparency".to_string(), json!(pct.clamp(0, 100)));
            }
            if let Some(d) = mat_val.get("density").and_then(Value::as_f64) {
                if d >= 0.0 {
                    m.insert("density_kg_m3".to_string(), json!(d));
                }
            }
            materials_out.push(Value::Object(m));
        }
    }

    // 3. Compound System Types (`types.wall`, `types.floor`, `types.roof`, `types.ceiling`)
    let mut system_types_out: Vec<Value> = Vec::new();
    let mut wall_type_thick_mm: HashMap<String, f64> = HashMap::new();
    let mut wall_type_geom: HashMap<String, WallTypeGeom> = HashMap::new();
    let mut column_type_dims_mm: HashMap<String, (f64, f64, bool)> = HashMap::new();
    let (ramp_types, has_project_ramp_types) = crate::ramps::collect_ramp_types(root);
    let mut stair_type_waist_mm: HashMap<String, f64> = HashMap::new();
    let mut structural_column_type_dims_mm: HashMap<String, (f64, f64, bool)> = HashMap::new();
    let mut project_door_types: BTreeMap<String, ProjectOpeningType> = BTreeMap::new();
    let mut project_door_type_by_guid: HashMap<String, String> = HashMap::new();
    let mut project_window_types: BTreeMap<String, ProjectOpeningType> = BTreeMap::new();
    let mut project_window_type_by_guid: HashMap<String, String> = HashMap::new();
    if let Some(types_obj) = root.get("types").and_then(Value::as_object) {
        if let Some(stair_types) = types_obj.get("stair").and_then(Value::as_object) {
            for (t_name, t_val) in stair_types {
                if let Some(w) = t_val.get("waist").and_then(Value::as_f64).filter(|v| *v > 0.0) {
                    stair_type_waist_mm.insert(t_name.clone(), w);
                    if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
                        stair_type_waist_mm.insert(g.to_string(), w);
                    }
                }
            }
        }
        let read_opening_types = |bucket: &str,
                                  out: &mut BTreeMap<String, ProjectOpeningType>,
                                  by_guid: &mut HashMap<String, String>| {
            if let Some(op_types) = types_obj.get(bucket).and_then(Value::as_object) {
                for (t_name, t_val) in op_types {
                    let w = t_val
                        .get("width")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0);
                    let h = t_val
                        .get("height")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0);
                    let sill = t_val
                        .get("sill")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite());
                    let operation = t_val
                        .get("operation")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if let (Some(width_mm), Some(height_mm)) = (w, h) {
                        out.insert(
                            t_name.clone(),
                            ProjectOpeningType {
                                width_mm,
                                height_mm,
                                sill_mm: sill,
                                operation,
                            },
                        );
                        if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
                            by_guid.insert(g.to_string(), t_name.clone());
                        }
                    }
                }
            }
        };
        read_opening_types("door", &mut project_door_types, &mut project_door_type_by_guid);
        read_opening_types(
            "window",
            &mut project_window_types,
            &mut project_window_type_by_guid,
        );
        let read_col_types = |bucket: &str, out: &mut HashMap<String, (f64, f64, bool)>| {
            if let Some(col_types) = types_obj.get(bucket).and_then(Value::as_object) {
                for (t_name, t_val) in col_types {
                    let is_round = t_val.get("round").and_then(Value::as_bool).unwrap_or(false);
                    let w = t_val
                        .get("width")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0);
                    let d = t_val
                        .get("depth")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0);
                    let dims = match (w, d) {
                        (Some(wv), Some(dv)) => Some((wv, dv, is_round)),
                        (Some(wv), None) if is_round => Some((wv, wv, true)),
                        _ => None,
                    };
                    if let Some(triple) = dims {
                        out.insert(t_name.clone(), triple);
                        if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
                            out.insert(g.to_string(), triple);
                        }
                    }
                }
            }
        };
        read_col_types("column", &mut column_type_dims_mm);
        read_col_types("structural_column", &mut structural_column_type_dims_mm);
        read_col_types("structuralcolumn", &mut structural_column_type_dims_mm);
        for sys_kind in ["wall", "floor", "roof", "ceiling", "toposolid"] {
            if let Some(kind_map) = types_obj.get(sys_kind).and_then(Value::as_object) {
                for (t_name, t_val) in kind_map {
                    if sys_kind == "wall" {
                        // Curtain wall types come from `CurtainTypes::read`, with their mullions and panels.
                        if t_val.get("curtain").is_some_and(Value::is_object) {
                            continue;
                        }
                    }

                    let mut st = Map::new();
                    st.insert("kind".to_string(), json!(sys_kind));
                    st.insert("name".to_string(), json!(t_name));
                    let mut sum_layer_th = 0.0f64;
                    if let Some(th) = t_val.get("thickness").and_then(Value::as_f64) {
                        if th > 0.0 {
                            st.insert("thickness_mm".to_string(), json!(th));
                            sum_layer_th = th;
                        }
                    }
                    let mut core_span_opt: Option<(f64, f64)> = None;
                    if let Some(layers) = t_val.get("layers").and_then(Value::as_array) {
                        let mut out_layers = Vec::new();
                        let mut layers_acc = 0.0f64;
                        for l in layers {
                            let fn_raw = l
                                .get("function")
                                .and_then(Value::as_str)
                                .unwrap_or("structure")
                                .to_ascii_lowercase();
                            let norm_fn = match fn_raw.as_str() {
                                "structure" | "substrate" | "thermal" | "membrane" | "finish"
                                | "finish1" | "finish2" => fn_raw,
                                "insulation" => "thermal".to_string(),
                                _ => "structure".to_string(),
                            };
                            let thick = l.get("thickness").and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
                            if norm_fn == "structure" {
                                core_span_opt = Some((
                                    core_span_opt.map_or(layers_acc, |c| c.0),
                                    layers_acc + thick,
                                ));
                            }
                            layers_acc += thick;
                            let mut lo = Map::new();
                            lo.insert("function".to_string(), json!(norm_fn));
                            lo.insert("thickness_mm".to_string(), json!(thick));
                            if let Some(m_ref) = l.get("material").and_then(Value::as_str) {
                                let resolved = guid_to_name
                                    .get(m_ref)
                                    .cloned()
                                    .unwrap_or_else(|| m_ref.to_string());
                                lo.insert("material".to_string(), json!(resolved));
                            }
                            if l.get("variable").and_then(Value::as_bool).unwrap_or(false) {
                                lo.insert("variable".to_string(), json!(true));
                            }
                            out_layers.push(Value::Object(lo));
                        }
                        if !out_layers.is_empty() {
                            st.insert("layers".to_string(), Value::Array(out_layers));
                            if sum_layer_th <= 0.0 && layers_acc > 0.0 {
                                sum_layer_th = layers_acc;
                            }
                        }
                    }
                    if sys_kind == "wall" && sum_layer_th > 0.0 {
                        let wgeom = WallTypeGeom {
                            thickness_mm: sum_layer_th,
                            core_span: core_span_opt.unwrap_or((0.0, sum_layer_th)),
                        };
                        wall_type_thick_mm.insert(t_name.clone(), sum_layer_th);
                        wall_type_geom.insert(t_name.clone(), wgeom);
                        if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
                            wall_type_thick_mm.insert(g.to_string(), sum_layer_th);
                            wall_type_geom.insert(g.to_string(), wgeom);
                        }
                    }
                    system_types_out.push(Value::Object(st));
                }
            }
        }
    }

    // 4. First pass over `elements`: collect levels and walls for cross-references
    let elements_map = root
        .get("elements")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            CliError::validation(
                "MISSING_ELEMENTS",
                "BIMCraft project.json does not contain an 'elements' object.",
                "Verify the .bimc project file.",
                None,
            )
        })?;

    // Sort element keys numerically when possible for deterministic output
    let mut sorted_entries: Vec<(&String, &Value)> = elements_map.iter().collect();
    sorted_entries.sort_by(|a, b| {
        let na = a.0.parse::<u64>().ok();
        let nb = b.0.parse::<u64>().ok();
        match (na, nb) {
            (Some(x), Some(y)) => x.cmp(&y),
            _ => a.0.cmp(b.0),
        }
    });

    let mut levels_by_guid: HashMap<String, LevelInfo> = HashMap::new();
    let mut default_level_name = "Level 1".to_string();
    let mut default_level_elev = 0.0f64;

    // Collect levels and assign deterministic name-based default sync_keys (ARC-138).
    struct PendingLevel {
        guid: String,
        name: String,
        elevation: f64,
        explicit_key: Option<String>,
        order_idx: usize,
    }
    let mut pending_levels: Vec<PendingLevel> = Vec::new();
    let mut used_level_keys: HashSet<String> = HashSet::new();
    for (order_idx, (id_str, el)) in sorted_entries.iter().enumerate() {
        if el.get("category").and_then(Value::as_str) == Some("level") {
            let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
            let name = el
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Level 1")
                .to_string();
            let elev = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0);
            let (rt_sk, _) = extract_roundtrip_identity(el, &guid_to_name);
            if let Some(ref k) = rt_sk {
                used_level_keys.insert(k.clone());
            }
            if pending_levels.is_empty() {
                default_level_name = name.clone();
                default_level_elev = elev;
            }
            pending_levels.push(PendingLevel {
                guid: guid.to_string(),
                name,
                elevation: elev,
                explicit_key: rt_sk,
                order_idx,
            });
        }
    }
    // Sort unnamed-key levels deterministically by (base_key, elevation, creation order)
    // so equal-named levels always get the same disambiguation suffix across rebuilds.
    let mut auto_level_indices: Vec<usize> = pending_levels
        .iter()
        .enumerate()
        .filter(|(_, l)| l.explicit_key.is_none())
        .map(|(i, _)| i)
        .collect();
    auto_level_indices.sort_by(|&a, &b| {
        let la = &pending_levels[a];
        let lb = &pending_levels[b];
        let ka = format!("bimcraft/level/{}", stable_datum_slug(&la.name));
        let kb = format!("bimcraft/level/{}", stable_datum_slug(&lb.name));
        let ea = (la.elevation * 1000.0).round() as i64;
        let eb = (lb.elevation * 1000.0).round() as i64;
        (ka, ea, la.order_idx).cmp(&(kb, eb, lb.order_idx))
    });
    let mut resolved_level_keys: Vec<String> = vec![String::new(); pending_levels.len()];
    for (i, lvl) in pending_levels.iter().enumerate() {
        if let Some(ref k) = lvl.explicit_key {
            resolved_level_keys[i] = k.clone();
        }
    }
    for i in auto_level_indices {
        let base_key = format!("bimcraft/level/{}", stable_datum_slug(&pending_levels[i].name));
        resolved_level_keys[i] = assign_unique_datum_key(&base_key, &mut used_level_keys);
    }
    for (lvl, sk) in pending_levels.into_iter().zip(resolved_level_keys) {
        levels_by_guid.insert(
            lvl.guid,
            LevelInfo {
                sync_key: sk,
                name: lvl.name,
                elevation: lvl.elevation,
            },
        );
    }

    // Collect grids and assign deterministic name-based default sync_keys (ARC-138).
    struct PendingGrid {
        guid: String,
        name: String,
        geom_key: (i64, i64, i64, i64),
        explicit_key: Option<String>,
        order_idx: usize,
    }
    let mut pending_grids: Vec<PendingGrid> = Vec::new();
    let mut used_grid_keys: HashSet<String> = HashSet::new();
    for (order_idx, (id_str, el)) in sorted_entries.iter().enumerate() {
        if el.get("category").and_then(Value::as_str) == Some("grid") {
            if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end"))) {
                let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
                let name = el
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(id_str)
                    .to_string();
                let (rt_sk, _) = extract_roundtrip_identity(el, &guid_to_name);
                if let Some(ref k) = rt_sk {
                    used_grid_keys.insert(k.clone());
                }
                let q = |v: f64| (v * 10.0).round() as i64;
                let (a, b) = ((q(s[0]), q(s[1])), (q(e[0]), q(e[1])));
                let (p0, p1) = if a <= b { (a, b) } else { (b, a) };
                pending_grids.push(PendingGrid {
                    guid: guid.to_string(),
                    name,
                    geom_key: (p0.0, p0.1, p1.0, p1.1),
                    explicit_key: rt_sk,
                    order_idx,
                });
            }
        }
    }
    let mut auto_grid_indices: Vec<usize> = pending_grids
        .iter()
        .enumerate()
        .filter(|(_, g)| g.explicit_key.is_none())
        .map(|(i, _)| i)
        .collect();
    auto_grid_indices.sort_by(|&a, &b| {
        let ga = &pending_grids[a];
        let gb = &pending_grids[b];
        let ka = format!("bimcraft/grid/{}", stable_datum_slug(&ga.name));
        let kb = format!("bimcraft/grid/{}", stable_datum_slug(&gb.name));
        (ka, ga.geom_key, ga.order_idx).cmp(&(kb, gb.geom_key, gb.order_idx))
    });
    let mut grid_keys_by_guid: HashMap<String, String> = HashMap::with_capacity(pending_grids.len());
    for g in &pending_grids {
        if let Some(ref k) = g.explicit_key {
            grid_keys_by_guid.insert(g.guid.clone(), k.clone());
        }
    }
    for i in auto_grid_indices {
        let g = &pending_grids[i];
        let base_key = format!("bimcraft/grid/{}", stable_datum_slug(&g.name));
        let sk = assign_unique_datum_key(&base_key, &mut used_grid_keys);
        grid_keys_by_guid.insert(g.guid.clone(), sk);
    }

    let used_wall_types: HashSet<String> = sorted_entries
        .iter()
        .filter(|(_, el)| el.get("category").and_then(Value::as_str) == Some("wall"))
        .filter_map(|(_, el)| el.get("type").and_then(Value::as_str))
        .map(|raw| guid_to_name.get(raw).cloned().unwrap_or_else(|| raw.to_string()))
        .collect();
    let curtain_types = root
        .get("types")
        .and_then(Value::as_object)
        .map(|t| CurtainTypes::read(t, &guid_to_name, &used_wall_types, &mut system_types_out));
    crate::curtain_source::attach_layouts(root, &mut system_types_out);
    let used_railing_types: BTreeSet<String> = sorted_entries
        .iter()
        .filter(|(_, el)| el.get("category").and_then(Value::as_str) == Some("railing"))
        .filter_map(|(_, el)| el.get("type").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let railing_types = crate::railings::BimcraftRailingTypes::read(
        root,
        &guid_to_name,
        &used_railing_types,
        &mut system_types_out,
    );
    let mut curtain_plans: HashMap<String, CurtainPlan> = HashMap::new();
    let mut unsupported_location_lines: Vec<String> = Vec::new();

    let mut walls_by_guid: HashMap<String, WallInfo> = HashMap::new();
    let mut flight_hosts_by_guid: HashMap<String, FlightHostInfo> = HashMap::new();
    let mut host_sync_keys_by_guid: HashMap<String, String> = HashMap::new();
    type RoomBoundSeg = ([f64; 2], [f64; 2], f64);
    let mut room_bounds_by_level: HashMap<String, Vec<RoomBoundSeg>> = HashMap::new();
    let mut area_bounds_by_level_scheme: HashMap<(String, String), Vec<RoomBoundSeg>> =
        HashMap::new();
    let mut room_arcs_by_level: HashMap<String, Vec<([f64; 2], f64)>> = HashMap::new();
    let room_area_at_finish = root
        .get("room_area")
        .and_then(Value::as_str)
        .map(|s| !s.eq_ignore_ascii_case("centerline"))
        .unwrap_or(true);
    for (id_str, el) in &sorted_entries {
        let cat = el.get("category").and_then(Value::as_str).unwrap_or("");
        let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
        let (rt_sk, _) = extract_roundtrip_identity(el, &guid_to_name);
        if cat == "roomseparator" {
            if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end"))) {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("").to_string();
                room_bounds_by_level.entry(lvl_guid).or_default().push((s, e, 0.0));
            }
            continue;
        }
        if cat == "areaseparator" {
            if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end"))) {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("").to_string();
                let scheme_key = el
                    .get("area_scheme")
                    .or_else(|| el.get("scheme"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                area_bounds_by_level_scheme
                    .entry((lvl_guid, scheme_key))
                    .or_default()
                    .push((s, e, 0.0));
            }
            continue;
        }
        if cat == "wall" {
            let mut start = get_point2(el.get("start")).unwrap_or([0.0, 0.0]);
            let mut end = get_point2(el.get("end")).unwrap_or([1000.0, 0.0]);
            let arc_deg = el.get("arc").and_then(Value::as_f64).unwrap_or(0.0);
            let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
            let raw_wall_type = el.get("type").and_then(Value::as_str).unwrap_or("");
            let wall_type = guid_to_name
                .get(raw_wall_type)
                .map(String::as_str)
                .unwrap_or(raw_wall_type);
            let mut loc_to_mid_ratio = 1.0f64;
            let (room_start, room_end);
            if let Some(ct) = curtain_types.as_ref().and_then(|c| c.get(wall_type)) {
                // The grid is laid along the BIMCraft location line; the IR curve is BIMCraft's grid plane
                // (where curtain doors/windows and Revit's curtain grid stand), while room bounds use the wall middle.
                let length = wall_length(start, end, arc_deg);
                (room_start, room_end) = offset_wall_line(start, end, arc_deg, middle_offset(el, ct.thickness));
                let shift = grid_plane_offset(el, ct.thickness, ct.front);
                (start, end) = offset_wall_line(start, end, arc_deg, shift);
                let ratio = wall_length(start, end, arc_deg) / length.max(1e-6);
                loc_to_mid_ratio = ratio;
                let base_z = levels_by_guid.get(lvl_guid).map_or(default_level_elev, |l| l.elevation)
                    + el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                let (height, _) = resolve_bimc_height(el, base_z, &levels_by_guid, 3000.0);
                if height > 0.0 {
                    if let Some(plan) =
                        curtain_types.as_ref().and_then(|c| c.plan(wall_type, el, length, height, ratio))
                    {
                        curtain_plans.insert(guid.to_string(), plan);
                    }
                }
                wall_type_thick_mm.entry(wall_type.to_string()).or_insert(ct.thickness);
            } else {
                let wgeom = wall_type_geom
                    .get(raw_wall_type)
                    .or_else(|| wall_type_geom.get(wall_type))
                    .copied();
                match plain_wall_middle_offset(el, wgeom) {
                    Some(shift) if shift.abs() > 1e-6 => {
                        let can_offset = if let Some(arc) = Arc2d::from_start_end_turn(start, end, arc_deg) {
                            (arc.radius - arc.sweep.signum() * shift) > 1.0
                        } else {
                            true
                        };
                        if can_offset {
                            let orig_len = wall_length(start, end, arc_deg);
                            (start, end) = offset_wall_line(start, end, arc_deg, shift);
                            loc_to_mid_ratio = wall_length(start, end, arc_deg) / orig_len.max(1e-6);
                        } else {
                            unsupported_location_lines.push(id_str.to_string());
                        }
                    }
                    Some(_) => {}
                    None => {
                        unsupported_location_lines.push(id_str.to_string());
                    }
                }
                (room_start, room_end) = (start, end);
            }
            let is_room_bounding = el
                .get("room_bounding")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if is_room_bounding {
                let raw_t = el.get("type").and_then(Value::as_str).unwrap_or("");
                let resolved_t = guid_to_name.get(raw_t).map(String::as_str).unwrap_or(raw_t);
                let thick = wall_type_thick_mm
                    .get(raw_t)
                    .or_else(|| wall_type_thick_mm.get(resolved_t))
                    .copied()
                    .unwrap_or(200.0);
                let entry = room_bounds_by_level
                    .entry(lvl_guid.to_string())
                    .or_default();
                if let Some(arc) = Arc2d::from_start_end_turn(room_start, room_end, arc_deg) {
                    let arcs_entry = room_arcs_by_level
                        .entry(lvl_guid.to_string())
                        .or_default();
                    arcs_entry.push((arc.center, arc.radius));
                    if thick > 2.0 {
                        if arc.radius > thick * 0.5 + 1.0 {
                            arcs_entry.push((arc.center, arc.radius - thick * 0.5));
                        }
                        arcs_entry.push((arc.center, arc.radius + thick * 0.5));
                    }
                    for (a, b) in arc.tessellate_segments(10.0) {
                        entry.push((a, b, thick));
                    }
                } else {
                    entry.push((room_start, room_end, thick));
                }
            }
            let (lvl_name, lvl_elev) = levels_by_guid
                .get(lvl_guid)
                .map(|l| (l.name.clone(), l.elevation))
                .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
            let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
            let sk = rt_sk.unwrap_or_else(|| format!("bimcraft/wall/{}", short_guid_slug(guid, id_str)));
            host_sync_keys_by_guid.insert(guid.to_string(), sk.clone());
            walls_by_guid.insert(
                guid.to_string(),
                WallInfo {
                    sync_key: sk,
                    start,
                    end,
                    arc_deg,
                    loc_to_mid_ratio,
                    level_name: lvl_name,
                    level_elev: lvl_elev,
                    base_offset,
                },
            );
        } else if matches!(cat, "floor" | "roof" | "ceiling" | "toposolid") {
            let sk = rt_sk.unwrap_or_else(|| format!("bimcraft/{}/{}", cat, short_guid_slug(guid, id_str)));
            host_sync_keys_by_guid.insert(guid.to_string(), sk);
        } else if cat == "stair" {
            let (lvl_name, lvl_elev, base_offset, _, _, height, width, riser_count, tread_depth, _, raw_flights) =
                extract_bimc_stair_flights(
                    el,
                    &levels_by_guid,
                    &guid_to_name,
                    &stair_type_waist_mm,
                    &default_level_name,
                    default_level_elev,
                );
            let st_layout = crate::railings::extract_bimc_stair_layout(
                el,
                lvl_elev + base_offset,
                height,
                width,
                riser_count,
                tread_depth,
                &raw_flights,
            );
            let sk = rt_sk.unwrap_or_else(|| format!("bimcraft/stair/{}", short_guid_slug(guid, id_str)));
            host_sync_keys_by_guid.insert(guid.to_string(), sk.clone());
            flight_hosts_by_guid.insert(
                guid.to_string(),
                FlightHostInfo {
                    sync_key: sk,
                    level_name: lvl_name,
                    level_elev: lvl_elev,
                    flights: st_layout.flights,
                    left_rail_line: Vec::new(),
                    right_rail_line: Vec::new(),
                    stair_walk: st_layout.walk,
                    stair_width: st_layout.width,
                    stair_ground: Some(st_layout.ground),
                    stair_unsupported_reason: st_layout.unsupported_reason,
                },
            );
        } else if cat == "ramp" {
            let sk = rt_sk.unwrap_or_else(|| format!("bimcraft/ramp/{}", short_guid_slug(guid, id_str)));
            let levels_map: HashMap<String, (String, f64)> = levels_by_guid
                .iter()
                .map(|(k, v)| (k.clone(), (v.name.clone(), v.elevation)))
                .collect();
            let extracted = crate::ramps::extract_bimc_ramp(
                id_str,
                &sk,
                el,
                &levels_map,
                &guid_to_name,
                &ramp_types,
                has_project_ramp_types,
                &default_level_name,
                default_level_elev,
            );
            host_sync_keys_by_guid.insert(guid.to_string(), sk.clone());
            flight_hosts_by_guid.insert(
                guid.to_string(),
                FlightHostInfo {
                    sync_key: sk,
                    level_name: extracted.level_name,
                    level_elev: extracted.level_elev,
                    flights: extracted.flights,
                    left_rail_line: extracted.left_rail_line,
                    right_rail_line: extracted.right_rail_line,
                    stair_walk: Vec::new(),
                    stair_width: 0.0,
                    stair_ground: None,
                    stair_unsupported_reason: None,
                },
            );
        }
    }

    // Helper: resolve origin offset when --origin project_base is requested
    let origin_shift = if origin_mode.eq_ignore_ascii_case("project_base") {
        root.get("coordinates")
            .and_then(|c| c.get("base"))
            .and_then(Value::as_array)
            .and_then(|a| {
                if a.len() == 3 {
                    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
                } else {
                    None
                }
            })
            .unwrap_or([0.0, 0.0, 0.0])
    } else {
        [0.0, 0.0, 0.0]
    };

    let mut elements_out: Vec<Value> = Vec::new();
    let mut referenced_families: BTreeSet<String> = BTreeSet::new();
    let mut referenced_project_door_types: BTreeSet<String> = BTreeSet::new();
    let mut referenced_project_window_types: BTreeSet<String> = BTreeSet::new();
    let mut face_hosted_families: BTreeSet<String> = BTreeSet::new();
    let mut cell_families = CellFamilies::default();
    let families_in = root.get("families").and_then(Value::as_object);
    let project_door_fam_name = pick_project_opening_family_name("door", families_in);
    let project_window_fam_name = pick_project_opening_family_name("window", families_in);
    let mut diagnostics_out: Vec<Value> =
        curtain_types.as_ref().map(|c| c.warnings.clone()).unwrap_or_default();
    let slab_type_thick_mm = crate::shafts::build_slab_thickness_map(root);
    let level_elev_by_guid: HashMap<String, f64> = levels_by_guid
        .iter()
        .map(|(g, l)| (g.clone(), l.elevation))
        .collect();
    let model_shafts = crate::shafts::collect_shafts(
        &sorted_entries,
        &level_elev_by_guid,
        default_level_elev,
        [origin_shift[0], origin_shift[1]],
    );
    if !unsupported_location_lines.is_empty() {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_WALL_LOCATION_LINE",
            "message": format!(
                "{} wall(s) are drawn by a face or core line in BIMCraft, but are placed with that line as their centreline (bimcraft_id: {}).",
                unsupported_location_lines.len(),
                unsupported_location_lines.join(", ")
            ),
            "metrics": { "bimcraft_ids": unsupported_location_lines }
        }));
    }
    let mut skipped_non_model = 0usize;
    let mut skipped_nested_elements = 0usize;
    let mut skipped_unsupported_3d: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unenclosed_rooms: Vec<Value> = Vec::new();
    let mut unenclosed_areas: Vec<Value> = Vec::new();

    for (id_str, el) in &sorted_entries {
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();

        // Always include levels & walls referenced by selected items if filter is active
        if let Some(filter) = only_ids {
            if !filter.contains(*id_str) && cat != "level" && cat != "wall" {
                continue;
            }
        }

        let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
        let slug = short_guid_slug(guid, id_str);
        let (rt_sync_key, rt_unique_id) = extract_roundtrip_identity(el, &guid_to_name);

        match cat.as_str() {
            "level" => {
                let info = &levels_by_guid[guid];
                let mut obj = Map::new();
                obj.insert("sync_key".to_string(), json!(info.sync_key));
                obj.insert("kind".to_string(), json!("level"));
                obj.insert("name".to_string(), json!(info.name));
                obj.insert("elevation".to_string(), json!(info.elevation - origin_shift[2]));
                attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                obj.insert(
                    "extensions".to_string(),
                    json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                );
                elements_out.push(Value::Object(obj));
            }
            "grid" => {
                if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end")))
                {
                    let name = el.get("name").and_then(Value::as_str).unwrap_or(id_str);
                    let sk = grid_keys_by_guid
                        .get(guid)
                        .cloned()
                        .or(rt_sync_key)
                        .unwrap_or_else(|| format!("bimcraft/grid/{}", stable_datum_slug(name)));
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("grid"));
                    obj.insert("name".to_string(), json!(name));
                    obj.insert(
                        "curve".to_string(),
                        json!({
                            "type": "line",
                            "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], 0.0],
                            "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], 0.0],
                        }),
                    );
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "wall" => {
                if get_point2(el.get("start")).is_some() && get_point2(el.get("end")).is_some() {
                    let winfo = &walls_by_guid[guid];
                    let (s, e) = (winfo.start, winfo.end);
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .or_else(|| (!type_guid.is_empty()).then(|| type_guid.to_string()))
                        .unwrap_or_else(|| "Generic - 200mm".to_string());
                    let top_level_info = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .and_then(|g| levels_by_guid.get(g));
                    let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let base_z = winfo.level_elev + base_offset;
                    let (height, bad_height) = resolve_bimc_height(el, base_z, &levels_by_guid, 3000.0);
                    if let Some(raw_h) = bad_height {
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_NON_POSITIVE_HEIGHT",
                            "message": format!(
                                "Wall {} ({}) has non-positive height ({:.3} mm); skipped.",
                                id_str, winfo.sync_key, raw_h
                            ),
                            "metrics": {
                                "kind": "wall",
                                "sync_key": winfo.sync_key,
                                "bimcraft_id": id_str,
                                "height_mm": raw_h,
                            }
                        }));
                        continue;
                    }
                    let z = base_z - origin_shift[2];

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(winfo.sync_key));
                    obj.insert("kind".to_string(), json!("wall"));
                    obj.insert("name".to_string(), json!(format!("Wall {}", id_str)));
                    obj.insert("level".to_string(), json!(winfo.level_name));
                    if let Some(tl) = top_level_info {
                        obj.insert("top_level".to_string(), json!(tl.name));
                    }
                    obj.insert("top_offset".to_string(), json!(top_offset));
                    obj.insert("height".to_string(), json!(height));
                    obj.insert("base_offset".to_string(), json!(base_offset));
                    obj.insert("top_offset".to_string(), json!(top_offset));
                    obj.insert("type_name".to_string(), json!(type_name));
                    let bimc_join = el.get("join").and_then(Value::as_bool).unwrap_or(true);
                    let is_panel_wall = el.get("panel_of").is_some_and(|v| !v.is_null());
                    if bimc_join && !is_panel_wall && !curtain_plans.contains_key(guid) {
                        obj.insert("join_ends".to_string(), json!(true));
                    }
                    let arc_opt = Arc2d::from_start_end_turn(s, e, winfo.arc_deg);
                    if let Some(arc) = arc_opt {
                        let m = arc.mid();
                        obj.insert(
                            "curve".to_string(),
                            json!({
                                "type": "arc",
                                "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], z],
                                "mid": [m[0] - origin_shift[0], m[1] - origin_shift[1], z],
                                "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], z],
                            }),
                        );
                    } else {
                        obj.insert(
                            "curve".to_string(),
                            json!({
                                "type": "line",
                                "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], z],
                                "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], z],
                            }),
                        );
                    }

                    if let Some(plan) = curtain_plans.get(guid) {
                        obj.insert("curtain".to_string(), plan.spec.clone());
                        if !plan.notes.is_empty() {
                            diagnostics_out.push(json!({
                                "filter": "bimmux-bimcraft",
                                "level": "warn",
                                "code": "BIMCRAFT_CURTAIN_SIMPLIFIED",
                                "message": format!("Curtain wall {}: {}.", id_str, plan.notes.join("; ")),
                                "metrics": { "bimcraft_id": id_str, "notes": plan.notes }
                            }));
                        }
                    }

                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    split_curtain_part_params(&mut obj, root);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    let mut wall_ext = json!({ "bimcraft_id": id_str, "bimcraft_guid": guid });
                    if let Some(sl) = el
                        .get("slant")
                        .and_then(Value::as_f64)
                        .filter(|s| s.is_finite() && s.abs() > 1e-6)
                    {
                        wall_ext["bimcraft_slant"] = json!(sl);
                    }
                    if !bimc_join {
                        wall_ext["bimcraft_join"] = json!(false);
                    }
                    if let Some(edits) = obj
                        .get("curtain")
                        .and_then(|spec| crate::curtain_source::wall_edits(root, el, spec))
                    {
                        wall_ext[crate::curtain_source::WALL_KEY] = edits;
                    }
                    obj.insert("extensions".to_string(), wall_ext);
                    elements_out.push(Value::Object(obj));
                }
            }
            "floor" | "roof" | "ceiling" => {
                let pts: Vec<[f64; 2]> = el
                    .get("boundary")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|p| get_point2(Some(p)))
                            .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                            .collect()
                    })
                    .unwrap_or_default();
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                let offset = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                let z = lvl_elev + offset - origin_shift[2];
                let existing_openings: Vec<Vec<[f64; 2]>> = el
                    .get("openings")
                    .and_then(Value::as_array)
                    .map(|openings| {
                        openings
                            .iter()
                            .filter_map(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|p| get_point2(Some(p)))
                                    .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                                    .collect::<Vec<[f64; 2]>>()
                            })
                            .filter(|r| r.len() >= 3)
                            .collect()
                    })
                    .unwrap_or_default();
                let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                let type_name = guid_to_name
                    .get(type_guid)
                    .cloned()
                    .unwrap_or_else(|| {
                        if !type_guid.is_empty() {
                            type_guid.to_string()
                        } else {
                            format!("Generic - {}", cat)
                        }
                    });
                let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/{}/{}", cat, slug));
                let slab_thick = crate::shafts::resolve_bimc_slab_thickness(
                    &slab_type_thick_mm,
                    &guid_to_name,
                    &cat,
                    type_guid,
                );
                let slab_z = crate::shafts::slab_z_spec_from_bimc(
                    &cat,
                    el,
                    lvl_elev,
                    offset,
                    slab_thick,
                    &pts,
                    [origin_shift[0], origin_shift[1]],
                );
                let cut_result =
                    crate::shafts::cut_slab_by_shafts(&pts, &existing_openings, slab_z, &model_shafts);
                let (parts_to_emit, shaft_guids): (Vec<crate::shafts::CutSlabPart>, Vec<String>) =
                    match cut_result {
                        crate::shafts::SlabCutResult::Unchanged => (
                            vec![crate::shafts::CutSlabPart {
                                boundary: pts,
                                openings: existing_openings,
                            }],
                            Vec::new(),
                        ),
                        crate::shafts::SlabCutResult::Cut {
                            parts,
                            shaft_guids,
                            had_touching_loops,
                        } => {
                            crate::shafts::push_shaft_cut_diagnostics(
                                &mut diagnostics_out,
                                &cat,
                                id_str,
                                &sk,
                                parts.len(),
                                had_touching_loops,
                                &shaft_guids,
                            );
                            (parts, shaft_guids)
                        }
                    };
                let split_count = parts_to_emit.len();
                for (part_idx, part) in parts_to_emit.into_iter().enumerate() {
                    if let Some(loop_curves) = polygon_to_curve_loop(&part.boundary, z) {
                        let part_sk = if part_idx == 0 {
                            sk.clone()
                        } else {
                            format!("{}/part_{}", sk, part_idx + 1)
                        };
                        let mut obj = Map::new();
                        obj.insert("sync_key".to_string(), json!(part_sk));
                        obj.insert("kind".to_string(), json!(cat));
                        obj.insert("name".to_string(), json!(format!("{} {}", cat, id_str)));
                        obj.insert("level".to_string(), json!(lvl_name));
                        obj.insert("offset".to_string(), json!(offset));
                        obj.insert("type_name".to_string(), json!(type_name));
                        obj.insert("boundary".to_string(), Value::Array(loop_curves));
                        if cat == "floor" {
                            let is_structural = el
                                .get("structural")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            obj.insert("structural".to_string(), json!(is_structural));
                        }
                        if cat == "roof" {
                            if let Some(slope) = el.get("slope").and_then(Value::as_f64) {
                                if (0.0..90.0).contains(&slope) {
                                    obj.insert("slope_deg".to_string(), json!(slope));
                                }
                            }
                        }
                        let mut out_ops = Vec::new();
                        for opts in &part.openings {
                            if let Some(op_loop) = polygon_to_curve_loop(opts, z) {
                                out_ops.push(Value::Array(op_loop));
                            }
                        }
                        if !out_ops.is_empty() {
                            obj.insert("openings".to_string(), Value::Array(out_ops));
                        }
                        attach_bimcraft_params(&mut obj, el, &guid_to_name);
                        if part_idx == 0 {
                            attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                        }
                        let mut ext = json!({ "bimcraft_id": id_str, "bimcraft_guid": guid });
                        if cat == "roof" {
                            if let Some(ov) = el
                                .get("overhang")
                                .and_then(Value::as_f64)
                                .filter(|v| v.is_finite() && v.abs() > 1e-6)
                            {
                                ext["bimcraft_roof_overhang"] = json!(ov);
                            }
                            if el.get("gable").and_then(Value::as_bool) == Some(true) {
                                ext["bimcraft_roof_gable"] = json!(true);
                            }
                            if let Some(gs) = el
                                .get("gables")
                                .and_then(Value::as_array)
                                .filter(|a| !a.is_empty())
                            {
                                ext["bimcraft_roof_gables"] = Value::Array(gs.clone());
                            }
                            if let Some(sls) = el
                                .get("slopes")
                                .and_then(Value::as_array)
                                .filter(|a| !a.is_empty())
                            {
                                ext["bimcraft_roof_slopes"] = Value::Array(sls.clone());
                            }
                            if let Some(cs) = el
                                .get("courtyards")
                                .and_then(Value::as_array)
                                .filter(|a| !a.is_empty())
                            {
                                let shifted: Vec<Value> = cs
                                    .iter()
                                    .filter_map(Value::as_array)
                                    .map(|ring| {
                                        Value::Array(
                                            ring.iter()
                                                .filter_map(|p| get_point2(Some(p)))
                                                .map(|p| {
                                                    json!([
                                                        p[0] - origin_shift[0],
                                                        p[1] - origin_shift[1]
                                                    ])
                                                })
                                                .collect(),
                                        )
                                    })
                                    .collect();
                                if !shifted.is_empty() {
                                    ext["bimcraft_roof_courtyards"] = Value::Array(shifted);
                                }
                            }
                        }
                        if !shaft_guids.is_empty() {
                            ext["bimcraft_shaft_cuts"] = json!(shaft_guids);
                        }
                        if split_count > 1 {
                            ext["bimcraft_split_part"] = json!(part_idx);
                            ext["bimcraft_split_count"] = json!(split_count);
                        }
                        obj.insert("extensions".to_string(), ext);
                        elements_out.push(Value::Object(obj));
                    }
                }
            }
            "toposolid" => {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                crate::toposolid::read_toposolid(
                    crate::toposolid::ReadToposolidCtx {
                        root,
                        id_str,
                        guid,
                        slug: &slug,
                        el,
                        lvl_name: &lvl_name,
                        lvl_elev,
                        origin_shift,
                        rt_sync_key,
                        rt_unique_id,
                        guid_to_name: &guid_to_name,
                        slab_type_thick_mm: &slab_type_thick_mm,
                        model_shafts: &model_shafts,
                        polygon_to_curve_loop,
                        attach_params: attach_bimcraft_params,
                        attach_adoption_hint: attach_revit_adoption_hint,
                    },
                    &mut elements_out,
                    &mut diagnostics_out,
                );
            }
            "door" | "window" => {
                let host_guid = el.get("host").and_then(Value::as_str).unwrap_or("");
                let cell_ref = el.get("cell").and_then(|c| {
                    Some((c.get("column")?.as_i64()?, c.get("row")?.as_i64()?))
                });
                let cell = cell_ref.and_then(|(c, r)| curtain_plans.get(host_guid)?.cell(c, r));
                if let (Some((c, r)), None) = (cell_ref, cell) {
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_CURTAIN_CELL_NOT_FOUND",
                        "message": format!("Skipped {} {}: its curtain wall has no cell column {}, row {}.", cat, id_str, c, r),
                        "metrics": { "bimcraft_id": id_str, "column": c, "row": r }
                    }));
                    continue;
                }
                if let Some(wall) = walls_by_guid.get(host_guid) {
                    let (px, py, ux, uy) =
                        if let Some(arc) = Arc2d::from_start_end_turn(wall.start, wall.end, wall.arc_deg) {
                            let offset = cell
                                .map(|c| c.left + c.width * 0.5)
                                .or_else(|| {
                                    el.get("offset")
                                        .and_then(Value::as_f64)
                                        .map(|o| o * wall.loc_to_mid_ratio)
                                })
                                .unwrap_or(arc.arc_length() * 0.5);
                            let (pt, tang) = arc.point_and_tangent_at_offset(offset);
                            (
                                pt[0] - origin_shift[0],
                                pt[1] - origin_shift[1],
                                tang[0],
                                tang[1],
                            )
                        } else {
                            let dx = wall.end[0] - wall.start[0];
                            let dy = wall.end[1] - wall.start[1];
                            let len = dx.hypot(dy).max(1e-6);
                            let ux = dx / len;
                            let uy = dy / len;
                            let offset = cell
                                .map(|c| c.left + c.width * 0.5)
                                .or_else(|| el.get("offset").and_then(Value::as_f64))
                                .unwrap_or(len * 0.5);
                            (
                                wall.start[0] + ux * offset - origin_shift[0],
                                wall.start[1] + uy * offset - origin_shift[1],
                                ux,
                                uy,
                            )
                        };
                    let fam_guid = el.get("family").and_then(Value::as_str).unwrap_or("");
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let explicit_fam_name = if !fam_guid.is_empty() {
                        guid_to_name.get(fam_guid).cloned().or_else(|| {
                            families_in
                                .and_then(|f| f.contains_key(fam_guid).then(|| fam_guid.to_string()))
                        })
                    } else {
                        None
                    };
                    let raw_type = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .or_else(|| {
                            if cat == "door" {
                                project_door_type_by_guid.get(type_guid).cloned()
                            } else {
                                project_window_type_by_guid.get(type_guid).cloned()
                            }
                        })
                        .or_else(|| (!type_guid.is_empty()).then(|| type_guid.to_string()))
                        .unwrap_or_else(|| "Default".to_string());

                    let proj_opening = if explicit_fam_name.is_none() && cell.is_none() {
                        let map = if cat == "door" {
                            &project_door_types
                        } else {
                            &project_window_types
                        };
                        map.get(&raw_type).map(|spec| (raw_type.clone(), spec))
                    } else {
                        None
                    };

                    let sill = cell
                        .map(|c| c.bottom)
                        .or_else(|| el.get("sill").and_then(Value::as_f64))
                        .or_else(|| proj_opening.as_ref().and_then(|(_, spec)| spec.sill_mm))
                        .unwrap_or(0.0);
                    let sill_above_level = wall.base_offset + sill;
                    let pz = wall.level_elev + sill_above_level - origin_shift[2];

                    let (fam_name, type_name, is_project_opening) =
                        if let Some((ref pt_name, _)) = proj_opening {
                            let synth_fam = if cat == "door" {
                                referenced_project_door_types.insert(pt_name.clone());
                                project_door_fam_name.clone()
                            } else {
                                referenced_project_window_types.insert(pt_name.clone());
                                project_window_fam_name.clone()
                            };
                            (synth_fam, pt_name.clone(), true)
                        } else {
                            let fname = explicit_fam_name.unwrap_or_else(|| {
                                if cat == "door" {
                                    "Single Door".to_string()
                                } else {
                                    "Fixed Window".to_string()
                                }
                            });
                            let tname = strip_family_prefix(&fname, &raw_type).to_string();
                            (fname, tname, false)
                        };

                    // ARC-135: a door/window family without forms in a plain straight wall is a plain opening.
                    let is_plain_straight_wall = !is_project_opening
                        && cell.is_none()
                        && !curtain_plans.contains_key(host_guid)
                        && Arc2d::from_start_end_turn(wall.start, wall.end, wall.arc_deg).is_none();
                    if is_plain_straight_wall {
                        if let Some(fam_val) = families_in.and_then(|f| f.get(&fam_name)) {
                            if is_plain_opening_family(fam_val) {
                                if let Some((width, height)) = resolve_opening_width_height(
                                    fam_val,
                                    &fam_name,
                                    &raw_type,
                                    &type_name,
                                    el,
                                    &guid_to_name,
                                ) {
                                    let hw = width * 0.5;
                                    let p0 = [px - ux * hw, py - uy * hw, pz];
                                    let p1 = [px + ux * hw, py + uy * hw, pz];
                                    let p2 = [px + ux * hw, py + uy * hw, pz + height];
                                    let p3 = [px - ux * hw, py - uy * hw, pz + height];
                                    let boundary = json!([
                                        { "type": "line", "start": p0, "end": p1 },
                                        { "type": "line", "start": p1, "end": p2 },
                                        { "type": "line", "start": p2, "end": p3 },
                                        { "type": "line", "start": p3, "end": p0 },
                                    ]);
                                    let sk = rt_sync_key
                                        .unwrap_or_else(|| format!("bimcraft/opening/{}", slug));
                                    let mut obj = Map::new();
                                    obj.insert("sync_key".to_string(), json!(sk));
                                    obj.insert("kind".to_string(), json!("opening"));
                                    obj.insert(
                                        "name".to_string(),
                                        json!(format!("{} {}", fam_name, type_name)),
                                    );
                                    obj.insert("host_sync_key".to_string(), json!(wall.sync_key));
                                    obj.insert("boundary".to_string(), boundary);
                                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                                    let mut open_ext = json!({
                                        "bimcraft_id": id_str,
                                        "bimcraft_guid": guid,
                                        "bimcraft_category": cat,
                                        "bimcraft_family": fam_name,
                                        "bimcraft_type": type_name
                                    });
                                    if el.get("flip_facing").and_then(Value::as_bool) == Some(true)
                                    {
                                        open_ext["bimcraft_flip_facing"] = json!(true);
                                    }
                                    if el.get("flip_hand").and_then(Value::as_bool) == Some(true) {
                                        open_ext["bimcraft_flip_hand"] = json!(true);
                                    }
                                    if el.get("slanted").and_then(Value::as_bool) == Some(true) {
                                        open_ext["bimcraft_slanted"] = json!(true);
                                    }
                                    obj.insert("extensions".to_string(), open_ext);
                                    elements_out.push(Value::Object(obj));
                                    continue;
                                }
                            }
                        }
                    }

                    let orig_cell_fam_type = cell
                        .is_some()
                        .then(|| (fam_name.clone(), type_name.clone()));
                    let (fam_name, type_name) = match (cell, curtain_plans.get(host_guid)) {
                        (Some(c), Some(plan)) => {
                            let fam_val = families_in.and_then(|f| f.get(&fam_name));
                            cell_families.add(&fam_name, fam_val, &type_name, &c, plan.thickness)
                        }
                        _ => {
                            if !is_project_opening {
                                referenced_families.insert(fam_name.clone());
                            }
                            (fam_name, type_name)
                        }
                    };
                    let fam_ref = format!("{}/{}", source_id, sanitize_key_token(&fam_name));

                    let flip_facing = el.get("flip_facing").and_then(Value::as_bool).unwrap_or(false);
                    let flip_hand = el.get("flip_hand").and_then(Value::as_bool).unwrap_or(false);
                    // Wall exterior normal is left of start->end = (-uy, ux)
                    let f_sign = if flip_facing { -1.0 } else { 1.0 };
                    let h_sign = if flip_hand { -1.0 } else { 1.0 };
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/{}/{}", cat, slug));

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("family_instance"));
                    obj.insert("name".to_string(), json!(format!("{} {}", fam_name, type_name)));
                    obj.insert("family_ref".to_string(), json!(fam_ref));
                    obj.insert("type_ref".to_string(), json!(type_name));
                    obj.insert("family_name".to_string(), json!(fam_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert("level".to_string(), json!(wall.level_name));
                    obj.insert("host_sync_key".to_string(), json!(wall.sync_key));
                    obj.insert("location".to_string(), json!([px, py, pz]));
                    if let Some(c) = cell {
                        obj.insert("cell".to_string(), json!({ "column": c.column, "row": c.row }));
                    } else {
                        obj.insert("sill_height".to_string(), json!(sill_above_level));
                    }
                    obj.insert("facing".to_string(), json!([-uy * f_sign, ux * f_sign, 0.0]));
                    obj.insert("hand".to_string(), json!([ux * h_sign, uy * h_sign, 0.0]));
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    let mut op_ext = json!({
                        "bimcraft_id": id_str,
                        "bimcraft_guid": guid,
                        "bimcraft_category": cat
                    });
                    if is_project_opening {
                        op_ext["bimcraft_project_type"] = json!(true);
                        if let Some(op_s) = proj_opening
                            .as_ref()
                            .and_then(|(_, spec)| spec.operation.as_deref())
                        {
                            op_ext["bimcraft_operation"] = json!(op_s);
                        }
                    }
                    if let Some((orig_fam, orig_ty)) = orig_cell_fam_type {
                        op_ext["bimcraft_family"] = json!(orig_fam);
                        op_ext["bimcraft_type"] = json!(orig_ty);
                    }
                    if el.get("slanted").and_then(Value::as_bool) == Some(true) {
                        op_ext["bimcraft_slanted"] = json!(true);
                    }
                    obj.insert("extensions".to_string(), op_ext);
                    elements_out.push(Value::Object(obj));
                }
            }
            "component" => {
                let adaptive_pts = extract_component_adaptive_points(el, origin_shift);
                let at_opt = get_point2(el.get("at"));
                if at_opt.is_some() || !adaptive_pts.is_empty() {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let offset = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let angle = el.get("angle").and_then(Value::as_f64).unwrap_or(0.0);

                    let fam_guid = el.get("family").and_then(Value::as_str).unwrap_or("");
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let fam_name = guid_to_name
                        .get(fam_guid)
                        .cloned()
                        .or_else(|| el.get("family").and_then(Value::as_str).filter(|s| !s.contains('-')).map(str::to_string))
                        .unwrap_or_else(|| "GenericComponent".to_string());
                    let raw_type = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .or_else(|| el.get("type").and_then(Value::as_str).filter(|s| !s.contains('-')).map(str::to_string))
                        .unwrap_or_else(|| "Default".to_string());
                    let type_name = strip_family_prefix(&fam_name, &raw_type).to_string();
                    let fam_ref = format!("{}/{}", source_id, sanitize_key_token(&fam_name));
                    referenced_families.insert(fam_name.clone());

                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/comp/{}", slug));
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("family_instance"));
                    obj.insert("name".to_string(), json!(format!("{} {}", fam_name, type_name)));
                    obj.insert("family_ref".to_string(), json!(fam_ref));
                    obj.insert("type_ref".to_string(), json!(type_name));
                    obj.insert("family_name".to_string(), json!(fam_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert("level".to_string(), json!(lvl_name));

                    if !adaptive_pts.is_empty() {
                        obj.insert("adaptive_points".to_string(), json!(adaptive_pts));
                    } else if let Some(at) = at_opt {
                        obj.insert(
                            "location".to_string(),
                            json!([
                                at[0] - origin_shift[0],
                                at[1] - origin_shift[1],
                                lvl_elev + offset - origin_shift[2]
                            ]),
                        );
                        obj.insert("rotation_deg".to_string(), json!(angle));
                    }

                    // HostRef::Face support (`host: { host: { face: { element, face } }, uv, offset }` or direct `{ face: ... }`)
                    if let Some((host_guid, face_role, uv, host_offset)) = extract_component_face_host(el) {
                        if let Some(host_sk) = host_sync_keys_by_guid.get(&host_guid) {
                            face_hosted_families.insert(fam_name.clone());
                            obj.insert("host_sync_key".to_string(), json!(host_sk));
                            let mut hf = Map::new();
                            hf.insert("face".to_string(), json!(face_role));
                            if let Some(uv_arr) = uv {
                                hf.insert("uv".to_string(), json!(uv_arr));
                            }
                            if host_offset.abs() > 1e-6 {
                                hf.insert("offset".to_string(), json!(host_offset));
                            }
                            obj.insert("host_face".to_string(), Value::Object(hf));
                        }
                    }

                    if el.get("mirrored").and_then(Value::as_bool).unwrap_or(false) {
                        obj.insert("mirrored".to_string(), json!(true));
                    }
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid, "bimcraft_category": "component" }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "column" | "structuralcolumn" => {
                if let Some(at) = get_point2(el.get("at")) {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let top_level_info = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .and_then(|g| levels_by_guid.get(g));
                    let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let base_z = lvl_elev + base_offset;
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/col/{}", slug));
                    let (height, bad_height) = resolve_bimc_height(el, base_z, &levels_by_guid, 3000.0);
                    if let Some(raw_h) = bad_height {
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_NON_POSITIVE_HEIGHT",
                            "message": format!(
                                "Column {} ({}) has non-positive height ({:.3} mm); skipped.",
                                id_str, sk, raw_h
                            ),
                            "metrics": {
                                "kind": "column",
                                "sync_key": sk,
                                "bimcraft_id": id_str,
                                "height_mm": raw_h,
                            }
                        }));
                        continue;
                    }
                    let angle = el.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .or_else(|| {
                            (!type_guid.is_empty()
                                && (structural_column_type_dims_mm.contains_key(type_guid)
                                    || column_type_dims_mm.contains_key(type_guid)))
                            .then(|| type_guid.to_string())
                        })
                        .unwrap_or_else(|| "Rectangular 400 x 400".to_string());

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("column"));
                    obj.insert("name".to_string(), json!(format!("Column {}", id_str)));
                    obj.insert("level".to_string(), json!(lvl_name));
                    if let Some(tl) = top_level_info {
                        obj.insert("top_level".to_string(), json!(tl.name));
                    }
                    obj.insert("top_offset".to_string(), json!(top_offset));
                    obj.insert("height".to_string(), json!(height));
                    obj.insert("rotation_deg".to_string(), json!(angle));
                    obj.insert("type_name".to_string(), json!(type_name));
                    let col_dims = if cat == "structuralcolumn" {
                        structural_column_type_dims_mm
                            .get(type_guid)
                            .or_else(|| structural_column_type_dims_mm.get(&type_name))
                            .or_else(|| column_type_dims_mm.get(type_guid))
                            .or_else(|| column_type_dims_mm.get(&type_name))
                    } else {
                        column_type_dims_mm
                            .get(type_guid)
                            .or_else(|| column_type_dims_mm.get(&type_name))
                            .or_else(|| structural_column_type_dims_mm.get(type_guid))
                            .or_else(|| structural_column_type_dims_mm.get(&type_name))
                    };
                    let mut col_is_round = false;
                    if let Some(&(cw, cd, is_round)) = col_dims {
                        obj.insert("width_mm".to_string(), json!(cw));
                        obj.insert("depth_mm".to_string(), json!(cd));
                        col_is_round = is_round;
                    } else {
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_COLUMN_SIZE_UNKNOWN",
                            "message": format!(
                                "Column '{}' (bimcraft_id: {}, type: '{}') has no section width/depth in project types.",
                                sk, id_str, type_name
                            ),
                            "metrics": {
                                "sync_key": sk,
                                "bimcraft_id": id_str,
                                "category": cat,
                                "type_name": type_name,
                            }
                        }));
                    }
                    obj.insert("structural".to_string(), json!(cat == "structuralcolumn"));
                    obj.insert(
                        "base_point".to_string(),
                        json!([
                            at[0] - origin_shift[0],
                            at[1] - origin_shift[1],
                            lvl_elev + base_offset - origin_shift[2]
                        ]),
                    );
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    let mut col_ext = json!({ "bimcraft_id": id_str, "bimcraft_guid": guid });
                    if col_is_round {
                        col_ext["bimcraft_round"] = json!(true);
                    }
                    obj.insert("extensions".to_string(), col_ext);
                    elements_out.push(Value::Object(obj));
                }
            }
            "beam" => {
                if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end")))
                {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let z0 = lvl_elev + el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) - origin_shift[2];
                    let z1 = lvl_elev
                        + el.get("end_offset")
                            .and_then(Value::as_f64)
                            .unwrap_or_else(|| el.get("offset").and_then(Value::as_f64).unwrap_or(0.0))
                        - origin_shift[2];
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| "Steel Beam".to_string());
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/beam/{}", slug));

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("beam"));
                    obj.insert("name".to_string(), json!(format!("Beam {}", id_str)));
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert(
                        "curve".to_string(),
                        json!({
                            "type": "line",
                            "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], z0],
                            "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], z1],
                        }),
                    );
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "pipe" | "duct" | "cabletray" | "conduit" => {
                if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end")))
                {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let off0 = el.get("offset").and_then(Value::as_f64).unwrap_or(2600.0);
                    let off1 = el.get("end_offset").and_then(Value::as_f64).unwrap_or(off0);
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| "Default".to_string());
                    let ir_kind = if cat == "cabletray" { "cable_tray" } else { cat.as_str() };
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/{}/{}", ir_kind, slug));

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!(ir_kind));
                    obj.insert("name".to_string(), json!(format!("{} {}", ir_kind, id_str)));
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    if let Some(sys) = el.get("system").and_then(Value::as_str) {
                        if !sys.is_empty() {
                            obj.insert("system_type".to_string(), json!(sys));
                        }
                    }
                    if let Some(diam) = el.get("diameter").and_then(Value::as_f64) {
                        if diam > 0.0 {
                            obj.insert("diameter_mm".to_string(), json!(diam));
                        }
                    }
                    obj.insert(
                        "curve".to_string(),
                        json!({
                            "type": "line",
                            "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], lvl_elev + off0 - origin_shift[2]],
                            "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], lvl_elev + off1 - origin_shift[2]],
                        }),
                    );
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "room" => {
                if let Some(pt) = get_point2(el.get("point")) {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/room/{}", slug));
                    let room_name = el.get("name").and_then(Value::as_str).unwrap_or("Room");
                    let room_num = el.get("number").and_then(Value::as_str).unwrap_or(id_str);
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("room"));
                    obj.insert("name".to_string(), json!(room_name));
                    obj.insert("number".to_string(), json!(room_num));
                    if let Some(t_ref) = el.get("type").and_then(Value::as_str) {
                        let t_name = guid_to_name
                            .get(t_ref)
                            .map(String::as_str)
                            .unwrap_or(t_ref);
                        if !t_name.is_empty() {
                            obj.insert("type_name".to_string(), json!(t_name));
                        }
                    }
                    obj.insert("level".to_string(), json!(lvl_name));
                    let z_base = lvl_elev + el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    obj.insert(
                        "location".to_string(),
                        json!([
                            pt[0] - origin_shift[0],
                            pt[1] - origin_shift[1],
                            z_base - origin_shift[2]
                        ]),
                    );

                    // Compute exact enclosed room polygon & net area from surrounding walls + roomseparators
                    let enclosed = room_bounds_by_level.get(lvl_guid).and_then(|segs| {
                        compute_room_boundary_polygon(pt, segs, room_area_at_finish).or_else(|| {
                            if room_area_at_finish {
                                compute_room_boundary_polygon(pt, segs, false)
                            } else {
                                None
                            }
                        })
                    });
                    if let Some((poly_xy, area_m2)) = enclosed {
                        let rounded_a = (area_m2 * 1000.0).round() / 1000.0;
                        obj.insert("area_m2".to_string(), json!(rounded_a));
                        let arc_circles = room_arcs_by_level
                            .get(lvl_guid)
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        if let Some(loop_curves) = room_polygon_to_curve_loop(
                            &poly_xy,
                            z_base - origin_shift[2],
                            origin_shift,
                            arc_circles,
                        ) {
                            obj.insert("boundary".to_string(), Value::Array(loop_curves));
                        }

                        // Compute height & volume_m3 when upper limit / limit_offset yields positive height
                        let top_z = el
                            .get("top_level")
                            .and_then(Value::as_str)
                            .and_then(|tg| levels_by_guid.get(tg).map(|l| l.elevation))
                            .unwrap_or(lvl_elev)
                            + el.get("limit_offset").and_then(Value::as_f64).unwrap_or(2800.0);
                        let h_mm = top_z - z_base;
                        let h_m = h_mm * 0.001;
                        if h_m > 0.1 {
                            obj.insert("height".to_string(), json!(h_mm.round()));
                            let vol = (area_m2 * h_m * 1000.0).round() / 1000.0;
                            obj.insert("volume_m3".to_string(), json!(vol));
                        }
                    } else {
                        unenclosed_rooms.push(json!({
                            "sync_key": sk,
                            "bimcraft_id": id_str,
                            "name": room_name,
                            "number": room_num,
                            "level": lvl_name,
                        }));
                    }

                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "area" => {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                let z_base = lvl_elev + el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                let z_out = z_base - origin_shift[2];
                let area_name = el.get("name").and_then(Value::as_str).unwrap_or("Area");
                let area_num = el.get("number").and_then(Value::as_str).unwrap_or(id_str);
                let explicit_bnd = extract_points2_mm(el.get("boundary"));
                let pt_opt = get_point2(el.get("point"));
                if pt_opt.is_some() || explicit_bnd.len() >= 3 {
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/area/{}", slug));
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("area"));
                    obj.insert("name".to_string(), json!(area_name));
                    obj.insert("number".to_string(), json!(area_num));
                    obj.insert("level".to_string(), json!(lvl_name));

                    let mut scheme_name = el
                        .get("area_scheme")
                        .or_else(|| el.get("scheme"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    if let Some(t_ref) = el.get("type").and_then(Value::as_str) {
                        let t_name = guid_to_name
                            .get(t_ref)
                            .map(String::as_str)
                            .unwrap_or(t_ref)
                            .trim();
                        if !t_name.is_empty() {
                            obj.insert("type_name".to_string(), json!(t_name));
                            if scheme_name.is_none() {
                                scheme_name = Some(t_name.to_string());
                            }
                        }
                    }

                    let mut resolved_poly_xy: Option<Vec<[f64; 2]>> = None;
                    let mut resolved_area_m2: Option<f64> = el.get("area_m2").and_then(Value::as_f64).filter(|a| *a > 0.0);

                    if explicit_bnd.len() >= 3 {
                        let shifted: Vec<[f64; 2]> = explicit_bnd
                            .iter()
                            .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                            .collect();
                        let mut net_mm2 = polygon_area_xy_mm2(&explicit_bnd);
                        if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                            let mut out_ops = Vec::new();
                            for op in openings {
                                let opts = extract_points2_mm(Some(op));
                                if opts.len() >= 3 {
                                    net_mm2 = (net_mm2 - polygon_area_xy_mm2(&opts)).max(0.0);
                                    let shifted_op: Vec<[f64; 2]> = opts
                                        .iter()
                                        .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                                        .collect();
                                    if let Some(op_loop) = polygon_to_curve_loop(&shifted_op, z_out) {
                                        out_ops.push(Value::Array(op_loop));
                                    }
                                }
                            }
                            if !out_ops.is_empty() {
                                obj.insert("openings".to_string(), Value::Array(out_ops));
                            }
                        }
                        if let Some(loop_curves) = polygon_to_curve_loop(&shifted, z_out) {
                            obj.insert("boundary".to_string(), Value::Array(loop_curves));
                        }
                        if resolved_area_m2.is_none() && net_mm2 > 1.0 {
                            resolved_area_m2 = Some(net_mm2 * 1e-6);
                        }
                        resolved_poly_xy = Some(explicit_bnd);
                    } else if let Some(pt) = pt_opt {
                        let scheme_key = scheme_name
                            .as_deref()
                            .unwrap_or("")
                            .trim()
                            .to_lowercase();
                        let segs_opt = area_bounds_by_level_scheme
                            .get(&(lvl_guid.to_string(), scheme_key))
                            .or_else(|| {
                                area_bounds_by_level_scheme
                                    .get(&(lvl_guid.to_string(), String::new()))
                            })
                            .or_else(|| room_bounds_by_level.get(lvl_guid));
                        if let Some(segs) = segs_opt {
                            if let Some((poly_xy, area_m2)) =
                                compute_room_boundary_polygon(pt, segs, false)
                            {
                                let shifted: Vec<[f64; 2]> = poly_xy
                                    .iter()
                                    .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                                    .collect();
                                if let Some(loop_curves) = polygon_to_curve_loop(&shifted, z_out) {
                                    obj.insert("boundary".to_string(), Value::Array(loop_curves));
                                }
                                if resolved_area_m2.is_none() {
                                    resolved_area_m2 = Some(area_m2);
                                }
                                resolved_poly_xy = Some(poly_xy);
                            }
                        }
                    }

                    if let Some(pt) = pt_opt {
                        obj.insert(
                            "location".to_string(),
                            json!([pt[0] - origin_shift[0], pt[1] - origin_shift[1], z_out]),
                        );
                    } else if let Some(ref poly) = resolved_poly_xy {
                        if !poly.is_empty() {
                            let n = poly.len() as f64;
                            let cx = poly.iter().map(|p| p[0]).sum::<f64>() / n;
                            let cy = poly.iter().map(|p| p[1]).sum::<f64>() / n;
                            obj.insert(
                                "location".to_string(),
                                json!([cx - origin_shift[0], cy - origin_shift[1], z_out]),
                            );
                        }
                    }

                    if let Some(a) = resolved_area_m2 {
                        let rounded_a = (a * 1000.0).round() / 1000.0;
                        obj.insert("area_m2".to_string(), json!(rounded_a));
                    } else if !obj.contains_key("boundary") {
                        unenclosed_areas.push(json!({
                            "sync_key": sk,
                            "bimcraft_id": id_str,
                            "name": area_name,
                            "number": area_num,
                            "level": lvl_name,
                            "area_scheme": scheme_name.clone().unwrap_or_default(),
                        }));
                    }

                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    if scheme_name.is_none() {
                        scheme_name = obj
                            .get("parameters")
                            .and_then(Value::as_object)
                            .and_then(|pm| pm.get("AreaScheme").or_else(|| pm.get("area_scheme")))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(String::from);
                    }
                    if let Some(ref s_name) = scheme_name {
                        obj.insert("area_scheme".to_string(), json!(s_name));
                        let params_entry = obj
                            .entry("parameters".to_string())
                            .or_insert_with(|| Value::Object(Map::new()));
                        if let Some(pm) = params_entry.as_object_mut() {
                            pm.entry("AreaScheme".to_string())
                                .or_insert_with(|| json!(s_name));
                        }
                    }

                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "stair" => {
                let (
                    lvl_name,
                    lvl_elev,
                    base_offset,
                    top_offset,
                    top_lvl_name,
                    height,
                    width,
                    riser_count,
                    tread_depth,
                    waist_thickness,
                    flights,
                ) = extract_bimc_stair_flights(
                    el,
                    &levels_by_guid,
                    &guid_to_name,
                    &stair_type_waist_mm,
                    &default_level_name,
                    default_level_elev,
                );
                let sk = flight_hosts_by_guid
                    .get(guid)
                    .map(|f| f.sync_key.clone())
                    .or(rt_sync_key)
                    .unwrap_or_else(|| format!("bimcraft/stair/{}", slug));
                let z_base = lvl_elev + base_offset;
                let mut obj = Map::new();
                obj.insert("sync_key".to_string(), json!(sk));
                obj.insert("kind".to_string(), json!("stair"));
                obj.insert(
                    "name".to_string(),
                    json!(el.get("name").and_then(Value::as_str).unwrap_or("Stair")),
                );
                obj.insert("level".to_string(), json!(lvl_name));
                if let Some(tl) = top_lvl_name {
                    obj.insert("top_level".to_string(), json!(tl));
                }
                if base_offset.abs() > 1e-6 {
                    obj.insert("base_offset".to_string(), json!(base_offset));
                }
                if top_offset.abs() > 1e-6 {
                    obj.insert("top_offset".to_string(), json!(top_offset));
                }
                obj.insert("height".to_string(), json!(height));
                obj.insert("width".to_string(), json!(width));
                obj.insert("riser_count".to_string(), json!(riser_count));
                obj.insert("tread_depth".to_string(), json!(tread_depth));
                obj.insert("waist_thickness".to_string(), json!(waist_thickness));
                if let Some(ar) = el.get("auto_railings").and_then(Value::as_bool) {
                    obj.insert("auto_railings".to_string(), json!(ar));
                }
                if let Some(tg) = el.get("type").and_then(Value::as_str) {
                    if let Some(tn) = guid_to_name.get(tg) {
                        obj.insert("type_name".to_string(), json!(tn));
                    }
                }

                let st_layout = crate::railings::extract_bimc_stair_layout(
                    el,
                    z_base,
                    height,
                    width,
                    riser_count,
                    tread_depth,
                    &flights,
                );
                let flights = st_layout.flights;

                if st_layout.is_bimc_landings {
                    let mut ir_runs = Vec::with_capacity(flights.len());
                    for (ri, (p0, p1, rw)) in flights.iter().enumerate() {
                        let rc = st_layout.run_risers.get(ri).copied().unwrap_or(1);
                        let s = [
                            p0[0] - origin_shift[0],
                            p0[1] - origin_shift[1],
                            p0[2] - origin_shift[2],
                        ];
                        let e = [
                            p1[0] - origin_shift[0],
                            p1[1] - origin_shift[1],
                            p0[2] - origin_shift[2],
                        ];
                        ir_runs.push(json!({
                            "type": "straight",
                            "start": s,
                            "end": e,
                            "width": rw,
                            "riser_count": rc,
                            "base_elevation": p0[2] - origin_shift[2]
                        }));
                    }
                    if !ir_runs.is_empty() {
                        obj.insert("runs".to_string(), Value::Array(ir_runs));
                    }
                    let mut ir_landings = Vec::with_capacity(st_layout.landings.len());
                    for (ring, elev) in &st_layout.landings {
                        if ring.len() >= 3 {
                            let mut bnd = Vec::with_capacity(ring.len());
                            for i in 0..ring.len() {
                                let a = ring[i];
                                let b = ring[(i + 1) % ring.len()];
                                bnd.push(json!({
                                    "type": "line",
                                    "start": [
                                        a[0] - origin_shift[0],
                                        a[1] - origin_shift[1],
                                        elev - origin_shift[2]
                                    ],
                                    "end": [
                                        b[0] - origin_shift[0],
                                        b[1] - origin_shift[1],
                                        elev - origin_shift[2]
                                    ]
                                }));
                            }
                            ir_landings.push(json!({
                                "elevation": elev - origin_shift[2],
                                "thickness": waist_thickness,
                                "boundary": bnd
                            }));
                        }
                    }
                    if !ir_landings.is_empty() {
                        obj.insert("landings".to_string(), Value::Array(ir_landings));
                    }
                } else if let Some(raw_runs) = el.get("runs").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                    let mut ir_runs = Vec::with_capacity(raw_runs.len());
                    for (ri, run) in raw_runs.iter().enumerate() {
                        let rtype = run
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("straight");
                        let mut ro = Map::new();
                        ro.insert("type".to_string(), json!(rtype));
                        if rtype.eq_ignore_ascii_case("sketched") {
                            let be = run
                                .get("base_elevation")
                                .and_then(Value::as_f64)
                                .unwrap_or(z_base);
                            ro.insert("base_elevation".to_string(), json!(be - origin_shift[2]));
                            let bnd = bimc_pts2_to_curve_loop(run.get("boundary"), be, origin_shift);
                            if !bnd.is_empty() {
                                ro.insert("boundary".to_string(), Value::Array(bnd));
                            }
                        } else if let Some((p0, p1, rw)) = flights.get(ri) {
                            ro.insert(
                                "start".to_string(),
                                json!([
                                    p0[0] - origin_shift[0],
                                    p0[1] - origin_shift[1],
                                    p0[2] - origin_shift[2]
                                ]),
                            );
                            ro.insert(
                                "end".to_string(),
                                json!([
                                    p1[0] - origin_shift[0],
                                    p1[1] - origin_shift[1],
                                    p1[2] - origin_shift[2]
                                ]),
                            );
                            ro.insert("width".to_string(), json!(rw));
                            ro.insert("base_elevation".to_string(), json!(p0[2] - origin_shift[2]));
                            if let Some(just) = run.get("justification").and_then(Value::as_str) {
                                ro.insert("justification".to_string(), json!(just));
                            }
                            if let Some(rc) = run.get("riser_count").and_then(Value::as_u64) {
                                ro.insert("riser_count".to_string(), json!(rc));
                            }
                        }
                        ir_runs.push(Value::Object(ro));
                    }
                    obj.insert("runs".to_string(), Value::Array(ir_runs));
                } else if let Some((p0, p1, rw)) = flights.first() {
                    let s = [
                        p0[0] - origin_shift[0],
                        p0[1] - origin_shift[1],
                        p0[2] - origin_shift[2],
                    ];
                    let e = [
                        p1[0] - origin_shift[0],
                        p1[1] - origin_shift[1],
                        p0[2] - origin_shift[2],
                    ];
                    let len = (p1[0] - p0[0]).hypot(p1[1] - p0[1]);
                    let ang_deg = el
                        .get("angle_deg")
                        .or_else(|| el.get("angle"))
                        .and_then(Value::as_f64)
                        .unwrap_or_else(|| (p1[1] - p0[1]).atan2(p1[0] - p0[0]).to_degrees());
                    obj.insert("start".to_string(), json!(s));
                    obj.insert("end".to_string(), json!(e));
                    obj.insert("angle_deg".to_string(), json!(ang_deg));
                    obj.insert("length".to_string(), json!(len));
                    obj.insert(
                        "runs".to_string(),
                        json!([{
                            "type": "straight",
                            "start": s,
                            "end": e,
                            "width": rw,
                            "riser_count": riser_count,
                            "base_elevation": p0[2] - origin_shift[2]
                        }]),
                    );
                }

                if !obj.contains_key("landings") {
                    if let Some(raw_landings) = el.get("landings").and_then(Value::as_array) {
                        let mut ir_landings = Vec::new();
                        for landing in raw_landings {
                            let elev = landing
                                .get("elevation")
                                .and_then(Value::as_f64)
                                .unwrap_or(z_base + height * 0.5);
                            let bnd =
                                bimc_pts2_to_curve_loop(landing.get("boundary"), elev, origin_shift);
                            if !bnd.is_empty() {
                                let mut lo = Map::new();
                                lo.insert("elevation".to_string(), json!(elev - origin_shift[2]));
                                let lt = landing
                                    .get("thickness")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(waist_thickness);
                                lo.insert("thickness".to_string(), json!(lt));
                                lo.insert("boundary".to_string(), Value::Array(bnd));
                                ir_landings.push(Value::Object(lo));
                            }
                        }
                        if !ir_landings.is_empty() {
                            obj.insert("landings".to_string(), Value::Array(ir_landings));
                        }
                    }
                }

                if obj.contains_key("runs") || obj.contains_key("start") {
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    let mut st_ext = json!({
                        "bimcraft_id": id_str,
                        "bimcraft_guid": guid,
                        "ifc": { "class": "IfcStair" }
                    });
                    if let Some(r) = el
                        .get("riser")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0)
                    {
                        st_ext["bimcraft_stair_riser"] = json!(r);
                    }
                    let mut extra = Map::new();
                    for k in [
                        "landings",
                        "line",
                        "offset",
                        "spiral",
                        "path",
                        "sketch",
                        "multistorey",
                        "edges",
                        "lock_going",
                    ] {
                        if let Some(v) = el.get(k) {
                            let is_bimc_landings = k == "landings"
                                && v.as_array()
                                    .is_some_and(|a| !a.is_empty() && a.iter().all(|l| l.get("at").is_some()));
                            if k != "landings" || is_bimc_landings {
                                extra.insert(k.to_string(), v.clone());
                            }
                        }
                    }
                    if !extra.is_empty() {
                        st_ext["bimcraft_stair_extra"] = Value::Object(extra);
                    }
                    obj.insert("extensions".to_string(), st_ext);
                    elements_out.push(Value::Object(obj));
                }
            }
            "ramp" => {
                let sk = flight_hosts_by_guid
                    .get(guid)
                    .map(|f| f.sync_key.clone())
                    .or(rt_sync_key)
                    .unwrap_or_else(|| format!("bimcraft/ramp/{}", slug));
                let levels_map: HashMap<String, (String, f64)> = levels_by_guid
                    .iter()
                    .map(|(k, v)| (k.clone(), (v.name.clone(), v.elevation)))
                    .collect();
                let extracted = crate::ramps::extract_bimc_ramp(
                    id_str,
                    &sk,
                    el,
                    &levels_map,
                    &guid_to_name,
                    &ramp_types,
                    has_project_ramp_types,
                    &default_level_name,
                    default_level_elev,
                );
                diagnostics_out.extend(extracted.warnings.clone());

                let mut obj = Map::new();
                obj.insert("sync_key".to_string(), json!(sk));
                obj.insert("kind".to_string(), json!("ramp"));
                obj.insert(
                    "name".to_string(),
                    json!(el.get("name").and_then(Value::as_str).unwrap_or("Ramp")),
                );
                obj.insert("level".to_string(), json!(extracted.level_name));
                if let Some(ref tl) = extracted.top_level_name {
                    obj.insert("top_level".to_string(), json!(tl));
                }
                if extracted.base_offset.abs() > 1e-6 {
                    obj.insert("base_offset".to_string(), json!(extracted.base_offset));
                }
                if extracted.top_level_name.is_some() && extracted.top_offset.abs() > 1e-6 {
                    obj.insert("top_offset".to_string(), json!(extracted.top_offset));
                }
                obj.insert("height".to_string(), json!(extracted.height));
                obj.insert("width".to_string(), json!(extracted.width));
                obj.insert("thickness".to_string(), json!(extracted.thickness));
                obj.insert("slope".to_string(), json!(extracted.slope));
                if let Some(rep) = el.get("representation").and_then(Value::as_str) {
                    obj.insert("representation".to_string(), json!(rep));
                }
                if let Some(ref tn) = extracted.type_name {
                    obj.insert("type_name".to_string(), json!(tn));
                }

                let has_geom =
                    crate::ramps::populate_ir_ramp_geometry(&mut obj, &extracted, el, origin_shift);

                if has_geom {
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({
                            "bimcraft_id": id_str,
                            "bimcraft_guid": guid,
                            "ifc": { "class": "IfcRamp" }
                        }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "railing" => {
                let defs = bimmux_ir::defaults::geometry_defaults();
                let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/railing/{}", slug));
                let rail_name = el.get("name").and_then(Value::as_str).unwrap_or("Railing");
                let host_guid = el.get("host").and_then(Value::as_str).unwrap_or("");
                let flight_host = (!host_guid.is_empty())
                    .then(|| flight_hosts_by_guid.get(host_guid))
                    .flatten();
                let host_sk = flight_host
                    .map(|fh| fh.sync_key.clone())
                    .or_else(|| {
                        (!host_guid.is_empty())
                            .then(|| host_sync_keys_by_guid.get(host_guid).cloned())
                            .flatten()
                    });

                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .or_else(|| flight_host.map(|fh| (fh.level_name.clone(), fh.level_elev)))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                // Railing `base_offset` in BIMCraft is mm ABOVE its level/host (same sign as IR/Revit).
                // Keep path Z on the level/host datum so downstream consumers (bimmux-geom, Revit)
                // apply `base_offset` once rather than double-adding it.
                let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);

                let raw_type_ref = el
                    .get("type")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                let resolved_type = raw_type_ref
                    .and_then(|tg| railing_types.resolve(tg, &guid_to_name));
                if let Some(tg) = raw_type_ref {
                    if resolved_type.is_none() {
                        let tname = railing_types.resolve_name(tg, &guid_to_name);
                        let code = if railing_types.invalid_types.contains(&tname) {
                            "BIMCRAFT_RAILING_TYPE_INVALID"
                        } else {
                            "BIMCRAFT_RAILING_TYPE_MISSING"
                        };
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": code,
                            "message": format!(
                                "Railing '{}' ({}, bimcraft_id: {}) references railing type '{}' which could not be resolved; using default railing dimensions.",
                                rail_name, sk, id_str, tname
                            ),
                            "metrics": {
                                "kind": "railing",
                                "sync_key": sk,
                                "bimcraft_id": id_str,
                                "type_name": tname
                            }
                        }));
                    }
                }
                if let Some(extra_hosts) = el
                    .get("hosts")
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty())
                {
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_RAILING_EXTRA_HOSTS_UNSUPPORTED",
                        "message": format!(
                            "Railing '{}' ({}, bimcraft_id: {}) has {} extra surface host(s) (`hosts`); surface-height following across extra hosts is not represented in IR.",
                            rail_name, sk, id_str, extra_hosts.len()
                        ),
                        "metrics": {
                            "kind": "railing",
                            "sync_key": sk,
                            "bimcraft_id": id_str,
                            "extra_hosts_count": extra_hosts.len()
                        }
                    }));
                }
                if !host_guid.is_empty() && flight_host.is_none() && host_sk.is_some() {
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_RAILING_SURFACE_HOST_UNSUPPORTED",
                        "message": format!(
                            "Railing '{}' ({}, bimcraft_id: {}) is hosted on non-flight element '{}'; surface slope following is not represented in IR.",
                            rail_name, sk, id_str, host_sk.as_deref().unwrap_or(host_guid)
                        ),
                        "metrics": {
                            "kind": "railing",
                            "sync_key": sk,
                            "bimcraft_id": id_str
                        }
                    }));
                }
                if let Some(reason) = flight_host.and_then(|fh| fh.stair_unsupported_reason.as_deref()) {
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_RAILING_STAIR_HOST_APPROXIMATED",
                        "message": format!(
                            "Railing '{}' ({}, bimcraft_id: {}) is hosted on an unsupported {} and was approximated as straight flights.",
                            rail_name, sk, id_str, reason
                        ),
                        "metrics": {
                            "kind": "railing",
                            "sync_key": sk,
                            "bimcraft_id": id_str
                        }
                    }));
                }

                let default_spec = bimmux_geom::railings::RailingTypeSpec::default();
                let active_spec = resolved_type.as_ref().map(|(_, s)| *s).unwrap_or(&default_spec);
                let height = resolved_type
                    .as_ref()
                    .map(|(_, s)| s.effective_height_mm())
                    .filter(|h| *h > 1.0)
                    .or_else(|| el.get("height").and_then(Value::as_f64).filter(|h| *h > 10.0))
                    .unwrap_or(defs.railing_height_mm);
                let thickness_mm = resolved_type
                    .as_ref()
                    .map(|(_, s)| s.representative_thickness_mm())
                    .filter(|t| *t > 1.0)
                    .or_else(|| {
                        el.get("thickness_mm")
                            .or_else(|| el.get("thickness"))
                            .and_then(Value::as_f64)
                            .filter(|t| *t > 1.0)
                    })
                    .unwrap_or(defs.railing_thickness_mm);
                let side = el.get("side").and_then(Value::as_str).map(str::to_string);
                let flip = el.get("flip").and_then(Value::as_bool).unwrap_or(false);
                let part_edits = crate::railings::convert_bimc_railing_part_edits(el, &guid_to_name);

                let mut path_curves: Vec<Value> = Vec::new();
                if let Some(raw_path) = el.get("path").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                    if raw_path[0].is_object() {
                        for seg in raw_path {
                            let mut s = seg.clone();
                            if let Some(so) = s.as_object_mut() {
                                for k in ["start", "mid", "end"] {
                                    if let Some(pv) = so.get(k) {
                                        if let Some(p2) = get_point2(Some(pv)) {
                                            let pz = pv
                                                .as_array()
                                                .and_then(|a| a.get(2))
                                                .and_then(Value::as_f64)
                                                .unwrap_or(lvl_elev);
                                            so.insert(
                                                k.to_string(),
                                                json!([
                                                    p2[0] - origin_shift[0],
                                                    p2[1] - origin_shift[1],
                                                    pz - origin_shift[2]
                                                ]),
                                            );
                                        }
                                    }
                                }
                            }
                            path_curves.push(s);
                        }
                    } else {
                        let pts3: Vec<[f64; 3]> = raw_path
                            .iter()
                            .filter_map(|pv| {
                                let p2 = get_point2(Some(pv))?;
                                let pz = pv
                                    .as_array()
                                    .and_then(|a| a.get(2))
                                    .and_then(Value::as_f64)
                                    .unwrap_or(lvl_elev);
                                Some([p2[0], p2[1], pz])
                            })
                            .collect();
                        crate::railings::emit_polyline_curves(&pts3, origin_shift, &mut path_curves);
                    }
                } else if let Some(fh) = flight_host {
                    let side_low = side.as_deref().unwrap_or("both").trim().to_ascii_lowercase();
                    let want_left = side_low != "right";
                    let want_right = side_low != "left";
                    if let Some(ref st_ground) = fh.stair_ground {
                        if want_left {
                            let pts = crate::railings::derive_stair_railing_line(
                                &fh.stair_walk,
                                fh.stair_width,
                                st_ground,
                                true,
                                lvl_elev,
                                active_spec,
                            );
                            crate::railings::emit_polyline_curves(&pts, origin_shift, &mut path_curves);
                        }
                        if want_right {
                            let pts = crate::railings::derive_stair_railing_line(
                                &fh.stair_walk,
                                fh.stair_width,
                                st_ground,
                                false,
                                lvl_elev,
                                active_spec,
                            );
                            crate::railings::emit_polyline_curves(&pts, origin_shift, &mut path_curves);
                        }
                    } else if !fh.left_rail_line.is_empty() || !fh.right_rail_line.is_empty() {
                        if want_left {
                            crate::railings::emit_polyline_curves(
                                &fh.left_rail_line,
                                origin_shift,
                                &mut path_curves,
                            );
                        }
                        if want_right {
                            crate::railings::emit_polyline_curves(
                                &fh.right_rail_line,
                                origin_shift,
                                &mut path_curves,
                            );
                        }
                    } else {
                        for &(p0, p1, fw) in &fh.flights {
                            let dx = p1[0] - p0[0];
                            let dy = p1[1] - p0[1];
                            let len = dx.hypot(dy);
                            if len < 1.0 {
                                continue;
                            }
                            let left_n = [-dy / len, dx / len];
                            let lat = (fw * 0.5 - active_spec.edge_inset_mm).max(0.0);
                            if want_left {
                                path_curves.push(json!({
                                    "type": "line",
                                    "start": [
                                        p0[0] + lat * left_n[0] - origin_shift[0],
                                        p0[1] + lat * left_n[1] - origin_shift[1],
                                        p0[2] - origin_shift[2]
                                    ],
                                    "end": [
                                        p1[0] + lat * left_n[0] - origin_shift[0],
                                        p1[1] + lat * left_n[1] - origin_shift[1],
                                        p1[2] - origin_shift[2]
                                    ]
                                }));
                            }
                            if want_right {
                                path_curves.push(json!({
                                    "type": "line",
                                    "start": [
                                        p0[0] - lat * left_n[0] - origin_shift[0],
                                        p0[1] - lat * left_n[1] - origin_shift[1],
                                        p0[2] - origin_shift[2]
                                    ],
                                    "end": [
                                        p1[0] - lat * left_n[0] - origin_shift[0],
                                        p1[1] - lat * left_n[1] - origin_shift[1],
                                        p1[2] - origin_shift[2]
                                    ]
                                }));
                            }
                        }
                    }
                }

                if host_sk.is_some() || !path_curves.is_empty() {
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("railing"));
                    obj.insert("name".to_string(), json!(rail_name));
                    obj.insert("level".to_string(), json!(lvl_name));
                    if base_offset.abs() > 1e-6 {
                        obj.insert("base_offset".to_string(), json!(base_offset));
                    }
                    obj.insert("height".to_string(), json!(height));
                    obj.insert("thickness_mm".to_string(), json!(thickness_mm));
                    if flight_host.is_some() {
                        obj.insert("edge_inset_mm".to_string(), json!(active_spec.edge_inset_mm));
                    }
                    if flip {
                        obj.insert("flip".to_string(), json!(true));
                    }
                    if let Some(hsk) = host_sk {
                        obj.insert("host_sync_key".to_string(), json!(hsk));
                    }
                    if let Some(s) = side {
                        obj.insert("side".to_string(), json!(s));
                    }
                    if let Some(pp) = el.get("placement_position").and_then(Value::as_str) {
                        obj.insert("placement_position".to_string(), json!(pp));
                    }
                    if !path_curves.is_empty() {
                        obj.insert("path".to_string(), Value::Array(path_curves));
                    }
                    if !part_edits.is_empty() {
                        obj.insert("part_edits".to_string(), Value::Array(part_edits));
                    }
                    if let Some((tn, _)) = resolved_type {
                        obj.insert("type_name".to_string(), json!(tn));
                    } else if let Some(tg) = raw_type_ref {
                        let tn = railing_types.resolve_name(tg, &guid_to_name);
                        obj.insert("type_name".to_string(), json!(tn));
                    }
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({
                            "bimcraft_id": id_str,
                            "bimcraft_guid": guid,
                            "ifc": { "class": "IfcRailing" }
                        }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "mass" => {
                let bnd_xy = extract_points2_mm(el.get("boundary"));
                if bnd_xy.len() >= 3 {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let z_base = lvl_elev + base_off;
                    let top_lvl_info = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .and_then(|tg| levels_by_guid.get(tg));
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/mass/{}", slug));
                    let (height_mm, bad_height) = resolve_bimc_height(el, z_base, &levels_by_guid, 3000.0);
                    if let Some(raw_h) = bad_height {
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_NON_POSITIVE_HEIGHT",
                            "message": format!(
                                "Mass {} ({}) has non-positive height ({:.3} mm); skipped.",
                                id_str, sk, raw_h
                            ),
                            "metrics": {
                                "kind": "mass",
                                "sync_key": sk,
                                "bimcraft_id": id_str,
                                "height_mm": raw_h,
                            }
                        }));
                        continue;
                    }
                    let z_top = z_base + height_mm;
                    let top_xy = extract_points2_mm(el.get("top"));
                    let a_base_m2 = polygon_area_xy_mm2(&bnd_xy) * 1e-6;
                    let a_top_m2 = if top_xy.len() == bnd_xy.len() && top_xy.len() >= 3 {
                        polygon_area_xy_mm2(&top_xy) * 1e-6
                    } else {
                        a_base_m2
                    };
                    let h_m = height_mm * 0.001;
                    let vol_m3 = (h_m / 3.0) * (a_base_m2 + a_top_m2 + (a_base_m2 * a_top_m2).sqrt());

                    // Compute per-level mass slices between z_base and z_top (BIMCraft `mass_slices` parity)
                    let mut sorted_lvls: Vec<&LevelInfo> = levels_by_guid.values().collect();
                    sorted_lvls.sort_by(|a, b| {
                        a.elevation
                            .partial_cmp(&b.elevation)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    });
                    let mut slices_out: Vec<Value> = Vec::new();
                    let mut total_slice_m2 = 0.0f64;
                    for lv in sorted_lvls {
                        if lv.elevation >= z_base - 1.0 && lv.elevation < z_top - 100.0 {
                            let t = ((lv.elevation - z_base) / height_mm).clamp(0.0, 1.0);
                            let slice_a = if top_xy.len() == bnd_xy.len() && top_xy.len() >= 3 {
                                let interp: Vec<[f64; 2]> = bnd_xy
                                    .iter()
                                    .zip(top_xy.iter())
                                    .map(|(p0, p1)| {
                                        [p0[0] + (p1[0] - p0[0]) * t, p0[1] + (p1[1] - p0[1]) * t]
                                    })
                                    .collect();
                                polygon_area_xy_mm2(&interp) * 1e-6
                            } else {
                                a_base_m2
                            };
                            total_slice_m2 += slice_a;
                            slices_out.push(json!({
                                "level": lv.name,
                                "storey": format!("{} ({:+.1}m)", lv.name, lv.elevation * 0.001),
                                "area_m2": (slice_a * 1000.0).round() / 1000.0,
                            }));
                        }
                    }

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("mass"));
                    obj.insert(
                        "name".to_string(),
                        json!(el.get("name").and_then(Value::as_str).unwrap_or("Mass")),
                    );
                    obj.insert("level".to_string(), json!(lvl_name));
                    if let Some(tl) = top_lvl_info {
                        obj.insert("top_level".to_string(), json!(tl.name));
                    }
                    obj.insert("height".to_string(), json!(height_mm));
                    obj.insert(
                        "area_m2".to_string(),
                        json!(((if total_slice_m2 > 1e-4 { total_slice_m2 } else { a_base_m2 }) * 1000.0).round() / 1000.0),
                    );
                    obj.insert(
                        "volume_m3".to_string(),
                        json!((vol_m3 * 1000.0).round() / 1000.0),
                    );
                    let bnd_3d: Vec<Value> = bnd_xy
                        .iter()
                        .map(|p| {
                            json!([
                                p[0] - origin_shift[0],
                                p[1] - origin_shift[1],
                                z_base - origin_shift[2]
                            ])
                        })
                        .collect();
                    obj.insert("boundary".to_string(), Value::Array(bnd_3d));
                    if !slices_out.is_empty() {
                        obj.insert("mass_slices".to_string(), Value::Array(slices_out));
                    }
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "propertyline" => {
                let pts = extract_points2_mm(el.get("points"));
                if pts.len() >= 3 {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let area_m2 = (polygon_area_xy_mm2(&pts) * 1e-6 * 1000.0).round() / 1000.0;
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/property_line/{}", slug));
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("property_line"));
                    obj.insert(
                        "name".to_string(),
                        json!(el.get("name").and_then(Value::as_str).unwrap_or("Property Line")),
                    );
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert("area_m2".to_string(), json!(area_m2));
                    let bnd_3d: Vec<Value> = pts
                        .iter()
                        .map(|p| {
                            json!([
                                p[0] - origin_shift[0],
                                p[1] - origin_shift[1],
                                lvl_elev - origin_shift[2]
                            ])
                        })
                        .collect();
                    obj.insert("boundary".to_string(), Value::Array(bnd_3d));
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            // Shafts are applied directly as boolean cuts to crossed floors/ceilings/roofs/toposolids.
            "shaft" => {}
            // Deliberately skip Element::Nested (avoid 2x schedule double-counting in Revit)
            // and 2D view/sheet/annotation objects (authored natively in Revit/bimplot).
            "nested" => {
                skipped_nested_elements += 1;
                skipped_non_model += 1;
            }
            "dimension" | "tag" | "elevation" | "section" | "sheet" | "annotation"
            | "viewport" | "text" | "spot" | "schedule" | "view3d" | "view" | "plan"
            | "ceilingplan" | "roomseparator" | "detailline" | "detail_line"
            | "filledregion" | "maskingregion" | "callout" | "legend" | "drafting"
            | "scopebox" | "referenceplane" | "refplane" | "group" | "picture"
            // Tags of BIMCraft's `Element` enum; those above without a match there come from older files.
            | "line" | "region" | "planview" | "detail" | "image" | "table" | "detailgroup"
            | "repeatingdetail" | "northarrow" | "dimension3d" | "rebardetail"
            | "panelschedule" => {
                skipped_non_model += 1;
            }
            other => {
                let cat_label = if other.is_empty() { "unknown" } else { other };
                skipped_unsupported_3d
                    .entry(cat_label.to_string())
                    .or_default()
                    .push((*id_str).clone());
            }
        }
    }

    // 5. Build decoupled `family_definitions[]` in post-order DAG (leaves -> parents),
    //    unifying `shared == true` nested families (`Family::unify_shared` semantics).
    let mut family_defs_out: Vec<Value> = Vec::new();
    let mut emitted_fam_keys: HashMap<String, String> = HashMap::new();
    let mut canonical_shared: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(fams_obj) = root.get("families").and_then(Value::as_object) {
        let mut fam_names: Vec<&String> = fams_obj.keys().collect();
        fam_names.sort();

        // Pre-pass: unify shared nested family definitions (first definition per name wins,
        // or top-level project definition if one already exists with that name).
        for fam_name in &fam_names {
            if !include_unused_families && !referenced_families.contains(*fam_name) {
                continue;
            }
            let fam_val = &fams_obj[*fam_name];
            if fam_val.get("shared").and_then(Value::as_bool).unwrap_or(false) {
                canonical_shared
                    .entry((*fam_name).clone())
                    .or_insert_with(|| fam_val.clone());
            }
            collect_canonical_shared_nested(fam_val, &mut canonical_shared, 0);
        }

        for fam_name in fam_names {
            if !include_unused_families && !referenced_families.contains(fam_name) {
                continue;
            }
            let fam_val = &fams_obj[fam_name];
            let def_key = format!("{}/{}", source_id, sanitize_key_token(fam_name));
            emit_family_definition_recursive(
                fam_name,
                fam_val,
                &def_key,
                &source_id,
                fams_obj,
                &canonical_shared,
                &face_hosted_families,
                &guid_to_name,
                &mut emitted_fam_keys,
                &mut family_defs_out,
                &mut diagnostics_out,
                0,
            )?;
        }

        for (fam_name, fam_val) in
            cell_families.definitions(fams_obj, |f, t| strip_family_prefix(f, t).to_string())
        {
            let def_key = format!("{}/{}", source_id, sanitize_key_token(&fam_name));
            emit_family_definition_recursive(
                &fam_name,
                &fam_val,
                &def_key,
                &source_id,
                fams_obj,
                &canonical_shared,
                &face_hosted_families,
                &guid_to_name,
                &mut emitted_fam_keys,
                &mut family_defs_out,
                &mut diagnostics_out,
                0,
            )?;
            if let Some(def) = family_defs_out.last_mut().filter(|d| d["key"] == json!(def_key)) {
                def["hosting"] = json!("curtain_panel");
            }
        }
    }

    // Synthesize parametric family definitions for project-defined door/window types (`types.door` / `types.window`)
    // that have no separate entry in `families`.
    for (cat, synth_fam_name, all_types, ref_types) in [
        (
            "door",
            &project_door_fam_name,
            &project_door_types,
            &referenced_project_door_types,
        ),
        (
            "window",
            &project_window_fam_name,
            &project_window_types,
            &referenced_project_window_types,
        ),
    ] {
        let selected: Vec<(&String, &ProjectOpeningType)> = all_types
            .iter()
            .filter(|(t_name, _)| include_unused_families || ref_types.contains(*t_name))
            .collect();
        if selected.is_empty() {
            continue;
        }
        let def_key = format!("{}/{}", source_id, sanitize_key_token(synth_fam_name));
        if !emitted_fam_keys.contains_key(&def_key) {
            emitted_fam_keys.insert(def_key.clone(), synth_fam_name.clone());
            family_defs_out.push(build_project_opening_family_definition(
                cat,
                synth_fam_name,
                &def_key,
                &selected,
            ));
        }
    }

    if !unenclosed_rooms.is_empty() {
        let labels: Vec<String> = unenclosed_rooms
            .iter()
            .take(8)
            .map(|r| {
                format!(
                    "{} ({})",
                    r.get("number").and_then(Value::as_str).unwrap_or("?"),
                    r.get("name").and_then(Value::as_str).unwrap_or("Room")
                )
            })
            .collect();
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_ROOMS_UNENCLOSED",
            "message": format!(
                "{} room(s) could not be enclosed by room-bounding walls/separators and have no boundary or area_m2 ({}{}). Check room_bounding flags on surrounding walls/storefronts or add room separators.",
                unenclosed_rooms.len(),
                labels.join(", "),
                if unenclosed_rooms.len() > 8 { ", ..." } else { "" }
            ),
            "metrics": {
                "unenclosed_rooms": unenclosed_rooms.len(),
                "rooms": unenclosed_rooms,
            }
        }));
    }

    if !unenclosed_areas.is_empty() {
        let labels: Vec<String> = unenclosed_areas
            .iter()
            .take(8)
            .map(|r| {
                format!(
                    "{} ({})",
                    r.get("number").and_then(Value::as_str).unwrap_or("?"),
                    r.get("name").and_then(Value::as_str).unwrap_or("Area")
                )
            })
            .collect();
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_AREAS_UNENCLOSED",
            "message": format!(
                "{} area(s) could not be enclosed and have no boundary or area_m2 ({}{}). Provide an explicit boundary or enclosing area separators.",
                unenclosed_areas.len(),
                labels.join(", "),
                if unenclosed_areas.len() > 8 { ", ..." } else { "" }
            ),
            "metrics": {
                "unenclosed_areas": unenclosed_areas.len(),
                "areas": unenclosed_areas,
            }
        }));
    }

    for (cat, ids) in skipped_unsupported_3d {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_UNSUPPORTED_3D_CATEGORY",
            "message": format!(
                "Skipped {} unsupported 3D '{}' element(s) during BIMCraft -> IR v0.3 conversion (bimcraft_id: {}).",
                ids.len(),
                cat,
                ids.join(", ")
            ),
            "metrics": {
                "category": cat,
                "count": ids.len(),
                "bimcraft_ids": ids,
            }
        }));
    }

    if skipped_non_model > 0 {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "info",
            "code": "BIMCRAFT_SKIPPED_NON_MODEL",
            "message": format!("Skipped {} non-3D/view/annotation/nested items ({} Element::Nested suppressed to avoid 2x schedule counts) during BIMCraft -> IR v0.3 conversion.", skipped_non_model, skipped_nested_elements),
            "metrics": { "skipped": skipped_non_model, "skipped_nested_elements": skipped_nested_elements }
        }));
    }

    let mut source_obj = Map::new();
    source_obj.insert("id".to_string(), json!(source_id));
    source_obj.insert("tool".to_string(), json!("bimcraft"));
    source_obj.insert("version".to_string(), json!(env!("CARGO_PKG_VERSION")));
    if let Some(p) = source_path {
        source_obj.insert("file".to_string(), json!(p.display().to_string()));
    }

    let mut extensions = Map::new();
    if let Some(coords) = root.get("coordinates") {
        extensions.insert("bimcraft_coordinates".to_string(), coords.clone());
    }
    if let Some(geo) = root.get("georeference") {
        extensions.insert("georeference".to_string(), geo.clone());
    }

    let mut ir = Map::new();
    ir.insert("schema_version".to_string(), json!("0.3"));
    ir.insert("units".to_string(), json!("mm"));
    ir.insert(
        "coord_system".to_string(),
        json!({
            "origin": if origin_mode.eq_ignore_ascii_case("project_base") { "project_base" } else { "internal" },
            "offset": [0.0, 0.0, 0.0],
            "rotation_deg": 0.0
        }),
    );
    ir.insert("source".to_string(), Value::Object(source_obj));
    if !materials_out.is_empty() {
        ir.insert("materials".to_string(), Value::Array(materials_out));
    }
    if !system_types_out.is_empty() {
        ir.insert("system_types".to_string(), Value::Array(system_types_out));
    }
    if !family_defs_out.is_empty() {
        ir.insert("family_definitions".to_string(), Value::Array(family_defs_out));
    }
    crate::shafts::dedupe_split_part_keys(&mut elements_out);
    // BIMCraft keeps a property line flat on its level; the site boundary runs on the terrain.
    bimmux_geom::drape_property_lines(&mut elements_out, 1.0);
    ir.insert("elements".to_string(), Value::Array(elements_out));
    if !diagnostics_out.is_empty() {
        ir.insert("diagnostics".to_string(), Value::Array(diagnostics_out));
    }
    if !extensions.is_empty() {
        ir.insert("extensions".to_string(), Value::Object(extensions));
    }

    let mut ir_val = Value::Object(ir);
    if let Some(fm) = family_map {
        apply_family_map_to_ir(&mut ir_val, fm);
    }

    Ok(ir_val)
}

pub(crate) fn is_roundtrip_meta_param(name: &str) -> bool {
    name.eq_ignore_ascii_case("bimmux_sync_key")
        || name.eq_ignore_ascii_case("bimpipe_sync_key")
        || name.eq_ignore_ascii_case("revit_unique_id")
        || name.eq_ignore_ascii_case("bimmux_revit_unique_id")
}

fn extract_roundtrip_identity(
    src_el: &Value,
    guid_to_name: &HashMap<String, String>,
) -> (Option<String>, Option<String>) {
    let mut sync_key: Option<String> = None;
    let mut unique_id: Option<String> = None;
    if let Some(p_obj) = src_el.get("params").and_then(Value::as_object) {
        for (k, v) in p_obj {
            let p_name = guid_to_name.get(k).map(String::as_str).unwrap_or(k.as_str());
            let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            if p_name.eq_ignore_ascii_case("bimmux_sync_key")
                || (sync_key.is_none() && p_name.eq_ignore_ascii_case("bimpipe_sync_key"))
            {
                if s.len() <= 200
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-'))
                {
                    sync_key = Some(s.to_string());
                }
            } else if p_name.eq_ignore_ascii_case("revit_unique_id")
                || p_name.eq_ignore_ascii_case("bimmux_revit_unique_id")
            {
                unique_id = Some(s.to_string());
            }
        }
    }
    (sync_key, unique_id)
}

fn attach_revit_adoption_hint(out_el: &mut Map<String, Value>, unique_id: Option<&str>) {
    if let Some(uid) = unique_id {
        if !uid.trim().is_empty() {
            out_el.insert("revit".to_string(), json!({ "unique_id": uid.trim() }));
        }
    }
}

fn extract_component_adaptive_points(el: &Value, origin_shift: [f64; 3]) -> Vec<[f64; 3]> {
    let Some(frames) = el
        .get("adaptive")
        .and_then(|a| a.get("frames"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let mut numbered: Vec<(u32, [f64; 3])> = Vec::new();
    for (k, v) in frames {
        let Ok(num) = k.parse::<u32>() else {
            continue;
        };
        let Some(orig) = v.get("origin").and_then(Value::as_array) else {
            continue;
        };
        if orig.len() >= 3 {
            if let (Some(x), Some(y), Some(z)) =
                (orig[0].as_f64(), orig[1].as_f64(), orig[2].as_f64())
            {
                numbered.push((
                    num,
                    [x - origin_shift[0], y - origin_shift[1], z - origin_shift[2]],
                ));
            }
        }
    }
    numbered.sort_by_key(|(n, _)| *n);
    numbered.into_iter().map(|(_, p)| p).collect()
}

fn extract_component_face_host(el: &Value) -> Option<(String, String, Option<[f64; 2]>, f64)> {
    let host_obj = el.get("host")?.as_object()?;
    let uv = get_point2(host_obj.get("uv"));
    let offset = host_obj.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
    let inner_face = host_obj
        .get("host")
        .and_then(|h| h.get("face"))
        .or_else(|| host_obj.get("face"))?
        .as_object()?;
    let elem_guid = inner_face.get("element")?.as_str()?.trim().to_string();
    let face_role = inner_face
        .get("face")
        .and_then(Value::as_str)
        .unwrap_or("exterior")
        .trim()
        .to_ascii_lowercase();
    if elem_guid.is_empty() {
        return None;
    }
    Some((elem_guid, face_role, uv, offset))
}

fn collect_canonical_shared_nested(
    fam_val: &Value,
    canonical_shared: &mut BTreeMap<String, Value>,
    depth: usize,
) {
    if depth >= 5 {
        return;
    }
    if let Some(nested_arr) = fam_val.get("nested").and_then(Value::as_array) {
        for nf in nested_arr {
            let Some(name) = nf.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(child_fam) = nf.get("family") else {
                continue;
            };
            if child_fam.get("shared").and_then(Value::as_bool).unwrap_or(false) {
                canonical_shared
                    .entry(name.to_string())
                    .or_insert_with(|| child_fam.clone());
            }
            collect_canonical_shared_nested(child_fam, canonical_shared, depth + 1);
        }
    }
}

fn extract_form_triangle_meshes(fam_val: &Value) -> Option<Value> {
    let forms_arr = fam_val.get("forms").and_then(Value::as_array)?;
    let mut vertices: Vec<Value> = Vec::new();
    let mut faces: Vec<Value> = Vec::new();
    for form in forms_arr {
        if form.get("void").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(tris) = form.get("mesh").and_then(Value::as_array) else {
            continue;
        };
        for tri in tris {
            let Some(pts) = tri.as_array() else {
                continue;
            };
            if pts.len() != 3 {
                continue;
            }
            let base = vertices.len();
            let mut ok = true;
            let mut local_v = Vec::with_capacity(3);
            for p in pts {
                if let Some(arr) = p.as_array() {
                    if arr.len() >= 3 {
                        if let (Some(x), Some(y), Some(z)) =
                            (arr[0].as_f64(), arr[1].as_f64(), arr[2].as_f64())
                        {
                            local_v.push(json!([x, y, z]));
                            continue;
                        }
                    }
                }
                ok = false;
                break;
            }
            if ok {
                vertices.extend(local_v);
                faces.push(json!([base, base + 1, base + 2]));
            }
        }
    }
    if vertices.len() >= 3 && !faces.is_empty() {
        Some(json!({ "vertices": vertices, "faces": faces }))
    } else {
        None
    }
}

fn detect_family_provenance(fam_val: &Value) -> Value {
    let source_path = fam_val
        .get("source")
        .and_then(|s| s.get("path").or_else(|| s.get("file")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let forms_arr = fam_val.get("forms").and_then(Value::as_array);
    let mut mesh_forms = 0usize;
    let mut sketch_forms = 0usize;
    if let Some(forms) = forms_arr {
        for f in forms {
            let has_mesh = f
                .get("mesh")
                .and_then(Value::as_array)
                .map(|a| !a.is_empty())
                .unwrap_or(false);
            let has_sketch = f
                .get("sketch")
                .and_then(Value::as_array)
                .map(|a| !a.is_empty())
                .unwrap_or(false);
            if has_mesh && !has_sketch {
                mesh_forms += 1;
            } else if has_sketch {
                sketch_forms += 1;
            }
        }
    }
    let has_mesh_only = mesh_forms > 0 && sketch_forms == 0;

    let source_format = if let Some(sp) = source_path {
        let low = sp.to_ascii_lowercase();
        if low.ends_with(".rvt") || low.ends_with(".rfa") {
            "rvt_import"
        } else if low.ends_with(".ifc") {
            "ifc_import"
        } else {
            "mesh_import"
        }
    } else if has_mesh_only {
        "rvt_import"
    } else {
        "bimcraft"
    };

    let mut p = Map::new();
    p.insert("source_format".to_string(), json!(source_format));
    p.insert("has_mesh_only".to_string(), json!(has_mesh_only));
    if let Some(sp) = source_path {
        p.insert("original_path".to_string(), json!(sp));
    }
    Value::Object(p)
}

fn extract_family_connectors(fam_val: &Value, default_vars: &HashMap<String, f64>) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(conns) = fam_val.get("connectors").and_then(Value::as_array) else {
        return out;
    };
    for c in conns {
        let kind = c
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("power")
            .trim()
            .to_ascii_lowercase();
        let mut co = Map::new();
        co.insert("kind".to_string(), json!(kind));
        if let Some(name) = c.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            co.insert("name".to_string(), json!(name));
        }
        if let Some(sys) = c.get("system").and_then(Value::as_str) {
            co.insert("system".to_string(), json!(sys));
        }
        if let Some(dom) = c.get("domain").and_then(Value::as_str) {
            co.insert("domain".to_string(), json!(dom));
        }
        let flow = c.get("flow").and_then(Value::as_str).unwrap_or("both");
        co.insert("flow".to_string(), json!(flow));
        if let Some(at) = c.get("at").and_then(Value::as_array) {
            if at.len() == 3 {
                let evaluated: Vec<Value> = at
                    .iter()
                    .map(|v| {
                        eval_simple_expr(v, default_vars)
                            .map(|n| json!(n))
                            .unwrap_or_else(|| v.clone())
                    })
                    .collect();
                co.insert("at".to_string(), Value::Array(evaluated));
            }
        }
        if let Some(dir) = c.get("direction").and_then(Value::as_array) {
            if dir.len() == 3 {
                let evaluated: Vec<Value> = dir
                    .iter()
                    .map(|v| {
                        eval_simple_expr(v, default_vars)
                            .map(|n| json!(n))
                            .unwrap_or_else(|| v.clone())
                    })
                    .collect();
                co.insert("direction".to_string(), Value::Array(evaluated));
            }
        }
        if let Some(sz) = c.get("size") {
            let v = eval_simple_expr(sz, default_vars)
                .map(|n| json!(n))
                .or_else(|| value_to_expr_string(sz).map(|s| json!(s)));
            if let Some(val) = v {
                co.insert("size".to_string(), val);
            }
        }
        if let Some(poles) = c.get("poles").and_then(Value::as_u64) {
            co.insert("poles".to_string(), json!(poles.clamp(1, 4)));
        }
        if let Some(v) = c.get("voltage").and_then(|x| eval_simple_expr(x, default_vars)) {
            if v > 0.0 {
                co.insert("voltage".to_string(), json!(v));
            }
        }
        if let Some(lva) = c.get("load_va") {
            if let Some(v) = eval_simple_expr(lva, default_vars) {
                if v > 0.0 {
                    co.insert("load_va".to_string(), json!(v));
                }
            } else if let Some(arr) = lva.as_array() {
                let sum: f64 = arr
                    .iter()
                    .filter_map(|x| eval_simple_expr(x, default_vars))
                    .sum();
                if sum > 0.0 {
                    co.insert("load_va".to_string(), json!(sum));
                }
            }
        }
        if let Some(pf) = c.get("power_factor").and_then(|x| eval_simple_expr(x, default_vars)) {
            if pf > 0.0 && pf <= 1.0 {
                co.insert("power_factor".to_string(), json!(pf));
            }
        }
        if let Some(cls) = c
            .get("classification")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            co.insert("classification".to_string(), json!(cls));
        }
        out.push(Value::Object(co));
    }
    out
}

fn extract_adaptive_family_spec(
    fam_val: &Value,
    default_vars: &HashMap<String, f64>,
    guid_to_name: &HashMap<String, String>,
) -> Option<Value> {
    let adp = fam_val.get("adaptive")?.as_object()?;
    let nodes = adp.get("nodes").and_then(Value::as_array)?;
    if nodes.is_empty() {
        return None;
    }

    let preview_frames = adp
        .get("preview")
        .and_then(|p| p.get("frames"))
        .and_then(Value::as_object);

    let mut placement_points: Vec<Value> = Vec::new();
    let mut lines: Vec<Value> = Vec::new();
    let mut polylines: Vec<Value> = Vec::new();
    let mut forms: Vec<Value> = Vec::new();

    for node in nodes {
        let Some(id) = node.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(op) = node.get("operation").and_then(Value::as_object) else {
            continue;
        };
        let kind = op.get("kind").and_then(Value::as_str).unwrap_or("");
        let app = node.get("appearance");
        let is_void = app
            .and_then(|a| a.get("void"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mat = app
            .and_then(|a| a.get("material"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|m| guid_to_name.get(m).cloned().unwrap_or_else(|| m.to_string()));

        match kind {
            "point" => {
                if let Some(host) = op.get("host").and_then(Value::as_object) {
                    if host.get("type").and_then(Value::as_str) == Some("adaptive") {
                        let num = host.get("number").and_then(Value::as_u64).unwrap_or(1);
                        let pos = preview_frames
                            .and_then(|pf| pf.get(&num.to_string()))
                            .and_then(|f| f.get("origin"))
                            .or_else(|| host.get("frame").and_then(|f| f.get("origin")))
                            .and_then(Value::as_array)
                            .and_then(|a| {
                                if a.len() >= 3 {
                                    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
                                } else {
                                    None
                                }
                            })
                            .unwrap_or([0.0, 0.0, 0.0]);
                        let orients = host
                            .get("orients")
                            .and_then(Value::as_str)
                            .unwrap_or("instance");
                        placement_points.push(json!({
                            "id": id,
                            "number": num,
                            "position": pos,
                            "orients": orients
                        }));
                    }
                }
            }
            "line" => {
                if let (Some(a), Some(b)) = (
                    op.get("a").and_then(Value::as_str),
                    op.get("b").and_then(Value::as_str),
                ) {
                    lines.push(json!({ "id": id, "a": a, "b": b }));
                }
            }
            "polyline" => {
                if let Some(pts) = op.get("points").and_then(Value::as_array) {
                    let p_ids: Vec<String> = pts
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    if p_ids.len() >= 2 {
                        let closed = op.get("closed").and_then(Value::as_bool).unwrap_or(false);
                        polylines.push(json!({ "id": id, "points": p_ids, "closed": closed }));
                    }
                }
            }
            "patch" => {
                if let Some(chain) = op.get("chain").and_then(Value::as_str) {
                    let mut fo = Map::new();
                    fo.insert("id".to_string(), json!(id));
                    fo.insert("kind".to_string(), json!("patch"));
                    fo.insert("profiles".to_string(), json!([chain]));
                    fo.insert("is_void".to_string(), json!(is_void));
                    if let Some(m) = mat {
                        fo.insert("material".to_string(), json!(m));
                    }
                    forms.push(Value::Object(fo));
                }
            }
            "extrude" => {
                if let Some(chain) = op.get("chain").and_then(Value::as_str) {
                    let mut fo = Map::new();
                    fo.insert("id".to_string(), json!(id));
                    fo.insert("kind".to_string(), json!("extrude"));
                    fo.insert("profiles".to_string(), json!([chain]));
                    if let Some(d) = op.get("distance") {
                        let dv = eval_simple_expr(d, default_vars)
                            .map(|n| json!(n))
                            .or_else(|| value_to_expr_string(d).map(|s| json!(s)));
                        if let Some(val) = dv {
                            fo.insert("distance".to_string(), val);
                        }
                    }
                    fo.insert("is_void".to_string(), json!(is_void));
                    if let Some(m) = mat {
                        fo.insert("material".to_string(), json!(m));
                    }
                    forms.push(Value::Object(fo));
                }
            }
            "loft" => {
                if let Some(profs) = op.get("profiles").and_then(Value::as_array) {
                    let p_ids: Vec<String> = profs
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    if !p_ids.is_empty() {
                        let mut fo = Map::new();
                        fo.insert("id".to_string(), json!(id));
                        fo.insert("kind".to_string(), json!("loft"));
                        fo.insert("profiles".to_string(), json!(p_ids));
                        fo.insert("is_void".to_string(), json!(is_void));
                        if let Some(m) = mat {
                            fo.insert("material".to_string(), json!(m));
                        }
                        forms.push(Value::Object(fo));
                    }
                }
            }
            _ => {}
        }
    }

    if placement_points.is_empty() {
        return None;
    }

    placement_points.sort_by_key(|p| p.get("number").and_then(Value::as_u64).unwrap_or(0));
    let mut out = Map::new();
    out.insert("placement_points".to_string(), Value::Array(placement_points));
    if !lines.is_empty() {
        out.insert("lines".to_string(), Value::Array(lines));
    }
    if !polylines.is_empty() {
        out.insert("polylines".to_string(), Value::Array(polylines));
    }
    if !forms.is_empty() {
        out.insert("forms".to_string(), Value::Array(forms));
    }
    Some(Value::Object(out))
}

#[allow(clippy::too_many_arguments)]
fn emit_family_definition_recursive(
    fam_name: &str,
    fam_val: &Value,
    def_key: &str,
    source_id: &str,
    top_level_fams: &Map<String, Value>,
    canonical_shared: &BTreeMap<String, Value>,
    face_hosted_families: &BTreeSet<String>,
    guid_to_name: &HashMap<String, String>,
    emitted_keys: &mut HashMap<String, String>,
    family_defs_out: &mut Vec<Value>,
    diagnostics_out: &mut Vec<Value>,
    depth: usize,
) -> Result<(), CliError> {
    if depth > 5 {
        return Ok(());
    }
    if let Some(existing_name) = emitted_keys.get(def_key) {
        if existing_name != fam_name {
            return Err(CliError::validation(
                "FAMILY_KEY_COLLISION",
                format!(
                    "Family key collision: '{}' and '{}' both map to '{}'.",
                    existing_name, fam_name, def_key
                ),
                "Rename one of the colliding families so their sanitized keys are distinct.",
                Some(json!({
                    "key": def_key,
                    "family_a": existing_name,
                    "family_b": fam_name
                })),
            ));
        }
        return Ok(());
    }
    emitted_keys.insert(def_key.to_string(), fam_name.to_string());

    let bc_cat = fam_val
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("generic");
    if bc_cat.eq_ignore_ascii_case("title_block") || bc_cat.eq_ignore_ascii_case("annotation") {
        return Ok(());
    }

    // 1. Recursively emit nested child family definitions FIRST (post-order DAG: leaves -> parents)
    let mut depends_on: Vec<String> = Vec::new();
    let mut child_name_to_key: HashMap<String, (String, bool)> = HashMap::new();
    if let Some(nested_arr) = fam_val.get("nested").and_then(Value::as_array) {
        for nf in nested_arr {
            let Some(child_name) = nf.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(raw_child_fam) = nf.get("family") else {
                continue;
            };
            let is_shared = raw_child_fam
                .get("shared")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let (child_key, child_def_val) = if is_shared {
                // Shared family unification (`Family::unify_shared`): single canonical definition across project
                let shared_key = if top_level_fams.contains_key(child_name) {
                    format!("{}/{}", source_id, sanitize_key_token(child_name))
                } else {
                    format!("{}/shared_{}", source_id, sanitize_key_token(child_name))
                };
                let unified_val = canonical_shared
                    .get(child_name)
                    .unwrap_or(raw_child_fam);
                (shared_key, unified_val)
            } else {
                let scoped_key = format!("{}__nested__{}", def_key, sanitize_key_token(child_name));
                (scoped_key, raw_child_fam)
            };

            child_name_to_key.insert(child_name.to_string(), (child_key.clone(), is_shared));
            if !depends_on.contains(&child_key) {
                depends_on.push(child_key.clone());
            }

            emit_family_definition_recursive(
                child_name,
                child_def_val,
                &child_key,
                source_id,
                top_level_fams,
                canonical_shared,
                face_hosted_families,
                guid_to_name,
                emitted_keys,
                family_defs_out,
                diagnostics_out,
                depth + 1,
            )?;
        }
    }

    let (revit_cat, base_hosting) = map_bimcraft_category_to_revit(bc_cat);
    let is_shared = fam_val.get("shared").and_then(Value::as_bool).unwrap_or(false);
    let work_plane_based = fam_val
        .get("work_plane_based")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let always_vertical = fam_val
        .get("always_vertical")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let cut_with_voids = fam_val
        .get("cut_with_voids_when_loaded")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // 2. Collect parameters & default numeric vars
    let mut default_vars: HashMap<String, f64> = HashMap::new();
    default_vars.insert("Wall Thickness".to_string(), 200.0);
    let mut material_param_names: HashSet<String> = HashSet::new();
    let mut params_out: Vec<Value> = Vec::new();
    if let Some(p_arr) = fam_val.get("parameters").and_then(Value::as_array) {
        for p in p_arr {
            let Some(p_name) = p.get("name").and_then(Value::as_str) else {
                continue;
            };
            let raw_kind = p.get("kind").and_then(Value::as_str).unwrap_or("length");
            let p_kind = if raw_kind.eq_ignore_ascii_case("familytype")
                || raw_kind.eq_ignore_ascii_case("family_type")
            {
                "family_type"
            } else {
                raw_kind
            };
            if p_kind.eq_ignore_ascii_case("material") {
                material_param_names.insert(p_name.to_string());
            }
            let is_inst = p.get("instance").and_then(Value::as_bool).unwrap_or(false);
            let mut pd = Map::new();
            pd.insert("key".to_string(), json!(sanitize_key_token(p_name)));
            pd.insert("name".to_string(), json!(p_name));
            pd.insert("spec".to_string(), json!(p_kind));
            pd.insert(
                "scope".to_string(),
                json!(if is_inst { "instance" } else { "type" }),
            );
            if p_kind == "family_type" {
                let of_cat = p.get("of").and_then(Value::as_str).unwrap_or("generic");
                let (ft_revit_cat, _) = map_bimcraft_category_to_revit(of_cat);
                pd.insert("family_type_category".to_string(), json!(ft_revit_cat));
            }
            if let Some(shared_guid) = p.get("shared").and_then(Value::as_str) {
                pd.insert("guid".to_string(), json!(shared_guid));
            }
            if let Some(formula) = p.get("formula").and_then(Value::as_str) {
                pd.insert("formula".to_string(), json!(formula));
            }
            if let Some(v) = p.get("value") {
                if let Some(n) = v.as_f64() {
                    default_vars.insert(p_name.to_string(), n);
                    if p_kind == "length" {
                        pd.insert("default".to_string(), json!({ "value": n, "unit": "mm" }));
                    } else {
                        pd.insert("default".to_string(), json!(n));
                    }
                } else if let Some(s) = v.as_str() {
                    let resolved = guid_to_name.get(s).cloned().unwrap_or_else(|| s.to_string());
                    pd.insert("default".to_string(), json!(resolved));
                } else if let Some(b) = v.as_bool() {
                    pd.insert("default".to_string(), json!(b));
                }
            }
            params_out.push(Value::Object(pd));
        }
    }

    // 3. Adaptive spec, connectors, nested instances, provenance
    let adaptive_spec = extract_adaptive_family_spec(fam_val, &default_vars, guid_to_name);
    let connectors_out = extract_family_connectors(fam_val, &default_vars);
    let provenance_val = detect_family_provenance(fam_val);

    let hosting = if adaptive_spec.is_some() {
        "adaptive"
    } else if base_hosting == "level" && face_hosted_families.contains(fam_name) {
        if work_plane_based {
            "work_plane"
        } else {
            "face_based"
        }
    } else if base_hosting == "level" && work_plane_based {
        "work_plane"
    } else {
        base_hosting
    };

    // 4. Nested instances placed inside this parent family
    let mut nested_instances_out: Vec<Value> = Vec::new();
    if let Some(ni_arr) = fam_val.get("nested_instances").and_then(Value::as_array) {
        for (idx, ni) in ni_arr.iter().enumerate() {
            let Some(child_name) = ni.get("family").and_then(Value::as_str) else {
                continue;
            };
            let Some((child_key, child_shared)) = child_name_to_key.get(child_name) else {
                continue;
            };
            let type_name = ni
                .get("type")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Default");
            let mut nio = Map::new();
            nio.insert(
                "id".to_string(),
                json!(ni
                    .get("guid")
                    .and_then(Value::as_str)
                    .map(|g| format!("ni_{}", short_guid_slug(g, &idx.to_string())))
                    .unwrap_or_else(|| format!("ni_{}", idx))),
            );
            nio.insert("family_ref".to_string(), json!(child_key));
            nio.insert("family_name".to_string(), json!(child_name));
            nio.insert("type_name".to_string(), json!(type_name));
            nio.insert("shared".to_string(), json!(*child_shared));

            if let Some(at) = ni.get("at").and_then(Value::as_array) {
                if at.len() >= 2 {
                    if let Some(xs) = value_to_expr_string(&at[0]) {
                        nio.insert("x".to_string(), json!(xs));
                    }
                    if let Some(ys) = value_to_expr_string(&at[1]) {
                        nio.insert("y".to_string(), json!(ys));
                    }
                }
            }
            if let Some(off) = ni.get("offset").and_then(value_to_expr_string) {
                nio.insert("z".to_string(), json!(off));
            }
            if let Some(ang) = ni.get("angle").and_then(value_to_expr_string) {
                nio.insert("angle_deg".to_string(), json!(ang));
            }
            if let Some(vis) = ni
                .get("visible")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                nio.insert("visible".to_string(), json!(vis));
            }
            if let Some(lbl) = ni
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                nio.insert("label_param".to_string(), json!(lbl));
            }
            if let Some(p_map) = ni.get("params").and_then(Value::as_object) {
                let mut bound_params = Map::new();
                for (pk, pv) in p_map {
                    if let Some(expr_s) = value_to_expr_string(pv) {
                        bound_params.insert(pk.clone(), json!(expr_s));
                    } else if pv.is_boolean() {
                        bound_params.insert(pk.clone(), pv.clone());
                    }
                }
                if !bound_params.is_empty() {
                    nio.insert("params".to_string(), Value::Object(bound_params));
                }
            }
            nested_instances_out.push(Value::Object(nio));
        }
    }

    // Fill missing/zero parameter defaults from the first defined type, then evaluate formula parameters
    // so parametric extraction and baked fallback succeed even when defaults live only in `types`.
    let mut param_eval_vars = default_vars.clone();
    if let Some(t_map) = fam_val.get("types").and_then(Value::as_object) {
        if let Some((_, first_tv)) = t_map.iter().next() {
            if let Some(tv_obj) = first_tv.as_object() {
                for (k, v) in tv_obj {
                    if let Some(n) = v.as_f64().filter(|x| x.is_finite()) {
                        let cur = param_eval_vars.get(k).copied();
                        if cur.is_none() || (cur == Some(0.0) && n.abs() > 1e-6) {
                            param_eval_vars.insert(k.clone(), n);
                        }
                    }
                }
            }
        }
    }
    eval_formula_params_into_vars(fam_val, &mut default_vars);
    eval_formula_params_into_vars(fam_val, &mut param_eval_vars);

    // 5. Extract Tier-2 parametric geometry spec (forms + flexing 2D symbols)
    let parametric_val = extract_parametric_family_spec(
        fam_name,
        fam_val,
        bc_cat,
        &param_eval_vars,
        &material_param_names,
        guid_to_name,
        diagnostics_out,
    );
    let plane_frames_for_baked = extract_plane_frames(fam_val);
    let form_triangle_mesh = extract_form_triangle_meshes(fam_val);

    // 6. Collect types + per-type baked multi-form fallback geometry (Tier 3)
    let mut types_out: Vec<Value> = Vec::new();
    let mut baked_map = Map::new();
    if let Some(t_map) = fam_val.get("types").and_then(Value::as_object) {
        for (t_name, t_vals) in t_map {
            let mut type_vars = default_vars.clone();
            let mut out_vals = Map::new();
            if let Some(tv_obj) = t_vals.as_object() {
                for (k, v) in tv_obj {
                    if let Some(n) = v.as_f64() {
                        type_vars.insert(k.clone(), n);
                        out_vals.insert(k.clone(), json!({ "value": n, "unit": "mm" }));
                    } else if let Some(s) = v.as_str() {
                        let resolved = guid_to_name.get(s).cloned().unwrap_or_else(|| s.to_string());
                        out_vals.insert(k.clone(), json!(resolved));
                    } else if let Some(b) = v.as_bool() {
                        out_vals.insert(k.clone(), json!(b));
                    }
                }
            }
            eval_formula_params_into_vars(fam_val, &mut type_vars);
            let mut baked_solids: Vec<(bimmux_geom::RawMesh, Option<String>)> = Vec::new();
            let mut has_any_solid_form = false;
            let mut fallback_baked_mat: Option<String> = None;
            if let Some(forms_arr) = fam_val.get("forms").and_then(Value::as_array) {
                for form in forms_arr {
                    if let Some(vis) = form.get("visible") {
                        if !bimmux_geom::v03::eval_visible_cond(Some(vis), &type_vars) {
                            continue;
                        }
                    }
                    let is_void = form.get("void").and_then(Value::as_bool).unwrap_or(false);
                    let form_mat = if !is_void {
                        let m = form
                            .get("material")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .and_then(|raw_m| {
                                if material_param_names.contains(raw_m) || out_vals.contains_key(raw_m) {
                                    out_vals
                                        .get(raw_m)
                                        .and_then(Value::as_str)
                                        .map(|s| s.to_string())
                                        .or_else(|| {
                                            params_out.iter().find_map(|p| {
                                                if p.get("name").and_then(Value::as_str) == Some(raw_m) {
                                                    p.get("default").and_then(Value::as_str).map(|s| s.to_string())
                                                } else {
                                                    None
                                                }
                                            })
                                        })
                                } else {
                                    Some(guid_to_name.get(raw_m).cloned().unwrap_or_else(|| raw_m.to_string()))
                                }
                            })
                            .filter(|s| !s.trim().is_empty());
                        if fallback_baked_mat.is_none() {
                            fallback_baked_mat = m.clone();
                        }
                        m
                    } else {
                        None
                    };
                    let form_meshes = eval_form_meshes_for_vars(
                        form,
                        &plane_frames_for_baked,
                        &type_vars,
                    );
                    if form_meshes.is_empty() {
                        continue;
                    }
                    if is_void {
                        // In BIMCraft, a void cuts only the solids that stand before it in the form list.
                        let mut next_solids = Vec::with_capacity(baked_solids.len());
                        for (mut solid_mesh, mat) in baked_solids {
                            let mut alive = true;
                            for vm in &form_meshes {
                                match bimmux_geom::subtract_mesh(&solid_mesh, vm) {
                                    Some(cut) => solid_mesh = cut,
                                    None => {
                                        alive = false;
                                        break;
                                    }
                                }
                            }
                            if alive {
                                next_solids.push((solid_mesh, mat));
                            }
                        }
                        baked_solids = next_solids;
                    } else {
                        has_any_solid_form = true;
                        for m in form_meshes {
                            baked_solids.push((m, form_mat.clone()));
                        }
                    }
                }
            }

            if !baked_solids.is_empty() {
                // Keep materials of separate bodies separate.
                let mut mat_groups: Vec<(Option<String>, Vec<bimmux_geom::RawMesh>)> = Vec::new();
                for (m, mat) in baked_solids {
                    if let Some((_, list)) = mat_groups.iter_mut().find(|(gm, _)| gm == &mat) {
                        list.push(m);
                    } else {
                        mat_groups.push((mat, vec![m]));
                    }
                }
                if mat_groups.len() == 1 {
                    let (mat, meshes) = mat_groups.into_iter().next().unwrap();
                    let mut baked_entry = Map::new();
                    baked_entry.insert("mesh".to_string(), merge_raw_meshes(&meshes));
                    if let Some(bm) = mat {
                        baked_entry.insert("material".to_string(), json!(bm));
                    }
                    baked_map.insert(t_name.clone(), Value::Object(baked_entry));
                } else {
                    let entries: Vec<Value> = mat_groups
                        .into_iter()
                        .map(|(mat, meshes)| {
                            let mut entry = Map::new();
                            entry.insert("mesh".to_string(), merge_raw_meshes(&meshes));
                            if let Some(bm) = mat {
                                entry.insert("material".to_string(), json!(bm));
                            }
                            Value::Object(entry)
                        })
                        .collect();
                    baked_map.insert(t_name.clone(), Value::Array(entries));
                }
            } else if has_any_solid_form {
                // All solid forms were completely cut away by voids -> emit empty array so no phantom box appears.
                baked_map.insert(t_name.clone(), Value::Array(Vec::new()));
            } else {
                let baked_mesh = if let Some(ref tm) = form_triangle_mesh {
                    tm.clone()
                } else {
                    let w = type_vars
                        .get("Width")
                        .or_else(|| type_vars.get("Diameter"))
                        .copied()
                        .unwrap_or(600.0);
                    let d = type_vars
                        .get("Depth")
                        .or_else(|| type_vars.get("Thickness"))
                        .or_else(|| type_vars.get("Diameter"))
                        .copied()
                        .unwrap_or(if bc_cat == "door" || bc_cat == "window" { 150.0 } else { 600.0 });
                    let h = type_vars.get("Height").copied().unwrap_or(900.0);
                    build_box_mesh(w, d, h)
                };
                let mut baked_entry = Map::new();
                baked_entry.insert("mesh".to_string(), baked_mesh);
                if let Some(bm) = fallback_baked_mat {
                    baked_entry.insert("material".to_string(), json!(bm));
                }
                baked_map.insert(t_name.clone(), Value::Object(baked_entry));
            }
            types_out.push(json!({
                "key": t_name,
                "name": t_name,
                "values": Value::Object(out_vals),
            }));
        }
    }
    if types_out.is_empty() {
        let fallback_mesh = form_triangle_mesh.unwrap_or_else(|| build_box_mesh(600.0, 600.0, 600.0));
        baked_map.insert("Default".to_string(), json!({ "mesh": fallback_mesh }));
        types_out.push(json!({ "key": "Default", "name": "Default", "values": {} }));
    }

    // 7. Extract 2D GOST Symbolic Curves (`symbols[]`) evaluated at default dimensions
    let mut symbols_2d_out: Vec<Value> = Vec::new();
    if let Some(syms) = fam_val.get("symbols").and_then(Value::as_array) {
        for (sym_idx, sym) in syms.iter().enumerate() {
            let subcat = sym
                .get("subcategory")
                .or_else(|| sym.get("style"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(line_arr) = sym.get("line").and_then(Value::as_array) {
                if line_arr.len() >= 2 {
                    for win in line_arr.windows(2) {
                        if let (Some(a), Some(b)) = (win[0].as_array(), win[1].as_array()) {
                            if a.len() >= 2 && b.len() >= 2 {
                                if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                                    eval_simple_expr(&a[0], &default_vars),
                                    eval_simple_expr(&a[1], &default_vars),
                                    eval_simple_expr(&b[0], &default_vars),
                                    eval_simple_expr(&b[1], &default_vars),
                                ) {
                                    if (x1 - x0).hypot(y1 - y0) < 1e-4 {
                                        continue;
                                    }
                                    let mut so = Map::new();
                                    so.insert("type".to_string(), json!("line"));
                                    so.insert("start".to_string(), json!([x0, y0]));
                                    so.insert("end".to_string(), json!([x1, y1]));
                                    if let Some(sc) = subcat {
                                        so.insert("subcategory".to_string(), json!(sc));
                                    }
                                    symbols_2d_out.push(Value::Object(so));
                                }
                            }
                        }
                    }
                } else {
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_UNSUPPORTED_PLAN_SYMBOL",
                        "message": format!(
                            "Family '{}' plan symbol #{} has a 'line' with fewer than 2 points; skipped.",
                            fam_name, sym_idx
                        ),
                        "metrics": { "family": fam_name, "symbol_index": sym_idx, "symbol_kind": "line" }
                    }));
                }
            } else if let Some(arc_obj) = sym.get("arc").and_then(Value::as_object) {
                if let Some(c_arr) = arc_obj.get("centre").and_then(Value::as_array) {
                    if c_arr.len() >= 2 {
                        if let (Some(cx), Some(cy), Some(r)) = (
                            eval_simple_expr(&c_arr[0], &default_vars),
                            eval_simple_expr(&c_arr[1], &default_vars),
                            arc_obj
                                .get("radius")
                                .and_then(|rv| eval_simple_expr(rv, &default_vars)),
                        ) {
                            if r > 1.0 {
                                let a0 = arc_obj.get("from").and_then(Value::as_f64).unwrap_or(0.0);
                                let a1 = arc_obj.get("to").and_then(Value::as_f64).unwrap_or(90.0);
                                let mut so = Map::new();
                                so.insert("type".to_string(), json!("arc"));
                                so.insert("center".to_string(), json!([cx, cy]));
                                so.insert("radius".to_string(), json!(r));
                                so.insert("start_deg".to_string(), json!(a0));
                                so.insert("end_deg".to_string(), json!(a1));
                                if let Some(sc) = subcat {
                                    so.insert("subcategory".to_string(), json!(sc));
                                }
                                symbols_2d_out.push(Value::Object(so));
                            }
                        }
                    }
                }
            } else {
                let sym_kind = if sym.get("text").is_some() {
                    "text"
                } else if sym.get("dot").is_some() {
                    "dot"
                } else if sym.get("fill").is_some() {
                    "fill"
                } else {
                    "unknown"
                };
                diagnostics_out.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_UNSUPPORTED_PLAN_SYMBOL",
                    "message": format!(
                        "Family '{}' plan symbol #{} of kind '{}' is not supported in IR symbols_2d and was skipped.",
                        fam_name, sym_idx, sym_kind
                    ),
                    "metrics": { "family": fam_name, "symbol_index": sym_idx, "symbol_kind": sym_kind }
                }));
            }
        }
    }

    let resolve_val = json!({ "policy": ["library", "parametric", "baked"] });

    let mut fd = Map::new();
    fd.insert("key".to_string(), json!(def_key));
    fd.insert("name".to_string(), json!(fam_name));
    fd.insert("category".to_string(), json!(revit_cat));
    fd.insert("hosting".to_string(), json!(hosting));
    if is_shared {
        fd.insert("shared".to_string(), json!(true));
    }
    if work_plane_based || hosting == "work_plane" {
        fd.insert("work_plane_based".to_string(), json!(true));
    }
    if !always_vertical {
        fd.insert("always_vertical".to_string(), json!(false));
    }
    if cut_with_voids {
        fd.insert("cut_with_voids_when_loaded".to_string(), json!(true));
    }
    fd.insert("provenance".to_string(), provenance_val);
    fd.insert("resolve".to_string(), resolve_val);
    fd.insert("parameters".to_string(), Value::Array(params_out));
    fd.insert("types".to_string(), Value::Array(types_out));
    if !symbols_2d_out.is_empty() {
        fd.insert("symbols_2d".to_string(), Value::Array(symbols_2d_out));
    }
    if let Some(param_spec) = parametric_val {
        fd.insert("parametric".to_string(), param_spec);
    }
    if !nested_instances_out.is_empty() {
        fd.insert("nested_instances".to_string(), Value::Array(nested_instances_out));
    }
    if !connectors_out.is_empty() {
        fd.insert("connectors".to_string(), Value::Array(connectors_out));
    }
    if let Some(adp_val) = adaptive_spec {
        fd.insert("adaptive".to_string(), adp_val);
    }
    if !depends_on.is_empty() {
        fd.insert("depends_on".to_string(), json!(depends_on));
    }
    if !baked_map.is_empty() {
        fd.insert("baked".to_string(), Value::Object(baked_map));
    }
    let mut src_meta = Map::new();
    src_meta.insert("bimcraft_category".to_string(), json!(bc_cat));
    if let Some(k) = fam_val
        .get("kind")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        src_meta.insert("bimcraft_kind".to_string(), json!(k));
    }
    if let Some(op) = fam_val
        .get("operation")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        src_meta.insert("bimcraft_operation".to_string(), json!(op));
    }
    fd.insert("source_meta".to_string(), Value::Object(src_meta));
    family_defs_out.push(Value::Object(fd));
    Ok(())
}

const MULLION_PARAM_PREFIX: &str = "mullion__";
const PANEL_PARAM_PREFIX: &str = "panel__";

/// BIMCraft parameter names hold only letters, digits, `_` and spaces, so a panel type name is spelled with these.
fn curtain_type_in_param_name(type_name: &str) -> String {
    let mut out = String::new();
    for c in type_name.chars() {
        match c {
            '+' => out.push_str("plus"),
            '-' => out.push_str("minus"),
            c if c.is_alphanumeric() || c == '_' || c == ' ' => out.push(c),
            _ => out.push('_'),
        }
    }
    out
}

/// Moves `mullion__X`, `panel__X` and `panel__<type>__X` of a curtain wall from its parameters to its curtain object.
fn split_curtain_part_params(out_el: &mut Map<String, Value>, project: &Map<String, Value>) {
    if !out_el.get("curtain").is_some_and(Value::is_object) {
        return;
    }
    let Some(params) = out_el.get_mut("parameters").and_then(Value::as_object_mut) else {
        return;
    };
    let part_names: Vec<String> = params
        .keys()
        .filter(|k| k.starts_with(MULLION_PARAM_PREFIX) || k.starts_with(PANEL_PARAM_PREFIX))
        .cloned()
        .collect();
    if part_names.is_empty() {
        return;
    }
    // A cell holds a panel type or a basic wall type.
    let known_types: Vec<(String, String)> = ["curtain_panel", "wall"]
        .iter()
        .filter_map(|c| project.get("types")?.get(*c)?.as_object())
        .flat_map(|m| m.keys())
        .map(|name| (format!("{}__", curtain_type_in_param_name(name)), name.clone()))
        .collect();

    let mut mullions = Map::new();
    let mut panels = Map::new();
    let mut by_type: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for name in part_names {
        let Some(v) = params.remove(&name) else {
            continue;
        };
        if let Some(sub) = name.strip_prefix(MULLION_PARAM_PREFIX) {
            mullions.insert(sub.to_string(), v);
            continue;
        }
        let rest = &name[PANEL_PARAM_PREFIX.len()..];
        let longest = known_types
            .iter()
            .filter(|(enc, _)| rest.len() > enc.len() && rest.starts_with(enc.as_str()))
            .map(|(enc, _)| enc.len())
            .max();
        if let Some(len) = longest {
            for (_, type_name) in known_types
                .iter()
                .filter(|(enc, _)| enc.len() == len && rest.starts_with(enc.as_str()))
            {
                by_type
                    .entry(type_name.clone())
                    .or_default()
                    .insert(rest[len..].to_string(), v.clone());
            }
        } else if let Some((type_name, sub)) = rest.rsplit_once("__") {
            // Unknown type: kept, so that `apply` can warn about it.
            by_type
                .entry(type_name.to_string())
                .or_default()
                .insert(sub.to_string(), v);
        } else {
            panels.insert(rest.to_string(), v);
        }
    }
    if params.is_empty() {
        out_el.remove("parameters");
    }
    let Some(cw) = out_el.get_mut("curtain").and_then(Value::as_object_mut) else {
        return;
    };
    if !mullions.is_empty() {
        cw.insert("mullion_parameters".to_string(), Value::Object(mullions));
    }
    if !panels.is_empty() {
        cw.insert("panel_parameters".to_string(), Value::Object(panels));
    }
    if !by_type.is_empty() {
        cw.insert("panel_parameters_by_type".to_string(), json!(by_type));
    }
}

fn attach_bimcraft_params(
    out_el: &mut Map<String, Value>,
    src_el: &Value,
    guid_to_name: &HashMap<String, String>,
) {
    let mut params = Map::new();
    if let Some(mark) = src_el.get("mark").and_then(Value::as_str) {
        if !mark.is_empty() {
            params.insert("Mark".to_string(), json!(mark));
        }
    }
    if let Some(p_obj) = src_el.get("params").and_then(Value::as_object) {
        for (k, v) in p_obj {
            let p_name = guid_to_name.get(k).cloned().unwrap_or_else(|| k.clone());
            if is_roundtrip_meta_param(&p_name) {
                continue;
            }
            if v.is_string() || v.is_number() || v.is_boolean() {
                params.insert(p_name, v.clone());
            }
        }
    }
    if !params.is_empty() {
        out_el.insert("parameters".to_string(), Value::Object(params));
    }
}

fn extract_points2_mm(val: Option<&Value>) -> Vec<[f64; 2]> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter().filter_map(|v| get_point2(Some(v))).collect()
}

fn polygon_area_xy_mm2(poly: &[[f64; 2]]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    (sum * 0.5).abs()
}

fn signed_area_xy(poly: &[[f64; 2]]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum * 0.5
}

fn point_in_poly_2d(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let pi = poly[i];
        let pj = poly[j];
        let intersects = ((pi[1] > pt[1]) != (pj[1] > pt[1]))
            && (pt[0] < (pj[0] - pi[0]) * (pt[1] - pi[1]) / ((pj[1] - pi[1]) + 1e-18) + pi[0]);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Compute minimal enclosed 2D room polygon & area (m²) around `pt` from wall segments + room separators.
fn compute_room_boundary_polygon(
    pt: [f64; 2],
    raw_segs: &[([f64; 2], [f64; 2], f64)],
    at_finish: bool,
) -> Option<(Vec<[f64; 2]>, f64)> {
    const TOL: f64 = 3.0; // 3 mm snapping tolerance

    // 1. Expand walls into finish-face line segments (or centerlines)
    let mut lines: Vec<([f64; 2], [f64; 2])> = Vec::new();
    for &(a, b, thick) in raw_segs {
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1.0 {
            continue;
        }
        let tx = dx / len;
        let ty = dy / len;
        let nx = -ty;
        let ny = tx;
        if at_finish && thick > 2.0 {
            let half = thick * 0.5;
            let ext = half + 2.0;
            for sign in [-1.0, 1.0] {
                let ox = nx * half * sign;
                let oy = ny * half * sign;
                lines.push((
                    [a[0] + ox - tx * ext, a[1] + oy - ty * ext],
                    [b[0] + ox + tx * ext, b[1] + oy + ty * ext],
                ));
            }
        } else {
            let ext = 2.0;
            lines.push((
                [a[0] - tx * ext, a[1] - ty * ext],
                [b[0] + tx * ext, b[1] + ty * ext],
            ));
        }
    }
    if lines.len() < 3 {
        return None;
    }

    // 2. Split every segment at all pairwise intersections & collinear endpoints
    let n = lines.len();
    let mut split_params: Vec<Vec<f64>> = vec![vec![0.0, 1.0]; n];
    for i in 0..n {
        let (a1, a2) = lines[i];
        let dax = a2[0] - a1[0];
        let day = a2[1] - a1[1];
        let len_a2 = dax * dax + day * day;
        if len_a2 < 1.0 {
            continue;
        }
        for j in (i + 1)..n {
            let (b1, b2) = lines[j];
            let dbx = b2[0] - b1[0];
            let dby = b2[1] - b1[1];
            let denom = dax * dby - day * dbx;
            if denom.abs() > 1e-6 {
                let qpx = b1[0] - a1[0];
                let qpy = b1[1] - a1[1];
                let t = (qpx * dby - qpy * dbx) / denom;
                let u = (qpx * day - qpy * dax) / denom;
                let eps = 1e-4;
                if t >= -eps && t <= 1.0 + eps && u >= -eps && u <= 1.0 + eps {
                    split_params[i].push(t.clamp(0.0, 1.0));
                    split_params[j].push(u.clamp(0.0, 1.0));
                }
            } else {
                // Parallel / collinear overlap: project endpoints onto each other if within TOL
                let dist_perp = ((b1[0] - a1[0]) * day - (b1[1] - a1[1]) * dax).abs() / len_a2.sqrt();
                if dist_perp <= TOL {
                    for p in [b1, b2] {
                        let t = ((p[0] - a1[0]) * dax + (p[1] - a1[1]) * day) / len_a2;
                        if t > 1e-4 && t < 1.0 - 1e-4 {
                            split_params[i].push(t);
                        }
                    }
                    let len_b2 = dbx * dbx + dby * dby;
                    if len_b2 >= 1.0 {
                        for p in [a1, a2] {
                            let u = ((p[0] - b1[0]) * dbx + (p[1] - b1[1]) * dby) / len_b2;
                            if u > 1e-4 && u < 1.0 - 1e-4 {
                                split_params[j].push(u);
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Snap vertices within TOL and collect unique undirected planar edges
    let mut verts: Vec<[f64; 2]> = Vec::new();
    let mut get_or_add_vert = |p: [f64; 2]| -> usize {
        for (idx, v) in verts.iter().enumerate() {
            if (v[0] - p[0]).hypot(v[1] - p[1]) <= TOL {
                return idx;
            }
        }
        verts.push(p);
        verts.len() - 1
    };

    // BTreeSet: face walk order (and the first boundary vertex) must not vary between runs (ARC-124).
    let mut edge_set: BTreeSet<(usize, usize)> = BTreeSet::new();
    for i in 0..n {
        let (a1, a2) = lines[i];
        let mut ts = split_params[i].clone();
        ts.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        for w in ts.windows(2) {
            if w[1] - w[0] < 1e-5 {
                continue;
            }
            let p0 = [a1[0] + (a2[0] - a1[0]) * w[0], a1[1] + (a2[1] - a1[1]) * w[0]];
            let p1 = [a1[0] + (a2[0] - a1[0]) * w[1], a1[1] + (a2[1] - a1[1]) * w[1]];
            if (p1[0] - p0[0]).hypot(p1[1] - p0[1]) < TOL {
                continue;
            }
            let u = get_or_add_vert(p0);
            let v = get_or_add_vert(p1);
            if u != v {
                edge_set.insert((u.min(v), u.max(v)));
            }
        }
    }
    if edge_set.len() < 3 {
        return None;
    }

    // 4. Build directed half-edges & CCW-sorted outgoing adjacency around each vertex
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); verts.len()];
    let mut directed_edges: Vec<(usize, usize)> = Vec::with_capacity(edge_set.len() * 2);
    for (u, v) in edge_set {
        let a_uv = (verts[v][1] - verts[u][1]).atan2(verts[v][0] - verts[u][0]);
        let a_vu = (verts[u][1] - verts[v][1]).atan2(verts[u][0] - verts[v][0]);
        adj[u].push((v, a_uv));
        adj[v].push((u, a_vu));
        directed_edges.push((u, v));
        directed_edges.push((v, u));
    }
    for nbrs in &mut adj {
        nbrs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    }

    // 5. Walk minimal CCW faces (at vertex `curr` arriving from `prev`, choose previous neighbor in CCW order -> sharpest left turn)
    let mut visited: HashSet<(usize, usize)> = HashSet::new();
    let mut best_face: Option<(Vec<[f64; 2]>, f64)> = None;

    for &(start_u, start_v) in &directed_edges {
        if visited.contains(&(start_u, start_v)) {
            continue;
        }
        let mut cycle: Vec<usize> = Vec::new();
        let mut u = start_u;
        let mut v = start_v;
        let mut closed = false;

        for _ in 0..512 {
            if !visited.insert((u, v)) {
                break;
            }
            cycle.push(u);
            let nbrs = &adj[v];
            if nbrs.is_empty() {
                break;
            }
            let pos = nbrs.iter().position(|&(nb, _)| nb == u);
            let Some(idx) = pos else {
                break;
            };
            let next_idx = if idx == 0 { nbrs.len() - 1 } else { idx - 1 };
            let next_w = nbrs[next_idx].0;
            u = v;
            v = next_w;
            if u == start_u && v == start_v {
                closed = true;
                break;
            }
        }

        if closed && cycle.len() >= 3 {
            let poly: Vec<[f64; 2]> = cycle.iter().map(|&vi| verts[vi]).collect();
            let sa = signed_area_xy(&poly);
            // Positive signed area = minimal interior CCW face (not outer unbounded face)
            if sa > 10_000.0 && point_in_poly_2d(pt, &poly) {
                let area_m2 = sa * 1e-6;
                if best_face.as_ref().map(|(_, a)| area_m2 < *a).unwrap_or(true) {
                    best_face = Some((poly, area_m2));
                }
            }
        }
    }

    best_face
}

/// Generate a starter `family_map.yaml` seeded from a studio `families.csv` index
/// (`id,lib,rev,status,path,file,title,category,revit_ver,...`).
fn run_init_map(
    csv_path: &Path,
    out_path: &Path,
    revit_ver: &str,
    library_root: Option<&str>,
    json_mode: bool,
) -> Result<u8, CliError> {
    let raw = fs::read_to_string(csv_path).map_err(|e| {
        err_internal(
            "CSV_READ_FAILED",
            format!("Failed reading families CSV '{}': {}", csv_path.display(), e),
            "Pass path to your studio families.csv index.",
            None,
        )
    })?;

    let inferred_root = library_root.map(str::to_string).unwrap_or_else(|| {
        csv_path
            .parent()
            .and_then(Path::parent)
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    });

    let mut map = FamilyMapFile {
        map_version: "0.1".to_string(),
        library_root: if inferred_root.is_empty() {
            None
        } else {
            Some(inferred_root)
        },
        revit_version: Some(revit_ver.to_string()),
        ..Default::default()
    };

    let mut lines = raw.lines();
    let header_line = lines.next().unwrap_or("");
    let headers: Vec<String> = parse_csv_row(header_line)
        .into_iter()
        .map(|h| h.trim().trim_start_matches('\u{feff}').to_ascii_lowercase())
        .collect();

    let idx_of = |name: &str| headers.iter().position(|h| h == name);
    let i_id = idx_of("id");
    let i_path = idx_of("path");
    let i_title = idx_of("title");
    let i_cat = idx_of("category");
    let i_ver = idx_of("revit_ver");

    let mut matched_rows = 0usize;

    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let cols = parse_csv_row(line);
        let ver = i_ver.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("");
        if !ver.is_empty() && ver.trim() != revit_ver.trim() {
            continue;
        }
        let rfa_path = i_path.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("").trim();
        let title = i_title.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("").trim();
        let cat = i_cat.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("").trim();
        let id = i_id.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("").trim();
        if rfa_path.is_empty() || title.is_empty() {
            continue;
        }

        let bc_cat = match cat {
            "Двери" | "Doors" => Some("door"),
            "Окна" | "Windows" => Some("window"),
            "Мебель" | "Furniture" => Some("furniture"),
            "Сантехнические приборы" | "Plumbing Fixtures" => Some("plumbing"),
            "Осветительные приборы" | "Lighting Fixtures" => Some("lighting"),
            "Электрические приборы" | "Electrical Fixtures" => Some("outlet"),
            "Оборудование" | "Mechanical Equipment" => Some("equipment"),
            _ => None,
        };

        if let Some(bc_key) = bc_cat {
            matched_rows += 1;
            map.categories.entry(bc_key.to_string()).or_insert_with(|| {
                let mut param_map = BTreeMap::new();
                if bc_key == "door" || bc_key == "window" {
                    param_map.insert("Width".to_string(), "Ширина".to_string());
                    param_map.insert("Height".to_string(), "Высота".to_string());
                }
                LegacyFamilyMapRule {
                    map_id: if id.is_empty() { None } else { Some(id.to_string()) },
                    target_family: Some(title.to_string()),
                    target_type: None,
                    library_path: Some(rfa_path.to_string()),
                    policy: vec![
                        "library".to_string(),
                        "parametric".to_string(),
                        "baked".to_string(),
                    ],
                    param_map,
                    ..Default::default()
                }
            });
        }
    }

    let yaml = serde_yaml_ng::to_string(&map).map_err(|e| {
        err_internal(
            "YAML_SERIALIZE_ERROR",
            format!("Failed serializing family_map.yaml: {}", e),
            "Check CSV input characters.",
            None,
        )
    })?;

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    fs::write(out_path, yaml.as_bytes()).map_err(|e| {
        err_internal(
            "WRITE_FAILED",
            format!("Failed writing '{}': {}", out_path.display(), e),
            "Check output path permissions.",
            None,
        )
    })?;

    if json_mode {
        println!(
            "{}",
            serde_json::to_string(&json!({
                "ok": true,
                "out": out_path.display().to_string(),
                "revit_ver": revit_ver,
                "categories_mapped": map.categories.len(),
                "matching_rows_scanned": matched_rows,
            }))
            .unwrap()
        );
    } else {
        println!(
            "Generated {} ({} categories mapped from {} matching Revit {} rows)",
            out_path.display(),
            map.categories.len(),
            matched_rows,
            revit_ver
        );
    }

    Ok(EXIT_OK)
}

// ------------------------------------------------------------------
// Stage 3 (ARC-68): Lossless `bimmux pull -> bimmux bimcraft write -> .bimc`
// ------------------------------------------------------------------

/// Exact BIMCraft `PARAMETER_CATEGORIES` enum (`crates/core/src/model.rs`).
const BIMCRAFT_PARAMETER_CATEGORIES: &[&str] = &[
    "wall",
    "floor",
    "ceiling",
    "roof",
    "toposolid",
    "door",
    "window",
    "room",
    "column",
    "component",
    "stair",
    "ramp",
    "railing",
    "railingrail",
    "railingpost",
    "railingbaluster",
    "railingpanel",
    "mass",
    "structuralcolumn",
    "footing",
    "beam",
    "stripfooting",
    "pipe",
    "duct",
    "conduit",
    "cabletray",
    "wire",
    "downconductor",
    "groundconductor",
    "cable",
    "project",
    "material",
    "sheet",
    "titleblock",
];

/// BIMCraft `Element` variants that accept a `params` map (matches `Element::params` in BIMCraft).
const BIMCRAFT_PARAM_ELEMENT_CATEGORIES: &[&str] = &[
    "wall",
    "floor",
    "ceiling",
    "roof",
    "mass",
    "toposolid",
    "door",
    "window",
    "room",
    "column",
    "structuralcolumn",
    "footing",
    "beam",
    "stripfooting",
    "pipe",
    "duct",
    "conduit",
    "cabletray",
    "wire",
    "downconductor",
    "groundconductor",
    "cable",
    "component",
    "annotation",
    "stair",
    "ramp",
    "railing",
    "structuralframing",
    "sheet",
    "project",
];

pub(crate) const ROUNDTRIP_PARAM_CATEGORIES: &[&str] = &[
    "wall",
    "floor",
    "ceiling",
    "roof",
    "toposolid",
    "door",
    "window",
    "column",
    "structuralcolumn",
    "beam",
    "component",
    "pipe",
    "duct",
    "cabletray",
    "conduit",
    "room",
    "stair",
    "ramp",
    "railing",
];

pub(crate) fn is_bimcraft_param_category(cat: &str) -> bool {
    BIMCRAFT_PARAMETER_CATEGORIES.contains(&cat)
}

fn is_bimcraft_param_element_category(cat: &str) -> bool {
    BIMCRAFT_PARAM_ELEMENT_CATEGORIES.contains(&cat)
}

fn is_bimcraft_reserved_param(name: &str) -> bool {
    matches!(
        name,
        "Phase Created"
            | "Phase Demolished"
            | "Design Option"
            | "Paint"
            | "Mass"
            | "Mass Floor"
    )
}

fn is_bimcraft_nameable(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_alphabetic() || name.chars().count() > 256 {
        return false;
    }
    chars.all(|c| c.is_alphanumeric() || c == '_' || c == ' ')
}

fn is_bimcraft_own_field(cat: &str, name: &str) -> bool {
    // Core schedule own fields that BIMCraft forbids shadowing with a project parameter.
    if matches!(
        name,
        "Count"
            | "Phase Created"
            | "Phase Demolished"
            | "Design Option"
            | "Level"
            | "Type"
            | "Family"
    ) {
        return true;
    }
    match cat {
        "door" | "window" => matches!(
            name,
            "Mark" | "Width" | "Height" | "Sill" | "Host" | "Opening Area" | "Operation"
        ),
        "room" => matches!(
            name,
            "Number" | "Name" | "Area" | "Perimeter" | "Unbounded Height" | "Volume"
        ),
        "wall" => matches!(name, "Length" | "Height" | "Area" | "Volume" | "Thickness"),
        "floor" | "roof" | "ceiling" | "toposolid" => {
            matches!(name, "Area" | "Volume" | "Thickness" | "Perimeter" | "Slope" | "Name")
        }
        "column" | "structuralcolumn" | "footing" => {
            matches!(name, "Width" | "Depth" | "Height" | "Volume" | "Length")
        }
        "stair" => matches!(name, "Height" | "Width" | "Risers" | "Treads" | "Length"),
        "ramp" => matches!(name, "Height" | "Width" | "Slope" | "Length"),
        "railing" => matches!(name, "Length" | "Height" | "Host"),
        "beam" | "stripfooting" | "pipe" | "duct" | "conduit" | "cabletray" => {
            matches!(name, "Length" | "Width" | "Depth" | "Volume" | "System")
        }
        _ => false,
    }
}

fn filter_bimcraft_param_categories(
    param_name: &str,
    categories: &[String],
    diagnostics: &mut Vec<Value>,
) -> Vec<String> {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for cat in categories {
        if is_bimcraft_param_category(cat) {
            if !kept.iter().any(|k| k == cat) {
                kept.push(cat.clone());
            }
        } else {
            dropped.push(cat.clone());
        }
    }
    if !dropped.is_empty() {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_PARAM_CATEGORY_DROPPED",
            "message": format!(
                "Dropped unsupported BIMCraft parameter category binding(s) {} from parameter '{}'.",
                dropped.join(", "),
                param_name
            ),
            "metrics": {
                "parameter": param_name,
                "dropped_categories": dropped
            }
        }));
    }
    kept
}

fn deterministic_project_uid(ir_obj: &Map<String, Value>, pname: &str) -> u64 {
    if let Some(src_id) = ir_obj
        .get("source")
        .and_then(|s| s.get("id"))
        .and_then(Value::as_str)
    {
        if let Some(raw) = src_id.strip_prefix("bimcraft:") {
            if let Ok(n) = raw.parse::<u64>() {
                if n != 0 {
                    return n;
                }
            }
        }
    }
    let mut h = Sha256::new();
    h.update(b"bimmux-bimcraft-uid-v1:");
    h.update(pname.as_bytes());
    let d = h.finalize();
    let n = u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]);
    if n == 0 { 1 } else { n }
}

fn ensure_required_types_buckets(project: &mut Map<String, Value>) {
    let types = project
        .entry("types".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .unwrap();
    for req in [
        "wall",
        "floor",
        "door",
        "window",
        "column",
        "roof",
        "ceiling",
        "railing",
        "toposolid",
    ] {
        types
            .entry(req.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
    }
}

fn normalize_bimc_color_rgb(val: Option<&Value>) -> [u8; 3] {
    let Some(arr) = val.and_then(Value::as_array) else {
        return [180, 180, 180];
    };
    if arr.len() < 3 {
        return [180, 180, 180];
    }
    let raw: Vec<f64> = arr.iter().take(3).filter_map(Value::as_f64).collect();
    if raw.len() < 3 {
        return [180, 180, 180];
    }
    let normalized = raw.iter().all(|v| (0.0..=1.0).contains(v))
        && raw.iter().any(|v| *v > 0.0 && *v < 1.0);
    let to_u8 = |v: f64| -> u8 {
        let scaled = if normalized { v * 255.0 } else { v };
        scaled.round().clamp(0.0, 255.0) as u8
    };
    [to_u8(raw[0]), to_u8(raw[1]), to_u8(raw[2])]
}

fn normalize_bimc_transparency(val: Option<&Value>) -> Option<u8> {
    let tr = val.and_then(Value::as_f64)?;
    if !tr.is_finite() || tr < 0.0 {
        return None;
    }
    let pct = if tr > 0.0 && tr <= 1.0 { tr * 100.0 } else { tr };
    Some(pct.round().clamp(0.0, 100.0) as u8)
}

fn ensure_bimc_material(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    mat_name: &str,
) -> String {
    let lib = project
        .entry("library".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .unwrap();
    let mat_guid = ensure_library_entry(lib, next_id, "material", mat_name);
    let mats = project
        .entry("materials".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .unwrap();
    mats.entry(mat_name.to_string())
        .or_insert_with(|| json!({ "color": [180, 180, 180] }));
    mat_guid
}

fn normalize_bimc_layer_function(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "structure" => "structure",
        "substrate" => "substrate",
        "thermal" | "insulation" => "thermal",
        "membrane" => "membrane",
        "finish" | "finish1" | "finish2" => "finish",
        _ => "structure",
    }
}

fn build_guid_to_name_from_project(project: &Map<String, Value>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(lib) = project.get("library").and_then(Value::as_object) {
        for entry in lib.values() {
            if let (Some(g), Some(n)) = (
                entry.get("guid").and_then(Value::as_str),
                entry.get("name").and_then(Value::as_str),
            ) {
                out.insert(g.to_string(), n.to_string());
            }
        }
    }
    out
}

fn resolve_curtain_wall_envelope(
    project: &Map<String, Value>,
    type_name: &str,
) -> Option<(f64, f64)> {
    let types = project.get("types").and_then(Value::as_object)?;
    let wall_t = types
        .get("wall")
        .and_then(Value::as_object)
        .and_then(|m| m.get(type_name))?;
    let layout = wall_t.get("curtain").filter(|v| v.is_object())?;
    let guid_to_name = build_guid_to_name_from_project(project);
    let resolve = |raw: &str| -> String {
        guid_to_name
            .get(raw)
            .cloned()
            .unwrap_or_else(|| raw.to_string())
    };
    let panels_map = types.get("curtain_panel").and_then(Value::as_object);
    let mullions_map = types.get("mullion").and_then(Value::as_object);

    let mut reach: Option<(f64, f64)> = None;
    let mut add = |offset: f64, size: f64| {
        let (front, back) = (offset + size * 0.5, size * 0.5 - offset);
        reach = Some(reach.map_or((front, back), |(f, b)| (f.max(front), b.max(back))));
    };

    if let Some(rows) = layout.get("panels").and_then(Value::as_array) {
        for row in rows {
            if let Some(cols) = row.as_array() {
                for p in cols {
                    if let Some(pr) = p.as_str() {
                        let pn = resolve(pr);
                        if let Some(pt) = panels_map.and_then(|m| m.get(&pn)) {
                            add(
                                pt.get("offset").and_then(Value::as_f64).unwrap_or(0.0),
                                pt.get("thickness").and_then(Value::as_f64).unwrap_or(0.0),
                            );
                        }
                    }
                }
            }
        }
    }
    if let Some(dp) = layout.get("default_panel").and_then(Value::as_str) {
        let pn = resolve(dp);
        if let Some(pt) = panels_map.and_then(|m| m.get(&pn)) {
            add(
                pt.get("offset").and_then(Value::as_f64).unwrap_or(0.0),
                pt.get("thickness").and_then(Value::as_f64).unwrap_or(0.0),
            );
        }
    }
    let mut visit_pick = |pick: &Value| {
        if let Some(mr) = pick.get("type").and_then(Value::as_str) {
            let mn = resolve(mr);
            if let Some(mt) = mullions_map.and_then(|m| m.get(&mn)) {
                let depth = mt
                    .get("profile")
                    .and_then(|p| p.get("depth"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let off_y = mt.get("offset_y").and_then(Value::as_f64).unwrap_or(0.0);
                add(off_y, depth);
            }
        }
    };
    for grid_key in ["vertical", "horizontal"] {
        if let Some(rows) = layout.get(grid_key).and_then(Value::as_array) {
            for row in rows {
                if let Some(cols) = row.as_array() {
                    for pick in cols {
                        if pick.is_object() {
                            visit_pick(pick);
                        }
                    }
                }
            }
        }
    }
    if let Some(borders) = layout.get("borders").and_then(Value::as_object) {
        for side in ["left", "right", "bottom", "top"] {
            if let Some(pick) = borders.get(side).filter(|v| v.is_object()) {
                visit_pick(pick);
            }
        }
    }

    let (front, back) = reach.unwrap_or((0.0, 0.0));
    let thickness = wall_t
        .get("thickness")
        .and_then(Value::as_f64)
        .filter(|t| *t > 0.0)
        .unwrap_or(front + back);
    Some((thickness, front))
}

fn resolve_plain_wall_type_geom(project: &Map<String, Value>, type_name: &str) -> Option<WallTypeGeom> {
    let wall_t = project
        .get("types")
        .and_then(|t| t.get("wall"))
        .and_then(Value::as_object)
        .and_then(|m| m.get(type_name))?;
    if wall_t.get("curtain").is_some_and(Value::is_object) {
        return None;
    }
    let mut sum_th = wall_t.get("thickness").and_then(Value::as_f64).unwrap_or(0.0);
    let mut core_span_opt: Option<(f64, f64)> = None;
    if let Some(layers) = wall_t.get("layers").and_then(Value::as_array) {
        let mut acc = 0.0f64;
        for l in layers {
            let th = l.get("thickness").and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
            let fn_s = l
                .get("function")
                .and_then(Value::as_str)
                .unwrap_or("structure");
            if fn_s.eq_ignore_ascii_case("structure") {
                core_span_opt = Some((core_span_opt.map_or(acc, |c| c.0), acc + th));
            }
            acc += th;
        }
        if sum_th <= 0.0 && acc > 0.0 {
            sum_th = acc;
        }
    }
    if sum_th > 0.0 {
        Some(WallTypeGeom {
            thickness_mm: sum_th,
            core_span: core_span_opt.unwrap_or((0.0, sum_th)),
        })
    } else {
        None
    }
}

fn sync_ir_system_types_to_bimc(
    ir_obj: &Map<String, Value>,
    ir_elements: &[Value],
    project: &mut Map<String, Value>,
    next_id: &mut u64,
) {
    let Some(stypes) = ir_obj.get("system_types").and_then(Value::as_array) else {
        return;
    };

    // Pass A: mullions and curtain panels first so curtain walls can resolve their thickness/envelope.
    for st in stypes {
        let kind = st.get("kind").and_then(Value::as_str).unwrap_or("");
        let Some(name) = st.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        match kind {
            "mullion" => {
                let already = project
                    .get("types")
                    .and_then(|t| t.get("mullion"))
                    .and_then(Value::as_object)
                    .is_some_and(|m| m.contains_key(name));
                if already {
                    continue;
                }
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
                let offset_y = st
                    .get("offset_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                let mat_ref = st
                    .get("material")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|m| ensure_bimc_material(project, next_id, m))
                    .unwrap_or_default();
                let lib = project
                    .entry("library".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                let _ = ensure_library_entry(lib, next_id, "type:mullion", name);
                let m_map = project
                    .entry("types".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry("mullion".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                m_map.insert(
                    name.to_string(),
                    json!({
                        "profile": { "kind": "rectangular", "width": width, "depth": depth },
                        "offset_x": 0.0,
                        "offset_y": offset_y,
                        "material": mat_ref
                    }),
                );
            }
            "curtain_panel" => {
                let already = project
                    .get("types")
                    .and_then(|t| t.get("curtain_panel"))
                    .and_then(Value::as_object)
                    .is_some_and(|m| m.contains_key(name));
                if already {
                    continue;
                }
                let thickness = st
                    .get("thickness_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(24.0);
                let offset = st
                    .get("offset_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                let mat_ref = st
                    .get("material")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|m| ensure_bimc_material(project, next_id, m))
                    .unwrap_or_default();
                let lib = project
                    .entry("library".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                let _ = ensure_library_entry(lib, next_id, "type:curtainpanel", name);
                let p_map = project
                    .entry("types".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry("curtain_panel".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                p_map.insert(
                    name.to_string(),
                    json!({
                        "thickness": thickness,
                        "offset": offset,
                        "material": mat_ref
                    }),
                );
            }
            _ => {}
        }
    }

    // Pass B: compound wall, floor, roof, ceiling, and curtain wall types.
    for st in stypes {
        let kind = st.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "wall" | "floor" | "roof" | "ceiling") {
            continue;
        }
        let Some(name) = st.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let already = project
            .get("types")
            .and_then(|t| t.get(kind))
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(name));
        if already {
            continue;
        }

        if kind == "wall" {
            if let Some(restored) = crate::curtain_source::restore_type(
                project,
                next_id,
                st,
                ensure_bimc_material,
                ensure_library_entry,
            ) {
                if let Some(lib) = project.get_mut("library").and_then(Value::as_object_mut) {
                    let _ = ensure_library_entry(lib, next_id, "type:wall", name);
                }
                project
                    .entry("types".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry("wall".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .insert(name.to_string(), restored);
                continue;
            }
            if let Some(curtain) = st.get("curtain").and_then(Value::as_object) {
                // Find column/row segments from the first IR wall element using this curtain wall type.
                let mut col_segs: Vec<f64> = Vec::new();
                let mut row_segs: Vec<f64> = Vec::new();
                for el in ir_elements {
                    if el.get("kind").and_then(Value::as_str) == Some("wall")
                        && el.get("type_name").and_then(Value::as_str) == Some(name)
                    {
                        if let Some(c) = el.get("curtain").and_then(Value::as_object) {
                            col_segs = c
                                .get("columns")
                                .and_then(Value::as_array)
                                .map(|a| {
                                    a.iter()
                                        .filter_map(Value::as_f64)
                                        .filter(|v| v.is_finite() && *v >= 10.0)
                                        .collect()
                                })
                                .unwrap_or_default();
                            row_segs = c
                                .get("rows")
                                .and_then(Value::as_array)
                                .map(|a| {
                                    a.iter()
                                        .filter_map(Value::as_f64)
                                        .filter(|v| v.is_finite() && *v >= 10.0)
                                        .collect()
                                })
                                .unwrap_or_default();
                            if !col_segs.is_empty() && !row_segs.is_empty() {
                                break;
                            }
                        }
                    }
                }
                if col_segs.is_empty() {
                    col_segs.push(1500.0);
                }
                if row_segs.is_empty() {
                    row_segs.push(2400.0);
                }
                col_segs.truncate(64);
                row_segs.truncate(64);
                let nc = col_segs.len();
                let nr = row_segs.len();

                let ensure_panel_ref =
                    |proj: &mut Map<String, Value>, nid: &mut u64, pname: &str| -> String {
                        let exists = proj
                            .get("types")
                            .and_then(|t| t.get("curtain_panel"))
                            .and_then(Value::as_object)
                            .is_some_and(|m| m.contains_key(pname));
                        if !exists {
                            proj.entry("types".to_string())
                                .or_insert_with(|| Value::Object(Map::new()))
                                .as_object_mut()
                                .unwrap()
                                .entry("curtain_panel".to_string())
                                .or_insert_with(|| Value::Object(Map::new()))
                                .as_object_mut()
                                .unwrap()
                                .insert(
                                    pname.to_string(),
                                    json!({ "thickness": 24.0, "offset": 0.0, "material": "" }),
                                );
                        }
                        let lib = proj
                            .entry("library".to_string())
                            .or_insert_with(|| Value::Object(Map::new()))
                            .as_object_mut()
                            .unwrap();
                        ensure_library_entry(lib, nid, "type:curtainpanel", pname)
                    };
                let ensure_mullion_ref =
                    |proj: &mut Map<String, Value>, nid: &mut u64, mname: &str| -> String {
                        let exists = proj
                            .get("types")
                            .and_then(|t| t.get("mullion"))
                            .and_then(Value::as_object)
                            .is_some_and(|m| m.contains_key(mname));
                        if !exists {
                            proj.entry("types".to_string())
                                .or_insert_with(|| Value::Object(Map::new()))
                                .as_object_mut()
                                .unwrap()
                                .entry("mullion".to_string())
                                .or_insert_with(|| Value::Object(Map::new()))
                                .as_object_mut()
                                .unwrap()
                                .insert(
                                    mname.to_string(),
                                    json!({
                                        "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 },
                                        "offset_x": 0.0,
                                        "offset_y": 50.0,
                                        "material": ""
                                    }),
                                );
                        }
                        let lib = proj
                            .entry("library".to_string())
                            .or_insert_with(|| Value::Object(Map::new()))
                            .as_object_mut()
                            .unwrap();
                        ensure_library_entry(lib, nid, "type:mullion", mname)
                    };

                let panel_name_opt = curtain
                    .get("panel")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let panel_guid = panel_name_opt.map(|p| ensure_panel_ref(project, next_id, p));
                let mullions_obj = curtain.get("mullions").and_then(Value::as_object);
                let pick_m = |proj: &mut Map<String, Value>, nid: &mut u64, key: &str| -> Value {
                    match mullions_obj
                        .and_then(|m| m.get(key))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        Some(mn) => json!({ "type": ensure_mullion_ref(proj, nid, mn) }),
                        None => Value::Null,
                    }
                };
                let v_pick = pick_m(project, next_id, "vertical");
                let h_pick = pick_m(project, next_id, "horizontal");
                let b_left = pick_m(project, next_id, "left");
                let b_right = pick_m(project, next_id, "right");
                let b_bottom = pick_m(project, next_id, "bottom");
                let b_top = pick_m(project, next_id, "top");

                let panel_cell = panel_guid.as_ref().map_or(Value::Null, |g| json!(g));
                let panels_grid = vec![vec![panel_cell; nc]; nr];
                let vert_grid = vec![vec![v_pick; nc]; nr];
                let horiz_grid = vec![vec![h_pick; nc]; nr];
                let continuous = curtain
                    .get("continuous")
                    .and_then(Value::as_str)
                    .filter(|s| *s == "horizontal")
                    .unwrap_or("vertical");

                let mut layout_obj = json!({
                    "columns": { "segments": col_segs, "fit": "flexible", "justify": "start" },
                    "rows": { "segments": row_segs, "fit": "flexible", "justify": "start" },
                    "panels": panels_grid,
                    "vertical": vert_grid,
                    "horizontal": horiz_grid,
                    "borders": {
                        "left": b_left,
                        "right": b_right,
                        "bottom": b_bottom,
                        "top": b_top
                    },
                    "continuous": continuous,
                    "min_panel": 50.0
                });
                if let Some(pn) = panel_name_opt {
                    layout_obj["default_panel"] = json!(pn);
                }

                let lib = project
                    .entry("library".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                let _ = ensure_library_entry(lib, next_id, "type:wall", name);
                project
                    .entry("types".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry("wall".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .insert(
                        name.to_string(),
                        json!({ "thickness": 0.0, "curtain": layout_obj }),
                    );
                if let Some((th, _)) = resolve_curtain_wall_envelope(project, name) {
                    if let Some(wt) = project
                        .get_mut("types")
                        .and_then(|t| t.get_mut("wall"))
                        .and_then(Value::as_object_mut)
                        .and_then(|m| m.get_mut(name))
                        .and_then(Value::as_object_mut)
                    {
                        wt.insert("thickness".to_string(), json!(th));
                    }
                }
                continue;
            }
        }

        // Plain layered wall / floor / roof / ceiling type
        let mut out_layers = Vec::new();
        let mut layer_sum = 0.0f64;
        let mut has_variable = false;
        if let Some(layers) = st.get("layers").and_then(Value::as_array) {
            for l in layers.iter().take(32) {
                let raw_fn = l
                    .get("function")
                    .and_then(Value::as_str)
                    .unwrap_or("structure");
                let mut func = normalize_bimc_layer_function(raw_fn);
                let lt = l
                    .get("thickness_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .unwrap_or(0.0);
                if lt <= 0.0 && func != "membrane" {
                    func = "membrane";
                }
                layer_sum += lt;
                let mut lo = Map::new();
                lo.insert("function".to_string(), json!(func));
                lo.insert("thickness".to_string(), json!(lt));
                if let Some(mname) = l
                    .get("material")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let mat_guid = ensure_bimc_material(project, next_id, mname);
                    lo.insert("material".to_string(), json!(mat_guid));
                }
                if matches!(kind, "floor" | "roof")
                    && !has_variable
                    && l.get("variable").and_then(Value::as_bool).unwrap_or(false)
                {
                    lo.insert("variable".to_string(), json!(true));
                    has_variable = true;
                }
                out_layers.push(Value::Object(lo));
            }
        }

        let default_thick = match kind {
            "ceiling" => 20.0,
            "roof" => 300.0,
            _ => 200.0,
        };
        let thick = if !out_layers.is_empty() && layer_sum > 0.0 {
            layer_sum
        } else {
            out_layers.clear();
            st.get("thickness_mm")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(default_thick)
        };

        let lib = project
            .entry("library".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap();
        let _ = ensure_library_entry(lib, next_id, &format!("type:{}", kind), name);
        let mut to = Map::new();
        to.insert("thickness".to_string(), json!(thick));
        if !out_layers.is_empty() {
            to.insert("layers".to_string(), Value::Array(out_layers));
        }
        project
            .entry("types".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap()
            .entry(kind.to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap()
            .insert(name.to_string(), Value::Object(to));
    }
}

fn ir_value_as_mm(val: &Value, unit_scale: f64) -> Option<f64> {
    if let Some(n) = val.as_f64() {
        return n.is_finite().then_some(n * unit_scale);
    }
    if let Some(obj) = val.as_object() {
        let v = obj.get("value").and_then(Value::as_f64)?;
        if !v.is_finite() {
            return None;
        }
        let u = obj.get("unit").and_then(Value::as_str).unwrap_or("mm");
        return Some(match u {
            "m" => v * 1000.0,
            "cm" => v * 10.0,
            "ft" => v * 304.8,
            "in" => v * 25.4,
            _ => v,
        });
    }
    None
}

fn extract_opening_dims_from_ir_def(
    fdef: Option<&Value>,
    type_name: &str,
    el: &Value,
    is_window: bool,
    unit_scale: f64,
) -> (f64, f64, f64) {
    let def_w = if is_window { 1200.0 } else { 900.0 };
    let def_h = if is_window { 1500.0 } else { 2100.0 };
    let def_sill = if is_window { 900.0 } else { 0.0 };
    let mut width: Option<f64> = None;
    let mut height: Option<f64> = None;
    let mut sill: Option<f64> = None;

    if let Some(fd) = fdef {
        if let Some(types) = fd.get("types").and_then(Value::as_array) {
            if let Some(t_obj) = types.iter().find(|t| {
                t.get("name").and_then(Value::as_str) == Some(type_name)
                    || t.get("key").and_then(Value::as_str) == Some(type_name)
            }) {
                if let Some(vals) = t_obj.get("values").and_then(Value::as_object) {
                    for (k, v) in vals {
                        let kl = k.to_ascii_lowercase();
                        if kl == "width" {
                            width = ir_value_as_mm(v, 1.0).filter(|x| *x > 0.0);
                        } else if kl == "height" {
                            height = ir_value_as_mm(v, 1.0).filter(|x| *x > 0.0);
                        } else if kl == "sill height" || kl == "sill_height" || kl == "sill" {
                            sill = ir_value_as_mm(v, 1.0);
                        }
                    }
                }
            }
        }
        if let Some(params) = fd.get("parameters").and_then(Value::as_array) {
            for p in params {
                let pname = p
                    .get("name")
                    .or_else(|| p.get("key"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if let Some(dv) = p.get("default") {
                    if width.is_none() && pname == "width" {
                        width = ir_value_as_mm(dv, 1.0).filter(|x| *x > 0.0);
                    } else if height.is_none() && pname == "height" {
                        height = ir_value_as_mm(dv, 1.0).filter(|x| *x > 0.0);
                    } else if sill.is_none()
                        && (pname == "sill height" || pname == "sill_height" || pname == "sill")
                    {
                        sill = ir_value_as_mm(dv, 1.0);
                    }
                }
            }
        }
    }

    if let Some(ep) = el.get("parameters").and_then(Value::as_object) {
        if width.is_none() {
            width = ep
                .get("Width")
                .or_else(|| ep.get("width"))
                .and_then(|v| ir_value_as_mm(v, unit_scale))
                .filter(|x| *x > 0.0);
        }
        if height.is_none() {
            height = ep
                .get("Height")
                .or_else(|| ep.get("height"))
                .and_then(|v| ir_value_as_mm(v, unit_scale))
                .filter(|x| *x > 0.0);
        }
    }

    (
        width.unwrap_or(def_w),
        height.unwrap_or(def_h),
        sill.unwrap_or(def_sill),
    )
}

fn expr_json_from_ir(v: &Value) -> Option<Value> {
    if let Some(n) = v.as_f64() {
        return n.is_finite().then(|| json!(n));
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(n) = trimmed.parse::<f64>() {
            if n.is_finite() {
                return Some(json!(n));
            }
        }
        return Some(json!(trimmed));
    }
    None
}

const BIMC_MAX_TRIANGLES_PER_FORM: usize = 100_000;
const BIMC_MAX_SKETCH_LINES: usize = 1000;

fn map_revit_category_to_bimcraft(revit_cat: &str) -> &'static str {
    match revit_cat.trim() {
        "OST_Doors" => "door",
        "OST_Windows" => "window",
        "OST_Furniture" | "OST_FurnitureSystems" => "furniture",
        "OST_Casework" => "casework",
        "OST_PlumbingFixtures" => "plumbing",
        "OST_PipeFitting" => "pipefitting",
        "OST_PipeAccessory" => "pipeaccessory",
        "OST_LightingFixtures" => "lighting",
        "OST_MechanicalEquipment" | "OST_ElectricalEquipment" => "equipment",
        "OST_ElectricalFixtures" => "outlet",
        "OST_DuctTerminal" => "airterminal",
        "OST_ProfileFamilies" => "profile",
        _ => "generic",
    }
}

fn is_valid_bimc_family_category(cat: &str) -> bool {
    matches!(
        cat,
        "furniture"
            | "casework"
            | "plumbing"
            | "drain"
            | "pipefitting"
            | "pipeaccessory"
            | "equipment"
            | "outlet"
            | "switch"
            | "airterminal"
            | "earthing"
            | "inspectionbox"
            | "lighting"
            | "generic"
            | "dataoutlet"
            | "voiceoutlet"
            | "patchpanel"
            | "rack"
            | "door"
            | "window"
    )
}

fn resolve_bimc_component_category(fdef: Option<&Value>) -> &'static str {
    if let Some(fd) = fdef {
        if let Some(bc) = fd
            .get("source_meta")
            .and_then(|m| m.get("bimcraft_category"))
            .and_then(Value::as_str)
            .map(str::trim)
        {
            // Never return door/window/annotation/title_block/profile for a placed Component.
            if is_valid_bimc_family_category(bc) && !matches!(bc, "door" | "window") {
                return match bc {
                    "furniture" => "furniture",
                    "casework" => "casework",
                    "plumbing" => "plumbing",
                    "drain" => "drain",
                    "pipefitting" => "pipefitting",
                    "pipeaccessory" => "pipeaccessory",
                    "equipment" => "equipment",
                    "outlet" => "outlet",
                    "switch" => "switch",
                    "airterminal" => "airterminal",
                    "earthing" => "earthing",
                    "inspectionbox" => "inspectionbox",
                    "lighting" => "lighting",
                    "dataoutlet" => "dataoutlet",
                    "voiceoutlet" => "voiceoutlet",
                    "patchpanel" => "patchpanel",
                    "rack" => "rack",
                    _ => "generic",
                };
            }
        }
        if let Some(rc) = fd.get("category").and_then(Value::as_str) {
            let mapped = map_revit_category_to_bimcraft(rc);
            if !matches!(mapped, "door" | "window" | "profile") {
                return mapped;
            }
        }
    }
    "generic"
}

fn bimc_host_for_ir_form(pf: &Value, valid_plane_guids: &HashSet<String>) -> Value {
    if let Some(hp) = pf
        .get("host_plane")
        .and_then(Value::as_str)
        .filter(|g| valid_plane_guids.contains(*g))
    {
        return json!({ "plane": hp });
    }
    let plane_guid = match pf
        .get("plane")
        .and_then(Value::as_str)
        .unwrap_or("xy")
        .to_ascii_lowercase()
        .as_str()
    {
        "xz" => BIMC_PLANE_FRONT_BACK,
        "yz" => BIMC_PLANE_LEFT_RIGHT,
        _ => BIMC_PLANE_REF_LEVEL,
    };
    json!({ "plane": plane_guid })
}

fn resolve_bimc_form_material(
    pf: &Value,
    material_param_names: &HashSet<String>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
) -> Option<String> {
    if let Some(mp) = pf
        .get("material_param")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && material_param_names.contains(*s))
    {
        return Some(mp.to_string());
    }
    pf.get("material")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|mname| ensure_bimc_material(project, next_id, mname))
}

fn ir_curves_to_bimc_sketch(curves: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    let read_pt2_expr = |v: Option<&Value>| -> Option<[Value; 2]> {
        let a = v?.as_array()?;
        if a.len() < 2 {
            return None;
        }
        Some([expr_json_from_ir(&a[0])?, expr_json_from_ir(&a[1])?])
    };
    for c in curves {
        let ctype = c.get("type").and_then(Value::as_str).unwrap_or("line");
        match ctype {
            "circle" => {
                let Some(center) = read_pt2_expr(c.get("center").or_else(|| c.get("centre"))) else {
                    continue;
                };
                let Some(radius) = c.get("radius").and_then(expr_json_from_ir) else {
                    continue;
                };
                if radius.as_f64().is_some_and(|r| r <= 1e-4) {
                    continue;
                }
                out.push(json!({ "centre": center, "radius": radius }));
            }
            "arc" => {
                let (Some(s), Some(e)) = (read_pt2_expr(c.get("start")), read_pt2_expr(c.get("end")))
                else {
                    continue;
                };
                let turn = c
                    .get("turn_deg")
                    .or_else(|| c.get("turn"))
                    .and_then(expr_json_from_ir)
                    .or_else(|| {
                        let (Some(sx), Some(sy), Some(ex), Some(ey)) =
                            (s[0].as_f64(), s[1].as_f64(), e[0].as_f64(), e[1].as_f64())
                        else {
                            return None;
                        };
                        let m = c.get("mid").and_then(Value::as_array)?;
                        if m.len() < 2 {
                            return None;
                        }
                        let (mx, my) = (m[0].as_f64()?, m[1].as_f64()?);
                        let arc_p = bimmux_geom::fit_arc_2d([sx, sy], [mx, my], [ex, ey])?;
                        let deg = arc_p.sweep.to_degrees();
                        (deg.is_finite() && deg.abs() > 1e-4 && deg.abs() < 359.999)
                            .then(|| json!(deg))
                    });
                let mut line = Map::new();
                line.insert("start".to_string(), json!(s));
                line.insert("end".to_string(), json!(e));
                if let Some(t) = turn {
                    if !t.as_f64().is_some_and(|d| d.abs() <= 1e-4) {
                        line.insert("turn".to_string(), t);
                    }
                }
                out.push(Value::Object(line));
            }
            "elliptical_arc" => {
                // Tessellate elliptical arcs to straight chords (BIMCraft FormLine supports lines/arcs/circles).
                let Some(ca) = c
                    .get("center")
                    .or_else(|| c.get("centre"))
                    .and_then(Value::as_array)
                else {
                    continue;
                };
                if ca.len() < 2 {
                    continue;
                }
                let (Some(cx), Some(cy), Some(rx), Some(ry)) = (
                    ca[0].as_f64().or_else(|| ca[0].as_str().and_then(|s| s.parse().ok())),
                    ca[1].as_f64().or_else(|| ca[1].as_str().and_then(|s| s.parse().ok())),
                    c.get("rx").and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))),
                    c.get("ry").and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))),
                ) else {
                    continue;
                };
                let rot = c
                    .get("rotation_deg")
                    .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                    .unwrap_or(0.0)
                    .to_radians();
                let a0 = c
                    .get("start_deg")
                    .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                    .unwrap_or(0.0);
                let a1 = c
                    .get("end_deg")
                    .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                    .unwrap_or(360.0);
                let n = (((a1 - a0).abs() / 15.0).ceil() as usize).clamp(8, 48);
                let (sr, cr) = rot.sin_cos();
                let pt_at = |deg: f64| -> [f64; 2] {
                    let r = deg.to_radians();
                    let lx = rx * r.cos();
                    let ly = ry * r.sin();
                    [cx + lx * cr - ly * sr, cy + lx * sr + ly * cr]
                };
                for k in 0..n {
                    let p0 = pt_at(a0 + (a1 - a0) * (k as f64) / (n as f64));
                    let p1 = pt_at(a0 + (a1 - a0) * ((k + 1) as f64) / (n as f64));
                    if (p1[0] - p0[0]).hypot(p1[1] - p0[1]) > 1e-4 {
                        out.push(json!({ "start": p0, "end": p1 }));
                    }
                }
            }
            _ => {
                let (Some(s), Some(e)) = (read_pt2_expr(c.get("start")), read_pt2_expr(c.get("end")))
                else {
                    continue;
                };
                if let (Some(sx), Some(sy), Some(ex), Some(ey)) =
                    (s[0].as_f64(), s[1].as_f64(), e[0].as_f64(), e[1].as_f64())
                {
                    if (ex - sx).hypot(ey - sy) <= 1e-4 {
                        continue;
                    }
                }
                out.push(json!({ "start": s, "end": e }));
            }
        }
    }
    out
}

fn ir_profile_to_bimc_sketch(profile: &[Value], holes: Option<&[Value]>) -> Vec<Value> {
    let mut out = Vec::new();
    let mut push_ring = |ring: &[Value]| {
        let mut pts: Vec<[Value; 2]> = Vec::with_capacity(ring.len());
        for p in ring {
            let Some(a) = p.as_array() else {
                continue;
            };
            if a.len() < 2 {
                continue;
            }
            let (Some(u), Some(v)) = (expr_json_from_ir(&a[0]), expr_json_from_ir(&a[1])) else {
                continue;
            };
            if let Some(prev) = pts.last() {
                if let (Some(pu), Some(pv), Some(cu), Some(cv)) =
                    (prev[0].as_f64(), prev[1].as_f64(), u.as_f64(), v.as_f64())
                {
                    if (cu - pu).hypot(cv - pv) <= 1e-4 {
                        continue;
                    }
                }
            }
            pts.push([u, v]);
        }
        if pts.len() >= 2 {
            let first = &pts[0];
            let last = pts.last().unwrap();
            if let (Some(fu), Some(fv), Some(lu), Some(lv)) = (
                first[0].as_f64(),
                first[1].as_f64(),
                last[0].as_f64(),
                last[1].as_f64(),
            ) {
                if (lu - fu).hypot(lv - fv) <= 1e-4 {
                    pts.pop();
                }
            }
        }
        if pts.len() < 3 {
            return;
        }
        for i in 0..pts.len() {
            let a = &pts[i];
            let b = &pts[(i + 1) % pts.len()];
            out.push(json!({ "start": [a[0], a[1]], "end": [b[0], b[1]] }));
        }
    };
    push_ring(profile);
    if let Some(h_arr) = holes {
        for h in h_arr {
            if let Some(ha) = h.as_array() {
                push_ring(ha);
            }
        }
    }
    out
}

fn ir_mesh_to_bimc_tris(mesh: &Value) -> Vec<Value> {
    let Some(verts) = mesh.get("vertices").and_then(Value::as_array) else {
        return Vec::new();
    };
    let pts: Vec<[f64; 3]> = verts
        .iter()
        .filter_map(|v| {
            let a = v.as_array()?;
            if a.len() < 3 {
                return None;
            }
            let (x, y, z) = (a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?);
            if x.is_finite()
                && y.is_finite()
                && z.is_finite()
                && x.abs() <= 1e9
                && y.abs() <= 1e9
                && z.abs() <= 1e9
            {
                Some([x, y, z])
            } else {
                None
            }
        })
        .collect();
    if pts.len() < 3 {
        return Vec::new();
    }
    let mut tris = Vec::new();
    // Standard IR v0.3 inline_mesh uses `faces: [[i, j, k], ...]` (triangles or quads).
    if let Some(faces) = mesh.get("faces").and_then(Value::as_array) {
        for f in faces {
            let Some(fa) = f.as_array() else {
                continue;
            };
            if fa.len() == 3 {
                if let (Some(i0), Some(i1), Some(i2)) =
                    (fa[0].as_u64(), fa[1].as_u64(), fa[2].as_u64())
                {
                    if let (Some(&a), Some(&b), Some(&c)) =
                        (pts.get(i0 as usize), pts.get(i1 as usize), pts.get(i2 as usize))
                    {
                        tris.push(json!([a, b, c]));
                    }
                }
            } else if fa.len() >= 4 {
                let idxs: Vec<usize> = fa
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|i| i as usize)
                    .collect();
                if idxs.len() >= 4 {
                    for k in 1..idxs.len() - 1 {
                        if let (Some(&a), Some(&b), Some(&c)) =
                            (pts.get(idxs[0]), pts.get(idxs[k]), pts.get(idxs[k + 1]))
                        {
                            tris.push(json!([a, b, c]));
                        }
                    }
                }
            }
        }
    } else if let Some(indices) = mesh.get("indices").and_then(Value::as_array) {
        let idxs: Vec<usize> = indices
            .iter()
            .filter_map(Value::as_u64)
            .map(|i| i as usize)
            .collect();
        for tri in idxs.as_chunks::<3>().0 {
            if let (Some(&a), Some(&b), Some(&c)) =
                (pts.get(tri[0]), pts.get(tri[1]), pts.get(tri[2]))
            {
                tris.push(json!([a, b, c]));
            }
        }
    }
    tris
}

fn push_bimc_mesh_forms(
    tris: Vec<Value>,
    mat_guid: Option<&str>,
    visible_expr: Option<&str>,
    is_void: bool,
    forms_out: &mut Vec<Value>,
) {
    if tris.is_empty() {
        return;
    }
    for chunk in tris.chunks(BIMC_MAX_TRIANGLES_PER_FORM) {
        let mut fo = Map::new();
        fo.insert("mesh".to_string(), Value::Array(chunk.to_vec()));
        if is_void {
            fo.insert("void".to_string(), json!(true));
        }
        if let Some(m) = mat_guid.filter(|s| !s.is_empty()) {
            fo.insert("material".to_string(), json!(m));
        }
        if let Some(v) = visible_expr.filter(|s| !s.is_empty()) {
            fo.insert("visible".to_string(), json!(v));
        }
        forms_out.push(Value::Object(fo));
    }
}

type BakedMeshGroup = (Vec<Value>, Option<String>);

fn extract_baked_mesh_groups(
    entry: &Value,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
) -> Vec<BakedMeshGroup> {
    let mut groups = Vec::new();
    let mut handle_one = |obj: &Value, proj: &mut Map<String, Value>, nid: &mut u64| {
        let Some(mesh) = obj.get("mesh") else {
            return;
        };
        let tris = ir_mesh_to_bimc_tris(mesh);
        if tris.is_empty() {
            return;
        }
        let mat_guid = obj
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|m| ensure_bimc_material(proj, nid, m));
        groups.push((tris, mat_guid));
    };
    if let Some(arr) = entry.as_array() {
        for item in arr {
            handle_one(item, project, next_id);
        }
    } else if entry.is_object() {
        handle_one(entry, project, next_id);
    }
    groups
}

struct BuiltBimcForms {
    forms: Vec<Value>,
    /// Optional synthetic integer type parameter `(param_name, type_name -> index)` when
    /// baked-only families have distinct meshes across multiple types.
    type_variant_selector: Option<(String, BTreeMap<String, i64>)>,
}

#[allow(clippy::too_many_arguments)]
fn build_bimc_forms_from_ir_def(
    fdef: &Value,
    type_name: &str,
    material_param_names: &HashSet<String>,
    valid_plane_guids: &HashSet<String>,
    existing_param_names: &HashSet<String>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
) -> BuiltBimcForms {
    let mut forms_out = Vec::new();
    if let Some(pforms) = fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
    {
        for pf in pforms {
            // Skip secondary loop pieces whose parent multi-loop sketch was already emitted via `curves`.
            if pf
                .get("curves_merged_into")
                .and_then(Value::as_str)
                .is_some()
            {
                continue;
            }
            let kind = pf.get("kind").and_then(Value::as_str).unwrap_or("");
            let is_void = pf.get("is_void").and_then(Value::as_bool).unwrap_or(false);
            let void_cuts = if is_void {
                pf.get("cuts")
                    .and_then(Value::as_str)
                    .filter(|s| matches!(*s, "both" | "host" | "forms"))
            } else {
                None
            };
            let visible_expr = pf
                .get("visible")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mat_ref = resolve_bimc_form_material(pf, material_param_names, project, next_id);

            match kind {
                "box_extrusion" => {
                    let (Some(x0), Some(x1), Some(y0), Some(y1), Some(z0), Some(z1)) = (
                        pf.get("x0").and_then(expr_json_from_ir),
                        pf.get("x1").and_then(expr_json_from_ir),
                        pf.get("y0").and_then(expr_json_from_ir),
                        pf.get("y1").and_then(expr_json_from_ir),
                        pf.get("z0").and_then(expr_json_from_ir),
                        pf.get("z1").and_then(expr_json_from_ir),
                    ) else {
                        if let Some(fm) = pf.get("fallback_mesh") {
                            let tris = ir_mesh_to_bimc_tris(fm);
                            push_bimc_mesh_forms(
                                tris,
                                mat_ref.as_deref(),
                                visible_expr,
                                is_void,
                                &mut forms_out,
                            );
                        }
                        continue;
                    };
                    if let (Some(nx0), Some(nx1), Some(ny0), Some(ny1), Some(nz0), Some(nz1)) = (
                        x0.as_f64(),
                        x1.as_f64(),
                        y0.as_f64(),
                        y1.as_f64(),
                        z0.as_f64(),
                        z1.as_f64(),
                    ) {
                        if (nx1 - nx0).abs() <= 1e-3
                            || (ny1 - ny0).abs() <= 1e-3
                            || (nz1 - nz0).abs() <= 1e-3
                        {
                            continue;
                        }
                    }
                    let mut fo = Map::new();
                    fo.insert("host".to_string(), json!({ "plane": BIMC_PLANE_REF_LEVEL }));
                    fo.insert(
                        "sketch".to_string(),
                        json!([
                            { "start": [x0.clone(), y0.clone()], "end": [x1.clone(), y0.clone()] },
                            { "start": [x1.clone(), y0.clone()], "end": [x1.clone(), y1.clone()] },
                            { "start": [x1.clone(), y1.clone()], "end": [x0.clone(), y1.clone()] },
                            { "start": [x0.clone(), y1.clone()], "end": [x0, y0] }
                        ]),
                    );
                    fo.insert("from".to_string(), z0);
                    fo.insert("to".to_string(), z1);
                    if is_void {
                        fo.insert("void".to_string(), json!(true));
                        if let Some(vc) = void_cuts {
                            fo.insert("cuts".to_string(), json!(vc));
                        }
                    }
                    if let Some(vis) = visible_expr {
                        fo.insert("visible".to_string(), json!(vis));
                    }
                    if let Some(m) = mat_ref {
                        fo.insert("material".to_string(), json!(m));
                    }
                    forms_out.push(Value::Object(fo));
                }
                "polygon_extrusion" => {
                    let from_v = pf
                        .get("from")
                        .and_then(expr_json_from_ir)
                        .unwrap_or_else(|| json!(0.0));
                    let to_v = pf
                        .get("to")
                        .and_then(expr_json_from_ir)
                        .unwrap_or_else(|| json!(0.0));
                    let sketch = if let Some(curves) = pf.get("curves").and_then(Value::as_array) {
                        ir_curves_to_bimc_sketch(curves)
                    } else if let Some(prof) = pf.get("profile").and_then(Value::as_array) {
                        ir_profile_to_bimc_sketch(
                            prof,
                            pf.get("holes").and_then(Value::as_array).map(Vec::as_slice),
                        )
                    } else {
                        Vec::new()
                    };
                    let degenerate_span = from_v
                        .as_f64()
                        .zip(to_v.as_f64())
                        .is_some_and(|(a, b)| (b - a).abs() <= 1e-3);
                    if !sketch.is_empty()
                        && sketch.len() <= BIMC_MAX_SKETCH_LINES
                        && !degenerate_span
                    {
                        let mut fo = Map::new();
                        fo.insert(
                            "host".to_string(),
                            bimc_host_for_ir_form(pf, valid_plane_guids),
                        );
                        fo.insert("sketch".to_string(), Value::Array(sketch));
                        fo.insert("from".to_string(), from_v);
                        fo.insert("to".to_string(), to_v);
                        if is_void {
                            fo.insert("void".to_string(), json!(true));
                            if let Some(vc) = void_cuts {
                                fo.insert("cuts".to_string(), json!(vc));
                            }
                        }
                        if let Some(vis) = visible_expr {
                            fo.insert("visible".to_string(), json!(vis));
                        }
                        if let Some(m) = mat_ref {
                            fo.insert("material".to_string(), json!(m));
                        }
                        forms_out.push(Value::Object(fo));
                    } else if let Some(fm) = pf.get("fallback_mesh") {
                        let tris = ir_mesh_to_bimc_tris(fm);
                        push_bimc_mesh_forms(
                            tris,
                            mat_ref.as_deref(),
                            visible_expr,
                            is_void,
                            &mut forms_out,
                        );
                    }
                }
                "blend" => {
                    let from_v = pf
                        .get("from")
                        .and_then(expr_json_from_ir)
                        .unwrap_or_else(|| json!(0.0));
                    let to_v = pf
                        .get("to")
                        .and_then(expr_json_from_ir)
                        .unwrap_or_else(|| json!(0.0));
                    let bot_sketch = if let Some(bc) =
                        pf.get("bottom_curves").and_then(Value::as_array)
                    {
                        ir_curves_to_bimc_sketch(bc)
                    } else if let Some(bp) = pf.get("bottom_profile").and_then(Value::as_array) {
                        ir_profile_to_bimc_sketch(bp, None)
                    } else {
                        Vec::new()
                    };
                    let top_sketch = if let Some(tc) =
                        pf.get("top_curves").and_then(Value::as_array)
                    {
                        ir_curves_to_bimc_sketch(tc)
                    } else if let Some(tp) = pf.get("top_profile").and_then(Value::as_array) {
                        ir_profile_to_bimc_sketch(tp, None)
                    } else {
                        Vec::new()
                    };
                    let degenerate_span = from_v
                        .as_f64()
                        .zip(to_v.as_f64())
                        .is_some_and(|(a, b)| (b - a).abs() <= 1e-3);
                    if !bot_sketch.is_empty()
                        && !top_sketch.is_empty()
                        && bot_sketch.len() <= BIMC_MAX_SKETCH_LINES
                        && top_sketch.len() <= BIMC_MAX_SKETCH_LINES
                        && !degenerate_span
                    {
                        let mut fo = Map::new();
                        fo.insert(
                            "host".to_string(),
                            bimc_host_for_ir_form(pf, valid_plane_guids),
                        );
                        fo.insert("sketch".to_string(), Value::Array(bot_sketch));
                        fo.insert("top".to_string(), Value::Array(top_sketch));
                        fo.insert("from".to_string(), from_v);
                        fo.insert("to".to_string(), to_v);
                        if is_void {
                            fo.insert("void".to_string(), json!(true));
                            if let Some(vc) = void_cuts {
                                fo.insert("cuts".to_string(), json!(vc));
                            }
                        }
                        if let Some(vis) = visible_expr {
                            fo.insert("visible".to_string(), json!(vis));
                        }
                        if let Some(m) = mat_ref {
                            fo.insert("material".to_string(), json!(m));
                        }
                        forms_out.push(Value::Object(fo));
                    } else if let Some(fm) = pf.get("fallback_mesh") {
                        let tris = ir_mesh_to_bimc_tris(fm);
                        push_bimc_mesh_forms(
                            tris,
                            mat_ref.as_deref(),
                            visible_expr,
                            is_void,
                            &mut forms_out,
                        );
                    }
                }
                _ => {
                    if let Some(fm) = pf.get("fallback_mesh") {
                        let tris = ir_mesh_to_bimc_tris(fm);
                        push_bimc_mesh_forms(
                            tris,
                            mat_ref.as_deref(),
                            visible_expr,
                            is_void,
                            &mut forms_out,
                        );
                    }
                }
            }
        }
    }
    if !forms_out.is_empty() {
        return BuiltBimcForms {
            forms: forms_out,
            type_variant_selector: None,
        };
    }

    // Fallback: baked triangle mesh(es) from IR family_definitions (supports both single object
    // and multi-material array entries, `faces` and `indices`, and distinct per-type baked meshes).
    let Some(baked_map) = fdef.get("baked").and_then(Value::as_object) else {
        return BuiltBimcForms {
            forms: forms_out,
            type_variant_selector: None,
        };
    };

    let mut per_type_groups: Vec<(String, Vec<BakedMeshGroup>)> = Vec::new();
    for (tn, entry) in baked_map {
        let groups = extract_baked_mesh_groups(entry, project, next_id);
        if !groups.is_empty() {
            per_type_groups.push((tn.clone(), groups));
        }
    }
    if per_type_groups.is_empty() {
        return BuiltBimcForms {
            forms: forms_out,
            type_variant_selector: None,
        };
    }

    // Check if all baked types share identical geometry/materials; if so, emit once without selector.
    let all_same = per_type_groups
        .iter()
        .skip(1)
        .all(|(_, g)| *g == per_type_groups[0].1);

    if all_same || per_type_groups.len() == 1 {
        let chosen = per_type_groups
            .iter()
            .find(|(tn, _)| tn == type_name)
            .unwrap_or(&per_type_groups[0]);
        for (tris, mat_guid) in &chosen.1 {
            push_bimc_mesh_forms(tris.clone(), mat_guid.as_deref(), None, false, &mut forms_out);
        }
        return BuiltBimcForms {
            forms: forms_out,
            type_variant_selector: None,
        };
    }

    // Multiple types with distinct baked meshes: gate each type's mesh forms with an integer selector.
    let mut sel_name = "BimmuxTypeIndex".to_string();
    let mut suffix = 1usize;
    while existing_param_names.contains(&sel_name) {
        suffix += 1;
        sel_name = format!("BimmuxTypeIndex_{}", suffix);
    }
    let mut map_out: BTreeMap<String, i64> = BTreeMap::new();
    let mut unique_groups: Vec<(i64, Vec<BakedMeshGroup>)> = Vec::new();
    for (tn, groups) in per_type_groups {
        if let Some((idx, _)) = unique_groups.iter().find(|(_, g)| *g == groups) {
            map_out.insert(tn, *idx);
        } else {
            let idx = (unique_groups.len() + 1) as i64;
            map_out.insert(tn, idx);
            unique_groups.push((idx, groups));
        }
    }
    for (idx, groups) in unique_groups {
        let vis = format!("{} = {}", sel_name, idx);
        for (tris, mat_guid) in groups {
            push_bimc_mesh_forms(
                tris,
                mat_guid.as_deref(),
                Some(&vis),
                false,
                &mut forms_out,
            );
        }
    }
    BuiltBimcForms {
        forms: forms_out,
        type_variant_selector: Some((sel_name, map_out)),
    }
}

#[allow(clippy::too_many_arguments)]
fn ensure_bimc_family_and_type(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    fam_name: &str,
    type_name: &str,
    cat_s: &str,
    fdef: Option<&Value>,
    opening_dims: Option<(f64, f64, f64)>,
    work_plane_based: bool,
) -> (String, String) {
    let is_hosted = matches!(cat_s, "door" | "window");
    let already_exists = project
        .get("families")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key(fam_name));

    if !already_exists {
        let mut params_out: Vec<Value> = Vec::new();
        let mut param_names: HashSet<String> = HashSet::new();
        let mut type_param_kinds: HashMap<String, &'static str> = HashMap::new();
        let mut material_param_names: HashSet<String> = HashSet::new();

        if let Some(fd) = fdef {
            if let Some(params) = fd.get("parameters").and_then(Value::as_array) {
                for p in params {
                    let pname = p
                        .get("name")
                        .or_else(|| p.get("key"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if pname.is_empty()
                        || !is_bimcraft_nameable(pname)
                        || (is_hosted && pname == "Wall Thickness")
                        || !param_names.insert(pname.to_string())
                    {
                        continue;
                    }
                    let spec = p.get("spec").and_then(Value::as_str).unwrap_or("length");
                    let kind = match spec {
                        "length" => "length",
                        "number" => "number",
                        "integer" => "integer",
                        "area" => "area",
                        "volume" => "volume",
                        "angle" => "angle",
                        "yes_no" | "boolean" | "yesno" => "yesno",
                        "material" => "material",
                        "url" => "url",
                        "family_type" | "familytype" => "familytype",
                        _ => "text",
                    };
                    if kind == "material" {
                        material_param_names.insert(pname.to_string());
                    }
                    let is_instance = p.get("scope").and_then(Value::as_str) == Some("instance");
                    let formula_opt = p
                        .get("formula")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|f| {
                            !f.is_empty()
                                && !matches!(kind, "material" | "text" | "url" | "familytype")
                        });
                    let mut po = Map::new();
                    po.insert("name".to_string(), json!(pname));
                    po.insert("kind".to_string(), json!(kind));
                    if kind == "familytype" {
                        let of_cat = p
                            .get("family_type_category")
                            .and_then(Value::as_str)
                            .map(map_revit_category_to_bimcraft)
                            .unwrap_or("generic");
                        po.insert("of".to_string(), json!(of_cat));
                    }
                    if is_instance {
                        po.insert("instance".to_string(), json!(true));
                    } else if formula_opt.is_none() {
                        type_param_kinds.insert(pname.to_string(), kind);
                    }
                    if let Some(f) = formula_opt {
                        po.insert("formula".to_string(), json!(f));
                    }
                    if let Some(dv) = p.get("default") {
                        match kind {
                            "length" | "number" | "area" | "volume" | "angle" => {
                                if let Some(mm) = ir_value_as_mm(dv, 1.0) {
                                    po.insert("value".to_string(), json!(mm));
                                }
                            }
                            "integer" => {
                                if let Some(mm) = ir_value_as_mm(dv, 1.0) {
                                    po.insert("value".to_string(), json!(mm.round() as i64));
                                }
                            }
                            "yesno" => {
                                if let Some(b) = dv
                                    .as_bool()
                                    .or_else(|| dv.get("value").and_then(Value::as_bool))
                                {
                                    po.insert("value".to_string(), json!(b));
                                }
                            }
                            "material" => {
                                if let Some(ms) = dv
                                    .as_str()
                                    .or_else(|| dv.get("value").and_then(Value::as_str))
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    let mg = ensure_bimc_material(project, next_id, ms);
                                    po.insert("value".to_string(), json!(mg));
                                }
                            }
                            _ => {
                                if let Some(raw_v) = dv.get("value") {
                                    po.insert("value".to_string(), raw_v.clone());
                                } else if !dv.is_object() {
                                    po.insert("value".to_string(), dv.clone());
                                }
                            }
                        }
                    }
                    params_out.push(Value::Object(po));
                }
            }
        }

        if is_hosted {
            let (dw, dh, _) = opening_dims.unwrap_or((900.0, 2100.0, 0.0));
            for (req, def_v) in [("Width", dw), ("Height", dh)] {
                if !param_names.contains(req) {
                    params_out.push(json!({
                        "name": req,
                        "kind": "length",
                        "value": def_v
                    }));
                    param_names.insert(req.to_string());
                    type_param_kinds.insert(req.to_string(), "length");
                }
            }
        }

        // Collect custom non-datum reference planes from IR parametric spec if present.
        let mut custom_planes_out: Vec<Value> = Vec::new();
        let mut valid_plane_guids: HashSet<String> = HashSet::from([
            BIMC_PLANE_REF_LEVEL.to_string(),
            BIMC_PLANE_FRONT_BACK.to_string(),
            BIMC_PLANE_LEFT_RIGHT.to_string(),
        ]);
        if let Some(planes_arr) = fdef
            .and_then(|fd| fd.get("parametric"))
            .and_then(|p| p.get("planes"))
            .and_then(Value::as_array)
        {
            let mut seen_names: HashSet<String> = HashSet::from([
                "Ref. Level".to_string(),
                "Center (Front/Back)".to_string(),
                "Center (Left/Right)".to_string(),
            ]);
            for p in planes_arr {
                let Some(pg) = p.get("guid").and_then(Value::as_str).filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if is_bimc_datum_guid(pg) || valid_plane_guids.contains(pg) {
                    continue;
                }
                let (Some(s), Some(e), Some(u)) = (
                    p.get("start").and_then(Value::as_array),
                    p.get("end").and_then(Value::as_array),
                    p.get("up").and_then(Value::as_array),
                ) else {
                    continue;
                };
                if s.len() < 3 || e.len() < 3 || u.len() < 3 {
                    continue;
                }
                let mut po = Map::new();
                po.insert("guid".to_string(), json!(pg));
                if let Some(n) = p
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !seen_names.contains(*s))
                {
                    seen_names.insert(n.to_string());
                    po.insert("name".to_string(), json!(n));
                }
                po.insert("start".to_string(), json!([s[0], s[1], s[2]]));
                po.insert("end".to_string(), json!([e[0], e[1], e[2]]));
                po.insert("up".to_string(), json!([u[0], u[1], u[2]]));
                po.insert("reference".to_string(), json!("weak"));
                valid_plane_guids.insert(pg.to_string());
                custom_planes_out.push(Value::Object(po));
            }
        }

        let built = fdef
            .map(|fd| {
                build_bimc_forms_from_ir_def(
                    fd,
                    type_name,
                    &material_param_names,
                    &valid_plane_guids,
                    &param_names,
                    project,
                    next_id,
                )
            })
            .unwrap_or(BuiltBimcForms {
                forms: Vec::new(),
                type_variant_selector: None,
            });

        if let Some((ref sel_name, _)) = built.type_variant_selector {
            params_out.push(json!({
                "name": sel_name,
                "kind": "integer",
                "value": 1
            }));
            param_names.insert(sel_name.clone());
            type_param_kinds.insert(sel_name.clone(), "integer");
        }

        let mut types_map = Map::new();
        if let Some(fd) = fdef {
            if let Some(t_arr) = fd.get("types").and_then(Value::as_array) {
                for t in t_arr {
                    let Some(tn) = t
                        .get("name")
                        .or_else(|| t.get("key"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let mut tv = Map::new();
                    if let Some(vals) = t.get("values").and_then(Value::as_object) {
                        for (k, v) in vals {
                            let Some(&pkind) = type_param_kinds.get(k) else {
                                continue;
                            };
                            match pkind {
                                "length" | "number" | "area" | "volume" | "angle" => {
                                    if let Some(mm) = ir_value_as_mm(v, 1.0) {
                                        tv.insert(k.clone(), json!(mm));
                                    }
                                }
                                "integer" => {
                                    if let Some(mm) = ir_value_as_mm(v, 1.0) {
                                        tv.insert(k.clone(), json!(mm.round() as i64));
                                    }
                                }
                                "yesno" => {
                                    if let Some(b) = v
                                        .as_bool()
                                        .or_else(|| v.get("value").and_then(Value::as_bool))
                                    {
                                        tv.insert(k.clone(), json!(b));
                                    }
                                }
                                "material" => {
                                    if let Some(ms) = v
                                        .as_str()
                                        .or_else(|| v.get("value").and_then(Value::as_str))
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                    {
                                        let mg = ensure_bimc_material(project, next_id, ms);
                                        tv.insert(k.clone(), json!(mg));
                                    }
                                }
                                "familytype" => {}
                                _ => {
                                    if let Some(s) = v.as_str() {
                                        tv.insert(k.clone(), json!(s));
                                    }
                                }
                            }
                        }
                    }
                    if is_hosted {
                        let (dw, dh, _) = opening_dims.unwrap_or((900.0, 2100.0, 0.0));
                        if type_param_kinds.contains_key("Width") {
                            tv.entry("Width".to_string()).or_insert_with(|| json!(dw));
                        }
                        if type_param_kinds.contains_key("Height") {
                            tv.entry("Height".to_string()).or_insert_with(|| json!(dh));
                        }
                    }
                    if let Some((ref sel_name, ref sel_map)) = built.type_variant_selector {
                        if let Some(&idx) = sel_map.get(tn) {
                            tv.insert(sel_name.clone(), json!(idx));
                        }
                    }
                    types_map.insert(tn.to_string(), Value::Object(tv));
                }
            }
        }

        if !types_map.contains_key(type_name) {
            let mut tv = Map::new();
            if let Some((w, h, _)) = opening_dims {
                if is_hosted {
                    if type_param_kinds.contains_key("Width") {
                        tv.insert("Width".to_string(), json!(w));
                    }
                    if type_param_kinds.contains_key("Height") {
                        tv.insert("Height".to_string(), json!(h));
                    }
                }
            }
            if let Some((ref sel_name, ref sel_map)) = built.type_variant_selector {
                let idx = sel_map.get(type_name).copied().unwrap_or(1);
                tv.insert(sel_name.clone(), json!(idx));
            }
            types_map.insert(type_name.to_string(), Value::Object(tv));
        }

        let mut fam_obj = Map::new();
        fam_obj.insert("category".to_string(), json!(cat_s));
        if let Some(fd) = fdef {
            if let Some(op) = fd
                .get("source_meta")
                .and_then(|m| m.get("bimcraft_operation"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if is_hosted && !(cat_s == "window" && matches!(op, "sectional" | "roller")) {
                    fam_obj.insert("operation".to_string(), json!(op));
                }
            }
        }
        if !params_out.is_empty() {
            fam_obj.insert("parameters".to_string(), Value::Array(params_out));
        }
        fam_obj.insert("types".to_string(), Value::Object(types_map));
        if !custom_planes_out.is_empty() {
            fam_obj.insert("planes".to_string(), Value::Array(custom_planes_out));
        }
        if !built.forms.is_empty() {
            fam_obj.insert("forms".to_string(), Value::Array(built.forms));
        }
        if work_plane_based
            || fdef
                .and_then(|fd| fd.get("work_plane_based"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            fam_obj.insert("work_plane_based".to_string(), json!(true));
        }
        project
            .entry("families".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap()
            .insert(fam_name.to_string(), Value::Object(fam_obj));
    } else if let Some(fam_obj) = project
        .get_mut("families")
        .and_then(Value::as_object_mut)
        .and_then(|m| m.get_mut(fam_name))
        .and_then(Value::as_object_mut)
    {
        // Existing family (e.g. from --base or an earlier element): never overwrite!
        // Only add the requested type if missing, setting valid type-scoped parameters.
        let type_param_names: HashSet<String> = fam_obj
            .get("parameters")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|p| {
                        !p.get("instance").and_then(Value::as_bool).unwrap_or(false)
                            && !p.get("reporting").and_then(Value::as_bool).unwrap_or(false)
                            && p.get("formula").and_then(Value::as_str).is_none()
                    })
                    .filter_map(|p| p.get("name").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let types_map = fam_obj
            .entry("types".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap();
        if !types_map.contains_key(type_name) {
            let mut tv = Map::new();
            if let Some((w, h, _)) = opening_dims {
                if is_hosted {
                    if type_param_names.contains("Width") {
                        tv.insert("Width".to_string(), json!(w));
                    }
                    if type_param_names.contains("Height") {
                        tv.insert("Height".to_string(), json!(h));
                    }
                }
            }
            types_map.insert(type_name.to_string(), Value::Object(tv));
        }
    }

    let lib = project
        .entry("library".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .unwrap();
    let fam_guid = ensure_library_entry(lib, next_id, "family", fam_name);
    let ft_guid = ensure_library_entry(
        lib,
        next_id,
        "family-type",
        &format!("{}: {}", fam_name, type_name),
    );
    (fam_guid, ft_guid)
}

pub(crate) fn deterministic_guid(namespace: &str, seed: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"bimmux-bimcraft-v1:");
    h.update(namespace.as_bytes());
    h.update(b":");
    h.update(seed.as_bytes());
    let d = h.finalize();
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-5{:01x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        d[0], d[1], d[2], d[3],
        d[4], d[5],
        d[6] & 0x0f, d[7],
        (d[8] & 0x3f) | 0x80, d[9],
        d[10], d[11], d[12], d[13], d[14], d[15]
    )
}

fn ensure_library_entry(
    library: &mut Map<String, Value>,
    next_id: &mut u64,
    kind: &str,
    name: &str,
) -> String {
    for entry in library.values() {
        if entry.get("kind").and_then(Value::as_str) == Some(kind)
            && entry.get("name").and_then(Value::as_str) == Some(name)
        {
            if let Some(g) = entry.get("guid").and_then(Value::as_str) {
                return g.to_string();
            }
        }
    }
    let guid = deterministic_guid(kind, name);
    while library.contains_key(&next_id.to_string()) {
        *next_id += 1;
    }
    let id = *next_id;
    *next_id += 1;
    library.insert(
        id.to_string(),
        json!({
            "kind": kind,
            "name": name,
            "guid": guid,
        }),
    );
    guid
}

fn ensure_readonly_roundtrip_parameters(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    diagnostics: &mut Vec<Value>,
) {
    let lib = project
        .entry("library".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .unwrap();
    let _g_sync = ensure_library_entry(lib, next_id, "parameter", "bimmux_sync_key");
    let _g_uid = ensure_library_entry(lib, next_id, "parameter", "revit_unique_id");

    let valid_rt_cats: Vec<String> = ROUNDTRIP_PARAM_CATEGORIES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let valid_rt_cats =
        filter_bimcraft_param_categories("bimmux_sync_key", &valid_rt_cats, diagnostics);

    let params = project
        .entry("parameters".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .unwrap();

    for (pname, desc) in [
        (
            "bimmux_sync_key",
            "Canonical bimmux sync_key preserved across Revit <-> BIMCraft round-trip (read-only).",
        ),
        (
            "revit_unique_id",
            "Revit Element UniqueId for lossless in-place adoption in SyncEngine (read-only).",
        ),
    ] {
        let entry = params.entry(pname.to_string()).or_insert_with(|| {
            json!({
                "kind": "text",
                "description": desc,
                "group": "Identity Data",
                "read_only": true,
                "scope": "instance",
                "categories": valid_rt_cats
            })
        });
        if let Some(obj) = entry.as_object_mut() {
            let mut merged: Vec<String> = obj
                .get("categories")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            for c in &valid_rt_cats {
                if !merged.iter().any(|x| x == c) {
                    merged.push(c.clone());
                }
            }
            let filtered = filter_bimcraft_param_categories(pname, &merged, diagnostics);
            obj.insert("categories".to_string(), json!(filtered));
        }
    }
}

fn read_point3_mm(val: Option<&Value>, unit_scale: f64) -> Option<[f64; 3]> {
    let arr = val?.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    Some([
        arr[0].as_f64()? * unit_scale,
        arr[1].as_f64()? * unit_scale,
        arr[2].as_f64()? * unit_scale,
    ])
}

fn curve_loop_to_pts2(loop_val: Option<&Value>, unit_scale: f64) -> Vec<[f64; 2]> {
    let mut pts = Vec::new();
    let Some(arr) = loop_val.and_then(Value::as_array) else {
        return pts;
    };
    for seg in arr {
        if let Some(p) = read_point3_mm(seg.get("start"), unit_scale) {
            pts.push([p[0], p[1]]);
        }
    }
    pts
}

pub struct BimcWriteResult {
    pub project: Value,
    pub written: usize,
    pub updated: usize,
    pub skipped: usize,
    pub empty_body: usize,
    pub diagnostics: Vec<Value>,
}

#[allow(dead_code)]
pub fn convert_ir_to_bimc_project(
    ir: &Value,
    base_project: Option<Value>,
    project_name: Option<&str>,
) -> Result<(Value, usize, usize), CliError> {
    let res = convert_ir_to_bimc_project_with_diagnostics(ir, base_project, project_name)?;
    Ok((res.project, res.written, res.updated))
}

pub fn convert_ir_to_bimc_project_with_diagnostics(
    ir: &Value,
    base_project: Option<Value>,
    project_name: Option<&str>,
) -> Result<BimcWriteResult, CliError> {
    let ir_obj = ir.as_object().ok_or_else(|| {
        CliError::validation(
            "INVALID_IR",
            "Scene/BIM IR root must be a JSON object.",
            "Pipe output of `bimmux pull` or a valid Scene/BIM IR JSON file.",
            None,
        )
    })?;
    let unit_scale = match ir_obj.get("units").and_then(Value::as_str).unwrap_or("mm") {
        "m" => 1000.0,
        _ => 1.0,
    };

    let mut diagnostics: Vec<Value> = Vec::new();
    let has_base = base_project.is_some();
    let pname = project_name
        .map(str::to_string)
        .or_else(|| {
            ir_obj
                .get("source")
                .and_then(|s| s.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "Bimmux Roundtrip".to_string());

    let mut project = match base_project {
        Some(Value::Object(mut m)) => {
            if !m.get("uid").is_some_and(Value::is_u64) {
                m.insert(
                    "uid".to_string(),
                    json!(deterministic_project_uid(ir_obj, &pname)),
                );
            }
            ensure_required_types_buckets(&mut m);
            m
        }
        _ => {
            let mut m = Map::new();
            m.insert("format".to_string(), json!(22));
            m.insert("name".to_string(), json!(pname));
            m.insert(
                "uid".to_string(),
                json!(deterministic_project_uid(ir_obj, &pname)),
            );
            m.insert("next_id".to_string(), json!(100000));
            m.insert("units".to_string(), json!("mm"));
            m.insert("materials".to_string(), Value::Object(Map::new()));
            m.insert(
                "types".to_string(),
                json!({
                    "wall": {},
                    "floor": {},
                    "door": {},
                    "window": {},
                    "column": {},
                    "roof": {},
                    "ceiling": {},
                    "railing": {},
                    "toposolid": {}
                }),
            );
            m.insert("families".to_string(), Value::Object(Map::new()));
            m.insert("library".to_string(), Value::Object(Map::new()));
            m.insert("parameters".to_string(), Value::Object(Map::new()));
            m.insert("elements".to_string(), Value::Object(Map::new()));
            m
        }
    };

    let mut next_id: u64 = project
        .get("next_id")
        .and_then(Value::as_u64)
        .unwrap_or(100000)
        .max(100000);

    // Older bimmux versions wrote areas, which BIMCraft cannot open: a base with them would spoil the result again.
    if let Some(elems) = project.get_mut("elements").and_then(Value::as_object_mut) {
        let before = elems.len();
        elems.retain(|_, e| e.get("category").and_then(Value::as_str) != Some("area"));
        let removed = before - elems.len();
        if removed > 0 {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_BASE_AREAS_REMOVED",
                "message": format!(
                    "Left out {removed} 'area' record(s) of the base project: BIMCraft has no area element and cannot open a file with one."
                ),
                "metrics": { "count": removed }
            }));
        }
    }

    // Index existing elements by bimmux_sync_key, guid, and level/grid name (when merging onto --base)
    let mut existing_id_by_sync_key: HashMap<String, String> = HashMap::new();
    let mut existing_id_by_guid = crate::guids::GuidIndex::default();
    let mut existing_level_id_by_name: HashMap<String, String> = HashMap::new();
    let mut existing_grid_id_by_name: HashMap<String, String> = HashMap::new();
    let mut level_guid_by_name: HashMap<String, (String, f64)> = HashMap::new();
    // (wall_id, wall_guid, bimc_start, bimc_end, arc_deg, loc_to_mid_ratio, base_z, base_offset, is_curtain)
    #[allow(clippy::type_complexity)]
    let mut wall_info_by_sync_key: HashMap<
        String,
        (String, String, [f64; 2], [f64; 2], f64, f64, f64, f64, bool),
    > = HashMap::new();
    let mut host_guid_by_sync_key: HashMap<String, String> = HashMap::new();
    let mut curtain_openings_by_wall_id: HashMap<String, Vec<[i64; 2]>> = HashMap::new();

    if let Some(elems) = project.get("elements").and_then(Value::as_object) {
        let base_guid_to_name = build_guid_to_name_from_project(&project);
        for (id_s, el) in elems {
            if let Ok(n) = id_s.parse::<u64>() {
                next_id = next_id.max(n + 1);
            }
            let g = el.get("guid").and_then(Value::as_str).unwrap_or("");
            if !g.is_empty() {
                existing_id_by_guid.insert_base(g.to_string(), id_s.clone());
            }
            if let Some(params_obj) = el.get("params").and_then(Value::as_object) {
                for (pk, pv) in params_obj {
                    let pname = base_guid_to_name
                        .get(pk)
                        .map(String::as_str)
                        .unwrap_or(pk.as_str());
                    if pname.eq_ignore_ascii_case("bimmux_sync_key")
                        || pname.eq_ignore_ascii_case("bimpipe_sync_key")
                    {
                        if let Some(sk) = pv.as_str() {
                            existing_id_by_sync_key.insert(sk.to_string(), id_s.clone());
                        }
                    }
                }
            }
            let cat = el.get("category").and_then(Value::as_str).unwrap_or("");
            if cat == "level" {
                if let (Some(name), Some(elev)) = (
                    el.get("name").and_then(Value::as_str),
                    el.get("elevation").and_then(Value::as_f64),
                ) {
                    existing_level_id_by_name.insert(name.to_string(), id_s.clone());
                    if !g.is_empty() {
                        level_guid_by_name.insert(name.to_string(), (g.to_string(), elev));
                    }
                }
            } else if cat == "grid" {
                if let Some(name) = el.get("name").and_then(Value::as_str) {
                    existing_grid_id_by_name.insert(name.to_string(), id_s.clone());
                }
            }
        }
    }

    ensure_readonly_roundtrip_parameters(&mut project, &mut next_id, &mut diagnostics);

    // Ensure IR materials & system_types are present in project
    if let Some(mats) = ir_obj.get("materials").and_then(Value::as_array) {
        for m in mats {
            let Some(name) = m.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let lib = project
                .entry("library".to_string())
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .unwrap();
            let _ = ensure_library_entry(lib, &mut next_id, "material", name);
            let mats_map = project
                .entry("materials".to_string())
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .unwrap();
            mats_map.entry(name.to_string()).or_insert_with(|| {
                let mut mo = Map::new();
                mo.insert(
                    "color".to_string(),
                    json!(normalize_bimc_color_rgb(m.get("color_rgb"))),
                );
                if let Some(tr) = normalize_bimc_transparency(m.get("transparency")) {
                    if tr > 0 {
                        mo.insert("transparency".to_string(), json!(tr));
                    }
                }
                if let Some(d) = m
                    .get("density_kg_m3")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                {
                    mo.insert("density".to_string(), json!(d));
                }
                Value::Object(mo)
            });
        }
    }

    let ir_elements = ir_obj
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let ir_elements =
        crate::shafts::promote_split_parts(ir_elements, &existing_id_by_guid, &mut diagnostics);
    let ir_elements: &[Value] = &ir_elements;

    // Index IR family_definitions by key and by name for door/window/component reconstruction.
    let mut family_def_by_key: HashMap<String, &Value> = HashMap::new();
    let mut family_def_by_name: HashMap<String, &Value> = HashMap::new();
    if let Some(fdefs) = ir_obj.get("family_definitions").and_then(Value::as_array) {
        for fd in fdefs {
            if let Some(k) = fd.get("key").and_then(Value::as_str) {
                family_def_by_key.insert(k.to_string(), fd);
            }
            if let Some(n) = fd.get("name").and_then(Value::as_str) {
                family_def_by_name.insert(n.to_string(), fd);
            }
        }
    }

    sync_ir_system_types_to_bimc(ir_obj, ir_elements, &mut project, &mut next_id);
    crate::toposolid::sync_toposolid_system_types_to_bimc(
        ir_obj,
        &mut project,
        &mut next_id,
        ensure_library_entry,
    );

    let write_shaft_ctx = crate::shafts::WriteBaseShaftContext::from_project(
        &project,
        ir_elements,
        unit_scale,
        curve_loop_to_pts2,
    );

    let mut written_count = 0usize;
    let mut updated_count = 0usize;
    let mut written_elem_id_by_ir_idx: HashMap<usize, String> = HashMap::new();

    // Pass 1: Levels (so hosts & elements can reference level GUIDs)
    for (ir_idx, el) in ir_elements.iter().enumerate() {
        if el.get("kind").and_then(Value::as_str) != Some("level") {
            continue;
        }
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let name = el.get("name").and_then(Value::as_str).unwrap_or("Level 1");
        let elev = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * unit_scale;

        let (id_str, guid, is_upd) = if let Some(eid) = existing_level_id_by_name.get(name) {
            let g = project
                .get("elements")
                .and_then(Value::as_object)
                .and_then(|m| m.get(eid))
                .and_then(|e| e.get("guid"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| deterministic_guid("level", name));
            (eid.clone(), g, true)
        } else {
            resolve_or_alloc_bimc_slot(
                &mut project,
                &mut next_id,
                sk,
                el,
                &existing_id_by_sync_key,
                &existing_id_by_guid,
                "level",
            )
        };
        let mut rec = project
            .get("elements")
            .and_then(Value::as_object)
            .and_then(|m| m.get(&id_str))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!("level"));
        rec.insert("name".to_string(), json!(name));
        rec.insert("elevation".to_string(), json!(elev));
        // BIMCraft Level has deny_unknown_fields and no `params` field.
        rec.remove("params");

        existing_level_id_by_name.insert(name.to_string(), id_str.clone());
        level_guid_by_name.insert(name.to_string(), (guid, elev));
        written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
        project
            .get_mut("elements")
            .and_then(Value::as_object_mut)
            .unwrap()
            .insert(id_str, Value::Object(rec));
        written_count += 1;
        if is_upd {
            updated_count += 1;
        }
    }

    // Ensure at least one default level exists
    if level_guid_by_name.is_empty() {
        let g = existing_id_by_guid.claim_generated("level", "Level 1");
        while project
            .get("elements")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&next_id.to_string()))
            || project
                .get("library")
                .and_then(Value::as_object)
                .is_some_and(|m| m.contains_key(&next_id.to_string()))
        {
            next_id += 1;
        }
        let id_s = next_id.to_string();
        next_id += 1;
        project
            .get_mut("elements")
            .and_then(Value::as_object_mut)
            .unwrap()
            .insert(
                id_s,
                json!({
                    "guid": g,
                    "category": "level",
                    "name": "Level 1",
                    "elevation": 0.0
                }),
            );
        level_guid_by_name.insert("Level 1".to_string(), (g, 0.0));
    }

    let resolve_level = |lvl_map: &HashMap<String, (String, f64)>, name: Option<&str>| -> (String, f64) {
        if let Some(n) = name {
            if let Some(found) = lvl_map.get(n) {
                return found.clone();
            }
        }
        lvl_map
            .values()
            .next()
            .cloned()
            .unwrap_or_else(|| (deterministic_guid("level", "Level 1"), 0.0))
    };

    // Pass 2: Grids, Walls, Floors, Roofs, Ceilings, Toposolids, Stairs, Ramps, Property Lines
    for (ir_idx, el) in ir_elements.iter().enumerate() {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let revit_uid = el
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str);

        match kind {
            "grid" => {
                let (Some(s), Some(e)) = (
                    read_point3_mm(el.get("curve").and_then(|c| c.get("start")), unit_scale),
                    read_point3_mm(el.get("curve").and_then(|c| c.get("end")), unit_scale),
                ) else {
                    continue;
                };
                let gname = el.get("name").and_then(Value::as_str).unwrap_or("1");
                let (id_str, guid, is_upd) = if let Some(eid) = existing_grid_id_by_name.get(gname) {
                    let g = project
                        .get("elements")
                        .and_then(Value::as_object)
                        .and_then(|m| m.get(eid))
                        .and_then(|e| e.get("guid"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| deterministic_guid("grid", gname));
                    (eid.clone(), g, true)
                } else {
                    resolve_or_alloc_bimc_slot(
                        &mut project,
                        &mut next_id,
                        sk,
                        el,
                        &existing_id_by_sync_key,
                        &existing_id_by_guid,
                        "grid",
                    )
                };
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("grid"));
                rec.insert("name".to_string(), json!(gname));
                if !rec
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    let default_grid_type = project
                        .get("grid_types")
                        .and_then(Value::as_object)
                        .and_then(|m| m.keys().next())
                        .cloned()
                        .unwrap_or_else(|| "Grid - ISO 128".to_string());
                    rec.insert("type".to_string(), json!(default_grid_type));
                }
                rec.insert("start".to_string(), json!([s[0], s[1]]));
                rec.insert("end".to_string(), json!([e[0], e[1]]));
                // BIMCraft Grid has deny_unknown_fields and no `params` field.
                rec.remove("params");
                existing_grid_id_by_name.insert(gname.to_string(), id_str.clone());
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "property_line" => {
                let mut pts: Vec<[f64; 2]> = bimmux_geom::parse_property_line_ring(el, unit_scale)
                    .iter()
                    .map(|p| [p[0], p[1]])
                    .collect();
                if pts.is_empty() {
                    // Flat [x, y] points.
                    let flat = el.get("boundary").and_then(Value::as_array).into_iter().flatten();
                    for a in flat.filter_map(Value::as_array).filter(|a| a.len() == 2) {
                        if let Some((x, y)) = a[0].as_f64().zip(a[1].as_f64()) {
                            pts.push([x * unit_scale, y * unit_scale]);
                        }
                    }
                    pts.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) <= 1e-3);
                    if pts.len() >= 2 && (pts[0][0] - pts[pts.len() - 1][0]).hypot(pts[0][1] - pts[pts.len() - 1][1]) <= 1e-3 {
                        pts.pop();
                    }
                }
                // Vertices that only follow the terrain are not part of the plan outline.
                bimmux_geom::drop_collinear_xy(&mut pts, 0.5);
                if pts.len() < 3 || polygon_area_xy_mm2(&pts) <= 1.0 {
                    continue;
                }
                if signed_area_xy(&pts) < 0.0 {
                    pts.reverse();
                }
                let (lvl_guid, _) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut project,
                    &mut next_id,
                    sk,
                    el,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    "propertyline",
                );
                let pl_name = el
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Property Line");
                // BIMCraft PropertyLine has deny_unknown_fields and no `params` field.
                let mut rec = Map::new();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("propertyline"));
                rec.insert("name".to_string(), json!(pl_name));
                rec.insert("level".to_string(), json!(lvl_guid));
                rec.insert("points".to_string(), json!(pts));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "wall" => {
                let (Some(s), Some(e)) = (
                    read_point3_mm(el.get("curve").and_then(|c| c.get("start")), unit_scale),
                    read_point3_mm(el.get("curve").and_then(|c| c.get("end")), unit_scale),
                ) else {
                    continue;
                };
                let (lvl_guid, lvl_elev) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let type_name = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Generic - 200mm");
                // Ensure wall type exists in project.types.wall (never overwrite existing --base type).
                project
                    .entry("types".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry("wall".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry(type_name.to_string())
                    .or_insert_with(|| json!({ "thickness": 200.0 }));
                let lib = project
                    .entry("library".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                let type_guid = ensure_library_entry(lib, &mut next_id, "type:wall", type_name);

                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut project,
                    &mut next_id,
                    sk,
                    el,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    "wall",
                );
                let base_offset = el
                    .get("base_offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(s[2] - lvl_elev);
                let height = el
                    .get("height")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(3000.0);

                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let arc_deg = if el
                    .get("curve")
                    .and_then(|c| c.get("type"))
                    .and_then(Value::as_str)
                    == Some("arc")
                {
                    read_point3_mm(el.get("curve").and_then(|c| c.get("mid")), unit_scale)
                        .and_then(|m| {
                            bimmux_geom::fit_arc_2d([s[0], s[1]], [m[0], m[1]], [e[0], e[1]])
                        })
                        .map(|a| a.sweep.to_degrees())
                        .unwrap_or(0.0)
                } else {
                    0.0
                };

                if rec.get("curtain").is_none() {
                    match crate::curtain_source::restore_edits(
                        &mut project,
                        &mut next_id,
                        el,
                        ensure_bimc_material,
                        ensure_library_entry,
                    ) {
                        Ok(Some(edits)) => {
                            rec.insert("curtain".to_string(), edits);
                        }
                        Ok(None) => {}
                        Err(()) => diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_CURTAIN_EDITS_DROPPED",
                            "message": format!(
                                "Curtain wall {} has a changed grid; its removed segments and replaced panels were not written.",
                                sk
                            ),
                            "metrics": { "sync_key": sk }
                        })),
                    }
                }

                // Reverse the read-side wall-line shift so BIMCraft places the wall at the exact same location.
                let curtain_env = resolve_curtain_wall_envelope(&project, type_name);
                let is_curtain = curtain_env.is_some();
                if is_curtain {
                    let loc_ok = rec
                        .get("location")
                        .and_then(Value::as_str)
                        .is_some_and(|l| l == "exterior-finish" || l == "interior-finish");
                    if !loc_ok {
                        rec.insert("location".to_string(), json!("exterior-finish"));
                    }
                }
                let ir_len = wall_length([s[0], s[1]], [e[0], e[1]], arc_deg);
                let (bimc_s, bimc_e) = if let Some((cw_thick, cw_front)) = curtain_env {
                    let shift =
                        grid_plane_offset(&Value::Object(rec.clone()), cw_thick, cw_front);
                    if shift.abs() > 1e-6 {
                        offset_wall_line([s[0], s[1]], [e[0], e[1]], arc_deg, -shift)
                    } else {
                        ([s[0], s[1]], [e[0], e[1]])
                    }
                } else {
                    let wgeom = resolve_plain_wall_type_geom(&project, type_name);
                    match plain_wall_middle_offset(&Value::Object(rec.clone()), wgeom) {
                        Some(shift) if shift.abs() > 1e-6 => {
                            offset_wall_line([s[0], s[1]], [e[0], e[1]], arc_deg, -shift)
                        }
                        _ => ([s[0], s[1]], [e[0], e[1]]),
                    }
                };
                let bimc_len = wall_length(bimc_s, bimc_e, arc_deg);
                let loc_to_mid_ratio = ir_len / bimc_len.max(1e-6);

                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("wall"));
                rec.insert("type".to_string(), json!(type_guid));
                rec.insert("level".to_string(), json!(lvl_guid));
                rec.insert("start".to_string(), json!(bimc_s));
                rec.insert("end".to_string(), json!(bimc_e));
                if arc_deg.abs() > 1e-4 {
                    rec.insert("arc".to_string(), json!(arc_deg));
                } else {
                    rec.remove("arc");
                }
                rec.insert("height".to_string(), json!(height));
                rec.insert("base_offset".to_string(), json!(base_offset));
                if let Some(to) = el
                    .get("top_offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                {
                    if to.abs() > 1e-6 {
                        rec.insert("top_offset".to_string(), json!(to));
                    } else {
                        rec.remove("top_offset");
                    }
                }
                if let Some(tl) = el.get("top_level").and_then(Value::as_str) {
                    if let Some((tlg, _)) = level_guid_by_name.get(tl) {
                        rec.insert("top_level".to_string(), json!(tlg));
                    }
                }
                if let Some(sl) = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_slant"))
                    .or_else(|| el.get("slant_deg"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && v.abs() > 1e-6)
                {
                    rec.insert("slant".to_string(), json!(sl));
                }
                if el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_join"))
                    .and_then(Value::as_bool)
                    == Some(false)
                    || el.get("join_ends").and_then(Value::as_bool) == Some(false)
                {
                    rec.insert("join".to_string(), json!(false));
                }
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                stamp_bimc_curtain_part_params(&mut rec, el.get("curtain"));

                wall_info_by_sync_key.insert(
                    sk.to_string(),
                    (
                        id_str.clone(),
                        guid.clone(),
                        bimc_s,
                        bimc_e,
                        arc_deg,
                        loc_to_mid_ratio,
                        lvl_elev + base_offset,
                        base_offset,
                        is_curtain,
                    ),
                );
                host_guid_by_sync_key.insert(sk.to_string(), guid);
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "floor" | "roof" | "ceiling" => {
                let pts = curve_loop_to_pts2(el.get("boundary"), unit_scale);
                if pts.len() < 3 {
                    continue;
                }
                let ir_openings =
                    crate::shafts::extract_ir_openings(el, unit_scale, curve_loop_to_pts2);
                let (lvl_guid, lvl_elev) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let default_type_name = match kind {
                    "ceiling" => "Generic - 20mm",
                    "roof" => "Generic - 300mm",
                    _ => "Generic - 200mm",
                };
                let type_name = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(default_type_name);
                let offset_mm = el
                    .get("offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(0.0);
                let base_ref = crate::shafts::find_slab_record(
                    el,
                    sk,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                );
                let existing_rec_opt = base_ref.as_ref().and_then(|r| {
                    project
                        .get("elements")
                        .and_then(Value::as_object)
                        .and_then(|m| m.get(&r.id))
                        .and_then(Value::as_object)
                });
                let write_action = write_shaft_ctx.resolve_slab_write(
                    kind,
                    el,
                    existing_rec_opt,
                    base_ref.as_ref().is_some_and(|r| r.own),
                    sk,
                    pts,
                    ir_openings,
                    lvl_elev,
                    offset_mm,
                );
                if matches!(write_action, crate::shafts::SlabWriteAction::SkipSecondarySplitPart) {
                    // The uncut slab and its live shaft already hold this part.
                    if let Some(r) = base_ref {
                        written_elem_id_by_ir_idx.insert(ir_idx, r.id);
                    }
                    continue;
                }
                let split_seed = existing_rec_opt.map(crate::shafts::seed_split_part_record);

                // Ensure slab type exists in project.types[kind] (never overwrite existing --base type).
                let fallback_thick = match kind {
                    "ceiling" => 20.0,
                    "roof" => 300.0,
                    _ => 200.0,
                };
                project
                    .entry("types".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry(kind.to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry(type_name.to_string())
                    .or_insert_with(|| json!({ "thickness": fallback_thick }));

                let lib = project
                    .entry("library".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                let type_guid =
                    ensure_library_entry(lib, &mut next_id, &format!("type:{}", kind), type_name);

                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut project,
                    &mut next_id,
                    sk,
                    el,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    kind,
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .or(split_seed)
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!(kind));
                rec.insert("type".to_string(), json!(type_guid));
                rec.insert("level".to_string(), json!(lvl_guid));
                if let crate::shafts::SlabWriteAction::WriteGeometry { boundary, openings } =
                    write_action
                {
                    let bnd_ccw = if signed_area_xy(&boundary) < 0.0 {
                        boundary.into_iter().rev().collect::<Vec<_>>()
                    } else {
                        boundary
                    };
                    rec.insert("boundary".to_string(), json!(bnd_ccw));
                    if openings.is_empty() {
                        rec.remove("openings");
                    } else {
                        rec.insert("openings".to_string(), json!(openings));
                    }
                }
                if kind == "ceiling" {
                    // Ceiling.offset is a required field in BIMCraft.
                    rec.insert("offset".to_string(), json!(offset_mm));
                } else if let Some(off) = el.get("offset").and_then(Value::as_f64) {
                    rec.insert("offset".to_string(), json!(off * unit_scale));
                }
                if kind == "floor" {
                    if el.get("structural").and_then(Value::as_bool) == Some(true) {
                        rec.insert("structural".to_string(), json!(true));
                    } else if el.get("structural").and_then(Value::as_bool) == Some(false) {
                        rec.remove("structural");
                    }
                }
                if kind == "roof" {
                    if let Some(sl) = el.get("slope_deg").and_then(Value::as_f64) {
                        rec.insert("slope".to_string(), json!(sl));
                    }
                    if let Some(ext) = el.get("extensions").and_then(Value::as_object) {
                        if let Some(ov) = ext.get("bimcraft_roof_overhang").and_then(Value::as_f64) {
                            rec.insert("overhang".to_string(), json!(ov));
                        }
                        if ext.get("bimcraft_roof_gable").and_then(Value::as_bool) == Some(true) {
                            rec.insert("gable".to_string(), json!(true));
                        }
                        if let Some(gs) = ext.get("bimcraft_roof_gables").and_then(Value::as_array) {
                            rec.insert("gables".to_string(), Value::Array(gs.clone()));
                        }
                        if let Some(sls) = ext.get("bimcraft_roof_slopes").and_then(Value::as_array) {
                            rec.insert("slopes".to_string(), Value::Array(sls.clone()));
                        }
                        if let Some(cs) = ext
                            .get("bimcraft_roof_courtyards")
                            .and_then(Value::as_array)
                        {
                            rec.insert("courtyards".to_string(), Value::Array(cs.clone()));
                        }
                    }
                }
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                host_guid_by_sync_key.insert(sk.to_string(), guid);
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "toposolid" => {
                let (lvl_guid, lvl_elev) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let in_file = crate::toposolid::write_toposolid_to_bimc(
                    el,
                    sk,
                    revit_uid,
                    unit_scale,
                    lvl_guid,
                    lvl_elev,
                    &mut project,
                    &mut next_id,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    &write_shaft_ctx,
                    curve_loop_to_pts2,
                    resolve_or_alloc_bimc_slot,
                    stamp_bimc_roundtrip_params,
                    &mut host_guid_by_sync_key,
                    &mut written_count,
                    &mut updated_count,
                    &mut diagnostics,
                );
                if in_file {
                    written_elem_id_by_ir_idx.insert(ir_idx, String::new());
                }
            }
            "stair" => {
                let (lvl_guid, lvl_elev) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut project,
                    &mut next_id,
                    sk,
                    el,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    "stair",
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                // Remove any non-BIMCraft fields that would violate Stair's deny_unknown_fields.
                for legacy_key in [
                    "name",
                    "riser_count",
                    "tread_depth",
                    "waist_thickness",
                    "auto_railings",
                    "end",
                    "length",
                    "runs",
                ] {
                    rec.remove(legacy_key);
                }
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("stair"));
                rec.insert("level".to_string(), json!(lvl_guid));

                // Stair type (waist / construction) in types.stair.
                let waist_mm = el
                    .get("waist_thickness")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .filter(|v| v.is_finite() && *v > 0.0);
                if let Some(tn) = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let st_types = project
                        .entry("types".to_string())
                        .or_insert_with(|| Value::Object(Map::new()))
                        .as_object_mut()
                        .unwrap()
                        .entry("stair".to_string())
                        .or_insert_with(|| Value::Object(Map::new()))
                        .as_object_mut()
                        .unwrap();
                    st_types.entry(tn.to_string()).or_insert_with(|| {
                        json!({
                            "waist": waist_mm.unwrap_or(150.0),
                            "tread_thickness": 0.0,
                            "riser_thickness": 0.0,
                            "nosing": 0.0,
                            "stringer_width": 0.0,
                            "stringer_depth": 0.0
                        })
                    });
                    let lib = project
                        .entry("library".to_string())
                        .or_insert_with(|| Value::Object(Map::new()))
                        .as_object_mut()
                        .unwrap();
                    let st_guid = ensure_library_entry(lib, &mut next_id, "type:stair", tn);
                    rec.insert("type".to_string(), json!(st_guid));
                }

                // Convert IR upward offsets back to BIMCraft's downward stair offset convention.
                let ir_base_offset = el
                    .get("base_offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(0.0);
                let bimc_base_offset = if ir_base_offset == 0.0 {
                    0.0
                } else {
                    -ir_base_offset
                };
                if bimc_base_offset != 0.0 {
                    rec.insert("base_offset".to_string(), json!(bimc_base_offset));
                } else {
                    rec.remove("base_offset");
                }
                let ir_top_offset = el
                    .get("top_offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(0.0);
                let bimc_top_offset = if ir_top_offset == 0.0 {
                    0.0
                } else {
                    -ir_top_offset
                };
                if bimc_top_offset != 0.0 {
                    rec.insert("top_offset".to_string(), json!(bimc_top_offset));
                } else {
                    rec.remove("top_offset");
                }

                let mut top_elev_opt: Option<f64> = None;
                if let Some(tl) = el.get("top_level").and_then(Value::as_str) {
                    if let Some((tlg, telev)) = level_guid_by_name.get(tl) {
                        rec.insert("top_level".to_string(), json!(tlg));
                        top_elev_opt = Some(*telev);
                    }
                } else {
                    rec.insert("top_level".to_string(), Value::Null);
                }

                let explicit_h = el
                    .get("height")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .filter(|v| v.is_finite() && *v > 0.0);
                let rise = top_elev_opt
                    .map(|te| (te - bimc_top_offset) - (lvl_elev - bimc_base_offset))
                    .filter(|r| r.is_finite() && *r > 1.0)
                    .or(explicit_h)
                    .unwrap_or(3000.0);
                if top_elev_opt.is_none() {
                    rec.insert("height".to_string(), json!(rise));
                } else if let Some(h) = explicit_h {
                    rec.insert("height".to_string(), json!(h));
                }

                let width = el
                    .get("width")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(1000.0);
                rec.insert("width".to_string(), json!(width));

                let tread = el
                    .get("tread_depth")
                    .or_else(|| el.get("tread"))
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(280.0);
                rec.insert("tread".to_string(), json!(tread));

                // Compute BIMCraft `riser` (max riser height mm) so `ceil(rise / riser - 1e-9)` equals riser_count.
                let target_rc = el
                    .get("riser_count")
                    .and_then(Value::as_u64)
                    .filter(|&n| n >= 2);
                let ext_riser = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_stair_riser"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0);
                let riser = if let Some(er) = ext_riser {
                    let n = ((rise / er) - 1e-9).ceil() as u64;
                    if target_rc.is_none_or(|rc| rc == n) && (2..=200).contains(&n) {
                        er
                    } else if let Some(rc) = target_rc {
                        rise / (rc.clamp(2, 200) as f64)
                    } else {
                        er
                    }
                } else if let Some(rc) = target_rc {
                    if rc > 200 {
                        diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_STAIR_RISERS_CLAMPED",
                            "message": format!("Stair '{}' has {} risers; BIMCraft allows at most 200.", sk, rc),
                            "metrics": { "sync_key": sk, "riser_count": rc }
                        }));
                    }
                    rise / (rc.clamp(2, 200) as f64)
                } else {
                    let default_r = 180.0;
                    let n = ((rise / default_r) - 1e-9).ceil() as u64;
                    if n < 2 {
                        rise / 2.0
                    } else if n > 200 {
                        rise / 200.0
                    } else {
                        default_r
                    }
                };
                rec.insert("riser".to_string(), json!(riser));

                let start_opt = read_point3_mm(el.get("start"), unit_scale).or_else(|| {
                    el.get("runs")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(|r| read_point3_mm(r.get("start"), unit_scale))
                });
                let end_opt = read_point3_mm(el.get("end"), unit_scale).or_else(|| {
                    el.get("runs")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(|r| read_point3_mm(r.get("end"), unit_scale))
                });
                if let Some(s) = start_opt {
                    rec.insert("start".to_string(), json!([s[0], s[1]]));
                    let ang = el
                        .get("angle_deg")
                        .or_else(|| el.get("angle"))
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .or_else(|| {
                            end_opt.map(|e| (e[1] - s[1]).atan2(e[0] - s[0]).to_degrees())
                        })
                        .unwrap_or(0.0);
                    rec.insert("angle".to_string(), json!(ang));
                } else if !rec.contains_key("start") {
                    rec.insert("start".to_string(), json!([0.0, 0.0]));
                    rec.insert("angle".to_string(), json!(0.0));
                }

                // Restore BIMCraft-native multi-run/spiral/path/sketch metadata when present.
                let has_extra = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_stair_extra"))
                    .and_then(Value::as_object)
                    .is_some();
                if let Some(extra) = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_stair_extra"))
                    .and_then(Value::as_object)
                {
                    for (k, v) in extra {
                        rec.insert(k.clone(), v.clone());
                    }
                } else if el
                    .get("runs")
                    .and_then(Value::as_array)
                    .is_some_and(|r| r.len() > 1)
                    && !rec.get("landings").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                    && !rec.get("path").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                    && !rec.get("sketch").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                {
                    diagnostics.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_STAIR_MULTI_RUN_SIMPLIFIED",
                        "message": format!(
                            "Stair '{}' has multiple runs without BIMCraft landing metadata; written as a straight flight.",
                            sk
                        ),
                        "metrics": { "sync_key": sk }
                    }));
                }
                let _ = has_extra;

                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                host_guid_by_sync_key.insert(sk.to_string(), guid);
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "ramp" => {
                let (lvl_guid, lvl_elev) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut project,
                    &mut next_id,
                    sk,
                    el,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    "ramp",
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                crate::ramps::write_ir_ramp_to_bimc(
                    &mut rec,
                    el,
                    &mut project,
                    &level_guid_by_name,
                    &lvl_guid,
                    lvl_elev,
                    unit_scale,
                    &mut diagnostics,
                );
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                host_guid_by_sync_key.insert(sk.to_string(), guid);
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            _ => {}
        }
    }

    // Pass 3: Hosted Doors/Windows, Leafless Openings, Components, Columns, Beams, MEP, Rooms, Railings
    for (ir_idx, el) in ir_elements.iter().enumerate() {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let revit_uid = el
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str);

        match kind {
            "family_instance" | "mep_equipment" => {
                let fam_name = el
                    .get("family_name")
                    .and_then(Value::as_str)
                    .unwrap_or("GenericComponent");
                let type_name = el
                    .get("type_name")
                    .or_else(|| el.get("type_ref"))
                    .and_then(Value::as_str)
                    .unwrap_or("Default");
                let revit_cat_str = el
                    .get("revit")
                    .and_then(|r| r.get("category"))
                    .or_else(|| el.get("category"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let ext_bc_cat = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_category"))
                    .and_then(Value::as_str);

                let is_door = ext_bc_cat == Some("door")
                    || revit_cat_str.to_ascii_lowercase().contains("door")
                    || revit_cat_str.to_ascii_lowercase().contains("двер");
                let is_window = ext_bc_cat == Some("window")
                    || revit_cat_str.to_ascii_lowercase().contains("window")
                    || revit_cat_str.to_ascii_lowercase().contains("окн");

                let fdef = el
                    .get("family_ref")
                    .and_then(Value::as_str)
                    .and_then(|k| family_def_by_key.get(k).copied())
                    .or_else(|| family_def_by_name.get(fam_name).copied());

                let host_sk = el.get("host_sync_key").and_then(Value::as_str);
                let host_face = el.get("host_face").and_then(Value::as_object);

                if (is_door || is_window) && host_face.is_none() {
                    if let (Some(hsk), Some(loc)) = (
                        host_sk,
                        read_point3_mm(el.get("location"), unit_scale),
                    ) {
                        if let Some((
                            w_id,
                            w_guid,
                            ws,
                            we,
                            w_arc_deg,
                            w_loc_to_mid,
                            w_base_z,
                            w_base_offset,
                            w_is_curtain,
                        )) = wall_info_by_sync_key.get(hsk).cloned()
                        {
                            let cat_s = if is_door { "door" } else { "window" };
                            let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                                &mut project,
                                &mut next_id,
                                sk,
                                el,
                                &existing_id_by_sync_key,
                                &existing_id_by_guid,
                                cat_s,
                            );
                            let mut rec = project
                                .get("elements")
                                .and_then(Value::as_object)
                                .and_then(|m| m.get(&id_str))
                                .and_then(Value::as_object)
                                .cloned()
                                .unwrap_or_default();
                            rec.insert("guid".to_string(), json!(guid));
                            rec.insert("category".to_string(), json!(cat_s));

                            // Compute wall tangent, along offset, sill, and flips.
                            let (along, ux, uy) = if let Some(arc) =
                                Arc2d::from_start_end_turn(ws, we, w_arc_deg)
                            {
                                let ang = (loc[1] - arc.center[1]).atan2(loc[0] - arc.center[0]);
                                let mut d_ang = ang - arc.start_ang;
                                while d_ang > std::f64::consts::PI {
                                    d_ang -= 2.0 * std::f64::consts::PI;
                                }
                                while d_ang < -std::f64::consts::PI {
                                    d_ang += 2.0 * std::f64::consts::PI;
                                }
                                let t = if arc.sweep.abs() > 1e-6 {
                                    (d_ang / arc.sweep).clamp(0.0, 1.0)
                                } else {
                                    0.5
                                };
                                let along_loc = t * arc.arc_length();
                                let (_, tang) = arc.point_and_tangent_at_offset(along_loc);
                                (along_loc, tang[0], tang[1])
                            } else {
                                let dx = we[0] - ws[0];
                                let dy = we[1] - ws[1];
                                let len = dx.hypot(dy).max(1e-6);
                                let ux = dx / len;
                                let uy = dy / len;
                                let along = ((loc[0] - ws[0]) * ux + (loc[1] - ws[1]) * uy)
                                    / w_loc_to_mid.max(1e-6);
                                (along, ux, uy)
                            };
                            let sill = el
                                .get("sill_height")
                                .and_then(Value::as_f64)
                                .map(|v| (v * unit_scale - w_base_offset).max(0.0))
                                .unwrap_or_else(|| (loc[2] - w_base_z).max(0.0));
                            let flip_facing = el
                                .get("facing")
                                .and_then(Value::as_array)
                                .and_then(|a| Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?)))
                                .is_some_and(|(fx, fy)| fx * (-uy) + fy * ux < 0.0);
                            let flip_hand = el
                                .get("hand")
                                .and_then(Value::as_array)
                                .and_then(|a| Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?)))
                                .is_some_and(|(hx, hy)| hx * ux + hy * uy < 0.0);

                            let ir_cell = el.get("cell").and_then(Value::as_object).and_then(|c| {
                                Some((c.get("column")?.as_i64()?, c.get("row")?.as_i64()?))
                            });

                            if ir_cell.is_some() && rec.contains_key("cell") {
                                // Existing curtain-cell door/window in --base: keep its native family,
                                // type, host, cell, offset, sill, and flips without polluting project.families.
                            } else if let Some((col, row)) = ir_cell {
                                // Curtain-cell door/window without --base (or new): build valid BIMCraft family
                                // with Width & Height length parameters and register cell in host curtain.openings.
                                let dims = extract_opening_dims_from_ir_def(
                                    fdef, type_name, el, is_window, unit_scale,
                                );
                                let bimc_fam = el
                                    .get("extensions")
                                    .and_then(|x| x.get("bimcraft_family"))
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(fam_name);
                                let bimc_ty = el
                                    .get("extensions")
                                    .and_then(|x| x.get("bimcraft_type"))
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(type_name);
                                let (fam_guid, ft_guid) = ensure_bimc_family_and_type(
                                    &mut project,
                                    &mut next_id,
                                    bimc_fam,
                                    bimc_ty,
                                    cat_s,
                                    fdef,
                                    Some(dims),
                                    false,
                                );
                                rec.insert("family".to_string(), json!(fam_guid));
                                rec.insert("type".to_string(), json!(ft_guid));
                                rec.insert("host".to_string(), json!(w_guid));
                                rec.insert("offset".to_string(), json!(along));
                                rec.insert("sill".to_string(), json!(sill));
                                rec.insert("flip_facing".to_string(), json!(flip_facing));
                                rec.insert("flip_hand".to_string(), json!(flip_hand));
                                rec.insert(
                                    "cell".to_string(),
                                    json!({ "column": col, "row": row }),
                                );
                                if w_is_curtain {
                                    curtain_openings_by_wall_id
                                        .entry(w_id.clone())
                                        .or_default()
                                        .push([col, row]);
                                }
                            } else {
                                // Ordinary wall-hosted door/window: decide between BIMCraft project opening type
                                // (`family: None`, `types.door`/`types.window`) vs a BIMCraft family.
                                let base_is_project_type =
                                    is_upd && rec.get("family").is_none_or(Value::is_null);
                                let base_has_project_type = project
                                    .get("types")
                                    .and_then(|t| t.get(cat_s))
                                    .and_then(Value::as_object)
                                    .is_some_and(|m| m.contains_key(type_name));
                                let base_has_family = project
                                    .get("families")
                                    .and_then(Value::as_object)
                                    .is_some_and(|m| m.contains_key(fam_name));
                                let ir_marked_project_type = el
                                    .get("extensions")
                                    .and_then(|x| x.get("bimcraft_project_type"))
                                    .and_then(Value::as_bool)
                                    == Some(true)
                                    || fam_name == "Project Door"
                                    || fam_name.starts_with("Project Door ")
                                    || fam_name == "Project Window"
                                    || fam_name.starts_with("Project Window ");
                                let has_custom_forms = fdef
                                    .and_then(|fd| fd.get("parametric"))
                                    .and_then(|p| p.get("forms"))
                                    .and_then(Value::as_array)
                                    .is_some_and(|a| !a.is_empty())
                                    || fdef
                                        .and_then(|fd| fd.get("baked"))
                                        .and_then(Value::as_object)
                                        .is_some_and(|b| !b.is_empty());

                                let use_project_opening_type = base_is_project_type
                                    || ir_marked_project_type
                                    || (base_has_project_type && !base_has_family)
                                    || (!base_has_family && !has_custom_forms);

                                let dims = extract_opening_dims_from_ir_def(
                                    fdef, type_name, el, is_window, unit_scale,
                                );

                                if use_project_opening_type {
                                    let op_str = el
                                        .get("extensions")
                                        .and_then(|x| x.get("bimcraft_operation"))
                                        .and_then(Value::as_str);
                                    let types_map = project
                                        .entry("types".to_string())
                                        .or_insert_with(|| Value::Object(Map::new()))
                                        .as_object_mut()
                                        .unwrap()
                                        .entry(cat_s.to_string())
                                        .or_insert_with(|| Value::Object(Map::new()))
                                        .as_object_mut()
                                        .unwrap();
                                    types_map.entry(type_name.to_string()).or_insert_with(|| {
                                        let mut to = Map::new();
                                        to.insert("width".to_string(), json!(dims.0));
                                        to.insert("height".to_string(), json!(dims.1));
                                        to.insert("sill".to_string(), json!(dims.2));
                                        if let Some(op) = op_str {
                                            to.insert("operation".to_string(), json!(op));
                                        }
                                        Value::Object(to)
                                    });
                                    let lib = project
                                        .entry("library".to_string())
                                        .or_insert_with(|| Value::Object(Map::new()))
                                        .as_object_mut()
                                        .unwrap();
                                    let type_guid = ensure_library_entry(
                                        lib,
                                        &mut next_id,
                                        &format!("type:{}", cat_s),
                                        type_name,
                                    );
                                    rec.remove("family");
                                    rec.insert("type".to_string(), json!(type_guid));
                                } else {
                                    let (fam_guid, ft_guid) = ensure_bimc_family_and_type(
                                        &mut project,
                                        &mut next_id,
                                        fam_name,
                                        type_name,
                                        cat_s,
                                        fdef,
                                        Some(dims),
                                        false,
                                    );
                                    rec.insert("family".to_string(), json!(fam_guid));
                                    rec.insert("type".to_string(), json!(ft_guid));
                                }
                                rec.insert("host".to_string(), json!(w_guid));
                                rec.insert("offset".to_string(), json!(along));
                                rec.insert("sill".to_string(), json!(sill));
                                rec.insert("flip_facing".to_string(), json!(flip_facing));
                                rec.insert("flip_hand".to_string(), json!(flip_hand));
                                if el
                                    .get("extensions")
                                    .and_then(|x| x.get("bimcraft_slanted"))
                                    .and_then(Value::as_bool)
                                    == Some(true)
                                {
                                    rec.insert("slanted".to_string(), json!(true));
                                }
                            }
                            stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                            written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                            project
                                .get_mut("elements")
                                .and_then(Value::as_object_mut)
                                .unwrap()
                                .insert(id_str, Value::Object(rec));
                            written_count += 1;
                            if is_upd {
                                updated_count += 1;
                            }
                            continue;
                        }
                    }
                }

                // General / Face-hosted / Adaptive component
                let comp_cat = resolve_bimc_component_category(fdef);
                let (fam_guid, ft_guid) = ensure_bimc_family_and_type(
                    &mut project,
                    &mut next_id,
                    fam_name,
                    type_name,
                    comp_cat,
                    fdef,
                    None,
                    host_face.is_some(),
                );
                let (lvl_guid, lvl_elev) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut project,
                    &mut next_id,
                    sk,
                    el,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    "component",
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("component"));
                rec.insert("family".to_string(), json!(fam_guid));
                rec.insert("type".to_string(), json!(ft_guid));
                rec.insert("level".to_string(), json!(lvl_guid));

                if let Some(ap_arr) = el.get("adaptive_points").and_then(Value::as_array) {
                    let mut frames = Map::new();
                    for (idx, pt_val) in ap_arr.iter().enumerate() {
                        if let Some(p) = read_point3_mm(Some(pt_val), unit_scale) {
                            frames.insert(
                                (idx + 1).to_string(),
                                json!({
                                    "origin": p,
                                    "x": [1.0, 0.0, 0.0],
                                    "y": [0.0, 1.0, 0.0],
                                    "z": [0.0, 0.0, 1.0]
                                }),
                            );
                        }
                    }
                    if !frames.is_empty() {
                        rec.insert("adaptive".to_string(), json!({ "frames": Value::Object(frames) }));
                    }
                }
                if let Some(loc) = read_point3_mm(el.get("location"), unit_scale) {
                    rec.insert("at".to_string(), json!([loc[0], loc[1]]));
                    rec.insert("offset".to_string(), json!(loc[2] - lvl_elev));
                } else if !rec.contains_key("at") {
                    rec.insert("at".to_string(), json!([0.0, 0.0]));
                }
                if let Some(rot) = el.get("rotation_deg").and_then(Value::as_f64) {
                    rec.insert("angle".to_string(), json!(rot));
                }
                if let (Some(hsk), Some(hf)) = (host_sk, host_face) {
                    if let Some(h_guid) = host_guid_by_sync_key.get(hsk) {
                        let face_role = hf.get("face").and_then(Value::as_str).unwrap_or("exterior");
                        let uv = hf.get("uv").cloned().unwrap_or_else(|| json!([0.0, 0.0]));
                        let off = hf.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                        rec.insert(
                            "host".to_string(),
                            json!({
                                "host": { "face": { "element": h_guid, "face": face_role } },
                                "uv": uv,
                                "offset": off
                            }),
                        );
                    }
                }
                if el.get("mirrored").and_then(Value::as_bool).unwrap_or(false) {
                    rec.insert("mirrored".to_string(), json!(true));
                }
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "opening" => {
                // Leafless wall opening (e.g. BIMCraft door/window family with empty forms).
                let Some(hsk) = el.get("host_sync_key").and_then(Value::as_str) else {
                    continue;
                };
                let Some((
                    _w_id,
                    w_guid,
                    ws,
                    we,
                    w_arc_deg,
                    w_loc_to_mid,
                    w_base_z,
                    _w_base_offset,
                    _w_is_curtain,
                )) = wall_info_by_sync_key.get(hsk).cloned()
                else {
                    continue;
                };
                let mut pts3: Vec<[f64; 3]> = Vec::new();
                if let Some(bnd_arr) = el.get("boundary").and_then(Value::as_array) {
                    for item in bnd_arr {
                        if let Some(p) = read_point3_mm(Some(item), unit_scale) {
                            pts3.push(p);
                        } else {
                            if let Some(p) = read_point3_mm(item.get("start"), unit_scale) {
                                pts3.push(p);
                            }
                            if let Some(p) = read_point3_mm(item.get("end"), unit_scale) {
                                pts3.push(p);
                            }
                        }
                    }
                }
                if pts3.len() < 3 {
                    continue;
                }
                let mut min_z = f64::INFINITY;
                let mut max_z = f64::NEG_INFINITY;
                for p in &pts3 {
                    min_z = min_z.min(p[2]);
                    max_z = max_z.max(p[2]);
                }
                let height = max_z - min_z;
                if !height.is_finite() || height <= 1.0 {
                    continue;
                }

                let dx = we[0] - ws[0];
                let dy = we[1] - ws[1];
                let wlen = dx.hypot(dy).max(1e-6);
                let (ux, uy) = (dx / wlen, dy / wlen);
                let (width, along) =
                    if let Some(arc) = Arc2d::from_start_end_turn(ws, we, w_arc_deg) {
                        let mut min_t = f64::INFINITY;
                        let mut max_t = f64::NEG_INFINITY;
                        for p in &pts3 {
                            let ang = (p[1] - arc.center[1]).atan2(p[0] - arc.center[0]);
                            let mut d_ang = ang - arc.start_ang;
                            while d_ang > std::f64::consts::PI {
                                d_ang -= 2.0 * std::f64::consts::PI;
                            }
                            while d_ang < -std::f64::consts::PI {
                                d_ang += 2.0 * std::f64::consts::PI;
                            }
                            let frac = if arc.sweep.abs() > 1e-6 {
                                (d_ang / arc.sweep).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            let t = frac * arc.arc_length();
                            min_t = min_t.min(t);
                            max_t = max_t.max(t);
                        }
                        (max_t - min_t, 0.5 * (min_t + max_t))
                    } else {
                        let mut min_t = f64::INFINITY;
                        let mut max_t = f64::NEG_INFINITY;
                        for p in &pts3 {
                            let t = ((p[0] - ws[0]) * ux + (p[1] - ws[1]) * uy)
                                / w_loc_to_mid.max(1e-6);
                            min_t = min_t.min(t);
                            max_t = max_t.max(t);
                        }
                        (max_t - min_t, 0.5 * (min_t + max_t))
                    };
                if !width.is_finite() || width <= 1.0 {
                    continue;
                }
                let sill = (min_z - w_base_z).max(0.0);

                let ext_bc_cat = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_category"))
                    .and_then(Value::as_str);
                let cat_s = match ext_bc_cat {
                    Some("window") => "window",
                    Some("door") => "door",
                    _ if sill > 10.0 => "window",
                    _ => "door",
                };

                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut project,
                    &mut next_id,
                    sk,
                    el,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    cat_s,
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!(cat_s));

                // If updating an existing --base opening record that already binds family/type, keep it.
                let keep_base_binding = is_upd
                    && rec.get("family").and_then(Value::as_str).is_some()
                    && rec.get("type").and_then(Value::as_str).is_some();
                if !keep_base_binding {
                    let default_fam = if cat_s == "window" {
                        "Window Opening"
                    } else {
                        "Door Opening"
                    };
                    let fam_name = el
                        .get("extensions")
                        .and_then(|x| x.get("bimcraft_family"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(default_fam);
                    let default_type = format!("{} x {}", width.round() as i64, height.round() as i64);
                    let type_name = el
                        .get("extensions")
                        .and_then(|x| x.get("bimcraft_type"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(default_type.as_str());
                    let (fam_guid, ft_guid) = ensure_bimc_family_and_type(
                        &mut project,
                        &mut next_id,
                        fam_name,
                        type_name,
                        cat_s,
                        None,
                        Some((width, height, sill)),
                        false,
                    );
                    rec.insert("family".to_string(), json!(fam_guid));
                    rec.insert("type".to_string(), json!(ft_guid));
                }
                rec.insert("host".to_string(), json!(w_guid));
                rec.insert("offset".to_string(), json!(along));
                rec.insert("sill".to_string(), json!(sill));
                let flip_facing = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_flip_facing"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let flip_hand = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_flip_hand"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                rec.insert("flip_facing".to_string(), json!(flip_facing));
                rec.insert("flip_hand".to_string(), json!(flip_hand));
                if el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_slanted"))
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    rec.insert("slanted".to_string(), json!(true));
                }
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "column" => {
                let Some(bp) = read_point3_mm(el.get("base_point"), unit_scale) else {
                    continue;
                };
                let (lvl_guid, lvl_elev) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let is_struct = el.get("structural").and_then(Value::as_bool).unwrap_or(true);
                let cat_s = if is_struct { "structuralcolumn" } else { "column" };
                let type_name = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Rectangular 400 x 400");
                let is_round = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_round"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || el.get("round").and_then(Value::as_bool).unwrap_or(false)
                    || el.get("section_shape").and_then(Value::as_str) == Some("round")
                    || (el.get("diameter_mm").and_then(Value::as_f64).is_some()
                        && el.get("width_mm").is_none());
                let col_w_mm = el
                    .get("width_mm")
                    .or_else(|| el.get("diameter_mm"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| {
                        el.get("width")
                            .and_then(Value::as_f64)
                            .map(|v| v * unit_scale)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    });
                let col_d_mm = el
                    .get("depth_mm")
                    .or_else(|| if is_round { el.get("diameter_mm").or_else(|| el.get("width_mm")) } else { None })
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| {
                        el.get("depth")
                            .and_then(Value::as_f64)
                            .map(|v| v * unit_scale)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    });
                let types_bucket = if is_struct { "structural_column" } else { "column" };
                let (cw, cd) = match (col_w_mm, col_d_mm) {
                    (Some(w), Some(d)) => (w, if is_round { w } else { d }),
                    (Some(w), None) => (w, w),
                    (None, Some(d)) => (d, d),
                    (None, None) => {
                        let exists_in_types = project
                            .get("types")
                            .and_then(|t| t.get(types_bucket))
                            .and_then(Value::as_object)
                            .is_some_and(|m| m.contains_key(type_name));
                        if !exists_in_types {
                            diagnostics.push(json!({
                                "filter": "bimmux-bimcraft",
                                "level": "warn",
                                "code": "BIMCRAFT_COLUMN_DEFAULT_SIZE",
                                "message": format!(
                                    "Column '{}' (type '{}') has no width/depth; defaulted to 400 x 400 mm.",
                                    sk, type_name
                                ),
                                "metrics": { "sync_key": sk, "type_name": type_name }
                            }));
                        }
                        (400.0, 400.0)
                    }
                };
                let types_map = project
                    .entry("types".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry(types_bucket.to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                types_map
                    .entry(type_name.to_string())
                    .or_insert_with(|| json!({ "width": cw, "depth": cd, "round": is_round }));

                let lib = project
                    .entry("library".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                let type_guid =
                    ensure_library_entry(lib, &mut next_id, &format!("type:{}", cat_s), type_name);

                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut project,
                    &mut next_id,
                    sk,
                    el,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    cat_s,
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!(cat_s));
                rec.insert("type".to_string(), json!(type_guid));
                rec.insert("level".to_string(), json!(lvl_guid));
                rec.insert("at".to_string(), json!([bp[0], bp[1]]));
                rec.insert("base_offset".to_string(), json!(bp[2] - lvl_elev));
                if let Some(tl) = el.get("top_level").and_then(Value::as_str) {
                    if let Some((tlg, _)) = level_guid_by_name.get(tl) {
                        rec.insert("top_level".to_string(), json!(tlg));
                    }
                } else {
                    rec.insert("top_level".to_string(), Value::Null);
                }
                let top_offset = el
                    .get("top_offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(0.0);
                if top_offset.abs() > 1e-6 {
                    rec.insert("top_offset".to_string(), json!(top_offset));
                } else {
                    rec.remove("top_offset");
                }
                rec.insert(
                    "height".to_string(),
                    json!(el.get("height").and_then(Value::as_f64).unwrap_or(3000.0) * unit_scale),
                );
                if let Some(rot) = el.get("rotation_deg").and_then(Value::as_f64) {
                    rec.insert("angle".to_string(), json!(rot));
                }
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "beam" | "pipe" | "duct" | "cable_tray" | "conduit" => {
                let (Some(s), Some(e)) = (
                    read_point3_mm(el.get("curve").and_then(|c| c.get("start")), unit_scale),
                    read_point3_mm(el.get("curve").and_then(|c| c.get("end")), unit_scale),
                ) else {
                    continue;
                };
                let (lvl_guid, lvl_elev) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let cat_s = if kind == "cable_tray" { "cabletray" } else { kind };
                let type_name = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Default");
                let diam_opt = el
                    .get("diameter_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0);
                let rw = diam_opt
                    .or_else(|| {
                        el.get("width_mm")
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    })
                    .unwrap_or(200.0);
                let rd = diam_opt
                    .or_else(|| {
                        el.get("depth_mm")
                            .or_else(|| el.get("height_mm"))
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    })
                    .unwrap_or(rw);
                let is_round = diam_opt.is_some()
                    || matches!(cat_s, "pipe" | "conduit");
                let runs_cat = project
                    .entry("types".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry("runs".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap()
                    .entry(cat_s.to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                runs_cat.entry(type_name.to_string()).or_insert_with(|| {
                    json!({
                        "width": rw,
                        "depth": if is_round { rw } else { rd },
                        "round": is_round
                    })
                });
                let lib = project
                    .entry("library".to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .unwrap();
                let type_guid =
                    ensure_library_entry(lib, &mut next_id, &format!("type:{}", cat_s), type_name);
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut project,
                    &mut next_id,
                    sk,
                    el,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    cat_s,
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.remove("diameter");
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!(cat_s));
                rec.insert("type".to_string(), json!(type_guid));
                rec.insert("level".to_string(), json!(lvl_guid));
                rec.insert("start".to_string(), json!([s[0], s[1]]));
                rec.insert("end".to_string(), json!([e[0], e[1]]));
                rec.insert("offset".to_string(), json!(s[2] - lvl_elev));
                rec.insert("end_offset".to_string(), json!(e[2] - lvl_elev));
                if let Some(sys) = el.get("system_type").and_then(Value::as_str) {
                    rec.insert("system".to_string(), json!(sys));
                }
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "room" => {
                let Some(loc) = read_point3_mm(el.get("location"), unit_scale) else {
                    continue;
                };
                let (lvl_guid, _) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut project,
                    &mut next_id,
                    sk,
                    el,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    "room",
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("room"));
                rec.insert(
                    "name".to_string(),
                    json!(el.get("name").and_then(Value::as_str).unwrap_or("Room")),
                );
                rec.insert(
                    "number".to_string(),
                    json!(el.get("number").and_then(Value::as_str).unwrap_or("1")),
                );
                rec.insert("level".to_string(), json!(lvl_guid));
                rec.insert("point".to_string(), json!([loc[0], loc[1]]));
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            // BIMCraft has no area element: writing one makes the file unreadable. The audit below reports it.
            "area" => {}
            "railing" => {
                let (lvl_guid, _) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let is_upd = crate::railings::write_ir_railing_to_bimc(
                    ir_obj,
                    el,
                    sk,
                    revit_uid,
                    &lvl_guid,
                    unit_scale,
                    &mut project,
                    &mut next_id,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    &host_guid_by_sync_key,
                    resolve_or_alloc_bimc_slot,
                    stamp_bimc_roundtrip_params,
                    ensure_library_entry,
                );
                written_elem_id_by_ir_idx.insert(ir_idx, String::new());
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            _ => {}
        }
    }

    // Post-pass 1: register curtain panel openings on host curtain walls so panels don't overlap doors/windows.
    if !curtain_openings_by_wall_id.is_empty() {
        if let Some(elems) = project.get_mut("elements").and_then(Value::as_object_mut) {
            for (wall_id, cells) in curtain_openings_by_wall_id {
                if let Some(w_obj) = elems.get_mut(&wall_id).and_then(Value::as_object_mut) {
                    let curtain_obj = w_obj
                        .entry("curtain".to_string())
                        .or_insert_with(|| Value::Object(Map::new()))
                        .as_object_mut()
                        .unwrap();
                    let openings_arr = curtain_obj
                        .entry("openings".to_string())
                        .or_insert_with(|| Value::Array(Vec::new()))
                        .as_array_mut()
                        .unwrap();
                    for [c, r] in cells {
                        let entry = json!([c, r]);
                        if !openings_arr.contains(&entry) {
                            openings_arr.push(entry);
                        }
                    }
                }
            }
        }
    }

    // Post-pass 2: sanitize all project parameter categories against BIMCraft's PARAMETER_CATEGORIES
    // and ensure custom instance parameters stamped onto elements are registered with valid categories/kinds.
    sanitize_and_register_bimc_parameters(&mut project, &mut next_id, &mut diagnostics);

    // Post-pass 3 (safety net): audit every IR element for silent drops or empty-body writes.
    let (skipped_count, empty_body_count) = audit_bimc_write_completeness(
        ir_elements,
        &written_elem_id_by_ir_idx,
        &family_def_by_key,
        &family_def_by_name,
        &project,
        &mut diagnostics,
    );

    let _ = has_base;
    project.insert("next_id".to_string(), json!(next_id));
    Ok(BimcWriteResult {
        project: Value::Object(project),
        written: written_count,
        updated: updated_count,
        skipped: skipped_count,
        empty_body: empty_body_count,
        diagnostics,
    })
}

fn ir_family_def_has_geometry(fdef: &Value) -> bool {
    if fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return true;
    }
    if fdef
        .get("nested_instances")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return true;
    }
    if fdef.get("adaptive").is_some_and(|v| !v.is_null()) {
        return true;
    }
    if let Some(baked) = fdef.get("baked").and_then(Value::as_object) {
        for v in baked.values() {
            let check_mesh = |m: &Value| {
                m.get("vertices")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.len() >= 3)
                    && (m
                        .get("faces")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                        || m.get("indices")
                            .and_then(Value::as_array)
                            .is_some_and(|a| a.len() >= 3))
            };
            if let Some(arr) = v.as_array() {
                if arr
                    .iter()
                    .any(|it| it.get("mesh").is_some_and(check_mesh))
                {
                    return true;
                }
            } else if v.get("mesh").is_some_and(check_mesh) {
                return true;
            }
        }
    }
    false
}

fn bimc_family_has_body(fam_obj: &Value) -> bool {
    if fam_obj
        .get("forms")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return true;
    }
    if fam_obj
        .get("nested_instances")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return true;
    }
    if fam_obj.get("adaptive").is_some_and(|v| !v.is_null()) {
        return true;
    }
    false
}

fn audit_bimc_write_completeness(
    ir_elements: &[Value],
    written_elem_id_by_ir_idx: &HashMap<usize, String>,
    family_def_by_key: &HashMap<String, &Value>,
    family_def_by_name: &HashMap<String, &Value>,
    project: &Map<String, Value>,
    diagnostics: &mut Vec<Value>,
) -> (usize, usize) {
    let mut dropped_by_kind: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut empty_body_by_kind: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let guid_to_name = build_guid_to_name_from_project(project);
    let written_elems = project.get("elements").and_then(Value::as_object);
    let written_fams = project.get("families").and_then(Value::as_object);

    for (ir_idx, el) in ir_elements.iter().enumerate() {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown");
        let sk = el
            .get("sync_key")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("#{}", ir_idx));

        let Some(elem_id) = written_elem_id_by_ir_idx.get(&ir_idx) else {
            dropped_by_kind
                .entry(kind.to_string())
                .or_default()
                .push(sk);
            continue;
        };

        // Check if a written family-based element lost its 3D body despite having geometry in IR.
        if elem_id.is_empty() || kind == "opening" {
            continue;
        }
        let Some(w_el) = written_elems.and_then(|m| m.get(elem_id)) else {
            continue;
        };
        let w_cat = w_el.get("category").and_then(Value::as_str).unwrap_or("");
        if !matches!(w_cat, "component" | "door" | "window") {
            continue;
        }
        let Some(fam_ref_guid) = w_el.get("family").and_then(Value::as_str) else {
            // Project door/window types (`types.door`/`types.window`) synthesize built-in geometry.
            continue;
        };
        let fam_name = guid_to_name
            .get(fam_ref_guid)
            .map(String::as_str)
            .unwrap_or(fam_ref_guid);
        let written_has_body = written_fams
            .and_then(|m| m.get(fam_name))
            .is_some_and(bimc_family_has_body);
        if written_has_body {
            continue;
        }
        let fdef = el
            .get("family_ref")
            .and_then(Value::as_str)
            .and_then(|k| family_def_by_key.get(k).copied())
            .or_else(|| {
                el.get("family_name")
                    .and_then(Value::as_str)
                    .and_then(|n| family_def_by_name.get(n).copied())
            });
        let ir_has_geom = fdef.is_some_and(ir_family_def_has_geometry)
            || el.get("geometry").is_some_and(|g| !g.is_null())
            || el.get("mesh").is_some_and(|m| !m.is_null())
            || el
                .get("adaptive_points")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
        if ir_has_geom {
            empty_body_by_kind
                .entry(kind.to_string())
                .or_default()
                .push(sk);
        }
    }

    let fmt_sample = |keys: &[String]| -> (Vec<String>, String) {
        let sample: Vec<String> = keys.iter().take(5).cloned().collect();
        let tail = if keys.len() > sample.len() {
            format!(" (+{} more)", keys.len() - sample.len())
        } else {
            String::new()
        };
        let joined = format!("{}{}", sample.join(", "), tail);
        (sample, joined)
    };

    let mut total_dropped = 0usize;
    for (kind, keys) in dropped_by_kind {
        let count = keys.len();
        total_dropped += count;
        let (sample, joined) = fmt_sample(&keys);
        let reason = if kind == "area" {
            " (BIMCraft has no area element, only rooms)"
        } else {
            ""
        };
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_WRITE_ELEMENTS_DROPPED",
            "message": format!(
                "Skipped {} '{}' IR element(s) not written to BIMCraft{}: {}",
                count, kind, reason, joined
            ),
            "metrics": {
                "kind": kind,
                "count": count,
                "sample_sync_keys": sample
            }
        }));
    }

    let mut total_empty_body = 0usize;
    for (kind, keys) in empty_body_by_kind {
        let count = keys.len();
        total_empty_body += count;
        let (sample, joined) = fmt_sample(&keys);
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_WRITE_ELEMENTS_EMPTY_BODY",
            "message": format!(
                "Wrote {} '{}' element(s) without 3D body geometry (family has no forms) despite IR geometry: {}",
                count, kind, joined
            ),
            "metrics": {
                "kind": kind,
                "count": count,
                "sample_sync_keys": sample
            }
        }));
    }

    (total_dropped, total_empty_body)
}

fn sanitize_and_register_bimc_parameters(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    diagnostics: &mut Vec<Value>,
) {
    // 1. Sanitize existing project["parameters"] entries against BIMCRAFT_PARAMETER_CATEGORIES.
    let mut empty_params = Vec::new();
    if let Some(params_obj) = project.get_mut("parameters").and_then(Value::as_object_mut) {
        for (pname, pval) in params_obj.iter_mut() {
            if let Some(po) = pval.as_object_mut() {
                if let Some(cats) = po.get("categories").and_then(Value::as_array) {
                    let raw: Vec<String> = cats
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    let kept = filter_bimcraft_param_categories(pname, &raw, diagnostics);
                    if kept.is_empty() {
                        empty_params.push(pname.clone());
                    } else {
                        po.insert("categories".to_string(), json!(kept));
                    }
                }
            }
        }
        for ep in &empty_params {
            params_obj.remove(ep);
        }
    }

    // 2. Collect family parameter names per family (by name and by library GUID) so family params aren't
    // mis-registered as project parameters.
    let guid_to_name = build_guid_to_name_from_project(project);
    let mut family_params_by_name: HashMap<String, HashSet<String>> = HashMap::new();
    if let Some(fams) = project.get("families").and_then(Value::as_object) {
        for (fname, fval) in fams {
            let set: HashSet<String> = fval
                .get("parameters")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|p| p.get("name").and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            family_params_by_name.insert(fname.clone(), set);
        }
    }

    // 3. Walk elements and ensure every custom parameter in `el.params` is registered for `cat` with a matching kind.
    let mut needed_bindings: Vec<(String, String, &'static str)> = Vec::new();
    let mut existing_param_meta: HashMap<String, (String, String, HashSet<String>)> = HashMap::new();
    if let Some(params_obj) = project.get("parameters").and_then(Value::as_object) {
        for (pname, pval) in params_obj {
            let kind = pval
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("text")
                .to_string();
            let scope = pval
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("instance")
                .to_string();
            let cats: HashSet<String> = pval
                .get("categories")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            existing_param_meta.insert(pname.clone(), (kind, scope, cats));
        }
    }

    let param_holds = |kind: &str, v: &Value| -> bool {
        match kind {
            "text" => v.as_str().is_some_and(|s| s.chars().count() <= 256),
            "number" | "length" | "area" | "volume" | "angle" => {
                v.as_f64().is_some_and(|x| x.is_finite() && x.abs() <= 1e9)
            }
            "integer" => v
                .as_f64()
                .is_some_and(|x| x.is_finite() && x.abs() <= 1e9 && x.fract() == 0.0),
            "yesno" => v.is_boolean(),
            _ => false,
        }
    };

    let all_family_param_names: HashSet<String> = family_params_by_name
        .values()
        .flatten()
        .cloned()
        .collect();

    if let Some(elems) = project.get_mut("elements").and_then(Value::as_object_mut) {
        for el in elems.values_mut() {
            let Some(eo) = el.as_object_mut() else {
                continue;
            };
            let cat = eo
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !is_bimcraft_param_element_category(&cat) {
                eo.remove("params");
                continue;
            }
            if !is_bimcraft_param_category(&cat) {
                continue;
            }
            let fam_ref = eo
                .get("family")
                .and_then(Value::as_str)
                .map(|r| guid_to_name.get(r).cloned().unwrap_or_else(|| r.to_string()));
            let Some(p_map) = eo.get_mut("params").and_then(Value::as_object_mut) else {
                continue;
            };
            let mut to_remove = Vec::new();
            for (raw_k, v) in p_map.iter() {
                let pname = guid_to_name
                    .get(raw_k)
                    .map(String::as_str)
                    .unwrap_or(raw_k.as_str());
                if is_bimcraft_reserved_param(pname) {
                    continue;
                }
                if let Some(ref fname) = fam_ref {
                    if family_params_by_name
                        .get(fname)
                        .is_some_and(|s| s.contains(pname))
                    {
                        continue;
                    }
                }
                if cat == "component" && all_family_param_names.contains(pname) {
                    to_remove.push(raw_k.clone());
                    diagnostics.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_PARAM_FAMILY_CLASH",
                        "message": format!(
                            "Dropped parameter '{}' on 'component' element because another family defines a parameter of that name.",
                            pname
                        ),
                        "metrics": { "parameter": pname, "category": cat }
                    }));
                    continue;
                }
                if !is_bimcraft_nameable(pname) || is_bimcraft_own_field(&cat, pname) {
                    to_remove.push(raw_k.clone());
                    diagnostics.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_PARAM_UNSUPPORTED",
                        "message": format!(
                            "Dropped parameter '{}' on '{}' element (reserved own field or invalid BIMCraft parameter name).",
                            pname, cat
                        ),
                        "metrics": { "parameter": pname, "category": cat }
                    }));
                    continue;
                }
                if let Some((ref pkind, ref pscope, _)) = existing_param_meta.get(pname) {
                    if pscope == "type" || !param_holds(pkind, v) {
                        to_remove.push(raw_k.clone());
                        diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_PARAM_VALUE_INCOMPATIBLE",
                            "message": format!(
                                "Dropped incompatible value for parameter '{}' (scope={}, kind={}) on '{}' element.",
                                pname, pscope, pkind, cat
                            ),
                            "metrics": { "parameter": pname, "category": cat, "kind": pkind, "scope": pscope }
                        }));
                        continue;
                    }
                    needed_bindings.push((pname.to_string(), cat.clone(), "text"));
                } else {
                    let inferred = if v.is_boolean() {
                        "yesno"
                    } else if v.is_number() {
                        "number"
                    } else if v.is_string() {
                        "text"
                    } else {
                        to_remove.push(raw_k.clone());
                        continue;
                    };
                    if !param_holds(inferred, v) {
                        to_remove.push(raw_k.clone());
                        continue;
                    }
                    needed_bindings.push((pname.to_string(), cat.clone(), inferred));
                }
            }
            for rk in to_remove {
                p_map.remove(&rk);
            }
            if p_map.is_empty() {
                eo.remove("params");
            }
        }
    }

    for (pname, cat, inferred_kind) in needed_bindings {
        if !is_bimcraft_param_category(&cat) {
            continue;
        }
        if cat == "component" && all_family_param_names.contains(&pname) {
            continue;
        }
        let lib = project
            .entry("library".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap();
        let _ = ensure_library_entry(lib, next_id, "parameter", &pname);
        let params_obj = project
            .entry("parameters".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap();
        let entry = params_obj.entry(pname).or_insert_with(|| {
            json!({
                "kind": inferred_kind,
                "scope": "instance",
                "categories": [cat.clone()]
            })
        });
        if let Some(po) = entry.as_object_mut() {
            let cats = po
                .entry("categories".to_string())
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .unwrap();
            let cv = json!(cat);
            if !cats.contains(&cv) {
                cats.push(cv);
            }
        }
    }
}

/// Record id, GUID and "already exists" flag for an IR element: by `sync_key`, then by the BIMCraft GUID it was read
/// with, else a new record. Further parts of a slab split by a shaft carry the GUID of the whole slab, which belongs
/// to the first part, so they get records of their own.
///
/// A new GUID never repeats one of the project. BIMCraft property lines have no `params` to keep a `sync_key`, so an
/// earlier write of the same element is found by its generated GUID.
fn resolve_or_alloc_bimc_slot(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    sync_key: &str,
    ir_el: &Value,
    by_sk: &HashMap<String, String>,
    by_guid: &crate::guids::GuidIndex,
    cat: &str,
) -> (String, String, bool) {
    if let Some(existing_id) = by_sk.get(sync_key) {
        let g = project
            .get("elements")
            .and_then(Value::as_object)
            .and_then(|m| m.get(existing_id))
            .and_then(|e| e.get("guid"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| by_guid.claim_generated(cat, sync_key));
        by_guid.mark_used(&g);
        return (existing_id.clone(), g, true);
    }
    let source_guid = ir_el
        .get("extensions")
        .and_then(|x| x.get("bimcraft_guid"))
        .and_then(Value::as_str)
        .filter(|_| crate::shafts::split_part_index(ir_el).is_none_or(|i| i == 0));
    if let Some(bc_guid) = source_guid {
        if let Some(existing_id) = by_guid.get(bc_guid) {
            by_guid.mark_used(bc_guid);
            return (existing_id.clone(), bc_guid.to_string(), true);
        }
    }
    if cat == "propertyline" && !sync_key.is_empty() {
        let g = deterministic_guid(cat, sync_key);
        if let Some(existing_id) = by_guid.get(&g).filter(|_| !by_guid.is_used(&g)) {
            by_guid.mark_used(&g);
            return (existing_id.clone(), g, true);
        }
    }
    while project
        .get("elements")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key(&next_id.to_string()))
        || project
            .get("library")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&next_id.to_string()))
    {
        *next_id += 1;
    }
    let id_str = next_id.to_string();
    *next_id += 1;
    let guid = source_guid
        .filter(|g| by_guid.claim(g))
        .map(str::to_string)
        .unwrap_or_else(|| by_guid.claim_generated(cat, if sync_key.is_empty() { &id_str } else { sync_key }));
    (id_str, guid, false)
}

fn stamp_bimc_roundtrip_params(
    rec: &mut Map<String, Value>,
    sync_key: &str,
    revit_unique_id: Option<&str>,
    ir_params: Option<&Value>,
) {
    let is_opening = matches!(
        rec.get("category").and_then(Value::as_str),
        Some("door" | "window")
    );
    let mut p_map = rec
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(ip) = ir_params.and_then(Value::as_object) {
        for (k, v) in ip {
            if k == "Mark" && is_opening {
                if let Some(s) = v.as_str() {
                    rec.insert("mark".to_string(), json!(s));
                }
            } else if !is_roundtrip_meta_param(k)
                && (v.is_string() || v.is_number() || v.is_boolean())
            {
                p_map.insert(k.clone(), v.clone());
            }
        }
    }
    if !sync_key.is_empty() {
        p_map.insert("bimmux_sync_key".to_string(), json!(sync_key));
    }
    if let Some(uid) = revit_unique_id.map(str::trim).filter(|s| !s.is_empty()) {
        p_map.insert("revit_unique_id".to_string(), json!(uid));
    }
    if !p_map.is_empty() {
        rec.insert("params".to_string(), Value::Object(p_map));
    }
}

fn stamp_bimc_curtain_part_params(rec: &mut Map<String, Value>, curtain: Option<&Value>) {
    let Some(cw) = curtain.and_then(Value::as_object) else {
        return;
    };
    let mut p_map = rec
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut changed = false;
    for (field, prefix) in [
        ("mullion_parameters", MULLION_PARAM_PREFIX),
        ("panel_parameters", PANEL_PARAM_PREFIX),
    ] {
        if let Some(part_params) = cw.get(field).and_then(Value::as_object) {
            for (k, v) in part_params {
                if !k.is_empty()
                    && !is_roundtrip_meta_param(k)
                    && (v.is_string() || v.is_number() || v.is_boolean())
                {
                    p_map.insert(format!("{prefix}{k}"), v.clone());
                    changed = true;
                }
            }
        }
    }
    if let Some(by_type) = cw
        .get("panel_parameters_by_type")
        .and_then(Value::as_object)
    {
        for (ptype, pmap) in by_type {
            if ptype.is_empty() {
                continue;
            }
            let ptype = curtain_type_in_param_name(ptype);
            if let Some(part_params) = pmap.as_object() {
                for (k, v) in part_params {
                    if !k.is_empty()
                        && !is_roundtrip_meta_param(k)
                        && (v.is_string() || v.is_number() || v.is_boolean())
                    {
                        p_map.insert(format!("{PANEL_PARAM_PREFIX}{ptype}__{k}"), v.clone());
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        rec.insert("params".to_string(), Value::Object(p_map));
    }
}

pub fn write_bimc_file(path: &Path, project: &Value, plain_json: bool) -> Result<(), CliError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let json_bytes = if plain_json {
        serde_json::to_vec_pretty(project)
    } else {
        serde_json::to_vec(project)
    }
    .map_err(|e| {
        err_internal(
            "BIMC_SERIALIZE_ERROR",
            format!("Failed serializing BIMCraft project JSON: {}", e),
            "Check IR input for non-finite coordinates.",
            None,
        )
    })?;

    if plain_json {
        fs::write(path, &json_bytes).map_err(|e| {
            err_internal(
                "WRITE_FAILED",
                format!("Failed writing '{}': {}", path.display(), e),
                "Check output path permissions.",
                None,
            )
        })?;
        return Ok(());
    }

    let file = fs::File::create(path).map_err(|e| {
        err_internal(
            "WRITE_FAILED",
            format!("Failed creating '{}': {}", path.display(), e),
            "Check output path permissions.",
            None,
        )
    })?;
    let mut zip_w = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip_w.start_file("project.json", opts).map_err(|e| {
        err_internal(
            "BIMC_ZIP_ERROR",
            format!("Failed writing project.json entry in '{}': {}", path.display(), e),
            "Check disk space and permissions.",
            None,
        )
    })?;
    zip_w.write_all(&json_bytes).map_err(|e| {
        err_internal(
            "BIMC_ZIP_ERROR",
            format!("Failed writing ZIP bytes in '{}': {}", path.display(), e),
            "Check disk space and permissions.",
            None,
        )
    })?;
    zip_w.finish().map_err(|e| {
        err_internal(
            "BIMC_ZIP_ERROR",
            format!("Failed finalizing ZIP '{}': {}", path.display(), e),
            "Check disk space and permissions.",
            None,
        )
    })?;
    Ok(())
}

fn run_bimcraft_write(
    out_path: &Path,
    input: Option<&Path>,
    base_path: Option<&Path>,
    plain_json: bool,
    project_name: Option<&str>,
    no_annotations: bool,
    json_mode: bool,
) -> Result<u8, CliError> {
    let mut ir = load_ir(input)?.doc;
    let annotations_diag = if no_annotations {
        None
    } else {
        crate::annotations::apply_write_parameters(&mut ir)
    };
    let base_project = match base_path {
        Some(bp) => Some(read_bimc_json(bp)?),
        None => None,
    };
    let mut res = convert_ir_to_bimc_project_with_diagnostics(&ir, base_project, project_name)?;
    res.diagnostics.extend(annotations_diag);
    write_bimc_file(out_path, &res.project, plain_json)?;

    if json_mode {
        let mut out_obj = json!({
            "ok": true,
            "out": out_path.display().to_string(),
            "elements_written": res.written,
            "elements_updated_in_base": res.updated,
            "container": if plain_json { "json" } else { "zip" },
            "roundtrip_params": ["bimmux_sync_key", "revit_unique_id"]
        });
        if res.skipped > 0 {
            out_obj["elements_skipped"] = json!(res.skipped);
        }
        if res.empty_body > 0 {
            out_obj["elements_empty_body"] = json!(res.empty_body);
        }
        if !res.diagnostics.is_empty() {
            out_obj["diagnostics"] = Value::Array(res.diagnostics);
        }
        println!("{}", serde_json::to_string(&out_obj).unwrap());
    } else {
        for d in &res.diagnostics {
            if let Some(msg) = d.get("message").and_then(Value::as_str) {
                let is_info = d.get("level").and_then(Value::as_str) == Some("info");
                eprintln!("{}: {}", if is_info { "note" } else { "warning" }, msg);
            }
        }
        if res.skipped > 0 || res.empty_body > 0 {
            println!(
                "Wrote BIMCraft project -> {} ({} elements written, {} merged into base, {} skipped, {} empty body; read-only bimmux_sync_key & revit_unique_id registered)",
                out_path.display(),
                res.written,
                res.updated,
                res.skipped,
                res.empty_body
            );
        } else {
            println!(
                "Wrote BIMCraft project -> {} ({} elements written, {} merged into base, read-only bimmux_sync_key & revit_unique_id registered)",
                out_path.display(),
                res.written,
                res.updated
            );
        }
    }
    Ok(EXIT_OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_boundary_order_is_stable_across_calls() {
        // ARC-124: HashSet iteration order used to shift the first vertex and change content_hash.
        let segs = [
            ([0.0, 0.0], [6000.0, 0.0], 200.0),
            ([6000.0, 0.0], [6000.0, 4000.0], 200.0),
            ([6000.0, 4000.0], [0.0, 4000.0], 200.0),
            ([0.0, 4000.0], [0.0, 0.0], 200.0),
            ([3000.0, 0.0], [3000.0, 4000.0], 100.0),
        ];
        let first = compute_room_boundary_polygon([1000.0, 1000.0], &segs, true).expect("enclosed room");
        for _ in 0..32 {
            let next = compute_room_boundary_polygon([1000.0, 1000.0], &segs, true).expect("enclosed room");
            assert_eq!(first.0, next.0);
        }
    }

    #[test]
    fn converts_minimal_bimcraft_project_to_ir_v03() {
        let project = json!({
            "uid": 424242,
            "materials": {
                "Brick": { "color": [178, 92, 70], "density": 1800.0 }
            },
            "types": {
                "wall": {
                    "Ext 300": {
                        "thickness": 300.0,
                        "layers": [
                            { "function": "finish", "material": "mat-guid-1", "thickness": 100.0 },
                            { "function": "structure", "material": "mat-guid-1", "thickness": 200.0 }
                        ]
                    }
                }
            },
            "library": {
                "1": { "kind": "material", "name": "Brick", "guid": "mat-guid-1" },
                "2": { "kind": "type:wall", "name": "Ext 300", "guid": "wtype-1" },
                "3": { "kind": "family", "name": "Single Door", "guid": "fam-door-1" },
                "4": { "kind": "family-type", "name": "Single Door: 900 x 2100", "guid": "ftype-door-1" }
            },
            "families": {
                "Single Door": {
                    "category": "door",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 900.0 },
                        { "name": "Height", "kind": "length", "value": 2100.0 },
                        { "name": "Frame Width", "kind": "length", "value": 50.0 }
                    ],
                    "types": {
                        "900 x 2100": { "Width": 900.0, "Height": 2100.0 }
                    },
                    "symbols": [
                        {
                            "line": [["-Width / 2 + Frame Width", "Wall Thickness / 2"], ["-Width / 2 + Frame Width", "Wall Thickness / 2 + Width - 2 * Frame Width"]],
                            "subcategory": "Opening"
                        },
                        {
                            "arc": { "centre": ["-Width / 2 + Frame Width", "Wall Thickness / 2"], "radius": "Width - 2 * Frame Width", "from": 0.0, "to": 90.0 },
                            "subcategory": "Opening"
                        }
                    ]
                }
            },
            "elements": {
                "100000": { "guid": "lvl-guid-01", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "100001": { "guid": "wall-guid-01", "category": "wall", "type": "wtype-1", "level": "lvl-guid-01", "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3000.0, "base_offset": 150.0 },
                "100002": { "guid": "door-guid-01", "category": "door", "family": "fam-door-1", "type": "ftype-door-1", "host": "wall-guid-01", "offset": 2000.0, "sill": 0.0, "mark": "D-01", "flip_facing": false, "flip_hand": false },
                "100003": { "guid": "nested-guid-01", "category": "nested", "host": "door-guid-01" }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        assert_eq!(ir["schema_version"], "0.3");
        assert_eq!(ir["source"]["tool"], "bimcraft");
        assert_eq!(ir["source"]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(ir["materials"].as_array().unwrap().len(), 1);
        assert_eq!(ir["system_types"].as_array().unwrap().len(), 1);
        assert_eq!(ir["family_definitions"].as_array().unwrap().len(), 1);

        let fdef = &ir["family_definitions"][0];
        assert_eq!(fdef["category"], "OST_Doors");
        assert_eq!(fdef["hosting"], "wall_opening");
        let syms = fdef["symbols_2d"].as_array().unwrap();
        assert_eq!(syms.len(), 2);
        assert_eq!(syms[0]["type"], "line");
        assert!((syms[0]["start"][0].as_f64().unwrap() - (-400.0)).abs() < 1e-6);
        assert_eq!(syms[1]["type"], "arc");
        assert!((syms[1]["radius"].as_f64().unwrap() - 800.0).abs() < 1e-6);

        // Nested element must be excluded (only level + wall + door = 3 elements)
        let els = ir["elements"].as_array().unwrap();
        assert_eq!(els.len(), 3);
        let door = els.iter().find(|e| e["kind"] == "family_instance").unwrap();
        assert_eq!(door["sill_height"], 150.0);
        assert_eq!(door["location"][0], 2000.0);
        assert_eq!(door["location"][2], 150.0);
        assert_eq!(door["parameters"]["Mark"], "D-01");
    }

    #[test]
    fn emits_parametric_forms_voids_xz_planes_and_min_exprs() {
        let project = json!({
            "uid": 777,
            "materials": {
                "Timber": { "color": [170, 125, 80] },
                "Glass": { "color": [166, 200, 228], "transparency": 70 }
            },
            "library": {
                "1": { "kind": "material", "name": "Timber", "guid": "m-timber" },
                "2": { "kind": "material", "name": "Glass", "guid": "m-glass" },
                "3": { "kind": "family", "name": "Casement Window", "guid": "f-win" },
                "4": { "kind": "family-type", "name": "Casement Window: 1200 x 1500", "guid": "ft-win" },
                "5": { "kind": "family", "name": "Bed", "guid": "f-bed" },
                "6": { "kind": "family-type", "name": "Bed: 1600 x 2000", "guid": "ft-bed" }
            },
            "families": {
                "Casement Window": {
                    "category": "window",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 1200.0 },
                        { "name": "Height", "kind": "length", "value": 1500.0 },
                        { "name": "Frame Width", "kind": "length", "value": 50.0 },
                        { "name": "Frame Depth", "kind": "length", "value": 90.0 },
                        { "name": "Frame Material", "kind": "material", "value": "m-timber" }
                    ],
                    "types": { "1200 x 1500": { "Width": 1200.0, "Height": 1500.0 } },
                    "planes": [
                        { "guid": "p-xy", "name": "Ref. Level", "reference": "bottom", "level": true }
                    ],
                    "forms": [
                        {
                            "host": { "plane": "p-xy" },
                            "sketch": [
                                { "start": ["-Width / 2", "-min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2 + Frame Width", "-min(Frame Depth, Wall Thickness) / 2"] },
                                { "start": ["-Width / 2 + Frame Width", "-min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2 + Frame Width", "min(Frame Depth, Wall Thickness) / 2"] },
                                { "start": ["-Width / 2 + Frame Width", "min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2", "min(Frame Depth, Wall Thickness) / 2"] },
                                { "start": ["-Width / 2", "min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2", "-min(Frame Depth, Wall Thickness) / 2"] }
                            ],
                            "from": "0",
                            "to": "Height",
                            "material": "Frame Material"
                        },
                        {
                            "host": { "plane": "p-xy" },
                            "sketch": [
                                { "start": ["-Width / 2 + Frame Width", "-20"], "end": ["-1", "-20"] },
                                { "start": ["-1", "-20"], "end": ["-1", "20"] },
                                { "start": ["-1", "20"], "end": ["-Width / 2 + Frame Width", "20"] },
                                { "start": ["-Width / 2 + Frame Width", "20"], "end": ["-Width / 2 + Frame Width", "-20"] }
                            ],
                            "from": "Frame Width",
                            "to": "Height - Frame Width",
                            "material": "Frame Material"
                        },
                        {
                            "host": { "plane": "p-xy" },
                            "void": true,
                            "sketch": [
                                { "start": ["-Width / 2 + Frame Width + 40", "-30"], "end": ["-21", "-30"] },
                                { "start": ["-21", "-30"], "end": ["-21", "30"] },
                                { "start": ["-21", "30"], "end": ["-Width / 2 + Frame Width + 40", "30"] },
                                { "start": ["-Width / 2 + Frame Width + 40", "30"], "end": ["-Width / 2 + Frame Width + 40", "-30"] }
                            ],
                            "from": "Frame Width + 40",
                            "to": "Height - Frame Width - 40"
                        },
                        {
                            "host": { "plane": "p-xy" },
                            "sketch": [
                                { "start": ["-Width / 2 + Frame Width + 40", "-3"], "end": ["-21", "-3"] },
                                { "start": ["-21", "-3"], "end": ["-21", "3"] },
                                { "start": ["-21", "3"], "end": ["-Width / 2 + Frame Width + 40", "3"] },
                                { "start": ["-Width / 2 + Frame Width + 40", "3"], "end": ["-Width / 2 + Frame Width + 40", "-3"] }
                            ],
                            "from": "Frame Width + 40",
                            "to": "Height - Frame Width - 40",
                            "material": "m-glass"
                        }
                    ]
                },
                "Bed": {
                    "category": "furniture",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 1600.0 },
                        { "name": "Height", "kind": "length", "value": 450.0 },
                        { "name": "Headboard Height", "kind": "length", "value": 900.0 },
                        { "name": "Material", "kind": "material", "value": "m-timber" }
                    ],
                    "types": { "1600 x 2000": {} },
                    "planes": [
                        { "guid": "p-xy", "name": "Ref. Level", "reference": "bottom", "level": true },
                        { "guid": "p-xz", "name": "Center (Front/Back)", "reference": "center_front_back" }
                    ],
                    "forms": [
                        {
                            "host": { "plane": "p-xz" },
                            "sketch": [
                                { "start": ["-(Width / 2)", 0.0], "end": ["Width / 2", 0.0] },
                                { "start": ["Width / 2", 0.0], "end": ["Width / 2", "Headboard Height"] },
                                { "start": ["Width / 2", "Headboard Height"], "end": ["-(Width / 2)", "Headboard Height"] },
                                { "start": ["-(Width / 2)", "Headboard Height"], "end": ["-(Width / 2)", 0.0] }
                            ],
                            "from": 0.0,
                            "to": 60.0,
                            "material": "Material"
                        },
                        {
                            "host": { "plane": "p-xy" },
                            "visible": "Width > 1200",
                            "sketch": [
                                { "start": ["-(Width) / 2 + 80", -500.0], "end": ["-40", -500.0] },
                                { "start": ["-40", -500.0], "end": ["-40", -100.0] },
                                { "start": ["-40", -100.0], "end": ["-(Width) / 2 + 80", -100.0] },
                                { "start": ["-(Width) / 2 + 80", -100.0], "end": ["-(Width) / 2 + 80", -500.0] }
                            ],
                            "from": "Height",
                            "to": "Height + 120",
                            "material": "m-timber"
                        }
                    ]
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "wall-1", "category": "wall", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0 },
                "3": { "guid": "win-1", "category": "window", "family": "f-win", "type": "ft-win", "host": "wall-1", "offset": 2500.0, "sill": 900.0 },
                "4": { "guid": "bed-1", "category": "component", "family": "f-bed", "type": "ft-bed", "level": "lvl-1", "at": [2000.0, 2000.0] }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let fdefs = ir["family_definitions"].as_array().unwrap();
        let win = fdefs.iter().find(|f| f["name"] == "Casement Window").unwrap();
        assert_eq!(win["resolve"]["policy"], json!(["library", "parametric", "baked"]));
        let wforms = win["parametric"]["forms"].as_array().unwrap();
        assert_eq!(wforms.len(), 4);
        assert_eq!(wforms[0]["kind"], "box_extrusion");
        assert_eq!(wforms[0]["material_param"], "Frame Material");
        assert_eq!(wforms[0]["subcategory"], "frame");
        assert_eq!(wforms[2]["is_void"], true);
        assert_eq!(wforms[2]["cuts_form_ids"], json!(["form_1"]));
        assert_eq!(wforms[3]["material"], "Glass");
        assert_eq!(wforms[3]["subcategory"], "glass");

        let bed = fdefs.iter().find(|f| f["name"] == "Bed").unwrap();
        let bforms = bed["parametric"]["forms"].as_array().unwrap();
        assert_eq!(bforms.len(), 2);
        // Xz plane has normal -Y, so from=0..to=60 maps to y0=-60, y1=0 and z0=0..z1=Headboard Height!
        assert_eq!(bforms[0]["y0"], "-60");
        assert_eq!(bforms[0]["y1"], "0");
        assert_eq!(bforms[0]["z1"], "Headboard Height");
        assert_eq!(bforms[1]["visible"], "Width > 1200");
    }

    #[test]
    fn emits_nested_shared_dag_face_adaptive_mep_and_provenance() {
        let shared_handle_v1 = json!({
            "category": "generic",
            "shared": true,
            "parameters": [
                { "name": "Handle Length", "kind": "length", "instance": true, "value": 120.0 }
            ],
            "types": { "Standard": {} },
            "planes": [{ "guid": "p-xy", "name": "Ref. Level", "reference": "bottom", "level": true }],
            "forms": [{
                "host": { "plane": "p-xy" },
                "sketch": [
                    { "start": [-10.0, -10.0], "end": ["Handle Length", -10.0] },
                    { "start": ["Handle Length", -10.0], "end": ["Handle Length", 10.0] },
                    { "start": ["Handle Length", 10.0], "end": [-10.0, 10.0] },
                    { "start": [-10.0, 10.0], "end": [-10.0, -10.0] }
                ],
                "from": 0.0,
                "to": 20.0
            }]
        });

        let project = json!({
            "uid": 9901,
            "library": {
                "1": { "kind": "family", "name": "Cabinet Assembly", "guid": "f-cab" },
                "2": { "kind": "family-type", "name": "Cabinet Assembly: 900", "guid": "ft-cab" },
                "3": { "kind": "family", "name": "Wall Sconce", "guid": "f-sconce" },
                "4": { "kind": "family-type", "name": "Wall Sconce: LED", "guid": "ft-sconce" },
                "5": { "kind": "family", "name": "Adaptive Panel", "guid": "f-adp" },
                "6": { "kind": "family-type", "name": "Adaptive Panel: Quad", "guid": "ft-adp" },
                "7": { "kind": "family", "name": "Imported Pump", "guid": "f-pump" },
                "8": { "kind": "family-type", "name": "Imported Pump: Default", "guid": "ft-pump" }
            },
            "families": {
                "Cabinet Assembly": {
                    "category": "casework",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 900.0 },
                        { "name": "Hardware Choice", "kind": "family_type", "of": "generic" }
                    ],
                    "types": { "900": { "Width": 900.0 } },
                    "nested": [
                        { "name": "Door Pull", "family": shared_handle_v1 }
                    ],
                    "nested_instances": [
                        {
                            "guid": "ni-pull-1",
                            "family": "Door Pull",
                            "type": "Standard",
                            "at": ["Width / 2 - 50", 300.0],
                            "offset": 800.0,
                            "angle": 90.0,
                            "label": "Hardware Choice",
                            "params": { "Handle Length": "Width / 6" }
                        }
                    ],
                    "forms": []
                },
                "Wall Sconce": {
                    "category": "lighting",
                    "work_plane_based": true,
                    "always_vertical": false,
                    "types": { "LED": {} },
                    "connectors": [
                        {
                            "name": "Power",
                            "kind": "power",
                            "system": "power-balanced",
                            "at": [0.0, 0.0, 100.0],
                            "direction": [0.0, -1.0, 0.0],
                            "poles": 1,
                            "voltage": 230.0,
                            "load_va": 18.0,
                            "power_factor": 0.95
                        },
                        {
                            "name": "Cold Water",
                            "kind": "pipe",
                            "domain": "cold",
                            "flow": "in",
                            "at": [0.0, 0.0, 50.0],
                            "direction": [0.0, 0.0, -1.0],
                            "size": 20.0
                        }
                    ],
                    "forms": []
                },
                "Adaptive Panel": {
                    "category": "generic",
                    "types": { "Quad": {} },
                    "adaptive": {
                        "nodes": [
                            { "id": "p1", "operation": { "kind": "point", "host": { "type": "adaptive", "number": 1, "frame": { "origin": [0.0, 0.0, 0.0] } } } },
                            { "id": "p2", "operation": { "kind": "point", "host": { "type": "adaptive", "number": 2, "frame": { "origin": [1000.0, 0.0, 0.0] } } } },
                            { "id": "p3", "operation": { "kind": "point", "host": { "type": "adaptive", "number": 3, "frame": { "origin": [1000.0, 1000.0, 0.0] } } } },
                            { "id": "p4", "operation": { "kind": "point", "host": { "type": "adaptive", "number": 4, "frame": { "origin": [0.0, 1000.0, 0.0] } } } },
                            { "id": "loop", "operation": { "kind": "polyline", "points": ["p1", "p2", "p3", "p4"], "closed": true } },
                            { "id": "surf", "operation": { "kind": "patch", "chain": "loop" } }
                        ]
                    },
                    "forms": []
                },
                "Imported Pump": {
                    "category": "equipment",
                    "source": { "path": "C:\\vendor\\pump.rvt" },
                    "types": { "Default": {} },
                    "forms": [{
                        "mesh": [[[0.0,0.0,0.0],[200.0,0.0,0.0],[0.0,200.0,0.0]], [[0.0,0.0,0.0],[0.0,200.0,0.0],[0.0,0.0,200.0]]]
                    }]
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "wall-1", "category": "wall", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0 },
                "3": { "guid": "cab-1", "category": "component", "family": "f-cab", "type": "ft-cab", "level": "lvl-1", "at": [1000.0, 1000.0] },
                "4": { "guid": "nested-1", "category": "nested", "host": "cab-1" },
                "5": {
                    "guid": "sconce-1",
                    "category": "component",
                    "family": "f-sconce",
                    "type": "ft-sconce",
                    "level": "lvl-1",
                    "at": [2000.0, 0.0],
                    "offset": 1800.0,
                    "host": { "host": { "face": { "element": "wall-1", "face": "exterior" } }, "uv": [2000.0, 1800.0], "offset": 0.0 }
                },
                "6": {
                    "guid": "adp-1",
                    "category": "component",
                    "family": "f-adp",
                    "type": "ft-adp",
                    "level": "lvl-1",
                    "adaptive": {
                        "frames": {
                            "1": { "origin": [0.0, 0.0, 0.0] },
                            "2": { "origin": [1200.0, 0.0, 0.0] },
                            "3": { "origin": [1200.0, 1200.0, 300.0] },
                            "4": { "origin": [0.0, 1200.0, 300.0] }
                        }
                    }
                },
                "7": { "guid": "pump-1", "category": "component", "family": "f-pump", "type": "ft-pump", "level": "lvl-1", "at": [3500.0, 1000.0] }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let fdefs = ir["family_definitions"].as_array().unwrap();
        // Post-order DAG: shared leaf `Door Pull` MUST appear BEFORE parent `Cabinet Assembly`!
        let pull_idx = fdefs.iter().position(|f| f["name"] == "Door Pull").unwrap();
        let cab_idx = fdefs.iter().position(|f| f["name"] == "Cabinet Assembly").unwrap();
        assert!(pull_idx < cab_idx);
        assert_eq!(fdefs[pull_idx]["shared"], true);
        let cab = &fdefs[cab_idx];
        assert_eq!(cab["depends_on"][0], fdefs[pull_idx]["key"]);
        assert_eq!(cab["nested_instances"][0]["label_param"], "Hardware Choice");
        assert_eq!(cab["nested_instances"][0]["params"]["Handle Length"], "Width / 6");

        // Face-hosted work-plane-based sconce + Pipe & Power connectors
        let sconce = fdefs.iter().find(|f| f["name"] == "Wall Sconce").unwrap();
        assert_eq!(sconce["work_plane_based"], true);
        assert_eq!(sconce["always_vertical"], false);
        assert_eq!(sconce["connectors"].as_array().unwrap().len(), 2);
        assert_eq!(sconce["connectors"][0]["kind"], "power");
        assert_eq!(sconce["connectors"][1]["kind"], "pipe");

        // Adaptive family + 4-point placement
        let adp = fdefs.iter().find(|f| f["name"] == "Adaptive Panel").unwrap();
        assert_eq!(adp["hosting"], "adaptive");
        assert_eq!(adp["adaptive"]["placement_points"].as_array().unwrap().len(), 4);

        // Provenance guard metadata on .rvt mesh-only import
        let pump = fdefs.iter().find(|f| f["name"] == "Imported Pump").unwrap();
        assert_eq!(pump["provenance"]["source_format"], "rvt_import");
        assert_eq!(pump["provenance"]["has_mesh_only"], true);

        // Element::Nested suppressed, face host + adaptive points preserved
        let els = ir["elements"].as_array().unwrap();
        assert_eq!(els.len(), 6); // level + wall + cab + sconce + adp + pump (no nested-1!)
        let sconce_el = els.iter().find(|e| e["family_name"] == "Wall Sconce").unwrap();
        assert_eq!(sconce_el["host_face"]["face"], "exterior");
        let adp_el = els.iter().find(|e| e["family_name"] == "Adaptive Panel").unwrap();
        assert_eq!(adp_el["adaptive_points"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn lossless_roundtrip_write_zip_and_read_back_preserves_sync_key_and_unique_id() {
        let pulled_ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "source": { "id": "revit:tower", "tool": "revit" },
            "elements": [
                {
                    "sync_key": "revit/level/1001",
                    "kind": "level",
                    "name": "Level 1",
                    "elevation": 0.0,
                    "revit": { "unique_id": "uid-lvl-001" }
                },
                {
                    "sync_key": "studio/wall/core_north",
                    "kind": "wall",
                    "level": "Level 1",
                    "type_name": "Exterior 300mm",
                    "height": 3200.0,
                    "base_offset": 0.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
                    "parameters": { "Mark": "W-01" },
                    "revit": { "unique_id": "7a8b9c0d-1111-2222-3333-444455556666-0001002a" }
                },
                {
                    "sync_key": "studio/door/main_entry",
                    "kind": "family_instance",
                    "family_name": "Single Door",
                    "type_name": "900 x 2100",
                    "level": "Level 1",
                    "host_sync_key": "studio/wall/core_north",
                    "location": [2500.0, 0.0, 0.0],
                    "sill_height": 0.0,
                    "revit": { "unique_id": "7a8b9c0d-1111-2222-3333-444455556666-0001009b", "category": "Doors" }
                }
            ]
        });

        let (project, written, updated) =
            convert_ir_to_bimc_project(&pulled_ir, None, Some("Tower RT")).unwrap();
        assert_eq!(written, 3);
        assert_eq!(updated, 0);
        assert_eq!(project["parameters"]["bimmux_sync_key"]["read_only"], true);
        assert_eq!(project["parameters"]["revit_unique_id"]["read_only"], true);

        // Write as real BIMCraft ZIP container and read back!
        let tmp = std::env::temp_dir().join("bimmux_stage3_roundtrip_test.bimc");
        write_bimc_file(&tmp, &project, false).unwrap();
        let reloaded = read_bimc_json(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);

        let mut rt_ir = convert_bimc_project(&reloaded, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut rt_ir).unwrap();

        let els = rt_ir["elements"].as_array().unwrap();
        let wall = els.iter().find(|e| e["kind"] == "wall").unwrap();
        assert_eq!(wall["sync_key"], "studio/wall/core_north");
        assert_eq!(wall["revit"]["unique_id"], "7a8b9c0d-1111-2222-3333-444455556666-0001002a");
        assert_eq!(wall["parameters"]["Mark"], "W-01");
        assert!(wall["parameters"].get("bimmux_sync_key").is_none());

        let door = els.iter().find(|e| e["kind"] == "family_instance").unwrap();
        assert_eq!(door["sync_key"], "studio/door/main_entry");
        assert_eq!(door["revit"]["unique_id"], "7a8b9c0d-1111-2222-3333-444455556666-0001009b");
        assert_eq!(door["host_sync_key"], "studio/wall/core_north");

        // Verify --base merge updates existing wall in-place without duplicating elements
        let (merged, m_written, m_updated) =
            convert_ir_to_bimc_project(&pulled_ir, Some(reloaded), None).unwrap();
        assert_eq!(m_written, 3);
        assert_eq!(m_updated, 3);
        assert_eq!(merged["elements"].as_object().unwrap().len(), 3);
    }

    #[test]
    fn reads_room_areas_custom_params_mass_and_property_line() {
        let project = json!({
            "format": 22,
            "room_area": "centerline",
            "types": {
                "wall": {
                    "Ext200": { "thickness": 200.0 }
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
                "3": { "guid": "lvl-3", "category": "level", "name": "Level 3", "elevation": 6000.0 },
                // 6m x 4m room split into two 3m x 4m rooms by a roomseparator at x=3000
                "10": { "guid": "w1", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [0.0, 0.0], "end": [6000.0, 0.0] },
                "11": { "guid": "w2", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [6000.0, 0.0], "end": [6000.0, 4000.0] },
                "12": { "guid": "w3", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [6000.0, 4000.0], "end": [0.0, 4000.0] },
                "13": { "guid": "w4", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [0.0, 4000.0], "end": [0.0, 0.0] },
                "14": { "guid": "rs1", "category": "roomseparator", "level": "lvl-1", "start": [3000.0, 0.0], "end": [3000.0, 4000.0] },
                "20": {
                    "guid": "rm1",
                    "category": "room",
                    "level": "lvl-1",
                    "top_level": "lvl-2",
                    "limit_offset": 0.0,
                    "point": [1500.0, 2000.0],
                    "name": "Living",
                    "number": "101",
                    "params": { "Apt_No": "A-01", "Apt_Type": "1К", "Area_Coeff": 1.0 }
                },
                "21": {
                    "guid": "rm2",
                    "category": "room",
                    "level": "lvl-1",
                    "top_level": "lvl-2",
                    "limit_offset": 0.0,
                    "point": [4500.0, 2000.0],
                    "name": "Loggia",
                    "number": "102",
                    "params": { "Apt_No": "A-01", "Apt_Type": "1К", "Area_Coeff": 0.5 }
                },
                "30": {
                    "guid": "ms1",
                    "category": "mass",
                    "name": "Tower A",
                    "level": "lvl-1",
                    "top_level": "lvl-3",
                    "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 10000.0], [0.0, 10000.0]],
                    "params": { "Zone_Purpose": "Residential" }
                },
                "40": {
                    "guid": "pl1",
                    "category": "propertyline",
                    "name": "Site Lot 1",
                    "level": "lvl-1",
                    "points": [[0.0, 0.0], [20000.0, 0.0], [20000.0, 15000.0], [0.0, 15000.0]]
                }
            }
        });

        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let els = ir["elements"].as_array().unwrap();

        let rm1 = els.iter().find(|e| e["kind"] == "room" && e["name"] == "Living").unwrap();
        assert!((rm1["area_m2"].as_f64().unwrap() - 12.0).abs() < 0.05, "rm1={:?}", rm1);
        assert!((rm1["volume_m3"].as_f64().unwrap() - 36.0).abs() < 0.1);
        assert_eq!(rm1["parameters"]["Apt_No"], "A-01");
        assert_eq!(rm1["parameters"]["Apt_Type"], "1К");
        assert_eq!(rm1["parameters"]["Area_Coeff"], 1.0);

        let rm2 = els.iter().find(|e| e["kind"] == "room" && e["name"] == "Loggia").unwrap();
        assert!((rm2["area_m2"].as_f64().unwrap() - 12.0).abs() < 0.05);
        assert_eq!(rm2["parameters"]["Area_Coeff"], 0.5);

        let mass = els.iter().find(|e| e["kind"] == "mass").unwrap();
        // 10m x 10m across 2 levels (0m, 3m) = 200 m2 total slices, 600 m3 volume
        assert!((mass["area_m2"].as_f64().unwrap() - 200.0).abs() < 0.1);
        assert!((mass["volume_m3"].as_f64().unwrap() - 600.0).abs() < 0.1);
        assert_eq!(mass["mass_slices"].as_array().unwrap().len(), 2);
        assert_eq!(mass["parameters"]["Zone_Purpose"], "Residential");

        let plot = els.iter().find(|e| e["kind"] == "property_line").unwrap();
        assert!((plot["area_m2"].as_f64().unwrap() - 300.0).abs() < 0.1);
    }

    fn signed_mesh_volume(mesh: &Value) -> f64 {
        let verts = mesh["vertices"].as_array().unwrap();
        let faces = mesh["faces"].as_array().unwrap();
        let mut vol6 = 0.0f64;
        for f in faces {
            let i0 = f[0].as_u64().unwrap() as usize;
            let i1 = f[1].as_u64().unwrap() as usize;
            let i2 = f[2].as_u64().unwrap() as usize;
            let p = |i: usize| -> [f64; 3] {
                let a = verts[i].as_array().unwrap();
                [a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap()]
            };
            let v0 = p(i0);
            let v1 = p(i1);
            let v2 = p(i2);
            let cx = v1[1] * v2[2] - v1[2] * v2[1];
            let cy = v1[2] * v2[0] - v1[0] * v2[2];
            let cz = v1[0] * v2[1] - v1[1] * v2[0];
            vol6 += v0[0] * cx + v0[1] * cy + v0[2] * cz;
        }
        vol6 / 6.0
    }

    fn mesh_bounds(mesh: &Value) -> ([f64; 3], [f64; 3]) {
        let verts = mesh["vertices"].as_array().unwrap();
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for v in verts {
            let a = v.as_array().unwrap();
            for k in 0..3 {
                let c = a[k].as_f64().unwrap();
                mn[k] = mn[k].min(c);
                mx[k] = mx[k].max(c);
            }
        }
        (mn, mx)
    }

    #[test]
    fn arc107_polygon_extrusion_preserves_contour_planes_and_triangulation() {
        let std_planes = json!([
            { "guid": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1", "name": "Ref. Level", "reference": "bottom", "level": true },
            { "guid": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a2", "name": "Center (Front/Back)", "reference": "center_front_back" },
            { "guid": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a3", "name": "Center (Left/Right)", "reference": "center_left_right" }
        ]);
        let project = json!({
            "uid": 10701,
            "library": {
                "1": { "kind": "family", "name": "T_YZ", "guid": "f-yz" },
                "2": { "kind": "family-type", "name": "T_YZ: A", "guid": "ft-yz" },
                "3": { "kind": "family", "name": "T_XZ", "guid": "f-xz" },
                "4": { "kind": "family-type", "name": "T_XZ: A", "guid": "ft-xz" },
                "5": { "kind": "family", "name": "T_XY", "guid": "f-xy" },
                "6": { "kind": "family-type", "name": "T_XY: A", "guid": "ft-xy" }
            },
            "families": {
                "T_YZ": {
                    "category": "generic",
                    "types": { "A": {} },
                    "planes": std_planes,
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a3" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [100.0, 0.0] },
                            { "start": [100.0, 0.0], "end": [100.0, 1000.0] },
                            { "start": [100.0, 1000.0], "end": [0.0, 0.0] }
                        ],
                        "from": 0.0,
                        "to": 300.0
                    }]
                },
                "T_XZ": {
                    "category": "generic",
                    "types": { "A": {} },
                    "planes": std_planes,
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a2" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [200.0, 0.0] },
                            { "start": [200.0, 0.0], "end": [200.0, 500.0] },
                            { "start": [200.0, 500.0], "end": [0.0, 0.0] }
                        ],
                        "from": 0.0,
                        "to": 331.0
                    }]
                },
                "T_XY": {
                    "category": "generic",
                    "types": { "A": {} },
                    "planes": std_planes,
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [400.0, 0.0] },
                            { "start": [400.0, 0.0], "end": [400.0, 100.0] },
                            { "start": [400.0, 100.0], "end": [100.0, 100.0] },
                            { "start": [100.0, 100.0], "end": [100.0, 400.0] },
                            { "start": [100.0, 400.0], "end": [0.0, 400.0] },
                            { "start": [0.0, 400.0], "end": [0.0, 0.0] }
                        ],
                        "from": 0.0,
                        "to": 250.0
                    }]
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "c-yz", "category": "component", "family": "f-yz", "type": "ft-yz", "level": "lvl-1", "at": [0.0, 0.0] },
                "3": { "guid": "c-xz", "category": "component", "family": "f-xz", "type": "ft-xz", "level": "lvl-1", "at": [1000.0, 0.0] },
                "4": { "guid": "c-xy", "category": "component", "family": "f-xy", "type": "ft-xy", "level": "lvl-1", "at": [2000.0, 0.0] }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let fdefs = ir["family_definitions"].as_array().unwrap();

        // YZ triangular prism: 6 verts, 8 faces, vol = +15_000_000 mm^3
        let yz = fdefs.iter().find(|f| f["name"] == "T_YZ").unwrap();
        let yz_form = &yz["parametric"]["forms"][0];
        assert_eq!(yz_form["kind"], "polygon_extrusion");
        assert_eq!(yz_form["plane"], "yz");
        assert_eq!(yz_form["profile"].as_array().unwrap().len(), 3);
        assert_eq!(yz_form["from"], "0");
        assert_eq!(yz_form["to"], "300");
        for m in [&yz_form["fallback_mesh"], &yz["baked"]["A"]["mesh"]] {
            assert_eq!(m["vertices"].as_array().unwrap().len(), 6);
            assert_eq!(m["faces"].as_array().unwrap().len(), 8);
            let (mn, mx) = mesh_bounds(m);
            assert!((mn[0] - 0.0).abs() < 1e-3 && (mx[0] - 300.0).abs() < 1e-3);
            assert!((mn[1] - 0.0).abs() < 1e-3 && (mx[1] - 100.0).abs() < 1e-3);
            assert!((mn[2] - 0.0).abs() < 1e-3 && (mx[2] - 1000.0).abs() < 1e-3);
            assert!((signed_mesh_volume(m) - 15_000_000.0).abs() < 1.0, "vol={}", signed_mesh_volume(m));
        }

        // XZ triangular prism (normal -Y: from=0..to=331 -> Y in [-331, 0]): vol = +16_550_000 mm^3
        let xz = fdefs.iter().find(|f| f["name"] == "T_XZ").unwrap();
        let xz_form = &xz["parametric"]["forms"][0];
        assert_eq!(xz_form["kind"], "polygon_extrusion");
        assert_eq!(xz_form["plane"], "xz");
        assert_eq!(xz_form["profile"].as_array().unwrap().len(), 3);
        for m in [&xz_form["fallback_mesh"], &xz["baked"]["A"]["mesh"]] {
            assert_eq!(m["vertices"].as_array().unwrap().len(), 6);
            assert_eq!(m["faces"].as_array().unwrap().len(), 8);
            let (mn, mx) = mesh_bounds(m);
            assert!((mn[0] - 0.0).abs() < 1e-3 && (mx[0] - 200.0).abs() < 1e-3);
            assert!((mn[1] - (-331.0)).abs() < 1e-3 && (mx[1] - 0.0).abs() < 1e-3);
            assert!((mn[2] - 0.0).abs() < 1e-3 && (mx[2] - 500.0).abs() < 1e-3);
            assert!((signed_mesh_volume(m) - 16_550_000.0).abs() < 1.0, "vol={}", signed_mesh_volume(m));
        }

        // XY non-convex L-shape prism: 12 verts, 20 faces, vol = +17_500_000 mm^3 (not 40M box!)
        let xy = fdefs.iter().find(|f| f["name"] == "T_XY").unwrap();
        let xy_form = &xy["parametric"]["forms"][0];
        assert_eq!(xy_form["kind"], "polygon_extrusion");
        assert_eq!(xy_form["plane"], "xy");
        assert_eq!(xy_form["profile"].as_array().unwrap().len(), 6);
        for m in [&xy_form["fallback_mesh"], &xy["baked"]["A"]["mesh"]] {
            assert_eq!(m["vertices"].as_array().unwrap().len(), 12);
            assert_eq!(m["faces"].as_array().unwrap().len(), 20);
            assert!((signed_mesh_volume(m) - 17_500_000.0).abs() < 1.0, "vol={}", signed_mesh_volume(m));
        }
    }

    #[test]
    fn arc107_warns_on_blend_sweep_revolve_and_tessellates_circle_arc_with_warn() {
        let project = json!({
            "uid": 10702,
            "library": {
                "1": { "kind": "family", "name": "F_Blend", "guid": "f-b" },
                "2": { "kind": "family-type", "name": "F_Blend: A", "guid": "ft-b" },
                "3": { "kind": "family", "name": "F_Sweep", "guid": "f-s" },
                "4": { "kind": "family-type", "name": "F_Sweep: A", "guid": "ft-s" },
                "5": { "kind": "family", "name": "F_Circ", "guid": "f-c" },
                "6": { "kind": "family-type", "name": "F_Circ: A", "guid": "ft-c" },
                "7": { "kind": "family", "name": "F_Arc", "guid": "f-a" },
                "8": { "kind": "family-type", "name": "F_Arc: A", "guid": "ft-a" }
            },
            "families": {
                "F_Blend": {
                    "category": "generic",
                    "types": { "A": {} },
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [200.0, 0.0] },
                            { "start": [200.0, 0.0], "end": [200.0, 200.0] },
                            { "start": [200.0, 200.0], "end": [0.0, 200.0] },
                            { "start": [0.0, 200.0], "end": [0.0, 0.0] }
                        ],
                        "top": [
                            { "start": [50.0, 50.0], "end": [150.0, 50.0] },
                            { "start": [150.0, 50.0], "end": [150.0, 150.0] },
                            { "start": [150.0, 150.0], "end": [50.0, 150.0] },
                            { "start": [50.0, 150.0], "end": [50.0, 50.0] }
                        ],
                        "from": 0.0,
                        "to": 400.0
                    }]
                },
                "F_Sweep": {
                    "category": "generic",
                    "types": { "A": {} },
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [{ "start": [0.0, 0.0], "end": [500.0, 0.0] }],
                        "sweep": {
                            "profile": [
                                { "start": [-50.0, -50.0], "end": [50.0, -50.0] },
                                { "start": [50.0, -50.0], "end": [50.0, 50.0] },
                                { "start": [50.0, 50.0], "end": [-50.0, 50.0] },
                                { "start": [-50.0, 50.0], "end": [-50.0, -50.0] }
                            ]
                        },
                        "from": 0.0,
                        "to": 0.0
                    }]
                },
                "F_Circ": {
                    "category": "generic",
                    "types": { "A": {} },
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [{ "centre": [0.0, 0.0], "radius": 200.0 }],
                        "from": 0.0,
                        "to": 500.0
                    }]
                },
                "F_Arc": {
                    "category": "generic",
                    "types": { "A": {} },
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [200.0, 0.0] },
                            { "start": [200.0, 0.0], "end": [0.0, 0.0], "turn": 180.0 }
                        ],
                        "from": 0.0,
                        "to": 300.0
                    }]
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "c1", "category": "component", "family": "f-b", "type": "ft-b", "level": "lvl-1", "at": [0.0, 0.0] },
                "3": { "guid": "c2", "category": "component", "family": "f-s", "type": "ft-s", "level": "lvl-1", "at": [1000.0, 0.0] },
                "4": { "guid": "c3", "category": "component", "family": "f-c", "type": "ft-c", "level": "lvl-1", "at": [2000.0, 0.0] },
                "5": { "guid": "c4", "category": "component", "family": "f-a", "type": "ft-a", "level": "lvl-1", "at": [3000.0, 0.0] }
            }
        });

        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let diags = ir["diagnostics"].as_array().unwrap();
        let warns: Vec<&Value> = diags.iter().filter(|d| d["level"] == "warn").collect();
        // ARC-123: F_Blend is now natively supported as kind="blend" (no unsupported warning, exact frustum volume!)
        assert!(warns.iter().any(|w| w["message"].as_str().unwrap().contains("F_Sweep")), "diags={:?}", diags);
        assert!(warns.iter().any(|w| w["message"].as_str().unwrap().contains("F_Circ")), "diags={:?}", diags);
        assert!(warns.iter().any(|w| w["message"].as_str().unwrap().contains("F_Arc")), "diags={:?}", diags);

        let fdefs = ir["family_definitions"].as_array().unwrap();
        let f_blend = fdefs.iter().find(|f| f["name"] == "F_Blend").unwrap();
        let fb_forms = f_blend["parametric"]["forms"].as_array().unwrap();
        assert_eq!(fb_forms.len(), 1);
        assert_eq!(fb_forms[0]["kind"], "blend");
        // Frustum 200x200 -> 100x100, h=400 => 400/3 * (40000 + 10000 + 20000) = 9_333_333.33 mm^3
        let exp_b = 400.0 / 3.0 * (40_000.0 + 10_000.0 + 20_000.0);
        assert!(
            (signed_mesh_volume(&fb_forms[0]["fallback_mesh"]) - exp_b).abs() < 10.0,
            "F_Blend fallback_mesh vol={}",
            signed_mesh_volume(&fb_forms[0]["fallback_mesh"])
        );
        assert!(
            (signed_mesh_volume(&f_blend["baked"]["A"]["mesh"]) - exp_b).abs() < 10.0,
            "F_Blend baked vol={}",
            signed_mesh_volume(&f_blend["baked"]["A"]["mesh"])
        );

        // F_Circ cylinder r=200, h=500 -> vol ~ pi*200^2*500 = 62.83M mm^3 (within 2%)
        let f_circ = fdefs.iter().find(|f| f["name"] == "F_Circ").unwrap();
        let c_vol = signed_mesh_volume(&f_circ["baked"]["A"]["mesh"]);
        let expected_c = std::f64::consts::PI * 200.0 * 200.0 * 500.0;
        assert!((c_vol - expected_c).abs() / expected_c < 0.02, "c_vol={c_vol} expected={expected_c}");

        // F_Arc semicircle r=100, h=300 -> vol ~ 0.5*pi*100^2*300 = 4.712M mm^3 (within 2%)
        let f_arc = fdefs.iter().find(|f| f["name"] == "F_Arc").unwrap();
        let a_vol = signed_mesh_volume(&f_arc["baked"]["A"]["mesh"]);
        let expected_a = 0.5 * std::f64::consts::PI * 100.0 * 100.0 * 300.0;
        assert!((a_vol - expected_a).abs() / expected_a < 0.02, "a_vol={a_vol} expected={expected_a}");
    }

    #[test]
    fn arc105_unsupported_3d_categories_emit_warn_with_ids() {
        let project = json!({
            "uid": 10501,
            "elements": {
                "100000": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "100001": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
                "100002": { "guid": "cs-1", "category": "curtain_system", "level": "lvl-1" },
                "100003": { "guid": "st-1", "category": "sculpted_terrain", "level": "lvl-1" },
                "100004": { "guid": "st-2", "category": "sculpted_terrain", "level": "lvl-1" },
                "100006": { "guid": "dim-1", "category": "dimension" }
            }
        });

        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let diags = ir["diagnostics"].as_array().unwrap();

        let find_warn = |cat: &str| {
            diags.iter().find(|d| {
                d["level"] == "warn"
                    && d["code"] == "BIMCRAFT_UNSUPPORTED_3D_CATEGORY"
                    && d["metrics"]["category"] == cat
            })
        };

        let w_cs = find_warn("curtain_system").expect("expected warn for curtain_system");
        assert_eq!(w_cs["metrics"]["bimcraft_ids"], json!(["100002"]));
        assert!(w_cs["message"].as_str().unwrap().contains("100002"));

        let w_terrain = find_warn("sculpted_terrain").expect("expected warn for sculpted_terrain");
        assert_eq!(w_terrain["metrics"]["bimcraft_ids"], json!(["100003", "100004"]));

        // Only the 2D dimension should be counted as non-3D skipped
        let info_skip = diags
            .iter()
            .find(|d| d["code"] == "BIMCRAFT_SKIPPED_NON_MODEL")
            .expect("expected info for 2D dimension");
        assert_eq!(info_skip["level"], "info");
        assert_eq!(info_skip["metrics"]["skipped"], 1);
    }

    #[test]
    fn stair_ramp_railing_roundtrip_bimc_ir_bimc() {
        let project = json!({
            "uid": 10599,
            "elements": {
                "100000": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "100001": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
                "100002": {
                    "guid": "st-1",
                    "category": "stair",
                    "level": "lvl-1",
                    "top_level": "lvl-2",
                    "start": [1000.0, 2000.0],
                    "angle": 0.0,
                    "width": 1200.0
                },
                "100003": {
                    "guid": "rl-1",
                    "category": "railing",
                    "host": "st-1",
                    "side": "left",
                    "height": 1100.0
                },
                "100004": {
                    "guid": "rl-2",
                    "category": "railing",
                    "host": "st-1",
                    "side": "right",
                    "height": 1100.0
                },
                "100005": {
                    "guid": "rmp-1",
                    "category": "ramp",
                    "level": "lvl-1",
                    "start": [5000.0, 2000.0],
                    "height": 600.0,
                    "width": 1500.0
                },
                "100006": {
                    "guid": "rl-3",
                    "category": "railing",
                    "level": "lvl-2",
                    "path": [[0.0, 0.0], [4000.0, 0.0]],
                    "height": 1100.0
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).expect("converted stair/ramp/railing IR must validate");

        let els = ir["elements"].as_array().unwrap();
        let stair = els.iter().find(|e| e["kind"] == "stair").expect("stair element");
        let ramp = els.iter().find(|e| e["kind"] == "ramp").expect("ramp element");
        let railings: Vec<&Value> = els.iter().filter(|e| e["kind"] == "railing").collect();
        assert_eq!(railings.len(), 3);

        assert_eq!(stair["extensions"]["ifc"]["class"], "IfcStair");
        assert_eq!(ramp["extensions"]["ifc"]["class"], "IfcRamp");
        assert_eq!(stair["width"], 1200.0);
        assert_eq!(stair["height"], 3000.0);
        assert_eq!(ramp["width"], 1500.0);
        assert_eq!(ramp["height"], 600.0);

        let left_rail = railings
            .iter()
            .find(|r| r["side"] == "left")
            .expect("left hosted railing");
        assert_eq!(left_rail["extensions"]["ifc"]["class"], "IfcRailing");
        assert_eq!(left_rail["host_sync_key"], stair["sync_key"]);
        let left_path = left_rail["path"].as_array().expect("derived left railing path");
        assert_eq!(left_path.len(), 1);
        // Stair runs +X along Y=2000, width=1200 -> left edge inset 50 mm is Y = 2000 + (600 - 50) = 2550
        let ly = left_path[0]["start"][1].as_f64().unwrap();
        assert!((ly - 2550.0).abs() < 1.0, "expected left rail Y~2550, got {}", ly);

        let right_rail = railings
            .iter()
            .find(|r| r["side"] == "right")
            .expect("right hosted railing");
        let ry = right_rail["path"][0]["start"][1].as_f64().unwrap();
        assert!((ry - 1450.0).abs() < 1.0, "expected right rail Y~1450, got {}", ry);

        // Reverse IR -> .bimc -> IR roundtrip
        let (bimc2, written, _) = convert_ir_to_bimc_project(&ir, None, Some("Roundtrip")).unwrap();
        assert!(written >= 7, "expected >= 7 elements written, got {}", written);

        let mut ir2 = convert_bimc_project(&bimc2, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir2).expect("roundtripped IR must validate");
        let els2 = ir2["elements"].as_array().unwrap();
        let stair2 = els2.iter().find(|e| e["kind"] == "stair").expect("roundtrip stair");
        let ramp2 = els2.iter().find(|e| e["kind"] == "ramp").expect("roundtrip ramp");
        let railings2: Vec<&Value> = els2.iter().filter(|e| e["kind"] == "railing").collect();
        assert_eq!(stair2["sync_key"], stair["sync_key"]);
        assert_eq!(ramp2["sync_key"], ramp["sync_key"]);
        assert_eq!(railings2.len(), 3);
        let left_rail2 = railings2
            .iter()
            .find(|r| r["side"] == "left")
            .expect("roundtrip left railing");
        assert_eq!(left_rail2["host_sync_key"], stair["sync_key"]);
    }

    #[test]
    fn arc103_cyrillic_families_get_distinct_stable_keys_and_collision_errors() {
        // 1. Pure ASCII preserves exact legacy keys
        assert_eq!(sanitize_key_token("Single Door"), "Single_Door");
        assert_eq!(sanitize_key_token("Ext-300.v1"), "Ext-300.v1");

        // 2. Cyrillic and mixed Cyrillic+ASCII names get distinct deterministic keys
        let k_blok = sanitize_key_token("Блок");
        let k_balka = sanitize_key_token("Балка");
        assert_ne!(k_blok, k_balka, "Блок and Балка must not collide");
        assert_ne!(k_blok, "item");
        assert_eq!(k_blok, sanitize_key_token("Блок"), "hash must be deterministic");

        let k_mix1 = sanitize_key_token("Окно 100");
        let k_mix2 = sanitize_key_token("Двер 100");
        assert_ne!(k_mix1, k_mix2, "Same-length Cyrillic prefixes with same ASCII suffix must not collide");

        let box_form = json!([{
            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
            "sketch": [
                { "start": [0.0, 0.0], "end": [200.0, 0.0] },
                { "start": [200.0, 0.0], "end": [200.0, 200.0] },
                { "start": [200.0, 200.0], "end": [0.0, 200.0] },
                { "start": [0.0, 200.0], "end": [0.0, 0.0] }
            ],
            "from": 0.0,
            "to": 200.0
        }]);
        let project = json!({
            "uid": 10301,
            "library": {
                "1": { "kind": "family", "name": "Блок", "guid": "f-1" },
                "2": { "kind": "family-type", "name": "Блок: А", "guid": "ft-1" },
                "3": { "kind": "family", "name": "Балка", "guid": "f-2" },
                "4": { "kind": "family-type", "name": "Балка: А", "guid": "ft-2" }
            },
            "families": {
                "Блок": { "category": "generic", "types": { "А": {} }, "forms": box_form },
                "Балка": { "category": "generic", "types": { "А": {} }, "forms": box_form }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "c-1", "category": "component", "family": "f-1", "type": "ft-1", "level": "lvl-1", "at": [0.0, 0.0] },
                "3": { "guid": "c-2", "category": "component", "family": "f-2", "type": "ft-2", "level": "lvl-1", "at": [1000.0, 0.0] }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let fdefs = ir["family_definitions"].as_array().unwrap();
        assert_eq!(fdefs.len(), 2, "Both Блок and Балка family definitions must be emitted");
        assert_ne!(fdefs[0]["key"], fdefs[1]["key"]);

        let comps: Vec<&Value> = ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "family_instance")
            .collect();
        assert_eq!(comps.len(), 2);
        assert_ne!(comps[0]["family_ref"], comps[1]["family_ref"]);

        // 3. Two distinct ASCII names collapsing to the same sanitized key must return an error
        let colliding = json!({
            "uid": 10302,
            "library": {
                "1": { "kind": "family", "name": "Door/A", "guid": "f-a" },
                "2": { "kind": "family-type", "name": "Door/A: 1", "guid": "ft-a" },
                "3": { "kind": "family", "name": "Door:A", "guid": "f-b" },
                "4": { "kind": "family-type", "name": "Door:A: 1", "guid": "ft-b" }
            },
            "families": {
                "Door/A": { "category": "generic", "types": { "1": {} }, "forms": box_form },
                "Door:A": { "category": "generic", "types": { "1": {} }, "forms": box_form }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "c-a", "category": "component", "family": "f-a", "type": "ft-a", "level": "lvl-1", "at": [0.0, 0.0] },
                "3": { "guid": "c-b", "category": "component", "family": "f-b", "type": "ft-b", "level": "lvl-1", "at": [1000.0, 0.0] }
            }
        });
        let err = convert_bimc_project(&colliding, None, None, "internal", None, false).unwrap_err();
        assert_eq!(err.code, "FAMILY_KEY_COLLISION");
    }

    #[test]
    fn arc104_arc_wall_emits_arc_curve_places_door_on_arc_and_computes_curved_room_area() {
        let project = json!({
            "uid": 10401,
            "room_area": "centerline",
            "types": {
                "wall": { "T290": { "thickness": 290.0 } }
            },
            "library": {
                "1": { "kind": "type:wall", "name": "T290", "guid": "wt-290" },
                "2": { "kind": "family", "name": "Door", "guid": "fam-d" },
                "3": { "kind": "family-type", "name": "Door: 900", "guid": "ft-d" }
            },
            "families": {
                "Door": {
                    "category": "door",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 900.0 },
                        { "name": "Height", "kind": "length", "value": 2100.0 }
                    ],
                    "types": { "900": {} }
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "w-pos12", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [0.0, 5000.0], "end": [10000.0, 5000.0], "height": 3000.0, "arc": 12.0 },
                "3": { "guid": "w-neg20", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [0.0, 0.0], "end": [10000.0, 0.0], "height": 3000.0, "arc": -20.0 },
                "4": { "guid": "w-arc60", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [0.0, 15000.0], "end": [10000.0, 15000.0], "height": 3000.0, "arc": 60.0 },
                "5": { "guid": "d-arc", "category": "door", "family": "fam-d", "type": "ft-d", "host": "w-arc60", "offset": 5235.99, "sill": 0.0 },
                // Curved room: 4000x4000 square with top wall bulging outward (+Y) by -90 deg (arc=-90 from [0,4000] to [4000,4000])
                "10": { "guid": "rw1", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [20000.0, 0.0], "end": [24000.0, 0.0], "height": 3000.0 },
                "11": { "guid": "rw2", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [24000.0, 0.0], "end": [24000.0, 4000.0], "height": 3000.0 },
                "12": { "guid": "rw3", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [20000.0, 4000.0], "end": [24000.0, 4000.0], "height": 3000.0, "arc": -90.0 },
                "13": { "guid": "rw4", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [20000.0, 4000.0], "end": [20000.0, 0.0], "height": 3000.0 },
                "14": { "guid": "rm-arc", "category": "room", "level": "lvl-1", "point": [22000.0, 2000.0], "name": "BayRoom", "number": "1" }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let els = ir["elements"].as_array().unwrap();

        // +12 deg wall: bulges right (-Y) by 5000*tan(3 deg) = 262.039 mm -> mid.y = 4737.961
        let w12 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "2").unwrap();
        assert_eq!(w12["curve"]["type"], "arc");
        let mid12 = w12["curve"]["mid"].as_array().unwrap();
        assert!((mid12[0].as_f64().unwrap() - 5000.0).abs() < 0.1);
        assert!((mid12[1].as_f64().unwrap() - 4737.961).abs() < 0.2, "mid12={:?}", mid12);

        // -20 deg wall: bulges left (+Y) by 5000*tan(5 deg) = 437.443 mm -> mid.y = 437.443
        let w20 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
        assert_eq!(w20["curve"]["type"], "arc");
        let mid20 = w20["curve"]["mid"].as_array().unwrap();
        assert!((mid20[1].as_f64().unwrap() - 437.443).abs() < 0.2, "mid20={:?}", mid20);

        // Door at half arc length on 60 deg wall sits on the arc midpoint (Y = 15000 - 1339.746 = 13660.254), NOT chord (Y = 15000)!
        let door = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "5").unwrap();
        let dloc = door["location"].as_array().unwrap();
        assert!((dloc[0].as_f64().unwrap() - 5000.0).abs() < 0.5, "dloc={:?}", dloc);
        assert!((dloc[1].as_f64().unwrap() - 13660.254).abs() < 0.5, "dloc={:?}", dloc);

        // Curved bay room area: 4x4 = 16 m2 + 90 deg circular segment of chord 4m (R = 2*sqrt(2), area = R^2/2*(pi/2 - 1) = 4*(0.5708) = 2.283 m2) -> ~18.28 m2
        let room = els.iter().find(|e| e["kind"] == "room").unwrap();
        let area = room["area_m2"].as_f64().unwrap();
        assert!((area - 18.28).abs() < 0.2, "expected ~18.28 m2 curved room area, got {}", area);
    }

    #[test]
    fn arc110_wall_and_column_height_uses_top_level_and_offsets_not_3000() {
        let project = json!({
            "uid": 11001,
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3800.0 },
                // BIMCraft always stores default height=3000 even when top_level is set
                "3": { "guid": "w-top", "category": "wall", "level": "lvl-1", "top_level": "lvl-2", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "base_offset": -200.0, "top_offset": -300.0 },
                "4": { "guid": "c-top", "category": "column", "level": "lvl-1", "top_level": "lvl-2", "at": [2000.0, 2000.0], "height": 3000.0, "base_offset": -150.0, "top_offset": -250.0 },
                "5": { "guid": "w-def", "category": "wall", "level": "lvl-1", "start": [0.0, 4000.0], "end": [5000.0, 4000.0] },
                "6": { "guid": "c-exp", "category": "column", "level": "lvl-1", "at": [4000.0, 2000.0], "height": 4200.0 }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let els = ir["elements"].as_array().unwrap();

        let w_top = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
        assert!((w_top["height"].as_f64().unwrap() - 3700.0).abs() < 1e-3, "w_top={:?}", w_top);

        let c_top = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
        assert!((c_top["height"].as_f64().unwrap() - 3700.0).abs() < 1e-3, "c_top={:?}", c_top);

        let w_def = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "5").unwrap();
        assert!((w_def["height"].as_f64().unwrap() - 3000.0).abs() < 1e-3);

        let c_exp = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "6").unwrap();
        assert!((c_exp["height"].as_f64().unwrap() - 4200.0).abs() < 1e-3);
    }

    #[test]
    fn arc111_column_top_offset_roundtrips_bimc_ir_bimc_and_defaults_old_ir_to_zero() {
        let project = json!({
            "uid": 11101,
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3800.0 },
                "3": {
                    "guid": "col-1",
                    "category": "structuralcolumn",
                    "level": "lvl-1",
                    "top_level": "lvl-2",
                    "at": [1500.0, 2500.0],
                    "height": 3000.0,
                    "base_offset": -150.0,
                    "top_offset": -250.0
                }
            }
        });

        // 1. BIMCraft -> IR preserves top_offset
        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let col = ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["kind"] == "column")
            .unwrap();
        assert_eq!(col["top_level"].as_str(), Some("Level 2"));
        assert!(
            (col.get("top_offset").and_then(Value::as_f64).unwrap_or(f64::NAN) - (-250.0)).abs() < 1e-3,
            "expected column top_offset=-250 in IR, got {:?}",
            col.get("top_offset")
        );

        // 2. IR -> BIMCraft preserves top_level and top_offset
        let (bimc_out, _, _) = convert_ir_to_bimc_project(&ir, None, Some("roundtrip")).unwrap();
        let bimc_col = bimc_out["elements"]
            .as_object()
            .unwrap()
            .values()
            .find(|e| e["category"] == "structuralcolumn" || e["category"] == "column")
            .unwrap();
        assert!(
            bimc_col.get("top_level").and_then(Value::as_str).is_some(),
            "expected top_level GUID in written BIMCraft column: {:?}",
            bimc_col
        );
        assert!(
            (bimc_col.get("top_offset").and_then(Value::as_f64).unwrap_or(f64::NAN) - (-250.0)).abs() < 1e-3,
            "expected top_offset=-250 in written BIMCraft column: {:?}",
            bimc_col
        );

        // 3. Re-reading written BIMCraft preserves top_level, top_offset, and height
        let mut ir2 = convert_bimc_project(&bimc_out, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir2).unwrap();
        let col2 = ir2["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["kind"] == "column")
            .unwrap();
        assert_eq!(col2["top_level"].as_str(), Some("Level 2"));
        assert!((col2["top_offset"].as_f64().unwrap() - (-250.0)).abs() < 1e-3);
        assert!((col2["height"].as_f64().unwrap() - 3700.0).abs() < 1e-3);

        // 4. Legacy IR without top_offset defaults cleanly to 0
        let legacy_ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3800.0 },
                {
                    "sync_key": "col/legacy",
                    "kind": "column",
                    "level": "Level 1",
                    "top_level": "Level 2",
                    "base_point": [0.0, 0.0, 0.0],
                    "structural": true
                }
            ]
        });
        let (legacy_bimc, _, _) = convert_ir_to_bimc_project(&legacy_ir, None, None).unwrap();
        let legacy_col = legacy_bimc["elements"]
            .as_object()
            .unwrap()
            .values()
            .find(|e| e["category"] == "structuralcolumn" || e["category"] == "column")
            .unwrap();
        assert!((legacy_col.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0)).abs() < 1e-6);
    }

    #[test]
    fn arc116_column_emits_width_and_depth_mm_from_bimcraft_type() {
        let project = json!({
            "uid": 11601,
            "library": {
                "100": { "kind": "type:column", "name": "K1_Rect", "guid": "col-type-1" }
            },
            "types": {
                "column": {
                    "K1_Rect": { "width": 600.0, "depth": 300.0, "round": false }
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3600.0 },
                "3": {
                    "guid": "col-1",
                    "category": "structuralcolumn",
                    "type": "col-type-1",
                    "level": "lvl-1",
                    "top_level": "lvl-2",
                    "at": [5000.0, 2000.0],
                    "angle": 90.0,
                    "base_offset": -300.0,
                    "top_offset": -200.0
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let col = ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["kind"] == "column")
            .unwrap();
        assert_eq!(col.get("width_mm").and_then(Value::as_f64), Some(600.0));
        assert_eq!(col.get("depth_mm").and_then(Value::as_f64), Some(300.0));
        assert_eq!(col.get("rotation_deg").and_then(Value::as_f64), Some(90.0));
    }

    #[test]
    fn arc118_baked_family_payload_preserves_material_from_forms() {
        let project = json!({
            "uid": 11801,
            "library": {
                "1": { "kind": "material", "name": "Oak Wood", "guid": "mat-oak" },
                "2": { "kind": "family", "name": "TriPanel", "guid": "fam-tri" }
            },
            "families": {
                "TriPanel": {
                    "category": "generic",
                    "parameters": {
                        "Panel Mat": { "type": "material", "default": "mat-oak" }
                    },
                    "types": {
                        "A": { "Panel Mat": "mat-oak" }
                    },
                    "forms": [
                        {
                            "plane": "00000000-0000-0000-0000-0000000000a3",
                            "from": 0.0,
                            "to": 200.0,
                            "material": "Panel Mat",
                            "profile": [
                                { "line": [[0.0, 0.0], [100.0, 0.0]] },
                                { "line": [[100.0, 0.0], [100.0, 500.0]] },
                                { "line": [[100.0, 500.0], [0.0, 0.0]] }
                            ]
                        }
                    ]
                }
            },
            "elements": {
                "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "11": { "guid": "inst-1", "category": "component", "family": "TriPanel", "type": "A", "level": "lvl-1", "at": [0.0, 0.0] }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let fdef = ir["family_definitions"].as_array().unwrap().first().unwrap();
        assert_eq!(
            fdef["baked"]["A"].get("material").and_then(Value::as_str),
            Some("Oak Wood"),
            "baked payload must preserve resolved form material: {:?}",
            fdef["baked"]["A"]
        );
    }

    #[test]
    fn arc123_blend_family_preserves_forms_volume_unequal_segments_and_void() {
        // Synthetic family: body + belt + 3 Blend forms (rounded pilaster, unequal 4->3 segments, XZ frustum) + 1 void Blend
        let project = json!({
            "uid": 12301,
            "library": {
                "1": { "kind": "family", "name": "PilasterBlend", "guid": "fam-pb" },
                "2": { "kind": "family-type", "name": "PilasterBlend: A", "guid": "ft-pb" }
            },
            "families": {
                "PilasterBlend": {
                    "category": "generic",
                    "types": { "A": {} },
                    "forms": [
                        // form_0: solid body box 600x400x1000 = 240_000_000 mm^3 (0.240 m^3)
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "sketch": [
                                { "start": [0.0, 0.0], "end": [600.0, 0.0] },
                                { "start": [600.0, 0.0], "end": [600.0, 400.0] },
                                { "start": [600.0, 400.0], "end": [0.0, 400.0] },
                                { "start": [0.0, 400.0], "end": [0.0, 0.0] }
                            ],
                            "from": 0.0,
                            "to": 1000.0
                        },
                        // form_1: solid belt box 640x440x200 = 56_320_000 mm^3 (0.05632 m^3)
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "sketch": [
                                { "start": [-20.0, -20.0], "end": [620.0, -20.0] },
                                { "start": [620.0, -20.0], "end": [620.0, 420.0] },
                                { "start": [620.0, 420.0], "end": [-20.0, 420.0] },
                                { "start": [-20.0, 420.0], "end": [-20.0, -20.0] }
                            ],
                            "from": 1000.0,
                            "to": 1200.0
                        },
                        // form_2: Blend 1 (lines + 180° circular arc on XY, h=1000):
                        //   bottom rect 400x200 + semicircle r=100; top rect 300x160 + semicircle r=80
                        //   analytical volume = 76_109_288.6 mm^3 (0.076109 m^3)
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "sketch": [
                                { "start": [0.0, 0.0], "end": [400.0, 0.0] },
                                { "start": [400.0, 0.0], "end": [400.0, 200.0], "turn": 180.0 },
                                { "start": [400.0, 200.0], "end": [0.0, 200.0] },
                                { "start": [0.0, 200.0], "end": [0.0, 0.0] }
                            ],
                            "top": [
                                { "start": [50.0, 20.0], "end": [350.0, 20.0] },
                                { "start": [350.0, 20.0], "end": [350.0, 180.0], "turn": 180.0 },
                                { "start": [350.0, 180.0], "end": [50.0, 180.0] },
                                { "start": [50.0, 180.0], "end": [50.0, 20.0] }
                            ],
                            "from": 1200.0,
                            "to": 2200.0
                        },
                        // form_3: Blend 2 (unequal segment count: 4-edge square 300x300 -> 3-edge triangle, h=600)
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "sketch": [
                                { "start": [0.0, 0.0], "end": [300.0, 0.0] },
                                { "start": [300.0, 0.0], "end": [300.0, 300.0] },
                                { "start": [300.0, 300.0], "end": [0.0, 300.0] },
                                { "start": [0.0, 300.0], "end": [0.0, 0.0] }
                            ],
                            "top": [
                                { "start": [50.0, 50.0], "end": [250.0, 50.0] },
                                { "start": [250.0, 50.0], "end": [150.0, 250.0] },
                                { "start": [150.0, 250.0], "end": [50.0, 50.0] }
                            ],
                            "from": 2200.0,
                            "to": 2800.0
                        },
                        // form_4: Blend 3 on XZ plane: 400x300 at from=0 to 200x150 at to=400
                        //   exact frustum vol = 400/3 * (120000 + 30000 + 60000) = 28_000_000 mm^3 (0.028 m^3)
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a2" },
                            "sketch": [
                                { "start": [0.0, 0.0], "end": [400.0, 0.0] },
                                { "start": [400.0, 0.0], "end": [400.0, 300.0] },
                                { "start": [400.0, 300.0], "end": [0.0, 300.0] },
                                { "start": [0.0, 300.0], "end": [0.0, 0.0] }
                            ],
                            "top": [
                                { "start": [100.0, 75.0], "end": [300.0, 75.0] },
                                { "start": [300.0, 75.0], "end": [300.0, 225.0] },
                                { "start": [300.0, 225.0], "end": [100.0, 225.0] },
                                { "start": [100.0, 225.0], "end": [100.0, 75.0] }
                            ],
                            "from": 0.0,
                            "to": 400.0
                        },
                        // form_5: Void Blend cutting form_0 (body)
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "void": true,
                            "sketch": [
                                { "start": [100.0, 100.0], "end": [500.0, 100.0] },
                                { "start": [500.0, 100.0], "end": [500.0, 300.0] },
                                { "start": [500.0, 300.0], "end": [100.0, 300.0] },
                                { "start": [100.0, 300.0], "end": [100.0, 100.0] }
                            ],
                            "top": [
                                { "start": [200.0, 150.0], "end": [400.0, 150.0] },
                                { "start": [400.0, 150.0], "end": [400.0, 250.0] },
                                { "start": [400.0, 250.0], "end": [200.0, 250.0] },
                                { "start": [200.0, 250.0], "end": [200.0, 150.0] }
                            ],
                            "from": 100.0,
                            "to": 900.0
                        }
                    ]
                }
            },
            "elements": {
                "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "11": { "guid": "c-pb", "category": "component", "family": "fam-pb", "type": "ft-pb", "level": "lvl-1", "at": [0.0, 0.0] }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let fdef = ir["family_definitions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "PilasterBlend")
            .unwrap();
        let forms = fdef["parametric"]["forms"].as_array().unwrap();
        assert_eq!(forms.len(), 6, "expected 2 boxes + 3 solid blends + 1 void blend: {:?}", forms);

        let blend_forms: Vec<&Value> = forms.iter().filter(|f| f["kind"] == "blend").collect();
        assert_eq!(blend_forms.len(), 4, "expected 4 blend forms (3 solid + 1 void)");

        // Blend 1 (rounded pilaster) preserves curves (including arc) and exact volume
        let b1 = blend_forms[0];
        assert_eq!(b1["plane"], "xy");
        assert!(b1["bottom_curves"].as_array().unwrap().iter().any(|c| c["type"] == "arc"));
        assert!(b1["top_curves"].as_array().unwrap().iter().any(|c| c["type"] == "arc"));
        let v_b1 = signed_mesh_volume(&b1["fallback_mesh"]);
        let exp_b1 = 76_109_288.6;
        assert!(
            (v_b1 - exp_b1).abs() / exp_b1 < 0.01,
            "Blend 1 fallback_mesh vol={v_b1} expected={exp_b1}"
        );

        // Blend 2 (unequal 4 -> 3 segment count) has valid positive volume between min and max prism bounds
        let b2 = blend_forms[1];
        assert_eq!(b2["bottom_curves"].as_array().unwrap().len(), 4);
        assert_eq!(b2["top_curves"].as_array().unwrap().len(), 3);
        let v_b2 = signed_mesh_volume(&b2["fallback_mesh"]);
        assert!(
            v_b2 > 20_000_000.0 && v_b2 < 45_000_000.0,
            "unequal-segment Blend 2 vol={v_b2} should lie cleanly between 20M and 45M mm^3"
        );

        // Blend 3 (XZ plane frustum) has exact 28_000_000 mm^3 volume and Y in [-400, 0]
        let b3 = blend_forms[2];
        assert_eq!(b3["plane"], "xz");
        let v_b3 = signed_mesh_volume(&b3["fallback_mesh"]);
        assert!((v_b3 - 28_000_000.0).abs() < 100.0, "Blend 3 XZ vol={v_b3}");
        let b3_verts = b3["fallback_mesh"]["vertices"].as_array().unwrap();
        let min_y = b3_verts.iter().map(|v| v[1].as_f64().unwrap()).fold(f64::INFINITY, f64::min);
        let max_y = b3_verts.iter().map(|v| v[1].as_f64().unwrap()).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_y - (-400.0)).abs() < 1e-3 && max_y.abs() < 1e-3, "XZ Y bounds=[{min_y}, {max_y}]");

        // Void Blend has is_void=true and cuts form_0
        let bv = blend_forms[3];
        assert_eq!(bv["is_void"], true);
        let cuts = bv["cuts_form_ids"].as_array().unwrap();
        assert!(cuts.iter().any(|c| c == "form_0"), "void blend must cut form_0: {:?}", cuts);

        // Total net volume (solids minus void blend strictly inside form_0) == baked["A"]["mesh"] volume
        let sum_solid_vol: f64 = forms
            .iter()
            .filter(|f| f.get("is_void").and_then(Value::as_bool) != Some(true))
            .map(|f| signed_mesh_volume(&f["fallback_mesh"]))
            .sum();
        let void_vol = signed_mesh_volume(&bv["fallback_mesh"]);
        let expected_net_vol = sum_solid_vol - void_vol;
        let baked_vol = signed_mesh_volume(&fdef["baked"]["A"]["mesh"]);
        assert!(
            (expected_net_vol - baked_vol).abs() / expected_net_vol < 1e-4,
            "expected_net_vol={expected_net_vol} vs baked_vol={baked_vol}"
        );

        // And bimmux-geom (viewer/clash/audit) sees the exact same net volume (with void cut)!
        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        let ctx = bimmux_geom::IrV03Context::from_doc(&ir, 1.0, &lvl_z);
        let inst = ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["kind"] == "family_instance")
            .unwrap();
        let mut geom_cache = bimmux_geom::FamilyLocalMeshCache::new();
        let geom_mesh =
            bimmux_geom::build_family_instance_v03_solid_mesh(inst, &ctx, 1.0, 0.0, &mut geom_cache)
                .expect("bimmux-geom must compile blend family");
        let geom_vol = signed_mesh_volume(&raw_mesh_to_json(&geom_mesh));
        assert!(
            (geom_vol - expected_net_vol).abs() / expected_net_vol < 1e-3,
            "bimmux-geom vol={geom_vol} vs expected_net_vol={expected_net_vol}"
        );
        assert!(bimmux_geom::mesh_is_closed(&geom_mesh), "bimmux-geom cut mesh must be closed");
    }

    #[test]
    fn arc133_void_cuts_only_prior_solids_preserves_materials_and_closed_baked() {
        // form_0: L-shaped polygon_extrusion (840_000 mm^2 * 1000 mm = 840_000_000 mm^3), material Stone
        // form_1: blend void strictly inside form_0 (vol = 37_333_333.33 mm^3)
        // form_2: solid box overlapping form_1's space AFTER form_1 (vol = 100*100*200 = 2_000_000 mm^3), material Brass
        //         In BIMCraft, form_1 must NOT cut form_2 because form_2 stands after form_1.
        let project = json!({
            "uid": 13301,
            "library": {
                "1": { "kind": "material", "name": "Stone", "guid": "mat-stone" },
                "2": { "kind": "material", "name": "Brass", "guid": "mat-brass" },
                "3": { "kind": "family", "name": "CarvedPlinth", "guid": "fam-cp" },
                "4": { "kind": "family-type", "name": "CarvedPlinth: A", "guid": "ft-cp" }
            },
            "families": {
                "CarvedPlinth": {
                    "category": "generic",
                    "types": { "A": {} },
                    "forms": [
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "material": "mat-stone",
                            "sketch": [
                                { "start": [0.0, 0.0], "end": [1000.0, 0.0] },
                                { "start": [1000.0, 0.0], "end": [1000.0, 600.0] },
                                { "start": [1000.0, 600.0], "end": [600.0, 600.0] },
                                { "start": [600.0, 600.0], "end": [600.0, 1000.0] },
                                { "start": [600.0, 1000.0], "end": [0.0, 1000.0] },
                                { "start": [0.0, 1000.0], "end": [0.0, 0.0] }
                            ],
                            "from": 0.0,
                            "to": 1000.0
                        },
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "void": true,
                            "sketch": [
                                { "start": [100.0, 100.0], "end": [500.0, 100.0] },
                                { "start": [500.0, 100.0], "end": [500.0, 300.0] },
                                { "start": [500.0, 300.0], "end": [100.0, 300.0] },
                                { "start": [100.0, 300.0], "end": [100.0, 100.0] }
                            ],
                            "top": [
                                { "start": [200.0, 150.0], "end": [400.0, 150.0] },
                                { "start": [400.0, 150.0], "end": [400.0, 250.0] },
                                { "start": [400.0, 250.0], "end": [200.0, 250.0] },
                                { "start": [200.0, 250.0], "end": [200.0, 150.0] }
                            ],
                            "from": 100.0,
                            "to": 900.0
                        },
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "material": "mat-brass",
                            "sketch": [
                                { "start": [250.0, 175.0], "end": [350.0, 175.0] },
                                { "start": [350.0, 175.0], "end": [350.0, 275.0] },
                                { "start": [350.0, 275.0], "end": [250.0, 275.0] },
                                { "start": [250.0, 275.0], "end": [250.0, 175.0] }
                            ],
                            "from": 400.0,
                            "to": 600.0
                        }
                    ]
                }
            },
            "elements": {
                "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "11": { "guid": "c-cp", "category": "component", "family": "fam-cp", "type": "ft-cp", "level": "lvl-1", "at": [0.0, 0.0] }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let fdef = ir["family_definitions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "CarvedPlinth")
            .unwrap();

        // Baked must keep the two materials separate
        let baked_arr = fdef["baked"]["A"]
            .as_array()
            .expect("multi-material baked payload must be an array of per-material entries");
        assert_eq!(baked_arr.len(), 2);
        assert_eq!(baked_arr[0]["material"], "Stone");
        assert_eq!(baked_arr[1]["material"], "Brass");

        let stone_vol = signed_mesh_volume(&baked_arr[0]["mesh"]);
        let brass_vol = signed_mesh_volume(&baked_arr[1]["mesh"]);
        let exp_stone = 840_000_000.0 - (800.0 / 3.0) * 140_000.0;
        let exp_brass = 100.0 * 100.0 * 200.0;
        assert!(
            (stone_vol - exp_stone).abs() / exp_stone < 1e-4,
            "stone_vol={stone_vol} exp={exp_stone}"
        );
        assert!(
            (brass_vol - exp_brass).abs() / exp_brass < 1e-4,
            "brass_vol={brass_vol} exp={exp_brass} (later solid must not be cut by earlier void)"
        );

        // Both baked meshes are closed
        let stone_raw = bimmux_geom::parse_inline_mesh(&baked_arr[0]["mesh"], 1.0).unwrap();
        let brass_raw = bimmux_geom::parse_inline_mesh(&baked_arr[1]["mesh"], 1.0).unwrap();
        assert!(bimmux_geom::mesh_is_closed(&stone_raw));
        assert!(bimmux_geom::mesh_is_closed(&brass_raw));

        // bimmux-geom parametric compilation produces the same two bodies with matching volumes and closed meshes
        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        let ctx = bimmux_geom::IrV03Context::from_doc(&ir, 1.0, &lvl_z);
        let inst = ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["kind"] == "family_instance")
            .unwrap();
        let parts = bimmux_geom::build_family_instance_v03_parts(inst, &ctx, 1.0, 0.0, [0.7, 0.7, 0.7, 1.0]);
        assert_eq!(parts.len(), 2);
        assert!(bimmux_geom::mesh_is_closed(&parts[0].0));
        assert!(bimmux_geom::mesh_is_closed(&parts[1].0));
        let v0 = bimmux_geom::mesh_signed_volume(&parts[0].0);
        let v1 = bimmux_geom::mesh_signed_volume(&parts[1].0);
        assert!((v0 - exp_stone).abs() / exp_stone < 1e-4, "v0={v0} exp={exp_stone}");
        assert!((v1 - exp_brass).abs() / exp_brass < 1e-4, "v1={v1} exp={exp_brass}");
    }

    #[test]
    fn arc123_unsupported_forms_and_plan_symbols_polyline_style_warnings() {
        let project = json!({
            "uid": 12302,
            "library": {
                "1": { "kind": "family", "name": "FamUnsupported", "guid": "fam-u" },
                "2": { "kind": "family-type", "name": "FamUnsupported: A", "guid": "ft-u" },
                "3": { "kind": "family", "name": "FamSymbols", "guid": "fam-s" },
                "4": { "kind": "family-type", "name": "FamSymbols: A", "guid": "ft-s" }
            },
            "families": {
                "FamUnsupported": {
                    "category": "generic",
                    "types": { "A": {} },
                    "forms": [
                        // 0: sweep
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "sketch": [{ "start": [0.0, 0.0], "end": [500.0, 0.0] }],
                            "sweep": { "profile": [{ "start": [0.0, 0.0], "end": [50.0, 0.0] }, { "start": [50.0, 0.0], "end": [50.0, 50.0] }, { "start": [50.0, 50.0], "end": [0.0, 0.0] }] }
                        },
                        // 1: swept_blend (sweep with end)
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "sketch": [{ "start": [0.0, 0.0], "end": [500.0, 0.0] }],
                            "sweep": {
                                "profile": [{ "start": [0.0, 0.0], "end": [50.0, 0.0] }, { "start": [50.0, 0.0], "end": [50.0, 50.0] }, { "start": [50.0, 50.0], "end": [0.0, 0.0] }],
                                "end": [{ "start": [0.0, 0.0], "end": [25.0, 0.0] }, { "start": [25.0, 0.0], "end": [25.0, 25.0] }, { "start": [25.0, 25.0], "end": [0.0, 0.0] }]
                            }
                        },
                        // 2: blend with non-zero twist
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "sketch": [
                                { "start": [0.0, 0.0], "end": [200.0, 0.0] },
                                { "start": [200.0, 0.0], "end": [200.0, 200.0] },
                                { "start": [200.0, 200.0], "end": [0.0, 200.0] },
                                { "start": [0.0, 200.0], "end": [0.0, 0.0] }
                            ],
                            "top": [
                                { "start": [20.0, 20.0], "end": [180.0, 20.0] },
                                { "start": [180.0, 20.0], "end": [180.0, 180.0] },
                                { "start": [180.0, 180.0], "end": [20.0, 180.0] },
                                { "start": [20.0, 180.0], "end": [20.0, 20.0] }
                            ],
                            "from": 0.0,
                            "to": 500.0,
                            "twist": 1
                        },
                        // 3: revolve
                        {
                            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                            "sketch": [
                                { "start": [100.0, 0.0], "end": [200.0, 0.0] },
                                { "start": [200.0, 0.0], "end": [200.0, 100.0] },
                                { "start": [200.0, 100.0], "end": [100.0, 100.0] },
                                { "start": [100.0, 100.0], "end": [100.0, 0.0] },
                                { "start": [0.0, 0.0], "end": [0.0, 200.0], "axis": true }
                            ],
                            "from": 0.0,
                            "to": 360.0
                        }
                    ]
                },
                "FamSymbols": {
                    "category": "door",
                    "types": { "A": {} },
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [900.0, 0.0] },
                            { "start": [900.0, 0.0], "end": [900.0, 50.0] },
                            { "start": [900.0, 50.0], "end": [0.0, 50.0] },
                            { "start": [0.0, 50.0], "end": [0.0, 0.0] }
                        ],
                        "from": 0.0,
                        "to": 2100.0
                    }],
                    "symbols": [
                        // 5-point closed polyline rectangle -> 4 line segments with style -> subcategory
                        { "line": [[0.0, 0.0], [900.0, 0.0], [900.0, 50.0], [0.0, 50.0], [0.0, 0.0]], "style": "Leaf Outline" },
                        // Legacy subcategory field still works
                        { "line": [[0.0, 0.0], [0.0, 900.0]], "subcategory": "Plan Swing" },
                        // Arc using style
                        { "arc": { "centre": [0.0, 0.0], "radius": 900.0, "from": 0.0, "to": 90.0 }, "style": "Swing Arc" },
                        // Unsupported symbols -> warnings
                        { "text": { "at": [100.0, 100.0], "height": 50.0, "value": "D1" } },
                        { "dot": { "centre": [50.0, 50.0], "radius": 10.0 } },
                        { "fill": { "rings": [[[0.0, 0.0], [50.0, 0.0], [50.0, 50.0], [0.0, 50.0]]] } }
                    ]
                }
            },
            "elements": {
                "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "11": { "guid": "c1", "category": "component", "family": "fam-u", "type": "ft-u", "level": "lvl-1", "at": [0.0, 0.0] },
                "12": { "guid": "c2", "category": "component", "family": "fam-s", "type": "ft-s", "level": "lvl-1", "at": [2000.0, 0.0] }
            }
        });

        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let warns: Vec<&Value> = ir["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["level"] == "warn")
            .collect();

        for kind in ["sweep", "swept_blend", "twist", "revolve"] {
            assert!(
                warns.iter().any(|w| {
                    let msg = w["message"].as_str().unwrap_or("");
                    let uk = w["metrics"]["unsupported_kind"].as_str().unwrap_or("");
                    msg.contains("FamUnsupported") && (uk == kind || msg.contains(kind))
                }),
                "missing warn for unsupported form kind '{}': {:?}",
                kind,
                warns
            );
        }

        // Unsupported plan symbols emit warnings naming family and symbol type
        for sym_kind in ["text", "dot", "fill"] {
            assert!(
                warns.iter().any(|w| {
                    let msg = w["message"].as_str().unwrap_or("");
                    let sk = w["metrics"]["symbol_kind"].as_str().unwrap_or("");
                    msg.contains("FamSymbols") && (sk == sym_kind || msg.contains(sym_kind))
                }),
                "missing warn for unsupported plan symbol '{}': {:?}",
                sym_kind,
                warns
            );
        }

        // Plan symbols: 4 segments from 5-pt polyline + 1 legacy 2-pt line + 1 arc = 6 total in BOTH parametric and evaluated symbols_2d
        let f_sym = ir["family_definitions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "FamSymbols")
            .unwrap();
        let top_syms = f_sym["symbols_2d"].as_array().unwrap();
        let param_syms = f_sym["parametric"]["symbols_2d"].as_array().unwrap();
        assert_eq!(top_syms.len(), 6, "top symbols_2d={:?}", top_syms);
        assert_eq!(param_syms.len(), 6, "param symbols_2d={:?}", param_syms);

        assert_eq!(
            top_syms.iter().filter(|s| s["subcategory"] == "Leaf Outline").count(),
            4
        );
        assert_eq!(
            param_syms.iter().filter(|s| s["subcategory"] == "Leaf Outline").count(),
            4
        );
        assert!(top_syms.iter().any(|s| s["type"] == "line" && s["subcategory"] == "Plan Swing"));
        assert!(top_syms.iter().any(|s| s["type"] == "arc" && s["subcategory"] == "Swing Arc"));
        assert!(param_syms.iter().any(|s| s["type"] == "arc" && s["subcategory"] == "Swing Arc"));
    }

    #[test]
    fn arc138_level_and_grid_default_keys_are_stable_across_rebuilds_and_never_collide() {
        let build = |prefix: &str| {
            json!({
                "uid": 13801,
                "elements": {
                    "1": { "guid": format!("{prefix}-l1"), "category": "level", "name": "Этаж 1", "elevation": 0.0 },
                    "2": { "guid": format!("{prefix}-l2"), "category": "level", "name": "Этаж 2", "elevation": 3300.0 },
                    "3": { "guid": format!("{prefix}-l3"), "category": "level", "name": "Level 1", "elevation": 6600.0 },
                    "4": { "guid": format!("{prefix}-l4"), "category": "level", "name": "Level_1", "elevation": 9900.0 },
                    "5": { "guid": format!("{prefix}-l5"), "category": "level", "name": "Level 1", "elevation": 13200.0 },
                    "6": { "guid": format!("{prefix}-l6"), "category": "level", "name": "Кровля", "elevation": 16500.0, "params": { "bimmux_sync_key": "custom/level/roof" } },
                    "10": { "guid": format!("{prefix}-g1"), "category": "grid", "name": "1", "start": [0.0, 0.0], "end": [0.0, 10000.0] },
                    "11": { "guid": format!("{prefix}-g2"), "category": "grid", "name": "1.1", "start": [3000.0, 0.0], "end": [3000.0, 10000.0] },
                    "12": { "guid": format!("{prefix}-g3"), "category": "grid", "name": "A", "start": [0.0, 0.0], "end": [10000.0, 0.0] },
                    "13": { "guid": format!("{prefix}-g4"), "category": "grid", "name": "А", "start": [0.0, 6000.0], "end": [10000.0, 6000.0] },
                    "14": { "guid": format!("{prefix}-g5"), "category": "grid", "name": "Б1-1", "start": [0.0, 9000.0], "end": [10000.0, 9000.0] },
                    "15": { "guid": format!("{prefix}-g6"), "category": "grid", "name": "Grid/1", "start": [6000.0, 0.0], "end": [6000.0, 10000.0] },
                    "16": { "guid": format!("{prefix}-g7"), "category": "grid", "name": "Grid:1", "start": [9000.0, 0.0], "end": [9000.0, 10000.0] },
                    "17": { "guid": format!("{prefix}-g8"), "category": "grid", "name": "1", "start": [12000.0, 0.0], "end": [12000.0, 10000.0] }
                }
            })
        };

        let mut ir_a = convert_bimc_project(&build("build-a-guid"), None, None, "internal", None, false).unwrap();
        let mut ir_b = convert_bimc_project(&build("build-b-guid"), None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir_a).unwrap();
        validate_and_enrich_ir(&mut ir_b).unwrap();

        let keys_of = |doc: &Value| -> Vec<(String, String, String)> {
            doc["elements"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| {
                    (
                        e["extensions"]["bimcraft_id"].as_str().unwrap().to_string(),
                        e["kind"].as_str().unwrap().to_string(),
                        e["sync_key"].as_str().unwrap().to_string(),
                    )
                })
                .collect()
        };

        let ka = keys_of(&ir_a);
        let kb = keys_of(&ir_b);
        assert_eq!(ka.len(), 14);
        assert_eq!(ka, kb, "all 14 level/grid keys must match across rebuilds with new GUIDs");

        // All keys must be strictly unique (no collisions across Cyrillic/Latin, space/underscore, slash/colon, or duplicate names).
        let unique: HashSet<&str> = ka.iter().map(|(_, _, k)| k.as_str()).collect();
        assert_eq!(unique.len(), ka.len(), "duplicate keys found: {:?}", ka);

        // Explicit bimmux_sync_key still wins.
        let roof = ka.iter().find(|(id, _, _)| id == "6").unwrap();
        assert_eq!(roof.2, "custom/level/roof");

        // Pure ASCII safe names stay clean and readable; Cyrillic gets transliterated + hash.
        let g_lat_a = ka.iter().find(|(id, _, _)| id == "12").unwrap();
        let g_cyr_a = ka.iter().find(|(id, _, _)| id == "13").unwrap();
        assert_eq!(g_lat_a.2, "bimcraft/grid/A");
        assert!(g_cyr_a.2.starts_with("bimcraft/grid/A_"), "cyrillic grid key={}", g_cyr_a.2);
        assert_ne!(g_lat_a.2, g_cyr_a.2);

        let l_cyr = ka.iter().find(|(id, _, _)| id == "1").unwrap();
        assert!(l_cyr.2.starts_with("bimcraft/level/Etazh_1_"), "cyrillic level key={}", l_cyr.2);
    }

    #[test]
    fn arc129_plain_wall_location_lines_shift_to_middle_for_all_modes_flips_arcs_and_openings() {
        // Asymmetric 300mm wall: 80mm exterior finish + 200mm structure (core [80, 280]) + 20mm interior finish
        let project = json!({
            "uid": 12901,
            "library": {
                "1": { "kind": "type:wall", "name": "Comp300", "guid": "wt-300" },
                "2": { "kind": "family", "name": "SwingDoor", "guid": "f-door" },
                "3": { "kind": "family-type", "name": "SwingDoor: 900x2100", "guid": "ft-door" }
            },
            "types": {
                "wall": {
                    "Comp300": {
                        "thickness": 300.0,
                        "layers": [
                            { "function": "finish", "thickness": 80.0 },
                            { "function": "structure", "thickness": 200.0 },
                            { "function": "finish", "thickness": 20.0 }
                        ]
                    }
                }
            },
            "families": {
                "SwingDoor": {
                    "category": "door",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 900.0 },
                        { "name": "Height", "kind": "length", "value": 2100.0 }
                    ],
                    "types": { "900x2100": { "Width": 900.0, "Height": 2100.0 } },
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [-450.0, -25.0], "end": [450.0, -25.0] },
                            { "start": [450.0, -25.0], "end": [450.0, 25.0] },
                            { "start": [450.0, 25.0], "end": [-450.0, 25.0] },
                            { "start": [-450.0, 25.0], "end": [-450.0, -25.0] }
                        ],
                        "from": 0.0,
                        "to": 2100.0
                    }]
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                // Straight walls along X from 0 to 5000 (exterior is +Y)
                "10": { "guid": "w-centre", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "centre" },
                "11": { "guid": "w-ext-fin", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "exterior-finish" },
                "12": { "guid": "w-int-fin", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "interior-finish" },
                "13": { "guid": "w-ext-core", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "exterior-core" },
                "14": { "guid": "w-int-core", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "interior-core" },
                "15": { "guid": "w-core-ctr", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "core-centre" },
                // Flipped wall (start/end reversed, exterior is now -Y, so exterior-finish shifts middle to +150)
                "16": { "guid": "w-ext-flip", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [5000.0, 0.0], "end": [0.0, 0.0], "height": 3000.0, "location": "exterior-finish" },
                // Doors in exterior-finish and interior-finish walls
                "20": { "guid": "d-ext", "category": "door", "family": "f-door", "type": "ft-door", "host": "w-ext-fin", "offset": 2000.0, "sill": 0.0 },
                "21": { "guid": "d-int", "category": "door", "family": "f-door", "type": "ft-door", "host": "w-int-fin", "offset": 3000.0, "sill": 0.0 },
                // Curved wall: 90 deg CCW arc from [0, 0] to [4000, 0] -> center [2000, 2000], r_loc = 2000*sqrt(2) ~= 2828.427
                // exterior-finish (shift=-150): r_mid = r_loc + 150 ~= 2978.427; mid point at [2000, 2000 - r_mid] = [2000, -978.427]
                "30": { "guid": "w-arc-ext", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [4000.0, 0.0], "arc": 90.0, "height": 3000.0, "location": "exterior-finish" },
                // Door at 25% of location-line arc length (r_loc * pi / 8)
                "31": { "guid": "d-arc-ext", "category": "door", "family": "f-door", "type": "ft-door", "host": "w-arc-ext", "offset": 1110.7207345395915, "sill": 0.0 },
                // Flipped curved wall: start/end swapped, arc=-90 -> center STILL [2000, 2000], exterior points away from center -> r_mid = r_loc - 150
                "32": { "guid": "w-arc-flip", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [4000.0, 0.0], "end": [0.0, 0.0], "arc": -90.0, "height": 3000.0, "location": "exterior-finish" }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        // No BIMCRAFT_WALL_LOCATION_LINE warning when every wall is resolvable!
        let loc_warns: Vec<&Value> = ir
            .get("diagnostics")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|d| d["code"] == "BIMCRAFT_WALL_LOCATION_LINE")
            .collect();
        assert!(loc_warns.is_empty(), "unexpected location-line warnings: {:?}", loc_warns);

        let els = ir["elements"].as_array().unwrap();
        let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

        for (id, expected_y) in [
            ("10", 0.0),
            ("11", -150.0),
            ("12", 150.0),
            ("13", -70.0),
            ("14", 130.0),
            ("15", 30.0),
            ("16", 150.0),
        ] {
            let w = by_id(id);
            let sy = w["curve"]["start"][1].as_f64().unwrap();
            let ey = w["curve"]["end"][1].as_f64().unwrap();
            assert!((sy - expected_y).abs() < 1e-4 && (ey - expected_y).abs() < 1e-4, "wall {id}: y=({sy}, {ey}) expected {expected_y}");
        }

        // Doors stay on their shifted wall middle lines
        let d_ext = by_id("20");
        assert!((d_ext["location"][0].as_f64().unwrap() - 2000.0).abs() < 1e-4);
        assert!((d_ext["location"][1].as_f64().unwrap() - (-150.0)).abs() < 1e-4);
        let d_int = by_id("21");
        assert!((d_int["location"][0].as_f64().unwrap() - 3000.0).abs() < 1e-4);
        assert!((d_int["location"][1].as_f64().unwrap() - 150.0).abs() < 1e-4);

        // Arc wall exterior-finish: r_loc = 2000*sqrt(2), r_mid = r_loc + 150
        let r_loc = 2000.0 * std::f64::consts::SQRT_2;
        let r_mid_ext = r_loc + 150.0;
        let w_arc = by_id("30");
        assert_eq!(w_arc["curve"]["type"], "arc");
        let mid_arc = w_arc["curve"]["mid"].as_array().unwrap();
        assert!((mid_arc[0].as_f64().unwrap() - 2000.0).abs() < 0.05);
        assert!((mid_arc[1].as_f64().unwrap() - (2000.0 - r_mid_ext)).abs() < 0.05, "mid={:?}", mid_arc);

        // Door at 25% of location-line arc stays at angle -135 + 22.5 = -112.5 deg on radius r_mid_ext!
        let ang = (-112.5_f64).to_radians();
        let exp_dx = 2000.0 + r_mid_ext * ang.cos();
        let exp_dy = 2000.0 + r_mid_ext * ang.sin();
        let d_arc = by_id("31");
        assert!((d_arc["location"][0].as_f64().unwrap() - exp_dx).abs() < 0.1, "d_arc={:?} exp=({exp_dx}, {exp_dy})", d_arc["location"]);
        assert!((d_arc["location"][1].as_f64().unwrap() - exp_dy).abs() < 0.1, "d_arc={:?} exp=({exp_dx}, {exp_dy})", d_arc["location"]);

        // Flipped arc wall exterior-finish: r_mid = r_loc - 150
        let r_mid_flip = r_loc - 150.0;
        let w_arc_flip = by_id("32");
        let mid_flip = w_arc_flip["curve"]["mid"].as_array().unwrap();
        assert!((mid_flip[0].as_f64().unwrap() - 2000.0).abs() < 0.05);
        assert!((mid_flip[1].as_f64().unwrap() - (2000.0 - r_mid_flip)).abs() < 0.05, "mid_flip={:?}", mid_flip);

        // Unresolvable cases (unknown location, unknown wall type, slanted non-centre wall) still warn
        let bad_proj = json!({
            "uid": 12902,
            "types": { "wall": { "W200": { "thickness": 200.0 } } },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "w-bad-loc", "category": "wall", "type": "W200", "level": "lvl-1", "start": [0.0, 0.0], "end": [3000.0, 0.0], "location": "custom-line" },
                "3": { "guid": "w-no-type", "category": "wall", "type": "MissingType", "level": "lvl-1", "start": [0.0, 1000.0], "end": [3000.0, 1000.0], "location": "exterior-finish" },
                "4": { "guid": "w-slanted", "category": "wall", "type": "W200", "level": "lvl-1", "start": [0.0, 2000.0], "end": [3000.0, 2000.0], "location": "exterior-finish", "slant": 10.0 }
            }
        });
        let bad_ir = convert_bimc_project(&bad_proj, None, None, "internal", None, false).unwrap();
        let w_diag = bad_ir["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["code"] == "BIMCRAFT_WALL_LOCATION_LINE")
            .expect("expected BIMCRAFT_WALL_LOCATION_LINE warning for unresolvable walls");
        assert_eq!(w_diag["metrics"]["bimcraft_ids"], json!(["2", "3", "4"]));
    }

    #[test]
    fn arc135_empty_form_window_and_door_families_emit_opening_without_family_definition() {
        let project = json!({
            "uid": 13501,
            "library": {
                "1": { "kind": "type:wall", "name": "Wall200", "guid": "wt-200" },
                "2": { "kind": "family", "name": "PlainHoleWin", "guid": "f-hole-w" },
                "3": { "kind": "family-type", "name": "PlainHoleWin: 1400x2400", "guid": "ft-hole-w" },
                "4": { "kind": "family", "name": "PlainHoleDoor", "guid": "f-hole-d" },
                "5": { "kind": "family-type", "name": "PlainHoleDoor: 1000x2100", "guid": "ft-hole-d" },
                "6": { "kind": "family", "name": "SolidWindow", "guid": "f-solid-w" },
                "7": { "kind": "family-type", "name": "SolidWindow: 1200x1500", "guid": "ft-solid-w" }
            },
            "types": {
                "wall": {
                    "Wall200": { "thickness": 200.0 }
                }
            },
            "families": {
                "PlainHoleWin": {
                    "category": "window",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": null },
                        { "name": "Height", "kind": "length", "value": null }
                    ],
                    "types": {
                        "1400x2400": { "Width": 1400.0, "Height": 2400.0 }
                    },
                    "forms": []
                },
                "PlainHoleDoor": {
                    "category": "door",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 1000.0 },
                        { "name": "Height", "kind": "length", "value": 2100.0 }
                    ],
                    "types": {
                        "1000x2100": {}
                    },
                    "forms": []
                },
                "SolidWindow": {
                    "category": "window",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 1200.0 },
                        { "name": "Height", "kind": "length", "value": 1500.0 }
                    ],
                    "types": { "1200x1500": { "Width": 1200.0, "Height": 1500.0 } },
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [-600.0, -30.0], "end": [600.0, -30.0] },
                            { "start": [600.0, -30.0], "end": [600.0, 30.0] },
                            { "start": [600.0, 30.0], "end": [-600.0, 30.0] },
                            { "start": [-600.0, 30.0], "end": [-600.0, -30.0] }
                        ],
                        "from": 0.0,
                        "to": 1500.0
                    }]
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 500.0 },
                // Wall drawn along exterior-finish at Y=0 -> middle plane at Y=-100
                "10": {
                    "guid": "w-ext",
                    "category": "wall",
                    "type": "wt-200",
                    "level": "lvl-1",
                    "start": [0.0, 0.0],
                    "end": [6000.0, 0.0],
                    "height": 3500.0,
                    "base_offset": 100.0,
                    "location": "exterior-finish",
                    "params": { "bimmux_sync_key": "wall/front" }
                },
                // Wall drawn along interior-finish at Y=4000 -> middle plane at Y=4100
                "11": {
                    "guid": "w-int",
                    "category": "wall",
                    "type": "wt-200",
                    "level": "lvl-1",
                    "start": [0.0, 4000.0],
                    "end": [6000.0, 4000.0],
                    "height": 3500.0,
                    "location": "interior-finish",
                    "params": { "bimmux_sync_key": "wall/back" }
                },
                // Empty-form window -> opening with explicit sync_key in exterior-finish wall
                "20": {
                    "guid": "op-win",
                    "category": "window",
                    "family": "f-hole-w",
                    "type": "ft-hole-w",
                    "host": "w-ext",
                    "offset": 2000.0,
                    "sill": 300.0,
                    "params": { "bimmux_sync_key": "opening/front_01" }
                },
                // Empty-form door -> opening in interior-finish wall
                "21": {
                    "guid": "op-door",
                    "category": "door",
                    "family": "f-hole-d",
                    "type": "ft-hole-d",
                    "host": "w-int",
                    "offset": 3000.0,
                    "sill": 0.0
                },
                // Normal window with forms -> stays family_instance and emits family_definition
                "22": {
                    "guid": "win-solid",
                    "category": "window",
                    "family": "f-solid-w",
                    "type": "ft-solid-w",
                    "host": "w-ext",
                    "offset": 4500.0,
                    "sill": 900.0
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        // Empty opening families must NOT be emitted in family_definitions[]
        let fdefs = ir["family_definitions"].as_array().unwrap();
        assert_eq!(fdefs.len(), 1, "only SolidWindow should be emitted: {:?}", fdefs);
        assert_eq!(fdefs[0]["name"], "SolidWindow");

        let els = ir["elements"].as_array().unwrap();
        let op1 = els.iter().find(|e| e["sync_key"] == "opening/front_01").expect("explicit sync_key preserved");
        assert_eq!(op1["kind"], "opening");
        assert_eq!(op1["host_sync_key"], "wall/front");
        let bnd1 = op1["boundary"].as_array().unwrap();
        assert_eq!(bnd1.len(), 4);
        // Wall middle is at Y = -100, offset = 2000, width = 1400 -> X in [1300, 2700]
        // Z = lvl_elev(500) + base_offset(100) + sill(300) = 900 .. 900 + 2400 = 3300
        assert_eq!(bnd1[0], json!({ "type": "line", "start": [1300.0, -100.0, 900.0], "end": [2700.0, -100.0, 900.0] }));
        assert_eq!(bnd1[1], json!({ "type": "line", "start": [2700.0, -100.0, 900.0], "end": [2700.0, -100.0, 3300.0] }));
        assert_eq!(bnd1[2], json!({ "type": "line", "start": [2700.0, -100.0, 3300.0], "end": [1300.0, -100.0, 3300.0] }));
        assert_eq!(bnd1[3], json!({ "type": "line", "start": [1300.0, -100.0, 3300.0], "end": [1300.0, -100.0, 900.0] }));

        // Door opening in interior-finish wall: middle Y = 4100, X in [2500, 3500], Z in [500, 2600]
        let op2 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "21").unwrap();
        assert_eq!(op2["kind"], "opening");
        assert_eq!(op2["host_sync_key"], "wall/back");
        let bnd2 = op2["boundary"].as_array().unwrap();
        assert_eq!(bnd2.len(), 4);
        assert_eq!(bnd2[0]["start"], json!([2500.0, 4100.0, 500.0]));
        assert_eq!(bnd2[1]["end"], json!([3500.0, 4100.0, 2600.0]));

        // Solid window stays family_instance
        let solid = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "22").unwrap();
        assert_eq!(solid["kind"], "family_instance");
    }

    #[test]
    fn arc136_room_boundary_is_curve_loop_with_lines_and_arcs() {
        let project = json!({
            "uid": 13601,
            "room_area": "centerline",
            "types": {
                "wall": { "W200": { "thickness": 200.0 } }
            },
            "library": {
                "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                // Straight 4m x 3m room
                "10": { "guid": "w1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [4000.0, 0.0] },
                "11": { "guid": "w2", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [4000.0, 0.0], "end": [4000.0, 3000.0] },
                "12": { "guid": "w3", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [4000.0, 3000.0], "end": [0.0, 3000.0] },
                "13": { "guid": "w4", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 3000.0], "end": [0.0, 0.0] },
                "14": { "guid": "rm-rect", "category": "room", "level": "lvl-1", "point": [2000.0, 1500.0], "name": "RectRoom", "number": "101" },
                // Bay room with one -90 deg curved wall on top
                "20": { "guid": "bw1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [10000.0, 0.0], "end": [14000.0, 0.0] },
                "21": { "guid": "bw2", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [14000.0, 0.0], "end": [14000.0, 4000.0] },
                "22": { "guid": "bw3", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [10000.0, 4000.0], "end": [14000.0, 4000.0], "arc": -90.0 },
                "23": { "guid": "bw4", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [10000.0, 4000.0], "end": [10000.0, 0.0] },
                "24": { "guid": "rm-bay", "category": "room", "level": "lvl-1", "point": [12000.0, 2000.0], "name": "BayRoom", "number": "102" }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let els = ir["elements"].as_array().unwrap();

        let assert_closed_curve_loop = |bnd: &[Value]| {
            assert!(!bnd.is_empty());
            for (i, seg) in bnd.iter().enumerate() {
                let kind = seg["type"].as_str().expect("curve segment must have type");
                assert!(kind == "line" || kind == "arc", "unexpected curve type: {kind}");
                assert_eq!(seg["start"].as_array().unwrap().len(), 3);
                assert_eq!(seg["end"].as_array().unwrap().len(), 3);
                if kind == "arc" {
                    assert_eq!(seg["mid"].as_array().unwrap().len(), 3);
                }
                let next = &bnd[(i + 1) % bnd.len()];
                let e = seg["end"].as_array().unwrap();
                let s = next["start"].as_array().unwrap();
                let gap = (0..3)
                    .map(|k| (e[k].as_f64().unwrap() - s[k].as_f64().unwrap()).powi(2))
                    .sum::<f64>()
                    .sqrt();
                assert!(gap < 1e-3, "open gap {gap} between segments {i} and {}", (i + 1) % bnd.len());
            }
        };

        let rect = els.iter().find(|e| e["kind"] == "room" && e["name"] == "RectRoom").unwrap();
        let rect_bnd = rect["boundary"].as_array().unwrap();
        assert_eq!(rect_bnd.len(), 4, "rect_bnd={:?}", rect_bnd);
        assert!(rect_bnd.iter().all(|s| s["type"] == "line"));
        assert_closed_curve_loop(rect_bnd);

        let bay = els.iter().find(|e| e["kind"] == "room" && e["name"] == "BayRoom").unwrap();
        let bay_bnd = bay["boundary"].as_array().unwrap();
        assert_closed_curve_loop(bay_bnd);
        let arc_count = bay_bnd.iter().filter(|s| s["type"] == "arc").count();
        let line_count = bay_bnd.iter().filter(|s| s["type"] == "line").count();
        assert_eq!(arc_count, 1, "expected 1 arc segment in bay room boundary: {:?}", bay_bnd);
        assert_eq!(line_count, 3, "expected 3 line segments in bay room boundary: {:?}", bay_bnd);
    }

    #[test]
    fn arc147_join_ends_emitted_only_for_joinable_plain_walls() {
        let project = json!({
            "uid": 14701,
            "library": {
                "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" }
            },
            "types": {
                "wall": { "W200": { "thickness": 200.0 } }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "w-default", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [4000.0, 0.0], "height": 3000.0 },
                "3": { "guid": "w-nojoin", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [4000.0, 0.0], "end": [4000.0, 3000.0], "height": 3000.0, "join": false },
                "4": { "guid": "w-panel", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 3000.0], "end": [1000.0, 3000.0], "height": 3000.0, "panel_of": { "wall": "cw-1", "cell": [0, 0] } }
            }
        });

        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let els = ir["elements"].as_array().unwrap();
        let by_id = |id: &str| {
            els.iter()
                .find(|e| e["extensions"]["bimcraft_id"] == id)
                .unwrap()
        };
        assert_eq!(by_id("2").get("join_ends").and_then(Value::as_bool), Some(true));
        assert!(by_id("3").get("join_ends").is_none());
        assert!(by_id("4").get("join_ends").is_none());
    }

    #[test]
    fn arc152_unenclosed_room_diagnostic_and_area_scheme_roundtrip() {
        let project = json!({
            "uid": 15201,
            "library": {
                "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" }
            },
            "types": {
                "wall": { "W200": { "thickness": 200.0 } }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                // Three walls + one non-room-bounding storefront leaves Room 101 unenclosed
                "2": { "guid": "w-1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0 },
                "3": { "guid": "w-2", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [5000.0, 0.0], "end": [5000.0, 4000.0], "height": 3000.0 },
                "4": { "guid": "w-3", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [5000.0, 4000.0], "end": [0.0, 4000.0], "height": 3000.0 },
                "5": { "guid": "w-4", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 4000.0], "end": [0.0, 0.0], "height": 3000.0, "room_bounding": false },
                "6": { "guid": "rm-open", "category": "room", "level": "lvl-1", "point": [2500.0, 2000.0], "name": "Open Hall", "number": "101" },
                // Explicit area polygon with scheme and hole
                "7": {
                    "guid": "ar-1",
                    "category": "area",
                    "level": "lvl-1",
                    "name": "Gross Zone",
                    "number": "A1",
                    "area_scheme": "Gross Building",
                    "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 5000.0], [0.0, 5000.0]],
                    "openings": [[[1000.0, 1000.0], [2000.0, 1000.0], [2000.0, 2000.0], [1000.0, 2000.0]]]
                }
            }
        });

        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let diags = ir["diagnostics"].as_array().expect("diagnostics array");
        let unenclosed = diags
            .iter()
            .find(|d| d["code"] == "BIMCRAFT_ROOMS_UNENCLOSED")
            .expect("BIMCRAFT_ROOMS_UNENCLOSED warning");
        assert_eq!(unenclosed["metrics"]["unenclosed_rooms"], 1);

        let els = ir["elements"].as_array().unwrap();
        let area = els
            .iter()
            .find(|e| e["kind"] == "area" && e["name"] == "Gross Zone")
            .expect("area element");
        assert_eq!(area["area_scheme"], "Gross Building");
        assert_eq!(area["parameters"]["AreaScheme"], "Gross Building");
        // 50 m2 outer - 1 m2 opening = 49 m2
        assert!((area["area_m2"].as_f64().unwrap() - 49.0).abs() < 0.01);
        assert_eq!(area["boundary"].as_array().unwrap().len(), 4);
        assert_eq!(area["openings"].as_array().unwrap().len(), 1);

        // BIMCraft has no area element: neither the IR area nor one left in the base project is written.
        let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(project), None).unwrap();
        assert!(res.written >= 2);
        assert_eq!(res.skipped, 1);
        let elems = res.project["elements"].as_object().unwrap();
        assert!(elems.values().all(|e| e["category"] != "area"));
        let dropped = res
            .diagnostics
            .iter()
            .find(|d| d["code"] == "BIMCRAFT_WRITE_ELEMENTS_DROPPED")
            .expect("area reported");
        assert!(dropped["message"].as_str().unwrap().contains("BIMCraft has no area element"));
        assert!(res.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_BASE_AREAS_REMOVED"));
    }

    #[test]
    fn arc212_base_merge_never_repeats_a_guid() {
        let taken = deterministic_guid("wall", "wall/W1");
        let base = json!({
            "uid": 21201,
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                // Same GUID as the one generated for wall/W1, but its sync_key was changed.
                "2": { "guid": taken, "category": "wall", "level": "lvl-1", "start": [0.0, 0.0], "end": [1000.0, 0.0],
                       "height": 3000.0, "params": { "bimmux_sync_key": "wall/renamed" } }
            }
        });
        let wall = |sk: &str, y: f64, ext: Value| json!({
            "sync_key": sk, "kind": "wall", "level": "L1", "height": 3000.0, "extensions": ext,
            "curve": { "type": "line", "start": [0.0, y, 0.0], "end": [4000.0, y, 0.0] }
        });
        let ir = json!({
            "schema_version": "0.3", "units": "mm", "source": { "id": "t" },
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
                wall("wall/W1", 0.0, json!({})),
                // Copies of one BIMCraft element carry its GUID twice.
                wall("wall/W2", 1000.0, json!({ "bimcraft_guid": "src-guid" })),
                wall("wall/W3", 2000.0, json!({ "bimcraft_guid": "src-guid" })),
                { "sync_key": "site/PL", "kind": "property_line", "level": "L1",
                  "boundary": [[0.0, 0.0, 0.0], [9000.0, 0.0, 0.0], [9000.0, 9000.0, 0.0]] }
            ]
        });
        let guids = |p: &Value| -> Vec<String> {
            let elems = p["elements"].as_object().unwrap();
            elems.values().map(|e| e["guid"].as_str().unwrap().to_string()).collect()
        };

        let (first, _, _) = convert_ir_to_bimc_project(&ir, Some(base), None).unwrap();
        let mut unique: HashSet<String> = guids(&first).into_iter().collect();
        assert_eq!(unique.len(), 6);
        assert!(unique.contains("src-guid"));

        // A second write onto its own result updates every element, also the one without params.
        let (second, _, updated) = convert_ir_to_bimc_project(&ir, Some(first), None).unwrap();
        assert_eq!(updated, 5);
        assert_eq!(guids(&second).len(), 6);
        unique.extend(guids(&second));
        assert_eq!(unique.len(), 6);
    }

    #[test]
    fn arc212_non_model_tags_of_bimcraft_are_not_reported_as_unsupported_3d() {
        let tags = [
            "line", "region", "planview", "detail", "image", "table", "detailgroup", "repeatingdetail",
            "northarrow", "dimension3d", "rebardetail", "panelschedule", "text", "detail_line",
        ];
        let mut elements = Map::new();
        for (i, tag) in tags.iter().enumerate() {
            elements.insert(i.to_string(), json!({ "guid": format!("g-{i}"), "category": tag }));
        }
        let project = json!({ "uid": 21202, "elements": elements });
        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let diags = ir["diagnostics"].as_array().unwrap();
        assert!(!diags.iter().any(|d| d["message"].as_str().unwrap_or("").contains("unsupported 3D")));
        let skipped = diags.iter().find(|d| d["code"] == "BIMCRAFT_SKIPPED_NON_MODEL").unwrap();
        assert_eq!(skipped["metrics"]["skipped"], tags.len());
    }

    #[test]
    fn arc153_floor_structural_flag_propagates_and_prevents_gfa_double_count() {
        let project = json!({
            "uid": 15301,
            "library": {
                "1": { "kind": "type:floor", "name": "Concrete Slab 200", "guid": "ft-slab" },
                "2": { "kind": "type:floor", "name": "Floor Layer 50", "guid": "ft-finish" }
            },
            "types": {
                "floor": {
                    "Concrete Slab 200": { "thickness": 200.0 },
                    "Floor Layer 50": { "thickness": 50.0 }
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": {
                    "guid": "fl-struct",
                    "category": "floor",
                    "type": "ft-slab",
                    "level": "lvl-1",
                    "offset": -50.0,
                    "structural": true,
                    "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]]
                },
                "3": {
                    "guid": "fl-finish",
                    "category": "floor",
                    "type": "ft-finish",
                    "level": "lvl-1",
                    "offset": 0.0,
                    "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]]
                }
            }
        });

        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let els = ir["elements"].as_array().unwrap();
        let fl_struct = els
            .iter()
            .find(|e| e["extensions"]["bimcraft_id"] == "2")
            .unwrap();
        let fl_finish = els
            .iter()
            .find(|e| e["extensions"]["bimcraft_id"] == "3")
            .unwrap();
        assert_eq!(fl_struct["structural"], json!(true));
        assert_eq!(fl_finish["structural"], json!(false));

        // Verify metrics engine GFA anti-double-count uses the propagated structural flags -> 80 m2, not 160 m2
        let rules = bimmux_workspace::config::default_international_classify_rules();
        let dash = bimmux_workspace::config::DashboardConfig::default();
        let report = bimmux_workspace::metrics::compute_metrics_report(
            &ir,
            "iso-9836",
            &rules,
            &dash,
            3000.0,
            &std::collections::HashSet::new(),
            None,
            false,
            true,
            None,
        )
        .unwrap();
        let gfa = report.metrics.iter().find(|m| m.id == "gfa").unwrap();
        assert!(
            (gfa.value.unwrap() - 80.0).abs() < 0.05,
            "expected GFA=80 m2 without finish double-count, got {:?}",
            gfa.value
        );

        // Roundtrip IR -> BIMCraft preserves structural: true and omits false
        let (rt_bimc, _, _) = convert_ir_to_bimc_project(&ir, None, None).unwrap();
        let rt_floors: Vec<&Value> = rt_bimc["elements"]
            .as_object()
            .unwrap()
            .values()
            .filter(|e| e["category"] == "floor")
            .collect();
        assert_eq!(rt_floors.len(), 2);
        assert_eq!(
            rt_floors
                .iter()
                .filter(|f| f.get("structural").and_then(Value::as_bool) == Some(true))
                .count(),
            1
        );
    }

    #[test]
    fn arc161_stair_offset_sign_waist_risers_hosted_railing_and_roundtrip() {
        let project = json!({
            "uid": 16101,
            "library": {
                "1": { "kind": "type:stair", "name": "Flight", "guid": "st-type-1" }
            },
            "types": {
                "stair": {
                    "Flight": { "waist": 180.0 }
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3600.0 },
                // BIMCraft base_offset = -1650 -> 1650 mm ABOVE L1 (IR base_offset = +1650, z_base = 1650)
                "3": {
                    "guid": "st-up",
                    "category": "stair",
                    "type": "st-type-1",
                    "level": "lvl-1",
                    "height": 1650.0,
                    "base_offset": -1650.0,
                    "riser": 150.0,
                    "tread": 300.0,
                    "width": 1150.0,
                    "start": [0.0, 2000.0],
                    "angle": 0.0
                },
                // BIMCraft base_offset = 600 -> 600 mm BELOW L2 (IR base_offset = -600, z_base = 3000)
                "4": {
                    "guid": "st-down",
                    "category": "stair",
                    "type": "st-type-1",
                    "level": "lvl-2",
                    "height": 1800.0,
                    "base_offset": 600.0,
                    "riser": 150.0,
                    "tread": 300.0,
                    "width": 1150.0,
                    "start": [0.0, 4000.0],
                    "angle": 0.0
                },
                // Stair spanning L1..L2 with BIMCraft base_offset=300 (down 300 -> -300) and top_offset=300 (down 300 -> 3300) => rise = 3600
                "5": {
                    "guid": "st-top",
                    "category": "stair",
                    "type": "st-type-1",
                    "level": "lvl-1",
                    "top_level": "lvl-2",
                    "base_offset": 300.0,
                    "top_offset": 300.0,
                    "riser": 150.0,
                    "tread": 300.0,
                    "width": 1150.0,
                    "start": [0.0, 6000.0],
                    "angle": 0.0
                },
                // Railing hosted on st-up (must start at Z=1650 and climb to Z=3300)
                "6": {
                    "guid": "rl-hosted",
                    "category": "railing",
                    "level": "lvl-1",
                    "host": "st-up",
                    "side": "left",
                    "height": 1000.0
                },
                // Freestanding railing with BIMCraft base_offset=+500 (positive = UP, must NOT be inverted or double-added)
                "7": {
                    "guid": "rl-free",
                    "category": "railing",
                    "level": "lvl-1",
                    "path": [[0.0, 8000.0], [3000.0, 8000.0]],
                    "base_offset": 500.0,
                    "height": 1000.0
                },
                // Ramp with positive base_offset (keeps positive = UP convention)
                "8": {
                    "guid": "rmp-1",
                    "category": "ramp",
                    "level": "lvl-1",
                    "base_offset": 250.0,
                    "height": 600.0,
                    "width": 1200.0,
                    "start": [0.0, 10000.0],
                    "angle": 0.0
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let els = ir["elements"].as_array().unwrap();

        let st_up = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
        assert!((st_up["base_offset"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
        assert!((st_up["runs"][0]["base_elevation"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
        assert!((st_up["height"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
        assert_eq!(st_up["riser_count"].as_u64(), Some(11));
        assert!((st_up["waist_thickness"].as_f64().unwrap() - 180.0).abs() < 1e-6);
        assert!((st_up["length"].as_f64().unwrap() - 3000.0).abs() < 1e-6);

        let st_down = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
        assert!((st_down["base_offset"].as_f64().unwrap() - (-600.0)).abs() < 1e-6);
        assert!((st_down["runs"][0]["base_elevation"].as_f64().unwrap() - 3000.0).abs() < 1e-6);
        assert_eq!(st_down["riser_count"].as_u64(), Some(12));
        assert!((st_down["length"].as_f64().unwrap() - 3300.0).abs() < 1e-6);

        let st_top = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "5").unwrap();
        assert!((st_top["base_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
        assert!((st_top["top_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
        assert!((st_top["height"].as_f64().unwrap() - 3600.0).abs() < 1e-6);

        let rl_hosted = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "6").unwrap();
        // Hosted stair railing follows the nosing line: starts at base_z + riser = 1650 + 150 = 1800, climbs to 3300
        assert!((rl_hosted["path"][0]["start"][2].as_f64().unwrap() - 1800.0).abs() < 1e-6);
        assert!((rl_hosted["path"][0]["end"][2].as_f64().unwrap() - 3300.0).abs() < 1e-6);

        let rl_free = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "7").unwrap();
        assert!((rl_free["base_offset"].as_f64().unwrap() - 500.0).abs() < 1e-6);
        // Path stays on level datum (0.0) so base_offset (+500) is not double-applied in geom/Revit
        assert!((rl_free["path"][0]["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-6);

        let rmp = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "8").unwrap();
        assert!((rmp["base_offset"].as_f64().unwrap() - 250.0).abs() < 1e-6);
        assert!((rmp["start"][2].as_f64().unwrap() - 250.0).abs() < 1e-6);

        // Round-trip IR -> .bimc -> IR must restore BIMCraft downward stair offsets and preserve railing/ramp sign
        let (bimc_rt, _, _) = convert_ir_to_bimc_project(&ir, None, Some("arc161")).unwrap();
        let rt_els = bimc_rt["elements"].as_object().unwrap();
        let find_rt = |sk: &str| {
            rt_els
                .values()
                .find(|v| v["params"]["bimmux_sync_key"].as_str() == Some(sk))
                .expect("roundtrip element")
        };
        let rt_st_up = find_rt(st_up["sync_key"].as_str().unwrap());
        assert!((rt_st_up["base_offset"].as_f64().unwrap() - (-1650.0)).abs() < 1e-6);
        let rt_st_down = find_rt(st_down["sync_key"].as_str().unwrap());
        assert!((rt_st_down["base_offset"].as_f64().unwrap() - 600.0).abs() < 1e-6);
        let rt_st_top = find_rt(st_top["sync_key"].as_str().unwrap());
        assert!((rt_st_top["base_offset"].as_f64().unwrap() - 300.0).abs() < 1e-6);
        assert!((rt_st_top["top_offset"].as_f64().unwrap() - 300.0).abs() < 1e-6);
        let rt_rl_free = find_rt(rl_free["sync_key"].as_str().unwrap());
        assert!((rt_rl_free["base_offset"].as_f64().unwrap() - 500.0).abs() < 1e-6);
        let rt_rmp = find_rt(rmp["sync_key"].as_str().unwrap());
        assert!((rt_rmp["base_offset"].as_f64().unwrap() - 250.0).abs() < 1e-6);

        let mut ir2 = convert_bimc_project(&bimc_rt, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir2).unwrap();
        let els2 = ir2["elements"].as_array().unwrap();
        let st_up2 = els2.iter().find(|e| e["sync_key"] == st_up["sync_key"]).unwrap();
        assert!((st_up2["base_offset"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
        assert!((st_up2["runs"][0]["base_elevation"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
        let st_down2 = els2.iter().find(|e| e["sync_key"] == st_down["sync_key"]).unwrap();
        assert!((st_down2["base_offset"].as_f64().unwrap() - (-600.0)).abs() < 1e-6);
        let st_top2 = els2.iter().find(|e| e["sync_key"] == st_top["sync_key"]).unwrap();
        assert!((st_top2["base_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
        assert!((st_top2["top_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
    }

    #[test]
    fn arc162_low_positive_heights_pass_unchanged_and_non_positive_warns() {
        let project = json!({
            "uid": 16201,
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3000.0 },
                // Positive heights < 100 mm (including < 10 mm) must pass through unchanged
                "3": { "guid": "w-5", "category": "wall", "level": "lvl-1", "start": [0.0, 0.0], "end": [3000.0, 0.0], "height": 5.0 },
                "4": { "guid": "w-14", "category": "wall", "level": "lvl-1", "start": [0.0, 1000.0], "end": [3000.0, 1000.0], "height": 14.2, "base_offset": 3000.0 },
                "5": { "guid": "w-99", "category": "wall", "level": "lvl-1", "start": [0.0, 2000.0], "end": [3000.0, 2000.0], "height": 99.0 },
                "6": { "guid": "c-40", "category": "column", "level": "lvl-1", "at": [1000.0, 3000.0], "height": 40.0 },
                "7": { "guid": "m-35", "category": "mass", "level": "lvl-1", "boundary": [[0.0, 4000.0], [1000.0, 4000.0], [1000.0, 5000.0], [0.0, 5000.0]], "height": 35.0 },
                // Zero and negative heights must emit warnings naming each element
                "8": { "guid": "w-zero", "category": "wall", "level": "lvl-1", "start": [0.0, 6000.0], "end": [3000.0, 6000.0], "height": 0.0 },
                "9": { "guid": "w-neg", "category": "wall", "level": "lvl-1", "start": [0.0, 7000.0], "end": [3000.0, 7000.0], "height": -25.0 },
                "10": { "guid": "c-inv", "category": "column", "level": "lvl-2", "top_level": "lvl-1", "at": [2000.0, 3000.0], "height": 3000.0 },
                "11": { "guid": "m-zero", "category": "mass", "level": "lvl-1", "boundary": [[0.0, 8000.0], [1000.0, 8000.0], [1000.0, 9000.0], [0.0, 9000.0]], "height": 0.0 }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let els = ir["elements"].as_array().unwrap();

        let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id);
        assert!((by_id("3").unwrap()["height"].as_f64().unwrap() - 5.0).abs() < 1e-6);
        assert!((by_id("4").unwrap()["height"].as_f64().unwrap() - 14.2).abs() < 1e-6);
        assert!((by_id("5").unwrap()["height"].as_f64().unwrap() - 99.0).abs() < 1e-6);
        assert!((by_id("6").unwrap()["height"].as_f64().unwrap() - 40.0).abs() < 1e-6);
        assert!((by_id("7").unwrap()["height"].as_f64().unwrap() - 35.0).abs() < 1e-6);

        // Zero/negative elements must not be silently clamped into positive elements
        assert!(by_id("8").is_none());
        assert!(by_id("9").is_none());
        assert!(by_id("10").is_none());
        assert!(by_id("11").is_none());

        // Each zero/negative element produces a warn diagnostic naming its bimcraft_id and sync_key
        let warns: Vec<&Value> = ir["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .filter(|d| d["code"] == "BIMCRAFT_NON_POSITIVE_HEIGHT" && d["level"] == "warn")
            .collect();
        assert_eq!(warns.len(), 4, "expected 4 non-positive height warnings, got {:?}", warns);
        for id in ["8", "9", "10", "11"] {
            assert!(
                warns.iter().any(|w| {
                    w["metrics"]["bimcraft_id"] == id
                        && w["message"].as_str().is_some_and(|m| m.contains(id))
                }),
                "missing warning naming element id {}",
                id
            );
        }
    }

    #[test]
    fn arc163_curtain_cell_leaves_stand_on_grid_plane_across_directions_flips_and_mullions() {
        // Vertical mullion depth=220 offset_y=+90 (front=200, back=20),
        // horizontal mullion depth=100 offset_y=-30 (front=20, back=80),
        // panel thickness=24 offset=+15 (front=27, back=-3).
        // Envelope: front=200, back=80, thickness=280.
        // Grid plane from wall location line:
        //   exterior-finish -> -200, interior-finish -> +80, centre -> -60.
        // Leaf family has asymmetric Y profile [-22.5, +47.5] so flip_facing shifts the bbox.
        let leaf_forms = json!([
            {
                "from": 0.0, "to": 2400.0, "material": "Metal",
                "sketch": [
                    { "start": [-500.0, -22.5], "end": [-440.0, -22.5] },
                    { "start": [-440.0, -22.5], "end": [-440.0, 47.5] },
                    { "start": [-440.0, 47.5], "end": [-500.0, 47.5] },
                    { "start": [-500.0, 47.5], "end": [-500.0, -22.5] }
                ]
            },
            {
                "from": 0.0, "to": 2400.0, "material": "Metal",
                "sketch": [
                    { "start": [440.0, -22.5], "end": [500.0, -22.5] },
                    { "start": [500.0, -22.5], "end": [500.0, 47.5] },
                    { "start": [500.0, 47.5], "end": [440.0, 47.5] },
                    { "start": [440.0, 47.5], "end": [440.0, -22.5] }
                ]
            }
        ]);
        let cos30 = 30.0_f64.to_radians().cos();
        let sin30 = 30.0_f64.to_radians().sin();
        let project = json!({
            "uid": 16301,
            "library": {
                "1": { "kind": "type:wall", "name": "CW_Two", "guid": "wt-cw" },
                "2": { "kind": "type:wall", "name": "Solid_200", "guid": "wt-solid" },
                "3": { "kind": "type:mullion", "name": "V_Deep", "guid": "m-v" },
                "4": { "kind": "type:mullion", "name": "H_Shallow", "guid": "m-h" },
                "5": { "kind": "type:curtainpanel", "name": "Glazed_Off", "guid": "p-g" },
                "6": { "kind": "family", "name": "CW door", "guid": "fam-door" },
                "7": { "kind": "family", "name": "CW window", "guid": "fam-win" }
            },
            "types": {
                "mullion": {
                    "V_Deep": { "profile": { "kind": "rectangular", "width": 60.0, "depth": 220.0 }, "offset_y": 90.0 },
                    "H_Shallow": { "profile": { "kind": "rectangular", "width": 40.0, "depth": 100.0 }, "offset_y": -30.0 }
                },
                "curtain_panel": {
                    "Glazed_Off": { "thickness": 24.0, "offset": 15.0 }
                },
                "wall": {
                    "Solid_200": { "thickness": 200.0 },
                    "CW_Two": {
                        "thickness": 280.0,
                        "curtain": {
                            "columns": { "segments": [1000.0, 1000.0, 1000.0], "fit": "flexible", "justify": "start" },
                            "rows": { "segments": [2400.0], "fit": "flexible", "justify": "start" },
                            "panels": [["p-g", "p-g", "p-g"]],
                            "vertical": [[{"type": "m-v"}, {"type": "m-v"}, {"type": "m-v"}]],
                            "horizontal": [[{"type": "m-h"}, {"type": "m-h"}, {"type": "m-h"}]],
                            "borders": {
                                "left": {"type": "m-v"}, "right": {"type": "m-v"},
                                "bottom": {"type": "m-h"}, "top": {"type": "m-h"}
                            }
                        }
                    }
                }
            },
            "families": {
                "CW door": {
                    "category": "door",
                    "parameters": [{ "name": "Width", "kind": "length" }, { "name": "Height", "kind": "length" }],
                    "types": { "T": { "Width": 1000.0, "Height": 2400.0 } },
                    "forms": leaf_forms
                },
                "CW window": {
                    "category": "window",
                    "parameters": [{ "name": "Width", "kind": "length" }, { "name": "Height", "kind": "length" }],
                    "types": { "T": { "Width": 1000.0, "Height": 2400.0 } },
                    "forms": leaf_forms
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                // Curtain wall along +X, exterior-finish -> grid plane at y = -200
                "2": {
                    "guid": "cw-x", "category": "wall", "type": "wt-cw", "level": "lvl-1",
                    "start": [0.0, 0.0], "end": [3000.0, 0.0], "height": 2400.0, "location": "exterior-finish",
                    "curtain": { "openings": [[0, 0], [2, 0]] }
                },
                "3": {
                    "guid": "win-x", "category": "window", "family": "fam-win", "type": "T",
                    "host": "cw-x", "cell": { "column": 0, "row": 0 }, "flip_facing": false, "flip_hand": false
                },
                "4": {
                    "guid": "door-x-flip", "category": "door", "family": "fam-door", "type": "T",
                    "host": "cw-x", "cell": { "column": 2, "row": 0 }, "flip_facing": true, "flip_hand": false
                },
                // Curtain wall at 30 deg, interior-finish -> grid plane shifted +80 along left normal (-sin30, cos30)
                "5": {
                    "guid": "cw-30", "category": "wall", "type": "wt-cw", "level": "lvl-1",
                    "start": [0.0, 4000.0], "end": [3000.0 * cos30, 4000.0 + 3000.0 * sin30], "height": 2400.0,
                    "location": "interior-finish",
                    "curtain": { "openings": [[1, 0]] }
                },
                "6": {
                    "guid": "door-30-flip", "category": "door", "family": "fam-door", "type": "T",
                    "host": "cw-30", "cell": { "column": 1, "row": 0 }, "flip_facing": true, "flip_hand": false
                },
                // Ordinary solid wall, exterior-finish -> wall middle at y = 8000 - 100 = 7900
                "7": {
                    "guid": "w-solid", "category": "wall", "type": "wt-solid", "level": "lvl-1",
                    "start": [0.0, 8000.0], "end": [3000.0, 8000.0], "height": 3000.0, "location": "exterior-finish"
                },
                "8": {
                    "guid": "door-solid", "category": "door", "family": "fam-door", "type": "T",
                    "host": "w-solid", "offset": 1500.0, "sill": 0.0, "flip_facing": false, "flip_hand": false
                }
            }
        });

        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let level_z = HashMap::from([("level 1".to_string(), 0.0)]);
        let ctx = bimmux_geom::v03::IrV03Context::from_doc(&ir, 1.0, &level_z);
        let els = ir["elements"].as_array().unwrap();
        let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

        let mesh_bbox = |el: &Value| -> ([f64; 3], [f64; 3]) {
            let parts = bimmux_geom::v03::build_family_instance_v03_parts(el, &ctx, 1.0, 0.0, [1.0; 4]);
            assert!(!parts.is_empty());
            let mut mn = [f64::INFINITY; 3];
            let mut mx = [f64::NEG_INFINITY; 3];
            for ((verts, _), _, _) in parts {
                for v in verts {
                    for k in 0..3 {
                        mn[k] = mn[k].min(v[k]);
                        mx[k] = mx[k].max(v[k]);
                    }
                }
            }
            (mn, mx)
        };

        // 1. Curtain wall along +X (exterior-finish): IR curve at y=-200; mullions & panels keep exact world Y.
        assert!((by_id("2")["curve"]["start"][1].as_f64().unwrap() - (-200.0)).abs() < 1e-3);
        let cw_parts = bimmux_geom::curtain::curtain_parts(by_id("2"), &ctx.curtain, 1.0).unwrap();
        let (mut cw_y_min, mut cw_y_max) = (f64::INFINITY, f64::NEG_INFINITY);
        let hw = ctx.host_walls.get(&by_id("2")["sync_key"].as_str().unwrap().to_lowercase()).unwrap();
        for p in cw_parts {
            let (verts, _) = p.mesh(hw.p0, hw.dir_xy);
            for v in verts {
                cw_y_min = cw_y_min.min(v[1]);
                cw_y_max = cw_y_max.max(v[1]);
            }
        }
        // Envelope spans [-280, 0] in world Y (exterior face at 0, interior face at -280).
        assert!((cw_y_min - (-280.0)).abs() < 1e-3 && (cw_y_max - 0.0).abs() < 1e-3, "got [{cw_y_min}, {cw_y_max}]");

        // 2. Unflipped curtain window on cw-x: y in [-200 - 22.5, -200 + 47.5] = [-222.5, -152.5].
        let (mn, mx) = mesh_bbox(by_id("3"));
        assert!((mn[1] - (-222.5)).abs() < 1e-3 && (mx[1] - (-152.5)).abs() < 1e-3, "got [{}, {}]", mn[1], mx[1]);

        // 3. Flipped curtain door on cw-x: flips around grid plane y=-200 -> [-200 - 47.5, -200 + 22.5] = [-247.5, -177.5].
        let (mn, mx) = mesh_bbox(by_id("4"));
        assert!((mn[1] - (-247.5)).abs() < 1e-3 && (mx[1] - (-177.5)).abs() < 1e-3, "got [{}, {}]", mn[1], mx[1]);

        // 4. 30-degree curtain wall (interior-finish, grid_plane = +80) with flip_facing=true:
        // Across-wall projection (p - start_loc) . left_n must span [80 - 47.5, 80 + 22.5] = [32.5, 102.5].
        let left_30 = [-sin30, cos30];
        let parts30 = bimmux_geom::v03::build_family_instance_v03_parts(by_id("6"), &ctx, 1.0, 0.0, [1.0; 4]);
        let (mut n_min, mut n_max) = (f64::INFINITY, f64::NEG_INFINITY);
        for ((verts, _), _, _) in parts30 {
            for v in verts {
                let proj = (v[0] - 0.0) * left_30[0] + (v[1] - 4000.0) * left_30[1];
                n_min = n_min.min(proj);
                n_max = n_max.max(proj);
            }
        }
        assert!((n_min - 32.5).abs() < 1e-3 && (n_max - 102.5).abs() < 1e-3, "30deg flipped got [{n_min}, {n_max}]");

        // 5. Ordinary door in solid wall (exterior-finish, thickness 200) is unchanged: middle at y=7900.
        let (mn, mx) = mesh_bbox(by_id("8"));
        assert!((mn[1] - (7900.0 - 22.5)).abs() < 1e-3 && (mx[1] - (7900.0 + 47.5)).abs() < 1e-3, "solid got [{}, {}]", mn[1], mx[1]);
    }

    #[test]
    fn arc159_structural_column_reads_types_structural_column_and_roundtrips() {
        let project = json!({
            "uid": 15901,
            "library": {
                "100": { "kind": "type:structuralcolumn", "name": "Pylon_Long", "guid": "sc-type-1" },
                "101": { "kind": "type:structuralcolumn", "name": "Pylon_400x400", "guid": "sc-type-2" }
            },
            "types": {
                "column": {
                    "Rectangular 400 x 400": { "width": 400.0, "depth": 400.0, "round": false }
                },
                "structural_column": {
                    "Pylon_Long": { "width": 300.0, "depth": 5000.0, "round": false },
                    "Pylon_400x400": { "width": 250.0, "depth": 3600.0, "round": false }
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": {
                    "guid": "col-long",
                    "category": "structuralcolumn",
                    "type": "sc-type-1",
                    "level": "lvl-1",
                    "at": [0.0, 0.0],
                    "angle": 0.0,
                    "height": 3400.0,
                    "base_offset": 0.0
                },
                "3": {
                    "guid": "col-named",
                    "category": "structuralcolumn",
                    "type": "sc-type-2",
                    "level": "lvl-1",
                    "at": [5000.0, 0.0],
                    "angle": 90.0,
                    "height": 3400.0,
                    "base_offset": -150.0
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let warn_count = ir
            .get("diagnostics")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter(|d| d["level"] == "warn").count())
            .unwrap_or(0);
        assert_eq!(warn_count, 0, "known structural column types must not emit warnings");

        let els = ir["elements"].as_array().unwrap();
        let c1 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "2").unwrap();
        let c2 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
        assert_eq!(c1["width_mm"].as_f64(), Some(300.0));
        assert_eq!(c1["depth_mm"].as_f64(), Some(5000.0));
        assert_eq!(c2["width_mm"].as_f64(), Some(250.0));
        assert_eq!(c2["depth_mm"].as_f64(), Some(3600.0));

        // Geometry crate must honor explicit dims > 2500mm and ignore misleading type name
        assert_eq!(bimmux_geom::resolve_column_dims_mm(c1, 1.0, None), (300.0, 5000.0));
        assert_eq!(bimmux_geom::resolve_column_dims_mm(c2, 1.0, None), (250.0, 3600.0));

        // Reverse direction (bimcraft write -> bimcraft read) round-trips width_mm and depth_mm
        let (bimc_rt, _, _) = convert_ir_to_bimc_project(&ir, None, None).unwrap();
        let mut ir2 = convert_bimc_project(&bimc_rt, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir2).unwrap();
        let els2 = ir2["elements"].as_array().unwrap();
        let c1_rt = els2.iter().find(|e| e["type_name"] == "Pylon_Long").unwrap();
        let c2_rt = els2.iter().find(|e| e["type_name"] == "Pylon_400x400").unwrap();
        assert_eq!(c1_rt["width_mm"].as_f64(), Some(300.0));
        assert_eq!(c1_rt["depth_mm"].as_f64(), Some(5000.0));
        assert_eq!(c2_rt["width_mm"].as_f64(), Some(250.0));
        assert_eq!(c2_rt["depth_mm"].as_f64(), Some(3600.0));
    }

    #[test]
    fn arc159_column_unknown_size_emits_warning_naming_element() {
        let project = json!({
            "uid": 15902,
            "library": {
                "100": { "kind": "type:structuralcolumn", "name": "MysteryPylon", "guid": "sc-missing" }
            },
            "types": {
                "structural_column": {}
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "42": {
                    "guid": "col-unknown-guid",
                    "category": "structuralcolumn",
                    "type": "sc-missing",
                    "level": "lvl-1",
                    "at": [1000.0, 2000.0],
                    "height": 3400.0
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let col = ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["kind"] == "column")
            .unwrap();
        let sk = col["sync_key"].as_str().unwrap();
        assert!(col.get("width_mm").is_none());
        assert!(col.get("depth_mm").is_none());

        let diags = ir["diagnostics"].as_array().expect("expected diagnostics");
        let warn = diags
            .iter()
            .find(|d| d["level"] == "warn" && d["code"] == "BIMCRAFT_COLUMN_SIZE_UNKNOWN")
            .expect("expected BIMCRAFT_COLUMN_SIZE_UNKNOWN warning");
        let msg = warn["message"].as_str().unwrap();
        assert!(msg.contains(sk), "warning must name sync_key '{}', got: {}", sk, msg);
        assert!(msg.contains("42"), "warning must name bimcraft_id '42', got: {}", msg);
        assert!(
            msg.contains("MysteryPylon"),
            "warning must name type 'MysteryPylon', got: {}",
            msg
        );
    }

    #[test]
    fn arc160_project_door_and_window_types_preserve_sizes_openings_and_builtin_single_door() {
        let project = json!({
            "uid": 16001,
            "library": {
                "1": { "kind": "type:wall", "name": "Wall_200", "guid": "wt-200" },
                "2": { "kind": "type:door", "name": "Door_700x2100", "guid": "dt-700" },
                "3": { "kind": "type:door", "name": "Door_1000x1400", "guid": "dt-1000" },
                "4": { "kind": "type:window", "name": "Win_1500x1200", "guid": "wnt-1500" },
                "5": { "kind": "family", "name": "Single Door", "guid": "fam-single" },
                "6": { "kind": "family-type", "name": "Single Door: 800 x 2100", "guid": "ft-single-800" }
            },
            "types": {
                "wall": {
                    "Wall_200": { "thickness": 200.0 }
                },
                "door": {
                    "Door_700x2100": { "width": 700.0, "height": 2100.0, "sill": 0.0, "operation": "swing" },
                    "Door_1000x1400": { "width": 1000.0, "height": 1400.0, "sill": 0.0, "operation": "swing" }
                },
                "window": {
                    "Win_1500x1200": { "width": 1500.0, "height": 1200.0, "sill": 800.0 }
                }
            },
            "families": {
                "Single Door": {
                    "category": "door",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 900.0 },
                        { "name": "Height", "kind": "length", "value": 2100.0 }
                    ],
                    "types": {
                        "800 x 2100": { "Width": 800.0, "Height": 2100.0 },
                        "1000 x 2100": { "Width": 1000.0, "Height": 2100.0 }
                    },
                    "forms": [
                        {
                            "sketch": [
                                { "start": ["-Width / 2", -100.0], "end": ["Width / 2", -100.0] },
                                { "start": ["Width / 2", -100.0], "end": ["Width / 2", 100.0] },
                                { "start": ["Width / 2", 100.0], "end": ["-Width / 2", 100.0] },
                                { "start": ["-Width / 2", 100.0], "end": ["-Width / 2", -100.0] }
                            ],
                            "from": "0",
                            "to": "Height"
                        }
                    ]
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": {
                    "guid": "wall-1",
                    "category": "wall",
                    "type": "wt-200",
                    "level": "lvl-1",
                    "start": [0.0, 0.0],
                    "end": [12000.0, 0.0],
                    "height": 3400.0,
                    "base_offset": 0.0
                },
                "3": {
                    "guid": "door-700",
                    "category": "door",
                    "type": "dt-700",
                    "host": "wall-1",
                    "offset": 1500.0,
                    "sill": 0.0
                },
                "4": {
                    "guid": "door-1000",
                    "category": "door",
                    "type": "dt-1000",
                    "host": "wall-1",
                    "offset": 4000.0,
                    "sill": 0.0
                },
                "5": {
                    "guid": "win-1500",
                    "category": "window",
                    "type": "wnt-1500",
                    "host": "wall-1",
                    "offset": 7000.0
                },
                "6": {
                    "guid": "door-builtin",
                    "category": "door",
                    "family": "fam-single",
                    "type": "ft-single-800",
                    "host": "wall-1",
                    "offset": 10000.0,
                    "sill": 0.0
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let els = ir["elements"].as_array().unwrap();
        let d700 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
        let d1000 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
        let w1500 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "5").unwrap();
        let d_bi = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "6").unwrap();

        // Separate type names preserved; project types do NOT fall back to "Single Door"
        assert_eq!(d700["type_name"].as_str(), Some("Door_700x2100"));
        assert_eq!(d1000["type_name"].as_str(), Some("Door_1000x1400"));
        assert_eq!(w1500["type_name"].as_str(), Some("Win_1500x1200"));
        assert_eq!(w1500["sill_height"].as_f64(), Some(800.0));
        assert_ne!(d700["family_name"].as_str(), Some("Single Door"));
        assert_ne!(w1500["family_name"].as_str(), Some("Fixed Window"));

        // Built-in "Single Door" behaves as before
        assert_eq!(d_bi["family_name"].as_str(), Some("Single Door"));
        assert_eq!(d_bi["type_name"].as_str(), Some("800 x 2100"));

        // Evaluate 3D geometry & host wall cutouts via bimmux-geom
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);
        let ctx = bimmux_geom::IrV03Context::from_doc(&ir, 1.0, &lvl_z);

        let bbox_of = |el: &Value| -> [f64; 6] {
            let parts = bimmux_geom::build_family_instance_v03_parts(el, &ctx, 1.0, 0.0, [1.0; 4]);
            assert!(!parts.is_empty(), "expected geometry for {}", el["sync_key"]);
            let (mut mn, mut mx) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
            for (m, _, _) in &parts {
                for v in &m.0 {
                    for k in 0..3 {
                        mn[k] = mn[k].min(v[k]);
                        mx[k] = mx[k].max(v[k]);
                    }
                }
            }
            [mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]]
        };

        let bb_d700 = bbox_of(d700);
        assert!((bb_d700[3] - bb_d700[0] - 700.0).abs() < 1e-3);
        assert!((bb_d700[4] - bb_d700[1] - 50.0).abs() < 1e-3);
        assert!((bb_d700[5] - bb_d700[2] - 2100.0).abs() < 1e-3);

        let bb_d1000 = bbox_of(d1000);
        assert!((bb_d1000[3] - bb_d1000[0] - 1000.0).abs() < 1e-3);
        assert!((bb_d1000[4] - bb_d1000[1] - 50.0).abs() < 1e-3);
        assert!((bb_d1000[5] - bb_d1000[2] - 1400.0).abs() < 1e-3);

        let bb_w1500 = bbox_of(w1500);
        assert!((bb_w1500[3] - bb_w1500[0] - 1500.0).abs() < 1e-3);
        assert!((bb_w1500[4] - bb_w1500[1] - 50.0).abs() < 1e-3);
        assert!((bb_w1500[2] - 800.0).abs() < 1e-3);
        assert!((bb_w1500[5] - 2000.0).abs() < 1e-3);

        let bb_bi = bbox_of(d_bi);
        assert!((bb_bi[3] - bb_bi[0] - 800.0).abs() < 1e-3);
        assert!((bb_bi[4] - bb_bi[1] - 200.0).abs() < 1e-3);
        assert!((bb_bi[5] - bb_bi[2] - 2100.0).abs() < 1e-3);

        // Host wall openings must equal exact sizes of all 4 inserts
        let wall_el = els.iter().find(|e| e["kind"] == "wall").unwrap();
        let wall_sk = wall_el["sync_key"].as_str().unwrap().to_lowercase();
        let hw = ctx.host_walls.get(&wall_sk).unwrap();
        let ops = ctx.wall_openings.get(&wall_sk).unwrap();
        assert_eq!(ops.len(), 4);
        let wall_meshes = bimmux_geom::build_wall_with_openings_meshes(hw, ops);
        let wall_vol: f64 = wall_meshes.iter().map(bimmux_geom::mesh_signed_volume).sum();
        let expected_vol = (12000.0 * 3400.0
            - 700.0 * 2100.0
            - 1000.0 * 1400.0
            - 1500.0 * 1200.0
            - 800.0 * 2100.0)
            * 200.0;
        assert!(
            (wall_vol - expected_vol).abs() / expected_vol < 1e-4,
            "wall volume {} != expected {}",
            wall_vol,
            expected_vol
        );
    }

    #[test]
    fn arc184_ramp_percent_slope_rotation_top_level_types_and_flipped() {
        let project = json!({
            "uid": 18401,
            "library": {
                "1": { "kind": "type:ramp", "name": "Ramp - 200mm", "guid": "rt-slab" },
                "2": { "kind": "type:ramp", "name": "Ramp - Solid", "guid": "rt-solid" },
                "3": { "kind": "type:ramp", "name": "Slab_260", "guid": "rt-layers" }
            },
            "types": {
                "ramp": {
                    "Ramp - 200mm": { "thickness": 200.0 },
                    "Ramp - Solid": { "thickness": 200.0, "solid": true },
                    "Slab_260": { "layers": [{ "thickness": 200.0 }, { "thickness": 60.0 }] }
                }
            },
            "elements": {
                "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": { "guid": "l2", "category": "level", "name": "L2", "elevation": 1200.0 },
                // 8.33% slope, 300 mm rise -> length = 300 / 0.0833 = 3601.44 mm (NOT 500 mm)
                "3": {
                    "guid": "r-simple", "category": "ramp", "type": "rt-slab", "level": "l1",
                    "height": 300.0, "start": [0.0, 0.0], "angle": 0.0, "width": 1200.0, "slope": 8.33
                },
                // Rotated by 30 deg, 8% slope, 400 mm rise -> length 5000 mm
                "4": {
                    "guid": "r-rot", "category": "ramp", "type": "rt-layers", "level": "l1",
                    "height": 400.0, "start": [0.0, 2000.0], "angle": 30.0, "width": 1200.0, "slope": 8.0
                },
                // top_level overrides height (L2=1200 vs height=3000), 10% -> length 12000 mm
                "5": {
                    "guid": "r-top", "category": "ramp", "type": "rt-solid", "level": "l1",
                    "top_level": "l2", "height": 3000.0, "start": [0.0, 6000.0], "angle": 0.0, "width": 1200.0, "slope": 10.0
                },
                // Flipped: climbs from x=5000 (z=0) back to x=0 (z=400)
                "6": {
                    "guid": "r-flip", "category": "ramp", "type": "rt-slab", "level": "l1",
                    "height": 400.0, "start": [0.0, 10000.0], "angle": 0.0, "width": 1200.0, "slope": 8.0, "flipped": true
                },
                // Untyped ramp in project with types.ramp -> solid to base level
                "7": {
                    "guid": "r-untyped", "category": "ramp", "level": "l1",
                    "height": 500.0, "start": [0.0, 14000.0], "angle": 0.0, "width": 1200.0, "slope": 10.0
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let els = ir["elements"].as_array().unwrap();
        let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

        let r_simple = by_id("3");
        assert!((r_simple["slope"].as_f64().unwrap() - 0.0833).abs() < 1e-6);
        assert!((r_simple["length"].as_f64().unwrap() - 300.0 / 0.0833).abs() < 1e-3);
        assert!((r_simple["thickness"].as_f64().unwrap() - 200.0).abs() < 1e-6);
        assert!(r_simple.get("solid").is_none());

        let r_rot = by_id("4");
        assert!((r_rot["thickness"].as_f64().unwrap() - 260.0).abs() < 1e-6);
        assert!((r_rot["end"][0].as_f64().unwrap() - 5000.0 * 30.0_f64.to_radians().cos()).abs() < 1e-3);
        assert!((r_rot["end"][1].as_f64().unwrap() - (2000.0 + 5000.0 * 30.0_f64.to_radians().sin())).abs() < 1e-3);

        let r_top = by_id("5");
        assert!((r_top["height"].as_f64().unwrap() - 1200.0).abs() < 1e-6);
        assert!((r_top["length"].as_f64().unwrap() - 12000.0).abs() < 1e-3);
        assert_eq!(r_top["solid"].as_bool(), Some(true));

        let r_flip = by_id("6");
        assert!((r_flip["start"][0].as_f64().unwrap() - 5000.0).abs() < 1e-3);
        assert!((r_flip["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-6);
        assert!((r_flip["end"][0].as_f64().unwrap() - 0.0).abs() < 1e-3);
        assert!((r_flip["end"][2].as_f64().unwrap() - 400.0).abs() < 1e-6);

        let r_untyped = by_id("7");
        assert_eq!(r_untyped["solid"].as_bool(), Some(true));
    }

    #[test]
    fn arc184_ramp_landings_path_line_hosted_railings_and_roundtrip() {
        let project = json!({
            "uid": 18402,
            "library": {
                "1": { "kind": "type:ramp", "name": "Ramp - 200mm", "guid": "rt-slab" },
                "2": { "kind": "type:ramp", "name": "Ramp - Solid", "guid": "rt-solid" }
            },
            "types": {
                "ramp": {
                    "Ramp - 200mm": { "thickness": 200.0 },
                    "Ramp - Solid": { "thickness": 200.0, "solid": true }
                }
            },
            "elements": {
                "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": { "guid": "l2", "category": "level", "name": "L2", "elevation": 3600.0 },
                // Turning landing (90 deg)
                "3": {
                    "guid": "r-turn", "category": "ramp", "type": "rt-slab", "level": "l1",
                    "height": 800.0, "start": [0.0, 0.0], "angle": 0.0, "width": 1200.0, "slope": 8.0,
                    "landings": [{ "at": 400.0, "turn": 90.0 }]
                },
                // Path ramp with corner landing, per-segment slope, and left location line
                "4": {
                    "guid": "r-path", "category": "ramp", "type": "rt-slab", "level": "l2",
                    "start": [0.0, 8000.0], "width": 1500.0, "slope": 5.0, "line": "left",
                    "path": [
                        { "to": [6000.0, 8000.0] },
                        { "to": [7500.0, 8000.0], "landing": true },
                        { "to": [13500.0, 9000.0], "slope": 8.0 }
                    ]
                },
                // Hosted railings on r-turn (must follow both flights + turning landing)
                "5": { "guid": "rl-left", "category": "railing", "level": "l1", "host": "r-turn", "side": "left", "height": 1000.0 },
                "6": { "guid": "rl-right", "category": "railing", "level": "l1", "host": "r-turn", "side": "right", "height": 1000.0 }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let els = ir["elements"].as_array().unwrap();
        let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

        let r_turn = by_id("3");
        let turn_runs = r_turn["runs"].as_array().unwrap();
        assert_eq!(turn_runs.len(), 2);
        assert!((turn_runs[0]["end"][0].as_f64().unwrap() - 5000.0).abs() < 1e-3);
        assert!((turn_runs[1]["start"][0].as_f64().unwrap() - 5600.0).abs() < 1e-3);
        assert!((turn_runs[1]["start"][1].as_f64().unwrap() - 600.0).abs() < 1e-3);
        assert!((turn_runs[1]["end"][1].as_f64().unwrap() - 5600.0).abs() < 1e-3);
        assert_eq!(r_turn["landings"].as_array().unwrap().len(), 1);

        // Path with line="left" shifts centreline 750 mm to the right (-Y)
        let r_path = by_id("4");
        let path_runs = r_path["runs"].as_array().unwrap();
        assert_eq!(path_runs.len(), 2);
        assert!((path_runs[0]["start"][1].as_f64().unwrap() - 7250.0).abs() < 1e-3);
        assert!((path_runs[0]["end"][2].as_f64().unwrap() - 3900.0).abs() < 1e-3);
        assert!((path_runs[1]["slope"].as_f64().unwrap() - 0.08).abs() < 1e-4);

        // Hosted railings follow r-turn from Z=0 across Z=400 landing up to Z=800
        let rl_l = by_id("5");
        let l_segs = rl_l["path"].as_array().unwrap();
        assert!(l_segs.len() >= 3);
        assert!((l_segs.first().unwrap()["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-3);
        assert!((l_segs.last().unwrap()["end"][2].as_f64().unwrap() - 800.0).abs() < 1e-3);
        assert!((l_segs.last().unwrap()["end"][1].as_f64().unwrap() - 5600.0).abs() < 1e-3);

        // Round-trip write (fresh, no base) -> read preserves percent slope, landings, and path
        let (bimc2, _, _) = convert_ir_to_bimc_project(&ir, None, Some("Roundtrip")).unwrap();
        let b2_els = bimc2["elements"].as_object().unwrap();
        let b2_turn = b2_els
            .values()
            .find(|v| v["params"]["bimmux_sync_key"] == r_turn["sync_key"])
            .unwrap();
        assert!((b2_turn["slope"].as_f64().unwrap() - 8.0).abs() < 1e-4);
        assert_eq!(b2_turn["landings"].as_array().unwrap().len(), 1);
        assert!((b2_turn["landings"][0]["turn"].as_f64().unwrap() - 90.0).abs() < 1e-3);

        let b2_path = b2_els
            .values()
            .find(|v| v["params"]["bimmux_sync_key"] == r_path["sync_key"])
            .unwrap();
        assert!((b2_path["slope"].as_f64().unwrap() - 5.0).abs() < 1e-4);
        assert_eq!(b2_path["path"].as_array().unwrap().len(), 3);

        let mut ir2 = convert_bimc_project(&bimc2, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir2).unwrap();
        let els2 = ir2["elements"].as_array().unwrap();
        let r_turn2 = els2.iter().find(|e| e["sync_key"] == r_turn["sync_key"]).unwrap();
        let r_path2 = els2.iter().find(|e| e["sync_key"] == r_path["sync_key"]).unwrap();
        assert!((r_turn2["runs"][1]["end"][1].as_f64().unwrap() - 5600.0).abs() < 1.0);
        assert!((r_path2["height"].as_f64().unwrap() - r_path["height"].as_f64().unwrap()).abs() < 1.0);
        assert!((r_path2["runs"][1]["end"][0].as_f64().unwrap() - path_runs[1]["end"][0].as_f64().unwrap()).abs() < 1.0);
    }

    #[test]
    fn arc184_ramp_arc_sketch_and_diagnostics_name_the_ramp() {
        let project = json!({
            "uid": 18403,
            "library": {
                "1": { "kind": "type:ramp", "name": "Ramp - 200mm", "guid": "rt-slab" }
            },
            "types": {
                "ramp": { "Ramp - 200mm": { "thickness": 200.0 } }
            },
            "elements": {
                "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
                // Clean 90 deg arc ramp -> native IR arc curve
                "2": {
                    "guid": "r-arc", "category": "ramp", "name": "CurvedEntry", "type": "rt-slab", "level": "l1",
                    "start": [0.0, 0.0], "width": 1200.0, "slope": 5.0,
                    "path": [{ "to": [3000.0, 3000.0], "arc": 90.0 }]
                },
                // Curved landing -> emits diagnostic naming the ramp
                "3": {
                    "guid": "r-arcland", "category": "ramp", "name": "CurvedLanding", "type": "rt-slab", "level": "l1",
                    "start": [0.0, 6000.0], "width": 1200.0, "slope": 5.0,
                    "path": [
                        { "to": [4000.0, 6000.0] },
                        { "to": [6000.0, 8000.0], "arc": 90.0, "landing": true },
                        { "to": [6000.0, 12000.0] }
                    ]
                },
                // Valid sketched ramp -> emits approximation warning naming the ramp
                "4": {
                    "guid": "r-sketch", "category": "ramp", "name": "SketchedEntry", "type": "rt-slab", "level": "l1",
                    "height": 300.0, "width": 1000.0,
                    "sketch": [
                        { "start": [0.0, 16000.0], "end": [4000.0, 16000.0] },
                        { "start": [0.0, 17000.0], "end": [4000.0, 17000.0] },
                        { "style": "ramp run", "start": [0.0, 16000.0], "end": [0.0, 17000.0] },
                        { "style": "ramp run", "start": [4000.0, 16000.0], "end": [4000.0, 17000.0] }
                    ]
                },
                // Broken sketch -> emits warning naming the ramp and does NOT emit a silent stub
                "5": {
                    "guid": "r-bad-sketch", "category": "ramp", "name": "BrokenSketch", "type": "rt-slab", "level": "l1",
                    "height": 300.0, "width": 1000.0,
                    "sketch": [{ "start": [0.0, 20000.0], "end": [2000.0, 20000.0] }]
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let els = ir["elements"].as_array().unwrap();
        let diags = ir["diagnostics"].as_array().unwrap();

        let r_arc = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "2").unwrap();
        assert_eq!(r_arc["curve"]["type"], "arc");
        assert!(r_arc["height"].as_f64().unwrap() > 230.0);

        // Broken sketch must NOT produce a silently wrong ramp element
        assert!(els.iter().all(|e| e["extensions"]["bimcraft_id"] != "5"));

        // Diagnostics must explicitly name each affected ramp
        assert!(diags.iter().any(|d| {
            d["code"] == "BIMCRAFT_RAMP_ARC_LANDING_TESSELLATED"
                && d["message"].as_str().unwrap_or("").contains("CurvedLanding")
        }));
        assert!(diags.iter().any(|d| {
            d["code"] == "BIMCRAFT_RAMP_SKETCH_APPROXIMATED"
                && d["message"].as_str().unwrap_or("").contains("SketchedEntry")
        }));
        assert!(diags.iter().any(|d| {
            d["code"] == "BIMCRAFT_RAMP_SKETCH_UNSUPPORTED"
                && d["message"].as_str().unwrap_or("").contains("BrokenSketch")
        }));
    }

    #[test]
    fn arc183_fresh_write_emits_u64_uid_required_type_buckets_and_system_types() {
        let ir = json!({
            "ir_version": "0.3",
            "units": "mm",
            "source": { "id": "bimcraft:424242" },
            "materials": [
                { "name": "Concrete", "color_rgb": [150, 150, 150] },
                { "name": "Glass", "transparency": 0.7 }
            ],
            "system_types": [
                {
                    "kind": "wall",
                    "name": "Wall_220",
                    "thickness_mm": 220.0,
                    "layers": [
                        { "function": "structure", "material": "Concrete", "thickness_mm": 200.0 },
                        { "function": "finish1", "material": "Plaster", "thickness_mm": 20.0 }
                    ]
                },
                { "kind": "floor", "name": "Slab_200", "thickness_mm": 200.0 },
                { "kind": "roof", "name": "Roof_300", "thickness_mm": 300.0 },
                { "kind": "ceiling", "name": "Ceil_25", "thickness_mm": 25.0 }
            ],
            "elements": [
                { "sync_key": "l1", "kind": "level", "name": "L1", "elevation": 0.0 },
                {
                    "sync_key": "g1",
                    "kind": "grid",
                    "name": "A",
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 5000.0, 0.0] }
                },
                {
                    "sync_key": "w1",
                    "kind": "wall",
                    "level": "L1",
                    "type_name": "Wall_220",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "c1",
                    "kind": "ceiling",
                    "level": "L1",
                    "type_name": "Ceil_25",
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 2600.0], "end": [4000.0, 0.0, 2600.0] },
                        { "type": "line", "start": [4000.0, 0.0, 2600.0], "end": [4000.0, 3000.0, 2600.0] },
                        { "type": "line", "start": [4000.0, 3000.0, 2600.0], "end": [0.0, 3000.0, 2600.0] },
                        { "type": "line", "start": [0.0, 3000.0, 2600.0], "end": [0.0, 0.0, 2600.0] }
                    ]
                }
            ]
        });

        let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
        let p = &res.project;
        assert_eq!(p["uid"].as_u64(), Some(424242));
        for req in ["wall", "floor", "door", "window", "roof", "ceiling", "toposolid"] {
            assert!(p["types"][req].is_object(), "missing types.{}", req);
        }
        assert_eq!(p["types"]["wall"]["Wall_220"]["thickness"], 220.0);
        assert_eq!(p["types"]["wall"]["Wall_220"]["layers"][1]["function"], "finish");
        assert!(p["materials"]["Plaster"]["color"].is_array());
        assert_eq!(p["materials"]["Glass"]["color"], json!([180, 180, 180]));
        assert_eq!(p["materials"]["Glass"]["transparency"], 70);

        let elems = p["elements"].as_object().unwrap();
        let lvl = elems.values().find(|e| e["category"] == "level").unwrap();
        assert!(lvl.get("params").is_none(), "Level must not have params");
        let grid = elems.values().find(|e| e["category"] == "grid").unwrap();
        assert!(grid.get("params").is_none(), "Grid must not have params");
        assert!(grid["type"].as_str().is_some_and(|s| !s.is_empty()));
        let ceil = elems.values().find(|e| e["category"] == "ceiling").unwrap();
        assert!(ceil.get("offset").is_some_and(Value::is_f64));
    }

    #[test]
    fn arc183_parameter_categories_filtered_against_bimcraft_enum_with_diagnostic() {
        let base = json!({
            "format": 22,
            "name": "Base",
            "uid": 9901,
            "next_id": 100010,
            "units": "mm",
            "types": { "wall": { "W200": { "thickness": 200.0 } }, "floor": {}, "door": {}, "window": {} },
            "materials": {},
            "families": {},
            "library": {
                "999999": { "kind": "type:wall", "name": "W200", "guid": "wt-200" },
                "999998": { "kind": "parameter", "name": "LegacyParam", "guid": "p-legacy" }
            },
            "parameters": {
                "LegacyParam": {
                    "kind": "text",
                    "scope": "instance",
                    "categories": ["wall", "area", "bogus_cat"]
                }
            },
            "elements": {
                "100000": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 }
            }
        });
        let ir = json!({
            "ir_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "l1", "kind": "level", "name": "L1", "elevation": 0.0 },
                {
                    "sync_key": "w1",
                    "kind": "wall",
                    "level": "L1",
                    "type_name": "W200",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
                    "parameters": { "Mark": "W-1", "FireRating": "2h" }
                }
            ]
        });

        let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base), None).unwrap();
        let params = res.project["parameters"].as_object().unwrap();

        // bimmux_sync_key has valid BIMCraft categories including stair/toposolid/ramp/railing and never `area`.
        let sync_cats: Vec<&str> = params["bimmux_sync_key"]["categories"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!sync_cats.contains(&"area"));
        for required in ["wall", "floor", "toposolid", "stair", "ramp", "railing"] {
            assert!(sync_cats.contains(&required), "missing {}", required);
        }

        // Invalid bindings on LegacyParam are dropped with a diagnostic.
        let leg_cats: Vec<&str> = params["LegacyParam"]["categories"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(leg_cats, vec!["wall"]);
        let drop_diag = res
            .diagnostics
            .iter()
            .find(|d| d["code"] == "BIMCRAFT_PARAM_CATEGORY_DROPPED" && d["metrics"]["parameter"] == "LegacyParam")
            .expect("expected BIMCRAFT_PARAM_CATEGORY_DROPPED diagnostic");
        let dropped = drop_diag["metrics"]["dropped_categories"].as_array().unwrap();
        assert!(dropped.contains(&json!("area")));
        assert!(dropped.contains(&json!("bogus_cat")));

        // Custom parameters on walls (including Mark) are registered as project parameters and not written as Wall.mark.
        assert!(params.contains_key("FireRating"));
        assert!(params.contains_key("Mark"));
        let wall_el = res.project["elements"]
            .as_object()
            .unwrap()
            .values()
            .find(|e| e["category"] == "wall")
            .unwrap();
        assert!(wall_el.get("mark").is_none());
        assert_eq!(wall_el["params"]["Mark"], "W-1");
        assert_eq!(wall_el["params"]["FireRating"], "2h");
    }

    #[test]
    fn arc183_doors_project_types_two_types_same_width_and_curtain_cell_base_preservation() {
        let project = json!({
            "format": 22,
            "name": "DoorAndCurtain",
            "uid": 18303,
            "next_id": 100020,
            "units": "mm",
            "materials": {
                "Concrete": { "color": [150, 150, 150] },
                "Metal": { "color": [170, 119, 68] },
                "Glass": { "color": [180, 210, 230], "transparency": 70 }
            },
            "types": {
                "wall": {
                    "Wall_200": { "thickness": 200.0 },
                    "CW_3x1": {
                        "thickness": 150.0,
                        "curtain": {
                            "columns": { "segments": [1000.0, 1000.0, 1000.0], "fit": "flexible", "justify": "start" },
                            "rows": { "segments": [2400.0], "fit": "flexible", "justify": "start" },
                            "panels": [["Glazed", "Glazed", "Glazed"]],
                            "vertical": [[{"type": "50 x 150"}, {"type": "50 x 150"}, {"type": "50 x 150"}]],
                            "horizontal": [[{"type": "50 x 150"}, {"type": "50 x 150"}, {"type": "50 x 150"}]],
                            "borders": {
                                "left": {"type": "50 x 150"},
                                "right": {"type": "50 x 150"},
                                "bottom": {"type": "50 x 150"},
                                "top": {"type": "50 x 150"}
                            },
                            "continuous": "vertical",
                            "min_panel": 50.0
                        }
                    }
                },
                "floor": {},
                "door": {
                    "Door_900_Std": { "width": 900.0, "height": 2100.0, "sill": 0.0, "operation": "swing" },
                    "Door_900_Tall": { "width": 900.0, "height": 2400.0, "sill": 0.0, "operation": "swing" }
                },
                "window": {},
                "curtain_panel": {
                    "Glazed": { "thickness": 24.0, "offset": 0.0, "material": "Glass" }
                },
                "mullion": {
                    "50 x 150": {
                        "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 },
                        "offset_x": 0.0,
                        "offset_y": 50.0,
                        "material": "Metal"
                    }
                }
            },
            "families": {
                "CW door": {
                    "category": "door",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 1000.0 },
                        { "name": "Height", "kind": "length", "value": 2400.0 }
                    ],
                    "types": { "T": { "Width": 1000.0, "Height": 2400.0 } },
                    "forms": [
                        {
                            "plane": "xy",
                            "sketch": [
                                { "start": [-440.0, 0.0], "end": [440.0, 0.0] },
                                { "start": [440.0, 0.0], "end": [440.0, 24.0] },
                                { "start": [440.0, 24.0], "end": [-440.0, 24.0] },
                                { "start": [-440.0, 24.0], "end": [-440.0, 0.0] }
                            ],
                            "from": 60.0,
                            "to": 2340.0,
                            "material": "Metal"
                        }
                    ]
                },
                "UnusedCustomChair": {
                    "category": "generic",
                    "types": { "Default": {} }
                }
            },
            "library": {},
            "elements": {
                "100000": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "100001": {
                    "guid": "w-solid",
                    "category": "wall",
                    "type": "Wall_200",
                    "level": "lvl-1",
                    "start": [0.0, 0.0],
                    "end": [8000.0, 0.0],
                    "height": 3200.0,
                    "base_offset": 0.0
                },
                "100002": {
                    "guid": "d-std",
                    "category": "door",
                    "type": "Door_900_Std",
                    "host": "w-solid",
                    "offset": 2000.0,
                    "sill": 0.0,
                    "mark": "D1"
                },
                "100003": {
                    "guid": "d-tall",
                    "category": "door",
                    "type": "Door_900_Tall",
                    "host": "w-solid",
                    "offset": 5000.0,
                    "sill": 0.0,
                    "mark": "D2"
                },
                "100004": {
                    "guid": "w-cw",
                    "category": "wall",
                    "type": "CW_3x1",
                    "level": "lvl-1",
                    "start": [0.0, 4000.0],
                    "end": [3000.0, 4000.0],
                    "height": 2400.0,
                    "location": "exterior-finish",
                    "curtain": { "openings": [[2, 0]] }
                },
                "100005": {
                    "guid": "d-cw",
                    "category": "door",
                    "family": "CW door",
                    "type": "T",
                    "host": "w-cw",
                    "offset": 2487.5,
                    "sill": 50.0,
                    "mark": "D3",
                    "cell": { "column": 2, "row": 0 }
                }
            }
        });

        let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();

        // 1. With --base: preserves UnusedCustomChair, does not create Project Door or CW door (curtain),
        // keeps curtain wall at start=[0, 4000] (not double-shifted).
        let base_res =
            convert_ir_to_bimc_project_with_diagnostics(&ir1, Some(project.clone()), None).unwrap();
        let bp = &base_res.project;
        assert!(bp["families"].get("UnusedCustomChair").is_some());
        assert!(bp["families"].get("Project Door").is_none());
        assert!(bp["families"].get("CW door (curtain)").is_none());
        assert_eq!(bp["elements"]["100004"]["start"], json!([0.0, 4000.0]));
        assert_eq!(bp["elements"]["100004"]["location"], "exterior-finish");
        assert!(bp["elements"]["100002"].get("family").is_none());
        assert!(bp["elements"]["100003"].get("family").is_none());

        // 2. Without --base: both same-width door types live in types.door with distinct heights,
        // curtain door family has Width/Height length params, curtain wall uses exterior-finish with exact start,
        // and re-reading is idempotent on sync_key and type_name.
        let fresh_res = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
        let fp = &fresh_res.project;
        assert_eq!(fp["types"]["door"]["Door_900_Std"]["width"], 900.0);
        assert_eq!(fp["types"]["door"]["Door_900_Std"]["height"], 2100.0);
        assert_eq!(fp["types"]["door"]["Door_900_Tall"]["width"], 900.0);
        assert_eq!(fp["types"]["door"]["Door_900_Tall"]["height"], 2400.0);
        assert!(fp["families"].get("Project Door").is_none());

        let cw_fam = &fp["families"]["CW door"];
        assert_eq!(cw_fam["category"], "door");
        let fparams = cw_fam["parameters"].as_array().unwrap();
        assert!(fparams.iter().any(|p| p["name"] == "Width" && p["kind"] == "length"));
        assert!(fparams.iter().any(|p| p["name"] == "Height" && p["kind"] == "length"));
        assert!(!cw_fam["forms"].as_array().unwrap().is_empty());

        let cw_el = fp["elements"]
            .as_object()
            .unwrap()
            .values()
            .find(|e| e["guid"] == "w-cw")
            .unwrap();
        assert_eq!(cw_el["location"], "exterior-finish");
        assert!((cw_el["start"][1].as_f64().unwrap() - 4000.0).abs() < 1e-6);
        assert_eq!(cw_el["curtain"]["openings"], json!([[2, 0]]));

        let ir2 = convert_bimc_project(fp, None, None, "internal", None, false).unwrap();
        let by_sk1: HashMap<&str, &Value> = ir1["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["sync_key"].as_str().unwrap(), e))
            .collect();
        let by_sk2: HashMap<&str, &Value> = ir2["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["sync_key"].as_str().unwrap(), e))
            .collect();
        assert_eq!(by_sk1.len(), by_sk2.len());
        for (sk, e1) in &by_sk1 {
            let e2 = by_sk2[sk];
            assert_eq!(e1.get("type_name"), e2.get("type_name"), "type_name drift on {}", sk);
            assert_eq!(e1.get("parameters"), e2.get("parameters"), "params drift on {}", sk);
        }
    }

    #[test]
    fn arc183_stair_write_emits_valid_bimcraft_fields_with_top_level_and_offsets() {
        let project = json!({
            "format": 22,
            "name": "StairTopLevel",
            "uid": 18304,
            "next_id": 100010,
            "units": "mm",
            "types": {
                "wall": {},
                "floor": {},
                "door": {},
                "window": {},
                "stair": { "Flight": { "waist": 180.0 } }
            },
            "library": {
                "999999": { "kind": "type:stair", "name": "Flight", "guid": "st-flight" }
            },
            "elements": {
                "100000": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "100001": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3600.0 },
                "100002": {
                    "guid": "st-1",
                    "category": "stair",
                    "type": "st-flight",
                    "level": "lvl-1",
                    "top_level": "lvl-2",
                    "base_offset": 200.0,
                    "top_offset": 100.0,
                    "start": [100.0, 200.0],
                    "angle": 90.0,
                    "width": 1200.0,
                    "riser": 175.0,
                    "tread": 280.0
                }
            }
        });

        let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
        let st_el = fresh.project["elements"]
            .as_object()
            .unwrap()
            .values()
            .find(|e| e["category"] == "stair")
            .unwrap();

        assert_eq!(st_el["riser"].as_f64(), Some(175.0));
        assert_eq!(st_el["tread"].as_f64(), Some(280.0));
        assert_eq!(st_el["width"].as_f64(), Some(1200.0));
        assert_eq!(st_el["angle"].as_f64(), Some(90.0));
        assert_eq!(st_el["start"], json!([100.0, 200.0]));
        assert_eq!(st_el["base_offset"].as_f64(), Some(200.0));
        assert_eq!(st_el["top_offset"].as_f64(), Some(100.0));
        assert_eq!(st_el["top_level"].as_str(), Some("lvl-2"));
        assert_eq!(fresh.project["types"]["stair"]["Flight"]["waist"], 180.0);
        for forbidden in ["name", "riser_count", "tread_depth", "waist_thickness", "runs", "length", "end"] {
            assert!(st_el.get(forbidden).is_none(), "Stair must not carry unknown field '{}'", forbidden);
        }

        let ir2 = convert_bimc_project(&fresh.project, None, None, "internal", None, false).unwrap();
        let s1 = ir1["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "stair").unwrap();
        let s2 = ir2["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "stair").unwrap();
        assert_eq!(s1["sync_key"], s2["sync_key"]);
        assert_eq!(s1["type_name"], s2["type_name"]);
        assert_eq!(s1["riser_count"], s2["riser_count"]);
        assert!((s1["height"].as_f64().unwrap() - s2["height"].as_f64().unwrap()).abs() < 1e-6);
        assert_eq!(s1["top_level"], s2["top_level"]);
    }

    #[test]
    fn arc183_slanted_wall_window_round_column_sloped_roof_and_floor_opening_roundtrip() {
        let project = json!({
            "format": 22,
            "name": "MixedGeom",
            "uid": 18305,
            "next_id": 100020,
            "units": "mm",
            "types": {
                "wall": { "W200": { "thickness": 200.0 } },
                "floor": { "F200": { "thickness": 200.0 } },
                "door": {},
                "window": { "Win_1200x1500": { "width": 1200.0, "height": 1500.0, "sill": 900.0 } },
                "column": { "Round 300": { "width": 300.0, "depth": 300.0, "round": true } },
                "roof": { "R300": { "thickness": 300.0 } }
            },
            "library": {},
            "elements": {
                "100000": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "100001": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3200.0 },
                "100002": {
                    "guid": "w-slant",
                    "category": "wall",
                    "type": "W200",
                    "level": "lvl-1",
                    "start": [0.0, 0.0],
                    "end": [6000.0, 0.0],
                    "height": 3200.0,
                    "base_offset": 250.0,
                    "slant": 12.0
                },
                "100003": {
                    "guid": "win-slant",
                    "category": "window",
                    "type": "Win_1200x1500",
                    "host": "w-slant",
                    "offset": 2500.0,
                    "sill": 900.0,
                    "slanted": true,
                    "mark": "W1"
                },
                "100004": {
                    "guid": "col-round",
                    "category": "column",
                    "type": "Round 300",
                    "level": "lvl-1",
                    "at": [1000.0, 4000.0],
                    "height": 3200.0
                },
                "100005": {
                    "guid": "roof-sloped",
                    "category": "roof",
                    "type": "R300",
                    "level": "lvl-2",
                    "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]],
                    "slope": 30.0,
                    "overhang": 500.0,
                    "gable": true
                },
                "100006": {
                    "guid": "floor-open",
                    "category": "floor",
                    "type": "F200",
                    "level": "lvl-1",
                    "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]],
                    "openings": [[[2000.0, 2000.0], [4000.0, 2000.0], [4000.0, 4000.0], [2000.0, 4000.0]]]
                }
            }
        });

        let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
        let elems = fresh.project["elements"].as_object().unwrap();

        let w = elems.values().find(|e| e["guid"] == "w-slant").unwrap();
        assert_eq!(w["slant"].as_f64(), Some(12.0));

        let win = elems.values().find(|e| e["guid"] == "win-slant").unwrap();
        assert_eq!(win["slanted"].as_bool(), Some(true));
        // Wall base_offset = 250 must not be added to Opening.sill (stays 900 above wall base).
        assert!((win["sill"].as_f64().unwrap() - 900.0).abs() < 1e-6);
        assert_eq!(win["mark"], "W1");

        assert_eq!(fresh.project["types"]["column"]["Round 300"]["round"], true);
        assert_eq!(fresh.project["types"]["column"]["Round 300"]["width"], 300.0);

        let roof = elems.values().find(|e| e["guid"] == "roof-sloped").unwrap();
        assert_eq!(roof["slope"].as_f64(), Some(30.0));
        assert_eq!(roof["overhang"].as_f64(), Some(500.0));
        assert_eq!(roof["gable"].as_bool(), Some(true));

        let fl = elems.values().find(|e| e["guid"] == "floor-open").unwrap();
        assert_eq!(fl["openings"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn arc185_railing_types_emit_system_types_and_match_heights_insets_and_nosing_z() {
        let project = json!({
            "uid": 18501,
            "library": {
                "1": { "kind": "type:railing", "name": "Simple - 1000mm", "guid": "rt-simple" },
                "2": { "kind": "type:railing", "name": "GlassPanel - 1050mm", "guid": "rt-glass" },
                "3": { "kind": "material", "name": "SteelGrey", "guid": "mat-steel" },
                "4": { "kind": "material", "name": "ClearGlass", "guid": "mat-glass" }
            },
            "materials": {
                "SteelGrey": { "color": [180, 182, 184] },
                "ClearGlass": { "color": [166, 200, 228], "transparency": 70 }
            },
            "types": {
                "railing": {
                    "Simple - 1000mm": { "height": 1000.0, "spacing": 120.0 },
                    "GlassPanel - 1050mm": {
                        "height": 1050.0,
                        "rails": [{
                            "name": "Top Rail", "shape": "rectangle", "width": 50.0, "depth": 50.0,
                            "height": 1050.0, "extend_start": 100.0, "extend_end": 100.0, "material": "mat-steel"
                        }],
                        "posts": [{
                            "name": "Post", "kind": "post", "shape": "rectangle", "width": 60.0, "depth": 60.0,
                            "spacing": 1200.0, "steps": 3, "top": "Top Rail", "material": "mat-steel"
                        }],
                        "panel": {
                            "thickness": 12.0, "bottom": 100.0, "top": "Top Rail",
                            "top_gap": 20.0, "side_gap": 20.0, "material": "mat-glass"
                        }
                    }
                }
            },
            "elements": {
                "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": {
                    "guid": "st-1", "category": "stair", "level": "l1",
                    "start": [0.0, 0.0], "angle": 0.0, "height": 1500.0,
                    "riser": 150.0, "tread": 300.0, "width": 1200.0
                },
                "3": {
                    "guid": "rl-left", "category": "railing", "type": "rt-simple",
                    "level": "l1", "host": "st-1", "side": "left"
                },
                "4": {
                    "guid": "rl-path", "category": "railing", "type": "rt-glass",
                    "level": "l1", "path": [[0.0, 4000.0], [3600.0, 4000.0]], "base_offset": 200.0
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let stypes = ir["system_types"].as_array().unwrap();
        let simple_t = stypes
            .iter()
            .find(|t| t["kind"] == "railing" && t["name"] == "Simple - 1000mm")
            .expect("legacy railing system type");
        assert!((simple_t["height_mm"].as_f64().unwrap() - 1000.0).abs() < 1e-6);
        assert_eq!(simple_t["railing"]["rails"][0]["width_mm"], 50.0);
        assert_eq!(simple_t["railing"]["posts"][0]["kind"], "baluster");
        assert_eq!(simple_t["railing"]["posts"][0]["spacing_mm"], 120.0);

        let glass_t = stypes
            .iter()
            .find(|t| t["kind"] == "railing" && t["name"] == "GlassPanel - 1050mm")
            .expect("glass panel railing system type");
        assert_eq!(glass_t["railing"]["rails"][0]["material"], "SteelGrey");
        assert_eq!(glass_t["railing"]["rails"][0]["extend_start_mm"], 100.0);
        assert_eq!(glass_t["railing"]["panel"]["thickness_mm"], 12.0);
        assert_eq!(glass_t["railing"]["panel"]["material"], "ClearGlass");

        let els = ir["elements"].as_array().unwrap();
        let rl_left = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
        assert_eq!(rl_left["type_name"], "Simple - 1000mm");
        assert!((rl_left["height"].as_f64().unwrap() - 1000.0).abs() < 1e-6);
        assert!((rl_left["edge_inset_mm"].as_f64().unwrap() - 50.0).abs() < 1e-6);
        assert_eq!(rl_left["side"], "left");
        let p0 = rl_left["path"][0]["start"].as_array().unwrap();
        let p1 = rl_left["path"][0]["end"].as_array().unwrap();
        // 1200/2 - 50 = 550 mm sideways, starts at first riser nosing Z = 150 mm
        assert!((p0[1].as_f64().unwrap() - 550.0).abs() < 1e-6);
        assert!((p0[2].as_f64().unwrap() - 150.0).abs() < 1e-6);
        assert!((p1[0].as_f64().unwrap() - 2700.0).abs() < 1e-6);
        assert!((p1[2].as_f64().unwrap() - 1500.0).abs() < 1e-6);

        let rl_path = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
        assert_eq!(rl_path["type_name"], "GlassPanel - 1050mm");
        assert!((rl_path["height"].as_f64().unwrap() - 1050.0).abs() < 1e-6);
        assert!((rl_path["base_offset"].as_f64().unwrap() - 200.0).abs() < 1e-6);
    }

    #[test]
    fn arc185_stair_landing_and_flipped_arc_ramp_railings() {
        let project = json!({
            "uid": 18502,
            "library": {
                "1": { "kind": "type:railing", "name": "Guard - 1000mm", "guid": "rt-guard" }
            },
            "types": {
                "railing": {
                    "Guard - 1000mm": { "height": 1000.0, "spacing": 120.0 }
                }
            },
            "elements": {
                "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": {
                    "guid": "st-land", "category": "stair", "level": "l1",
                    "start": [0.0, 0.0], "angle": 0.0, "height": 1500.0,
                    "riser": 150.0, "tread": 300.0, "width": 1200.0,
                    "landings": [{ "at": 5.0, "turn": 90.0 }]
                },
                "3": {
                    "guid": "rl-st", "category": "railing", "type": "rt-guard",
                    "level": "l1", "host": "st-land", "side": "right"
                },
                "4": {
                    "guid": "rmp-flip", "category": "ramp", "level": "l1",
                    "start": [0.0, 5000.0], "angle": 0.0, "height": 400.0,
                    "width": 1500.0, "slope": 8.0, "flipped": true
                },
                "5": {
                    "guid": "rl-flip", "category": "railing", "type": "rt-guard",
                    "level": "l1", "host": "rmp-flip", "side": "left"
                },
                "6": {
                    "guid": "rmp-arc", "category": "ramp", "level": "l1",
                    "start": [0.0, 10000.0], "width": 1500.0, "slope": 8.0,
                    "path": [{ "to": [3000.0, 13000.0], "arc": 90.0 }]
                },
                "7": {
                    "guid": "rl-arc", "category": "railing", "type": "rt-guard",
                    "level": "l1", "host": "rmp-arc", "side": "left"
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let els = ir["elements"].as_array().unwrap();
        let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

        let st = by_id("2");
        assert_eq!(st["runs"].as_array().unwrap().len(), 2);
        assert_eq!(st["landings"].as_array().unwrap().len(), 1);

        let rl_st = by_id("3");
        let st_segs = rl_st["path"].as_array().unwrap();
        assert!(st_segs.len() >= 3, "landing stair railing must span flight 1, landing, and flight 2");
        assert!((st_segs.first().unwrap()["start"][2].as_f64().unwrap() - 150.0).abs() < 1e-3);
        assert!((st_segs.last().unwrap()["end"][2].as_f64().unwrap() - 1500.0).abs() < 1e-3);

        // Flipped ramp climbs from X=5000 (Z=0) back toward X=0 (Z=400); left side going up is Y = 5000 - 700 = 4300
        let rl_flip = by_id("5");
        let flip_segs = rl_flip["path"].as_array().unwrap();
        assert!((flip_segs[0]["start"][0].as_f64().unwrap() - 5000.0).abs() < 1.0);
        assert!((flip_segs[0]["start"][1].as_f64().unwrap() - 4300.0).abs() < 1.0);
        assert!((flip_segs[0]["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-3);
        assert!((flip_segs.last().unwrap()["end"][2].as_f64().unwrap() - 400.0).abs() < 1e-3);

        // Arc ramp railing has multiple curved polyline segments climbing along the arc
        let rl_arc = by_id("7");
        let arc_segs = rl_arc["path"].as_array().unwrap();
        assert!(arc_segs.len() >= 10);
        assert!(arc_segs.last().unwrap()["end"][2].as_f64().unwrap() > 350.0);
    }

    #[test]
    fn arc185_railing_write_roundtrip_preserves_type_and_host_without_flat_path() {
        let project = json!({
            "uid": 18503,
            "library": {
                "1": { "kind": "type:railing", "name": "CustomGlass - 1000", "guid": "rt-cg" },
                "2": { "kind": "material", "name": "GlassMat", "guid": "mat-g" }
            },
            "materials": {
                "GlassMat": { "color": [160, 200, 230], "transparency": 70 }
            },
            "types": {
                "railing": {
                    "CustomGlass - 1000": {
                        "height": 1000.0,
                        "transition": "gooseneck",
                        "extension": 60.0,
                        "rails": [{
                            "name": "Top Rail", "shape": "circle", "width": 50.0, "height": 1000.0,
                            "offset": 20.0, "extend_start": 80.0, "extend_end": 80.0
                        }],
                        "posts": [{
                            "name": "Post", "kind": "post", "shape": "rectangle", "width": 60.0, "depth": 60.0,
                            "spacing": 1200.0, "steps": 3, "skip_ends": true, "top": "Top Rail"
                        }],
                        "panel": {
                            "thickness": 12.0, "bottom": 100.0, "top": "Top Rail",
                            "top_gap": 20.0, "side_gap": 25.0, "material": "mat-g"
                        }
                    }
                }
            },
            "elements": {
                "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": {
                    "guid": "st-1", "category": "stair", "level": "l1",
                    "start": [0.0, 0.0], "angle": 0.0, "height": 1500.0,
                    "riser": 150.0, "tread": 300.0, "width": 1200.0
                },
                "3": {
                    "guid": "rl-host", "category": "railing", "type": "rt-cg",
                    "level": "l1", "host": "st-1", "side": "left", "flip": true
                },
                "4": {
                    "guid": "rl-free", "category": "railing", "type": "rt-cg",
                    "level": "l1", "path": [[0.0, 4000.0], [3000.0, 4000.0]], "base_offset": 150.0
                }
            }
        });

        let mut ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir1).unwrap();

        // Write WITHOUT --base must keep the full railing type AND keep hosted railing as host+side without flat path
        let (bimc_out, _, _) = convert_ir_to_bimc_project(&ir1, None, Some("Roundtrip")).unwrap();
        let written_type = &bimc_out["types"]["railing"]["CustomGlass - 1000"];
        assert_eq!(written_type["height"], 1000.0);
        assert_eq!(written_type["transition"], "gooseneck");
        assert_eq!(written_type["extension"], 60.0);
        assert_eq!(written_type["rails"][0]["shape"], "circle");
        assert_eq!(written_type["rails"][0]["offset"], 20.0);
        assert_eq!(written_type["posts"][0]["skip_ends"], true);
        assert_eq!(written_type["panel"]["thickness"], 12.0);
        assert_eq!(written_type["panel"]["side_gap"], 25.0);

        let b_els = bimc_out["elements"].as_object().unwrap();
        let rl_host_sk = ir1["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["extensions"]["bimcraft_id"] == "3")
            .unwrap()["sync_key"]
            .as_str()
            .unwrap();
        let b_rl_host = b_els
            .values()
            .find(|v| v["params"]["bimmux_sync_key"].as_str() == Some(rl_host_sk))
            .expect("written hosted railing");
        assert!(b_rl_host.get("host").and_then(Value::as_str).is_some(), "hosted railing must keep host");
        assert_eq!(b_rl_host["side"], "left");
        assert_eq!(b_rl_host["flip"], true);
        assert!(b_rl_host.get("path").is_none(), "hosted railing must not be flattened into a path");

        let rl_free_sk = ir1["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["extensions"]["bimcraft_id"] == "4")
            .unwrap()["sync_key"]
            .as_str()
            .unwrap();
        let b_rl_free = b_els
            .values()
            .find(|v| v["params"]["bimmux_sync_key"].as_str() == Some(rl_free_sk))
            .expect("written freestanding railing");
        assert!(b_rl_free.get("host").is_none());
        assert_eq!(b_rl_free["path"], json!([[0.0, 4000.0], [3000.0, 4000.0]]));
        assert_eq!(b_rl_free["base_offset"], 150.0);

        // Read back the written project and verify full railing type preservation
        let mut ir2 = convert_bimc_project(&bimc_out, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir2).unwrap();
        let st1: Vec<&Value> = ir1["system_types"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["kind"] == "railing")
            .collect();
        let st2: Vec<&Value> = ir2["system_types"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["kind"] == "railing")
            .collect();
        assert_eq!(st1, st2, "railing system_types must survive read -> write -> read");
    }

    #[test]
    fn arc185_railing_diagnostics_for_missing_type_and_unsupported_hosts() {
        let project = json!({
            "uid": 18504,
            "library": {
                "1": { "kind": "type:railing", "name": "MissingType", "guid": "rt-missing" }
            },
            "types": { "railing": {} },
            "elements": {
                "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": {
                    "guid": "fl-1", "category": "floor", "level": "l1",
                    "boundary": [[0.0, 0.0], [4000.0, 0.0], [4000.0, 4000.0], [0.0, 4000.0]]
                },
                "3": {
                    "guid": "st-spiral", "category": "stair", "level": "l1",
                    "start": [0.0, 6000.0], "angle": 0.0, "height": 1500.0,
                    "riser": 150.0, "tread": 300.0, "width": 1200.0,
                    "spiral": { "radius": 1500.0, "sweep": 180.0 }
                },
                "4": {
                    "guid": "rl-badtype", "category": "railing", "name": "BalconyGuard",
                    "type": "rt-missing", "level": "l1",
                    "path": [[0.0, 0.0], [2000.0, 0.0]],
                    "hosts": ["fl-1"]
                },
                "5": {
                    "guid": "rl-spiral", "category": "railing", "name": "SpiralGuard",
                    "level": "l1", "host": "st-spiral", "side": "left"
                },
                "6": {
                    "guid": "rl-floor", "category": "railing", "name": "FloorEdgeGuard",
                    "level": "l1", "host": "fl-1", "path": [[0.0, 1000.0], [3000.0, 1000.0]]
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();
        let diags = ir["diagnostics"].as_array().unwrap();

        assert!(diags.iter().any(|d| {
            d["code"] == "BIMCRAFT_RAILING_TYPE_MISSING"
                && d["message"].as_str().unwrap_or("").contains("BalconyGuard")
        }));
        assert!(diags.iter().any(|d| {
            d["code"] == "BIMCRAFT_RAILING_EXTRA_HOSTS_UNSUPPORTED"
                && d["message"].as_str().unwrap_or("").contains("BalconyGuard")
        }));
        assert!(diags.iter().any(|d| {
            d["code"] == "BIMCRAFT_RAILING_STAIR_HOST_APPROXIMATED"
                && d["message"].as_str().unwrap_or("").contains("SpiralGuard")
        }));
        assert!(diags.iter().any(|d| {
            d["code"] == "BIMCRAFT_RAILING_SURFACE_HOST_UNSUPPORTED"
                && d["message"].as_str().unwrap_or("").contains("FloorEdgeGuard")
        }));
    }

    #[test]
    fn arc183_component_families_all_planes_void_arcs_type_params_and_zero_default_roundtrip() {
        let project = json!({
            "uid": 18310,
            "library": {
                "1": { "kind": "family", "name": "BenchMultiPlane", "guid": "f-bench" },
                "2": { "kind": "family-type", "name": "BenchMultiPlane: Small", "guid": "ft-bench-s" },
                "3": { "kind": "family-type", "name": "BenchMultiPlane: Large", "guid": "ft-bench-l" },
                "4": { "kind": "family", "name": "CurvedBollard", "guid": "f-bollard" },
                "5": { "kind": "family-type", "name": "CurvedBollard: Std", "guid": "ft-bollard-s" }
            },
            "families": {
                "BenchMultiPlane": {
                    "category": "furniture",
                    "parameters": [
                        { "name": "Length", "kind": "length", "value": 1200.0 },
                        { "name": "Depth", "kind": "length", "value": 500.0 },
                        { "name": "Height", "kind": "length", "value": 450.0 },
                        { "name": "HalfLen", "kind": "length", "formula": "Length / 2" }
                    ],
                    "types": {
                        "Small": { "Length": 1000.0, "Depth": 450.0, "Height": 450.0 },
                        "Large": { "Length": 1800.0, "Depth": 600.0, "Height": 500.0 }
                    },
                    "forms": [
                        {
                            "host": { "plane": BIMC_PLANE_REF_LEVEL },
                            "sketch": [
                                { "start": ["-HalfLen", 0.0], "end": ["HalfLen", 0.0] },
                                { "start": ["HalfLen", 0.0], "end": ["HalfLen", "Depth"] },
                                { "start": ["HalfLen", "Depth"], "end": ["-HalfLen", "Depth"] },
                                { "start": ["-HalfLen", "Depth"], "end": ["-HalfLen", 0.0] }
                            ],
                            "from": 0.0,
                            "to": "Height"
                        },
                        {
                            "host": { "plane": BIMC_PLANE_REF_LEVEL },
                            "void": true,
                            "sketch": [
                                { "start": [-150.0, 100.0], "end": [150.0, 100.0] },
                                { "start": [150.0, 100.0], "end": [150.0, 350.0] },
                                { "start": [150.0, 350.0], "end": [-150.0, 350.0] },
                                { "start": [-150.0, 350.0], "end": [-150.0, 100.0] }
                            ],
                            "from": 100.0,
                            "to": "Height + 10"
                        },
                        {
                            "host": { "plane": BIMC_PLANE_FRONT_BACK },
                            "visible": "Length > 1200",
                            "sketch": [
                                { "start": ["-HalfLen", "Height"], "end": ["HalfLen", "Height"] },
                                { "start": ["HalfLen", "Height"], "end": ["HalfLen", "Height + 350"] },
                                { "start": ["HalfLen", "Height + 350"], "end": ["-HalfLen", "Height + 350"] },
                                { "start": ["-HalfLen", "Height + 350"], "end": ["-HalfLen", "Height"] }
                            ],
                            "from": -80.0,
                            "to": 0.0
                        },
                        {
                            "host": { "plane": BIMC_PLANE_LEFT_RIGHT },
                            "sketch": [
                                { "start": [0.0, 0.0], "end": [400.0, 0.0] },
                                { "start": [400.0, 0.0], "end": [400.0, 120.0] },
                                { "start": [400.0, 120.0], "end": [120.0, 120.0] },
                                { "start": [120.0, 120.0], "end": [120.0, 500.0] },
                                { "start": [120.0, 500.0], "end": [0.0, 500.0] },
                                { "start": [0.0, 500.0], "end": [0.0, 0.0] }
                            ],
                            "from": -40.0,
                            "to": 40.0
                        }
                    ]
                },
                "CurvedBollard": {
                    "category": "generic",
                    "parameters": [
                        { "name": "Span", "kind": "length", "value": 0.0 },
                        { "name": "Rise", "kind": "length", "value": 0.0 }
                    ],
                    "types": {
                        "Std": { "Span": 600.0, "Rise": 900.0 }
                    },
                    "planes": [
                        {
                            "guid": "11111111-2222-4333-8444-555555555501",
                            "name": "CapPlane",
                            "start": [-500.0, 0.0, 900.0],
                            "end": [500.0, 0.0, 900.0],
                            "up": [0.0, 500.0, 0.0]
                        }
                    ],
                    "forms": [
                        {
                            "host": { "plane": BIMC_PLANE_REF_LEVEL },
                            "sketch": [
                                { "start": [0.0, -150.0], "end": ["Span", -150.0] },
                                { "start": ["Span", -150.0], "end": ["Span", 150.0], "turn": 180.0 },
                                { "start": ["Span", 150.0], "end": [0.0, 150.0] },
                                { "start": [0.0, 150.0], "end": [0.0, -150.0], "turn": 180.0 }
                            ],
                            "from": 0.0,
                            "to": "Rise"
                        },
                        {
                            "host": { "plane": "11111111-2222-4333-8444-555555555501" },
                            "sketch": [{ "centre": [200.0, 0.0], "radius": 120.0 }],
                            "from": 0.0,
                            "to": 80.0
                        }
                    ]
                }
            },
            "elements": {
                "100001": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "100002": { "guid": "c-s", "category": "component", "family": "f-bench", "type": "ft-bench-s", "level": "lvl-1", "at": [0.0, 0.0] },
                "100003": { "guid": "c-l", "category": "component", "family": "f-bench", "type": "ft-bench-l", "level": "lvl-1", "at": [3000.0, 0.0] },
                "100004": { "guid": "c-b", "category": "component", "family": "f-bollard", "type": "ft-bollard-s", "level": "lvl-1", "at": [6000.0, 0.0] }
            }
        });

        let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
        assert_eq!(fresh.skipped, 0);
        assert_eq!(fresh.empty_body, 0);

        let bench = &fresh.project["families"]["BenchMultiPlane"];
        assert_eq!(bench["category"], "furniture");
        let bforms = bench["forms"].as_array().unwrap();
        assert_eq!(bforms.len(), 4, "all 4 forms (XY, void, XZ visible, YZ polygon) must survive");
        assert_eq!(bforms[1]["void"], true);
        assert_eq!(bforms[2]["visible"], "Length > 1200");
        assert_eq!(bforms[3]["host"]["plane"], BIMC_PLANE_LEFT_RIGHT);
        assert_eq!(bforms[3]["sketch"].as_array().unwrap().len(), 6);
        assert_eq!(bench["types"]["Small"]["Length"], 1000.0);
        assert_eq!(bench["types"]["Large"]["Length"], 1800.0);
        assert!(bench["types"]["Small"].get("HalfLen").is_none(), "formula param must not be set in types");

        let bollard = &fresh.project["families"]["CurvedBollard"];
        let cforms = bollard["forms"].as_array().unwrap();
        assert_eq!(cforms.len(), 2, "zero-default type-driven curved family must keep both forms");
        assert!(cforms[0]["sketch"]
            .as_array()
            .unwrap()
            .iter()
            .any(|seg| seg.get("turn").and_then(Value::as_f64) == Some(180.0)));
        assert_eq!(
            cforms[1]["host"]["plane"],
            "11111111-2222-4333-8444-555555555501"
        );
        assert_eq!(bollard["planes"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn arc183_component_baked_only_multi_type_and_multi_material_write() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "materials": [
                { "name": "Oak", "color_rgb": [165, 115, 65] },
                { "name": "Steel", "color_rgb": [140, 145, 150] }
            ],
            "family_definitions": [{
                "key": "test/baked_only",
                "name": "BakedFixture",
                "category": "OST_Furniture",
                "parameters": [],
                "types": [
                    { "key": "Small", "name": "Small", "values": {} },
                    { "key": "Big", "name": "Big", "values": {} }
                ],
                "baked": {
                    "Small": {
                        "mesh": {
                            "vertices": [[0.0,0.0,0.0],[400.0,0.0,0.0],[400.0,400.0,0.0],[0.0,400.0,0.0],[0.0,0.0,500.0]],
                            "faces": [[0,1,2,3], [0,1,4], [1,2,4], [2,3,4], [3,0,4]]
                        },
                        "material": "Oak"
                    },
                    "Big": [
                        {
                            "mesh": {
                                "vertices": [[0.0,0.0,0.0],[900.0,0.0,0.0],[0.0,600.0,0.0],[0.0,0.0,700.0]],
                                "faces": [[0,2,1], [0,1,3], [1,2,3], [2,0,3]]
                            },
                            "material": "Oak"
                        },
                        {
                            "mesh": {
                                "vertices": [[0.0,0.0,700.0],[300.0,0.0,700.0],[0.0,300.0,700.0],[0.0,0.0,900.0]],
                                "faces": [[0,2,1], [0,1,3], [1,2,3], [2,0,3]]
                            },
                            "material": "Steel"
                        }
                    ]
                }
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "c/s", "kind": "family_instance", "family_ref": "test/baked_only", "family_name": "BakedFixture", "type_name": "Small", "level": "L1", "location": [0.0, 0.0, 0.0] },
                { "sync_key": "c/b", "kind": "family_instance", "family_ref": "test/baked_only", "family_name": "BakedFixture", "type_name": "Big", "level": "L1", "location": [2000.0, 0.0, 0.0] }
            ]
        });

        let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
        assert_eq!(fresh.skipped, 0);
        assert_eq!(fresh.empty_body, 0);
        let fam = &fresh.project["families"]["BakedFixture"];
        assert_eq!(fam["category"], "furniture");
        let forms = fam["forms"].as_array().unwrap();
        assert_eq!(forms.len(), 3, "1 mesh form for Small + 2 material-split mesh forms for Big");
        assert!(forms.iter().all(|f| !f["mesh"].as_array().unwrap().is_empty()));
        assert!(forms.iter().all(|f| f["visible"].as_str().unwrap().starts_with("BimmuxTypeIndex = ")));
        // Quad face [0,1,2,3] must fan-triangulate into 2 triangles (2 + 4 = 6 triangles total for Small).
        assert!(forms.iter().any(|f| f["mesh"].as_array().unwrap().len() == 6));
        assert!(fresh.project["materials"].get("Oak").is_some());
        assert!(fresh.project["materials"].get("Steel").is_some());
    }

    #[test]
    fn property_line_follows_the_terrain_and_keeps_its_corners_on_write() {
        let project = json!({
            "format_version": 1,
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": {
                    "guid": "topo-1", "category": "toposolid", "level": "lvl-1",
                    "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 10000.0], [0.0, 10000.0]],
                    "shape": { "points": [{ "at": [0.0, 0.0], "z": 0.0 }, { "at": [10000.0, 0.0], "z": 0.0 },
                                          { "at": [10000.0, 10000.0], "z": 0.0 }, { "at": [0.0, 10000.0], "z": 0.0 },
                                          { "at": [5000.0, 0.0], "z": 600.0 }, { "at": [5000.0, 10000.0], "z": 600.0 }] }
                },
                "3": {
                    "guid": "plot-1", "category": "propertyline", "name": "Lot", "level": "lvl-1",
                    "points": [[1000.0, 1000.0], [9000.0, 1000.0], [9000.0, 9000.0], [1000.0, 9000.0]]
                }
            }
        });
        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let plot = ir["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "property_line").unwrap().clone();
        let ring = plot["boundary"].as_array().unwrap();
        let top = ring.iter().map(|p| p[2].as_f64().unwrap()).fold(f64::MIN, f64::max);
        assert!((top - 600.0).abs() < 6.0, "{ring:?}");
        assert!(ring.len() > 4, "{ring:?}");

        let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
        let written = fresh.project["elements"].as_object().unwrap().values()
            .find(|e| e["category"] == "propertyline").unwrap().clone();
        assert_eq!(written["points"].as_array().unwrap().len(), 4, "{written}");

        // BIMCraft has no arcs in a property line: an arc is written as points, not as one chord.
        let mut round = ir.clone();
        let plot = round["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["kind"] == "property_line").unwrap();
        plot["boundary"] = json!([
            { "type": "arc", "start": [0, 0, 0], "mid": [5000, 5000, 0], "end": [10000, 0, 0] },
            { "type": "line", "start": [10000, 0, 0], "end": [0, 0, 0] }
        ]);
        let fresh = convert_ir_to_bimc_project_with_diagnostics(&round, None, None).unwrap();
        let written = fresh.project["elements"].as_object().unwrap().values()
            .find(|e| e["category"] == "propertyline").unwrap().clone();
        let top = written["points"].as_array().unwrap().iter().map(|p| p[1].as_f64().unwrap()).fold(f64::MIN, f64::max);
        assert!((top - 5000.0).abs() < 1.0, "{written}");
    }

    #[test]
    fn arc183_leafless_openings_and_property_line_roundtrip() {
        let project = json!({
            "uid": 18311,
            "library": {
                "1": { "kind": "type:wall", "name": "W200", "guid": "tw-200" },
                "2": { "kind": "family", "name": "DoorOpening", "guid": "f-do" },
                "3": { "kind": "family-type", "name": "DoorOpening: 1100 x 2200", "guid": "ft-do" },
                "4": { "kind": "family", "name": "WinOpening", "guid": "f-wo" },
                "5": { "kind": "family-type", "name": "WinOpening: 1500 x 1200", "guid": "ft-wo" }
            },
            "types": {
                "wall": { "W200": { "thickness": 200.0 } },
                "floor": {},
                "door": {},
                "window": {}
            },
            "families": {
                "DoorOpening": {
                    "category": "door",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 1100.0 },
                        { "name": "Height", "kind": "length", "value": 2200.0 }
                    ],
                    "types": { "1100 x 2200": { "Width": 1100.0, "Height": 2200.0 } },
                    "forms": []
                },
                "WinOpening": {
                    "category": "window",
                    "parameters": [
                        { "name": "Width", "kind": "length", "value": 1500.0 },
                        { "name": "Height", "kind": "length", "value": 1200.0 }
                    ],
                    "types": { "1500 x 1200": { "Width": 1500.0, "Height": 1200.0 } },
                    "forms": []
                }
            },
            "elements": {
                "100001": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
                "100002": { "guid": "w-1", "category": "wall", "type": "tw-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [8000.0, 0.0], "height": 3000.0 },
                "100003": { "guid": "op-d", "category": "door", "family": "f-do", "type": "ft-do", "host": "w-1", "offset": 2000.0, "sill": 0.0, "mark": "OP-D1" },
                "100004": { "guid": "op-w", "category": "window", "family": "f-wo", "type": "ft-wo", "host": "w-1", "offset": 5500.0, "sill": 900.0, "mark": "OP-W1" },
                "100005": { "guid": "pl-1", "category": "propertyline", "name": "Lot Alpha", "level": "lvl-1", "points": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 5000.0], [0.0, 5000.0]] }
            }
        });

        let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
        assert_eq!(fresh.skipped, 0);
        assert_eq!(fresh.empty_body, 0, "leafless openings are intentionally form-less and must not trigger empty_body");

        let elems = fresh.project["elements"].as_object().unwrap();
        let door_op = elems.values().find(|e| e["category"] == "door").unwrap();
        assert!((door_op["offset"].as_f64().unwrap() - 2000.0).abs() < 1e-3);
        assert!((door_op["sill"].as_f64().unwrap() - 0.0).abs() < 1e-3);
        assert_eq!(door_op["mark"], "OP-D1");
        let win_op = elems.values().find(|e| e["category"] == "window").unwrap();
        assert!((win_op["offset"].as_f64().unwrap() - 5500.0).abs() < 1e-3);
        assert!((win_op["sill"].as_f64().unwrap() - 900.0).abs() < 1e-3);
        assert_eq!(win_op["mark"], "OP-W1");

        let pl = elems.values().find(|e| e["category"] == "propertyline").unwrap();
        assert_eq!(pl["name"], "Lot Alpha");
        assert_eq!(pl["points"].as_array().unwrap().len(), 4);
        assert!(pl.get("params").is_none(), "PropertyLine has deny_unknown_fields and no params");

        // Re-read preserves both leafless openings and the property line
        let ir2 = convert_bimc_project(&fresh.project, None, None, "internal", None, false).unwrap();
        let els2 = ir2["elements"].as_array().unwrap();
        assert_eq!(els2.iter().filter(|e| e["kind"] == "opening").count(), 2);
        let pl2 = els2.iter().find(|e| e["kind"] == "property_line").unwrap();
        assert_eq!(pl2["name"], "Lot Alpha");
        assert!((pl2["area_m2"].as_f64().unwrap() - 50.0).abs() < 1e-3);
    }

    #[test]
    fn arc183_write_safety_net_reports_dropped_and_empty_body_elements() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "test/unbuilt",
                "name": "UnbuiltFam",
                "category": "OST_GenericModel",
                "parametric": {
                    "forms": [{ "id": "f0", "kind": "unsupported_custom_form" }]
                }
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "wid/1", "kind": "custom_widget", "location": [0.0, 0.0, 0.0] },
                { "sync_key": "wid/2", "kind": "custom_widget", "location": [500.0, 0.0, 0.0] },
                {
                    "sync_key": "op/orphan",
                    "kind": "opening",
                    "host_sync_key": "wall/does_not_exist",
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [1000.0, 0.0, 0.0] },
                        { "type": "line", "start": [1000.0, 0.0, 0.0], "end": [1000.0, 0.0, 2000.0] },
                        { "type": "line", "start": [1000.0, 0.0, 2000.0], "end": [0.0, 0.0, 2000.0] },
                        { "type": "line", "start": [0.0, 0.0, 2000.0], "end": [0.0, 0.0, 0.0] }
                    ]
                },
                {
                    "sync_key": "comp/empty",
                    "kind": "family_instance",
                    "family_ref": "test/unbuilt",
                    "family_name": "UnbuiltFam",
                    "type_name": "Default",
                    "level": "L1",
                    "location": [0.0, 0.0, 0.0]
                }
            ]
        });

        let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
        assert_eq!(res.skipped, 3);
        assert_eq!(res.empty_body, 1);

        let dropped_widget = res
            .diagnostics
            .iter()
            .find(|d| {
                d["code"] == "BIMCRAFT_WRITE_ELEMENTS_DROPPED"
                    && d["metrics"]["kind"] == "custom_widget"
            })
            .expect("must report dropped custom_widget elements");
        assert_eq!(dropped_widget["metrics"]["count"], 2);
        assert_eq!(
            dropped_widget["metrics"]["sample_sync_keys"],
            json!(["wid/1", "wid/2"])
        );

        let dropped_op = res
            .diagnostics
            .iter()
            .find(|d| {
                d["code"] == "BIMCRAFT_WRITE_ELEMENTS_DROPPED" && d["metrics"]["kind"] == "opening"
            })
            .expect("must report dropped orphan opening");
        assert_eq!(dropped_op["metrics"]["count"], 1);
        assert_eq!(
            dropped_op["metrics"]["sample_sync_keys"],
            json!(["op/orphan"])
        );

        let empty_comp = res
            .diagnostics
            .iter()
            .find(|d| {
                d["code"] == "BIMCRAFT_WRITE_ELEMENTS_EMPTY_BODY"
                    && d["metrics"]["kind"] == "family_instance"
            })
            .expect("must report bodyless family_instance");
        assert_eq!(empty_comp["metrics"]["count"], 1);
        assert_eq!(
            empty_comp["metrics"]["sample_sync_keys"],
            json!(["comp/empty"])
        );
    }
    #[test]
    fn arc183_curtain_patterns_and_wall_edits_roundtrip_without_base() {
        let project = json!({
            "uid": 18310,
            "library": {
                "1": { "kind": "type:wall", "name": "CW", "guid": "cw-g" },
                "2": { "kind": "type:mullion", "name": "Thin", "guid": "m-thin" },
                "3": { "kind": "type:mullion", "name": "Wide", "guid": "m-wide" },
                "4": { "kind": "type:cornermullion", "name": "Corner", "guid": "m-corner" },
                "5": { "kind": "type:curtainpanel", "name": "Glazed", "guid": "p-g" },
                "6": { "kind": "type:curtainpanel", "name": "Solid", "guid": "p-s" },
                "7": { "kind": "material", "name": "Steel", "guid": "mat-s" }
            },
            "materials": { "Steel": { "color": [120, 120, 120] } },
            "types": {
                "mullion": {
                    "Thin": { "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 }, "offset_x": 0.0, "offset_y": 0.0, "material": "mat-s" },
                    "Wide": { "profile": { "kind": "rectangular", "width": 90.0, "depth": 150.0 }, "offset_x": 12.0, "offset_y": 0.0, "material": "mat-s" }
                },
                "corner_mullion": {
                    "Corner": { "profile": { "kind": "rectangular", "width": 150.0, "depth": 150.0 }, "offset_x": 50.0, "offset_y": 50.0, "rotation": 45.0, "material": "mat-s" }
                },
                "curtain_panel": {
                    "Glazed": { "thickness": 24.0, "offset": 0.0, "material": "" },
                    "Solid": { "thickness": 24.0, "offset": 0.0, "material": "mat-s" }
                },
                "wall": { "CW": { "thickness": 150.0, "curtain": {
                    "columns": { "segments": [1000.0, 2000.0], "fit": "flexible", "justify": "start" },
                    "rows": { "segments": [3000.0], "fit": "flexible", "justify": "start" },
                    "panels": [["p-g", "p-s"]],
                    "vertical": [[{ "type": "m-thin" }, { "type": "m-wide" }]],
                    "horizontal": [[{ "type": "m-thin" }, null]],
                    "borders": { "left": { "type": "m-thin" }, "right": { "type": "m-wide" }, "bottom": null, "top": null },
                    "continuous": "vertical", "min_panel": 5.0, "corner": "m-corner"
                } } }
            },
            "elements": {
                "10": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
                "11": {
                    "guid": "w-edited", "category": "wall", "type": "cw-g", "level": "l1",
                    "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3000.0, "location": "exterior-finish",
                    "curtain": {
                        "removed": [{ "part": "vertical", "column": 1, "row": 0 }],
                        "parts": [{ "id": 77, "guid": "part-1", "at": { "part": "panel", "column": 2, "row": 0 }, "type": "p-s" }]
                    }
                }
            }
        });
        let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        // Through text, as between two processes.
        let mut ir: Value = serde_json::from_str(&serde_json::to_string(&ir).unwrap()).unwrap();
        let out = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap().project;
        let guid = |kind: &str, name: &str| {
            let lib = out["library"].as_object().unwrap();
            lib.values().find(|e| e["kind"] == kind && e["name"] == name).unwrap()["guid"].clone()
        };
        let layout = &out["types"]["wall"]["CW"]["curtain"];
        assert_eq!(layout["vertical"][0][1]["type"], guid("type:mullion", "Wide"));
        assert_eq!(layout["panels"][0][1], guid("type:curtainpanel", "Solid"));
        assert_eq!(layout["corner"], guid("type:cornermullion", "Corner"));
        assert!(layout["horizontal"][0][1].is_null());
        assert_eq!(layout["min_panel"], 5.0);
        assert_eq!(out["types"]["mullion"]["Wide"]["offset_x"], 12.0);
        assert_eq!(out["types"]["corner_mullion"]["Corner"]["rotation"], 45.0);
        assert_eq!(out["types"]["corner_mullion"]["Corner"]["material"], guid("material", "Steel"));

        let edits = |p: &Value| {
            p["elements"].as_object().unwrap().values().find(|e| e["category"] == "wall").unwrap()["curtain"].clone()
        };
        let got = edits(&out);
        assert_eq!(got["removed"], json!([{ "part": "vertical", "column": 1, "row": 0 }]));
        assert_eq!(got["parts"][0]["type"], guid("type:curtainpanel", "Solid"));
        assert!(got["parts"][0].get("id").is_none());

        // A grid changed in the IR no longer fits the edits: they are left out, and the writer says so.
        let wall = ir["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["kind"] == "wall").unwrap();
        wall["curtain"]["columns"] = json!([3000.0, 3000.0]);
        let changed = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
        assert!(edits(&changed.project).is_null());
        assert!(changed.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_CURTAIN_EDITS_DROPPED"));
    }

    #[test]
    fn curtain_part_parameters_prefix_roundtrip() {
        let project = json!({
            "uid": 18311,
            "library": {
                "1": { "kind": "type:wall", "name": "CW", "guid": "cw-g" },
                "2": { "kind": "type:wall", "name": "Basic", "guid": "basic-g" },
                "3": { "kind": "type:mullion", "name": "M50", "guid": "m-50" },
                "4": { "kind": "type:curtainpanel", "name": "Glazed", "guid": "p-g" },
                "5": { "kind": "parameter", "name": "RUS_Wall", "guid": "par-wall" },
                "6": { "kind": "parameter", "name": "mullion__RUS_Name", "guid": "par-m-name" },
                "7": { "kind": "parameter", "name": "mullion__RUS_Stage", "guid": "par-m-stage" },
                "8": { "kind": "parameter", "name": "panel__RUS_Name", "guid": "par-p-name" },
                "9": { "kind": "parameter", "name": "panel__RUS_Exterior", "guid": "par-p-ext" },
                "13": { "kind": "parameter", "name": "panel__Solid 24__RUS_Name", "guid": "par-pt-solid-name" },
                "14": { "kind": "parameter", "name": "panel__Solid 24__RUS_Fire", "guid": "par-pt-solid-fire" },
                "15": { "kind": "parameter", "name": "panel__System Panel_ Glazed__RUS_Code", "guid": "par-pt-colon-code" }
            },
            "parameters": {
                "RUS_Wall": { "kind": "text", "scope": "instance", "categories": ["wall"] },
                "mullion__RUS_Name": { "kind": "text", "scope": "instance", "categories": ["wall"] },
                "mullion__RUS_Stage": { "kind": "number", "scope": "instance", "categories": ["wall"] },
                "panel__RUS_Name": { "kind": "text", "scope": "instance", "categories": ["wall"] },
                "panel__RUS_Exterior": { "kind": "yesno", "scope": "instance", "categories": ["wall"] },
                "panel__Solid 24__RUS_Name": { "kind": "text", "scope": "instance", "categories": ["wall"] },
                "panel__Solid 24__RUS_Fire": { "kind": "yesno", "scope": "instance", "categories": ["wall"] },
                "panel__System Panel_ Glazed__RUS_Code": { "kind": "text", "scope": "instance", "categories": ["wall"] }
            },
            "types": {
                "mullion": { "M50": { "profile": { "kind": "rectangular", "width": 50.0, "depth": 100.0 }, "offset_x": 0.0, "offset_y": 0.0 } },
                "curtain_panel": {
                    "Glazed": { "thickness": 24.0, "offset": 0.0 },
                    "Solid 24": { "thickness": 24.0, "offset": 0.0 },
                    "System Panel: Glazed": { "thickness": 24.0, "offset": 0.0 }
                },
                "wall": {
                    "Basic": { "thickness": 200.0 },
                    "CW": { "thickness": 100.0, "curtain": {
                        "columns": { "segments": [1500.0], "fit": "flexible", "justify": "start" },
                        "rows": { "segments": [3000.0], "fit": "flexible", "justify": "start" },
                        "panels": [["p-g"]],
                        "vertical": [[{"type": "m-50"}]],
                        "horizontal": [[{"type": "m-50"}]],
                        "borders": { "left": {"type": "m-50"}, "right": {"type": "m-50"}, "bottom": {"type": "m-50"}, "top": {"type": "m-50"} }
                    }}
                }
            },
            "elements": {
                "10": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
                "11": {
                    "guid": "w-cw", "category": "wall", "type": "cw-g", "level": "l1",
                    "start": [0.0, 0.0], "end": [3000.0, 0.0], "height": 3000.0, "location": "exterior-finish",
                    "curtain": { "removed": [{ "part": "horizontal", "column": 0, "row": 0 }] },
                    "params": {
                        "par-wall": "Storefront A",
                        "par-m-name": "Mullion Al",
                        "par-m-stage": 2,
                        "par-p-name": "Double Glazing",
                        "par-p-ext": true,
                        "par-pt-solid-name": "Solid Panel",
                        "par-pt-solid-fire": true,
                        "par-pt-colon-code": "GL-01"
                    }
                },
                "12": {
                    "guid": "w-plain", "category": "wall", "type": "basic-g", "level": "l1",
                    "start": [0.0, 5000.0], "end": [3000.0, 5000.0], "height": 3000.0,
                    "params": {
                        "par-wall": "Plain Wall",
                        "par-m-name": "KeptOnPlainWall",
                        "par-pt-solid-name": "KeptByTypeOnPlainWall"
                    }
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        let walls: Vec<&Value> = ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "wall")
            .collect();
        let cw = walls.iter().find(|w| w["type_name"] == "CW").unwrap();
        let plain = walls.iter().find(|w| w["type_name"] == "Basic").unwrap();

        // Prefixed params go into curtain.mullion_parameters / panel_parameters / panel_parameters_by_type without prefix, NOT wall parameters.
        assert_eq!(cw["parameters"]["RUS_Wall"], "Storefront A");
        assert!(cw["parameters"].get("mullion__RUS_Name").is_none());
        assert!(cw["parameters"].get("panel__RUS_Name").is_none());
        assert!(cw["parameters"].get("panel__Solid 24__RUS_Name").is_none());
        assert_eq!(
            cw["curtain"]["mullion_parameters"]["RUS_Name"],
            "Mullion Al"
        );
        assert_eq!(cw["curtain"]["mullion_parameters"]["RUS_Stage"], 2);
        assert_eq!(
            cw["curtain"]["panel_parameters"]["RUS_Name"],
            "Double Glazing"
        );
        assert_eq!(cw["curtain"]["panel_parameters"]["RUS_Exterior"], true);
        assert_eq!(
            cw["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Name"],
            "Solid Panel"
        );
        assert_eq!(
            cw["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Fire"],
            true
        );
        assert_eq!(
            cw["curtain"]["panel_parameters_by_type"]["System Panel: Glazed"]["RUS_Code"],
            "GL-01"
        );

        // Non-curtain wall does not split mullion__ or panel__ prefixes.
        assert_eq!(plain["parameters"]["mullion__RUS_Name"], "KeptOnPlainWall");
        assert_eq!(
            plain["parameters"]["panel__Solid 24__RUS_Name"],
            "KeptByTypeOnPlainWall"
        );

        // Edit curtain part parameters in IR, then bimcraft write -> keeps prefixes, registers params, keeps curtain edits!
        let cw_mut = ir["elements"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|e| e["kind"] == "wall" && e["type_name"] == "CW")
            .unwrap();
        cw_mut["curtain"]["mullion_parameters"]["RUS_Name"] = json!("Mullion Al Rev2");
        cw_mut["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Name"] =
            json!("Solid Panel Rev2");

        let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
        assert!(
            !written
                .diagnostics
                .iter()
                .any(|d| d["code"] == "BIMCRAFT_PARAM_UNSUPPORTED"),
            "unexpected unsupported param warning: {:?}",
            written.diagnostics
        );
        assert!(
            !written
                .diagnostics
                .iter()
                .any(|d| d["code"] == "BIMCRAFT_CURTAIN_EDITS_DROPPED"),
            "editing part params must not drop curtain edits: {:?}",
            written.diagnostics
        );

        let proj_params = written.project["parameters"].as_object().unwrap();
        assert!(proj_params.contains_key("mullion__RUS_Name"));
        assert!(proj_params.contains_key("mullion__RUS_Stage"));
        assert!(proj_params.contains_key("panel__RUS_Name"));
        assert!(proj_params.contains_key("panel__RUS_Exterior"));
        assert!(proj_params.contains_key("panel__Solid 24__RUS_Name"));
        assert!(proj_params.contains_key("panel__Solid 24__RUS_Fire"));
        assert!(proj_params.contains_key("panel__System Panel_ Glazed__RUS_Code"));

        // BIMCraft refuses to open a file with any other parameter name.
        assert!(proj_params.keys().all(|k| is_bimcraft_nameable(k)));

        let out_cw = written.project["elements"]
            .as_object()
            .unwrap()
            .values()
            .find(|e| e["category"] == "wall" && e.get("curtain").is_some())
            .unwrap();
        assert_eq!(out_cw["params"]["mullion__RUS_Name"], "Mullion Al Rev2");
        assert_eq!(out_cw["params"]["panel__RUS_Name"], "Double Glazing");
        assert_eq!(out_cw["params"]["panel__RUS_Exterior"], true);
        assert_eq!(
            out_cw["params"]["panel__Solid 24__RUS_Name"],
            "Solid Panel Rev2"
        );
        assert_eq!(out_cw["params"]["panel__Solid 24__RUS_Fire"], true);
        assert_eq!(
            out_cw["params"]["panel__System Panel_ Glazed__RUS_Code"],
            "GL-01"
        );

        // Read back again -> identical IR curtain part parameters!
        let ir2 =
            convert_bimc_project(&written.project, None, None, "internal", None, false).unwrap();
        let cw2 = ir2["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["kind"] == "wall" && e["type_name"] == "CW")
            .unwrap();
        assert_eq!(
            cw2["curtain"]["mullion_parameters"]["RUS_Name"],
            "Mullion Al Rev2"
        );
        assert_eq!(cw2["curtain"]["mullion_parameters"]["RUS_Stage"], 2);
        assert_eq!(
            cw2["curtain"]["panel_parameters"]["RUS_Name"],
            "Double Glazing"
        );
        assert_eq!(cw2["curtain"]["panel_parameters"]["RUS_Exterior"], true);
        assert_eq!(
            cw2["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Name"],
            "Solid Panel Rev2"
        );
        assert_eq!(
            cw2["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Fire"],
            true
        );
        assert_eq!(
            cw2["curtain"]["panel_parameters_by_type"]["System Panel: Glazed"]["RUS_Code"],
            "GL-01"
        );
        assert_eq!(cw2["parameters"]["RUS_Wall"], "Storefront A");
    }
}
