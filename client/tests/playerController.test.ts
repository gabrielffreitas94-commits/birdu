import * as THREE from 'three';
import { describe, expect, it } from 'vitest';

import type { DecodedChunk } from '../src/net/wsClient';
import { PlayerController, WALK_SPEED_MPS, SPRINT_SPEED_MPS } from '../src/player/playerController';
import { RemotePlayersView } from '../src/player/remotePlayers';
import type { PlayerPublicState, SurfaceType } from '../src/protocol/types';
import { CursorOverlay } from '../src/render/cursorOverlay';
import { detectDefaultPreset } from '../src/render/sceneRenderer';
import {
  CHUNK_TILES,
  CHUNK_VERTICES,
  ClientWorld,
  WORLD_CHUNKS,
} from '../src/world/clientWorld';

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

function populateFlatWorld(soil = 20, rock = 10): ClientWorld {
  const world = new ClientWorld();
  for (let cz = 0; cz < WORLD_CHUNKS; cz += 1) {
    for (let cx = 0; cx < WORLD_CHUNKS; cx += 1) {
      world.applyChunk(makeFlatChunk(cx, cz, soil, rock, 'Grass'));
    }
  }
  return world;
}

describe('detectDefaultPreset', () => {
  it('returns lightweight for software renderers and standard for hardware GPUs', () => {
    expect(
      detectDefaultPreset('ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero)))'),
    ).toBe('lightweight');
    expect(detectDefaultPreset('llvmpipe (LLVM 15.0.7, 256 bits)')).toBe('lightweight');
    expect(detectDefaultPreset('Microsoft Basic Render Driver')).toBe('lightweight');
    expect(detectDefaultPreset('NVIDIA GeForce RTX 4070')).toBe('standard');
    expect(detectDefaultPreset(undefined)).toBe('standard');
  });
});

