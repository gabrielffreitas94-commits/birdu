//! Terraforming actions (`Dig`, `Drop`, `Flatten`) with dual start/completion validation.

use std::cmp::Reverse;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::coords::{TileCoord, VertexCoord};
use crate::grid::WorldGrid;
use crate::skills::{BalanceConfig, DirtInventory, Shovel, SkillId, SkillSet};
use crate::{
    ACTION_CANCEL_MOVE_M, ACTION_REACH_M, DIG_BASE_SECS, DIG_STAMINA_COST, DROP_BASE_SECS,
    DROP_STAMINA_COST, FLATTEN_BASE_SECS, FLATTEN_STAMINA_COST, TILE_SIZE_M, WORLD_TILES,
    WORLD_VERTICES,
};

const DIG_BASE_DIFFICULTY: f64 = 5.0;
const DROP_BASE_DIFFICULTY: f64 = 3.0;
const FLATTEN_BASE_DIFFICULTY: f64 = 6.0;

/// Supported terraforming action types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActionKind {
    /// Remove 1 height step of soil from a vertex corner and collect 1 dirt unit.
    Dig,
    /// Place 1 carried dirt unit onto a vertex corner, raising it by 1 height step.
    Drop,
    /// Stepwise level a tile toward the height of its corner closest to the player.
    Flatten,
}

/// Target coordinate for a terraforming action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ActionTarget {
    /// Vertex corner target for `Dig` and `Drop`.
    Corner(VertexCoord),
    /// Tile target for `Flatten`.
    Tile(TileCoord),
}

/// Server-tracked active terraforming channel state.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PendingAction {
    /// Terraforming operation being channeled.
    pub kind: ActionKind,
    /// Target corner or tile.
    pub target: ActionTarget,
    /// Player X position when channeling started.
    pub start_x: f32,
    /// Player Z position when channeling started.
    pub start_z: f32,
    /// Remaining channel time in seconds.
    pub remaining_secs: f32,
    /// Total initial channel duration in seconds.
    pub total_secs: f32,
}

impl PendingAction {
    /// Advances the channel timer by `dt` seconds and returns `true` when ready to complete.
    pub fn advance(&mut self, dt: f32) -> bool {
        if dt.is_finite() && dt > 0.0 {
            self.remaining_secs = (self.remaining_secs - dt).max(0.0);
        }
        self.remaining_secs <= 0.0
    }
}

/// Validation or completion rejection reasons for terraforming actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActionError {
    /// Target exceeds [`crate::ACTION_REACH_M`] or player position is non-finite.
    OutOfReach,
    /// Player moved more than [`crate::ACTION_CANCEL_MOVE_M`] during the channel.
    MovedTooFar,
    /// Player does not have enough stamina for the action.
    InsufficientStamina,
    /// Player's carried dirt inventory has reached `carry_capacity()`.
    InventoryFull,
    /// Player is carrying zero dirt units.
    NoDirt,
    /// Target corner soil is already at the bedrock layer (`soil == rock`).
    OnRockLayer,
    /// Resulting terrain slope would exceed `skills.max_slope_for_digging()`.
    SlopeTooSteep,
    /// All four corners of the target tile already match `TargetHeight`.
    AlreadyFlat,
    /// Another terraforming action is already being channeled.
    ActionInProgress,
    /// Target kind does not match action kind or lies outside world bounds.
    InvalidTarget,
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfReach => write!(f, "target is out of reach"),
            Self::MovedTooFar => write!(f, "action cancelled because player moved too far"),
            Self::InsufficientStamina => write!(f, "insufficient stamina for action"),
            Self::InventoryFull => write!(f, "dirt inventory is full"),
            Self::NoDirt => write!(f, "no dirt in inventory"),
            Self::OnRockLayer => write!(f, "cannot dig below bedrock layer"),
            Self::SlopeTooSteep => {
                write!(f, "terrain slope is too steep for current digging skill")
            }
            Self::AlreadyFlat => write!(f, "tile is already flat"),
            Self::ActionInProgress => write!(f, "another action is already in progress"),
            Self::InvalidTarget => write!(f, "invalid action target"),
        }
    }
}

impl std::error::Error for ActionError {}

/// Result payload emitted when a terraforming channel completes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionOutcome {
    /// Whether the skill roll succeeded (`true`) or failed (`false`).
    pub succeeded: bool,
    /// Human-readable English feedback message.
    pub message: String,
    /// Modified vertex and signed height step delta (`-1` or `+1`), if terrain changed.
    pub corner_delta: Option<(VertexCoord, i16)>,
    /// Skill and characteristic XP awarded during this completion.
    pub xp_gained: Vec<(SkillId, f64)>,
}

/// Player simulation state consumed and mutated by terraforming actions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerActionState {
    /// Current world X coordinate in meters.
    pub x: f32,
    /// Current world Z coordinate in meters.
    pub z: f32,
    /// Current stamina pool.
    pub stamina: f32,
    /// Character skills and characteristics.
    pub skills: SkillSet,
    /// Carried dirt inventory.
    pub dirt: DirtInventory,
    /// Equipped shovel tool.
    pub shovel: Shovel,
    /// Optional currently active channeled action.
    pub active_action: Option<PendingAction>,
}

impl Default for PlayerActionState {
    fn default() -> Self {
        let skills = SkillSet::default();
        Self {
            x: 0.0,
            z: 0.0,
            stamina: skills.max_stamina() as f32,
            skills,
            dirt: DirtInventory::default(),
            shovel: Shovel::default(),
            active_action: None,
        }
    }
}

