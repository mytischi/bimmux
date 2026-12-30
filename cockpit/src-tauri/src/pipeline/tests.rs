use super::ingest::stderr_rejects_drawings_flag;
use super::scene::compile_bpv1_in_process;
use super::*;
use crate::state::{now_ms, AppState};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;


fn read_bpv1_origin(buf: &[u8]) -> [f64; 3] {
    [
        f64::from_le_bytes(buf[32..40].try_into().unwrap()),
        f64::from_le_bytes(buf[40..48].try_into().unwrap()),
        f64::from_le_bytes(buf[48..56].try_into().unwrap()),
    ]
}

#[test]
fn base_offset_change_invalidates_geom_etag_and_rebuilds_bpv1() {
    let doc1 = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [{
            "kind": "wall",
            "sync_key": "wall/W1",
            "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] },
            "height": 3000.0,
            "base_offset": 0.0
        }]
    });
    let doc2 = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [{
            "kind": "wall",
            "sync_key": "wall/W1",
            "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] },
            "height": 3000.0,
            "base_offset": 500.0
        }]
    });
    assert_ne!(
        bimmux_ir::ir::compute_document_geom_etag(&doc1),
        bimmux_ir::ir::compute_document_geom_etag(&doc2),
        "base_offset edit must invalidate geom_etag"
    );
    let b1 = compile_bpv1_in_process(&doc1).unwrap();
    let b2 = compile_bpv1_in_process(&doc2).unwrap();
    assert_ne!(b1, b2);
}

#[test]
fn clean_windows_path_strips_verbatim_prefixes_only() {
    for (raw, want) in [
        (r"\\?\D:\00_PROJECTS\a.ir.json", r"D:\00_PROJECTS\a.ir.json"),
        (r"\\?\UNC\srv\share\a.ir.json", r"\\srv\share\a.ir.json"),
        (r"D:\plain\a.ir.json", r"D:\plain\a.ir.json"),
        (r"\\srv\share\a.ir.json", r"\\srv\share\a.ir.json"),
        (r"\\?\Volume{0000}\a.ir.json", r"\\?\Volume{0000}\a.ir.json"),
    ] {
        assert_eq!(clean_windows_path(Path::new(raw)), PathBuf::from(want));
    }
}

