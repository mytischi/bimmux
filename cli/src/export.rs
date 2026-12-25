use crate::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

pub struct ExportCliOpts<'a> {
    pub profile: Option<&'a Path>,
    pub out: Option<&'a Path>,
    pub plan: bool,
    pub kind: Option<&'a str>,
    pub view_set: Option<&'a str>,
    pub where_clauses: &'a [String],
    pub sort_by: Option<&'a str>,
    pub include_links: bool,
    pub formats: Option<&'a str>,
    pub combine: bool,
    pub combine_only: bool,
    pub combine_by: Option<&'a str>,
    pub naming: Option<&'a str>,
    pub folder_by: Option<&'a str>,
    pub translit: bool,
    pub dwg_setup: Option<&'a str>,
    pub no_merge_dwg: bool,
    pub keep_pcp: bool,
    pub color: Option<&'a str>,
    pub zip: bool,
    pub no_manifest: bool,
    pub ifc_view: Option<&'a str>,
    pub ifc_version: Option<&'a str>,
    pub nwc_view: Option<&'a str>,
    pub expected_doc: Option<&'a str>,
}

pub fn build_export_params(opts: &ExportCliOpts<'_>) -> Result<Value, CliError> {
    let mut root: Map<String, Value> = if let Some(prof_path) = opts.profile {
        load_profile_map(prof_path)?
    } else {
        Map::new()
    };

    let preset_base_dir = resolve_preset_base_dir(opts.profile);

    // Validate shared schema/export-preset.v0.1.json contract fields when present
    if let Some(pv) = root.get("preset_version") {
        let ver = pv.as_str().ok_or_else(|| {
            invalid_config("Invalid 'preset_version': expected string '0.1'.")
        })?;
        if ver != "0.1" {
            return Err(invalid_config(format!(
                "Unsupported export preset_version '{}'; expected '0.1'.",
                ver
            )));
        }
    }
    if let Some(prod) = root.get("producer") {
        let p = prod.as_str().ok_or_else(|| {
            invalid_config("Invalid 'producer': expected 'bimmux' or 'bimplot'.")
        })?;
        if !p.eq_ignore_ascii_case("bimmux") && !p.eq_ignore_ascii_case("bimplot") {
            return Err(invalid_config(format!(
                "Unsupported export preset producer '{}'; expected 'bimmux' or 'bimplot'.",
                p
            )));
        }
    }

    // Output directory
    if let Some(out) = opts.out {
        let abs = abs_path_str(out);
        root.insert("out_dir".into(), Value::String(abs));
    } else if let Some(existing) = root.get("out_dir").and_then(Value::as_str).map(|s| s.to_string()) {
        if !Path::new(&existing).is_absolute() {
            root.insert(
                "out_dir".into(),
                Value::String(preset_base_dir.join(&existing).to_string_lossy().to_string()),
            );
        }
    } else {
        return Err(invalid_config(
            "Missing output directory: pass --out <dir> or set out_dir in --profile.",
        ));
    }

    let dry_run = opts.plan || root.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
    root.insert("dry_run".into(), Value::Bool(dry_run));
    if let Some(doc) = opts.expected_doc {
        root.insert("expected_doc".into(), Value::String(doc.to_string()));
    }

    // select
    let select = ensure_object(&mut root, "select");
    if let Some(k) = opts.kind {
        select.insert("kind".into(), Value::String(k.to_string()));
    } else if !select.contains_key("kind") {
        select.insert("kind".into(), Value::String("sheets".into()));
    }
    if let Some(vs) = opts.view_set {
        select.insert("view_set".into(), Value::String(vs.to_string()));
    }
    if let Some(sb) = opts.sort_by {
        select.insert("sort_by".into(), Value::String(sb.to_string()));
    }
    if opts.include_links {
        select.insert("include_links".into(), Value::Bool(true));
    }
    if !opts.where_clauses.is_empty() {
        let mut combined: Vec<Value> = match select.get("where") {
            Some(Value::Array(arr)) => arr.clone(),
            Some(Value::Object(map)) => map
                .iter()
                .map(|(k, v)| {
                    let s = match v {
                        Value::String(st) => st.clone(),
                        Value::Bool(b) => b.to_string(),
                        other => other.to_string(),
                    };
                    Value::String(format!("{}={}", k, s))
                })
                .collect(),
            _ => Vec::new(),
        };
        for w in opts.where_clauses {
            combined.push(Value::String(w.clone()));
        }
        select.insert("where".into(), Value::Array(combined));
    }

    // naming
    let naming = ensure_object(&mut root, "naming");
    if let Some(pat) = opts.naming {
        naming.insert("pattern".into(), Value::String(pat.to_string()));
    }
    if let Some(fb) = opts.folder_by {
        naming.insert("folder_by".into(), Value::String(fb.to_string()));
    }
    if opts.translit {
        naming.insert("translit".into(), Value::Bool(true));
    }

    // formats
    let formats = ensure_object(&mut root, "formats");
    // In export-preset.v0.1.json, format objects may omit "enabled" (meaning enabled by presence)
    for fmt_key in ["pdf", "dwg", "img", "png", "csv", "ifc", "nwc", "dwf"] {
        if let Some(obj) = formats.get_mut(fmt_key).and_then(Value::as_object_mut) {
            if !obj.contains_key("enabled") {
                obj.insert("enabled".into(), Value::Bool(true));
            }
        }
    }
    let has_profile_formats = !formats.is_empty();
    let fmts_str = opts.formats.or(if !has_profile_formats { Some("pdf") } else { None });
    if let Some(raw_fmts) = fmts_str {
        for tok in raw_fmts.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()) {
            match tok.as_str() {
                "pdf" => {
                    let f = ensure_object(formats, "pdf");
                    f.insert("enabled".into(), Value::Bool(true));
                }
                "dwg" => {
                    let f = ensure_object(formats, "dwg");
                    f.insert("enabled".into(), Value::Bool(true));
                }
                "png" | "jpg" | "jpeg" | "tiff" | "tif" | "img" => {
                    let f = ensure_object(formats, "img");
                    f.insert("enabled".into(), Value::Bool(true));
                    if tok != "img" {
                        f.insert("format".into(), Value::String(tok));
                    }
                }
                "csv" | "schedules" => {
                    let f = ensure_object(formats, "csv");
                    f.insert("enabled".into(), Value::Bool(true));
                }
                "ifc" => {
                    let f = ensure_object(formats, "ifc");
                    f.insert("enabled".into(), Value::Bool(true));
                }
                "nwc" => {
                    let f = ensure_object(formats, "nwc");
                    f.insert("enabled".into(), Value::Bool(true));
                }
                "dwf" => {
                    let f = ensure_object(formats, "dwf");
                    f.insert("enabled".into(), Value::Bool(true));
                }
                other => {
                    return Err(invalid_config(format!(
                        "Unsupported export format '{}'. Expected: pdf, dwg, png, jpg, tiff, csv, ifc, nwc, dwf.",
                        other
                    )));
                }
            }
        }
    }

    // Format-specific CLI overrides
    if opts.combine || opts.combine_only || opts.combine_by.is_some() || opts.color.is_some() {
        let pdf = ensure_object(formats, "pdf");
        if opts.combine || opts.combine_only || opts.combine_by.is_some() {
            pdf.insert("enabled".into(), Value::Bool(true));
        }
        if opts.combine {
            pdf.insert("combine".into(), Value::Bool(true));
        }
        if opts.combine_only {
            pdf.insert("combine".into(), Value::Bool(true));
            pdf.insert("separate".into(), Value::Bool(false));
        }
        if let Some(cb) = opts.combine_by {
            pdf.insert("combine_by".into(), Value::String(cb.to_string()));
        }
        if let Some(col) = opts.color {
            pdf.insert("color".into(), Value::String(col.to_string()));
        }
    }

    if opts.dwg_setup.is_some() || opts.no_merge_dwg || opts.keep_pcp {
        let dwg = ensure_object(formats, "dwg");
        if let Some(s) = opts.dwg_setup {
            dwg.insert("setup".into(), Value::String(s.to_string()));
        }
        if opts.no_merge_dwg {
            dwg.insert("merged_views".into(), Value::Bool(false));
        }
        if opts.keep_pcp {
            dwg.insert("cleanup_pcp".into(), Value::Bool(false));
        }
    }

    if opts.ifc_view.is_some() || opts.ifc_version.is_some() {
        let ifc = ensure_object(formats, "ifc");
        if let Some(v) = opts.ifc_view {
            ifc.insert("view".into(), Value::String(v.to_string()));
        }
        if let Some(ver) = opts.ifc_version {
            ifc.insert("version".into(), Value::String(ver.to_string()));
        }
    }

    if let Some(ifc) = formats.get_mut("ifc").and_then(Value::as_object_mut) {
        if ifc.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
            resolve_and_validate_ifc_format(ifc, &preset_base_dir)?;
        }
    }

    if let Some(nv) = opts.nwc_view {
        let nwc = ensure_object(formats, "nwc");
        nwc.insert("view".into(), Value::String(nv.to_string()));
    }

    if opts.profile.is_some() {
        root.insert(
            "_preset_dir".into(),
            Value::String(preset_base_dir.to_string_lossy().to_string()),
        );
    }

    // Map shared export-preset.v0.1.json `package: { zip, manifest }` cleanly into Revit RPC `post`
    let package_map = root
        .get("package")
        .and_then(Value::as_object)
        .cloned();
    let post = ensure_object(&mut root, "post");
    if let Some(pkg) = package_map {
        for (k, v) in pkg {
            post.entry(k).or_insert(v);
        }
    }
    if opts.zip {
        post.insert("zip".into(), Value::Bool(true));
    }
    if opts.no_manifest {
        post.insert("manifest".into(), Value::Bool(false));
    } else if !post.contains_key("manifest") {
        post.insert("manifest".into(), Value::Bool(true));
    }

    Ok(Value::Object(root))
}

