//! Single canonical buildingSMART BCF 2.1 ZIP exporter shared by `bimmux clash` and `bimmux Cockpit`.
//!
//! Guarantees:
//! - Deterministic RFC-4122 UUIDs derived from stable topic/ticket/clash IDs (never list indices!)
//! - Valid BCF 2.1 `visinfo.xsd` `<Component>` child elements (`<OriginatingSystem>`, `<AuthoringToolId>`)
//! - Optional `IfcGuid` attribute when a 22-char IFC GlobalId is present
//! - Optional `<Coloring>`, `<Comments>`, and embedded `snapshot.png`

use crate::issues::{IssueTicket, IssuesStore};
use bimmux_ir::errors::{deterministic_uuid, format_unix_iso8601, now_ms};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[derive(Debug, Clone)]
pub struct BcfComponent {
    pub ifc_guid: Option<String>,
    pub originating_system: String,
    pub authoring_tool_id: String,
}

#[derive(Debug, Clone)]
pub struct BcfColorGroup {
    /// ARGB hex color without `#` (e.g. `"FFE53935"`).
    pub color_argb: String,
    pub components: Vec<BcfComponent>,
}

#[derive(Debug, Clone)]
pub struct BcfCamera {
    pub pos_m: [f64; 3],
    pub dir: [f64; 3],
    pub up: [f64; 3],
    pub fov_deg: f64,
}

