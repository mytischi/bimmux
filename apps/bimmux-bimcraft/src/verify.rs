//! ARC-142: Geometry verification of Scene/BIM IR v0.3 against BIMCraft's own GLB export.
//!
//! Compares element counts by kind, per-element bounding boxes (default tolerance 1 mm),
//! and closed-body volumes (default tolerance 0.5%) using GLB `extras.guid` matched against
//! IR `extensions.bimcraft_guid`. GLB coordinates are Y-up in metres and converted back to
//! BIMCraft/IR Z-up millimetres (`[x*1000, -z*1000, y*1000]`).

use bimmux_geom::{
    box_prism_along_segment, build_family_instance_v03_parts, build_plain_wall_meshes,
    build_railing_mesh_v03, build_ramp_mesh, build_stair_mesh, column_prism, curtain_parts, extract_curve_loop_xy,
    extruded_polygon_prism_with_holes, oriented_prism_along_segment_3d, parse_curve_endpoints,
    parse_pt3, resolve_beam_dims_mm, resolve_column_dims_mm, resolve_constrained_height_mm,
    resolve_element_mesh, resolve_slab_thickness_with_source, resolve_wall_thickness_with_source,
    wall_curve_mesh, IrV03Context, RawMesh,
};
use bimmux_ir::defaults::geometry_defaults;
use serde::Serialize;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_BBOX_TOL_MM: f64 = 1.0;
pub const DEFAULT_VOL_TOL_PCT: f64 = 0.5;

#[derive(Debug, Clone)]
pub struct VerifyOptions {
    pub glb_path: Option<PathBuf>,
    pub bimcraft_cli: Option<PathBuf>,
    pub bbox_tol_mm: f64,
    pub vol_tol_pct: f64,
    pub only_ids: Option<HashSet<String>>,
    pub origin_shift: [f64; 3],
}

