import * as THREE from 'three';

import type { PlayerPublicState } from '../protocol/types';

const INTERPOLATION_RATE = 12;
const MAX_DT_SECS = 0.25;

interface RemoteAvatarEntry {
  id: string;
  displayName: string;
  root: THREE.Group;
  shovelPivot: THREE.Group;
  currentPos: THREE.Vector3;
  targetPos: THREE.Vector3;
  currentYaw: number;
  targetYaw: number;
  sprinting: boolean;
  labelSprite: THREE.Sprite | null;
  labelTexture: THREE.CanvasTexture | null;
  labelMaterial: THREE.SpriteMaterial | null;
  walkPhase: number;
}

function shortestAngleDelta(from: number, to: number): number {
  let diff = (to - from) % (Math.PI * 2);
  if (diff > Math.PI) {
    diff -= Math.PI * 2;
  } else if (diff < -Math.PI) {
    diff += Math.PI * 2;
  }
  return diff;
}

function buildNameLabel(name: string): {
  sprite: THREE.Sprite;
  texture: THREE.CanvasTexture;
  material: THREE.SpriteMaterial;
} | null {
  if (typeof document === 'undefined') {
    return null;
  }

  const canvas = document.createElement('canvas');
  canvas.width = 256;
  canvas.height = 64;
  const ctx = canvas.getContext('2d');
  if (!ctx) {
    return null;
  }

  ctx.clearRect(0, 0, canvas.width, canvas.height);
  ctx.fillStyle = 'rgba(15, 23, 42, 0.72)';
  ctx.beginPath();
  ctx.roundRect(12, 10, 232, 44, 10);
  ctx.fill();

  ctx.font = 'bold 24px system-ui, -apple-system, sans-serif';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillStyle = '#f8fafc';
  ctx.fillText(name.slice(0, 18), 128, 33);

  const texture = new THREE.CanvasTexture(canvas);
  texture.needsUpdate = true;

  const material = new THREE.SpriteMaterial({
    map: texture,
    transparent: true,
    depthTest: true,
  });
  const sprite = new THREE.Sprite(material);
  sprite.position.set(0, 2.08, 0);
  sprite.scale.set(1.6, 0.4, 1);

  return { sprite, texture, material };
}

/**
 * Renders and smoothly interpolates remote players with capsule/box avatars,
 * held placeholder shovels, and floating sprite name labels.
 */
export class RemotePlayersView {
  readonly group: THREE.Group;

  private readonly entries = new Map<string, RemoteAvatarEntry>();

  private readonly bodyGeometry: THREE.CapsuleGeometry;
  private readonly headGeometry: THREE.SphereGeometry;
  private readonly handleGeometry: THREE.CylinderGeometry;
  private readonly bladeGeometry: THREE.BoxGeometry;

  private readonly bodyMaterial: THREE.MeshStandardMaterial;
  private readonly headMaterial: THREE.MeshStandardMaterial;
  private readonly handleMaterial: THREE.MeshStandardMaterial;
  private readonly bladeMaterial: THREE.MeshStandardMaterial;

  constructor(scene?: THREE.Scene) {
    this.group = new THREE.Group();
    this.group.name = 'remotePlayers';

    this.bodyGeometry = new THREE.CapsuleGeometry(0.28, 0.72, 4, 10);
    this.headGeometry = new THREE.SphereGeometry(0.22, 12, 10);
    this.handleGeometry = new THREE.CylinderGeometry(0.025, 0.025, 1.05, 8);
    this.bladeGeometry = new THREE.BoxGeometry(0.18, 0.24, 0.04);

    this.bodyMaterial = new THREE.MeshStandardMaterial({
      color: 0x3b82f6,
      roughness: 0.75,
    });
    this.headMaterial = new THREE.MeshStandardMaterial({
      color: 0xf1c27d,
      roughness: 0.7,
    });
    this.handleMaterial = new THREE.MeshStandardMaterial({
      color: 0x8b5a2b,
      roughness: 0.85,
    });
    this.bladeMaterial = new THREE.MeshStandardMaterial({
      color: 0x94a3b8,
      metalness: 0.55,
      roughness: 0.4,
    });

    if (scene) {
      scene.add(this.group);
    }
  }

  /** Returns the Three.js container group for all remote player avatars. */
  getGroup(): THREE.Group {
    return this.group;
  }

  /** Returns the number of tracked remote players. */
  getCount(): number {
    return this.entries.size;
  }

  /** Returns the current interpolated world position of player `id`, or `null` if unknown. */
  getPlayerPosition(id: string): THREE.Vector3 | null {
    const entry = this.entries.get(id);
    return entry ? entry.currentPos.clone() : null;
  }

