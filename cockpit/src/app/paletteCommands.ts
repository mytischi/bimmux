import type { Dispatch, RefObject, SetStateAction } from "react";
import type { CockpitClient } from "../api";
import { t, tn } from "../i18n";
import type { ProjectTabSummary, ViewportDisplayState } from "../types";
import type { PaletteCommand } from "../components/CommandPalette";
import type { ViewportHostHandle } from "../components/ViewportHost";
import { formatEngineLabel } from "./cockpitUtils";

export interface BuildPaletteCommandsArgs {
  activeProject: ProjectTabSummary | null;
  displayState: ViewportDisplayState | null;
  readOnly: boolean | undefined;
  client: CockpitClient | null;
  engine: string;
  theme: "dark" | "light";
  lossyCount: number;
  lossyElementKeysCount: number;
  viewportRef: RefObject<ViewportHostHandle | null>;
  onToggleLossyHighlight: () => void;
  onToggleLossyIsolate: () => void;
  onUnhideAll: () => void;
  onOpenProperties: () => void;
  setModelsOpen: Dispatch<SetStateAction<boolean>>;
  setPanelOpen: Dispatch<SetStateAction<boolean>>;
  setTheme: Dispatch<SetStateAction<"dark" | "light">>;
  setSettingsOpen: Dispatch<SetStateAction<boolean>>;
}

export function buildPaletteCommands({
  activeProject,
  displayState,
  readOnly,
  client,
  engine,
  theme,
  lossyCount,
  lossyElementKeysCount,
  viewportRef,
  onToggleLossyHighlight,
  onToggleLossyIsolate,
  onUnhideAll,
  onOpenProperties,
  setModelsOpen,
  setPanelOpen,
  setTheme,
  setSettingsOpen,
}: BuildPaletteCommandsArgs): PaletteCommand[] {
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
    if (lossyCount > 0 && lossyElementKeysCount > 0) {
      cmds.push(
        {
          id: "lossy-highlight",
          title: t("lossy.highlight"),
          subtitle: t("lossy.banner", { elements: tn("element", lossyCount) }),
          keywords: "lossy simplified approximated warning highlight",
          run: () => onToggleLossyHighlight(),
        },
        {
          id: "lossy-isolate",
          title: t("lossy.isolate"),
          subtitle: t("lossy.banner", { elements: tn("element", lossyCount) }),
          keywords: "lossy simplified approximated isolate",
          run: () => onToggleLossyIsolate(),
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
    cmds.push({
      id: "measure",
      title: t("cmd.measure"),
      subtitle: t("cmd.measureSub"),
      shortcut: "M",
      keywords: "measure distance dimension",
      run: () => viewportRef.current?.sendShortcut("m"),
    });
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
        run: () => onUnhideAll(),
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
        run: () => onOpenProperties(),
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
    if (!readOnly && client && activeProject) {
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
}
