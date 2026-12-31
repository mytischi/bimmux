//! Clap CLI argument definitions for `bimmux`.

use crate::update;
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// Policy for existing Revit families not owned by bimmux (`--families`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum FamilyPolicy {
    /// Reuse existing unowned native Revit families as-is without overwriting (default)
    #[default]
    Existing,
    /// Refuse to overwrite or reuse an existing unowned native family on name collision
    New,
    /// Explicitly opt in to replace even unowned existing native families (logged as a warning)
    Replace,
}

impl FamilyPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Existing => "existing",
            Self::New => "new",
            Self::Replace => "replace",
        }
    }
}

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

        /// Ignore annotations[].write_parameters, as `apply --no-annotations` does
        #[arg(long)]
        no_annotations: bool,

        /// Exit with code 2 when plan contains changes or missing levels/types
        #[arg(long)]
        detailed_exitcode: bool,

        /// Optional family mapping profile(s) (repeatable YAML/JSON; extends auto-discovered .bimmux/family-map.yaml)
        #[arg(long = "map")]
        maps: Vec<PathBuf>,

        /// Disable auto-discovery of %BIMMUX_FAMILY_MAP% and .bimmux/family-map.yaml
        #[arg(long)]
        no_auto_map: bool,

        /// Filter to elements matching one or more sync_key glob masks (repeatable); automatically includes required dependencies
        #[arg(long = "only")]
        only: Vec<String>,

        /// Revit shared parameter file (.txt) used to bind missing parameters automatically
        #[arg(long)]
        shared_params: Option<PathBuf>,

        /// Policy for existing unowned native Revit families: existing (reuse as-is, default), new (block on collision), or replace (explicitly overwrite)
        #[arg(long, value_enum, default_value_t = FamilyPolicy::Existing)]
        families: FamilyPolicy,

        /// Optional baseline Scene/BIM IR file (e.g. from `bimmux pull`) for diff-only sync planning
        #[arg(long)]
        baseline: Option<PathBuf>,

        /// Explicit opt-in sync_key or Revit UniqueId values (repeatable or comma-separated) authorized for deletion against --baseline
        #[arg(long = "delete-keys")]
        delete_keys: Vec<String>,

        /// Keep existing Revit level elevations untouched and compensate Z deltas into dependent element offsets
        #[arg(long)]
        keep_existing_levels: bool,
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

        /// Timeout in milliseconds to wait for Revit UI execution of one part (default 120000)
        #[arg(long, default_value_t = 120_000)]
        timeout_ms: u64,

        /// Commit a large model in parts of about this many seconds; repeating an interrupted apply continues
        /// from the last committed part. 0 applies everything in one transaction
        #[arg(long, default_value_t = crate::apply_batches::DEFAULT_BATCH_SECONDS)]
        batch_seconds: u64,

        /// Filter to elements matching one or more sync_key glob masks (repeatable); automatically includes required dependencies
        #[arg(long = "only")]
        only: Vec<String>,

        /// Revit shared parameter file (.txt) used to bind missing parameters automatically
        #[arg(long)]
        shared_params: Option<PathBuf>,

        /// Policy for existing unowned native Revit families: existing (reuse as-is, default), new (block on collision), or replace (explicitly overwrite)
        #[arg(long, value_enum, default_value_t = FamilyPolicy::Existing)]
        families: FamilyPolicy,

        /// Allow applying IR elements marked as lossy/simplified (blocked before any Revit write by default)
        #[arg(long)]
        allow_lossy: bool,

        /// Optional baseline Scene/BIM IR file (e.g. from `bimmux pull`) for diff-only sync against an existing Revit model
        #[arg(long)]
        baseline: Option<PathBuf>,

        /// Explicit opt-in sync_key or Revit UniqueId values (repeatable or comma-separated) authorized for deletion against --baseline
        #[arg(long = "delete-keys")]
        delete_keys: Vec<String>,

        /// Keep existing Revit level elevations untouched and compensate Z deltas into dependent element offsets
        #[arg(long)]
        keep_existing_levels: bool,

        /// Commit valid elements even when some elements fail; reports all failed sync_keys and exits with code 5 on partial failure
        #[arg(long)]
        keep_going: bool,
    },

    /// Verify live Revit geometry, volumes, materials, presence, and (--drawings) 2D drawing QA against Revit (read-only)
    Verify(VerifyArgs),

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

        /// Include 2D drawing views, annotations, and annotation types when reading .bimc files (Scene/BIM IR v0.4)
        #[arg(long)]
        drawings: bool,

        /// Filter to elements matching one or more sync_key glob masks (repeatable); automatically includes required dependencies
        #[arg(long = "only")]
        only: Vec<String>,

        /// Skip writing annotations[].write_parameters into Revit parameters (and ignore them during plan)
        #[arg(long)]
        no_annotations: bool,

        /// Apply annotations[].color_rgb graphic overrides in the active Revit view (when --apply is set)
        #[arg(long)]
        colors: bool,

        /// Poll interval in milliseconds
        #[arg(long, default_value_t = 500)]
        interval_ms: u64,

        /// Optional family mapping profile(s) (repeatable YAML/JSON)
        #[arg(long = "map")]
        maps: Vec<PathBuf>,

        /// Disable auto-discovery of %BIMMUX_FAMILY_MAP% and .bimmux/family-map.yaml
        #[arg(long)]
        no_auto_map: bool,

        /// Also write the latest Scene/BIM IR JSON to this path on every sync (for Cockpit live watch)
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

        /// Revit shared parameter file (.txt) used to bind missing parameters automatically
        #[arg(long)]
        shared_params: Option<PathBuf>,
    },

    /// Compute honest 3-tier architectural & BIM quantities/metrics (ISO 9836 / IPMS default preset or .bimmux/dashboard.yaml)
    Metrics(MetricsArgs),

    /// Manage .bimmux/ workspace configs (project.yaml, dashboard.yaml, issues.json)
    Project(ProjectArgs),

    /// Manage company-agnostic family mapping profiles (init from Revit/folder/CSV, check coverage, apply to IR)
    Map(MapArgs),

    /// Check for or install bimmux updates from GitHub Releases (or a local release ZIP)
    Update(update::UpdateArgs),

    /// Run zero-dependency stdio MCP JSON-RPC 2.0 server (4 compact tools: status, sync, inspect, export)
    Mcp,

    /// Render a headless 3D/2D PNG screenshot from Scene/BIM IR or .bimc (zero Revit / zero Python)
    Render(Box<RenderArgs>),

    /// Open a model file or stdin IR stream in bimmux Cockpit (or run --headless / --lan review server)
    Cockpit(CockpitArgs),

    /// Deterministic 3D spatial & topology audit filter (standard & bim-ready profiles)
    Audit(AuditArgs),

    /// Derive IPMS 1/2 storey envelope area zones (gross exterior & net interior) from walls, slabs, and shafts
    Zones(ZonesArgs),

    /// Compare two 3D/BIM models across .bimc, IFC, GLB/glTF, OBJ/STL, Scene IR, and live Revit
    Compare(CompareArgs),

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

    /// Include 2D drawing views, annotations, and referenced annotation types (emits Scene/BIM IR v0.4)
    #[arg(long)]
    pub drawings: bool,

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
pub struct VerifyArgs {
    /// Scene/BIM IR file path or '-' for stdin (optional when --drawings is set for standalone live drawing QA)
    pub input: Option<PathBuf>,

