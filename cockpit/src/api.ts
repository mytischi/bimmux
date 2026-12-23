import type {
  ActivityEntry,
  BootstrapInfo,
  IssueTicket,
  LanShareInfo,
  MetricPresetsResponse,
  ProjectDetail,
  ProjectSourceSummary,
  ProjectTabSummary,
  RevitTargetItem,
  UserPresetInfo,
} from "./types";

export interface SourceBpvBuffer {
  sourceId: string;
  bpvBuffer: ArrayBuffer;
}

export interface ClashRunOptions {
  scope?: "cross_model" | "all" | "pair";
  pair?: [string, string];
}

export interface PatchSourcePayload {
  label?: string;
  discipline?: string;
  sync_role?: string;
  offset_mm?: [number, number, number];
  rotation_deg?: number;
  watching?: boolean;
  order?: number;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauriEnv(): boolean {
  return typeof window !== "undefined" && Boolean(window.__TAURI_INTERNALS__);
}

/** Resolve Cockpit API bootstrap in either Tauri v2 desktop OR browser / LAN review mode. */
export async function resolveBootstrap(): Promise<BootstrapInfo> {
  if (isTauriEnv()) {
    const { invoke } = await import("@tauri-apps/api/core");
    const boot = await invoke<{
      http_base: string;
      ws_url: string;
      token: string;
      is_tauri: boolean;
      version: string;
    }>("get_bootstrap");
    return {
      httpBase: boot.http_base,
      wsUrl: boot.ws_url,
      token: boot.token,
      isTauri: true,
      readOnly: false,
      mode: "desktop",
      version: boot.version,
    };
  }

  // Browser / LAN review mode: extract token from `#token=...` fragment and scrub it from URL bar
  let token = "";
  const hash = window.location.hash || "";
  const m = hash.match(/token=([^&]+)/);
  if (m && m[1]) {
    token = decodeURIComponent(m[1]);
    sessionStorage.setItem("bimmux_cockpit_token", token);
    try {
      window.history.replaceState(null, "", window.location.pathname + window.location.search);
    } catch {
      // ignore
    }
  } else {
    token = sessionStorage.getItem("bimmux_cockpit_token") || "";
  }

  const httpBase = window.location.origin;
  const wsProto = window.location.protocol === "https:" ? "wss:" : "ws:";
  const wsUrl = `${wsProto}//${window.location.host}/ws${token ? `?token=${encodeURIComponent(token)}` : ""}`;

  let mode: "desktop" | "lan_readonly" = "desktop";
  let readOnly = false;
  let version = "0.8.6";
  try {
    const r = await fetch(`${httpBase}/api/health`);
    if (r.ok) {
      const h = await r.json();
      mode = h.mode === "lan_readonly" ? "lan_readonly" : "desktop";
      readOnly = Boolean(h.read_only);
      if (h.version) version = String(h.version);
    }
  } catch {
    // ignore
  }

  return { httpBase, wsUrl, token, isTauri: false, readOnly, mode, version };
}

/** The server answers /scene with 202 and no elements while a model is still compiling. */
export class SceneNotReadyError extends Error {}

/** Approximate JS heap footprint of a viewer scene JSON payload so LRU stays bounded. */
function estimateSceneBytes(scene: Record<string, unknown>): number {
  const els = Array.isArray(scene.elements) ? scene.elements : [];
  let bytes = 4096 + els.length * 1536;
  for (let i = 0; i < els.length; i++) {
    const meshes = (els[i] as { meshes?: Array<{ vertices?: unknown[]; indices?: unknown[] }> })?.meshes;
    if (Array.isArray(meshes)) {
      for (const m of meshes) {
        bytes += (m.vertices?.length ?? 0) * 12 + (m.indices?.length ?? 0) * 8;
      }
    }
  }
  return bytes;
}

/** Client-side CPU RAM LRU cache for BPV1 binary scenes (capped at 384 MB -> <50 ms tab switch on 1 GPU). */
class BpvLruCache {
  private map = new Map<
    string,
    {
      key: string;
      buf: ArrayBuffer | null;
      buffers: SourceBpvBuffer[];
      scene: Record<string, unknown>;
      sizeBytes: number;
    }
  >();
  private totalBytes = 0;
  private readonly maxBytes = 384 * 1024 * 1024;

