"""Headless unit tests for bimmux UNIX analysis, audit, inspection, and report filters."""

from __future__ import annotations

import ast
import copy
import json
import subprocess
import sys
from pathlib import Path
from typing import Any, Callable

from bimmux_py import box_mesh


def _run_script(
    python_exe: str,
    script: Path,
    args: list[str],
    stdin_doc: dict[str, Any] | None = None,
    timeout: int = 60,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [python_exe, str(script), *args],
        input=json.dumps(stdin_doc, ensure_ascii=False) if stdin_doc is not None else None,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )


def _run_bimmux(
    bimmux_bin: Path,
    args: list[str],
    stdin_doc: dict[str, Any] | None = None,
    timeout: int = 60,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(bimmux_bin), *args],
        input=json.dumps(stdin_doc, ensure_ascii=False) if stdin_doc is not None else None,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )


def _audit_scene(
    bimmux_bin: Path,
    doc: dict[str, Any],
    prev_doc: dict[str, Any] | None = None,
    profile: str = "standard",
    tmp_path: Path | None = None,
) -> dict[str, Any]:
    args = ["audit", "-", "--profile", profile, "--report-only"]
    if prev_doc is not None:
        assert tmp_path is not None
        prev_file = tmp_path / "_prev_audit.ir.json"
        prev_file.write_text(json.dumps(prev_doc, ensure_ascii=False), encoding="utf-8")
        args.extend(["--prev", str(prev_file)])
    proc = _run_bimmux(bimmux_bin, args, stdin_doc=doc)
    assert proc.returncode == 0, f"bimmux audit failed ({proc.returncode}): {proc.stderr}"
    return json.loads(proc.stdout)


# ---------------------------------------------------------------------------
# 1. Native Rust `bimmux audit`
# ---------------------------------------------------------------------------


def test_audit_clean_box_passes(
    clean_box_ir: dict[str, Any],
    repo_root: Path,
    bimmux_bin: Path,
) -> None:
    report = _audit_scene(bimmux_bin, clean_box_ir)
    assert report["ok"] is True
    assert report["summary"]["fail"] == 0
    assert report["summary"]["warn"] == 0
    assert report["defects"] == []
    assert report["summary"]["total_wall_length_m"] == 40.0
    assert report["summary"]["total_floor_area_m2"] == 87.0

    # Repository example simple-box.ir.json must also pass cleanly with zero defects.
    example_doc = json.loads((repo_root / "schema" / "examples" / "simple-box.ir.json").read_text(encoding="utf-8"))
    example_rep = _audit_scene(bimmux_bin, example_doc)
    assert example_rep["ok"] is True
    assert example_rep["summary"]["fail"] == 0
    assert example_rep["summary"]["warn"] == 0


