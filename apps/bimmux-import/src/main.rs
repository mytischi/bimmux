//! `bimmux-import`: Native Rust universal OBJ / STL / GLB / glTF / IFC -> Scene/BIM IR producer.
//!
//! Invocable directly as `bimmux-import read|inspect <file>` OR via git-style plugin dispatch
//! as `bimmux import read|inspect <file>`. Zero Python and zero `ifcopenshell` required.

use bimmux_import::{build_ir_from_file, round4, ImportFileOptions};
use bimmux_ir::ir::serialize_ndjson;
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use std::collections::BTreeMap;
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

impl CommonArgs {
    fn to_import_options(&self, write_blobs: bool) -> ImportFileOptions {
        ImportFileOptions {
            input: self.input.clone(),
            units: self.units.clone(),
            input_units: self.input_units.clone(),
            up_axis: self.up_axis.clone(),
            offset: self.offset.clone(),
            category: self.category.clone(),
            level: self.level.clone(),
            source_id: self.source_id.clone(),
            classes: self.classes.clone(),
            mesh_only: self.mesh_only,
            include_levels: self.include_levels,
            psets_to_params: self.psets_to_params,
            as_family: self.as_family,
            merge: self.merge,
            blobs_dir: self.blobs_dir.clone(),
            inline_mesh_faces: self.inline_mesh_faces,
            write_blobs,
            prebuilt_meshes_only: !write_blobs,
        }
    }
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

fn format_skipped_classes_summary(skipped_classes: &BTreeMap<String, usize>) -> String {
    skipped_classes
        .iter()
        .map(|(cls, cnt)| format!("{}={}", cls, cnt))
        .collect::<Vec<_>>()
        .join(", ")
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.cmd {
        Cmd::Read {
            common,
            out,
            ndjson,
        } => {
            let res = build_ir_from_file(&common.to_import_options(true))?;
            if res.ifc_stats.skipped_count > 0 {
                eprintln!(
                    "[bimmux-import] skipped {} IFC entity(ies): {}",
                    res.ifc_stats.skipped_count,
                    format_skipped_classes_summary(&res.ifc_stats.skipped_classes)
                );
            }
            if ndjson {
                let text = serialize_ndjson(&res.ir_doc)?;
                emit_text(text.trim_end(), out.as_deref())
            } else if out.as_deref().is_some_and(|p| p.as_os_str() != "-") {
                let pretty = serde_json::to_string_pretty(&res.ir_doc).map_err(|e| e.to_string())?;
                emit_text(&pretty, out.as_deref())
            } else {
                let compact = serde_json::to_string(&res.ir_doc).map_err(|e| e.to_string())?;
                emit_text(&compact, None)
            }
        }
        Cmd::Inspect { common } => {
            let res = build_ir_from_file(&common.to_import_options(false))?;
            let stats = res.mesh_stats;
            let els = res
                .ir_doc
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
                "units": res.ir_doc["units"],
                "elements_count": els.len(),
                "kinds": kinds,
                "total_vertices": stats.total_vertices,
                "total_faces": stats.total_faces,
                "offloaded_blobs_count": stats.offloaded_blobs_count,
                "bbox": bbox,
                "skipped_count": res.ifc_stats.skipped_count,
                "skipped_classes": res.ifc_stats.skipped_classes,
                "meta": res.extra_meta,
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
