use super::{CurtainTypeInfoSnapshot, RevitElementSnapshot};
use bimmux_geom::{curtain_expected_part_counts, CurtainCatalog};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

const CURTAIN_PANEL_THICKNESS_TOL_MM: f64 = 1.0;

#[derive(Debug, Clone, Default)]
pub(super) struct ExpectedCurtainTypeSpec {
    has_mullions_spec: bool,
    v_interior_mullion: Option<String>,
    v_border1_mullion: Option<String>,
    v_border2_mullion: Option<String>,
    h_interior_mullion: Option<String>,
    h_border1_mullion: Option<String>,
    h_border2_mullion: Option<String>,
    panel_type: Option<String>,
    panel_thickness_mm: Option<f64>,
}

fn clean_opt_name(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("<none>") || s.eq_ignore_ascii_case("none") {
        None
    } else {
        Some(s.to_string())
    }
}

pub(super) fn collect_expected_curtain_type_specs(ir: &Value) -> HashMap<String, ExpectedCurtainTypeSpec> {
    let mut specs = HashMap::new();
    let Some(sys_types) = ir.get("system_types").and_then(Value::as_array) else {
        return specs;
    };

    let mut panel_thickness_by_name: HashMap<String, f64> = HashMap::new();
    for st in sys_types {
        if st
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k.trim().eq_ignore_ascii_case("curtain_panel"))
        {
            if let (Some(name), Some(thick)) = (
                st.get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                st.get("thickness_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite()),
            ) {
                panel_thickness_by_name.insert(name.to_lowercase(), thick);
            }
        }
    }

    for st in sys_types {
        let kind = st
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if kind != "wall" && kind != "curtain_wall" {
            continue;
        }
        let Some(name) = st
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(curtain) = st.get("curtain").and_then(Value::as_object) else {
            continue;
        };

        let mullions = curtain.get("mullions").and_then(Value::as_object);
        let read_mullion = |key: &str| -> Option<String> {
            mullions
                .and_then(|m| m.get(key))
                .and_then(Value::as_str)
                .and_then(|s| clean_opt_name(Some(s)))
        };
        let panel_type = curtain
            .get("panel")
            .and_then(Value::as_str)
            .and_then(|s| clean_opt_name(Some(s)));
        let panel_thickness_mm = curtain
            .get("panel_thickness_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .or_else(|| {
                panel_type
                    .as_deref()
                    .and_then(|p| panel_thickness_by_name.get(&p.to_lowercase()).copied())
            });

        let has_mullions_spec = mullions.is_some();
        if !has_mullions_spec && panel_type.is_none() && panel_thickness_mm.is_none() {
            continue;
        }

        specs.insert(
            name.to_lowercase(),
            ExpectedCurtainTypeSpec {
                has_mullions_spec,
                v_interior_mullion: read_mullion("vertical"),
                v_border1_mullion: read_mullion("left"),
                v_border2_mullion: read_mullion("right"),
                h_interior_mullion: read_mullion("horizontal"),
                h_border1_mullion: read_mullion("bottom"),
                h_border2_mullion: read_mullion("top"),
                panel_type,
                panel_thickness_mm,
            },
        );
    }

    specs
}

fn is_empty_panel_alias(name: &str) -> bool {
    let t = name.trim();
    t.eq_ignore_ascii_case("empty")
        || t.eq_ignore_ascii_case("empty system panel: empty")
        || t.eq_ignore_ascii_case("empty panel")
}

fn curtain_type_names_match(expected: &str, actual: &str) -> bool {
    if expected.eq_ignore_ascii_case(actual) {
        return true;
    }
    if is_empty_panel_alias(expected) && is_empty_panel_alias(actual) {
        return true;
    }
    if let Some((_, suffix)) = expected.split_once(':') {
        if suffix.trim().eq_ignore_ascii_case(actual) {
            return true;
        }
    }
    if let Some((_, suffix)) = actual.split_once(':') {
        if expected.eq_ignore_ascii_case(suffix.trim()) {
            return true;
        }
    }
    false
}

