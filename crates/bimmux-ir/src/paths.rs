//! Windows Registry, environment variable, and `PATH` auto-detection for
//! Autodesk Revit and McNeel Rhinoceros (`rhinocode.exe`) executables.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Strip the Windows verbatim prefix that `fs::canonicalize()` adds, so paths shown in UI and
/// passed to Revit `ShapeImporter` read `D:\dir` / `\\server\share` instead of `\\?\D:\dir`.
/// Verbatim forms with no plain equivalent (e.g. `\\?\Volume{guid}`) are returned unchanged.
pub fn clean_windows_path(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{}", rest));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        if rest.as_bytes().get(1) == Some(&b':') {
            return PathBuf::from(rest);
        }
    }
    p.to_path_buf()
}

/// Parse a `reg query <key> /v <value_name>` output block and return the string data
/// for `value_name` (or `(Default)` when `value_name` is empty).
pub fn parse_reg_query_value(stdout: &str, value_name: &str) -> Option<String> {
    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("HKEY_") || line.starts_with("End of search") {
            continue;
        }
        let Some((name, reg_type, data)) = split_reg_value_line(line) else {
            continue;
        };
        let name_matches = if value_name.is_empty() {
            name.eq_ignore_ascii_case("(Default)") || name.is_empty()
        } else {
            name.eq_ignore_ascii_case(value_name)
        };
        if !name_matches {
            continue;
        }
        let cleaned = data.trim().trim_matches('"');
        if cleaned.is_empty() {
            continue;
        }
        let resolved = if reg_type.eq_ignore_ascii_case("REG_EXPAND_SZ") {
            expand_windows_env_vars(cleaned)
        } else {
            cleaned.to_string()
        };
        if !resolved.is_empty() {
            return Some(resolved);
        }
    }
    None
}

/// Parse `reg query HKLM\...\Uninstall /s ...` output into `(subkey, DisplayName)` matches
/// and extract `InstallLocation` (or `DisplayIcon` directory) for a matching product name.
pub fn parse_uninstall_install_location(stdout: &str, display_name_needle: &str) -> Option<String> {
    let needle = display_name_needle.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return None;
    }

    let mut cur_display_name: Option<String> = None;
    let mut cur_install_loc: Option<String> = None;
    let mut cur_display_icon: Option<String> = None;

    let flush_section = |dn: &Option<String>, loc: &Option<String>, icon: &Option<String>| -> Option<String> {
        let name = dn.as_deref()?.trim();
        let lower = name.to_ascii_lowercase();
        if !is_primary_product_display_name(&lower, &needle) {
            return None;
        }
        if let Some(l) = loc.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(l.to_string());
        }
        if let Some(ic) = icon.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let stripped = ic.split(',').next().unwrap_or(ic).trim().trim_matches('"');
            if !stripped.is_empty() {
                return Some(stripped.to_string());
            }
        }
        None
    };

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("End of search") {
            continue;
        }
        if line.starts_with("HKEY_") {
            if let Some(found) = flush_section(&cur_display_name, &cur_install_loc, &cur_display_icon) {
                return Some(found);
            }
            cur_display_name = None;
            cur_install_loc = None;
            cur_display_icon = None;
            continue;
        }
        let Some((name, reg_type, data)) = split_reg_value_line(line) else {
            continue;
        };
        let cleaned = data.trim().trim_matches('"');
        if cleaned.is_empty() {
            continue;
        }
        let val = if reg_type.eq_ignore_ascii_case("REG_EXPAND_SZ") {
            expand_windows_env_vars(cleaned)
        } else {
            cleaned.to_string()
        };
        if name.eq_ignore_ascii_case("DisplayName") {
            cur_display_name = Some(val);
        } else if name.eq_ignore_ascii_case("InstallLocation") {
            cur_install_loc = Some(val);
        } else if name.eq_ignore_ascii_case("DisplayIcon") {
            cur_display_icon = Some(val);
        }
    }

    flush_section(&cur_display_name, &cur_install_loc, &cur_display_icon)
}

