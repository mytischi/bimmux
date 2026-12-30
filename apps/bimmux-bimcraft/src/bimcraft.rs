use crate::curtain::{grid_plane_offset, middle_offset, CellFamilies, CurtainPlan, CurtainTypes};
use crate::json_mut::{array_mut, object_mut};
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

fn attach_bimc_room_bounding(obj: &mut Map<String, Value>, el: &Value) {
    if el.get("room_bounding").and_then(Value::as_bool) == Some(false) {
        obj.insert("room_bounding".to_string(), json!(false));
    }
}

fn apply_ir_room_bounding_to_bimc(rec: &mut Map<String, Value>, el: &Value) {
    if el.get("room_bounding").and_then(Value::as_bool) == Some(false) {
        rec.insert("room_bounding".to_string(), json!(false));
    } else {
        rec.remove("room_bounding");
    }
}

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
            drawings,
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
            let mut ir = convert_bimc_file_with_drawings(
                file,
                map_opt,
                origin,
                id_filter.as_ref(),
                *include_unused_families,
                *drawings,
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
                let schema_ver = ir
                    .get("schema_version")
                    .and_then(Value::as_str)
                    .unwrap_or("0.3");
                if json_mode {
                    let mut summary = Map::new();
                    let ok = verify_report.as_ref().is_none_or(|r| r.passed);
                    summary.insert("ok".to_string(), json!(ok));
                    summary.insert("out".to_string(), json!(out_path.display().to_string()));
                    summary.insert("schema_version".to_string(), json!(schema_ver));
                    summary.insert("elements".to_string(), json!(el_count));
                    summary.insert("family_definitions".to_string(), json!(fam_count));
                    summary.insert("system_types".to_string(), json!(sys_count));
                    if let Some(drw) = ir.get("drawings").and_then(Value::as_object) {
                        let v_cnt = drw.get("views").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                        let i_cnt = drw.get("items").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                        let t_cnt = ir.get("annotation_types").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                        summary.insert("drawing_views".to_string(), json!(v_cnt));
                        summary.insert("drawing_items".to_string(), json!(i_cnt));
                        summary.insert("annotation_types".to_string(), json!(t_cnt));
                    }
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
                    println!("{}", Value::Object(summary));
                } else {
                    println!(
                        "Wrote IR v{} -> {} ({} elements, {} family definitions, {} system types, {} warnings)",
                        schema_ver,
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
                        json!({
                            "ok": rep.passed,
                            "verify": rep,
                        })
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
            prune_drawings,
        } => run_bimcraft_write(
            out,
            input.as_deref(),
            base.as_deref(),
            *plain_json,
            name.as_deref(),
            *no_annotations,
            *prune_drawings,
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

/// Result of converting a BIMCraft wall's `profile` (`Vec<Vec<[along, up]>>` in mm)
/// into a closed 3D Scene/BIM IR `wall.profile` curve loop.
enum BimcWallProfileResult {
    None,
    Curves(Vec<Value>),
    Unsupported {
        reason: String,
        loop_count: Option<usize>,
    },
}

fn clean_profile_coord(v: f64) -> f64 {
    if v.abs() < 1e-9 { 0.0 } else { v }
}

fn polygon_signed_area_2d(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum * 0.5
}

fn cross_2d(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

fn on_segment_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    let eps = 1e-6;
    p[0] >= a[0].min(b[0]) - eps
        && p[0] <= a[0].max(b[0]) + eps
        && p[1] >= a[1].min(b[1]) - eps
        && p[1] <= a[1].max(b[1]) + eps
}

fn segments_intersect_2d(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let eps = 1e-6;
    let d1 = cross_2d(a, b, c);
    let d2 = cross_2d(a, b, d);
    let d3 = cross_2d(c, d, a);
    let d4 = cross_2d(c, d, b);

    if ((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps))
        && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps))
    {
        return true;
    }
    let ab_len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-9);
    let cd_len = (d[0] - c[0]).hypot(d[1] - c[1]).max(1e-9);
    if (d1 / ab_len).abs() <= eps && on_segment_2d(c, a, b) {
        return true;
    }
    if (d2 / ab_len).abs() <= eps && on_segment_2d(d, a, b) {
        return true;
    }
    if (d3 / cd_len).abs() <= eps && on_segment_2d(a, c, d) {
        return true;
    }
    if (d4 / cd_len).abs() <= eps && on_segment_2d(b, c, d) {
        return true;
    }
    false
}

fn loop_self_intersects_2d(pts: &[[f64; 2]]) -> bool {
    let n = pts.len();
    if n < 4 {
        return false;
    }
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = pts[j];
            let d = pts[(j + 1) % n];
            if segments_intersect_2d(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

/// Convert a BIMCraft `Wall.profile` (`[[[along, up], ...], ...]` in mm along the wall's
/// `start -> end` direction and up from `base_z = level_elev + base_offset`) into a closed
/// 3D IR `wall.profile` curve loop in the wall's vertical plane.
fn convert_bimc_wall_profile(
    el: &Value,
    start: [f64; 2],
    end: [f64; 2],
    arc_deg: f64,
    base_z: f64,
    origin_shift: [f64; 3],
) -> BimcWallProfileResult {
    let Some(raw_profile) = el.get("profile").filter(|v| !v.is_null()) else {
        return BimcWallProfileResult::None;
    };
    let Some(loops) = raw_profile.as_array() else {
        return BimcWallProfileResult::Unsupported {
            reason: "profile is not an array of loops".to_string(),
            loop_count: None,
        };
    };
    if loops.is_empty() {
        return BimcWallProfileResult::None;
    }

    if Arc2d::from_start_end_turn(start, end, arc_deg).is_some() || arc_deg.abs() > 1e-4 {
        return BimcWallProfileResult::Unsupported {
            reason: "curved wall cannot carry a planar wall profile".to_string(),
            loop_count: Some(loops.len()),
        };
    }
    if el
        .get("slant")
        .and_then(Value::as_f64)
        .is_some_and(|s| s.is_finite() && s.abs() > 1e-6)
    {
        return BimcWallProfileResult::Unsupported {
            reason: "slanted wall cannot carry a vertical wall profile".to_string(),
            loop_count: Some(loops.len()),
        };
    }

    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let wall_len = dx.hypot(dy);
    if !wall_len.is_finite() || wall_len < 1e-3 {
        return BimcWallProfileResult::Unsupported {
            reason: "wall has zero or degenerate length".to_string(),
            loop_count: Some(loops.len()),
        };
    }
    let ux = dx / wall_len;
    let uy = dy / wall_len;

    if loops.len() > 1 {
        return BimcWallProfileResult::Unsupported {
            reason: format!(
                "profile has {} loops (inner opening loops are not supported by single-loop IR wall.profile)",
                loops.len()
            ),
            loop_count: Some(loops.len()),
        };
    }

    let Some(outer_raw) = loops.first().and_then(Value::as_array) else {
        return BimcWallProfileResult::Unsupported {
            reason: "outer profile loop is not an array of [along, up] vertices".to_string(),
            loop_count: Some(loops.len()),
        };
    };

    let mut raw_pts: Vec<[f64; 2]> = Vec::with_capacity(outer_raw.len());
    for item in outer_raw {
        if item.is_object() {
            return BimcWallProfileResult::Unsupported {
                reason: "unsupported segment type in profile loop (only [along, up] polyline vertices are supported)"
                    .to_string(),
                loop_count: Some(1),
            };
        }
        let Some(pair) = item.as_array() else {
            return BimcWallProfileResult::Unsupported {
                reason: "invalid vertex in profile loop (expected [along, up] array)".to_string(),
                loop_count: Some(1),
            };
        };
        if pair.len() != 2 {
            return BimcWallProfileResult::Unsupported {
                reason: format!(
                    "invalid vertex with {} entries in profile loop (expected [along, up])",
                    pair.len()
                ),
                loop_count: Some(1),
            };
        }
        let (Some(along), Some(up)) = (
            pair[0].as_f64().filter(|v| v.is_finite()),
            pair[1].as_f64().filter(|v| v.is_finite()),
        ) else {
            return BimcWallProfileResult::Unsupported {
                reason: "non-finite or non-numeric coordinate in profile loop".to_string(),
                loop_count: Some(1),
            };
        };
        raw_pts.push([along, up]);
    }

    let mut clean: Vec<[f64; 2]> = Vec::with_capacity(raw_pts.len());
    for p in raw_pts {
        if let Some(&last) = clean.last() {
            if (p[0] - last[0]).hypot(p[1] - last[1]) < 1e-3 {
                continue;
            }
        }
        clean.push(p);
    }
    if let [first, .., last] = clean[..] {
        if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
            clean.pop();
        }
    }

    if clean.len() < 3 {
        return BimcWallProfileResult::Unsupported {
            reason: format!(
                "degenerate profile loop with {} unique vertices (need at least 3)",
                clean.len()
            ),
            loop_count: Some(1),
        };
    }
    if polygon_signed_area_2d(&clean).abs() <= 1.0 {
        return BimcWallProfileResult::Unsupported {
            reason: "degenerate profile loop encloses zero area".to_string(),
            loop_count: Some(1),
        };
    }
    if loop_self_intersects_2d(&clean) {
        return BimcWallProfileResult::Unsupported {
            reason: "profile loop self-intersects".to_string(),
            loop_count: Some(1),
        };
    }

    let to_pt3 = |p: [f64; 2]| -> [f64; 3] {
        [
            clean_profile_coord(start[0] + ux * p[0] - origin_shift[0]),
            clean_profile_coord(start[1] + uy * p[0] - origin_shift[1]),
            clean_profile_coord(base_z + p[1] - origin_shift[2]),
        ]
    };

    let mut curves: Vec<Value> = Vec::with_capacity(clean.len());
    for i in 0..clean.len() {
        let p_a = clean[i];
        let p_b = clean[(i + 1) % clean.len()];
        let seg_len = (p_b[0] - p_a[0]).hypot(p_b[1] - p_a[1]);
        if !seg_len.is_finite() || seg_len < 1.0 {
            return BimcWallProfileResult::Unsupported {
                reason: format!(
                    "profile loop has segment shorter than 1.0 mm ({:.3} mm)",
                    seg_len
                ),
                loop_count: Some(1),
            };
        }
        let a = to_pt3(p_a);
        let b = to_pt3(p_b);
        if !a.iter().all(|v| v.is_finite()) || !b.iter().all(|v| v.is_finite()) {
            return BimcWallProfileResult::Unsupported {
                reason: "non-finite 3D coordinate computed for profile loop".to_string(),
                loop_count: Some(1),
            };
        }
        curves.push(json!({
            "type": "line",
            "start": a,
            "end": b,
        }));
    }

    BimcWallProfileResult::Curves(curves)
}

/// Derive horizontal start/end points and height (mm) from a profile-only IR wall
/// when `curve` is omitted.
fn derive_wall_span_from_profile(
    profile_val: Option<&Value>,
    unit_scale: f64,
) -> Option<([f64; 3], [f64; 3], f64)> {
    let segs = profile_val?.as_array()?;
    if segs.len() < 3 {
        return None;
    }
    let mut pts: Vec<[f64; 3]> = Vec::with_capacity(segs.len());
    for seg in segs {
        let p = read_point3_mm(seg.get("start"), unit_scale)?;
        if !p.iter().all(|v| v.is_finite()) {
            return None;
        }
        pts.push(p);
    }
    let mut best_a = pts[0];
    let mut best_b = pts[0];
    let mut best_d2 = 0.0f64;
    for i in 0..pts.len() {
        for j in (i + 1)..pts.len() {
            let dx = pts[j][0] - pts[i][0];
            let dy = pts[j][1] - pts[i][1];
            let d2 = dx * dx + dy * dy;
            if d2 > best_d2 {
                best_d2 = d2;
                best_a = pts[i];
                best_b = pts[j];
            }
        }
    }
    let d = best_d2.sqrt();
    if !d.is_finite() || d < 1.0 {
        return None;
    }
    let ux = (best_b[0] - best_a[0]) / d;
    let uy = (best_b[1] - best_a[1]) / d;
    let mut s_min = f64::INFINITY;
    let mut s_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    for p in &pts {
        let s = (p[0] - best_a[0]) * ux + (p[1] - best_a[1]) * uy;
        s_min = s_min.min(s);
        s_max = s_max.max(s);
        z_min = z_min.min(p[2]);
        z_max = z_max.max(p[2]);
    }
    let start = [
        clean_profile_coord(best_a[0] + ux * s_min),
        clean_profile_coord(best_a[1] + uy * s_min),
        clean_profile_coord(z_min),
    ];
    let end = [
        clean_profile_coord(best_a[0] + ux * s_max),
        clean_profile_coord(best_a[1] + uy * s_max),
        clean_profile_coord(z_min),
    ];
    let height = (z_max - z_min).max(100.0);
    Some((start, end, height))
}

struct IrWallProfileWriteCtx<'a> {
    start: [f64; 3],
    end: [f64; 3],
    arc_deg: f64,
    slant_deg: f64,
    is_curtain: bool,
    base_z: f64,
    unit_scale: f64,
    rec: &'a Map<String, Value>,
}

/// Project a closed 3D IR `wall.profile` curve loop back into BIMCraft's 2D `[along, up]` mm
/// outer loop, validating all BIMCraft `Model::check` invariants so the written `.bimc` stays valid.
fn convert_ir_wall_profile_to_bimc(
    raw_profile: &Value,
    ctx: &IrWallProfileWriteCtx<'_>,
) -> Result<Vec<[f64; 2]>, String> {
    if ctx.arc_deg.abs() > 1e-4 {
        return Err("curved wall cannot carry a profile in BIMCraft".to_string());
    }
    let rec_slant = ctx
        .rec
        .get("slant")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    if ctx.slant_deg.abs() > 1e-6 || rec_slant.abs() > 1e-6 {
        return Err("slanted wall cannot carry a profile in BIMCraft".to_string());
    }
    if ctx.rec.get("panel_of").is_some_and(|v| !v.is_null()) {
        return Err("curtain panel wall cannot carry a profile in BIMCraft".to_string());
    }
    if !ctx.is_curtain
        && (ctx.rec.get("attach_top").is_some_and(|v| !v.is_null())
            || ctx.rec.get("attach_base").is_some_and(|v| !v.is_null()))
    {
        return Err("attached non-curtain wall cannot carry a profile in BIMCraft".to_string());
    }

    let dx = ctx.end[0] - ctx.start[0];
    let dy = ctx.end[1] - ctx.start[1];
    let wall_len = dx.hypot(dy);
    if !wall_len.is_finite() || wall_len < 1.0 {
        return Err("wall has zero or degenerate length".to_string());
    }
    let ux = dx / wall_len;
    let uy = dy / wall_len;
    let nx = -uy;
    let ny = ux;

    let Some(segs) = raw_profile.as_array() else {
        return Err("profile is not an array of curve segments".to_string());
    };
    if segs.is_empty() {
        return Err("profile curve loop is empty".to_string());
    }

    let mut pairs: Vec<([f64; 3], [f64; 3])> = Vec::with_capacity(segs.len());
    for (idx, seg) in segs.iter().enumerate() {
        let Some(obj) = seg.as_object() else {
            return Err(format!("profile segment {} is not a curve object", idx));
        };
        let seg_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if !seg_type.eq_ignore_ascii_case("line") {
            return Err(format!(
                "unsupported curve segment type '{}' in wall profile (BIMCraft wall profiles only support line segments)",
                seg_type
            ));
        }
        let (Some(p0), Some(p1)) = (
            read_point3_mm(obj.get("start"), ctx.unit_scale),
            read_point3_mm(obj.get("end"), ctx.unit_scale),
        ) else {
            return Err(format!(
                "profile segment {} has invalid start or end coordinates",
                idx
            ));
        };
        if !p0.iter().all(|v| v.is_finite()) || !p1.iter().all(|v| v.is_finite()) {
            return Err(format!("profile segment {} has non-finite coordinates", idx));
        }
        pairs.push((p0, p1));
    }

    for i in 0..pairs.len() {
        let next = (i + 1) % pairs.len();
        let a = pairs[i].1;
        let b = pairs[next].0;
        let gap = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
        if gap > 5.0 {
            return Err(format!(
                "profile curve loop is not closed (gap {:.1} mm between segments {} and {})",
                gap, i, next
            ));
        }
    }

    let mut pts2: Vec<[f64; 2]> = Vec::with_capacity(pairs.len());
    for (idx, (p, _)) in pairs.iter().enumerate() {
        let rx = p[0] - ctx.start[0];
        let ry = p[1] - ctx.start[1];
        let perp = (rx * nx + ry * ny).abs();
        if perp > 5.0 {
            return Err(format!(
                "profile vertex {} lies {:.1} mm off the wall plane",
                idx, perp
            ));
        }
        let mut along = clean_profile_coord(rx * ux + ry * uy);
        if (along - wall_len).abs() < 1e-6 {
            along = wall_len;
        }
        let up = clean_profile_coord(p[2] - ctx.base_z);
        if let Some(&last) = pts2.last() {
            if (along - last[0]).hypot(up - last[1]) < 1e-3 {
                continue;
            }
        }
        pts2.push([along, up]);
    }
    if let [first, .., last] = pts2[..] {
        if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
            pts2.pop();
        }
    }

    if pts2.len() < 3 {
        return Err(format!(
            "degenerate profile loop with {} unique vertices (need at least 3)",
            pts2.len()
        ));
    }
    if polygon_signed_area_2d(&pts2).abs() <= 1.0 {
        return Err("degenerate profile loop encloses zero area".to_string());
    }
    if loop_self_intersects_2d(&pts2) {
        return Err("profile loop self-intersects".to_string());
    }

    let mut s_min = f64::INFINITY;
    let mut s_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    for p in &pts2 {
        s_min = s_min.min(p[0]);
        s_max = s_max.max(p[0]);
        z_min = z_min.min(p[1]);
    }
    // BIMCraft `Model::check` enforces TOL = 1.0 mm on both horizontal extent [0, length] and base z = 0.
    if s_min.abs() > 1.0 || (s_max - wall_len).abs() > 1.0 {
        return Err(format!(
            "profile spans [{:.1}, {:.1}] mm along wall instead of [0, {:.1}] mm",
            s_min, s_max, wall_len
        ));
    }
    if z_min.abs() > 1.0 {
        return Err(format!(
            "profile lowest point is {:.1} mm above wall base (BIMCraft requires 0 mm)",
            z_min
        ));
    }

    Ok(pts2)
}

fn base_profile_fits_wall_length(raw_profile: &Value, wall_len: f64) -> bool {
    let Some(outer) = raw_profile
        .as_array()
        .and_then(|loops| loops.first())
        .and_then(Value::as_array)
    else {
        return false;
    };
    let mut s_min = f64::INFINITY;
    let mut s_max = f64::NEG_INFINITY;
    for pt in outer {
        let Some(s) = pt
            .as_array()
            .and_then(|a| a.first())
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        else {
            return false;
        };
        s_min = s_min.min(s);
        s_max = s_max.max(s);
    }
    s_min.is_finite() && s_max.is_finite() && s_min.abs() <= 1.0 && (s_max - wall_len).abs() <= 1.0
}

fn base_profile_incompatibility_reason(
    base_prof: &Value,
    arc_deg: f64,
    slant_deg: f64,
    is_curtain: bool,
    bimc_len: f64,
    rec: &Map<String, Value>,
) -> Option<&'static str> {
    if arc_deg.abs() > 1e-4 || slant_deg.abs() > 1e-6 {
        Some("curved or slanted wall cannot retain --base profile")
    } else if rec.get("panel_of").is_some_and(|v| !v.is_null()) {
        Some("curtain panel wall cannot retain --base profile")
    } else if !is_curtain
        && (rec.get("attach_top").is_some_and(|v| !v.is_null())
            || rec.get("attach_base").is_some_and(|v| !v.is_null()))
    {
        Some("attached non-curtain wall cannot retain --base profile")
    } else if !base_profile_fits_wall_length(base_prof, bimc_len) {
        Some("wall length changed and no longer matches --base profile span")
    } else {
        None
    }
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
    if let [first, .., last] = clean[..] {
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

fn clean_polygon_ring_2d(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut clean: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if let Some(&last) = clean.last() {
            if (p[0] - last[0]).hypot(p[1] - last[1]) < 1e-4 {
                continue;
            }
        }
        clean.push(p);
    }
    if let [first, .., last] = clean[..] {
        if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-4 {
            clean.pop();
        }
    }
    clean
}

fn point_to_segment_dist_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-12 {
        return (p[0] - a[0]).hypot(p[1] - a[1]);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
    let px = a[0] + t * dx;
    let py = a[1] + t * dy;
    (p[0] - px).hypot(p[1] - py)
}

/// If `pts` is a rectangle (ignoring collinear intermediate vertices), returns the edge
/// indices along its two shorter ends (matching BIMCraft `Roof.gable: true` semantics).
fn rect_gable_short_end_indices(pts: &[[f64; 2]]) -> Option<Vec<usize>> {
    let clean = clean_polygon_ring_2d(pts);
    let n = clean.len();
    if n < 4 {
        return None;
    }
    let mut corners: Vec<[f64; 2]> = Vec::with_capacity(n);
    for i in 0..n {
        let prev = clean[(i + n - 1) % n];
        let curr = clean[i];
        let next = clean[(i + 1) % n];
        let v1 = [curr[0] - prev[0], curr[1] - prev[1]];
        let v2 = [next[0] - curr[0], next[1] - curr[1]];
        let l1 = v1[0].hypot(v1[1]);
        let l2 = v2[0].hypot(v2[1]);
        if l1 < 1e-4 || l2 < 1e-4 {
            continue;
        }
        let u1 = [v1[0] / l1, v1[1] / l1];
        let u2 = [v2[0] / l2, v2[1] / l2];
        let cross = u1[0] * u2[1] - u1[1] * u2[0];
        let dot = u1[0] * u2[0] + u1[1] * u2[1];
        if cross.abs() > 1e-4 || dot < 0.0 {
            corners.push(curr);
        }
    }
    if corners.len() != 4 {
        return None;
    }
    let [a, b, c, d] = [corners[0], corners[1], corners[2], corners[3]];
    let is_square = |p0: [f64; 2], p1: [f64; 2], p2: [f64; 2]| -> bool {
        let v1 = [p1[0] - p0[0], p1[1] - p0[1]];
        let v2 = [p2[0] - p1[0], p2[1] - p1[1]];
        let l1 = v1[0].hypot(v1[1]);
        let l2 = v2[0].hypot(v2[1]);
        if l1 < 1e-3 || l2 < 1e-3 {
            return false;
        }
        let dot = (v1[0] * v2[0] + v1[1] * v2[1]) / (l1 * l2);
        dot.abs() < 1e-3
    };
    if !(is_square(a, b, c) && is_square(b, c, d) && is_square(c, d, a)) {
        return None;
    }
    let dab = (b[0] - a[0]).hypot(b[1] - a[1]);
    let dbc = (c[0] - b[0]).hypot(c[1] - b[1]);
    let ends = if dab >= dbc {
        [(b, c), (d, a)]
    } else {
        [(a, b), (c, d)]
    };

    let mut out = Vec::new();
    for i in 0..n {
        let p = clean[i];
        let q = clean[(i + 1) % n];
        if ends.iter().any(|&(ea, eb)| {
            point_to_segment_dist_2d(p, ea, eb) < 1.0 && point_to_segment_dist_2d(q, ea, eb) < 1.0
        }) {
            out.push(i);
        }
    }
    Some(out)
}

