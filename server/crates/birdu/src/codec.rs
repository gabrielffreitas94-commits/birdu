//! Gzip-compressed little-endian binary chunk serialization.

use std::fmt;
use std::io::{Read, Write};

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;

use crate::coords::{ChunkCoord, SurfaceType, TileCoord, VertexCoord};
use crate::grid::WorldGrid;
use crate::{CHUNK_TILES, WORLD_CHUNKS};

const CHUNK_VERTICES: usize = CHUNK_TILES + 1;
const CHUNK_VERTEX_COUNT: usize = CHUNK_VERTICES * CHUNK_VERTICES;
const CHUNK_TILE_COUNT: usize = CHUNK_TILES * CHUNK_TILES;
const UNCOMPRESSED_CHUNK_BYTES: usize =
    2 + CHUNK_VERTEX_COUNT * 2 + CHUNK_VERTEX_COUNT * 2 + CHUNK_TILE_COUNT;

/// Decoded height and surface arrays for one `32 × 32` tile chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkPayload {
    /// Chunk X index (`0..8`).
    pub cx: u8,
    /// Chunk Z index (`0..8`).
    pub cz: u8,
    /// `33 × 33` vertex soil heights (`lz * 33 + lx`), in [`crate::HEIGHT_STEP_M`] units.
    pub soil: Vec<i16>,
    /// `33 × 33` vertex rock heights (`lz * 33 + lx`), in [`crate::HEIGHT_STEP_M`] units.
    pub rock: Vec<i16>,
    /// `32 × 32` tile surface materials (`lz * 32 + lx`).
    pub surfaces: Vec<SurfaceType>,
}

/// Errors produced when encoding or decoding chunk binary payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// Chunk coordinate lies outside `0..WORLD_CHUNKS`.
    InvalidChunkCoord(ChunkCoord),
    /// Gzip compression failed.
    CompressionFailed(String),
    /// Gzip decompression failed.
    DecompressionFailed(String),
    /// Decompressed buffer did not match the fixed chunk byte size.
    InvalidLength { expected: usize, actual: usize },
    /// Surface byte was not a valid [`SurfaceType`] discriminant.
    InvalidSurfaceByte(u8),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidChunkCoord(c) => {
                write!(f, "invalid chunk coordinate ({}, {})", c.cx, c.cz)
            }
            Self::CompressionFailed(msg) => write!(f, "chunk compression failed: {msg}"),
            Self::DecompressionFailed(msg) => write!(f, "chunk decompression failed: {msg}"),
            Self::InvalidLength { expected, actual } => {
                write!(f, "expected {expected} chunk bytes, got {actual}")
            }
            Self::InvalidSurfaceByte(b) => write!(f, "invalid surface byte: {b}"),
        }
    }
}

impl std::error::Error for CodecError {}

fn append_chunk_vertex_heights(
    raw: &mut Vec<u8>,
    grid: &WorldGrid,
    chunk: ChunkCoord,
    getter: fn(&WorldGrid, VertexCoord) -> Option<i16>,
) -> Result<(), CodecError> {
    let base_x = chunk.cx as usize * CHUNK_TILES;
    let base_z = chunk.cz as usize * CHUNK_TILES;
    for lz in 0..CHUNK_VERTICES {
        for lx in 0..CHUNK_VERTICES {
            let v = VertexCoord {
                x: (base_x + lx) as u16,
                z: (base_z + lz) as u16,
            };
            let height = getter(grid, v).ok_or(CodecError::InvalidChunkCoord(chunk))?;
            raw.extend_from_slice(&height.to_le_bytes());
        }
    }
    Ok(())
}

