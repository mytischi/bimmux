use super::facts::FactContext;
use super::helpers::{
    aggregate_slice, dedup_keys, default_unit_for_field, extract_formula_identifiers,
    matches_any_glob, matches_element, pick_json_number, round2, row_dimension, row_quantity,
    summarize_resolved_sources, tier_for_basis, worst_basis,
};
use super::{BreakdownBucket, FactRow, MetricCoverage, MetricResult};
use crate::config::MetricSpec;
use bimmux_ir::errors::{CliError, EXIT_INTERNAL};
use bimmux_ir::expr::eval_formula_val;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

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

// ---------------------------------------------------------------------------
// Declarative, Formula & External Metric Evaluation
// ---------------------------------------------------------------------------

pub(super) fn eval_declarative_metric(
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

pub(super) fn eval_formula_metric(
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
pub(super) fn eval_external_metric(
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

