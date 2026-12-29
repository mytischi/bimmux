//! BIMCraft `DetailLine` (`category: "line"`) <-> IR v0.4 `detail_line` & `revision_cloud`,
//! plus shared 2D curve conversion between BIMCraft flat curve fields and IR `Curve2`.

use crate::drawings::identity::{resolve_export_identity, DrawingSidecar};
use crate::drawings::types::{ensure_line_style_guid, resolve_lib_name, AnnotationTypeGuids, TypeRefUsage};
use crate::drawings::views::{ViewFrameKind, WrittenViewTarget};
use crate::drawings::{angles_close_deg, pts2_close_mm, CoordXform, COORD_TOL_MM};
use bimmux_ir::drawing::{Curve2, P2};
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::f64::consts::PI;

/// Flat curve field names in BIMCraft `DetailLine` and `SketchLine` (mirrors `curves::FIELD_NAMES`).
pub const BIMC_CURVE_FIELDS: &[&str] = &[
    "start",
    "end",
    "through",
    "arc",
    "points",
    "arcs",
    "closed",
    "centre",
    "radius",
    "radii",
    "angle",
    "span",
    "control",
    "knots",
    "fit",
    "start_tangent",
    "end_tangent",
];

fn read_p2(val: Option<&Value>) -> Option<P2> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    if x.is_finite() && y.is_finite() {
        Some([x, y])
    } else {
        None
    }
}

fn read_p2_vec(val: Option<&Value>) -> Option<Vec<P2>> {
    let arr = val?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(read_p2(Some(item))?);
    }
    Some(out)
}

fn read_f64_vec(val: Option<&Value>) -> Option<Vec<f64>> {
    let arr = val?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let v = item.as_f64()?;
        if !v.is_finite() {
            return None;
        }
        out.push(v);
    }
    Some(out)
}

fn dist2(a: P2, b: P2) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Midpoint on a BIMCraft arc from `a` to `b` turning `sweep_deg` degrees CCW.
/// Spec §3: `mid = (a + b)/2 + (|ab|/2) * tan(θ/4) * (d.y, -d.x)`.
pub fn arc_mid_from_sweep(a: P2, b: P2, sweep_deg: f64) -> P2 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let chord = dx.hypot(dy);
    if chord < 1e-9 || sweep_deg.abs() < 1e-9 {
        return [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
    }
    let ux = dx / chord;
    let uy = dy / chord;
    let sag = (chord * 0.5) * (sweep_deg.to_radians() * 0.25).tan();
    [
        (a[0] + b[0]) * 0.5 + sag * uy,
        (a[1] + b[1]) * 0.5 - sag * ux,
    ]
}

/// Signed CCW sweep in degrees `(-360, 360)` for an arc from `a` through `mid` to `b`.
pub fn sweep_deg_from_arc_points(a: P2, mid: P2, b: P2) -> f64 {
    let u = [a[0] - mid[0], a[1] - mid[1]];
    let v = [b[0] - mid[0], b[1] - mid[1]];
    let cross = v[0] * u[1] - v[1] * u[0];
    let dot = v[0] * u[0] + v[1] * u[1];
    if cross.abs() < 1e-12 && dot <= 0.0 {
        return 0.0;
    }
    let alpha = cross.atan2(dot);
    let sweep_rad = if alpha > 0.0 {
        2.0 * (PI - alpha)
    } else {
        -2.0 * (PI + alpha)
    };
    sweep_rad.to_degrees()
}