impl PlayerActionState {
    /// Constructs a [`PlayerActionState`] with stamina initialized to `skills.max_stamina()` and no active action.
    pub fn new(x: f32, z: f32, skills: SkillSet, dirt: DirtInventory, shovel: Shovel) -> Self {
        Self {
            x,
            z,
            stamina: skills.max_stamina() as f32,
            skills,
            dirt,
            shovel,
            active_action: None,
        }
    }
}

struct ActionTuning {
    base_secs: f32,
    stamina_cost: f32,
    base_difficulty: f64,
    secondary_characteristic: SkillId,
}

fn tuning_for(kind: ActionKind) -> ActionTuning {
    match kind {
        ActionKind::Dig => ActionTuning {
            base_secs: DIG_BASE_SECS,
            stamina_cost: DIG_STAMINA_COST,
            base_difficulty: DIG_BASE_DIFFICULTY,
            secondary_characteristic: SkillId::BodyStrength,
        },
        ActionKind::Drop => ActionTuning {
            base_secs: DROP_BASE_SECS,
            stamina_cost: DROP_STAMINA_COST,
            base_difficulty: DROP_BASE_DIFFICULTY,
            secondary_characteristic: SkillId::BodyStrength,
        },
        ActionKind::Flatten => ActionTuning {
            base_secs: FLATTEN_BASE_SECS,
            stamina_cost: FLATTEN_STAMINA_COST,
            base_difficulty: FLATTEN_BASE_DIFFICULTY,
            secondary_characteristic: SkillId::BodyControl,
        },
    }
}

struct ResolvedAction {
    corner: VertexCoord,
    delta: i16,
    candidate_soil: i16,
    local_slope: i16,
}

fn is_valid_vertex(v: VertexCoord) -> bool {
    (v.x as usize) < WORLD_VERTICES && (v.z as usize) < WORLD_VERTICES
}

fn is_valid_tile(t: TileCoord) -> bool {
    (t.x as usize) < WORLD_TILES && (t.z as usize) < WORLD_TILES
}

fn check_reach(x: f32, z: f32, target_x: f32, target_z: f32) -> Result<(), ActionError> {
    let dist = (x - target_x).hypot(z - target_z);
    if dist.is_finite() && dist <= ACTION_REACH_M {
        Ok(())
    } else {
        Err(ActionError::OutOfReach)
    }
}

fn check_stamina(stamina: f32, cost: f32) -> Result<(), ActionError> {
    if stamina.is_finite() && stamina >= cost {
        Ok(())
    } else {
        Err(ActionError::InsufficientStamina)
    }
}

fn validate_corner_step(
    grid: &WorldGrid,
    state: &PlayerActionState,
    corner: VertexCoord,
    delta: i16,
) -> Result<ResolvedAction, ActionError> {
    let soil = grid.vertex_soil(corner).ok_or(ActionError::InvalidTarget)?;
    let rock = grid.vertex_rock(corner).ok_or(ActionError::InvalidTarget)?;
    let max_slope = state.skills.max_slope_for_digging();

    if delta < 0 {
        if soil <= rock {
            return Err(ActionError::OnRockLayer);
        }
        let candidate_soil = soil.checked_sub(1).ok_or(ActionError::InvalidTarget)?;
        let local_slope = grid.max_cardinal_slope_at(corner, candidate_soil);
        if local_slope > max_slope {
            return Err(ActionError::SlopeTooSteep);
        }
        if state.dirt.count >= state.skills.carry_capacity() {
            return Err(ActionError::InventoryFull);
        }
        Ok(ResolvedAction {
            corner,
            delta: -1,
            candidate_soil,
            local_slope,
        })
    } else {
        if state.dirt.count == 0 {
            return Err(ActionError::NoDirt);
        }
        let candidate_soil = soil.checked_add(1).ok_or(ActionError::InvalidTarget)?;
        let local_slope = grid.max_cardinal_slope_at(corner, candidate_soil);
        if local_slope > max_slope {
            return Err(ActionError::SlopeTooSteep);
        }
        Ok(ResolvedAction {
            corner,
            delta: 1,
            candidate_soil,
            local_slope,
        })
    }
}

fn resolve_action(
    grid: &WorldGrid,
    state: &PlayerActionState,
    kind: ActionKind,
    target: ActionTarget,
) -> Result<ResolvedAction, ActionError> {
    let tuning = tuning_for(kind);

    match (kind, target) {
        (ActionKind::Dig, ActionTarget::Corner(v)) => {
            if !is_valid_vertex(v) {
                return Err(ActionError::InvalidTarget);
            }
            check_reach(
                state.x,
                state.z,
                f32::from(v.x) * TILE_SIZE_M,
                f32::from(v.z) * TILE_SIZE_M,
            )?;
            check_stamina(state.stamina, tuning.stamina_cost)?;
            validate_corner_step(grid, state, v, -1)
        }
        (ActionKind::Drop, ActionTarget::Corner(v)) => {
            if !is_valid_vertex(v) {
                return Err(ActionError::InvalidTarget);
            }
            check_reach(
                state.x,
                state.z,
                f32::from(v.x) * TILE_SIZE_M,
                f32::from(v.z) * TILE_SIZE_M,
            )?;
            check_stamina(state.stamina, tuning.stamina_cost)?;
            validate_corner_step(grid, state, v, 1)
        }
        (ActionKind::Flatten, ActionTarget::Tile(tile)) => {
            if !is_valid_tile(tile) {
                return Err(ActionError::InvalidTarget);
            }
            check_reach(
                state.x,
                state.z,
                (f32::from(tile.x) + 0.5) * TILE_SIZE_M,
                (f32::from(tile.z) + 0.5) * TILE_SIZE_M,
            )?;
            check_stamina(state.stamina, tuning.stamina_cost)?;
            let (corner, delta) = select_flatten_corner(grid, state, tile)?;
            validate_corner_step(grid, state, corner, delta)
        }
        _ => Err(ActionError::InvalidTarget),
    }
}

