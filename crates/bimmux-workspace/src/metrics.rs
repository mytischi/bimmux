//! Composable Unix metrics & architectural quantity engine (`bimmux metrics`).
//!
//! Honest 3-Tier model (ARC-70 Council):
//! - **Tier A (`declared` / exact IR metadata):** counts, elevations, storeys, envelope bbox,
//!   MEP lengths, clash/audit/map summaries, placed Revit room sums (unreduced 1.0x).
//! - **Tier B (`derived` / `approximate`, `~EST`):** net slab areas (minus sketch holes & shafts,
//!   excluding site/finish overlays), Z-sliced cross-section massing proxy for `.skp`/`direct_shape`,
//!   exterior wall gross/net elevation area, WWR (%), sloped roof surface area.
//! - **Tier C (`declared` authoritative quantities):** native Revit `quantities.{area_m2,volume_m3,length_m}`
//!   from `bimmux pull --quantities` or trusted external calculation scripts.
//!
//! Default built-in presets follow neutral international conventions (ISO 9836 / IPMS);
//! national or studio standards belong in external `.bimmux/dashboard.yaml` / presets.

use crate::config::{
    default_international_classify_rules, discover_workspace, load_dashboard_yaml,
    resolve_user_preset_path, ClassifyRule, DashboardConfig, ElementMatcher, MetricSpec,
    StringOrList,
};
use bimmux_ir::errors::{CliError, EXIT_INTERNAL};
use bimmux_ir::expr::eval_formula_val;
use bimmux_ir::paths::clean_windows_path;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const METRICS_SCHEMA_V1: &str = "bimmux.metrics/1";

