//! CLI entrypoint for `bimmux project` — delegates data models and workspace discovery to `bimmux_workspace`.

use crate::cli_args::{ProjectAction, ProjectArgs};
use bimmux_ir::errors::{CliError, EXIT_OK};
pub use bimmux_workspace::config::{
    default_international_classify_rules, discover_workspace, load_dashboard_yaml,
    DashboardConfig, ProjectConfig, SourceDef, TargetDef, DASHBOARD_SCHEMA_V1, PROJECT_SCHEMA_V1,
};
use bimmux_workspace::issues::IssuesStore;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub fn run_project(args: &ProjectArgs, json_mode: bool) -> Result<u8, CliError> {
    match &args.action {
        ProjectAction::Show { dir } => {
            let start = dir
                .clone()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let ws = discover_workspace(&start)?;
            let out = match ws {
                Some(w) => json!({
                    "ok": true,
                    "found": true,
                    "root": w.root.to_string_lossy(),
                    "project_path": w.project_path.as_ref().map(|p| p.to_string_lossy().to_string()),
                    "dashboard_path": w.dashboard_path.as_ref().map(|p| p.to_string_lossy().to_string()),
                    "issues_path": w.issues_path.as_ref().map(|p| p.to_string_lossy().to_string()),
                    "project": w.project,
                    "dashboard": w.dashboard,
                    "issues_count": w.issues.issues.len(),
                }),
                None => json!({
                    "ok": true,
                    "found": false,
                    "searched_from": start.to_string_lossy(),
                }),
            };
            if json_mode {
                println!("{}", serde_json::to_string(&out).unwrap());
            } else if out["found"].as_bool() == Some(true) {
                println!(
                    "Workspace : {} ({})",
                    out["project"]["name"].as_str().unwrap_or("unnamed"),
                    out["root"].as_str().unwrap_or("")
                );
                if let Some(p) = out["project_path"].as_str() {
                    println!("  project.yaml   : {}", p);
                }
                if let Some(p) = out["dashboard_path"].as_str() {
                    println!("  dashboard.yaml : {}", p);
                }
                if let Some(sp) = out["project"]["shared_params"].as_str() {
                    println!("  shared_params  : {}", sp);
                }
                println!("  issues         : {}", out["issues_count"]);
            } else {
                println!(
                    "No .bimmux/project.yaml found above '{}'. Run `bimmux project init` to scaffold one.",
                    start.display()
                );
            }
            Ok(EXIT_OK)
        }
        ProjectAction::Init {
            dir,
            name,
            source,
            preset,
            force,
        } => {
            let root = dir
                .clone()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let bm_dir = root.join(".bimmux");
            fs::create_dir_all(&bm_dir).map_err(|e| {
                CliError::validation(
                    "PROJECT_INIT_FAILED",
                    format!("Failed to create '{}': {}", bm_dir.display(), e),
                    "Check directory write permissions.",
                    None,
                )
            })?;

            let proj_path = bm_dir.join("project.yaml");
            let dash_path = bm_dir.join("dashboard.yaml");
            let issues_path = bm_dir.join("issues.json");

            if proj_path.exists() && !*force {
                return Err(CliError::validation(
                    "PROJECT_ALREADY_EXISTS",
                    format!("'{}' already exists.", proj_path.display()),
                    "Pass --force to overwrite.",
                    None,
                ));
            }

            let proj_name = name.clone().unwrap_or_else(|| {
                root.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "bimmux-project".to_string())
            });
            let src_file = source.clone().unwrap_or_else(|| "model.ir.json".to_string());
            let ext = Path::new(&src_file)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();
            let run_argv = match ext.as_str() {
                "bimc" | "bimcraft" => vec![
                    "bimmux".to_string(),
                    "bimcraft".to_string(),
                    "read".to_string(),
                    src_file.clone(),
                ],
                "skp" => vec![
                    "bimmux-sketchup".to_string(),
                    "read".to_string(),
                    src_file.clone(),
                ],
                "3dm" => vec![
                    "bimmux-rhino".to_string(),
                    "read".to_string(),
                    src_file.clone(),
                ],
                "ifc" => vec![
                    "bimmux".to_string(),
                    "import".to_string(),
                    "read".to_string(),
                    src_file.clone(),
                    "--include-levels".to_string(),
                    "--psets-to-params".to_string(),
                ],
                _ => Vec::new(),
            };

            let mut sources = BTreeMap::new();
            sources.insert(
                "main".to_string(),
                SourceDef {
                    file: Some(src_file.clone()),
                    watch: vec![src_file],
                    run: run_argv,
                    format: None,
                    ..Default::default()
                },
            );

            let project = ProjectConfig {
                schema: PROJECT_SCHEMA_V1.to_string(),
                name: proj_name,
                sources,
                active: Some("main".to_string()),
                family_map: Some("family-map.yaml".to_string()),
                target: Some(TargetDef {
                    revit: Some("2026".to_string()),
                    doc: None,
                    mode: "read_only".to_string(),
                    apply_args: vec!["--fallback-types".to_string()],
                }),
                classify: default_international_classify_rules(),
                ..Default::default()
            };

            let dashboard = DashboardConfig {
                schema: DASHBOARD_SCHEMA_V1.to_string(),
                preset: Some(preset.clone()),
                story_height_mm: Some(3000.0),
                metrics: BTreeMap::new(),
                layout: Vec::new(),
                ..Default::default()
            };

            let issues = IssuesStore::new_empty();

            let proj_yaml = format!(
                "# bimmux workspace config (hand-edited; Cockpit preserves this file)\n{}",
                serde_yaml_ng::to_string(&project).unwrap()
            );
            fs::write(&proj_path, proj_yaml).map_err(|e| {
                CliError::validation("PROJECT_WRITE_FAILED", e.to_string(), "", None)
            })?;

            if !dash_path.exists() || *force {
                let dash_yaml = format!(
                    "# bimmux Cockpit dashboard (editable via UI or text; default preset: {})\n{}",
                    preset,
                    serde_yaml_ng::to_string(&dashboard).unwrap()
                );
                fs::write(&dash_path, dash_yaml).map_err(|e| {
                    CliError::validation("DASHBOARD_WRITE_FAILED", e.to_string(), "", None)
                })?;
            }
            if !issues_path.exists() || *force {
                fs::write(
                    &issues_path,
                    serde_json::to_string_pretty(&issues).unwrap() + "\n",
                )
                .map_err(|e| {
                    CliError::validation("ISSUES_WRITE_FAILED", e.to_string(), "", None)
                })?;
            }

            let out = json!({
                "ok": true,
                "root": root.to_string_lossy(),
                "project_path": proj_path.to_string_lossy(),
                "dashboard_path": dash_path.to_string_lossy(),
                "issues_path": issues_path.to_string_lossy(),
                "preset": preset,
            });
            if json_mode {
                println!("{}", serde_json::to_string(&out).unwrap());
            } else {
                println!("Initialized bimmux workspace in '{}':", bm_dir.display());
                println!("  .bimmux/project.yaml   (sources, classify, target=read_only)");
                println!("  .bimmux/dashboard.yaml (preset={})", preset);
                println!("  .bimmux/issues.json    (BCF-compatible 3D tickets)");
            }
            Ok(EXIT_OK)
        }
    }
}
