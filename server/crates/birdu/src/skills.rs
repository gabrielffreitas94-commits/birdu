//! Wurm-inspired characteristics, Digging skill curve, balance tuning, and minimal dirt inventory.

use serde::{Deserialize, Serialize};

/// Minimum valid skill or characteristic value.
pub const MIN_SKILL: f64 = 1.0;

/// Maximum valid skill or characteristic value.
pub const MAX_SKILL: f64 = 100.0;

/// Minimum digging slope limit in height steps.
pub const MIN_DIG_SLOPE: i16 = 2;

/// Maximum digging slope limit in height steps.
pub const MAX_DIG_SLOPE: i16 = 15;

/// Default starter shovel quality level.
pub const STARTER_SHOVEL_QL: f64 = 10.0;

/// Identifier for each character characteristic and terraforming skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SkillId {
    /// Governs carry capacity (`20 + floor(BodyStrength * 1.5)`).
    BodyStrength,
    /// Governs maximum stamina (`100 + BodyStamina * 2`).
    BodyStamina,
    /// Contributes to terraforming action speed and precision.
    BodyControl,
    /// Increases skill gain learning speed.
    MindLogic,
    /// Contributes to terraforming channel speed.
    MindSpeed,
    /// Contributes minor resilience during difficult actions.
    SoulStrength,
    /// Represents mental depth and composure.
    SoulDepth,
    /// Primary terraforming skill governing slope limits, speed, and success chance.
    Digging,
}

impl SkillId {
    /// Canonical ordered list of all eight characteristics and skills.
    pub const ALL: [SkillId; 8] = [
        SkillId::BodyStrength,
        SkillId::BodyStamina,
        SkillId::BodyControl,
        SkillId::MindLogic,
        SkillId::MindSpeed,
        SkillId::SoulStrength,
        SkillId::SoulDepth,
        SkillId::Digging,
    ];

    /// Zero-based storage index corresponding to [`SkillId::ALL`].
    pub const fn index(self) -> usize {
        match self {
            SkillId::BodyStrength => 0,
            SkillId::BodyStamina => 1,
            SkillId::BodyControl => 2,
            SkillId::MindLogic => 3,
            SkillId::MindSpeed => 4,
            SkillId::SoulStrength => 5,
            SkillId::SoulDepth => 6,
            SkillId::Digging => 7,
        }
    }

    /// Canonical English display name for the skill or characteristic.
    pub const fn name(self) -> &'static str {
        match self {
            SkillId::BodyStrength => "BodyStrength",
            SkillId::BodyStamina => "BodyStamina",
            SkillId::BodyControl => "BodyControl",
            SkillId::MindLogic => "MindLogic",
            SkillId::MindSpeed => "MindSpeed",
            SkillId::SoulStrength => "SoulStrength",
            SkillId::SoulDepth => "SoulDepth",
            SkillId::Digging => "Digging",
        }
    }

    /// Resolves a skill name case-insensitively, ignoring spaces, underscores, and hyphens.
    pub fn from_str_insensitive(input: &str) -> Option<SkillId> {
        let normalized: String = input
            .chars()
            .filter(|c| !c.is_ascii_whitespace() && *c != '_' && *c != '-')
            .flat_map(|c| c.to_lowercase())
            .collect();

        match normalized.as_str() {
            "bodystrength" => Some(SkillId::BodyStrength),
            "bodystamina" => Some(SkillId::BodyStamina),
            "bodycontrol" => Some(SkillId::BodyControl),
            "mindlogic" => Some(SkillId::MindLogic),
            "mindspeed" => Some(SkillId::MindSpeed),
            "soulstrength" => Some(SkillId::SoulStrength),
            "souldepth" => Some(SkillId::SoulDepth),
            "digging" => Some(SkillId::Digging),
            _ => None,
        }
    }
}

