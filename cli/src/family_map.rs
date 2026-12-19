//! Company-agnostic declarative Family Mapping Engine (`family-map.v1.yaml`).
//!
//! Resolves 3-layer studio/project/CLI mapping profiles with `extends:` inheritance,
//! matches Scene/BIM IR v0.3 `family_definitions[]` by category/glob/hosting/IFC/MSSK/parameter
//! ranges, computes derived parameters, translates parameter values, formats type names,
//! and powers `bimmux map init | check | apply`.

use crate::bimcraft;
use crate::cli_args::{Cli, MapAction, MapArgs};
use crate::errors::{bimmux_data_dir, CliError, EXIT_INTERNAL, EXIT_OK, EXIT_VALIDATION_OR_DIFF};
use crate::ir::{load_ir, validate_and_enrich_ir};
use crate::pipe;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn default_map_version() -> String {
    "1.0".to_string()
}

fn default_platform() -> String {
    "revit".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FamilyMapFile {
    #[serde(default = "default_map_version")]
    pub map_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "default_platform")]
    pub target_platform: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revit_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_root: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extends: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_policy: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<MappingRule>,
    /// Legacy v0.1 exact family-name mappings (kept for full backwards compatibility).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub families: BTreeMap<String, LegacyFamilyMapRule>,
    /// Legacy v0.1 category fallback mappings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub categories: BTreeMap<String, LegacyFamilyMapRule>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParamRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq: Option<Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuleMatcher {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_glob: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosting: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ifc_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mssk: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ParamRange>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MappingRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(rename = "match")]
    pub match_spec: RuleMatcher,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policy: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name_template: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub param_map: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub computed_params: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub value_map: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LegacyFamilyMapRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policy: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name_template: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub param_map: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub computed_params: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub value_map: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Clone)]
pub struct CompiledRule {
    pub id: String,
    pub source_file: String,
    pub priority: i32,
    pub layer_rank: usize,
    pub rule_index: usize,
    pub match_spec: Option<RuleMatcher>,
    pub target_family: Option<String>,
    pub target_type: Option<String>,
    pub resolved_library_path: Option<String>,
    pub policy: Vec<String>,
    pub type_policy: Option<String>,
    pub type_name_template: Option<String>,
    pub param_map: BTreeMap<String, String>,
    pub computed_params: BTreeMap<String, String>,
    pub value_map: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Default)]
pub struct ResolvedFamilyMap {
    pub sources: Vec<String>,
    pub default_policy: Vec<String>,
    pub rules: Vec<CompiledRule>,
    pub legacy_families: BTreeMap<String, CompiledRule>,
    pub legacy_categories: BTreeMap<String, CompiledRule>,
}

