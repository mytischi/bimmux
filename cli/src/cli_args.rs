//! Clap CLI argument definitions for `bimmux`.

use crate::update;
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "bimmux",
    version,
    about = "CLI bridge and BIM pipeline between 3D authoring tools and Autodesk Revit."
)]
pub struct Cli {
    /// Emit compact machine-readable JSON on stdout
    #[arg(long, global = true)]
    pub json: bool,

    /// Target Revit daemon: pid:<n>, <pid>, 2024, 2026, or revit:2026
    #[arg(long, global = true)]
    pub target: Option<String>,

    /// Require active Revit document title/path to match this substring or wildcard (aborts with DOC_MISMATCH otherwise)
    #[arg(long, global = true)]
    pub doc: Option<String>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// List discovered Revit daemon instances and live ping latency
    Targets,

    /// Diagnose local Revit installations, add-in manifests, live daemons, and adapters
    Doctor,

    /// Ensure Revit is running interactively with an initialized Bimmux daemon
    Up {
        /// Revit year version (2024, 2025, or 2026)
        #[arg(long, default_value = "2026")]
        revit: String,

        /// Optional .rvt file to open on startup
        #[arg(long)]
        file: Option<String>,

        /// Timeout in seconds waiting for daemon initialization
        #[arg(long, default_value_t = 90)]
        timeout: u64,

        /// Launch another Revit instance even if this version is already running
        #[arg(long)]
        allow_multiple: bool,
    },

    /// Fast background-thread liveness check (< 2 ms server latency)
    Ping,

    /// Query live Revit UI-thread session info and open documents
    Info {
        #[arg(long, default_value_t = 3000)]
        timeout_ms: u64,
        #[arg(long)]
        strict_ui: bool,
    },

    /// Manage read-only protection rules (%LOCALAPPDATA%\bimmux\guards.json) for production Revit models
    Guard {
        #[command(subcommand)]
        action: GuardAction,
    },

    /// Document helpers (new, open, save)
    Doc {
        #[command(subcommand)]
        action: DocAction,
    },

    /// Pull Revit catalog or Scene/BIM IR to stdout (or --out)
    Pull(PullArgs),

    /// Dry-run diff of Scene/BIM IR against Revit ExtensibleStorage tracking
    Plan {
        /// Scene/BIM IR file path or '-' for stdin
        input: Option<PathBuf>,

        /// Plan deletion of orphaned tracked elements belonging to source.id
        #[arg(long)]
        prune: bool,

        /// Allow falling back to default Revit types when requested type_name is absent
        #[arg(long)]
        fallback_types: bool,

        /// Exit with code 2 when plan contains changes or missing levels/types
        #[arg(long)]
        detailed_exitcode: bool,

        /// Optional family mapping profile(s) (repeatable YAML/JSON; extends auto-discovered .bimmux/family-map.yaml)
        #[arg(long = "map")]
        maps: Vec<PathBuf>,

        /// Disable auto-discovery of %BIMMUX_FAMILY_MAP% and .bimmux/family-map.yaml
        #[arg(long)]
        no_auto_map: bool,
    },

    /// Idempotently apply Scene/BIM IR to the active Revit document
    Apply {
        /// Scene/BIM IR file path or '-' for stdin
        input: Option<PathBuf>,

        /// Delete orphaned tracked elements belonging to source.id
        #[arg(long)]
        prune: bool,

        /// Allow falling back to default Revit types when requested type_name is absent
        #[arg(long)]
        fallback_types: bool,

        /// Skip writing annotations[].write_parameters into Revit parameters
        #[arg(long)]
        no_annotations: bool,

        /// Apply annotations[].color_rgb graphic overrides in the active Revit view
        #[arg(long)]
        colors: bool,

        /// Exit with code 5 if any element fails or falls back to mesh
        #[arg(long)]
        strict: bool,

        /// Optional family mapping profile(s) (repeatable YAML/JSON; extends auto-discovered .bimmux/family-map.yaml)
        #[arg(long = "map")]
        maps: Vec<PathBuf>,

        /// Disable auto-discovery of %BIMMUX_FAMILY_MAP% and .bimmux/family-map.yaml
        #[arg(long)]
        no_auto_map: bool,
    },

