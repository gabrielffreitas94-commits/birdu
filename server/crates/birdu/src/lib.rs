//! Pure Rust deterministic simulation core for Birdu.

pub mod actions;
pub mod codec;
pub mod coords;
pub mod grid;
pub mod movement;
pub mod skills;
pub mod terrain_gen;

pub use actions::{
    execute_action_completion, select_flatten_corner, validate_action_start, ActionError,
    ActionKind, ActionOutcome, ActionTarget, PendingAction, PlayerActionState,
};
pub use codec::{decode_chunk_gzip, encode_chunk_gzip, ChunkPayload, CodecError};
pub use coords::{ChunkCoord, SurfaceType, TileCoord, VertexCoord};
pub use grid::{affected_chunks_for_vertex, GridError, WorldGrid};
pub use movement::{resync_ground_y, validate_movement, MoveRejection, MoveResult, MovementState};
pub use skills::{compute_skill_gain, BalanceConfig, DirtInventory, Shovel, SkillId, SkillSet};
pub use terrain_gen::{generate_world, spawn_position};

/// Side length of a single terrain tile in meters.
pub const TILE_SIZE_M: f32 = 1.0;

/// Vertical height of one integer height step in meters.
pub const HEIGHT_STEP_M: f32 = 0.1;

/// Number of tiles along one side of a terrain chunk.
pub const CHUNK_TILES: usize = 32;

/// Number of chunks along one side of the square world.
pub const WORLD_CHUNKS: usize = 8;

/// Total number of tiles along one side of the world grid.
pub const WORLD_TILES: usize = CHUNK_TILES * WORLD_CHUNKS;

/// Total number of height vertices along one side of the world grid.
pub const WORLD_VERTICES: usize = WORLD_TILES + 1;

/// Maximum interaction reach distance in meters.
pub const ACTION_REACH_M: f32 = 3.5;

/// Movement distance in meters that cancels an active terraforming channel.
pub const ACTION_CANCEL_MOVE_M: f32 = 0.35;

/// Base channel duration for digging in seconds.
pub const DIG_BASE_SECS: f32 = 4.0;

/// Base channel duration for dropping soil in seconds.
pub const DROP_BASE_SECS: f32 = 3.0;

/// Base channel duration for flattening terrain in seconds.
pub const FLATTEN_BASE_SECS: f32 = 3.5;

/// Stamina consumed by a dig action.
pub const DIG_STAMINA_COST: f32 = 12.0;

/// Stamina consumed by a drop action.
pub const DROP_STAMINA_COST: f32 = 10.0;

/// Stamina consumed by a flatten action.
pub const FLATTEN_STAMINA_COST: f32 = 11.0;

/// Experience multiplier awarded on a failed terraforming attempt.
pub const FAIL_XP_MULTIPLIER: f32 = 0.25;

/// Base walking speed in meters per second.
pub const WALK_SPEED_MPS: f32 = 5.0;

/// Sprinting speed in meters per second.
pub const SPRINT_SPEED_MPS: f32 = 7.5;

/// Server movement speed tolerance multiplier for anti-cheat validation.
pub const SPEED_TOLERANCE: f32 = 1.25;

/// Maximum walkable height delta in height steps across a tile edge.
pub const MAX_WALKABLE_SLOPE: i16 = 10;

/// Authoritative server simulation tick rate in Hz.
pub const SERVER_TICK_HZ: u32 = 20;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_dimensions_match_spec() {
        assert_eq!(CHUNK_TILES * WORLD_CHUNKS, WORLD_TILES);
        assert_eq!(WORLD_VERTICES, WORLD_TILES + 1);
        assert!((TILE_SIZE_M - 1.0).abs() < f32::EPSILON);
        assert!((HEIGHT_STEP_M - 0.1).abs() < f32::EPSILON);
        assert_eq!(MAX_WALKABLE_SLOPE, 10);
    }
}
