import { useCallback, useEffect, useState, type Dispatch, type RefObject, type SetStateAction } from "react";
import type { CockpitClient } from "../api";
import { useI18n } from "../i18n";
import type { BootstrapInfo, ProjectTabSummary } from "../types";
import { cleanPath } from "../components/ui";
import type { DragZone, OpenModalMode } from "./cockpitUtils";

export interface UseProjectFileActionsArgs {
  boot: BootstrapInfo | null;
  client: CockpitClient | null;
  activeProject: ProjectTabSummary | null;
  activeIdRef: RefObject<string | null>;
  autoWatch: boolean;
  loadProjects: () => Promise<void>;
  loadDetail: (id: string | null) => Promise<void>;
  setActiveId: Dispatch<SetStateAction<string | null>>;
  setModelsOpen: Dispatch<SetStateAction<boolean>>;
}

export function useProjectFileActions({
  boot,
  client,
  activeProject,
  activeIdRef,
  autoWatch,
  loadProjects,
  loadDetail,
  setActiveId,
  setModelsOpen,
}: UseProjectFileActionsArgs) {
  const { t } = useI18n();
  const [openModalMode, setOpenModalMode] = useState<OpenModalMode | null>(null);
  const [manualPath, setManualPath] = useState("");
  const [manualErr, setManualErr] = useState("");
  const [dragZone, setDragZone] = useState<DragZone | null>(null);
  const [dropError, setDropError] = useState<string | null>(null);

  // Open a project path (file or folder)
  const openProjectPath = useCallback(
    async (path: string) => {
      if (!client || client.boot.readOnly || !path.trim()) return;
      const summary = await client.openProject(path.trim(), { watch: autoWatch });
      await loadProjects();
      setActiveId(summary.id);
    },
    [client, loadProjects, autoWatch, setActiveId]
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
    [client, loadProjects, autoWatch, setActiveId, setModelsOpen]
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
    [client, activeIdRef, loadProjects, loadDetail, setModelsOpen]
  );

  // Tauri native OS file/folder drag-and-drop support (all paths + 2-zone overlay)
  useEffect(() => {
    if (!boot?.isTauri || boot.readOnly) return;
    let unlisten: (() => void) | null = null;
    const resolveZone = (pos?: { x: number; y: number }): DragZone => {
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
  }, [boot, activeIdRef, openProjectPath, openProjectPaths, addSourcesToActiveProject, t]);

  const handleOpenDialog = useCallback(
    async (mode: "file" | "folder" | "add") => {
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
    },
    [client, activeIdRef, addSourcesToActiveProject, openProjectPaths, t]
  );

  const submitManualPath = useCallback(async () => {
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
  }, [manualPath, openModalMode, activeIdRef, addSourcesToActiveProject, openProjectPaths]);

  const handleOpenInFolder = useCallback(
    async (targetPath?: string) => {
      const p = targetPath || activeProject?.source_path;
      if (!boot?.isTauri || !p) return;
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        await invoke("open_in_folder", { path: p });
      } catch {
        // ignore OS open errors
      }
    },
    [boot?.isTauri, activeProject?.source_path]
  );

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

  return {
    openModalMode,
    setOpenModalMode,
    manualPath,
    setManualPath,
    manualErr,
    dragZone,
    dropError,
    setDropError,
    openProjectPath,
    handleOpenDialog,
    submitManualPath,
    handleOpenInFolder,
    handleRevitPull,
  };
}
