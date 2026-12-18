/**
 * BimpipeWebGPUViewer — Zero-copy BPV1 -> @ifc-lite/renderer/core WebGPU bridge.
 *
 * MIT-licensed host wrapper consuming `@ifc-lite/renderer/core` (MPL-2.0 npm dependency)
 * cleanly across the package boundary without copying upstream source files.
 */

import { Renderer, type RenderOptions, type ClipBox, type SectionPlane } from '@ifc-lite/renderer/core';
import type { MeshData } from '@ifc-lite/geometry';

export interface HostVisualResult {
  rgb: [number, number, number];
  opacity: number;
  emissive?: [number, number, number] | null;
}

export interface SnapHitZup {
  pointZup: [number, number, number];
  screenX: number;
  screenY: number;
  snapType: 'vertex' | 'edge' | 'face';
  syncKey: string | null;
}

export interface HostHooks {
  getState: () => {
    mode: string;
    xray: boolean;
    showEdges: boolean;
    measureMode?: boolean;
    selectedKey: string | null;
    selectedClashId: string | null;
    selectedClashPair: [string, string] | null;
    clashes: Array<{
      id: string;
      sync_key_a: string;
      sync_key_b: string;
      bbox_m?: { min: [number, number, number]; max: [number, number, number] };
    }>;
    clip: {
      enabled: boolean;
      center?: [number, number, number];
      half?: [number, number, number];
      yawDeg?: number;
      min: [number, number, number];
      max: [number, number, number];
    };
  };
  isLightTheme: () => boolean;
  isElementVisible: (el: Record<string, unknown>) => boolean;
  resolveElementVisual: (el: Record<string, unknown>, role: string) => HostVisualResult;
  onSelectElement: (syncKey: string | null) => void;
  onContextMenu?: (syncKey: string | null, clientX: number, clientY: number, pointZup: [number, number, number] | null) => void;
  onMeasureHover?: (hit: SnapHitZup | null) => void;
  onMeasureClick?: (hit: SnapHitZup | null) => void;
  onAfterRender?: () => void;
  onUpdateViewCube: (
    rx: number, ry: number, rz: number,
    ux: number, uy: number, uz: number,
    bx: number, by: number, bz: number
  ) => void;
  onEngineReady?: (info: { engine: string; adapter: string; batches: number; meshes: number }) => void;
}

interface BpvEntityMeta {
  express_id: number;
  sync_key: string;
  kind: string;
  discipline: string;
  level: string;
  name: string;
  type_name: string;
  family_name: string;
  material: string;
  color_rgb: [number, number, number];
  opacity: number;
  bbox_m: { min: [number, number, number]; max: [number, number, number] };
}

interface ParsedBpv1 {
  yUp: boolean;
  originRebased: boolean;
  originM: [number, number, number];
  bboxMinM: [number, number, number];
  bboxMaxM: [number, number, number];
  meta: {
    entities: BpvEntityMeta[];
    stats?: { elements: number; meshes: number; vertices: number; triangles: number };
  };
  meshes: MeshData[];
}

function zUpToYUpVec(p: readonly [number, number, number], origin: readonly [number, number, number]): { x: number; y: number; z: number } {
  const rx = p[0] - origin[0];
  const ry = p[1] - origin[1];
  const rz = p[2] - origin[2];
  return { x: rx, y: rz, z: -ry };
}

function yUpToZUpTuple(p: { x: number; y: number; z: number }, origin: readonly [number, number, number]): [number, number, number] {
  return [p.x + origin[0], -p.z + origin[1], p.y + origin[2]];
}

function inferMaterialFinish(ent: BpvEntityMeta, opacity: number): { metallic: number; roughness: number } {
  const kind = (ent.kind || '').toLowerCase();
  const hay = `${ent.material || ''} ${ent.type_name || ''} ${ent.family_name || ''} ${ent.name || ''}`.toLowerCase();
  if (opacity < 0.72 || /glass|glaz|стекл|витраж/.test(hay)) {
    return { roughness: 0.12, metallic: 0.12 };
  }
  if (kind === 'wall' || kind === 'floor' || kind === 'roof' || kind === 'ceiling' || kind === 'toposolid') {
    return { roughness: 0.84, metallic: 0.03 };
  }
  if (ent.discipline === 'mep' || kind === 'beam' || kind === 'railing' || /mullion|frame|alum|pipe|duct/.test(hay)) {
    return { roughness: 0.40, metallic: 0.34 };
  }
  return { roughness: 0.78, metallic: 0.05 };
}

