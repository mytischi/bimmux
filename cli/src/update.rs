use crate::errors::{bimmux_data_dir, CliError, EXIT_INTERNAL, EXIT_OK, EXIT_PARTIAL};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_REPO: &str = "mytischi/bimmux";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CACHE_TTL_SECS: u64 = 24 * 60 * 60;
const REVIT_YEARS: [&str; 3] = ["2024", "2025", "2026"];
const CANONICAL_SKILL_MD: &str = include_str!("../../skill/SKILL.md");
const CANONICAL_WORKFLOW_DOC: &str = include_str!("../../docs/building-modeling-workflow.md");
const CANONICAL_CAD_DOC: &str = include_str!("../../docs/agent-cad-guideline.md");
const SKILL_DOC_FILES: [(&str, &str); 2] = [
    ("building-modeling-workflow.md", CANONICAL_WORKFLOW_DOC),
    ("agent-cad-guideline.md", CANONICAL_CAD_DOC),
];

#[derive(Args, Debug, Clone)]
pub struct UpdateArgs {
    /// Only check for a newer release without downloading or modifying files
    #[arg(long)]
    pub check: bool,

    /// Install a specific release version or tag (e.g. 0.2.0 or v0.2.0)
    #[arg(long)]
    pub version: Option<String>,

    /// Update from a local release ZIP archive (offline / air-gapped mode)
    #[arg(long)]
    pub from: Option<PathBuf>,

    /// Optional expected SHA-256 hex digest when updating via --from
    #[arg(long)]
    pub sha256: Option<String>,

    /// Reinstall even if the current version is already up to date
    #[arg(long)]
    pub force: bool,

    /// Only apply previously staged Revit daemon DLL updates (when Revit has been closed)
    #[arg(long)]
    pub apply_pending: bool,

    /// Override installation root directory (defaults to current bimmux install dir or %LOCALAPPDATA%\bimmux)
    #[arg(long)]
    pub install_dir: Option<PathBuf>,

    /// Override GitHub repository in owner/name form (defaults to mytischi/bimmux or BIMMUX_REPO)
    #[arg(long)]
    pub repo: Option<String>,

    /// Skip updating Revit add-in DLLs and manifests
    #[arg(long)]
    pub skip_revit: bool,

    /// Skip updating SketchUp live Ruby bridge
    #[arg(long)]
    pub skip_sketchup: bool,

    /// Skip updating Python shims and bimmux_py path
    #[arg(long)]
    pub skip_python: bool,

    /// Skip updating agent SKILL.md
    #[arg(long)]
    pub skip_skill: bool,

