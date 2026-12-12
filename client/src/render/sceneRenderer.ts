import * as THREE from 'three';

import type { ChunkMeshManager } from '../world/chunkMeshBuilder';

/** Rendering quality preset tuned for hardware GPUs or software WebGL fallback. */
export type RenderPreset = 'standard' | 'lightweight';

const SOFTWARE_RENDERER_PATTERN = /swiftshader|llvmpipe|software|microsoft basic render/i;
const SKY_COLOR = 0x87b8e8;

function probeWebglRendererString(): string | undefined {
  if (typeof document === 'undefined') {
    return undefined;
  }

  try {
    const canvas = document.createElement('canvas');
    const gl =
      (canvas.getContext('webgl2') as WebGL2RenderingContext | null) ??
      (canvas.getContext('webgl') as WebGLRenderingContext | null);
    if (!gl) {
      return undefined;
    }

    let info: string | undefined;
    const debugExt = gl.getExtension('WEBGL_debug_renderer_info');
    if (debugExt) {
      const unmasked = gl.getParameter(debugExt.UNMASKED_RENDERER_WEBGL);
      if (typeof unmasked === 'string' && unmasked.length > 0) {
        info = unmasked;
      }
    }
    if (!info) {
      const rendererParam = gl.getParameter(gl.RENDERER);
      if (typeof rendererParam === 'string' && rendererParam.length > 0) {
        info = rendererParam;
      }
    }

    const loseCtx = gl.getExtension('WEBGL_lose_context');
    loseCtx?.loseContext();
    return info;
  } catch {
    return undefined;
  }
}

/**
 * Selects `'lightweight'` for known software WebGL rasterizers (SwiftShader, llvmpipe,
 * Microsoft Basic Render Driver) and `'standard'` for hardware GPUs.
 */
export function detectDefaultPreset(rendererInfo?: string): RenderPreset {
  const resolved = rendererInfo ?? probeWebglRendererString();
  if (resolved && SOFTWARE_RENDERER_PATTERN.test(resolved)) {
    return 'lightweight';
  }
  return 'standard';
}

export interface SceneRendererOptions {
  preset?: RenderPreset;
  width?: number;
  height?: number;
}

/**
 * Three.js scene, lighting, shadow/fog preset, and terrain raycast manager.
 */
export class SceneRenderer {
  private readonly scene: THREE.Scene;
  private readonly camera: THREE.PerspectiveCamera;
  private readonly renderer: THREE.WebGLRenderer;
  private readonly chunkMeshManager: ChunkMeshManager;
  private readonly terrainGroup: THREE.Group;
  private readonly sunLight: THREE.DirectionalLight;
  private readonly hemiLight: THREE.HemisphereLight;
  private readonly standardFog: THREE.FogExp2;
  private readonly standardMaterial: THREE.MeshStandardMaterial;
  private readonly lightweightMaterial: THREE.MeshLambertMaterial;
  private readonly raycaster = new THREE.Raycaster();
  private readonly ndc = new THREE.Vector2();
  private preset: RenderPreset;

  constructor(
    canvas: HTMLCanvasElement,
    chunkMeshManager: ChunkMeshManager,
    options: SceneRendererOptions = {},
  ) {
    this.chunkMeshManager = chunkMeshManager;
    this.preset = options.preset ?? detectDefaultPreset();

    const width = options.width ?? (canvas.clientWidth || 1280);
    const height = options.height ?? (canvas.clientHeight || 720);

    this.renderer = new THREE.WebGLRenderer({
      canvas,
      antialias: this.preset === 'standard',
      powerPreference: this.preset === 'standard' ? 'high-performance' : 'low-power',
    });

    this.scene = new THREE.Scene();
    this.scene.background = new THREE.Color(SKY_COLOR);

    this.camera = new THREE.PerspectiveCamera(65, Math.max(width, 1) / Math.max(height, 1), 0.1, 600);
    this.camera.rotation.order = 'YXZ';

    this.hemiLight = new THREE.HemisphereLight(0xcbe5ff, 0x4b5d3b, 0.75);
    this.scene.add(this.hemiLight);

    this.sunLight = new THREE.DirectionalLight(0xfff4de, 1.85);
    this.sunLight.position.set(160, 180, 140);
    this.sunLight.target.position.set(128, 0, 128);
    this.sunLight.shadow.mapSize.set(2048, 2048);
    this.sunLight.shadow.camera.near = 10;
    this.sunLight.shadow.camera.far = 360;
    this.sunLight.shadow.camera.left = -70;
    this.sunLight.shadow.camera.right = 70;
    this.sunLight.shadow.camera.top = 70;
    this.sunLight.shadow.camera.bottom = -70;
    this.sunLight.shadow.bias = -0.0005;
    this.scene.add(this.sunLight);
    this.scene.add(this.sunLight.target);

    this.standardFog = new THREE.FogExp2(SKY_COLOR, 0.0045);

    this.standardMaterial = new THREE.MeshStandardMaterial({
      vertexColors: true,
      roughness: 0.92,
      metalness: 0.04,
    });
    this.lightweightMaterial = new THREE.MeshLambertMaterial({
      vertexColors: true,
    });

    this.terrainGroup = new THREE.Group();
    this.terrainGroup.name = 'terrain';
    this.scene.add(this.terrainGroup);

    this.setPreset(this.preset);
    this.resize(width, height);
  }

