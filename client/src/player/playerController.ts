import * as THREE from 'three';

import {
  ClientWorld,
  HEIGHT_STEP_M,
  TILE_SIZE_M,
  WORLD_TILES,
} from '../world/clientWorld';

export const WALK_SPEED_MPS = 5.0;
export const SPRINT_SPEED_MPS = 7.5;
export const MAX_WALKABLE_SLOPE = 10;

export const WORLD_MIN_COORD = 0.1;
export const WORLD_MAX_COORD = 255.8999;

const EYE_HEIGHT_M = 1.65;
const THIRD_PERSON_DISTANCE_M = 4.5;
const THIRD_PERSON_TARGET_HEIGHT_M = 1.35;
const KEY_TURN_SPEED_RAD = 2.0;
const KEY_PITCH_SPEED_RAD = 1.5;
const MOUSE_SENSITIVITY_RAD = 0.0024;
const MAX_PITCH_RAD = Math.PI / 2 - 0.05;
const PATH_SAMPLE_STEP_M = 0.25;
const MAX_DT_SECS = 0.25;

/** Active movement and camera-rotation input flags. */
export interface PlayerInputState {
  forward: boolean;
  backward: boolean;
  left: boolean;
  right: boolean;
  sprint: boolean;
  turnLeft: boolean;
  turnRight: boolean;
  lookUp: boolean;
  lookDown: boolean;
}

/** Initial pose and mode options for `PlayerController`. */
export interface PlayerControllerOptions {
  x?: number;
  y?: number;
  z?: number;
  yaw?: number;
  pitch?: number;
  firstPerson?: boolean;
}

/** Snapshot of the player's local predicted pose after an update tick. */
export interface PlayerPose {
  x: number;
  y: number;
  z: number;
  yaw: number;
  pitch: number;
  sprinting: boolean;
  moved: boolean;
}

function clampCoord(value: number): number {
  if (!Number.isFinite(value)) {
    return WORLD_MIN_COORD;
  }
  return Math.min(Math.max(value, WORLD_MIN_COORD), WORLD_MAX_COORD);
}

function clampPitch(value: number): number {
  return Math.min(Math.max(value, -MAX_PITCH_RAD), MAX_PITCH_RAD);
}

function tileAt(x: number, z: number): { tx: number; tz: number } {
  const tx = Math.min(Math.max(Math.floor(x / TILE_SIZE_M), 0), WORLD_TILES - 1);
  const tz = Math.min(Math.max(Math.floor(z / TILE_SIZE_M), 0), WORLD_TILES - 1);
  return { tx, tz };
}

function tileMaxEdgeSlope(world: ClientWorld, tx: number, tz: number): number {
  const h00 = world.getSoilHeight(tx, tz);
  const h10 = world.getSoilHeight(tx + 1, tz);
  const h01 = world.getSoilHeight(tx, tz + 1);
  const h11 = world.getSoilHeight(tx + 1, tz + 1);
  if (h00 === null || h10 === null || h01 === null || h11 === null) {
    return 0;
  }
  return Math.max(
    Math.abs(h10 - h00),
    Math.abs(h11 - h01),
    Math.abs(h01 - h00),
    Math.abs(h11 - h10),
  );
}

function canStepTo(
  world: ClientWorld,
  startX: number,
  startZ: number,
  nextX: number,
  nextZ: number,
): boolean {
  const nextGroundY = world.getGroundHeight(nextX, nextZ);
  if (nextGroundY === null) {
    return false;
  }

  const startGroundY = world.getGroundHeight(startX, startZ) ?? nextGroundY;
  const startTile = tileAt(startX, startZ);
  const destTile = tileAt(nextX, nextZ);
  const sameTile = startTile.tx === destTile.tx && startTile.tz === destTile.tz;

  const destSlope = tileMaxEdgeSlope(world, destTile.tx, destTile.tz);
  if (destSlope > MAX_WALKABLE_SLOPE && (!sameTile || nextGroundY > startGroundY)) {
    return false;
  }

  const dist = Math.hypot(nextX - startX, nextZ - startZ);
  if (
    !sameTile &&
    tileMaxEdgeSlope(world, startTile.tx, startTile.tz) > MAX_WALKABLE_SLOPE &&
    nextGroundY > startGroundY &&
    nextGroundY - startGroundY > dist * MAX_WALKABLE_SLOPE * HEIGHT_STEP_M
  ) {
    return false;
  }

  const steps = Math.min(Math.ceil(dist / PATH_SAMPLE_STEP_M), WORLD_TILES * 8);
  if (steps > 1) {
    const dx = nextX - startX;
    const dz = nextZ - startZ;
    for (let i = 1; i < steps; i += 1) {
      const t = i / steps;
      const sample = tileAt(startX + dx * t, startZ + dz * t);
      const isStartSample = sample.tx === startTile.tx && sample.tz === startTile.tz;
      if (!isStartSample && tileMaxEdgeSlope(world, sample.tx, sample.tz) > MAX_WALKABLE_SLOPE) {
        return false;
      }
    }
  }

  return true;
}