    /// Do not modify User PATH
    #[arg(long)]
    pub no_modify_path: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        if trimmed.is_empty() {
            return None;
        }
        let main_and_build = trimmed.split('+').next().unwrap_or(trimmed);
        let mut parts_pre = main_and_build.splitn(2, '-');
        let core = parts_pre.next()?;
        let pre = parts_pre.next().filter(|s| !s.is_empty()).map(|s| s.to_string());
        let nums: Vec<&str> = core.split('.').collect();
        if nums.len() < 2 || nums.len() > 4 {
            return None;
        }
        let major = nums[0].parse::<u64>().ok()?;
        let minor = nums[1].parse::<u64>().ok()?;
        let patch = if nums.len() >= 3 {
            nums[2].parse::<u64>().ok()?
        } else {
            0
        };
        if nums.len() == 4 {
            // Accept 4-part .NET assembly versions (e.g. 0.8.5.0) if numeric
            nums[3].parse::<u64>().ok()?;
        }
        Some(Self { major, minor, patch, pre })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater, // release > prerelease
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    match (SemVer::parse(candidate), SemVer::parse(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => candidate.trim().trim_start_matches(['v', 'V']) != current.trim().trim_start_matches(['v', 'V']),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckCache {
    pub repo: String,
    pub checked_at_unix: u64,
    pub latest_version: String,
    pub tag_name: String,
    pub release_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheckStatus {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub release_url: Option<String>,
    pub from_cache: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PendingRevitReport {
    pub applied: Vec<String>,
    pub still_pending: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IrVersionWarning {
    pub code: String,
    pub tool: String,
    pub ir_version: String,
    pub cli_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon_version: Option<String>,
    pub message: String,
    pub hint: String,
}

/// Returns true when `source.tool` belongs to a bimmux converter that shares bimmux release versioning.
/// Third-party tools with their own versioning scheme return false so they never trigger false warnings.
pub fn uses_bimmux_versioning(tool: &str) -> bool {
    let t = tool.trim().to_ascii_lowercase();
    if t.is_empty() {
        return false;
    }
    t == "bimmux"
        || t.starts_with("bimmux-")
        || t.starts_with("bimmux ")
        || t == "bimcraft"
        || t == "sketchup"
}

/// Warn when an IR document produced by a bimmux converter is older than the running CLI or Revit add-in.
/// Returns `None` if `source.version` is missing, unparseable, up-to-date/newer, or from a tool with its own versioning.
pub fn check_ir_source_version(
    ir_doc: &Value,
    cli_version: &str,
    daemon_version: Option<&str>,
) -> Option<IrVersionWarning> {
    let source = ir_doc.get("source")?.as_object()?;
    let raw_ir_ver = source.get("version").and_then(Value::as_str)?.trim();
    if raw_ir_ver.is_empty() {
        return None;
    }
    let tool = source
        .get("tool")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !uses_bimmux_versioning(tool) {
        return None;
    }
    let ir_ver = SemVer::parse(raw_ir_ver)?;
    let cli_ver = SemVer::parse(cli_version);
    let daemon_ver = daemon_version
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(SemVer::parse);

    let older_than_cli = cli_ver.as_ref().is_some_and(|cv| ir_ver < *cv);
    let older_than_daemon = daemon_ver.as_ref().is_some_and(|dv| ir_ver < *dv);
    if !older_than_cli && !older_than_daemon {
        return None;
    }

    let daemon_clean = daemon_version
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let message = match (older_than_cli, older_than_daemon, daemon_clean.as_deref()) {
        (true, true, Some(dv)) => format!(
            "IR was produced by {} v{}, which is older than bimmux CLI v{} and Revit add-in v{}.",
            tool, raw_ir_ver, cli_version, dv
        ),
        (true, _, _) => format!(
            "IR was produced by {} v{}, which is older than bimmux CLI v{}.",
            tool, raw_ir_ver, cli_version
        ),
        (false, true, Some(dv)) => format!(
            "IR was produced by {} v{}, which is older than Revit add-in v{}.",
            tool, raw_ir_ver, dv
        ),
        _ => return None,
    };

    Some(IrVersionWarning {
        code: "STALE_CONVERTER_VERSION".to_string(),
        tool: tool.to_string(),
        ir_version: raw_ir_ver.to_string(),
        cli_version: cli_version.to_string(),
        daemon_version: daemon_clean,
        message,
        hint: "Re-generate the IR with the current converter or run 'bimmux doctor' to check for older binaries in PATH.".to_string(),
    })
}

pub fn attach_ir_version_warning(resp: &mut Value, warn: &IrVersionWarning) {
    let entry = json!({
        "severity": "warn",
        "code": warn.code,
        "source": "version_check",
        "sync_key": "",
        "tool": warn.tool,
        "ir_version": warn.ir_version,
        "cli_version": warn.cli_version,
        "daemon_version": warn.daemon_version,
        "message": warn.message,
        "hint": warn.hint
    });
    if let Some(obj) = resp.as_object_mut() {
        let arr = obj
            .entry("warnings".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if !arr.is_array() {
            *arr = Value::Array(Vec::new());
        }
        if let Some(list) = arr.as_array_mut() {
            list.push(entry);
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredBinary {
    pub name: String,
    pub path: String,
    pub locations: Vec<String>,
    pub active_on_path: bool,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct BinaryVersionReport {
    pub binaries: Vec<DiscoveredBinary>,
    pub warnings: Vec<String>,
}

pub fn parse_cli_version_output(stdout: &str) -> Option<String> {
    let first_line = stdout.lines().find(|l| !l.trim().is_empty())?;
    for token in first_line.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')'));
        if SemVer::parse(cleaned).is_some() {
            return Some(cleaned.trim_start_matches(['v', 'V']).to_string());
        }
    }
    None
}

fn canonical_path_key(path: &Path) -> String {
    let p = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = p.to_string_lossy().to_string();
    let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

fn probe_binary_version(exe: &Path, current_exe_key: Option<&str>) -> Option<String> {
    if let Some(cur_key) = current_exe_key {
        if canonical_path_key(exe) == cur_key {
            return Some(CURRENT_VERSION.to_string());
        }
    }
    let out = Command::new(exe).arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_cli_version_output(&String::from_utf8_lossy(&out.stdout))
        .or_else(|| parse_cli_version_output(&String::from_utf8_lossy(&out.stderr)))
}

pub fn analyze_binary_versions(
    binaries: &[DiscoveredBinary],
    running_cli_version: &str,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut active_versions: std::collections::BTreeMap<String, (String, String)> =
        std::collections::BTreeMap::new();

    for tool_name in ["bimmux", "bimmux-bimcraft"] {
        let matches: Vec<&DiscoveredBinary> = binaries
            .iter()
            .filter(|b| b.name == tool_name)
            .collect();
        let mut distinct: Vec<(&str, &str)> = Vec::new();
        for b in &matches {
            if let Some(ref v) = b.version {
                if !distinct.iter().any(|(existing_v, _)| existing_v == v) {
                    distinct.push((v.as_str(), b.path.as_str()));
                }
                if b.active_on_path && !active_versions.contains_key(tool_name) {
                    active_versions.insert(tool_name.to_string(), (v.clone(), b.path.clone()));
                }
            }
        }
        if !active_versions.contains_key(tool_name) {
            if let Some(first) = matches.iter().find(|b| b.version.is_some()) {
                if let Some(ref v) = first.version {
                    active_versions.insert(tool_name.to_string(), (v.clone(), first.path.clone()));
                }
            }
        }
        if distinct.len() > 1 {
            let details: Vec<String> = matches
                .iter()
                .map(|b| {
                    format!(
                        "{} (v{}, {})",
                        b.path,
                        b.version.as_deref().unwrap_or("unknown"),
                        b.locations.join("+")
                    )
                })
                .collect();
            warnings.push(format!(
                "Multiple versions of '{}' found across PATH and app folder: {}",
                tool_name,
                details.join("; ")
            ));
        }
    }

    // Warn when bimmux and bimmux-bimcraft disagree on version
    let ref_bimmux = active_versions
        .get("bimmux")
        .map(|(v, p)| (v.as_str(), p.as_str()))
        .unwrap_or((running_cli_version, "current bimmux"));
    if let Some((bc_ver, bc_path)) = active_versions.get("bimmux-bimcraft") {
        if SemVer::parse(bc_ver) != SemVer::parse(ref_bimmux.0) {
            warnings.push(format!(
                "Version mismatch between bimmux (v{}, {}) and bimmux-bimcraft (v{}, {}).",
                ref_bimmux.0, ref_bimmux.1, bc_ver, bc_path
            ));
        }
    }

    // Also warn if the running bimmux differs from the active bimmux on PATH
    if let Some((path_ver, path_exe)) = active_versions.get("bimmux") {
        if SemVer::parse(path_ver) != SemVer::parse(running_cli_version) {
            warnings.push(format!(
                "Running bimmux v{}, but PATH resolves 'bimmux' to v{} ({}).",
                running_cli_version, path_ver, path_exe
            ));
        }
    }

    warnings
}

pub fn inspect_installed_binaries_in(
    path_dirs: &[PathBuf],
    app_bin_dirs: &[PathBuf],
    current_exe: Option<&Path>,
) -> BinaryVersionReport {
    let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
    let current_exe_key = current_exe.map(canonical_path_key);
    let mut binaries: Vec<DiscoveredBinary> = Vec::new();

    for tool_name in ["bimmux", "bimmux-bimcraft"] {
        let file_name = format!("{}{}", tool_name, exe_suffix);
        let mut seen_idx: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut first_on_path_seen = false;

        let mut record = |cand: PathBuf, loc: &str, from_path: bool| {
            if !cand.is_file() {
                return;
            }
            let key = canonical_path_key(&cand);
            if let Some(&idx) = seen_idx.get(&key) {
                let entry = &mut binaries[idx];
                if !entry.locations.iter().any(|l| l == loc) {
                    entry.locations.push(loc.to_string());
                }
                if from_path && !first_on_path_seen {
                    entry.active_on_path = true;
                    first_on_path_seen = true;
                }
            } else {
                let is_active = if from_path && !first_on_path_seen {
                    first_on_path_seen = true;
                    true
                } else {
                    false
                };
                let ver = probe_binary_version(&cand, current_exe_key.as_deref());
                let idx = binaries.len();
                binaries.push(DiscoveredBinary {
                    name: tool_name.to_string(),
                    path: cand.to_string_lossy().to_string(),
                    locations: vec![loc.to_string()],
                    active_on_path: is_active,
                    version: ver,
                });
                seen_idx.insert(key, idx);
            }
        };

        for dir in path_dirs {
            record(dir.join(&file_name), "PATH", true);
        }
        for dir in app_bin_dirs {
            record(dir.join(&file_name), "app", false);
        }
        if let Some(cur_dir) = current_exe.and_then(|p| p.parent()) {
            record(cur_dir.join(&file_name), "current", false);
        }
    }

    let warnings = analyze_binary_versions(&binaries, CURRENT_VERSION);
    BinaryVersionReport { binaries, warnings }
}

pub fn inspect_installed_binaries() -> BinaryVersionReport {
    let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let mut app_bin_dirs: Vec<PathBuf> = Vec::new();
    let resolved_bin = resolve_install_dir(None).join("bin");
    app_bin_dirs.push(resolved_bin.clone());
    let default_bin = bimmux_data_dir().join("bin");
    if canonical_path_key(&default_bin) != canonical_path_key(&resolved_bin) {
        app_bin_dirs.push(default_bin);
    }
    let current_exe = std::env::current_exe().ok();
    inspect_installed_binaries_in(&path_dirs, &app_bin_dirs, current_exe.as_deref())
}

pub fn print_binaries_human(report: &BinaryVersionReport) {
    if !report.binaries.is_empty() {
        println!("  Binaries     :");
        for b in &report.binaries {
            let ver = b.version.as_deref().unwrap_or("unknown");
            let active = if b.active_on_path { ", active on PATH" } else { "" };
            println!(
                "    {:<15} : v{} ({}{}) {}",
                b.name,
                ver,
                b.locations.join("+"),
                active,
                b.path
            );
        }
    }
    for w in &report.warnings {
        println!("  WARNING      : {}", w);
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillInstallStatus {
    pub host: String,
    pub host_present: bool,
    pub path: String,
    pub installed: bool,
    pub is_link: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_target: Option<String>,
    pub outdated: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

fn normalize_lf(s: &str) -> String {
    s.replace("\r\n", "\n")
}

fn is_reparse_or_symlink(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn check_docs_in_dir(docs_dir: &Path, label_prefix: &str, reasons: &mut Vec<String>) {
    for (name, canonical) in SKILL_DOC_FILES {
        let p = docs_dir.join(name);
        if !p.is_file() {
            reasons.push(format!("missing {}{}", label_prefix, name));
            continue;
        }
        match fs::read_to_string(&p) {
            Ok(actual) => {
                if normalize_lf(&actual) != normalize_lf(canonical) {
                    reasons.push(format!("outdated {}{}", label_prefix, name));
                }
            }
            Err(_) => {
                reasons.push(format!("unreadable {}{}", label_prefix, name));
            }
        }
    }
}

pub fn inspect_skill_at(host: &str, host_present: bool, skill_dir: &Path) -> SkillInstallStatus {
    let skill_md = skill_dir.join("SKILL.md");
    let dir_is_link = is_reparse_or_symlink(skill_dir);
    let file_is_link = is_reparse_or_symlink(&skill_md);
    let is_link = dir_is_link || file_is_link;
    let link_target = if dir_is_link {
        fs::read_link(skill_dir)
            .ok()
            .map(|p| p.to_string_lossy().to_string())
    } else if file_is_link {
        fs::read_link(&skill_md)
            .ok()
            .map(|p| p.to_string_lossy().to_string())
    } else {
        None
    };

    if !skill_md.is_file() {
        return SkillInstallStatus {
            host: host.to_string(),
            host_present,
            path: skill_md.to_string_lossy().to_string(),
            installed: false,
            is_link,
            link_target,
            outdated: false,
            status: if host_present {
                "not_installed".to_string()
            } else {
                "host_not_detected".to_string()
            },
            reasons: Vec::new(),
        };
    }

    let expected_raw = normalize_lf(CANONICAL_SKILL_MD);
    let expected_bundled = expected_raw.replace("](../docs/", "](docs/");
    let mut reasons = Vec::new();

    match fs::read_to_string(&skill_md) {
        Ok(raw_actual) => {
            let actual = normalize_lf(&raw_actual);
            if actual == expected_bundled {
                check_docs_in_dir(&skill_dir.join("docs"), "docs/", &mut reasons);
            } else if actual == expected_raw {
                // Only valid if ../docs/<file> resolves relative to the skill directory (e.g. direct repo/app link)
                let parent_docs = fs::canonicalize(skill_dir)
                    .ok()
                    .and_then(|p| p.parent().map(|pp| pp.join("docs")));
                if let Some(ref pdocs) = parent_docs {
                    let all_present = SKILL_DOC_FILES.iter().all(|(n, _)| pdocs.join(n).is_file());
                    if all_present {
                        check_docs_in_dir(pdocs, "../docs/", &mut reasons);
                    } else {
                        reasons.push("broken relative doc links (../docs/...)".to_string());
                    }
                } else {
                    reasons.push("broken relative doc links (../docs/...)".to_string());
                }
            } else {
                reasons.push(format!("SKILL.md differs from bimmux v{}", CURRENT_VERSION));
                if actual.contains("](../docs/") {
                    let parent_docs = skill_dir.parent().map(|p| p.join("docs"));
                    let ok = parent_docs
                        .as_ref()
                        .map(|d| SKILL_DOC_FILES.iter().all(|(n, _)| d.join(n).is_file()))
                        .unwrap_or(false);
                    if !ok {
                        reasons.push("broken relative doc links (../docs/...)".to_string());
                    }
                } else if actual.contains("](docs/") {
                    for (name, _) in SKILL_DOC_FILES {
                        if !skill_dir.join("docs").join(name).is_file() {
                            reasons.push(format!("missing docs/{}", name));
                        }
                    }
                }
            }
        }
        Err(e) => {
            reasons.push(format!("failed reading SKILL.md: {}", e));
        }
    }

    let outdated = !reasons.is_empty();
    SkillInstallStatus {
        host: host.to_string(),
        host_present,
        path: skill_md.to_string_lossy().to_string(),
        installed: true,
        is_link,
        link_target,
        outdated,
        status: if outdated {
            "outdated".to_string()
        } else {
            "up_to_date".to_string()
        },
        reasons,
    }
}

pub fn inspect_installed_skills_in(user_profile: &Path) -> Vec<SkillInstallStatus> {
    let agents_dir = user_profile.join(".agents").join("skills").join("bimmux");
    let claude_root = user_profile.join(".claude");
    let claude_dir = claude_root.join("skills").join("bimmux");
    vec![
        inspect_skill_at("agents", true, &agents_dir),
        inspect_skill_at("claude", claude_root.is_dir(), &claude_dir),
    ]
}

pub fn inspect_installed_skills() -> Vec<SkillInstallStatus> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    if home.trim().is_empty() {
        return Vec::new();
    }
    inspect_installed_skills_in(Path::new(&home))
}

pub fn print_skills_human(skills: &[SkillInstallStatus]) {
    if skills.is_empty() {
        return;
    }
    println!("  Skills       :");
    for s in skills {
        let link_note = if s.is_link {
            match &s.link_target {
                Some(t) => format!(" [link -> {}]", t),
                None => " [link]".to_string(),
            }
        } else {
            String::new()
        };
        let state = match s.status.as_str() {
            "up_to_date" => "up to date".to_string(),
            "outdated" => {
                if s.reasons.is_empty() {
                    "outdated -> run 'bimmux update'".to_string()
                } else {
                    format!("outdated ({}) -> run 'bimmux update'", s.reasons.join("; "))
                }
            }
            "not_installed" => "not installed".to_string(),
            _ => "not detected (~/.claude absent)".to_string(),
        };
        if s.installed {
            println!("    {:<6} : {}{} ({})", s.host, s.path, link_note, state);
        } else {
            println!("    {:<6} : {} ({})", s.host, state, s.path);
        }
    }
}

#[derive(Debug, Clone)]
struct ReleaseInfo {
    tag_name: String,
    version: String,
    release_url: String,
    zip_url: String,
    sha_url: Option<String>,
}

/// Best-effort cleanup of `<exe>.old` left behind by a prior in-place Windows self-update.
pub fn cleanup_stale_old_exe() {
    if let Ok(cur) = std::env::current_exe() {
        let old = old_exe_path(&cur);
        if old.exists() {
            let _ = fs::remove_file(&old);
        }
    }
}

fn old_exe_path(exe: &Path) -> PathBuf {
    let mut name = exe
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "bimmux.exe".into());
    name.push(".old");
    exe.with_file_name(name)
}

fn update_cache_path() -> PathBuf {
    bimmux_data_dir().join("update-check.json")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn default_repo(override_repo: Option<&str>) -> String {
    if let Some(r) = override_repo {
        let t = r.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(env_r) = std::env::var("BIMMUX_REPO") {
        let t = env_r.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    DEFAULT_REPO.to_string()
}

fn revit_addins_dll_paths(year: &str) -> Option<(PathBuf, PathBuf)> {
    let appdata = std::env::var("APPDATA").ok()?;
    if appdata.trim().is_empty() {
        return None;
    }
    let dir = PathBuf::from(appdata)
        .join("Autodesk")
        .join("Revit")
        .join("Addins")
        .join(year)
        .join("Bimmux");
    Some((
        dir.join("Bimmux.RevitDaemon.dll"),
        dir.join("Bimmux.RevitDaemon.dll.pending"),
    ))
}

/// Applies any staged `Bimmux.RevitDaemon.dll.pending` files whose Revit process is no longer locking them.
pub fn apply_pending_revit_dlls() -> PendingRevitReport {
    let mut report = PendingRevitReport::default();
    for year in REVIT_YEARS {
        let Some((dest, pending)) = revit_addins_dll_paths(year) else {
            continue;
        };
        if !pending.exists() {
            continue;
        }
        match fs::copy(&pending, &dest) {
            Ok(_) => {
                let _ = fs::remove_file(&pending);
                report.applied.push(year.to_string());
            }
            Err(_) => {
                report.still_pending.push(year.to_string());
            }
        }
    }
    report
}

pub fn list_pending_revit_years() -> Vec<String> {
    let mut years = Vec::new();
    for year in REVIT_YEARS {
        if let Some((_, pending)) = revit_addins_dll_paths(year) {
            if pending.exists() {
                years.push(year.to_string());
            }
        }
    }
    years
}

/// Non-intrusive 24h-cached version check for `bimmux doctor`. Never fails or blocks indefinitely.
pub fn cached_update_check(repo_override: Option<&str>, force_refresh: bool) -> UpdateCheckStatus {
    let repo = default_repo(repo_override);
    let disabled = std::env::var("BIMMUX_NO_UPDATE_CHECK")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);

    let cache_path = update_cache_path();
    let cached = fs::read_to_string(&cache_path)
        .ok()
        .and_then(|s| serde_json::from_str::<UpdateCheckCache>(&s).ok())
        .filter(|c| c.repo == repo);

    let now = now_unix_secs();
    if let Some(ref c) = cached {
        if disabled || (!force_refresh && now.saturating_sub(c.checked_at_unix) < CACHE_TTL_SECS) {
            return UpdateCheckStatus {
                current_version: CURRENT_VERSION.to_string(),
                latest_version: Some(c.latest_version.clone()),
                update_available: is_newer_version(&c.latest_version, CURRENT_VERSION),
                release_url: Some(c.release_url.clone()),
                from_cache: true,
                error: None,
            };
        }
    }

    if disabled {
        return UpdateCheckStatus {
            current_version: CURRENT_VERSION.to_string(),
            latest_version: None,
            update_available: false,
            release_url: None,
            from_cache: false,
            error: Some("disabled via BIMMUX_NO_UPDATE_CHECK".to_string()),
        };
    }

    match fetch_github_release(&repo, None, 4) {
        Ok(rel) => {
            save_update_cache(&repo, &rel);
            UpdateCheckStatus {
                current_version: CURRENT_VERSION.to_string(),
                latest_version: Some(rel.version.clone()),
                update_available: is_newer_version(&rel.version, CURRENT_VERSION),
                release_url: Some(rel.release_url),
                from_cache: false,
                error: None,
            }
        }
        Err(err) => {
            if let Some(c) = cached {
                UpdateCheckStatus {
                    current_version: CURRENT_VERSION.to_string(),
                    latest_version: Some(c.latest_version.clone()),
                    update_available: is_newer_version(&c.latest_version, CURRENT_VERSION),
                    release_url: Some(c.release_url),
                    from_cache: true,
                    error: Some(err),
                }
            } else {
                UpdateCheckStatus {
                    current_version: CURRENT_VERSION.to_string(),
                    latest_version: None,
                    update_available: false,
                    release_url: None,
                    from_cache: false,
                    error: Some(err),
                }
            }
        }
    }
}

fn save_update_cache(repo: &str, rel: &ReleaseInfo) {
    let path = update_cache_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let rec = UpdateCheckCache {
        repo: repo.to_string(),
        checked_at_unix: now_unix_secs(),
        latest_version: rel.version.clone(),
        tag_name: rel.tag_name.clone(),
        release_url: rel.release_url.clone(),
    };
    if let Ok(text) = serde_json::to_string_pretty(&rec) {
        let _ = fs::write(&path, text);
    }
}

fn fetch_text_http(url: &str, timeout_secs: u64) -> Result<String, String> {
    let ua = format!("bimmux/{}", CURRENT_VERSION);
    let max_time = timeout_secs.max(3).to_string();
    let connect_time = timeout_secs.clamp(2, 10).to_string();
    let out = Command::new("curl.exe")
        .args([
            "-fsSL",
            "--connect-timeout",
            &connect_time,
            "--max-time",
            &max_time,
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            &format!("User-Agent: {}", ua),
            url,
        ])
        .output();

    match out {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).to_string()),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            Err(if err.is_empty() {
                format!("HTTP request failed ({}) for {}", o.status, url)
            } else {
                err
            })
        }
        Err(_) => {
            // Fallback to Windows PowerShell Invoke-RestMethod if curl.exe is absent
            let escaped = url.replace('\'', "''");
            let script = format!(
                "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
                 (Invoke-WebRequest -Uri '{}' -Headers @{{'User-Agent'='{}';'Accept'='application/vnd.github+json'}} -TimeoutSec {} -UseBasicParsing).Content",
                escaped, ua, timeout_secs.max(5)
            );
            let ps = Command::new("powershell")
                .args(["-NoProfile", "-Command", &script])
                .output()
                .map_err(|e| format!("Failed running HTTP client: {}", e))?;
            if ps.status.success() {
                Ok(String::from_utf8_lossy(&ps.stdout).to_string())
            } else {
                Err(String::from_utf8_lossy(&ps.stderr).trim().to_string())
            }
        }
    }
}

fn download_file_http(url: &str, dest: &Path, timeout_secs: u64) -> Result<(), String> {
    let ua = format!("bimmux/{}", CURRENT_VERSION);
    let max_time = timeout_secs.max(15).to_string();
    let dest_str = dest.to_string_lossy().to_string();
    let out = Command::new("curl.exe")
        .args([
            "-fsSL",
            "--connect-timeout",
            "10",
            "--max-time",
            &max_time,
            "-H",
            &format!("User-Agent: {}", ua),
            "-o",
            &dest_str,
            url,
        ])
        .output();

    match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            Err(if err.is_empty() {
                format!("Download failed ({}) for {}", o.status, url)
            } else {
                err
            })
        }
        Err(_) => {
            let escaped_url = url.replace('\'', "''");
            let escaped_dest = dest_str.replace('\'', "''");
            let script = format!(
                "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
                 Invoke-WebRequest -Uri '{}' -OutFile '{}' -Headers @{{'User-Agent'='{}'}} -TimeoutSec {} -UseBasicParsing",
                escaped_url, escaped_dest, ua, timeout_secs.max(30)
            );
            let ps = Command::new("powershell")
                .args(["-NoProfile", "-Command", &script])
                .output()
                .map_err(|e| format!("Failed downloading '{}': {}", url, e))?;
            if ps.status.success() {
                Ok(())
            } else {
                Err(String::from_utf8_lossy(&ps.stderr).trim().to_string())
            }
        }
    }
}

fn fetch_github_release(repo: &str, version: Option<&str>, timeout_secs: u64) -> Result<ReleaseInfo, String> {
    let api_url = match version {
        Some(v) => {
            let tag = normalize_tag(v);
            format!("https://api.github.com/repos/{}/releases/tags/{}", repo, tag)
        }
        None => format!("https://api.github.com/repos/{}/releases/latest", repo),
    };

    let body = fetch_text_http(&api_url, timeout_secs)?;
    let doc: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Invalid GitHub release JSON: {}", e))?;

    let tag_name = doc["tag_name"]
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GitHub release response missing tag_name".to_string())?;
    let ver = tag_name.trim_start_matches(['v', 'V']).to_string();
    let release_url = doc["html_url"]
        .as_str()
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("https://github.com/{}/releases/tag/{}", repo, tag_name));

    let mut zip_url: Option<String> = None;
    let mut sha_url: Option<String> = None;
    if let Some(assets) = doc["assets"].as_array() {
        for a in assets {
            let name = a["name"].as_str().unwrap_or("");
            let dl = a["browser_download_url"].as_str().unwrap_or("");
            if dl.is_empty() {
                continue;
            }
            if name == "bimmux-windows-x64.zip" {
                zip_url = Some(dl.to_string());
            } else if name == "bimmux-windows-x64.zip.sha256" {
                sha_url = Some(dl.to_string());
            }
        }
        if zip_url.is_none() {
            for a in assets {
                let name = a["name"].as_str().unwrap_or("");
                let dl = a["browser_download_url"].as_str().unwrap_or("");
                if name.ends_with("-windows-x64.zip") && !dl.is_empty() {
                    zip_url = Some(dl.to_string());
                } else if name.ends_with("-windows-x64.zip.sha256") && !dl.is_empty() && sha_url.is_none() {
                    sha_url = Some(dl.to_string());
                }
            }
        }
    }

    let final_zip = zip_url.unwrap_or_else(|| {
        format!(
            "https://github.com/{}/releases/download/{}/bimmux-windows-x64.zip",
            repo, tag_name
        )
    });

    Ok(ReleaseInfo {
        tag_name,
        version: ver,
        release_url,
        zip_url: final_zip,
        sha_url,
    })
}

fn normalize_tag(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with('v') || t.starts_with('V') {
        format!("v{}", &t[1..])
    } else {
        format!("v{}", t)
    }
}

pub fn parse_sha256_text(text: &str) -> Option<String> {
    let token = text.split_whitespace().next()?.trim().to_ascii_lowercase();
    if token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(token)
    } else {
        None
    }
}

pub fn sha256_file_hex(path: &Path) -> io::Result<String> {
    let mut f = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{:02x}", b);
    }
    Ok(hex)
}

pub fn extract_zip_safe(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|e| format!("Failed opening archive: {}", e))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Invalid ZIP archive: {}", e))?;
    fs::create_dir_all(dest_dir).map_err(|e| format!("Failed creating extract dir: {}", e))?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("ZIP entry error: {}", e))?;
        let raw_name = entry
            .name()
            .map_err(|e| format!("Invalid ZIP entry name: {}", e))?
            .replace('\\', "/");
        let rel = Path::new(&raw_name);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        {
            return Err(format!("Refusing unsafe ZIP path entry: '{}'", raw_name));
        }

        let out_path = dest_dir.join(rel);
        if entry.is_dir() || raw_name.ends_with('/') {
            fs::create_dir_all(&out_path).map_err(|e| format!("Failed creating dir '{}': {}", out_path.display(), e))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("Failed creating parent '{}': {}", parent.display(), e))?;
            }
            let mut out_file = fs::File::create(&out_path)
                .map_err(|e| format!("Failed creating '{}': {}", out_path.display(), e))?;
            io::copy(&mut entry, &mut out_file)
                .map_err(|e| format!("Failed extracting '{}': {}", out_path.display(), e))?;
        }
    }
    Ok(())
}

