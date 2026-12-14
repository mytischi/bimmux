//! Exporters for `bimpipe clash`:
//! - Official buildingSMART BCF 2.1 (`.bcfzip`) with PerspectiveCamera + IfcGuid Selection/Coloring
//! - RFC-4180 CSV spreadsheet export
//! - Standalone interactive `{arch++}` monochrome HTML clash report

use crate::clash::{ClashFinding, ClashReport};
use crate::errors::{format_unix_iso8601, CliError, EXIT_INTERNAL};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Deterministic RFC-4122 UUID derived from SHA-256 of seed (stable across re-runs for BCF tracking!).
fn deterministic_uuid(seed: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&hasher.finalize()[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn component_xml(ifc_guid: &str, auth_id: &str) -> String {
    let mut attrs = String::new();
    if !ifc_guid.is_empty() && ifc_guid.len() == 22 {
        attrs.push_str(&format!(" IfcGuid=\"{}\"", xml_escape(ifc_guid)));
    }
    let inner = if !auth_id.is_empty() {
        format!(
            "<OriginatingSystem>bimpipe</OriginatingSystem><AuthoringToolId>{}</AuthoringToolId>",
            xml_escape(auth_id)
        )
    } else {
        "<OriginatingSystem>bimpipe</OriginatingSystem>".to_string()
    };
    format!("<Component{}>{}</Component>", attrs, inner)
}

fn build_viewpoint_xml(vp_guid: &str, f: &ClashFinding) -> String {
    // BCF coordinates are in METERS
    let cx = f.location_mm[0] / 1000.0;
    let cy = f.location_mm[1] / 1000.0;
    let cz = f.location_mm[2] / 1000.0;

    let dx = (f.bbox_max_mm[0] - f.bbox_min_mm[0]).max(500.0) / 1000.0;
    let dy = (f.bbox_max_mm[1] - f.bbox_min_mm[1]).max(500.0) / 1000.0;
    let dz = (f.bbox_max_mm[2] - f.bbox_min_mm[2]).max(500.0) / 1000.0;
    let dist = ((dx * dx + dy * dy + dz * dz).sqrt() * 1.8).clamp(2.5, 25.0);

    // SE isometric camera direction looking toward clash centroid
    let dir_x = -0.57735027;
    let dir_y = 0.57735027;
    let dir_z = -0.57735027;
    let cam_x = cx - dir_x * dist;
    let cam_y = cy - dir_y * dist;
    let cam_z = cz - dir_z * dist;

    // Orthogonal Up vector for isometric direction (-1, 1, -1)/sqrt(3): (-1, 1, 2)/sqrt(6)
    let up_x = -0.40824829;
    let up_y = 0.40824829;
    let up_z = 0.81649658;

    let auth_a = f
        .element_a
        .element_id
        .map(|i| i.to_string())
        .unwrap_or_else(|| f.element_a.unique_id.clone());
    let auth_b = f
        .element_b
        .element_id
        .map(|i| i.to_string())
        .unwrap_or_else(|| f.element_b.unique_id.clone());
    let comp_a = component_xml(&f.element_a.ifc_guid, &auth_a);
    let comp_b = component_xml(&f.element_b.ifc_guid, &auth_b);

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<VisualizationInfo Guid="{vp_guid}">
  <Components>
    <Selection>
      {comp_a}
      {comp_b}
    </Selection>
    <Visibility DefaultVisibility="true" />
    <Coloring>
      <Color Color="FFE53935">
        {comp_a}
      </Color>
      <Color Color="FF1E88E5">
        {comp_b}
      </Color>
    </Coloring>
  </Components>
  <PerspectiveCamera>
    <CameraViewPoint><X>{cam_x:.4}</X><Y>{cam_y:.4}</Y><Z>{cam_z:.4}</Z></CameraViewPoint>
    <CameraDirection><X>{dir_x:.6}</X><Y>{dir_y:.6}</Y><Z>{dir_z:.6}</Z></CameraDirection>
    <CameraUpVector><X>{up_x:.6}</X><Y>{up_y:.6}</Y><Z>{up_z:.6}</Z></CameraUpVector>
    <FieldOfView>60</FieldOfView>
  </PerspectiveCamera>
</VisualizationInfo>
"#
    )
}

fn build_markup_xml(topic_guid: &str, vp_guid: &str, created_iso: &str, f: &ClashFinding, has_snapshot: bool) -> String {
    let title = format!(
        "[{} {}] {} vs {}",
        f.cluster_id,
        f.clash_type.to_uppercase(),
        f.element_a.name,
        f.element_b.name
    );
    let priority = match f.severity.as_str() {
        "critical" => "Critical",
        "major" => "Major",
        _ => "Normal",
    };
    let snap_tag = if has_snapshot {
        "\n    <Snapshot>snapshot.png</Snapshot>"
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Markup>
  <Topic Guid="{topic_guid}" TopicType="Clash" TopicStatus="Active">
    <Title>{title}</Title>
    <Priority>{priority}</Priority>
    <Index>{index}</Index>
    <Labels>
      <Label>{clash_type}</Label>
      <Label>{cluster_id}</Label>
      <Label>{rule}</Label>
    </Labels>
    <CreationDate>{created_iso}</CreationDate>
    <CreationAuthor>bimpipe-clash</CreationAuthor>
    <Description>{desc}
Location (mm): [{lx:.1}, {ly:.1}, {lz:.1}]
Element A: {ea_name} ({ea_cat}, id={ea_id})
Element B: {eb_name} ({eb_cat}, id={eb_id})</Description>
  </Topic>
  <Viewpoints Guid="{vp_guid}">
    <Viewpoint>viewpoint.bcfv</Viewpoint>{snap_tag}
  </Viewpoints>
</Markup>
"#,
        topic_guid = topic_guid,
        title = xml_escape(&title),
        priority = priority,
        index = f.id.trim_start_matches("C-").parse::<u32>().unwrap_or(1),
        clash_type = xml_escape(&f.clash_type),
        cluster_id = xml_escape(&f.cluster_id),
        rule = xml_escape(&f.rule),
        created_iso = created_iso,
        desc = xml_escape(&f.message),
        lx = f.location_mm[0],
        ly = f.location_mm[1],
        lz = f.location_mm[2],
        ea_name = xml_escape(&f.element_a.name),
        ea_cat = xml_escape(&f.element_a.category),
        ea_id = xml_escape(&f.element_a.id),
        eb_name = xml_escape(&f.element_b.name),
        eb_cat = xml_escape(&f.element_b.category),
        eb_id = xml_escape(&f.element_b.id),
        vp_guid = vp_guid,
        snap_tag = snap_tag,
    )
}

/// Write a standard buildingSMART BCF 2.1 archive (`.bcfzip`).
pub fn write_bcf_zip(path: &Path, report: &ClashReport) -> Result<(), CliError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            CliError::new(EXIT_INTERNAL, "IO_ERROR", format!("Failed creating BCF parent dir: {}", e))
        })?;
    }
    let file = File::create(path).map_err(|e| {
        CliError::new(EXIT_INTERNAL, "IO_ERROR", format!("Failed creating '{}': {}", path.display(), e))
    })?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let created_iso = format_unix_iso8601(now_ms);

    zip.start_file("bcf.version", opts)
        .and_then(|_| {
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Version VersionId="2.1">
  <DetailedVersion>2.1</DetailedVersion>
</Version>
"#,
            )
            .map_err(zip::result::ZipError::Io)
        })
        .map_err(|e| CliError::new(EXIT_INTERNAL, "BCF_WRITE_ERROR", format!("Failed writing bcf.version: {}", e)))?;

    for f in &report.clashes {
        let topic_guid = deterministic_uuid(&format!("topic:{}:{}:{}", f.rule, f.element_a.id, f.element_b.id));
        let vp_guid = deterministic_uuid(&format!("vp:{}", topic_guid));
        let snap_bytes = f
            .snapshot_path
            .as_deref()
            .and_then(|p| fs::read(p).ok());
        let has_snap = snap_bytes.is_some();

        let markup = build_markup_xml(&topic_guid, &vp_guid, &created_iso, f, has_snap);
        let vp = build_viewpoint_xml(&vp_guid, f);

        zip.start_file(format!("{}/markup.bcf", topic_guid), opts)
            .and_then(|_| zip.write_all(markup.as_bytes()).map_err(zip::result::ZipError::Io))
            .map_err(|e| CliError::new(EXIT_INTERNAL, "BCF_WRITE_ERROR", format!("Failed writing markup.bcf: {}", e)))?;

        zip.start_file(format!("{}/viewpoint.bcfv", topic_guid), opts)
            .and_then(|_| zip.write_all(vp.as_bytes()).map_err(zip::result::ZipError::Io))
            .map_err(|e| CliError::new(EXIT_INTERNAL, "BCF_WRITE_ERROR", format!("Failed writing viewpoint.bcfv: {}", e)))?;

        if let Some(png) = snap_bytes {
            zip.start_file(format!("{}/snapshot.png", topic_guid), opts)
                .and_then(|_| zip.write_all(&png).map_err(zip::result::ZipError::Io))
                .map_err(|e| CliError::new(EXIT_INTERNAL, "BCF_WRITE_ERROR", format!("Failed writing snapshot.png: {}", e)))?;
        }
    }

    zip.finish()
        .map_err(|e| CliError::new(EXIT_INTERNAL, "BCF_WRITE_ERROR", format!("Failed finalizing BCF zip: {}", e)))?;
    Ok(())
}