def test_audit_detects_floating_wall_and_column(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    for el in clean_box_ir["elements"]:
        if el["sync_key"] == "wall/south":
            el["curve"]["start"][2] = 500
            el["curve"]["end"][2] = 500
        elif el["sync_key"] == "col/C1":
            el["base_point"][2] = 300

    report = _audit_scene(bimmux_bin, clean_box_ir)
    assert report["ok"] is False
    floating = [d for d in report["defects"] if d["code"] == "FLOATING_ELEMENT"]
    by_key = {d["sync_key"]: d for d in floating}
    assert "wall/south" in by_key
    assert "col/C1" in by_key
    assert by_key["wall/south"]["status"] == "fail"
    assert by_key["wall/south"]["metrics"]["z_delta_mm"] == 500.0
    assert by_key["col/C1"]["metrics"]["z_delta_mm"] == 300.0


def test_audit_detects_wall_corner_gap(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    for el in clean_box_ir["elements"]:
        if el["sync_key"] == "wall/east":
            el["curve"]["start"] = [12000, 120, 0]

    report = _audit_scene(bimmux_bin, clean_box_ir)
    gaps = [d for d in report["defects"] if d["code"] == "WALL_CORNER_GAP"]
    assert len(gaps) >= 1
    assert gaps[0]["status"] == "warn"
    assert gaps[0]["metrics"]["gap_mm"] == 120.0


def test_audit_detects_z_gap_to_slab_and_protrusion(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    for el in clean_box_ir["elements"]:
        if el["sync_key"] == "wall/south":
            el.pop("top_level", None)
            el["height"] = 3050  # 300mm gap below L02 slab underside at 3350mm (3600 top, 250 thick)
        elif el["sync_key"] == "wall/north":
            el.pop("top_level", None)
            el["height"] = 4000  # perimeter wall above the topmost slab is a parapet, not a clash
    clean_box_ir["elements"].append(
        {
            "sync_key": "wall/interior",
            "kind": "wall",
            "name": "Wall Interior",
            "level": "L01",
            "type_name": "Generic - 200mm",
            "height": 4000,  # 400mm protrusion through the L02 slab
            "curve": {"type": "line", "start": [1500, 1500, 0], "end": [4000, 1500, 0]},
        }
    )

    report = _audit_scene(bimmux_bin, clean_box_ir)
    z_gaps = [d for d in report["defects"] if d["code"] == "Z_GAP_TO_SLAB"]
    clashes = [d for d in report["defects"] if d["code"] == "CLASH_3D"]

    assert len(z_gaps) == 1
    assert z_gaps[0]["sync_key"] == "wall/south"
    assert z_gaps[0]["status"] == "warn"
    assert z_gaps[0]["metrics"]["z_gap_mm"] == 300.0

    assert len(clashes) == 1
    assert clashes[0]["sync_key"] == "wall/interior"
    assert clashes[0]["metrics"]["protrusion_mm"] == 400.0


def test_audit_detects_duplicate_overlapping_wall(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    clean_box_ir["elements"].append(
        {
            "sync_key": "wall/south_dup",
            "kind": "wall",
            "level": "L01",
            "top_level": "L02",
            "curve": {"type": "line", "start": [12000, 50, 0], "end": [0, 50, 0]},
        }
    )

    report = _audit_scene(bimmux_bin, clean_box_ir)
    assert report["ok"] is False
    dups = [d for d in report["defects"] if d["code"] == "DUPLICATE_OVERLAP"]
    assert len(dups) == 1
    assert dups[0]["sync_key"] == "wall/south_dup"
    assert dups[0]["status"] == "fail"
    assert dups[0]["metrics"]["offset_mm"] == 50.0


def test_audit_detects_invalid_and_outside_slab_openings(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    slab = next(el for el in clean_box_ir["elements"] if el["sync_key"] == "slab/L02")
    # Opening #0: lies completely outside parent slab (0..12000 x 0..8000)
    outside_opening = [
        {"type": "line", "start": [15000, 1000, 3600], "end": [17000, 1000, 3600]},
        {"type": "line", "start": [17000, 1000, 3600], "end": [17000, 3000, 3600]},
        {"type": "line", "start": [17000, 3000, 3600], "end": [15000, 3000, 3600]},
        {"type": "line", "start": [15000, 3000, 3600], "end": [15000, 1000, 3600]},
    ]
    # Opening #1: self-intersecting bowtie loop
    bowtie_opening = [
        {"type": "line", "start": [2000, 2000, 3600], "end": [4000, 4000, 3600]},
        {"type": "line", "start": [4000, 4000, 3600], "end": [4000, 2000, 3600]},
        {"type": "line", "start": [4000, 2000, 3600], "end": [2000, 4000, 3600]},
        {"type": "line", "start": [2000, 4000, 3600], "end": [2000, 2000, 3600]},
    ]
    slab["openings"] = [outside_opening, bowtie_opening]

    report = _audit_scene(bimmux_bin, clean_box_ir)
    assert report["ok"] is False
    slab_defects = [d for d in report["defects"] if d["code"] == "SLAB_GEOMETRY"]
    assert len(slab_defects) == 2
    assert any("outside parent slab" in d["message"] for d in slab_defects)
    assert any("invalid or unclosed" in d["message"] for d in slab_defects)


def test_audit_detects_unsupported_beam(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    clean_box_ir["elements"].append(
        {
            "sync_key": "beam/floating_B2",
            "kind": "beam",
            "level": "L02",
            "curve": {"type": "line", "start": [2000, 2000, 3600], "end": [5000, 2000, 3600]},
        }
    )

    report = _audit_scene(bimmux_bin, clean_box_ir)
    assert report["ok"] is False
    beam_fails = [d for d in report["defects"] if d["sync_key"] == "beam/floating_B2" and d["code"] == "FLOATING_ELEMENT"]
    assert len(beam_fails) == 1
    assert beam_fails[0]["status"] == "fail"


def test_audit_prev_geometric_diff(clean_box_ir: dict[str, Any], bimmux_bin: Path, tmp_path: Path) -> None:
    prev_doc = copy.deepcopy(clean_box_ir)
    cur_doc = copy.deepcopy(clean_box_ir)

    # Remove beam/B1, add col/C2, and shift col/C1 by +1000mm in X.
    cur_doc["elements"] = [el for el in cur_doc["elements"] if el["sync_key"] != "beam/B1"]
    for el in cur_doc["elements"]:
        if el["sync_key"] == "col/C1":
            el["base_point"][0] += 1000
    cur_doc["elements"].append(
        {
            "sync_key": "col/C2",
            "kind": "column",
            "level": "L01",
            "top_level": "L02",
            "base_point": [3000, 4000, 0],
        }
    )

    report = _audit_scene(bimmux_bin, cur_doc, prev_doc=prev_doc, tmp_path=tmp_path)
    assert report["diff"] is not None
    assert report["diff"]["added"] == ["col/C2"]
    assert report["diff"]["removed"] == ["beam/B1"]
    moved = {m["sync_key"]: m["centroid_shift_mm"] for m in report["diff"]["moved"]}
    assert moved["col/C1"] == [1000.0, 0.0, 0.0]


def test_audit_cli_fail_on_exit_codes(
    clean_box_ir: dict[str, Any],
    bimmux_bin: Path,
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    clean_file = tmp_path / "clean.ir.json"
    clean_file.write_text(json.dumps(clean_box_ir), encoding="utf-8")
    clean_rep = tmp_path / "clean_report.json"

    proc_ok = _run_bimmux(bimmux_bin, ["audit", str(clean_file), "--report", str(clean_rep), "--fail-on", "fail"])
    assert proc_ok.returncode == 0, proc_ok.stderr
    assert json.loads(clean_rep.read_text(encoding="utf-8"))["ok"] is True
    out_clean = json.loads(proc_ok.stdout)
    validate_ir(out_clean)

    # Introduce a floating wall -> --fail-on fail must return exit code 2.
    bad_doc = copy.deepcopy(clean_box_ir)
    for el in bad_doc["elements"]:
        if el["sync_key"] == "wall/south":
            el["curve"]["start"][2] = 600
            el["curve"]["end"][2] = 600
    bad_file = tmp_path / "bad.ir.json"
    bad_file.write_text(json.dumps(bad_doc), encoding="utf-8")
    bad_rep = tmp_path / "bad_report.json"

    proc_fail = _run_bimmux(bimmux_bin, ["audit", str(bad_file), "--report", str(bad_rep), "--fail-on", "fail"])
    assert proc_fail.returncode == 2
    rep_json = json.loads(bad_rep.read_text(encoding="utf-8"))
    assert rep_json["ok"] is False
    assert rep_json["summary"]["fail"] >= 1
    out_bad = json.loads(proc_fail.stdout)
    assert any(d.get("code") == "AUDIT_3D_SUMMARY" for d in out_bad.get("diagnostics", []))


# ---------------------------------------------------------------------------
# 2. Optional regional plugin `extras/agr/bimmux_agr.py` (buildingSMART IDS 1.0)
# ---------------------------------------------------------------------------


_SYNTHETIC_WALL_IDS = """\
<?xml version="1.0" encoding="UTF-8"?>
<ids xmlns="http://standards.buildingsmart.org/IDS"
     xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <info>
    <title>Synthetic Wall Spec</title>
    <version>1.0</version>
    <date>2026-12-01</date>
  </info>
  <specifications>
    <specification name="Walls required properties" ifcVersion="IFC4">
      <applicability minOccurs="1" maxOccurs="unbounded">
        <entity>
          <name><simpleValue>IFCWALL</simpleValue></name>
        </entity>
      </applicability>
      <requirements>
        <property dataType="IFCTEXT" cardinality="required">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_MSSK_Element_Code</simpleValue></baseName>
          <value>
            <xs:restriction base="xs:string">
              <xs:enumeration value="ЭЛ 03 01 09"/>
              <xs:enumeration value="ЭЛ 03 01 06"/>
            </xs:restriction>
          </value>
        </property>
        <property dataType="IFCTEXT" cardinality="required">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Name</simpleValue></baseName>
        </property>
        <property dataType="IFCREAL" cardinality="required">
          <propertySet><simpleValue>RusSet_Location</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Stage</simpleValue></baseName>
          <value>
            <xs:restriction base="xs:double">
              <xs:minInclusive value="1"/>
              <xs:maxInclusive value="10"/>
            </xs:restriction>
          </value>
        </property>
        <property dataType="IFCBOOLEAN" cardinality="optional">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_IsExternal</simpleValue></baseName>
        </property>
        <property dataType="IFCTEXT" cardinality="prohibited">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Deprecated</simpleValue></baseName>
        </property>
      </requirements>
    </specification>
  </specifications>
</ids>
"""


def test_agr_requires_ids_flag(clean_box_ir: dict[str, Any], repo_root: Path) -> None:
    script = repo_root / "extras" / "agr" / "bimmux_agr.py"
    proc = _run_script(sys.executable, script, ["-"], stdin_doc=clean_box_ir)
    assert proc.returncode == 2
    assert "--ids" in proc.stderr


def test_agr_ids_pass_fail_report_and_set(
    repo_root: Path,
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    script = repo_root / "extras" / "agr" / "bimmux_agr.py"
    ids_path = tmp_path / "walls.ids"
    ids_path.write_text(_SYNTHETIC_WALL_IDS, encoding="utf-8")

    base_doc: dict[str, Any] = {
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0},
            {
                "sync_key": "wall/good",
                "kind": "wall",
                "name": "Wall Good",
                "level": "L01",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [4000, 0, 0]},
                "parameters": {
                    "RUS_MSSK_Element_Code": "ЭЛ 03 01 09",
                    "RUS_Name": "Wall 200",
                    "RUS_Stage": 1,
                    "RUS_IsExternal": True,
                },
            },
            {
                "sync_key": "wall/bad",
                "kind": "wall",
                "name": "Wall Bad",
                "level": "L01",
                "curve": {"type": "line", "start": [4000, 0, 0], "end": [8000, 0, 0]},
                "parameters": {
                    "RUS_MSSK_Element_Code": "BAD",
                    "RUS_Stage": "not-a-number",
                    "RUS_Deprecated": "forbidden",
                },
            },
        ],
    }

    rep_path = tmp_path / "agr_report.json"
    proc_fail = _run_script(
        sys.executable,
        script,
        ["-", "--ids", str(ids_path), "--report", str(rep_path), "--fail-on", "fail"],
        stdin_doc=base_doc,
    )
    assert proc_fail.returncode == 2
    assert "walls.ids" in proc_fail.stderr
    assert "Synthetic Wall Spec" in proc_fail.stderr
    assert "version=1.0" in proc_fail.stderr
    assert "date=2026-12-01" in proc_fail.stderr

    out_doc = json.loads(proc_fail.stdout)
    validate_ir(out_doc)

    by_key = {el["sync_key"]: el for el in out_doc["elements"]}
    assert not [a for a in by_key["wall/good"].get("annotations", []) if a.get("filter") == "bimmux-agr"]
    bad_ann = next(a for a in by_key["wall/bad"]["annotations"] if a["filter"] == "bimmux-agr")
    assert bad_ann["status"] == "fail"
    assert "RUS_MSSK_Element_Code" in bad_ann["metrics"]["issues"]
    assert "RUS_Name" in bad_ann["metrics"]["issues"]
    assert "RUS_Stage" in bad_ann["metrics"]["issues"]
    assert "RUS_Deprecated" in bad_ann["metrics"]["issues"]

    diag = next(d for d in out_doc["diagnostics"] if d.get("code") == "AGR_IDS_SUMMARY")
    assert diag["level"] == "error"
    assert diag["metrics"]["elements_passed"] == 1
    assert diag["metrics"]["elements_failed"] == 1

    rep = json.loads(rep_path.read_text(encoding="utf-8"))
    assert rep["ok"] is False
    sp = rep["ids_files"][0]["specifications"][0]
    assert (sp["applicable"], sp["passed"], sp["failed"], sp["not_checked"]) == (2, 1, 1, 0)

    # Test --set fills only empty values with typed scalars (number/boolean/text) and passes
    pass_doc: dict[str, Any] = {
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0},
            {
                "sync_key": "wall/filled",
                "kind": "wall",
                "name": "Wall Filled",
                "level": "L01",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [4000, 0, 0]},
                "parameters": {
                    "RUS_MSSK_Element_Code": "ЭЛ 03 01 06",
                    "RUS_Name": "Existing Name",
                    "RUS_Stage": "",
                },
            },
        ],
    }
    proc_ok = _run_script(
        sys.executable,
        script,
        [
            "-",
            "--ids",
            str(ids_path),
            "--set",
            "RUS_Stage=2",
            "--set",
            "RUS_IsExternal=false",
            "--set",
            "RUS_Name=ShouldNotOverwrite",
            "--fail-on",
            "warn",
        ],
        stdin_doc=pass_doc,
    )
    assert proc_ok.returncode == 0, proc_ok.stderr
    ok_doc = json.loads(proc_ok.stdout)
    validate_ir(ok_doc)
    w = next(el for el in ok_doc["elements"] if el["sync_key"] == "wall/filled")
    assert w["parameters"]["RUS_Stage"] == 2
    assert w["parameters"]["RUS_IsExternal"] is False
    assert w["parameters"]["RUS_Name"] == "Existing Name"


def test_agr_pset_matching_exact_entity_and_project_info(repo_root: Path, tmp_path: Path) -> None:
    script = repo_root / "extras" / "agr" / "bimmux_agr.py"
    ids_xml = """\
<?xml version="1.0" encoding="UTF-8"?>
<ids xmlns="http://standards.buildingsmart.org/IDS">
  <info><title>Set &amp; Project Info</title></info>
  <specifications>
    <specification name="Site params" ifcVersion="IFC4">
      <applicability minOccurs="1" maxOccurs="unbounded">
        <entity><name><simpleValue>IFCSITE</simpleValue></name></entity>
      </applicability>
      <requirements>
        <property dataType="IFCTEXT" cardinality="required">
          <propertySet><simpleValue>RusSet_Project</simpleValue></propertySet>
          <baseName><simpleValue>RUS_LifeCyclePhase</simpleValue></baseName>
          <value><simpleValue>АГР</simpleValue></value>
        </property>
      </requirements>
    </specification>
    <specification name="WallStandardCase exact only" ifcVersion="IFC4">
      <applicability minOccurs="0" maxOccurs="unbounded">
        <entity><name><simpleValue>IFCWALLSTANDARDCASE</simpleValue></name></entity>
      </applicability>
      <requirements>
        <property dataType="IFCTEXT" cardinality="required">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Name</simpleValue></baseName>
        </property>
      </requirements>
    </specification>
    <specification name="Wall pset prefix" ifcVersion="IFC4">
      <applicability minOccurs="0" maxOccurs="unbounded">
        <entity><name><simpleValue>IFCWALL</simpleValue></name></entity>
      </applicability>
      <requirements>
        <property dataType="IFCTEXT" cardinality="required">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Name</simpleValue></baseName>
        </property>
      </requirements>
    </specification>
  </specifications>
</ids>
"""
    ids_path = tmp_path / "pset_proj.ids"
    ids_path.write_text(ids_xml, encoding="utf-8")

    # 1) Without project_info -> IFCSITE is not_checked (never fails); prefixed wrong set fails; exact IFCWALLSTANDARDCASE does not match IfcWall
    doc_no_pi: dict[str, Any] = {
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/wrong_set",
                "kind": "wall",
                "level": "L01",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [1000, 0, 0]},
                "parameters": {"WrongSet.RUS_Name": "X"},
            },
            {
                "sync_key": "wall/ext_pset",
                "kind": "direct_shape",
                "extensions": {
                    "ifc": {
                        "class": "IfcWall",
                        "psets": {"RusSet_Common.RUS_Name": "Imported Wall"},
                    }
                },
            },
            {
                "sync_key": "wall/std_case",
                "kind": "direct_shape",
                "ifc_class": "IfcWallStandardCase",
                "parameters": {"RUS_Name": "StandardCase Wall"},
            },
        ],
    }
    rep1_path = tmp_path / "rep1.json"
    p1 = _run_script(
        sys.executable,
        script,
        ["-", "--ids", str(ids_path), "--report", str(rep1_path), "--fail-on", "fail"],
        stdin_doc=doc_no_pi,
    )
    assert p1.returncode == 2
    r1 = json.loads(rep1_path.read_text(encoding="utf-8"))
    by_spec = {s["name"]: s for s in r1["ids_files"][0]["specifications"]}
    assert by_spec["Site params"]["status"] == "not_checked"
    assert by_spec["WallStandardCase exact only"]["applicable"] == 1
    assert by_spec["WallStandardCase exact only"]["passed"] == 1
    assert by_spec["Wall pset prefix"]["applicable"] == 2
    assert by_spec["Wall pset prefix"]["passed"] == 1
    assert by_spec["Wall pset prefix"]["failed"] == 1
    assert "WrongSet" in by_spec["Wall pset prefix"]["failures"][0]["reasons"][0]

    # 2) With project_info.parameters -> IFCSITE is checked and passes (IFCWALLSTANDARDCASE remains not_checked when absent)
    doc_with_pi = {
        "schema_version": "0.1",
        "units": "mm",
        "project_info": {"parameters": {"RUS_LifeCyclePhase": "АГР"}},
        "elements": [],
    }
    rep2_path = tmp_path / "rep2.json"
    p2 = _run_script(
        sys.executable,
        script,
        ["-", "--ids", str(ids_path), "--report", str(rep2_path), "--fail-on", "fail"],
        stdin_doc=doc_with_pi,
    )
    assert p2.returncode == 0, p2.stderr
    r2 = json.loads(rep2_path.read_text(encoding="utf-8"))
    by_spec2 = {s["name"]: s for s in r2["ids_files"][0]["specifications"]}
    assert by_spec2["Site params"]["status"] == "pass"
    assert by_spec2["Site params"]["applicable"] == 1
    assert by_spec2["WallStandardCase exact only"]["status"] == "not_checked"


