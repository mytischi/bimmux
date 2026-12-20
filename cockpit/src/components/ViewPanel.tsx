import { Camera } from "lucide-react";
import { lensGroupLabel, useI18n } from "../i18n";
import type { LensRule, SunState, ViewportDisplayState } from "../types";
import { Dropdown, Field, Row, Segmented, SliderRow, SwitchRow } from "./ui";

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
  "family_tier",
  "param",
  "param_missing",
];

interface Props {
  display: ViewportDisplayState | null;
  selectedCount: number;
  onColorMode: (mode: "kind" | "mono" | "diff" | "lens") => void;
  onLensRule: (rule: LensRule, paramKey?: string) => void;
  onLensFocus: (key: string | null) => void;
  onSun: (sun: Partial<SunState>) => void;
  onProjection: (ortho: boolean) => void;
  onPreset: (preset: "fit" | "iso" | "top") => void;
  onPlan2d: (enabled: boolean) => void;
  onEdges: (enabled: boolean) => void;
  onXRay: (enabled: boolean) => void;
  onConnectors: (enabled: boolean) => void;
  onSectionBox: (opts: { enabled?: boolean; action?: "reset" | "fitSelection" }) => void;
  onMeasureMode: (enabled: boolean) => void;
  onClearMeasurements: () => void;
  onUnhideAll: () => void;
  onExportPng: () => void;
}

export function ViewPanel({
  display,
  selectedCount,
  onColorMode,
  onLensRule,
  onLensFocus,
  onSun,
  onProjection,
  onPreset,
  onPlan2d,
  onEdges,
  onXRay,
  onConnectors,
  onSectionBox,
  onMeasureMode,
  onClearMeasurements,
  onUnhideAll,
  onExportPng,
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

        {display.hiddenCount > 0 ? (
          <div className="quiet-row">
            <span>{tn("hiddenElement", display.hiddenCount)}</span>
            <button type="button" className="link" onClick={onUnhideAll}>
              {t("v.showAll")}
            </button>
          </div>
        ) : null}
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
            { id: "morning", label: t("v.morning") },
            { id: "noon", label: t("v.noon") },
            { id: "evening", label: t("v.evening") },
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

      {/* Card 3: Camera & Tools */}
      <section className="card view-card">
        <div className="card-head">
          <h2>{t("v.camera")}</h2>
        </div>

        <Row label={t("v.projection")}>
          <Segmented
            label={t("v.projection")}
            value={display.isOrtho ? "ortho" : "persp"}
            onChange={(v) => onProjection(v === "ortho")}
            options={[
              { id: "persp", label: t("v.perspective") },
              { id: "ortho", label: t("v.orthographic") },
            ]}
          />
        </Row>

        <div className="cam-row">
          <button type="button" className="btn" onClick={() => onPreset("fit")} title={t("v.fit")}>
            <span className="ellipsis">{t("v.fit")}</span>
          </button>
          <button type="button" className="btn" onClick={() => onPreset("iso")} title={t("v.iso")}>
            <span className="ellipsis">{t("v.iso")}</span>
          </button>
          <button type="button" className="btn" onClick={() => onPreset("top")} title={t("v.top")}>
            <span className="ellipsis">{t("v.top")}</span>
          </button>
          <button
            type="button"
            className="btn"
            aria-pressed={display.plan2d}
            title={t("v.plan")}
            onClick={() => onPlan2d(!display.plan2d)}
          >
            <span className="ellipsis">{t("v.plan")}</span>
          </button>
        </div>

        <div className="set-rows">
          <SwitchRow
            label={t("v.section")}
            checked={display.sectionBoxEnabled}
            onChange={(enabled) => onSectionBox({ enabled })}
          />
          {display.sectionBoxEnabled ? (
            <div className="btn-row">
              <button
                type="button"
                className="btn"
                disabled={selectedCount === 0}
                title={selectedCount === 0 ? t("v.sectionFitOff") : t("v.sectionFit")}
                onClick={() => onSectionBox({ action: "fitSelection" })}
              >
                <span className="ellipsis">{t("v.sectionFit")}</span>
              </button>
              <button
                type="button"
                className="btn"
                title={t("common.reset")}
                onClick={() => onSectionBox({ action: "reset" })}
              >
                <span className="ellipsis">{t("common.reset")}</span>
              </button>
            </div>
          ) : null}

          <SwitchRow
            label={t("v.measure")}
            checked={display.measureMode}
            onChange={onMeasureMode}
          />
          {display.measureCount > 0 ? (
            <div className="btn-row">
              <button type="button" className="btn" onClick={onClearMeasurements}>
                {t("v.clear")}
              </button>
            </div>
          ) : null}
        </div>

        <button type="button" className="btn wide" onClick={onExportPng}>
          <Camera size={14} />
          <span>{t("v.savePng")}</span>
        </button>
      </section>
    </div>
  );
}
