//! BIMCraft `.bimc` <-> Scene/BIM IR v0.3 railing type, stair layout, host-line, and write helpers (ARC-185).

use bimmux_geom::railings::{
    follow_stair_ground, offset_polyline_2d_z, HostStairGround, PanelSpec, PartShape, Placing,
    PostKind, PostSpec, RailSpec, RailingTransition, RailingTypeSpec, StairPadGround,
    StairRunGround, DEFAULT_RAILING_EDGE_INSET_MM,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Parsed BIMCraft project railing types (`types.railing`), indexed by type name and type GUID.
#[derive(Clone, Debug, Default)]
pub struct BimcraftRailingTypes {
    by_name: BTreeMap<String, RailingTypeSpec>,
    guid_to_type_name: HashMap<String, String>,
    pub invalid_types: BTreeSet<String>,
}

impl BimcraftRailingTypes {
    /// Read `root["types"]["railing"]`, resolve material GUIDs to names, and emit IR v0.3
    /// `system_types` entries for every referenced railing type.
    pub fn read(
        root: &Map<String, Value>,
        guid_to_name: &HashMap<String, String>,
        used_raw_refs: &BTreeSet<String>,
        system_types_out: &mut Vec<Value>,
    ) -> Self {
        let mut by_name: BTreeMap<String, RailingTypeSpec> = BTreeMap::new();
        let mut guid_to_type_name: HashMap<String, String> = HashMap::new();
        let mut invalid_types: BTreeSet<String> = BTreeSet::new();

        if let Some(lib) = root.get("library").and_then(Value::as_object) {
            for entry in lib.values() {
                if entry.get("kind").and_then(Value::as_str) == Some("type:railing") {
                    if let (Some(g), Some(n)) = (
                        entry.get("guid").and_then(Value::as_str),
                        entry.get("name").and_then(Value::as_str),
                    ) {
                        guid_to_type_name.insert(g.to_string(), n.to_string());
                    }
                }
            }
        }

        if let Some(railing_types) = root
            .get("types")
            .and_then(|t| t.get("railing"))
            .and_then(Value::as_object)
        {
            for (t_name, t_val) in railing_types {
                if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
                    guid_to_type_name.insert(g.to_string(), t_name.clone());
                }
                match parse_bimc_railing_type(t_val, guid_to_name) {
                    Some(spec) => {
                        by_name.insert(t_name.clone(), spec);
                    }
                    None => {
                        invalid_types.insert(t_name.clone());
                    }
                }
            }
        }

        let mut used_names: BTreeSet<String> = BTreeSet::new();
        for raw in used_raw_refs {
            if let Some(n) = guid_to_type_name
                .get(raw)
                .or_else(|| guid_to_name.get(raw))
            {
                used_names.insert(n.clone());
            } else if by_name.contains_key(raw) {
                used_names.insert(raw.clone());
            }
        }

        for name in used_names {
            if let Some(spec) = by_name.get(&name) {
                system_types_out.push(json!({
                    "kind": "railing",
                    "name": name,
                    "height_mm": spec.effective_height_mm(),
                    "thickness_mm": spec.representative_thickness_mm(),
                    "railing": spec.to_ir_value(),
                }));
            }
        }

        Self {
            by_name,
            guid_to_type_name,
            invalid_types,
        }
    }

    pub fn resolve<'a>(
        &'a self,
        raw_ref: &str,
        guid_to_name: &HashMap<String, String>,
    ) -> Option<(String, &'a RailingTypeSpec)> {
        let name = self
            .guid_to_type_name
            .get(raw_ref)
            .or_else(|| guid_to_name.get(raw_ref))
            .map(String::as_str)
            .unwrap_or(raw_ref);
        self.by_name.get(name).map(|s| (name.to_string(), s))
    }

    pub fn resolve_name(&self, raw_ref: &str, guid_to_name: &HashMap<String, String>) -> String {
        self.guid_to_type_name
            .get(raw_ref)
            .or_else(|| guid_to_name.get(raw_ref))
            .cloned()
            .unwrap_or_else(|| raw_ref.to_string())
    }
}

fn resolve_mat_name(raw: Option<&str>, guid_to_name: &HashMap<String, String>) -> String {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };
    guid_to_name
        .get(s)
        .cloned()
        .unwrap_or_else(|| s.to_string())
}

fn parse_bimc_railing_type(
    t_val: &Value,
    guid_to_name: &HashMap<String, String>,
) -> Option<RailingTypeSpec> {
    let mut spec = RailingTypeSpec::from_ir_value(t_val)?;
    // BIMCraft uses 50 mm edge inset (`RAILING_INSET`) on stairs/ramps.
    spec.edge_inset_mm = DEFAULT_RAILING_EDGE_INSET_MM;
    for r in &mut spec.rails {
        r.material = resolve_mat_name(Some(&r.material), guid_to_name);
    }
    for p in &mut spec.posts {
        p.material = resolve_mat_name(Some(&p.material), guid_to_name);
    }
    if let Some(ref mut pn) = spec.panel {
        pn.material = resolve_mat_name(Some(&pn.material), guid_to_name);
    }
    if spec.effective_height_mm() <= 0.0 {
        return None;
    }
    Some(spec)
}

