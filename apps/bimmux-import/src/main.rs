//! `bimmux-import`: Native Rust universal OBJ / STL / GLB / glTF / IFC -> Scene/BIM IR producer.
//!
//! Invocable directly as `bimmux-import read|inspect <file>` OR via git-style plugin dispatch
//! as `bimmux import read|inspect <file>`. Zero Python and zero `ifcopenshell` required.

use bimmux_audit::elevation::{analyze_elevations, DEFAULT_LEVEL_TOLERANCE_MM};
use bimmux_import::{build_ir_from_file, round4, ImportFileOptions};
use bimmux_ir::ir::serialize_ndjson;
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "bimmux-import",
    version,
    about = "Native Rust universal OBJ / STL / GLB / glTF / IFC (ifc-lite) -> Scene/BIM IR producer."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Convert OBJ / STL / GLB / glTF / IFC to Scene/BIM IR JSON (or --ndjson)
    Read {
        #[command(flatten)]
        common: CommonArgs,

        /// Output IR file path (default: stdout)
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Emit streaming NDJSON (line 1 header envelope, subsequent lines one element object each)
        #[arg(long)]
        ndjson: bool,
    },

    /// Inspect file metadata, element counts, bounding box, and elevation anomalies without writing mesh blobs
    Inspect {
        #[command(flatten)]
        common: CommonArgs,

        /// Vertical tolerance in mm around each level band and building top before flagging elevation anomalies (default: 1000.0)
        #[arg(long, default_value_t = DEFAULT_LEVEL_TOLERANCE_MM)]
        level_tolerance_mm: f64,
    },
}

#[derive(Args)]
struct CommonArgs {
    /// Path to .obj, .stl, .glb, .gltf, or .ifc file
    input: PathBuf,

    /// Output IR linear units (mm or m)
    #[arg(long, default_value = "mm")]
    units: String,

    /// Input file linear units (auto, mm, cm, m, in, ft)
    #[arg(long, default_value = "auto")]
    input_units: String,

    /// Source file vertical axis (auto, y, z)
    #[arg(long, default_value = "auto")]
    up_axis: String,

    /// Optional translation 'x,y,z' in output units
    #[arg(long)]
    offset: Option<String>,

    /// Revit BuiltInCategory for OBJ/STL/GLB meshes
    #[arg(long, default_value = "OST_GenericModel")]
    category: String,

    /// Default Revit level name for IFC elements without storey
    #[arg(long, default_value = "Level 1")]
    level: String,

    /// Override IR source.id
    #[arg(long)]
    source_id: Option<String>,

    /// Comma-separated IFC classes to include (e.g. IfcWall,IfcSlab)
    #[arg(long)]
    classes: Option<String>,

    /// Import IFC elements strictly as tessellated meshes
    #[arg(long)]
    mesh_only: bool,

    /// Emit IR 'level' elements from IfcBuildingStorey
    #[arg(long)]
    include_levels: bool,

    /// Also copy IFC Pset_* keys directly into Revit parameters
    #[arg(long)]
    psets_to_params: bool,

    /// Emit native loadable component_family (.rfa) instead of direct_shape
    #[arg(long)]
    as_family: bool,

    /// Merge all OBJ groups into a single DirectShape
    #[arg(long)]
    merge: bool,

    /// Directory for out-of-band .obj mesh blobs (default: <input_dir>/.bimmux/blobs)
    #[arg(long)]
    blobs_dir: Option<PathBuf>,

    /// Max faces to inline in JSON; larger meshes offload to .obj blobs (0=always offload, -1=always inline)
    #[arg(long, default_value_t = 2000)]
    inline_mesh_faces: i64,
}

impl CommonArgs {
    fn to_import_options(&self, write_blobs: bool) -> ImportFileOptions {
        ImportFileOptions {
            input: self.input.clone(),
            units: self.units.clone(),
            input_units: self.input_units.clone(),
            up_axis: self.up_axis.clone(),
            offset: self.offset.clone(),
            category: self.category.clone(),
            level: self.level.clone(),
            source_id: self.source_id.clone(),
            classes: self.classes.clone(),
            mesh_only: self.mesh_only,
            include_levels: self.include_levels,
            psets_to_params: self.psets_to_params,
            as_family: self.as_family,
            merge: self.merge,
            blobs_dir: self.blobs_dir.clone(),
            inline_mesh_faces: self.inline_mesh_faces,
            write_blobs,
            prebuilt_meshes_only: !write_blobs,
        }
    }
}