function isEditableElement(target: EventTarget | null): boolean {
  if (typeof HTMLElement === 'undefined' || !(target instanceof HTMLElement)) {
    return false;
  }
  const tag = target.tagName;
  return tag === 'INPUT' || tag === 'TEXTAREA' || target.isContentEditable;
}

/**
 * First- and third-person player controller with local terrain-slope collision,
 * `[0.1, 255.9)` boundary clamping, pointer-lock + drag/key look, and server rollback snapping.
 */
export class PlayerController {
  private x: number;
  private y: number;
  private z: number;
  private yaw: number;
  private pitch: number;
  private firstPerson: boolean;

  private readonly input: PlayerInputState = {
    forward: false,
    backward: false,
    left: false,
    right: false,
    sprint: false,
    turnLeft: false,
    turnRight: false,
    lookUp: false,
    lookDown: false,
  };

  constructor(options: PlayerControllerOptions = {}) {
    this.x = clampCoord(options.x ?? 128);
    this.y = Number.isFinite(options.y) ? (options.y as number) : 0;
    this.z = clampCoord(options.z ?? 128);
    this.yaw = Number.isFinite(options.yaw) ? (options.yaw as number) : 0;
    this.pitch = clampPitch(Number.isFinite(options.pitch) ? (options.pitch as number) : 0);
    this.firstPerson = options.firstPerson ?? true;
  }

  /** Merges partial input flags into the active movement/look state. */
  setInputState(partial: Partial<PlayerInputState>): void {
    Object.assign(this.input, partial);
  }

  /** Returns a copy of the current input state. */
  getInputState(): PlayerInputState {
    return { ...this.input };
  }

  /** Toggles between 1st-person and 3rd-person camera mode and returns `isFirstPerson()`. */
  toggleCameraMode(): boolean {
    this.firstPerson = !this.firstPerson;
    return this.firstPerson;
  }

  /** Returns `true` when in 1st-person mode, `false` in 3rd-person mode. */
  isFirstPerson(): boolean {
    return this.firstPerson;
  }

  /** Applies incremental look deltas (radians) with clamped pitch. */
  rotateLook(deltaYaw: number, deltaPitch: number): void {
    if (Number.isFinite(deltaYaw)) {
      this.yaw += deltaYaw;
    }
    if (Number.isFinite(deltaPitch)) {
      this.pitch = clampPitch(this.pitch + deltaPitch);
    }
  }

  /** Snaps player coordinates immediately to an authoritative server `ForcePosition`. */
  applyForcePosition(x: number, y: number, z: number): void {
    if (Number.isFinite(x)) {
      this.x = clampCoord(x);
    }
    if (Number.isFinite(y)) {
      this.y = y;
    }
    if (Number.isFinite(z)) {
      this.z = clampCoord(z);
    }
  }

  /** Returns current world position in meters. */
  getPosition(): { x: number; y: number; z: number } {
    return { x: this.x, y: this.y, z: this.z };
  }

  /** Returns current yaw in radians. */
  getYaw(): number {
    return this.yaw;
  }

  /** Returns current pitch in radians. */
  getPitch(): number {
    return this.pitch;
  }

  /** Returns `true` when sprint input is active and player is moving. */
  isSprinting(): boolean {
    return (
      this.input.sprint &&
      (this.input.forward || this.input.backward || this.input.left || this.input.right)
    );
  }

