import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Check,
  Contrast,
  Crosshair,
  Eye,
  EyeOff,
  Focus,
  FolderOpen,
  MoreHorizontal,
  Move3d,
  Plus,
  Radar,
  RefreshCw,
  Save,
  Trash2,
  X,
} from "lucide-react";
import type { PatchSourcePayload } from "../api";
import { useI18n, type MsgKey } from "../i18n";
import type { ProjectSourceSummary, ProjectTabSummary } from "../types";
import { cleanPath } from "./ui";

const FORMAT_LABEL: Record<string, string> = {
  ifc: "IFC",
  bimcraft: "BIMCraft",
  sketchup: "SketchUp",
  rhino: "Rhino",
  ir: "IR",
};

const DISCIPLINES = ["arch", "struct", "mep", "site", "other"] as const;

const DISC_SWATCH: Record<string, string> = {
  arch: "#9ca3af",
  struct: "#d97706",
  mep: "#38bdf8",
  site: "#4ade80",
  other: "#737373",
};

const DISC_CODE: Record<string, string> = {
  arch: "AR",
  struct: "KR",
  mep: "MEP",
  site: "Site",
  other: "—",
};

interface Props {
  project: ProjectTabSummary;
  hiddenSources: Set<string>;
  ghostSources: Set<string>;
  isolatedSourceId: string | null;
  readOnly: boolean;
  isTauri: boolean;
  onClose: () => void;
  onToggleVisibility: (sourceId: string) => void;
  onToggleGhost: (sourceId: string) => void;
  onToggleIsolate: (sourceId: string) => void;
  onFocusSource: (sourceId: string) => void;
  onAddModels: () => Promise<void>;
  onRefreshSource: (sourceId: string) => Promise<void>;
  onPatchSource: (sourceId: string, patch: PatchSourcePayload) => Promise<void>;
  onReorderSources: (ids: string[]) => Promise<void>;
  onRemoveSource: (sourceId: string) => Promise<void>;
  onRevealSource: (path: string) => Promise<void>;
  onSaveConfig: () => Promise<string | null>;
}

