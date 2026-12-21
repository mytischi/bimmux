import { useEffect, useRef, type ReactNode } from "react";
import { Moon, Sun, X } from "lucide-react";
import { useI18n, type Lang } from "../i18n";
import type { MultiSelectKey } from "../types";
import { Row, Segmented, SwitchRow } from "./ui";

interface Props {
  theme: "dark" | "light";
  onThemeChange: (theme: "dark" | "light") => void;
  autoWatch: boolean;
  onAutoWatchChange: (on: boolean) => void;
  multiSelectKey: MultiSelectKey;
  onMultiSelectKeyChange: (key: MultiSelectKey) => void;
  hoverTooltip: boolean;
  onHoverTooltipChange: (on: boolean) => void;
  /** LAN reviewers cannot open files, so file settings do not apply to them. */
  readOnly: boolean;
  onClose: () => void;
}

const LANGUAGES: ReadonlyArray<{ id: Lang; label: string }> = [
  { id: "en", label: "English" },
  { id: "ru", label: "Русский" },
];

const MULTI_KEYS: ReadonlyArray<{ id: MultiSelectKey; label: string }> = [
  { id: "ctrl", label: "Ctrl" },
  { id: "shift", label: "Shift" },
];

export function SettingsModal({
  theme,
  onThemeChange,
  autoWatch,
  onAutoWatchChange,
  multiSelectKey,
  onMultiSelectKeyChange,
  hoverTooltip,
  onHoverTooltipChange,
  readOnly,
  onClose,
}: Props) {
  const { t, lang, setLang } = useI18n();
  const cardRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const opener = document.activeElement as HTMLElement | null;
    cardRef.current?.focus();
    return () => opener?.focus?.();
  }, []);

  const keyLabel = multiSelectKey === "shift" ? "Shift" : "Ctrl";

  return (
    <div className="settings-scrim" onPointerDown={onClose}>
      <div
        ref={cardRef}
        className="modal-card settings"
        role="dialog"
        aria-modal="true"
        aria-label={t("settings.title")}
        tabIndex={-1}
        onPointerDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape") onClose();
          if (e.key === "Tab") keepFocusInside(e, cardRef.current);
        }}
      >
        <div className="card-head">
          <h2>{t("settings.title")}</h2>
          <button
            type="button"
            className="icon-btn sm"
            aria-label={t("common.close")}
            title={t("common.close")}
            onClick={onClose}
          >
            <X size={14} />
          </button>
        </div>

        <Section title={t("settings.general")}>
          <Row label={t("settings.language")}>
            <Segmented
              label={t("settings.language")}
              value={lang}
              options={LANGUAGES}
              onChange={setLang}
            />
          </Row>
          <Row label={t("settings.theme")}>
            <Segmented
              label={t("settings.theme")}
              value={theme}
              options={[
                {
                  id: "dark" as const,
                  label: (
                    <span className="seg-icon-label">
                      <Moon size={13} />
                      <span>{t("settings.themeDark")}</span>
                    </span>
                  ),
                  title: t("theme.toDark"),
                },
                {
                  id: "light" as const,
                  label: (
                    <span className="seg-icon-label">
                      <Sun size={13} />
                      <span>{t("settings.themeLight")}</span>
                    </span>
                  ),
                  title: t("theme.toLight"),
                },
              ]}
              onChange={onThemeChange}
            />
          </Row>
          {!readOnly ? (
            <SwitchRow
              label={t("settings.watch")}
              hint={t("settings.watchHint")}
              checked={autoWatch}
              onChange={onAutoWatchChange}
            />
          ) : null}
          <Row
            label={t("settings.multiKey")}
            hint={t("settings.multiKeyHint", { key: keyLabel })}
          >
            <Segmented
              label={t("settings.multiKey")}
              value={multiSelectKey}
              options={MULTI_KEYS}
              onChange={onMultiSelectKeyChange}
            />
          </Row>
          <SwitchRow
            label={t("settings.hoverTooltip")}
            hint={t("settings.hoverTooltipHint")}
            checked={hoverTooltip}
            onChange={onHoverTooltipChange}
          />
        </Section>
      </div>
    </div>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="set-section" aria-label={title}>
      <h3>{title}</h3>
      {children}
    </section>
  );
}

function keepFocusInside(e: React.KeyboardEvent, card: HTMLElement | null) {
  const stops = card?.querySelectorAll<HTMLElement>("button:not(:disabled), input");
  if (!stops || stops.length === 0) return;
  const first = stops[0];
  const last = stops[stops.length - 1];
  const at = document.activeElement;
  if (e.shiftKey && (at === first || at === card)) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && at === last) {
    e.preventDefault();
    first.focus();
  }
}