/// Convert a BIMCraft fitted spline (`fit` + optional end tangents) to exact cubic B-spline
/// `(control_points, knots)` via Thomas tridiagonal interpolation (mirrors BIMCraft `curves::fit_to_control`).
fn fit_spline_to_bspline(points: &[P2], tangents: [Option<P2>; 2]) -> Option<(Vec<P2>, Vec<f64>)> {
    let n = points.len();
    if n < 2 {
        return None;
    }
    let mut t = Vec::with_capacity(n);
    let mut acc = 0.0;
    t.push(0.0);
    for w in points.windows(2) {
        acc += dist2(w[0], w[1]);
        t.push(acc);
    }
    let h0 = t[1] - t[0];
    let hl = t[n - 1] - t[n - 2];
    if h0 <= 1e-9 || hl <= 1e-9 {
        return None;
    }
    let mut u = vec![t[0]; 4];
    u.extend(t[1..n - 1].iter().copied());
    u.extend(std::iter::repeat_n(t[n - 1], 4));

    let mut a = vec![0.0; n];
    let mut b = vec![0.0; n];
    let mut c = vec![0.0; n];
    let mut d = vec![[0.0, 0.0]; n];
    let q0 = points[0];
    let ql = points[n - 1];

    let unit = |p: P2| -> Option<P2> {
        let len = p[0].hypot(p[1]);
        if len > 1e-12 {
            Some([p[0] / len, p[1] / len])
        } else {
            None
        }
    };

    match tangents[0].and_then(unit) {
        Some(s) => {
            b[0] = 1.0;
            d[0] = [q0[0] + s[0] * (h0 / 3.0), q0[1] + s[1] * (h0 / 3.0)];
        }
        None => {
            let w = t.get(2).copied().unwrap_or(t[n - 1]) - t[0];
            let r = w / h0;
            b[0] = -(1.0 + r);
            c[0] = 1.0;
            d[0] = [-q0[0] * r, -q0[1] * r];
        }
    }

    for k in 1..n - 1 {
        let j = 3 + k;
        let denom1 = (u[j + 1] - u[j - 2]) * (u[j + 1] - u[j - 1]);
        let denom2 = (u[j + 2] - u[j - 1]) * (u[j + 1] - u[j - 1]);
        if denom1.abs() < 1e-30 || denom2.abs() < 1e-30 {
            return None;
        }
        let n0 = (u[j + 1] - u[j]).powi(2) / denom1;
        let n2 = (u[j] - u[j - 1]).powi(2) / denom2;
        let n1 = 1.0 - n0 - n2;
        a[k] = n0;
        b[k] = n1;
        c[k] = n2;
        d[k] = points[k];
    }

    let last = n - 1;
    match tangents[1].and_then(unit) {
        Some(e) => {
            b[last] = 1.0;
            a[last] = 0.0;
            d[last] = [ql[0] - e[0] * (hl / 3.0), ql[1] - e[1] * (hl / 3.0)];
        }
        None => {
            let w = t[n - 1]
                - if n >= 3 {
                    t[n - 3]
                } else {
                    t[0]
                };
            let r = w / hl;
            a[last] = 1.0;
            b[last] = -(1.0 + r);
            d[last] = [-ql[0] * r, -ql[1] * r];
        }
    }

    for i in 1..n {
        if b[i - 1].abs() < 1e-30 {
            return None;
        }
        let w = a[i] / b[i - 1];
        b[i] -= w * c[i - 1];
        d[i][0] -= d[i - 1][0] * w;
        d[i][1] -= d[i - 1][1] * w;
    }
    if b[n - 1].abs() < 1e-30 {
        return None;
    }
    let mut q = vec![[0.0, 0.0]; n];
    q[n - 1] = [d[n - 1][0] / b[n - 1], d[n - 1][1] / b[n - 1]];
    for i in (0..n - 1).rev() {
        q[i] = [
            (d[i][0] - q[i + 1][0] * c[i]) / b[i],
            (d[i][1] - q[i + 1][1] * c[i]) / b[i],
        ];
    }

    let mut control = Vec::with_capacity(n + 2);
    control.push(q0);
    control.extend(q);
    control.push(ql);
    if control.iter().all(|p| p[0].is_finite() && p[1].is_finite()) {
        Some((control, u))
    } else {
        None
    }
}

