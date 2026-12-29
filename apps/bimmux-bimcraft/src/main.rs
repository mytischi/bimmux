//! `bimmux-bimcraft`: First external Rust host plugin for bimmux (BIMCraft `.bimc` <-> Scene/BIM IR v0.4).
//!
//! Invocable directly as `bimmux-bimcraft read|write|init-map ...` OR transparently via
//! git-style plugin dispatch as `bimmux bimcraft read|write|init-map ...`.

mod annotations;
mod atomic_file;
mod bimcraft;
mod curtain;
mod curtain_source;
mod drawings;
mod guids;
mod json_mut;
mod railings;
mod ramps;
mod room_separators;
mod shafts;
mod symbols_2d;
mod toposolid;
mod verify;

use bimmux_ir::errors;
use clap::{Args, Parser, Subcommand};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "bimmux-bimcraft",
    version,
    about = "Read or write BIMCraft .bimc projects and Scene/BIM IR v0.4."
)]
struct Cli {
    /// Emit compact machine-readable JSON on stdout
    #[arg(long, global = true)]
    json: bool,

    #[command(flatten)]
    args: BimcraftArgs,
}

#[derive(Args)]
pub struct BimcraftArgs {
    #[command(subcommand)]
    pub action: BimcraftAction,
}

#[derive(Subcommand)]
pub enum BimcraftAction {
    /// Convert a BIMCraft .bimc project (ZIP or JSON) into Scene/BIM IR v0.4
    Read {
        /// Path to input .bimc (or .bimcraft) project file
        file: PathBuf,

        /// Optional studio family-map YAML/JSON file(s) (repeatable; extends auto-discovered .bimmux/family-map.yaml)
        #[arg(long = "map")]
        maps: Vec<PathBuf>,

        /// Disable auto-discovery of %BIMMUX_FAMILY_MAP% and .bimmux/family-map.yaml
        #[arg(long)]
        no_auto_map: bool,

        /// Output coordinate origin: internal (default) or project_base
        #[arg(long, default_value = "internal")]
        origin: String,

        /// Optional comma-separated BIMCraft element IDs to export (e.g. from selection)
        #[arg(long)]
        only_ids: Option<String>,

        /// Emit streaming NDJSON instead of a single JSON document
        #[arg(long)]
        ndjson: bool,

        /// Include unplaced/unused BIMCraft families in family_definitions[]
        #[arg(long)]
        include_unused_families: bool,

        /// Include 2D drawings and annotation types (emits Scene/BIM IR v0.4)
        #[arg(long)]
        drawings: bool,

        /// Optional output file path (defaults to stdout)
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Verify IR geometry against BIMCraft's own GLB export (exits 2 on mismatch or missing reference)
        #[arg(long)]
        verify: bool,

        /// Path to an existing BIMCraft .glb export for --verify (implies --verify; if omitted, auto-runs bimcraft-cli when found)
        #[arg(long)]
        verify_glb: Option<PathBuf>,

        /// Bounding box tolerance in mm for --verify (default 1.0)
        #[arg(long, default_value_t = verify::DEFAULT_BBOX_TOL_MM)]
        verify_bbox_tol_mm: f64,

        /// Closed-body volume tolerance in percent for --verify (default 0.5)
        #[arg(long, default_value_t = verify::DEFAULT_VOL_TOL_PCT)]
        verify_vol_tol_pct: f64,

        /// Optional path to bimcraft-cli executable used to generate a temporary GLB for --verify
        #[arg(long)]
        bimcraft_cli: Option<PathBuf>,
    },

    /// Seed a starter Tier 1 family_map.yaml from a studio Revit families.csv index
    InitMap {
        /// Path to studio families.csv (columns: id, path, title, category, revit_ver)
        #[arg(long)]
        csv: PathBuf,

        /// Destination family_map.yaml path
        #[arg(short, long)]
        out: PathBuf,

        /// Target Revit version column filter in families.csv (e.g. 2024, 2026)
        #[arg(long, default_value = "2026")]
        revit_ver: String,

        /// Optional library root directory (defaults to parent of _index/ folder)
        #[arg(long)]
        library_root: Option<String>,
    },

    /// Convert Scene/BIM IR (from bimmux pull / stdin / file) into a BIMCraft .bimc project with read-only sync_key & revit_unique_id
    Write {
        /// Destination .bimc file path
        out: PathBuf,

        /// Input Scene/BIM IR JSON file or '-' for stdin (defaults to stdin)
        input: Option<PathBuf>,

        /// Optional existing .bimc project to merge Revit edits into (preserving native families, views, and sheets)
        #[arg(long)]
        base: Option<PathBuf>,

        /// Write uncompressed plain JSON instead of BIMCraft ZIP container
        #[arg(long)]
        plain_json: bool,

        /// Optional project name when creating a new .bimc file
        #[arg(long)]
        name: Option<String>,

        /// Skip writing annotations[].write_parameters into BIMCraft element parameters
        #[arg(long)]
        no_annotations: bool,

        /// Prune sidecar-tracked drawing records absent from a complete IR v0.4 drawings payload
        #[arg(long)]
        prune_drawings: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let env_json = std::env::var("BIMMUX_JSON").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let json_mode = cli.json || env_json || !std::io::stdout().is_terminal();

    let code = match bimcraft::run_bimcraft(&cli.args, json_mode) {
        Ok(c) => c,
        Err(err) => {
            errors::record_cli_error("bimcraft", &err);
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string(&err.to_json_envelope())
                        .unwrap_or_else(|_| r#"{"ok":false}"#.to_string())
                );
            } else {
                err.print_human();
            }
            err.exit_code
        }
    };
    ExitCode::from(code)
}
