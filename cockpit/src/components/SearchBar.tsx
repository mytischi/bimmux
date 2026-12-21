import {
  forwardRef,
  useCallback,
  useDeferredValue,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import { Focus, Search, X } from "lucide-react";
import { useI18n } from "../i18n";
import type { SceneElement } from "../types";
import { useDismiss } from "./ui";

export interface SearchBarHandle {
  focus: () => void;
}

interface Props {
  /** Elements of the model on screen, or null while there is nothing to search yet. */
  elements: SceneElement[] | null;
  onPick: (syncKey: string) => void;
  onIsolate: (query: string, syncKeys: string[]) => void;
  onOpenPalette?: () => void;
}

interface Entry {
  key: string;
  name: string;
  /** Type and kind, as shown on the second line. */
  kind: string;
  level: string;
  sourceLabel: string;
  nameLc: string;
  ids: string;
  typeLc: string;
  /** Everything searchable, lowercased. */
  hay: string;
  el: SceneElement;
}

const MAX_ROWS = 8;

function toEntry(el: SceneElement): Entry {
  const name = el.name || el.type_name || el.sync_key;
  const params = [el.parameters, el.type_parameters].flatMap((group) =>
    Object.entries(group || {}).map(([k, v]) => `${k} ${paramText(v)}`)
  );
  const ids = [el.sync_key, el.raw_sync_key, el.revit?.unique_id, el.unique_id, el.ifc_guid]
    .filter(Boolean)
    .join("\n")
    .toLowerCase();
  const typeLc = [el.type_name, el.family_name, el.ifc_class, el.kind]
    .filter(Boolean)
    .join("\n")
    .toLowerCase();
  const displayKind =
    el.ifc_class && el.kind === "direct_shape" ? el.ifc_class : (el.kind || "").replace(/_/g, " ");
  const sourceLabel = el.source_label || el.source_file || "";
  return {
    key: el.sync_key,
    name,
    kind: [el.type_name !== name ? el.type_name : "", displayKind].filter(Boolean).join(", "),
    level: el.level || "",
    sourceLabel,
    nameLc: name.toLowerCase(),
    ids,
    typeLc,
    hay: [
      name,
      ids,
      typeLc,
      sourceLabel,
      el.source_id,
      el.kind?.replace(/_/g, " "),
      el.ifc_class,
      el.category,
      el.level,
      el.system_type,
      el.material,
      ...params,
    ]
      .filter(Boolean)
      .join("\n")
      .toLowerCase(),
    el,
  };
}

function paramText(v: unknown): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "object") {
    const inner = (v as { value?: unknown }).value;
    return inner === undefined ? JSON.stringify(v) : String(inner);
  }
  return String(v);
}

/** Lower is better: exact id, then name, then type, then anything else. */
function rank(e: Entry, query: string, first: string): number {
  if (e.key.toLowerCase() === query || e.ids.split("\n").includes(query)) return 0;
  if (e.nameLc.startsWith(query)) return 1;
  if (e.nameLc.includes(query)) return 2;
  if (e.nameLc.includes(first)) return 3;
  if (e.typeLc.includes(first)) return 4;
  return 5;
}

function search(index: Entry[], raw: string): Entry[] {
  const query = raw.trim().toLowerCase();
  const tokens = query.split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return [];
  const buckets: Entry[][] = [[], [], [], [], [], []];
  for (const e of index) {
    if (tokens.every((tok) => e.hay.includes(tok))) buckets[rank(e, query, tokens[0])].push(e);
  }
  return buckets.flat();
}

/** When nothing visible on the row explains the hit, say which field matched. */
function matchedField(e: Entry, query: string): string {
  const tokens = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const visible = `${e.name}\n${e.kind}\n${e.level}`.toLowerCase();
  const hidden = tokens.find((tok) => !visible.includes(tok));
  if (!hidden) return "";
  for (const group of [e.el.parameters, e.el.type_parameters]) {
    for (const [k, v] of Object.entries(group || {})) {
      if (`${k} ${paramText(v)}`.toLowerCase().includes(hidden)) return `${k}: ${paramText(v)}`;
    }
  }
  const { el } = e;
  return (
    [el.revit?.unique_id, el.unique_id, el.ifc_guid, el.ifc_class, el.sync_key, el.family_name, el.category, el.system_type, el.material].find(
      (v) => v && v.toLowerCase().includes(hidden)
    ) || ""
  );
}

