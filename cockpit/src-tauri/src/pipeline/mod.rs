//! Non-blocking federated project ingestion, per-source dual ETag caching, shared `f64` `origin_m`,
//! metrics/BPV1/cross-model clash pipeline, Cross-Tab diff, and per-source notify v8 watchers.

mod dashboard;
mod ingest;
mod metrics;
mod refresh;
mod scene;
mod sources;
#[cfg(test)]
mod tests;

pub use bimmux_ir::paths::clean_windows_path;

pub use dashboard::{
    delete_user_preset_guarded, open_dashboard_target_in_os, reload_matching_dashboards,
    reload_project_dashboard_from_disk, save_project_as_user_preset, start_project_config_watch,
    update_project_dashboard,
};
#[allow(unused_imports)]
pub(crate) use ingest::{
    bimcraft_read_args, extract_drawings_summary_from_ir, extract_project_drawings_summary,
};
pub use metrics::set_metrics_source_scope;
pub use refresh::{
    refresh_project, refresh_project_source, run_project_clash, run_project_map_check,
};
#[allow(unused_imports)]
pub(crate) use scene::{build_project_scene_with_meshes, build_viewer_scene_json};
pub use sources::{
    add_project_sources, close_project_tab, open_project_tab, open_project_tab_multi,
    patch_project_source, remove_project_source, reorder_project_sources, restore_saved_workspace,
    save_project_config_yaml, set_project_watch, set_source_watch,
};

use crate::state::{now_ms, ProjectSourceRuntime, ProjectSourceSummary, ProjectTabRuntime};
use ingest::detect_source_kind;
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const BASELINE_COMPARE_ID: &str = "__baseline__";

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SourcePatchReq {
    pub label: Option<String>,
    pub discipline: Option<String>,
    pub sync_role: Option<String>,
    pub offset_mm: Option<[f64; 3]>,
    pub rotation_deg: Option<f64>,
    pub watching: Option<bool>,
    pub order: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ClashRunOptions {
    /// `"cross_model"` (default when `sources.len() > 1`), `"all"`, or `"pair"`.
    pub scope: Option<String>,
    /// Explicit `[source_a_id, source_b_id]` when `scope == "pair"`.
    pub pair: Option<[String; 2]>,
}

#[derive(Debug, Clone)]
pub(super) enum RefreshTarget {
    /// Initial background load spawned when a tab opens; skipped if another refresh already ran.
    InitialOnly,
    /// Re-ingest every source from disk.
    All,
    /// Re-ingest only this source (plus any unloaded sources).
    Only(String),
    /// Ingest only sources without cached IR yet; keep already-loaded IRs in RAM.
    MissingOnly,
}

#[derive(Debug, Clone)]
pub(super) struct ResolvedSourceSpec {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) path: PathBuf,
    pub(super) discipline: String,
    pub(super) sync_role: String,
    pub(super) order: usize,
    pub(super) watching: bool,
    pub(super) offset_mm: [f64; 3],
    pub(super) rotation_deg: f64,
    pub(super) run_argv: Vec<String>,
}

pub fn make_cmd(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn watcher_key(project_id: &str, source_id: &str) -> String {
    format!("{}::{}", project_id, source_id)
}

pub fn default_sync_role_for_kind(kind: &str) -> &'static str {
    if kind.eq_ignore_ascii_case("ifc") {
        "reference"
    } else {
        "editable"
    }
}

pub fn infer_discipline_from_path(path: &Path) -> &'static str {
    let stem = clean_stem(path).to_lowercase();
    let tokens: Vec<&str> = stem
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let has = |list: &[&str]| tokens.iter().any(|t| list.contains(t));
    if has(&[
        "mep", "ov", "vk", "eom", "ss", "hvac", "plumb", "plumbing", "elec", "electrical",
        "mech", "mechanical", "ов", "вк", "эом", "сс", "иос", "тм", "овик",
    ]) {
        "mep"
    } else if has(&[
        "kr", "str", "struct", "structural", "kj", "km", "кж", "км", "кр", "крд", "констр",
    ]) {
        "struct"
    } else if has(&["site", "gp", "topo", "landscape", "гп", "генплан", "пзу"]) {
        "site"
    } else if has(&["ar", "arch", "architecture", "ар", "арх", "аи"]) {
        "arch"
    } else {
        "other"
    }
}