    /// Capture a PNG screenshot of a Revit 3D inspection view or the active view
    Capture(CaptureArgs),

    /// Batch export PDF, DWG, PNG/JPG/TIFF, Schedules CSV, IFC, and NWC (DiRoots ProSheets-class, read-only safe)
    Export(Box<ExportArgs>),

    /// Multithreaded 3D BIM clash detection (parry3d-f64 + rstar + rayon) on Scene IR, IFC, or live Revit + links -> JSON/CSV/HTML/BCF 2.1 or UNIX --filter IR
    Clash(Box<ClashArgs>),

    /// Compile Scene/BIM IR v0.1/v0.2 into zero-copy BPV1 binary meshes (rayon parallel + crease normals + RTE rebasing)
    PackScene(PackSceneArgs),

    /// View structured RPC/CLI audit logs (%LOCALAPPDATA%\bimmux\events.jsonl) or raw daemon.log
    Logs {
        /// Show last N matching entries
        #[arg(long, default_value_t = 40)]
        tail: usize,

        /// Filter to errors, warnings, and partial failures only
        #[arg(long)]
        errors: bool,

        /// Filter by RPC/command method name (e.g. apply, plan, batch_export, pull)
        #[arg(long)]
        method: Option<String>,

        /// Filter entries newer than a relative duration (e.g. 15m, 2h, 1d, 30s)
        #[arg(long)]
        since: Option<String>,

        /// Inspect raw %LOCALAPPDATA%\bimmux\daemon.log instead of structured events.jsonl
        #[arg(long)]
        daemon: bool,

        /// Truncate the selected log file
        #[arg(long)]
        clear: bool,
    },

    /// Watch a file (.bimc, .ir.json, .3dm, .py, .blend) and automatically sync changes to Revit on save
    Watch {
        /// File to watch (.bimc, .bimcraft, .ir.json, .3dm, .py, .blend)
        path: PathBuf,

        /// Optional shell command producing Scene/BIM IR JSON on stdout (if omitted, reads .bimc or IR directly)
        #[arg(long)]
        cmd: Option<String>,

        /// Automatically run apply instead of plan on each change
        #[arg(long)]
        apply: bool,

        /// Prune orphaned elements during apply
        #[arg(long)]
        prune: bool,

        /// Allow fallback to default Revit types
        #[arg(long)]
        fallback_types: bool,

        /// Poll interval in milliseconds
        #[arg(long, default_value_t = 500)]
        interval_ms: u64,

        /// Optional family mapping profile(s) (repeatable YAML/JSON)
        #[arg(long = "map")]
        maps: Vec<PathBuf>,

        /// Disable auto-discovery of %BIMMUX_FAMILY_MAP% and .bimmux/family-map.yaml
        #[arg(long)]
        no_auto_map: bool,

        /// Also write the latest Scene/BIM IR JSON to this path on every sync (for bimmux-view --watch lockstep)
        #[arg(long)]
        emit_ir: Option<PathBuf>,

        /// Emit IR (and optional family map) on save without connecting to Revit
        #[arg(long)]
        emit_only: bool,

        /// Additional file(s) to watch alongside the primary input (e.g. .bimmux/family-map.yaml, params.json)
        #[arg(long = "also")]
        also: Vec<PathBuf>,

        /// Run a single sync pass immediately and exit (useful for scripts and automated checks)
        #[arg(long)]
        once: bool,
    },

    /// Compute honest 3-tier architectural & BIM quantities/metrics (ISO 9836 / IPMS default preset or .bimmux/dashboard.yaml)
    Metrics(MetricsArgs),

    /// Manage .bimmux/ workspace configs (project.yaml, dashboard.yaml, issues.json)
    Project(ProjectArgs),