  get(projectId: string, key: string) {
    const hit = this.map.get(projectId);
    if (!hit || hit.key !== key) return null;
    // Refresh LRU recency
    this.map.delete(projectId);
    this.map.set(projectId, hit);
    return hit;
  }

  set(
    projectId: string,
    key: string,
    buf: ArrayBuffer | null,
    buffers: SourceBpvBuffer[],
    scene: Record<string, unknown>
  ) {
    const prev = this.map.get(projectId);
    if (prev) {
      this.totalBytes -= prev.sizeBytes;
      this.map.delete(projectId);
    }
    const bufBytes =
      buffers.length > 0
        ? buffers.reduce((sum, b) => sum + b.bpvBuffer.byteLength, 0)
        : buf?.byteLength ?? 0;
    const sizeBytes = bufBytes + estimateSceneBytes(scene);
    this.map.set(projectId, { key, buf, buffers, scene, sizeBytes });
    this.totalBytes += sizeBytes;
    while (this.totalBytes > this.maxBytes && this.map.size > 1) {
      const oldestKey = this.map.keys().next().value;
      if (!oldestKey) break;
      const old = this.map.get(oldestKey);
      if (old) this.totalBytes -= old.sizeBytes;
      this.map.delete(oldestKey);
    }
  }

  invalidate(projectId: string) {
    const prev = this.map.get(projectId);
    if (prev) {
      this.totalBytes -= prev.sizeBytes;
      this.map.delete(projectId);
    }
  }
}

export class CockpitClient {
  public readonly boot: BootstrapInfo;
  public readonly bpvCache = new BpvLruCache();

  constructor(boot: BootstrapInfo) {
    this.boot = boot;
  }

  private headers(json = true): Record<string, string> {
    const h: Record<string, string> = {};
    if (json) h["Content-Type"] = "application/json";
    if (this.boot.token) h["X-Bimmux-Token"] = this.boot.token;
    return h;
  }

  private async req<T>(path: string, init: RequestInit = {}): Promise<T> {
    const resp = await fetch(`${this.boot.httpBase}${path}`, {
      ...init,
      headers: {
        ...this.headers(init.body !== undefined),
        ...(init.headers as Record<string, string> | undefined),
      },
    });
    const data = await resp.json().catch(() => ({ ok: false, error: { message: `HTTP ${resp.status}` } }));
    if (!resp.ok || data?.ok === false) {
      const msg = data?.error?.message || data?.message || `HTTP ${resp.status}`;
      throw new Error(msg);
    }
    return data as T;
  }

  async health() {
    return this.req<{
      ok: boolean;
      mode: string;
      read_only: boolean;
      lan: LanShareInfo;
      revit_targets: { targets?: RevitTargetItem[] };
    }>("/api/health");
  }

  async listProjects(): Promise<ProjectTabSummary[]> {
    const res = await this.req<{ projects: ProjectTabSummary[] }>("/api/projects");
    return res.projects || [];
  }

  async openProject(path: string, opts: { name?: string; preset?: string; watch?: boolean } = {}) {
    const res = await this.req<{ project: ProjectTabSummary }>("/api/projects/open", {
      method: "POST",
      body: JSON.stringify({ path, ...opts }),
    });
    return res.project;
  }

  async openProjectMulti(
    paths: string[],
    opts: { name?: string; preset?: string; watch?: boolean } = {}
  ) {
    const res = await this.req<{ project: ProjectTabSummary }>("/api/projects/open", {
      method: "POST",
      body: JSON.stringify({ paths, ...opts }),
    });
    return res.project;
  }

  async addSources(id: string, paths: string[]) {
    this.bpvCache.invalidate(id);
    const res = await this.req<{ project: ProjectTabSummary }>(
      `/api/projects/${encodeURIComponent(id)}/sources`,
      { method: "POST", body: JSON.stringify({ paths }) }
    );
    return res.project;
  }

  async removeSource(id: string, sid: string) {
    this.bpvCache.invalidate(id);
    const res = await this.req<{ project: ProjectTabSummary }>(
      `/api/projects/${encodeURIComponent(id)}/sources/${encodeURIComponent(sid)}`,
      { method: "DELETE" }
    );
    return res.project;
  }