/// Convert BIMCraft `Railing.parts` (`RailingPartEdit[]`) into IR `part_edits[]`.
pub fn convert_bimc_railing_part_edits(
    el: &Value,
    guid_to_name: &HashMap<String, String>,
) -> Vec<Value> {
    let Some(parts) = el.get("parts").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for pe in parts {
        let Some(at) = pe.get("at").and_then(Value::as_object) else {
            continue;
        };
        let Some(kind) = at.get("kind").and_then(Value::as_str) else {
            continue;
        };
        let mut obj = Map::new();
        obj.insert("kind".to_string(), json!(kind.to_ascii_lowercase()));
        if let Some(name) = at.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            obj.insert("name".to_string(), json!(name));
        }
        if let Some(idx) = at.get("index").and_then(Value::as_u64) {
            obj.insert("index".to_string(), json!(idx));
        }
        if pe.get("excluded").and_then(Value::as_bool).unwrap_or(false) {
            obj.insert("excluded".to_string(), json!(true));
        }
        if let Some(h) = pe
            .get("height")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
        {
            obj.insert("height_mm".to_string(), json!(h));
        }
        if let Some(es) = pe
            .get("extend_start")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && v.abs() > 1e-6)
        {
            obj.insert("extend_start_mm".to_string(), json!(es));
        }
        if let Some(ee) = pe
            .get("extend_end")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && v.abs() > 1e-6)
        {
            obj.insert("extend_end_mm".to_string(), json!(ee));
        }
        if let Some(mat) = pe.get("material").and_then(Value::as_str) {
            let resolved = resolve_mat_name(Some(mat), guid_to_name);
            obj.insert("material".to_string(), json!(resolved));
        }
        out.push(Value::Object(obj));
    }
    out
}

/// Extracted BIMCraft stair layout (straight single-run or multi-run with BIMCraft landings).
#[derive(Clone, Debug)]
pub struct ExtractedStairLayout {
    pub flights: Vec<([f64; 3], [f64; 3], f64)>,
    pub run_risers: Vec<u32>,
    pub landings: Vec<(Vec<[f64; 2]>, f64)>,
    pub walk: Vec<([f64; 2], f64)>,
    pub width: f64,
    pub ground: HostStairGround,
    pub is_bimc_landings: bool,
    pub unsupported_reason: Option<String>,
}