/// Tunable balance configuration for the ultra-slow asymptotic skill curve and XP rewards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BalanceConfig {
    /// Base skill gain for a successful dig action.
    pub base_dig_gain: f64,
    /// Base skill gain for a successful soil drop action.
    pub base_drop_gain: f64,
    /// Base skill gain for a successful flatten action.
    pub base_flatten_gain: f64,
    /// Base characteristic gain awarded alongside terraforming actions.
    pub base_characteristic_gain: f64,
    /// Multiplier applied to XP when an action fails (`0.25`).
    pub fail_xp_multiplier: f64,
    /// Exponent applied to `(1 - skill / max_skill)` in the gain curve (`2.5`).
    pub curve_exponent: f64,
    /// Linear denominator factor `1 + skill * curve_slowdown` (`0.15`).
    pub curve_slowdown: f64,
    /// Learning bonus per point of `MindLogic` above `1.0`.
    pub mind_logic_bonus_per_point: f64,
    /// Minimum skill level (`1.0`).
    pub min_skill: f64,
    /// Maximum skill level (`100.0`).
    pub max_skill: f64,
}

impl Default for BalanceConfig {
    fn default() -> Self {
        Self {
            base_dig_gain: 0.045,
            base_drop_gain: 0.030,
            base_flatten_gain: 0.040,
            base_characteristic_gain: 0.015,
            fail_xp_multiplier: f64::from(crate::FAIL_XP_MULTIPLIER),
            curve_exponent: 2.5,
            curve_slowdown: 0.15,
            mind_logic_bonus_per_point: 0.005,
            min_skill: MIN_SKILL,
            max_skill: MAX_SKILL,
        }
    }
}

impl BalanceConfig {
    /// Computes asymptotic skill gain using this configuration's curve parameters.
    pub fn compute_gain(
        &self,
        current: f64,
        base_gain: f64,
        difficulty_factor: f64,
        mind_logic: f64,
    ) -> f64 {
        if !current.is_finite()
            || !base_gain.is_finite()
            || !difficulty_factor.is_finite()
            || !mind_logic.is_finite()
            || base_gain <= 0.0
            || difficulty_factor <= 0.0
        {
            return 0.0;
        }

        let skill = current.clamp(self.min_skill, self.max_skill);
        if skill >= self.max_skill {
            return 0.0;
        }

        let mind_logic_clamped = mind_logic.clamp(self.min_skill, self.max_skill);
        let mind_logic_bonus =
            1.0 + (mind_logic_clamped - self.min_skill) * self.mind_logic_bonus_per_point;
        let headroom = (1.0 - skill / self.max_skill)
            .max(0.0)
            .powf(self.curve_exponent);
        let slowdown = 1.0 + skill * self.curve_slowdown;

        base_gain * difficulty_factor * mind_logic_bonus * headroom / slowdown
    }
}

/// Computes ultra-slow asymptotic skill gain using the default balance configuration:
/// `base_gain * difficulty_factor * mind_logic_bonus * (1 - skill/100)^2.5 / (1 + skill * 0.15)`.
pub fn compute_skill_gain(
    current: f64,
    base_gain: f64,
    difficulty_factor: f64,
    mind_logic: f64,
) -> f64 {
    BalanceConfig::default().compute_gain(current, base_gain, difficulty_factor, mind_logic)
}

/// Complete set of character characteristics and terraforming skills (`1.00000..=100.00000`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SkillSet {
    values: [f64; 8],
}

impl Default for SkillSet {
    fn default() -> Self {
        Self {
            values: [MIN_SKILL; 8],
        }
    }
}

impl SkillSet {
    /// Returns the current value of the given skill or characteristic.
    pub fn get(&self, id: SkillId) -> f64 {
        self.values[id.index()]
    }

    /// Sets the given skill or characteristic, clamped to `1.00000..=100.00000`.
    pub fn set_clamped(&mut self, id: SkillId, value: f64) {
        let clamped = if value.is_finite() {
            value.clamp(MIN_SKILL, MAX_SKILL)
        } else {
            MIN_SKILL
        };
        self.values[id.index()] = clamped;
    }

