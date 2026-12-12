import './ui/styles.css';

import { GameWsClient, decodeChunkGzip } from './net/wsClient';
import { PlayerController } from './player/playerController';
import { RemotePlayersView } from './player/remotePlayers';
import type {
  ActionKind,
  ActionProgressMsg,
  PlayerPrivateState,
  ServerMsg,
  SurfaceType,
} from './protocol/types';
import { CursorOverlay, type TargetInspection } from './render/cursorOverlay';
import { SceneRenderer } from './render/sceneRenderer';
import {
  type BirduDebugState,
  HudController,
  maxSlopeForDigging,
  orderSkills,
} from './ui/hud';
import { ChunkMeshManager } from './world/chunkMeshBuilder';
import { ClientWorld, WORLD_CHUNKS } from './world/clientWorld';

const MOVE_SEND_INTERVAL_MS = 55; // ~18 Hz (within 15–20 Hz spec)
const MOVE_HEARTBEAT_INTERVAL_MS = 1000;
const CHUNKS_REBUILT_PER_FRAME = 4;
const CLICK_DRAG_THRESHOLD_PX = 5;
const MAX_FEEDBACK_HISTORY = 30;

function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  const tag = target.tagName;
  return tag === 'INPUT' || tag === 'TEXTAREA' || target.isContentEditable;
}

function countLoadedChunks(world: ClientWorld): number {
  let count = 0;
  for (let cz = 0; cz < WORLD_CHUNKS; cz += 1) {
    for (let cx = 0; cx < WORLD_CHUNKS; cx += 1) {
      if (world.isChunkLoaded(cx, cz)) {
        count += 1;
      }
    }
  }
  return count;
}

function markChunkAndLoadedNeighborsDirty(
  world: ClientWorld,
  meshManager: ChunkMeshManager,
  cx: number,
  cz: number,
): void {
  meshManager.markDirty(cx, cz);
  const neighbors: [number, number][] = [
    [cx - 1, cz],
    [cx + 1, cz],
    [cx, cz - 1],
    [cx, cz + 1],
  ];
  for (const [nx, nz] of neighbors) {
    if (world.isChunkLoaded(nx, nz)) {
      meshManager.markDirty(nx, nz);
    }
  }
}

