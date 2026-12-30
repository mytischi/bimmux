import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import {
  Eye,
  EyeOff,
  Focus,
  MessageSquarePlus,
  RotateCcw,
  Scissors,
  X,
} from "lucide-react";
import type { CockpitClient } from "../api";
import { toViewerClashes } from "../checks";
import { useI18n } from "../i18n";
import type {
  CameraStateZup,
  CurtainSubpart,
  LensRule,
  LoadingProgress,
  LossySummary,
  MultiSelectKey,
  ProjectTabSummary,
  SceneDiagnostic,
  SceneElement,
  SceneLevel,
  SunState,
  ViewStateZup,
  ViewportDisplayState,
} from "../types";

type Rgba = [number, number, number, number];
interface KeyOptions {
  ghostRest?: boolean;
  fit?: boolean;
  colorRgba?: Rgba;
}

export interface ViewportHostHandle {
  hideKeys: (keys: string[], opts?: { toggle?: boolean }) => void;
  isolateKeys: (keys: string[] | null, opts?: KeyOptions) => void;
  highlightKeys: (keys: string[], opts?: KeyOptions) => void;
  selectSubpart: (parentSyncKey: string, subpartId: string | null, focus?: boolean) => void;
  highlightSubparts: (subpartIds: string[], opts?: KeyOptions) => void;
  setSourceVisibility: (sourceId: string, visible: boolean) => void;
  setSourceGhost: (sourceId: string, ghost: boolean) => void;
  isolateSource: (sourceId: string | null) => void;
  focusSource: (sourceId: string) => void;
  /** Select one element and fly the camera to it. */
  focusElement: (syncKey: string, isolate?: boolean) => void;
  setCameraState: (state: CameraStateZup, animate?: boolean) => void;
  setPreset: (preset: string) => void;
  setPlan2d: (enabled: boolean) => void;
  setColorMode: (mode: "kind" | "mono" | "diff" | "lens") => void;
  setLensRule: (rule: LensRule, paramKey?: string) => void;
  setLensFocus: (key: string | null) => void;
  setSun: (sun: Partial<SunState>) => void;
  setProjection: (ortho: boolean) => void;
  setEdges: (enabled: boolean) => void;
  setXRay: (enabled: boolean) => void;
  setConnectors: (enabled: boolean) => void;
  setSectionBox: (opts: { enabled?: boolean; action?: "reset" | "fitSelection" }) => void;
  setSectionBoxState: (sectionBox: unknown) => void;
  setSectionPlane: (opts: {
    enabled?: boolean;
    mode?: "box" | "plane";
    axis?: "x" | "y" | "z";
    position?: number;
    flipped?: boolean;
  }) => void;
  fitSectionToSelection: () => void;
  clearSelection: () => void;
  deselectKey: (syncKey: string) => void;
  setSelection: (syncKeys: string[]) => void;
  setSidebarOpen: (open: boolean) => void;
  sendShortcut: (key: string, shiftKey?: boolean) => void;
  setMeasureMode: (enabled: boolean) => void;
  clearMeasurements: () => void;
  unhideAll: () => void;
  exportPng: () => void;
  switchEngine: () => void;
  requestCameraState: () => Promise<CameraStateZup | null>;
  requestViewState: () => Promise<ViewStateZup | null>;
  setViewState: (state: ViewStateZup, animate?: boolean) => void;
}

/** Presentation settings persisted across sessions by the Cockpit. */
export interface ViewportLook {
  monochrome: boolean;
  sun: Partial<SunState> | null;
}

