import { X } from "lucide-react";
import { useI18n } from "../i18n";
import type { ProjectTabSummary } from "../types";
import { MODEL_FORMATS, type DragZone, type OpenModalMode } from "../app/cockpitUtils";
import { AsciiMascot } from "./AsciiMascot";

interface DropOverlaysProps {
  dragZone: DragZone | null;
  activeProject: ProjectTabSummary | null;
  dropError: string | null;
  onDismissDropError: () => void;
}

export function DropOverlays({
  dragZone,
  activeProject,
  dropError,
  onDismissDropError,
}: DropOverlaysProps) {
  const { t } = useI18n();

  return (
    <>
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
            onClick={onDismissDropError}
          >
            <X size={13} />
          </button>
        </div>
      ) : null}
    </>
  );
}

interface WelcomeOverlayProps {
  readOnly: boolean;
  isTauri: boolean;
  onOpenDialog: (mode: "file" | "folder") => void;
}

export function WelcomeOverlay({ readOnly, isTauri, onOpenDialog }: WelcomeOverlayProps) {
  const { t } = useI18n();

  return (
    <div className="welcome">
      <div className="welcome-card">
        <AsciiMascot mood={readOnly ? "lan" : "idle"} />
        <h1>{readOnly ? t("welcome.waitTitle") : t("welcome.title")}</h1>
        <p>{readOnly ? t("welcome.waitBody") : t("welcome.body")}</p>
        {!readOnly ? (
          <>
            <div className="btn-row">
              <button
                type="button"
                className="btn solid lg"
                onClick={() => onOpenDialog("file")}
              >
                {t("welcome.file")}
              </button>
              <button type="button" className="btn lg" onClick={() => onOpenDialog("folder")}>
                {t("welcome.folder")}
              </button>
            </div>
            <p className="welcome-formats">
              {t(isTauri ? "welcome.drop" : "welcome.reads", { formats: MODEL_FORMATS })}
            </p>
          </>
        ) : null}
      </div>
    </div>
  );
}

interface ManualPathModalProps {
  mode: OpenModalMode;
  manualPath: string;
  manualErr: string;
  onChangePath: (value: string) => void;
  onSubmit: () => void;
  onClose: () => void;
}

export function ManualPathModal({
  mode,
  manualPath,
  manualErr,
  onChangePath,
  onSubmit,
  onClose,
}: ManualPathModalProps) {
  const { t } = useI18n();

  return (
    <div className="modal-backdrop" onPointerDown={onClose}>
      <div
        className="modal-card"
        role="dialog"
        aria-modal="true"
        aria-label={mode === "add-sources" ? t("mod.addModels") : t("open.title")}
        onPointerDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape") onClose();
          if (e.key === "Enter" && e.target instanceof HTMLInputElement) onSubmit();
        }}
      >
        <div className="card-head">
          <h2>{mode === "add-sources" ? t("mod.addModels") : t("open.title")}</h2>
          <button
            type="button"
            className="icon-btn sm"
            aria-label={t("common.close")}
            onClick={onClose}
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
          onChange={(e) => onChangePath(e.target.value)}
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
            onClick={onSubmit}
          >
            {t("open.submit")}
          </button>
        </div>
      </div>
    </div>
  );
}
