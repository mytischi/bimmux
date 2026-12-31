import type { Dispatch, PointerEvent as ReactPointerEvent, ReactNode, RefObject, SetStateAction } from "react";
import {
  BarChart3,
  Check,
  FolderOpen,
  GitCompareArrows,
  Info,
  MessageSquare,
  Palette,
  Plug,
  Radar,
  RefreshCw,
  ShieldCheck,
} from "lucide-react";
import type { CockpitClient } from "../api";
import type { ClashView } from "../checks";
import { useI18n } from "../i18n";
import type {
  BootstrapInfo,
  CurtainSubpart,
  IssueTicket,
  LossyReasonItem,
  ProjectDetail,
  ProjectTabSummary,
  RevitTargetItem,
  UserPresetInfo,
  ViewportDisplayState,
} from "../types";
import {
  BASELINE_COMPARE_ID,
  FORMAT_LABEL,
  PANEL_DEFAULT,
  basename,
  clampPanel,
  type AppMenu,
  type RightTab,
  type SceneIndexState,
} from "../app/cockpitUtils";
import { ChecksPanel, RevitSyncPanel } from "./ChecksAndRevitPanel";
import { MetricsPanel } from "./MetricsPanel";
import { PropertiesPanel } from "./PropertiesPanel";
import { TicketsPanel } from "./TicketsPanel";
import { ViewPanel } from "./ViewPanel";
import type { ViewportHostHandle } from "./ViewportHost";
import { cleanPath } from "./ui";

interface Props {
  boot: BootstrapInfo;
  client: CockpitClient;
  projects: ProjectTabSummary[];
  activeProject: ProjectTabSummary;
  activeDetail: ProjectDetail | null;
  sourcesCount: number;
  rightTab: RightTab;
  onSelectRightTab: (tab: RightTab) => void;
  panelWidth: number;
  onPanelWidthChange: Dispatch<SetStateAction<number>>;
  menu: AppMenu | null;
  menuRef: RefObject<HTMLDivElement | null>;
  onToggleMenu: (menu: AppMenu) => void;
  onCloseMenu: () => void;
  sceneIndex: SceneIndexState | null;
  selectedKeys: string[];
  selectedSubpart: CurtainSubpart | null;
  activeHighlightId: string | null;
  lossyByElementKey: Map<string, LossyReasonItem[]>;
  displayState: ViewportDisplayState | null;
  viewportRef: RefObject<ViewportHostHandle | null>;
  userPresets: UserPresetInfo[];
  onSetUserPresets: Dispatch<SetStateAction<UserPresetInfo[]>>;
  metricsUpdatedAt: number;
  onSetMetricsUpdatedAt: Dispatch<SetStateAction<number>>;
  ticketComposerOpen: boolean;
  onTicketComposerOpenChange: (open: boolean) => void;
  revitTargets: RevitTargetItem[];
  onSetRevitTargets: Dispatch<SetStateAction<RevitTargetItem[]>>;
  clashErrors: number;
  loadProjects: () => Promise<void>;
  loadDetail: (id: string | null) => Promise<void>;
  onOpenInFolder: (targetPath?: string) => Promise<void>;
  onSearchPick: (syncKey: string) => void;
  onSelectSubpart: (parentSyncKey: string, subpartId: string | null, focus?: boolean) => void;
  onHighlightSubparts: (highlightId: string, subpartIds: string[]) => void;
  onFocusClash: (a: string, b: string) => void;
  onDeselectKey: (syncKey: string) => void;
  onClearSelection: () => void;
  onIsolateElements: (highlightId: string, keys: string[], ghostRest?: boolean) => void;
  onFocusTicket: (ticket: IssueTicket) => void;
  onCreateTicket: (payload: {
    title: string;
    description: string;
    priority: string;
    author: string;
  }) => Promise<void>;
  onPromoteClashToTicket: (clash: ClashView) => Promise<void>;
  onRevitPull: (targetPid: number, expectedDoc: string) => Promise<string | null>;
  onOpenPulled: (path: string) => Promise<void>;
}

