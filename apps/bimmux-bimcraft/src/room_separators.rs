//! BIMCraft `.bimc` <-> Scene/BIM IR v0.3 `room_separator` helpers (ARC-213).
//!
//! BIMCraft stores room separation lines as `Element::RoomSeparator` (`"category": "roomseparator"`)
//! with `#[serde(deny_unknown_fields)]` and fields `{ guid, category, level, start, end }`.
//! Because `RoomSeparator` has no `params` map, round-trip identity is preserved via
//! `extensions.bimcraft_guid` and deterministic GUID fallback in `resolve_or_alloc_bimc_slot`.

use crate::bimcraft::deterministic_guid;
use crate::guids::GuidIndex;
use crate::json_mut::object_mut;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::f64::consts::TAU;

const MIN_SEG_LEN_MM: f64 = 1e-4;
const ARC_CHORD_STEP_DEG: f64 = 15.0;
const MAX_ARC_CHORDS: usize = 64;

/// Result of writing one IR `room_separator` element into a BIMCraft project.
pub(crate) struct RoomSeparatorWriteResult {
    pub primary_id: String,
    pub written: usize,
    pub updated: usize,
}

fn read_point2_mm(val: Option<&Value>, unit_scale: f64) -> Option<[f64; 2]> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some([x * unit_scale, y * unit_scale])
}

/// Read one BIMCraft `"roomseparator"` element into a first-class IR v0.3 `kind: "room_separator"` element.
#[allow(clippy::too_many_arguments)]
pub(crate) fn read_bimc_room_separator(
    id_str: &str,
    guid: &str,
    slug: &str,
    el: &Value,
    rt_sync_key: Option<String>,
    rt_unique_id: Option<&str>,
    lvl_name: &str,
    lvl_elev: f64,
    origin_shift: [f64; 3],
) -> Option<Value> {
    let start = read_point2_mm(el.get("start"), 1.0)?;
    let end = read_point2_mm(el.get("end"), 1.0)?;
    if (end[0] - start[0]).hypot(end[1] - start[1]) < MIN_SEG_LEN_MM {
        return None;
    }

    let z = lvl_elev - origin_shift[2];
    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/room_separator/{}", slug));
    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sk));
    obj.insert("kind".to_string(), json!("room_separator"));
    obj.insert("level".to_string(), json!(lvl_name));
    obj.insert(
        "curve".to_string(),
        json!({
            "type": "line",
            "start": [start[0] - origin_shift[0], start[1] - origin_shift[1], z],
            "end": [end[0] - origin_shift[0], end[1] - origin_shift[1], z]
        }),
    );
    if let Some(uid) = rt_unique_id.filter(|s| !s.is_empty()) {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert(
        "extensions".to_string(),
        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
    );
    Some(Value::Object(obj))
}

/// Tessellate a 2D circular arc passing through `(start, mid, end)` into straight chords.
/// Falls back to a single segment `(start, end)` when the three points are collinear or degenerate.
fn tessellate_arc_xy(start: [f64; 2], mid: [f64; 2], end: [f64; 2]) -> Vec<([f64; 2], [f64; 2])> {
    let ax = start[0];
    let ay = start[1];
    let bx = mid[0];
    let by = mid[1];
    let cx = end[0];
    let cy = end[1];

    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if !d.is_finite() || d.abs() < 1e-6 {
        return if (cx - ax).hypot(cy - ay) >= MIN_SEG_LEN_MM {
            vec![(start, end)]
        } else {
            Vec::new()
        };
    }

    let a2 = ax * ax + ay * ay;
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
    let uy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
    let r = (ax - ux).hypot(ay - uy);
    if !r.is_finite() || r < MIN_SEG_LEN_MM {
        return if (cx - ax).hypot(cy - ay) >= MIN_SEG_LEN_MM {
            vec![(start, end)]
        } else {
            Vec::new()
        };
    }

    let a_start = (ay - uy).atan2(ax - ux);
    let a_mid = (by - uy).atan2(bx - ux);
    let a_end = (cy - uy).atan2(cx - ux);

    let norm_ccw = |delta: f64| -> f64 { delta.rem_euclid(TAU) };
    let ccw_mid = norm_ccw(a_mid - a_start);
    let ccw_end = norm_ccw(a_end - a_start);
    let sweep = if ccw_mid <= ccw_end {
        ccw_end
    } else {
        ccw_end - TAU
    };

    let sweep_deg = sweep.abs().to_degrees();
    let steps = ((sweep_deg / ARC_CHORD_STEP_DEG).ceil() as usize).clamp(2, MAX_ARC_CHORDS);
    let mut segs = Vec::with_capacity(steps);
    let mut prev = start;
    for i in 1..=steps {
        let cur = if i == steps {
            end
        } else {
            let ang = a_start + sweep * (i as f64) / (steps as f64);
            let (sin_a, cos_a) = ang.sin_cos();
            [ux + r * cos_a, uy + r * sin_a]
        };
        if (cur[0] - prev[0]).hypot(cur[1] - prev[1]) >= MIN_SEG_LEN_MM {
            segs.push((prev, cur));
            prev = cur;
        }
    }
    segs
}

