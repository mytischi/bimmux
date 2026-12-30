import type {
  CurtainSubpart,
  CurtainTypeCount,
  LossyReasonGroup,
  LossyReasonItem,
  LossySummary,
  SceneDiagnostic,
  SceneElement,
} from "./types";

const LOSSY_DIAG_CODES = new Set([
  "BIMCRAFT_LOSSY_SUMMARY",
  "BIMCRAFT_CURTAIN_SIMPLIFIED",
  "BIMCRAFT_FORM_CURVE_TESSELLATED",
  "BIMCRAFT_CURTAIN_EDITS_DROPPED",
  "BIMCRAFT_CURTAIN_MIXED_MULLIONS",
  "BIMCRAFT_CURTAIN_MULLION_SHIFT",
]);

function isLossyDiagnosticCode(code: string): boolean {
  const up = code.trim().toUpperCase();
  if (!up) return false;
  if (LOSSY_DIAG_CODES.has(up)) return true;
  return (
    up.includes("LOSSY") ||
    up.includes("SIMPLIFIED") ||
    up.includes("TESSELLATED") ||
    up.includes("APPROXIMAT")
  );
}

export function humanizeLossyCode(code: string): string {
  switch (code.trim().toUpperCase()) {
    case "BIMCRAFT_CURTAIN_SIMPLIFIED":
      return "Curtain wall simplified";
    case "BIMCRAFT_FORM_CURVE_TESSELLATED":
      return "Curved form tessellated";
    case "BIMCRAFT_CURTAIN_EDITS_DROPPED":
      return "Curtain edits dropped";
    case "BIMCRAFT_CURTAIN_MIXED_MULLIONS":
      return "Mixed curtain mullions simplified";
    case "BIMCRAFT_CURTAIN_MULLION_SHIFT":
      return "Curtain mullion shift simplified";
    case "BIMCRAFT_LOSSY_SUMMARY":
      return "Simplified geometry";
    case "":
    case "LOSSY_ELEMENT":
      return "Simplified element";
    default: {
      const words = code
        .trim()
        .toLowerCase()
        .replace(/_/g, " ")
        .split(/\s+/)
        .filter(Boolean);
      if (words.length === 0) return "Simplified element";
      words[0] = words[0][0].toUpperCase() + words[0].slice(1);
      return words.join(" ");
    }
  }
}

export function extractLossyReasonsFromValue(val: unknown): LossyReasonItem[] {
  if (val === true) {
    return [{ code: "LOSSY_ELEMENT", reason: "Simplified element" }];
  }
  if (typeof val === "string" && val.trim()) {
    const s = val.trim();
    return [{ code: "LOSSY_ELEMENT", reason: s, detail: s }];
  }
  if (Array.isArray(val)) {
    return val.flatMap((item) => extractLossyReasonsFromValue(item));
  }
  if (val && typeof val === "object") {
    const obj = val as Record<string, unknown>;
    if (obj.is_lossy === false || obj.simplified === false) return [];
    if (Array.isArray(obj.reasons) && obj.reasons.length > 0) {
      return obj.reasons.flatMap((r) => extractLossyReasonsFromValue(r));
    }
    const rawCode =
      (typeof obj.code === "string" && obj.code.trim()) ||
      (typeof obj.kind === "string" && obj.kind.trim()) ||
      "LOSSY_ELEMENT";
    const reason =
      (typeof obj.reason === "string" && obj.reason.trim()) ||
      (typeof obj.label === "string" && obj.label.trim()) ||
      (typeof obj.summary === "string" && obj.summary.trim()) ||
      humanizeLossyCode(rawCode);
    const detail =
      (typeof obj.detail === "string" && obj.detail.trim()) ||
      (typeof obj.message === "string" && obj.message.trim()) ||
      "";
    return [{ code: rawCode, reason, ...(detail ? { detail } : {}) }];
  }
  return [];
}

function collectStringList(val: unknown): string[] {
  if (!Array.isArray(val)) return [];
  const out: string[] = [];
  for (const item of val) {
    if (typeof item === "string" && item.trim()) {
      out.push(item.trim());
    } else if (item && typeof item === "object") {
      const sk = (item as { sync_key?: unknown }).sync_key;
      if (typeof sk === "string" && sk.trim()) out.push(sk.trim());
    }
  }
  return out;
}

