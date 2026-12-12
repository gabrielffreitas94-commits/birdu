//! Hybrid authoritative movement validation and ground-height synchronization.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::coords::{TileCoord, VertexCoord};
use crate::grid::WorldGrid;
use crate::{
    HEIGHT_STEP_M, MAX_WALKABLE_SLOPE, SPEED_TOLERANCE, SPRINT_SPEED_MPS, TILE_SIZE_M,
    WALK_SPEED_MPS, WORLD_TILES,
};

const MIN_DT_FLOOR_SECS: f32 = 0.02;
const JITTER_MARGIN_M: f32 = 0.15;
const PATH_SAMPLE_STEP_M: f32 = 0.25;

/// Reasons the server rejects a client movement step and issues a rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MoveRejection {
    /// Non-finite (`NaN` or `Infinity`) coordinate or time delta.
    InvalidFloat,
    /// Target horizontal coordinate lies outside `[0.0, WORLD_TILES)`.
    OutOfBounds,
    /// Horizontal movement exceeded speed allowance for the tick delta.
    SpeedExceeded,
    /// Step climbs or crosses terrain steeper than [`crate::MAX_WALKABLE_SLOPE`].
    SlopeTooSteep,
}

impl fmt::Display for MoveRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFloat => write!(f, "non-finite movement value"),
            Self::OutOfBounds => write!(f, "movement outside world bounds"),
            Self::SpeedExceeded => write!(f, "movement speed exceeded server limit"),
            Self::SlopeTooSteep => write!(f, "terrain slope is too steep to walk"),
        }
    }
}

impl std::error::Error for MoveRejection {}

/// Authoritative world-space player position in meters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MovementState {
    /// World X coordinate in meters.
    pub x: f32,
    /// Authoritative ground-anchored Y elevation in meters.
    pub y: f32,
    /// World Z coordinate in meters.
    pub z: f32,
}

/// Outcome of validating a client movement step against terrain and anti-cheat rules.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum MoveResult {
    /// Movement accepted with authoritative ground-anchored `y`.
    Accepted {
        /// Accepted world X coordinate in meters.
        x: f32,
        /// Ground-anchored elevation in meters.
        y: f32,
        /// Accepted world Z coordinate in meters.
        z: f32,
    },
    /// Movement rejected with reason and rollback position.
    Rejected {
        /// Anti-cheat or terrain rejection cause.
        reason: MoveRejection,
        /// Last valid authoritative position to snap the client back to.
        rollback: MovementState,
    },
}

fn tile_at(x: f32, z: f32) -> Option<TileCoord> {
    let world_max_m = WORLD_TILES as f32 * TILE_SIZE_M;
    if x < 0.0 || x >= world_max_m || z < 0.0 || z >= world_max_m {
        return None;
    }
    let tx = ((x / TILE_SIZE_M).floor() as usize).min(WORLD_TILES - 1);
    let tz = ((z / TILE_SIZE_M).floor() as usize).min(WORLD_TILES - 1);
    Some(TileCoord {
        x: tx as u16,
        z: tz as u16,
    })
}

fn tile_max_edge_slope(grid: &WorldGrid, tile: TileCoord) -> i16 {
    let Some(h00) = grid.vertex_soil(VertexCoord {
        x: tile.x,
        z: tile.z,
    }) else {
        return 0;
    };
    let Some(h10) = grid.vertex_soil(VertexCoord {
        x: tile.x + 1,
        z: tile.z,
    }) else {
        return 0;
    };
    let Some(h01) = grid.vertex_soil(VertexCoord {
        x: tile.x,
        z: tile.z + 1,
    }) else {
        return 0;
    };
    let Some(h11) = grid.vertex_soil(VertexCoord {
        x: tile.x + 1,
        z: tile.z + 1,
    }) else {
        return 0;
    };

    let top = (h10 - h00).abs();
    let bottom = (h11 - h01).abs();
    let left = (h01 - h00).abs();
    let right = (h11 - h10).abs();
    top.max(bottom).max(left).max(right)
}

struct StepCheck {
    start_x: f32,
    start_z: f32,
    next_x: f32,
    next_z: f32,
    dist: f32,
    start_tile: Option<TileCoord>,
    dest_tile: TileCoord,
    start_ground_y: f32,
    next_y: f32,
}