export function ModelsPanel({
  project,
  hiddenSources,
  ghostSources,
  isolatedSourceId,
  readOnly,
  isTauri,
  onClose,
  onToggleVisibility,
  onToggleGhost,
  onToggleIsolate,
  onFocusSource,
  onAddModels,
  onRefreshSource,
  onPatchSource,
  onReorderSources,
  onRemoveSource,
  onRevealSource,
  onSaveConfig,
}: Props) {
  const { t, tn } = useI18n();
  const [menuState, setMenuState] = useState<{
    sourceId: string;
    triggerEl: HTMLButtonElement;
  } | null>(null);
  const [menuPos, setMenuPos] = useState<{
    top: number;
    left: number;
    maxHeight: number;
    up: boolean;
  } | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const closeMenu = useCallback(() => {
    setMenuState(null);
    setMenuPos(null);
  }, []);

  useLayoutEffect(() => {
    if (!menuState) {
      setMenuPos(null);
      return;
    }
    const updatePosition = () => {
      const trigger = menuState.triggerEl;
      if (!trigger.isConnected) {
        closeMenu();
        return;
      }
      const rect = trigger.getBoundingClientRect();
      const menuRect = menuRef.current?.getBoundingClientRect();
      const menuW = menuRect?.width || 216;
      const menuH = menuRect?.height || 360;
      const pad = 8;
      const gap = 4;
      const left = Math.max(pad, Math.min(rect.left, window.innerWidth - menuW - pad));
      const spaceBelow = window.innerHeight - rect.bottom - gap - pad;
      const spaceAbove = rect.top - gap - pad;
      const openUp = menuH > spaceBelow && spaceAbove > spaceBelow;
      if (openUp) {
        const maxHeight = Math.max(140, spaceAbove);
        const usedH = Math.min(menuH, maxHeight);
        setMenuPos({
          top: Math.max(pad, rect.top - gap - usedH),
          left,
          maxHeight,
          up: true,
        });
      } else {
        const top = Math.min(rect.bottom + gap, window.innerHeight - 140 - pad);
        setMenuPos({
          top: Math.max(pad, top),
          left,
          maxHeight: Math.max(140, window.innerHeight - Math.max(pad, top) - pad),
          up: false,
        });
      }
    };
    updatePosition();
    const raf = window.requestAnimationFrame(updatePosition);
    window.addEventListener("resize", updatePosition);
    return () => {
      window.cancelAnimationFrame(raf);
      window.removeEventListener("resize", updatePosition);
    };
  }, [menuState, closeMenu]);

  useEffect(() => {
    if (!menuState) return;
    const onDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (menuRef.current?.contains(target) || menuState.triggerEl.contains(target)) return;
      closeMenu();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") closeMenu();
    };
    const onBlur = () => {
      if (document.activeElement?.tagName === "IFRAME") closeMenu();
    };
    const listEl = listRef.current;
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    window.addEventListener("blur", onBlur);
    listEl?.addEventListener("scroll", closeMenu, { passive: true });
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("blur", onBlur);
      listEl?.removeEventListener("scroll", closeMenu);
    };
  }, [menuState, closeMenu]);

  const [offsetEditId, setOffsetEditId] = useState<string | null>(null);
  const [dx, setDx] = useState("0");
  const [dy, setDy] = useState("0");
  const [dz, setDz] = useState("0");
  const [yaw, setYaw] = useState("0");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [savingConfig, setSavingConfig] = useState(false);
  const [savedNotice, setSavedNotice] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);

  const sources: ProjectSourceSummary[] =
    project.sources && project.sources.length > 0
      ? project.sources
      : [
          {
            id: project.primary_source_id || "primary",
            label: project.name,
            path: project.source_path,
            kind: project.source_kind,
            discipline: "arch",
            sync_role: project.source_kind === "ifc" ? "reference" : "editable",
            order: 0,
            watching: project.watching,
            offset_mm: [0, 0, 0],
            rotation_deg: 0,
            revision: project.revision,
            geom_etag: project.geom_etag,
            meta_etag: project.meta_etag,
            loading: project.loading,
            stale: Boolean(project.last_error),
            last_error: project.last_error,
            elements_count: project.elements_count,
          },
        ];

  const openOffsetEditor = (src: ProjectSourceSummary) => {
    setOffsetEditId(src.id);
    setDx(String(Math.round(src.offset_mm[0] || 0)));
    setDy(String(Math.round(src.offset_mm[1] || 0)));
    setDz(String(Math.round(src.offset_mm[2] || 0)));
    setYaw(String(Number((src.rotation_deg || 0).toFixed(3))));
    closeMenu();
  };

  const applyOffset = async (src: ProjectSourceSummary) => {
    const nx = Number(dx);
    const ny = Number(dy);
    const nz = Number(dz);
    const nyaw = Number(yaw);
    if (![nx, ny, nz, nyaw].every(Number.isFinite)) {
      setErr(t("mod.offsetInvalid"));
      return;
    }
    setErr(null);
    setBusyId(src.id);
    try {
      await onPatchSource(src.id, {
        offset_mm: [nx, ny, nz],
        rotation_deg: nyaw,
      });
      setOffsetEditId(null);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusyId(null);
    }
  };

  const moveSource = async (index: number, delta: -1 | 1) => {
    const target = index + delta;
    if (target < 0 || target >= sources.length) return;
    const ids = sources.map((s) => s.id);
    const [moved] = ids.splice(index, 1);
    ids.splice(target, 0, moved);
    closeMenu();
    setErr(null);
    try {
      await onReorderSources(ids);
    } catch (e) {
      setErr(String(e));
    }
  };

  const handleSaveConfig = async () => {
    setSavingConfig(true);
    setErr(null);
    try {
      const savedPath = await onSaveConfig();
      if (savedPath) {
        setSavedNotice(t("mod.savedConfig"));
        window.setTimeout(() => setSavedNotice(null), 2600);
      }
    } catch (e) {
      setErr(String(e));
    } finally {
      setSavingConfig(false);
    }
  };

  const hasAnyVisibilityOverride =
    hiddenSources.size > 0 || ghostSources.size > 0 || isolatedSourceId !== null;

  return (
    <aside className="frame models-dock" aria-label={t("mod.title")}>
      <div className="models-head">
        <div className="models-head-title">
          <h2>{t("mod.title")}</h2>
          <span className="models-count num">{sources.length}</span>
        </div>
        <button
          type="button"
          className="icon-btn sm"
          onClick={onClose}
          title={t("mod.hide")}
          aria-label={t("mod.hide")}
        >
          <X size={14} />
        </button>
      </div>

      {project.coord_warning ? (
        <div className="note note-warn models-banner" role="alert">
          <AlertTriangle size={14} className="models-banner-ico" />
          <span>{project.coord_warning}</span>
        </div>
      ) : null}

      {err ? (
        <div className="note note-fail models-banner" role="alert">
          <span>{cleanPath(err)}</span>
        </div>
      ) : null}

      <div className="models-list" ref={listRef}>
        {sources.map((src, idx) => {
          const isHidden = hiddenSources.has(src.id);
          const isGhosted = ghostSources.has(src.id);
          const isIsolated = isolatedSourceId === src.id;
          const isDimmedByIsolate = isolatedSourceId !== null && !isIsolated;
          const hasTransform =
            Math.abs(src.offset_mm[0]) > 1e-3 ||
            Math.abs(src.offset_mm[1]) > 1e-3 ||
            Math.abs(src.offset_mm[2]) > 1e-3 ||
            Math.abs(src.rotation_deg) > 1e-3;
          const disc = (src.discipline || "other").toLowerCase();
          const discCode = DISC_CODE[disc] || "—";
          const discColor = DISC_SWATCH[disc] || DISC_SWATCH.other;
          const isMenuOpen = menuState?.sourceId === src.id;
          const isEditingOffset = offsetEditId === src.id;
          const isBusy = busyId === src.id || src.loading;

          const statusTitle = src.loading
            ? t("mod.stateLoading")
            : src.stale && src.last_error
            ? `${t("mod.stateStale")}: ${cleanPath(src.last_error)}`
            : src.last_error
            ? cleanPath(src.last_error)
            : t("mod.stateLoaded");

          return (
            <div
              key={src.id}
              className={`model-card ${isHidden || isDimmedByIsolate ? "is-hidden" : ""} ${
                isIsolated ? "is-isolated" : ""
              } ${src.stale ? "is-stale" : ""}`}
            >
              <div className="model-row">
                <span
                  className="model-disc-pill"
                  style={{ borderColor: discColor, color: discColor }}
                  title={t(`p.disc.${disc}` as MsgKey)}
                >
                  {discCode}
                </span>

                <div className="model-info" title={cleanPath(src.path)}>
                  <div className="model-name-line">
                    <span
                      className={`model-state-dot ${
                        src.loading ? "loading" : src.stale || src.last_error ? "stale" : "ok"
                      }`}
                      title={statusTitle}
                    />
                    <span className="model-name ellipsis">{src.label}</span>
                  </div>
                  <div className="model-meta">
                    <span className="model-fmt">{FORMAT_LABEL[src.kind] || src.kind}</span>
                    <span className="num">{tn("element", src.elements_count)}</span>
                    {src.sync_role === "reference" ? (
                      <span className="model-role-tag" title={t("mod.roleRefHint")}>
                        {t("mod.roleRefShort")}
                      </span>
                    ) : null}
                    {hasTransform ? (
                      <span
                        className="model-role-tag mono"
                        title={`Δ(${Math.round(src.offset_mm[0])}, ${Math.round(
                          src.offset_mm[1]
                        )}, ${Math.round(src.offset_mm[2])}) mm, ${src.rotation_deg.toFixed(1)}°`}
                      >
                        Δ
                      </span>
                    ) : null}
                  </div>
                </div>

                <div className="model-actions">
                  <button
                    type="button"
                    className={`icon-btn sm ${isHidden ? "active" : ""}`}
                    aria-pressed={isHidden}
                    title={isHidden ? t("mod.show") : t("mod.hideModel")}
                    aria-label={isHidden ? t("mod.show") : t("mod.hideModel")}
                    onClick={() => onToggleVisibility(src.id)}
                  >
                    {isHidden ? <EyeOff size={13} /> : <Eye size={13} />}
                  </button>
                  <button
                    type="button"
                    className={`icon-btn sm ${isGhosted ? "active" : ""}`}
                    aria-pressed={isGhosted}
                    title={t("mod.ghostHint")}
                    aria-label={t("mod.ghost")}
                    onClick={() => onToggleGhost(src.id)}
                  >
                    <Contrast size={13} />
                  </button>
                  <button
                    type="button"
                    className={`icon-btn sm ${isIsolated ? "active" : ""}`}
                    aria-pressed={isIsolated}
                    title={isIsolated ? t("mod.stopIsolate") : t("mod.isolate")}
                    aria-label={isIsolated ? t("mod.stopIsolate") : t("mod.isolate")}
                    onClick={() => onToggleIsolate(src.id)}
                  >
                    <Focus size={13} />
                  </button>

                  <div className="anchor">
                    <button
                      type="button"
                      className={`icon-btn sm ${isMenuOpen ? "active" : ""}`}
                      aria-haspopup="menu"
                      aria-expanded={isMenuOpen}
                      aria-label={t("mod.more")}
                      title={t("mod.more")}
                      onClick={(e) => {
                        const btn = e.currentTarget;
                        setMenuState((cur) =>
                          cur?.sourceId === src.id ? null : { sourceId: src.id, triggerEl: btn }
                        );
                      }}
                    >
                      <MoreHorizontal size={13} />
                    </button>

                    {isMenuOpen && typeof document !== "undefined"
                      ? createPortal(
                          <div
                            ref={menuRef}
                            className={`popover menu model-menu model-menu-portal ${
                              menuPos?.up ? "up" : ""
                            }`}
                            role="menu"
                            style={
                              menuPos
                                ? {
                                    top: `${menuPos.top}px`,
                                    left: `${menuPos.left}px`,
                                    maxHeight: `${menuPos.maxHeight}px`,
                                  }
                                : { top: "-9999px", left: "-9999px" }
                            }
                          >
                        <button
                          type="button"
                          role="menuitem"
                          onClick={() => {
                            closeMenu();
                            onFocusSource(src.id);
                          }}
                        >
                          <Crosshair size={14} />
                          <span>{t("mod.fitCamera")}</span>
                        </button>

                        {!readOnly ? (
                          <>
                            <button
                              type="button"
                              role="menuitem"
                              disabled={isBusy}
                              onClick={async () => {
                                closeMenu();
                                setBusyId(src.id);
                                try {
                                  await onRefreshSource(src.id);
                                } catch (e) {
                                  setErr(String(e));
                                } finally {
                                  setBusyId(null);
                                }
                              }}
                            >
                              <RefreshCw size={14} className={isBusy ? "spin" : ""} />
                              <span>{t("mod.reload")}</span>
                            </button>

                            <button
                              type="button"
                              role="menuitemcheckbox"
                              aria-checked={src.watching}
                              onClick={async () => {
                                closeMenu();
                                try {
                                  await onPatchSource(src.id, { watching: !src.watching });
                                } catch (e) {
                                  setErr(String(e));
                                }
                              }}
                            >
                              <Radar size={14} />
                              <span>{t("mod.watch")}</span>
                              <span className="menu-right-mark">
                                {src.watching ? <Check size={13} /> : null}
                              </span>
                            </button>

                            <button
                              type="button"
                              role="menuitem"
                              onClick={() => openOffsetEditor(src)}
                            >
                              <Move3d size={14} />
                              <span>{t("mod.offset")}</span>
                            </button>

                            <div className="menu-sep" role="separator" />
                            <div className="menu-section-lbl">{t("mod.discipline")}</div>
                            <div className="menu-pills-row">
                              {DISCIPLINES.map((d) => (
                                <button
                                  key={d}
                                  type="button"
                                  className={`menu-mini-pill ${disc === d ? "active" : ""}`}
                                  onClick={async () => {
                                    closeMenu();
                                    try {
                                      await onPatchSource(src.id, { discipline: d });
                                    } catch (e) {
                                      setErr(String(e));
                                    }
                                  }}
                                >
                                  {DISC_CODE[d]}
                                </button>
                              ))}
                            </div>

                            <div className="menu-section-lbl">{t("mod.syncRole")}</div>
                            <div className="menu-pills-row">
                              {(["editable", "reference"] as const).map((role) => (
                                <button
                                  key={role}
                                  type="button"
                                  className={`menu-mini-pill ${src.sync_role === role ? "active" : ""}`}
                                  onClick={async () => {
                                    closeMenu();
                                    try {
                                      await onPatchSource(src.id, { sync_role: role });
                                    } catch (e) {
                                      setErr(String(e));
                                    }
                                  }}
                                >
                                  {role === "editable" ? t("mod.roleEdit") : t("mod.roleRef")}
                                </button>
                              ))}
                            </div>

                            {isTauri ? (
                              <>
                                <div className="menu-sep" role="separator" />
                                <button
                                  type="button"
                                  role="menuitem"
                                  onClick={() => {
                                    closeMenu();
                                    onRevealSource(src.path);
                                  }}
                                >
                                  <FolderOpen size={14} />
                                  <span>{t("ctx.openFolder")}</span>
                                </button>
                              </>
                            ) : null}

                            {sources.length > 1 ? (
                              <>
                                <div className="menu-sep" role="separator" />
                                <button
                                  type="button"
                                  role="menuitem"
                                  disabled={idx === 0}
                                  onClick={() => moveSource(idx, -1)}
                                >
                                  <ArrowUp size={14} />
                                  <span>{t("mod.moveUp")}</span>
                                </button>
                                <button
                                  type="button"
                                  role="menuitem"
                                  disabled={idx === sources.length - 1}
                                  onClick={() => moveSource(idx, 1)}
                                >
                                  <ArrowDown size={14} />
                                  <span>{t("mod.moveDown")}</span>
                                </button>
                                <div className="menu-sep" role="separator" />
                                <button
                                  type="button"
                                  role="menuitem"
                                  className="menu-danger"
                                  onClick={async () => {
                                    closeMenu();
                                    setErr(null);
                                    try {
                                      await onRemoveSource(src.id);
                                    } catch (e) {
                                      setErr(String(e));
                                    }
                                  }}
                                >
                                  <Trash2 size={14} />
                                  <span>
                                    <span>{t("mod.remove")}</span>
                                    <span className="menu-hint">{t("mod.removeHint")}</span>
                                  </span>
                                </button>
                              </>
                            ) : null}
                          </>
                        ) : null}
                      </div>,
                          document.body
                        )
                      : null}
                  </div>
                </div>
              </div>

              {src.stale && src.last_error ? (
                <div className="model-stale-msg" title={cleanPath(src.last_error)}>
                  {t("mod.stateStale")}: {cleanPath(src.last_error)}
                </div>
              ) : null}

              {isEditingOffset && !readOnly ? (
                <div className="model-offset-form">
                  <div className="model-offset-grid">
                    <label>
                      <span>dX (mm)</span>
                      <input
                        className="input num"
                        type="number"
                        step={100}
                        value={dx}
                        onChange={(e) => setDx(e.target.value)}
                      />
                    </label>
                    <label>
                      <span>dY (mm)</span>
                      <input
                        className="input num"
                        type="number"
                        step={100}
                        value={dy}
                        onChange={(e) => setDy(e.target.value)}
                      />
                    </label>
                    <label>
                      <span>dZ (mm)</span>
                      <input
                        className="input num"
                        type="number"
                        step={100}
                        value={dz}
                        onChange={(e) => setDz(e.target.value)}
                      />
                    </label>
                    <label>
                      <span>{t("mod.yawDeg")}</span>
                      <input
                        className="input num"
                        type="number"
                        step={1}
                        value={yaw}
                        onChange={(e) => setYaw(e.target.value)}
                      />
                    </label>
                  </div>
                  <div className="model-offset-foot">
                    <button
                      type="button"
                      className="btn quiet"
                      onClick={() => {
                        setDx("0");
                        setDy("0");
                        setDz("0");
                        setYaw("0");
                      }}
                    >
                      {t("common.reset")}
                    </button>
                    <div className="btn-row">
                      <button
                        type="button"
                        className="btn"
                        onClick={() => setOffsetEditId(null)}
                      >
                        {t("common.cancel")}
                      </button>
                      <button
                        type="button"
                        className="btn solid"
                        disabled={isBusy}
                        onClick={() => applyOffset(src)}
                      >
                        {t("mod.applyOffset")}
                      </button>
                    </div>
                  </div>
                </div>
              ) : null}
            </div>
          );
        })}
      </div>

      {hasAnyVisibilityOverride ? (
        <div className="models-reset-bar">
          <button
            type="button"
            className="link"
            onClick={() => {
              if (isolatedSourceId) onToggleIsolate(isolatedSourceId);
              for (const sid of Array.from(hiddenSources)) onToggleVisibility(sid);
              for (const sid of Array.from(ghostSources)) onToggleGhost(sid);
            }}
          >
            {t("mod.resetVis")}
          </button>
        </div>
      ) : null}

      {!readOnly ? (
        <div className="models-foot">
          <button
            type="button"
            className="btn wide"
            onClick={() => {
              setErr(null);
              onAddModels().catch((e) => setErr(String(e)));
            }}
          >
            <Plus size={14} />
            <span>{t("mod.addModels")}</span>
          </button>
          {sources.length > 1 ? (
            <button
              type="button"
              className="btn wide quiet"
              disabled={savingConfig}
              title={t("mod.saveConfigHint")}
              onClick={handleSaveConfig}
            >
              <Save size={13} />
              <span>{savedNotice || (savingConfig ? t("common.working") : t("mod.saveConfig"))}</span>
            </button>
          ) : null}
        </div>
      ) : null}
    </aside>
  );
}
