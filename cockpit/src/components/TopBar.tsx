import { useState, type RefObject } from "react";
import {
  Check,
  Copy,
  FileBox,
  FilePlus2,
  FolderOpen,
  Layers,
  Lock,
  Minus,
  PanelLeft,
  PanelRight,
  Plus,
  Radio,
  Settings,
  Square,
  X,
} from "lucide-react";
import { useI18n } from "../i18n";
import type { BootstrapInfo, LanShareInfo, ProjectTabSummary } from "../types";
import { SearchBar, type SearchBarHandle } from "./SearchBar";
import { TabStrip } from "./TabStrip";
import type { AppMenu, SceneIndexState } from "../app/cockpitUtils";

interface Props {
  boot: BootstrapInfo;
  projects: ProjectTabSummary[];
  activeId: string | null;
  activeProject: ProjectTabSummary | null;
  sourcesCount: number;
  treeOpen: boolean;
  modelsOpen: boolean;
  panelOpen: boolean;
  settingsOpen: boolean;
  menu: AppMenu | null;
  menuRef: RefObject<HTMLDivElement | null>;
  searchRef: RefObject<SearchBarHandle | null>;
  sceneIndex: SceneIndexState | null;
  lanInfo: LanShareInfo;
  lanBusy: boolean;
  onToggleTree: () => void;
  onSelectProject: (id: string) => void;
  onCloseProject: (id: string) => void;
  onReorderProjects: (ids: string[]) => void;
  onToggleMenu: (menu: AppMenu) => void;
  onCloseMenu: () => void;
  onOpenDialog: (mode: "file" | "folder" | "add") => void;
  onToggleModels: () => void;
  onSearchPick: (syncKey: string) => void;
  onSearchIsolate: (query: string, keys: string[]) => void;
  onOpenPalette: () => void;
  onToggleLanShare: () => void;
  onOpenSettings: () => void;
  onTogglePanel: () => void;
  onWindowAction: (kind: "min" | "max" | "close") => void;
}

export function TopBar({
  boot,
  projects,
  activeId,
  activeProject,
  sourcesCount,
  treeOpen,
  modelsOpen,
  panelOpen,
  settingsOpen,
  menu,
  menuRef,
  searchRef,
  sceneIndex,
  lanInfo,
  lanBusy,
  onToggleTree,
  onSelectProject,
  onCloseProject,
  onReorderProjects,
  onToggleMenu,
  onCloseMenu,
  onOpenDialog,
  onToggleModels,
  onSearchPick,
  onSearchIsolate,
  onOpenPalette,
  onToggleLanShare,
  onOpenSettings,
  onTogglePanel,
  onWindowAction,
}: Props) {
  const { t } = useI18n();
  const [lanCopied, setLanCopied] = useState(false);

  return (
    <header className="topbar" data-tauri-drag-region>
      {activeProject ? (
        <button
          type="button"
          className={`icon-btn ${treeOpen ? "active" : ""}`}
          aria-pressed={treeOpen}
          onClick={onToggleTree}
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
        onSelect={onSelectProject}
        onClose={onCloseProject}
        onReorder={onReorderProjects}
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
            onClick={() => onToggleMenu("open")}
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
                      onCloseMenu();
                      onOpenDialog("add");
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
                  onCloseMenu();
                  onOpenDialog("file");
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
                  onCloseMenu();
                  onOpenDialog("folder");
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
          onClick={onToggleModels}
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
          onPick={onSearchPick}
          onIsolate={onSearchIsolate}
          onOpenPalette={onOpenPalette}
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
              onClick={() => onToggleMenu("lan")}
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
                  onClick={onToggleLanShare}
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
          onClick={onOpenSettings}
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
            onClick={onTogglePanel}
            title={panelOpen ? t("inspector.hide") : t("inspector.show")}
            aria-label={panelOpen ? t("inspector.hide") : t("inspector.show")}
          >
            <PanelRight size={15} />
          </button>
        ) : null}

        {boot.isTauri ? (
          <div className="win-controls">
            <button type="button" aria-label={t("win.min")} onClick={() => onWindowAction("min")}>
              <Minus size={14} />
            </button>
            <button type="button" aria-label={t("win.max")} onClick={() => onWindowAction("max")}>
              <Square size={11} />
            </button>
            <button
              type="button"
              className="close"
              aria-label={t("common.close")}
              onClick={() => onWindowAction("close")}
            >
              <X size={15} />
            </button>
          </div>
        ) : null}
      </div>
    </header>
  );
}