  async patchSource(id: string, sid: string, patch: PatchSourcePayload) {
    this.bpvCache.invalidate(id);
    const res = await this.req<{ project: ProjectTabSummary }>(
      `/api/projects/${encodeURIComponent(id)}/sources/${encodeURIComponent(sid)}`,
      { method: "PATCH", body: JSON.stringify(patch) }
    );
    return res.project;
  }

  async reorderSources(id: string, ids: string[]) {
    this.bpvCache.invalidate(id);
    const res = await this.req<{ project: ProjectTabSummary }>(
      `/api/projects/${encodeURIComponent(id)}/sources/reorder`,
      { method: "POST", body: JSON.stringify({ ids }) }
    );
    return res.project;
  }

  async refreshSource(id: string, sid: string) {
    this.bpvCache.invalidate(id);
    const res = await this.req<{ project: ProjectTabSummary }>(
      `/api/projects/${encodeURIComponent(id)}/sources/${encodeURIComponent(sid)}/refresh`,
      { method: "POST" }
    );
    return res.project;
  }

  async saveProjectConfig(id: string) {
    return this.req<{ project: ProjectTabSummary; path: string }>(
      `/api/projects/${encodeURIComponent(id)}/save-config`,
      { method: "POST" }
    );
  }

  async setMetricsScope(id: string, sourceId: string | null) {
    const res = await this.req<{ project: ProjectTabSummary }>(
      `/api/projects/${encodeURIComponent(id)}/metrics-scope`,
      { method: "POST", body: JSON.stringify({ source_id: sourceId }) }
    );
    return res.project;
  }

  async closeProject(id: string) {
    this.bpvCache.invalidate(id);
    await this.req(`/api/projects/${encodeURIComponent(id)}`, { method: "DELETE" });
  }

  /** Persist the tab order of this workspace. */
  async reorderProjects(ids: string[]) {
    await this.req("/api/projects/reorder", { method: "POST", body: JSON.stringify({ ids }) });
  }

  async getProjectDetail(id: string): Promise<ProjectDetail> {
    return this.req<ProjectDetail>(`/api/projects/${encodeURIComponent(id)}/detail`);
  }

  async refreshProject(id: string) {
    this.bpvCache.invalidate(id);
    return this.req<{ project: ProjectTabSummary }>(`/api/projects/${encodeURIComponent(id)}/refresh`, {
      method: "POST",
    });
  }

  async toggleWatch(id: string, enabled: boolean) {
    return this.req<{ watching: boolean }>(`/api/projects/${encodeURIComponent(id)}/watch`, {
      method: "POST",
      body: JSON.stringify({ enabled }),
    });
  }

  async setCompare(id: string, compareProjectId: string | null) {
    this.bpvCache.invalidate(id);
    return this.req<{ project: ProjectTabSummary }>(`/api/projects/${encodeURIComponent(id)}/compare`, {
      method: "POST",
      body: JSON.stringify({ compare_project_id: compareProjectId }),
    });
  }

  async updateDashboard(id: string, dashboard: Record<string, unknown>) {
    return this.req<{ project: ProjectTabSummary }>(`/api/projects/${encodeURIComponent(id)}/dashboard`, {
      method: "PUT",
      body: JSON.stringify(dashboard),
    });
  }

  async reloadDashboard(projectId: string) {
    return this.req<{ reloaded: Array<Record<string, unknown>> }>("/api/projects/reload-dashboard", {
      method: "POST",
      body: JSON.stringify({ project_id: projectId }),
    });
  }

  async listMetricPresets(): Promise<MetricPresetsResponse> {
    return this.req<MetricPresetsResponse>("/api/metric-presets");
  }

  async saveMetricPreset(
    slug: string,
    payload: { title?: string; project_id: string; mode?: "own" | "effective"; overwrite?: boolean }
  ): Promise<UserPresetInfo> {
    const res = await this.req<{ preset: UserPresetInfo }>(
      `/api/metric-presets/${encodeURIComponent(slug)}`,
      {
        method: "PUT",
        body: JSON.stringify(payload),
      }
    );
    return res.preset;
  }

  async deleteMetricPreset(slug: string) {
    await this.req(`/api/metric-presets/${encodeURIComponent(slug)}`, { method: "DELETE" });
  }

  async openDashboardFile(projectId: string, target: "file" | "folder" | "presets" = "file") {
    return this.req<{ path: string }>(
      `/api/projects/${encodeURIComponent(projectId)}/open-dashboard-file`,
      {
        method: "POST",
        body: JSON.stringify({ target }),
      }
    );
  }

