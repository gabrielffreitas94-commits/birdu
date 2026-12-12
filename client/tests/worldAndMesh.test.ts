import { describe, expect, it } from 'vitest';

import {
  CHUNK_TILES,
  CHUNK_VERTICES,
  ClientWorld,
  HEIGHT_STEP_M,
  WORLD_CHUNKS,
} from '../src/world/clientWorld';
import {
  ChunkMeshManager,
  buildChunkBuffers,
} from '../src/world/chunkMeshBuilder';
import {
  GameWsClient,
  decodeChunkGzip,
  type DecodedChunk,
} from '../src/net/wsClient';
import type { SurfaceType } from '../src/protocol/types';

function makeFlatChunk(
  cx: number,
  cz: number,
  soil = 20,
  rock = 10,
  surface: SurfaceType = 'Grass',
): DecodedChunk {
  return {
    cx,
    cz,
    soil: new Int16Array(CHUNK_VERTICES * CHUNK_VERTICES).fill(soil),
    rock: new Int16Array(CHUNK_VERTICES * CHUNK_VERTICES).fill(rock),
    surfaces: new Array<SurfaceType>(CHUNK_TILES * CHUNK_TILES).fill(surface),
  };
}

function surfaceToWireByte(surface: SurfaceType): number {
  switch (surface) {
    case 'Grass':
      return 0;
    case 'Dirt':
      return 1;
    case 'Rock':
      return 2;
  }
}

async function gzipChunkPayload(chunk: DecodedChunk): Promise<Uint8Array> {
  const rawLen = 2 + CHUNK_VERTICES * CHUNK_VERTICES * 4 + CHUNK_TILES * CHUNK_TILES;
  const raw = new Uint8Array(rawLen);
  const view = new DataView(raw.buffer);

  raw[0] = chunk.cx;
  raw[1] = chunk.cz;

  let offset = 2;
  for (let i = 0; i < chunk.soil.length; i += 1) {
    view.setInt16(offset, chunk.soil[i], true);
    offset += 2;
  }
  for (let i = 0; i < chunk.rock.length; i += 1) {
    view.setInt16(offset, chunk.rock[i], true);
    offset += 2;
  }
  for (let i = 0; i < chunk.surfaces.length; i += 1) {
    raw[offset] = surfaceToWireByte(chunk.surfaces[i]);
    offset += 1;
  }

  const stream = new Blob([raw])
    .stream()
    .pipeThrough(new CompressionStream('gzip'));
  const compressedBuffer = await new Response(stream).arrayBuffer();
  return new Uint8Array(compressedBuffer);
}

