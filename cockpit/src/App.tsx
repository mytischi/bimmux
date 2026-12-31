import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { readClashReport, type ClashView } from "./checks";
import { useI18n } from "./i18n";
import type { MultiSelectKey } from "./types";
import { CommandPalette, type PaletteCommand } from "./components/CommandPalette";
import { InspectorSidebar } from "./components/InspectorSidebar";
import { LossyBanner } from "./components/LossyBanner";
import { ModelsPanel } from "./components/ModelsPanel";
import type { SearchBarHandle } from "./components/SearchBar";
import { SettingsModal } from "./components/SettingsModal";
import { DropOverlays, ManualPathModal, WelcomeOverlay } from "./components/ShellOverlays";
import { StatusBar } from "./components/StatusBar";
import { TopBar } from "./components/TopBar";
import {
  ViewportHost,
  type ViewportHostHandle,
  type ViewportLook,
} from "./components/ViewportHost";
import { useDismiss } from "./components/ui";
import {
  EDITABLE,
  NATIVE_MENU_AREAS,
  PANEL_DEFAULT,
  VIEWPORT_SHORTCUT_KEYS,
  computeMascotState,
  readLook,
  runTauriWindowAction,
  type AppMenu,
  type RightTab,
} from "./app/cockpitUtils";
import { buildPaletteCommands } from "./app/paletteCommands";
import { useCockpitBackend } from "./app/useCockpitBackend";
import { useProjectFileActions } from "./app/useProjectFileActions";
import { useViewportBridge } from "./app/useViewportBridge";