def test_agr_values_with_units_are_compared_in_si(repo_root: Path, tmp_path: Path) -> None:
    script = repo_root / "extras" / "agr" / "bimmux_agr.py"

    def run(value: Any, data_type: str, constraint: str, name: str, units: str = "mm") -> tuple[int, dict[str, Any]]:
        ids_path = tmp_path / "units.ids"
        ids_path.write_text(
            f"""<?xml version="1.0" encoding="UTF-8"?>
<ids xmlns="http://standards.buildingsmart.org/IDS" xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <info><title>Units</title></info>
  <specifications>
    <specification name="Wall value" ifcVersion="IFC4">
      <applicability minOccurs="0" maxOccurs="unbounded">
        <entity><name><simpleValue>IFCWALL</simpleValue></name></entity>
      </applicability>
      <requirements>
        <property dataType="{data_type}" cardinality="required">
          <propertySet><simpleValue>Set_A</simpleValue></propertySet>
          <baseName><simpleValue>Param_A</simpleValue></baseName>{constraint}
        </property>
      </requirements>
    </specification>
  </specifications>
</ids>
""",
            encoding="utf-8",
        )
        report = tmp_path / "units.json"
        doc = {
            "schema_version": "0.3",
            "units": units,
            "elements": [{"sync_key": "w/1", "kind": "wall", "parameters": {"Param_A": value}}],
        }
        proc = _run_script(
            sys.executable,
            script,
            ["-", "--ids", str(ids_path), "--report", str(report), "--fail-on", "fail"],
            stdin_doc=doc,
        )
        spec = json.loads(report.read_text(encoding="utf-8"))["ids_files"][0]["specifications"][0]
        assert spec["name"] == "Wall value", name
        return proc.returncode, spec

    def bound(low: float, high: float) -> str:
        return (
            '<value><xs:restriction base="xs:double">'
            f'<xs:minInclusive value="{low}"/><xs:maxInclusive value="{high}"/></xs:restriction></value>'
        )

    fifty_mm = {"value": 50, "unit": "mm"}
    cases: list[tuple[str, Any, str, str, str, str]] = [
        # name, IR value, dataType, constraint in SI, document units, expected status
        ("length without a constraint", fifty_mm, "IFCLENGTHMEASURE", "", "mm", "pass"),
        ("length in metres", fifty_mm, "IFCLENGTHMEASURE", bound(0.04, 0.06), "mm", "pass"),
        ("length out of range", fifty_mm, "IFCLENGTHMEASURE", bound(1, 100), "mm", "fail"),
        ("exact length", fifty_mm, "IFCPOSITIVELENGTHMEASURE", "<value><simpleValue>0.05</simpleValue></value>", "mm", "pass"),
        ("bare length in mm", 50, "IFCLENGTHMEASURE", bound(0.04, 0.06), "mm", "pass"),
        ("bare length in m", 0.05, "IFCLENGTHMEASURE", bound(0.04, 0.06), "m", "pass"),
        ("area", {"value": 12.5, "unit": "m2"}, "IFCAREAMEASURE", bound(12, 13), "mm", "pass"),
        ("volume", {"value": 2e9, "unit": "mm\u00b3"}, "IFCVOLUMEMEASURE", bound(1.9, 2.1), "mm", "pass"),
        ("angle in radians", {"value": 180, "unit": "deg"}, "IFCPLANEANGLEMEASURE", bound(3.1, 3.2), "mm", "pass"),
        ("unit of another quantity", fifty_mm, "IFCAREAMEASURE", "", "mm", "fail"),
        ("real without a constraint", fifty_mm, "IFCREAL", "", "mm", "pass"),
        ("real has no unit to compare in", fifty_mm, "IFCREAL", bound(1, 100), "mm", "not_checked"),
        ("unknown unit", {"value": 5, "unit": "furlong"}, "IFCLENGTHMEASURE", bound(1, 100), "mm", "not_checked"),
        ("text expected", fifty_mm, "IFCTEXT", "", "mm", "fail"),
    ]
    for name, value, data_type, constraint, units, expected in cases:
        code, spec = run(value, data_type, constraint, name, units)
        assert spec["status"] == expected, (name, spec)
        assert code == (2 if expected == "fail" else 0), name


