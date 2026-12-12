//! Authoritative multiplayer world state, 20 Hz simulation tick, and dev commands.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use birdu::{
    affected_chunks_for_vertex, decode_chunk_gzip, encode_chunk_gzip, execute_action_completion,
    generate_world, resync_ground_y, spawn_position, validate_action_start, validate_movement,
    ActionError, ActionOutcome, BalanceConfig, ChunkCoord, DirtInventory, MoveResult,
    MovementState, PlayerActionState, Shovel, SkillId, SkillSet, TileCoord, VertexCoord, WorldGrid,
    ACTION_CANCEL_MOVE_M, CHUNK_TILES, WORLD_CHUNKS, WORLD_TILES,
};
use birdu_protocol::{
    normalize_nickname, validate_display_nickname, ActionProgressMsg, ChunkSnapshotMsg, ClientMsg,
    CornerDeltaMsg, PlayerPrivateState, PlayerPublicState, ServerMsg, TileSurfaceUpdate,
    WelcomeMsg,
};

use crate::store::{PersistedPlayer, StoreError, WorldStore};

const AUTO_FLUSH_INTERVAL_SECS: f32 = 5.0;
const STATIONARY_STAMINA_REGEN_PER_SEC: f32 = 8.0;
const MOVING_STAMINA_REGEN_PER_SEC: f32 = 3.0;
const SPRINT_STAMINA_REGEN_PER_SEC: f32 = 1.0;

/// Unique identifier assigned to a connected client session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientId(pub u64);

/// Runtime configuration for `birdu-server`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// TCP port to listen on (`0` selects an ephemeral port).
    pub port: u16,
    /// Path to the SQLite database file.
    pub db_path: PathBuf,
    /// Optional directory containing static frontend files.
    pub static_dir: Option<PathBuf>,
    /// Default world generation seed used when initializing a new database.
    pub seed: u64,
    /// Enables PoC developer commands (`/setskill`, `/givedirt`, `/tp`).
    pub dev_commands: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            port: 7770,
            db_path: PathBuf::from("data/world.db"),
            static_dir: None,
            seed: 42,
            dev_commands: false,
        }
    }
}

/// Outbound server message addressed to a single connected client.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetedMsg {
    /// Target client connection identifier.
    pub client_id: ClientId,
    /// Protocol payload to transmit.
    pub msg: ServerMsg,
}

#[derive(Debug, Clone)]
struct PlayerSession {
    nickname_key: String,
    display_name: String,
    movement: MovementState,
    yaw: f32,
    sprinting: bool,
    action_state: PlayerActionState,
    moved_this_tick: bool,
}

impl PlayerSession {
    fn public_state(&self) -> PlayerPublicState {
        PlayerPublicState {
            id: self.nickname_key.clone(),
            display_name: self.display_name.clone(),
            x: self.movement.x,
            y: self.movement.y,
            z: self.movement.z,
            yaw: self.yaw,
            sprinting: self.sprinting,
        }
    }

    fn private_state(&self) -> PlayerPrivateState {
        PlayerPrivateState::from_parts(
            self.action_state.stamina,
            &self.action_state.skills,
            &self.action_state.dirt,
            &self.action_state.shovel,
        )
    }

    fn to_persisted(&self) -> PersistedPlayer {
        PersistedPlayer {
            nickname_key: self.nickname_key.clone(),
            display_name: self.display_name.clone(),
            x: self.movement.x,
            y: self.movement.y,
            z: self.movement.z,
            yaw: self.yaw,
            stamina: self.action_state.stamina,
            skills: self.action_state.skills,
            dirt: self.action_state.dirt,
            shovel: self.action_state.shovel,
        }
    }

    fn player_moved_msg(&self) -> ServerMsg {
        ServerMsg::PlayerMoved {
            id: self.nickname_key.clone(),
            x: self.movement.x,
            y: self.movement.y,
            z: self.movement.z,
            yaw: self.yaw,
            sprinting: self.sprinting,
        }
    }
}

/// Authoritative in-memory world state and connected player sessions.
pub struct WorldRuntime {
    store: Box<dyn WorldStore>,
    grid: WorldGrid,
    dev_commands: bool,
    balance: BalanceConfig,
    players: HashMap<ClientId, PlayerSession>,
    online_nicknames: HashMap<String, ClientId>,
    dirty_chunks: HashSet<ChunkCoord>,
    chunk_cache: Vec<Option<Vec<u8>>>,
    flush_elapsed_secs: f32,
    forced_rolls: VecDeque<f64>,
    rng_state: u64,
}

impl WorldRuntime {
    /// Initializes the runtime from `store`, generating terrain from the persisted or default seed
    /// and reapplying any saved modified chunks.
    pub fn new(
        mut store: Box<dyn WorldStore>,
        seed: u64,
        dev_commands: bool,
    ) -> Result<Self, StoreError> {
        let meta = store.load_or_init_world(seed)?;
        if usize::from(meta.world_chunks) != WORLD_CHUNKS {
            return Err(StoreError::CorruptData(format!(
                "unsupported world_chunks {} (expected {WORLD_CHUNKS})",
                meta.world_chunks
            )));
        }
        let mut grid = generate_world(meta.seed);

        let saved_chunks = store.load_saved_chunks()?;
        let mut decoded_chunks = Vec::with_capacity(saved_chunks.len());
        let mut chunk_cache = vec![None; WORLD_CHUNKS * WORLD_CHUNKS];

        for (coord, bytes) in saved_chunks {
            let payload = decode_chunk_gzip(&bytes)?;
            if payload.cx != coord.cx || payload.cz != coord.cz {
                return Err(StoreError::CorruptData(format!(
                    "chunk header ({}, {}) mismatches key ({}, {})",
                    payload.cx, payload.cz, coord.cx, coord.cz
                )));
            }
            let idx = usize::from(coord.cz) * WORLD_CHUNKS + usize::from(coord.cx);
            chunk_cache[idx] = Some(bytes);
            decoded_chunks.push(payload);
        }

        // Apply all vertex soil heights first, then restore exact tile surfaces across saved chunks.
        let chunk_stride_v = CHUNK_TILES + 1;
        for payload in &decoded_chunks {
            let base_x = usize::from(payload.cx) * CHUNK_TILES;
            let base_z = usize::from(payload.cz) * CHUNK_TILES;
            for lz in 0..chunk_stride_v {
                for lx in 0..chunk_stride_v {
                    let v = VertexCoord {
                        x: (base_x + lx) as u16,
                        z: (base_z + lz) as u16,
                    };
                    let soil = payload.soil[lz * chunk_stride_v + lx];
                    grid.set_vertex_soil(v, soil)
                        .map_err(|e| StoreError::CorruptData(format!("invalid chunk soil: {e}")))?;
                }
            }
        }
        for payload in &decoded_chunks {
            let base_x = usize::from(payload.cx) * CHUNK_TILES;
            let base_z = usize::from(payload.cz) * CHUNK_TILES;
            for lz in 0..CHUNK_TILES {
                for lx in 0..CHUNK_TILES {
                    let t = TileCoord {
                        x: (base_x + lx) as u16,
                        z: (base_z + lz) as u16,
                    };
                    let surface = payload.surfaces[lz * CHUNK_TILES + lx];
                    grid.set_tile_surface(t, surface);
                }
            }
        }

        let rng_state = meta.seed ^ 0x9E37_79B9_7F4A_7C15;
        Ok(Self {
            store,
            grid,
            dev_commands,
            balance: BalanceConfig::default(),
            players: HashMap::new(),
            online_nicknames: HashMap::new(),
            dirty_chunks: HashSet::new(),
            chunk_cache,
            flush_elapsed_secs: 0.0,
            forced_rolls: VecDeque::new(),
            rng_state,
        })
    }

