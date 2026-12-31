import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { CockpitClient, resolveBootstrap } from "../api";
import type {
  ActivityEntry,
  BootstrapInfo,
  LanShareInfo,
  LoadingProgress,
  MetricHistorySample,
  MetricsReport,
  ProjectDetail,
  ProjectTabSummary,
  RevitTargetItem,
  UserPresetInfo,
} from "../types";
import type { RightTab } from "./cockpitUtils";

export function useCockpitBackend(rightTab: RightTab) {
  const [boot, setBoot] = useState<BootstrapInfo | null>(null);
  const [bootErr, setBootErr] = useState<string>("");
  const client = useMemo(() => (boot ? new CockpitClient(boot) : null), [boot]);

  const [projects, setProjects] = useState<ProjectTabSummary[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [detail, setDetail] = useState<ProjectDetail | null>(null);
  const [revitTargets, setRevitTargets] = useState<RevitTargetItem[]>([]);
  const [lanInfo, setLanInfo] = useState<LanShareInfo>({
    active: false,
    url: null,
    bind: null,
    token: null,
    read_only: true,
  });
  const [lanBusy, setLanBusy] = useState(false);
  const [activities, setActivities] = useState<ActivityEntry[]>([]);
  const [userPresets, setUserPresets] = useState<UserPresetInfo[]>([]);
  const [metricsUpdatedAt, setMetricsUpdatedAt] = useState<number>(0);
  const [progressByProject, setProgressByProject] = useState<Record<string, LoadingProgress>>({});

  const activeIdRef = useRef<string | null>(null);
  activeIdRef.current = activeId;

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

  // Fetch active project detail on tab change
  useEffect(() => {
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
            const stageDetail = payload.detail ? String(payload.detail) : undefined;
            setProgressByProject((prev) => ({
              ...prev,
              [pid]: { stage, detail: stageDetail },
            }));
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

  return {
    boot,
    bootErr,
    client,
    projects,
    activeId,
    setActiveId,
    activeIdRef,
    detail,
    revitTargets,
    setRevitTargets,
    lanInfo,
    lanBusy,
    toggleLanShare,
    activities,
    userPresets,
    setUserPresets,
    metricsUpdatedAt,
    setMetricsUpdatedAt,
    progressByProject,
    loadProjects,
    loadDetail,
    handleCloseProject,
    handleReorder,
  };
}
