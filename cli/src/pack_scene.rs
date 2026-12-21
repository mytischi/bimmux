//! CLI entrypoint for `bimmux pack-scene` — delegates geometry compilation to `bimmux_geom::bpv1`.

use crate::cli_args::PackSceneArgs;
use bimmux_geom::bpv1::{pack_ir_to_bpv1, PackOptions};
use bimmux_ir::errors::{
    CliError, EXIT_INTERNAL, EXIT_VALIDATION_OR_DIFF as EXIT_INPUT_ERROR,
};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, IsTerminal, Read, Write};

pub fn run_pack_scene(args: &PackSceneArgs, json_mode: bool) -> Result<u8, CliError> {
    let raw_text = match args.input.as_deref() {
        Some(p) if p.as_os_str() != "-" => fs::read_to_string(p).map_err(|e| {
            CliError::new(
                EXIT_INPUT_ERROR,
                "PACK_READ_ERROR",
                format!("Failed reading IR file '{}': {}", p.display(), e),
            )
        })?,
        _ => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf).map_err(|e| {
                CliError::new(
                    EXIT_INPUT_ERROR,
                    "PACK_STDIN_ERROR",
                    format!("Failed reading IR from stdin: {}", e),
                )
            })?;
            buf
        }
    };

    let doc: Value = serde_json::from_str(&raw_text).map_err(|e| {
        CliError::new(
            EXIT_INPUT_ERROR,
            "INVALID_JSON",
            format!("Failed parsing IR JSON: {}", e),
        )
    })?;

    let opts = PackOptions {
        y_up: args.y_up,
        crease_deg: args.crease_deg,
        no_rebase: args.no_rebase,
        force_rebase: args.force_rebase,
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
