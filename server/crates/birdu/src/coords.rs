//! World grid coordinate and surface types.

use serde::{Deserialize, Serialize};

/// Vertex coordinates in the `257 × 257` world heightmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VertexCoord {
    /// Horizontal X index (`0..=256`).
    pub x: u16,
    /// Horizontal Z index (`0..=256`).
    pub z: u16,
}

/// Tile coordinates in the `256 × 256` world tile grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TileCoord {
    /// Horizontal X index (`0..256`).
    pub x: u16,
    /// Horizontal Z index (`0..256`).
    pub z: u16,
}

/// Chunk coordinates in the `8 × 8` world chunk grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChunkCoord {
    /// Chunk X index (`0..8`).
    pub cx: u8,
    /// Chunk Z index (`0..8`).
    pub cz: u8,
}

/// Surface material displayed on a terrain tile.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SurfaceType {
    /// Undisturbed vegetated topsoil.
    Grass = 0,
    /// Exposed or newly placed soil.
    Dirt = 1,
    /// Exposed bedrock (`soil == rock` at all four corners).
    Rock = 2,
}

impl SurfaceType {
    /// Converts a wire byte into a [`SurfaceType`].
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Grass),
            1 => Some(Self::Dirt),
            2 => Some(Self::Rock),
            _ => None,
        }
    }
}