impl Default for VerifyOptions {
    fn default() -> Self {
        Self {
            glb_path: None,
            bimcraft_cli: None,
            bbox_tol_mm: DEFAULT_BBOX_TOL_MM,
            vol_tol_pct: DEFAULT_VOL_TOL_PCT,
            only_ids: None,
            origin_shift: [0.0, 0.0, 0.0],
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct KindCount {
    pub ir: usize,
    pub glb: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyTolerances {
    pub bbox_mm: f64,
    pub volume_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifySummary {
    pub matched_ok: usize,
    pub bbox_only_count: usize,
    pub bbox_only_matched: usize,
    pub differing: usize,
    pub missing_in_ir: usize,
    pub missing_in_glb: usize,
    pub count_mismatches: usize,
    pub skipped: usize,
    pub volume_compared: usize,
    pub volume_skipped: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DifferingElement {
    pub sync_key: String,
    pub kind: String,
    pub guid: String,
    pub reasons: Vec<String>,
    pub bbox_diff_mm: f64,
    pub ir_bbox_mm: [f64; 6],
    pub glb_bbox_mm: [f64; 6],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ir_volume_mm3: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glb_volume_mm3: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_diff_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissingInIr {
    pub guid: String,
    pub kind: String,
    pub glb_category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bimcraft_id: Option<String>,
    pub glb_bbox_mm: [f64; 6],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glb_volume_mm3: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissingInGlb {
    pub sync_key: String,
    pub kind: String,
    pub guid: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkippedElement {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guid: Option<String>,
    pub kind: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyReport {
    pub performed: bool,
    pub passed: bool,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub tolerances: VerifyTolerances,
    pub counts_by_kind: BTreeMap<String, KindCount>,
    pub summary: VerifySummary,
    pub differing: Vec<DifferingElement>,
    pub missing_in_ir: Vec<MissingInIr>,
    pub missing_in_glb: Vec<MissingInGlb>,
    pub skipped: Vec<SkippedElement>,
}

impl VerifyReport {
    pub fn not_performed(source: impl Into<String>, reason: impl Into<String>, opts: &VerifyOptions) -> Self {
        Self {
            performed: false,
            passed: false,
            source: source.into(),
            reason: Some(reason.into()),
            tolerances: VerifyTolerances {
                bbox_mm: opts.bbox_tol_mm,
                volume_pct: opts.vol_tol_pct,
            },
            counts_by_kind: BTreeMap::new(),
            summary: VerifySummary {
                matched_ok: 0,
                bbox_only_count: 0,
                bbox_only_matched: 0,
                differing: 0,
                missing_in_ir: 0,
                missing_in_glb: 0,
                count_mismatches: 0,
                skipped: 0,
                volume_compared: 0,
                volume_skipped: 0,
            },
            differing: Vec::new(),
            missing_in_ir: Vec::new(),
            missing_in_glb: Vec::new(),
            skipped: Vec::new(),
        }
    }

    pub fn format_human(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        if !self.performed {
            let _ = writeln!(
                out,
                "VERIFY NOT PERFORMED: {}",
                self.reason
                    .as_deref()
                    .unwrap_or("No reference geometry available.")
            );
            return out;
        }
        let status = if self.passed { "PASSED" } else { "FAILED" };
        let _ = writeln!(
            out,
            "VERIFY {} (ref: {}, tol: bbox <= {:.2} mm, vol <= {:.2}%)",
            status, self.source, self.tolerances.bbox_mm, self.tolerances.volume_pct
        );
        let _ = writeln!(
            out,
            "  matched_ok={} (bbox_only_matched={}, bbox_only_count={}), differing={}, missing_in_ir={}, missing_in_glb={}, count_mismatches={}, skipped={}, volume_compared={}, volume_skipped={}",
            self.summary.matched_ok,
            self.summary.bbox_only_matched,
            self.summary.bbox_only_count,
            self.summary.differing,
            self.summary.missing_in_ir,
            self.summary.missing_in_glb,
            self.summary.count_mismatches,
            self.summary.skipped,
            self.summary.volume_compared,
            self.summary.volume_skipped
        );
        if self.summary.bbox_only_matched > 0 {
            let _ = writeln!(
                out,
                "  note: {} of {} matched element(s) verified by bounding box only (volume skipped).",
                self.summary.bbox_only_matched, self.summary.matched_ok
            );
        }
        if !self.counts_by_kind.is_empty() {
            let _ = writeln!(out, "  counts by kind (ir / glb):");
            for (kind, c) in &self.counts_by_kind {
                let mark = if c.ir == c.glb { "ok" } else { "DIFF" };
                let _ = writeln!(out, "    {:<18} {:>4} / {:<4} [{}]", kind, c.ir, c.glb, mark);
            }
        }
        if !self.missing_in_ir.is_empty() {
            let _ = writeln!(out, "  missing in IR ({}):", self.missing_in_ir.len());
            for m in &self.missing_in_ir {
                let _ = writeln!(
                    out,
                    "    - kind={} category={} guid={} id={}",
                    m.kind,
                    m.glb_category,
                    m.guid,
                    m.bimcraft_id.as_deref().unwrap_or("-")
                );
            }
        }
        if !self.missing_in_glb.is_empty() {
            let _ = writeln!(out, "  missing in GLB ({}):", self.missing_in_glb.len());
            for m in &self.missing_in_glb {
                let _ = writeln!(
                    out,
                    "    - sync_key={} kind={} guid={}",
                    m.sync_key, m.kind, m.guid
                );
            }
        }
        if !self.differing.is_empty() {
            let _ = writeln!(out, "  differing elements ({}):", self.differing.len());
            for d in &self.differing {
                let vol_part = match d.volume_diff_pct {
                    Some(vp) => format!(", vol_diff={:.2}%", vp),
                    None => String::new(),
                };
                let _ = writeln!(
                    out,
                    "    - sync_key={} kind={} [{}] bbox_diff={:.2} mm{}",
                    d.sync_key,
                    d.kind,
                    d.reasons.join("+"),
                    d.bbox_diff_mm,
                    vol_part
                );
            }
        }
        if !self.skipped.is_empty() {
            let _ = writeln!(out, "  skipped elements ({}):", self.skipped.len());
            for s in &self.skipped {
                let id_str = s
                    .sync_key
                    .as_deref()
                    .or(s.guid.as_deref())
                    .unwrap_or("-");
                let _ = writeln!(out, "    - {} (kind={}): {}", id_str, s.kind, s.reason);
            }
        }
        out
    }

    pub fn print_human(&self) {
        print!("{}", self.format_human());
    }
}

/// Entry point for `bimmux-bimcraft read --verify`.
pub fn verify_ir_against_bimcraft(
    bimc_path: &Path,
    ir: &Value,
    opts: &VerifyOptions,
) -> VerifyReport {
    let (glb_bytes, source_label) = match load_reference_glb(bimc_path, opts) {
        Ok(pair) => pair,
        Err((src, reason)) => return VerifyReport::not_performed(src, reason, opts),
    };
    verify_ir_against_glb_bytes(ir, &glb_bytes, &source_label, opts)
}

/// Pure in-memory verification against GLB bytes (used by both CLI and unit tests).
pub fn verify_ir_against_glb_bytes(
    ir: &Value,
    glb_bytes: &[u8],
    source_label: &str,
    opts: &VerifyOptions,
) -> VerifyReport {
    let parsed = match parse_glb(glb_bytes, opts.origin_shift) {
        Ok(p) => p,
        Err(reason) => return VerifyReport::not_performed(source_label, reason, opts),
    };

    if parsed.nodes.is_empty() {
        return VerifyReport::not_performed(
            source_label,
            "Reference GLB contains no mesh geometry nodes; geometry check was NOT performed.",
            opts,
        );
    }

    let mut skipped: Vec<SkippedElement> = Vec::new();
    for _ in 0..parsed.missing_guid_nodes {
        skipped.push(SkippedElement {
            sync_key: None,
            guid: None,
            kind: "unknown".to_string(),
            reason: "glb_node_missing_guid".to_string(),
        });
    }

    // Filter GLB nodes: separate linked nodes and optional --only-ids filter
    let mut glb_by_guid: BTreeMap<String, GlbNodeGeom> = BTreeMap::new();
    for node in parsed.nodes {
        if node.linked {
            skipped.push(SkippedElement {
                sync_key: None,
                guid: Some(node.guid),
                kind: map_glb_category_to_ir_kind(&node.category),
                reason: "linked_glb_node".to_string(),
            });
            continue;
        }
        if let Some(ref filter) = opts.only_ids {
            if let Some(ref id_s) = node.bimcraft_id {
                if !filter.contains(id_s) {
                    continue;
                }
            }
        }
        glb_by_guid.insert(node.guid.clone(), node);
    }

    if glb_by_guid.is_empty() {
        return VerifyReport::not_performed(
            source_label,
            "Reference GLB contains no comparable local element nodes; geometry check was NOT performed.",
            opts,
        );
    }

    let ir_geoms = build_all_ir_element_geoms(ir);

    let mut counts_by_kind: BTreeMap<String, KindCount> = BTreeMap::new();
    let mut ir_by_guid: HashMap<String, IrElementGeom> = HashMap::new();
    let mut non_solid_guids: HashSet<String> = HashSet::new();

    for item in ir_geoms {
        if item.non_solid_kind {
            if let Some(ref g) = item.guid {
                non_solid_guids.insert(g.clone());
            }
            skipped.push(SkippedElement {
                sync_key: Some(item.sync_key),
                guid: item.guid,
                kind: item.kind,
                reason: "no_3d_solid_in_glb".to_string(),
            });
            continue;
        }
        let Some(ref guid) = item.guid else {
            counts_by_kind
                .entry(item.kind.clone())
                .or_insert(KindCount { ir: 0, glb: 0 })
                .ir += 1;
            skipped.push(SkippedElement {
                sync_key: Some(item.sync_key),
                guid: None,
                kind: item.kind,
                reason: "missing_bimcraft_guid".to_string(),
            });
            continue;
        };
        if item.is_split_part {
            if let Some(existing) = ir_by_guid.get_mut(guid) {
                existing.stats = merge_mesh_stats(existing.stats.take(), item.stats);
                continue;
            }
        }
        counts_by_kind
            .entry(item.kind.clone())
            .or_insert(KindCount { ir: 0, glb: 0 })
            .ir += 1;
        ir_by_guid.insert(guid.clone(), item);
    }

    for node in glb_by_guid.values() {
        let kind = map_glb_category_to_ir_kind(&node.category);
        counts_by_kind
            .entry(kind)
            .or_insert(KindCount { ir: 0, glb: 0 })
            .glb += 1;
    }

    let mut differing: Vec<DifferingElement> = Vec::new();
    let mut missing_in_ir: Vec<MissingInIr> = Vec::new();
    let mut missing_in_glb: Vec<MissingInGlb> = Vec::new();
    let mut matched_ok = 0usize;
    let mut bbox_only_count = 0usize;
    let mut bbox_only_matched = 0usize;
    let mut volume_compared = 0usize;
    let mut volume_skipped = 0usize;

    // 1. Check every GLB node against IR
    for (guid, gnode) in &glb_by_guid {
        let gkind = map_glb_category_to_ir_kind(&gnode.category);
        let Some(ir_el) = ir_by_guid.get(guid) else {
            if non_solid_guids.contains(guid) {
                continue;
            }
            missing_in_ir.push(MissingInIr {
                guid: guid.clone(),
                kind: gkind,
                glb_category: gnode.category.clone(),
                bimcraft_id: gnode.bimcraft_id.clone(),
                glb_bbox_mm: round_bbox(gnode.stats.bbox),
                glb_volume_mm3: gnode.stats.volume_mm3.map(round2),
            });
            continue;
        };

        let Some(ref ir_stats) = ir_el.stats else {
            skipped.push(SkippedElement {
                sync_key: Some(ir_el.sync_key.clone()),
                guid: Some(guid.clone()),
                kind: ir_el.kind.clone(),
                reason: "no_ir_mesh".to_string(),
            });
            continue;
        };

        let bbox_diff = max_bbox_diff_mm(ir_stats.bbox, gnode.stats.bbox);
        let mut reasons: Vec<String> = Vec::new();
        if bbox_diff > opts.bbox_tol_mm {
            reasons.push("bbox".to_string());
        }

        let mut is_bbox_only = false;
        let (ir_vol, glb_vol, vol_diff_pct) = match (ir_stats.volume_mm3, gnode.stats.volume_mm3) {
            (Some(iv), Some(gv)) if gv > 1.0 => {
                volume_compared += 1;
                let pct = ((iv - gv).abs() / gv) * 100.0;
                if pct > opts.vol_tol_pct {
                    reasons.push("volume".to_string());
                }
                (Some(round2(iv)), Some(round2(gv)), Some(round3(pct)))
            }
            _ => {
                is_bbox_only = true;
                bbox_only_count += 1;
                volume_skipped += 1;
                let reason = match (ir_stats.is_closed, gnode.stats.is_closed) {
                    (false, false) => "volume_skipped_open_ir_and_glb_mesh",
                    (false, true) => "volume_skipped_open_ir_mesh",
                    (true, false) => "volume_skipped_open_glb_mesh",
                    (true, true) => "volume_skipped_zero_volume",
                };
                skipped.push(SkippedElement {
                    sync_key: Some(ir_el.sync_key.clone()),
                    guid: Some(guid.clone()),
                    kind: ir_el.kind.clone(),
                    reason: reason.to_string(),
                });
                (
                    ir_stats.volume_mm3.map(round2),
                    gnode.stats.volume_mm3.map(round2),
                    None,
                )
            }
        };

        if reasons.is_empty() {
            matched_ok += 1;
            if is_bbox_only {
                bbox_only_matched += 1;
            }
        } else {
            differing.push(DifferingElement {
                sync_key: ir_el.sync_key.clone(),
                kind: ir_el.kind.clone(),
                guid: guid.clone(),
                reasons,
                bbox_diff_mm: round3(bbox_diff),
                ir_bbox_mm: round_bbox(ir_stats.bbox),
                glb_bbox_mm: round_bbox(gnode.stats.bbox),
                ir_volume_mm3: ir_vol,
                glb_volume_mm3: glb_vol,
                volume_diff_pct: vol_diff_pct,
            });
        }
    }

    // 2. Check 3D IR elements missing from GLB
    let mut missing_glb_list: Vec<MissingInGlb> = ir_by_guid
        .iter()
        .filter(|(guid, _)| !glb_by_guid.contains_key(*guid))
        .map(|(guid, el)| MissingInGlb {
            sync_key: el.sync_key.clone(),
            kind: el.kind.clone(),
            guid: guid.clone(),
        })
        .collect();
    missing_glb_list.sort_by(|a, b| a.sync_key.cmp(&b.sync_key));
    missing_in_glb.extend(missing_glb_list);

    differing.sort_by(|a, b| a.sync_key.cmp(&b.sync_key));
    skipped.sort_by(|a, b| {
        (
            a.sync_key.as_deref().unwrap_or(""),
            a.guid.as_deref().unwrap_or(""),
            a.reason.as_str(),
        )
            .cmp(&(
                b.sync_key.as_deref().unwrap_or(""),
                b.guid.as_deref().unwrap_or(""),
                b.reason.as_str(),
            ))
    });

    let count_mismatches = counts_by_kind.values().filter(|c| c.ir != c.glb).count();
    let passed = count_mismatches == 0
        && missing_in_ir.is_empty()
        && missing_in_glb.is_empty()
        && differing.is_empty();

    VerifyReport {
        performed: true,
        passed,
        source: source_label.to_string(),
        reason: None,
        tolerances: VerifyTolerances {
            bbox_mm: opts.bbox_tol_mm,
            volume_pct: opts.vol_tol_pct,
        },
        counts_by_kind,
        summary: VerifySummary {
            matched_ok,
            bbox_only_count,
            bbox_only_matched,
            differing: differing.len(),
            missing_in_ir: missing_in_ir.len(),
            missing_in_glb: missing_in_glb.len(),
            count_mismatches,
            skipped: skipped.len(),
            volume_compared,
            volume_skipped,
        },
        differing,
        missing_in_ir,
        missing_in_glb,
        skipped,
    }
}

fn load_reference_glb(
    bimc_path: &Path,
    opts: &VerifyOptions,
) -> Result<(Vec<u8>, String), (String, String)> {
    if let Some(ref p) = opts.glb_path {
        let label = p.display().to_string();
        let bytes = fs::read(p).map_err(|e| {
            (
                label.clone(),
                format!(
                    "Failed reading reference GLB '{}': {}; geometry check was NOT performed.",
                    p.display(),
                    e
                ),
            )
        })?;
        return Ok((bytes, label));
    }

    let Some(cli_path) = find_bimcraft_cli(opts.bimcraft_cli.as_deref()) else {
        return Err((
            "none".to_string(),
            "No reference GLB provided (--verify-glb) and bimcraft-cli was not found on PATH or BIMCRAFT_CLI; geometry check was NOT performed.".to_string(),
        ));
    };

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_glb = env::temp_dir().join(format!(
        "bimmux_verify_{}_{}.glb",
        std::process::id(),
        nonce
    ));

    let output = Command::new(&cli_path)
        .arg("convert")
        .arg(bimc_path)
        .arg(&tmp_glb)
        .output()
        .map_err(|e| {
            let _ = fs::remove_file(&tmp_glb);
            (
                cli_path.display().to_string(),
                format!(
                    "Failed running bimcraft-cli '{}': {}; geometry check was NOT performed.",
                    cli_path.display(),
                    e
                ),
            )
        })?;

    if !output.status.success() {
        let _ = fs::remove_file(&tmp_glb);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err((
            cli_path.display().to_string(),
            format!(
                "bimcraft-cli convert failed (exit {}): {}; geometry check was NOT performed.",
                output.status.code().unwrap_or(-1),
                detail
            ),
        ));
    }

    let bytes = fs::read(&tmp_glb).map_err(|e| {
        let _ = fs::remove_file(&tmp_glb);
        (
            cli_path.display().to_string(),
            format!(
                "bimcraft-cli did not produce a readable GLB '{}': {}; geometry check was NOT performed.",
                tmp_glb.display(),
                e
            ),
        )
    })?;
    let _ = fs::remove_file(&tmp_glb);

    Ok((bytes, format!("bimcraft-cli ({})", cli_path.display())))
}

fn find_bimcraft_cli(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
        return None;
    }
    if let Ok(env_p) = env::var("BIMCRAFT_CLI") {
        let p = PathBuf::from(env_p.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let names: &[&str] = if cfg!(windows) {
        &["bimcraft-cli.exe", "bimcraft-cli"]
    } else {
        &["bimcraft-cli"]
    };
    if let Some(path_os) = env::var_os("PATH") {
        for dir in env::split_paths(&path_os) {
            for name in names {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn map_glb_category_to_ir_kind(cat: &str) -> String {
    match cat.trim().to_ascii_lowercase().as_str() {
        "wall" => "wall".to_string(),
        "floor" => "floor".to_string(),
        "roof" => "roof".to_string(),
        "ceiling" => "ceiling".to_string(),
        "column" | "structuralcolumn" => "column".to_string(),
        "beam" => "beam".to_string(),
        "door" | "window" | "component" => "family_instance".to_string(),
        "pipe" => "pipe".to_string(),
        "duct" => "duct".to_string(),
        "cabletray" => "cable_tray".to_string(),
        "conduit" => "conduit".to_string(),
        "mass" => "mass".to_string(),
        "toposolid" => "toposolid".to_string(),
        other if !other.is_empty() => other.to_string(),
        _ => "unknown".to_string(),
    }
}

// ------------------------------------------------------------------
// Mesh statistics (bbox + welded manifold closed check + signed volume)
// ------------------------------------------------------------------

#[derive(Debug, Clone)]
struct MeshStats {
    bbox: [f64; 6],
    volume_mm3: Option<f64>,
    is_closed: bool,
}

type Tri3 = ([f64; 3], [f64; 3], [f64; 3]);

fn compute_tris_stats(tris: &[Tri3]) -> Option<MeshStats> {
    if tris.is_empty() {
        return None;
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut origin: Option<[f64; 3]> = None;
    for &(a, b, c) in tris {
        for p in [a, b, c] {
            if !p.iter().all(|v| v.is_finite()) {
                continue;
            }
            if origin.is_none() {
                origin = Some(p);
            }
            for k in 0..3 {
                mn[k] = mn[k].min(p[k]);
                mx[k] = mx[k].max(p[k]);
            }
        }
    }
    let orig = origin?;
    let quant = |p: [f64; 3]| -> (i64, i64, i64) {
        (
            (p[0] * 20.0).round() as i64,
            (p[1] * 20.0).round() as i64,
            (p[2] * 20.0).round() as i64,
        )
    };
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let cross = |u: [f64; 3], v: [f64; 3]| {
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    };
    let dot = |u: [f64; 3], v: [f64; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];

    type QuantPt = (i64, i64, i64);
    // Divergence theorem requires a closed, consistently oriented surface:
    // every directed half-edge (u -> v) must be balanced by (v -> u).
    let mut half_edges: HashMap<(QuantPt, QuantPt), usize> = HashMap::new();
    let mut valid_tris = 0usize;
    let mut vol6 = 0.0f64;

    for &(a, b, c) in tris {
        if !(a.iter().all(|v| v.is_finite())
            && b.iter().all(|v| v.is_finite())
            && c.iter().all(|v| v.is_finite()))
        {
            continue;
        }
        let ab = sub(b, a);
        let ac = sub(c, a);
        let cr = cross(ab, ac);
        if dot(cr, cr) < 1e-8 {
            continue;
        }
        let qa = quant(a);
        let qb = quant(b);
        let qc = quant(c);
        if qa == qb || qb == qc || qc == qa {
            continue;
        }
        valid_tris += 1;
        for (u, v) in [(qa, qb), (qb, qc), (qc, qa)] {
            *half_edges.entry((u, v)).or_insert(0) += 1;
        }
        let sa = sub(a, orig);
        let sb = sub(b, orig);
        let sc = sub(c, orig);
        vol6 += dot(sa, cross(sb, sc));
    }

    let vol = (vol6 / 6.0).abs();
    let is_closed = valid_tris >= 4
        && !half_edges.is_empty()
        && half_edges
            .iter()
            .all(|(&(u, v), &cnt)| half_edges.get(&(v, u)).copied().unwrap_or(0) == cnt)
        && vol > 1.0;

    Some(MeshStats {
        bbox: [mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]],
        volume_mm3: is_closed.then_some(vol),
        is_closed,
    })
}

fn raw_mesh_to_tris(mesh: &RawMesh) -> Vec<Tri3> {
    let mut out = Vec::with_capacity(mesh.1.len());
    for &[i0, i1, i2] in &mesh.1 {
        if let (Some(&a), Some(&b), Some(&c)) = (
            mesh.0.get(i0 as usize),
            mesh.0.get(i1 as usize),
            mesh.0.get(i2 as usize),
        ) {
            out.push((a, b, c));
        }
    }
    out
}

fn compute_parts_stats(parts: &[RawMesh]) -> Option<MeshStats> {
    let mut all_tris: Vec<Tri3> = Vec::new();
    let mut part_stats: Vec<MeshStats> = Vec::new();
    for m in parts {
        let tris = raw_mesh_to_tris(m);
        if tris.is_empty() {
            continue;
        }
        if let Some(st) = compute_tris_stats(&tris) {
            part_stats.push(st);
        }
        all_tris.extend(tris);
    }
    if all_tris.is_empty() {
        return None;
    }
    let merged = compute_tris_stats(&all_tris)?;
    if !part_stats.is_empty() && part_stats.iter().all(|s| s.is_closed) {
        let sum_vol: f64 = part_stats.iter().filter_map(|s| s.volume_mm3).sum();
        if sum_vol > 1.0 {
            return Some(MeshStats {
                bbox: merged.bbox,
                volume_mm3: Some(sum_vol),
                is_closed: true,
            });
        }
    }
    Some(merged)
}

fn merge_mesh_stats(a: Option<MeshStats>, b: Option<MeshStats>) -> Option<MeshStats> {
    match (a, b) {
        (Some(sa), Some(sb)) => {
            let bbox = [
                sa.bbox[0].min(sb.bbox[0]),
                sa.bbox[1].min(sb.bbox[1]),
                sa.bbox[2].min(sb.bbox[2]),
                sa.bbox[3].max(sb.bbox[3]),
                sa.bbox[4].max(sb.bbox[4]),
                sa.bbox[5].max(sb.bbox[5]),
            ];
            let is_closed = sa.is_closed && sb.is_closed;
            let volume_mm3 = match (sa.volume_mm3, sb.volume_mm3) {
                (Some(va), Some(vb)) if is_closed => Some(va + vb),
                _ => None,
            };
            Some(MeshStats {
                bbox,
                volume_mm3,
                is_closed,
            })
        }
        (Some(sa), None) => Some(sa),
        (None, Some(sb)) => Some(sb),
        (None, None) => None,
    }
}

fn max_bbox_diff_mm(a: [f64; 6], b: [f64; 6]) -> f64 {
    (0..6)
        .map(|k| (a[k] - b[k]).abs())
        .fold(0.0f64, f64::max)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round_bbox(b: [f64; 6]) -> [f64; 6] {
    [
        round3(b[0]),
        round3(b[1]),
        round3(b[2]),
        round3(b[3]),
        round3(b[4]),
        round3(b[5]),
    ]
}

// ------------------------------------------------------------------
// Minimal pure-Rust GLB 2.0 reader
// ------------------------------------------------------------------

struct GlbNodeGeom {
    guid: String,
    category: String,
    bimcraft_id: Option<String>,
    linked: bool,
    stats: MeshStats,
}

struct ParsedGlb {
    nodes: Vec<GlbNodeGeom>,
    missing_guid_nodes: usize,
}

type Mat4 = [f64; 16]; // column-major as in glTF 2.0

fn mat4_identity() -> Mat4 {
    [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]
}

fn mat4_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = (0..4)
                .map(|k| a[k * 4 + row] * b[col * 4 + k])
                .sum();
        }
    }
    out
}

fn mat4_transform_point(m: &Mat4, p: [f64; 3]) -> [f64; 3] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

fn node_local_matrix(node: &Value) -> Mat4 {
    if let Some(arr) = node.get("matrix").and_then(Value::as_array) {
        if arr.len() == 16 {
            let mut m = [0.0; 16];
            if arr.iter().enumerate().all(|(i, v)| {
                v.as_f64().is_some_and(|n| {
                    m[i] = n;
                    n.is_finite()
                })
            }) {
                return m;
            }
        }
    }
    let t = node
        .get("translation")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 3)
        .map(|a| {
            [
                a[0].as_f64().unwrap_or(0.0),
                a[1].as_f64().unwrap_or(0.0),
                a[2].as_f64().unwrap_or(0.0),
            ]
        })
        .unwrap_or([0.0, 0.0, 0.0]);
    let s = node
        .get("scale")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 3)
        .map(|a| {
            [
                a[0].as_f64().unwrap_or(1.0),
                a[1].as_f64().unwrap_or(1.0),
                a[2].as_f64().unwrap_or(1.0),
            ]
        })
        .unwrap_or([1.0, 1.0, 1.0]);
    let [qx, qy, qz, qw] = node
        .get("rotation")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 4)
        .map(|a| {
            [
                a[0].as_f64().unwrap_or(0.0),
                a[1].as_f64().unwrap_or(0.0),
                a[2].as_f64().unwrap_or(0.0),
                a[3].as_f64().unwrap_or(1.0),
            ]
        })
        .unwrap_or([0.0, 0.0, 0.0, 1.0]);

    let r00 = 1.0 - 2.0 * (qy * qy + qz * qz);
    let r01 = 2.0 * (qx * qy - qz * qw);
    let r02 = 2.0 * (qx * qz + qy * qw);
    let r10 = 2.0 * (qx * qy + qz * qw);
    let r11 = 1.0 - 2.0 * (qx * qx + qz * qz);
    let r12 = 2.0 * (qy * qz - qx * qw);
    let r20 = 2.0 * (qx * qz - qy * qw);
    let r21 = 2.0 * (qy * qz + qx * qw);
    let r22 = 1.0 - 2.0 * (qx * qx + qy * qy);

    [
        r00 * s[0], r10 * s[0], r20 * s[0], 0.0,
        r01 * s[1], r11 * s[1], r21 * s[1], 0.0,
        r02 * s[2], r12 * s[2], r22 * s[2], 0.0,
        t[0],       t[1],       t[2],       1.0,
    ]
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

fn read_accessor_positions(doc: &Value, bin: &[u8], acc_idx: usize) -> Result<Vec<[f64; 3]>, String> {
    let acc = doc
        .get("accessors")
        .and_then(Value::as_array)
        .and_then(|a| a.get(acc_idx))
        .ok_or_else(|| format!("glTF missing POSITION accessor {}", acc_idx))?;
    if acc.get("type").and_then(Value::as_str) != Some("VEC3")
        || acc.get("componentType").and_then(Value::as_u64) != Some(5126)
    {
        return Err(format!("Unsupported POSITION accessor {} format", acc_idx));
    }
    let bv_idx = acc
        .get("bufferView")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("POSITION accessor {} missing bufferView", acc_idx))?
        as usize;
    let bv = doc
        .get("bufferViews")
        .and_then(Value::as_array)
        .and_then(|a| a.get(bv_idx))
        .ok_or_else(|| format!("glTF missing bufferView {}", bv_idx))?;
    let count = acc.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
    let base = bv.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize
        + acc.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let stride = bv
        .get("byteStride")
        .and_then(Value::as_u64)
        .unwrap_or(12) as usize;
    if stride < 12 {
        return Err(format!("Invalid byteStride {} on bufferView {}", stride, bv_idx));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let at = base + i * stride;
        if at + 12 > bin.len() {
            return Err("GLB binary buffer truncated while reading POSITION".to_string());
        }
        let x = f32::from_le_bytes([bin[at], bin[at + 1], bin[at + 2], bin[at + 3]]) as f64;
        let y = f32::from_le_bytes([bin[at + 4], bin[at + 5], bin[at + 6], bin[at + 7]]) as f64;
        let z = f32::from_le_bytes([bin[at + 8], bin[at + 9], bin[at + 10], bin[at + 11]]) as f64;
        out.push([x, y, z]);
    }
    Ok(out)
}

fn read_accessor_indices(doc: &Value, bin: &[u8], acc_idx: usize) -> Result<Vec<usize>, String> {
    let acc = doc
        .get("accessors")
        .and_then(Value::as_array)
        .and_then(|a| a.get(acc_idx))
        .ok_or_else(|| format!("glTF missing indices accessor {}", acc_idx))?;
    let comp = acc.get("componentType").and_then(Value::as_u64).unwrap_or(0);
    let elem_size = match comp {
        5121 => 1usize,
        5123 => 2usize,
        5125 => 4usize,
        other => return Err(format!("Unsupported index componentType {}", other)),
    };
    let bv_idx = acc
        .get("bufferView")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("Indices accessor {} missing bufferView", acc_idx))?
        as usize;
    let bv = doc
        .get("bufferViews")
        .and_then(Value::as_array)
        .and_then(|a| a.get(bv_idx))
        .ok_or_else(|| format!("glTF missing bufferView {}", bv_idx))?;
    let count = acc.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
    let base = bv.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize
        + acc.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let stride = bv
        .get("byteStride")
        .and_then(Value::as_u64)
        .map(|s| s as usize)
        .unwrap_or(elem_size);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let at = base + i * stride;
        if at + elem_size > bin.len() {
            return Err("GLB binary buffer truncated while reading indices".to_string());
        }
        let idx = match comp {
            5121 => bin[at] as usize,
            5123 => u16::from_le_bytes([bin[at], bin[at + 1]]) as usize,
            5125 => u32::from_le_bytes([bin[at], bin[at + 1], bin[at + 2], bin[at + 3]]) as usize,
            _ => unreachable!(),
        };
        out.push(idx);
    }
    Ok(out)
}

fn parse_glb(bytes: &[u8], origin_shift: [f64; 3]) -> Result<ParsedGlb, String> {
    if bytes.len() < 20 || &bytes[0..4] != b"glTF" {
        return Err("Invalid GLB header (expected 'glTF' magic); geometry check was NOT performed.".to_string());
    }
    let version = read_u32_le(bytes, 4).unwrap_or(0);
    if version != 2 {
        return Err(format!("Unsupported GLB version {}; expected 2.", version));
    }
    let total_len = read_u32_le(bytes, 8).unwrap_or(0) as usize;
    if total_len > bytes.len() {
        return Err("GLB file is truncated relative to header length.".to_string());
    }

    let mut pos = 12usize;
    let mut json_slice: Option<&[u8]> = None;
    let mut bin_slice: &[u8] = &[];
    while pos + 8 <= total_len {
        let chunk_len = read_u32_le(bytes, pos).unwrap_or(0) as usize;
        let chunk_type = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.saturating_add(chunk_len);
        if data_end > total_len {
            return Err("GLB chunk extends past end of file.".to_string());
        }
        if chunk_type == b"JSON" && json_slice.is_none() {
            json_slice = Some(&bytes[data_start..data_end]);
        } else if chunk_type == b"BIN\0" && bin_slice.is_empty() {
            bin_slice = &bytes[data_start..data_end];
        }
        pos = data_end;
    }

    let json_bytes = json_slice.ok_or_else(|| "GLB file has no JSON chunk.".to_string())?;
    let doc: Value = serde_json::from_slice(json_bytes)
        .map_err(|e| format!("Failed parsing GLB JSON chunk: {}", e))?;

    let nodes_arr = doc
        .get("nodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let meshes_arr = doc
        .get("meshes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Collect root node indices from default scene (or all nodes if scenes missing)
    let scene_idx = doc.get("scene").and_then(Value::as_u64).unwrap_or(0) as usize;
    let root_indices: Vec<usize> = doc
        .get("scenes")
        .and_then(Value::as_array)
        .and_then(|s| s.get(scene_idx))
        .and_then(|sc| sc.get("nodes"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_u64)
                .map(|i| i as usize)
                .collect()
        })
        .unwrap_or_else(|| (0..nodes_arr.len()).collect());

    struct Accum {
        category: String,
        bimcraft_id: Option<String>,
        linked: bool,
        tris: Vec<Tri3>,
    }
    let mut by_guid: BTreeMap<String, Accum> = BTreeMap::new();
    let mut missing_guid_nodes = 0usize;

    let mut stack: Vec<(usize, Mat4, usize)> = root_indices
        .into_iter()
        .rev()
        .map(|idx| (idx, mat4_identity(), 0))
        .collect();

    while let Some((node_idx, parent_mat, depth)) = stack.pop() {
        if depth > 64 {
            continue;
        }
        let Some(node) = nodes_arr.get(node_idx) else {
            continue;
        };
        let world = mat4_mul(&parent_mat, &node_local_matrix(node));

        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for ch in children.iter().rev() {
                if let Some(ci) = ch.as_u64() {
                    stack.push((ci as usize, world, depth + 1));
                }
            }
        }

        let Some(mesh_idx) = node.get("mesh").and_then(Value::as_u64).map(|i| i as usize) else {
            continue;
        };
        let Some(mesh) = meshes_arr.get(mesh_idx) else {
            continue;
        };
        let extras = node.get("extras");
        let Some(guid) = extras
            .and_then(|e| e.get("guid"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            missing_guid_nodes += 1;
            continue;
        };
        let category = extras
            .and_then(|e| e.get("category"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let bimcraft_id = extras.and_then(|e| e.get("id")).and_then(|v| match v {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            _ => None,
        });
        let linked = extras
            .and_then(|e| e.get("linked"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut node_tris: Vec<Tri3> = Vec::new();
        if let Some(prims) = mesh.get("primitives").and_then(Value::as_array) {
            for prim in prims {
                let mode = prim.get("mode").and_then(Value::as_u64).unwrap_or(4);
                if mode != 4 {
                    continue;
                }
                let Some(pos_acc) = prim
                    .get("attributes")
                    .and_then(|a| a.get("POSITION"))
                    .and_then(Value::as_u64)
                    .map(|i| i as usize)
                else {
                    continue;
                };
                let positions_m = read_accessor_positions(&doc, bin_slice, pos_acc)?;
                // Convert Y-up metres -> Z-up mm after node transform
                let pts_mm: Vec<[f64; 3]> = positions_m
                    .into_iter()
                    .map(|p| {
                        let w = mat4_transform_point(&world, p);
                        [
                            w[0] * 1000.0 - origin_shift[0],
                            -w[2] * 1000.0 - origin_shift[1],
                            w[1] * 1000.0 - origin_shift[2],
                        ]
                    })
                    .collect();

                let indices = if let Some(idx_acc) = prim.get("indices").and_then(Value::as_u64) {
                    read_accessor_indices(&doc, bin_slice, idx_acc as usize)?
                } else {
                    (0..pts_mm.len()).collect()
                };

                for &[i0, i1, i2] in indices.as_chunks::<3>().0 {
                    if let (Some(&a), Some(&b), Some(&c)) =
                        (pts_mm.get(i0), pts_mm.get(i1), pts_mm.get(i2))
                    {
                        node_tris.push((a, b, c));
                    }
                }
            }
        }

        if !node_tris.is_empty() {
            let entry = by_guid.entry(guid.to_string()).or_insert_with(|| Accum {
                category: category.clone(),
                bimcraft_id: bimcraft_id.clone(),
                linked,
                tris: Vec::new(),
            });
            entry.tris.extend(node_tris);
        }
    }

    let mut nodes = Vec::with_capacity(by_guid.len());
    for (guid, acc) in by_guid {
        if let Some(stats) = compute_tris_stats(&acc.tris) {
            nodes.push(GlbNodeGeom {
                guid,
                category: acc.category,
                bimcraft_id: acc.bimcraft_id,
                linked: acc.linked,
                stats,
            });
        }
    }

    Ok(ParsedGlb {
        nodes,
        missing_guid_nodes,
    })
}

// ------------------------------------------------------------------
// IR Element Geometry Builder (reusing bimmux-geom public primitives)
// ------------------------------------------------------------------

struct IrElementGeom {
    sync_key: String,
    kind: String,
    guid: Option<String>,
    non_solid_kind: bool,
    is_split_part: bool,
    stats: Option<MeshStats>,
}

fn resolve_level_offset_z_mm(
    level_z_opt: Option<f64>,
    offset_mm: f64,
    geom_z_opt: Option<f64>,
) -> f64 {
    if let Some(lz) = level_z_opt {
        return lz + offset_mm;
    }
    match geom_z_opt {
        Some(gz) if gz.abs() > 1e-3 => gz,
        _ => offset_mm,
    }
}

fn resolve_column_base_z_mm(level_z_opt: Option<f64>, base_off_mm: f64, bp_z_mm: f64) -> f64 {
    if let Some(lz) = level_z_opt {
        if bp_z_mm.abs() < 1e-3 || (bp_z_mm - lz).abs() < 1e-3 {
            lz + base_off_mm
        } else {
            bp_z_mm
        }
    } else if bp_z_mm.abs() > 1e-3 {
        bp_z_mm
    } else {
        base_off_mm
    }
}

fn lookup_level_z(el: &Value, level_z: &HashMap<String, f64>) -> Option<f64> {
    el.get("level")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .and_then(|s| level_z.get(&s.to_lowercase()).copied())
}

fn set_point_z(pt: &mut Value, z_doc: f64) {
    if let Some(arr) = pt.as_array_mut() {
        if arr.len() >= 3 {
            arr[2] = json!(z_doc);
        } else if arr.len() == 2 {
            arr.push(json!(z_doc));
        }
    }
}

fn set_curve_z(curve: &mut Value, z_doc: f64) {
    if let Some(obj) = curve.as_object_mut() {
        for key in ["start", "mid", "end"] {
            if let Some(pt) = obj.get_mut(key) {
                set_point_z(pt, z_doc);
            }
        }
        if let Some(cps) = obj.get_mut("control_points").and_then(Value::as_array_mut) {
            for cp in cps {
                set_point_z(cp, z_doc);
            }
        }
    }
}

fn first_stair_z_mm(el: &Value, scale: f64) -> Option<f64> {
    let pt_z = |v: &Value| -> Option<f64> {
        v.as_array()
            .and_then(|a| a.get(2))
            .and_then(Value::as_f64)
            .filter(|z| z.is_finite())
            .map(|z| z * scale)
    };
    el.get("runs")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|r| {
            r.get("base_elevation")
                .and_then(Value::as_f64)
                .filter(|z| z.is_finite())
                .map(|z| z * scale)
                .or_else(|| r.get("start").and_then(pt_z))
        })
        .or_else(|| el.get("start").and_then(pt_z))
}

fn first_ramp_z_mm(el: &Value, scale: f64) -> Option<f64> {
    let pt_z = |v: &Value| -> Option<f64> {
        v.as_array()
            .and_then(|a| a.get(2))
            .and_then(Value::as_f64)
            .filter(|z| z.is_finite())
            .map(|z| z * scale)
    };
    el.get("curve")
        .and_then(|c| parse_curve_endpoints(c, scale))
        .map(|(p0, _)| p0[2])
        .or_else(|| el.get("start").and_then(pt_z))
        .or_else(|| {
            el.get("boundary")
                .and_then(Value::as_array)
                .and_then(|bnd| extract_curve_loop_xy(bnd, scale).1)
        })
}

fn wall_needs_v03_z_norm(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Option<f64> {
    let (p0, p1) = el
        .get("curve")
        .and_then(|c| parse_curve_endpoints(c, scale))?;
    let lvl_z_opt = lookup_level_z(el, level_z);
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    let target_z = resolve_level_offset_z_mm(lvl_z_opt, base_off, Some(p0[2]));
    let desired_curve_z = if lvl_z_opt.is_some() {
        target_z
    } else {
        target_z - base_off
    };
    ((p0[2] - desired_curve_z).abs() > 1e-3 || (p1[2] - desired_curve_z).abs() > 1e-3)
        .then_some(desired_curve_z)
}

fn normalize_stair_for_geom<'a>(
    el: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    if lookup_level_z(el, level_z).is_none()
        && base_off.abs() > 1e-3
        && first_stair_z_mm(el, scale).is_some_and(|z| z.abs() > 1e-3)
    {
        let mut cloned = el.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("base_offset".to_string(), json!(0.0));
        }
        return Cow::Owned(cloned);
    }
    Cow::Borrowed(el)
}

fn normalize_ramp_for_geom<'a>(
    el: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let lvl_z_opt = lookup_level_z(el, level_z);
    let has_base_off_key = el.get("base_offset").is_some();
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    if lvl_z_opt.is_some() && !has_base_off_key {
        let mut cloned = el.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("base_offset".to_string(), json!(0.0));
        }
        return Cow::Owned(cloned);
    }
    if lvl_z_opt.is_none()
        && base_off.abs() > 1e-3
        && first_ramp_z_mm(el, scale).is_some_and(|z| z.abs() > 1e-3)
    {
        let mut cloned = el.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("base_offset".to_string(), json!(0.0));
        }
        return Cow::Owned(cloned);
    }
    Cow::Borrowed(el)
}

fn normalize_ir_for_geom<'a>(
    ir: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let Some(elements) = ir.get("elements").and_then(Value::as_array) else {
        return Cow::Borrowed(ir);
    };
    let needs_norm = elements.iter().any(|el| {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind.eq_ignore_ascii_case("wall") {
            wall_needs_v03_z_norm(el, scale, level_z).is_some()
        } else if kind.eq_ignore_ascii_case("stair") {
            matches!(normalize_stair_for_geom(el, scale, level_z), Cow::Owned(_))
        } else if kind.eq_ignore_ascii_case("ramp") {
            matches!(normalize_ramp_for_geom(el, scale, level_z), Cow::Owned(_))
        } else {
            false
        }
    });
    if !needs_norm {
        return Cow::Borrowed(ir);
    }
    let mut cloned = ir.clone();
    if let Some(els) = cloned.get_mut("elements").and_then(Value::as_array_mut) {
        for el in els {
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match kind.as_str() {
                "wall" => {
                    if let Some(desired_z) = wall_needs_v03_z_norm(el, scale, level_z) {
                        if let Some(curve) = el.get_mut("curve") {
                            set_curve_z(curve, desired_z / scale);
                        }
                    }
                }
                "stair" => {
                    if let Cow::Owned(norm) = normalize_stair_for_geom(el, scale, level_z) {
                        *el = norm;
                    }
                }
                "ramp" => {
                    if let Cow::Owned(norm) = normalize_ramp_for_geom(el, scale, level_z) {
                        *el = norm;
                    }
                }
                _ => {}
            }
        }
    }
    Cow::Owned(cloned)
}

fn collect_slab_top_z_by_key(
    elements: &[Value],
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context<'_>,
) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    for el in elements {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if kind != "floor" && kind != "roof" {
            continue;
        }
        if kind == "roof" && bimmux_geom::roof_has_positive_slope(el) {
            continue;
        }
        let Some(sk) = el
            .get("sync_key")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let first_z = el
            .get("boundary")
            .and_then(Value::as_array)
            .and_then(|bnd| extract_curve_loop_xy(bnd, scale).1);
        let lvl_z_opt = lookup_level_z(el, level_z);
        let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
        let z_top = resolve_level_offset_z_mm(lvl_z_opt, off, first_z);
        let top_surface_z = if kind == "roof" {
            let thick = resolve_slab_thickness_with_source(
                el,
                &kind,
                scale,
                Some(&v03_ctx.system_types_mm),
                None,
            )
            .mm;
            z_top + thick
        } else {
            z_top
        };
        out.insert(sk, top_surface_z);
    }
    out
}

fn normalize_railing_for_geom<'a>(
    el: &'a Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    v03_ctx: &IrV03Context<'_>,
    slab_top_z_by_key: &HashMap<String, f64>,
) -> Cow<'a, Value> {
    let host_key_lc = el
        .get("host_sync_key")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let is_flight_hosted = host_key_lc.as_deref().is_some_and(|hk| {
        v03_ctx.host_flights.contains_key(hk) || v03_ctx.host_stairs.contains_key(hk)
    });
    if is_flight_hosted {
        return Cow::Borrowed(el);
    }
    let Some(path_arr) = el
        .get("path")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    else {
        return Cow::Borrowed(el);
    };

    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    let mut inspect_pt = |v: &Value| {
        if let Some(arr) = v.as_array() {
            if let Some(z) = arr.get(2).and_then(Value::as_f64).filter(|z| z.is_finite()) {
                let zm = z * scale;
                z_min = z_min.min(zm);
                z_max = z_max.max(zm);
            }
        }
    };
    for seg in path_arr {
        for k in ["start", "mid", "end"] {
            if let Some(v) = seg.get(k) {
                inspect_pt(v);
            }
        }
        if let Some(cps) = seg.get("control_points").and_then(Value::as_array) {
            for cp in cps {
                inspect_pt(cp);
            }
        }
    }

    let flat_z = if z_min.is_finite() && z_max.is_finite() {
        if (z_max - z_min) > 1e-3 {
            return Cow::Borrowed(el);
        }
        Some(z_min)
    } else {
        None
    };

    let lvl_z_opt = lookup_level_z(el, level_z);
    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
    let target_base_z = if let Some(host_top_z) = host_key_lc
        .as_deref()
        .and_then(|hk| slab_top_z_by_key.get(hk).copied())
    {
        host_top_z + base_off
    } else {
        resolve_level_offset_z_mm(lvl_z_opt, base_off, flat_z)
    };

    let mut cloned = el.clone();
    if let Some(obj) = cloned.as_object_mut() {
        if let Some(segs) = obj.get_mut("path").and_then(Value::as_array_mut) {
            let z_doc = target_base_z / scale;
            for seg in segs {
                set_curve_z(seg, z_doc);
            }
        }
        obj.insert("base_offset".to_string(), json!(0.0));
        obj.remove("level");
    }
    Cow::Owned(cloned)
}

fn build_all_ir_element_geoms(ir: &Value) -> Vec<IrElementGeom> {
    let scale = match ir.get("units").and_then(Value::as_str).unwrap_or("mm") {
        "m" => 1000.0,
        _ => 1.0,
    };
    let elements = ir
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut level_z: HashMap<String, f64> = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            let elev = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(name) = el.get("name").and_then(Value::as_str) {
                level_z.insert(name.to_lowercase(), elev);
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                level_z.insert(sk.to_lowercase(), elev);
            }
        }
    }

    let norm_ir = normalize_ir_for_geom(ir, scale, &level_z);
    let v03_ctx = IrV03Context::from_doc(&norm_ir, scale, &level_z);
    let slab_top_z_by_key = collect_slab_top_z_by_key(elements, scale, &level_z, &v03_ctx);
    let defs = geometry_defaults();

    // Collect hosted slab openings (wall openings are already collected inside IrV03Context::from_doc)
    let mut slab_openings_by_host: HashMap<String, Vec<Vec<[f64; 2]>>> = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) != Some("opening") {
            continue;
        }
        let (Some(host_sk), Some(bnd)) = (
            el.get("host_sync_key").and_then(Value::as_str),
            el.get("boundary").and_then(Value::as_array),
        ) else {
            continue;
        };
        let host_low = host_sk.trim().to_lowercase();
        if !v03_ctx.host_walls.contains_key(&host_low) {
            let (pts_xy, _) = extract_curve_loop_xy(bnd, scale);
            if pts_xy.len() >= 3 {
                slab_openings_by_host
                    .entry(host_low)
                    .or_default()
                    .push(pts_xy);
            }
        }
    }