export interface AnalyzedLossyScene {
  count: number;
  elementKeys: string[];
  reasons: LossyReasonGroup[];
  byElementKey: Map<string, LossyReasonItem[]>;
}

/**
 * Unified ARC-244 lossy/simplified element analyzer for Cockpit.
 * Combines backend `lossy_summary`, per-element `el.lossy` / `el.extensions?.lossy` / `el.lossy_reasons`,
 * and IR diagnostics (`BIMCRAFT_LOSSY_SUMMARY`, `BIMCRAFT_CURTAIN_SIMPLIFIED`, `BIMCRAFT_FORM_CURVE_TESSELLATED`, etc.).
 */
export function analyzeLossyScene(
  elements: SceneElement[] | null | undefined,
  diagnostics?: SceneDiagnostic[] | null,
  precomputed?: LossySummary | null
): AnalyzedLossyScene {
  const byElementKey = new Map<string, LossyReasonItem[]>();
  const addForElement = (sk: string, item: LossyReasonItem) => {
    if (!sk) return;
    let list = byElementKey.get(sk);
    if (!list) {
      list = [];
      byElementKey.set(sk, list);
    }
    const exists = list.some((r) => r.code === item.code && r.reason === item.reason);
    if (!exists) list.push(item);
  };

  const rawKeyToSyncKey = new Map<string, string>();
  const bcIdToKeys = new Map<string, string[]>();
  const familyToKeys = new Map<string, string[]>();
  const validKeys = new Set<string>();

  for (const el of elements || []) {
    if (!el || !el.sync_key) continue;
    validKeys.add(el.sync_key);
    if (el.raw_sync_key) rawKeyToSyncKey.set(el.raw_sync_key, el.sync_key);
    const bcId = el.extensions?.bimcraft_id;
    if (typeof bcId === "string" && bcId.trim()) {
      const k = bcId.trim().toLowerCase();
      const arr = bcIdToKeys.get(k) || [];
      arr.push(el.sync_key);
      bcIdToKeys.set(k, arr);
    }
    if (typeof el.family_name === "string" && el.family_name.trim()) {
      const k = el.family_name.trim().toLowerCase();
      const arr = familyToKeys.get(k) || [];
      arr.push(el.sync_key);
      familyToKeys.set(k, arr);
    }

    for (const r of extractLossyReasonsFromValue(el.lossy)) {
      addForElement(el.sync_key, r);
    }
    for (const r of extractLossyReasonsFromValue(el.extensions?.lossy)) {
      addForElement(el.sync_key, r);
    }
    if (Array.isArray(el.lossy_reasons)) {
      for (const r of el.lossy_reasons) {
        if (r && (r.code || r.reason)) {
          addForElement(el.sync_key, {
            code: r.code || "LOSSY_ELEMENT",
            reason: r.reason || humanizeLossyCode(r.code || ""),
            ...(r.detail ? { detail: r.detail } : {}),
          });
        }
      }
    }
  }

  const resolveKey = (raw: string): string => {
    if (validKeys.has(raw)) return raw;
    return rawKeyToSyncKey.get(raw) || raw;
  };

  let summaryCountFloor = precomputed?.count ?? 0;
  const unattributedReasons = new Map<string, { code: string; label: string; detail: string; count: number }>();

  for (const d of diagnostics || []) {
    const code = typeof d?.code === "string" ? d.code.trim() : "";
    if (!isLossyDiagnosticCode(code)) continue;
    const msg = typeof d.message === "string" ? d.message.trim() : "";
    const metrics = d.metrics && typeof d.metrics === "object" ? d.metrics : null;
    const matched = new Set<string>();

    if (metrics) {
      for (const single of ["sync_key", "element_key", "element"]) {
        const v = metrics[single];
        if (typeof v === "string" && v.trim()) matched.add(resolveKey(v.trim()));
      }
      for (const multi of ["sync_keys", "element_keys", "elements"]) {
        for (const k of collectStringList(metrics[multi])) {
          matched.add(resolveKey(k));
        }
      }
      const bcId = metrics.bimcraft_id;
      if (typeof bcId === "string" && bcId.trim()) {
        for (const k of bcIdToKeys.get(bcId.trim().toLowerCase()) || []) matched.add(k);
      }
      const fam = metrics.family;
      if (typeof fam === "string" && fam.trim()) {
        for (const k of familyToKeys.get(fam.trim().toLowerCase()) || []) matched.add(k);
      }
      if (code.toUpperCase() === "BIMCRAFT_LOSSY_SUMMARY") {
        const cnt = Number(metrics.count ?? metrics.total ?? metrics.lossy_count ?? 0);
        if (Number.isFinite(cnt) && cnt > summaryCountFloor) summaryCountFloor = cnt;
        const byR = metrics.by_reason;
        if (byR && typeof byR === "object" && !Array.isArray(byR)) {
          for (const [rk, rv] of Object.entries(byR as Record<string, unknown>)) {
            const c = Number(rv);
            if (Number.isFinite(c) && c > 0) {
              const prev = unattributedReasons.get(rk);
              unattributedReasons.set(rk, {
                code: rk,
                label: humanizeLossyCode(rk),
                detail: prev?.detail || msg,
                count: Math.max(prev?.count ?? 0, c),
              });
            }
          }
        }
      }
    }

    const notes = Array.isArray(metrics?.notes)
      ? (metrics?.notes as unknown[]).filter((n): n is string => typeof n === "string").join("; ")
      : "";
    const detail = notes || msg;
    const item: LossyReasonItem = {
      code,
      reason: humanizeLossyCode(code),
      ...(detail ? { detail } : {}),
    };

    if (matched.size > 0) {
      for (const sk of matched) addForElement(sk, item);
    } else if (code.toUpperCase() !== "BIMCRAFT_LOSSY_SUMMARY") {
      const prev = unattributedReasons.get(code);
      unattributedReasons.set(code, {
        code,
        label: item.reason,
        detail: prev?.detail || detail,
        count: (prev?.count ?? 0) + 1,
      });
    }
  }

  // Merge precomputed backend summary keys & reasons (if any)
  if (precomputed) {
    for (const r of precomputed.reasons || []) {
      const rKeys = Array.isArray(r.element_keys) ? r.element_keys : [];
      if (rKeys.length > 0) {
        for (const sk of rKeys) {
          addForElement(sk, {
            code: r.code || "LOSSY_ELEMENT",
            reason: r.label || humanizeLossyCode(r.code || ""),
            ...(r.detail ? { detail: r.detail } : {}),
          });
        }
      } else if (r.count > 0) {
        const key = r.code || r.label;
        const prev = unattributedReasons.get(key);
        unattributedReasons.set(key, {
          code: r.code || "LOSSY_ELEMENT",
          label: r.label || humanizeLossyCode(r.code || ""),
          detail: prev?.detail || r.detail || "",
          count: Math.max(prev?.count ?? 0, r.count),
        });
      }
    }
    for (const sk of precomputed.element_keys || []) {
      if (!byElementKey.has(sk)) {
        addForElement(sk, { code: "LOSSY_ELEMENT", reason: "Simplified element" });
      }
    }
  }

  const bucketMap = new Map<
    string,
    { code: string; label: string; detail: string; keys: Set<string>; count: number }
  >();

  for (const [sk, items] of byElementKey.entries()) {
    for (const it of items) {
      const bKey = it.code === "LOSSY_ELEMENT" ? `LOSSY:${it.reason}` : it.code;
      let b = bucketMap.get(bKey);
      if (!b) {
        b = {
          code: it.code,
          label: it.reason,
          detail: it.detail || "",
          keys: new Set<string>(),
          count: 0,
        };
        bucketMap.set(bKey, b);
      }
      if (!b.detail && it.detail) b.detail = it.detail;
      b.keys.add(sk);
      b.count = b.keys.size;
    }
  }

  for (const [, u] of unattributedReasons.entries()) {
    const bKey = u.code === "LOSSY_ELEMENT" ? `LOSSY:${u.label}` : u.code;
    let b = bucketMap.get(bKey);
    if (!b) {
      b = {
        code: u.code,
        label: u.label,
        detail: u.detail,
        keys: new Set<string>(),
        count: u.count,
      };
      bucketMap.set(bKey, b);
    } else {
      b.count = Math.max(b.count, u.count);
      if (!b.detail && u.detail) b.detail = u.detail;
    }
  }

  const elementKeys = Array.from(byElementKey.keys()).sort();
  const reasons: LossyReasonGroup[] = Array.from(bucketMap.values())
    .map((b) => ({
      code: b.code,
      label: b.label,
      ...(b.detail ? { detail: b.detail } : {}),
      count: Math.max(b.count, b.keys.size),
      element_keys: Array.from(b.keys).sort(),
    }))
    .sort((a, b) => b.count - a.count || a.label.localeCompare(b.label));

  const count = Math.max(elementKeys.length, summaryCountFloor);
  return { count, elementKeys, reasons, byElementKey };
}