/// Encodes chunk `chunk` from `grid` into little-endian binary bytes compressed with gzip.
pub fn encode_chunk_gzip(grid: &WorldGrid, chunk: ChunkCoord) -> Result<Vec<u8>, CodecError> {
    if chunk.cx as usize >= WORLD_CHUNKS || chunk.cz as usize >= WORLD_CHUNKS {
        return Err(CodecError::InvalidChunkCoord(chunk));
    }

    let base_x = chunk.cx as usize * CHUNK_TILES;
    let base_z = chunk.cz as usize * CHUNK_TILES;
    let mut raw = Vec::with_capacity(UNCOMPRESSED_CHUNK_BYTES);
    raw.push(chunk.cx);
    raw.push(chunk.cz);

    append_chunk_vertex_heights(&mut raw, grid, chunk, WorldGrid::vertex_soil)?;
    append_chunk_vertex_heights(&mut raw, grid, chunk, WorldGrid::vertex_rock)?;

    for lz in 0..CHUNK_TILES {
        for lx in 0..CHUNK_TILES {
            let t = TileCoord {
                x: (base_x + lx) as u16,
                z: (base_z + lz) as u16,
            };
            let surface = grid
                .tile_surface(t)
                .ok_or(CodecError::InvalidChunkCoord(chunk))?;
            raw.push(surface as u8);
        }
    }

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&raw)
        .map_err(|e| CodecError::CompressionFailed(e.to_string()))?;
    encoder
        .finish()
        .map_err(|e| CodecError::CompressionFailed(e.to_string()))
}

