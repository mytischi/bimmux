import { useEffect, useMemo, useState } from "react";
import { Camera, Download, Lock, MessageSquarePlus, RefreshCw, ShieldAlert, Unlock } from "lucide-react";
import type { ClashRunOptions } from "../api";
import type {
  DrawingsSummary,
  ProjectTabSummary,
  RevitTargetItem,
  SceneElement,
  UntrustedScriptInfo,
} from "../types";
import { readClashReport, readMapCheck, type ClashView } from "../checks";
import { tSplit, useI18n, type MsgKey } from "../i18n";
import { Dropdown, Field, Stat } from "./ui";

const CLASH_PAGE_SIZE = 60;
const DRAWING_DEFECT_PAGE_SIZE = 30;

const VIEW_KIND_KEYS: Record<string, MsgKey> = {
  floor_plan: "c.viewKind.floor_plan",
  ceiling_plan: "c.viewKind.ceiling_plan",
  section: "c.viewKind.section",
  elevation: "c.viewKind.elevation",
  detail: "c.viewKind.detail",
  drafting: "c.viewKind.drafting",
  view_3d: "c.viewKind.view_3d",
  other: "c.viewKind.other",
};

interface ChecksProps {
  project: ProjectTabSummary;
  elements: SceneElement[] | null;
  clashReport: Record<string, unknown> | null;
  mapCheckReport: Record<string, unknown> | null;
  drawings: DrawingsSummary | null;
  untrustedScripts: UntrustedScriptInfo[];
  readOnly: boolean;
  onRunClash: (opts?: ClashRunOptions) => Promise<void>;
  onRunMapCheck: () => Promise<void>;
  onFocusClash: (a: string, b: string) => void;
  onPromoteClashToTicket: (clash: ClashView) => Promise<void>;
  onApproveScript: (scriptId: string) => Promise<void>;
}