    /// Run live Revit 2D drawing QA (R1-R7 via drawing_qa RPC: viewport/label bounds & overlap, uncropped plans, annotation collisions, crop-clipped openings, tag text drift, and door hinges)
    #[arg(long)]
    pub drawings: bool,

    /// Coordinate origin for live --drawings door hinge reporting (project_base, internal, survey)
    #[arg(long)]
    pub origin: Option<String>,

    /// Maximum allowed bounding-box coordinate difference in millimeters (default: 1.0)
    #[arg(long, default_value_t = crate::cmd_verify::DEFAULT_BBOX_TOL_MM)]
    pub bbox_tol_mm: f64,

    /// Maximum allowed volume difference in percent (default: 0.5)
    #[arg(long, default_value_t = crate::cmd_verify::DEFAULT_VOLUME_TOL_PCT)]
    pub volume_tol_pct: f64,

    /// Skip material comparison
    #[arg(long)]
    pub no_materials: bool,

    /// Optional family mapping profile(s) (repeatable YAML/JSON; extends auto-discovered .bimmux/family-map.yaml)
    #[arg(long = "map")]
    pub maps: Vec<PathBuf>,

    /// Disable auto-discovery of %BIMMUX_FAMILY_MAP% and .bimmux/family-map.yaml
    #[arg(long)]
    pub no_auto_map: bool,