  /** Creates or updates the target pose and display name of a remote player. */
  upsert(player: PlayerPublicState): void {
    const existing = this.entries.get(player.id);
    if (existing) {
      existing.targetPos.set(player.x, player.y, player.z);
      existing.targetYaw = player.yaw;
      existing.sprinting = player.sprinting;

      if (existing.displayName !== player.display_name) {
        existing.displayName = player.display_name;
        this.disposeEntryLabel(existing);
        const label = buildNameLabel(player.display_name);
        if (label) {
          existing.labelSprite = label.sprite;
          existing.labelTexture = label.texture;
          existing.labelMaterial = label.material;
          existing.root.add(label.sprite);
        }
      }
      return;
    }

    const root = new THREE.Group();
    root.name = `remote_${player.id}`;
    root.position.set(player.x, player.y, player.z);
    root.rotation.y = player.yaw;

    const body = new THREE.Mesh(this.bodyGeometry, this.bodyMaterial);
    body.position.set(0, 0.72, 0);
    body.castShadow = true;
    root.add(body);

    const head = new THREE.Mesh(this.headGeometry, this.headMaterial);
    head.position.set(0, 1.52, 0);
    head.castShadow = true;
    root.add(head);

    const shovelPivot = new THREE.Group();
    shovelPivot.position.set(0.36, 0.85, -0.18);
    shovelPivot.rotation.x = Math.PI / 5;

    const handle = new THREE.Mesh(this.handleGeometry, this.handleMaterial);
    handle.position.set(0, 0.15, 0);
    shovelPivot.add(handle);

    const blade = new THREE.Mesh(this.bladeGeometry, this.bladeMaterial);
    blade.position.set(0, -0.44, 0);
    shovelPivot.add(blade);
    root.add(shovelPivot);

    const label = buildNameLabel(player.display_name);
    if (label) {
      root.add(label.sprite);
    }

    this.group.add(root);

    this.entries.set(player.id, {
      id: player.id,
      displayName: player.display_name,
      root,
      shovelPivot,
      currentPos: new THREE.Vector3(player.x, player.y, player.z),
      targetPos: new THREE.Vector3(player.x, player.y, player.z),
      currentYaw: player.yaw,
      targetYaw: player.yaw,
      sprinting: player.sprinting,
      labelSprite: label ? label.sprite : null,
      labelTexture: label ? label.texture : null,
      labelMaterial: label ? label.material : null,
      walkPhase: 0,
    });
  }

  /** Removes a disconnected player avatar and disposes its per-player label resources. */
  remove(id: string): void {
    const entry = this.entries.get(id);
    if (!entry) {
      return;
    }
    this.disposeEntryLabel(entry);
    entry.root.removeFromParent();
    this.entries.delete(id);
  }

  /** Smoothly interpolates all remote player poses toward their latest server targets. */
  interpolate(dt: number): void {
    if (!Number.isFinite(dt) || dt <= 0) {
      return;
    }
    const stepDt = Math.min(dt, MAX_DT_SECS);
    const alpha = 1 - Math.exp(-INTERPOLATION_RATE * stepDt);

    for (const entry of this.entries.values()) {
      const dist = entry.currentPos.distanceTo(entry.targetPos);
      entry.currentPos.lerp(entry.targetPos, alpha);
      entry.currentYaw += shortestAngleDelta(entry.currentYaw, entry.targetYaw) * alpha;

      entry.root.position.copy(entry.currentPos);
      entry.root.rotation.y = entry.currentYaw;

      if (dist > 0.02) {
        entry.walkPhase += stepDt * (entry.sprinting ? 12 : 8);
        entry.shovelPivot.rotation.x = Math.PI / 5 + Math.sin(entry.walkPhase) * 0.22;
      } else {
        entry.shovelPivot.rotation.x += (Math.PI / 5 - entry.shovelPivot.rotation.x) * alpha;
      }
    }
  }

  /** Disposes all player labels and shared avatar geometries/materials. */
  dispose(): void {
    for (const id of Array.from(this.entries.keys())) {
      this.remove(id);
    }
    this.bodyGeometry.dispose();
    this.headGeometry.dispose();
    this.handleGeometry.dispose();
    this.bladeGeometry.dispose();
    this.bodyMaterial.dispose();
    this.headMaterial.dispose();
    this.handleMaterial.dispose();
    this.bladeMaterial.dispose();
    this.group.removeFromParent();
  }

  private disposeEntryLabel(entry: RemoteAvatarEntry): void {
    if (entry.labelSprite) {
      entry.labelSprite.removeFromParent();
      entry.labelSprite = null;
    }
    if (entry.labelMaterial) {
      entry.labelMaterial.dispose();
      entry.labelMaterial = null;
    }
    if (entry.labelTexture) {
      entry.labelTexture.dispose();
      entry.labelTexture = null;
    }
  }
}
