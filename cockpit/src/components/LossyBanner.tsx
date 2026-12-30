import { useCallback, useRef, useState } from "react";
import { AlertTriangle, ChevronDown, ChevronUp, Focus, Sparkles } from "lucide-react";
import { useI18n } from "../i18n";
import type { AnalyzedLossyScene } from "../sceneHelpers";
import type { LossyReasonGroup } from "../types";
import { useDismiss } from "./ui";

interface Props {
  summary: AnalyzedLossyScene;
  activeHighlightId: string | null;
  onToggleHighlight: () => void;
  onToggleIsolate: () => void;
  onHighlightReason: (reason: LossyReasonGroup) => void;
}

export function LossyBanner({
  summary,
  activeHighlightId,
  onToggleHighlight,
  onToggleIsolate,
  onHighlightReason,
}: Props) {
  const { t, tn } = useI18n();
  const [expanded, setExpanded] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const close = useCallback(() => setExpanded(false), []);
  useDismiss(expanded, wrapRef, close);

  if (summary.count <= 0) return null;

  const isHighlighted = activeHighlightId === "lossy:highlight";
  const isIsolated = activeHighlightId === "lossy:isolate";
  const canTarget3d = summary.elementKeys.length > 0;
  const reasonTooltip = summary.reasons
    .map((r) => `${r.label} (${r.count})${r.detail ? `: ${r.detail}` : ""}`)
    .join("\n");

  return (
    <div className="lossy-banner-wrap" ref={wrapRef}>
      <div
        className="lossy-banner"
        role="status"
        aria-live="polite"
        data-lossy-count={summary.count}
        title={reasonTooltip || undefined}
      >
        <div className="lossy-banner-left">
          <AlertTriangle size={14} className="lossy-banner-icon" aria-hidden="true" />
          <span className="lossy-banner-text">
            {t("lossy.banner", { elements: tn("element", summary.count) })}
          </span>
          {summary.reasons.length > 0 ? (
            <button
              type="button"
              className={`lossy-banner-details ${expanded ? "active" : ""}`}
              aria-expanded={expanded}
              onClick={() => setExpanded((v) => !v)}
            >
              <span>
                {summary.reasons.length === 1
                  ? summary.reasons[0].label
                  : t("lossy.reasonsCount", { n: summary.reasons.length })}
              </span>
              {expanded ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
            </button>
          ) : null}
        </div>

        <div className="lossy-banner-actions">
          <button
            type="button"
            className={`lossy-btn ${isHighlighted ? "active" : ""}`}
            aria-pressed={isHighlighted}
            disabled={!canTarget3d}
            title={t("lossy.highlightHint")}
            onClick={onToggleHighlight}
          >
            <Sparkles size={13} />
            <span>{t("lossy.highlight")}</span>
          </button>
          <button
            type="button"
            className={`lossy-btn ${isIsolated ? "active" : ""}`}
            aria-pressed={isIsolated}
            disabled={!canTarget3d}
            title={t("lossy.isolateHint")}
            onClick={onToggleIsolate}
          >
            <Focus size={13} />
            <span>{t("lossy.isolate")}</span>
          </button>
        </div>
      </div>

      {expanded && summary.reasons.length > 0 ? (
        <div className="lossy-popover" role="region" aria-label={t("lossy.breakdownTitle")}>
          <div className="lossy-popover-head">
            <span>{t("lossy.breakdownTitle")}</span>
            <span className="muted">{t("lossy.beforeRevitHint")}</span>
          </div>
          <div className="lossy-reason-list">
            {summary.reasons.map((r) => {
              const reasonId = `lossy:reason:${r.code}:${r.label}`;
              const active = activeHighlightId === reasonId;
              const clickable = r.element_keys.length > 0;
              return (
                <button
                  key={reasonId}
                  type="button"
                  className={`lossy-reason-row ${active ? "active" : ""}`}
                  disabled={!clickable}
                  title={clickable ? t("lossy.clickReasonHint") : r.detail || r.label}
                  onClick={() => {
                    if (clickable) onHighlightReason(r);
                  }}
                >
                  <div className="lossy-reason-main">
                    <span className="lossy-reason-label">{r.label}</span>
                    {r.code && r.code !== "LOSSY_ELEMENT" ? (
                      <span className="prop-badge mono">{r.code}</span>
                    ) : null}
                  </div>
                  {r.detail && r.detail !== r.label ? (
                    <div className="lossy-reason-detail ellipsis">{r.detail}</div>
                  ) : null}
                  <span className="lossy-reason-count num">{r.count}</span>
                </button>
              );
            })}
          </div>
        </div>
      ) : null}
    </div>
  );
}