/** Zero-copy decode of a Rust `bimpipe pack-scene --y-up` BPV1 buffer into `@ifc-lite` `MeshData[]`. */
export function parseBpv1ToMeshData(buffer: ArrayBuffer): ParsedBpv1 {
  const dv = new DataView(buffer);
  if (buffer.byteLength < 104) {
    throw new Error('BPV1 buffer too short');
  }
  const magic = String.fromCharCode(dv.getUint8(0), dv.getUint8(1), dv.getUint8(2), dv.getUint8(3));
  if (magic !== 'BPV1') {
    throw new Error(`Invalid BPV1 magic: ${magic}`);
  }
  const flags = dv.getUint32(8, true);
  const meshCount = dv.getUint32(12, true);
  const totalVerts = dv.getUint32(16, true);
  const totalIndices = dv.getUint32(20, true);
  const metaLen = dv.getUint32(24, true);

  const originM: [number, number, number] = [
    dv.getFloat64(32, true),
    dv.getFloat64(40, true),
    dv.getFloat64(48, true),
  ];
  const bboxMinM: [number, number, number] = [
    dv.getFloat64(56, true),
    dv.getFloat64(64, true),
    dv.getFloat64(72, true),
  ];
  const bboxMaxM: [number, number, number] = [
    dv.getFloat64(80, true),
    dv.getFloat64(88, true),
    dv.getFloat64(96, true),
  ];

  const descOffset = 104;
  const posOffset = descOffset + meshCount * 44;
  const norOffset = posOffset + totalVerts * 12;
  const idxOffset = norOffset + totalVerts * 12;
  const metaOffset = idxOffset + totalIndices * 4;

  const positionsAll = new Float32Array(buffer, posOffset, totalVerts * 3);
  const normalsAll = new Float32Array(buffer, norOffset, totalVerts * 3);
  const indicesAll = new Uint32Array(buffer, idxOffset, totalIndices);
  const metaBytes = new Uint8Array(buffer, metaOffset, metaLen);
  const meta = JSON.parse(new TextDecoder('utf-8').decode(metaBytes)) as ParsedBpv1['meta'];

  const entById = new Map<number, BpvEntityMeta>();
  for (const e of meta.entities || []) {
    entById.set(e.express_id, e);
  }

  const meshes: MeshData[] = new Array(meshCount);
  for (let i = 0; i < meshCount; i++) {
    const o = descOffset + i * 44;
    const expressId = dv.getUint32(o, true);
    const vOff = dv.getUint32(o + 4, true);
    const vCnt = dv.getUint32(o + 8, true);
    const iOff = dv.getUint32(o + 12, true);
    const iCnt = dv.getUint32(o + 16, true);
    const color: [number, number, number, number] = [
      dv.getFloat32(o + 20, true),
      dv.getFloat32(o + 24, true),
      dv.getFloat32(o + 28, true),
      dv.getFloat32(o + 32, true),
    ];
    const ent = entById.get(expressId);
    meshes[i] = {
      expressId,
      ifcType: ent ? `Bimpipe_${ent.kind}` : undefined,
      positions: positionsAll.subarray(vOff * 3, (vOff + vCnt) * 3),
      normals: normalsAll.subarray(vOff * 3, (vOff + vCnt) * 3),
      indices: indicesAll.subarray(iOff, iOff + iCnt),
      color,
      material: ent ? inferMaterialFinish(ent, color[3]) : undefined,
    };
  }

  return {
    yUp: (flags & 4) !== 0,
    originRebased: (flags & 2) !== 0,
    originM,
    bboxMinM,
    bboxMaxM,
    meta,
    meshes,
  };
}

export class BimpipeWebGPUViewer {
  private mountEl: HTMLElement;
  private hooks: HostHooks;
  private canvas: HTMLCanvasElement;
  private renderer: Renderer;
  private initialized = false;
  private destroyed = false;

  private originM: [number, number, number] = [0, 0, 0];
  private lastBBoxZ: {
    min: [number, number, number];
    max: [number, number, number];
    center: [number, number, number];
    size: [number, number, number];
  } = {
    min: [0, 0, 0],
    max: [10, 10, 3],
    center: [5, 5, 1.5],
    size: [10, 10, 3],
  };

  private sceneElementsByKey = new Map<string, Record<string, unknown>>();
  private syncKeyToId = new Map<string, number>();
  private idToSyncKey = new Map<number, string>();
  private idToEntityBBoxZ = new Map<number, { min: [number, number, number]; max: [number, number, number] }>();

  private hiddenIds = new Set<number>();
  private isolatedIds: Set<number> | null = null;
  private selectedId: number | null = null;
  private selectedIds: Set<number> | undefined = undefined;
  private ghostExceptIds: Set<number> | null = null;
  private ghostAlpha = 0.14;
  private emphasizeOverrides = false;
  private activeClipBox: ClipBox | undefined = undefined;
  private activeSectionPlane: SectionPlane | undefined = undefined;
  private activeExtraSectionPlanes: SectionPlane[] | undefined = undefined;

  private isInteracting = false;
  private interactTimer: number | null = null;
  private rafId: number | null = null;
  private lastFrameMs = 0;
  private dirty = true;

