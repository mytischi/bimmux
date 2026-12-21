//! Shared `.bimmux/issues.json` ticket store with strict parse-error preservation
//! (a corrupt `issues.json` is NEVER silently replaced by an empty list).

use crate::config::ISSUES_SCHEMA_V1;
use bimmux_ir::errors::{format_unix_iso8601, now_ms, CliError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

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
    let raw = fs::read_to_string(path).map_err(|e| {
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
    if !p.exists() {
        return Ok(IssuesStore::new_empty());
    }
    let raw = fs::read_to_string(&p)
        .map_err(|e| format!("Failed reading '{}': {}", p.display(), e))?;
    serde_json::from_str::<IssuesStore>(&raw)
        .map_err(|e| format!("Corrupt issues file '{}': {}", p.display(), e))
}

pub fn save_issues(root_dir: &Path, data: &IssuesStore) -> Result<(), String> {
    let p = issues_file_path(root_dir);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_string_pretty(data).map_err(|e| e.to_string())? + "\n";
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, raw.as_bytes()).map_err(|e| e.to_string())?;
    if fs::rename(&tmp, &p).is_err() {
        fs::write(&p, raw.as_bytes()).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

pub fn create_issue(root_dir: &Path, req: CreateIssueReq) -> Result<IssueTicket, String> {
    let title = req.title.trim().to_string();
    if title.is_empty() {
        return Err("Ticket title cannot be empty.".to_string());
    }
    let mut data = load_issues(root_dir)?;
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
    save_issues(root_dir, &data)?;
    Ok(ticket)
}

pub fn update_issue(
    root_dir: &Path,
    issue_id: &str,
    req: UpdateIssueReq,
) -> Result<IssueTicket, String> {
    let mut data = load_issues(root_dir)?;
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
    let updated = ticket.clone();
    save_issues(root_dir, &data)?;
    Ok(updated)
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
    let mut data = load_issues(root_dir)?;
    let ticket = data
        .issues
        .iter_mut()
        .find(|i| i.id.eq_ignore_ascii_case(issue_id))
        .ok_or_else(|| format!("Issue '{}' not found", issue_id))?;
    let iso = format_unix_iso8601(now_ms() as u128);
    let author = req
        .author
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
    let updated = ticket.clone();
    save_issues(root_dir, &data)?;
    Ok(updated)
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
