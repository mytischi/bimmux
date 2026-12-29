//! Git-style external subcommand discovery (`bimmux <tool>` -> `bimmux-<tool>`).
//!
//! Resolution order:
//! 1. Same directory as the running `bimmux` executable (install bin dir)
//! 2. Each directory on `PATH`
//!
//! Only simple ASCII plugin names (`[A-Za-z0-9_-]`) are permitted so arbitrary paths can never
//! be executed via subcommand dispatch.

use bimmux_ir::errors::{CliError, EXIT_INTERNAL, EXIT_VALIDATION_OR_DIFF};
use serde_json::{json, Value};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn is_valid_plugin_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn candidate_filenames(subcmd: &str) -> Vec<String> {
    let base = format!("bimmux-{}", subcmd);
    if cfg!(windows) {
        vec![
            format!("{}.exe", base),
            format!("{}.cmd", base),
            format!("{}.bat", base),
            base,
        ]
    } else {
        vec![base]
    }
}

fn search_in_dir(dir: &Path, names: &[String]) -> Option<PathBuf> {
    for name in names {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Locate an external `bimmux-<subcmd>` executable in `extra_dirs` (or exe dir) and `PATH`.
pub fn find_external_plugin_in(subcmd: &str, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    if !is_valid_plugin_name(subcmd) {
        return None;
    }
    let names = candidate_filenames(subcmd);
    for dir in search_dirs {
        if let Some(hit) = search_in_dir(dir, &names) {
            return Some(hit);
        }
    }
    None
}

pub fn find_external_plugin(subcmd: &str) -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    if let Some(path_os) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path_os));
    }
    find_external_plugin_in(subcmd, &dirs)
}

pub fn run_external_plugin(raw_args: &[String], parent_json: bool) -> Result<u8, CliError> {
    let Some(subcmd) = raw_args.first() else {
        return Err(CliError::validation(
            "UNKNOWN_SUBCOMMAND",
            "No subcommand specified.",
            "Run 'bimmux --help' to list built-in commands.",
            None,
        ));
    };

    if !is_valid_plugin_name(subcmd) {
        return Err(CliError::validation(
            "UNKNOWN_SUBCOMMAND",
            format!("Invalid subcommand '{}'.", subcmd),
            "Run 'bimmux --help' to see available commands.",
            Some(json!({ "subcommand": subcmd })),
        ));
    }

    let Some(plugin_path) = find_external_plugin(subcmd) else {
        return Err(CliError::new(
            EXIT_VALIDATION_OR_DIFF,
            "UNKNOWN_SUBCOMMAND",
            format!(
                "Unknown subcommand '{}' (no 'bimmux-{}' plugin found in install dir or PATH).",
                subcmd, subcmd
            ),
        )
        .with_hint(format!(
            "Run 'bimmux --help' for built-in commands or install a 'bimmux-{}' plugin onto PATH.",
            subcmd
        ))
        .with_context(json!({
            "subcommand": subcmd,
            "expected_plugin": format!("bimmux-{}", subcmd)
        })));
    };

    let rest = &raw_args[1..];
    let mut cmd = if cfg!(windows)
        && plugin_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
    {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(&plugin_path).args(rest);
        c
    } else {
        let mut c = Command::new(&plugin_path);
        c.args(rest);
        c
    };
    if parent_json {
        cmd.env("BIMMUX_JSON", "1");
    }
    let status = cmd.status().map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "PLUGIN_EXEC_FAILED",
            format!(
                "Failed executing external plugin '{}': {}",
                plugin_path.display(),
                e
            ),
        )
    })?;

    Ok(status.code().unwrap_or(1).clamp(0, 255) as u8)
}

/// Build argv for `bimmux-bimcraft read <path> ...`.
pub fn build_bimcraft_read_args(path: &Path, include_drawings: bool) -> Vec<String> {
    let mut args = vec![
        "read".to_string(),
        path.to_string_lossy().to_string(),
        "--no-auto-map".to_string(),
        "--origin".to_string(),
        "internal".to_string(),
    ];
    if include_drawings {
        args.push("--drawings".to_string());
    }
    args
}