impl ResolvedFamilyMap {
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
            && self.legacy_families.is_empty()
            && self.legacy_categories.is_empty()
    }

    #[cfg(test)]
    pub fn from_single_file(file: &FamilyMapFile, source_label: &str) -> Self {
        let mut out = ResolvedFamilyMap::default();
        out.merge_file(file, source_label, 0);
        out.sort_rules();
        out
    }

    fn merge_file(&mut self, file: &FamilyMapFile, source_label: &str, layer_rank: usize) {
        self.sources.push(source_label.to_string());
        if !file.default_policy.is_empty() {
            self.default_policy = file.default_policy.clone();
        }
        let expanded_root = file.library_root.as_deref().map(expand_env_vars);

        for (idx, r) in file.rules.iter().enumerate() {
            let id = r
                .id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("rule_{}_{}", layer_rank, idx + 1));
            self.rules.push(CompiledRule {
                id,
                source_file: source_label.to_string(),
                priority: r.priority,
                layer_rank,
                rule_index: idx,
                match_spec: Some(r.match_spec.clone()),
                target_family: r.target_family.clone(),
                target_type: r.target_type.clone(),
                resolved_library_path: resolve_library_path(
                    r.library_path.as_deref(),
                    expanded_root.as_deref(),
                ),
                policy: r.policy.clone(),
                type_policy: r.type_policy.clone(),
                type_name_template: r.type_name_template.clone(),
                param_map: r.param_map.clone(),
                computed_params: r.computed_params.clone(),
                value_map: r.value_map.clone(),
            });
        }

        for (idx, (fam_key, lr)) in file.families.iter().enumerate() {
            let norm_key = fam_key.trim().to_lowercase();
            let id = lr
                .map_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("family:{}", fam_key.trim()));
            self.legacy_families.insert(
                norm_key,
                CompiledRule {
                    id,
                    source_file: source_label.to_string(),
                    priority: 0,
                    layer_rank,
                    rule_index: idx,
                    match_spec: None,
                    target_family: lr.target_family.clone(),
                    target_type: lr.target_type.clone(),
                    resolved_library_path: resolve_library_path(
                        lr.library_path.as_deref(),
                        expanded_root.as_deref(),
                    ),
                    policy: lr.policy.clone(),
                    type_policy: lr.type_policy.clone(),
                    type_name_template: lr.type_name_template.clone(),
                    param_map: lr.param_map.clone(),
                    computed_params: lr.computed_params.clone(),
                    value_map: lr.value_map.clone(),
                },
            );
        }

        for (idx, (cat_key, lr)) in file.categories.iter().enumerate() {
            let norm_cat = normalize_category(cat_key);
            let id = lr
                .map_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("category:{}", cat_key.trim()));
            self.legacy_categories.insert(
                norm_cat,
                CompiledRule {
                    id,
                    source_file: source_label.to_string(),
                    priority: 0,
                    layer_rank,
                    rule_index: idx,
                    match_spec: None,
                    target_family: lr.target_family.clone(),
                    target_type: lr.target_type.clone(),
                    resolved_library_path: resolve_library_path(
                        lr.library_path.as_deref(),
                        expanded_root.as_deref(),
                    ),
                    policy: lr.policy.clone(),
                    type_policy: lr.type_policy.clone(),
                    type_name_template: lr.type_name_template.clone(),
                    param_map: lr.param_map.clone(),
                    computed_params: lr.computed_params.clone(),
                    value_map: lr.value_map.clone(),
                },
            );
        }
    }

    fn sort_rules(&mut self) {
        // Higher priority wins; at equal priority, higher cascade layer wins;
        // within the same file, earlier rule wins.
        self.rules.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| b.layer_rank.cmp(&a.layer_rank))
                .then_with(|| a.rule_index.cmp(&b.rule_index))
        });
    }

    pub fn match_family_def(&self, fdef: &Value) -> Option<&CompiledRule> {
        let name = fdef
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let cat = fdef
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let norm_cat = normalize_category(cat);

        // 1. v1.0 ordered declarative rules (sorted by priority DESC, layer DESC, order ASC)
        for rule in &self.rules {
            if let Some(m) = &rule.match_spec {
                if matcher_matches_fdef(m, fdef, name, &norm_cat) {
                    return Some(rule);
                }
            }
        }

        // 2. Legacy v0.1 exact family name (case-insensitive)
        let lower_name = name.to_lowercase();
        if let Some(rule) = self.legacy_families.get(&lower_name) {
            return Some(rule);
        }

        // 3. Legacy v0.1 category fallback (normalized)
        if let Some(rule) = self.legacy_categories.get(&norm_cat) {
            return Some(rule);
        }

        None
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MapApplyReport {
    pub sources: Vec<String>,
    pub total_families: usize,
    pub matched_families: usize,
    pub unmatched_families: usize,
    pub computed_values_written: usize,
    pub values_translated: usize,
    pub types_renamed: usize,
}

/// Expand Windows `%VAR%` and POSIX `${VAR}` environment variables in a path string.
pub fn expand_env_vars(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == '%') {
                let var_name: String = chars[i + 1..i + 1 + end_rel].iter().collect();
                if !var_name.is_empty() {
                    if let Ok(val) = env::var(&var_name) {
                        out.push_str(&val);
                        i += end_rel + 2;
                        continue;
                    }
                }
            }
        } else if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1] == '{' {
            if let Some(end_rel) = chars[i + 2..].iter().position(|&c| c == '}') {
                let var_name: String = chars[i + 2..i + 2 + end_rel].iter().collect();
                if !var_name.is_empty() {
                    if let Ok(val) = env::var(&var_name) {
                        out.push_str(&val);
                        i += end_rel + 3;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn resolve_library_path(raw_path: Option<&str>, expanded_root: Option<&str>) -> Option<String> {
    let raw = raw_path?.trim();
    if raw.is_empty() {
        return None;
    }
    let expanded = expand_env_vars(raw);
    let p = Path::new(&expanded);
    if p.is_absolute() || expanded.starts_with("\\\\") {
        Some(expanded)
    } else if let Some(root) = expanded_root {
        let root_trim = root.trim();
        if root_trim.is_empty() {
            Some(expanded)
        } else {
            Some(Path::new(root_trim).join(p).display().to_string())
        }
    } else {
        Some(expanded)
    }
}

/// Normalize category aliases across Revit (`OST_*`), Russian Revit UI, BIMCraft, and IFC.
pub fn normalize_category(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_lowercase();
    match lower.as_str() {
        "door" | "doors" | "двери" | "ost_doors" | "ifcdoor" => "OST_Doors".to_string(),
        "window" | "windows" | "окна" | "ost_windows" | "ifcwindow" => "OST_Windows".to_string(),
        "furniture" | "мебель" | "ost_furniture" | "ifcfurniture" | "ifcfurnishingelement" => {
            "OST_Furniture".to_string()
        }
        "furniture_system" | "furniture systems" | "мебель (системы)" | "ost_furnituresystems" => {
            "OST_FurnitureSystems".to_string()
        }
        "casework" | "шкафы" | "ost_casework" => "OST_Casework".to_string(),
        "plumbing"
        | "plumbing_fixtures"
        | "plumbing fixtures"
        | "сантехнические приборы"
        | "сантехника"
        | "ost_plumbingfixtures"
        | "ifcsanitaryterminal" => "OST_PlumbingFixtures".to_string(),
        "lighting"
        | "lighting_fixtures"
        | "lighting fixtures"
        | "осветительные приборы"
        | "освещение"
        | "ost_lightingfixtures"
        | "ifclightfixture" => "OST_LightingFixtures".to_string(),
        "outlet"
        | "electrical"
        | "electrical_fixtures"
        | "electrical fixtures"
        | "электрические приборы"
        | "ost_electricalfixtures"
        | "ifcoutlet" => "OST_ElectricalFixtures".to_string(),
        "electrical_equipment"
        | "electrical equipment"
        | "электрооборудование"
        | "ost_electricalequipment" => "OST_ElectricalEquipment".to_string(),
        "equipment"
        | "mechanical"
        | "mechanical_equipment"
        | "mechanical equipment"
        | "оборудование"
        | "ost_mechanicalequipment" => "OST_MechanicalEquipment".to_string(),
        "specialty"
        | "specialty_equipment"
        | "specialty equipment"
        | "специальное оборудование"
        | "ost_specialityequipment" => "OST_SpecialityEquipment".to_string(),
        "column" | "columns" | "колонны" | "ost_columns" => "OST_Columns".to_string(),
        "structural_column"
        | "structural_columns"
        | "structural columns"
        | "несущие колонны"
        | "ost_structuralcolumns"
        | "ifccolumn" => "OST_StructuralColumns".to_string(),
        "beam"
        | "framing"
        | "structural_framing"
        | "structural framing"
        | "каркас несущий"
        | "ost_structuralframing"
        | "ifcbeam" => "OST_StructuralFraming".to_string(),
        "curtain_panel"
        | "curtain panels"
        | "панели витража"
        | "ost_curtainwallpanels"
        | "ifcplate" => "OST_CurtainWallPanels".to_string(),
        "generic"
        | "generic_model"
        | "generic models"
        | "обобщенные модели"
        | "обобщённые модели"
        | "component"
        | "ost_genericmodel"
        | "ifcbuildingelementproxy" => "OST_GenericModel".to_string(),
        _ => trimmed.to_string(),
    }
}

/// Case-insensitive Unicode wildcard glob matcher supporting `*` and `?`.
pub fn wildcard_match_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn collect_fdef_sample_params(fdef: &Value) -> HashMap<String, Value> {
    let mut out: HashMap<String, Value> = HashMap::new();
    if let Some(params) = fdef.get("parameters").and_then(Value::as_array) {
        for p in params {
            if let Some(name) = p.get("name").and_then(Value::as_str) {
                if let Some(def) = p.get("default") {
                    if !def.is_null() {
                        out.insert(name.to_string(), def.clone());
                    }
                }
            }
        }
    }
    if let Some(types) = fdef.get("types").and_then(Value::as_array) {
        if let Some(first) = types.first() {
            if let Some(vals) = first.get("values").and_then(Value::as_object) {
                for (k, v) in vals {
                    if !v.is_null() {
                        out.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
    out
}

fn find_param_value_ci<'a>(params: &'a HashMap<String, Value>, key: &str) -> Option<&'a Value> {
    if let Some(v) = params.get(key) {
        return Some(v);
    }
    let key_l = key.to_lowercase();
    params
        .iter()
        .find(|(k, _)| k.to_lowercase() == key_l)
        .map(|(_, v)| v)
}

fn extract_fdef_meta_str<'a>(fdef: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for &k in keys {
        if let Some(s) = fdef.get(k).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s.trim());
            }
        }
        if let Some(s) = fdef
            .get("source_meta")
            .and_then(|m| m.get(k))
            .and_then(Value::as_str)
        {
            if !s.trim().is_empty() {
                return Some(s.trim());
            }
        }
    }
    None
}

fn unwrap_param_inner(val: &Value) -> &Value {
    if let Some(obj) = val.as_object() {
        if let Some(inner) = obj.get("value") {
            return inner;
        }
    }
    val
}

fn unwrap_param_f64(val: &Value) -> Option<f64> {
    if let Some(obj) = val.as_object() {
        let inner = obj.get("value")?.as_f64()?;
        let unit = obj.get("unit").and_then(Value::as_str).unwrap_or("");
        return Some(match unit {
            "m" => inner * 1000.0,
            "cm" => inner * 10.0,
            _ => inner,
        });
    }
    val.as_f64()
}

fn unwrap_param_str(val: &Value) -> Option<&str> {
    unwrap_param_inner(val).as_str()
}

fn matcher_matches_fdef(m: &RuleMatcher, fdef: &Value, name: &str, norm_cat: &str) -> bool {
    if let Some(req_cat) = &m.category {
        let req_norm = normalize_category(req_cat);
        if !req_norm.eq_ignore_ascii_case(norm_cat) {
            return false;
        }
    }
    if !m.categories.is_empty() {
        let any_match = m
            .categories
            .iter()
            .any(|c| normalize_category(c).eq_ignore_ascii_case(norm_cat));
        if !any_match {
            return false;
        }
    }
    if let Some(exact_name) = &m.name {
        if exact_name.trim().to_lowercase() != name.to_lowercase() {
            return false;
        }
    }
    if let Some(glob) = &m.name_glob {
        if !wildcard_match_ci(glob, name) {
            return false;
        }
    }
    if let Some(sub) = &m.name_contains {
        if !name.to_lowercase().contains(&sub.to_lowercase()) {
            return false;
        }
    }
    if let Some(req_hosting) = &m.hosting {
        let actual_hosting = fdef
            .get("hosting")
            .and_then(Value::as_str)
            .unwrap_or("level");
        if !actual_hosting.eq_ignore_ascii_case(req_hosting.trim()) {
            return false;
        }
    }
    if let Some(req_ifc) = &m.ifc_class {
        let actual_ifc = extract_fdef_meta_str(fdef, &["ifc_class", "ifc_type"]).unwrap_or("");
        if actual_ifc.is_empty() || !wildcard_match_ci(req_ifc, actual_ifc) {
            return false;
        }
    }
    if let Some(req_mssk) = &m.mssk {
        let actual_mssk = extract_fdef_meta_str(fdef, &["mssk", "МССК", "MSSK"]).unwrap_or("");
        if actual_mssk.is_empty() || !wildcard_match_ci(req_mssk, actual_mssk) {
            return false;
        }
    }
    if !m.params.is_empty() {
        let sample = collect_fdef_sample_params(fdef);
        for (p_name, range) in &m.params {
            let Some(val) = find_param_value_ci(&sample, p_name) else {
                return false;
            };
            if let Some(min_v) = range.min {
                let Some(num) = unwrap_param_f64(val) else {
                    return false;
                };
                if num < min_v - 1e-6 {
                    return false;
                }
            }
            if let Some(max_v) = range.max {
                let Some(num) = unwrap_param_f64(val) else {
                    return false;
                };
                if num > max_v + 1e-6 {
                    return false;
                }
            }
            if let Some(eq_v) = &range.eq {
                let inner_val = unwrap_param_inner(val);
                let matched = match (eq_v, inner_val) {
                    (Value::Number(a), Value::Number(_)) => {
                        match (a.as_f64(), unwrap_param_f64(val)) {
                            (Some(fa), Some(fb)) => (fa - fb).abs() <= 1e-6,
                            _ => false,
                        }
                    }
                    (Value::Bool(a), Value::Bool(b)) => a == b,
                    (Value::String(a), Value::String(b)) => wildcard_match_ci(a, b),
                    _ => eq_v == inner_val,
                };
                if !matched {
                    return false;
                }
            }
        }
    }
    true
}

/// Load a single YAML or JSON `family-map` file without `extends:` expansion.
pub fn load_family_map_file(path: &Path) -> Result<FamilyMapFile, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "MAP_READ_FAILED",
            format!("Failed reading family map '{}': {}", path.display(), e),
        )
        .with_hint("Pass a valid family-map.v1.yaml or .json file to --map.")
        .with_context(json!({ "path": path.display().to_string() }))
    })?;
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Ok(FamilyMapFile::default());
    }
    if trimmed.starts_with('{') {
        serde_json::from_str::<FamilyMapFile>(trimmed).map_err(|e| {
            CliError::validation(
                "INVALID_FAMILY_MAP",
                format!("Invalid JSON family map '{}': {}", path.display(), e),
                "Check syntax against schema/family-map.v1.json.",
                Some(json!({ "path": path.display().to_string() })),
            )
        })
    } else {
        serde_yaml_ng::from_str::<FamilyMapFile>(trimmed).map_err(|e| {
            CliError::validation(
                "INVALID_FAMILY_MAP",
                format!("Invalid YAML family map '{}': {}", path.display(), e),
                "Check syntax against schema/family-map.v1.json.",
                Some(json!({ "path": path.display().to_string() })),
            )
        })
    }
}

fn load_into_resolved(
    path: &Path,
    out: &mut ResolvedFamilyMap,
    layer_counter: &mut usize,
    visited: &mut HashSet<PathBuf>,
) -> Result<(), CliError> {
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canon.clone()) {
        return Ok(());
    }

    let file = load_family_map_file(path)?;
    let parent_dir = path.parent().unwrap_or_else(|| Path::new("."));

    // Load `extends:` parents FIRST so child gets a strictly higher `layer_rank`.
    for ext in &file.extends {
        let expanded = expand_env_vars(ext.trim());
        if expanded.is_empty() {
            continue;
        }
        let ext_path = if Path::new(&expanded).is_absolute() || expanded.starts_with("\\\\") {
            PathBuf::from(expanded)
        } else {
            parent_dir.join(expanded)
        };
        load_into_resolved(&ext_path, out, layer_counter, visited)?;
    }

    let rank = *layer_counter;
    *layer_counter += 1;
    out.merge_file(&file, &path.display().to_string(), rank);
    Ok(())
}

