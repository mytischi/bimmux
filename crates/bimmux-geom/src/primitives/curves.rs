//! 2D arc fitting, arc/curve wall builders, curve-loop XY extraction, and IR mesh/curve parsers.

use serde_json::Value;
use std::fs;
use std::path::Path;

use super::polygon::{box_prism_along_segment, extruded_polygon_prism_with_holes};
use super::RawMesh;

#[derive(Debug, Clone, Copy)]
pub struct ArcParams2d {
    pub center: [f64; 2],
    pub radius: f64,
    pub start_ang: f64,
    pub sweep: f64,
}

impl ArcParams2d {
    pub fn arc_length(&self) -> f64 {
        self.radius * self.sweep.abs()
    }

    pub fn point_at_t(&self, t: f64) -> [f64; 2] {
        let ang = self.start_ang + self.sweep * t;
        [
            self.center[0] + self.radius * ang.cos(),
            self.center[1] + self.radius * ang.sin(),
        ]
    }

    pub fn tangent_at_t(&self, t: f64) -> [f64; 2] {
        let ang = self.start_ang + self.sweep * t;
        let s = self.sweep.signum();
        [-s * ang.sin(), s * ang.cos()]
    }

    pub fn parameter_for_point(&self, pt: [f64; 2]) -> f64 {
        let ang = (pt[1] - self.center[1]).atan2(pt[0] - self.center[0]);
        let tau = std::f64::consts::TAU;
        let delta = if self.sweep >= 0.0 {
            (ang - self.start_ang).rem_euclid(tau)
        } else {
            -((self.start_ang - ang).rem_euclid(tau))
        };
        if self.sweep.abs() > 1e-9 {
            (delta / self.sweep).clamp(0.0, 1.0)
        } else {
            0.5
        }
    }
}

pub fn fit_arc_2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> Option<ArcParams2d> {
    let bx = b[0] - a[0];
    let by = b[1] - a[1];
    let cx = c[0] - a[0];
    let cy = c[1] - a[1];
    let denom = 2.0 * (bx * cy - by * cx);
    if denom.abs() < 1e-6 {
        return None;
    }
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux = (cy * b2 - by * c2) / denom;
    let uy = (bx * c2 - cx * b2) / denom;
    let center = [a[0] + ux, a[1] + uy];
    let radius = (ux * ux + uy * uy).sqrt();
    if !radius.is_finite() || !(1e-3..=1e8).contains(&radius) {
        return None;
    }
    let tau = std::f64::consts::TAU;
    let ang_a = (a[1] - center[1]).atan2(a[0] - center[0]);
    let ang_b = (b[1] - center[1]).atan2(b[0] - center[0]);
    let ang_c = (c[1] - center[1]).atan2(c[0] - center[0]);
    let db = (ang_b - ang_a).rem_euclid(tau);
    let dc = (ang_c - ang_a).rem_euclid(tau);
    let sweep = if db < dc { dc } else { -(tau - dc) };
    if sweep.abs() < 1e-6 {
        return None;
    }
    Some(ArcParams2d {
        center,
        radius,
        start_ang: ang_a,
        sweep,
    })
}