describe('ClientWorld', () => {
  it('computes exact bilinear ground height inside a sloped tile and returns null outside bounds', () => {
    const world = new ClientWorld();
    const chunk = makeFlatChunk(0, 0, 10, 0, 'Grass');

    // Tile (5, 7) corners
    const h00 = 10;
    const h10 = 14;
    const h01 = 18;
    const h11 = 22;
    chunk.soil[7 * CHUNK_VERTICES + 5] = h00;
    chunk.soil[7 * CHUNK_VERTICES + 6] = h10;
    chunk.soil[8 * CHUNK_VERTICES + 5] = h01;
    chunk.soil[8 * CHUNK_VERTICES + 6] = h11;
    world.applyChunk(chunk);

    // Midpoint (5.5, 7.5)
    const midExpected = ((h00 + h10 + h01 + h11) * 0.25) * HEIGHT_STEP_M;
    expect(world.getGroundHeight(5.5, 7.5)).toBeCloseTo(midExpected, 6);

    // Arbitrary fractional point (5.25, 7.75)
    const fx = 0.25;
    const fz = 0.75;
    const top = h00 * (1 - fx) + h10 * fx;
    const bottom = h01 * (1 - fx) + h11 * fx;
    const expected = (top * (1 - fz) + bottom * fz) * HEIGHT_STEP_M;
    expect(world.getGroundHeight(5.25, 7.75)).toBeCloseTo(expected, 6);

    // Out of bounds
    expect(world.getGroundHeight(-0.01, 5)).toBeNull();
    expect(world.getGroundHeight(5, -0.01)).toBeNull();
    expect(world.getGroundHeight(256.01, 5)).toBeNull();
    expect(world.getGroundHeight(5, 256.01)).toBeNull();
    expect(world.getGroundHeight(Number.NaN, 5)).toBeNull();

    // Unloaded upper-right chunk returns null at (256, 256), valid once loaded
    expect(world.getGroundHeight(256, 256)).toBeNull();
    world.applyChunk(makeFlatChunk(WORLD_CHUNKS - 1, WORLD_CHUNKS - 1, 12, 0, 'Grass'));
    expect(world.getGroundHeight(256, 256)).toBeCloseTo(12 * HEIGHT_STEP_M, 6);
  });

  it('returns all 4 affected chunks for shared border vertex (32, 32)', () => {
    const world = new ClientWorld();
    expect(world.affectedChunksForVertex(32, 32)).toEqual([
      { cx: 0, cz: 0 },
      { cx: 1, cz: 0 },
      { cx: 0, cz: 1 },
      { cx: 1, cz: 1 },
    ]);
    expect(world.affectedChunksForVertex(32, 10)).toEqual([
      { cx: 0, cz: 0 },
      { cx: 1, cz: 0 },
    ]);
    expect(world.affectedChunksForVertex(0, 0)).toEqual([{ cx: 0, cz: 0 }]);
    expect(world.affectedChunksForVertex(256, 256)).toEqual([{ cx: 7, cz: 7 }]);
    expect(world.affectedChunksForVertex(257, 0)).toEqual([]);
  });

  it('applies corner deltas and computes max cardinal slope', () => {
    const world = new ClientWorld();
    world.applyChunk(makeFlatChunk(0, 0, 20, 10, 'Grass'));

    world.applyCornerDelta({
      x: 10,
      z: 10,
      new_soil: 25,
      delta: 5,
      surface_updates: [{ x: 10, z: 10, surface: 'Dirt' }],
    });

    expect(world.getSoilHeight(10, 10)).toBe(25);
    expect(world.getRockHeight(10, 10)).toBe(10);
    expect(world.getTileSurface(10, 10)).toBe('Dirt');
    expect(world.getMaxCornerSlope(10, 10)).toBe(5);
  });
});

