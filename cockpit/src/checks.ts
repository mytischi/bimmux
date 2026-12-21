type Json = Record<string, unknown>;

export interface ClashView {
  id: string;
  a: string;
  b: string;
  sourceA?: string;
  sourceB?: string;
  kindA?: string;
  kindB?: string;
  penetrationMm?: number | null;
  rule?: string;
  severity: "fail" | "warn";
  message: string;
}

export interface ClashSummary {
  total: number;
  errors: number;
  warnings: number;
}

const num = (v: unknown): number | undefined =>
  typeof v === "number" && Number.isFinite(v) ? v : undefined;

/**
 * Read a `bimmux clash` report. The engine writes `total_clashes`, `by_severity`
 * (critical / major / minor) and `element_a.sync_key`; the flat `total` / `errors` /
 * `sync_key_a` shape is accepted too.
 */
export function readClashReport(report: Json | null): {
  summary: ClashSummary | null;
  clashes: ClashView[];
} {
  const raw = (report?.summary as Json | undefined) || null;
  const clashes = ((report?.clashes as Json[] | undefined) || []).map((c, i): ClashView => {
    const elSide = (side: "a" | "b") => c[`element_${side}`] as Json | undefined;
    const key = (side: "a" | "b") =>
      String(c[`sync_key_${side}`] || elSide(side)?.sync_key || "");
    const extractSource = (side: "a" | "b", k: string) => {
      const explicit = String(c[`source_${side}`] || elSide(side)?.source_set || "");
      if (explicit && explicit !== "cockpit") return explicit;
      const sep = k.indexOf("::");
      return sep > 0 ? k.slice(0, sep) : "";
    };
    const a = key("a");
    const b = key("b");
    const sev = String(c.severity || "fail");
    return {
      id: String(c.id || i),
      a,
      b,
      sourceA: extractSource("a", a) || undefined,
      sourceB: extractSource("b", b) || undefined,
      kindA: String(c.kind_a || elSide("a")?.kind || "") || undefined,
      kindB: String(c.kind_b || elSide("b")?.kind || "") || undefined,
      penetrationMm: num(c.penetration_mm) ?? null,
      rule: String(c.rule || "") || undefined,
      severity: sev === "warn" || sev === "minor" ? "warn" : "fail",
      message: String(c.message || c.rule || ""),
    };
  });
  if (!raw) return { summary: null, clashes };

  const by = (raw.by_severity as Record<string, number> | undefined) || {};
  return {
    clashes,
    summary: {
      total: num(raw.total) ?? num(raw.total_clashes) ?? clashes.length,
      errors: num(raw.errors) ?? (by.critical || 0) + (by.major || 0),
      warnings: num(raw.warnings) ?? (by.minor || 0),
    },
  };
}

const vec3 = (v: unknown): number[] | null =>
  Array.isArray(v) && v.length === 3 && v.every((n) => typeof n === "number") ? v : null;

const toMetres = (v: number[]) => v.map((n) => n / 1000);

/**
 * The same report in the viewer's own shape (flat keys, metres, fail / warn), so the 3D
 * highlights, the viewer's Clashes drawer and the Checks tab always agree.
 * Returns null when the project has not been checked yet.
 */
export function toViewerClashes(report: Json | null): {
  clashes: Json[];
  clash_status: Json;
} | null {
  const { summary, clashes } = readClashReport(report);
  if (!report || !summary) return null;
  const rawList = (report.clashes as Json[] | undefined) || [];
  const rawSummary = report.summary as Json;
  return {
    clashes: clashes.map((c, i) => {
      const raw = rawList[i];
      const kind = (side: "a" | "b") =>
        String(raw[`kind_${side}`] || (raw[`element_${side}`] as Json | undefined)?.kind || "");
      const at = vec3(raw.location_mm);
      const lo = vec3(raw.bbox_min_mm);
      const hi = vec3(raw.bbox_max_mm);
      return {
        id: c.id,
        sync_key_a: c.a,
        sync_key_b: c.b,
        kind_a: kind("a"),
        kind_b: kind("b"),
        clash_type: String(raw.clash_type || "hard"),
        severity: c.severity,
        penetration_mm: num(raw.penetration_mm) ?? null,
        point_m: at ? toMetres(at) : raw.point_m ?? null,
        bbox_m: lo && hi ? { min: toMetres(lo), max: toMetres(hi) } : raw.bbox_m ?? null,
        message: c.message,
      };
    }),
    clash_status: {
      checked: true,
      ...summary,
      excluded_joints: num(rawSummary.excluded_joints) ?? 0,
      elapsed_ms: num(rawSummary.elapsed_ms) ?? null,
      engine: String(rawSummary.engine || ""),
    },
  };
}

export function readMapCheck(report: Json | null) {
  const raw = (report?.summary as Json | undefined) || null;
  if (!raw) return null;
  return {
    families: num(raw.total_families) ?? 0,
    matched: num(raw.matched_families) ?? num(raw.matched_rules) ?? 0,
    unmatched: num(raw.unmapped_families) ?? num(raw.unmatched_rules) ?? 0,
  };
}
