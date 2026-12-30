/**
 * BimmuxWebGPUViewer — Zero-copy BPV1 -> @ifc-lite/renderer/core WebGPU bridge.
 *
 * MIT-licensed host wrapper consuming `@ifc-lite/renderer/core` (MPL-2.0 npm dependency)
 * cleanly across the package boundary without copying upstream source files.
 */

import { Renderer, FederationRegistry, type RenderOptions, type ClipBox, type SectionPlane } from '@ifc-lite/renderer/core';
import type { MeshData } from '@ifc-lite/geometry';

export interface SourceBpvInput {
  sourceId: string;
  bpvBuffer: ArrayBuffer;
}

export interface HostVisualResult {
  rgb: [number, number, number];
  opacity: number;
  emissive?: [number, number, number] | null;
}

export interface SnapHitZup {
  pointZup: [number, number, number];
  screenX: number;
  screenY: number;
  snapType: 'vertex' | 'midpoint' | 'edge' | 'face';
  syncKey: string | null;
}

export interface CameraStateZup {
  pos: [number, number, number];
  target: [number, number, number];
  up: [number, number, number];
  ortho: boolean;
  /** Half-height of the orthographic frustum, metres. */
  orthoSize?: number;
}

export interface SubpartHit {
  syncKey: string;
  subpartId: string;
  partIndex: number;
}

export interface HostHooks {
  getState: () => {
    mode: string;
    xray: boolean;
    showEdges: boolean;
    showPlan2d?: boolean;
    isOrtho?: boolean;
    monochrome?: boolean;
    sun?: { azimuthDeg: number; elevationDeg: number; shadows: boolean };
    lensFocus?: string | null;
    measureMode?: boolean;
    isolated?: boolean;
    isolatedKeys?: Set<string> | null;
    hiddenSources?: Set<string>;
    ghostSources?: Set<string>;
    isolatedSourceId?: string | null;
    hostHighlightKeys?: Set<string> | null;
    hostHighlightSubpartIds?: Set<string> | null;
    hostHighlightColor?: [number, number, number, number] | null;
    hostGhostRest?: boolean;
    hostColorOverrides?: Map<string, [number, number, number, number]> | null;
    selectedKey: string | null;
    selectedKeys?: Set<string>;
    selectedSubpart?: { parentSyncKey: string; subpartId: string; partIndex?: number } | null;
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
      mode?: 'box' | 'plane';
      plane?: {
        axis: 'x' | 'y' | 'z';
        position: number;
        flipped: boolean;
      };
      boundsMin?: [number, number, number];
      boundsMax?: [number, number, number];
      center?: [number, number, number];
      half?: [number, number, number];
      yawDeg?: number;
      min: [number, number, number];
      max: [number, number, number];
    };
  };
  isLightTheme: () => boolean;
  isElementVisible: (el: Record<string, unknown>) => boolean;
  getActiveIsolatedKeys?: () => Set<string> | null;
  resolveElementVisual: (el: Record<string, unknown>, role: string) => HostVisualResult;
  /** Monochrome look of one mesh part (plaster or frosted glass). */
  clayFinish?: (el: Record<string, unknown>, role: string, meshPart: { mixed: boolean } | null, opacity: number) => HostVisualResult;
  /** Flips inside-out closed shells in place; returns how many were flipped. */
  orientMeshOutward?: (positions: Float32Array, indices: Uint32Array, normals: Float32Array) => number;
  onSelectElement: (
    syncKey: string | null,
    modifiers?: { ctrlKey: boolean; shiftKey: boolean; metaKey: boolean },
    subpartHit?: SubpartHit | null
  ) => void;
  onContextMenu?: (syncKey: string | null, clientX: number, clientY: number, pointZup: [number, number, number] | null) => void;
  onMeasureHover?: (hit: SnapHitZup | null) => void;
  onMeasureClick?: (hit: SnapHitZup | null) => void;
  onAfterRender?: () => void;
  /** The restored camera uses the other projection; the host owns that switch. */
  onProjectionChange?: (isOrtho: boolean) => void;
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
  raw_sync_key?: string;
  source_id?: string;
  source_label?: string;
  source_discipline?: string;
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
  outwardOriented: boolean;
  originM: [number, number, number];
  bboxMinM: [number, number, number];
  bboxMaxM: [number, number, number];
  meta: {
    entities: BpvEntityMeta[];
    stats?: { elements: number; meshes: number; vertices: number; triangles: number };
  };
  meshes: MeshData[];
  /** Per mesh, 1 where the part is an insulation sleeve. */
  sleeves: Uint8Array;
  /** Per mesh, BPV1 role_flags (0=solid, 1=insulation, 2=connector). */
  roles: Uint8Array;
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

const ROLE_INSULATION = 1;

/** Plaster reads matte; the glass keeps a little sheen. */
const CLAY_MATERIAL = { metallic: 0, roughness: 1 };
const CLAY_GLASS_MATERIAL = { metallic: 0, roughness: 0.55 };
/** The renderer shades anything translucent as glass; insulation must not mirror the sky. */
const INSULATION_MATERIAL = { metallic: 0, roughness: 1 };

function inferMaterialFinish(ent: BpvEntityMeta, opacity: number, isMixed = false): { metallic: number; roughness: number } {
  const kind = (ent.kind || '').toLowerCase();
  const hay = `${ent.material || ''} ${ent.type_name || ''} ${ent.family_name || ''} ${ent.name || ''}`.toLowerCase();
  if (opacity < 0.72 || (!isMixed && /glass|glaz|стекл|витраж/.test(hay))) {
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

/** Zero-copy decode of a Rust `bimmux pack-scene --y-up` BPV1 buffer into `@ifc-lite` `MeshData[]`. */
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

  const mixedGlassIds = new Set<number>();
  for (let i = 0; i < meshCount; i++) {
    const o = descOffset + i * 44;
    const roleFlags = dv.getUint32(o + 36, true);
    if (roleFlags !== ROLE_INSULATION && dv.getFloat32(o + 32, true) < 0.72) {
      mixedGlassIds.add(dv.getUint32(o, true));
    }
  }

  const meshes: MeshData[] = new Array(meshCount);
  const sleeves = new Uint8Array(meshCount);
  const roles = new Uint8Array(meshCount);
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
    const roleFlags = dv.getUint32(o + 36, true);
    roles[i] = roleFlags & 0xff;
    sleeves[i] = roleFlags === ROLE_INSULATION ? 1 : 0;
    meshes[i] = {
      expressId,
      ifcType: ent ? `Bimmux_${ent.kind}` : undefined,
      positions: positionsAll.subarray(vOff * 3, (vOff + vCnt) * 3),
      normals: normalsAll.subarray(vOff * 3, (vOff + vCnt) * 3),
      indices: indicesAll.subarray(iOff, iOff + iCnt),
      color,
      material: sleeves[i]
        ? INSULATION_MATERIAL
        : ent
          ? inferMaterialFinish(ent, color[3], mixedGlassIds.has(expressId))
          : undefined,
    };
  }

  return {
    yUp: (flags & 4) !== 0,
    originRebased: (flags & 2) !== 0,
    outwardOriented: (flags & 8) !== 0,
    originM,
    bboxMinM,
    bboxMaxM,
    meta,
    meshes,
    sleeves,
    roles,
  };
}

