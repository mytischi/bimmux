import { useMemo, useState } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Copy,
  Crosshair,
  Search,
  Sparkles,
  X,
} from "lucide-react";
import { readClashReport } from "../checks";
import { useI18n, type MsgKey } from "../i18n";
import { aggregateCurtainAudit, filterCurtainSubparts } from "../sceneHelpers";
import type {
  CurtainSubpart,
  CurtainTypeCount,
  DrawingsSummary,
  LossyReasonItem,
  ProjectTabSummary,
  SceneElement,
} from "../types";
import { Stat } from "./ui";

const FORMAT_LABEL: Record<string, string> = {
  ifc: "IFC",
  bimcraft: "BIMCraft",
  sketchup: "SketchUp",
  rhino: "Rhino",
  ir: "bimmux IR",
};

interface Props {
  project: ProjectTabSummary;
  elements: SceneElement[] | null;
  storeysCount: number;
  selectedKeys: string[];
  selectedSubpart: CurtainSubpart | null;
  activeHighlightId: string | null;
  lossyByElementKey: Map<string, LossyReasonItem[]>;
  clashReport: Record<string, unknown> | null;
  drawings?: DrawingsSummary | null;
  onFocusElement: (syncKey: string) => void;
  onSelectSubpart: (parentSyncKey: string, subpartId: string | null, focus?: boolean) => void;
  onHighlightSubparts: (highlightId: string, subpartIds: string[]) => void;
  onFocusClash: (a: string, b: string) => void;
  onDeselectKey: (syncKey: string) => void;
  onClearSelection: () => void;
}

interface PropEntry {
  key: string;
  value: string;
}

interface PropGroup {
  name: string;
  items: PropEntry[];
}

function formatParamValue(v: unknown): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "boolean") return v ? "true" : "false";
  if (typeof v === "number") {
    if (!Number.isFinite(v)) return "";
    return Number.isInteger(v) ? String(v) : String(Number(v.toFixed(4)));
  }
  if (typeof v === "object") {
    const obj = v as { value?: unknown; unit?: unknown };
    if ("value" in obj && obj.value !== undefined) {
      const base = formatParamValue(obj.value);
      return obj.unit ? `${base} ${String(obj.unit)}` : base;
    }
    return JSON.stringify(v);
  }
  return String(v);
}

function formatNumber(n: number, decimals = 2): string {
  if (!Number.isFinite(n)) return "0";
  return Number(n.toFixed(decimals)).toLocaleString(undefined, {
    maximumFractionDigits: decimals,
  });
}

function swatchCss(rgb?: [number, number, number]): string {
  if (!Array.isArray(rgb) || rgb.length < 3) return "var(--fg-3)";
  return `rgb(${Math.round(rgb[0])}, ${Math.round(rgb[1])}, ${Math.round(rgb[2])})`;
}

function displayElementClass(el: SceneElement): string {
  if (el.ifc_class) return el.ifc_class;
  if (el.category) return el.category;
  return (el.kind || "other").replace(/_/g, " ");
}

function extractNumericQuantity(
  el: SceneElement,
  key: "area_m2" | "volume_m3" | "length_m"
): number | null {
  const q = el.quantities?.[key];
  if (typeof q === "number" && Number.isFinite(q)) return q;
  const d = el.dimensions?.[key];
  if (typeof d === "number" && Number.isFinite(d)) return d;
  if (key === "length_m") {
    const lmm = el.dimensions?.length_mm;
    if (typeof lmm === "number" && Number.isFinite(lmm)) return lmm / 1000;
  }
  return null;
}

/** Split flat parameter maps into dotted Property Sets (`Pset_WallCommon.*`) and general parameters. */
function splitPropertySets(
  instanceParams: Record<string, unknown> | null | undefined,
  ifcPsets: Record<string, unknown> | null | undefined,
  typeParams: Record<string, unknown> | null | undefined
): {
  psets: PropGroup[];
  instanceGeneral: PropEntry[];
  typeGeneral: PropEntry[];
  totalCount: number;
} {
  const psetMap = new Map<string, Map<string, string>>();
  const instGeneral: PropEntry[] = [];
  const typeGeneral: PropEntry[] = [];

  const addDotted = (fullKey: string, val: string) => {
    const dot = fullKey.indexOf(".");
    const grp = fullKey.slice(0, dot);
    const prop = fullKey.slice(dot + 1);
    if (!psetMap.has(grp)) psetMap.set(grp, new Map());
    psetMap.get(grp)!.set(prop, val);
  };

  const ingest = (
    src: Record<string, unknown> | null | undefined,
    targetGeneral: PropEntry[],
    skipExistingInPset: boolean
  ) => {
    if (!src) return;
    for (const [k, raw] of Object.entries(src)) {
      const val = formatParamValue(raw);
      if (val === "") continue;
      const dot = k.indexOf(".");
      if (dot > 0 && dot < k.length - 1) {
        const grp = k.slice(0, dot);
        const prop = k.slice(dot + 1);
        if (skipExistingInPset && psetMap.get(grp)?.has(prop)) continue;
        addDotted(k, val);
      } else {
        targetGeneral.push({ key: k, value: val });
      }
    }
  };

  ingest(instanceParams, instGeneral, false);
  ingest(ifcPsets, instGeneral, true);
  ingest(typeParams, typeGeneral, false);

  const psets: PropGroup[] = Array.from(psetMap.entries())
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([name, map]) => ({
      name,
      items: Array.from(map.entries())
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([key, value]) => ({ key, value })),
    }));

  instGeneral.sort((a, b) => a.key.localeCompare(b.key));
  typeGeneral.sort((a, b) => a.key.localeCompare(b.key));

  const totalCount =
    psets.reduce((sum, g) => sum + g.items.length, 0) + instGeneral.length + typeGeneral.length;

  return { psets, instanceGeneral: instGeneral, typeGeneral, totalCount };
}

const CW_LIST_LIMIT = 24;

