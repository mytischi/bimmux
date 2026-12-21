//! `bimmux-import`: Native Rust universal OBJ / STL / GLB / glTF / IFC -> Scene/BIM IR producer.
//!
//! Invocable directly as `bimmux-import read|inspect <file>` OR via git-style plugin dispatch
//! as `bimmux import read|inspect <file>`. Zero Python and zero `ifcopenshell` required.

mod ifc;
mod mesh;

use bimmux_ir::ir::serialize_ndjson;
use clap::{Args, Parser, Subcommand};
use ifc::{parse_ifc, IfcImportOptions};
use mesh::{attach_mesh_geometry, parse_gltf_glb, parse_obj, parse_stl, round4, sanitize_key, MeshStats};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "bimmux-import",
    version,
    about = "Native Rust universal OBJ / STL / GLB / glTF / IFC (ifc-lite) -> Scene/BIM IR producer."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Convert OBJ / STL / GLB / glTF / IFC to Scene/BIM IR JSON (or --ndjson)
    Read {
        #[command(flatten)]
        common: CommonArgs,

        /// Output IR file path (default: stdout)
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Emit streaming NDJSON (line 1 header envelope, subsequent lines one element object each)
        #[arg(long)]
        ndjson: bool,
    },

    /// Inspect file metadata, element counts, and bounding box without writing mesh blobs
    Inspect {
        #[command(flatten)]
        common: CommonArgs,
    },
}

#[derive(Args)]
struct CommonArgs {
    /// Path to .obj, .stl, .glb, .gltf, or .ifc file
    input: PathBuf,

    /// Output IR linear units (mm or m)
    #[arg(long, default_value = "mm")]
    units: String,

    /// Input file linear units (auto, mm, cm, m, in, ft)
    #[arg(long, default_value = "auto")]
    input_units: String,

    /// Source file vertical axis (auto, y, z)
    #[arg(long, default_value = "auto")]
    up_axis: String,

    /// Optional translation 'x,y,z' in output units
    #[arg(long)]
    offset: Option<String>,

    /// Revit BuiltInCategory for OBJ/STL/GLB meshes
    #[arg(long, default_value = "OST_GenericModel")]
    category: String,

    /// Default Revit level name for IFC elements without storey
    #[arg(long, default_value = "Level 1")]
    level: String,

    /// Override IR source.id
    #[arg(long)]
    source_id: Option<String>,

    /// Comma-separated IFC classes to include (e.g. IfcWall,IfcSlab)
    #[arg(long)]
    classes: Option<String>,

    /// Import IFC elements strictly as tessellated meshes
    #[arg(long)]
    mesh_only: bool,

    /// Emit IR 'level' elements from IfcBuildingStorey
    #[arg(long)]
    include_levels: bool,

    /// Also copy IFC Pset_* keys directly into Revit parameters
    #[arg(long)]
    psets_to_params: bool,

    /// Emit native loadable component_family (.rfa) instead of direct_shape
    #[arg(long)]
    as_family: bool,

    /// Merge all OBJ groups into a single DirectShape
    #[arg(long)]
    merge: bool,

    /// Directory for out-of-band .obj mesh blobs (default: <input_dir>/.bimmux/blobs)
    #[arg(long)]
    blobs_dir: Option<PathBuf>,

