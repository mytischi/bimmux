import test from "node:test";
import assert from "node:assert/strict";
import {
  aggregateCurtainAudit,
  analyzeLossyScene,
  filterCurtainSubparts,
} from "../src/sceneHelpers.ts";
import type { CurtainSubpart, SceneDiagnostic, SceneElement } from "../src/types.ts";

test("analyzeLossyScene detects el.lossy, extensions.lossy, and grouped diagnostics", () => {
  const elements: SceneElement[] = [
    {
      sync_key: "wall/CW_Standard_1",
      kind: "wall",
      type_name: "CW_Standard",
      extensions: { bimcraft_id: "cw-01" },
    },
    {
      sync_key: "ds/Part_1",
      kind: "direct_shape",
      lossy: { code: "FREEFORM_APPROX", reason: "Freeform mesh tessellated" },
    },
    {
      sync_key: "fi/Panel_1",
      kind: "family_instance",
      family_name: "CurvedFrame",
      extensions: { lossy: true },
    },
    {
      sync_key: "wall/Clean_1",
      kind: "wall",
      lossy: false,
    },
  ];

  const diagnostics: SceneDiagnostic[] = [
    {
      filter: "bimmux-bimcraft",
      level: "warn",
      code: "BIMCRAFT_CURTAIN_SIMPLIFIED",
      message: "Curtain wall simplified",
      metrics: { bimcraft_id: "cw-01", notes: ["Mixed mullions collapsed"] },
    },
    {
      filter: "bimmux-bimcraft",
      level: "warn",
      code: "BIMCRAFT_FORM_CURVE_TESSELLATED",
      message: "Family CurvedFrame arc tessellated",
      metrics: { family: "CurvedFrame", form_id: "arch" },
    },
    {
      filter: "bimmux-bimcraft",
      level: "warn",
      code: "BIMCRAFT_LOSSY_SUMMARY",
      message: "4 elements simplified",
      metrics: { count: 4, by_reason: { EXTRA_SIMPLIFIED: 1 } },
    },
  ];

  const res = analyzeLossyScene(elements, diagnostics);
  assert.equal(res.count, 4);
  assert.deepEqual(res.elementKeys, ["ds/Part_1", "fi/Panel_1", "wall/CW_Standard_1"]);
  assert.equal(res.byElementKey.has("wall/Clean_1"), false);
  assert.ok(res.reasons.some((r) => r.code === "BIMCRAFT_CURTAIN_SIMPLIFIED" && r.count === 1));
  assert.ok(res.reasons.some((r) => r.code === "BIMCRAFT_FORM_CURVE_TESSELLATED" && r.count === 1));
  assert.ok(res.reasons.some((r) => r.code === "FREEFORM_APPROX" && r.count === 1));
});

test("aggregateCurtainAudit and filterCurtainSubparts count and filter mullions and panels", () => {
  const subparts: CurtainSubpart[] = [
    {
      subpart_id: "wall/CW_1::mullion:v:0:0",
      part_index: 0,
      parent_sync_key: "wall/CW_1",
      kind: "mullion",
      orientation: "vertical",
      side: "left",
      cell: { column: 0, row: 0 },
      type_name: "Mullion_Border",
      material: "Part_Metal",
      dimensions_mm: { width_mm: 60, depth_mm: 120, height_mm: 2400, length_mm: 2400 },
    },
    {
      subpart_id: "wall/CW_1::mullion:v:1:0",
      part_index: 1,
      parent_sync_key: "wall/CW_1",
      kind: "mullion",
      orientation: "vertical",
      side: "vertical",
      cell: { column: 1, row: 0 },
      type_name: "Mullion_Rect",
      material: "Part_Metal",
      dimensions_mm: { width_mm: 50, depth_mm: 100, height_mm: 2400, length_mm: 2400 },
    },
    {
      subpart_id: "wall/CW_1::panel:0:0",
      part_index: 2,
      parent_sync_key: "wall/CW_1",
      kind: "panel",
      cell: { column: 0, row: 0 },
      type_name: "Panel_Glass",
      material: "Glass_Clear",
      dimensions_mm: { width_mm: 940, height_mm: 2300, depth_mm: 24, thickness_mm: 24 },
    },
    {
      subpart_id: "wall/CW_1::panel:1:0",
      part_index: 3,
      parent_sync_key: "wall/CW_1",
      kind: "panel",
      cell: { column: 1, row: 0 },
      type_name: "Panel_Solid",
      material: "Part_Metal",
      dimensions_mm: { width_mm: 950, height_mm: 2300, depth_mm: 40, thickness_mm: 40 },
    },
  ];

  const elements: SceneElement[] = [
    {
      sync_key: "wall/CW_1",
      kind: "wall",
      type_name: "CW_Standard",
      curtain_subparts: subparts,
    },
  ];

  const audit = aggregateCurtainAudit(elements);
  assert.equal(audit.wallCount, 1);
  assert.equal(audit.mullionsTotal, 2);
  assert.equal(audit.panelsTotal, 2);
  assert.equal(audit.mullionsByType.length, 2);
  assert.equal(audit.panelsByType.length, 2);

  assert.equal(filterCurtainSubparts(subparts, "mullion", null, "").length, 2);
  assert.equal(filterCurtainSubparts(subparts, "panel", "Panel_Glass", "").length, 1);
  assert.equal(filterCurtainSubparts(subparts, "all", null, "(1, 0)").length, 2);
});

test("analyzeLossyScene surfaces unattributed diagnostics without BIMCRAFT_LOSSY_SUMMARY", () => {
  const elements: SceneElement[] = [
    { sync_key: "wall/W_Clean", kind: "wall" },
  ];
  const diagnostics: SceneDiagnostic[] = [
    {
      filter: "bimmux-bimcraft",
      level: "warn",
      code: "BIMCRAFT_CURTAIN_EDITS_DROPPED",
      message: "Curtain wall manual edits dropped",
      metrics: {},
    },
    {
      filter: "bimmux-bimcraft",
      level: "warn",
      code: "BIMCRAFT_FORM_CURVE_TESSELLATED",
      message: "Family UnplacedArc tessellated",
      metrics: { family: "UnplacedArc", form_id: "f1" },
    },
  ];

  const res = analyzeLossyScene(elements, diagnostics);
  assert.equal(res.count, 2);
  assert.deepEqual(res.elementKeys, []);
  assert.equal(res.reasons.length, 2);
});

test("analyzeLossyScene preserves mixed attributed and unattributed counts from precomputed summary", () => {
  const elements: SceneElement[] = [
    { sync_key: "wall/CW_1", kind: "wall", type_name: "CW_Standard" },
  ];
  const res = analyzeLossyScene(elements, [], {
    count: 3,
    element_keys: ["wall/CW_1"],
    reasons: [
      {
        code: "BIMCRAFT_CURTAIN_SIMPLIFIED",
        label: "Curtain wall simplified",
        count: 3,
        element_keys: ["wall/CW_1"],
      },
    ],
  });
  assert.equal(res.count, 3);
  assert.deepEqual(res.elementKeys, ["wall/CW_1"]);
  assert.equal(res.reasons.length, 1);
  assert.equal(res.reasons[0].count, 3);
});