pub fn find_bundle_root(extract_dir: &Path) -> Option<PathBuf> {
    if extract_dir.join("bin").join("bimmux.exe").exists() {
        return Some(extract_dir.to_path_buf());
    }
    let entries = fs::read_dir(extract_dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() && p.join("bin").join("bimmux.exe").exists() {
            return Some(p);
        }
    }
    None
}

fn resolve_install_dir(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    if let Ok(home) = std::env::var("BIMMUX_HOME") {
        let t = home.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            let is_bin = bin_dir
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("bin"))
                .unwrap_or(false);
            if is_bin {
                if let Some(root) = bin_dir.parent() {
                    if root.join("app").exists() || root.join("bin").exists() {
                        return root.to_path_buf();
                    }
                }
            }
        }
    }
    bimmux_data_dir()
}

/// Performs safe Windows self-swap: renames existing `dest_exe` to `.old` (valid even while running),
/// copies `new_exe` into `dest_exe`, and rolls back automatically if copying fails.
fn replace_binary_safely(new_exe: &Path, dest_exe: &Path) -> Result<(), String> {
    if let Some(parent) = dest_exe.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating '{}': {}", parent.display(), e))?;
    }

    let old_exe = old_exe_path(dest_exe);
    let mut moved_old = false;

    if dest_exe.exists() {
        if old_exe.exists() {
            let _ = fs::remove_file(&old_exe);
        }
        fs::rename(dest_exe, &old_exe).map_err(|e| {
            format!(
                "Failed staging previous executable '{}' -> '{}': {}",
                dest_exe.display(),
                old_exe.display(),
                e
            )
        })?;
        moved_old = true;
    }

    if let Err(copy_err) = fs::copy(new_exe, dest_exe) {
        if moved_old {
            let _ = fs::rename(&old_exe, dest_exe);
        }
        return Err(format!(
            "Failed copying new binary to '{}': {}",
            dest_exe.display(),
            copy_err
        ));
    }

    // If we were NOT running from dest_exe itself (e.g. sandbox --install-dir), clean up .old right away.
    let _ = fs::remove_file(&old_exe);
    Ok(())
}