/** Compact header search over every element of the active model. Runs entirely in memory. */
export const SearchBar = forwardRef<SearchBarHandle, Props>(function SearchBar(
  { elements, onPick, onIsolate, onOpenPalette },
  ref
) {
  const { t, tn } = useI18n();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const [query, setQuery] = useState("");
  const [open, setOpen] = useState(false);
  const [cursor, setCursor] = useState(0);

  useImperativeHandle(ref, () => ({
    focus() {
      window.focus();
      inputRef.current?.focus();
      inputRef.current?.select();
    },
  }));

  const close = useCallback(() => setOpen(false), []);
  useDismiss(open, rootRef, close);

  const hasMultipleSources = useMemo(() => {
    if (!elements) return false;
    const seen = new Set<string>();
    for (const el of elements) {
      if (el.source_id) {
        seen.add(el.source_id);
        if (seen.size > 1) return true;
      }
    }
    return false;
  }, [elements]);

  const hasQuery = query.trim() !== "";
  const deferred = useDeferredValue(query);
  // The index is only built once someone actually searches this model
  const index = useMemo(
    () => (hasQuery && elements ? elements.filter((el) => el.sync_key).map(toEntry) : []),
    [elements, hasQuery]
  );
  const hits = useMemo(() => search(index, deferred), [index, deferred]);
  const rows = hits.slice(0, MAX_ROWS);
  // The isolate action is the last stop of the arrow keys
  const stops = rows.length > 0 ? rows.length + 1 : 0;

  useEffect(() => setCursor(0), [deferred, elements]);
  useEffect(() => {
    listRef.current?.querySelector(".active")?.scrollIntoView({ block: "nearest" });
  }, [cursor]);

  const pick = (i: number) => {
    setCursor(i);
    setOpen(false);
    if (i < rows.length) onPick(rows[i].key);
    else
      onIsolate(
        deferred.trim(),
        hits.map((h) => h.key)
      );
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.stopPropagation();
      if (open && hasQuery) setOpen(false);
      else {
        setQuery("");
        inputRef.current?.blur();
      }
    } else if (stops > 0 && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      e.preventDefault();
      setOpen(true);
      setCursor((c) => (c + (e.key === "ArrowDown" ? 1 : stops - 1)) % stops);
    } else if (e.key === "Enter" && stops > 0 && query === deferred) {
      e.preventDefault();
      pick(cursor);
    }
  };

  const showList = open && hasQuery;
  const optionId = (i: number) => `search-hit-${i}`;

  return (
    <div className={`search ${showList ? "open" : ""}`} ref={rootRef}>
      <Search size={14} aria-hidden="true" />
      <input
        ref={inputRef}
        className="search-input"
        type="text"
        role="combobox"
        spellCheck={false}
        autoComplete="off"
        aria-label={t("search.label")}
        aria-expanded={showList}
        aria-controls="search-list"
        aria-autocomplete="list"
        aria-activedescendant={showList && stops > 0 ? optionId(cursor) : undefined}
        placeholder={t("search.placeholder")}
        value={query}
        onChange={(e) => {
          setQuery(e.target.value);
          setOpen(true);
        }}
        onFocus={() => setOpen(true)}
        onKeyDown={onKeyDown}
      />
      {hasQuery ? (
        <button
          type="button"
          className="search-clear"
          aria-label={t("search.clear")}
          title={t("search.clear")}
          onClick={() => {
            setQuery("");
            inputRef.current?.focus();
          }}
        >
          <X size={12} />
        </button>
      ) : onOpenPalette ? (
        <button
          type="button"
          className="search-kbd"
          title={t("search.paletteHint")}
          aria-label={t("search.paletteHint")}
          onClick={onOpenPalette}
        >
          {/Mac/i.test(navigator.platform) ? "⌘K" : "Ctrl+K"}
        </button>
      ) : null}

      {showList ? (
        <div className="popover search-pop" ref={listRef}>
          {rows.length > 0 ? (
            <div id="search-list" role="listbox" aria-label={t("search.results")}>
              {rows.map((h, i) => {
                const extra = matchedField(h, deferred);
                return (
                  <div
                    key={h.key}
                    id={optionId(i)}
                    role="option"
                    aria-selected={cursor === i}
                    className={`hit ${cursor === i ? "active" : ""}`}
                    title={h.key}
                    onPointerMove={() => setCursor(i)}
                    onClick={() => pick(i)}
                  >
                    <div className="hit-top">
                      <span className="hit-name">
                        <Marked text={h.name} query={deferred} />
                      </span>
                      {hasMultipleSources && h.sourceLabel ? (
                        <span className="prop-badge source-badge">{h.sourceLabel}</span>
                      ) : null}
                      {h.level ? <span className="hit-level">{h.level}</span> : null}
                    </div>
                    <div className="hit-meta">
                      {h.kind ? <span>{h.kind}</span> : null}
                      {extra ? (
                        <span className="hit-field">
                          <Marked text={extra} query={deferred} />
                        </span>
                      ) : null}
                    </div>
                  </div>
                );
              })}
              <div
                id={optionId(rows.length)}
                role="option"
                aria-selected={cursor === rows.length}
                className={`hit-all ${cursor === rows.length ? "active" : ""}`}
                onPointerMove={() => setCursor(rows.length)}
                onClick={() => pick(rows.length)}
              >
                <Focus size={14} aria-hidden="true" />
                <span>{t("search.isolate", { matches: tn("match", hits.length) })}</span>
              </div>
            </div>
          ) : (
            <p className="search-empty" role="status">
              {elements ? t("search.none", { query: deferred.trim() }) : t("search.loading")}
            </p>
          )}
        </div>
      ) : null}
    </div>
  );
});

/** Text with the first matching word of the query emphasised. */
function Marked({ text, query }: { text: string; query: string }) {
  const lc = text.toLowerCase();
  const whole = query.trim().toLowerCase();
  const hit = [whole, ...whole.split(/\s+/)].find((tok) => tok && lc.includes(tok));
  if (!hit) return <>{text}</>;
  const at = lc.indexOf(hit);
  return (
    <>
      {text.slice(0, at)}
      <mark>{text.slice(at, at + hit.length)}</mark>
      {text.slice(at + hit.length)}
    </>
  );
}