pub fn arc_wall_subsegment_prism(
    arc: &ArcParams2d,
    z_base: f64,
    t0: f64,
    t1: f64,
    thickness: f64,
    z_min_off: f64,
    z_max_off: f64,
) -> Option<RawMesh> {
    let ta = t0.clamp(0.0, 1.0);
    let tb = t1.clamp(0.0, 1.0);
    let sub_sweep = arc.sweep * (tb - ta);
    if sub_sweep.abs() * arc.radius < 1.0 {
        return None;
    }
    // Degeneracy guard only: preserve thin positive wall thicknesses, keep inner radius positive.
    let half_t = (thickness.max(1e-3)) * 0.5;
    let r_out = arc.radius + half_t;
    let r_in = (arc.radius - half_t).max(1.0);
    let n = ((sub_sweep.abs().to_degrees() / 5.0).ceil() as usize).clamp(6, 64);
    let start_ang = arc.start_ang + arc.sweep * ta;

    let mut footprint: Vec<[f64; 2]> = Vec::with_capacity((n + 1) * 2);
    for i in 0..=n {
        let ang = start_ang + sub_sweep * (i as f64 / n as f64);
        footprint.push([
            arc.center[0] + r_out * ang.cos(),
            arc.center[1] + r_out * ang.sin(),
        ]);
    }
    for i in (0..=n).rev() {
        let ang = start_ang + sub_sweep * (i as f64 / n as f64);
        footprint.push([
            arc.center[0] + r_in * ang.cos(),
            arc.center[1] + r_in * ang.sin(),
        ]);
    }
    extruded_polygon_prism_with_holes(&footprint, &[], z_base + z_min_off, z_base + z_max_off)
}

pub fn arc_wall_prism(
    p0: [f64; 3],
    pm: [f64; 3],
    p1: [f64; 3],
    thickness: f64,
    z_min_off: f64,
    z_max_off: f64,
) -> Option<RawMesh> {
    if let Some(arc) = fit_arc_2d([p0[0], p0[1]], [pm[0], pm[1]], [p1[0], p1[1]]) {
        arc_wall_subsegment_prism(&arc, p0[2], 0.0, 1.0, thickness, z_min_off, z_max_off)
    } else {
        box_prism_along_segment(p0, p1, thickness, z_min_off, z_max_off)
    }
}

pub fn parse_arc_mid(c: &Value, scale: f64) -> Option<[f64; 3]> {
    if c.get("type").and_then(Value::as_str)? != "arc" {
        return None;
    }
    parse_pt3(c.get("mid")?, scale)
}

pub fn wall_curve_mesh(
    curve: &Value,
    p0: [f64; 3],
    p1: [f64; 3],
    scale: f64,
    thickness: f64,
    z_min_off: f64,
    z_max_off: f64,
) -> Option<RawMesh> {
    if let Some(mut pm) = parse_arc_mid(curve, scale) {
        pm[2] = p0[2];
        arc_wall_prism(p0, pm, p1, thickness, z_min_off, z_max_off)
    } else {
        box_prism_along_segment(p0, p1, thickness, z_min_off, z_max_off)
    }
}

pub fn wall_curve_length_mm(curve: &Value, scale: f64) -> Option<f64> {
    let (p0, p1) = parse_curve_endpoints(curve, scale)?;
    if let Some(pm) = parse_arc_mid(curve, scale) {
        if let Some(arc) = fit_arc_2d([p0[0], p0[1]], [pm[0], pm[1]], [p1[0], p1[1]]) {
            return Some(arc.arc_length());
        }
    }
    Some((p1[0] - p0[0]).hypot(p1[1] - p0[1]))
}

fn tessellate_arc_2d(
    a: [f64; 2],
    b: [f64; 2],
    c: [f64; 2],
    segments: usize,
    out: &mut Vec<[f64; 2]>,
) {
    let Some(arc) = fit_arc_2d(a, b, c) else {
        out.push(a);
        return;
    };
    if segments < 2 {
        out.push(a);
        return;
    }
    out.push(a);
    for step in 1..segments {
        out.push(arc.point_at_t(step as f64 / segments as f64));
    }
}

