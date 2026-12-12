import * as THREE from 'three';

import type { SurfaceType } from '../protocol/types';
import {
  CHUNK_TILES,
  ClientWorld,
  HEIGHT_STEP_M,
  TILE_SIZE_M,
  WORLD_TILES,
} from './clientWorld';

/** Typed geometry buffers generated for a single 32x32 terrain chunk. */
export interface ChunkGeometryData {
  positions: Float32Array;
  normals: Float32Array;
  colors: Float32Array;
  indices: Uint32Array;
}

const VERTS_PER_TILE = 4;
const INDICES_PER_TILE = 6;
const CHUNK_TILE_COUNT = CHUNK_TILES * CHUNK_TILES;
const CHUNK_VERTEX_BUFFER_COUNT = CHUNK_TILE_COUNT * VERTS_PER_TILE;
const CHUNK_INDEX_BUFFER_COUNT = CHUNK_TILE_COUNT * INDICES_PER_TILE;

const GRASS_RGB: readonly [number, number, number] = [0.24, 0.48, 0.19];
const DIRT_RGB: readonly [number, number, number] = [0.46, 0.31, 0.19];
const ROCK_RGB: readonly [number, number, number] = [0.43, 0.44, 0.47];
const CLIFF_RGB: readonly [number, number, number] = [0.41, 0.40, 0.42];

const STEEP_SLOPE_START_STEPS = 6;
const STEEP_SLOPE_RANGE_STEPS = 6;

function baseColorForSurface(surface: SurfaceType): readonly [number, number, number] {
  switch (surface) {
    case 'Grass':
      return GRASS_RGB;
    case 'Dirt':
      return DIRT_RGB;
    case 'Rock':
      return ROCK_RGB;
  }
}

/** Deterministic subtle per-tile brightness offset in `[-0.025, +0.025]`. */
function tileColorJitter(tx: number, tz: number): number {
  let hash = (tx * 374761393 + tz * 668265263) | 0;
  hash = (hash ^ (hash >>> 13)) * 1274126177;
  hash = hash ^ (hash >>> 16);
  const unit = (hash & 0xff) / 255;
  return (unit - 0.5) * 0.05;
}

function clampColor(value: number): number {
  return Math.min(1, Math.max(0, value));
}

function computeTileColor(
  tx: number,
  tz: number,
  surface: SurfaceType,
  maxSlopeSteps: number,
): [number, number, number] {
  const base = baseColorForSurface(surface);
  let r = base[0];
  let g = base[1];
  let b = base[2];

  if (surface !== 'Rock' && maxSlopeSteps > STEEP_SLOPE_START_STEPS) {
    const rawRatio = Math.min(
      (maxSlopeSteps - STEEP_SLOPE_START_STEPS) / STEEP_SLOPE_RANGE_STEPS,
      1,
    );
    const blend = rawRatio * (surface === 'Grass' ? 0.85 : 0.65);
    r = r + (CLIFF_RGB[0] - r) * blend;
    g = g + (CLIFF_RGB[1] - g) * blend;
    b = b + (CLIFF_RGB[2] - b) * blend;
  }

  const jitter = tileColorJitter(tx, tz);
  return [
    clampColor(r + jitter),
    clampColor(g + jitter),
    clampColor(b + jitter),
  ];
}

function computeVertexNormal(
  world: ClientWorld,
  vx: number,
  vz: number,
  centerStep: number,
): [number, number, number] {
  const hLeft = world.getSoilHeight(vx - 1, vz) ?? centerStep;
  const hRight = world.getSoilHeight(vx + 1, vz) ?? centerStep;
  const hUp = world.getSoilHeight(vx, vz - 1) ?? centerStep;
  const hDown = world.getSoilHeight(vx, vz + 1) ?? centerStep;

  const spanX =
    ((vx > 0 && world.getSoilHeight(vx - 1, vz) !== null ? 1 : 0) +
      (vx < WORLD_TILES && world.getSoilHeight(vx + 1, vz) !== null ? 1 : 0)) *
    TILE_SIZE_M;
  const spanZ =
    ((vz > 0 && world.getSoilHeight(vx, vz - 1) !== null ? 1 : 0) +
      (vz < WORLD_TILES && world.getSoilHeight(vx, vz + 1) !== null ? 1 : 0)) *
    TILE_SIZE_M;

  const nx = spanX > 0 ? ((hLeft - hRight) * HEIGHT_STEP_M) / spanX : 0;
  const ny = 1.0;
  const nz = spanZ > 0 ? ((hUp - hDown) * HEIGHT_STEP_M) / spanZ : 0;
  const invLen = 1 / Math.hypot(nx, ny, nz);
  return [nx * invLen, ny * invLen, nz * invLen];
}