def test_agr_xsd_patterns_attributes_bounds_and_not_checked(repo_root: Path, tmp_path: Path) -> None:
    script = repo_root / "extras" / "agr" / "bimmux_agr.py"
    ids_xml = """\
<?xml version="1.0" encoding="UTF-8"?>
<ids xmlns="http://standards.buildingsmart.org/IDS"
     xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <info><title>Patterns &amp; Unchecked</title></info>
  <specifications>
    <specification name="Attr and XSD pattern" ifcVersion="IFC4">
      <applicability minOccurs="1" maxOccurs="2">
        <entity>
          <name><simpleValue>IFCDOOR</simpleValue></name>
          <predefinedType><simpleValue>DOOR</simpleValue></predefinedType>
        </entity>
      </applicability>
      <requirements>
        <attribute cardinality="required">
          <name><simpleValue>Name</simpleValue></name>
          <value>
            <xs:restriction base="xs:string">
              <xs:pattern value="Дверь-\\d{2}"/>
              <xs:minLength value="7"/>
              <xs:maxLength value="10"/>
            </xs:restriction>
          </value>
        </attribute>
        <attribute cardinality="required">
          <name><simpleValue>Tag</simpleValue></name>
          <value>
            <xs:restriction base="xs:string">
              <xs:pattern value="\\w+"/>
              <xs:length value="4"/>
            </xs:restriction>
          </value>
        </attribute>
        <property dataType="IFCREAL" cardinality="required">
          <propertySet><simpleValue>RusSet_Quantities</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Width</simpleValue></baseName>
          <value>
            <xs:restriction base="xs:double">
              <xs:minExclusive value="500"/>
              <xs:maxExclusive value="2000"/>
            </xs:restriction>
          </value>
        </property>
      </requirements>
    </specification>
    <specification name="Curtain plates not checked in IR" ifcVersion="IFC4">
      <applicability minOccurs="0" maxOccurs="unbounded">
        <entity><name><simpleValue>IFCPLATE</simpleValue></name></entity>
      </applicability>
      <requirements>
        <property dataType="IFCTEXT" cardinality="required">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Name</simpleValue></baseName>
        </property>
      </requirements>
    </specification>
    <specification name="PartOf and classification not checked" ifcVersion="IFC4">
      <applicability minOccurs="0" maxOccurs="unbounded">
        <entity><name><simpleValue>IFCWALL</simpleValue></name></entity>
      </applicability>
      <requirements>
        <partOf relation="IFCRELCONTAINEDINSPATIALSTRUCTURE" cardinality="required">
          <entity><name><simpleValue>IFCBUILDINGSTOREY</simpleValue></name></entity>
        </partOf>
        <classification cardinality="required">
          <value><simpleValue>21-01</simpleValue></value>
        </classification>
        <material cardinality="required">
          <value><simpleValue>Concrete</simpleValue></value>
        </material>
      </requirements>
    </specification>
    <specification name="Prohibited beams" ifcVersion="IFC4">
      <applicability minOccurs="0" maxOccurs="0">
        <entity><name><simpleValue>IFCBEAM</simpleValue></name></entity>
      </applicability>
      <requirements/>
    </specification>
  </specifications>
</ids>
"""
    ids_path = tmp_path / "facets.ids"
    ids_path.write_text(ids_xml, encoding="utf-8")

    doc: dict[str, Any] = {
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [{"key": "fam/door", "name": "Door", "category": "OST_Doors"}],
        "elements": [
            {
                "sync_key": "door/ok",
                "kind": "family_instance",
                "family_ref": "fam/door",
                "name": "Дверь-01",
                "extensions": {"ifc": {"predefined_type": "DOOR", "tag": "Д001"}},
                "parameters": {"RUS_Width": 900.0},
            },
            {
                "sync_key": "door/bad_anchor",
                "kind": "family_instance",
                "family_ref": "fam/door",
                "name": "Дверь-019",  # must fail whole-string XSD pattern Дверь-\d{2}
                "extensions": {"ifc": {"predefined_type": "DOOR", "tag": "Д002"}},
                "parameters": {"RUS_Width": 2000.0},  # must fail maxExclusive 2000
            },
            {
                "sync_key": "wall/curtain_1",
                "kind": "wall",
                "curtain": {"columns": [1000], "rows": [2500]},
                "curve": {"type": "line", "start": [0, 0, 0], "end": [3000, 0, 0]},
            },
            {
                "sync_key": "wall/plain_no_mat",
                "kind": "wall",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [2000, 0, 0]},
            },
            {
                "sync_key": "beam/prohibited",
                "kind": "beam",
                "curve": {"type": "line", "start": [0, 0, 3000], "end": [4000, 0, 3000]},
            },
        ],
    }

    rep_path = tmp_path / "facets_rep.json"
    proc = _run_script(
        sys.executable,
        script,
        ["-", "--ids", str(ids_path), "--report", str(rep_path), "--fail-on", "fail"],
        stdin_doc=doc,
    )
    assert proc.returncode == 2
    rep = json.loads(rep_path.read_text(encoding="utf-8"))
    specs = {s["name"]: s for s in rep["ids_files"][0]["specifications"]}

    assert specs["Attr and XSD pattern"]["applicable"] == 2
    assert specs["Attr and XSD pattern"]["passed"] == 1
    assert specs["Attr and XSD pattern"]["failed"] == 1
    assert specs["Curtain plates not checked in IR"]["status"] == "not_checked"
    assert "curtain wall" in specs["Curtain plates not checked in IR"]["not_checked_reason"].lower()
    assert specs["PartOf and classification not checked"]["status"] == "not_checked"
    assert specs["PartOf and classification not checked"]["passed"] == 0
    assert specs["PartOf and classification not checked"]["not_checked"] == 1
    assert specs["Prohibited beams"]["status"] == "fail"
    assert specs["Prohibited beams"]["failed"] == 1


