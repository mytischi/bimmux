//! Read-only protection rules (`%LOCALAPPDATA%\bimmux\guards.json`) shared by CLI and Cockpit.

use bimmux_ir::errors::bimmux_data_dir;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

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
    let path = guards_file_path();
    let mut base = empty_guards_config();
    if let Ok(raw) = fs::read_to_string(&path) {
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
    let path = guards_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating guards dir: {}", e))?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| format!("Failed writing '{}': {}", path.display(), e))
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

pub fn lock_guard(
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
) -> Result<Value, String> {
    let mut cfg = load_guards_config();
    if let Some(dp) = doc_pattern {
        push_unique_str(cfg["read_only_docs"].as_array_mut().unwrap(), dp);
    }
    if let Some(p) = pid {
        push_unique_str(
            cfg["read_only_pids"].as_array_mut().unwrap(),
            &p.to_string(),
        );
    }
    if let Some(rv) = revit_version {
        push_unique_str(cfg["read_only_versions"].as_array_mut().unwrap(), rv);
    }
    save_guards_config(&cfg)?;
    Ok(cfg)
}

pub fn unlock_guard(
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
    all: bool,
) -> Result<Value, String> {
    let mut cfg = if all {
        empty_guards_config()
    } else {
        let mut c = load_guards_config();
        if let Some(dp) = doc_pattern {
            remove_ci_str(c["read_only_docs"].as_array_mut().unwrap(), dp);
        }
        if let Some(p) = pid {
            remove_ci_str(
                c["read_only_pids"].as_array_mut().unwrap(),
                &p.to_string(),
            );
        }
        if let Some(rv) = revit_version {
            remove_ci_str(c["read_only_versions"].as_array_mut().unwrap(), rv);
        }
        c
    };
    save_guards_config(&cfg)?;
    // Ensure all expected keys exist
    for key in ["read_only_docs", "read_only_pids", "read_only_versions"] {
        if cfg.get(key).is_none() {
            cfg[key] = json!([]);
        }
    }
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