fn shift_p2(p: P2, frame: ViewFrameKind, origin_shift: [f64; 3]) -> P2 {
    match frame {
        ViewFrameKind::Plan => [p[0] - origin_shift[0], p[1] - origin_shift[1]],
        ViewFrameKind::Section => [p[0], p[1] - origin_shift[2]],
        ViewFrameKind::Drafting | ViewFrameKind::Sheet => p,
    }
}

/// Convert BIMCraft flat curve JSON fields (on `DetailLine` or `SketchLine`) into IR `Curve2`s.
pub fn bimc_curve_fields_to_ir_curves(
    obj: &Value,
    frame: ViewFrameKind,
    origin_shift: [f64; 3],
) -> Option<Vec<Curve2>> {
    let sp = |p: P2| shift_p2(p, frame, origin_shift);

    // 1. Single segment: start + end (+ optional arc / through)
    if let (Some(a), Some(b)) = (read_p2(obj.get("start")), read_p2(obj.get("end"))) {
        let sa = sp(a);
        let sb = sp(b);
        if let Some(t) = read_p2(obj.get("through")) {
            return Some(vec![Curve2::Arc {
                start: sa,
                mid: sp(t),
                end: sb,
            }]);
        }
        let sweep = obj
            .get("arc")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        if sweep.abs() > 1e-6 {
            let mid = arc_mid_from_sweep(sa, sb, sweep);
            return Some(vec![Curve2::Arc {
                start: sa,
                mid,
                end: sb,
            }]);
        }
        return Some(vec![Curve2::Line { start: sa, end: sb }]);
    }

    // 2. Polyline: points (+ optional arcs, closed)
    if let Some(pts) = read_p2_vec(obj.get("points")) {
        if pts.len() < 2 {
            return None;
        }
        let closed = obj.get("closed").and_then(Value::as_bool).unwrap_or(false);
        let arcs = read_f64_vec(obj.get("arcs")).unwrap_or_default();
        let seg_count = if closed { pts.len() } else { pts.len() - 1 };
        let mut out = Vec::with_capacity(seg_count);
        for i in 0..seg_count {
            let a = sp(pts[i]);
            let b = sp(pts[(i + 1) % pts.len()]);
            let sweep = arcs.get(i).copied().unwrap_or(0.0);
            if sweep.abs() > 1e-6 {
                out.push(Curve2::Arc {
                    start: a,
                    mid: arc_mid_from_sweep(a, b, sweep),
                    end: b,
                });
            } else {
                out.push(Curve2::Line { start: a, end: b });
            }
        }
        return (!out.is_empty()).then_some(out);
    }

    // 3. Circle: centre + radius
    if let (Some(c), Some(r)) = (read_p2(obj.get("centre")), obj.get("radius").and_then(Value::as_f64)) {
        if r.is_finite() && r > 0.0 {
            return Some(vec![Curve2::Circle {
                centre: sp(c),
                radius: r,
            }]);
        }
        return None;
    }

    // 4. Ellipse: centre + radii (+ angle, span)
    if let (Some(c), Some(radii)) = (read_p2(obj.get("centre")), read_p2(obj.get("radii"))) {
        let rx = radii[0].abs();
        let ry = radii[1].abs();
        if rx <= 0.0 || ry <= 0.0 {
            return None;
        }
        let angle = obj
            .get("angle")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let mut span = read_p2(obj.get("span"));
        if radii[1] < 0.0 {
            if let Some([s0, s1]) = span {
                span = Some([-s1, -s0]);
            }
        }
        return Some(vec![Curve2::Ellipse {
            centre: sp(c),
            radii: [rx, ry],
            rotation_deg: angle,
            span_deg: span,
        }]);
    }

    // 5. Control-point spline: control (+ knots)
    if let Some(ctrl) = read_p2_vec(obj.get("control")) {
        if ctrl.len() < 2 {
            return None;
        }
        let shifted: Vec<P2> = ctrl.into_iter().map(sp).collect();
        let knots = read_f64_vec(obj.get("knots"));
        return Some(vec![Curve2::Spline {
            control_points: shifted,
            knots,
        }]);
    }

    // 6. Fitted spline: fit (+ start_tangent, end_tangent)
    if let Some(fit_pts) = read_p2_vec(obj.get("fit")) {
        if fit_pts.len() < 2 {
            return None;
        }
        let shifted: Vec<P2> = fit_pts.into_iter().map(sp).collect();
        let tangents = [
            read_p2(obj.get("start_tangent")),
            read_p2(obj.get("end_tangent")),
        ];
        if let Some((control_points, knots)) = fit_spline_to_bspline(&shifted, tangents) {
            return Some(vec![Curve2::Spline {
                control_points,
                knots: Some(knots),
            }]);
        }
        return Some(vec![Curve2::Spline {
            control_points: shifted,
            knots: None,
        }]);
    }

    None
}