export class BimmuxWebGPUViewer {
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

  private federation = new FederationRegistry();
  private sceneElementsByKey = new Map<string, Record<string, unknown>>();
  private syncKeyToId = new Map<string, number>();
  private idToSyncKey = new Map<number, string>();
  private idToSourceId = new Map<number, string>();
  private sourceIdToIds = new Map<string, Set<number>>();
  private idToEntityBBoxZ = new Map<number, { min: [number, number, number]; max: [number, number, number] }>();
  private parentSyncKeyToSubpartIds = new Map<string, number[]>();
  private subpartIdToGlobalId = new Map<string, number>();
  private globalIdToSubpart = new Map<number, SubpartHit>();
  private subpartIdToBBoxZ = new Map<string, { min: [number, number, number]; max: [number, number, number] }>();

  private hiddenSources = new Set<string>();
  private ghostSources = new Set<string>();
  private isolatedSourceId: string | null = null;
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
  private hoverPickInFlight = false;
  private loadedMeshCount = 0;

  /** The parsed scene in its own colours; monochrome uploads a recoloured shallow copy of it. */
  private source: { meshes: MeshData[]; sleeves: Uint8Array } | null = null;
  private uploadedPalette = '';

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
      if (this.pointerStart && Math.hypot(e.clientX - this.pointerStart.x, e.clientY - this.pointerStart.y) > 5) {
        this.hooks.onMeasureHover?.(null); // orbiting, not picking
      }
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