  /**
   * `cacheKey` identifies one compiled scene (revision and per-source etags). Pass "" while the
   * project is still refreshing, so the previous binary is never cached under a new etag.
   */
  async fetchSceneAndBpv(
    id: string,
    cacheKey: string,
    sources?: ProjectSourceSummary[]
  ): Promise<{
    scene: Record<string, unknown>;
    bpvBuffer: ArrayBuffer | null;
    bpvBuffers: SourceBpvBuffer[];
  }> {
    if (cacheKey) {
      const cached = this.bpvCache.get(id, cacheKey);
      if (cached) {
        return { scene: cached.scene, bpvBuffer: cached.buf, bpvBuffers: cached.buffers };
      }
    }
    const qs = this.boot.token ? `?token=${encodeURIComponent(this.boot.token)}` : "";
    const sceneQs = this.boot.token
      ? `?meshes=0&token=${encodeURIComponent(this.boot.token)}`
      : "?meshes=0";

    const isMulti = Boolean(sources && sources.length > 1);
    if (isMulti && sources) {
      const [sceneResp, ...binResps] = await Promise.all([
        fetch(`${this.boot.httpBase}/api/projects/${encodeURIComponent(id)}/scene${sceneQs}`),
        ...sources.map((src) =>
          fetch(
            `${this.boot.httpBase}/api/projects/${encodeURIComponent(id)}/sources/${encodeURIComponent(src.id)}/scene.bin${qs}`
          )
            .then(async (resp) => ({
              sourceId: src.id,
              buf: resp.ok ? await resp.arrayBuffer() : null,
            }))
            .catch(() => ({ sourceId: src.id, buf: null }))
        ),
      ]);
      if (!sceneResp.ok) throw new Error(`Scene HTTP ${sceneResp.status}`);
      const scene = (await sceneResp.json()) as Record<string, unknown>;
      if (sceneResp.status === 202 || !Array.isArray(scene.elements)) {
        throw new SceneNotReadyError("Scene is still compiling");
      }
      const bpvBuffers: SourceBpvBuffer[] = binResps
        .filter((r): r is { sourceId: string; buf: ArrayBuffer } => Boolean(r.buf && r.buf.byteLength > 0))
        .map((r) => ({ sourceId: r.sourceId, bpvBuffer: r.buf }));
      if (cacheKey && bpvBuffers.length > 0) {
        this.bpvCache.set(id, cacheKey, null, bpvBuffers, scene);
      }
      return { scene, bpvBuffer: null, bpvBuffers };
    }

    const [sceneResp, binResp] = await Promise.all([
      fetch(`${this.boot.httpBase}/api/projects/${encodeURIComponent(id)}/scene${sceneQs}`),
      fetch(`${this.boot.httpBase}/api/projects/${encodeURIComponent(id)}/scene.bin${qs}`),
    ]);
    if (!sceneResp.ok) throw new Error(`Scene HTTP ${sceneResp.status}`);
    const scene = (await sceneResp.json()) as Record<string, unknown>;
    if (sceneResp.status === 202 || !Array.isArray(scene.elements)) {
      throw new SceneNotReadyError("Scene is still compiling");
    }
    let bpvBuffer: ArrayBuffer | null = null;
    let bpvBuffers: SourceBpvBuffer[] = [];
    if (binResp.ok) {
      bpvBuffer = await binResp.arrayBuffer();
      if (bpvBuffer.byteLength > 0) {
        bpvBuffers = [{ sourceId: sources?.[0]?.id || "default", bpvBuffer }];
        if (cacheKey) {
          this.bpvCache.set(id, cacheKey, bpvBuffer, bpvBuffers, scene);
        }
      }
    }
    return { scene, bpvBuffer, bpvBuffers };
  }

  async runClash(id: string, opts?: ClashRunOptions) {
    return this.req<{ clash: Record<string, unknown> }>(`/api/projects/${encodeURIComponent(id)}/clash`, {
      method: "POST",
      ...(opts ? { body: JSON.stringify(opts) } : {}),
    });
  }

  async runMapCheck(id: string) {
    return this.req<{ map_check: Record<string, unknown> }>(
      `/api/projects/${encodeURIComponent(id)}/map-check`
    );
  }