/// Extract subkey paths from a `reg query ... /s /f "<needle>" /d` search whose
/// matched `DisplayName` corresponds to the primary product (skipping add-ons like
/// `eTransmit for Autodesk Revit ...`, `Batch Print for ...`, `Worksharing Monitor ...`).
pub fn parse_matching_uninstall_subkeys(stdout: &str, display_name_needle: &str) -> Vec<String> {
    let needle = display_name_needle.trim().to_ascii_lowercase();
    let mut keys = Vec::new();
    let mut current_key: Option<String> = None;

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("End of search") {
            continue;
        }
        if line.starts_with("HKEY_") {
            current_key = Some(line.to_string());
            continue;
        }
        if let Some((name, _, data)) = split_reg_value_line(line) {
            if name.eq_ignore_ascii_case("DisplayName") {
                let lower = data.trim().trim_matches('"').to_ascii_lowercase();
                if is_primary_product_display_name(&lower, &needle) {
                    if let Some(ref k) = current_key {
                        if !keys.contains(k) {
                            keys.push(k.clone());
                        }
                    }
                }
            }
        }
    }
    keys
}

fn is_primary_product_display_name(display_name_lower: &str, needle_lower: &str) -> bool {
    if display_name_lower == needle_lower {
        return true;
    }
    // Accept e.g. "autodesk revit 2026" or "autodesk revit 2026 - english",
    // but reject companion tools like "etransmit for autodesk revit 2026" or "... update".
    if !display_name_lower.starts_with(needle_lower) {
        return false;
    }
    let rest = &display_name_lower[needle_lower.len()..];
    if rest.contains("update") || rest.contains("hotfix") || rest.contains("sdk") {
        return false;
    }
    rest.is_empty() || rest.starts_with(' ') || rest.starts_with('-')
}

fn split_reg_value_line(line: &str) -> Option<(&str, &str, &str)> {
    const REG_TYPES: &[&str] = &["REG_EXPAND_SZ", "REG_SZ", "REG_MULTI_SZ", "REG_DWORD"];
    for &rt in REG_TYPES {
        if let Some(idx) = line.find(rt) {
            let before = &line[..idx];
            let after = &line[idx + rt.len()..];
            let prev_ok = before.is_empty() || before.ends_with(char::is_whitespace);
            let next_ok = after.is_empty() || after.starts_with(char::is_whitespace);
            if prev_ok && next_ok {
                return Some((before.trim(), rt, after.trim()));
            }
        }
    }
    None
}

fn expand_windows_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == '%') {
                let var_name: String = chars[i + 1..i + 1 + end_rel].iter().collect();
                if !var_name.is_empty() {
                    if let Ok(val) = env::var(&var_name) {
                        out.push_str(&val);
                        i = i + 1 + end_rel + 1;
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

fn run_reg_query(args: &[&str]) -> Option<String> {
    let output = Command::new("reg").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).to_string())
}

fn reg_query_value(key: &str, value_name: &str) -> Option<String> {
    let stdout = if value_name.is_empty() {
        run_reg_query(&["query", key, "/ve"])?
    } else {
        run_reg_query(&["query", key, "/v", value_name])?
    };
    parse_reg_query_value(&stdout, value_name)
}

fn program_files_root() -> PathBuf {
    env::var("ProgramFiles")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
}

fn find_in_path(exe_name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join(exe_name);
            if cand.is_file() && !found.contains(&cand) {
                found.push(cand);
            }
        }
    }
    if found.is_empty() {
        if let Ok(out) = Command::new("where.exe").arg(exe_name).output() {
            if out.status.success() {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let p = PathBuf::from(line.trim());
                    if p.is_file() && !found.contains(&p) {
                        found.push(p);
                    }
                }
            }
        }
    }
    found
}

