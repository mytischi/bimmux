mod bcf;
mod clash;
mod errors;
mod export;
mod ir;
mod launch;
mod logs;
mod pipe;
mod update;

use clap::{Args, Parser, Subcommand};
use errors::{
    CliError, EXIT_INTERNAL, EXIT_OK, EXIT_PARTIAL, EXIT_UNREACHABLE, EXIT_VALIDATION_OR_DIFF,
};
use serde_json::{json, Map, Value};
use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

const DEFAULT_OOB_THRESHOLD_BYTES: usize = 2 * 1024 * 1024;
static OOB_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Parser)]
#[command(
    name = "bimpipe",
    version,
    about = "Agent-first UNIX CLI bridge and composable pipeline between 3D software and Autodesk Revit."
)]
struct Cli {
    /// Emit compact machine-readable JSON on stdout
    #[arg(long, global = true)]
    json: bool,

    /// Target Revit daemon: pid:<n>, <pid>, 2024, 2026, or revit:2026
    #[arg(long, global = true)]
    target: Option<String>,

    /// Require active Revit document title/path to match this substring or wildcard (aborts with DOC_MISMATCH otherwise)
    #[arg(long, global = true)]
    doc: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// List discovered Revit daemon instances and live ping latency
    Targets,

    /// Diagnose local Revit installations, add-in manifests, live daemons, and adapters
    Doctor,

    /// Ensure Revit is running interactively with an initialized Bimpipe daemon
    Up {
        /// Revit year version (2024 or 2026)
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

    /// Manage read-only protection rules (%LOCALAPPDATA%\bimpipe\guards.json) for production Revit models
    Guard {
        #[command(subcommand)]
        action: GuardAction,
    },

    /// Document helpers (new, open, save)
    Doc {
        #[command(subcommand)]
        action: DocAction,
    },

    /// Pull Revit catalog or Scene/BIM IR v0.1 to stdout (or --out)
    Pull {
        /// Output project catalog (levels, types, family symbols, base point) instead of IR elements
        #[arg(long)]
        catalog: bool,

        /// Comma-separated categories: Levels,Grids,Walls,Floors,Toposolids,Columns,Beams,DirectShapes,FamilyInstances,Rooms,all
        #[arg(long)]
        categories: Option<String>,

        /// Export only elements tracked by Bimpipe ExtensibleStorage
        #[arg(long)]
        tracked_only: bool,

        /// Include hosted wall inserts (windows, doors, openings) with 3D bounding boxes
        #[arg(long)]
        include_inserts: bool,

        /// Emit hosted wall inserts (windows, doors) as standalone family_instance elements
        #[arg(long)]
        inserts_as_instances: bool,

        /// Traverse RevitLinkInstance models and transform linked geometry into host coordinates
        #[arg(long)]
        include_links: bool,

        /// Comma-separated extra Revit parameter names to include on pulled elements
        #[arg(long)]
        params: Option<String>,

        /// Emit Scene/BIM IR as streaming NDJSON (line 1 header envelope + one element JSON object per line)
        #[arg(long)]
        ndjson: bool,

        /// Output linear units (mm or m)
        #[arg(long, default_value = "mm")]
        units: String,

        /// Coordinate origin (project_base, internal, survey)
        #[arg(long, default_value = "project_base")]
        origin: String,

        /// Optional output file path (defaults to stdout)
        #[arg(short, long)]
        out: Option<PathBuf>,
    },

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
    },

    /// Capture a PNG screenshot of a Revit 3D inspection view or the active view
    Capture {
        /// Destination PNG file path
        #[arg(short, long)]
        out: PathBuf,

        /// View preset: iso3d (SE), iso3d_ne, iso3d_sw, iso3d_nw, top, front, east, active, named
        #[arg(long, default_value = "iso3d")]
        view: String,

        /// Existing view name (when --view named) or custom 3D view name
        #[arg(long)]
        view_name: Option<String>,

        /// Output image width in pixels (320..4096)
        #[arg(long, default_value_t = 1600)]
        width: u32,

        /// Display style: shaded, hidden_line, consistent, realistic, wireframe
        #[arg(long, default_value = "shaded")]
        style: String,

        /// Detail level: coarse, medium, fine
        #[arg(long, default_value = "fine")]
        detail: String,

        /// Comma-separated sync_key list to tightly frame with a SectionBox
        #[arg(long)]
        sync_keys: Option<String>,

        /// SectionBox padding around framed elements in millimeters
        #[arg(long, default_value_t = 1500.0)]
        padding_mm: f64,

        /// Disable automatic SectionBox framing
        #[arg(long)]
        no_section_box: bool,

        /// Frame all model elements instead of only bimpipe-tracked elements
        #[arg(long)]
        all_elements: bool,
    },

    /// Batch export PDF, DWG, PNG/JPG/TIFF, Schedules CSV, IFC, and NWC (DiRoots ProSheets-class, read-only safe)
    Export(Box<ExportArgs>),

    /// Multithreaded 3D BIM clash detection (parry3d-f64 + rstar + rayon) on Scene IR, IFC, or live Revit + links -> JSON/CSV/HTML/BCF 2.1
    Clash(Box<ClashArgs>),

    /// View structured RPC/CLI audit logs (%LOCALAPPDATA%\bimpipe\events.jsonl) or raw daemon.log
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

        /// Inspect raw %LOCALAPPDATA%\bimpipe\daemon.log instead of structured events.jsonl
        #[arg(long)]
        daemon: bool,

        /// Truncate the selected log file
        #[arg(long)]
        clear: bool,
    },

    /// Watch a file and automatically run a producer command -> plan/apply on save
    Watch {
        /// File to watch (.3dm, .py, .ir.json, .blend)
        path: PathBuf,

        /// Optional shell command producing Scene/BIM IR JSON on stdout (if omitted, reads path directly as IR)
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
    },

    /// Check for or install bimpipe updates from GitHub Releases (or a local release ZIP)
    Update(update::UpdateArgs),
}

#[derive(Args)]
struct ExportArgs {
    /// List available View/Sheet Sets, DWG Export Setups, sheets (with TitleBlock paper size), views, and schedules
    #[arg(long)]
    list: bool,

    /// Optional YAML or JSON export profile (CLI flags override profile fields)
    #[arg(short, long)]
    profile: Option<PathBuf>,

    /// Output directory (supports {YYYY-MM-DD}, {Document}, {Project Number} tokens)
    #[arg(short, long)]
    out: Option<PathBuf>,

    /// Dry-run preview: resolve targets, file names, paper sizes, and naming collisions without writing files
    #[arg(long)]
    plan: bool,

    /// Selection scope: sheets, views, schedules, or all
    #[arg(long)]
    kind: Option<String>,

    /// Filter by Revit View/Sheet Set name
    #[arg(long)]
    view_set: Option<String>,

    /// Parametric filter expression (repeatable): e.g. "Sheet Number~A-*", "AppearsInSheetList=true", "View Type!=ThreeD"
    #[arg(long = "where")]
    where_clauses: Vec<String>,

    /// Natural sort key (default: "Sheet Number" for sheets, "View Name" for views)
    #[arg(long)]
    sort_by: Option<String>,

    /// Also include sheets/views from loaded linked Revit models (RevitLinkInstance)
    #[arg(long)]
    include_links: bool,