fn invalid_config(msg: impl Into<String>) -> CliError {
    CliError::validation(
        "INVALID_EXPORT_CONFIG",
        msg,
        "Check --out, --formats, and --profile YAML/JSON syntax (see schema/export-preset.v0.1.json).",
        None,
    )
}

fn load_profile_map(path: &Path) -> Result<Map<String, Value>, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        invalid_config(format!("Failed reading profile '{}': {}", path.display(), e))
    })?;
    let val: Value = if path
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| e.eq_ignore_ascii_case("json"))
        .unwrap_or(false)
    {
        serde_json::from_str(&raw).map_err(|e| {
            invalid_config(format!("Invalid JSON profile '{}': {}", path.display(), e))
        })?
    } else {
        serde_yaml_ng::from_str(&raw).map_err(|e| {
            invalid_config(format!("Invalid YAML profile '{}': {}", path.display(), e))
        })?
    };
    val.as_object().cloned().ok_or_else(|| {
        invalid_config(format!(
            "Export profile '{}' root must be a YAML/JSON object.",
            path.display()
        ))
    })
}

fn resolve_preset_base_dir(profile: Option<&Path>) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    if let Some(p) = profile {
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            cwd.join(p)
        };
        if let Some(parent) = abs.parent() {
            if !parent.as_os_str().is_empty() {
                return parent.to_path_buf();
            }
        }
    }
    cwd
}

