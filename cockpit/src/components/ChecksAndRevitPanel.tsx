import { useState } from "react";
import { Camera, Download, Lock, MessageSquarePlus, RefreshCw, ShieldAlert, Unlock } from "lucide-react";
import type {
  ProjectTabSummary,
  RevitTargetItem,
  UntrustedScriptInfo,
} from "../types";
import { readClashReport, readMapCheck, type ClashView } from "../checks";
import { tSplit, useI18n } from "../i18n";
import { Stat } from "./ui";

interface ChecksProps {
  project: ProjectTabSummary;
  clashReport: Record<string, unknown> | null;
  mapCheckReport: Record<string, unknown> | null;
  untrustedScripts: UntrustedScriptInfo[];
  readOnly: boolean;
  onRunClash: () => Promise<void>;
  onRunMapCheck: () => Promise<void>;
  onFocusClash: (a: string, b: string) => void;
  onPromoteClashToTicket: (clash: ClashView) => Promise<void>;
  onApproveScript: (scriptId: string) => Promise<void>;
}

export function ChecksPanel({
  clashReport,
  mapCheckReport,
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

  const { summary: clashSum, clashes } = readClashReport(clashReport);
  const mapSum = readMapCheck(mapCheckReport);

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
              onClick={async () => {
                setBusyClash(true);
                try {
                  await onRunClash();
                } finally {
                  setBusyClash(false);
                }
              }}
            >
              <RefreshCw size={14} className={busyClash ? "spin" : ""} />
            </button>
          ) : (
            <button
              type="button"
              className="btn"
              disabled={busyClash}
              onClick={async () => {
                setBusyClash(true);
                try {
                  await onRunClash();
                } finally {
                  setBusyClash(false);
                }
              }}
            >
              {busyClash ? t("common.checking") : t("common.run")}
            </button>
          )}
        </div>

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
            {clashes.slice(0, 60).map((c) => {
              const { a, b } = c;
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
                  <div className="clash-keys mono">
                    <div>{a}</div>
                    <div className="muted">{b}</div>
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
        ) : null}
      </section>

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
    prune: boolean;
    fallback_types: boolean;
  }) => Promise<{
    plan: Record<string, unknown>;
    plan_ticket: string;
    expires_in_s: number;
    delete_count: number;
    requires_delete_confirm: boolean;
    workshared_or_guarded: boolean;
  }>;
  onApply: (ticket: string, confirmDeletes: boolean) => Promise<Record<string, unknown>>;
  onCapture: (targetPid: number, expectedDoc: string) => Promise<string>;
  onPull: (targetPid: number, expectedDoc: string) => Promise<string | null>;
  onOpenPulled?: (path: string) => Promise<void>;
}

export function RevitSyncPanel({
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
        prune,
        fallback_types: fallbackTypes,
      });
      setPlanState({
        plan: res.plan,
        ticket: res.plan_ticket,
        deleteCount: res.delete_count,
        requiresDeleteConfirm: res.requires_delete_confirm,
        worksharedOrGuarded: res.workshared_or_guarded,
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
                onChange={(e) => {
                  setPrune(e.target.checked);
                  setPlanState(null);
                }}
              />
              <span>{t("r.prune")}</span>
            </label>
          </div>

          <div className="btn-row wrap">
            <button
              type="button"
              className={`btn ${planState ? "" : "solid"}`}
              disabled={busy}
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

              {isWorkshared || isGuarded ? (
                <div className="note note-warn">
                  {isWorkshared ? t("r.isWorkshared") : t("r.isGuarded")}
                </div>
              ) : (
                <button
                  type="button"
                  className="btn solid wide"
                  disabled={busy || (planState.requiresDeleteConfirm && !confirmDeletes)}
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