/**
 * Builds typed `Float32Array`/`Uint32Array` mesh buffers for chunk `(cx, cz)`.
 *
 * Uses shortest-diagonal-height-difference triangulation per `1m x 1m` tile
 * and computes normals directly from the shared `ClientWorld` grid so chunk
 * borders match seamlessly.
 */
export function buildChunkBuffers(
  world: ClientWorld,
  cx: number,
  cz: number,
): ChunkGeometryData {
  if (!world.isChunkLoaded(cx, cz)) {
    throw new Error(`Cannot build mesh for unloaded chunk (${cx}, ${cz})`);
  }

  const positions = new Float32Array(CHUNK_VERTEX_BUFFER_COUNT * 3);
  const normals = new Float32Array(CHUNK_VERTEX_BUFFER_COUNT * 3);
  const colors = new Float32Array(CHUNK_VERTEX_BUFFER_COUNT * 3);
  const indices = new Uint32Array(CHUNK_INDEX_BUFFER_COUNT);

  const baseX = cx * CHUNK_TILES;
  const baseZ = cz * CHUNK_TILES;

  let vertIdx = 0;
  let idxOffset = 0;

  for (let lz = 0; lz < CHUNK_TILES; lz += 1) {
    const tz = baseZ + lz;
    for (let lx = 0; lx < CHUNK_TILES; lx += 1) {
      const tx = baseX + lx;

      const h00 = world.getSoilHeight(tx, tz);
      const h10 = world.getSoilHeight(tx + 1, tz);
      const h01 = world.getSoilHeight(tx, tz + 1);
      const h11 = world.getSoilHeight(tx + 1, tz + 1);
      const surface = world.getTileSurface(tx, tz);

      if (
        h00 === null ||
        h10 === null ||
        h01 === null ||
        h11 === null ||
        surface === null
      ) {
        throw new Error(`Missing vertex or surface data in chunk (${cx}, ${cz}) at tile (${tx}, ${tz})`);
      }

      const maxSlopeSteps = Math.max(
        Math.abs(h00 - h10),
        Math.abs(h01 - h11),
        Math.abs(h00 - h01),
        Math.abs(h10 - h11),
        Math.abs(h00 - h11),
        Math.abs(h10 - h01),
      );
      const [cr, cg, cb] = computeTileColor(tx, tz, surface, maxSlopeSteps);

      const n00 = computeVertexNormal(world, tx, tz, h00);
      const n10 = computeVertexNormal(world, tx + 1, tz, h10);
      const n01 = computeVertexNormal(world, tx, tz + 1, h01);
      const n11 = computeVertexNormal(world, tx + 1, tz + 1, h11);

      const corners: [number, number, number, readonly [number, number, number]][] = [
        [tx * TILE_SIZE_M, h00 * HEIGHT_STEP_M, tz * TILE_SIZE_M, n00],
        [(tx + 1) * TILE_SIZE_M, h10 * HEIGHT_STEP_M, tz * TILE_SIZE_M, n10],
        [tx * TILE_SIZE_M, h01 * HEIGHT_STEP_M, (tz + 1) * TILE_SIZE_M, n01],
        [(tx + 1) * TILE_SIZE_M, h11 * HEIGHT_STEP_M, (tz + 1) * TILE_SIZE_M, n11],
      ];

      const baseVertex = vertIdx;
      for (const [px, py, pz, normal] of corners) {
        const offset = vertIdx * 3;
        positions[offset] = px;
        positions[offset + 1] = py;
        positions[offset + 2] = pz;

        normals[offset] = normal[0];
        normals[offset + 1] = normal[1];
        normals[offset + 2] = normal[2];

        colors[offset] = cr;
        colors[offset + 1] = cg;
        colors[offset + 2] = cb;

        vertIdx += 1;
      }

      const diagA = Math.abs(h00 - h11);
      const diagB = Math.abs(h10 - h01);

      if (diagA <= diagB) {
        // Split along v00 <-> v11 diagonal with counter-clockwise upward winding
        indices[idxOffset] = baseVertex;
        indices[idxOffset + 1] = baseVertex + 2;
        indices[idxOffset + 2] = baseVertex + 3;
        indices[idxOffset + 3] = baseVertex;
        indices[idxOffset + 4] = baseVertex + 3;
        indices[idxOffset + 5] = baseVertex + 1;
      } else {
        // Split along v10 <-> v01 diagonal with counter-clockwise upward winding
        indices[idxOffset] = baseVertex;
        indices[idxOffset + 1] = baseVertex + 2;
        indices[idxOffset + 2] = baseVertex + 1;
        indices[idxOffset + 3] = baseVertex + 1;
        indices[idxOffset + 4] = baseVertex + 2;
        indices[idxOffset + 5] = baseVertex + 3;
      }
      idxOffset += INDICES_PER_TILE;
    }
  }

  return { positions, normals, colors, indices };
}