    /// Adds an XP gain delta to the given skill or characteristic, clamped at `100.00000`.
    pub fn add_gain(&mut self, id: SkillId, gain: f64) {
        if gain.is_finite() && gain > 0.0 {
            let next = self.get(id) + gain;
            self.set_clamped(id, next);
        }
    }

    /// Returns the maximum terrain slope (in height steps, `2..=15`) this character can dig.
    pub fn max_slope_for_digging(&self) -> i16 {
        let digging = self.get(SkillId::Digging).clamp(MIN_SKILL, MAX_SKILL);
        let progress = (digging - MIN_SKILL) / (MAX_SKILL - MIN_SKILL);
        let span = f64::from(MAX_DIG_SLOPE - MIN_DIG_SLOPE);
        (MIN_DIG_SLOPE + (progress * span).floor() as i16).clamp(MIN_DIG_SLOPE, MAX_DIG_SLOPE)
    }

    /// Returns the maximum number of soil units the character can carry:
    /// `20 + floor(BodyStrength * 1.5)`.
    pub fn carry_capacity(&self) -> u32 {
        let str_val = self.get(SkillId::BodyStrength).clamp(MIN_SKILL, MAX_SKILL);
        20 + (str_val * 1.5).floor() as u32
    }

    /// Returns the character's maximum stamina: `100 + BodyStamina * 2`.
    pub fn max_stamina(&self) -> f64 {
        let stam = self.get(SkillId::BodyStamina).clamp(MIN_SKILL, MAX_SKILL);
        100.0 + stam * 2.0
    }

    /// Scales a base channel duration in seconds down by up to 50% as Digging, MindSpeed, and BodyControl improve.
    pub fn action_duration_secs(&self, base_secs: f64) -> f64 {
        if !base_secs.is_finite() || base_secs <= 0.0 {
            return 0.0;
        }
        let effective = (self.get(SkillId::Digging) * 0.6
            + self.get(SkillId::MindSpeed) * 0.2
            + self.get(SkillId::BodyControl) * 0.2)
            .clamp(MIN_SKILL, MAX_SKILL);
        let progress = (effective - MIN_SKILL) / (MAX_SKILL - MIN_SKILL);
        let multiplier = 1.0 - 0.5 * progress;
        base_secs * multiplier
    }

    /// Computes action success probability in `0.05..=0.99` from difficulty, local slope, and shovel QL.
    pub fn success_chance(&self, base_difficulty: f64, local_slope: i16, shovel_ql: f64) -> f64 {
        let ql = if shovel_ql.is_finite() {
            shovel_ql.clamp(MIN_SKILL, MAX_SKILL)
        } else {
            MIN_SKILL
        };
        let base_diff = if base_difficulty.is_finite() {
            base_difficulty.max(0.0)
        } else {
            0.0
        };

        let effective_skill = self.get(SkillId::Digging)
            + ql * 0.2
            + (self.get(SkillId::BodyControl) - MIN_SKILL) * 0.1
            + (self.get(SkillId::SoulStrength) - MIN_SKILL) * 0.05;
        let slope_penalty = f64::from(local_slope.unsigned_abs()) * 2.5;
        let difficulty = base_diff + slope_penalty;

        let logit = (effective_skill + 15.0 - difficulty) * 0.08;
        let prob = 1.0 / (1.0 + (-logit).exp());
        prob.clamp(0.05, 0.99)
    }

    /// Formats a skill value with exactly 5 decimal places (e.g. `"1.04258"`).
    pub fn format_skill(value: f64) -> String {
        format!("{value:.5}")
    }
}

/// Non-breaking starter shovel tool carried by every player.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Shovel {
    /// Quality level of the shovel (`1.00..=100.00`, starter default `10.00`).
    pub ql: f64,
}

impl Default for Shovel {
    fn default() -> Self {
        Self {
            ql: STARTER_SHOVEL_QL,
        }
    }
}