    /// Read or write BIMCraft .bimc projects and Scene/BIM IR v0.3
    Bimcraft(BimcraftArgs),

    /// Manage company-agnostic family mapping profiles (init from Revit/folder/CSV, check coverage, apply to IR)
    Map(MapArgs),

    /// Check for or install bimmux updates from GitHub Releases (or a local release ZIP)
    Update(update::UpdateArgs),

    /// Run zero-dependency stdio MCP JSON-RPC 2.0 server (4 compact tools: status, sync, inspect, export)
    Mcp,

    /// Interactive WebGPU/WebGL 3D viewer, offline zero-CDN HTML exporter, and headless screenshot engine
    View(Box<ViewArgs>),

    /// Git-style external plugin dispatch (`bimmux <tool> ...` -> `bimmux-<tool> ...`)
    #[command(external_subcommand)]
    External(Vec<String>),
}

#[derive(Args)]
pub struct PullArgs {
    /// Output project catalog (levels, types, family symbols, base point) instead of IR elements
    #[arg(long)]
    pub catalog: bool,

    /// Comma-separated categories: Levels,Grids,Walls,Floors,Toposolids,Columns,Beams,DirectShapes,FamilyInstances,Rooms,all
    #[arg(long)]
    pub categories: Option<String>,

    /// Export only elements tracked by Bimmux ExtensibleStorage
    #[arg(long)]
    pub tracked_only: bool,

    /// Include hosted wall inserts (windows, doors, openings) with 3D bounding boxes
    #[arg(long)]
    pub include_inserts: bool,

    /// Emit hosted wall inserts (windows, doors) as standalone family_instance elements
    #[arg(long)]
    pub inserts_as_instances: bool,

    /// Traverse RevitLinkInstance models and transform linked geometry into host coordinates
    #[arg(long)]
    pub include_links: bool,

    /// Include native Revit computed SI quantities (area_m2, volume_m3, length_m) for Tier-C metrics
    #[arg(long)]
    pub quantities: bool,

    /// Comma-separated extra Revit parameter names to include on pulled elements
    #[arg(long)]
    pub params: Option<String>,

    /// Emit Scene/BIM IR as streaming NDJSON (line 1 header envelope + one element JSON object per line)
    #[arg(long)]
    pub ndjson: bool,

    /// Output linear units (mm or m)
    #[arg(long, default_value = "mm")]
    pub units: String,

    /// Coordinate origin (project_base, internal, survey)
    #[arg(long, default_value = "project_base")]
    pub origin: String,

    /// Optional output file path (defaults to stdout)
    #[arg(short, long)]
    pub out: Option<PathBuf>,
}

#[derive(Args)]
pub struct CaptureArgs {
    /// Destination PNG file path
    #[arg(short, long)]
    pub out: PathBuf,

    /// View preset: iso3d (SE), iso3d_ne, iso3d_sw, iso3d_nw, top, front, east, active, named
    #[arg(long, default_value = "iso3d")]
    pub view: String,

    /// Existing view name (when --view named) or custom 3D view name
    #[arg(long)]
    pub view_name: Option<String>,

    /// Output image width in pixels (320..4096)
    #[arg(long, default_value_t = 1600)]
    pub width: u32,

    /// Display style: shaded, hidden_line, consistent, realistic, wireframe
    #[arg(long, default_value = "shaded")]
    pub style: String,

    /// Detail level: coarse, medium, fine
    #[arg(long, default_value = "fine")]
    pub detail: String,

    /// Comma-separated sync_key list to tightly frame with a SectionBox
    #[arg(long)]
    pub sync_keys: Option<String>,

    /// SectionBox padding around framed elements in millimeters
    #[arg(long, default_value_t = 1500.0)]
    pub padding_mm: f64,

    /// Disable automatic SectionBox framing
    #[arg(long)]
    pub no_section_box: bool,

    /// Frame all model elements instead of only bimmux-tracked elements
    #[arg(long)]
    pub all_elements: bool,
}