pub fn extract_curve_loop_xy(segs: &[Value], scale: f64) -> (Vec<[f64; 2]>, Option<f64>) {
    let mut pts_xy = Vec::new();
    let mut first_z = None;
    for seg in segs {
        let ct = seg.get("type").and_then(Value::as_str).unwrap_or("");
        match ct {
            "line" => {
                if let Some(s) = seg.get("start").and_then(|v| parse_pt3(v, scale)) {
                    if first_z.is_none() {
                        first_z = Some(s[2]);
                    }
                    pts_xy.push([s[0], s[1]]);
                }
            }
            "arc" => {
                if let (Some(s), Some(e)) = (
                    seg.get("start").and_then(|v| parse_pt3(v, scale)),
                    seg.get("end").and_then(|v| parse_pt3(v, scale)),
                ) {
                    if first_z.is_none() {
                        first_z = Some(s[2]);
                    }
                    if let Some(m) = seg.get("mid").and_then(|v| parse_pt3(v, scale)) {
                        tessellate_arc_2d(
                            [s[0], s[1]],
                            [m[0], m[1]],
                            [e[0], e[1]],
                            8,
                            &mut pts_xy,
                        );
                    } else {
                        pts_xy.push([s[0], s[1]]);
                    }
                }
            }
            "nurbs" => {
                if let Some(cps) = seg.get("control_points").and_then(Value::as_array) {
                    let take_n = if segs.len() == 1 {
                        cps.len()
                    } else {
                        cps.len().saturating_sub(1)
                    };
                    for cp in cps.iter().take(take_n) {
                        if let Some(p) = parse_pt3(cp, scale) {
                            if first_z.is_none() {
                                first_z = Some(p[2]);
                            }
                            pts_xy.push([p[0], p[1]]);
                        }
                    }
                }
            }
            _ => {
                if let Some((s, _)) = parse_curve_endpoints(seg, scale) {
                    if first_z.is_none() {
                        first_z = Some(s[2]);
                    }
                    pts_xy.push([s[0], s[1]]);
                }
            }
        }
    }
    (pts_xy, first_z)
}

pub fn parse_pt3(v: &Value, scale: f64) -> Option<[f64; 3]> {
    let arr = v.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    Some([
        arr[0].as_f64()? * scale,
        arr[1].as_f64()? * scale,
        arr[2].as_f64()? * scale,
    ])
}

pub fn parse_curve_endpoints(c: &Value, scale: f64) -> Option<([f64; 3], [f64; 3])> {
    let ct = c.get("type").and_then(Value::as_str)?;
    match ct {
        "line" | "arc" => Some((
            parse_pt3(c.get("start")?, scale)?,
            parse_pt3(c.get("end")?, scale)?,
        )),
        "nurbs" => {
            let cps = c.get("control_points")?.as_array()?;
            if cps.len() < 2 {
                return None;
            }
            Some((
                parse_pt3(cps.first()?, scale)?,
                parse_pt3(cps.last()?, scale)?,
            ))
        }
        _ => None,
    }
}

pub fn parse_inline_mesh(m: &Value, scale: f64) -> Option<RawMesh> {
    let raw_v = m.get("vertices")?.as_array()?;
    let raw_f = m.get("faces")?.as_array()?;
    let mut verts = Vec::with_capacity(raw_v.len());
    for v in raw_v {
        verts.push(parse_pt3(v, scale)?);
    }
    let mut idx = Vec::with_capacity(raw_f.len());
    for f in raw_f {
        let fa = f.as_array()?;
        if fa.len() >= 3 {
            let i0 = fa[0].as_u64()? as u32;
            for k in 1..(fa.len() - 1) {
                idx.push([i0, fa[k].as_u64()? as u32, fa[k + 1].as_u64()? as u32]);
            }
        }
    }
    Some((verts, idx))
}