/// Compute BIMCraft's stair layout (`stairs::unmoved` + `stairs::chain`) for straight stairs
/// and stairs with turning/straight landings, producing exact runs, landing outlines, walk line,
/// and `HostStairGround`.
#[allow(clippy::too_many_arguments)]
pub fn extract_bimc_stair_layout(
    el: &Value,
    z_base: f64,
    height: f64,
    width: f64,
    riser_count: u64,
    tread_depth: f64,
    existing_flights: &[([f64; 3], [f64; 3], f64)],
) -> ExtractedStairLayout {
    let mut unsupported_reason: Option<String> = None;
    if el.get("spiral").is_some_and(|v| !v.is_null()) {
        unsupported_reason = Some("spiral stair host".to_string());
    } else if el
        .get("sketch")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        unsupported_reason = Some("sketched stair host".to_string());
    } else if el
        .get("path")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        unsupported_reason = Some("path-driven stair host".to_string());
    }

    let raw_landings = el.get("landings").and_then(Value::as_array);
    let has_bimc_landings = raw_landings.is_some_and(|arr| {
        !arr.is_empty() && arr.iter().any(|l| l.get("at").is_some() && l.get("boundary").is_none())
    });

    if has_bimc_landings && el.get("runs").and_then(Value::as_array).is_none_or(Vec::is_empty) {
        if let Some(start_raw) = parse_p2(el.get("start")) {
            let landings = raw_landings.unwrap();
            if landings
                .iter()
                .any(|l| l.get("winders").and_then(Value::as_u64).unwrap_or(0) > 0)
            {
                unsupported_reason = Some("stair host with winder treads".to_string());
            }
            let ang_deg = el
                .get("angle_deg")
                .or_else(|| el.get("angle"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let foot = stair_foot(el, start_raw, ang_deg, width);
            let n = riser_count.max(1) as u32;
            let each = height / f64::from(n);

            let mut spans: Vec<(u32, u32)> = Vec::new();
            let mut from = 0u32;
            for l in landings {
                let to = l
                    .get("at")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .clamp(0.0, f64::from(n)) as u32;
                let balance = l.get("balance").and_then(Value::as_u64).unwrap_or(0) as u32;
                let winders = l.get("winders").and_then(Value::as_u64).unwrap_or(0) as u32;
                let wound = winders.saturating_sub(1);
                spans.push((from, to.saturating_sub(balance).max(from)));
                from = to.saturating_add(wound).saturating_add(balance).min(n);
            }
            spans.push((from, n));

            let mut at = foot;
            let mut u = heading2(ang_deg);
            let mut cur_w = width;
            let mut flights = Vec::new();
            let mut run_risers = Vec::new();
            let mut landing_pads: Vec<(Vec<[f64; 2]>, f64)> = Vec::new();
            let mut walk: Vec<([f64; 2], f64)> = Vec::new();
            let mut runs_ground: Vec<StairRunGround> = Vec::new();
            let mut pads_ground: Vec<StairPadGround> = Vec::new();

            for (i, (a, b)) in spans.into_iter().enumerate() {
                let r_cnt = b.saturating_sub(a);
                let len = f64::from(r_cnt.saturating_sub(1)) * tread_depth;
                let z0 = z_base + f64::from(a) * each;
                let z1 = z_base + f64::from(b.max(a)) * each;
                let end = [at[0] + u[0] * len, at[1] + u[1] * len];

                walk.push((at, z0));
                walk.push((end, z1));
                flights.push(([at[0], at[1], z0], [end[0], end[1], z1], cur_w));
                run_risers.push(r_cnt);
                runs_ground.push(StairRunGround {
                    start: at,
                    u,
                    length: len,
                    z: (z0, z1),
                    risers: r_cnt,
                    width: cur_w,
                });

                let Some(l) = landings.get(i) else { break };
                let turn = l.get("turn").and_then(Value::as_f64).unwrap_or(0.0);
                let deep = l.get("length").and_then(Value::as_f64).unwrap_or(0.0);
                let next_w = l.get("width").and_then(Value::as_f64).unwrap_or(0.0);
                let w2 = if next_w > 0.0 { next_w } else { cur_w };
                let d = if (turn.abs() - 90.0).abs() < 1e-6 {
                    if deep > 0.0 { deep.max(w2) } else { w2 }
                } else if deep > 0.0 {
                    deep
                } else {
                    cur_w
                };
                let nvec = [-u[1], u[0]];
                let sgn = if turn > 0.0 { 1.0 } else { -1.0 };
                let side = [nvec[0] * sgn, nvec[1] * sgn];

                let (ring, via, next, dir) = if turn.abs() < 1e-6 {
                    let h = cur_w.max(w2) / 2.0;
                    (
                        vec![
                            sub2(end, mul2(nvec, h)),
                            add2(sub2(end, mul2(nvec, h)), mul2(u, d)),
                            add2(add2(end, mul2(nvec, h)), mul2(u, d)),
                            add2(end, mul2(nvec, h)),
                        ],
                        vec![],
                        add2(end, mul2(u, d)),
                        u,
                    )
                } else if (turn.abs() - 90.0).abs() < 1e-6 {
                    let hw = cur_w / 2.0;
                    let ring = vec![
                        sub2(end, mul2(nvec, hw)),
                        add2(sub2(end, mul2(nvec, hw)), mul2(u, d)),
                        add2(add2(end, mul2(nvec, hw)), mul2(u, d)),
                        add2(end, mul2(nvec, hw)),
                    ];
                    let corner_mid = add2(end, mul2(u, d - w2 / 2.0));
                    (ring, vec![corner_mid], add2(corner_mid, mul2(side, hw)), side)
                } else if (turn.abs() - 180.0).abs() < 1e-6 {
                    let hw = cur_w / 2.0;
                    let far = hw + w2;
                    let ring = vec![
                        sub2(end, mul2(side, hw)),
                        add2(sub2(end, mul2(side, hw)), mul2(u, d)),
                        add2(add2(end, mul2(side, far)), mul2(u, d)),
                        add2(end, mul2(side, far)),
                    ];
                    let beside = (cur_w + w2) / 2.0;
                    let v1 = add2(end, mul2(u, d / 2.0));
                    let v2 = add2(v1, mul2(side, beside));
                    (ring, vec![v1, v2], add2(end, mul2(side, beside)), [-u[0], -u[1]])
                } else {
                    let (sn, cs) = turn.abs().to_radians().sin_cos();
                    let p = add2(end, mul2(side, cur_w / 2.0));
                    let reach = (turn.abs().to_radians() / 2.0).tan();
                    let dir = add2(mul2(u, cs), mul2(side, sn));
                    let out2 = sub2(mul2(u, sn), mul2(side, cs));
                    let ring = vec![
                        p,
                        sub2(p, mul2(side, cur_w)),
                        add2(sub2(p, mul2(side, cur_w)), mul2(u, cur_w * reach)),
                        add2(p, mul2(out2, cur_w)),
                    ];
                    let via_pt = add2(p, mul2(sub2(mul2(u, reach), side), cur_w / 2.0));
                    (ring, vec![via_pt], add2(p, mul2(out2, cur_w / 2.0)), dir)
                };
                let ccw_ring = ensure_ccw(ring);
                landing_pads.push((ccw_ring.clone(), z1));
                pads_ground.push(StairPadGround {
                    ring: ccw_ring,
                    z: z1,
                    tread: false,
                });
                for vp in via {
                    walk.push((vp, z1));
                }
                at = next;
                u = dir;
                cur_w = w2;
            }

            return ExtractedStairLayout {
                flights,
                run_risers,
                landings: landing_pads,
                walk,
                width,
                ground: HostStairGround {
                    runs: runs_ground,
                    pads: pads_ground,
                    rise: each,
                },
                is_bimc_landings: true,
                unsupported_reason,
            };
        }
    }

    // Standard single-run or explicit-runs stair (respecting BIMCraft `line` and `offset`).
    let mut flights = existing_flights.to_vec();
    if flights.len() == 1 && el.get("runs").and_then(Value::as_array).is_none_or(Vec::is_empty) {
        if let Some(start_raw) = parse_p2(el.get("start")) {
            let ang_deg = el
                .get("angle_deg")
                .or_else(|| el.get("angle"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let foot = stair_foot(el, start_raw, ang_deg, width);
            let dx = foot[0] - start_raw[0];
            let dy = foot[1] - start_raw[1];
            if dx.hypot(dy) > 1e-6 {
                flights[0].0[0] += dx;
                flights[0].0[1] += dy;
                flights[0].1[0] += dx;
                flights[0].1[1] += dy;
            }
        }
    }

    let n = riser_count.max(1) as u32;
    let each = height / f64::from(n);
    let mut walk: Vec<([f64; 2], f64)> = Vec::new();
    let mut runs_ground: Vec<StairRunGround> = Vec::new();
    let mut run_risers: Vec<u32> = Vec::new();
    let raw_runs = el.get("runs").and_then(Value::as_array);
    for (ri, &(p0, p1, fw)) in flights.iter().enumerate() {
        let dx = p1[0] - p0[0];
        let dy = p1[1] - p0[1];
        let len = dx.hypot(dy);
        let rc = raw_runs
            .and_then(|arr| arr.get(ri))
            .and_then(|r| r.get("riser_count").and_then(Value::as_u64))
            .map(|v| v as u32)
            .unwrap_or_else(|| {
                if flights.len() == 1 {
                    n
                } else {
                    ((p1[2] - p0[2]).abs() / each.max(1.0)).round().max(1.0) as u32
                }
            });
        run_risers.push(rc);
        walk.push(([p0[0], p0[1]], p0[2]));
        walk.push(([p1[0], p1[1]], p1[2]));
        if len > 1e-6 {
            runs_ground.push(StairRunGround {
                start: [p0[0], p0[1]],
                u: [dx / len, dy / len],
                length: len,
                z: (p0[2], p1[2]),
                risers: rc,
                width: fw,
            });
        }
    }

    ExtractedStairLayout {
        flights,
        run_risers,
        landings: Vec::new(),
        walk,
        width,
        ground: HostStairGround {
            runs: runs_ground,
            pads: Vec::new(),
            rise: each,
        },
        is_bimc_landings: false,
        unsupported_reason,
    }
}

/// Derive the exact 3D railing centerline along a stair host (offset `width/2 - 50 mm` from
/// the walk line, then elevated onto the stair's nosing line & landing transitions via
/// `follow_stair_ground`).
pub fn derive_stair_railing_line(
    walk: &[([f64; 2], f64)],
    width: f64,
    ground: &HostStairGround,
    side_is_left: bool,
    fallback_z: f64,
    spec: &RailingTypeSpec,
) -> Vec<[f64; 3]> {
    let inset = spec.edge_inset_mm;
    let d = (width * 0.5 - inset).max(0.0) * if side_is_left { 1.0 } else { -1.0 };
    let moved = offset_polyline_2d_z(walk, d);
    let plan: Vec<[f64; 2]> = moved.iter().map(|(p, _)| *p).collect();
    let followed = follow_stair_ground(ground, &plan, 0.0, fallback_z, spec);
    followed
        .into_iter()
        .map(|(p, z)| [p[0], p[1], z])
        .collect()
}

/// Emit continuous IR line curve segments from a 3D polyline, preserving exact endpoints while
/// keeping every segment >= 1.0 mm in 3D so IR schema/validator curve length checks always pass.
pub fn emit_polyline_curves(pts: &[[f64; 3]], origin_shift: [f64; 3], out: &mut Vec<Value>) {
    if pts.len() < 2 {
        return;
    }
    let shifted = |p: [f64; 3]| -> [f64; 3] {
        [
            p[0] - origin_shift[0],
            p[1] - origin_shift[1],
            p[2] - origin_shift[2],
        ]
    };
    let start_count = out.len();
    let mut prev = shifted(pts[0]);
    for &raw_p in &pts[1..] {
        let p = shifted(raw_p);
        let d = (p[0] - prev[0])
            .hypot(p[1] - prev[1])
            .hypot(p[2] - prev[2]);
        if d >= 1.0 {
            out.push(json!({
                "type": "line",
                "start": prev,
                "end": p
            }));
            prev = p;
        }
    }
    // Preserve exact final vertex if it was < 1 mm past the last emitted segment.
    let final_pt = shifted(*pts.last().unwrap());
    let d_end = (final_pt[0] - prev[0])
        .hypot(final_pt[1] - prev[1])
        .hypot(final_pt[2] - prev[2]);
    if d_end > 1e-6 && out.len() > start_count {
        if let Some(last_obj) = out.last_mut().and_then(Value::as_object_mut) {
            last_obj.insert("end".to_string(), json!(final_pt));
        }
    }
}

/// Write an IR `railing` element and its structured railing type into a BIMCraft project.
/// Touches only the railing record, `types.railing`, and library/material entries needed by it.
#[allow(clippy::too_many_arguments)]
pub fn write_ir_railing_to_bimc<FSlot, FParams, FLib>(
    ir_obj: &Map<String, Value>,
    el: &Value,
    sk: &str,
    revit_uid: Option<&str>,
    lvl_guid: &str,
    unit_scale: f64,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    existing_id_by_sync_key: &HashMap<String, String>,
    existing_id_by_guid: &HashMap<String, String>,
    host_guid_by_sync_key: &HashMap<String, String>,
    resolve_or_alloc_slot: FSlot,
    stamp_roundtrip_params: FParams,
    ensure_library_entry: FLib,
) -> bool
where
    FSlot: Fn(
        &mut Map<String, Value>,
        &mut u64,
        &str,
        &Value,
        &HashMap<String, String>,
        &HashMap<String, String>,
        &str,
    ) -> (String, String, bool),
    FParams: Fn(&mut Map<String, Value>, &str, Option<&str>, Option<&Value>),
    FLib: Fn(&mut Map<String, Value>, &mut u64, &str, &str) -> String,
{
    let type_name = el
        .get("type_name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Railing - 1000mm");

    let spec = lookup_ir_railing_type(ir_obj, el, type_name);

    // Ensure referenced materials exist in `materials` and `library`, and obtain their GUIDs.
    let mut mat_guid_by_name: HashMap<String, String> = HashMap::new();
    if let Some(ref sp) = spec {
        let mut mat_names: BTreeSet<String> = BTreeSet::new();
        for r in &sp.rails {
            if !r.material.is_empty() {
                mat_names.insert(r.material.clone());
            }
        }
        for p in &sp.posts {
            if !p.material.is_empty() {
                mat_names.insert(p.material.clone());
            }
        }
        if let Some(ref pn) = sp.panel {
            if !pn.material.is_empty() {
                mat_names.insert(pn.material.clone());
            }
        }
        for mname in mat_names {
            let mg = ensure_material_in_project(project, next_id, &mname, &ensure_library_entry);
            mat_guid_by_name.insert(mname, mg);
        }
    }
    if let Some(edits) = el.get("part_edits").and_then(Value::as_array) {
        for pe in edits {
            if let Some(mname) = pe
                .get("material")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let mg = ensure_material_in_project(project, next_id, mname, &ensure_library_entry);
                mat_guid_by_name.insert(mname.to_string(), mg);
            }
        }
    }

    // Write or update `types.railing[type_name]` in BIMCraft format.
    let r_height = el
        .get("height")
        .and_then(Value::as_f64)
        .map(|v| v * unit_scale)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1000.0);
    {
        let railing_types_map = project
            .entry("types".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap()
            .entry("railing".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap();
        if let Some(ref sp) = spec {
            let existing_type = railing_types_map
                .get(type_name)
                .and_then(Value::as_object)
                .cloned();
            let bimc_type = spec_to_bimc_railing_type(sp, &mat_guid_by_name, existing_type.as_ref());
            railing_types_map.insert(type_name.to_string(), bimc_type);
        } else {
            railing_types_map
                .entry(type_name.to_string())
                .or_insert_with(|| json!({ "height": r_height }));
        }
    }

    let type_guid = {
        let lib = project
            .entry("library".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap();
        ensure_library_entry(lib, next_id, "type:railing", type_name)
    };

    let (id_str, guid, is_upd) = resolve_or_alloc_slot(
        project,
        next_id,
        sk,
        el,
        existing_id_by_sync_key,
        existing_id_by_guid,
        "railing",
    );
    let mut rec = project
        .get("elements")
        .and_then(Value::as_object)
        .and_then(|m| m.get(&id_str))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    // Strip non-BIMCraft IR keys (`Railing` uses `#[serde(deny_unknown_fields)]`).
    for legacy_key in ["name", "height", "thickness_mm", "placement_position"] {
        rec.remove(legacy_key);
    }

    rec.insert("guid".to_string(), json!(guid));
    rec.insert("category".to_string(), json!("railing"));
    rec.insert("type".to_string(), json!(type_guid));
    rec.insert("level".to_string(), json!(lvl_guid));

    if let Some(bo) = el
        .get("base_offset")
        .and_then(Value::as_f64)
        .map(|v| v * unit_scale)
        .filter(|v| v.is_finite() && v.abs() > 1e-6)
    {
        rec.insert("base_offset".to_string(), json!(bo));
    } else {
        rec.remove("base_offset");
    }

    if el.get("flip").and_then(Value::as_bool).unwrap_or(false) {
        rec.insert("flip".to_string(), json!(true));
    } else {
        rec.remove("flip");
    }

    let mut is_hosted_side = false;
    if let Some(hsk) = el.get("host_sync_key").and_then(Value::as_str) {
        if let Some(hg) = host_guid_by_sync_key.get(hsk) {
            let side_opt = el
                .get("side")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| matches!(s.as_str(), "left" | "right"));
            let host_is_flight = project
                .get("elements")
                .and_then(Value::as_object)
                .and_then(|m| m.values().find(|e| e.get("guid").and_then(Value::as_str) == Some(hg.as_str())))
                .and_then(|e| e.get("category").and_then(Value::as_str))
                .is_some_and(|c| matches!(c, "stair" | "ramp"));
            if let Some(side) = side_opt.or_else(|| host_is_flight.then(|| "left".to_string())) {
                rec.insert("host".to_string(), json!(hg));
                rec.insert("side".to_string(), json!(side));
                // Hosted side railings in BIMCraft derive their sloped path from the host;
                // writing a flat `path` would override host-following in BIMCraft.
                rec.remove("path");
                is_hosted_side = true;
            }
        }
    }

    if !is_hosted_side {
        rec.remove("host");
        rec.remove("side");
        if let Some(path_arr) = el.get("path").and_then(Value::as_array) {
            let mut pts2: Vec<[f64; 2]> = Vec::new();
            for seg in path_arr {
                if let Some(s) = parse_ir_pt2_mm(seg.get("start"), unit_scale) {
                    if pts2
                        .last()
                        .is_none_or(|prev| (prev[0] - s[0]).hypot(prev[1] - s[1]) > 1e-3)
                    {
                        pts2.push(s);
                    }
                }
                if let Some(e) = parse_ir_pt2_mm(seg.get("end"), unit_scale) {
                    if pts2
                        .last()
                        .is_none_or(|prev| (prev[0] - e[0]).hypot(prev[1] - e[1]) > 1e-3)
                    {
                        pts2.push(e);
                    }
                }
            }
            if pts2.len() >= 2 {
                rec.insert("path".to_string(), json!(pts2));
            }
        }
    }

    if let Some(edits) = el
        .get("part_edits")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        let bimc_parts: Vec<Value> = edits
            .iter()
            .filter_map(|pe| {
                let kind = pe.get("kind").and_then(Value::as_str)?;
                let mut at = Map::new();
                at.insert("kind".to_string(), json!(kind));
                if let Some(n) = pe.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    at.insert("name".to_string(), json!(n));
                }
                if let Some(idx) = pe.get("index").and_then(Value::as_u64) {
                    at.insert("index".to_string(), json!(idx));
                }
                let mut out = Map::new();
                out.insert("at".to_string(), Value::Object(at));
                if pe.get("excluded").and_then(Value::as_bool).unwrap_or(false) {
                    out.insert("excluded".to_string(), json!(true));
                }
                if let Some(h) = pe.get("height_mm").and_then(Value::as_f64) {
                    out.insert("height".to_string(), json!(h));
                }
                if let Some(es) = pe.get("extend_start_mm").and_then(Value::as_f64) {
                    if es.abs() > 1e-6 {
                        out.insert("extend_start".to_string(), json!(es));
                    }
                }
                if let Some(ee) = pe.get("extend_end_mm").and_then(Value::as_f64) {
                    if ee.abs() > 1e-6 {
                        out.insert("extend_end".to_string(), json!(ee));
                    }
                }
                if let Some(mat) = pe.get("material").and_then(Value::as_str) {
                    let mref = mat_guid_by_name
                        .get(mat)
                        .cloned()
                        .unwrap_or_else(|| mat.to_string());
                    out.insert("material".to_string(), json!(mref));
                }
                Some(Value::Object(out))
            })
            .collect();
        if !bimc_parts.is_empty() {
            rec.insert("parts".to_string(), Value::Array(bimc_parts));
        }
    }

    stamp_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
    project
        .get_mut("elements")
        .and_then(Value::as_object_mut)
        .unwrap()
        .insert(id_str, Value::Object(rec));
    is_upd
}

fn ensure_material_in_project<FLib>(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    mat_name: &str,
    ensure_library_entry: &FLib,
) -> String
where
    FLib: Fn(&mut Map<String, Value>, &mut u64, &str, &str) -> String,
{
    project
        .entry("materials".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .unwrap()
        .entry(mat_name.to_string())
        .or_insert_with(|| json!({ "color": [186, 192, 200] }));
    let lib = project
        .entry("library".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .unwrap();
    ensure_library_entry(lib, next_id, "material", mat_name)
}

fn lookup_ir_railing_type(
    ir_obj: &Map<String, Value>,
    el: &Value,
    type_name: &str,
) -> Option<RailingTypeSpec> {
    if let Some(inline) = el.get("railing_type").and_then(RailingTypeSpec::from_ir_value) {
        return Some(inline);
    }
    let stypes = ir_obj.get("system_types").and_then(Value::as_array)?;
    for st in stypes {
        if st
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k.eq_ignore_ascii_case("railing"))
            && st
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.eq_ignore_ascii_case(type_name))
        {
            if let Some(spec) = st.get("railing").and_then(RailingTypeSpec::from_ir_value) {
                return Some(spec);
            }
        }
    }
    None
}

fn spec_to_bimc_railing_type(
    spec: &RailingTypeSpec,
    mat_guid_by_name: &HashMap<String, String>,
    existing: Option<&Map<String, Value>>,
) -> Value {
    let mut obj = existing.cloned().unwrap_or_default();
    let (rails, posts, panel) = spec.stack();
    obj.insert("height".to_string(), json!(spec.effective_height_mm()));
    obj.insert("spacing".to_string(), json!(spec.spacing_mm));

    let map_mat = |name: &str| -> String {
        if name.is_empty() {
            String::new()
        } else {
            mat_guid_by_name
                .get(name)
                .cloned()
                .unwrap_or_else(|| name.to_string())
        }
    };

    let rails_out: Vec<Value> = rails
        .iter()
        .map(|r| {
            let mut m = Map::new();
            m.insert("name".to_string(), json!(r.name));
            m.insert("shape".to_string(), json!(r.shape));
            m.insert("width".to_string(), json!(r.width_mm));
            if r.depth_mm > 0.0 {
                m.insert("depth".to_string(), json!(r.depth_mm));
            }
            m.insert("height".to_string(), json!(r.height_mm));
            if r.offset_mm.abs() > 1e-6 {
                m.insert("offset".to_string(), json!(r.offset_mm));
            }
            let mat = map_mat(&r.material);
            if !mat.is_empty() {
                m.insert("material".to_string(), json!(mat));
            }
            if r.bend_mm > 1e-6 {
                m.insert("bend".to_string(), json!(r.bend_mm));
            }
            if r.corner_mm > 1e-6 {
                m.insert("corner".to_string(), json!(r.corner_mm));
            }
            if r.extend_start_mm > 1e-6 {
                m.insert("extend_start".to_string(), json!(r.extend_start_mm));
            }
            if r.extend_end_mm > 1e-6 {
                m.insert("extend_end".to_string(), json!(r.extend_end_mm));
            }
            Value::Object(m)
        })
        .collect();
    if !rails_out.is_empty() {
        obj.insert("rails".to_string(), Value::Array(rails_out));
    } else {
        obj.remove("rails");
    }

    let posts_out: Vec<Value> = posts
        .iter()
        .map(|p| {
            let mut m = Map::new();
            m.insert("name".to_string(), json!(p.name));
            m.insert("kind".to_string(), json!(p.kind));
            m.insert("shape".to_string(), json!(p.shape));
            m.insert("width".to_string(), json!(p.width_mm));
            if p.depth_mm > 0.0 {
                m.insert("depth".to_string(), json!(p.depth_mm));
            }
            m.insert("spacing".to_string(), json!(p.spacing_mm));
            if p.steps > 0 {
                m.insert("steps".to_string(), json!(p.steps));
            }
            if p.skip_ends {
                m.insert("skip_ends".to_string(), json!(true));
            }
            if p.skip_landings {
                m.insert("skip_landings".to_string(), json!(true));
            }
            if p.flight_ends {
                m.insert("flight_ends".to_string(), json!(true));
            }
            if p.justify != Placing::Spread {
                m.insert("justify".to_string(), json!(p.justify));
            }
            if p.shift_mm.abs() > 1e-6 {
                m.insert("shift".to_string(), json!(p.shift_mm));
            }
            if p.single {
                m.insert("single".to_string(), json!(true));
            }
            if let Some(ref br) = p.bottom_rail {
                m.insert("bottom".to_string(), json!(br));
            }
            if p.bottom_offset_mm.abs() > 1e-6 {
                m.insert("bottom_offset".to_string(), json!(p.bottom_offset_mm));
            }
            if let Some(ref tr) = p.top_rail {
                m.insert("top".to_string(), json!(tr));
            }
            if p.top_offset_mm.abs() > 1e-6 {
                m.insert("top_offset".to_string(), json!(p.top_offset_mm));
            }
            if p.offset_mm.abs() > 1e-6 {
                m.insert("offset".to_string(), json!(p.offset_mm));
            }
            let mat = map_mat(&p.material);
            if !mat.is_empty() {
                m.insert("material".to_string(), json!(mat));
            }
            Value::Object(m)
        })
        .collect();
    if !posts_out.is_empty() {
        obj.insert("posts".to_string(), Value::Array(posts_out));
    } else {
        obj.remove("posts");
    }

    if let Some(ref pn) = panel {
        let mut m = Map::new();
        m.insert("thickness".to_string(), json!(pn.thickness_mm));
        if pn.offset_mm.abs() > 1e-6 {
            m.insert("offset".to_string(), json!(pn.offset_mm));
        }
        if pn.bottom_mm.abs() > 1e-6 {
            m.insert("bottom".to_string(), json!(pn.bottom_mm));
        }
        if let Some(ref tr) = pn.top_rail {
            m.insert("top".to_string(), json!(tr));
        }
        if pn.top_gap_mm.abs() > 1e-6 {
            m.insert("top_gap".to_string(), json!(pn.top_gap_mm));
        }
        if pn.side_gap_mm.abs() > 1e-6 {
            m.insert("side_gap".to_string(), json!(pn.side_gap_mm));
        }
        let mat = map_mat(&pn.material);
        if !mat.is_empty() {
            m.insert("material".to_string(), json!(mat));
        }
        obj.insert("panel".to_string(), Value::Object(m));
    } else {
        obj.remove("panel");
    }

    if spec.transition != RailingTransition::Continuous {
        obj.insert("transition".to_string(), json!(spec.transition));
    } else {
        obj.remove("transition");
    }
    if (spec.extra_mm - 200.0).abs() > 1e-6 {
        obj.insert("extra".to_string(), json!(spec.extra_mm));
    } else {
        obj.remove("extra");
    }
    if (spec.extension_mm - 50.0).abs() > 1e-6 {
        obj.insert("extension".to_string(), json!(spec.extension_mm));
    } else {
        obj.remove("extension");
    }

    // Silence unused imports when only using stack types
    let _ = (
        PartShape::Rectangle,
        PostKind::Post,
        RailSpec::default,
        PostSpec::default,
        PanelSpec::default,
    );

    Value::Object(obj)
}

fn parse_p2(v: Option<&Value>) -> Option<[f64; 2]> {
    let arr = v?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?])
}

