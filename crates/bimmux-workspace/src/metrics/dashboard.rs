use super::helpers::sha256_hex;
use super::{LayerInfo, MetricOrigin, ResolvedDashboard};
use crate::config::{
    default_international_classify_rules, discover_workspace, load_dashboard_yaml,
    resolve_user_preset_path, ClassifyRule, DashboardConfig, ElementMatcher, MetricSpec,
    StringOrList,
};
use bimmux_ir::errors::CliError;
use bimmux_ir::paths::clean_windows_path;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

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

