use super::*;

mod core_read_roundtrip;
mod curtain_and_columns;
mod families_parametric;
mod families_write_sketch;
mod family_categories;
mod openings_doors_windows;
mod roof_extrusion_tests;
mod roofs_and_write_base;
mod stairs_ramps_railings;
mod wall_sweeps_and_openings;
mod walls_and_profiles;

fn signed_mesh_volume(mesh: &Value) -> f64 {
    let verts = mesh["vertices"].as_array().unwrap();
    let faces = mesh["faces"].as_array().unwrap();
    let mut vol6 = 0.0f64;
    for f in faces {
        let i0 = f[0].as_u64().unwrap() as usize;
        let i1 = f[1].as_u64().unwrap() as usize;
        let i2 = f[2].as_u64().unwrap() as usize;
        let p = |i: usize| -> [f64; 3] {
            let a = verts[i].as_array().unwrap();
            [a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap()]
        };
        let v0 = p(i0);
        let v1 = p(i1);
        let v2 = p(i2);
        let cx = v1[1] * v2[2] - v1[2] * v2[1];
        let cy = v1[2] * v2[0] - v1[0] * v2[2];
        let cz = v1[0] * v2[1] - v1[1] * v2[0];
        vol6 += v0[0] * cx + v0[1] * cy + v0[2] * cz;
    }
    vol6 / 6.0
}

fn mesh_bounds(mesh: &Value) -> ([f64; 3], [f64; 3]) {
    let verts = mesh["vertices"].as_array().unwrap();
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    for v in verts {
        let a = v.as_array().unwrap();
        for k in 0..3 {
            let c = a[k].as_f64().unwrap();
            mn[k] = mn[k].min(c);
            mx[k] = mx[k].max(c);
        }
    }
    (mn, mx)
}

/// Project drawn in BIMCraft: no element has a `bimmux_sync_key`.
fn native_project() -> Value {
    let square = |x: f64, y: f64, a: f64| json!([[x, y], [x + a, y], [x + a, y + a], [x, y + a]]);
    json!({
        "uid": 2401,
        "next_id": 100,
        "library": {
            "50": { "kind": "type:wall", "name": "Wall 200", "guid": "wt-1" },
            "51": { "kind": "type:door", "name": "D 900", "guid": "dt-1" },
            "52": { "kind": "type:window", "name": "W 1200", "guid": "nt-1" }
        },
        "types": {
            "wall": { "Wall 200": { "thickness": 200.0, "guid": "wt-1" } },
            "door": { "D 900": { "width": 900.0, "height": 2100.0, "guid": "dt-1" } },
            "window": { "W 1200": { "width": 1200.0, "height": 1500.0, "sill": 900.0, "guid": "nt-1" } }
        },
        "elements": {
            "1": { "guid": "a1000000-level-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "a2000000-level-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
            "3": { "guid": "a3000000-grid", "category": "grid", "name": "A", "start": [0.0, -1000.0], "end": [0.0, 9000.0] },
            "4": { "guid": "b1000000-wall-s", "category": "wall", "type": "wt-1", "level": "a1000000-level-1",
                   "start": [0.0, 0.0], "end": [8000.0, 0.0], "height": 3000.0 },
            "5": { "guid": "b2000000-wall-e", "category": "wall", "type": "wt-1", "level": "a1000000-level-1",
                   "start": [8000.0, 0.0], "end": [8000.0, 8000.0], "height": 3000.0 },
            "6": { "guid": "b3000000-wall-n", "category": "wall", "type": "wt-1", "level": "a1000000-level-1",
                   "start": [8000.0, 8000.0], "end": [0.0, 8000.0], "height": 3000.0 },
            "7": { "guid": "b4000000-wall-w", "category": "wall", "type": "wt-1", "level": "a1000000-level-1",
                   "start": [0.0, 8000.0], "end": [0.0, 0.0], "height": 3000.0 },
            "8": { "guid": "c1000000-floor", "category": "floor", "level": "a1000000-level-1", "boundary": square(0.0, 0.0, 8000.0) },
            "9": { "guid": "d1000000-door", "category": "door", "type": "dt-1", "host": "b1000000-wall-s", "offset": 2000.0, "sill": 0.0 },
            "10": { "guid": "d2000000-window", "category": "window", "type": "nt-1", "host": "b1000000-wall-s", "offset": 5000.0, "sill": 900.0 },
            "11": { "guid": "e1000000-column", "category": "column", "level": "a1000000-level-1", "at": [4000.0, 4000.0], "height": 3000.0 },
            "12": { "guid": "e2000000-room", "category": "room", "level": "a1000000-level-1", "name": "Hall", "number": "1", "point": [2000.0, 2000.0] },
            "13": { "guid": "e3000000-plot", "category": "propertyline", "name": "Plot", "level": "a1000000-level-1", "points": square(-5000.0, -5000.0, 30000.0) },
            "14": { "guid": "f1000000-stair", "category": "stair", "level": "a1000000-level-1", "top_level": "a2000000-level-2",
                    "start": [12000.0, 2000.0], "angle": 0.0, "width": 1200.0 },
            "15": { "guid": "f2000000-ramp", "category": "ramp", "level": "a1000000-level-1", "start": [12000.0, 6000.0], "height": 600.0, "width": 1500.0 },
            "16": { "guid": "f3000000-rail-host", "category": "railing", "host": "f1000000-stair", "side": "left" },
            "17": { "guid": "f4000000-rail-path", "category": "railing", "level": "a2000000-level-2", "path": [[0.0, 0.0], [4000.0, 0.0]] }
        }
    })
}

/// What `bimmux pull` returns for elements that `bimcraft read` sent to Revit: the keys, but no `extensions`.
fn pulled(project: &Value) -> Value {
    let mut ir = convert_bimc_project(project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    for el in ir["elements"].as_array_mut().unwrap() {
        el.as_object_mut().unwrap().remove("extensions");
    }
    ir
}

/// Category and GUID of every record by its id.
fn identities(project: &Value) -> BTreeMap<String, (String, String)> {
    let text = |v: &Value| v.as_str().unwrap().to_string();
    let elements = project["elements"].as_object().unwrap();
    elements.iter().map(|(id, e)| (id.clone(), (text(&e["category"]), text(&e["guid"])))).collect()
}

fn ir_element<'a>(ir: &'a mut Value, key_part: &str) -> &'a mut Value {
    let elements = ir["elements"].as_array_mut().unwrap();
    elements.iter_mut().find(|e| e["sync_key"].as_str().unwrap().contains(key_part)).unwrap()
}
