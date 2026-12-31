pub(crate) use bimmux_clash as clash;
pub(crate) use bimmux_ir::{errors, ir, paths};
pub(crate) use bimmux_rpc::pipe;

mod apply_batches;
mod cli_args;
mod cmd_audit;
mod cmd_clash;
mod cmd_cockpit;
mod cmd_compare;
mod cmd_mcp;
mod cmd_misc;
mod cmd_render;
mod cmd_sync;
mod cmd_verify;
mod cmd_zones;
mod export;
mod family_map;
mod launch;
mod logs;
mod metrics;
mod pack_scene;
mod plugin;
mod project;
mod update;

use clap::Parser;
use cli_args::{command_name, Cli, Commands};
use errors::CliError;
use std::io::IsTerminal;
use std::process::ExitCode;

fn main() -> ExitCode {
    update::cleanup_stale_old_exe();
    let cli = Cli::parse();
    let json_mode = cli.json || !std::io::stdout().is_terminal();

    let code = match run(&cli, json_mode) {
        Ok(c) => c,
        Err(err) => {
            errors::record_cli_error(command_name(&cli.command), &err);
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string(&err.to_json_envelope()).unwrap()
                );
            } else {
                err.print_human();
                if let Some(extra) = cmd_sync::format_failed_elements_error_extra(&err) {
                    eprint!("{}", extra);
                }
            }
            err.exit_code
        }
    };

    ExitCode::from(code)
}

fn run(cli: &Cli, json_mode: bool) -> Result<u8, CliError> {
    match &cli.command {
        Commands::Targets => cmd_misc::run_targets(json_mode),
        Commands::Doctor => cmd_sync::run_doctor(cli.target.as_deref(), json_mode),
        Commands::Up {
            revit,
            file,
            timeout,
            allow_multiple,
        } => cmd_misc::run_up(revit, file.as_deref(), *timeout, *allow_multiple, json_mode),
        Commands::Ping => cmd_sync::run_ping(cli, json_mode),
        Commands::Info {
            timeout_ms,
            strict_ui,
        } => cmd_sync::run_info(cli, *timeout_ms, *strict_ui, json_mode),
        Commands::Guard { action } => cmd_misc::run_guard(cli, action, json_mode),
        Commands::Doc { action } => cmd_misc::run_doc(cli, action, json_mode),
        Commands::Pull(p) => cmd_sync::run_pull(cli, p),
        Commands::Plan {
            input,
            prune,
            fallback_types,
            no_annotations,
            detailed_exitcode,
            maps,
            no_auto_map,
            only,
            shared_params,
            families,
            baseline,
            delete_keys,
            keep_existing_levels,
        } => cmd_sync::run_plan(
            cli,
            input.as_deref(),
            *prune,
            *fallback_types,
            *no_annotations,
            *detailed_exitcode,
            maps,
            *no_auto_map,
            only,
            shared_params.as_deref(),
            *families,
            baseline.as_deref(),
            delete_keys,
            *keep_existing_levels,
            json_mode,
        ),
        Commands::Apply {
            input,
            prune,
            fallback_types,
            no_annotations,
            colors,
            strict,
            maps,
            no_auto_map,
            timeout_ms,
            batch_seconds,
            only,
            shared_params,
            families,
            allow_lossy,
            baseline,
            delete_keys,
            keep_existing_levels,
            keep_going,
        } => cmd_sync::run_apply(
            cli,
            input.as_deref(),
            *prune,
            *fallback_types,
            *no_annotations,
            *colors,
            *strict,
            maps,
            *no_auto_map,
            *timeout_ms,
            *batch_seconds,
            only,
            shared_params.as_deref(),
            *families,
            *allow_lossy,
            baseline.as_deref(),
            delete_keys,
            *keep_existing_levels,
            *keep_going,
            json_mode,
        ),
        Commands::Verify(v) => cmd_verify::run_verify(cli, v, json_mode),
        Commands::Capture(c) => cmd_sync::run_capture(cli, c, json_mode),
        Commands::Export(e) => cmd_misc::run_export(cli, e, json_mode),
        Commands::Clash(c) => cmd_clash::run_clash(cli, c, json_mode),
        Commands::PackScene(p) => pack_scene::run_pack_scene(p, json_mode),
        Commands::Map(m) => {
            family_map::run_map(cli, m, json_mode, plugin::read_bimcraft_via_plugin)
        }
        Commands::Metrics(m) => metrics::run_metrics(m, json_mode),
        Commands::Project(p) => project::run_project(p, json_mode),
        Commands::Logs {
            tail,
            errors,
            method,
            since,
            daemon,
            clear,
        } => cmd_misc::run_logs(
            *tail,
            *errors,
            method.as_deref(),
            since.as_deref(),
            *daemon,
            *clear,
            json_mode,
        ),
        Commands::Watch {
            path,
            cmd,
            apply,
            prune,
            fallback_types,
            drawings,
            only,
            no_annotations,
            colors,
            interval_ms,
            maps,
            no_auto_map,
            emit_ir,
            emit_only,
            also,
            once,
            shared_params,
        } => cmd_misc::run_watch(
            cli,
            &cmd_misc::WatchOptions {
                path,
                cmd: cmd.as_deref(),
                apply: *apply,
                prune: *prune,
                fallback_types: *fallback_types,
                drawings: *drawings,
                only,
                no_annotations: *no_annotations,
                colors: *colors,
                interval_ms: *interval_ms,
                maps,
                no_auto_map: *no_auto_map,
                emit_ir: emit_ir.as_deref(),
                emit_only: *emit_only,
                also,
                once: *once,
                shared_params: shared_params.as_deref(),
            },
        ),
        Commands::Update(update_args) => cmd_misc::run_update(update_args, json_mode),
        Commands::Mcp => cmd_mcp::run_mcp(),
        Commands::Render(r) => cmd_render::run_render(r),
        Commands::Cockpit(c) => cmd_cockpit::run_cockpit(c, json_mode),
        Commands::Audit(a) => cmd_audit::run_audit(a),
        Commands::Zones(z) => cmd_zones::run_zones(z, json_mode),
        Commands::Compare(c) => cmd_compare::run_compare(cli, c, json_mode),
        Commands::External(args) => plugin::run_external_plugin(args, cli.json),
    }
}
