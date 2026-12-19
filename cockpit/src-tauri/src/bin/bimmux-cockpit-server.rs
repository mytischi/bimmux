//! Headless web & LAN Read-Only Team Review server (`bimmux-cockpit-server`).
//!
//! Usage:
//!   bimmux-cockpit-server --lan --port 8780 --project D:\Projects\House\model.bimc --watch
//!   bimmux-cockpit-server --port 8780 --project D:\Projects\House\model.ir.json

use bimmux_cockpit_lib::pipeline;
use bimmux_cockpit_lib::revit;
use bimmux_cockpit_lib::server::{self, detect_lan_ipv4, RouterCtx};
use bimmux_cockpit_lib::state::{generate_short_pin, AppState, ServerAccessMode};
use clap::Parser;
use std::net::SocketAddr;
use std::path::PathBuf;
use tokio::net::TcpListener;

#[derive(Parser, Debug)]
#[command(
    name = "bimmux-cockpit-server",
    version,
    about = "Headless web & LAN Read-Only review server for bimmux Cockpit ({arch++})."
)]
struct Args {
    /// Bind to 0.0.0.0 for office LAN team review (enforces strict Read-Only for Revit/FS/scripts; Tickets allowed)
    #[arg(long)]
    lan: bool,

    /// Port to listen on (default: 8780)
    #[arg(long, default_value_t = 8780)]
    port: u16,

    /// Optional access PIN/token for LAN review mode (pass --no-token to allow open LAN access)
    #[arg(long)]
    token: Option<String>,

    /// Disable access token on LAN review server
    #[arg(long)]
    no_token: bool,

    /// Project file(s) or folder(s) to load on startup (repeatable)
    #[arg(long = "project", short = 'p')]
    projects: Vec<PathBuf>,

    /// Enable live file watching on loaded projects
    #[arg(long)]
    watch: bool,
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let mode = if args.lan {
        ServerAccessMode::LanReadOnly
    } else {
        ServerAccessMode::DesktopLocal
    };

    let lan_tok = if args.lan {
        if args.no_token {
            None
        } else {
            Some(args.token.clone().unwrap_or_else(generate_short_pin))
        }
    } else {
        None
    };

    let session_tok = if args.lan {
        lan_tok.clone().unwrap_or_default()
    } else {
        args.token.unwrap_or_else(bimmux_cockpit_lib::state::generate_token)
    };

    let state = AppState::new(session_tok.clone(), lan_tok.clone());
    let dist_dir = bimmux_cockpit_lib::resolve_cockpit_dist_dir(&state.repo_root);

    for p in &args.projects {
        match pipeline::open_project_tab(
            state.clone(),
            p.to_string_lossy().to_string(),
            None,
            None,
            args.watch,
        )
        .await
        {
            Ok(sum) => eprintln!("[cockpit] Loaded tab '{}' ({})", sum.name, sum.source_path),
            Err(e) => eprintln!("[cockpit] Failed loading '{}': {}", p.display(), e),
        }
    }

    if mode == ServerAccessMode::DesktopLocal {
        let st_poll = state.clone();
        tokio::spawn(async move {
            loop {
                let _ = revit::poll_revit_targets(st_poll.clone()).await;
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            }
        });
    }

    let addr = if args.lan {
        SocketAddr::from(([0, 0, 0, 0], args.port))
    } else {
        SocketAddr::from(([127, 0, 0, 1], args.port))
    };

    let listener = TcpListener::bind(addr)
        .await
        .expect("Failed binding Cockpit server port");
    let bound_port = listener.local_addr().unwrap().port();
    *state.local_port.write().await = bound_port;

    let display_host = if args.lan {
        detect_lan_ipv4().unwrap_or_else(|| "127.0.0.1".to_string())
    } else {
        "127.0.0.1".to_string()
    };
    let frag = if session_tok.is_empty() {
        String::new()
    } else {
        format!("#token={}", session_tok)
    };
    println!(
        "{}",
        serde_json::json!({
            "ok": true,
            "mode": if args.lan { "lan_readonly" } else { "desktop_web" },
            "url": format!("http://{}:{}/{}", display_host, bound_port, frag),
            "port": bound_port,
            "read_only": args.lan,
        })
    );
    eprintln!(
        "bimmux Cockpit ({}) listening on http://{}:{}/{}",
        if args.lan { "LAN READ-ONLY REVIEW" } else { "LOCAL" },
        display_host,
        bound_port,
        frag
    );

    let ctx = RouterCtx {
        state,
        mode,
        bound_port,
        lan_token: lan_tok,
        dist_dir,
    };
    let app = server::build_router(ctx);
    axum::serve(listener, app).await.expect("Server error");
}
