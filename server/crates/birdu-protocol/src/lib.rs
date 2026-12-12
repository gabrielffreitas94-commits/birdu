//! Wire protocol types, nickname normalization, and versioning for Birdu.

use std::fmt;

use serde::{Deserialize, Serialize};

use birdu::{
    ActionKind, ActionOutcome, ActionTarget, DirtInventory, Shovel, SkillId, SkillSet, SurfaceType,
};

/// Returns the current wire protocol version.
pub fn protocol_version() -> u16 {
    1
}

/// Errors returned when validating or normalizing a player nickname.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NicknameError {
    /// Trimmed nickname has fewer than 2 characters.
    TooShort,
    /// Trimmed nickname exceeds 20 characters.
    TooLong,
    /// Nickname contains a character outside ASCII alphanumeric, `_`, and `-`.
    InvalidCharacter(char),
}

impl fmt::Display for NicknameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "nickname must be at least 2 characters"),
            Self::TooLong => write!(f, "nickname must be at most 20 characters"),
            Self::InvalidCharacter(ch) => {
                write!(
                    f,
                    "nickname contains invalid character '{ch}' (allowed: ASCII letters, digits, '_', '-')"
                )
            }
        }
    }
}

impl std::error::Error for NicknameError {}

fn validate_trimmed_nickname(raw: &str) -> Result<&str, NicknameError> {
    let trimmed = raw.trim();
    let char_count = trimmed.chars().count();
    if char_count < 2 {
        return Err(NicknameError::TooShort);
    }
    if char_count > 20 {
        return Err(NicknameError::TooLong);
    }
    for ch in trimmed.chars() {
        if !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') {
            return Err(NicknameError::InvalidCharacter(ch));
        }
    }
    Ok(trimmed)
}

/// Trims whitespace, enforces `2..=20` ASCII alphanumeric / `_` / `-` characters,
/// and returns the canonical lowercase nickname key.
pub fn normalize_nickname(raw: &str) -> Result<String, NicknameError> {
    let trimmed = validate_trimmed_nickname(raw)?;
    Ok(trimmed.to_ascii_lowercase())
}

/// Trims whitespace and validates a player's display nickname while preserving original casing.
pub fn validate_display_nickname(raw: &str) -> Result<String, NicknameError> {
    let trimmed = validate_trimmed_nickname(raw)?;
    Ok(trimmed.to_string())
}

/// Client-to-server WebSocket JSON message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ClientMsg {
    /// Authenticate into the world with a player nickname.
    Join {
        /// Requested player nickname.
        nickname: String,
    },
    /// Report a local movement step for authoritative validation.
    Move {
        /// Target world X coordinate in meters.
        x: f32,
        /// Target world Z coordinate in meters.
        z: f32,
        /// Character facing yaw in radians.
        yaw: f32,
        /// Whether the player is sprinting.
        sprinting: bool,
        /// Client simulation delta time in seconds.
        dt: f32,
    },
    /// Request to start channeling a terraforming action.
    RequestAction {
        /// Terraforming operation (`Dig`, `Drop`, or `Flatten`).
        kind: ActionKind,
        /// Target corner vertex or tile.
        target: ActionTarget,
    },
    /// Cancel any currently active channeled action.
    CancelAction,
    /// Execute a PoC development/testing command on the server.
    DevCommand {
        /// Command string (for example, `"setskill digging 50"`).
        command: String,
    },
}

impl ClientMsg {
    /// Decodes a JSON text frame into a [`ClientMsg`].
    pub fn from_json(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }

    /// Serializes this [`ClientMsg`] into a JSON text frame.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

/// Single character skill or characteristic formatted for HUD display.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillEntry {
    /// Skill or characteristic identifier.
    pub id: SkillId,
    /// Canonical English display name.
    pub name: String,
    /// Authoritative floating-point skill value (`1.0..=100.0`).
    pub value: f64,
    /// Value formatted with exactly 5 decimal places (e.g. `"1.04258"`).
    pub formatted: String,
}

impl SkillEntry {
    /// Builds a [`SkillEntry`] from `skills` using [`SkillSet::format_skill`] (5 decimal places).
    pub fn from_skill_set(skills: &SkillSet, id: SkillId) -> Self {
        let value = skills.get(id);
        Self {
            id,
            name: id.name().to_string(),
            value,
            formatted: SkillSet::format_skill(value),
        }
    }
}