fn outcome_message(kind: ActionKind, succeeded: bool, delta: i16) -> String {
    match (kind, succeeded) {
        (ActionKind::Dig, true) => "Dug 1 unit of soil.".to_string(),
        (ActionKind::Dig, false) => "Failed to dig the soil.".to_string(),
        (ActionKind::Drop, true) => "Dropped 1 unit of soil.".to_string(),
        (ActionKind::Drop, false) => "Failed to drop the soil.".to_string(),
        (ActionKind::Flatten, true) if delta < 0 => "Flattened corner down by 1 step.".to_string(),
        (ActionKind::Flatten, true) => "Flattened corner up by 1 step.".to_string(),
        (ActionKind::Flatten, false) => "Failed to flatten the tile.".to_string(),
    }
}

fn award_xp(
    state: &mut PlayerActionState,
    kind: ActionKind,
    local_slope: i16,
    balance: &BalanceConfig,
    succeeded: bool,
) -> Vec<(SkillId, f64)> {
    let tuning = tuning_for(kind);
    let base_dig_gain = match kind {
        ActionKind::Dig => balance.base_dig_gain,
        ActionKind::Drop => balance.base_drop_gain,
        ActionKind::Flatten => balance.base_flatten_gain,
    };
    let difficulty_factor = 1.0 + f64::from(local_slope.unsigned_abs()) * 0.05;
    let multiplier = if succeeded {
        1.0
    } else {
        balance.fail_xp_multiplier
    };
    let mind_logic = state.skills.get(SkillId::MindLogic);

    let mut gained = Vec::with_capacity(3);
    let skill_order = [
        (SkillId::Digging, base_dig_gain),
        (SkillId::BodyStamina, balance.base_characteristic_gain),
        (
            tuning.secondary_characteristic,
            balance.base_characteristic_gain,
        ),
    ];

    for (skill_id, base_gain) in skill_order {
        let delta = balance.compute_gain(
            state.skills.get(skill_id),
            base_gain,
            difficulty_factor,
            mind_logic,
        ) * multiplier;
        if delta > 0.0 {
            state.skills.add_gain(skill_id, delta);
            gained.push((skill_id, delta));
        }
    }

    gained
}

/// Validates whether a player can start channeling `kind` at `target`.
pub fn validate_action_start(
    grid: &WorldGrid,
    state: &PlayerActionState,
    kind: ActionKind,
    target: ActionTarget,
) -> Result<PendingAction, ActionError> {
    if state.active_action.is_some() {
        return Err(ActionError::ActionInProgress);
    }
    resolve_action(grid, state, kind, target)?;

    let tuning = tuning_for(kind);
    let duration = state
        .skills
        .action_duration_secs(f64::from(tuning.base_secs)) as f32;

    Ok(PendingAction {
        kind,
        target,
        start_x: state.x,
        start_z: state.z,
        remaining_secs: duration,
        total_secs: duration,
    })
}

/// Re-validates preconditions, checks cancellation distance, executes terrain/inventory mutation,
/// deducts stamina, and awards success or `FAIL_XP_MULTIPLIER` XP.
pub fn execute_action_completion(
    grid: &mut WorldGrid,
    state: &mut PlayerActionState,
    action: &PendingAction,
    balance: &BalanceConfig,
    roll_0_to_1: f64,
) -> Result<ActionOutcome, ActionError> {
    if state.active_action.as_ref() == Some(action) {
        state.active_action = None;
    }

    let moved = (state.x - action.start_x).hypot(state.z - action.start_z);
    if !moved.is_finite() || moved > ACTION_CANCEL_MOVE_M {
        return Err(ActionError::MovedTooFar);
    }

    let resolved = resolve_action(grid, state, action.kind, action.target)?;
    let tuning = tuning_for(action.kind);

    let chance = state.skills.success_chance(
        tuning.base_difficulty,
        resolved.local_slope,
        state.shovel.ql,
    );
    let succeeded = roll_0_to_1.is_finite() && roll_0_to_1 <= chance;

    state.stamina = (state.stamina - tuning.stamina_cost).max(0.0);

    if succeeded {
        grid.set_vertex_soil(resolved.corner, resolved.candidate_soil)
            .map_err(|_| ActionError::OnRockLayer)?;
        if resolved.delta < 0 {
            let cap = state.skills.carry_capacity();
            let added = state.dirt.add_dirt(1, state.shovel.ql, cap);
            debug_assert!(added, "carry capacity was validated before dig");
        } else {
            let taken = state.dirt.take_one();
            debug_assert!(taken.is_some(), "dirt presence was validated before drop");
        }
    }

    let xp_gained = award_xp(state, action.kind, resolved.local_slope, balance, succeeded);
    let corner_delta = if succeeded {
        Some((resolved.corner, resolved.delta))
    } else {
        None
    };

    Ok(ActionOutcome {
        succeeded,
        message: outcome_message(action.kind, succeeded, resolved.delta),
        corner_delta,
        xp_gained,
    })
}

