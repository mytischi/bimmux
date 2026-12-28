//! Read-only protection rules (`%LOCALAPPDATA%\bimmux\guards.json`) shared by CLI and Cockpit.
//!
//! Loading is fail-closed: only a missing file (`NotFound`) resolves to an empty guard list.
//! Corrupt, truncated, wrongly-typed, or unreadable `guards.json` files return a `CliError`
//! (and the infallible `load_guards_config` wrapper returns a fail-closed sentinel that blocks
//! all targets), and `lock`/`unlock` never overwrite a corrupt registry unless explicitly reset
//! via `unlock --all`.

use bimmux_ir::errors::{bimmux_data_dir, now_ms, CliError, EXIT_INTERNAL};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const GUARD_KEYS: [&str; 3] = ["read_only_docs", "read_only_pids", "read_only_versions"];
const IO_RETRY_TIMEOUT: Duration = Duration::from_secs(2);
const CORRUPT_HINT: &str =
    "Inspect and fix guards.json, remove it, or run 'bimmux guard unlock --all' to reset.";

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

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

fn fail_closed_guards_config(err: &CliError) -> Value {
    json!({
        "read_only_docs": ["*"],
        "read_only_pids": [],
        "read_only_versions": [],
        "fail_closed": true,
        "error": err.message,
        "error_code": err.code
    })
}

fn is_fail_closed_config(cfg: &Value) -> bool {
    cfg.get("fail_closed").and_then(Value::as_bool) == Some(true) || cfg.get("error").is_some()
}

/// Windows briefly refuses to open or replace a file while a concurrent reader or antivirus
/// scanner holds a handle.
fn is_transient_io(e: &io::Error, path: &Path) -> bool {
    cfg!(windows)
        && (matches!(e.raw_os_error(), Some(32 | 33))
            || (e.kind() == io::ErrorKind::PermissionDenied && !path.is_dir()))
}

fn retry_io<T>(path: &Path, mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + IO_RETRY_TIMEOUT;
    let mut delay = Duration::from_millis(2);
    loop {
        match op() {
            Err(e) if is_transient_io(&e, path) && Instant::now() < deadline => {
                thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

fn corrupt_guards_err(path: &Path, detail: impl std::fmt::Display) -> CliError {
    CliError::validation(
        "GUARDS_FILE_CORRUPT",
        format!("Corrupt guards file '{}': {}.", path.display(), detail),
        CORRUPT_HINT,
        Some(json!({ "path": path.to_string_lossy() })),
    )
}

/// Load `guards.json` strictly (fail-closed).
///
/// - Missing file (`ErrorKind::NotFound`) -> `Ok(empty_guards_config())`.
/// - Existing file with I/O error or invalid/corrupt JSON -> `Err(CliError)`.
pub fn try_load_guards_config() -> Result<Value, CliError> {
    load_guards_from(&guards_file_path())
}

/// Load a guards registry from `path` strictly (fail-closed).
pub fn load_guards_from(path: &Path) -> Result<Value, CliError> {
    let raw = match retry_io(path, || fs::read_to_string(path)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(empty_guards_config()),
        Err(e) => {
            return Err(CliError::validation(
                "GUARDS_FILE_UNREADABLE",
                format!("Failed reading guards file '{}': {}.", path.display(), e),
                "Check read permissions on guards.json, inspect/fix it, or remove it explicitly.",
                Some(json!({ "path": path.to_string_lossy() })),
            ));
        }
    };

    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let parsed: Value = serde_json::from_str(text)
        .map_err(|e| corrupt_guards_err(path, format!("invalid JSON ({})", e)))?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| corrupt_guards_err(path, "expected a JSON object"))?;

    let mut base = empty_guards_config();
    for key in GUARD_KEYS {
        if let Some(val) = obj.get(key) {
            let arr = val.as_array().ok_or_else(|| {
                corrupt_guards_err(path, format!("'{}' must be a JSON array of strings", key))
            })?;
            if !arr.iter().all(Value::is_string) {
                return Err(corrupt_guards_err(
                    path,
                    format!("'{}' entries must all be strings", key),
                ));
            }
            base[key] = Value::Array(arr.clone());
        }
    }
    Ok(base)
}

/// Load `guards.json` for callers that need a `Value` snapshot (e.g. diagnostics or UI polling).
/// Fails closed if the file is corrupt or unreadable so `is_doc_guarded` blocks all targets.
pub fn load_guards_config() -> Value {
    load_guards_or_fail_closed(&guards_file_path())
}

fn load_guards_or_fail_closed(path: &Path) -> Value {
    match load_guards_from(path) {
        Ok(cfg) => cfg,
        Err(err) => fail_closed_guards_config(&err),
    }
}

pub fn save_guards_config(cfg: &Value) -> Result<(), String> {
    save_guards_to(&guards_file_path(), cfg).map_err(|e| e.message.clone())
}

fn save_guards_to(path: &Path, cfg: &Value) -> Result<(), CliError> {
    if is_fail_closed_config(cfg) {
        return Err(corrupt_guards_err(
            path,
            "refusing to overwrite guards.json with a fail-closed error state",
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                CliError::new(
                    EXIT_INTERNAL,
                    "GUARDS_FILE_WRITE_FAILED",
                    format!(
                        "Failed creating guards directory '{}': {}",
                        parent.display(),
                        e
                    ),
                )
            })?;
        }
    }

    let text = serde_json::to_string_pretty(cfg)
        .map_err(|e| CliError::new(EXIT_INTERNAL, "GUARDS_FILE_WRITE_FAILED", e.to_string()))?
        + "\n";
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("guards.json");
    let tmp = path.with_file_name(format!(
        ".{}.{}.{}.{}.tmp",
        file_name,
        std::process::id(),
        now_ms(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));

    let write_res = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| retry_io(path, || fs::rename(&tmp, path)));

    write_res.map_err(|e| {
        let _ = fs::remove_file(&tmp);
        CliError::new(
            EXIT_INTERNAL,
            "GUARDS_FILE_WRITE_FAILED",
            format!("Failed writing guards file '{}': {}", path.display(), e),
        )
        .with_hint("Check write permissions and available disk space for the bimmux data directory.")
        .with_context(json!({ "path": path.to_string_lossy() }))
    })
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

fn guard_list<'a>(cfg: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>, CliError> {
    cfg.get_mut(key)
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            CliError::validation(
                "GUARDS_FILE_CORRUPT",
                format!("Guard config has no '{}' list.", key),
                CORRUPT_HINT,
                Some(json!({ "key": key })),
            )
        })
}

