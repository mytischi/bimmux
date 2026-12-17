use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;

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

pub fn build_export_params(opts: &ExportCliOpts<'_>) -> Result<Value, String> {
    let mut root: Map<String, Value> = if let Some(prof_path) = opts.profile {
        load_profile_map(prof_path)?
    } else {
        Map::new()
    };

    // Validate shared schema/export-preset.v0.1.json contract fields when present
    if let Some(pv) = root.get("preset_version") {
        let ver = pv
            .as_str()
            .ok_or_else(|| "Invalid 'preset_version': expected string '0.1'.".to_string())?;
        if ver != "0.1" {
            return Err(format!(
                "Unsupported export preset_version '{}'; expected '0.1'.",
                ver
            ));
        }
    }
    if let Some(prod) = root.get("producer") {
        let p = prod
            .as_str()
            .ok_or_else(|| "Invalid 'producer': expected 'bimpipe' or 'bimplot'.".to_string())?;
        if !p.eq_ignore_ascii_case("bimpipe") && !p.eq_ignore_ascii_case("bimplot") {
            return Err(format!(
                "Unsupported export preset producer '{}'; expected 'bimpipe' or 'bimplot'.",
                p
            ));
        }
    }

    // Output directory
    if let Some(out) = opts.out {
        let abs = abs_path_str(out);
        root.insert("out_dir".into(), Value::String(abs));
    } else if let Some(existing) = root.get("out_dir").and_then(Value::as_str).map(|s| s.to_string()) {
        if !Path::new(&existing).is_absolute() {
            let base = opts
                .profile
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            root.insert("out_dir".into(), Value::String(base.join(&existing).to_string_lossy().to_string()));
        }
    } else {
        return Err("Missing output directory: pass --out <dir> or set out_dir in --profile.".into());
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
                other => return Err(format!("Unsupported export format '{}'. Expected: pdf, dwg, png, jpg, tiff, csv, ifc, nwc, dwf.", other)),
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

    if let Some(nv) = opts.nwc_view {
        let nwc = ensure_object(formats, "nwc");
        nwc.insert("view".into(), Value::String(nv.to_string()));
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

fn load_profile_map(path: &Path) -> Result<Map<String, Value>, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("Failed reading profile '{}': {}", path.display(), e))?;
    let val: Value = if path.extension().and_then(|s| s.to_str()).map(|e| e.eq_ignore_ascii_case("json")).unwrap_or(false) {
        serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON profile '{}': {}", path.display(), e))?
    } else {
        serde_yaml_ng::from_str(&raw).map_err(|e| format!("Invalid YAML profile '{}': {}", path.display(), e))?
    };
    val.as_object()
        .cloned()
        .ok_or_else(|| format!("Export profile '{}' root must be a YAML/JSON object.", path.display()))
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
            "bimpipe_bimplot_preset_{}.json",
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
}