fn resolve_from_dir(raw: &str, base_dir: &Path) -> PathBuf {
    let p = Path::new(raw.trim());
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    }
}

fn parse_revit_ifc_config_object(raw_json: &str, path: &Path) -> Result<Map<String, Value>, CliError> {
    let val: Value = serde_json::from_str(raw_json).map_err(|e| {
        CliError::validation(
            "IFC_CONFIG_INVALID",
            format!("Invalid JSON in IFC configuration '{}': {}", path.display(), e),
            "Export an IFC setup as JSON from Revit's IFC Export > Modify Setup dialog.",
            Some(json!({ "path": path.to_string_lossy() })),
        )
    })?;

    let root = val.as_object().ok_or_else(|| {
        CliError::validation(
            "IFC_CONFIG_INVALID",
            format!("IFC configuration '{}' root must be a JSON object.", path.display()),
            "Export an IFC setup as JSON from Revit's IFC Export > Modify Setup dialog.",
            Some(json!({ "path": path.to_string_lossy() })),
        )
    })?;

    // Support wrapped configuration JSON whose ExportConfigs[idx].IfcConfig.RevitSettingsJson embeds the Revit JSON string
    if let Some(configs) = root.get("ExportConfigs").and_then(Value::as_array) {
        if configs.is_empty() {
            return Err(CliError::validation(
                "IFC_CONFIG_INVALID",
                format!("Wrapped IFC configuration '{}' has an empty ExportConfigs array.", path.display()),
                "Use a valid Revit IFC export configuration JSON file.",
                Some(json!({ "path": path.to_string_lossy() })),
            ));
        }
        let idx = root
            .get("ActiveExportConfigIndex")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if idx < 0 || (idx as usize) >= configs.len() {
            return Err(CliError::validation(
                "IFC_CONFIG_INVALID",
                format!(
                    "Wrapped IFC configuration '{}' has out-of-range ActiveExportConfigIndex {} (count={}).",
                    path.display(),
                    idx,
                    configs.len()
                ),
                "Fix ActiveExportConfigIndex or export a plain Revit IFC configuration JSON file.",
                Some(json!({ "path": path.to_string_lossy() })),
            ));
        }
        let embedded = configs[idx as usize]
            .get("IfcConfig")
            .and_then(|v| v.get("RevitSettingsJson"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                CliError::validation(
                    "IFC_CONFIG_INVALID",
                    format!(
                        "Wrapped IFC configuration '{}' is missing ExportConfigs[{}].IfcConfig.RevitSettingsJson.",
                        path.display(),
                        idx
                    ),
                    "Export a plain Revit IFC configuration JSON file from Revit's IFC Export dialog.",
                    Some(json!({ "path": path.to_string_lossy() })),
                )
            })?;
        let inner: Value = serde_json::from_str(embedded).map_err(|e| {
            CliError::validation(
                "IFC_CONFIG_INVALID",
                format!("Invalid embedded RevitSettingsJson in '{}': {}", path.display(), e),
                "Verify the JSON inside ExportConfigs[].IfcConfig.RevitSettingsJson or export a plain Revit setup JSON.",
                Some(json!({ "path": path.to_string_lossy() })),
            )
        })?;
        return inner.as_object().cloned().ok_or_else(|| {
            CliError::validation(
                "IFC_CONFIG_INVALID",
                format!("Embedded RevitSettingsJson in '{}' must be a JSON object.", path.display()),
                "Export a plain Revit IFC configuration JSON file from Revit's IFC Export dialog.",
                Some(json!({ "path": path.to_string_lossy() })),
            )
        });
    }

    Ok(root.clone())
}