def test_agr_curtain_part_parameters_virtual_elements_and_set(repo_root: Path, tmp_path: Path) -> None:
    script = repo_root / "extras" / "agr" / "bimmux_agr.py"
    ids_xml = """\
<?xml version="1.0" encoding="UTF-8"?>
<ids xmlns="http://standards.buildingsmart.org/IDS"
     xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <info><title>Curtain Parts</title></info>
  <specifications>
    <specification name="Mullions RUS_Name and Stage" ifcVersion="IFC4">
      <applicability minOccurs="0" maxOccurs="unbounded">
        <entity><name><simpleValue>IFCMEMBER</simpleValue></name></entity>
      </applicability>
      <requirements>
        <property dataType="IFCTEXT" cardinality="required">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Name</simpleValue></baseName>
        </property>
        <property dataType="IFCINTEGER" cardinality="required">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Stage</simpleValue></baseName>
        </property>
      </requirements>
    </specification>
    <specification name="Panels RUS_Name and Stage" ifcVersion="IFC4">
      <applicability minOccurs="0" maxOccurs="unbounded">
        <entity><name><simpleValue>IFCPLATE</simpleValue></name></entity>
      </applicability>
      <requirements>
        <property dataType="IFCTEXT" cardinality="required">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Name</simpleValue></baseName>
        </property>
        <property dataType="IFCINTEGER" cardinality="required">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_Stage</simpleValue></baseName>
        </property>
      </requirements>
    </specification>
  </specifications>
</ids>
"""
    ids_path = tmp_path / "curtain_parts.ids"
    ids_path.write_text(ids_xml, encoding="utf-8")

    # 1. Mixed walls: cw/ok has part params (missing RUS_Stage until --set),
    #    cw/missing has system_types with mullions & panel but no part params (must fail),
    #    cw/unknown has no system_types and no part params (stays not_checked),
    #    cw/all_doors has 1 cell filled by a door and no mullions in its wall type (0 parts, no fail/unchecked).
    doc: dict[str, Any] = {
        "schema_version": "0.3",
        "units": "mm",
        "system_types": [
            {
                "kind": "wall",
                "name": "SF_Full",
                "curtain": {
                    "mullions": {"left": "M50", "right": "M50", "bottom": "M50", "top": "M50"},
                    "panel": "Glass24",
                },
            },
            {
                "kind": "wall",
                "name": "SF_NoMullions",
                "curtain": {
                    "mullions": {},
                    "panel": "Glass24",
                },
            },
        ],
        "elements": [
            {
                "sync_key": "wall/cw_ok",
                "kind": "wall",
                "type_name": "SF_Full",
                "curtain": {
                    "columns": [1000, 1000],
                    "rows": [2500],
                    "mullion_parameters": {"RUS_Name": "Mullion"},
                    "panel_parameters": {"RUS_Name": "Glazing"},
                },
                "curve": {"type": "line", "start": [0, 0, 0], "end": [2000, 0, 0]},
            },
            {
                "sync_key": "wall/cw_missing",
                "kind": "wall",
                "type_name": "SF_Full",
                "curtain": {"columns": [1000], "rows": [2500]},
                "curve": {"type": "line", "start": [0, 2000, 0], "end": [1000, 2000, 0]},
            },
            {
                "sync_key": "wall/cw_unknown",
                "kind": "wall",
                "curtain": {"columns": [1000], "rows": [2500]},
                "curve": {"type": "line", "start": [0, 4000, 0], "end": [1000, 4000, 0]},
            },
            {
                "sync_key": "wall/cw_all_doors",
                "kind": "wall",
                "type_name": "SF_NoMullions",
                "curtain": {"columns": [1000], "rows": [2500]},
                "curve": {"type": "line", "start": [0, 6000, 0], "end": [1000, 6000, 0]},
            },
            {
                "sync_key": "door/fills_only_cell",
                "kind": "family_instance",
                "host_sync_key": "wall/cw_all_doors",
                "cell": {"column": 0, "row": 0},
                "location": [500, 6000, 0],
            },
        ],
    }

    rep_path = tmp_path / "curtain_rep.json"
    out_path = tmp_path / "curtain_out.ir.json"
    proc = _run_script(
        sys.executable,
        script,
        ["-", "--ids", str(ids_path), "--set", "RUS_Stage=2", "--report", str(rep_path), "-o", str(out_path), "--fail-on", "fail"],
        stdin_doc=doc,
    )
    assert proc.returncode == 2
    rep = json.loads(rep_path.read_text(encoding="utf-8"))
    specs = {s["name"]: s for s in rep["ids_files"][0]["specifications"]}

    # --set filled RUS_Stage on cw_ok's existing mullion_parameters & panel_parameters,
    # and did NOT invent those dicts on cw_missing or cw_unknown.
    out_doc = json.loads(out_path.read_text(encoding="utf-8"))
    out_by_key = {e["sync_key"]: e for e in out_doc["elements"]}
    assert out_by_key["wall/cw_ok"]["curtain"]["mullion_parameters"] == {"RUS_Name": "Mullion", "RUS_Stage": 2}
    assert out_by_key["wall/cw_ok"]["curtain"]["panel_parameters"] == {"RUS_Name": "Glazing", "RUS_Stage": 2}
    assert "mullion_parameters" not in out_by_key["wall/cw_missing"]["curtain"]
    assert "panel_parameters" not in out_by_key["wall/cw_unknown"]["curtain"]

    # cw_ok passed (with --set), cw_missing failed with ordinary missing message and #mullions/#panels ids,
    # cw_unknown stayed not_checked, cw_all_doors produced 0 virtual parts.
    m_spec = specs["Mullions RUS_Name and Stage"]
    assert m_spec["status"] == "fail"
    assert m_spec["applicable"] == 2
    assert m_spec["passed"] == 1
    assert m_spec["failed"] == 1
    assert m_spec["not_checked"] == 1
    assert m_spec["failures"][0]["sync_key"] == "wall/cw_missing#mullions"
    assert any("missing RusSet_Common.RUS_Name" in r for r in m_spec["failures"][0]["reasons"])

    p_spec = specs["Panels RUS_Name and Stage"]
    assert p_spec["status"] == "fail"
    assert p_spec["applicable"] == 2
    assert p_spec["passed"] == 1
    assert p_spec["failed"] == 1
    assert p_spec["not_checked"] == 1
    assert p_spec["failures"][0]["sync_key"] == "wall/cw_missing#panels/Glass24"
    assert any("missing RusSet_Common.RUS_Name" in r for r in p_spec["failures"][0]["reasons"])

    # 2. Mixed panel types on the same wall (Glass24 + Solid24):
    #    one virtual IfcPlate per occurring panel type (<sync_key>#panels/<type>),
    #    common panel_parameters overlaid by panel_parameters_by_type,
    #    and --set fills by-type maps ONLY when common panel_parameters does not already give the value.
    mixed_doc = {
        "schema_version": "0.3",
        "units": "mm",
        "system_types": [
            {
                "kind": "wall",
                "name": "SF_Mixed",
                "curtain": {
                    "mullions": {"left": "M50", "right": "M50", "bottom": "M50", "top": "M50"},
                    "panel": "Glass24",
                },
            }
        ],
        "elements": [
            {
                "sync_key": "wall/cw_mixed_partial",
                "kind": "wall",
                "type_name": "SF_Mixed",
                "curtain": {
                    "columns": [1000, 1000],
                    "rows": [2500],
                    "panels": [{"column": 1, "row": 0, "type": "Solid24"}],
                    "mullion_parameters": {"RUS_Name": "Mullion"},
                    "panel_parameters": {"RUS_Stage": 1},
                    "panel_parameters_by_type": {
                        "Glass24": {"RUS_Name": "Glazing"},
                    },
                },
                "curve": {"type": "line", "start": [0, 0, 0], "end": [2000, 0, 0]},
            },
            {
                "sync_key": "wall/cw_by_type_only",
                "kind": "wall",
                "type_name": "SF_Mixed",
                "curtain": {
                    "columns": [1000, 1000],
                    "rows": [2500],
                    "panels": [{"column": 1, "row": 0, "type": "Solid24"}],
                    "mullion_parameters": {"RUS_Name": "Mullion"},
                    "panel_parameters_by_type": {
                        "Glass24": {"RUS_Name": "Glazing"},
                        "Solid24": {"RUS_Name": "Spandrel"},
                    },
                },
                "curve": {"type": "line", "start": [0, 2000, 0], "end": [2000, 2000, 0]},
            },
        ],
    }
    mixed_rep = tmp_path / "curtain_mixed_rep.json"
    mixed_out = tmp_path / "curtain_mixed_out.ir.json"
    proc_mixed = _run_script(
        sys.executable,
        script,
        [
            "-",
            "--ids",
            str(ids_path),
            "--set",
            "RUS_Stage=3",
            "--report",
            str(mixed_rep),
            "-o",
            str(mixed_out),
            "--fail-on",
            "fail",
        ],
        stdin_doc=mixed_doc,
    )
    assert proc_mixed.returncode == 2
    mixed_data = json.loads(mixed_rep.read_text(encoding="utf-8"))
    mixed_specs = {s["name"]: s for s in mixed_data["ids_files"][0]["specifications"]}
    assert mixed_specs["Mullions RUS_Name and Stage"]["status"] == "pass"
    mp_spec = mixed_specs["Panels RUS_Name and Stage"]
    assert mp_spec["status"] == "fail"
    assert mp_spec["applicable"] == 4
    assert mp_spec["passed"] == 3
    assert mp_spec["failed"] == 1
    assert mp_spec["failures"][0]["sync_key"] == "wall/cw_mixed_partial#panels/Solid24"
    assert any("missing RusSet_Common.RUS_Name" in r for r in mp_spec["failures"][0]["reasons"])

    # Verify --set behavior: did NOT duplicate RUS_Stage into cw_mixed_partial's by-type entry
    # (already given by common panel_parameters), DID fill RUS_Stage into cw_by_type_only's by-type entries.
    mixed_out_by_key = {e["sync_key"]: e for e in json.loads(mixed_out.read_text(encoding="utf-8"))["elements"]}
    assert "RUS_Stage" not in mixed_out_by_key["wall/cw_mixed_partial"]["curtain"]["panel_parameters_by_type"]["Glass24"]
    assert mixed_out_by_key["wall/cw_mixed_partial"]["curtain"]["panel_parameters"]["RUS_Stage"] == 1
    assert mixed_out_by_key["wall/cw_by_type_only"]["curtain"]["panel_parameters_by_type"]["Glass24"]["RUS_Stage"] == 3
    assert mixed_out_by_key["wall/cw_by_type_only"]["curtain"]["panel_parameters_by_type"]["Solid24"]["RUS_Stage"] == 3

    # 3. When all curtain walls have valid part params (unknown types -> #panels fallback), both specs PASS cleanly.
    ok_doc = {
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/cw_pass",
                "kind": "wall",
                "curtain": {
                    "columns": [1000],
                    "rows": [2500],
                    "mullion_parameters": {"RUS_Name": "Mullion"},
                    "panel_parameters": {"RUS_Name": "Panel"},
                },
                "curve": {"type": "line", "start": [0, 0, 0], "end": [1000, 0, 0]},
            }
        ],
    }
    ok_rep = tmp_path / "curtain_ok_rep.json"
    proc_ok = _run_script(
        sys.executable,
        script,
        ["-", "--ids", str(ids_path), "--set", "RUS_Stage=1", "--report", str(ok_rep), "--fail-on", "warn"],
        stdin_doc=ok_doc,
    )
    assert proc_ok.returncode == 0
    ok_data = json.loads(ok_rep.read_text(encoding="utf-8"))
    for sp in ok_data["ids_files"][0]["specifications"]:
        assert sp["status"] == "pass"
        assert sp["applicable"] == 1
        assert sp["passed"] == 1
        assert sp["not_checked"] == 0