  private dragMode: 'none' | 'orbit' | 'pan' = 'none';
  private pointerStart: { x: number; y: number } | null = null;
  private lastPointer: { x: number; y: number } | null = null;
  private loadedMeshCount = 0;

  constructor(mountEl: HTMLElement, hooks: HostHooks) {
    this.mountEl = mountEl;
    this.hooks = hooks;
    this.canvas = document.createElement('canvas');
    this.canvas.style.width = '100%';
    this.canvas.style.height = '100%';
    this.canvas.style.display = 'block';
    this.canvas.style.touchAction = 'none';
    this.renderer = new Renderer(this.canvas);
  }

  async init(): Promise<boolean> {
    if (typeof navigator === 'undefined' || !('gpu' in navigator)) {
      return false;
    }
    try {
      this.mountEl.innerHTML = '';
      this.mountEl.appendChild(this.canvas);
      const w = Math.max(1, this.mountEl.clientWidth);
      const h = Math.max(1, this.mountEl.clientHeight);
      this.canvas.width = Math.max(1, Math.floor(w * Math.min(window.devicePixelRatio || 1, 2)));
      this.canvas.height = Math.max(1, Math.floor(h * Math.min(window.devicePixelRatio || 1, 2)));

      await this.renderer.init();
      if (!this.renderer.isReady()) {
        return false;
      }
      this.initialized = true;
      this.renderer.resize(w, h);
      this.bindPointerEvents();
      this.startLoop();
      return true;
    } catch {
      return false;
    }
  }

  private markInteracting(): void {
    this.isInteracting = true;
    this.dirty = true;
    if (this.interactTimer !== null) {
      window.clearTimeout(this.interactTimer);
    }
    this.interactTimer = window.setTimeout(() => {
      this.isInteracting = false;
      this.dirty = true;
      this.interactTimer = null;
    }, 140);
  }

  private bindPointerEvents(): void {
    const dom = this.canvas;
    dom.addEventListener('contextmenu', (e) => e.preventDefault());

    dom.addEventListener('pointerdown', (e) => {
      dom.setPointerCapture(e.pointerId);
      this.renderer.getCamera().stopInertia();
      this.pointerStart = { x: e.clientX, y: e.clientY };
      this.lastPointer = { x: e.clientX, y: e.clientY };
      if (e.button === 0 && !e.shiftKey) {
        this.dragMode = 'orbit';
      } else {
        this.dragMode = 'pan';
      }
    });

    dom.addEventListener('pointermove', (e) => {
      if (this.dragMode === 'none') {
        if (this.hooks.getState().measureMode && this.hooks.onMeasureHover) {
          this.hooks.onMeasureHover(this.pickPointSnap(e.clientX, e.clientY));
        }
        return;
      }
      if (!this.lastPointer) return;
      const dx = e.clientX - this.lastPointer.x;
      const dy = e.clientY - this.lastPointer.y;
      this.lastPointer = { x: e.clientX, y: e.clientY };
      const cam = this.renderer.getCamera();
      if (this.dragMode === 'orbit') {
        cam.orbit(dx, dy, false);
      } else {
        cam.pan(dx, dy, false);
      }
      this.markInteracting();
    });

    dom.addEventListener('pointerup', async (e) => {
      const start = this.pointerStart;
      const btn = e.button;
      this.dragMode = 'none';
      this.pointerStart = null;
      this.lastPointer = null;
      if (dom.hasPointerCapture(e.pointerId)) {
        dom.releasePointerCapture(e.pointerId);
      }
      if (!start) return;
      const dist = Math.hypot(e.clientX - start.x, e.clientY - start.y);
      if (dist > 5) return;

      const rect = dom.getBoundingClientRect();
      const x = e.clientX - rect.left;
      const y = e.clientY - rect.top;

      if (btn === 2) {
        if (this.hooks.onContextMenu) {
          const snap = this.pickPointSnap(e.clientX, e.clientY);
          const hit = await this.renderer.pick(x, y, {
            hiddenIds: this.hiddenIds.size > 0 ? this.hiddenIds : undefined,
            isolatedIds: this.isolatedIds,
          });
          const sk = hit?.expressId ? (this.idToSyncKey.get(hit.expressId) ?? null) : (snap?.syncKey ?? null);
          this.hooks.onContextMenu(sk, e.clientX, e.clientY, snap ? snap.pointZup : null);
        }
        return;
      }

      if (btn !== 0) return;

      if (this.hooks.getState().measureMode && this.hooks.onMeasureClick) {
        this.hooks.onMeasureClick(this.pickPointSnap(e.clientX, e.clientY));
        return;
      }

      const hit = await this.renderer.pick(x, y, {
        hiddenIds: this.hiddenIds.size > 0 ? this.hiddenIds : undefined,
        isolatedIds: this.isolatedIds,
      });
      if (hit && hit.expressId) {
        const sk = this.idToSyncKey.get(hit.expressId) ?? null;
        this.hooks.onSelectElement(sk);
      } else {
        this.hooks.onSelectElement(null);
      }
    });

    dom.addEventListener(
      'wheel',
      (e) => {
        e.preventDefault();
        const rect = dom.getBoundingClientRect();
        const mx = e.clientX - rect.left;
        const my = e.clientY - rect.top;
        const cam = this.renderer.getCamera();
        const delta = e.deltaY * (e.deltaMode === 1 ? 18 : 1);
        cam.zoom(delta, false, mx, my, rect.width, rect.height, e.shiftKey);
        this.markInteracting();
      },
      { passive: false }
    );
  }

