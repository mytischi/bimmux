export interface LoadingProgress {
  stage: "reading" | "geometry" | "metrics" | string;
  detail?: string;
}

export interface ProjectTabSummary {
  id: string;
  name: string;
  root_dir: string;
  source_path: string;
  source_kind: "ifc" | "bimcraft" | "sketchup" | "rhino" | "ir" | string;
  preset: string;
  story_height_mm: number;
  watching: boolean;
  revision: number;
  geom_etag: string;
  meta_etag: string;
  loading: boolean;
  last_error: string | null;
  metrics_error?: string | null;
  git_branch: string | null;
  compare_project_id: string | null;
  target_revit_pid: number | null;
  target_doc: string | null;
  has_untrusted_scripts: boolean;
  elements_count: number;
  clashes_total: number;
  clashes_errors: number;
  issues_open: number;
  updated_at_ms: number;
  /** The compiled 3D scene can be fetched. Absent on older backends. */
  scene_ready?: boolean;
  /** Bumped each time a new scene finishes compiling. */
  scene_revision?: number;
}

/** The searchable part of one element in a compiled viewer scene. */
export interface SceneElement {
  sync_key: string;
  name?: string;
  kind?: string;
  type_name?: string;
  family_name?: string;
  category?: string;
  level?: string;
  system_type?: string;
  material?: string;
  ifc_guid?: string;
  ifc_class?: string;
  unique_id?: string;
  revit?: { unique_id?: string } | null;
  parameters?: Record<string, unknown> | null;
  type_parameters?: Record<string, unknown> | null;
}

/** What the viewer remembers for one project tab while another tab is on screen. */
export interface ViewStateZup {
  camera?: CameraStateZup | null;
  sectionBox?: unknown;
}

export interface LensGroup {
  key: string;
  label: string;
  color: [number, number, number];
  count: number;
}

export interface SunState {
  azimuthDeg: number;
  elevationDeg: number;
  shadows: boolean;
}

export type LensRule = "type" | "level" | "material" | "family_tier" | "param" | "param_missing";

/** Everything the View tab shows, as reported by the viewer in `bimmux:displayState`. */
export interface ViewportDisplayState {
  mode: "kind" | "mono" | "diff" | "lens" | "annotations";
  monochrome: boolean;
  hasDiff: boolean;
  lensRule: LensRule;
  lensParamKey: string;
  lensParamKeys: string[];
  lensFocus: string | null;
  lensGroups: LensGroup[];
  sun: SunState;
  isOrtho: boolean;
  plan2d: boolean;
  xray: boolean;
  showEdges: boolean;
  showConnectors: boolean;
  sectionBoxEnabled: boolean;
  sectionBoxYawDeg: number;
  measureMode: boolean;
  measureCount: number;
  isolated: boolean;
  isolatedCount?: number;
  hiddenCount: number;
  allSelectedHidden?: boolean;
  selectionIsolated?: boolean;
  hasHostHighlight?: boolean;
}

/** Modifier that adds elements to the 3D selection. */
export type MultiSelectKey = "ctrl" | "shift";

export interface MetricDelta {
  prev: number;
  abs: number;
  pct?: number | null;
}

export interface BreakdownBucket {
  key: string;
  value: number;
  element_keys?: string[];
}

export interface MetricResult {
  id: string;
  label: string;
  value: number | null;
  unit: string;
  status: "ok" | "warn" | "fail" | "unavailable" | "skipped" | string;
  tier: "A" | "B" | "C" | string;
  basis: "declared" | "derived" | "approximate" | "external" | string;
  coverage: { measured: number; eligible: number };
  delta?: MetricDelta | null;
  breakdown?: BreakdownBucket[];
  element_keys?: string[];
  formula_note?: string;
  cli_command?: string;
  messages?: string[];
}

export interface MetricsReport {
  schema: string;
  preset: string;
  source: { id: string; ir_sha256: string; elements_count: number; schema_version: string };
  summary: { total: number; ok: number; warn: number; fail: number; unavailable: number; skipped: number };
  metrics: MetricResult[];
}

export interface MetricHistorySample {
  ts_ms: number;
  revision: number;
  values: Record<string, number>;
}

export interface CameraStateZup {
  pos: [number, number, number];
  target: [number, number, number];
  up: [number, number, number];
  ortho: boolean;
}

export interface IssueComment {
  id: string;
  author: string;
  created_at: string;
  body: string;
}

export interface IssueTicket {
  id: string;
  title: string;
  description: string;
  status: "open" | "in_progress" | "resolved" | string;
  priority: "low" | "medium" | "high" | "critical" | string;
  author: string;
  created_at: string;
  updated_at: string;
  element_keys: string[];
  camera_state?: CameraStateZup | null;
  section_box?: unknown;
  clash_id?: string | null;
  comments: IssueComment[];
}

export interface UntrustedScriptInfo {
  id: string;
  argv: string[];
  sha256: string;
  trusted: boolean;
}

export interface ProjectDetail {
  summary: ProjectTabSummary;
  metrics: MetricsReport | null;
  history: MetricHistorySample[];
  clash: Record<string, unknown> | null;
  map_check: Record<string, unknown> | null;
  dashboard: Record<string, unknown>;
  controls_schema: Record<string, unknown> | null;
  untrusted_scripts: UntrustedScriptInfo[];
  issues: IssueTicket[];
  has_bpv1: boolean;
}

export interface LanShareInfo {
  active: boolean;
  url: string | null;
  bind: string | null;
  token: string | null;
  read_only: boolean;
}

export interface RevitTargetItem {
  pid: number;
  revit_version?: string;
  pipe_name?: string;
  ping_ms?: number;
  info?: {
    ok?: boolean;
    result?: {
      active_doc?: string;
      path?: string;
      is_workshared?: boolean;
      is_read_only?: boolean;
      read_only_guarded?: boolean;
    };
  };
}

export interface ActivityEntry {
  ts_ms: number;
  level: string;
  project_id: string | null;
  message: string;
}

export interface BootstrapInfo {
  httpBase: string;
  wsUrl: string;
  token: string;
  isTauri: boolean;
  readOnly: boolean;
  mode: "desktop" | "lan_readonly";
  version: string;
}
