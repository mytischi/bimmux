//! `.bimmux/` workspace configuration: `project.yaml`, `dashboard.yaml`, and BCF-compatible `issues.json`.
//!
//! Design split (ARC-70 Council):
//! - `.bimmux/project.yaml`: hand-written by architects/engineers (sources, baseline, target, classify, checks, controls).
//!   Cockpit never rewrites it automatically so manual YAML comments stay intact.
//! - `.bimmux/dashboard.yaml`: UI-owned or hand-written dashboard spec (metrics, formulas, thresholds, layout).
//! - `.bimmux/issues.json`: Git-friendly review tickets linked to `element_keys[]` and `camera_state` (BCF 2.1 exportable).

use crate::cli_args::{ProjectAction, ProjectArgs};
use crate::errors::{CliError, EXIT_OK};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const PROJECT_SCHEMA_V1: &str = "bimmux.project/1";
pub const DASHBOARD_SCHEMA_V1: &str = "bimmux.dashboard/1";
pub const ISSUES_SCHEMA_V1: &str = "bimmux.issues/1";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectConfig {
    #[serde(default = "default_project_schema")]
    pub schema: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extends: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, SourceDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<BaselineDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family_map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controls: Option<ControlsDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub classify: Vec<ClassifyRule>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub checks: BTreeMap<String, CheckDef>,
}

fn default_project_schema() -> String {
    PROJECT_SCHEMA_V1.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SourceDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watch: Vec<String>,
    /// Strict argv[] array (never a shell string) for producer adapters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BaselineDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TargetDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    #[serde(default = "default_target_mode")]
    pub mode: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apply_args: Vec<String>,
}

