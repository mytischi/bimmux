//! Preflight validation for sync commands: shared parameters file resolution
//! and write-mode / read-only guard enforcement.

use crate::errors::{CliError, EXIT_REVIT_API};
use crate::{paths, pipe};
use bimmux_rpc::guards::{
    check_document_guard_at, guards_file_path, is_doc_guarded, load_guards_from,
};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) fn decode_shared_params_bytes(bytes: &[u8]) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        if !rest.len().is_multiple_of(2) {
            return None;
        }
        let (chunks, _) = rest.as_chunks::<2>();
        let units: Vec<u16> = chunks
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16(&units).ok();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        if !rest.len().is_multiple_of(2) {
            return None;
        }
        let (chunks, _) = rest.as_chunks::<2>();
        let units: Vec<u16> = chunks
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return String::from_utf16(&units).ok();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(rest).ok().map(String::from);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        if !s.contains('\0') {
            return Some(s.to_string());
        }
    }
    // Fallback for BOM-less UTF-16 LE
    if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
        let odd_nulls = bytes.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
        if odd_nulls > bytes.len() / 6 {
            let (chunks, _) = bytes.as_chunks::<2>();
            let units: Vec<u16> = chunks
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            return String::from_utf16(&units).ok();
        }
    }
    None
}

pub(crate) fn is_valid_shared_params_text(text: &str) -> bool {
    let mut has_meta = false;
    let mut has_param = false;
    for raw_line in text.lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let first = cols.next().unwrap_or("").trim();
        if first.eq_ignore_ascii_case("*META") {
            has_meta = true;
        } else if first.eq_ignore_ascii_case("*PARAM") {
            let rest: Vec<&str> = cols.map(str::trim).collect();
            let has_guid = rest.iter().any(|c| c.eq_ignore_ascii_case("GUID"));
            let has_name = rest.iter().any(|c| c.eq_ignore_ascii_case("NAME"));
            let has_type = rest.iter().any(|c| c.eq_ignore_ascii_case("DATATYPE"));
            if has_guid && has_name && has_type {
                has_param = true;
            }
        }
        if has_meta && has_param {
            return true;
        }
    }
    false
}

pub(crate) fn validate_shared_params_file(path: &Path) -> Result<String, CliError> {
    let abs_path = fs::canonicalize(path)
        .map(|p| paths::clean_windows_path(&p))
        .unwrap_or_else(|_| paths::clean_windows_path(Path::new(&paths::abs_path_string(path))));
    let abs_str = abs_path.to_string_lossy().to_string();

    if !abs_path.is_file() {
        return Err(CliError::validation(
            "SHARED_PARAMS_NOT_FOUND",
            format!("Shared parameter file not found: '{}'.", abs_str),
            "Pass an existing Revit shared parameter .txt file to --shared-params or fix shared_params in .bimmux/project.yaml.",
            Some(json!({ "path": abs_str })),
        ));
    }

    let bytes = fs::read(&abs_path).map_err(|e| {
        CliError::validation(
            "SHARED_PARAMS_READ_ERROR",
            format!("Failed reading shared parameter file '{}': {}", abs_str, e),
            "Check file read permissions for the --shared-params path.",
            Some(json!({ "path": abs_str })),
        )
    })?;

    let text = decode_shared_params_bytes(&bytes).ok_or_else(|| {
        CliError::validation(
            "INVALID_SHARED_PARAMS_FILE",
            format!("'{}' is not a readable UTF-16 or UTF-8 Revit shared parameter file.", abs_str),
            "Save the shared parameter file from Revit as UTF-16 LE (with BOM) or UTF-8 text.",
            Some(json!({ "path": abs_str })),
        )
    })?;

    if !is_valid_shared_params_text(&text) {
        return Err(CliError::validation(
            "INVALID_SHARED_PARAMS_FILE",
            format!("'{}' is not a Revit shared parameter file (missing *META / *PARAM headers).", abs_str),
            "Pass a tab-separated Revit shared parameter .txt file containing *META, *GROUP, and *PARAM sections.",
            Some(json!({ "path": abs_str })),
        ));
    }

    Ok(abs_str)
}

pub(crate) fn resolve_and_validate_shared_params(
    cli_override: Option<&Path>,
    hint_dir: Option<&Path>,
) -> Result<Option<String>, CliError> {
    if let Some(p) = cli_override {
        return validate_shared_params_file(p).map(Some);
    }

    let start = hint_dir
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok());
    if let Some(start_path) = start {
        if let Some(ws) = bimmux_workspace::config::discover_workspace(&start_path)? {
            if let Some(raw) = ws
                .project
                .shared_params
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let cand = Path::new(raw);
                let resolved = if cand.is_absolute() {
                    cand.to_path_buf()
                } else {
                    ws.root.join(cand)
                };
                return validate_shared_params_file(&resolved).map(Some);
            }
        }
    }

    Ok(None)
}

