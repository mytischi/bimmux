//! Thin CLI wrapper for immux map init | check | apply over immux_workspace::family_map.

pub use bimmux_workspace::family_map::*;

use crate::cli_args::{Cli, MapAction, MapArgs};
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use crate::ir::{load_ir, validate_and_enrich_ir};
use crate::pipe;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub fn run_map(
    cli: &Cli,
    args: &MapArgs,
    json_mode: bool,
    bimc_loader: fn(&Path) -> Result<Value, CliError>,
) -> Result<u8, CliError> {
    match &args.action {
        MapAction::Init {
            out,
            catalog,
            dir,
            csv,
            name,
            revit_ver,
            library_root,
        } => run_map_init(
            cli,
            out,
            catalog.as_deref(),
            dir.as_deref(),
            csv.as_deref(),
            name.as_deref(),
            revit_ver,
            library_root.as_deref(),
            json_mode,
        ),
        MapAction::Check {
            input,
            maps,
            no_auto_map,
            catalog,
            live,
            strict,
        } => run_map_check(
            cli,
            input,
            maps,
            *no_auto_map,
            catalog.as_deref(),
            *live,
            *strict,
            json_mode,
            bimc_loader,
        ),
        MapAction::Apply {
            input,
            maps,
            no_auto_map,
            out,
        } => run_map_apply(
            input.as_deref(),
            maps,
            *no_auto_map,
            out.as_deref(),
            json_mode,
            bimc_loader,
        ),
    }
}


#[allow(clippy::too_many_arguments)]
fn run_map_init(
    cli: &Cli,
    out: &Path,
    catalog_path: Option<&Path>,
    dir_path: Option<&Path>,
    csv_path: Option<&Path>,
    profile_name: Option<&str>,
    revit_ver: &str,
    library_root: Option<&str>,
    json_mode: bool,
) -> Result<u8, CliError> {
    let (map, source_kind, count) = if let Some(csv) = csv_path {
        let m = build_map_v1_from_csv(csv, profile_name, revit_ver, library_root)?;
        let c = m.rules.len();
        (m, "csv", c)
    } else if let Some(dir) = dir_path {
        let (m, c) = build_map_from_library_dir(dir, profile_name, revit_ver, library_root)?;
        (m, "dir", c)
    } else if let Some(cat_file) = catalog_path {
        let raw = fs::read_to_string(cat_file).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "CATALOG_READ_FAILED",
                format!("Failed reading catalog JSON '{}': {}", cat_file.display(), e),
            )
        })?;
        let val: Value = serde_json::from_str(&raw).map_err(|e| {
            CliError::validation(
                "INVALID_CATALOG_JSON",
                format!("Invalid catalog JSON '{}': {}", cat_file.display(), e),
                "Generate catalog JSON with `bimmux pull --catalog --out catalog.json`.",
                None,
            )
        })?;
        let catalog_body = val.get("result").unwrap_or(&val);
        let (m, c) = build_map_from_catalog_value(catalog_body, profile_name, revit_ver);
        (m, "catalog_json", c)
    } else {
        // Default: introspect live Revit session via `catalog` RPC
        let target = pipe::resolve_target(cli.target.as_deref())?;
        let resp = pipe::call_pipe(
            &target.meta.pipe_name,
            "catalog",
            json!({
                "limit": 500,
                "include_families": true,
                "expected_doc": cli.doc.as_deref().unwrap_or("")
            }),
            20000,
        )
        .map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "PIPE_ERROR",
                format!("Revit daemon catalog query failed: {}", e),
            )
            .with_hint("Ensure Revit is open or pass --catalog <file.json>, --dir <folder>, or --csv <file.csv>.")
        })?;
        if resp["ok"].as_bool() != Some(true) {
            return Err(CliError::from_rpc(&resp));
        }
        let catalog_body = resp.get("result").unwrap_or(&Value::Null);
        let effective_ver = target
            .meta
            .revit_version
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(revit_ver);
        let (m, c) = build_map_from_catalog_value(catalog_body, profile_name, effective_ver);
        (m, "live_revit", c)
    };

    let header = concat!(
        "# bimmux Family Mapping Profile (v1.0)\n",
        "# Schema: schema/family-map.v1.json\n",
        "# Customize matchers (category, name_glob, params.min/max), param_map, computed_params, and type_policy.\n",
        "# Save as .bimmux/family-map.yaml for automatic project-level cascade.\n\n"
    );
    let yaml_body = serde_yaml_ng::to_string(&map).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "YAML_SERIALIZE_ERROR",
            format!("Failed serializing family-map YAML: {}", e),
        )
    })?;

    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    fs::write(out, format!("{}{}", header, yaml_body).as_bytes()).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "WRITE_FAILED",
            format!("Failed writing '{}': {}", out.display(), e),
        )
    })?;

    if json_mode {
        println!(
            "{}",
            serde_json::to_string(&json!({
                "ok": true,
                "source": source_kind,
                "out": out.display().to_string(),
                "map_version": map.map_version,
                "target_platform": map.target_platform,
                "rules_count": count,
            }))
            .unwrap()
        );
    } else {
        println!(
            "Generated {} ({} rules from {}, platform={})",
            out.display(),
            count,
            source_kind,
            map.target_platform
        );
    }
    Ok(EXIT_OK)
}


