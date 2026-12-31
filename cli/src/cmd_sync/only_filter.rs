//! ARC-143: `--only <sync_key glob>` partial IR filter with dependency closure.

use crate::errors::CliError;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

// ------------------------------------------------------------------
// ARC-143: `--only <sync_key glob>` partial IR filter with dependency closure
// ------------------------------------------------------------------

pub(crate) struct OnlyFilterOutcome {
    pub patterns: Vec<String>,
    pub unmatched_patterns: Vec<String>,
    pub filtered_ir: Value,
    pub summary_json: Value,
}

/// Case-insensitive glob matching (`*` matches any sequence including `/`, `?` matches one char).
pub(crate) fn sync_key_glob_matches(value: &str, pattern: &str) -> bool {
    let p_trimmed = pattern.trim();
    if p_trimmed.is_empty() {
        return false;
    }
    let v: Vec<char> = value.to_lowercase().chars().collect();
    let p: Vec<char> = p_trimmed.to_lowercase().chars().collect();
    let (mut vi, mut pi) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None::<usize>, 0usize);
    while vi < v.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == v[vi]) {
            vi += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = vi;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            vi = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub(crate) fn filter_ir_by_only(
    ir_doc: &Value,
    raw_patterns: &[String],
    allow_empty_for_prune: bool,
) -> Result<OnlyFilterOutcome, CliError> {
    let mut patterns: Vec<String> = Vec::new();
    for raw in raw_patterns {
        let p = raw.trim();
        if p.is_empty() {
            return Err(CliError::validation(
                "INVALID_ONLY_PATTERN",
                "--only pattern must not be empty.",
                "Pass a sync_key or wildcard mask, e.g. --only \"wall/*\".",
                None,
            ));
        }
        patterns.push(p.to_string());
    }

    let elements = ir_doc
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let has_drawings = ir_doc.get("drawings").is_some();
    let has_annotation_types = ir_doc.get("annotation_types").is_some();
    let drawing_views = ir_doc
        .get("drawings")
        .and_then(|d| d.get("views"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let drawing_items = ir_doc
        .get("drawings")
        .and_then(|d| d.get("items"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Build lookup indices over all IR elements and drawing views
    let mut idx_by_sync_key: HashMap<String, usize> = HashMap::new();
    let mut level_idx_by_name: HashMap<String, usize> = HashMap::new();
    let mut inserts_by_host: HashMap<String, Vec<usize>> = HashMap::new();

    for (i, el) in elements.iter().enumerate() {
        if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
            idx_by_sync_key.insert(sk.trim().to_lowercase(), i);
        }
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if kind == "level" {
            if let Some(name) = el.get("name").and_then(Value::as_str) {
                level_idx_by_name
                    .entry(name.trim().to_lowercase())
                    .or_insert(i);
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                level_idx_by_name
                    .entry(sk.trim().to_lowercase())
                    .or_insert(i);
            }
        }
        if let Some(host_sk) = el
            .get("host_sync_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            inserts_by_host
                .entry(host_sk.to_lowercase())
                .or_default()
                .push(i);
        }
    }

    let mut view_idx_by_key: HashMap<String, usize> = HashMap::new();
    for (i, view) in drawing_views.iter().enumerate() {
        if let Some(sk) = view.get("sync_key").and_then(Value::as_str) {
            view_idx_by_key.insert(sk.trim().to_lowercase(), i);
        }
    }

    // 1. Direct pattern matches across elements[], drawings.views[], and drawings.items[]
    let mut direct_indices: HashSet<usize> = HashSet::new();
    let mut direct_view_indices: HashSet<usize> = HashSet::new();
    let mut direct_item_indices: HashSet<usize> = HashSet::new();
    let mut pattern_hit_counts: Vec<usize> = vec![0; patterns.len()];
    for (i, el) in elements.iter().enumerate() {
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        for (pi, pat) in patterns.iter().enumerate() {
            if sync_key_glob_matches(sk, pat) {
                direct_indices.insert(i);
                pattern_hit_counts[pi] += 1;
            }
        }
    }
    for (i, view) in drawing_views.iter().enumerate() {
        let sk = view.get("sync_key").and_then(Value::as_str).unwrap_or("");
        for (pi, pat) in patterns.iter().enumerate() {
            if sync_key_glob_matches(sk, pat) {
                direct_view_indices.insert(i);
                pattern_hit_counts[pi] += 1;
            }
        }
    }
    for (i, item) in drawing_items.iter().enumerate() {
        let sk = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
        for (pi, pat) in patterns.iter().enumerate() {
            if sync_key_glob_matches(sk, pat) {
                direct_item_indices.insert(i);
                pattern_hit_counts[pi] += 1;
            }
        }
    }

    let unmatched_patterns: Vec<String> = patterns
        .iter()
        .enumerate()
        .filter(|(pi, _)| pattern_hit_counts[*pi] == 0)
        .map(|(_, p)| p.clone())
        .collect();

    if !allow_empty_for_prune && !unmatched_patterns.is_empty() {
        return Err(CliError::validation(
            "ONLY_NO_MATCHES",
            format!(
                "--only pattern(s) matched no elements or drawing objects in the IR: {}.",
                unmatched_patterns.join(", ")
            ),
            "Check sync_key spelling or wildcard mask (e.g. --only \"wall/*\").",
            Some(json!({ "unmatched_patterns": unmatched_patterns })),
        ));
    }

    // 2. Transitive element & drawing dependency closure
    let mut included: HashSet<usize> = direct_indices.clone();
    let mut dep_reasons: HashMap<usize, &'static str> = HashMap::new();
    let mut queue: VecDeque<usize> = direct_indices.iter().copied().collect();

    let mut included_views: HashSet<usize> = direct_view_indices.clone();
    let mut view_dep_reasons: HashMap<usize, &'static str> = HashMap::new();
    let mut view_queue: VecDeque<usize> = direct_view_indices.iter().copied().collect();

    // Drawing items pull their owning view, sheet, and referenced target elements
    for &item_idx in &direct_item_indices {
        let item = &drawing_items[item_idx];
        if let Some(vk) = item
            .get("view_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(&vi) = view_idx_by_key.get(&vk.to_lowercase()) {
                if included_views.insert(vi) {
                    view_dep_reasons.insert(vi, "view");
                    view_queue.push_back(vi);
                }
            }
        }
        if let Some(sk) = item
            .get("sheet_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(&si) = view_idx_by_key.get(&sk.to_lowercase()) {
                if included_views.insert(si) {
                    view_dep_reasons.insert(si, "sheet");
                    view_queue.push_back(si);
                }
            }
        }
        if let Some(tk) = item
            .get("target_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(&ei) = idx_by_sync_key.get(&tk.to_lowercase()) {
                if included.insert(ei) {
                    dep_reasons.insert(ei, "target");
                    queue.push_back(ei);
                }
            }
        }
        if let Some(refs) = item.get("refs").and_then(Value::as_array) {
            for r in refs {
                if let Some(tk) = r
                    .get("target_key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(&ei) = idx_by_sync_key.get(&tk.to_lowercase()) {
                        if included.insert(ei) {
                            dep_reasons.insert(ei, "target");
                            queue.push_back(ei);
                        }
                    }
                }
            }
        }
    }

    // Transitive view dependencies: parent_view_key, host_view_key, and plan level
    while let Some(vi) = view_queue.pop_front() {
        let view = &drawing_views[vi];
        for (field, reason) in [
            ("parent_view_key", "parent_view"),
            ("host_view_key", "host_view"),
        ] {
            if let Some(pk) = view
                .get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(&pi) = view_idx_by_key.get(&pk.to_lowercase()) {
                    if included_views.insert(pi) {
                        view_dep_reasons.insert(pi, reason);
                        view_queue.push_back(pi);
                    }
                }
            }
        }
        if let Some(lvl_name) = view
            .get("level")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(&lvl_idx) = level_idx_by_name.get(&lvl_name.to_lowercase()) {
                if included.insert(lvl_idx) {
                    dep_reasons.insert(lvl_idx, "level");
                    queue.push_back(lvl_idx);
                }
            }
        }
    }

    let mut kept_view_indices: Vec<usize> = included_views.iter().copied().collect();
    kept_view_indices.sort_unstable();
    let kept_views: Vec<Value> = kept_view_indices
        .iter()
        .map(|&i| drawing_views[i].clone())
        .collect();

    let mut kept_item_indices: Vec<usize> = direct_item_indices.iter().copied().collect();
    kept_item_indices.sort_unstable();
    let kept_items: Vec<Value> = kept_item_indices
        .iter()
        .map(|&i| drawing_items[i].clone())
        .collect();

    // Inserts of directly chosen walls/hosts are pulled in immediately
    for &idx in &direct_indices {
        if let Some(sk) = elements[idx].get("sync_key").and_then(Value::as_str) {
            if let Some(children) = inserts_by_host.get(&sk.trim().to_lowercase()) {
                for &ch_idx in children {
                    if included.insert(ch_idx) {
                        dep_reasons.insert(ch_idx, "insert");
                        queue.push_back(ch_idx);
                    }
                }
            }
        }
    }

    // Fixed-point expansion: host_sync_key, parent_sync_key, depends_on, level, top_level, base_level
    while let Some(idx) = queue.pop_front() {
        let el = &elements[idx];

        for (field, reason) in [
            ("host_sync_key", "host"),
            ("parent_sync_key", "host"),
        ] {
            if let Some(target_sk) = el
                .get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(&dep_idx) = idx_by_sync_key.get(&target_sk.to_lowercase()) {
                    if included.insert(dep_idx) {
                        dep_reasons.insert(dep_idx, reason);
                        queue.push_back(dep_idx);
                    }
                }
            }
        }

        if let Some(deps) = el.get("depends_on").and_then(Value::as_array) {
            for dep in deps {
                if let Some(dep_sk) = dep
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(&dep_idx) = idx_by_sync_key.get(&dep_sk.to_lowercase()) {
                        if included.insert(dep_idx) {
                            dep_reasons.insert(dep_idx, "dependency");
                            queue.push_back(dep_idx);
                        }
                    }
                }
            }
        }

        for lvl_field in ["level", "top_level", "base_level"] {
            if let Some(lvl_name) = el
                .get(lvl_field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(&lvl_idx) = level_idx_by_name.get(&lvl_name.to_lowercase()) {
                    if included.insert(lvl_idx) {
                        dep_reasons.insert(lvl_idx, "level");
                        queue.push_back(lvl_idx);
                    }
                }
            }
        }
    }

    // Preserve original element order
    let mut kept_indices: Vec<usize> = included.iter().copied().collect();
    kept_indices.sort_unstable();

    let kept_elements: Vec<Value> = kept_indices
        .iter()
        .map(|&i| elements[i].clone())
        .collect();

    // 3. Filter system_types[] (including curtain wall mullions & panels)
    let mut needed_system_types: HashSet<(String, String)> = HashSet::new();
    let mut needed_curtain_panels: HashSet<String> = HashSet::new();
    let mut needed_mullions: HashSet<String> = HashSet::new();
    let mut needed_family_refs: HashSet<String> = HashSet::new();
    let mut needed_family_names: HashSet<String> = HashSet::new();
    let mut needed_materials: HashSet<String> = HashSet::new();

    for el in &kept_elements {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if let Some(tn) = el
            .get("type_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_system_types.insert((kind.clone(), tn.to_lowercase()));
        }
        if let Some(curt) = el.get("curtain").and_then(Value::as_object) {
            if let Some(panels) = curt.get("panels").and_then(Value::as_array) {
                for p in panels {
                    if let Some(pt) = p
                        .get("type")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        needed_curtain_panels.insert(pt.to_lowercase());
                    }
                }
            }
        }
        if let Some(fref) = el
            .get("family_ref")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_family_refs.insert(fref.to_lowercase());
        }
        if let Some(fname) = el
            .get("family_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_family_names.insert(fname.to_lowercase());
        }
        if let Some(mat) = el
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_materials.insert(mat.to_lowercase());
        }
        if let Some(params) = el.get("parameters").and_then(Value::as_object) {
            for v in params.values() {
                if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    needed_materials.insert(s.to_lowercase());
                }
            }
        }
    }

    // Collect family names and annotation_types referenced by kept drawing views & items
    let mut needed_ann_types: HashSet<(String, String)> = HashSet::new();
    for v in &kept_views {
        if let Some(fname) = v
            .get("titleblock")
            .and_then(|tb| tb.get("family_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_family_names.insert(fname.to_lowercase());
        }
    }
    for item in &kept_items {
        let ikind = item
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        match ikind.as_str() {
            "text_note" => {
                if let Some(tn) = item
                    .get("type_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_ann_types.insert(("text".to_string(), tn.to_lowercase()));
                }
            }
            "detail_line" | "revision_cloud" => {
                if let Some(st) = item
                    .get("style")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_ann_types.insert(("line_style".to_string(), st.to_lowercase()));
                }
            }
            "filled_region" => {
                if let Some(tn) = item
                    .get("type_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_ann_types.insert(("filled_region".to_string(), tn.to_lowercase()));
                }
                if let Some(bs) = item
                    .get("boundary_style")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_ann_types.insert(("line_style".to_string(), bs.to_lowercase()));
                }
            }
            "annotation_symbol" => {
                if let Some(fname) = item
                    .get("family_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_family_names.insert(fname.to_lowercase());
                }
            }
            "tag" => {
                if let Some(fname) = item
                    .get("tag_type")
                    .and_then(|tt| tt.get("family_name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_family_names.insert(fname.to_lowercase());
                }
            }
            _ => {}
        }
    }

    // Transitive annotation_types[] expansion (line_style -> line_pattern, filled_region -> fill_pattern)
    let all_ann_types = ir_doc
        .get("annotation_types")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    for at in all_ann_types {
        let akind = at
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let aname = at
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if !needed_ann_types.contains(&(akind.clone(), aname)) {
            continue;
        }
        if akind == "line_style" {
            if let Some(pat) = at
                .get("pattern")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("solid"))
            {
                needed_ann_types.insert(("line_pattern".to_string(), pat.to_lowercase()));
            }
        } else if akind == "filled_region" {
            for fld in ["foreground", "background"] {
                if let Some(fp) = at
                    .get(fld)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_ann_types.insert(("fill_pattern".to_string(), fp.to_lowercase()));
                }
            }
        }
    }
    let mut kept_annotation_types: Vec<Value> = Vec::new();
    let mut kept_annotation_type_names: BTreeSet<String> = BTreeSet::new();
    for at in all_ann_types {
        let akind = at
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let aname_raw = at.get("name").and_then(Value::as_str).unwrap_or("").trim();
        if !aname_raw.is_empty()
            && needed_ann_types.contains(&(akind.clone(), aname_raw.to_lowercase()))
        {
            kept_annotation_type_names.insert(format!("{}:{}", akind, aname_raw));
            kept_annotation_types.push(at.clone());
        }
    }

    // First pass over system_types to discover curtain wall panel & mullion references
    let all_system_types = ir_doc
        .get("system_types")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    for st in all_system_types {
        let st_kind = st
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let st_name = st
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if needed_system_types.contains(&(st_kind, st_name)) {
            if let Some(curt) = st.get("curtain").and_then(Value::as_object) {
                if let Some(panel) = curt
                    .get("panel")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_curtain_panels.insert(panel.to_lowercase());
                }
                if let Some(mulls) = curt.get("mullions").and_then(Value::as_object) {
                    for v in mulls.values() {
                        if let Some(m) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            needed_mullions.insert(m.to_lowercase());
                        }
                    }
                }
            }
        }
    }

    let mut kept_system_types: Vec<Value> = Vec::new();
    let mut kept_system_type_names: BTreeSet<String> = BTreeSet::new();
    for st in all_system_types {
        let st_kind = st
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let st_name_raw = st
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let st_name = st_name_raw.to_lowercase();
        let keep = needed_system_types.contains(&(st_kind.clone(), st_name.clone()))
            || (st_kind == "curtain_panel" && needed_curtain_panels.contains(&st_name))
            || (st_kind == "mullion" && needed_mullions.contains(&st_name));
        if keep {
            if !st_name_raw.is_empty() {
                kept_system_type_names.insert(st_name_raw.to_string());
            }
            if let Some(m) = st
                .get("material")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                needed_materials.insert(m.to_lowercase());
            }
            if let Some(layers) = st.get("layers").and_then(Value::as_array) {
                for l in layers {
                    if let Some(m) = l
                        .get("material")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        needed_materials.insert(m.to_lowercase());
                    }
                }
            }
            kept_system_types.push(st.clone());
        }
    }

    // 4. Filter family_definitions[] transitively (including nested_instances[])
    let all_fdefs = ir_doc
        .get("family_definitions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut fdef_idx_by_key: HashMap<String, usize> = HashMap::new();
    let mut fdef_idx_by_name: HashMap<String, usize> = HashMap::new();
    for (i, fd) in all_fdefs.iter().enumerate() {
        if let Some(k) = fd
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            fdef_idx_by_key.insert(k.to_lowercase(), i);
        }
        if let Some(n) = fd
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            fdef_idx_by_name.entry(n.to_lowercase()).or_insert(i);
        }
    }

    let mut included_fdefs: HashSet<usize> = HashSet::new();
    let mut fdef_queue: VecDeque<usize> = VecDeque::new();
    for fref in &needed_family_refs {
        if let Some(&fi) = fdef_idx_by_key.get(fref) {
            if included_fdefs.insert(fi) {
                fdef_queue.push_back(fi);
            }
        }
    }
    for fname in &needed_family_names {
        if let Some(&fi) = fdef_idx_by_name
            .get(fname)
            .or_else(|| fdef_idx_by_key.get(fname))
        {
            if included_fdefs.insert(fi) {
                fdef_queue.push_back(fi);
            }
        }
    }

    while let Some(fi) = fdef_queue.pop_front() {
        let fd = &all_fdefs[fi];
        // Collect nested_instances[].family_ref
        if let Some(nested) = fd.get("nested_instances").and_then(Value::as_array) {
            for child in nested {
                if let Some(cref) = child
                    .get("family_ref")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(&ci) = fdef_idx_by_key.get(&cref.to_lowercase()) {
                        if included_fdefs.insert(ci) {
                            fdef_queue.push_back(ci);
                        }
                    }
                }
            }
        }
        // Collect materials referenced by this family definition
        if let Some(m) = fd
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_materials.insert(m.to_lowercase());
        }
        if let Some(forms) = fd
            .get("parametric")
            .and_then(|p| p.get("forms"))
            .and_then(Value::as_array)
        {
            for form in forms {
                if let Some(m) = form
                    .get("material")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_materials.insert(m.to_lowercase());
                }
            }
        }
        if let Some(params) = fd.get("parameters").and_then(Value::as_array) {
            for p in params {
                if let Some(s) = p
                    .get("default")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    needed_materials.insert(s.to_lowercase());
                }
            }
        }
        if let Some(m) = fd
            .get("baked")
            .and_then(|b| b.get("material"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            needed_materials.insert(m.to_lowercase());
        }
    }

    let mut kept_fdef_indices: Vec<usize> = included_fdefs.into_iter().collect();
    kept_fdef_indices.sort_unstable();
    let kept_fdefs: Vec<Value> = kept_fdef_indices
        .iter()
        .map(|&i| all_fdefs[i].clone())
        .collect();
    let kept_fdef_keys: Vec<String> = kept_fdefs
        .iter()
        .filter_map(|fd| {
            fd.get("key")
                .or_else(|| fd.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();

    // 5. Filter materials[]
    let mut kept_materials: Vec<Value> = Vec::new();
    let mut kept_material_names: BTreeSet<String> = BTreeSet::new();
    if let Some(mats) = ir_doc.get("materials").and_then(Value::as_array) {
        for mat in mats {
            let name_raw = mat
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !name_raw.is_empty() && needed_materials.contains(&name_raw.to_lowercase()) {
                kept_material_names.insert(name_raw.to_string());
                kept_materials.push(mat.clone());
            }
        }
    }

    // 6. Assemble filtered IR preserving all top-level metadata (skipping project_info when --only is active)
    let mut filtered = ir_doc.clone();
    if let Some(obj) = filtered.as_object_mut() {
        obj.remove("project_info");
        obj.insert("elements".into(), Value::Array(kept_elements));
        if obj.contains_key("system_types") {
            obj.insert("system_types".into(), Value::Array(kept_system_types));
        }
        if obj.contains_key("family_definitions") {
            obj.insert("family_definitions".into(), Value::Array(kept_fdefs));
        }
        if obj.contains_key("materials") {
            obj.insert("materials".into(), Value::Array(kept_materials));
        }
        if obj.contains_key("annotation_types") {
            obj.insert(
                "annotation_types".into(),
                Value::Array(kept_annotation_types),
            );
        }
        if let Some(drw_val) = obj.get_mut("drawings") {
            if let Some(drw_obj) = drw_val.as_object_mut() {
                // Filtered output is never complete, so drawing pruning is always disabled.
                drw_obj.insert("complete".into(), Value::Bool(false));
                drw_obj.insert("views".into(), Value::Array(kept_views));
                drw_obj.insert("items".into(), Value::Array(kept_items));
            } else {
                *drw_val = json!({
                    "complete": false,
                    "views": kept_views,
                    "items": kept_items
                });
            }
        }
    }

    // 7. Build summary JSON listing matched elements/drawings and added dependencies separately
    let mut matched_elements: Vec<String> = Vec::new();
    let mut added_dep_elements: Vec<Value> = Vec::new();
    for &idx in &kept_indices {
        let el = &elements[idx];
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if direct_indices.contains(&idx) {
            matched_elements.push(sk.to_string());
        } else {
            added_dep_elements.push(json!({
                "sync_key": sk,
                "kind": kind,
                "reason": dep_reasons.get(&idx).copied().unwrap_or("dependency")
            }));
        }
    }

    let mut summary_json = json!({
        "patterns": patterns,
        "matched_elements": matched_elements,
        "added_dependencies": {
            "elements": added_dep_elements,
            "system_types": kept_system_type_names.into_iter().collect::<Vec<_>>(),
            "family_definitions": kept_fdef_keys,
            "materials": kept_material_names.into_iter().collect::<Vec<_>>()
        }
    });
    if has_drawings || has_annotation_types {
        let mut matched_drawing_views: Vec<String> = Vec::new();
        let mut added_dep_views: Vec<Value> = Vec::new();
        for &vi in &kept_view_indices {
            let v = &drawing_views[vi];
            let sk = v.get("sync_key").and_then(Value::as_str).unwrap_or("");
            let kind = v.get("kind").and_then(Value::as_str).unwrap_or("");
            if direct_view_indices.contains(&vi) {
                matched_drawing_views.push(sk.to_string());
            } else {
                added_dep_views.push(json!({
                    "sync_key": sk,
                    "kind": kind,
                    "reason": view_dep_reasons.get(&vi).copied().unwrap_or("view")
                }));
            }
        }
        let matched_drawing_items: Vec<String> = kept_item_indices
            .iter()
            .filter_map(|&ii| {
                drawing_items[ii]
                    .get("sync_key")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        if let Some(sobj) = summary_json.as_object_mut() {
            sobj.insert(
                "matched_drawing_views".into(),
                json!(matched_drawing_views),
            );
            sobj.insert(
                "matched_drawing_items".into(),
                json!(matched_drawing_items),
            );
            if let Some(deps_obj) = sobj
                .get_mut("added_dependencies")
                .and_then(Value::as_object_mut)
            {
                deps_obj.insert("drawing_views".into(), Value::Array(added_dep_views));
                deps_obj.insert(
                    "annotation_types".into(),
                    json!(kept_annotation_type_names.into_iter().collect::<Vec<_>>()),
                );
            }
        }
    }

    Ok(OnlyFilterOutcome {
        patterns,
        unmatched_patterns,
        filtered_ir: filtered,
        summary_json,
    })
}
