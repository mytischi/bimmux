//! Pure-Rust parsers for OBJ, STL (binary & ASCII with vertex welding), and glTF 2.0 / GLB,
//! plus content-addressed `.obj` blob offloading for Scene/BIM IR.

use bimmux_ir::errors::sha256_hex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

pub fn round4(v: f64) -> f64 {
    let r = (v * 10_000.0).round() / 10_000.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

pub fn sanitize_key(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_us = false;
    for ch in raw.trim().replace('\\', "/").chars() {
        let mapped = if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '/' | '-') {
            ch
        } else {
            '_'
        };
        if mapped == '_' {
            if !prev_us {
                out.push('_');
                prev_us = true;
            }
        } else {
            out.push(mapped);
            prev_us = false;
        }
    }
    let trimmed = out.trim_matches(|c| c == '_' || c == '/');
    let s = if trimmed.is_empty() { "item" } else { trimmed };
    s.chars().take(200).collect()
}

pub fn transform_pt(
    x: f64,
    y: f64,
    z: f64,
    scale: f64,
    up_axis: &str,
    offset: [f64; 3],
) -> [f64; 3] {
    let (nx, ny, nz) = if up_axis == "y" {
        // glTF / OBJ Y-up -> Revit Z-up: +X right, +Y up, +Z front => (x, -z, y)
        (x, -z, y)
    } else {
        (x, y, z)
    };
    [
        round4(nx * scale + offset[0]),
        round4(ny * scale + offset[1]),
        round4(nz * scale + offset[2]),
    ]
}

#[derive(Debug, Clone)]
pub struct ImportedMesh {
    pub name: String,
    pub material: Option<String>,
    pub vertices: Vec<[f64; 3]>,
    pub faces: Vec<[usize; 3]>,
}

#[derive(Debug, Clone, Default)]
pub struct MeshStats {
    pub total_vertices: usize,
    pub total_faces: usize,
    pub offloaded_blobs_count: usize,
    pub bbox_min: Option<[f64; 3]>,
    pub bbox_max: Option<[f64; 3]>,
}

impl MeshStats {
    pub fn update_pt(&mut self, pt: [f64; 3]) {
        match (&mut self.bbox_min, &mut self.bbox_max) {
            (Some(mn), Some(mx)) => {
                for k in 0..3 {
                    mn[k] = mn[k].min(pt[k]);
                    mx[k] = mx[k].max(pt[k]);
                }
            }
            _ => {
                self.bbox_min = Some(pt);
                self.bbox_max = Some(pt);
            }
        }
    }
}