fn csv_field(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub fn write_csv_report(path: &Path, report: &ClashReport) -> Result<(), CliError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| CliError::new(EXIT_INTERNAL, "IO_ERROR", e.to_string()))?;
    }
    let mut out = String::from(
        "id,cluster_id,rule,type,severity,penetration_mm,clearance_mm,x_mm,y_mm,z_mm,element_a,category_a,id_a,element_b,category_b,id_b,message\n",
    );
    for f in &report.clashes {
        let clr = f.clearance_mm.map(|v| format!("{:.1}", v)).unwrap_or_default();
        out.push_str(&format!(
            "{},{},{},{},{},{:.1},{},{:.1},{:.1},{:.1},{},{},{},{},{},{},{}\n",
            csv_field(&f.id),
            csv_field(&f.cluster_id),
            csv_field(&f.rule),
            csv_field(&f.clash_type),
            csv_field(&f.severity),
            f.penetration_mm,
            clr,
            f.location_mm[0],
            f.location_mm[1],
            f.location_mm[2],
            csv_field(&f.element_a.name),
            csv_field(&f.element_a.category),
            csv_field(&f.element_a.id),
            csv_field(&f.element_b.name),
            csv_field(&f.element_b.category),
            csv_field(&f.element_b.id),
            csv_field(&f.message),
        ));
    }
    fs::write(path, out).map_err(|e| {
        CliError::new(EXIT_INTERNAL, "IO_ERROR", format!("Failed writing CSV '{}': {}", path.display(), e))
    })
}

