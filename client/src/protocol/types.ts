/** Canonical terrain surface material matching `birdu::SurfaceType`. */
export type SurfaceType = 'Grass' | 'Dirt' | 'Rock';

/** Vertex coordinate in the 257x257 world heightmap. */
export interface VertexCoord {
  x: number;
  z: number;
}

/** Tile coordinate in the 256x256 world tile grid. */
export interface TileCoord {
  x: number;
  z: number;
}

/** Chunk coordinate in the 8x8 world chunk grid. */
export interface ChunkCoord {
  cx: number;
  cz: number;
}

/** Supported terraforming actions matching `birdu::ActionKind`. */
export type ActionKind = 'Dig' | 'Drop' | 'Flatten';

/** Terraforming target matching serde-tagged `birdu::ActionTarget`. */
export type ActionTarget =
  | {
      kind: 'Corner';
      x: number;
      z: number;
    }
  | {
      kind: 'Tile';
      x: number;
      z: number;
    };

/** Character skill and characteristic identifiers matching `birdu::SkillId`. */
export type SkillId =
  | 'BodyStrength'
  | 'BodyStamina'
  | 'BodyControl'
  | 'MindLogic'
  | 'MindSpeed'
  | 'SoulStrength'
  | 'SoulDepth'
  | 'Digging';

/** Single character skill formatted for HUD display. */
export interface SkillEntry {
  id: SkillId;
  name: string;
  value: number;
  formatted: string;
}

/** Public player state replicated to all connected clients. */
export interface PlayerPublicState {
  id: string;
  display_name: string;
  x: number;
  y: number;
  z: number;
  yaw: number;
  sprinting: boolean;
}

/** Private authoritative player state sent to the owning client. */
export interface PlayerPrivateState {
  stamina: number;
  max_stamina: number;
  dirt_count: number;
  dirt_avg_ql: number;
  carry_capacity: number;
  shovel_ql: number;
  skills: SkillEntry[];
}

/** Initial session handshake payload sent after a successful Join. */
export interface WelcomeMsg {
  self_player: PlayerPublicState;
  private_state: PlayerPrivateState;
  other_players: PlayerPublicState[];
  world_chunks: number;
}

/** Gzip-compressed snapshot for one 32x32 tile chunk. */
export interface ChunkSnapshotMsg {
  cx: number;
  cz: number;
  gzip_bytes: number[];
}

/** Recomputed surface material for a tile affected by a vertex height edit. */
export interface TileSurfaceUpdate {
  x: number;
  z: number;
  surface: SurfaceType;
}

/** Authoritative terrain corner mutation broadcast to connected clients. */
export interface CornerDeltaMsg {
  x: number;
  z: number;
  new_soil: number;
  delta: number;
  surface_updates: TileSurfaceUpdate[];
}

/** Active terraforming channel progress update. */
export interface ActionProgressMsg {
  kind: ActionKind;
  target: ActionTarget;
  remaining_secs: number;
  total_secs: number;
}

/** Completion outcome of a terraforming action matching `birdu::ActionOutcome`. */
export interface ActionOutcome {
  succeeded: boolean;
  message: string;
  corner_delta: [VertexCoord, number] | null;
  xp_gained: [SkillId, number][];
}

/** Client-to-server WebSocket JSON message matching `birdu_protocol::ClientMsg`. */
export type ClientMsg =
  | {
      type: 'Join';
      nickname: string;
    }
  | {
      type: 'Move';
      x: number;
      z: number;
      yaw: number;
      sprinting: boolean;
      dt: number;
    }
  | {
      type: 'RequestAction';
      kind: ActionKind;
      target: ActionTarget;
    }
  | {
      type: 'CancelAction';
    }
  | {
      type: 'DevCommand';
      command: string;
    };

/** Server-to-client WebSocket JSON message matching `birdu_protocol::ServerMsg`. */
export type ServerMsg =
  | ({ type: 'Welcome' } & WelcomeMsg)
  | {
      type: 'JoinRejected';
      reason: string;
    }
  | ({ type: 'ChunkSnapshot' } & ChunkSnapshotMsg)
  | ({ type: 'CornerDelta' } & CornerDeltaMsg)
  | ({ type: 'PlayerJoined' } & PlayerPublicState)
  | {
      type: 'PlayerMoved';
      id: string;
      x: number;
      y: number;
      z: number;
      yaw: number;
      sprinting: boolean;
    }
  | {
      type: 'PlayerLeft';
      id: string;
    }
  | ({ type: 'PrivateState' } & PlayerPrivateState)
  | ({ type: 'ActionProgress' } & ActionProgressMsg)
  | ({ type: 'ActionResult' } & ActionOutcome)
  | {
      type: 'ForcePosition';
      x: number;
      y: number;
      z: number;
      reason: string;
    }
  | {
      type: 'ServerNotice';
      message: string;
    };
