import { Sun, Sunrise, Sunset } from "lucide-react";
import { lensGroupLabel, useI18n } from "../i18n";
import type { LensRule, SunState, ViewportDisplayState } from "../types";
import { Dropdown, Field, Segmented, SliderRow, SwitchRow } from "./ui";

/** Matches the viewer's own key light, so the first touch of a slider does not jump. */
export const DEFAULT_SUN: SunState = { azimuthDeg: 163, elevationDeg: 40, shadows: true };

const SUN_PRESETS: Record<"morning" | "noon" | "evening", { azimuthDeg: number; elevationDeg: number }> = {
  morning: { azimuthDeg: 112, elevationDeg: 24 },
  noon: { azimuthDeg: 180, elevationDeg: 62 },
  evening: { azimuthDeg: 248, elevationDeg: 18 },
};

const LENS_RULES: ReadonlyArray<LensRule> = [
  "type",
  "level",
  "material",
  "source",
  "family_tier",
  "param",
  "param_missing",
];

interface Props {
  display: ViewportDisplayState | null;
  onColorMode: (mode: "kind" | "mono" | "diff" | "lens") => void;
  onLensRule: (rule: LensRule, paramKey?: string) => void;
  onLensFocus: (key: string | null) => void;
  onSun: (sun: Partial<SunState>) => void;
  onEdges: (enabled: boolean) => void;
  onXRay: (enabled: boolean) => void;
  onConnectors: (enabled: boolean) => void;
}

