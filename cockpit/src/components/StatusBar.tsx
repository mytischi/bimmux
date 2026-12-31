import { useState, type RefObject } from "react";
import { Check, Copy } from "lucide-react";
import { activityText, useI18n } from "../i18n";
import type { ActivityEntry } from "../types";
import { formatActivityTime, formatEngineLabel, type AppMenu } from "../app/cockpitUtils";
import { AsciiMascot, type MascotMood } from "./AsciiMascot";
import { cleanPath } from "./ui";

interface Props {
  activities: ActivityEntry[];
  engine: string;
  mascotState: { mood: MascotMood; label: string };
  version: string;
  menu: AppMenu | null;
  menuRef: RefObject<HTMLDivElement | null>;
  onToggleMenu: (menu: AppMenu) => void;
}

export function StatusBar({
  activities,
  engine,
  mascotState,
  version,
  menu,
  menuRef,
  onToggleMenu,
}: Props) {
  const { t } = useI18n();
  const [activityCopied, setActivityCopied] = useState(false);
  const latestActivity = activities[activities.length - 1] || null;

  return (
    <footer className="statusbar">
      <div className="anchor sb-anchor" ref={menu === "activity" ? menuRef : undefined}>
        <button
          type="button"
          className={`sb-msg sb-btn level-${latestActivity?.level || "info"} ${
            menu === "activity" ? "active" : ""
          }`}
          aria-expanded={menu === "activity"}
          aria-haspopup="dialog"
          title={t("activity.openHint")}
          onClick={() => onToggleMenu("activity")}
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
        {engine ? <span className="hud-engine-pill">{formatEngineLabel(engine)}</span> : null}
        <AsciiMascot mood={mascotState.mood} title={mascotState.label} />
        <span className="num">cockpit v{version}</span>
      </div>
    </footer>
  );
}