pub fn write_html_report(path: &Path, report: &ClashReport) -> Result<(), CliError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| CliError::new(EXIT_INTERNAL, "IO_ERROR", e.to_string()))?;
    }
    let s = &report.summary;
    let hard_cnt = s.by_type.get("hard").copied().unwrap_or(0) + s.by_type.get("containment").copied().unwrap_or(0);
    let clr_cnt = s.by_type.get("clearance").copied().unwrap_or(0);
    let dup_cnt = s.by_type.get("duplicate").copied().unwrap_or(0);

    let mut rows_html = String::new();
    for f in &report.clashes {
        let metric = if f.clash_type == "clearance" {
            format!("{:.1} mm gap", f.clearance_mm.unwrap_or(0.0))
        } else {
            format!("{:.1} mm pen", f.penetration_mm)
        };
        rows_html.push_str(&format!(
            "<tr data-type=\"{ct}\" data-sev=\"{sev}\">\
             <td class=\"mono\">{id}</td>\
             <td class=\"mono muted\">{cid}</td>\
             <td><span class=\"tag {ct}\">{ct}</span></td>\
             <td><span class=\"sev {sev}\">{sev}</span></td>\
             <td class=\"mono\">{metric}</td>\
             <td><strong>{ea}</strong><div class=\"sub\">{cat_a} · {lvl_a}</div></td>\
             <td><strong>{eb}</strong><div class=\"sub\">{cat_b} · {lvl_b}</div></td>\
             <td class=\"mono muted\">[{x:.0}, {y:.0}, {z:.0}]</td>\
             <td class=\"muted\">{rule}</td>\
             </tr>\n",
            ct = html_escape(&f.clash_type),
            sev = html_escape(&f.severity),
            id = html_escape(&f.id),
            cid = html_escape(&f.cluster_id),
            metric = metric,
            ea = html_escape(&f.element_a.name),
            cat_a = html_escape(&f.element_a.category),
            lvl_a = html_escape(&f.element_a.level),
            eb = html_escape(&f.element_b.name),
            cat_b = html_escape(&f.element_b.category),
            lvl_b = html_escape(&f.element_b.level),
            x = f.location_mm[0],
            y = f.location_mm[1],
            z = f.location_mm[2],
            rule = html_escape(&f.rule),
        ));
    }

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<title>bimpipe clash report — {{arch++}}</title>
<style>
  :root {{ --bg:#000; --surf:#0b0b0b; --b:rgba(255,255,255,.12); --fg:#ededed; --mut:rgba(255,255,255,.5); --red:#fb7185; --amb:#fbbf24; --cyn:#58d1ff; --grn:#4ade80; }}
  * {{ box-sizing:border-box; margin:0; padding:0; }}
  body {{ background:var(--bg); color:var(--fg); font-family:system-ui,-apple-system,sans-serif; font-size:13px; padding:28px 32px; line-height:1.45; }}
  .mono {{ font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace; }}
  .muted {{ color:var(--mut); }}
  header {{ display:flex; justify-content:space-between; align-items:baseline; padding-bottom:18px; border-bottom:1px solid var(--b); margin-bottom:20px; }}
  h1 {{ font-size:18px; font-weight:500; letter-spacing:-0.02em; }}
  .kpis {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(150px,1fr)); gap:12px; margin-bottom:20px; }}
  .kpi {{ background:var(--surf); border:1px solid var(--b); border-radius:6px; padding:12px 14px; }}
  .kpi .lbl {{ font-size:11px; color:var(--mut); text-transform:uppercase; letter-spacing:.04em; }}
  .kpi .val {{ font-size:22px; font-weight:500; margin-top:4px; }}
  .bar {{ display:flex; gap:8px; flex-wrap:wrap; margin-bottom:14px; align-items:center; }}
  .btn {{ background:transparent; color:var(--fg); border:1px solid var(--b); border-radius:4px; padding:5px 10px; font-size:11.5px; cursor:pointer; }}
  .btn.active, .btn:hover {{ border-color:var(--fg); }}
  input.search {{ margin-left:auto; background:var(--surf); color:var(--fg); border:1px solid var(--b); border-radius:4px; padding:5px 10px; font-size:12px; min-width:220px; }}
  table {{ width:100%; border-collapse:collapse; background:var(--surf); border:1px solid var(--b); border-radius:6px; overflow:hidden; }}
  th, td {{ text-align:left; padding:9px 11px; border-bottom:1px solid var(--b); vertical-align:top; }}
  th {{ font-size:11px; color:var(--mut); text-transform:uppercase; letter-spacing:.04em; font-weight:500; }}
  .sub {{ font-size:11px; color:var(--mut); margin-top:2px; }}
  .tag {{ font-family:ui-monospace,monospace; font-size:10.5px; padding:2px 6px; border-radius:3px; border:1px solid var(--b); text-transform:uppercase; }}
  .tag.hard, .tag.containment {{ color:var(--red); border-color:var(--red); }}
  .tag.clearance {{ color:var(--cyn); border-color:var(--cyn); }}
  .tag.duplicate {{ color:var(--amb); border-color:var(--amb); }}
  .sev.critical {{ color:var(--red); font-weight:500; }}
  .sev.major {{ color:var(--amb); }}
  .sev.minor {{ color:var(--mut); }}
