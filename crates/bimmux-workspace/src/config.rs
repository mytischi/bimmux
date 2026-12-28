//! Shared `.bimmux/project.yaml` and `.bimmux/dashboard.yaml` data models & loaders.

use crate::issues::{load_issues_json, IssuesStore};
use bimmux_ir::errors::CliError;
use bimmux_ir::paths::clean_windows_path;
use serde::{Deserialize, Serialize};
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loaded: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<BaselineDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family_map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_params: Option<String>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discipline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<usize>,
    #[serde(default, skip_serializing_if = "is_zero_offset")]
    pub offset_mm: [f64; 3],
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub rotation_deg: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_rgb: Option<[u8; 3]>,
}

fn is_zero_f64(v: &f64) -> bool {
    v.abs() < 1e-9
}

fn is_zero_offset(v: &[f64; 3]) -> bool {
    v[0].abs() < 1e-9 && v[1].abs() < 1e-9 && v[2].abs() < 1e-9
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

/// The only `target.mode` value that permits writes. Everything else (the `read_only` default,
/// `plan_only`, a typo) blocks them.
pub const TARGET_MODE_WRITABLE: &str = "writable";

/// A `.bimmux/project.yaml` whose `target.mode` forbids writing to Revit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetWriteBlock {
    pub project_path: PathBuf,
    pub mode: String,
}

/// Locate the nearest `.bimmux/project.yaml` at or above `start` (file or directory).
/// An empty `start` means the current directory.
pub fn find_project_yaml(start: &Path) -> Option<PathBuf> {
    let start = if start.as_os_str().is_empty() {
        Path::new(".")
    } else {
        start
    };
    let abs = fs::canonicalize(start)
        .or_else(|_| std::path::absolute(start))
        .unwrap_or_else(|_| start.to_path_buf());
    let mut cur = clean_windows_path(&abs);
    if cur.is_file() {
        cur.pop();
    }
    let data_dir = clean_windows_path(&bimmux_ir::errors::bimmux_data_dir());
    loop {
        let bm_dir = cur.join(".bimmux");
        let proj = bm_dir.join("project.yaml");
        if bm_dir != data_dir && proj.is_file() {
            return Some(proj);
        }
        if !cur.pop() {
            return None;
        }
    }
}

/// Check the workspaces around every path in `starts` and return the first one that forbids writes.
/// A project without a `target:` section does not restrict writes (same rule as Cockpit).
/// An unreadable or invalid `project.yaml` is an error, so a broken file never unlocks a model.
pub fn find_target_write_block(starts: &[&Path]) -> Result<Option<TargetWriteBlock>, CliError> {
    for start in starts {
        let Some(project_path) = find_project_yaml(start) else {
            continue;
        };
        let Some(target) = load_project_yaml(&project_path)?.target else {
            continue;
        };
        let mode = target.mode.trim();
        if !mode.eq_ignore_ascii_case(TARGET_MODE_WRITABLE) {
            let mode = if mode.is_empty() {
                default_target_mode()
            } else {
                mode.to_string()
            };
            return Ok(Some(TargetWriteBlock { project_path, mode }));
        }
    }
    Ok(None)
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
    pub source: Option<StringOrList>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub above_grade: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, StringOrList>,
    /// Exclusion matcher (single object or OR-list of matchers). Elements matching any
    /// non-empty entry in `not` (alias `exclude`) are rejected.
    #[serde(default, alias = "exclude", skip_serializing_if = "Option::is_none")]
    pub not: Option<MatcherOrList>,
}

