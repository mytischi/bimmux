import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { Check, ChevronDown } from "lucide-react";

/** Windows paths as people write them, without the `\\?\` verbatim prefix the OS adds. */
export function cleanPath(text: string): string {
  return text.replace(/\\\\\?\\UNC\\/g, "\\\\").replace(/\\\\\?\\/g, "");
}

/**
 * Close a popover on outside press, Escape, or when focus moves into the 3D iframe
 * (presses inside the iframe never reach this document, only a window blur does).
 */
export function useDismiss(
  open: boolean,
  ref: RefObject<HTMLElement | null>,
  onClose: () => void
) {
  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (!ref.current?.contains(e.target as Node)) onClose();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    const onBlur = () => {
      if (document.activeElement?.tagName === "IFRAME") onClose();
    };
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    window.addEventListener("blur", onBlur);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("blur", onBlur);
    };
  }, [open, ref, onClose]);
}

/** Single-choice segmented control used for every filter, mode and status switch. */
export function Segmented<T extends string>({
  value,
  options,
  onChange,
  label,
  disabled,
}: {
  value: T | string;
  options: ReadonlyArray<{
    id: T;
    label: ReactNode;
    count?: number;
    title?: string;
    ariaLabel?: string;
  }>;
  onChange: (id: T) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <div className="seg" role="group" aria-label={label}>
      {options.map((o) => (
        <button
          key={o.id}
          type="button"
          disabled={disabled}
          aria-pressed={value === o.id}
          aria-label={o.ariaLabel}
          title={o.title}
          className={`seg-item ${value === o.id ? "active" : ""}`}
          onClick={() => onChange(o.id)}
        >
          <span>{o.label}</span>
          {o.count !== undefined ? <span className="seg-num num">{o.count}</span> : null}
        </button>
      ))}
    </div>
  );
}

const MENU_MAX_H = 260;
const MENU_GAP = 6;
const TYPEAHEAD_MS = 600;

interface MenuPlacement {
  up: boolean;
  right: boolean;
  maxHeight: number;
  maxWidth: number;
}

/**
 * Single-choice list that replaces the native `<select>`, whose popup WebView2 draws in the
 * OS style. Focus stays on the trigger, the highlighted option is `aria-activedescendant`.
 */