/// Decompresses and decodes a gzip-compressed little-endian chunk payload.
pub fn decode_chunk_gzip(bytes: &[u8]) -> Result<ChunkPayload, CodecError> {
    let decoder = GzDecoder::new(bytes);
    // Cap read to one extra byte past the fixed payload size to bound allocations on malformed input.
    let mut capped = decoder.take((UNCOMPRESSED_CHUNK_BYTES + 1) as u64);
    let mut raw = Vec::with_capacity(UNCOMPRESSED_CHUNK_BYTES);
    capped
        .read_to_end(&mut raw)
        .map_err(|e| CodecError::DecompressionFailed(e.to_string()))?;

    if raw.len() != UNCOMPRESSED_CHUNK_BYTES {
        return Err(CodecError::InvalidLength {
            expected: UNCOMPRESSED_CHUNK_BYTES,
            actual: raw.len(),
        });
    }

    let cx = raw[0];
    let cz = raw[1];
    if cx as usize >= WORLD_CHUNKS || cz as usize >= WORLD_CHUNKS {
        return Err(CodecError::InvalidChunkCoord(ChunkCoord { cx, cz }));
    }

    let soil_start = 2;
    let rock_start = soil_start + CHUNK_VERTEX_COUNT * 2;
    let surface_start = rock_start + CHUNK_VERTEX_COUNT * 2;

    let soil = raw[soil_start..rock_start]
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect();
    let rock = raw[rock_start..surface_start]
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect();

    let mut surfaces = Vec::with_capacity(CHUNK_TILE_COUNT);
    for &b in &raw[surface_start..] {
        let surface = SurfaceType::from_u8(b).ok_or(CodecError::InvalidSurfaceByte(b))?;
        surfaces.push(surface);
    }

    Ok(ChunkPayload {
        cx,
        cz,
        soil,
        rock,
        surfaces,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use flate2::read::GzDecoder;

    use super::*;
    use crate::coords::{ChunkCoord, SurfaceType, TileCoord, VertexCoord};
    use crate::grid::WorldGrid;
    use crate::{CHUNK_TILES, WORLD_CHUNKS};

    #[test]
    fn encode_and_decode_chunk_gzip_round_trips_losslessly() {
        let mut grid = WorldGrid::new_flat(25, -5);
        // Modify boundary vertices & tiles inside chunk (1, 2) => vx 32..=64, vz 64..=96
        grid.set_vertex_soil(VertexCoord { x: 32, z: 64 }, 30)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 64, z: 96 }, -5)
            .unwrap();
        grid.set_tile_surface(TileCoord { x: 33, z: 65 }, SurfaceType::Dirt);
        grid.set_tile_surface(TileCoord { x: 63, z: 95 }, SurfaceType::Rock);

        let chunk = ChunkCoord { cx: 1, cz: 2 };
        let compressed = encode_chunk_gzip(&grid, chunk).expect("chunk encoding should succeed");
        let payload = decode_chunk_gzip(&compressed).expect("chunk decoding should succeed");

        assert_eq!(payload.cx, 1);
        assert_eq!(payload.cz, 2);
        assert_eq!(payload.soil.len(), 33 * 33);
        assert_eq!(payload.rock.len(), 33 * 33);
        assert_eq!(payload.surfaces.len(), 32 * 32);

        for lz in 0..=CHUNK_TILES {
            for lx in 0..=CHUNK_TILES {
                let v = VertexCoord {
                    x: (chunk.cx as usize * CHUNK_TILES + lx) as u16,
                    z: (chunk.cz as usize * CHUNK_TILES + lz) as u16,
                };
                let idx = lz * (CHUNK_TILES + 1) + lx;
                assert_eq!(payload.soil[idx], grid.vertex_soil(v).unwrap());
                assert_eq!(payload.rock[idx], grid.vertex_rock(v).unwrap());
            }
        }

        for lz in 0..CHUNK_TILES {
            for lx in 0..CHUNK_TILES {
                let t = TileCoord {
                    x: (chunk.cx as usize * CHUNK_TILES + lx) as u16,
                    z: (chunk.cz as usize * CHUNK_TILES + lz) as u16,
                };
                let idx = lz * CHUNK_TILES + lx;
                assert_eq!(payload.surfaces[idx], grid.tile_surface(t).unwrap());
            }
        }
    }

    #[test]
    fn binary_layout_uses_expected_little_endian_format() {
        let mut grid = WorldGrid::new_flat(12, -3);
        grid.set_vertex_soil(VertexCoord { x: 32, z: 0 }, 0x0102)
            .unwrap();
        grid.set_tile_surface(TileCoord { x: 32, z: 0 }, SurfaceType::Rock);

        let compressed =
            encode_chunk_gzip(&grid, ChunkCoord { cx: 1, cz: 0 }).expect("encoding should succeed");
        let mut decoder = GzDecoder::new(&compressed[..]);
        let mut raw = Vec::new();
        decoder.read_to_end(&mut raw).unwrap();

        assert_eq!(raw.len(), 2 + 1089 * 2 + 1089 * 2 + 1024);
        assert_eq!(raw[0], 1);
        assert_eq!(raw[1], 0);
        // First soil i16 at bytes [2..4] in little-endian: 0x0102 -> [0x02, 0x01]
        assert_eq!(&raw[2..4], &0x0102_i16.to_le_bytes());
        // First rock i16 at bytes [2 + 2178 .. 2 + 2180]
        assert_eq!(&raw[2180..2182], &(-3_i16).to_le_bytes());
        // First surface byte at 2 + 2178 + 2178 = 4358
        assert_eq!(raw[4358], SurfaceType::Rock as u8);
    }

    #[test]
    fn codec_rejects_invalid_chunk_coords_and_corrupt_bytes() {
        let grid = WorldGrid::new_flat(10, 0);
        assert_eq!(
            encode_chunk_gzip(
                &grid,
                ChunkCoord {
                    cx: WORLD_CHUNKS as u8,
                    cz: 0
                }
            ),
            Err(CodecError::InvalidChunkCoord(ChunkCoord { cx: 8, cz: 0 }))
        );
        assert!(matches!(
            decode_chunk_gzip(b"not valid gzip"),
            Err(CodecError::DecompressionFailed(_))
        ));
    }

    #[test]
    fn decode_rejects_invalid_length_chunk_coord_and_surface_byte() {
        let gzip_bytes = |raw: &[u8]| -> Vec<u8> {
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(raw).unwrap();
            enc.finish().unwrap()
        };

        // Wrong uncompressed length
        let short_gz = gzip_bytes(&[0; 10]);
        assert_eq!(
            decode_chunk_gzip(&short_gz),
            Err(CodecError::InvalidLength {
                expected: UNCOMPRESSED_CHUNK_BYTES,
                actual: 10
            })
        );

        // Invalid chunk coord in header
        let mut bad_coord_raw = vec![0u8; UNCOMPRESSED_CHUNK_BYTES];
        bad_coord_raw[0] = WORLD_CHUNKS as u8;
        assert_eq!(
            decode_chunk_gzip(&gzip_bytes(&bad_coord_raw)),
            Err(CodecError::InvalidChunkCoord(ChunkCoord { cx: 8, cz: 0 }))
        );

        // Invalid surface byte
        let mut bad_surface_raw = vec![0u8; UNCOMPRESSED_CHUNK_BYTES];
        bad_surface_raw[UNCOMPRESSED_CHUNK_BYTES - 1] = 99;
        assert_eq!(
            decode_chunk_gzip(&gzip_bytes(&bad_surface_raw)),
            Err(CodecError::InvalidSurfaceByte(99))
        );
    }
}