    /// Comma-separated output formats: pdf,dwg,png,jpg,tiff,csv,ifc,nwc
    #[arg(long)]
    formats: Option<String>,

    /// Also emit a combined multi-page PDF album alongside separate PDFs
    #[arg(long)]
    combine: bool,

    /// Emit ONLY a combined multi-page PDF (no individual sheet PDFs)
    #[arg(long)]
    combine_only: bool,

    /// Combine PDFs into one album per distinct parameter value (e.g. "ADSK_Штамп Раздел проекта")
    #[arg(long)]
    combine_by: Option<String>,

    /// File naming template: e.g. "{Project Number}_{Sheet Number}_{Sheet Name}"
    #[arg(long)]
    naming: Option<String>,

    /// Subfolder routing template: e.g. "{Format}" or "{Format}/{ADSK_Раздел}"
    #[arg(long)]
    folder_by: Option<String>,

    /// Transliterate Cyrillic characters in generated folder/file names
    #[arg(long)]
    translit: bool,

    /// Predefined Revit DWG Export Setup name
    #[arg(long)]
    dwg_setup: Option<String>,

    /// Disable MergedViews on DWG export (keep separate XREF DWGs)
    #[arg(long)]
    no_merge_dwg: bool,

    /// Keep Revit .pcp plotter files after DWG export (cleaned up by default)
    #[arg(long)]
    keep_pcp: bool,

    /// PDF color depth: color, grayscale, bw
    #[arg(long)]
    color: Option<String>,

    /// Package the output directory into a .zip archive
    #[arg(long)]
    zip: bool,

    /// Skip writing release_manifest.json
    #[arg(long)]
    no_manifest: bool,

    /// Optional 3D view name for IFC export filtering
    #[arg(long)]
    ifc_view: Option<String>,

    /// IFC schema version: IFC4, IFC4DTV, IFC2x3
    #[arg(long)]
    ifc_version: Option<String>,

    /// Optional 3D view name for Navisworks NWC export
    #[arg(long)]
    nwc_view: Option<String>,
}

#[derive(Args)]
struct ClashArgs {
    /// Offline Scene/BIM IR JSON file path or '-' for stdin (omit when using --revit or --set-a/--set-b)
    input: Option<PathBuf>,

    /// Pull live triangulated world-space geometry from Revit (read-only safe, supports linked models)
    #[arg(long)]
    revit: bool,

    /// Exclude RevitLinkInstance models when running with --revit
    #[arg(long)]
    no_links: bool,

    /// Only check bimpipe-tracked elements when running with --revit
    #[arg(long)]
    tracked_only: bool,

    /// Comma-separated Revit categories to include (e.g. Walls,Floors,Columns,Beams,MEP)
    #[arg(long)]
    categories: Option<String>,

    /// Optional comma-separated sync_key filter when running with --revit
    #[arg(long)]
    sync_keys: Option<String>,

    /// First Scene/BIM IR file for cross-model clash checking (e.g. AR.ir.json)
    #[arg(long)]
    set_a: Option<PathBuf>,

    /// Second Scene/BIM IR file for cross-model clash checking (e.g. KR.ir.json)
    #[arg(long)]
    set_b: Option<PathBuf>,

    /// Frozen base Scene/BIM IR JSON scene for fast O(log N) incremental spawn clash checking
    #[arg(long)]
    base: Option<PathBuf>,

    /// Explicit incremental spawn clash checking mode (requires --base)
    #[arg(long)]
    incremental: bool,

    /// Disable smart architectural/structural construction joint exclusions (wall corners, T-junctions, beam end bearings, hosted inserts)
    #[arg(long)]
    no_joint_exclusions: bool,

    /// Optional YAML or JSON multi-discipline clash matrix file
    #[arg(short, long)]
    matrix: Option<PathBuf>,

    /// Optional Revit catalog JSON (from 'bimpipe pull --catalog') for real wall/slab/column/beam dimensions in offline IR clash runs
    #[arg(long)]
    catalog: Option<PathBuf>,

    /// Clash mode when --matrix is omitted: hard, clearance, duplicate, or all
    #[arg(long)]
    mode: Option<String>,

    /// Hard clash penetration tolerance in millimeters (default: 5.0)
    #[arg(long, default_value_t = 5.0)]
    tolerance_mm: f64,

    /// Soft/clearance clash minimum distance threshold in millimeters (default: 0.0 = off)
    #[arg(long, default_value_t = 0.0)]
    clearance_mm: f64,

    /// 3D spatial clustering radius in millimeters (default: 1500.0)
    #[arg(long, default_value_t = 1500.0)]
    cluster_radius_mm: f64,

    /// Include Revit JoinGeometry element pairs instead of filtering them out
    #[arg(long)]
    include_joined: bool,

    /// Export standard buildingSMART BCF 2.1 archive (.bcfzip)
    #[arg(long)]
    bcf: Option<PathBuf>,

    /// Export standalone interactive HTML clash report (.html)
    #[arg(long)]
    html: Option<PathBuf>,

    /// Export CSV clash table (.csv)
    #[arg(long)]
    csv: Option<PathBuf>,

    /// Optional directory to capture Revit 3D screenshots for top clash clusters (embeds into BCF!)
    #[arg(long)]
    capture_dir: Option<PathBuf>,

    /// Maximum number of top clusters to capture screenshots for (default: 5)
    #[arg(long, default_value_t = 5)]
    capture_limit: usize,

    /// Exit with code 2 if one or more clashes are detected
    #[arg(long)]
    fail_on_clash: bool,
}