/// Convert a `.bimc`/`.bimcraft` file to Scene/BIM IR v0.3/v0.4 JSON via the external `bimmux-bimcraft` plugin.
pub fn read_bimcraft_via_plugin_with_options(
    path: &Path,
    include_drawings: bool,
) -> Result<Value, CliError> {
    let Some(plugin_path) = find_external_plugin("bimcraft") else {
        return Err(CliError::new(
            EXIT_INTERNAL,
            "PLUGIN_NOT_FOUND",
            "External plugin 'bimmux-bimcraft' is required to read .bimc files.",
        )
        .with_hint("Install or build 'bimmux-bimcraft' into the same bin directory as 'bimmux' or onto PATH."));
    };
    let args = build_bimcraft_read_args(path, include_drawings);
    let mut cmd = if cfg!(windows)
        && plugin_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
    {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(&plugin_path).args(&args);
        c
    } else {
        let mut c = Command::new(&plugin_path);
        c.args(&args);
        c
    };
    let out = cmd.output().map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "PLUGIN_EXEC_FAILED",
            format!("Failed executing '{}': {}", plugin_path.display(), e),
        )
    })?;
    if !out.status.success() {
        let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let out_txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Err(CliError::new(
            EXIT_INTERNAL,
            "BIMCRAFT_READ_FAILED",
            format!(
                "bimmux-bimcraft read failed ({}): {}",
                out.status,
                if !err_txt.is_empty() { err_txt } else { out_txt }
            ),
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "BIMCRAFT_INVALID_JSON",
            format!("bimmux-bimcraft emitted invalid JSON: {}", e),
        )
    })
}

/// Convert a `.bimc`/`.bimcraft` file to Scene/BIM IR v0.3 JSON via the external `bimmux-bimcraft` plugin.
pub fn read_bimcraft_via_plugin(path: &Path) -> Result<Value, CliError> {
    read_bimcraft_via_plugin_with_options(path, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn rejects_path_traversal_and_resolves_install_dir_first() {
        assert!(!is_valid_plugin_name("../evil"));
        assert!(!is_valid_plugin_name("a/b"));
        assert!(!is_valid_plugin_name(""));
        assert!(is_valid_plugin_name("rhino"));
        assert!(is_valid_plugin_name("my_studio-check"));

        let tmp = env::temp_dir().join(format!("bimmux_plugin_test_{}", std::process::id()));
        let dir_a = tmp.join("a");
        let dir_b = tmp.join("b");
        fs::create_dir_all(&dir_a).unwrap();
        fs::create_dir_all(&dir_b).unwrap();

        let ext = if cfg!(windows) { ".cmd" } else { "" };
        let fa = dir_a.join(format!("bimmux-demo{}", ext));
        let fb = dir_b.join(format!("bimmux-demo{}", ext));
        fs::write(&fa, "@echo a\n").unwrap();
        fs::write(&fb, "@echo b\n").unwrap();

        let hit = find_external_plugin_in("demo", &[dir_a.clone(), dir_b.clone()]).unwrap();
        assert_eq!(hit, fa);
        assert!(find_external_plugin_in("nonexistent_xyz", &[dir_a, dir_b]).is_none());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bimcraft_read_args_forward_drawings_flag_when_enabled() {
        let p = Path::new("sample_house.bimc");
        let without = build_bimcraft_read_args(p, false);
        assert_eq!(
            without,
            vec![
                "read",
                "sample_house.bimc",
                "--no-auto-map",
                "--origin",
                "internal"
            ]
        );
        assert!(!without.contains(&"--drawings".to_string()));

        let with = build_bimcraft_read_args(p, true);
        assert_eq!(
            with,
            vec![
                "read",
                "sample_house.bimc",
                "--no-auto-map",
                "--origin",
                "internal",
                "--drawings"
            ]
        );
    }
}
