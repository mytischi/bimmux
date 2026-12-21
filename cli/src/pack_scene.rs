//! CLI entrypoint for `bimmux pack-scene` — compiles Scene/BIM IR into binary `BPV1`
//! (`bimmux_geom::bpv1`) or machine-readable viewer scene JSON (`--scene-json`).

use crate::cli_args::PackSceneArgs;
use crate::cmd_render::load_ir_source;
use bimmux_geom::bpv1::{pack_ir_to_bpv1, PackOptions};
use bimmux_geom::scene::{ir_to_viewer_scene, SceneOptions};
use bimmux_ir::errors::{
    CliError, EXIT_INTERNAL, EXIT_VALIDATION_OR_DIFF as EXIT_INPUT_ERROR,
};
use bimmux_viewer::run_in_process_clash;
use serde_json::json;
use std::fs;
use std::io::{self, IsTerminal, Write};

pub fn run_pack_scene(args: &PackSceneArgs, json_mode: bool) -> Result<u8, CliError> {
    let source = args
        .input
        .as_deref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "-".to_string());
    let doc = load_ir_source(&source, args.family_map.as_deref())?;

    if args.scene_json {
        let mode_norm = args.mode.trim().to_ascii_lowercase();
        if !matches!(
            mode_norm.as_str(),
            "auto" | "kind" | "annotations" | "diff" | "level"
        ) {
            return Err(CliError::new(
                EXIT_INPUT_ERROR,
                "INVALID_ARGUMENT",
                format!(
                    "Invalid --mode {:?}; expected one of: auto, kind, annotations, diff, level.",
                    args.mode
                ),
            ));
        }
        let compare_doc = match &args.compare {
            Some(p) => Some(load_ir_source(
                &p.to_string_lossy(),
                args.family_map.as_deref(),
            )?),
            None => None,
        };
        let base_doc = match &args.base {
            Some(p) => Some(load_ir_source(
                &p.to_string_lossy(),
                args.family_map.as_deref(),
            )?),
            None => None,
        };
        let clash_report = args
            .clash
            .then(|| run_in_process_clash(&doc, base_doc.as_ref(), args.no_joint_exclusions));
        let scene = ir_to_viewer_scene(
            &doc,
            compare_doc.as_ref(),
            clash_report.as_ref(),
            &SceneOptions {
                title: args.title.clone(),
                default_mode: (mode_norm != "auto").then_some(mode_norm),
                include_meshes: true,
                ..Default::default()
            },
        );
        let serialized = serde_json::to_string(&scene).unwrap_or_else(|_| "{}".to_string());
        if let Some(out_p) = args.out.as_deref().filter(|p| p.as_os_str() != "-") {
            if let Some(parent) = out_p.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)
                        .map_err(|e| CliError::new(EXIT_INTERNAL, "PACK_MKDIR_ERROR", e.to_string()))?;
                }
            }
            fs::write(out_p, format!("{}\n", serialized))
                .map_err(|e| CliError::new(EXIT_INTERNAL, "PACK_WRITE_ERROR", e.to_string()))?;
        } else {
            println!("{}", serialized);
        }
        return Ok(0);
    }

    let opts = PackOptions {
        y_up: args.y_up,
        crease_deg: args.crease_deg,
        no_rebase: args.no_rebase,
        force_rebase: args.force_rebase,
        ..Default::default()
    };
    let (bytes, stats) = pack_ir_to_bpv1(&doc, &opts)?;

    let write_stdout_binary = match args.out.as_deref() {
        Some(p) if p.as_os_str() == "-" => true,
        None => !io::stdout().is_terminal(),
        Some(_) => false,
    };

    if write_stdout_binary {
        let mut stdout = io::stdout().lock();
        stdout.write_all(&bytes).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "PACK_WRITE_ERROR",
                format!("Failed writing BPV1 binary stream to stdout: {}", e),
            )
        })?;
        stdout.flush().ok();
        return Ok(0);
    }

    let out_path = match args.out.as_deref() {
        Some(p) => p.to_path_buf(),
        None => match args.input.as_deref() {
            Some(inp) if inp.as_os_str() != "-" => inp.with_extension("bpv"),
            _ => {
                return Err(CliError::new(
                    EXIT_INPUT_ERROR,
                    "MISSING_OUTPUT_PATH",
                    "Provide --out <file.bpv> (or --out - to stream binary to stdout).",
                ));
            }
        },
    };

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                CliError::new(
                    EXIT_INTERNAL,
                    "PACK_MKDIR_ERROR",
                    format!(
                        "Failed creating output directory '{}': {}",
                        parent.display(),
                        e
                    ),
                )
            })?;
        }
    }
    fs::write(&out_path, &bytes).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "PACK_WRITE_ERROR",
            format!("Failed writing BPV1 file '{}': {}", out_path.display(), e),
        )
    })?;

    if json_mode {
        println!(
            "{}",
            json!({
                "ok": true,
                "format": "BPV1",
                "out": out_path.display().to_string(),
                "stats": stats,
            })
        );
    } else {
        println!(
            "Packed BPV1 -> {} ({} bytes | {} elements, {} meshes, {} tris, {} verts | up={} | {:.2} ms)",
            out_path.display(),
            stats.bytes,
            stats.elements,
            stats.meshes,
            stats.triangles,
            stats.vertices,
            stats.up_axis,
            stats.elapsed_ms
        );
    }

    Ok(0)
}