struct BimcRoofSlopeRead {
    slope_deg: Option<f64>,
    edge_slopes: Option<Vec<Value>>,
    unsupported_reasons: Vec<String>,
}

fn compute_bimc_roof_slopes_for_read(
    el: &Value,
    raw_pts: &[[f64; 2]],
    emitted_pts: &[[f64; 2]],
) -> BimcRoofSlopeRead {
    let raw_slope_opt = el
        .get("slope")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && (0.0..90.0).contains(s));
    let base_slope = raw_slope_opt.unwrap_or(0.0);
    let has_gable_flag = el.get("gable").and_then(Value::as_bool) == Some(true);
    let raw_gables = el.get("gables").and_then(Value::as_array);
    let has_gables_field = raw_gables.is_some_and(|a| !a.is_empty());
    let raw_slopes = el.get("slopes").and_then(Value::as_array);
    let has_slope_overrides = raw_slopes.is_some_and(|a| {
        a.iter()
            .any(|v| v.as_f64().is_some_and(|s| s.is_finite() && s > 1e-6 && s < 90.0))
    });
    let has_positive_pitch = base_slope > 1e-6 || has_slope_overrides;

    let clean_raw = clean_polygon_ring_2d(raw_pts);
    let clean_emitted = clean_polygon_ring_2d(emitted_pts);
    let rect_ends = rect_gable_short_end_indices(&clean_raw);

    let mut unsupported_reasons = Vec::new();
    if el.get("extrusion").is_some_and(|v| !v.is_null()) {
        unsupported_reasons.push("extrusion roof geometry".to_string());
    }
    if el
        .get("plate_offsets")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        unsupported_reasons.push("non-empty plate_offsets".to_string());
    }
    if el
        .get("courtyards")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
        && has_positive_pitch
    {
        unsupported_reasons.push("sloped courtyards".to_string());
    }
    if has_gable_flag && rect_ends.is_none() {
        unsupported_reasons.push("gable: true on non-rectangular boundary".to_string());
    }

    let n_raw = clean_raw.len();
    let mut is_gable = vec![false; n_raw];
    if let Some(gs) = raw_gables {
        for v in gs {
            if let Some(idx) = v.as_u64().map(|u| u as usize) {
                if idx < n_raw {
                    is_gable[idx] = true;
                }
            }
        }
    }
    if has_gable_flag {
        if let Some(ends) = &rect_ends {
            for &idx in ends {
                if idx < n_raw {
                    is_gable[idx] = true;
                }
            }
        }
    }

    let mut raw_resolved: Vec<(bool, f64)> = Vec::with_capacity(n_raw);
    for (i, &gable) in is_gable.iter().enumerate() {
        let own = raw_slopes
            .and_then(|a| a.get(i))
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && *s > 1e-6 && *s < 90.0);
        let eff = own.unwrap_or(base_slope);
        let defines = !gable && eff > 1e-6 && eff < 90.0;
        raw_resolved.push((defines, if defines { eff } else { 0.0 }));
    }

    // Align per-edge slopes with the emitted polygon (identical 1-to-1 unless split by shafts).
    let emitted_resolved: Vec<(bool, f64)> = if clean_emitted.len() == n_raw
        && clean_emitted
            .iter()
            .zip(clean_raw.iter())
            .all(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-3)
    {
        raw_resolved
    } else {
        let m = clean_emitted.len();
        let mut mapped = Vec::with_capacity(m);
        for i in 0..m {
            let p = clean_emitted[i];
            let q = clean_emitted[(i + 1) % m];
            if (q[0] - p[0]).hypot(q[1] - p[1]) < 1e-3 {
                continue;
            }
            let mut matched = (false, 0.0);
            for j in 0..n_raw {
                let ra = clean_raw[j];
                let rb = clean_raw[(j + 1) % n_raw];
                if point_to_segment_dist_2d(p, ra, rb) < 1.0
                    && point_to_segment_dist_2d(q, ra, rb) < 1.0
                {
                    matched = raw_resolved[j];
                    break;
                }
            }
            mapped.push(matched);
        }
        mapped
    };

    let edges_differ = emitted_resolved
        .windows(2)
        .any(|w| w[0].0 != w[1].0 || (w[0].1 - w[1].1).abs() > 1e-6);

    let emit_edge_slopes = !emitted_resolved.is_empty()
        && (has_gables_field || has_gable_flag || has_slope_overrides || edges_differ);

    let edge_slopes = if emit_edge_slopes {
        Some(
            emitted_resolved
                .iter()
                .map(|&(defines, deg)| {
                    if defines {
                        json!({ "defines_slope": true, "slope_deg": deg })
                    } else {
                        json!({ "defines_slope": false })
                    }
                })
                .collect(),
        )
    } else {
        None
    };

    let pos_slopes: Vec<f64> = emitted_resolved
        .iter()
        .filter_map(|&(defines, deg)| (defines && deg > 1e-6).then_some(deg))
        .collect();
    let slope_deg = if let Some(&first_pos) = pos_slopes.first() {
        if pos_slopes.iter().all(|&s| (s - first_pos).abs() < 1e-6) {
            Some(first_pos)
        } else if base_slope > 1e-6 {
            Some(base_slope)
        } else {
            Some(first_pos)
        }
    } else {
        raw_slope_opt
    };

    BimcRoofSlopeRead {
        slope_deg,
        edge_slopes,
        unsupported_reasons,
    }
}

fn remap_ir_edge_slopes_to_target_boundary(
    ir_pts: &[[f64; 2]],
    ir_slopes: &[(bool, f64)],
    target_pts: &[[f64; 2]],
    fallback: (bool, f64),
) -> Vec<(bool, f64)> {
    let clean_ir = clean_polygon_ring_2d(ir_pts);
    let clean_target = clean_polygon_ring_2d(target_pts);
    let m = clean_ir.len().min(ir_slopes.len());
    let k = clean_target.len();
    if k == 0 {
        return Vec::new();
    }
    if m < 3 {
        return vec![fallback; k];
    }
    let mut out = Vec::with_capacity(k);
    for j in 0..k {
        let ba = clean_target[j];
        let bb = clean_target[(j + 1) % k];
        let dx = bb[0] - ba[0];
        let dy = bb[1] - ba[1];
        let len = dx.hypot(dy);
        if len < 1e-3 {
            out.push(fallback);
            continue;
        }
        let ux = dx / len;
        let uy = dy / len;
        let nx = -uy;
        let ny = ux;

        let mut best: Option<(f64, (bool, f64))> = None;
        for i in 0..m {
            let ia = clean_ir[i];
            let ib = clean_ir[(i + 1) % clean_ir.len()];
            let da = ((ia[0] - ba[0]) * nx + (ia[1] - ba[1]) * ny).abs();
            let db = ((ib[0] - ba[0]) * nx + (ib[1] - ba[1]) * ny).abs();
            if da > 1.0 || db > 1.0 {
                continue;
            }
            let ta = (ia[0] - ba[0]) * ux + (ia[1] - ba[1]) * uy;
            let tb = (ib[0] - ba[0]) * ux + (ib[1] - ba[1]) * uy;
            let overlap = (ta.max(tb).min(len) - ta.min(tb).max(0.0)).max(0.0);
            if overlap <= 1.0 {
                continue;
            }
            let cand = ir_slopes[i];
            let replace = match best {
                None => true,
                Some((best_ov, best_val)) => {
                    overlap > best_ov + 1.0
                        || ((overlap - best_ov).abs() <= 1.0 && cand.0 && !best_val.0)
                }
            };
            if replace {
                best = Some((overlap, cand));
            }
        }
        out.push(best.map_or(fallback, |(_, v)| v));
    }
    out
}

fn apply_ir_roof_slopes_to_bimc_rec(
    rec: &mut Map<String, Value>,
    el: &Value,
    ir_bnd_pts: &[[f64; 2]],
    bnd_ccw: &[[f64; 2]],
    boundary_reversed: bool,
    preserve_base_geometry: bool,
) {
    let scalar_slope = el
        .get("slope_deg")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && (0.0..90.0).contains(s));
    let raw_edge_slopes = el
        .get("edge_slopes")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());
    let ext = el.get("extensions").and_then(Value::as_object);

    // Always clear any stale --base roof pitch/gable fields so flattening or slope edits
    // round-trip cleanly without leaking old --base state.
    rec.remove("gable");
    rec.remove("gables");
    rec.remove("slopes");

    if let Some(es_arr) = raw_edge_slopes {
        let mut resolved: Vec<(bool, f64)> = es_arr
            .iter()
            .map(|item| {
                let defines = item
                    .get("defines_slope")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !defines {
                    return (false, 0.0);
                }
                let deg = item
                    .get("slope_deg")
                    .and_then(Value::as_f64)
                    .filter(|s| s.is_finite() && *s > 1e-6 && *s < 90.0)
                    .or_else(|| scalar_slope.filter(|s| *s > 1e-6));
                match deg {
                    Some(d) => (true, d),
                    None => (false, 0.0),
                }
            })
            .collect();

        let target_clean = clean_polygon_ring_2d(bnd_ccw);
        if preserve_base_geometry || (!target_clean.is_empty() && resolved.len() != target_clean.len()) {
            let fallback = match scalar_slope.filter(|s| *s > 1e-6) {
                Some(s) => (true, s),
                None => (false, 0.0),
            };
            resolved = remap_ir_edge_slopes_to_target_boundary(
                ir_bnd_pts,
                &resolved,
                &target_clean,
                fallback,
            );
        } else {
            let n = resolved.len();
            if boundary_reversed && n >= 3 {
                let orig = resolved.clone();
                for (k, slot) in resolved.iter_mut().enumerate() {
                    let orig_idx = if k + 1 == n { n - 1 } else { n - 2 - k };
                    *slot = orig[orig_idx];
                }
            }
        }

        let gables: Vec<usize> = resolved
            .iter()
            .enumerate()
            .filter_map(|(i, &(defines, deg))| (!defines || deg <= 1e-6).then_some(i))
            .collect();
        let defining: Vec<(usize, f64)> = resolved
            .iter()
            .enumerate()
            .filter_map(|(i, &(defines, deg))| (defines && deg > 1e-6).then_some((i, deg)))
            .collect();

        if defining.is_empty() {
            rec.insert("slope".to_string(), json!(0.0));
        } else {
            let primary_slope = scalar_slope
                .filter(|s| defining.iter().any(|(_, d)| (*d - *s).abs() < 1e-6))
                .unwrap_or_else(|| {
                    let mut best = defining[0].1;
                    let mut best_count = 0usize;
                    for &(_, cand) in &defining {
                        let cnt = defining
                            .iter()
                            .filter(|(_, d)| (*d - cand).abs() < 1e-6)
                            .count();
                        if cnt > best_count {
                            best_count = cnt;
                            best = cand;
                        }
                    }
                    best
                });
            rec.insert("slope".to_string(), json!(primary_slope));

            let has_overrides = defining
                .iter()
                .any(|(_, d)| (*d - primary_slope).abs() > 1e-6);
            if has_overrides {
                let slopes_vec: Vec<f64> = resolved
                    .iter()
                    .map(|&(defines, deg)| {
                        if defines && (deg - primary_slope).abs() > 1e-6 {
                            deg
                        } else {
                            0.0
                        }
                    })
                    .collect();
                rec.insert("slopes".to_string(), json!(slopes_vec));
            }

            if !gables.is_empty() {
                let preserve_rect_gable_flag = ext
                    .and_then(|e| e.get("bimcraft_roof_gable"))
                    .and_then(Value::as_bool)
                    == Some(true)
                    && rect_gable_short_end_indices(bnd_ccw).as_ref() == Some(&gables);
                if preserve_rect_gable_flag {
                    rec.insert("gable".to_string(), json!(true));
                } else {
                    rec.insert("gables".to_string(), json!(gables));
                }
            }
        }
    } else if let Some(sl) = scalar_slope {
        rec.insert("slope".to_string(), json!(sl));
        if let Some(ext_obj) = ext {
            if ext_obj.get("bimcraft_roof_gable").and_then(Value::as_bool) == Some(true) {
                rec.insert("gable".to_string(), json!(true));
            }
            if let Some(gs) = ext_obj
                .get("bimcraft_roof_gables")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                rec.insert("gables".to_string(), Value::Array(gs.clone()));
            }
            if let Some(sls) = ext_obj
                .get("bimcraft_roof_slopes")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                rec.insert("slopes".to_string(), Value::Array(sls.clone()));
            }
        }
    } else {
        // Neither `edge_slopes` nor `slope_deg` present -> flat roof (clear stale --base slope).
        rec.remove("slope");
    }

    if let Some(ext_obj) = ext {
        if let Some(ov) = ext_obj.get("bimcraft_roof_overhang").and_then(Value::as_f64) {
            rec.insert("overhang".to_string(), json!(ov));
        }
        if let Some(cs) = ext_obj
            .get("bimcraft_roof_courtyards")
            .and_then(Value::as_array)
        {
            rec.insert("courtyards".to_string(), Value::Array(cs.clone()));
        }
    }
}

