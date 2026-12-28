//! Shared `.bimmux/issues.json` ticket store with strict parse-error preservation
//! (a corrupt `issues.json` is NEVER silently replaced by an empty list).
//!
//! Writers in any thread or process are serialized by an OS lock on `.bimmux/issues.json.lock`,
//! and every save replaces the file atomically, so readers need no lock.

use crate::config::ISSUES_SCHEMA_V1;
use bimmux_ir::errors::{format_unix_iso8601, now_ms, CliError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const LOCK_TIMEOUT: Duration = Duration::from_secs(10);
const IO_RETRY_TIMEOUT: Duration = Duration::from_secs(2);

static PROCESS_LOCK: Mutex<()> = Mutex::new(());
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IssuesStore {
    #[serde(default = "default_issues_schema")]
    pub schema: String,
    #[serde(default)]
    pub issues: Vec<IssueTicket>,
}

impl IssuesStore {
    pub fn new_empty() -> Self {
        Self {
            schema: ISSUES_SCHEMA_V1.to_string(),
            issues: Vec::new(),
        }
    }
}

fn default_issues_schema() -> String {
    ISSUES_SCHEMA_V1.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IssueTicket {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default = "default_priority")]
    pub priority: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub element_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_state: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_box: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clash_id: Option<String>,
    #[serde(default)]
    pub comments: Vec<IssueComment>,
}

fn default_status() -> String {
    "open".to_string()
}