pub(super) fn clean_stem(path: &Path) -> String {
    let raw = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "model".to_string());
    raw.strip_suffix(".ir")
        .or_else(|| raw.strip_suffix(".IR"))
        .unwrap_or(&raw)
        .to_string()
}

pub(super) fn slugify_source_id(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "model".to_string()
    } else {
        trimmed.chars().take(32).collect()
    }
}

pub(super) fn make_unique_source_id(existing: &HashSet<String>, path: &Path, preferred: Option<&str>) -> String {
    let base = preferred
        .map(slugify_source_id)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| slugify_source_id(&clean_stem(path)));
    if !existing.contains(&base) {
        return base;
    }
    for n in 2..1000 {
        let cand = format!("{}_{}", base, n);
        if !existing.contains(&cand) {
            return cand;
        }
    }
    format!("{}_{}", base, now_ms())
}

pub(super) fn normalize_discipline(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "arch" | "ar" => "arch".to_string(),
        "struct" | "kr" | "str" => "struct".to_string(),
        "mep" | "hvac" => "mep".to_string(),
        "site" | "gp" => "site".to_string(),
        _ => "other".to_string(),
    }
}

pub(super) fn normalize_sync_role(raw: &str) -> String {
    if raw.trim().eq_ignore_ascii_case("editable") {
        "editable".to_string()
    } else {
        "reference".to_string()
    }
}

pub(super) fn make_source_runtime(spec: &ResolvedSourceSpec) -> ProjectSourceRuntime {
    let kind = detect_source_kind(&spec.path);
    ProjectSourceRuntime {
        summary: ProjectSourceSummary {
            id: spec.id.clone(),
            label: spec.label.clone(),
            path: spec.path.to_string_lossy().to_string(),
            kind,
            discipline: spec.discipline.clone(),
            sync_role: spec.sync_role.clone(),
            order: spec.order,
            watching: spec.watching,
            offset_mm: spec.offset_mm,
            rotation_deg: spec.rotation_deg,
            revision: 0,
            geom_etag: String::new(),
            meta_etag: String::new(),
            loading: true,
            stale: false,
            last_error: None,
            elements_count: 0,
            bbox_min_m: None,
            bbox_max_m: None,
            has_bpv1: false,
        },
        ir_doc: None,
        prebuilt_meshes: None,
        basepoint: None,
        metrics_facts: None,
        bpv1_bytes: None,
        bpv1_origin_m: None,
        bpv1_offset_mm: [0.0, 0.0, 0.0],
        bpv1_rotation_deg: 0.0,
        bpv1_key_prefix: None,
        bpv1_geom_etag: String::new(),
        scene_json: None,
        scene_meta_etag: String::new(),
        scene_offset_mm: [0.0, 0.0, 0.0],
        scene_rotation_deg: 0.0,
        scene_key_prefix: None,
        scene_label: String::new(),
        scene_discipline: String::new(),
        skipped_without_geometry: 0,
        run_argv: spec.run_argv.clone(),
    }
}

pub(super) fn sync_project_summary_from_sources(rt: &mut ProjectTabRuntime) {
    rt.sources.sort_by_key(|s| s.summary.order);
    for (idx, src) in rt.sources.iter_mut().enumerate() {
        src.summary.order = idx;
    }
    if rt.sources.is_empty() {
        return;
    }
    let primary_idx = rt
        .sources
        .iter()
        .position(|s| s.summary.id == rt.summary.primary_source_id)
        .unwrap_or(0);
    rt.summary.primary_source_id = rt.sources[primary_idx].summary.id.clone();
    rt.summary.source_path = rt.sources[primary_idx].summary.path.clone();
    rt.summary.source_kind = rt.sources[primary_idx].summary.kind.clone();
    rt.summary.watching = rt.sources.iter().any(|s| s.summary.watching);
    rt.summary.elements_count = rt.sources.iter().map(|s| s.summary.elements_count).sum();
    rt.summary.sources = rt.sources.iter().map(|s| s.summary.clone()).collect();
    rt.ir_doc = rt.sources[primary_idx].ir_doc.clone();
    rt.bpv1_bytes = rt.sources[primary_idx].bpv1_bytes.clone();
}