fn emit_text(text: &str, out: Option<&Path>) -> Result<(), String> {
    match out {
        Some(p) if p.as_os_str() != "-" => {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
            }
            fs::write(p, format!("{}\n", text)).map_err(|e| e.to_string())
        }
        _ => {
            let stdout = io::stdout();
            let mut lock = stdout.lock();
            writeln!(lock, "{}", text).map_err(|e| e.to_string())?;
            lock.flush().map_err(|e| e.to_string())
        }
    }
}

fn format_skipped_classes_summary(skipped_classes: &BTreeMap<String, usize>) -> String {
    skipped_classes
        .iter()
        .map(|(cls, cnt)| format!("{}={}", cls, cnt))
        .collect::<Vec<_>>()
        .join(", ")
}

fn inspect_file(common: &CommonArgs, level_tolerance_mm: f64) -> Result<Value, String> {
    if !level_tolerance_mm.is_finite() || level_tolerance_mm < 0.0 {
        return Err(format!(
            "Invalid --level-tolerance-mm '{}'; expected a finite value >= 0.",
            level_tolerance_mm
        ));
    }
    let is_ifc = common
        .input
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("ifc"));
    let mut opts = common.to_import_options(false);
    // Always extract IfcBuildingStorey levels during IFC inspect so elevation anomaly analysis
    // has real storey bands even when the caller did not pass --include-levels.
    if is_ifc {
        opts.include_levels = true;
    }

    let res = build_ir_from_file(&opts)?;
    let stats = res.mesh_stats;
    let els = res
        .ir_doc
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Preserve backward-compatible elements_count and kinds when --include-levels was not requested.
    let mut elements_count = 0usize;
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for el in els {
        let k = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("other");
        if is_ifc && !common.include_levels && k == "level" {
            continue;
        }
        elements_count += 1;
        *kinds.entry(k.to_string()).or_insert(0) += 1;
    }

    let bbox = match (stats.bbox_min, stats.bbox_max) {
        (Some(mn), Some(mx)) => json!({
            "min": [round4(mn[0]), round4(mn[1]), round4(mn[2])],
            "max": [round4(mx[0]), round4(mx[1]), round4(mx[2])],
        }),
        _ => Value::Null,
    };

    let elevation_anomalies = if is_ifc || !els.is_empty() {
        let analysis = analyze_elevations(
            &res.ir_doc,
            res.prebuilt_meshes.as_ref(),
            level_tolerance_mm,
        );
        serde_json::to_value(&analysis).unwrap_or_else(|_| {
            json!({
                "total_anomalies": 0,
                "groups": [],
            })
        })
    } else {
        json!({
            "level_tolerance_mm": level_tolerance_mm,
            "level_count": 0,
            "typical_storey_height_mm": 4000.0,
            "total_anomalies": 0,
            "groups": [],
        })
    };

    let abs = fs::canonicalize(&common.input).unwrap_or_else(|_| common.input.clone());
    let clean = bimmux_ir::paths::clean_windows_path(&abs);
    Ok(json!({
        "ok": true,
        "file": clean.to_string_lossy(),
        "units": res.ir_doc["units"],
        "elements_count": elements_count,
        "kinds": kinds,
        "total_vertices": stats.total_vertices,
        "total_faces": stats.total_faces,
        "offloaded_blobs_count": stats.offloaded_blobs_count,
        "bbox": bbox,
        "skipped_count": res.ifc_stats.skipped_count,
        "skipped_classes": res.ifc_stats.skipped_classes,
        "elevation_anomalies": elevation_anomalies,
        "meta": res.extra_meta,
    }))
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.cmd {
        Cmd::Read {
            common,
            out,
            ndjson,
        } => {
            let res = build_ir_from_file(&common.to_import_options(true))?;
            if res.ifc_stats.skipped_count > 0 {
                eprintln!(
                    "[bimmux-import] skipped {} IFC entity(ies): {}",
                    res.ifc_stats.skipped_count,
                    format_skipped_classes_summary(&res.ifc_stats.skipped_classes)
                );
            }
            if ndjson {
                let text = serialize_ndjson(&res.ir_doc)?;
                emit_text(text.trim_end(), out.as_deref())
            } else if out.as_deref().is_some_and(|p| p.as_os_str() != "-") {
                let pretty = serde_json::to_string_pretty(&res.ir_doc).map_err(|e| e.to_string())?;
                emit_text(&pretty, out.as_deref())
            } else {
                let compact = serde_json::to_string(&res.ir_doc).map_err(|e| e.to_string())?;
                emit_text(&compact, None)
            }
        }
        Cmd::Inspect {
            common,
            level_tolerance_mm,
        } => {
            let out_obj = inspect_file(&common, level_tolerance_mm)?;
            let compact = serde_json::to_string(&out_obj).map_err(|e| e.to_string())?;
            emit_text(&compact, None)
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            println!(
                "{}",
                json!({
                    "ok": false,
                    "error": {
                        "code": "IMPORT_ERROR",
                        "message": msg,
                        "retryable": false,
                    }
                })
            );
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_common(input: PathBuf) -> CommonArgs {
        CommonArgs {
            input,
            units: "mm".to_string(),
            input_units: "auto".to_string(),
            up_axis: "auto".to_string(),
            offset: None,
            category: "OST_GenericModel".to_string(),
            level: "Level 1".to_string(),
            source_id: None,
            classes: None,
            mesh_only: false,
            include_levels: false,
            psets_to_params: false,
            as_family: false,
            merge: false,
            blobs_dir: None,
            inline_mesh_faces: 2000,
        }
    }

    #[test]
    fn inspect_ifc_reports_shifted_windows_grouped_without_include_levels_flag() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('shifted_windows.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'ShiftProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#13=IFCCARTESIANPOINT((0.,0.,3000.));
#14=IFCAXIS2PLACEMENT3D(#13,$,$);
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#22=IFCBUILDINGSTOREY('0000000000000000000022',$,'Level 2',$,$,#23,$,$,.ELEMENT.,3000.);
#23=IFCLOCALPLACEMENT($,#14);
#25=IFCDIRECTION((0.,0.,1.));
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,8000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((4000.,0.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#25,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'Wall-L1',$,'Basic Wall 200',#21,#36,'W-01',.STANDARD.);
#45=IFCRECTANGLEPROFILEDEF(.AREA.,$,#46,8000.,4000.);
#46=IFCAXIS2PLACEMENT2D(#47,$);
#47=IFCCARTESIANPOINT((4000.,2000.));
#48=IFCEXTRUDEDAREASOLID(#45,#11,#25,200.);
#49=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#48));
#50=IFCPRODUCTDEFINITIONSHAPE($,$,(#49));
#51=IFCSLAB('0000000000000000000051',$,'Roof-L2',$,'Slab 200',#23,#50,'S-02',.ROOF.);
#60=IFCCARTESIANPOINT((1000.,0.,12900.));
#61=IFCAXIS2PLACEMENT3D(#60,$,$);
#62=IFCLOCALPLACEMENT($,#61);
#63=IFCCARTESIANPOINT((3000.,0.,12900.));
#64=IFCAXIS2PLACEMENT3D(#63,$,$);
#65=IFCLOCALPLACEMENT($,#64);
#66=IFCCARTESIANPOINT((5000.,0.,12900.));
#67=IFCAXIS2PLACEMENT3D(#66,$,$);
#68=IFCLOCALPLACEMENT($,#67);
#70=IFCRECTANGLEPROFILEDEF(.AREA.,$,#71,1000.,100.);
#71=IFCAXIS2PLACEMENT2D(#72,$);
#72=IFCCARTESIANPOINT((0.,0.));
#73=IFCEXTRUDEDAREASOLID(#70,#11,#25,1200.);
#74=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#73));
#75=IFCPRODUCTDEFINITIONSHAPE($,$,(#74));
#80=IFCWINDOW('0000000000000000000080',$,'Win-1',$,'Window 1000x1200',#62,#75,'WIN-1',1200.,1000.,.WINDOW.,.SINGLE_PANEL.,$);
#81=IFCWINDOW('0000000000000000000081',$,'Win-2',$,'Window 1000x1200',#65,#75,'WIN-2',1200.,1000.,.WINDOW.,.SINGLE_PANEL.,$);
#82=IFCWINDOW('0000000000000000000082',$,'Win-3',$,'Window 1000x1200',#68,#75,'WIN-3',1200.,1000.,.WINDOW.,.SINGLE_PANEL.,$);
#90=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000090',$,$,$,(#40,#80,#81,#82),#20);
#91=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000091',$,$,$,(#51),#22);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join(format!(
            "bimmux_inspect_shifted_ifc_{}.ifc",
            std::process::id()
        ));
        fs::write(&tmp, ifc_step).unwrap();
        let out = inspect_file(&default_common(tmp.clone()), DEFAULT_LEVEL_TOLERANCE_MM).unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(out["ok"], true);
        // Without --include-levels, existing elements_count stays 5 (1 wall + 1 slab + 3 windows)
        assert_eq!(out["elements_count"], 5);
        let ea = &out["elevation_anomalies"];
        assert_eq!(ea["level_count"], 2);
        let groups = ea["groups"].as_array().unwrap();

        let outside_lvl: Vec<&Value> = groups
            .iter()
            .filter(|g| g["code"] == "ELEMENT_OUTSIDE_LEVEL_BAND")
            .collect();
        assert_eq!(outside_lvl.len(), 1, "expected 1 grouped level anomaly: {:?}", groups);
        assert_eq!(outside_lvl[0]["count"], 3);
        assert_eq!(outside_lvl[0]["kind"], "IfcWindow");
        assert_eq!(outside_lvl[0]["level"], "Level 1");
        assert!((outside_lvl[0]["delta_z_mm"].as_f64().unwrap() - 9900.0).abs() < 1.0);

        let above_bldg: Vec<&Value> = groups
            .iter()
            .filter(|g| g["code"] == "ELEMENT_ABOVE_BUILDING")
            .collect();
        assert_eq!(above_bldg.len(), 1, "expected 1 grouped above-building anomaly: {:?}", groups);
        assert_eq!(above_bldg[0]["count"], 3);
        assert_eq!(above_bldg[0]["kind"], "IfcWindow");
    }

    #[test]
    fn inspect_clean_ifc_reports_zero_elevation_anomalies() {
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('clean_model.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'CleanProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#13=IFCCARTESIANPOINT((0.,0.,3000.));
#14=IFCAXIS2PLACEMENT3D(#13,$,$);
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#22=IFCBUILDINGSTOREY('0000000000000000000022',$,'Level 2',$,$,#23,$,$,.ELEMENT.,3000.);
#23=IFCLOCALPLACEMENT($,#14);
#25=IFCDIRECTION((0.,0.,1.));
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,6000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((3000.,0.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#25,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'Wall-L1',$,'Basic Wall 200',#21,#36,'W-01',.STANDARD.);
#60=IFCCARTESIANPOINT((2000.,0.,900.));
#61=IFCAXIS2PLACEMENT3D(#60,$,$);
#62=IFCLOCALPLACEMENT($,#61);
#70=IFCRECTANGLEPROFILEDEF(.AREA.,$,#71,1000.,100.);
#71=IFCAXIS2PLACEMENT2D(#72,$);
#72=IFCCARTESIANPOINT((0.,0.));
#73=IFCEXTRUDEDAREASOLID(#70,#11,#25,1200.);
#74=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#73));
#75=IFCPRODUCTDEFINITIONSHAPE($,$,(#74));
#80=IFCWINDOW('0000000000000000000080',$,'Win-OK',$,'Window 1000x1200',#62,#75,'WIN-OK',1200.,1000.,.WINDOW.,.SINGLE_PANEL.,$);
#90=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000090',$,$,$,(#40,#80),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join(format!(
            "bimmux_inspect_clean_ifc_{}.ifc",
            std::process::id()
        ));
        fs::write(&tmp, ifc_step).unwrap();
        let out = inspect_file(&default_common(tmp.clone()), DEFAULT_LEVEL_TOLERANCE_MM).unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(out["ok"], true);
        assert_eq!(out["elevation_anomalies"]["total_anomalies"], 0);
        assert_eq!(out["elevation_anomalies"]["groups"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn inspect_ifc_detects_detached_window_via_rel_fills_and_allows_frame_protrusion() {
        // Real IFC4 with IfcWall -> IfcRelVoidsElement -> IfcOpeningElement <- IfcRelFillsElement <- IfcWindow:
        // - Win-OK sits in the wall opening with a 60mm frame protrusion beyond the 200mm wall faces (passes 100mm clearance).
        // - Win-Detached fills a second opening in the same wall but its placement is detached 2000mm past the wall end -> INSERT_OUTSIDE_HOST_WALL.
        let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('hosted_windows.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'HostProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#13=IFCCARTESIANPOINT((0.,0.,3000.));
#14=IFCAXIS2PLACEMENT3D(#13,$,$);
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#22=IFCBUILDINGSTOREY('0000000000000000000022',$,'Level 2',$,$,#23,$,$,.ELEMENT.,3000.);
#23=IFCLOCALPLACEMENT($,#14);
#25=IFCDIRECTION((0.,0.,1.));
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,6000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((3000.,0.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#25,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'Wall-Host',$,'Basic Wall 200',#21,#36,'W-01',.STANDARD.);
#50=IFCCARTESIANPOINT((2000.,0.,900.));
#51=IFCAXIS2PLACEMENT3D(#50,$,$);
#52=IFCLOCALPLACEMENT(#21,#51);
#53=IFCRECTANGLEPROFILEDEF(.AREA.,$,#54,1000.,320.);
#54=IFCAXIS2PLACEMENT2D(#55,$);
#55=IFCCARTESIANPOINT((0.,0.));
#56=IFCEXTRUDEDAREASOLID(#53,#11,#25,1200.);
#57=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#56));
#58=IFCPRODUCTDEFINITIONSHAPE($,$,(#57));
#60=IFCOPENINGELEMENT('0000000000000000000060',$,'Open-1',$,$,#52,#58,$,.OPENING.);
#61=IFCRELVOIDSELEMENT('0000000000000000000061',$,$,$,#40,#60);
#62=IFCWINDOW('0000000000000000000062',$,'Win-OK',$,'Window 1000x1200',#52,#58,'WIN-OK',1200.,1000.,.WINDOW.,.SINGLE_PANEL.,$);
#63=IFCRELFILLSELEMENT('0000000000000000000063',$,$,$,#60,#62);
#70=IFCCARTESIANPOINT((4500.,0.,900.));
#71=IFCAXIS2PLACEMENT3D(#70,$,$);
#72=IFCLOCALPLACEMENT(#21,#71);
#73=IFCOPENINGELEMENT('0000000000000000000073',$,'Open-2',$,$,#72,#58,$,.OPENING.);
#74=IFCRELVOIDSELEMENT('0000000000000000000074',$,$,$,#40,#73);
#75=IFCCARTESIANPOINT((8000.,0.,900.));
#76=IFCAXIS2PLACEMENT3D(#75,$,$);
#77=IFCLOCALPLACEMENT(#21,#76);
#78=IFCWINDOW('0000000000000000000078',$,'Win-Detached',$,'Window 1000x1200',#77,#58,'WIN-DET',1200.,1000.,.WINDOW.,.SINGLE_PANEL.,$);
#79=IFCRELFILLSELEMENT('0000000000000000000079',$,$,$,#73,#78);
#90=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000090',$,$,$,(#40,#62,#78),#20);
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join(format!(
            "bimmux_inspect_hosted_ifc_{}.ifc",
            std::process::id()
        ));
        fs::write(&tmp, ifc_step).unwrap();
        let out = inspect_file(&default_common(tmp.clone()), DEFAULT_LEVEL_TOLERANCE_MM).unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(out["ok"], true);
        let groups = out["elevation_anomalies"]["groups"].as_array().unwrap();
        let host_groups: Vec<&Value> = groups
            .iter()
            .filter(|g| g["code"] == "INSERT_OUTSIDE_HOST_WALL")
            .collect();
        assert_eq!(
            host_groups.len(),
            1,
            "expected exactly 1 INSERT_OUTSIDE_HOST_WALL group for detached IFC window: {:?}",
            groups
        );
        assert_eq!(host_groups[0]["count"], 1);
        assert_eq!(host_groups[0]["kind"], "IfcWindow");
        let keys = host_groups[0]["sample_keys"].as_array().unwrap();
        assert_eq!(keys.len(), 1);
        assert!(
            keys[0].as_str().unwrap().contains("0000000000000000000078"),
            "expected detached window key, got {:?}",
            keys
        );
    }
}