/// Discover project-level `.bimmux/family-map.yaml` walking up to 4 directories.
pub fn discover_project_family_map(start_dir: Option<&Path>) -> Option<PathBuf> {
    let base = match start_dir {
        Some(p) if p.is_file() => p.parent()?.to_path_buf(),
        Some(p) if p.is_dir() => p.to_path_buf(),
        _ => env::current_dir().ok()?,
    };
    let mut cur = base.as_path();
    for _ in 0..5 {
        for candidate in [
            ".bimmux/family-map.yaml",
            ".bimmux/family_map.yaml",
            ".bimmux/family-map.yml",
        ] {
            let p = cur.join(candidate);
            if p.is_file() {
                return Some(p);
            }
        }
        if cur.join(".git").exists() {
            break;
        }
        cur = cur.parent()?;
    }
    None
}

/// Discover department-level family map via `%BIMMUX_FAMILY_MAP%` or `%LOCALAPPDATA%\bimmux\presets\default.family-map.yaml`.
pub fn discover_department_family_maps() -> Vec<PathBuf> {
    let mut paths_out = Vec::new();
    if let Ok(env_val) = env::var("BIMMUX_FAMILY_MAP") {
        for piece in env_val.split(';') {
            let expanded = expand_env_vars(piece.trim());
            if expanded.is_empty() {
                continue;
            }
            let p = PathBuf::from(&expanded);
            if p.is_file() {
                paths_out.push(p);
            }
        }
        if !paths_out.is_empty() {
            return paths_out;
        }
    }
    let default_preset = bimmux_data_dir()
        .join("presets")
        .join("default.family-map.yaml");
    if default_preset.is_file() {
        paths_out.push(default_preset);
    }
    paths_out
}

/// Resolve the full 3-layer cascade:
///   1. Department (`%BIMMUX_FAMILY_MAP%` or `%LOCALAPPDATA%\bimmux\presets\default.family-map.yaml`)
///   2. Project (`.bimmux/family-map.yaml`)
///   3. Explicit CLI `--map` files in order
pub fn resolve_family_map_cascade(
    explicit_maps: &[PathBuf],
    project_hint: Option<&Path>,
    disable_auto: bool,
) -> Result<ResolvedFamilyMap, CliError> {
    let mut resolved = ResolvedFamilyMap::default();
    let mut layer_counter = 0usize;
    let mut visited: HashSet<PathBuf> = HashSet::new();

    if !disable_auto {
        for dept_map in discover_department_family_maps() {
            load_into_resolved(&dept_map, &mut resolved, &mut layer_counter, &mut visited)?;
        }
        if let Some(proj_map) = discover_project_family_map(project_hint) {
            load_into_resolved(&proj_map, &mut resolved, &mut layer_counter, &mut visited)?;
        }
    }

    for cli_map in explicit_maps {
        load_into_resolved(cli_map, &mut resolved, &mut layer_counter, &mut visited)?;
    }

    resolved.sort_rules();
    Ok(resolved)
}

// ---------------------------------------------------------------------------
// Arithmetic expression evaluator for `computed_params`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum ExprTok {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
}

fn tokenize_expr(expr: &str) -> Result<Vec<ExprTok>, String> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '+' => {
                tokens.push(ExprTok::Plus);
                i += 1;
            }
            '-' => {
                tokens.push(ExprTok::Minus);
                i += 1;
            }
            '*' => {
                tokens.push(ExprTok::Star);
                i += 1;
            }
            '/' => {
                tokens.push(ExprTok::Slash);
                i += 1;
            }
            '(' => {
                tokens.push(ExprTok::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(ExprTok::RParen);
                i += 1;
            }
            _ => {
                // Consume until next operator or paren; allows multi-word/Cyrillic param names like `Frame Width`.
                let start = i;
                while i < chars.len() && !matches!(chars[i], '+' | '-' | '*' | '/' | '(' | ')') {
                    i += 1;
                }
                let raw_span: String = chars[start..i].iter().collect();
                let trimmed = raw_span.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(n) = trimmed.parse::<f64>() {
                    if n.is_finite() {
                        tokens.push(ExprTok::Num(n));
                    } else {
                        return Err(format!("non-finite literal '{}'", trimmed));
                    }
                } else {
                    tokens.push(ExprTok::Ident(trimmed.to_string()));
                }
            }
        }
    }
    Ok(tokens)
}

struct ExprParser<'a> {
    tokens: &'a [ExprTok],
    pos: usize,
    vars: &'a HashMap<String, f64>,
}

impl<'a> ExprParser<'a> {
    fn peek(&self) -> Option<&ExprTok> {
        self.tokens.get(self.pos)
    }