fn default_target_mode() -> String {
    "read_only".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ControlsDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ClassifyRule {
    pub class: String,
    #[serde(default, rename = "match")]
    pub matcher: ElementMatcher,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ElementMatcher {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StringOrList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<StringOrList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<StringOrList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<StringOrList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<StringOrList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<StringOrList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<StringOrList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storey: Option<StringOrList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structural: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, StringOrList>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StringOrList {
    One(String),
    Many(Vec<String>),
}

impl StringOrList {
    pub fn as_slice(&self) -> Vec<&str> {
        match self {
            StringOrList::One(s) => vec![s.as_str()],
            StringOrList::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CheckDef {
    #[serde(default)]
    pub run: Vec<String>,
    #[serde(default = "default_on_manual")]
    pub on: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u64>,
}

fn default_on_manual() -> String {
    "manual".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DashboardConfig {
    #[serde(default = "default_dashboard_schema")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub story_height_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metrics: BTreeMap<String, MetricSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layout: Vec<TileLayout>,
}

fn default_dashboard_schema() -> String {
    DASHBOARD_SCHEMA_V1.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MetricSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Declarative aggregation: sum | count | min | max | avg | distinct
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agg: Option<String>,
    /// Quantity field: area_plan | area_elevation_gross | area_elevation_net | area_surface |
    /// opening_area | volume | length | height | count | param:<Name>
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub filter: Option<ElementMatcher>,
    /// Optional breakdown dimension: storey | level | kind | class | type_name | category | layer | param:<Name>
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// Optional numeric parameter multiplier applied per element (e.g. balcony/loggia reduction coeff, defaults to 1.0)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coeff_param: Option<String>,
    /// Arithmetic formula over other metric IDs (Tier (b))
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    /// External Unix argv[] command (Tier (c), requires --exec / trust gate)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run: Vec<String>,
    /// Optional diagnostic code & JSON metric key to pick from external filter output
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn_below: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn_above: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TileLayout {
    pub tile: String,
    #[serde(default = "default_tile_size")]
    pub size: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub show: Vec<String>,
}

fn default_tile_size() -> String {
    "1x1".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IssuesStore {
    #[serde(default = "default_issues_schema")]
    pub schema: String,
    #[serde(default)]
    pub issues: Vec<IssueTicket>,
}

fn default_issues_schema() -> String {
    ISSUES_SCHEMA_V1.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IssueTicket {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_issue_status")]
    pub status: String,
    #[serde(default = "default_issue_priority")]
    pub priority: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub element_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_state: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_box: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clash_id: Option<String>,
    #[serde(default)]
    pub comments: Vec<IssueComment>,
}

fn default_issue_status() -> String {
    "open".to_string()
}

fn default_issue_priority() -> String {
    "medium".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IssueComment {
    pub id: String,
    pub author: String,
    pub created_at: String,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct DiscoveredWorkspace {
    pub root: PathBuf,
    pub project_path: Option<PathBuf>,
    pub dashboard_path: Option<PathBuf>,
    pub issues_path: Option<PathBuf>,
    pub project: ProjectConfig,
    pub dashboard: Option<DashboardConfig>,
    pub issues: IssuesStore,
}

/// Walk upward from `start` (file or dir) to locate `.bimmux/project.yaml` or `.bimmux/dashboard.yaml`.
pub fn discover_workspace(start: &Path) -> Result<Option<DiscoveredWorkspace>, CliError> {
    let start_dir = if start.is_file() {
        start.parent().unwrap_or(start)
    } else {
        start
    };
    let mut cur = fs::canonicalize(start_dir).unwrap_or_else(|_| start_dir.to_path_buf());
    loop {
        let bm_dir = cur.join(".bimmux");
        let proj_p = bm_dir.join("project.yaml");
        let dash_p = bm_dir.join("dashboard.yaml");
        let iss_p = bm_dir.join("issues.json");
        if proj_p.is_file() || dash_p.is_file() {
            let project = if proj_p.is_file() {
                load_project_yaml(&proj_p)?
            } else {
                ProjectConfig {
                    schema: PROJECT_SCHEMA_V1.to_string(),
                    name: cur
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "project".to_string()),
                    ..Default::default()
                }
            };
            let dashboard = if dash_p.is_file() {
                Some(load_dashboard_yaml(&dash_p)?)
            } else {
                None
            };
            let issues = if iss_p.is_file() {
                load_issues_json(&iss_p)?
            } else {
                IssuesStore {
                    schema: ISSUES_SCHEMA_V1.to_string(),
                    issues: Vec::new(),
                }
            };
            return Ok(Some(DiscoveredWorkspace {
                root: cur,
                project_path: proj_p.is_file().then_some(proj_p),
                dashboard_path: dash_p.is_file().then_some(dash_p),
                issues_path: iss_p.is_file().then_some(iss_p),
                project,
                dashboard,
                issues,
            }));
        }
        if !cur.pop() {
            break;
        }
    }
    Ok(None)
}

pub fn load_project_yaml(path: &Path) -> Result<ProjectConfig, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::validation(
            "PROJECT_YAML_READ_FAILED",
            format!("Failed to read '{}': {}", path.display(), e),
            "Check file path and read permissions.",
            None,
        )
    })?;
    serde_yaml_ng::from_str::<ProjectConfig>(&raw).map_err(|e| {
        CliError::validation(
            "PROJECT_YAML_INVALID",
            format!("Invalid project YAML '{}': {}", path.display(), e),
            "Fix YAML syntax in .bimmux/project.yaml.",
            None,
        )
    })
}

pub fn load_dashboard_yaml(path: &Path) -> Result<DashboardConfig, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::validation(
            "DASHBOARD_YAML_READ_FAILED",
            format!("Failed to read '{}': {}", path.display(), e),
            "Check file path and read permissions.",
            None,
        )
    })?;
    serde_yaml_ng::from_str::<DashboardConfig>(&raw).map_err(|e| {
        CliError::validation(
            "DASHBOARD_YAML_INVALID",
            format!("Invalid dashboard YAML '{}': {}", path.display(), e),
            "Fix YAML syntax in .bimmux/dashboard.yaml.",
            None,
        )
    })
}

pub fn load_issues_json(path: &Path) -> Result<IssuesStore, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::validation(
            "ISSUES_JSON_READ_FAILED",
            format!("Failed to read '{}': {}", path.display(), e),
            "Check file path and read permissions.",
            None,
        )
    })?;
    serde_json::from_str::<IssuesStore>(&raw).map_err(|e| {
        CliError::validation(
            "ISSUES_JSON_INVALID",
            format!("Invalid issues JSON '{}': {}", path.display(), e),
            "Fix JSON syntax in .bimmux/issues.json.",
            None,
        )
    })
}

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
            };

            let issues = IssuesStore {
                schema: ISSUES_SCHEMA_V1.to_string(),
                issues: Vec::new(),
            };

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
                .map_err(|e| CliError::validation("ISSUES_WRITE_FAILED", e.to_string(), "", None))?;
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

/// Neutral, international (ISO 9836 / IPMS-aligned) default classification rules.
/// Zero hardcoded national/studio presets; users may extend or override via `.bimmux/project.yaml`.
pub fn default_international_classify_rules() -> Vec<ClassifyRule> {
    vec![
        ClassifyRule {
            class: "site".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("toposolid".to_string())),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "site".to_string(),
            matcher: ElementMatcher {
                type_name: Some(StringOrList::Many(vec![
                    "Asphalt*".to_string(),
                    "Gravel*".to_string(),
                    "Pavement*".to_string(),
                    "Site*".to_string(),
                    "Plinth*".to_string(),
                    "Landscape*".to_string(),
                    "Sidewalk*".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "site".to_string(),
            matcher: ElementMatcher {
                name: Some(StringOrList::Many(vec![
                    "*Asphalt*".to_string(),
                    "*Gravel*".to_string(),
                    "*Tree*".to_string(),
                    "*Planting*".to_string(),
                    "*Site*".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "roof".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("roof".to_string())),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "roof".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("floor".to_string())),
                type_name: Some(StringOrList::Many(vec![
                    "*Roof*".to_string(),
                    "*Parapet*".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "finish_floor".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("floor".to_string())),
                type_name: Some(StringOrList::Many(vec![
                    "*Finish*".to_string(),
                    "*Screed*".to_string(),
                    "*Tile*".to_string(),
                    "*Parquet*".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "gfa_slab".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("floor".to_string())),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "glazing".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::Many(vec![
                    "window".to_string(),
                    "curtain_wall".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "glazing".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::Many(vec![
                    "OST_Windows".to_string(),
                    "Windows".to_string(),
                    "OST_CurtainWallPanels".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "door".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("door".to_string())),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "door".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::Many(vec![
                    "OST_Doors".to_string(),
                    "Doors".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "interior_wall".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("wall".to_string())),
                type_name: Some(StringOrList::Many(vec![
                    "*Interior*".to_string(),
                    "*Partition*".to_string(),
                    "*Internal*".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "facade".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("wall".to_string())),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "room".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::Many(vec![
                    "room".to_string(),
                    "area".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "structure".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::Many(vec![
                    "column".to_string(),
                    "beam".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "mep".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::Many(vec![
                    "pipe".to_string(),
                    "duct".to_string(),
                    "conduit".to_string(),
                    "cable_tray".to_string(),
                    "mep_equipment".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "ceiling".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("ceiling".to_string())),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "parking".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::Many(vec![
                    "OST_Parking".to_string(),
                    "Parking".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "massing".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("mass".to_string())),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "site".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::Many(vec![
                    "property_line".to_string(),
                    "site_boundary".to_string(),
                ])),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "interior_fixture".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::Many(vec![
                    "OST_Furniture".to_string(),
                    "OST_Casework".to_string(),
                    "OST_PlumbingFixtures".to_string(),
                    "OST_LightingFixtures".to_string(),
                    "OST_SpecialtyEquipment".to_string(),
                    "Furniture".to_string(),
                    "Casework".to_string(),
                ])),
                ..Default::default()
            },
        },
    ]
}