describe('PlayerController', () => {
  it('clamps movement within [0.1, 255.9) at world boundaries', () => {
    const world = populateFlatWorld(20, 10);
    const controller = new PlayerController({ x: 0.3, y: 2.0, z: 0.3, yaw: 0 });

    // Move forward (-Z) and left (-X) past minimum bounds
    controller.setInputState({ forward: true, left: true, sprint: true });
    for (let i = 0; i < 20; i += 1) {
      controller.update(0.1, world);
    }

    let pos = controller.getPosition();
    expect(pos.x).toBeGreaterThanOrEqual(0.1);
    expect(pos.z).toBeGreaterThanOrEqual(0.1);

    // Move to far upper-right corner and try to exceed 255.9
    controller.applyForcePosition(255.5, 2.0, 255.5);
    controller.setInputState({ forward: false, left: false, backward: true, right: true, sprint: true });
    for (let i = 0; i < 20; i += 1) {
      controller.update(0.1, world);
    }

    pos = controller.getPosition();
    expect(pos.x).toBeLessThan(255.9);
    expect(pos.z).toBeLessThan(255.9);
    expect(pos.x).toBeGreaterThanOrEqual(255.5);
    expect(pos.z).toBeGreaterThanOrEqual(255.5);
  });

  it('respects walkable slope <= 10 decimeters locally and allows stepping off steep edges', () => {
    const world = new ClientWorld();
    const chunk = makeFlatChunk(0, 0, 20, 10, 'Grass');

    // Create a cliff wall at x = 12 (slope = 12 steps > MAX_WALKABLE_SLOPE = 10)
    for (let z = 8; z <= 16; z += 1) {
      for (let x = 12; x <= 18; x += 1) {
        chunk.soil[z * CHUNK_VERTICES + x] = 32;
      }
    }
    // Create a walkable ramp at z = 20..22 where x = 12 rises by 10 steps (== MAX_WALKABLE_SLOPE)
    for (let x = 12; x <= 18; x += 1) {
      chunk.soil[20 * CHUNK_VERTICES + x] = 30;
      chunk.soil[21 * CHUNK_VERTICES + x] = 30;
    }
    world.applyChunk(chunk);

    // Facing +X (yaw = -PI/2) from (10.5, 12.5) toward cliff at x = 11..12
    const controller = new PlayerController({ x: 10.5, y: 2.0, z: 12.5, yaw: -Math.PI / 2 });
    controller.setInputState({ forward: true });
    for (let i = 0; i < 30; i += 1) {
      controller.update(0.05, world);
    }
    expect(controller.getPosition().x).toBeLessThan(11.05);

    // Walkable slope == 10 at z = 20.5 should allow climbing onto x >= 12
    controller.applyForcePosition(10.5, 2.0, 20.5);
    for (let i = 0; i < 30; i += 1) {
      controller.update(0.05, world);
    }
    expect(controller.getPosition().x).toBeGreaterThan(11.5);

    // Stepping off a steep edge from top of cliff (11.6, 12.5) back down toward x = 10.5 is allowed
    controller.applyForcePosition(11.6, 2.72, 12.5);
    controller.setInputState({ forward: false, backward: true });
    for (let i = 0; i < 20; i += 1) {
      controller.update(0.05, world);
    }
    expect(controller.getPosition().x).toBeLessThan(11.0);
  });

  it('updates y to world.getGroundHeight(x, z) and snaps immediately on applyForcePosition', () => {
    const world = new ClientWorld();
    const chunk = makeFlatChunk(0, 0, 20, 10, 'Grass');
    // Tile (10, 10) slopes gently from 20 at x=10 to 28 at x=11 (slope = 8 <= 10)
    chunk.soil[10 * CHUNK_VERTICES + 11] = 28;
    chunk.soil[11 * CHUNK_VERTICES + 11] = 28;
    world.applyChunk(chunk);

    const controller = new PlayerController({ x: 10.1, y: 0, z: 10.5, yaw: -Math.PI / 2 });
    controller.setInputState({ forward: true });
    controller.update(0.1, world);

    const pos = controller.getPosition();
    const expectedY = world.getGroundHeight(pos.x, pos.z);
    expect(expectedY).not.toBeNull();
    expect(pos.y).toBeCloseTo(expectedY!, 5);
    expect(pos.x).toBeCloseTo(10.1 + WALK_SPEED_MPS * 0.1, 4);

    // Sprint speed check
    controller.setInputState({ forward: true, sprint: true });
    const beforeX = controller.getPosition().x;
    controller.update(0.1, world);
    expect(controller.getPosition().x).toBeCloseTo(beforeX + SPRINT_SPEED_MPS * 0.1, 4);

    // Force position snap
    controller.applyForcePosition(5.25, 2.0, 5.25);
    expect(controller.getPosition()).toEqual({ x: 5.25, y: 2.0, z: 5.25 });
  });

  it('supports keyboard yaw/pitch rotation and 1st/3rd person camera toggle', () => {
    const world = populateFlatWorld(20, 10);
    const controller = new PlayerController({ x: 10, y: 2.0, z: 10, yaw: 0 });
    expect(controller.isFirstPerson()).toBe(true);

    expect(controller.toggleCameraMode()).toBe(false);
    expect(controller.isFirstPerson()).toBe(false);

    controller.setInputState({ turnLeft: true, lookUp: true });
    controller.update(0.5, world);
    expect(controller.getYaw()).toBeGreaterThan(0);
    expect(controller.getPitch()).toBeGreaterThan(0);

    // Pitch stays clamped within safe vertical bounds
    controller.rotateLook(0, 100);
    expect(controller.getPitch()).toBeLessThan(Math.PI / 2);

    // 1st-person vs 3rd-person camera placement
    const camera = new THREE.PerspectiveCamera(65, 16 / 9, 0.1, 600);
    controller.applyForcePosition(10, 2.0, 10);
    controller.toggleCameraMode();
    expect(controller.isFirstPerson()).toBe(true);
    controller.applyCamera(camera, world);
    expect(camera.position.y).toBeCloseTo(3.65, 5);

    controller.toggleCameraMode();
    expect(controller.isFirstPerson()).toBe(false);
    controller.applyCamera(camera, world);
    expect(camera.position.distanceTo(new THREE.Vector3(10, 2.0, 10))).toBeGreaterThan(2.0);
    expect(camera.position.y).toBeGreaterThanOrEqual(2.35);
  });
});