fn path_exceeds_walkable_slope(grid: &WorldGrid, step: &StepCheck) -> bool {
    let dest_slope = tile_max_edge_slope(grid, step.dest_tile);
    if dest_slope > MAX_WALKABLE_SLOPE
        && (Some(step.dest_tile) != step.start_tile || step.next_y > step.start_ground_y)
    {
        return true;
    }

    if let Some(st) = step.start_tile {
        if st != step.dest_tile
            && tile_max_edge_slope(grid, st) > MAX_WALKABLE_SLOPE
            && step.next_y > step.start_ground_y
            && (step.next_y - step.start_ground_y)
                > step.dist * f32::from(MAX_WALKABLE_SLOPE) * HEIGHT_STEP_M
        {
            return true;
        }
    }

    let steps = ((step.dist / PATH_SAMPLE_STEP_M).ceil() as usize).min(WORLD_TILES * 8);
    if steps > 1 {
        let dx = step.next_x - step.start_x;
        let dz = step.next_z - step.start_z;
        for i in 1..steps {
            let t = i as f32 / steps as f32;
            let sx = step.start_x + dx * t;
            let sz = step.start_z + dz * t;
            if let Some(tile) = tile_at(sx, sz) {
                if Some(tile) != step.start_tile
                    && tile_max_edge_slope(grid, tile) > MAX_WALKABLE_SLOPE
                {
                    return true;
                }
            }
        }
    }

    false
}

/// Validates a movement step `(next_x, next_z)` over `dt` seconds against world bounds,
/// speed limits, and walkable terrain slope, anchoring `y` to exact bilinear `ground_height_m`.
pub fn validate_movement(
    grid: &WorldGrid,
    current: &MovementState,
    next_x: f32,
    next_z: f32,
    dt: f32,
    sprinting: bool,
    body_strength: f64,
) -> MoveResult {
    if !current.x.is_finite()
        || !current.y.is_finite()
        || !current.z.is_finite()
        || !next_x.is_finite()
        || !next_z.is_finite()
        || !dt.is_finite()
        || !body_strength.is_finite()
    {
        return MoveResult::Rejected {
            reason: MoveRejection::InvalidFloat,
            rollback: *current,
        };
    }

    let world_max_m = WORLD_TILES as f32 * TILE_SIZE_M;
    if next_x < 0.0 || next_x >= world_max_m || next_z < 0.0 || next_z >= world_max_m {
        return MoveResult::Rejected {
            reason: MoveRejection::OutOfBounds,
            rollback: *current,
        };
    }

    let dx = next_x - current.x;
    let dz = next_z - current.z;
    let dist = dx.hypot(dz);
    let base_speed = if sprinting {
        SPRINT_SPEED_MPS
    } else {
        WALK_SPEED_MPS
    };
    let effective_dt = dt.max(MIN_DT_FLOOR_SECS);
    let max_dist = base_speed * SPEED_TOLERANCE * effective_dt + JITTER_MARGIN_M;
    if !dist.is_finite() || dist > max_dist {
        return MoveResult::Rejected {
            reason: MoveRejection::SpeedExceeded,
            rollback: *current,
        };
    }

    let Some(next_y) = grid.ground_height_m(next_x, next_z) else {
        return MoveResult::Rejected {
            reason: MoveRejection::OutOfBounds,
            rollback: *current,
        };
    };
    let Some(dest_tile) = tile_at(next_x, next_z) else {
        return MoveResult::Rejected {
            reason: MoveRejection::OutOfBounds,
            rollback: *current,
        };
    };

    let start_tile = tile_at(current.x, current.z);
    let start_ground_y = grid
        .ground_height_m(current.x, current.z)
        .unwrap_or(current.y);

    let step = StepCheck {
        start_x: current.x,
        start_z: current.z,
        next_x,
        next_z,
        dist,
        start_tile,
        dest_tile,
        start_ground_y,
        next_y,
    };

    if path_exceeds_walkable_slope(grid, &step) {
        return MoveResult::Rejected {
            reason: MoveRejection::SlopeTooSteep,
            rollback: *current,
        };
    }

    MoveResult::Accepted {
        x: next_x,
        y: next_y,
        z: next_z,
    }
}