pub fn run_update(args: &UpdateArgs, json_mode: bool) -> Result<u8, CliError> {
    let pending_before = apply_pending_revit_dlls();
    if args.apply_pending {
        let exit = if pending_before.still_pending.is_empty() {
            EXIT_OK
        } else {
            EXIT_PARTIAL
        };
        if json_mode {
            println!(
                "{}",
                json!({
                    "ok": pending_before.still_pending.is_empty(),
                    "action": "apply_pending",
                    "applied_revit_years": pending_before.applied,
                    "still_pending_revit_years": pending_before.still_pending
                })
            );
        } else {
            if !pending_before.applied.is_empty() {
                println!(
                    "Applied pending Revit daemon updates for: {}",
                    pending_before.applied.join(", ")
                );
            }
            if !pending_before.still_pending.is_empty() {
                eprintln!(
                    "Still locked by running Revit ({}): close Revit and re-run 'bimmux update --apply-pending'.",
                    pending_before.still_pending.join(", ")
                );
            } else if pending_before.applied.is_empty() {
                println!("No pending Revit daemon updates.");
            }
        }
        return Ok(exit);
    }

    let repo = default_repo(args.repo.as_deref());
    let install_dir = resolve_install_dir(args.install_dir.as_deref());

    // 1. Resolve release source: either local --from ZIP or GitHub Releases API
    let mut release_info: Option<ReleaseInfo> = None;
    if args.from.is_none() {
        let rel = fetch_github_release(&repo, args.version.as_deref(), 15).map_err(|e| {
            CliError::unreachable(
                "UPDATE_CHECK_FAILED",
                format!("Failed checking GitHub releases for '{}': {}", repo, e),
                "Check internet access or install from a local release ZIP via 'bimmux update --from bimmux-windows-x64.zip'.",
            )
        })?;
        if args.version.is_none() {
            save_update_cache(&repo, &rel);
        }
        let newer = is_newer_version(&rel.version, CURRENT_VERSION);

        if args.check {
            if json_mode {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "status": if newer { "update_available" } else { "up_to_date" },
                        "repo": repo,
                        "current_version": CURRENT_VERSION,
                        "latest_version": rel.version,
                        "tag_name": rel.tag_name,
                        "update_available": newer,
                        "release_url": rel.release_url,
                        "install_dir": install_dir.to_string_lossy(),
                        "applied_pending_revit_years": pending_before.applied,
                        "pending_revit_years": pending_before.still_pending
                    })
                );
            } else {
                if newer {
                    println!(
                        "Update available: bimmux v{} -> v{}",
                        CURRENT_VERSION, rel.version
                    );
                    println!("  release : {}", rel.release_url);
                    println!("  run     : bimmux update");
                } else {
                    println!(
                        "bimmux v{} is up to date (latest: v{}).",
                        CURRENT_VERSION, rel.version
                    );
                }
                if !pending_before.still_pending.is_empty() {
                    println!(
                        "  pending : Revit {} daemon DLL waiting for Revit restart",
                        pending_before.still_pending.join(", ")
                    );
                }
            }
            return Ok(EXIT_OK);
        }

        if !args.force && args.version.is_none() && !newer {
            if json_mode {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "status": "up_to_date",
                        "current_version": CURRENT_VERSION,
                        "latest_version": rel.version,
                        "release_url": rel.release_url,
                        "install_dir": install_dir.to_string_lossy(),
                        "applied_pending_revit_years": pending_before.applied,
                        "pending_revit_years": pending_before.still_pending
                    })
                );
            } else {
                println!(
                    "bimmux v{} is already up to date (use --force to reinstall).",
                    CURRENT_VERSION
                );
                if !pending_before.applied.is_empty() {
                    println!(
                        "  applied pending Revit DLLs: {}",
                        pending_before.applied.join(", ")
                    );
                }
            }
            return Ok(EXIT_OK);
        }

        release_info = Some(rel);
    }

    // 2. Prepare temp workspace
    let temp_root = std::env::temp_dir().join(format!(
        "bimmux_update_{}_{}",
        std::process::id(),
        now_unix_secs()
    ));
    fs::create_dir_all(&temp_root).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "IO_ERROR",
            format!("Failed creating temp dir '{}': {}", temp_root.display(), e),
        )
    })?;

    let result = perform_update_in_temp(
        args,
        &repo,
        &install_dir,
        release_info.as_ref(),
        &temp_root,
        &pending_before,
        json_mode,
    );

    let _ = fs::remove_dir_all(&temp_root);
    result
}