export interface AggregatedCurtainAudit {
  wallCount: number;
  mullionsTotal: number;
  panelsTotal: number;
  mullionsByType: CurtainTypeCount[];
  panelsByType: CurtainTypeCount[];
  subparts: CurtainSubpart[];
}

/** Aggregate curtain-wall mullion & panel type counts across one or more elements. */
export function aggregateCurtainAudit(elements: SceneElement[] | null | undefined): AggregatedCurtainAudit {
  const mMap = new Map<
    string,
    { type_name: string; material: string; color_rgb?: [number, number, number]; ids: string[] }
  >();
  const pMap = new Map<
    string,
    { type_name: string; material: string; color_rgb?: [number, number, number]; ids: string[] }
  >();
  const subparts: CurtainSubpart[] = [];
  let wallCount = 0;

  for (const el of elements || []) {
    const sps = el.curtain_subparts;
    if (!Array.isArray(sps) || sps.length === 0) continue;
    wallCount += 1;
    for (const sp of sps) {
      subparts.push(sp);
      const map = sp.kind === "mullion" ? mMap : pMap;
      const tname = sp.type_name || (sp.kind === "mullion" ? "Mullion" : "Panel");
      let entry = map.get(tname);
      if (!entry) {
        entry = {
          type_name: tname,
          material: sp.material || "",
          color_rgb: sp.color_rgb,
          ids: [],
        };
        map.set(tname, entry);
      }
      entry.ids.push(sp.subpart_id);
    }
  }

  const toList = (
    map: Map<string, { type_name: string; material: string; color_rgb?: [number, number, number]; ids: string[] }>
  ): CurtainTypeCount[] =>
    Array.from(map.values())
      .map((e) => ({
        type_name: e.type_name,
        material: e.material,
        color_rgb: e.color_rgb,
        count: e.ids.length,
        subpart_ids: e.ids,
      }))
      .sort((a, b) => b.count - a.count || a.type_name.localeCompare(b.type_name));

  const mullionsByType = toList(mMap);
  const panelsByType = toList(pMap);
  const mullionsTotal = mullionsByType.reduce((s, r) => s + r.count, 0);
  const panelsTotal = panelsByType.reduce((s, r) => s + r.count, 0);

  return {
    wallCount,
    mullionsTotal,
    panelsTotal,
    mullionsByType,
    panelsByType,
    subparts,
  };
}

export function filterCurtainSubparts(
  subparts: CurtainSubpart[],
  kindFilter: "all" | "mullion" | "panel",
  typeFilter: string | null,
  query: string
): CurtainSubpart[] {
  const q = query.trim().toLowerCase();
  return subparts.filter((sp) => {
    if (kindFilter !== "all" && sp.kind !== kindFilter) return false;
    if (typeFilter && sp.type_name !== typeFilter) return false;
    if (!q) return true;
    const cellText = sp.cell ? `${sp.cell.column},${sp.cell.row} (${sp.cell.column}, ${sp.cell.row})` : "";
    const hay = `${sp.kind} ${sp.type_name} ${sp.material || ""} ${sp.side || ""} ${cellText} ${sp.subpart_id}`.toLowerCase();
    return hay.includes(q);
  });
}