/// Apply `CoordXform` and `unit_scale` to an IR `Curve2`, producing a `Curve2` in BIMCraft internal mm.
pub fn untransform_curve2_to_bimc_mm(
    curve: &Curve2,
    frame: ViewFrameKind,
    xform: &CoordXform,
    unit_scale: f64,
) -> Curve2 {
    let eff_scale = if frame == ViewFrameKind::Sheet {
        1.0
    } else {
        unit_scale
    };
    let pt = |p: P2| xform.untransform_view_p2([p[0] * eff_scale, p[1] * eff_scale], frame);
    match curve {
        Curve2::Line { start, end } => Curve2::Line {
            start: pt(*start),
            end: pt(*end),
        },
        Curve2::Arc { start, mid, end } => Curve2::Arc {
            start: pt(*start),
            mid: pt(*mid),
            end: pt(*end),
        },
        Curve2::Circle { centre, radius } => Curve2::Circle {
            centre: pt(*centre),
            radius: radius * eff_scale,
        },
        Curve2::Ellipse {
            centre,
            radii,
            rotation_deg,
            span_deg,
        } => Curve2::Ellipse {
            centre: pt(*centre),
            radii: [radii[0] * eff_scale, radii[1] * eff_scale],
            rotation_deg: xform.untransform_view_angle(*rotation_deg, frame),
            span_deg: *span_deg,
        },
        Curve2::Spline {
            control_points,
            knots,
        } => Curve2::Spline {
            control_points: control_points.iter().map(|p| pt(*p)).collect(),
            knots: knots.clone(),
        },
    }
}

/// Remove all 17 flat BIMCraft curve fields from a JSON object (leaving metadata intact).
pub fn clear_bimc_curve_fields(rec: &mut Map<String, Value>) {
    for key in BIMC_CURVE_FIELDS {
        rec.remove(*key);
    }
}

/// Write a single `Curve2` (already in BIMCraft internal mm) into BIMCraft flat curve fields.
pub fn write_single_curve2_to_bimc_fields(rec: &mut Map<String, Value>, curve: &Curve2) {
    clear_bimc_curve_fields(rec);
    match curve {
        Curve2::Line { start, end } => {
            rec.insert("start".to_string(), json!(start));
            rec.insert("end".to_string(), json!(end));
        }
        Curve2::Arc { start, mid, end } => {
            rec.insert("start".to_string(), json!(start));
            rec.insert("end".to_string(), json!(end));
            let sweep = sweep_deg_from_arc_points(*start, *mid, *end);
            if sweep.abs() > 1e-6 {
                rec.insert("arc".to_string(), json!(sweep));
            }
        }
        Curve2::Circle { centre, radius } => {
            rec.insert("centre".to_string(), json!(centre));
            rec.insert("radius".to_string(), json!(radius));
        }
        Curve2::Ellipse {
            centre,
            radii,
            rotation_deg,
            span_deg,
        } => {
            rec.insert("centre".to_string(), json!(centre));
            rec.insert("radii".to_string(), json!(radii));
            if rotation_deg.abs() > 1e-9 {
                rec.insert("angle".to_string(), json!(rotation_deg));
            }
            if let Some(span) = span_deg {
                rec.insert("span".to_string(), json!(span));
            }
        }
        Curve2::Spline {
            control_points,
            knots,
        } => {
            rec.insert("control".to_string(), json!(control_points));
            if let Some(k) = knots {
                rec.insert("knots".to_string(), json!(k));
            }
        }
    }
}