fn perform_update_in_temp(
    args: &UpdateArgs,
    repo: &str,
    install_dir: &Path,
    release_info: Option<&ReleaseInfo>,
    temp_root: &Path,
    pending_before: &PendingRevitReport,
    json_mode: bool,
) -> Result<u8, CliError> {
    let (zip_path, expected_sha) = if let Some(local_zip) = &args.from {
        if !local_zip.exists() {
            return Err(CliError::validation(
                "ARCHIVE_NOT_FOUND",
                format!("Local archive '{}' does not exist.", local_zip.display()),
                "Pass a valid path to bimmux-windows-x64.zip.",
                Some(json!({ "path": local_zip.to_string_lossy() })),
            ));
        }
        let mut expected = args
            .sha256
            .as_deref()
            .and_then(parse_sha256_text);
        if expected.is_none() {
            let mut sib = local_zip.as_os_str().to_os_string();
            sib.push(".sha256");
            let sib_path = PathBuf::from(sib);
            if sib_path.exists() {
                if let Ok(txt) = fs::read_to_string(&sib_path) {
                    expected = parse_sha256_text(&txt);
                }
            }
        }
        (local_zip.clone(), expected)
    } else {
        let rel = release_info.expect("release_info must exist when --from is omitted");
        if !json_mode {
            eprintln!("Downloading bimmux v{} from {}...", rel.version, rel.zip_url);
        }
        let dl_zip = temp_root.join("bimmux-windows-x64.zip");
        download_file_http(&rel.zip_url, &dl_zip, 180).map_err(|e| {
            CliError::unreachable(
                "DOWNLOAD_FAILED",
                format!("Failed downloading release archive: {}", e),
                "Verify network access to github.com or retry 'bimmux update'.",
            )
        })?;

        let mut expected = args.sha256.as_deref().and_then(parse_sha256_text);
        if expected.is_none() {
            if let Some(sha_url) = &rel.sha_url {
                if let Ok(txt) = fetch_text_http(sha_url, 15) {
                    expected = parse_sha256_text(&txt);
                }
            }
        }
        (dl_zip, expected)
    };

    // 3. Verify SHA-256 in pure Rust
    let actual_sha = sha256_file_hex(&zip_path).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "IO_ERROR",
            format!("Failed hashing archive '{}': {}", zip_path.display(), e),
        )
    })?;
    let sha_verified = if let Some(ref exp) = expected_sha {
        if exp != &actual_sha {
            return Err(CliError::new(
                EXIT_INTERNAL,
                "CHECKSUM_MISMATCH",
                format!(
                    "SHA-256 mismatch for release archive! Expected {}, got {}.",
                    exp, actual_sha
                ),
            )
            .with_hint("Re-run 'bimmux update' or verify the downloaded release checksum."));
        }
        true
    } else {
        false
    };

    // 4. Extract archive safely in pure Rust
    let extract_dir = temp_root.join("extracted");
    extract_zip_safe(&zip_path, &extract_dir).map_err(|e| {
        CliError::new(EXIT_INTERNAL, "EXTRACT_FAILED", e)
            .with_hint("Ensure the downloaded archive is a valid bimmux Windows release ZIP.")
    })?;

    let bundle_root = find_bundle_root(&extract_dir).ok_or_else(|| {
        CliError::new(
            EXIT_INTERNAL,
            "INVALID_ARCHIVE",
            "Release archive is missing bin\\bimmux.exe.",
        )
    })?;

    let new_version = fs::read_to_string(bundle_root.join("VERSION"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| release_info.map(|r| r.version.clone()))
        .unwrap_or_else(|| "unknown".to_string());

    if args.check {
        let newer = is_newer_version(&new_version, CURRENT_VERSION);
        if json_mode {
            println!(
                "{}",
                json!({
                    "ok": true,
                    "status": if newer { "update_available" } else { "up_to_date" },
                    "current_version": CURRENT_VERSION,
                    "archive_version": new_version,
                    "sha256": actual_sha,
                    "sha256_verified": sha_verified
                })
            );
        } else {
            println!(
                "Archive version: v{} (current: v{}, sha256={}{})",
                new_version,
                CURRENT_VERSION,
                &actual_sha[..12],
                if sha_verified { " verified" } else { "" }
            );
        }
        return Ok(EXIT_OK);
    }

    // 5. Safe in-place Windows self-swap of bin\bimmux.exe
    let src_exe = bundle_root.join("bin").join("bimmux.exe");
    let dest_exe = install_dir.join("bin").join("bimmux.exe");
    replace_binary_safely(&src_exe, &dest_exe).map_err(|e| {
        CliError::new(EXIT_INTERNAL, "BINARY_SWAP_FAILED", e)
            .with_hint("Ensure no other bimmux.exe process is locked and you have write access to the install directory.")
    })?;

    // 6. Run extracted install.ps1 to update app scripts, Revit add-ins, SketchUp bridge, Python shims, and SKILL.md
    let installer = bundle_root.join("install.ps1");
    let mut installer_stdout = String::new();
    let mut installer_stderr = String::new();
    if installer.exists() {
        let mut ps = Command::new("powershell");
        ps.args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &installer.to_string_lossy(),
            "-InstallDir",
            &install_dir.to_string_lossy(),
            "-Repo",
            repo,
            "-SkipSelfExe",
            "-SkipDoctor",
        ]);
        if args.skip_revit {
            ps.arg("-SkipRevit");
        }
        if args.skip_sketchup {
            ps.arg("-SkipSketchUp");
        }
        if args.skip_python {
            ps.arg("-SkipPython");
        }
        if args.skip_skill {
            ps.arg("-SkipSkill");
        }
        if args.no_modify_path {
            ps.arg("-NoModifyPath");
        }

        let out = ps.output().map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "INSTALLER_LAUNCH_FAILED",
                format!("Failed executing bundled install.ps1: {}", e),
            )
        })?;
        installer_stdout = String::from_utf8_lossy(&out.stdout).to_string();
        installer_stderr = String::from_utf8_lossy(&out.stderr).to_string();
        if !out.status.success() {
            return Err(CliError::new(
                EXIT_INTERNAL,
                "INSTALLER_FAILED",
                format!(
                    "Bundled install.ps1 exited with {}: {}",
                    out.status,
                    installer_stderr.trim()
                ),
            )
            .with_context(json!({
                "stdout": installer_stdout.trim(),
                "stderr": installer_stderr.trim()
            })));
        }
    }

    let pending_after = list_pending_revit_years();
    let release_url = release_info.map(|r| r.release_url.clone());

    if json_mode {
        println!(
            "{}",
            json!({
                "ok": true,
                "status": "updated",
                "previous_version": CURRENT_VERSION,
                "new_version": new_version,
                "install_dir": install_dir.to_string_lossy(),
                "binary_path": dest_exe.to_string_lossy(),
                "sha256": actual_sha,
                "sha256_verified": sha_verified,
                "release_url": release_url,
                "applied_pending_revit_years": pending_before.applied,
                "pending_revit_restart_years": pending_after
            })
        );
    } else {
        println!(
            "Updated bimmux: v{} -> v{} ({})",
            CURRENT_VERSION,
            new_version,
            dest_exe.display()
        );
        println!(
            "  sha256 : {} ({})",
            &actual_sha[..16],
            if sha_verified { "verified" } else { "computed" }
        );
        if let Some(url) = release_url {
            println!("  notes  : {}", url);
        }
        if !pending_after.is_empty() {
            println!(
                "  revit  : Revit {} is running — new daemon DLL staged; close Revit and run 'bimmux up' (or 'bimmux update --apply-pending') to activate.",
                pending_after.join(", ")
            );
        } else if !args.skip_revit {
            println!("  revit  : daemon DLLs updated (restart Revit if already open).");
        }
        let _ = (installer_stdout, installer_stderr);
    }

    Ok(EXIT_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn semver_parse_and_ordering() {
        assert!(is_newer_version("0.2.0", "0.1.0"));
        assert!(is_newer_version("v0.1.1", "0.1.0"));
        assert!(is_newer_version("1.0.0", "0.9.9"));
        assert!(!is_newer_version("0.1.0", "0.1.0"));
        assert!(!is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.2.0", "0.2.0-rc.1"));
        assert!(!is_newer_version("0.2.0-rc.1", "0.2.0"));
    }

    #[test]
    fn parse_sha256_manifest_formats() {
        let h = "a".repeat(64);
        assert_eq!(parse_sha256_text(&format!("{}  bimmux-windows-x64.zip\n", h)), Some(h.clone()));
        assert_eq!(parse_sha256_text(&format!("{} *bimmux.zip", h.to_uppercase())), Some(h.clone()));
        assert_eq!(parse_sha256_text("not-a-hash"), None);
    }

    #[test]
    fn sha256_and_safe_zip_extract() {
        let tmp = std::env::temp_dir().join(format!("bimmux_upd_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let zip_path = tmp.join("good.zip");
        {
            let f = fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("bimmux-v0.2.0/bin/bimmux.exe", opts).unwrap();
            zw.write_all(b"fake-exe").unwrap();
            zw.start_file("bimmux-v0.2.0/VERSION", opts).unwrap();
            zw.write_all(b"0.2.0\n").unwrap();
            zw.finish().unwrap();
        }

        let hex = sha256_file_hex(&zip_path).unwrap();
        assert_eq!(hex.len(), 64);

        let out = tmp.join("out");
        extract_zip_safe(&zip_path, &out).unwrap();
        let root = find_bundle_root(&out).expect("bundle root should be detected");
        assert_eq!(fs::read_to_string(root.join("VERSION")).unwrap().trim(), "0.2.0");

        // Reject ZipSlip path traversal
        let bad_zip = tmp.join("bad.zip");
        {
            let f = fs::File::create(&bad_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("../escape.txt", opts).unwrap();
            zw.write_all(b"boom").unwrap();
            zw.finish().unwrap();
        }
        let err = extract_zip_safe(&bad_zip, &tmp.join("bad_out")).unwrap_err();
        assert!(err.contains("unsafe ZIP path"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn skill_inspection_detects_up_to_date_outdated_missing_and_claude_host() {
        let tmp = std::env::temp_dir().join(format!("bimmux_skill_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        // 1. Neither installed, .claude absent
        let res0 = inspect_installed_skills_in(&tmp);
        assert_eq!(res0.len(), 2);
        assert_eq!(res0[0].host, "agents");
        assert!(!res0[0].installed);
        assert_eq!(res0[0].status, "not_installed");
        assert_eq!(res0[1].host, "claude");
        assert!(!res0[1].host_present);
        assert_eq!(res0[1].status, "host_not_detected");

        // 2. Old agents copy with broken ../docs/ links -> outdated
        let agents_dir = tmp.join(".agents").join("skills").join("bimmux");
        fs::create_dir_all(&agents_dir).unwrap();
        fs::write(agents_dir.join("SKILL.md"), CANONICAL_SKILL_MD).unwrap();
        let res1 = inspect_installed_skills_in(&tmp);
        assert!(res1[0].installed);
        assert!(res1[0].outdated);
        assert_eq!(res1[0].status, "outdated");
        assert!(res1[0].reasons.iter().any(|r| r.contains("broken relative doc links")));

        // 3. Proper bundled install in both .agents and .claude -> up_to_date
        let bundled = normalize_lf(CANONICAL_SKILL_MD).replace("](../docs/", "](docs/");
        for dir in [
            agents_dir.clone(),
            tmp.join(".claude").join("skills").join("bimmux"),
        ] {
            fs::create_dir_all(dir.join("docs")).unwrap();
            fs::write(dir.join("SKILL.md"), &bundled).unwrap();
            fs::write(dir.join("docs").join("building-modeling-workflow.md"), CANONICAL_WORKFLOW_DOC).unwrap();
            fs::write(dir.join("docs").join("agent-cad-guideline.md"), CANONICAL_CAD_DOC).unwrap();
        }
        let res2 = inspect_installed_skills_in(&tmp);
        assert!(res2[0].installed && !res2[0].outdated && res2[0].status == "up_to_date");
        assert!(res2[1].host_present && res2[1].installed && !res2[1].outdated && res2[1].status == "up_to_date");

        // 4. Missing one bundled doc in claude -> outdated
        fs::remove_file(tmp.join(".claude").join("skills").join("bimmux").join("docs").join("agent-cad-guideline.md")).unwrap();
        let res3 = inspect_installed_skills_in(&tmp);
        assert!(res3[1].outdated);
        assert!(res3[1].reasons.iter().any(|r| r.contains("agent-cad-guideline.md")));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ir_source_version_comparison_warnings() {
        // Older than CLI -> warns
        let ir_old = json!({
            "schema_version": "0.3",
            "units": "mm",
            "source": { "id": "bimcraft:proj", "tool": "bimcraft", "version": "0.8.3" },
            "elements": []
        });
        let w = check_ir_source_version(&ir_old, "0.8.5", Some("0.8.5")).expect("should warn");
        assert_eq!(w.code, "STALE_CONVERTER_VERSION");
        assert!(w.message.contains("0.8.3"));
        assert!(w.message.contains("0.8.5"));

        // Equal to CLI, older than Revit add-in (4-part .NET version) -> warns
        let ir_older_than_daemon = json!({
            "schema_version": "0.3",
            "units": "mm",
            "source": { "id": "import:x", "tool": "bimmux-import (ifc)", "version": "0.8.4" },
            "elements": []
        });
        let w2 = check_ir_source_version(&ir_older_than_daemon, "0.8.4", Some("0.8.5.0"))
            .expect("should warn when older than Revit add-in");
        assert!(w2.message.contains("Revit add-in"));
        assert!(w2.message.contains("0.8.5.0"));

        // Equal to both -> no warning
        let ir_same = json!({
            "schema_version": "0.3",
            "units": "mm",
            "source": { "id": "py:x", "tool": "bimmux-py", "version": "0.8.5" },
            "elements": []
        });
        assert!(check_ir_source_version(&ir_same, "0.8.5", Some("0.8.5")).is_none());

        // Newer than both -> no warning
        let ir_newer = json!({
            "schema_version": "0.3",
            "units": "mm",
            "source": { "id": "rhino:x", "tool": "bimmux-rhino", "version": "0.9.0" },
            "elements": []
        });
        assert!(check_ir_source_version(&ir_newer, "0.8.5", Some("0.8.5")).is_none());

        // Missing source.version -> no warning
        let ir_missing_ver = json!({
            "schema_version": "0.1",
            "units": "mm",
            "source": { "id": "bimcraft:old", "tool": "bimcraft" },
            "elements": []
        });
        assert!(check_ir_source_version(&ir_missing_ver, "0.8.5", Some("0.8.5")).is_none());

        // Third-party tool with its own versioning -> no warning
        for third_party in ["grasshopper", "dynamo", "custom-exporter", "revit", ""] {
            let ir_ext = json!({
                "schema_version": "0.1",
                "units": "mm",
                "source": { "id": "ext:1", "tool": third_party, "version": "0.1.0" },
                "elements": []
            });
            assert!(
                check_ir_source_version(&ir_ext, "0.8.5", Some("0.8.5")).is_none(),
                "third-party tool '{}' should not trigger bimmux version warning",
                third_party
            );
        }

        // All bimmux converter tools trigger check
        for bimmux_tool in [
            "bimcraft",
            "bimmux-bimcraft",
            "bimmux-import (ifc)",
            "bimmux-py",
            "bimmux-rhino",
            "bimmux-blender (5.0.0)",
            "sketchup",
            "bimmux-sketchup",
            "bimmux-revit-daemon",
        ] {
            let ir_bm = json!({
                "schema_version": "0.1",
                "units": "mm",
                "source": { "id": "t:1", "tool": bimmux_tool, "version": "0.8.0" },
                "elements": []
            });
            assert!(
                check_ir_source_version(&ir_bm, "0.8.5", None).is_some(),
                "bimmux tool '{}' should trigger warning when older",
                bimmux_tool
            );
        }
    }

    #[test]
    fn source_version_does_not_change_content_hash_or_plan_diff() {
        let mut ir_no_ver = json!({
            "schema_version": "0.3",
            "units": "mm",
            "source": { "id": "bimcraft:house", "tool": "bimcraft" },
            "elements": [
                {
                    "sync_key": "wall/W1",
                    "kind": "wall",
                    "level": "Level 1",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [5000.0, 0.0, 0.0] }
                }
            ]
        });
        let mut ir_v084 = ir_no_ver.clone();
        ir_v084["source"]["version"] = json!("0.8.4");
        let mut ir_v085 = ir_no_ver.clone();
        ir_v085["source"]["version"] = json!("0.8.5");

        crate::ir::validate_and_enrich_ir(&mut ir_no_ver).unwrap();
        crate::ir::validate_and_enrich_ir(&mut ir_v084).unwrap();
        crate::ir::validate_and_enrich_ir(&mut ir_v085).unwrap();

        let h0 = ir_no_ver["elements"][0]["content_hash"].as_str().unwrap();
        let h1 = ir_v084["elements"][0]["content_hash"].as_str().unwrap();
        let h2 = ir_v085["elements"][0]["content_hash"].as_str().unwrap();
        assert_eq!(h0, h1, "Adding source.version must not change element content_hash");
        assert_eq!(h1, h2, "Changing source.version must not change element content_hash");

        assert_eq!(
            crate::ir::compute_document_geom_etag(&ir_no_ver),
            crate::ir::compute_document_geom_etag(&ir_v085)
        );
        let diff = bimmux_geom::compare_ir_scenes(&ir_v085, &ir_v084);
        assert_eq!(diff["summary"]["modified_geom"], 0, "Changing source.version must not cause geom updates");
        assert_eq!(diff["summary"]["modified_meta"], 0, "Changing source.version must not cause meta updates");
        assert_eq!(diff["summary"]["added"], 0);
        assert_eq!(diff["summary"]["removed"], 0);
        assert_eq!(diff["summary"]["unchanged"], 1);
    }

    #[test]
    fn doctor_binary_version_mismatch_detection() {
        assert_eq!(parse_cli_version_output("bimmux 0.8.5\n"), Some("0.8.5".to_string()));
        assert_eq!(
            parse_cli_version_output("bimmux-bimcraft v0.8.3\r\n"),
            Some("0.8.3".to_string())
        );

        // Matching versions -> 0 warnings
        let ok_bins = vec![
            DiscoveredBinary {
                name: "bimmux".into(),
                path: r"C:\Users\u\AppData\Local\bimmux\bin\bimmux.exe".into(),
                locations: vec!["PATH".into(), "app".into()],
                active_on_path: true,
                version: Some("0.8.5".into()),
            },
            DiscoveredBinary {
                name: "bimmux-bimcraft".into(),
                path: r"C:\Users\u\AppData\Local\bimmux\bin\bimmux-bimcraft.exe".into(),
                locations: vec!["PATH".into(), "app".into()],
                active_on_path: true,
                version: Some("0.8.5".into()),
            },
        ];
        assert!(analyze_binary_versions(&ok_bins, "0.8.5").is_empty());

        // Two copies of bimmux-bimcraft (stale on PATH vs newer in app folder) -> warns
        let stale_bc = vec![
            DiscoveredBinary {
                name: "bimmux".into(),
                path: r"C:\Users\u\AppData\Local\bimmux\bin\bimmux.exe".into(),
                locations: vec!["PATH".into(), "app".into()],
                active_on_path: true,
                version: Some("0.8.5".into()),
            },
            DiscoveredBinary {
                name: "bimmux-bimcraft".into(),
                path: r"C:\Users\u\.cargo\bin\bimmux-bimcraft.exe".into(),
                locations: vec!["PATH".into()],
                active_on_path: true,
                version: Some("0.8.3".into()),
            },
            DiscoveredBinary {
                name: "bimmux-bimcraft".into(),
                path: r"C:\Users\u\AppData\Local\bimmux\bin\bimmux-bimcraft.exe".into(),
                locations: vec!["app".into()],
                active_on_path: false,
                version: Some("0.8.5".into()),
            },
        ];
        let warns = analyze_binary_versions(&stale_bc, "0.8.5");
        assert!(
            warns.iter().any(|w| w.contains("Multiple versions of 'bimmux-bimcraft'")),
            "expected duplicate bimmux-bimcraft warning, got: {:?}",
            warns
        );
        assert!(
            warns.iter().any(|w| w.contains("Version mismatch between bimmux")),
            "expected bimmux vs bimmux-bimcraft mismatch warning, got: {:?}",
            warns
        );
    }
}