pub fn attach_mesh_geometry(
    el: &mut Map<String, Value>,
    vertices: &[[f64; 3]],
    faces: &[[usize; 3]],
    blobs_dir: &Path,
    inline_face_limit: i64,
    stats: &mut MeshStats,
    write_blobs: bool,
) -> Result<(), String> {
    let will_offload = inline_face_limit >= 0 && (faces.len() as i64) > inline_face_limit;
    stats.total_vertices += vertices.len();
    stats.total_faces += faces.len();
    for &v in vertices {
        stats.update_pt(v);
    }
    if will_offload {
        stats.offloaded_blobs_count += 1;
    }

    if will_offload && write_blobs {
        let mut obj = String::with_capacity(vertices.len() * 24 + faces.len() * 18);
        for v in vertices {
            obj.push_str(&format!("v {} {} {}\n", round4(v[0]), round4(v[1]), round4(v[2])));
        }
        for f in faces {
            obj.push_str(&format!("f {} {} {}\n", f[0] + 1, f[1] + 1, f[2] + 1));
        }
        let digest = sha256_hex(obj.as_bytes());
        fs::create_dir_all(blobs_dir)
            .map_err(|e| format!("Failed creating blobs dir '{}': {}", blobs_dir.display(), e))?;
        let blob_path = blobs_dir.join(format!("{}.obj", digest));
        if !blob_path.exists() {
            fs::write(&blob_path, obj.as_bytes())
                .map_err(|e| format!("Failed writing mesh blob '{}': {}", blob_path.display(), e))?;
        }
        let abs = fs::canonicalize(&blob_path).unwrap_or(blob_path);
        let clean = bimmux_ir::paths::clean_windows_path(&abs);
        el.insert(
            "geometry_ref".into(),
            json!({
                "format": "obj",
                "path": clean.to_string_lossy(),
                "sha256": digest,
            }),
        );
    } else if will_offload {
        let pending = blobs_dir.join("pending.obj");
        el.insert(
            "geometry_ref".into(),
            json!({
                "format": "obj",
                "path": pending.to_string_lossy(),
            }),
        );
    } else {
        let verts_val: Vec<Value> = vertices.iter().map(|v| json!([v[0], v[1], v[2]])).collect();
        let faces_val: Vec<Value> = faces.iter().map(|f| json!([f[0], f[1], f[2]])).collect();
        el.insert(
            "mesh".into(),
            json!({
                "vertices": verts_val,
                "faces": faces_val,
            }),
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. OBJ parser
// ---------------------------------------------------------------------------

pub fn parse_obj(
    path: &Path,
    scale: f64,
    up_axis: &str,
    offset: [f64; 3],
    merge: bool,
) -> Result<Vec<ImportedMesh>, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed reading OBJ '{}': {}", path.display(), e))?;
    let mut global_verts: Vec<[f64; 3]> = Vec::new();
    let mut group_order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, (Option<String>, Vec<[usize; 3]>)> = HashMap::new();

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("mesh")
        .to_string();
    let mut cur_name = stem;
    let mut cur_mat: Option<String> = None;

    for line in raw.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let mut parts = s.split_whitespace();
        let Some(tag) = parts.next() else { continue };
        match tag {
            "v" => {
                let coords: Vec<f64> = parts
                    .take(3)
                    .filter_map(|t| t.parse::<f64>().ok())
                    .collect();
                if coords.len() == 3 {
                    global_verts.push([coords[0], coords[1], coords[2]]);
                }
            }
            "o" | "g" => {
                let name: Vec<&str> = parts.collect();
                if !name.is_empty() {
                    cur_name = name.join(" ");
                }
            }
            "usemtl" => {
                let mat: Vec<&str> = parts.collect();
                if !mat.is_empty() {
                    cur_mat = Some(mat.join(" "));
                }
            }
            "f" => {
                let n_v = global_verts.len() as i64;
                let mut idxs: Vec<usize> = Vec::new();
                for tok in parts {
                    let vi_str = tok.split('/').next().unwrap_or("");
                    if let Ok(raw_vi) = vi_str.parse::<i64>() {
                        let vi = if raw_vi > 0 { raw_vi - 1 } else { n_v + raw_vi };
                        if vi >= 0 && vi < n_v {
                            idxs.push(vi as usize);
                        }
                    }
                }
                if idxs.len() >= 3 {
                    let gname = if merge {
                        "merged".to_string()
                    } else {
                        cur_name.clone()
                    };
                    if !groups.contains_key(&gname) {
                        group_order.push(gname.clone());
                        groups.insert(gname.clone(), (cur_mat.clone(), Vec::new()));
                    }
                    let entry = groups.get_mut(&gname).unwrap();
                    if entry.0.is_none() && cur_mat.is_some() {
                        entry.0 = cur_mat.clone();
                    }
                    for k in 1..(idxs.len() - 1) {
                        let (a, b, c) = (idxs[0], idxs[k], idxs[k + 1]);
                        if a != b && b != c && a != c {
                            entry.1.push([a, b, c]);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut out = Vec::new();
    for gname in group_order {
        let Some((mat, raw_faces)) = groups.remove(&gname) else {
            continue;
        };
        if raw_faces.is_empty() {
            continue;
        }
        let mut vmap: HashMap<usize, usize> = HashMap::new();
        let mut local_verts: Vec<[f64; 3]> = Vec::new();
        let mut local_faces: Vec<[usize; 3]> = Vec::with_capacity(raw_faces.len());
        for [a, b, c] in raw_faces {
            let mut tri = [0usize; 3];
            for (slot, gi) in [a, b, c].into_iter().enumerate() {
                let li = *vmap.entry(gi).or_insert_with(|| {
                    let idx = local_verts.len();
                    let gv = global_verts[gi];
                    local_verts.push(transform_pt(gv[0], gv[1], gv[2], scale, up_axis, offset));
                    idx
                });
                tri[slot] = li;
            }
            local_faces.push(tri);
        }
        out.push(ImportedMesh {
            name: gname,
            material: mat,
            vertices: local_verts,
            faces: local_faces,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 2. STL parser (binary & ASCII with vertex welding)
// ---------------------------------------------------------------------------

pub fn parse_stl(
    path: &Path,
    scale: f64,
    up_axis: &str,
    offset: [f64; 3],
) -> Result<Vec<ImportedMesh>, String> {
    let raw = fs::read(path)
        .map_err(|e| format!("Failed reading STL '{}': {}", path.display(), e))?;
    let mut vmap: BTreeMap<[i64; 3], usize> = BTreeMap::new();
    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut faces: Vec<[usize; 3]> = Vec::new();

    let mut add_vert = |x: f64, y: f64, z: f64| -> usize {
        let pt = transform_pt(x, y, z, scale, up_axis, offset);
        let key = [
            (pt[0] * 10_000.0).round() as i64,
            (pt[1] * 10_000.0).round() as i64,
            (pt[2] * 10_000.0).round() as i64,
        ];
        *vmap.entry(key).or_insert_with(|| {
            let idx = verts.len();
            verts.push(pt);
            idx
        })
    };

    let is_binary = raw.len() >= 84 && {
        let tri_count = u32::from_le_bytes(raw[80..84].try_into().unwrap()) as usize;
        84usize
            .checked_add(tri_count.saturating_mul(50))
            .is_some_and(|expected| expected == raw.len())
    };

    if is_binary {
        let tri_count = u32::from_le_bytes(raw[80..84].try_into().unwrap()) as usize;
        let mut pos = 84usize;
        for _ in 0..tri_count {
            // skip 12 bytes normal, read 3x3 f32 vertices
            let read_f32 = |o: usize| -> f64 {
                f32::from_le_bytes(raw[o..o + 4].try_into().unwrap()) as f64
            };
            let i0 = add_vert(read_f32(pos + 12), read_f32(pos + 16), read_f32(pos + 20));
            let i1 = add_vert(read_f32(pos + 24), read_f32(pos + 28), read_f32(pos + 32));
            let i2 = add_vert(read_f32(pos + 36), read_f32(pos + 40), read_f32(pos + 44));
            pos += 50;
            if i0 != i1 && i1 != i2 && i0 != i2 {
                faces.push([i0, i1, i2]);
            }
        }
    } else {
        let text = String::from_utf8_lossy(&raw);
        let mut cur_tri: Vec<usize> = Vec::with_capacity(3);
        for line in text.lines() {
            let s = line.trim();
            if s.len() > 7 && s[..7].eq_ignore_ascii_case("vertex ") {
                let coords: Vec<f64> = s[7..]
                    .split_whitespace()
                    .take(3)
                    .filter_map(|t| t.parse::<f64>().ok())
                    .collect();
                if coords.len() == 3 {
                    cur_tri.push(add_vert(coords[0], coords[1], coords[2]));
                    if cur_tri.len() == 3 {
                        if cur_tri[0] != cur_tri[1]
                            && cur_tri[1] != cur_tri[2]
                            && cur_tri[0] != cur_tri[2]
                        {
                            faces.push([cur_tri[0], cur_tri[1], cur_tri[2]]);
                        }
                        cur_tri.clear();
                    }
                }
            }
        }
    }

    if verts.len() < 3 || faces.is_empty() {
        return Ok(Vec::new());
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("stl")
        .to_string();
    Ok(vec![ImportedMesh {
        name: stem,
        material: None,
        vertices: verts,
        faces,
    }])
}

// ---------------------------------------------------------------------------
// 3. glTF 2.0 / GLB parser (scene graph, TRS/matrix hierarchy, data URIs)
// ---------------------------------------------------------------------------

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("Invalid base64 byte: {}", b)),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn mat4_identity() -> [f64; 16] {
    [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ]
}

fn mat4_mul(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
    let mut out = [0.0; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = a[row] * b[col * 4]
                + a[4 + row] * b[col * 4 + 1]
                + a[8 + row] * b[col * 4 + 2]
                + a[12 + row] * b[col * 4 + 3];
        }
    }
    out
}

fn mat4_from_trs(t: [f64; 3], r: [f64; 4], s: [f64; 3]) -> [f64; 16] {
    let [qx, qy, qz, qw] = r;
    let [sx, sy, sz] = s;
    let (xx, yy, zz) = (qx * qx, qy * qy, qz * qz);
    let (xy, xz, yz) = (qx * qy, qx * qz, qy * qz);
    let (wx, wy, wz) = (qw * qx, qw * qy, qw * qz);
    [
        (1.0 - 2.0 * (yy + zz)) * sx,
        (2.0 * (xy + wz)) * sx,
        (2.0 * (xz - wy)) * sx,
        0.0,
        (2.0 * (xy - wz)) * sy,
        (1.0 - 2.0 * (xx + zz)) * sy,
        (2.0 * (yz + wx)) * sy,
        0.0,
        (2.0 * (xz + wy)) * sz,
        (2.0 * (yz - wx)) * sz,
        (1.0 - 2.0 * (xx + yy)) * sz,
        0.0,
        t[0],
        t[1],
        t[2],
        1.0,
    ]
}

fn mat4_apply(m: &[f64; 16], x: f64, y: f64, z: f64) -> [f64; 3] {
    [
        m[0] * x + m[4] * y + m[8] * z + m[12],
        m[1] * x + m[5] * y + m[9] * z + m[13],
        m[2] * x + m[6] * y + m[10] * z + m[14],
    ]
}

fn node_matrix(node: &Value) -> [f64; 16] {
    if let Some(arr) = node.get("matrix").and_then(Value::as_array) {
        if arr.len() == 16 {
            let mut m = [0.0; 16];
            for (i, v) in arr.iter().enumerate() {
                m[i] = v.as_f64().unwrap_or(0.0);
            }
            return m;
        }
    }
    let read_arr3 = |key: &str, def: [f64; 3]| -> [f64; 3] {
        node.get(key)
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
    let t = read_arr3("translation", [0.0, 0.0, 0.0]);
    let s = read_arr3("scale", [1.0, 1.0, 1.0]);
    let r = node
        .get("rotation")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 4)
        .map(|a| {
            [
                a[0].as_f64().unwrap_or(0.0),
                a[1].as_f64().unwrap_or(0.0),
                a[2].as_f64().unwrap_or(0.0),
                a[3].as_f64().unwrap_or(1.0),
            ]
        })
        .unwrap_or([0.0, 0.0, 0.0, 1.0]);
    mat4_from_trs(t, r, s)
}

fn read_accessor_f64(
    gltf: &Value,
    buffers: &[Vec<u8>],
    acc_idx: usize,
) -> Result<Vec<Vec<f64>>, String> {
    let acc = gltf
        .get("accessors")
        .and_then(Value::as_array)
        .and_then(|a| a.get(acc_idx))
        .ok_or_else(|| format!("Invalid glTF accessor index {}", acc_idx))?;
    let bv_idx = acc
        .get("bufferView")
        .and_then(Value::as_u64)
        .ok_or("glTF accessor missing bufferView")? as usize;
    let bv = gltf
        .get("bufferViews")
        .and_then(Value::as_array)
        .and_then(|a| a.get(bv_idx))
        .ok_or_else(|| format!("Invalid glTF bufferView index {}", bv_idx))?;
    let buf_idx = bv.get("buffer").and_then(Value::as_u64).unwrap_or(0) as usize;
    let buf = buffers
        .get(buf_idx)
        .ok_or_else(|| format!("Invalid glTF buffer index {}", buf_idx))?;

    let comp_type = acc
        .get("componentType")
        .and_then(Value::as_u64)
        .ok_or("glTF accessor missing componentType")?;
    let comp_bytes: usize = match comp_type {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        _ => return Err(format!("Unsupported glTF componentType {}", comp_type)),
    };
    let num_comp: usize = match acc.get("type").and_then(Value::as_str).unwrap_or("") {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        other => return Err(format!("Unsupported glTF accessor type '{}'", other)),
    };
    let count = acc.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
    let offset = bv.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize
        + acc.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let elem_size = comp_bytes * num_comp;
    let stride = bv
        .get("byteStride")
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .filter(|&v| v > 0)
        .unwrap_or(elem_size);

    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = offset + i * stride;
        if base + elem_size > buf.len() {
            return Err("glTF accessor out of buffer bounds".to_string());
        }
        let mut tuple = Vec::with_capacity(num_comp);
        for c in 0..num_comp {
            let p = base + c * comp_bytes;
            let v = match comp_type {
                5120 => (buf[p] as i8) as f64,
                5121 => buf[p] as f64,
                5122 => i16::from_le_bytes(buf[p..p + 2].try_into().unwrap()) as f64,
                5123 => u16::from_le_bytes(buf[p..p + 2].try_into().unwrap()) as f64,
                5125 => u32::from_le_bytes(buf[p..p + 4].try_into().unwrap()) as f64,
                5126 => f32::from_le_bytes(buf[p..p + 4].try_into().unwrap()) as f64,
                _ => 0.0,
            };
            tuple.push(v);
        }
        out.push(tuple);
    }
    Ok(out)
}

pub fn parse_gltf_glb(
    path: &Path,
    scale: f64,
    up_axis: &str,
    offset: [f64; 3],
) -> Result<Vec<ImportedMesh>, String> {
    let raw = fs::read(path)
        .map_err(|e| format!("Failed reading glTF/GLB '{}': {}", path.display(), e))?;
    let is_glb = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("glb"));

    let mut buffers: Vec<Vec<u8>> = Vec::new();
    let gltf: Value;
    if is_glb {
        if raw.len() < 12 || &raw[0..4] != b"glTF" {
            return Err(format!("Invalid GLB header in '{}'.", path.display()));
        }
        let mut pos = 12usize;
        let mut gltf_opt: Option<Value> = None;
        let mut bin_chunk: Vec<u8> = Vec::new();
        while pos + 8 <= raw.len() {
            let chunk_len = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
            let chunk_type = u32::from_le_bytes(raw[pos + 4..pos + 8].try_into().unwrap());
            pos += 8;
            if pos + chunk_len > raw.len() {
                break;
            }
            let data = &raw[pos..pos + chunk_len];
            pos += chunk_len;
            if chunk_type == 0x4E4F_534A {
                gltf_opt = Some(
                    serde_json::from_slice(data)
                        .map_err(|e| format!("Invalid GLB JSON chunk: {}", e))?,
                );
            } else if chunk_type == 0x004E_4942 {
                bin_chunk = data.to_vec();
            }
        }
        gltf = gltf_opt.ok_or("GLB missing JSON chunk.")?;
        let b_defs = gltf
            .get("buffers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| vec![json!({})]);
        for b_def in b_defs {
            match b_def.get("uri").and_then(Value::as_str) {
                None | Some("") => buffers.push(bin_chunk.clone()),
                Some(uri) if uri.starts_with("data:") => {
                    let b64 = uri.split_once(',').map(|(_, d)| d).unwrap_or("");
                    buffers.push(decode_base64(b64)?);
                }
                Some(uri) => {
                    let p = path.parent().unwrap_or_else(|| Path::new(".")).join(uri);
                    buffers.push(
                        fs::read(&p)
                            .map_err(|e| format!("Failed reading glTF buffer '{}': {}", p.display(), e))?,
                    );
                }
            }
        }
    } else {
        gltf = serde_json::from_slice(&raw)
            .map_err(|e| format!("Invalid glTF JSON '{}': {}", path.display(), e))?;
        if let Some(b_defs) = gltf.get("buffers").and_then(Value::as_array) {
            for b_def in b_defs {
                let uri = b_def.get("uri").and_then(Value::as_str).unwrap_or("");
                if uri.starts_with("data:") {
                    let b64 = uri.split_once(',').map(|(_, d)| d).unwrap_or("");
                    buffers.push(decode_base64(b64)?);
                } else {
                    let p = path.parent().unwrap_or_else(|| Path::new(".")).join(uri);
                    buffers.push(
                        fs::read(&p)
                            .map_err(|e| format!("Failed reading glTF buffer '{}': {}", p.display(), e))?,
                    );
                }
            }
        }
    }

    let nodes = gltf
        .get("nodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let meshes_defs = gltf
        .get("meshes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let materials = gltf
        .get("materials")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let scenes = gltf
        .get("scenes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let scene_idx = gltf.get("scene").and_then(Value::as_u64).unwrap_or(0) as usize;
    let root_nodes: Vec<usize> = if let Some(sc) = scenes.get(scene_idx) {
        sc.get("nodes")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_u64().map(|u| u as usize)).collect())
            .unwrap_or_default()
    } else {
        (0..nodes.len()).collect()
    };

    let mut out_meshes = Vec::new();
    let mut stack: Vec<(usize, [f64; 16])> = root_nodes
        .into_iter()
        .rev()
        .map(|rn| (rn, mat4_identity()))
        .collect();

    while let Some((node_idx, parent_mat)) = stack.pop() {
        let Some(node) = nodes.get(node_idx) else {
            continue;
        };
        let world_mat = mat4_mul(&parent_mat, &node_matrix(node));
        if let Some(m_idx) = node.get("mesh").and_then(Value::as_u64).map(|u| u as usize) {
            if let Some(m_def) = meshes_defs.get(m_idx) {
                let node_name = node
                    .get("name")
                    .and_then(Value::as_str)
                    .or_else(|| m_def.get("name").and_then(Value::as_str))
                    .map(String::from)
                    .unwrap_or_else(|| format!("mesh_{}", node_idx));
                let prims = m_def
                    .get("primitives")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                for (p_idx, prim) in prims.iter().enumerate() {
                    let mode = prim.get("mode").and_then(Value::as_u64).unwrap_or(4);
                    if mode != 4 {
                        continue;
                    }
                    let Some(pos_acc) = prim
                        .get("attributes")
                        .and_then(|a| a.get("POSITION"))
                        .and_then(Value::as_u64)
                    else {
                        continue;
                    };
                    let raw_pos = read_accessor_f64(&gltf, &buffers, pos_acc as usize)?;
                    let mut verts = Vec::with_capacity(raw_pos.len());
                    for p in &raw_pos {
                        if p.len() >= 3 {
                            let w = mat4_apply(&world_mat, p[0], p[1], p[2]);
                            verts.push(transform_pt(w[0], w[1], w[2], scale, up_axis, offset));
                        }
                    }
                    let flat: Vec<usize> = if let Some(idx_acc) =
                        prim.get("indices").and_then(Value::as_u64)
                    {
                        read_accessor_f64(&gltf, &buffers, idx_acc as usize)?
                            .into_iter()
                            .filter_map(|t| t.first().map(|v| *v as usize))
                            .collect()
                    } else {
                        (0..verts.len()).collect()
                    };
                    let mut faces = Vec::new();
                    for tri in flat.as_chunks::<3>().0 {
                        if tri[0] != tri[1] && tri[1] != tri[2] && tri[0] != tri[2] {
                            faces.push([tri[0], tri[1], tri[2]]);
                        }
                    }
                    if faces.is_empty() {
                        continue;
                    }
                    let mat_name = prim
                        .get("material")
                        .and_then(Value::as_u64)
                        .and_then(|mi| materials.get(mi as usize))
                        .and_then(|m| m.get("name"))
                        .and_then(Value::as_str)
                        .map(String::from);
                    let pname = if prims.len() == 1 {
                        node_name.clone()
                    } else {
                        format!("{}_p{}", node_name, p_idx)
                    };
                    out_meshes.push(ImportedMesh {
                        name: pname,
                        material: mat_name,
                        vertices: verts,
                        faces,
                    });
                }
            }
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for ch in children.iter().rev() {
                if let Some(ci) = ch.as_u64() {
                    stack.push((ci as usize, world_mat));
                }
            }
        }
    }
    Ok(out_meshes)
}
