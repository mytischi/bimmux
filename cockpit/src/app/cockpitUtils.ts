import { t } from "../i18n";
import type {
  BootstrapInfo,
  LanShareInfo,
  LossySummary,
  ProjectTabSummary,
  SceneDiagnostic,
  SceneElement,
  SceneLevel,
} from "../types";
import type { MascotMood } from "../components/AsciiMascot";
import type { ViewportLook } from "../components/ViewportHost";

export type RightTab = "properties" | "metrics" | "tickets" | "checks" | "view" | "revit";
export type AppMenu = "open" | "lan" | "compare" | "activity";
export type DragZone = "add" | "new" | "federated";
export type OpenModalMode = "path" | "add-sources";

export interface SceneIndexState {
  id: string;
  elements: SceneElement[];
  levels: SceneLevel[];
  diagnostics: SceneDiagnostic[];
  lossySummary: LossySummary | null;
}

export const BASELINE_COMPARE_ID = "__baseline__";

export const VIEWPORT_SHORTCUT_KEYS = new Set([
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

export const PANEL_DEFAULT = 400;

export const clampPanel = (w: number) => {
  const maxW =
    typeof window !== "undefined" ? Math.min(600, Math.max(280, window.innerWidth - 340)) : 600;
  const minW = Math.min(340, maxW);
  return Math.max(minW, Math.min(maxW, w));
};

export const FORMAT_LABEL: Record<string, string> = {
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

export function formatEngineLabel(raw: string): string {
  const key = raw.replace(/\s*\([^)]*\)/g, "").trim().toLowerCase();
  return ENGINE_LABEL[key] || raw.replace(/\s*\([^)]*\)/g, "").trim();
}

export const MODEL_FORMATS = ".ifc, .bimc, .skp, .3dm, .ir.json";

/** Places where the browser's own context menu (copy, paste, spelling) is still useful. */
export const NATIVE_MENU_AREAS = 'input, textarea, [contenteditable="true"], code';
export const EDITABLE =
  'input:not([type="checkbox"], [type="range"]), textarea, select, [contenteditable="true"]';

export function readLook(): ViewportLook {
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

export function basename(p: string): string {
  const clean = p.replace(/[\\/]+$/, "");
  const parts = clean.split(/[\\/]/);
  return parts[parts.length - 1] || clean;
}

export function formatActivityTime(tsMs: number): string {
  try {
    const d = new Date(tsMs);
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  } catch {
    return "--:--:--";
  }
}

export function computeMascotState(
  boot: BootstrapInfo | null,
  activeProject: ProjectTabSummary | null,
  clashErrors: number,
  lanInfo: LanShareInfo
): { mood: MascotMood; label: string } {
  if (!boot) return { mood: "loading", label: t("state.starting") };
  if (boot.readOnly) return { mood: "lan", label: t("state.lanReview") };
  if (activeProject?.loading) return { mood: "loading", label: t("state.syncing") };
  if (activeProject?.last_error) return { mood: "error", label: t("state.syncFailed") };
  if (!activeProject) return { mood: "idle", label: t("status.ready") };
  if (clashErrors > 0) return { mood: "warn", label: t("state.clashes") };
  if (activeProject.has_untrusted_scripts) return { mood: "warn", label: t("state.scripts") };
  if (lanInfo.active) return { mood: "lan", label: t("state.sharing") };
  return { mood: "ok", label: t("state.ok") };
}

export async function runTauriWindowAction(
  isTauri: boolean | undefined,
  kind: "min" | "max" | "close"
): Promise<void> {
  if (!isTauri) return;
  try {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    const w = getCurrentWindow();
    if (kind === "min") await w.minimize();
    else if (kind === "max") await w.toggleMaximize();
    else await w.close();
  } catch {
    // ignore
  }
}