</style>
</head>
<body>
<header>
  <h1>{{arch++}} <span class="muted">/ bimpipe clash report</span></h1>
  <div class="mono muted">{engine} · {ms:.2} ms</div>
</header>
<div class="kpis">
  <div class="kpi"><div class="lbl">Bodies Checked</div><div class="val mono">{bodies}</div></div>
  <div class="kpi"><div class="lbl">Total Clashes</div><div class="val mono" style="color:{total_col}">{total}</div></div>
  <div class="kpi"><div class="lbl">Clusters</div><div class="val mono">{clusters}</div></div>
  <div class="kpi"><div class="lbl">Hard / Contain</div><div class="val mono" style="color:var(--red)">{hard}</div></div>
  <div class="kpi"><div class="lbl">Clearance</div><div class="val mono" style="color:var(--cyn)">{clr}</div></div>
  <div class="kpi"><div class="lbl">Duplicate</div><div class="val mono" style="color:var(--amb)">{dup}</div></div>
</div>
<div class="bar">
  <button class="btn active" onclick="filterType('all',this)">All ({total})</button>
  <button class="btn" onclick="filterType('hard',this)">Hard</button>
  <button class="btn" onclick="filterType('containment',this)">Containment</button>
  <button class="btn" onclick="filterType('clearance',this)">Clearance</button>
  <button class="btn" onclick="filterType('duplicate',this)">Duplicate</button>
  <input class="search mono" id="q" placeholder="Filter by element, cluster, rule..." oninput="applyFilters()" />