/// Refuse to write to Revit when the `.bimmux/project.yaml` around the input or around the
/// current directory does not say `target.mode: writable`.
pub(crate) fn enforce_project_write_mode(
    input_dir: Option<&Path>,
    operation: &str,
) -> Result<(), CliError> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let starts: Vec<&Path> = input_dir.into_iter().chain([cwd.as_path()]).collect();
    let Some(block) = bimmux_workspace::config::find_target_write_block(&starts)? else {
        return Ok(());
    };
    let path = block.project_path.to_string_lossy().to_string();
    Err(CliError::new(
        EXIT_REVIT_API,
        "READ_ONLY_GUARD",
        format!(
            "'{}' is blocked: '{}' sets target.mode: {}.",
            operation, path, block.mode
        ),
    )
    .with_hint(format!(
        "If the project owner allows writing to Revit, set 'mode: writable' under 'target:' in '{}'. \
         'plan', 'pull', 'verify' and 'export' work without it.",
        path
    ))
    .with_context(json!({ "project_path": path, "target_mode": block.mode })))
}

fn read_only_guard_err(
    guards_path: &Path,
    operation: &str,
    pid: Option<u32>,
    revit_version: Option<&str>,
    document: Option<&str>,
) -> CliError {
    let mut ctx = Map::new();
    ctx.insert(
        "guards_path".into(),
        Value::String(guards_path.to_string_lossy().to_string()),
    );
    if let Some(p) = pid {
        ctx.insert("pid".into(), json!(p));
    }
    if let Some(v) = revit_version {
        ctx.insert("revit_version".into(), Value::String(v.to_string()));
    }
    if let Some(d) = document {
        ctx.insert("document".into(), Value::String(d.to_string()));
    }
    let subject = match (document, pid, revit_version) {
        (Some(d), _, _) => format!("document '{}'", d),
        (None, Some(p), _) => format!("Revit PID {}", p),
        (None, None, Some(v)) => format!("Revit {}", v),
        (None, None, None) => "target".to_string(),
    };
    CliError::new(
        EXIT_REVIT_API,
        "READ_ONLY_GUARD",
        format!(
            "'{}' is blocked: {} is locked read-only by '{}'.",
            operation,
            subject,
            guards_path.display()
        ),
    )
    .with_hint(
        "Run 'bimmux guard status' to inspect active rules or 'bimmux guard unlock' to allow writes. Read-only commands (info, pull, plan, export, capture --view active) remain allowed.",
    )
    .with_context(Value::Object(ctx))
}

/// Strictly validate `guards.json` (fail-closed) before a mutating CLI operation, and block
/// early if `expected_doc` already matches an active `read_only_docs` rule.
pub(crate) fn enforce_guards_preflight(
    expected_doc: Option<&str>,
    operation: &str,
) -> Result<(), CliError> {
    enforce_guards_preflight_at(&guards_file_path(), expected_doc, operation)
}

pub(crate) fn enforce_guards_preflight_at(
    guards_path: &Path,
    expected_doc: Option<&str>,
    operation: &str,
) -> Result<(), CliError> {
    let cfg = load_guards_from(guards_path)?;
    if let Some(doc) = expected_doc.map(str::trim).filter(|s| !s.is_empty()) {
        let docs_only = json!({
            "read_only_docs": cfg["read_only_docs"],
            "read_only_pids": [],
            "read_only_versions": []
        });
        if is_doc_guarded(&docs_only, 0, None, Some(doc)) {
            return Err(read_only_guard_err(
                guards_path,
                operation,
                None,
                None,
                Some(doc),
            ));
        }
    }
    Ok(())
}

/// Strictly validate `guards.json` (fail-closed) against a resolved live Revit target and
/// refuse mutating RPCs if the target's PID, Revit version, active document, or `--doc` is locked.
pub(crate) fn enforce_guards_for_target(
    target: &pipe::LiveTarget,
    expected_doc: Option<&str>,
    operation: &str,
) -> Result<(), CliError> {
    enforce_guards_for_target_at(&guards_file_path(), target, expected_doc, operation)
}

pub(crate) fn enforce_guards_for_target_at(
    guards_path: &Path,
    target: &pipe::LiveTarget,
    expected_doc: Option<&str>,
    operation: &str,
) -> Result<(), CliError> {
    let pid = target.meta.pid;
    let ver = target.meta.revit_version.as_deref();
    let active_doc = target
        .live_active_document
        .as_deref()
        .or(target.meta.active_document.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if check_document_guard_at(guards_path, pid, ver, active_doc)? {
        return Err(read_only_guard_err(
            guards_path,
            operation,
            Some(pid),
            ver,
            active_doc,
        ));
    }
    if let Some(doc) = expected_doc.map(str::trim).filter(|s| !s.is_empty()) {
        if active_doc != Some(doc) && check_document_guard_at(guards_path, pid, ver, Some(doc))? {
            return Err(read_only_guard_err(
                guards_path,
                operation,
                Some(pid),
                ver,
                Some(doc),
            ));
        }
    }
    Ok(())
}