fn polygon_to_curve_loop(pts: &[[f64; 2]], z: f64) -> Option<Vec<Value>> {
    if pts.len() < 3 {
        return None;
    }
    let clean = clean_polygon_ring_2d(pts);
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

fn compute_arc_midpoint_2d(start: [f64; 2], end: [f64; 2], turn_deg: f64) -> Option<[f64; 2]> {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let chord = dx.hypot(dy);
    if !chord.is_finite()
        || chord < 1e-6
        || !turn_deg.is_finite()
        || turn_deg.abs() < 1e-4
        || turn_deg.abs() >= 359.999
    {
        return None;
    }
    let theta = turn_deg.to_radians();
    let half = theta * 0.5;
    let left = [-dy / chord, dx / chord];
    let d_left = if (half.abs() - std::f64::consts::FRAC_PI_2).abs() < 1e-9 {
        0.0
    } else {
        (chord * 0.5) / half.tan()
    };
    let cx = (start[0] + end[0]) * 0.5 + left[0] * d_left;
    let cy = (start[1] + end[1]) * 0.5 + left[1] * d_left;
    let r = (start[0] - cx).hypot(start[1] - cy);
    if !r.is_finite() || r < 1e-6 {
        return None;
    }
    let a0 = (start[1] - cy).atan2(start[0] - cx);
    let amid = a0 + half;
    let mu = cx + r * amid.cos();
    let mv = cy + r * amid.sin();
    if mu.is_finite() && mv.is_finite() {
        Some([mu, mv])
    } else {
        None
    }
}

fn combine_sum_expr(base_expr: &str, base_val: f64, delta_expr: &str, delta_val: f64, add: bool) -> String {
    let b = base_expr.trim();
    let d = delta_expr.trim();
    if b.parse::<f64>().is_ok() && d.parse::<f64>().is_ok() {
        return fmt_num_expr(if add { base_val + delta_val } else { base_val - delta_val });
    }
    if b == "0" || b == "0.0" || b == "-0" || b == "-0.0" {
        return if add { d.to_string() } else { negate_expr(d) };
    }
    if add {
        format!("({b}) + ({d})")
    } else {
        format!("({b}) - ({d})")
    }
}

/// Split a full 360-degree circle into two 180-degree CCW circular arcs so Revit
/// `Arc.Create(start, end, mid)` never receives coincident endpoints.
fn split_circle_to_two_arcs(
    cx_expr: &str,
    cy_expr: &str,
    r_expr: &str,
    cx: f64,
    cy: f64,
    r: f64,
) -> ([Value; 2], [bimmux_geom::SketchCurve2dEval; 2]) {
    let x_pos = combine_sum_expr(cx_expr, cx, r_expr, r, true);
    let x_neg = combine_sum_expr(cx_expr, cx, r_expr, r, false);
    let y_pos = combine_sum_expr(cy_expr, cy, r_expr, r, true);
    let y_neg = combine_sum_expr(cy_expr, cy, r_expr, r, false);
    let arc1_json = json!({
        "type": "arc",
        "start": [x_pos, cy_expr],
        "mid": [cx_expr, y_pos],
        "end": [x_neg, cy_expr],
        "turn_deg": "180",
    });
    let arc2_json = json!({
        "type": "arc",
        "start": [x_neg, cy_expr],
        "mid": [cx_expr, y_neg],
        "end": [x_pos, cy_expr],
        "turn_deg": "180",
    });
    let arc1_eval = bimmux_geom::SketchCurve2dEval::Arc {
        start: [cx + r, cy],
        end: [cx - r, cy],
        turn_deg: 180.0,
    };
    let arc2_eval = bimmux_geom::SketchCurve2dEval::Arc {
        start: [cx - r, cy],
        end: [cx + r, cy],
        turn_deg: 180.0,
    };
    ([arc1_json, arc2_json], [arc1_eval, arc2_eval])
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
        // Split into two 180-degree circular arcs so Revit `Arc.Create(start, end, mid)`
        // receives two well-conditioned bound arcs with distinct endpoints.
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
            let cx_expr = value_to_expr_string(&c_arr[0]).unwrap_or_else(|| fmt_num_expr(cx));
            let cy_expr = value_to_expr_string(&c_arr[1]).unwrap_or_else(|| fmt_num_expr(cy));
            let r_expr = value_to_expr_string(r_val).unwrap_or_else(|| fmt_num_expr(r));
            let ([a1_j, a2_j], [a1_e, a2_e]) =
                split_circle_to_two_arcs(&cx_expr, &cy_expr, &r_expr, cx, cy, r);
            json_curves.push(a1_j);
            json_curves.push(a2_j);
            eval_curves.push(a1_e);
            eval_curves.push(a2_e);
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
                    if let Some([mu, mv]) = compute_arc_midpoint_2d([su, sv], [eu, ev], turn_deg) {
                        json_curves.push(json!({
                            "type": "arc",
                            "start": s_expr,
                            "mid": [fmt_num_expr(mu), fmt_num_expr(mv)],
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
        }
        if let Some(m_arr) = seg.get("mid").and_then(Value::as_array) {
            if m_arr.len() >= 2 {
                if let (Some(mu), Some(mv)) = (
                    eval_simple_expr(&m_arr[0], vars),
                    eval_simple_expr(&m_arr[1], vars),
                ) {
                    if let Some(arc_p) = bimmux_geom::fit_arc_2d([su, sv], [mu, mv], [eu, ev]) {
                        let sweep_deg = arc_p.sweep.to_degrees();
                        if sweep_deg.is_finite() && sweep_deg.abs() > 1e-4 && sweep_deg.abs() < 359.999 {
                            json_curves.push(json!({
                                "type": "arc",
                                "start": s_expr,
                                "mid": [
                                    value_to_expr_string(&m_arr[0]).unwrap_or_else(|| fmt_num_expr(mu)),
                                    value_to_expr_string(&m_arr[1]).unwrap_or_else(|| fmt_num_expr(mv)),
                                ],
                                "end": e_expr,
                                "turn_deg": fmt_num_expr(sweep_deg),
                            }));
                            eval_curves.push(bimmux_geom::SketchCurve2dEval::Arc {
                                start: [su, sv],
                                end: [eu, ev],
                                turn_deg: sweep_deg,
                            });
                            continue;
                        }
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

    clean_short_line_curves(&mut json_curves, &mut eval_curves, FAMILY_SKETCH_MIN_EDGE_MM);

    if json_curves.is_empty() {
        None
    } else {
        Some((json_curves, eval_curves))
    }
}

struct CurveSolid2d {
    outer_curves: Vec<Value>,
    void_loops: Vec<Vec<Value>>,
    outer_sampled: Vec<[f64; 2]>,
}

struct ExtractedCurveLoops {
    solids: Vec<CurveSolid2d>,
    all_lines_and_arcs: bool,
    all_segments_chained: bool,
}

fn reverse_sketch_curve_json(seg: &Value) -> Value {
    let Some(obj) = seg.as_object() else {
        return seg.clone();
    };
    let mut out = obj.clone();
    let s = obj.get("start").cloned();
    let e = obj.get("end").cloned();
    if let (Some(sv), Some(ev)) = (s, e) {
        out.insert("start".to_string(), ev);
        out.insert("end".to_string(), sv);
    }
    if let Some(tv) = obj.get("turn_deg") {
        if let Some(n) = tv.as_f64() {
            out.insert("turn_deg".to_string(), json!(-n));
        } else if let Some(ts) = tv.as_str() {
            out.insert("turn_deg".to_string(), json!(negate_expr(ts)));
        }
    }
    Value::Object(out)
}

fn reverse_sketch_curve_eval(seg: &bimmux_geom::SketchCurve2dEval) -> bimmux_geom::SketchCurve2dEval {
    match *seg {
        bimmux_geom::SketchCurve2dEval::Line { start, end } => {
            bimmux_geom::SketchCurve2dEval::Line { start: end, end: start }
        }
        bimmux_geom::SketchCurve2dEval::Arc { start, end, turn_deg } => {
            bimmux_geom::SketchCurve2dEval::Arc {
                start: end,
                end: start,
                turn_deg: -turn_deg,
            }
        }
        bimmux_geom::SketchCurve2dEval::Circle { center, radius } => {
            bimmux_geom::SketchCurve2dEval::Circle { center, radius }
        }
        bimmux_geom::SketchCurve2dEval::EllipticalArc {
            center,
            rx,
            ry,
            rotation_deg,
            start_deg,
            end_deg,
        } => bimmux_geom::SketchCurve2dEval::EllipticalArc {
            center,
            rx,
            ry,
            rotation_deg,
            start_deg: end_deg,
            end_deg: start_deg,
        },
    }
}

fn sketch_curve_endpoints(seg: &bimmux_geom::SketchCurve2dEval) -> Option<([f64; 2], [f64; 2])> {
    match *seg {
        bimmux_geom::SketchCurve2dEval::Line { start, end }
        | bimmux_geom::SketchCurve2dEval::Arc { start, end, .. } => Some((start, end)),
        _ => None,
    }
}

fn sample_curve_loop_for_nesting(loop_evals: &[bimmux_geom::SketchCurve2dEval]) -> Vec<[f64; 2]> {
    let mut pts = Vec::new();
    for seg in loop_evals {
        match *seg {
            bimmux_geom::SketchCurve2dEval::Line { start, .. } => {
                pts.push(start);
            }
            bimmux_geom::SketchCurve2dEval::Arc {
                start,
                end,
                turn_deg,
            } => {
                pts.push(start);
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let chord = dx.hypot(dy);
                if chord > 1e-6 && turn_deg.abs() > 1e-4 && turn_deg.abs() < 359.999 {
                    let theta = turn_deg.to_radians();
                    let half = theta * 0.5;
                    let left = [-dy / chord, dx / chord];
                    let d_left = if (half.abs() - std::f64::consts::FRAC_PI_2).abs() < 1e-9 {
                        0.0
                    } else {
                        (chord * 0.5) / half.tan()
                    };
                    let cx = (start[0] + end[0]) * 0.5 + left[0] * d_left;
                    let cy = (start[1] + end[1]) * 0.5 + left[1] * d_left;
                    let r = (start[0] - cx).hypot(start[1] - cy);
                    let a0 = (start[1] - cy).atan2(start[0] - cx);
                    let steps = ((turn_deg.abs() / 15.0).ceil() as usize).clamp(4, 24);
                    for k in 1..steps {
                        let a = a0 + theta * (k as f64 / steps as f64);
                        pts.push([cx + r * a.cos(), cy + r * a.sin()]);
                    }
                }
            }
            _ => {}
        }
    }
    pts
}

/// Chain extracted exact 2D sketch curves (`line` + `arc`, with full circles pre-split into
/// two 180-deg arcs) into closed CCW outer loops and CW inner `void_loops` per solid.
fn extract_bimc_sketch_curve_loops(
    sketch: &[Value],
    vars: &HashMap<String, f64>,
) -> Option<ExtractedCurveLoops> {
    let (json_curves, eval_curves) = extract_bimc_sketch_curves(sketch, vars)?;
    if json_curves.len() != eval_curves.len() || json_curves.is_empty() {
        return None;
    }

    let all_lines_and_arcs = eval_curves.iter().all(|c| {
        matches!(
            c,
            bimmux_geom::SketchCurve2dEval::Line { .. }
                | bimmux_geom::SketchCurve2dEval::Arc { .. }
        )
    });
    if !all_lines_and_arcs {
        return Some(ExtractedCurveLoops {
            solids: Vec::new(),
            all_lines_and_arcs: false,
            all_segments_chained: false,
        });
    }

    struct ChainedCurveLoop {
        curves_json: Vec<Value>,
        sampled: Vec<[f64; 2]>,
    }

    const EXACT_SNAP_TOL: f64 = 1e-3;
    const SNAP_TOL: f64 = 0.5;
    let n = eval_curves.len();
    let mut used = vec![false; n];
    let mut closed_loops: Vec<ChainedCurveLoop> = Vec::new();
    let mut all_segments_chained = true;

    for start_idx in 0..n {
        if used[start_idx] {
            continue;
        }
        let Some((head, mut tail)) = sketch_curve_endpoints(&eval_curves[start_idx]) else {
            all_segments_chained = false;
            continue;
        };
        used[start_idx] = true;
        let mut loop_j = vec![json_curves[start_idx].clone()];
        let mut loop_e = vec![eval_curves[start_idx].clone()];
        let mut closed = false;

        loop {
            let close_dist = (tail[0] - head[0]).hypot(tail[1] - head[1]);
            if loop_e.len() >= 2 && close_dist <= EXACT_SNAP_TOL {
                closed = true;
                break;
            }

            let mut exact_match: Option<(usize, bool, f64)> = None;
            let mut fuzzy_match: Option<(usize, bool, f64)> = None;
            for j in 0..n {
                if used[j] {
                    continue;
                }
                let Some((s, e)) = sketch_curve_endpoints(&eval_curves[j]) else {
                    continue;
                };
                let d_fwd = (s[0] - tail[0]).hypot(s[1] - tail[1]);
                if d_fwd <= EXACT_SNAP_TOL && exact_match.is_none_or(|(_, _, bd)| d_fwd < bd) {
                    exact_match = Some((j, false, d_fwd));
                }
                if d_fwd <= SNAP_TOL && fuzzy_match.is_none_or(|(_, _, bd)| d_fwd < bd) {
                    fuzzy_match = Some((j, false, d_fwd));
                }
                let d_rev = (e[0] - tail[0]).hypot(e[1] - tail[1]);
                if d_rev <= EXACT_SNAP_TOL && exact_match.is_none_or(|(_, _, bd)| d_rev < bd) {
                    exact_match = Some((j, true, d_rev));
                }
                if d_rev <= SNAP_TOL && fuzzy_match.is_none_or(|(_, _, bd)| d_rev < bd) {
                    fuzzy_match = Some((j, true, d_rev));
                }
            }

            if let Some((j, rev, _)) = exact_match {
                used[j] = true;
                let (cj, ce) = if rev {
                    (
                        reverse_sketch_curve_json(&json_curves[j]),
                        reverse_sketch_curve_eval(&eval_curves[j]),
                    )
                } else {
                    (json_curves[j].clone(), eval_curves[j].clone())
                };
                if let Some((_, new_tail)) = sketch_curve_endpoints(&ce) {
                    tail = new_tail;
                }
                loop_j.push(cj);
                loop_e.push(ce);
                continue;
            }

            if loop_e.len() >= 2 && close_dist <= SNAP_TOL {
                closed = true;
                break;
            }

            if let Some((j, rev, _)) = fuzzy_match {
                used[j] = true;
                let (cj, ce) = if rev {
                    (
                        reverse_sketch_curve_json(&json_curves[j]),
                        reverse_sketch_curve_eval(&eval_curves[j]),
                    )
                } else {
                    (json_curves[j].clone(), eval_curves[j].clone())
                };
                if let Some((_, new_tail)) = sketch_curve_endpoints(&ce) {
                    tail = new_tail;
                }
                loop_j.push(cj);
                loop_e.push(ce);
            } else {
                break;
            }
        }

        if closed {
            let sampled = sample_curve_loop_for_nesting(&loop_e);
            if sampled.len() >= 3 && polygon_area_xy_mm2(&sampled) > 1e-2 {
                closed_loops.push(ChainedCurveLoop {
                    curves_json: loop_j,
                    sampled,
                });
            } else {
                all_segments_chained = false;
            }
        } else {
            all_segments_chained = false;
        }
    }

    if closed_loops.is_empty() {
        return Some(ExtractedCurveLoops {
            solids: Vec::new(),
            all_lines_and_arcs,
            all_segments_chained: false,
        });
    }

    let areas: Vec<f64> = closed_loops
        .iter()
        .map(|lp| polygon_area_xy_mm2(&lp.sampled))
        .collect();
    let mut depths: Vec<usize> = vec![0; closed_loops.len()];
    let mut immediate_parent: Vec<Option<usize>> = vec![None; closed_loops.len()];

    for i in 0..closed_loops.len() {
        let probe = closed_loops[i].sampled[0];
        let mut best_parent: Option<(usize, f64)> = None;
        for j in 0..closed_loops.len() {
            if i == j || areas[j] <= areas[i] + 1e-3 {
                continue;
            }
            if point_in_poly_2d(probe, &closed_loops[j].sampled) {
                depths[i] += 1;
                if best_parent.is_none_or(|(_, ba)| areas[j] < ba) {
                    best_parent = Some((j, areas[j]));
                }
            }
        }
        immediate_parent[i] = best_parent.map(|(p, _)| p);
    }

    let orient_loop = |mut lj: Vec<Value>, sampled: &[[f64; 2]], want_ccw: bool| -> Vec<Value> {
        let sa = signed_area_xy(sampled);
        if (want_ccw && sa < 0.0) || (!want_ccw && sa > 0.0) {
            lj.reverse();
            lj.into_iter().map(|c| reverse_sketch_curve_json(&c)).collect()
        } else {
            lj
        }
    };

    let mut outer_to_solid_idx: HashMap<usize, usize> = HashMap::new();
    let mut solids: Vec<CurveSolid2d> = Vec::new();

    for (i, lp) in closed_loops.iter().enumerate() {
        if depths[i].is_multiple_of(2) {
            let mut s_ccw = lp.sampled.clone();
            if signed_area_xy(&s_ccw) < 0.0 {
                s_ccw.reverse();
            }
            outer_to_solid_idx.insert(i, solids.len());
            solids.push(CurveSolid2d {
                outer_curves: orient_loop(lp.curves_json.clone(), &lp.sampled, true),
                void_loops: Vec::new(),
                outer_sampled: s_ccw,
            });
        }
    }
    for (i, lp) in closed_loops.iter().enumerate() {
        if depths[i] % 2 == 1 {
            if let Some(p_idx) = immediate_parent[i] {
                if let Some(&s_idx) = outer_to_solid_idx.get(&p_idx) {
                    solids[s_idx]
                        .void_loops
                        .push(orient_loop(lp.curves_json.clone(), &lp.sampled, false));
                }
            }
        }
    }

    Some(ExtractedCurveLoops {
        solids,
        all_lines_and_arcs,
        all_segments_chained,
    })
}

/// Convert between BIMCraft's unhosted component `angle` (which applies `Rot(angle) * MirrorY`
/// when `mirrored: true`) and Scene/BIM IR's `rotation_deg` (which applies `Rot(rot) * MirrorX`
/// when `mirrored: true`). Since `Rot(a) * MirrorY == Rot(a + 180 deg) * MirrorX`, this mapping
/// is an involution on `[0, 360)`.
fn mirror_axis_adjusted_angle_deg(angle_deg: f64, mirrored: bool) -> f64 {
    if !mirrored || !angle_deg.is_finite() {
        return angle_deg;
    }
    let norm = (angle_deg + 180.0).rem_euclid(360.0);
    if norm.abs() < 1e-9 || (norm - 360.0).abs() < 1e-9 {
        0.0
    } else {
        norm
    }
}

/// Minimum edge length (mm) enforced on family sketch polygon loops.
/// Safely above Revit's `Application.ShortCurveTolerance` (1/384 ft ≈ 0.794 mm)
/// and aligned with the 1.0 mm short-edge threshold.
const FAMILY_SKETCH_MIN_EDGE_MM: f64 = 1.0;

fn clean_short_line_curves(
    json_curves: &mut Vec<Value>,
    eval_curves: &mut Vec<bimmux_geom::SketchCurve2dEval>,
    min_edge_mm: f64,
) {
    const ENDPOINT_TOL: f64 = 1e-3;
    loop {
        if eval_curves.len() <= 3 {
            break;
        }
        let mut shortest: Option<(usize, f64, [f64; 2], [f64; 2])> = None;
        for (i, c) in eval_curves.iter().enumerate() {
            if let bimmux_geom::SketchCurve2dEval::Line { start, end } = *c {
                let len = (end[0] - start[0]).hypot(end[1] - start[1]);
                if len < min_edge_mm && shortest.is_none_or(|(_, bl, _, _)| len < bl) {
                    shortest = Some((i, len, start, end));
                }
            }
        }
        let Some((idx, _, s_pt, e_pt)) = shortest else {
            break;
        };
        let Some(s_expr) = json_curves
            .get(idx)
            .and_then(|v| v.get("start"))
            .cloned()
        else {
            break;
        };

        // Reconnect any neighbor segment whose endpoint meets `e_pt` onto `s_pt`.
        let mut stitched = false;
        let mut neighbor_idx: Option<(usize, bool)> = None;
        for (j, c) in eval_curves.iter().enumerate() {
            if j == idx {
                continue;
            }
            match *c {
                bimmux_geom::SketchCurve2dEval::Line { start, end } => {
                    if (start[0] - e_pt[0]).hypot(start[1] - e_pt[1]) <= ENDPOINT_TOL {
                        neighbor_idx = Some((j, true));
                        break;
                    }
                    if (end[0] - e_pt[0]).hypot(end[1] - e_pt[1]) <= ENDPOINT_TOL {
                        neighbor_idx = Some((j, false));
                        break;
                    }
                }
                bimmux_geom::SketchCurve2dEval::Arc { start, end, .. } => {
                    if (start[0] - e_pt[0]).hypot(start[1] - e_pt[1]) <= ENDPOINT_TOL
                        && (end[0] - s_pt[0]).hypot(end[1] - s_pt[1]) >= min_edge_mm
                    {
                        neighbor_idx = Some((j, true));
                        break;
                    }
                    if (end[0] - e_pt[0]).hypot(end[1] - e_pt[1]) <= ENDPOINT_TOL
                        && (start[0] - s_pt[0]).hypot(start[1] - s_pt[1]) >= min_edge_mm
                    {
                        neighbor_idx = Some((j, false));
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some((j, replace_start)) = neighbor_idx {
            let key = if replace_start { "start" } else { "end" };
            match &mut eval_curves[j] {
                bimmux_geom::SketchCurve2dEval::Line { start, end }
                | bimmux_geom::SketchCurve2dEval::Arc { start, end, .. } => {
                    if replace_start {
                        *start = s_pt;
                    } else {
                        *end = s_pt;
                    }
                }
                _ => {}
            }
            if let Some(obj) = json_curves.get_mut(j).and_then(Value::as_object_mut) {
                obj.insert(key.to_string(), s_expr);
            }
            eval_curves.remove(idx);
            json_curves.remove(idx);
            stitched = true;
        }
        if !stitched {
            break;
        }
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
    invalid_reasons: Vec<String>,
}

fn expr_pair_has_formula(pair: &[String; 2]) -> bool {
    pair[0].trim().parse::<f64>().is_err() || pair[1].trim().parse::<f64>().is_err()
}

fn drop_vertex_copy(pts: &[[f64; 2]], drop_idx: usize) -> Vec<[f64; 2]> {
    let mut out = Vec::with_capacity(pts.len().saturating_sub(1));
    for (k, &p) in pts.iter().enumerate() {
        if k != drop_idx {
            out.push(p);
        }
    }
    out
}

/// Clean consecutive vertices closer than `min_edge_mm` (including the wrap-around closing edge)
/// while minimizing shape/area distortion and avoiding self-intersections, then re-validate
/// vertex count, edge lengths, positive area, and non-self-intersection.
fn simplify_and_validate_family_loop(
    mut lp: PolygonLoop2d,
    min_edge_mm: f64,
) -> Result<PolygonLoop2d, String> {
    if lp.pts.len() != lp.exprs.len() {
        return Err("mismatched vertex and expression counts in sketch loop".to_string());
    }
    if lp
        .pts
        .iter()
        .any(|p| !p[0].is_finite() || !p[1].is_finite())
    {
        return Err("non-finite coordinate in sketch loop".to_string());
    }

    loop {
        let n = lp.pts.len();
        if n < 3 {
            return Err("sketch loop collapsed below 3 vertices after short-edge cleanup".to_string());
        }
        let mut shortest: Option<(usize, f64)> = None;
        for i in 0..n {
            let a = lp.pts[i];
            let b = lp.pts[(i + 1) % n];
            let len = (b[0] - a[0]).hypot(b[1] - a[1]);
            if len < min_edge_mm && shortest.is_none_or(|(_, bl)| len < bl) {
                shortest = Some((i, len));
            }
        }
        let Some((i, min_len)) = shortest else {
            break;
        };
        if n == 3 {
            return Err(format!(
                "sketch loop has edge shorter than {:.2} mm ({:.3} mm) and collapses below 3 vertices",
                min_edge_mm, min_len
            ));
        }

        let j = (i + 1) % n;
        let prev_i = (i + n - 1) % n;
        let next_j = (j + 1) % n;

        let cand_i = drop_vertex_copy(&lp.pts, i);
        let cand_j = drop_vertex_copy(&lp.pts, j);
        let i_valid = !loop_self_intersects_2d(&cand_i) && polygon_area_xy_mm2(&cand_i) > 1e-3;
        let j_valid = !loop_self_intersects_2d(&cand_j) && polygon_area_xy_mm2(&cand_j) > 1e-3;

        // Area deviation caused by removing vertex `i` vs vertex `j` (0 for collinear extra vertices).
        let dev_i = cross_2d(lp.pts[prev_i], lp.pts[i], lp.pts[j]).abs();
        let dev_j = cross_2d(lp.pts[i], lp.pts[j], lp.pts[next_j]).abs();

        let drop_idx = if i_valid && !j_valid {
            i
        } else if j_valid && !i_valid {
            j
        } else if (dev_i - dev_j).abs() > 1e-6 {
            if dev_i < dev_j { i } else { j }
        } else {
            let i_formula = expr_pair_has_formula(&lp.exprs[i]);
            let j_formula = expr_pair_has_formula(&lp.exprs[j]);
            if i_formula && !j_formula {
                j
            } else if j_formula && !i_formula {
                i
            } else {
                j
            }
        };

        lp.pts.remove(drop_idx);
        lp.exprs.remove(drop_idx);
    }

    if lp.pts.len() < 3 {
        return Err("sketch loop has fewer than 3 vertices".to_string());
    }
    if polygon_area_xy_mm2(&lp.pts) <= 1e-2 {
        return Err("sketch loop encloses degenerate zero area".to_string());
    }
    if loop_self_intersects_2d(&lp.pts) {
        return Err("sketch loop self-intersects".to_string());
    }
    Ok(lp)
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
    let mut invalid_reasons: Vec<String> = Vec::new();

    for seg in sketch {
        // Elliptical arc / full ellipse: { centre/center: [cx, cy], rx, ry, start_deg?, end_deg?, rotation_deg? }
        // Tessellated to polygon approximation (triggers BIMCRAFT_FORM_CURVE_TESSELLATED on polygon_extrusion).
        if seg.get("rx").is_some() && seg.get("ry").is_some() {
            let c_arr = seg
                .get("centre")
                .or_else(|| seg.get("center"))
                .and_then(Value::as_array);
            if let (Some(c_arr), Some(rx_v), Some(ry_v)) = (c_arr, seg.get("rx"), seg.get("ry")) {
                if c_arr.len() >= 2 {
                    if let (Some(cx), Some(cy), Some(rx), Some(ry)) = (
                        eval_simple_expr(&c_arr[0], vars),
                        eval_simple_expr(&c_arr[1], vars),
                        eval_simple_expr(rx_v, vars),
                        eval_simple_expr(ry_v, vars),
                    ) {
                        if cx.is_finite() && cy.is_finite() && rx.is_finite() && ry.is_finite() && rx > 0.1 && ry > 0.1 {
                            let rot_deg = seg
                                .get("rotation_deg")
                                .or_else(|| seg.get("angle"))
                                .and_then(|v| eval_simple_expr(v, vars))
                                .unwrap_or(0.0);
                            let start_deg = seg
                                .get("start_deg")
                                .or_else(|| seg.get("from"))
                                .and_then(|v| eval_simple_expr(v, vars))
                                .unwrap_or(0.0);
                            let end_deg = seg
                                .get("end_deg")
                                .or_else(|| seg.get("to"))
                                .and_then(|v| eval_simple_expr(v, vars))
                                .unwrap_or(360.0);
                            let span = end_deg - start_deg;
                            if span.abs() > 1e-4 {
                                let (sr, cr) = rot_deg.to_radians().sin_cos();
                                let eval_pt = |deg: f64| -> [f64; 2] {
                                    let r = deg.to_radians();
                                    let lx = rx * r.cos();
                                    let ly = ry * r.sin();
                                    [cx + lx * cr - ly * sr, cy + lx * sr + ly * cr]
                                };
                                let n_steps = ((span.abs() / 15.0).ceil() as usize).clamp(4, 32);
                                if span.abs() >= 359.5 {
                                    let mut pts = Vec::with_capacity(n_steps);
                                    let mut exprs = Vec::with_capacity(n_steps);
                                    for k in 0..n_steps {
                                        let p = eval_pt(start_deg + span * (k as f64 / n_steps as f64));
                                        pts.push(p);
                                        exprs.push([fmt_num_expr(p[0]), fmt_num_expr(p[1])]);
                                    }
                                    match simplify_and_validate_family_loop(
                                        PolygonLoop2d { pts, exprs },
                                        FAMILY_SKETCH_MIN_EDGE_MM,
                                    ) {
                                        Ok(clean_lp) => closed_loops.push(clean_lp),
                                        Err(reason) => {
                                            open_or_invalid = true;
                                            invalid_reasons.push(reason);
                                        }
                                    }
                                } else {
                                    let mut prev = eval_pt(start_deg);
                                    let mut prev_ex = [fmt_num_expr(prev[0]), fmt_num_expr(prev[1])];
                                    for k in 1..=n_steps {
                                        let cur = eval_pt(start_deg + span * (k as f64 / n_steps as f64));
                                        let cur_ex = [fmt_num_expr(cur[0]), fmt_num_expr(cur[1])];
                                        open_segs.push((prev, cur, prev_ex, cur_ex.clone()));
                                        prev = cur;
                                        prev_ex = cur_ex;
                                    }
                                }
                                used_arc_or_circle = true;
                                continue;
                            }
                        }
                    }
                }
            }
            open_or_invalid = true;
            invalid_reasons.push("invalid elliptical arc segment in sketch".to_string());
            continue;
        }

        // Whole circle: { centre/center: [cx, cy], radius: r }
        if let (Some(c_arr), Some(r_val)) = (
            seg.get("centre")
                .or_else(|| seg.get("center"))
                .and_then(Value::as_array),
            seg.get("radius"),
        ) {
            if c_arr.len() >= 2 {
                if let (Some(cx), Some(cy), Some(r)) = (
                    eval_simple_expr(&c_arr[0], vars),
                    eval_simple_expr(&c_arr[1], vars),
                    eval_simple_expr(r_val, vars),
                ) {
                    if r > 0.1 && cx.is_finite() && cy.is_finite() && r.is_finite() {
                        let circle_segs = ((std::f64::consts::TAU * r
                            / (FAMILY_SKETCH_MIN_EDGE_MM * 1.1))
                            .floor() as usize)
                            .clamp(3, 32);
                        let mut pts = Vec::with_capacity(circle_segs);
                        let mut exprs = Vec::with_capacity(circle_segs);
                        for i in 0..circle_segs {
                            let ang =
                                (i as f64) * std::f64::consts::TAU / (circle_segs as f64);
                            let px = cx + r * ang.cos();
                            let py = cy + r * ang.sin();
                            pts.push([px, py]);
                            exprs.push([fmt_num_expr(px), fmt_num_expr(py)]);
                        }
                        match simplify_and_validate_family_loop(
                            PolygonLoop2d { pts, exprs },
                            FAMILY_SKETCH_MIN_EDGE_MM,
                        ) {
                            Ok(clean_lp) => closed_loops.push(clean_lp),
                            Err(reason) => {
                                open_or_invalid = true;
                                invalid_reasons.push(reason);
                            }
                        }
                        used_arc_or_circle = true;
                        continue;
                    }
                }
            }
            open_or_invalid = true;
            invalid_reasons.push("invalid circle segment in sketch".to_string());
            continue;
        }

        let Some(s_arr) = seg.get("start").and_then(Value::as_array) else {
            open_or_invalid = true;
            invalid_reasons.push("sketch segment missing 'start' point".to_string());
            continue;
        };
        let Some(e_arr) = seg.get("end").and_then(Value::as_array) else {
            open_or_invalid = true;
            invalid_reasons.push("sketch segment missing 'end' point".to_string());
            continue;
        };
        if s_arr.len() < 2 || e_arr.len() < 2 {
            open_or_invalid = true;
            invalid_reasons.push("sketch segment endpoint has fewer than 2 coordinates".to_string());
            continue;
        }
        let (Some(su), Some(sv), Some(eu), Some(ev)) = (
            eval_simple_expr(&s_arr[0], vars),
            eval_simple_expr(&s_arr[1], vars),
            eval_simple_expr(&e_arr[0], vars),
            eval_simple_expr(&e_arr[1], vars),
        ) else {
            open_or_invalid = true;
            invalid_reasons.push("sketch segment expression could not be evaluated".to_string());
            continue;
        };
        if !su.is_finite() || !sv.is_finite() || !eu.is_finite() || !ev.is_finite() {
            open_or_invalid = true;
            invalid_reasons.push("sketch segment has non-finite coordinates".to_string());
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

        // Arc segment: { start, end, turn/turn_deg: degrees CCW } or { start, end, mid }
        let resolved_turn_deg = seg
            .get("turn")
            .or_else(|| seg.get("turn_deg"))
            .and_then(|v| eval_simple_expr(v, vars))
            .filter(|t| t.is_finite() && t.abs() > 1e-4 && t.abs() < 359.999)
            .or_else(|| {
                let m_arr = seg.get("mid").and_then(Value::as_array)?;
                if m_arr.len() < 2 {
                    return None;
                }
                let mu = eval_simple_expr(&m_arr[0], vars)?;
                let mv = eval_simple_expr(&m_arr[1], vars)?;
                let arc_p = bimmux_geom::fit_arc_2d([su, sv], [mu, mv], [eu, ev])?;
                let deg = arc_p.sweep.to_degrees();
                (deg.is_finite() && deg.abs() > 1e-4 && deg.abs() < 359.999).then_some(deg)
            });
        if let Some(turn_deg) = resolved_turn_deg {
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
                let max_by_len = ((r * theta.abs() / (FAMILY_SKETCH_MIN_EDGE_MM * 1.1)).floor()
                    as usize)
                    .max(1);
                let n_steps = ((turn_deg.abs() / 15.0).ceil() as usize)
                    .clamp(4, 48)
                    .min(max_by_len);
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

    // Chain open segments into closed loops (segments may appear in any order).
    // Prefer exact endpoint matches (<= 1e-3 mm) before fuzzy closing (<= 0.5 mm)
    // so short (< 0.5 mm) segments are still consumed cleanly into the loop before
    // vertex simplification removes edges shorter than Revit's tolerance.
    let mut used = vec![false; open_segs.len()];
    const EXACT_SNAP_TOL: f64 = 1e-3;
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
            let tail = pts[pts.len() - 1];
            let head = pts[0];
            let close_dist = (tail[0] - head[0]).hypot(tail[1] - head[1]);
            if pts.len() >= 3 && close_dist <= EXACT_SNAP_TOL {
                pts.pop();
                exprs.pop();
                closed = true;
                break;
            }

            let mut exact_match: Option<(usize, bool, f64)> = None;
            let mut fuzzy_match: Option<(usize, bool, f64)> = None;
            for (j, seg) in open_segs.iter().enumerate() {
                if used[j] {
                    continue;
                }
                let d_fwd = (seg.0[0] - tail[0]).hypot(seg.0[1] - tail[1]);
                if d_fwd <= EXACT_SNAP_TOL && exact_match.is_none_or(|(_, _, bd)| d_fwd < bd) {
                    exact_match = Some((j, false, d_fwd));
                }
                if d_fwd <= SNAP_TOL && fuzzy_match.is_none_or(|(_, _, bd)| d_fwd < bd) {
                    fuzzy_match = Some((j, false, d_fwd));
                }
                let d_rev = (seg.1[0] - tail[0]).hypot(seg.1[1] - tail[1]);
                if d_rev <= EXACT_SNAP_TOL && exact_match.is_none_or(|(_, _, bd)| d_rev < bd) {
                    exact_match = Some((j, true, d_rev));
                }
                if d_rev <= SNAP_TOL && fuzzy_match.is_none_or(|(_, _, bd)| d_rev < bd) {
                    fuzzy_match = Some((j, true, d_rev));
                }
            }

            if let Some((j, rev, _)) = exact_match {
                used[j] = true;
                if rev {
                    pts.push(open_segs[j].0);
                    exprs.push(open_segs[j].2.clone());
                } else {
                    pts.push(open_segs[j].1);
                    exprs.push(open_segs[j].3.clone());
                }
                continue;
            }

            if pts.len() >= 3 && close_dist <= SNAP_TOL {
                pts.pop();
                exprs.pop();
                closed = true;
                break;
            }

            if let Some((j, rev, _)) = fuzzy_match {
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

        if closed {
            match simplify_and_validate_family_loop(
                PolygonLoop2d { pts, exprs },
                FAMILY_SKETCH_MIN_EDGE_MM,
            ) {
                Ok(clean_lp) => closed_loops.push(clean_lp),
                Err(reason) => {
                    open_or_invalid = true;
                    invalid_reasons.push(reason);
                }
            }
        } else {
            open_or_invalid = true;
            invalid_reasons.push("sketch segments do not form a closed loop".to_string());
        }
    }

    if closed_loops.is_empty() {
        return ExtractedSketchLoops {
            solids: Vec::new(),
            used_arc_or_circle,
            open_or_invalid: true,
            invalid_reasons,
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
        invalid_reasons,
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

#[allow(clippy::too_many_arguments)]
fn extract_parametric_family_spec(
    fam_name: &str,
    fam_key: &str,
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
    let mut had_non_mesh_forms = false;
    let mut dropped_reasons: Vec<String> = Vec::new();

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
            had_non_mesh_forms = true;
            dropped_reasons.push(format!("{}: unsupported '{}' geometry", form_id, reason));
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
        had_non_mesh_forms = true;

        let Some((frame, custom_plane_guid)) = resolve_form_plane_frame(form, &plane_frames) else {
            dropped_reasons.push(format!("{}: unsupported host plane/line", form_id));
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
            dropped_reasons.push(format!(
                "{}: blend contours or from/to bounds could not be extracted",
                form_id
            ));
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
            let exact_curve_loops = extract_bimc_sketch_curve_loops(sk, default_vars);
            let exact_curves = extract_bimc_sketch_curves(sk, default_vars).map(|(jc, _)| jc);
            let lossless_curves_preserved = exact_curve_loops.as_ref().is_some_and(|cl| {
                cl.all_lines_and_arcs
                    && cl.all_segments_chained
                    && !cl.solids.is_empty()
                    && cl.solids.len() == extracted.solids.len()
            });
            if extracted.used_arc_or_circle && !lossless_curves_preserved {
                diagnostics_out.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_FORM_CURVE_TESSELLATED",
                    "message": format!(
                        "Family '{}' form '{}' contains unsupported curved sketch segments that could not be preserved as lossless line/arc loops; tessellated to a polygon_extrusion approximation.",
                        fam_name, form_id
                    ),
                    "metrics": { "family": fam_name, "form_id": form_id }
                }));
            }
            if extracted.solids.is_empty() || (to_v - from_v).abs() < 0.1 {
                let detail = if (to_v - from_v).abs() < 0.1 {
                    "extrusion depth is less than 0.1 mm".to_string()
                } else if !extracted.invalid_reasons.is_empty() {
                    extracted.invalid_reasons.join(", ")
                } else {
                    "sketch could not be extracted into a closed extrusion polygon".to_string()
                };
                dropped_reasons.push(format!("{}: {}", form_id, detail));
                diagnostics_out.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                    "message": format!(
                        "Family '{}' form '{}' sketch could not be extracted into a closed extrusion polygon ({}); skipped instead of substituting a bounding box.",
                        fam_name, form_id, detail
                    ),
                    "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "invalid_sketch", "reason": detail }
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
            let mut matched_curve_solids: Vec<Option<usize>> = vec![None; extracted.solids.len()];
            if let Some(ref cl) = exact_curve_loops {
                if cl.all_lines_and_arcs && cl.all_segments_chained && cl.solids.len() == extracted.solids.len() {
                    let mut used_cs = vec![false; cl.solids.len()];
                    for (s_idx, solid) in extracted.solids.iter().enumerate() {
                        let s_area = polygon_area_xy_mm2(&solid.outer.pts);
                        let s_cx = solid.outer.pts.iter().map(|p| p[0]).sum::<f64>()
                            / (solid.outer.pts.len().max(1) as f64);
                        let s_cy = solid.outer.pts.iter().map(|p| p[1]).sum::<f64>()
                            / (solid.outer.pts.len().max(1) as f64);
                        let mut best: Option<(usize, f64)> = None;
                        for (c_idx, cs) in cl.solids.iter().enumerate() {
                            if used_cs[c_idx] {
                                continue;
                            }
                            let c_area = polygon_area_xy_mm2(&cs.outer_sampled);
                            let c_cx = cs.outer_sampled.iter().map(|p| p[0]).sum::<f64>()
                                / (cs.outer_sampled.len().max(1) as f64);
                            let c_cy = cs.outer_sampled.iter().map(|p| p[1]).sum::<f64>()
                                / (cs.outer_sampled.len().max(1) as f64);
                            let score = (c_cx - s_cx).hypot(c_cy - s_cy)
                                + (c_area - s_area).abs() / (s_area.max(1.0));
                            if best.is_none_or(|(_, bs)| score < bs) {
                                best = Some((c_idx, score));
                            }
                        }
                        if let Some((c_idx, _)) = best {
                            used_cs[c_idx] = true;
                            matched_curve_solids[s_idx] = Some(c_idx);
                        }
                    }
                }
            }

            for (s_idx, solid) in extracted.solids.iter().enumerate() {
                let Some(raw_mesh) =
                    build_polygon_extrusion_raw_mesh_in_frame(solid, &frame, from_v, to_v)
                else {
                    dropped_reasons.push(format!(
                        "{}: polygon extrusion mesh triangulation failed",
                        form_id
                    ));
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                        "message": format!(
                            "Family '{}' form '{}' polygon extrusion could not be triangulated into a valid solid mesh.",
                            fam_name, form_id
                        ),
                        "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "triangulation_failed" }
                    }));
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
                if let (Some(ref cl), Some(c_idx)) = (&exact_curve_loops, matched_curve_solids[s_idx]) {
                    let cs = &cl.solids[c_idx];
                    if extracted.used_arc_or_circle || multi || custom_plane_guid.is_some() {
                        fo.insert("curves".to_string(), Value::Array(cs.outer_curves.clone()));
                        if !cs.void_loops.is_empty() {
                            let vl_json: Vec<Value> = cs
                                .void_loops
                                .iter()
                                .map(|vl| Value::Array(vl.clone()))
                                .collect();
                            fo.insert("void_loops".to_string(), Value::Array(vl_json));
                        }
                    }
                } else if !extracted.used_arc_or_circle {
                    // Only attach fallback `exact_curves` for straight-line multi-solid / custom-plane
                    // sketches; never attach raw un-chained or non-circular curves when
                    // `BIMCRAFT_FORM_CURVE_TESSELLATED` was emitted.
                    if let Some(ref curves_arr) = exact_curves {
                        if s_idx == 0 {
                            if multi || custom_plane_guid.is_some() {
                                fo.insert("curves".to_string(), Value::Array(curves_arr.clone()));
                            }
                        } else {
                            fo.insert(
                                "curves_merged_into".to_string(),
                                json!(format!("{}_0", form_id)),
                            );
                        }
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
            dropped_reasons.push(format!("{}: missing valid sketch or from/to bounds", form_id));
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

    if had_non_mesh_forms && !dropped_reasons.is_empty() {
        let reason = dropped_reasons.join("; ");
        let dropped_entire = forms_out.is_empty();
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_FAMILY_PARAMETRIC_DROPPED",
            "message": if dropped_entire {
                format!(
                    "Family '{}' ({}) parametric geometry could not be converted ({}); dropped parametric block.",
                    fam_name, fam_key, reason
                )
            } else {
                format!(
                    "Family '{}' ({}) had parametric form(s) that could not be converted ({}).",
                    fam_name, fam_key, reason
                )
            },
            "metrics": {
                "family_name": fam_name,
                "family_key": fam_key,
                "reason": reason,
                "dropped_entire_parametric": dropped_entire
            }
        }));
    }

    if forms_out.is_empty() {
        return None;
    }

    // Preserve parametric 2D symbolic curves (exact formulas for flexing Door swings, arcs, dots, circles)
    let param_syms = crate::symbols_2d::extract_parametric_symbols_2d(fam_val);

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

#[allow(dead_code)]
pub fn convert_bimc_file(
    path: &Path,
    family_map: Option<&ResolvedFamilyMap>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
) -> Result<Value, CliError> {
    convert_bimc_file_with_drawings(
        path,
        family_map,
        origin_mode,
        only_ids,
        include_unused_families,
        false,
    )
}

pub fn convert_bimc_file_with_drawings(
    path: &Path,
    family_map: Option<&ResolvedFamilyMap>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
    include_drawings: bool,
) -> Result<Value, CliError> {
    let project = read_bimc_json(path)?;
    let sidecar = if include_drawings {
        crate::drawings::identity::load_sidecar(path)?
    } else {
        None
    };
    convert_bimc_project_with_drawings(
        &project,
        Some(path),
        family_map,
        origin_mode,
        only_ids,
        include_unused_families,
        include_drawings,
        sidecar.as_ref(),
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
    convert_bimc_project_with_drawings(
        project,
        source_path,
        family_map,
        origin_mode,
        only_ids,
        include_unused_families,
        false,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn convert_bimc_project_with_drawings(
    project: &Value,
    source_path: Option<&Path>,
    family_map: Option<&ResolvedFamilyMap>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
    include_drawings: bool,
    sidecar: Option<&crate::drawings::identity::DrawingSidecar>,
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
    let mut curtain_fam_to_orig: HashMap<String, String> = HashMap::new();
    let mut curtain_variants_by_orig: HashMap<String, BTreeSet<String>> = HashMap::new();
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
                    attach_bimc_room_bounding(&mut obj, el);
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

                    match convert_bimc_wall_profile(el, s, e, winfo.arc_deg, base_z, origin_shift) {
                        BimcWallProfileResult::None => {}
                        BimcWallProfileResult::Curves(profile_curves) => {
                            obj.insert("profile".to_string(), Value::Array(profile_curves));
                        }
                        BimcWallProfileResult::Unsupported { reason, loop_count } => {
                            let mut metrics = json!({
                                "kind": "wall",
                                "sync_key": winfo.sync_key,
                                "bimcraft_id": id_str,
                                "reason": reason,
                            });
                            if let Some(lc) = loop_count {
                                metrics["loop_count"] = json!(lc);
                            }
                            diagnostics_out.push(json!({
                                "filter": "bimmux-bimcraft",
                                "level": "warn",
                                "code": "BIMCRAFT_WALL_PROFILE_UNSUPPORTED",
                                "message": format!(
                                    "Wall {} ({}) has an unsupported profile that could not be exported: {}.",
                                    id_str, winfo.sync_key, reason
                                ),
                                "metrics": metrics
                            }));
                        }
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
                let raw_pts_for_roof = if cat == "roof" {
                    pts.clone()
                } else {
                    Vec::new()
                };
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
                let mut emitted_any_part = false;
                let split_count = parts_to_emit.len();
                for (part_idx, part) in parts_to_emit.into_iter().enumerate() {
                    if let Some(loop_curves) = polygon_to_curve_loop(&part.boundary, z) {
                        emitted_any_part = true;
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
                        attach_bimc_room_bounding(&mut obj, el);
                        if cat == "roof" {
                            let roof_slopes = compute_bimc_roof_slopes_for_read(
                                el,
                                &raw_pts_for_roof,
                                &part.boundary,
                            );
                            if let Some(slope) = roof_slopes.slope_deg {
                                obj.insert("slope_deg".to_string(), json!(slope));
                            }
                            if let Some(edge_slopes) = roof_slopes.edge_slopes {
                                obj.insert("edge_slopes".to_string(), Value::Array(edge_slopes));
                            }
                            if part_idx == 0 {
                                for reason in roof_slopes.unsupported_reasons {
                                    diagnostics_out.push(json!({
                                        "filter": "bimmux-bimcraft",
                                        "level": "warn",
                                        "code": "BIMCRAFT_ROOF_SLOPE_UNSUPPORTED",
                                        "sync_key": part_sk,
                                        "reason": reason,
                                        "message": format!(
                                            "Roof '{}' uses unsupported slope feature ({}); boundary edge_slopes alone cannot fully represent it.",
                                            part_sk, reason
                                        ),
                                        "metrics": {
                                            "kind": "roof",
                                            "sync_key": part_sk,
                                            "reason": reason,
                                        }
                                    }));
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
                if cat == "roof" && !emitted_any_part {
                    let roof_slopes =
                        compute_bimc_roof_slopes_for_read(el, &raw_pts_for_roof, &[]);
                    for reason in roof_slopes.unsupported_reasons {
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_ROOF_SLOPE_UNSUPPORTED",
                            "sync_key": sk,
                            "reason": reason,
                            "message": format!(
                                "Roof '{}' uses unsupported slope feature ({}); boundary edge_slopes alone cannot fully represent it.",
                                sk, reason
                            ),
                            "metrics": {
                                "kind": "roof",
                                "sync_key": sk,
                                "reason": reason,
                            }
                        }));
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
                            let (cw_fam, cw_ty) = cell_families.add(
                                &fam_name,
                                fam_val,
                                &type_name,
                                &c,
                                plan.thickness,
                            );
                            curtain_fam_to_orig.insert(cw_fam.clone(), fam_name.clone());
                            curtain_variants_by_orig
                                .entry(fam_name.clone())
                                .or_default()
                                .insert(cw_fam.clone());
                            (cw_fam, cw_ty)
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
                    let is_mirrored = el.get("mirrored").and_then(Value::as_bool).unwrap_or(false);
                    // Right-handed vs mirrored convention for hosted doors/windows (ARC-248):
                    //   - Wall direction u = (ux, uy), exterior normal n = (-uy, ux), with u x n = +Z.
                    //   - `facing = [-uy * f_sign, ux * f_sign, 0.0]`.
                    //   - For unmirrored openings (`mirrored == false`), emit the right-handed `hand`
                    //     aligned with `facing`: `hand = [facing_y, -facing_x, 0.0]` (`hand x facing = +Z`)
                    //     so Revit places the instance unmirrored (`Mirrored == false`, never calling an
                    //     unbalanced `flipHand()`).
                    //   - When explicit `mirrored == true` is set, negate `hand` to `[-facing_y, facing_x, 0.0]`
                    //     (`hand x facing = -Z`) and emit `mirrored: true` so Revit mirrors the instance.
                    //   - BIMCraft hinge/swing side (`flip_hand`) is preserved in `extensions.hinge_side`
                    //     ("start" / "end") and `extensions.bimcraft_flip_hand` for lossless round-trip.
                    let f_sign = if flip_facing { -1.0 } else { 1.0 };
                    let facing_x = -uy * f_sign;
                    let facing_y = ux * f_sign;
                    let (hand_x, hand_y) = if is_mirrored {
                        (-facing_y, facing_x)
                    } else {
                        (facing_y, -facing_x)
                    };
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
                    obj.insert("facing".to_string(), json!([facing_x, facing_y, 0.0]));
                    obj.insert("hand".to_string(), json!([hand_x, hand_y, 0.0]));
                    if is_mirrored {
                        obj.insert("mirrored".to_string(), json!(true));
                    }
                    attach_bimcraft_params(&mut obj, el, &guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    let mut op_ext = json!({
                        "bimcraft_id": id_str,
                        "bimcraft_guid": guid,
                        "bimcraft_category": cat,
                        "hinge_side": if flip_hand { "end" } else { "start" },
                        "bimcraft_flip_hand": flip_hand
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

                    // HostRef::Face support (`host: { host: { face: { element, face } }, uv, offset }` or direct `{ face: ... }`)
                    let resolved_face_host = extract_component_face_host(el).and_then(
                        |(host_guid, face_role, uv, host_offset)| {
                            host_sync_keys_by_guid
                                .get(&host_guid)
                                .cloned()
                                .map(|host_sk| (host_sk, face_role, uv, host_offset))
                        },
                    );
                    let is_mirrored = el.get("mirrored").and_then(Value::as_bool).unwrap_or(false);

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
                        // Unhosted BIMCraft components with `mirrored: true` reflect across local Y
                        // (`Rot(angle) * MirrorY`), whereas IR / bimmux-geom / Revit mirror across
                        // local X (`Rot(rotation_deg) * MirrorX`). Shift by 180 deg so both match:
                        // `Rot(angle) * MirrorY == Rot(angle + 180 deg) * MirrorX`.
                        let ir_rot = if resolved_face_host.is_none() {
                            mirror_axis_adjusted_angle_deg(angle, is_mirrored)
                        } else {
                            angle
                        };
                        obj.insert("rotation_deg".to_string(), json!(ir_rot));
                    }

                    if let Some((host_sk, face_role, uv, host_offset)) = resolved_face_host {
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

                    if is_mirrored {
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
                    attach_bimc_room_bounding(&mut obj, el);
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
            "roomseparator" => {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                if let Some(rs_el) = crate::room_separators::read_bimc_room_separator(
                    id_str,
                    guid,
                    &slug,
                    el,
                    rt_sync_key,
                    rt_unique_id.as_deref(),
                    &lvl_name,
                    lvl_elev,
                    origin_shift,
                ) {
                    elements_out.push(rs_el);
                }
            }
            "dimension" | "tag" | "elevation" | "section" | "sheet" | "annotation"
            | "viewport" | "text" | "spot" | "schedule" | "view3d" | "view" | "plan"
            | "ceilingplan" | "detailline" | "detail_line"
            | "filledregion" | "maskingregion" | "callout" | "legend" | "drafting"
            | "scopebox" | "referenceplane" | "refplane" | "group" | "picture"
            // Tags of BIMCraft's `Element` enum; those above without a match there come from older files.
            | "line" | "region" | "planview" | "detail" | "image" | "table" | "detailgroup"
            | "repeatingdetail" | "northarrow" | "dimension3d" | "rebardetail"
            | "panelschedule" | "project" => {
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

    // ARC-248: Only keep the `" (curtain)"` suffix when a wall-hosted / non-curtain family
    // with the exact same name also exists in the model (or when multiple curtain-wall
    // thickness variants exist for the same base family). When used exclusively inside
    // curtain wall cells as a single variant, keep the clean original `family_name`.
    let mut rename_curtain_family: HashMap<String, String> = HashMap::new();
    let mut clean_curtain_only_families: BTreeSet<String> = BTreeSet::new();
    for (curtain_name, orig_fam) in &curtain_fam_to_orig {
        let variant_count = curtain_variants_by_orig
            .get(orig_fam)
            .map_or(0, BTreeSet::len);
        let collides_with_hosted = referenced_families.contains(orig_fam)
            || (!referenced_project_door_types.is_empty() && orig_fam == &project_door_fam_name)
            || (!referenced_project_window_types.is_empty() && orig_fam == &project_window_fam_name);
        if !collides_with_hosted && variant_count == 1 && curtain_name != orig_fam {
            rename_curtain_family.insert(curtain_name.clone(), orig_fam.clone());
            clean_curtain_only_families.insert(orig_fam.clone());
        }
    }
    if !rename_curtain_family.is_empty() {
        for el in &mut elements_out {
            let Some(obj) = el.as_object_mut() else {
                continue;
            };
            if obj.get("kind").and_then(Value::as_str) != Some("family_instance") {
                continue;
            }
            let Some(cur_fam) = obj
                .get("family_name")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            if let Some(clean_name) = rename_curtain_family.get(&cur_fam) {
                let clean_ref = format!("{}/{}", source_id, sanitize_key_token(clean_name));
                let ty_name = obj
                    .get("type_name")
                    .and_then(Value::as_str)
                    .unwrap_or("Default")
                    .to_string();
                obj.insert("family_name".to_string(), json!(clean_name));
                obj.insert("family_ref".to_string(), json!(clean_ref));
                obj.insert("name".to_string(), json!(format!("{} {}", clean_name, ty_name)));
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
            if clean_curtain_only_families.contains(fam_name) {
                continue;
            }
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

        for (raw_fam_name, fam_val) in
            cell_families.definitions(fams_obj, |f, t| strip_family_prefix(f, t).to_string())
        {
            let fam_name = rename_curtain_family
                .get(&raw_fam_name)
                .cloned()
                .unwrap_or(raw_fam_name);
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

    crate::shafts::dedupe_split_part_keys(&mut elements_out);

    let drawings_export = if include_drawings {
        Some(crate::drawings::extract_drawings_doc(
            root,
            &sorted_entries,
            &elements_out,
            &guid_to_name,
            origin_shift,
            only_ids,
            sidecar,
        )?)
    } else {
        None
    };

    // BIMCraft keeps a property line flat on its level; the site boundary runs on the terrain.
    bimmux_geom::drape_property_lines(&mut elements_out, 1.0);
    // ARC-244: Stamp structured `lossy` metadata on elements that underwent genuine lossy
    // simplification during read, and emit a single grouped `BIMCRAFT_LOSSY_SUMMARY`.
    stamp_lossy_tags_and_summary(
        root,
        &guid_to_name,
        &system_types_out,
        &mut elements_out,
        &mut diagnostics_out,
    );

    let mut ir = Map::new();
    let emit_v04 = drawings_export.is_some();
    ir.insert(
        "schema_version".to_string(),
        json!(if emit_v04 { "0.4" } else { "0.3" }),
    );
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
    if let Some(drw) = drawings_export {
        ir.insert(
            "annotation_types".to_string(),
            Value::Array(drw.annotation_types),
        );
        ir.insert("drawings".to_string(), drw.drawings_doc);
        diagnostics_out.extend(drw.diagnostics);
    }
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

const LOSSY_SIMPLIFICATION_CODES: &[&str] = &[
    "BIMCRAFT_FORM_CURVE_TESSELLATED",
    "BIMCRAFT_WALL_PROFILE_UNSUPPORTED",
    "BIMCRAFT_ROOF_SLOPE_UNSUPPORTED",
    "BIMCRAFT_FAMILY_PARAMETRIC_DROPPED",
    "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
    "BIMCRAFT_CURTAIN_MULLION_SHIFT",
    "BIMCRAFT_CURTAIN_MIXED_MULLIONS",
    "BIMCRAFT_CURTAIN_SIMPLIFIED",
    "BIMCRAFT_RAILING_EXTRA_HOSTS_UNSUPPORTED",
    "BIMCRAFT_RAILING_SURFACE_HOST_UNSUPPORTED",
    "BIMCRAFT_RAILING_STAIR_HOST_APPROXIMATED",
];

fn collect_mullion_names_in_curtain_layout(
    layout: &Value,
    guid_to_name: &HashMap<String, String>,
    out: &mut BTreeSet<String>,
) {
    let resolve = |raw: &str| -> String {
        guid_to_name
            .get(raw)
            .cloned()
            .unwrap_or_else(|| raw.to_string())
    };
    for grid_key in ["vertical", "horizontal"] {
        if let Some(rows) = layout.get(grid_key).and_then(Value::as_array) {
            for row in rows {
                if let Some(cells) = row.as_array() {
                    for cell in cells {
                        if let Some(t) = cell.get("type").and_then(Value::as_str) {
                            out.insert(resolve(t));
                        }
                    }
                }
            }
        }
    }
    if let Some(borders) = layout.get("borders").and_then(Value::as_object) {
        for side_val in borders.values() {
            if let Some(t) = side_val.get("type").and_then(Value::as_str) {
                out.insert(resolve(t));
            }
        }
    }
}

fn stamp_lossy_tags_and_summary(
    root: &Map<String, Value>,
    guid_to_name: &HashMap<String, String>,
    system_types_out: &[Value],
    elements_out: &mut [Value],
    diagnostics_out: &mut Vec<Value>,
) {
    let mut by_sync_key: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_bimc_id: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_fam_name: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_fam_key: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_curtain_wall_type: HashMap<String, Vec<usize>> = HashMap::new();

    for (idx, el) in elements_out.iter().enumerate() {
        if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
            by_sync_key.entry(sk.to_string()).or_default().push(idx);
        }
        if let Some(ext) = el.get("extensions").and_then(Value::as_object) {
            if let Some(bid) = ext.get("bimcraft_id").and_then(Value::as_str) {
                by_bimc_id.entry(bid.to_string()).or_default().push(idx);
            }
            if let Some(bf) = ext.get("bimcraft_family").and_then(Value::as_str) {
                by_fam_name.entry(bf.to_string()).or_default().push(idx);
            }
        }
        if let Some(fname) = el.get("family_name").and_then(Value::as_str) {
            by_fam_name.entry(fname.to_string()).or_default().push(idx);
        }
        if let Some(fref) = el.get("family_ref").and_then(Value::as_str) {
            by_fam_key.entry(fref.to_string()).or_default().push(idx);
        }
        if el.get("kind").and_then(Value::as_str) == Some("wall")
            && el.get("curtain").is_some()
        {
            if let Some(tn) = el.get("type_name").and_then(Value::as_str) {
                by_curtain_wall_type
                    .entry(tn.to_string())
                    .or_default()
                    .push(idx);
            }
        }
    }

    // Map each BIMCraft mullion type name -> set of curtain wall type names that use it.
    let mut mullion_to_wall_types: HashMap<String, BTreeSet<String>> = HashMap::new();
    if let Some(wtypes) = root
        .get("types")
        .and_then(|t| t.get("wall"))
        .and_then(Value::as_object)
    {
        for (wt_name, wt_val) in wtypes {
            if let Some(layout) = wt_val.get("curtain").filter(|v| v.is_object()) {
                let mut mnames = BTreeSet::new();
                collect_mullion_names_in_curtain_layout(layout, guid_to_name, &mut mnames);
                for mn in mnames {
                    mullion_to_wall_types
                        .entry(mn)
                        .or_default()
                        .insert(wt_name.clone());
                }
            }
        }
    }
    for st in system_types_out {
        if st.get("kind").and_then(Value::as_str) != Some("wall") {
            continue;
        }
        let Some(wt_name) = st.get("name").and_then(Value::as_str) else {
            continue;
        };
        if let Some(mulls) = st
            .get("curtain")
            .and_then(|c| c.get("mullions"))
            .and_then(Value::as_object)
        {
            for mval in mulls.values().filter_map(Value::as_str) {
                mullion_to_wall_types
                    .entry(mval.to_string())
                    .or_default()
                    .insert(wt_name.to_string());
                if let Some((base, _)) = mval.rsplit_once(" (") {
                    mullion_to_wall_types
                        .entry(base.to_string())
                        .or_default()
                        .insert(wt_name.to_string());
                }
            }
        }
    }

    let mut per_element_reasons: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    let mut per_element_messages: BTreeMap<usize, Vec<String>> = BTreeMap::new();

    for diag in diagnostics_out.iter() {
        let Some(code) = diag.get("code").and_then(Value::as_str) else {
            continue;
        };
        if !LOSSY_SIMPLIFICATION_CODES.contains(&code) {
            continue;
        }
        let msg = diag
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(code)
            .trim()
            .to_string();
        let metrics = diag.get("metrics").and_then(Value::as_object);
        let mut targets: BTreeSet<usize> = BTreeSet::new();

        if let Some(sk) = metrics
            .and_then(|m| m.get("sync_key"))
            .and_then(Value::as_str)
            .or_else(|| diag.get("sync_key").and_then(Value::as_str))
        {
            if let Some(idxs) = by_sync_key.get(sk) {
                targets.extend(idxs.iter().copied());
            }
        }
        if targets.is_empty() {
            if let Some(bid) = metrics
                .and_then(|m| m.get("bimcraft_id"))
                .and_then(Value::as_str)
            {
                if let Some(idxs) = by_bimc_id.get(bid) {
                    targets.extend(idxs.iter().copied());
                }
            }
        }

        if matches!(
            code,
            "BIMCRAFT_FORM_CURVE_TESSELLATED"
                | "BIMCRAFT_FAMILY_PARAMETRIC_DROPPED"
                | "BIMCRAFT_UNSUPPORTED_FAMILY_FORM"
        ) {
            if let Some(fkey) = metrics
                .and_then(|m| m.get("family_key"))
                .and_then(Value::as_str)
            {
                if let Some(idxs) = by_fam_key.get(fkey) {
                    targets.extend(idxs.iter().copied());
                }
            }
            for k in ["family", "family_name"] {
                if let Some(fname) = metrics.and_then(|m| m.get(k)).and_then(Value::as_str) {
                    if let Some(idxs) = by_fam_name.get(fname) {
                        targets.extend(idxs.iter().copied());
                    }
                }
            }
        } else if code == "BIMCRAFT_CURTAIN_MULLION_SHIFT" {
            if let Some(mtypes) = metrics
                .and_then(|m| m.get("types"))
                .and_then(Value::as_array)
            {
                for mt in mtypes.iter().filter_map(Value::as_str) {
                    if let Some(wtypes) = mullion_to_wall_types.get(mt) {
                        for wt in wtypes {
                            if let Some(idxs) = by_curtain_wall_type.get(wt) {
                                targets.extend(idxs.iter().copied());
                            }
                        }
                    }
                }
            }
        } else if code == "BIMCRAFT_CURTAIN_MIXED_MULLIONS" {
            if let Some(wtypes) = metrics
                .and_then(|m| m.get("types"))
                .and_then(Value::as_array)
            {
                for wt in wtypes.iter().filter_map(Value::as_str) {
                    if let Some(idxs) = by_curtain_wall_type.get(wt) {
                        targets.extend(idxs.iter().copied());
                    }
                }
            }
        }

        for idx in targets {
            per_element_reasons
                .entry(idx)
                .or_default()
                .insert(code.to_string());
            let msgs = per_element_messages.entry(idx).or_default();
            if !msg.is_empty() && !msgs.contains(&msg) {
                msgs.push(msg.clone());
            }
        }
    }

    if per_element_reasons.is_empty() {
        return;
    }

    let mut counts_by_reason: BTreeMap<String, usize> = BTreeMap::new();
    for (&idx, reasons) in &per_element_reasons {
        for r in reasons {
            *counts_by_reason.entry(r.clone()).or_insert(0) += 1;
        }
        let reasons_vec: Vec<String> = reasons.iter().cloned().collect();
        let summary = per_element_messages
            .get(&idx)
            .map(|m| m.join("; "))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| reasons_vec.join(", "));
        let lossy_obj = json!({
            "reasons": reasons_vec,
            "summary": summary,
        });
        if let Some(obj) = elements_out.get_mut(idx).and_then(Value::as_object_mut) {
            obj.insert("lossy".to_string(), lossy_obj.clone());
            let ext_entry = obj
                .entry("extensions".to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(ext_obj) = ext_entry.as_object_mut() {
                ext_obj.insert("lossy".to_string(), lossy_obj);
            }
        }
    }

    let total_simplified = per_element_reasons.len();
    let breakdown = counts_by_reason
        .iter()
        .map(|(code, count)| format!("{code}: {count}"))
        .collect::<Vec<_>>()
        .join(", ");
    diagnostics_out.push(json!({
        "filter": "bimmux-bimcraft",
        "level": "warn",
        "code": "BIMCRAFT_LOSSY_SUMMARY",
        "message": format!(
            "Simplified {total_simplified} element(s) during BIMCraft -> IR conversion ({breakdown})."
        ),
        "metrics": {
            "simplified_elements": total_simplified,
            "counts_by_reason": counts_by_reason,
        }
    }));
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
        def_key,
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
                if let [(mat, meshes)] = &mat_groups[..] {
                    let mut baked_entry = Map::new();
                    baked_entry.insert("mesh".to_string(), merge_raw_meshes(meshes));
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
    let symbols_2d_out = crate::symbols_2d::extract_static_symbols_2d(
        fam_name,
        fam_val,
        &default_vars,
        eval_simple_expr,
        diagnostics_out,
    );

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
            json!({
                "ok": true,
                "out": out_path.display().to_string(),
                "revit_ver": revit_ver,
                "categories_mapped": map.categories.len(),
                "matching_rows_scanned": matched_rows,
            })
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

/// The writer adds entries to these sections. One of a wrong type means a damaged file: an error is better than
/// starting the section anew and losing what it holds.
fn check_base_sections(project: &Map<String, Value>) -> Result<(), CliError> {
    let check = |parent: &Map<String, Value>, prefix: &str, keys: &[&str]| {
        let wrong = keys
            .iter()
            .find(|k| parent.get(**k).is_some_and(|v| !v.is_object() && !v.is_null()));
        match wrong {
            Some(key) => Err(CliError::validation(
                "INVALID_BIMC",
                format!("'{prefix}{key}' of the base project must be a JSON object."),
                "Pass a valid .bimc project file to --base.",
                None,
            )),
            None => Ok(()),
        }
    };
    check(project, "", &["elements", "families", "library", "materials", "parameters", "types"])?;
    match project.get("types").and_then(Value::as_object) {
        Some(types) => check(
            types,
            "types.",
            &[
                "ceiling", "column", "curtain_panel", "door", "floor", "mullion", "railing", "roof", "runs", "stair",
                "structural_column", "toposolid", "wall", "window",
            ],
        ),
        None => Ok(()),
    }
}

fn ensure_required_types_buckets(project: &mut Map<String, Value>) {
    let types = object_mut(project, "types");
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
    let lib = object_mut(project, "library");
    let mat_guid = ensure_library_entry(lib, next_id, "material", mat_name);
    let mats = object_mut(project, "materials");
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
    ir_elem_thickness_by_type: &HashMap<(String, String), f64>,
    fallback_warned_types: &mut HashSet<(String, String)>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    diagnostics: &mut Vec<Value>,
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
                let lib = object_mut(project, "library");
                let _ = ensure_library_entry(lib, next_id, "type:mullion", name);
                let m_map = object_mut(object_mut(project, "types"), "mullion");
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
                let lib = object_mut(project, "library");
                let _ = ensure_library_entry(lib, next_id, "type:curtainpanel", name);
                let p_map = object_mut(object_mut(project, "types"), "curtain_panel");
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
                object_mut(object_mut(project, "types"), "wall")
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
                            object_mut(object_mut(proj, "types"), "curtain_panel")
                                .insert(
                                    pname.to_string(),
                                    json!({ "thickness": 24.0, "offset": 0.0, "material": "" }),
                                );
                        }
                        let lib = object_mut(proj, "library");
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
                            object_mut(object_mut(proj, "types"), "mullion")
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
                        let lib = object_mut(proj, "library");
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

                let lib = object_mut(project, "library");
                let _ = ensure_library_entry(lib, next_id, "type:wall", name);
                object_mut(object_mut(project, "types"), "wall")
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

        let thick = if !out_layers.is_empty() && layer_sum > 0.0 {
            layer_sum
        } else {
            out_layers.clear();
            let elem_th = ir_elem_thickness_by_type
                .get(&(kind.to_string(), name.to_string()))
                .copied();
            let st_th = st
                .get("thickness_mm")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0);
            if let Some(th) = elem_th
                .or(st_th)
                .or_else(|| parse_thickness_from_type_name(name))
            {
                th
            } else {
                let fallback_mm = default_surface_thickness_mm(kind);
                emit_type_thickness_fallback_warn(
                    kind,
                    name,
                    fallback_mm,
                    fallback_warned_types,
                    diagnostics,
                );
                fallback_mm
            }
        };

        let lib = object_mut(project, "library");
        let _ = ensure_library_entry(lib, next_id, &format!("type:{}", kind), name);
        let mut to = Map::new();
        to.insert("thickness".to_string(), json!(thick));
        if !out_layers.is_empty() {
            to.insert("layers".to_string(), Value::Array(out_layers));
        }
        object_mut(object_mut(project, "types"), kind)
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

/// Resolve BIMCraft `flip_hand` from IR `hand` (and optional `extensions.hinge_side`).
///
/// Sign convention:
/// - BIMCraft (`render.rs`, `family.rs`): wall tangent `u = (ux, uy)` runs `start -> end`.
///   `flip_hand = false` places the hinge at the start jamb (`-u`), while `flip_hand = true`
///   places the hinge at the end jamb (`+u`).
/// - Revit / IR (`M_Single-Flush`, `HandOrientation`): `hand` points TOWARD the physical
///   hinge jamb. Thus `dot(hand, u) > 0` means hinge at `+u` (end jamb) -> `flip_hand = true`,
///   and `dot(hand, u) < 0` means hinge at `-u` (start jamb) -> `flip_hand = false`.
/// - Optional `extensions.hinge_side` overrides `hand` when explicitly set:
///   `"start"` / `"left"` / `"minus_u"` -> `false`; `"end"` / `"right"` / `"plus_u"` -> `true`;
///   or a `[hx, hy, ...]` direction vector pointing toward the hinge jamb.
fn resolve_opening_flip_hand(el: &Value, ux: f64, uy: f64) -> bool {
    if let Some(hs) = el.get("extensions").and_then(|x| x.get("hinge_side")) {
        if let Some(s) = hs.as_str() {
            match s.trim().to_ascii_lowercase().as_str() {
                "start" | "left" | "minus_u" | "-u" => return false,
                "end" | "right" | "plus_u" | "+u" => return true,
                _ => {}
            }
        } else if let Some(arr) = hs.as_array() {
            if let (Some(hx), Some(hy)) = (
                arr.first().and_then(Value::as_f64).filter(|v| v.is_finite()),
                arr.get(1).and_then(Value::as_f64).filter(|v| v.is_finite()),
            ) {
                let dot = hx * ux + hy * uy;
                if dot.abs() > 1e-9 {
                    return dot > 0.0;
                }
            }
        }
    }
    if let Some((hx, hy)) = el.get("hand").and_then(Value::as_array).and_then(|a| {
        Some((
            a.first()?.as_f64().filter(|v| v.is_finite())?,
            a.get(1)?.as_f64().filter(|v| v.is_finite())?,
        ))
    }) {
        let dot = hx * ux + hy * uy;
        if dot.abs() > 1e-9 {
            return dot > 0.0;
        }
    }
    el.get("extensions")
        .and_then(|x| x.get("bimcraft_flip_hand"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParsedLengthUnit {
    None,
    Mm,
    Cm,
    M,
    Inch,
    Foot,
}

impl ParsedLengthUnit {
    fn to_mm_factor(self) -> f64 {
        match self {
            ParsedLengthUnit::None | ParsedLengthUnit::Mm => 1.0,
            ParsedLengthUnit::Cm => 10.0,
            ParsedLengthUnit::M => 1000.0,
            ParsedLengthUnit::Inch => 25.4,
            ParsedLengthUnit::Foot => 304.8,
        }
    }
}

/// Parse a leading number + optional unit (including imperial feet-inches like `3'-0"` or `36"`).
/// Returns `(raw_value_in_unit_or_mm, unit, consumed_bytes)`.
fn parse_dim_token(s: &str) -> Option<(f64, ParsedLengthUnit, usize)> {
    parse_dim_token_inner(s, false)
}

fn parse_dim_token_inner(s: &str, allow_zero: bool) -> Option<(f64, ParsedLengthUnit, usize)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut saw_digit = false;
    let mut saw_dot = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            saw_digit = true;
            i += 1;
        } else if (b == b'.' || b == b',') && !saw_dot && saw_digit {
            // Only treat comma as decimal separator when followed by a digit
            if b == b',' && !bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                break;
            }
            saw_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if !saw_digit {
        return None;
    }
    let num_str = s[..i].replace(',', ".");
    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() || (allow_zero && val < 0.0) || (!allow_zero && val <= 0.0) {
        return None;
    }

    // Optional spaces before unit
    let rest_after_num = &s[i..];
    let ws_len = rest_after_num.len() - rest_after_num.trim_start().len();
    let after_ws = &rest_after_num[ws_len..];

    // Check imperial feet + optional `-inches"` (e.g. `3'-0"`, `3' 6"`, `3'`)
    if !allow_zero {
        if let Some(after_ft) = after_ws
            .strip_prefix('\'')
            .or_else(|| after_ws.strip_prefix('′'))
        {
            let mut consumed = i + ws_len + (after_ws.len() - after_ft.len());
            let trimmed = after_ft.trim_start();
            let skipped = after_ft.len() - trimmed.len();
            let maybe_in = trimmed.strip_prefix('-').map(|t| (t.trim_start(), true));
            let (in_src, extra_skip) = if let Some((t, _)) = maybe_in {
                (t, after_ft.len() - t.len())
            } else {
                (trimmed, skipped)
            };
            if let Some((in_val, in_unit, in_len)) = parse_dim_token_inner(in_src, true) {
                if matches!(in_unit, ParsedLengthUnit::Inch | ParsedLengthUnit::None)
                    && (in_unit == ParsedLengthUnit::Inch || maybe_in.is_some())
                {
                    let total_mm = val * 304.8 + in_val * 25.4;
                    consumed = i + ws_len + (after_ws.len() - after_ft.len()) + extra_skip + in_len;
                    return Some((total_mm, ParsedLengthUnit::Mm, consumed));
                }
            }
            return Some((val, ParsedLengthUnit::Foot, consumed));
        }
    }

    // Double-quote / prime inch symbol
    if let Some(after_in) = after_ws
        .strip_prefix('"')
        .or_else(|| after_ws.strip_prefix('″'))
    {
        let consumed = i + ws_len + (after_ws.len() - after_in.len());
        return Some((val, ParsedLengthUnit::Inch, consumed));
    }

    // Alphabetic unit suffix (Latin or Cyrillic); ensure it is not followed by another letter
    let unit_candidates: &[(&str, ParsedLengthUnit)] = &[
        ("mm", ParsedLengthUnit::Mm),
        ("мм", ParsedLengthUnit::Mm),
        ("cm", ParsedLengthUnit::Cm),
        ("см", ParsedLengthUnit::Cm),
        ("in", ParsedLengthUnit::Inch),
        ("ft", ParsedLengthUnit::Foot),
        ("m", ParsedLengthUnit::M),
        ("м", ParsedLengthUnit::M),
    ];
    let after_ws_lower = after_ws.to_lowercase();
    for &(u_str, u_kind) in unit_candidates {
        if after_ws_lower.starts_with(u_str) {
            // Map byte length on original string by counting chars of u_str
            let char_count = u_str.chars().count();
            let orig_unit_bytes: usize = after_ws
                .chars()
                .take(char_count)
                .map(char::len_utf8)
                .sum();
            let next_char = after_ws[orig_unit_bytes..].chars().next();
            if next_char.is_none_or(|c| !c.is_alphabetic()) {
                return Some((val, u_kind, i + ws_len + orig_unit_bytes));
            }
        }
    }

    Some((val, ParsedLengthUnit::None, i))
}

fn default_surface_thickness_mm(kind: &str) -> f64 {
    match kind {
        "ceiling" => 20.0,
        "roof" => 300.0,
        _ => 200.0,
    }
}

/// Parse a single explicit-unit thickness in mm from a wall/floor/roof/ceiling type name such as
/// `"Generic Floor - 400mm"`, `"Generic - 150mm"`, `"Slab 250 mm"`, `"Стена 200мм"`, `"Wall 12\""`,
/// `"Box 200mm"`, or `"Floor 0.4m"`. Requires an explicit length unit so bare numbers like
/// `"Type 2"` or `"C25"` are never mistaken for thicknesses, and rejects either half of a 2D
/// `W x H` dimension pair (e.g. `"600 x 600mm Grid"`, `"2' x 4' ACT System"`, `"Tile 300mm x 600mm"`).
fn parse_thickness_from_type_name(type_name: &str) -> Option<f64> {
    const MIN_THICK_MM: f64 = 1.0;
    const MAX_THICK_MM: f64 = 5000.0;

    let mut pos = 0;
    while pos < type_name.len() {
        let ch = type_name[pos..].chars().next()?;
        if ch.is_ascii_digit() {
            let prev = type_name[..pos].chars().next_back();
            let mid_token = prev.is_some_and(|p| p.is_alphanumeric() || p == '.');
            if !mid_token {
                if let Some((val, unit, len)) = parse_dim_token(&type_name[pos..]) {
                    if unit != ParsedLengthUnit::None {
                        let before = type_name[..pos].trim_end();
                        let preceded_by_pair_sep = before.chars().next_back().is_some_and(|c| {
                            if matches!(c, '×' | '*') {
                                true
                            } else if matches!(c, 'x' | 'X' | 'х' | 'Х') {
                                before[..before.len() - c.len_utf8()]
                                    .chars()
                                    .next_back()
                                    .is_none_or(|pc| !pc.is_alphabetic())
                            } else {
                                false
                            }
                        });
                        let after = type_name[pos + len..].trim_start();
                        let followed_by_pair_sep = after.chars().next().is_some_and(|c| {
                            if matches!(c, '×' | '*') {
                                true
                            } else if matches!(c, 'x' | 'X' | 'х' | 'Х') {
                                after[c.len_utf8()..]
                                    .chars()
                                    .next()
                                    .is_none_or(|nc| !nc.is_alphabetic())
                            } else {
                                false
                            }
                        });
                        if !preceded_by_pair_sep && !followed_by_pair_sep {
                            let mm = val * unit.to_mm_factor();
                            if mm.is_finite() && (MIN_THICK_MM..=MAX_THICK_MM).contains(&mm) {
                                return Some(mm);
                            }
                        }
                    }
                }
            }
        }
        pos += ch.len_utf8();
    }
    None
}

fn read_ir_element_thickness_mm(el: &Value, unit_scale: f64) -> Option<f64> {
    el.get("thickness_mm")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| {
            el.get("thickness")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v * unit_scale)
        })
}

fn emit_type_thickness_fallback_warn(
    kind: &str,
    type_name: &str,
    fallback_mm: f64,
    warned: &mut HashSet<(String, String)>,
    diagnostics: &mut Vec<Value>,
) {
    if warned.insert((kind.to_string(), type_name.to_string())) {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_TYPE_THICKNESS_FALLBACK",
            "message": format!(
                "Could not determine thickness for {kind} type '{type_name}' from element, system_types, --base, or type name; falling back to {fallback_mm:.1} mm."
            ),
            "metrics": {
                "kind": kind,
                "type_name": type_name,
                "fallback_mm": fallback_mm
            }
        }));
    }
}

/// Ensure `project.types[kind][type_name]` exists with its resolved thickness in strict priority:
/// 1. Explicit IR element `thickness_mm` (or `thickness * unit_scale`)
/// 2. Matching `system_types[]` entry (`layers` sum or `thickness_mm`)
/// 3. Existing `--base` `types.<kind>.<type_name>.thickness`
/// 4. Structured single-dimension parsing from `type_name` (e.g. `"400mm"`, `"150 mm"`, `"200мм"`, `"12\""`)
/// 5. Kind-specific fallback (`ceiling => 20.0`, `roof => 300.0`, `wall | floor => 200.0` mm)
///    WITH explicit `"BIMCRAFT_TYPE_THICKNESS_FALLBACK"` warning.
///
/// Never clobbers compound layered or curtain wall types (where BIMCraft enforces `thickness == sum(layers)`).
#[allow(clippy::too_many_arguments)]
fn ensure_bimc_surface_type(
    project: &mut Map<String, Value>,
    kind: &str,
    type_name: &str,
    el: &Value,
    unit_scale: f64,
    ir_elem_thickness_by_type: &HashMap<(String, String), f64>,
    ir_sys_type_thickness: &HashMap<(String, String), f64>,
    base_type_thickness: &HashMap<(String, String), f64>,
    fallback_warned_types: &mut HashSet<(String, String)>,
    diagnostics: &mut Vec<Value>,
) {
    let key = (kind.to_string(), type_name.to_string());
    let elem_th = read_ir_element_thickness_mm(el, unit_scale)
        .or_else(|| ir_elem_thickness_by_type.get(&key).copied());
    let sys_th = ir_sys_type_thickness.get(&key).copied();
    let base_th = base_type_thickness.get(&key).copied();

    let types_kind = object_mut(object_mut(project, "types"), kind);
    if let Some(existing) = types_kind.get_mut(type_name) {
        // Preserve existing compound layered or curtain wall types verbatim.
        if let Some(obj) = existing.as_object_mut() {
            let has_layers = obj
                .get("layers")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            let has_curtain = obj.get("curtain").is_some_and(|v| !v.is_null());
            if !has_layers && !has_curtain {
                if let Some(explicit_th) = elem_th.or(sys_th) {
                    let cur_th = obj.get("thickness").and_then(Value::as_f64).unwrap_or(0.0);
                    if (cur_th - explicit_th).abs() > 1e-6 {
                        obj.insert("thickness".to_string(), json!(explicit_th));
                    }
                }
            }
        }
        return;
    }

    let resolved = if let Some(th) = elem_th
        .or(sys_th)
        .or(base_th)
        .or_else(|| parse_thickness_from_type_name(type_name))
    {
        th
    } else {
        let fallback_mm = default_surface_thickness_mm(kind);
        emit_type_thickness_fallback_warn(
            kind,
            type_name,
            fallback_mm,
            fallback_warned_types,
            diagnostics,
        );
        fallback_mm
    };
    types_kind.insert(type_name.to_string(), json!({ "thickness": resolved }));
}

#[derive(Default)]
struct IrProjectInfo {
    name: Option<String>,
    number: Option<String>,
    client: Option<String>,
    address: Option<String>,
    status: Option<String>,
    issue_date: Option<String>,
    author: Option<String>,
    organization: Option<String>,
    organization_description: Option<String>,
    building: Option<String>,
}

impl IrProjectInfo {
    fn has_info_fields(&self) -> bool {
        self.number.is_some()
            || self.client.is_some()
            || self.address.is_some()
            || self.status.is_some()
            || self.issue_date.is_some()
            || self.author.is_some()
            || self.organization.is_some()
            || self.organization_description.is_some()
            || self.building.is_some()
    }
}

fn sanitize_project_info_text(v: &Value, allow_multiline: bool) -> Option<String> {
    let scalar = v
        .as_object()
        .and_then(|o| o.get("value"))
        .unwrap_or(v);
    let raw = if let Some(s) = scalar.as_str() {
        s.to_string()
    } else if let Some(n) = scalar.as_i64() {
        n.to_string()
    } else {
        let n = scalar.as_f64().filter(|x| x.is_finite())?;
        n.to_string()
    };

    let cleaned = if allow_multiline {
        raw.replace("\r\n", "\n")
            .replace('\r', "\n")
            .trim()
            .chars()
            .take(4096)
            .collect::<String>()
    } else {
        raw.replace(['\r', '\n'], " ")
            .trim()
            .chars()
            .take(1024)
            .collect::<String>()
    };
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn apply_project_info_kv(out: &mut IrProjectInfo, key: &str, val: &Value) {
    let (slot, allow_multiline) = match key.trim().to_lowercase().as_str() {
        "project name" | "name" | "project_name" | "наименование проекта" | "имя проекта" => {
            (&mut out.name, false)
        }
        "project number" | "number" | "project_number" | "номер проекта" => {
            (&mut out.number, false)
        }
        "client name" | "client" | "client_name" | "имя клиента" | "заказчик" => {
            (&mut out.client, false)
        }
        "project address" | "address" | "project_address" | "адрес проекта" => {
            (&mut out.address, true)
        }
        "project status" | "status" | "project_status" | "статус проекта" => {
            (&mut out.status, false)
        }
        "project issue date"
        | "issue_date"
        | "project_issue_date"
        | "дата утверждения проекта"
        | "дата выпуска проекта" => (&mut out.issue_date, false),
        "author" | "project_author" | "автор" => (&mut out.author, false),
        "organization name"
        | "organization"
        | "organization_name"
        | "наименование организации"
        | "название организации" => (&mut out.organization, false),
        "organization description" | "organization_description" | "описание организации" => {
            (&mut out.organization_description, false)
        }
        "building name" | "building" | "building_name" | "имя здания" | "наименование здания" => {
            (&mut out.building, false)
        }
        _ => return,
    };
    if slot.is_none() {
        *slot = sanitize_project_info_text(val, allow_multiline);
    }
}

fn extract_ir_project_info(ir_obj: &Map<String, Value>) -> Option<IrProjectInfo> {
    let pi = ir_obj.get("project_info").and_then(Value::as_object)?;
    let mut out = IrProjectInfo::default();
    if let Some(params) = pi.get("parameters").and_then(Value::as_object) {
        for (k, v) in params {
            apply_project_info_kv(&mut out, k, v);
        }
    }
    for (k, v) in pi {
        if k == "parameters" {
            continue;
        }
        apply_project_info_kv(&mut out, k, v);
    }
    if out.name.is_some() || out.has_info_fields() {
        Some(out)
    } else {
        None
    }
}

fn apply_ir_project_info_to_bimc(
    info: &IrProjectInfo,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
) {
    if !info.has_info_fields() {
        return;
    }

    let existing_id = project
        .get("elements")
        .and_then(Value::as_object)
        .and_then(|elems| {
            elems.iter().find_map(|(id, el)| {
                (el.get("category").and_then(Value::as_str) == Some("project"))
                    .then(|| id.clone())
            })
        });

    let (id_str, mut rec) = if let Some(id) = existing_id {
        let cur = project
            .get("elements")
            .and_then(Value::as_object)
            .and_then(|m| m.get(&id))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        (id, cur)
    } else {
        while project
            .get("elements")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&next_id.to_string()))
        {
            *next_id += 1;
        }
        let id = next_id.to_string();
        *next_id += 1;
        let guid = deterministic_guid(
            "project-info",
            &format!("{source_id}:project_info"),
        );
        let mut rec = Map::new();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!("project"));
        (id, rec)
    };

    for (field, val) in [
        ("number", &info.number),
        ("client", &info.client),
        ("address", &info.address),
        ("status", &info.status),
        ("issue_date", &info.issue_date),
        ("author", &info.author),
        ("organization", &info.organization),
        ("organization_description", &info.organization_description),
        ("building", &info.building),
    ] {
        if let Some(s) = val {
            rec.insert(field.to_string(), json!(s));
        }
    }

    object_mut(project, "elements").insert(id_str, Value::Object(rec));
}

/// Parse structured `(width_mm, height_mm)` dimensions from an opening type name such as
/// `"0610 x 0610mm"`, `"0915 x 2134mm"`, `"900x2100"`, `"1200×1500 mm"`, `"36\" x 84\""`,
/// `"0.9 x 2.1m"`, or `"900 х 2100 мм"`.
fn parse_opening_dims_from_type_name(type_name: &str) -> Option<(f64, f64)> {
    const MIN_OPENING_MM: f64 = 100.0;
    const MAX_OPENING_MM: f64 = 20_000.0;

    let mut pos = 0;
    while pos < type_name.len() {
        let ch = type_name[pos..].chars().next()?;
        if ch.is_ascii_digit() {
            // Avoid starting in the middle of an identifier token like "W200x300" is OK,
            // but skip mid-number positions (preceded by digit or decimal point).
            let prev = type_name[..pos].chars().next_back();
            let mid_num = prev.is_some_and(|p| p.is_ascii_digit() || p == '.');
            if !mid_num {
                if let Some((v1, u1, len1)) = parse_dim_token(&type_name[pos..]) {
                    let after1 = type_name[pos + len1..].trim_start();
                    if let Some(sep_ch) = after1.chars().next() {
                        if matches!(sep_ch, 'x' | 'X' | '×' | 'х' | 'Х' | '*') {
                            let after_sep = after1[sep_ch.len_utf8()..].trim_start();
                            if let Some((v2, u2, _len2)) = parse_dim_token(after_sep) {
                                // Inherit unit when only one side carries it (e.g. "0610 x 0610mm", "0.9 x 2.1m")
                                let eff_u1 = if u1 == ParsedLengthUnit::None { u2 } else { u1 };
                                let eff_u2 = if u2 == ParsedLengthUnit::None { u1 } else { u2 };
                                let w_mm = v1 * eff_u1.to_mm_factor();
                                let h_mm = v2 * eff_u2.to_mm_factor();
                                if w_mm.is_finite()
                                    && h_mm.is_finite()
                                    && (MIN_OPENING_MM..=MAX_OPENING_MM).contains(&w_mm)
                                    && (MIN_OPENING_MM..=MAX_OPENING_MM).contains(&h_mm)
                                {
                                    return Some((w_mm, h_mm));
                                }
                            }
                        }
                    }
                }
            }
        }
        pos += ch.len_utf8();
    }
    None
}

fn match_opening_param_kind(key: &str) -> Option<(u8, u8)> {
    // Returns (dim_slot: 0=width, 1=height, 2=sill; priority: 0=exact, 1=rough)
    match key.trim().to_lowercase().as_str() {
        "width" | "ширина" => Some((0, 0)),
        "rough width" | "rough_width" | "примерная ширина" => Some((0, 1)),
        "height" | "высота" => Some((1, 0)),
        "rough height" | "rough_height" | "примерная высота" => Some((1, 1)),
        "sill height" | "sill_height" | "sill" | "высота нижнего бруса" | "высота подоконника" => {
            Some((2, 0))
        }
        _ => None,
    }
}

fn scan_opening_param_map(
    map: &Map<String, Value>,
    unit_scale: f64,
    width: &mut Option<(f64, u8)>,
    height: &mut Option<(f64, u8)>,
    sill: &mut Option<f64>,
) {
    for (k, v) in map {
        let Some((slot, prio)) = match_opening_param_kind(k) else {
            continue;
        };
        match slot {
            0 => {
                if let Some(mm) = ir_value_as_mm(v, unit_scale).filter(|x| *x > 0.0) {
                    if width.is_none_or(|(_, cur_p)| prio < cur_p) {
                        *width = Some((mm, prio));
                    }
                }
            }
            1 => {
                if let Some(mm) = ir_value_as_mm(v, unit_scale).filter(|x| *x > 0.0) {
                    if height.is_none_or(|(_, cur_p)| prio < cur_p) {
                        *height = Some((mm, prio));
                    }
                }
            }
            2 if sill.is_none() => {
                *sill = ir_value_as_mm(v, unit_scale);
            }
            _ => {}
        }
    }
}

fn parse_explicit_dims_value(v: &Value, ux: f64, uy: f64) -> (Option<f64>, Option<f64>) {
    if let Some(arr) = v.as_array() {
        if arr.len() == 2 {
            // Either [w_mm, h_mm] OR [[min_x, min_y, min_z], [max_x, max_y, max_z]]
            if let (Some(w), Some(h)) = (
                arr[0].as_f64().filter(|x| x.is_finite() && *x > 0.0),
                arr[1].as_f64().filter(|x| x.is_finite() && *x > 0.0),
            ) {
                return (Some(w), Some(h));
            }
            if let (Some(mn), Some(mx)) = (arr[0].as_array(), arr[1].as_array()) {
                if mn.len() >= 3 && mx.len() >= 3 {
                    if let (Some(x0), Some(y0), Some(z0), Some(x1), Some(y1), Some(z1)) = (
                        mn[0].as_f64(),
                        mn[1].as_f64(),
                        mn[2].as_f64(),
                        mx[0].as_f64(),
                        mx[1].as_f64(),
                        mx[2].as_f64(),
                    ) {
                        let dx = (x1 - x0).abs();
                        let dy = (y1 - y0).abs();
                        let dz = (z1 - z0).abs();
                        let w = if ux.abs() >= uy.abs() { dx } else { dy };
                        return (
                            (w.is_finite() && w > 0.0).then_some(w),
                            (dz.is_finite() && dz > 0.0).then_some(dz),
                        );
                    }
                }
            }
        }
    } else if let Some(obj) = v.as_object() {
        let w = obj
            .get("width_mm")
            .or_else(|| obj.get("width"))
            .and_then(|x| ir_value_as_mm(x, 1.0))
            .filter(|x| *x > 0.0);
        let h = obj
            .get("height_mm")
            .or_else(|| obj.get("height"))
            .and_then(|x| ir_value_as_mm(x, 1.0))
            .filter(|x| *x > 0.0);
        if w.is_some() || h.is_some() {
            return (w, h);
        }
        if let (Some(mn), Some(mx)) = (
            obj.get("min").and_then(Value::as_array),
            obj.get("max").and_then(Value::as_array),
        ) {
            if mn.len() >= 3 && mx.len() >= 3 {
                if let (Some(x0), Some(y0), Some(z0), Some(x1), Some(y1), Some(z1)) = (
                    mn[0].as_f64(),
                    mn[1].as_f64(),
                    mn[2].as_f64(),
                    mx[0].as_f64(),
                    mx[1].as_f64(),
                    mx[2].as_f64(),
                ) {
                    let dx = (x1 - x0).abs();
                    let dy = (y1 - y0).abs();
                    let dz = (z1 - z0).abs();
                    let w = if ux.abs() >= uy.abs() { dx } else { dy };
                    return (
                        (w.is_finite() && w > 0.0).then_some(w),
                        (dz.is_finite() && dz > 0.0).then_some(dz),
                    );
                }
            }
        }
    }
    (None, None)
}

fn extract_opening_dims_from_ir_fields(el: &Value, ux: f64, uy: f64) -> (Option<f64>, Option<f64>) {
    let mut width = el
        .get("width_mm")
        .and_then(|v| ir_value_as_mm(v, 1.0))
        .filter(|x| *x > 0.0);
    let mut height = el
        .get("height_mm")
        .and_then(|v| ir_value_as_mm(v, 1.0))
        .filter(|x| *x > 0.0);

    for container in [Some(el), el.get("extensions")] {
        let Some(c) = container else { continue };
        for field in ["opening_dims_mm", "size_mm", "bbox_mm"] {
            if let Some(val) = c.get(field) {
                let (w, h) = parse_explicit_dims_value(val, ux, uy);
                if width.is_none() {
                    width = w;
                }
                if height.is_none() {
                    height = h;
                }
            }
        }
    }
    (width, height)
}

fn lookup_bimc_family_opening_dims(
    project: &Map<String, Value>,
    fam_name: &str,
    type_name: &str,
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let Some(fam) = project
        .get("families")
        .and_then(Value::as_object)
        .and_then(|m| m.get(fam_name))
    else {
        return (None, None, None);
    };
    let mut width: Option<(f64, u8)> = None;
    let mut height: Option<(f64, u8)> = None;
    let mut sill: Option<f64> = None;

    if let Some(tvals) = fam
        .get("types")
        .and_then(Value::as_object)
        .and_then(|t| t.get(type_name))
        .and_then(Value::as_object)
    {
        scan_opening_param_map(tvals, 1.0, &mut width, &mut height, &mut sill);
    }
    if let Some(params) = fam.get("parameters").and_then(Value::as_array) {
        for p in params {
            let pname = p.get("name").and_then(Value::as_str).unwrap_or("");
            let Some((slot, prio)) = match_opening_param_kind(pname) else {
                continue;
            };
            let Some(val) = p.get("value") else { continue };
            match slot {
                0 => {
                    if let Some(mm) = ir_value_as_mm(val, 1.0).filter(|x| *x > 0.0) {
                        if width.is_none_or(|(_, cur_p)| prio < cur_p) {
                            width = Some((mm, prio));
                        }
                    }
                }
                1 => {
                    if let Some(mm) = ir_value_as_mm(val, 1.0).filter(|x| *x > 0.0) {
                        if height.is_none_or(|(_, cur_p)| prio < cur_p) {
                            height = Some((mm, prio));
                        }
                    }
                }
                2 if sill.is_none() => {
                    sill = ir_value_as_mm(val, 1.0);
                }
                _ => {}
            }
        }
    }
    (width.map(|(w, _)| w), height.map(|(h, _)| h), sill)
}

fn lookup_bimc_project_opening_type_dims(
    project: &Map<String, Value>,
    cat_s: &str,
    type_name: &str,
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let Some(to) = project
        .get("types")
        .and_then(|t| t.get(cat_s))
        .and_then(Value::as_object)
        .and_then(|m| m.get(type_name))
        .and_then(Value::as_object)
    else {
        return (None, None, None);
    };
    let w = to
        .get("width")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite() && *x > 0.0);
    let h = to
        .get("height")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite() && *x > 0.0);
    let s = to.get("sill").and_then(Value::as_f64).filter(|x| x.is_finite());
    (w, h, s)
}

fn extract_opening_dims_from_base(
    project: &Map<String, Value>,
    base_guid_to_name: &HashMap<String, String>,
    existing_rec: Option<&Map<String, Value>>,
    cat_s: &str,
    fam_name: &str,
    type_name: &str,
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let mut width: Option<f64> = None;
    let mut height: Option<f64> = None;
    let mut sill: Option<f64> = None;

    // 1. Incoming target family/type or project opening type already present in `--base`
    //    MUST be consulted first so changing an existing opening's `type_name` never copies
    //    the old type's dimensions into the new type.
    if !type_name.is_empty() {
        let (bw, bh, bs) = lookup_bimc_family_opening_dims(project, fam_name, type_name);
        width = width.or(bw);
        height = height.or(bh);
        sill = sill.or(bs);
        if width.is_none() || height.is_none() {
            let (bw, bh, bs) = lookup_bimc_project_opening_type_dims(project, cat_s, type_name);
            width = width.or(bw);
            height = height.or(bh);
            sill = sill.or(bs);
        }
    }

    // 2. Existing `--base` opening record's currently bound family/type or project opening type,
    //    ONLY when its type matches the incoming target `type_name` (or incoming `type_name` is empty).
    if (width.is_none() || height.is_none()) && existing_rec.is_some() {
        if let Some(rec) = existing_rec {
            let resolve = |raw: &str| -> String {
                base_guid_to_name
                    .get(raw)
                    .cloned()
                    .unwrap_or_else(|| raw.to_string())
            };
            let rec_fam = rec
                .get("family")
                .and_then(Value::as_str)
                .map(resolve)
                .filter(|s| !s.is_empty());
            let rec_ty = rec
                .get("type")
                .and_then(Value::as_str)
                .map(resolve)
                .filter(|s| !s.is_empty());

            if let (Some(rf), Some(rt)) = (rec_fam.as_deref(), rec_ty.as_deref()) {
                let short_ty = rt.strip_prefix(&format!("{rf}: ")).unwrap_or(rt);
                let type_matches = type_name.is_empty() || short_ty == type_name;
                let fam_matches = fam_name.is_empty() || rf == fam_name;
                if type_matches && fam_matches {
                    let (bw, bh, bs) = lookup_bimc_family_opening_dims(project, rf, short_ty);
                    width = width.or(bw);
                    height = height.or(bh);
                    sill = sill.or(bs);
                }
            } else if let Some(rt) = rec_ty.as_deref() {
                if type_name.is_empty() || rt == type_name {
                    let (bw, bh, bs) = lookup_bimc_project_opening_type_dims(project, cat_s, rt);
                    width = width.or(bw);
                    height = height.or(bh);
                    sill = sill.or(bs);
                }
            }
        }
    }

    (width, height, sill)
}

#[allow(clippy::too_many_arguments)]
fn extract_opening_dims_from_ir_def(
    fdef: Option<&Value>,
    fam_name: &str,
    type_name: &str,
    el: &Value,
    is_window: bool,
    unit_scale: f64,
    project: &Map<String, Value>,
    base_guid_to_name: &HashMap<String, String>,
    existing_rec: Option<&Map<String, Value>>,
    ux: f64,
    uy: f64,
    sync_key: &str,
    diagnostics: &mut Vec<Value>,
) -> (f64, f64, f64) {
    let def_w = if is_window { 1200.0 } else { 900.0 };
    let def_h = if is_window { 1500.0 } else { 2100.0 };
    let def_sill = if is_window { 900.0 } else { 0.0 };
    let cat_s = if is_window { "window" } else { "door" };

    // Priority 1: Explicit width/height parameters on IR element `parameters`/`params`
    // or `family_definitions` type values / parameter defaults (exact beats Rough *).
    let mut p1_width: Option<(f64, u8)> = None;
    let mut p1_height: Option<(f64, u8)> = None;
    let mut sill: Option<f64> = None;

    for key in ["parameters", "params"] {
        if let Some(ep) = el.get(key).and_then(Value::as_object) {
            scan_opening_param_map(ep, unit_scale, &mut p1_width, &mut p1_height, &mut sill);
        }
    }
    if let Some(fd) = fdef {
        if let Some(types) = fd.get("types").and_then(Value::as_array) {
            if let Some(t_obj) = types.iter().find(|t| {
                t.get("name").and_then(Value::as_str) == Some(type_name)
                    || t.get("key").and_then(Value::as_str) == Some(type_name)
            }) {
                if let Some(vals) = t_obj.get("values").and_then(Value::as_object) {
                    scan_opening_param_map(vals, 1.0, &mut p1_width, &mut p1_height, &mut sill);
                }
            }
        }
        if let Some(params) = fd.get("parameters").and_then(Value::as_array) {
            for p in params {
                let pname = p
                    .get("name")
                    .or_else(|| p.get("key"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let Some((slot, prio)) = match_opening_param_kind(pname) else {
                    continue;
                };
                let Some(dv) = p.get("default") else { continue };
                match slot {
                    0 => {
                        if let Some(mm) = ir_value_as_mm(dv, 1.0).filter(|x| *x > 0.0) {
                            if p1_width.is_none_or(|(_, cur_p)| prio < cur_p) {
                                p1_width = Some((mm, prio));
                            }
                        }
                    }
                    1 => {
                        if let Some(mm) = ir_value_as_mm(dv, 1.0).filter(|x| *x > 0.0) {
                            if p1_height.is_none_or(|(_, cur_p)| prio < cur_p) {
                                p1_height = Some((mm, prio));
                            }
                        }
                    }
                    2 if sill.is_none() => {
                        sill = ir_value_as_mm(dv, 1.0);
                    }
                    _ => {}
                }
            }
        }
    }

    let mut width: Option<f64> = p1_width.map(|(w, _)| w);
    let mut height: Option<f64> = p1_height.map(|(h, _)| h);

    // Priority 2: Explicit `bbox_mm` / `opening_dims_mm` / `size_mm` / `width_mm` / `height_mm`
    if width.is_none() || height.is_none() {
        let (fw, fh) = extract_opening_dims_from_ir_fields(el, ux, uy);
        width = width.or(fw);
        height = height.or(fh);
    }

    // Priority 3: Existing `--base` opening family/type `Width`/`Height` parameters
    if width.is_none() || height.is_none() || sill.is_none() {
        let (bw, bh, bs) = extract_opening_dims_from_base(
            project,
            base_guid_to_name,
            existing_rec,
            cat_s,
            fam_name,
            type_name,
        );
        width = width.or(bw);
        height = height.or(bh);
        sill = sill.or(bs);
    }

    // Priority 4: Structured type-name dimension parsing (e.g. "0610 x 0610mm", "36\" x 84\"")
    if width.is_none() || height.is_none() {
        if let Some((tw, th)) = parse_opening_dims_from_type_name(type_name) {
            width = width.or(Some(tw));
            height = height.or(Some(th));
        }
    }

    // Priority 5: Fallback to defaults WITH explicit warning diagnostic
    let used_fallback_w = width.is_none();
    let used_fallback_h = height.is_none();
    let final_w = width.unwrap_or(def_w);
    let final_h = height.unwrap_or(def_h);
    let final_sill = sill.unwrap_or(def_sill);

    if used_fallback_w || used_fallback_h {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_OPENING_DIMS_FALLBACK",
            "message": format!(
                "Opening '{sync_key}' ({cat_s}, family '{fam_name}', type '{type_name}') lacked explicit dimensions, --base type dims, and parseable type-name size; fell back to {}x{} mm.",
                final_w.round() as i64,
                final_h.round() as i64
            ),
            "metrics": {
                "sync_key": sync_key,
                "category": cat_s,
                "family_name": fam_name,
                "type_name": type_name,
                "fallback_width_mm": final_w,
                "fallback_height_mm": final_h,
                "width_fallback": used_fallback_w,
                "height_fallback": used_fallback_h
            }
        }));
    }

    (final_w, final_h, final_sill)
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

fn category_str_is_door(cat: &str) -> bool {
    let low = cat.to_lowercase();
    low.contains("door") || low.contains("двер")
}

fn category_str_is_window(cat: &str) -> bool {
    let low = cat.to_lowercase();
    low.contains("window") || low.contains("окн")
}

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
        if let [first, .., last] = &pts[..] {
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
                        let mut s = ir_curves_to_bimc_sketch(curves);
                        if let Some(vloops) = pf.get("void_loops").and_then(Value::as_array) {
                            for vl in vloops {
                                if let Some(v_arr) = vl.as_array() {
                                    s.extend(ir_curves_to_bimc_sketch(v_arr));
                                }
                            }
                        }
                        s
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
        if let Some(fd) = fdef {
            let syms_out = crate::symbols_2d::reconstruct_bimc_symbols_from_ir_def(fd, cat_s);
            if !syms_out.is_empty() {
                fam_obj.insert("symbols".to_string(), Value::Array(syms_out));
            }
        }
        if work_plane_based
            || fdef
                .and_then(|fd| fd.get("work_plane_based"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            fam_obj.insert("work_plane_based".to_string(), json!(true));
        }
        object_mut(project, "families")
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
        let types_map = object_mut(fam_obj, "types");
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
        let has_existing_symbols = fam_obj
            .get("symbols")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        if !has_existing_symbols {
            if let Some(fd) = fdef {
                let syms_out = crate::symbols_2d::reconstruct_bimc_symbols_from_ir_def(fd, cat_s);
                if !syms_out.is_empty() {
                    fam_obj.insert("symbols".to_string(), Value::Array(syms_out));
                }
            }
        }
    }

    let lib = object_mut(project, "library");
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
    let lib = object_mut(project, "library");
    let _g_sync = ensure_library_entry(lib, next_id, "parameter", "bimmux_sync_key");
    let _g_uid = ensure_library_entry(lib, next_id, "parameter", "revit_unique_id");

    let valid_rt_cats: Vec<String> = ROUNDTRIP_PARAM_CATEGORIES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let valid_rt_cats =
        filter_bimcraft_param_categories("bimmux_sync_key", &valid_rt_cats, diagnostics);

    let params = object_mut(project, "parameters");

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

#[derive(Default)]
pub struct BimcWriteOptions {
    pub base_sidecar: Option<crate::drawings::identity::DrawingSidecar>,
    pub prune_drawings: bool,
}

pub struct BimcWriteResult {
    pub project: Value,
    pub written: usize,
    pub updated: usize,
    pub skipped: usize,
    pub empty_body: usize,
    pub drawings_written: usize,
    pub drawings_updated: usize,
    pub drawings_pruned: usize,
    pub sidecar: Option<crate::drawings::identity::DrawingSidecar>,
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
    convert_ir_to_bimc_project_with_options(
        ir,
        base_project,
        project_name,
        BimcWriteOptions::default(),
    )
}

pub fn convert_ir_to_bimc_project_with_options(
    ir: &Value,
    base_project: Option<Value>,
    project_name: Option<&str>,
    options: BimcWriteOptions,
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
    let ir_project_info = extract_ir_project_info(ir_obj);
    let source_id_str = ir_obj
        .get("source")
        .and_then(|s| s.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("bimmux");
    let pname = project_name
        .map(str::to_string)
        .or_else(|| ir_project_info.as_ref().and_then(|pi| pi.name.clone()))
        .or_else(|| {
            ir_obj
                .get("source")
                .and_then(|s| s.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "Bimmux Roundtrip".to_string());

    let reader_ids = base_project
        .as_ref()
        .map(base_ids_by_reader_sync_key)
        .unwrap_or_default();
    let mut project = match base_project {
        Some(Value::Object(mut m)) => {
            check_base_sections(&m)?;
            if !m.get("uid").is_some_and(Value::is_u64) {
                m.insert(
                    "uid".to_string(),
                    json!(deterministic_project_uid(ir_obj, &pname)),
                );
            }
            if project_name.is_none() {
                if let Some(ref pi_name) = ir_project_info.as_ref().and_then(|pi| pi.name.clone()) {
                    m.insert("name".to_string(), json!(pi_name));
                }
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
            if let Some(coords) = ir_obj
                .get("extensions")
                .and_then(|x| x.get("bimcraft_coordinates"))
            {
                m.insert("coordinates".to_string(), coords.clone());
            }
            m
        }
    };

    let coord_xform =
        crate::drawings::CoordXform::from_ir_and_project(ir_obj, &project, unit_scale);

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

    // Index existing elements by stored or reader-made sync_key, guid, and level/grid name (when merging onto --base)
    let mut existing_id_by_sync_key: HashMap<String, String> = HashMap::new();
    let mut existing_id_by_guid = crate::guids::GuidIndex::default();
    let mut existing_level_id_by_name: HashMap<String, String> = HashMap::new();
    let mut existing_grid_id_by_name: HashMap<String, String> = HashMap::new();
    let mut level_guid_by_name: HashMap<String, (String, f64)> = HashMap::new();
    let mut level_guid_by_sync_key: HashMap<String, String> = HashMap::new();
    // (wall_id, wall_guid, bimc_start, bimc_end, arc_deg, loc_to_mid_ratio, base_z, base_offset, is_curtain)
    #[allow(clippy::type_complexity)]
    let mut wall_info_by_sync_key: HashMap<
        String,
        (String, String, [f64; 2], [f64; 2], f64, f64, f64, f64, bool),
    > = HashMap::new();
    let mut host_guid_by_sync_key: HashMap<String, String> = HashMap::new();
    let mut curtain_openings_by_wall_id: HashMap<String, Vec<[i64; 2]>> = HashMap::new();

    let base_guid_to_name = build_guid_to_name_from_project(&project);
    if let Some(elems) = project.get("elements").and_then(Value::as_object) {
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
        for (sk, id_s) in reader_ids {
            if elems.contains_key(&id_s) {
                existing_id_by_sync_key.entry(sk).or_insert(id_s);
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
            let lib = object_mut(&mut project, "library");
            let _ = ensure_library_entry(lib, &mut next_id, "material", name);
            let mats_map = object_mut(&mut project, "materials");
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

    let raw_ir_elements = ir_obj
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let untransformed_elements =
        crate::drawings::untransform_ir_elements_for_write(raw_ir_elements, unit_scale, &coord_xform);
    let ir_elements: &[Value] = &untransformed_elements;
    for sk in ir_elements.iter().filter_map(|el| el.get("sync_key")?.as_str()) {
        if let Some(id) = existing_id_by_sync_key.get(sk) {
            existing_id_by_guid.reserve_id(id, sk);
        }
    }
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

    // Snapshot pre-existing --base wall/floor/roof/ceiling type thicknesses before syncing IR types.
    let mut base_type_thickness: HashMap<(String, String), f64> = HashMap::new();
    if let Some(types_obj) = project.get("types").and_then(Value::as_object) {
        for kind in ["wall", "floor", "roof", "ceiling"] {
            if let Some(kmap) = types_obj.get(kind).and_then(Value::as_object) {
                for (tname, tval) in kmap {
                    if let Some(th) = tval
                        .get("thickness")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0)
                    {
                        base_type_thickness.insert((kind.to_string(), tname.clone()), th);
                    }
                }
            }
        }
    }

    // Pre-scan explicit IR element thicknesses and system_types thicknesses by (kind, type_name)
    // so shared types always receive their true thickness regardless of element iteration order.
    let mut ir_elem_thickness_by_type: HashMap<(String, String), f64> = HashMap::new();
    for el in ir_elements {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "wall" | "floor" | "roof" | "ceiling") {
            continue;
        }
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
        if let Some(th) = read_ir_element_thickness_mm(el, unit_scale) {
            ir_elem_thickness_by_type
                .entry((kind.to_string(), type_name.to_string()))
                .or_insert(th);
        }
    }

    let mut ir_sys_type_thickness: HashMap<(String, String), f64> = HashMap::new();
    if let Some(stypes) = ir_obj.get("system_types").and_then(Value::as_array) {
        for st in stypes {
            let kind = st.get("kind").and_then(Value::as_str).unwrap_or("");
            if !matches!(kind, "wall" | "floor" | "roof" | "ceiling") {
                continue;
            }
            let Some(name) = st.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let layer_sum: f64 = st
                .get("layers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|l| l.get("thickness_mm").and_then(Value::as_f64))
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .sum()
                })
                .unwrap_or(0.0);
            let th_opt = if layer_sum > 0.0 {
                Some(layer_sum)
            } else {
                st.get("thickness_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
            };
            if let Some(th) = th_opt {
                ir_sys_type_thickness
                    .entry((kind.to_string(), name.to_string()))
                    .or_insert(th);
            }
        }
    }

    let mut fallback_warned_types: HashSet<(String, String)> = HashSet::new();

    if let Some(ref pi) = ir_project_info {
        apply_ir_project_info_to_bimc(pi, &mut project, &mut next_id, source_id_str);
    }

    sync_ir_system_types_to_bimc(
        ir_obj,
        ir_elements,
        &ir_elem_thickness_by_type,
        &mut fallback_warned_types,
        &mut project,
        &mut next_id,
        &mut diagnostics,
    );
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

        let (id_str, guid, is_upd) = resolve_or_alloc_datum_slot(
            &mut project,
            &mut next_id,
            name,
            sk,
            el,
            &existing_level_id_by_name,
            &existing_id_by_sync_key,
            &existing_id_by_guid,
            "level",
        );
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
        if !sk.is_empty() {
            level_guid_by_sync_key.insert(sk.to_string(), guid.clone());
        }
        level_guid_by_name.insert(name.to_string(), (guid, elev));
        written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
        object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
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
        object_mut(&mut project, "elements")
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
                let (id_str, guid, is_upd) = resolve_or_alloc_datum_slot(
                    &mut project,
                    &mut next_id,
                    gname,
                    sk,
                    el,
                    &existing_grid_id_by_name,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    "grid",
                );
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
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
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
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "wall" => {
                let (s, e, profile_derived_height) = match (
                    read_point3_mm(el.get("curve").and_then(|c| c.get("start")), unit_scale),
                    read_point3_mm(el.get("curve").and_then(|c| c.get("end")), unit_scale),
                ) {
                    (Some(s), Some(e)) => (s, e, None),
                    _ => match derive_wall_span_from_profile(el.get("profile"), unit_scale) {
                        Some((s, e, h)) => (s, e, Some(h)),
                        None => continue,
                    },
                };
                let (lvl_guid, lvl_elev) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                let type_name = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Generic - 200mm");
                // Ensure wall type exists in project.types.wall with resolved thickness.
                ensure_bimc_surface_type(
                    &mut project,
                    "wall",
                    type_name,
                    el,
                    unit_scale,
                    &ir_elem_thickness_by_type,
                    &ir_sys_type_thickness,
                    &base_type_thickness,
                    &mut fallback_warned_types,
                    &mut diagnostics,
                );
                let lib = object_mut(&mut project, "library");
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
                    .or(profile_derived_height)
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
                let slant_deg = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_slant"))
                    .or_else(|| el.get("slant_deg"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && v.abs() > 1e-6)
                    .unwrap_or(0.0);
                if slant_deg.abs() > 1e-6 {
                    rec.insert("slant".to_string(), json!(slant_deg));
                }
                let effective_slant_deg = rec
                    .get("slant")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                if let Some(raw_profile) = el
                    .get("profile")
                    .filter(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
                {
                    let pctx = IrWallProfileWriteCtx {
                        start: s,
                        end: e,
                        arc_deg,
                        slant_deg: effective_slant_deg,
                        is_curtain,
                        base_z: lvl_elev + base_offset,
                        unit_scale,
                        rec: &rec,
                    };
                    match convert_ir_wall_profile_to_bimc(raw_profile, &pctx) {
                        Ok(loop_pts) => {
                            rec.insert("profile".to_string(), json!([loop_pts]));
                        }
                        Err(reason) => {
                            if let Some(base_prof) = rec
                                .get("profile")
                                .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()))
                            {
                                if base_profile_incompatibility_reason(
                                    base_prof,
                                    arc_deg,
                                    effective_slant_deg,
                                    is_curtain,
                                    bimc_len,
                                    &rec,
                                )
                                .is_some()
                                {
                                    rec.remove("profile");
                                }
                            }
                            diagnostics.push(json!({
                                "filter": "bimmux-bimcraft",
                                "level": "warn",
                                "code": "BIMCRAFT_WALL_PROFILE_UNSUPPORTED",
                                "message": format!(
                                    "Wall {} has a profile that could not be written to BIMCraft: {}.",
                                    sk, reason
                                ),
                                "metrics": {
                                    "kind": "wall",
                                    "sync_key": sk,
                                    "reason": reason,
                                }
                            }));
                        }
                    }
                } else if let Some(base_prof) = rec
                    .get("profile")
                    .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()))
                {
                    if let Some(reason) = base_profile_incompatibility_reason(
                        base_prof,
                        arc_deg,
                        effective_slant_deg,
                        is_curtain,
                        bimc_len,
                        &rec,
                    ) {
                        rec.remove("profile");
                        diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_WALL_PROFILE_UNSUPPORTED",
                            "message": format!(
                                "Wall {} dropped inherited --base profile so BIMCraft can open the file: {}.",
                                sk, reason
                            ),
                            "metrics": {
                                "kind": "wall",
                                "sync_key": sk,
                                "reason": reason,
                            }
                        }));
                    }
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
                apply_ir_room_bounding_to_bimc(&mut rec, el);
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
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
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
                let ir_roof_pts = if kind == "roof" {
                    pts.clone()
                } else {
                    Vec::new()
                };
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

                // Ensure slab type exists in project.types[kind] with resolved thickness.
                ensure_bimc_surface_type(
                    &mut project,
                    kind,
                    type_name,
                    el,
                    unit_scale,
                    &ir_elem_thickness_by_type,
                    &ir_sys_type_thickness,
                    &base_type_thickness,
                    &mut fallback_warned_types,
                    &mut diagnostics,
                );

                let lib = object_mut(&mut project, "library");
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
                let mut boundary_reversed = false;
                let mut preserve_base_geom = false;
                let mut bnd_for_roof: Vec<[f64; 2]> = Vec::new();
                if let crate::shafts::SlabWriteAction::WriteGeometry { boundary, openings } =
                    write_action
                {
                    let bnd_ccw = if signed_area_xy(&boundary) < 0.0 {
                        boundary_reversed = true;
                        boundary.into_iter().rev().collect::<Vec<_>>()
                    } else {
                        boundary
                    };
                    if kind == "roof" {
                        bnd_for_roof = bnd_ccw.clone();
                    }
                    rec.insert("boundary".to_string(), json!(bnd_ccw));
                    if openings.is_empty() {
                        rec.remove("openings");
                    } else {
                        rec.insert("openings".to_string(), json!(openings));
                    }
                } else {
                    preserve_base_geom = true;
                    if kind == "roof" {
                        bnd_for_roof = extract_points2_mm(rec.get("boundary"));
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
                    apply_ir_roof_slopes_to_bimc_rec(
                        &mut rec,
                        el,
                        &ir_roof_pts,
                        &bnd_for_roof,
                        boundary_reversed,
                        preserve_base_geom,
                    );
                }
                apply_ir_room_bounding_to_bimc(&mut rec, el);
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                host_guid_by_sync_key.insert(sk.to_string(), guid);
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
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
                    let st_types = object_mut(object_mut(&mut project, "types"), "stair");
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
                    let lib = object_mut(&mut project, "library");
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
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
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
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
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
                let top_cat_str = el.get("category").and_then(Value::as_str).unwrap_or("");
                let revit_cat_str = el
                    .get("revit")
                    .and_then(|r| r.get("category"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let ext_bc_cat = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_category"))
                    .and_then(Value::as_str);

                // Revit names categories in its own language; check both the language-invariant
                // top-level category (e.g. `OST_Doors`/`OST_Windows`) and the localized
                // `revit.category` display name using Unicode lowercasing, plus the base project.
                let base_cat =
                    find_base_record_id(sk, el, &existing_id_by_sync_key, &existing_id_by_guid)
                        .and_then(|id| bimc_element(&project, id)?.get("category")?.as_str());

                let is_door = ext_bc_cat == Some("door")
                    || base_cat == Some("door")
                    || category_str_is_door(top_cat_str)
                    || category_str_is_door(revit_cat_str);
                let is_window = ext_bc_cat == Some("window")
                    || base_cat == Some("window")
                    || category_str_is_window(top_cat_str)
                    || category_str_is_window(revit_cat_str);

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
                            let flip_hand = resolve_opening_flip_hand(el, ux, uy);

                            let ir_cell = el.get("cell").and_then(Value::as_object).and_then(|c| {
                                Some((c.get("column")?.as_i64()?, c.get("row")?.as_i64()?))
                            });

                            if ir_cell.is_some() && rec.contains_key("cell") {
                                // Existing curtain-cell door/window in --base: keep its native family,
                                // type, host, cell, offset, sill, and flips without polluting project.families.
                            } else if let Some((col, row)) = ir_cell {
                                // Curtain-cell door/window without --base (or new): build valid BIMCraft family
                                // with Width & Height length parameters and register cell in host curtain.openings.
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
                                let [ir_ux, ir_uy] = coord_xform.unrotate_dir2([ux, uy]);
                                let dims = extract_opening_dims_from_ir_def(
                                    fdef,
                                    bimc_fam,
                                    bimc_ty,
                                    el,
                                    is_window,
                                    unit_scale,
                                    &project,
                                    &base_guid_to_name,
                                    is_upd.then_some(&rec),
                                    ir_ux,
                                    ir_uy,
                                    sk,
                                    &mut diagnostics,
                                );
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

                                let [ir_ux, ir_uy] = coord_xform.unrotate_dir2([ux, uy]);
                                let dims = extract_opening_dims_from_ir_def(
                                    fdef,
                                    fam_name,
                                    type_name,
                                    el,
                                    is_window,
                                    unit_scale,
                                    &project,
                                    &base_guid_to_name,
                                    is_upd.then_some(&rec),
                                    ir_ux,
                                    ir_uy,
                                    sk,
                                    &mut diagnostics,
                                );

                                if use_project_opening_type {
                                    let op_str = el
                                        .get("extensions")
                                        .and_then(|x| x.get("bimcraft_operation"))
                                        .and_then(Value::as_str);
                                    let types_map = object_mut(object_mut(&mut project, "types"), cat_s);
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
                                    let lib = object_mut(&mut project, "library");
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
                            object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
                            written_count += 1;
                            if is_upd {
                                updated_count += 1;
                            }
                            continue;
                        }
                    }
                }

                if matches!(base_cat, Some("door" | "window")) {
                    // The input has no wall to place it in, for example after a pull of some categories only. The
                    // record of the base project stays as it is; the audit below reports the element.
                    continue;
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
                let is_mirrored = el.get("mirrored").and_then(Value::as_bool).unwrap_or(false);
                let mut has_face_host = false;
                if let (Some(hsk), Some(hf)) = (host_sk, host_face) {
                    if let Some(h_guid) = host_guid_by_sync_key.get(hsk) {
                        has_face_host = true;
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
                if let Some(rot) = el.get("rotation_deg").and_then(Value::as_f64) {
                    let bimc_angle = if !has_face_host {
                        mirror_axis_adjusted_angle_deg(rot, is_mirrored)
                    } else {
                        rot
                    };
                    rec.insert("angle".to_string(), json!(bimc_angle));
                } else if is_mirrored && !has_face_host {
                    rec.insert("angle".to_string(), json!(180.0));
                }
                if is_mirrored {
                    rec.insert("mirrored".to_string(), json!(true));
                } else {
                    rec.remove("mirrored");
                }
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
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
                let base_cat =
                    find_base_record_id(sk, el, &existing_id_by_sync_key, &existing_id_by_guid)
                        .and_then(|id| bimc_element(&project, id)?.get("category")?.as_str());
                let cat_s = match ext_bc_cat.or(base_cat) {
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
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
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
                let types_map = object_mut(object_mut(&mut project, "types"), types_bucket);
                types_map
                    .entry(type_name.to_string())
                    .or_insert_with(|| json!({ "width": cw, "depth": cd, "round": is_round }));

                let lib = object_mut(&mut project, "library");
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
                apply_ir_room_bounding_to_bimc(&mut rec, el);
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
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
                let runs_cat = object_mut(object_mut(object_mut(&mut project, "types"), "runs"), cat_s);
                runs_cat.entry(type_name.to_string()).or_insert_with(|| {
                    json!({
                        "width": rw,
                        "depth": if is_round { rw } else { rd },
                        "round": is_round
                    })
                });
                let lib = object_mut(&mut project, "library");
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
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
                written_count += 1;
                if is_upd {
                    updated_count += 1;
                }
            }
            "room_separator" => {
                let (lvl_guid, _) =
                    resolve_level(&level_guid_by_name, el.get("level").and_then(Value::as_str));
                if let Some(res) = crate::room_separators::write_ir_room_separator_to_bimc(
                    el,
                    sk,
                    &lvl_guid,
                    unit_scale,
                    &mut project,
                    &mut next_id,
                    &existing_id_by_sync_key,
                    &existing_id_by_guid,
                    resolve_or_alloc_bimc_slot,
                ) {
                    written_elem_id_by_ir_idx.insert(ir_idx, res.primary_id);
                    written_count += res.written;
                    updated_count += res.updated;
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
                object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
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
                    let curtain_obj = object_mut(w_obj, "curtain");
                    let openings_arr = array_mut(curtain_obj, "openings");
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

    // Post-pass 4: Apply IR v0.4 annotation_types[] and drawings (views, items, sidecar, prune).
    let base_guid_to_name_for_drawings = build_guid_to_name_from_project(&project);
    let mut target_guid_by_sync_key: HashMap<String, String> = HashMap::new();
    if let Some(elems) = project.get("elements").and_then(Value::as_object) {
        for (sk, id_s) in &existing_id_by_sync_key {
            if let Some(g) = elems
                .get(id_s)
                .and_then(|e| e.get("guid"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                target_guid_by_sync_key.insert(sk.clone(), g.to_string());
            }
        }
        for el in elems.values() {
            let Some(g) = el.get("guid").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            if let Some(params_obj) = el.get("params").and_then(Value::as_object) {
                for (pk, pv) in params_obj {
                    let pname = base_guid_to_name_for_drawings
                        .get(pk)
                        .map(String::as_str)
                        .unwrap_or(pk.as_str());
                    if pname.eq_ignore_ascii_case("bimmux_sync_key")
                        || pname.eq_ignore_ascii_case("bimpipe_sync_key")
                    {
                        if let Some(sk) = pv.as_str().filter(|s| !s.is_empty()) {
                            target_guid_by_sync_key.insert(sk.to_string(), g.to_string());
                        }
                    }
                }
            }
        }
        for (ir_idx, el) in ir_elements.iter().enumerate() {
            let Some(sk) = el.get("sync_key").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            if let Some(id_s) = written_elem_id_by_ir_idx.get(&ir_idx).filter(|s| !s.is_empty()) {
                if let Some(g) = elems
                    .get(id_s)
                    .and_then(|e| e.get("guid"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    target_guid_by_sync_key.insert(sk.to_string(), g.to_string());
                    continue;
                }
            }
            if let Some(src_g) = source_bimcraft_guid(el) {
                if elems.values().any(|e| {
                    e.get("guid")
                        .and_then(Value::as_str)
                        .is_some_and(|eg| crate::drawings::identity::same_guid(eg, src_g))
                }) {
                    target_guid_by_sync_key
                        .entry(sk.to_string())
                        .or_insert_with(|| src_g.to_string());
                }
            }
        }
    }
    for (sk, g) in &level_guid_by_sync_key {
        target_guid_by_sync_key.insert(sk.clone(), g.clone());
    }
    for (sk, g) in &host_guid_by_sync_key {
        target_guid_by_sync_key.insert(sk.clone(), g.clone());
    }

    let drawings_res = crate::drawings::apply_drawings_doc(
        ir_obj,
        &mut project,
        &mut next_id,
        &level_guid_by_name,
        &level_guid_by_sync_key,
        &target_guid_by_sync_key,
        &base_guid_to_name_for_drawings,
        options.base_sidecar.as_ref(),
        options.prune_drawings,
        &existing_id_by_guid,
        &coord_xform,
        unit_scale,
        &mut diagnostics,
    )?;

    let _ = has_base;
    project.insert("next_id".to_string(), json!(next_id));
    Ok(BimcWriteResult {
        project: Value::Object(project),
        written: written_count,
        updated: updated_count,
        skipped: skipped_count,
        empty_body: empty_body_count,
        drawings_written: drawings_res.written,
        drawings_updated: drawings_res.updated,
        drawings_pruned: drawings_res.pruned,
        sidecar: drawings_res.sidecar,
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
        let lib = object_mut(project, "library");
        let _ = ensure_library_entry(lib, next_id, "parameter", &pname);
        let params_obj = object_mut(project, "parameters");
        let entry = params_obj.entry(pname).or_insert_with(|| {
            json!({
                "kind": inferred_kind,
                "scope": "instance",
                "categories": [cat.clone()]
            })
        });
        if let Some(po) = entry.as_object_mut() {
            let cats = array_mut(po, "categories");
            let cv = json!(cat);
            if !cats.contains(&cv) {
                cats.push(cv);
            }
        }
    }
}

/// Record ids of a `--base` project by the `sync_key` that `bimcraft read` gives its elements. An element drawn in
/// BIMCraft has no stored key, so the reader makes one up, and Revit returns only that key. Running the reader itself
/// keeps the keys equal on both sides, with the numbering of levels and grids that share a name.
fn base_ids_by_reader_sync_key(base: &Value) -> HashMap<String, String> {
    let Ok(ir) = convert_bimc_project(base, None, None, "internal", None, false) else {
        return HashMap::new();
    };
    ir.get("elements")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        // Further parts of a slab split by a shaft have no record of their own.
        .filter(|el| crate::shafts::split_part_index(el).is_none_or(|i| i == 0))
        .filter_map(|el| {
            let sync_key = el.get("sync_key")?.as_str()?;
            let id = el.get("extensions")?.get("bimcraft_id")?.as_str()?;
            Some((sync_key.to_string(), id.to_string()))
        })
        .collect()
}

fn bimc_element<'a>(project: &'a Map<String, Value>, id: &str) -> Option<&'a Value> {
    project.get("elements").and_then(|m| m.get(id))
}

/// GUID the IR element was read with. Further parts of a slab split by a shaft carry the GUID of the whole slab, which
/// belongs to the first part.
fn source_bimcraft_guid(ir_el: &Value) -> Option<&str> {
    ir_el
        .get("extensions")
        .and_then(|x| x.get("bimcraft_guid"))
        .and_then(Value::as_str)
        .filter(|_| crate::shafts::split_part_index(ir_el).is_none_or(|i| i == 0))
}

/// Record of the base project for an IR element: by `sync_key`, then by the BIMCraft GUID it was read with. A record
/// that belongs to another IR element is not returned.
fn find_base_record_id<'a>(
    sync_key: &str,
    ir_el: &Value,
    by_sk: &'a HashMap<String, String>,
    by_guid: &'a crate::guids::GuidIndex,
) -> Option<&'a String> {
    let free = |id: &&String| by_guid.is_id_free(id, sync_key);
    by_sk
        .get(sync_key)
        .filter(free)
        .or_else(|| by_guid.get(source_bimcraft_guid(ir_el)?).filter(free))
}

/// Takes an existing record: its id, its GUID and the "already exists" flag.
fn take_base_record(
    project: &Map<String, Value>,
    id: &str,
    guid_seed: &str,
    by_guid: &crate::guids::GuidIndex,
    cat: &str,
) -> (String, String, bool) {
    by_guid.take_id(id);
    let guid = bimc_element(project, id)
        .and_then(|e| e.get("guid"))
        .and_then(Value::as_str)
        .filter(|g| !g.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| by_guid.claim_generated(cat, guid_seed));
    (id.to_string(), guid, true)
}

/// Same as `resolve_or_alloc_bimc_slot` for a level or a grid. These are matched by name first, because other elements
/// refer to them by name; a renamed one is found by its `sync_key`.
#[allow(clippy::too_many_arguments)]
fn resolve_or_alloc_datum_slot(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    name: &str,
    sync_key: &str,
    ir_el: &Value,
    by_name: &HashMap<String, String>,
    by_sk: &HashMap<String, String>,
    by_guid: &crate::guids::GuidIndex,
    cat: &str,
) -> (String, String, bool) {
    // The record may have been renamed earlier in this write.
    let same_name = |id: &&String| {
        bimc_element(project, id).and_then(|e| e.get("name")).and_then(Value::as_str) == Some(name)
    };
    let existing = by_sk
        .get(sync_key)
        .filter(same_name)
        .filter(|id| by_guid.is_id_free(id, sync_key))
        .or_else(|| by_name.get(name).filter(same_name));
    match existing {
        Some(id) => take_base_record(project, id, name, by_guid, cat),
        None => resolve_or_alloc_bimc_slot(project, next_id, sync_key, ir_el, by_sk, by_guid, cat),
    }
}

/// Record id, GUID and "already exists" flag for an IR element: the record of the base project it belongs to, else a
/// new record.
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
    let existing = find_base_record_id(sync_key, ir_el, by_sk, by_guid).or_else(|| {
        (matches!(cat, "propertyline" | "roomseparator") && !sync_key.is_empty())
            .then(|| by_guid.get(&deterministic_guid(cat, sync_key)))
            .flatten()
            .filter(|id| by_guid.is_id_free(id, sync_key))
    });
    if let Some(id) = existing {
        return take_base_record(project, id, sync_key, by_guid, cat);
    }
    while bimc_element(project, &next_id.to_string()).is_some()
        || project
            .get("library")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&next_id.to_string()))
    {
        *next_id += 1;
    }
    let id_str = next_id.to_string();
    *next_id += 1;
    let guid = source_bimcraft_guid(ir_el)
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

/// Write a project as `.bimc`. The file at `path` is replaced only once the new one is complete.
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

    crate::atomic_file::replace_file(path, |file| {
        if plain_json {
            return file.write_all(&json_bytes).map_err(|e| {
                err_internal(
                    "WRITE_FAILED",
                    format!("Failed writing '{}': {}", path.display(), e),
                    "Check disk space and permissions.",
                    None,
                )
            });
        }
        let zip_error = |what: &str, e: &dyn std::fmt::Display| {
            err_internal(
                "BIMC_ZIP_ERROR",
                format!("Failed {what} '{}': {e}", path.display()),
                "Check disk space and permissions.",
                None,
            )
        };
        let mut zip_w = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip_w
            .start_file("project.json", opts)
            .map_err(|e| zip_error("writing project.json entry in", &e))?;
        zip_w
            .write_all(&json_bytes)
            .map_err(|e| zip_error("writing ZIP bytes in", &e))?;
        zip_w
            .finish()
            .map_err(|e| zip_error("finalizing ZIP", &e))?;
        Ok(())
    })
}

#[allow(clippy::too_many_arguments)]
fn run_bimcraft_write(
    out_path: &Path,
    input: Option<&Path>,
    base_path: Option<&Path>,
    plain_json: bool,
    project_name: Option<&str>,
    no_annotations: bool,
    prune_drawings: bool,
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
    let base_sidecar = match base_path {
        Some(bp) => crate::drawings::identity::load_sidecar(bp)?,
        None => None,
    };
    let mut res = convert_ir_to_bimc_project_with_options(
        &ir,
        base_project,
        project_name,
        BimcWriteOptions {
            base_sidecar,
            prune_drawings,
        },
    )?;
    res.diagnostics.extend(annotations_diag);
    write_bimc_file(out_path, &res.project, plain_json)?;
    if let Some(ref sc) = res.sidecar {
        crate::drawings::identity::save_sidecar_atomic(out_path, sc)?;
    }

    if json_mode {
        let mut out_obj = json!({
            "ok": true,
            "out": out_path.display().to_string(),
            "elements_written": res.written,
            "elements_updated_in_base": res.updated,
            "container": if plain_json { "json" } else { "zip" },
            "roundtrip_params": ["bimmux_sync_key", "revit_unique_id"]
        });
        if res.drawings_written > 0 || res.drawings_updated > 0 || res.drawings_pruned > 0 {
            out_obj["drawings_written"] = json!(res.drawings_written);
            out_obj["drawings_updated_in_base"] = json!(res.drawings_updated);
            if res.drawings_pruned > 0 {
                out_obj["drawings_pruned"] = json!(res.drawings_pruned);
            }
        }
        if res.skipped > 0 {
            out_obj["elements_skipped"] = json!(res.skipped);
        }
        if res.empty_body > 0 {
            out_obj["elements_empty_body"] = json!(res.empty_body);
        }
        if !res.diagnostics.is_empty() {
            out_obj["diagnostics"] = Value::Array(res.diagnostics);
        }
        println!("{}", out_obj);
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
#[path = "bimcraft_tests.rs"]
mod tests;