describe('CursorOverlay & RemotePlayersView', () => {
  it('validates reach, bedrock, drop slope, and flatten target inspection', () => {
    const world = new ClientWorld();
    const chunk = makeFlatChunk(0, 0, 20, 20, 'Rock');
    chunk.soil[10 * CHUNK_VERTICES + 10] = 22;
    chunk.rock[10 * CHUNK_VERTICES + 10] = 20;
    world.applyChunk(chunk);

    const overlay = new CursorOverlay();
    const hitDig = new THREE.Vector3(10.1, 2.2, 10.1);
    const validTarget = overlay.update(world, hitDig, { x: 10, y: 2.0, z: 11 }, 10, 'Dig');
    expect(validTarget?.valid).toBe(true);
    expect(validTarget?.target).toEqual({ kind: 'Corner', x: 10, z: 10 });

    // Bedrock block at (11, 10) where soil == rock == 20
    const hitRock = new THREE.Vector3(11.1, 2.0, 10.1);
    const rockBlocked = overlay.update(world, hitRock, { x: 11, y: 2.0, z: 11 }, 10, 'Dig');
    expect(rockBlocked?.valid).toBe(false);

    // Out of reach (> 3.5m)
    const outOfReach = overlay.update(world, hitDig, { x: 10, y: 2.0, z: 15 }, 10, 'Dig');
    expect(outOfReach?.valid).toBe(false);

    // Drop blocked when resulting slope exceeds maxSlope
    const dropBlocked = overlay.update(world, hitDig, { x: 10, y: 2.0, z: 11 }, 2, 'Drop');
    expect(dropBlocked?.valid).toBe(false);

    // Flatten succeeds on sloped tile (10, 10) and fails on already-flat tile (14, 14)
    const flattenSloped = overlay.update(
      world,
      new THREE.Vector3(10.5, 2.0, 10.5),
      { x: 10.5, y: 2.0, z: 11.2 },
      10,
      'Flatten',
    );
    expect(flattenSloped?.valid).toBe(true);
    expect(flattenSloped?.target).toEqual({ kind: 'Tile', x: 10, z: 10 });

    const flattenFlat = overlay.update(
      world,
      new THREE.Vector3(14.5, 2.0, 14.5),
      { x: 14.5, y: 2.0, z: 15.2 },
      10,
      'Flatten',
    );
    expect(flattenFlat?.valid).toBe(false);

    expect(overlay.update(world, null, { x: 10, y: 2.0, z: 10 }, 10, 'Dig')).toBeNull();
    expect(overlay.getTarget()).toBeNull();

    expect(overlay.toggleGrid()).toBe(true);
    overlay.update(world, hitDig, { x: 10, y: 2.0, z: 11 }, 10, 'Dig');
    overlay.dispose();
  });

  it('interpolates remote players toward latest server pose', () => {
    const view = new RemotePlayersView();
    const player: PlayerPublicState = {
      id: 'p1',
      display_name: 'Miner_01',
      x: 10,
      y: 2,
      z: 10,
      yaw: 0,
      sprinting: false,
    };
    view.upsert(player);
    view.upsert({ ...player, display_name: 'Miner_02', x: 14, z: 12, yaw: 1.0, sprinting: true });
    view.interpolate(0.1);

    const pos = view.getPlayerPosition('p1');
    expect(pos).not.toBeNull();
    expect(pos!.x).toBeGreaterThan(10);
    expect(pos!.x).toBeLessThan(14);

    view.remove('p1');
    expect(view.getCount()).toBe(0);
    view.dispose();
  });
});