  pickPointSnap(clientX: number, clientY: number): SnapHitZup | null {
    if (!this.initialized || !this.renderer.isReady()) return null;
    const rect = this.canvas.getBoundingClientRect();
    const x = clientX - rect.left;
    const y = clientY - rect.top;
    if (x < 0 || y < 0 || x > rect.width || y > rect.height) return null;
    try {
      const res = this.renderer.raycastScene(x, y, {
        hiddenIds: this.hiddenIds.size > 0 ? this.hiddenIds : undefined,
        isolatedIds: this.isolatedIds,
        snapOptions: {
          snapToVertices: true,
          snapToEdges: true,
          snapToFaces: true,
          screenSnapRadius: 16,
        },
      });
      if (!res) return null;
      const snap = res.snap;
      const posY = snap ? snap.position : res.intersection.point;
      const rawType = snap ? String(snap.type) : 'face';
      const snapType: 'vertex' | 'edge' | 'face' =
        rawType === 'vertex' ? 'vertex' : rawType === 'edge' ? 'edge' : 'face';
      const eid = snap ? snap.expressId : res.intersection.expressId;
      const proj = this.renderer.getCamera().projectToScreen(posY, rect.width, rect.height);
      return {
        pointZup: yUpToZUpTuple(posY, this.originM),
        screenX: proj ? proj.x : x,
        screenY: proj ? proj.y : y,
        snapType,
        syncKey: this.idToSyncKey.get(eid) ?? null,
      };
    } catch {
      return null;
    }
  }

  projectPointZup(ptZup: readonly [number, number, number]): { x: number; y: number; visible: boolean } {
    if (!this.initialized) return { x: 0, y: 0, visible: false };
    const rect = this.canvas.getBoundingClientRect();
    const posY = zUpToYUpVec(ptZup, this.originM);
    const p = this.renderer.getCamera().projectToScreen(posY, rect.width, rect.height);
    if (!p || !Number.isFinite(p.x) || !Number.isFinite(p.y)) {
      return { x: 0, y: 0, visible: false };
    }
    return { x: p.x, y: p.y, visible: true };
  }