interface Props {
  client: CockpitClient;
  activeProject: ProjectTabSummary | null;
  loadingProgress?: LoadingProgress | null;
  theme: "dark" | "light";
  initialLook: ViewportLook;
  multiSelectKey: MultiSelectKey;
  hoverTooltip: boolean;
  /** Clash report of the active project, or null while it is loading or has never been run. */
  clashReport: Record<string, unknown> | null;
  selectedKeys: string[];
  isolatedCount: number;
  viewerIsolated: boolean;
  viewerIsolatedCount: number;
  hiddenCount: number;
  allSelectedHidden: boolean;
  selectionIsolated: boolean;
  onSelectionChanged: (keys: string[], selectedSubpart: CurtainSubpart | null) => void;
  onDisplayStateChange: (state: ViewportDisplayState) => void;
  onHideSelection: () => void;
  onIsolateSelection: () => void;
  onFitSectionToSelection: () => void;
  onClearSelection: () => void;
  onClearHostFocus: () => void;
  onUnhideAll: () => void;
  onCreateTicketFromSelection: () => void;
  onSceneLoaded: (
    projectId: string,
    elements: SceneElement[],
    levels: SceneLevel[],
    diagnostics: SceneDiagnostic[],
    lossySummary: LossySummary | null
  ) => void;
  onSearchShortcut: () => void;
  onCommandPaletteShortcut?: () => void;
  onOpenProperties?: () => void;
  onDrawerOpenChange?: (open: boolean) => void;
  onEngineChange?: (engine: string) => void;
}

const RETRY_MS = 450;
const MAX_RETRIES = 4;
const VIEW_STATE_TIMEOUT_MS = 650;

/** The server has a compiled scene for this project. Older backends do not say so explicitly. */
function isSceneReady(p: ProjectTabSummary): boolean {
  if (p.scene_ready !== undefined) return p.scene_ready;
  return !p.loading && p.revision > 0;
}

const sceneKey = (p: ProjectTabSummary) => {
  const srcSig = (p.sources || [])
    .map(
      (s) =>
        `${s.id}@${s.revision}:${s.geom_etag}:${s.offset_mm.join(",")}:${s.rotation_deg}`
    )
    .join("|");
  return `${p.id}:${p.scene_revision ?? p.revision}:${p.geom_etag}:${p.meta_etag}:${srcSig}`;
};

/**
 * Single persistent shared WebGPU/WebGL2 `bimmux-view` stage across ALL project tabs.
 * Never destroys the iframe on tab switch -> 1x VRAM, instant CPU LRU BPV1 buffer hot-swap.
 */
