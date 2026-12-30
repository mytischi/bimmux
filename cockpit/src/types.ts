export interface LoadingProgress {
  stage: "reading" | "geometry" | "metrics" | string;
  detail?: string;
}

export interface ProjectSourceSummary {
  id: string;
  label: string;
  path: string;
  kind: "ifc" | "bimcraft" | "sketchup" | "rhino" | "ir" | string;
  discipline: "arch" | "struct" | "mep" | "site" | "other" | string;
  sync_role: "editable" | "reference" | string;
  order: number;
  watching: boolean;
  offset_mm: [number, number, number];
  rotation_deg: number;
  revision: number;
  geom_etag: string;
  meta_etag: string;
  loading: boolean;
  stale: boolean;
  last_error: string | null;
  elements_count: number;
  bbox_min_m?: [number, number, number] | null;
  bbox_max_m?: [number, number, number] | null;
}

export interface ProjectTabSummary {
  id: string;
  name: string;
  root_dir: string;
  source_path: string;
  source_kind: "ifc" | "bimcraft" | "sketchup" | "rhino" | "ir" | string;
  sources?: ProjectSourceSummary[];
  primary_source_id?: string;
  coord_warning?: string | null;
  target_mode?: string;
  metrics_source_id?: string | null;
  has_project_yaml?: boolean;
  dashboard_path?: string | null;
  config_layers?: ConfigLayerInfo[];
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
  baseline_path?: string | null;
  target_revit_pid: number | null;
  target_doc: string | null;
  has_untrusted_scripts: boolean;
  elements_count: number;
  clashes_total: number;
  clashes_errors: number;
  drawings_sheets_count?: number;
  drawings_defects_count?: number;
  issues_open: number;
  updated_at_ms: number;
  /** The compiled 3D scene can be fetched. Absent on older backends. */
  scene_ready?: boolean;
  /** Bumped each time a new scene finishes compiling. */
  scene_revision?: number;
}

export interface SceneLevel {
  name: string;
  elevation_m: number;
  sync_key?: string;
}

export interface SceneLayer {
  function?: string;
  material?: string;
  thickness_mm?: number;
  color_rgb?: [number, number, number];
}

export interface SceneConnector {
  id?: string;
  kind?: string;
  domain?: string;
  flow_direction?: string;
  diameter_mm?: number | null;
  width_mm?: number | null;
  height_mm?: number | null;
  voltage?: number | null;
  load_va?: number | null;
  point_m?: [number, number, number];
  color_rgb?: [number, number, number];
  connected_to?: string | null;
}

export interface SceneNestedChild {
  family_name?: string;
  type_name?: string;
  shared?: boolean;
  label_param?: string;
  sync_key?: string;
  params?: Record<string, unknown>;
}

export interface SceneAnnotation {
  filter?: string;
  domain?: string;
  status?: string;
  message?: string;
  color_rgb?: [number, number, number] | null;
  metrics?: Record<string, unknown>;
}

export interface CurtainSubpart {
  subpart_id: string;
  part_index: number;
  parent_sync_key: string;
  kind: "mullion" | "panel";
  orientation?: "vertical" | "horizontal";
  side?: "left" | "right" | "bottom" | "top" | "vertical" | "horizontal" | string;
  grid_line?: number;
  segment?: number;
  cell?: { column: number; row: number };
  type_name: string;
  material?: string;
  color_rgb?: [number, number, number];
  opacity?: number;
  dimensions_mm?: {
    width_mm?: number;
    depth_mm?: number;
    height_mm?: number;
    length_mm?: number;
    thickness_mm?: number;
  };
  bbox_m?: { min: [number, number, number]; max: [number, number, number] };
  center_m?: [number, number, number];
}

export interface CurtainTypeCount {
  type_name: string;
  material?: string;
  color_rgb?: [number, number, number];
  count: number;
  subpart_ids: string[];
}

export interface CurtainBreakdown {
  columns: number;
  rows: number;
  mullions_total: number;
  panels_total: number;
  mullions_by_type: CurtainTypeCount[];
  panels_by_type: CurtainTypeCount[];
}

export interface DirectShapeMeshPartMeta {
  index: number;
  name: string;
  material?: string;
  color_rgb?: [number, number, number];
  opacity?: number;
  vertices_count?: number;
  triangles_count?: number;
}

export interface LossyReasonItem {
  code: string;
  reason: string;
  detail?: string;
}

export interface LossyReasonGroup {
  code: string;
  label: string;
  detail?: string;
  count: number;
  element_keys: string[];
}

export interface LossySummary {
  count: number;
  element_keys: string[];
  reasons: LossyReasonGroup[];
}

export interface SceneDiagnostic {
  filter?: string;
  level?: string;
  code?: string;
  message?: string;
  metrics?: Record<string, unknown>;
}