#[derive(Subcommand)]
enum GuardAction {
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
enum DocAction {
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

fn command_name(cmd: &Commands) -> &'static str {
    match cmd {
        Commands::Targets => "targets",
        Commands::Doctor => "doctor",
        Commands::Up { .. } => "up",
        Commands::Ping => "ping",
        Commands::Info { .. } => "info",
        Commands::Guard { .. } => "guard",
        Commands::Doc { .. } => "doc",
        Commands::Pull { catalog, .. } => {
            if *catalog {
                "catalog"
            } else {
                "pull"
            }
        }
        Commands::Plan { .. } => "plan",
        Commands::Apply { .. } => "apply",
        Commands::Capture { .. } => "capture_views",
        Commands::Export(e) => {
            if e.list {
                "export_catalog"
            } else {
                "batch_export"
            }
        }
        Commands::Clash(_) => "clash",
        Commands::Logs { .. } => "logs",
        Commands::Watch { .. } => "watch",
        Commands::Update(_) => "update",
    }
}

fn pipe_err(msg: String) -> CliError {
    CliError::unreachable(
        "PIPE_ERROR",
        msg,
        "Verify Revit is running and responsive via 'bimpipe targets' or restart with 'bimpipe up'.",
    )
}

fn main() -> ExitCode {
    update::cleanup_stale_old_exe();
    let cli = Cli::parse();
    let json_mode = cli.json || !std::io::stdout().is_terminal();

    let code = match run(&cli, json_mode) {
        Ok(c) => c,
        Err(err) => {
            errors::record_cli_error(command_name(&cli.command), &err);
            if json_mode {
                println!("{}", serde_json::to_string(&err.to_json_envelope()).unwrap());
            } else {
                err.print_human();
            }
            err.exit_code
        }
    };

    ExitCode::from(code)
}

fn run(cli: &Cli, json_mode: bool) -> Result<u8, CliError> {
    match &cli.command {
        Commands::Targets => {
            let targets = pipe::probe_targets()
                .map_err(|e| CliError::new(EXIT_INTERNAL, "DISCOVERY_ERROR", e))?;
            if json_mode {
                println!("{}", serde_json::to_string(&targets).unwrap());
            } else if targets.is_empty() {
                println!("No Bimpipe Revit daemon instances discovered.");
            } else {
                println!("{:<8} {:<8} {:<7} {:<10} {:<10} DOCUMENT", "PID", "REVIT", "ALIVE", "INIT", "PING_MS");
                for t in &targets {
                    let ver = t.meta.revit_version.as_deref().unwrap_or("-");
                    let init = t.live_initialized.map(|b| if b { "yes" } else { "no" }).unwrap_or("-");
                    let ping = t.ping_ms.map(|ms| format!("{:.2}", ms)).unwrap_or_else(|| "-".into());
                    let doc = t.live_active_document.as_deref().unwrap_or("(none)");
                    println!("{:<8} {:<8} {:<7} {:<10} {:<10} {}", t.meta.pid, ver, t.alive, init, ping, doc);
                }
            }
            Ok(EXIT_OK)
        }

        Commands::Doctor => {
            let pending_report = update::apply_pending_revit_dlls();
            let update_status = update::cached_update_check(None, false);
            let appdata = std::env::var("APPDATA").unwrap_or_default();
            let mut versions = Vec::new();
            for yr in ["2024", "2025", "2026"] {
                let exe = launch::revit_exe_path(yr);
                let addin_dir = PathBuf::from(&appdata).join("Autodesk").join("Revit").join("Addins").join(yr);
                let manifest = addin_dir.join(format!("Bimpipe.R{}.addin", &yr[2..]));
                let dll = addin_dir.join("Bimpipe").join("Bimpipe.RevitDaemon.dll");
                let pending_dll = addin_dir.join("Bimpipe").join("Bimpipe.RevitDaemon.dll.pending");
                versions.push(json!({
                    "year": yr,
                    "revit_installed": exe.exists(),
                    "manifest_installed": manifest.exists(),
                    "dll_installed": dll.exists(),
                    "dll_update_pending": pending_dll.exists(),
                    "dll_path": dll.to_string_lossy()
                }));
            }

            let targets = pipe::probe_targets().unwrap_or_default();
            let live_count = targets.iter().filter(|t| t.alive).count();

            let py_ok = Command::new("python").arg("--version").output().map(|o| o.status.success()).unwrap_or(false);
            let rhino3dm_ok = Command::new("python")
                .args(["-c", "import rhino3dm"])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);

            let rhinocode_exe = find_rhinocode_exe();
            let rhinocode_live_count = rhinocode_exe
                .as_ref()
                .and_then(|exe| Command::new(exe).arg("list").output().ok())
                .filter(|o| o.status.success())
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .filter(|l| l.contains("rhinocode_remotepipe_"))
                        .count()
                })
                .unwrap_or(0);
            let guards_cfg = load_guards_config();

            let report = json!({
                "ok": live_count > 0,
                "version": update::CURRENT_VERSION,
                "update": update_status,
                "applied_pending_revit_years": pending_report.applied,
                "pending_revit_years": pending_report.still_pending,
                "revit_versions": versions,
                "live_daemons": live_count,
                "targets": targets,
                "python_available": py_ok,
                "rhino3dm_available": rhino3dm_ok,
                "rhinocode_exe": rhinocode_exe.as_ref().map(|p| p.to_string_lossy().to_string()),
                "rhinocode_live_instances": rhinocode_live_count,
                "guards": guards_cfg
            });