function CurtainAuditSection({
  title,
  gridLabel,
  hint,
  subparts,
  mullionsByType,
  panelsByType,
  mullionsTotal,
  panelsTotal,
  selectedSubpartId,
  activeHighlightId,
  highlightScopePrefix,
  onSelectSubpart,
  onHighlightSubparts,
}: {
  title: string;
  gridLabel?: string;
  hint?: string;
  subparts: CurtainSubpart[];
  mullionsByType: CurtainTypeCount[];
  panelsByType: CurtainTypeCount[];
  mullionsTotal: number;
  panelsTotal: number;
  selectedSubpartId: string | null;
  activeHighlightId: string | null;
  highlightScopePrefix: string;
  onSelectSubpart: (parentSyncKey: string, subpartId: string | null, focus?: boolean) => void;
  onHighlightSubparts: (highlightId: string, subpartIds: string[]) => void;
}) {
  const { t } = useI18n();
  const [kindFilter, setKindFilter] = useState<"all" | "mullion" | "panel">("all");
  const [typeFilter, setTypeFilter] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [showAllRows, setShowAllRows] = useState(false);

  const filtered = useMemo(
    () => filterCurtainSubparts(subparts, kindFilter, typeFilter, query),
    [subparts, kindFilter, typeFilter, query]
  );
  const visibleRows = showAllRows ? filtered : filtered.slice(0, CW_LIST_LIMIT);

  const renderTypeRows = (kind: "mullion" | "panel", list: CurtainTypeCount[]) =>
    list.map((item) => {
      const hid = `${highlightScopePrefix}:${kind}:${item.type_name}`;
      const highlighted = activeHighlightId === hid;
      const filteredOn = typeFilter === item.type_name && kindFilter === kind;
      return (
        <div key={`${kind}:${item.type_name}`} className={`cw-type-row ${highlighted ? "active" : ""}`}>
          <span className="swatch" style={{ background: swatchCss(item.color_rgb) }} />
          <button
            type="button"
            className="cw-type-main"
            title={t("cw.filterTypeHint")}
            onClick={() => {
              if (filteredOn) {
                setTypeFilter(null);
              } else {
                setKindFilter(kind);
                setTypeFilter(item.type_name);
              }
            }}
          >
            <span className="cw-type-name ellipsis">{item.type_name}</span>
            {item.material ? <span className="cw-type-mat ellipsis">{item.material}</span> : null}
          </button>
          <span className="cw-type-count num">{item.count}</span>
          <button
            type="button"
            className={`icon-btn sm ${highlighted ? "active" : ""}`}
            aria-pressed={highlighted}
            title={t("cw.highlightTypeHint", { type: item.type_name, n: item.count })}
            aria-label={t("cw.highlightTypeHint", { type: item.type_name, n: item.count })}
            onClick={() => onHighlightSubparts(hid, item.subpart_ids)}
          >
            <Sparkles size={12} />
          </button>
        </div>
      );
    });

  return (
    <section className="card cw-audit-card">
      <div className="card-head">
        <h2>{title}</h2>
        <div className="cw-head-meta">
          {gridLabel ? <span className="prop-badge mono">{gridLabel}</span> : null}
          <span className="muted num">{subparts.length}</span>
        </div>
      </div>

      {hint ? <p className="muted cw-hint">{hint}</p> : null}

      <div className="cw-filter-tabs" role="tablist" aria-label={t("cw.filterLabel")}>
        {(
          [
            ["all", `${t("cw.all")} (${subparts.length})`],
            ["mullion", `${t("cw.mullions")} (${mullionsTotal})`],
            ["panel", `${t("cw.panels")} (${panelsTotal})`],
          ] as const
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={kindFilter === id && !typeFilter}
            className={`cw-filter-tab ${kindFilter === id ? "active" : ""}`}
            onClick={() => {
              setKindFilter(id);
              setTypeFilter(null);
            }}
          >
            {label}
          </button>
        ))}
      </div>

      {(kindFilter === "all" || kindFilter === "mullion") && mullionsByType.length > 0 ? (
        <div className="cw-type-group">
          <div className="prop-section-label">{t("cw.mullionTypes")}</div>
          <div className="cw-type-list">{renderTypeRows("mullion", mullionsByType)}</div>
        </div>
      ) : null}

      {(kindFilter === "all" || kindFilter === "panel") && panelsByType.length > 0 ? (
        <div className="cw-type-group">
          <div className="prop-section-label">{t("cw.panelTypes")}</div>
          <div className="cw-type-list">{renderTypeRows("panel", panelsByType)}</div>
        </div>
      ) : null}

      {subparts.length > 10 ? (
        <div className="prop-filter">
          <Search size={13} aria-hidden="true" />
          <input
            className="input"
            type="text"
            value={query}
            placeholder={t("cw.searchSubparts")}
            aria-label={t("cw.searchSubparts")}
            onChange={(e) => setQuery(e.target.value)}
          />
          {query || typeFilter ? (
            <button
              type="button"
              className="icon-btn sm prop-filter-clear"
              aria-label={t("search.clear")}
              onClick={() => {
                setQuery("");
                setTypeFilter(null);
              }}
            >
              <X size={12} />
            </button>
          ) : null}
        </div>
      ) : null}

      {typeFilter ? (
        <div className="cw-active-filter">
          <span className="muted">
            {t("cw.filteredByType", { type: typeFilter, n: filtered.length })}
          </span>
          <button type="button" className="link" onClick={() => setTypeFilter(null)}>
            {t("v.showAll")}
          </button>
        </div>
      ) : null}

      <div className="cw-subpart-list">
        {visibleRows.map((sp) => {
          const isPicked = selectedSubpartId === sp.subpart_id;
          const loc =
            sp.kind === "panel" && sp.cell
              ? `(${sp.cell.column}, ${sp.cell.row})`
              : [sp.side, sp.cell ? `(${sp.cell.column}, ${sp.cell.row})` : null]
                  .filter(Boolean)
                  .join(" ");
          return (
            <button
              key={sp.subpart_id}
              type="button"
              className={`cw-subpart-row ${isPicked ? "active" : ""}`}
              title={sp.subpart_id}
              onClick={() => onSelectSubpart(sp.parent_sync_key, sp.subpart_id, true)}
            >
              <span className="swatch" style={{ background: swatchCss(sp.color_rgb) }} />
              <span className="cw-subpart-name ellipsis">{sp.type_name}</span>
              <span className="prop-badge">{sp.kind === "mullion" ? t("cw.mullionShort") : t("cw.panelShort")}</span>
              {loc ? <span className="cw-subpart-loc mono muted">{loc}</span> : null}
            </button>
          );
        })}
      </div>

      {filtered.length > CW_LIST_LIMIT ? (
        <button
          type="button"
          className="link cw-more-btn"
          onClick={() => setShowAllRows((v) => !v)}
        >
          {showAllRows
            ? t("m.showFewer")
            : t("m.showAll", { n: filtered.length })}
        </button>
      ) : null}
    </section>
  );
}