#[derive(Debug, Clone)]
pub struct BcfComment {
    pub stable_seed: String,
    pub date_iso: String,
    pub author: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct BcfTopic {
    pub stable_seed: String,
    pub topic_type: String,
    pub topic_status: String,
    pub title: String,
    pub priority: String,
    pub index: u32,
    pub labels: Vec<String>,
    pub creation_date: String,
    pub creation_author: String,
    pub description: String,
    pub selection: Vec<BcfComponent>,
    pub coloring: Vec<BcfColorGroup>,
    pub camera: BcfCamera,
    pub comments: Vec<BcfComment>,
    pub snapshot_png: Option<Vec<u8>>,
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn component_xml(c: &BcfComponent) -> String {
    let mut attrs = String::new();
    if let Some(ref g) = c.ifc_guid {
        if g.len() == 22 {
            attrs.push_str(&format!(" IfcGuid=\"{}\"", xml_escape(g)));
        }
    }
    let sys = if c.originating_system.is_empty() {
        "bimmux"
    } else {
        c.originating_system.as_str()
    };
    let inner = if !c.authoring_tool_id.is_empty() {
        format!(
            "<OriginatingSystem>{}</OriginatingSystem><AuthoringToolId>{}</AuthoringToolId>",
            xml_escape(sys),
            xml_escape(&c.authoring_tool_id)
        )
    } else {
        format!("<OriginatingSystem>{}</OriginatingSystem>", xml_escape(sys))
    };
    format!("<Component{}>{}</Component>", attrs, inner)
}

fn build_viewpoint_xml(vp_guid: &str, topic: &BcfTopic) -> String {
    let mut sel_xml = String::new();
    for c in &topic.selection {
        sel_xml.push_str("      ");
        sel_xml.push_str(&component_xml(c));
        sel_xml.push('\n');
    }

    let mut color_xml = String::new();
    if !topic.coloring.is_empty() {
        color_xml.push_str("    <Coloring>\n");
        for grp in &topic.coloring {
            color_xml.push_str(&format!(
                "      <Color Color=\"{}\">\n",
                xml_escape(&grp.color_argb)
            ));
            for c in &grp.components {
                color_xml.push_str("        ");
                color_xml.push_str(&component_xml(c));
                color_xml.push('\n');
            }
            color_xml.push_str("      </Color>\n");
        }
        color_xml.push_str("    </Coloring>\n");
    }

    let cam = &topic.camera;
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<VisualizationInfo Guid=\"{vp_guid}\">\n\
  <Components>\n\
    <Selection>\n\
{sel_xml}\
    </Selection>\n\
    <Visibility DefaultVisibility=\"true\" />\n\
{color_xml}\
  </Components>\n\
  <PerspectiveCamera>\n\
    <CameraViewPoint><X>{cx:.4}</X><Y>{cy:.4}</Y><Z>{cz:.4}</Z></CameraViewPoint>\n\
    <CameraDirection><X>{dx:.6}</X><Y>{dy:.6}</Y><Z>{dz:.6}</Z></CameraDirection>\n\
    <CameraUpVector><X>{ux:.6}</X><Y>{uy:.6}</Y><Z>{uz:.6}</Z></CameraUpVector>\n\
    <FieldOfView>{fov:.0}</FieldOfView>\n\
  </PerspectiveCamera>\n\
</VisualizationInfo>\n",
        vp_guid = vp_guid,
        sel_xml = sel_xml,
        color_xml = color_xml,
        cx = cam.pos_m[0],
        cy = cam.pos_m[1],
        cz = cam.pos_m[2],
        dx = cam.dir[0],
        dy = cam.dir[1],
        dz = cam.dir[2],
        ux = cam.up[0],
        uy = cam.up[1],
        uz = cam.up[2],
        fov = cam.fov_deg,
    )
}

fn build_markup_xml(topic_guid: &str, vp_guid: &str, topic: &BcfTopic) -> String {
    let mut labels_xml = String::new();
    if !topic.labels.is_empty() {
        labels_xml.push_str("    <Labels>\n");
        for l in &topic.labels {
            labels_xml.push_str(&format!("      <Label>{}</Label>\n", xml_escape(l)));
        }
        labels_xml.push_str("    </Labels>\n");
    }

    let mut comments_xml = String::new();
    for c in &topic.comments {
        let cguid = deterministic_uuid(&c.stable_seed);
        comments_xml.push_str(&format!(
            "  <Comment Guid=\"{}\">\n\
    <Date>{}</Date>\n\
    <Author>{}</Author>\n\
    <Comment>{}</Comment>\n\
    <Viewpoint Guid=\"{}\" />\n\
  </Comment>\n",
            cguid,
            xml_escape(&c.date_iso),
            xml_escape(&c.author),
            xml_escape(&c.text),
            vp_guid
        ));
    }

    let snap_tag = if topic.snapshot_png.is_some() {
        "\n    <Snapshot>snapshot.png</Snapshot>"
    } else {
        ""
    };

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<Markup>\n\
  <Topic Guid=\"{topic_guid}\" TopicType=\"{ttype}\" TopicStatus=\"{tstatus}\">\n\
    <Title>{title}</Title>\n\
    <Priority>{prio}</Priority>\n\
    <Index>{index}</Index>\n\
{labels_xml}\
    <CreationDate>{cdate}</CreationDate>\n\
    <CreationAuthor>{cauthor}</CreationAuthor>\n\
    <Description>{desc}</Description>\n\
  </Topic>\n\
{comments_xml}\
  <Viewpoints Guid=\"{vp_guid}\">\n\
    <Viewpoint>viewpoint.bcfv</Viewpoint>{snap_tag}\n\
  </Viewpoints>\n\
</Markup>\n",
        topic_guid = topic_guid,
        ttype = xml_escape(&topic.topic_type),
        tstatus = xml_escape(&topic.topic_status),
        title = xml_escape(&topic.title),
        prio = xml_escape(&topic.priority),
        index = topic.index,
        labels_xml = labels_xml,
        cdate = xml_escape(&topic.creation_date),
        cauthor = xml_escape(&topic.creation_author),
        desc = xml_escape(&topic.description),
        comments_xml = comments_xml,
        vp_guid = vp_guid,
        snap_tag = snap_tag,
    )
}

