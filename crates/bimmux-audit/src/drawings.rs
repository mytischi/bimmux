//! Pure-geometry 2D drawing layout & annotation audit (B1, B2, B8) for Scene/BIM IR v0.4.
//!
//! Runs when `doc.drawings` is present as a JSON object; leaves non-drawing IR v0.1-v0.3
//! audit behavior completely unchanged. Zero production `.unwrap()` calls.

use serde_json::{json, Value};
use std::collections::HashMap;

const OUT_OF_SHEET_TOL_MM: f64 = 1.0;
const VIEWPORT_OVERLAP_MIN_MM2: f64 = 1.0;
const VIEWPORT_OCCLUSION_MIN_PCT: f64 = 1.0;
const ANNOTATION_OVERLAP_MIN_PAPER_MM2: f64 = 0.5;
const SHEET_TITLE_MAX_LINE_CHARS: usize = 32;
const DEFAULT_FONT_SIZE_MM: f64 = 2.5;
const DEFAULT_VIEW_SCALE: f64 = 50.0;

#[derive(Debug, Clone, Copy)]
struct Rect2 {
    x_min: f64,
    y_min: f64,
    x_max: f64,
    y_max: f64,
}

impl Rect2 {
    fn from_bounds(x0: f64, y0: f64, x1: f64, y1: f64) -> Option<Self> {
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return None;
        }
        let x_min = x0.min(x1);
        let x_max = x0.max(x1);
        let y_min = y0.min(y1);
        let y_max = y0.max(y1);
        Some(Self {
            x_min,
            y_min,
            x_max,
            y_max,
        })
    }

    fn width(self) -> f64 {
        (self.x_max - self.x_min).max(0.0)
    }

    fn height(self) -> f64 {
        (self.y_max - self.y_min).max(0.0)
    }

    fn area(self) -> f64 {
        self.width() * self.height()
    }

    fn intersection_area(self, other: Self) -> f64 {
        let ix0 = self.x_min.max(other.x_min);
        let iy0 = self.y_min.max(other.y_min);
        let ix1 = self.x_max.min(other.x_max);
        let iy1 = self.y_max.min(other.y_max);
        if ix1 > ix0 && iy1 > iy0 {
            (ix1 - ix0) * (iy1 - iy0)
        } else {
            0.0
        }
    }

    fn center(self) -> [f64; 2] {
        [
            0.5 * (self.x_min + self.x_max),
            0.5 * (self.y_min + self.y_max),
        ]
    }
}

#[derive(Debug, Clone)]
struct PlacedViewport {
    item_idx: usize,
    order_on_sheet: usize,
    sync_key: String,
    view_key: String,
    rect_mm: Rect2,
}

#[derive(Debug, Clone)]
struct AnnotationBox {
    item_idx: usize,
    sync_key: String,
    kind: String,
    rect_model_mm: Rect2,
}

fn round_n(v: f64, decimals: i32) -> f64 {
    let f = 10f64.powi(decimals);
    let r = (v * f).round() / f;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn as_f64_finite(v: Option<&Value>) -> Option<f64> {
    let val = v?;
    if val.is_boolean() {
        return None;
    }
    let n = val.as_f64()?;
    n.is_finite().then_some(n)
}

fn as_p2(v: Option<&Value>) -> Option<[f64; 2]> {
    let arr = v?.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    let x = as_f64_finite(arr.first())?;
    let y = as_f64_finite(arr.get(1))?;
    Some([x, y])
}

fn as_rect_pair(v: Option<&Value>, to_mm: f64) -> Option<Rect2> {
    let arr = v?.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    let p0 = as_p2(arr.first())?;
    let p1 = as_p2(arr.get(1))?;
    Rect2::from_bounds(p0[0] * to_mm, p0[1] * to_mm, p1[0] * to_mm, p1[1] * to_mm)
}

struct DefectSpec<'a> {
    sync_key: &'a str,
    kind: &'a str,
    code: &'a str,
    status: &'a str,
    path: String,
    hint: String,
    location: Option<[f64; 2]>,
    message: String,
    metrics: Value,
}

impl DefectSpec<'_> {
    fn into_value(self) -> Value {
        let loc_val = self
            .location
            .map(|p| json!([round_n(p[0], 2), round_n(p[1], 2), 0.0]));
        json!({
            "sync_key": self.sync_key,
            "kind": self.kind,
            "code": self.code,
            "status": self.status,
            "path": self.path,
            "hint": self.hint,
            "location": loc_val,
            "message": self.message,
            "metrics": self.metrics,
        })
    }
}

fn collect_curve2_points(curve: &Value, to_mm: f64, out: &mut Vec<[f64; 2]>) {
    let Some(obj) = curve.as_object() else {
        return;
    };
    let ct = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    match ct.as_str() {
        "line" => {
            if let Some(p) = as_p2(obj.get("start")) {
                out.push([p[0] * to_mm, p[1] * to_mm]);
            }
            if let Some(p) = as_p2(obj.get("end")) {
                out.push([p[0] * to_mm, p[1] * to_mm]);
            }
        }
        "arc" => {
            for field in ["start", "mid", "end"] {
                if let Some(p) = as_p2(obj.get(field)) {
                    out.push([p[0] * to_mm, p[1] * to_mm]);
                }
            }
        }
        "circle" => {
            if let (Some(c), Some(r)) = (as_p2(obj.get("centre")), as_f64_finite(obj.get("radius")))
            {
                let cx = c[0] * to_mm;
                let cy = c[1] * to_mm;
                let rm = r.abs() * to_mm;
                out.push([cx - rm, cy - rm]);
                out.push([cx + rm, cy + rm]);
            }
        }
        "ellipse" => {
            if let (Some(c), Some(rad)) =
                (as_p2(obj.get("centre")), as_p2(obj.get("radii")))
            {
                let cx = c[0] * to_mm;
                let cy = c[1] * to_mm;
                let rm = rad[0].abs().max(rad[1].abs()) * to_mm;
                out.push([cx - rm, cy - rm]);
                out.push([cx + rm, cy + rm]);
            }
        }
        "spline" => {
            if let Some(cps) = obj.get("control_points").and_then(Value::as_array) {
                for cp in cps {
                    if let Some(p) = as_p2(Some(cp)) {
                        out.push([p[0] * to_mm, p[1] * to_mm]);
                    }
                }
            }
        }
        _ => {}
    }
}