export function App() {
  const { t, lang } = useI18n();

  const [theme, setTheme] = useState<"dark" | "light">(() =>
    localStorage.getItem("bimmux_cockpit_theme") === "light" ? "light" : "dark"
  );
  const [autoWatch, setAutoWatch] = useState(
    () => localStorage.getItem("bimmux_cockpit_autowatch") !== "0"
  );
  const [multiSelectKey, setMultiSelectKey] = useState<MultiSelectKey>(() =>
    localStorage.getItem("bimmux_cockpit_multiselect") === "shift" ? "shift" : "ctrl"
  );
  const [hoverTooltip, setHoverTooltip] = useState(
    () => localStorage.getItem("bimmux_cockpit_hover_tooltip") !== "0"
  );
  const [initialLook] = useState<ViewportLook>(readLook);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [rightTab, setRightTab] = useState<RightTab>("metrics");
  const [panelOpen, setPanelOpen] = useState(true);
  const [treeOpen, setTreeOpen] = useState(false);
  const [modelsOpen, setModelsOpen] = useState(false);
  const [panelWidth, setPanelWidth] = useState(PANEL_DEFAULT);
  const [ticketComposerOpen, setTicketComposerOpen] = useState(false);
  const autoOpenedModelsForRef = useRef<Set<string>>(new Set());

  // One popover at a time across header and inspector
  const [menu, setMenu] = useState<AppMenu | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  useDismiss(menu !== null, menuRef, closeMenu);
  const toggleMenu = (m: AppMenu) => setMenu((cur) => (cur === m ? null : m));

  const viewportRef = useRef<ViewportHostHandle | null>(null);
  const searchRef = useRef<SearchBarHandle | null>(null);

  const backend = useCockpitBackend(rightTab);
  const { boot, bootErr, client, projects, activeId, activeIdRef, detail, loadProjects, loadDetail } =
    backend;

  const activeProject = useMemo(
    () => projects.find((p) => p.id === activeId) || null,
    [projects, activeId]
  );

  // Detail belongs to exactly one project; never show the previous tab's numbers
  const activeDetail = detail && detail.summary.id === activeId ? detail : null;
  const parsedClash = useMemo(
    () => readClashReport(activeDetail?.clash || null),
    [activeDetail?.clash]
  );
  const clashErrors = Math.max(
    activeProject?.clashes_errors ?? 0,
    parsedClash.summary?.errors ?? 0
  );

  const fileActions = useProjectFileActions({
    boot,
    client,
    activeProject,
    activeIdRef,
    autoWatch,
    loadProjects,
    loadDetail,
    setActiveId: backend.setActiveId,
    setModelsOpen,
  });

  const viewport = useViewportBridge(viewportRef, activeId, activeProject);

  // Apply theme class on document root and persist preferences
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem("bimmux_cockpit_theme", theme);
  }, [theme]);

  useEffect(() => {
    localStorage.setItem("bimmux_cockpit_autowatch", autoWatch ? "1" : "0");
  }, [autoWatch]);

  useEffect(() => {
    localStorage.setItem("bimmux_cockpit_multiselect", multiSelectKey);
  }, [multiSelectKey]);

  useEffect(() => {
    localStorage.setItem("bimmux_cockpit_hover_tooltip", hoverTooltip ? "1" : "0");
  }, [hoverTooltip]);

  // The WebView's own menu (Back, Refresh, Save as, Print) has no place in a desktop tool
  useEffect(() => {
    const onContextMenu = (e: MouseEvent) => {
      if (!(e.target as Element | null)?.closest?.(NATIVE_MENU_AREAS)) e.preventDefault();
    };
    document.addEventListener("contextmenu", onContextMenu);
    return () => document.removeEventListener("contextmenu", onContextMenu);
  }, []);

  // Ctrl+K / Cmd+K opens global Omnibox; "/" focuses search; viewport shortcuts keep working after clicking any React panel.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      if ((e.ctrlKey || e.metaKey) && !e.altKey) {
        const lower = e.key.toLowerCase();
        if (lower === "k" || e.code === "KeyK") {
          e.preventDefault();
          setPaletteOpen((v) => !v);
          return;
        }
        return;
      }
      if (e.altKey) return;
      const target = e.target as Element | null;
      if (target?.closest?.(`${EDITABLE}, [role="dialog"]`)) return;
      if (e.key === "/" || (e.code === "Slash" && !e.shiftKey)) {
        e.preventDefault();
        searchRef.current?.focus();
        return;
      }
      if (
        !activeIdRef.current ||
        settingsOpen ||
        paletteOpen ||
        fileActions.openModalMode !== null ||
        menu !== null
      ) {
        return;
      }
      if (target?.closest?.('[role="combobox"], [role="listbox"], [role="menu"]')) return;

      if (e.key === "Tab") {
        // Forward Tab for curtain-wall sub-part cycling when focus is on the shell/canvas, not a form button.
        const onInteractive = Boolean(target?.closest?.('button, a, [role="tab"], [tabindex]'));
        if (!onInteractive) {
          e.preventDefault();
          viewportRef.current?.sendShortcut("Tab", e.shiftKey);
        }
        return;
      }

      let k = e.key === "Escape" ? "Escape" : e.key.toLowerCase();
      if (k !== "Escape" && !/^[a-z0-9]$/.test(k)) {
        if (/^Key[A-Z]$/.test(e.code)) k = e.code.slice(3).toLowerCase();
        else if (/^Digit[0-9]$/.test(e.code)) k = e.code.slice(5);
      }
      if (!VIEWPORT_SHORTCUT_KEYS.has(k)) return;
      if (e.shiftKey && k !== "h") return;

      e.preventDefault();
      viewportRef.current?.sendShortcut(k, e.shiftKey);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [activeIdRef, settingsOpen, paletteOpen, fileActions.openModalMode, menu]);

  // Auto-expand Models dock the first time a project with >1 sources becomes active
  useEffect(() => {
    if (!activeProject) return;
    if (
      (activeProject.sources?.length ?? 0) > 1 &&
      !autoOpenedModelsForRef.current.has(activeProject.id)
    ) {
      autoOpenedModelsForRef.current.add(activeProject.id);
      setModelsOpen(true);
    }
  }, [activeProject?.id, activeProject?.sources?.length]);

  const focusSearch = useCallback(() => searchRef.current?.focus(), []);
  const toggleCommandPalette = useCallback(() => setPaletteOpen((v) => !v), []);
  const openPropertiesTab = useCallback(() => {
    setPanelOpen(true);
    setRightTab("properties");
  }, []);
  const handleToggleTree = useCallback(() => {
    setTreeOpen((prev) => {
      const next = !prev;
      viewportRef.current?.setSidebarOpen(next);
      return next;
    });
  }, []);

  // Workspace health behind the small statusbar signature
  const mascotState = useMemo(
    () => computeMascotState(boot, activeProject, clashErrors, backend.lanInfo),
    [boot, activeProject, clashErrors, backend.lanInfo, lang]
  );

  const handleCreateTicket = useCallback(
    async (payload: {
      title: string;
      description: string;
      priority: string;
      author: string;
    }) => {
      if (!client || !activeProject) return;
      const vs = await viewportRef.current?.requestViewState();
      const sec = vs?.sectionBox as { enabled?: boolean } | undefined;
      await client.createIssue(activeProject.id, {
        ...payload,
        element_keys: viewport.selectedKeys,
        camera_state: vs?.camera || undefined,
        section_box: sec?.enabled ? vs?.sectionBox : undefined,
      });
      await loadDetail(activeProject.id);
      await loadProjects();
    },
    [client, activeProject, viewport.selectedKeys, loadDetail, loadProjects]
  );

  const handlePromoteClashToTicket = useCallback(
    async (clash: ClashView) => {
      if (!client || !activeProject) return;
      const { a, b } = clash;
      const vs = await viewportRef.current?.requestViewState();
      const sec = vs?.sectionBox as { enabled?: boolean } | undefined;
      await client.createIssue(activeProject.id, {
        title: t("t.clashTitle", { a, b }),
        description: clash.message || t("t.clashBody"),
        priority: clash.severity === "warn" ? "medium" : "high",
        element_keys: [a, b].filter(Boolean),
        camera_state: vs?.camera || undefined,
        section_box: sec?.enabled ? vs?.sectionBox : undefined,
        clash_id: clash.id || null,
      });
      setRightTab("tickets");
      await loadDetail(activeProject.id);
      await loadProjects();
    },
    [client, activeProject, loadDetail, loadProjects, t]
  );

  const paletteCommands = useMemo(
    (): PaletteCommand[] =>
      buildPaletteCommands({
        activeProject,
        displayState: viewport.displayState,
        readOnly: boot?.readOnly,
        client,
        engine: viewport.engine,
        theme,
        lossyCount: viewport.activeLossy.count,
        lossyElementKeysCount: viewport.activeLossy.elementKeys.length,
        viewportRef,
        onToggleLossyHighlight: viewport.handleToggleLossyHighlight,
        onToggleLossyIsolate: viewport.handleToggleLossyIsolate,
        onUnhideAll: viewport.handleUnhideAll,
        onOpenProperties: openPropertiesTab,
        setModelsOpen,
        setPanelOpen,
        setTheme,
        setSettingsOpen,
      }),
    [
      activeProject,
      viewport.displayState,
      boot?.readOnly,
      client,
      viewport.engine,
      theme,
      viewport.activeLossy.count,
      viewport.activeLossy.elementKeys.length,
      viewport.handleToggleLossyHighlight,
      viewport.handleToggleLossyIsolate,
      viewport.handleUnhideAll,
      openPropertiesTab,
      lang,
    ]
  );

  if (bootErr) {
    return (
      <div className="boot-screen">
        <p>{t("boot.failed")}</p>
        <p className="mono muted">{bootErr}</p>
      </div>
    );
  }

  if (!client || !boot) {
    return (
      <div className="boot-screen">
        <p className="muted">{t("boot.starting")}</p>
      </div>
    );
  }

  const sourcesCount = activeProject?.sources?.length ?? 1;

  return (
    <div className="cockpit-root">
      <DropOverlays
        dragZone={fileActions.dragZone}
        activeProject={activeProject}
        dropError={fileActions.dropError}
        onDismissDropError={() => fileActions.setDropError(null)}
      />

      {/* Top header: projects on the left, utilities on the right */}
      <TopBar
        boot={boot}
        projects={projects}
        activeId={activeId}
        activeProject={activeProject}
        sourcesCount={sourcesCount}
        treeOpen={treeOpen}
        modelsOpen={modelsOpen}
        panelOpen={panelOpen}
        settingsOpen={settingsOpen}
        menu={menu}
        menuRef={menuRef}
        searchRef={searchRef}
        sceneIndex={viewport.sceneIndex}
        lanInfo={backend.lanInfo}
        lanBusy={backend.lanBusy}
        onToggleTree={handleToggleTree}
        onSelectProject={backend.setActiveId}
        onCloseProject={backend.handleCloseProject}
        onReorderProjects={backend.handleReorder}
        onToggleMenu={toggleMenu}
        onCloseMenu={closeMenu}
        onOpenDialog={fileActions.handleOpenDialog}
        onToggleModels={() => setModelsOpen((v) => !v)}
        onSearchPick={viewport.handleSearchPick}
        onSearchIsolate={viewport.handleSearchIsolate}
        onOpenPalette={() => setPaletteOpen(true)}
        onToggleLanShare={backend.toggleLanShare}
        onOpenSettings={() => setSettingsOpen(true)}
        onTogglePanel={() => setPanelOpen((v) => !v)}
        onWindowAction={(kind) => runTauriWindowAction(boot.isTauri, kind)}
      />

      {/* Recessed shell: collapsible Models dock, framed 3D stage, and inspector */}
      <main className="workspace">
        {activeProject && modelsOpen ? (
          <ModelsPanel
            project={activeProject}
            hiddenSources={viewport.hiddenSources}
            ghostSources={viewport.ghostSources}
            isolatedSourceId={viewport.isolatedSourceId}
            readOnly={boot.readOnly}
            isTauri={boot.isTauri}
            onClose={() => setModelsOpen(false)}
            onToggleVisibility={viewport.handleToggleSourceVisibility}
            onToggleGhost={viewport.handleToggleSourceGhost}
            onToggleIsolate={viewport.handleToggleSourceIsolate}
            onFocusSource={viewport.handleFocusSource}
            onAddModels={() => fileActions.handleOpenDialog("add")}
            onRefreshSource={async (sid) => {
              await client.refreshSource(activeProject.id, sid);
              await loadProjects();
              await loadDetail(activeProject.id);
            }}
            onPatchSource={async (sid, patch) => {
              await client.patchSource(activeProject.id, sid, patch);
              await loadProjects();
              await loadDetail(activeProject.id);
            }}
            onReorderSources={async (ids) => {
              await client.reorderSources(activeProject.id, ids);
              await loadProjects();
              await loadDetail(activeProject.id);
            }}
            onRemoveSource={async (sid) => {
              await client.removeSource(activeProject.id, sid);
              viewport.clearRemovedSource(sid);
              await loadProjects();
              await loadDetail(activeProject.id);
            }}
            onRevealSource={(path) => fileActions.handleOpenInFolder(path)}
            onSaveConfig={async () => {
              const res = await client.saveProjectConfig(activeProject.id);
              await loadProjects();
              return res.path;
            }}
          />
        ) : null}

        <section className="frame stage">
          {activeProject && viewport.activeLossy.count > 0 ? (
            <LossyBanner
              summary={viewport.activeLossy}
              activeHighlightId={viewport.activeHighlightId}
              onToggleHighlight={viewport.handleToggleLossyHighlight}
              onToggleIsolate={viewport.handleToggleLossyIsolate}
              onHighlightReason={viewport.handleHighlightLossyReason}
            />
          ) : null}

          <ViewportHost
            ref={viewportRef}
            client={client}
            activeProject={activeProject}
            loadingProgress={
              activeProject ? backend.progressByProject[activeProject.id] || null : null
            }
            theme={theme}
            initialLook={initialLook}
            multiSelectKey={multiSelectKey}
            hoverTooltip={hoverTooltip}
            clashReport={activeDetail?.clash || null}
            selectedKeys={viewport.selectedKeys}
            isolatedCount={viewport.isolatedCount}
            viewerIsolated={Boolean(viewport.displayState?.isolated)}
            viewerIsolatedCount={viewport.displayState?.isolatedCount ?? 0}
            hiddenCount={viewport.displayState?.hiddenCount ?? 0}
            allSelectedHidden={Boolean(viewport.displayState?.allSelectedHidden)}
            selectionIsolated={Boolean(viewport.displayState?.selectionIsolated)}
            onSelectionChanged={viewport.handleSelectionChanged}
            onDisplayStateChange={viewport.handleDisplayStateChange}
            onHideSelection={viewport.handleHideSelection}
            onIsolateSelection={viewport.handleIsolateSelection}
            onFitSectionToSelection={viewport.handleFitSectionToSelection}
            onClearSelection={viewport.handleClearSelection}
            onClearHostFocus={viewport.handleClearHostFocus}
            onUnhideAll={viewport.handleUnhideAll}
            onCreateTicketFromSelection={() => {
              setPanelOpen(true);
              setRightTab("tickets");
              setTicketComposerOpen(true);
            }}
            onSceneLoaded={viewport.handleSceneLoaded}
            onSearchShortcut={focusSearch}
            onCommandPaletteShortcut={toggleCommandPalette}
            onOpenProperties={openPropertiesTab}
            onDrawerOpenChange={setTreeOpen}
            onEngineChange={viewport.setEngine}
          />

          {!activeProject ? (
            <WelcomeOverlay
              readOnly={boot.readOnly}
              isTauri={boot.isTauri}
              onOpenDialog={(mode) => fileActions.handleOpenDialog(mode)}
            />
          ) : null}
        </section>

        {activeProject && panelOpen ? (
          <InspectorSidebar
            boot={boot}
            client={client}
            projects={projects}
            activeProject={activeProject}
            activeDetail={activeDetail}
            sourcesCount={sourcesCount}
            rightTab={rightTab}
            onSelectRightTab={setRightTab}
            panelWidth={panelWidth}
            onPanelWidthChange={setPanelWidth}
            menu={menu}
            menuRef={menuRef}
            onToggleMenu={toggleMenu}
            onCloseMenu={closeMenu}
            sceneIndex={viewport.sceneIndex}
            selectedKeys={viewport.selectedKeys}
            selectedSubpart={viewport.selectedSubpart}
            activeHighlightId={viewport.activeHighlightId}
            lossyByElementKey={viewport.activeLossy.byElementKey}
            displayState={viewport.displayState}
            viewportRef={viewportRef}
            userPresets={backend.userPresets}
            onSetUserPresets={backend.setUserPresets}
            metricsUpdatedAt={backend.metricsUpdatedAt}
            onSetMetricsUpdatedAt={backend.setMetricsUpdatedAt}
            ticketComposerOpen={ticketComposerOpen}
            onTicketComposerOpenChange={setTicketComposerOpen}
            revitTargets={backend.revitTargets}
            onSetRevitTargets={backend.setRevitTargets}
            clashErrors={clashErrors}
            loadProjects={loadProjects}
            loadDetail={loadDetail}
            onOpenInFolder={fileActions.handleOpenInFolder}
            onSearchPick={viewport.handleSearchPick}
            onSelectSubpart={viewport.handleSelectSubpart}
            onHighlightSubparts={viewport.handleHighlightSubparts}
            onFocusClash={viewport.handleFocusClash}
            onDeselectKey={viewport.handleDeselectKey}
            onClearSelection={viewport.handleClearSelection}
            onIsolateElements={viewport.handleIsolateElements}
            onFocusTicket={viewport.handleFocusTicket}
            onCreateTicket={handleCreateTicket}
            onPromoteClashToTicket={handlePromoteClashToTicket}
            onRevitPull={fileActions.handleRevitPull}
            onOpenPulled={fileActions.openProjectPath}
          />
        ) : null}
      </main>

      <StatusBar
        activities={backend.activities}
        engine={viewport.engine}
        mascotState={mascotState}
        version={boot.version}
        menu={menu}
        menuRef={menuRef}
        onToggleMenu={toggleMenu}
      />

      {settingsOpen ? (
        <SettingsModal
          theme={theme}
          onThemeChange={setTheme}
          autoWatch={autoWatch}
          onAutoWatchChange={setAutoWatch}
          multiSelectKey={multiSelectKey}
          onMultiSelectKeyChange={setMultiSelectKey}
          hoverTooltip={hoverTooltip}
          onHoverTooltipChange={setHoverTooltip}
          readOnly={boot.readOnly}
          onClose={() => setSettingsOpen(false)}
        />
      ) : null}

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        commands={paletteCommands}
        elements={
          activeProject && viewport.sceneIndex?.id === activeProject.id
            ? viewport.sceneIndex.elements
            : null
        }
        clashes={parsedClash.clashes}
        tickets={activeDetail?.issues || []}
        onPickElement={viewport.handleSearchPick}
        onPickClash={(c) => viewport.handleFocusClash(c.a, c.b)}
        onPickTicket={(tk) => {
          setPanelOpen(true);
          setRightTab("tickets");
          viewport.handleFocusTicket(tk);
        }}
      />

      {/* Path prompt for browser mode, where no native file dialog exists */}
      {fileActions.openModalMode !== null ? (
        <ManualPathModal
          mode={fileActions.openModalMode}
          manualPath={fileActions.manualPath}
          manualErr={fileActions.manualErr}
          onChangePath={fileActions.setManualPath}
          onSubmit={fileActions.submitManualPath}
          onClose={() => fileActions.setOpenModalMode(null)}
        />
      ) : null}
    </div>
  );
}