describe('chunkMeshBuilder', () => {
  it('builds 32x32x2 triangles with identical shared border vertices and distinct Rock/steep tinting', () => {
    const world = new ClientWorld();
    const chunk00 = makeFlatChunk(0, 0, 20, 10, 'Grass');
    const chunk10 = makeFlatChunk(1, 0, 20, 10, 'Grass');

    // Raise shared border vertex (32, 5) on both chunks as applyCornerDelta would do
    chunk00.soil[5 * CHUNK_VERTICES + 32] = 35;
    chunk10.soil[5 * CHUNK_VERTICES + 0] = 35;

    // Give chunk (0, 0) a Dirt tile at (2, 2), a Rock tile at (4, 4), and a steep Grass tile at (6, 6)
    chunk00.surfaces[2 * CHUNK_TILES + 2] = 'Dirt';
    chunk00.surfaces[4 * CHUNK_TILES + 4] = 'Rock';
    chunk00.soil[6 * CHUNK_VERTICES + 6] = 45; // Steep drop to neighbors at 20

    world.applyChunk(chunk00);
    world.applyChunk(chunk10);

    const buffers00 = buildChunkBuffers(world, 0, 0);
    const buffers10 = buildChunkBuffers(world, 1, 0);

    expect(buffers00.indices.length).toBe(CHUNK_TILES * CHUNK_TILES * 6);
    expect(buffers00.positions).toBeInstanceOf(Float32Array);
    expect(buffers00.normals).toBeInstanceOf(Float32Array);
    expect(buffers00.colors).toBeInstanceOf(Float32Array);
    expect(buffers00.indices).toBeInstanceOf(Uint32Array);

    // Collect vertex Y positions at x = 32, z = 5 from both chunks and verify exact match
    const collectYAt = (buf: ReturnType<typeof buildChunkBuffers>, targetX: number, targetZ: number): number[] => {
      const ys: number[] = [];
      for (let i = 0; i < buf.positions.length; i += 3) {
        if (Math.abs(buf.positions[i] - targetX) < 1e-5 && Math.abs(buf.positions[i + 2] - targetZ) < 1e-5) {
          ys.push(buf.positions[i + 1]);
        }
      }
      return ys;
    };

    const leftBorderYs = collectYAt(buffers00, 32, 5);
    const rightBorderYs = collectYAt(buffers10, 32, 5);
    expect(leftBorderYs.length).toBeGreaterThan(0);
    expect(rightBorderYs.length).toBeGreaterThan(0);
    for (const y of leftBorderYs) {
      expect(y).toBeCloseTo(35 * HEIGHT_STEP_M, 5);
    }
    for (const y of rightBorderYs) {
      expect(y).toBeCloseTo(35 * HEIGHT_STEP_M, 5);
    }

    // Compare tile colors for Grass (0, 0), Dirt (2, 2), Rock (4, 4), and steep Grass (6, 6)
    const tileFirstVertexColor = (tx: number, tz: number): [number, number, number] => {
      const tileIdx = tz * CHUNK_TILES + tx;
      const vertBase = tileIdx * 4 * 3;
      return [
        buffers00.colors[vertBase],
        buffers00.colors[vertBase + 1],
        buffers00.colors[vertBase + 2],
      ];
    };

    const grassColor = tileFirstVertexColor(0, 0);
    const dirtColor = tileFirstVertexColor(2, 2);
    const rockColor = tileFirstVertexColor(4, 4);
    const steepColor = tileFirstVertexColor(6, 6);

    // Grass is green-dominant, Dirt is warm brown (red > green > blue), Rock is neutral grey-slate
    expect(grassColor[1]).toBeGreaterThan(grassColor[0]);
    expect(dirtColor[0]).toBeGreaterThan(dirtColor[1]);
    expect(dirtColor[1]).toBeGreaterThan(dirtColor[2]);
    expect(Math.abs(rockColor[0] - rockColor[2])).toBeLessThan(0.1);
    expect(rockColor).not.toEqual(grassColor);
    expect(rockColor).not.toEqual(dirtColor);
    // Steep tile gets rock/cliff tinting rather than flat grass green
    expect(steepColor[1]).toBeLessThan(grassColor[1]);
  });

  it('throws when building buffers for an unloaded chunk and rebuilds dirty chunks incrementally', () => {
    const world = new ClientWorld();
    expect(() => buildChunkBuffers(world, 2, 3)).toThrow();

    world.applyChunk(makeFlatChunk(0, 0, 20, 10, 'Grass'));
    world.applyChunk(makeFlatChunk(1, 0, 20, 10, 'Dirt'));
    world.applyChunk(makeFlatChunk(0, 1, 20, 10, 'Rock'));

    const manager = new ChunkMeshManager();
    manager.markDirty(0, 0);
    manager.markDirty(1, 0);
    manager.markDirty(0, 1);

    const firstPass = manager.rebuildDirtyChunks(world, 2);
    expect(firstPass).toBe(2);
    expect(manager.dirtyCount).toBe(1);

    const secondPass = manager.rebuildDirtyChunks(world, 2);
    expect(secondPass).toBe(1);
    expect(manager.dirtyCount).toBe(0);
    expect(manager.getChunkMesh(0, 0)).toBeDefined();
    expect(manager.getChunkMesh(1, 0)).toBeDefined();
    expect(manager.getChunkMesh(0, 1)).toBeDefined();

    manager.dispose();
  });
});