/// Write a list of `Curve2` (already in BIMCraft internal mm) into BIMCraft flat curve fields.
/// Single curves map 1:1; connected line/arc chains map to a BIMCraft polyline (`points`/`arcs`/`closed`).
pub fn write_curves_to_bimc_fields(rec: &mut Map<String, Value>, curves: &[Curve2]) -> bool {
    if curves.is_empty() {
        return false;
    }
    if curves.len() == 1 {
        write_single_curve2_to_bimc_fields(rec, &curves[0]);
        return true;
    }

    // Check if all curves are Line or Arc forming a connected chain
    let mut pts: Vec<P2> = Vec::with_capacity(curves.len() + 1);
    let mut arcs: Vec<f64> = Vec::with_capacity(curves.len());
    let mut chain_ok = true;

    for (idx, c) in curves.iter().enumerate() {
        let (s, e, sweep) = match c {
            Curve2::Line { start, end } => (*start, *end, 0.0),
            Curve2::Arc { start, mid, end } => (*start, *end, sweep_deg_from_arc_points(*start, *mid, *end)),
            _ => {
                chain_ok = false;
                break;
            }
        };
        if idx == 0 {
            pts.push(s);
            pts.push(e);
            arcs.push(sweep);
        } else if let Some(&prev_end) = pts.last() {
            if dist2(prev_end, s) <= 5.0 {
                pts.push(e);
                arcs.push(sweep);
            } else {
                chain_ok = false;
                break;
            }
        }
    }

    if chain_ok && pts.len() >= 3 {
        clear_bimc_curve_fields(rec);
        let closed = pts
            .first()
            .zip(pts.last())
            .is_some_and(|(a, b)| dist2(*a, *b) <= 5.0)
            && pts.len() >= 4;
        if closed {
            pts.pop();
        }
        rec.insert("points".to_string(), json!(pts));
        if arcs.iter().any(|a| a.abs() > 1e-6) {
            rec.insert("arcs".to_string(), json!(arcs));
        }
        if closed {
            rec.insert("closed".to_string(), json!(true));
        }
        return true;
    }

    // Fallback: write the first curve cleanly
    write_single_curve2_to_bimc_fields(rec, &curves[0]);
    false
}

