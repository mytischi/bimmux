import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  BarChart3,
  Check,
  Copy,
  FileBox,
  FilePlus2,
  FolderOpen,
  GitCompareArrows,
  Info,
  Layers,
  Lock,
  MessageSquare,
  Minus,
  Palette,
  PanelLeft,
  PanelRight,
  Plug,
  Plus,
  Radar,
  Radio,
  RefreshCw,
  Settings,
  ShieldCheck,
  Square,
  X,
} from "lucide-react";
import { CockpitClient, resolveBootstrap } from "./api";
import { readClashReport, type ClashView } from "./checks";
import { activityText, useI18n } from "./i18n";
import { analyzeLossyScene } from "./sceneHelpers";
import type {
  ActivityEntry,
  BootstrapInfo,
  CurtainSubpart,
  IssueTicket,
  LanShareInfo,
  LoadingProgress,
  LossyReasonGroup,
  LossySummary,
  MetricHistorySample,
  MetricsReport,
  MultiSelectKey,
  ProjectDetail,
  ProjectTabSummary,
  RevitTargetItem,
  SceneDiagnostic,
  SceneElement,
  SceneLevel,
  UserPresetInfo,
  ViewportDisplayState,
} from "./types";
import { AsciiMascot, type MascotMood } from "./components/AsciiMascot";
import { LossyBanner } from "./components/LossyBanner";
import {
  ViewportHost,
  type ViewportHostHandle,
  type ViewportLook,
} from "./components/ViewportHost";
import { SearchBar, type SearchBarHandle } from "./components/SearchBar";
import { CommandPalette, type PaletteCommand } from "./components/CommandPalette";
import { PropertiesPanel } from "./components/PropertiesPanel";
import { SettingsModal } from "./components/SettingsModal";
import { TabStrip } from "./components/TabStrip";
import { MetricsPanel } from "./components/MetricsPanel";
import { ModelsPanel } from "./components/ModelsPanel";
import { TicketsPanel } from "./components/TicketsPanel";
import { ChecksPanel, RevitSyncPanel } from "./components/ChecksAndRevitPanel";
import { ViewPanel } from "./components/ViewPanel";
import { cleanPath, useDismiss } from "./components/ui";

type RightTab = "properties" | "metrics" | "tickets" | "checks" | "view" | "revit";
type Menu = "open" | "lan" | "compare" | "activity";

const BASELINE_COMPARE_ID = "__baseline__";

const VIEWPORT_SHORTCUT_KEYS = new Set([
  "h",
  "i",
  "s",
  "m",
  "g",
  "f",
  "o",
  "t",
  "p",
  "e",
  "x",
  "b",
  "1",
  "3",
  "4",
  "Escape",
]);

const PANEL_DEFAULT = 400;
const clampPanel = (w: number) => {
  const maxW =
    typeof window !== "undefined" ? Math.min(600, Math.max(280, window.innerWidth - 340)) : 600;
  const minW = Math.min(340, maxW);
  return Math.max(minW, Math.min(maxW, w));
};

const FORMAT_LABEL: Record<string, string> = {
  ifc: "IFC",
  bimcraft: "BIMCraft",
  sketchup: "SketchUp",
  rhino: "Rhino",
  ir: "bimmux IR",
};

const ENGINE_LABEL: Record<string, string> = {
  webgpu: "WebGPU",
  webgl2: "WebGL2",
  canvas: "Canvas 2D",
};

function formatEngineLabel(raw: string): string {
  const key = raw.replace(/\s*\([^)]*\)/g, "").trim().toLowerCase();
  return ENGINE_LABEL[key] || raw.replace(/\s*\([^)]*\)/g, "").trim();
}

const MODEL_FORMATS = ".ifc, .bimc, .skp, .3dm, .ir.json";

/** Places where the browser's own context menu (copy, paste, spelling) is still useful. */
const NATIVE_MENU_AREAS = 'input, textarea, [contenteditable="true"], code';
const EDITABLE = 'input:not([type="checkbox"], [type="range"]), textarea, select, [contenteditable="true"]';

function readLook(): ViewportLook {
  try {
    const saved = JSON.parse(localStorage.getItem("bimmux_cockpit_look") || "null");
    const sun = saved?.sun;
    return {
      monochrome: saved?.monochrome === true,
      sun:
        Number.isFinite(sun?.azimuthDeg) && Number.isFinite(sun?.elevationDeg)
          ? {
              azimuthDeg: sun.azimuthDeg,
              elevationDeg: sun.elevationDeg,
              ...(typeof sun?.shadows === "boolean" ? { shadows: sun.shadows } : {}),
            }
          : null,
    };
  } catch {
    return { monochrome: false, sun: null };
  }
}