pub fn parse_property_set_names_file(path: &Path, not_found_hint: &str) -> Result<Vec<String>, CliError> {
    if !path.exists() {
        return Err(CliError::validation(
            "IFC_PSETS_NOT_FOUND",
            format!("IFC user-defined property sets file not found: '{}'.", path.display()),
            not_found_hint,
            Some(json!({ "path": path.to_string_lossy() })),
        ));
    }
    let content = fs::read_to_string(path).map_err(|e| {
        CliError::validation(
            "IFC_PSETS_UNREADABLE",
            format!("Failed reading IFC property sets file '{}': {}", path.display(), e),
            "Ensure the property sets file exists and is readable UTF-8 text.",
            Some(json!({ "path": path.to_string_lossy() })),
        )
    })?;

    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in content.lines() {
        let line = raw_line.trim_start_matches('\u{feff}');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let prefix = "propertyset:";
        // `get` returns None when the prefix length falls inside a multi-byte letter.
        let Some(rest) = trimmed
            .get(..prefix.len())
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .map(|_| &trimmed[prefix.len()..])
        else {
            continue;
        };
        let mut set_name: Option<&str> = None;
        let tab_parts: Vec<&str> = line.split('\t').filter(|s| !s.is_empty()).collect();
        if tab_parts.len() >= 2 && tab_parts[0].trim().eq_ignore_ascii_case("PropertySet:") {
            let candidate = tab_parts[1].trim();
            if !candidate.is_empty() {
                set_name = Some(candidate);
            }
        } else {
            if let Some(first) = rest.split_whitespace().next() {
                if !first.is_empty() {
                    set_name = Some(first);
                }
            }
        }
        if let Some(name) = set_name {
            if seen.insert(name.to_string()) {
                names.push(name.to_string());
            }
        }
    }

    if names.is_empty() {
        return Err(CliError::validation(
            "IFC_PSETS_INVALID",
            format!(
                "IFC property sets file '{}' does not contain any 'PropertySet:' definition.",
                path.display()
            ),
            "A Revit user-defined property sets file needs at least one 'PropertySet:<TAB><Name><TAB>I|T<TAB><IfcClass>' line.",
            Some(json!({ "path": path.to_string_lossy() })),
        ));
    }

    Ok(names)
}

fn value_as_bool_opt(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn resolve_and_validate_ifc_format(
    ifc: &mut Map<String, Value>,
    preset_base_dir: &Path,
) -> Result<(), CliError> {
    if let Some(ver) = ifc.get("version") {
        if !ver.is_null() && !ver.is_string() {
            return Err(invalid_config(
                "Invalid 'formats.ifc.version': expected a string.",
            ));
        }
    }

    let mut cfg_use_psets = false;
    let mut cfg_psets_path: Option<PathBuf> = None;
    let mut cfg_path_resolved: Option<PathBuf> = None;

    if let Some(cfg_val) = ifc.get("configuration").cloned() {
        if !cfg_val.is_null() {
            let raw = cfg_val.as_str().map(str::trim).ok_or_else(|| {
                invalid_config("Invalid 'formats.ifc.configuration': expected a file path string.")
            })?;
            if raw.is_empty() {
                return Err(invalid_config(
                    "Invalid 'formats.ifc.configuration': path cannot be empty.",
                ));
            }
            let resolved = resolve_from_dir(raw, preset_base_dir);
            if !resolved.exists() {
                return Err(CliError::validation(
                    "IFC_CONFIG_NOT_FOUND",
                    format!(
                        "IFC configuration file not found: '{}' (from '{}').",
                        resolved.display(),
                        raw
                    ),
                    "Check formats.ifc.configuration in the export preset; relative paths are resolved from the preset file folder.",
                    Some(json!({ "path": resolved.to_string_lossy(), "raw": raw })),
                ));
            }
            let text = fs::read_to_string(&resolved).map_err(|e| {
                CliError::validation(
                    "IFC_CONFIG_UNREADABLE",
                    format!("Failed reading IFC configuration '{}': {}", resolved.display(), e),
                    "Ensure formats.ifc.configuration points to a readable UTF-8 JSON file.",
                    Some(json!({ "path": resolved.to_string_lossy() })),
                )
            })?;
            let cfg_map = parse_revit_ifc_config_object(&text, &resolved)?;
            if let Some(b) = cfg_map.get("ExportUserDefinedPsets").and_then(value_as_bool_opt) {
                cfg_use_psets = b;
            }
            if let Some(p_raw) = cfg_map
                .get("ExportUserDefinedPsetsFileName")
                .and_then(Value::as_str)
                .map(str::trim)
            {
                if !p_raw.is_empty() {
                    let cfg_dir = resolved.parent().unwrap_or(preset_base_dir);
                    cfg_psets_path = Some(resolve_from_dir(p_raw, cfg_dir));
                }
            }
            ifc.insert(
                "configuration".into(),
                Value::String(resolved.to_string_lossy().to_string()),
            );
            cfg_path_resolved = Some(resolved);
        }
    }

    let mut effective_use_psets = cfg_use_psets;
    let mut effective_psets_path = cfg_psets_path;
    let mut psets_from_config = effective_psets_path.is_some();
    let mut validated_psets_path: Option<PathBuf> = None;

    if let Some(ps_val) = ifc.get("property_sets").cloned() {
        if !ps_val.is_null() {
            let raw = ps_val.as_str().map(str::trim).ok_or_else(|| {
                invalid_config("Invalid 'formats.ifc.property_sets': expected a file path string.")
            })?;
            if raw.is_empty() {
                return Err(invalid_config(
                    "Invalid 'formats.ifc.property_sets': path cannot be empty.",
                ));
            }
            let resolved = resolve_from_dir(raw, preset_base_dir);
            let _ = parse_property_set_names_file(
                &resolved,
                "Check formats.ifc.property_sets in the export preset; relative paths are resolved from the preset file folder.",
            )?;
            ifc.insert(
                "property_sets".into(),
                Value::String(resolved.to_string_lossy().to_string()),
            );
            effective_use_psets = true;
            effective_psets_path = Some(resolved.clone());
            validated_psets_path = Some(resolved);
            psets_from_config = false;
        }
    }

    if let Some(opts_val) = ifc.get_mut("options") {
        if !opts_val.is_null() {
            let opts_map = opts_val.as_object_mut().ok_or_else(|| {
                invalid_config(
                    "Invalid 'formats.ifc.options': expected an object mapping option names to scalar values.",
                )
            })?;
            for (k, v) in opts_map.iter_mut() {
                if !(v.is_string() || v.is_number() || v.is_boolean()) {
                    return Err(invalid_config(format!(
                        "Invalid value for 'formats.ifc.options.{}': expected string, number, or boolean.",
                        k
                    )));
                }
                if k == "ExportUserDefinedPsets" {
                    if let Some(b) = value_as_bool_opt(v) {
                        effective_use_psets = b;
                    }
                } else if k == "ExportUserDefinedPsetsFileName" {
                    if let Some(raw) = v.as_str().map(str::trim) {
                        if !raw.is_empty() {
                            let resolved = resolve_from_dir(raw, preset_base_dir);
                            *v = Value::String(resolved.to_string_lossy().to_string());
                            effective_psets_path = Some(resolved);
                            psets_from_config = false;
                        } else {
                            effective_psets_path = None;
                            psets_from_config = false;
                        }
                    }
                }
            }
        }
    }

    if effective_use_psets {
        let eff_path = effective_psets_path.ok_or_else(|| {
            let msg = match &cfg_path_resolved {
                Some(cp) => format!(
                    "ExportUserDefinedPsets is enabled in '{}', but ExportUserDefinedPsetsFileName is empty.",
                    cp.display()
                ),
                None => "ExportUserDefinedPsets is enabled, but ExportUserDefinedPsetsFileName is empty.".to_string(),
            };
            CliError::validation(
                "IFC_PSETS_NOT_FOUND",
                msg,
                "Set formats.ifc.property_sets in the export preset or specify ExportUserDefinedPsetsFileName.",
                None,
            )
        })?;

        if validated_psets_path.as_ref() != Some(&eff_path) {
            let hint = if psets_from_config {
                "Set formats.ifc.property_sets in the export preset to override the missing path in the configuration, or fix ExportUserDefinedPsetsFileName."
            } else {
                "Check the property sets file path in formats.ifc.property_sets or formats.ifc.options."
            };
            let _ = parse_property_set_names_file(&eff_path, hint)?;
        }
    }

    Ok(())
}

fn ensure_object<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    if !map.get(key).map(Value::is_object).unwrap_or(false) {
        map.insert(key.to_string(), json!({}));
    }
    map.get_mut(key).unwrap().as_object_mut().unwrap()
}