  async createIssue(
    projectId: string,
    payload: {
      title: string;
      description?: string;
      priority?: string;
      author?: string;
      element_keys?: string[];
      camera_state?: unknown;
      section_box?: unknown;
      clash_id?: string | null;
    }
  ) {
    const res = await this.req<{ issue: IssueTicket }>(
      `/api/projects/${encodeURIComponent(projectId)}/issues`,
      { method: "POST", body: JSON.stringify(payload) }
    );
    return res.issue;
  }

  async updateIssue(
    projectId: string,
    issueId: string,
    patch: { status?: string; priority?: string; title?: string; description?: string }
  ) {
    const res = await this.req<{ issue: IssueTicket }>(
      `/api/projects/${encodeURIComponent(projectId)}/issues/${encodeURIComponent(issueId)}`,
      { method: "PATCH", body: JSON.stringify(patch) }
    );
    return res.issue;
  }

  async addComment(projectId: string, issueId: string, body: string, author?: string) {
    const res = await this.req<{ issue: IssueTicket }>(
      `/api/projects/${encodeURIComponent(projectId)}/issues/${encodeURIComponent(issueId)}/comments`,
      { method: "POST", body: JSON.stringify({ body, author }) }
    );
    return res.issue;
  }

  exportBcfUrl(projectId: string): string {
    const qs = this.boot.token ? `?token=${encodeURIComponent(this.boot.token)}` : "";
    return `${this.boot.httpBase}/api/projects/${encodeURIComponent(projectId)}/issues/export.bcf${qs}`;
  }

  async listRevitTargets(): Promise<RevitTargetItem[]> {
    const res = await this.req<{ targets?: RevitTargetItem[] }>("/api/revit/targets");
    return res.targets || [];
  }

  async revitGuard(action: "lock" | "unlock", docPattern: string) {
    return this.req("/api/revit/guard", {
      method: "POST",
      body: JSON.stringify({ action, doc_pattern: docPattern }),
    });
  }

  async revitPull(payload: { target_pid: number; expected_doc?: string; out_path: string }) {
    return this.req<{ out: string }>("/api/revit/pull", {
      method: "POST",
      body: JSON.stringify({ ...payload, quantities: true, inserts_as_instances: true }),
    });
  }

  async revitPlan(payload: {
    project_id: string;
    target_pid: number;
    expected_doc: string;
    source_id?: string;
    prune: boolean;
    fallback_types: boolean;
  }) {
    return this.req<{
      plan: Record<string, unknown>;
      plan_ticket: string;
      expires_in_s: number;
      delete_count: number;
      requires_delete_confirm: boolean;
      workshared_or_guarded: boolean;
      project_read_only?: boolean;
      source_id?: string;
      source_label?: string;
    }>("/api/revit/plan", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  }

  async revitApply(ticket: string, confirmDeletes: boolean) {
    return this.req<Record<string, unknown>>("/api/revit/apply", {
      method: "POST",
      body: JSON.stringify({ ticket, confirm_deletes: confirmDeletes }),
    });
  }

  async revitCaptureBlobUrl(targetPid: number, expectedDoc: string): Promise<string> {
    const resp = await fetch(`${this.boot.httpBase}/api/revit/capture`, {
      method: "POST",
      headers: this.headers(true),
      body: JSON.stringify({ target_pid: targetPid, expected_doc: expectedDoc }),
    });
    if (!resp.ok) throw new Error(`Revit capture failed (HTTP ${resp.status})`);
    const blob = await resp.blob();
    return URL.createObjectURL(blob);
  }

  async approveScript(projectId: string, scriptId: string) {
    return this.req("/api/trust/approve", {
      method: "POST",
      body: JSON.stringify({ project_id: projectId, script_id: scriptId }),
    });
  }

  async startLanShare(port = 8780) {
    const res = await this.req<{ lan: LanShareInfo }>("/api/lan/start", {
      method: "POST",
      body: JSON.stringify({ port }),
    });
    return res.lan;
  }

  async stopLanShare() {
    const res = await this.req<{ lan: LanShareInfo }>("/api/lan/stop", { method: "POST" });
    return res.lan;
  }

  async listActivity(): Promise<ActivityEntry[]> {
    const res = await this.req<{ entries: ActivityEntry[] }>("/api/activity");
    return res.entries || [];
  }
}