    /// Timeout in milliseconds to wait for Revit geometry extraction (default: 120000)
    #[arg(long, default_value_t = 120_000)]
    pub timeout_ms: u64,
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

    /// Exact 3D geometry gap search mode (finds unintended gaps between near elements such as walls/columns below slabs, wall-to-wall, wall-to-column, and frame-to-opening)
    #[arg(long)]
    pub gaps: bool,

    /// Minimum gap distance in millimeters to report in --gaps mode (default: 2.0)
    #[arg(long, default_value_t = 2.0)]
    pub min_gap_mm: f64,

    /// Maximum gap distance in millimeters to report in --gaps mode (default: 400.0)
    #[arg(long, default_value_t = 400.0)]
    pub max_gap_mm: f64,

    /// Optional YAML or JSON list of intended gap pairs [sync_key_a, sync_key_b] to exclude in --gaps mode
    #[arg(long)]
    pub ignore_gaps: Option<PathBuf>,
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
    /// Input Scene/BIM IR JSON or .bimc file path, or '-' to read from stdin
    pub input: Option<PathBuf>,

    /// Output .bpv/.json file path, or '-' to write directly to stdout
    #[arg(short, long)]
    pub out: Option<PathBuf>,

    /// Emit compiled ViewerScenePayload JSON instead of binary BPV1
    #[arg(long)]
    pub scene_json: bool,

    /// Optional family-map.v1.yaml profile when opening .bimc
    #[arg(long = "map")]
    pub family_map: Option<PathBuf>,

    /// Optional baseline IR JSON or .bimc file for 3D visual diff (--scene-json mode)
    #[arg(long)]
    pub compare: Option<PathBuf>,

    /// Run in-process Rust clash detection and embed results (--scene-json mode)
    #[arg(long)]
    pub clash: bool,

    /// Optional frozen base IR JSON scene for incremental clash checking (--scene-json mode)
    #[arg(long)]
    pub base: Option<PathBuf>,

    /// Disable smart construction/MEP joint exclusions when running clash checks (--scene-json mode)
    #[arg(long)]
    pub no_joint_exclusions: bool,

    /// Initial 3D color mode for --scene-json (auto, kind, annotations, diff, level)
    #[arg(long, default_value = "auto")]
    pub mode: String,

    /// Custom scene title for --scene-json
    #[arg(long)]
    pub title: Option<String>,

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
    /// Model file (.ir.json, .ifc, .bimc, .obj, .stl, .glb, .gltf) or '-' for stdin IR
    pub input: Option<PathBuf>,

    /// Additional dashboard/metric YAML spec file(s) (repeatable)
    #[arg(long = "spec")]
    pub specs: Vec<PathBuf>,

    /// Explicit workspace directory for .bimmux/project.yaml & dashboard.yaml discovery
    #[arg(long)]
    pub project: Option<PathBuf>,

    /// Metrics preset: iso-9836 (default), envelope, volumes, qa, none, or user:<slug>
    #[arg(long)]
    pub preset: Option<String>,

    /// Compute only these comma-separated metric IDs
    #[arg(long)]
    pub only: Vec<String>,

    /// Previous model file (.ir.json, .ifc, .bimc) to compute exact abs/% deltas against
    #[arg(long)]
    pub prev: Option<PathBuf>,

    /// Allow running external argv[] command metrics defined in dashboard.yaml (off by default)
    #[arg(long)]
    pub exec: bool,

    /// Unix filter mode: pass IR through to stdout with appended BIMMUX_METRICS_SUMMARY diagnostic
    #[arg(long)]
    pub filter: bool,

    /// Optional source ID scope filter for multi-model federated IR (measures only elements from this source)
    #[arg(long)]
    pub source_scope: Option<String>,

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
pub struct RenderArgs {
    /// Path to Scene/BIM IR JSON, BIMCraft .bimc file, or '-' to read IR from stdin
    pub input: String,

