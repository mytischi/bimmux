import { useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import {
  BookmarkPlus,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Eye,
  EyeOff,
  FileCode2,
  FolderOpen,
  Maximize2,
  Minimize2,
  MoreHorizontal,
  Pencil,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import type {
  BreakdownBucket,
  MetricHistorySample,
  MetricResult,
  MetricsReport,
  ProjectTabSummary,
  UserPresetInfo,
} from "../types";
import { Sparkline } from "./AsciiMascot";
import { getLang, metricLabel, t, useI18n } from "../i18n";
import { cleanPath, Dropdown, Field, Segmented, useDismiss } from "./ui";

interface Props {
  project: ProjectTabSummary;
  metrics: MetricsReport | null;
  history: MetricHistorySample[];
  dashboard: Record<string, unknown>;
  userPresets?: UserPresetInfo[];
  metricsUpdatedAt?: number;
  readOnly: boolean;
  activeHighlightId: string | null;
  onIsolateElements: (id: string, keys: string[], ghostRest?: boolean) => void;
  onSaveDashboard: (nextDashboard: Record<string, unknown>) => Promise<void>;
  onReloadDashboard?: () => Promise<void>;
  onSaveUserPreset?: (slug: string, title: string, mode: "own" | "effective") => Promise<void>;
  onOpenDashboardFile?: (target: "file" | "folder" | "presets") => Promise<void>;
  onChangeMetricsScope?: (sourceId: string | null) => Promise<void>;
}

const builtinPresets = () => [
  { id: "iso-9836", label: "ISO 9836 / IPMS" },
  { id: "envelope", label: t("m.presetEnvelope") },
  { id: "volumes", label: t("m.presetVolumes") },
  { id: "qa", label: t("m.presetQa") },
];

const asOptions = (ids: string[]) => ids.map((id) => ({ id, label: id }));
const AGGREGATES = asOptions(["sum", "count", "avg", "max", "min", "distinct"]);
const PARAM_OPTION = { id: "__param__", label: "param:…" };
const QUANTITIES = [
  ...asOptions([
    "area_plan",
    "area_elevation_gross",
    "area_elevation_net",
    "area_surface",
    "opening_area",
    "volume",
    "length",
    "height",
    "count",
  ]),
  PARAM_OPTION,
];
const GROUPINGS = [
  { id: "storey", label: "storey" },
  { id: "source", label: "source" },
  { id: "type_name", label: "type" },
  ...asOptions(["kind", "class", "category"]),
  PARAM_OPTION,
  { id: "", label: "none" },
];

/** Breakdowns by type or kind can run long; the hero shows this many before "Show all". */
const BREAKDOWN_PREVIEW = 6;

function slugifyPreset(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 48);
}

function formatMatcherVal(v: unknown): string {
  if (typeof v === "string") return v;
  if (Array.isArray(v)) return v.map((x) => String(x)).join(", ");
  return "";
}

function parseMatcherVal(raw: string): string | string[] {
  const parts = raw
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  return parts.length <= 1 ? parts[0] || "" : parts;
}

export function MetricsPanel({
  project,
  metrics,
  history,
  dashboard,
  userPresets = [],
  metricsUpdatedAt = 0,
  readOnly,
  activeHighlightId,
  onIsolateElements,
  onSaveDashboard,
  onReloadDashboard,
  onSaveUserPreset,
  onOpenDashboardFile,
  onChangeMetricsScope,
}: Props) {
  useI18n();
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [builderOpen, setBuilderOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [presetModalOpen, setPresetModalOpen] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [reloading, setReloading] = useState(false);
  const [showAllBars, setShowAllBars] = useState(false);
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({});
  const [unavailOpen, setUnavailOpen] = useState<boolean | null>(null);
  const [hiddenOpen, setHiddenOpen] = useState(false);
  const [presetTitle, setPresetTitle] = useState("");
  const [presetSlug, setPresetSlug] = useState("");
  const [presetMode, setPresetMode] = useState<"own" | "effective">("own");
  const [presetErr, setPresetErr] = useState("");
  const [presetNotice, setPresetNotice] = useState("");

  const menuRef = useRef<HTMLDivElement | null>(null);
  useDismiss(menuOpen, menuRef, () => setMenuOpen(false));

  // Metric Builder form state (shared for add and edit)
  const [mId, setMId] = useState("");
  const [mLabel, setMLabel] = useState("");
  const [mMode, setMMode] = useState<"declarative" | "formula">("declarative");
  const [mAgg, setMAgg] = useState("sum");
  const [mOf, setMOf] = useState("area_plan");
  const [mOfParam, setMOfParam] = useState("");
  const [mName, setMName] = useState("");
  const [mExcludeName, setMExcludeName] = useState("");
  const [mClass, setMClass] = useState("");
  const [mCategory, setMCategory] = useState("");
  const [mKind, setMKind] = useState("");
  const [mParamKey, setMParamKey] = useState("");
  const [mParamVal, setMParamVal] = useState("");
  const [mBy, setMBy] = useState("storey");
  const [mByParam, setMByParam] = useState("");
  const [mCoeffParam, setMCoeffParam] = useState("");
  const [mFormula, setMFormula] = useState("");
  const [mUnit, setMUnit] = useState("m2");
  const [mMin, setMMin] = useState("");
  const [mMax, setMMax] = useState("");
  const [builderErr, setBuilderErr] = useState("");

  void metricsUpdatedAt;

  const customMetrics = ((dashboard?.metrics as Record<string, unknown>) || {}) as Record<
    string,
    Record<string, unknown>
  >;
  const hasOwnMetrics = Object.keys(customMetrics).length > 0;
  const hiddenIds = useMemo(
    () =>
      Array.isArray(dashboard?.hide)
        ? (dashboard.hide as unknown[]).map((x) => String(x).trim()).filter(Boolean)
        : [],
    [dashboard?.hide]
  );
  const wideIdSet = useMemo(() => {
    const out = new Set<string>();
    const rawLayout = Array.isArray(dashboard?.layout) ? dashboard.layout : [];
    for (const item of rawLayout) {
      if (!item || typeof item !== "object") continue;
      const rec = item as Record<string, unknown>;
      const tile = String(rec.tile || "").trim();
      const size = String(rec.size || "").trim().toLowerCase();
      if (tile && (size === "wide" || size === "hero" || size === "lg" || size === "full")) {
        out.add(tile);
      }
    }
    return out;
  }, [dashboard?.layout]);

  const toggleWideTile = async (id: string) => {
    if (readOnly) return;
    const rawLayout = Array.isArray(dashboard?.layout)
      ? (dashboard.layout as Array<Record<string, unknown>>)
      : [];
    const filtered = rawLayout.filter((item) => String(item?.tile || "").trim() !== id);
    const nextLayout = wideIdSet.has(id)
      ? filtered
      : [...filtered, { tile: id, size: "wide" }];
    setSaving(true);
    try {
      await onSaveDashboard({
        ...dashboard,
        schema: "bimmux.dashboard/1",
        layout: nextLayout,
      });
    } finally {
      setSaving(false);
    }
  };

  const presetOptions = useMemo(() => {
    const opts: Array<{
      id: string;
      label: string;
      hint?: string;
      section?: string;
      disabled?: boolean;
      title?: string;
    }> = [];
    for (const b of builtinPresets()) {
      opts.push({ id: b.id, label: b.label, section: t("m.secBuiltin") });
    }
    for (const u of userPresets) {
      opts.push({
        id: u.ref,
        label: u.title,
        hint: u.error ? "ERR" : String(u.count),
        section: t("m.secUser"),
        disabled: Boolean(u.error),
        title: u.error ? `${u.path}\n${u.error}` : u.path,
      });
    }
    if (hasOwnMetrics || project.preset === "none") {
      opts.push({
        id: "none",
        label: t("m.presetNone"),
        section: t("m.secProject"),
      });
    }
    return opts;
  }, [userPresets, hasOwnMetrics, project.preset]);

  const copyCommand = async (m: MetricResult) => {
    if (!m.cli_command) return;
    try {
      await navigator.clipboard.writeText(m.cli_command);
      setCopiedId(m.id);
      window.setTimeout(() => setCopiedId((cur) => (cur === m.id ? null : cur)), 1400);
    } catch {
      // ignore
    }
  };

  const changePreset = async (preset: string) => {
    if (readOnly) return;
    setSaving(true);
    try {
      await onSaveDashboard({ ...dashboard, schema: "bimmux.dashboard/1", preset });
    } finally {
      setSaving(false);
    }
  };

  const changeStoryHeight = async (val: string) => {
    if (readOnly) return;
    const num = Number(val);
    if (!Number.isFinite(num) || num < 1500 || num > 12000) return;
    setSaving(true);
    try {
      await onSaveDashboard({ ...dashboard, schema: "bimmux.dashboard/1", story_height_mm: num });
    } finally {
      setSaving(false);
    }
  };

  const resetBuilderForm = () => {
    setEditingId(null);
    setMId("");
    setMLabel("");
    setMMode("declarative");
    setMAgg("sum");
    setMOf("area_plan");
    setMOfParam("");
    setMName("");
    setMExcludeName("");
    setMClass("");
    setMCategory("");
    setMKind("");
    setMParamKey("");
    setMParamVal("");
    setMBy("storey");
    setMByParam("");
    setMCoeffParam("");
    setMFormula("");
    setMUnit("m2");
    setMMin("");
    setMMax("");
    setBuilderErr("");
  };

  const openEditMetric = (id: string) => {
    const spec = customMetrics[id];
    if (!spec) return;
    resetBuilderForm();
    setEditingId(id);
    setMId(id);
    setMLabel(String(spec.label || id));
    setMUnit(String(spec.unit || ""));
    if (typeof spec.formula === "string" && spec.formula.trim()) {
      setMMode("formula");
      setMFormula(spec.formula);
    } else {
      setMMode("declarative");
      setMAgg(String(spec.agg || "sum"));
      const ofRaw = Array.isArray(spec.of) ? spec.of[0] : spec.of;
      const ofVal = String(ofRaw || "area_plan");
      if (ofVal.startsWith("param:")) {
        setMOf("__param__");
        setMOfParam(ofVal.slice("param:".length));
      } else {
        setMOf(ofVal);
      }
      const byVal = String(spec.by || "");
      if (byVal.startsWith("param:")) {
        setMBy("__param__");
        setMByParam(byVal.slice("param:".length));
      } else {
        setMBy(byVal);
      }
      const w = (spec.where as Record<string, unknown> | undefined) || {};
      setMName(formatMatcherVal(w.name));
      setMKind(formatMatcherVal(w.kind));
      setMCategory(formatMatcherVal(w.category));
      setMClass(formatMatcherVal(w.class));
      const pObj = w.params as Record<string, unknown> | undefined;
      if (pObj && typeof pObj === "object") {
        const firstKey = Object.keys(pObj)[0];
        if (firstKey) {
          setMParamKey(firstKey);
          setMParamVal(formatMatcherVal(pObj[firstKey]));
        }
      }
      const notVal = w.not ?? w.exclude;
      if (Array.isArray(notVal)) {
        const names = notVal
          .map((item) => (item && typeof item === "object" ? formatMatcherVal((item as Record<string, unknown>).name) : ""))
          .filter(Boolean);
        setMExcludeName(names.join(", "));
      } else if (notVal && typeof notVal === "object") {
        setMExcludeName(formatMatcherVal((notVal as Record<string, unknown>).name));
      }
      if (typeof spec.coeff_param === "string") setMCoeffParam(spec.coeff_param);
    }
    if (typeof spec.min === "number") setMMin(String(spec.min));
    if (typeof spec.max === "number") setMMax(String(spec.max));
    setPresetModalOpen(false);
    setBuilderOpen(true);
  };

  const saveCustomMetric = async () => {
    const cleanId = (editingId || mId).trim().toLowerCase().replace(/[^a-z0-9_.]/g, "_");
    if (!cleanId) {
      setBuilderErr(t("mb.errId"));
      return;
    }
    const spec: Record<string, unknown> = {
      label: mLabel.trim() || cleanId,
      unit: mUnit.trim(),
    };
    if (mMode === "formula") {
      if (!mFormula.trim()) {
        setBuilderErr(t("mb.errFormula"));
        return;
      }
      spec.formula = mFormula.trim();
    } else {
      spec.agg = mAgg;
      if (mOf === "__param__") {
        if (!mOfParam.trim()) {
          setBuilderErr(t("mb.errParam"));
          return;
        }
        spec.of = `param:${mOfParam.trim()}`;
      } else {
        spec.of = mOf;
      }
      const where: Record<string, unknown> = {};
      if (mName.trim()) where.name = parseMatcherVal(mName);
      if (mClass.trim()) where.class = parseMatcherVal(mClass);
      if (mCategory.trim()) where.category = parseMatcherVal(mCategory);
      if (mKind.trim()) where.kind = parseMatcherVal(mKind);
      if (mParamKey.trim() && mParamVal.trim()) {
        where.params = { [mParamKey.trim()]: parseMatcherVal(mParamVal) };
      }
      if (mExcludeName.trim()) {
        const exNames = mExcludeName
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean);
        if (exNames.length === 1) {
          where.not = { name: exNames[0] };
        } else if (exNames.length > 1) {
          where.not = exNames.map((n) => ({ name: n }));
        }
      }
      if (Object.keys(where).length > 0) spec.where = where;
      if (mBy === "__param__") {
        if (mByParam.trim()) spec.by = `param:${mByParam.trim()}`;
      } else if (mBy) {
        spec.by = mBy;
      }
      if (mCoeffParam.trim() && (mAgg === "sum" || mAgg === "avg")) {
        spec.coeff_param = mCoeffParam.trim();
      }
    }
    if (mMin.trim() && Number.isFinite(Number(mMin))) spec.min = Number(mMin);
    if (mMax.trim() && Number.isFinite(Number(mMax))) spec.max = Number(mMax);

    setBuilderErr("");
    setSaving(true);
    try {
      await onSaveDashboard({
        ...dashboard,
        schema: "bimmux.dashboard/1",
        preset: project.preset,
        metrics: { ...customMetrics, [cleanId]: spec },
      });
      resetBuilderForm();
      setBuilderOpen(false);
    } catch (e) {
      setBuilderErr(String(e));
    } finally {
      setSaving(false);
    }
  };

  const deleteCustomMetric = async (id: string) => {
    if (readOnly) return;
    const next = { ...customMetrics };
    delete next[id];
    setSaving(true);
    try {
      await onSaveDashboard({
        ...dashboard,
        schema: "bimmux.dashboard/1",
        metrics: next,
      });
    } finally {
      setSaving(false);
    }
  };

  const hideInheritedMetric = async (id: string) => {
    if (readOnly) return;
    const curHide = Array.isArray(dashboard?.hide)
      ? (dashboard.hide as unknown[]).map((x) => String(x))
      : [];
    if (curHide.includes(id)) return;
    setSaving(true);
    try {
      await onSaveDashboard({
        ...dashboard,
        schema: "bimmux.dashboard/1",
        hide: [...curHide, id],
      });
    } finally {
      setSaving(false);
    }
  };

  const unhideMetric = async (id: string) => {
    if (readOnly) return;
    const nextHide = hiddenIds.filter((x) => x !== id);
    setSaving(true);
    try {
      await onSaveDashboard({
        ...dashboard,
        schema: "bimmux.dashboard/1",
        hide: nextHide,
      });
    } finally {
      setSaving(false);
    }
  };

  const unhideAllMetrics = async () => {
    if (readOnly || hiddenIds.length === 0) return;
    setSaving(true);
    try {
      await onSaveDashboard({
        ...dashboard,
        schema: "bimmux.dashboard/1",
        hide: [],
      });
    } finally {
      setSaving(false);
    }
  };

  const handleManualReload = async () => {
    if (!onReloadDashboard || reloading) return;
    setMenuOpen(false);
    setReloading(true);
    try {
      await onReloadDashboard();
    } finally {
      setReloading(false);
    }
  };

  const handleSavePresetSubmit = async () => {
    if (!onSaveUserPreset) return;
    const cleanSlug = slugifyPreset(presetSlug || presetTitle);
    if (!cleanSlug) {
      setPresetErr("Enter a preset slug (e.g. housing-metrics).");
      return;
    }
    setPresetErr("");
    setSaving(true);
    try {
      await onSaveUserPreset(cleanSlug, presetTitle.trim() || cleanSlug, presetMode);
      setPresetModalOpen(false);
      setPresetTitle("");
      setPresetSlug("");
      setPresetNotice(`${t("m.savedPreset")}: user:${cleanSlug}`);
      window.setTimeout(() => setPresetNotice(""), 2800);
    } catch (e) {
      setPresetErr(String(e));
    } finally {
      setSaving(false);
    }
  };

  const list = metrics?.metrics || [];
  const customIdSet = new Set(Object.keys(customMetrics));
  const { highlights, primaryLedger, builtinLedger, unavailable, hasCustomUnavailable } =
    arrange(list, customIdSet);

  const isUnavailExpanded = unavailOpen ?? hasCustomUnavailable;

  const isolateMetric = (m: MetricResult) => {
    const keys = m.element_keys || [];
    if (keys.length > 0) onIsolateElements(`metric:${m.id}`, keys, true);
  };

  /** Shared tile behaviour: whole surface isolates in 3D, from pointer or keyboard. */
  const tileProps = (m: MetricResult, variant: string) => {
    const clickable = (m.element_keys?.length || 0) > 0;
    const active = activeHighlightId === `metric:${m.id}`;
    return {
      className: [
        "kpi-tile",
        variant,
        `status-${m.status}`,
        clickable ? "clickable" : "",
        active ? "selected" : "",
      ]
        .filter(Boolean)
        .join(" "),
      title: describe(m),
      ...(clickable
        ? {
            role: "button",
            tabIndex: 0,
            "aria-pressed": active,
            onClick: () => isolateMetric(m),
            onKeyDown: (e: KeyboardEvent) => {
              if (e.target !== e.currentTarget || (e.key !== "Enter" && e.key !== " ")) return;
              e.preventDefault();
              isolateMetric(m);
            },
          }
        : {}),
    };
  };

  const actions = (m: MetricResult, allowResize = false): ReactNode => {
    const isCustom = Boolean(customMetrics[m.id]);
    const canHide = !isCustom && !readOnly;
    const canResize = allowResize && !readOnly;
    const isWide = wideIdSet.has(m.id);
    if (!m.cli_command && !(isCustom && !readOnly) && !canHide && !canResize) return null;
    return (
      <span className="kpi-actions" onClick={(e) => e.stopPropagation()}>
        {canResize ? (
          <button
            type="button"
            className="icon-btn sm"
            title={isWide ? t("m.makeCompact") : t("m.makeWide")}
            aria-label={isWide ? t("m.makeCompact") : t("m.makeWide")}
            onClick={() => toggleWideTile(m.id)}
          >
            {isWide ? <Minimize2 size={12} /> : <Maximize2 size={12} />}
          </button>
        ) : null}
        {m.cli_command ? (
          <button
            type="button"
            className="icon-btn sm"
            title={t("m.copyHint")}
            aria-label={t("m.copyNamed", { name: metricLabel(m.label) })}
            onClick={() => copyCommand(m)}
          >
            {copiedId === m.id ? <Check size={13} /> : <Copy size={13} />}
          </button>
        ) : null}
        {isCustom && !readOnly ? (
          <button
            type="button"
            className="icon-btn sm"
            title={t("m.edit")}
            aria-label={t("m.editNamed", { name: m.label })}
            onClick={() => openEditMetric(m.id)}
          >
            <Pencil size={13} />
          </button>
        ) : null}
        {isCustom && !readOnly ? (
          <button
            type="button"
            className="icon-btn sm danger"
            title={t("m.remove")}
            aria-label={t("m.removeNamed", { name: m.label })}
            onClick={() => deleteCustomMetric(m.id)}
          >
            <Trash2 size={13} />
          </button>
        ) : canHide ? (
          <button
            type="button"
            className="icon-btn sm"
            title={t("m.hide")}
            aria-label={t("m.hideNamed", { name: metricLabel(m.label) })}
            onClick={() => hideInheritedMetric(m.id)}
          >
            <EyeOff size={13} />
          </button>
        ) : null}
      </span>
    );
  };

  const trend = (id: string) =>
    history
      .map((h) => h.values[id])
      .filter((v): v is number => typeof v === "number" && Number.isFinite(v));

  const toggleBreakdown = (id: string) => {
    setExpandedIds((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const renderBreakdownBars = (m: MetricResult, maxPreview = BREAKDOWN_PREVIEW) => {
    const bList = sortBuckets(m.breakdown || []);
    if (bList.length === 0) return null;
    const isWide = wideIdSet.has(m.id);
    const shown = isWide && !showAllBars ? bList.slice(0, maxPreview) : bList;
    const mMaxVal = Math.max(0.01, ...bList.map((b) => Math.abs(b.value)));
    const picked = Boolean(activeHighlightId?.startsWith(`bd:${m.id}:`));
    const u = prettyUnit(m.unit);
    return (
      <div className={`bars ${picked ? "has-pick" : ""}`}>
        {shown.map((b) => {
          const bid = `bd:${m.id}:${b.key}`;
          const keys = b.element_keys || [];
          return (
            <button
              key={b.key}
              type="button"
              className={`bd-row ${activeHighlightId === bid ? "selected" : ""}`}
              disabled={keys.length === 0}
              aria-pressed={activeHighlightId === bid}
              title={keys.length > 0 ? t("m.showIn3d", { name: b.key, n: keys.length }) : b.key}
              onClick={() => onIsolateElements(bid, keys, true)}
            >
              <span className="bd-key">{b.key}</span>
              <span className="bd-track">
                <span
                  className="bd-fill"
                  style={{ width: `${((Math.abs(b.value) / mMaxVal) * 100).toFixed(1)}%` }}
                />
              </span>
              <span className="bd-val num">
                {formatNum(b.value)}
                {u ? ` ${u}` : ""}
              </span>
            </button>
          );
        })}
        {isWide && bList.length > maxPreview ? (
          <button
            type="button"
            className="bars-more"
            onClick={() => setShowAllBars((v) => !v)}
          >
            {showAllBars ? t("m.showFewer") : t("m.showAll", { n: bList.length })}
          </button>
        ) : null}
      </div>
    );
  };

  const renderLedgerRow = (m: MetricResult) => {
    const hasBd =
      (m.breakdown?.length || 0) > 1 ||
      (Boolean(customMetrics[m.id]) && (m.breakdown?.length || 0) > 0);
    const isExp = Boolean(expandedIds[m.id]);
    return (
      <div key={m.id} className="ledger-item">
        <div {...tileProps(m, "ledger-row")}>
          {hasBd ? (
            <button
              type="button"
              className={`bd-toggle ${isExp ? "open" : ""}`}
              title={isExp ? t("m.hideBreakdown") : t("m.showBreakdown", { n: m.breakdown!.length })}
              aria-expanded={isExp}
              onClick={(e) => {
                e.stopPropagation();
                toggleBreakdown(m.id);
              }}
            >
              {isExp ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
            </button>
          ) : null}
          <span className="ledger-label">{metricLabel(m.label)}</span>
          {actions(m)}
          <Footnote m={m} />
          <Figure m={m} />
        </div>
        {isExp && hasBd ? <div className="ledger-bars">{renderBreakdownBars(m)}</div> : null}
      </div>
    );
  };

  const activePresetLabel =
    presetOptions.find((o) => o.id === project.preset)?.label || project.preset;

  return (
    <div className="panel-body">
      <div className="toolbar">
        <Dropdown
          label={t("m.preset")}
          value={project.preset}
          options={presetOptions}
          disabled={readOnly || saving}
          onChange={changePreset}
        />
        {!readOnly ? (
          <div className="metrics-toolbar-actions" ref={menuRef}>
            <button
              type="button"
              className={`icon-btn ${builderOpen ? "active" : ""}`}
              aria-expanded={builderOpen}
              aria-label={builderOpen ? t("common.cancel") : t("m.add")}
              onClick={() => {
                if (builderOpen) {
                  setBuilderOpen(false);
                  resetBuilderForm();
                } else {
                  resetBuilderForm();
                  setPresetModalOpen(false);
                  setBuilderOpen(true);
                }
              }}
              title={builderOpen ? t("common.cancel") : t("m.addHint")}
            >
              {builderOpen ? <X size={15} /> : <Plus size={15} />}
            </button>
            <button
              type="button"
              className={`icon-btn ${menuOpen ? "active" : ""}`}
              aria-expanded={menuOpen}
              aria-label={t("m.menuMore")}
              title={t("m.menuMore")}
              onClick={() => setMenuOpen((v) => !v)}
            >
              <MoreHorizontal size={15} />
            </button>
            {menuOpen ? (
              <div className="popover menu metrics-menu-pop" role="menu">
                {onReloadDashboard ? (
                  <button type="button" role="menuitem" onClick={handleManualReload}>
                    <RefreshCw size={13} />
                    <span>{t("m.reload")}</span>
                  </button>
                ) : null}
                {onSaveUserPreset ? (
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setMenuOpen(false);
                      setBuilderOpen(false);
                      setPresetTitle(project.name || "");
                      setPresetSlug(slugifyPreset(project.name || "custom"));
                      setPresetMode(hasOwnMetrics ? "own" : "effective");
                      setPresetErr("");
                      setPresetModalOpen(true);
                    }}
                  >
                    <BookmarkPlus size={13} />
                    <span>{t("m.savePreset")}</span>
                  </button>
                ) : null}
                {onOpenDashboardFile ? (
                  <>
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setMenuOpen(false);
                        onOpenDashboardFile("file").catch(() => {});
                      }}
                    >
                      <FileCode2 size={13} />
                      <span>{t("m.openYaml")}</span>
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setMenuOpen(false);
                        onOpenDashboardFile("folder").catch(() => {});
                      }}
                    >
                      <FolderOpen size={13} />
                      <span>{t("m.openFolder")}</span>
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setMenuOpen(false);
                        onOpenDashboardFile("presets").catch(() => {});
                      }}
                    >
                      <FolderOpen size={13} />
                      <span>{t("m.openPresetsDir")}</span>
                    </button>
                  </>
                ) : null}
              </div>
            ) : null}
          </div>
        ) : null}
      </div>

      {presetNotice ? (
        <div className="note" role="status">
          {presetNotice}
        </div>
      ) : null}

      {(project.sources?.length ?? 0) > 1 && onChangeMetricsScope ? (
        <div className="metrics-scope-row">
          <span className="muted">{t("m.scope")}</span>
          <Dropdown
            variant="field"
            label={t("m.scope")}
            value={project.metrics_source_id || ""}
            disabled={readOnly || saving}
            options={[
              { id: "", label: t("m.scopeAll") },
              ...(project.sources || []).map((s) => ({ id: s.id, label: s.label })),
            ]}
            onChange={async (val) => {
              setSaving(true);
              try {
                await onChangeMetricsScope(val || null);
              } finally {
                setSaving(false);
              }
            }}
          />
        </div>
      ) : null}

      {/* Save as local preset form */}
      {presetModalOpen && !readOnly ? (
        <section className="card form-card">
          <div className="card-head">
            <h2>{t("m.savePresetTitle")}</h2>
            <button
              type="button"
              className="icon-btn sm"
              onClick={() => setPresetModalOpen(false)}
              aria-label={t("common.cancel")}
            >
              <X size={14} />
            </button>
          </div>
          <div className="form-grid-2">
            <Field label={t("m.savePresetName")}>
              <input
                className="input"
                placeholder="Housing summary"
                value={presetTitle}
                onChange={(e) => {
                  setPresetTitle(e.target.value);
                  if (!presetSlug) setPresetSlug(slugifyPreset(e.target.value));
                }}
              />
            </Field>
            <Field label={t("m.savePresetSlug")}>
              <input
                className="input mono"
                placeholder="housing-summary"
                value={presetSlug}
                onChange={(e) => setPresetSlug(e.target.value)}
              />
            </Field>
          </div>
          <Segmented
            label={t("m.savePresetTitle")}
            value={presetMode}
            onChange={setPresetMode}
            options={[
              { id: "own", label: t("m.savePresetModeOwn") },
              { id: "effective", label: t("m.savePresetModeEff") },
            ]}
          />
          {presetErr ? (
            <div className="note note-fail" role="alert">
              {presetErr}
            </div>
          ) : null}
          <div className="card-foot">
            <span className="muted mono">
              user:{slugifyPreset(presetSlug || presetTitle) || "custom"}
            </span>
            <button
              type="button"
              className="btn solid"
              disabled={saving}
              onClick={handleSavePresetSubmit}
            >
              {t("m.savePresetBtn")}
            </button>
          </div>
        </section>
      ) : null}

      {/* SketchUp massing has no storeys of its own, so GFA needs a slice height */}
      {project.source_kind === "sketchup" && !readOnly ? (
        <label className="slice-row" title={t("m.storeyHint")}>
          <span>{t("m.storey")}</span>
          <span className="slice-input">
            <input
              key={project.story_height_mm}
              type="number"
              min={1500}
              max={12000}
              step={100}
              defaultValue={project.story_height_mm}
              onBlur={(e) => {
                if (Number(e.target.value) !== project.story_height_mm)
                  changeStoryHeight(e.target.value);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") e.currentTarget.blur();
              }}
              className="input num"
            />
            <span className="muted">{t("m.mm")}</span>
          </span>
        </label>
      ) : null}

      {/* Inline custom metric builder (add OR edit, writes .bimmux/dashboard.yaml only) */}
      {builderOpen && !readOnly ? (
        <section className="card form-card">
          <div className="card-head">
            <h2>{editingId ? t("mb.editTitle") : t("mb.title")}</h2>
            <Segmented
              label={t("mb.definition")}
              value={mMode}
              onChange={setMMode}
              options={[
                { id: "declarative", label: t("mb.query") },
                { id: "formula", label: t("mb.formula") },
              ]}
            />
          </div>

          <div className="form-grid-2">
            <Field label={t("mb.id")}>
              <input
                className="input mono"
                placeholder="usable_ratio"
                disabled={Boolean(editingId)}
                value={mId}
                onChange={(e) => setMId(e.target.value)}
              />
            </Field>
            <Field label={t("mb.label")}>
              <input
                className="input"
                placeholder={t("mb.labelPh")}
                value={mLabel}
                onChange={(e) => setMLabel(e.target.value)}
              />
            </Field>
          </div>

          {mMode === "declarative" ? (
            <>
              <div className="form-grid-3">
                <Field label={t("mb.aggregate")}>
                  <Dropdown
                    variant="field"
                    label={t("mb.aggregate")}
                    value={mAgg}
                    options={AGGREGATES}
                    onChange={setMAgg}
                  />
                </Field>
                <Field label={t("mb.quantity")}>
                  <Dropdown
                    variant="field"
                    label={t("mb.quantity")}
                    value={mOf}
                    options={QUANTITIES}
                    onChange={setMOf}
                  />
                </Field>
                <Field label={t("mb.groupBy")}>
                  <Dropdown
                    variant="field"
                    label={t("mb.groupBy")}
                    value={mBy}
                    options={GROUPINGS}
                    onChange={setMBy}
                  />
                </Field>
              </div>
              {mOf === "__param__" || mBy === "__param__" ? (
                <div className="form-grid-2">
                  {mOf === "__param__" ? (
                    <Field label={t("mb.quantityParam")}>
                      <input
                        className="input mono"
                        placeholder="Unit_No, Gross_Area"
                        value={mOfParam}
                        onChange={(e) => setMOfParam(e.target.value)}
                      />
                    </Field>
                  ) : (
                    <span />
                  )}
                  {mBy === "__param__" ? (
                    <Field label={t("mb.groupParam")}>
                      <input
                        className="input mono"
                        placeholder="Unit_Type, AreaScheme"
                        value={mByParam}
                        onChange={(e) => setMByParam(e.target.value)}
                      />
                    </Field>
                  ) : null}
                </div>
              ) : null}
              <div className="form-grid-2">
                <Field label={t("mb.whereName")}>
                  <input
                    className="input mono"
                    placeholder="*Gross*, *Office*"
                    value={mName}
                    onChange={(e) => setMName(e.target.value)}
                  />
                </Field>
                <Field label={t("mb.excludeName")}>
                  <input
                    className="input mono"
                    placeholder="*Shaft*, *Void*"
                    value={mExcludeName}
                    onChange={(e) => setMExcludeName(e.target.value)}
                  />
                </Field>
              </div>
              <div className="form-grid-3">
                <Field label={t("mb.whereKind")}>
                  <input
                    className="input mono"
                    placeholder="room, area, mass"
                    value={mKind}
                    onChange={(e) => setMKind(e.target.value)}
                  />
                </Field>
                <Field label={t("mb.whereCategory")}>
                  <input
                    className="input mono"
                    placeholder="OST_Parking"
                    value={mCategory}
                    onChange={(e) => setMCategory(e.target.value)}
                  />
                </Field>
                <Field label={t("mb.whereClass")}>
                  <input
                    className="input mono"
                    placeholder="gfa_slab"
                    value={mClass}
                    onChange={(e) => setMClass(e.target.value)}
                  />
                </Field>
              </div>
              <div className="form-grid-3">
                <Field label={t("mb.whereParam")}>
                  <input
                    className="input mono"
                    placeholder="AreaScheme"
                    value={mParamKey}
                    onChange={(e) => setMParamKey(e.target.value)}
                  />
                </Field>
                <Field label={t("mb.equals")}>
                  <input
                    className="input mono"
                    placeholder="Gross Building"
                    value={mParamVal}
                    onChange={(e) => setMParamVal(e.target.value)}
                  />
                </Field>
                <Field label={t("mb.coeff")}>
                  <input
                    className="input mono"
                    placeholder="Area_Coeff"
                    disabled={mAgg !== "sum" && mAgg !== "avg"}
                    value={mCoeffParam}
                    onChange={(e) => setMCoeffParam(e.target.value)}
                  />
                </Field>
              </div>
            </>
          ) : (
            <Field label={t("mb.formula")}>
              <input
                className="input mono"
                placeholder="100 * glazing_area / facade_area"
                value={mFormula}
                onChange={(e) => setMFormula(e.target.value)}
              />
            </Field>
          )}

          <div className="form-grid-3">
            <Field label={t("mb.unit")}>
              <input
                className="input mono"
                placeholder="m2, %, m3"
                value={mUnit}
                onChange={(e) => setMUnit(e.target.value)}
              />
            </Field>
            <Field label={t("mb.failBelow")}>
              <input
                className="input mono"
                inputMode="decimal"
                placeholder="min"
                value={mMin}
                onChange={(e) => setMMin(e.target.value)}
              />
            </Field>
            <Field label={t("mb.failAbove")}>
              <input
                className="input mono"
                inputMode="decimal"
                placeholder="max"
                value={mMax}
                onChange={(e) => setMMax(e.target.value)}
              />
            </Field>
          </div>

          {builderErr ? (
            <div className="note note-fail" role="alert">
              {builderErr}
            </div>
          ) : null}

          <div className="card-foot">
            <span className="muted">{t("mb.saved")}</span>
            <button type="button" className="btn solid" disabled={saving} onClick={saveCustomMetric}>
              {t("mb.save")}
            </button>
          </div>
        </section>
      ) : null}

      {project.metrics_error ? (
        <div className="note note-fail" role="alert">
          {cleanPath(project.metrics_error)}
        </div>
      ) : null}

      {list.length === 0 && !project.metrics_error ? (
        <p className="empty">{metrics ? t("m.empty") : t("m.measuring")}</p>
      ) : null}

      <div className={`metrics-stale-wrap ${project.metrics_error ? "is-stale" : ""}`}>
        {/* Equal-weight KPI grid (any tile can be manually toggled wide <-> compact) */}
        {highlights.length > 0 ? (
          <>
            <div className={`highlights n-${highlights.length}`}>
              {highlights.map((m) => {
                const hasBd =
                  (m.breakdown?.length || 0) > 1 ||
                  (Boolean(customMetrics[m.id]) && (m.breakdown?.length || 0) > 0);
                const isWide = wideIdSet.has(m.id);
                const isExp = Boolean(expandedIds[m.id]);
                return (
                  <div
                    key={m.id}
                    {...tileProps(m, isWide ? "highlight is-wide" : "highlight")}
                  >
                    <div className="hl-top">
                      <span className="kpi-label">{metricLabel(m.label)}</span>
                      <span className="hl-tools" onClick={(e) => e.stopPropagation()}>
                        {hasBd && !isWide ? (
                          <button
                            type="button"
                            className={`bd-toggle ${isExp ? "open" : ""}`}
                            title={
                              isExp
                                ? t("m.hideBreakdown")
                                : t("m.showBreakdown", { n: m.breakdown!.length })
                            }
                            aria-expanded={isExp}
                            onClick={() => toggleBreakdown(m.id)}
                          >
                            {isExp ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                          </button>
                        ) : null}
                        {actions(m, true)}
                      </span>
                    </div>
                    <div className="hl-mid">
                      <Figure m={m} />
                      <Sparkline values={trend(m.id)} width={isWide ? 104 : undefined} height={isWide ? 30 : undefined} />
                    </div>
                    <Footnote m={m} />
                    {isWide && hasBd ? (
                      <div className="hl-inline-bars" onClick={(e) => e.stopPropagation()}>
                        {renderBreakdownBars(m)}
                      </div>
                    ) : null}
                  </div>
                );
              })}
            </div>
            {highlights
              .filter((m) => !wideIdSet.has(m.id) && expandedIds[m.id] && (m.breakdown?.length || 0) > 0)
              .map((m) => (
                <section key={`bd-card-${m.id}`} className="card bd-expanded-card">
                  <div className="bd-card-head">
                    <span className="kpi-label">{metricLabel(m.label)}</span>
                    <button
                      type="button"
                      className="bd-toggle open"
                      onClick={() => toggleBreakdown(m.id)}
                      aria-label={t("m.hideBreakdownNamed", { name: metricLabel(m.label) })}
                    >
                      <ChevronDown size={13} />
                    </button>
                  </div>
                  {renderBreakdownBars(m)}
                </section>
              ))}
          </>
        ) : null}

        {/* Remaining available metrics */}
        {primaryLedger.length > 0 ? (
          <section className="card ledger">{primaryLedger.map(renderLedgerRow)}</section>
        ) : null}

        {/* Inherited built-in metrics separated cleanly when project/user preset defines its own */}
        {builtinLedger.length > 0 ? (
          <section className="card ledger">
            <div className="metrics-section-head">
              {t("m.builtinSection", { preset: activePresetLabel })}
            </div>
            {builtinLedger.map(renderLedgerRow)}
          </section>
        ) : null}

        {/* Collapsible unavailable metrics with inline diagnostic reasons */}
        {unavailable.length > 0 ? (
          <section className="card ledger">
            <button
              type="button"
              className="metrics-unavail-toggle"
              aria-expanded={isUnavailExpanded}
              onClick={() => setUnavailOpen(!isUnavailExpanded)}
            >
              {isUnavailExpanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
              <span>{t("m.unavailableTitle", { n: unavailable.length })}</span>
            </button>
            {isUnavailExpanded
              ? unavailable.map((m) => (
                  <div key={m.id} className="ledger-item">
                    <div {...tileProps(m, "ledger-row")}>
                      <span className="ledger-label">{metricLabel(m.label)}</span>
                      {actions(m)}
                      <Figure m={m} />
                    </div>
                    <div className="metrics-unavail-reason">{formatUnavailableReason(m)}</div>
                  </div>
                ))
              : null}
          </section>
        ) : null}
        {/* Collapsible hidden metrics with 1-click restore */}
        {hiddenIds.length > 0 && !readOnly ? (
          <section className="card ledger">
            <div className="metrics-hidden-head">
              <button
                type="button"
                className="metrics-unavail-toggle"
                aria-expanded={hiddenOpen}
                onClick={() => setHiddenOpen((v) => !v)}
              >
                {hiddenOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                <span>{t("m.hiddenTitle", { n: hiddenIds.length })}</span>
              </button>
              <button
                type="button"
                className="btn-link metrics-restore-all"
                disabled={saving}
                onClick={unhideAllMetrics}
              >
                {t("m.restoreAll")}
              </button>
            </div>
            {hiddenOpen
              ? hiddenIds.map((hid) => (
                  <div key={hid} className="ledger-item">
                    <div className="kpi-tile ledger-row">
                      <span className="ledger-label mono">{hid}</span>
                      <button
                        type="button"
                        className="icon-btn sm"
                        disabled={saving}
                        title={t("m.showMetric")}
                        aria-label={t("m.showMetricNamed", { name: hid })}
                        onClick={() => unhideMetric(hid)}
                      >
                        <Eye size={13} />
                      </button>
                    </div>
                  </div>
                ))
              : null}
          </section>
        ) : null}
      </div>
    </div>
  );
}

function formatUnavailableReason(m: MetricResult): string {
  switch (m.reason_code) {
    case "no_match":
      return t("m.reasonNoMatch");
    case "no_quantity":
      return t("m.reasonNoQty");
    case "missing_dependency":
      return m.messages?.[0] || t("m.reasonMissingDep");
    case "unknown_identifier":
      return m.messages?.[0] || t("m.reasonUnknownId");
    case "formula_error":
      return t("m.reasonFormulaErr");
    case "exec_disabled":
      return t("m.reasonExecDisabled");
    default:
      return m.messages?.[0] || t("m.na");
  }
}

/** Number with its unit. */
function Figure({ m }: { m: MetricResult }) {
  if (m.value === null) {
    return (
      <span className="figure none" aria-label={t("m.na")}>
        —
      </span>
    );
  }
  const unit = prettyUnit(m.unit);
  return (
    <span className="figure num">
      <span className="fig-val">{formatNum(m.value)}</span>
      {unit ? <span className="fig-unit">{unit}</span> : null}
    </span>
  );
}

/** Second line of a tile: change against the compared project, coverage, or subtle data source caption. */
function Footnote({ m }: { m: MetricResult }) {
  if (m.value === null) return null;
  const srcText = formatSourceCaption(m.source_label);
  let primary: ReactNode = null;
  if (m.delta) {
    const { abs, pct } = m.delta;
    primary = (
      <span className="kpi-note num">
        {abs >= 0 ? "+" : "−"}
        {formatNum(Math.abs(abs))}
        {pct !== null && pct !== undefined ? ` (${pct >= 0 ? "+" : "−"}${Math.abs(pct).toFixed(1)}%)` : ""}
      </span>
    );
  } else if (m.status === "fail") {
    primary = <span className="kpi-note">{t("m.outside")}</span>;
  } else if (m.coverage.measured < m.coverage.eligible) {
    primary = (
      <span className="kpi-note num">
        {t("m.coverage", { n: m.coverage.measured, total: m.coverage.eligible })}
      </span>
    );
  }
  if (!primary && !srcText) return null;
  return (
    <>
      {primary}
      {srcText ? <span className="kpi-source">{srcText}</span> : null}
    </>
  );
}

function formatSourceCaption(raw?: string | null): string {
  if (!raw) return "";
  return raw
    .split(" + ")
    .map((part) => {
      const p = part.trim();
      if (p === "geometry") return t("m.srcGeometry");
      if (p === "storey_envelope_gross") return t("m.srcEnvelopeGross");
      if (p === "storey_envelope_net") return t("m.srcEnvelopeNet");
      return p;
    })
    .join(" / ");
}

const isTally = (m: MetricResult) => m.unit === "count" || m.unit === "els";
const isUserOrWorkspace = (m: MetricResult, customIds: Set<string>) =>
  m.origin?.kind === "workspace" || m.origin?.kind === "user" || customIds.has(m.id);

/**
 * Keep all primary metrics at equal visual weight (no arbitrary auto-hero);
 * separate inherited built-ins into their own section when user/workspace metrics exist,
 * and move unavailable metrics into a collapsible section.
 */
function arrange(list: MetricResult[], customIds: Set<string>) {
  const available = list.filter((m) => m.value !== null);
  const unavailable = list.filter((m) => m.value === null);
  const hasCustomUnavailable = unavailable.some((m) => isUserOrWorkspace(m, customIds));

  const customAvail = available.filter((m) => isUserOrWorkspace(m, customIds));
  const builtinAvail = available.filter((m) => !isUserOrWorkspace(m, customIds));

  if (customAvail.length > 0) {
    return {
      highlights: customAvail,
      primaryLedger: [] as MetricResult[],
      builtinLedger: builtinAvail,
      unavailable,
      hasCustomUnavailable,
    };
  }

  // Built-in preset only: equal-weight KPI tiles for main quantities, ledger for tallies/rest
  const failing = available.filter((m) => m.status === "fail");
  const quantities = available.filter((m) => m.status !== "fail" && !isTally(m));
  const tallies = available.filter((m) => m.status !== "fail" && isTally(m));
  let key = [...failing, ...quantities];
  if (key.length < 2) key = [...key, ...tallies];
  const highlights = key.slice(0, key.length >= 6 ? 6 : key.length);

  const placed = new Set<MetricResult>(highlights);
  const primaryLedger = available.filter((m) => !placed.has(m));
  return {
    highlights,
    primaryLedger,
    builtinLedger: [] as MetricResult[],
    unavailable,
    hasCustomUnavailable,
  };
}

/** Storeys labelled with an elevation, e.g. "2F (+2.4m)", read top-down like a section. */
function sortBuckets(buckets: BreakdownBucket[]): BreakdownBucket[] {
  const elevation = (b: BreakdownBucket) => {
    const hit = b.key.match(/\(([+-]?\d+(?:\.\d+)?)\s*m\)/);
    return hit ? Number(hit[1]) : null;
  };
  if (buckets.some((b) => elevation(b) === null)) return buckets;
  return [...buckets].sort((a, b) => elevation(b)! - elevation(a)!);
}

function describe(m: MetricResult): string {
  const accuracy =
    m.value === null
      ? t("m.accNone")
      : m.tier === "B"
      ? t("m.accEstimated")
      : m.tier === "C"
      ? t("m.accDeclared")
      : t("m.accExact");
  return [
    metricLabel(m.label),
    m.formula_note,
    t("m.describe", {
      accuracy,
      tier: m.tier,
      n: m.coverage.measured,
      total: m.coverage.eligible,
    }),
    ...(m.messages || []),
  ]
    .filter(Boolean)
    .join("\n");
}

function prettyUnit(unit: string): string {
  if (unit === "count" || unit === "els") return "";
  const pretty = unit.replace(/2$/, "²").replace(/3$/, "³");
  return isRu() ? pretty.replace(/^m(?=[²³]?$)/, "м").replace(/^mm$/, "мм") : pretty;
}

const isRu = () => getLang() === "ru";

function formatNum(v: number): string {
  if (isRu()) {
    const whole = Math.abs(v - Math.round(v)) < 1e-4;
    const digits = Math.abs(v) >= 1000 ? 1 : 2;
    return v.toLocaleString("ru-RU", {
      minimumFractionDigits: whole || digits === 1 ? 0 : 2,
      maximumFractionDigits: whole ? 0 : digits,
    });
  }
  if (Math.abs(v) >= 1000) {
    return v.toLocaleString("en-US", { maximumFractionDigits: 1 });
  }
  if (Math.abs(v - Math.round(v)) < 1e-4) {
    return String(Math.round(v));
  }
  return v.toFixed(2);
}