impl Shovel {
    /// Creates a shovel with quality level clamped to `1.0..=100.0`.
    pub fn new(ql: f64) -> Self {
        let clamped = if ql.is_finite() {
            ql.clamp(MIN_SKILL, MAX_SKILL)
        } else {
            STARTER_SHOVEL_QL
        };
        Self { ql: clamped }
    }
}

/// Minimal soil inventory tracking carried dirt units and their weighted average quality level.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct DirtInventory {
    /// Number of dirt units currently carried.
    pub count: u32,
    /// Weighted average quality level of carried dirt units (`0.0` when empty).
    pub avg_ql: f64,
}

impl DirtInventory {
    /// Adds `units` of dirt at `ql` if `count + units <= max_cap`, updating the weighted average QL.
    /// Returns `false` without mutating state if capacity would be exceeded.
    pub fn add_dirt(&mut self, units: u32, ql: f64, max_cap: u32) -> bool {
        let Some(new_count) = self.count.checked_add(units) else {
            return false;
        };
        if new_count > max_cap {
            return false;
        }
        if units == 0 {
            return true;
        }

        let safe_ql = if ql.is_finite() {
            ql.clamp(MIN_SKILL, MAX_SKILL)
        } else {
            MIN_SKILL
        };

        if self.count == 0 {
            self.avg_ql = safe_ql;
        } else {
            let total_ql = self.avg_ql * f64::from(self.count) + safe_ql * f64::from(units);
            self.avg_ql = total_ql / f64::from(new_count);
        }
        self.count = new_count;
        true
    }