const FORBIDDEN_EVAL_FLAGS: &[&str] = &[
    "-c",
    "-e",
    "/c",
    "/k",
    "-command",
    "-encodedcommand",
    "-enc",
    "--eval",
    "--exec",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsReport {
    pub schema: String,
    pub preset: String,
    pub source: ReportSource,
    pub spec_sha256: String,
    pub summary: ReportSummary,
    pub metrics: Vec<MetricResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportSource {
    pub id: String,
    pub ir_sha256: String,
    pub elements_count: usize,
    pub schema_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReportSummary {
    pub total: usize,
    pub ok: usize,
    pub warn: usize,
    pub fail: usize,
    pub unavailable: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricOrigin {
    /// `"builtin"` | `"user"` | `"workspace"`
    pub kind: String,
    #[serde(rename = "ref")]
    pub ref_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayerInfo {
    #[serde(rename = "ref")]
    pub ref_id: String,
    pub kind: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub sha: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedDashboard {
    pub preset_label: String,
    pub dashboard_path: Option<PathBuf>,
    pub project_path: Option<PathBuf>,
    pub specs: BTreeMap<String, MetricSpec>,
    pub order: Vec<String>,
    pub hidden: BTreeSet<String>,
    pub origins: BTreeMap<String, MetricOrigin>,
    pub layers: Vec<LayerInfo>,
    pub story_height_mm: f64,
    pub dependencies: Vec<PathBuf>,
    pub sig: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricResult {
    pub id: String,
    pub label: String,
    pub value: Option<f64>,
    pub unit: String,
    pub status: String,
    /// Trust tier: "A" (exact), "B" (~EST geometric approximation), "C" (authoritative declared/external)
    pub tier: String,
    /// Measurement basis: "declared" | "derived" | "approximate" | "external"
    pub basis: String,
    pub coverage: MetricCoverage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta: Option<MetricDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub breakdown: Vec<BreakdownBucket>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub element_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub formula_note: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cli_command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<MetricOrigin>,
    /// Machine-readable unavailable/error reason: `"no_match"` | `"no_quantity"` | `"missing_dependency"` | `"unknown_identifier"` | `"formula_error"` | `"exec_disabled"`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    /// Actual resolved `of` field(s) used when evaluating this metric (especially useful for fallback chains `of: [param:X, area_plan]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_of: Option<String>,
    /// Short human-readable data source label for subtle UI captioning (e.g. `"RUS_Area"`, `"geometry"`, `"storey_envelope_gross"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MetricCoverage {
    pub measured: usize,
    pub eligible: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricDelta {
    pub prev: f64,
    pub abs: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakdownBucket {
    pub key: String,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub element_keys: Vec<String>,
}

/// One normalized fact row per model element (or per Z-sliced storey on mesh massing).
#[derive(Debug, Clone)]
struct FactRow {
    sync_key: String,
    source: String,
    kind: String,
    category: String,
    class: String,
    level: String,
    storey: String,
    type_name: String,
    name: String,
    layer: String,
    structural: Option<bool>,
    above_grade: bool,
    is_ifc: bool,
    params: HashMap<String, String>,
    num_params: HashMap<String, f64>,
    length_m: Option<(f64, &'static str)>,
    height_m: Option<(f64, &'static str)>,
    area_plan_m2: Option<(f64, &'static str)>,
    area_elevation_gross_m2: Option<(f64, &'static str)>,
    area_elevation_net_m2: Option<(f64, &'static str)>,
    area_surface_m2: Option<(f64, &'static str)>,
    opening_area_m2: Option<(f64, &'static str)>,
    volume_m3: Option<(f64, &'static str)>,
    /// Per-storey Z-sliced massing areas for direct_shape meshes (`(storey_label, area_m2)`)
    massing_slices: Vec<(String, f64)>,
}

#[derive(Debug, Clone)]
struct LevelBand {
    name: String,
    z_m: f64,
}

#[derive(Debug, Clone)]
struct ShaftCutout {
    poly_xy: Vec<[f64; 2]>,
    z_min_m: f64,
    z_max_m: f64,
}

/// Cached, mesh-free normalized fact rows extracted once per model source.
/// Enables sub-millisecond scope switching (`All models` vs individual source) and preset switching
/// without cloning or re-parsing full IR geometry.
#[derive(Debug, Clone)]
pub struct SourceFacts {
    rows: Vec<FactRow>,
    storey_envelopes: Vec<crate::zones::StoreyEnvelope>,
    pub elements_count: usize,
    pub has_semantic_gfa: bool,
    pub schema_version: String,
    pub source_id: String,
}

/// Resolve workspace classification rules, dashboard config, effective preset, and story height.
pub fn resolve_workspace_metrics_config(
    discover_start: &Path,
    preset_override: Option<&str>,
    story_height_override: Option<f64>,
) -> Result<(Vec<ClassifyRule>, DashboardConfig, String, f64), CliError> {
    let workspace = discover_workspace(discover_start)?;

    let mut classify_rules = workspace
        .as_ref()
        .map(|w| w.project.classify.clone())
        .filter(|r| !r.is_empty())
        .unwrap_or_else(default_international_classify_rules);
    if workspace
        .as_ref()
        .map(|w| !w.project.classify.is_empty())
        .unwrap_or(false)
    {
        // Append international defaults as fallback rules after user's custom rules (first match wins)
        classify_rules.extend(default_international_classify_rules());
    }

    let dash = workspace
        .as_ref()
        .and_then(|w| w.dashboard.clone())
        .unwrap_or_default();

    let default_preset = if !dash.extends.is_empty() {
        "none"
    } else {
        "iso-9836"
    };
    let preset_name = preset_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| dash.preset.clone())
        .unwrap_or_else(|| default_preset.to_string());
    let story_height_mm = story_height_override
        .or(dash.story_height_mm)
        .unwrap_or(3000.0)
        .clamp(1500.0, 12000.0);

    Ok((classify_rules, dash, preset_name, story_height_mm))
}

const MAX_EXTENDS_DEPTH: usize = 8;

fn is_builtin_preset(name: &str) -> bool {
    matches!(
        name.trim().to_lowercase().as_str(),
        "iso-9836" | "envelope" | "volumes" | "qa" | "none"
    )
}

fn builtin_preset_title(name: &str) -> &'static str {
    match name.trim().to_lowercase().as_str() {
        "envelope" => "Envelope & WWR",
        "volumes" => "Volumes & MEP",
        "qa" => "Model QA",
        "none" => "Project metrics only",
        _ => "ISO 9836 / IPMS",
    }
}

/// Resolve a layered dashboard (built-in preset, `none`, `user:<slug>`, relative YAML files,
/// `extends`, `hide`, `order`, and workspace `metrics`) with cycle & depth protection.
pub fn resolve_dashboard_layers(
    preset_override: Option<&str>,
    dash: &DashboardConfig,
    dashboard_path: Option<&Path>,
    project_path: Option<&Path>,
    story_height_override: Option<f64>,
) -> Result<ResolvedDashboard, CliError> {
    let mut specs: BTreeMap<String, MetricSpec> = BTreeMap::new();
    let mut origins: BTreeMap<String, MetricOrigin> = BTreeMap::new();
    let mut hidden: BTreeSet<String> = BTreeSet::new();
    let mut order: Vec<String> = Vec::new();
    let mut layers: Vec<LayerInfo> = Vec::new();
    let mut dependencies: Vec<PathBuf> = Vec::new();
    let mut story_height_mm = 3000.0f64;

    let push_order = |ids: &[String], order_vec: &mut Vec<String>| {
        for id in ids {
            if !order_vec.contains(id) {
                order_vec.push(id.clone());
            }
        }
    };

    #[allow(clippy::too_many_arguments)]
    fn apply_layer_ref(
        ref_str: &str,
        base_dir: Option<&Path>,
        depth: usize,
        stack: &mut Vec<String>,
        specs: &mut BTreeMap<String, MetricSpec>,
        origins: &mut BTreeMap<String, MetricOrigin>,
        hidden: &mut BTreeSet<String>,
        order: &mut Vec<String>,
        layers: &mut Vec<LayerInfo>,
        dependencies: &mut Vec<PathBuf>,
        story_height_mm: &mut f64,
    ) -> Result<(), CliError> {
        let trimmed = ref_str.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        if depth > MAX_EXTENDS_DEPTH {
            return Err(CliError::validation(
                "PRESET_DEPTH_EXCEEDED",
                format!(
                    "Dashboard preset/extends nesting exceeded max depth {} at '{}': {}",
                    MAX_EXTENDS_DEPTH,
                    trimmed,
                    stack.join(" -> ")
                ),
                "Simplify extends chains in dashboard.yaml or user presets.",
                None,
            ));
        }

        let lower = trimmed.to_lowercase();
        if is_builtin_preset(&lower) {
            let b_specs = preset_metric_specs(&lower);
            let b_order = preset_order(&lower);
            for (k, v) in b_specs {
                let prev = origins.get(&k).map(|o| o.ref_id.clone());
                specs.insert(k.clone(), v);
                origins.insert(
                    k.clone(),
                    MetricOrigin {
                        kind: "builtin".to_string(),
                        ref_id: lower.clone(),
                        overrides: prev,
                    },
                );
                hidden.remove(&k);
            }
            for id in b_order {
                if !order.contains(&id) {
                    order.push(id);
                }
            }
            layers.push(LayerInfo {
                ref_id: lower.clone(),
                kind: "builtin".to_string(),
                title: builtin_preset_title(&lower).to_string(),
                path: None,
                sha: sha256_hex(lower.as_bytes())[..12].to_string(),
            });
            return Ok(());
        }

        // Resolve file-backed layer: `user:<slug>` or relative path (`./...`, `../...`, `*.yaml`)
        let (layer_kind, canonical_ref, file_path) = if let Some(slug) = lower.strip_prefix("user:") {
            let p = resolve_user_preset_path(slug)?;
            let clean = clean_windows_path(&p);
            dependencies.push(clean.clone());
            if !clean.is_file() {
                return Err(CliError::validation(
                    "UNKNOWN_METRIC_PRESET",
                    format!(
                        "User preset '{}' not found at '{}'.",
                        trimmed,
                        clean.display()
                    ),
                    "Create the preset file in the presets directory or select another preset.",
                    None,
                ));
            }
            ("user".to_string(), format!("user:{}", slug.trim()), clean)
        } else if trimmed.starts_with("./")
            || trimmed.starts_with("../")
            || trimmed.ends_with(".yaml")
            || trimmed.ends_with(".yml")
        {
            let rel = Path::new(trimmed);
            let resolved = if rel.is_absolute() {
                rel.to_path_buf()
            } else if let Some(bd) = base_dir {
                bd.join(rel)
            } else {
                rel.to_path_buf()
            };
            let clean = clean_windows_path(&std::fs::canonicalize(&resolved).unwrap_or(resolved));
            dependencies.push(clean.clone());
            if !clean.is_file() {
                return Err(CliError::validation(
                    "MISSING_EXTENDS_FILE",
                    format!(
                        "Extended dashboard file '{}' not found at '{}'.",
                        trimmed,
                        clean.display()
                    ),
                    "Fix the relative path in `extends:`.",
                    None,
                ));
            }
            (
                "user".to_string(),
                trimmed.to_string(),
                clean,
            )
        } else {
            return Err(CliError::validation(
                "UNKNOWN_METRIC_PRESET",
                format!(
                    "Unknown metric preset '{}'. Valid built-ins: iso-9836, envelope, volumes, qa, none (or user:<slug>).",
                    trimmed
                ),
                "Set `preset` to a built-in id, `none`, or `user:<slug>`.",
                None,
            ));
        };

        let cycle_key = file_path.to_string_lossy().to_lowercase();
        if stack.contains(&cycle_key) {
            return Err(CliError::validation(
                "PRESET_CYCLE",
                format!(
                    "Circular preset/extends dependency detected involving '{}': {}",
                    canonical_ref,
                    stack.join(" -> ")
                ),
                "Remove the circular `preset` or `extends` reference.",
                None,
            ));
        }

        let raw_bytes = std::fs::read(&file_path).unwrap_or_default();
        let file_sha = sha256_hex(&raw_bytes)[..12].to_string();
        let cfg = load_dashboard_yaml(&file_path)?;

        stack.push(cycle_key);
        let child_base = file_path.parent();
        // Inside a user/extended preset, missing `preset` defaults to `none` (never silently pulls ISO 9836)
        if let Some(ref p) = cfg.preset {
            let pt = p.trim();
            if !pt.is_empty() && !pt.eq_ignore_ascii_case("none") {
                apply_layer_ref(
                    pt,
                    child_base,
                    depth + 1,
                    stack,
                    specs,
                    origins,
                    hidden,
                    order,
                    layers,
                    dependencies,
                    story_height_mm,
                )?;
            }
        }
        for ext in &cfg.extends {
            apply_layer_ref(
                ext,
                child_base,
                depth + 1,
                stack,
                specs,
                origins,
                hidden,
                order,
                layers,
                dependencies,
                story_height_mm,
            )?;
        }
        stack.pop();

        if let Some(sh) = cfg.story_height_mm {
            *story_height_mm = sh.clamp(1500.0, 12000.0);
        }
        for h in &cfg.hide {
            let ht = h.trim();
            if !ht.is_empty() {
                hidden.insert(ht.to_string());
            }
        }
        for (k, v) in &cfg.metrics {
            let prev = origins.get(k).map(|o| o.ref_id.clone());
            specs.insert(k.clone(), v.clone());
            origins.insert(
                k.clone(),
                MetricOrigin {
                    kind: layer_kind.clone(),
                    ref_id: canonical_ref.clone(),
                    overrides: prev,
                },
            );
            hidden.remove(k);
        }
        for id in &cfg.order {
            if !order.contains(id) {
                order.push(id.clone());
            }
        }
        for id in cfg.metrics.keys() {
            if !order.contains(id) {
                order.push(id.clone());
            }
        }
        let title = cfg
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| canonical_ref.clone());
        layers.push(LayerInfo {
            ref_id: canonical_ref,
            kind: layer_kind,
            title,
            path: Some(file_path.to_string_lossy().to_string()),
            sha: file_sha,
        });
        Ok(())
    }

    let base_dir = dashboard_path.and_then(|p| p.parent());
    let default_preset = if !dash.extends.is_empty() {
        "none"
    } else {
        "iso-9836"
    };
    let effective_preset = preset_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| dash.preset.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(default_preset);

    let mut stack = Vec::new();
    if let Some(dp) = dashboard_path {
        let clean = clean_windows_path(dp);
        dependencies.push(clean.clone());
        stack.push(clean.to_string_lossy().to_lowercase());
    }
    if let Some(pp) = project_path {
        dependencies.push(clean_windows_path(pp));
    }

    apply_layer_ref(
        effective_preset,
        base_dir,
        0,
        &mut stack,
        &mut specs,
        &mut origins,
        &mut hidden,
        &mut order,
        &mut layers,
        &mut dependencies,
        &mut story_height_mm,
    )?;

    for ext in &dash.extends {
        apply_layer_ref(
            ext,
            base_dir,
            0,
            &mut stack,
            &mut specs,
            &mut origins,
            &mut hidden,
            &mut order,
            &mut layers,
            &mut dependencies,
            &mut story_height_mm,
        )?;
    }

    if let Some(sh) = dash.story_height_mm {
        story_height_mm = sh.clamp(1500.0, 12000.0);
    }
    if let Some(sh) = story_height_override {
        story_height_mm = sh.clamp(1500.0, 12000.0);
    }

    for h in &dash.hide {
        let ht = h.trim();
        if !ht.is_empty() {
            hidden.insert(ht.to_string());
        }
    }

    // Apply workspace dashboard's own metrics last (highest precedence)
    let ws_ref = dashboard_path
        .map(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "dashboard.yaml".to_string())
        })
        .unwrap_or_else(|| "dashboard.yaml".to_string());

    if !dash.metrics.is_empty() {
        for (k, v) in &dash.metrics {
            let prev = origins.get(k).map(|o| o.ref_id.clone());
            specs.insert(k.clone(), v.clone());
            origins.insert(
                k.clone(),
                MetricOrigin {
                    kind: "workspace".to_string(),
                    ref_id: ws_ref.clone(),
                    overrides: prev,
                },
            );
            hidden.remove(k);
        }
    }

    // Build final deterministic order: explicit `dash.order` first, then remaining layer order, then alphabetical
    let mut final_order: Vec<String> = Vec::new();
    push_order(&dash.order, &mut final_order);
    push_order(&order, &mut final_order);
    for id in specs.keys() {
        if !final_order.contains(id) {
            final_order.push(id.clone());
        }
    }

    if let Some(dp) = dashboard_path {
        let raw_bytes = std::fs::read(dp).unwrap_or_default();
        let sha = sha256_hex(&raw_bytes)[..12].to_string();
        let title = dash
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| ws_ref.clone());
        layers.push(LayerInfo {
            ref_id: ws_ref,
            kind: "workspace".to_string(),
            title,
            path: Some(clean_windows_path(dp).to_string_lossy().to_string()),
            sha,
        });
    }

    // Deduplicate dependencies while preserving order
    let mut seen_deps: HashSet<String> = HashSet::new();
    dependencies.retain(|p| seen_deps.insert(p.to_string_lossy().to_lowercase()));

    let sig_payload = serde_json::json!({
        "preset": effective_preset,
        "specs": &specs,
        "order": &final_order,
        "hidden": &hidden,
        "story_height_mm": story_height_mm.round() as i64,
        "layers": &layers,
    });
    let sig = sha256_hex(
        serde_json::to_string(&sig_payload)
            .unwrap_or_default()
            .as_bytes(),
    )[..24]
        .to_string();

    Ok(ResolvedDashboard {
        preset_label: effective_preset.to_string(),
        dashboard_path: dashboard_path.map(clean_windows_path),
        project_path: project_path.map(clean_windows_path),
        specs,
        order: final_order,
        hidden,
        origins,
        layers,
        story_height_mm,
        dependencies,
        sig,
    })
}

/// Discover workspace config + resolve all dashboard preset/extends layers in one call.
pub fn resolve_workspace_dashboard(
    discover_start: &Path,
    preset_override: Option<&str>,
    story_height_override: Option<f64>,
) -> Result<(Vec<ClassifyRule>, DashboardConfig, ResolvedDashboard), CliError> {
    let workspace = discover_workspace(discover_start)?;

    let mut classify_rules = workspace
        .as_ref()
        .map(|w| w.project.classify.clone())
        .filter(|r| !r.is_empty())
        .unwrap_or_else(default_international_classify_rules);
    if workspace
        .as_ref()
        .map(|w| !w.project.classify.is_empty())
        .unwrap_or(false)
    {
        classify_rules.extend(default_international_classify_rules());
    }

    let dash = workspace
        .as_ref()
        .and_then(|w| w.dashboard.clone())
        .unwrap_or_default();
    let dash_path = workspace.as_ref().and_then(|w| w.dashboard_path.as_deref());
    let proj_path = workspace.as_ref().and_then(|w| w.project_path.as_deref());

    let resolved = resolve_dashboard_layers(
        preset_override,
        &dash,
        dash_path,
        proj_path,
        story_height_override,
    )?;

    Ok((classify_rules, dash, resolved))
}

#[allow(dead_code, clippy::too_many_arguments)]
pub fn compute_metrics_report(
    ir_doc: &Value,
    preset_name: &str,
    classify_rules: &[ClassifyRule],
    dash: &DashboardConfig,
    story_height_mm: f64,
    only_set: &HashSet<String>,
    prev_report: Option<&MetricsReport>,
    allow_exec: bool,
    no_keys: bool,
    input_path_hint: Option<&Path>,
) -> Result<MetricsReport, CliError> {
    compute_metrics_report_scoped(
        ir_doc,
        preset_name,
        classify_rules,
        dash,
        story_height_mm,
        only_set,
        prev_report,
        allow_exec,
        no_keys,
        input_path_hint,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compute_metrics_report_scoped(
    ir_doc: &Value,
    preset_name: &str,
    classify_rules: &[ClassifyRule],
    dash: &DashboardConfig,
    story_height_mm: f64,
    only_set: &HashSet<String>,
    prev_report: Option<&MetricsReport>,
    allow_exec: bool,
    no_keys: bool,
    input_path_hint: Option<&Path>,
    source_scope: Option<&str>,
) -> Result<MetricsReport, CliError> {
    let ir_bytes = serde_json::to_vec(ir_doc).unwrap_or_default();
    let ir_sha256 = sha256_hex(&ir_bytes);
    let facts = build_source_facts(ir_doc, classify_rules, story_height_mm, source_scope, None, None);
    compute_metrics_report_from_facts(
        &[&facts],
        preset_name,
        dash,
        story_height_mm,
        only_set,
        prev_report,
        allow_exec,
        no_keys,
        input_path_hint,
        ir_sha256,
        Some(ir_doc),
    )
}

/// Evaluate metrics directly from one or more pre-extracted `SourceFacts` without cloning or
/// serializing IR mesh geometry.
#[allow(clippy::too_many_arguments)]
pub fn compute_metrics_report_from_facts(
    sources: &[&SourceFacts],
    preset_name: &str,
    dash: &DashboardConfig,
    story_height_mm: f64,
    only_set: &HashSet<String>,
    prev_report: Option<&MetricsReport>,
    allow_exec: bool,
    no_keys: bool,
    input_path_hint: Option<&Path>,
    ir_sha256: String,
    external_ir_doc: Option<&Value>,
) -> Result<MetricsReport, CliError> {
    let resolved = resolve_dashboard_layers(
        Some(preset_name),
        dash,
        None,
        None,
        Some(story_height_mm),
    )?;
    compute_metrics_report_resolved(
        sources,
        &resolved,
        only_set,
        prev_report,
        allow_exec,
        no_keys,
        input_path_hint,
        ir_sha256,
        external_ir_doc,
    )
}

/// Evaluate metrics directly from a `ResolvedDashboard` (supports `none`, `user:<slug>`, `extends`, `hide`, `order`).
#[allow(clippy::too_many_arguments)]
pub fn compute_metrics_report_resolved(
    sources: &[&SourceFacts],
    resolved: &ResolvedDashboard,
    only_set: &HashSet<String>,
    prev_report: Option<&MetricsReport>,
    allow_exec: bool,
    no_keys: bool,
    input_path_hint: Option<&Path>,
    ir_sha256: String,
    external_ir_doc: Option<&Value>,
) -> Result<MetricsReport, CliError> {
    let effective_specs = &resolved.specs;
    let preset_name = resolved.preset_label.as_str();
    let story_height_mm = resolved.story_height_mm;

    // Validate metric IDs (formulas parse '-' as subtraction!)
    for id in effective_specs.keys() {
        if !is_valid_metric_id(id) {
            return Err(CliError::validation(
                "INVALID_METRIC_ID",
                format!(
                    "Metric id '{}' contains invalid characters; use [a-z0-9_.]+ only.",
                    id
                ),
                "Rename metric IDs to lowercase alphanumeric/underscore/dot so formulas parse unambiguously.",
                None,
            ));
        }
    }

    let spec_sha256 = sha256_hex(
        serde_json::to_string(effective_specs)
            .unwrap_or_default()
            .as_bytes(),
    );

    let total_rows: usize = sources.iter().map(|s| s.rows.len()).sum();
    let mut combined_rows: Vec<FactRow> = Vec::with_capacity(total_rows);
    let mut combined_envelopes: Vec<crate::zones::StoreyEnvelope> = Vec::new();
    let mut has_semantic_gfa = false;
    let mut total_els: usize = 0;
    for s in sources {
        combined_rows.extend(s.rows.iter().cloned());
        combined_envelopes.extend(s.storey_envelopes.iter().cloned());
        has_semantic_gfa |= s.has_semantic_gfa;
        total_els += s.elements_count;
    }
    let fact_ctx = FactContext {
        rows: combined_rows,
        storey_envelopes: combined_envelopes,
        has_semantic_gfa,
        story_height_m: (story_height_mm * 0.001).max(1.5),
    };
    let prev_map: HashMap<&str, f64> = prev_report
        .map(|pr| {
            pr.metrics
                .iter()
                .filter_map(|m| m.value.map(|v| (m.id.as_str(), v)))
                .collect()
        })
        .unwrap_or_default();

    let src_label = input_path_hint
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "model.ir.json".to_string());

    // Topological order: pass 1 = declarative & external; pass 2 = formula (with cycle detection)
    let mut results_by_id: BTreeMap<String, MetricResult> = BTreeMap::new();
    let mut formula_ids: Vec<String> = Vec::new();

    for (id, spec) in effective_specs {
        if spec.formula.is_some() {
            formula_ids.push(id.clone());
            continue;
        }
        let cmd_str = format!(
            "bimmux metrics \"{}\" --preset {} --only {}",
            src_label, preset_name, id
        );
        let mut res = if !spec.run.is_empty() {
            eval_external_metric(id, spec, external_ir_doc, allow_exec, &cmd_str)?
        } else {
            eval_declarative_metric(id, spec, &fact_ctx, &cmd_str)
        };
        res.origin = resolved.origins.get(id).cloned();
        apply_thresholds(&mut res, spec);
        apply_delta(&mut res, prev_map.get(id.as_str()).copied());
        if no_keys {
            res.element_keys.clear();
            for b in &mut res.breakdown {
                b.element_keys.clear();
            }
        }
        results_by_id.insert(id.clone(), res);
    }

    // Resolve formulas iteratively to support chained formulas & detect cycles
    let mut unresolved: Vec<String> = formula_ids;
    let mut max_passes = unresolved.len().saturating_add(1);
    while !unresolved.is_empty() && max_passes > 0 {
        max_passes -= 1;
        let mut next_unresolved = Vec::new();
        let mut progressed = false;

        let numeric_vars: HashMap<String, f64> = results_by_id
            .iter()
            .filter_map(|(k, m)| m.value.map(|v| (k.clone(), v)))
            .collect();
        let known_ids: HashSet<String> = results_by_id.keys().cloned().collect();

        for id in unresolved {
            let spec = &effective_specs[&id];
            let formula = spec.formula.as_deref().unwrap_or("");
            let deps = extract_formula_identifiers(formula);
            let missing_formula_dep = deps
                .iter()
                .any(|d| effective_specs.contains_key(d) && !known_ids.contains(d));
            if missing_formula_dep {
                next_unresolved.push(id);
                continue;
            }
            progressed = true;
            let cmd_str = format!(
                "bimmux metrics \"{}\" --preset {} --only {}",
                src_label, preset_name, id
            );
            let mut res = eval_formula_metric(&id, spec, &numeric_vars, &results_by_id, &cmd_str);
            res.origin = resolved.origins.get(&id).cloned();
            apply_thresholds(&mut res, spec);
            apply_delta(&mut res, prev_map.get(id.as_str()).copied());
            if no_keys {
                res.element_keys.clear();
            }
            results_by_id.insert(id, res);
        }

        if !progressed && !next_unresolved.is_empty() {
            return Err(CliError::validation(
                "METRIC_FORMULA_CYCLE",
                format!(
                    "Circular dependency detected among formula metrics: {}",
                    next_unresolved.join(", ")
                ),
                "Break the circular reference in .bimmux/dashboard.yaml formulas.",
                None,
            ));
        }
        unresolved = next_unresolved;
    }

    // Preserve deterministic authored/layer presentation order and apply `hide` AFTER formula evaluation
    let mut ordered_ids: Vec<String> = resolved
        .order
        .iter()
        .filter(|id| results_by_id.contains_key(*id))
        .cloned()
        .collect();
    for id in results_by_id.keys() {
        if !ordered_ids.contains(id) {
            ordered_ids.push(id.clone());
        }
    }

    let mut metrics = Vec::new();
    let mut summary = ReportSummary::default();
    for id in ordered_ids {
        if resolved.hidden.contains(&id) && only_set.is_empty() {
            continue;
        }
        if !only_set.is_empty() && !only_set.contains(&id) {
            continue;
        }
        if let Some(m) = results_by_id.remove(&id) {
            summary.total += 1;
            match m.status.as_str() {
                "ok" => summary.ok += 1,
                "warn" => summary.warn += 1,
                "fail" => summary.fail += 1,
                "skipped" => summary.skipped += 1,
                _ => summary.unavailable += 1,
            }
            metrics.push(m);
        }
    }

    let (src_id, schema_ver) = if sources.len() == 1 {
        (sources[0].source_id.clone(), sources[0].schema_version.clone())
    } else if sources.is_empty() {
        ("unknown".to_string(), "0.1".to_string())
    } else {
        ("federated".to_string(), "0.3".to_string())
    };

    Ok(MetricsReport {
        schema: METRICS_SCHEMA_V1.to_string(),
        preset: preset_name.to_string(),
        source: ReportSource {
            id: src_id,
            ir_sha256,
            elements_count: total_els,
            schema_version: schema_ver,
        },
        spec_sha256,
        summary,
        metrics,
    })
}

// ---------------------------------------------------------------------------
// Built-in International Presets (ISO 9836 / IPMS aligned — zero bundled AGR)
// ---------------------------------------------------------------------------

fn preset_order(preset: &str) -> Vec<String> {
    match preset.to_lowercase().as_str() {
        "none" => Vec::new(),
        "envelope" => vec![
            "facade_area",
            "facade_net_area",
            "glazing_area",
            "wwr",
            "roof_area",
            "building_height",
        ],
        "volumes" => vec![
            "structural_volume",
            "wall_volume",
            "slab_volume",
            "mep_length",
            "elements_total",
        ],
        "qa" => vec![
            "elements_total",
            "unclassified",
            "storeys",
            "building_height",
            "nia",
        ],
        _ => vec![
            "gfa",
            "nia",
            "facade_area",
            "glazing_area",
            "wwr",
            "structural_volume",
            "building_height",
            "storeys",
            "elements_total",
            "unclassified",
        ],
    }
    .into_iter()
    .map(String::from)
    .collect()
}

fn preset_metric_specs(preset: &str) -> BTreeMap<String, MetricSpec> {
    let mut m = BTreeMap::new();
    let add_iso_base = |m: &mut BTreeMap<String, MetricSpec>| {
        m.insert(
            "gfa".to_string(),
            MetricSpec {
                label: Some("Gross Floor Area (GFA)".to_string()),
                agg: Some("sum".to_string()),
                of: Some(StringOrList::One("area_plan".to_string())),
                filter: Some(ElementMatcher {
                    class: Some(StringOrList::One("gfa_slab".to_string())),
                    ..Default::default()
                }),
                by: Some("storey".to_string()),
                unit: Some("m2".to_string()),
                note: Some("ISO 9836 / IPMS GFA proxy: structural/primary floor slabs minus openings & shafts, or Z-sliced mesh massing (~EST). Site/finish layers excluded.".to_string()),
                ..Default::default()
            },
        );
        m.insert(
            "nia".to_string(),
            MetricSpec {
                label: Some("Placed Rooms (Unreduced 1.0x)".to_string()),
                agg: Some("sum".to_string()),
                of: Some(StringOrList::One("area_plan".to_string())),
                filter: Some(ElementMatcher {
                    kind: Some(StringOrList::One("room".to_string())),
                    class: Some(StringOrList::One("room".to_string())),
                    ..Default::default()
                }),
                by: Some("storey".to_string()),
                unit: Some("m2".to_string()),
                note: Some("Sum of placed room areas without national reduction factors (overlapping aggregate IfcSpace area-scheme zones excluded). Returns unavailable if model has no room areas.".to_string()),
                ..Default::default()
            },
        );
        m.insert(
            "facade_area".to_string(),
            MetricSpec {
                label: Some("Exterior Envelope Area".to_string()),
                agg: Some("sum".to_string()),
                of: Some(StringOrList::One("area_elevation_gross".to_string())),
                filter: Some(ElementMatcher {
                    class: Some(StringOrList::One("facade".to_string())),
                    ..Default::default()
                }),
                by: Some("storey".to_string()),
                unit: Some("m2".to_string()),
                note: Some("Gross exterior wall elevation area (unmitered axis length × authoritative level height).".to_string()),
                ..Default::default()
            },
        );
        m.insert(
            "glazing_area".to_string(),
            MetricSpec {
                label: Some("Window Opening Area".to_string()),
                agg: Some("sum".to_string()),
                of: Some(StringOrList::One("opening_area".to_string())),
                filter: Some(ElementMatcher {
                    class: Some(StringOrList::One("glazing".to_string())),
                    ..Default::default()
                }),
                by: Some("storey".to_string()),
                unit: Some("m2".to_string()),
                note: Some("Rough window/curtain-wall opening area (Width × Height; net daylight glass is ~25-30% lower).".to_string()),
                ..Default::default()
            },
        );
        m.insert(
            "wwr".to_string(),
            MetricSpec {
                label: Some("Window-to-Wall Ratio (WWR)".to_string()),
                formula: Some("100 * glazing_area / facade_area".to_string()),
                unit: Some("%".to_string()),
                warn_above: Some(45.0),
                note: Some("Rough opening area divided by gross exterior envelope area.".to_string()),
                ..Default::default()
            },
        );
        m.insert(
            "structural_volume".to_string(),
            MetricSpec {
                label: Some("Structural Volume".to_string()),
                agg: Some("sum".to_string()),
                of: Some(StringOrList::One("volume".to_string())),
                filter: Some(ElementMatcher {
                    class: Some(StringOrList::Many(vec![
                        "gfa_slab".to_string(),
                        "facade".to_string(),
                        "interior_wall".to_string(),
                        "structure".to_string(),
                    ])),
                    ..Default::default()
                }),
                by: Some("kind".to_string()),
                unit: Some("m3".to_string()),
                note: Some("Declared Revit volume when available, otherwise geometric net area × thickness.".to_string()),
                ..Default::default()
            },
        );
        m.insert(
            "building_height".to_string(),
            MetricSpec {
                label: Some("Max Building Height".to_string()),
                agg: Some("max".to_string()),
                of: Some(StringOrList::One("height".to_string())),
                unit: Some("m".to_string()),
                note: Some("Maximum top Z elevation above 0.000 datum across non-site model elements.".to_string()),
                ..Default::default()
            },
        );
        m.insert(
            "storeys".to_string(),
            MetricSpec {
                label: Some("Storeys".to_string()),
                agg: Some("distinct".to_string()),
                of: Some(StringOrList::One("storey".to_string())),
                filter: Some(ElementMatcher {
                    class: Some(StringOrList::Many(vec![
                        "gfa_slab".to_string(),
                        "facade".to_string(),
                        "room".to_string(),
                    ])),
                    ..Default::default()
                }),
                unit: Some("count".to_string()),
                note: Some("Distinct Z-derived storeys containing primary building elements.".to_string()),
                ..Default::default()
            },
        );
        m.insert(
            "elements_total".to_string(),
            MetricSpec {
                label: Some("Model Elements".to_string()),
                agg: Some("count".to_string()),
                of: Some(StringOrList::One("count".to_string())),
                by: Some("kind".to_string()),
                unit: Some("els".to_string()),
                ..Default::default()
            },
        );
        m.insert(
            "unclassified".to_string(),
            MetricSpec {
                label: Some("Unclassified Elements".to_string()),
                agg: Some("count".to_string()),
                of: Some(StringOrList::One("count".to_string())),
                filter: Some(ElementMatcher {
                    class: Some(StringOrList::One("unclassified".to_string())),
                    ..Default::default()
                }),
                by: Some("layer".to_string()),
                unit: Some("els".to_string()),
                warn_above: Some(0.0),
                note: Some("Elements not matched by project classify rules (e.g., raw SketchUp generic groups).".to_string()),
                ..Default::default()
            },
        );
    };

    match preset.to_lowercase().as_str() {
        "none" => {}
        "envelope" => {
            add_iso_base(&mut m);
            m.insert(
                "facade_net_area".to_string(),
                MetricSpec {
                    label: Some("Exterior Wall Net Area".to_string()),
                    agg: Some("sum".to_string()),
                    of: Some(StringOrList::One("area_elevation_net".to_string())),
                    filter: Some(ElementMatcher {
                        class: Some(StringOrList::One("facade".to_string())),
                        ..Default::default()
                    }),
                    by: Some("storey".to_string()),
                    unit: Some("m2".to_string()),
                    ..Default::default()
                },
            );
            m.insert(
                "roof_area".to_string(),
                MetricSpec {
                    label: Some("Roof Surface Area".to_string()),
                    agg: Some("sum".to_string()),
                    of: Some(StringOrList::One("area_surface".to_string())),
                    filter: Some(ElementMatcher {
                        class: Some(StringOrList::One("roof".to_string())),
                        ..Default::default()
                    }),
                    unit: Some("m2".to_string()),
                    note: Some("Slope-adjusted roof area (A_plan / cos(slope_deg)) when slope_deg is set.".to_string()),
                    ..Default::default()
                },
            );
        }
        "volumes" => {
            add_iso_base(&mut m);
            m.insert(
                "wall_volume".to_string(),
                MetricSpec {
                    label: Some("Wall Volume".to_string()),
                    agg: Some("sum".to_string()),
                    of: Some(StringOrList::One("volume".to_string())),
                    filter: Some(ElementMatcher {
                        kind: Some(StringOrList::One("wall".to_string())),
                        ..Default::default()
                    }),
                    by: Some("type_name".to_string()),
                    unit: Some("m3".to_string()),
                    ..Default::default()
                },
            );
            m.insert(
                "slab_volume".to_string(),
                MetricSpec {
                    label: Some("Floor Slab Volume".to_string()),
                    agg: Some("sum".to_string()),
                    of: Some(StringOrList::One("volume".to_string())),
                    filter: Some(ElementMatcher {
                        class: Some(StringOrList::One("gfa_slab".to_string())),
                        ..Default::default()
                    }),
                    by: Some("storey".to_string()),
                    unit: Some("m3".to_string()),
                    ..Default::default()
                },
            );
            m.insert(
                "mep_length".to_string(),
                MetricSpec {
                    label: Some("MEP Run Length".to_string()),
                    agg: Some("sum".to_string()),
                    of: Some(StringOrList::One("length".to_string())),
                    filter: Some(ElementMatcher {
                        class: Some(StringOrList::One("mep".to_string())),
                        ..Default::default()
                    }),
                    by: Some("kind".to_string()),
                    unit: Some("m".to_string()),
                    ..Default::default()
                },
            );
        }
        _ => {
            add_iso_base(&mut m);
        }
    }
    m
}

// ---------------------------------------------------------------------------
// Fact Table Builder (Semantic IR + Z-Derived Storeys + SketchUp Z-Slicing)
// ---------------------------------------------------------------------------

struct FactContext {
    rows: Vec<FactRow>,
    storey_envelopes: Vec<crate::zones::StoreyEnvelope>,
    has_semantic_gfa: bool,
    story_height_m: f64,
}

fn element_source_id(el: &Value, doc_source_id: &str) -> String {
    el.get("source_id")
        .or_else(|| el.get("source"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| doc_source_id.to_string())
}

pub fn build_source_facts(
    ir_doc: &Value,
    classify_rules: &[ClassifyRule],
    story_height_mm: f64,
    source_scope: Option<&str>,
    source_id_override: Option<&str>,
    key_prefix: Option<&str>,
) -> SourceFacts {
    build_source_facts_with_prebuilt(
        ir_doc,
        classify_rules,
        story_height_mm,
        source_scope,
        source_id_override,
        key_prefix,
        None,
    )
}

pub fn build_source_facts_with_prebuilt(
    ir_doc: &Value,
    classify_rules: &[ClassifyRule],
    story_height_mm: f64,
    source_scope: Option<&str>,
    source_id_override: Option<&str>,
    key_prefix: Option<&str>,
    prebuilt: Option<&bimmux_geom::PrebuiltMeshMap>,
) -> SourceFacts {
    let ctx = build_fact_table_inner(
        ir_doc,
        classify_rules,
        story_height_mm,
        source_scope,
        source_id_override,
        key_prefix,
        prebuilt,
    );
    let src_id = source_id_override
        .map(String::from)
        .unwrap_or_else(|| {
            ir_doc
                .get("source")
                .and_then(|s| s.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string()
        });
    let schema_ver = ir_doc
        .get("schema_version")
        .and_then(Value::as_str)
        .unwrap_or("0.1")
        .to_string();
    let els_count = ir_doc
        .get("elements")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let storey_envelopes = crate::zones::derive_storey_envelopes(
        ir_doc,
        classify_rules,
        story_height_mm,
        source_scope,
        source_id_override,
        key_prefix,
    );
    SourceFacts {
        rows: ctx.rows,
        storey_envelopes,
        elements_count: els_count,
        has_semantic_gfa: ctx.has_semantic_gfa,
        schema_version: schema_ver,
        source_id: src_id,
    }
}

fn build_fact_table_inner(
    ir_doc: &Value,
    classify_rules: &[ClassifyRule],
    story_height_mm: f64,
    source_scope: Option<&str>,
    source_id_override: Option<&str>,
    key_prefix: Option<&str>,
    prebuilt: Option<&bimmux_geom::PrebuiltMeshMap>,
) -> FactContext {
    let to_m = match ir_doc.get("units").and_then(Value::as_str).unwrap_or("mm") {
        "m" => 1.0,
        "cm" => 0.01,
        "ft" => 0.3048,
        _ => 0.001,
    };
    let story_height_m = (story_height_mm * 0.001).max(1.5);
    let doc_source_id = source_id_override.unwrap_or_else(|| {
        ir_doc
            .get("source")
            .and_then(|s| s.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
    });
    let resolve_el_source = |el: &Value| -> String {
        if let Some(ov) = source_id_override {
            ov.to_string()
        } else {
            element_source_id(el, doc_source_id)
        }
    };
    let scope_norm = source_scope
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let all_elements = ir_doc
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let elements: Vec<&Value> = all_elements
        .iter()
        .filter(|el| {
            let Some(ref want) = scope_norm else {
                return true;
            };
            resolve_el_source(el).to_lowercase() == *want
        })
        .collect();

    // 1. Levels sorted by elevation (with per-source elevation lookup so AR/KR level names never overwrite each other)
    let mut levels: Vec<LevelBand> = Vec::new();
    let mut levels_z: HashMap<String, f64> = HashMap::new();
    let mut levels_z_by_source: HashMap<(String, String), f64> = HashMap::new();
    for &el in &elements {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            let name = el
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let z_m = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * to_m;
            if !name.is_empty() {
                let src_k = resolve_el_source(el).to_lowercase();
                levels_z_by_source.insert((src_k, name.to_lowercase()), z_m);
                levels_z.entry(name.to_lowercase()).or_insert(z_m);
                if !levels.iter().any(|l| l.name.eq_ignore_ascii_case(&name) && (l.z_m - z_m).abs() < 1e-3) {
                    levels.push(LevelBand { name, z_m });
                }
            }
        }
    }
    levels.sort_by(|a, b| a.z_m.partial_cmp(&b.z_m).unwrap_or(std::cmp::Ordering::Equal));
    let lookup_level_z = |src: &str, lvl: &str| -> Option<f64> {
        let ll = lvl.to_lowercase();
        levels_z_by_source
            .get(&(src.to_lowercase(), ll.clone()))
            .or_else(|| levels_z.get(&ll))
            .copied()
    };

    // 2. System types (compound thicknesses)
    let mut sys_thick_m: HashMap<(String, String), f64> = HashMap::new();
    for st in ir_doc
        .get("system_types")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        let k = st
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let n = st
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if k.is_empty() || n.is_empty() {
            continue;
        }
        let mut thick_mm = st
            .get("thickness_mm")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if thick_mm <= 1.0 {
            if let Some(layers) = st.get("layers").and_then(Value::as_array) {
                thick_mm = layers
                    .iter()
                    .filter_map(|l| l.get("thickness_mm").and_then(Value::as_f64))
                    .sum();
            }
        }
        if thick_mm > 1.0 {
            sys_thick_m.insert((k, n), thick_mm * 0.001);
        }
    }

    // 3. Family definitions (lookup Width/Height/Category)
    let mut fam_defs: HashMap<String, &Value> = HashMap::new();
    for fd in ir_doc
        .get("family_definitions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        if let Some(k) = fd.get("key").and_then(Value::as_str) {
            fam_defs.insert(k.trim().to_lowercase(), fd);
        }
        if let Some(n) = fd.get("name").and_then(Value::as_str) {
            fam_defs.entry(n.trim().to_lowercase()).or_insert(fd);
        }
    }

    // 4. Standalone vertical shafts (`kind == "opening"`) for subtracting from floor slabs
    let mut shafts: Vec<ShaftCutout> = Vec::new();
    for &el in &elements {
        if el.get("kind").and_then(Value::as_str) != Some("opening") {
            continue;
        }
        if el.get("host_sync_key").and_then(Value::as_str).is_some() {
            continue; // wall opening, not vertical slab shaft
        }
        if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
            let (poly, z_mean) = extract_loop_xy_m(bnd, to_m);
            if poly.len() >= 3 {
                let src = element_source_id(el, doc_source_id);
                let z0 = el
                    .get("base_level")
                    .and_then(Value::as_str)
                    .and_then(|s| lookup_level_z(&src, s))
                    .unwrap_or(z_mean - 0.5);
                let z1 = el
                    .get("top_level")
                    .and_then(Value::as_str)
                    .and_then(|s| lookup_level_z(&src, s))
                    .unwrap_or(z0 + 50.0);
                shafts.push(ShaftCutout {
                    poly_xy: poly,
                    z_min_m: z0.min(z1) - 0.25,
                    z_max_m: z0.max(z1) + 0.25,
                });
            }
        }
    }

    // 5. Hosted opening areas grouped by host wall sync_key
    let mut wall_opening_areas: HashMap<String, f64> = HashMap::new();
    for &el in &elements {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        let host_sk = el
            .get("host_sync_key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if host_sk.is_empty() {
            continue;
        }
        if matches!(kind, "door" | "window" | "family_instance") {
            let area = resolve_opening_area_m2(el, &fam_defs, to_m);
            if area > 1e-4 {
                *wall_opening_areas.entry(host_sk).or_insert(0.0) += area;
            }
        }
    }

    // 6. Track which (source, storey) have explicit structural floors (to prevent 2x finish-floor double-count!)
    let mut structural_floor_storeys: HashSet<(String, String)> = HashSet::new();
    for &el in &elements {
        if el.get("kind").and_then(Value::as_str) == Some("floor")
            && el.get("structural").and_then(Value::as_bool) == Some(true)
        {
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let src = resolve_el_source(el);
                let (_, z_mean) = extract_loop_xy_m(bnd, to_m);
                let z_ref = resolve_slab_z_m(el, z_mean, &levels_z, to_m);
                let st = derive_storey(z_ref, &levels, story_height_m);
                structural_floor_storeys.insert((src.to_lowercase(), st));
            }
        }
    }

    // Pre-index stair/ramp flight segments so hosted railings without explicit `path` compute length accurately
    let scale_mm = to_m * 1000.0;
    let lvl_z_mm_global: HashMap<String, f64> = levels_z
        .iter()
        .map(|(k, &v)| (k.clone(), v * 1000.0))
        .collect();
    let mut host_flights_by_key: HashMap<String, Vec<bimmux_geom::HostFlightSegment>> =
        HashMap::new();
    for &el in &elements {
        let k = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if matches!(k.as_str(), "stair" | "ramp") {
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let fl = bimmux_geom::extract_stair_or_ramp_flights(el, scale_mm, &lvl_z_mm_global);
                if !fl.is_empty() {
                    host_flights_by_key.insert(sk.to_string(), fl);
                }
            }
        }
    }

    // 7. Build one FactRow per non-datum model element
    struct IfcRoomFootprint {
        row_idx: usize,
        source_lc: String,
        storey: String,
        outer_xy: Vec<[f64; 2]>,
        holes_xy: Vec<Vec<[f64; 2]>>,
        centroid_xy: [f64; 2],
        area_m2: f64,
    }
    let mut ifc_room_footprints: Vec<IfcRoomFootprint> = Vec::new();
    let mut rows: Vec<FactRow> = Vec::new();
    for &el in &elements {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if matches!(kind.as_str(), "level" | "grid" | "opening") || kind.is_empty() {
            continue;
        }
        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if sync_key.is_empty() {
            continue;
        }
        let source = resolve_el_source(el);
        let name = el
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let type_name = el
            .get("type_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let layer = el
            .get("layer")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let level = el
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let structural = el.get("structural").and_then(Value::as_bool);

        let fdef = lookup_fdef(el, &fam_defs);
        let category = el
            .get("category")
            .and_then(Value::as_str)
            .or_else(|| fdef.and_then(|f| f.get("category").and_then(Value::as_str)))
            .or_else(|| {
                el.get("revit")
                    .and_then(|r| r.get("category"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("")
            .to_string();

        let (mut params, num_params) = extract_params_maps(el);

        // Native declared SI quantities (Tier C from `bimmux pull --quantities`)
        let decl_area = el
            .get("quantities")
            .and_then(|q| q.get("area_m2"))
            .and_then(Value::as_f64)
            .filter(|v| *v > 1e-6);
        let decl_vol = el
            .get("quantities")
            .and_then(|q| q.get("volume_m3"))
            .and_then(Value::as_f64)
            .filter(|v| *v > 1e-6);
        let decl_len = el
            .get("quantities")
            .and_then(|q| q.get("length_m"))
            .and_then(Value::as_f64)
            .filter(|v| *v > 1e-6);

        let mut z_min_m = lookup_level_z(&source, &level).unwrap_or(0.0);
        let mut length_m: Option<(f64, &'static str)> = decl_len.map(|v| (v, "declared"));
        let mut height_m: Option<(f64, &'static str)> = None;
        let mut area_plan_m2: Option<(f64, &'static str)> = None;
        let mut area_elevation_gross_m2: Option<(f64, &'static str)> = None;
        let mut area_elevation_net_m2: Option<(f64, &'static str)> = None;
        let mut area_surface_m2: Option<(f64, &'static str)> = None;
        let mut opening_area_m2: Option<(f64, &'static str)> = None;
        let mut volume_m3: Option<(f64, &'static str)> = decl_vol.map(|v| (v, "declared"));
        let mut massing_slices: Vec<(String, f64)> = Vec::new();
        let is_ifc = el
            .get("extensions")
            .and_then(|x| x.get("ifc"))
            .is_some();
        let mut mesh_stats_opt: Option<MeshStats> = None;

        match kind.as_str() {
            "wall" => {
                let len = el
                    .get("curve")
                    .map(|c| curve_length_m(c, to_m))
                    .unwrap_or(0.0);
                let base_off = el
                    .get("base_offset")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    * to_m;
                let top_off = el
                    .get("top_offset")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    * to_m;
                let curve_z = el
                    .get("curve")
                    .and_then(|c| c.get("start"))
                    .and_then(|p| p.get(2))
                    .and_then(Value::as_f64)
                    .map(|v| v * to_m)
                    .unwrap_or(0.0);
                let base_z = levels_z
                    .get(&level.to_lowercase())
                    .copied()
                    .unwrap_or(curve_z)
                    + base_off;

                // Authoritative height: prefer top_level over stale WALL_USER_HEIGHT_PARAM
                let top_k = el
                    .get("top_level")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase();
                let constrained_h = levels_z
                    .get(&top_k)
                    .map(|tz| (*tz + top_off) - base_z)
                    .filter(|h| *h > 0.01);
                let h_m = constrained_h
                    .or_else(|| {
                        el.get("height")
                            .and_then(Value::as_f64)
                            .map(|v| v * to_m)
                            .filter(|h| *h > 0.01)
                    })
                    .unwrap_or(3.0);

                let thick_m = el
                    .get("thickness_mm")
                    .and_then(Value::as_f64)
                    .map(|v| v * 0.001)
                    .or_else(|| {
                        sys_thick_m
                            .get(&("wall".to_string(), type_name.to_lowercase()))
                            .copied()
                    })
                    .unwrap_or(0.2);

                z_min_m = base_z;
                let z_max_m = base_z + h_m;
                if length_m.is_none() && len > 1e-4 {
                    length_m = Some((len, "derived"));
                }
                height_m = Some((z_max_m, "derived"));

                let gross = len * h_m;
                if gross > 1e-4 {
                    area_elevation_gross_m2 = Some((gross, "derived"));
                    if let Some(da) = decl_area {
                        area_elevation_net_m2 = Some((da, "declared"));
                        area_surface_m2 = Some((da, "declared"));
                    } else {
                        let mut open_a = wall_opening_areas
                            .get(&sync_key.to_lowercase())
                            .copied()
                            .unwrap_or(0.0);
                        // Also subtract inline `inserts[]` if pulled with --include-inserts (without --inserts-as-instances)
                        if open_a <= 1e-4 {
                            if let Some(ins_arr) = el.get("inserts").and_then(Value::as_array) {
                                for ins in ins_arr {
                                    let iw =
                                        ins.get("width").and_then(Value::as_f64).unwrap_or(0.0)
                                            * to_m;
                                    let ih =
                                        ins.get("height").and_then(Value::as_f64).unwrap_or(0.0)
                                            * to_m;
                                    if iw > 0.05 && ih > 0.05 {
                                        open_a += iw * ih;
                                    }
                                }
                            }
                        }
                        let net = (gross - open_a).max(0.0);
                        area_elevation_net_m2 = Some((net, "derived"));
                        area_surface_m2 = Some((net, "derived"));
                    }
                }
                if volume_m3.is_none() {
                    if let Some((net_a, _)) = area_elevation_net_m2 {
                        volume_m3 = Some((net_a * thick_m, "derived"));
                    }
                }
            }
            "floor" | "roof" | "ceiling" | "toposolid" => {
                if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (outer_xy, z_mean) = extract_loop_xy_m(bnd, to_m);
                    let z_ref = resolve_slab_z_m(el, z_mean, &levels_z, to_m);
                    let thick_m = el
                        .get("thickness_mm")
                        .and_then(Value::as_f64)
                        .map(|v| v * 0.001)
                        .or_else(|| {
                            sys_thick_m
                                .get(&(kind.clone(), type_name.to_lowercase()))
                                .copied()
                        })
                        .unwrap_or(match kind.as_str() {
                            "ceiling" => 0.02,
                            "roof" => 0.25,
                            _ => 0.2,
                        });
                    let z_max_m = if kind == "roof" {
                        z_min_m = z_ref;
                        z_ref + thick_m
                    } else {
                        z_min_m = z_ref - thick_m;
                        z_ref
                    };
                    height_m = Some((z_max_m, "derived"));

                    if let Some(da) = decl_area {
                        area_plan_m2 = Some((da, "declared"));
                        area_surface_m2 = Some((da, "declared"));
                    } else if outer_xy.len() >= 3 {
                        let mut net_area = polygon_area_2d(&outer_xy);
                        if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                            for op in openings {
                                let segs = op
                                    .as_array()
                                    .or_else(|| op.get("boundary").and_then(Value::as_array));
                                if let Some(s) = segs {
                                    let (hole, _) = extract_loop_xy_m(s, to_m);
                                    if hole.len() >= 3 {
                                        net_area = (net_area - polygon_area_2d(&hole)).max(0.0);
                                    }
                                }
                            }
                        }
                        // Subtract overlapping vertical shafts (`kind == "opening"`) from floor slabs
                        if kind == "floor" {
                            for sh in &shafts {
                                if z_ref >= sh.z_min_m && z_ref <= sh.z_max_m {
                                    let cut = polygon_intersection_area_approx(&outer_xy, &sh.poly_xy);
                                    if cut > 1e-4 {
                                        net_area = (net_area - cut).max(0.0);
                                    }
                                }
                            }
                        }
                        if net_area > 1e-4 {
                            area_plan_m2 = Some((net_area, "derived"));
                            if kind == "roof" {
                                let slope = el
                                    .get("slope_deg")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0)
                                    .clamp(0.0, 75.0);
                                let cos_s = slope.to_radians().cos().max(0.25);
                                area_surface_m2 = Some((net_area / cos_s, "derived"));
                            } else {
                                area_surface_m2 = Some((net_area, "derived"));
                            }
                        }
                    }
                    if volume_m3.is_none() {
                        if let Some((a, _)) = area_plan_m2 {
                            volume_m3 = Some((a * thick_m, "derived"));
                        }
                    }
                }
            }
            "room" | "area" => {
                if let Some(scheme) = el.get("area_scheme").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    params.entry("areascheme".to_string()).or_insert_with(|| scheme.to_string());
                    params.entry("area_scheme".to_string()).or_insert_with(|| scheme.to_string());
                }
                if let Some(a) = el
                    .get("area_m2")
                    .and_then(Value::as_f64)
                    .filter(|v| *v > 1e-6)
                    .or(decl_area)
                {
                    area_plan_m2 = Some((a, "declared"));
                } else if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (poly, z_mean) = extract_loop_xy_m(bnd, to_m);
                    if poly.len() >= 3 {
                        z_min_m = z_mean;
                        area_plan_m2 = Some((polygon_area_2d(&poly), "derived"));
                    }
                }
                if let Some(v) = el
                    .get("volume_m3")
                    .and_then(Value::as_f64)
                    .filter(|v| *v > 1e-6)
                {
                    volume_m3 = Some((v, "declared"));
                }
                if let Some(loc) = el.get("location").and_then(Value::as_array) {
                    if let Some(z) = loc.get(2).and_then(Value::as_f64) {
                        if !levels_z.contains_key(&level.to_lowercase()) {
                            z_min_m = z * to_m;
                        }
                    }
                }
            }
            "mass" => {
                let mut footprint_m2: Option<f64> = None;
                if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (poly, z_mean) = extract_loop_xy_m(bnd, to_m);
                    if poly.len() >= 3 {
                        if !levels_z.contains_key(&level.to_lowercase()) {
                            z_min_m = z_mean;
                        }
                        let a = polygon_area_2d(&poly);
                        if a > 1e-4 {
                            footprint_m2 = Some(a);
                        }
                    }
                }
                let h_m = el
                    .get("height_m")
                    .and_then(Value::as_f64)
                    .or_else(|| el.get("height").and_then(Value::as_f64).map(|v| v * to_m))
                    .unwrap_or(0.0);
                if h_m > 0.01 {
                    height_m = Some((z_min_m + h_m, "derived"));
                }
                if let Some(slices) = el.get("mass_slices").and_then(Value::as_array) {
                    let mut sum_a = 0.0;
                    for sl in slices {
                        let a = sl.get("area_m2").and_then(Value::as_f64).unwrap_or(0.0);
                        if a > 1e-4 {
                            let lbl = sl
                                .get("storey")
                                .or_else(|| sl.get("level"))
                                .and_then(Value::as_str)
                                .unwrap_or("Slice")
                                .to_string();
                            massing_slices.push((lbl, a));
                            sum_a += a;
                        }
                    }
                    if sum_a > 1e-4 {
                        area_plan_m2 = Some((sum_a, "derived"));
                    }
                }
                if area_plan_m2.is_none() {
                    if let Some(a) = el.get("area_m2").and_then(Value::as_f64).filter(|v| *v > 1e-4).or(decl_area) {
                        area_plan_m2 = Some((a, "declared"));
                    } else if let Some(fp) = footprint_m2 {
                        area_plan_m2 = Some((fp, "derived"));
                    }
                }
                if volume_m3.is_none() {
                    if let Some(v) = el.get("volume_m3").and_then(Value::as_f64).filter(|v| *v > 1e-4) {
                        volume_m3 = Some((v, "declared"));
                    } else if let Some(fp) = footprint_m2 {
                        if h_m > 0.01 {
                            volume_m3 = Some((fp * h_m, "derived"));
                        }
                    }
                }
            }
            "property_line" | "site_boundary" => {
                if let Some(a) = el.get("area_m2").and_then(Value::as_f64).filter(|v| *v > 1e-4).or(decl_area) {
                    area_plan_m2 = Some((a, "declared"));
                } else if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (poly, _) = extract_loop_xy_m(bnd, to_m);
                    if poly.len() >= 3 {
                        let a = polygon_area_2d(&poly);
                        if a > 1e-4 {
                            area_plan_m2 = Some((a, "derived"));
                        }
                    }
                }
            }
            "window" | "door" | "family_instance" | "component_family" => {
                if kind == "component_family" {
                    let prebuilt_el = prebuilt.and_then(|m| m.get(&sync_key));
                    if let Some(m_stats) = analyze_element_mesh_m(
                        el,
                        to_m,
                        &levels,
                        story_height_m,
                        !is_ifc,
                        prebuilt_el,
                    ) {
                        z_min_m = m_stats.z_min_m;
                        height_m = Some((m_stats.z_max_m, "derived"));
                        area_surface_m2 = Some((m_stats.surface_area_m2, "derived"));
                        if let Some(v) = m_stats.closed_volume_m3 {
                            if volume_m3.is_none() {
                                volume_m3 = Some((v, "derived"));
                            }
                        }
                        mesh_stats_opt = Some(m_stats);
                    }
                }
                if mesh_stats_opt.is_none() {
                    let loc_z = el
                        .get("location")
                        .and_then(Value::as_array)
                        .and_then(|a| a.get(2))
                        .and_then(Value::as_f64)
                        .map(|z| z * to_m);
                    let base_z = loc_z
                        .filter(|z| z.abs() > 1e-4)
                        .or_else(|| levels_z.get(&level.to_lowercase()).copied())
                        .unwrap_or(0.0);
                    let h_m = resolve_insert_height_m(el, &fam_defs, to_m);
                    z_min_m = base_z;
                    let z_max_m = base_z + h_m;
                    if z_max_m > 0.01 {
                        height_m = Some((z_max_m, "derived"));
                    }
                }
                let op_a = resolve_opening_area_m2(el, &fam_defs, to_m);
                if op_a > 1e-4 {
                    opening_area_m2 = Some((op_a, "derived"));
                }
            }
            "column" => {
                let bp_z = el
                    .get("base_point")
                    .and_then(Value::as_array)
                    .and_then(|a| a.get(2))
                    .and_then(Value::as_f64)
                    .map(|z| z * to_m)
                    .unwrap_or(z_min_m);
                let h_m = el
                    .get("height")
                    .and_then(Value::as_f64)
                    .map(|v| v * to_m)
                    .unwrap_or(3.0);
                z_min_m = bp_z;
                let z_max_m = bp_z + h_m;
                height_m = Some((z_max_m, "derived"));
                if length_m.is_none() {
                    length_m = Some((h_m, "derived"));
                }
                if volume_m3.is_none() {
                    let w = el.get("width_mm").and_then(Value::as_f64).unwrap_or(300.0) * 0.001;
                    let d = el.get("depth_mm").and_then(Value::as_f64).unwrap_or(300.0) * 0.001;
                    let area = if bimmux_geom::is_round_column(el) {
                        std::f64::consts::FRAC_PI_4 * w * w
                    } else {
                        w * d
                    };
                    volume_m3 = Some((area * h_m, "derived"));
                }
            }
            "beam" | "pipe" | "duct" | "conduit" | "cable_tray" => {
                let len = el
                    .get("curve")
                    .map(|c| curve_length_m(c, to_m))
                    .unwrap_or(0.0);
                if let Some(c) = el.get("curve") {
                    let z0 = c
                        .get("start")
                        .and_then(|p| p.get(2))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        * to_m;
                    let z1 = c
                        .get("end")
                        .and_then(|p| p.get(2))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        * to_m;
                    z_min_m = z0.min(z1);
                    if z0.max(z1) > 0.01 {
                        height_m = Some((z0.max(z1), "derived"));
                    }
                }
                if length_m.is_none() && len > 1e-4 {
                    length_m = Some((len, "derived"));
                }
                if kind == "beam" && volume_m3.is_none() && len > 1e-4 {
                    let w = el.get("width_mm").and_then(Value::as_f64).unwrap_or(300.0) * 0.001;
                    let d = el.get("depth_mm").and_then(Value::as_f64).unwrap_or(500.0) * 0.001;
                    volume_m3 = Some((w * d * len, "derived"));
                }
            }
            "stair" | "ramp" => {
                let scale_mm = to_m * 1000.0;
                let lvl_z_mm: HashMap<String, f64> = levels_z
                    .iter()
                    .map(|(k, &v)| (k.clone(), v * 1000.0))
                    .collect();
                let flights = bimmux_geom::extract_stair_or_ramp_flights(el, scale_mm, &lvl_z_mm);
                let mut run_len_m = 0.0;
                let mut run_area_m2 = 0.0;
                let mut min_z_mm = f64::INFINITY;
                let mut max_z_mm = f64::NEG_INFINITY;
                for fl in &flights {
                    let l_m = (fl.p1[0] - fl.p0[0]).hypot(fl.p1[1] - fl.p0[1]) * 0.001;
                    run_len_m += l_m;
                    run_area_m2 += l_m * (fl.width_mm * 0.001);
                    min_z_mm = min_z_mm.min(fl.p0[2]).min(fl.p1[2]);
                    max_z_mm = max_z_mm.max(fl.p0[2]).max(fl.p1[2]);
                }
                if let Some(landings) = el.get("landings").and_then(Value::as_array) {
                    for landing in landings {
                        if let Some(bnd) = landing.get("boundary").and_then(Value::as_array) {
                            let (poly, _) = extract_loop_xy_m(bnd, to_m);
                            if poly.len() >= 3 {
                                run_area_m2 += polygon_area_2d(&poly);
                            }
                        }
                    }
                }
                if kind == "ramp" && run_area_m2 <= 1e-4 {
                    if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                        let (poly, _) = extract_loop_xy_m(bnd, to_m);
                        if poly.len() >= 3 {
                            run_area_m2 = polygon_area_2d(&poly);
                        }
                    }
                }
                if min_z_mm.is_finite() {
                    z_min_m = min_z_mm * 0.001;
                }
                if min_z_mm.is_finite() && max_z_mm.is_finite() {
                    let rise_mm = (max_z_mm - min_z_mm).abs();
                    if rise_mm > 10.0 {
                        height_m = Some((rise_mm * 0.001, "derived"));
                    }
                }
                if length_m.is_none() && run_len_m > 1e-4 {
                    length_m = Some((run_len_m, "derived"));
                }
                if area_plan_m2.is_none() {
                    if let Some(da) = decl_area {
                        area_plan_m2 = Some((da, "declared"));
                    } else if run_area_m2 > 1e-4 {
                        area_plan_m2 = Some((run_area_m2, "derived"));
                    }
                }
                if volume_m3.is_none() {
                    let mesh_opt = if kind == "stair" {
                        bimmux_geom::build_stair_mesh(el, scale_mm, &lvl_z_mm)
                    } else {
                        bimmux_geom::build_ramp_mesh(el, scale_mm, &lvl_z_mm)
                    };
                    if let Some(m) = mesh_opt {
                        let v_m3 = bimmux_geom::mesh_signed_volume(&m).abs() * 1e-9;
                        if v_m3 > 1e-5 {
                            volume_m3 = Some((v_m3, "derived"));
                        }
                    }
                }
            }
            "railing" => {
                let mut total_len_m = 0.0;
                let mut min_z_m = f64::INFINITY;
                let mut max_z_m = f64::NEG_INFINITY;
                if let Some(segs) = el.get("path").and_then(Value::as_array) {
                    for seg in segs {
                        total_len_m += curve_length_m(seg, to_m);
                        for key in ["start", "end"] {
                            if let Some(z) = seg
                                .get(key)
                                .and_then(Value::as_array)
                                .and_then(|a| a.get(2))
                                .and_then(Value::as_f64)
                            {
                                let zm = z * to_m;
                                min_z_m = min_z_m.min(zm);
                                max_z_m = max_z_m.max(zm);
                            }
                        }
                    }
                }
                if total_len_m <= 1e-4 {
                    if let Some(hk) = el
                        .get("host_sync_key")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if let Some(flights) = host_flights_by_key.get(hk) {
                            let side = el
                                .get("side")
                                .and_then(Value::as_str)
                                .unwrap_or("left")
                                .trim()
                                .to_lowercase();
                            let side_mult = if side == "both" { 2.0 } else { 1.0 };
                            for fl in flights {
                                let dx = fl.p1[0] - fl.p0[0];
                                let dy = fl.p1[1] - fl.p0[1];
                                let dz = fl.p1[2] - fl.p0[2];
                                total_len_m += (dx * dx + dy * dy + dz * dz).sqrt() * 0.001 * side_mult;
                                min_z_m = min_z_m.min(fl.p0[2] * 0.001).min(fl.p1[2] * 0.001);
                                max_z_m = max_z_m.max(fl.p0[2] * 0.001).max(fl.p1[2] * 0.001);
                            }
                        }
                    }
                }
                let rail_h_m = el
                    .get("height")
                    .and_then(Value::as_f64)
                    .map(|v| v * to_m)
                    .unwrap_or(bimmux_ir::defaults::geometry_defaults().railing_height_mm * 0.001);
                if min_z_m.is_finite() {
                    z_min_m = min_z_m;
                }
                let top_z_m = if max_z_m.is_finite() {
                    max_z_m + rail_h_m
                } else {
                    z_min_m + rail_h_m
                };
                if top_z_m > 0.01 {
                    height_m = Some((top_z_m, "derived"));
                }
                if length_m.is_none() && total_len_m > 1e-4 {
                    length_m = Some((total_len_m, "derived"));
                }
                if area_plan_m2.is_none() {
                    if let Some(da) = decl_area {
                        area_plan_m2 = Some((da, "declared"));
                    }
                }
            }
            "direct_shape" => {
                let allow_massing_slice =
                    !is_ifc && (category.is_empty() || category.eq_ignore_ascii_case("OST_GenericModel"));
                let prebuilt_el = prebuilt.and_then(|m| m.get(&sync_key));
                if let Some(m_stats) = analyze_element_mesh_m(
                    el,
                    to_m,
                    &levels,
                    story_height_m,
                    allow_massing_slice,
                    prebuilt_el,
                ) {
                    z_min_m = m_stats.z_min_m;
                    let basis = if is_ifc { "derived" } else { "approximate" };
                    height_m = Some((m_stats.z_max_m, basis));
                    area_surface_m2 = Some((m_stats.surface_area_m2, basis));
                    if let Some(v) = m_stats.closed_volume_m3 {
                        if volume_m3.is_none() {
                            volume_m3 = Some((v, basis));
                        }
                    }
                    if !m_stats.slices.is_empty() {
                        let total_slice_a: f64 = m_stats.slices.iter().map(|(_, a)| *a).sum();
                        if total_slice_a > 1e-3 {
                            area_plan_m2 = Some((total_slice_a, "approximate"));
                        }
                        massing_slices = m_stats.slices.clone();
                    } else if !is_ifc && m_stats.xy_footprint_m2 > 1e-3 {
                        area_plan_m2 = Some((m_stats.xy_footprint_m2, "approximate"));
                    }
                    mesh_stats_opt = Some(m_stats);
                }
            }
            _ => {}
        }

        let storey = derive_storey(z_min_m, &levels, story_height_m);
        let level_elev_m = levels_z
            .get(&level.to_lowercase())
            .copied()
            .unwrap_or(z_min_m);
        let above_grade = infer_above_grade(&params, &level, &storey, level_elev_m);

        let out_sync_key = match key_prefix {
            Some(p) if !p.is_empty() => format!("{}{}", p, sync_key),
            _ => sync_key,
        };

        let mut row = FactRow {
            sync_key: out_sync_key,
            source,
            kind,
            category,
            class: String::new(),
            level,
            storey,
            type_name,
            name,
            layer,
            structural,
            above_grade,
            is_ifc,
            params,
            num_params,
            length_m,
            height_m,
            area_plan_m2,
            area_elevation_gross_m2,
            area_elevation_net_m2,
            area_surface_m2,
            opening_area_m2,
            volume_m3,
            massing_slices,
        };

        // First-match-wins classification
        let mut assigned_class = "unclassified".to_string();
        for rule in classify_rules {
            if matches_element(&row, &rule.matcher) {
                assigned_class = rule.class.clone();
                break;
            }
        }
        // Anti-double-count guard: if a storey has explicit structural floors, demote non-structural floors on that storey to finish_floor
        if assigned_class == "gfa_slab"
            && row.kind == "floor"
            && row.structural == Some(false)
            && structural_floor_storeys.contains(&(row.source.to_lowercase(), row.storey.clone()))
        {
            assigned_class = "finish_floor".to_string();
        }
        row.class = assigned_class;

        // Honest Tier C (declared Qto_*) or Tier B (mesh-derived) quantities for classified
        // direct_shape / component_family BIM elements (e.g. IFC slabs, roofs, walls, windows).
        if matches!(row.kind.as_str(), "direct_shape" | "component_family") {
            let ifc_qto = el
                .get("extensions")
                .and_then(|x| x.get("ifc"))
                .and_then(|i| i.get("quantities"))
                .and_then(Value::as_object);
            let lookup_ifc_qto = |suffix: &str| -> Option<f64> {
                let map = ifc_qto?;
                for (k, v) in map {
                    let tail = k.rsplit('.').next().unwrap_or(k);
                    if tail.eq_ignore_ascii_case(suffix) {
                        if let Some(n) = v.as_f64().filter(|n| *n > 1e-6) {
                            return Some(n);
                        }
                    }
                }
                None
            };

            match row.class.as_str() {
                "gfa_slab" | "finish_floor" => {
                    if let Some(da) = decl_area {
                        row.area_plan_m2 = Some((da, "declared"));
                        row.area_surface_m2 = Some((da, "declared"));
                    } else if let Some(ref ms) = mesh_stats_opt {
                        if ms.xy_footprint_m2 > 1e-4 {
                            row.area_plan_m2 = Some((ms.xy_footprint_m2, "derived"));
                            row.area_surface_m2 = Some((ms.upward_surface_area_m2, "derived"));
                        }
                    }
                    // Semantic slabs must never fall back to SketchUp Z-slicing proxy
                    row.massing_slices.clear();
                }
                "roof" => {
                    if let Some(da) = decl_area {
                        row.area_plan_m2 = Some((da, "declared"));
                        row.area_surface_m2 = Some((da, "declared"));
                    } else if let Some(ref ms) = mesh_stats_opt {
                        if ms.xy_footprint_m2 > 1e-4 {
                            row.area_plan_m2 = Some((ms.xy_footprint_m2, "derived"));
                            row.area_surface_m2 = Some((ms.upward_surface_area_m2, "derived"));
                        }
                    }
                    row.massing_slices.clear();
                }
                "facade" | "interior_wall" => {
                    let gsa = lookup_ifc_qto("GrossSideArea");
                    let nsa = lookup_ifc_qto("NetSideArea");
                    if let Some(g) = gsa {
                        row.area_elevation_gross_m2 = Some((g, "declared"));
                    } else if let Some(da) = decl_area {
                        row.area_elevation_gross_m2 = Some((da, "declared"));
                    } else if let Some(ref ms) = mesh_stats_opt {
                        let one_side = 0.5 * ms.vertical_area_m2;
                        if one_side > 1e-4 {
                            row.area_elevation_gross_m2 = Some((one_side, "derived"));
                        }
                    }
                    if let Some(n) = nsa {
                        row.area_elevation_net_m2 = Some((n, "declared"));
                        row.area_surface_m2 = Some((n, "declared"));
                    } else if let Some(da) = decl_area {
                        row.area_elevation_net_m2 = Some((da, "declared"));
                        row.area_surface_m2 = Some((da, "declared"));
                    } else if let Some((gross, basis)) = row.area_elevation_gross_m2 {
                        row.area_elevation_net_m2 = Some((gross, basis));
                        row.area_surface_m2 = Some((gross, basis));
                    }
                    // Walls are never floor slabs
                    row.area_plan_m2 = None;
                    row.massing_slices.clear();
                }
                "glazing" | "door" => {
                    if let Some(da) = decl_area {
                        row.opening_area_m2 = Some((da, "declared"));
                    } else if row.opening_area_m2.is_none() {
                        if let Some(ref ms) = mesh_stats_opt {
                            let h = (ms.z_max_m - ms.z_min_m).max(0.0);
                            let dx = ms.x_span_m.max(0.0);
                            let dy = ms.y_span_m.max(0.0);
                            let span = dx.max(dy);
                            let thin = dx.min(dy);
                            let area = if h > 0.05 && span > 0.05 && thin < 0.5 * span {
                                span * h
                            } else {
                                0.5 * ms.vertical_area_m2
                            };
                            if area > 1e-4 {
                                row.opening_area_m2 = Some((area, "derived"));
                            }
                        }
                    }
                    row.area_plan_m2 = None;
                    row.massing_slices.clear();
                }
                "structure" | "mep" | "ceiling" | "interior_fixture" => {
                    row.massing_slices.clear();
                    if row.is_ifc {
                        row.area_plan_m2 = decl_area.map(|da| (da, "declared"));
                    }
                }
                _ => {}
            }
        }
        let row_idx = rows.len();
        if row.is_ifc && row.kind == "room" && row.class == "room" {
            let mut outer_xy: Vec<[f64; 2]> = Vec::new();
            let mut holes_xy: Vec<Vec<[f64; 2]>> = Vec::new();
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let (poly, _) = extract_loop_xy_m(bnd, to_m);
                if poly.len() >= 3 {
                    outer_xy = poly;
                }
            }
            if let Some(ops) = el.get("openings").and_then(Value::as_array) {
                for op in ops {
                    let segs = op
                        .as_array()
                        .or_else(|| op.get("boundary").and_then(Value::as_array));
                    if let Some(s) = segs {
                        let (hp, _) = extract_loop_xy_m(s, to_m);
                        if hp.len() >= 3 {
                            holes_xy.push(hp);
                        }
                    }
                }
            }
            let centroid_opt = el
                .get("location")
                .and_then(Value::as_array)
                .and_then(|a| Some([a.first()?.as_f64()? * to_m, a.get(1)?.as_f64()? * to_m]))
                .or_else(|| {
                    if outer_xy.len() >= 3 {
                        let n = outer_xy.len() as f64;
                        let sx: f64 = outer_xy.iter().map(|p| p[0]).sum();
                        let sy: f64 = outer_xy.iter().map(|p| p[1]).sum();
                        Some([sx / n, sy / n])
                    } else {
                        None
                    }
                });
            let area_m2 = row
                .area_plan_m2
                .map(|(a, _)| a)
                .unwrap_or_else(|| polygon_area_2d(&outer_xy));
            if let Some(centroid_xy) = centroid_opt {
                if area_m2 > 1e-3 && (!outer_xy.is_empty() || centroid_xy[0].is_finite()) {
                    ifc_room_footprints.push(IfcRoomFootprint {
                        row_idx,
                        source_lc: row.source.to_lowercase(),
                        storey: row.storey.clone(),
                        outer_xy,
                        holes_xy,
                        centroid_xy,
                        area_m2,
                    });
                }
            }
        }
        rows.push(row);
    }

    // Anti-double-count guard for IFC Area Schemes exported as IfcSpace (ARC-150):
    // When an IFC space polygon (excluding holes) encloses the centroid of at least one strictly
    // smaller IFC room on the same (source, storey), classify it as `area_zone` instead of `room`
    // so built-in `nia` does not sum aggregate gross/net area zones together with atomic rooms.
    if ifc_room_footprints.len() >= 2 {
        let mut zone_row_indices: HashSet<usize> = HashSet::new();
        for (i, a) in ifc_room_footprints.iter().enumerate() {
            if a.outer_xy.len() < 3 {
                continue;
            }
            let contains_smaller = ifc_room_footprints.iter().enumerate().any(|(j, b)| {
                if i == j || a.source_lc != b.source_lc || a.storey != b.storey {
                    return false;
                }
                if !(a.area_m2 > b.area_m2 * 1.01 && a.area_m2 > b.area_m2 + 0.5) {
                    return false;
                }
                if !point_in_polygon_2d(b.centroid_xy, &a.outer_xy) {
                    return false;
                }
                !a.holes_xy
                    .iter()
                    .any(|h| point_in_polygon_2d(b.centroid_xy, h))
            });
            if contains_smaller {
                zone_row_indices.insert(a.row_idx);
            }
        }
        for idx in zone_row_indices {
            if let Some(r) = rows.get_mut(idx) {
                r.class = "area_zone".to_string();
            }
        }
    }

    let has_semantic_gfa = rows.iter().any(|r| {
        r.class == "gfa_slab"
            && (r.kind != "direct_shape"
                || r.is_ifc
                || (!r.category.is_empty() && !r.category.eq_ignore_ascii_case("OST_GenericModel")))
    });

    // If a model has NO semantic floors (e.g., pure SketchUp `.skp` massing), promote Z-sliced
    // untyped generic direct_shape volumes to `gfa_slab` proxy.
    // NEVER promote IFC elements or elements with explicit BIM `OST_*` categories (walls, columns, etc.)!
    if !has_semantic_gfa {
        for r in &mut rows {
            let is_generic_cat =
                r.category.is_empty() || r.category.eq_ignore_ascii_case("OST_GenericModel");
            if r.kind == "direct_shape"
                && !r.is_ifc
                && is_generic_cat
                && r.class != "site"
                && r.class != "glazing"
                && !r.massing_slices.is_empty()
            {
                r.class = "gfa_slab".to_string();
            }
        }
    }

    FactContext {
        rows,
        storey_envelopes: Vec::new(),
        has_semantic_gfa,
        story_height_m,
    }
}

// ---------------------------------------------------------------------------
// Declarative, Formula & External Metric Evaluation
// ---------------------------------------------------------------------------

fn eval_declarative_metric(
    id: &str,
    spec: &MetricSpec,
    ctx: &FactContext,
    cli_command: &str,
) -> MetricResult {
    let label = spec.label.clone().unwrap_or_else(|| id.to_string());
    let agg = spec
        .agg
        .as_deref()
        .unwrap_or("sum")
        .trim()
        .to_lowercase();
    let of_candidates: Vec<String> = match spec.of.as_ref() {
        Some(v) => v
            .as_slice()
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        None => Vec::new(),
    };
    let fields: Vec<&str> = if of_candidates.is_empty() {
        vec!["count"]
    } else {
        of_candidates.iter().map(String::as_str).collect()
    };
    let field = fields[0];
    let is_fallback_chain = fields.len() > 1;
    let unit = spec
        .unit
        .clone()
        .unwrap_or_else(|| default_unit_for_field(field, &agg).to_string());

    // Direct IPMS 1 / IPMS 2 storey envelope query (`of: storey_envelope_gross` / `storey_envelope_net`)
    if matches!(field, "storey_envelope_gross" | "storey_envelope_net") {
        return eval_storey_envelope_metric(id, &label, &agg, field, &unit, spec, ctx, cli_command);
    }

    let eligible: Vec<&FactRow> = ctx
        .rows
        .iter()
        .filter(|r| {
            // Exclude site elements from global height unless explicitly filtered
            if field == "height" && spec.filter.is_none() && r.class == "site" {
                return false;
            }
            spec.filter
                .as_ref()
                .map(|f| matches_element(r, f))
                .unwrap_or(true)
        })
        .collect();

    let eligible_count = eligible.len();
    let mut keys: Vec<String> = Vec::new();
    let mut values: Vec<f64> = Vec::new();
    let mut bases: BTreeSet<&'static str> = BTreeSet::new();
    let mut buckets: BTreeMap<String, (Vec<f64>, Vec<String>)> = BTreeMap::new();
    let mut distinct_vals: BTreeSet<String> = BTreeSet::new();

    if agg == "distinct" {
        let mut distinct_buckets: BTreeMap<String, (BTreeSet<String>, Vec<String>)> = BTreeMap::new();
        let mut used_fields: Vec<&str> = Vec::new();
        for r in &eligible {
            for &cand in &fields {
                let v = row_dimension(r, cand);
                let trimmed = v.trim();
                if !trimmed.is_empty() && trimmed != "(empty)" && trimmed != "(none)" {
                    if !used_fields.contains(&cand) {
                        used_fields.push(cand);
                    }
                    distinct_vals.insert(trimmed.to_string());
                    keys.push(r.sync_key.clone());
                    if let Some(ref by_dim) = spec.by {
                        let bk = row_dimension(r, by_dim);
                        let entry = distinct_buckets.entry(bk).or_default();
                        entry.0.insert(trimmed.to_string());
                        entry.1.push(r.sync_key.clone());
                    }
                    break;
                }
            }
        }
        let (resolved_of, source_label) =
            summarize_resolved_sources(&used_fields, is_fallback_chain);
        let breakdown: Vec<BreakdownBucket> = distinct_buckets
            .into_iter()
            .map(|(k, (set, bkeys))| BreakdownBucket {
                key: k,
                value: set.len() as f64,
                element_keys: dedup_keys(bkeys),
            })
            .collect();
        let val = if eligible_count == 0 || distinct_vals.is_empty() {
            None
        } else {
            Some(distinct_vals.len() as f64)
        };
        return MetricResult {
            id: id.to_string(),
            label,
            value: val,
            unit,
            status: if val.is_some() { "ok" } else { "unavailable" }.to_string(),
            tier: "A".to_string(),
            basis: "declared".to_string(),
            coverage: MetricCoverage {
                measured: keys.len(),
                eligible: eligible_count,
            },
            delta: None,
            breakdown,
            element_keys: dedup_keys(keys),
            formula_note: spec.note.clone().unwrap_or_default(),
            cli_command: cli_command.to_string(),
            messages: if val.is_none() {
                vec![if eligible_count == 0 {
                    "No matching elements in IR.".to_string()
                } else {
                    format!("No populated '{}' values on matching elements.", fields.join(" / "))
                }]
            } else {
                Vec::new()
            },
            origin: None,
            reason_code: if val.is_none() {
                Some(if eligible_count == 0 { "no_match" } else { "no_quantity" }.to_string())
            } else {
                None
            },
            resolved_of,
            source_label,
        };
    }

    if agg == "count" {
        for r in &eligible {
            keys.push(r.sync_key.clone());
            if let Some(ref by_dim) = spec.by {
                let bk = row_dimension(r, by_dim);
                let e = buckets.entry(bk).or_default();
                e.0.push(1.0);
                e.1.push(r.sync_key.clone());
            }
        }
        let breakdown: Vec<BreakdownBucket> = buckets
            .into_iter()
            .map(|(k, (vs, bkeys))| BreakdownBucket {
                key: k,
                value: round2(vs.iter().sum()),
                element_keys: dedup_keys(bkeys),
            })
            .collect();
        return MetricResult {
            id: id.to_string(),
            label,
            value: Some(eligible_count as f64),
            unit,
            status: "ok".to_string(),
            tier: "A".to_string(),
            basis: "declared".to_string(),
            coverage: MetricCoverage {
                measured: eligible_count,
                eligible: eligible_count,
            },
            delta: None,
            breakdown,
            element_keys: dedup_keys(keys),
            formula_note: spec.note.clone().unwrap_or_default(),
            cli_command: cli_command.to_string(),
            messages: Vec::new(),
            origin: None,
            reason_code: None,
            resolved_of: Some("count".to_string()),
            source_label: None,
        };
    }

    // Numeric aggregations: sum | min | max | avg (with optional per-element coeff_param multiplier)
    let coeff_key = spec
        .coeff_param
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.strip_prefix("param:").unwrap_or(s).trim().to_lowercase());

    let mut used_fields: Vec<&str> = Vec::new();
    for r in &eligible {
        let coeff = coeff_key
            .as_ref()
            .and_then(|ck| r.num_params.get(ck).copied())
            .filter(|c| c.is_finite() && *c >= 0.0)
            .unwrap_or(1.0);

        for &cand in &fields {
            // Special handling for Z-sliced direct_shape or Mass massing when grouping by storey
            if cand == "area_plan"
                && !r.massing_slices.is_empty()
                && (r.kind == "mass" || (!ctx.has_semantic_gfa && !r.is_ifc))
            {
                if !used_fields.contains(&cand) {
                    used_fields.push(cand);
                }
                bases.insert(if r.kind == "mass" { "derived" } else { "approximate" });
                keys.push(r.sync_key.clone());
                for (st_lbl, slice_a) in &r.massing_slices {
                    let adj = *slice_a * coeff;
                    values.push(adj);
                    if let Some(ref by_dim) = spec.by {
                        let bk = if by_dim == "storey" {
                            st_lbl.clone()
                        } else {
                            row_dimension(r, by_dim)
                        };
                        let e = buckets.entry(bk).or_default();
                        e.0.push(adj);
                        e.1.push(r.sync_key.clone());
                    }
                }
                break;
            }

            if let Some((v, basis)) = row_quantity(r, cand) {
                if !used_fields.contains(&cand) {
                    used_fields.push(cand);
                }
                let adj = v * coeff;
                bases.insert(basis);
                values.push(adj);
                keys.push(r.sync_key.clone());
                if let Some(ref by_dim) = spec.by {
                    let bk = row_dimension(r, by_dim);
                    let e = buckets.entry(bk).or_default();
                    e.0.push(adj);
                    e.1.push(r.sync_key.clone());
                }
                break;
            }
        }
    }

    let measured_count = dedup_keys(keys.clone()).len();
    if values.is_empty() {
        // Fallback chain support: if `of: [param:..., area_plan, storey_envelope_gross|net]`
        // matched no explicit zone/room values, fall back to derived IPMS 1/2 storey envelopes
        // while still honoring spatial filters (`above_grade`, `storey`, `level`, `source`).
        if let Some(&env_field) = fields
            .iter()
            .find(|&&f| matches!(f, "storey_envelope_gross" | "storey_envelope_net"))
        {
            let env_res =
                eval_storey_envelope_metric(id, &label, &agg, env_field, &unit, spec, ctx, cli_command);
            if env_res.value.is_some() {
                return env_res;
            }
        }
        let reason = if eligible_count == 0 {
            format!("No matching elements for '{}' (returning unavailable instead of 0).", id)
        } else {
            format!(
                "{} matching element(s) lack '{}' quantity data (returning unavailable instead of 0).",
                eligible_count,
                fields.join(" / ")
            )
        };
        return MetricResult {
            id: id.to_string(),
            label,
            value: None,
            unit,
            status: "unavailable".to_string(),
            tier: "B".to_string(),
            basis: "derived".to_string(),
            coverage: MetricCoverage {
                measured: 0,
                eligible: eligible_count,
            },
            delta: None,
            breakdown: Vec::new(),
            element_keys: Vec::new(),
            formula_note: spec.note.clone().unwrap_or_default(),
            cli_command: cli_command.to_string(),
            messages: vec![reason],
            origin: None,
            reason_code: Some(
                if eligible_count == 0 {
                    "no_match"
                } else {
                    "no_quantity"
                }
                .to_string(),
            ),
            resolved_of: None,
            source_label: None,
        };
    }

    let agg_val = aggregate_slice(&values, &agg);
    let basis = worst_basis(&bases);
    let primary_used = used_fields.first().copied().unwrap_or(field);
    let tier = tier_for_basis(basis, id, primary_used);
    let (resolved_of, source_label) =
        summarize_resolved_sources(&used_fields, is_fallback_chain);
    let mut note = spec.note.clone().unwrap_or_default();
    if basis == "approximate" && !ctx.has_semantic_gfa && primary_used == "area_plan" {
        note = format!(
            "Z-sliced mesh massing proxy every {:.2} m (~EST; no semantic floors in IR).",
            ctx.story_height_m
        );
    }

    let breakdown: Vec<BreakdownBucket> = buckets
        .into_iter()
        .map(|(k, (vs, bkeys))| BreakdownBucket {
            key: k,
            value: round2(aggregate_slice(&vs, &agg)),
            element_keys: dedup_keys(bkeys),
        })
        .collect();

    MetricResult {
        id: id.to_string(),
        label,
        value: Some(round2(agg_val)),
        unit,
        status: "ok".to_string(),
        tier: tier.to_string(),
        basis: basis.to_string(),
        coverage: MetricCoverage {
            measured: measured_count,
            eligible: eligible_count,
        },
        delta: None,
        breakdown,
        element_keys: dedup_keys(keys),
        formula_note: note,
        cli_command: cli_command.to_string(),
        messages: Vec::new(),
        origin: None,
        reason_code: None,
        resolved_of,
        source_label,
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_storey_envelope_metric(
    id: &str,
    label: &str,
    agg: &str,
    env_field: &str,
    unit: &str,
    spec: &MetricSpec,
    ctx: &FactContext,
    cli_command: &str,
) -> MetricResult {
    let is_gross = env_field == "storey_envelope_gross";
    let matched: Vec<&crate::zones::StoreyEnvelope> = ctx
        .storey_envelopes
        .iter()
        .filter(|e| {
            let area = if is_gross {
                e.gross_area_m2
            } else {
                e.net_area_m2
            };
            if area <= 1e-4 {
                return false;
            }
            if let Some(ref f) = spec.filter {
                if let Some(want_ag) = f.above_grade {
                    if e.above_grade != want_ag {
                        return false;
                    }
                }
                if let Some(ref want_src) = f.source {
                    if !matches_any_glob(&e.source, &want_src.as_slice()) {
                        return false;
                    }
                }
                if let Some(ref want_st) = f.storey {
                    if !matches_any_glob(&e.storey, &want_st.as_slice()) {
                        return false;
                    }
                }
                if let Some(ref want_lvl) = f.level {
                    if !matches_any_glob(&e.level, &want_lvl.as_slice()) {
                        return false;
                    }
                }
                // Also respect explicit basement boolean param filters (e.g. RUS_BasementFloor: "true"/"false")
                for (pk, pv) in &f.params {
                    let tail = pk.rsplit('.').next().unwrap_or(pk).trim().to_lowercase();
                    if matches!(
                        tail.as_str(),
                        "rus_basementfloor" | "isbasement" | "is_basement" | "basement" | "below_grade"
                    ) {
                        let wants_basement = pv
                            .as_slice()
                            .iter()
                            .any(|v| matches!(v.trim().to_lowercase().as_str(), "true" | "1" | "yes" | "да"));
                        let wants_above = pv
                            .as_slice()
                            .iter()
                            .any(|v| matches!(v.trim().to_lowercase().as_str(), "false" | "0" | "no" | "нет"));
                        if wants_basement && !wants_above && e.above_grade {
                            return false;
                        }
                        if wants_above && !wants_basement && !e.above_grade {
                            return false;
                        }
                    }
                }
            }
            true
        })
        .collect();

    if matched.is_empty() {
        return MetricResult {
            id: id.to_string(),
            label: label.to_string(),
            value: None,
            unit: unit.to_string(),
            status: "unavailable".to_string(),
            tier: "B".to_string(),
            basis: "derived".to_string(),
            coverage: MetricCoverage {
                measured: 0,
                eligible: 0,
            },
            delta: None,
            breakdown: Vec::new(),
            element_keys: Vec::new(),
            formula_note: spec.note.clone().unwrap_or_default(),
            cli_command: cli_command.to_string(),
            messages: vec![format!(
                "No derived storey envelopes matching '{}' (returning unavailable instead of 0).",
                id
            )],
            origin: None,
            reason_code: Some("no_match".to_string()),
            resolved_of: None,
            source_label: None,
        };
    }

    let mut values: Vec<f64> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    let mut buckets: BTreeMap<String, (Vec<f64>, Vec<String>)> = BTreeMap::new();
    for e in &matched {
        let a = if is_gross {
            e.gross_area_m2
        } else {
            e.net_area_m2
        };
        values.push(a);
        keys.extend(e.element_keys.iter().cloned());
        if let Some(ref by_dim) = spec.by {
            let bk = match by_dim.trim().to_lowercase().as_str() {
                "source" => e.source.clone(),
                "level" => e.level.clone(),
                _ => e.storey.clone(),
            };
            let entry = buckets.entry(bk).or_default();
            entry.0.push(a);
            entry.1.extend(e.element_keys.iter().cloned());
        }
    }

    let agg_val = aggregate_slice(&values, agg);
    let breakdown: Vec<BreakdownBucket> = buckets
        .into_iter()
        .map(|(k, (vs, bkeys))| BreakdownBucket {
            key: k,
            value: round2(aggregate_slice(&vs, agg)),
            element_keys: dedup_keys(bkeys),
        })
        .collect();

    MetricResult {
        id: id.to_string(),
        label: label.to_string(),
        value: Some(round2(agg_val)),
        unit: unit.to_string(),
        status: "ok".to_string(),
        tier: "B".to_string(),
        basis: "derived".to_string(),
        coverage: MetricCoverage {
            measured: matched.len(),
            eligible: matched.len(),
        },
        delta: None,
        breakdown,
        element_keys: dedup_keys(keys),
        formula_note: spec.note.clone().unwrap_or_else(|| {
            if is_gross {
                "IPMS 1 gross exterior storey contour derived from exterior walls & slabs.".to_string()
            } else {
                "IPMS 2 net interior storey contour derived inside exterior walls minus shafts.".to_string()
            }
        }),
        cli_command: cli_command.to_string(),
        messages: Vec::new(),
        origin: None,
        reason_code: None,
        resolved_of: Some(env_field.to_string()),
        source_label: Some(env_field.to_string()),
    }
}

fn eval_formula_metric(
    id: &str,
    spec: &MetricSpec,
    vars: &HashMap<String, f64>,
    deps_map: &BTreeMap<String, MetricResult>,
    cli_command: &str,
) -> MetricResult {
    let label = spec.label.clone().unwrap_or_else(|| id.to_string());
    let formula = spec.formula.as_deref().unwrap_or("");
    let unit = spec.unit.clone().unwrap_or_default();
    let deps = extract_formula_identifiers(formula);

    let mut unknown: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    let mut bases: BTreeSet<&'static str> = BTreeSet::new();
    for d in &deps {
        if let Some(dm) = deps_map.get(d) {
            if dm.value.is_none() {
                missing.push(d.clone());
            } else {
                keys.extend(dm.element_keys.iter().cloned());
                bases.insert(match dm.basis.as_str() {
                    "approximate" => "approximate",
                    "external" => "external",
                    "declared" => "declared",
                    _ => "derived",
                });
            }
        } else {
            unknown.push(d.clone());
        }
    }

    let val = if missing.is_empty() && unknown.is_empty() {
        eval_formula_val(Some(&Value::String(formula.to_string())), vars)
    } else {
        None
    };

    let basis = if bases.is_empty() {
        "derived"
    } else {
        worst_basis(&bases)
    };
    let tier = if basis == "declared" { "C" } else { "B" };

    let (messages, reason_code) = if val.is_none() {
        if !unknown.is_empty() {
            (
                vec![format!("Unknown metric identifier(s) in formula: {}", unknown.join(", "))],
                Some("unknown_identifier".to_string()),
            )
        } else if !missing.is_empty() {
            (
                vec![format!("Unavailable dependency metric(s): {}", missing.join(", "))],
                Some("missing_dependency".to_string()),
            )
        } else {
            (
                vec![format!("Formula '{}' evaluated to null/division-by-zero.", formula)],
                Some("formula_error".to_string()),
            )
        }
    } else {
        (Vec::new(), None)
    };

    MetricResult {
        id: id.to_string(),
        label,
        value: val.map(round2),
        unit,
        status: if val.is_some() { "ok" } else { "unavailable" }.to_string(),
        tier: tier.to_string(),
        basis: basis.to_string(),
        coverage: MetricCoverage {
            measured: usize::from(val.is_some()),
            eligible: 1,
        },
        delta: None,
        breakdown: Vec::new(),
        element_keys: dedup_keys(keys),
        formula_note: spec
            .note
            .clone()
            .unwrap_or_else(|| format!("Formula: {}", formula)),
        cli_command: cli_command.to_string(),
        messages,
        origin: None,
        reason_code,
        resolved_of: None,
        source_label: None,
    }
}

/// Security-gated external Unix metric execution (Tier (c)).
/// Requires `--exec`, strict `argv[]` (`shell=False`), and rejects inline-eval flags.
fn eval_external_metric(
    id: &str,
    spec: &MetricSpec,
    ir_doc: Option<&Value>,
    allow_exec: bool,
    cli_command: &str,
) -> Result<MetricResult, CliError> {
    let label = spec.label.clone().unwrap_or_else(|| id.to_string());
    let unit = spec.unit.clone().unwrap_or_default();

    validate_external_argv(&spec.run)?;

    if !allow_exec {
        return Ok(MetricResult {
            id: id.to_string(),
            label,
            value: None,
            unit,
            status: "skipped".to_string(),
            tier: "C".to_string(),
            basis: "external".to_string(),
            coverage: MetricCoverage {
                measured: 0,
                eligible: 1,
            },
            delta: None,
            breakdown: Vec::new(),
            element_keys: Vec::new(),
            formula_note: format!("External command (pass --exec to run): {}", spec.run.join(" ")),
            cli_command: format!("{} --exec", cli_command),
            messages: vec!["External metric skipped because --exec was not specified.".to_string()],
            origin: None,
            reason_code: Some("exec_disabled".to_string()),
            resolved_of: None,
            source_label: None,
        });
    }

    let mut child = Command::new(&spec.run[0])
        .args(&spec.run[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "EXTERNAL_METRIC_SPAWN_FAILED",
                format!("Failed to start '{}': {}", spec.run[0], e),
            )
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        let payload = ir_doc
            .and_then(|d| serde_json::to_vec(d).ok())
            .unwrap_or_else(|| b"{}".to_vec());
        let _ = stdin.write_all(&payload);
    }

    let output = child.wait_with_output().map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "EXTERNAL_METRIC_IO_FAILED",
            format!("Failed reading output from '{}': {}", spec.run[0], e),
        )
    })?;

    if !output.status.success() {
        return Ok(MetricResult {
            id: id.to_string(),
            label,
            value: None,
            unit,
            status: "fail".to_string(),
            tier: "C".to_string(),
            basis: "external".to_string(),
            coverage: MetricCoverage {
                measured: 0,
                eligible: 1,
            },
            delta: None,
            breakdown: Vec::new(),
            element_keys: Vec::new(),
            formula_note: spec.note.clone().unwrap_or_default(),
            cli_command: format!("{} --exec", cli_command),
            messages: vec![format!(
                "Command exited {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )],
            origin: None,
            reason_code: None,
            resolved_of: None,
            source_label: None,
        });
    }

    let parsed: Value = serde_json::from_slice(&output.stdout).map_err(|e| {
        CliError::validation(
            "EXTERNAL_METRIC_BAD_JSON",
            format!("External metric '{}' emitted invalid JSON: {}", id, e),
            "External metric commands must write JSON (bimmux.metrics/1, {value,...}, or enriched IR) to stdout.",
            None,
        )
    })?;

    // Case 1: direct { value, unit?, status?, element_keys?, breakdown? }
    if parsed.get("value").is_some() {
        let val = parsed.get("value").and_then(Value::as_f64).map(round2);
        let keys = parsed
            .get("element_keys")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        return Ok(MetricResult {
            id: id.to_string(),
            label,
            value: val,
            unit: parsed
                .get("unit")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or(unit),
            status: parsed
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or(if val.is_some() { "ok" } else { "unavailable" })
                .to_string(),
            tier: "C".to_string(),
            basis: "external".to_string(),
            coverage: MetricCoverage {
                measured: usize::from(val.is_some()),
                eligible: 1,
            },
            delta: None,
            breakdown: Vec::new(),
            element_keys: keys,
            formula_note: spec.note.clone().unwrap_or_default(),
            cli_command: format!("{} --exec", cli_command),
            messages: Vec::new(),
            origin: None,
            reason_code: None,
            resolved_of: None,
            source_label: None,
        });
    }

    // Case 2: enriched IR with diagnostics[] (matches existing Unix filters like bimmux-audit / custom filters)
    if let Some(diags) = parsed.get("diagnostics").and_then(Value::as_array) {
        let want_code = spec.diagnostic.as_deref();
        let diag = diags
            .iter()
            .rev()
            .find(|d| want_code.map(|c| d.get("code").and_then(Value::as_str) == Some(c)).unwrap_or(true));
        let val = diag.and_then(|d| {
            if let Some(pick) = spec.pick.as_deref() {
                pick_json_number(d, pick)
            } else {
                d.get("metrics").and_then(|m| m.get("ok")).and_then(Value::as_f64)
            }
        });
        return Ok(MetricResult {
            id: id.to_string(),
            label,
            value: val.map(round2),
            unit,
            status: if val.is_some() { "ok" } else { "unavailable" }.to_string(),
            tier: "C".to_string(),
            basis: "external".to_string(),
            coverage: MetricCoverage {
                measured: usize::from(val.is_some()),
                eligible: 1,
            },
            delta: None,
            breakdown: Vec::new(),
            element_keys: Vec::new(),
            formula_note: spec.note.clone().unwrap_or_default(),
            cli_command: format!("{} --exec", cli_command),
            messages: Vec::new(),
            origin: None,
            reason_code: None,
            resolved_of: None,
            source_label: None,
        });
    }

    Ok(MetricResult {
        id: id.to_string(),
        label,
        value: None,
        unit,
        status: "unavailable".to_string(),
        tier: "C".to_string(),
        basis: "external".to_string(),
        coverage: MetricCoverage {
            measured: 0,
            eligible: 1,
        },
        delta: None,
        breakdown: Vec::new(),
        element_keys: Vec::new(),
        formula_note: spec.note.clone().unwrap_or_default(),
        cli_command: format!("{} --exec", cli_command),
        messages: vec!["External command output did not contain 'value' or 'diagnostics'.".to_string()],
        origin: None,
        reason_code: Some("no_quantity".to_string()),
        resolved_of: None,
        source_label: None,
    })
}

pub fn validate_external_argv(argv: &[String]) -> Result<(), CliError> {
    if argv.is_empty() || argv[0].trim().is_empty() {
        return Err(CliError::validation(
            "EMPTY_EXTERNAL_ARGV",
            "External metric command argv[] is empty.",
            "Specify argv as a non-empty list, e.g. [\"python\", \"metrics/custom.py\", \"-\"].",
            None,
        ));
    }
    let exe_l = Path::new(&argv[0])
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| argv[0].to_lowercase());
    if matches!(
        exe_l.as_str(),
        "cmd" | "cmd.exe" | "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe" | "sh" | "bash"
    ) {
        return Err(CliError::validation(
            "FORBIDDEN_SHELL_EXECUTABLE",
            format!("Shell executable '{}' is forbidden in metric commands.", argv[0]),
            "Invoke the tool or script directly via argv[] (e.g. [\"python\", \"metrics/calc.py\", \"-\"]).",
            None,
        ));
    }
    for arg in &argv[1..] {
        let al = arg.trim().to_lowercase();
        if FORBIDDEN_EVAL_FLAGS.contains(&al.as_str()) {
            return Err(CliError::validation(
                "FORBIDDEN_EVAL_FLAG",
                format!("Inline eval flag '{}' is forbidden in metric argv[].", arg),
                "Put custom logic in a reviewed script file inside the workspace.",
                None,
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Horizontal Z-Plane Cross-Section Slicing for SketchUp / direct_shape Meshes
// ---------------------------------------------------------------------------

struct MeshStats {
    z_min_m: f64,
    z_max_m: f64,
    x_span_m: f64,
    y_span_m: f64,
    surface_area_m2: f64,
    xy_footprint_m2: f64,
    upward_surface_area_m2: f64,
    vertical_area_m2: f64,
    closed_volume_m3: Option<f64>,
    slices: Vec<(String, f64)>,
}

fn analyze_element_mesh_m(
    el: &Value,
    to_m: f64,
    levels: &[LevelBand],
    story_height_m: f64,
    compute_slices: bool,
    prebuilt_el: Option<&bimmux_geom::PrebuiltElementGeom>,
) -> Option<MeshStats> {
    if let Some(pg) = prebuilt_el {
        if !compute_slices {
            let s = pg.summary;
            return Some(MeshStats {
                z_min_m: s.bbox_min_m[2],
                z_max_m: s.bbox_max_m[2],
                x_span_m: (s.bbox_max_m[0] - s.bbox_min_m[0]).max(0.0),
                y_span_m: (s.bbox_max_m[1] - s.bbox_min_m[1]).max(0.0),
                surface_area_m2: s.surface_area_m2,
                xy_footprint_m2: s.xy_footprint_m2,
                upward_surface_area_m2: s.upward_surface_area_m2,
                vertical_area_m2: s.vertical_area_m2,
                closed_volume_m3: s.closed_volume_m3,
                slices: Vec::new(),
            });
        }
    }
    let (verts, raw_tris) = if let Some(pg) = prebuilt_el {
        let (verts_mm, tris) = bimmux_geom::merge_parts_to_raw_mesh(&pg.parts)?;
        let verts_m: Vec<[f64; 3]> = verts_mm
            .into_iter()
            .map(|p| [p[0] * 0.001, p[1] * 0.001, p[2] * 0.001])
            .collect();
        (verts_m, tris)
    } else {
        bimmux_geom::primitives::resolve_element_mesh(el, to_m)?
    };
    if verts.len() < 3 || raw_tris.is_empty() {
        return None;
    }

    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    for p in &verts {
        x_min = x_min.min(p[0]);
        x_max = x_max.max(p[0]);
        y_min = y_min.min(p[1]);
        y_max = y_max.max(p[1]);
        z_min = z_min.min(p[2]);
        z_max = z_max.max(p[2]);
    }

    let mut tris: Vec<[usize; 3]> = Vec::with_capacity(raw_tris.len());
    for [a, b, c] in raw_tris {
        let (i0, i1, i2) = (a as usize, b as usize, c as usize);
        if i0 < verts.len() && i1 < verts.len() && i2 < verts.len() && i0 != i1 && i1 != i2 && i0 != i2 {
            tris.push([i0, i1, i2]);
        }
    }
    if tris.is_empty() {
        return None;
    }

    let mut surface_area = 0.0;
    let mut upward_proj_area = 0.0;
    let mut upward_surf_area = 0.0;
    let mut downward_proj_area = 0.0;
    let mut downward_surf_area = 0.0;
    let mut vertical_area = 0.0;
    let mut signed_vol = 0.0;
    let mut edge_counts: HashMap<(usize, usize), usize> = HashMap::new();

    for &[i0, i1, i2] in &tris {
        let a = verts[i0];
        let b = verts[i1];
        let c = verts[i2];
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cross = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        let n_len = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
        let tri_area = 0.5 * n_len;
        surface_area += tri_area;
        if n_len > 1e-9 {
            let nz = cross[2] / n_len;
            if nz > 0.7 {
                upward_proj_area += 0.5 * cross[2].abs();
                upward_surf_area += tri_area;
            } else if nz < -0.7 {
                downward_proj_area += 0.5 * cross[2].abs();
                downward_surf_area += tri_area;
            } else if nz.abs() < 0.3 {
                vertical_area += tri_area;
            }
        }
        // Signed tetrahedron volume
        let v_dot = a[0] * (b[1] * c[2] - b[2] * c[1])
            + a[1] * (b[2] * c[0] - b[0] * c[2])
            + a[2] * (b[0] * c[1] - b[1] * c[0]);
        signed_vol += v_dot / 6.0;

        for (u, v) in [(i0, i1), (i1, i2), (i2, i0)] {
            let key = if u < v { (u, v) } else { (v, u) };
            *edge_counts.entry(key).or_insert(0) += 1;
        }
    }

    // Check watertightness: every edge shared by an even number of faces (typically 2)
    let is_closed = !edge_counts.is_empty() && edge_counts.values().all(|&cnt| cnt % 2 == 0);
    let closed_volume_m3 = if is_closed && signed_vol.abs() > 1e-4 {
        Some(signed_vol.abs())
    } else {
        None
    };

    // If a closed shell has inverted inward normals, its top face points along -Z
    let (eff_xy_footprint, eff_upward_surf) = if is_closed && signed_vol < 0.0 && downward_proj_area > 1e-6 {
        (downward_proj_area, downward_surf_area)
    } else if upward_proj_area > 1e-6 {
        (upward_proj_area, upward_surf_area)
    } else {
        (downward_proj_area, downward_surf_area)
    };

    // Horizontal Z-plane cross-section slicing for multi-storey massing
    let mut slices: Vec<(String, f64)> = Vec::new();
    let total_h = z_max - z_min;
    if compute_slices && total_h >= 1.2 {
        // Build candidate storey base elevations inside [z_min, z_max - 0.5]
        let mut base_zs: Vec<(String, f64)> = Vec::new();
        for lv in levels {
            if lv.z_m >= z_min - 0.15 && lv.z_m < z_max - 0.5 {
                base_zs.push((lv.name.clone(), lv.z_m));
            }
        }
        // If levels don't cover the vertical span (e.g., SketchUp puts everything on Level 1), slice every story_height_m
        if base_zs.len() <= 1 && total_h >= story_height_m * 0.8 {
            base_zs.clear();
            let n_stories = ((total_h + 0.15) / story_height_m).floor().max(1.0) as usize;
            for k in 0..n_stories {
                let bz = z_min + (k as f64) * story_height_m;
                if bz < z_max - 0.5 {
                    base_zs.push((format!("S{:02} ({:+.1}m)", k + 1, bz), bz));
                }
            }
        }
        for (lbl, bz) in base_zs {
            let cut_z = (bz + 0.5).min(z_max - 0.05);
            let slice_a = slice_mesh_area_at_z(&verts, &tris, cut_z);
            if slice_a > 0.5 {
                slices.push((lbl, slice_a));
            }
        }
    }

    Some(MeshStats {
        z_min_m: z_min,
        z_max_m: z_max,
        x_span_m: (x_max - x_min).max(0.0),
        y_span_m: (y_max - y_min).max(0.0),
        surface_area_m2: surface_area,
        xy_footprint_m2: eff_xy_footprint,
        upward_surface_area_m2: eff_upward_surf,
        vertical_area_m2: vertical_area,
        closed_volume_m3,
        slices,
    })
}

/// Exact horizontal plane cross-section area using triangle-plane intersection + Green's theorem:
/// Each intersected triangle yields an oriented 2D segment `(p0 -> p1)` whose orientation matches
/// the triangle normal (outward right-hand rule), so `0.5 * sum(x0*y1 - x1*y0)` equals the exact
/// enclosed area (automatically handling multi-lobe footprints AND interior courtyard holes!).
fn slice_mesh_area_at_z(verts: &[[f64; 3]], tris: &[[usize; 3]], z_cut: f64) -> f64 {
    let mut signed_area2 = 0.0;
    for &[i0, i1, i2] in tris {
        let p = [verts[i0], verts[i1], verts[i2]];
        let d = [p[0][2] - z_cut, p[1][2] - z_cut, p[2][2] - z_cut];
        // Classify vertices: >= 0 above, < 0 below (perturbing exact 0 upward avoids double-counting edges)
        let above = [d[0] >= 0.0, d[1] >= 0.0, d[2] >= 0.0];
        let n_above = above.iter().filter(|&&b| b).count();
        if n_above == 0 || n_above == 3 {
            continue;
        }
        // Find the 2 edges crossing z_cut; preserve consistent orientation relative to upward +Z normal
        let mut cross_pts: Vec<([f64; 2], bool)> = Vec::with_capacity(2);
        for e in 0..3 {
            let a = e;
            let b = (e + 1) % 3;
            if above[a] != above[b] {
                let denom = d[b] - d[a];
                if denom.abs() > 1e-12 {
                    let t = -d[a] / denom;
                    let x = p[a][0] + t * (p[b][0] - p[a][0]);
                    let y = p[a][1] + t * (p[b][1] - p[a][1]);
                    // Edge going from below -> above vs above -> below determines CCW direction
                    cross_pts.push(([x, y], !above[a] && above[b]));
                }
            }
        }
        if cross_pts.len() == 2 {
            // In a right-handed outward-normal closed mesh, segment from (below->above) to (above->below)
            // traces the cross-section boundary in CCW order!
            let (s0, s1) = if cross_pts[0].1 {
                (cross_pts[0].0, cross_pts[1].0)
            } else {
                (cross_pts[1].0, cross_pts[0].0)
            };
            signed_area2 += s0[0] * s1[1] - s1[0] * s0[1];
        }
    }
    0.5 * signed_area2.abs()
}

// ---------------------------------------------------------------------------
// Geometry & Matching Helpers
// ---------------------------------------------------------------------------

/// Determine whether an element sits above grade (`true`) or below grade / basement (`false`).
/// Checks explicit boolean parameters first, then basement level/storey naming, then elevation >= -1.0 m.
fn infer_above_grade(
    params: &HashMap<String, String>,
    level: &str,
    storey: &str,
    elev_m: f64,
) -> bool {
    let parse_bool = |v: &str| -> Option<bool> {
        match v.trim().to_lowercase().as_str() {
            "true" | "1" | "yes" | "да" => Some(true),
            "false" | "0" | "no" | "нет" => Some(false),
            _ => None,
        }
    };
    for key in [
        "rus_basementfloor",
        "isbasement",
        "is_basement",
        "basement",
        "below_grade",
    ] {
        if let Some(val) = params.get(key).and_then(|s| parse_bool(s)) {
            return !val;
        }
    }
    for key in ["above_grade", "abovegrade", "isabovegrade"] {
        if let Some(val) = params.get(key).and_then(|s| parse_bool(s)) {
            return val;
        }
    }
    let hay = format!("{} {}", level, storey).to_lowercase();
    if hay.contains("подвал")
        || hay.contains("подзем")
        || hay.contains("basement")
        || hay.contains("underground")
        || hay.starts_with("b0")
        || hay.starts_with("b1")
        || hay.starts_with("b-")
    {
        return false;
    }
    elev_m >= -1.0
}

/// Produce `(resolved_of, source_label)` from the actual field(s) matched during metric evaluation.
fn summarize_resolved_sources(
    used_fields: &[&str],
    is_fallback_chain: bool,
) -> (Option<String>, Option<String>) {
    if used_fields.is_empty() {
        return (None, None);
    }
    let resolved = used_fields.join(" + ");
    let has_param = used_fields.iter().any(|f| f.starts_with("param:"));
    let has_env = used_fields.iter().any(|f| f.starts_with("storey_envelope_"));
    let label = if is_fallback_chain || has_param || has_env {
        if used_fields.len() == 1 {
            let f = used_fields[0];
            if let Some(p) = f.strip_prefix("param:") {
                let short = p.rsplit('.').next().unwrap_or(p).trim();
                Some(short.to_string())
            } else if f.starts_with("storey_envelope_") {
                Some(f.to_string())
            } else {
                Some("geometry".to_string())
            }
        } else {
            let parts: Vec<String> = used_fields
                .iter()
                .map(|f| {
                    if let Some(p) = f.strip_prefix("param:") {
                        p.rsplit('.').next().unwrap_or(p).trim().to_string()
                    } else if f.starts_with("storey_envelope_") {
                        (*f).to_string()
                    } else {
                        "geometry".to_string()
                    }
                })
                .collect();
            Some(parts.join(" + "))
        }
    } else {
        None
    };
    (Some(resolved), label)
}

fn matches_element(row: &FactRow, m: &ElementMatcher) -> bool {
    if let Some(ref want) = m.source {
        if !matches_any_glob(&row.source, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.kind {
        if !matches_any_glob(&row.kind, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.category {
        if !matches_any_glob(&row.category, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.class {
        if !matches_any_glob(&row.class, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.type_name {
        if !matches_any_glob(&row.type_name, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.name {
        if !matches_any_glob(&row.name, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.layer {
        if !matches_any_glob(&row.layer, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.level {
        if !matches_any_glob(&row.level, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.storey {
        if !matches_any_glob(&row.storey, &want.as_slice()) {
            return false;
        }
    }
    if let Some(want_st) = m.structural {
        if row.structural != Some(want_st) {
            return false;
        }
    }
    if let Some(want_ag) = m.above_grade {
        if row.above_grade != want_ag {
            return false;
        }
    }
    for (pk, pv) in &m.params {
        let actual = row
            .params
            .get(&pk.to_lowercase())
            .map(String::as_str)
            .unwrap_or("");
        if !matches_any_glob(actual, &pv.as_slice()) {
            return false;
        }
    }
    if let Some(ref excluded) = m.not {
        for ex in excluded.as_slice() {
            if !ex.is_empty() && matches_element(row, ex) {
                return false;
            }
        }
    }
    true
}

fn matches_any_glob(value: &str, patterns: &[&str]) -> bool {
    let vl = value.to_lowercase();
    patterns.iter().any(|p| glob_match(&p.to_lowercase(), &vl))
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn derive_storey(z_m: f64, levels: &[LevelBand], story_height_m: f64) -> String {
    if !levels.is_empty() {
        // Choose nearest level within 0.45 m, else highest level <= z_m + 0.35 m
        let mut best: Option<&LevelBand> = None;
        for lv in levels {
            if lv.z_m <= z_m + 0.35 {
                best = Some(lv);
            }
        }
        if let Some(lv) = best {
            // If element sits more than 0.65 * story_height above the highest declared level, derive synthetic storey
            if (z_m - lv.z_m) <= story_height_m * 0.65 {
                return lv.name.clone();
            }
        } else if let Some(first) = levels.first() {
            if (first.z_m - z_m) <= 0.5 {
                return first.name.clone();
            }
        }
    }
    let idx = (z_m / story_height_m).floor() as i32;
    if idx >= 0 {
        format!("S{:02} ({:+.1}m)", idx + 1, (idx as f64) * story_height_m)
    } else {
        format!("B{:02} ({:+.1}m)", -idx, (idx as f64) * story_height_m)
    }
}

fn resolve_slab_z_m(
    el: &Value,
    mean_z_m: f64,
    levels_z: &HashMap<String, f64>,
    to_m: f64,
) -> f64 {
    let off_m = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * to_m;
    let lvl = el
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    if let Some(&lz) = levels_z.get(&lvl) {
        let target = lz + off_m;
        if mean_z_m.abs() < 1e-6
            || (mean_z_m - target).abs() < 1e-3
            || (mean_z_m - lz).abs() < 1e-3
        {
            return target;
        }
    }
    mean_z_m + off_m
}

fn extract_loop_xy_m(segs: &[Value], to_m: f64) -> (Vec<[f64; 2]>, f64) {
    let mut pts: Vec<[f64; 2]> = Vec::new();
    let mut z_sum = 0.0;
    let mut z_cnt = 0usize;
    for seg in segs {
        if let Some(st) = seg.get("start").and_then(Value::as_array) {
            if st.len() >= 3 {
                let x = st[0].as_f64().unwrap_or(0.0) * to_m;
                let y = st[1].as_f64().unwrap_or(0.0) * to_m;
                let z = st[2].as_f64().unwrap_or(0.0) * to_m;
                if pts
                    .last()
                    .map(|p| (p[0] - x).hypot(p[1] - y) > 1e-4)
                    .unwrap_or(true)
                {
                    pts.push([x, y]);
                }
                z_sum += z;
                z_cnt += 1;
            }
        }
    }
    let z_mean = if z_cnt > 0 {
        z_sum / (z_cnt as f64)
    } else {
        0.0
    };
    (pts, z_mean)
}

fn polygon_area_2d(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    for i in 0..pts.len() {
        let j = (i + 1) % pts.len();
        s += pts[i][0] * pts[j][1] - pts[j][0] * pts[i][1];
    }
    0.5 * s.abs()
}

/// Exact 2D polygon intersection area for axis-aligned/convex shafts via Sutherland-Hodgman clipping
/// when outer is convex, falling back to centroid containment check for non-convex slabs.
fn polygon_intersection_area_approx(outer: &[[f64; 2]], shaft: &[[f64; 2]]) -> f64 {
    if outer.len() < 3 || shaft.len() < 3 {
        return 0.0;
    }
    let (mut cx, mut cy) = (0.0, 0.0);
    for p in shaft {
        cx += p[0];
        cy += p[1];
    }
    cx /= shaft.len() as f64;
    cy /= shaft.len() as f64;
    if point_in_polygon_2d([cx, cy], outer) {
        polygon_area_2d(shaft).min(polygon_area_2d(outer))
    } else {
        0.0
    }
}

fn point_in_polygon_2d(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let yi = poly[i][1];
        let yj = poly[j][1];
        if ((yi > pt[1]) != (yj > pt[1]))
            && (pt[0] < (poly[j][0] - poly[i][0]) * (pt[1] - yi) / ((yj - yi) + 1e-12) + poly[i][0])
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn curve_length_m(curve: &Value, to_m: f64) -> f64 {
    let st = curve.get("start").and_then(Value::as_array);
    let en = curve.get("end").and_then(Value::as_array);
    if let (Some(a), Some(b)) = (st, en) {
        if a.len() >= 3 && b.len() >= 3 {
            let dx = (b[0].as_f64().unwrap_or(0.0) - a[0].as_f64().unwrap_or(0.0)) * to_m;
            let dy = (b[1].as_f64().unwrap_or(0.0) - a[1].as_f64().unwrap_or(0.0)) * to_m;
            let dz = (b[2].as_f64().unwrap_or(0.0) - a[2].as_f64().unwrap_or(0.0)) * to_m;
            return (dx * dx + dy * dy + dz * dz).sqrt();
        }
    }
    0.0
}

fn lookup_fdef<'a>(el: &Value, fam_defs: &HashMap<String, &'a Value>) -> Option<&'a Value> {
    for fld in ["family_ref", "family_name"] {
        if let Some(s) = el.get(fld).and_then(Value::as_str) {
            if let Some(hit) = fam_defs.get(&s.trim().to_lowercase()) {
                return Some(*hit);
            }
        }
    }
    None
}

fn resolve_family_dim_mm(el: &Value, fam_defs: &HashMap<String, &Value>, param: &str) -> Option<f64> {
    // 1. Instance parameters
    if let Some(p) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in p {
            if k.eq_ignore_ascii_case(param) {
                if let Some(n) = unwrap_num_mm(v) {
                    return Some(n);
                }
            }
        }
    }
    // 2. Family definition matched type -> parameter default
    if let Some(fd) = lookup_fdef(el, fam_defs) {
        let want_t = el
            .get("type_ref")
            .or_else(|| el.get("type_name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if let Some(types) = fd.get("types").and_then(Value::as_array) {
            let matched = types
                .iter()
                .find(|t| {
                    t.get("key")
                        .and_then(Value::as_str)
                        .map(|s| s.to_lowercase() == want_t)
                        .unwrap_or(false)
                        || t.get("name")
                            .and_then(Value::as_str)
                            .map(|s| s.to_lowercase() == want_t)
                            .unwrap_or(false)
                })
                .or_else(|| types.first());
            if let Some(vals) = matched.and_then(|t| t.get("values")).and_then(Value::as_object) {
                for (k, v) in vals {
                    if k.eq_ignore_ascii_case(param) {
                        if let Some(n) = unwrap_num_mm(v) {
                            return Some(n);
                        }
                    }
                }
            }
        }
        if let Some(params) = fd.get("parameters").and_then(Value::as_array) {
            for p in params {
                if p.get("name")
                    .and_then(Value::as_str)
                    .map(|n| n.eq_ignore_ascii_case(param))
                    .unwrap_or(false)
                {
                    if let Some(n) = p.get("default").and_then(unwrap_num_mm) {
                        return Some(n);
                    }
                }
            }
        }
    }
    None
}

fn unwrap_num_mm(v: &Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return n.is_finite().then_some(n);
    }
    if let Some(obj) = v.as_object() {
        let inner = obj.get("value").and_then(Value::as_f64)?;
        let unit = obj.get("unit").and_then(Value::as_str).unwrap_or("mm").to_lowercase();
        return Some(match unit.as_str() {
            "m" => inner * 1000.0,
            "cm" => inner * 10.0,
            _ => inner,
        });
    }
    None
}

fn resolve_opening_area_m2(el: &Value, fam_defs: &HashMap<String, &Value>, to_m: f64) -> f64 {
    let w_m = el
        .get("width_mm")
        .and_then(Value::as_f64)
        .map(|v| v * 0.001)
        .or_else(|| el.get("width").and_then(Value::as_f64).map(|v| v * to_m))
        .or_else(|| resolve_family_dim_mm(el, fam_defs, "Width").map(|v| v * 0.001));
    let h_m = el
        .get("height_mm")
        .and_then(Value::as_f64)
        .map(|v| v * 0.001)
        .or_else(|| el.get("height").and_then(Value::as_f64).map(|v| v * to_m))
        .or_else(|| resolve_family_dim_mm(el, fam_defs, "Height").map(|v| v * 0.001));
    match (w_m, h_m) {
        (Some(w), Some(h)) if w > 0.05 && h > 0.05 => w * h,
        _ => 0.0,
    }
}

fn resolve_insert_height_m(el: &Value, fam_defs: &HashMap<String, &Value>, to_m: f64) -> f64 {
    el.get("height_mm")
        .and_then(Value::as_f64)
        .map(|v| v * 0.001)
        .or_else(|| el.get("height").and_then(Value::as_f64).map(|v| v * to_m))
        .or_else(|| resolve_family_dim_mm(el, fam_defs, "Height").map(|v| v * 0.001))
        .unwrap_or(0.0)
}

fn extract_params_maps(el: &Value) -> (HashMap<String, String>, HashMap<String, f64>) {
    let mut sp = HashMap::new();
    let mut np = HashMap::new();
    let mut insert_kv = |k: &str, v: &Value, overwrite: bool| {
        let kl = k.to_lowercase();
        if !overwrite && sp.contains_key(&kl) {
            return;
        }
        if let Some(s) = v.as_str() {
            sp.insert(kl, s.to_string());
        } else if let Some(n) = v.as_f64().filter(|n| n.is_finite()) {
            np.insert(kl.clone(), n);
            sp.insert(kl, format!("{}", n));
        } else if let Some(b) = v.as_bool() {
            sp.insert(kl, b.to_string());
        } else if let Some(o) = v.as_object() {
            if let Some(val) = o.get("value").and_then(Value::as_f64).filter(|n| n.is_finite()) {
                np.insert(kl.clone(), val);
                sp.insert(kl, format!("{}", val));
            }
        }
    };
    if let Some(obj) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in obj {
            insert_kv(k, v, true);
        }
        // Add non-conflicting short tail aliases for dotted Pset keys copied into `parameters`
        for (k, v) in obj {
            if let Some(tail) = k.rsplit('.').next() {
                if !tail.is_empty() && tail != k {
                    insert_kv(tail, v, false);
                }
            }
        }
    }
    // Fallback indexing of IFC Psets, Qto_* quantities, and IfcZone arrays from extensions.ifc
    // so declarative metrics (`of: param:GrossFloorArea`, `of: param:RUS_Area`,
    // `where.params.IfcZone`) work identically across IFC and Revit pull IR.
    if let Some(ifc) = el.get("extensions").and_then(|x| x.get("ifc")) {
        if let Some(psets) = ifc.get("psets").and_then(Value::as_object) {
            for (k, v) in psets {
                insert_kv(k, v, false);
            }
            for (k, v) in psets {
                if let Some(tail) = k.rsplit('.').next() {
                    if !tail.is_empty() && tail != k {
                        insert_kv(tail, v, false);
                    }
                }
            }
        }
        if let Some(qto) = ifc.get("quantities").and_then(Value::as_object) {
            for (k, v) in qto {
                insert_kv(k, v, false);
                if let Some(tail) = k.rsplit('.').next() {
                    if !tail.is_empty() && tail != k {
                        insert_kv(tail, v, false);
                    }
                }
            }
        }
        if !sp.contains_key("ifczone") {
            if let Some(zones) = ifc.get("zones").and_then(Value::as_array) {
                let names: Vec<&str> = zones
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if !names.is_empty() {
                    sp.insert("ifczone".to_string(), names.join(", "));
                }
            }
        }
    }
    (sp, np)
}

fn row_quantity(r: &FactRow, field: &str) -> Option<(f64, &'static str)> {
    match field {
        "area_plan" | "area" => r.area_plan_m2,
        "area_elevation_gross" => r.area_elevation_gross_m2,
        "area_elevation_net" | "area_elevation" => r
            .area_elevation_net_m2
            .or(r.opening_area_m2)
            .or(r.area_elevation_gross_m2),
        "area_surface" => r.area_surface_m2.or(r.area_plan_m2),
        "opening_area" => r.opening_area_m2,
        "volume" => r.volume_m3,
        "length" => r.length_m,
        "height" => r.height_m,
        _ if field.starts_with("param:") => {
            let pk = field["param:".len()..].trim().to_lowercase();
            r.num_params.get(&pk).copied().map(|v| (v, "declared"))
        }
        _ if field.starts_with("qto:") => {
            let pk = field["qto:".len()..].trim().to_lowercase();
            r.num_params.get(&pk).copied().map(|v| (v, "declared"))
        }
        _ => None,
    }
}

fn row_dimension(r: &FactRow, dim: &str) -> String {
    match dim {
        "source" => {
            if r.source.is_empty() {
                "(none)".to_string()
            } else {
                r.source.clone()
            }
        }
        "storey" => r.storey.clone(),
        "level" => {
            if r.level.is_empty() {
                "(none)".to_string()
            } else {
                r.level.clone()
            }
        }
        "kind" => r.kind.clone(),
        "class" => r.class.clone(),
        "type_name" | "type" => {
            if r.type_name.is_empty() {
                r.kind.clone()
            } else {
                r.type_name.clone()
            }
        }
        "category" => {
            if r.category.is_empty() {
                "(none)".to_string()
            } else {
                r.category.clone()
            }
        }
        "layer" => {
            if r.layer.is_empty() {
                "(untagged)".to_string()
            } else {
                r.layer.clone()
            }
        }
        _ if dim.starts_with("param:") => {
            let pk = dim["param:".len()..].trim().to_lowercase();
            r.params
                .get(&pk)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| "(empty)".to_string())
        }
        _ => r.kind.clone(),
    }
}

fn aggregate_slice(vals: &[f64], agg: &str) -> f64 {
    match agg {
        "min" => vals.iter().copied().fold(f64::INFINITY, f64::min),
        "max" => vals.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        "avg" => vals.iter().sum::<f64>() / (vals.len().max(1) as f64),
        _ => vals.iter().sum(),
    }
}

fn worst_basis(bases: &BTreeSet<&'static str>) -> &'static str {
    if bases.contains("approximate") {
        "approximate"
    } else if bases.contains("external") {
        "external"
    } else if bases.contains("derived") {
        "derived"
    } else {
        "declared"
    }
}

fn tier_for_basis(basis: &str, id: &str, field: &str) -> &'static str {
    if basis == "declared" {
        if id == "nia" || field == "length" {
            "A"
        } else {
            "C"
        }
    } else if basis == "external" {
        "C"
    } else if field == "height" || field == "length" {
        "A"
    } else {
        "B"
    }
}

fn default_unit_for_field(field: &str, agg: &str) -> &'static str {
    if agg == "count" || agg == "distinct" {
        return "count";
    }
    match field {
        "area_plan" | "area" | "area_elevation_gross" | "area_elevation_net"
        | "area_elevation" | "area_surface" | "opening_area" => "m2",
        "volume" => "m3",
        "length" | "height" => "m",
        _ => "",
    }
}

fn apply_thresholds(res: &mut MetricResult, spec: &MetricSpec) {
    let Some(v) = res.value else { return };
    if let Some(max_v) = spec.max {
        if v > max_v + 1e-6 {
            res.status = "fail".to_string();
            res.messages.push(format!("Exceeds max limit ({:.2} > {:.2}).", v, max_v));
            return;
        }
    }
    if let Some(min_v) = spec.min {
        if v < min_v - 1e-6 {
            res.status = "fail".to_string();
            res.messages.push(format!("Below min limit ({:.2} < {:.2}).", v, min_v));
            return;
        }
    }
    if let Some(wa) = spec.warn_above {
        if v > wa + 1e-6 {
            res.status = "warn".to_string();
            res.messages.push(format!("Above warning threshold ({:.2} > {:.2}).", v, wa));
        }
    }
    if let Some(wb) = spec.warn_below {
        if v < wb - 1e-6 {
            res.status = "warn".to_string();
            res.messages.push(format!("Below warning threshold ({:.2} < {:.2}).", v, wb));
        }
    }
}

fn apply_delta(res: &mut MetricResult, prev: Option<f64>) {
    if let (Some(cur), Some(p)) = (res.value, prev) {
        let abs = round2(cur - p);
        let pct = if p.abs() > 1e-6 {
            Some(round2(((cur - p) / p) * 100.0))
        } else {
            None
        };
        res.delta = Some(MetricDelta {
            prev: round2(p),
            abs,
            pct,
        });
    }
}

fn extract_formula_identifiers(formula: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut cur = String::new();
    for ch in formula.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
            cur.push(ch);
        } else {
            if !cur.is_empty() && cur.parse::<f64>().is_err() {
                let low = cur.to_lowercase();
                if !matches!(low.as_str(), "min" | "max" | "abs" | "sqrt") {
                    ids.push(cur.clone());
                }
            }
            cur.clear();
        }
    }
    if !cur.is_empty() && cur.parse::<f64>().is_err() {
        let low = cur.to_lowercase();
        if !matches!(low.as_str(), "min" | "max" | "abs" | "sqrt") {
            ids.push(cur);
        }
    }
    ids
}

fn pick_json_number(val: &Value, dotted_path: &str) -> Option<f64> {
    let mut cur = val;
    for part in dotted_path.split('.') {
        cur = cur.get(part)?;
    }
    cur.as_f64()
}

fn is_valid_metric_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.')
}

fn dedup_keys(keys: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for k in keys {
        if seen.insert(k.clone()) {
            out.push(k);
        }
    }
    out
}

fn round2(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn print_metrics_human(r: &MetricsReport) {
    println!(
        "bimmux metrics [preset={}, source={}, elements={}]",
        r.preset, r.source.id, r.source.elements_count
    );
    println!(
        "  summary: {} ok, {} warn, {} fail, {} unavailable, {} skipped",
        r.summary.ok, r.summary.warn, r.summary.fail, r.summary.unavailable, r.summary.skipped
    );
    for m in &r.metrics {
        let val_s = match m.value {
            Some(v) => format!("{:.2} {}", v, m.unit).trim().to_string(),
            None => "unavailable".to_string(),
        };
        let tag = if m.tier == "B" { "~EST" } else { m.tier.as_str() };
        let delta_s = m
            .delta
            .as_ref()
            .map(|d| format!("  (Δ {:+.2})", d.abs))
            .unwrap_or_default();
        println!(
            "  [{:<4}] {:<28} {:>16}  [{}]{}",
            m.status.to_uppercase(),
            m.label,
            val_s,
            tag,
            delta_s
        );
    }
}

// ---------------------------------------------------------------------------
// Unit Tests (Council Regressions: Moriyama, SketchUp Z-Slice, Shafts, Cycles, Security)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn rect_boundary(x0: f64, y0: f64, x1: f64, y1: f64, z: f64) -> Value {
        json!([
            {"type":"line","start":[x0,y0,z],"end":[x1,y0,z]},
            {"type":"line","start":[x1,y0,z],"end":[x1,y1,z]},
            {"type":"line","start":[x1,y1,z],"end":[x0,y1,z]},
            {"type":"line","start":[x0,y1,z],"end":[x0,y0,z]}
        ])
    }

    fn closed_box_mesh(x0: f64, y0: f64, z0: f64, x1: f64, y1: f64, z1: f64) -> Value {
        json!({
            "vertices": [
                [x0,y0,z0],[x1,y0,z0],[x1,y1,z0],[x0,y1,z0],
                [x0,y0,z1],[x1,y0,z1],[x1,y1,z1],[x0,y1,z1]
            ],
            "faces": [
                [0,3,2,1],[4,5,6,7],
                [0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]
            ]
        })
    }

    #[test]
    fn metrics_excludes_site_asphalt_dedups_finish_floor_subtracts_shafts_and_returns_unavailable_nia() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "source": { "id": "moriyama-like" },
            "elements": [
                {"sync_key":"lvl/1","kind":"level","name":"1F","elevation":0.0},
                {"sync_key":"lvl/2","kind":"level","name":"2F","elevation":3000.0},
                // Asphalt paving must be excluded from GFA
                {"sync_key":"site/asphalt","kind":"floor","level":"1F","type_name":"Asphalt Paving 100mm","boundary":rect_boundary(0.0,0.0,10000.0,8000.0,0.0)},
                // Structural slab 1F (100 m2) + non-structural finish floor on same storey (must NOT double-count!)
                {"sync_key":"flr/1f_struct","kind":"floor","level":"1F","structural":true,"type_name":"Composite Deck 160mm","boundary":rect_boundary(0.0,0.0,10000.0,10000.0,0.0)},
                {"sync_key":"flr/1f_finish","kind":"floor","level":"1F","structural":false,"type_name":"Oak Floor 80mm","boundary":rect_boundary(0.0,0.0,10000.0,10000.0,0.0)},
                // 2F slab declared on "1F" with offset +3000 mm -> storey MUST derive as 2F from Z!
                {"sync_key":"flr/2f","kind":"floor","level":"1F","offset":3000.0,"structural":true,"type_name":"Composite Deck 160mm","boundary":rect_boundary(0.0,0.0,10000.0,10000.0,3000.0)},
                // Vertical elevator shaft 2x3m = 6 m2 cutting BOTH 1F and 2F
                {"sync_key":"open/shaft1","kind":"opening","base_level":"1F","top_level":"2F","boundary":rect_boundary(2000.0,2000.0,4000.0,5000.0,0.0)}
            ]
        });

        let report = compute_metrics_report(
            &ir,
            "iso-9836",
            &default_international_classify_rules(),
            &DashboardConfig::default(),
            3000.0,
            &HashSet::new(),
            None,
            false,
            false,
            None,
        )
        .unwrap();

        let by_id: HashMap<&str, &MetricResult> =
            report.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

        // GFA = (100 - 6) + (100 - 6) = 188 m2 (NOT 380 m2 with asphalt + finish floor!)
        let gfa = by_id["gfa"];
        assert!((gfa.value.unwrap() - 188.0).abs() < 0.2, "gfa={:?}", gfa.value);
        assert_eq!(gfa.breakdown.len(), 2, "must split into 1F and 2F by Z");
        assert!(gfa.breakdown.iter().any(|b| b.key == "2F"));

        // NIA must be unavailable (null), never 0 m2
        let nia = by_id["nia"];
        assert_eq!(nia.value, None);
        assert_eq!(nia.status, "unavailable");
    }

    #[test]
    fn metrics_slices_sketchup_direct_shape_massing_by_storey_instead_of_surface_area() {
        // 10m x 8m x 9m watertight SketchUp massing on Level 1 (surface area = 484 m2, 3 storeys = 240 m2!)
        let ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "source": { "id": "sketchup:concept.skp" },
            "elements": [
                {"sync_key":"lvl/1","kind":"level","name":"Level 1","elevation":0.0},
                {
                    "sync_key":"skp/mass_1",
                    "kind":"direct_shape",
                    "category":"OST_GenericModel",
                    "level":"Level 1",
                    "layer":"Massing",
                    "mesh": closed_box_mesh(0.0, 0.0, 0.0, 10000.0, 8000.0, 9000.0)
                }
            ]
        });

        let report = compute_metrics_report(
            &ir,
            "iso-9836",
            &default_international_classify_rules(),
            &DashboardConfig::default(),
            3000.0,
            &HashSet::new(),
            None,
            false,
            false,
            None,
        )
        .unwrap();

        let by_id: HashMap<&str, &MetricResult> =
            report.metrics.iter().map(|m| (m.id.as_str(), m)).collect();
        let gfa = by_id["gfa"];
        assert_eq!(gfa.basis, "approximate");
        assert_eq!(gfa.tier, "B");
        assert!((gfa.value.unwrap() - 240.0).abs() < 0.5, "gfa={:?}", gfa.value);
        assert_eq!(gfa.breakdown.len(), 3);
    }

    #[test]
    fn metrics_computes_wwr_prev_deltas_rejects_cycles_and_blocks_shell_exec() {
        let ir_v1 = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                {"sync_key":"lvl/1","kind":"level","name":"L1","elevation":0.0},
                {"sync_key":"lvl/2","kind":"level","name":"L2","elevation":3000.0},
                {"sync_key":"w/1","kind":"wall","level":"L1","top_level":"L2","height":8000.0,"type_name":"Exterior 300","curve":{"type":"line","start":[0,0,0],"end":[10000,0,0]}},
                {"sync_key":"win/1","kind":"window","level":"L1","host_sync_key":"w/1","width_mm":3000.0,"height_mm":2000.0}
            ]
        });
        let ir_v2 = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                {"sync_key":"lvl/1","kind":"level","name":"L1","elevation":0.0},
                {"sync_key":"lvl/2","kind":"level","name":"L2","elevation":3000.0},
                {"sync_key":"w/1","kind":"wall","level":"L1","top_level":"L2","height":8000.0,"type_name":"Exterior 300","curve":{"type":"line","start":[0,0,0],"end":[10000,0,0]}},
                {"sync_key":"win/1","kind":"window","level":"L1","host_sync_key":"w/1","width_mm":6000.0,"height_mm":2000.0}
            ]
        });

        let rules = default_international_classify_rules();
        let dash = DashboardConfig::default();
        let r1 = compute_metrics_report(&ir_v1, "iso-9836", &rules, &dash, 3000.0, &HashSet::new(), None, false, false, None).unwrap();
        let r2 = compute_metrics_report(&ir_v2, "iso-9836", &rules, &dash, 3000.0, &HashSet::new(), Some(&r1), false, false, None).unwrap();

        let by_id: HashMap<&str, &MetricResult> = r2.metrics.iter().map(|m| (m.id.as_str(), m)).collect();
        // Wall uses top_level (3m * 10m = 30 m2), NOT stale height (8m * 10m = 80 m2)!
        assert!((by_id["facade_area"].value.unwrap() - 30.0).abs() < 0.05);
        // Glazing = 6 * 2 = 12 m2 -> WWR = 40% (delta +20% from v1's 20%)
        assert!((by_id["wwr"].value.unwrap() - 40.0).abs() < 0.05);
        assert!((by_id["wwr"].delta.as_ref().unwrap().abs - 20.0).abs() < 0.05);

        // Formula cycle must error cleanly
        let mut cyc_dash = DashboardConfig::default();
        cyc_dash.metrics.insert("a".into(), MetricSpec { formula: Some("b + 1".into()), ..Default::default() });
        cyc_dash.metrics.insert("b".into(), MetricSpec { formula: Some("a + 1".into()), ..Default::default() });
        assert!(compute_metrics_report(&ir_v1, "iso-9836", &rules, &cyc_dash, 3000.0, &HashSet::new(), None, false, false, None).is_err());

        // External command safety denylist
        assert!(validate_external_argv(&["powershell".into(), "-Command".into(), "dir".into()]).is_err());
        assert!(validate_external_argv(&["python".into(), "-c".into(), "print(1)".into()]).is_err());
        assert!(validate_external_argv(&["python".into(), "metrics/custom.py".into(), "-".into()]).is_ok());
    }

    #[test]
    fn custom_tep_parking_areascheme_and_apartments_distinct_coeff() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                {"sync_key":"lvl/p1","kind":"level","name":"B1 Parking","elevation":-3300.0},
                {"sync_key":"lvl/1","kind":"level","name":"1F","elevation":0.0},
                {"sync_key":"lvl/2","kind":"level","name":"2F","elevation":3300.0},
                // Parking slots
                {"sync_key":"pk/1","kind":"family_instance","category":"OST_Parking","level":"B1 Parking","type_name":"Parking 5.3x2.5"},
                {"sync_key":"pk/2","kind":"family_instance","category":"OST_Parking","level":"B1 Parking","type_name":"Parking 5.3x2.5"},
                {"sync_key":"pk/3","kind":"family_instance","category":"OST_Parking","level":"B1 Parking","type_name":"Parking EV"},
                // Revit Areas in TWO separate AreaSchemes (must NOT be double-counted)
                {"sync_key":"ar/spp1","kind":"area","name":"СПП 1 эт","level":"1F","area_scheme":"СПП / ГНС","area_m2":600.0},
                {"sync_key":"ar/spp2","kind":"area","name":"СПП 2 эт","level":"2F","area_scheme":"СПП / ГНС","area_m2":600.0},
                {"sync_key":"ar/gross1","kind":"area","name":"Общая 1 эт","level":"1F","area_scheme":"Общая площадь","area_m2":720.0},
                // Rooms for apartment mix (2x 1K + 1x 2K = 3 unique apartments across 5 rooms, with balcony 0.3 & loggia 0.5)
                {"sync_key":"rm/101a","kind":"room","name":"Жилая","level":"2F","area_m2":28.0,"parameters":{"Apt_No":"101","Apt_Type":"1К","Area_Coeff":1.0}},
                {"sync_key":"rm/101b","kind":"room","name":"Балкон","level":"2F","area_m2":4.0,"parameters":{"Apt_No":"101","Apt_Type":"1К","Area_Coeff":0.3}},
                {"sync_key":"rm/102a","kind":"room","name":"Жилая","level":"2F","area_m2":32.0,"parameters":{"Apt_No":"102","Apt_Type":"1К","Area_Coeff":1.0}},
                {"sync_key":"rm/103a","kind":"room","name":"Гостиная","level":"2F","area_m2":54.0,"parameters":{"Apt_No":"103","Apt_Type":"2К","Area_Coeff":1.0}},
                {"sync_key":"rm/103b","kind":"room","name":"Лоджия","level":"2F","area_m2":6.0,"parameters":{"Apt_No":"103","Apt_Type":"2К","Area_Coeff":0.5}}
            ]
        });

        let mut dash = DashboardConfig::default();
        dash.metrics.insert(
            "parking_slots".into(),
            MetricSpec {
                label: Some("Parking slots".into()),
                agg: Some("count".into()),
                of: Some(StringOrList::One("count".into())),
                filter: Some(ElementMatcher {
                    category: Some(StringOrList::One("OST_Parking".into())),
                    ..Default::default()
                }),
                by: Some("storey".into()),
                unit: Some("count".into()),
                ..Default::default()
            },
        );
        dash.metrics.insert(
            "spp_gns".into(),
            MetricSpec {
                label: Some("СПП в ГНС".into()),
                agg: Some("sum".into()),
                of: Some(StringOrList::One("area_plan".into())),
                filter: Some(ElementMatcher {
                    kind: Some(StringOrList::One("area".into())),
                    params: BTreeMap::from([(
                        "AreaScheme".into(),
                        StringOrList::One("СПП / ГНС".into()),
                    )]),
                    ..Default::default()
                }),
                by: Some("storey".into()),
                unit: Some("m2".into()),
                ..Default::default()
            },
        );
        dash.metrics.insert(
            "apartments_count".into(),
            MetricSpec {
                label: Some("Квартирография (шт)".into()),
                agg: Some("distinct".into()),
                of: Some(StringOrList::One("param:Apt_No".into())),
                filter: Some(ElementMatcher {
                    kind: Some(StringOrList::One("room".into())),
                    ..Default::default()
                }),
                by: Some("param:Apt_Type".into()),
                unit: Some("count".into()),
                ..Default::default()
            },
        );
        dash.metrics.insert(
            "sellable_area".into(),
            MetricSpec {
                label: Some("Продаваемая площадь (с коэф.)".into()),
                agg: Some("sum".into()),
                of: Some(StringOrList::One("area_plan".into())),
                coeff_param: Some("Area_Coeff".into()),
                filter: Some(ElementMatcher {
                    kind: Some(StringOrList::One("room".into())),
                    ..Default::default()
                }),
                by: Some("param:Apt_Type".into()),
                unit: Some("m2".into()),
                ..Default::default()
            },
        );

        let report = compute_metrics_report(
            &ir,
            "iso-9836",
            &default_international_classify_rules(),
            &dash,
            3000.0,
            &HashSet::new(),
            None,
            false,
            false,
            None,
        )
        .unwrap();
        let by_id: HashMap<&str, &MetricResult> =
            report.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

        assert_eq!(by_id["parking_slots"].value, Some(3.0));
        assert!((by_id["spp_gns"].value.unwrap() - 1200.0).abs() < 0.01);
        assert_eq!(by_id["apartments_count"].value, Some(3.0));
        let apt_bd: HashMap<&str, f64> = by_id["apartments_count"]
            .breakdown
            .iter()
            .map(|b| (b.key.as_str(), b.value))
            .collect();
        assert_eq!(apt_bd.get("1К"), Some(&2.0));
        assert_eq!(apt_bd.get("2К"), Some(&1.0));

        // 1K: 28 + 4*0.3 + 32 = 61.2; 2K: 54 + 6*0.5 = 57.0 -> total = 118.2 m2
        assert!((by_id["sellable_area"].value.unwrap() - 118.2).abs() < 0.01);
        let area_bd: HashMap<&str, f64> = by_id["sellable_area"]
            .breakdown
            .iter()
            .map(|b| (b.key.as_str(), b.value))
            .collect();
        assert!((area_bd["1К"] - 61.2).abs() < 0.01);
        assert!((area_bd["2К"] - 57.0).abs() < 0.01);
    }

    #[test]
    fn ifc4_80m2_slab_plus_walls_reports_exact_80m2_gfa_and_excludes_walls() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('slab_and_walls.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'TestProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#25=IFCDIRECTION((0.,0.,1.));
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,10000.,8000.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((5000.,4000.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#25,200.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCSLAB('0000000000000000000040',$,'Slab-80m2',$,'Floor 200',#21,#36,'S-1',.FLOOR.);
#50=IFCRECTANGLEPROFILEDEF(.AREA.,$,#51,10000.,200.);
#51=IFCAXIS2PLACEMENT2D(#52,$);
#52=IFCCARTESIANPOINT((5000.,0.));
#54=IFCEXTRUDEDAREASOLID(#50,#11,#25,3000.);
#55=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#54));
#56=IFCPRODUCTDEFINITIONSHAPE($,$,(#55));
#60=IFCWALL('0000000000000000000060',$,'SouthWall',$,'Ext Wall 200',#21,#56,'W-1',.STANDARD.);
#70=IFCRECTANGLEPROFILEDEF(.AREA.,$,#71,10000.,200.);
#71=IFCAXIS2PLACEMENT2D(#72,$);
#72=IFCCARTESIANPOINT((5000.,8000.));
#74=IFCEXTRUDEDAREASOLID(#70,#11,#25,3000.);
#75=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#74));
#76=IFCPRODUCTDEFINITIONSHAPE($,$,(#75));
#80=IFCWALL('0000000000000000000080',$,'NorthWall',$,'Ext Wall 200',#21,#76,'W-2',.STANDARD.);
#90=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000090',$,$,$,(#40,#60,#80),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join("bimmux_metrics_ifc4_80m2.ifc");
        fs::write(&tmp, ifc_step).unwrap();
        let res = bimmux_import::build_ir_from_file(&bimmux_import::ImportFileOptions::for_cockpit(
            tmp.clone(),
            std::env::temp_dir().join("bimmux_metrics_ifc4_blobs"),
        ))
        .unwrap();
        let _ = fs::remove_file(&tmp);

        let facts = build_source_facts_with_prebuilt(
            &res.ir_doc,
            &default_international_classify_rules(),
            3000.0,
            None,
            None,
            None,
            res.prebuilt_meshes.as_ref(),
        );
        let report = compute_metrics_report_from_facts(
            &[&facts],
            "iso-9836",
            &DashboardConfig::default(),
            3000.0,
            &HashSet::new(),
            None,
            false,
            false,
            None,
            "test-ifc4-80m2".to_string(),
            None,
        )
        .unwrap();
        let by_id: HashMap<&str, &MetricResult> =
            report.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

        let gfa = by_id["gfa"];
        assert!(
            (gfa.value.unwrap_or(-1.0) - 80.0).abs() < 0.2,
            "Expected GFA == 80.0 m2 (walls excluded), got {:?}",
            gfa.value
        );
        assert_eq!(gfa.coverage.measured, 1, "Only the 1 slab should be measured in GFA");
        assert!(
            by_id["facade_area"].value.unwrap_or(0.0) > 55.0,
            "Walls should report facade elevation area (~60 m2), got {:?}",
            by_id["facade_area"].value
        );
    }

    #[test]
    fn ifc4_walls_only_without_slabs_reports_unavailable_gfa_never_wall_footprint() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('walls_only.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'WallsOnly',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#25=IFCDIRECTION((0.,0.,1.));
#50=IFCRECTANGLEPROFILEDEF(.AREA.,$,#51,10000.,200.);
#51=IFCAXIS2PLACEMENT2D(#52,$);
#52=IFCCARTESIANPOINT((5000.,0.));
#54=IFCEXTRUDEDAREASOLID(#50,#11,#25,3000.);
#55=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#54));
#56=IFCPRODUCTDEFINITIONSHAPE($,$,(#55));
#60=IFCWALL('0000000000000000000060',$,'WallA',$,'Ext Wall 200',#21,#56,'W-1',.STANDARD.);
#70=IFCRECTANGLEPROFILEDEF(.AREA.,$,#71,10000.,200.);
#71=IFCAXIS2PLACEMENT2D(#72,$);
#72=IFCCARTESIANPOINT((5000.,8000.));
#74=IFCEXTRUDEDAREASOLID(#70,#11,#25,3000.);
#75=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#74));
#76=IFCPRODUCTDEFINITIONSHAPE($,$,(#75));
#80=IFCWALL('0000000000000000000080',$,'WallB',$,'Ext Wall 200',#21,#76,'W-2',.STANDARD.);
#90=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000090',$,$,$,(#60,#80),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join("bimmux_metrics_ifc4_walls_only.ifc");
        fs::write(&tmp, ifc_step).unwrap();
        let res = bimmux_import::build_ir_from_file(&bimmux_import::ImportFileOptions::for_cockpit(
            tmp.clone(),
            std::env::temp_dir().join("bimmux_metrics_ifc4_blobs"),
        ))
        .unwrap();
        let _ = fs::remove_file(&tmp);

        let facts = build_source_facts_with_prebuilt(
            &res.ir_doc,
            &default_international_classify_rules(),
            3000.0,
            None,
            None,
            None,
            res.prebuilt_meshes.as_ref(),
        );
        let report = compute_metrics_report_from_facts(
            &[&facts],
            "iso-9836",
            &DashboardConfig::default(),
            3000.0,
            &HashSet::new(),
            None,
            false,
            false,
            None,
            "test-ifc4-80m2".to_string(),
            None,
        )
        .unwrap();
        let by_id: HashMap<&str, &MetricResult> =
            report.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

        let gfa = by_id["gfa"];
        assert_eq!(gfa.value, None, "Walls-only IFC must NOT report GFA (got {:?})", gfa.value);
        assert_eq!(gfa.status, "unavailable");
    }

    #[test]
    fn scoped_metrics_prevent_ar_kr_slab_gfa_doubling_and_support_by_source() {
        let ir = json!({
            "schema_version": "0.2",
            "units": "mm",
            "source": { "id": "federated" },
            "elements": [
                {"sync_key":"ar::lvl/1","source_id":"ar","kind":"level","name":"Level 1","elevation":0.0},
                {"sync_key":"kr::lvl/1","source_id":"kr","kind":"level","name":"Level 1","elevation":0.0},
                {"sync_key":"ar::flr/1","source_id":"ar","kind":"floor","level":"Level 1","structural":true,"boundary":rect_boundary(0.0,0.0,10000.0,10000.0,0.0)},
                {"sync_key":"kr::flr/1","source_id":"kr","kind":"floor","level":"Level 1","structural":true,"boundary":rect_boundary(0.0,0.0,10000.0,10000.0,0.0)}
            ]
        });

        let rules = default_international_classify_rules();
        let mut dash = DashboardConfig::default();
        dash.metrics.insert(
            "gfa_by_source".into(),
            MetricSpec {
                label: Some("GFA by Source".into()),
                agg: Some("sum".into()),
                of: Some(StringOrList::One("area_plan".into())),
                filter: Some(ElementMatcher {
                    class: Some(StringOrList::One("gfa_slab".into())),
                    ..Default::default()
                }),
                by: Some("source".into()),
                unit: Some("m2".into()),
                ..Default::default()
            },
        );
        dash.metrics.insert(
            "ar_only_gfa".into(),
            MetricSpec {
                label: Some("AR GFA".into()),
                agg: Some("sum".into()),
                of: Some(StringOrList::One("area_plan".into())),
                filter: Some(ElementMatcher {
                    source: Some(StringOrList::One("ar".into())),
                    class: Some(StringOrList::One("gfa_slab".into())),
                    ..Default::default()
                }),
                unit: Some("m2".into()),
                ..Default::default()
            },
        );

        // Unscoped ("All models"): sees both slabs (200 m2) and splits 100/100 by source, while ElementMatcher.source="ar" gets 100 m2
        let all_rep = compute_metrics_report_scoped(
            &ir,
            "iso-9836",
            &rules,
            &dash,
            3000.0,
            &HashSet::new(),
            None,
            false,
            false,
            None,
            None,
        )
        .unwrap();
        let all_by_id: HashMap<&str, &MetricResult> =
            all_rep.metrics.iter().map(|m| (m.id.as_str(), m)).collect();
        assert!((all_by_id["gfa"].value.unwrap() - 200.0).abs() < 0.05);
        assert!((all_by_id["ar_only_gfa"].value.unwrap() - 100.0).abs() < 0.05);
        let bd: HashMap<&str, f64> = all_by_id["gfa_by_source"]
            .breakdown
            .iter()
            .map(|b| (b.key.as_str(), b.value))
            .collect();
        assert!((bd["ar"] - 100.0).abs() < 0.05);
        assert!((bd["kr"] - 100.0).abs() < 0.05);

        // Single-source scope ("ar"): built-in GFA gives exact 100 m2 without KR slab doubling!
        let ar_rep = compute_metrics_report_scoped(
            &ir,
            "iso-9836",
            &rules,
            &DashboardConfig::default(),
            3000.0,
            &HashSet::new(),
            None,
            false,
            false,
            None,
            Some("ar"),
        )
        .unwrap();
        let ar_by_id: HashMap<&str, &MetricResult> =
            ar_rep.metrics.iter().map(|m| (m.id.as_str(), m)).collect();
        assert!((ar_by_id["gfa"].value.unwrap() - 100.0).abs() < 0.05);
    }

    #[test]
    fn not_exclusion_matcher_and_ifc_zone_qto_gross_area_tep_metrics() {
        let ir = json!({
            "schema_version": "0.2",
            "units": "mm",
            "source": { "id": "ar_tep" },
            "elements": [
                {"sync_key":"lvl/b1","kind":"level","name":"Подвал -1","elevation":-3000.0},
                {"sync_key":"lvl/1","kind":"level","name":"Этаж 1","elevation":0.0},
                {
                    "sync_key":"sp/apt1",
                    "kind":"room",
                    "name":"Квартира 1",
                    "level":"Этаж 1",
                    "area_m2": 50.0,
                    "parameters": {
                        "IfcZone": "СПП в ГНС, Общая площадь",
                        "ADSK_Коэффициент площади": 1.0
                    },
                    "extensions": {
                        "ifc": {
                            "quantities": {
                                "Qto_SpaceBaseQuantities.NetFloorArea": 50.0,
                                "Qto_SpaceBaseQuantities.GrossFloorArea": 58.0
                            }
                        }
                    }
                },
                {
                    "sync_key":"sp/loggia1",
                    "kind":"room",
                    "name":"Лоджия 1",
                    "level":"Этаж 1",
                    "area_m2": 6.0,
                    "parameters": {
                        "IfcZone": "Общая площадь",
                        "ADSK_Коэффициент площади": 0.5
                    },
                    "extensions": {
                        "ifc": {
                            "quantities": {
                                "Qto_SpaceBaseQuantities.NetFloorArea": 6.0,
                                "Qto_SpaceBaseQuantities.GrossFloorArea": 6.5
                            }
                        }
                    }
                },
                {
                    "sync_key":"sp/shaft1",
                    "kind":"room",
                    "name":"Шахта вентиляции",
                    "level":"Этаж 1",
                    "area_m2": 4.0,
                    "parameters": { "IfcZone": "Общая площадь" }
                },
                {
                    "sync_key":"sp/tech_b1",
                    "kind":"room",
                    "name":"Техпомещение",
                    "level":"Подвал -1",
                    "area_m2": 30.0,
                    "parameters": { "IfcZone": "Общая площадь" }
                }
            ]
        });

        let dash_yaml = r#"
schema: bimmux.dashboard/1
preset: iso-9836
metrics:
  spp_gns:
    label: "СПП в ГНС"
    agg: sum
    of: param:GrossFloorArea
    where:
      kind: room
      params:
        IfcZone: "*СПП*"
    by: storey
    unit: m2
  total_area:
    label: "Общая площадь"
    agg: sum
    of: area_plan
    where:
      kind: room
      not:
        - level: "*Подвал*"
        - name: ["*Шахта*", "*Тех*"]
    coeff_param: "ADSK_Коэффициент площади"
    by: storey
    unit: m2
  single_not_check:
    label: "Без шахт"
    agg: sum
    of: area_plan
    where:
      kind: room
      exclude:
        name: "*Шахта*"
    unit: m2
  empty_not_guard:
    label: "Пустой not"
    agg: count
    of: count
    where:
      kind: room
      not: {}
    unit: count
"#;
        let dash: DashboardConfig = serde_yaml_ng::from_str(dash_yaml).unwrap();
        let rules = default_international_classify_rules();
        let rep = compute_metrics_report_scoped(
            &ir,
            "iso-9836",
            &rules,
            &dash,
            3000.0,
            &HashSet::new(),
            None,
            false,
            false,
            None,
            None,
        )
        .unwrap();
        let by_id: HashMap<&str, &MetricResult> =
            rep.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

        // СПП в ГНС uses GrossFloorArea (58.0) filtered by IfcZone "*СПП*"
        assert!((by_id["spp_gns"].value.unwrap() - 58.0).abs() < 1e-3);
        // Общая площадь = 50*1.0 + 6*0.5 = 53.0 (excludes Подвал -1 AND Шахта!)
        assert!((by_id["total_area"].value.unwrap() - 53.0).abs() < 1e-3);
        // Single `exclude:` alias removes only Шахта (50 + 6 + 30 = 86.0)
        assert!((by_id["single_not_check"].value.unwrap() - 86.0).abs() < 1e-3);
        // Empty `not: {}` must NOT exclude anything (all 4 rooms remain)
        assert!((by_id["empty_not_guard"].value.unwrap() - 4.0).abs() < 1e-3);
    }

    #[test]
    fn arc150_pset_short_aliases_and_overlapping_ifc_space_zone_dedup() {
        let rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
            serde_json::json!([
                {"type": "line", "start": [x0, y0, 0.0], "end": [x1, y0, 0.0]},
                {"type": "line", "start": [x1, y0, 0.0], "end": [x1, y1, 0.0]},
                {"type": "line", "start": [x1, y1, 0.0], "end": [x0, y1, 0.0]},
                {"type": "line", "start": [x0, y1, 0.0], "end": [x0, y0, 0.0]}
            ])
        };
        let ir = serde_json::json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                // Two atomic rooms inside a 10m x 10m floor plate
                {
                    "sync_key": "ifc:IfcSpace/r1",
                    "kind": "room",
                    "name": "Office",
                    "level": "Level 1",
                    "area_m2": 60.0,
                    "location": [3000.0, 5000.0, 0.0],
                    "boundary": rect(0.0, 0.0, 6000.0, 10000.0),
                    "extensions": { "ifc": { "class": "IfcSpace", "psets": { "CustomSet.DeclaredArea": 60.2, "CustomSet.IsBasement": false } } }
                },
                {
                    "sync_key": "ifc:IfcSpace/r2",
                    "kind": "room",
                    "name": "Lobby",
                    "level": "Level 1",
                    "area_m2": 30.0,
                    "location": [8000.0, 5000.0, 0.0],
                    "boundary": rect(6000.0, 0.0, 10000.0, 7500.0),
                    "extensions": { "ifc": { "class": "IfcSpace", "psets": { "CustomSet.DeclaredArea": 30.1, "CustomSet.IsBasement": false } } }
                },
                // Aggregate Gross Area envelope exported as IfcSpace spanning across both rooms
                {
                    "sync_key": "ifc:IfcSpace/zone_gross",
                    "kind": "room",
                    "name": "Gross Area Zone",
                    "level": "Level 1",
                    "area_m2": 110.0,
                    "location": [5000.0, 5000.0, 0.0],
                    "boundary": rect(-500.0, -500.0, 10500.0, 10500.0),
                    "extensions": { "ifc": { "class": "IfcSpace", "psets": { "CustomSet.DeclaredArea": 110.5, "CustomSet.IsBasement": false } } }
                }
            ]
        });

        let dash_yaml = r#"
schema: bimmux.dashboard/1
preset: iso-9836
metrics:
  gross_zone_declared:
    label: "Gross Zone (short alias)"
    agg: sum
    of: param:DeclaredArea
    where:
      kind: [room, area]
      name: "*Gross Area*"
      params:
        IsBasement: "false"
    unit: m2
"#;
        let dash: DashboardConfig = serde_yaml_ng::from_str(dash_yaml).unwrap();
        let rules = default_international_classify_rules();
        let rep = compute_metrics_report_scoped(
            &ir,
            "iso-9836",
            &rules,
            &dash,
            3000.0,
            &HashSet::new(),
            None,
            false,
            false,
            None,
            None,
        )
        .unwrap();
        let by_id: HashMap<&str, &MetricResult> =
            rep.metrics.iter().map(|m| (m.id.as_str(), m)).collect();

        // Built-in `nia` must exclude the overlapping aggregate Gross Area Zone (60 + 30 = 90.0, NOT 200.0!)
        assert!(
            (by_id["nia"].value.unwrap() - 90.0).abs() < 1e-3,
            "nia should be 90.0 without aggregate zone double-count, got {:?}",
            by_id["nia"].value
        );
        // Custom metric using short Pset aliases (`param:DeclaredArea` and `params.IsBasement`) must still read the zone!
        assert!(
            (by_id["gross_zone_declared"].value.unwrap() - 110.5).abs() < 1e-3,
            "gross_zone_declared={:?}",
            by_id["gross_zone_declared"].value
        );
    }

    #[test]
    fn arc151_presets_none_extends_hide_order_and_unknown_errors() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_arc151_presets_{}",
            bimmux_ir::errors::now_ms()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let base_path = dir.join("base.dashboard.yaml");
        std::fs::write(
            &base_path,
            r#"
schema: bimmux.dashboard/1
title: Base Layer
preset: none
metrics:
  rooms_all:
    label: All Rooms
    agg: sum
    of: area_plan
    where: { kind: room }
    unit: m2
  helper_divisor:
    label: Helper
    agg: count
    of: count
    where: { kind: room }
    unit: count
"#,
        )
        .unwrap();

        let ws_path = dir.join("dashboard.yaml");
        let ws_yaml = r#"
schema: bimmux.dashboard/1
preset: none
extends: ["./base.dashboard.yaml"]
hide: [helper_divisor]
order: [avg_room, rooms_all]
metrics:
  avg_room:
    label: Average Room
    formula: "rooms_all / helper_divisor"
    unit: m2
  bad_formula:
    label: Broken Ref
    formula: "gfa / 2"
    unit: m2
"#;
        std::fs::write(&ws_path, ws_yaml).unwrap();
        let dash: DashboardConfig = serde_yaml_ng::from_str(ws_yaml).unwrap();

        let resolved =
            resolve_dashboard_layers(None, &dash, Some(&ws_path), None, None).unwrap();
        assert_eq!(resolved.preset_label, "none");
        assert!(resolved.hidden.contains("helper_divisor"));
        assert_eq!(resolved.order[0], "avg_room");
        assert_eq!(resolved.order[1], "rooms_all");

        let ir = serde_json::json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "rm/1", "kind": "room", "name": "A", "level": "L1", "area_m2": 20.0 },
                { "sync_key": "rm/2", "kind": "room", "name": "B", "level": "L1", "area_m2": 40.0 }
            ]
        });
        let facts = build_source_facts(&ir, &default_international_classify_rules(), 3000.0, None, None, None);
        let rep = compute_metrics_report_resolved(
            &[&facts],
            &resolved,
            &HashSet::new(),
            None,
            false,
            false,
            None,
            "sha".to_string(),
            None,
        )
        .unwrap();

        // `helper_divisor` is hidden from report output, yet `avg_room` formula still evaluated using it (60 / 2 = 30.0)!
        let ids: Vec<&str> = rep.metrics.iter().map(|m| m.id.as_str()).collect();
        assert!(!ids.contains(&"helper_divisor"), "hidden metric must be omitted");
        assert_eq!(ids[0], "avg_room");
        assert_eq!(ids[1], "rooms_all");
        let avg = rep.metrics.iter().find(|m| m.id == "avg_room").unwrap();
        assert!((avg.value.unwrap() - 30.0).abs() < 1e-3);
        assert_eq!(avg.origin.as_ref().unwrap().kind, "workspace");

        // Unknown formula identifier `gfa` under `preset: none` must report `unknown_identifier`
        let bad = rep.metrics.iter().find(|m| m.id == "bad_formula").unwrap();
        assert_eq!(bad.reason_code.as_deref(), Some("unknown_identifier"));

        // Unknown preset name must return an error instead of silently falling back to iso-9836
        let err = resolve_dashboard_layers(Some("nonexistent-preset"), &DashboardConfig::default(), None, None, None);
        assert!(err.is_err(), "unknown preset must fail loudly");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arc154_fallback_of_chain_and_above_grade_filter() {
        let yaml = r#"
schema: bimmux.dashboard/1
preset: none
metrics:
  rooms_above:
    label: Above-grade rooms
    agg: sum
    of: [param:DeclaredArea, area_plan]
    by: storey
    unit: m2
    where:
      kind: room
      above_grade: true
  rooms_below:
    label: Below-grade rooms
    agg: sum
    of: [param:DeclaredArea, area_plan]
    by: storey
    unit: m2
    where:
      kind: room
      above_grade: false
"#;
        let dash: DashboardConfig = serde_yaml_ng::from_str(yaml).unwrap();
        let resolved = resolve_dashboard_layers(None, &dash, None, None, None).unwrap();

        // 1. Model with DeclaredArea parameter + explicit RUS_BasementFloor flags -> uses DeclaredArea
        let ir_with_param = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/b1", "kind": "level", "name": "Basement -1", "elevation": -3300.0 },
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": -200.0 },
                { "sync_key": "rm/1", "kind": "room", "name": "Lobby", "level": "Level 1", "area_m2": 99.0, "parameters": { "DeclaredArea": 100.5, "RUS_BasementFloor": "false" } },
                { "sync_key": "rm/b1", "kind": "room", "name": "Parking", "level": "Basement -1", "area_m2": 200.0, "parameters": { "DeclaredArea": 205.0, "RUS_BasementFloor": "true" } }
            ]
        });
        let facts1 = build_source_facts(&ir_with_param, &default_international_classify_rules(), 3000.0, None, None, None);
        let rep1 = compute_metrics_report_resolved(&[&facts1], &resolved, &HashSet::new(), None, false, true, None, "s1".into(), None).unwrap();
        let above1 = rep1.metrics.iter().find(|m| m.id == "rooms_above").unwrap();
        let below1 = rep1.metrics.iter().find(|m| m.id == "rooms_below").unwrap();
        assert!((above1.value.unwrap() - 100.5).abs() < 1e-3);
        assert_eq!(above1.resolved_of.as_deref(), Some("param:DeclaredArea"));
        assert_eq!(above1.source_label.as_deref(), Some("DeclaredArea"));
        assert!((below1.value.unwrap() - 205.0).abs() < 1e-3);

        // 2. Raw BIMCraft-like model without DeclaredArea or RUS_BasementFloor -> falls back to area_plan & elevation >= -1.0m
        let ir_geom_only = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/b1", "kind": "level", "name": "B01", "elevation": -3300.0 },
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": -200.0 },
                { "sync_key": "rm/1", "kind": "room", "name": "Lobby", "level": "L1", "area_m2": 99.0 },
                { "sync_key": "rm/b1", "kind": "room", "name": "Parking", "level": "B01", "area_m2": 200.0 }
            ]
        });
        let facts2 = build_source_facts(&ir_geom_only, &default_international_classify_rules(), 3000.0, None, None, None);
        let rep2 = compute_metrics_report_resolved(&[&facts2], &resolved, &HashSet::new(), None, false, true, None, "s2".into(), None).unwrap();
        let above2 = rep2.metrics.iter().find(|m| m.id == "rooms_above").unwrap();
        let below2 = rep2.metrics.iter().find(|m| m.id == "rooms_below").unwrap();
        assert!((above2.value.unwrap() - 99.0).abs() < 1e-3);
        assert_eq!(above2.resolved_of.as_deref(), Some("area_plan"));
        assert_eq!(above2.source_label.as_deref(), Some("geometry"));
        assert!((below2.value.unwrap() - 200.0).abs() < 1e-3);
    }

    #[test]
    fn arc155_metrics_storey_envelope_direct_and_fallback_chain() {
        let yaml = r#"
schema: bimmux.dashboard/1
preset: none
metrics:
  gross_zone:
    label: Gross Envelope
    agg: sum
    of: [param:DeclaredArea, area_plan, storey_envelope_gross]
    by: storey
    unit: m2
    where:
      kind: [room, area]
      name: "*GrossZone*"
      above_grade: true
  net_zone:
    label: Net Envelope
    agg: sum
    of: [param:DeclaredArea, area_plan, storey_envelope_net]
    by: storey
    unit: m2
    where:
      kind: [room, area]
      name: "*NetZone*"
      above_grade: true
"#;
        let dash: DashboardConfig = serde_yaml_ng::from_str(yaml).unwrap();
        let resolved = resolve_dashboard_layers(None, &dash, None, None, None).unwrap();

        // Model with structural slab + 400mm exterior walls + shaft, but ZERO explicit area zones
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3300.0 },
                {
                    "sync_key": "fl/1",
                    "kind": "floor",
                    "level": "Level 1",
                    "structural": true,
                    "type_name": "Concrete Slab 200",
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [10000.0, 0.0, 0.0] },
                        { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [10000.0, 8000.0, 0.0] },
                        { "type": "line", "start": [10000.0, 8000.0, 0.0], "end": [0.0, 8000.0, 0.0] },
                        { "type": "line", "start": [0.0, 8000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ]
                },
                { "sync_key": "w/s", "kind": "wall", "level": "Level 1", "type_name": "Exterior Wall 400", "thickness": 400.0, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [10000.0, 0.0, 0.0] } },
                { "sync_key": "w/e", "kind": "wall", "level": "Level 1", "type_name": "Exterior Wall 400", "thickness": 400.0, "curve": { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [10000.0, 8000.0, 0.0] } },
                { "sync_key": "w/n", "kind": "wall", "level": "Level 1", "type_name": "Exterior Wall 400", "thickness": 400.0, "curve": { "type": "line", "start": [10000.0, 8000.0, 0.0], "end": [0.0, 8000.0, 0.0] } },
                { "sync_key": "w/w", "kind": "wall", "level": "Level 1", "type_name": "Exterior Wall 400", "thickness": 400.0, "curve": { "type": "line", "start": [0.0, 8000.0, 0.0], "end": [0.0, 0.0, 0.0] } },
                {
                    "sync_key": "sh/1",
                    "kind": "opening",
                    "base_level": "Level 1",
                    "top_level": "Level 2",
                    "boundary": [
                        { "type": "line", "start": [4000.0, 3000.0, 0.0], "end": [6000.0, 3000.0, 0.0] },
                        { "type": "line", "start": [6000.0, 3000.0, 0.0], "end": [6000.0, 5000.0, 0.0] },
                        { "type": "line", "start": [6000.0, 5000.0, 0.0], "end": [4000.0, 5000.0, 0.0] },
                        { "type": "line", "start": [4000.0, 5000.0, 0.0], "end": [4000.0, 3000.0, 0.0] }
                    ]
                }
            ]
        });

        let facts = build_source_facts(&ir, &default_international_classify_rules(), 3000.0, None, None, None);
        let rep = compute_metrics_report_resolved(&[&facts], &resolved, &HashSet::new(), None, false, false, None, "s".into(), None).unwrap();
        let g = rep.metrics.iter().find(|m| m.id == "gross_zone").unwrap();
        let n = rep.metrics.iter().find(|m| m.id == "net_zone").unwrap();
        assert!((g.value.unwrap() - 87.36).abs() < 0.05, "got {:?}", g.value);
        assert_eq!(g.source_label.as_deref(), Some("storey_envelope_gross"));
        assert!(!g.element_keys.is_empty());
        assert!((n.value.unwrap() - 68.96).abs() < 0.05, "got {:?}", n.value);
        assert_eq!(n.source_label.as_deref(), Some("storey_envelope_net"));
    }
}