export const ViewportHost = forwardRef<ViewportHostHandle, Props>(function ViewportHost(
  {
    client,
    activeProject,
    loadingProgress = null,
    theme,
    initialLook,
    multiSelectKey,
    hoverTooltip,
    clashReport,
    selectedKeys,
    isolatedCount,
    viewerIsolated,
    viewerIsolatedCount,
    hiddenCount,
    allSelectedHidden,
    selectionIsolated,
    onSelectionChanged,
    onDisplayStateChange,
    onHideSelection,
    onIsolateSelection,
    onFitSectionToSelection,
    onClearSelection,
    onClearHostFocus,
    onUnhideAll,
    onCreateTicketFromSelection,
    onSceneLoaded,
    onSearchShortcut,
    onCommandPaletteShortcut,
    onOpenProperties,
    onDrawerOpenChange,
    onEngineChange,
  },
  ref
) {
  const { t, tn, lang } = useI18n();
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const chipsRef = useRef<HTMLDivElement | null>(null);
  const initialThemeRef = useRef(theme);
  const initialLangRef = useRef(lang);
  const initialLookRef = useRef(initialLook);
  const appliedLookRef = useRef(false);
  const [iframeReady, setIframeReady] = useState(false);
  const [swapping, setSwapping] = useState(false);
  const [failed, setFailed] = useState(false);
  const [retryNonce, setRetryNonce] = useState(0);
  const [stageWidth, setStageWidth] = useState(0);
  const [chipsNaturalWidth, setChipsNaturalWidth] = useState(0);
  const [drawer, setDrawer] = useState({
    open: false,
    width: 268,
    collapsedWidth: 0,
    pillsBottom: 0,
    pillsLeft: 0,
    pillsRight: 0,
  });

  /** Project whose model is on screen right now. Lags behind `activeProject` while one loads. */
  const [shownId, setShownId] = useState<string | null>(null);
  const shownIdRef = useRef<string | null>(null);
  const shownKeyRef = useRef("");
  const lastActiveIdRef = useRef<string | null>(null);

  const tabViewStatesRef = useRef<Map<string, ViewStateZup>>(new Map());
  const pendingViewRequests = useRef<Map<string, (st: ViewStateZup | null) => void>>(new Map());

  const clashReportRef = useRef(clashReport);
  clashReportRef.current = clashReport;

  const postToViewer = (msg: Record<string, unknown>, transfer?: Transferable[]) => {
    const win = iframeRef.current?.contentWindow;
    if (!win) return;
    try {
      win.postMessage(msg, client.boot.httpBase, transfer);
    } catch {
      try {
        win.postMessage(msg, "*");
      } catch {
        // ignore
      }
    }
  };

  /**
   * Camera and section box of the model on screen. Both requests go out together: a viewer
   * that knows `requestViewState` answers it first, an older one only answers the camera.
   */
  const requestViewState = (): Promise<ViewStateZup | null> =>
    new Promise((resolve) => {
      const reqId = `view-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
      const finish = (st: ViewStateZup | null) => {
        window.clearTimeout(timer);
        pendingViewRequests.current.delete(reqId);
        resolve(st);
      };
      const timer = window.setTimeout(() => finish(null), VIEW_STATE_TIMEOUT_MS);
      pendingViewRequests.current.set(reqId, finish);
      postToViewer({ type: "bimmux:requestViewState", reqId });
      postToViewer({ type: "bimmux:requestCameraState", reqId });
    });

  const postKeys = (type: string, keys: string[], opts: KeyOptions) =>
    postToViewer({
      type,
      syncKeys: keys,
      ghostRest: Boolean(opts.ghostRest),
      fit: Boolean(opts.fit),
      colorRgba: opts.colorRgba || null,
    });

  useImperativeHandle(ref, () => ({
    hideKeys(keys, opts = {}) {
      postToViewer({
        type: "bimmux:hideKeys",
        syncKeys: keys,
        toggle: Boolean(opts.toggle),
      });
    },
    isolateKeys(keys, opts = {}) {
      postKeys("bimmux:isolateKeys", keys || [], opts);
    },
    highlightKeys(keys, opts = {}) {
      postKeys("bimmux:highlightKeys", keys, opts);
    },
    selectSubpart(parentSyncKey, subpartId, focus = false) {
      postToViewer({
        type: "bimmux:selectSubpart",
        parentSyncKey,
        subpartId: subpartId || null,
        focus: Boolean(focus),
      });
    },
    highlightSubparts(subpartIds, opts = {}) {
      postToViewer({
        type: "bimmux:highlightSubparts",
        subpartIds,
        ghostRest: Boolean(opts.ghostRest),
        fit: Boolean(opts.fit),
        colorRgba: opts.colorRgba || null,
      });
    },
    setSourceVisibility(sourceId, visible) {
      postToViewer({ type: "bimmux:setSourceVisibility", sourceId, visible });
    },
    setSourceGhost(sourceId, ghost) {
      postToViewer({ type: "bimmux:setSourceGhost", sourceId, ghost });
    },
    isolateSource(sourceId) {
      postToViewer({ type: "bimmux:isolateSource", sourceId });
    },
    focusSource(sourceId) {
      postToViewer({ type: "bimmux:focusSource", sourceId });
    },
    focusElement(syncKey, isolate = false) {
      postToViewer({ type: "bimmux:focusElement", syncKey, isolate });
    },
    setCameraState(state, animate = true) {
      postToViewer({ type: "bimmux:setCameraState", state, animate });
    },
    setPreset(preset) {
      postToViewer({ type: "bimmux:setPreset", preset, animate: true });
    },
    setPlan2d(enabled) {
      postToViewer({ type: "bimmux:setPlan2d", enabled });
    },
    setColorMode(mode) {
      postToViewer({ type: "bimmux:setColorMode", mode });
    },
    setLensRule(rule, paramKey) {
      postToViewer({ type: "bimmux:setLensRule", rule, ...(paramKey !== undefined ? { paramKey } : {}) });
    },
    setLensFocus(key) {
      postToViewer({ type: "bimmux:setLensFocus", key });
    },
    setSun(sun) {
      postToViewer({ type: "bimmux:setSun", ...sun });
    },
    setProjection(ortho) {
      postToViewer({ type: "bimmux:setProjection", ortho });
    },
    setEdges(enabled) {
      postToViewer({ type: "bimmux:setEdges", enabled });
    },
    setXRay(enabled) {
      postToViewer({ type: "bimmux:setXRay", enabled });
    },
    setConnectors(enabled) {
      postToViewer({ type: "bimmux:setConnectors", enabled });
    },
    setSectionBox(opts) {
      postToViewer({ type: "bimmux:setSectionBox", ...opts });
    },
    setSectionBoxState(sectionBox) {
      postToViewer({ type: "bimmux:setSectionBoxState", sectionBox });
    },
    setSectionPlane(opts) {
      postToViewer({ type: "bimmux:setSectionPlane", ...opts });
    },
    fitSectionToSelection() {
      postToViewer({ type: "bimmux:setSectionBox", action: "fitSelection" });
    },
    clearSelection() {
      postToViewer({ type: "bimmux:clearSelection" });
    },
    deselectKey(syncKey) {
      postToViewer({ type: "bimmux:deselectKey", syncKey });
    },
    setSelection(syncKeys) {
      postToViewer({ type: "bimmux:setSelection", syncKeys });
    },
    setSidebarOpen(open) {
      postToViewer({ type: "bimmux:setSidebar", open });
    },
    sendShortcut(key, shiftKey = false) {
      postToViewer({ type: "bimmux:shortcut", key, shiftKey: Boolean(shiftKey) });
    },
    setMeasureMode(enabled) {
      postToViewer({ type: "bimmux:setMeasureMode", enabled });
    },
    clearMeasurements() {
      postToViewer({ type: "bimmux:clearMeasurements" });
    },
    unhideAll() {
      postToViewer({ type: "bimmux:unhideAll" });
    },
    exportPng() {
      postToViewer({ type: "bimmux:exportPng" });
    },
    switchEngine() {
      postToViewer({ type: "bimmux:switchEngine" });
    },
    async requestCameraState() {
      return (await requestViewState())?.camera ?? null;
    },
    requestViewState,
    setViewState(state, animate = true) {
      postToViewer({ type: "bimmux:setViewState", state, animate });
    },
  }));

  // Listen for outbound events from `bimmux:viewport/v1`
  useEffect(() => {
    const onMsg = (ev: MessageEvent) => {
      if (ev.origin !== client.boot.httpBase && ev.origin !== window.location.origin) return;
      const msg = ev.data;
      if (!msg || typeof msg !== "object") return;
      switch (msg.type) {
        case "bimmux:engineReady":
          setIframeReady(true);
          onEngineChange?.(String(msg.engine || "webgpu").toLowerCase());
          break;
        case "bimmux:selectionChanged":
          onSelectionChanged(
            Array.isArray(msg.syncKeys) ? msg.syncKeys.filter(Boolean) : [],
            msg.selectedSubpart && typeof msg.selectedSubpart === "object"
              ? (msg.selectedSubpart as CurtainSubpart)
              : null
          );
          break;
        case "bimmux:displayState":
          if (msg.state && typeof msg.state === "object") {
            onDisplayStateChange(msg.state as ViewportDisplayState);
          }
          break;
        case "bimmux:viewState":
          pendingViewRequests.current.get(String(msg.reqId || ""))?.(
            (msg.state as ViewStateZup) || null
          );
          break;
        case "bimmux:cameraState":
          pendingViewRequests.current.get(String(msg.reqId || ""))?.(
            msg.state ? { camera: msg.state as CameraStateZup } : null
          );
          break;
        case "bimmux:drawerState": {
          const isOpen = Boolean(msg.open);
          setDrawer((prev) => ({
            open: isOpen,
            width: Number(msg.width) || prev.width,
            collapsedWidth:
              typeof msg.collapsedWidth === "number" ? msg.collapsedWidth : prev.collapsedWidth,
            pillsBottom: typeof msg.pillsBottom === "number" ? msg.pillsBottom : prev.pillsBottom,
            pillsLeft: typeof msg.pillsLeft === "number" ? msg.pillsLeft : prev.pillsLeft,
            pillsRight: typeof msg.pillsRight === "number" ? msg.pillsRight : prev.pillsRight,
          }));
          onDrawerOpenChange?.(isOpen);
          break;
        }
        case "bimmux:searchShortcut":
          onSearchShortcut();
          break;
        case "bimmux:commandPaletteShortcut":
          onCommandPaletteShortcut?.();
          break;
        case "bimmux:openProperties":
          onOpenProperties?.();
          break;
        case "bimmux:clearHostFocus":
          onClearHostFocus();
          break;
      }
    };
    window.addEventListener("message", onMsg);
    return () => window.removeEventListener("message", onMsg);
  }, [
    client.boot.httpBase,
    onSelectionChanged,
    onDisplayStateChange,
    onSearchShortcut,
    onCommandPaletteShortcut,
    onOpenProperties,
    onDrawerOpenChange,
    onClearHostFocus,
    onEngineChange,
  ]);

  // Handshake polling until the iframe 3D engine emits `bimmux:engineReady`
  useEffect(() => {
    if (iframeReady) return;
    const id = window.setInterval(() => {
      postToViewer({ type: "bimmux:hello" });
    }, 150);
    return () => window.clearInterval(id);
  }, [iframeReady]);

  // Sync theme, saved look (once on boot), multi-select key, and pull initial displayState
  useEffect(() => {
    if (!iframeReady) return;
    postToViewer({ type: "bimmux:setTheme", theme });
  }, [theme, iframeReady]);

  useEffect(() => {
    if (!iframeReady) return;
    postToViewer({ type: "bimmux:setPreferences", multiSelectKey, hoverTooltip, lang });
  }, [multiSelectKey, hoverTooltip, lang, iframeReady]);

  useEffect(() => {
    if (!iframeReady) return;
    if (!appliedLookRef.current) {
      appliedLookRef.current = true;
      const saved = initialLookRef.current;
      if (saved.monochrome) postToViewer({ type: "bimmux:setMonochrome", enabled: true });
      if (saved.sun) postToViewer({ type: "bimmux:setSun", ...saved.sun });
    }
    postToViewer({ type: "bimmux:requestDisplayState" });
  }, [iframeReady]);

  // Hot-swap active project scene on the single shared viewport
  useEffect(() => {
    if (!iframeReady || !activeProject) return;
    const project = activeProject;
    const tabChanged = lastActiveIdRef.current !== project.id;
    lastActiveIdRef.current = project.id;
    setFailed(false);

    const key = sceneKey(project);
    if (shownKeyRef.current === key) {
      // Came back before the other tab replaced this model: only drop leftovers of the last visit.
      if (tabChanged) postKeys("bimmux:isolateKeys", [], {});
      return;
    }
    if (!isSceneReady(project)) return;
    // Etags move before the new binary is compiled. Keep the model on screen until it is done.
    if (project.loading && shownIdRef.current === project.id) return;

    let cancelled = false;
    let retryTimer = 0;
    const outgoingId = shownIdRef.current;
    const isTabSwitch = outgoingId !== project.id;

    const load = async (attempt: number) => {
      try {
        if (outgoingId && isTabSwitch && attempt === 0) {
          const saved = await requestViewState();
          if (saved) tabViewStatesRef.current.set(outgoingId, saved);
          if (cancelled) return;
        }
        const { scene, bpvBuffer, bpvBuffers } = await client.fetchSceneAndBpv(
          project.id,
          project.loading ? "" : key,
          project.sources
        );
        if (cancelled) return;

        const incoming = isTabSwitch ? tabViewStatesRef.current.get(project.id) : undefined;
        const qs = client.boot.token ? `?token=${encodeURIComponent(client.boot.token)}` : "";
        // Clone ArrayBuffers before transfer so our CPU LRU cache retains its own copies!
        const clonedBuffers = bpvBuffers.map((b) => ({
          sourceId: b.sourceId,
          bpvBuffer: b.bpvBuffer.slice(0),
        }));
        const transferBuf =
          clonedBuffers.length === 0 && bpvBuffer ? bpvBuffer.slice(0) : null;
        const transferables: Transferable[] =
          clonedBuffers.length > 0
            ? clonedBuffers.map((b) => b.bpvBuffer)
            : transferBuf
            ? [transferBuf]
            : [];
        postToViewer(
          {
            type: "bimmux:loadScene",
            payload: scene,
            binApiUrl: `/api/projects/${encodeURIComponent(project.id)}/scene.bin${qs}`,
            bpvBuffer: transferBuf,
            bpvBuffers: clonedBuffers.length > 0 ? clonedBuffers : null,
            primarySourceId: project.primary_source_id || "",
            preserveCamera: !isTabSwitch || Boolean(incoming?.camera),
            resetIsolation: isTabSwitch,
            // A reload of the same file keeps the user's cut; another tab never inherits it.
            resetSectionBox: isTabSwitch && !incoming?.sectionBox,
            viewState: incoming,
          },
          transferables.length > 0 ? transferables : undefined
        );
        shownIdRef.current = project.id;
        shownKeyRef.current = key;
        setShownId(project.id);
        setSwapping(false);
        onSceneLoaded(
          project.id,
          scene.elements as SceneElement[],
          Array.isArray(scene.levels) ? (scene.levels as SceneLevel[]) : [],
          Array.isArray(scene.diagnostics) ? (scene.diagnostics as SceneDiagnostic[]) : [],
          scene.lossy_summary && typeof scene.lossy_summary === "object"
            ? (scene.lossy_summary as LossySummary)
            : null
        );
        // The scene JSON predates any clash run, so bring the 3D marks up to the Checks tab.
        const clashes = toViewerClashes(clashReportRef.current);
        if (clashes) postToViewer({ type: "bimmux:patchMeta", ...clashes });
      } catch {
        if (cancelled) return;
        if (attempt < MAX_RETRIES) {
          retryTimer = window.setTimeout(() => load(attempt + 1), RETRY_MS);
        } else {
          // The next `scene.ready` / `project.state` update runs this effect again.
          setSwapping(false);
          setFailed(true);
        }
      }
    };

    setSwapping(true);
    load(0);

    return () => {
      cancelled = true;
      window.clearTimeout(retryTimer);
      setSwapping(false);
    };
  }, [
    iframeReady,
    retryNonce,
    activeProject?.id,
    activeProject?.revision,
    activeProject?.scene_ready,
    activeProject?.scene_revision,
    activeProject?.geom_etag,
    activeProject?.meta_etag,
    activeProject?.sources,
    activeProject?.primary_source_id,
    activeProject?.loading,
    activeProject?.updated_at_ms,
    client,
    onSceneLoaded,
  ]);

  // Clash results that arrive or change while the model is already on screen
  useEffect(() => {
    if (!iframeReady || !clashReport || shownIdRef.current !== activeProject?.id) return;
    const clashes = toViewerClashes(clashReport);
    if (clashes) postToViewer({ type: "bimmux:patchMeta", ...clashes });
  }, [clashReport, iframeReady, activeProject?.id]);

  // Track stage width so floating host chips dodge ViewCube and viewer tool pills on narrow viewports
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const sync = () => setStageWidth(el.clientWidth);
    sync();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const qs = client.boot.token ? `&token=${encodeURIComponent(client.boot.token)}` : "";
  const iframeSrc = `${client.boot.httpBase}/viewer?embedded=1&theme=${initialThemeRef.current}&lang=${initialLangRef.current}${qs}`;

  // Until the active project's model is on screen, cover whatever the last tab left there
  const covered = activeProject !== null && shownId !== activeProject.id;
  const ready = activeProject !== null && isSceneReady(activeProject);
  const broken =
    failed ||
    (activeProject !== null && !ready && !activeProject.loading && Boolean(activeProject.last_error));

  const stageText = (() => {
    const st = loadingProgress?.stage;
    if (st === "reading") return t("view.stage.reading");
    if (st === "geometry") return t("view.stage.geometry");
    if (st === "metrics") return t("view.stage.metrics");
    return t("view.loading");
  })();
  const loadingText = loadingProgress?.detail ? `${stageText} (${loadingProgress.detail})` : stageText;

  const showingCount = isolatedCount > 0 ? isolatedCount : viewerIsolated ? viewerIsolatedCount : 0;
  const showIsolatedChip = showingCount > 0 || viewerIsolated;
  const showChips = Boolean(
    activeProject && !covered && (showIsolatedChip || hiddenCount > 0 || selectedKeys.length > 0)
  );

  // Measure unwrapped chip strip width so top chips always clear centered .tool-pills without jitter
  useLayoutEffect(() => {
    const chips = chipsRef.current;
    if (!showChips || !chips) {
      setChipsNaturalWidth(0);
      return;
    }
    const items = Array.from(chips.querySelectorAll<HTMLElement>(".ctx-chip"));
    if (items.length === 0) {
      setChipsNaturalWidth(0);
      return;
    }
    const total =
      items.reduce((acc, item) => acc + Math.ceil(item.getBoundingClientRect().width), 0) +
      Math.max(0, items.length - 1) * 6;
    setChipsNaturalWidth((prev) => (prev === total ? prev : total));
  }, [
    showChips,
    showIsolatedChip,
    showingCount,
    hiddenCount,
    selectedKeys.length,
    allSelectedHidden,
    selectionIsolated,
    lang,
    stageWidth,
  ]);

  const chipsLeft = drawer.open
    ? drawer.width + 12
    : drawer.collapsedWidth > 0
    ? drawer.collapsedWidth + 10
    : 12;
  const availTopWidth = stageWidth > 0 ? stageWidth - chipsLeft - 112 : 999;
  const dockChipsBottom = availTopWidth < 156;
  const showVisibilityPill = showIsolatedChip || hiddenCount > 0;
  const fallbackWidth =
    (showVisibilityPill ? 104 : 0) +
    (selectedKeys.length > 0 ? 186 : 0);
  const measuredSpan = Math.min(availTopWidth, chipsNaturalWidth > 0 ? chipsNaturalWidth : fallbackWidth);
  const pillsOverlapTop =
    !dockChipsBottom &&
    drawer.pillsBottom > 0 &&
    drawer.pillsRight > drawer.pillsLeft &&
    chipsLeft < drawer.pillsRight + 8 &&
    chipsLeft + measuredSpan > drawer.pillsLeft - 8;
  const chipsTop = pillsOverlapTop ? drawer.pillsBottom + 6 : 10;

  const reportHostOccluders = useCallback(() => {
    if (!iframeReady) return;
    const stage = stageRef.current;
    const chips = chipsRef.current;
    if (!showChips || !stage || !chips) {
      postToViewer({ type: "bimmux:setHostOccluders", rects: [] });
      return;
    }
    const sr = stage.getBoundingClientRect();
    const rects = Array.from(chips.querySelectorAll<HTMLElement>(".ctx-chip"))
      .map((c) => {
        const r = c.getBoundingClientRect();
        return {
          left: Math.round(r.left - sr.left),
          top: Math.round(r.top - sr.top),
          right: Math.round(r.right - sr.left),
          bottom: Math.round(r.bottom - sr.top),
        };
      })
      .filter((r) => r.right > r.left && r.bottom > r.top);
    postToViewer({ type: "bimmux:setHostOccluders", rects });
  }, [iframeReady, showChips, client.boot.httpBase]);

  // Report live host chip rects to the 3D iframe so section-box/measure/MEP overlays never sit under them
  useEffect(() => {
    if (!iframeReady) return;
    const id = window.requestAnimationFrame(reportHostOccluders);
    return () => window.cancelAnimationFrame(id);
  }, [
    iframeReady,
    reportHostOccluders,
    showChips,
    showIsolatedChip,
    showingCount,
    hiddenCount,
    selectedKeys.length,
    allSelectedHidden,
    selectionIsolated,
    lang,
    chipsNaturalWidth,
    chipsLeft,
    chipsTop,
    dockChipsBottom,
    stageWidth,
  ]);

  return (
    <div className="viewport-stage" ref={stageRef}>
      <iframe
        ref={iframeRef}
        src={iframeSrc}
        title="bimmux 3D Viewport"
        className="viewport-iframe"
        onLoad={() => {
          postToViewer({ type: "bimmux:hello" });
        }}
      />

      {covered ? (
        <div className={`viewport-cover ${ready && shownId ? "late" : ""}`} role="status">
          <div className="cover-name">{activeProject.name}</div>
          {broken ? (
            <>
              <div className="cover-state">{t("view.failed")}</div>
              <button
                type="button"
                className="btn"
                onClick={() => {
                  if (ready) setRetryNonce((n) => n + 1);
                  else client.refreshProject(activeProject.id).catch(() => {});
                }}
              >
                {t("common.retry")}
              </button>
            </>
          ) : (
            <div className="cover-state">{loadingText}</div>
          )}
        </div>
      ) : swapping || (activeProject?.loading && !covered) ? (
        <div className="viewport-veil" role="status">
          {loadingText}
        </div>
      ) : null}

      {/* The viewer owns its camera controls (ViewCube, dock). At most two compact icon pills live here. */}
      {showChips ? (
        <div
          ref={chipsRef}
          className={`viewport-context stage-chips ${dockChipsBottom ? "compact-bottom" : ""}`}
          onTransitionEnd={reportHostOccluders}
          style={
            dockChipsBottom
              ? undefined
              : ({
                  "--chips-left": `${chipsLeft}px`,
                  "--chips-top": `${chipsTop}px`,
                } as CSSProperties)
          }
        >
          {showVisibilityPill ? (
            <div className="ctx-chip ctx-group ctx-icon-pill" data-chip="visibility">
              {showIsolatedChip ? (
                <span
                  className="ctx-stat num"
                  title={t("view.showingTip", { elements: tn("element", showingCount) })}
                >
                  <Focus size={13} />
                  <span>{showingCount}</span>
                </span>
              ) : null}
              {hiddenCount > 0 ? (
                <span
                  className="ctx-stat num"
                  title={t("view.hiddenTip", { elements: tn("hiddenElement", hiddenCount) })}
                >
                  <EyeOff size={13} />
                  <span>{hiddenCount}</span>
                </span>
              ) : null}
              <span className="ctx-sep" aria-hidden="true" />
              <button
                type="button"
                className="ctx-icon-btn"
                onClick={onUnhideAll}
                title={t("view.unhideAllHint")}
                aria-label={t("view.unhideAll")}
              >
                <RotateCcw size={13} />
              </button>
            </div>
          ) : null}
          {selectedKeys.length > 0 ? (
            <div className="ctx-chip ctx-group ctx-icon-pill" data-chip="selection">
              <span
                className="ctx-count num"
                title={t("view.selectedTip", { elements: tn("element", selectedKeys.length) })}
              >
                {selectedKeys.length}
              </span>
              <span className="ctx-sep" aria-hidden="true" />
              <button
                type="button"
                className={`ctx-icon-btn ${allSelectedHidden ? "active" : ""}`}
                aria-pressed={allSelectedHidden}
                onClick={onHideSelection}
                title={allSelectedHidden ? t("view.unhideHint") : t("view.hideHint")}
                aria-label={allSelectedHidden ? t("view.unhide") : t("view.hide")}
              >
                {allSelectedHidden ? <Eye size={13} /> : <EyeOff size={13} />}
              </button>
              <button
                type="button"
                className={`ctx-icon-btn ${selectionIsolated ? "active" : ""}`}
                aria-pressed={selectionIsolated}
                onClick={onIsolateSelection}
                title={selectionIsolated ? t("view.stopIsolateHint") : t("view.isolateHint")}
                aria-label={t("view.isolate")}
              >
                <Focus size={13} />
              </button>
              <button
                type="button"
                className="ctx-icon-btn"
                onClick={onFitSectionToSelection}
                title={t("view.fitSectionHint")}
                aria-label={t("view.fitSection")}
              >
                <Scissors size={13} />
              </button>
              <button
                type="button"
                className="ctx-icon-btn"
                onClick={onCreateTicketFromSelection}
                title={t("view.ticketHint")}
                aria-label={t("view.ticket")}
              >
                <MessageSquarePlus size={13} />
              </button>
              <button
                type="button"
                className="ctx-icon-btn"
                onClick={onClearSelection}
                title={t("view.clearSelectionHint")}
                aria-label={t("view.clearSelection")}
              >
                <X size={13} />
              </button>
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
});