    /// Removes one unit of dirt from inventory, returning its average QL if available.
    pub fn take_one(&mut self) -> Option<f64> {
        if self.count == 0 {
            return None;
        }
        let ql = self.avg_ql;
        self.count -= 1;
        if self.count == 0 {
            self.avg_ql = 0.0;
        }
        Some(ql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skillset_defaults_formatting_and_clamping() {
        let mut skills = SkillSet::default();
        assert_eq!(SkillId::ALL.len(), 8);
        for id in SkillId::ALL {
            assert!((skills.get(id) - 1.0).abs() < 1e-9);
        }

        assert_eq!(SkillSet::format_skill(1.042578), "1.04258");
        assert_eq!(SkillSet::format_skill(1.0), "1.00000");

        skills.set_clamped(SkillId::Digging, 0.25);
        assert!((skills.get(SkillId::Digging) - 1.0).abs() < 1e-9);

        skills.set_clamped(SkillId::Digging, 150.0);
        assert!((skills.get(SkillId::Digging) - 100.0).abs() < 1e-9);

        skills.set_clamped(SkillId::MindLogic, 42.125);
        assert!((skills.get(SkillId::MindLogic) - 42.125).abs() < 1e-9);

        skills.add_gain(SkillId::MindLogic, 10.0);
        assert!((skills.get(SkillId::MindLogic) - 52.125).abs() < 1e-9);
    }

    #[test]
    fn skill_id_from_str_insensitive_resolves_all_variants() {
        assert_eq!(
            SkillId::from_str_insensitive("digging"),
            Some(SkillId::Digging)
        );
        assert_eq!(
            SkillId::from_str_insensitive("BodyStrength"),
            Some(SkillId::BodyStrength)
        );
        assert_eq!(
            SkillId::from_str_insensitive("body_stamina"),
            Some(SkillId::BodyStamina)
        );
        assert_eq!(
            SkillId::from_str_insensitive("MIND LOGIC"),
            Some(SkillId::MindLogic)
        );
        assert_eq!(
            SkillId::from_str_insensitive("soul-depth"),
            Some(SkillId::SoulDepth)
        );
        assert_eq!(SkillId::from_str_insensitive("unknown"), None);
    }

    #[test]
    fn max_slope_for_digging_bounds_and_monotonic() {
        let mut skills = SkillSet::default();
        assert_eq!(skills.max_slope_for_digging(), 2);

        let mut prev = skills.max_slope_for_digging();
        for level in 2..=100 {
            skills.set_clamped(SkillId::Digging, f64::from(level));
            let slope = skills.max_slope_for_digging();
            assert!(slope >= prev, "slope decreased at level {level}");
            assert!((2..=15).contains(&slope));
            prev = slope;
        }
        assert_eq!(prev, 15);
    }

    #[test]
    fn compute_skill_gain_follows_ultra_slow_asymptotic_curve() {
        let gain_at_1 = compute_skill_gain(1.0, 0.045, 1.0, 1.0);
        assert!(
            gain_at_1 > 0.015 && gain_at_1 < 0.060,
            "gain_at_1 was {gain_at_1}"
        );

        let gain_at_50 = compute_skill_gain(50.0, 0.045, 1.0, 1.0);
        assert!(
            gain_at_50 < gain_at_1 * 0.10,
            "gain_at_50 ({gain_at_50}) was not < 10% of gain_at_1 ({gain_at_1})"
        );

        let gain_at_100 = compute_skill_gain(100.0, 0.045, 1.0, 1.0);
        assert!(
            gain_at_100.abs() < 1e-12,
            "gain_at_100 should be 0.0, got {gain_at_100}"
        );
    }

    #[test]
    fn carry_capacity_and_max_stamina_formulas() {
        let mut skills = SkillSet::default();
        assert_eq!(skills.carry_capacity(), 21);
        assert!((skills.max_stamina() - 102.0).abs() < 1e-9);

        skills.set_clamped(SkillId::BodyStrength, 100.0);
        skills.set_clamped(SkillId::BodyStamina, 100.0);
        assert_eq!(skills.carry_capacity(), 170);
        assert!((skills.max_stamina() - 300.0).abs() < 1e-9);
    }

    #[test]
    fn balance_config_and_shovel_defaults() {
        let cfg = BalanceConfig::default();
        assert!((cfg.fail_xp_multiplier - 0.25).abs() < 1e-9);

        let shovel = Shovel::default();
        assert!((shovel.ql - 10.0).abs() < 1e-9);
    }

    #[test]
    fn action_duration_and_success_chance_behave_sanely() {
        let mut skills = SkillSet::default();
        let start_dur = skills.action_duration_secs(4.0);
        let start_chance = skills.success_chance(5.0, 0, Shovel::default().ql);
        assert!(start_dur > 0.0 && start_dur <= 4.0);
        assert!((0.0..=1.0).contains(&start_chance));

        skills.set_clamped(SkillId::Digging, 80.0);
        skills.set_clamped(SkillId::MindSpeed, 80.0);
        skills.set_clamped(SkillId::BodyControl, 80.0);
        let high_dur = skills.action_duration_secs(4.0);
        let high_chance = skills.success_chance(5.0, 0, 50.0);
        assert!(high_dur < start_dur);
        assert!(high_chance > start_chance);
    }

    #[test]
    fn dirt_inventory_weighted_avg_and_capacity() {
        let mut inv = DirtInventory::default();
        assert!(inv.add_dirt(1, 10.0, 2));
        assert!(inv.add_dirt(1, 20.0, 2));
        assert_eq!(inv.count, 2);
        assert!((inv.avg_ql - 15.0).abs() < 1e-9);

        // Exceeding max_cap must fail without mutating state
        assert!(!inv.add_dirt(1, 50.0, 2));
        assert_eq!(inv.count, 2);
        assert!((inv.avg_ql - 15.0).abs() < 1e-9);

        assert_eq!(inv.take_one(), Some(15.0));
        assert_eq!(inv.count, 1);
        assert_eq!(inv.take_one(), Some(15.0));
        assert_eq!(inv.count, 0);
        assert!((inv.avg_ql - 0.0).abs() < 1e-9);
        assert_eq!(inv.take_one(), None);
    }
}
