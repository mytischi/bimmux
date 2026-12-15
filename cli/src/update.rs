use crate::errors::{bimpipe_data_dir, CliError, EXIT_INTERNAL, EXIT_OK, EXIT_PARTIAL};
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

pub const DEFAULT_REPO: &str = "mytischi/bimpipe";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CACHE_TTL_SECS: u64 = 24 * 60 * 60;
const REVIT_YEARS: [&str; 3] = ["2024", "2025", "2026"];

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

    /// Override installation root directory (defaults to current bimpipe install dir or %LOCALAPPDATA%\bimpipe)
    #[arg(long)]
    pub install_dir: Option<PathBuf>,

    /// Override GitHub repository in owner/name form (defaults to mytischi/bimpipe or BIMPIPE_REPO)
    #[arg(long)]
    pub repo: Option<String>,

    /// Skip updating Revit add-in DLLs and manifests
    #[arg(long)]
    pub skip_revit: bool,

    /// Skip updating SketchUp live Ruby bridge
    #[arg(long)]
    pub skip_sketchup: bool,

    /// Skip updating Python shims and bimpipe_py path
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
        if nums.len() < 2 || nums.len() > 3 {
            return None;
        }
        let major = nums[0].parse::<u64>().ok()?;
        let minor = nums[1].parse::<u64>().ok()?;
        let patch = if nums.len() == 3 {
            nums[2].parse::<u64>().ok()?
        } else {
            0
        };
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
        .unwrap_or_else(|| "bimpipe.exe".into());
    name.push(".old");
    exe.with_file_name(name)
}

fn update_cache_path() -> PathBuf {
    bimpipe_data_dir().join("update-check.json")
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
    if let Ok(env_r) = std::env::var("BIMPIPE_REPO") {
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
        .join("Bimpipe");
    Some((
        dir.join("Bimpipe.RevitDaemon.dll"),
        dir.join("Bimpipe.RevitDaemon.dll.pending"),
    ))
}

/// Applies any staged `Bimpipe.RevitDaemon.dll.pending` files whose Revit process is no longer locking them.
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

/// Non-intrusive 24h-cached version check for `bimpipe doctor`. Never fails or blocks indefinitely.
pub fn cached_update_check(repo_override: Option<&str>, force_refresh: bool) -> UpdateCheckStatus {
    let repo = default_repo(repo_override);
    let disabled = std::env::var("BIMPIPE_NO_UPDATE_CHECK")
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
            error: Some("disabled via BIMPIPE_NO_UPDATE_CHECK".to_string()),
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
    let ua = format!("bimpipe/{}", CURRENT_VERSION);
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
    let ua = format!("bimpipe/{}", CURRENT_VERSION);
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
            if name == "bimpipe-windows-x64.zip" {
                zip_url = Some(dl.to_string());
            } else if name == "bimpipe-windows-x64.zip.sha256" {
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
            "https://github.com/{}/releases/download/{}/bimpipe-windows-x64.zip",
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
    if extract_dir.join("bin").join("bimpipe.exe").exists() {
        return Some(extract_dir.to_path_buf());
    }
    let entries = fs::read_dir(extract_dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() && p.join("bin").join("bimpipe.exe").exists() {
            return Some(p);
        }
    }
    None
}

fn resolve_install_dir(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    if let Ok(home) = std::env::var("BIMPIPE_HOME") {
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
    bimpipe_data_dir()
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
                    "Still locked by running Revit ({}): close Revit and re-run 'bimpipe update --apply-pending'.",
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
                "Check internet access or install from a local release ZIP via 'bimpipe update --from bimpipe-windows-x64.zip'.",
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
                        "Update available: bimpipe v{} -> v{}",
                        CURRENT_VERSION, rel.version
                    );
                    println!("  release : {}", rel.release_url);
                    println!("  run     : bimpipe update");
                } else {
                    println!(
                        "bimpipe v{} is up to date (latest: v{}).",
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
                    "bimpipe v{} is already up to date (use --force to reinstall).",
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
        "bimpipe_update_{}_{}",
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
                "Pass a valid path to bimpipe-windows-x64.zip.",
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
            eprintln!("Downloading bimpipe v{} from {}...", rel.version, rel.zip_url);
        }
        let dl_zip = temp_root.join("bimpipe-windows-x64.zip");
        download_file_http(&rel.zip_url, &dl_zip, 180).map_err(|e| {
            CliError::unreachable(
                "DOWNLOAD_FAILED",
                format!("Failed downloading release archive: {}", e),
                "Verify network access to github.com or retry 'bimpipe update'.",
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
            .with_hint("Re-run 'bimpipe update' or verify the downloaded release checksum."));
        }
        true
    } else {
        false
    };

    // 4. Extract archive safely in pure Rust
    let extract_dir = temp_root.join("extracted");
    extract_zip_safe(&zip_path, &extract_dir).map_err(|e| {
        CliError::new(EXIT_INTERNAL, "EXTRACT_FAILED", e)
            .with_hint("Ensure the downloaded archive is a valid bimpipe Windows release ZIP.")
    })?;

    let bundle_root = find_bundle_root(&extract_dir).ok_or_else(|| {
        CliError::new(
            EXIT_INTERNAL,
            "INVALID_ARCHIVE",
            "Release archive is missing bin\\bimpipe.exe.",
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

    // 5. Safe in-place Windows self-swap of bin\bimpipe.exe
    let src_exe = bundle_root.join("bin").join("bimpipe.exe");
    let dest_exe = install_dir.join("bin").join("bimpipe.exe");
    replace_binary_safely(&src_exe, &dest_exe).map_err(|e| {
        CliError::new(EXIT_INTERNAL, "BINARY_SWAP_FAILED", e)
            .with_hint("Ensure no other bimpipe.exe process is locked and you have write access to the install directory.")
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
            "Updated bimpipe: v{} -> v{} ({})",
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
                "  revit  : Revit {} is running — new daemon DLL staged; close Revit and run 'bimpipe up' (or 'bimpipe update --apply-pending') to activate.",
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
        assert_eq!(parse_sha256_text(&format!("{}  bimpipe-windows-x64.zip\n", h)), Some(h.clone()));
        assert_eq!(parse_sha256_text(&format!("{} *bimpipe.zip", h.to_uppercase())), Some(h.clone()));
        assert_eq!(parse_sha256_text("not-a-hash"), None);
    }

    #[test]
    fn sha256_and_safe_zip_extract() {
        let tmp = std::env::temp_dir().join(format!("bimpipe_upd_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let zip_path = tmp.join("good.zip");
        {
            let f = fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("bimpipe-v0.2.0/bin/bimpipe.exe", opts).unwrap();
            zw.write_all(b"fake-exe").unwrap();
            zw.start_file("bimpipe-v0.2.0/VERSION", opts).unwrap();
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
}
