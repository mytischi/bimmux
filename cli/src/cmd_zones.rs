//! CLI command `bimmux zones derive`: derive IPMS 1 (gross exterior) and IPMS 2 (net interior)
//! `kind: "area"` zone polygons from walls, slabs, and shafts of any IR / `.bimc` / `.ifc` model.

use crate::cli_args::{ZonesAction, ZonesArgs};
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_OK};
use crate::metrics::load_metrics_input;
use bimmux_workspace::metrics::resolve_workspace_metrics_config;
use bimmux_workspace::zones::{
    derive_storey_envelopes, envelopes_to_ir_area_elements, DeriveZonesOptions,
};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

pub fn run_zones(args: &ZonesArgs, json_mode: bool) -> Result<u8, CliError> {
    match &args.action {
        ZonesAction::Derive(d) => {
            let (mut ir_doc, _) = load_metrics_input(d.input.as_deref(), false)?;
            let input_hint = d.input.as_deref().filter(|p| p.as_os_str() != "-");
            let discover_start = input_hint.unwrap_or_else(|| Path::new("."));
            let (classify_rules, _, _, default_sh) =
                resolve_workspace_metrics_config(discover_start, None, d.story_height_mm)?;

            let envs = derive_storey_envelopes(
                &ir_doc,
                &classify_rules,
                d.story_height_mm.unwrap_or(default_sh),
                d.source_scope.as_deref(),
                None,
                None,
            );

            let opts = DeriveZonesOptions {
                gross_scheme: if d.only_net {
                    None
                } else {
                    Some(d.gross_scheme.clone())
                },
                net_scheme: if d.only_gross {
                    None
                } else {
                    Some(d.net_scheme.clone())
                },
                above_grade_only: d.above_grade_only,
                story_height_mm: d.story_height_mm.unwrap_or(default_sh),
                source_scope: d.source_scope.clone(),
            };

            let derived_areas = envelopes_to_ir_area_elements(&envs, &opts);
            let gross_total: f64 = envs
                .iter()
                .filter(|e| !d.above_grade_only || e.above_grade)
                .map(|e| e.gross_area_m2)
                .sum();
            let net_total: f64 = envs
                .iter()
                .filter(|e| !d.above_grade_only || e.above_grade)
                .map(|e| e.net_area_m2)
                .sum();

            let out_doc = if d.filter {
                if let Some(obj) = ir_doc.as_object_mut() {
                    if let Some(els) = obj.get_mut("elements").and_then(Value::as_array_mut) {
                        // Replace any previously derived zones with the same sync_key for idempotency
                        let new_keys: std::collections::HashSet<String> = derived_areas
                            .iter()
                            .filter_map(|a| a.get("sync_key").and_then(Value::as_str).map(String::from))
                            .collect();
                        els.retain(|e| {
                            e.get("sync_key")
                                .and_then(Value::as_str)
                                .map(|sk| !new_keys.contains(sk))
                                .unwrap_or(true)
                        });
                        els.extend(derived_areas.iter().cloned());
                    }
                    let diags = obj
                        .entry("diagnostics".to_string())
                        .or_insert_with(|| Value::Array(Vec::new()));
                    if let Some(arr) = diags.as_array_mut() {
                        arr.push(json!({
                            "filter": "bimmux-zones",
                            "level": "info",
                            "code": "BIMMUX_ZONES_DERIVED",
                            "message": format!(
                                "Derived {} area zone(s) across {} storey(s): gross={:.2} m2, net={:.2} m2. Visually inspect zone contours overlaid on walls/shafts before applying to Revit.",
                                derived_areas.len(),
                                envs.len(),
                                gross_total,
                                net_total
                            ),
                            "metrics": {
                                "zones_count": derived_areas.len(),
                                "storeys": envs.len(),
                                "gross_area_m2": (gross_total * 100.0).round() / 100.0,
                                "net_area_m2": (net_total * 100.0).round() / 100.0,
                            }
                        }));
                    }
                }
                ir_doc
            } else {
                // Standalone IR v0.3 containing model levels + derived area zones
                let mut els: Vec<Value> = ir_doc
                    .get("elements")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter(|e| e.get("kind").and_then(Value::as_str) == Some("level"))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                els.extend(derived_areas.iter().cloned());
                json!({
                    "schema_version": "0.3",
                    "units": "mm",
                    "source": {
                        "id": format!(
                            "zones:{}",
                            ir_doc
                                .get("source")
                                .and_then(|s| s.get("id"))
                                .and_then(Value::as_str)
                                .unwrap_or("model")
                        ),
                        "tool": "bimmux-zones",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "elements": els,
                })
            };

            let serialized = serde_json::to_string_pretty(&out_doc).unwrap() + "\n";
            if let Some(ref out_path) = d.out {
                if let Some(parent) = out_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = fs::create_dir_all(parent);
                    }
                }
                fs::write(out_path, serialized).map_err(|e| {
                    CliError::new(EXIT_INTERNAL, "ZONES_WRITE_FAILED", e.to_string())
                })?;
                if json_mode {
                    println!(
                        "{}",
                        json!({
                            "ok": true,
                            "out": out_path.to_string_lossy(),
                            "storeys": envs.len(),
                            "zones_count": derived_areas.len(),
                            "gross_area_m2": (gross_total * 100.0).round() / 100.0,
                            "net_area_m2": (net_total * 100.0).round() / 100.0,
                            "envelopes": envs,
                        })
                    );
                } else {
                    eprintln!(
                        "Derived {} zone(s) across {} storey(s) (gross {:.2} m2, net {:.2} m2) -> {}",
                        derived_areas.len(),
                        envs.len(),
                        gross_total,
                        net_total,
                        out_path.display()
                    );
                }
            } else {
                print!("{}", serialized);
            }
            Ok(EXIT_OK)
        }
    }
}
