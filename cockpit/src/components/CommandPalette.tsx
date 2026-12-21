import { useDeferredValue, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { AlertTriangle, Box, MessageSquare, Search, Terminal } from "lucide-react";
import type { ClashView } from "../checks";
import { useI18n } from "../i18n";
import type { IssueTicket, SceneElement } from "../types";

export interface PaletteCommand {
  id: string;
  title: string;
  subtitle?: string;
  shortcut?: string;
  keywords?: string;
  run: () => void;
}

interface PaletteRow {
  id: string;
  group: "commands" | "elements" | "clashes" | "tickets";
  title: string;
  subtitle?: string;
  badge?: string;
  shortcut?: string;
  dotColor?: string;
  run: () => void;
}

interface Props {
  open: boolean;
  onClose: () => void;
  commands: PaletteCommand[];
  elements: SceneElement[] | null;
  clashes: ClashView[];
  tickets: IssueTicket[];
  onPickElement: (syncKey: string) => void;
  onPickClash: (clash: ClashView) => void;
  onPickTicket: (ticket: IssueTicket) => void;
}

function paramText(v: unknown): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "object") {
    const inner = (v as { value?: unknown }).value;
    return inner === undefined ? JSON.stringify(v) : String(inner);
  }
  return String(v);
}

function swatchCss(rgb?: [number, number, number]): string {
  if (!Array.isArray(rgb) || rgb.length < 3) return "var(--fg-3)";
  return `rgb(${Math.round(rgb[0])}, ${Math.round(rgb[1])}, ${Math.round(rgb[2])})`;
}