#[derive(Args)]
pub struct ExportArgs {
    /// List available View/Sheet Sets, DWG Export Setups, sheets (with TitleBlock paper size), views, and schedules
    #[arg(long)]
    pub list: bool,

    /// Optional YAML or JSON export profile/preset (CLI flags override profile fields)
    #[arg(short, long)]
    pub profile: Option<PathBuf>,

    /// Output directory (supports {YYYY-MM-DD}, {Document}, {Project Number} tokens)
    #[arg(short, long)]
    pub out: Option<PathBuf>,

    /// Dry-run preview: resolve targets, file names, paper sizes, and naming collisions without writing files
    #[arg(long)]
    pub plan: bool,

    /// Selection scope: sheets, views, schedules, or all
    #[arg(long)]
    pub kind: Option<String>,

    /// Filter by Revit View/Sheet Set name
    #[arg(long)]
    pub view_set: Option<String>,

    /// Parametric filter expression (repeatable): e.g. "Sheet Number~A-*", "AppearsInSheetList=true", "View Type!=ThreeD"
    #[arg(long = "where")]
    pub where_clauses: Vec<String>,

    /// Natural sort key (default: "Sheet Number" for sheets, "View Name" for views)
    #[arg(long)]
    pub sort_by: Option<String>,

    /// Also include sheets/views from loaded linked Revit models (RevitLinkInstance)
    #[arg(long)]
    pub include_links: bool,

    /// Comma-separated output formats: pdf,dwg,png,jpg,tiff,csv,ifc,nwc,dwf
    #[arg(long)]
    pub formats: Option<String>,

    /// Also emit a combined multi-page PDF album alongside separate PDFs
    #[arg(long)]
    pub combine: bool,

    /// Emit ONLY a combined multi-page PDF (no individual sheet PDFs)
    #[arg(long)]
    pub combine_only: bool,

    /// Combine PDFs into one album per distinct parameter value (e.g. "ADSK_Штамп Раздел проекта")
    #[arg(long)]
    pub combine_by: Option<String>,

    /// File naming template: e.g. "{Project Number}_{Sheet Number}_{Sheet Name}"
    #[arg(long)]
    pub naming: Option<String>,

    /// Subfolder routing template: e.g. "{Format}" or "{Format}/{ADSK_Раздел}"
    #[arg(long)]
    pub folder_by: Option<String>,

    /// Transliterate Cyrillic characters in generated folder/file names
    #[arg(long)]
    pub translit: bool,

    /// Predefined Revit DWG Export Setup name
    #[arg(long)]
    pub dwg_setup: Option<String>,

    /// Disable MergedViews on DWG export (keep separate XREF DWGs)
    #[arg(long)]
    pub no_merge_dwg: bool,

    /// Keep Revit .pcp plotter files after DWG export (cleaned up by default)
    #[arg(long)]
    pub keep_pcp: bool,

    /// PDF color depth: color, grayscale, bw
    #[arg(long)]
    pub color: Option<String>,

    /// Package the output directory into a .zip archive
    #[arg(long)]
    pub zip: bool,

    /// Skip writing release_manifest.json
    #[arg(long)]
    pub no_manifest: bool,

    /// Optional 3D view name for IFC export filtering
    #[arg(long)]
    pub ifc_view: Option<String>,

    /// IFC schema version: IFC4, IFC4DTV, IFC2x3
    #[arg(long)]
    pub ifc_version: Option<String>,

    /// Optional 3D view name for Navisworks NWC export
    #[arg(long)]
    pub nwc_view: Option<String>,
}

#[derive(Args)]
pub struct ClashArgs {
    /// Offline Scene/BIM IR JSON file path or '-' for stdin (omit when using --revit or --set-a/--set-b)
    pub input: Option<PathBuf>,

    /// UNIX filter mode: read Scene/BIM IR, inject clash annotations[] & diagnostics[], and emit enriched IR JSON to stdout
    #[arg(long)]
    pub filter: bool,