pub fn try_lock_guard(
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
) -> Result<Value, CliError> {
    lock_guard_at(&guards_file_path(), doc_pattern, pid, revit_version)
}

pub fn lock_guard(
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
) -> Result<Value, String> {
    try_lock_guard(doc_pattern, pid, revit_version).map_err(|e| e.message.clone())
}

fn lock_guard_at(
    path: &Path,
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
) -> Result<Value, CliError> {
    let mut cfg = load_guards_from(path)?;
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

pub fn try_unlock_guard(
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
    all: bool,
) -> Result<Value, CliError> {
    unlock_guard_at(&guards_file_path(), doc_pattern, pid, revit_version, all)
}

pub fn unlock_guard(
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
    all: bool,
) -> Result<Value, String> {
    try_unlock_guard(doc_pattern, pid, revit_version, all).map_err(|e| e.message.clone())
}

fn unlock_guard_at(
    path: &Path,
    doc_pattern: Option<&str>,
    pid: Option<u32>,
    revit_version: Option<&str>,
    all: bool,
) -> Result<Value, CliError> {
    let cfg = if all {
        empty_guards_config()
    } else {
        let mut c = load_guards_from(path)?;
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
/// Fails closed if `cfg` carries a fail-closed error marker or is not a JSON object.
pub fn is_doc_guarded(
    cfg: &Value,
    pid: u32,
    revit_version: Option<&str>,
    active_doc: Option<&str>,
) -> bool {
    if !cfg.is_object() || is_fail_closed_config(cfg) {
        return true;
    }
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

/// Load `guards.json` strictly and check whether the target/document is guarded.
/// Fails closed with `Err(CliError)` if `guards.json` is corrupt or unreadable.
pub fn check_document_guard(
    pid: u32,
    revit_version: Option<&str>,
    active_doc: Option<&str>,
) -> Result<bool, CliError> {
    check_document_guard_at(&guards_file_path(), pid, revit_version, active_doc)
}

/// Load a guards file at `path` strictly and check whether the target/document is guarded.
pub fn check_document_guard_at(
    path: &Path,
    pid: u32,
    revit_version: Option<&str>,
    active_doc: Option<&str>,
) -> Result<bool, CliError> {
    let cfg = load_guards_from(path)?;
    Ok(is_doc_guarded(&cfg, pid, revit_version, active_doc))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A guards file in its own temp directory, so tests never touch the user's real guards.
    struct TempGuards(PathBuf);

    impl TempGuards {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "bimmux_guards_{}_{}_{}_{}",
                tag,
                std::process::id(),
                now_ms(),
                TMP_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            Self(dir.join("nested").join("guards.json"))
        }

        fn tmp_files(&self) -> Vec<PathBuf> {
            let Some(parent) = self.0.parent() else {
                return Vec::new();
            };
            let Ok(entries) = fs::read_dir(parent) else {
                return Vec::new();
            };
            entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(".tmp"))
                })
                .collect()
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
    fn missing_guards_file_loads_as_empty_lists() {
        let guards = TempGuards::new("missing");
        assert_eq!(load_guards_from(&guards.0).unwrap(), empty_guards_config());
        assert!(!check_document_guard_at(&guards.0, 42, Some("2026"), Some("SAMPLE_01")).unwrap());
        assert_eq!(load_guards_or_fail_closed(&guards.0), empty_guards_config());
    }

    #[test]
    fn corrupt_truncated_or_wrongly_typed_files_fail_closed() {
        let guards = TempGuards::new("corrupt");
        fs::create_dir_all(guards.0.parent().unwrap()).unwrap();

        for body in [
            "",
            "{ invalid json",
            "not json",
            "[1, 2]",
            "null",
            r#"{"read_only_docs": "PROD"}"#,
            r#"{"read_only_pids": null}"#,
            r#"{"read_only_versions": {}}"#,
            r#"{"read_only_docs": ["PROD_*", 123]}"#,
        ] {
            fs::write(&guards.0, body).unwrap();

            let err = load_guards_from(&guards.0).expect_err(body);
            assert_eq!(err.code, "GUARDS_FILE_CORRUPT", "{body}");
            assert!(
                err.message.contains("guards.json"),
                "error should name guards.json for {body}: {}",
                err.message
            );
            assert!(
                err.hint
                    .as_deref()
                    .is_some_and(|h| h.contains("guards.json")),
                "hint should mention guards.json for {body}"
            );

            let check_err =
                check_document_guard_at(&guards.0, 42, Some("2026"), Some("SAMPLE_01"))
                    .expect_err(body);
            assert_eq!(check_err.code, "GUARDS_FILE_CORRUPT", "{body}");
            assert!(check_err.message.contains("guards.json"), "{body}");

            let fallback = load_guards_or_fail_closed(&guards.0);
            assert!(
                is_doc_guarded(&fallback, 1, None, None),
                "infallible load must fail closed for {body}"
            );
            assert!(
                is_doc_guarded(&fallback, 1, Some("2026"), Some("sandbox")),
                "infallible load must fail closed for {body}"
            );
        }
    }

    #[test]
    fn unreadable_guards_path_fails_closed() {
        let guards = TempGuards::new("unreadable");
        // A directory at the guards.json path triggers a non-NotFound I/O error on read.
        fs::create_dir_all(&guards.0).unwrap();

        let err = load_guards_from(&guards.0).unwrap_err();
        assert_eq!(err.code, "GUARDS_FILE_UNREADABLE");
        assert!(err.message.contains("guards.json"));

        let check_err =
            check_document_guard_at(&guards.0, 1, Some("2026"), Some("SAMPLE_01")).unwrap_err();
        assert_eq!(check_err.code, "GUARDS_FILE_UNREADABLE");
        assert!(check_err.message.contains("guards.json"));

        let fallback = load_guards_or_fail_closed(&guards.0);
        assert!(is_doc_guarded(&fallback, 1, None, None));
    }

    #[test]
    fn lock_and_unlock_on_corrupt_file_fail_without_overwriting() {
        let guards = TempGuards::new("corrupt_lock");
        fs::create_dir_all(guards.0.parent().unwrap()).unwrap();
        let corrupt = r#"{"read_only_docs": ["SAMPLE_*""#;
        fs::write(&guards.0, corrupt).unwrap();

        let lock_err = lock_guard_at(&guards.0, Some("NEW_*"), None, None).unwrap_err();
        assert_eq!(lock_err.code, "GUARDS_FILE_CORRUPT");
        assert!(lock_err.message.contains("guards.json"));
        assert_eq!(
            fs::read_to_string(&guards.0).unwrap(),
            corrupt,
            "guard lock must not overwrite or truncate corrupt guards.json"
        );
        assert!(guards.tmp_files().is_empty());

        let unlock_err = unlock_guard_at(&guards.0, Some("SAMPLE_*"), None, None, false).unwrap_err();
        assert_eq!(unlock_err.code, "GUARDS_FILE_CORRUPT");
        assert!(unlock_err.message.contains("guards.json"));
        assert_eq!(
            fs::read_to_string(&guards.0).unwrap(),
            corrupt,
            "guard unlock without --all must not overwrite corrupt guards.json"
        );
        assert!(guards.tmp_files().is_empty());

        // Explicit reset via --all succeeds and replaces the corrupt file cleanly.
        let reset = unlock_guard_at(&guards.0, None, None, None, true).unwrap();
        assert_eq!(reset, empty_guards_config());
        assert_eq!(load_guards_from(&guards.0).unwrap(), empty_guards_config());
        assert!(guards.tmp_files().is_empty());
    }

    #[test]
    fn partial_valid_object_and_utf8_bom_load_cleanly() {
        let guards = TempGuards::new("partial_bom");
        fs::create_dir_all(guards.0.parent().unwrap()).unwrap();

        fs::write(&guards.0, "{}").unwrap();
        assert_eq!(load_guards_from(&guards.0).unwrap(), empty_guards_config());

        fs::write(&guards.0, "\u{feff}{\"read_only_docs\": [\"SAMPLE_*\"]}").unwrap();
        let cfg = load_guards_from(&guards.0).unwrap();
        assert_eq!(cfg["read_only_docs"], json!(["SAMPLE_*"]));
        assert_eq!(cfg["read_only_pids"], json!([]));
        assert_eq!(cfg["read_only_versions"], json!([]));
        assert!(check_document_guard_at(&guards.0, 1, None, Some("SAMPLE_01")).unwrap());
        assert!(!check_document_guard_at(&guards.0, 1, None, Some("sandbox")).unwrap());
    }

    #[test]
    fn atomic_write_cleans_up_tmp_file_on_rename_failure_and_refuses_fail_closed_cfg() {
        let guards = TempGuards::new("atomic_err");
        fs::create_dir_all(&guards.0).unwrap();

        let err = save_guards_to(&guards.0, &empty_guards_config()).unwrap_err();
        assert_eq!(err.code, "GUARDS_FILE_WRITE_FAILED");
        assert!(
            guards.tmp_files().is_empty(),
            "failed atomic write must clean up sibling .tmp files"
        );

        let sentinel = fail_closed_guards_config(&corrupt_guards_err(&guards.0, "test"));
        let sentinel_err = save_guards_to(&guards.0, &sentinel).unwrap_err();
        assert_eq!(sentinel_err.code, "GUARDS_FILE_CORRUPT");
    }

    #[test]
    fn lock_is_persisted_without_duplicates_and_unlock_removes_case_insensitively() {
        let guards = TempGuards::new("lock");
        lock_guard_at(&guards.0, Some(" PROD_* "), Some(42), Some("2026")).unwrap();
        assert!(guards.tmp_files().is_empty());

        let cfg = lock_guard_at(&guards.0, Some("prod_*"), Some(42), Some("2026")).unwrap();
        assert_eq!(cfg["read_only_docs"], json!(["PROD_*"]));
        assert_eq!(cfg["read_only_pids"], json!(["42"]));
        assert_eq!(cfg["read_only_versions"], json!(["2026"]));
        assert_eq!(load_guards_from(&guards.0).unwrap(), cfg);
        assert!(check_document_guard_at(&guards.0, 42, None, None).unwrap());
        assert!(check_document_guard_at(&guards.0, 1, Some("2026"), None).unwrap());
        assert!(check_document_guard_at(&guards.0, 1, Some("2024"), Some("prod_tower")).unwrap());
        assert!(!check_document_guard_at(&guards.0, 1, Some("2024"), Some("sandbox")).unwrap());
        assert!(guards.tmp_files().is_empty());

        let cfg = unlock_guard_at(&guards.0, Some("Prod_*"), Some(42), None, false).unwrap();
        assert_eq!(cfg["read_only_docs"], json!([]));
        assert_eq!(cfg["read_only_pids"], json!([]));
        assert_eq!(cfg["read_only_versions"], json!(["2026"]));
        assert_eq!(load_guards_from(&guards.0).unwrap(), cfg);
        assert!(!check_document_guard_at(&guards.0, 42, Some("2024"), Some("prod_tower")).unwrap());
        assert!(check_document_guard_at(&guards.0, 1, Some("2026"), None).unwrap());
        assert!(guards.tmp_files().is_empty());

        let cfg = unlock_guard_at(&guards.0, None, None, None, true).unwrap();
        assert_eq!(cfg, empty_guards_config());
        assert_eq!(load_guards_from(&guards.0).unwrap(), cfg);
        assert!(!check_document_guard_at(&guards.0, 1, Some("2026"), None).unwrap());
        assert!(guards.tmp_files().is_empty());
    }

    #[test]
    fn blank_patterns_are_ignored() {
        let guards = TempGuards::new("blank");
        let cfg = lock_guard_at(&guards.0, Some("   "), None, Some("")).unwrap();
        assert_eq!(cfg, empty_guards_config());
        assert!(guards.tmp_files().is_empty());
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
        assert!(is_doc_guarded(&Value::Null, 1, None, None));
    }
}