function bootstrap(): void {
  const app = document.getElementById('app');
  if (!app) {
    throw new Error('Missing #app root container');
  }

  const canvas = document.createElement('canvas');
  canvas.id = 'game-canvas';
  app.append(canvas);

  const wsClient = new GameWsClient();
  const world = new ClientWorld();
  const chunkMeshManager = new ChunkMeshManager();
  const sceneRenderer = new SceneRenderer(canvas, chunkMeshManager);
  const cursorOverlay = new CursorOverlay(sceneRenderer.getScene());
  const playerController = new PlayerController({ firstPerson: true });
  const remotePlayersView = new RemotePlayersView(sceneRenderer.getScene());

  playerController.attachDomListeners(canvas);

  let connectionEpoch = 0;
  let joined = false;
  let rejectErrorShown = false;
  let selfPlayerId: string | null = null;
  let nickname: string | null = null;
  let privateState: PlayerPrivateState | null = null;
  let activeAction: ActionProgressMsg | null = null;
  let activeActionKind: ActionKind = 'Dig';
  let skillsOpen = false;
  let latestTarget: TargetInspection | null = null;
  let latestSurface: SurfaceType | null = null;
  let pointerNdc: { x: number; y: number } | null = null;

  const remoteNames = new Map<string, string>();
  const feedbackHistory: string[] = [];

  let lastMoveSentAtMs = 0;
  let lastSentX = 128;
  let lastSentZ = 128;
  let lastSentYaw = 0;
  let lastSentSprinting = false;
  let pendingMoveDt = 0;

  function recordFeedback(
    message: string,
    kind: 'info' | 'success' | 'warn' | 'error' = 'info',
  ): void {
    feedbackHistory.push(message);
    if (feedbackHistory.length > MAX_FEEDBACK_HISTORY) {
      feedbackHistory.shift();
    }
    hud.pushFeedback(message, kind);
  }

  function refreshTargetInspection(ndcOverride?: { x: number; y: number }): TargetInspection | null {
    const ndc =
      ndcOverride ??
      (document.pointerLockElement === canvas
        ? { x: 0, y: 0 }
        : (pointerNdc ?? { x: 0, y: 0 }));

    const hitPoint = sceneRenderer.raycastTerrain(ndc.x, ndc.y);
    const diggingSkill =
      privateState?.skills.find((s) => s.id === 'Digging')?.value ?? 1.0;
    const maxSlope = maxSlopeForDigging(diggingSkill);
    const inspection = cursorOverlay.update(
      world,
      hitPoint,
      playerController.getPosition(),
      maxSlope,
      activeActionKind,
    );
    latestTarget = inspection;
    latestSurface = inspection
      ? world.getTileSurface(inspection.tile.x, inspection.tile.z)
      : null;
    hud.updateTarget(latestTarget, latestSurface);
    return inspection;
  }

  function triggerTerraformingAction(kind: ActionKind, ndcOverride?: { x: number; y: number }): void {
    activeActionKind = kind;
    hud.setActionKind(kind);

    if (!joined) {
      return;
    }

    const inspection = refreshTargetInspection(ndcOverride);
    if (!inspection) {
      recordFeedback('No terrain tile under cursor.', 'warn');
      return;
    }

    wsClient.send({
      type: 'RequestAction',
      kind,
      target: inspection.target,
    });
  }

  function toggleSkills(): void {
    skillsOpen = !skillsOpen;
    hud.setSkillsVisible(skillsOpen);
  }

  function toggleGrid(): void {
    const visible = cursorOverlay.toggleGrid();
    hud.setGridVisible(visible);
  }

  function toggleCamera(): void {
    const firstPerson = playerController.toggleCameraMode();
    hud.setCameraMode(firstPerson);
  }

  function togglePreset(): void {
    const next = sceneRenderer.getPreset() === 'standard' ? 'lightweight' : 'standard';
    sceneRenderer.setPreset(next);
    hud.setPreset(next);
    recordFeedback(
      `Render preset switched to ${next === 'standard' ? 'Standard' : 'Lightweight'}.`,
      'info',
    );
  }

  function clearRemotePlayers(): void {
    for (const id of Array.from(remoteNames.keys())) {
      remotePlayersView.remove(id);
    }
    remoteNames.clear();
  }

  const hud = new HudController(app, {
    onConnect: (nick, wsUrl) => {
      connectionEpoch += 1;
      joined = false;
      rejectErrorShown = false;
      selfPlayerId = null;
      nickname = nick;
      activeAction = null;
      privateState = null;
      feedbackHistory.length = 0;
      hud.clearFeedback();
      clearRemotePlayers();

      try {
        wsClient.connect(wsUrl, nick);
      } catch (err) {
        const msg = err instanceof Error ? err.message : 'Failed to open WebSocket.';
        hud.setConnecting(false);
        hud.setConnectError(msg);
      }
    },
    onSelectAndTriggerAction: (kind) => {
      triggerTerraformingAction(kind);
    },
    onCancelAction: () => {
      if (joined && activeAction) {
        wsClient.send({ type: 'CancelAction' });
      }
    },
    onToggleSkills: toggleSkills,
    onToggleGrid: toggleGrid,
    onToggleCamera: toggleCamera,
    onTogglePreset: togglePreset,
    onSendDevCommand: (command) => {
      if (!joined) {
        return;
      }
      wsClient.send({ type: 'DevCommand', command });
    },
  });

  hud.setPreset(sceneRenderer.getPreset());
  hud.setCameraMode(playerController.isFirstPerson());
  hud.setGridVisible(cursorOverlay.isGridVisible());
  hud.setSkillsVisible(skillsOpen);
  hud.setActionKind(activeActionKind);

  // Expose read-only state snapshot for deterministic E2E assertions
  const buildDebugState = (): BirduDebugState => {
    const pos = playerController.getPosition();
    return {
      connected: joined && wsClient.isConnected(),
      playerId: selfPlayerId,
      nickname,
      position: pos,
      yaw: playerController.getYaw(),
      stamina: privateState?.stamina ?? 0,
      maxStamina: privateState?.max_stamina ?? 0,
      dirtCount: privateState?.dirt_count ?? 0,
      dirtAvgQl: privateState?.dirt_avg_ql ?? 0,
      carryCapacity: privateState?.carry_capacity ?? 0,
      shovelQl: privateState?.shovel_ql ?? 10.0,
      skills: orderSkills(privateState?.skills ?? []).map((s) => ({
        id: s.id,
        name: s.name,
        value: s.value,
        formatted: s.formatted,
      })),
      loadedChunks: countLoadedChunks(world),
      remotePlayers: remotePlayersView.getCount(),
      activeAction: activeAction
        ? {
            kind: activeAction.kind,
            target: activeAction.target,
            remainingSecs: activeAction.remaining_secs,
            totalSecs: activeAction.total_secs,
          }
        : null,
      target: latestTarget
        ? {
            kind: latestTarget.kind,
            corner: { ...latestTarget.corner },
            tile: { ...latestTarget.tile },
            surface: latestSurface,
            slope: latestTarget.cornerSlope,
            resultingSlope: latestTarget.resultingSlope,
            distanceM: latestTarget.distanceM,
            valid: latestTarget.valid,
            reason: latestTarget.reason,
          }
        : null,
      feedbackLog: [...feedbackHistory],
      preset: sceneRenderer.getPreset(),
      firstPerson: playerController.isFirstPerson(),
      gridVisible: cursorOverlay.isGridVisible(),
    };
  };

  Object.defineProperty(window, '__BIRDU_STATE__', {
    get: buildDebugState,
    configurable: true,
  });

  wsClient.onMessage((msg: ServerMsg) => {
    switch (msg.type) {
      case 'JoinRejected': {
        rejectErrorShown = true;
        joined = false;
        hud.setConnected(false);
        hud.setConnectError(msg.reason);
        break;
      }
      case 'Welcome': {
        joined = true;
        selfPlayerId = msg.self_player.id;
        nickname = msg.self_player.display_name;
        privateState = msg.private_state;

        playerController.applyForcePosition(
          msg.self_player.x,
          msg.self_player.y,
          msg.self_player.z,
        );
        playerController.rotateLook(
          msg.self_player.yaw - playerController.getYaw(),
          0,
        );

        lastSentX = msg.self_player.x;
        lastSentZ = msg.self_player.z;
        lastSentYaw = msg.self_player.yaw;
        lastSentSprinting = false;
        pendingMoveDt = 0;
        lastMoveSentAtMs = performance.now();

        clearRemotePlayers();
        for (const other of msg.other_players) {
          if (other.id !== selfPlayerId) {
            remoteNames.set(other.id, other.display_name);
            remotePlayersView.upsert(other);
          }
        }

        hud.setConnected(true, nickname);
        hud.updatePrivateState(msg.private_state);
        hud.updateActionProgress(null);
        recordFeedback(`Connected as ${nickname}.`, 'success');
        break;
      }
      case 'ChunkSnapshot': {
        const epoch = connectionEpoch;
        void decodeChunkGzip(msg.gzip_bytes)
          .then((decoded) => {
            if (epoch !== connectionEpoch) {
              return;
            }
            world.applyChunk(decoded);
            markChunkAndLoadedNeighborsDirty(
              world,
              chunkMeshManager,
              decoded.cx,
              decoded.cz,
            );
          })
          .catch((err: unknown) => {
            const reason = err instanceof Error ? err.message : 'Chunk decode failed';
            recordFeedback(`Chunk (${msg.cx}, ${msg.cz}) error: ${reason}`, 'error');
          });
        break;
      }
      case 'CornerDelta': {
        const affected = world.applyCornerDelta(msg);
        for (const chunk of affected) {
          chunkMeshManager.markDirty(chunk.cx, chunk.cz);
        }
        break;
      }
      case 'PlayerJoined': {
        if (msg.id === selfPlayerId) {
          break;
        }
        remoteNames.set(msg.id, msg.display_name);
        remotePlayersView.upsert(msg);
        recordFeedback(`${msg.display_name} joined.`, 'info');
        break;
      }
      case 'PlayerMoved': {
        if (msg.id === selfPlayerId) {
          break;
        }
        remotePlayersView.upsert({
          id: msg.id,
          display_name: remoteNames.get(msg.id) ?? msg.id,
          x: msg.x,
          y: msg.y,
          z: msg.z,
          yaw: msg.yaw,
          sprinting: msg.sprinting,
        });
        break;
      }
      case 'PlayerLeft': {
        if (msg.id === selfPlayerId) {
          break;
        }
        const leftName = remoteNames.get(msg.id) ?? msg.id;
        remoteNames.delete(msg.id);
        remotePlayersView.remove(msg.id);
        recordFeedback(`${leftName} left.`, 'info');
        break;
      }
      case 'PrivateState': {
        privateState = {
          stamina: msg.stamina,
          max_stamina: msg.max_stamina,
          dirt_count: msg.dirt_count,
          dirt_avg_ql: msg.dirt_avg_ql,
          carry_capacity: msg.carry_capacity,
          shovel_ql: msg.shovel_ql,
          skills: msg.skills,
        };
        hud.updatePrivateState(privateState);
        break;
      }
      case 'ActionProgress': {
        activeAction = {
          kind: msg.kind,
          target: msg.target,
          remaining_secs: msg.remaining_secs,
          total_secs: msg.total_secs,
        };
        hud.updateActionProgress(activeAction);
        break;
      }
      case 'ActionResult': {
        activeAction = null;
        hud.updateActionProgress(null);
        recordFeedback(msg.message, msg.succeeded ? 'success' : 'warn');
        break;
      }
      case 'ForcePosition': {
        playerController.applyForcePosition(msg.x, msg.y, msg.z);
        lastSentX = msg.x;
        lastSentZ = msg.z;
        pendingMoveDt = 0;
        recordFeedback(`Position corrected: ${msg.reason}`, 'warn');
        break;
      }
      case 'ServerNotice': {
        recordFeedback(msg.message, 'info');
        break;
      }
    }
  });

  wsClient.onError(() => {
    if (!joined && !rejectErrorShown) {
      hud.setConnecting(false);
      hud.setConnectError('WebSocket connection error. Verify the server is running.');
    }
  });

  wsClient.onClose(() => {
    const wasJoined = joined;
    joined = false;
    activeAction = null;
    clearRemotePlayers();
    hud.updateActionProgress(null);
    hud.setConnected(false);
    if (wasJoined) {
      hud.setConnectError('Disconnected from server.');
    } else if (!rejectErrorShown) {
      hud.setConnectError('Unable to connect to server.');
    }
  });

  // Canvas interactions: prevent right-click context menu & detect click vs drag
  canvas.addEventListener('contextmenu', (event) => {
    event.preventDefault();
  });

  let leftDownX = 0;
  let leftDownY = 0;
  let leftPointerActive = false;

  canvas.addEventListener('mousedown', (event) => {
    if (event.button !== 0) {
      return;
    }
    leftPointerActive = true;
    leftDownX = event.clientX;
    leftDownY = event.clientY;
  });

  canvas.addEventListener('mousemove', (event) => {
    const rect = canvas.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      pointerNdc = {
        x: ((event.clientX - rect.left) / rect.width) * 2 - 1,
        y: -((event.clientY - rect.top) / rect.height) * 2 + 1,
      };
    }
  });

  window.addEventListener('mouseup', (event) => {
    if (!leftPointerActive || event.button !== 0) {
      return;
    }
    leftPointerActive = false;

    const dragDist = Math.hypot(event.clientX - leftDownX, event.clientY - leftDownY);
    if (dragDist > CLICK_DRAG_THRESHOLD_PX || !joined) {
      return;
    }

    const rect = canvas.getBoundingClientRect();
    const clickNdc =
      document.pointerLockElement === canvas || rect.width <= 0 || rect.height <= 0
        ? { x: 0, y: 0 }
        : {
            x: ((event.clientX - rect.left) / rect.width) * 2 - 1,
            y: -((event.clientY - rect.top) / rect.height) * 2 + 1,
          };
    pointerNdc = clickNdc;
    triggerTerraformingAction(activeActionKind, clickNdc);
  });

  // Global keyboard shortcuts (action hotkeys & HUD toggles)
  window.addEventListener('keydown', (event) => {
    if (isEditableTarget(event.target)) {
      return;
    }
    if (event.repeat) {
      return;
    }
    switch (event.code) {
      case 'Digit1':
        triggerTerraformingAction('Dig');
        break;
      case 'Digit2':
        triggerTerraformingAction('Drop');
        break;
      case 'Digit3':
        triggerTerraformingAction('Flatten');
        break;
      case 'Escape':
        if (joined && activeAction) {
          wsClient.send({ type: 'CancelAction' });
        }
        break;
      case 'KeyK':
        toggleSkills();
        break;
      case 'KeyG':
        toggleGrid();
        break;
      case 'KeyV':
        toggleCamera();
        break;
    }
  });

  window.addEventListener('resize', () => {
    sceneRenderer.resize(window.innerWidth, window.innerHeight);
  });

  // Main render & simulation loop
  let lastFrameMs = performance.now();

  const tick = (nowMs: number): void => {
    const rawDt = Math.max(0, (nowMs - lastFrameMs) / 1000);
    lastFrameMs = nowMs;
    const stepDt = Math.min(rawDt, 0.25);

    chunkMeshManager.rebuildDirtyChunks(world, CHUNKS_REBUILT_PER_FRAME);

    if (joined) {
      const pose = playerController.update(stepDt, world);
      pendingMoveDt += stepDt;

      const elapsedSinceSendMs = nowMs - lastMoveSentAtMs;
      const poseChanged =
        Math.abs(pose.x - lastSentX) > 1e-4 ||
        Math.abs(pose.z - lastSentZ) > 1e-4 ||
        Math.abs(pose.yaw - lastSentYaw) > 1e-4 ||
        pose.sprinting !== lastSentSprinting;

      if (
        elapsedSinceSendMs >= MOVE_SEND_INTERVAL_MS &&
        (poseChanged || elapsedSinceSendMs >= MOVE_HEARTBEAT_INTERVAL_MS)
      ) {
        const dtToSend = Math.max(pendingMoveDt, 0.001);
        wsClient.send({
          type: 'Move',
          x: pose.x,
          z: pose.z,
          yaw: pose.yaw,
          sprinting: pose.sprinting,
          dt: dtToSend,
        });
        lastMoveSentAtMs = nowMs;
        lastSentX = pose.x;
        lastSentZ = pose.z;
        lastSentYaw = pose.yaw;
        lastSentSprinting = pose.sprinting;
        pendingMoveDt = 0;
      }
    }

    remotePlayersView.interpolate(stepDt);
    playerController.applyCamera(sceneRenderer.getCamera(), world);

    if (joined) {
      refreshTargetInspection();
      hud.updateWorldStatus(
        playerController.getPosition(),
        countLoadedChunks(world),
        1 + remotePlayersView.getCount(),
      );
    }

    sceneRenderer.render();
    requestAnimationFrame(tick);
  };

  requestAnimationFrame(tick);
}

bootstrap();