/// Publicly visible player state replicated to all connected clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerPublicState {
    /// Canonical lowercase player identifier.
    pub id: String,
    /// Case-preserving display nickname.
    pub display_name: String,
    /// World X coordinate in meters.
    pub x: f32,
    /// Ground-anchored elevation in meters.
    pub y: f32,
    /// World Z coordinate in meters.
    pub z: f32,
    /// Facing yaw in radians.
    pub yaw: f32,
    /// Whether the player is currently sprinting.
    pub sprinting: bool,
}

/// Private authoritative player state sent only to the owning client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerPrivateState {
    /// Current stamina pool.
    pub stamina: f32,
    /// Maximum stamina derived from `BodyStamina`.
    pub max_stamina: f32,
    /// Carried dirt unit count.
    pub dirt_count: u32,
    /// Weighted average quality level of carried dirt (`0.0` when empty).
    pub dirt_avg_ql: f64,
    /// Maximum dirt carry capacity derived from `BodyStrength`.
    pub carry_capacity: u32,
    /// Equipped starter shovel quality level.
    pub shovel_ql: f64,
    /// All 8 characteristics and skills with 5-decimal formatted strings.
    pub skills: Vec<SkillEntry>,
}

impl PlayerPrivateState {
    /// Constructs a [`PlayerPrivateState`] snapshot from authoritative simulation state.
    pub fn from_parts(
        stamina: f32,
        skills: &SkillSet,
        dirt: &DirtInventory,
        shovel: &Shovel,
    ) -> Self {
        let skill_entries = SkillId::ALL
            .iter()
            .copied()
            .map(|id| SkillEntry::from_skill_set(skills, id))
            .collect();
        Self {
            stamina,
            max_stamina: skills.max_stamina() as f32,
            dirt_count: dirt.count,
            dirt_avg_ql: dirt.avg_ql,
            carry_capacity: skills.carry_capacity(),
            shovel_ql: shovel.ql,
            skills: skill_entries,
        }
    }
}

/// Initial session handshake payload sent after a successful `Join`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WelcomeMsg {
    /// Joining player's initial public state.
    pub self_player: PlayerPublicState,
    /// Joining player's private stats, inventory, and skills.
    pub private_state: PlayerPrivateState,
    /// Other players currently online in the world.
    pub other_players: Vec<PlayerPublicState>,
    /// Number of chunks along one side of the square world (`8`).
    pub world_chunks: u8,
}

/// Gzip-compressed chunk snapshot payload decoded in the browser via `DecompressionStream('gzip')`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkSnapshotMsg {
    /// Chunk X index (`0..8`).
    pub cx: u8,
    /// Chunk Z index (`0..8`).
    pub cz: u8,
    /// Gzip-compressed little-endian chunk binary payload.
    pub gzip_bytes: Vec<u8>,
}

/// Updated surface material for a tile affected by a vertex height edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileSurfaceUpdate {
    /// Tile X index (`0..256`).
    pub x: u16,
    /// Tile Z index (`0..256`).
    pub z: u16,
    /// Recomputed tile surface material.
    pub surface: SurfaceType,
}

/// Authoritative terrain corner mutation broadcast to all connected clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CornerDeltaMsg {
    /// Vertex X index (`0..=256`).
    pub x: u16,
    /// Vertex Z index (`0..=256`).
    pub z: u16,
    /// New vertex soil height in `HEIGHT_STEP_M` units.
    pub new_soil: i16,
    /// Signed height step delta (`-1` or `+1`).
    pub delta: i16,
    /// Adjacent tiles whose surface material changed or was refreshed.
    pub surface_updates: Vec<TileSurfaceUpdate>,
}

/// Active terraforming channel progress update sent to the acting player.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionProgressMsg {
    /// Terraforming operation in progress.
    pub kind: ActionKind,
    /// Target corner vertex or tile.
    pub target: ActionTarget,
    /// Remaining channel duration in seconds.
    pub remaining_secs: f32,
    /// Total initial channel duration in seconds.
    pub total_secs: f32,
}