/// Deterministically selects the highest-priority valid `(corner, delta)` (`-1` or `+1`) for flattening `tile`.
pub fn select_flatten_corner(
    grid: &WorldGrid,
    state: &PlayerActionState,
    tile: TileCoord,
) -> Result<(VertexCoord, i16), ActionError> {
    if !is_valid_tile(tile) {
        return Err(ActionError::InvalidTarget);
    }
    if !state.x.is_finite() || !state.z.is_finite() {
        return Err(ActionError::OutOfReach);
    }

    let corners = [
        VertexCoord {
            x: tile.x,
            z: tile.z,
        },
        VertexCoord {
            x: tile.x + 1,
            z: tile.z,
        },
        VertexCoord {
            x: tile.x,
            z: tile.z + 1,
        },
        VertexCoord {
            x: tile.x + 1,
            z: tile.z + 1,
        },
    ];

    let px = f64::from(state.x);
    let pz = f64::from(state.z);
    let dist_sq = |c: VertexCoord| -> f64 {
        let dx = px - f64::from(c.x) * f64::from(TILE_SIZE_M);
        let dz = pz - f64::from(c.z) * f64::from(TILE_SIZE_M);
        dx * dx + dz * dz
    };
    let closest_corner = corners
        .iter()
        .copied()
        .min_by(|&a, &b| {
            dist_sq(a)
                .total_cmp(&dist_sq(b))
                .then_with(|| (a.z, a.x).cmp(&(b.z, b.x)))
        })
        .ok_or(ActionError::InvalidTarget)?;

    let target_height = grid
        .vertex_soil(closest_corner)
        .ok_or(ActionError::InvalidTarget)?;

    let mut differing: Vec<(i32, VertexCoord, i16)> = Vec::with_capacity(4);
    for corner in corners {
        let height = grid.vertex_soil(corner).ok_or(ActionError::InvalidTarget)?;
        let diff = i32::from(height) - i32::from(target_height);
        if diff != 0 {
            let delta = if diff > 0 { -1 } else { 1 };
            differing.push((diff.abs(), corner, delta));
        }
    }

    if differing.is_empty() {
        return Err(ActionError::AlreadyFlat);
    }

    differing.sort_by_key(|&(abs_diff, corner, _)| (Reverse(abs_diff), corner.z, corner.x));

    let mut primary_error: Option<ActionError> = None;
    for (_, corner, delta) in differing {
        match validate_corner_step(grid, state, corner, delta) {
            Ok(_) => return Ok((corner, delta)),
            Err(err) => {
                if primary_error.is_none() {
                    primary_error = Some(err);
                }
            }
        }
    }

    Err(primary_error.unwrap_or(ActionError::AlreadyFlat))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::SurfaceType;
    use crate::{
        ACTION_CANCEL_MOVE_M, ACTION_REACH_M, DIG_BASE_SECS, DIG_STAMINA_COST, DROP_STAMINA_COST,
        FAIL_XP_MULTIPLIER, FLATTEN_STAMINA_COST, WORLD_TILES, WORLD_VERTICES,
    };

    #[test]
    fn dig_succeeds_within_reach_updates_soil_surface_and_inventory() {
        let mut grid = WorldGrid::new_flat(15, 10);
        let mut state = PlayerActionState::new(
            13.4,
            10.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::new(15.0),
        );
        let target = ActionTarget::Corner(VertexCoord { x: 10, z: 10 });
        let balance = BalanceConfig::default();

        let pending = validate_action_start(&grid, &state, ActionKind::Dig, target)
            .expect("dig within 3.5m should start");
        let expected_dur = state.skills.action_duration_secs(f64::from(DIG_BASE_SECS)) as f32;
        assert!((pending.total_secs - expected_dur).abs() < 1e-5);
        assert!((pending.remaining_secs - expected_dur).abs() < 1e-5);

        let initial_stamina = state.stamina;
        let outcome = execute_action_completion(&mut grid, &mut state, &pending, &balance, 0.0)
            .expect("dig completion should succeed");
        assert!(outcome.succeeded);
        assert_eq!(
            outcome.corner_delta,
            Some((VertexCoord { x: 10, z: 10 }, -1))
        );
        assert_eq!(grid.vertex_soil(VertexCoord { x: 10, z: 10 }), Some(14));
        assert_eq!(state.dirt.count, 1);
        assert!((state.dirt.avg_ql - 15.0).abs() < 1e-9);
        assert!((state.stamina - (initial_stamina - DIG_STAMINA_COST)).abs() < 1e-5);
        assert_eq!(
            grid.tile_surface(TileCoord { x: 10, z: 10 }),
            Some(SurfaceType::Dirt)
        );
        assert!(state.skills.get(SkillId::Digging) > 1.0);

        // Digging all 4 corners down to rock turns tile to Rock (step player inside tile and raise Digging for depth 5)
        state.x = 10.5;
        state.z = 10.5;
        state.skills.set_clamped(SkillId::Digging, 50.0);
        let corners = [
            VertexCoord { x: 10, z: 10 },
            VertexCoord { x: 11, z: 10 },
            VertexCoord { x: 10, z: 11 },
            VertexCoord { x: 11, z: 11 },
        ];
        while let Some(next_corner) = corners
            .iter()
            .copied()
            .filter(|&c| grid.vertex_soil(c).unwrap() > 10)
            .max_by_key(|&c| grid.vertex_soil(c).unwrap())
        {
            let p = validate_action_start(
                &grid,
                &state,
                ActionKind::Dig,
                ActionTarget::Corner(next_corner),
            )
            .unwrap();
            state.stamina = state.skills.max_stamina() as f32;
            execute_action_completion(&mut grid, &mut state, &p, &balance, 0.0).unwrap();
        }
        assert_eq!(
            grid.tile_surface(TileCoord { x: 10, z: 10 }),
            Some(SurfaceType::Rock)
        );
    }

    #[test]
    fn dig_rejects_reach_rock_slope_inventory_stamina_target_and_in_progress() {
        let mut grid = WorldGrid::new_flat(15, 10);
        let corner = VertexCoord { x: 10, z: 10 };

        // Out of reach (> 3.5m)
        let far_state = PlayerActionState::new(
            10.0 + ACTION_REACH_M + 0.1,
            10.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        assert_eq!(
            validate_action_start(
                &grid,
                &far_state,
                ActionKind::Dig,
                ActionTarget::Corner(corner)
            ),
            Err(ActionError::OutOfReach)
        );

        // Non-finite coords -> OutOfReach
        let nan_state = PlayerActionState::new(
            f32::NAN,
            10.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        assert_eq!(
            validate_action_start(
                &grid,
                &nan_state,
                ActionKind::Dig,
                ActionTarget::Corner(corner)
            ),
            Err(ActionError::OutOfReach)
        );

        // Invalid target (Tile passed to Dig, or out-of-bounds vertex)
        let base_state = PlayerActionState::new(
            10.0,
            10.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        assert_eq!(
            validate_action_start(
                &grid,
                &base_state,
                ActionKind::Dig,
                ActionTarget::Tile(TileCoord { x: 10, z: 10 })
            ),
            Err(ActionError::InvalidTarget)
        );
        assert_eq!(
            validate_action_start(
                &grid,
                &base_state,
                ActionKind::Dig,
                ActionTarget::Corner(VertexCoord {
                    x: WORLD_VERTICES as u16,
                    z: 0
                })
            ),
            Err(ActionError::InvalidTarget)
        );

        // Insufficient stamina
        let mut low_stam = base_state.clone();
        low_stam.stamina = DIG_STAMINA_COST - 0.1;
        assert_eq!(
            validate_action_start(
                &grid,
                &low_stam,
                ActionKind::Dig,
                ActionTarget::Corner(corner)
            ),
            Err(ActionError::InsufficientStamina)
        );

        // Action in progress
        let mut busy_state = base_state.clone();
        let pending = validate_action_start(
            &grid,
            &base_state,
            ActionKind::Dig,
            ActionTarget::Corner(corner),
        )
        .unwrap();
        busy_state.active_action = Some(pending);
        assert_eq!(
            validate_action_start(
                &grid,
                &busy_state,
                ActionKind::Dig,
                ActionTarget::Corner(corner)
            ),
            Err(ActionError::ActionInProgress)
        );

        // Inventory full
        let mut full_state = base_state.clone();
        let cap = full_state.skills.carry_capacity();
        assert!(full_state.dirt.add_dirt(cap, 10.0, cap));
        assert_eq!(
            validate_action_start(
                &grid,
                &full_state,
                ActionKind::Dig,
                ActionTarget::Corner(corner)
            ),
            Err(ActionError::InventoryFull)
        );

        // Slope too steep (max slope for Digging 1.0 is 2)
        grid.set_vertex_soil(corner, 13).unwrap();
        assert_eq!(
            validate_action_start(
                &grid,
                &base_state,
                ActionKind::Dig,
                ActionTarget::Corner(corner)
            ),
            Err(ActionError::SlopeTooSteep)
        );

        // On rock layer
        let rock_grid = WorldGrid::new_flat(10, 10);
        assert_eq!(
            validate_action_start(
                &rock_grid,
                &base_state,
                ActionKind::Dig,
                ActionTarget::Corner(corner)
            ),
            Err(ActionError::OnRockLayer)
        );
    }

    #[test]
    fn dig_world_boundary_corners_zero_and_256_do_not_panic() {
        let mut grid = WorldGrid::new_flat(20, 10);
        let balance = BalanceConfig::default();

        let mut origin_player = PlayerActionState::new(
            0.5,
            0.5,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        let c0 = ActionTarget::Corner(VertexCoord { x: 0, z: 0 });
        let p0 = validate_action_start(&grid, &origin_player, ActionKind::Dig, c0).unwrap();
        execute_action_completion(&mut grid, &mut origin_player, &p0, &balance, 0.0).unwrap();
        assert_eq!(grid.vertex_soil(VertexCoord { x: 0, z: 0 }), Some(19));
        assert_eq!(
            grid.tile_surface(TileCoord { x: 0, z: 0 }),
            Some(SurfaceType::Dirt)
        );

        let mut max_player = PlayerActionState::new(
            255.5,
            255.5,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        let c_max = ActionTarget::Corner(VertexCoord { x: 256, z: 256 });
        let p_max = validate_action_start(&grid, &max_player, ActionKind::Dig, c_max).unwrap();
        execute_action_completion(&mut grid, &mut max_player, &p_max, &balance, 0.0).unwrap();
        assert_eq!(grid.vertex_soil(VertexCoord { x: 256, z: 256 }), Some(19));
        assert_eq!(
            grid.tile_surface(TileCoord { x: 255, z: 255 }),
            Some(SurfaceType::Dirt)
        );
    }

    #[test]
    fn concurrent_dig_race_rejects_second_player_on_rock_layer() {
        let mut grid = WorldGrid::new_flat(11, 10);
        let balance = BalanceConfig::default();
        let target = ActionTarget::Corner(VertexCoord { x: 20, z: 20 });

        let mut player_a = PlayerActionState::new(
            20.5,
            20.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        let mut player_b = PlayerActionState::new(
            19.5,
            20.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );

        let action_a = validate_action_start(&grid, &player_a, ActionKind::Dig, target)
            .expect("player A should pass start validation");
        let action_b = validate_action_start(&grid, &player_b, ActionKind::Dig, target)
            .expect("player B should pass start validation");

        let outcome_a =
            execute_action_completion(&mut grid, &mut player_a, &action_a, &balance, 0.0)
                .expect("player A should finish digging the last soil layer");
        assert!(outcome_a.succeeded);
        assert_eq!(grid.vertex_soil(VertexCoord { x: 20, z: 20 }), Some(10));

        let b_stamina_before = player_b.stamina;
        let err_b = execute_action_completion(&mut grid, &mut player_b, &action_b, &balance, 0.0);
        assert_eq!(err_b, Err(ActionError::OnRockLayer));
        assert_eq!(player_b.dirt.count, 0);
        assert!((player_b.stamina - b_stamina_before).abs() < 1e-6);
    }

    #[test]
    fn drop_succeeds_and_rejects_no_dirt_slope_and_invalid_target() {
        let mut grid = WorldGrid::new_flat(10, 10);
        let balance = BalanceConfig::default();
        let corner = VertexCoord { x: 12, z: 12 };
        let target = ActionTarget::Corner(corner);

        // Empty inventory -> NoDirt
        let empty = PlayerActionState::new(
            12.0,
            12.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        assert_eq!(
            validate_action_start(&grid, &empty, ActionKind::Drop, target),
            Err(ActionError::NoDirt)
        );
        assert_eq!(
            validate_action_start(
                &grid,
                &empty,
                ActionKind::Drop,
                ActionTarget::Tile(TileCoord { x: 12, z: 12 })
            ),
            Err(ActionError::InvalidTarget)
        );

        let mut dirt = DirtInventory::default();
        assert!(dirt.add_dirt(3, 25.0, 20));
        let mut player =
            PlayerActionState::new(12.2, 12.0, SkillSet::default(), dirt, Shovel::default());
        let initial_stam = player.stamina;

        let p = validate_action_start(&grid, &player, ActionKind::Drop, target).unwrap();
        let out = execute_action_completion(&mut grid, &mut player, &p, &balance, 0.0).unwrap();
        assert!(out.succeeded);
        assert_eq!(out.corner_delta, Some((corner, 1)));
        assert_eq!(grid.vertex_soil(corner), Some(11));
        assert_eq!(player.dirt.count, 2);
        assert!((player.stamina - (initial_stam - DROP_STAMINA_COST)).abs() < 1e-5);
        assert_eq!(
            grid.tile_surface(TileCoord { x: 12, z: 12 }),
            Some(SurfaceType::Dirt)
        );

        // Raise one more time to 12 (slope 2 <= 2), third attempt to 13 exceeds max_slope=2
        let p2 = validate_action_start(&grid, &player, ActionKind::Drop, target).unwrap();
        execute_action_completion(&mut grid, &mut player, &p2, &balance, 0.0).unwrap();
        assert_eq!(grid.vertex_soil(corner), Some(12));
        assert_eq!(
            validate_action_start(&grid, &player, ActionKind::Drop, target),
            Err(ActionError::SlopeTooSteep)
        );
    }

    #[test]
    fn moved_too_far_cancels_action_completion() {
        let mut grid = WorldGrid::new_flat(20, 10);
        let balance = BalanceConfig::default();
        let target = ActionTarget::Corner(VertexCoord { x: 10, z: 10 });

        let mut player = PlayerActionState::new(
            10.0,
            10.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        let action = validate_action_start(&grid, &player, ActionKind::Dig, target).unwrap();

        player.x = 10.0 + ACTION_CANCEL_MOVE_M + 0.02;
        let stam_before = player.stamina;
        let err = execute_action_completion(&mut grid, &mut player, &action, &balance, 0.0);
        assert_eq!(err, Err(ActionError::MovedTooFar));
        assert_eq!(grid.vertex_soil(VertexCoord { x: 10, z: 10 }), Some(20));
        assert!((player.stamina - stam_before).abs() < 1e-6);

        // Within 0.35m still succeeds
        player.x = 10.0 + ACTION_CANCEL_MOVE_M - 0.02;
        let ok = execute_action_completion(&mut grid, &mut player, &action, &balance, 0.0);
        assert!(ok.is_ok());
    }

    #[test]
    fn failure_roll_deducts_stamina_keeps_terrain_and_awards_quarter_xp() {
        let balance = BalanceConfig::default();
        let target = ActionTarget::Corner(VertexCoord { x: 10, z: 10 });

        let mut grid_ok = WorldGrid::new_flat(20, 10);
        let mut state_ok = PlayerActionState::new(
            10.5,
            10.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        let action_ok =
            validate_action_start(&grid_ok, &state_ok, ActionKind::Dig, target).unwrap();
        let outcome_ok =
            execute_action_completion(&mut grid_ok, &mut state_ok, &action_ok, &balance, 0.0)
                .unwrap();
        assert!(outcome_ok.succeeded);

        let mut grid_fail = WorldGrid::new_flat(20, 10);
        let mut state_fail = PlayerActionState::new(
            10.5,
            10.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        let stam_before = state_fail.stamina;
        let action_fail =
            validate_action_start(&grid_fail, &state_fail, ActionKind::Dig, target).unwrap();
        let outcome_fail =
            execute_action_completion(&mut grid_fail, &mut state_fail, &action_fail, &balance, 1.0)
                .unwrap();

        assert!(!outcome_fail.succeeded);
        assert_eq!(outcome_fail.corner_delta, None);
        assert_eq!(
            grid_fail.vertex_soil(VertexCoord { x: 10, z: 10 }),
            Some(20)
        );
        assert_eq!(state_fail.dirt.count, 0);
        assert!((state_fail.stamina - (stam_before - DIG_STAMINA_COST)).abs() < 1e-5);

        let success_dig_xp = outcome_ok
            .xp_gained
            .iter()
            .find(|(id, _)| *id == SkillId::Digging)
            .map(|(_, xp)| *xp)
            .expect("success must award Digging XP");
        let fail_dig_xp = outcome_fail
            .xp_gained
            .iter()
            .find(|(id, _)| *id == SkillId::Digging)
            .map(|(_, xp)| *xp)
            .expect("failure must award Digging XP");

        assert!(
            (fail_dig_xp - success_dig_xp * f64::from(FAIL_XP_MULTIPLIER)).abs() < 1e-12,
            "expected fail XP {fail_dig_xp} == 0.25 * {success_dig_xp}"
        );
    }

    #[test]
    fn flatten_uses_closest_corner_unclamped_and_falls_back_deterministically() {
        let balance = BalanceConfig::default();
        let tile = TileCoord { x: 10, z: 10 };

        let mut grid_slope = WorldGrid::new_flat(20, 10);
        // Closest corner (10, 10) = 20 (TargetHeight = 20).
        // (11, 10) = 22 with neighbor (12, 10) = 24 -> lowering (11, 10) creates slope 3 > max_slope(2).
        // (10, 11) = 21 with flat neighbor (10, 12) = 20 -> valid fallback corner.
        grid_slope
            .set_vertex_soil(VertexCoord { x: 12, z: 10 }, 24)
            .unwrap();
        grid_slope
            .set_vertex_soil(VertexCoord { x: 11, z: 10 }, 22)
            .unwrap();
        grid_slope
            .set_vertex_soil(VertexCoord { x: 10, z: 11 }, 21)
            .unwrap();

        let mut player = PlayerActionState::new(
            10.1,
            10.1,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        let picked = select_flatten_corner(&grid_slope, &player, tile)
            .expect("should fall back to valid second corner");
        assert_eq!(picked, (VertexCoord { x: 10, z: 11 }, -1));

        let stam_before = player.stamina;
        let pending = validate_action_start(
            &grid_slope,
            &player,
            ActionKind::Flatten,
            ActionTarget::Tile(tile),
        )
        .unwrap();
        let outcome =
            execute_action_completion(&mut grid_slope, &mut player, &pending, &balance, 0.0)
                .unwrap();
        assert!(outcome.succeeded);
        assert_eq!(
            outcome.corner_delta,
            Some((VertexCoord { x: 10, z: 11 }, -1))
        );
        assert_eq!(
            grid_slope.vertex_soil(VertexCoord { x: 10, z: 11 }),
            Some(20)
        );
        assert_eq!(player.dirt.count, 1);
        assert!((player.stamina - (stam_before - FLATTEN_STAMINA_COST)).abs() < 1e-5);

        // Now only differing corner is (11, 10) = 22 which is blocked by SlopeTooSteep
        assert_eq!(
            select_flatten_corner(&grid_slope, &player, tile),
            Err(ActionError::SlopeTooSteep)
        );
        assert_eq!(
            validate_action_start(
                &grid_slope,
                &player,
                ActionKind::Flatten,
                ActionTarget::Tile(tile)
            ),
            Err(ActionError::SlopeTooSteep)
        );

        // Flat tile -> AlreadyFlat
        let flat_grid = WorldGrid::new_flat(20, 10);
        assert_eq!(
            select_flatten_corner(&flat_grid, &player, tile),
            Err(ActionError::AlreadyFlat)
        );

        // OnRockLayer fallback test using generated world with varying bedrock elevations
        let world = crate::generate_world(42);
        let mut tested_rock_fallback = false;
        'outer: for tz in 10..(WORLD_TILES as u16 - 10) {
            for tx in 10..(WORLD_TILES as u16 - 10) {
                let c00 = VertexCoord { x: tx, z: tz };
                let c10 = VertexCoord { x: tx + 1, z: tz };
                let c01 = VertexCoord { x: tx, z: tz + 1 };
                let r00 = world.vertex_rock(c00).unwrap();
                let r10 = world.vertex_rock(c10).unwrap();
                let r01 = world.vertex_rock(c01).unwrap();
                if r10 >= r00 + 3 && r01 <= r00 {
                    let mut g = world.clone();
                    let mut high_skill = SkillSet::default();
                    high_skill.set_clamped(SkillId::Digging, 100.0);
                    let mut p = PlayerActionState::new(
                        f32::from(tx) + 0.1,
                        f32::from(tz) + 0.1,
                        high_skill,
                        DirtInventory::default(),
                        Shovel::default(),
                    );
                    if g.set_vertex_soil(c00, r00).is_ok()
                        && g.set_vertex_soil(c10, r10).is_ok()
                        && g.set_vertex_soil(c01, r00 + 2).is_ok()
                        && g.set_vertex_soil(
                            VertexCoord {
                                x: tx + 1,
                                z: tz + 1,
                            },
                            r00,
                        )
                        .is_ok()
                    {
                        let res = select_flatten_corner(&g, &p, TileCoord { x: tx, z: tz });
                        assert_eq!(res, Ok((c01, -1)));
                        g.set_vertex_soil(c01, r00).unwrap();
                        p.dirt.count = 0;
                        assert_eq!(
                            select_flatten_corner(&g, &p, TileCoord { x: tx, z: tz }),
                            Err(ActionError::OnRockLayer)
                        );
                        tested_rock_fallback = true;
                        break 'outer;
                    }
                }
            }
        }
        assert!(
            tested_rock_fallback,
            "expected at least one ridge tile to test OnRockLayer fallback"
        );

        // Flatten raising a corner below TargetHeight when player has dirt
        let mut grid_raise = WorldGrid::new_flat(20, 10);
        grid_raise
            .set_vertex_soil(VertexCoord { x: 11, z: 10 }, 18)
            .unwrap();
        let mut dirt = DirtInventory::default();
        assert!(dirt.add_dirt(1, 12.0, 20));
        let mut raiser =
            PlayerActionState::new(10.1, 10.1, SkillSet::default(), dirt, Shovel::default());
        let p_raise = validate_action_start(
            &grid_raise,
            &raiser,
            ActionKind::Flatten,
            ActionTarget::Tile(tile),
        )
        .unwrap();
        let out_raise =
            execute_action_completion(&mut grid_raise, &mut raiser, &p_raise, &balance, 0.0)
                .unwrap();
        assert_eq!(
            out_raise.corner_delta,
            Some((VertexCoord { x: 11, z: 10 }, 1))
        );
        assert_eq!(
            grid_raise.vertex_soil(VertexCoord { x: 11, z: 10 }),
            Some(19)
        );
        assert_eq!(raiser.dirt.count, 0);

        // No dirt remaining -> NoDirt
        assert_eq!(
            select_flatten_corner(&grid_raise, &raiser, tile),
            Err(ActionError::NoDirt)
        );
    }

    #[test]
    fn pending_action_advance_and_flatten_unclamped_outside_tile() {
        let mut pending = PendingAction {
            kind: ActionKind::Flatten,
            target: ActionTarget::Tile(TileCoord { x: 10, z: 10 }),
            start_x: 9.0,
            start_z: 10.2,
            remaining_secs: 1.5,
            total_secs: 3.5,
        };
        assert!(!pending.advance(0.5));
        assert!((pending.remaining_secs - 1.0).abs() < 1e-6);
        assert!(pending.advance(1.5));
        assert!((pending.remaining_secs - 0.0).abs() < 1e-6);

        // Player standing outside tile (10, 10) at (9.0, 10.9) is closest to (10, 11)
        let mut grid = WorldGrid::new_flat(20, 10);
        grid.set_vertex_soil(VertexCoord { x: 10, z: 11 }, 22)
            .unwrap();
        let state = PlayerActionState::new(
            9.0,
            10.9,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        // Closest corner is (10, 11) with height 22 -> TargetHeight = 22.
        // Remaining corners (10, 10), (11, 10), (11, 11) are all 20 (< 22, need +1) -> NoDirt.
        assert_eq!(
            select_flatten_corner(&grid, &state, TileCoord { x: 10, z: 10 }),
            Err(ActionError::NoDirt)
        );

        // InvalidTarget and OutOfReach for Flatten
        assert_eq!(
            validate_action_start(
                &grid,
                &state,
                ActionKind::Flatten,
                ActionTarget::Corner(VertexCoord { x: 10, z: 10 })
            ),
            Err(ActionError::InvalidTarget)
        );
        assert_eq!(
            validate_action_start(
                &grid,
                &state,
                ActionKind::Flatten,
                ActionTarget::Tile(TileCoord {
                    x: WORLD_TILES as u16,
                    z: 0
                })
            ),
            Err(ActionError::InvalidTarget)
        );
        let far_state = PlayerActionState::new(
            20.0,
            20.0,
            SkillSet::default(),
            DirtInventory::default(),
            Shovel::default(),
        );
        assert_eq!(
            validate_action_start(
                &grid,
                &far_state,
                ActionKind::Flatten,
                ActionTarget::Tile(TileCoord { x: 10, z: 10 })
            ),
            Err(ActionError::OutOfReach)
        );
    }

    #[test]
    fn active_action_cleared_on_completion_and_flatten_inventory_full_fallback() {
        let balance = BalanceConfig::default();
        let tile = TileCoord { x: 10, z: 10 };
        let mut grid = WorldGrid::new_flat(20, 10);
        // (10,10)=20 (closest), (11,10)=22 (diff 2, lower -> blocked by InventoryFull),
        // (10,11)=19 (diff 1, raise -> valid because dirt > 0!).
        grid.set_vertex_soil(VertexCoord { x: 11, z: 10 }, 22)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 10, z: 11 }, 19)
            .unwrap();

        let mut dirt = DirtInventory::default();
        let skills = SkillSet::default();
        let cap = skills.carry_capacity();
        assert!(dirt.add_dirt(cap, 10.0, cap));

        let mut state = PlayerActionState::new(10.1, 10.1, skills, dirt, Shovel::default());
        let pending =
            validate_action_start(&grid, &state, ActionKind::Flatten, ActionTarget::Tile(tile))
                .unwrap();
        state.active_action = Some(pending);

        // Failure roll clears active_action, deducts stamina, leaves terrain and dirt unchanged
        let stam_before = state.stamina;
        let fail_out =
            execute_action_completion(&mut grid, &mut state, &pending, &balance, 1.0).unwrap();
        assert!(!fail_out.succeeded);
        assert!(state.active_action.is_none());
        assert_eq!(state.dirt.count, cap);
        assert_eq!(grid.vertex_soil(VertexCoord { x: 10, z: 11 }), Some(19));
        assert!((state.stamina - (stam_before - FLATTEN_STAMINA_COST)).abs() < 1e-5);

        // Success falls back to raising (10, 11) because (11, 10) is blocked by InventoryFull
        let pending2 =
            validate_action_start(&grid, &state, ActionKind::Flatten, ActionTarget::Tile(tile))
                .unwrap();
        state.active_action = Some(pending2);
        let ok_out =
            execute_action_completion(&mut grid, &mut state, &pending2, &balance, 0.0).unwrap();
        assert!(ok_out.succeeded);
        assert!(state.active_action.is_none());
        assert_eq!(ok_out.corner_delta, Some((VertexCoord { x: 10, z: 11 }, 1)));
        assert_eq!(state.dirt.count, cap - 1);
    }
}