    let mut out = Vec::with_capacity(elements.len());
    for (idx, el) in elements.iter().enumerate() {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("el_{}", idx));
        let guid = el
            .get("extensions")
            .and_then(|x| x.get("bimcraft_guid"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let is_split_part = el
            .get("extensions")
            .and_then(|x| x.get("bimcraft_split_part"))
            .is_some();

        if matches!(
            kind.as_str(),
            "level" | "grid" | "room" | "area" | "opening" | "property_line" | "room_separator"
        ) {
            out.push(IrElementGeom {
                sync_key,
                kind,
                guid,
                non_solid_kind: true,
                is_split_part: false,
                stats: None,
            });
            continue;
        }

        let lvl_z_opt = lookup_level_z(el, &level_z);
        let lvl_z = lvl_z_opt.unwrap_or(0.0);
        let mut parts: Vec<RawMesh> = Vec::new();

        match kind.as_str() {
            "wall" => {
                let wall_thick = resolve_wall_thickness_with_source(
                    el,
                    scale,
                    Some(&v03_ctx.system_types_mm),
                    None,
                )
                .mm;
                let sk_lower = sync_key.trim().to_lowercase();
                let curtain = v03_ctx
                    .host_walls
                    .get(&sk_lower)
                    .filter(|hw| hw.arc.is_none())
                    .and_then(|hw| Some((hw, curtain_parts(el, &v03_ctx.curtain, scale)?)));
                if let Some((hw, boxes)) = curtain {
                    for part in boxes {
                        parts.push(part.mesh(hw.p0, hw.dir_xy));
                    }
                } else if let Some(hw) = v03_ctx.host_walls.get(&sk_lower) {
                    parts.extend(build_plain_wall_meshes(&sk_lower, hw, &v03_ctx));
                } else if let Some(curve) = el.get("curve") {
                    if let Some((mut p0, mut p1)) = parse_curve_endpoints(curve, scale) {
                        let base_off =
                            el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                        let z_base = resolve_level_offset_z_mm(lvl_z_opt, base_off, Some(p0[2]));
                        p0[2] = z_base;
                        p1[2] = z_base;
                        let h = resolve_constrained_height_mm(
                            el,
                            p0[2],
                            &level_z,
                            scale,
                            defs.wall_default_height_mm,
                        );
                        if let Some(m) = wall_curve_mesh(curve, p0, p1, scale, wall_thick, 0.0, h) {
                            parts.push(m);
                        }
                    }
                }
            }
            "floor" | "roof" | "ceiling" | "toposolid" => {
                if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (pts_xy, first_z) = extract_curve_loop_xy(bnd, scale);
                    let mut holes_xy: Vec<Vec<[f64; 2]>> = Vec::new();
                    if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                        for op in openings {
                            let loop_arr = op
                                .as_array()
                                .or_else(|| op.get("boundary").and_then(Value::as_array));
                            if let Some(segs) = loop_arr {
                                let (h_pts, _) = extract_curve_loop_xy(segs, scale);
                                if h_pts.len() >= 3 {
                                    holes_xy.push(h_pts);
                                }
                            }
                        }
                    }
                    if let Some(extra) = slab_openings_by_host.get(&sync_key.to_lowercase()) {
                        holes_xy.extend(extra.iter().cloned());
                    }
                    let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                    let z_top = resolve_level_offset_z_mm(lvl_z_opt, off, first_z);
                    let thick = resolve_slab_thickness_with_source(
                        el,
                        &kind,
                        scale,
                        Some(&v03_ctx.system_types_mm),
                        None,
                    )
                    .mm;
                    let mesh_opt = if kind == "toposolid" {
                        bimmux_geom::build_toposolid_mesh(&pts_xy, &holes_xy, el, scale, z_top, thick)
                    } else if kind == "roof" {
                        bimmux_geom::build_roof_mesh_from_ir(el, &holes_xy, scale, z_top, thick)
                    } else {
                        let (z0, z1) = if kind == "ceiling" {
                            (z_top, z_top + thick)
                        } else {
                            (z_top - thick, z_top)
                        };
                        extruded_polygon_prism_with_holes(&pts_xy, &holes_xy, z0, z1)
                    };
                    if let Some(m) = mesh_opt {
                        parts.push(m);
                    }
                }
            }
            "column" => {
                if let Some(bp) = el.get("base_point").and_then(|p| parse_pt3(p, scale)) {
                    let base_off =
                        el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                    let z0 = resolve_column_base_z_mm(lvl_z_opt, base_off, bp[2]);
                    let h = resolve_constrained_height_mm(
                        el,
                        z0,
                        &level_z,
                        scale,
                        defs.column_default_height_mm,
                    );
                    let (col_w, col_d) = resolve_column_dims_mm(el, scale, None);
                    if let Some(m) = column_prism(el, bp, col_w, col_d, z0, h) {
                        parts.push(m);
                    }
                }
            }
            "beam" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let (beam_w, beam_d) = resolve_beam_dims_mm(el, scale, None);
                        if let Some(m) = box_prism_along_segment(p0, p1, beam_w, -beam_d, 0.0) {
                            parts.push(m);
                        }
                    }
                }
            }
            "stair" => {
                let norm_el = normalize_stair_for_geom(el, scale, &level_z);
                if let Some(m) = build_stair_mesh(&norm_el, scale, &level_z) {
                    parts.push(m);
                }
            }
            "ramp" => {
                let norm_el = normalize_ramp_for_geom(el, scale, &level_z);
                if let Some(m) = build_ramp_mesh(&norm_el, scale, &level_z) {
                    parts.push(m);
                }
            }
            "railing" => {
                let norm_el = normalize_railing_for_geom(
                    el,
                    scale,
                    &level_z,
                    &v03_ctx,
                    &slab_top_z_by_key,
                );
                if let Some(m) = build_railing_mesh_v03(&norm_el, scale, &level_z, &v03_ctx) {
                    parts.push(m);
                }
            }
            "family_instance" | "door" | "window" | "mep_equipment" => {
                let compiled =
                    build_family_instance_v03_parts(el, &v03_ctx, scale, lvl_z, [1.0; 4]);
                for (m, _, _) in compiled {
                    parts.push(m);
                }
            }
            "pipe" | "duct" | "cable_tray" | "conduit" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let d = el
                            .get("diameter_mm")
                            .and_then(Value::as_f64)
                            .unwrap_or(100.0);
                        let w = el.get("width_mm").and_then(Value::as_f64).unwrap_or(d);
                        let h = el.get("height_mm").and_then(Value::as_f64).unwrap_or(d);
                        if let Some(m) = oriented_prism_along_segment_3d(p0, p1, w, h) {
                            parts.push(m);
                        }
                    }
                }
            }
            "direct_shape" | "component_family" => {
                if let Some(m) = resolve_element_mesh(el, scale) {
                    parts.push(m);
                }
            }
            "mass" => {
                if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let mut pts_xy: Vec<[f64; 2]> = Vec::new();
                    let mut first_z = lvl_z;
                    for item in bnd {
                        if let Some(p) = parse_pt3(item, scale) {
                            if pts_xy.is_empty() {
                                first_z = p[2];
                            }
                            pts_xy.push([p[0], p[1]]);
                        }
                    }
                    if pts_xy.len() < 3 {
                        let (loop_pts, z_opt) = extract_curve_loop_xy(bnd, scale);
                        if loop_pts.len() >= 3 {
                            pts_xy = loop_pts;
                            if let Some(z) = z_opt {
                                first_z = z;
                            }
                        }
                    }
                    let h = el.get("height").and_then(Value::as_f64).unwrap_or(3000.0) * scale;
                    if pts_xy.len() >= 3 {
                        if let Some(m) =
                            extruded_polygon_prism_with_holes(&pts_xy, &[], first_z, first_z + h)
                        {
                            parts.push(m);
                        }
                    }
                }
            }
            _ => {}
        }

        let stats = compute_parts_stats(&parts);
        out.push(IrElementGeom {
            sync_key,
            kind,
            guid,
            non_solid_kind: false,
            is_split_part,
            stats,
        });
    }

    out
}