/// Compare two `Curve2` values within `tol_mm` (position/radius) and 0.01° (angles).
pub fn curve2_approx_eq(a: &Curve2, b: &Curve2, tol_mm: f64) -> bool {
    match (a, b) {
        (Curve2::Line { start: s1, end: e1 }, Curve2::Line { start: s2, end: e2 }) => {
            pts2_close_mm(*s1, *s2, tol_mm) && pts2_close_mm(*e1, *e2, tol_mm)
        }
        (
            Curve2::Arc {
                start: s1,
                mid: m1,
                end: e1,
            },
            Curve2::Arc {
                start: s2,
                mid: m2,
                end: e2,
            },
        ) => {
            pts2_close_mm(*s1, *s2, tol_mm)
                && pts2_close_mm(*m1, *m2, tol_mm)
                && pts2_close_mm(*e1, *e2, tol_mm)
        }
        (
            Curve2::Circle {
                centre: c1,
                radius: r1,
            },
            Curve2::Circle {
                centre: c2,
                radius: r2,
            },
        ) => pts2_close_mm(*c1, *c2, tol_mm) && (r1 - r2).abs() <= tol_mm,
        (
            Curve2::Ellipse {
                centre: c1,
                radii: r1,
                rotation_deg: a1,
                span_deg: sp1,
            },
            Curve2::Ellipse {
                centre: c2,
                radii: r2,
                rotation_deg: a2,
                span_deg: sp2,
            },
        ) => {
            let span_ok = match (sp1, sp2) {
                (None, None) => true,
                (Some(x), Some(y)) => angles_close_deg(x[0], y[0]) && angles_close_deg(x[1], y[1]),
                _ => false,
            };
            pts2_close_mm(*c1, *c2, tol_mm)
                && (r1[0] - r2[0]).abs() <= tol_mm
                && (r1[1] - r2[1]).abs() <= tol_mm
                && angles_close_deg(*a1, *a2)
                && span_ok
        }
        (
            Curve2::Spline {
                control_points: p1,
                knots: k1,
            },
            Curve2::Spline {
                control_points: p2,
                knots: k2,
            },
        ) => {
            if p1.len() != p2.len() {
                return false;
            }
            if !p1.iter().zip(p2).all(|(x, y)| pts2_close_mm(*x, *y, tol_mm)) {
                return false;
            }
            match (k1, k2) {
                (None, None) => true,
                (Some(u1), Some(u2)) => {
                    u1.len() == u2.len()
                        && u1.iter().zip(u2).all(|(x, y)| (x - y).abs() <= 1e-3)
                }
                _ => false,
            }
        }
        _ => false,
    }
}

pub fn curves_approx_eq(a: &[Curve2], b: &[Curve2], tol_mm: f64) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| curve2_approx_eq(x, y, tol_mm))
}

/// Export outcome for a BIMCraft `DetailLine` (`category: "line"`).
pub enum LineExportOutcome {
    Item(Value),
    /// Unsupported variant (e.g. batt `insulation` or degenerate geometry); forces `complete = false`.
    Skipped,
}

/// Export a BIMCraft `DetailLine` (`category: "line"`) to IR v0.4 `detail_line` or `revision_cloud`.
#[allow(clippy::too_many_arguments)]
pub fn extract_detail_line_or_cloud(
    id_str: &str,
    el: &Value,
    view_key: &str,
    frame: ViewFrameKind,
    origin_shift: [f64; 3],
    guid_to_name: &HashMap<String, String>,
    default_line_style: &str,
    sidecar: Option<&DrawingSidecar>,
    usage: &mut TypeRefUsage,
    diagnostics: &mut Vec<Value>,
) -> Result<LineExportOutcome, CliError> {
    // Batt insulation is not representable in IR v0.4 -> emit clear loss diagnostic & mark incomplete
    if let Some(width) = el.get("insulation").and_then(Value::as_f64) {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped BIMCraft batt insulation line (id={id_str}, width={width} mm): batt insulation is not supported in IR v0.4."),
            "metrics": { "bimcraft_id": id_str, "category": "line", "reason": "insulation", "width_mm": width }
        }));
        return Ok(LineExportOutcome::Skipped);
    }

    let cloud_arc = el
        .get("cloud")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0);
    let ir_kind = if cloud_arc.is_some() {
        "revision_cloud"
    } else {
        "detail_line"
    };

    let raw_guid = el.get("guid").and_then(Value::as_str);
    let label = format!("line id={id_str}");
    let (sync_key, revit_uid) = resolve_export_identity(ir_kind, raw_guid, &label, sidecar)?;

    let Some(curves) = bimc_curve_fields_to_ir_curves(el, frame, origin_shift) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft detail line (id={id_str}) with invalid or empty curve geometry."),
            "metrics": { "bimcraft_id": id_str, "category": "line" }
        }));
        return Ok(LineExportOutcome::Skipped);
    };

    let raw_style = el.get("style").and_then(Value::as_str).unwrap_or("");
    let style_name = if raw_style.is_empty() {
        default_line_style.to_string()
    } else {
        resolve_lib_name(raw_style, guid_to_name).to_string()
    };
    usage.line_styles.insert(style_name.clone());

    let curves_json = serde_json::to_value(&curves).map_err(|e| {
        CliError::validation(
            "INVALID_DRAWING",
            format!("Failed serializing 2D curves for line id={id_str}: {e}"),
            "Check curve coordinates for non-finite values.",
            None,
        )
    })?;

    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sync_key));
    obj.insert("kind".to_string(), json!(ir_kind));
    if let Some(uid) = revit_uid {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert("view_key".to_string(), json!(view_key));
    obj.insert("style".to_string(), json!(style_name));
    obj.insert("curves".to_string(), curves_json);

    if let Some(arc_len) = cloud_arc {
        obj.insert("arc_length".to_string(), json!(arc_len));
        match el.get("revision").and_then(Value::as_str) {
            Some(r) => {
                obj.insert("revision".to_string(), json!(r));
            }
            None => {
                obj.insert("revision".to_string(), Value::Null);
            }
        }
    }

    Ok(LineExportOutcome::Item(Value::Object(obj)))
}

