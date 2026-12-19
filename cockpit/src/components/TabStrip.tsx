import {
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { X } from "lucide-react";
import { useI18n } from "../i18n";
import type { ProjectTabSummary } from "../types";
import { cleanPath } from "./ui";

interface Props {
  projects: ProjectTabSummary[];
  activeId: string | null;
  readOnly: boolean;
  onSelect: (id: string) => void;
  onClose: (id: string) => void;
  onReorder: (ids: string[]) => void;
}

interface DragView {
  id: string;
  dx: number;
  /** Offset of the drop line inside the strip, or null when dropping here changes nothing. */
  lineX: number | null;
}

const DRAG_THRESHOLD = 5;

/**
 * Project tabs with drag-to-reorder.
 * Uses pointer events, not HTML5 drag and drop: the desktop window accepts native file drops,
 * and on Windows WebView2 then swallows every HTML5 dragover and drop event.
 */
export function TabStrip({ projects, activeId, readOnly, onSelect, onClose, onReorder }: Props) {
  const { t } = useI18n();
  const stripRef = useRef<HTMLDivElement | null>(null);
  const draggedRef = useRef(false);
  const [drag, setDrag] = useState<DragView | null>(null);
  const canReorder = !readOnly && projects.length > 1;

  // A newly opened or selected tab may sit outside a crowded strip
  useEffect(() => {
    stripRef.current
      ?.querySelector(".proj-tab.active")
      ?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activeId, projects.length]);

  const move = (from: number, slot: number) => {
    const ids = projects.map((p) => p.id);
    const [id] = ids.splice(from, 1);
    ids.splice(slot > from ? slot - 1 : slot, 0, id);
    onReorder(ids);
  };

  const startDrag = (e: ReactPointerEvent<HTMLDivElement>, from: number) => {
    draggedRef.current = false;
    const strip = stripRef.current;
    if (!canReorder || !strip || e.button !== 0) return;
    if ((e.target as HTMLElement).closest(".tab-close")) return;

    const el = e.currentTarget;
    const startX = e.clientX;
    const tabs = [...strip.querySelectorAll<HTMLElement>(".proj-tab")];
    let slot = from;
    el.setPointerCapture(e.pointerId);

    const onMove = (me: PointerEvent) => {
      const delta = me.clientX - startX;
      if (!draggedRef.current && Math.abs(delta) < DRAG_THRESHOLD) return;
      draggedRef.current = true;

      // offsetLeft ignores the transform on the dragged tab, so slots stay put while it moves
      const x = me.clientX - strip.getBoundingClientRect().left + strip.scrollLeft;
      slot = tabs.filter((tab) => tab.offsetLeft + tab.offsetWidth / 2 < x).length;
      const moves = slot !== from && slot !== from + 1;
      const last = tabs[tabs.length - 1];
      const lineX = !moves
        ? null
        : slot < tabs.length
        ? tabs[slot].offsetLeft - 2
        : last.offsetLeft + last.offsetWidth;
      const min = tabs[0].offsetLeft - el.offsetLeft;
      const max = last.offsetLeft + last.offsetWidth - el.offsetWidth - el.offsetLeft;
      setDrag({ id: projects[from].id, dx: Math.max(min, Math.min(max, delta)), lineX });
    };
    const finish = (commit: boolean) => {
      el.removeEventListener("pointermove", onMove);
      el.removeEventListener("pointerup", onUp);
      el.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("keydown", onKey, true);
      setDrag(null);
      if (commit && draggedRef.current && slot !== from && slot !== from + 1) move(from, slot);
    };
    const onUp = () => finish(true);
    const onCancel = () => finish(false);
    const onKey = (ke: KeyboardEvent) => {
      if (ke.key !== "Escape") return;
      ke.stopPropagation();
      finish(false);
    };
    el.addEventListener("pointermove", onMove);
    el.addEventListener("pointerup", onUp);
    el.addEventListener("pointercancel", onCancel);
    window.addEventListener("keydown", onKey, true);
  };

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>, index: number) => {
    if (e.target !== e.currentTarget) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      onSelect(projects[index].id);
    } else if (canReorder && e.ctrlKey && e.shiftKey && e.key === "ArrowLeft" && index > 0) {
      e.preventDefault();
      move(index, index - 1);
    } else if (
      canReorder &&
      e.ctrlKey &&
      e.shiftKey &&
      e.key === "ArrowRight" &&
      index < projects.length - 1
    ) {
      e.preventDefault();
      move(index, index + 2);
    }
  };

  return (
    <div
      className={`tab-strip ${drag ? "dragging" : ""}`}
      role="tablist"
      aria-label={t("tabs.label")}
      ref={stripRef}
    >
      {projects.map((p, i) => {
        const isActive = p.id === activeId;
        const dragged = drag?.id === p.id;
        return (
          <div
            key={p.id}
            role="tab"
            tabIndex={0}
            aria-selected={isActive}
            data-project-id={p.id}
            className={`proj-tab ${isActive ? "active" : ""} ${dragged ? "dragged" : ""}`}
            style={dragged ? { transform: `translateX(${drag.dx}px)` } : undefined}
            onPointerDown={(e) => startDrag(e, i)}
            onClick={() => {
              if (draggedRef.current) draggedRef.current = false;
              else onSelect(p.id);
            }}
            onKeyDown={(e) => onKeyDown(e, i)}
            title={drag ? undefined : cleanPath(p.source_path)}
          >
            {p.loading || p.last_error ? (
              <span className={`tab-state ${p.loading ? "pulse" : "fail"}`} />
            ) : null}
            <span className="proj-tab-name">{p.name}</span>
            {!readOnly ? (
              <button
                type="button"
                className="tab-close"
                title={t("tabs.close")}
                aria-label={t("tabs.closeNamed", { name: p.name })}
                onClick={(e) => {
                  e.stopPropagation();
                  onClose(p.id);
                }}
              >
                <X size={12} />
              </button>
            ) : null}
          </div>
        );
      })}
      {drag && drag.lineX !== null ? (
        <span className="tab-drop-line" style={{ left: `${drag.lineX}px` }} />
      ) : null}
    </div>
  );
}