    /// Pull live triangulated world-space geometry from Revit (read-only safe, supports linked models)
    #[arg(long)]
    pub revit: bool,

    /// Exclude RevitLinkInstance models when running with --revit
    #[arg(long)]
    pub no_links: bool,

    /// Only check bimmux-tracked elements when running with --revit
    #[arg(long)]
    pub tracked_only: bool,

    /// Comma-separated Revit categories to include (e.g. Walls,Floors,Columns,Beams,MEP)
    #[arg(long)]
    pub categories: Option<String>,

    /// Optional comma-separated sync_key filter when running with --revit
    #[arg(long)]
    pub sync_keys: Option<String>,

    /// First Scene/BIM IR file for cross-model clash checking (e.g. AR.ir.json)
    #[arg(long)]
    pub set_a: Option<PathBuf>,

    /// Second Scene/BIM IR file for cross-model clash checking (e.g. KR.ir.json)
    #[arg(long)]
    pub set_b: Option<PathBuf>,

    /// Frozen base Scene/BIM IR JSON scene for fast O(log N) incremental spawn clash checking
    #[arg(long)]
    pub base: Option<PathBuf>,

    /// Explicit incremental spawn clash checking mode (requires --base)
    #[arg(long)]
    pub incremental: bool,

    /// Disable smart architectural/structural/MEP construction joint exclusions
    #[arg(long)]
    pub no_joint_exclusions: bool,

    /// Optional YAML or JSON multi-discipline clash matrix file
    #[arg(short, long)]
    pub matrix: Option<PathBuf>,

    /// Optional Revit catalog JSON (from 'bimmux pull --catalog') for real wall/slab/column/beam dimensions in offline IR clash runs
    #[arg(long)]
    pub catalog: Option<PathBuf>,

    /// Clash mode when --matrix is omitted: hard, clearance, duplicate, or all
    #[arg(long)]
    pub mode: Option<String>,

    /// Hard clash penetration tolerance in millimeters (default: 5.0)
    #[arg(long, default_value_t = 5.0)]
    pub tolerance_mm: f64,

    /// Soft/clearance clash minimum distance threshold in millimeters (default: 0.0 = off)
    #[arg(long, default_value_t = 0.0)]
    pub clearance_mm: f64,

    /// 3D spatial clustering radius in millimeters (default: 1500.0)
    #[arg(long, default_value_t = 1500.0)]
    pub cluster_radius_mm: f64,

    /// Include Revit JoinGeometry element pairs instead of filtering them out
    #[arg(long)]
    pub include_joined: bool,

    /// Export standard buildingSMART BCF 2.1 archive (.bcfzip)
    #[arg(long)]
    pub bcf: Option<PathBuf>,

    /// Export standalone interactive HTML clash report (.html)
    #[arg(long)]
    pub html: Option<PathBuf>,

    /// Export CSV clash table (.csv)
    #[arg(long)]
    pub csv: Option<PathBuf>,

    /// Optional directory to capture Revit 3D screenshots for top clash clusters (embeds into BCF!)
    #[arg(long)]
    pub capture_dir: Option<PathBuf>,

    /// Maximum number of top clusters to capture screenshots for (default: 5)
    #[arg(long, default_value_t = 5)]
    pub capture_limit: usize,

    /// Exit with code 2 if one or more blocking clashes are detected
    #[arg(long)]
    pub fail_on_clash: bool,
}

#[derive(Subcommand)]
pub enum GuardAction {
    /// Show active read-only protection rules
    Status,
    /// Lock a document pattern, Revit PID, or Revit version against mutating RPCs
    Lock {
        #[arg(long = "doc-pattern")]
        doc_pattern: Option<String>,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long)]
        revit: Option<String>,
    },
    /// Remove a read-only protection rule
    Unlock {
        #[arg(long = "doc-pattern")]
        doc_pattern: Option<String>,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long)]
        revit: Option<String>,
        /// Clear all read-only guard rules
        #[arg(long)]
        all: bool,
    },
}