export function PropertiesPanel({
  project,
  elements,
  storeysCount,
  selectedKeys,
  selectedSubpart,
  activeHighlightId,
  lossyByElementKey,
  clashReport,
  drawings,
  onFocusElement,
  onSelectSubpart,
  onHighlightSubparts,
  onFocusClash,
  onDeselectKey,
  onClearSelection,
}: Props) {
  const { t, tn } = useI18n();
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [paramFilter, setParamFilter] = useState("");
  const [collapsedGroups, setCollapsedGroups] = useState<Record<string, boolean>>({});

  const copyValue = async (token: string, value: string) => {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedKey(token);
      window.setTimeout(() => {
        setCopiedKey((cur) => (cur === token ? null : cur));
      }, 1400);
    } catch {
      // ignore clipboard errors
    }
  };

  const toggleGroup = (id: string) => {
    setCollapsedGroups((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const elMap = useMemo(() => {
    const map = new Map<string, SceneElement>();
    for (const el of elements || []) {
      if (el.sync_key) map.set(el.sync_key, el);
    }
    return map;
  }, [elements]);

  const resolved = useMemo(
    () => selectedKeys.map((k) => elMap.get(k)).filter((e): e is SceneElement => Boolean(e)),
    [selectedKeys, elMap]
  );

  const allClashes = useMemo(() => readClashReport(clashReport).clashes, [clashReport]);
  const modelCurtainAudit = useMemo(() => aggregateCurtainAudit(elements), [elements]);

  // -------------------------------------------------------------------------
  // 1. Empty state: concise model summary (+ model-wide curtain audit if present)
  // -------------------------------------------------------------------------
  if (resolved.length === 0) {
    const modelElCount = elements
      ? elements.filter((e) => e.kind !== "level").length
      : project.elements_count;
    return (
      <div className="panel-body">
        <section className="card">
          <div className="card-head">
            <h2>{t("p.summary")}</h2>
            <span className="prop-badge">
              {FORMAT_LABEL[project.source_kind] || project.source_kind}
            </span>
          </div>
          <div className="stats">
            <Stat value={modelElCount} label={t("p.elements")} />
            <Stat value={storeysCount} label={t("p.storeys")} />
            {drawings ? <Stat value={drawings.sheets_count} label={t("c.sheets")} /> : null}
          </div>
          <p className="muted">{t("p.emptyHint")}</p>
        </section>

        {modelCurtainAudit.subparts.length > 0 ? (
          <CurtainAuditSection
            key="cw:model"
            title={t("cw.modelBreakdown")}
            gridLabel={t("cw.wallsCount", { n: modelCurtainAudit.wallCount })}
            hint={t("cw.pickHint")}
            subparts={modelCurtainAudit.subparts}
            mullionsByType={modelCurtainAudit.mullionsByType}
            panelsByType={modelCurtainAudit.panelsByType}
            mullionsTotal={modelCurtainAudit.mullionsTotal}
            panelsTotal={modelCurtainAudit.panelsTotal}
            selectedSubpartId={null}
            activeHighlightId={activeHighlightId}
            highlightScopePrefix="cw:model"
            onSelectSubpart={onSelectSubpart}
            onHighlightSubparts={onHighlightSubparts}
          />
        ) : null}
      </div>
    );
  }

  // -------------------------------------------------------------------------
  // 2. Multi-selection summary & compact item list
  // -------------------------------------------------------------------------
  if (resolved.length > 1) {
    const byClass = new Map<string, number>();
    const byLevel = new Map<string, number>();
    let areaSum = 0;
    let areaCnt = 0;
    let volSum = 0;
    let volCnt = 0;
    let lenSum = 0;
    let lenCnt = 0;

    for (const el of resolved) {
      const cls = displayElementClass(el);
      byClass.set(cls, (byClass.get(cls) || 0) + 1);
      const lvl = el.level || t("p.noStorey");
      byLevel.set(lvl, (byLevel.get(lvl) || 0) + 1);

      const a = extractNumericQuantity(el, "area_m2");
      if (a !== null) {
        areaSum += a;
        areaCnt += 1;
      }
      const v = extractNumericQuantity(el, "volume_m3");
      if (v !== null) {
        volSum += v;
        volCnt += 1;
      }
      const l = extractNumericQuantity(el, "length_m");
      if (l !== null) {
        lenSum += l;
        lenCnt += 1;
      }
    }

    const hasTotals = areaCnt > 0 || volCnt > 0 || lenCnt > 0;
    const classRows = Array.from(byClass.entries()).sort((a, b) => b[1] - a[1]);
    const levelRows = Array.from(byLevel.entries()).sort((a, b) => b[1] - a[1]);
    const allIds = resolved.map((e) => e.ifc_guid || e.sync_key).join("\n");

    return (
      <div className="panel-body">
        <section className="card prop-head-card">
          <div className="prop-header">
            <span className="swatch prop-swatch-lg" style={{ background: "var(--fg-1)" }} />
            <div className="prop-header-text">
              <div className="prop-title">
                {t("p.multiTitle", { elements: tn("element", resolved.length) })}
              </div>
              <div className="prop-sub">
                {classRows
                  .slice(0, 3)
                  .map(([k, n]) => `${k} (${n})`)
                  .join(", ")}
              </div>
            </div>
            <div className="prop-header-actions">
              <button
                type="button"
                className="icon-btn sm"
                title={t("p.multiCopyIds")}
                aria-label={t("p.multiCopyIds")}
                onClick={() => copyValue("multi-ids", allIds)}
              >
                {copiedKey === "multi-ids" ? <Check size={13} /> : <Copy size={13} />}
              </button>
              <button
                type="button"
                className="icon-btn sm"
                title={t("p.multiClear")}
                aria-label={t("p.multiClear")}
                onClick={onClearSelection}
              >
                <X size={14} />
              </button>
            </div>
          </div>
        </section>

        {hasTotals ? (
          <section className="card">
            <div className="card-head">
              <h2>{t("p.multiTotals")}</h2>
            </div>
            <div className="stats">
              {areaCnt > 0 ? (
                <Stat
                  value={`${formatNumber(areaSum, 2)} ${t("p.unit.m2")}`}
                  label={`${t("p.area")} (${areaCnt})`}
                />
              ) : null}
              {volCnt > 0 ? (
                <Stat
                  value={`${formatNumber(volSum, 2)} ${t("p.unit.m3")}`}
                  label={`${t("p.volume")} (${volCnt})`}
                />
              ) : null}
              {lenCnt > 0 ? (
                <Stat
                  value={`${formatNumber(lenSum, 2)} ${t("p.unit.m")}`}
                  label={`${t("p.length")} (${lenCnt})`}
                />
              ) : null}
            </div>
          </section>
        ) : null}

        <section className="card">
          <div className="prop-split-grid">
            <div className="prop-mini-group">
              <div className="prop-section-label">{t("p.multiByClass")}</div>
              <div className="prop-kv-list">
                {classRows.map(([k, n]) => (
                  <div key={k} className="prop-kv-row compact">
                    <span className="prop-k">{k}</span>
                    <span className="prop-v num">{n}</span>
                  </div>
                ))}
              </div>
            </div>
            <div className="prop-mini-group">
              <div className="prop-section-label">{t("p.multiByLevel")}</div>
              <div className="prop-kv-list">
                {levelRows.map(([k, n]) => (
                  <div key={k} className="prop-kv-row compact">
                    <span className="prop-k">{k}</span>
                    <span className="prop-v num">{n}</span>
                  </div>
                ))}
              </div>
            </div>
          </div>
        </section>

        <section className="card">
          <div className="card-head">
            <h2>{t("p.multiList")}</h2>
            <span className="muted num">{resolved.length}</span>
          </div>
          <div className="prop-multi-list">
            {resolved.map((el) => {
              const title = el.name || el.type_name || el.sync_key;
              const sub = [displayElementClass(el), el.level, el.source_file].filter(Boolean).join(" / ");
              return (
                <div key={el.sync_key} className="prop-multi-row">
                  <span className="swatch" style={{ background: swatchCss(el.color_rgb) }} />
                  <button
                    type="button"
                    className="prop-multi-main"
                    title={el.sync_key}
                    onClick={() => onFocusElement(el.sync_key)}
                  >
                    <span className="prop-multi-name">{title}</span>
                    {sub ? <span className="prop-multi-sub">{sub}</span> : null}
                  </button>
                  <button
                    type="button"
                    className="icon-btn sm"
                    title={t("p.multiRemove")}
                    aria-label={`${t("p.multiRemove")}: ${title}`}
                    onClick={() => onDeselectKey(el.sync_key)}
                  >
                    <X size={13} />
                  </button>
                </div>
              );
            })}
          </div>
        </section>
      </div>
    );
  }

  // -------------------------------------------------------------------------
  // 3. Single element rich property inspector (+ Curtain Sub-Element view)
  // -------------------------------------------------------------------------
  const el = resolved[0];
  const activeSubpart =
    selectedSubpart && selectedSubpart.parent_sync_key === el.sync_key
      ? el.curtain_subparts?.find((s) => s.subpart_id === selectedSubpart.subpart_id) ||
        selectedSubpart
      : null;

  const renderCopyRow = (
    token: string,
    label: string,
    value: string,
    opts: { mono?: boolean; copyText?: string } = {}
  ) => (
    <div key={token} className="prop-kv-row">
      <span className="prop-k" title={label}>
        {label}
      </span>
      <button
        type="button"
        className={`prop-v-btn ${opts.mono ? "mono" : ""}`}
        title={copiedKey === token ? t("p.copied") : `${t("p.copyVal")}: ${value}`}
        onClick={() => copyValue(token, opts.copyText ?? value)}
      >
        <span className="prop-v-text">{value}</span>
        <span className="prop-copy-icon" aria-hidden="true">
          {copiedKey === token ? <Check size={11} /> : <Copy size={11} />}
        </span>
      </button>
    </div>
  );

  // Dedicated Curtain Sub-Element Inspector (mullion or panel)
  if (activeSubpart) {
    const parentSubparts = el.curtain_subparts || [];
    const curIdx = parentSubparts.findIndex((s) => s.subpart_id === activeSubpart.subpart_id);
    const stepSubpart = (delta: number) => {
      if (parentSubparts.length === 0) return;
      const next = (curIdx + delta + parentSubparts.length) % parentSubparts.length;
      onSelectSubpart(el.sync_key, parentSubparts[next].subpart_id, false);
    };
    const spDims = activeSubpart.dimensions_mm || {};
    const spDimRows: Array<{ label: string; value: string; copyRaw: string }> = [];
    const spDimSpecs: Array<[keyof typeof spDims, MsgKey]> = [
      ["width_mm", "p.width"],
      ["depth_mm", "p.depth"],
      ["thickness_mm", "p.thickness"],
      ["height_mm", "p.height"],
      ["length_mm", "p.length"],
    ];
    for (const [k, labelKey] of spDimSpecs) {
      const v = spDims[k];
      if (typeof v === "number" && Number.isFinite(v)) {
        spDimRows.push({
          label: t(labelKey),
          value: `${formatNumber(v, 1)} ${t("p.unit.mm")}`,
          copyRaw: String(v),
        });
      }
    }
    const wallAudit = aggregateCurtainAudit([el]);
    const bd = el.curtain_breakdown;
    const gridLabel = bd ? `${bd.columns} × ${bd.rows}` : undefined;

    return (
      <div className="panel-body">
        <button
          type="button"
          className="cw-parent-back"
          onClick={() => onSelectSubpart(el.sync_key, null, false)}
        >
          <ArrowLeft size={13} />
          <span>{t("cw.backToParent")}</span>
          <span className="mono muted ellipsis">{el.sync_key}</span>
        </button>

        <section className="card prop-head-card">
          <div className="prop-header">
            <span
              className="swatch prop-swatch-lg"
              style={{ background: swatchCss(activeSubpart.color_rgb || el.color_rgb) }}
            />
            <div className="prop-header-text">
              <div className="prop-title" title={activeSubpart.type_name}>
                {activeSubpart.type_name}
              </div>
              <div className="prop-sub">
                <span className="prop-badge">
                  {activeSubpart.kind === "mullion" ? t("cw.kindMullion") : t("cw.kindPanel")}
                </span>
                {activeSubpart.side ? <span className="prop-badge mono">{activeSubpart.side}</span> : null}
                {activeSubpart.cell ? (
                  <span className="mono">
                    ({activeSubpart.cell.column}, {activeSubpart.cell.row})
                  </span>
                ) : null}
              </div>
            </div>
            <div className="prop-header-actions">
              {parentSubparts.length > 1 ? (
                <>
                  <button
                    type="button"
                    className="icon-btn sm"
                    title={t("cw.prevSubpart")}
                    aria-label={t("cw.prevSubpart")}
                    onClick={() => stepSubpart(-1)}
                  >
                    <ChevronLeft size={14} />
                  </button>
                  <button
                    type="button"
                    className="icon-btn sm"
                    title={t("cw.nextSubpart")}
                    aria-label={t("cw.nextSubpart")}
                    onClick={() => stepSubpart(1)}
                  >
                    <ChevronRight size={14} />
                  </button>
                </>
              ) : null}
              <button
                type="button"
                className="icon-btn sm"
                title={t("p.focus")}
                aria-label={t("p.focus")}
                onClick={() => onSelectSubpart(el.sync_key, activeSubpart.subpart_id, true)}
              >
                <Crosshair size={14} />
              </button>
              <button
                type="button"
                className="icon-btn sm"
                title={copiedKey === "sp-id" ? t("p.copied") : t("p.copyId")}
                aria-label={t("p.copyId")}
                onClick={() => copyValue("sp-id", activeSubpart.subpart_id)}
              >
                {copiedKey === "sp-id" ? <Check size={13} /> : <Copy size={13} />}
              </button>
            </div>
          </div>
        </section>

        <section className="card">
          <div className="card-head">
            <h2>{t("cw.subpartProps")}</h2>
            {curIdx >= 0 ? (
              <span className="muted num">
                {curIdx + 1} / {parentSubparts.length}
              </span>
            ) : null}
          </div>
          <div className="prop-kv-list">
            {renderCopyRow(
              "sp-kind",
              t("cw.subpartKind"),
              activeSubpart.kind === "mullion" ? t("cw.kindMullion") : t("cw.kindPanel")
            )}
            {renderCopyRow("sp-type", t("p.type"), activeSubpart.type_name)}
            {activeSubpart.material
              ? renderCopyRow("sp-mat", t("p.material"), activeSubpart.material)
              : null}
            {activeSubpart.orientation
              ? renderCopyRow("sp-ori", t("cw.orientation"), activeSubpart.orientation)
              : null}
            {activeSubpart.side
              ? renderCopyRow("sp-side", t("cw.gridSide"), activeSubpart.side)
              : null}
            {activeSubpart.cell
              ? renderCopyRow(
                  "sp-cell",
                  t("cw.cell"),
                  `(${activeSubpart.cell.column}, ${activeSubpart.cell.row})`,
                  { mono: true }
                )
              : null}
            <div className="prop-kv-row">
              <span className="prop-k">{t("cw.parentWall")}</span>
              <button
                type="button"
                className="prop-link-btn mono"
                onClick={() => onSelectSubpart(el.sync_key, null, false)}
              >
                {el.sync_key}
              </button>
            </div>
            {renderCopyRow("sp-subid", t("cw.subpartId"), activeSubpart.subpart_id, { mono: true })}
          </div>
        </section>

        {spDimRows.length > 0 ? (
          <section className="card">
            <div className="card-head">
              <h2>{t("p.dimensions")}</h2>
            </div>
            <div className="prop-kv-list">
              {spDimRows.map((d, idx) =>
                renderCopyRow(`sp-dim-${idx}`, d.label, d.value, { mono: true, copyText: d.copyRaw })
              )}
            </div>
          </section>
        ) : null}

        {wallAudit.subparts.length > 0 ? (
          <CurtainAuditSection
            key={`cw:${el.sync_key}`}
            title={t("cw.wallBreakdown")}
            gridLabel={gridLabel}
            subparts={wallAudit.subparts}
            mullionsByType={wallAudit.mullionsByType}
            panelsByType={wallAudit.panelsByType}
            mullionsTotal={wallAudit.mullionsTotal}
            panelsTotal={wallAudit.panelsTotal}
            selectedSubpartId={activeSubpart.subpart_id}
            activeHighlightId={activeHighlightId}
            highlightScopePrefix={`cw:${el.sync_key}`}
            onSelectSubpart={onSelectSubpart}
            onHighlightSubparts={onHighlightSubparts}
          />
        ) : null}
      </div>
    );
  }

  const title = el.name || el.type_name || el.sync_key;
  const primaryId = el.ifc_guid || el.unique_id || el.revit?.unique_id || el.sync_key;
  const subtitleParts = [
    el.type_name && el.type_name !== title ? el.type_name : null,
    el.ifc_class || (el.kind ? el.kind.replace(/_/g, " ") : null),
  ].filter(Boolean);

  const discKey = `p.disc.${(el.discipline || "other").toLowerCase()}` as MsgKey;
  const disciplineText = el.discipline
    ? t(discKey) !== discKey
      ? t(discKey)
      : el.discipline
    : "";

  const diffKey = `p.diff.${(el.diff_status || "unchanged").toLowerCase()}` as MsgKey;
  const diffText =
    el.diff_status && el.diff_status !== "unchanged"
      ? t(diffKey) !== diffKey
        ? t(diffKey)
        : el.diff_status
      : "";

  const revitUid = el.unique_id || el.revit?.unique_id || "";
  const ifcGuid = el.ifc_guid || el.extensions?.ifc?.global_id || "";
  const catText = [el.ifc_class, el.category && el.category !== el.ifc_class ? el.category : null]
    .filter(Boolean)
    .join(" / ") || (el.kind ? el.kind.replace(/_/g, " ") : "");

  const elClashes = allClashes.filter((c) => c.a === el.sync_key || c.b === el.sync_key);
  const elLossyReasons = lossyByElementKey.get(el.sync_key) || [];
  const wallCurtainSubparts = Array.isArray(el.curtain_subparts) ? el.curtain_subparts : [];
  const wallCurtainAudit =
    wallCurtainSubparts.length > 0 ? aggregateCurtainAudit([el]) : null;
  const meshPartsMeta = Array.isArray(el.mesh_parts_meta) ? el.mesh_parts_meta : [];

  // Dimensions & Quantities
  const dimRows: Array<{ label: string; value: string; copyRaw: string }> = [];
  const dims = el.dimensions || {};
  const dimSpecs: Array<[string, MsgKey, string]> = [
    ["length_mm", "p.length", t("p.unit.mm")],
    ["width_mm", "p.width", t("p.unit.mm")],
    ["height_mm", "p.height", t("p.unit.mm")],
    ["depth_mm", "p.depth", t("p.unit.mm")],
    ["thickness_mm", "p.thickness", t("p.unit.mm")],
    ["diameter_mm", "p.diameter", t("p.unit.mm")],
    ["elevation_m", "p.elevation", t("p.unit.m")],
  ];
  for (const [k, labelKey, unit] of dimSpecs) {
    const v = dims[k];
    if (typeof v === "number" && Number.isFinite(v)) {
      const dec = unit === t("p.unit.mm") ? 1 : 2;
      const formatted = `${formatNumber(v, dec)} ${unit}`;
      dimRows.push({ label: t(labelKey), value: formatted, copyRaw: String(v) });
    }
  }
  const areaM2 = extractNumericQuantity(el, "area_m2");
  if (areaM2 !== null) {
    dimRows.push({
      label: t("p.area"),
      value: `${formatNumber(areaM2, 2)} ${t("p.unit.m2")}`,
      copyRaw: String(areaM2),
    });
  }
  const volM3 = extractNumericQuantity(el, "volume_m3");
  if (volM3 !== null) {
    dimRows.push({
      label: t("p.volume"),
      value: `${formatNumber(volM3, 3)} ${t("p.unit.m3")}`,
      copyRaw: String(volM3),
    });
  }
  const lenM = extractNumericQuantity(el, "length_m");
  if (lenM !== null && dims.length_mm === undefined) {
    dimRows.push({
      label: t("p.length"),
      value: `${formatNumber(lenM, 2)} ${t("p.unit.m")}`,
      copyRaw: String(lenM),
    });
  }

  // Group extensions.ifc.quantities (`Qto_WallBaseQuantities.NetSideArea` -> Qto group)
  const qtoGroups: PropGroup[] = [];
  const rawIfcQty = el.extensions?.ifc?.quantities;
  if (rawIfcQty && typeof rawIfcQty === "object") {
    const gmap = new Map<string, PropEntry[]>();
    for (const [k, v] of Object.entries(rawIfcQty)) {
      const fv = formatParamValue(v);
      if (!fv) continue;
      const dot = k.indexOf(".");
      const grp = dot > 0 ? k.slice(0, dot) : t("p.quantities");
      const name = dot > 0 ? k.slice(dot + 1) : k;
      if (!gmap.has(grp)) gmap.set(grp, []);
      gmap.get(grp)!.push({ key: name, value: fv });
    }
    for (const [name, items] of Array.from(gmap.entries()).sort(([a], [b]) => a.localeCompare(b))) {
      items.sort((a, b) => a.key.localeCompare(b.key));
      qtoGroups.push({ name, items });
    }
  }

  // Parameters & Pset_* grouping
  const { psets, instanceGeneral, typeGeneral, totalCount: totalParamsCount } = splitPropertySets(
    el.parameters,
    el.extensions?.ifc?.psets,
    el.type_parameters
  );
  const filterQ = paramFilter.trim().toLowerCase();
  const matchesFilter = (grp: string, k: string, v: string) =>
    !filterQ || `${grp} ${k} ${v}`.toLowerCase().includes(filterQ);

  const filteredPsets = psets
    .map((g) => ({
      name: g.name,
      items: g.items.filter((it) => matchesFilter(g.name, it.key, it.value)),
    }))
    .filter((g) => g.items.length > 0);
  const filteredInst = instanceGeneral.filter((it) => matchesFilter("instance", it.key, it.value));
  const filteredType = typeGeneral.filter((it) => matchesFilter("type", it.key, it.value));
  const anyFilteredParam =
    filteredPsets.length > 0 || filteredInst.length > 0 || filteredType.length > 0;

  const layers = el.layers || [];
  const connectors = el.connectors || [];
  const nested = el.nested_children || [];
  const annotations = el.annotations || [];
  const hostKey = el.host_sync_key && elMap.has(el.host_sync_key) ? el.host_sync_key : "";

  return (
    <div className="panel-body">
      {/* Header card */}
      <section className="card prop-head-card">
        <div className="prop-header">
          <span className="swatch prop-swatch-lg" style={{ background: swatchCss(el.color_rgb) }} />
          <div className="prop-header-text">
            <div className="prop-title" title={title}>
              {title}
            </div>
            <div className="prop-sub">
              <span>{subtitleParts.join(" / ") || el.sync_key}</span>
              {(project.sources?.length ?? 0) > 1 && (el.source_label || el.source_file) ? (
                <span
                  className="prop-badge source-badge"
                  title={el.source_label || el.source_file}
                >
                  {el.source_label || el.source_file}
                </span>
              ) : el.source_file ? (
                <span className="prop-badge source-badge" title={el.source_file}>
                  {el.source_file}
                </span>
              ) : null}
              {el.family_tier ? <span className="prop-badge mono">{el.family_tier}</span> : null}
            </div>
          </div>
          <div className="prop-header-actions">
            <button
              type="button"
              className="icon-btn sm"
              title={t("p.focus")}
              aria-label={t("p.focus")}
              onClick={() => onFocusElement(el.sync_key)}
            >
              <Crosshair size={14} />
            </button>
            <button
              type="button"
              className="icon-btn sm"
              title={copiedKey === "hdr-id" ? t("p.copied") : `${t("p.copyId")}: ${primaryId}`}
              aria-label={t("p.copyId")}
              onClick={() => copyValue("hdr-id", primaryId)}
            >
              {copiedKey === "hdr-id" ? <Check size={13} /> : <Copy size={13} />}
            </button>
          </div>
        </div>
      </section>

      {/* Lossy / Simplified callout */}
      {elLossyReasons.length > 0 ? (
        <section className="card prop-lossy-card">
          <div className="card-head">
            <div className="prop-clash-head">
              <AlertTriangle size={14} className="txt-warn" />
              <h2>{t("lossy.elementCardTitle")}</h2>
            </div>
            <span className="prop-badge">{elLossyReasons.length}</span>
          </div>
          <div className="prop-lossy-list">
            {elLossyReasons.map((lr, i) => (
              <div key={`${lr.code}-${i}`} className="prop-lossy-row">
                <div className="prop-lossy-head">
                  <span>{lr.reason}</span>
                  {lr.code && lr.code !== "LOSSY_ELEMENT" ? (
                    <span className="prop-badge mono">{lr.code}</span>
                  ) : null}
                </div>
                {lr.detail && lr.detail !== lr.reason ? (
                  <div className="prop-lossy-detail muted">{lr.detail}</div>
                ) : null}
              </div>
            ))}
          </div>
        </section>
      ) : null}

      {/* Curtain wall sub-part filter & breakdown */}
      {wallCurtainAudit && wallCurtainAudit.subparts.length > 0 ? (
        <CurtainAuditSection
          key={`cw:${el.sync_key}`}
          title={t("cw.wallBreakdown")}
          gridLabel={
            el.curtain_breakdown
              ? `${el.curtain_breakdown.columns} × ${el.curtain_breakdown.rows}`
              : undefined
          }
          hint={t("cw.pickHint")}
          subparts={wallCurtainAudit.subparts}
          mullionsByType={wallCurtainAudit.mullionsByType}
          panelsByType={wallCurtainAudit.panelsByType}
          mullionsTotal={wallCurtainAudit.mullionsTotal}
          panelsTotal={wallCurtainAudit.panelsTotal}
          selectedSubpartId={null}
          activeHighlightId={activeHighlightId}
          highlightScopePrefix={`cw:${el.sync_key}`}
          onSelectSubpart={onSelectSubpart}
          onHighlightSubparts={onHighlightSubparts}
        />
      ) : null}

      {/* Multi-material DirectShape parts */}
      {meshPartsMeta.length > 0 ? (
        <section className="card">
          <div className="card-head">
            <h2>{t("p.meshParts")}</h2>
            <span className="muted num">{meshPartsMeta.length}</span>
          </div>
          <div className="prop-layer-list">
            {meshPartsMeta.map((mp) => (
              <div key={mp.index} className="ds-part-row">
                <span className="swatch" style={{ background: swatchCss(mp.color_rgb) }} />
                <div className="ds-part-main">
                  <span className="ds-part-name ellipsis">{mp.name}</span>
                  {mp.material ? (
                    <span className="ds-part-mat ellipsis muted">{mp.material}</span>
                  ) : null}
                </div>
                <div className="ds-part-meta">
                  {typeof mp.opacity === "number" && mp.opacity < 0.99 ? (
                    <span className="prop-badge mono">
                      {Math.round(mp.opacity * 100)}%
                    </span>
                  ) : null}
                  {typeof mp.triangles_count === "number" && mp.triangles_count > 0 ? (
                    <span className="mono num muted">{mp.triangles_count}Δ</span>
                  ) : null}
                </div>
              </div>
            ))}
          </div>
        </section>
      ) : null}

      {/* Element Clashes */}
      {elClashes.length > 0 ? (
        <section className="card prop-clash-card">
          <div className="card-head">
            <div className="prop-clash-head">
              <AlertTriangle size={14} className="txt-fail" />
              <h2>{t("p.clashes")}</h2>
            </div>
            <span className="num txt-fail">{elClashes.length}</span>
          </div>
          <div className="prop-clash-list">
            {elClashes.map((c) => {
              const peer = c.a === el.sync_key ? c.b : c.a;
              const peerEl = peer ? elMap.get(peer) : null;
              const peerLabel = peerEl?.name || peer || c.id;
              return (
                <button
                  key={c.id}
                  type="button"
                  className="prop-clash-row"
                  title={c.message || `${c.a} × ${c.b}`}
                  onClick={() => onFocusClash(c.a, c.b)}
                >
                  <span
                    className={`dot ${c.severity === "warn" ? "prio-high" : "prio-critical"}`}
                  />
                  <span className="prop-clash-main">
                    <span className="ellipsis">{peerLabel}</span>
                    {c.message ? <span className="prop-clash-msg ellipsis">{c.message}</span> : null}
                  </span>
                </button>
              );
            })}
          </div>
        </section>
      ) : null}

      {/* Identity */}
      <section className="card">
        <div className="card-head">
          <h2>{t("p.identity")}</h2>
        </div>
        <div className="prop-kv-list">
          {el.level ? renderCopyRow("id-level", t("p.level"), el.level) : null}
          {el.top_level ? renderCopyRow("id-top", t("p.topLevel"), el.top_level) : null}
          {catText ? renderCopyRow("id-cat", t("p.category"), catText) : null}
          {el.type_name ? renderCopyRow("id-type", t("p.type"), el.type_name) : null}
          {el.family_name ? renderCopyRow("id-fam", t("p.family"), el.family_name) : null}
          {el.material ? renderCopyRow("id-mat", t("p.material"), el.material) : null}
          {disciplineText ? renderCopyRow("id-disc", t("p.discipline"), disciplineText) : null}
          {el.system_type ? renderCopyRow("id-sys", t("p.system"), el.system_type) : null}
          {el.hosting ? renderCopyRow("id-host", t("p.hosting"), el.hosting) : null}
          {hostKey ? (
            <div className="prop-kv-row">
              <span className="prop-k">{t("p.host")}</span>
              <button
                type="button"
                className="prop-link-btn mono"
                onClick={() => onFocusElement(hostKey)}
              >
                {elMap.get(hostKey)?.name || hostKey}
              </button>
            </div>
          ) : null}
          {diffText ? renderCopyRow("id-diff", t("p.diffStatus"), diffText) : null}
          {ifcGuid ? renderCopyRow("id-ifc", t("p.ifcGuid"), ifcGuid, { mono: true }) : null}
          {revitUid ? renderCopyRow("id-rvt", t("p.revitUid"), revitUid, { mono: true }) : null}
          {renderCopyRow("id-sk", t("p.syncKey"), el.sync_key, { mono: true })}
        </div>
      </section>

      {/* Dimensions & Quantities */}
      {dimRows.length > 0 || qtoGroups.length > 0 ? (
        <section className="card">
          <div className="card-head">
            <h2>{t("p.dimensions")}</h2>
          </div>
          {dimRows.length > 0 ? (
            <div className="prop-kv-list">
              {dimRows.map((d, idx) =>
                renderCopyRow(`dim-${idx}`, d.label, d.value, { mono: true, copyText: d.copyRaw })
              )}
            </div>
          ) : null}
          {qtoGroups.map((grp) => {
            const gid = `qto:${grp.name}`;
            const closed = Boolean(collapsedGroups[gid]);
            return (
              <div key={gid} className="prop-subgroup">
                <button
                  type="button"
                  className="prop-subhead"
                  aria-expanded={!closed}
                  onClick={() => toggleGroup(gid)}
                >
                  {closed ? <ChevronRight size={13} /> : <ChevronDown size={13} />}
                  <span className="ellipsis">{grp.name}</span>
                  <span className="muted num">{grp.items.length}</span>
                </button>
                {!closed ? (
                  <div className="prop-kv-list">
                    {grp.items.map((it) =>
                      renderCopyRow(`${gid}:${it.key}`, it.key, it.value, { mono: true })
                    )}
                  </div>
                ) : null}
              </div>
            );
          })}
        </section>
      ) : null}

      {/* Parameters & Property Sets */}
      {totalParamsCount > 0 ? (
        <section className="card">
          {totalParamsCount > 8 ? (
            <div className="prop-filter">
              <Search size={13} aria-hidden="true" />
              <input
                className="input"
                type="text"
                value={paramFilter}
                placeholder={t("p.paramsFilter")}
                aria-label={t("p.paramsFilter")}
                onChange={(e) => setParamFilter(e.target.value)}
              />
              {paramFilter ? (
                <button
                  type="button"
                  className="icon-btn sm prop-filter-clear"
                  aria-label={t("search.clear")}
                  onClick={() => setParamFilter("")}
                >
                  <X size={12} />
                </button>
              ) : null}
            </div>
          ) : null}

          {!anyFilteredParam ? (
            <p className="muted">{t("p.paramsEmpty", { query: paramFilter.trim() })}</p>
          ) : null}

          {filteredPsets.map((grp) => {
            const gid = `pset:${grp.name}`;
            const closed = !filterQ && Boolean(collapsedGroups[gid]);
            return (
              <div key={gid} className="prop-subgroup">
                <button
                  type="button"
                  className="prop-subhead"
                  aria-expanded={!closed}
                  onClick={() => toggleGroup(gid)}
                >
                  {closed ? <ChevronRight size={13} /> : <ChevronDown size={13} />}
                  <span className="ellipsis">{grp.name}</span>
                  <span className="muted num">{grp.items.length}</span>
                </button>
                {!closed ? (
                  <div className="prop-kv-list">
                    {grp.items.map((it) =>
                      renderCopyRow(`${gid}:${it.key}`, it.key, it.value)
                    )}
                  </div>
                ) : null}
              </div>
            );
          })}

          {filteredInst.length > 0 ? (
            <div className="prop-subgroup">
              <button
                type="button"
                className="prop-subhead"
                aria-expanded={!(!filterQ && Boolean(collapsedGroups["inst"]))}
                onClick={() => toggleGroup("inst")}
              >
                {!filterQ && collapsedGroups["inst"] ? (
                  <ChevronRight size={13} />
                ) : (
                  <ChevronDown size={13} />
                )}
                <span className="ellipsis">{t("p.instanceParams")}</span>
                <span className="muted num">{filteredInst.length}</span>
              </button>
              {filterQ || !collapsedGroups["inst"] ? (
                <div className="prop-kv-list">
                  {filteredInst.map((it) =>
                    renderCopyRow(`inst:${it.key}`, it.key, it.value)
                  )}
                </div>
              ) : null}
            </div>
          ) : null}

          {filteredType.length > 0 ? (
            <div className="prop-subgroup">
              <button
                type="button"
                className="prop-subhead"
                aria-expanded={!(!filterQ && Boolean(collapsedGroups["type"]))}
                onClick={() => toggleGroup("type")}
              >
                {!filterQ && collapsedGroups["type"] ? (
                  <ChevronRight size={13} />
                ) : (
                  <ChevronDown size={13} />
                )}
                <span className="ellipsis">{t("p.typeParams")}</span>
                <span className="muted num">{filteredType.length}</span>
              </button>
              {filterQ || !collapsedGroups["type"] ? (
                <div className="prop-kv-list">
                  {filteredType.map((it) =>
                    renderCopyRow(`type:${it.key}`, it.key, it.value)
                  )}
                </div>
              ) : null}
            </div>
          ) : null}
        </section>
      ) : null}

      {/* Compound Layers */}
      {layers.length > 0 ? (
        <section className="card">
          <div className="card-head">
            <h2>{t("p.layers")}</h2>
            <span className="muted num">{layers.length}</span>
          </div>
          <div className="prop-layer-list">
            {layers.map((lay, i) => (
              <div key={i} className="prop-layer-row">
                <span className="swatch" style={{ background: swatchCss(lay.color_rgb) }} />
                {lay.function ? <span className="prop-layer-fn mono">{lay.function}</span> : null}
                <span className="ellipsis">{lay.material || "—"}</span>
                {typeof lay.thickness_mm === "number" ? (
                  <span className="mono num muted">
                    {formatNumber(lay.thickness_mm, 1)} {t("p.unit.mm")}
                  </span>
                ) : null}
              </div>
            ))}
          </div>
        </section>
      ) : null}

      {/* MEP Connectors */}
      {connectors.length > 0 ? (
        <section className="card">
          <div className="card-head">
            <h2>{t("p.connectors")}</h2>
            <span className="muted num">{connectors.length}</span>
          </div>
          <div className="prop-conn-list">
            {connectors.map((c, i) => {
              const specs: string[] = [];
              if (c.diameter_mm) specs.push(`Ø${Math.round(c.diameter_mm)} ${t("p.unit.mm")}`);
              if (c.width_mm) specs.push(`${Math.round(c.width_mm)}×${Math.round(c.height_mm || 0)} ${t("p.unit.mm")}`);
              if (c.voltage) specs.push(`${Math.round(c.voltage)}V`);
              if (c.load_va) specs.push(`${Math.round(c.load_va)}VA`);
              if (c.flow_direction) specs.push(c.flow_direction);
              const targetKey = c.connected_to || "";
              const canJump = Boolean(targetKey && elMap.has(targetKey));
              return (
                <div key={c.id || i} className="prop-conn-row">
                  <div className="prop-conn-top">
                    <span className="swatch" style={{ background: swatchCss(c.color_rgb) }} />
                    <span className="mono">{c.id || `port_${i + 1}`}</span>
                    {c.domain ? <span className="muted">{c.domain}</span> : null}
                    {specs.length > 0 ? <span className="muted mono">{specs.join(", ")}</span> : null}
                  </div>
                  <div className="prop-conn-peer">
                    {canJump ? (
                      <button
                        type="button"
                        className="prop-link-btn mono"
                        onClick={() => onFocusElement(targetKey)}
                      >
                        → {elMap.get(targetKey)?.name || targetKey}
                      </button>
                    ) : targetKey ? (
                      <span className="mono muted">→ {targetKey}</span>
                    ) : (
                      <span className="muted">{t("p.connOpen")}</span>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </section>
      ) : null}

      {/* Nested Children */}
      {nested.length > 0 ? (
        <section className="card">
          <div className="card-head">
            <h2>{t("p.nested")}</h2>
            <span className="muted num">{nested.length}</span>
          </div>
          <div className="prop-conn-list">
            {nested.map((nc, i) => {
              const label = [nc.family_name, nc.type_name].filter(Boolean).join(" : ");
              const canJump = Boolean(nc.sync_key && elMap.has(nc.sync_key));
              const paramsStr = Object.entries(nc.params || {})
                .map(([k, v]) => `${k}=${formatParamValue(v)}`)
                .join(", ");
              return (
                <div key={i} className="prop-conn-row">
                  <div className="prop-conn-top">
                    {canJump ? (
                      <button
                        type="button"
                        className="prop-link-btn"
                        onClick={() => onFocusElement(nc.sync_key!)}
                      >
                        {label}
                      </button>
                    ) : (
                      <span>{label}</span>
                    )}
                    {nc.shared ? <span className="prop-badge">{t("p.shared")}</span> : null}
                  </div>
                  {paramsStr ? <div className="muted mono prop-conn-peer">{paramsStr}</div> : null}
                </div>
              );
            })}
          </div>
        </section>
      ) : null}

      {/* Annotations */}
      {annotations.length > 0 ? (
        <section className="card">
          <div className="card-head">
            <h2>{t("p.annotations")}</h2>
            <span className="muted num">{annotations.length}</span>
          </div>
          <div className="prop-ann-list">
            {annotations.map((ann, i) => (
              <div
                key={i}
                className={`prop-ann-row status-${ann.status === "fail" ? "fail" : "warn"}`}
              >
                <div className="prop-ann-head mono">
                  {[ann.status, ann.domain, ann.filter].filter(Boolean).join(" / ")}
                </div>
                {ann.message ? <div className="prop-ann-msg">{ann.message}</div> : null}
              </div>
            ))}
          </div>
        </section>
      ) : null}
    </div>
  );
}