  private getYBounds(): { min: { x: number; y: number; z: number }; max: { x: number; y: number; z: number } } {
    const a = zUpToYUpVec(this.lastBBoxZ.min, this.originM);
    const b = zUpToYUpVec(this.lastBBoxZ.max, this.originM);
    return {
      min: { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), z: Math.min(a.z, b.z) },
      max: { x: Math.max(a.x, b.x), y: Math.max(a.y, b.y), z: Math.max(a.z, b.z) },
    };
  }

  async loadFromBinaryUrl(
    binUrl: string,
    scenePayload: Record<string, unknown>,
    opts: { preserveCamera?: boolean } = {}
  ): Promise<void> {
    const resp = await fetch(binUrl, { cache: 'no-store' });
    if (!resp.ok) {
      throw new Error(`Binary scene HTTP ${resp.status}`);
    }
    const buf = await resp.arrayBuffer();
    const parsed = parseBpv1ToMeshData(buf);
    this.uploadParsedScene(parsed, scenePayload, opts);
  }

  private uploadParsedScene(
    parsed: ParsedBpv1,
    scenePayload: Record<string, unknown>,
    opts: { preserveCamera?: boolean }
  ): void {
    this.originM = parsed.originM;
    const minZ = parsed.bboxMinM;
    const maxZ = parsed.bboxMaxM;
    this.lastBBoxZ = {
      min: minZ,
      max: maxZ,
      center: [(minZ[0] + maxZ[0]) * 0.5, (minZ[1] + maxZ[1]) * 0.5, (minZ[2] + maxZ[2]) * 0.5],
      size: [maxZ[0] - minZ[0], maxZ[1] - minZ[1], maxZ[2] - minZ[2]],
    };

    this.sceneElementsByKey.clear();
    const payloadElements = (scenePayload.elements as Array<Record<string, unknown>>) || [];
    for (const el of payloadElements) {
      if (typeof el.sync_key === 'string') {
        this.sceneElementsByKey.set(el.sync_key, el);
      }
    }

    this.syncKeyToId.clear();
    this.idToSyncKey.clear();
    this.idToEntityBBoxZ.clear();
    for (const ent of parsed.meta.entities || []) {
      this.syncKeyToId.set(ent.sync_key, ent.express_id);
      this.idToSyncKey.set(ent.express_id, ent.sync_key);
      this.idToEntityBBoxZ.set(ent.express_id, ent.bbox_m);
      if (!this.sceneElementsByKey.has(ent.sync_key)) {
        this.sceneElementsByKey.set(ent.sync_key, ent as unknown as Record<string, unknown>);
      }
    }

    const scene = this.renderer.getScene();
    scene.clearColorOverrides();
    scene.clear();
    this.renderer.clearCaches();
    this.renderer.loadGeometry(parsed.meshes);
    this.loadedMeshCount = parsed.meshes.length;

    const yBounds = this.getYBounds();
    this.renderer.setModelBounds(yBounds);
    this.renderer.getCamera().setSceneBounds(yBounds);

    this.refreshVisibility();
    this.refreshStyles();
    this.updateClipping();

    if (!opts.preserveCamera) {
      this.setPreset('iso', false);
    }

    const diag = this.renderer.getDiagnostics();
    const adapter = this.renderer.getAdapterInfo();
    this.hooks.onEngineReady?.({
      engine: 'WebGPU (@ifc-lite/renderer/core)',
      adapter: [adapter?.vendor, adapter?.architecture].filter(Boolean).join(' ') || 'WebGPU',
      batches: diag.batches,
      meshes: this.loadedMeshCount,
    });

    this.dirty = true;
    this.renderNow();
  }

  applyTheme(): void {
    this.refreshStyles();
    this.dirty = true;
  }

  refreshVisibility(): void {
    const hidden = new Set<number>();
    for (const [sk, id] of this.syncKeyToId.entries()) {
      const el = this.sceneElementsByKey.get(sk);
      if (el && !this.hooks.isElementVisible(el)) {
        hidden.add(id);
      }
    }
    this.hiddenIds = hidden;
    this.isolatedIds = null;
    this.dirty = true;
  }

  refreshStyles(): void {
    const st = this.hooks.getState();
    const pair = st.selectedClashPair;
    const device = this.renderer.getGPUDevice();
    const pipeline = this.renderer.getPipeline();
    const scene = this.renderer.getScene();

    this.selectedId = !pair && st.selectedKey ? (this.syncKeyToId.get(st.selectedKey) ?? null) : null;
    this.selectedIds = undefined;

    const overrides = new Map<number, [number, number, number, number]>();
    let ghostExcept: Set<number> | null = null;
    let emphasize = false;

    if (pair && pair.length > 0) {
      ghostExcept = new Set<number>();
      emphasize = true;
      const idA = this.syncKeyToId.get(pair[0]);
      const idB = pair[1] ? this.syncKeyToId.get(pair[1]) : undefined;
      if (idA !== undefined) {
        ghostExcept.add(idA);
        overrides.set(idA, [234 / 255, 67 / 255, 53 / 255, 0.98]);
      }
      if (idB !== undefined) {
        ghostExcept.add(idB);
        overrides.set(idB, [245 / 255, 158 / 255, 11 / 255, 0.98]);
      }
    } else if (st.mode !== 'kind') {
      for (const [sk, id] of this.syncKeyToId.entries()) {
        const el = this.sceneElementsByKey.get(sk);
        if (!el) continue;
        const vis = this.hooks.resolveElementVisual(el, 'solid');
        overrides.set(id, [vis.rgb[0] / 255, vis.rgb[1] / 255, vis.rgb[2] / 255, vis.opacity]);
      }
      if (st.mode === 'annotations' || st.mode === 'diff') {
        emphasize = true;
      }
    }

    if (st.xray && !ghostExcept) {
      ghostExcept = new Set<number>();
      if (this.selectedId !== null) ghostExcept.add(this.selectedId);
    }

    this.ghostExceptIds = ghostExcept;
    this.ghostAlpha = pair ? 0.10 : 0.22;
    this.emphasizeOverrides = emphasize;

    if (device && pipeline) {
      if (overrides.size > 0) {
        scene.setColorOverrides(overrides, device, pipeline);
      } else {
        scene.clearColorOverrides();
      }
    }

    // Highlight focused clash AABB in WebGPU overlay
    if (st.selectedClashId) {
      const clash = (st.clashes || []).find((c) => c.id === st.selectedClashId);
      if (clash && clash.bbox_m) {
        const a = zUpToYUpVec(clash.bbox_m.min, this.originM);
        const b = zUpToYUpVec(clash.bbox_m.max, this.originM);
        this.renderer.setClashOverlapBox({
          min: [Math.min(a.x, b.x), Math.min(a.y, b.y), Math.min(a.z, b.z)],
          max: [Math.max(a.x, b.x), Math.max(a.y, b.y), Math.max(a.z, b.z)],
          color: [0.92, 0.26, 0.21, 0.95],
        });
      } else {
        this.renderer.setClashOverlapBox(null);
      }
    } else {
      this.renderer.setClashOverlapBox(null);
    }

    this.dirty = true;
  }

  updateClipping(): void {
    const clip = this.hooks.getState().clip;
    if (!clip.enabled) {
      this.activeClipBox = undefined;
      this.activeSectionPlane = undefined;
      this.activeExtraSectionPlanes = undefined;
      this.dirty = true;
      return;
    }

    const yawDeg = typeof clip.yawDeg === 'number' ? clip.yawDeg : 0;
    const hasOriented = Array.isArray(clip.center) && Array.isArray(clip.half);

    // Axis-aligned fast path when yaw == 0 (uses native ClipBox)
    if (!hasOriented || Math.abs(yawDeg % 360) < 1e-3) {
      this.activeSectionPlane = undefined;
      this.activeExtraSectionPlanes = undefined;
      const minZ = hasOriented
        ? [clip.center![0] - clip.half![0], clip.center![1] - clip.half![1], clip.center![2] - clip.half![2]] as [number, number, number]
        : clip.min;
      const maxZ = hasOriented
        ? [clip.center![0] + clip.half![0], clip.center![1] + clip.half![1], clip.center![2] + clip.half![2]] as [number, number, number]
        : clip.max;
      const a = zUpToYUpVec(minZ, this.originM);
      const b = zUpToYUpVec(maxZ, this.originM);
      this.activeClipBox = {
        enabled: true,
        min: [Math.min(a.x, b.x), Math.min(a.y, b.y), Math.min(a.z, b.z)],
        max: [Math.max(a.x, b.x), Math.max(a.y, b.y), Math.max(a.z, b.z)],
      };
      this.dirty = true;
      return;
    }

    // Rotated 3D Section Box: 6 arbitrary world-space planes (1 primary + 5 extra)
    this.activeClipBox = undefined;
    const c = zUpToYUpVec(clip.center!, this.originM);
    const [hx, hy, hz] = clip.half!;
    const rad = (yawDeg * Math.PI) / 180;
    const cos = Math.cos(rad);
    const sin = Math.sin(rad);
    // BIM +X rotated by yawDeg around +Z -> (cos, sin, 0)_Z -> (cos, 0, -sin)_Y
    const u: [number, number, number] = [cos, 0, -sin];
    // BIM +Y rotated by yawDeg around +Z -> (-sin, cos, 0)_Z -> (-sin, 0, -cos)_Y
    const w: [number, number, number] = [-sin, 0, -cos];
    // BIM +Z -> (0, 1, 0)_Y
    const v: [number, number, number] = [0, 1, 0];

    const dotC = (n: [number, number, number]) => c.x * n[0] + c.y * n[1] + c.z * n[2];
    const mkPlane = (id: string, n: [number, number, number], h: number): SectionPlane => ({
      id,
      axis: 'down',
      position: 50,
      enabled: true,
      flipped: false,
      showGizmo: false,
      showCap: true,
      showOutlines: true,
      normal: n,
      distance: dotC(n) + h,
    });

    this.activeSectionPlane = mkPlane('box_pz', v, hz);
    this.activeExtraSectionPlanes = [
      mkPlane('box_nz', [0, -1, 0], hz),
      mkPlane('box_px', u, hx),
      mkPlane('box_nx', [-u[0], -u[1], -u[2]], hx),
      mkPlane('box_py', w, hy),
      mkPlane('box_ny', [-w[0], -w[1], -w[2]], hy),
    ];
    this.dirty = true;
  }

  orbitBy(dx: number, dy: number): void {
    if (!this.initialized) return;
    this.renderer.getCamera().orbit(dx, dy, false);
    this.markInteracting();
  }

  setDirection(dirZup: readonly [number, number, number], animate = true): void {
    const cam = this.renderer.getCamera();
    const bounds = this.getYBounds();
    // Convert Z-up direction (dx, dy, dz) -> Y-up direction (dx, dz, -dy)
    const dyVec = { x: dirZup[0], y: dirZup[2], z: -dirZup[1] };
    const len = Math.hypot(dyVec.x, dyVec.y, dyVec.z);
    if (len < 1e-6) return;
    const cx = (bounds.min.x + bounds.max.x) * 0.5;
    const cy = (bounds.min.y + bounds.max.y) * 0.5;
    const cz = (bounds.min.z + bounds.max.z) * 0.5;
    const diag = Math.max(
      2.0,
      Math.hypot(bounds.max.x - bounds.min.x, bounds.max.y - bounds.min.y, bounds.max.z - bounds.min.z)
    );
    const d = diag * 1.25;
    const ux = dyVec.x / len;
    const uy = dyVec.y / len;
    const uz = dyVec.z / len;
    const isPole = Math.abs(uy) > 0.99;
    const target = { x: cx, y: cy, z: cz };
    const pos = {
      x: cx + ux * d,
      y: cy + uy * d,
      z: cz + (isPole ? d * 0.002 : uz * d),
    };
    const upVec = isPole ? { x: 0, y: 0, z: uy > 0 ? -1 : 1 } : { x: 0, y: 1, z: 0 };
    if (animate) {
      void cam.animateToWithUp(pos, target, upVec, 300);
    } else {
      cam.setUp(upVec.x, upVec.y, upVec.z);
      cam.setTarget(target.x, target.y, target.z);
      cam.setPosition(pos.x, pos.y, pos.z);
    }
    this.dirty = true;
  }

  setProjection(isOrtho: boolean): void {
    this.renderer.getCamera().setProjectionMode(isOrtho ? 'orthographic' : 'perspective');
    this.dirty = true;
  }

  private getVisibleYBounds(): { min: { x: number; y: number; z: number }; max: { x: number; y: number; z: number } } {
    let minX = Infinity, minY = Infinity, minZ = Infinity;
    let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    let count = 0;
    for (const [id, bb] of this.idToEntityBBoxZ.entries()) {
      if (this.hiddenIds.has(id)) continue;
      if (this.isolatedIds && !this.isolatedIds.has(id)) continue;
      const a = zUpToYUpVec(bb.min, this.originM);
      const b = zUpToYUpVec(bb.max, this.originM);
      minX = Math.min(minX, a.x, b.x);
      minY = Math.min(minY, a.y, b.y);
      minZ = Math.min(minZ, a.z, b.z);
      maxX = Math.max(maxX, a.x, b.x);
      maxY = Math.max(maxY, a.y, b.y);
      maxZ = Math.max(maxZ, a.z, b.z);
      count++;
    }
    if (count === 0) return this.getYBounds();
    return {
      min: { x: minX, y: minY, z: minZ },
      max: { x: maxX, y: maxY, z: maxZ },
    };
  }

  setPreset(preset: string, animate = true): void {
    const cam = this.renderer.getCamera();
    if (preset === 'fit') {
      const vb = this.getVisibleYBounds();
      void cam.frameBounds(vb.min, vb.max, animate ? 280 : 0, 1.15);
      this.dirty = true;
      return;
    }

    const bounds = this.getYBounds();
    const cx = (bounds.min.x + bounds.max.x) * 0.5;
    const cy = (bounds.min.y + bounds.max.y) * 0.5;
    const cz = (bounds.min.z + bounds.max.z) * 0.5;
    const diag = Math.max(
      2.0,
      Math.hypot(bounds.max.x - bounds.min.x, bounds.max.y - bounds.min.y, bounds.max.z - bounds.min.z)
    );
    const d = diag * 1.25;

    if (preset === 'iso') {
      const target = { x: cx, y: cy, z: cz };
      const pos = { x: cx + d * 0.72, y: cy + d * 0.58, z: cz + d * 0.72 };
      if (animate) {
        void cam.animateTo(pos, target, 320);
      } else {
        cam.setUp(0, 1, 0);
        cam.setTarget(target.x, target.y, target.z);
        cam.setPosition(pos.x, pos.y, pos.z);
      }
      this.dirty = true;
      return;
    }

    const mapped = preset as 'top' | 'bottom' | 'front' | 'back' | 'left' | 'right';
    if (['top', 'bottom', 'front', 'back', 'left', 'right'].includes(mapped)) {
      cam.setPresetView(mapped, bounds);
      this.dirty = true;
    }
  }

  focusPoint(ptZup: [number, number, number], radius = 2.4): void {
    const cam = this.renderer.getCamera();
    const t = zUpToYUpVec(ptZup, this.originM);
    const curPos = cam.getPosition();
    const curTgt = cam.getTarget();
    let dx = curPos.x - curTgt.x;
    let dy = curPos.y - curTgt.y;
    let dz = curPos.z - curTgt.z;
    const len = Math.hypot(dx, dy, dz);
    if (len < 1e-4) {
      dx = 0.72; dy = 0.58; dz = 0.72;
    } else {
      dx /= len; dy /= len; dz /= len;
    }
    const dist = Math.max(1.2, radius * 2.2);
    void cam.animateTo({ x: t.x + dx * dist, y: t.y + dy * dist, z: t.z + dz * dist }, t, 340);
    this.dirty = true;
  }

  focusElement(syncKey: string): void {
    const id = this.syncKeyToId.get(syncKey);
    if (id === undefined) return;
    const bb = this.idToEntityBBoxZ.get(id);
    if (!bb) return;
    const a = zUpToYUpVec(bb.min, this.originM);
    const b = zUpToYUpVec(bb.max, this.originM);
    const min = { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), z: Math.min(a.z, b.z) };
    const max = { x: Math.max(a.x, b.x), y: Math.max(a.y, b.y), z: Math.max(a.z, b.z) };
    void this.renderer.getCamera().frameBounds(min, max, 340, 1.5);
    this.dirty = true;
  }

  resize(): void {
    if (!this.initialized) return;
    const w = Math.max(1, this.mountEl.clientWidth);
    const h = Math.max(1, this.mountEl.clientHeight);
    this.renderer.resize(w, h);
    this.dirty = true;
  }

  private syncViewCube(): void {
    const cam = this.renderer.getCamera();
    const pos = cam.getPosition();
    const tgt = cam.getTarget();
    const up = cam.getUp();
    // Convert camera Y-up vectors back to BIM Z-up: (x, y, z)_Y -> (x, -z, y)_Z
    const bx = pos.x - tgt.x;
    const by = -(pos.z - tgt.z);
    const bz = pos.y - tgt.y;
    const bl = Math.hypot(bx, by, bz) || 1;
    const B = [bx / bl, by / bl, bz / bl];

    const uRaw = [up.x, -up.z, up.y];
    // R = normalize(uRaw x B)
    let rx = uRaw[1] * B[2] - uRaw[2] * B[1];
    let ry = uRaw[2] * B[0] - uRaw[0] * B[2];
    let rz = uRaw[0] * B[1] - uRaw[1] * B[0];
    const rl = Math.hypot(rx, ry, rz) || 1;
    rx /= rl; ry /= rl; rz /= rl;

    // U = B x R
    const ux = B[1] * rz - B[2] * ry;
    const uy = B[2] * rx - B[0] * rz;
    const uz = B[0] * ry - B[1] * rx;
    this.hooks.onUpdateViewCube(rx, ry, rz, ux, uy, uz, B[0], B[1], B[2]);
  }

  private renderNow(): void {
    if (!this.initialized || this.destroyed || !this.renderer.isReady()) return;
    const st = this.hooks.getState();
    const isLight = this.hooks.isLightTheme();
    const clearColor: [number, number, number, number] = isLight
      ? [0.961, 0.965, 0.973, 1.0]
      : [0.031, 0.035, 0.039, 1.0];

    const opts: RenderOptions = {
      clearColor,
      enableFrustumCulling: true,
      hiddenIds: this.hiddenIds.size > 0 ? this.hiddenIds : undefined,
      isolatedIds: this.isolatedIds,
      selectedId: this.selectedId,
      selectedIds: this.selectedIds,
      ghostExceptIds: this.ghostExceptIds,
      ghostAlpha: this.ghostAlpha,
      emphasizeOverrides: this.emphasizeOverrides,
      clipBox: this.activeClipBox,
      sectionPlane: this.activeSectionPlane,
      extraSectionPlanes: this.activeExtraSectionPlanes,
      isInteracting: this.isInteracting,
      sunShadows: {
        enabled: true,
        sunAngleDeg: 1.4,
      },
      visualEnhancement: {
        enabled: true,
        contactShading: {
          quality: 'high',
          intensity: isLight ? 0.65 : 0.78,
          radius: 1.15,
        },
        separationLines: {
          enabled: st.showEdges,
          quality: 'high',
          intensity: isLight ? 0.52 : 0.48,
          radius: 1.0,
        },
      },
    };
    this.renderer.render(opts);
    this.syncViewCube();
    this.hooks.onAfterRender?.();
  }

  private startLoop(): void {
    this.lastFrameMs = performance.now();
    const tick = (now: number) => {
      if (this.destroyed) return;
      this.rafId = window.requestAnimationFrame(tick);
      // Camera.update() expects elapsed time in MILLISECONDS (inertiaStep uses 16.67ms frames)
      const dtMs = Math.min(100, Math.max(1, now - this.lastFrameMs));
      this.lastFrameMs = now;
      const animating = this.renderer.getCamera().update(dtMs);
      if (animating || this.dirty || this.renderer.consumeRenderRequest()) {
        this.dirty = false;
        this.renderNow();
      }
    };
    this.rafId = window.requestAnimationFrame(tick);
  }

  exportPngDataUrl(): string {
    this.renderNow();
    return this.canvas.toDataURL('image/png');
  }

  async setScene(
    scenePayload: Record<string, unknown>,
    opts: { preserveCamera?: boolean; binApiUrl?: string } = {}
  ): Promise<void> {
    const baseUrl = opts.binApiUrl || '/api/scene.bin';
    const sep = baseUrl.includes('?') ? '&' : '?';
    const url = `${baseUrl}${sep}yup=1`;
    await this.loadFromBinaryUrl(url, scenePayload, { preserveCamera: opts.preserveCamera });
  }

  destroy(): void {
    this.destroyed = true;
    if (this.rafId !== null) {
      window.cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    if (this.interactTimer !== null) {
      window.clearTimeout(this.interactTimer);
      this.interactTimer = null;
    }
    this.renderer.destroy();
  }
}

export async function createWebGPUViewer(mountEl: HTMLElement, hooks: HostHooks): Promise<BimpipeWebGPUViewer | null> {
  const viewer = new BimpipeWebGPUViewer(mountEl, hooks);
  const ok = await viewer.init();
  if (!ok) {
    viewer.destroy();
    return null;
  }
  return viewer;
}
