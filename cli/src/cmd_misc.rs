//! Miscellaneous command handlers: `targets`, `up`, `guard`, `doc`, `export`, `watch`, `logs`, `update`.

use crate::apply_batches;
use crate::cli_args::{Cli, DocAction, ExportArgs, GuardAction};
use crate::cmd_sync::{
    call_plan, check_rpc_ok, enforce_guards_for_target, enforce_guards_preflight,
    enforce_project_write_mode, filter_ir_by_only, output_rpc, pipe_err, print_apply_human,
    print_plan_human, resolve_and_validate_shared_params, OnlyFilterOutcome,
};
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK};
use crate::{export, family_map, ir, launch, logs, paths, pipe, plugin, update};
use bimmux_rpc::guards::{
    guards_file_path, try_load_guards_config, try_lock_guard, try_unlock_guard,
};
use notify::{Config as NotifyConfig, Event as NotifyEvent, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

pub fn run_targets(json_mode: bool) -> Result<u8, CliError> {
    let targets = pipe::probe_targets()
        .map_err(|e| CliError::new(EXIT_INTERNAL, "DISCOVERY_ERROR", e))?;
    if json_mode {
        println!("{}", serde_json::to_string(&targets).unwrap());
    } else if targets.is_empty() {
        println!("No Bimmux Revit daemon instances discovered.");
    } else {
        println!(
            "{:<8} {:<8} {:<7} {:<10} {:<10} DOCUMENT",
            "PID", "REVIT", "ALIVE", "INIT", "PING_MS"
        );
        for t in &targets {
            let ver = t.meta.revit_version.as_deref().unwrap_or("-");
            let init = t
                .live_initialized
                .map(|b| if b { "yes" } else { "no" })
                .unwrap_or("-");
            let ping = t
                .ping_ms
                .map(|ms| format!("{:.2}", ms))
                .unwrap_or_else(|| "-".into());
            let doc = t.live_active_document.as_deref().unwrap_or("(none)");
            println!(
                "{:<8} {:<8} {:<7} {:<10} {:<10} {}",
                t.meta.pid, ver, t.alive, init, ping, doc
            );
        }
    }
    Ok(EXIT_OK)
}

pub fn run_up(
    revit: &str,
    file: Option<&str>,
    timeout: u64,
    allow_multiple: bool,
    json_mode: bool,
) -> Result<u8, CliError> {
    let _ = update::apply_pending_revit_dlls();
    let (status, target) = launch::ensure_revit_up(revit, file, timeout, allow_multiple).map_err(
        |e| {
            CliError::unreachable(
                "LAUNCH_FAILED",
                e,
                "Check Revit installation and Bimmux add-in manifest via 'bimmux doctor', or inspect 'bimmux logs --daemon'.",
            )
        },
    )?;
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

pub fn run_guard(cli: &Cli, action: &GuardAction, json_mode: bool) -> Result<u8, CliError> {
    let cfg = match action {
        GuardAction::Status => try_load_guards_config()?,
        GuardAction::Lock {
            doc_pattern,
            pid,
            revit,
        } => try_lock_guard(
            doc_pattern.as_deref().or(cli.doc.as_deref()),
            *pid,
            revit.as_deref(),
        )?,
        GuardAction::Unlock {
            doc_pattern,
            pid,
            revit,
            all,
        } => try_unlock_guard(
            doc_pattern.as_deref().or(cli.doc.as_deref()),
            *pid,
            revit.as_deref(),
            *all,
        )?,
    };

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

pub fn run_doc(cli: &Cli, action: &DocAction, json_mode: bool) -> Result<u8, CliError> {
    if matches!(action, DocAction::Save { .. }) {
        enforce_project_write_mode(None, "doc save")?;
        enforce_guards_preflight(cli.doc.as_deref(), "doc save")?;
    }
    let target = pipe::resolve_target(cli.target.as_deref())?;
    if matches!(action, DocAction::Save { .. }) {
        enforce_guards_for_target(&target, cli.doc.as_deref(), "doc save")?;
    }
    let (method, params) = match action {
        DocAction::New { save, template } => (
            "new_document",
            json!({
                "save_path": paths::abs_path_string(save),
                "template": template.as_ref().map(|p| paths::abs_path_string(p)).unwrap_or_default()
            }),
        ),
        DocAction::Open { path } => (
            "open_document",
            json!({ "path": paths::abs_path_string(path) }),
        ),
        DocAction::Save { path } => (
            "save_document",
            json!({
                "path": path.as_ref().map(|p| paths::abs_path_string(p)).unwrap_or_default(),
                "expected_doc": cli.doc.as_deref().unwrap_or("")
            }),
        ),
    };
    let resp = pipe::call_pipe(&target.meta.pipe_name, method, params, 65000).map_err(pipe_err)?;
    output_rpc(&resp, json_mode, method)
}

pub fn run_export(cli: &Cli, e: &ExportArgs, json_mode: bool) -> Result<u8, CliError> {
    if e.list {
        let target = pipe::resolve_target(cli.target.as_deref())?;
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
            export::print_catalog_human(
                &resp["result"],
                resp["latency_ms"].as_f64().unwrap_or(0.0),
            );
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
    let params = export::build_export_params(&opts)?;

    let target = pipe::resolve_target(cli.target.as_deref())?;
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

fn is_bimc_file(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bimc") || e.eq_ignore_ascii_case("bimcraft"))
}

fn wait_for_stable_file(path: &Path, initial: (u64, u64)) -> Option<(u64, u64)> {
    let mut sig = initial;
    for _ in 0..4 {
        thread::sleep(Duration::from_millis(120));
        match file_signature(path) {
            Some(cur) if cur == sig => return Some(cur),
            Some(cur) => sig = cur,
            None => return None,
        }
    }
    Some(sig)
}

fn write_ir_atomic(out_path: &Path, doc: &Value) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let payload = serde_json::to_string_pretty(doc).map_err(|e| e.to_string())?;
    let tmp_path = out_path.with_extension("ir.tmp.json");
    fs::write(&tmp_path, payload.as_bytes()).map_err(|e| e.to_string())?;
    if fs::rename(&tmp_path, out_path).is_err() {
        fs::write(out_path, payload.as_bytes()).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(&tmp_path);
    }
    Ok(())
}

pub struct WatchOptions<'a> {
    pub path: &'a Path,
    pub cmd: Option<&'a str>,
    pub apply: bool,
    pub prune: bool,
    pub fallback_types: bool,
    pub drawings: bool,
    pub only: &'a [String],
    pub no_annotations: bool,
    pub colors: bool,
    pub interval_ms: u64,
    pub maps: &'a [PathBuf],
    pub no_auto_map: bool,
    pub emit_ir: Option<&'a Path>,
    pub emit_only: bool,
    pub also: &'a [PathBuf],
    pub once: bool,
    pub shared_params: Option<&'a Path>,
}

#[cfg(test)]
impl<'a> WatchOptions<'a> {
    pub fn new(path: &'a Path) -> Self {
        Self {
            path,
            cmd: None,
            apply: false,
            prune: false,
            fallback_types: false,
            drawings: false,
            only: &[],
            no_annotations: false,
            colors: false,
            interval_ms: 500,
            maps: &[],
            no_auto_map: false,
            emit_ir: None,
            emit_only: false,
            also: &[],
            once: false,
            shared_params: None,
        }
    }
}

pub(crate) fn build_watch_rpc_params(
    opts: &WatchOptions<'_>,
    base_dir: String,
    expected_doc: Option<&str>,
    resolved_shared_params: Option<&str>,
    only_outcome: Option<&OnlyFilterOutcome>,
) -> Map<String, Value> {
    let mut base_params = Map::new();
    base_params.insert("prune".into(), Value::Bool(opts.prune));
    base_params.insert("fallback_types".into(), Value::Bool(opts.fallback_types));
    base_params.insert(
        "apply_annotations".into(),
        Value::Bool(!opts.no_annotations),
    );
    if opts.apply {
        base_params.insert("apply_colors".into(), Value::Bool(opts.colors));
    }
    base_params.insert("base_dir".into(), Value::String(base_dir));
    base_params.insert(
        "expected_doc".into(),
        Value::String(expected_doc.unwrap_or("").to_string()),
    );
    if let Some(sp) = resolved_shared_params {
        base_params.insert("shared_params".into(), Value::String(sp.to_string()));
    }
    if let Some(outcome) = only_outcome {
        base_params.insert("only_patterns".into(), json!(outcome.patterns));
        if !outcome.unmatched_patterns.is_empty() {
            base_params.insert(
                "unmatched_ir_only_patterns".into(),
                json!(outcome.unmatched_patterns),
            );
        }
    }
    base_params
}

pub fn run_watch(cli: &Cli, opts: &WatchOptions<'_>) -> Result<u8, CliError> {
    let path = opts.path;
    let cmd = opts.cmd;
    let apply = opts.apply;
    let prune = opts.prune;
    let drawings = opts.drawings;
    let only = opts.only;
    let interval_ms = opts.interval_ms;
    let maps = opts.maps;
    let no_auto_map = opts.no_auto_map;
    let emit_ir = opts.emit_ir;
    let emit_only = opts.emit_only;
    let also = opts.also;
    let once = opts.once;
    let shared_params = opts.shared_params;

    if !path.exists() {
        return Err(CliError::validation(
            "WATCH_PATH_NOT_FOUND",
            format!("Watch path '{}' does not exist.", path.display()),
            "Pass an existing .bimc, .ir.json, .3dm, .py, or .blend file path.",
            Some(json!({ "path": path.to_string_lossy() })),
        ));
    }
    let resolved_shared_params = if emit_only && shared_params.is_none() {
        None
    } else {
        resolve_and_validate_shared_params(shared_params, path.parent())?
    };
    let is_bimc = cmd.is_none() && is_bimc_file(path);
    eprintln!(
        "Watching '{}' (input={}, mode={}, interval={}ms{}{}, +{} extra).{}",
        path.display(),
        if is_bimc {
            "bimcraft"
        } else if cmd.is_some() {
            "cmd"
        } else {
            "ir"
        },
        if emit_only {
            "emit-only"
        } else if apply {
            "apply"
        } else {
            "plan"
        },
        interval_ms,
        if drawings { ", drawings" } else { "" },
        if once { ", once" } else { "" },
        also.len(),
        if once { "" } else { " Press Ctrl+C to stop." }
    );
    let mut last_sigs: Option<Vec<Option<(u64, u64)>>> = None;

    // Event-driven filesystem watcher (`notify v8`) with fallback interval poll when needed.
    let (fs_tx, fs_rx) = mpsc::channel::<()>();
    let _watcher: Option<RecommendedWatcher> = if !once {
        let tx = fs_tx.clone();
        RecommendedWatcher::new(
            move |res: Result<NotifyEvent, notify::Error>| {
                if res.is_ok() {
                    let _ = tx.send(());
                }
            },
            NotifyConfig::default(),
        )
        .ok()
        .map(|mut w| {
            let mut watched_dirs: Vec<PathBuf> = Vec::new();
            for p in std::iter::once(path).chain(also.iter().map(PathBuf::as_path)) {
                let d = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
                if !watched_dirs.iter().any(|x| x == d) {
                    let _ = w.watch(d, RecursiveMode::NonRecursive);
                    watched_dirs.push(d.to_path_buf());
                }
            }
            w
        })
    } else {
        None
    };

    loop {
        let mut cur_sigs: Vec<Option<(u64, u64)>> = Vec::with_capacity(1 + also.len());
        cur_sigs.push(file_signature(path));
        for extra in also {
            cur_sigs.push(file_signature(extra));
        }
        if cur_sigs[0].is_some() && Some(&cur_sigs) != last_sigs.as_ref() {
            if last_sigs.is_some() && !once {
                if let Some(p_sig) = cur_sigs[0] {
                    cur_sigs[0] = wait_for_stable_file(path, p_sig);
                }
            }
            last_sigs = Some(cur_sigs);
            eprintln!("[watch] Change detected -> running sync...");
            let mut ir_res: Result<ir::LoadedIr, CliError> = match cmd {
                Some(raw_cmd) => {
                    match parse_safe_producer_argv(raw_cmd) {
                        Err(e) => Err(e),
                        Ok(argv) => {
                            let out = Command::new(&argv[0])
                                .args(&argv[1..])
                                .output()
                                .map_err(|e| {
                                    CliError::new(
                                        EXIT_INTERNAL,
                                        "PRODUCER_ERROR",
                                        format!("Producer '{}' failed: {}", argv[0], e),
                                    )
                                });
                            match out {
                                Ok(o) if o.status.success() => {
                                    let stdout = String::from_utf8_lossy(&o.stdout).to_string();
                                    match ir::parse_ir_or_ndjson(&stdout) {
                                        Ok(mut doc) => ir::validate_and_enrich_ir(&mut doc).map(|_| {
                                            ir::LoadedIr {
                                                doc,
                                                base_dir: path
                                                    .parent()
                                                    .map(|p| p.to_string_lossy().to_string())
                                                    .unwrap_or_default(),
                                            }
                                        }),
                                        Err(e) => Err(e),
                                    }
                                }
                                Ok(o) => Err(CliError::new(
                                    EXIT_INTERNAL,
                                    "PRODUCER_FAILED",
                                    format!(
                                        "Producer exited {}: {}",
                                        o.status,
                                        String::from_utf8_lossy(&o.stderr).trim()
                                    ),
                                )),
                                Err(e) => Err(e),
                            }
                        }
                    }
                }
                None if is_bimc => {
                    plugin::read_bimcraft_via_plugin_with_options(path, drawings).and_then(
                        |mut doc| {
                            ir::validate_and_enrich_ir(&mut doc)?;
                            Ok(ir::LoadedIr {
                                doc,
                                base_dir: path
                                    .parent()
                                    .map(|p| p.to_string_lossy().to_string())
                                    .unwrap_or_default(),
                            })
                        },
                    )
                }
                None => ir::load_ir(Some(path)),
            };

            // Apply 3-layer family mapping cascade (re-read on each save so edits to .bimmux/family-map.yaml take effect live)
            if let Ok(ref mut loaded) = ir_res {
                match family_map::resolve_family_map_cascade(maps, path.parent(), no_auto_map) {
                    Ok(resolved_map) => {
                        if !resolved_map.is_empty()
                            && loaded.doc.get("family_definitions").is_some()
                        {
                            let report =
                                family_map::apply_family_map_to_ir(&mut loaded.doc, &resolved_map);
                            if let Err(e) = ir::validate_and_enrich_ir(&mut loaded.doc) {
                                ir_res = Err(e);
                            } else {
                                eprintln!(
                                    "[watch] Family map applied ({}/{} matched from {})",
                                    report.matched_families,
                                    report.total_families,
                                    resolved_map.sources.join(" -> ")
                                );
                            }
                        }
                    }
                    Err(e) => {
                        ir_res = Err(e);
                    }
                }
            }

            if let (Ok(ref loaded), Some(out_ir)) = (&ir_res, emit_ir) {
                match write_ir_atomic(out_ir, &loaded.doc) {
                    Ok(()) => eprintln!("[watch] Emitted IR -> {}", out_ir.display()),
                    Err(e) => eprintln!("[watch] Failed emitting IR '{}': {}", out_ir.display(), e),
                }
            }

            // Checked on every sync so edits to project.yaml or guards.json take effect without a restart.
            if apply && !emit_only && ir_res.is_ok() {
                if let Err(e) = enforce_project_write_mode(path.parent(), "watch --apply")
                    .and_then(|()| enforce_guards_preflight(cli.doc.as_deref(), "watch --apply"))
                {
                    ir_res = Err(e);
                }
            }

            let mut once_err: Option<CliError> = None;
            if emit_only {
                if let Err(e) = ir_res {
                    eprintln!("[watch] IR error [{}]: {}", e.code, e.message);
                    if let Some(h) = &e.hint {
                        eprintln!("  hint: {}", h);
                    }
                    once_err = Some(e);
                }
            } else {
            match ir_res {
                Ok(mut loaded) => {
                    let only_outcome_res = if !only.is_empty() {
                        filter_ir_by_only(&loaded.doc, only, prune).map(|outcome| {
                            loaded.doc = outcome.filtered_ir.clone();
                            Some(outcome)
                        })
                    } else {
                        Ok(None)
                    };
                    match only_outcome_res {
                        Err(e) => {
                            eprintln!("[watch] Filter error [{}]: {}", e.code, e.message);
                            if let Some(h) = &e.hint {
                                eprintln!("  hint: {}", h);
                            }
                            once_err = Some(e);
                        }
                        Ok(only_outcome) => match pipe::resolve_target(cli.target.as_deref()) {
                            Ok(target) => {
                                let base_params = build_watch_rpc_params(
                                    opts,
                                    loaded.base_dir,
                                    cli.doc.as_deref(),
                                    resolved_shared_params.as_deref(),
                                    only_outcome.as_ref(),
                                );
                                let sync_res = if apply {
                                    match enforce_guards_for_target(
                                        &target,
                                        cli.doc.as_deref(),
                                        "watch --apply",
                                    ) {
                                        Ok(()) => apply_batches::call_apply(
                                            &target.meta.pipe_name,
                                            &loaded.doc,
                                            base_params,
                                            120_000,
                                            apply_batches::DEFAULT_BATCH_SECONDS,
                                            |batch| {
                                                eprintln!(
                                                    "[watch] {}",
                                                    apply_batches::progress_line(batch)
                                                )
                                            },
                                        ),
                                        Err(e) => Err(e),
                                    }
                                } else {
                                    call_plan(
                                        &target.meta.pipe_name,
                                        &loaded.doc,
                                        base_params,
                                        125_000,
                                    )
                                };
                                match sync_res {
                                    Ok(mut resp) => {
                                        if let Some(ref outcome) = only_outcome {
                                            if let Some(res_obj) = resp
                                                .get_mut("result")
                                                .and_then(Value::as_object_mut)
                                            {
                                                res_obj.insert(
                                                    "only_filter".into(),
                                                    outcome.summary_json.clone(),
                                                );
                                            }
                                        }
                                        let latency_ms =
                                            resp["latency_ms"].as_f64().unwrap_or(0.0);
                                        if apply {
                                            print_apply_human(
                                                &resp["result"],
                                                &resp["warnings"],
                                                latency_ms,
                                            );
                                        } else {
                                            print_plan_human(&resp["result"], latency_ms);
                                        }
                                    }
                                    Err(e) => {
                                        let label = if matches!(
                                            e.code.as_str(),
                                            "READ_ONLY_GUARD"
                                                | "GUARDS_FILE_CORRUPT"
                                                | "GUARDS_FILE_UNREADABLE"
                                        ) {
                                            "Apply blocked"
                                        } else {
                                            "Sync error"
                                        };
                                        eprintln!("[watch] {} [{}]: {}", label, e.code, e.message);
                                        if let Some(h) = &e.hint {
                                            eprintln!("  hint: {}", h);
                                        }
                                        once_err = Some(e);
                                    }
                                }
                            }
                            Err(e) => {
                                eprintln!(
                                    "[watch] Target unavailable [{}]: {}",
                                    e.code, e.message
                                );
                                if let Some(h) = &e.hint {
                                    eprintln!("  hint: {}", h);
                                }
                                once_err = Some(e);
                            }
                        },
                    }
                }
                Err(e) => {
                    let label = if matches!(
                        e.code.as_str(),
                        "READ_ONLY_GUARD" | "GUARDS_FILE_CORRUPT" | "GUARDS_FILE_UNREADABLE"
                    ) {
                        "Apply blocked"
                    } else {
                        "IR error"
                    };
                    eprintln!("[watch] {} [{}]: {}", label, e.code, e.message);
                    if let Some(h) = &e.hint {
                        eprintln!("  hint: {}", h);
                    }
                    once_err = Some(e);
                }
            }
            }

            if once {
                if let Some(err) = once_err {
                    return Err(err);
                }
                return Ok(EXIT_OK);
            }
        }
        if once {
            return Ok(EXIT_OK);
        }
        if _watcher.is_some() {
            let _ = fs_rx.recv_timeout(Duration::from_millis(interval_ms.max(250)));
            while fs_rx.try_recv().is_ok() {}
        } else {
            thread::sleep(Duration::from_millis(interval_ms));
        }
    }
}

/// Split a producer `--cmd` string into direct `argv[]` without invoking a shell,
/// rejecting shell operators (`&&`, `||`, `;`, `|`, `>`, `<`, `` ` ``, `$(`).
fn parse_safe_producer_argv(raw: &str) -> Result<Vec<String>, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::validation(
            "UNSAFE_PRODUCER_CMD",
            "Producer --cmd cannot be empty.",
            "Pass a direct executable and arguments (e.g. `python gen.py`).",
            None,
        ));
    }
    for bad in ["&&", "||", ";", "|", ">", "<", "`", "$(", "\n", "\r", "\0"] {
        if trimmed.contains(bad) {
            return Err(CliError::validation(
                "UNSAFE_PRODUCER_CMD",
                format!(
                    "Shell operator '{}' is forbidden in `bimmux watch --cmd` (no shell execution).",
                    bad
                ),
                "Pass a single direct executable and arguments (e.g. `python gen.py --out -`) or wrap a pipeline in a script file.",
                None,
            ));
        }
    }
    let mut argv = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in trimmed.chars() {
        match quote {
            Some(q) if c == q => {
                quote = None;
            }
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
            }
            None if c.is_whitespace() => {
                if !cur.is_empty() {
                    argv.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err(CliError::validation(
            "UNSAFE_PRODUCER_CMD",
            "Unclosed quote in --cmd.",
            "Close all single/double quotes in --cmd.",
            None,
        ));
    }
    if !cur.is_empty() {
        argv.push(cur);
    }
    if argv.is_empty() {
        return Err(CliError::validation(
            "UNSAFE_PRODUCER_CMD",
            "Producer --cmd parsed to empty argv.",
            "Pass a direct executable and arguments.",
            None,
        ));
    }
    Ok(argv)
}

pub fn run_logs(
    tail: usize,
    errors_only: bool,
    method: Option<&str>,
    since: Option<&str>,
    daemon: bool,
    clear: bool,
    json_mode: bool,
) -> Result<u8, CliError> {
    let opts = logs::LogsOpts {
        tail,
        errors_only,
        method,
        since,
        daemon,
        clear,
    };
    logs::run_logs(&opts, json_mode)
}

pub fn run_update(args: &update::UpdateArgs, json_mode: bool) -> Result<u8, CliError> {
    update::run_update(args, json_mode)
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn watch_rpc_params_forward_only_no_annotations_and_colors() {
        let ir = json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [
                { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "wall/W1", "kind": "wall", "level": "Level 1", "start": [0, 0], "end": [4000, 0], "height": 3000.0 },
                { "sync_key": "wall/W2", "kind": "wall", "level": "Level 1", "start": [4000, 0], "end": [4000, 3000], "height": 3000.0 }
            ]
        });
        let only_masks = vec!["wall/W1".to_string()];
        let outcome = filter_ir_by_only(&ir, &only_masks, false).expect("valid only filter");

        let p = Path::new("sample.bimc");
        let mut opts = WatchOptions::new(p);
        opts.apply = true;
        opts.prune = true;
        opts.fallback_types = true;
        opts.drawings = true;
        opts.only = &only_masks;
        opts.no_annotations = true;
        opts.colors = true;

        let apply_params = build_watch_rpc_params(
            &opts,
            "/work".to_string(),
            Some("SampleDoc"),
            Some("/work/sp.txt"),
            Some(&outcome),
        );
        assert_eq!(apply_params.get("prune"), Some(&Value::Bool(true)));
        assert_eq!(apply_params.get("fallback_types"), Some(&Value::Bool(true)));
        assert_eq!(
            apply_params.get("apply_annotations"),
            Some(&Value::Bool(false))
        );
        assert_eq!(apply_params.get("apply_colors"), Some(&Value::Bool(true)));
        assert_eq!(
            apply_params.get("only_patterns"),
            Some(&json!(["wall/W1"]))
        );
        assert_eq!(
            apply_params.get("shared_params"),
            Some(&json!("/work/sp.txt"))
        );

        // In plan mode, apply_colors is omitted while apply_annotations still respects --no-annotations.
        opts.apply = false;
        opts.no_annotations = false;
        let plan_params = build_watch_rpc_params(&opts, "/work".to_string(), None, None, None);
        assert_eq!(
            plan_params.get("apply_annotations"),
            Some(&Value::Bool(true))
        );
        assert!(plan_params.get("apply_colors").is_none());
        assert!(plan_params.get("only_patterns").is_none());
    }

    #[test]
    fn watch_once_with_unmatched_only_fails_before_target_lookup() {
        let dir = std::env::temp_dir().join(format!(
            "bimmux_watch_only_{}_{}",
            std::process::id(),
            crate::errors::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let ir_path = dir.join("sample.ir.json");
        fs::write(
            &ir_path,
            r#"{"schema_version":"0.1","units":"mm","elements":[{"sync_key":"level/L1","kind":"level","name":"L1","elevation":0}]}"#,
        )
        .unwrap();

        let cli = Cli::try_parse_from(["bimmux", "--target", "pid:0", "ping"]).unwrap();
        let only = vec!["wall/missing_*".to_string()];
        let mut opts = WatchOptions::new(&ir_path);
        opts.only = &only;
        opts.no_auto_map = true;
        opts.once = true;

        let err = run_watch(&cli, &opts).unwrap_err();
        assert_eq!(err.code, "ONLY_NO_MATCHES");

        let _ = fs::remove_dir_all(&dir);
    }
}