    /// Processes a single incoming client message and returns outbound targeted messages.
    pub fn handle_client_msg(&mut self, id: ClientId, msg: ClientMsg) -> Vec<TargetedMsg> {
        match msg {
            ClientMsg::Join { nickname } => self.handle_join(id, &nickname),
            other => {
                if !self.players.contains_key(&id) {
                    return vec![TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: "Please join with a nickname first.".to_string(),
                        },
                    }];
                }
                match other {
                    ClientMsg::Move {
                        x,
                        z,
                        yaw,
                        sprinting,
                        dt,
                    } => self.handle_move(id, x, z, yaw, sprinting, dt),
                    ClientMsg::RequestAction { kind, target } => {
                        self.handle_request_action(id, kind, target)
                    }
                    ClientMsg::CancelAction => self.handle_cancel_action(id),
                    ClientMsg::DevCommand { command } => self.handle_dev_command(id, &command),
                    ClientMsg::Join { .. } => unreachable!(),
                }
            }
        }
    }

    /// Removes a disconnected client session, persists its player record if joined, and broadcasts `PlayerLeft`.
    pub fn disconnect(&mut self, id: ClientId) -> Vec<TargetedMsg> {
        let Some(player) = self.players.remove(&id) else {
            return Vec::new();
        };
        self.online_nicknames.remove(&player.nickname_key);

        if let Err(err) = self.store.save_player(&player.to_persisted()) {
            eprintln!(
                "failed to save disconnecting player '{}': {err}",
                player.nickname_key
            );
        }
        if let Err(err) = self.flush() {
            eprintln!("failed to flush world on player disconnect: {err}");
        }

        let mut out = Vec::with_capacity(self.players.len());
        self.broadcast_to_all(
            ServerMsg::PlayerLeft {
                id: player.nickname_key,
            },
            &mut out,
        );
        out
    }

    /// Advances the authoritative simulation by `dt_secs`, completing actions, regenerating stamina,
    /// resyncing standing player heights, and flushing dirty state every 5 seconds.
    pub fn tick(&mut self, dt_secs: f32) -> Vec<TargetedMsg> {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return Vec::new();
        }

        let mut out = Vec::new();
        let client_ids = self.sorted_client_ids();

        for cid in &client_ids {
            self.tick_player_action(*cid, dt_secs, &mut out);
        }

        for cid in &client_ids {
            self.tick_player_stamina(*cid, dt_secs, &mut out);
        }

        self.flush_elapsed_secs += dt_secs;
        if self.flush_elapsed_secs >= AUTO_FLUSH_INTERVAL_SECS {
            self.flush_elapsed_secs %= AUTO_FLUSH_INTERVAL_SECS;
            if let Err(err) = self.flush() {
                eprintln!("periodic world flush failed: {err}");
            }
        }

        out
    }

    /// Persists all dirty chunks and online players to `WorldStore` and checkpoints the WAL.
    pub fn flush(&mut self) -> Result<(), StoreError> {
        if !self.dirty_chunks.is_empty() {
            let mut coords: Vec<ChunkCoord> = self.dirty_chunks.iter().copied().collect();
            coords.sort_by_key(|c| (c.cz, c.cx));

            let mut batch = Vec::with_capacity(coords.len());
            for coord in coords {
                let bytes = self.encoded_chunk_bytes(coord)?;
                batch.push((coord, bytes));
            }
            self.store.save_chunks_batch(&batch)?;
            self.dirty_chunks.clear();
        }

        let mut players_to_save: Vec<PersistedPlayer> = self
            .players
            .values()
            .map(PlayerSession::to_persisted)
            .collect();
        players_to_save.sort_by(|a, b| a.nickname_key.cmp(&b.nickname_key));
        for player in &players_to_save {
            self.store.save_player(player)?;
        }

        self.store.flush_all()?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn set_rng_seed(&mut self, seed: u64) {
        self.rng_state = seed;
    }

    #[cfg(test)]
    pub(crate) fn push_forced_roll(&mut self, roll: f64) {
        self.forced_rolls.push_back(roll);
    }

    #[cfg(test)]
    pub(crate) fn dirty_chunks(&self) -> Vec<ChunkCoord> {
        let mut chunks: Vec<_> = self.dirty_chunks.iter().copied().collect();
        chunks.sort_by_key(|c| (c.cz, c.cx));
        chunks
    }

    #[cfg(test)]
    pub(crate) fn vertex_soil(&self, v: VertexCoord) -> Option<i16> {
        self.grid.vertex_soil(v)
    }

    #[cfg(test)]
    pub(crate) fn ground_height_m(&self, x: f32, z: f32) -> Option<f32> {
        self.grid.ground_height_m(x, z)
    }

    fn sorted_client_ids(&self) -> Vec<ClientId> {
        let mut ids: Vec<ClientId> = self.players.keys().copied().collect();
        ids.sort();
        ids
    }

    fn broadcast_to_all(&self, msg: ServerMsg, out: &mut Vec<TargetedMsg>) {
        for cid in self.sorted_client_ids() {
            out.push(TargetedMsg {
                client_id: cid,
                msg: msg.clone(),
            });
        }
    }

    fn broadcast_except(&self, skip: ClientId, msg: ServerMsg, out: &mut Vec<TargetedMsg>) {
        for cid in self.sorted_client_ids() {
            if cid != skip {
                out.push(TargetedMsg {
                    client_id: cid,
                    msg: msg.clone(),
                });
            }
        }
    }

    fn encoded_chunk_bytes(&mut self, coord: ChunkCoord) -> Result<Vec<u8>, StoreError> {
        let idx = usize::from(coord.cz) * WORLD_CHUNKS + usize::from(coord.cx);
        if let Some(cached) = self.chunk_cache.get(idx).and_then(|c| c.as_ref()) {
            return Ok(cached.clone());
        }
        let encoded = encode_chunk_gzip(&self.grid, coord)?;
        if let Some(slot) = self.chunk_cache.get_mut(idx) {
            *slot = Some(encoded.clone());
        }
        Ok(encoded)
    }

    fn invalidate_chunk_cache(&mut self, coord: ChunkCoord) {
        let idx = usize::from(coord.cz) * WORLD_CHUNKS + usize::from(coord.cx);
        if let Some(slot) = self.chunk_cache.get_mut(idx) {
            *slot = None;
        }
    }

    fn next_roll(&mut self) -> f64 {
        if let Some(roll) = self.forced_rolls.pop_front() {
            return roll;
        }
        self.rng_state = self.rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        ((z >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn handle_join(&mut self, id: ClientId, raw_nickname: &str) -> Vec<TargetedMsg> {
        if self.players.contains_key(&id) {
            return vec![TargetedMsg {
                client_id: id,
                msg: ServerMsg::JoinRejected {
                    reason: "Connection has already joined the world.".to_string(),
                },
            }];
        }

        let nickname_key = match normalize_nickname(raw_nickname) {
            Ok(key) => key,
            Err(err) => {
                return vec![TargetedMsg {
                    client_id: id,
                    msg: ServerMsg::JoinRejected {
                        reason: err.to_string(),
                    },
                }];
            }
        };
        let display_name = match validate_display_nickname(raw_nickname) {
            Ok(name) => name,
            Err(err) => {
                return vec![TargetedMsg {
                    client_id: id,
                    msg: ServerMsg::JoinRejected {
                        reason: err.to_string(),
                    },
                }];
            }
        };

        if self.online_nicknames.contains_key(&nickname_key) {
            return vec![TargetedMsg {
                client_id: id,
                msg: ServerMsg::JoinRejected {
                    reason: format!("Nickname '{display_name}' is already online."),
                },
            }];
        }

        let loaded = match self.store.load_player(&nickname_key) {
            Ok(p) => p,
            Err(err) => {
                return vec![TargetedMsg {
                    client_id: id,
                    msg: ServerMsg::JoinRejected {
                        reason: format!("Failed to load player record: {err}"),
                    },
                }];
            }
        };

        let session = match loaded {
            Some(persisted) => {
                let world_limit = WORLD_TILES as f32;
                let (x, y, z) = if persisted.x.is_finite()
                    && persisted.z.is_finite()
                    && (0.0..world_limit).contains(&persisted.x)
                    && (0.0..world_limit).contains(&persisted.z)
                {
                    let mut mv = MovementState {
                        x: persisted.x,
                        y: persisted.y,
                        z: persisted.z,
                    };
                    resync_ground_y(&self.grid, &mut mv);
                    (mv.x, mv.y, mv.z)
                } else {
                    spawn_position(&self.grid)
                };
                let yaw = if persisted.yaw.is_finite() {
                    persisted.yaw
                } else {
                    0.0
                };
                let max_stam = persisted.skills.max_stamina() as f32;
                let stamina = if persisted.stamina.is_finite() {
                    persisted.stamina.clamp(0.0, max_stam)
                } else {
                    max_stam
                };
                let mut action_state = PlayerActionState::new(
                    x,
                    z,
                    persisted.skills,
                    persisted.dirt,
                    persisted.shovel,
                );
                action_state.stamina = stamina;
                PlayerSession {
                    nickname_key: nickname_key.clone(),
                    display_name,
                    movement: MovementState { x, y, z },
                    yaw,
                    sprinting: false,
                    action_state,
                    moved_this_tick: false,
                }
            }
            None => {
                let (x, y, z) = spawn_position(&self.grid);
                let skills = SkillSet::default();
                let action_state = PlayerActionState::new(
                    x,
                    z,
                    skills,
                    DirtInventory::default(),
                    Shovel::default(),
                );
                let session = PlayerSession {
                    nickname_key: nickname_key.clone(),
                    display_name,
                    movement: MovementState { x, y, z },
                    yaw: 0.0,
                    sprinting: false,
                    action_state,
                    moved_this_tick: false,
                };
                if let Err(err) = self.store.save_player(&session.to_persisted()) {
                    eprintln!("failed to save initial player record: {err}");
                }
                session
            }
        };

        let mut other_players: Vec<PlayerPublicState> = self
            .players
            .values()
            .map(PlayerSession::public_state)
            .collect();
        other_players.sort_by(|a, b| a.id.cmp(&b.id));

        let self_public = session.public_state();
        let welcome = ServerMsg::Welcome(WelcomeMsg {
            self_player: self_public.clone(),
            private_state: session.private_state(),
            other_players,
            world_chunks: WORLD_CHUNKS as u8,
        });

        self.online_nicknames.insert(nickname_key, id);
        self.players.insert(id, session);

        let mut out = Vec::with_capacity(1 + WORLD_CHUNKS * WORLD_CHUNKS + self.players.len());
        out.push(TargetedMsg {
            client_id: id,
            msg: welcome,
        });

        for cz in 0..WORLD_CHUNKS as u8 {
            for cx in 0..WORLD_CHUNKS as u8 {
                let coord = ChunkCoord { cx, cz };
                match self.encoded_chunk_bytes(coord) {
                    Ok(gzip_bytes) => {
                        out.push(TargetedMsg {
                            client_id: id,
                            msg: ServerMsg::ChunkSnapshot(ChunkSnapshotMsg { cx, cz, gzip_bytes }),
                        });
                    }
                    Err(err) => {
                        out.push(TargetedMsg {
                            client_id: id,
                            msg: ServerMsg::ServerNotice {
                                message: format!("Failed to encode chunk ({cx}, {cz}): {err}"),
                            },
                        });
                    }
                }
            }
        }

        self.broadcast_except(id, ServerMsg::PlayerJoined(self_public), &mut out);
        out
    }

    fn handle_move(
        &mut self,
        id: ClientId,
        x: f32,
        z: f32,
        yaw: f32,
        sprinting: bool,
        dt: f32,
    ) -> Vec<TargetedMsg> {
        let Some(player) = self.players.get(&id) else {
            return Vec::new();
        };
        if !yaw.is_finite() {
            return vec![TargetedMsg {
                client_id: id,
                msg: ServerMsg::ForcePosition {
                    x: player.movement.x,
                    y: player.movement.y,
                    z: player.movement.z,
                    reason: "non-finite yaw".to_string(),
                },
            }];
        }

        let body_strength = player.action_state.skills.get(SkillId::BodyStrength);
        let res = validate_movement(
            &self.grid,
            &player.movement,
            x,
            z,
            dt,
            sprinting,
            body_strength,
        );

        match res {
            MoveResult::Rejected { reason, rollback } => vec![TargetedMsg {
                client_id: id,
                msg: ServerMsg::ForcePosition {
                    x: rollback.x,
                    y: rollback.y,
                    z: rollback.z,
                    reason: reason.to_string(),
                },
            }],
            MoveResult::Accepted {
                x: nx,
                y: ny,
                z: nz,
            } => {
                let mut out = Vec::new();
                let (moved_msg, cancelled_outcome) = {
                    let player = self.players.get_mut(&id).expect("player exists");
                    let dist = (nx - player.movement.x).hypot(nz - player.movement.z);
                    if dist > 1e-4 {
                        player.moved_this_tick = true;
                    }
                    player.movement = MovementState {
                        x: nx,
                        y: ny,
                        z: nz,
                    };
                    player.yaw = yaw;
                    player.sprinting = sprinting;
                    player.action_state.x = nx;
                    player.action_state.z = nz;

                    let mut cancelled = None;
                    if let Some(pending) = player.action_state.active_action {
                        let from_start = (nx - pending.start_x).hypot(nz - pending.start_z);
                        if !from_start.is_finite() || from_start > ACTION_CANCEL_MOVE_M {
                            player.action_state.active_action = None;
                            cancelled = Some(ActionOutcome {
                                succeeded: false,
                                message: ActionError::MovedTooFar.to_string(),
                                corner_delta: None,
                                xp_gained: Vec::new(),
                            });
                        }
                    }

                    (player.player_moved_msg(), cancelled)
                };

                if let Some(outcome) = cancelled_outcome {
                    out.push(TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ActionResult(outcome),
                    });
                }
                self.broadcast_to_all(moved_msg, &mut out);
                out
            }
        }
    }

    fn handle_request_action(
        &mut self,
        id: ClientId,
        kind: birdu::ActionKind,
        target: birdu::ActionTarget,
    ) -> Vec<TargetedMsg> {
        let Some(player) = self.players.get_mut(&id) else {
            return Vec::new();
        };

        match validate_action_start(&self.grid, &player.action_state, kind, target) {
            Ok(pending) => {
                player.action_state.active_action = Some(pending);
                vec![TargetedMsg {
                    client_id: id,
                    msg: ServerMsg::ActionProgress(ActionProgressMsg {
                        kind: pending.kind,
                        target: pending.target,
                        remaining_secs: pending.remaining_secs,
                        total_secs: pending.total_secs,
                    }),
                }]
            }
            Err(err) => vec![TargetedMsg {
                client_id: id,
                msg: ServerMsg::ServerNotice {
                    message: err.to_string(),
                },
            }],
        }
    }

    fn handle_cancel_action(&mut self, id: ClientId) -> Vec<TargetedMsg> {
        let Some(player) = self.players.get_mut(&id) else {
            return Vec::new();
        };
        if player.action_state.active_action.take().is_some() {
            vec![TargetedMsg {
                client_id: id,
                msg: ServerMsg::ActionResult(ActionOutcome {
                    succeeded: false,
                    message: "Action cancelled.".to_string(),
                    corner_delta: None,
                    xp_gained: Vec::new(),
                }),
            }]
        } else {
            Vec::new()
        }
    }

    fn handle_dev_command(&mut self, id: ClientId, raw_command: &str) -> Vec<TargetedMsg> {
        if !self.dev_commands {
            return vec![TargetedMsg {
                client_id: id,
                msg: ServerMsg::ServerNotice {
                    message: "Permission denied: developer commands are disabled on this server."
                        .to_string(),
                },
            }];
        }

        let cmd = raw_command.trim();
        let cmd = cmd.strip_prefix('/').unwrap_or(cmd);
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let op = parts.first().map(|s| s.to_ascii_lowercase());

        match op.as_deref() {
            Some("setskill") if parts.len() >= 3 => {
                let skill_name = parts[1..parts.len() - 1].join("");
                let Some(skill_id) = SkillId::from_str_insensitive(&skill_name) else {
                    return vec![TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: format!("Unknown skill '{}'.", parts[1]),
                        },
                    }];
                };
                let Ok(value) = parts[parts.len() - 1].parse::<f64>() else {
                    return vec![TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: "Invalid skill value; expected a finite number.".to_string(),
                        },
                    }];
                };
                if !value.is_finite() {
                    return vec![TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: "Invalid skill value; expected a finite number.".to_string(),
                        },
                    }];
                }

                let player = self.players.get_mut(&id).expect("player exists");
                player.action_state.skills.set_clamped(skill_id, value);
                let max_stam = player.action_state.skills.max_stamina() as f32;
                player.action_state.stamina = player.action_state.stamina.min(max_stam);
                let applied = player.action_state.skills.get(skill_id);
                let private = player.private_state();
                vec![
                    TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::PrivateState(private),
                    },
                    TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: format!(
                                "Set {} to {}.",
                                skill_id.name(),
                                SkillSet::format_skill(applied)
                            ),
                        },
                    },
                ]
            }
            Some("givedirt") if parts.len() == 2 => {
                let Ok(count) = parts[1].parse::<u32>() else {
                    return vec![TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: "Invalid dirt count; expected a non-negative integer."
                                .to_string(),
                        },
                    }];
                };
                let player = self.players.get_mut(&id).expect("player exists");
                let cap = player.action_state.skills.carry_capacity();
                let space = cap.saturating_sub(player.action_state.dirt.count);
                let to_add = count.min(space);
                if to_add == 0 && count > 0 {
                    return vec![TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: format!("Dirt inventory is full (capacity {cap})."),
                        },
                    }];
                }
                let ql = player.action_state.shovel.ql;
                player.action_state.dirt.add_dirt(to_add, ql, cap);
                let private = player.private_state();
                let total = player.action_state.dirt.count;
                vec![
                    TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::PrivateState(private),
                    },
                    TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: format!(
                                "Added {to_add} dirt unit(s) (carrying {total}/{cap})."
                            ),
                        },
                    },
                ]
            }
            Some("tp") if parts.len() == 3 => {
                let (Ok(x), Ok(z)) = (parts[1].parse::<f32>(), parts[2].parse::<f32>()) else {
                    return vec![TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: "Invalid teleport coordinates.".to_string(),
                        },
                    }];
                };
                let world_max = WORLD_TILES as f32;
                if !x.is_finite()
                    || !z.is_finite()
                    || x < 0.0
                    || x >= world_max
                    || z < 0.0
                    || z >= world_max
                {
                    return vec![TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: format!(
                                "Teleport coordinates must be within [0.0, {world_max})."
                            ),
                        },
                    }];
                }
                let Some(y) = self.grid.ground_height_m(x, z) else {
                    return vec![TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ServerNotice {
                            message: "Teleport coordinates are outside the world grid."
                                .to_string(),
                        },
                    }];
                };

                let mut out = Vec::new();
                let (moved_msg, cancelled) = {
                    let player = self.players.get_mut(&id).expect("player exists");
                    player.movement = MovementState { x, y, z };
                    player.sprinting = false;
                    player.action_state.x = x;
                    player.action_state.z = z;
                    let cancelled = player.action_state.active_action.take().is_some();
                    (player.player_moved_msg(), cancelled)
                };

                if cancelled {
                    out.push(TargetedMsg {
                        client_id: id,
                        msg: ServerMsg::ActionResult(ActionOutcome {
                            succeeded: false,
                            message: "Action cancelled by teleport.".to_string(),
                            corner_delta: None,
                            xp_gained: Vec::new(),
                        }),
                    });
                }
                out.push(TargetedMsg {
                    client_id: id,
                    msg: ServerMsg::ForcePosition {
                        x,
                        y,
                        z,
                        reason: "Teleported by developer command.".to_string(),
                    },
                });
                self.broadcast_to_all(moved_msg, &mut out);
                out.push(TargetedMsg {
                    client_id: id,
                    msg: ServerMsg::ServerNotice {
                        message: format!("Teleported to ({x:.2}, {y:.2}, {z:.2})."),
                    },
                });
                out
            }
            _ => vec![TargetedMsg {
                client_id: id,
                msg: ServerMsg::ServerNotice {
                    message: "Unknown or invalid command. Usage: /setskill <name> <val>, /givedirt <n>, /tp <x> <z>".to_string(),
                },
            }],
        }
    }

    fn tick_player_action(&mut self, id: ClientId, dt_secs: f32, out: &mut Vec<TargetedMsg>) {
        let Some(mut pending) = self
            .players
            .get(&id)
            .and_then(|p| p.action_state.active_action)
        else {
            return;
        };

        let moved_dist = {
            let player = self.players.get(&id).expect("player exists");
            (player.action_state.x - pending.start_x).hypot(player.action_state.z - pending.start_z)
        };
        if !moved_dist.is_finite() || moved_dist > ACTION_CANCEL_MOVE_M {
            if let Some(player) = self.players.get_mut(&id) {
                player.action_state.active_action = None;
            }
            out.push(TargetedMsg {
                client_id: id,
                msg: ServerMsg::ActionResult(ActionOutcome {
                    succeeded: false,
                    message: ActionError::MovedTooFar.to_string(),
                    corner_delta: None,
                    xp_gained: Vec::new(),
                }),
            });
            return;
        }

        let ready = pending.advance(dt_secs);
        if !ready {
            if let Some(player) = self.players.get_mut(&id) {
                player.action_state.active_action = Some(pending);
            }
            out.push(TargetedMsg {
                client_id: id,
                msg: ServerMsg::ActionProgress(ActionProgressMsg {
                    kind: pending.kind,
                    target: pending.target,
                    remaining_secs: pending.remaining_secs,
                    total_secs: pending.total_secs,
                }),
            });
            return;
        }

        let roll = self.next_roll();
        let (completion_res, private_state) = {
            let player = self.players.get_mut(&id).expect("player exists");
            player.action_state.active_action = Some(pending);
            let res = execute_action_completion(
                &mut self.grid,
                &mut player.action_state,
                &pending,
                &self.balance,
                roll,
            );
            player.action_state.active_action = None;
            (res, player.private_state())
        };

        match completion_res {
            Ok(outcome) => {
                let corner_delta = outcome.corner_delta;
                out.push(TargetedMsg {
                    client_id: id,
                    msg: ServerMsg::ActionResult(outcome),
                });
                out.push(TargetedMsg {
                    client_id: id,
                    msg: ServerMsg::PrivateState(private_state),
                });
                if let Some((vertex, delta)) = corner_delta {
                    self.apply_corner_delta_effects(vertex, delta, out);
                }
            }
            Err(err) => {
                out.push(TargetedMsg {
                    client_id: id,
                    msg: ServerMsg::ActionResult(ActionOutcome {
                        succeeded: false,
                        message: err.to_string(),
                        corner_delta: None,
                        xp_gained: Vec::new(),
                    }),
                });
            }
        }
    }

    fn apply_corner_delta_effects(
        &mut self,
        vertex: VertexCoord,
        delta: i16,
        out: &mut Vec<TargetedMsg>,
    ) {
        let new_soil = self.grid.vertex_soil(vertex).unwrap_or(0);
        let max_tile = WORLD_TILES as u16;
        let x_start = vertex.x.saturating_sub(1);
        let x_end = vertex.x.min(max_tile - 1);
        let z_start = vertex.z.saturating_sub(1);
        let z_end = vertex.z.min(max_tile - 1);

        let mut surface_updates = Vec::with_capacity(4);
        for tz in z_start..=z_end {
            for tx in x_start..=x_end {
                let tile = TileCoord { x: tx, z: tz };
                if let Some(surface) = self.grid.tile_surface(tile) {
                    surface_updates.push(TileSurfaceUpdate {
                        x: tx,
                        z: tz,
                        surface,
                    });
                }
            }
        }

        self.broadcast_to_all(
            ServerMsg::CornerDelta(CornerDeltaMsg {
                x: vertex.x,
                z: vertex.z,
                new_soil,
                delta,
                surface_updates,
            }),
            out,
        );

        for chunk in affected_chunks_for_vertex(vertex) {
            self.dirty_chunks.insert(chunk);
            self.invalidate_chunk_cache(chunk);
        }

        let ids = self.sorted_client_ids();
        for cid in ids {
            let moved_msg = {
                let player = self.players.get_mut(&cid).expect("player exists");
                let prev_y = player.movement.y;
                resync_ground_y(&self.grid, &mut player.movement);
                if (player.movement.y - prev_y).abs() > 1e-6 {
                    Some(player.player_moved_msg())
                } else {
                    None
                }
            };
            if let Some(msg) = moved_msg {
                self.broadcast_to_all(msg, out);
            }
        }
    }

    fn tick_player_stamina(&mut self, id: ClientId, dt_secs: f32, out: &mut Vec<TargetedMsg>) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };

        let mut updated_private = None;
        if player.action_state.active_action.is_none() {
            let max_stam = player.action_state.skills.max_stamina() as f32;
            if player.action_state.stamina < max_stam {
                let rate = if player.moved_this_tick {
                    if player.sprinting {
                        SPRINT_STAMINA_REGEN_PER_SEC
                    } else {
                        MOVING_STAMINA_REGEN_PER_SEC
                    }
                } else {
                    STATIONARY_STAMINA_REGEN_PER_SEC
                };
                let prev = player.action_state.stamina;
                player.action_state.stamina = (prev + rate * dt_secs).min(max_stam);
                if (player.action_state.stamina - prev).abs() > 1e-5 {
                    updated_private = Some(player.private_state());
                }
            }
        }
        player.moved_this_tick = false;

        if let Some(private) = updated_private {
            out.push(TargetedMsg {
                client_id: id,
                msg: ServerMsg::PrivateState(private),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use birdu::{ActionKind, ActionTarget, SkillId, SkillSet, VertexCoord, DIG_STAMINA_COST};

    use super::*;
    use crate::store::SqliteWorldStore;

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);

    struct TempDb {
        dir: PathBuf,
        db_path: PathBuf,
    }

    impl TempDb {
        fn new(name: &str) -> Self {
            let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("birdu_ws_test_{name}_{}_{id}", std::process::id()));
            let db_path = dir.join("world.sqlite");
            Self { dir, db_path }
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn make_runtime(name: &str, dev_commands: bool) -> (TempDb, WorldRuntime) {
        let temp = TempDb::new(name);
        let store = SqliteWorldStore::open(&temp.db_path).expect("open sqlite store");
        let rt = WorldRuntime::new(Box::new(store), 42, dev_commands).expect("init runtime");
        (temp, rt)
    }

    fn extract_welcome(msgs: &[TargetedMsg], client: ClientId) -> WelcomeMsg {
        msgs.iter()
            .find_map(|m| {
                if m.client_id == client {
                    if let ServerMsg::Welcome(w) = &m.msg {
                        return Some(w.clone());
                    }
                }
                None
            })
            .expect("expected Welcome message")
    }

    #[test]
    fn duplicate_online_login_rejects_second_without_affecting_first() {
        let (_temp, mut rt) = make_runtime("dup_login", false);

        let msgs1 = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::Join {
                nickname: "Alice".to_string(),
            },
        );
        let welcome1 = extract_welcome(&msgs1, ClientId(1));
        assert_eq!(welcome1.self_player.id, "alice");
        assert_eq!(welcome1.self_player.display_name, "Alice");

        let chunk_count = msgs1
            .iter()
            .filter(|m| m.client_id == ClientId(1) && matches!(m.msg, ServerMsg::ChunkSnapshot(_)))
            .count();
        assert_eq!(chunk_count, WORLD_CHUNKS * WORLD_CHUNKS);

        // Duplicate normalized nickname must be rejected without touching Alice on ClientId(1)
        let msgs2 = rt.handle_client_msg(
            ClientId(2),
            ClientMsg::Join {
                nickname: " alice ".to_string(),
            },
        );
        assert_eq!(msgs2.len(), 1);
        assert_eq!(msgs2[0].client_id, ClientId(2));
        assert!(matches!(msgs2[0].msg, ServerMsg::JoinRejected { .. }));

        // Alice can still move uninterrupted
        let move_msgs = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::Move {
                x: welcome1.self_player.x + 0.1,
                z: welcome1.self_player.z,
                yaw: 0.5,
                sprinting: false,
                dt: 0.05,
            },
        );
        assert!(move_msgs.iter().any(|m| {
            m.client_id == ClientId(1)
                && matches!(m.msg, ServerMsg::PlayerMoved { ref id, .. } if id == "alice")
        }));

        // After disconnect, alice can log back in on a new ClientId
        let _ = rt.disconnect(ClientId(1));
        let rejoin = rt.handle_client_msg(
            ClientId(3),
            ClientMsg::Join {
                nickname: "alice".to_string(),
            },
        );
        let welcome3 = extract_welcome(&rejoin, ClientId(3));
        assert_eq!(welcome3.self_player.id, "alice");
    }

    #[test]
    fn tick_broadcasts_corner_delta_marks_border_chunks_dirty_resyncs_y_and_regens_stamina() {
        let (temp, mut rt) = make_runtime("tick_border_resync", true);

        let _ = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::Join {
                nickname: "Alice".to_string(),
            },
        );
        let _ = rt.handle_client_msg(
            ClientId(2),
            ClientMsg::Join {
                nickname: "Bob".to_string(),
            },
        );

        // Raise Alice's digging skill so border slope is always valid and teleport near chunk corner (32, 32)
        let _ = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::DevCommand {
                command: "/setskill digging 50".to_string(),
            },
        );
        let _ = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::DevCommand {
                command: "/tp 31.8 31.8".to_string(),
            },
        );
        let _ = rt.handle_client_msg(
            ClientId(2),
            ClientMsg::DevCommand {
                command: "/tp 32.2 32.2".to_string(),
            },
        );

        let bob_y_before = rt
            .ground_height_m(32.2, 32.2)
            .expect("bob ground height before dig");
        let corner = VertexCoord { x: 32, z: 32 };
        let soil_before = rt.vertex_soil(corner).expect("corner soil before");

        rt.push_forced_roll(0.0);
        let start_msgs = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::RequestAction {
                kind: ActionKind::Dig,
                target: ActionTarget::Corner(corner),
            },
        );
        assert!(start_msgs
            .iter()
            .any(|m| m.client_id == ClientId(1) && matches!(m.msg, ServerMsg::ActionProgress(_))));

        let mut all_tick_msgs = Vec::new();
        for _ in 0..100 {
            let tick_msgs = rt.tick(0.05);
            let done = tick_msgs
                .iter()
                .any(|m| matches!(m.msg, ServerMsg::ActionResult(_)));
            all_tick_msgs.extend(tick_msgs);
            if done {
                break;
            }
        }

        // Alice receives successful ActionResult
        let action_res = all_tick_msgs
            .iter()
            .find_map(|m| {
                if m.client_id == ClientId(1) {
                    if let ServerMsg::ActionResult(res) = &m.msg {
                        return Some(res.clone());
                    }
                }
                None
            })
            .expect("expected ActionResult for Alice");
        assert!(action_res.succeeded);
        assert_eq!(action_res.corner_delta, Some((corner, -1)));

        // Both Alice and Bob receive CornerDelta with all 4 adjacent tile surface updates
        for cid in [ClientId(1), ClientId(2)] {
            let delta = all_tick_msgs
                .iter()
                .find_map(|m| {
                    if m.client_id == cid {
                        if let ServerMsg::CornerDelta(d) = &m.msg {
                            return Some(d.clone());
                        }
                    }
                    None
                })
                .expect("expected CornerDelta broadcast");
            assert_eq!(delta.x, 32);
            assert_eq!(delta.z, 32);
            assert_eq!(delta.delta, -1);
            assert_eq!(delta.new_soil, soil_before - 1);
            assert_eq!(delta.surface_updates.len(), 4);
        }

        // All 4 border chunks around (32, 32) must be marked dirty
        assert_eq!(
            rt.dirty_chunks(),
            vec![
                ChunkCoord { cx: 0, cz: 0 },
                ChunkCoord { cx: 1, cz: 0 },
                ChunkCoord { cx: 0, cz: 1 },
                ChunkCoord { cx: 1, cz: 1 },
            ]
        );

        // Bob standing on tile (32, 32) must receive resynced PlayerMoved with lowered y
        let bob_expected_y = rt.ground_height_m(32.2, 32.2).unwrap();
        assert!(bob_expected_y < bob_y_before);
        let bob_resync = all_tick_msgs.iter().find_map(|m| {
            if m.client_id == ClientId(2) {
                if let ServerMsg::PlayerMoved { id, y, .. } = &m.msg {
                    if id == "bob" {
                        return Some(*y);
                    }
                }
            }
            None
        });
        assert!(
            bob_resync
                .map(|y| (y - bob_expected_y).abs() < 1e-5)
                .unwrap_or(false),
            "expected resynced PlayerMoved for Bob with y={bob_expected_y}, got {bob_resync:?}"
        );

        // Flush clears dirty chunks and persists all 4 border chunks to SQLite
        rt.flush().expect("flush should succeed");
        assert!(rt.dirty_chunks().is_empty());
        drop(rt);

        let reopened_store = SqliteWorldStore::open(&temp.db_path).expect("reopen sqlite");
        let saved_chunks = reopened_store
            .load_saved_chunks()
            .expect("load saved chunks");
        assert_eq!(saved_chunks.len(), 4);

        // Now verify stamina regenerates faster while stationary than while moving
        let (_temp2, mut rt2) = make_runtime("stamina_regen", true);
        let _ = rt2.handle_client_msg(
            ClientId(1),
            ClientMsg::Join {
                nickname: "Alice".to_string(),
            },
        );
        let w2 = extract_welcome(
            &rt2.handle_client_msg(
                ClientId(2),
                ClientMsg::Join {
                    nickname: "Bob".to_string(),
                },
            ),
            ClientId(2),
        );

        // Teleport both to flat center area and dig once each to spend DIG_STAMINA_COST
        let _ = rt2.handle_client_msg(
            ClientId(1),
            ClientMsg::DevCommand {
                command: "/tp 128.5 128.5".to_string(),
            },
        );
        let _ = rt2.handle_client_msg(
            ClientId(2),
            ClientMsg::DevCommand {
                command: "/tp 134.5 128.5".to_string(),
            },
        );
        rt2.push_forced_roll(0.0);
        let _ = rt2.handle_client_msg(
            ClientId(1),
            ClientMsg::RequestAction {
                kind: ActionKind::Dig,
                target: ActionTarget::Corner(VertexCoord { x: 128, z: 128 }),
            },
        );
        rt2.push_forced_roll(0.0);
        let _ = rt2.handle_client_msg(
            ClientId(2),
            ClientMsg::RequestAction {
                kind: ActionKind::Dig,
                target: ActionTarget::Corner(VertexCoord { x: 134, z: 128 }),
            },
        );
        for _ in 0..100 {
            let msgs = rt2.tick(0.05);
            if msgs
                .iter()
                .any(|m| m.client_id == ClientId(1) && matches!(m.msg, ServerMsg::ActionResult(_)))
            {
                break;
            }
        }

        // Alice stands still while Bob walks for 10 ticks
        let mut bob_x = 134.5f32;
        let bob_z = 128.5f32;
        let mut alice_stam = 0.0f32;
        let mut bob_stam = 0.0f32;
        for _ in 0..10 {
            bob_x += 0.2;
            let _ = rt2.handle_client_msg(
                ClientId(2),
                ClientMsg::Move {
                    x: bob_x,
                    z: bob_z,
                    yaw: 0.0,
                    sprinting: false,
                    dt: 0.05,
                },
            );
            for m in rt2.tick(0.05) {
                if let ServerMsg::PrivateState(ps) = m.msg {
                    if m.client_id == ClientId(1) {
                        alice_stam = ps.stamina;
                    } else if m.client_id == ClientId(2) {
                        bob_stam = ps.stamina;
                    }
                }
            }
        }

        let max_stam = w2.private_state.max_stamina;
        assert!(
            alice_stam > max_stam - DIG_STAMINA_COST,
            "expected stationary Alice to regenerate stamina"
        );
        assert!(
            alice_stam > bob_stam,
            "stationary regen ({alice_stam}) should exceed moving regen ({bob_stam})"
        );
    }

    #[test]
    fn moving_over_cancel_distance_cancels_active_action_and_notifies_player() {
        let (_temp, mut rt) = make_runtime("move_cancel", false);

        let welcome = extract_welcome(
            &rt.handle_client_msg(
                ClientId(1),
                ClientMsg::Join {
                    nickname: "Alice".to_string(),
                },
            ),
            ClientId(1),
        );
        let sx = welcome.self_player.x;
        let sz = welcome.self_player.z;
        let corner = VertexCoord {
            x: sx.floor() as u16,
            z: sz.floor() as u16,
        };
        let soil_before = rt.vertex_soil(corner).unwrap();

        let start = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::RequestAction {
                kind: ActionKind::Dig,
                target: ActionTarget::Corner(corner),
            },
        );
        assert!(start
            .iter()
            .any(|m| matches!(m.msg, ServerMsg::ActionProgress(_))));

        // Move > 0.35m in two valid steps
        let _ = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::Move {
                x: sx + 0.20,
                z: sz,
                yaw: 0.0,
                sprinting: false,
                dt: 0.05,
            },
        );
        let step2 = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::Move {
                x: sx + 0.40,
                z: sz,
                yaw: 0.0,
                sprinting: false,
                dt: 0.05,
            },
        );

        let cancelled = step2.iter().find_map(|m| {
            if m.client_id == ClientId(1) {
                if let ServerMsg::ActionResult(res) = &m.msg {
                    return Some(res.clone());
                }
            }
            None
        });
        let cancelled = cancelled.expect("moving > 0.35m should emit cancelled ActionResult");
        assert!(!cancelled.succeeded);
        assert!(cancelled.corner_delta.is_none());

        // Advancing ticks must NOT complete the cancelled dig
        for _ in 0..100 {
            let tick_msgs = rt.tick(0.05);
            assert!(!tick_msgs
                .iter()
                .any(|m| matches!(m.msg, ServerMsg::CornerDelta(_))));
        }
        assert_eq!(rt.vertex_soil(corner).unwrap(), soil_before);

        // Explicit CancelAction also clears an active channel and emits cancelled ActionResult
        let _ = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::RequestAction {
                kind: ActionKind::Dig,
                target: ActionTarget::Corner(corner),
            },
        );
        let explicit_cancel = rt.handle_client_msg(ClientId(1), ClientMsg::CancelAction);
        assert!(explicit_cancel.iter().any(|m| {
            m.client_id == ClientId(1)
                && matches!(
                    &m.msg,
                    ServerMsg::ActionResult(res) if !res.succeeded && res.corner_delta.is_none()
                )
        }));
    }

    #[test]
    fn dev_commands_are_gated_and_mutate_state_when_enabled() {
        let (_temp_off, mut rt_off) = make_runtime("dev_off", false);
        let w_off = extract_welcome(
            &rt_off.handle_client_msg(
                ClientId(1),
                ClientMsg::Join {
                    nickname: "Alice".to_string(),
                },
            ),
            ClientId(1),
        );

        for cmd in ["/setskill digging 50", "/givedirt 5", "/tp 130 130"] {
            let msgs = rt_off.handle_client_msg(
                ClientId(1),
                ClientMsg::DevCommand {
                    command: cmd.to_string(),
                },
            );
            assert!(msgs.iter().any(|m| {
                m.client_id == ClientId(1)
                    && matches!(&m.msg, ServerMsg::ServerNotice { message } if message.to_ascii_lowercase().contains("permission denied"))
            }));
            assert!(!msgs.iter().any(|m| matches!(
                m.msg,
                ServerMsg::PrivateState(_) | ServerMsg::ForcePosition { .. }
            )));
        }

        // Reconnect check via flush + reload confirms state unchanged
        let _ = rt_off.disconnect(ClientId(1));
        let w_after = extract_welcome(
            &rt_off.handle_client_msg(
                ClientId(2),
                ClientMsg::Join {
                    nickname: "Alice".to_string(),
                },
            ),
            ClientId(2),
        );
        assert_eq!(w_after.private_state.dirt_count, 0);
        assert!((w_after.self_player.x - w_off.self_player.x).abs() < 1e-5);

        // Enabled dev commands
        let (_temp_on, mut rt_on) = make_runtime("dev_on", true);
        let _ = rt_on.handle_client_msg(
            ClientId(1),
            ClientMsg::Join {
                nickname: "Alice".to_string(),
            },
        );

        let skill_msgs = rt_on.handle_client_msg(
            ClientId(1),
            ClientMsg::DevCommand {
                command: "/setskill digging 50".to_string(),
            },
        );
        let ps = skill_msgs
            .iter()
            .find_map(|m| match &m.msg {
                ServerMsg::PrivateState(ps) => Some(ps),
                _ => None,
            })
            .expect("setskill emits PrivateState");
        let dig = ps
            .skills
            .iter()
            .find(|s| s.id == SkillId::Digging)
            .expect("digging entry");
        assert_eq!(dig.formatted, SkillSet::format_skill(50.0));

        let dirt_msgs = rt_on.handle_client_msg(
            ClientId(1),
            ClientMsg::DevCommand {
                command: "/givedirt 5".to_string(),
            },
        );
        let ps_dirt = dirt_msgs
            .iter()
            .find_map(|m| match &m.msg {
                ServerMsg::PrivateState(ps) => Some(ps),
                _ => None,
            })
            .expect("givedirt emits PrivateState");
        assert_eq!(ps_dirt.dirt_count, 5);

        let tp_msgs = rt_on.handle_client_msg(
            ClientId(1),
            ClientMsg::DevCommand {
                command: "/tp 130.5 131.5".to_string(),
            },
        );
        let expected_y = rt_on.ground_height_m(130.5, 131.5).unwrap();
        assert!(tp_msgs.iter().any(|m| {
            m.client_id == ClientId(1)
                && matches!(
                    &m.msg,
                    ServerMsg::ForcePosition { x, y, z, .. }
                    if (*x - 130.5).abs() < 1e-5 && (*y - expected_y).abs() < 1e-5 && (*z - 131.5).abs() < 1e-5
                )
        }));
    }

    #[test]
    fn non_finite_move_returns_force_position_without_panic() {
        let (_temp, mut rt) = make_runtime("nan_move", false);
        let w = extract_welcome(
            &rt.handle_client_msg(
                ClientId(1),
                ClientMsg::Join {
                    nickname: "Alice".to_string(),
                },
            ),
            ClientId(1),
        );

        let msgs = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::Move {
                x: f32::NAN,
                z: w.self_player.z,
                yaw: 0.0,
                sprinting: false,
                dt: 0.05,
            },
        );
        assert!(msgs.iter().any(|m| {
            m.client_id == ClientId(1)
                && matches!(
                    &m.msg,
                    ServerMsg::ForcePosition { x, z, .. }
                    if (*x - w.self_player.x).abs() < 1e-5 && (*z - w.self_player.z).abs() < 1e-5
                )
        }));
    }

    #[test]
    fn failure_roll_keeps_terrain_awards_reduced_xp_and_periodic_flush_persists_chunks() {
        let (temp, mut rt) = make_runtime("fail_roll_and_autoflush", true);
        rt.set_rng_seed(99);
        let w = extract_welcome(
            &rt.handle_client_msg(
                ClientId(1),
                ClientMsg::Join {
                    nickname: "Alice".to_string(),
                },
            ),
            ClientId(1),
        );

        let corner = VertexCoord {
            x: w.self_player.x.floor() as u16,
            z: w.self_player.z.floor() as u16,
        };
        let soil_before = rt.vertex_soil(corner).unwrap();

        // Force failure roll (1.0 > 0.99 max chance)
        rt.push_forced_roll(1.0);
        let _ = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::RequestAction {
                kind: ActionKind::Dig,
                target: ActionTarget::Corner(corner),
            },
        );

        let mut fail_outcome = None;
        for _ in 0..100 {
            let msgs = rt.tick(0.05);
            assert!(!msgs
                .iter()
                .any(|m| matches!(m.msg, ServerMsg::CornerDelta(_))));
            if let Some(res) = msgs.iter().find_map(|m| match &m.msg {
                ServerMsg::ActionResult(r) => Some(r.clone()),
                _ => None,
            }) {
                fail_outcome = Some(res);
                break;
            }
        }
        let fail_outcome = fail_outcome.expect("failed action outcome");
        assert!(!fail_outcome.succeeded);
        assert!(fail_outcome.corner_delta.is_none());
        assert!(!fail_outcome.xp_gained.is_empty());
        assert_eq!(rt.vertex_soil(corner).unwrap(), soil_before);

        // Now force success on an edge vertex (x=32, z=10 -> 2 chunks) and let 5s periodic flush run
        let _ = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::DevCommand {
                command: "/setskill digging 60".to_string(),
            },
        );
        let _ = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::DevCommand {
                command: "/tp 32.3 10.3".to_string(),
            },
        );
        let edge_corner = VertexCoord { x: 32, z: 10 };
        rt.push_forced_roll(0.0);
        let _ = rt.handle_client_msg(
            ClientId(1),
            ClientMsg::RequestAction {
                kind: ActionKind::Dig,
                target: ActionTarget::Corner(edge_corner),
            },
        );
        for _ in 0..100 {
            let msgs = rt.tick(0.05);
            if msgs
                .iter()
                .any(|m| matches!(m.msg, ServerMsg::ActionResult(_)))
            {
                break;
            }
        }
        assert_eq!(
            rt.dirty_chunks(),
            vec![ChunkCoord { cx: 0, cz: 0 }, ChunkCoord { cx: 1, cz: 0 }]
        );

        // Advance >= 5.0 seconds total so auto-flush runs
        for _ in 0..100 {
            let _ = rt.tick(0.05);
        }
        assert!(rt.dirty_chunks().is_empty());
        drop(rt);

        let store = SqliteWorldStore::open(&temp.db_path).expect("reopen sqlite");
        let saved = store.load_saved_chunks().expect("load saved chunks");
        assert_eq!(saved.len(), 2);
    }
}
