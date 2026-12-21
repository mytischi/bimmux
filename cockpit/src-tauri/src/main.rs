#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use bimmux_cockpit_lib::{DesktopOptions, HeadlessOptions};
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "bimmux-cockpit",
    version,
    about = "Local-first multi-project BIM Cockpit (Tauri 2 desktop + --headless web/LAN review server)."
)]
struct CockpitCli {
    /// Optional model file(s) or project folder(s) to open on desktop startup
    pub inputs: Vec<PathBuf>,

    /// Open model file(s) or project folder(s) in desktop mode (repeatable)
    #[arg(long = "open")]
    pub open_paths: Vec<PathBuf>,

    /// Run headless web / LAN read-only review server without opening the Tauri desktop window
    #[arg(long)]
    headless: bool,

    /// Bind to 0.0.0.0 for office LAN team review (implies --headless; enforces strict Read-Only for Revit/FS/scripts)
    #[arg(long)]
    lan: bool,

    /// Port to listen on in --headless mode (default: 8780)
    #[arg(long, default_value_t = 8780)]
    port: u16,

    /// Optional access PIN/token for --headless / --lan mode (pass --no-token to allow open LAN access)
    #[arg(long)]
    token: Option<String>,

    /// Disable access token on LAN review server
    #[arg(long)]
    no_token: bool,

    /// Project file(s) or folder(s) to load on startup (repeatable, used in --headless mode)
    #[arg(long = "project", short = 'p')]
    projects: Vec<PathBuf>,

    /// Enable live file watching on loaded projects
    #[arg(long)]
    watch: bool,
}

#[cfg(windows)]
fn attach_parent_console_if_cli_args() {
    if std::env::args_os().len() > 1 {
        extern "system" {
            fn AttachConsole(dw_process_id: u32) -> i32;
        }
        unsafe {
            let _ = AttachConsole(0xFFFF_FFFF); // ATTACH_PARENT_PROCESS
        }
    }
}

fn main() {
    #[cfg(windows)]
    attach_parent_console_if_cli_args();

    let cli = CockpitCli::parse();
    if cli.headless || cli.lan {
        let mut projects = cli.projects;
        projects.extend(cli.open_paths);
        projects.extend(cli.inputs);
        bimmux_cockpit_lib::run_headless(HeadlessOptions {
            lan: cli.lan,
            port: cli.port,
            token: cli.token,
            no_token: cli.no_token,
            projects,
            watch: cli.watch,
        });
    } else {
        let mut open_paths = cli.open_paths;
        open_paths.extend(cli.projects);
        open_paths.extend(cli.inputs);
        bimmux_cockpit_lib::run_with_options(DesktopOptions {
            open_paths,
            watch: cli.watch,
        });
    }
}