            if json_mode {
                println!("{}", serde_json::to_string(&report).unwrap());
            } else {
                println!("bimpipe doctor (v{})", update::CURRENT_VERSION);
                for v in report["revit_versions"].as_array().unwrap() {
                    let pending_tag = if v["dll_update_pending"].as_bool() == Some(true) {
                        " [update pending restart]"
                    } else {
                        ""
                    };
                    println!(
                        "  Revit {} : exe={} manifest={} dll={}{}",
                        v["year"].as_str().unwrap(),
                        v["revit_installed"],
                        v["manifest_installed"],
                        v["dll_installed"],
                        pending_tag
                    );
                }
                println!("  Live daemons : {}", live_count);
                println!("  Python       : {} (rhino3dm={})", py_ok, rhino3dm_ok);
                println!(
                    "  RhinoCode    : {} (live instances={})",
                    rhinocode_exe.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "not found".into()),
                    rhinocode_live_count
                );
                let g_docs = guards_cfg["read_only_docs"].as_array().map(|a| a.len()).unwrap_or(0);
                let g_pids = guards_cfg["read_only_pids"].as_array().map(|a| a.len()).unwrap_or(0);
                let g_vers = guards_cfg["read_only_versions"].as_array().map(|a| a.len()).unwrap_or(0);
                println!("  Guards (R/O) : docs={} pids={} versions={}", g_docs, g_pids, g_vers);
                if update_status.update_available {
                    if let Some(ref latest) = update_status.latest_version {
                        println!(
                            "  Update       : v{} available -> run 'bimpipe update'",
                            latest
                        );
                    }
                } else if let Some(ref latest) = update_status.latest_version {
                    println!("  Update       : up to date (v{})", latest);
                }
                if !pending_report.applied.is_empty() {
                    println!(
                        "  Staged DLLs  : applied pending Revit {} update",
                        pending_report.applied.join(", ")
                    );
                }
            }

            Ok(if live_count > 0 { EXIT_OK } else { EXIT_UNREACHABLE })
        }

        Commands::Guard { action } => {
            let mut cfg = load_guards_config();
            match action {
                GuardAction::Status => {}
                GuardAction::Lock { doc_pattern, pid, revit } => {
                    if let Some(dp) = doc_pattern.as_deref().or(cli.doc.as_deref()) {
                        push_unique_str(cfg["read_only_docs"].as_array_mut().unwrap(), dp);
                    }
                    if let Some(p) = pid {
                        push_unique_str(cfg["read_only_pids"].as_array_mut().unwrap(), &p.to_string());
                    }
                    if let Some(rv) = revit {
                        push_unique_str(cfg["read_only_versions"].as_array_mut().unwrap(), rv);
                    }
                    save_guards_config(&cfg).map_err(|e| CliError::new(EXIT_INTERNAL, "IO_ERROR", e))?;
                }
                GuardAction::Unlock { doc_pattern, pid, revit, all } => {
                    if *all {
                        cfg = empty_guards_config();
                    } else {
                        if let Some(dp) = doc_pattern.as_deref().or(cli.doc.as_deref()) {
                            remove_ci_str(cfg["read_only_docs"].as_array_mut().unwrap(), dp);
                        }
                        if let Some(p) = pid {
                            remove_ci_str(cfg["read_only_pids"].as_array_mut().unwrap(), &p.to_string());
                        }
                        if let Some(rv) = revit {
                            remove_ci_str(cfg["read_only_versions"].as_array_mut().unwrap(), rv);
                        }
                    }
                    save_guards_config(&cfg).map_err(|e| CliError::new(EXIT_INTERNAL, "IO_ERROR", e))?;
                }
            }

            let out = json!({
                "ok": true,
                "path": guards_file_path().to_string_lossy(),
                "guards": cfg
            });
            if json_mode {
                println!("{}", serde_json::to_string(&out).unwrap());
            } else {
                println!("Read-only guards ({}):", guards_file_path().display());
                println!("  docs     : {:?}", cfg["read_only_docs"]);
                println!("  pids     : {:?}", cfg["read_only_pids"]);
                println!("  versions : {:?}", cfg["read_only_versions"]);
            }
            Ok(EXIT_OK)
        }

        Commands::Up { revit, file, timeout, allow_multiple } => {
            let _ = update::apply_pending_revit_dlls();
            let (status, target) = launch::ensure_revit_up(revit, file.as_deref(), *timeout, *allow_multiple)
                .map_err(|e| {
                    CliError::unreachable(
                        "LAUNCH_FAILED",
                        e,
                        "Check Revit installation and Bimpipe add-in manifest via 'bimpipe doctor', or inspect 'bimpipe logs --daemon'.",
                    )
                })?;
            if json_mode {
                println!("{}", json!({ "ok": true, "status": status, "target": target }));
            } else {
                println!(
                    "Revit {} ready ({}): PID {} pipe={} ping={:.2}ms",
                    revit,
                    status,
                    target.meta.pid,
                    target.meta.pipe_name,
                    target.ping_ms.unwrap_or(0.0)
                );
            }
            Ok(EXIT_OK)
        }

        Commands::Ping => {
            let target = pipe::resolve_target(cli.target.as_deref())?;
            let resp = pipe::call_pipe(&target.meta.pipe_name, "ping", json!({}), 2000).map_err(pipe_err)?;
            output_rpc(&resp, json_mode, "ping")
        }

        Commands::Info { timeout_ms, strict_ui } => {
            let target = pipe::resolve_target(cli.target.as_deref())?;
            let resp = pipe::call_pipe(
                &target.meta.pipe_name,
                "info",
                json!({ "timeout_ms": timeout_ms, "strict_ui": strict_ui }),
                *timeout_ms + 2000,
            )
            .map_err(pipe_err)?;
            output_rpc(&resp, json_mode, "info")
        }

        Commands::Doc { action } => {
            let target = pipe::resolve_target(cli.target.as_deref())?;
            let (method, params) = match action {
                DocAction::New { save, template } => (
                    "new_document",
                    json!({
                        "save_path": abs_str(save),
                        "template": template.as_ref().map(|p| abs_str(p)).unwrap_or_default()
                    }),
                ),
                DocAction::Open { path } => ("open_document", json!({ "path": abs_str(path) })),
                DocAction::Save { path } => (
                    "save_document",
                    json!({
                        "path": path.as_ref().map(|p| abs_str(p)).unwrap_or_default(),
                        "expected_doc": cli.doc.as_deref().unwrap_or("")
                    }),
                ),
            };
            let resp = pipe::call_pipe(&target.meta.pipe_name, method, params, 65000).map_err(pipe_err)?;
            output_rpc(&resp, json_mode, method)
        }

        Commands::Pull {
            catalog,
            categories,
            tracked_only,
            include_inserts,
            inserts_as_instances,
            include_links,
            params,
            ndjson,
            units,
            origin,
            out,
        } => {
            let target = pipe::resolve_target(cli.target.as_deref())?;
            let resp = if *catalog {
                pipe::call_pipe(
                    &target.meta.pipe_name,
                    "catalog",
                    json!({ "limit": 200, "expected_doc": cli.doc.as_deref().unwrap_or("") }),
                    15000,
                )
            } else {
                let cats: Vec<String> = categories
                    .as_deref()
                    .map(|s| s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())
                    .unwrap_or_default();
                let extra_params: Vec<String> = params
                    .as_deref()
                    .map(|s| s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())
                    .unwrap_or_default();
                pipe::call_pipe(
                    &target.meta.pipe_name,
                    "pull",
                    json!({
                        "categories": cats,
                        "tracked_only": tracked_only,
                        "include_inserts": include_inserts,
                        "inserts_as_instances": inserts_as_instances,
                        "include_links": include_links,
                        "extra_params": extra_params,
                        "units": units,
                        "origin": origin,
                        "expected_doc": cli.doc.as_deref().unwrap_or("")
                    }),
                    60000,
                )
            }
            .map_err(pipe_err)?;

            check_rpc_ok(&resp)?;
            let payload = resp.get("result").cloned().unwrap_or(Value::Null);
            let serialized = if *ndjson && !*catalog {
                ir::serialize_ndjson(&payload).map_err(|e| {
                    CliError::new(
                        EXIT_INTERNAL,
                        "SERIALIZATION_ERROR",
                        format!("Failed serializing Scene/BIM IR as NDJSON: {}", e),
                    )
                })?
            } else if out.is_some() {
                serde_json::to_string_pretty(&payload).unwrap()
            } else {
                serde_json::to_string(&payload).unwrap()
            };

            if let Some(out_path) = out {
                let file_bytes = if *ndjson && !*catalog {
                    format!("{}\n", serialized)
                } else {
                    serialized
                };
                fs::write(out_path, &file_bytes).map_err(|e| {
                    CliError::new(
                        EXIT_INTERNAL,
                        "IO_ERROR",
                        format!("Failed writing '{}': {}", out_path.display(), e),
                    )
                })?;
                eprintln!("Wrote {} bytes -> {}", file_bytes.len(), out_path.display());
            } else {
                println!("{}", serialized);
            }
            Ok(EXIT_OK)
        }

        Commands::Plan { input, prune, fallback_types, detailed_exitcode } => {
            let loaded = ir::load_ir(input.as_deref())?;
            let target = pipe::resolve_target(cli.target.as_deref())?;
            let mut base_params = Map::new();
            base_params.insert("prune".into(), Value::Bool(*prune));
            base_params.insert("fallback_types".into(), Value::Bool(*fallback_types));
            base_params.insert(
                "expected_doc".into(),
                Value::String(cli.doc.as_deref().unwrap_or("").to_string()),
            );
            let (rpc_params, oob_tmp) = prepare_ir_rpc_params(&loaded.doc, base_params)?;
            let pipe_res = pipe::call_pipe(&target.meta.pipe_name, "plan", rpc_params, 35000);
            if let Some(tmp) = oob_tmp {
                let _ = fs::remove_file(tmp);
            }
            let resp = pipe_res.map_err(pipe_err)?;

            check_rpc_ok(&resp)?;
            let res = &resp["result"];
            if json_mode {
                println!("{}", serde_json::to_string(&resp).unwrap());
            } else {
                print_plan_human(res, resp["latency_ms"].as_f64().unwrap_or(0.0));
            }

            let has_changes = res["has_changes"].as_bool().unwrap_or(false);
            let missing_lvls = res["missing_levels"].as_array().map(|a| a.len()).unwrap_or(0);
            let missing_types = res["missing_types"].as_array().map(|a| a.len()).unwrap_or(0);
            if *detailed_exitcode && (has_changes || missing_lvls > 0 || (!fallback_types && missing_types > 0)) {
                return Ok(EXIT_VALIDATION_OR_DIFF);
            }
            Ok(EXIT_OK)
        }

        Commands::Apply { input, prune, fallback_types, no_annotations, colors, strict } => {
            let loaded = ir::load_ir(input.as_deref())?;
            let target = pipe::resolve_target(cli.target.as_deref())?;
            let mut base_params = Map::new();
            base_params.insert("prune".into(), Value::Bool(*prune));
            base_params.insert("fallback_types".into(), Value::Bool(*fallback_types));
            base_params.insert("apply_annotations".into(), Value::Bool(!no_annotations));
            base_params.insert("apply_colors".into(), Value::Bool(*colors));
            base_params.insert("base_dir".into(), Value::String(loaded.base_dir));
            base_params.insert(
                "expected_doc".into(),
                Value::String(cli.doc.as_deref().unwrap_or("").to_string()),
            );
            let (rpc_params, oob_tmp) = prepare_ir_rpc_params(&loaded.doc, base_params)?;
            let pipe_res = pipe::call_pipe(&target.meta.pipe_name, "apply", rpc_params, 125000);
            if let Some(tmp) = oob_tmp {
                let _ = fs::remove_file(tmp);
            }
            let resp = pipe_res.map_err(pipe_err)?;

            check_rpc_ok(&resp)?;
            let res = &resp["result"];
            if json_mode {
                println!("{}", serde_json::to_string(&resp).unwrap());
            } else {
                print_apply_human(res, &resp["warnings"], resp["latency_ms"].as_f64().unwrap_or(0.0));
            }

            let failed = res["summary"]["failed"].as_u64().unwrap_or(0);
            let fallback_used = res["results"]
                .as_array()
                .map(|arr| arr.iter().any(|r| r["used_mesh_fallback"].as_bool() == Some(true)))
                .unwrap_or(false);

            if failed > 0 || (*strict && fallback_used) {
                return Ok(EXIT_PARTIAL);
            }
            Ok(EXIT_OK)
        }

        Commands::Capture {
            out,
            view,
            view_name,
            width,
            style,
            detail,
            sync_keys,
            padding_mm,
            no_section_box,
            all_elements,
        } => {
            let target = pipe::resolve_target(cli.target.as_deref())?;
            let keys: Vec<String> = sync_keys
                .as_deref()
                .map(|s| s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())
                .unwrap_or_default();
            let resp = pipe::call_pipe(
                &target.meta.pipe_name,
                "capture_views",
                json!({
                    "out_path": abs_str(out),
                    "view_mode": view,
                    "view_name": view_name.as_deref().unwrap_or(""),
                    "width_px": width,
                    "display_style": style,
                    "detail_level": detail,
                    "sync_keys": keys,
                    "padding_mm": padding_mm,
                    "section_box": !no_section_box,
                    "tracked_only_box": !all_elements,
                    "expected_doc": cli.doc.as_deref().unwrap_or("")
                }),
                65000,
            )
            .map_err(pipe_err)?;

            check_rpc_ok(&resp)?;
            if json_mode {
                println!("{}", serde_json::to_string(&resp).unwrap());
            } else {
                let res = &resp["result"];
                println!(
                    "Captured '{}' ({}, {} px, {} bytes, section_box={}) -> {} ({:.1} ms)",
                    res["view_name"].as_str().unwrap_or("?"),
                    res["display_style"].as_str().unwrap_or("?"),
                    res["width_px"].as_u64().unwrap_or(0),
                    res["file_size_bytes"].as_u64().unwrap_or(0),
                    res["section_box_applied"].as_bool().unwrap_or(false),
                    res["path"].as_str().unwrap_or("?"),
                    resp["latency_ms"].as_f64().unwrap_or(0.0),
                );
            }
            Ok(EXIT_OK)
        }

        Commands::Export(e) => {
            let target = pipe::resolve_target(cli.target.as_deref())?;

            if e.list {
                let resp = pipe::call_pipe(
                    &target.meta.pipe_name,
                    "export_catalog",
                    json!({ "expected_doc": cli.doc.as_deref().unwrap_or("") }),
                    25000,
                )
                .map_err(pipe_err)?;
                check_rpc_ok(&resp)?;
                if json_mode {
                    println!("{}", serde_json::to_string(&resp).unwrap());
                } else {
                    export::print_catalog_human(&resp["result"], resp["latency_ms"].as_f64().unwrap_or(0.0));
                }
                return Ok(EXIT_OK);
            }

            let opts = export::ExportCliOpts {
                profile: e.profile.as_deref(),
                out: e.out.as_deref(),
                plan: e.plan,
                kind: e.kind.as_deref(),
                view_set: e.view_set.as_deref(),
                where_clauses: &e.where_clauses,
                sort_by: e.sort_by.as_deref(),
                include_links: e.include_links,
                formats: e.formats.as_deref(),
                combine: e.combine,
                combine_only: e.combine_only,
                combine_by: e.combine_by.as_deref(),
                naming: e.naming.as_deref(),
                folder_by: e.folder_by.as_deref(),
                translit: e.translit,
                dwg_setup: e.dwg_setup.as_deref(),
                no_merge_dwg: e.no_merge_dwg,
                keep_pcp: e.keep_pcp,
                color: e.color.as_deref(),
                zip: e.zip,
                no_manifest: e.no_manifest,
                ifc_view: e.ifc_view.as_deref(),
                ifc_version: e.ifc_version.as_deref(),
                nwc_view: e.nwc_view.as_deref(),
                expected_doc: cli.doc.as_deref(),
            };
            let params = export::build_export_params(&opts).map_err(|err| {
                CliError::validation(
                    "INVALID_EXPORT_CONFIG",
                    err,
                    "Check --out, --formats, and --profile YAML syntax (see schema/examples/export-profile.example.yaml).",
                    None,
                )
            })?;

            let timeout_ms = if e.plan { 30000 } else { 610000 };
            let resp = pipe::call_pipe(&target.meta.pipe_name, "batch_export", params, timeout_ms)
                .map_err(pipe_err)?;
            check_rpc_ok(&resp)?;

            if json_mode {
                println!("{}", serde_json::to_string(&resp).unwrap());
            } else {
                export::print_export_human(
                    &resp["result"],
                    &resp["warnings"],
                    resp["latency_ms"].as_f64().unwrap_or(0.0),
                );
            }
            Ok(EXIT_OK)
        }

        Commands::Clash(c) => run_clash(cli, c, json_mode),

        Commands::Logs { tail, errors, method, since, daemon, clear } => {
            let opts = logs::LogsOpts {
                tail: *tail,
                errors_only: *errors,
                method: method.as_deref(),
                since: since.as_deref(),
                daemon: *daemon,
                clear: *clear,
            };
            logs::run_logs(&opts, json_mode)
        }

        Commands::Watch { path, cmd, apply, prune, fallback_types, interval_ms } => {
            if !path.exists() {
                return Err(CliError::validation(
                    "WATCH_PATH_NOT_FOUND",
                    format!("Watch path '{}' does not exist.", path.display()),
                    "Pass an existing .3dm, .py, .ir.json, or .blend file path.",
                    Some(json!({ "path": path.to_string_lossy() })),
                ));
            }
            eprintln!("Watching '{}' (mode={}, interval={}ms). Press Ctrl+C to stop.", path.display(), if *apply { "apply" } else { "plan" }, interval_ms);
            let mut last_sig: Option<(u64, u64)> = None;
            loop {
                let sig = file_signature(path);
                if sig.is_some() && sig != last_sig {
                    last_sig = sig;
                    eprintln!("[watch] Change detected -> running sync...");
                    let ir_res: Result<ir::LoadedIr, CliError> = match cmd {
                        Some(shell_cmd) => {
                            let out = Command::new("powershell")
                                .args(["-NoProfile", "-Command", shell_cmd])
                                .output()
                                .map_err(|e| CliError::new(EXIT_INTERNAL, "PRODUCER_ERROR", format!("Producer failed: {}", e)));
                            match out {
                                Ok(o) if o.status.success() => {
                                    let stdout = String::from_utf8_lossy(&o.stdout).to_string();
                                    match ir::parse_ir_or_ndjson(&stdout) {
                                        Ok(mut doc) => ir::validate_and_enrich_ir(&mut doc).map(|_| ir::LoadedIr {
                                            doc,
                                            base_dir: path.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
                                        }),
                                        Err(e) => Err(e),
                                    }
                                }
                                Ok(o) => Err(CliError::new(
                                    EXIT_INTERNAL,
                                    "PRODUCER_FAILED",
                                    format!("Producer exited {}: {}", o.status, String::from_utf8_lossy(&o.stderr).trim()),
                                )),
                                Err(e) => Err(e),
                            }
                        }
                        None => ir::load_ir(Some(path.as_path())),
                    };

                    match ir_res {
                        Ok(loaded) => match pipe::resolve_target(cli.target.as_deref()) {
                            Ok(target) => {
                                let method = if *apply { "apply" } else { "plan" };
                                let mut base_params = Map::new();
                                base_params.insert("prune".into(), Value::Bool(*prune));
                                base_params.insert("fallback_types".into(), Value::Bool(*fallback_types));
                                base_params.insert("base_dir".into(), Value::String(loaded.base_dir));
                                base_params.insert(
                                    "expected_doc".into(),
                                    Value::String(cli.doc.as_deref().unwrap_or("").to_string()),
                                );
                                match prepare_ir_rpc_params(&loaded.doc, base_params) {
                                    Ok((params, oob_tmp)) => {
                                        let pipe_res = pipe::call_pipe(&target.meta.pipe_name, method, params, 125000);
                                        if let Some(tmp) = oob_tmp {
                                            let _ = fs::remove_file(tmp);
                                        }
                                        match pipe_res {
                                            Ok(resp) if resp["ok"].as_bool() == Some(true) => {
                                                if *apply {
                                                    print_apply_human(&resp["result"], &resp["warnings"], resp["latency_ms"].as_f64().unwrap_or(0.0));
                                                } else {
                                                    print_plan_human(&resp["result"], resp["latency_ms"].as_f64().unwrap_or(0.0));
                                                }
                                            }
                                            Ok(resp) => {
                                                let err = CliError::from_rpc(&resp);
                                                eprintln!("[watch] Revit RPC error [{}]: {}", err.code, err.message);
                                                if let Some(h) = &err.hint {
                                                    eprintln!("  hint: {}", h);
                                                }
                                            }
                                            Err(e) => eprintln!("[watch] Pipe error: {}", e),
                                        }
                                    }
                                    Err(e) => eprintln!("[watch] IR transport error [{}]: {}", e.code, e.message),
                                }
                            }
                            Err(e) => {
                                eprintln!("[watch] Target unavailable [{}]: {}", e.code, e.message);
                                if let Some(h) = &e.hint {
                                    eprintln!("  hint: {}", h);
                                }
                            }
                        },
                        Err(e) => {
                            eprintln!("[watch] IR error [{}]: {}", e.code, e.message);
                            if let Some(h) = &e.hint {
                                eprintln!("  hint: {}", h);
                            }
                        }
                    }
                }
                thread::sleep(Duration::from_millis(*interval_ms));
            }
        }

        Commands::Update(update_args) => update::run_update(update_args, json_mode),
    }
}

