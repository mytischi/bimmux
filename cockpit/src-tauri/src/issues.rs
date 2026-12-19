//! BCF-compatible 3D Review Tickets (`.bimmux/issues.json` + BCF 2.1 `.bcf` ZIP export).

use crate::state::now_ms;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

pub const ISSUES_SCHEMA_V1: &str = "bimmux.issues/1";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IssuesFile {
    #[serde(default = "default_schema")]
    pub schema: String,
    #[serde(default)]
    pub issues: Vec<IssueTicket>,
}

fn default_schema() -> String {
    ISSUES_SCHEMA_V1.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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

pub fn load_issues(root_dir: &Path) -> IssuesFile {
    let p = issues_file_path(root_dir);
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str::<IssuesFile>(&s).ok())
        .unwrap_or_else(|| IssuesFile {
            schema: ISSUES_SCHEMA_V1.to_string(),
            issues: Vec::new(),
        })
}

pub fn save_issues(root_dir: &Path, data: &IssuesFile) -> Result<(), String> {
    let p = issues_file_path(root_dir);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
    fs::write(p, raw + "\n").map_err(|e| e.to_string())
}

pub fn create_issue(root_dir: &Path, req: CreateIssueReq) -> Result<IssueTicket, String> {
    let mut file = load_issues(root_dir);
    let ts = now_ms();
    let seq = file.issues.len() + 1;
    let id = format!("ISS-{:03}-{}", seq, ts % 100_000);
    let now_iso = iso_now(ts);
    let author = if req.author.trim().is_empty() {
        std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "architect".to_string())
    } else {
        req.author.trim().to_string()
    };
    let ticket = IssueTicket {
        id,
        title: req.title.trim().to_string(),
        description: req.description.trim().to_string(),
        status: "open".to_string(),
        priority: normalize_priority(&req.priority),
        author,
        created_at: now_iso.clone(),
        updated_at: now_iso,
        element_keys: req.element_keys,
        camera_state: req.camera_state,
        section_box: req.section_box,
        clash_id: req.clash_id,
        comments: Vec::new(),
    };
    file.issues.insert(0, ticket.clone());
    save_issues(root_dir, &file)?;
    Ok(ticket)
}

pub fn update_issue(
    root_dir: &Path,
    issue_id: &str,
    req: UpdateIssueReq,
) -> Result<IssueTicket, String> {
    let mut file = load_issues(root_dir);
    let found = file
        .issues
        .iter_mut()
        .find(|i| i.id == issue_id)
        .ok_or_else(|| format!("Issue '{}' not found", issue_id))?;
    if let Some(t) = req.title {
        let tr = t.trim();
        if !tr.is_empty() {
            found.title = tr.to_string();
        }
    }
    if let Some(d) = req.description {
        found.description = d.trim().to_string();
    }
    if let Some(s) = req.status {
        found.status = match s.to_lowercase().as_str() {
            "in_progress" | "active" => "in_progress".to_string(),
            "resolved" | "closed" | "done" => "resolved".to_string(),
            _ => "open".to_string(),
        };
    }
    if let Some(p) = req.priority {
        found.priority = normalize_priority(&p);
    }
    found.updated_at = iso_now(now_ms());
    let cloned = found.clone();
    save_issues(root_dir, &file)?;
    Ok(cloned)
}

pub fn add_comment(
    root_dir: &Path,
    issue_id: &str,
    req: AddCommentReq,
) -> Result<IssueTicket, String> {
    let mut file = load_issues(root_dir);
    let found = file
        .issues
        .iter_mut()
        .find(|i| i.id == issue_id)
        .ok_or_else(|| format!("Issue '{}' not found", issue_id))?;
    let ts = now_ms();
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
    found.comments.push(IssueComment {
        id: format!("c-{}", ts),
        author,
        created_at: iso_now(ts),
        body: req.body.trim().to_string(),
    });
    found.updated_at = iso_now(ts);
    let cloned = found.clone();
    save_issues(root_dir, &file)?;
    Ok(cloned)
}