/// `scene_ready` / `scene_revision` must never be announced before `scene_json` is servable,
/// for the first model AND for one opened next to it. Single-source keys stay un-prefixed.
#[tokio::test]
async fn scene_ready_is_announced_only_with_a_servable_scene_for_every_opened_model() {
    let dir = std::env::temp_dir().join(format!("bimmux_scene_ready_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let state = AppState::new("t".to_string(), None);
    let mut rx = state.ws_tx.subscribe();

    for name in ["first", "second"] {
        let file = dir.join(format!("{}.ir.json", name));
        let write_ir = |height: f64| {
            let doc = json!({ "schema_version": "0.2", "units": "mm", "elements": [
                { "kind": "column", "sync_key": "c", "base_point": [0, 0, 0], "height": height }
            ]});
            fs::write(&file, doc.to_string()).unwrap();
        };
        write_ir(3000.0);
        let opened =
            open_project_tab(state.clone(), file.to_string_lossy().into(), None, None, false)
                .await
                .unwrap();
        assert!(!opened.scene_ready);
        assert_eq!(opened.scene_revision, 0);
        assert!(!opened.source_path.contains(r"\\?\"), "{}", opened.source_path);
        assert!(!opened.root_dir.contains(r"\\?\"), "{}", opened.root_dir);

        let ready = loop {
            let ev = tokio::time::timeout(Duration::from_secs(60), rx.recv())
                .await
                .expect("no scene_ready project.state event")
                .unwrap();
            if ev.project_id.as_deref() != Some(opened.id.as_str()) {
                continue;
            }
            if ev.kind == "project.state" && ev.payload["scene_ready"] == true {
                break ev.payload;
            }
            assert_ne!(ev.kind, "scene.ready", "scene.ready preceded scene_ready=true");
        };
        assert_eq!(ready["scene_revision"], 1);
        assert_eq!(ready["loading"], false);
        {
            let map = state.projects.read().await;
            let rt = &map[&opened.id];
            let scene = rt.scene_json.as_ref().unwrap();
            // Single-source backwards compatibility: sync_key MUST remain un-prefixed!
            assert_eq!(scene["elements"][0]["sync_key"], "c");
        }

        // Unchanged geometry keeps the scene; changed geometry bumps scene_revision.
        let same = refresh_project(state.clone(), &opened.id, false).await.unwrap();
        assert!(same.scene_ready);
        assert_eq!(same.scene_revision, 1);

        // Parameter-only edit keeps geom_etag & cached BPV1, but rebuilds scene_json and bumps scene_revision.
        let prev_geom = same.geom_etag.clone();
        let prev_meta = same.meta_etag.clone();
        let doc_meta = json!({ "schema_version": "0.2", "units": "mm", "elements": [
            {
                "kind": "column",
                "sync_key": "c",
                "base_point": [0, 0, 0],
                "height": 3000.0,
                "parameters": { "Mark": "C-99" }
            }
        ]});
        fs::write(&file, doc_meta.to_string()).unwrap();
        let meta_only = refresh_project(state.clone(), &opened.id, false).await.unwrap();
        assert!(meta_only.scene_ready);
        assert_eq!(meta_only.geom_etag, prev_geom);
        assert_ne!(meta_only.meta_etag, prev_meta);
        assert_eq!(meta_only.scene_revision, 2);
        {
            let map = state.projects.read().await;
            let rt = &map[&opened.id];
            let mark = rt
                .scene_json
                .as_ref()
                .and_then(|s| s["elements"][0]["parameters"]["Mark"].as_str());
            assert_eq!(mark, Some("C-99"));
            assert!(rt.bpv1_bytes.is_some());
        }

        write_ir(4000.0);
        let changed = refresh_project(state.clone(), &opened.id, false).await.unwrap();
        assert!(changed.scene_ready);
        assert_eq!(changed.scene_revision, 3);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn metrics_error_is_recorded_on_summary_when_metrics_compute_fails() {
    let dir = std::env::temp_dir().join(format!("bimmux_metrics_err_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join(".bimmux")).unwrap();
    let file = dir.join("err_test.ir.json");
    let doc = json!({ "schema_version": "0.2", "units": "mm", "elements": [
        { "kind": "column", "sync_key": "c", "base_point": [0, 0, 0], "height": 3000.0 }
    ]});
    fs::write(&file, doc.to_string()).unwrap();
    // Invalid metric ID ('bad-id' contains '-') triggers deterministic in-process validation error
    fs::write(
        dir.join(".bimmux").join("dashboard.yaml"),
        "schema: bimmux.dashboard/1\npreset: iso-9836\nmetrics:\n  bad-id:\n    agg: count\n",
    )
    .unwrap();

    let state = AppState::new("t".to_string(), None);
    let opened = open_project_tab(state.clone(), file.to_string_lossy().into(), None, None, false)
        .await
        .unwrap();
    let refreshed = refresh_project(state.clone(), &opened.id, false).await.unwrap();
    assert!(
        refreshed
            .metrics_error
            .as_deref()
            .unwrap_or("")
            .contains("invalid characters"),
        "expected metrics_error to be populated, got {:?}",
        refreshed.metrics_error
    );
    assert!(refreshed.scene_ready);

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn opens_ifc_in_process_without_sidecar_bimmux_dir_and_emits_progress() {
    let dir = std::env::temp_dir().join(format!("bimmux_cockpit_ifc_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let ifc_path = dir.join("model.ifc");
    let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('model.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'CockpitIfc',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);
#21=IFCLOCALPLACEMENT($,#11);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,5000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((2500.,0.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('2O2Fr$t4X7Zf8NOew3FNr2',$,'Wall-1',$,'Ext 200',#21,#36,'W-1',.STANDARD.);
#41=IFCWALL('2O2Fr$t4X7Zf8NOew3FNr3',$,'Wall-NoGeom',$,'Ext 200',#21,$,'W-2',.STANDARD.);
#42=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000042',$,$,$,(#40,#41),#20);
ENDSEC;
END-ISO-10303-21;
"#;
    fs::write(&ifc_path, ifc_step).unwrap();

    let state = AppState::new("t".to_string(), None);
    let mut rx = state.ws_tx.subscribe();
    let opened = open_project_tab(
        state.clone(),
        ifc_path.to_string_lossy().into(),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    assert_eq!(opened.source_kind, "ifc");

    let mut stages: Vec<String> = Vec::new();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(60), rx.recv())
            .await
            .expect("timed out waiting for IFC scene_ready")
            .unwrap();
        if ev.project_id.as_deref() != Some(opened.id.as_str()) {
            continue;
        }
        if ev.kind == "project.progress" {
            if let Some(st) = ev.payload["stage"].as_str() {
                stages.push(st.to_string());
            }
        }
        if ev.kind == "project.state" && ev.payload["scene_ready"] == true {
            break;
        }
    }
    assert!(stages.iter().any(|s| s == "reading"), "stages={:?}", stages);
    assert!(stages.iter().any(|s| s == "geometry"), "stages={:?}", stages);
    assert!(!dir.join(".bimmux").exists(), "Must NEVER create .bimmux/ next to user IFC");

    let map = state.projects.read().await;
    let rt = &map[&opened.id];
    assert!(rt.bpv1_bytes.is_some());
    let scene = rt.scene_json.as_ref().unwrap();
    let wall = scene["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "Wall-1")
        .unwrap();
    assert_eq!(wall["ifc_guid"], "2O2Fr$t4X7Zf8NOew3FNr2");
    assert_eq!(wall["ifc_class"], "IfcWall");
    assert_eq!(wall["level"], "Level 1");
    assert!(
        wall["meshes"].as_array().unwrap().is_empty(),
        "Cockpit scene_json should omit inline meshes when BPV1 is built"
    );

    let log = state.activity.lock().await;
    assert!(
        log.iter().any(|a| a.message.contains("1 without geometry")),
        "expected skipped-geometry count in activity log: {:?}",
        *log
    );

    drop(log);
    drop(map);
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn compares_against_project_yaml_baseline_file() {
    let dir = std::env::temp_dir().join(format!(
        "bimmux_cockpit_baseline_{}_{}",
        std::process::id(),
        now_ms()
    ));
    let bm = dir.join(".bimmux");
    fs::create_dir_all(&bm).unwrap();

    let base_doc = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            { "kind": "wall", "sync_key": "wall/W1", "height": 3000.0, "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] } },
            { "kind": "wall", "sync_key": "wall/W2", "height": 3000.0, "curve": { "type": "line", "start": [0, 3000, 0], "end": [4000, 3000, 0] } }
        ]
    });
    let curr_doc = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            { "kind": "wall", "sync_key": "wall/W1", "height": 4200.0, "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] } },
            { "kind": "wall", "sync_key": "wall/W3", "height": 3000.0, "curve": { "type": "line", "start": [0, 6000, 0], "end": [4000, 6000, 0] } }
        ]
    });
    let base_file = dir.join("baseline.ir.json");
    let curr_file = dir.join("current.ir.json");
    fs::write(&base_file, base_doc.to_string()).unwrap();
    fs::write(&curr_file, curr_doc.to_string()).unwrap();
    fs::write(
        bm.join("project.yaml"),
        "schema: bimmux.project/1\nname: BaselineTest\nactive: main\nsources:\n  main:\n    file: current.ir.json\nbaseline:\n  file: baseline.ir.json\n",
    )
    .unwrap();

    let state = AppState::new("t".to_string(), None);
    let opened = open_project_tab(
        state.clone(),
        dir.to_string_lossy().into(),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    assert!(
        opened
            .baseline_path
            .as_deref()
            .is_some_and(|p| p.ends_with("baseline.ir.json")),
        "expected baseline_path, got {:?}",
        opened.baseline_path
    );

    {
        let mut map = state.projects.write().await;
        map.get_mut(&opened.id).unwrap().summary.compare_project_id =
            Some(BASELINE_COMPARE_ID.to_string());
    }
    let refreshed = refresh_project(state.clone(), &opened.id, true)
        .await
        .unwrap();
    assert!(refreshed.scene_ready);
    assert_eq!(
        refreshed.compare_project_id.as_deref(),
        Some(BASELINE_COMPARE_ID)
    );

    let map = state.projects.read().await;
    let rt = &map[&opened.id];
    assert!(rt.baseline_ir_doc.is_some());
    let scene = rt.scene_json.as_ref().unwrap();
    assert_eq!(scene["has_diff"], true);
    assert_eq!(scene["summary"]["diff"]["added"], 1);
    assert_eq!(scene["summary"]["diff"]["modified_geom"], 1);
    assert_eq!(scene["summary"]["diff"]["removed"], 1);

    drop(map);
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn federated_multi_source_keeps_separate_ir_shared_origin_partial_failure_and_cross_clash() {
    let dir = std::env::temp_dir().join(format!(
        "bimmux_fed_p3_{}_{}",
        std::process::id(),
        now_ms()
    ));
    fs::create_dir_all(&dir).unwrap();

    // Both AR and KR live in far MSK-77 coordinates (~2,500 km), share the exact same
    // "Level 1" (at different elevations!) and colliding sync_key "el/1".
    let bx = 2_500_000_000.0;
    let by = 1_400_000_000.0;
    let ar_doc = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
            { "kind": "wall", "sync_key": "el/1", "name": "AR Wall", "level": "Level 1", "height": 3000.0, "thickness_mm": 200.0,
              "curve": { "type": "line", "start": [bx, by, 0.0], "end": [bx + 5000.0, by, 0.0] } },
            // Intra-AR overlapping wall (must be filtered out in cross_model clash mode!)
            { "kind": "wall", "sync_key": "el/intra", "name": "AR Intra Wall", "level": "Level 1", "height": 3000.0, "thickness_mm": 200.0,
              "curve": { "type": "line", "start": [bx + 500.0, by - 20.0, 0.0], "end": [bx + 2500.0, by - 20.0, 0.0] } }
        ]
    });
    let mep_doc = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 150.0 },
            // Pipe piercing straight through AR Wall at (bx + 2500, by, 1500)
            { "kind": "pipe", "sync_key": "el/1", "name": "MEP Pipe", "level": "Level 1", "diameter_mm": 150.0,
              "curve": { "type": "line", "start": [bx + 2500.0, by - 1500.0, 1500.0], "end": [bx + 2500.0, by + 1500.0, 1500.0] } }
        ]
    });

    let ar_file = dir.join("AR_model.ir.json");
    let mep_file = dir.join("MEP_model.ir.json");
    fs::write(&ar_file, ar_doc.to_string()).unwrap();
    fs::write(&mep_file, mep_doc.to_string()).unwrap();

    let state = AppState::new("t".to_string(), None);
    let opened = open_project_tab_multi(
        state.clone(),
        vec![
            ar_file.to_string_lossy().into(),
            mep_file.to_string_lossy().into(),
        ],
        Some("FedTest".into()),
        None,
        false,
    )
    .await
    .unwrap();
    let ready = refresh_project(state.clone(), &opened.id, false).await.unwrap();
    assert_eq!(ready.sources.len(), 2);
    assert!(ready.coord_warning.is_none());

    let (ar_id, mep_id, ar_rev_before) = {
        let map = state.projects.read().await;
        let rt = &map[&opened.id];
        let ar = &rt.sources[0];
        let mep = &rt.sources[1];
        assert_eq!(ar.summary.discipline, "arch");
        assert_eq!(mep.summary.discipline, "mep");

        // 1. Separate un-merged IR docs (colliding "Level 1" elevations & raw sync_keys preserved!)
        assert_eq!(ar.ir_doc.as_ref().unwrap()["elements"][0]["elevation"], 0.0);
        assert_eq!(mep.ir_doc.as_ref().unwrap()["elements"][0]["elevation"], 150.0);
        assert_eq!(ar.ir_doc.as_ref().unwrap()["elements"][1]["sync_key"], "el/1");
        assert_eq!(mep.ir_doc.as_ref().unwrap()["elements"][1]["sync_key"], "el/1");

        // 2. Shared f64 origin_m across both BPV1 buffers!
        let o_ar = read_bpv1_origin(ar.bpv1_bytes.as_ref().unwrap());
        let o_mep = read_bpv1_origin(mep.bpv1_bytes.as_ref().unwrap());
        assert!((o_ar[0] - 2_500_000.0).abs() < 10.0);
        assert_eq!(o_ar, o_mep, "Both sources must share identical project origin_m");

        // 3. Composite keys on combined scene_json
        let els = rt.scene_json.as_ref().unwrap()["elements"].as_array().unwrap();
        let ar_key = format!("{}::el/1", ar.summary.id);
        let mep_key = format!("{}::el/1", mep.summary.id);
        assert!(els.iter().any(|e| e["sync_key"] == ar_key && e["raw_sync_key"] == "el/1"));
        assert!(els.iter().any(|e| e["sync_key"] == mep_key && e["raw_sync_key"] == "el/1"));

        (ar.summary.id.clone(), mep.summary.id.clone(), ar.summary.revision)
    };

    // 4. Cross-model clash detection: finds AR × MEP clash and excludes intra-AR wall overlap!
    let cross_clash = run_project_clash(
        state.clone(),
        &opened.id,
        ClashRunOptions {
            scope: Some("cross_model".into()),
            pair: None,
        },
    )
    .await
    .unwrap();
    let clashes = cross_clash["clashes"].as_array().unwrap();
    assert!(!clashes.is_empty(), "Expected AR × MEP intersection clash");
    for c in clashes {
        let sa = c["element_a"]["source_set"].as_str().unwrap();
        let sb = c["element_b"]["source_set"].as_str().unwrap();
        assert_ne!(sa, sb, "cross_model must exclude intra-file clashes: {:?}", c);
        let ska = c["element_a"]["sync_key"].as_str().unwrap();
        assert!(ska.contains("::"), "multi-source clash keys must be prefixed: {}", ska);
    }

    // All-clashes mode DOES include intra-AR wall overlap too
    let all_clash = run_project_clash(
        state.clone(),
        &opened.id,
        ClashRunOptions {
            scope: Some("all".into()),
            pair: None,
        },
    )
    .await
    .unwrap();
    assert!(
        all_clash["clashes"].as_array().unwrap().len() > clashes.len(),
        "all mode should find intra-file clash in addition to cross-model clash"
    );

    // 5. Single-source reload caching + partial-failure stale isolation:
    // Corrupt MEP file -> refresh ONLY MEP -> MEP becomes stale while retaining last valid BPV1/IR,
    // and AR does NOT re-ingest (revision unchanged)!
    fs::write(&mep_file, "{ invalid json !!!").unwrap();
    let after_fail = refresh_project_source(state.clone(), &opened.id, &mep_id)
        .await
        .unwrap();
    assert!(after_fail.scene_ready);
    {
        let map = state.projects.read().await;
        let rt = &map[&opened.id];
        let ar = rt.sources.iter().find(|s| s.summary.id == ar_id).unwrap();
        let mep = rt.sources.iter().find(|s| s.summary.id == mep_id).unwrap();
        assert_eq!(ar.summary.revision, ar_rev_before, "AR must stay cached when MEP reloads");
        assert!(!ar.summary.stale);
        assert!(mep.summary.stale, "Corrupted MEP source must be marked stale");
        assert!(mep.summary.last_error.is_some());
        assert!(mep.ir_doc.is_some(), "Last valid MEP IR must be preserved");
        assert!(mep.bpv1_bytes.is_some(), "Last valid MEP BPV1 must be preserved");
    }

    // 6. Coordinate drift warning when offsetting MEP by 800 m (800_000 mm)
    let drifted = patch_project_source(
        state.clone(),
        &opened.id,
        &mep_id,
        SourcePatchReq {
            offset_mm: Some([800_000.0, 0.0, 0.0]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let cw = drifted.coord_warning.as_deref().unwrap_or("");
    assert!(
        cw.contains("AR_model") && cw.contains("MEP_model") && (cw.contains("797") || cw.contains("800")),
        "Expected coord_warning mentioning ~800 m drift, got {:?}",
        drifted.coord_warning
    );

    // 7. Removing MEP source from project must NEVER delete MEP file on disk,
    // and returning to single-source restores un-prefixed sync_keys!
    let after_rm = remove_project_source(state.clone(), &opened.id, &mep_id)
        .await
        .unwrap();
    assert_eq!(after_rm.sources.len(), 1);
    assert!(mep_file.is_file(), "DELETE /sources/{mep_id} must NEVER delete files on disk!");
    {
        let map = state.projects.read().await;
        let rt = &map[&opened.id];
        let els = rt.scene_json.as_ref().unwrap()["elements"].as_array().unwrap();
        assert!(
            els.iter().any(|e| e["sync_key"] == "el/1"),
            "Single-source project must keep un-prefixed sync_keys"
        );
        assert!(
            !els.iter().any(|e| e["sync_key"].as_str().unwrap_or("").contains("::")),
            "Single-source project must not prefix sync_keys"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn trust_gate_audits_sources_run_in_project_yaml() {
    let dir = std::env::temp_dir().join(format!(
        "bimmux_trust_src_{}_{}",
        std::process::id(),
        now_ms()
    ));
    let bm = dir.join(".bimmux");
    fs::create_dir_all(&bm).unwrap();
    let m_file = dir.join("model.ir.json");
    fs::write(
        &m_file,
        json!({"schema_version":"0.2","units":"mm","elements":[]}).to_string(),
    )
    .unwrap();
    fs::write(
        bm.join("project.yaml"),
        "schema: bimmux.project/1\nname: TrustSrc\nactive: ar\nsources:\n  ar:\n    file: model.ir.json\n    run: [\"python\", \"gen_ar.py\"]\n",
    )
    .unwrap();

    let state = AppState::new("t".to_string(), None);
    let opened = open_project_tab(state.clone(), dir.to_string_lossy().into(), None, None, false)
        .await
        .unwrap();
    assert!(opened.has_untrusted_scripts);
    let map = state.projects.read().await;
    let rt = &map[&opened.id];
    assert!(
        rt.untrusted_scripts.iter().any(|u| u.id == "source:ar" && !u.trusted),
        "Expected source:ar in untrusted_scripts, got {:?}",
        rt.untrusted_scripts
    );
    drop(map);
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn metrics_scope_switching_uses_in_process_prewarmed_cache_without_subprocess() {
    let dir = std::env::temp_dir().join(format!(
        "bimmux_scope_cache_{}_{}",
        std::process::id(),
        now_ms()
    ));
    fs::create_dir_all(&dir).unwrap();
    let ar_file = dir.join("AR_slab.ir.json");
    let kr_file = dir.join("KR_slab.ir.json");
    let make_slab_doc = |src_id: &str, size_mm: f64| {
        json!({
            "schema_version": "0.2",
            "units": "mm",
            "source": { "id": src_id },
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                {
                    "sync_key": "slab/1",
                    "kind": "floor",
                    "level": "L1",
                    "structural": true,
                    "type_name": "Concrete Slab 200mm",
                    "boundary": [
                        { "start": [0.0, 0.0, 0.0], "end": [size_mm, 0.0, 0.0] },
                        { "start": [size_mm, 0.0, 0.0], "end": [size_mm, 10000.0, 0.0] },
                        { "start": [size_mm, 10000.0, 0.0], "end": [0.0, 10000.0, 0.0] },
                        { "start": [0.0, 10000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ]
                }
            ]
        })
    };
    // AR = 10m x 10m = 100 m2; KR = 20m x 10m = 200 m2
    fs::write(&ar_file, make_slab_doc("ar", 10000.0).to_string()).unwrap();
    fs::write(&kr_file, make_slab_doc("kr", 20000.0).to_string()).unwrap();

    let mut state = Arc::try_unwrap(AppState::new("t".to_string(), None)).ok().unwrap();
    // Prove 100% in-process execution (never spawns external bimmux binary)
    state.bimmux_bin = dir.join("nonexistent_bimmux_binary_xyz.exe");
    let state = Arc::new(state);
    let opened = open_project_tab_multi(
        state.clone(),
        vec![
            ar_file.to_string_lossy().into(),
            kr_file.to_string_lossy().into(),
        ],
        None,
        None,
        false,
    )
    .await
    .unwrap();
    let refreshed = refresh_project(state.clone(), &opened.id, false).await.unwrap();
    assert_eq!(refreshed.sources.len(), 2);
    let ar_id = refreshed.sources[0].id.clone();
    let kr_id = refreshed.sources[1].id.clone();

    let read_gfa = |rt: &ProjectTabRuntime| -> f64 {
        rt.metrics_report
            .as_ref()
            .unwrap()["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "gfa")
            .and_then(|m| m["value"].as_f64())
            .unwrap()
    };

    // Pre-warmed cache must already hold All models + both individual scopes (3 entries)
    {
        let map = state.projects.read().await;
        let rt = &map[&opened.id];
        assert!(
            rt.metrics_cache.len() >= 3,
            "Expected prewarmed metrics_cache (>=3 entries), got {}",
            rt.metrics_cache.len()
        );
        assert!(
            rt.sources.iter().all(|s| s.metrics_facts.is_some()),
            "All sources must have cached SourceFacts"
        );
        assert!((read_gfa(rt) - 300.0).abs() < 0.1, "All models GFA should be 300 m2");
    }

    // Switch to AR -> instant cache hit, GFA = 100 m2
    set_metrics_source_scope(state.clone(), &opened.id, Some(ar_id.clone()))
        .await
        .unwrap();
    {
        let map = state.projects.read().await;
        let rt = &map[&opened.id];
        assert_eq!(rt.summary.metrics_source_id.as_deref(), Some(ar_id.as_str()));
        assert!((read_gfa(rt) - 100.0).abs() < 0.1, "AR GFA should be 100 m2");
    }

    // Switch to KR -> instant cache hit, GFA = 200 m2
    set_metrics_source_scope(state.clone(), &opened.id, Some(kr_id.clone()))
        .await
        .unwrap();
    {
        let map = state.projects.read().await;
        let rt = &map[&opened.id];
        assert_eq!(rt.summary.metrics_source_id.as_deref(), Some(kr_id.as_str()));
        assert!((read_gfa(rt) - 200.0).abs() < 0.1, "KR GFA should be 200 m2");
    }

    // Switch back to All models -> instant cache hit, GFA = 300 m2
    set_metrics_source_scope(state.clone(), &opened.id, None)
        .await
        .unwrap();
    {
        let map = state.projects.read().await;
        let rt = &map[&opened.id];
        assert!(rt.summary.metrics_source_id.is_none());
        assert!((read_gfa(rt) - 300.0).abs() < 0.1, "All models GFA should be 300 m2");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn scene_json_exposes_transformed_ifc_site_basepoints() {
    let dir = std::env::temp_dir().join(format!("bimmux_basepoints_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let ifc_path = dir.join("НН_К01_С01_АР_АГР.ifc");
    let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('bp.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'BpProj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#13=IFCCARTESIANPOINT((10000.,0.,0.));
#14=IFCAXIS2PLACEMENT3D(#13,$,$);
#15=IFCLOCALPLACEMENT($,#14);
#16=IFCSITE('0000000000000000000016',$,'Site',$,$,#15,$,$,.ELEMENT.,$,$,$,$,$);
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#15,$,$,.ELEMENT.,0.);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,4000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((2000.,0.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'Wall-1',$,'Wall',#15,#36,'W-1',.STANDARD.);
#41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000041',$,$,$,(#40),#20);
ENDSEC;
END-ISO-10303-21;
"#;
    fs::write(&ifc_path, ifc_step).unwrap();

    let state = AppState::new("t".to_string(), None);
    let opened = open_project_tab(
        state.clone(),
        ifc_path.to_string_lossy().into(),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    refresh_project(state.clone(), &opened.id, false).await.unwrap();

    let sid = opened.primary_source_id.clone();
    // Verify initial IfcSite origin (10, 0, 0) m + filename label
    {
        let map = state.projects.read().await;
        let sc = map[&opened.id].scene_json.as_ref().unwrap();
        let bps = sc["basepoints"].as_array().unwrap();
        assert_eq!(bps.len(), 1);
        assert_eq!(bps[0]["label"], "НН_К01_С01_АР_АГР.ifc");
        assert_eq!(bps[0]["origin_source"], "ifc_site");
        assert!((bps[0]["position_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-3);
    }

    // Apply 90 deg rotation + (5000, 2000, 1000) mm offset -> (10, 0, 0) rotated 90 deg = (0, 10, 0), + (5, 2, 1) = (5, 12, 1) m
    patch_project_source(
        state.clone(),
        &opened.id,
        &sid,
        SourcePatchReq {
            offset_mm: Some([5000.0, 2000.0, 1000.0]),
            rotation_deg: Some(90.0),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    {
        let map = state.projects.read().await;
        let sc = map[&opened.id].scene_json.as_ref().unwrap();
        let pos = sc["basepoints"][0]["position_m"].as_array().unwrap();
        assert!((pos[0].as_f64().unwrap() - 5.0).abs() < 1e-3, "pos={:?}", pos);
        assert!((pos[1].as_f64().unwrap() - 12.0).abs() < 1e-3, "pos={:?}", pos);
        assert!((pos[2].as_f64().unwrap() - 1.0).abs() < 1e-3, "pos={:?}", pos);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn live_dashboard_reload_picks_up_new_dashboard_yaml_with_ifczone_and_not() {
    let dir = std::env::temp_dir().join(format!("bimmux_cockpit_dash_reload_{}", now_ms()));
    let _ = fs::create_dir_all(&dir);
    let ifc_path = dir.join("house_tep.ifc");
    let ifc_step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition'),'2;1');
FILE_NAME('house_tep.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'Proj',$,$,$,$,(#10),#2);
#2=IFCUNITASSIGNMENT((#3,#4));
#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#4=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);
#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);
#11=IFCAXIS2PLACEMENT3D(#12,$,$);
#12=IFCCARTESIANPOINT((0.,0.,0.));
#15=IFCLOCALPLACEMENT($,#11);
#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Этаж 1',$,$,#15,$,$,.ELEMENT.,0.);
#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,4000.,200.);
#31=IFCAXIS2PLACEMENT2D(#32,$);
#32=IFCCARTESIANPOINT((2000.,0.));
#33=IFCDIRECTION((0.,0.,1.));
#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);
#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));
#40=IFCWALL('0000000000000000000040',$,'Wall-1',$,'Wall',#15,#36,'W-1',.STANDARD.);
#41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000041',$,$,$,(#40),#20);
#90=IFCSPACE('1x$yZ9aB8cD7eF6gH5iJ4k',$,'101',$,'Жилое',#15,$,'Квартира 1',.ELEMENT.,.INTERNAL.,$);
#91=IFCSPACE('2x$yZ9aB8cD7eF6gH5iJ4k',$,'102',$,'Техническое',#15,$,'Шахта',.ELEMENT.,.INTERNAL.,$);
#92=IFCRELAGGREGATES('0000000000000000000092',$,$,$,#20,(#90,#91));
#93=IFCQUANTITYAREA('NetFloorArea',$,$,50.0,$);
#94=IFCQUANTITYAREA('GrossFloorArea',$,$,57.5,$);
#95=IFCELEMENTQUANTITY('0000000000000000000095',$,'Qto_SpaceBaseQuantities',$,$,(#93,#94));
#96=IFCRELDEFINESBYPROPERTIES('0000000000000000000096',$,$,$,(#90),#95);
#97=IFCQUANTITYAREA('NetFloorArea',$,$,4.0,$);
#98=IFCELEMENTQUANTITY('0000000000000000000098',$,'Qto_SpaceBaseQuantities',$,$,(#97));
#99=IFCRELDEFINESBYPROPERTIES('0000000000000000000099',$,$,$,(#91),#98);
#100=IFCZONE('0000000000000000000100',$,'СПП в ГНС',$,'СПП',$);
#101=IFCRELASSIGNSTOGROUP('0000000000000000000101',$,$,$,(#90),$,#100);
ENDSEC;
END-ISO-10303-21;
"#;
    fs::write(&ifc_path, ifc_step).unwrap();

    let state = AppState::new("t".to_string(), None);
    // Open with auto_watch=false and NO `.bimmux/` folder present
    let opened = open_project_tab(
        state.clone(),
        ifc_path.to_string_lossy().into(),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    refresh_project(state.clone(), &opened.id, false).await.unwrap();
    let geom_etag_before = state.projects.read().await[&opened.id]
        .summary
        .geom_etag
        .clone();

    // Agent creates `.bimmux/dashboard.yaml` AFTER tab is open
    let bm_dir = dir.join(".bimmux");
    fs::create_dir_all(&bm_dir).unwrap();
    let dash_path = bm_dir.join("dashboard.yaml");
    fs::write(
        &dash_path,
        r#"schema: bimmux.dashboard/1
preset: iso-9836
metrics:
  spp_gns:
    label: "СПП в ГНС"
    agg: sum
    of: param:GrossFloorArea
    where:
      kind: room
      params:
        IfcZone: "*СПП*"
    by: storey
    unit: m2
  total_area:
    label: "Общая площадь"
    agg: sum
    of: area_plan
    where:
      kind: room
      not:
        name: "*Шахта*"
    by: storey
    unit: m2
"#,
    )
    .unwrap();

    // 1. Wait for the always-on config watcher (even though auto_watch=false and `.bimmux/` did
    //    not exist when the tab opened!) to automatically detect `.bimmux/dashboard.yaml` and recompute metrics.
    let mut auto_reloaded = false;
    for _ in 0..30 {
        {
            let map = state.projects.read().await;
            if let Some(arr) = map[&opened.id]
                .metrics_report
                .as_ref()
                .and_then(|m| m["metrics"].as_array())
            {
                if arr.iter().any(|m| m["id"] == "spp_gns") {
                    auto_reloaded = true;
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        auto_reloaded,
        "Always-on config watcher must auto-reload newly created .bimmux/dashboard.yaml even when auto_watch=false"
    );

    // 2. Explicit reload API (used by `bimmux cockpit --reload`) must match by path and return exact values
    let reloaded = reload_matching_dashboards(
        state.clone(),
        None,
        Some(&dash_path.to_string_lossy()),
    )
    .await
    .unwrap();
    assert_eq!(reloaded.len(), 1);
    assert!(reloaded[0]["metrics_error"].is_null());

    let metrics_arr = reloaded[0]["metrics"]["metrics"].as_array().unwrap();
    let spp = metrics_arr.iter().find(|m| m["id"] == "spp_gns").unwrap();
    let tot = metrics_arr.iter().find(|m| m["id"] == "total_area").unwrap();
    assert!((spp["value"].as_f64().unwrap() - 57.5).abs() < 1e-3);
    assert!((tot["value"].as_f64().unwrap() - 50.0).abs() < 1e-3);

    let geom_etag_after = state.projects.read().await[&opened.id]
        .summary
        .geom_etag
        .clone();
    assert_eq!(
        geom_etag_before, geom_etag_after,
        "Dashboard reload must recompute metrics in-process without re-ingesting geometry"
    );

    let _ = close_project_tab(state.clone(), &opened.id).await;
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn arc151_parent_dashboard_with_blobs_reload_broken_yaml_and_zero_3d_touch() {
    let root = std::env::temp_dir().join(format!("bimmux_arc151_parent_{}", now_ms()));
    let child = root.join("sub");
    let _ = fs::create_dir_all(child.join(".bimmux").join("blobs"));
    let ir_path = child.join("model.ir.json");
    fs::write(
        &ir_path,
        serde_json::to_string(&json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "rm/1", "kind": "room", "name": "Hall", "level": "L1", "area_m2": 42.0 }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let state = AppState::new("t".to_string(), None);
    let opened = open_project_tab(
        state.clone(),
        ir_path.to_string_lossy().into(),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    refresh_project(state.clone(), &opened.id, false).await.unwrap();
    let (scene_rev_before, geom_etag_before) = {
        let map = state.projects.read().await;
        let s = &map[&opened.id].summary;
        (s.scene_revision, s.geom_etag.clone())
    };

    // Create parent `.bimmux/dashboard.yaml` AFTER tab opened (while child has empty `.bimmux/blobs`)
    let parent_bm = root.join(".bimmux");
    fs::create_dir_all(&parent_bm).unwrap();
    let parent_dash = parent_bm.join("dashboard.yaml");
    fs::write(
        &parent_dash,
        r#"schema: bimmux.dashboard/1
preset: none
metrics:
  hall_area:
    label: "Hall Area"
    agg: sum
    of: area_plan
    where: { kind: room, name: "*Hall*" }
    unit: m2
"#,
    )
    .unwrap();

    // Explicit reload with `<parent>/.bimmux/dashboard.yaml` must match the child tab and pick up `preset: none`
    let reloaded = reload_matching_dashboards(
        state.clone(),
        None,
        Some(&parent_dash.to_string_lossy()),
    )
    .await
    .unwrap();
    assert_eq!(reloaded.len(), 1);
    assert!(reloaded[0]["metrics_error"].is_null(), "err={:?}", reloaded[0]["metrics_error"]);
    assert_eq!(reloaded[0]["preset"], "none");
    let arr = reloaded[0]["metrics"]["metrics"].as_array().unwrap();
    assert_eq!(arr.len(), 1, "preset: none must not pull ISO 9836 metrics: {:?}", arr);
    assert!((arr[0]["value"].as_f64().unwrap() - 42.0).abs() < 1e-3);

    // Broken YAML must surface `metrics_error` while preserving last good `metrics_report`
    fs::write(&parent_dash, "schema: bimmux.dashboard/1\nmetrics: [invalid: yaml:\n").unwrap();
    let broken = reload_project_dashboard_from_disk(state.clone(), &opened.id, true)
        .await
        .unwrap();
    assert!(broken["metrics_error"].is_string());
    assert!(
        broken["metrics"]["metrics"].is_array(),
        "last good metrics must be preserved on broken YAML"
    );

    // UI save via `update_project_dashboard` must NOT bump `scene_revision` or `geom_etag`
    let (scene_rev_pre_save, geom_etag_pre_save) = {
        let map = state.projects.read().await;
        let s = &map[&opened.id].summary;
        (s.scene_revision, s.geom_etag.clone())
    };
    let saved = update_project_dashboard(
        state.clone(),
        &opened.id,
        json!({
            "schema": "bimmux.dashboard/1",
            "preset": "none",
            "metrics": {
                "hall_area": {
                    "label": "Hall Area",
                    "agg": "sum",
                    "of": "area_plan",
                    "where": { "kind": "room" },
                    "unit": "m2"
                }
            }
        }),
    )
    .await
    .unwrap();
    let _ = (scene_rev_before, geom_etag_before);
    assert_eq!(saved.scene_revision, scene_rev_pre_save);
    assert_eq!(saved.geom_etag, geom_etag_pre_save);
    assert!(!saved.loading);

    let _ = close_project_tab(state.clone(), &opened.id).await;
    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
async fn concurrent_refresh_and_open_initial_load_serialize_without_double_scene_revision() {
    let root = std::env::temp_dir().join(format!(
        "bimmux_refresh_serialize_{}_{}",
        std::process::id(),
        now_ms()
    ));
    fs::create_dir_all(&root).unwrap();
    let ir_path = root.join("model.ir.json");
    fs::write(
        &ir_path,
        serde_json::to_string(&json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "rm/1", "kind": "room", "name": "Hall", "level": "L1", "area_m2": 42.0 }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let state = AppState::new("t".to_string(), None);
    let opened = open_project_tab(
        state.clone(),
        ir_path.to_string_lossy().into(),
        None,
        None,
        false,
    )
    .await
    .unwrap();

    // Launch several concurrent refreshes right on top of open_project_tab's initial background load.
    let (r1, r2, r3) = tokio::join!(
        refresh_project(state.clone(), &opened.id, false),
        refresh_project(state.clone(), &opened.id, false),
        refresh_project(state.clone(), &opened.id, false),
    );
    let s1 = r1.unwrap();
    let s2 = r2.unwrap();
    let s3 = r3.unwrap();
    assert_eq!(s1.scene_revision, 1);
    assert_eq!(s2.scene_revision, 1);
    assert_eq!(s3.scene_revision, 1);
    assert!(!s1.loading && !s2.loading && !s3.loading);

    // Give the spawned InitialOnly task a moment to run if it had not yet acquired the lock.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let saved = update_project_dashboard(
        state.clone(),
        &opened.id,
        json!({
            "schema": "bimmux.dashboard/1",
            "preset": "none",
            "metrics": {}
        }),
    )
    .await
    .unwrap();
    assert_eq!(saved.scene_revision, 1);
    assert!(!saved.loading);

    let _ = close_project_tab(state.clone(), &opened.id).await;
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn bimcraft_read_args_includes_drawings_flag_and_fallback_detection() {
    let path = Path::new("model_sample.bimc");
    assert_eq!(
        bimcraft_read_args(path, true),
        vec!["bimcraft", "read", "--drawings", "model_sample.bimc"]
    );
    assert_eq!(
        bimcraft_read_args(path, false),
        vec!["bimcraft", "read", "model_sample.bimc"]
    );
    assert!(stderr_rejects_drawings_flag(
        "error: unexpected argument '--drawings' found"
    ));
    assert!(stderr_rejects_drawings_flag(
        "error: unknown option --drawings"
    ));
    assert!(!stderr_rejects_drawings_flag(
        "error: failed to open archive model_sample.bimc"
    ));
}

#[test]
fn extract_drawings_summary_counts_sheets_views_items_and_audit_defects() {
    let v03_doc = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": []
    });
    assert!(extract_drawings_summary_from_ir(&v03_doc).is_none());

    let v04_doc = json!({
        "schema_version": "0.4",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "kind": "floor_plan",
                    "sync_key": "view/plan_l1",
                    "name": "Level 1 Plan",
                    "level": "Level 1",
                    "scale": 50,
                    "crop": [[0.0, 0.0], [10000.0, 8000.0]]
                },
                {
                    "kind": "section",
                    "sync_key": "view/sec_a",
                    "name": "Section A-A",
                    "line": { "start": [0.0, 4000.0], "end": [10000.0, 4000.0] },
                    "near": 0.0,
                    "far": 2000.0,
                    "z_range": [0.0, 4000.0],
                    "scale": 50
                },
                {
                    "kind": "drafting",
                    "sync_key": "view/draft_1",
                    "name": "Wall Detail",
                    "scale": 10
                },
                {
                    "kind": "sheet",
                    "sync_key": "sheet/a102",
                    "number": "A-102",
                    "name": "Details",
                    "width_mm": 594.0,
                    "height_mm": 420.0
                },
                {
                    "kind": "sheet",
                    "sync_key": "sheet/a101",
                    "number": "A-101",
                    "name": "Very Long Architectural Floor Plans and Sections Title That Overflows Cell",
                    "size": "A1",
                    "width_mm": 841.0,
                    "height_mm": 594.0
                }
            ],
            "items": [
                {
                    "kind": "viewport",
                    "sync_key": "vp/plan_l1",
                    "sheet_key": "sheet/a101",
                    "view_key": "view/plan_l1",
                    "center_mm": [200.0, 300.0],
                    "scale": 50
                },
                {
                    "kind": "viewport",
                    "sync_key": "vp/sec_a_offsheet",
                    "sheet_key": "sheet/a101",
                    "view_key": "view/sec_a",
                    "center_mm": [900.0, 300.0],
                    "scale": 50
                },
                {
                    "kind": "text_note",
                    "sync_key": "note/1",
                    "view_key": "view/plan_l1",
                    "position": [1000.0, 1000.0],
                    "text": "Sample Note"
                }
            ]
        }
    });

    let summary =
        extract_drawings_summary_from_ir(&v04_doc).expect("v0.4 drawings summary");
    assert_eq!(summary.sheets_count, 2);
    assert_eq!(summary.views_count, 3);
    assert_eq!(summary.items_count, 3);
    assert_eq!(summary.views_by_kind.get("floor_plan"), Some(&1));
    assert_eq!(summary.views_by_kind.get("section"), Some(&1));
    assert_eq!(summary.views_by_kind.get("drafting"), Some(&1));
    assert_eq!(summary.sheets[0].number, "A-101");
    assert_eq!(summary.sheets[0].paper_size, "A1");
    assert_eq!(summary.sheets[0].viewport_count, 2);
    assert_eq!(summary.sheets[1].number, "A-102");
    assert_eq!(summary.sheets[1].paper_size, "594x420 mm");
    assert_eq!(summary.sheets[1].viewport_count, 0);
    assert!(
        summary
            .defects
            .iter()
            .any(|d| d.code == "DRAWING_SHEET_TITLE_LONG"),
        "expected DRAWING_SHEET_TITLE_LONG, got {:?}",
        summary.defects
    );
    assert!(
        summary
            .defects
            .iter()
            .any(|d| d.code == "DRAWING_VIEWPORT_OUT_OF_SHEET"),
        "expected DRAWING_VIEWPORT_OUT_OF_SHEET, got {:?}",
        summary.defects
    );
    assert!(summary.defects_errors >= 1);
    assert!(summary.defects_warnings >= 1);
}

#[tokio::test]
async fn refresh_project_populates_v04_drawings_summary() {
    let dir = std::env::temp_dir().join(format!(
        "bimmux_cockpit_v04_drawings_{}_{}",
        std::process::id(),
        now_ms()
    ));
    fs::create_dir_all(&dir).unwrap();
    let ir_path = dir.join("sample_v04.ir.json");
    fs::write(
        &ir_path,
        serde_json::to_string(&json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
            ],
            "drawings": {
                "complete": true,
                "views": [
                    {
                        "kind": "floor_plan",
                        "sync_key": "view/l1",
                        "name": "Level 1",
                        "level": "Level 1",
                        "scale": 100,
                        "crop": [[0.0, 0.0], [5000.0, 5000.0]]
                    },
                    {
                        "kind": "sheet",
                        "sync_key": "sheet/s1",
                        "number": "A-001",
                        "name": "Ground Floor",
                        "size": "A2",
                        "width_mm": 594.0,
                        "height_mm": 420.0
                    }
                ],
                "items": [
                    {
                        "kind": "viewport",
                        "sync_key": "vp/l1",
                        "sheet_key": "sheet/s1",
                        "view_key": "view/l1",
                        "center_mm": [200.0, 200.0],
                        "scale": 100
                    }
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let state = AppState::new("t".to_string(), None);
    let opened = open_project_tab(
        state.clone(),
        ir_path.to_string_lossy().into(),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    let refreshed = refresh_project(state.clone(), &opened.id, false)
        .await
        .unwrap();
    assert_eq!(refreshed.drawings_sheets_count, 1);
    assert_eq!(refreshed.drawings_defects_count, 0);

    let map = state.projects.read().await;
    let drawings = map[&opened.id]
        .drawings_summary
        .as_ref()
        .expect("drawings_summary populated");
    assert_eq!(drawings.sheets_count, 1);
    assert_eq!(drawings.views_count, 1);
    assert_eq!(drawings.items_count, 1);
    assert_eq!(drawings.sheets[0].number, "A-001");
    assert_eq!(drawings.sheets[0].viewport_count, 1);
    drop(map);

    let _ = close_project_tab(state.clone(), &opened.id).await;
    let _ = fs::remove_dir_all(&dir);
}