fn check_rpc_ok(resp: &Value) -> Result<(), CliError> {
    if resp.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    Err(CliError::from_rpc(resp))
}

fn output_rpc(resp: &Value, json_mode: bool, label: &str) -> Result<u8, CliError> {
    check_rpc_ok(resp)?;
    if json_mode {
        println!("{}", serde_json::to_string(resp).unwrap());
    } else {
        let lat = resp["latency_ms"].as_f64().unwrap_or(0.0);
        println!("[{}] ok ({:.2} ms)", label, lat);
        println!("{}", serde_json::to_string_pretty(&resp["result"]).unwrap());
    }
    Ok(EXIT_OK)
}

fn run_clash(cli: &Cli, c: &ClashArgs, json_mode: bool) -> Result<u8, CliError> {
    if c.incremental && c.base.is_none() {
        return Err(CliError::validation(
            "MISSING_BASE_IR",
            "--incremental requires --base <BASE_IR_PATH>.",
            "Pass --base <frozen_base.ir.json> alongside --incremental (and a candidate IR file or '-' for stdin).",
            None,
        ));
    }

    let mut cfg = if let Some(mat_path) = &c.matrix {
        clash::load_matrix_file(mat_path)?
    } else {
        clash::ClashMatrixConfig {
            cluster_radius_mm: c.cluster_radius_mm,
            ignore_joined: !c.include_joined,
            ignore_hosted: true,
            ignore_construction_joints: !c.no_joint_exclusions,
            rules: Vec::new(),
        }
    };
    if c.include_joined {
        cfg.ignore_joined = false;
    }
    if c.no_joint_exclusions {
        cfg.ignore_construction_joints = false;
    }

    let dim_hints = match &c.catalog {
        Some(cat_path) => Some(clash::load_catalog_dimensions(cat_path)?),
        None => None,
    };

    if let Some(base_path) = &c.base {
        if cfg.rules.is_empty() {
            let mode = c.mode.clone().unwrap_or_else(|| "all".into());
            cfg.rules.push(clash::ClashRule {
                name: "Default All".into(),
                mode,
                tolerance_mm: c.tolerance_mm,
                clearance_mm: c.clearance_mm,
                severity: None,
                set_a: clash::SetFilter::default(),
                set_b: clash::SetFilter::default(),
            });
        }
        let base_loaded = ir::load_ir(Some(base_path.as_path()))?;
        let new_loaded = ir::load_ir(c.input.as_deref())?;
        let base_bodies = clash::bodies_from_ir_with_hints(&base_loaded.doc, "base", dim_hints.as_ref());
        let new_bodies = clash::bodies_from_ir_with_hints(&new_loaded.doc, "candidate", dim_hints.as_ref());
        let report = clash::run_incremental_clash(&base_bodies, &new_bodies, &cfg);

        if json_mode {
            println!("{}", serde_json::to_string(&report).unwrap());
        } else {
            clash::print_incremental_clash_human(&report);
        }

        if c.fail_on_clash && !report.errors.is_empty() {
            return Ok(EXIT_VALIDATION_OR_DIFF);
        }
        return Ok(EXIT_OK);
    }

    let mut bodies: Vec<clash::ClashBody> = Vec::new();
    let mut live_pipe_name: Option<String> = None;

    if c.revit {
        let target = pipe::resolve_target(cli.target.as_deref())?;
        live_pipe_name = Some(target.meta.pipe_name.clone());
        let cache_path = std::env::temp_dir().join(format!(
            "bimpipe_clash_cache_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        ));
        let cats: Vec<String> = c
            .categories
            .as_deref()
            .map(|s| s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();
        let sks: Vec<String> = c
            .sync_keys
            .as_deref()
            .map(|s| s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();

        let resp = pipe::call_pipe(
            &target.meta.pipe_name,
            "pull_clash_geometry",
            json!({
                "out_path": cache_path.to_string_lossy(),
                "include_links": !c.no_links,
                "tracked_only": c.tracked_only,
                "categories": cats,
                "sync_keys": sks,
                "expected_doc": cli.doc.as_deref().unwrap_or("")
            }),
            125000,
        )
        .map_err(pipe_err)?;
        check_rpc_ok(&resp)?;

        let revit_bodies = clash::bodies_from_revit_cache(&cache_path)?;
        let _ = fs::remove_file(&cache_path);
        bodies.extend(revit_bodies);
    } else if c.set_a.is_some() || c.set_b.is_some() {
        let pa = c.set_a.as_deref().ok_or_else(|| {
            CliError::validation(
                "MISSING_SET_A",
                "Both --set-a and --set-b must be specified for cross-model clash checking.",
                "Pass --set-a model_a.ir.json --set-b model_b.ir.json",
                None,
            )
        })?;
        let pb = c.set_b.as_deref().ok_or_else(|| {
            CliError::validation(
                "MISSING_SET_B",
                "Both --set-a and --set-b must be specified for cross-model clash checking.",
                "Pass --set-a model_a.ir.json --set-b model_b.ir.json",
                None,
            )
        })?;
        let loaded_a = ir::load_ir(Some(pa))?;
        let loaded_b = ir::load_ir(Some(pb))?;
        if let Some(hints) = dim_hints.as_ref() {
            bodies.extend(clash::bodies_from_ir_with_hints(&loaded_a.doc, "set_a", Some(hints)));
            bodies.extend(clash::bodies_from_ir_with_hints(&loaded_b.doc, "set_b", Some(hints)));
        } else {
            bodies.extend(clash::bodies_from_ir(&loaded_a.doc, "set_a"));
            bodies.extend(clash::bodies_from_ir(&loaded_b.doc, "set_b"));
        }

        if cfg.rules.is_empty() {
            let mode = c.mode.clone().unwrap_or_else(|| {
                if c.clearance_mm > 0.0 {
                    "all".into()
                } else {
                    "hard".into()
                }
            });
            cfg.rules.push(clash::ClashRule {
                name: "set_a vs set_b".into(),
                mode,
                tolerance_mm: c.tolerance_mm,
                clearance_mm: c.clearance_mm,
                severity: None,
                set_a: clash::SetFilter {
                    sources: vec!["set_a".into()],
                    ..Default::default()
                },
                set_b: clash::SetFilter {
                    sources: vec!["set_b".into()],
                    ..Default::default()
                },
            });
        }
    } else {
        let loaded = ir::load_ir(c.input.as_deref())?;
        if let Some(hints) = dim_hints.as_ref() {
            bodies.extend(clash::bodies_from_ir_with_hints(&loaded.doc, "ir", Some(hints)));
        } else {
            bodies.extend(clash::bodies_from_ir(&loaded.doc, "ir"));
        }
    }

    if cfg.rules.is_empty() {
        let mode = c.mode.clone().unwrap_or_else(|| "all".into());
        cfg.rules.push(clash::ClashRule {
            name: "Default All".into(),
            mode,
            tolerance_mm: c.tolerance_mm,
            clearance_mm: c.clearance_mm,
            severity: None,
            set_a: clash::SetFilter::default(),
            set_b: clash::SetFilter::default(),
        });
    }

    let mut report = clash::run_clash_detection(&bodies, &cfg);

    // Optional native Revit 3D screenshots for top clusters (embedded into BCF 2.1)
    if let (Some(cap_dir), Some(pipe_name)) = (&c.capture_dir, &live_pipe_name) {
        let _ = fs::create_dir_all(cap_dir);
        for cl in report.clusters.iter_mut().take(c.capture_limit) {
            let mut keys: Vec<String> = Vec::new();
            for f in report.clashes.iter().filter(|x| x.cluster_id == cl.cluster_id) {
                if !f.element_a.sync_key.is_empty() && !keys.contains(&f.element_a.sync_key) {
                    keys.push(f.element_a.sync_key.clone());
                }
                if !f.element_b.sync_key.is_empty() && !keys.contains(&f.element_b.sync_key) {
                    keys.push(f.element_b.sync_key.clone());
                }
            }
            if keys.is_empty() {
                continue;
            }
            let png = cap_dir.join(format!("{}.png", cl.cluster_id));
            let resp = pipe::call_pipe(
                pipe_name,
                "capture_views",
                json!({
                    "out_path": abs_str(&png),
                    "view_mode": "iso3d",
                    "width_px": 1000,
                    "display_style": "shaded",
                    "detail_level": "fine",
                    "sync_keys": keys,
                    "padding_mm": 1200.0,
                    "section_box": true,
                    "tracked_only_box": false,
                    "expected_doc": cli.doc.as_deref().unwrap_or("")
                }),
                45000,
            );
            if let Ok(r) = resp {
                if r.get("ok").and_then(Value::as_bool) == Some(true) && png.exists() {
                    let s = abs_str(&png);
                    cl.snapshot_path = Some(s.clone());
                    for f in report.clashes.iter_mut().filter(|x| x.cluster_id == cl.cluster_id) {
                        f.snapshot_path = Some(s.clone());
                    }
                }
            }
        }
    }

    if let Some(bcf_path) = &c.bcf {
        bcf::write_bcf_zip(bcf_path, &report)?;
    }
    if let Some(csv_path) = &c.csv {
        bcf::write_csv_report(csv_path, &report)?;
    }
    if let Some(html_path) = &c.html {
        bcf::write_html_report(html_path, &report)?;
    }

    if json_mode {
        println!("{}", serde_json::to_string(&report).unwrap());
    } else {
        clash::print_clash_human(&report);
        if let Some(p) = &c.bcf {
            println!("  BCF 2.1 -> {}", p.display());
        }
        if let Some(p) = &c.html {
            println!("  HTML    -> {}", p.display());
        }
        if let Some(p) = &c.csv {
            println!("  CSV     -> {}", p.display());
        }
    }

    if c.fail_on_clash && report.summary.total_clashes > 0 {
        return Ok(EXIT_VALIDATION_OR_DIFF);
    }
    Ok(EXIT_OK)
}

fn print_plan_human(res: &Value, latency_ms: f64) {
    let s = &res["summary"];
    println!(
        "Plan on '{}' ({:.1} ms): +{} create, ~{} update, -{} delete, ={} noop (total {})",
        res["document"].as_str().unwrap_or("?"),
        latency_ms,
        s["create"].as_u64().unwrap_or(0),
        s["update"].as_u64().unwrap_or(0),
        s["delete"].as_u64().unwrap_or(0),
        s["noop"].as_u64().unwrap_or(0),
        s["total"].as_u64().unwrap_or(0),
    );
    if let Some(changes) = res["changes"].as_array() {
        for c in changes {
            let act = c["action"].as_str().unwrap_or("");
            if act == "noop" {
                continue;
            }
            let sym = match act {
                "create" => "+",
                "update" => "~",
                "delete" => "-",
                _ => "?",
            };
            println!(
                "  {} {:<14} {}",
                sym,
                c["kind"].as_str().unwrap_or(""),
                c["sync_key"].as_str().unwrap_or("")
            );
        }
    }
    if let Some(ml) = res["missing_levels"].as_array() {
        if !ml.is_empty() {
            println!("  ! Missing levels: {:?}", ml);
        }
    }
    if let Some(mt) = res["missing_types"].as_array() {
        if !mt.is_empty() {
            println!("  ! Missing types ({}) — pass --fallback-types or update mapping.yaml:", mt.len());
            for item in mt.iter().take(10) {
                println!("    - {} ({}: {})", item["sync_key"].as_str().unwrap_or(""), item["kind"].as_str().unwrap_or(""), item["requested"].as_str().unwrap_or(""));
            }
        }
    }
}

fn print_apply_human(res: &Value, warnings: &Value, latency_ms: f64) {
    let s = &res["summary"];
    println!(
        "Apply on '{}' ({:.1} ms): +{} created, ~{} updated, ↻{} recreated, -{} deleted, ={} skipped, !{} failed",
        res["document"].as_str().unwrap_or("?"),
        latency_ms,
        s["created"].as_u64().unwrap_or(0),
        s["updated"].as_u64().unwrap_or(0),
        s["recreated"].as_u64().unwrap_or(0),
        s["deleted"].as_u64().unwrap_or(0),
        s["skipped"].as_u64().unwrap_or(0),
        s["failed"].as_u64().unwrap_or(0),
    );
    if let Some(arr) = warnings.as_array() {
        if !arr.is_empty() {
            println!("  Warnings ({}):", arr.len());
            for w in arr.iter().take(15) {
                let code = w["code"].as_str().unwrap_or("");
                let code_part = if code.is_empty() { String::new() } else { format!(" ({})", code) };
                println!(
                    "    [{}]{} {} {}",
                    w["severity"].as_str().unwrap_or("warn"),
                    code_part,
                    w["sync_key"].as_str().unwrap_or(""),
                    w["message"].as_str().unwrap_or("")
                );
                if let Some(hint) = w["hint"].as_str() {
                    if !hint.is_empty() {
                        println!("      hint: {}", hint);
                    }
                }
            }
        }
    }
}

fn abs_str(p: &Path) -> String {
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    joined.to_string_lossy().to_string()
}

fn file_signature(p: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(p).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    Some((mtime, meta.len()))
}

fn find_rhinocode_exe() -> Option<PathBuf> {
    for ver in ["Rhino 9", "Rhino 9 WIP", "Rhino 8"] {
        let p = PathBuf::from(format!("C:\\Program Files\\{}\\System\\rhinocode.exe", ver));
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn guards_file_path() -> PathBuf {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(local).join("bimpipe").join("guards.json")
}

fn empty_guards_config() -> Value {
    json!({
        "read_only_docs": [],
        "read_only_pids": [],
        "read_only_versions": []
    })
}

fn load_guards_config() -> Value {
    let path = guards_file_path();
    let mut base = empty_guards_config();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
            for key in ["read_only_docs", "read_only_pids", "read_only_versions"] {
                if let Some(arr) = parsed.get(key).and_then(Value::as_array) {
                    base[key] = Value::Array(arr.clone());
                }
            }
        }
    }
    base
}

fn save_guards_config(cfg: &Value) -> Result<(), String> {
    let path = guards_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating guards dir: {}", e))?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| format!("Failed writing '{}': {}", path.display(), e))
}

fn push_unique_str(arr: &mut Vec<Value>, val: &str) {
    let v = val.trim();
    if v.is_empty() {
        return;
    }
    if !arr
        .iter()
        .any(|x| x.as_str().map(|s| s.eq_ignore_ascii_case(v)).unwrap_or(false))
    {
        arr.push(Value::String(v.to_string()));
    }
}

fn remove_ci_str(arr: &mut Vec<Value>, val: &str) {
    let v = val.trim();
    arr.retain(|x| !x.as_str().map(|s| s.eq_ignore_ascii_case(v)).unwrap_or(false));
}

fn oob_threshold_bytes() -> usize {
    std::env::var("BIMPIPE_OOB_THRESHOLD_BYTES")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_OOB_THRESHOLD_BYTES)
}

fn prepare_ir_rpc_params(
    ir_doc: &Value,
    base_params: Map<String, Value>,
) -> Result<(Value, Option<PathBuf>), CliError> {
    prepare_ir_rpc_params_with_threshold(ir_doc, base_params, oob_threshold_bytes())
}

fn prepare_ir_rpc_params_with_threshold(
    ir_doc: &Value,
    mut base_params: Map<String, Value>,
    threshold: usize,
) -> Result<(Value, Option<PathBuf>), CliError> {
    let serialized = serde_json::to_string(ir_doc).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "SERIALIZATION_ERROR",
            format!("Failed serializing Scene/BIM IR payload: {}", e),
        )
    })?;

    if serialized.len() > threshold {
        let ts = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
            + OOB_TEMP_SEQ.fetch_add(1, Ordering::Relaxed) as u128;
        let tmp_path = std::env::temp_dir().join(format!(
            "bimpipe_ir_{}_{}.json",
            std::process::id(),
            ts
        ));
        fs::write(&tmp_path, serialized.as_bytes()).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "IO_ERROR",
                format!(
                    "Failed writing out-of-band IR payload '{}': {}",
                    tmp_path.display(),
                    e
                ),
            )
        })?;
        base_params.insert(
            "ir_path".to_string(),
            Value::String(tmp_path.to_string_lossy().to_string()),
        );
        base_params.insert("delete_after_read".to_string(), Value::Bool(true));
        Ok((Value::Object(base_params), Some(tmp_path)))
    } else {
        base_params.insert("ir".to_string(), ir_doc.clone());
        Ok((Value::Object(base_params), None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_ir_rpc_params_switches_inline_vs_out_of_band() {
        let ir_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{ "sync_key": "level/L1", "kind": "level", "elevation": 0 }]
        });

        // Below threshold -> inline "ir"
        let mut base_small = Map::new();
        base_small.insert("prune".into(), Value::Bool(false));
        let (params_inline, tmp_inline) =
            prepare_ir_rpc_params_with_threshold(&ir_doc, base_small, 1024 * 1024)
                .expect("inline params");
        assert!(tmp_inline.is_none());
        assert_eq!(params_inline["ir"], ir_doc);
        assert!(params_inline.get("ir_path").is_none());

        // Above threshold -> out-of-band "ir_path" + "delete_after_read": true
        let mut base_big = Map::new();
        base_big.insert("prune".into(), Value::Bool(true));
        let (params_oob, tmp_oob) =
            prepare_ir_rpc_params_with_threshold(&ir_doc, base_big, 16)
                .expect("oob params");
        let tmp_path = tmp_oob.expect("temp file should be created");
        assert!(tmp_path.exists());
        assert!(params_oob.get("ir").is_none());
        assert_eq!(params_oob["delete_after_read"], Value::Bool(true));
        assert_eq!(
            params_oob["ir_path"].as_str().unwrap(),
            tmp_path.to_string_lossy()
        );

        let disk_raw = fs::read_to_string(&tmp_path).expect("read temp IR");
        let disk_val: Value = serde_json::from_str(&disk_raw).expect("valid JSON on disk");
        assert_eq!(disk_val, ir_doc);
        let _ = fs::remove_file(&tmp_path);
    }
}