    /// Destination PNG file path
    #[arg(short, long)]
    pub out: PathBuf,

    /// Optional family-map.v1.yaml profile when opening .bimc
    #[arg(long = "map")]
    pub family_map: Option<PathBuf>,

    /// Optional baseline IR JSON or .bimc file for 3D visual diff coloring
    #[arg(long)]
    pub compare: Option<PathBuf>,

    /// Run bimmux clash in-process and highlight clash beacons in the render
    #[arg(long)]
    pub clash: bool,

    /// Optional frozen base IR JSON scene for incremental clash checking
    #[arg(long)]
    pub base: Option<PathBuf>,

    /// Disable smart construction/MEP joint exclusions when running clash checks
    #[arg(long)]
    pub no_joint_exclusions: bool,

    /// Camera preset (iso, iso_ne, iso_nw, iso_sw, top, plan, bottom, front, south, back, north, right, east, left, west)
    #[arg(long, default_value = "iso")]
    pub view: String,

    /// Render viewport WxH in pixels (default: 1440x900)
    #[arg(long, default_value = "1440x900")]
    pub size: String,

    /// Use orthographic projection
    #[arg(long)]
    pub ortho: bool,

    /// Show viewport HUD overlays (default hides HUD for clean agent/CI renders)
    #[arg(long)]
    pub show_hud: bool,

    /// Color theme (dark or light)
    #[arg(long, default_value = "dark")]
    pub theme: String,

    /// Initial 3D color mode (auto, kind, annotations, diff, level)
    #[arg(long, default_value = "auto")]
    pub mode: String,

    /// Optional scene title
    #[arg(long)]
    pub title: Option<String>,

    /// Optional path to Chrome/Edge/Chromium executable
    #[arg(long)]
    pub browser_bin: Option<PathBuf>,

    /// Vertical section cut in model mm: x=<mm> (looks +X, keeps x>=mm) or y=<mm> (looks +Y, keeps y>=mm); suffix :- flips look direction
    #[arg(long)]
    pub section: Option<String>,

    /// Horizontal plan cut at model Z in mm (looks -Z straight down, keeps z<=mm)
    #[arg(long)]
    pub plan_cut: Option<f64>,

    /// Close-up crop window in model mm: u0,v0,u1,v1 on the cut/view plane (XY for plan-cut, XZ for y-section, YZ for x-section) or x0,y0,z0,x1,y1,z1
    #[arg(long)]
    pub crop: Option<String>,

    /// Show room and area zone volumes (`kind: "room"` / `"area"`) in the rendered image
    #[arg(long)]
    pub show_zones: bool,
}

#[derive(Args)]
pub struct CockpitArgs {
    /// Optional model file (.ir.json, .bimc, .skp, .3dm), project folder, or '-' for stdin IR
    pub input: Option<String>,

    /// Run headless web / LAN review server without opening the desktop window
    #[arg(long)]
    pub headless: bool,

    /// Bind to 0.0.0.0 for read-only LAN team review (implies --headless)
    #[arg(long)]
    pub lan: bool,

    /// Port to listen on in --headless / --lan mode (default: 8780)
    #[arg(long)]
    pub port: Option<u16>,

    /// Access PIN/token for --headless / --lan mode
    #[arg(long)]
    pub token: Option<String>,

    /// Disable access token on --headless / --lan server
    #[arg(long)]
    pub no_token: bool,

    /// Enable live file watching in --headless / --lan mode
    #[arg(long)]
    pub watch: bool,

    /// Reload `.bimmux/dashboard.yaml` & `.bimmux/project.yaml` metrics in a running Cockpit instance
    #[arg(long)]
    pub reload: bool,
}

#[derive(Args)]
pub struct AuditArgs {
    /// Input Scene/BIM IR JSON file or '-' for stdin
    pub input: Option<PathBuf>,

    /// Optional previous IR JSON file to compute exact 3D geometric diff
    #[arg(long)]
    pub prev: Option<PathBuf>,

    /// Optional path to write standalone compact audit JSON report
    #[arg(long)]
    pub report: Option<PathBuf>,