  /** Advances local look rotation and terrain-constrained movement by `dt` seconds. */
  update(dt: number, world: ClientWorld): PlayerPose {
    if (!Number.isFinite(dt) || dt <= 0) {
      return {
        x: this.x,
        y: this.y,
        z: this.z,
        yaw: this.yaw,
        pitch: this.pitch,
        sprinting: false,
        moved: false,
      };
    }

    const stepDt = Math.min(dt, MAX_DT_SECS);

    const turnDir = (this.input.turnLeft ? 1 : 0) - (this.input.turnRight ? 1 : 0);
    const lookDir = (this.input.lookUp ? 1 : 0) - (this.input.lookDown ? 1 : 0);
    if (turnDir !== 0 || lookDir !== 0) {
      this.rotateLook(
        turnDir * KEY_TURN_SPEED_RAD * stepDt,
        lookDir * KEY_PITCH_SPEED_RAD * stepDt,
      );
    }

    const forwardAxis = (this.input.forward ? 1 : 0) - (this.input.backward ? 1 : 0);
    const strafeAxis = (this.input.right ? 1 : 0) - (this.input.left ? 1 : 0);

    let moved = false;
    const prevX = this.x;
    const prevZ = this.z;

    if (forwardAxis !== 0 || strafeAxis !== 0) {
      const sinY = Math.sin(this.yaw);
      const cosY = Math.cos(this.yaw);
      let dirX = -sinY * forwardAxis + cosY * strafeAxis;
      let dirZ = -cosY * forwardAxis - sinY * strafeAxis;
      const len = Math.hypot(dirX, dirZ);
      if (len > 1e-6) {
        dirX /= len;
        dirZ /= len;

        const speed = this.input.sprint ? SPRINT_SPEED_MPS : WALK_SPEED_MPS;
        const targetX = clampCoord(prevX + dirX * speed * stepDt);
        const targetZ = clampCoord(prevZ + dirZ * speed * stepDt);

        if (canStepTo(world, prevX, prevZ, targetX, targetZ)) {
          this.x = targetX;
          this.z = targetZ;
          moved = Math.hypot(this.x - prevX, this.z - prevZ) > 1e-6;
        } else {
          const tryXFirst = Math.abs(dirX) >= Math.abs(dirZ);
          if (tryXFirst) {
            if (canStepTo(world, prevX, prevZ, targetX, prevZ)) {
              this.x = targetX;
              moved = Math.abs(this.x - prevX) > 1e-6;
            } else if (canStepTo(world, prevX, prevZ, prevX, targetZ)) {
              this.z = targetZ;
              moved = Math.abs(this.z - prevZ) > 1e-6;
            }
          } else {
            if (canStepTo(world, prevX, prevZ, prevX, targetZ)) {
              this.z = targetZ;
              moved = Math.abs(this.z - prevZ) > 1e-6;
            } else if (canStepTo(world, prevX, prevZ, targetX, prevZ)) {
              this.x = targetX;
              moved = Math.abs(this.x - prevX) > 1e-6;
            }
          }
        }
      }
    }

    const groundY = world.getGroundHeight(this.x, this.z);
    if (groundY !== null) {
      this.y = groundY;
    }

    return {
      x: this.x,
      y: this.y,
      z: this.z,
      yaw: this.yaw,
      pitch: this.pitch,
      sprinting: moved && this.input.sprint,
      moved,
    };
  }