/// Parse an out-of-band Wavefront `.obj` mesh blob (`v` and `f` lines, fan-triangulating quads/n-gons
/// and supporting negative indices) into a `RawMesh` scaled by `scale`.
pub fn parse_obj_file_to_raw_mesh(path: &Path, scale: f64) -> Option<RawMesh> {
    let raw = fs::read_to_string(path).ok()?;
    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut idx: Vec<[u32; 3]> = Vec::new();
    for line in raw.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let mut parts = s.split_whitespace();
        let Some(tag) = parts.next() else { continue };
        match tag {
            "v" => {
                let x = parts.next()?.parse::<f64>().ok()?;
                let y = parts.next()?.parse::<f64>().ok()?;
                let z = parts.next()?.parse::<f64>().ok()?;
                if x.is_finite() && y.is_finite() && z.is_finite() {
                    verts.push([x * scale, y * scale, z * scale]);
                }
            }
            "f" => {
                let n_v = verts.len() as i64;
                if n_v < 3 {
                    continue;
                }
                let mut f_idxs: Vec<u32> = Vec::with_capacity(4);
                for tok in parts {
                    let vi_str = tok.split('/').next().unwrap_or("");
                    if let Ok(raw_vi) = vi_str.parse::<i64>() {
                        let vi = if raw_vi > 0 { raw_vi - 1 } else { n_v + raw_vi };
                        if vi >= 0 && vi < n_v {
                            f_idxs.push(vi as u32);
                        }
                    }
                }
                if f_idxs.len() >= 3 {
                    let i0 = f_idxs[0];
                    for k in 1..(f_idxs.len() - 1) {
                        let (i1, i2) = (f_idxs[k], f_idxs[k + 1]);
                        if i0 != i1 && i1 != i2 && i0 != i2 {
                            idx.push([i0, i1, i2]);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if verts.len() >= 3 && !idx.is_empty() {
        Some((verts, idx))
    } else {
        None
    }
}

/// Resolve a `RawMesh` for a mesh-bearing IR element (`direct_shape`, `component_family`, etc.)
/// by checking inline `mesh`, out-of-band `geometry_ref` (`format == "obj"` -> `path`), and
/// `geometry_ref.fallback_mesh` in order.
pub fn resolve_element_mesh(el: &Value, scale: f64) -> Option<RawMesh> {
    if let Some(m) = el.get("mesh").and_then(|m| parse_inline_mesh(m, scale)) {
        return Some(m);
    }
    if let Some(gref) = el.get("geometry_ref") {
        let fmt = gref
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if fmt.eq_ignore_ascii_case("obj") {
            if let Some(p) = gref.get("path").and_then(Value::as_str) {
                let path = Path::new(p);
                if path.is_file() {
                    if let Some(m) = parse_obj_file_to_raw_mesh(path, scale) {
                        return Some(m);
                    }
                }
            }
        }
        if let Some(m) = gref
            .get("fallback_mesh")
            .and_then(|fm| parse_inline_mesh(fm, scale))
        {
            return Some(m);
        }
    }
    None
}

pub fn extract_connected_keys(el: &Value) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(conns) = el.get("connectors").and_then(Value::as_array) {
        for c in conns {
            if let Some(peer) = c.get("connected_to").and_then(Value::as_str) {
                let trimmed = peer.trim();
                if !trimmed.is_empty()
                    && !keys
                        .iter()
                        .any(|k: &String| k.eq_ignore_ascii_case(trimmed))
                {
                    keys.push(trimmed.to_string());
                }
            }
        }
    }
    keys
}

pub fn default_category_for_kind(kind: &str) -> &'static str {
    match kind {
        "wall" => "OST_Walls",
        "floor" => "OST_Floors",
        "roof" => "OST_Roofs",
        "ceiling" => "OST_Ceilings",
        "toposolid" => "OST_Toposolid",
        "property_line" => "OST_Site",
        "column" => "OST_StructuralColumns",
        "beam" => "OST_StructuralFraming",
        "stair" => "OST_Stairs",
        "ramp" => "OST_Ramps",
        "railing" => "OST_StairsRailing",
        "door" => "OST_Doors",
        "window" => "OST_Windows",
        "pipe" => "OST_PipeCurves",
        "duct" => "OST_DuctCurves",
        "cable_tray" => "OST_CableTray",
        "conduit" => "OST_Conduit",
        "mep_equipment" => "OST_MechanicalEquipment",
        _ => "OST_GenericModel",
    }
}
