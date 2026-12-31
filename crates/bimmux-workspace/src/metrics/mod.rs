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


mod dashboard;
mod eval;
mod facts;
mod helpers;

#[cfg(test)]
mod tests;

pub use dashboard::{
    resolve_dashboard_layers, resolve_workspace_dashboard, resolve_workspace_metrics_config,
};
pub use eval::validate_external_argv;
pub use facts::{build_source_facts, build_source_facts_with_prebuilt};

use crate::config::{ClassifyRule, DashboardConfig, MetricSpec};
use bimmux_ir::errors::CliError;
use eval::{eval_declarative_metric, eval_external_metric, eval_formula_metric};
use facts::FactContext;
use helpers::{
    apply_delta, apply_thresholds, extract_formula_identifiers, is_valid_metric_id, sha256_hex,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const METRICS_SCHEMA_V1: &str = "bimmux.metrics/1";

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
pub(super) struct FactRow {
    pub(super) sync_key: String,
    pub(super) source: String,
    pub(super) kind: String,
    pub(super) category: String,
    pub(super) class: String,
    pub(super) level: String,
    pub(super) storey: String,
    pub(super) type_name: String,
    pub(super) name: String,
    pub(super) layer: String,
    pub(super) structural: Option<bool>,
    pub(super) above_grade: bool,
    pub(super) is_ifc: bool,
    pub(super) params: HashMap<String, String>,
    pub(super) num_params: HashMap<String, f64>,
    pub(super) length_m: Option<(f64, &'static str)>,
    pub(super) height_m: Option<(f64, &'static str)>,
    pub(super) area_plan_m2: Option<(f64, &'static str)>,
    pub(super) area_elevation_gross_m2: Option<(f64, &'static str)>,
    pub(super) area_elevation_net_m2: Option<(f64, &'static str)>,
    pub(super) area_surface_m2: Option<(f64, &'static str)>,
    pub(super) opening_area_m2: Option<(f64, &'static str)>,
    pub(super) volume_m3: Option<(f64, &'static str)>,
    /// Per-storey Z-sliced massing areas for direct_shape meshes (`(storey_label, area_m2)`)
    pub(super) massing_slices: Vec<(String, f64)>,
}

#[derive(Debug, Clone)]
pub(super) struct LevelBand {
    pub(super) name: String,
    pub(super) z_m: f64,
}

/// Cached, mesh-free normalized fact rows extracted once per model source.
/// Enables sub-millisecond scope switching (`All models` vs individual source) and preset switching
/// without cloning or re-parsing full IR geometry.
#[derive(Debug, Clone)]
pub struct SourceFacts {
    pub(super) rows: Vec<FactRow>,
    pub(super) storey_envelopes: Vec<crate::zones::StoreyEnvelope>,
    pub elements_count: usize,
    pub has_semantic_gfa: bool,
    pub schema_version: String,
    pub source_id: String,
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