/// Export tickets to a standard BCF 2.1 ZIP archive (`.bcf`) interoperable with Revit / BIMcollab / Solibri.
pub fn export_bcf21_zip(project_name: &str, data: &IssuesFile) -> Result<Vec<u8>, String> {
    let mut buf = Cursor::new(Vec::<u8>::new());
    {
        let mut zip = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        zip.start_file("bcf.version", opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Version VersionId=\"2.1\" />\n",
        )
        .map_err(|e| e.to_string())?;

        for (idx, t) in data.issues.iter().enumerate() {
            let guid = pseudo_guid(&t.id, idx);
            let vp_guid = pseudo_guid(&format!("{}-vp", t.id), idx);

            let mut comments_xml = String::new();
            for (ci, c) in t.comments.iter().enumerate() {
                let cguid = pseudo_guid(&c.id, ci);
                comments_xml.push_str(&format!(
                    "  <Comment Guid=\"{}\">\n    <Date>{}</Date>\n    <Author>{}</Author>\n    <Comment>{}</Comment>\n    <Viewpoint Guid=\"{}\" />\n  </Comment>\n",
                    cguid,
                    xml_esc(&c.created_at),
                    xml_esc(&c.author),
                    xml_esc(&c.body),
                    vp_guid
                ));
            }

            let desc = if t.element_keys.is_empty() {
                t.description.clone()
            } else {
                format!(
                    "{}\n\nElements: {}",
                    t.description,
                    t.element_keys.join(", ")
                )
            };

            let markup = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<Markup>\n\
  <Header>\n\
    <File IfcProject=\"\">\n\
      <Filename>{}</Filename>\n\
    </File>\n\
  </Header>\n\
  <Topic Guid=\"{}\" TopicType=\"Issue\" TopicStatus=\"{}\">\n\
    <Title>{}</Title>\n\
    <Priority>{}</Priority>\n\
    <CreationDate>{}</CreationDate>\n\
    <CreationAuthor>{}</CreationAuthor>\n\
    <Description>{}</Description>\n\
  </Topic>\n\
{}\
  <Viewpoints Guid=\"{}\">\n\
    <Viewpoint>viewpoint.bcfv</Viewpoint>\n\
  </Viewpoints>\n\
</Markup>\n",
                xml_esc(project_name),
                guid,
                xml_esc(&t.status),
                xml_esc(&t.title),
                xml_esc(&t.priority),
                xml_esc(&t.created_at),
                xml_esc(&t.author),
                xml_esc(desc.trim()),
                comments_xml,
                vp_guid
            );

            zip.start_file(format!("{}/markup.bcf", guid), opts)
                .map_err(|e| e.to_string())?;
            zip.write_all(markup.as_bytes())
                .map_err(|e| e.to_string())?;

            let vp_xml = build_viewpoint_bcfv(&vp_guid, t);
            zip.start_file(format!("{}/viewpoint.bcfv", guid), opts)
                .map_err(|e| e.to_string())?;
            zip.write_all(vp_xml.as_bytes())
                .map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    Ok(buf.into_inner())
}

fn build_viewpoint_bcfv(vp_guid: &str, t: &IssueTicket) -> String {
    let (pos, tgt, up) = extract_cam(t.camera_state.as_ref());
    let dx = tgt[0] - pos[0];
    let dy = tgt[1] - pos[1];
    let dz = tgt[2] - pos[2];
    let len = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-6);
    let dir = [dx / len, dy / len, dz / len];

    let mut sel_xml = String::new();
    for k in &t.element_keys {
        sel_xml.push_str(&format!(
            "      <Component OriginatingSystem=\"bimmux\" AuthoringToolId=\"{}\" />\n",
            xml_esc(k)
        ));
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<VisualizationInfo Guid=\"{}\">\n\
  <Components>\n\
    <Selection>\n\
{}\
    </Selection>\n\
  </Components>\n\
  <PerspectiveCamera>\n\
    <CameraViewPoint><X>{:.4}</X><Y>{:.4}</Y><Z>{:.4}</Z></CameraViewPoint>\n\
    <CameraDirection><X>{:.4}</X><Y>{:.4}</Y><Z>{:.4}</Z></CameraDirection>\n\
    <CameraUpVector><X>{:.4}</X><Y>{:.4}</Y><Z>{:.4}</Z></CameraUpVector>\n\
    <FieldOfView>50</FieldOfView>\n\
  </PerspectiveCamera>\n\
</VisualizationInfo>\n",
        vp_guid, sel_xml, pos[0], pos[1], pos[2], dir[0], dir[1], dir[2], up[0], up[1], up[2]
    )
}

