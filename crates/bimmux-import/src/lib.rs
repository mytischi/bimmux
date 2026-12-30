//! Pure-Rust universal OBJ / STL / GLB / glTF / IFC (via `ifc-lite`) -> Scene/BIM IR importer library.
//!
//! Shared by both the `bimmux-import` CLI binary (`apps/bimmux-import`) and the in-process
//! Cockpit pipeline (`cockpit/src-tauri`).

pub mod ifc;
pub mod mesh;

pub use ifc::{
    decode_ifc_bytes, parse_ifc, parse_ifc_full, IfcBasepointInfo, IfcImportOptions,
    IfcParseOutput, IfcParseStats,
};
pub use mesh::{
    attach_mesh_geometry, parse_gltf_glb, parse_obj, parse_stl, round4, sanitize_key,
    ImportedMesh, MeshStats,
};

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// High-level options for importing any supported 3D/BIM file (`.ifc`, `.obj`, `.stl`, `.glb`, `.gltf`)
/// into a Scene/BIM IR JSON document.
#[derive(Debug, Clone)]
pub struct ImportFileOptions {
    pub input: PathBuf,
    pub units: String,
    pub input_units: String,
    pub up_axis: String,
    pub offset: Option<String>,
    pub category: String,
    pub level: String,
    pub source_id: Option<String>,
    pub classes: Option<String>,
    pub mesh_only: bool,
    pub include_levels: bool,
    pub psets_to_params: bool,
    pub as_family: bool,
    pub merge: bool,
    pub blobs_dir: Option<PathBuf>,
    pub inline_mesh_faces: i64,
    pub write_blobs: bool,
    /// When `true`, IFC geometry stays in typed `prebuilt_meshes` instead of allocating millions
    /// of `serde_json::Value` vertex/face arrays inside `ir_doc` (massive speedup for Cockpit).
    pub prebuilt_meshes_only: bool,
}

impl ImportFileOptions {
    /// Sensible defaults for in-process Cockpit IFC/3D ingestion (no `.bimmux/` folders next to
    /// the source file, levels + Psets enabled, typed multi-material `prebuilt_meshes` fast path).
    pub fn for_cockpit(input: PathBuf, cache_blobs_dir: PathBuf) -> Self {
        Self {
            input,
            units: "mm".to_string(),
            input_units: "auto".to_string(),
            up_axis: "auto".to_string(),
            offset: None,
            category: "OST_GenericModel".to_string(),
            level: "Level 1".to_string(),
            source_id: None,
            classes: None,
            mesh_only: false,
            include_levels: true,
            psets_to_params: true,
            as_family: false,
            merge: false,
            blobs_dir: Some(cache_blobs_dir),
            inline_mesh_faces: -1,
            write_blobs: false,
            prebuilt_meshes_only: true,
        }
    }
}

/// Output bundle returned by [`build_ir_from_file`].
#[derive(Debug, Clone)]
pub struct ImportFileResult {
    pub ir_doc: Value,
    pub extra_meta: Value,
    pub mesh_stats: MeshStats,
    pub ifc_stats: IfcParseStats,
    /// Typed multi-material meshes + precomputed summaries (populated on IFC Cockpit fast path).
    pub prebuilt_meshes: Option<bimmux_geom::PrebuiltMeshMap>,
    /// Extracted IFC model basepoint & optional georeferencing metadata.
    pub basepoint: Option<IfcBasepointInfo>,
    /// SHA-256 hex digest of the raw source file bytes (when computed during ingestion).
    pub file_sha256: Option<String>,
}

fn unit_to_mm(u: &str) -> Result<f64, String> {
    match u {
        "mm" => Ok(1.0),
        "cm" => Ok(10.0),
        "m" => Ok(1000.0),
        "in" => Ok(25.4),
        "ft" => Ok(304.8),
        other => Err(format!(
            "Unsupported --input-units '{}'; expected auto, mm, cm, m, in, or ft.",
            other
        )),
    }
}

pub fn parse_offset(raw: Option<&str>) -> Result<[f64; 3], String> {
    let Some(spec) = raw.filter(|s| !s.trim().is_empty()) else {
        return Ok([0.0, 0.0, 0.0]);
    };
    let parts: Vec<f64> = spec
        .split(',')
        .map(|p| {
            p.trim()
                .parse::<f64>()
                .map_err(|_| "--offset must be 'x,y,z' in output units.".to_string())
        })
        .collect::<Result<_, _>>()?;
    if parts.len() != 3 {
        return Err("--offset must be 'x,y,z' in output units.".to_string());
    }
    Ok([parts[0], parts[1], parts[2]])
}