    fn parse_expr(&mut self) -> Result<f64, String> {
        let mut left = self.parse_term()?;
        while let Some(tok) = self.peek() {
            match tok {
                ExprTok::Plus => {
                    self.pos += 1;
                    left += self.parse_term()?;
                }
                ExprTok::Minus => {
                    self.pos += 1;
                    left -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_term(&mut self) -> Result<f64, String> {
        let mut left = self.parse_unary()?;
        while let Some(tok) = self.peek() {
            match tok {
                ExprTok::Star => {
                    self.pos += 1;
                    left *= self.parse_unary()?;
                }
                ExprTok::Slash => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    if rhs.abs() < 1e-12 {
                        return Err("division by zero".to_string());
                    }
                    left /= rhs;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(ExprTok::Plus) => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(ExprTok::Minus) => {
                self.pos += 1;
                Ok(-self.parse_unary()?)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<f64, String> {
        match self.peek().cloned() {
            Some(ExprTok::Num(n)) => {
                self.pos += 1;
                Ok(n)
            }
            Some(ExprTok::Ident(name)) => {
                self.pos += 1;
                if let Some(&v) = self.vars.get(&name) {
                    return Ok(v);
                }
                let lower = name.to_lowercase();
                if let Some((_, &v)) = self.vars.iter().find(|(k, _)| k.to_lowercase() == lower) {
                    return Ok(v);
                }
                Err(format!("unknown parameter '{}'", name))
            }
            Some(ExprTok::LParen) => {
                self.pos += 1;
                let v = self.parse_expr()?;
                match self.peek() {
                    Some(ExprTok::RParen) => {
                        self.pos += 1;
                        Ok(v)
                    }
                    _ => Err("missing closing ')'".to_string()),
                }
            }
            other => Err(format!("unexpected token {:?}", other)),
        }
    }
}

/// Evaluate a simple arithmetic formula (`+ - * / ()`) against numeric parameter values.
pub fn eval_computed_expr(expr: &str, vars: &HashMap<String, f64>) -> Option<f64> {
    let tokens = tokenize_expr(expr).ok()?;
    if tokens.is_empty() {
        return None;
    }
    let mut parser = ExprParser {
        tokens: &tokens,
        pos: 0,
        vars,
    };
    let val = parser.parse_expr().ok()?;
    if parser.pos != tokens.len() || !val.is_finite() {
        return None;
    }
    // Round to 4 decimals to match canonical IR precision
    Some((val * 10_000.0).round() / 10_000.0)
}

fn format_param_token_value(val: &Value) -> String {
    if let Some(f) = unwrap_param_f64(val) {
        if (f - f.round()).abs() < 1e-6 {
            return format!("{}", f.round() as i64);
        }
        let s = format!("{:.2}", f);
        return s.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    match unwrap_param_inner(val) {
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        _ => String::new(),
    }
}

/// Substitute `{ParamName}`, `{FamilyName}`, and `{TypeName}` tokens in `type_name_template`.
pub fn format_type_name_template(
    template: &str,
    family_name: &str,
    orig_type_name: &str,
    merged_values: &HashMap<String, Value>,
) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            if let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == '}') {
                let token: String = chars[i + 1..i + 1 + end_rel].iter().collect();
                let key = token.trim();
                let replacement = if key.eq_ignore_ascii_case("FamilyName") {
                    Some(family_name.to_string())
                } else if key.eq_ignore_ascii_case("TypeName") {
                    Some(orig_type_name.to_string())
                } else {
                    find_param_value_ci(merged_values, key).map(format_param_token_value)
                };
                if let Some(rep) = replacement {
                    out.push_str(&rep);
                    i += end_rel + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Apply a resolved family map cascade onto any Scene/BIM IR v0.3 document's `family_definitions[]`.
pub fn apply_family_map_to_ir(ir: &mut Value, map: &ResolvedFamilyMap) -> MapApplyReport {
    let mut report = MapApplyReport {
        sources: map.sources.clone(),
        ..Default::default()
    };
    if map.is_empty() {
        if let Some(arr) = ir.get("family_definitions").and_then(Value::as_array) {
            report.total_families = arr.len();
            report.unmatched_families = arr.len();
        }
        return report;
    }

    let Some(fdefs) = ir.get_mut("family_definitions").and_then(Value::as_array_mut) else {
        return report;
    };
    report.total_families = fdefs.len();

    for fdef in fdefs.iter_mut() {
        let Some(rule) = map.match_family_def(fdef).cloned() else {
            report.unmatched_families += 1;
            continue;
        };
        report.matched_families += 1;

        let fam_name = fdef
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        // Build defaults map from `parameters[].default`
        let mut defaults: HashMap<String, Value> = HashMap::new();
        if let Some(params) = fdef.get("parameters").and_then(Value::as_array) {
            for p in params {
                if let Some(pname) = p.get("name").and_then(Value::as_str) {
                    if let Some(dval) = p.get("default") {
                        if !dval.is_null() {
                            defaults.insert(pname.to_string(), dval.clone());
                        }
                    }
                }
            }
        }

        // 1. Update `resolve` object
        let effective_policy: Vec<String> = if !rule.policy.is_empty() {
            rule.policy.clone()
        } else if !map.default_policy.is_empty() {
            map.default_policy.clone()
        } else {
            vec![
                "library".to_string(),
                "parametric".to_string(),
                "baked".to_string(),
            ]
        };

        let mut effective_param_map = rule.param_map.clone();
        // Prevent a raw param_map entry from clobbering a computed_params target parameter
        if !rule.computed_params.is_empty() {
            let computed_targets: HashSet<String> = rule
                .computed_params
                .keys()
                .map(|k| k.to_lowercase())
                .collect();
            effective_param_map.retain(|_, v| !computed_targets.contains(&v.to_lowercase()));
        }

        let mut resolve_obj = Map::new();
        resolve_obj.insert("policy".to_string(), json!(effective_policy));
        resolve_obj.insert("map_id".to_string(), json!(rule.id));
        resolve_obj.insert("map_source".to_string(), json!(rule.source_file));
        if let Some(tf) = &rule.target_family {
            resolve_obj.insert("target_family".to_string(), json!(tf));
        }
        if let Some(tt) = &rule.target_type {
            resolve_obj.insert("target_type".to_string(), json!(tt));
        }
        if let Some(lp) = &rule.resolved_library_path {
            resolve_obj.insert("library_path".to_string(), json!(lp));
        }
        if let Some(tp) = &rule.type_policy {
            resolve_obj.insert("type_policy".to_string(), json!(tp));
        }
        if let Some(tpl) = &rule.type_name_template {
            resolve_obj.insert("type_name_template".to_string(), json!(tpl));
        }
        if !effective_param_map.is_empty() {
            resolve_obj.insert("param_map".to_string(), json!(effective_param_map));
        }
        if let Some(obj) = fdef.as_object_mut() {
            obj.insert("resolve".to_string(), Value::Object(resolve_obj));
        }

        // 2. Apply computed_params, value_map, and type_name_template per type
        if let Some(types) = fdef.get_mut("types").and_then(Value::as_array_mut) {
            for tdef in types.iter_mut() {
                let orig_type_name = tdef
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();

                // Merge defaults + type.values for formula & template evaluation
                let mut merged_vals = defaults.clone();
                if let Some(vals) = tdef.get("values").and_then(Value::as_object) {
                    for (k, v) in vals {
                        merged_vals.insert(k.clone(), v.clone());
                    }
                }

                // Ensure `values` object exists if we're going to mutate it
                let needs_values = !rule.computed_params.is_empty() || !rule.value_map.is_empty();
                if needs_values && tdef.get("values").and_then(Value::as_object).is_none() {
                    if let Some(tobj) = tdef.as_object_mut() {
                        tobj.insert("values".to_string(), Value::Object(Map::new()));
                    }
                }

                // 2a. computed_params
                if !rule.computed_params.is_empty() {
                    let mut num_vars: HashMap<String, f64> = HashMap::new();
                    let mut has_wrapped_units = false;
                    for (k, v) in &merged_vals {
                        if v.as_object().and_then(|o| o.get("unit")).is_some() {
                            has_wrapped_units = true;
                        }
                        if let Some(f) = unwrap_param_f64(v) {
                            num_vars.insert(k.clone(), f);
                        }
                    }
                    let mut computed_out: Vec<(String, Value)> = Vec::new();
                    for (target_param, expr) in &rule.computed_params {
                        if let Some(val) = eval_computed_expr(expr, &num_vars) {
                            let scalar = if (val - val.round()).abs() < 1e-6 && val.abs() < 1e14 {
                                json!(val.round() as i64)
                            } else {
                                json!(val)
                            };
                            let jv = if has_wrapped_units {
                                json!({ "value": scalar, "unit": "mm" })
                            } else {
                                scalar
                            };
                            num_vars.insert(target_param.clone(), val);
                            merged_vals.insert(target_param.clone(), jv.clone());
                            computed_out.push((target_param.clone(), jv));
                        }
                    }
                    if let Some(vals_obj) = tdef.get_mut("values").and_then(Value::as_object_mut) {
                        for (k, v) in computed_out {
                            vals_obj.insert(k, v);
                            report.computed_values_written += 1;
                        }
                    }
                }

                // 2b. value_map
                if !rule.value_map.is_empty() {
                    if let Some(vals_obj) = tdef.get_mut("values").and_then(Value::as_object_mut) {
                        for (param_name, table) in &rule.value_map {
                            // Find matching key in values or defaults
                            let existing_key = vals_obj
                                .keys()
                                .find(|k| k.eq_ignore_ascii_case(param_name))
                                .cloned();
                            let current_str = existing_key
                                .as_ref()
                                .and_then(|k| vals_obj.get(k))
                                .and_then(unwrap_param_str)
                                .map(str::to_string)
                                .or_else(|| {
                                    find_param_value_ci(&defaults, param_name)
                                        .and_then(unwrap_param_str)
                                        .map(str::to_string)
                                });
                            if let Some(cur) = current_str {
                                // Exact match first, then wildcard match
                                let mapped = table
                                    .iter()
                                    .find(|(pat, _)| pat.eq_ignore_ascii_case(&cur))
                                    .or_else(|| {
                                        table.iter().find(|(pat, _)| wildcard_match_ci(pat, &cur))
                                    })
                                    .map(|(_, rep)| rep.clone());
                                if let Some(new_val) = mapped {
                                    let insert_key =
                                        existing_key.unwrap_or_else(|| param_name.clone());
                                    vals_obj.insert(insert_key.clone(), Value::String(new_val.clone()));
                                    merged_vals.insert(insert_key, Value::String(new_val));
                                    report.values_translated += 1;
                                }
                            }
                        }
                    }
                }

                // 2c. type_name_template (preserves `type.key` so `elements[].type_ref` stays intact!)
                if let Some(tpl) = &rule.type_name_template {
                    let rendered = format_type_name_template(
                        tpl,
                        &fam_name,
                        &orig_type_name,
                        &merged_vals,
                    );
                    if !rendered.trim().is_empty() && rendered != orig_type_name {
                        if let Some(tobj) = tdef.as_object_mut() {
                            tobj.insert("name".to_string(), Value::String(rendered));
                            report.types_renamed += 1;
                        }
                    }
                }
            }
        }
    }

    report
}

// ---------------------------------------------------------------------------
// `bimmux map` CLI subcommands (`init`, `check`, `apply`)
// ---------------------------------------------------------------------------

pub fn run_map(cli: &Cli, args: &MapArgs, json_mode: bool) -> Result<u8, CliError> {
    match &args.action {
        MapAction::Init {
            out,
            catalog,
            dir,
            csv,
            name,
            revit_ver,
            library_root,
        } => run_map_init(
            cli,
            out,
            catalog.as_deref(),
            dir.as_deref(),
            csv.as_deref(),
            name.as_deref(),
            revit_ver,
            library_root.as_deref(),
            json_mode,
        ),
        MapAction::Check {
            input,
            maps,
            no_auto_map,
            catalog,
            live,
            strict,
        } => run_map_check(
            cli,
            input,
            maps,
            *no_auto_map,
            catalog.as_deref(),
            *live,
            *strict,
            json_mode,
        ),
        MapAction::Apply {
            input,
            maps,
            no_auto_map,
            out,
        } => run_map_apply(input.as_deref(), maps, *no_auto_map, out.as_deref(), json_mode),
    }
}

fn suggest_param_map_from_param_names(param_names: &[String]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let find_best = |candidates: &[&str]| -> Option<String> {
        for cand in candidates {
            if let Some(found) = param_names
                .iter()
                .find(|p| p.eq_ignore_ascii_case(cand))
            {
                return Some(found.clone());
            }
        }
        for cand in candidates {
            if let Some(found) = param_names
                .iter()
                .find(|p| p.to_lowercase().contains(&cand.to_lowercase()))
            {
                return Some(found.clone());
            }
        }
        None
    };

    if let Some(w) = find_best(&[
        "ADSK_Размер_Ширина",
        "Ширина",
        "Width",
        "Rough Width",
        "Примерная ширина",
        "b",
    ]) {
        if w != "Width" {
            map.insert("Width".to_string(), w);
        }
    }
    if let Some(h) = find_best(&[
        "ADSK_Размер_Высота",
        "Высота",
        "Height",
        "Rough Height",
        "Примерная высота",
        "h",
    ]) {
        if h != "Height" {
            map.insert("Height".to_string(), h);
        }
    }
    if let Some(d) = find_best(&["ADSK_Размер_Глубина", "Глубина", "Depth"]) {
        if d != "Depth" {
            map.insert("Depth".to_string(), d);
        }
    }
    if let Some(s) = find_best(&[
        "Высота нижнего бруса",
        "Высота подоконника",
        "Sill Height",
        "Default Sill Height",
    ]) {
        if s != "Sill Height" {
            map.insert("Sill Height".to_string(), s);
        }
    }
    map
}

fn slugify_rule_id(cat: &str, name: &str) -> String {
    let raw = format!("{}_{}", cat.trim_start_matches("OST_"), name);
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    out.trim_matches('_').to_string()
}

fn infer_category_from_path(path: &Path) -> String {
    let full = path.to_string_lossy().to_lowercase();
    if full.contains("door") || full.contains("двер") || full.contains("_дг") || full.contains("_дн") {
        "OST_Doors".to_string()
    } else if full.contains("window") || full.contains("окн") || full.contains("_ок") {
        "OST_Windows".to_string()
    } else if full.contains("furniture") || full.contains("мебел") || full.contains("chair") || full.contains("table") || full.contains("bed") || full.contains("sofa") {
        "OST_Furniture".to_string()
    } else if full.contains("casework") || full.contains("cabinet") || full.contains("шкаф") {
        "OST_Casework".to_string()
    } else if full.contains("plumb") || full.contains("сантех") || full.contains("sink") || full.contains("toilet") || full.contains("bath") {
        "OST_PlumbingFixtures".to_string()
    } else if full.contains("light") || full.contains("освещ") || full.contains("lamp") {
        "OST_LightingFixtures".to_string()
    } else if full.contains("electr") || full.contains("электр") || full.contains("outlet") || full.contains("розет") {
        "OST_ElectricalFixtures".to_string()
    } else if full.contains("mech") || full.contains("equip") || full.contains("оборуд") || full.contains("hvac") {
        "OST_MechanicalEquipment".to_string()
    } else if full.contains("column") || full.contains("колон") {
        "OST_Columns".to_string()
    } else {
        "OST_GenericModel".to_string()
    }
}

fn walk_library_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), CliError> {
    let entries = fs::read_dir(dir).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "DIR_READ_FAILED",
            format!("Failed scanning library folder '{}': {}", dir.display(), e),
        )
    })?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let _ = walk_library_files(&p, out);
        } else if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
            let ext_l = ext.to_ascii_lowercase();
            if ext_l == "rfa" || ext_l == "gsm" {
                out.push(p);
            }
        }
    }
    Ok(())
}

/// Build a v1.0 `FamilyMapFile` from a Revit catalog JSON (`bimmux pull --catalog` or live RPC).
pub fn build_map_from_catalog_value(
    catalog: &Value,
    profile_name: Option<&str>,
    revit_ver: &str,
) -> (FamilyMapFile, usize) {
    let doc_title = catalog
        .get("document")
        .and_then(Value::as_str)
        .unwrap_or("Revit Project");
    let mut map = FamilyMapFile {
        map_version: "1.0".to_string(),
        name: Some(
            profile_name
                .map(str::to_string)
                .unwrap_or_else(|| format!("Studio Map ({})", doc_title)),
        ),
        description: Some(format!(
            "Generated by `bimmux map init` from Revit catalog '{}'. Edit matchers, priorities, and param_map to fit your BIM department.",
            doc_title
        )),
        target_platform: "revit".to_string(),
        revit_version: Some(revit_ver.to_string()),
        library_root: None,
        extends: Vec::new(),
        default_policy: vec![
            "library".to_string(),
            "parametric".to_string(),
            "baked".to_string(),
        ],
        rules: Vec::new(),
        families: BTreeMap::new(),
        categories: BTreeMap::new(),
    };

    let mut seen_families: BTreeSet<(String, String)> = BTreeSet::new();

    // Prefer rich grouped `families[]` array (added in ARC-69 PipeServer.cs)
    if let Some(fams) = catalog.get("families").and_then(Value::as_array) {
        for fam in fams {
            let fam_name = fam
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if fam_name.is_empty() {
                continue;
            }
            let bic = fam
                .get("built_in_category")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| fam.get("category").and_then(Value::as_str))
                .unwrap_or("OST_GenericModel");
            let norm_cat = normalize_category(bic);
            if !seen_families.insert((norm_cat.clone(), fam_name.to_lowercase())) {
                continue;
            }

            let mut param_names: Vec<String> = Vec::new();
            for field in ["type_params", "instance_params"] {
                if let Some(arr) = fam.get(field).and_then(Value::as_array) {
                    for p in arr {
                        if let Some(n) = p.get("name").and_then(Value::as_str) {
                            param_names.push(n.to_string());
                        } else if let Some(n) = p.as_str() {
                            param_names.push(n.to_string());
                        }
                    }
                }
            }

            let first_type = fam
                .get("types")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .map(str::to_string);

            let param_map = suggest_param_map_from_param_names(&param_names);
            map.rules.push(MappingRule {
                id: Some(slugify_rule_id(&norm_cat, fam_name)),
                priority: 10,
                match_spec: RuleMatcher {
                    category: Some(norm_cat),
                    name_glob: Some(format!("*{}*", fam_name)),
                    ..Default::default()
                },
                target_family: Some(fam_name.to_string()),
                target_type: first_type,
                library_path: None,
                policy: vec![
                    "library".to_string(),
                    "parametric".to_string(),
                    "baked".to_string(),
                ],
                type_policy: Some("duplicate_missing".to_string()),
                type_name_template: None,
                param_map,
                computed_params: BTreeMap::new(),
                value_map: BTreeMap::new(),
            });
        }
    } else if let Some(syms) = catalog.get("family_symbols").and_then(Value::as_array) {
        // Fallback for older catalog JSON containing only flat `family_symbols[]`
        for sym in syms {
            let fam_name = sym
                .get("family")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if fam_name.is_empty() {
                continue;
            }
            let raw_cat = sym
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("OST_GenericModel");
            let norm_cat = normalize_category(raw_cat);
            if !seen_families.insert((norm_cat.clone(), fam_name.to_lowercase())) {
                continue;
            }
            let first_type = sym
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            map.rules.push(MappingRule {
                id: Some(slugify_rule_id(&norm_cat, fam_name)),
                priority: 10,
                match_spec: RuleMatcher {
                    category: Some(norm_cat),
                    name_glob: Some(format!("*{}*", fam_name)),
                    ..Default::default()
                },
                target_family: Some(fam_name.to_string()),
                target_type: first_type,
                library_path: None,
                policy: vec![
                    "library".to_string(),
                    "parametric".to_string(),
                    "baked".to_string(),
                ],
                type_policy: Some("duplicate_missing".to_string()),
                type_name_template: None,
                param_map: BTreeMap::new(),
                computed_params: BTreeMap::new(),
                value_map: BTreeMap::new(),
            });
        }
    }

    let count = map.rules.len();
    (map, count)
}

/// Build a v1.0 `FamilyMapFile` by scanning a local/network folder of `.rfa` / `.gsm` files.
pub fn build_map_from_library_dir(
    dir: &Path,
    profile_name: Option<&str>,
    revit_ver: &str,
    library_root_override: Option<&str>,
) -> Result<(FamilyMapFile, usize), CliError> {
    if !dir.is_dir() {
        return Err(CliError::validation(
            "LIBRARY_DIR_NOT_FOUND",
            format!("Library directory '{}' does not exist.", dir.display()),
            "Pass an existing folder containing .rfa or .gsm files to --dir.",
            None,
        ));
    }
    let mut files = Vec::new();
    walk_library_files(dir, &mut files)?;
    files.sort();

    let has_rfa = files.iter().any(|p| {
        p.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("rfa"))
    });
    let has_gsm = files.iter().any(|p| {
        p.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gsm"))
    });
    let platform = match (has_rfa, has_gsm) {
        (true, true) => "any",
        (false, true) => "archicad",
        _ => "revit",
    };

    let root_str = library_root_override
        .map(str::to_string)
        .unwrap_or_else(|| dir.display().to_string());

    let mut map = FamilyMapFile {
        map_version: "1.0".to_string(),
        name: Some(
            profile_name
                .map(str::to_string)
                .unwrap_or_else(|| {
                    format!(
                        "Library Map ({})",
                        dir.file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("library")
                    )
                }),
        ),
        description: Some(format!(
            "Generated by `bimmux map init --dir` from '{}'. Adjust name_glob, priority, and param_map for your studio.",
            dir.display()
        )),
        target_platform: platform.to_string(),
        revit_version: if platform == "archicad" {
            None
        } else {
            Some(revit_ver.to_string())
        },
        library_root: Some(root_str),
        extends: Vec::new(),
        default_policy: vec![
            "library".to_string(),
            "parametric".to_string(),
            "baked".to_string(),
        ],
        rules: Vec::new(),
        families: BTreeMap::new(),
        categories: BTreeMap::new(),
    };

    for file in &files {
        let stem = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Family")
            .trim();
        let rel = file
            .strip_prefix(dir)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        let cat = infer_category_from_path(file);

        map.rules.push(MappingRule {
            id: Some(slugify_rule_id(&cat, stem)),
            priority: 10,
            match_spec: RuleMatcher {
                category: Some(cat),
                name_glob: Some(format!("*{}*", stem)),
                ..Default::default()
            },
            target_family: Some(stem.to_string()),
            target_type: None,
            library_path: Some(rel),
            policy: vec![
                "library".to_string(),
                "parametric".to_string(),
                "baked".to_string(),
            ],
            type_policy: Some("duplicate_missing".to_string()),
            type_name_template: None,
            param_map: BTreeMap::new(),
            computed_params: BTreeMap::new(),
            value_map: BTreeMap::new(),
        });
    }

    let count = map.rules.len();
    Ok((map, count))
}

#[allow(clippy::too_many_arguments)]
fn run_map_init(
    cli: &Cli,
    out: &Path,
    catalog_path: Option<&Path>,
    dir_path: Option<&Path>,
    csv_path: Option<&Path>,
    profile_name: Option<&str>,
    revit_ver: &str,
    library_root: Option<&str>,
    json_mode: bool,
) -> Result<u8, CliError> {
    let (map, source_kind, count) = if let Some(csv) = csv_path {
        let m = build_map_v1_from_csv(csv, profile_name, revit_ver, library_root)?;
        let c = m.rules.len();
        (m, "csv", c)
    } else if let Some(dir) = dir_path {
        let (m, c) = build_map_from_library_dir(dir, profile_name, revit_ver, library_root)?;
        (m, "dir", c)
    } else if let Some(cat_file) = catalog_path {
        let raw = fs::read_to_string(cat_file).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "CATALOG_READ_FAILED",
                format!("Failed reading catalog JSON '{}': {}", cat_file.display(), e),
            )
        })?;
        let val: Value = serde_json::from_str(&raw).map_err(|e| {
            CliError::validation(
                "INVALID_CATALOG_JSON",
                format!("Invalid catalog JSON '{}': {}", cat_file.display(), e),
                "Generate catalog JSON with `bimmux pull --catalog --out catalog.json`.",
                None,
            )
        })?;
        let catalog_body = val.get("result").unwrap_or(&val);
        let (m, c) = build_map_from_catalog_value(catalog_body, profile_name, revit_ver);
        (m, "catalog_json", c)
    } else {
        // Default: introspect live Revit session via `catalog` RPC
        let target = pipe::resolve_target(cli.target.as_deref())?;
        let resp = pipe::call_pipe(
            &target.meta.pipe_name,
            "catalog",
            json!({
                "limit": 500,
                "include_families": true,
                "expected_doc": cli.doc.as_deref().unwrap_or("")
            }),
            20000,
        )
        .map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "PIPE_ERROR",
                format!("Revit daemon catalog query failed: {}", e),
            )
            .with_hint("Ensure Revit is open or pass --catalog <file.json>, --dir <folder>, or --csv <file.csv>.")
        })?;
        if resp["ok"].as_bool() != Some(true) {
            return Err(CliError::from_rpc(&resp));
        }
        let catalog_body = resp.get("result").unwrap_or(&Value::Null);
        let effective_ver = target
            .meta
            .revit_version
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(revit_ver);
        let (m, c) = build_map_from_catalog_value(catalog_body, profile_name, effective_ver);
        (m, "live_revit", c)
    };

    let header = concat!(
        "# bimmux Family Mapping Profile (v1.0)\n",
        "# Schema: schema/family-map.v1.json\n",
        "# Customize matchers (category, name_glob, params.min/max), param_map, computed_params, and type_policy.\n",
        "# Save as .bimmux/family-map.yaml for automatic project-level cascade.\n\n"
    );
    let yaml_body = serde_yaml_ng::to_string(&map).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "YAML_SERIALIZE_ERROR",
            format!("Failed serializing family-map YAML: {}", e),
        )
    })?;

    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    fs::write(out, format!("{}{}", header, yaml_body).as_bytes()).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "WRITE_FAILED",
            format!("Failed writing '{}': {}", out.display(), e),
        )
    })?;

    if json_mode {
        println!(
            "{}",
            serde_json::to_string(&json!({
                "ok": true,
                "source": source_kind,
                "out": out.display().to_string(),
                "map_version": map.map_version,
                "target_platform": map.target_platform,
                "rules_count": count,
            }))
            .unwrap()
        );
    } else {
        println!(
            "Generated {} ({} rules from {}, platform={})",
            out.display(),
            count,
            source_kind,
            map.target_platform
        );
    }
    Ok(EXIT_OK)
}