def test_agr_repeatable_ids_and_10k_performance(repo_root: Path, tmp_path: Path) -> None:
    import time

    script = repo_root / "extras" / "agr" / "bimmux_agr.py"
    ids1 = tmp_path / "a.ids"
    ids2 = tmp_path / "b.ids"
    ids1.write_text(_SYNTHETIC_WALL_IDS, encoding="utf-8")
    ids2.write_text(
        """\
<?xml version="1.0" encoding="UTF-8"?>
<ids xmlns="http://standards.buildingsmart.org/IDS"
     xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <info><title>Pattern Perf</title></info>
  <specifications>
    <specification name="Wall code pattern" ifcVersion="IFC4">
      <applicability minOccurs="0" maxOccurs="unbounded">
        <entity><name><simpleValue>IFCWALL</simpleValue></name></entity>
      </applicability>
      <requirements>
        <property dataType="IFCTEXT" cardinality="required">
          <propertySet><simpleValue>RusSet_Common</simpleValue></propertySet>
          <baseName><simpleValue>RUS_MSSK_Element_Code</simpleValue></baseName>
          <value>
            <xs:restriction base="xs:string">
              <xs:pattern value="ЭЛ \\d{2} \\d{2} \\d{2}"/>
            </xs:restriction>
          </value>
        </property>
      </requirements>
    </specification>
  </specifications>
</ids>
""",
        encoding="utf-8",
    )

    # Import directly to benchmark core engine on 10,000 elements without subprocess JSON overhead
    import importlib.util

    spec_mod = importlib.util.spec_from_file_location("bimmux_agr_perf", script)
    assert spec_mod and spec_mod.loader
    mod = importlib.util.module_from_spec(spec_mod)
    sys.modules["bimmux_agr_perf"] = mod
    spec_mod.loader.exec_module(mod)

    doc = {
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": f"wall/{i}",
                "kind": "wall",
                "parameters": {
                    "RUS_MSSK_Element_Code": "ЭЛ 03 01 09",
                    "RUS_Name": f"Wall {i}",
                    "RUS_Stage": 1,
                },
            }
            for i in range(10_000)
        ],
    }
    ids_docs = [mod.parse_ids_file(ids1), mod.parse_ids_file(ids2)]
    t0 = time.perf_counter()
    rep = mod.check_ids(doc, ids_docs)
    elapsed = time.perf_counter() - t0
    assert rep["ok"] is True
    assert rep["summary"]["ids_files"] == 2
    assert rep["summary"]["elements_passed"] == 20_000
    assert elapsed < 3.0, f"10k check took too long: {elapsed:.2f}s"