  /** Returns the currently active render preset. */
  getPreset(): RenderPreset {
    return this.preset;
  }

  /** Applies `'standard'` (shadows + fog + HiDPI) or `'lightweight'` (fast CPU/SwiftShader) settings. */
  setPreset(preset: RenderPreset): void {
    this.preset = preset;
    const isStandard = preset === 'standard';

    this.renderer.shadowMap.enabled = isStandard;
    this.renderer.shadowMap.type = THREE.PCFSoftShadowMap;
    this.renderer.shadowMap.needsUpdate = isStandard;

    const dpr = isStandard && typeof window !== 'undefined'
      ? Math.min(window.devicePixelRatio || 1, 2)
      : 1;
    this.renderer.setPixelRatio(dpr);

    this.sunLight.castShadow = isStandard;
    this.scene.fog = isStandard ? this.standardFog : null;

    this.syncTerrainMeshes();
  }

  /** Returns the Three.js scene graph. */
  getScene(): THREE.Scene {
    return this.scene;
  }

  /** Returns the main perspective camera. */
  getCamera(): THREE.PerspectiveCamera {
    return this.camera;
  }

  /** Returns the underlying Three.js WebGL renderer. */
  getRenderer(): THREE.WebGLRenderer {
    return this.renderer;
  }

  /** Updates viewport dimensions and camera projection aspect ratio. */
  resize(width: number, height: number): void {
    const safeWidth = Math.max(1, Math.floor(width));
    const safeHeight = Math.max(1, Math.floor(height));
    this.camera.aspect = safeWidth / safeHeight;
    this.camera.updateProjectionMatrix();
    this.renderer.setSize(safeWidth, safeHeight, false);
  }

  /** Syncs terrain meshes, updates shadow focus, and renders one frame. */
  render(): void {
    this.syncTerrainMeshes();

    if (this.preset === 'standard') {
      const cx = Math.round(this.camera.position.x);
      const cz = Math.round(this.camera.position.z);
      this.sunLight.target.position.set(cx, 0, cz);
      this.sunLight.position.set(cx + 45, 90, cz + 35);
      this.sunLight.target.updateMatrixWorld();
    }

    this.renderer.render(this.scene, this.camera);
  }

  /** Raycasts from normalized device coordinates `[-1, 1]` against terrain chunk meshes. */
  raycastTerrain(ndcX: number, ndcY: number): THREE.Vector3 | null {
    this.syncTerrainMeshes();
    const meshes = this.chunkMeshManager.getMeshes();
    if (meshes.length === 0) {
      return null;
    }

    this.ndc.set(ndcX, ndcY);
    this.raycaster.setFromCamera(this.ndc, this.camera);
    const hits = this.raycaster.intersectObjects(meshes, false);
    if (hits.length === 0) {
      return null;
    }
    return hits[0].point.clone();
  }

  /** Disposes renderer resources and preset materials. */
  dispose(): void {
    this.standardMaterial.dispose();
    this.lightweightMaterial.dispose();
    this.renderer.dispose();
  }

  private syncTerrainMeshes(): void {
    const activeMaterial =
      this.preset === 'standard' ? this.standardMaterial : this.lightweightMaterial;
    const receiveShadow = this.preset === 'standard';
    const meshes = this.chunkMeshManager.getMeshes();

    for (const mesh of meshes) {
      if (mesh.parent !== this.terrainGroup) {
        this.terrainGroup.add(mesh);
      }
      if (mesh.material !== activeMaterial) {
        mesh.material = activeMaterial;
      }
      mesh.receiveShadow = receiveShadow;
    }
  }
}