fn abs_path_str(p: &Path) -> String {
    if p.is_absolute() {
        p.to_string_lossy().to_string()
    } else {
        std::env::current_dir().unwrap_or_default().join(p).to_string_lossy().to_string()
    }
}

pub fn print_catalog_human(res: &Value, latency_ms: f64) {
    println!(
        "Export catalog for '{}' ({:.1} ms, read_only={})",
        res["document"].as_str().unwrap_or("?"),
        latency_ms,
        res["is_read_only"].as_bool().unwrap_or(false)
    );
    if let Some(sets) = res["view_sheet_sets"].as_array() {
        println!("  View/Sheet Sets ({}):", sets.len());
        for s in sets {
            println!("    - {} ({} items)", s["name"].as_str().unwrap_or(""), s["count"].as_u64().unwrap_or(0));
        }
    }
    if let Some(dwg) = res["dwg_setups"].as_array() {
        let names: Vec<&str> = dwg.iter().filter_map(Value::as_str).collect();
        println!("  DWG Setups ({}): {}", names.len(), if names.is_empty() { "(default only)".into() } else { names.join(", ") });
    }
    println!(
        "  Navisworks NWC Exporter: {}",
        res["navisworks_exporter_available"].as_bool().unwrap_or(false)
    );
    println!(
        "  Sheets: {} | Schedules: {} | Printable Views: {}",
        res["sheets_count"].as_u64().unwrap_or(0),
        res["schedules_count"].as_u64().unwrap_or(0),
        res["views"].as_array().map(|a| a.len()).unwrap_or(0)
    );
    if let Some(sheets) = res["sheets"].as_array() {
        for sh in sheets.iter().take(25) {
            println!(
                "    [{}] {:<12} {:<38} {} ({})",
                sh["id"].as_i64().unwrap_or(0),
                sh["number"].as_str().unwrap_or(""),
                sh["name"].as_str().unwrap_or(""),
                sh["paper"].as_str().unwrap_or("Auto"),
                sh["orientation"].as_str().unwrap_or("")
            );
        }
    }
}