# ---------------------------------------------------------------------------
# 3. bimmux_insolation.py
# ---------------------------------------------------------------------------


def test_insolation_south_vs_north_and_obstacle_shadow(
    repo_root: Path,
    validate_ir: Callable[[dict[str, Any]], None],
    python_for_modules: Callable[..., str],
) -> None:
    py = python_for_modules(("numpy", "shapely", "trimesh"), optional=False)
    script = repo_root / "extras" / "insolation" / "bimmux_insolation.py"

    base_doc: dict[str, Any] = {
        "schema_version": "0.1",
        "units": "mm",
        "source": {"id": "unit:insolation"},
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0},
            {"sync_key": "level/L02", "kind": "level", "name": "L02", "elevation": 3600},
            {
                "sync_key": "wall/south",
                "kind": "wall",
                "level": "L01",
                "top_level": "L02",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [10000, 0, 0]},
            },
            {
                "sync_key": "wall/east",
                "kind": "wall",
                "level": "L01",
                "top_level": "L02",
                "curve": {"type": "line", "start": [10000, 0, 0], "end": [10000, 6000, 0]},
            },
            {
                "sync_key": "wall/north",
                "kind": "wall",
                "level": "L01",
                "top_level": "L02",
                "curve": {"type": "line", "start": [10000, 6000, 0], "end": [0, 6000, 0]},
            },
            {
                "sync_key": "wall/west",
                "kind": "wall",
                "level": "L01",
                "top_level": "L02",
                "curve": {"type": "line", "start": [0, 6000, 0], "end": [0, 0, 0]},
            },
        ],
    }

    # Unobstructed run: south wall gets ample sunlight; north wall gets 0h at equinox lat 55.75N.
    proc_open = _run_script(
        py,
        script,
        ["-", "--date", "03-22", "--lat", "55.7558", "--step-min", "15", "--eval-walls"],
        stdin_doc=base_doc,
    )
    assert proc_open.returncode == 0, proc_open.stderr
    open_out = json.loads(proc_open.stdout)
    validate_ir(open_out)
    assert len(open_out["elements"]) == len(base_doc["elements"])

    open_by_key = {el["sync_key"]: el for el in open_out["elements"]}
    south_open = next(a for a in open_by_key["wall/south"]["annotations"] if a["filter"] == "bimmux-insolation")
    north_open = next(a for a in open_by_key["wall/north"]["annotations"] if a["filter"] == "bimmux-insolation")
    assert south_open["status"] == "ok"
    assert south_open["metrics"]["continuous_hours"] >= 4.0
    assert len(south_open["visualization"]["rays_lit"]) > 0
    assert north_open["status"] == "fail"
    assert north_open["metrics"]["continuous_hours"] == 0.0

    # Global diagnostics[] contains 3D sun-path arc + hour markers.
    sun_diag = next(d for d in open_out["diagnostics"] if d.get("code") == "INSOLATION_SUMMARY")
    assert len(sun_diag["visualization"]["sun_arc_points"]) >= 10
    assert len(sun_diag["visualization"]["sun_hour_markers"]) >= 2

    # Blocked run: place tall southern obstacle wall/massing directly in front of south facade.
    blocked_doc = copy.deepcopy(base_doc)
    blocked_doc["elements"].append(
        {
            "sync_key": "context/south_tower",
            "kind": "direct_shape",
            "name": "South Obstacle Tower",
            "category": "OST_Mass",
            "mesh": box_mesh(origin=(-30000, -6000, 0), size=(70000, 4000, 40000)),
        }
    )
    proc_blk = _run_script(
        py,
        script,
        ["-", "--date", "03-22", "--lat", "55.7558", "--step-min", "15", "--eval-walls"],
        stdin_doc=blocked_doc,
    )
    assert proc_blk.returncode == 0, proc_blk.stderr
    blk_out = json.loads(proc_blk.stdout)
    assert len(blk_out["elements"]) == len(blocked_doc["elements"])

    blk_by_key = {el["sync_key"]: el for el in blk_out["elements"]}
    south_blk = next(a for a in blk_by_key["wall/south"]["annotations"] if a["filter"] == "bimmux-insolation")
    assert south_blk["metrics"]["continuous_hours"] < south_open["metrics"]["continuous_hours"]
    assert south_blk["status"] == "fail"
    assert len(south_blk["visualization"]["rays_blocked"]) > 0


# ---------------------------------------------------------------------------
# 4. bimmux_inspect.py
# ---------------------------------------------------------------------------


def test_inspect_renders_png_manifest_and_diff(
    clean_box_ir: dict[str, Any],
    repo_root: Path,
    tmp_path: Path,
    python_for_modules: Callable[..., str],
) -> None:
    py = python_for_modules(("numpy", "matplotlib"), optional=False)
    script = repo_root / "extras" / "inspect" / "bimmux_inspect.py"

    in_path = tmp_path / "scene.ir.json"
    in_path.write_text(json.dumps(clean_box_ir), encoding="utf-8")
    out_png = tmp_path / "inspect_6view.png"
    out_manifest = tmp_path / "inspect_6view.json"

    proc = _run_script(
        py,
        script,
        [str(in_path), "--out", str(out_png), "--manifest", str(out_manifest), "--dpi", "90", "--passthrough"],
    )
    assert proc.returncode == 0, proc.stderr
    assert out_png.is_file()
    png_bytes = out_png.read_bytes()
    assert len(png_bytes) > 1000
    assert png_bytes[:8] == b"\x89PNG\r\n\x1a\n"

    manifest = json.loads(out_manifest.read_text(encoding="utf-8"))
    # 7 non-datum elements (4 walls + 1 floor + 1 column + 1 beam; 2 levels skipped)
    assert len(manifest["elements"]) == 7
    assert [e["badge_id"] for e in manifest["elements"]] == list(range(1, 8))
    assert {e["sync_key"] for e in manifest["elements"]} == {
        "wall/south",
        "wall/east",
        "wall/north",
        "wall/west",
        "slab/L02",
        "col/C1",
        "beam/B1",
    }
    # Passthrough preserves input IR verbatim on stdout
    passthrough_doc = json.loads(proc.stdout)
    assert len(passthrough_doc["elements"]) == len(clean_box_ir["elements"])

    # --diff mode: delete beam/B1, move col/C1, add col/C2
    next_doc = copy.deepcopy(clean_box_ir)
    next_doc["elements"] = [el for el in next_doc["elements"] if el["sync_key"] != "beam/B1"]
    for el in next_doc["elements"]:
        if el["sync_key"] == "col/C1":
            el["base_point"][0] += 1200
    next_doc["elements"].append(
        {
            "sync_key": "col/C2",
            "kind": "column",
            "level": "L01",
            "top_level": "L02",
            "base_point": [3000, 4000, 0],
        }
    )
    next_path = tmp_path / "scene_v2.ir.json"
    next_path.write_text(json.dumps(next_doc), encoding="utf-8")
    diff_png = tmp_path / "diff_6view.png"
    diff_manifest = tmp_path / "diff_6view.json"

    proc_diff = _run_script(
        py,
        script,
        [str(next_path), "--diff", str(in_path), "--out", str(diff_png), "--manifest", str(diff_manifest), "--dpi", "90"],
    )
    assert proc_diff.returncode == 0, proc_diff.stderr
    assert diff_png.read_bytes()[:8] == b"\x89PNG\r\n\x1a\n"
    dman = json.loads(diff_manifest.read_text(encoding="utf-8"))
    assert dman["deleted"] == ["beam/B1"]
    states = {e["sync_key"]: e["diff_state"] for e in dman["elements"]}
    assert states["col/C2"] == "new"
    assert states["col/C1"] == "moved"
    assert states["wall/south"] == "unchanged"