</div>
<table>
  <thead>
    <tr><th>ID</th><th>Cluster</th><th>Type</th><th>Severity</th><th>Metric</th><th>Element A</th><th>Element B</th><th>Location (mm)</th><th>Rule</th></tr>
  </thead>
  <tbody id="rows">
    {rows}
  </tbody>
</table>
<script>
let curType = 'all';
function filterType(t, btn) {{
  curType = t;
  document.querySelectorAll('.bar .btn').forEach(b => b.classList.remove('active'));
  btn.classList.add('active');
  applyFilters();
}}
function applyFilters() {{
  const q = (document.getElementById('q').value || '').toLowerCase();
  document.querySelectorAll('#rows tr').forEach(tr => {{
    const okT = curType === 'all' || tr.dataset.type === curType;
    const okQ = !q || tr.textContent.toLowerCase().includes(q);
    tr.style.display = (okT && okQ) ? '' : 'none';
  }});
}}
</script>
</body>
</html>
"#,
        engine = html_escape(&s.engine),
        ms = s.elapsed_ms,
        bodies = s.bodies_checked,
        total_col = if s.total_clashes == 0 { "var(--grn)" } else { "var(--red)" },
        total = s.total_clashes,
        clusters = s.clusters,
        hard = hard_cnt,
        clr = clr_cnt,
        dup = dup_cnt,
        rows = rows_html,
    );

    fs::write(path, html).map_err(|e| {
        CliError::new(EXIT_INTERNAL, "IO_ERROR", format!("Failed writing HTML '{}': {}", path.display(), e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clash::{bodies_from_ir, run_clash_detection, ClashMatrixConfig};
    use serde_json::json;
    use std::io::Read;

    #[test]
    fn writes_valid_bcf_2_1_zip_archive() {
        let ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/1",
                    "kind": "wall",
                    "level": "L1",
                    "curve": {"type": "line", "start": [3000, 0, 0], "end": [3000, 5000, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "beam/1",
                    "kind": "beam",
                    "level": "L1",
                    "curve": {"type": "line", "start": [1000, 2500, 2000], "end": [5000, 2500, 2000]}
                }
            ]
        });
        let bodies = bodies_from_ir(&ir, "unit");
        let rep = run_clash_detection(&bodies, &ClashMatrixConfig::default());
        assert_eq!(rep.clashes.len(), 1);

        let tmp = std::env::temp_dir().join("bimpipe_test_clash_bcf.bcfzip");
        write_bcf_zip(&tmp, &rep).unwrap();
        let file = File::open(&tmp).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut names = Vec::new();
        for i in 0..archive.len() {
            let mut f = archive.by_index(i).unwrap();
            let fname = f.name().unwrap().to_string();
            if fname == "bcf.version" {
                let mut s = String::new();
                f.read_to_string(&mut s).unwrap();
                assert!(s.contains("VersionId=\"2.1\""));
            }
            names.push(fname);
        }
        assert!(names.iter().any(|n| n == "bcf.version"));
        assert!(names.iter().any(|n| n.ends_with("/markup.bcf")));
        assert!(names.iter().any(|n| n.ends_with("/viewpoint.bcfv")));
        let _ = fs::remove_file(&tmp);
    }
}