    /// Emit only the audit JSON report on stdout instead of the enriched Scene/BIM IR
    #[arg(long)]
    pub report_only: bool,

    /// Write enriched Scene/BIM IR to file instead of stdout
    #[arg(short, long)]
    pub out: Option<PathBuf>,

    /// Audit rule profile: 'standard' (default) or 'bim-ready' (strict CAD-to-BIM contract)
    #[arg(long, default_value = "standard")]
    pub profile: String,

    /// Exit code 2 if threshold reached ('none', 'fail', or 'warn')
    #[arg(long, default_value = "none")]
    pub fail_on: String,

    /// Vertical tolerance in mm around each level band and building top before flagging elevation anomalies (default: 1000.0)
    #[arg(long, default_value_t = bimmux_audit::DEFAULT_LEVEL_TOLERANCE_MM)]
    pub level_tolerance_mm: f64,
}

#[derive(Args)]
pub struct ZonesArgs {
    #[command(subcommand)]
    pub action: ZonesAction,
}

#[derive(Subcommand)]
pub enum ZonesAction {
    /// Derive IPMS 1 (gross exterior) and IPMS 2 (net interior) kind='area' zones from model walls, slabs, and shafts
    Derive(ZonesDeriveArgs),
}

#[derive(Args)]
pub struct ZonesDeriveArgs {
    /// Input model file (.ir.json, .bimc, .ifc) or '-' for stdin IR
    pub input: Option<PathBuf>,

    /// Output Scene/BIM IR JSON file path (defaults to stdout)
    #[arg(short, long)]
    pub out: Option<PathBuf>,

    /// Unix filter mode: append derived area zones onto the input IR (instead of emitting zones + levels only)
    #[arg(long)]
    pub filter: bool,

    /// AreaScheme name for gross exterior (IPMS 1) zones
    #[arg(long, default_value = "IPMS 1 Gross")]
    pub gross_scheme: String,

    /// AreaScheme name for net interior (IPMS 2) zones
    #[arg(long, default_value = "IPMS 2 Net")]
    pub net_scheme: String,

    /// Emit only gross exterior (IPMS 1) zones
    #[arg(long, conflicts_with = "only_net")]
    pub only_gross: bool,

    /// Emit only net interior (IPMS 2) zones
    #[arg(long, conflicts_with = "only_gross")]
    pub only_net: bool,

    /// Emit zones only for above-grade storeys
    #[arg(long)]
    pub above_grade_only: bool,

    /// Default storey height (mm) when levels do not provide inter-storey height
    #[arg(long)]
    pub story_height_mm: Option<f64>,

    /// Optional source ID scope filter for federated IR
    #[arg(long)]
    pub source_scope: Option<String>,
}

#[derive(Args)]
pub struct CompareArgs {
    /// Source model: .bimc, .ifc, .glb, .gltf, .obj, .stl, .json, .ndjson, '-' (stdin), or 'revit[:<target>]'
    pub source: String,

    /// Target model: .bimc, .ifc, .glb, .gltf, .obj, .stl, .json, .ndjson, '-' (stdin), or 'revit[:<target>]'
    pub target: String,

    /// Displacement threshold in millimeters above which a paired element counts as shifted (default: 5.0)
    #[arg(long, default_value_t = 5.0)]
    pub shift_tolerance_mm: f64,

    /// Relative volume difference threshold in percent above which a paired element counts as volume_changed (default: 5.0)
    #[arg(long, default_value_t = 5.0)]
    pub volume_tolerance_pct: f64,

    /// Maximum spatial search radius in millimeters for fallback proximity pairing (default: 15000.0)
    #[arg(long, default_value_t = 15_000.0)]
    pub match_radius_mm: f64,

    /// Compare only elements matching these normalized kind(s) (repeatable or comma-separated)
    #[arg(long = "only")]
    pub only: Vec<String>,

    /// Exclude elements matching these normalized kind(s) (repeatable or comma-separated)
    #[arg(long = "ignore-kind")]
    pub ignore_kind: Vec<String>,

    /// Optional Revit document title/path filter when source is 'revit[:<target>]' (overrides global --doc)
    #[arg(long)]
    pub source_doc: Option<String>,

