mod family_emit;
mod family_parametric;
mod family_sketch;
mod family_write;
mod helpers;
mod openings;
mod read;
mod read_post;
mod read_spatial;
mod read_structure;
mod roofs;
mod rooms_stairs;
mod wall_profile;
mod wall_sweeps;
mod write;
mod write_params;
mod write_pass2;
mod write_pass3;
mod write_types;

pub(crate) use family_emit::is_roundtrip_meta_param;
pub(crate) use helpers::deterministic_guid;
#[allow(unused_imports)]
pub use read::{
    convert_bimc_file, convert_bimc_file_with_drawings, convert_bimc_project,
    convert_bimc_project_with_drawings,
};
#[allow(unused_imports)]
pub use write::{
    convert_ir_to_bimc_project, convert_ir_to_bimc_project_with_diagnostics,
    convert_ir_to_bimc_project_with_options, BimcWriteOptions, BimcWriteResult,
};
pub(crate) use write_params::{is_bimcraft_param_category, ROUNDTRIP_PARAM_CATEGORIES};

#[cfg(test)]
use family_sketch::{BIMC_PLANE_FRONT_BACK, BIMC_PLANE_LEFT_RIGHT, BIMC_PLANE_REF_LEVEL};
#[cfg(test)]
use helpers::{raw_mesh_to_json, sanitize_key_token};
#[cfg(test)]
use openings::parse_opening_dims_from_type_name;
#[cfg(test)]
use rooms_stairs::compute_room_boundary_polygon;
#[cfg(test)]
use write_params::is_bimcraft_nameable;
#[cfg(test)]
use write_types::parse_thickness_from_type_name;

use crate::verify::{verify_ir_against_bimcraft, VerifyOptions};
use crate::{BimcraftAction, BimcraftArgs};
use bimmux_ir::csv::parse_csv_row;
use bimmux_ir::errors::{CliError, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use bimmux_ir::ir::{load_ir, serialize_ndjson, validate_and_enrich_ir};
use bimmux_workspace::family_map::{
    resolve_family_map_cascade, FamilyMapFile, LegacyFamilyMapRule,
};
use helpers::err_internal;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
#[cfg(test)]
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;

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
                let skipped_count = read_post::count_skipped_elements_in_ir(&ir);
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
                    summary.insert("skipped_count".to_string(), json!(skipped_count));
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
                        "Wrote IR v{} -> {} ({} elements, {} family definitions, {} system types, {} skipped, {} warnings)",
                        schema_ver,
                        out_path.display(),
                        el_count,
                        fam_count,
                        sys_count,
                        skipped_count,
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
#[path = "../bimcraft_tests/mod.rs"]
mod tests;
