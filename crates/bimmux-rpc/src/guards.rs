//! Read-only protection rules (`%LOCALAPPDATA%\bimmux\guards.json`) shared by CLI and Cockpit.

use bimmux_ir::errors::bimmux_data_dir;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub fn guards_file_path() -> PathBuf {
    bimmux_data_dir().join("guards.json")
}

pub fn empty_guards_config() -> Value {
    json!({
        "read_only_docs": [],
        "read_only_pids": [],
        "read_only_versions": []
    })
}

pub fn load_guards_config() -> Value {
    load_guards_from(&guards_file_path())
}

fn load_guards_from(path: &Path) -> Value {
    let mut base = empty_guards_config();
    if let Ok(raw) = fs::read_to_string(path) {
        if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
            for key in ["read_only_docs", "read_only_pids", "read_only_versions"] {
                if let Some(arr) = parsed.get(key).and_then(Value::as_array) {
                    base[key] = Value::Array(arr.clone());
                }
            }
        }
    }
    base
}

pub fn save_guards_config(cfg: &Value) -> Result<(), String> {
    save_guards_to(&guards_file_path(), cfg)
}

fn save_guards_to(path: &Path, cfg: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating guards dir: {}", e))?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(path, text).map_err(|e| format!("Failed writing '{}': {}", path.display(), e))
}

pub fn push_unique_str(arr: &mut Vec<Value>, val: &str) {
    let v = val.trim();
    if v.is_empty() {
        return;
    }
    if !arr
        .iter()
        .any(|x| x.as_str().map(|s| s.eq_ignore_ascii_case(v)).unwrap_or(false))
    {
        arr.push(Value::String(v.to_string()));
    }
}

pub fn remove_ci_str(arr: &mut Vec<Value>, val: &str) {
    let v = val.trim();
    arr.retain(|x| !x.as_str().map(|s| s.eq_ignore_ascii_case(v)).unwrap_or(false));
}

fn guard_list<'a>(cfg: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>, String> {
    cfg.get_mut(key)
        .and_then(Value::as_array_mut)
        .ok_or_else(|| format!("Guard config has no '{}' list.", key))
}

pub fn lock_guard(
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
) -> Result<Value, String> {
    lock_guard_at(&guards_file_path(), doc_pattern, pid, revit_version)
}

fn lock_guard_at(
    path: &Path,
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
) -> Result<Value, String> {
    let mut cfg = load_guards_from(path);
    if let Some(dp) = doc_pattern {
        push_unique_str(guard_list(&mut cfg, "read_only_docs")?, dp);
    }
    if let Some(p) = pid {
        push_unique_str(guard_list(&mut cfg, "read_only_pids")?, &p.to_string());
    }
    if let Some(rv) = revit_version {
        push_unique_str(guard_list(&mut cfg, "read_only_versions")?, rv);
    }
    save_guards_to(path, &cfg)?;
    Ok(cfg)
}

pub fn unlock_guard(
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
    all: bool,
) -> Result<Value, String> {
    unlock_guard_at(&guards_file_path(), doc_pattern, pid, revit_version, all)
}

fn unlock_guard_at(
    path: &Path,
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
    all: bool,
) -> Result<Value, String> {
    let cfg = if all {
        empty_guards_config()
    } else {
        let mut c = load_guards_from(path);
        if let Some(dp) = doc_pattern {
            remove_ci_str(guard_list(&mut c, "read_only_docs")?, dp);
        }
        if let Some(p) = pid {
            remove_ci_str(guard_list(&mut c, "read_only_pids")?, &p.to_string());
        }
        if let Some(rv) = revit_version {
            remove_ci_str(guard_list(&mut c, "read_only_versions")?, rv);
        }
        c
    };
    save_guards_to(path, &cfg)?;
    Ok(cfg)
}

fn wildcard_match_ci(pattern: &str, text: &str) -> bool {
    let p = pattern.trim().to_lowercase();
    let t = text.to_lowercase();
    if p.is_empty() {
        return false;
    }
    if !p.contains('*') && !p.contains('?') {
        return t.contains(&p);
    }
    let p_chars: Vec<char> = p.chars().collect();
    let t_chars: Vec<char> = t.chars().collect();
    let mut dp = vec![vec![false; t_chars.len() + 1]; p_chars.len() + 1];
    dp[0][0] = true;
    for i in 1..=p_chars.len() {
        if p_chars[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
        }
    }
    for i in 1..=p_chars.len() {
        for j in 1..=t_chars.len() {
            if p_chars[i - 1] == '*' {
                dp[i][j] = dp[i - 1][j] || dp[i][j - 1];
            } else if p_chars[i - 1] == '?' || p_chars[i - 1] == t_chars[j - 1] {
                dp[i][j] = dp[i - 1][j - 1];
            }
        }
    }
    dp[p_chars.len()][t_chars.len()]
}