# ---------------------------------------------------------------------------
# 5. bimmux_report.py
# ---------------------------------------------------------------------------


def test_report_renders_png_svg_html_and_passthrough(
    clean_box_ir: dict[str, Any],
    repo_root: Path,
    tmp_path: Path,
    python_for_modules: Callable[..., str],
) -> None:
    py = python_for_modules(("numpy", "matplotlib"), optional=False)
    script = repo_root / "extras" / "report" / "bimmux_report.py"

    # Enrich clean box with realistic structural + insolation annotations & diagnostics.
    doc = copy.deepcopy(clean_box_ir)
    for el in doc["elements"]:
        if el["sync_key"] == "beam/B1":
            el["annotations"] = [
                {
                    "filter": "bimmux-struct",
                    "domain": "structural",
                    "status": "ok",
                    "metrics": {
                        "section": "IPE300",
                        "max_deflection_mm": 8.4,
                        "deflection_L_ratio": 714,
                        "utilization": 0.42,
                        "max_moment_knm": 48.2,
                        "is_cantilever": False,
                    },
                    "color_rgb": [76, 183, 130],
                    "visualization": {
                        "original_points": [[0, 4000, 3600], [3000, 4000, 3600], [6000, 4000, 3600]],
                        "deformed_points": [[0, 4000, 3600], [3000, 4000, 3480], [6000, 4000, 3600]],
                    },
                }
            ]
        elif el["sync_key"] == "wall/south":
            el["annotations"] = [
                {
                    "filter": "bimmux-insolation",
                    "domain": "insolation",
                    "status": "ok",
                    "metrics": {
                        "continuous_hours": 6.5,
                        "required_hours": 2.0,
                        "total_sunlit_hours": 6.5,
                        "sun_window": "09:00-15:30",
                    },
                    "color_rgb": [76, 183, 130],
                    "visualization": {
                        "test_point": [6000, -350, 1500],
                        "normal": [0.0, -1.0, 0.0],
                        "rays_lit": [[6000, -4000, 3500]],
                        "rays_blocked": [],
                    },
                }
            ]

    doc["diagnostics"] = [
        {
            "filter": "bimmux-struct",
            "level": "info",
            "message": "FEA OK",
            "metrics": {"ok": 1, "warn": 0, "fail": 0, "equilibrium_error_pct": 0.0},
        },
        {
            "filter": "bimmux-insolation",
            "level": "info",
            "message": "SUN OK",
            "metrics": {"ok": 1, "fail": 0, "date": "03-22", "latitude_deg": 55.76},
        },
    ]

    png_path = tmp_path / "board.png"
    svg_path = tmp_path / "board.svg"
    html_path = tmp_path / "report.html"

    proc = _run_script(
        py,
        script,
        [
            "-",
            "--png",
            str(png_path),
            "--svg",
            str(svg_path),
            "--html",
            str(html_path),
            "--dpi",
            "90",
            "--passthrough",
        ],
        stdin_doc=doc,
    )
    assert proc.returncode == 0, proc.stderr

    png_bytes = png_path.read_bytes()
    assert len(png_bytes) > 1000
    assert png_bytes[:8] == b"\x89PNG\r\n\x1a\n"

    svg_text = svg_path.read_text(encoding="utf-8")
    assert "<svg" in svg_text and "</svg>" in svg_text

    html_text = html_path.read_text(encoding="utf-8")
    assert "<!DOCTYPE html>" in html_text
    assert "<svg" in html_text
    assert "STRUCT" in html_text and "INSOLATION" in html_text

    passed = json.loads(proc.stdout)
    assert len(passed["elements"]) == len(doc["elements"])


# ---------------------------------------------------------------------------
# 6. bimmux_struct.py (syntax unconditional + real OpenSeesPy FEA if installed)
# ---------------------------------------------------------------------------


def test_struct_source_syntax_and_exports(repo_root: Path) -> None:
    src = (repo_root / "extras" / "struct" / "bimmux_struct.py").read_text(encoding="utf-8")
    tree = ast.parse(src, filename="bimmux_struct.py")
    func_names = {node.name for node in tree.body if isinstance(node, ast.FunctionDef)}
    assert {"parse_section", "run_opensees_frame", "main"}.issubset(func_names)


def test_struct_opensees_cli_and_frame_fea(
    repo_root: Path,
    validate_ir: Callable[[dict[str, Any]], None],
    python_for_modules: Callable[..., str],
) -> None:
    py = python_for_modules(("numpy", "openseespy"), optional=True)
    script = repo_root / "extras" / "struct" / "bimmux_struct.py"

    help_proc = _run_script(py, script, ["--help"])
    assert help_proc.returncode == 0
    assert "--material" in help_proc.stdout

    portal_ir: dict[str, Any] = {
        "schema_version": "0.1",
        "units": "mm",
        "source": {"id": "unit:portal"},
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0},
            {"sync_key": "level/L02", "kind": "level", "name": "L02", "elevation": 4000},
            {
                "sync_key": "col/left",
                "kind": "column",
                "level": "L01",
                "top_level": "L02",
                "base_point": [0, 0, 0],
                "type_name": "HEB300",
            },
            {
                "sync_key": "col/right",
                "kind": "column",
                "level": "L01",
                "top_level": "L02",
                "base_point": [6000, 0, 0],
                "type_name": "HEB300",
            },
            {
                "sync_key": "beam/span",
                "kind": "beam",
                "level": "L02",
                "curve": {"type": "line", "start": [0, 0, 4000], "end": [6000, 0, 4000]},
                "type_name": "IPE400",
            },
        ],
    }

    proc = _run_script(py, script, ["-"], stdin_doc=portal_ir)
    assert proc.returncode == 0, proc.stderr
    out_doc = json.loads(proc.stdout)
    validate_ir(out_doc)

    diag = next(d for d in out_doc["diagnostics"] if d.get("code") == "STRUCT_PRECHECK_SUMMARY")
    assert diag["metrics"]["members_analyzed"] == 3
    assert diag["metrics"]["equilibrium_error_pct"] < 1.0

    beam = next(el for el in out_doc["elements"] if el["sync_key"] == "beam/span")
    ann = next(a for a in beam["annotations"] if a["filter"] == "bimmux-struct")
    assert ann["domain"] == "structural"
    assert ann["metrics"]["max_deflection_mm"] > 0.0


# ---------------------------------------------------------------------------
# 7. extras/_deps.py structured missing-dependency error envelope
# ---------------------------------------------------------------------------


def test_extras_missing_dependency_structured_json_envelope(repo_root: Path) -> None:
    extras_dir = str(repo_root / "extras")
    code = (
        f"import sys; sys.path.insert(0, {extras_dir!r}); "
        "import _deps; "
        "_deps.require_modules('bimmux-struct', 'struct/requirements.txt', [('_nonexistent_bimmux_pkg_xyz', 'openseespy')])"
    )
    proc = subprocess.run(
        [sys.executable, "-c", code],
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=15,
    )
    assert proc.returncode == 2
    payload = json.loads(proc.stderr)
    assert payload["ok"] is False
    assert payload["error"]["code"] == "MISSING_DEPENDENCY"
    assert payload["error"]["tool"] == "bimmux-struct"
    assert "openseespy" in payload["error"]["missing"]
    assert "requirements.txt" in payload["error"]["hint"]