/// Server-to-client WebSocket JSON message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ServerMsg {
    /// Accepted join response with self state and online player list.
    Welcome(WelcomeMsg),
    /// Rejected join response with human-readable English reason.
    JoinRejected {
        /// Explanation for why the join request was rejected.
        reason: String,
    },
    /// Compressed snapshot of one `32 × 32` terrain chunk.
    ChunkSnapshot(ChunkSnapshotMsg),
    /// Incremental vertex soil and adjacent tile surface update.
    CornerDelta(CornerDeltaMsg),
    /// Broadcast when another player enters the world.
    PlayerJoined(PlayerPublicState),
    /// Broadcast when a player moves to a new validated position.
    PlayerMoved {
        /// Canonical lowercase player identifier.
        id: String,
        /// World X coordinate in meters.
        x: f32,
        /// Ground-anchored elevation in meters.
        y: f32,
        /// World Z coordinate in meters.
        z: f32,
        /// Facing yaw in radians.
        yaw: f32,
        /// Whether the player is sprinting.
        sprinting: bool,
    },
    /// Broadcast when a player disconnects from the world.
    PlayerLeft {
        /// Canonical lowercase player identifier.
        id: String,
    },
    /// Updated private player state (stamina, inventory, shovel QL, skills).
    PrivateState(PlayerPrivateState),
    /// Progress update for an active terraforming channel.
    ActionProgress(ActionProgressMsg),
    /// Completion outcome of a terraforming action.
    ActionResult(ActionOutcome),
    /// Authoritative position correction (anti-cheat rollback or terrain resync).
    ForcePosition {
        /// Authoritative world X coordinate in meters.
        x: f32,
        /// Authoritative ground-anchored elevation in meters.
        y: f32,
        /// Authoritative world Z coordinate in meters.
        z: f32,
        /// Human-readable reason for the position correction.
        reason: String,
    },
    /// Informational or error notice from the server.
    ServerNotice {
        /// Human-readable English message.
        message: String,
    },
}

impl ServerMsg {
    /// Serializes this [`ServerMsg`] into a JSON text frame.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Decodes a JSON text frame into a [`ServerMsg`].
    pub fn from_json(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }
}

#[cfg(test)]
mod tests {
    use birdu::{
        ActionKind, ActionOutcome, ActionTarget, SkillId, SkillSet, SurfaceType, TileCoord,
        VertexCoord,
    };

    use super::*;

    #[test]
    fn normalize_nickname_trims_lowercases_and_validates() {
        assert_eq!(normalize_nickname("  Alice_01  "), Ok("alice_01".to_string()));
        assert_eq!(
            validate_display_nickname("  Alice_01  "),
            Ok("Alice_01".to_string())
        );
        assert_eq!(normalize_nickname("Bob-99"), Ok("bob-99".to_string()));
        assert_eq!(normalize_nickname("ab"), Ok("ab".to_string()));
        assert_eq!(
            normalize_nickname("a1234567890123456789"),
            Ok("a1234567890123456789".to_string())
        );

        assert_eq!(normalize_nickname(""), Err(NicknameError::TooShort));
        assert_eq!(normalize_nickname("   "), Err(NicknameError::TooShort));
        assert_eq!(normalize_nickname("a"), Err(NicknameError::TooShort));
        assert!(matches!(
            normalize_nickname("bad name!"),
            Err(NicknameError::InvalidCharacter(_))
        ));
        assert!(matches!(
            normalize_nickname("éé"),
            Err(NicknameError::InvalidCharacter(_))
        ));
        assert_eq!(
            normalize_nickname(&"a".repeat(21)),
            Err(NicknameError::TooLong)
        );
    }