fn parse_ir_pt2_mm(v: Option<&Value>, unit_scale: f64) -> Option<[f64; 2]> {
    let arr = v?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    Some([arr[0].as_f64()? * unit_scale, arr[1].as_f64()? * unit_scale])
}

fn heading2(deg: f64) -> [f64; 2] {
    let (s, c) = deg.to_radians().sin_cos();
    [c, s]
}

fn stair_foot(el: &Value, start: [f64; 2], angle_deg: f64, width: f64) -> [f64; 2] {
    let line_str = el
        .get("line")
        .and_then(Value::as_str)
        .unwrap_or("centre")
        .trim()
        .to_ascii_lowercase();
    let half = match line_str.as_str() {
        "left" => -width / 2.0,
        "right" => width / 2.0,
        _ => 0.0,
    };
    let offset = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
    let u = heading2(angle_deg);
    let perp = [-u[1], u[0]];
    [
        start[0] + perp[0] * (half + offset),
        start[1] + perp[1] * (half + offset),
    ]
}

fn add2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

fn sub2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn mul2(a: [f64; 2], k: f64) -> [f64; 2] {
    [a[0] * k, a[1] * k]
}

fn ensure_ccw(mut ring: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    let n = ring.len();
    if n < 3 {
        return ring;
    }
    let mut area2 = 0.0;
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        area2 += a[0] * b[1] - b[0] * a[1];
    }
    if area2 < 0.0 {
        ring.reverse();
    }
    ring
}