/// Candidate `Revit.exe` paths derived from a registry `InstallLocation` / `Path` value.
/// Handles direct exe paths, `...\Revit <year>\`, and Autodesk ODIS parent folders (`...\Autodesk`).
pub fn candidate_revit_exes_from_dir(raw: &str, year: &str) -> Vec<PathBuf> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Vec::new();
    }
    let p = PathBuf::from(trimmed);
    let mut out = Vec::new();
    if p.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("Revit.exe"))
        .unwrap_or(false)
    {
        out.push(p);
        return out;
    }
    out.push(p.join("Revit.exe"));
    out.push(p.join(format!("Revit {}", year)).join("Revit.exe"));
    out
}

/// Resolve an explicit Revit executable override from environment variables:
/// 1. `BIMMUX_REVIT_<YEAR>_EXE`
/// 2. `BIMMUX_REVIT_EXE`
pub fn revit_exe_from_env_with<F>(year: &str, get_env: F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    let year_key = format!("BIMMUX_REVIT_{}_EXE", year.trim());
    if let Some(v) = get_env(&year_key).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(v));
    }
    if let Some(v) = get_env("BIMMUX_REVIT_EXE")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(PathBuf::from(v));
    }
    None
}

/// Resolve an explicit Rhino / RhinoCode executable override from environment variables:
/// 1. `BIMMUX_RHINO_EXE`
/// 2. `BIMMUX_RHINOCODE_EXE`
pub fn rhino_exe_from_env_with<F>(get_env: F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    for key in ["BIMMUX_RHINO_EXE", "BIMMUX_RHINOCODE_EXE"] {
        if let Some(v) = get_env(key).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(&v);
            if p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("Rhino.exe"))
                .unwrap_or(false)
            {
                if let Some(parent) = p.parent() {
                    let sibling = parent.join("rhinocode.exe");
                    if sibling.exists() {
                        return Some(sibling);
                    }
                }
            }
            return Some(p);
        }
    }
    None
}