#[derive(Subcommand)]
pub enum DocAction {
    /// Create a new Revit project from template, save it to disk, and activate it
    New {
        #[arg(long)]
        save: PathBuf,
        #[arg(long)]
        template: Option<PathBuf>,
    },
    /// Open and activate an existing .rvt file in Revit
    Open { path: PathBuf },
    /// Save the active Revit document (optionally SaveAs to --path)
    Save {
        #[arg(long)]
        path: Option<PathBuf>,
    },
}

#[derive(Args)]
pub struct PackSceneArgs {
    /// Input Scene/BIM IR JSON file path, or '-' to read from stdin
    pub input: Option<PathBuf>,

    /// Output .bpv file path, or '-' to write raw BPV1 binary stream directly to stdout
    #[arg(short, long)]
    pub out: Option<PathBuf>,

    /// Convert Z-up BIM coordinates to right-handed Y-up (x, z, -y) for WebGPU renderers (@ifc-lite/renderer/core)
    #[arg(long)]
    pub y_up: bool,

    /// Crease angle threshold in degrees for sharp vs smooth vertex normals (default: 32.0)
    #[arg(long, default_value_t = 32.0)]
    pub crease_deg: f32,

    /// Disable automatic f64 -> f32 centroid origin rebasing for far survey coordinates
    #[arg(long)]
    pub no_rebase: bool,

    /// Always rebase vertex coordinates around the model centroid in f64
    #[arg(long)]
    pub force_rebase: bool,
}

#[derive(Args)]
pub struct BimcraftArgs {
    #[command(subcommand)]
    pub action: BimcraftAction,
}

#[derive(Subcommand)]
pub enum BimcraftAction {
    /// Convert a BIMCraft .bimc project (ZIP or JSON) into Scene/BIM IR v0.3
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

        /// Optional output file path (defaults to stdout)
        #[arg(short, long)]
        out: Option<PathBuf>,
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
    },
}

#[derive(Args)]
pub struct MapArgs {
    #[command(subcommand)]
    pub action: MapAction,
}

#[derive(Subcommand)]
pub enum MapAction {
    /// Generate a starter family-map.v1.yaml from a live Revit session, saved catalog JSON, .rfa/.gsm folder, or CSV index
    Init {
        /// Destination YAML file path (e.g. .bimmux/family-map.yaml)
        #[arg(short, long)]
        out: PathBuf,

        /// Offline Revit catalog JSON produced by `bimmux pull --catalog`
        #[arg(long)]
        catalog: Option<PathBuf>,

        /// Local or network directory containing .rfa and/or .gsm family files
        #[arg(long)]
        dir: Option<PathBuf>,

        /// Studio families.csv index (columns: id, path, title, category, revit_ver)
        #[arg(long)]
        csv: Option<PathBuf>,

        /// Optional human-readable profile name
        #[arg(long)]
        name: Option<String>,

        /// Target Revit version tag (default: 2026)
        #[arg(long, default_value = "2026")]
        revit_ver: String,

        /// Optional library_root override when generating from --dir or --csv
        #[arg(long)]
        library_root: Option<String>,
    },

    /// Dry-run audit of family mapping rules against a .bimc or .ir.json file (and optional live Revit or catalog JSON)
    Check {
        /// Input .bimc, .bimcraft, or .ir.json file
        input: PathBuf,

        /// Family mapping profile(s) to check (repeatable; extends auto-discovered .bimmux/family-map.yaml)
        #[arg(long = "map")]
        maps: Vec<PathBuf>,

        /// Disable auto-discovery of %BIMMUX_FAMILY_MAP% and .bimmux/family-map.yaml
        #[arg(long)]
        no_auto_map: bool,

        /// Offline Revit catalog JSON to verify loaded families, types, and parameters
        #[arg(long)]
        catalog: Option<PathBuf>,

        /// Query live Revit session catalog to verify loaded families, types, and parameters
        #[arg(long)]
        live: bool,

        /// Exit with code 2 if any missing library files, unmapped params, or match_only gaps are found
        #[arg(long)]
        strict: bool,
    },