fn write_bcf_to_writer<W: Write + std::io::Seek>(
    writer: W,
    project_name: Option<&str>,
    topics: &[BcfTopic],
) -> Result<W, String> {
    let mut zip = ZipWriter::new(writer);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("bcf.version", opts)
        .map_err(|e| e.to_string())?;
    zip.write_all(
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<Version VersionId=\"2.1\">\n\
  <DetailedVersion>2.1</DetailedVersion>\n\
</Version>\n",
    )
    .map_err(|e| e.to_string())?;

    if let Some(name) = project_name {
        let proj_guid = deterministic_uuid(&format!("bimmux-project:{}", name));
        zip.start_file("project.bcfp", opts)
            .map_err(|e| e.to_string())?;
        let proj_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<ProjectExtension>\n\
  <Project ProjectId=\"{}\">\n\
    <Name>{}</Name>\n\
  </Project>\n\
</ProjectExtension>\n",
            proj_guid,
            xml_escape(name)
        );
        zip.write_all(proj_xml.as_bytes())
            .map_err(|e| e.to_string())?;
    }

    for topic in topics {
        let topic_guid = deterministic_uuid(&format!("topic:{}", topic.stable_seed));
        let vp_guid = deterministic_uuid(&format!("vp:{}", topic.stable_seed));

        let markup = build_markup_xml(&topic_guid, &vp_guid, topic);
        zip.start_file(format!("{}/markup.bcf", topic_guid), opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(markup.as_bytes())
            .map_err(|e| e.to_string())?;

        let vp = build_viewpoint_xml(&vp_guid, topic);
        zip.start_file(format!("{}/viewpoint.bcfv", topic_guid), opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(vp.as_bytes()).map_err(|e| e.to_string())?;

        if let Some(ref png_bytes) = topic.snapshot_png {
            zip.start_file(format!("{}/snapshot.png", topic_guid), opts)
                .map_err(|e| e.to_string())?;
            zip.write_all(png_bytes).map_err(|e| e.to_string())?;
        }
    }

    zip.finish().map_err(|e| e.to_string())
}

pub fn write_bcf21_zip_to_vec(
    project_name: Option<&str>,
    topics: &[BcfTopic],
) -> Result<Vec<u8>, String> {
    let cursor = Cursor::new(Vec::new());
    let finished = write_bcf_to_writer(cursor, project_name, topics)?;
    Ok(finished.into_inner())
}

pub fn write_bcf21_zip_to_file(
    out_path: &Path,
    project_name: Option<&str>,
    topics: &[BcfTopic],
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let file = File::create(out_path).map_err(|e| e.to_string())?;
    write_bcf_to_writer(file, project_name, topics)?;
    Ok(())
}

fn extract_ticket_camera(cam: Option<&Value>) -> BcfCamera {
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
    let pos = pt("pos", [10.0, -10.0, 8.0]);
    let tgt = pt("target", [0.0, 0.0, 1.5]);
    let up = pt("up", [0.0, 0.0, 1.0]);
    let dx = tgt[0] - pos[0];
    let dy = tgt[1] - pos[1];
    let dz = tgt[2] - pos[2];
    let len = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-6);
    BcfCamera {
        pos_m: pos,
        dir: [dx / len, dy / len, dz / len],
        up,
        fov_deg: 50.0,
    }
}

