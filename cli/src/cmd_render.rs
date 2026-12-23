//! Synchronous headless 3D/2D PNG renderer (`bimmux render`) for AI agents, pipelines, and CI.
//!
//! Renders Scene/BIM IR v0.1–v0.3 (or `.bimc` via `bimmux-bimcraft`) to a PNG image via
//! headless Chromium/Edge without Revit, Python, `tokio`, or `axum`.

use crate::cli_args::RenderArgs;
use crate::errors::CliError;
use crate::plugin;
use bimmux_geom::SectionCutPlane;
use bimmux_viewer::{
    capture_viewer_screenshot, parse_crop_spec, parse_screenshot_size, RenderSceneInput,
    ScreenshotOptions, CAMERA_VIEWS,
};
use serde_json::Value;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub fn is_bimcraft_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("bimc") || ext.eq_ignore_ascii_case("bimcraft")
        })
}

pub fn load_ir_from_path(path: &Path, family_map: Option<&Path>) -> Result<Value, String> {
    if is_bimcraft_path(path) {
        let map_paths: Vec<PathBuf> = family_map.map(|p| vec![p.to_path_buf()]).unwrap_or_default();
        let mut ir = plugin::read_bimcraft_via_plugin(path).map_err(|e| e.message.clone())?;
        if !map_paths.is_empty() {
            let prof = crate::family_map::resolve_family_map_cascade(&map_paths, path.parent(), true)
                .map_err(|e| e.message.clone())?;
            if !prof.is_empty() {
                let _ = crate::family_map::apply_family_map_to_ir(&mut ir, &prof);
            }
        }
        return Ok(ir);
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed reading '{}': {}", path.display(), e))?;
    let doc: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid JSON in '{}': {}", path.display(), e))?;
    if !doc.is_object() {
        return Err("IR input must be a JSON object.".to_string());
    }
    Ok(doc)
}

pub fn load_ir_source(source: &str, family_map: Option<&Path>) -> Result<Value, CliError> {
    if source == "-" {
        let mut raw = String::new();
        io::stdin()
            .read_to_string(&mut raw)
            .map_err(|e| CliError::new(1, "INPUT_ERROR", format!("Failed reading stdin: {}", e)))?;
        let doc: Value = serde_json::from_str(&raw)
            .map_err(|e| CliError::new(1, "INPUT_ERROR", format!("Invalid JSON on stdin: {}", e)))?;
        if !doc.is_object() {
            return Err(CliError::new(
                1,
                "INPUT_ERROR",
                "IR input must be a JSON object.",
            ));
        }
        return Ok(doc);
    }
    load_ir_from_path(Path::new(source), family_map)
        .map_err(|msg| CliError::new(1, "INPUT_ERROR", msg))
}

pub fn run_render(args: &RenderArgs) -> Result<u8, CliError> {
    let mode_norm = args.mode.trim().to_ascii_lowercase();
    if !matches!(
        mode_norm.as_str(),
        "auto" | "kind" | "annotations" | "diff" | "level"
    ) {
        return Err(CliError::new(
            2,
            "INVALID_ARGUMENT",
            format!(
                "Invalid --mode {:?}; expected one of: auto, kind, annotations, diff, level.",
                args.mode
            ),
        ));
    }

    let view_norm = args.view.trim().to_ascii_lowercase();
    if !CAMERA_VIEWS.contains(&view_norm.as_str()) {
        return Err(CliError::new(
            2,
            "INVALID_ARGUMENT",
            format!(
                "Invalid --view {:?}; expected one of: {}",
                args.view,
                CAMERA_VIEWS.join(", ")
            ),
        ));
    }

    let theme_norm = args.theme.trim().to_ascii_lowercase();
    if !matches!(theme_norm.as_str(), "dark" | "light") {
        return Err(CliError::new(
            2,
            "INVALID_ARGUMENT",
            format!(
                "Invalid --theme {:?}; expected 'dark' or 'light'.",
                args.theme
            ),
        ));
    }

    let (w, h) = parse_screenshot_size(&args.size)
        .map_err(|m| CliError::new(2, "INVALID_ARGUMENT", m))?;

    if args.section.is_some() && args.plan_cut.is_some() {
        return Err(CliError::new(
            2,
            "INVALID_ARGUMENT",
            "Cannot combine --section and --plan-cut in the same render; pass only one cut plane.",
        ));
    }
    let section_plane = if let Some(ref spec) = args.section {
        Some(
            SectionCutPlane::parse_section_spec(spec)
                .map_err(|m| CliError::new(2, "INVALID_ARGUMENT", m))?,
        )
    } else if let Some(z_mm) = args.plan_cut {
        if !z_mm.is_finite() {
            return Err(CliError::new(
                2,
                "INVALID_ARGUMENT",
                "Invalid --plan-cut value; must be a finite elevation in millimeters.",
            ));
        }
        Some(SectionCutPlane::plan_cut(z_mm))
    } else {
        None
    };

    let crop = match &args.crop {
        Some(spec) => Some(parse_crop_spec(spec).map_err(|m| CliError::new(2, "INVALID_ARGUMENT", m))?),
        None => None,
    };

    let ir_doc = load_ir_source(&args.input, args.family_map.as_deref())?;
    let compare_doc = match &args.compare {
        Some(p) => Some(load_ir_source(&p.to_string_lossy(), args.family_map.as_deref())?),
        None => None,
    };
    let base_doc = match &args.base {
        Some(p) => Some(load_ir_source(&p.to_string_lossy(), args.family_map.as_deref())?),
        None => None,
    };

    let mode_opt = (mode_norm != "auto").then_some(mode_norm.as_str());
    let summary = capture_viewer_screenshot(
        &RenderSceneInput {
            ir_doc: &ir_doc,
            compare_doc: compare_doc.as_ref(),
            base_doc: base_doc.as_ref(),
            run_clash: args.clash,
            no_joint_exclusions: args.no_joint_exclusions,
            title: args.title.as_deref(),
            default_mode: mode_opt,
        },
        &ScreenshotOptions {
            out_path: &args.out,
            view: &view_norm,
            width: w,
            height: h,
            ortho: args.ortho,
            hide_ui: !args.show_hud,
            theme: &theme_norm,
            browser_bin: args.browser_bin.as_deref(),
            hint_root: None,
            section: section_plane,
            crop,
            show_zones: args.show_zones,
        },
    )
    .map_err(|m| CliError::new(1, "RENDER_FAILED", m))?;

    println!(
        "{}",
        serde_json::to_string(&summary).unwrap_or_else(|_| "{}".to_string())
    );
    Ok(0)
}