impl ElementMatcher {
    pub fn is_empty(&self) -> bool {
        self.source.is_none()
            && self.kind.is_none()
            && self.category.is_none()
            && self.class.is_none()
            && self.type_name.is_none()
            && self.name.is_none()
            && self.layer.is_none()
            && self.level.is_none()
            && self.storey.is_none()
            && self.structural.is_none()
            && self.params.is_empty()
            && self.not.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MatcherOrList {
    One(Box<ElementMatcher>),
    Many(Vec<ElementMatcher>),
}

impl MatcherOrList {
    pub fn as_slice(&self) -> Vec<&ElementMatcher> {
        match self {
            MatcherOrList::One(m) => vec![m.as_ref()],
            MatcherOrList::Many(v) => v.iter().collect(),
        }
    }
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
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extends: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub story_height_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hide: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metrics: BTreeMap<String, MetricSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layout: Vec<TileLayout>,
}

/// Summary of one reusable local preset YAML file in `user_presets_dir()`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPresetInfo {
    /// Reference string usable in `preset:` / `extends:` / `--preset`, e.g. `"user:housing"`.
    #[serde(rename = "ref")]
    pub ref_id: String,
    pub slug: String,
    pub title: String,
    pub path: String,
    pub count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Resolve the local user presets directory (`BIMMUX_PRESETS_DIR` override or `<bimmux_data_dir>/presets`).
pub fn user_presets_dir() -> PathBuf {
    if let Ok(raw) = std::env::var("BIMMUX_PRESETS_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return clean_windows_path(&PathBuf::from(trimmed));
        }
    }
    clean_windows_path(&bimmux_ir::errors::bimmux_data_dir().join("presets"))
}

/// Validate a user preset slug (`[a-z0-9_-]+`, rejecting Windows reserved device names).
pub fn is_valid_preset_slug(slug: &str) -> bool {
    if slug.is_empty() || slug.len() > 64 {
        return false;
    }
    if !slug
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return false;
    }
    const RESERVED: &[&str] = &[
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
        "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];
    !RESERVED.contains(&slug)
}

/// Resolve `<presets_dir>/<slug>.dashboard.yaml`, validating slug & containment.
pub fn resolve_user_preset_path(slug: &str) -> Result<PathBuf, CliError> {
    let clean = slug.trim().to_lowercase();
    if !is_valid_preset_slug(&clean) {
        return Err(CliError::validation(
            "INVALID_PRESET_SLUG",
            format!("Invalid preset slug '{}': use [a-z0-9_-]+ only.", slug),
            "Choose a lowercase slug with letters, digits, '-' or '_'.",
            None,
        ));
    }
    let dir = user_presets_dir();
    Ok(dir.join(format!("{}.dashboard.yaml", clean)))
}

/// Write UTF-8 text atomically via a sibling temp file + rename so watchers never see half-written YAML.
pub fn atomic_write_text(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating '{}': {}", parent.display(), e))?;
    }
    let tmp = path.with_extension(format!(
        "tmp.{}.{}",
        std::process::id(),
        bimmux_ir::errors::now_ms()
    ));
    fs::write(&tmp, content).map_err(|e| format!("Failed writing temp '{}': {}", tmp.display(), e))?;
    if let Err(e) = fs::rename(&tmp, path) {
        // Fallback overwrite on Windows when target is momentarily open
        let write_res = fs::write(path, content);
        let _ = fs::remove_file(&tmp);
        write_res.map_err(|e2| format!("Failed saving '{}' ({}; {})", path.display(), e, e2))?;
    }
    Ok(())
}

/// Enumerate all `*.dashboard.yaml` files in `user_presets_dir()`.
/// Invalid YAML files are included with `error: Some(...)` so the UI can surface parse issues cleanly.
pub fn list_user_presets() -> Vec<UserPresetInfo> {
    let dir = user_presets_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let fname = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let Some(raw_slug) = fname.strip_suffix(".dashboard.yaml") else {
            continue;
        };
        let slug = raw_slug.to_lowercase();
        if !is_valid_preset_slug(&slug) {
            continue;
        }
        let clean_p = clean_windows_path(&path);
        match load_dashboard_yaml(&clean_p) {
            Ok(cfg) => {
                let title = cfg
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| slug.replace(['-', '_'], " "));
                out.push(UserPresetInfo {
                    ref_id: format!("user:{}", slug),
                    slug,
                    title,
                    path: clean_p.to_string_lossy().to_string(),
                    count: cfg.metrics.len(),
                    error: None,
                });
            }
            Err(e) => {
                out.push(UserPresetInfo {
                    ref_id: format!("user:{}", slug),
                    slug: slug.clone(),
                    title: slug.replace(['-', '_'], " "),
                    path: clean_p.to_string_lossy().to_string(),
                    count: 0,
                    error: Some(e.message.clone()),
                });
            }
        }
    }
    out.sort_by_key(|a| a.title.to_lowercase());
    out
}