    /// Max faces to inline in JSON; larger meshes offload to .obj blobs (0=always offload, -1=always inline)
    #[arg(long, default_value_t = 2000)]
    inline_mesh_faces: i64,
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

fn parse_offset(raw: Option<&str>) -> Result<[f64; 3], String> {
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

fn build_ir_from_file(
    args: &CommonArgs,
    write_blobs: bool,
) -> Result<(Value, Value, MeshStats), String> {
    if args.units != "mm" && args.units != "m" {
        return Err(format!("Invalid --units '{}'; expected 'mm' or 'm'.", args.units));
    }
    if !args.input.exists() {
        return Err(format!("Input file not found: {}", args.input.display()));
    }
    let abs_path = fs::canonicalize(&args.input).unwrap_or_else(|_| args.input.clone());
    let clean_path = bimmux_ir::paths::clean_windows_path(&abs_path);
    let ext = clean_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let offset = parse_offset(args.offset.as_deref())?;
    let source_id = args.source_id.clone().unwrap_or_else(|| {
        format!(
            "import:{}",
            clean_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
        )
    });
    let blobs_dir = args.blobs_dir.clone().unwrap_or_else(|| {
        clean_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(".bimmux")
            .join("blobs")
    });
    let mut stats = MeshStats::default();

    let (elements, extra_meta) = if ext == "ifc" {
        let cls_filter: Option<HashSet<String>> = args.classes.as_deref().map(|s| {
            s.split(',')
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .collect()
        });
        parse_ifc(
            &clean_path,
            &IfcImportOptions {
                out_units: &args.units,
                offset,
                default_level: &args.level,
                class_filter: cls_filter.as_ref(),
                as_family: args.as_family,
                include_levels: args.include_levels,
                psets_to_params: args.psets_to_params,
                blobs_dir: &blobs_dir,
                inline_face_limit: args.inline_mesh_faces,
                write_blobs,
            },
            &mut stats,
        )?
    } else {
        let in_units = if args.input_units == "auto" {
            if ext == "glb" || ext == "gltf" {
                "m"
            } else {
                "mm"
            }
        } else {
            args.input_units.as_str()
        };
        let scale = unit_to_mm(in_units)? / if args.units == "m" { 1000.0 } else { 1.0 };
        let up_axis = if args.up_axis == "auto" {
            if ext == "glb" || ext == "gltf" {
                "y"
            } else {
                "z"
            }
        } else if args.up_axis == "y" || args.up_axis == "z" {
            args.up_axis.as_str()
        } else {
            return Err(format!(
                "Invalid --up-axis '{}'; expected auto, y, or z.",
                args.up_axis
            ));
        };

        let meshes = match ext.as_str() {
            "obj" => parse_obj(&clean_path, scale, up_axis, offset, args.merge)?,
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
            if args.as_family {
                el.insert("kind".into(), Value::String("component_family".into()));
                let fam: String = sanitize_key(&m.name).chars().take(60).collect();
                el.insert("family_name".into(), Value::String(fam));
            } else {
                el.insert("kind".into(), Value::String("direct_shape".into()));
            }
            el.insert("name".into(), Value::String(m.name.clone()));
            el.insert("category".into(), Value::String(args.category.clone()));
            attach_mesh_geometry(
                &mut el,
                &m.vertices,
                &m.faces,
                &blobs_dir,
                args.inline_mesh_faces,
                &mut stats,
                write_blobs,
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

    let ir_doc = json!({
        "schema_version": "0.1",
        "units": args.units,
        "coord_system": { "origin": "project_base" },
        "source": {
            "id": source_id,
            "tool": format!("bimmux-import ({})", ext),
            "file": clean_path.to_string_lossy(),
        },
        "elements": elements,
    });
    Ok((ir_doc, extra_meta, stats))
}

fn emit_text(text: &str, out: Option<&Path>) -> Result<(), String> {
    match out {
        Some(p) if p.as_os_str() != "-" => {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
            }
            fs::write(p, format!("{}\n", text)).map_err(|e| e.to_string())
        }
        _ => {
            let stdout = io::stdout();
            let mut lock = stdout.lock();
            writeln!(lock, "{}", text).map_err(|e| e.to_string())?;
            lock.flush().map_err(|e| e.to_string())
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.cmd {
        Cmd::Read {
            common,
            out,
            ndjson,
        } => {
            let (ir_doc, _, _) = build_ir_from_file(&common, true)?;
            if ndjson {
                let text = serialize_ndjson(&ir_doc)?;
                emit_text(text.trim_end(), out.as_deref())
            } else if out.as_deref().is_some_and(|p| p.as_os_str() != "-") {
                let pretty = serde_json::to_string_pretty(&ir_doc).map_err(|e| e.to_string())?;
                emit_text(&pretty, out.as_deref())
            } else {
                let compact = serde_json::to_string(&ir_doc).map_err(|e| e.to_string())?;
                emit_text(&compact, None)
            }
        }
        Cmd::Inspect { common } => {
            let (ir_doc, extra_meta, stats) = build_ir_from_file(&common, false)?;
            let els = ir_doc
                .get("elements")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
            for el in els {
                let k = el
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("other")
                    .to_string();
                *kinds.entry(k).or_insert(0) += 1;
            }
            let bbox = match (stats.bbox_min, stats.bbox_max) {
                (Some(mn), Some(mx)) => json!({
                    "min": [round4(mn[0]), round4(mn[1]), round4(mn[2])],
                    "max": [round4(mx[0]), round4(mx[1]), round4(mx[2])],
                }),
                _ => Value::Null,
            };
            let abs = fs::canonicalize(&common.input).unwrap_or_else(|_| common.input.clone());
            let clean = bimmux_ir::paths::clean_windows_path(&abs);
            let out_obj = json!({
                "ok": true,
                "file": clean.to_string_lossy(),
                "units": ir_doc["units"],
                "elements_count": els.len(),
                "kinds": kinds,
                "total_vertices": stats.total_vertices,
                "total_faces": stats.total_faces,
                "offloaded_blobs_count": stats.offloaded_blobs_count,
                "bbox": bbox,
                "meta": extra_meta,
            });
            let compact = serde_json::to_string(&out_obj).map_err(|e| e.to_string())?;
            emit_text(&compact, None)
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            println!(
                "{}",
                json!({
                    "ok": false,
                    "error": {
                        "code": "IMPORT_ERROR",
                        "message": msg,
                        "retryable": false,
                    }
                })
            );
            ExitCode::from(2)
        }
    }
}