    /// Composable filter: apply family mapping cascade to Scene/BIM IR (or .bimc) and emit enriched IR JSON
    Apply {
        /// Input .ir.json, .bimc, or '-' for stdin
        input: Option<PathBuf>,

        /// Family mapping profile(s) to apply (repeatable)
        #[arg(long = "map")]
        maps: Vec<PathBuf>,

        /// Disable auto-discovery of %BIMMUX_FAMILY_MAP% and .bimmux/family-map.yaml
        #[arg(long)]
        no_auto_map: bool,

        /// Optional output IR JSON file (defaults to stdout)
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

#[derive(Args)]
pub struct MetricsArgs {
    /// Scene/BIM IR file path or '-' for stdin
    pub input: Option<PathBuf>,

    /// Additional dashboard/metric YAML spec file(s) (repeatable)
    #[arg(long = "spec")]
    pub specs: Vec<PathBuf>,

    /// Explicit workspace directory for .bimmux/project.yaml & dashboard.yaml discovery
    #[arg(long)]
    pub project: Option<PathBuf>,

    /// Built-in international preset: iso-9836 (default), envelope, volumes, qa
    #[arg(long)]
    pub preset: Option<String>,

    /// Compute only these comma-separated metric IDs
    #[arg(long)]
    pub only: Vec<String>,

    /// Previous Scene/BIM IR file to compute exact abs/% deltas against
    #[arg(long)]
    pub prev: Option<PathBuf>,

    /// Allow running external argv[] command metrics defined in dashboard.yaml (off by default)
    #[arg(long)]
    pub exec: bool,

    /// Unix filter mode: pass IR through to stdout with appended BIMMUX_METRICS_SUMMARY diagnostic
    #[arg(long)]
    pub filter: bool,

    /// Optional JSON report output path (useful alongside --filter)
    #[arg(long)]
    pub report: Option<PathBuf>,

    /// Default storey height (mm) for Z-slicing unlevelled SketchUp/direct_shape massing meshes
    #[arg(long)]
    pub story_height_mm: Option<f64>,

    /// Omit element_keys[] arrays from output for compact reports
    #[arg(long)]
    pub no_keys: bool,

    /// Exit with code 2 when any metric has status 'warn' or 'fail'
    #[arg(long)]
    pub fail_on: Option<String>,

    /// Optional output file path (defaults to stdout)
    #[arg(short, long)]
    pub out: Option<PathBuf>,
}

#[derive(Args)]
pub struct ProjectArgs {
    #[command(subcommand)]
    pub action: ProjectAction,
}

#[derive(Subcommand)]
pub enum ProjectAction {
    /// Discover and print .bimmux/project.yaml, dashboard.yaml, and issues count
    Show {
        /// Directory to search upward from (defaults to current working directory)
        #[arg(long)]
        dir: Option<PathBuf>,
    },

    /// Scaffold a clean .bimmux/ workspace (project.yaml, dashboard.yaml, issues.json)
    Init {
        /// Target project directory (defaults to current working directory)
        #[arg(long)]
        dir: Option<PathBuf>,

        /// Project display name (defaults to directory name)
        #[arg(long)]
        name: Option<String>,

        /// Primary source file (.bimc, .skp, .3dm, .ir.json)
        #[arg(long)]
        source: Option<String>,

        /// Default international metrics preset (iso-9836, envelope, volumes, qa)
        #[arg(long, default_value = "iso-9836")]
        preset: String,

        /// Overwrite existing .bimmux/project.yaml
        #[arg(long)]
        force: bool,
    },
}

#[derive(Args)]
pub struct ViewArgs {
    /// Path to Scene/BIM IR JSON, BIMCraft .bimc file, or '-' to read IR from stdin
    pub input: String,

    /// Optional family-map.v1.yaml profile when opening .bimc
    #[arg(long = "map")]
    pub family_map: Option<PathBuf>,

    /// Optional baseline IR JSON or .bimc file for 3D visual diff
    #[arg(long)]
    pub compare: Option<PathBuf>,

    /// Run bimmux clash automatically at startup against the input IR (and --base if supplied)
    #[arg(long)]
    pub clash: bool,

    /// Optional frozen base IR JSON scene for incremental clash checking
    #[arg(long)]
    pub base: Option<PathBuf>,

    /// Disable smart construction/MEP joint exclusions when running clash checks
    #[arg(long)]
    pub no_joint_exclusions: bool,

    /// Write self-contained zero-CDN offline HTML file instead of serving HTTP
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Emit compiled ViewerScenePayload JSON directly to stdout and exit
    #[arg(long)]
    pub scene_json: bool,

    /// Capture a headless WebGL PNG screenshot of the 3D scene and exit (requires Chrome/Edge/Chromium)
    #[arg(long)]
    pub screenshot: Option<PathBuf>,

    /// Camera preset for --screenshot (iso, iso_ne, iso_nw, iso_sw, top, plan, bottom, front, south, back, north, right, east, left, west)
    #[arg(long, default_value = "iso")]
    pub view: String,

    /// Screenshot viewport WxH in pixels (default: 1440x900)
    #[arg(long, default_value = "1440x900")]
    pub size: String,

    /// Use orthographic projection for --screenshot
    #[arg(long)]
    pub ortho: bool,

    /// Hide HUD panels in --screenshot for a clean viewport render
    #[arg(long)]
    pub hide_ui: bool,

    /// Color theme for --screenshot (dark or light)
    #[arg(long, default_value = "dark")]
    pub theme: String,

    /// Optional path to Chrome/Edge/Chromium executable for --screenshot
    #[arg(long)]
    pub browser_bin: Option<PathBuf>,

    /// Custom viewer title
    #[arg(long)]
    pub title: Option<String>,

    /// Initial 3D color mode (auto, kind, annotations, diff, level)
    #[arg(long, default_value = "auto")]
    pub mode: String,

    /// Auto-reload browser view when input file changes on disk
    #[arg(long)]
    pub watch: bool,

    /// HTTP bind host (default: 127.0.0.1)
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,

    /// Explicit opt-in to bind a non-loopback host (e.g. 0.0.0.0) for read-only team LAN viewing
    #[arg(long)]
    pub allow_lan: bool,

    /// HTTP port (0 = auto-pick free port)
    #[arg(long, default_value_t = 0)]
    pub port: u16,

    /// Do not auto-open the system browser
    #[arg(long)]
    pub no_browser: bool,
}

pub fn command_name(cmd: &Commands) -> &'static str {
    match cmd {
        Commands::Targets => "targets",
        Commands::Doctor => "doctor",
        Commands::Up { .. } => "up",
        Commands::Ping => "ping",
        Commands::Info { .. } => "info",
        Commands::Guard { .. } => "guard",
        Commands::Doc { .. } => "doc",
        Commands::Pull(p) => {
            if p.catalog {
                "catalog"
            } else {
                "pull"
            }
        }
        Commands::Plan { .. } => "plan",
        Commands::Apply { .. } => "apply",
        Commands::Capture(_) => "capture_views",
        Commands::Export(e) => {
            if e.list {
                "export_catalog"
            } else {
                "batch_export"
            }
        }
        Commands::Clash(_) => "clash",
        Commands::PackScene(_) => "pack-scene",
        Commands::Bimcraft(_) => "bimcraft",
        Commands::Map(_) => "map",
        Commands::Metrics(_) => "metrics",
        Commands::Project(_) => "project",
        Commands::Logs { .. } => "logs",
        Commands::Watch { .. } => "watch",
        Commands::Update(_) => "update",
        Commands::Mcp => "mcp",
        Commands::View(_) => "view",
        Commands::External(_) => "plugin",
    }
}