fn parse_csv_row(line: &str) -> Vec<String> {
    let mut cols = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' | ';' if !in_quotes => {
                cols.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    cols.push(cur.trim().to_string());
    cols
}

fn build_map_v1_from_csv(
    csv_path: &Path,
    profile_name: Option<&str>,
    revit_ver: &str,
    library_root: Option<&str>,
) -> Result<FamilyMapFile, CliError> {
    let raw = fs::read_to_string(csv_path).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "CSV_READ_FAILED",
            format!("Failed reading families CSV '{}': {}", csv_path.display(), e),
        )
    })?;

    let inferred_root = library_root.map(str::to_string).unwrap_or_else(|| {
        csv_path
            .parent()
            .and_then(Path::parent)
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    });

    let mut map = FamilyMapFile {
        map_version: "1.0".to_string(),
        name: Some(
            profile_name
                .map(str::to_string)
                .unwrap_or_else(|| "Studio Library Map (CSV)".to_string()),
        ),
        description: Some(format!(
            "Generated by `bimmux map init --csv` from '{}'.",
            csv_path.display()
        )),
        target_platform: "revit".to_string(),
        revit_version: Some(revit_ver.to_string()),
        library_root: if inferred_root.is_empty() {
            None
        } else {
            Some(inferred_root)
        },
        extends: Vec::new(),
        default_policy: vec![
            "library".to_string(),
            "parametric".to_string(),
            "baked".to_string(),
        ],
        rules: Vec::new(),
        families: BTreeMap::new(),
        categories: BTreeMap::new(),
    };

    let mut lines = raw.lines();
    let header_line = lines.next().unwrap_or("");
    let headers: Vec<String> = parse_csv_row(header_line)
        .into_iter()
        .map(|h| h.trim().trim_start_matches('\u{feff}').to_ascii_lowercase())
        .collect();
    let idx_of = |n: &str| headers.iter().position(|h| h == n);
    let i_id = idx_of("id");
    let i_path = idx_of("path");
    let i_title = idx_of("title");
    let i_cat = idx_of("category");
    let i_ver = idx_of("revit_ver");

    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let cols = parse_csv_row(line);
        let ver = i_ver.and_then(|i| cols.get(i)).map(String::as_str).unwrap_or("");
        if !ver.is_empty() && ver.trim() != revit_ver.trim() {
            continue;
        }
        let rfa_path = i_path
            .and_then(|i| cols.get(i))
            .map(String::as_str)
            .unwrap_or("")
            .trim();
        let title = i_title
            .and_then(|i| cols.get(i))
            .map(String::as_str)
            .unwrap_or("")
            .trim();
        let cat = i_cat
            .and_then(|i| cols.get(i))
            .map(String::as_str)
            .unwrap_or("")
            .trim();
        let id = i_id
            .and_then(|i| cols.get(i))
            .map(String::as_str)
            .unwrap_or("")
            .trim();
        if rfa_path.is_empty() || title.is_empty() {
            continue;
        }

        let norm_cat = if cat.is_empty() {
            infer_category_from_path(Path::new(rfa_path))
        } else {
            normalize_category(cat)
        };
        let rule_id = if id.is_empty() {
            slugify_rule_id(&norm_cat, title)
        } else {
            id.to_string()
        };

        map.rules.push(MappingRule {
            id: Some(rule_id),
            priority: 10,
            match_spec: RuleMatcher {
                category: Some(norm_cat),
                name_glob: Some(format!("*{}*", title)),
                ..Default::default()
            },
            target_family: Some(title.to_string()),
            target_type: None,
            library_path: Some(rfa_path.to_string()),
            policy: vec![
                "library".to_string(),
                "parametric".to_string(),
                "baked".to_string(),
            ],
            type_policy: Some("duplicate_missing".to_string()),
            type_name_template: None,
            param_map: BTreeMap::new(),
            computed_params: BTreeMap::new(),
            value_map: BTreeMap::new(),
        });
    }

    Ok(map)
}