fn default_priority() -> String {
    "medium".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IssueComment {
    pub id: String,
    pub author: String,
    pub created_at: String,
    pub body: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateIssueReq {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_priority")]
    pub priority: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub element_keys: Vec<String>,
    #[serde(default)]
    pub camera_state: Option<Value>,
    #[serde(default)]
    pub section_box: Option<Value>,
    #[serde(default)]
    pub clash_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateIssueReq {
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AddCommentReq {
    pub author: Option<String>,
    pub body: String,
}

pub fn issues_file_path(root_dir: &Path) -> PathBuf {
    root_dir.join(".bimmux").join("issues.json")
}

pub fn load_issues_json(path: &Path) -> Result<IssuesStore, CliError> {
    let raw = retry_io(|| fs::read_to_string(path)).map_err(|e| {
        CliError::validation(
            "ISSUES_JSON_READ_FAILED",
            format!("Failed to read '{}': {}", path.display(), e),
            "Check file path and read permissions.",
            None,
        )
    })?;
    serde_json::from_str::<IssuesStore>(&raw).map_err(|e| {
        CliError::validation(
            "ISSUES_JSON_INVALID",
            format!("Invalid issues JSON '{}': {}", path.display(), e),
            "Fix JSON syntax in .bimmux/issues.json.",
            None,
        )
    })
}

/// Load `.bimmux/issues.json`. Returns an empty store ONLY when the file does not yet exist.
/// Returns `Err` on I/O or JSON syntax errors so corrupt ticket files are never silently wiped.
pub fn load_issues(root_dir: &Path) -> Result<IssuesStore, String> {
    let p = issues_file_path(root_dir);
    let raw = match retry_io(|| fs::read_to_string(&p)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(IssuesStore::new_empty()),
        Err(e) => return Err(format!("Failed reading '{}': {}", p.display(), e)),
    };
    serde_json::from_str::<IssuesStore>(&raw)
        .map_err(|e| format!("Corrupt issues file '{}': {}", p.display(), e))
}

/// Replace `.bimmux/issues.json` with `data`. To change existing tickets use `create_issue`,
/// `update_issue` or `add_comment`: they keep the lock between reading and writing.
pub fn save_issues(root_dir: &Path, data: &IssuesStore) -> Result<(), String> {
    let _lock = lock_issues(root_dir)?;
    write_issues(root_dir, data)
}

/// Windows briefly refuses to open or replace a file that another handle (a reader in the middle
/// of a replace, an antivirus scanner) is using.
fn is_transient(e: &io::Error) -> bool {
    cfg!(windows)
        && (e.kind() == io::ErrorKind::PermissionDenied
            || matches!(e.raw_os_error(), Some(32 | 33)))
}

fn retry_io<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + IO_RETRY_TIMEOUT;
    let mut delay = Duration::from_millis(2);
    loop {
        match op() {
            Err(e) if is_transient(&e) && Instant::now() < deadline => {
                thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// Exclusive right to change the issues of one workspace. Fields drop in order: file, then mutex.
struct IssuesLock {
    file: File,
    _process: MutexGuard<'static, ()>,
}

impl Drop for IssuesLock {
    fn drop(&mut self) {
        // Closing the handle also unlocks, but Windows may do that with a delay.
        let _ = self.file.unlock();
    }
}

fn lock_issues(root_dir: &Path) -> Result<IssuesLock, String> {
    let path = issues_file_path(root_dir).with_extension("json.lock");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let process = PROCESS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    // The lock file is never deleted: removing it would let two writers lock different files.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("Failed opening '{}': {}", path.display(), e))?;
    let deadline = Instant::now() + LOCK_TIMEOUT;
    let mut delay = Duration::from_millis(2);
    loop {
        match file.try_lock() {
            Ok(()) => {
                return Ok(IssuesLock {
                    file,
                    _process: process,
                })
            }
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(50));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "Timed out waiting for another writer of '{}'. Try again.",
                    issues_file_path(root_dir).display()
                ))
            }
            Err(TryLockError::Error(e)) => {
                return Err(format!("Failed locking '{}': {}", path.display(), e))
            }
        }
    }
}

/// Write through a temp file unique to this call, then rename it over `issues.json`.
/// The caller holds the `IssuesLock`.
fn write_issues(root_dir: &Path, data: &IssuesStore) -> Result<(), String> {
    let p = issues_file_path(root_dir);
    let raw = serde_json::to_string_pretty(data).map_err(|e| e.to_string())? + "\n";
    let tmp = p.with_extension(format!(
        "json.{}.{}.{}.tmp",
        std::process::id(),
        now_ms(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut file| {
            file.write_all(raw.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| retry_io(|| fs::rename(&tmp, &p)));
    written.map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed saving '{}': {}", p.display(), e)
    })
}

/// Run one read-modify-write cycle under the lock. Nothing is written when `change` fails.
fn modify_issues<T>(
    root_dir: &Path,
    change: impl FnOnce(&mut IssuesStore) -> Result<T, String>,
) -> Result<T, String> {
    let _lock = lock_issues(root_dir)?;
    let mut data = load_issues(root_dir)?;
    let out = change(&mut data)?;
    write_issues(root_dir, &data)?;
    Ok(out)
}

pub fn create_issue(root_dir: &Path, req: CreateIssueReq) -> Result<IssueTicket, String> {
    let title = req.title.trim().to_string();
    if title.is_empty() {
        return Err("Ticket title cannot be empty.".to_string());
    }
    modify_issues(root_dir, |data| Ok(insert_ticket(data, title, req)))
}

fn insert_ticket(data: &mut IssuesStore, title: String, req: CreateIssueReq) -> IssueTicket {
    let ts_ms = now_ms();
    let iso = format_unix_iso8601(ts_ms as u128);
    let next_num = data
        .issues
        .iter()
        .filter_map(|i| i.id.strip_prefix("ISS-").and_then(|s| s.parse::<u32>().ok()))
        .max()
        .unwrap_or(0)
        + 1;
    let ticket = IssueTicket {
        id: format!("ISS-{:03}", next_num),
        title,
        description: req.description.trim().to_string(),
        status: "open".to_string(),
        priority: normalize_priority(&req.priority),
        author: if req.author.trim().is_empty() {
            std::env::var("USERNAME")
                .or_else(|_| std::env::var("USER"))
                .unwrap_or_else(|_| "architect".to_string())
        } else {
            req.author.trim().to_string()
        },
        created_at: iso.clone(),
        updated_at: iso,
        element_keys: req.element_keys,
        camera_state: req.camera_state,
        section_box: req.section_box,
        clash_id: req.clash_id,
        comments: Vec::new(),
    };
    data.issues.insert(0, ticket.clone());
    ticket
}

pub fn update_issue(
    root_dir: &Path,
    issue_id: &str,
    req: UpdateIssueReq,
) -> Result<IssueTicket, String> {
    modify_issues(root_dir, |data| apply_update(data, issue_id, req))
}

fn apply_update(
    data: &mut IssuesStore,
    issue_id: &str,
    req: UpdateIssueReq,
) -> Result<IssueTicket, String> {
    let ticket = data
        .issues
        .iter_mut()
        .find(|i| i.id.eq_ignore_ascii_case(issue_id))
        .ok_or_else(|| format!("Issue '{}' not found", issue_id))?;
    if let Some(t) = req.title {
        let tr = t.trim();
        if !tr.is_empty() {
            ticket.title = tr.to_string();
        }
    }
    if let Some(d) = req.description {
        ticket.description = d.trim().to_string();
    }
    if let Some(s) = req.status {
        let norm = match s.to_lowercase().as_str() {
            "in_progress" | "in-progress" | "active" => "in_progress",
            "resolved" | "closed" | "done" => "resolved",
            _ => "open",
        };
        ticket.status = norm.to_string();
    }
    if let Some(p) = req.priority {
        ticket.priority = normalize_priority(&p);
    }
    ticket.updated_at = format_unix_iso8601(now_ms() as u128);
    Ok(ticket.clone())
}

pub fn add_comment(
    root_dir: &Path,
    issue_id: &str,
    req: AddCommentReq,
) -> Result<IssueTicket, String> {
    let body = req.body.trim().to_string();
    if body.is_empty() {
        return Err("Comment cannot be empty.".to_string());
    }
    modify_issues(root_dir, |data| push_comment(data, issue_id, req.author, body))
}

fn push_comment(
    data: &mut IssuesStore,
    issue_id: &str,
    author: Option<String>,
    body: String,
) -> Result<IssueTicket, String> {
    let ticket = data
        .issues
        .iter_mut()
        .find(|i| i.id.eq_ignore_ascii_case(issue_id))
        .ok_or_else(|| format!("Issue '{}' not found", issue_id))?;
    let iso = format_unix_iso8601(now_ms() as u128);
    let author = author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| {
            std::env::var("USERNAME")
                .or_else(|_| std::env::var("USER"))
                .unwrap_or_else(|_| "reviewer".to_string())
        });
    ticket.comments.push(IssueComment {
        id: format!("c-{}", ticket.comments.len() + 1),
        author,
        created_at: iso.clone(),
        body,
    });
    ticket.updated_at = iso;
    Ok(ticket.clone())
}

fn normalize_priority(p: &str) -> String {
    match p.to_lowercase().as_str() {
        "critical" | "urgent" => "critical".to_string(),
        "high" => "high".to_string(),
        "low" => "low".to_string(),
        _ => "medium".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_issues_file_returns_error_and_is_never_overwritten() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_corrupt_issues_{}_{}",
            std::process::id(),
            now_ms()
        ));
        let bm = dir.join(".bimmux");
        fs::create_dir_all(&bm).unwrap();
        let corrupt = "{ not valid json !!!";
        let path = bm.join("issues.json");
        fs::write(&path, corrupt).unwrap();

        assert!(load_issues(&dir).is_err());
        let create_res = create_issue(
            &dir,
            CreateIssueReq {
                title: "New ticket".into(),
                description: String::new(),
                priority: "high".into(),
                author: "tester".into(),
                element_keys: vec![],
                camera_state: None,
                section_box: None,
                clash_id: None,
            },
        );
        assert!(create_res.is_err());
        // Original corrupt file content must remain completely untouched on disk.
        assert_eq!(fs::read_to_string(&path).unwrap(), corrupt);

        let _ = fs::remove_dir_all(&dir);
    }

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_issues_{}_{}_{}",
            tag,
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ticket_req(title: &str) -> CreateIssueReq {
        CreateIssueReq {
            title: title.into(),
            description: String::new(),
            priority: "medium".into(),
            author: "tester".into(),
            element_keys: vec![],
            camera_state: None,
            section_box: None,
            clash_id: None,
        }
    }

    fn leftover_tmp_files(root: &Path) -> Vec<String> {
        fs::read_dir(root.join(".bimmux"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".tmp"))
            .collect()
    }

    #[test]
    fn concurrent_writers_never_lose_updates_or_leave_temp_files() {
        const WRITERS: usize = 8;
        const ROUNDS: usize = 10;

        let dir = temp_root("concurrent");
        let seed = create_issue(&dir, ticket_req("seed")).unwrap().id;

        std::thread::scope(|scope| {
            for w in 0..WRITERS {
                let (dir, seed) = (&dir, &seed);
                scope.spawn(move || {
                    for r in 0..ROUNDS {
                        create_issue(dir, ticket_req(&format!("ticket {w}-{r}"))).unwrap();
                        add_comment(
                            dir,
                            seed,
                            AddCommentReq {
                                author: Some("tester".into()),
                                body: format!("comment {w}-{r}"),
                            },
                        )
                        .unwrap();
                        // Unlocked readers must always see a complete file.
                        load_issues(dir).unwrap();
                    }
                });
            }
        });

        let store = load_issues(&dir).unwrap();
        assert_eq!(store.issues.len(), 1 + WRITERS * ROUNDS);
        let ids: std::collections::HashSet<&str> =
            store.issues.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids.len(), store.issues.len(), "ticket ids must be unique");

        let comments = &store.issues.iter().find(|i| i.id == seed).unwrap().comments;
        let bodies: std::collections::HashSet<&str> =
            comments.iter().map(|c| c.body.as_str()).collect();
        assert_eq!(comments.len(), WRITERS * ROUNDS);
        assert_eq!(bodies.len(), WRITERS * ROUNDS);
        assert_eq!(leftover_tmp_files(&dir), Vec::<String>::new());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_waits_while_another_handle_holds_the_lock_file() {
        let dir = temp_root("foreign_lock");
        create_issue(&dir, ticket_req("first")).unwrap();
        // A separate open handle locks exactly like another process does.
        let foreign = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join(".bimmux").join("issues.json.lock"))
            .unwrap();
        foreign.lock().unwrap();

        std::thread::scope(|scope| {
            let writer = scope.spawn(|| create_issue(&dir, ticket_req("second")));
            thread::sleep(Duration::from_millis(300));
            assert!(!writer.is_finished(), "writer must wait for the lock");
            assert_eq!(load_issues(&dir).unwrap().issues.len(), 1);
            foreign.unlock().unwrap();
            writer.join().unwrap().unwrap();
        });
        assert_eq!(load_issues(&dir).unwrap().issues.len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_save_removes_its_temp_file() {
        let dir = temp_root("failed_save");
        // A directory in place of issues.json makes the final rename fail.
        fs::create_dir_all(issues_file_path(&dir)).unwrap();
        assert!(save_issues(&dir, &IssuesStore::new_empty()).is_err());
        assert_eq!(leftover_tmp_files(&dir), Vec::<String>::new());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_section_box_roundtrips_through_issues_json() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_issues_section_box_{}_{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let section = serde_json::json!({
            "enabled": true,
            "mode": "plane",
            "min": [0.0, 0.0, 0.0],
            "max": [10.0, 10.0, 3.0],
            "yawDeg": 15.0,
            "plane": { "axis": "z", "position": 60.0, "flipped": false }
        });
        let created = create_issue(
            &dir,
            CreateIssueReq {
                title: "Check slab cut".into(),
                description: "Inspect ceiling cavity".into(),
                priority: "high".into(),
                author: "tester".into(),
                element_keys: vec!["floor/F1".into()],
                camera_state: Some(serde_json::json!({
                    "pos": [5.0, -5.0, 4.0],
                    "target": [2.0, 2.0, 1.5],
                    "up": [0.0, 0.0, 1.0],
                    "ortho": false
                })),
                section_box: Some(section.clone()),
                clash_id: None,
            },
        )
        .unwrap();
        assert_eq!(created.section_box, Some(section.clone()));

        let reloaded = load_issues(&dir).unwrap();
        assert_eq!(reloaded.issues.len(), 1);
        assert_eq!(reloaded.issues[0].section_box, Some(section));

        let _ = fs::remove_dir_all(&dir);
    }
}