fn ticket_to_bcf_topic(t: &IssueTicket) -> BcfTopic {
    let status = match t.status.as_str() {
        "resolved" => "Closed",
        "in_progress" => "Active",
        _ => "Open",
    };
    let priority = match t.priority.as_str() {
        "critical" => "Critical",
        "high" => "Major",
        "low" => "Minor",
        _ => "Normal",
    };
    let index = t
        .id
        .strip_prefix("ISS-")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1);
    let created = if t.created_at.is_empty() {
        format_unix_iso8601(now_ms() as u128)
    } else {
        t.created_at.clone()
    };

    BcfTopic {
        // Seed ONLY from stable ticket ID (never list index!) so prepending new tickets
        // preserves every existing topic GUID in downstream BCF tools.
        stable_seed: format!("issue:{}", t.id),
        topic_type: "Issue".to_string(),
        topic_status: status.to_string(),
        title: t.title.clone(),
        priority: priority.to_string(),
        index,
        labels: Vec::new(),
        creation_date: created,
        creation_author: if t.author.is_empty() {
            "bimmux".to_string()
        } else {
            t.author.clone()
        },
        description: t.description.clone(),
        selection: t
            .element_keys
            .iter()
            .map(|k| BcfComponent {
                ifc_guid: (k.len() == 22).then(|| k.clone()),
                originating_system: "bimmux".to_string(),
                authoring_tool_id: k.clone(),
            })
            .collect(),
        coloring: Vec::new(),
        camera: extract_ticket_camera(t.camera_state.as_ref()),
        comments: t
            .comments
            .iter()
            .map(|c| BcfComment {
                stable_seed: format!("issue:{}:comment:{}", t.id, c.id),
                date_iso: c.created_at.clone(),
                author: c.author.clone(),
                text: c.body.clone(),
            })
            .collect(),
        snapshot_png: None,
    }
}

/// Export `.bimmux/issues.json` tickets to a standards-compliant buildingSMART BCF 2.1 ZIP buffer.
pub fn export_issues_bcf21_zip(
    project_name: &str,
    data: &IssuesStore,
) -> Result<Vec<u8>, String> {
    let topics: Vec<BcfTopic> = data.issues.iter().map(ticket_to_bcf_topic).collect();
    write_bcf21_zip_to_vec(Some(project_name), &topics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn bcf_topic_guid_is_stable_across_prepend_and_component_xml_is_valid() {
        let t1 = IssueTicket {
            id: "ISS-001".into(),
            title: "Check beam clearance".into(),
            description: "Duct passes near flange".into(),
            status: "open".into(),
            priority: "high".into(),
            author: "arch".into(),
            created_at: "2026-12-21T10:00:00Z".into(),
            updated_at: "2026-12-21T10:00:00Z".into(),
            element_keys: vec!["mep/duct/supply_01".into()],
            camera_state: None,
            section_box: None,
            clash_id: None,
            comments: vec![],
        };
        let t2 = IssueTicket {
            id: "ISS-002".into(),
            title: "Wall join gap".into(),
            ..t1.clone()
        };

        let store_before = IssuesStore {
            schema: "bimmux.issues/1".into(),
            issues: vec![t1.clone()],
        };
        // New tickets are inserted at position 0 in create_issue()
        let store_after = IssuesStore {
            schema: "bimmux.issues/1".into(),
            issues: vec![t2, t1],
        };

        let z1 = export_issues_bcf21_zip("Tower", &store_before).unwrap();
        let z2 = export_issues_bcf21_zip("Tower", &store_after).unwrap();

        let expected_t1_guid = deterministic_uuid("topic:issue:ISS-001");
        let mut a1 = zip::ZipArchive::new(Cursor::new(z1)).unwrap();
        let mut a2 = zip::ZipArchive::new(Cursor::new(z2)).unwrap();

        assert!(a1.by_name(&format!("{}/markup.bcf", expected_t1_guid)).is_ok());
        assert!(a2.by_name(&format!("{}/markup.bcf", expected_t1_guid)).is_ok());

        let mut vp_xml = String::new();
        a2.by_name(&format!("{}/viewpoint.bcfv", expected_t1_guid))
            .unwrap()
            .read_to_string(&mut vp_xml)
            .unwrap();
        // Must use BCF 2.1 child elements, NOT invalid XML attributes on <Component>
        assert!(vp_xml.contains("<Component><OriginatingSystem>bimmux</OriginatingSystem><AuthoringToolId>mep/duct/supply_01</AuthoringToolId></Component>"));
        assert!(!vp_xml.contains("OriginatingSystem=\"bimmux\""));
    }
}