fn is_bimcraft_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| {
            e.eq_ignore_ascii_case("bimc") || e.eq_ignore_ascii_case("bimcraft")
        })
}

fn load_ir_or_bimc(
    input: Option<&Path>,
    bimc_loader: fn(&Path) -> Result<Value, CliError>,
) -> Result<(Value, Option<PathBuf>), CliError> {
    if let Some(p) = input {
        if p.as_os_str() != "-" && is_bimcraft_path(p) {
            let mut ir = bimc_loader(p)?;
            validate_and_enrich_ir(&mut ir)?;
            return Ok((ir, p.parent().map(Path::to_path_buf)));
        }
    }
    let loaded = load_ir(input)?;
    let hint = if loaded.base_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&loaded.base_dir))
    };
    Ok((loaded.doc, hint))
}

#[derive(Debug, Default)]
struct CatalogIndex {
    /// lower(family_name) -> (original_name, types_lower, all_params_lower)
    families: HashMap<String, (String, HashSet<String>, HashSet<String>)>,
}

impl CatalogIndex {
    fn from_value(catalog: &Value) -> Self {
        let mut idx = CatalogIndex::default();
        if let Some(fams) = catalog.get("families").and_then(Value::as_array) {
            for f in fams {
                let name = f.get("name").and_then(Value::as_str).unwrap_or("").trim();
                if name.is_empty() {
                    continue;
                }
                let mut types = HashSet::new();
                if let Some(ts) = f.get("types").and_then(Value::as_array) {
                    for t in ts {
                        if let Some(s) = t.as_str() {
                            types.insert(s.trim().to_lowercase());
                        }
                    }
                }
                let mut params = HashSet::new();
                for field in ["type_params", "instance_params"] {
                    if let Some(ps) = f.get(field).and_then(Value::as_array) {
                        for p in ps {
                            if let Some(n) = p.get("name").and_then(Value::as_str) {
                                params.insert(n.trim().to_lowercase());
                            }
                            if let Some(g) = p.get("guid").and_then(Value::as_str) {
                                let gl = g.trim().to_lowercase();
                                if !gl.is_empty() {
                                    params.insert(gl.clone());
                                    params.insert(format!("guid:{}", gl));
                                }
                            }
                        }
                    }
                }
                idx.families
                    .insert(name.to_lowercase(), (name.to_string(), types, params));
            }
        }
        if let Some(syms) = catalog.get("family_symbols").and_then(Value::as_array) {
            for sym in syms {
                let fname = sym
                    .get("family")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if fname.is_empty() {
                    continue;
                }
                let entry = idx
                    .families
                    .entry(fname.to_lowercase())
                    .or_insert_with(|| (fname.to_string(), HashSet::new(), HashSet::new()));
                if let Some(tname) = sym.get("name").and_then(Value::as_str) {
                    entry.1.insert(tname.trim().to_lowercase());
                }
            }
        }
        idx
    }
}

