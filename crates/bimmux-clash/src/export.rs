//! Exporters for `bimmux clash`:
//! - Official buildingSMART BCF 2.1 (`.bcfzip`) via shared `bimmux_workspace::bcf`
//! - RFC-4180 CSV spreadsheet export
//! - Standalone interactive `{arch++}` monochrome HTML clash report

use crate::types::{ClashFinding, ClashReport};
use bimmux_ir::errors::{format_unix_iso8601, now_ms, CliError, EXIT_INTERNAL};
use bimmux_workspace::bcf::{
    write_bcf21_zip_to_file, BcfCamera, BcfColorGroup, BcfComponent, BcfTopic,
};
use std::fs;
use std::path::Path;

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn finding_to_bcf_topic(f: &ClashFinding, created_iso: &str) -> BcfTopic {
    let cx = f.location_mm[0] / 1000.0;
    let cy = f.location_mm[1] / 1000.0;
    let cz = f.location_mm[2] / 1000.0;

    let dx = (f.bbox_max_mm[0] - f.bbox_min_mm[0]).max(500.0) / 1000.0;
    let dy = (f.bbox_max_mm[1] - f.bbox_min_mm[1]).max(500.0) / 1000.0;
    let dz = (f.bbox_max_mm[2] - f.bbox_min_mm[2]).max(500.0) / 1000.0;
    let dist = ((dx * dx + dy * dy + dz * dz).sqrt() * 1.8).clamp(2.5, 25.0);

    let dir = [-0.57735027, 0.57735027, -0.57735027];
    let pos_m = [cx - dir[0] * dist, cy - dir[1] * dist, cz - dir[2] * dist];
    let up = [-0.40824829, 0.40824829, 0.81649658];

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

    let comp_a = BcfComponent {
        ifc_guid: (f.element_a.ifc_guid.len() == 22).then(|| f.element_a.ifc_guid.clone()),
        originating_system: "bimmux".to_string(),
        authoring_tool_id: auth_a,
    };
    let comp_b = BcfComponent {
        ifc_guid: (f.element_b.ifc_guid.len() == 22).then(|| f.element_b.ifc_guid.clone()),
        originating_system: "bimmux".to_string(),
        authoring_tool_id: auth_b,
    };

    let priority = match f.severity.as_str() {
        "critical" => "Critical",
        "major" => "Major",
        _ => "Normal",
    };
    let snap_bytes = f.snapshot_path.as_deref().and_then(|p| fs::read(p).ok());

    BcfTopic {
        stable_seed: format!("{}:{}:{}", f.rule, f.element_a.id, f.element_b.id),
        topic_type: "Clash".to_string(),
        topic_status: "Active".to_string(),
        title: format!(
            "[{} {}] {} vs {}",
            f.cluster_id,
            f.clash_type.to_uppercase(),
            f.element_a.name,
            f.element_b.name
        ),
        priority: priority.to_string(),
        index: f.id.trim_start_matches("C-").parse::<u32>().unwrap_or(1),
        labels: vec![f.clash_type.clone(), f.cluster_id.clone(), f.rule.clone()],
        creation_date: created_iso.to_string(),
        creation_author: "bimmux-clash".to_string(),
        description: format!(
            "{}\nLocation (mm): [{:.1}, {:.1}, {:.1}]\nElement A: {} ({}, id={})\nElement B: {} ({}, id={})",
            f.message,
            f.location_mm[0],
            f.location_mm[1],
            f.location_mm[2],
            f.element_a.name,
            f.element_a.category,
            f.element_a.id,
            f.element_b.name,
            f.element_b.category,
            f.element_b.id
        ),
        selection: vec![comp_a.clone(), comp_b.clone()],
        coloring: vec![
            BcfColorGroup {
                color_argb: "FFE53935".to_string(),
                components: vec![comp_a],
            },
            BcfColorGroup {
                color_argb: "FF1E88E5".to_string(),
                components: vec![comp_b],
            },
        ],
        camera: BcfCamera {
            pos_m,
            dir,
            up,
            fov_deg: 60.0,
        },
        comments: Vec::new(),
        snapshot_png: snap_bytes,
    }
}

/// Write a standard buildingSMART BCF 2.1 archive (`.bcfzip`).
pub fn write_bcf_zip(path: &Path, report: &ClashReport) -> Result<(), CliError> {
    let created_iso = format_unix_iso8601(now_ms() as u128);
    let topics: Vec<BcfTopic> = report
        .clashes
        .iter()
        .map(|f| finding_to_bcf_topic(f, &created_iso))
        .collect();
    write_bcf21_zip_to_file(path, None, &topics)
        .map_err(|e| CliError::new(EXIT_INTERNAL, "BCF_WRITE_ERROR", format!("Failed writing BCF: {}", e)))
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
        fs::create_dir_all(parent)
            .map_err(|e| CliError::new(EXIT_INTERNAL, "IO_ERROR", e.to_string()))?;
    }
    let mut out = String::from(
        "id,cluster_id,rule,type,severity,penetration_mm,clearance_mm,x_mm,y_mm,z_mm,element_a,category_a,id_a,element_b,category_b,id_b,message\n",
    );
    for f in &report.clashes {
        let clr = f
            .clearance_mm
            .map(|v| format!("{:.1}", v))
            .unwrap_or_default();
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
        CliError::new(
            EXIT_INTERNAL,
            "IO_ERROR",
            format!("Failed writing CSV '{}': {}", path.display(), e),
        )
    })
}

pub fn write_html_report(path: &Path, report: &ClashReport) -> Result<(), CliError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| CliError::new(EXIT_INTERNAL, "IO_ERROR", e.to_string()))?;
    }
    let s = &report.summary;
    let hard_cnt = s.by_type.get("hard").copied().unwrap_or(0)
        + s.by_type.get("containment").copied().unwrap_or(0);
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
<title>bimmux clash report — {{arch++}}</title>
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
  <h1>{{arch++}} <span class="muted">/ bimmux clash report</span></h1>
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
        total_col = if s.total_clashes == 0 {
            "var(--grn)"
        } else {
            "var(--red)"
        },
        total = s.total_clashes,
        clusters = s.clusters,
        hard = hard_cnt,
        clr = clr_cnt,
        dup = dup_cnt,
        rows = rows_html,
    );

    fs::write(path, html).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "IO_ERROR",
            format!("Failed writing HTML '{}': {}", path.display(), e),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bodies_from_ir, run_clash_detection, ClashMatrixConfig};
    use serde_json::json;
    use std::fs::File;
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

        let tmp = std::env::temp_dir().join("bimmux_test_clash_bcf.bcfzip");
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