fn compare_curtain_type_composition(
    expected: &ExpectedCurtainTypeSpec,
    actual: &CurtainTypeInfoSnapshot,
) -> Vec<String> {
    let mut mismatches = Vec::new();

    if expected.has_mullions_spec {
        let slots = [
            (
                "v_interior_mullion",
                expected.v_interior_mullion.as_deref(),
                actual.v_interior_mullion.as_deref(),
            ),
            (
                "v_border1_mullion",
                expected.v_border1_mullion.as_deref(),
                actual.v_border1_mullion.as_deref(),
            ),
            (
                "v_border2_mullion",
                expected.v_border2_mullion.as_deref(),
                actual.v_border2_mullion.as_deref(),
            ),
            (
                "h_interior_mullion",
                expected.h_interior_mullion.as_deref(),
                actual.h_interior_mullion.as_deref(),
            ),
            (
                "h_border1_mullion",
                expected.h_border1_mullion.as_deref(),
                actual.h_border1_mullion.as_deref(),
            ),
            (
                "h_border2_mullion",
                expected.h_border2_mullion.as_deref(),
                actual.h_border2_mullion.as_deref(),
            ),
        ];

        for (slot, exp_raw, act_raw) in slots {
            let exp = clean_opt_name(exp_raw);
            let act = clean_opt_name(act_raw);
            match (exp.as_deref(), act.as_deref()) {
                (Some(e), Some(a)) => {
                    if !curtain_type_names_match(e, a) {
                        mismatches.push(format!("{slot}: expected '{e}', got '{a}'"));
                    }
                }
                (Some(e), None) => {
                    mismatches.push(format!("{slot}: expected '{e}', got <none>"));
                }
                (None, Some(a)) => {
                    mismatches.push(format!("{slot}: expected <none>, got '{a}'"));
                }
                (None, None) => {}
            }
        }
    }

    if let Some(exp_panel) = expected.panel_type.as_deref() {
        let act_panel = clean_opt_name(actual.panel_type.as_deref());
        match act_panel.as_deref() {
            Some(a) if curtain_type_names_match(exp_panel, a) => {}
            Some(a) => {
                mismatches.push(format!("panel_type: expected '{exp_panel}', got '{a}'"));
            }
            None => {
                mismatches.push(format!("panel_type: expected '{exp_panel}', got <none>"));
            }
        }
    }

    if let (Some(exp_th), Some(act_th)) = (expected.panel_thickness_mm, actual.panel_thickness_mm) {
        if exp_th.is_finite()
            && act_th.is_finite()
            && (act_th - exp_th).abs() > CURTAIN_PANEL_THICKNESS_TOL_MM
        {
            mismatches.push(format!(
                "panel_thickness_mm: expected {exp_th:.1} mm, got {act_th:.1} mm"
            ));
        }
    }

    mismatches
}

fn compare_curtain_part_count_map(
    label: &str,
    expected: &BTreeMap<String, usize>,
    actual: &HashMap<String, usize>,
    mismatches: &mut Vec<String>,
) {
    let mut matched_actual: HashSet<String> = HashSet::new();
    for (exp_name, &exp_count) in expected {
        let mut act_count = 0usize;
        for (act_name, &cnt) in actual {
            if curtain_type_names_match(exp_name, act_name) {
                act_count += cnt;
                matched_actual.insert(act_name.clone());
            }
        }
        if act_count != exp_count {
            mismatches.push(format!(
                "{label}['{exp_name}']: expected {exp_count}, got {act_count}"
            ));
        }
    }
    let mut unexpected: Vec<(&String, &usize)> = actual
        .iter()
        .filter(|(k, &cnt)| cnt > 0 && !matched_actual.contains(*k))
        .collect();
    unexpected.sort_by(|a, b| a.0.cmp(b.0));
    for (act_name, &act_count) in unexpected {
        mismatches.push(format!(
            "{label}['{act_name}']: expected 0, got {act_count}"
        ));
    }
}

pub(super) fn check_element_curtain_type_mismatches(
    el: &Value,
    kind: &str,
    rel: &RevitElementSnapshot,
    curtain_specs: &HashMap<String, ExpectedCurtainTypeSpec>,
    curtain_catalog: &CurtainCatalog,
) -> Vec<String> {
    if kind != "wall" && kind != "curtain_wall" {
        return Vec::new();
    }
    let Some(ref info) = rel.curtain_type_info else {
        return Vec::new();
    };
    let mut mismatches = Vec::new();
    if let Some(type_name) = el
        .get("type_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(expected) = curtain_specs.get(&type_name.to_lowercase()) {
            mismatches.extend(compare_curtain_type_composition(expected, info));
        }
    }

    if info.has_part_counts
        || !info.mullion_counts_by_type.is_empty()
        || !info.panel_counts_by_type.is_empty()
    {
        if let Some(expected_counts) = curtain_expected_part_counts(el, curtain_catalog) {
            if expected_counts.check_mullions {
                compare_curtain_part_count_map(
                    "mullion_count",
                    &expected_counts.mullions_by_type,
                    &info.mullion_counts_by_type,
                    &mut mismatches,
                );
            }
            if expected_counts.check_panels {
                compare_curtain_part_count_map(
                    "panel_count",
                    &expected_counts.panels_by_type,
                    &info.panel_counts_by_type,
                    &mut mismatches,
                );
            }
        }
    }

    mismatches
}