pub fn print_export_human(res: &Value, warnings: &Value, latency_ms: f64) {
    let dry = res["dry_run"].as_bool().unwrap_or(false);
    let label = if dry { "Export PLAN (dry-run)" } else { "Export DONE" };
    println!(
        "{} on '{}' ({:.1} ms): selected={}, planned={}, exported={}, out={}",
        label,
        res["document"].as_str().unwrap_or("?"),
        latency_ms,
        res["selected_count"].as_u64().unwrap_or(0),
        res["planned_count"].as_u64().unwrap_or(0),
        res["exported_count"].as_u64().unwrap_or(0),
        res["out_dir"].as_str().unwrap_or("?")
    );

    let list_key = if dry { "planned" } else { "exported" };
    if let Some(arr) = res[list_key].as_array() {
        for item in arr.iter().take(40) {
            let fmt = item["format"].as_str().unwrap_or("?");
            let path = item["path"].as_str().unwrap_or("?");
            if dry {
                let paper = item["paper"].as_str().unwrap_or("");
                println!("  [plan:{:<12}] {:<8} {}", fmt, paper, path);
            } else {
                let bytes = item["bytes"].as_u64().unwrap_or(0);
                println!("  [{:<12}] {:>9} B  {}", fmt, bytes, path);
            }
            if fmt.eq_ignore_ascii_case("ifc") {
                print_ifc_item_details(item, dry);
            }
        }
        if arr.len() > 40 {
            println!("  ... and {} more files", arr.len() - 40);
        }
    }

    if let Some(mt) = res["missing_tokens"].as_array() {
        if !mt.is_empty() {
            println!("  ! Missing naming tokens: {:?}", mt);
        }
    }
    if let Some(cols) = res["collisions"].as_array() {
        if !cols.is_empty() {
            println!("  ! Naming collisions auto-disambiguated ({}): {:?}", cols.len(), cols);
        }
    }
    if let Some(mp) = res["manifest_path"].as_str() {
        println!("  Manifest : {}", mp);
    }
    if let Some(zp) = res["zip_path"].as_str() {
        println!("  ZIP      : {} ({} bytes)", zp, res["zip_size_bytes"].as_u64().unwrap_or(0));
    }
    if let Some(warns) = warnings.as_array() {
        if !warns.is_empty() {
            println!("  Warnings ({}):", warns.len());
            for w in warns.iter().take(15) {
                println!("    [{}] {}", w["source"].as_str().unwrap_or("warn"), w["message"].as_str().unwrap_or(""));
            }
        }
    }
}

fn format_ifc_item_details(item: &Value, dry: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if dry {
        let ver = item["version"].as_str().unwrap_or("IFC4RV");
        let view = item["view"].as_str().unwrap_or("(entire model)");
        lines.push(format!("    IFC version       : {} (view: {})", ver, view));
    }
    if let Some(cfg) = item["configuration"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("    IFC configuration : {}", cfg));
    }
    if let Some(ps) = item["property_sets"].as_str().filter(|s| !s.is_empty()) {
        if let Some(count) = item["property_sets_count"].as_u64() {
            lines.push(format!("    IFC property sets : {} ({} sets)", ps, count));
        } else {
            lines.push(format!("    IFC property sets : {}", ps));
        }
    }
    if !dry {
        if let Some(verified) = item["property_sets_verified"].as_bool() {
            if verified {
                let matched = item["matched_property_set"].as_str().unwrap_or("");
                if !matched.is_empty() {
                    lines.push(format!("    IFC psets check   : ok (found '{}')", matched));
                }
            } else {
                lines.push("    IFC psets check   : none found (see warnings)".to_string());
            }
        }
    }
    lines
}