    dom.addEventListener('pointerleave', () => {
      if (this.hooks.getState().measureMode) this.hooks.onMeasureHover?.(null);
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

      const mods = { ctrlKey: e.ctrlKey, shiftKey: e.shiftKey, metaKey: e.metaKey };
      const hit = await this.renderer.pick(x, y, {
        hiddenIds: this.hiddenIds.size > 0 ? this.hiddenIds : undefined,
        isolatedIds: this.isolatedIds,
      });
      if (hit && hit.expressId) {
        const sk = this.idToSyncKey.get(hit.expressId) ?? null;
        const spHit = this.globalIdToSubpart.get(hit.expressId) ?? null;
        this.hooks.onSelectElement(sk, mods, spHit);
      } else {
        this.hooks.onSelectElement(null, mods, null);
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

  /** Throttled single-shot hover pick for viewport tooltip (returns null while dragging/interacting). */
  async pickSyncKeyAt(clientX: number, clientY: number): Promise<string | null> {
    const res = await this.pickSubpartAt(clientX, clientY);
    return res ? res.syncKey : null;
  }

  /** Pick both parent `syncKey` and optional curtain sub-part under the cursor. */
  async pickSubpartAt(
    clientX: number,
    clientY: number
  ): Promise<{ syncKey: string; subpartId: string | null; partIndex: number | null } | null> {
    if (
      !this.initialized ||
      !this.renderer.isReady() ||
      this.dragMode !== 'none' ||
      this.isInteracting ||
      this.hoverPickInFlight
    ) {
      return null;
    }
    const rect = this.canvas.getBoundingClientRect();
    const x = clientX - rect.left;
    const y = clientY - rect.top;
    if (x < 0 || y < 0 || x > rect.width || y > rect.height) return null;
    this.hoverPickInFlight = true;
    try {
      const hit = await this.renderer.pick(x, y, {
        hiddenIds: this.hiddenIds.size > 0 ? this.hiddenIds : undefined,
        isolatedIds: this.isolatedIds,
      });
      if (!hit || !hit.expressId) return null;
      const sp = this.globalIdToSubpart.get(hit.expressId);
      if (sp) {
        return { syncKey: sp.syncKey, subpartId: sp.subpartId, partIndex: sp.partIndex };
      }
      const sk = this.idToSyncKey.get(hit.expressId) ?? null;
      return sk ? { syncKey: sk, subpartId: null, partIndex: null } : null;
    } catch {
      return null;
    } finally {
      this.hoverPickInFlight = false;
    }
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
      // A triangle's centroid is not a point anyone can aim at; treat it as a plain face hit
      const snap = res.snap && String(res.snap.type) !== 'face_center' ? res.snap : null;
      const camera = this.renderer.getCamera();
      let posY = snap ? snap.position : res.intersection.point;
      let snapType: SnapHitZup['snapType'] = 'face';
      if (snap && String(snap.type) === 'vertex') {
        snapType = 'vertex';
      } else if (snap && String(snap.type) === 'edge') {
        snapType = 'edge';
        // The renderer only reports "on an edge"; ends and the middle are what people measure from
        const [a, b] = snap.metadata?.vertices ?? [];
        if (a && b) {
          const pxTo = (p: { x: number; y: number; z: number }) => {
            const s = camera.projectToScreen(p, rect.width, rect.height);
            return s ? Math.hypot(s.x - x, s.y - y) : Infinity;
          };
          const mid = { x: (a.x + b.x) * 0.5, y: (a.y + b.y) * 0.5, z: (a.z + b.z) * 0.5 };
          const end = pxTo(a) <= pxTo(b) ? a : b;
          if (pxTo(end) <= 14) {
            posY = end;
            snapType = 'vertex';
          } else if (pxTo(mid) <= 10) {
            posY = mid;
            snapType = 'midpoint';
          }
        }
      }
      const eid = snap ? snap.expressId : res.intersection.expressId;
      const proj = camera.projectToScreen(posY, rect.width, rect.height);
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

  private projectToClipZup(ptZup: readonly [number, number, number]): { x: number; y: number; z: number; w: number; isOrtho: boolean } | null {
    if (!this.initialized) return null;
    const cam = this.renderer.getCamera();
    const frame = cam.getRelativeToEyeFrame();
    if (!frame.isAvailable()) return null;
    const posY = zUpToYUpVec(ptZup, this.originM);
    const [rx, ry, rz] = frame.worldToRelative([posY.x, posY.y, posY.z]);
    if (!Number.isFinite(rx) || !Number.isFinite(ry) || !Number.isFinite(rz)) return null;
    const m = frame.getViewProjection().m;
    const x = m[0] * rx + m[4] * ry + m[8] * rz + m[12];
    const y = m[1] * rx + m[5] * ry + m[9] * rz + m[13];
    const z = m[2] * rx + m[6] * ry + m[10] * rz + m[14];
    const w = m[3] * rx + m[7] * ry + m[11] * rz + m[15];
    if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z) || !Number.isFinite(w)) {
      return null;
    }
    return { x, y, z, w, isOrtho: cam.getProjectionMode() === 'orthographic' };
  }

  projectPointZup(
    ptZup: readonly [number, number, number],
    opts?: { clipToViewport?: boolean }
  ): { x: number; y: number; visible: boolean; inFront: boolean; w: number; depth: number } {
    const fail = { x: 0, y: 0, visible: false, inFront: false, w: 0, depth: Infinity };
    if (!this.initialized) return fail;
    const rect = this.canvas.getBoundingClientRect();
    if (!(rect.width > 0 && rect.height > 0)) return fail;
    const clip = this.projectToClipZup(ptZup);
    if (!clip || clip.w <= 1e-5) return fail;

    const ndcX = clip.x / clip.w;
    const ndcY = clip.y / clip.w;
    const ndcZ = clip.z / clip.w;
    if (!Number.isFinite(ndcX) || !Number.isFinite(ndcY) || !Number.isFinite(ndcZ)) return fail;

    // Perspective uses Reverse-Z (near=1, far=0); orthographic has no eye-plane singularity
    // and uses tight scene-sphere near/far, so allow generous depth slack for gizmo handles.
    const depthOk = clip.isOrtho ? ndcZ >= -2.5 && ndcZ <= 3.5 : ndcZ >= 0 && ndcZ <= 1;
    if (!depthOk) return { x: 0, y: 0, visible: false, inFront: false, w: clip.w, depth: Infinity };

    const sx = (ndcX + 1) * 0.5 * rect.width;
    const sy = (1 - ndcY) * 0.5 * rect.height;
    const inViewport = ndcX >= -1 && ndcX <= 1 && ndcY >= -1 && ndcY <= 1;
    const clipToViewport = opts?.clipToViewport !== false;
    // Unified depth: smaller means closer to camera (Reverse-Z is inverted so negate ndcZ)
    return {
      x: sx,
      y: sy,
      visible: clipToViewport ? inViewport : true,
      inFront: true,
      w: clip.w,
      depth: -ndcZ,
    };
  }

  projectSegmentZup(
    aZup: readonly [number, number, number],
    bZup: readonly [number, number, number]
  ): { x0: number; y0: number; x1: number; y1: number; t0: number; t1: number } | null {
    if (!this.initialized) return null;
    const rect = this.canvas.getBoundingClientRect();
    if (!(rect.width > 0 && rect.height > 0)) return null;
    const ca = this.projectToClipZup(aZup);
    const cb = this.projectToClipZup(bZup);
    if (!ca || !cb) return null;

    const W_EPS = 1e-5;
    const planes: Array<[number, number]> = [
      [ca.w - W_EPS, cb.w - W_EPS],
      [ca.x + ca.w, cb.x + cb.w],
      [ca.w - ca.x, cb.w - cb.x],
      [ca.y + ca.w, cb.y + cb.w],
      [ca.w - ca.y, cb.w - cb.y],
    ];
    if (!ca.isOrtho) {
      planes.push([ca.z, cb.z], [ca.w - ca.z, cb.w - cb.z]);
    }

    let t0 = 0;
    let t1 = 1;
    for (const [da, db] of planes) {
      if (da < 0 && db < 0) return null;
      if (da < 0 || db < 0) {
        const denom = da - db;
        if (Math.abs(denom) < 1e-12) return null;
        const t = da / denom;
        if (da < 0) {
          if (t > t0) t0 = t;
        } else if (t < t1) {
          t1 = t;
        }
        if (t0 > t1) return null;
      }
    }

    const lerp = (u: number, v: number, t: number) => u + (v - u) * t;
    const w0 = lerp(ca.w, cb.w, t0);
    const w1 = lerp(ca.w, cb.w, t1);
    if (w0 <= W_EPS * 0.5 || w1 <= W_EPS * 0.5) return null;

    const nx0 = lerp(ca.x, cb.x, t0) / w0;
    const ny0 = lerp(ca.y, cb.y, t0) / w0;
    const nx1 = lerp(ca.x, cb.x, t1) / w1;
    const ny1 = lerp(ca.y, cb.y, t1) / w1;
    if (![nx0, ny0, nx1, ny1].every(Number.isFinite)) return null;

    return {
      x0: (nx0 + 1) * 0.5 * rect.width,
      y0: (1 - ny0) * 0.5 * rect.height,
      x1: (nx1 + 1) * 0.5 * rect.width,
      y1: (1 - ny1) * 0.5 * rect.height,
      t0,
      t1,
    };
  }

  projectPolygonZup(ptsZup: ReadonlyArray<readonly [number, number, number]>): Array<{ x: number; y: number }> | null {
    if (!this.initialized || ptsZup.length < 3) return null;
    const rect = this.canvas.getBoundingClientRect();
    if (!(rect.width > 0 && rect.height > 0)) return null;

    type ClipV = { x: number; y: number; z: number; w: number };
    let poly: ClipV[] = [];
    let isOrtho = false;
    for (const pt of ptsZup) {
      const c = this.projectToClipZup(pt);
      if (!c) return null;
      isOrtho = c.isOrtho;
      poly.push({ x: c.x, y: c.y, z: c.z, w: c.w });
    }

    const W_EPS = 1e-5;
    const evals: Array<(v: ClipV) => number> = [
      (v) => v.w - W_EPS,
      (v) => v.x + v.w,
      (v) => v.w - v.x,
      (v) => v.y + v.w,
      (v) => v.w - v.y,
    ];
    if (!isOrtho) {
      evals.push((v) => v.z, (v) => v.w - v.z);
    }

    for (const dist of evals) {
      if (poly.length < 3) return null;
      const next: ClipV[] = [];
      let prev = poly[poly.length - 1];
      let dp = dist(prev);
      for (const cur of poly) {
        const dc = dist(cur);
        if (dc >= 0) {
          if (dp < 0) {
            const t = dp / (dp - dc);
            next.push({
              x: prev.x + (cur.x - prev.x) * t,
              y: prev.y + (cur.y - prev.y) * t,
              z: prev.z + (cur.z - prev.z) * t,
              w: prev.w + (cur.w - prev.w) * t,
            });
          }
          next.push(cur);
        } else if (dp >= 0) {
          const t = dp / (dp - dc);
          next.push({
            x: prev.x + (cur.x - prev.x) * t,
            y: prev.y + (cur.y - prev.y) * t,
            z: prev.z + (cur.z - prev.z) * t,
            w: prev.w + (cur.w - prev.w) * t,
          });
        }
        prev = cur;
        dp = dc;
      }
      poly = next;
    }

    if (poly.length < 3) return null;
    const out: Array<{ x: number; y: number }> = [];
    for (const v of poly) {
      if (v.w <= W_EPS * 0.5) return null;
      const nx = v.x / v.w;
      const ny = v.y / v.w;
      if (!Number.isFinite(nx) || !Number.isFinite(ny)) return null;
      out.push({ x: (nx + 1) * 0.5 * rect.width, y: (1 - ny) * 0.5 * rect.height });
    }
    return out;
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
    this.loadFromBinaryBuffer(buf, scenePayload, opts);
  }

  loadFromBinaryBuffer(
    buf: ArrayBuffer,
    scenePayload: Record<string, unknown>,
    opts: { preserveCamera?: boolean } = {}
  ): void {
    this.loadFederatedBuffers([{ sourceId: 'default', bpvBuffer: buf }], scenePayload, opts);
  }

  loadFederatedBuffers(
    sources: SourceBpvInput[],
    scenePayload: Record<string, unknown>,
    opts: { preserveCamera?: boolean } = {}
  ): void {
    const parsedSources: Array<{ sourceId: string; parsed: ParsedBpv1 }> = [];
    for (const s of sources) {
      if (!s || !s.bpvBuffer || s.bpvBuffer.byteLength < 104) continue;
      parsedSources.push({ sourceId: s.sourceId || 'default', parsed: parseBpv1ToMeshData(s.bpvBuffer) });
    }
    if (parsedSources.length === 0) return;

    this.federation.clear();
    this.sceneElementsByKey.clear();
    const payloadElements = (scenePayload.elements as Array<Record<string, unknown>>) || [];
    for (const el of payloadElements) {
      if (typeof el.sync_key === 'string') {
        this.sceneElementsByKey.set(el.sync_key, el);
      }
    }

    this.syncKeyToId.clear();
    this.idToSyncKey.clear();
    this.idToSourceId.clear();
    this.sourceIdToIds.clear();
    this.idToEntityBBoxZ.clear();
    this.parentSyncKeyToSubpartIds.clear();
    this.subpartIdToGlobalId.clear();
    this.globalIdToSubpart.clear();
    this.subpartIdToBBoxZ.clear();

    // Shared f64 origin across all federated sources (first loaded source defines base frame).
    const baseOrigin = parsedSources[0].parsed.originM;
    this.originM = [baseOrigin[0], baseOrigin[1], baseOrigin[2]];

    let minX = Infinity, minY = Infinity, minZ = Infinity;
    let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    let totalMeshes = 0;

    for (const { parsed } of parsedSources) {
      totalMeshes += parsed.meshes.length;
      const bMin = parsed.bboxMinM;
      const bMax = parsed.bboxMaxM;
      const hasExtent =
        bMax[0] > bMin[0] || bMax[1] > bMin[1] || bMax[2] > bMin[2] ||
        (parsed.meta.entities && parsed.meta.entities.length > 0);
      if (hasExtent && bMin.every(Number.isFinite) && bMax.every(Number.isFinite)) {
        minX = Math.min(minX, bMin[0]);
        minY = Math.min(minY, bMin[1]);
        minZ = Math.min(minZ, bMin[2]);
        maxX = Math.max(maxX, bMax[0]);
        maxY = Math.max(maxY, bMax[1]);
        maxZ = Math.max(maxZ, bMax[2]);
      }
    }
    if (!Number.isFinite(minX)) {
      minX = 0; minY = 0; minZ = 0;
      maxX = 10; maxY = 10; maxZ = 3;
    }
    this.lastBBoxZ = {
      min: [minX, minY, minZ],
      max: [maxX, maxY, maxZ],
      center: [(minX + maxX) * 0.5, (minY + maxY) * 0.5, (minZ + maxZ) * 0.5],
      size: [maxX - minX, maxY - minY, maxZ - minZ],
    };

    const allMeshes: MeshData[] = new Array(totalMeshes);
    const allSleeves = new Uint8Array(totalMeshes);
    let cursor = 0;

    // Register all federated models first so synthetic curtain sub-part global IDs sit safely above every model's ID space.
    let highestGlobalId = 0;
    for (const { sourceId, parsed } of parsedSources) {
      let maxLocalId = 0;
      for (const ent of parsed.meta.entities || []) {
        if (ent.express_id > maxLocalId) maxLocalId = ent.express_id;
      }
      for (const m of parsed.meshes) {
        if (m.expressId > maxLocalId) maxLocalId = m.expressId;
      }
      this.federation.registerModel(sourceId, Math.max(1, maxLocalId));
      const topGlobal = this.federation.toGlobalId(sourceId, Math.max(1, maxLocalId));
      if (topGlobal > highestGlobalId) highestGlobalId = topGlobal;
    }
    let nextSubpartGlobalId = highestGlobalId + 10000;

    for (const { sourceId, parsed } of parsedSources) {
      const idSet = new Set<number>();
      this.sourceIdToIds.set(sourceId, idSet);

      // Guard: if a source BPV1 carries a different originM, align vertices to shared baseOrigin in Y-up.
      const dOx = parsed.originM[0] - baseOrigin[0];
      const dOy = parsed.originM[2] - baseOrigin[2];
      const dOz = -(parsed.originM[1] - baseOrigin[1]);
      const needsOriginShift = Math.hypot(dOx, dOy, dOz) > 1e-6;

      const localIdToSyncKey = new Map<number, string>();
      for (const ent of parsed.meta.entities || []) {
        const globalId = this.federation.toGlobalId(sourceId, ent.express_id);
        localIdToSyncKey.set(ent.express_id, ent.sync_key);
        this.syncKeyToId.set(ent.sync_key, globalId);
        this.idToSyncKey.set(globalId, ent.sync_key);
        this.idToSourceId.set(globalId, sourceId);
        idSet.add(globalId);
        this.idToEntityBBoxZ.set(globalId, ent.bbox_m);
        if (!this.sceneElementsByKey.has(ent.sync_key)) {
          this.sceneElementsByKey.set(ent.sync_key, {
            ...(ent as unknown as Record<string, unknown>),
            source_id: ent.source_id || sourceId,
          });
        }
      }

      const chunkIndexByLocalId = new Map<number, number>();
      for (let i = 0; i < parsed.meshes.length; i++) {
        const m = parsed.meshes[i];
        const baseGlobalId = this.federation.toGlobalId(sourceId, m.expressId);
        const parentSk = localIdToSyncKey.get(m.expressId) ?? this.idToSyncKey.get(baseGlobalId);
        const chunkIdx = chunkIndexByLocalId.get(m.expressId) ?? 0;
        chunkIndexByLocalId.set(m.expressId, chunkIdx + 1);

        let effectiveGlobalId = baseGlobalId;
        if (parentSk) {
          const sceneEl = this.sceneElementsByKey.get(parentSk);
          const subparts = Array.isArray(sceneEl?.curtain_subparts)
            ? (sceneEl.curtain_subparts as Array<{
                subpart_id?: string;
                part_index?: number;
                bbox_m?: { min: [number, number, number]; max: [number, number, number] };
              }>)
            : null;
          if (subparts && chunkIdx < subparts.length && typeof subparts[chunkIdx]?.subpart_id === 'string') {
            const sp = subparts[chunkIdx];
            const spId = sp.subpart_id!;
            effectiveGlobalId = nextSubpartGlobalId++;
            this.idToSyncKey.set(effectiveGlobalId, parentSk);
            this.idToSourceId.set(effectiveGlobalId, sourceId);
            this.subpartIdToGlobalId.set(spId, effectiveGlobalId);
            this.globalIdToSubpart.set(effectiveGlobalId, {
              syncKey: parentSk,
              subpartId: spId,
              partIndex: chunkIdx,
            });
            let list = this.parentSyncKeyToSubpartIds.get(parentSk);
            if (!list) {
              list = [];
              this.parentSyncKeyToSubpartIds.set(parentSk, list);
            }
            list.push(effectiveGlobalId);
            if (sp.bbox_m && Array.isArray(sp.bbox_m.min) && Array.isArray(sp.bbox_m.max)) {
              this.subpartIdToBBoxZ.set(spId, sp.bbox_m);
              this.idToEntityBBoxZ.set(effectiveGlobalId, sp.bbox_m);
            }
          }
        }

        idSet.add(effectiveGlobalId);
        this.idToSourceId.set(effectiveGlobalId, sourceId);
        let positions = m.positions;
        if (needsOriginShift) {
          positions = new Float32Array(m.positions.length);
          for (let j = 0; j < m.positions.length; j += 3) {
            positions[j] = m.positions[j] + dOx;
            positions[j + 1] = m.positions[j + 1] + dOy;
            positions[j + 2] = m.positions[j + 2] + dOz;
          }
        }
        // The renderer draws both sides but lights by vertex normal, so an inside-out solid comes out dark.
        // Skip the JS re-orientation pass when Rust BPV1 already oriented closed shells in parallel.
        if (!parsed.outwardOriented && this.hooks.orientMeshOutward) {
          this.hooks.orientMeshOutward(positions, m.indices, m.normals);
        }
        allMeshes[cursor] = {
          ...m,
          expressId: effectiveGlobalId,
          positions,
        };
        allSleeves[cursor] = parsed.sleeves[i];
        cursor++;
      }
    }

    this.source = { meshes: allMeshes, sleeves: allSleeves };
    this.loadedMeshCount = allMeshes.length;
    this.uploadMeshes();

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

  /** Instant GPU-level visibility toggle for an entire source model (no geometry rebuild). */
  setSourceVisibility(sourceId: string, visible: boolean): void {
    if (visible) {
      this.hiddenSources.delete(sourceId);
    } else {
      this.hiddenSources.add(sourceId);
    }
    this.refreshVisibility();
    this.refreshStyles();
  }

  /** Instant GPU-level 12% monochrome context ghosting for an entire source model (no rebuild). */
  setSourceGhost(sourceId: string, ghost: boolean): void {
    if (ghost) {
      this.ghostSources.add(sourceId);
    } else {
      this.ghostSources.delete(sourceId);
    }
    this.refreshStyles();
  }

  /** Instant GPU-level isolation for one source model (null clears source isolation). */
  isolateSource(sourceId: string | null): void {
    this.isolatedSourceId = sourceId || null;
    this.refreshVisibility();
    this.refreshStyles();
  }

  /** Frame camera to all entities belonging to a specific source model. */
  focusSource(sourceId: string): void {
    const ids = this.sourceIdToIds.get(sourceId);
    if (!ids || ids.size === 0) return;
    let minX = Infinity, minY = Infinity, minZ = Infinity;
    let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    let found = 0;
    for (const id of ids) {
      const bb = this.idToEntityBBoxZ.get(id);
      if (!bb) continue;
      const a = zUpToYUpVec(bb.min, this.originM);
      const b = zUpToYUpVec(bb.max, this.originM);
      minX = Math.min(minX, a.x, b.x);
      minY = Math.min(minY, a.y, b.y);
      minZ = Math.min(minZ, a.z, b.z);
      maxX = Math.max(maxX, a.x, b.x);
      maxY = Math.max(maxY, a.y, b.y);
      maxZ = Math.max(maxZ, a.z, b.z);
      found++;
    }
    if (found === 0) return;
    void this.renderer.getCamera().frameBounds(
      { x: minX, y: minY, z: minZ },
      { x: maxX, y: maxY, z: maxZ },
      340,
      1.25
    );
    this.dirty = true;
  }

  resetSourceOverrides(): void {
    this.hiddenSources.clear();
    this.ghostSources.clear();
    this.isolatedSourceId = null;
  }

  getSourceForGlobalId(globalId: number): string | null {
    return this.federation.getModelForGlobalId(globalId) ?? this.idToSourceId.get(globalId) ?? null;
  }

  /** 'color', or the clay palette of the current theme. */
  private palette(): string {
    const st = this.hooks.getState();
    if (!st.monochrome || st.mode !== 'kind' || !this.hooks.clayFinish) return 'color';
    return this.hooks.isLightTheme() ? 'clay-light' : 'clay-dark';
  }

  private uploadMeshes(): void {
    if (!this.source) return;
    this.uploadedPalette = this.palette();
    const scene = this.renderer.getScene();
    scene.clearColorOverrides();
    scene.clear();
    this.renderer.clearCaches();
    this.renderer.loadGeometry(this.uploadedPalette === 'color' ? this.source.meshes : this.clayMeshes());
    const yBounds = this.getYBounds();
    this.renderer.setModelBounds(yBounds);
    this.renderer.getCamera().setSceneBounds(yBounds);
  }

  // Colour overrides work per element, but a window or curtain wall needs opaque frames/mullions
  // and clear glass at once, so monochrome recolours the meshes themselves. Vertex data is shared, not copied.
  private clayMeshes(): MeshData[] {
    const { meshes, sleeves } = this.source!;
    // Key mixed-glazing detection by parent element syncKey (not expressId) because curtain wall
    // mullions and glass panels have distinct synthetic subpart expressIds under one parent wall.
    const hasGlass = new Set<string>();
    for (const m of meshes) {
      if (m.color[3] < 0.72) {
        const sk = this.idToSyncKey.get(m.expressId);
        if (sk) hasGlass.add(sk);
      }
    }
    return meshes.map((m, i) => {
      const sk = this.idToSyncKey.get(m.expressId) ?? '';
      const el = this.sceneElementsByKey.get(sk) ?? {};
      const role = sleeves[i] ? 'insulation' : 'solid';
      const { rgb, opacity } = this.hooks.clayFinish!(el, role, { mixed: hasGlass.has(sk) }, m.color[3]);
      return {
        ...m,
        color: [rgb[0] / 255, rgb[1] / 255, rgb[2] / 255, opacity] as [number, number, number, number],
        material: opacity < 0.72 && !sleeves[i] ? CLAY_GLASS_MATERIAL : CLAY_MATERIAL,
      };
    });
  }

  applySun(): void {
    this.dirty = true;
  }

  applyTheme(): void {
    this.refreshStyles();
    this.dirty = true;
  }

  /** Return every GPU expressId representing `syncKey` (expands curtain walls to their sub-part IDs). */
  private getAllGlobalIdsForSyncKey(sk: string): number[] {
    const subIds = this.parentSyncKeyToSubpartIds.get(sk);
    if (subIds && subIds.length > 0) return subIds;
    const id = this.syncKeyToId.get(sk);
    return id !== undefined ? [id] : [];
  }

  refreshVisibility(): void {
    const st = this.hooks.getState();
    let activeIsoKeys: Set<string> | null = null;
    if (this.hooks.getActiveIsolatedKeys) {
      activeIsoKeys = this.hooks.getActiveIsolatedKeys();
    } else if (st.isolated) {
      if (st.isolatedKeys && st.isolatedKeys.size > 0) {
        activeIsoKeys = st.isolatedKeys;
      } else if (st.selectedClashPair && st.selectedClashPair.length > 0) {
        activeIsoKeys = new Set(st.selectedClashPair.filter(Boolean));
      } else if (st.selectedKeys && st.selectedKeys.size > 0) {
        activeIsoKeys = st.selectedKeys;
      } else if (st.selectedKey) {
        activeIsoKeys = new Set([st.selectedKey]);
      }
    }

    if (activeIsoKeys && activeIsoKeys.size > 0) {
      const iso = new Set<number>();
      for (const sk of activeIsoKeys) {
        for (const id of this.getAllGlobalIdsForSyncKey(sk)) {
          iso.add(id);
        }
      }
      // Keep an empty non-null Set when isolated keys have no 3D meshes so all meshes stay hidden.
      this.isolatedIds = iso;
    } else {
      this.isolatedIds = null;
    }

    const activeHiddenSources = new Set<string>(this.hiddenSources);
    if (st.hiddenSources) {
      for (const sid of st.hiddenSources) activeHiddenSources.add(sid);
    }
    const activeIsoSource = this.isolatedSourceId ?? st.isolatedSourceId ?? null;

    const hidden = new Set<number>();
    for (const [id, sk] of this.idToSyncKey.entries()) {
      if (this.isolatedIds !== null && !this.isolatedIds.has(id)) {
        continue;
      }
      const sid = this.idToSourceId.get(id);
      if (sid && activeHiddenSources.has(sid)) {
        hidden.add(id);
        continue;
      }
      if (activeIsoSource && sid && sid !== activeIsoSource) {
        hidden.add(id);
        continue;
      }
      const el = this.sceneElementsByKey.get(sk);
      if (el && !this.hooks.isElementVisible(el)) {
        hidden.add(id);
      }
    }
    this.hiddenIds = hidden;
    this.dirty = true;
  }

  private isIdVisible(id: number): boolean {
    if (this.hiddenIds.has(id)) return false;
    if (this.isolatedIds !== null && !this.isolatedIds.has(id)) return false;
    return true;
  }

  refreshStyles(): void {
    const st = this.hooks.getState();
    if (this.palette() !== this.uploadedPalette) this.uploadMeshes();
    const pair = st.selectedClashPair;
    const device = this.renderer.getGPUDevice();
    const pipeline = this.renderer.getPipeline();
    const scene = this.renderer.getScene();

    const selSet = !pair && st.selectedKeys && st.selectedKeys.size > 0 ? st.selectedKeys : null;
    const activeSubpart = !pair && st.selectedSubpart && st.selectedSubpart.subpartId ? st.selectedSubpart : null;
    if (activeSubpart && (!selSet || selSet.size <= 1)) {
      const spId = this.subpartIdToGlobalId.get(activeSubpart.subpartId);
      this.selectedId = spId !== undefined && this.isIdVisible(spId) ? spId : null;
      this.selectedIds = undefined;
    } else if (selSet && selSet.size > 0) {
      const multiSel = new Set<number>();
      for (const sk of selSet) {
        for (const id of this.getAllGlobalIdsForSyncKey(sk)) {
          if (this.isIdVisible(id)) multiSel.add(id);
        }
      }
      if (multiSel.size === 1) {
        this.selectedId = Array.from(multiSel)[0];
        this.selectedIds = undefined;
      } else {
        this.selectedId = null;
        this.selectedIds = multiSel.size > 0 ? multiSel : undefined;
      }
    } else {
      const rawIds = !pair && st.selectedKey ? this.getAllGlobalIdsForSyncKey(st.selectedKey).filter((id) => this.isIdVisible(id)) : [];
      if (rawIds.length === 1) {
        this.selectedId = rawIds[0];
        this.selectedIds = undefined;
      } else if (rawIds.length > 1) {
        this.selectedId = null;
        this.selectedIds = new Set(rawIds);
      } else {
        this.selectedId = null;
        this.selectedIds = undefined;
      }
    }

    const activeGhostSources = new Set<string>(this.ghostSources);
    if (st.ghostSources) {
      for (const sid of st.ghostSources) activeGhostSources.add(sid);
    }
    const isIdGhostedSource = (id: number): boolean => {
      if (activeGhostSources.size === 0) return false;
      const sid = this.idToSourceId.get(id);
      return Boolean(sid && activeGhostSources.has(sid));
    };

    const overrides = new Map<number, [number, number, number, number]>();
    let ghostExcept: Set<number> | null = null;
    let emphasize = false;

    if (pair && pair.length > 0) {
      ghostExcept = new Set<number>();
      emphasize = true;
      for (const idA of this.getAllGlobalIdsForSyncKey(pair[0])) {
        ghostExcept.add(idA);
        overrides.set(idA, [234 / 255, 67 / 255, 53 / 255, 0.98]);
      }
      if (pair[1]) {
        for (const idB of this.getAllGlobalIdsForSyncKey(pair[1])) {
          ghostExcept.add(idB);
          overrides.set(idB, [245 / 255, 158 / 255, 11 / 255, 0.98]);
        }
      }
    } else if (st.hostColorOverrides && st.hostColorOverrides.size > 0) {
      emphasize = true;
      for (const [sk, rgba] of st.hostColorOverrides.entries()) {
        for (const id of this.getAllGlobalIdsForSyncKey(sk)) {
          if (!isIdGhostedSource(id)) {
            overrides.set(id, rgba);
          }
        }
      }
      if (st.hostGhostRest) {
        ghostExcept = new Set<number>(overrides.keys());
      }
    } else if (st.hostHighlightSubpartIds && st.hostHighlightSubpartIds.size > 0) {
      emphasize = true;
      const rawHc = st.hostHighlightColor || [56 / 255, 189 / 255, 248 / 255, 0.98];
      const is255 = rawHc[0] > 1 || rawHc[1] > 1 || rawHc[2] > 1;
      const hc: [number, number, number, number] = is255
        ? [rawHc[0] / 255, rawHc[1] / 255, rawHc[2] / 255, rawHc[3] > 1 ? rawHc[3] / 255 : rawHc[3]]
        : [rawHc[0], rawHc[1], rawHc[2], rawHc[3]];
      ghostExcept = st.hostGhostRest ? new Set<number>() : null;
      const multiSel = new Set<number>();
      for (const spId of st.hostHighlightSubpartIds) {
        const gid = this.subpartIdToGlobalId.get(spId);
        if (gid !== undefined) {
          overrides.set(gid, hc);
          multiSel.add(gid);
          if (ghostExcept) ghostExcept.add(gid);
        }
      }
      if (multiSel.size > 0) {
        this.selectedId = null;
        this.selectedIds = multiSel;
      }
    } else if (st.hostHighlightKeys && st.hostHighlightKeys.size > 0) {
      emphasize = true;
      const rawHc = st.hostHighlightColor || [56 / 255, 189 / 255, 248 / 255, 0.98];
      const is255 = rawHc[0] > 1 || rawHc[1] > 1 || rawHc[2] > 1;
      const hc: [number, number, number, number] = is255
        ? [rawHc[0] / 255, rawHc[1] / 255, rawHc[2] / 255, rawHc[3] > 1 ? rawHc[3] / 255 : rawHc[3]]
        : [rawHc[0], rawHc[1], rawHc[2], rawHc[3]];
      ghostExcept = st.hostGhostRest ? new Set<number>() : null;
      const multiSel = new Set<number>();
      for (const sk of st.hostHighlightKeys) {
        for (const id of this.getAllGlobalIdsForSyncKey(sk)) {
          overrides.set(id, hc);
          multiSel.add(id);
          if (ghostExcept) ghostExcept.add(id);
        }
      }
      if (multiSel.size > 0) {
        this.selectedId = null;
        this.selectedIds = multiSel;
      }
    } else if (st.mode !== 'kind') {
      const focusing = st.mode === 'lens' && st.lensFocus != null;
      if (focusing) ghostExcept = new Set<number>();
      for (const [id, sk] of this.idToSyncKey.entries()) {
        if (isIdGhostedSource(id)) continue; // ghosted source stays in native 12% monochrome ghost pass
        const el = this.sceneElementsByKey.get(sk);
        if (!el) continue;
        const vis = this.hooks.resolveElementVisual(el, 'solid');
        if (focusing) {
          if (vis.opacity < 0.2) continue; // left to the ghost pass
          ghostExcept!.add(id);
        }
        overrides.set(id, [vis.rgb[0] / 255, vis.rgb[1] / 255, vis.rgb[2] / 255, vis.opacity]);
      }
      if (st.mode === 'annotations' || st.mode === 'diff') {
        emphasize = true;
      }
    }

    // Per-source monochrome 12% context ghosting (instant GPU pass via ghostExceptIds, zero rebuild).
    if (activeGhostSources.size > 0) {
      if (ghostExcept) {
        for (const id of Array.from(ghostExcept)) {
          if (isIdGhostedSource(id) && !overrides.has(id)) {
            ghostExcept.delete(id);
          }
        }
      } else {
        ghostExcept = new Set<number>();
        for (const id of this.idToSyncKey.keys()) {
          if (!isIdGhostedSource(id)) {
            ghostExcept.add(id);
          }
        }
      }
    }

    if (st.xray && !ghostExcept) {
      ghostExcept = new Set<number>();
      if (this.selectedId !== null) ghostExcept.add(this.selectedId);
      if (this.selectedIds) for (const id of this.selectedIds) ghostExcept.add(id);
    }

    this.ghostExceptIds = ghostExcept;
    this.ghostAlpha = pair || st.lensFocus != null ? 0.10 : activeGhostSources.size > 0 ? 0.12 : 0.22;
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

    // Single Axis Section Plane mode (X / Y / Z) via native @ifc-lite SectionPlane
    if (clip.mode === 'plane' && clip.plane) {
      this.activeClipBox = undefined;
      this.activeExtraSectionPlanes = undefined;
      const ax = clip.plane.axis === 'x' ? 0 : clip.plane.axis === 'y' ? 1 : 2;
      const bmin = Array.isArray(clip.boundsMin) ? clip.boundsMin : this.lastBBoxZ.min;
      const bmax = Array.isArray(clip.boundsMax) ? clip.boundsMax : this.lastBBoxZ.max;
      const pct = Math.max(0, Math.min(100, Number.isFinite(clip.plane.position) ? clip.plane.position : 50));
      const cutM = bmin[ax] + (bmax[ax] - bmin[ax]) * (pct / 100);
      // Positive outward normal in BIM Z-up -> renderer Y-up: (nx, ny, nz)_Z -> (nx, nz, -ny)_Y.
      // Keep `normal` unflipped: @ifc-lite/renderer applies `flipped` itself in shaders,
      // clip-half-spaces, cap overlays, and GPU picker (negating both would double-flip).
      const nY: [number, number, number] =
        ax === 0 ? [1, 0, 0] : ax === 1 ? [0, 0, -1] : [0, 1, 0];
      const ptZ: [number, number, number] = [
        ax === 0 ? cutM : (bmin[0] + bmax[0]) * 0.5,
        ax === 1 ? cutM : (bmin[1] + bmax[1]) * 0.5,
        ax === 2 ? cutM : (bmin[2] + bmax[2]) * 0.5,
      ];
      const ptY = zUpToYUpVec(ptZ, this.originM);
      const distance = ptY.x * nY[0] + ptY.y * nY[1] + ptY.z * nY[2];
      const axisName: SectionPlane['axis'] = ax === 2 ? 'down' : ax === 1 ? 'front' : 'side';
      this.activeSectionPlane = {
        id: `axis_${clip.plane.axis}`,
        axis: axisName,
        position: pct,
        enabled: true,
        flipped: Boolean(clip.plane.flipped),
        showGizmo: false,
        showCap: true,
        showOutlines: true,
        normal: nY,
        distance,
      };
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

    if (preset === 'iso' || preset === 'iso_ne' || preset === 'iso_nw' || preset === 'iso_sw') {
      const target = { x: cx, y: cy, z: cz };
      // Z-up (x, y, z) -> Y-up (x, z, -y)
      const [sx, sy] =
        preset === 'iso_ne' ? [0.72, -0.72] :
        preset === 'iso_nw' ? [-0.72, -0.72] :
        preset === 'iso_sw' ? [-0.72, 0.72] :
        [0.72, 0.72];
      const pos = { x: cx + d * sx, y: cy + d * 0.58, z: cz + d * sy };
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

  focusSubpart(subpartId: string): void {
    this.focusSubparts([subpartId]);
  }

  focusSubparts(subpartIds: string[]): void {
    let minX = Infinity, minY = Infinity, minZ = Infinity;
    let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    let found = 0;
    for (const spId of subpartIds) {
      const bb = this.subpartIdToBBoxZ.get(spId);
      if (!bb) continue;
      const a = zUpToYUpVec(bb.min, this.originM);
      const b = zUpToYUpVec(bb.max, this.originM);
      minX = Math.min(minX, a.x, b.x);
      minY = Math.min(minY, a.y, b.y);
      minZ = Math.min(minZ, a.z, b.z);
      maxX = Math.max(maxX, a.x, b.x);
      maxY = Math.max(maxY, a.y, b.y);
      maxZ = Math.max(maxZ, a.z, b.z);
      found++;
    }
    if (found === 0) return;
    void this.renderer.getCamera().frameBounds(
      { x: minX, y: minY, z: minZ },
      { x: maxX, y: maxY, z: maxZ },
      340,
      1.6
    );
    this.dirty = true;
  }

  focusElement(syncKey: string): void {
    this.focusElements([syncKey]);
  }

  focusElements(syncKeys: string[]): void {
    let minX = Infinity, minY = Infinity, minZ = Infinity;
    let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    let found = 0;
    for (const sk of syncKeys) {
      const id = this.syncKeyToId.get(sk);
      if (id === undefined) continue;
      const bb = this.idToEntityBBoxZ.get(id);
      if (!bb) continue;
      const a = zUpToYUpVec(bb.min, this.originM);
      const b = zUpToYUpVec(bb.max, this.originM);
      minX = Math.min(minX, a.x, b.x);
      minY = Math.min(minY, a.y, b.y);
      minZ = Math.min(minZ, a.z, b.z);
      maxX = Math.max(maxX, a.x, b.x);
      maxY = Math.max(maxY, a.y, b.y);
      maxZ = Math.max(maxZ, a.z, b.z);
      found++;
    }
    if (found === 0) return;
    const min = { x: minX, y: minY, z: minZ };
    const max = { x: maxX, y: maxY, z: maxZ };
    void this.renderer.getCamera().frameBounds(min, max, 340, 1.35);
    this.dirty = true;
  }

  getCameraState(): CameraStateZup {
    const cam = this.renderer.getCamera();
    const p = cam.getPosition();
    const t = cam.getTarget();
    const u = cam.getUp();
    return {
      pos: yUpToZUpTuple(p, this.originM),
      target: yUpToZUpTuple(t, this.originM),
      up: [u.x, -u.z, u.y],
      ortho: Boolean(this.hooks.getState().isOrtho),
      orthoSize: cam.getOrthoSize(),
    };
  }

  setCameraState(state: CameraStateZup, animate = false): void {
    if (!state || !Array.isArray(state.pos) || !Array.isArray(state.target)) return;
    const cam = this.renderer.getCamera();
    const pos = zUpToYUpVec(state.pos, this.originM);
    const target = zUpToYUpVec(state.target, this.originM);
    const upZ = Array.isArray(state.up) && state.up.length >= 3 ? state.up : [0, 0, 1];
    const upY = { x: upZ[0], y: upZ[2], z: -upZ[1] };
    if (typeof state.ortho === 'boolean' && state.ortho !== Boolean(this.hooks.getState().isOrtho)) {
      this.hooks.onProjectionChange?.(state.ortho);
    }
    const orthoSize = Number(state.orthoSize);
    if (Number.isFinite(orthoSize) && orthoSize > 0) cam.setOrthoSize(orthoSize);
    if (animate) {
      void cam.animateToWithUp(pos, target, upY, 280);
    } else {
      cam.setUp(upY.x, upY.y, upY.z);
      cam.setTarget(target.x, target.y, target.z);
      cam.setPosition(pos.x, pos.y, pos.z);
    }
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
      ? [245 / 255, 245 / 255, 245 / 255, 1.0]
      : [13 / 255, 13 / 255, 13 / 255, 1.0];
    const clay = this.uploadedPalette !== 'color';
    const sun = st.sun ?? { azimuthDeg: 163, elevationDeg: 42, shadows: true };
    const az = (sun.azimuthDeg * Math.PI) / 180;
    const alt = (sun.elevationDeg * Math.PI) / 180;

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
      environment: {
        // Azimuth runs clockwise from north (+Y in BIM, -Z here)
        sunDirection: [Math.sin(az) * Math.cos(alt), Math.sin(alt), -Math.cos(az) * Math.cos(alt)],
        sunColor: [1, 1, 1],
        skyColor: [0.35, 0.35, 0.35],
        groundColor: [0.22, 0.22, 0.22],
        sunIntensity: clay ? 0.55 : 0.4,
      },
      sunShadows: {
        enabled: sun.shadows && !st.showPlan2d,
        sunAngleDeg: clay ? 2.4 : 1.4,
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
          // 'low' draws the thinnest line the renderer has; the radius cannot go below 1 px
          quality: clay ? 'low' : 'high',
          intensity: clay ? 0.62 : (isLight ? 0.52 : 0.48),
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
    opts: { preserveCamera?: boolean; binApiUrl?: string; bpvBuffer?: ArrayBuffer; bpvBuffers?: SourceBpvInput[] } = {}
  ): Promise<void> {
    if (opts.bpvBuffers && opts.bpvBuffers.length > 0) {
      this.loadFederatedBuffers(opts.bpvBuffers, scenePayload, { preserveCamera: opts.preserveCamera });
      return;
    }
    if (opts.bpvBuffer && opts.bpvBuffer.byteLength > 0) {
      this.loadFromBinaryBuffer(opts.bpvBuffer, scenePayload, { preserveCamera: opts.preserveCamera });
      return;
    }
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

export function parseBpv1Buffer(buffer: ArrayBuffer): ParsedBpv1 {
  return parseBpv1ToMeshData(buffer);
}

if (typeof window !== 'undefined') {
  (window as unknown as Record<string, unknown>).BimmuxBpv1 = {
    parseBpv1Buffer,
    parseBpv1ToMeshData,
  };
}

export async function createWebGPUViewer(mountEl: HTMLElement, hooks: HostHooks): Promise<BimmuxWebGPUViewer | null> {
  const viewer = new BimmuxWebGPUViewer(mountEl, hooks);
  const ok = await viewer.init();
  if (!ok) {
    viewer.destroy();
    return null;
  }
  return viewer;
}