fn extract_cam(cam: Option<&Value>) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let pt = |key: &str, def: [f64; 3]| -> [f64; 3] {
        cam.and_then(|c| c.get(key))
            .and_then(Value::as_array)
            .filter(|a| a.len() >= 3)
            .map(|a| {
                [
                    a[0].as_f64().unwrap_or(def[0]),
                    a[1].as_f64().unwrap_or(def[1]),
                    a[2].as_f64().unwrap_or(def[2]),
                ]
            })
            .unwrap_or(def)
    };
    (
        pt("pos", [10.0, -10.0, 8.0]),
        pt("target", [0.0, 0.0, 1.5]),
        pt("up", [0.0, 0.0, 1.0]),
    )
}

fn normalize_priority(p: &str) -> String {
    match p.to_lowercase().as_str() {
        "critical" | "urgent" => "critical".to_string(),
        "high" => "high".to_string(),
        "low" => "low".to_string(),
        _ => "medium".to_string(),
    }
}

fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn pseudo_guid(seed: &str, idx: usize) -> String {
    let h = crate::state::sha256_hex(format!("{}-{}", seed, idx).as_bytes());
    format!(
        "{}-{}-4{}-a{}-{}",
        &h[0..8],
        &h[8..12],
        &h[13..16],
        &h[17..20],
        &h[20..32]
    )
}

fn iso_now(ts_ms: u64) -> String {
    // Simple UTC epoch seconds formatted cleanly without extra chrono crate
    let secs = ts_ms / 1000;
    let days = secs / 86400;
    let rem = secs % 86400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    let (y, m, d) = civil_from_days(days as i64);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, m, d, hh, mm, ss)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn bcf21_zip_contains_version_markup_and_viewpoint() {
        let data = IssuesFile {
            schema: "bimmux.issues/1".to_string(),
            issues: vec![IssueTicket {
                id: "iss-001".to_string(),
                title: "Window sill height clash".to_string(),
                description: "Check sill vs structural slab edge.".to_string(),
                status: "open".to_string(),
                priority: "high".to_string(),
                author: "architect".to_string(),
                created_at: "2026-12-19T12:00:00Z".to_string(),
                updated_at: "2026-12-19T12:00:00Z".to_string(),
                element_keys: vec!["win-01".to_string(), "wall-n".to_string()],
                camera_state: Some(serde_json::json!({
                    "pos": [10.0, -8.0, 6.0],
                    "target": [2.0, 2.0, 1.5],
                    "up": [0.0, 0.0, 1.0],
                    "ortho": false
                })),
                section_box: None,
                clash_id: None,
                comments: vec![IssueComment {
                    id: "c-1".to_string(),
                    author: "lead".to_string(),
                    created_at: "2026-12-19T12:05:00Z".to_string(),
                    body: "Raise sill by 150 mm.".to_string(),
                }],
            }],
        };

        let bytes = export_bcf21_zip("SampleHouse", &data).expect("BCF ZIP export failed");
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("invalid ZIP");

        let mut names = Vec::new();
        let mut markup = String::new();
        let mut viewpoint = String::new();
        for i in 0..archive.len() {
            let mut f = archive.by_index(i).unwrap();
            let name = f.name().unwrap().to_string();
            if name.ends_with("markup.bcf") {
                f.read_to_string(&mut markup).unwrap();
            } else if name.ends_with("viewpoint.bcfv") {
                f.read_to_string(&mut viewpoint).unwrap();
            }
            names.push(name);
        }

        assert!(names.iter().any(|n| n == "bcf.version"));
        assert!(names.iter().any(|n| n.ends_with("/markup.bcf")));
        assert!(names.iter().any(|n| n.ends_with("/viewpoint.bcfv")));
        assert!(markup.contains("Window sill height clash"));
        assert!(markup.contains("Raise sill by 150 mm."));
        assert!(viewpoint.contains("win-01"));
        assert!(viewpoint.contains("<PerspectiveCamera>"));
    }
}