    /// Optional Revit document title/path filter when target is 'revit[:<target>]' (overrides global --doc)
    #[arg(long)]
    pub target_doc: Option<String>,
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
        Commands::Verify(v) => {
            if v.drawings && v.input.is_none() {
                "drawing_qa"
            } else {
                "verify"
            }
        }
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
        Commands::Map(_) => "map",
        Commands::Metrics(_) => "metrics",
        Commands::Project(_) => "project",
        Commands::Logs { .. } => "logs",
        Commands::Watch { .. } => "watch",
        Commands::Update(_) => "update",
        Commands::Mcp => "mcp",
        Commands::Render(_) => "render",
        Commands::Cockpit(_) => "cockpit",
        Commands::Audit(_) => "audit",
        Commands::Zones(_) => "zones",
        Commands::Compare(_) => "compare",
        Commands::External(_) => "plugin",
    }
}

#[cfg(test)]
mod skill_command_tests {
    use super::Cli;
    use clap::CommandFactory;
    use std::collections::HashSet;
    use std::path::Path;

    fn strip_shell_comment(line: &str) -> &str {
        let mut in_single = false;
        let mut in_double = false;
        let bytes = line.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            match b {
                b'\'' if !in_double => in_single = !in_single,
                b'"' if !in_single => in_double = !in_double,
                b'#' if !in_single
                    && !in_double
                    && (i == 0 || bytes[i - 1].is_ascii_whitespace()) =>
                {
                    return &line[..i];
                }
                _ => {}
            }
        }
        line
    }

    fn split_pipeline(line: &str) -> Vec<String> {
        let mut parts = Vec::new();
        let mut cur = String::new();
        let mut in_single = false;
        let mut in_double = false;
        for ch in line.chars() {
            match ch {
                '\'' if !in_double => {
                    in_single = !in_single;
                    cur.push(ch);
                }
                '"' if !in_single => {
                    in_double = !in_double;
                    cur.push(ch);
                }
                '|' if !in_single && !in_double => {
                    let trimmed = cur.trim();
                    if !trimmed.is_empty() {
                        parts.push(trimmed.to_string());
                    }
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        }
        let trimmed = cur.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_string());
        }
        parts
    }

    fn tokenize_shell(cmd: &str) -> Vec<String> {
        let mut tokens = Vec::new();
        let mut cur = String::new();
        let mut in_single = false;
        let mut in_double = false;
        for ch in cmd.chars() {
            match ch {
                '\'' if !in_double => in_single = !in_single,
                '"' if !in_single => in_double = !in_double,
                c if c.is_whitespace() && !in_single && !in_double => {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(ch),
            }
        }
        if !cur.is_empty() {
            tokens.push(cur);
        }
        tokens
    }

    fn extract_bimmux_commands_from_code_blocks(md: &str) -> Vec<(usize, String)> {
        const SHELL_LANGS: &[&str] = &["", "powershell", "ps1", "pwsh", "bash", "sh", "shell", "cmd"];
        let mut out = Vec::new();
        let mut in_fence = false;
        let mut fence_lang = String::new();
        let mut block_lines: Vec<(usize, &str)> = Vec::new();

        for (idx, line) in md.lines().enumerate() {
            let lineno = idx + 1;
            let trimmed = line.trim();
            if !in_fence {
                if let Some(rest) = trimmed.strip_prefix("```") {
                    in_fence = true;
                    fence_lang = rest.trim().to_ascii_lowercase();
                    block_lines.clear();
                }
                continue;
            }
            if trimmed.starts_with("```") {
                if SHELL_LANGS.contains(&fence_lang.as_str()) {
                    let mut cur_no = 0usize;
                    let mut cur_text = String::new();
                    let flush = |cur_no: usize, cur_text: &mut String, out: &mut Vec<(usize, String)>| {
                        if !cur_text.is_empty() {
                            for stage in split_pipeline(cur_text) {
                                out.push((cur_no, stage));
                            }
                            cur_text.clear();
                        }
                    };
                    for &(ln, raw) in &block_lines {
                        let cleaned = strip_shell_comment(raw).trim_end();
                        if cleaned.trim().is_empty() {
                            flush(cur_no, &mut cur_text, &mut out);
                            continue;
                        }
                        if cur_text.is_empty() {
                            cur_no = ln;
                        }
                        if let Some(prefix) = cleaned.strip_suffix('`').or_else(|| cleaned.strip_suffix('\\')) {
                            cur_text.push_str(prefix);
                            cur_text.push(' ');
                        } else {
                            cur_text.push_str(cleaned);
                            flush(cur_no, &mut cur_text, &mut out);
                        }
                    }
                    flush(cur_no, &mut cur_text, &mut out);
                }
                in_fence = false;
                fence_lang.clear();
                block_lines.clear();
            } else {
                block_lines.push((lineno, line));
            }
        }
        out
    }

    #[test]
    fn skill_md_bimmux_commands_match_clap_cli() {
        let skill_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../skill/SKILL.md");
        let md = std::fs::read_to_string(&skill_path)
            .unwrap_or_else(|e| panic!("failed reading {}: {}", skill_path.display(), e));

        let cmd = Cli::command();
        let builtin_subs: HashSet<String> = cmd
            .get_subcommands()
            .map(|s| s.get_name().to_string())
            .collect();
        let known_plugins: HashSet<&str> = HashSet::from([
            "bimcraft",
            "import",
            "agr",
            "rhino",
            "blender",
            "sketchup",
            "struct",
            "insolation",
            "report",
            "inspect",
        ]);

        let mut checked = 0usize;
        let mut errors = Vec::new();

        for (lineno, stage) in extract_bimmux_commands_from_code_blocks(&md) {
            let tokens = tokenize_shell(&stage);
            if tokens.first().map(String::as_str) != Some("bimmux") {
                continue;
            }
            checked += 1;

            // Find the subcommand token (skipping global flags before it).
            let mut i = 1usize;
            while i < tokens.len() {
                let t = tokens[i].as_str();
                if t == "--json" {
                    i += 1;
                } else if t == "--target" || t == "--doc" {
                    i += 2;
                } else if t.starts_with("--target=") || t.starts_with("--doc=") {
                    i += 1;
                } else {
                    break;
                }
            }
            let Some(sub) = tokens.get(i).map(String::as_str) else {
                errors.push(format!("SKILL.md:{lineno}: bare `bimmux` without subcommand: {stage}"));
                continue;
            };

            if builtin_subs.contains(sub) {
                if let Err(err) = Cli::command().try_get_matches_from(&tokens) {
                    errors.push(format!("SKILL.md:{lineno}: clap rejected `{stage}`:\n{err}"));
                }
            } else if !known_plugins.contains(sub) {
                errors.push(format!(
                    "SKILL.md:{lineno}: unknown bimmux subcommand `{sub}` in `{stage}`"
                ));
            }
        }

        assert!(checked >= 10, "expected >= 10 `bimmux ...` commands in skill/SKILL.md, found {checked}");
        assert!(
            errors.is_empty(),
            "Invalid `bimmux` commands in skill/SKILL.md:\n{}",
            errors.join("\n")
        );
    }

    #[test]
    fn watch_parses_drawings_and_apply_filter_flags() {
        use super::Commands;
        use clap::Parser;

        let cli = Cli::try_parse_from([
            "bimmux",
            "--target",
            "2026",
            "--doc",
            "SampleModel",
            "watch",
            "sample.bimc",
            "--apply",
            "--drawings",
            "--only",
            "wall/*",
            "--only",
            "door/D*",
            "--no-annotations",
            "--colors",
            "--prune",
            "--fallback-types",
            "--once",
        ])
        .expect("bimmux watch flags must parse");

        match cli.command {
            Commands::Watch {
                path,
                apply,
                prune,
                fallback_types,
                drawings,
                only,
                no_annotations,
                colors,
                once,
                ..
            } => {
                assert_eq!(path, std::path::PathBuf::from("sample.bimc"));
                assert!(apply);
                assert!(prune);
                assert!(fallback_types);
                assert!(drawings);
                assert_eq!(only, vec!["wall/*", "door/D*"]);
                assert!(no_annotations);
                assert!(colors);
                assert!(once);
            }
            _ => panic!("expected Commands::Watch"),
        }
    }
}