export function App() {
  const { t, tn, lang } = useI18n();
  const [boot, setBoot] = useState<BootstrapInfo | null>(null);
  const [bootErr, setBootErr] = useState<string>("");
  const client = useMemo(() => (boot ? new CockpitClient(boot) : null), [boot]);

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
  const [displayState, setDisplayState] = useState<ViewportDisplayState | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [projects, setProjects] = useState<ProjectTabSummary[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [detail, setDetail] = useState<ProjectDetail | null>(null);
  const [rightTab, setRightTab] = useState<RightTab>("metrics");
  const [panelOpen, setPanelOpen] = useState(true);
  const [treeOpen, setTreeOpen] = useState(false);
  const [modelsOpen, setModelsOpen] = useState(false);
  const [panelWidth, setPanelWidth] = useState(PANEL_DEFAULT);
  const [hiddenSources, setHiddenSources] = useState<Set<string>>(() => new Set());
  const [ghostSources, setGhostSources] = useState<Set<string>>(() => new Set());
  const [isolatedSourceId, setIsolatedSourceId] = useState<string | null>(null);
  const autoOpenedModelsForRef = useRef<Set<string>>(new Set());

  const [revitTargets, setRevitTargets] = useState<RevitTargetItem[]>([]);
  const [lanInfo, setLanInfo] = useState<LanShareInfo>({
    active: false,
    url: null,
    bind: null,
    token: null,
    read_only: true,
  });
  const [lanBusy, setLanBusy] = useState(false);
  const [lanCopied, setLanCopied] = useState(false);
  const [activityCopied, setActivityCopied] = useState(false);

  const [activities, setActivities] = useState<ActivityEntry[]>([]);
  const [userPresets, setUserPresets] = useState<UserPresetInfo[]>([]);
  const [metricsUpdatedAt, setMetricsUpdatedAt] = useState<number>(0);
  const [selectedKeys, setSelectedKeys] = useState<string[]>([]);
  const [selectedSubpart, setSelectedSubpart] = useState<CurtainSubpart | null>(null);
  const [activeHighlightId, setActiveHighlightId] = useState<string | null>(null);
  const [isolatedCount, setIsolatedCount] = useState(0);
  const [ticketComposerOpen, setTicketComposerOpen] = useState(false);
  const [engine, setEngine] = useState("");
  const [sceneIndex, setSceneIndex] = useState<{
    id: string;
    elements: SceneElement[];
    levels: SceneLevel[];
    diagnostics: SceneDiagnostic[];
    lossySummary: LossySummary | null;
  } | null>(null);
  const [progressByProject, setProgressByProject] = useState<Record<string, LoadingProgress>>({});

  // One popover at a time across header and inspector
  const [menu, setMenu] = useState<Menu | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  useDismiss(menu !== null, menuRef, closeMenu);
  const toggleMenu = (m: Menu) => setMenu((cur) => (cur === m ? null : m));

  const [openModalMode, setOpenModalMode] = useState<null | "path" | "add-sources">(null);
  const [manualPath, setManualPath] = useState("");
  const [manualErr, setManualErr] = useState("");
  const [dragZone, setDragZone] = useState<null | "add" | "new" | "federated">(null);
  const [dropError, setDropError] = useState<string | null>(null);

  const viewportRef = useRef<ViewportHostHandle | null>(null);
  const searchRef = useRef<SearchBarHandle | null>(null);
  const activeIdRef = useRef<string | null>(null);
  activeIdRef.current = activeId;
  const prevViewerIsolatedRef = useRef(false);
  const prevHostHighlightRef = useRef(false);
  const hostFocusModeRef = useRef<"ghost" | "isolate" | null>(null);

  // Apply theme class on document root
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

  const handleDisplayStateChange = useCallback((next: ViewportDisplayState) => {
    const wasIsolated = prevViewerIsolatedRef.current;
    const hadHostHighlight = prevHostHighlightRef.current;
    prevViewerIsolatedRef.current = Boolean(next.isolated);
    prevHostHighlightRef.current = Boolean(next.hasHostHighlight);
    if (
      (wasIsolated && !next.isolated && hostFocusModeRef.current === "isolate") ||
      (hostFocusModeRef.current === "ghost" && (next.isolated || (hadHostHighlight && !next.hasHostHighlight)))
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
      if (!activeIdRef.current || settingsOpen || paletteOpen || openModalMode !== null || menu !== null) return;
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
  }, [settingsOpen, paletteOpen, openModalMode, menu]);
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

  // Bootstrap client (Tauri IPC or Browser / LAN auto-discovery)
  useEffect(() => {
    let alive = true;
    resolveBootstrap()
      .then((b) => {
        if (alive) setBoot(b);
      })
      .catch((err) => {
        if (alive) setBootErr(String(err));
      });
    return () => {
      alive = false;
    };
  }, []);

  // WebSocket bursts start several list requests at once; only the newest answer counts
  const listSeq = useRef(0);
  const loadProjects = useCallback(async () => {
    if (!client) return;
    const seq = ++listSeq.current;
    try {
      const list = await client.listProjects();
      if (seq !== listSeq.current) return;
      setProjects(list);
      setActiveId((prev) => {
        if (prev && list.some((p) => p.id === prev)) return prev;
        return list[0]?.id ?? null;
      });
    } catch {
      // ignore transient startup errors
    }
  }, [client]);

  const detailSeq = useRef(0);
  const loadDetail = useCallback(
    async (id: string | null) => {
      if (!client || !id) {
        setDetail(null);
        return;
      }
      const seq = ++detailSeq.current;
      try {
        const d = await client.getProjectDetail(id);
        if (activeIdRef.current === id && seq === detailSeq.current) {
          setDetail(d);
        }
      } catch {
        // ignore if tab closed mid-flight
      }
    },
    [client]
  );

  // Initial fetch once client is ready
  useEffect(() => {
    if (!client) return;
    loadProjects();
    client
      .health()
      .then((h) => {
        if (h.lan) setLanInfo(h.lan);
        if (h.revit_targets?.targets) setRevitTargets(h.revit_targets.targets);
      })
      .catch(() => {});
    client
      .listActivity()
      .then((entries) => setActivities(entries))
      .catch(() => {});
    client
      .listMetricPresets()
      .then((res) => setUserPresets(res.user || []))
      .catch(() => {});
  }, [client, loadProjects]);

  // Check for external dashboard edits on window focus (covers network drives that miss FS events)
  useEffect(() => {
    if (!client || boot?.readOnly) return;
    const onFocus = () => {
      const pid = activeIdRef.current;
      if (pid && rightTab === "metrics") {
        client.reloadDashboard(pid).catch(() => {});
      }
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [client, boot?.readOnly, rightTab]);

  // Fetch active project detail on tab change and clear transient per-tab viewer source overrides
  useEffect(() => {
    hostFocusModeRef.current = null;
    setSelectedKeys([]);
    setSelectedSubpart(null);
    setActiveHighlightId(null);
    setIsolatedCount(0);
    setHiddenSources(new Set());
    setGhostSources(new Set());
    setIsolatedSourceId(null);
    loadDetail(activeId);
  }, [activeId, loadDetail]);

  // Real-time WebSocket event stream (auto-reconnect)
  useEffect(() => {
    if (!client) return;
    let closed = false;
    let ws: WebSocket | null = null;
    let retryTimer: number | null = null;

    const connect = () => {
      if (closed) return;
      try {
        ws = new WebSocket(client.boot.wsUrl);
      } catch {
        retryTimer = window.setTimeout(connect, 1800);
        return;
      }

      // Catch up on anything that happened before the socket was open
      ws.onopen = () => {
        loadProjects();
        loadDetail(activeIdRef.current);
      };

      ws.onmessage = (ev) => {
        try {
          const msg = JSON.parse(String(ev.data)) as Record<string, unknown>;
          const evName = String(msg.kind || msg.event || "");
          const pid = msg.project_id ? String(msg.project_id) : null;
          const payload = msg.payload as Record<string, unknown> | undefined;

          if (evName === "revit.targets") {
            const p = payload as { targets?: RevitTargetItem[] } | undefined;
            setRevitTargets(p?.targets || []);
            return;
          }
          if (evName === "lan.status" && payload) {
            setLanInfo(payload as unknown as LanShareInfo);
            return;
          }
          if (evName === "activity.log" && payload) {
            setActivities((prev) => [...prev.slice(-79), payload as unknown as ActivityEntry]);
            return;
          }
          if (evName === "project.progress" && pid && payload) {
            const stage = String(payload.stage || "");
            const detail = payload.detail ? String(payload.detail) : undefined;
            setProgressByProject((prev) => ({ ...prev, [pid]: { stage, detail } }));
            return;
          }
          if (evName === "presets.changed") {
            const p = payload as { presets?: UserPresetInfo[] } | undefined;
            if (Array.isArray(p?.presets)) {
              setUserPresets(p.presets);
            } else {
              client
                .listMetricPresets()
                .then((res) => setUserPresets(res.user || []))
                .catch(() => {});
            }
            return;
          }
          if (evName === "metrics.updated" && pid && payload) {
            const nextMetrics = (payload.metrics ?? null) as MetricsReport | null;
            const nextHistory = Array.isArray(payload.history)
              ? (payload.history as MetricHistorySample[])
              : undefined;
            const nextDash =
              payload.dashboard && typeof payload.dashboard === "object"
                ? (payload.dashboard as Record<string, unknown>)
                : undefined;
            const nextSummary =
              payload.summary && typeof payload.summary === "object"
                ? (payload.summary as ProjectTabSummary)
                : undefined;
            if (nextSummary) {
              setProjects((prev) =>
                prev.map((proj) => (proj.id === pid ? { ...proj, ...nextSummary } : proj))
              );
            }
            if (pid === activeIdRef.current) {
              setDetail((prev) => {
                if (!prev || prev.summary.id !== pid) return prev;
                return {
                  ...prev,
                  summary: nextSummary ? { ...prev.summary, ...nextSummary } : prev.summary,
                  metrics: nextMetrics ?? prev.metrics,
                  history: nextHistory ?? prev.history,
                  dashboard: nextDash ?? prev.dashboard,
                };
              });
              setMetricsUpdatedAt(Date.now());
            }
            return;
          }
          if (
            evName === "project.opened" ||
            evName === "project.closed" ||
            evName === "projects.reordered" ||
            evName === "project.state" ||
            evName === "scene.ready" ||
            evName === "clash.updated" ||
            evName === "issues.updated"
          ) {
            if (
              pid &&
              (evName === "scene.ready" ||
                evName === "project.closed" ||
                (evName === "project.state" && payload?.loading === false))
            ) {
              setProgressByProject((prev) => {
                if (!(pid in prev)) return prev;
                const next = { ...prev };
                delete next[pid];
                return next;
              });
            }
            loadProjects();
            if (evName === "project.opened" && pid) {
              setActiveId(pid);
              loadDetail(pid);
            } else if (pid && pid === activeIdRef.current) {
              loadDetail(pid);
            }
          }
        } catch {
          // ignore malformed WS frames
        }
      };

      ws.onclose = () => {
        if (!closed) retryTimer = window.setTimeout(connect, 1800);
      };
    };

    connect();
    return () => {
      closed = true;
      if (retryTimer !== null) window.clearTimeout(retryTimer);
      if (ws) ws.close();
    };
  }, [client, loadProjects, loadDetail]);

  // Open a project path (file or folder)
  const openProjectPath = useCallback(
    async (path: string) => {
      if (!client || client.boot.readOnly || !path.trim()) return;
      const summary = await client.openProject(path.trim(), { watch: autoWatch });
      await loadProjects();
      setActiveId(summary.id);
    },
    [client, loadProjects, autoWatch]
  );

  // Open multiple model files as a single federated project tab
  const openProjectPaths = useCallback(
    async (paths: string[]) => {
      if (!client || client.boot.readOnly) return;
      const clean = paths.map((p) => p.trim()).filter(Boolean);
      if (clean.length === 0) return;
      const summary =
        clean.length === 1
          ? await client.openProject(clean[0], { watch: autoWatch })
          : await client.openProjectMulti(clean, { watch: autoWatch });
      await loadProjects();
      setActiveId(summary.id);
      if (clean.length > 1) setModelsOpen(true);
    },
    [client, loadProjects, autoWatch]
  );

  // Add one or more model files to the currently active project tab
  const addSourcesToActiveProject = useCallback(
    async (paths: string[]) => {
      const pid = activeIdRef.current;
      if (!client || client.boot.readOnly || !pid) return;
      const clean = paths.map((p) => p.trim()).filter(Boolean);
      if (clean.length === 0) return;
      await client.addSources(pid, clean);
      await loadProjects();
      await loadDetail(pid);
      setModelsOpen(true);
    },
    [client, loadProjects, loadDetail]
  );

  const handleCloseProject = async (id: string) => {
    if (!client) return;
    if (id === activeId) {
      const at = projects.findIndex((p) => p.id === id);
      setActiveId((projects[at + 1] || projects[at - 1])?.id ?? null);
    }
    await client.closeProject(id);
    await loadProjects();
  };

  const handleReorder = async (ids: string[]) => {
    if (!client) return;
    listSeq.current += 1; // a list already on its way still has the old order
    setProjects((prev) =>
      ids.map((id) => prev.find((p) => p.id === id)).filter((p) => p !== undefined)
    );
    try {
      await client.reorderProjects(ids);
    } catch {
      loadProjects(); // not saved: fall back to the order the server has
    }
  };

  // Tauri native OS file/folder drag-and-drop support (all paths + 2-zone overlay)
  useEffect(() => {
    if (!boot?.isTauri || boot.readOnly) return;
    let unlisten: (() => void) | null = null;
    const resolveZone = (pos?: { x: number; y: number }): "add" | "new" | "federated" => {
      if (!activeIdRef.current) return "federated";
      const dpr = window.devicePixelRatio || 1;
      const yCss = pos ? pos.y / dpr : 999;
      return yCss < 64 ? "new" : "add";
    };
    const isModelFilePath = (p: string) => /\.(ifc|bimc|skp|3dm|json)$/i.test(p.trim());

    import("@tauri-apps/api/window")
      .then(({ getCurrentWindow }) =>
        getCurrentWindow().onDragDropEvent((ev) => {
          if (ev.payload.type === "over" || ev.payload.type === "enter") {
            setDragZone(resolveZone(ev.payload.position));
          } else if (ev.payload.type === "leave") {
            setDragZone(null);
          } else if (ev.payload.type === "drop") {
            const zone = resolveZone(ev.payload.position);
            setDragZone(null);
            const dropped = (ev.payload.paths || []).filter(Boolean);
            if (dropped.length === 0) return;
            setDropError(null);
            const runDrop = async () => {
              if (zone === "add" && activeIdRef.current) {
                // Single dropped folder opens as a project tab; model files append into active project.
                if (dropped.length === 1 && !isModelFilePath(dropped[0])) {
                  await openProjectPath(dropped[0]);
                } else {
                  await addSourcesToActiveProject(dropped);
                }
              } else {
                await openProjectPaths(dropped);
              }
            };
            runDrop().catch((err) => {
              setDropError(t("drop.failed", { error: cleanPath(String(err)) }));
            });
          }
        })
      )
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});

    return () => {
      if (unlisten) unlisten();
    };
  }, [boot, openProjectPath, openProjectPaths, addSourcesToActiveProject, t]);

  const handleOpenDialog = async (mode: "file" | "folder" | "add") => {
    if (!client || client.boot.readOnly) return;
    const directory = mode === "folder";
    if (client.boot.isTauri) {
      try {
        const { open } = await import("@tauri-apps/plugin-dialog");
        const selected = await open({
          directory,
          multiple: !directory,
          title:
            mode === "folder"
              ? t("open.dialogFolder")
              : mode === "add"
              ? t("open.dialogAddModels")
              : t("open.dialogFile"),
          filters: directory
            ? undefined
            : [
                {
                  name: t("open.sources"),
                  extensions: ["ifc", "bimc", "skp", "3dm", "json"],
                },
              ],
        });
        const paths = Array.isArray(selected)
          ? selected.filter((s): s is string => typeof s === "string" && Boolean(s))
          : typeof selected === "string" && selected
          ? [selected]
          : [];
        if (paths.length === 0) return;
        if (mode === "add" && activeIdRef.current) {
          await addSourcesToActiveProject(paths);
        } else {
          await openProjectPaths(paths);
        }
      } catch (err) {
        setManualErr(String(err));
        setOpenModalMode(mode === "add" ? "add-sources" : "path");
      }
    } else {
      setManualErr("");
      setOpenModalMode(mode === "add" ? "add-sources" : "path");
    }
  };

  const activeProject = useMemo(
    () => projects.find((p) => p.id === activeId) || null,
    [projects, activeId]
  );

  // Auto-expand Models dock the first time a project with >1 sources becomes active
  useEffect(() => {
    if (!activeProject) return;
    if ((activeProject.sources?.length ?? 0) > 1 && !autoOpenedModelsForRef.current.has(activeProject.id)) {
      autoOpenedModelsForRef.current.add(activeProject.id);
      setModelsOpen(true);
    }
  }, [activeProject?.id, activeProject?.sources?.length]);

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

  // Workspace health behind the small statusbar signature
  const mascotState = useMemo((): { mood: MascotMood; label: string } => {
    if (!boot) return { mood: "loading", label: t("state.starting") };
    if (boot.readOnly) return { mood: "lan", label: t("state.lanReview") };
    if (activeProject?.loading) return { mood: "loading", label: t("state.syncing") };
    if (activeProject?.last_error) return { mood: "error", label: t("state.syncFailed") };
    if (!activeProject) return { mood: "idle", label: t("status.ready") };
    if (clashErrors > 0) return { mood: "warn", label: t("state.clashes") };
    if (activeProject.has_untrusted_scripts) return { mood: "warn", label: t("state.scripts") };
    if (lanInfo.active) return { mood: "lan", label: t("state.sharing") };
    return { mood: "ok", label: t("state.ok") };
  }, [boot, activeProject, clashErrors, lanInfo.active, lang]);

  // Viewport isolation & visibility helpers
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
    [activeHighlightId]
  );

  const handleClearIsolation = useCallback(() => {
    hostFocusModeRef.current = null;
    setActiveHighlightId(null);
    setIsolatedCount(0);
    viewportRef.current?.isolateKeys(null);
  }, []);

  const handleHideSelection = useCallback(() => {
    if (selectedKeys.length === 0) return;
    viewportRef.current?.hideKeys(selectedKeys, { toggle: true });
  }, [selectedKeys]);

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
  }, [selectedKeys, displayState?.selectionIsolated, handleClearIsolation]);

  const handleUnhideAll = useCallback(() => {
    hostFocusModeRef.current = null;
    setActiveHighlightId(null);
    setIsolatedCount(0);
    viewportRef.current?.unhideAll();
  }, []);

  const handleFitSectionToSelection = useCallback(() => {
    viewportRef.current?.fitSectionToSelection();
  }, []);

  const handleClearSelection = useCallback(() => {
    viewportRef.current?.clearSelection();
  }, []);

  const handleDeselectKey = useCallback((syncKey: string) => {
    viewportRef.current?.deselectKey(syncKey);
  }, []);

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
    []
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
    [activeHighlightId]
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
  }, [activeLossy.elementKeys, activeHighlightId]);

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
  }, [activeLossy.elementKeys, activeHighlightId]);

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
    [activeHighlightId]
  );

  const handleFocusClash = useCallback((a: string, b: string) => {
    const keys = [a, b].filter(Boolean);
    hostFocusModeRef.current = "ghost";
    setActiveHighlightId(`clash:${a}:${b}`);
    setIsolatedCount(keys.length);
    viewportRef.current?.highlightKeys(keys, {
      ghostRest: true,
      fit: true,
      colorRgba: [248, 113, 113, 255],
    });
  }, []);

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

  const handleFocusTicket = useCallback((ticket: IssueTicket) => {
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
  }, []);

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
        element_keys: selectedKeys,
        camera_state: vs?.camera || undefined,
        section_box: sec?.enabled ? vs?.sectionBox : undefined,
      });
      await loadDetail(activeProject.id);
      await loadProjects();
    },
    [client, activeProject, selectedKeys, loadDetail, loadProjects]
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

  const handleOpenInFolder = useCallback(async (targetPath?: string) => {
    const p = targetPath || activeProject?.source_path;
    if (!boot?.isTauri || !p) return;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("open_in_folder", { path: p });
    } catch {
      // ignore OS open errors
    }
  }, [boot?.isTauri, activeProject?.source_path]);

  // Per-source instant GPU visibility / 12% ghost / isolate / fit controls (zero rebuild)
  const handleToggleSourceVisibility = useCallback((sourceId: string) => {
    setHiddenSources((prev) => {
      const next = new Set(prev);
      const willHide = !next.has(sourceId);
      if (willHide) next.add(sourceId);
      else next.delete(sourceId);
      viewportRef.current?.setSourceVisibility(sourceId, !willHide);
      return next;
    });
  }, []);

  const handleToggleSourceGhost = useCallback((sourceId: string) => {
    setGhostSources((prev) => {
      const next = new Set(prev);
      const willGhost = !next.has(sourceId);
      if (willGhost) next.add(sourceId);
      else next.delete(sourceId);
      viewportRef.current?.setSourceGhost(sourceId, willGhost);
      return next;
    });
  }, []);

  const handleToggleSourceIsolate = useCallback((sourceId: string) => {
    setIsolatedSourceId((prev) => {
      const next = prev === sourceId ? null : sourceId;
      viewportRef.current?.isolateSource(next);
      return next;
    });
  }, []);

  const handleFocusSource = useCallback((sourceId: string) => {
    viewportRef.current?.focusSource(sourceId);
  }, []);

  const handleRevitPull = useCallback(
    async (targetPid: number, expectedDoc: string): Promise<string | null> => {
      if (!client || !activeProject) return null;
      const safeName =
        expectedDoc.replace(/\.rvt$/i, "").replace(/[^a-zA-Z0-9._-]+/g, "_") || "revit-model";
      const sep = activeProject.root_dir.includes("\\") ? "\\" : "/";
      const defaultPath = `${activeProject.root_dir.replace(/[\\/]+$/, "")}${sep}${safeName}.ir.json`;
      let outPath: string | null = defaultPath;
      if (boot?.isTauri) {
        const { save } = await import("@tauri-apps/plugin-dialog");
        const picked = await save({
          title: t("r.pullDialog"),
          defaultPath,
          filters: [{ name: "bimmux IR", extensions: ["ir.json", "json"] }],
        });
        if (!picked) return null;
        outPath = picked;
      }
      const res = await client.revitPull({
        target_pid: targetPid,
        expected_doc: expectedDoc,
        out_path: outPath,
      });
      return res.out || outPath;
    },
    [client, activeProject, boot?.isTauri, t]
  );

  const paletteCommands = useMemo((): PaletteCommand[] => {
    const hasProj = Boolean(activeProject);
    const cmds: PaletteCommand[] = [];
    if (hasProj) {
      cmds.push(
        {
          id: "mode-kind",
          title: t("cmd.colorKind"),
          subtitle: t("cmd.colorKindSub"),
          shortcut: "1",
          keywords: "color kind category",
          run: () => viewportRef.current?.setColorMode("kind"),
        },
        {
          id: "mode-mono",
          title: t("cmd.colorMono"),
          subtitle: t("cmd.colorMonoSub"),
          shortcut: "B",
          keywords: "monochrome clay white",
          run: () => viewportRef.current?.setColorMode("mono"),
        },
        {
          id: "mode-lens",
          title: t("cmd.colorLens"),
          subtitle: t("cmd.colorLensSub"),
          shortcut: "4",
          keywords: "lens type level material parameter",
          run: () => viewportRef.current?.setColorMode("lens"),
        }
      );
      if (displayState?.hasDiff) {
        cmds.push({
          id: "mode-diff",
          title: t("cmd.colorDiff"),
          subtitle: t("cmd.colorDiffSub"),
          shortcut: "3",
          keywords: "diff compare changes",
          run: () => viewportRef.current?.setColorMode("diff"),
        });
      }
      if (activeLossy.count > 0 && activeLossy.elementKeys.length > 0) {
        cmds.push(
          {
            id: "lossy-highlight",
            title: t("lossy.highlight"),
            subtitle: t("lossy.banner", { elements: tn("element", activeLossy.count) }),
            keywords: "lossy simplified approximated warning highlight",
            run: () => handleToggleLossyHighlight(),
          },
          {
            id: "lossy-isolate",
            title: t("lossy.isolate"),
            subtitle: t("lossy.banner", { elements: tn("element", activeLossy.count) }),
            keywords: "lossy simplified approximated isolate",
            run: () => handleToggleLossyIsolate(),
          }
        );
      }
      cmds.push(
        {
          id: "section-box",
          title: t("cmd.sectionBox"),
          subtitle: t("cmd.sectionBoxSub"),
          shortcut: "S",
          keywords: "section box clip cut",
          run: () => viewportRef.current?.sendShortcut("s"),
        },
        {
          id: "section-plane-x",
          title: t("cmd.sectionX"),
          subtitle: t("cmd.sectionPlaneSub", { axis: "X" }),
          keywords: "section plane slice x",
          run: () => viewportRef.current?.setSectionPlane({ enabled: true, axis: "x" }),
        },
        {
          id: "section-plane-y",
          title: t("cmd.sectionY"),
          subtitle: t("cmd.sectionPlaneSub", { axis: "Y" }),
          keywords: "section plane slice y",
          run: () => viewportRef.current?.setSectionPlane({ enabled: true, axis: "y" }),
        },
        {
          id: "section-plane-z",
          title: t("cmd.sectionZ"),
          subtitle: t("cmd.sectionPlaneSub", { axis: "Z" }),
          keywords: "section plane slice z elevation floor",
          run: () => viewportRef.current?.setSectionPlane({ enabled: true, axis: "z" }),
        }
      );
      if (displayState?.sectionBoxEnabled) {
        cmds.push({
          id: "section-off",
          title: t("cmd.sectionOff"),
          keywords: "section box plane off disable",
          run: () => viewportRef.current?.setSectionBox({ enabled: false }),
        });
      }
      cmds.push(
        {
          id: "measure",
          title: t("cmd.measure"),
          subtitle: t("cmd.measureSub"),
          shortcut: "M",
          keywords: "measure distance dimension",
          run: () => viewportRef.current?.sendShortcut("m"),
        }
      );
      if ((displayState?.measureCount ?? 0) > 0) {
        cmds.push({
          id: "measure-clear",
          title: t("cmd.measureClear"),
          keywords: "clear measurements",
          run: () => viewportRef.current?.clearMeasurements(),
        });
      }
      cmds.push(
        {
          id: "plan-2d",
          title: t("cmd.plan2d"),
          subtitle: t("cmd.plan2dSub"),
          shortcut: "G",
          keywords: "plan 2d floor top",
          run: () => viewportRef.current?.sendShortcut("g"),
        },
        {
          id: "edges",
          title: t("cmd.edges"),
          shortcut: "E",
          keywords: "edges outlines lines",
          run: () => viewportRef.current?.sendShortcut("e"),
        },
        {
          id: "xray",
          title: t("cmd.xray"),
          shortcut: "X",
          keywords: "xray transparent ghost",
          run: () => viewportRef.current?.sendShortcut("x"),
        },
        {
          id: "hide",
          title: t("cmd.hide"),
          shortcut: "H",
          keywords: "hide selection",
          run: () => viewportRef.current?.sendShortcut("h"),
        },
        {
          id: "isolate",
          title: t("cmd.isolate"),
          shortcut: "I",
          keywords: "isolate selection",
          run: () => viewportRef.current?.sendShortcut("i"),
        },
        {
          id: "unhide-all",
          title: t("cmd.unhideAll"),
          shortcut: "⇧H",
          keywords: "unhide show all reset visibility",
          run: () => handleUnhideAll(),
        },
        {
          id: "fit",
          title: t("cmd.fit"),
          shortcut: "F",
          keywords: "fit focus zoom",
          run: () => viewportRef.current?.sendShortcut("f"),
        },
        {
          id: "iso",
          title: t("cmd.iso"),
          keywords: "isometric camera 3d",
          run: () => viewportRef.current?.setPreset("iso"),
        },
        {
          id: "top",
          title: t("cmd.top"),
          keywords: "top camera",
          run: () => viewportRef.current?.setPreset("top"),
        },
        {
          id: "projection",
          title: t("cmd.projection"),
          subtitle: t("cmd.projectionSub"),
          shortcut: "O",
          keywords: "perspective orthographic projection",
          run: () => viewportRef.current?.sendShortcut("o"),
        },
        {
          id: "tree",
          title: t("cmd.tree"),
          shortcut: "T",
          keywords: "model tree sidebar hierarchy",
          run: () => viewportRef.current?.sendShortcut("t"),
        },
        {
          id: "save-png",
          title: t("cmd.savePng"),
          shortcut: "P",
          keywords: "png screenshot image export",
          run: () => viewportRef.current?.exportPng(),
        },
        {
          id: "properties",
          title: t("cmd.properties"),
          keywords: "properties inspector pset attributes",
          run: () => openPropertiesTab(),
        },
        {
          id: "toggle-models",
          title: t("mod.toggle"),
          keywords: "models federation sources layers",
          run: () => setModelsOpen((v) => !v),
        },
        {
          id: "toggle-inspector",
          title: t("cmd.inspector"),
          keywords: "inspector panel sidebar",
          run: () => setPanelOpen((v) => !v),
        }
      );
      if (!boot?.readOnly && client && activeProject) {
        cmds.push({
          id: "reload",
          title: t("cmd.reload"),
          keywords: "reload refresh sync",
          run: () => {
            client.refreshProject(activeProject.id).catch(() => {});
          },
        });
      }
      if (engine) {
        cmds.push({
          id: "switch-engine",
          title: t("cmd.switchEngine"),
          subtitle: t("cmd.switchEngineSub", { engine: formatEngineLabel(engine) }),
          keywords: "webgpu webgl engine renderer",
          run: () => viewportRef.current?.switchEngine(),
        });
      }
    }
    cmds.push(
      {
        id: "switch-theme",
        title: t("cmd.theme"),
        subtitle: theme === "dark" ? t("cmd.themeToLight") : t("cmd.themeToDark"),
        keywords: "theme dark light",
        run: () => setTheme((prev) => (prev === "dark" ? "light" : "dark")),
      },
      {
        id: "open-settings",
        title: t("cmd.settings"),
        keywords: "settings preferences language",
        run: () => setSettingsOpen(true),
      }
    );
    return cmds;
  }, [
    activeProject,
    displayState?.hasDiff,
    displayState?.sectionBoxEnabled,
    displayState?.measureCount,
    boot?.readOnly,
    client,
    engine,
    theme,
    activeLossy.count,
    activeLossy.elementKeys.length,
    handleToggleLossyHighlight,
    handleToggleLossyIsolate,
    handleUnhideAll,
    openPropertiesTab,
    t,
    tn,
    lang,
  ]);

  // Inspector resize. Pointer capture keeps the drag alive while it crosses the 3D iframe.
  const startPanelResize = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const handle = e.currentTarget;
    const startX = e.clientX;
    const startW = panelWidth;
    handle.setPointerCapture(e.pointerId);
    const onMove = (me: PointerEvent) => setPanelWidth(clampPanel(startW + (startX - me.clientX)));
    const onEnd = () => {
      handle.removeEventListener("pointermove", onMove);
      handle.removeEventListener("lostpointercapture", onEnd);
    };
    handle.addEventListener("pointermove", onMove);
    handle.addEventListener("lostpointercapture", onEnd);
  };

  // Tauri window controls
  const winAction = async (kind: "min" | "max" | "close") => {
    if (!boot?.isTauri) return;
    try {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      const w = getCurrentWindow();
      if (kind === "min") await w.minimize();
      else if (kind === "max") await w.toggleMaximize();
      else await w.close();
    } catch {
      // ignore
    }
  };

  const toggleLanShare = async () => {
    if (!client || client.boot.readOnly || lanBusy) return;
    setLanBusy(true);
    try {
      const next = lanInfo.active
        ? await client.stopLanShare()
        : await client.startLanShare(8780);
      setLanInfo(next);
    } finally {
      setLanBusy(false);
    }
  };

  const latestActivity = activities[activities.length - 1] || null;
  const openTicketsCount = activeProject?.issues_open ?? 0;
  const drawingDefectsCount =
    activeDetail?.drawings?.defects.length ?? activeProject?.drawings_defects_count ?? 0;
  const checksCount =
    clashErrors +
    drawingDefectsCount +
    (activeProject?.has_untrusted_scripts ? 1 : 0);

  const submitManualPath = async () => {
    const rawLines = manualPath
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (rawLines.length === 0) return;
    try {
      if (openModalMode === "add-sources" && activeIdRef.current) {
        await addSourcesToActiveProject(rawLines);
      } else {
        await openProjectPaths(rawLines);
      }
      setManualPath("");
      setOpenModalMode(null);
    } catch (err) {
      setManualErr(String(err));
    }
  };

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

  const revitLive = revitTargets.length > 0;
  const hasBaseline = Boolean(activeProject?.baseline_path);
  const isComparingBaseline = activeProject?.compare_project_id === BASELINE_COMPARE_ID;
  const compareTarget =
    activeProject?.compare_project_id && !isComparingBaseline
      ? projects.find((p) => p.id === activeProject.compare_project_id) || null
      : null;
  const compareLabel = isComparingBaseline
    ? t("ctx.baseline")
    : compareTarget?.name || null;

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

  const sourcesCount = activeProject?.sources?.length ?? 1;

  return (
    <div className="cockpit-root">
      {dragZone ? (
        activeProject ? (
          <div className="drop-overlay-2zone" aria-hidden="true">
            <div className={`drop-zone-top ${dragZone === "new" ? "active" : ""}`}>
              <span>{t("drop.newZone")}</span>
            </div>
            <div className={`drop-zone-main ${dragZone === "add" ? "active" : ""}`}>
              <span>{t("drop.addZone", { name: activeProject.name })}</span>
            </div>
          </div>
        ) : (
          <div className="drop-overlay-single" aria-hidden="true">
            <span>{t("drop.federated")}</span>
          </div>
        )
      ) : null}

      {dropError ? (
        <div className="drop-error-banner" role="alert">
          <span>{dropError}</span>
          <button
            type="button"
            className="icon-btn sm"
            aria-label={t("common.close")}
            onClick={() => setDropError(null)}
          >
            <X size={13} />
          </button>
        </div>
      ) : null}

      {/* Top header: projects on the left, utilities on the right */}
      <header className="topbar" data-tauri-drag-region>
        {activeProject ? (
          <button
            type="button"
            className={`icon-btn ${treeOpen ? "active" : ""}`}
            aria-pressed={treeOpen}
            onClick={handleToggleTree}
            title={treeOpen ? t("tree.hide") : t("tree.show")}
            aria-label={treeOpen ? t("tree.hide") : t("tree.show")}
          >
            <PanelLeft size={15} />
          </button>
        ) : null}

        <TabStrip
          projects={projects}
          activeId={activeId}
          readOnly={boot.readOnly}
          onSelect={setActiveId}
          onClose={handleCloseProject}
          onReorder={handleReorder}
        />

        {!boot.readOnly ? (
          <div className="anchor" ref={menu === "open" ? menuRef : undefined}>
            <button
              type="button"
              className={`icon-btn ${menu === "open" ? "active" : ""}`}
              aria-haspopup="menu"
              aria-expanded={menu === "open"}
              aria-label={t("open.title")}
              title={t("open.title")}
              onClick={() => toggleMenu("open")}
            >
              <Plus size={16} />
            </button>
            {menu === "open" ? (
              <div className="popover menu two-line left" role="menu">
                {activeProject ? (
                  <>
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        closeMenu();
                        handleOpenDialog("add");
                      }}
                    >
                      <FilePlus2 size={15} />
                      <span>
                        <span>{t("open.addToProject", { name: activeProject.name })}</span>
                        <span className="menu-hint">{t("open.addToProjectHint")}</span>
                      </span>
                    </button>
                    <div className="menu-sep" role="separator" />
                  </>
                ) : null}
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    closeMenu();
                    handleOpenDialog("file");
                  }}
                >
                  <FileBox size={15} />
                  <span>
                    <span>{t("open.file")}</span>
                    <span className="menu-hint">{t("open.fileHint")}</span>
                  </span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    closeMenu();
                    handleOpenDialog("folder");
                  }}
                >
                  <FolderOpen size={15} />
                  <span>
                    <span>{t("open.folder")}</span>
                    <span className="menu-hint">{t("open.folderHint")}</span>
                  </span>
                </button>
              </div>
            ) : null}
          </div>
        ) : null}

        {activeProject ? (
          <button
            type="button"
            className={`icon-btn models-toggle-btn ${modelsOpen ? "active" : ""}`}
            aria-pressed={modelsOpen}
            aria-label={t("mod.toggle")}
            title={t("mod.toggle")}
            onClick={() => setModelsOpen((v) => !v)}
          >
            <Layers size={15} />
            {sourcesCount > 1 ? <span className="models-toggle-num num">{sourcesCount}</span> : null}
          </button>
        ) : null}

        <div className="topbar-space" data-tauri-drag-region />

        {activeProject ? (
          <SearchBar
            key={activeProject.id}
            ref={searchRef}
            elements={sceneIndex?.id === activeProject.id ? sceneIndex.elements : null}
            onPick={handleSearchPick}
            onIsolate={handleSearchIsolate}
            onOpenPalette={() => setPaletteOpen(true)}
          />
        ) : null}

        <div className="utilities">
          {boot.readOnly ? (
            <span
              className="ro-badge"
              role="img"
              aria-label={t("readonly.label")}
              title={`${t("readonly.label")} — ${t("readonly.hint")}`}
            >
              <Lock size={14} />
            </span>
          ) : (
            <div className="anchor" ref={menu === "lan" ? menuRef : undefined}>
              <button
                type="button"
                className={`icon-btn lan-btn ${menu === "lan" ? "active" : ""}`}
                aria-expanded={menu === "lan"}
                aria-label={lanInfo.active ? t("lan.buttonOn") : t("lan.button")}
                onClick={() => toggleMenu("lan")}
                title={lanInfo.active ? t("lan.hintOn") : t("lan.hint")}
              >
                <Radio size={15} className={lanInfo.active ? "txt-ok" : ""} />
                <span className={`live-dot ${lanInfo.active ? "on" : ""}`} />
              </button>

              {menu === "lan" ? (
                <div className="popover lan right">
                  <h2>{t("lan.title")}</h2>
                  <p className="muted">{t("lan.body")}</p>
                  {lanInfo.active && lanInfo.url ? (
                    <div className="url-box">
                      <code className="mono" title={lanInfo.url}>
                        {lanInfo.url}
                      </code>
                      <button
                        type="button"
                        className="icon-btn sm"
                        title={t("lan.copy")}
                        aria-label={t("lan.copy")}
                        onClick={async () => {
                          try {
                            await navigator.clipboard.writeText(lanInfo.url!);
                            setLanCopied(true);
                            window.setTimeout(() => setLanCopied(false), 1500);
                          } catch {
                            // ignore
                          }
                        }}
                      >
                        {lanCopied ? <Check size={13} /> : <Copy size={13} />}
                      </button>
                    </div>
                  ) : null}
                  <button
                    type="button"
                    className={`btn wide ${lanInfo.active ? "" : "solid"}`}
                    disabled={lanBusy}
                    onClick={toggleLanShare}
                  >
                    {lanBusy ? t("common.working") : lanInfo.active ? t("lan.stop") : t("lan.start")}
                  </button>
                </div>
              ) : null}
            </div>
          )}

          <button
            type="button"
            className={`icon-btn ${settingsOpen ? "active" : ""}`}
            data-settings-toggle
            aria-haspopup="dialog"
            aria-expanded={settingsOpen}
            onClick={() => setSettingsOpen(true)}
            title={t("settings.title")}
            aria-label={t("settings.title")}
          >
            <Settings size={15} />
          </button>

          {activeProject ? (
            <button
              type="button"
              className="icon-btn"
              aria-pressed={panelOpen}
              onClick={() => setPanelOpen((v) => !v)}
              title={panelOpen ? t("inspector.hide") : t("inspector.show")}
              aria-label={panelOpen ? t("inspector.hide") : t("inspector.show")}
            >
              <PanelRight size={15} />
            </button>
          ) : null}

          {boot.isTauri ? (
            <div className="win-controls">
              <button type="button" aria-label={t("win.min")} onClick={() => winAction("min")}>
                <Minus size={14} />
              </button>
              <button type="button" aria-label={t("win.max")} onClick={() => winAction("max")}>
                <Square size={11} />
              </button>
              <button
                type="button"
                className="close"
                aria-label={t("common.close")}
                onClick={() => winAction("close")}
              >
                <X size={15} />
              </button>
            </div>
          ) : null}
        </div>
      </header>

      {/* Recessed shell: collapsible Models dock, framed 3D stage, and inspector */}
      <main className="workspace">
        {activeProject && modelsOpen ? (
          <ModelsPanel
            project={activeProject}
            hiddenSources={hiddenSources}
            ghostSources={ghostSources}
            isolatedSourceId={isolatedSourceId}
            readOnly={boot.readOnly}
            isTauri={boot.isTauri}
            onClose={() => setModelsOpen(false)}
            onToggleVisibility={handleToggleSourceVisibility}
            onToggleGhost={handleToggleSourceGhost}
            onToggleIsolate={handleToggleSourceIsolate}
            onFocusSource={handleFocusSource}
            onAddModels={() => handleOpenDialog("add")}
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
              setHiddenSources((prev) => {
                const next = new Set(prev);
                next.delete(sid);
                return next;
              });
              setGhostSources((prev) => {
                const next = new Set(prev);
                next.delete(sid);
                return next;
              });
              setIsolatedSourceId((prev) => (prev === sid ? null : prev));
              await loadProjects();
              await loadDetail(activeProject.id);
            }}
            onRevealSource={(path) => handleOpenInFolder(path)}
            onSaveConfig={async () => {
              const res = await client.saveProjectConfig(activeProject.id);
              await loadProjects();
              return res.path;
            }}
          />
        ) : null}

        <section className="frame stage">
          {activeProject && activeLossy.count > 0 ? (
            <LossyBanner
              summary={activeLossy}
              activeHighlightId={activeHighlightId}
              onToggleHighlight={handleToggleLossyHighlight}
              onToggleIsolate={handleToggleLossyIsolate}
              onHighlightReason={handleHighlightLossyReason}
            />
          ) : null}

          <ViewportHost
            ref={viewportRef}
            client={client}
            activeProject={activeProject}
            loadingProgress={activeProject ? progressByProject[activeProject.id] || null : null}
            theme={theme}
            initialLook={initialLook}
            multiSelectKey={multiSelectKey}
            hoverTooltip={hoverTooltip}
            clashReport={activeDetail?.clash || null}
            selectedKeys={selectedKeys}
            isolatedCount={isolatedCount}
            viewerIsolated={Boolean(displayState?.isolated)}
            viewerIsolatedCount={displayState?.isolatedCount ?? 0}
            hiddenCount={displayState?.hiddenCount ?? 0}
            allSelectedHidden={Boolean(displayState?.allSelectedHidden)}
            selectionIsolated={Boolean(displayState?.selectionIsolated)}
            onSelectionChanged={handleSelectionChanged}
            onDisplayStateChange={handleDisplayStateChange}
            onHideSelection={handleHideSelection}
            onIsolateSelection={handleIsolateSelection}
            onFitSectionToSelection={handleFitSectionToSelection}
            onClearSelection={handleClearSelection}
            onClearHostFocus={handleClearHostFocus}
            onUnhideAll={handleUnhideAll}
            onCreateTicketFromSelection={() => {
              setPanelOpen(true);
              setRightTab("tickets");
              setTicketComposerOpen(true);
            }}
            onSceneLoaded={handleSceneLoaded}
            onSearchShortcut={focusSearch}
            onCommandPaletteShortcut={toggleCommandPalette}
            onOpenProperties={openPropertiesTab}
            onDrawerOpenChange={setTreeOpen}
            onEngineChange={setEngine}
          />

          {!activeProject ? (
            <div className="welcome">
              <div className="welcome-card">
                <AsciiMascot mood={boot.readOnly ? "lan" : "idle"} />
                <h1>{boot.readOnly ? t("welcome.waitTitle") : t("welcome.title")}</h1>
                <p>{boot.readOnly ? t("welcome.waitBody") : t("welcome.body")}</p>
                {!boot.readOnly ? (
                  <>
                    <div className="btn-row">
                      <button
                        type="button"
                        className="btn solid lg"
                        onClick={() => handleOpenDialog("file")}
                      >
                        {t("welcome.file")}
                      </button>
                      <button type="button" className="btn lg" onClick={() => handleOpenDialog("folder")}>
                        {t("welcome.folder")}
                      </button>
                    </div>
                    <p className="welcome-formats">
                      {t(boot.isTauri ? "welcome.drop" : "welcome.reads", { formats: MODEL_FORMATS })}
                    </p>
                  </>
                ) : null}
              </div>
            </div>
          ) : null}
        </section>

        {activeProject && panelOpen ? (
          <>
            <div
              className="resizer"
              role="separator"
              aria-orientation="vertical"
              aria-label={t("inspector.resize")}
              aria-valuenow={panelWidth}
              tabIndex={0}
              onPointerDown={startPanelResize}
              onDoubleClick={() => setPanelWidth(PANEL_DEFAULT)}
              onKeyDown={(e) => {
                if (e.key === "ArrowLeft") setPanelWidth((w) => clampPanel(w + 16));
                if (e.key === "ArrowRight") setPanelWidth((w) => clampPanel(w - 16));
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
                        onClick={() => handleOpenInFolder()}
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
                          onClick={() => toggleMenu("compare")}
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
                                    closeMenu();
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
                    onClick={() => setRightTab(tab.id)}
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
                    storeysCount={
                      sceneIndex?.id === activeProject.id ? sceneIndex.levels.length : 0
                    }
                    selectedKeys={selectedKeys}
                    selectedSubpart={selectedSubpart}
                    activeHighlightId={activeHighlightId}
                    lossyByElementKey={activeLossy.byElementKey}
                    clashReport={activeDetail?.clash || null}
                    drawings={activeDetail?.drawings || null}
                    onFocusElement={handleSearchPick}
                    onSelectSubpart={handleSelectSubpart}
                    onHighlightSubparts={handleHighlightSubparts}
                    onFocusClash={handleFocusClash}
                    onDeselectKey={handleDeselectKey}
                    onClearSelection={handleClearSelection}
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
                    onIsolateElements={handleIsolateElements}
                    onSaveDashboard={async (nextDash) => {
                      await client.updateDashboard(activeProject.id, nextDash);
                      await loadDetail(activeProject.id);
                    }}
                    onReloadDashboard={async () => {
                      await client.reloadDashboard(activeProject.id);
                      const res = await client.listMetricPresets().catch(() => null);
                      if (res?.user) setUserPresets(res.user);
                      await loadDetail(activeProject.id);
                      setMetricsUpdatedAt(Date.now());
                    }}
                    onSaveUserPreset={async (slug, title, mode) => {
                      await client.saveMetricPreset(slug, {
                        title,
                        project_id: activeProject.id,
                        mode,
                        overwrite: true,
                      });
                      const res = await client.listMetricPresets().catch(() => null);
                      if (res?.user) setUserPresets(res.user);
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
                    onComposerOpenChange={setTicketComposerOpen}
                    onFocusTicket={handleFocusTicket}
                    onCreateTicket={handleCreateTicket}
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
                    onFocusClash={handleFocusClash}
                    onPromoteClashToTicket={handlePromoteClashToTicket}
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
                      setRevitTargets(await client.listRevitTargets());
                    }}
                    onGuard={async (action, docPattern) => {
                      await client.revitGuard(action, docPattern);
                      setRevitTargets(await client.listRevitTargets());
                    }}
                    onPlan={(req) =>
                      client.revitPlan({
                        project_id: activeProject.id,
                        ...req,
                      })
                    }
                    onApply={(ticket, confirmDeletes) =>
                      client.revitApply(ticket, confirmDeletes)
                    }
                    onCapture={(pid, doc) => client.revitCaptureBlobUrl(pid, doc)}
                    onPull={handleRevitPull}
                    onOpenPulled={openProjectPath}
                  />
                </div>
              </div>
            </aside>
          </>
        ) : null}
      </main>

      <footer className="statusbar">
        <div className="anchor sb-anchor" ref={menu === "activity" ? menuRef : undefined}>
          <button
            type="button"
            className={`sb-msg sb-btn level-${latestActivity?.level || "info"} ${menu === "activity" ? "active" : ""}`}
            aria-expanded={menu === "activity"}
            aria-haspopup="dialog"
            title={t("activity.openHint")}
            onClick={() => toggleMenu("activity")}
          >
            {latestActivity ? cleanPath(activityText(latestActivity.message)) : t("status.ready")}
          </button>

          {menu === "activity" ? (
            <div className="popover activity-pop left up" role="dialog" aria-label={t("activity.title")}>
              <div className="activity-head">
                <h2>{t("activity.title")}</h2>
                <button
                  type="button"
                  className="icon-btn sm"
                  disabled={activities.length === 0}
                  title={t("activity.copy")}
                  aria-label={t("activity.copy")}
                  onClick={async () => {
                    const text = [...activities]
                      .reverse()
                      .map(
                        (a) =>
                          `[${formatActivityTime(a.ts_ms)}] [${a.level || "info"}] ${cleanPath(
                            activityText(a.message)
                          )}`
                      )
                      .join("\n");
                    try {
                      await navigator.clipboard.writeText(text);
                      setActivityCopied(true);
                      window.setTimeout(() => setActivityCopied(false), 1500);
                    } catch {
                      // ignore
                    }
                  }}
                >
                  {activityCopied ? <Check size={13} /> : <Copy size={13} />}
                </button>
              </div>
              {activities.length === 0 ? (
                <p className="muted activity-empty">{t("activity.empty")}</p>
              ) : (
                <div className="activity-list">
                  {[...activities].reverse().map((entry, idx) => (
                    <div
                      key={`${entry.ts_ms}-${idx}`}
                      className={`activity-row level-${entry.level || "info"}`}
                    >
                      <span className="activity-dot" aria-hidden="true" />
                      <span className="activity-time mono num">{formatActivityTime(entry.ts_ms)}</span>
                      <span className="activity-text">
                        {cleanPath(activityText(entry.message))}
                      </span>
                    </div>
                  ))}
                </div>
              )}
            </div>
          ) : null}
        </div>
        <div className="sb-right">
          {engine ? (
            <span className="hud-engine-pill">{formatEngineLabel(engine)}</span>
          ) : null}
          <AsciiMascot mood={mascotState.mood} title={mascotState.label} />
          <span className="num">cockpit v{boot.version}</span>
        </div>
      </footer>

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
          activeProject && sceneIndex?.id === activeProject.id ? sceneIndex.elements : null
        }
        clashes={parsedClash.clashes}
        tickets={activeDetail?.issues || []}
        onPickElement={handleSearchPick}
        onPickClash={(c) => handleFocusClash(c.a, c.b)}
        onPickTicket={(tk) => {
          setPanelOpen(true);
          setRightTab("tickets");
          handleFocusTicket(tk);
        }}
      />

      {/* Path prompt for browser mode, where no native file dialog exists */}
      {openModalMode !== null ? (
        <div className="modal-backdrop" onPointerDown={() => setOpenModalMode(null)}>
          <div
            className="modal-card"
            role="dialog"
            aria-modal="true"
            aria-label={openModalMode === "add-sources" ? t("mod.addModels") : t("open.title")}
            onPointerDown={(e) => e.stopPropagation()}
            onKeyDown={(e) => {
              if (e.key === "Escape") setOpenModalMode(null);
              if (e.key === "Enter" && e.target instanceof HTMLInputElement) submitManualPath();
            }}
          >
            <div className="card-head">
              <h2>{openModalMode === "add-sources" ? t("mod.addModels") : t("open.title")}</h2>
              <button
                type="button"
                className="icon-btn sm"
                aria-label={t("common.close")}
                onClick={() => setOpenModalMode(null)}
              >
                <X size={14} />
              </button>
            </div>
            <input
              className="input mono"
              autoFocus
              aria-label={t("open.pathLabel")}
              placeholder="D:\Projects\House\model.bimc"
              value={manualPath}
              onChange={(e) => setManualPath(e.target.value)}
            />
            {manualErr ? (
              <div className="note note-fail" role="alert">
                {manualErr}
              </div>
            ) : null}
            <div className="card-foot">
              <span className="muted">{t("open.pathHint")}</span>
              <button
                type="button"
                className="btn solid"
                disabled={!manualPath.trim()}
                onClick={submitManualPath}
              >
                {t("open.submit")}
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}

function basename(p: string): string {
  const clean = p.replace(/[\\/]+$/, "");
  const parts = clean.split(/[\\/]/);
  return parts[parts.length - 1] || clean;
}

function formatActivityTime(tsMs: number): string {
  try {
    const d = new Date(tsMs);
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  } catch {
    return "--:--:--";
  }
}
