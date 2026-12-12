import type { DecodedChunk } from '../net/wsClient';
import type { ChunkCoord, CornerDeltaMsg, SurfaceType } from '../protocol/types';

export const TILE_SIZE_M = 1.0;
export const HEIGHT_STEP_M = 0.1;
export const CHUNK_TILES = 32;
export const CHUNK_VERTICES = CHUNK_TILES + 1;
export const WORLD_CHUNKS = 8;
export const WORLD_TILES = CHUNK_TILES * WORLD_CHUNKS;
export const WORLD_VERTICES = WORLD_TILES + 1;

function surfaceToByte(surface: SurfaceType): number {
  switch (surface) {
    case 'Grass':
      return 0;
    case 'Dirt':
      return 1;
    case 'Rock':
      return 2;
  }
}

function byteToSurface(value: number): SurfaceType {
  switch (value) {
    case 0:
      return 'Grass';
    case 1:
      return 'Dirt';
    case 2:
      return 'Rock';
    default:
      throw new Error(`Unexpected stored surface byte: ${value}`);
  }
}

function chunkAxesForVertex(coord: number): number[] {
  if (coord === 0) {
    return [0];
  }
  if (coord === WORLD_TILES) {
    return [WORLD_CHUNKS - 1];
  }
  if (coord % CHUNK_TILES === 0) {
    const upper = coord / CHUNK_TILES;
    return [upper - 1, upper];
  }
  return [Math.floor(coord / CHUNK_TILES)];
}

/** Local client heightmap and tile surface mirror of the authoritative server grid. */
export class ClientWorld {
  private readonly soil = new Int16Array(WORLD_VERTICES * WORLD_VERTICES);
  private readonly rock = new Int16Array(WORLD_VERTICES * WORLD_VERTICES);
  private readonly surfaces = new Uint8Array(WORLD_TILES * WORLD_TILES);
  private readonly vertexLoaded = new Uint8Array(WORLD_VERTICES * WORLD_VERTICES);
  private readonly tileLoaded = new Uint8Array(WORLD_TILES * WORLD_TILES);
  private readonly chunkLoaded = new Uint8Array(WORLD_CHUNKS * WORLD_CHUNKS);

  /** Returns `true` if chunk `(cx, cz)` has been applied via `applyChunk`. */
  isChunkLoaded(cx: number, cz: number): boolean {
    if (
      !Number.isInteger(cx) ||
      !Number.isInteger(cz) ||
      cx < 0 ||
      cx >= WORLD_CHUNKS ||
      cz < 0 ||
      cz >= WORLD_CHUNKS
    ) {
      return false;
    }
    return this.chunkLoaded[cz * WORLD_CHUNKS + cx] === 1;
  }

  /** Applies a decoded `32x32` chunk snapshot into the local world arrays. */
  applyChunk(chunk: DecodedChunk): void {
    const { cx, cz, soil, rock, surfaces } = chunk;
    if (
      !Number.isInteger(cx) ||
      !Number.isInteger(cz) ||
      cx < 0 ||
      cx >= WORLD_CHUNKS ||
      cz < 0 ||
      cz >= WORLD_CHUNKS
    ) {
      throw new Error(`Invalid chunk coordinates (${cx}, ${cz})`);
    }
    if (
      soil.length !== CHUNK_VERTICES * CHUNK_VERTICES ||
      rock.length !== CHUNK_VERTICES * CHUNK_VERTICES ||
      surfaces.length !== CHUNK_TILES * CHUNK_TILES
    ) {
      throw new Error(`Invalid chunk array sizes for chunk (${cx}, ${cz})`);
    }

    const baseX = cx * CHUNK_TILES;
    const baseZ = cz * CHUNK_TILES;

    for (let lz = 0; lz < CHUNK_VERTICES; lz += 1) {
      const gz = baseZ + lz;
      const srcRow = lz * CHUNK_VERTICES;
      const dstRow = gz * WORLD_VERTICES + baseX;
      for (let lx = 0; lx < CHUNK_VERTICES; lx += 1) {
        const dstIdx = dstRow + lx;
        this.soil[dstIdx] = soil[srcRow + lx];
        this.rock[dstIdx] = rock[srcRow + lx];
        this.vertexLoaded[dstIdx] = 1;
      }
    }

    for (let lz = 0; lz < CHUNK_TILES; lz += 1) {
      const gz = baseZ + lz;
      const srcRow = lz * CHUNK_TILES;
      const dstRow = gz * WORLD_TILES + baseX;
      for (let lx = 0; lx < CHUNK_TILES; lx += 1) {
        const dstIdx = dstRow + lx;
        this.surfaces[dstIdx] = surfaceToByte(surfaces[srcRow + lx]);
        this.tileLoaded[dstIdx] = 1;
      }
    }

    this.chunkLoaded[cz * WORLD_CHUNKS + cx] = 1;
  }

  /** Applies an authoritative vertex delta and returns all chunks sharing that vertex. */
  applyCornerDelta(delta: CornerDeltaMsg): ChunkCoord[] {
    const vx = delta.x;
    const vz = delta.z;
    if (
      Number.isInteger(vx) &&
      Number.isInteger(vz) &&
      vx >= 0 &&
      vx < WORLD_VERTICES &&
      vz >= 0 &&
      vz < WORLD_VERTICES
    ) {
      const vIdx = vz * WORLD_VERTICES + vx;
      this.soil[vIdx] = delta.new_soil;
      this.vertexLoaded[vIdx] = 1;
    }

    for (const update of delta.surface_updates) {
      if (
        Number.isInteger(update.x) &&
        Number.isInteger(update.z) &&
        update.x >= 0 &&
        update.x < WORLD_TILES &&
        update.z >= 0 &&
        update.z < WORLD_TILES
      ) {
        const tIdx = update.z * WORLD_TILES + update.x;
        this.surfaces[tIdx] = surfaceToByte(update.surface);
        this.tileLoaded[tIdx] = 1;
      }
    }

    return this.affectedChunksForVertex(vx, vz);
  }