export function InspectorSidebar({
  boot,
  client,
  projects,
  activeProject,
  activeDetail,
  sourcesCount,
  rightTab,
  onSelectRightTab,
  panelWidth,
  onPanelWidthChange,
  menu,
  menuRef,
  onToggleMenu,
  onCloseMenu,
  sceneIndex,
  selectedKeys,
  selectedSubpart,
  activeHighlightId,
  lossyByElementKey,
  displayState,
  viewportRef,
  userPresets,
  onSetUserPresets,
  metricsUpdatedAt,
  onSetMetricsUpdatedAt,
  ticketComposerOpen,
  onTicketComposerOpenChange,
  revitTargets,
  onSetRevitTargets,
  clashErrors,
  loadProjects,
  loadDetail,
  onOpenInFolder,
  onSearchPick,
  onSelectSubpart,
  onHighlightSubparts,
  onFocusClash,
  onDeselectKey,
  onClearSelection,
  onIsolateElements,
  onFocusTicket,
  onCreateTicket,
  onPromoteClashToTicket,
  onRevitPull,
  onOpenPulled,
}: Props) {
  const { t, tn } = useI18n();

  // Inspector resize. Pointer capture keeps the drag alive while it crosses the 3D iframe.
  const startPanelResize = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const handle = e.currentTarget;
    const startX = e.clientX;
    const startW = panelWidth;
    handle.setPointerCapture(e.pointerId);
    const onMove = (me: PointerEvent) =>
      onPanelWidthChange(clampPanel(startW + (startX - me.clientX)));
    const onEnd = () => {
      handle.removeEventListener("pointermove", onMove);
      handle.removeEventListener("lostpointercapture", onEnd);
    };
    handle.addEventListener("pointermove", onMove);
    handle.addEventListener("lostpointercapture", onEnd);
  };

  const openTicketsCount = activeProject.issues_open ?? 0;
  const drawingDefectsCount =
    activeDetail?.drawings?.defects.length ?? activeProject.drawings_defects_count ?? 0;
  const checksCount =
    clashErrors + drawingDefectsCount + (activeProject.has_untrusted_scripts ? 1 : 0);

  const revitLive = revitTargets.length > 0;
  const hasBaseline = Boolean(activeProject.baseline_path);
  const isComparingBaseline = activeProject.compare_project_id === BASELINE_COMPARE_ID;
  const compareTarget =
    activeProject.compare_project_id && !isComparingBaseline
      ? projects.find((p) => p.id === activeProject.compare_project_id) || null
      : null;
  const compareLabel = isComparingBaseline ? t("ctx.baseline") : compareTarget?.name || null;

  const tabs: Array<{
    id: RightTab;
    label: string;
    title: string;
    icon: ReactNode;
    count?: number;
    fail?: boolean;
    live?: boolean;
  }> = [
    {
      id: "properties",
      label: t("tab.properties"),
      title:
        selectedKeys.length > 0
          ? `${t("tab.properties")} (${selectedKeys.length})`
          : t("tab.properties"),
      icon: <Info size={15} />,
      count: selectedKeys.length,
    },
    { id: "metrics", label: t("tab.metrics"), title: t("tab.metrics"), icon: <BarChart3 size={15} /> },
    {
      id: "tickets",
      label: t("tab.tickets"),
      title: openTicketsCount > 0 ? `${t("tab.tickets")} (${openTicketsCount})` : t("tab.tickets"),
      icon: <MessageSquare size={15} />,
      count: openTicketsCount,
    },
    {
      id: "checks",
      label: t("tab.checks"),
      title: checksCount > 0 ? `${t("tab.checks")} (${checksCount})` : t("tab.checks"),
      icon: <ShieldCheck size={15} />,
      count: checksCount,
      fail: true,
    },
    { id: "view", label: t("tab.view"), title: t("tab.view"), icon: <Palette size={15} /> },
    {
      id: "revit",
      label: t("tab.revit"),
      title: `${t("tab.revit")} — ${
        revitLive
          ? t("revit.running", { sessions: tn("session", revitTargets.length) })
          : t("revit.notRunning")
      }`,
      icon: <Plug size={15} />,
      live: revitLive,
    },
  ];
  const activeTabInfo = tabs.find((tab) => tab.id === rightTab) || tabs[0];

  return (
    <>
      <div
        className="resizer"
        role="separator"
        aria-orientation="vertical"
        aria-label={t("inspector.resize")}
        aria-valuenow={panelWidth}
        tabIndex={0}
        onPointerDown={startPanelResize}
        onDoubleClick={() => onPanelWidthChange(PANEL_DEFAULT)}
        onKeyDown={(e) => {
          if (e.key === "ArrowLeft") onPanelWidthChange((w) => clampPanel(w + 16));
          if (e.key === "ArrowRight") onPanelWidthChange((w) => clampPanel(w - 16));
        }}
      />
      <aside className="frame inspector" style={{ width: `${panelWidth}px` }}>
        <div className="context">
          <div className="context-text">
            <div className="context-name" title={cleanPath(activeProject.source_path)}>
              {sourcesCount > 1 ? activeProject.name : basename(activeProject.source_path)}
            </div>
            <div className="context-meta" title={t("ctx.revision", { n: activeProject.revision })}>
              <span>
                {sourcesCount > 1
                  ? `${sourcesCount} ${t("mod.title").toLowerCase()}`
                  : FORMAT_LABEL[activeProject.source_kind] || activeProject.source_kind}
              </span>
              <span className="num">{tn("element", activeProject.elements_count)}</span>
              {activeProject.git_branch ? <span>{activeProject.git_branch}</span> : null}
              {compareLabel ? <span>{t("ctx.versus", { name: compareLabel })}</span> : null}
            </div>
          </div>

          {!boot.readOnly ? (
            <div className="context-actions">
              {boot.isTauri ? (
                <button
                  type="button"
                  className="icon-btn"
                  onClick={() => onOpenInFolder()}
                  title={t("ctx.openFolder")}
                  aria-label={t("ctx.openFolder")}
                >
                  <FolderOpen size={14} />
                </button>
              ) : null}
              <button
                type="button"
                className="icon-btn watch"
                aria-pressed={activeProject.watching}
                aria-label={t("ctx.watch")}
                onClick={async () => {
                  await client.toggleWatch(activeProject.id, !activeProject.watching);
                  await loadProjects();
                }}
                title={activeProject.watching ? t("ctx.watchOn") : t("ctx.watchOff")}
              >
                <Radar size={15} />
                <span className={`live-dot ${activeProject.watching ? "on" : ""}`} />
              </button>
              <button
                type="button"
                className="icon-btn"
                onClick={() => client.refreshProject(activeProject.id)}
                title={t("ctx.syncHint")}
                aria-label={t("ctx.sync")}
              >
                <RefreshCw size={14} className={activeProject.loading ? "spin" : ""} />
              </button>
              {projects.length > 1 || hasBaseline ? (
                <div className="anchor" ref={menu === "compare" ? menuRef : undefined}>
                  <button
                    type="button"
                    className={`icon-btn ${menu === "compare" || compareLabel ? "active" : ""}`}
                    aria-haspopup="menu"
                    aria-expanded={menu === "compare"}
                    aria-label={t("ctx.compare")}
                    title={t("ctx.compareHint")}
                    onClick={() => onToggleMenu("compare")}
                  >
                    <GitCompareArrows size={15} />
                  </button>
                  {menu === "compare" ? (
                    <div className="popover menu right" role="menu">
                      {[
                        { id: "", name: t("ctx.compareNone") },
                        ...(hasBaseline && activeProject.baseline_path
                          ? [
                              {
                                id: BASELINE_COMPARE_ID,
                                name: t("ctx.compareBaseline", {
                                  file: basename(activeProject.baseline_path),
                                }),
                              },
                            ]
                          : []),
                        ...projects.filter((p) => p.id !== activeProject.id),
                      ].map((p) => {
                        const on = (activeProject.compare_project_id || "") === p.id;
                        return (
                          <button
                            key={p.id || "none"}
                            type="button"
                            role="menuitemradio"
                            aria-checked={on}
                            onClick={async () => {
                              onCloseMenu();
                              await client.setCompare(activeProject.id, p.id || null);
                              await loadProjects();
                              await loadDetail(activeProject.id);
                            }}
                          >
                            <span className="menu-check">{on ? <Check size={14} /> : null}</span>
                            <span>{p.name}</span>
                          </button>
                        );
                      })}
                    </div>
                  ) : null}
                </div>
              ) : null}
            </div>
          ) : null}
        </div>

        {activeProject.last_error ? (
          <div className="note note-fail context-error" role="alert">
            {cleanPath(activeProject.last_error)}
          </div>
        ) : null}

        <nav className="ptabs" role="tablist" aria-label={t("inspector.label")}>
          {tabs.map((tab) => (
            <button
              key={tab.id}
              type="button"
              role="tab"
              data-tab={tab.id}
              aria-selected={rightTab === tab.id}
              aria-label={tab.title}
              title={tab.title}
              className={`ptab ${rightTab === tab.id ? "active" : ""}`}
              onClick={() => onSelectRightTab(tab.id)}
            >
              {tab.icon}
              {tab.count ? (
                <span className={`ptab-num num ${tab.fail ? "txt-fail" : ""}`}>{tab.count}</span>
              ) : null}
              {tab.live ? <span className="live-dot on" /> : null}
            </button>
          ))}
        </nav>

        <div className="panel-tab-title" aria-hidden="true">
          {activeTabInfo.label}
        </div>

        <div className="panel-scroll" key={activeProject.id}>
          <div className="tab-pane" hidden={rightTab !== "properties"}>
            <PropertiesPanel
              project={activeProject}
              elements={sceneIndex?.id === activeProject.id ? sceneIndex.elements : null}
              storeysCount={sceneIndex?.id === activeProject.id ? sceneIndex.levels.length : 0}
              selectedKeys={selectedKeys}
              selectedSubpart={selectedSubpart}
              activeHighlightId={activeHighlightId}
              lossyByElementKey={lossyByElementKey}
              clashReport={activeDetail?.clash || null}
              drawings={activeDetail?.drawings || null}
              onFocusElement={onSearchPick}
              onSelectSubpart={onSelectSubpart}
              onHighlightSubparts={onHighlightSubparts}
              onFocusClash={onFocusClash}
              onDeselectKey={onDeselectKey}
              onClearSelection={onClearSelection}
            />
          </div>

          <div className="tab-pane" hidden={rightTab !== "metrics"}>
            <MetricsPanel
              project={activeProject}
              metrics={activeDetail?.metrics || null}
              history={activeDetail?.history || []}
              dashboard={activeDetail?.dashboard || {}}
              userPresets={userPresets}
              metricsUpdatedAt={metricsUpdatedAt}
              readOnly={boot.readOnly}
              activeHighlightId={activeHighlightId}
              onIsolateElements={onIsolateElements}
              onSaveDashboard={async (nextDash) => {
                await client.updateDashboard(activeProject.id, nextDash);
                await loadDetail(activeProject.id);
              }}
              onReloadDashboard={async () => {
                await client.reloadDashboard(activeProject.id);
                const res = await client.listMetricPresets().catch(() => null);
                if (res?.user) onSetUserPresets(res.user);
                await loadDetail(activeProject.id);
                onSetMetricsUpdatedAt(Date.now());
              }}
              onSaveUserPreset={async (slug, title, mode) => {
                await client.saveMetricPreset(slug, {
                  title,
                  project_id: activeProject.id,
                  mode,
                  overwrite: true,
                });
                const res = await client.listMetricPresets().catch(() => null);
                if (res?.user) onSetUserPresets(res.user);
              }}
              onOpenDashboardFile={async (target) => {
                await client.openDashboardFile(activeProject.id, target);
              }}
              onChangeMetricsScope={async (sourceId) => {
                await client.setMetricsScope(activeProject.id, sourceId);
                await loadProjects();
                await loadDetail(activeProject.id);
              }}
            />
          </div>

          <div className="tab-pane" hidden={rightTab !== "tickets"}>
            <TicketsPanel
              issues={activeDetail?.issues || []}
              selectedKeys={selectedKeys}
              exportBcfUrl={client.exportBcfUrl(activeProject.id)}
              composerOpen={ticketComposerOpen}
              onComposerOpenChange={onTicketComposerOpenChange}
              onFocusTicket={onFocusTicket}
              onCreateTicket={onCreateTicket}
              onUpdateStatus={async (issueId, status) => {
                await client.updateIssue(activeProject.id, issueId, { status });
                await loadDetail(activeProject.id);
                await loadProjects();
              }}
              onAddComment={async (issueId, body, author) => {
                await client.addComment(activeProject.id, issueId, body, author);
                await loadDetail(activeProject.id);
              }}
            />
          </div>

          <div className="tab-pane" hidden={rightTab !== "checks"}>
            <ChecksPanel
              project={activeProject}
              elements={sceneIndex?.id === activeProject.id ? sceneIndex.elements : null}
              clashReport={activeDetail?.clash || null}
              mapCheckReport={activeDetail?.map_check || null}
              drawings={activeDetail?.drawings || null}
              untrustedScripts={activeDetail?.untrusted_scripts || []}
              readOnly={boot.readOnly}
              onRunClash={async (opts) => {
                await client.runClash(activeProject.id, opts);
                await loadDetail(activeProject.id);
                await loadProjects();
              }}
              onRunMapCheck={async () => {
                await client.runMapCheck(activeProject.id);
                await loadDetail(activeProject.id);
              }}
              onFocusClash={onFocusClash}
              onPromoteClashToTicket={onPromoteClashToTicket}
              onApproveScript={async (scriptId) => {
                await client.approveScript(activeProject.id, scriptId);
                await loadDetail(activeProject.id);
                await loadProjects();
              }}
            />
          </div>

          <div className="tab-pane" hidden={rightTab !== "view"}>
            <ViewPanel
              display={displayState}
              onColorMode={(mode) => viewportRef.current?.setColorMode(mode)}
              onLensRule={(rule, paramKey) => viewportRef.current?.setLensRule(rule, paramKey)}
              onLensFocus={(key) => viewportRef.current?.setLensFocus(key)}
              onSun={(sun) => viewportRef.current?.setSun(sun)}
              onEdges={(enabled) => viewportRef.current?.setEdges(enabled)}
              onXRay={(enabled) => viewportRef.current?.setXRay(enabled)}
              onConnectors={(enabled) => viewportRef.current?.setConnectors(enabled)}
            />
          </div>

          <div className="tab-pane" hidden={rightTab !== "revit"}>
            <RevitSyncPanel
              project={activeProject}
              targets={revitTargets}
              readOnly={boot.readOnly}
              onRefreshTargets={async () => {
                onSetRevitTargets(await client.listRevitTargets());
              }}
              onGuard={async (action, docPattern) => {
                await client.revitGuard(action, docPattern);
                onSetRevitTargets(await client.listRevitTargets());
              }}
              onPlan={(req) =>
                client.revitPlan({
                  project_id: activeProject.id,
                  ...req,
                })
              }
              onApply={(ticket, confirmDeletes) => client.revitApply(ticket, confirmDeletes)}
              onCapture={(pid, doc) => client.revitCaptureBlobUrl(pid, doc)}
              onPull={onRevitPull}
              onOpenPulled={onOpenPulled}
            />
          </div>
        </div>
      </aside>
    </>
  );
}