/// Re-anchors a standing player's `y` coordinate to the current bilinear terrain height at `(x, z)`.
pub fn resync_ground_y(grid: &WorldGrid, current: &mut MovementState) {
    if !current.x.is_finite() || !current.z.is_finite() {
        return;
    }
    if let Some(ground_y) = grid.ground_height_m(current.x, current.z) {
        current.y = ground_y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::VertexCoord;
    use crate::{HEIGHT_STEP_M, SPRINT_SPEED_MPS, WALK_SPEED_MPS};

    #[test]
    fn validate_movement_rejects_non_finite_floats() {
        let grid = WorldGrid::new_flat(20, 10);
        let current = MovementState {
            x: 10.0,
            y: 2.0,
            z: 10.0,
        };

        for (nx, nz, dt) in [
            (f32::NAN, 10.0, 0.05),
            (10.0, f32::INFINITY, 0.05),
            (10.0, f32::NEG_INFINITY, 0.05),
            (10.1, 10.0, f32::NAN),
            (10.1, 10.0, f32::INFINITY),
        ] {
            assert_eq!(
                validate_movement(&grid, &current, nx, nz, dt, false, 1.0),
                MoveResult::Rejected {
                    reason: MoveRejection::InvalidFloat,
                    rollback: current,
                }
            );
        }

        let bad_current = MovementState {
            x: 10.0,
            y: f32::NAN,
            z: 10.0,
        };
        assert!(matches!(
            validate_movement(&grid, &bad_current, 10.1, 10.0, 0.05, false, 1.0),
            MoveResult::Rejected {
                reason: MoveRejection::InvalidFloat,
                ..
            }
        ));
    }

    #[test]
    fn validate_movement_rejects_out_of_bounds_and_handles_edges_safely() {
        let grid = WorldGrid::new_flat(20, 10);

        let near_zero = MovementState {
            x: 0.1,
            y: 2.0,
            z: 0.1,
        };
        assert_eq!(
            validate_movement(&grid, &near_zero, -0.5, 0.1, 0.2, false, 1.0),
            MoveResult::Rejected {
                reason: MoveRejection::OutOfBounds,
                rollback: near_zero,
            }
        );
        assert_eq!(
            validate_movement(&grid, &near_zero, 0.0, 0.0, 0.1, false, 1.0),
            MoveResult::Accepted {
                x: 0.0,
                y: 2.0,
                z: 0.0,
            }
        );

        let near_max = MovementState {
            x: 255.8,
            y: 2.0,
            z: 255.8,
        };
        assert_eq!(
            validate_movement(&grid, &near_max, 256.0, 255.8, 0.1, false, 1.0),
            MoveResult::Rejected {
                reason: MoveRejection::OutOfBounds,
                rollback: near_max,
            }
        );
        assert_eq!(
            validate_movement(&grid, &near_max, 256.1, 255.8, 0.1, false, 1.0),
            MoveResult::Rejected {
                reason: MoveRejection::OutOfBounds,
                rollback: near_max,
            }
        );
        assert_eq!(
            validate_movement(&grid, &near_max, 255.99, 255.99, 0.1, false, 1.0),
            MoveResult::Accepted {
                x: 255.99,
                y: 2.0,
                z: 255.99,
            }
        );
    }

    #[test]
    fn validate_movement_rejects_speed_exceeded_for_walk_and_sprint() {
        let grid = WorldGrid::new_flat(20, 10);
        let current = MovementState {
            x: 50.0,
            y: 2.0,
            z: 50.0,
        };

        // Walking normal step at 5.0 m/s for 0.05s = 0.25m -> Accepted
        let walk_ok = validate_movement(
            &grid,
            &current,
            50.0 + WALK_SPEED_MPS * 0.05,
            50.0,
            0.05,
            false,
            1.0,
        );
        assert!(matches!(walk_ok, MoveResult::Accepted { .. }));

        // Teleport / speedhack: 2.0m in 0.1s while walking (max = 5 * 1.25 * 0.1 + 0.15 = 0.775m)
        assert_eq!(
            validate_movement(&grid, &current, 52.0, 50.0, 0.1, false, 1.0),
            MoveResult::Rejected {
                reason: MoveRejection::SpeedExceeded,
                rollback: current,
            }
        );

        // Sprint step: 0.375m..0.60m in 0.05s (max = 7.5 * 1.25 * 0.05 + 0.15 = 0.61875m) -> Accepted
        let sprint_ok = validate_movement(
            &grid,
            &current,
            50.0 + SPRINT_SPEED_MPS * 0.05,
            50.0,
            0.05,
            true,
            1.0,
        );
        assert!(matches!(sprint_ok, MoveResult::Accepted { .. }));

        // Sprint speedhack: 1.0m in 0.05s -> Rejected
        assert_eq!(
            validate_movement(&grid, &current, 51.0, 50.0, 0.05, true, 1.0),
            MoveResult::Rejected {
                reason: MoveRejection::SpeedExceeded,
                rollback: current,
            }
        );

        // Small jitter with dt=0.0 uses 0.02s floor + 0.15m jitter margin -> Accepted
        let jitter_ok = validate_movement(&grid, &current, 50.10, 50.0, 0.0, false, 1.0);
        assert!(matches!(jitter_ok, MoveResult::Accepted { .. }));
    }

    #[test]
    fn validate_movement_rejects_climbing_steep_edge_above_10() {
        let mut grid = WorldGrid::new_flat(10, 0);
        // Build a cliff edge along x = 11..=13 with slope 12 (> MAX_WALKABLE_SLOPE = 10)
        for z in 9..=12u16 {
            for x in 11..=13u16 {
                grid.set_vertex_soil(VertexCoord { x, z }, 22).unwrap();
            }
        }

        let approach = MovementState {
            x: 9.9,
            y: 1.0,
            z: 10.5,
        };
        assert_eq!(
            validate_movement(&grid, &approach, 10.1, 10.5, 0.1, false, 1.0),
            MoveResult::Rejected {
                reason: MoveRejection::SlopeTooSteep,
                rollback: approach,
            }
        );

        // Jumping across the narrow steep tile (10, 10) in one 0.5s step is also rejected
        assert_eq!(
            validate_movement(&grid, &approach, 11.2, 10.5, 0.5, false, 1.0),
            MoveResult::Rejected {
                reason: MoveRejection::SlopeTooSteep,
                rollback: approach,
            }
        );

        // Walkable edge of slope exactly 10 (10 -> 20)
        let mut walkable_grid = WorldGrid::new_flat(10, 0);
        for z in 9..=12u16 {
            for x in 11..=13u16 {
                walkable_grid
                    .set_vertex_soil(VertexCoord { x, z }, 20)
                    .unwrap();
            }
        }
        let ok = validate_movement(&walkable_grid, &approach, 10.1, 10.5, 0.1, false, 1.0);
        assert!(matches!(ok, MoveResult::Accepted { .. }));
    }

    #[test]
    fn validate_movement_anchors_to_exact_bilinear_ground_height() {
        let mut grid = WorldGrid::new_flat(10, 0);
        grid.set_vertex_soil(VertexCoord { x: 5, z: 7 }, 10)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 6, z: 7 }, 14)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 5, z: 8 }, 18)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 6, z: 8 }, 22)
            .unwrap();

        let current = MovementState {
            x: 5.2,
            y: grid.ground_height_m(5.2, 7.5).unwrap(),
            z: 7.5,
        };
        let res = validate_movement(&grid, &current, 5.5, 7.5, 0.1, false, 1.0);
        let expected_y = (10 + 14 + 18 + 22) as f32 * 0.25 * HEIGHT_STEP_M;
        match res {
            MoveResult::Accepted { x, y, z } => {
                assert!((x - 5.5).abs() < 1e-6);
                assert!((z - 7.5).abs() < 1e-6);
                assert!((y - expected_y).abs() < 1e-6);
            }
            other => panic!("expected Accepted, got {other:?}"),
        }
    }

    #[test]
    fn resync_ground_y_lowers_standing_player_without_rejecting_subsequent_steps() {
        let mut grid = WorldGrid::new_flat(20, 0);
        let mut state = MovementState {
            x: 10.2,
            y: grid.ground_height_m(10.2, 10.2).unwrap(),
            z: 10.2,
        };
        assert!((state.y - 2.0).abs() < 1e-6);

        // Dig directly under/next to standing player's feet
        grid.set_vertex_soil(VertexCoord { x: 10, z: 10 }, 12)
            .unwrap();
        resync_ground_y(&grid, &mut state);

        let expected_y = grid.ground_height_m(10.2, 10.2).unwrap();
        assert!(state.y < 2.0, "expected y to lower after dig");
        assert!((state.y - expected_y).abs() < 1e-6);

        // Subsequent valid step off the dug tile must succeed without false rejection
        let step1 = validate_movement(&grid, &state, 9.9, 10.2, 0.1, false, 1.0);
        assert_eq!(
            step1,
            MoveResult::Accepted {
                x: 9.9,
                y: grid.ground_height_m(9.9, 10.2).unwrap(),
                z: 10.2,
            }
        );

        // Even if dug beyond slope 10 while standing on the tile, escaping onto a flat neighbor works
        grid.set_vertex_soil(VertexCoord { x: 11, z: 10 }, 8)
            .unwrap();
        resync_ground_y(&grid, &mut state);
        let escape = validate_movement(&grid, &state, 9.8, 10.2, 0.1, false, 1.0);
        assert!(matches!(escape, MoveResult::Accepted { .. }));

        // Out-of-bounds / NaN resync must never panic
        let mut oob = MovementState {
            x: -5.0,
            y: 1.0,
            z: f32::NAN,
        };
        resync_ground_y(&grid, &mut oob);
        assert_eq!(oob.x, -5.0);
    }
}