    #[test]
    fn client_messages_serialize_with_type_tag_and_round_trip() {
        let cases = vec![
            (
                "Join",
                ClientMsg::Join {
                    nickname: "Alice_01".to_string(),
                },
            ),
            (
                "Move",
                ClientMsg::Move {
                    x: 128.5,
                    z: 127.25,
                    yaw: 1.5,
                    sprinting: true,
                    dt: 0.05,
                },
            ),
            (
                "RequestAction",
                ClientMsg::RequestAction {
                    kind: ActionKind::Dig,
                    target: ActionTarget::Corner(VertexCoord { x: 128, z: 128 }),
                },
            ),
            (
                "RequestAction",
                ClientMsg::RequestAction {
                    kind: ActionKind::Flatten,
                    target: ActionTarget::Tile(TileCoord { x: 120, z: 121 }),
                },
            ),
            ("CancelAction", ClientMsg::CancelAction),
            (
                "DevCommand",
                ClientMsg::DevCommand {
                    command: "setskill digging 50".to_string(),
                },
            ),
        ];

        for (expected_type, msg) in cases {
            let json = msg.to_json().expect("ClientMsg should serialize");
            let val: serde_json::Value =
                serde_json::from_str(&json).expect("serialized JSON should parse");
            assert_eq!(val.get("type").and_then(|v| v.as_str()), Some(expected_type));
            let decoded = ClientMsg::from_json(&json).expect("ClientMsg should deserialize");
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn server_messages_serialize_with_type_tag_and_round_trip() {
        let mut skills = SkillSet::default();
        skills.set_clamped(SkillId::Digging, 1.04258);
        let dirt = DirtInventory {
            count: 2,
            avg_ql: 10.0,
        };
        let shovel = Shovel::default();
        let private_state = PlayerPrivateState::from_parts(102.0, &skills, &dirt, &shovel);

        let digging_entry = private_state
            .skills
            .iter()
            .find(|s| s.id == SkillId::Digging)
            .expect("Digging skill entry present");
        assert_eq!(digging_entry.formatted, "1.04258");
        assert_eq!(private_state.skills.len(), 8);

        let self_player = PlayerPublicState {
            id: "alice_01".to_string(),
            display_name: "Alice_01".to_string(),
            x: 128.5,
            y: 5.0,
            z: 128.5,
            yaw: 0.0,
            sprinting: false,
        };

        let cases = vec![
            (
                "Welcome",
                ServerMsg::Welcome(WelcomeMsg {
                    self_player: self_player.clone(),
                    private_state: private_state.clone(),
                    other_players: vec![],
                    world_chunks: 8,
                }),
            ),
            (
                "JoinRejected",
                ServerMsg::JoinRejected {
                    reason: "Nickname is already online.".to_string(),
                },
            ),
            (
                "ChunkSnapshot",
                ServerMsg::ChunkSnapshot(ChunkSnapshotMsg {
                    cx: 3,
                    cz: 4,
                    gzip_bytes: vec![31, 139, 8, 0, 1, 2, 3],
                }),
            ),
            (
                "CornerDelta",
                ServerMsg::CornerDelta(CornerDeltaMsg {
                    x: 128,
                    z: 129,
                    new_soil: 51,
                    delta: 1,
                    surface_updates: vec![TileSurfaceUpdate {
                        x: 127,
                        z: 128,
                        surface: SurfaceType::Dirt,
                    }],
                }),
            ),
            ("PlayerJoined", ServerMsg::PlayerJoined(self_player.clone())),
            (
                "PlayerMoved",
                ServerMsg::PlayerMoved {
                    id: "alice_01".to_string(),
                    x: 129.0,
                    y: 5.2,
                    z: 128.5,
                    yaw: 0.75,
                    sprinting: true,
                },
            ),
            (
                "PlayerLeft",
                ServerMsg::PlayerLeft {
                    id: "alice_01".to_string(),
                },
            ),
            ("PrivateState", ServerMsg::PrivateState(private_state)),
            (
                "ActionProgress",
                ServerMsg::ActionProgress(ActionProgressMsg {
                    kind: ActionKind::Dig,
                    target: ActionTarget::Corner(VertexCoord { x: 128, z: 128 }),
                    remaining_secs: 2.0,
                    total_secs: 4.0,
                }),
            ),
            (
                "ActionResult",
                ServerMsg::ActionResult(ActionOutcome {
                    succeeded: true,
                    message: "Dug 1 unit of soil.".to_string(),
                    corner_delta: Some((VertexCoord { x: 128, z: 128 }, -1)),
                    xp_gained: vec![(SkillId::Digging, 0.04258)],
                }),
            ),
            (
                "ForcePosition",
                ServerMsg::ForcePosition {
                    x: 128.0,
                    y: 5.0,
                    z: 128.0,
                    reason: "Movement rejected.".to_string(),
                },
            ),
            (
                "ServerNotice",
                ServerMsg::ServerNotice {
                    message: "Skill updated.".to_string(),
                },
            ),
        ];

        for (expected_type, msg) in cases {
            let json = msg.to_json().expect("ServerMsg should serialize");
            let val: serde_json::Value =
                serde_json::from_str(&json).expect("serialized JSON should parse");
            assert_eq!(val.get("type").and_then(|v| v.as_str()), Some(expected_type));
            let decoded = ServerMsg::from_json(&json).expect("ServerMsg should deserialize");
            assert_eq!(decoded, msg);
        }
    }
}