export function ChecksPanel({
  project,
  elements,
  clashReport,
  mapCheckReport,
  drawings,
  untrustedScripts,
  readOnly,
  onRunClash,
  onRunMapCheck,
  onFocusClash,
  onPromoteClashToTicket,
  onApproveScript,
}: ChecksProps) {
  const { t } = useI18n();
  const [mapBefore, mapAfter] = tSplit("c.mapIdle", "file");
  const [busyClash, setBusyClash] = useState(false);
  const [busyMap, setBusyMap] = useState(false);
  const [defectLimit, setDefectLimit] = useState(DRAWING_DEFECT_PAGE_SIZE);

  const sources = project.sources || [];
  const isMulti = sources.length > 1;
  const [scope, setScope] = useState<"cross_model" | "all" | "pair">("cross_model");
  const [pairA, setPairA] = useState<string>(sources[0]?.id || "");
  const [pairB, setPairB] = useState<string>(sources[1]?.id || sources[0]?.id || "");
  const [visibleLimit, setVisibleLimit] = useState(CLASH_PAGE_SIZE);

  useEffect(() => {
    if (sources.length > 0 && !sources.some((s) => s.id === pairA)) {
      setPairA(sources[0].id);
    }
    if (sources.length > 1 && !sources.some((s) => s.id === pairB)) {
      setPairB(sources[1].id);
    }
  }, [sources, pairA, pairB]);

  const { summary: clashSum, clashes } = readClashReport(clashReport);
  const mapSum = readMapCheck(mapCheckReport);

  useEffect(() => {
    setVisibleLimit(CLASH_PAGE_SIZE);
  }, [clashReport]);

  useEffect(() => {
    setDefectLimit(DRAWING_DEFECT_PAGE_SIZE);
  }, [drawings]);

  const elMap = useMemo(() => {
    const m = new Map<string, SceneElement>();
    for (const el of elements || []) {
      if (el.sync_key) m.set(el.sync_key, el);
    }
    return m;
  }, [elements]);

  const sourceLabelMap = useMemo(() => {
    const m = new Map<string, string>();
    for (const s of sources) m.set(s.id, s.label);
    return m;
  }, [sources]);

  const formatElementLabel = (key: string) => {
    const el = elMap.get(key);
    if (el?.name) return el.name;
    if (el?.type_name) return el.type_name;
    const sep = key.indexOf("::");
    return sep > 0 ? key.slice(sep + 2) : key;
  };

  const runClashWithScope = async () => {
    setBusyClash(true);
    try {
      if (isMulti) {
        await onRunClash({
          scope,
          ...(scope === "pair" && pairA && pairB ? { pair: [pairA, pairB] } : {}),
        });
      } else {
        await onRunClash();
      }
    } finally {
      setBusyClash(false);
    }
  };

  const shownClashes = clashes.slice(0, visibleLimit);

  // Group clashes by model pair (e.g. "AR × MEP") in multi-source projects
  const groupedClashes = useMemo(() => {
    if (!isMulti) return [{ pairTitle: "", items: shownClashes }];
    const groups = new Map<string, ClashView[]>();
    for (const c of shownClashes) {
      const sa = c.sourceA ? sourceLabelMap.get(c.sourceA) || c.sourceA : "";
      const sb = c.sourceB ? sourceLabelMap.get(c.sourceB) || c.sourceB : "";
      const pairTitle =
        sa && sb ? ([sa, sb].sort((x, y) => x.localeCompare(y)).join(" × ")) : sa || sb || "";
      const list = groups.get(pairTitle) || [];
      list.push(c);
      groups.set(pairTitle, list);
    }
    return Array.from(groups.entries()).map(([pairTitle, items]) => ({ pairTitle, items }));
  }, [isMulti, shownClashes, sourceLabelMap]);

  const blocked = untrustedScripts.filter((u) => !u.trusted);

  return (
    <div className="panel-body">
      {/* SHA-256 workspace trust gate */}
      {blocked.length > 0 ? (
        <section className="card gate" role="alert">
          <div className="gate-head">
            <ShieldAlert size={15} />
            <h2>{t("c.gateTitle")}</h2>
          </div>
          <p className="muted">
            {t("c.gateBody")}
          </p>
          {blocked.map((u) => (
            <div key={u.id} className="gate-item">
              <code className="mono">{u.argv.join(" ")}</code>
              <div className="card-foot">
                <span className="muted mono" title={u.sha256}>
                  sha256 {u.sha256.slice(0, 12)}…
                </span>
                {!readOnly ? (
                  <button type="button" className="btn" onClick={() => onApproveScript(u.id)}>
                    {t("c.approve")}
                  </button>
                ) : null}
              </div>
            </div>
          ))}
        </section>
      ) : null}

      <section className="card">
        <div className="card-head">
          <h2>{t("c.clash")}</h2>
          {clashSum ? (
            <button
              type="button"
              className="icon-btn"
              disabled={busyClash}
              title={t("common.runAgain")}
              aria-label={t("common.runAgain")}
              onClick={runClashWithScope}
            >
              <RefreshCw size={14} className={busyClash ? "spin" : ""} />
            </button>
          ) : (
            <button
              type="button"
              className="btn"
              disabled={busyClash}
              onClick={runClashWithScope}
            >
              {busyClash ? t("common.checking") : t("common.run")}
            </button>
          )}
        </div>

        {isMulti ? (
          <div className="clash-scope-controls">
            <Field label={t("c.scope")}>
              <Dropdown
                variant="field"
                label={t("c.scope")}
                value={scope}
                options={[
                  { id: "cross_model", label: t("c.scopeCross") },
                  { id: "all", label: t("c.scopeAll") },
                  { id: "pair", label: t("c.scopePair") },
                ]}
                onChange={(v) => setScope(v as "cross_model" | "all" | "pair")}
              />
            </Field>
            {scope === "pair" ? (
              <div className="form-grid-2">
                <Field label={t("c.pairA")}>
                  <Dropdown
                    variant="field"
                    label={t("c.pairA")}
                    value={pairA}
                    options={sources.map((s) => ({ id: s.id, label: s.label }))}
                    onChange={setPairA}
                  />
                </Field>
                <Field label={t("c.pairB")}>
                  <Dropdown
                    variant="field"
                    label={t("c.pairB")}
                    value={pairB}
                    options={sources.map((s) => ({ id: s.id, label: s.label }))}
                    onChange={setPairB}
                  />
                </Field>
              </div>
            ) : null}
          </div>
        ) : null}

        {clashSum ? (
          <div className="stats">
            <Stat value={clashSum.total} label={t("c.total")} />
            <Stat
              value={clashSum.errors}
              label={t("c.errors")}
              tone={clashSum.errors ? "fail" : undefined}
            />
            <Stat
              value={clashSum.warnings}
              label={t("c.warnings")}
              tone={clashSum.warnings ? "warn" : undefined}
            />
          </div>
        ) : (
          <p className="muted">{t("c.clashIdle")}</p>
        )}

        {clashes.length > 0 ? (
          <div className="clash-list">
            {groupedClashes.map((grp) => (
              <div key={grp.pairTitle || "__all__"} className="clash-group">
                {grp.pairTitle ? (
                  <div className="clash-group-hdr">
                    <span className="ellipsis">{grp.pairTitle}</span>
                    <span className="num muted">{grp.items.length}</span>
                  </div>
                ) : null}
                {grp.items.map((c) => {
                  const { a, b } = c;
                  const nameA = formatElementLabel(a);
                  const nameB = formatElementLabel(b);
                  return (
                    <div
                      key={c.id}
                      className="clash-row"
                      role="button"
                      tabIndex={0}
                      title={c.message || `${a}\n${b}`}
                      onClick={() => onFocusClash(a, b)}
                      onKeyDown={(e) => {
                        if (e.target !== e.currentTarget || (e.key !== "Enter" && e.key !== " ")) return;
                        e.preventDefault();
                        onFocusClash(a, b);
                      }}
                    >
                      <span className={`dot ${c.severity === "warn" ? "prio-high" : "prio-critical"}`} />
                      <div className="clash-keys">
                        <div className="clash-el-line">
                          <span>{nameA}</span>
                          {nameA !== a ? <span className="clash-raw-key mono">{a}</span> : null}
                        </div>
                        <div className="clash-el-line muted">
                          <span>{nameB}</span>
                          {nameB !== b ? <span className="clash-raw-key mono">{b}</span> : null}
                        </div>
                      </div>
                      <button
                        type="button"
                        className="icon-btn sm reveal"
                        title={t("c.toTicket")}
                        aria-label={t("c.toTicket")}
                        onClick={(e) => {
                          e.stopPropagation();
                          onPromoteClashToTicket(c);
                        }}
                      >
                        <MessageSquarePlus size={14} />
                      </button>
                    </div>
                  );
                })}
              </div>
            ))}
            {clashes.length > visibleLimit ? (
              <button
                type="button"
                className="btn quiet wide clash-more-btn"
                onClick={() => setVisibleLimit((v) => v + CLASH_PAGE_SIZE)}
              >
                {t("c.showMore", { shown: Math.min(visibleLimit, clashes.length), total: clashes.length })}
              </button>
            ) : null}
          </div>
        ) : null}
      </section>

      {drawings ? (
        <section className="card drawings-card">
          <div className="card-head">
            <h2>{t("c.drawings")}</h2>
            {drawings.defects.length > 0 ? (
              <span
                className={`prop-badge num ${drawings.defects_errors > 0 ? "txt-fail" : "txt-warn"}`}
              >
                {drawings.defects.length}
              </span>
            ) : null}
          </div>

          <div className="stats">
            <Stat value={drawings.sheets_count} label={t("c.sheets")} />
            <Stat value={drawings.views_count} label={t("c.views")} />
            <Stat value={drawings.items_count} label={t("c.items")} />
          </div>

          {Object.keys(drawings.views_by_kind).length > 0 ? (
            <div className="drawings-block">
              <div className="drawings-subhead">{t("c.viewsByKind")}</div>
              <div className="drawings-kind-chips">
                {Object.entries(drawings.views_by_kind).map(([kind, count]) => {
                  const labelKey = VIEW_KIND_KEYS[kind];
                  const label = labelKey ? t(labelKey) : kind.replace(/_/g, " ");
                  return (
                    <span key={kind} className="drawings-kind-chip">
                      <span>{label}</span>
                      <span className="num muted">{count}</span>
                    </span>
                  );
                })}
              </div>
            </div>
          ) : null}

          {drawings.sheets.length > 0 ? (
            <div className="drawings-block">
              <div className="drawings-subhead">{t("c.sheetList")}</div>
              <div className="drawings-sheet-list">
                {drawings.sheets.map((s) => (
                  <div
                    key={s.sync_key || `${s.number}-${s.name}`}
                    className="drawings-sheet-row"
                    title={s.sync_key || undefined}
                  >
                    {s.number ? <span className="drawings-sheet-num mono">{s.number}</span> : null}
                    <span className="drawings-sheet-name ellipsis">
                      {s.name || s.sync_key}
                    </span>
                    <span className="drawings-sheet-meta num muted">
                      {s.paper_size ? `${s.paper_size} ` : ""}
                      {t("c.viewports", { n: s.viewport_count })}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          ) : null}

          <div className="drawings-block">
            <div className="drawings-subhead">
              <span>{t("c.drawingDefects")}</span>
              {drawings.defects.length > 0 ? (
                <span className="num muted">
                  {drawings.defects_errors > 0
                    ? `${t("c.errors")}: ${drawings.defects_errors}`
                    : ""}
                  {drawings.defects_errors > 0 && drawings.defects_warnings > 0 ? ", " : ""}
                  {drawings.defects_warnings > 0
                    ? `${t("c.warnings")}: ${drawings.defects_warnings}`
                    : ""}
                </span>
              ) : null}
            </div>
            {drawings.defects.length === 0 ? (
              <p className="muted drawings-clean">{t("c.drawingClean")}</p>
            ) : (
              <div className="drawings-defect-list">
                {drawings.defects.slice(0, defectLimit).map((d, idx) => {
                  const isErr =
                    d.status === "fail" || d.status === "error" || d.status === "critical";
                  return (
                    <div
                      key={`${d.code}-${d.sync_key}-${idx}`}
                      className="drawings-defect-row"
                      title={d.hint || d.message}
                    >
                      <span
                        className={`dot ${isErr ? "prio-critical" : "prio-high"}`}
                        aria-hidden="true"
                      />
                      <div className="drawings-defect-body">
                        <div className="drawings-defect-head">
                          <span className="drawings-defect-code mono">{d.code}</span>
                          {d.sync_key ? (
                            <span className="drawings-defect-key mono muted ellipsis">
                              {d.sync_key}
                            </span>
                          ) : null}
                        </div>
                        <div className="drawings-defect-msg">{d.message}</div>
                      </div>
                    </div>
                  );
                })}
                {drawings.defects.length > defectLimit ? (
                  <button
                    type="button"
                    className="btn quiet wide clash-more-btn"
                    onClick={() => setDefectLimit((v) => v + DRAWING_DEFECT_PAGE_SIZE)}
                  >
                    {t("c.drawingShowMore", {
                      shown: Math.min(defectLimit, drawings.defects.length),
                      total: drawings.defects.length,
                    })}
                  </button>
                ) : null}
              </div>
            )}
          </div>
        </section>
      ) : null}

      <section className="card">
        <div className="card-head">
          <h2>{t("c.map")}</h2>
          {mapSum ? (
            <button
              type="button"
              className="icon-btn"
              disabled={busyMap}
              title={t("common.runAgain")}
              aria-label={t("common.runAgain")}
              onClick={async () => {
                setBusyMap(true);
                try {
                  await onRunMapCheck();
                } finally {
                  setBusyMap(false);
                }
              }}
            >
              <RefreshCw size={14} className={busyMap ? "spin" : ""} />
            </button>
          ) : (
            <button
              type="button"
              className="btn"
              disabled={busyMap}
              onClick={async () => {
                setBusyMap(true);
                try {
                  await onRunMapCheck();
                } finally {
                  setBusyMap(false);
                }
              }}
            >
              {busyMap ? t("common.checking") : t("common.run")}
            </button>
          )}
        </div>

        {mapSum ? (
          <div className="stats">
            <Stat value={mapSum.families} label={t("c.families")} />
            <Stat value={mapSum.matched} label={t("c.matched")} />
            <Stat
              value={mapSum.unmatched}
              label={t("c.unmatched")}
              tone={mapSum.unmatched ? "warn" : undefined}
            />
          </div>
        ) : (
          <p className="muted">
            {mapBefore}
            <code className="mono">family-map.yaml</code>
            {mapAfter}
          </p>
        )}
      </section>
    </div>
  );
}

interface RevitProps {
  project: ProjectTabSummary;
  targets: RevitTargetItem[];
  readOnly: boolean;
  onRefreshTargets: () => Promise<void>;
  onGuard: (action: "lock" | "unlock", docPattern: string) => Promise<void>;
  onPlan: (req: {
    target_pid: number;
    expected_doc: string;
    source_id?: string;
    prune: boolean;
    fallback_types: boolean;
  }) => Promise<{
    plan: Record<string, unknown>;
    plan_ticket: string;
    expires_in_s: number;
    delete_count: number;
    requires_delete_confirm: boolean;
    workshared_or_guarded: boolean;
    project_read_only?: boolean;
    source_id?: string;
    source_label?: string;
  }>;
  onApply: (ticket: string, confirmDeletes: boolean) => Promise<Record<string, unknown>>;
  onCapture: (targetPid: number, expectedDoc: string) => Promise<string>;
  onPull: (targetPid: number, expectedDoc: string) => Promise<string | null>;
  onOpenPulled?: (path: string) => Promise<void>;
}

export function RevitSyncPanel({
  project,
  targets,
  readOnly,
  onRefreshTargets,
  onGuard,
  onPlan,
  onApply,
  onCapture,
  onPull,
  onOpenPulled,
}: RevitProps) {
  const { t, tn } = useI18n();
  const [noneBefore, noneAfter] = tSplit("r.none", "addin");
  const sources = project.sources || [];
  const isMulti = sources.length > 1;
  const defaultSourceId = useMemo(() => {
    const firstEditable = sources.find((s) => s.sync_role === "editable" && s.kind !== "ifc");
    return firstEditable?.id || project.primary_source_id || sources[0]?.id || "";
  }, [sources, project.primary_source_id]);

  const [selectedSourceId, setSelectedSourceId] = useState<string>(defaultSourceId);
  useEffect(() => {
    if (sources.length > 0 && !sources.some((s) => s.id === selectedSourceId)) {
      setSelectedSourceId(defaultSourceId);
    }
  }, [sources, selectedSourceId, defaultSourceId]);

  const selectedSource =
    sources.find((s) => s.id === selectedSourceId) || sources[0] || null;
  const sourceBlocked = Boolean(
    selectedSource && selectedSource.sync_role !== "editable"
  );
  const projectReadOnly = project.target_mode === "read_only";

  const [selectedPid, setSelectedPid] = useState<number>(targets[0]?.pid || 0);
  const [prune, setPrune] = useState(false); // OFF by default (Council hard rule!)
  const [fallbackTypes, setFallbackTypes] = useState(true);
  const [confirmDeletes, setConfirmDeletes] = useState(false);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [planState, setPlanState] = useState<{
    plan: Record<string, unknown>;
    ticket: string;
    deleteCount: number;
    requiresDeleteConfirm: boolean;
    worksharedOrGuarded: boolean;
    projectReadOnly: boolean;
  } | null>(null);
  const [applyRes, setApplyRes] = useState<Record<string, unknown> | null>(null);
  const [pulledPath, setPulledPath] = useState<string | null>(null);
  const [captureUrl, setCaptureUrl] = useState<string | null>(null);

  if (readOnly) {
    return (
      <div className="panel-body">
        <section className="card">
          <div className="card-head">
            <h2>{t("r.offTitle")}</h2>
            <Lock size={14} className="muted" />
          </div>
          <p className="muted">
            {t("r.offBody")}
          </p>
        </section>
      </div>
    );
  }

  const activeTarget = targets.find((x) => x.pid === selectedPid) || targets[0] || null;
  const activeInfo = activeTarget?.info?.result;
  const expectedDoc = activeInfo?.active_doc || "";
  const isWorkshared = Boolean(activeInfo?.is_workshared);
  const isGuarded = Boolean(activeInfo?.read_only_guarded);

  const handlePlan = async () => {
    if (!activeTarget || !expectedDoc) {
      setErr(t("r.errNoDoc"));
      return;
    }
    setErr("");
    setApplyRes(null);
    setConfirmDeletes(false);
    setBusy(true);
    try {
      const res = await onPlan({
        target_pid: activeTarget.pid,
        expected_doc: expectedDoc,
        ...(selectedSource ? { source_id: selectedSource.id } : {}),
        prune,
        fallback_types: fallbackTypes,
      });
      setPlanState({
        plan: res.plan,
        ticket: res.plan_ticket,
        deleteCount: res.delete_count,
        requiresDeleteConfirm: res.requires_delete_confirm,
        worksharedOrGuarded: res.workshared_or_guarded,
        projectReadOnly: Boolean(res.project_read_only || projectReadOnly),
      });
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleApply = async () => {
    if (!planState) return;
    setErr("");
    setBusy(true);
    try {
      const res = await onApply(planState.ticket, confirmDeletes);
      setApplyRes(res);
      setPlanState(null);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const planSummary = ((planState?.plan?.result as Record<string, unknown>)?.summary as Record<
    string,
    number
  >) || null;

  return (
    <div className="panel-body">
      <section className="card">
        <div className="card-head">
          <h2>{t("r.sessions")}</h2>
          <button
            type="button"
            className="icon-btn"
            onClick={onRefreshTargets}
            title={t("r.refresh")}
            aria-label={t("r.refresh")}
          >
            <RefreshCw size={14} />
          </button>
        </div>

        {targets.length === 0 ? (
          <p className="muted">
            {noneBefore}
            <code className="mono">Bimmux.RevitDaemon</code>
            {noneAfter}
          </p>
        ) : (
          <div className="target-list">
            {targets.map((target) => {
              const info = target.info?.result;
              const sel = (activeTarget?.pid || 0) === target.pid;
              const guarded = Boolean(info?.read_only_guarded);
              const ws = Boolean(info?.is_workshared);
              const pick = () => {
                setSelectedPid(target.pid);
                setPlanState(null);
              };
              return (
                <div
                  key={target.pid}
                  className={`target-row ${sel ? "selected" : ""}`}
                  role="button"
                  tabIndex={0}
                  aria-pressed={sel}
                  onClick={pick}
                  onKeyDown={(e) => {
                    if (e.target !== e.currentTarget || (e.key !== "Enter" && e.key !== " ")) return;
                    e.preventDefault();
                    pick();
                  }}
                >
                  <div className="target-text">
                    <div className="target-doc">{info?.active_doc || t("r.noDoc")}</div>
                    <div className="target-meta num">
                      <span>Revit {target.revit_version || "?"}</span>
                      <span>pid {target.pid}</span>
                      <span className={guarded || ws ? "txt-warn" : ""}>
                        {ws ? t("r.workshared") : guarded ? t("r.guarded") : t("r.writable")}
                      </span>
                    </div>
                  </div>
                  {info?.active_doc ? (
                    <button
                      type="button"
                      className="icon-btn"
                      title={guarded ? t("r.unlockHint") : t("r.lockHint")}
                      aria-label={guarded ? t("r.unlock") : t("r.lock")}
                      onClick={(e) => {
                        e.stopPropagation();
                        onGuard(guarded ? "unlock" : "lock", info.active_doc!);
                      }}
                    >
                      {guarded ? <Unlock size={14} /> : <Lock size={14} />}
                    </button>
                  ) : null}
                </div>
              );
            })}
          </div>
        )}
      </section>

      {/* 4-gate sync: pinned document, guard, dry-run plan, confirmed apply */}
      {activeTarget && expectedDoc ? (
        <section className="card">
          <div className="card-head">
            <h2>{t("r.sync")}</h2>
            <span className="muted ellipsis" title={t("r.pinned", { doc: expectedDoc })}>
              {expectedDoc}
            </span>
          </div>

          {isMulti ? (
            <Field label={t("r.source")}>
              <Dropdown
                variant="field"
                label={t("r.source")}
                value={selectedSource?.id || ""}
                options={sources.map((s) => ({
                  id: s.id,
                  label: `${s.label} (${s.sync_role === "editable" ? t("mod.roleEdit") : t("mod.roleRef")})`,
                }))}
                onChange={(sid) => {
                  setSelectedSourceId(sid);
                  setPlanState(null);
                  setErr("");
                }}
              />
            </Field>
          ) : null}

          {sourceBlocked ? (
            <div className="note note-warn">{t("r.sourceRefBlocked")}</div>
          ) : null}

          {projectReadOnly ? (
            <div className="note note-warn">{t("r.projectReadOnly")}</div>
          ) : null}

          <div className="checks">
            <label className="chk-row">
              <input
                type="checkbox"
                checked={fallbackTypes}
                onChange={(e) => setFallbackTypes(e.target.checked)}
              />
              <span>{t("r.fallback")}</span>
            </label>
            <label className="chk-row">
              <input
                type="checkbox"
                checked={prune}
                disabled={sourceBlocked}
                onChange={(e) => {
                  setPrune(e.target.checked);
                  setPlanState(null);
                }}
              />
              <span>{t("r.prune")}</span>
            </label>
            {isMulti && prune && !sourceBlocked ? (
              <div className="muted revit-prune-hint">{t("r.multiPruneWarn")}</div>
            ) : null}
          </div>

          <div className="btn-row wrap">
            <button
              type="button"
              className={`btn ${planState ? "" : "solid"}`}
              disabled={busy || sourceBlocked}
              title={sourceBlocked ? t("r.sourceRefBlocked") : undefined}
              onClick={handlePlan}
            >
              {busy ? t("common.working") : planState ? t("r.planAgain") : t("r.plan")}
            </button>
            <button
              type="button"
              className="btn"
              disabled={busy}
              title={t("r.pullHint")}
              onClick={async () => {
                setErr("");
                setPulledPath(null);
                setBusy(true);
                try {
                  const out = await onPull(activeTarget.pid, expectedDoc);
                  if (out) setPulledPath(out);
                } catch (e) {
                  setErr(String(e));
                } finally {
                  setBusy(false);
                }
              }}
            >
              <Download size={14} />
              <span>{t("r.pull")}</span>
            </button>
            <button
              type="button"
              className="icon-btn"
              disabled={busy}
              title={t("r.capture")}
              aria-label={t("r.capture")}
              onClick={async () => {
                setBusy(true);
                try {
                  const url = await onCapture(activeTarget.pid, expectedDoc);
                  setCaptureUrl(url);
                } catch (e) {
                  setErr(String(e));
                } finally {
                  setBusy(false);
                }
              }}
            >
              <Camera size={15} />
            </button>
          </div>

          {planState && planSummary ? (
            <div className="plan">
              <div className="stats">
                <Stat value={planSummary.create ?? 0} label={t("r.create")} />
                <Stat value={planSummary.update ?? 0} label={t("r.update")} />
                <Stat value={planSummary.skip ?? 0} label={t("r.skip")} />
                <Stat
                  value={planSummary.delete ?? 0}
                  label={t("r.delete")}
                  tone={planSummary.delete ? "fail" : undefined}
                />
              </div>

              {planState.requiresDeleteConfirm ? (
                <label className="chk-row txt-fail">
                  <input
                    type="checkbox"
                    checked={confirmDeletes}
                    onChange={(e) => setConfirmDeletes(e.target.checked)}
                  />
                  <span>
                    {t("r.confirmDelete", {
                      elements: tn("trackedElement", planState.deleteCount),
                      doc: expectedDoc,
                    })}
                  </span>
                </label>
              ) : null}

              {planState.projectReadOnly || projectReadOnly || isWorkshared || isGuarded ? (
                <div className="note note-warn">
                  {planState.projectReadOnly || projectReadOnly
                    ? t("r.projectReadOnly")
                    : isWorkshared
                    ? t("r.isWorkshared")
                    : t("r.isGuarded")}
                </div>
              ) : (
                <button
                  type="button"
                  className="btn solid wide"
                  disabled={busy || sourceBlocked || (planState.requiresDeleteConfirm && !confirmDeletes)}
                  onClick={handleApply}
                >
                  {t("r.apply")}
                </button>
              )}
            </div>
          ) : null}

          {applyRes ? <div className="note note-ok">{t("r.applied", { doc: expectedDoc })}</div> : null}

          {pulledPath ? (
            <div className="note note-ok revit-pulled-note">
              <span className="ellipsis" title={pulledPath}>
                {t("r.pulled", { file: pulledPath.split(/[\\/]/).pop() || pulledPath })}
              </span>
              {onOpenPulled ? (
                <button
                  type="button"
                  className="link"
                  onClick={() => {
                    onOpenPulled(pulledPath).catch((e) => setErr(String(e)));
                  }}
                >
                  {t("r.openPulled")}
                </button>
              ) : null}
            </div>
          ) : null}

          {err ? (
            <div className="note note-fail" role="alert">
              {err}
            </div>
          ) : null}

          {captureUrl ? (
            <img className="capture" src={captureUrl} alt={t("r.captureAlt", { doc: expectedDoc })} />
          ) : null}
        </section>
      ) : null}
    </div>
  );
}
