/**
 * Local zero-CDN Three.js + OrbitControls ESM bundle for bimmux-view & Cockpit.
 * Eliminates runtime fetches to cdn.jsdelivr.net for 100% air-gapped 3D rendering.
 */
import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';

if (typeof window !== 'undefined') {
  (window as unknown as Record<string, unknown>).__BIMMUX_THREE__ = {
    THREE,
    OrbitControls,
  };
}

export { THREE, OrbitControls };
export default THREE;
