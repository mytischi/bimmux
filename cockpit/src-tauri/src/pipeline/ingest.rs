//! Workspace/entry resolution, script trust auditing, source ingestion, and drawings summaries.

use super::{
    clean_stem, clean_windows_path, default_sync_role_for_kind, infer_discipline_from_path,
    make_cmd, make_unique_source_id, normalize_discipline, normalize_sync_role, ResolvedSourceSpec,
};
use crate::state::{
    bimmux_data_dir, compute_script_trust_hash, is_script_trusted, DrawingDefectSummary,
    DrawingSheetSummary, DrawingsSummary, ProjectSourceRuntime, SavedSourceEntry,
    UntrustedScriptInfo,
};
use bimmux_workspace::config::{load_project_yaml, ProjectConfig};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[allow(clippy::type_complexity)]
pub(super) fn resolve_workspace_entry(
    canon: &Path,
    custom_name: Option<String>,
    preset_override: Option<String>,
    auto_watch: bool,
) -> Result<
    (
        PathBuf,
        Vec<ResolvedSourceSpec>,
        String,
        String,
        String,
        f64,
        Option<String>,
        String,
        bool,
        Value,
        Option<Value>,
        Vec<UntrustedScriptInfo>,
    ),
    String,
> {
    let root_dir = if canon.is_dir() {
        canon.to_path_buf()
    } else {
        let parent = canon.parent().unwrap_or(canon).to_path_buf();
        find_workspace_root(&parent).unwrap_or(parent)
    };

    let proj_yaml_path = root_dir.join(".bimmux").join("project.yaml");
    let dash_yaml_path = root_dir.join(".bimmux").join("dashboard.yaml");
    let has_project_yaml = proj_yaml_path.is_file();

    let proj_cfg: Option<ProjectConfig> = has_project_yaml
        .then(|| load_project_yaml(&proj_yaml_path).ok())
        .flatten();
    let proj_val: Value = fs::read_to_string(&proj_yaml_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let dash_val: Value = fs::read_to_string(&dash_yaml_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or_else(|| {
            json!({
                "schema": "bimmux.dashboard/1",
                "preset": "iso-9836",
                "story_height_mm": 3000.0,
                "metrics": {}
            })
        });

    let mut resolved_sources: Vec<ResolvedSourceSpec> = Vec::new();
    let mut primary_id = String::new();

    if canon.is_dir() {
        if let Some(ref cfg) = proj_cfg {
            let mut source_keys: Vec<String> = Vec::new();
            if !cfg.loaded.is_empty() {
                for k in &cfg.loaded {
                    if cfg.sources.contains_key(k) && !source_keys.contains(k) {
                        source_keys.push(k.clone());
                    }
                }
            } else if let Some(ref act) = cfg.active {
                if cfg.sources.contains_key(act) {
                    source_keys.push(act.clone());
                }
            } else {
                let mut pairs: Vec<(usize, String)> = cfg
                    .sources
                    .iter()
                    .enumerate()
                    .map(|(i, (k, sd))| (sd.order.unwrap_or(i), k.clone()))
                    .collect();
                pairs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                source_keys = pairs.into_iter().map(|(_, k)| k).collect();
            }

            for (idx, key) in source_keys.into_iter().enumerate() {
                if let Some(sd) = cfg.sources.get(&key) {
                    if let Some(ref rel) = sd.file {
                        let p = Path::new(rel);
                        let abs = if p.is_absolute() {
                            p.to_path_buf()
                        } else {
                            root_dir.join(p)
                        };
                        let cleaned = clean_windows_path(&fs::canonicalize(&abs).unwrap_or(abs));
                        if cleaned.is_file() {
                            let kind = sd
                                .format
                                .clone()
                                .unwrap_or_else(|| detect_source_kind(&cleaned));
                            resolved_sources.push(ResolvedSourceSpec {
                                id: key.clone(),
                                label: sd.label.clone().unwrap_or_else(|| clean_stem(&cleaned)),
                                path: cleaned.clone(),
                                discipline: sd
                                    .discipline
                                    .as_deref()
                                    .map(normalize_discipline)
                                    .unwrap_or_else(|| {
                                        infer_discipline_from_path(&cleaned).to_string()
                                    }),
                                sync_role: sd
                                    .sync_role
                                    .as_deref()
                                    .map(normalize_sync_role)
                                    .unwrap_or_else(|| {
                                        default_sync_role_for_kind(&kind).to_string()
                                    }),
                                order: sd.order.unwrap_or(idx),
                                watching: auto_watch,
                                offset_mm: sd.offset_mm,
                                rotation_deg: sd.rotation_deg,
                                run_argv: sd.run.clone(),
                            });
                        }
                    }
                }
            }
            if let Some(ref act) = cfg.active {
                if resolved_sources.iter().any(|s| &s.id == act) {
                    primary_id = act.clone();
                }
            }
        }
        if resolved_sources.is_empty() {
            let src = pick_primary_source_in_dir(&root_dir)?;
            let kind = detect_source_kind(&src);
            let sid = make_unique_source_id(&HashSet::new(), &src, None);
            primary_id = sid.clone();
            resolved_sources.push(ResolvedSourceSpec {
                id: sid,
                label: clean_stem(&src),
                path: src.clone(),
                discipline: infer_discipline_from_path(&src).to_string(),
                sync_role: default_sync_role_for_kind(&kind).to_string(),
                order: 0,
                watching: auto_watch,
                offset_mm: [0.0, 0.0, 0.0],
                rotation_deg: 0.0,
                run_argv: Vec::new(),
            });
        }
    } else {
        let kind = detect_source_kind(canon);
        let matched_def = proj_cfg.as_ref().and_then(|cfg| {
            cfg.sources.iter().find(|(_, sd)| {
                sd.file.as_deref().is_some_and(|f| {
                    let p = Path::new(f);
                    let abs = if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        root_dir.join(p)
                    };
                    let cleaned = clean_windows_path(&fs::canonicalize(&abs).unwrap_or(abs));
                    cleaned.to_string_lossy().eq_ignore_ascii_case(&canon.to_string_lossy())
                })
            })
        });
        let (sid, label, disc, role, off, rot, run_argv) = if let Some((k, sd)) = matched_def {
            (
                k.clone(),
                sd.label.clone().unwrap_or_else(|| clean_stem(canon)),
                sd.discipline
                    .as_deref()
                    .map(normalize_discipline)
                    .unwrap_or_else(|| infer_discipline_from_path(canon).to_string()),
                sd.sync_role
                    .as_deref()
                    .map(normalize_sync_role)
                    .unwrap_or_else(|| default_sync_role_for_kind(&kind).to_string()),
                sd.offset_mm,
                sd.rotation_deg,
                sd.run.clone(),
            )
        } else {
            (
                make_unique_source_id(&HashSet::new(), canon, None),
                clean_stem(canon),
                infer_discipline_from_path(canon).to_string(),
                default_sync_role_for_kind(&kind).to_string(),
                [0.0, 0.0, 0.0],
                0.0,
                Vec::new(),
            )
        };
        primary_id = sid.clone();
        resolved_sources.push(ResolvedSourceSpec {
            id: sid,
            label,
            path: canon.to_path_buf(),
            discipline: disc,
            sync_role: role,
            order: 0,
            watching: auto_watch,
            offset_mm: off,
            rotation_deg: rot,
            run_argv,
        });
    }

    if primary_id.is_empty() {
        primary_id = resolved_sources[0].id.clone();
    }

    let primary_path = &resolved_sources
        .iter()
        .find(|s| s.id == primary_id)
        .unwrap_or(&resolved_sources[0])
        .path;

    let name = custom_name
        .or_else(|| {
            proj_val
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
        })
        .unwrap_or_else(|| {
            let stem = clean_stem(primary_path);
            if !stem.is_empty() {
                stem
            } else {
                root_dir
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Project".to_string())
            }
        });

    let preset = preset_override
        .or_else(|| dash_val.get("preset").and_then(Value::as_str).map(String::from))
        .unwrap_or_else(|| "iso-9836".to_string());
    let story_h = dash_val
        .get("story_height_mm")
        .and_then(Value::as_f64)
        .unwrap_or(3000.0);

    let baseline_path = resolve_baseline_path(&proj_val, &root_dir);
    let controls_schema = resolve_controls_schema(&proj_val, &root_dir);
    let target_mode = resolve_target_mode(&proj_cfg);
    let untrusted = audit_workspace_scripts(&root_dir, &proj_val, &dash_val);

    Ok((
        root_dir,
        resolved_sources,
        primary_id,
        name,
        preset,
        story_h,
        baseline_path,
        target_mode,
        has_project_yaml,
        dash_val,
        controls_schema,
        untrusted,
    ))
}

#[allow(clippy::type_complexity)]
pub(super) fn resolve_multi_entry(
    canon_paths: &[PathBuf],
    custom_name: Option<String>,
    preset_override: Option<String>,
    auto_watch: bool,
    saved_override: Option<&[SavedSourceEntry]>,
) -> Result<
    (
        PathBuf,
        Vec<ResolvedSourceSpec>,
        String,
        String,
        String,
        f64,
        Option<String>,
        String,
        bool,
        Value,
        Option<Value>,
        Vec<UntrustedScriptInfo>,
    ),
    String,
> {
    let first = &canon_paths[0];
    let parent = if first.is_dir() {
        first.to_path_buf()
    } else {
        first.parent().unwrap_or(first).to_path_buf()
    };
    let root_dir = find_workspace_root(&parent).unwrap_or(parent);
    let proj_yaml_path = root_dir.join(".bimmux").join("project.yaml");
    let dash_yaml_path = root_dir.join(".bimmux").join("dashboard.yaml");
    let has_project_yaml = proj_yaml_path.is_file();

    let proj_cfg: Option<ProjectConfig> = has_project_yaml
        .then(|| load_project_yaml(&proj_yaml_path).ok())
        .flatten();
    let proj_val: Value = fs::read_to_string(&proj_yaml_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let dash_val: Value = fs::read_to_string(&dash_yaml_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or_else(|| {
            json!({
                "schema": "bimmux.dashboard/1",
                "preset": "iso-9836",
                "story_height_mm": 3000.0,
                "metrics": {}
            })
        });

    let mut used_ids = HashSet::new();
    let mut resolved = Vec::new();
    for (idx, p) in canon_paths.iter().enumerate() {
        if !p.is_file() {
            continue;
        }
        let saved = saved_override.and_then(|list| {
            list.iter()
                .find(|s| s.path.eq_ignore_ascii_case(&p.to_string_lossy()))
        });
        let kind = detect_source_kind(p);
        let sid = make_unique_source_id(&used_ids, p, saved.map(|s| s.id.as_str()));
        used_ids.insert(sid.clone());
        resolved.push(ResolvedSourceSpec {
            id: sid,
            label: saved
                .and_then(|s| s.label.clone())
                .unwrap_or_else(|| clean_stem(p)),
            path: p.clone(),
            discipline: saved
                .and_then(|s| s.discipline.as_deref())
                .map(normalize_discipline)
                .unwrap_or_else(|| infer_discipline_from_path(p).to_string()),
            sync_role: saved
                .and_then(|s| s.sync_role.as_deref())
                .map(normalize_sync_role)
                .unwrap_or_else(|| default_sync_role_for_kind(&kind).to_string()),
            order: saved.map(|s| s.order).unwrap_or(idx),
            watching: saved.map(|s| s.watching).unwrap_or(auto_watch),
            offset_mm: saved.map(|s| s.offset_mm).unwrap_or([0.0, 0.0, 0.0]),
            rotation_deg: saved.map(|s| s.rotation_deg).unwrap_or(0.0),
            run_argv: Vec::new(),
        });
    }
    if resolved.is_empty() {
        return Err("No valid model files provided.".to_string());
    }
    resolved.sort_by_key(|s| s.order);
    let primary_id = resolved[0].id.clone();

    let name = custom_name.unwrap_or_else(|| {
        if resolved.len() > 1 {
            root_dir
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{} +{}", resolved[0].label, resolved.len() - 1))
        } else {
            resolved[0].label.clone()
        }
    });
    let preset = preset_override
        .or_else(|| dash_val.get("preset").and_then(Value::as_str).map(String::from))
        .unwrap_or_else(|| "iso-9836".to_string());
    let story_h = dash_val
        .get("story_height_mm")
        .and_then(Value::as_f64)
        .unwrap_or(3000.0);

    let baseline_path = resolve_baseline_path(&proj_val, &root_dir);
    let controls_schema = resolve_controls_schema(&proj_val, &root_dir);
    let target_mode = resolve_target_mode(&proj_cfg);
    let untrusted = audit_workspace_scripts(&root_dir, &proj_val, &dash_val);

    Ok((
        root_dir,
        resolved,
        primary_id,
        name,
        preset,
        story_h,
        baseline_path,
        target_mode,
        has_project_yaml,
        dash_val,
        controls_schema,
        untrusted,
    ))
}

pub(super) fn resolve_target_mode(proj_cfg: &Option<ProjectConfig>) -> String {
    match proj_cfg.as_ref().and_then(|c| c.target.as_ref()) {
        Some(t) => {
            let m = t.mode.trim();
            if m.is_empty() {
                "read_only".to_string()
            } else {
                m.to_string()
            }
        }
        None => "writable".to_string(),
    }
}

pub(super) fn resolve_baseline_path(proj_val: &Value, root_dir: &Path) -> Option<String> {
    proj_val
        .get("baseline")
        .and_then(|b| b.get("file").or_else(|| b.get("path")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|rel| {
            let p = Path::new(rel);
            let abs = if p.is_absolute() {
                p.to_path_buf()
            } else {
                root_dir.join(p)
            };
            let cleaned = clean_windows_path(&fs::canonicalize(&abs).unwrap_or(abs));
            cleaned.is_file().then(|| cleaned.to_string_lossy().to_string())
        })
}

pub(super) fn resolve_controls_schema(proj_val: &Value, root_dir: &Path) -> Option<Value> {
    proj_val
        .get("controls")
        .and_then(|c| c.get("schema"))
        .and_then(Value::as_str)
        .and_then(|rel| fs::read_to_string(root_dir.join(rel)).ok())
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
}

/// Audit both `dashboard.metrics.*.run` AND `project.sources.*.run` for SHA-256 Trust Gate.
pub(super) fn audit_workspace_scripts(
    root_dir: &Path,
    proj_val: &Value,
    dash_val: &Value,
) -> Vec<UntrustedScriptInfo> {
    let mut untrusted = Vec::new();
    let mut audit_argv = |id: String, run_arr: &[Value]| {
        let argv: Vec<String> = run_arr
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect();
        if !argv.is_empty() {
            let hash = compute_script_trust_hash(root_dir, &argv);
            let trusted = is_script_trusted(root_dir, &argv, &hash);
            untrusted.push(UntrustedScriptInfo {
                id,
                argv,
                sha256: hash,
                trusted,
            });
        }
    };

    if let Some(metrics_obj) = dash_val.get("metrics").and_then(Value::as_object) {
        for (mid, mspec) in metrics_obj {
            if let Some(run_arr) = mspec.get("run").and_then(Value::as_array) {
                audit_argv(format!("metric:{}", mid), run_arr);
            }
        }
    }
    if let Some(sources_obj) = proj_val.get("sources").and_then(Value::as_object) {
        for (sid, sdef) in sources_obj {
            if let Some(run_arr) = sdef.get("run").and_then(Value::as_array) {
                audit_argv(format!("source:{}", sid), run_arr);
            }
        }
    }
    untrusted
}

pub(super) fn find_workspace_root(start: &Path) -> Option<PathBuf> {
    let data_dir = clean_windows_path(&bimmux_data_dir());
    // Pass 1: align 100% with `bimmux_workspace::config::discover_workspace` — climb until an
    // actual `.bimmux/project.yaml` or `.bimmux/dashboard.yaml` is found (never stop on empty `.bimmux/blobs`).
    let mut cur = clean_windows_path(&fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf()));
    let mut git_fallback: Option<PathBuf> = None;
    loop {
        let bm = cur.join(".bimmux");
        if bm != data_dir && (bm.join("project.yaml").is_file() || bm.join("dashboard.yaml").is_file()) {
            return Some(cur);
        }
        if git_fallback.is_none() && cur.join(".git").exists() {
            git_fallback = Some(cur.clone());
        }
        if !cur.pop() {
            break;
        }
    }
    git_fallback
}

pub(super) async fn wait_for_file_size_stable(path: &Path) {
    let mut prev_len = fs::metadata(path).map(|m| m.len()).ok();
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let cur_len = fs::metadata(path).map(|m| m.len()).ok();
        if cur_len.is_some() && cur_len == prev_len && cur_len.unwrap_or(0) > 0 {
            return;
        }
        prev_len = cur_len;
    }
}

pub(super) fn pick_primary_source_in_dir(dir: &Path) -> Result<PathBuf, String> {
    let exts = ["ifc", "bimc", "bimcraft", "ir.json", "skp", "3dm", "json"];
    let entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    for ext in exts {
        if let Some(hit) = entries.iter().find(|p| {
            let s = p.to_string_lossy().to_lowercase();
            s.ends_with(&format!(".{}", ext))
                && !s.ends_with("package.json")
                && !s.ends_with("tsconfig.json")
        }) {
            return Ok(hit.clone());
        }
    }
    Err(format!(
        "No .ifc, .bimc, .ir.json, .skp, or .3dm model file found in '{}'",
        dir.display()
    ))
}

pub(super) fn detect_source_kind(path: &Path) -> String {
    let low = path.to_string_lossy().to_lowercase();
    if low.ends_with(".ifc") {
        "ifc".to_string()
    } else if low.ends_with(".bimc") || low.ends_with(".bimcraft") {
        "bimcraft".to_string()
    } else if low.ends_with(".skp") {
        "sketchup".to_string()
    } else if low.ends_with(".3dm") {
        "rhino".to_string()
    } else {
        "ir".to_string()
    }
}

pub(super) fn detect_git_branch(root_dir: &Path) -> Option<String> {
    let head_path = root_dir.join(".git").join("HEAD");
    let raw = fs::read_to_string(head_path).ok()?;
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("ref: refs/heads/") {
        Some(rest.to_string())
    } else if trimmed.len() >= 7 {
        Some(trimmed[..7].to_string())
    } else {
        None
    }
}

pub(super) struct IngestSourceOutput {
    pub(super) ir_doc: Value,
    pub(super) prebuilt_meshes: Option<bimmux_geom::PrebuiltMeshMap>,
    pub(super) basepoint: Option<bimmux_import::IfcBasepointInfo>,
    pub(super) skipped: usize,
    pub(super) fast_geom_etag: Option<String>,
}

pub(crate) fn bimcraft_read_args(source_path: &Path, include_drawings: bool) -> Vec<String> {
    let mut args = vec!["bimcraft".to_string(), "read".to_string()];
    if include_drawings {
        args.push("--drawings".to_string());
    }
    args.push(source_path.to_string_lossy().into_owned());
    args
}

pub(super) fn stderr_rejects_drawings_flag(stderr: &str) -> bool {
    let low = stderr.to_ascii_lowercase();
    low.contains("--drawings")
        && (low.contains("unexpected") || low.contains("unknown") || low.contains("unrecognized"))
}

pub(super) fn format_sheet_paper_size(sheet: &Value) -> String {
    if let Some(size) = sheet
        .get("size")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return size.to_string();
    }
    if let (Some(w), Some(h)) = (
        sheet
            .get("width_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0),
        sheet
            .get("height_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0),
    ) {
        return format!("{:.0}x{:.0} mm", w, h);
    }
    String::new()
}

/// Extract an IR v0.4 `DrawingsSummary` (sheets, views by kind, item count, and `DRAWING_*` audit
/// defects) from a single IR document. Returns `None` when the document has no `drawings` object.
pub(crate) fn extract_drawings_summary_from_ir(ir_doc: &Value) -> Option<DrawingsSummary> {
    let drawings = ir_doc.get("drawings").and_then(Value::as_object)?;
    let views = drawings
        .get("views")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let items = drawings
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut viewports_per_sheet: HashMap<String, usize> = HashMap::new();
    for item in items {
        if item.get("kind").and_then(Value::as_str) == Some("viewport") {
            if let Some(sheet_key) = item
                .get("sheet_key")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                *viewports_per_sheet.entry(sheet_key.to_string()).or_insert(0) += 1;
            }
        }
    }

    let mut sheets: Vec<DrawingSheetSummary> = Vec::new();
    let mut views_by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut views_count = 0usize;

    for view in views {
        let kind = view
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("other")
            .trim()
            .to_ascii_lowercase();
        if kind == "sheet" {
            let sync_key = view
                .get("sync_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let number = view
                .get("number")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let name = view
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let paper_size = format_sheet_paper_size(view);
            let viewport_count = viewports_per_sheet.get(&sync_key).copied().unwrap_or(0);
            sheets.push(DrawingSheetSummary {
                sync_key,
                number,
                name,
                paper_size,
                viewport_count,
            });
        } else {
            views_count += 1;
            let key = if kind.is_empty() {
                "other".to_string()
            } else {
                kind
            };
            *views_by_kind.entry(key).or_insert(0) += 1;
        }
    }

    sheets.sort_by(|a, b| {
        a.number
            .cmp(&b.number)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.sync_key.cmp(&b.sync_key))
    });

    let mut defects: Vec<DrawingDefectSummary> = Vec::new();
    let mut defects_errors = 0usize;
    let mut defects_warnings = 0usize;
    for raw in bimmux_audit::audit_drawings(ir_doc) {
        let code = raw
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !code.starts_with("DRAWING_") {
            continue;
        }
        let status = raw
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("warn")
            .to_ascii_lowercase();
        if matches!(status.as_str(), "fail" | "error" | "critical") {
            defects_errors += 1;
        } else {
            defects_warnings += 1;
        }
        defects.push(DrawingDefectSummary {
            sync_key: raw
                .get("sync_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            kind: raw
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            code,
            status,
            message: raw
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            hint: raw
                .get("hint")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            path: raw
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }

    Some(DrawingsSummary {
        sheets_count: sheets.len(),
        views_count,
        items_count: items.len(),
        sheets,
        views_by_kind,
        defects,
        defects_errors,
        defects_warnings,
    })
}

pub(crate) fn extract_project_drawings_summary(
    sources: &[ProjectSourceRuntime],
) -> Option<DrawingsSummary> {
    let mut merged: Option<DrawingsSummary> = None;
    for src in sources {
        let Some(ref ir) = src.ir_doc else { continue };
        let Some(sub) = extract_drawings_summary_from_ir(ir) else {
            continue;
        };
        match &mut merged {
            None => merged = Some(sub),
            Some(acc) => {
                acc.sheets_count += sub.sheets_count;
                acc.views_count += sub.views_count;
                acc.items_count += sub.items_count;
                acc.sheets.extend(sub.sheets);
                for (k, v) in sub.views_by_kind {
                    *acc.views_by_kind.entry(k).or_insert(0) += v;
                }
                acc.defects_errors += sub.defects_errors;
                acc.defects_warnings += sub.defects_warnings;
                acc.defects.extend(sub.defects);
            }
        }
    }
    if let Some(ref mut acc) = merged {
        acc.sheets.sort_by(|a, b| {
            a.number
                .cmp(&b.number)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.sync_key.cmp(&b.sync_key))
        });
    }
    merged
}

pub(super) fn ingest_source_to_ir(
    bimmux_bin: &Path,
    repo_root: &Path,
    source_path: &Path,
    source_kind: &str,
) -> Result<IngestSourceOutput, String> {
    match source_kind {
        "ifc" => {
            let cache_blobs = bimmux_data_dir().join("cache").join("blobs");
            let opts = bimmux_import::ImportFileOptions::for_cockpit(
                source_path.to_path_buf(),
                cache_blobs,
            );
            let res = bimmux_import::build_ir_from_file(&opts)?;
            let fast_geom_etag = res.file_sha256.map(|h| h[..16.min(h.len())].to_string());
            Ok(IngestSourceOutput {
                ir_doc: res.ir_doc,
                prebuilt_meshes: res.prebuilt_meshes,
                basepoint: res.basepoint,
                skipped: res.ifc_stats.skipped_without_geometry(),
                fast_geom_etag,
            })
        }
        "bimcraft" => {
            let args_v04 = bimcraft_read_args(source_path, true);
            let out = make_cmd(bimmux_bin)
                .args(&args_v04)
                .output()
                .map_err(|e| format!("Failed spawning bimmux bimcraft read: {}", e))?;
            let out = if !out.status.success()
                && stderr_rejects_drawings_flag(&String::from_utf8_lossy(&out.stderr))
            {
                let args_legacy = bimcraft_read_args(source_path, false);
                make_cmd(bimmux_bin)
                    .args(&args_legacy)
                    .output()
                    .map_err(|e| format!("Failed spawning bimmux bimcraft read: {}", e))?
            } else {
                out
            };
            if !out.status.success() {
                return Err(format!(
                    "bimmux bimcraft read failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            let doc = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
            Ok(IngestSourceOutput {
                ir_doc: doc,
                prebuilt_meshes: None,
                basepoint: None,
                skipped: 0,
                fast_geom_etag: None,
            })
        }
        "sketchup" => {
            let script = repo_root
                .join("adapters")
                .join("sketchup")
                .join("bimmux_sketchup.py");
            let out = make_cmd(Path::new("python"))
                .args([
                    "-X",
                    "utf8",
                    script.to_string_lossy().as_ref(),
                    "read",
                    &source_path.to_string_lossy(),
                ])
                .output()
                .map_err(|e| format!("Failed spawning bimmux-sketchup: {}", e))?;
            if !out.status.success() {
                return Err(format!(
                    "bimmux-sketchup read failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            let doc = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
            Ok(IngestSourceOutput {
                ir_doc: doc,
                prebuilt_meshes: None,
                basepoint: None,
                skipped: 0,
                fast_geom_etag: None,
            })
        }
        "rhino" => {
            let script = repo_root
                .join("adapters")
                .join("rhino")
                .join("bimmux_rhino.py");
            let out = make_cmd(Path::new("python"))
                .args([
                    "-X",
                    "utf8",
                    script.to_string_lossy().as_ref(),
                    "read",
                    &source_path.to_string_lossy(),
                ])
                .output()
                .map_err(|e| format!("Failed spawning bimmux-rhino: {}", e))?;
            if !out.status.success() {
                return Err(format!(
                    "bimmux-rhino read failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            let doc = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
            Ok(IngestSourceOutput {
                ir_doc: doc,
                prebuilt_meshes: None,
                basepoint: None,
                skipped: 0,
                fast_geom_etag: None,
            })
        }
        _ => {
            let raw = fs::read_to_string(source_path).map_err(|e| e.to_string())?;
            let doc = serde_json::from_str(&raw).map_err(|e| format!("Invalid IR JSON: {}", e))?;
            Ok(IngestSourceOutput {
                ir_doc: doc,
                prebuilt_meshes: None,
                basepoint: None,
                skipped: 0,
                fast_geom_etag: None,
            })
        }
    }
}