fn is_bimcraft_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| {
            e.eq_ignore_ascii_case("bimc") || e.eq_ignore_ascii_case("bimcraft")
        })
}

fn load_ir_or_bimc(input: Option<&Path>) -> Result<(Value, Option<PathBuf>), CliError> {
    if let Some(p) = input {
        if p.as_os_str() != "-" && is_bimcraft_path(p) {
            let mut ir = bimcraft::convert_bimc_file(p, None, "internal", None, false)?;
            validate_and_enrich_ir(&mut ir)?;
            return Ok((ir, p.parent().map(Path::to_path_buf)));
        }
    }
    let loaded = load_ir(input)?;
    let hint = if loaded.base_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&loaded.base_dir))
    };
    Ok((loaded.doc, hint))
}

#[derive(Debug, Default)]
struct CatalogIndex {
    /// lower(family_name) -> (original_name, types_lower, all_params_lower)
    families: HashMap<String, (String, HashSet<String>, HashSet<String>)>,
}

impl CatalogIndex {
    fn from_value(catalog: &Value) -> Self {
        let mut idx = CatalogIndex::default();
        if let Some(fams) = catalog.get("families").and_then(Value::as_array) {
            for f in fams {
                let name = f.get("name").and_then(Value::as_str).unwrap_or("").trim();
                if name.is_empty() {
                    continue;
                }
                let mut types = HashSet::new();
                if let Some(ts) = f.get("types").and_then(Value::as_array) {
                    for t in ts {
                        if let Some(s) = t.as_str() {
                            types.insert(s.trim().to_lowercase());
                        }
                    }
                }
                let mut params = HashSet::new();
                for field in ["type_params", "instance_params"] {
                    if let Some(ps) = f.get(field).and_then(Value::as_array) {
                        for p in ps {
                            if let Some(n) = p.get("name").and_then(Value::as_str) {
                                params.insert(n.trim().to_lowercase());
                            }
                            if let Some(g) = p.get("guid").and_then(Value::as_str) {
                                let gl = g.trim().to_lowercase();
                                if !gl.is_empty() {
                                    params.insert(gl.clone());
                                    params.insert(format!("guid:{}", gl));
                                }
                            }
                        }
                    }
                }
                idx.families
                    .insert(name.to_lowercase(), (name.to_string(), types, params));
            }
        }
        if let Some(syms) = catalog.get("family_symbols").and_then(Value::as_array) {
            for sym in syms {
                let fname = sym
                    .get("family")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if fname.is_empty() {
                    continue;
                }
                let entry = idx
                    .families
                    .entry(fname.to_lowercase())
                    .or_insert_with(|| (fname.to_string(), HashSet::new(), HashSet::new()));
                if let Some(tname) = sym.get("name").and_then(Value::as_str) {
                    entry.1.insert(tname.trim().to_lowercase());
                }
            }
        }
        idx
    }
}