export interface SceneElementExtensions {
  ifc?: {
    global_id?: string;
    class?: string;
    storey?: string;
    tag?: string;
    object_type?: string;
    psets?: Record<string, unknown>;
    quantities?: Record<string, number>;
  };
  lossy?: unknown;
  bimcraft_id?: string;
  [key: string]: unknown;
}

/** Element metadata emitted by `crates/bimmux-geom/src/scene.rs` for search, properties, and inspection. */
export interface SceneElement {
  sync_key: string;
  name?: string;
  kind?: string;
  discipline?: string;
  type_name?: string;
  family_name?: string;
  category?: string;
  level?: string;
  top_level?: string;
  system_type?: string;
  material?: string;
  hosting?: string;
  host_sync_key?: string;
  family_tier?: string | null;
  resolve_meta?: Record<string, unknown> | null;
  ifc_guid?: string;
  ifc_class?: string;
  unique_id?: string;
  revit?: { unique_id?: string } | null;
  color_rgb?: [number, number, number];
  opacity?: number;
  diff_status?: string;
  annotation_status?: string;
  center_m?: [number, number, number];
  bbox_m?: { min: [number, number, number]; max: [number, number, number] };
  dimensions?: Record<string, number | string> | null;
  quantities?: {
    area_m2?: number;
    volume_m3?: number;
    length_m?: number;
    [key: string]: unknown;
  } | null;
  layers?: SceneLayer[];
  connectors?: SceneConnector[];
  nested_children?: SceneNestedChild[];
  annotations?: SceneAnnotation[];
  extensions?: SceneElementExtensions | null;
  parameters?: Record<string, unknown> | null;
  type_parameters?: Record<string, unknown> | null;
  curtain_subparts?: CurtainSubpart[];
  curtain_breakdown?: CurtainBreakdown;
  mesh_parts_meta?: DirectShapeMeshPartMeta[];
  lossy?: unknown;
  lossy_reasons?: LossyReasonItem[];
  /** Multi-file federation source metadata (P3). */
  raw_sync_key?: string;
  source_id?: string;
  source_label?: string;
  source_discipline?: string;
  source_file?: string;
}

export interface SectionPlaneState {
  axis: "x" | "y" | "z";
  position: number;
  flipped: boolean;
}

export interface SectionBoxState {
  enabled: boolean;
  mode?: "box" | "plane";
  min?: [number, number, number];
  max?: [number, number, number];
  yawDeg?: number;
  plane?: SectionPlaneState;
}

/** What the viewer remembers for one project tab while another tab is on screen. */
export interface ViewStateZup {
  camera?: CameraStateZup | null;
  sectionBox?: SectionBoxState | unknown;
  hiddenKeys?: string[];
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

export type LensRule = "type" | "level" | "material" | "source" | "family_tier" | "param" | "param_missing";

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
  sectionMode?: "box" | "plane";
  sectionPlaneAxis?: "x" | "y" | "z";
  sectionPlanePosition?: number;
  sectionPlaneFlipped?: boolean;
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

export interface ConfigLayerInfo {
  ref: string;
  kind: "builtin" | "user" | "workspace" | string;
  title: string;
  path?: string | null;
  sha: string;
}

export interface UserPresetInfo {
  ref: string;
  slug: string;
  title: string;
  path: string;
  count: number;
  error?: string | null;
}

export interface MetricPresetsResponse {
  builtin: Array<{ id: string; label: string }>;
  user: UserPresetInfo[];
  presets_dir: string;
}

export interface MetricOrigin {
  kind: "builtin" | "user" | "workspace" | string;
  ref: string;
  overrides?: string | null;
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
  origin?: MetricOrigin | null;
  reason_code?: string | null;
  resolved_of?: string | null;
  source_label?: string | null;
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

export interface DrawingSheetSummary {
  sync_key: string;
  number: string;
  name: string;
  paper_size: string;
  viewport_count: number;
}

export interface DrawingDefectSummary {
  sync_key: string;
  kind: string;
  code: string;
  status: "fail" | "error" | "warn" | string;
  message: string;
  hint?: string;
  path?: string;
}

export interface DrawingsSummary {
  sheets_count: number;
  views_count: number;
  items_count: number;
  sheets: DrawingSheetSummary[];
  views_by_kind: Record<string, number>;
  defects: DrawingDefectSummary[];
  defects_errors: number;
  defects_warnings: number;
}

export interface ProjectDetail {
  summary: ProjectTabSummary;
  metrics: MetricsReport | null;
  history: MetricHistorySample[];
  clash: Record<string, unknown> | null;
  map_check: Record<string, unknown> | null;
  drawings?: DrawingsSummary | null;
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