/// Extract one or more 2D mm segments from an IR `room_separator` element's `curve`.
pub(crate) fn extract_room_separator_segments(
    el: &Value,
    unit_scale: f64,
) -> Vec<([f64; 2], [f64; 2])> {
    let Some(curve) = el.get("curve").and_then(Value::as_object) else {
        return Vec::new();
    };
    let ctype = curve
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("line")
        .trim()
        .to_ascii_lowercase();
    match ctype.as_str() {
        "line" => {
            let (Some(s), Some(e)) = (
                read_point2_mm(curve.get("start"), unit_scale),
                read_point2_mm(curve.get("end"), unit_scale),
            ) else {
                return Vec::new();
            };
            if (e[0] - s[0]).hypot(e[1] - s[1]) >= MIN_SEG_LEN_MM {
                vec![(s, e)]
            } else {
                Vec::new()
            }
        }
        "arc" => {
            let (Some(s), Some(m), Some(e)) = (
                read_point2_mm(curve.get("start"), unit_scale),
                read_point2_mm(curve.get("mid"), unit_scale),
                read_point2_mm(curve.get("end"), unit_scale),
            ) else {
                return Vec::new();
            };
            tessellate_arc_xy(s, m, e)
        }
        _ => Vec::new(),
    }
}

/// Write an IR `kind: "room_separator"` element into a BIMCraft project's `"elements"` map.
/// Uses `resolve_slot` so `--base` updates existing `"roomseparator"` records in place with preserved GUIDs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_ir_room_separator_to_bimc<F>(
    el: &Value,
    sync_key: &str,
    lvl_guid: &str,
    unit_scale: f64,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    by_sk: &HashMap<String, String>,
    by_guid: &GuidIndex,
    resolve_slot: F,
) -> Option<RoomSeparatorWriteResult>
where
    F: Fn(
        &mut Map<String, Value>,
        &mut u64,
        &str,
        &Value,
        &HashMap<String, String>,
        &GuidIndex,
        &str,
    ) -> (String, String, bool),
{
    let segs = extract_room_separator_segments(el, unit_scale);
    if segs.is_empty() {
        return None;
    }

    let mut primary_id = String::new();
    let mut written = 0usize;
    let mut updated = 0usize;
    let mut written_guids: HashSet<String> = HashSet::new();

    for (idx, (start, end)) in segs.into_iter().enumerate() {
        let seg_sk = if idx == 0 {
            sync_key.to_string()
        } else {
            format!("{}/seg/{}", sync_key, idx)
        };
        let empty_ir = Value::Null;
        let ir_ref = if idx == 0 { el } else { &empty_ir };
        let (id_str, guid, is_upd) = resolve_slot(
            project,
            next_id,
            &seg_sk,
            ir_ref,
            by_sk,
            by_guid,
            "roomseparator",
        );

        // BIMCraft RoomSeparator has #[serde(deny_unknown_fields)] and no `params` field.
        let mut rec = Map::new();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!("roomseparator"));
        rec.insert("level".to_string(), json!(lvl_guid));
        rec.insert("start".to_string(), json!([start[0], start[1]]));
        rec.insert("end".to_string(), json!([end[0], end[1]]));

        if idx == 0 {
            primary_id = id_str.clone();
        }
        written_guids.insert(guid);
        object_mut(project, "elements").insert(id_str, Value::Object(rec));
        written += 1;
        if is_upd {
            updated += 1;
        }
    }

    // Prune orphaned tail chords left over when an arc room_separator shrinks or becomes a line on --base update.
    if !sync_key.is_empty() && written < MAX_ARC_CHORDS {
        let stale_tail_guids: HashSet<String> = (written..MAX_ARC_CHORDS)
            .map(|tail_idx| {
                deterministic_guid("roomseparator", &format!("{}/seg/{}", sync_key, tail_idx))
            })
            .filter(|g| !written_guids.contains(g))
            .collect();
        if let Some(elems) = project.get_mut("elements").and_then(Value::as_object_mut) {
            elems.retain(|_, v| {
                let is_stale_tail = v.get("category").and_then(Value::as_str)
                    == Some("roomseparator")
                    && v.get("guid")
                        .and_then(Value::as_str)
                        .is_some_and(|g| stale_tail_guids.contains(g));
                !is_stale_tail
            });
        }
    }

    Some(RoomSeparatorWriteResult {
        primary_id,
        written,
        updated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tessellates_semicircle_arc_into_chords() {
        let segs = tessellate_arc_xy([0.0, 0.0], [1000.0, 1000.0], [2000.0, 0.0]);
        assert_eq!(segs.len(), 12);
        assert_eq!(segs[0].0, [0.0, 0.0]);
        assert_eq!(segs[segs.len() - 1].1, [2000.0, 0.0]);
        for (a, b) in &segs {
            let r_a = (a[0] - 1000.0).hypot(a[1]);
            let r_b = (b[0] - 1000.0).hypot(b[1]);
            assert!((r_a - 1000.0).abs() < 1e-4);
            assert!((r_b - 1000.0).abs() < 1e-4);
        }
    }

    #[test]
    fn skips_degenerate_zero_length_room_separator() {
        let el = json!({
            "guid": "rs-deg",
            "category": "roomseparator",
            "level": "lvl-1",
            "start": [100.0, 100.0],
            "end": [100.0, 100.0]
        });
        assert!(
            read_bimc_room_separator("10", "rs-deg", "rs_deg", &el, None, None, "Level 1", 0.0, [0.0; 3])
                .is_none()
        );
    }
}