export function Dropdown<T extends string>({
  value,
  options,
  onChange,
  label,
  disabled,
  placeholder,
  variant = "toolbar",
  className = "",
}: {
  value: T;
  options: ReadonlyArray<{
    id: T;
    label: string;
    hint?: string;
    section?: string;
    disabled?: boolean;
    title?: string;
  }>;
  onChange: (id: T) => void;
  label: string;
  disabled?: boolean;
  /** Shown when `value` is not one of the options. */
  placeholder?: string;
  variant?: "toolbar" | "field";
  className?: string;
}) {
  const id = useId();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const typed = useRef({ text: "", at: 0 });
  const [open, setOpen] = useState(false);
  const [cursor, setCursor] = useState(0);
  const [place, setPlace] = useState<MenuPlacement | null>(null);

  const close = useCallback(() => setOpen(false), []);
  useDismiss(open, rootRef, close);

  const selected = options.findIndex((o) => o.id === value);
  const last = options.length - 1;

  const show = () => {
    setCursor(Math.max(0, selected));
    setPlace(null);
    setOpen(true);
  };
  const pick = (index: number) => {
    const option = options[index];
    if (!option || option.disabled) return;
    close();
    if (option.id !== value) onChange(option.id);
  };

  // The scrolling panel clips its content, so fit the menu inside that panel, not the window
  useLayoutEffect(() => {
    const root = rootRef.current;
    const menu = menuRef.current;
    if (!open || !root || !menu) return;
    const at = root.getBoundingClientRect();
    const box = root.closest(".panel-scroll")?.getBoundingClientRect();
    const top = Math.max(0, box?.top ?? 0);
    const bottom = Math.min(window.innerHeight, box?.bottom ?? window.innerHeight);
    const right = Math.min(window.innerWidth, box?.right ?? window.innerWidth) - 12;
    const below = bottom - at.bottom - MENU_GAP - 4;
    const above = at.top - top - MENU_GAP - 4;
    const wanted = Math.min(menu.scrollHeight, MENU_MAX_H);
    const up = below < wanted && above > below;
    setPlace({
      up,
      right: at.left + menu.offsetWidth > right,
      maxHeight: Math.min(MENU_MAX_H, Math.max(96, up ? above : below)),
      maxWidth: Math.max(160, (box?.width ?? window.innerWidth) - 32),
    });
  }, [open]);

  // Keep the highlighted option in view without scrolling the panel behind the menu
  useLayoutEffect(() => {
    const menu = menuRef.current;
    const row = menu?.querySelector(`[data-opt-idx="${cursor}"]`) as HTMLElement | null;
    if (!open || !menu || !row) return;
    if (row.offsetTop < menu.scrollTop + 4) menu.scrollTop = row.offsetTop - 4;
    const overflow = row.offsetTop + row.offsetHeight + 4 - menu.clientHeight;
    if (overflow > menu.scrollTop) menu.scrollTop = overflow;
  }, [open, cursor, place]);

  const typeahead = (char: string) => {
    const now = Date.now();
    const text = (now - typed.current.at < TYPEAHEAD_MS ? typed.current.text : "") + char.toLowerCase();
    typed.current = { text, at: now };
    const from = open ? cursor : Math.max(0, selected);
    // One letter moves on to the next match, a longer word may stay where it is
    for (let step = text.length > 1 ? 0 : 1; step <= options.length; step++) {
      const i = (from + step) % options.length;
      if (options[i].label.toLowerCase().startsWith(text)) {
        if (!open) show();
        setCursor(i);
        return;
      }
    }
  };

  const onKeyDown = (e: ReactKeyboardEvent) => {
    if (e.ctrlKey || e.metaKey || e.altKey || options.length === 0) return;
    const midWord = typed.current.text !== "" && Date.now() - typed.current.at < TYPEAHEAD_MS;
    if (e.key === "Enter" || (e.key === " " && !midWord)) {
      if (open) pick(cursor);
      else show();
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      if (!open) show();
      else setCursor((c) => Math.max(0, Math.min(last, c + (e.key === "ArrowDown" ? 1 : -1))));
    } else if (e.key === "Home" || e.key === "End") {
      if (!open) show();
      setCursor(e.key === "Home" ? 0 : last);
    } else if (e.key === "Escape" && open) {
      close();
    } else if (e.key.length === 1) {
      typeahead(e.key);
    } else {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
  };

  return (
    <div
      ref={rootRef}
      className={`dropdown ${variant} ${open ? "open" : ""} ${className}`}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) close();
      }}
    >
      <button
        type="button"
        className="dropdown-trigger"
        role="combobox"
        aria-haspopup="listbox"
        aria-label={label}
        aria-expanded={open}
        aria-controls={open ? `${id}-list` : undefined}
        aria-activedescendant={open ? `${id}-${cursor}` : undefined}
        disabled={disabled}
        onClick={() => (open ? close() : show())}
        onKeyDown={onKeyDown}
      >
        <span className="ellipsis">{options[selected]?.label ?? placeholder ?? value}</span>
        <ChevronDown size={14} aria-hidden="true" />
      </button>

      {open ? (
        <div
          ref={menuRef}
          id={`${id}-list`}
          role="listbox"
          aria-label={label}
          className={`popover menu dropdown-menu ${place?.right ? "right" : "left"} ${place?.up ? "up" : ""}`}
          style={place ? { maxHeight: place.maxHeight, maxWidth: place.maxWidth } : undefined}
          onMouseDown={(e) => e.preventDefault()} // focus stays on the trigger
          onClick={(e) => e.preventDefault()} // a surrounding <label> would press the trigger again
        >
          {options.map((o, i) => {
            const prevSection = i > 0 ? options[i - 1].section : undefined;
            const showSection = Boolean(o.section && o.section !== prevSection);
            return (
              <div key={o.id} className="dropdown-opt-wrap">
                {showSection ? (
                  <div className="dropdown-section" role="presentation">
                    {o.section}
                  </div>
                ) : null}
                <button
                  id={`${id}-${i}`}
                  data-opt-idx={i}
                  type="button"
                  role="option"
                  tabIndex={-1}
                  disabled={o.disabled}
                  title={o.title}
                  aria-selected={i === selected}
                  className={`${i === cursor ? "active" : ""} ${o.disabled ? "disabled" : ""}`}
                  onPointerMove={() => {
                    if (!o.disabled) setCursor(i);
                  }}
                  onClick={() => pick(i)}
                >
                  <span className="menu-check">{i === selected ? <Check size={14} /> : null}</span>
                  <span className="ellipsis">{o.label}</span>
                  {o.hint ? <span className="dropdown-hint">{o.hint}</span> : null}
                </button>
              </div>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}

export function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    <label className="field">
      <span className="field-label">{label}</span>
      {children}
    </label>
  );
}

/** Figure + caption, shared by the Checks and Revit sections. */
export function Stat({
  value,
  label,
  tone,
}: {
  value: ReactNode;
  label: string;
  tone?: "fail" | "warn";
}) {
  return (
    <div className="stat">
      <span className={`stat-val num ${tone ? `txt-${tone}` : ""}`}>{value}</span>
      <span className="stat-label">{label}</span>
    </div>
  );
}

/** One setting on one line: name on the left, control on the right. */
export function Row({
  label,
  hint,
  htmlFor,
  children,
}: {
  label: string;
  hint?: string;
  htmlFor?: string;
  children: ReactNode;
}) {
  const Text = htmlFor ? "label" : "div";
  return (
    <div className="set-row">
      <Text className="set-text" htmlFor={htmlFor}>
        <span>{label}</span>
        {hint ? <span className="set-hint">{hint}</span> : null}
      </Text>
      {children}
    </div>
  );
}

export function SwitchRow({
  label,
  hint,
  checked,
  onChange,
}: {
  label: string;
  hint?: string;
  checked: boolean;
  onChange: (on: boolean) => void;
}) {
  const id = useId();
  return (
    <Row label={label} hint={hint} htmlFor={id}>
      <button
        id={id}
        type="button"
        role="switch"
        aria-checked={checked}
        className="switch"
        onClick={() => onChange(!checked)}
      />
    </Row>
  );
}

/** The thumb follows the pointer at once; `value` catches up when its owner confirms the change. */
export function SliderRow({
  label,
  min,
  max,
  value,
  format,
  onChange,
}: {
  label: string;
  min: number;
  max: number;
  value: number;
  format: (value: number) => string;
  onChange: (value: number) => void;
}) {
  const id = useId();
  const [draft, setDraft] = useState<number | null>(null);
  useEffect(() => {
    if (draft === null) return;
    const timer = window.setTimeout(() => setDraft(null), 500);
    return () => window.clearTimeout(timer);
  }, [draft]);
  const shown = Math.round(draft ?? value);
  const text = format(shown);
  return (
    <Row label={label} htmlFor={id}>
      <span className="slider">
        <input
          id={id}
          type="range"
          min={min}
          max={max}
          value={shown}
          aria-valuetext={text}
          style={{ "--fill": `${((shown - min) / (max - min)) * 100}%` } as CSSProperties}
          onChange={(e) => {
            const next = Number(e.target.value);
            setDraft(next);
            onChange(next);
          }}
        />
        <output htmlFor={id} className="num">
          {text}
        </output>
      </span>
    </Row>
  );
}
