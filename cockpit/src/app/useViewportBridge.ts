import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import { analyzeLossyScene } from "../sceneHelpers";
import type {
  CurtainSubpart,
  IssueTicket,
  LossyReasonGroup,
  LossySummary,
  ProjectTabSummary,
  SceneDiagnostic,
  SceneElement,
  SceneLevel,
  ViewportDisplayState,
} from "../types";
import type { ViewportHostHandle } from "../components/ViewportHost";
import type { SceneIndexState } from "./cockpitUtils";

export function useViewportBridge(
  viewportRef: RefObject<ViewportHostHandle | null>,
  activeId: string | null,
  activeProject: ProjectTabSummary | null
) {
  const [displayState, setDisplayState] = useState<ViewportDisplayState | null>(null);
  const [selectedKeys, setSelectedKeys] = useState<string[]>([]);
  const [selectedSubpart, setSelectedSubpart] = useState<CurtainSubpart | null>(null);
  const [activeHighlightId, setActiveHighlightId] = useState<string | null>(null);
  const [isolatedCount, setIsolatedCount] = useState(0);
  const [engine, setEngine] = useState("");
  const [sceneIndex, setSceneIndex] = useState<SceneIndexState | null>(null);
  const [hiddenSources, setHiddenSources] = useState<Set<string>>(() => new Set());
  const [ghostSources, setGhostSources] = useState<Set<string>>(() => new Set());
  const [isolatedSourceId, setIsolatedSourceId] = useState<string | null>(null);

  const prevViewerIsolatedRef = useRef(false);
  const prevHostHighlightRef = useRef(false);
  const hostFocusModeRef = useRef<"ghost" | "isolate" | null>(null);

  // Clear transient per-tab selection, isolation, and source overrides on tab change
  useEffect(() => {
    hostFocusModeRef.current = null;
    setSelectedKeys([]);
    setSelectedSubpart(null);
    setActiveHighlightId(null);
    setIsolatedCount(0);
    setHiddenSources(new Set());
    setGhostSources(new Set());
    setIsolatedSourceId(null);
  }, [activeId]);

  const handleDisplayStateChange = useCallback((next: ViewportDisplayState) => {
    const wasIsolated = prevViewerIsolatedRef.current;
    const hadHostHighlight = prevHostHighlightRef.current;
    prevViewerIsolatedRef.current = Boolean(next.isolated);
    prevHostHighlightRef.current = Boolean(next.hasHostHighlight);
    if (
      (wasIsolated && !next.isolated && hostFocusModeRef.current === "isolate") ||
      (hostFocusModeRef.current === "ghost" &&
        (next.isolated || (hadHostHighlight && !next.hasHostHighlight)))
    ) {
      hostFocusModeRef.current = null;
      setActiveHighlightId(null);
      setIsolatedCount(0);
    }
    setDisplayState(next);
    try {
      localStorage.setItem(
        "bimmux_cockpit_look",
        JSON.stringify({ monochrome: next.monochrome, sun: next.sun })
      );
    } catch {
      // ignore storage quota errors
    }
  }, []);

  const handleIsolateElements = useCallback(
    (highlightId: string, keys: string[], ghostRest = true) => {
      if (activeHighlightId === highlightId) {
        hostFocusModeRef.current = null;
        setActiveHighlightId(null);
        setIsolatedCount(0);
        viewportRef.current?.isolateKeys(null);
        return;
      }
      hostFocusModeRef.current = ghostRest ? "ghost" : "isolate";
      setActiveHighlightId(highlightId);
      setIsolatedCount(keys.length);
      viewportRef.current?.isolateKeys(keys, { ghostRest, fit: true });
    },
    [activeHighlightId, viewportRef]
  );

  const handleClearIsolation = useCallback(() => {
    hostFocusModeRef.current = null;
    setActiveHighlightId(null);
    setIsolatedCount(0);
    viewportRef.current?.isolateKeys(null);
  }, [viewportRef]);

  const handleHideSelection = useCallback(() => {
    if (selectedKeys.length === 0) return;
    viewportRef.current?.hideKeys(selectedKeys, { toggle: true });
  }, [selectedKeys, viewportRef]);

  const handleIsolateSelection = useCallback(() => {
    if (selectedKeys.length === 0) return;
    if (displayState?.selectionIsolated) {
      handleClearIsolation();
      return;
    }
    hostFocusModeRef.current = null;
    setActiveHighlightId(null);
    setIsolatedCount(0);
    viewportRef.current?.isolateKeys(selectedKeys, { ghostRest: false, fit: false });
  }, [selectedKeys, displayState?.selectionIsolated, handleClearIsolation, viewportRef]);

  const handleUnhideAll = useCallback(() => {
    hostFocusModeRef.current = null;
    setActiveHighlightId(null);
    setIsolatedCount(0);
    viewportRef.current?.unhideAll();
  }, [viewportRef]);

  const handleFitSectionToSelection = useCallback(() => {
    viewportRef.current?.fitSectionToSelection();
  }, [viewportRef]);

  const handleClearSelection = useCallback(() => {
    viewportRef.current?.clearSelection();
  }, [viewportRef]);

  const handleDeselectKey = useCallback(
    (syncKey: string) => {
      viewportRef.current?.deselectKey(syncKey);
    },
    [viewportRef]
  );

  const handleClearHostFocus = useCallback(() => {
    hostFocusModeRef.current = null;
    setActiveHighlightId(null);
    setIsolatedCount(0);
  }, []);

  const handleSceneLoaded = useCallback(
    (
      id: string,
      elements: SceneElement[],
      levels: SceneLevel[],
      diagnostics: SceneDiagnostic[],
      lossySummary: LossySummary | null
    ) => {
      setSceneIndex({ id, elements, levels, diagnostics, lossySummary });
    },
    []
  );

  const activeLossy = useMemo(() => {
    if (!activeProject || !sceneIndex || sceneIndex.id !== activeProject.id) {
      return analyzeLossyScene(null, null, null);
    }
    return analyzeLossyScene(sceneIndex.elements, sceneIndex.diagnostics, sceneIndex.lossySummary);
  }, [activeProject?.id, sceneIndex]);

  const handleSelectionChanged = useCallback(
    (keys: string[], subpart: CurtainSubpart | null) => {
      setSelectedKeys(keys);
      setSelectedSubpart(subpart);
    },
    []
  );

  const handleSelectSubpart = useCallback(
    (parentSyncKey: string, subpartId: string | null, focus = false) => {
      viewportRef.current?.selectSubpart(parentSyncKey, subpartId, focus);
    },
    [viewportRef]
  );

  const handleHighlightSubparts = useCallback(
    (highlightId: string, subpartIds: string[]) => {
      if (activeHighlightId === highlightId || subpartIds.length === 0) {
        hostFocusModeRef.current = null;
        setActiveHighlightId(null);
        setIsolatedCount(0);
        viewportRef.current?.highlightSubparts([]);
        return;
      }
      hostFocusModeRef.current = "ghost";
      setActiveHighlightId(highlightId);
      setIsolatedCount(subpartIds.length);
      viewportRef.current?.highlightSubparts(subpartIds, {
        ghostRest: true,
        fit: true,
        colorRgba: [56, 189, 248, 255],
      });
    },
    [activeHighlightId, viewportRef]
  );

  const handleToggleLossyHighlight = useCallback(() => {
    const keys = activeLossy.elementKeys;
    if (keys.length === 0) return;
    if (activeHighlightId === "lossy:highlight") {
      hostFocusModeRef.current = null;
      setActiveHighlightId(null);
      setIsolatedCount(0);
      viewportRef.current?.isolateKeys(null);
      return;
    }
    hostFocusModeRef.current = "ghost";
    setActiveHighlightId("lossy:highlight");
    setIsolatedCount(keys.length);
    viewportRef.current?.highlightKeys(keys, {
      ghostRest: true,
      fit: true,
      colorRgba: [245, 158, 11, 255],
    });
  }, [activeLossy.elementKeys, activeHighlightId, viewportRef]);

  const handleToggleLossyIsolate = useCallback(() => {
    const keys = activeLossy.elementKeys;
    if (keys.length === 0) return;
    if (activeHighlightId === "lossy:isolate") {
      hostFocusModeRef.current = null;
      setActiveHighlightId(null);
      setIsolatedCount(0);
      viewportRef.current?.isolateKeys(null);
      return;
    }
    hostFocusModeRef.current = "isolate";
    setActiveHighlightId("lossy:isolate");
    setIsolatedCount(keys.length);
    viewportRef.current?.isolateKeys(keys, { ghostRest: false, fit: true });
  }, [activeLossy.elementKeys, activeHighlightId, viewportRef]);

  const handleHighlightLossyReason = useCallback(
    (reason: LossyReasonGroup) => {
      const keys = reason.element_keys;
      if (keys.length === 0) return;
      const hid = `lossy:reason:${reason.code}:${reason.label}`;
      if (activeHighlightId === hid) {
        hostFocusModeRef.current = null;
        setActiveHighlightId(null);
        setIsolatedCount(0);
        viewportRef.current?.isolateKeys(null);
        return;
      }
      hostFocusModeRef.current = "ghost";
      setActiveHighlightId(hid);
      setIsolatedCount(keys.length);
      viewportRef.current?.highlightKeys(keys, {
        ghostRest: true,
        fit: true,
        colorRgba: [245, 158, 11, 255],
      });
    },
    [activeHighlightId, viewportRef]
  );

  const handleFocusClash = useCallback(
    (a: string, b: string) => {
      const keys = [a, b].filter(Boolean);
      hostFocusModeRef.current = "ghost";
      setActiveHighlightId(`clash:${a}:${b}`);
      setIsolatedCount(keys.length);
      viewportRef.current?.highlightKeys(keys, {
        ghostRest: true,
        fit: true,
        colorRgba: [248, 113, 113, 255],
      });
    },
    [viewportRef]
  );

  const handleSearchPick = (syncKey: string) => {
    // The hit may be hidden by an earlier isolation, and then there is nothing to fly to
    if (isolatedCount > 0 || displayState?.isolated) handleClearIsolation();
    viewportRef.current?.focusElement(syncKey);
  };

  const handleSearchIsolate = (query: string, keys: string[]) => {
    hostFocusModeRef.current = "isolate";
    setActiveHighlightId(`search:${query}`);
    setIsolatedCount(keys.length);
    viewportRef.current?.isolateKeys(keys, { fit: true });
  };

  const handleFocusTicket = useCallback(
    (ticket: IssueTicket) => {
      if (ticket.element_keys.length > 0) {
        hostFocusModeRef.current = "ghost";
        setActiveHighlightId(`ticket:${ticket.id}`);
        setIsolatedCount(ticket.element_keys.length);
        viewportRef.current?.highlightKeys(ticket.element_keys, {
          ghostRest: true,
          fit: !ticket.camera_state,
          colorRgba: [248, 113, 113, 255],
        });
      }
      if (ticket.section_box) {
        viewportRef.current?.setSectionBoxState(ticket.section_box);
      }
      if (ticket.camera_state) {
        viewportRef.current?.setCameraState(ticket.camera_state, true);
      }
    },
    [viewportRef]
  );

  // Per-source instant GPU visibility / 12% ghost / isolate / fit controls (zero rebuild)
  const handleToggleSourceVisibility = useCallback(
    (sourceId: string) => {
      setHiddenSources((prev) => {
        const next = new Set(prev);
        const willHide = !next.has(sourceId);
        if (willHide) next.add(sourceId);
        else next.delete(sourceId);
        viewportRef.current?.setSourceVisibility(sourceId, !willHide);
        return next;
      });
    },
    [viewportRef]
  );

  const handleToggleSourceGhost = useCallback(
    (sourceId: string) => {
      setGhostSources((prev) => {
        const next = new Set(prev);
        const willGhost = !next.has(sourceId);
        if (willGhost) next.add(sourceId);
        else next.delete(sourceId);
        viewportRef.current?.setSourceGhost(sourceId, willGhost);
        return next;
      });
    },
    [viewportRef]
  );

  const handleToggleSourceIsolate = useCallback(
    (sourceId: string) => {
      setIsolatedSourceId((prev) => {
        const next = prev === sourceId ? null : sourceId;
        viewportRef.current?.isolateSource(next);
        return next;
      });
    },
    [viewportRef]
  );

  const handleFocusSource = useCallback(
    (sourceId: string) => {
      viewportRef.current?.focusSource(sourceId);
    },
    [viewportRef]
  );

  const clearRemovedSource = useCallback((sourceId: string) => {
    setHiddenSources((prev) => {
      const next = new Set(prev);
      next.delete(sourceId);
      return next;
    });
    setGhostSources((prev) => {
      const next = new Set(prev);
      next.delete(sourceId);
      return next;
    });
    setIsolatedSourceId((prev) => (prev === sourceId ? null : prev));
  }, []);

  return {
    displayState,
    selectedKeys,
    selectedSubpart,
    activeHighlightId,
    isolatedCount,
    engine,
    setEngine,
    sceneIndex,
    hiddenSources,
    ghostSources,
    isolatedSourceId,
    activeLossy,
    handleDisplayStateChange,
    handleIsolateElements,
    handleClearIsolation,
    handleHideSelection,
    handleIsolateSelection,
    handleUnhideAll,
    handleFitSectionToSelection,
    handleClearSelection,
    handleDeselectKey,
    handleClearHostFocus,
    handleSceneLoaded,
    handleSelectionChanged,
    handleSelectSubpart,
    handleHighlightSubparts,
    handleToggleLossyHighlight,
    handleToggleLossyIsolate,
    handleHighlightLossyReason,
    handleFocusClash,
    handleSearchPick,
    handleSearchIsolate,
    handleFocusTicket,
    handleToggleSourceVisibility,
    handleToggleSourceGhost,
    handleToggleSourceIsolate,
    handleFocusSource,
    clearRemovedSource,
  };
}