fn print_ifc_item_details(item: &Value, dry: bool) {
    for line in format_ifc_item_details(item, dry) {
        println!("{}", line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example_yaml_profile_and_applies_cli_overrides() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("schema")
            .join("examples")
            .join("export-profile.example.yaml");
        let where_extra = vec!["Sheet Number~АР-*".to_string()];
        let opts = ExportCliOpts {
            profile: Some(&example),
            out: None,
            plan: true,
            kind: None,
            view_set: None,
            where_clauses: &where_extra,
            sort_by: None,
            include_links: false,
            formats: Some("pdf,dwg,png"),
            combine: false,
            combine_only: true,
            combine_by: None,
            naming: None,
            folder_by: None,
            translit: true,
            dwg_setup: None,
            no_merge_dwg: false,
            keep_pcp: false,
            color: Some("grayscale"),
            zip: false,
            no_manifest: false,
            ifc_view: None,
            ifc_version: None,
            nwc_view: None,
            expected_doc: Some("TOWER_A"),
        };

        let params = build_export_params(&opts).expect("profile should parse");
        assert_eq!(params["dry_run"], Value::Bool(true));
        assert_eq!(params["expected_doc"], Value::String("TOWER_A".into()));
        assert_eq!(params["naming"]["translit"], Value::Bool(true));
        assert_eq!(params["formats"]["pdf"]["combine"], Value::Bool(true));
        assert_eq!(params["formats"]["pdf"]["separate"], Value::Bool(false));
        assert_eq!(params["formats"]["pdf"]["color"], Value::String("grayscale".into()));
        assert_eq!(params["formats"]["dwg"]["enabled"], Value::Bool(true));
        assert_eq!(params["formats"]["img"]["enabled"], Value::Bool(true));
        assert_eq!(params["formats"]["img"]["format"], Value::String("png".into()));
        assert_eq!(params["select"]["where"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn parses_bimplot_export_preset_v01_and_maps_package_to_post() {
        let tmp = std::env::temp_dir().join(format!(
            "bimmux_bimplot_preset_{}.json",
            std::process::id()
        ));
        let preset_json = json!({
            "preset_version": "0.1",
            "producer": "bimplot",
            "name": "AR Release Pack",
            "out_dir": "./release_out",
            "dry_run": true,
            "expected_doc": "TOWER_AR",
            "select": {
                "kind": "sheets",
                "view_set": "Комплект АР",
                "where": ["AppearsInSheetList=true"]
            },
            "naming": {
                "pattern": "{Sheet Number}_{Sheet Name}",
                "folder_by": "{Format}",
                "translit": false
            },
            "formats": {
                "pdf": { "combine": true, "color": "color" },
                "dwg": { "enabled": true, "merged_views": true }
            },
            "package": {
                "zip": true,
                "manifest": false
            }
        });
        fs::write(&tmp, serde_json::to_string_pretty(&preset_json).unwrap()).unwrap();

        let opts = ExportCliOpts {
            profile: Some(&tmp),
            out: None,
            plan: false,
            kind: None,
            view_set: None,
            where_clauses: &[],
            sort_by: None,
            include_links: false,
            formats: None,
            combine: false,
            combine_only: false,
            combine_by: None,
            naming: None,
            folder_by: None,
            translit: false,
            dwg_setup: None,
            no_merge_dwg: false,
            keep_pcp: false,
            color: None,
            zip: false,
            no_manifest: false,
            ifc_view: None,
            ifc_version: None,
            nwc_view: None,
            expected_doc: None,
        };

        let params = build_export_params(&opts).expect("bimplot preset should parse");
        let _ = fs::remove_file(&tmp);

        assert_eq!(params["preset_version"], Value::String("0.1".into()));
        assert_eq!(params["producer"], Value::String("bimplot".into()));
        assert_eq!(params["dry_run"], Value::Bool(true));
        assert_eq!(params["expected_doc"], Value::String("TOWER_AR".into()));
        assert_eq!(params["formats"]["pdf"]["enabled"], Value::Bool(true));
        assert_eq!(params["formats"]["pdf"]["combine"], Value::Bool(true));
        assert_eq!(params["formats"]["dwg"]["enabled"], Value::Bool(true));
        assert_eq!(params["post"]["zip"], Value::Bool(true));
        assert_eq!(params["post"]["manifest"], Value::Bool(false));
    }

    fn make_temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_export_ifc_test_{}_{}",
            tag,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn default_opts<'a>(profile: Option<&'a Path>) -> ExportCliOpts<'a> {
        ExportCliOpts {
            profile,
            out: None,
            plan: true,
            kind: None,
            view_set: None,
            where_clauses: &[],
            sort_by: None,
            include_links: false,
            formats: None,
            combine: false,
            combine_only: false,
            combine_by: None,
            naming: None,
            folder_by: None,
            translit: false,
            dwg_setup: None,
            no_merge_dwg: false,
            keep_pcp: false,
            color: None,
            zip: false,
            no_manifest: false,
            ifc_view: None,
            ifc_version: None,
            nwc_view: None,
            expected_doc: None,
        }
    }

    #[test]
    fn property_set_file_with_cyrillic_names_is_parsed() {
        let dir = make_temp_test_dir("cyr");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("psets.txt");
        fs::write(
            &path,
            "\u{feff}# Наборы свойств\nPropertySet:\tНабор_Один\tI\tIfcWall\n\tМССК_Код\tText\n\tADSK_Наименование\tText\n\
             ééééééééé\n日本語日本語\n\nPropertySet: Набор_Два I IfcSlab\nPropertySet:\n",
        )
        .unwrap();
        let names = parse_property_set_names_file(&path, "hint").expect("valid UTF-8 is parsed");
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(names, vec!["Набор_Один", "Набор_Два"]);
    }

    #[test]
    fn resolves_relative_ifc_config_and_property_sets_from_preset_folder() {
        let dir = make_temp_test_dir("rel");
        let sub = dir.join("presets");
        fs::create_dir_all(&sub).unwrap();
        fs::write(
            dir.join("psets.txt"),
            "# comment\nPropertySet:\tCustom_Set\tI\tIfcWall\n\tParamA\tText\tParamA\n",
        )
        .unwrap();
        fs::write(
            sub.join("ifc_cfg.json"),
            r#"{"IFCVersion": 25, "ExportUserDefinedPsets": true, "ExportUserDefinedPsetsFileName": "C:\\missing\\old.txt"}"#,
        )
        .unwrap();
        let preset_path = sub.join("preset.json");
        let preset = json!({
            "preset_version": "0.1",
            "out_dir": "./out",
            "formats": {
                "ifc": {
                    "configuration": "./ifc_cfg.json",
                    "property_sets": "../psets.txt",
                    "options": {
                        "ExportBaseQuantities": true
                    }
                }
            }
        });
        fs::write(&preset_path, serde_json::to_string_pretty(&preset).unwrap()).unwrap();

        let opts = default_opts(Some(&preset_path));
        let params = build_export_params(&opts).expect("preset with valid relative IFC files should pass");
        let _ = fs::remove_dir_all(&dir);

        let cfg_str = params["formats"]["ifc"]["configuration"].as_str().unwrap();
        let ps_str = params["formats"]["ifc"]["property_sets"].as_str().unwrap();
        assert!(Path::new(cfg_str).is_absolute());
        assert!(Path::new(ps_str).is_absolute());
        assert!(cfg_str.ends_with("ifc_cfg.json"));
        assert!(ps_str.ends_with("psets.txt"));
        assert_eq!(params["formats"]["ifc"]["options"]["ExportBaseQuantities"], Value::Bool(true));
    }

    #[test]
    fn rejects_missing_ifc_files_and_missing_config_psets_with_exit_code_2() {
        let dir = make_temp_test_dir("errs");

        // 1. Missing configuration
        let p1 = dir.join("p1.json");
        fs::write(
            &p1,
            serde_json::to_string(&json!({
                "out_dir": "./out",
                "formats": { "ifc": { "configuration": "./missing.json" } }
            }))
            .unwrap(),
        )
        .unwrap();
        let err1 = build_export_params(&default_opts(Some(&p1))).unwrap_err();
        assert_eq!(err1.exit_code, crate::errors::EXIT_VALIDATION_OR_DIFF);
        assert_eq!(err1.code, "IFC_CONFIG_NOT_FOUND");
        assert!(err1.hint.is_some());

        // 2. Property sets file without PropertySet: line
        fs::write(dir.join("bad_psets.txt"), "# header only\n\tParam\tText\tParam\n").unwrap();
        let p2 = dir.join("p2.json");
        fs::write(
            &p2,
            serde_json::to_string(&json!({
                "out_dir": "./out",
                "formats": { "ifc": { "property_sets": "./bad_psets.txt" } }
            }))
            .unwrap(),
        )
        .unwrap();
        let err2 = build_export_params(&default_opts(Some(&p2))).unwrap_err();
        assert_eq!(err2.exit_code, crate::errors::EXIT_VALIDATION_OR_DIFF);
        assert_eq!(err2.code, "IFC_PSETS_INVALID");

        // 3. Missing property set file referenced inside configuration (no property_sets override)
        fs::write(
            dir.join("cfg_bad_pset.json"),
            r#"{"ExportUserDefinedPsets": true, "ExportUserDefinedPsetsFileName": "missing_inside_cfg.txt"}"#,
        )
        .unwrap();
        let p3 = dir.join("p3.json");
        fs::write(
            &p3,
            serde_json::to_string(&json!({
                "out_dir": "./out",
                "formats": { "ifc": { "configuration": "./cfg_bad_pset.json" } }
            }))
            .unwrap(),
        )
        .unwrap();
        let err3 = build_export_params(&default_opts(Some(&p3))).unwrap_err();
        assert_eq!(err3.exit_code, crate::errors::EXIT_VALIDATION_OR_DIFF);
        assert_eq!(err3.code, "IFC_PSETS_NOT_FOUND");
        assert!(err3.hint.as_deref().unwrap_or("").contains("formats.ifc.property_sets"));

        // 4. Disabled IFC format skips validation of missing files
        let p4 = dir.join("p4.json");
        fs::write(
            &p4,
            serde_json::to_string(&json!({
                "out_dir": "./out",
                "formats": { "ifc": { "enabled": false, "configuration": "./missing.json" } }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(build_export_params(&default_opts(Some(&p4))).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn supports_wrapped_ifc_configuration_and_plan_details() {
        let dir = make_temp_test_dir("wrapped");
        fs::write(dir.join("sets.txt"), "PropertySet:\tSet_A\tI\tIfcSite\n\tA\tText\tA\n").unwrap();
        let wrapped = json!({
            "Version": 1,
            "ActiveExportConfigIndex": 0,
            "ExportConfigs": [{
                "Name": "Default",
                "IfcConfig": {
                    "RevitSettingsJson": "{\"IFCVersion\": 23, \"ExportUserDefinedPsets\": true, \"ExportUserDefinedPsetsFileName\": \"C:\\\\missing.txt\"}"
                }
            }]
        });
        fs::write(dir.join("wrapped.json"), serde_json::to_string(&wrapped).unwrap()).unwrap();
        let p = dir.join("preset.json");
        fs::write(
            &p,
            serde_json::to_string(&json!({
                "out_dir": "./out",
                "formats": {
                    "ifc": {
                        "configuration": "./wrapped.json",
                        "property_sets": "./sets.txt"
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(build_export_params(&default_opts(Some(&p))).is_ok());
        let _ = fs::remove_dir_all(&dir);

        let planned_item = json!({
            "format": "ifc",
            "path": "C:/out/model.ifc",
            "version": "IFC4RV",
            "view": "IFC_3D",
            "configuration": "C:/presets/setup.json",
            "property_sets": "C:/presets/sets.txt",
            "property_sets_count": 4
        });
        let lines = format_ifc_item_details(&planned_item, true);
        assert!(lines.iter().any(|l| l.contains("C:/presets/setup.json")));
        assert!(lines.iter().any(|l| l.contains("C:/presets/sets.txt (4 sets)")));
        assert!(lines.iter().any(|l| l.contains("IFC4RV")));
    }
}
