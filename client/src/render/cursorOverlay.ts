import * as THREE from 'three';

import type {
  ActionKind,
  ActionTarget,
  TileCoord,
  VertexCoord,
} from '../protocol/types';
import {
  ClientWorld,
  HEIGHT_STEP_M,
  TILE_SIZE_M,
  WORLD_TILES,
  WORLD_VERTICES,
} from '../world/clientWorld';

export const ACTION_REACH_M = 3.5;

const VALID_COLOR = 0x22c55e;
const BLOCKED_COLOR = 0xef4444;
const GRID_COLOR = 0xe2e8f0;
const LOCAL_GRID_RADIUS_M = 8;
const CURSOR_SPHERE_RADIUS_M = 0.11;
const TILE_OUTLINE_LIFT_M = 0.025;
const GRID_LIFT_M = 0.015;

/** Detailed target validation result under the player's cursor. */
export interface TargetInspection {
  kind: ActionKind;
  target: ActionTarget;
  corner: VertexCoord;
  tile: TileCoord;
  worldX: number;
  worldY: number;
  worldZ: number;
  distanceM: number;
  valid: boolean;
  reason: string | null;
  soilSteps: number;
  rockSteps: number;
  cornerSlope: number;
  resultingSlope: number;
}

function clampInt(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

function maxSimulatedCornerSlope(
  world: ClientWorld,
  vx: number,
  vz: number,
  candidateSoil: number,
): number {
  let maxDelta = 0;
  const neighbors: [number, number][] = [
    [vx - 1, vz],
    [vx + 1, vz],
    [vx, vz - 1],
    [vx, vz + 1],
  ];

  for (const [nx, nz] of neighbors) {
    const nh = world.getSoilHeight(nx, nz);
    if (nh !== null) {
      const delta = Math.abs(candidateSoil - nh);
      if (delta > maxDelta) {
        maxDelta = delta;
      }
    }
  }
  return maxDelta;
}

function inspectFlattenTile(
  world: ClientWorld,
  tx: number,
  tz: number,
  playerPos: { x: number; z: number },
  maxSlope: number,
): { valid: boolean; reason: string | null; resultingSlope: number } {
  const corners: VertexCoord[] = [
    { x: tx, z: tz },
    { x: tx + 1, z: tz },
    { x: tx, z: tz + 1 },
    { x: tx + 1, z: tz + 1 },
  ];

  const soils: number[] = [];
  const rocks: number[] = [];
  let closestIdx = 0;
  let closestDistSq = Number.POSITIVE_INFINITY;

  for (let i = 0; i < corners.length; i += 1) {
    const c = corners[i];
    const soil = world.getSoilHeight(c.x, c.z);
    const rock = world.getRockHeight(c.x, c.z);
    if (soil === null || rock === null) {
      return { valid: false, reason: 'Terrain chunk not loaded', resultingSlope: 0 };
    }
    soils.push(soil);
    rocks.push(rock);

    const dx = playerPos.x - c.x * TILE_SIZE_M;
    const dz = playerPos.z - c.z * TILE_SIZE_M;
    const distSq = dx * dx + dz * dz;
    if (distSq < closestDistSq) {
      closestDistSq = distSq;
      closestIdx = i;
    }
  }

  const targetHeight = soils[closestIdx];
  let bestCornerIdx = -1;
  let bestDiff = 0;

  for (let i = 0; i < corners.length; i += 1) {
    const diff = Math.abs(targetHeight - soils[i]);
    if (diff > bestDiff) {
      bestDiff = diff;
      bestCornerIdx = i;
    }
  }

  if (bestCornerIdx === -1 || bestDiff === 0) {
    return { valid: false, reason: 'Tile is already flat', resultingSlope: 0 };
  }

  const c = corners[bestCornerIdx];
  const soil = soils[bestCornerIdx];
  const rock = rocks[bestCornerIdx];
  const delta = targetHeight > soil ? 1 : -1;

  if (delta < 0 && soil <= rock) {
    return { valid: false, reason: 'Cannot dig below bedrock layer', resultingSlope: 0 };
  }

  const resultingSlope = maxSimulatedCornerSlope(world, c.x, c.z, soil + delta);
  if (resultingSlope > maxSlope) {
    return { valid: false, reason: 'Terrain slope too steep', resultingSlope };
  }

  return { valid: true, reason: null, resultingSlope };
}

/**
 * Renders the 3D terraforming corner sphere, `1m x 1m` tile highlight,
 * and toggleable terrain-hugging `1m` Wurm grid overlay.
 */
export class CursorOverlay {
  readonly group: THREE.Group;

  private readonly sphereMesh: THREE.Mesh;
  private readonly sphereMaterial: THREE.MeshBasicMaterial;
  private readonly sphereGeometry: THREE.SphereGeometry;

  private readonly tileLine: THREE.LineLoop;
  private readonly tileMaterial: THREE.LineBasicMaterial;
  private readonly tileGeometry: THREE.BufferGeometry;
  private readonly tilePositions = new Float32Array(4 * 3);

  private readonly gridLines: THREE.LineSegments;
  private readonly gridMaterial: THREE.LineBasicMaterial;
  private readonly gridGeometry: THREE.BufferGeometry;
  private readonly gridPositions: Float32Array;

  private gridVisible = false;
  private currentTarget: TargetInspection | null = null;

  constructor(scene?: THREE.Scene) {
    this.group = new THREE.Group();
    this.group.name = 'cursorOverlay';

    this.sphereGeometry = new THREE.SphereGeometry(CURSOR_SPHERE_RADIUS_M, 14, 14);
    this.sphereMaterial = new THREE.MeshBasicMaterial({
      color: VALID_COLOR,
      depthTest: true,
    });
    this.sphereMesh = new THREE.Mesh(this.sphereGeometry, this.sphereMaterial);
    this.sphereMesh.visible = false;
    this.group.add(this.sphereMesh);

    this.tileGeometry = new THREE.BufferGeometry();
    this.tileGeometry.setAttribute(
      'position',
      new THREE.BufferAttribute(this.tilePositions, 3),
    );
    this.tileMaterial = new THREE.LineBasicMaterial({
      color: VALID_COLOR,
      transparent: true,
      opacity: 0.95,
    });
    this.tileLine = new THREE.LineLoop(this.tileGeometry, this.tileMaterial);
    this.tileLine.visible = false;
    this.tileLine.frustumCulled = false;
    this.group.add(this.tileLine);

    const span = LOCAL_GRID_RADIUS_M * 2;
    const maxSegments = (span + 1) * span * 2;
    this.gridPositions = new Float32Array(maxSegments * 2 * 3);
    this.gridGeometry = new THREE.BufferGeometry();
    this.gridGeometry.setAttribute(
      'position',
      new THREE.BufferAttribute(this.gridPositions, 3),
    );
    this.gridMaterial = new THREE.LineBasicMaterial({
      color: GRID_COLOR,
      transparent: true,
      opacity: 0.35,
    });
    this.gridLines = new THREE.LineSegments(this.gridGeometry, this.gridMaterial);
    this.gridLines.visible = false;
    this.gridLines.frustumCulled = false;
    this.group.add(this.gridLines);

    if (scene) {
      scene.add(this.group);
    }
  }

  /** Returns the Three.js container group for this overlay. */
  getGroup(): THREE.Group {
    return this.group;
  }

  /** Shows or hides the local `1m` Wurm grid overlay. */
  setGridVisible(visible: boolean): void {
    this.gridVisible = visible;
    this.gridLines.visible = visible;
  }

  /** Returns whether the local `1m` Wurm grid is currently visible. */
  isGridVisible(): boolean {
    return this.gridVisible;
  }

  /** Toggles the local `1m` Wurm grid visibility and returns the new state. */
  toggleGrid(): boolean {
    this.setGridVisible(!this.gridVisible);
    return this.gridVisible;
  }

  /** Returns the latest inspected corner/tile target under the cursor. */
  getTarget(): TargetInspection | null {
    return this.currentTarget;
  }

  /**
   * Evaluates target validity (reach, bedrock, slope) from `hitPoint` and updates
   * the 3D cursor sphere, tile wireframe, and optional local `1m` grid.
   */
  update(
    world: ClientWorld,
    hitPoint: THREE.Vector3 | null,
    playerPos: { x: number; y: number; z: number },
    maxSlope: number,
    actionKind: ActionKind,
  ): TargetInspection | null {
    if (this.gridVisible) {
      const centerX = hitPoint ? Math.round(hitPoint.x) : Math.round(playerPos.x);
      const centerZ = hitPoint ? Math.round(hitPoint.z) : Math.round(playerPos.z);
      this.rebuildLocalGrid(world, centerX, centerZ);
    }

    if (!hitPoint) {
      this.hideTargetVisuals();
      this.currentTarget = null;
      return null;
    }

    const vx = clampInt(Math.round(hitPoint.x / TILE_SIZE_M), 0, WORLD_VERTICES - 1);
    const vz = clampInt(Math.round(hitPoint.z / TILE_SIZE_M), 0, WORLD_VERTICES - 1);
    const tx = clampInt(Math.floor(hitPoint.x / TILE_SIZE_M), 0, WORLD_TILES - 1);
    const tz = clampInt(Math.floor(hitPoint.z / TILE_SIZE_M), 0, WORLD_TILES - 1);

    const soilSteps = world.getSoilHeight(vx, vz);
    const rockSteps = world.getRockHeight(vx, vz);
    const h00 = world.getSoilHeight(tx, tz);
    const h10 = world.getSoilHeight(tx + 1, tz);
    const h01 = world.getSoilHeight(tx, tz + 1);
    const h11 = world.getSoilHeight(tx + 1, tz + 1);

    if (
      soilSteps === null ||
      rockSteps === null ||
      h00 === null ||
      h10 === null ||
      h01 === null ||
      h11 === null
    ) {
      this.hideTargetVisuals();
      this.currentTarget = null;
      return null;
    }

    const corner: VertexCoord = { x: vx, z: vz };
    const tile: TileCoord = { x: tx, z: tz };
    const cornerWorldX = vx * TILE_SIZE_M;
    const cornerWorldY = soilSteps * HEIGHT_STEP_M;
    const cornerWorldZ = vz * TILE_SIZE_M;
    const cornerSlope = world.getMaxCornerSlope(vx, vz);

    const target: ActionTarget =
      actionKind === 'Flatten'
        ? { kind: 'Tile', x: tx, z: tz }
        : { kind: 'Corner', x: vx, z: vz };

    const reachTargetX =
      actionKind === 'Flatten' ? (tx + 0.5) * TILE_SIZE_M : cornerWorldX;
    const reachTargetZ =
      actionKind === 'Flatten' ? (tz + 0.5) * TILE_SIZE_M : cornerWorldZ;
    const distanceM = Math.hypot(playerPos.x - reachTargetX, playerPos.z - reachTargetZ);

    let valid = true;
    let reason: string | null = null;
    let resultingSlope = cornerSlope;

    if (distanceM > ACTION_REACH_M) {
      valid = false;
      reason = 'Target is out of reach';
    } else if (actionKind === 'Dig') {
      if (soilSteps <= rockSteps) {
        valid = false;
        reason = 'Cannot dig below bedrock layer';
      } else {
        resultingSlope = maxSimulatedCornerSlope(world, vx, vz, soilSteps - 1);
        if (resultingSlope > maxSlope) {
          valid = false;
          reason = 'Terrain slope too steep';
        }
      }
    } else if (actionKind === 'Drop') {
      resultingSlope = maxSimulatedCornerSlope(world, vx, vz, soilSteps + 1);
      if (resultingSlope > maxSlope) {
        valid = false;
        reason = 'Terrain slope too steep';
      }
    } else {
      const flattenCheck = inspectFlattenTile(world, tx, tz, playerPos, maxSlope);
      valid = flattenCheck.valid;
      reason = flattenCheck.reason;
      resultingSlope = flattenCheck.resultingSlope;
    }

    const color = valid ? VALID_COLOR : BLOCKED_COLOR;
    this.sphereMaterial.color.setHex(color);
    this.tileMaterial.color.setHex(color);

    this.sphereMesh.position.set(cornerWorldX, cornerWorldY + 0.03, cornerWorldZ);
    this.sphereMesh.visible = true;

    this.tilePositions[0] = tx * TILE_SIZE_M;
    this.tilePositions[1] = h00 * HEIGHT_STEP_M + TILE_OUTLINE_LIFT_M;
    this.tilePositions[2] = tz * TILE_SIZE_M;

    this.tilePositions[3] = (tx + 1) * TILE_SIZE_M;
    this.tilePositions[4] = h10 * HEIGHT_STEP_M + TILE_OUTLINE_LIFT_M;
    this.tilePositions[5] = tz * TILE_SIZE_M;

    this.tilePositions[6] = (tx + 1) * TILE_SIZE_M;
    this.tilePositions[7] = h11 * HEIGHT_STEP_M + TILE_OUTLINE_LIFT_M;
    this.tilePositions[8] = (tz + 1) * TILE_SIZE_M;

    this.tilePositions[9] = tx * TILE_SIZE_M;
    this.tilePositions[10] = h01 * HEIGHT_STEP_M + TILE_OUTLINE_LIFT_M;
    this.tilePositions[11] = (tz + 1) * TILE_SIZE_M;

    const tileAttr = this.tileGeometry.getAttribute('position') as THREE.BufferAttribute;
    tileAttr.needsUpdate = true;
    this.tileGeometry.computeBoundingSphere();
    this.tileLine.visible = true;

    this.currentTarget = {
      kind: actionKind,
      target,
      corner,
      tile,
      worldX: cornerWorldX,
      worldY: cornerWorldY,
      worldZ: cornerWorldZ,
      distanceM,
      valid,
      reason,
      soilSteps,
      rockSteps,
      cornerSlope,
      resultingSlope,
    };

    return this.currentTarget;
  }

  /** Disposes all overlay geometries and materials and detaches from parent scene. */
  dispose(): void {
    this.sphereGeometry.dispose();
    this.sphereMaterial.dispose();
    this.tileGeometry.dispose();
    this.tileMaterial.dispose();
    this.gridGeometry.dispose();
    this.gridMaterial.dispose();
    this.group.removeFromParent();
  }

  private hideTargetVisuals(): void {
    this.sphereMesh.visible = false;
    this.tileLine.visible = false;
  }

  private rebuildLocalGrid(world: ClientWorld, centerX: number, centerZ: number): void {
    const minX = clampInt(centerX - LOCAL_GRID_RADIUS_M, 0, WORLD_TILES);
    const maxX = clampInt(centerX + LOCAL_GRID_RADIUS_M, 0, WORLD_TILES);
    const minZ = clampInt(centerZ - LOCAL_GRID_RADIUS_M, 0, WORLD_TILES);
    const maxZ = clampInt(centerZ + LOCAL_GRID_RADIUS_M, 0, WORLD_TILES);

    let floatIdx = 0;

    // Lines parallel to X axis
    for (let z = minZ; z <= maxZ; z += 1) {
      for (let x = minX; x < maxX; x += 1) {
        const h0 = world.getSoilHeight(x, z);
        const h1 = world.getSoilHeight(x + 1, z);
        if (h0 === null || h1 === null) {
          continue;
        }
        this.gridPositions[floatIdx] = x * TILE_SIZE_M;
        this.gridPositions[floatIdx + 1] = h0 * HEIGHT_STEP_M + GRID_LIFT_M;
        this.gridPositions[floatIdx + 2] = z * TILE_SIZE_M;

        this.gridPositions[floatIdx + 3] = (x + 1) * TILE_SIZE_M;
        this.gridPositions[floatIdx + 4] = h1 * HEIGHT_STEP_M + GRID_LIFT_M;
        this.gridPositions[floatIdx + 5] = z * TILE_SIZE_M;
        floatIdx += 6;
      }
    }

    // Lines parallel to Z axis
    for (let x = minX; x <= maxX; x += 1) {
      for (let z = minZ; z < maxZ; z += 1) {
        const h0 = world.getSoilHeight(x, z);
        const h1 = world.getSoilHeight(x, z + 1);
        if (h0 === null || h1 === null) {
          continue;
        }
        this.gridPositions[floatIdx] = x * TILE_SIZE_M;
        this.gridPositions[floatIdx + 1] = h0 * HEIGHT_STEP_M + GRID_LIFT_M;
        this.gridPositions[floatIdx + 2] = z * TILE_SIZE_M;

        this.gridPositions[floatIdx + 3] = x * TILE_SIZE_M;
        this.gridPositions[floatIdx + 4] = h1 * HEIGHT_STEP_M + GRID_LIFT_M;
        this.gridPositions[floatIdx + 5] = (z + 1) * TILE_SIZE_M;
        floatIdx += 6;
      }
    }

    const attr = this.gridGeometry.getAttribute('position') as THREE.BufferAttribute;
    attr.needsUpdate = true;
    this.gridGeometry.setDrawRange(0, floatIdx / 3);
    this.gridGeometry.computeBoundingSphere();
  }
}