#[allow(clippy::too_many_arguments)]
fn run_map_check(
    cli: &Cli,
    input: &Path,
    maps: &[PathBuf],
    no_auto_map: bool,
    catalog_path: Option<&Path>,
    live: bool,
    strict: bool,
    json_mode: bool,
) -> Result<u8, CliError> {
    let (mut ir, hint_dir) = load_ir_or_bimc(Some(input))?;
    let resolved = resolve_family_map_cascade(maps, hint_dir.as_deref(), no_auto_map)?;
    let apply_report = apply_family_map_to_ir(&mut ir, &resolved);

    // Optional catalog lookup (offline JSON or live Revit RPC)
    let catalog_idx: Option<CatalogIndex> = if let Some(cat_p) = catalog_path {
        let raw = fs::read_to_string(cat_p).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "CATALOG_READ_FAILED",
                format!("Failed reading catalog '{}': {}", cat_p.display(), e),
            )
        })?;
        let val: Value = serde_json::from_str(&raw).map_err(|e| {
            CliError::validation(
                "INVALID_CATALOG_JSON",
                format!("Invalid catalog JSON '{}': {}", cat_p.display(), e),
                "Pass JSON produced by `bimmux pull --catalog`.",
                None,
            )
        })?;
        Some(CatalogIndex::from_value(val.get("result").unwrap_or(&val)))
    } else if live || cli.target.is_some() {
        let target = pipe::resolve_target(cli.target.as_deref())?;
        let resp = pipe::call_pipe(
            &target.meta.pipe_name,
            "catalog",
            json!({
                "limit": 500,
                "include_families": true,
                "expected_doc": cli.doc.as_deref().unwrap_or("")
            }),
            20000,
        )
        .map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "PIPE_ERROR",
                format!("Live catalog query failed: {}", e),
            )
        })?;
        if resp["ok"].as_bool() != Some(true) {
            return Err(CliError::from_rpc(&resp));
        }
        Some(CatalogIndex::from_value(
            resp.get("result").unwrap_or(&Value::Null),
        ))
    } else {
        None
    };

    let fdefs = ir
        .get("family_definitions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut rows: Vec<Value> = Vec::new();
    let mut issue_count = 0usize;
    let mut tier_counts: BTreeMap<String, usize> = BTreeMap::new();

    for fdef in &fdefs {
        let key = fdef.get("key").and_then(Value::as_str).unwrap_or("");
        let name = fdef.get("name").and_then(Value::as_str).unwrap_or("");
        let category = fdef.get("category").and_then(Value::as_str).unwrap_or("");
        let resolve = fdef.get("resolve");

        let map_id = resolve
            .and_then(|r| r.get("map_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let map_source = resolve
            .and_then(|r| r.get("map_source"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let target_family = resolve
            .and_then(|r| r.get("target_family"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let library_path = resolve
            .and_then(|r| r.get("library_path"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let type_policy = resolve
            .and_then(|r| r.get("type_policy"))
            .and_then(Value::as_str)
            .unwrap_or("duplicate_missing")
            .to_string();
        let policy: Vec<String> = resolve
            .and_then(|r| r.get("policy"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_else(|| {
                vec![
                    "library".to_string(),
                    "parametric".to_string(),
                    "baked".to_string(),
                ]
            });

        let has_mesh_only = fdef
            .get("provenance")
            .and_then(|p| p.get("has_mesh_only"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let has_parametric = fdef
            .get("parametric")
            .and_then(|p| p.get("forms"))
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        let has_adaptive = fdef
            .get("adaptive")
            .and_then(|a| a.get("placement_points"))
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        let has_baked = fdef
            .get("baked")
            .and_then(Value::as_object)
            .is_some_and(|m| !m.is_empty());

        let mut warnings: Vec<String> = Vec::new();
        let lookup_name = target_family.as_deref().unwrap_or(name);
        let loaded_entry = catalog_idx
            .as_ref()
            .and_then(|c| c.families.get(&lookup_name.to_lowercase()));
        let lib_file_exists = library_path
            .as_deref()
            .is_some_and(|p| Path::new(p).is_file());

        let predicted_tier = if has_mesh_only && loaded_entry.is_some() {
            "provenance_guard"
        } else if policy.iter().any(|p| p == "library") && loaded_entry.is_some() {
            "tier1_library_loaded"
        } else if policy.iter().any(|p| p == "library") && lib_file_exists {
            "tier1_library_file"
        } else if policy.iter().any(|p| p == "library")
            && library_path.is_some()
            && !lib_file_exists
        {
            warnings.push(format!(
                "library_path not found on disk: {}",
                library_path.as_deref().unwrap_or("")
            ));
            if policy.iter().any(|p| p == "parametric") && (has_parametric || has_adaptive) {
                "tier2_fallback_missing_lib"
            } else if policy.iter().any(|p| p == "baked") && has_baked {
                "tier3_fallback_missing_lib"
            } else {
                "missing_library_file"
            }
        } else if policy.iter().any(|p| p == "parametric") && has_adaptive {
            "tier2_adaptive"
        } else if policy.iter().any(|p| p == "parametric") && has_parametric {
            "tier2_parametric"
        } else if policy.iter().any(|p| p == "baked") && has_baked {
            "tier3_baked"
        } else {
            warnings.push("No library, parametric, or baked geometry path available".to_string());
            "unresolved"
        };

        // Check param_map targets and match_only types against loaded catalog family
        if let Some((_, loaded_types, loaded_params)) = loaded_entry {
            if !loaded_params.is_empty() {
                if let Some(pmap) = resolve.and_then(|r| r.get("param_map")).and_then(Value::as_object)
                {
                    for (src_p, dst_v) in pmap {
                        if let Some(dst_p) = dst_v.as_str() {
                            let dst_l = dst_p.trim().to_lowercase();
                            if !loaded_params.contains(&dst_l) {
                                warnings.push(format!(
                                    "param_map '{}' -> '{}' not found on loaded family '{}'",
                                    src_p, dst_p, lookup_name
                                ));
                            }
                        }
                    }
                }
            }
            if type_policy == "match_only" {
                if let Some(types) = fdef.get("types").and_then(Value::as_array) {
                    for t in types {
                        if let Some(tname) = t.get("name").and_then(Value::as_str) {
                            if !loaded_types.contains(&tname.trim().to_lowercase()) {
                                warnings.push(format!(
                                    "type_policy=match_only: type '{}' missing on loaded family '{}'",
                                    tname, lookup_name
                                ));
                            }
                        }
                    }
                }
            }
        }

        issue_count += warnings.len();
        *tier_counts.entry(predicted_tier.to_string()).or_insert(0) += 1;

        let type_names: Vec<String> = fdef
            .get("types")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.get("name").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        rows.push(json!({
            "key": key,
            "name": name,
            "category": category,
            "map_id": map_id,
            "map_source": map_source,
            "target_family": target_family,
            "library_path": library_path,
            "type_policy": type_policy,
            "types": type_names,
            "predicted_tier": predicted_tier,
            "warnings": warnings,
        }));
    }

    let ok = issue_count == 0;
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": ok,
                "input": input.display().to_string(),
                "sources": resolved.sources,
                "catalog_checked": catalog_idx.is_some(),
                "summary": {
                    "total_families": fdefs.len(),
                    "matched_rules": apply_report.matched_families,
                    "unmatched_rules": apply_report.unmatched_families,
                    "computed_values": apply_report.computed_values_written,
                    "values_translated": apply_report.values_translated,
                    "types_renamed": apply_report.types_renamed,
                    "issues": issue_count,
                    "tiers": tier_counts,
                },
                "families": rows,
            }))
            .unwrap()
        );
    } else {
        println!(
            "Family map check: {} ({} families, {} matched, {} issues)",
            input.display(),
            fdefs.len(),
            apply_report.matched_families,
            issue_count
        );
        if resolved.sources.is_empty() {
            println!("  Profiles : (none — using built-in Tier 2 parametric / Tier 3 fallback)");
        } else {
            println!("  Profiles : {}", resolved.sources.join(" -> "));
        }
        println!(
            "  Catalog  : {}",
            if catalog_idx.is_some() {
                "checked"
            } else {
                "offline (pass --target or --catalog for Revit family/param verification)"
            }
        );
        for row in &rows {
            let name = row["name"].as_str().unwrap_or("");
            let cat = row["category"].as_str().unwrap_or("");
            let tier = row["predicted_tier"].as_str().unwrap_or("");
            let target = row["target_family"].as_str().unwrap_or("-");
            let rule_id = row["map_id"].as_str().unwrap_or("-");
            println!(
                "  [{:<24}] {:<24} ({:<18}) rule={} -> {}",
                tier, name, cat, rule_id, target
            );
            if let Some(ws) = row["warnings"].as_array() {
                for w in ws {
                    if let Some(msg) = w.as_str() {
                        println!("      WARN: {}", msg);
                    }
                }
            }
        }
    }

    if strict && !ok {
        return Ok(EXIT_VALIDATION_OR_DIFF);
    }
    Ok(EXIT_OK)
}

fn run_map_apply(
    input: Option<&Path>,
    maps: &[PathBuf],
    no_auto_map: bool,
    out: Option<&Path>,
    json_mode: bool,
) -> Result<u8, CliError> {
    let (mut ir, hint_dir) = load_ir_or_bimc(input)?;
    let resolved = resolve_family_map_cascade(maps, hint_dir.as_deref(), no_auto_map)?;
    let report = apply_family_map_to_ir(&mut ir, &resolved);
    validate_and_enrich_ir(&mut ir)?;

    let rendered = serde_json::to_string_pretty(&ir).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "JSON_SERIALIZE_ERROR",
            format!("Failed serializing mapped IR JSON: {}", e),
        )
    })?;

    if let Some(out_path) = out {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        fs::write(out_path, rendered.as_bytes()).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "WRITE_FAILED",
                format!("Failed writing '{}': {}", out_path.display(), e),
            )
        })?;
        if json_mode {
            println!(
                "{}",
                serde_json::to_string(&json!({
                    "ok": true,
                    "out": out_path.display().to_string(),
                    "report": report,
                }))
                .unwrap()
            );
        } else {
            println!(
                "Wrote mapped IR -> {} ({}/{} families matched, {} computed params, {} renamed types)",
                out_path.display(),
                report.matched_families,
                report.total_families,
                report.computed_values_written,
                report.types_renamed
            );
        }
    } else {
        println!("{}", rendered);
    }

    Ok(EXIT_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("bimmux_fmap_{}_{}", tag, nanos));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn wildcard_match_handles_ascii_and_cyrillic() {
        assert!(wildcard_match_ci("*door*", "Single Door"));
        assert!(wildcard_match_ci("Single?Door", "single_door"));
        assert!(wildcard_match_ci("*Дверь*2-пол*", "ADSK_Дверь_Входная_2-пол_Металл"));
        assert!(!wildcard_match_ci("*Window*", "Single Door"));
    }

    #[test]
    fn computed_expr_handles_arithmetic_precedence_and_spaced_params() {
        let mut vars = HashMap::new();
        vars.insert("Width".to_string(), 900.0);
        vars.insert("Frame Width".to_string(), 50.0);
        vars.insert("Height".to_string(), 2100.0);

        assert_eq!(eval_computed_expr("Width + 20", &vars), Some(920.0));
        assert_eq!(
            eval_computed_expr("(Width - Frame Width * 2) / 2", &vars),
            Some(400.0)
        );
        assert_eq!(eval_computed_expr("-Width + Height", &vars), Some(1200.0));
        assert_eq!(eval_computed_expr("Width / 0", &vars), None);
        assert_eq!(eval_computed_expr("Missing + 10", &vars), None);
    }

    #[test]
    fn param_range_splits_single_and_double_doors_and_applies_computed_value_and_template() {
        let yaml = r#"
map_version: "1.0"
name: "Studio Test"
library_root: "D:/TestLib"
rules:
  - id: double_door
    priority: 20
    match:
      category: OST_Doors
      params:
        Width: { min: 1300 }
    target_family: "Studio_Door_Double"
    library_path: "Doors/Studio_Door_Double.rfa"
    type_policy: sync_params
    type_name_template: "ДД {Width}x{Height}"
    param_map:
      Height: "Door_Height"
    computed_params:
      Rough_Width: "Width + 40"
    value_map:
      Panel Material:
        "*oak*": "Дерево - Дуб"
  - id: single_door
    priority: 10
    match:
      category: door
      params:
        Width: { max: 1299 }
    target_family: "Studio_Door_Single"
    library_path: "Doors/Studio_Door_Single.rfa"
    type_policy: match_only
    type_name_template: "ДГ {Width}x{Height}"
    param_map:
      Width: "Door_Width"
      Height: "Door_Height"
"#;
        let file: FamilyMapFile = serde_yaml_ng::from_str(yaml).unwrap();
        let resolved = ResolvedFamilyMap::from_single_file(&file, "inline.yaml");

        let mut ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [
                {
                    "key": "fam/door_single",
                    "name": "Entry Door",
                    "category": "OST_Doors",
                    "parameters": [
                        { "name": "Width", "default": 900.0 },
                        { "name": "Height", "default": 2100.0 }
                    ],
                    "types": [
                        { "key": "t-900", "name": "900x2100", "values": { "Width": 900.0, "Height": 2100.0 } }
                    ]
                },
                {
                    "key": "fam/door_double",
                    "name": "Lobby Door",
                    "category": "OST_Doors",
                    "parameters": [
                        { "name": "Width", "default": 1600.0 },
                        { "name": "Height", "default": 2200.0 },
                        { "name": "Panel Material", "default": "Natural Oak" }
                    ],
                    "types": [
                        { "key": "t-1600", "name": "1600x2200", "values": { "Width": 1600.0, "Height": 2200.0, "Panel Material": "Natural Oak" } }
                    ]
                }
            ],
            "elements": []
        });

        let report = apply_family_map_to_ir(&mut ir, &resolved);
        assert_eq!(report.matched_families, 2);
        assert_eq!(report.computed_values_written, 1);
        assert_eq!(report.values_translated, 1);
        assert_eq!(report.types_renamed, 2);

        let f0 = &ir["family_definitions"][0];
        assert_eq!(f0["resolve"]["map_id"], "single_door");
        assert_eq!(f0["resolve"]["target_family"], "Studio_Door_Single");
        assert_eq!(f0["resolve"]["type_policy"], "match_only");
        assert_eq!(f0["types"][0]["name"], "ДГ 900x2100");
        assert_eq!(f0["types"][0]["key"], "t-900");

        let f1 = &ir["family_definitions"][1];
        assert_eq!(f1["resolve"]["map_id"], "double_door");
        assert_eq!(f1["resolve"]["target_family"], "Studio_Door_Double");
        assert_eq!(f1["resolve"]["type_policy"], "sync_params");
        assert_eq!(f1["types"][0]["name"], "ДД 1600x2200");
        assert_eq!(f1["types"][0]["values"]["Rough_Width"], 1640);
        assert_eq!(f1["types"][0]["values"]["Panel Material"], "Дерево - Дуб");
    }

    #[test]
    fn extends_and_cascade_preserve_child_override_and_parent_library_root() {
        let dir = make_temp_dir("cascade");
        let base_path = dir.join("dept.yaml");
        let proj_dir = dir.join("proj").join(".bimmux");
        fs::create_dir_all(&proj_dir).unwrap();
        let proj_path = proj_dir.join("family-map.yaml");

        fs::write(
            &base_path,
            r#"
map_version: "1.0"
library_root: "D:/DeptLib"
rules:
  - id: dept_door
    priority: 10
    match: { category: OST_Doors }
    target_family: "Dept_Door"
    library_path: "Doors/Dept_Door.rfa"
  - id: dept_window
    priority: 10
    match: { category: OST_Windows }
    target_family: "Dept_Window"
    library_path: "Windows/Dept_Window.rfa"
"#,
        )
        .unwrap();

        fs::write(
            &proj_path,
            format!(
                r#"
map_version: "1.0"
extends:
  - "{}"
library_root: "D:/ProjLib"
rules:
  - id: proj_door_override
    priority: 10
    match: {{ category: OST_Doors }}
    target_family: "Project_Custom_Door"
    library_path: "Custom/Proj_Door.rfa"
"#,
                base_path.display().to_string().replace('\\', "/")
            ),
        )
        .unwrap();

        let resolved =
            resolve_family_map_cascade(&[], Some(&dir.join("proj")), false).unwrap();
        assert_eq!(resolved.sources.len(), 2);

        let door_def = json!({ "key": "f1", "name": "D1", "category": "OST_Doors" });
        let win_def = json!({ "key": "f2", "name": "W1", "category": "OST_Windows" });

        let m_door = resolved.match_family_def(&door_def).unwrap();
        assert_eq!(m_door.id, "proj_door_override");
        assert!(m_door
            .resolved_library_path
            .as_deref()
            .unwrap()
            .contains("ProjLib"));

        // Window rule inherited from dept.yaml must keep dept.yaml's library_root!
        let m_win = resolved.match_family_def(&win_def).unwrap();
        assert_eq!(m_win.id, "dept_window");
        assert!(m_win
            .resolved_library_path
            .as_deref()
            .unwrap()
            .contains("DeptLib"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_map_from_catalog_and_dir_works_for_revit_and_archicad() {
        let cat = json!({
            "document": "MyStudio_Template.rvt",
            "families": [
                {
                    "name": "M_Single-Flush",
                    "built_in_category": "OST_Doors",
                    "types": ["0915 x 2134mm"],
                    "type_params": [
                        { "name": "Ширина", "is_shared": false },
                        { "name": "Высота", "is_shared": false }
                    ]
                }
            ]
        });
        let (map, count) = build_map_from_catalog_value(&cat, None, "2026");
        assert_eq!(count, 1);
        assert_eq!(map.rules[0].target_family.as_deref(), Some("M_Single-Flush"));
        assert_eq!(
            map.rules[0].param_map.get("Width").map(String::as_str),
            Some("Ширина")
        );

        let dir = make_temp_dir("libscan");
        fs::create_dir_all(dir.join("Doors")).unwrap();
        fs::write(dir.join("Doors").join("StudioDoor.gsm"), b"gsm").unwrap();
        let (ac_map, ac_count) = build_map_from_library_dir(&dir, None, "2026", None).unwrap();
        assert_eq!(ac_count, 1);
        assert_eq!(ac_map.target_platform, "archicad");
        assert_eq!(
            ac_map.rules[0].match_spec.category.as_deref(),
            Some("OST_Doors")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backwards_compatible_with_v01_family_map() {
        let v01 = r#"
map_version: "0.1"
library_root: "D:/ADSK"
families:
  "Single Door":
    map_id: "adsk_door_01"
    target_family: "ADSK_Дверь_Однопольная"
    library_path: "Doors/ADSK_Door.rfa"
    param_map:
      Width: "ADSK_Размер_Ширина"
categories:
  window:
    target_family: "ADSK_Окно"
"#;
        let file: FamilyMapFile = serde_yaml_ng::from_str(v01).unwrap();
        let resolved = ResolvedFamilyMap::from_single_file(&file, "v01.yaml");
        let d = json!({ "key": "f1", "name": "Single Door", "category": "OST_Doors" });
        let w = json!({ "key": "f2", "name": "Casement Window", "category": "OST_Windows" });

        assert_eq!(
            resolved.match_family_def(&d).unwrap().target_family.as_deref(),
            Some("ADSK_Дверь_Однопольная")
        );
        assert_eq!(
            resolved.match_family_def(&w).unwrap().target_family.as_deref(),
            Some("ADSK_Окно")
        );
    }

    #[test]
    fn handles_ir_v03_wrapped_unit_parameter_objects() {
        let yaml = r#"
map_version: "1.0"
rules:
  - id: door_wrapped
    priority: 50
    match:
      category: OST_Doors
      params:
        Width: { min: 800, max: 1299 }
    target_family: "Single Door"
    type_policy: match_only
    type_name_template: "ДГ {Width}x{Height}"
    computed_params:
      Rough_Width: "Width + 20"
"#;
        let file: FamilyMapFile = serde_yaml_ng::from_str(yaml).unwrap();
        let resolved = ResolvedFamilyMap::from_single_file(&file, "wrapped.yaml");

        let mut ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "fam/single_door",
                "name": "Single Door",
                "category": "OST_Doors",
                "parameters": [
                    { "name": "Width", "default": { "value": 900.0, "unit": "mm" } },
                    { "name": "Height", "default": { "value": 2100.0, "unit": "mm" } }
                ],
                "types": [{
                    "key": "1000 x 2100",
                    "name": "1000 x 2100",
                    "values": {
                        "Width": { "value": 1000.0, "unit": "mm" },
                        "Height": { "value": 2100.0, "unit": "mm" }
                    }
                }]
            }],
            "elements": []
        });

        let report = apply_family_map_to_ir(&mut ir, &resolved);
        assert_eq!(report.matched_families, 1);
        assert_eq!(report.types_renamed, 1);
        assert_eq!(report.computed_values_written, 1);
        assert_eq!(ir["family_definitions"][0]["types"][0]["name"], "ДГ 1000x2100");
        assert_eq!(
            ir["family_definitions"][0]["types"][0]["values"]["Rough_Width"],
            json!({ "value": 1020, "unit": "mm" })
        );
    }
}