  /** Positions and orients a Three.js camera for 1st-person or 3rd-person view. */
  applyCamera(camera: THREE.Camera, world?: ClientWorld): void {
    if (this.firstPerson) {
      camera.position.set(this.x, this.y + EYE_HEIGHT_M, this.z);
      camera.rotation.set(this.pitch, this.yaw, 0, 'YXZ');
      return;
    }

    // Clamp 3rd-person orbit pitch so the camera never collapses onto the player or clips underground
    const orbitPitch = Math.min(Math.max(this.pitch, -0.95), 0.35);
    const cosP = Math.cos(orbitPitch);
    const sinP = Math.sin(orbitPitch);
    const sinY = Math.sin(this.yaw);
    const cosY = Math.cos(this.yaw);

    // Forward vector is (-sinY * cosP, sinP, -cosY * cosP); place camera behind it
    const targetX = this.x;
    const targetY = this.y + THIRD_PERSON_TARGET_HEIGHT_M;
    const targetZ = this.z;

    const camX = targetX + sinY * cosP * THIRD_PERSON_DISTANCE_M;
    let camY = targetY - sinP * THIRD_PERSON_DISTANCE_M + 0.9;
    const camZ = targetZ + cosY * cosP * THIRD_PERSON_DISTANCE_M;

    if (world) {
      const groundAtCam = world.getGroundHeight(
        Math.min(Math.max(camX, 0), WORLD_TILES),
        Math.min(Math.max(camZ, 0), WORLD_TILES),
      );
      if (groundAtCam !== null) {
        camY = Math.max(camY, groundAtCam + 0.35);
      }
    }

    camera.position.set(camX, camY, camZ);
    camera.lookAt(targetX, targetY, targetZ);
  }

  /**
   * Binds keyboard (`WASD`, `Shift`, `Q`/`E`, arrow keys) and pointer-lock + click-drag
   * mouse look listeners onto `element` and `window`. Returns a teardown callback.
   */
  attachDomListeners(element: HTMLElement): () => void {
    let dragging = false;
    let lastClientX = 0;
    let lastClientY = 0;

    const onKeyChange = (pressed: boolean) => (event: KeyboardEvent) => {
      if (pressed && isEditableElement(event.target)) {
        return;
      }
      switch (event.code) {
        case 'KeyW':
          this.input.forward = pressed;
          break;
        case 'KeyS':
          this.input.backward = pressed;
          break;
        case 'KeyA':
          this.input.left = pressed;
          break;
        case 'KeyD':
          this.input.right = pressed;
          break;
        case 'ShiftLeft':
        case 'ShiftRight':
          this.input.sprint = pressed;
          break;
        case 'KeyQ':
        case 'ArrowLeft':
          this.input.turnLeft = pressed;
          break;
        case 'KeyE':
        case 'ArrowRight':
          this.input.turnRight = pressed;
          break;
        case 'ArrowUp':
          this.input.lookUp = pressed;
          break;
        case 'ArrowDown':
          this.input.lookDown = pressed;
          break;
      }
    };

    const onKeyDown = onKeyChange(true);
    const onKeyUp = onKeyChange(false);

    const onMouseDown = (event: MouseEvent) => {
      if (document.pointerLockElement === element) {
        return;
      }
      if (event.button === 0 || event.button === 2) {
        dragging = true;
        lastClientX = event.clientX;
        lastClientY = event.clientY;
      }
    };

    const onMouseMove = (event: MouseEvent) => {
      if (document.pointerLockElement === element) {
        this.rotateLook(
          -event.movementX * MOUSE_SENSITIVITY_RAD,
          -event.movementY * MOUSE_SENSITIVITY_RAD,
        );
        return;
      }
      if (!dragging) {
        return;
      }
      const dx = event.clientX - lastClientX;
      const dy = event.clientY - lastClientY;
      lastClientX = event.clientX;
      lastClientY = event.clientY;
      this.rotateLook(-dx * MOUSE_SENSITIVITY_RAD, -dy * MOUSE_SENSITIVITY_RAD);
    };

    const onMouseUp = () => {
      dragging = false;
    };

    const onBlur = () => {
      dragging = false;
      this.setInputState({
        forward: false,
        backward: false,
        left: false,
        right: false,
        sprint: false,
        turnLeft: false,
        turnRight: false,
        lookUp: false,
        lookDown: false,
      });
    };

    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    window.addEventListener('mousemove', onMouseMove);
    window.addEventListener('mouseup', onMouseUp);
    window.addEventListener('blur', onBlur);
    element.addEventListener('mousedown', onMouseDown);

    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
      window.removeEventListener('mousemove', onMouseMove);
      window.removeEventListener('mouseup', onMouseUp);
      window.removeEventListener('blur', onBlur);
      element.removeEventListener('mousedown', onMouseDown);
    };
  }
}