export function CommandPalette({
  open,
  onClose,
  commands,
  elements,
  clashes,
  tickets,
  onPickElement,
  onPickClash,
  onPickTicket,
}: Props) {
  const { t } = useI18n();
  const inputRef = useRef<HTMLInputElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState(0);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setCursor(0);
    const id = window.requestAnimationFrame(() => {
      window.focus();
      inputRef.current?.focus();
    });
    return () => window.cancelAnimationFrame(id);
  }, [open]);

  const deferred = useDeferredValue(query);

  const elementIndex = useMemo(() => {
    if (!open || !elements) return [];
    return elements
      .filter((el) => Boolean(el.sync_key))
      .map((el) => {
        const name = el.name || el.type_name || el.sync_key;
        const cls = el.ifc_class || (el.kind ? el.kind.replace(/_/g, " ") : "");
        const params = [el.parameters, el.type_parameters].flatMap((g) =>
          Object.entries(g || {}).map(([k, v]) => `${k} ${paramText(v)}`)
        );
        const hay = [
          name,
          el.sync_key,
          el.raw_sync_key,
          el.source_label,
          el.source_id,
          el.ifc_guid,
          el.unique_id,
          el.revit?.unique_id,
          el.ifc_class,
          el.type_name,
          el.family_name,
          el.kind,
          el.level,
          el.material,
          el.source_file,
          ...params,
        ]
          .filter(Boolean)
          .join("\n")
          .toLowerCase();
        return { el, name, cls, hay };
      });
  }, [open, elements]);

  const rows = useMemo((): PaletteRow[] => {
    if (!open) return [];
    const tokens = deferred.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const matches = (text: string) => {
      if (tokens.length === 0) return true;
      const lc = text.toLowerCase();
      return tokens.every((tok) => lc.includes(tok));
    };

    const out: PaletteRow[] = [];

    // 1. Commands
    for (const cmd of commands) {
      if (matches(`${cmd.title} ${cmd.subtitle || ""} ${cmd.shortcut || ""} ${cmd.keywords || ""}`)) {
        out.push({
          id: `cmd:${cmd.id}`,
          group: "commands",
          title: cmd.title,
          subtitle: cmd.subtitle,
          shortcut: cmd.shortcut,
          run: cmd.run,
        });
      }
    }

    // 2. Tickets
    let ticketCount = 0;
    const ticketLimit = tokens.length > 0 ? 8 : 4;
    for (const tk of tickets) {
      if (ticketCount >= ticketLimit) break;
      if (matches(`${tk.id} ${tk.title} ${tk.description} ${tk.status} ${tk.element_keys.join(" ")}`)) {
        ticketCount += 1;
        out.push({
          id: `tk:${tk.id}`,
          group: "tickets",
          title: tk.title,
          subtitle: [tk.id, tk.status].filter(Boolean).join(" / "),
          dotColor:
            tk.status === "resolved"
              ? "var(--ok)"
              : tk.priority === "critical"
              ? "var(--fail)"
              : tk.priority === "high"
              ? "var(--warn)"
              : "var(--fg-3)",
          run: () => onPickTicket(tk),
        });
      }
    }

    // 3. Clashes
    let clashCount = 0;
    const clashLimit = tokens.length > 0 ? 8 : 4;
    for (const c of clashes) {
      if (clashCount >= clashLimit) break;
      const pair = `${c.a}${c.b ? ` × ${c.b}` : ""}`;
      if (matches(`${c.id} ${c.a} ${c.b} ${c.message}`)) {
        clashCount += 1;
        out.push({
          id: `cl:${c.id}`,
          group: "clashes",
          title: pair,
          subtitle: c.message || c.id,
          dotColor: c.severity === "warn" ? "var(--warn)" : "var(--fail)",
          run: () => onPickClash(c),
        });
      }
    }

    // 4. Elements (only show top matches when searching, or top 6 when empty)
    const elLimit = tokens.length > 0 ? 16 : 6;
    let elCount = 0;
    const distinctSources = new Set<string>();
    for (const entry of elementIndex) {
      if (entry.el.source_id) distinctSources.add(entry.el.source_id);
    }
    const multiSource = distinctSources.size > 1;
    for (const entry of elementIndex) {
      if (elCount >= elLimit) break;
      if (tokens.length === 0 || tokens.every((tok) => entry.hay.includes(tok))) {
        elCount += 1;
        out.push({
          id: `el:${entry.el.sync_key}`,
          group: "elements",
          title: entry.name,
          subtitle: [entry.cls, entry.el.level].filter(Boolean).join(" / "),
          badge: multiSource ? entry.el.source_label || entry.el.source_file : entry.el.source_file,
          dotColor: swatchCss(entry.el.color_rgb),
          run: () => onPickElement(entry.el.sync_key),
        });
      }
    }

    return out;
  }, [open, deferred, commands, tickets, clashes, elementIndex, onPickElement, onPickClash, onPickTicket]);

  useEffect(() => {
    setCursor(0);
  }, [deferred, open]);

  useEffect(() => {
    listRef.current?.querySelector(".cmd-row.active")?.scrollIntoView({ block: "nearest" });
  }, [cursor]);

  if (!open) return null;

  const execute = (index: number) => {
    const row = rows[index];
    if (!row) return;
    onClose();
    row.run();
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
      return;
    }
    if (e.key === "ArrowDown" && rows.length > 0) {
      e.preventDefault();
      setCursor((c) => (c + 1) % rows.length);
    } else if (e.key === "ArrowUp" && rows.length > 0) {
      e.preventDefault();
      setCursor((c) => (c - 1 + rows.length) % rows.length);
    } else if (e.key === "Enter" && rows.length > 0) {
      e.preventDefault();
      execute(cursor);
    }
  };

  const groupIcon = (group: PaletteRow["group"]) => {
    if (group === "commands") return <Terminal size={13} aria-hidden="true" />;
    if (group === "clashes") return <AlertTriangle size={13} aria-hidden="true" />;
    if (group === "tickets") return <MessageSquare size={13} aria-hidden="true" />;
    return <Box size={13} aria-hidden="true" />;
  };

  let lastGroup: PaletteRow["group"] | null = null;

  return (
    <div className="cmd-backdrop" onPointerDown={onClose}>
      <div
        className="cmd-dialog"
        role="dialog"
        aria-modal="true"
        aria-label={t("cmd.label")}
        onPointerDown={(e) => e.stopPropagation()}
        onKeyDown={onKeyDown}
      >
        <div className="cmd-search-row">
          <Search size={15} aria-hidden="true" />
          <input
            ref={inputRef}
            className="cmd-search-input"
            type="text"
            spellCheck={false}
            autoComplete="off"
            placeholder={t("cmd.placeholder")}
            aria-label={t("cmd.label")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <kbd className="cmd-kbd">ESC</kbd>
        </div>

        <div className="cmd-results" ref={listRef} role="listbox" aria-label={t("cmd.label")}>
          {rows.length === 0 ? (
            <div className="cmd-empty" role="status">
              {t("cmd.empty", { query: deferred.trim() })}
            </div>
          ) : (
            rows.map((row, idx) => {
              const showGroup = row.group !== lastGroup;
              lastGroup = row.group;
              return (
                <div key={row.id}>
                  {showGroup ? (
                    <div className="cmd-group-hdr">{t(`cmd.group.${row.group}` as const)}</div>
                  ) : null}
                  <div
                    role="option"
                    aria-selected={cursor === idx}
                    className={`cmd-row ${cursor === idx ? "active" : ""}`}
                    onPointerMove={() => setCursor(idx)}
                    onClick={() => execute(idx)}
                  >
                    <span className="cmd-row-lead">
                      {row.dotColor ? (
                        <span className="swatch" style={{ background: row.dotColor }} />
                      ) : (
                        groupIcon(row.group)
                      )}
                    </span>
                    <span className="cmd-row-text">
                      <span className="cmd-row-title ellipsis">{row.title}</span>
                      {row.subtitle ? (
                        <span className="cmd-row-sub ellipsis">{row.subtitle}</span>
                      ) : null}
                    </span>
                    {row.badge ? <span className="prop-badge">{row.badge}</span> : null}
                    {row.shortcut ? <kbd className="cmd-kbd">{row.shortcut}</kbd> : null}
                  </div>
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}