#[allow(clippy::too_many_arguments)]
fn run_map_check(
    cli: &Cli,
    input: &Path,
    maps: &[PathBuf],
    no_auto_map: bool,
    catalog_path: Option<&Path>,
    live: bool,
    strict: bool,
    json_mode: bool,
    bimc_loader: fn(&Path) -> Result<Value, CliError>,
) -> Result<u8, CliError> {
    let (mut ir, hint_dir) = load_ir_or_bimc(Some(input), bimc_loader)?;
    let resolved = resolve_family_map_cascade(maps, hint_dir.as_deref(), no_auto_map)?;
    let apply_report = apply_family_map_to_ir(&mut ir, &resolved);

    // Optional catalog lookup (offline JSON or live Revit RPC)
    let catalog_idx: Option<CatalogIndex> = if let Some(cat_p) = catalog_path {
        let raw = fs::read_to_string(cat_p).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "CATALOG_READ_FAILED",
                format!("Failed reading catalog '{}': {}", cat_p.display(), e),
            )
        })?;
        let val: Value = serde_json::from_str(&raw).map_err(|e| {
            CliError::validation(
                "INVALID_CATALOG_JSON",
                format!("Invalid catalog JSON '{}': {}", cat_p.display(), e),
                "Pass JSON produced by `bimmux pull --catalog`.",
                None,
            )
        })?;
        Some(CatalogIndex::from_value(val.get("result").unwrap_or(&val)))
    } else if live || cli.target.is_some() {
        let target = pipe::resolve_target(cli.target.as_deref())?;
        let resp = pipe::call_pipe(
            &target.meta.pipe_name,
            "catalog",
            json!({
                "limit": 500,
                "include_families": true,
                "expected_doc": cli.doc.as_deref().unwrap_or("")
            }),
            20000,
        )
        .map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "PIPE_ERROR",
                format!("Live catalog query failed: {}", e),
            )
        })?;
        if resp["ok"].as_bool() != Some(true) {
            return Err(CliError::from_rpc(&resp));
        }
        Some(CatalogIndex::from_value(
            resp.get("result").unwrap_or(&Value::Null),
        ))
    } else {
        None
    };

    let fdefs = ir
        .get("family_definitions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut rows: Vec<Value> = Vec::new();
    let mut issue_count = 0usize;
    let mut tier_counts: BTreeMap<String, usize> = BTreeMap::new();

    for fdef in &fdefs {
        let key = fdef.get("key").and_then(Value::as_str).unwrap_or("");
        let name = fdef.get("name").and_then(Value::as_str).unwrap_or("");
        let category = fdef.get("category").and_then(Value::as_str).unwrap_or("");
        let resolve = fdef.get("resolve");

        let map_id = resolve
            .and_then(|r| r.get("map_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let map_source = resolve
            .and_then(|r| r.get("map_source"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let target_family = resolve
            .and_then(|r| r.get("target_family"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let library_path = resolve
            .and_then(|r| r.get("library_path"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let type_policy = resolve
            .and_then(|r| r.get("type_policy"))
            .and_then(Value::as_str)
            .unwrap_or("duplicate_missing")
            .to_string();
        let policy: Vec<String> = resolve
            .and_then(|r| r.get("policy"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_else(|| {
                vec![
                    "library".to_string(),
                    "parametric".to_string(),
                    "baked".to_string(),
                ]
            });

        let has_mesh_only = fdef
            .get("provenance")
            .and_then(|p| p.get("has_mesh_only"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let has_parametric = fdef
            .get("parametric")
            .and_then(|p| p.get("forms"))
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        let has_adaptive = fdef
            .get("adaptive")
            .and_then(|a| a.get("placement_points"))
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        let has_baked = fdef
            .get("baked")
            .and_then(Value::as_object)
            .is_some_and(|m| !m.is_empty());

        let mut warnings: Vec<String> = Vec::new();
        let lookup_name = target_family.as_deref().unwrap_or(name);
        let loaded_entry = catalog_idx
            .as_ref()
            .and_then(|c| c.families.get(&lookup_name.to_lowercase()));
        let lib_file_exists = library_path
            .as_deref()
            .is_some_and(|p| Path::new(p).is_file());

        let predicted_tier = if has_mesh_only && loaded_entry.is_some() {
            "provenance_guard"
        } else if policy.iter().any(|p| p == "library") && loaded_entry.is_some() {
            "tier1_library_loaded"
        } else if policy.iter().any(|p| p == "library") && lib_file_exists {
            "tier1_library_file"
        } else if policy.iter().any(|p| p == "library")
            && library_path.is_some()
            && !lib_file_exists
        {
            warnings.push(format!(
                "library_path not found on disk: {}",
                library_path.as_deref().unwrap_or("")
            ));
            if policy.iter().any(|p| p == "parametric") && (has_parametric || has_adaptive) {
                "tier2_fallback_missing_lib"
            } else if policy.iter().any(|p| p == "baked") && has_baked {
                "tier3_fallback_missing_lib"
            } else {
                "missing_library_file"
            }
        } else if policy.iter().any(|p| p == "parametric") && has_adaptive {
            "tier2_adaptive"
        } else if policy.iter().any(|p| p == "parametric") && has_parametric {
            "tier2_parametric"
        } else if policy.iter().any(|p| p == "baked") && has_baked {
            "tier3_baked"
        } else {
            warnings.push("No library, parametric, or baked geometry path available".to_string());
            "unresolved"
        };

        // Check param_map targets and match_only types against loaded catalog family
        if let Some((_, loaded_types, loaded_params)) = loaded_entry {
            if !loaded_params.is_empty() {
                if let Some(pmap) = resolve.and_then(|r| r.get("param_map")).and_then(Value::as_object)
                {
                    for (src_p, dst_v) in pmap {
                        if let Some(dst_p) = dst_v.as_str() {
                            let dst_l = dst_p.trim().to_lowercase();
                            if !loaded_params.contains(&dst_l) {
                                warnings.push(format!(
                                    "param_map '{}' -> '{}' not found on loaded family '{}'",
                                    src_p, dst_p, lookup_name
                                ));
                            }
                        }
                    }
                }
            }
            if type_policy == "match_only" {
                if let Some(types) = fdef.get("types").and_then(Value::as_array) {
                    for t in types {
                        if let Some(tname) = t.get("name").and_then(Value::as_str) {
                            if !loaded_types.contains(&tname.trim().to_lowercase()) {
                                warnings.push(format!(
                                    "type_policy=match_only: type '{}' missing on loaded family '{}'",
                                    tname, lookup_name
                                ));
                            }
                        }
                    }
                }
            }
        }

        issue_count += warnings.len();
        *tier_counts.entry(predicted_tier.to_string()).or_insert(0) += 1;

        let type_names: Vec<String> = fdef
            .get("types")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.get("name").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        rows.push(json!({
            "key": key,
            "name": name,
            "category": category,
            "map_id": map_id,
            "map_source": map_source,
            "target_family": target_family,
            "library_path": library_path,
            "type_policy": type_policy,
            "types": type_names,
            "predicted_tier": predicted_tier,
            "warnings": warnings,
        }));
    }

    let ok = issue_count == 0;
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": ok,
                "input": input.display().to_string(),
                "sources": resolved.sources,
                "catalog_checked": catalog_idx.is_some(),
                "summary": {
                    "total_families": fdefs.len(),
                    "matched_rules": apply_report.matched_families,
                    "unmatched_rules": apply_report.unmatched_families,
                    "computed_values": apply_report.computed_values_written,
                    "values_translated": apply_report.values_translated,
                    "types_renamed": apply_report.types_renamed,
                    "issues": issue_count,
                    "tiers": tier_counts,
                },
                "families": rows,
            }))
            .unwrap()
        );
    } else {
        println!(
            "Family map check: {} ({} families, {} matched, {} issues)",
            input.display(),
            fdefs.len(),
            apply_report.matched_families,
            issue_count
        );
        if resolved.sources.is_empty() {
            println!("  Profiles : (none — using built-in Tier 2 parametric / Tier 3 fallback)");
        } else {
            println!("  Profiles : {}", resolved.sources.join(" -> "));
        }
        println!(
            "  Catalog  : {}",
            if catalog_idx.is_some() {
                "checked"
            } else {
                "offline (pass --target or --catalog for Revit family/param verification)"
            }
        );
        for row in &rows {
            let name = row["name"].as_str().unwrap_or("");
            let cat = row["category"].as_str().unwrap_or("");
            let tier = row["predicted_tier"].as_str().unwrap_or("");
            let target = row["target_family"].as_str().unwrap_or("-");
            let rule_id = row["map_id"].as_str().unwrap_or("-");
            println!(
                "  [{:<24}] {:<24} ({:<18}) rule={} -> {}",
                tier, name, cat, rule_id, target
            );
            if let Some(ws) = row["warnings"].as_array() {
                for w in ws {
                    if let Some(msg) = w.as_str() {
                        println!("      WARN: {}", msg);
                    }
                }
            }
        }
    }

    if strict && !ok {
        return Ok(EXIT_VALIDATION_OR_DIFF);
    }
    Ok(EXIT_OK)
}

fn run_map_apply(
    input: Option<&Path>,
    maps: &[PathBuf],
    no_auto_map: bool,
    out: Option<&Path>,
    json_mode: bool,
    bimc_loader: fn(&Path) -> Result<Value, CliError>,
) -> Result<u8, CliError> {
    let (mut ir, hint_dir) = load_ir_or_bimc(input, bimc_loader)?;
    let resolved = resolve_family_map_cascade(maps, hint_dir.as_deref(), no_auto_map)?;
    let report = apply_family_map_to_ir(&mut ir, &resolved);
    validate_and_enrich_ir(&mut ir)?;

    let rendered = serde_json::to_string_pretty(&ir).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "JSON_SERIALIZE_ERROR",
            format!("Failed serializing mapped IR JSON: {}", e),
        )
    })?;

    if let Some(out_path) = out {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        fs::write(out_path, rendered.as_bytes()).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "WRITE_FAILED",
                format!("Failed writing '{}': {}", out_path.display(), e),
            )
        })?;
        if json_mode {
            println!(
                "{}",
                serde_json::to_string(&json!({
                    "ok": true,
                    "out": out_path.display().to_string(),
                    "report": report,
                }))
                .unwrap()
            );
        } else {
            println!(
                "Wrote mapped IR -> {} ({}/{} families matched, {} computed params, {} renamed types)",
                out_path.display(),
                report.matched_families,
                report.total_families,
                report.computed_values_written,
                report.types_renamed
            );
        }
    } else {
        println!("{}", rendered);
    }

    Ok(EXIT_OK)
}

