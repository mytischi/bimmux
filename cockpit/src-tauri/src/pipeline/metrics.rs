//! Scoped metrics computation, caching, and source-scope switching.

use super::dashboard::disk_config_sig;
use super::BASELINE_COMPARE_ID;
use crate::state::{
    now_ms, sha256_hex, AppState, CachedSourceFacts, ProjectSourceRuntime, ProjectTabRuntime,
    ProjectTabSummary,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub async fn set_metrics_source_scope(
    state: Arc<AppState>,
    project_id: &str,
    source_id: Option<String>,
) -> Result<ProjectTabSummary, String> {
    let clean_sid = source_id.and_then(|s| {
        let t = s.trim().to_string();
        (!t.is_empty()).then_some(t)
    });

    enum ScopePlan {
        Hit {
            summary: ProjectTabSummary,
            root_dir: PathBuf,
            dash_val: Value,
        },
        Compute {
            root_dir: PathBuf,
            preset: String,
            story_height_mm: f64,
            dash_val: Value,
            dash_sig: String,
            sources_input: Vec<MetricsSourceInput>,
            compare_ir: Option<Arc<Value>>,
            compare_sig: String,
            is_multi: bool,
        },
        NoIr {
            summary: ProjectTabSummary,
            root_dir: PathBuf,
            dash_val: Value,
        },
    }

    let plan = {
        let mut map = state.projects.write().await;
        let (
            root_dir,
            preset,
            story_height_mm,
            dash_val,
            dash_sig,
            single_src,
            compare_id,
            baseline_ir,
            has_any_ir,
        ) = {
            let rt = map
                .get_mut(project_id)
                .ok_or_else(|| format!("Project '{}' not found", project_id))?;
            if let Some(ref sid) = clean_sid {
                if !rt.sources.iter().any(|s| &s.summary.id == sid) {
                    return Err(format!("Source '{}' not found", sid));
                }
            }
            rt.summary.metrics_source_id = clean_sid.clone();
            if let Some(obj) = rt.dashboard_yaml.as_object_mut() {
                match &clean_sid {
                    Some(sid) => {
                        obj.insert("metrics_source_id".into(), Value::String(sid.clone()));
                    }
                    None => {
                        obj.remove("metrics_source_id");
                    }
                }
            }
            let d_sig = dashboard_metrics_sig(&rt.dashboard_yaml);
            let any_ir = rt.sources.iter().any(|s| s.ir_doc.is_some());
            (
                PathBuf::from(&rt.summary.root_dir),
                rt.summary.preset.clone(),
                rt.summary.story_height_mm,
                rt.dashboard_yaml.clone(),
                d_sig,
                rt.sources.len() == 1,
                rt.summary.compare_project_id.clone(),
                rt.baseline_ir_doc.clone(),
                any_ir,
            )
        };

        let (compare_ir, compare_sig) = if single_src {
            match compare_id.as_deref() {
                Some(BASELINE_COMPARE_ID) => {
                    let sig = baseline_ir
                        .as_ref()
                        .map(|_| "baseline".to_string())
                        .unwrap_or_else(|| "none".to_string());
                    (baseline_ir, sig)
                }
                Some(cid) => {
                    let c_ir = map.get(cid).and_then(|c| c.ir_doc.clone());
                    let sig = map
                        .get(cid)
                        .map(|c| format!("{}:{}:{}", cid, c.summary.geom_etag, c.summary.meta_etag))
                        .unwrap_or_else(|| "none".to_string());
                    (c_ir, sig)
                }
                None => (None, "none".to_string()),
            }
        } else {
            (None, "none".to_string())
        };

        let rt = map
            .get_mut(project_id)
            .ok_or_else(|| format!("Project '{}' not found", project_id))?;

        if !has_any_ir {
            rt.summary.updated_at_ms = now_ms();
            ScopePlan::NoIr {
                summary: rt.summary.clone(),
                root_dir,
                dash_val,
            }
        } else {
            let cache_key = build_metrics_cache_key(
                clean_sid.as_deref(),
                &rt.sources,
                &compare_sig,
                &preset,
                story_height_mm,
                &dash_sig,
            );
            if let Some(cached) = rt.metrics_cache.get(&cache_key).cloned() {
                rt.summary.metrics_error = None;
                rt.metrics_report = Some(cached.clone());
                rt.summary.updated_at_ms = now_ms();
                state.emit_ws(
                    "metrics.updated",
                    Some(project_id),
                    json!({
                        "revision": rt.summary.revision,
                        "metrics": cached,
                        "history": rt.history,
                    }),
                );
                state.emit_ws(
                    "project.state",
                    Some(project_id),
                    serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
                );
                ScopePlan::Hit {
                    summary: rt.summary.clone(),
                    root_dir,
                    dash_val,
                }
            } else {
                let inputs = collect_metrics_inputs(&rt.sources);
                ScopePlan::Compute {
                    root_dir,
                    preset,
                    story_height_mm,
                    dash_val,
                    dash_sig,
                    sources_input: inputs,
                    compare_ir,
                    compare_sig,
                    is_multi: rt.sources.len() > 1,
                }
            }
        }
    };

    let persist_dash_if_exists = |root_dir: &Path, dash_val: &Value| {
        let dash_path = root_dir.join(".bimmux").join("dashboard.yaml");
        if dash_path.is_file() {
            if let Ok(yaml_str) = serde_yaml_ng::to_string(dash_val) {
                let _ = fs::write(
                    &dash_path,
                    format!(
                        "# bimmux Cockpit dashboard (managed by UI or text)\n{}",
                        yaml_str
                    ),
                );
            }
        }
    };

    match plan {
        ScopePlan::Hit {
            summary,
            root_dir,
            dash_val,
        }
        | ScopePlan::NoIr {
            summary,
            root_dir,
            dash_val,
        } => {
            persist_dash_if_exists(&root_dir, &dash_val);
            if let Some(rt) = state.projects.write().await.get_mut(project_id) {
                rt.config_sig = disk_config_sig(&root_dir, &rt.config_dependencies);
            }
            Ok(summary)
        }
        ScopePlan::Compute {
            root_dir,
            preset,
            story_height_mm,
            dash_val,
            dash_sig,
            sources_input,
            compare_ir,
            compare_sig,
            is_multi,
        } => {
            persist_dash_if_exists(&root_dir, &dash_val);
            if let Some(rt) = state.projects.write().await.get_mut(project_id) {
                rt.config_sig = disk_config_sig(&root_dir, &rt.config_dependencies);
            }
            let root_c = root_dir.clone();
            let preset_c = preset.clone();
            let scope_c = clean_sid.clone();
            let cmp_sig_c = compare_sig.clone();
            let dash_sig_c = dash_sig.clone();
            let batch_res = tokio::task::spawn_blocking(move || {
                compute_scoped_metrics_in_process(
                    &sources_input,
                    scope_c.as_deref(),
                    compare_ir.as_deref(),
                    &cmp_sig_c,
                    &root_c,
                    &preset_c,
                    story_height_mm,
                    &dash_sig_c,
                    is_multi,
                    is_multi,
                )
            })
            .await
            .map_err(|e| e.to_string())?;

            let mut map = state.projects.write().await;
            if let Some(rt) = map.get_mut(project_id) {
                match batch_res {
                    Ok(out) => {
                        apply_metrics_compute_output(rt, &out);
                        rt.summary.metrics_error = None;
                        rt.metrics_report = Some(out.active_report.clone());
                        state.emit_ws(
                            "metrics.updated",
                            Some(project_id),
                            json!({
                                "revision": rt.summary.revision,
                                "metrics": out.active_report,
                                "history": rt.history,
                            }),
                        );
                    }
                    Err(e) => {
                        rt.summary.metrics_error = Some(e);
                    }
                }
                rt.summary.updated_at_ms = now_ms();
                state.emit_ws(
                    "project.state",
                    Some(project_id),
                    serde_json::to_value(&rt.summary).unwrap_or(Value::Null),
                );
                return Ok(rt.summary.clone());
            }
            Err("Project not found".to_string())
        }
    }
}

pub(super) const MAX_METRICS_CACHE_ENTRIES: usize = 64;

pub(super) struct MetricsSourceInput {
    pub(super) id: String,
    pub(super) geom_etag: String,
    pub(super) meta_etag: String,
    pub(super) ir_doc: Arc<Value>,
    pub(super) prebuilt_meshes: Option<Arc<bimmux_geom::PrebuiltMeshMap>>,
    pub(super) cached_facts: Option<CachedSourceFacts>,
}

pub(super) struct MetricsComputeOutput {
    pub(super) active_report: Value,
    pub(super) cached_reports: Vec<(String, Value)>,
    pub(super) updated_facts: Vec<(String, CachedSourceFacts)>,
    pub(super) dashboard_path: Option<String>,
    pub(super) config_layers: Vec<Value>,
    pub(super) dependencies: Vec<PathBuf>,
    pub(super) resolved_sig: String,
}

pub(super) fn dashboard_metrics_sig(dashboard_yaml: &Value) -> String {
    let raw = serde_json::to_vec(dashboard_yaml).unwrap_or_default();
    sha256_hex(&raw)[..16].to_string()
}

pub(super) fn collect_metrics_inputs(sources: &[ProjectSourceRuntime]) -> Vec<MetricsSourceInput> {
    sources
        .iter()
        .filter_map(|s| {
            s.ir_doc.as_ref().map(|ir| MetricsSourceInput {
                id: s.summary.id.clone(),
                geom_etag: s.summary.geom_etag.clone(),
                meta_etag: s.summary.meta_etag.clone(),
                ir_doc: ir.clone(),
                prebuilt_meshes: s.prebuilt_meshes.clone(),
                cached_facts: s.metrics_facts.clone(),
            })
        })
        .collect()
}

pub(super) fn sources_sig_for_scope(
    sources: &[(String, String, String)],
    scope: Option<&str>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (id, g, m) in sources {
        if scope.is_none() || scope == Some(id.as_str()) {
            parts.push(format!("{}:{}:{}", id, g, m));
        }
    }
    parts.join("|")
}

pub(super) fn build_metrics_cache_key_from_sigs(
    scope: Option<&str>,
    sources_sig: &str,
    compare_sig: &str,
    preset: &str,
    story_height_mm: f64,
    dash_sig: &str,
) -> String {
    format!(
        "{}|{}|{}|{}|{:.0}|{}",
        scope.unwrap_or("__all__"),
        sources_sig,
        compare_sig,
        preset,
        story_height_mm.round(),
        dash_sig
    )
}

pub(super) fn build_metrics_cache_key(
    scope: Option<&str>,
    sources: &[ProjectSourceRuntime],
    compare_sig: &str,
    preset: &str,
    story_height_mm: f64,
    dash_sig: &str,
) -> String {
    let tuples: Vec<(String, String, String)> = sources
        .iter()
        .filter(|s| s.ir_doc.is_some())
        .map(|s| {
            (
                s.summary.id.clone(),
                s.summary.geom_etag.clone(),
                s.summary.meta_etag.clone(),
            )
        })
        .collect();
    let s_sig = sources_sig_for_scope(&tuples, scope);
    build_metrics_cache_key_from_sigs(scope, &s_sig, compare_sig, preset, story_height_mm, dash_sig)
}

pub(super) fn apply_metrics_compute_output(rt: &mut ProjectTabRuntime, out: &MetricsComputeOutput) {
    for (sid, cf) in &out.updated_facts {
        if let Some(src) = rt.sources.iter_mut().find(|s| &s.summary.id == sid) {
            src.metrics_facts = Some(cf.clone());
        }
    }
    rt.summary.dashboard_path = out.dashboard_path.clone();
    rt.summary.config_layers = out.config_layers.clone();
    rt.config_dependencies = out.dependencies.clone();
    if rt.metrics_cache.len() + out.cached_reports.len() > MAX_METRICS_CACHE_ENTRIES {
        rt.metrics_cache.clear();
    }
    for (k, v) in &out.cached_reports {
        rt.metrics_cache.insert(k.clone(), v.clone());
    }
    let _ = &out.resolved_sig;
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compute_scoped_metrics_in_process(
    sources: &[MetricsSourceInput],
    active_scope: Option<&str>,
    compare_ir: Option<&Value>,
    compare_sig: &str,
    root_dir: &Path,
    preset: &str,
    story_height_mm: f64,
    dash_sig: &str,
    is_multi: bool,
    prewarm_all_scopes: bool,
) -> Result<MetricsComputeOutput, String> {
    if sources.is_empty() {
        return Err("No loaded model IR for metrics".to_string());
    }

    let (classify_rules, _dash, resolved) =
        bimmux_workspace::metrics::resolve_workspace_dashboard(
            root_dir,
            Some(preset),
            Some(story_height_mm),
        )
        .map_err(|e| e.message.clone())?;
    let effective_story_h = resolved.story_height_mm;
    let effective_dash_sig = format!("{}:{}", dash_sig, resolved.sig);

    let rules_sig = sha256_hex(
        serde_json::to_string(&classify_rules)
            .unwrap_or_default()
            .as_bytes(),
    )[..16]
        .to_string();

    let mut facts_by_id: Vec<(String, Arc<bimmux_workspace::metrics::SourceFacts>)> =
        Vec::with_capacity(sources.len());
    let mut updated_facts: Vec<(String, CachedSourceFacts)> = Vec::new();
    let tuples: Vec<(String, String, String)> = sources
        .iter()
        .map(|s| (s.id.clone(), s.geom_etag.clone(), s.meta_etag.clone()))
        .collect();

    for src in sources {
        let facts_key = format!(
            "{}|{}|{}|{:.0}|{}|{}",
            src.id,
            src.geom_etag,
            src.meta_etag,
            effective_story_h.round(),
            is_multi,
            rules_sig
        );
        if let Some(ref cf) = src.cached_facts {
            if cf.cache_key == facts_key {
                facts_by_id.push((src.id.clone(), cf.facts.clone()));
                continue;
            }
        }
        let prefix = is_multi.then(|| format!("{}::", src.id));
        let facts = Arc::new(bimmux_workspace::metrics::build_source_facts_with_prebuilt(
            &src.ir_doc,
            &classify_rules,
            effective_story_h,
            None,
            is_multi.then_some(src.id.as_str()),
            prefix.as_deref(),
            src.prebuilt_meshes.as_deref(),
        ));
        updated_facts.push((
            src.id.clone(),
            CachedSourceFacts {
                cache_key: facts_key,
                facts: facts.clone(),
            },
        ));
        facts_by_id.push((src.id.clone(), facts));
    }

    let only_set = HashSet::new();
    let prev_report = if !is_multi {
        if let Some(cmp_doc) = compare_ir {
            let cmp_facts = bimmux_workspace::metrics::build_source_facts(
                cmp_doc,
                &classify_rules,
                effective_story_h,
                None,
                None,
                None,
            );
            Some(
                bimmux_workspace::metrics::compute_metrics_report_resolved(
                    &[&cmp_facts],
                    &resolved,
                    &only_set,
                    None,
                    false,
                    true,
                    None,
                    sha256_hex(compare_sig.as_bytes()),
                    None,
                )
                .map_err(|e| e.message.clone())?,
            )
        } else {
            None
        }
    } else {
        None
    };

    let eval_scope = |scope: Option<&str>| -> Result<(String, Value), String> {
        let selected: Vec<&bimmux_workspace::metrics::SourceFacts> = facts_by_id
            .iter()
            .filter(|(id, _)| scope.is_none() || scope == Some(id.as_str()))
            .map(|(_, f)| f.as_ref())
            .collect();
        if selected.is_empty() {
            return Err("No loaded source matches metrics scope".to_string());
        }
        let s_sig = sources_sig_for_scope(&tuples, scope);
        let cache_key = build_metrics_cache_key_from_sigs(
            scope,
            &s_sig,
            compare_sig,
            preset,
            effective_story_h,
            &effective_dash_sig,
        );
        let ir_sha = sha256_hex(s_sig.as_bytes());
        let rep = bimmux_workspace::metrics::compute_metrics_report_resolved(
            &selected,
            &resolved,
            &only_set,
            prev_report.as_ref(),
            false,
            false,
            None,
            ir_sha,
            None,
        )
        .map_err(|e| e.message.clone())?;
        let val = serde_json::to_value(&rep).map_err(|e| e.to_string())?;
        Ok((cache_key, val))
    };

    let mut cached_reports: Vec<(String, Value)> = Vec::new();
    let (active_key, active_report) = eval_scope(active_scope)?;
    cached_reports.push((active_key, active_report.clone()));

    if prewarm_all_scopes && is_multi {
        if active_scope.is_some() {
            if let Ok(entry) = eval_scope(None) {
                cached_reports.push(entry);
            }
        }
        for (sid, _) in &facts_by_id {
            if active_scope != Some(sid.as_str()) {
                if let Ok(entry) = eval_scope(Some(sid.as_str())) {
                    cached_reports.push(entry);
                }
            }
        }
    }

    let config_layers: Vec<Value> = resolved
        .layers
        .iter()
        .filter_map(|l| serde_json::to_value(l).ok())
        .collect();

    Ok(MetricsComputeOutput {
        active_report,
        cached_reports,
        updated_facts,
        dashboard_path: resolved
            .dashboard_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
        config_layers,
        dependencies: resolved.dependencies,
        resolved_sig: resolved.sig,
    })
}