/// Create or surgically patch a BIMCraft `DetailLine` (`category: "line"`) from an IR v0.4
/// `detail_line` or `revision_cloud`. Enforces `DRAWING_KIND_CONFLICT` on cloud/non-cloud mismatch.
#[allow(clippy::too_many_arguments)]
pub fn apply_detail_line_or_cloud(
    item: &Map<String, Value>,
    is_cloud: bool,
    target_view: &WrittenViewTarget,
    guid: &str,
    existing_rec: Option<&Map<String, Value>>,
    base_guid_to_name: &HashMap<String, String>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    type_guids: &mut AnnotationTypeGuids,
    xform: &CoordXform,
    unit_scale: f64,
    diagnostics: &mut Vec<Value>,
) -> Result<Map<String, Value>, CliError> {
    let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
    let raw_curves = item
        .get("curves")
        .cloned()
        .ok_or_else(|| {
            CliError::validation(
                "INVALID_DRAWING",
                format!("Drawing line '{sync_key}' is missing 'curves'."),
                "Provide at least one Curve2 entry in 'curves'.",
                None,
            )
        })?;
    let parsed_curves: Vec<Curve2> = serde_json::from_value(raw_curves).map_err(|e| {
        CliError::validation(
            "INVALID_DRAWING",
            format!("Invalid curves on '{sync_key}': {e}"),
            "Check Curve2 definitions against scene-ir.v0.4.json.",
            None,
        )
    })?;
    let curves_mm: Vec<Curve2> = parsed_curves
        .iter()
        .map(|c| untransform_curve2_to_bimc_mm(c, target_view.frame, xform, unit_scale))
        .collect();

    let ir_style = item
        .get("style")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Thin Lines");
    let eff_scale = if target_view.frame == ViewFrameKind::Sheet {
        1.0
    } else {
        unit_scale
    };
    let ir_arc_length = if is_cloud {
        item.get("arc_length")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v * eff_scale)
    } else {
        None
    };

    if let Some(base) = existing_rec {
        // Enforce DRAWING_KIND_CONFLICT: never silently convert between line, cloud, and insulation
        let base_is_insulation = base.get("insulation").is_some_and(|v| !v.is_null());
        let base_is_cloud = base.get("cloud").is_some_and(|v| !v.is_null());
        if base_is_insulation || base_is_cloud != is_cloud {
            let expected = if is_cloud { "revision_cloud" } else { "detail_line" };
            let actual = if base_is_insulation {
                "insulation"
            } else if base_is_cloud {
                "revision_cloud"
            } else {
                "detail_line"
            };
            return Err(CliError::validation(
                "DRAWING_KIND_CONFLICT",
                format!(
                    "Drawing item '{sync_key}' is '{expected}' in IR, but matched base BIMCraft record is '{actual}'."
                ),
                "Use a distinct sync_key or update the base project explicitly instead of changing line kind.",
                Some(json!({ "sync_key": sync_key, "incoming_kind": expected, "base_kind": actual })),
            ));
        }

        let mut rec = base.clone();

        // View & ceiling
        let cur_view = base.get("view").and_then(Value::as_str).unwrap_or("");
        let cur_ceiling = base.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
        if !target_view.matches_bimc_view(cur_view, cur_ceiling) {
            rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
            if target_view.ceiling {
                rec.insert("ceiling".to_string(), json!(true));
            } else {
                rec.remove("ceiling");
            }
        }

        // Style
        let cur_style_raw = base.get("style").and_then(Value::as_str).unwrap_or("");
        let cur_style_name = resolve_lib_name(cur_style_raw, base_guid_to_name);
        if cur_style_name != ir_style {
            let sg = ensure_line_style_guid(project, next_id, ir_style, type_guids);
            rec.insert("style".to_string(), json!(sg));
        }

        // Curve geometry (surgical: compare against base exported in internal mm)
        let base_curves = bimc_curve_fields_to_ir_curves(
            &Value::Object(base.clone()),
            target_view.frame,
            [0.0, 0.0, 0.0],
        );
        let geom_same = base_curves
            .as_deref()
            .is_some_and(|bc| curves_approx_eq(bc, &curves_mm, COORD_TOL_MM));
        if !geom_same {
            let all_written = write_curves_to_bimc_fields(&mut rec, &curves_mm);
            if !all_written && curves_mm.len() > 1 {
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_MULTICURVE_SIMPLIFIED",
                    "message": format!(
                        "Detail line '{sync_key}' has {} disconnected/non-poly curves; wrote primary curve to BIMCraft DetailLine.",
                        curves_mm.len()
                    ),
                    "metrics": { "sync_key": sync_key, "curve_count": curves_mm.len() }
                }));
            }
        }

        // Cloud fields
        if is_cloud {
            if let Some(new_arc) = ir_arc_length {
                let cur_arc = base.get("cloud").and_then(Value::as_f64).unwrap_or(0.0);
                if (cur_arc - new_arc).abs() > COORD_TOL_MM {
                    rec.insert("cloud".to_string(), json!(new_arc));
                }
            }
            match item.get("revision") {
                None => {}
                Some(Value::Null) => {
                    rec.remove("revision");
                }
                Some(v) => {
                    if let Some(s) = v.as_str() {
                        if base.get("revision").and_then(Value::as_str) != Some(s) {
                            rec.insert("revision".to_string(), json!(s));
                        }
                    }
                }
            }
        }

        return Ok(rec);
    }

    // Create new BIMCraft DetailLine
    let sg = ensure_line_style_guid(project, next_id, ir_style, type_guids);
    let mut rec = Map::new();
    rec.insert("guid".to_string(), json!(guid));
    rec.insert("category".to_string(), json!("line"));
    rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
    if target_view.ceiling {
        rec.insert("ceiling".to_string(), json!(true));
    }
    rec.insert("style".to_string(), json!(sg));
    let all_written = write_curves_to_bimc_fields(&mut rec, &curves_mm);
    if !all_written && curves_mm.len() > 1 {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_MULTICURVE_SIMPLIFIED",
            "message": format!(
                "Detail line '{sync_key}' has {} disconnected/non-poly curves; wrote primary curve to BIMCraft DetailLine.",
                curves_mm.len()
            ),
            "metrics": { "sync_key": sync_key, "curve_count": curves_mm.len() }
        }));
    }
    if is_cloud {
        let arc_len = ir_arc_length.unwrap_or(400.0);
        rec.insert("cloud".to_string(), json!(arc_len));
        if let Some(rev) = item.get("revision").and_then(Value::as_str) {
            rec.insert("revision".to_string(), json!(rev));
        }
    }
    Ok(rec)
}