/// Parse an `.ifc`, `.obj`, `.stl`, `.glb`, or `.gltf` file into a Scene/BIM IR JSON document.
pub fn build_ir_from_file(opts: &ImportFileOptions) -> Result<ImportFileResult, String> {
    if opts.units != "mm" && opts.units != "m" {
        return Err(format!(
            "Invalid --units '{}'; expected 'mm' or 'm'.",
            opts.units
        ));
    }
    if !opts.input.exists() {
        return Err(format!("Input file not found: {}", opts.input.display()));
    }
    let abs_path = fs::canonicalize(&opts.input).unwrap_or_else(|_| opts.input.clone());
    let clean_path = bimmux_ir::paths::clean_windows_path(&abs_path);
    let ext = clean_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let offset = parse_offset(opts.offset.as_deref())?;
    let source_id = opts.source_id.clone().unwrap_or_else(|| {
        format!(
            "import:{}",
            clean_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
        )
    });
    let blobs_dir = opts.blobs_dir.clone().unwrap_or_else(|| {
        clean_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(".bimmux")
            .join("blobs")
    });
    let mut mesh_stats = MeshStats::default();
    let mut ifc_stats = IfcParseStats::default();
    let mut prebuilt_meshes: Option<bimmux_geom::PrebuiltMeshMap> = None;
    let mut basepoint: Option<IfcBasepointInfo> = None;
    let mut file_sha256: Option<String> = None;

    let (elements, extra_meta) = if ext == "ifc" {
        let cls_filter: Option<HashSet<String>> = opts.classes.as_deref().map(|s| {
            s.split(',')
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .collect()
        });
        let out = parse_ifc_full(
            &clean_path,
            &IfcImportOptions {
                out_units: &opts.units,
                offset,
                default_level: &opts.level,
                class_filter: cls_filter.as_ref(),
                as_family: opts.as_family,
                include_levels: opts.include_levels,
                psets_to_params: opts.psets_to_params,
                blobs_dir: &blobs_dir,
                inline_face_limit: opts.inline_mesh_faces,
                write_blobs: opts.write_blobs,
                prebuilt_meshes_only: opts.prebuilt_meshes_only,
            },
            &mut mesh_stats,
        )?;
        ifc_stats = out.stats;
        prebuilt_meshes = out.prebuilt_meshes;
        basepoint = Some(out.basepoint);
        file_sha256 = Some(out.file_sha256);
        (out.elements, out.meta)
    } else {
        let in_units = if opts.input_units == "auto" {
            if ext == "glb" || ext == "gltf" {
                "m"
            } else {
                "mm"
            }
        } else {
            opts.input_units.as_str()
        };
        let scale = unit_to_mm(in_units)? / if opts.units == "m" { 1000.0 } else { 1.0 };
        let up_axis = if opts.up_axis == "auto" {
            if ext == "glb" || ext == "gltf" {
                "y"
            } else {
                "z"
            }
        } else if opts.up_axis == "y" || opts.up_axis == "z" {
            opts.up_axis.as_str()
        } else {
            return Err(format!(
                "Invalid --up-axis '{}'; expected auto, y, or z.",
                opts.up_axis
            ));
        };

        let meshes = match ext.as_str() {
            "obj" => parse_obj(&clean_path, scale, up_axis, offset, opts.merge)?,
            "stl" => parse_stl(&clean_path, scale, up_axis, offset)?,
            "glb" | "gltf" => parse_gltf_glb(&clean_path, scale, up_axis, offset)?,
            _ => {
                return Err(format!(
                    "Unsupported file format '.{}'. Supported: .obj, .stl, .glb, .gltf, .ifc",
                    ext
                ))
            }
        };

        let stem = clean_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("import");
        let mut elements = Vec::with_capacity(meshes.len());
        let mut seen: HashSet<String> = HashSet::new();
        for (idx, m) in meshes.iter().enumerate() {
            let base = sanitize_key(&format!("import:{}/{}", stem, m.name));
            let sk = if seen.insert(base.clone()) {
                base
            } else {
                let s = format!("{}_{}", base, idx);
                seen.insert(s.clone());
                s
            };
            let mut el = Map::new();
            el.insert("sync_key".into(), Value::String(sk));
            if opts.as_family {
                el.insert("kind".into(), Value::String("component_family".into()));
                let fam: String = sanitize_key(&m.name).chars().take(60).collect();
                el.insert("family_name".into(), Value::String(fam));
            } else {
                el.insert("kind".into(), Value::String("direct_shape".into()));
            }
            el.insert("name".into(), Value::String(m.name.clone()));
            el.insert("category".into(), Value::String(opts.category.clone()));
            attach_mesh_geometry(
                &mut el,
                &m.vertices,
                &m.faces,
                &blobs_dir,
                opts.inline_mesh_faces,
                &mut mesh_stats,
                opts.write_blobs,
            )?;
            if let Some(ref mat) = m.material {
                el.insert("material".into(), Value::String(mat.clone()));
            }
            elements.push(Value::Object(el));
        }

        let meta = json!({
            "format": ext,
            "input_units": in_units,
            "up_axis": up_axis,
            "mesh_count": meshes.len(),
        });
        (elements, meta)
    };

    let mut ir_doc = json!({
        "schema_version": "0.1",
        "units": opts.units,
        "coord_system": { "origin": "project_base" },
        "source": {
            "id": source_id,
            "tool": format!("bimmux-import ({})", ext),
            "version": env!("CARGO_PKG_VERSION"),
            "file": clean_path.to_string_lossy(),
        },
        "elements": elements,
    });
    if ifc_stats.skipped_count > 0 {
        let class_summary: Vec<String> = ifc_stats
            .skipped_classes
            .iter()
            .map(|(cls, cnt)| format!("{}={}", cls, cnt))
            .collect();
        if let Some(root) = ir_doc.as_object_mut() {
            root.insert(
                "diagnostics".into(),
                json!([{
                    "filter": "bimmux-import",
                    "level": "warn",
                    "code": "IFC_SKIPPED_CLASSES",
                    "message": format!(
                        "Skipped {} IFC entity(ies): {}",
                        ifc_stats.skipped_count,
                        class_summary.join(", ")
                    ),
                    "metrics": {
                        "skipped_count": ifc_stats.skipped_count,
                        "skipped_classes": &ifc_stats.skipped_classes,
                    }
                }]),
            );
        }
    }
    Ok(ImportFileResult {
        ir_doc,
        extra_meta,
        mesh_stats,
        ifc_stats,
        prebuilt_meshes,
        basepoint,
        file_sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::{build_ir_from_file, ImportFileOptions};

    #[test]
    fn import_file_emits_source_version() {
        let tmp = std::env::temp_dir().join(format!("bimmux_import_ver_{}.obj", std::process::id()));
        let blobs = std::env::temp_dir().join(format!("bimmux_import_ver_blobs_{}", std::process::id()));
        let obj = "o Box\nv 0 0 0\nv 1000 0 0\nv 1000 1000 0\nv 0 1000 0\nf 1 2 3\nf 1 3 4\n";
        std::fs::write(&tmp, obj).unwrap();
        let res = build_ir_from_file(&ImportFileOptions::for_cockpit(tmp.clone(), blobs)).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(res.ir_doc["source"]["tool"], "bimmux-import (obj)");
        assert_eq!(res.ir_doc["source"]["version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn arc190_build_ir_from_ifc_surfaces_skipped_classes_in_extra_meta_and_diagnostics() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition'),'2;1');
FILE_NAME('ext_spatial.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'Proj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#21=IFCLOCALPLACEMENT($,#11);
#50=IFCEXTERNALSPATIALELEMENT('0000000000000000000050',$,'ExtSpace',$,$,#21,$,'Ext',.EXTERNAL.);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join(format!(
            "bimmux_import_lib_skip_{}.ifc",
            std::process::id()
        ));
        let blobs = std::env::temp_dir().join(format!(
            "bimmux_import_lib_skip_blobs_{}",
            std::process::id()
        ));
        std::fs::write(&tmp, ifc_step).unwrap();
        let res = build_ir_from_file(&ImportFileOptions::for_cockpit(tmp.clone(), blobs)).unwrap();
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(res.ifc_stats.skipped_count, 1);
        assert_eq!(
            res.ifc_stats.skipped_classes.get("IfcExternalSpatialElement").copied(),
            Some(1)
        );
        assert_eq!(res.extra_meta["skipped_count"], 1);
        assert_eq!(res.extra_meta["skipped_classes"]["IfcExternalSpatialElement"], 1);
        let diags = res.ir_doc["diagnostics"].as_array().unwrap();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0]["code"], "IFC_SKIPPED_CLASSES");
        assert_eq!(diags[0]["metrics"]["skipped_count"], 1);
    }
}