fn find_revit_exe_in_registry(year: &str) -> Option<PathBuf> {
    let direct_keys = [
        format!(r"HKLM\SOFTWARE\Autodesk\Revit\{}", year),
        format!(r"HKLM\SOFTWARE\Autodesk\Revit\Autodesk Revit {}", year),
    ];
    for key in &direct_keys {
        for val_name in ["InstallLocation", "Path"] {
            if let Some(raw) = reg_query_value(key, val_name) {
                for cand in candidate_revit_exes_from_dir(&raw, year) {
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }

    let needle = format!("Autodesk Revit {}", year);
    if let Some(search_out) = run_reg_query(&[
        "query",
        r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        "/s",
        "/f",
        &needle,
        "/d",
    ]) {
        for subkey in parse_matching_uninstall_subkeys(&search_out, &needle) {
            if let Some(sub_out) = run_reg_query(&["query", &subkey]) {
                if let Some(raw) = parse_uninstall_install_location(&sub_out, &needle) {
                    for cand in candidate_revit_exes_from_dir(&raw, year) {
                        if cand.is_file() {
                            return Some(cand);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Auto-detect `Revit.exe` for a given year (`"2024"`, `"2025"`, `"2026"`).
/// Resolution order:
/// 1. `BIMMUX_REVIT_<YEAR>_EXE` / `BIMMUX_REVIT_EXE` env override
/// 2. Windows Registry (`HKLM\SOFTWARE\Autodesk\Revit\...` & `Uninstall`)
/// 3. `PATH` (`Revit.exe` matching the year)
/// 4. `%ProgramFiles%\Autodesk\Revit <Year>\Revit.exe`
pub fn revit_exe_path(year: &str) -> PathBuf {
    if let Some(env_path) = revit_exe_from_env_with(year, |k| env::var(k).ok()) {
        return env_path;
    }
    if let Some(reg_path) = find_revit_exe_in_registry(year) {
        return reg_path;
    }
    let year_tag = format!("revit {}", year).to_ascii_lowercase();
    for cand in find_in_path("Revit.exe") {
        if cand.to_string_lossy().to_ascii_lowercase().contains(&year_tag) {
            return cand;
        }
    }
    program_files_root()
        .join("Autodesk")
        .join(format!("Revit {}", year))
        .join("Revit.exe")
}

/// Derive candidate `rhinocode.exe` paths from a registry path (either `...\System\`,
/// `...\Rhino 8\`, or `...\System\Rhino.exe`).
pub fn candidate_rhinocode_exes_from_reg(raw: &str) -> Vec<PathBuf> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Vec::new();
    }
    let p = PathBuf::from(trimmed);
    let mut out = Vec::new();
    if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
        if fname.eq_ignore_ascii_case("rhinocode.exe") {
            out.push(p);
            return out;
        }
        if fname.eq_ignore_ascii_case("Rhino.exe") {
            if let Some(parent) = p.parent() {
                out.push(parent.join("rhinocode.exe"));
            }
            return out;
        }
    }
    out.push(p.join("rhinocode.exe"));
    out.push(p.join("System").join("rhinocode.exe"));
    out
}

fn find_rhinocode_in_registry() -> Option<PathBuf> {
    let keys = [
        r"HKLM\SOFTWARE\McNeel\Rhinoceros\9.0\Install",
        r"HKLM\SOFTWARE\McNeel\Rhinoceros\8.0\Install",
    ];
    for key in keys {
        for val_name in ["Path", "InstallPath"] {
            if let Some(raw) = reg_query_value(key, val_name) {
                for cand in candidate_rhinocode_exes_from_reg(&raw) {
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }

    let app_paths_key = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\Rhino.exe";
    for val_name in ["", "Path"] {
        if let Some(raw) = reg_query_value(app_paths_key, val_name) {
            for cand in candidate_rhinocode_exes_from_reg(&raw) {
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

/// Auto-detect `rhinocode.exe` for Rhino 8/9.
/// Resolution order:
/// 1. `BIMMUX_RHINO_EXE` / `BIMMUX_RHINOCODE_EXE` env override
/// 2. Windows Registry (`HKLM\SOFTWARE\McNeel\Rhinoceros\9.0|8.0\Install`, `App Paths\Rhino.exe`)
/// 3. `PATH` (`rhinocode.exe`)
/// 4. `%ProgramFiles%\<Rhino 9|Rhino 9 WIP|Rhino 8>\System\rhinocode.exe`
pub fn find_rhinocode_exe() -> Option<PathBuf> {
    if let Some(env_path) = rhino_exe_from_env_with(|k| env::var(k).ok()) {
        return Some(env_path);
    }
    if let Some(reg_path) = find_rhinocode_in_registry() {
        return Some(reg_path);
    }
    if let Some(in_path) = find_in_path("rhinocode.exe").into_iter().next() {
        return Some(in_path);
    }
    let pf = program_files_root();
    for ver in ["Rhino 9", "Rhino 9 WIP", "Rhino 8"] {
        let cand = pf.join(ver).join("System").join("rhinocode.exe");
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Convert a path to an absolute string relative to the current working directory.
pub fn abs_path_string(p: &Path) -> String {
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        env::current_dir().unwrap_or_default().join(p)
    };
    joined.to_string_lossy().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn env_overrides_take_priority_for_revit_and_rhino() {
        let mut envs = HashMap::new();
        envs.insert("BIMMUX_REVIT_EXE", r"D:\Custom\RevitGeneric\Revit.exe");
        envs.insert("BIMMUX_REVIT_2026_EXE", r"E:\Apps\Revit 2026\Revit.exe");
        envs.insert("BIMMUX_RHINO_EXE", r"D:\Rhino 9\System\rhinocode.exe");

        let lookup = |k: &str| envs.get(k).map(|s| s.to_string());

        // Year-specific env var beats generic BIMMUX_REVIT_EXE
        assert_eq!(
            revit_exe_from_env_with("2026", lookup),
            Some(PathBuf::from(r"E:\Apps\Revit 2026\Revit.exe"))
        );
        // Generic BIMMUX_REVIT_EXE applies for other years
        assert_eq!(
            revit_exe_from_env_with("2024", lookup),
            Some(PathBuf::from(r"D:\Custom\RevitGeneric\Revit.exe"))
        );
        // Rhino override
        assert_eq!(
            rhino_exe_from_env_with(lookup),
            Some(PathBuf::from(r"D:\Rhino 9\System\rhinocode.exe"))
        );

        // Empty env returns None
        let empty = |_k: &str| None;
        assert_eq!(revit_exe_from_env_with("2026", empty), None);
        assert_eq!(rhino_exe_from_env_with(empty), None);
    }

    #[test]
    fn parses_reg_query_outputs_for_revit_and_rhino() {
        let revit_reg = r#"
HKEY_LOCAL_MACHINE\SOFTWARE\Autodesk\Revit\2026
    InstallLocation    REG_SZ    D:\Apps\Autodesk\Revit 2026\
"#;
        assert_eq!(
            parse_reg_query_value(revit_reg, "InstallLocation"),
            Some(r"D:\Apps\Autodesk\Revit 2026\".to_string())
        );

        let rhino_reg = r#"
HKEY_LOCAL_MACHINE\SOFTWARE\McNeel\Rhinoceros\8.0\Install
    Path    REG_SZ    D:\Program Files\Rhino 8\System\
"#;
        let path_val = parse_reg_query_value(rhino_reg, "Path").expect("rhino Path");
        assert_eq!(path_val, r"D:\Program Files\Rhino 8\System\");
        let cands = candidate_rhinocode_exes_from_reg(&path_val);
        assert_eq!(cands[0], PathBuf::from(r"D:\Program Files\Rhino 8\System\rhinocode.exe"));

        let app_paths = r#"
HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\Rhino.exe
    (Default)    REG_SZ    C:\Program Files\Rhino 8\System\Rhino.exe
    Path    REG_SZ
"#;
        let default_exe = parse_reg_query_value(app_paths, "").expect("default App Paths value");
        assert_eq!(default_exe, r"C:\Program Files\Rhino 8\System\Rhino.exe");
        assert_eq!(
            candidate_rhinocode_exes_from_reg(&default_exe),
            vec![PathBuf::from(r"C:\Program Files\Rhino 8\System\rhinocode.exe")]
        );
    }

    #[test]
    fn parses_uninstall_keys_and_ignores_revit_companion_addons() {
        let uninstall_search = r#"
HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{4477F08B-2601-0010-0000-9A09D8342600}
    DisplayName    REG_SZ    eTransmit for Autodesk Revit 2026

HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{8986CA21-EA9C-32F3-A1DB-C34BD2BDA7A5}
    DisplayName    REG_SZ    Autodesk Revit 2026

HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{FAAAF79E-E2A8-3F43-ADC0-9442F9FC9326}
    DisplayName    REG_SZ    Autodesk Revit 2026.1 Update
"#;
        let keys = parse_matching_uninstall_subkeys(uninstall_search, "Autodesk Revit 2026");
        assert_eq!(
            keys,
            vec![r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{8986CA21-EA9C-32F3-A1DB-C34BD2BDA7A5}"]
        );

        let subkey_dump = r#"
HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{8986CA21-EA9C-32F3-A1DB-C34BD2BDA7A5}
    DisplayName    REG_SZ    Autodesk Revit 2026
    InstallLocation    REG_SZ    D:\Autodesk
"#;
        let loc = parse_uninstall_install_location(subkey_dump, "Autodesk Revit 2026")
            .expect("should parse ODIS install location");
        assert_eq!(loc, r"D:\Autodesk");
        let exes = candidate_revit_exes_from_dir(&loc, "2026");
        assert!(exes.contains(&PathBuf::from(r"D:\Autodesk\Revit 2026\Revit.exe")));
    }
}