  /** Returns vertex soil height in `HEIGHT_STEP_M` units, or `null` if out of bounds/unloaded. */
  getSoilHeight(vx: number, vz: number): number | null {
    if (
      !Number.isInteger(vx) ||
      !Number.isInteger(vz) ||
      vx < 0 ||
      vx >= WORLD_VERTICES ||
      vz < 0 ||
      vz >= WORLD_VERTICES
    ) {
      return null;
    }
    const idx = vz * WORLD_VERTICES + vx;
    if (this.vertexLoaded[idx] === 0) {
      return null;
    }
    return this.soil[idx];
  }

  /** Returns vertex rock height in `HEIGHT_STEP_M` units, or `null` if out of bounds/unloaded. */
  getRockHeight(vx: number, vz: number): number | null {
    if (
      !Number.isInteger(vx) ||
      !Number.isInteger(vz) ||
      vx < 0 ||
      vx >= WORLD_VERTICES ||
      vz < 0 ||
      vz >= WORLD_VERTICES
    ) {
      return null;
    }
    const idx = vz * WORLD_VERTICES + vx;
    if (this.vertexLoaded[idx] === 0) {
      return null;
    }
    return this.rock[idx];
  }

  /** Returns tile surface material at `(tx, tz)`, or `null` if out of bounds/unloaded. */
  getTileSurface(tx: number, tz: number): SurfaceType | null {
    if (
      !Number.isInteger(tx) ||
      !Number.isInteger(tz) ||
      tx < 0 ||
      tx >= WORLD_TILES ||
      tz < 0 ||
      tz >= WORLD_TILES
    ) {
      return null;
    }
    const idx = tz * WORLD_TILES + tx;
    if (this.tileLoaded[idx] === 0) {
      return null;
    }
    return byteToSurface(this.surfaces[idx]);
  }

  /**
   * Bilinearly interpolates world ground elevation in meters at `(x, z)`,
   * matching `WorldGrid::ground_height_m`, or `null` outside `[0, 256]` or on unloaded tiles.
   */
  getGroundHeight(x: number, z: number): number | null {
    const worldMaxM = WORLD_TILES * TILE_SIZE_M;
    if (
      !Number.isFinite(x) ||
      !Number.isFinite(z) ||
      x < 0 ||
      x > worldMaxM ||
      z < 0 ||
      z > worldMaxM
    ) {
      return null;
    }

    const gx = x / TILE_SIZE_M;
    const gz = z / TILE_SIZE_M;
    const tx = Math.min(Math.floor(gx), WORLD_TILES - 1);
    const tz = Math.min(Math.floor(gz), WORLD_TILES - 1);
    const fx = Math.min(Math.max(gx - tx, 0), 1);
    const fz = Math.min(Math.max(gz - tz, 0), 1);

    const h00 = this.getSoilHeight(tx, tz);
    const h10 = this.getSoilHeight(tx + 1, tz);
    const h01 = this.getSoilHeight(tx, tz + 1);
    const h11 = this.getSoilHeight(tx + 1, tz + 1);
    if (h00 === null || h10 === null || h01 === null || h11 === null) {
      return null;
    }

    const top = h00 * (1 - fx) + h10 * fx;
    const bottom = h01 * (1 - fx) + h11 * fx;
    const steps = top * (1 - fz) + bottom * fz;
    return steps * HEIGHT_STEP_M;
  }

  /**
   * Returns the maximum height delta (in `HEIGHT_STEP_M` units) between
   * vertex `(vx, vz)` and its loaded cardinal neighbors.
   */
  getMaxCornerSlope(vx: number, vz: number): number {
    const center = this.getSoilHeight(vx, vz);
    if (center === null) {
      return 0;
    }

    let maxDelta = 0;
    const neighbors: [number, number][] = [
      [vx - 1, vz],
      [vx + 1, vz],
      [vx, vz - 1],
      [vx, vz + 1],
    ];

    for (const [nx, nz] of neighbors) {
      const nh = this.getSoilHeight(nx, nz);
      if (nh !== null) {
        const delta = Math.abs(center - nh);
        if (delta > maxDelta) {
          maxDelta = delta;
        }
      }
    }

    return maxDelta;
  }

  /** Returns all chunk coordinates that share vertex `(vx, vz)`. */
  affectedChunksForVertex(vx: number, vz: number): ChunkCoord[] {
    if (
      !Number.isInteger(vx) ||
      !Number.isInteger(vz) ||
      vx < 0 ||
      vx >= WORLD_VERTICES ||
      vz < 0 ||
      vz >= WORLD_VERTICES
    ) {
      return [];
    }

    const cxs = chunkAxesForVertex(vx);
    const czs = chunkAxesForVertex(vz);
    const result: ChunkCoord[] = [];
    for (const cz of czs) {
      for (const cx of cxs) {
        result.push({ cx, cz });
      }
    }
    return result;
  }
}