fn estimate_text_style_map(doc: &Value) -> HashMap<String, (f64, f64)> {
    let mut map = HashMap::new();
    let Some(types) = doc.get("annotation_types").and_then(Value::as_array) else {
        return map;
    };
    for t in types {
        if t.get("kind").and_then(Value::as_str) == Some("text") {
            if let Some(name) = t.get("name").and_then(Value::as_str) {
                let size_mm = as_f64_finite(t.get("size_mm"))
                    .filter(|&v| v > 0.0)
                    .unwrap_or(DEFAULT_FONT_SIZE_MM);
                let width_factor = as_f64_finite(t.get("width_factor"))
                    .filter(|&v| v > 0.0)
                    .unwrap_or(1.0);
                map.insert(name.to_string(), (size_mm, width_factor));
            }
        }
    }
    map
}

fn estimate_region_type_has_pattern(doc: &Value) -> HashMap<String, bool> {
    let mut map = HashMap::new();
    let Some(types) = doc.get("annotation_types").and_then(Value::as_array) else {
        return map;
    };
    for t in types {
        if t.get("kind").and_then(Value::as_str) == Some("filled_region") {
            if let Some(name) = t.get("name").and_then(Value::as_str) {
                let fg = t
                    .get("foreground")
                    .or_else(|| t.get("foreground_pattern"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let bg = t
                    .get("background")
                    .or_else(|| t.get("background_pattern"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                map.insert(name.to_string(), !fg.is_empty() || !bg.is_empty());
            }
        }
    }
    map
}

fn estimate_annotation_bbox_model_mm(
    item: &Value,
    view_scale: f64,
    to_mm: f64,
    text_styles: &HashMap<String, (f64, f64)>,
) -> Option<Rect2> {
    let kind = item.get("kind").and_then(Value::as_str)?;
    match kind {
        "text_note" => {
            let at = as_p2(item.get("at"))?;
            let ax = at[0] * to_mm;
            let ay = at[1] * to_mm;
            let type_name = item.get("type_name").and_then(Value::as_str).unwrap_or("");
            let (style_size, width_factor) = text_styles
                .get(type_name)
                .copied()
                .unwrap_or((DEFAULT_FONT_SIZE_MM, 1.0));
            let font_mm = as_f64_finite(item.get("size_mm"))
                .filter(|&v| v > 0.0)
                .unwrap_or(style_size);
            let raw_text = item.get("text").and_then(Value::as_str).unwrap_or("");
            let trimmed = raw_text.trim_end_matches(['\r', '\n']);
            let mut n_lines = 0usize;
            let mut max_chars = 0usize;
            for line in trimmed.lines() {
                n_lines += 1;
                max_chars = max_chars.max(line.chars().count());
            }
            if n_lines == 0 {
                n_lines = 1;
            }
            if max_chars == 0 {
                max_chars = 1;
            }
            // Conservative inner box in paper mm, scaled into view-local model mm.
            let w_model = (max_chars as f64) * 0.55 * font_mm * width_factor * view_scale;
            let h_model = (n_lines as f64) * 1.15 * font_mm * view_scale;
            let angle_deg = as_f64_finite(item.get("angle_deg")).unwrap_or(0.0);
            let (sin_a, cos_a) = angle_deg.to_radians().sin_cos();
            // Local text box has `at` at top-left: [0..w_model] x [-h_model..0].
            let corners = [
                [0.0, 0.0],
                [w_model, 0.0],
                [w_model, -h_model],
                [0.0, -h_model],
            ];
            let mut x_min = f64::INFINITY;
            let mut y_min = f64::INFINITY;
            let mut x_max = f64::NEG_INFINITY;
            let mut y_max = f64::NEG_INFINITY;
            for [lx, ly] in corners {
                let rx = ax + lx * cos_a - ly * sin_a;
                let ry = ay + lx * sin_a + ly * cos_a;
                x_min = x_min.min(rx);
                y_min = y_min.min(ry);
                x_max = x_max.max(rx);
                y_max = y_max.max(ry);
            }
            Rect2::from_bounds(x_min, y_min, x_max, y_max)
        }
        "tag" => {
            let at = as_p2(item.get("at"))?;
            let cx = at[0] * to_mm;
            let cy = at[1] * to_mm;
            let text = item
                .get("measured_text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("TAG");
            let chars = text.chars().count().max(2);
            let font_mm = DEFAULT_FONT_SIZE_MM;
            let hw = 0.5 * (chars as f64) * 0.55 * font_mm * view_scale;
            let hh = 0.5 * 1.2 * font_mm * view_scale;
            Rect2::from_bounds(cx - hw, cy - hh, cx + hw, cy + hh)
        }
        "spot" => {
            let anchor = as_p2(item.get("end"))
                .or_else(|| as_p2(item.get("bend")))
                .or_else(|| as_p2(item.get("at")))?;
            let cx = anchor[0] * to_mm;
            let cy = anchor[1] * to_mm;
            let text = item
                .get("measured")
                .and_then(|m| m.get("value_string"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("0.000");
            let chars = text.chars().count().max(3);
            let font_mm = DEFAULT_FONT_SIZE_MM;
            let hw = 0.5 * (chars as f64) * 0.55 * font_mm * view_scale;
            let hh = 0.5 * 1.15 * font_mm * view_scale;
            Rect2::from_bounds(cx - hw, cy - hh, cx + hw, cy + hh)
        }
        _ => None,
    }
}

fn estimate_drafting_bbox_model_mm(
    view_key: &str,
    items: &[Value],
    view_scale: f64,
    to_mm: f64,
    text_styles: &HashMap<String, (f64, f64)>,
) -> Option<Rect2> {
    let mut pts: Vec<[f64; 2]> = Vec::new();
    for item in items {
        if item.get("view_key").and_then(Value::as_str) != Some(view_key) {
            continue;
        }
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "detail_line" | "revision_cloud" => {
                if let Some(curves) = item.get("curves").and_then(Value::as_array) {
                    for c in curves {
                        collect_curve2_points(c, to_mm, &mut pts);
                    }
                }
            }
            "filled_region" => {
                if let Some(loops) = item.get("loops").and_then(Value::as_array) {
                    for lp in loops {
                        if let Some(curves) = lp.as_array() {
                            for c in curves {
                                collect_curve2_points(c, to_mm, &mut pts);
                            }
                        }
                    }
                }
            }
            "text_note" | "tag" | "spot" => {
                if let Some(r) =
                    estimate_annotation_bbox_model_mm(item, view_scale, to_mm, text_styles)
                {
                    pts.push([r.x_min, r.y_min]);
                    pts.push([r.x_max, r.y_max]);
                }
                if let Some(p) = as_p2(item.get("at")) {
                    pts.push([p[0] * to_mm, p[1] * to_mm]);
                }
            }
            "annotation_symbol" => {
                if let Some(p) = as_p2(item.get("at")) {
                    pts.push([p[0] * to_mm, p[1] * to_mm]);
                }
            }
            "dimension" => {
                if let Some(p) = as_p2(item.get("line_at")) {
                    pts.push([p[0] * to_mm, p[1] * to_mm]);
                }
                if let Some(refs) = item.get("refs").and_then(Value::as_array) {
                    for r in refs {
                        if let Some(hint) = r.get("hint") {
                            if let Some(p) = as_p2(hint.get("point")) {
                                pts.push([p[0] * to_mm, p[1] * to_mm]);
                            }
                            if let Some(line) = hint.get("line").and_then(Value::as_array) {
                                for lp in line {
                                    if let Some(p) = as_p2(Some(lp)) {
                                        pts.push([p[0] * to_mm, p[1] * to_mm]);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if pts.is_empty() {
        return None;
    }
    let mut x_min = f64::INFINITY;
    let mut y_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    for [x, y] in pts {
        x_min = x_min.min(x);
        y_min = y_min.min(y);
        x_max = x_max.max(x);
        y_max = y_max.max(y);
    }
    Rect2::from_bounds(x_min, y_min, x_max, y_max)
}

fn estimate_view_model_size_mm(
    view: &Value,
    items: &[Value],
    scale: f64,
    to_mm: f64,
    text_styles: &HashMap<String, (f64, f64)>,
) -> Option<(f64, f64)> {
    let kind = view.get("kind").and_then(Value::as_str)?;
    match kind {
        "floor_plan" | "ceiling_plan" => {
            let rect = as_rect_pair(view.get("crop"), to_mm)?;
            Some((rect.width(), rect.height()))
        }
        "detail" => {
            let rect = as_rect_pair(view.get("region").or_else(|| view.get("crop")), to_mm)?;
            Some((rect.width(), rect.height()))
        }
        "section" | "elevation" => {
            let line = view.get("line")?;
            let start = as_p2(line.get("start"))?;
            let end = as_p2(line.get("end"))?;
            let cut_len_mm = ((end[0] - start[0]).hypot(end[1] - start[1])) * to_mm;
            let z_range = as_p2(view.get("z_range"))?;
            let z_span_mm = (z_range[1] - z_range[0]).abs() * to_mm;
            if cut_len_mm > 0.0 && z_span_mm > 0.0 {
                Some((cut_len_mm, z_span_mm))
            } else {
                None
            }
        }
        "drafting" => {
            let vk = view.get("sync_key").and_then(Value::as_str)?;
            let rect = estimate_drafting_bbox_model_mm(vk, items, scale, to_mm, text_styles)?;
            Some((rect.width(), rect.height()))
        }
        _ => None,
    }
}

/// Run pure-geometry 2D drawing layout & annotation checks (B1, B2, B8) on `doc`.
/// Returns an empty list if `doc.drawings` is absent or not an object.
pub fn audit_drawings(doc: &Value) -> Vec<Value> {
    let Some(drawings) = doc.get("drawings").and_then(Value::as_object) else {
        return Vec::new();
    };
    let units = doc
        .get("units")
        .and_then(Value::as_str)
        .unwrap_or("mm")
        .to_ascii_lowercase();
    let to_mm = if units == "m" { 1000.0 } else { 1.0 };

    let views = drawings
        .get("views")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let items = drawings
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let text_styles = estimate_text_style_map(doc);
    let region_type_has_pattern = estimate_region_type_has_pattern(doc);

    let mut views_by_key: HashMap<&str, (usize, &Value)> = HashMap::new();
    for (v_idx, v) in views.iter().enumerate() {
        if let Some(sk) = v.get("sync_key").and_then(Value::as_str) {
            views_by_key.insert(sk, (v_idx, v));
        }
    }

    let mut defects: Vec<Value> = Vec::new();

    // -------------------------------------------------------------------------
    // B8 (sheet title length): check every sheet view name
    // -------------------------------------------------------------------------
    for (v_idx, v) in views.iter().enumerate() {
        if v.get("kind").and_then(Value::as_str) != Some("sheet") {
            continue;
        }
        let sk = v.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let name = v.get("name").and_then(Value::as_str).unwrap_or("");
        let max_line_chars = name
            .lines()
            .map(|l| l.trim().chars().count())
            .max()
            .unwrap_or(0);
        if max_line_chars > SHEET_TITLE_MAX_LINE_CHARS {
            defects.push(
                DefectSpec {
                    sync_key: sk,
                    kind: "sheet",
                    code: "DRAWING_SHEET_TITLE_LONG",
                    status: "warn",
                    path: format!("$.drawings.views[{}].name", v_idx),
                    hint: format!(
                        "Shorten sheet name to <= {} characters per line or insert an explicit line break so it does not overflow the title block cell.",
                        SHEET_TITLE_MAX_LINE_CHARS
                    ),
                    location: None,
                    message: format!(
                        "Sheet '{}' name '{}' has a line of {} characters (> {} char title-cell budget).",
                        sk, name, max_line_chars, SHEET_TITLE_MAX_LINE_CHARS
                    ),
                    metrics: json!({
                        "sheet_name": name,
                        "max_line_chars": max_line_chars,
                        "budget_chars": SHEET_TITLE_MAX_LINE_CHARS,
                    }),
                }
                .into_value(),
            );
        }
    }

    // -------------------------------------------------------------------------
    // B1 & B2: Viewport paper bounds, uncropped plans, missing scale, pairwise
    // overlap, and opaque paint-order occlusion per sheet.
    // -------------------------------------------------------------------------
    let mut viewports_by_sheet: HashMap<&str, Vec<PlacedViewport>> = HashMap::new();

    for (i_idx, item) in items.iter().enumerate() {
        if item.get("kind").and_then(Value::as_str) != Some("viewport") {
            continue;
        }
        let vp_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let sheet_key = item.get("sheet_key").and_then(Value::as_str).unwrap_or("");
        let view_key = item.get("view_key").and_then(Value::as_str).unwrap_or("");
        let item_path = format!("$.drawings.items[{}]", i_idx);

        let Some(&(_, sheet_view)) = views_by_key.get(sheet_key) else {
            continue;
        };
        if sheet_view.get("kind").and_then(Value::as_str) != Some("sheet") {
            continue;
        }
        let sheet_w = as_f64_finite(sheet_view.get("width_mm")).unwrap_or(0.0);
        let sheet_h = as_f64_finite(sheet_view.get("height_mm")).unwrap_or(0.0);

        let Some(&(_, target_view)) = views_by_key.get(view_key) else {
            continue;
        };
        let target_kind = target_view
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("");
        let target_name = target_view
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(view_key);

        let center_mm = as_p2(item.get("center_mm"));

        // Explicit scale check (viewport.scale or target view scale)
        let resolved_scale = as_f64_finite(item.get("scale"))
            .filter(|&s| s > 0.0)
            .or_else(|| as_f64_finite(target_view.get("scale")).filter(|&s| s > 0.0));
        if resolved_scale.is_none() {
            defects.push(
                DefectSpec {
                    sync_key: vp_key,
                    kind: "viewport",
                    code: "DRAWING_VIEWPORT_MISSING_SCALE",
                    status: "fail",
                    path: format!("{}.scale", item_path),
                    hint: "Set a positive numeric 'scale' on the viewport or its referenced view before placing it on a sheet.".to_string(),
                    location: center_mm,
                    message: format!(
                        "Viewport '{}' placing {} '{}' on sheet '{}' is missing an explicit positive scale.",
                        vp_key, target_kind, target_name, sheet_key
                    ),
                    metrics: json!({
                        "sheet_key": sheet_key,
                        "view_key": view_key,
                        "view_kind": target_kind,
                    }),
                }
                .into_value(),
            );
        }

        // Uncropped floor_plan / ceiling_plan placed on a sheet
        if matches!(target_kind, "floor_plan" | "ceiling_plan") {
            let has_valid_crop = as_rect_pair(target_view.get("crop"), to_mm)
                .is_some_and(|r| r.width() > 0.0 && r.height() > 0.0);
            if !has_valid_crop {
                defects.push(
                    DefectSpec {
                        sync_key: vp_key,
                        kind: "viewport",
                        code: "DRAWING_VIEWPORT_UNCROPPED",
                        status: "fail",
                        path: format!("{}.view_key", item_path),
                        hint: format!(
                            "Set an explicit 'crop': [[x_min, y_min], [x_max, y_max]] on view '{}' before placing it on sheet '{}' so it cannot balloon to template markers and erase sibling viewports.",
                            view_key, sheet_key
                        ),
                        location: center_mm,
                        message: format!(
                            "Placed {} '{}' ('{}') on sheet '{}' has crop=null (uncropped); uncropped plans balloon to template markers and erase sibling viewports.",
                            target_kind, target_name, view_key, sheet_key
                        ),
                        metrics: json!({
                            "sheet_key": sheet_key,
                            "view_key": view_key,
                            "view_kind": target_kind,
                            "view_name": target_name,
                        }),
                    }
                    .into_value(),
                );
                continue;
            }
        }

        let (Some(scale), Some(center)) = (resolved_scale, center_mm) else {
            continue;
        };

        let Some((model_w_mm, model_h_mm)) =
            estimate_view_model_size_mm(target_view, items, scale, to_mm, &text_styles)
        else {
            continue;
        };

        let paper_w = model_w_mm / scale;
        let paper_h = model_h_mm / scale;
        let rot_rad = as_f64_finite(item.get("rotation_deg"))
            .unwrap_or(0.0)
            .to_radians();
        let (sin_r, cos_r) = rot_rad.sin_cos();
        let bb_w = (paper_w * cos_r).abs() + (paper_h * sin_r).abs();
        let bb_h = (paper_w * sin_r).abs() + (paper_h * cos_r).abs();

        let Some(rect_mm) = Rect2::from_bounds(
            center[0] - 0.5 * bb_w,
            center[1] - 0.5 * bb_h,
            center[0] + 0.5 * bb_w,
            center[1] + 0.5 * bb_h,
        ) else {
            continue;
        };

        // Out-of-sheet bounds check (tolerance 1.0 mm)
        if sheet_w > 0.0 && sheet_h > 0.0 {
            let over_left = (-rect_mm.x_min).max(0.0);
            let over_bottom = (-rect_mm.y_min).max(0.0);
            let over_right = (rect_mm.x_max - sheet_w).max(0.0);
            let over_top = (rect_mm.y_max - sheet_h).max(0.0);
            if over_left > OUT_OF_SHEET_TOL_MM
                || over_bottom > OUT_OF_SHEET_TOL_MM
                || over_right > OUT_OF_SHEET_TOL_MM
                || over_top > OUT_OF_SHEET_TOL_MM
            {
                defects.push(
                    DefectSpec {
                        sync_key: vp_key,
                        kind: "viewport",
                        code: "DRAWING_VIEWPORT_OUT_OF_SHEET",
                        status: "fail",
                        path: format!("{}.center_mm", item_path),
                        hint: format!(
                            "Adjust center_mm, scale, or crop of '{}' so its paper box fits within [0, {}] x [0, {}] mm on sheet '{}'.",
                            vp_key,
                            round_n(sheet_w, 1),
                            round_n(sheet_h, 1),
                            sheet_key
                        ),
                        location: Some(center),
                        message: format!(
                            "Viewport '{}' paper rectangle [{:.1}, {:.1}]..[{:.1}, {:.1}] mm extends outside sheet '{}' ({:.1} x {:.1} mm).",
                            vp_key,
                            rect_mm.x_min,
                            rect_mm.y_min,
                            rect_mm.x_max,
                            rect_mm.y_max,
                            sheet_key,
                            sheet_w,
                            sheet_h
                        ),
                        metrics: json!({
                            "sheet_key": sheet_key,
                            "view_key": view_key,
                            "paper_rect_mm": [
                                round_n(rect_mm.x_min, 2),
                                round_n(rect_mm.y_min, 2),
                                round_n(rect_mm.x_max, 2),
                                round_n(rect_mm.y_max, 2),
                            ],
                            "sheet_size_mm": [round_n(sheet_w, 2), round_n(sheet_h, 2)],
                            "overflow_mm": {
                                "left": round_n(over_left, 2),
                                "bottom": round_n(over_bottom, 2),
                                "right": round_n(over_right, 2),
                                "top": round_n(over_top, 2),
                            },
                        }),
                    }
                    .into_value(),
                );
            }
        }

        let entry = viewports_by_sheet.entry(sheet_key).or_default();
        let order_on_sheet = entry.len();
        entry.push(PlacedViewport {
            item_idx: i_idx,
            order_on_sheet,
            sync_key: vp_key.to_string(),
            view_key: view_key.to_string(),
            rect_mm,
        });
    }

    // Deterministic sheet order: iterate views[] in document order so defect order is stable.
    for v in views {
        if v.get("kind").and_then(Value::as_str) != Some("sheet") {
            continue;
        }
        let Some(sheet_key) = v.get("sync_key").and_then(Value::as_str) else {
            continue;
        };
        let Some(vps) = viewports_by_sheet.get(sheet_key) else {
            continue;
        };

        for i in 0..vps.len() {
            for j in (i + 1)..vps.len() {
                let earlier = &vps[i];
                let later = &vps[j];
                let ov_mm2 = earlier.rect_mm.intersection_area(later.rect_mm);
                if ov_mm2 <= VIEWPORT_OVERLAP_MIN_MM2 {
                    continue;
                }
                let area_earlier = earlier.rect_mm.area();
                let area_later = later.rect_mm.area();
                let pct_earlier = if area_earlier > 0.0 {
                    100.0 * ov_mm2 / area_earlier
                } else {
                    0.0
                };
                let pct_later = if area_later > 0.0 {
                    100.0 * ov_mm2 / area_later
                } else {
                    0.0
                };
                let ov_center = [
                    0.5 * (earlier.rect_mm.x_min.max(later.rect_mm.x_min)
                        + earlier.rect_mm.x_max.min(later.rect_mm.x_max)),
                    0.5 * (earlier.rect_mm.y_min.max(later.rect_mm.y_min)
                        + earlier.rect_mm.y_max.min(later.rect_mm.y_max)),
                ];

                // B1: Pairwise viewport overlap
                defects.push(
                    DefectSpec {
                        sync_key: &later.sync_key,
                        kind: "viewport",
                        code: "DRAWING_VIEWPORT_OVERLAP",
                        status: "fail",
                        path: format!("$.drawings.items[{}]", later.item_idx),
                        hint: format!(
                            "Separate viewports '{}' and '{}' on sheet '{}' by adjusting center_mm, scale, or crop.",
                            earlier.sync_key, later.sync_key, sheet_key
                        ),
                        location: Some(ov_center),
                        message: format!(
                            "Viewports '{}' and '{}' overlap by {:.1} mm2 on sheet '{}' ({:.1}% of '{}', {:.1}% of '{}').",
                            earlier.sync_key,
                            later.sync_key,
                            ov_mm2,
                            sheet_key,
                            pct_earlier,
                            earlier.sync_key,
                            pct_later,
                            later.sync_key
                        ),
                        metrics: json!({
                            "sheet_key": sheet_key,
                            "sync_key_a": earlier.sync_key,
                            "sync_key_b": later.sync_key,
                            "view_key_a": earlier.view_key,
                            "view_key_b": later.view_key,
                            "overlap_mm2": round_n(ov_mm2, 2),
                            "overlap_pct_a": round_n(pct_earlier, 2),
                            "overlap_pct_b": round_n(pct_later, 2),
                        }),
                    }
                    .into_value(),
                );

                // B2: Opaque paint-order occlusion (later viewport occludes > 1% of earlier)
                if pct_earlier > VIEWPORT_OCCLUSION_MIN_PCT {
                    defects.push(
                        DefectSpec {
                            sync_key: &earlier.sync_key,
                            kind: "viewport",
                            code: "DRAWING_VIEWPORT_OCCLUDED",
                            status: "fail",
                            path: format!("$.drawings.items[{}]", earlier.item_idx),
                            hint: format!(
                                "Move '{}' or '{}' so opaque viewport background paint order does not erase '{}'.",
                                earlier.sync_key, later.sync_key, earlier.sync_key
                            ),
                            location: Some(ov_center),
                            message: format!(
                                "Viewport '{}' (order {}) is occluded by {:.1}% ({:.1} mm2) by later viewport '{}' (order {}) on sheet '{}'.",
                                earlier.sync_key,
                                earlier.order_on_sheet,
                                pct_earlier,
                                ov_mm2,
                                later.sync_key,
                                later.order_on_sheet,
                                sheet_key
                            ),
                            metrics: json!({
                                "sheet_key": sheet_key,
                                "occluded_sync_key": earlier.sync_key,
                                "occluded_by_sync_key": later.sync_key,
                                "earlier_order": earlier.order_on_sheet,
                                "later_order": later.order_on_sheet,
                                "occluded_mm2": round_n(ov_mm2, 2),
                                "occluded_pct": round_n(pct_earlier, 2),
                            }),
                        }
                        .into_value(),
                    );
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // B8: Null/empty filled-region foreground hatch pattern + 2D annotation overlap
    // -------------------------------------------------------------------------
    let mut ann_boxes_by_view: HashMap<&str, Vec<AnnotationBox>> = HashMap::new();

    for (i_idx, item) in items.iter().enumerate() {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        let sk = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let view_key = item.get("view_key").and_then(Value::as_str).unwrap_or("");

        if kind == "filled_region" {
            let type_name = item.get("type_name").and_then(Value::as_str).unwrap_or("");
            if let Some(&has_pattern) = region_type_has_pattern.get(type_name) {
                if !has_pattern {
                    defects.push(
                        DefectSpec {
                            sync_key: sk,
                            kind: "filled_region",
                            code: "DRAWING_EMPTY_HATCH_PATTERN",
                            status: "warn",
                            path: format!("$.drawings.items[{}].type_name", i_idx),
                            hint: format!(
                                "Assign a non-empty foreground fill pattern on filled_region annotation type '{}' so '{}' renders visibly.",
                                type_name, sk
                            ),
                            location: None,
                            message: format!(
                                "Filled region '{}' references filled_region type '{}' whose foreground pattern is null or empty (invisible hatch).",
                                sk, type_name
                            ),
                            metrics: json!({
                                "view_key": view_key,
                                "type_name": type_name,
                            }),
                        }
                        .into_value(),
                    );
                }
            }
            continue;
        }

        if matches!(kind, "text_note" | "tag" | "spot") {
            let is_sheet = views_by_key
                .get(view_key)
                .is_some_and(|(_, v)| v.get("kind").and_then(Value::as_str) == Some("sheet"));
            let view_scale = if is_sheet {
                1.0
            } else {
                views_by_key
                    .get(view_key)
                    .and_then(|(_, v)| as_f64_finite(v.get("scale")).filter(|&s| s > 0.0))
                    .unwrap_or(DEFAULT_VIEW_SCALE)
            };
            // Per IR v0.4 contract, sheet-owned 2D coordinates are always paper mm regardless of `doc.units`.
            let item_to_mm = if is_sheet { 1.0 } else { to_mm };
            if let Some(rect_model_mm) =
                estimate_annotation_bbox_model_mm(item, view_scale, item_to_mm, &text_styles)
            {
                ann_boxes_by_view
                    .entry(view_key)
                    .or_default()
                    .push(AnnotationBox {
                        item_idx: i_idx,
                        sync_key: sk.to_string(),
                        kind: kind.to_string(),
                        rect_model_mm,
                    });
            }
        }
    }

    // Check pairwise 2D annotation collisions in deterministic view order.
    let mut visited_views: Vec<&str> = views
        .iter()
        .filter_map(|v| v.get("sync_key").and_then(Value::as_str))
        .collect();
    for &vk in ann_boxes_by_view.keys() {
        if !visited_views.contains(&vk) {
            visited_views.push(vk);
        }
    }

    for vk in visited_views {
        let Some(boxes) = ann_boxes_by_view.get(vk) else {
            continue;
        };
        let view_scale = views_by_key
            .get(vk)
            .map(|(_, v)| {
                if v.get("kind").and_then(Value::as_str) == Some("sheet") {
                    1.0
                } else {
                    as_f64_finite(v.get("scale"))
                        .filter(|&s| s > 0.0)
                        .unwrap_or(DEFAULT_VIEW_SCALE)
                }
            })
            .unwrap_or(DEFAULT_VIEW_SCALE);
        let scale_sq = view_scale * view_scale;

        for i in 0..boxes.len() {
            for j in (i + 1)..boxes.len() {
                let a = &boxes[i];
                let b = &boxes[j];
                let ov_model_mm2 = a.rect_model_mm.intersection_area(b.rect_model_mm);
                if ov_model_mm2 <= 0.0 {
                    continue;
                }
                let ov_paper_mm2 = ov_model_mm2 / scale_sq;
                if ov_paper_mm2 > ANNOTATION_OVERLAP_MIN_PAPER_MM2 {
                    let center = b.rect_model_mm.center();
                    defects.push(
                        DefectSpec {
                            sync_key: &b.sync_key,
                            kind: &b.kind,
                            code: "DRAWING_ANNOTATION_OVERLAP",
                            status: "warn",
                            path: format!("$.drawings.items[{}]", b.item_idx),
                            hint: format!(
                                "Reposition '{}' ({}) or '{}' ({}) in view '{}' so their text boxes do not collide.",
                                a.sync_key, a.kind, b.sync_key, b.kind, vk
                            ),
                            location: Some(center),
                            message: format!(
                                "Annotation '{}' ({}) overlaps '{}' ({}) in view '{}' by {:.2} paper mm2.",
                                a.sync_key, a.kind, b.sync_key, b.kind, vk, ov_paper_mm2
                            ),
                            metrics: json!({
                                "view_key": vk,
                                "sync_key_a": a.sync_key,
                                "kind_a": a.kind,
                                "sync_key_b": b.sync_key,
                                "kind_b": b.kind,
                                "view_scale": view_scale,
                                "overlap_paper_mm2": round_n(ov_paper_mm2, 3),
                            }),
                        }
                        .into_value(),
                    );
                }
            }
        }
    }

    defects
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit_scene;

    fn base_v04_clean_doc() -> Value {
        json!({
            "schema_version": "0.4",
            "units": "mm",
            "annotation_types": [
                {
                    "kind": "text",
                    "name": "Note 2.5mm",
                    "font": "Arial",
                    "size_mm": 2.5,
                    "width_factor": 1.0
                },
                {
                    "kind": "fill_pattern",
                    "name": "Cross 45",
                    "target": "drafting",
                    "lines": [
                        { "angle_deg": 45.0, "origin": [0.0, 0.0], "shift": 0.0, "spacing": 3.0 }
                    ]
                },
                {
                    "kind": "filled_region",
                    "name": "Hatch Zone",
                    "foreground": "Cross 45",
                    "background": null,
                    "masking": false
                }
            ],
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "level/L2", "kind": "level", "name": "Level 2", "elevation": 3600.0 },
                {
                    "sync_key": "wall/south",
                    "kind": "wall",
                    "level": "Level 1",
                    "top_level": "Level 2",
                    "type_name": "Generic - 200mm",
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
                }
            ],
            "drawings": {
                "complete": true,
                "views": [
                    {
                        "kind": "floor_plan",
                        "sync_key": "view/plan_l1",
                        "name": "Level 1",
                        "level": "Level 1",
                        "primary": true,
                        "scale": 50,
                        "crop": [[-1000.0, -1000.0], [7000.0, 5000.0]],
                        "crop_visible": true
                    },
                    {
                        "kind": "section",
                        "sync_key": "view/sec_aa",
                        "name": "Section A-A",
                        "line": { "start": [-500.0, 2000.0], "end": [6500.0, 2000.0] },
                        "near": 0.0,
                        "far": 3000.0,
                        "z_range": [-500.0, 4500.0],
                        "scale": 50
                    },
                    {
                        "kind": "detail",
                        "sync_key": "view/detail_door",
                        "name": "Door Detail 1",
                        "parent_view_key": "view/plan_l1",
                        "region": [[1000.0, -800.0], [3000.0, 1200.0]],
                        "scale": 20
                    },
                    {
                        "kind": "drafting",
                        "sync_key": "view/drafting_wall",
                        "name": "Typical Wall",
                        "scale": 10
                    },
                    {
                        "kind": "sheet",
                        "sync_key": "sheet/a101",
                        "number": "A-101",
                        "name": "Plans and Sections",
                        "size": "A0",
                        "width_mm": 1188.0,
                        "height_mm": 840.0
                    }
                ],
                "items": [
                    {
                        "kind": "viewport",
                        "sync_key": "vp/plan_l1",
                        "sheet_key": "sheet/a101",
                        "view_key": "view/plan_l1",
                        "center_mm": [280.0, 560.0],
                        "scale": 50
                    },
                    {
                        "kind": "viewport",
                        "sync_key": "vp/sec_aa",
                        "sheet_key": "sheet/a101",
                        "view_key": "view/sec_aa",
                        "center_mm": [760.0, 560.0],
                        "scale": 50
                    },
                    {
                        "kind": "viewport",
                        "sync_key": "vp/detail_door",
                        "sheet_key": "sheet/a101",
                        "view_key": "view/detail_door",
                        "center_mm": [280.0, 240.0],
                        "scale": 20
                    },
                    {
                        "kind": "viewport",
                        "sync_key": "vp/drafting_wall",
                        "sheet_key": "sheet/a101",
                        "view_key": "view/drafting_wall",
                        "center_mm": [760.0, 240.0],
                        "scale": 10
                    },
                    {
                        "kind": "detail_line",
                        "sync_key": "dl/wall_box",
                        "view_key": "view/drafting_wall",
                        "style": "Thin Lines",
                        "curves": [
                            { "type": "line", "start": [0.0, 0.0], "end": [400.0, 0.0] },
                            { "type": "line", "start": [400.0, 0.0], "end": [400.0, 600.0] },
                            { "type": "line", "start": [400.0, 600.0], "end": [0.0, 600.0] },
                            { "type": "line", "start": [0.0, 600.0], "end": [0.0, 0.0] }
                        ]
                    },
                    {
                        "kind": "text_note",
                        "sync_key": "note/living",
                        "view_key": "view/plan_l1",
                        "at": [1000.0, 3400.0],
                        "text": "Living Zone",
                        "type_name": "Note 2.5mm"
                    },
                    {
                        "kind": "tag",
                        "sync_key": "tag/room_101",
                        "view_key": "view/plan_l1",
                        "target_key": "room/101",
                        "at": [2000.0, 1800.0],
                        "measured_text": "Living 101"
                    },
                    {
                        "kind": "spot",
                        "sync_key": "spot/el_01",
                        "view_key": "view/plan_l1",
                        "spot_kind": "elevation",
                        "at": [4000.0, 1200.0],
                        "end": [4400.0, 1400.0],
                        "measured": { "value_string": "+0.000" }
                    },
                    {
                        "kind": "filled_region",
                        "sync_key": "region/hatch_1",
                        "view_key": "view/plan_l1",
                        "type_name": "Hatch Zone",
                        "loops": [[
                            { "type": "line", "start": [4000.0, 2500.0], "end": [5000.0, 2500.0] },
                            { "type": "line", "start": [5000.0, 2500.0], "end": [5000.0, 3500.0] },
                            { "type": "line", "start": [5000.0, 3500.0], "end": [4000.0, 3500.0] },
                            { "type": "line", "start": [4000.0, 3500.0], "end": [4000.0, 2500.0] }
                        ]]
                    }
                ]
            }
        })
    }

    #[test]
    fn clean_v04_sheet_and_plan_produce_zero_drawing_findings() {
        let mut doc = base_v04_clean_doc();
        let rep = audit_scene(&mut doc, None, "standard").expect("audit_scene should succeed");
        let drawing_defs: Vec<&Value> = rep["defects"]
            .as_array()
            .expect("defects array")
            .iter()
            .filter(|d| {
                d["code"]
                    .as_str()
                    .is_some_and(|c| c.starts_with("DRAWING_"))
            })
            .collect();
        assert!(
            drawing_defs.is_empty(),
            "clean v0.4 sheet & plan should yield 0 drawing findings, got {:?}",
            drawing_defs
        );
        assert_eq!(rep["ok"], true);
    }

    #[test]
    fn negative_uncropped_plan_placed_on_a0_sheet_fails() {
        let mut doc = base_v04_clean_doc();
        doc["drawings"]["views"][0]["crop"] = Value::Null;
        let rep = audit_scene(&mut doc, None, "standard").expect("audit_scene should succeed");
        assert_eq!(rep["ok"], false);
        let hit = rep["defects"]
            .as_array()
            .expect("defects array")
            .iter()
            .find(|d| d["code"] == "DRAWING_VIEWPORT_UNCROPPED")
            .expect("expected DRAWING_VIEWPORT_UNCROPPED");
        assert_eq!(hit["status"], "fail");
        assert_eq!(hit["sync_key"], "vp/plan_l1");
        assert_eq!(hit["metrics"]["view_key"], "view/plan_l1");
    }

    #[test]
    fn negative_overlapping_viewports_emit_overlap_and_occluded() {
        let mut doc = base_v04_clean_doc();
        // Move vp/sec_aa (140x100 mm) right on top of vp/plan_l1 (160x120 mm at [280, 560]).
        doc["drawings"]["items"][1]["center_mm"] = json!([320.0, 560.0]);
        let rep = audit_scene(&mut doc, None, "standard").expect("audit_scene should succeed");
        assert_eq!(rep["ok"], false);
        let defs = rep["defects"].as_array().expect("defects array");

        let ov = defs
            .iter()
            .find(|d| d["code"] == "DRAWING_VIEWPORT_OVERLAP")
            .expect("expected DRAWING_VIEWPORT_OVERLAP");
        assert_eq!(ov["status"], "fail");
        assert_eq!(ov["metrics"]["sync_key_a"], "vp/plan_l1");
        assert_eq!(ov["metrics"]["sync_key_b"], "vp/sec_aa");
        assert!(ov["metrics"]["overlap_mm2"].as_f64().unwrap_or(0.0) > 1000.0);

        let occ = defs
            .iter()
            .find(|d| d["code"] == "DRAWING_VIEWPORT_OCCLUDED")
            .expect("expected DRAWING_VIEWPORT_OCCLUDED");
        assert_eq!(occ["status"], "fail");
        assert_eq!(occ["sync_key"], "vp/plan_l1");
        assert_eq!(occ["metrics"]["occluded_by_sync_key"], "vp/sec_aa");
        assert!(occ["metrics"]["occluded_pct"].as_f64().unwrap_or(0.0) > 1.0);
    }

    #[test]
    fn negative_viewport_extending_outside_sheet_bounds_fails() {
        let mut doc = base_v04_clean_doc();
        // vp/plan_l1 is 160x120 mm; centering at [40, 560] puts x_min = -40 mm (< 0).
        doc["drawings"]["items"][0]["center_mm"] = json!([40.0, 560.0]);
        let rep = audit_scene(&mut doc, None, "standard").expect("audit_scene should succeed");
        assert_eq!(rep["ok"], false);
        let hit = rep["defects"]
            .as_array()
            .expect("defects array")
            .iter()
            .find(|d| d["code"] == "DRAWING_VIEWPORT_OUT_OF_SHEET")
            .expect("expected DRAWING_VIEWPORT_OUT_OF_SHEET");
        assert_eq!(hit["sync_key"], "vp/plan_l1");
        assert!((hit["metrics"]["overflow_mm"]["left"].as_f64().unwrap_or(0.0) - 40.0).abs() < 0.5);
    }

    #[test]
    fn negative_missing_scale_on_placed_viewport_fails() {
        let mut doc = base_v04_clean_doc();
        doc["drawings"]["views"][1]["scale"] = Value::Null;
        doc["drawings"]["items"][1]["scale"] = Value::Null;
        let rep = audit_scene(&mut doc, None, "standard").expect("audit_scene should succeed");
        assert_eq!(rep["ok"], false);
        let hit = rep["defects"]
            .as_array()
            .expect("defects array")
            .iter()
            .find(|d| d["code"] == "DRAWING_VIEWPORT_MISSING_SCALE")
            .expect("expected DRAWING_VIEWPORT_MISSING_SCALE");
        assert_eq!(hit["sync_key"], "vp/sec_aa");
    }

    #[test]
    fn negative_overlapping_text_note_and_tag_emits_annotation_overlap() {
        let mut doc = base_v04_clean_doc();
        // Place note/living directly on top of tag/room_101 at [2000, 1800].
        doc["drawings"]["items"][5]["at"] = json!([1950.0, 1850.0]);
        let rep = audit_scene(&mut doc, None, "standard").expect("audit_scene should succeed");
        let hit = rep["defects"]
            .as_array()
            .expect("defects array")
            .iter()
            .find(|d| d["code"] == "DRAWING_ANNOTATION_OVERLAP")
            .expect("expected DRAWING_ANNOTATION_OVERLAP");
        assert_eq!(hit["status"], "warn");
        assert!(hit["metrics"]["overlap_paper_mm2"].as_f64().unwrap_or(0.0) > 0.5);
    }

    #[test]
    fn negative_empty_hatch_and_long_sheet_title_emit_warnings() {
        let mut doc = base_v04_clean_doc();
        doc["annotation_types"][2]["foreground"] = Value::Null;
        doc["drawings"]["views"][4]["name"] =
            json!("Plan, Section, Elevation and Detail Coordination Sheet");
        let rep = audit_scene(&mut doc, None, "standard").expect("audit_scene should succeed");
        let defs = rep["defects"].as_array().expect("defects array");

        let hatch = defs
            .iter()
            .find(|d| d["code"] == "DRAWING_EMPTY_HATCH_PATTERN")
            .expect("expected DRAWING_EMPTY_HATCH_PATTERN");
        assert_eq!(hatch["status"], "warn");
        assert_eq!(hatch["sync_key"], "region/hatch_1");

        let title = defs
            .iter()
            .find(|d| d["code"] == "DRAWING_SHEET_TITLE_LONG")
            .expect("expected DRAWING_SHEET_TITLE_LONG");
        assert_eq!(title["status"], "warn");
        assert_eq!(title["sync_key"], "sheet/a101");

        // Background-only filled_region type must NOT emit DRAWING_EMPTY_HATCH_PATTERN.
        doc["annotation_types"][2]["background"] = json!("Cross 45");
        let rep_bg = audit_scene(&mut doc, None, "standard").expect("audit_scene should succeed");
        let bg_hatch: Vec<&Value> = rep_bg["defects"]
            .as_array()
            .expect("defects array")
            .iter()
            .filter(|d| d["code"] == "DRAWING_EMPTY_HATCH_PATTERN")
            .collect();
        assert!(
            bg_hatch.is_empty(),
            "background-only filled_region must not emit DRAWING_EMPTY_HATCH_PATTERN: {:?}",
            bg_hatch
        );
    }

    #[test]
    fn sheet_annotation_overlap_detected_under_meter_units() {
        // Under units="m", sheet-owned annotations remain in paper mm (IR v0.4 contract),
        // so two text_notes 2 mm apart on a sheet must still trigger DRAWING_ANNOTATION_OVERLAP.
        let mut doc = json!({
            "schema_version": "0.4",
            "units": "m",
            "annotation_types": [
                {
                    "kind": "text",
                    "name": "Note 3mm",
                    "font": "Arial",
                    "size_mm": 3.0,
                    "width_factor": 1.0
                }
            ],
            "elements": [],
            "drawings": {
                "complete": true,
                "views": [
                    {
                        "kind": "sheet",
                        "sync_key": "sheet/a101",
                        "number": "A-101",
                        "name": "General Notes",
                        "width_mm": 841.0,
                        "height_mm": 594.0
                    }
                ],
                "items": [
                    {
                        "kind": "text_note",
                        "sync_key": "note/sheet_a",
                        "view_key": "sheet/a101",
                        "at": [100.0, 500.0],
                        "text": "GENERAL NOTES",
                        "type_name": "Note 3mm"
                    },
                    {
                        "kind": "text_note",
                        "sync_key": "note/sheet_b",
                        "view_key": "sheet/a101",
                        "at": [102.0, 499.0],
                        "text": "COLLIDING NOTE",
                        "type_name": "Note 3mm"
                    }
                ]
            }
        });
        let rep = audit_scene(&mut doc, None, "standard").expect("audit_scene should succeed");
        let hit = rep["defects"]
            .as_array()
            .expect("defects array")
            .iter()
            .find(|d| d["code"] == "DRAWING_ANNOTATION_OVERLAP")
            .expect("expected DRAWING_ANNOTATION_OVERLAP for colliding sheet notes under units='m'");
        assert_eq!(hit["status"], "warn");
        assert_eq!(hit["metrics"]["view_key"], "sheet/a101");
        assert_eq!(hit["metrics"]["sync_key_a"], "note/sheet_a");
        assert_eq!(hit["metrics"]["sync_key_b"], "note/sheet_b");
        assert!(hit["metrics"]["overlap_paper_mm2"].as_f64().unwrap_or(0.0) > 0.5);
    }
}
