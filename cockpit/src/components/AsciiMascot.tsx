import { useEffect, useState } from "react";

export type MascotMood = "idle" | "loading" | "ok" | "warn" | "error" | "lan";

const IDLE = ["{•_•}", "{•_•}", "{•_•}", "{•_•}", "{-_-}"];

const FRAMES: Record<MascotMood, string[]> = {
  loading: ["{+_+}", "{*_+}", "{+_*}", "{*_*}"],
  ok: ["{^o^}"],
  idle: IDLE,
  warn: ["{o_O}"],
  error: ["{x_x}"],
  lan: ["{o_o}", "{o_o}", "{o_o}", "{^_o}"],
};

const INTERVAL_MS: Record<MascotMood, number> = {
  loading: 320,
  ok: 1800,
  idle: 1800,
  warn: 1800,
  error: 1800,
  lan: 1800,
};

/** How long the clean-state smile stays before the face settles back to idle. */
const OK_SETTLE_MS = 3200;

/** Quiet monospace workspace signature. Lives only in the statusbar and the Welcome card. */
export function AsciiMascot({ mood, title }: { mood: MascotMood; title?: string }) {
  const [shown, setShown] = useState<MascotMood>(mood);
  const [idx, setIdx] = useState(0);

  useEffect(() => {
    setShown(mood);
    if (mood !== "ok") return;
    const id = window.setTimeout(() => setShown("idle"), OK_SETTLE_MS);
    return () => window.clearTimeout(id);
  }, [mood]);

  const frames = FRAMES[shown];

  useEffect(() => {
    setIdx(0);
    if (frames.length < 2) return;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const id = window.setInterval(() => setIdx((n) => (n + 1) % frames.length), INTERVAL_MS[shown]);
    return () => window.clearInterval(id);
  }, [shown, frames]);

  return (
    <span className="ascii-face" title={title} aria-hidden="true">
      {frames[idx % frames.length]}
    </span>
  );
}

/** Inline SVG trend line. Draws nothing until the value has actually moved. */
export function Sparkline({
  values,
  width = 56,
  height = 18,
}: {
  values: number[];
  width?: number;
  height?: number;
}) {
  if (values.length < 2) return null;
  const min = Math.min(...values);
  const max = Math.max(...values);
  if (max === min) return null;
  const pad = 2.5;
  const pts = values.map((v, i) => [
    pad + (i / (values.length - 1)) * (width - pad * 2),
    height - pad - ((v - min) / (max - min)) * (height - pad * 2),
  ]);
  const [lx, ly] = pts[pts.length - 1];
  return (
    <svg
      width={width}
      height={height}
      viewBox={`0 0 ${width} ${height}`}
      className="sparkline-svg"
      aria-hidden="true"
    >
      <polyline
        fill="none"
        stroke="currentColor"
        strokeWidth="1.25"
        strokeLinecap="round"
        strokeLinejoin="round"
        points={pts.map(([x, y]) => `${x.toFixed(1)},${y.toFixed(1)}`).join(" ")}
      />
      <circle cx={lx} cy={ly} r="1.75" fill="currentColor" />
    </svg>
  );
}