/// Save a sanitized reusable local preset to `<user_presets_dir>/<slug>.dashboard.yaml`.
/// Strips project-specific `metrics_source_id` and any `run:` external commands for safety.
pub fn save_user_preset(
    slug: &str,
    title: Option<String>,
    mut cfg: DashboardConfig,
    overwrite: bool,
) -> Result<UserPresetInfo, CliError> {
    let clean_slug = slug.trim().to_lowercase();
    let path = resolve_user_preset_path(&clean_slug)?;
    if path.exists() && !overwrite {
        return Err(CliError::validation(
            "PRESET_ALREADY_EXISTS",
            format!("Preset 'user:{}' already exists.", clean_slug),
            "Pass overwrite=true or choose another slug.",
            None,
        ));
    }
    cfg.schema = DASHBOARD_SCHEMA_V1.to_string();
    cfg.title = title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| cfg.title.take())
        .or_else(|| Some(clean_slug.replace(['-', '_'], " ")));
    cfg.metrics_source_id = None;
    for spec in cfg.metrics.values_mut() {
        spec.run.clear();
    }
    if cfg.preset.is_none() && cfg.extends.is_empty() {
        cfg.preset = Some("none".to_string());
    }
    let yaml_body = serde_yaml_ng::to_string(&cfg).map_err(|e| {
        CliError::validation(
            "PRESET_SERIALIZE_FAILED",
            format!("Failed serializing preset '{}': {}", clean_slug, e),
            "Check metric definitions.",
            None,
        )
    })?;
    let header = format!(
        "# bimmux local metric preset (user:{})\n",
        clean_slug
    );
    atomic_write_text(&path, &format!("{}{}", header, yaml_body)).map_err(|e| {
        CliError::validation("PRESET_WRITE_FAILED", e, "Check presets directory permissions.", None)
    })?;

    Ok(UserPresetInfo {
        ref_id: format!("user:{}", clean_slug),
        slug: clean_slug,
        title: cfg.title.unwrap_or_default(),
        path: clean_windows_path(&path).to_string_lossy().to_string(),
        count: cfg.metrics.len(),
        error: None,
    })
}

/// Delete a reusable local preset file from `user_presets_dir()`.
pub fn delete_user_preset(slug: &str) -> Result<PathBuf, CliError> {
    let clean_slug = slug.trim().to_lowercase();
    let path = resolve_user_preset_path(&clean_slug)?;
    if !path.is_file() {
        return Err(CliError::validation(
            "PRESET_NOT_FOUND",
            format!("Local preset 'user:{}' does not exist.", clean_slug),
            "Check available presets in the presets directory.",
            None,
        ));
    }
    fs::remove_file(&path).map_err(|e| {
        CliError::validation(
            "PRESET_DELETE_FAILED",
            format!("Failed removing '{}': {}", path.display(), e),
            "Check file permissions.",
            None,
        )
    })?;
    Ok(path)
}