export function ViewPanel({
  display,
  onColorMode,
  onLensRule,
  onLensFocus,
  onSun,
  onEdges,
  onXRay,
  onConnectors,
}: Props) {
  const { t, tn } = useI18n();

  if (!display) {
    return (
      <div className="panel-body">
        <p className="empty">{t("v.waiting")}</p>
      </div>
    );
  }

  const compass = t("compass").split(" ");
  const sun = display.sun || DEFAULT_SUN;
  const activeMode =
    display.mode === "mono" || display.mode === "lens" || display.mode === "diff"
      ? display.mode
      : "kind";

  const modeOptions: Array<{ id: "kind" | "mono" | "lens" | "diff"; label: string }> = [
    { id: "kind", label: t("v.kind") },
    { id: "mono", label: t("v.mono") },
    { id: "lens", label: t("v.lens") },
  ];
  if (display.hasDiff) {
    modeOptions.push({ id: "diff", label: t("v.diff") });
  }

  const ruleOptions = LENS_RULES.map((id) => ({
    id,
    label: t(`v.rule.${id}` as const),
  }));

  const needParam = display.lensRule === "param" || display.lensRule === "param_missing";
  const paramOptions = display.lensParamKeys.map((k) => ({ id: k, label: k }));

  const activePreset =
    (Object.keys(SUN_PRESETS) as Array<keyof typeof SUN_PRESETS>).find((k) => {
      const p = SUN_PRESETS[k];
      return (
        Math.round(sun.azimuthDeg) === p.azimuthDeg &&
        Math.round(sun.elevationDeg) === p.elevationDeg
      );
    }) || "";

  const isDefaultSun =
    Math.round(sun.azimuthDeg) === DEFAULT_SUN.azimuthDeg &&
    Math.round(sun.elevationDeg) === DEFAULT_SUN.elevationDeg &&
    sun.shadows === DEFAULT_SUN.shadows;

  return (
    <div className="panel-body">
      {/* Card 1: Display & Color Mode */}
      <section className="card view-card">
        <div className="card-head">
          <h2>{t("v.display")}</h2>
        </div>

        <Segmented
          label={t("v.colorMode")}
          value={activeMode}
          onChange={onColorMode}
          options={modeOptions}
        />

        {activeMode === "lens" ? (
          <div className="lens">
            <Field label={t("v.colorBy")}>
              <Dropdown
                variant="field"
                label={t("v.colorBy")}
                value={display.lensRule}
                options={ruleOptions}
                onChange={(rule) => onLensRule(rule)}
              />
            </Field>

            {needParam ? (
              <Field label={t("v.param")}>
                <Dropdown
                  variant="field"
                  label={t("v.param")}
                  value={display.lensParamKey}
                  options={paramOptions}
                  placeholder={t("v.noParams")}
                  disabled={paramOptions.length === 0}
                  onChange={(paramKey) => onLensRule(display.lensRule, paramKey)}
                />
              </Field>
            ) : null}

            {display.lensGroups.length > 0 ? (
              <>
                <div
                  className={`lens-list ${display.lensFocus !== null ? "has-pick" : ""}`}
                  role="group"
                  aria-label={t("v.legend")}
                >
                  {display.lensGroups.map((g) => {
                    const selected = display.lensFocus === g.key;
                    const label = lensGroupLabel(display.lensRule, g);
                    return (
                      <button
                        key={g.key}
                        type="button"
                        className={`lens-row ${selected ? "selected" : ""}`}
                        aria-pressed={selected}
                        title={label}
                        onClick={() => onLensFocus(selected ? null : g.key)}
                      >
                        <span
                          className="swatch"
                          style={{
                            background: `rgb(${g.color[0]}, ${g.color[1]}, ${g.color[2]})`,
                          }}
                        />
                        <span className="ellipsis">{label}</span>
                        <span className="num">{g.count}</span>
                      </button>
                    );
                  })}
                </div>
                <div className="quiet-row">
                  <span>{tn("group", display.lensGroups.length)}</span>
                  {display.lensFocus !== null ? (
                    <button
                      type="button"
                      className="link"
                      onClick={() => onLensFocus(null)}
                    >
                      {t("v.showAll")}
                    </button>
                  ) : null}
                </div>
              </>
            ) : null}
          </div>
        ) : null}

        <div className="set-rows">
          <SwitchRow
            label={t("v.edges")}
            checked={display.showEdges}
            onChange={onEdges}
          />
          <SwitchRow
            label={t("v.xray")}
            checked={display.xray}
            onChange={onXRay}
          />
          <SwitchRow
            label={t("v.ports")}
            checked={display.showConnectors}
            onChange={onConnectors}
          />
        </div>
      </section>

      {/* Card 2: Lighting & Sun */}
      <section className="card view-card">
        <div className="card-head">
          <h2>{t("v.lighting")}</h2>
          <button
            type="button"
            className="btn quiet"
            disabled={isDefaultSun}
            onClick={() => onSun({ ...DEFAULT_SUN })}
          >
            {t("common.reset")}
          </button>
        </div>

        <Segmented
          label={t("v.sunPreset")}
          value={activePreset}
          onChange={(p) => onSun(SUN_PRESETS[p as keyof typeof SUN_PRESETS])}
          options={[
            {
              id: "morning",
              label: <Sunrise size={15} />,
              title: t("v.morning"),
              ariaLabel: t("v.morning"),
            },
            {
              id: "noon",
              label: <Sun size={15} />,
              title: t("v.noon"),
              ariaLabel: t("v.noon"),
            },
            {
              id: "evening",
              label: <Sunset size={15} />,
              title: t("v.evening"),
              ariaLabel: t("v.evening"),
            },
          ]}
        />

        <div className="set-rows">
          <SliderRow
            label={t("v.azimuth")}
            min={0}
            max={359}
            value={sun.azimuthDeg}
            format={(v) => `${v}° ${compass[Math.round(v / 45) % 8]}`}
            onChange={(azimuthDeg) => onSun({ azimuthDeg })}
          />
          <SliderRow
            label={t("v.altitude")}
            min={5}
            max={85}
            value={sun.elevationDeg}
            format={(v) => `${v}°`}
            onChange={(elevationDeg) => onSun({ elevationDeg })}
          />
          <SwitchRow
            label={t("v.shadows")}
            checked={sun.shadows}
            onChange={(shadows) => onSun({ shadows })}
          />
        </div>
      </section>
    </div>
  );
}