describe('decodeChunkGzip', () => {
  it('decodes a real gzip-compressed 5382-byte little-endian chunk payload', async () => {
    const expected = makeFlatChunk(3, 4, 25, -5, 'Grass');
    expected.soil[0] = 0x0102;
    expected.soil[CHUNK_VERTICES * CHUNK_VERTICES - 1] = -3;
    expected.rock[50] = -12;
    expected.surfaces[0] = 'Rock';
    expected.surfaces[33] = 'Dirt';
    expected.surfaces[CHUNK_TILES * CHUNK_TILES - 1] = 'Rock';

    const gzipBytes = await gzipChunkPayload(expected);
    const decoded = await decodeChunkGzip(Array.from(gzipBytes));

    expect(decoded.cx).toBe(3);
    expect(decoded.cz).toBe(4);
    expect(decoded.soil.length).toBe(CHUNK_VERTICES * CHUNK_VERTICES);
    expect(decoded.rock.length).toBe(CHUNK_VERTICES * CHUNK_VERTICES);
    expect(decoded.surfaces.length).toBe(CHUNK_TILES * CHUNK_TILES);
    expect(decoded.soil[0]).toBe(0x0102);
    expect(decoded.soil[CHUNK_VERTICES * CHUNK_VERTICES - 1]).toBe(-3);
    expect(decoded.rock[50]).toBe(-12);
    expect(decoded.surfaces[0]).toBe('Rock');
    expect(decoded.surfaces[33]).toBe('Dirt');
    expect(decoded.surfaces[CHUNK_TILES * CHUNK_TILES - 1]).toBe('Rock');
  });

  it('rejects malformed payload lengths', async () => {
    const stream = new Blob([new Uint8Array([1, 2, 3, 4])])
      .stream()
      .pipeThrough(new CompressionStream('gzip'));
    const compressed = new Uint8Array(await new Response(stream).arrayBuffer());

    await expect(decodeChunkGzip(compressed)).rejects.toThrow(/5382/);
  });

  it('rejects invalid surface bytes', async () => {
    const raw = new Uint8Array(5382);
    raw[5381] = 99;
    const stream = new Blob([raw])
      .stream()
      .pipeThrough(new CompressionStream('gzip'));
    const compressed = new Uint8Array(await new Response(stream).arrayBuffer());

    await expect(decodeChunkGzip(compressed)).rejects.toThrow(/surface/i);
  });
});

describe('GameWsClient', () => {
  it('sends Join on open, forwards ServerMsg frames, and transmits ClientMsg', () => {
    const sentFrames: string[] = [];
    const listeners = new Map<string, ((event: unknown) => void)[]>();

    class FakeWebSocket {
      static readonly OPEN = 1;
      static readonly CLOSED = 3;
      readyState = FakeWebSocket.OPEN;
      constructor(public readonly url: string) {}
      addEventListener(type: string, cb: (event: unknown) => void): void {
        const list = listeners.get(type) ?? [];
        list.push(cb);
        listeners.set(type, list);
      }
      send(data: string): void {
        sentFrames.push(data);
      }
      close(): void {
        this.readyState = FakeWebSocket.CLOSED;
      }
    }

    const originalWs = globalThis.WebSocket;
    globalThis.WebSocket = FakeWebSocket as unknown as typeof WebSocket;

    try {
      const client = new GameWsClient();
      const received: string[] = [];
      const unsubscribe = client.onMessage((msg) => {
        received.push(msg.type);
      });

      expect(client.send({ type: 'CancelAction' })).toBe(false);

      client.connect('ws://localhost:8080/ws', 'Alice_01');
      for (const cb of listeners.get('open') ?? []) {
        cb({});
      }

      expect(sentFrames[0]).toBe(
        JSON.stringify({ type: 'Join', nickname: 'Alice_01' }),
      );
      expect(client.isConnected()).toBe(true);
      expect(
        client.send({
          type: 'RequestAction',
          kind: 'Dig',
          target: { kind: 'Corner', x: 128, z: 128 },
        }),
      ).toBe(true);
      expect(sentFrames).toHaveLength(2);

      for (const cb of listeners.get('message') ?? []) {
        cb({ data: JSON.stringify({ type: 'ServerNotice', message: 'Connected.' }) });
      }
      expect(received).toEqual(['ServerNotice']);

      unsubscribe();
      client.disconnect();
      expect(client.isConnected()).toBe(false);
    } finally {
      globalThis.WebSocket = originalWs;
    }
  });
});