fn default_dashboard_schema() -> String {
    DASHBOARD_SCHEMA_V1.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MetricSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<StringOrList>,
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub filter: Option<ElementMatcher>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coeff_param: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run: Vec<String>,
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
    let data_dir = clean_windows_path(&bimmux_ir::errors::bimmux_data_dir());
    let mut cur = clean_windows_path(&fs::canonicalize(start_dir).unwrap_or_else(|_| start_dir.to_path_buf()));
    loop {
        let bm_dir = cur.join(".bimmux");
        // Skip global user data directory (~/.bimmux on Unix) during workspace discovery
        if bm_dir != data_dir {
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
                    IssuesStore::new_empty()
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

/// Neutral, international (ISO 9836 / IPMS-aligned) default classification rules.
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
                category: Some(StringOrList::Many(vec![
                    "OST_Site".to_string(),
                    "OST_Toposolid".to_string(),
                ])),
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
                category: Some(StringOrList::One("OST_Roofs".to_string())),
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
            class: "roof".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::One("OST_Floors".to_string())),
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
            class: "finish_floor".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::One("OST_Floors".to_string())),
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
            class: "gfa_slab".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::One("OST_Floors".to_string())),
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
            class: "interior_wall".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::One("OST_Walls".to_string())),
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
            class: "facade".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::One("OST_Walls".to_string())),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "room".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("room".to_string())),
                ..Default::default()
            },
        },
        ClassifyRule {
            class: "area_zone".to_string(),
            matcher: ElementMatcher {
                kind: Some(StringOrList::One("area".to_string())),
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
            class: "structure".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::Many(vec![
                    "OST_Columns".to_string(),
                    "OST_StructuralColumns".to_string(),
                    "OST_StructuralFraming".to_string(),
                    "OST_StructuralFoundation".to_string(),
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
            class: "mep".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::Many(vec![
                    "OST_PipeCurves".to_string(),
                    "OST_DuctCurves".to_string(),
                    "OST_CableTray".to_string(),
                    "OST_Conduit".to_string(),
                    "OST_MechanicalEquipment".to_string(),
                    "OST_ElectricalEquipment".to_string(),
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
            class: "ceiling".to_string(),
            matcher: ElementMatcher {
                category: Some(StringOrList::One("OST_Ceilings".to_string())),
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

#[cfg(test)]
mod target_mode_tests {
    use super::*;

    fn temp_workspace(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_target_mode_{}_{}_{}",
            tag,
            std::process::id(),
            bimmux_ir::errors::now_ms()
        ));
        fs::create_dir_all(dir.join(".bimmux")).unwrap();
        fs::create_dir_all(dir.join("models")).unwrap();
        dir
    }

    fn write_project(root: &Path, body: &str) {
        fs::write(
            root.join(".bimmux").join("project.yaml"),
            format!("schema: bimmux.project/1\nname: test\n{body}"),
        )
        .unwrap();
    }

    #[test]
    fn only_writable_target_mode_allows_writes() {
        let dir = temp_workspace("modes");
        let nested = dir.join("models");
        let block = |body: &str| {
            write_project(&dir, body);
            find_target_write_block(&[&nested]).unwrap()
        };

        for body in [
            "target:\n  mode: read_only\n",
            "target:\n  mode: plan_only\n",
            "target:\n  mode: writeable\n",
            "target:\n  mode: ''\n",
            "target:\n  revit: '2026'\n",
        ] {
            let blocked = block(body).unwrap_or_else(|| panic!("must block: {body:?}"));
            assert!(blocked.project_path.ends_with("project.yaml"));
            assert!(!blocked.mode.is_empty());
        }
        assert_eq!(block("target:\n  mode: writable\n"), None);
        assert_eq!(block("target:\n  mode: ' Writable '\n"), None);
        assert_eq!(block(""), None, "no target section does not restrict writes");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn any_protected_start_blocks_and_broken_yaml_is_an_error() {
        let open = temp_workspace("open");
        let locked = temp_workspace("locked");
        write_project(&open, "target:\n  mode: writable\n");
        write_project(&locked, "target:\n  mode: read_only\n");

        // Missing files still resolve to the workspace around them.
        let blocked = find_target_write_block(&[&open, &locked.join("models/new.ir.json")])
            .unwrap()
            .expect("second start is read_only");
        assert_eq!(blocked.mode, "read_only");

        // A nested workspace with only a dashboard does not hide the parent's project.yaml.
        let sub = locked.join("models");
        fs::create_dir_all(sub.join(".bimmux")).unwrap();
        fs::write(sub.join(".bimmux").join("dashboard.yaml"), "preset: none\n").unwrap();
        assert!(find_target_write_block(&[&sub]).unwrap().is_some());

        write_project(&open, "target: [not, a, mapping\n");
        let err = find_target_write_block(&[&open]).unwrap_err();
        assert_eq!(err.code, "PROJECT_YAML_INVALID");

        let _ = fs::remove_dir_all(&open);
        let _ = fs::remove_dir_all(&locked);
    }
}