function chunkKey(cx: number, cz: number): string {
  return `${cx},${cz}`;
}

function parseChunkKey(key: string): [number, number] {
  const comma = key.indexOf(',');
  return [Number(key.slice(0, comma)), Number(key.slice(comma + 1))];
}

/** Manages Three.js `Mesh` instances and dirty-chunk rebuild throttling. */
export class ChunkMeshManager {
  private readonly dirtyChunks = new Set<string>();
  private readonly meshes = new Map<string, THREE.Mesh>();
  private readonly material: THREE.Material;
  private readonly ownsMaterial: boolean;

  constructor(material?: THREE.Material) {
    if (material) {
      this.material = material;
      this.ownsMaterial = false;
    } else {
      this.material = new THREE.MeshStandardMaterial({
        vertexColors: true,
        roughness: 0.92,
        metalness: 0.04,
      });
      this.ownsMaterial = true;
    }
  }

  /** Number of chunks queued for rebuild. */
  get dirtyCount(): number {
    return this.dirtyChunks.size;
  }

  /** Queues chunk `(cx, cz)` for geometry rebuild. */
  markDirty(cx: number, cz: number): void {
    this.dirtyChunks.add(chunkKey(cx, cz));
  }

  /** Rebuilds up to `maxPerFrame` loaded dirty chunks and returns how many were rebuilt. */
  rebuildDirtyChunks(world: ClientWorld, maxPerFrame = 4): number {
    if (maxPerFrame <= 0 || this.dirtyChunks.size === 0) {
      return 0;
    }

    let rebuilt = 0;
    const keys = Array.from(this.dirtyChunks);

    for (const key of keys) {
      if (rebuilt >= maxPerFrame) {
        break;
      }
      const [cx, cz] = parseChunkKey(key);
      if (!world.isChunkLoaded(cx, cz)) {
        continue;
      }

      const data = buildChunkBuffers(world, cx, cz);
      const geometry = new THREE.BufferGeometry();
      geometry.setAttribute('position', new THREE.BufferAttribute(data.positions, 3));
      geometry.setAttribute('normal', new THREE.BufferAttribute(data.normals, 3));
      geometry.setAttribute('color', new THREE.BufferAttribute(data.colors, 3));
      geometry.setIndex(new THREE.BufferAttribute(data.indices, 1));
      geometry.computeBoundingSphere();

      const existing = this.meshes.get(key);
      if (existing) {
        existing.geometry.dispose();
        existing.geometry = geometry;
      } else {
        const mesh = new THREE.Mesh(geometry, this.material);
        mesh.name = `chunk_${cx}_${cz}`;
        mesh.receiveShadow = true;
        this.meshes.set(key, mesh);
      }

      this.dirtyChunks.delete(key);
      rebuilt += 1;
    }

    return rebuilt;
  }

  /** Returns the Three.js mesh for chunk `(cx, cz)` if built. */
  getChunkMesh(cx: number, cz: number): THREE.Mesh | undefined {
    return this.meshes.get(chunkKey(cx, cz));
  }

  /** Returns all built chunk meshes. */
  getMeshes(): THREE.Mesh[] {
    return Array.from(this.meshes.values());
  }

  /** Disposes all managed chunk geometries (and the default material if owned). */
  dispose(): void {
    for (const mesh of this.meshes.values()) {
      mesh.geometry.dispose();
    }
    this.meshes.clear();
    this.dirtyChunks.clear();
    if (this.ownsMaterial) {
      this.material.dispose();
    }
  }
}