/// Helper to build a minimal valid GLB 2.0 binary from `(guid, category, id, RawMesh)` tuples
/// (Z-up mm -> glTF Y-up metres), useful in tests.
#[cfg(test)]
pub fn build_test_glb(entries: &[(&str, &str, u64, &RawMesh)]) -> Vec<u8> {
    let mut positions: Vec<u8> = Vec::new();
    let mut indices: Vec<u8> = Vec::new();
    let mut accessors: Vec<Value> = Vec::new();
    let mut meshes: Vec<Value> = Vec::new();
    let mut nodes: Vec<Value> = Vec::new();

    for (guid, category, id, mesh) in entries {
        let pos_off = positions.len();
        let mut mn = [f32::INFINITY; 3];
        let mut mx = [f32::NEG_INFINITY; 3];
        for &[x, y, z] in &mesh.0 {
            let g = [(x * 0.001) as f32, (z * 0.001) as f32, (-y * 0.001) as f32];
            for k in 0..3 {
                mn[k] = mn[k].min(g[k]);
                mx[k] = mx[k].max(g[k]);
                positions.extend_from_slice(&g[k].to_le_bytes());
            }
        }
        let idx_off = indices.len();
        for &[a, b, c] in &mesh.1 {
            indices.extend_from_slice(&a.to_le_bytes());
            indices.extend_from_slice(&b.to_le_bytes());
            indices.extend_from_slice(&c.to_le_bytes());
        }
        let pos_acc = accessors.len();
        accessors.push(json!({
            "bufferView": 0,
            "byteOffset": pos_off,
            "componentType": 5126,
            "count": mesh.0.len(),
            "type": "VEC3",
            "min": mn,
            "max": mx
        }));
        let idx_acc = accessors.len();
        accessors.push(json!({
            "bufferView": 1,
            "byteOffset": idx_off,
            "componentType": 5125,
            "count": mesh.1.len() * 3,
            "type": "SCALAR"
        }));
        let mesh_idx = meshes.len();
        meshes.push(json!({
            "name": id.to_string(),
            "primitives": [{
                "attributes": { "POSITION": pos_acc },
                "indices": idx_acc,
                "mode": 4
            }]
        }));
        nodes.push(json!({
            "name": id.to_string(),
            "mesh": mesh_idx,
            "extras": { "id": id, "guid": guid, "category": category }
        }));
    }

    let mut bin = positions;
    let idx_base = bin.len();
    bin.extend_from_slice(&indices);

    let doc = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": (0..nodes.len()).collect::<Vec<_>>() }],
        "nodes": nodes,
        "meshes": meshes,
        "accessors": accessors,
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": idx_base, "byteStride": 12, "target": 34962 },
            { "buffer": 0, "byteOffset": idx_base, "byteLength": bin.len() - idx_base, "target": 34963 }
        ],
        "buffers": [{ "byteLength": bin.len() }]
    });

    let mut json_bytes = serde_json::to_vec(&doc).unwrap();
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bimmux_geom::axis_box;
    use crate::bimcraft::convert_bimc_project;
    use bimmux_ir::ir::validate_and_enrich_ir;

    #[test]
    fn arc142_matching_model_passes_bbox_volume_and_counts() {
        let project = json!({
            "uid": 14201,
            "types": { "wall": { "W200": { "thickness": 200.0 } } },
            "library": {
                "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" },
                "2": { "kind": "family", "name": "LPost", "guid": "f-post" },
                "3": { "kind": "family-type", "name": "LPost: A", "guid": "ft-post" }
            },
            "families": {
                "LPost": {
                    "category": "generic",
                    "types": { "A": {} },
                    "forms": [{
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [400.0, 0.0] },
                            { "start": [400.0, 0.0], "end": [400.0, 100.0] },
                            { "start": [400.0, 100.0], "end": [100.0, 100.0] },
                            { "start": [100.0, 100.0], "end": [100.0, 400.0] },
                            { "start": [100.0, 400.0], "end": [0.0, 400.0] },
                            { "start": [0.0, 400.0], "end": [0.0, 0.0] }
                        ],
                        "from": 0.0,
                        "to": 1000.0
                    }]
                }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "w-1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [4000.0, 0.0], "height": 3000.0 },
                "3": { "guid": "c-1", "category": "component", "family": "f-post", "type": "ft-post", "level": "lvl-1", "at": [2000.0, 2000.0] }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let wall_mesh = axis_box([0.0, -100.0, 0.0], [4000.0, 100.0, 3000.0]);
        let l_pts = vec![
            [2000.0, 2000.0],
            [2400.0, 2000.0],
            [2400.0, 2100.0],
            [2100.0, 2100.0],
            [2100.0, 2400.0],
            [2000.0, 2400.0],
        ];
        let post_mesh = extruded_polygon_prism_with_holes(&l_pts, &[], 0.0, 1000.0).unwrap();
        let glb = build_test_glb(&[
            ("w-1", "wall", 2, &wall_mesh),
            ("c-1", "component", 3, &post_mesh),
        ]);

        let report = verify_ir_against_glb_bytes(&ir, &glb, "test.glb", &VerifyOptions::default());
        assert!(report.performed);
        assert!(report.passed, "expected pass, got: {:?}", report);
        assert_eq!(report.summary.matched_ok, 2);
        assert_eq!(report.summary.volume_compared, 2);
        assert_eq!(report.summary.differing, 0);
        assert_eq!(report.summary.missing_in_ir, 0);
        assert_eq!(report.summary.missing_in_glb, 0);
        // Level is non-solid and listed as skipped
        assert!(report.skipped.iter().any(|s| s.kind == "level" && s.sync_key.is_some()));
    }

    #[test]
    fn arc142_detects_missing_element_in_ir() {
        let project = json!({
            "uid": 14202,
            "types": { "wall": { "W200": { "thickness": 200.0 } } },
            "library": { "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" } },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
                "2": { "guid": "w-1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [4000.0, 0.0], "height": 3000.0 },
                // Unsupported 3D curtain_system is skipped by converter, but appears in GLB
                "3": { "guid": "cs-1", "category": "curtain_system", "level": "lvl-1" }
            }
        });
        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        let wall_mesh = axis_box([0.0, -100.0, 0.0], [4000.0, 100.0, 3000.0]);
        let cs_mesh = axis_box([1000.0, 1000.0, 0.0], [3000.0, 2000.0, 3000.0]);
        let glb = build_test_glb(&[
            ("w-1", "wall", 2, &wall_mesh),
            ("cs-1", "curtain_system", 3, &cs_mesh),
        ]);

        let report = verify_ir_against_glb_bytes(&ir, &glb, "test.glb", &VerifyOptions::default());
        assert!(report.performed);
        assert!(!report.passed);
        assert_eq!(report.summary.missing_in_ir, 1);
        assert_eq!(report.missing_in_ir[0].guid, "cs-1");
        assert_eq!(report.missing_in_ir[0].kind, "curtain_system");
        assert_eq!(report.counts_by_kind["curtain_system"].ir, 0);
        assert_eq!(report.counts_by_kind["curtain_system"].glb, 1);
    }

    #[test]
    fn arc142_detects_box_in_place_of_profile_by_volume_even_when_bbox_matches() {
        // IR has a full 400x400x1000 box (same bbox as L-profile), while GLB has the true L-profile
        // (area = 400*100 + 300*100 = 70_000 mm^2 vs 160_000 mm^2 -> > 128% volume error, 0 mm bbox diff!).
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "src/BoxStub",
                "name": "BoxStub",
                "category": "OST_GenericModel",
                "hosting": "level",
                "resolve": { "policy": ["baked"] },
                "types": [{ "key": "A", "name": "A", "values": {} }],
                "baked": {
                    "A": {
                        "mesh": {
                            "vertices": [
                                [0.0, 0.0, 0.0], [400.0, 0.0, 0.0], [400.0, 400.0, 0.0], [0.0, 400.0, 0.0],
                                [0.0, 0.0, 1000.0], [400.0, 0.0, 1000.0], [400.0, 400.0, 1000.0], [0.0, 400.0, 1000.0]
                            ],
                            "faces": [
                                [0, 3, 2], [0, 2, 1],
                                [4, 5, 6], [4, 6, 7],
                                [0, 1, 5], [0, 5, 4],
                                [1, 2, 6], [1, 6, 5],
                                [2, 3, 7], [2, 7, 6],
                                [3, 0, 4], [3, 4, 7]
                            ]
                        }
                    }
                }
            }],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "comp/l_profile_01",
                    "kind": "family_instance",
                    "family_ref": "src/BoxStub",
                    "type_ref": "A",
                    "family_name": "BoxStub",
                    "type_name": "A",
                    "level": "Level 1",
                    "location": [0.0, 0.0, 0.0],
                    "extensions": { "bimcraft_guid": "prof-guid-1" }
                }
            ]
        });

        let l_pts = vec![
            [0.0, 0.0],
            [400.0, 0.0],
            [400.0, 100.0],
            [100.0, 100.0],
            [100.0, 400.0],
            [0.0, 400.0],
        ];
        let true_profile_mesh = extruded_polygon_prism_with_holes(&l_pts, &[], 0.0, 1000.0).unwrap();
        let glb = build_test_glb(&[("prof-guid-1", "component", 10, &true_profile_mesh)]);

        let report = verify_ir_against_glb_bytes(&ir, &glb, "profile.glb", &VerifyOptions::default());
        assert!(report.performed);
        assert!(!report.passed);
        assert_eq!(report.summary.differing, 1);
        let diff = &report.differing[0];
        assert_eq!(diff.sync_key, "comp/l_profile_01");
        assert!(diff.bbox_diff_mm <= 0.01, "bbox should match: {:?}", diff);
        assert_eq!(diff.reasons, vec!["volume".to_string()]);
        assert!(diff.volume_diff_pct.unwrap() > 100.0, "expected huge volume diff: {:?}", diff);
    }

    #[test]
    fn arc142_missing_reference_glb_reports_not_performed_never_passed() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": []
        });
        let opts = VerifyOptions {
            glb_path: Some(PathBuf::from("nonexistent_ref_142.glb")),
            ..Default::default()
        };
        let report = verify_ir_against_bimcraft(Path::new("dummy.bimc"), &ir, &opts);
        assert!(!report.performed);
        assert!(!report.passed);
        assert!(
            report
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("NOT performed"),
            "reason={:?}",
            report.reason
        );
    }

    #[test]
    fn arc213_room_separator_is_non_solid_and_verify_passes_without_glb_mesh() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "system_types": [
                { "kind": "wall", "name": "Ext 200", "thickness_mm": 200.0 }
            ],
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "wall/w1",
                    "kind": "wall",
                    "level": "Level 1",
                    "type_name": "Ext 200",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
                    "extensions": { "bimcraft_guid": "wall-guid-1" }
                },
                {
                    "sync_key": "bimcraft/room_separator/rs1",
                    "kind": "room_separator",
                    "level": "Level 1",
                    "curve": { "type": "line", "start": [2000.0, 0.0, 0.0], "end": [2000.0, 4000.0, 0.0] },
                    "extensions": { "bimcraft_guid": "rs-guid-1" }
                }
            ]
        });

        let wall_mesh = axis_box([0.0, -100.0, 0.0], [4000.0, 100.0, 3000.0]);
        let glb = build_test_glb(&[("wall-guid-1", "wall", 10, &wall_mesh)]);

        let report = verify_ir_against_glb_bytes(&ir, &glb, "room_sep.glb", &VerifyOptions::default());
        assert!(report.performed);
        assert!(report.passed, "room_separator must not fail --verify: {:?}", report);
        assert_eq!(report.summary.missing_in_glb, 0);
        assert_eq!(report.summary.matched_ok, 1);
    }

    #[test]
    fn arc224_verify_glb_does_not_double_add_offsets_with_or_without_levels() {
        let rect_loop = |z: f64| {
            json!([
                { "type": "line", "start": [0.0, 2000.0, z], "end": [4000.0, 2000.0, z] },
                { "type": "line", "start": [4000.0, 2000.0, z], "end": [4000.0, 5000.0, z] },
                { "type": "line", "start": [4000.0, 5000.0, z], "end": [0.0, 5000.0, z] },
                { "type": "line", "start": [0.0, 5000.0, z], "end": [0.0, 2000.0, z] }
            ])
        };

        let wall_mesh = axis_box([0.0, -100.0, 4900.0], [5000.0, 100.0, 8000.0]);
        let floor_mesh = axis_box([0.0, 2000.0, 5000.0], [4000.0, 5000.0, 5200.0]);
        let ceil_mesh = axis_box([0.0, 2000.0, 5200.0], [4000.0, 5000.0, 5250.0]);
        let glb = build_test_glb(&[
            ("w-off", "wall", 10, &wall_mesh),
            ("f-off", "floor", 11, &floor_mesh),
            ("c-off", "ceiling", 12, &ceil_mesh),
        ]);

        let core_els = json!([
            {
                "sync_key": "wall/off",
                "kind": "wall",
                "level": "Level 2",
                "base_offset": -100.0,
                "thickness_mm": 200.0,
                "height": 3100.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 4900.0], "end": [5000.0, 0.0, 4900.0] },
                "extensions": { "bimcraft_guid": "w-off" }
            },
            {
                "sync_key": "floor/off",
                "kind": "floor",
                "level": "Level 2",
                "offset": 200.0,
                "thickness_mm": 200.0,
                "boundary": rect_loop(5200.0),
                "extensions": { "bimcraft_guid": "f-off" }
            },
            {
                "sync_key": "ceil/off",
                "kind": "ceiling",
                "level": "Level 2",
                "offset": 200.0,
                "thickness_mm": 50.0,
                "boundary": rect_loop(5200.0),
                "extensions": { "bimcraft_guid": "c-off" }
            }
        ]);

        for include_level in [true, false] {
            let mut elements = Vec::new();
            if include_level {
                elements.push(json!({ "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 5000.0 }));
            }
            elements.extend(core_els.as_array().unwrap().iter().cloned());
            let ir = json!({
                "schema_version": "0.3",
                "units": "mm",
                "elements": elements
            });

            let rep = verify_ir_against_glb_bytes(&ir, &glb, "offsets.glb", &VerifyOptions::default());
            assert!(
                rep.passed,
                "bimcraft verify (include_level={include_level}) must not double-add offsets: {:?}",
                rep
            );
            assert_eq!(rep.summary.matched_ok, 3);
        }

        // Also check freestanding railing with base_offset=450 and path.z=5450 (both with and without level)
        for include_level in [true, false] {
            let mut elements = Vec::new();
            if include_level {
                elements.push(json!({ "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 5000.0 }));
            }
            elements.push(json!({
                "sync_key": "rail/off",
                "kind": "railing",
                "level": "Level 2",
                "base_offset": 450.0,
                "height": 1000.0,
                "path": [{ "type": "line", "start": [0.0, 0.0, 5450.0], "end": [3000.0, 0.0, 5450.0] }],
                "extensions": { "bimcraft_guid": "r-off" }
            }));
            let ir = json!({ "schema_version": "0.3", "units": "mm", "elements": elements });
            let geoms = build_all_ir_element_geoms(&ir);
            let rail = geoms.iter().find(|g| g.sync_key == "rail/off").unwrap();
            let bb = rail.stats.as_ref().unwrap().bbox;
            assert!(
                (bb[2] - 5450.0).abs() < 1e-2,
                "railing (include_level={include_level}) min_z={} expected 5450",
                bb[2]
            );
            assert!(
                (bb[5] - 6450.0).abs() < 1e-2,
                "railing (include_level={include_level}) max_z={} expected 6450",
                bb[5]
            );
        }
    }

    #[test]
    fn arc190_reports_bbox_only_matched_and_bbox_only_count_separately() {
        // Open box mesh (top cap removed -> non-closed -> volume skipped -> verified by bbox only!)
        let open_box_verts = vec![
            [0.0, 0.0, 0.0],
            [500.0, 0.0, 0.0],
            [500.0, 500.0, 0.0],
            [0.0, 500.0, 0.0],
            [0.0, 0.0, 1000.0],
            [500.0, 0.0, 1000.0],
            [500.0, 500.0, 1000.0],
            [0.0, 500.0, 1000.0],
        ];
        let open_box_faces: Vec<[u32; 3]> = vec![
            [0, 3, 2],
            [0, 2, 1],
            [0, 1, 5],
            [0, 5, 4],
            [1, 2, 6],
            [1, 6, 5],
            [2, 3, 7],
            [2, 7, 6],
            [3, 0, 4],
            [3, 4, 7],
        ];
        let open_mesh: RawMesh = (open_box_verts.clone(), open_box_faces.clone());
        // Shifted open mesh for a second bbox-only element that FAILS bbox check
        let open_mesh_shifted: RawMesh = (
            open_box_verts
                .iter()
                .map(|&[x, y, z]| [x + 200.0, y, z])
                .collect(),
            open_box_faces.clone(),
        );
        let closed_wall_mesh = axis_box([0.0, -100.0, 0.0], [4000.0, 100.0, 3000.0]);

        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "wall/closed",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200.0,
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
                    "extensions": { "bimcraft_guid": "g-wall" }
                },
                {
                    "sync_key": "ds/open_match",
                    "kind": "direct_shape",
                    "level": "Level 1",
                    "mesh": {
                        "vertices": open_box_verts,
                        "faces": open_box_faces
                    },
                    "extensions": { "bimcraft_guid": "g-open-ok" }
                },
                {
                    "sync_key": "ds/open_diff",
                    "kind": "direct_shape",
                    "level": "Level 1",
                    "mesh": {
                        "vertices": open_box_verts,
                        "faces": open_box_faces
                    },
                    "extensions": { "bimcraft_guid": "g-open-diff" }
                }
            ]
        });

        let glb = build_test_glb(&[
            ("g-wall", "wall", 1, &closed_wall_mesh),
            ("g-open-ok", "direct_shape", 2, &open_mesh),
            ("g-open-diff", "direct_shape", 3, &open_mesh_shifted),
        ]);

        let report = verify_ir_against_glb_bytes(&ir, &glb, "bbox_only.glb", &VerifyOptions::default());
        assert!(report.performed);
        assert!(!report.passed);
        assert_eq!(report.summary.matched_ok, 2);
        assert_eq!(report.summary.volume_compared, 1);
        assert_eq!(report.summary.volume_skipped, 2);
        assert_eq!(report.summary.bbox_only_count, 2);
        assert_eq!(report.summary.bbox_only_matched, 1);
        assert_eq!(report.summary.differing, 1);

        let json_val = serde_json::to_value(&report).unwrap();
        assert_eq!(json_val["summary"]["bbox_only_count"], 2);
        assert_eq!(json_val["summary"]["bbox_only_matched"], 1);

        let human = report.format_human();
        assert!(
            human.contains("bbox_only_matched=1") && human.contains("bbox_only_count=2"),
            "human output must report bbox_only_matched and bbox_only_count, got:\n{}",
            human
        );
        assert!(
            human.contains("bounding box only"),
            "human output must include bounding-box-only note, got:\n{}",
            human
        );
    }
}