/// Evaluate whether a live Revit target/document matches any active read-only guard rule.
pub fn is_doc_guarded(cfg: &Value, pid: u32, revit_version: Option<&str>, active_doc: Option<&str>) -> bool {
    if let Some(pids) = cfg.get("read_only_pids").and_then(Value::as_array) {
        let pid_str = pid.to_string();
        if pids.iter().any(|x| x.as_str() == Some(pid_str.as_str())) {
            return true;
        }
    }
    if let (Some(ver), Some(vers)) = (
        revit_version,
        cfg.get("read_only_versions").and_then(Value::as_array),
    ) {
        if vers
            .iter()
            .any(|x| x.as_str().is_some_and(|s| s.eq_ignore_ascii_case(ver)))
        {
            return true;
        }
    }
    if let (Some(doc), Some(docs)) = (
        active_doc,
        cfg.get("read_only_docs").and_then(Value::as_array),
    ) {
        if docs
            .iter()
            .any(|x| x.as_str().is_some_and(|pat| wildcard_match_ci(pat, doc)))
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A guards file in its own temp directory, so tests never touch the user's real guards.
    struct TempGuards(PathBuf);

    impl TempGuards {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "bimmux_guards_{}_{}_{}",
                tag,
                std::process::id(),
                bimmux_ir::errors::now_ms()
            ));
            Self(dir.join("nested").join("guards.json"))
        }
    }

    impl Drop for TempGuards {
        fn drop(&mut self) {
            if let Some(dir) = self.0.parent().and_then(Path::parent) {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }

    #[test]
    fn missing_corrupt_or_wrongly_typed_files_load_as_empty_lists() {
        let guards = TempGuards::new("load");
        assert_eq!(load_guards_from(&guards.0), empty_guards_config());

        for body in [
            "not json",
            "[1, 2]",
            "{}",
            r#"{"read_only_docs": "PROD", "read_only_pids": null, "read_only_versions": {}}"#,
        ] {
            fs::create_dir_all(guards.0.parent().unwrap()).unwrap();
            fs::write(&guards.0, body).unwrap();
            assert_eq!(load_guards_from(&guards.0), empty_guards_config(), "{body}");
        }

        // Lists stay editable even when the file on disk had the wrong shape.
        let cfg = lock_guard_at(&guards.0, Some("PROD"), None, None).unwrap();
        assert_eq!(cfg["read_only_docs"], json!(["PROD"]));
    }

    #[test]
    fn lock_is_persisted_without_duplicates_and_unlock_removes_case_insensitively() {
        let guards = TempGuards::new("lock");
        lock_guard_at(&guards.0, Some(" PROD_* "), Some(42), Some("2026")).unwrap();
        let cfg = lock_guard_at(&guards.0, Some("prod_*"), Some(42), Some("2026")).unwrap();
        assert_eq!(cfg["read_only_docs"], json!(["PROD_*"]));
        assert_eq!(cfg["read_only_pids"], json!(["42"]));
        assert_eq!(cfg["read_only_versions"], json!(["2026"]));
        assert_eq!(load_guards_from(&guards.0), cfg);

        let cfg = unlock_guard_at(&guards.0, Some("Prod_*"), Some(42), None, false).unwrap();
        assert_eq!(cfg["read_only_docs"], json!([]));
        assert_eq!(cfg["read_only_pids"], json!([]));
        assert_eq!(cfg["read_only_versions"], json!(["2026"]));
        assert_eq!(load_guards_from(&guards.0), cfg);

        let cfg = unlock_guard_at(&guards.0, None, None, None, true).unwrap();
        assert_eq!(cfg, empty_guards_config());
        assert_eq!(load_guards_from(&guards.0), cfg);
    }

    #[test]
    fn blank_patterns_are_ignored() {
        let guards = TempGuards::new("blank");
        let cfg = lock_guard_at(&guards.0, Some("   "), None, Some("")).unwrap();
        assert_eq!(cfg, empty_guards_config());
    }

    #[test]
    fn missing_list_is_reported_instead_of_panicking() {
        let mut cfg = json!({ "read_only_docs": 5 });
        assert!(guard_list(&mut cfg, "read_only_docs").is_err());
        assert!(guard_list(&mut cfg, "read_only_pids").is_err());
    }

    #[test]
    fn document_patterns_match_substrings_and_wildcards() {
        assert!(wildcard_match_ci("tower", "Big_TOWER_A"));
        assert!(wildcard_match_ci("PROD_*", "prod_building"));
        assert!(wildcard_match_ci("*_v?", "model_v2"));
        assert!(!wildcard_match_ci("PROD_*", "my_prod_building"));
        assert!(!wildcard_match_ci("*_v?", "model_v12"));
        assert!(!wildcard_match_ci("   ", "anything"));
    }

    #[test]
    fn guard_matches_by_pid_version_or_document() {
        let cfg = json!({
            "read_only_docs": ["PROD_*"],
            "read_only_pids": ["42"],
            "read_only_versions": ["2024"]
        });
        assert!(is_doc_guarded(&cfg, 42, None, None));
        assert!(is_doc_guarded(&cfg, 1, Some("2024"), None));
        assert!(is_doc_guarded(&cfg, 1, Some("2026"), Some("prod_tower")));
        assert!(!is_doc_guarded(&cfg, 1, Some("2026"), Some("sandbox")));
        assert!(!is_doc_guarded(&cfg, 1, None, None));
        assert!(!is_doc_guarded(&json!({}), 42, Some("2024"), Some("PROD_x")));
    }
}
