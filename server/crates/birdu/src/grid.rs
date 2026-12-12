//! Authoritative terrain heightmap and surface grid.

use std::fmt;

use crate::coords::{ChunkCoord, SurfaceType, TileCoord, VertexCoord};
use crate::{CHUNK_TILES, HEIGHT_STEP_M, TILE_SIZE_M, WORLD_CHUNKS, WORLD_TILES, WORLD_VERTICES};

/// Errors returned when mutating [`WorldGrid`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridError {
    /// Vertex coordinate lies outside `0..WORLD_VERTICES`.
    OutOfBounds,
    /// Attempted to lower soil below the vertex's rock layer.
    BelowRockLayer,
}

impl fmt::Display for GridError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfBounds => write!(f, "vertex coordinate is out of bounds"),
            Self::BelowRockLayer => write!(f, "cannot set soil height below rock layer"),
        }
    }
}

impl std::error::Error for GridError {}

/// Authoritative world terrain grid (`257 × 257` vertices, `256 × 256` tiles).
///
/// Heights are stored in row-major (`z * width + x`) order in units of [`HEIGHT_STEP_M`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldGrid {
    soil: Vec<i16>,
    rock: Vec<i16>,
    surfaces: Vec<SurfaceType>,
}

impl WorldGrid {
    /// Creates a flat world with uniform `soil` and `rock` elevations.
    ///
    /// Clamps `soil` up to `rock` if needed so `soil >= rock` always holds.
    pub fn new_flat(soil: i16, rock: i16) -> Self {
        let effective_soil = soil.max(rock);
        let surface = if effective_soil == rock {
            SurfaceType::Rock
        } else {
            SurfaceType::Grass
        };
        let vertex_count = WORLD_VERTICES * WORLD_VERTICES;
        let tile_count = WORLD_TILES * WORLD_TILES;
        Self {
            soil: vec![effective_soil; vertex_count],
            rock: vec![rock; vertex_count],
            surfaces: vec![surface; tile_count],
        }
    }

    pub(crate) fn from_layers(soil: Vec<i16>, rock: Vec<i16>, surfaces: Vec<SurfaceType>) -> Self {
        debug_assert_eq!(soil.len(), WORLD_VERTICES * WORLD_VERTICES);
        debug_assert_eq!(rock.len(), WORLD_VERTICES * WORLD_VERTICES);
        debug_assert_eq!(surfaces.len(), WORLD_TILES * WORLD_TILES);
        Self {
            soil,
            rock,
            surfaces,
        }
    }

    fn vertex_index(v: VertexCoord) -> Option<usize> {
        let x = v.x as usize;
        let z = v.z as usize;
        if x < WORLD_VERTICES && z < WORLD_VERTICES {
            Some(z * WORLD_VERTICES + x)
        } else {
            None
        }
    }

    fn tile_index(t: TileCoord) -> Option<usize> {
        let x = t.x as usize;
        let z = t.z as usize;
        if x < WORLD_TILES && z < WORLD_TILES {
            Some(z * WORLD_TILES + x)
        } else {
            None
        }
    }

    /// Returns the soil surface elevation (in [`HEIGHT_STEP_M`] units) at vertex `v`.
    pub fn vertex_soil(&self, v: VertexCoord) -> Option<i16> {
        Self::vertex_index(v).map(|idx| self.soil[idx])
    }

    /// Returns the bedrock elevation (in [`HEIGHT_STEP_M`] units) at vertex `v`.
    pub fn vertex_rock(&self, v: VertexCoord) -> Option<i16> {
        Self::vertex_index(v).map(|idx| self.rock[idx])
    }

    /// Updates soil elevation at vertex `v`, enforcing `new_soil >= rock` and
    /// recomputing adjacent tile surfaces when elevation changes.
    pub fn set_vertex_soil(&mut self, v: VertexCoord, new_soil: i16) -> Result<(), GridError> {
        let idx = Self::vertex_index(v).ok_or(GridError::OutOfBounds)?;
        if new_soil < self.rock[idx] {
            return Err(GridError::BelowRockLayer);
        }
        if self.soil[idx] != new_soil {
            self.soil[idx] = new_soil;
            self.recompute_adjacent_tiles(v);
        }
        Ok(())
    }

    /// Returns the surface type of tile `t`, or `None` if out of bounds.
    pub fn tile_surface(&self, t: TileCoord) -> Option<SurfaceType> {
        Self::tile_index(t).map(|idx| self.surfaces[idx])
    }

    /// Sets the surface type of tile `t`. No-ops safely if `t` is out of bounds.
    pub fn set_tile_surface(&mut self, t: TileCoord, s: SurfaceType) {
        if let Some(idx) = Self::tile_index(t) {
            self.surfaces[idx] = s;
        }
    }

    /// Recomputes surfaces (`Rock` if all 4 corners sit on bedrock, else `Dirt`)
    /// for all valid tiles sharing vertex `v`.
    pub fn recompute_adjacent_tiles(&mut self, v: VertexCoord) {
        if Self::vertex_index(v).is_none() {
            return;
        }
        let max_tile = WORLD_TILES as u16;
        let x_start = v.x.saturating_sub(1);
        let x_end = v.x.min(max_tile - 1);
        let z_start = v.z.saturating_sub(1);
        let z_end = v.z.min(max_tile - 1);

        for tz in z_start..=z_end {
            for tx in x_start..=x_end {
                let tile = TileCoord { x: tx, z: tz };
                let surface = if self.tile_all_rock(tile) {
                    SurfaceType::Rock
                } else {
                    SurfaceType::Dirt
                };
                self.set_tile_surface(tile, surface);
            }
        }
    }

    fn tile_all_rock(&self, t: TileCoord) -> bool {
        for dz in 0..=1 {
            for dx in 0..=1 {
                let v = VertexCoord {
                    x: t.x + dx,
                    z: t.z + dz,
                };
                if let Some(idx) = Self::vertex_index(v) {
                    if self.soil[idx] != self.rock[idx] {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Returns all chunks that contain vertex `v` (up to 4 on chunk borders).
    pub fn affected_chunks_for_vertex(v: VertexCoord) -> Vec<ChunkCoord> {
        affected_chunks_for_vertex(v)
    }

    /// Returns the maximum height delta (in [`HEIGHT_STEP_M`] units) between
    /// `candidate_soil` at `v` and any existing cardinal neighbor vertex.
    pub fn max_cardinal_slope_at(&self, v: VertexCoord, candidate_soil: i16) -> i16 {
        if Self::vertex_index(v).is_none() {
            return 0;
        }
        let mut max_delta: i32 = 0;
        let mut check_neighbor = |nx: u16, nz: u16| {
            if let Some(neighbor_soil) = self.vertex_soil(VertexCoord { x: nx, z: nz }) {
                let delta = (candidate_soil as i32 - neighbor_soil as i32).abs();
                if delta > max_delta {
                    max_delta = delta;
                }
            }
        };

        if v.x > 0 {
            check_neighbor(v.x - 1, v.z);
        }
        if (v.x as usize) + 1 < WORLD_VERTICES {
            check_neighbor(v.x + 1, v.z);
        }
        if v.z > 0 {
            check_neighbor(v.x, v.z - 1);
        }
        if (v.z as usize) + 1 < WORLD_VERTICES {
            check_neighbor(v.x, v.z + 1);
        }

        max_delta.min(i16::MAX as i32) as i16
    }

    /// Bilinearly interpolates world ground elevation in meters at `(x, z)`,
    /// returning `None` outside `[0.0, WORLD_TILES * TILE_SIZE_M]`.
    pub fn ground_height_m(&self, x: f32, z: f32) -> Option<f32> {
        let world_max_m = WORLD_TILES as f32 * TILE_SIZE_M;
        if !(0.0..=world_max_m).contains(&x) || !(0.0..=world_max_m).contains(&z) {
            return None;
        }

        let gx = x / TILE_SIZE_M;
        let gz = z / TILE_SIZE_M;
        let tx = (gx.floor() as usize).min(WORLD_TILES - 1);
        let tz = (gz.floor() as usize).min(WORLD_TILES - 1);
        let fx = (gx - tx as f32).clamp(0.0, 1.0);
        let fz = (gz - tz as f32).clamp(0.0, 1.0);

        let h00 = self.vertex_soil(VertexCoord {
            x: tx as u16,
            z: tz as u16,
        })? as f32;
        let h10 = self.vertex_soil(VertexCoord {
            x: (tx + 1) as u16,
            z: tz as u16,
        })? as f32;
        let h01 = self.vertex_soil(VertexCoord {
            x: tx as u16,
            z: (tz + 1) as u16,
        })? as f32;
        let h11 = self.vertex_soil(VertexCoord {
            x: (tx + 1) as u16,
            z: (tz + 1) as u16,
        })? as f32;

        let top = h00 * (1.0 - fx) + h10 * fx;
        let bottom = h01 * (1.0 - fx) + h11 * fx;
        let steps = top * (1.0 - fz) + bottom * fz;
        Some(steps * HEIGHT_STEP_M)
    }
}

fn chunk_axes_for_vertex(coord: usize) -> [Option<u8>; 2] {
    let last_chunk = (WORLD_CHUNKS - 1) as u8;
    if coord == 0 {
        [Some(0), None]
    } else if coord == WORLD_TILES {
        [Some(last_chunk), None]
    } else if coord.is_multiple_of(CHUNK_TILES) {
        let upper = (coord / CHUNK_TILES) as u8;
        [Some(upper - 1), Some(upper)]
    } else {
        [Some((coord / CHUNK_TILES) as u8), None]
    }
}

/// Returns all chunks sharing vertex `v`, or an empty list if `v` is out of bounds.
pub fn affected_chunks_for_vertex(v: VertexCoord) -> Vec<ChunkCoord> {
    let vx = v.x as usize;
    let vz = v.z as usize;
    if vx >= WORLD_VERTICES || vz >= WORLD_VERTICES {
        return Vec::new();
    }

    let cxs = chunk_axes_for_vertex(vx);
    let czs = chunk_axes_for_vertex(vz);
    let mut result = Vec::with_capacity(4);
    for cz in czs.into_iter().flatten() {
        for cx in cxs.into_iter().flatten() {
            result.push(ChunkCoord { cx, cz });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::{ChunkCoord, SurfaceType, TileCoord, VertexCoord};
    use crate::{HEIGHT_STEP_M, WORLD_CHUNKS, WORLD_TILES, WORLD_VERTICES};

    #[test]
    fn new_flat_initializes_vertices_and_surfaces() {
        let grass_grid = WorldGrid::new_flat(20, 10);
        assert_eq!(grass_grid.vertex_soil(VertexCoord { x: 0, z: 0 }), Some(20));
        assert_eq!(
            grass_grid.vertex_rock(VertexCoord { x: 256, z: 256 }),
            Some(10)
        );
        assert_eq!(
            grass_grid.tile_surface(TileCoord { x: 128, z: 128 }),
            Some(SurfaceType::Grass)
        );

        let rock_grid = WorldGrid::new_flat(10, 10);
        assert_eq!(
            rock_grid.tile_surface(TileCoord { x: 0, z: 0 }),
            Some(SurfaceType::Rock)
        );
    }

    #[test]
    fn out_of_bounds_queries_return_none_and_reject_writes() {
        let mut grid = WorldGrid::new_flat(20, 10);
        assert_eq!(
            grid.vertex_soil(VertexCoord {
                x: WORLD_VERTICES as u16,
                z: 0
            }),
            None
        );
        assert_eq!(
            grid.vertex_rock(VertexCoord {
                x: 0,
                z: WORLD_VERTICES as u16
            }),
            None
        );
        assert_eq!(
            grid.tile_surface(TileCoord {
                x: WORLD_TILES as u16,
                z: 0
            }),
            None
        );
        assert_eq!(
            grid.set_vertex_soil(
                VertexCoord {
                    x: WORLD_VERTICES as u16,
                    z: 0
                },
                15
            ),
            Err(GridError::OutOfBounds)
        );
        // Should not panic on out-of-bounds surface or recompute calls
        grid.set_tile_surface(
            TileCoord {
                x: WORLD_TILES as u16,
                z: WORLD_TILES as u16,
            },
            SurfaceType::Dirt,
        );
        grid.recompute_adjacent_tiles(VertexCoord {
            x: WORLD_VERTICES as u16,
            z: WORLD_VERTICES as u16,
        });
    }

    #[test]
    fn set_vertex_soil_enforces_rock_invariant_and_updates_tile_surfaces() {
        let mut grid = WorldGrid::new_flat(15, 10);

        let err = grid.set_vertex_soil(VertexCoord { x: 10, z: 10 }, 9);
        assert_eq!(err, Err(GridError::BelowRockLayer));
        assert_eq!(grid.vertex_soil(VertexCoord { x: 10, z: 10 }), Some(15));

        // Digging 1 corner turns adjacent tile to Dirt
        grid.set_vertex_soil(VertexCoord { x: 10, z: 10 }, 10)
            .unwrap();
        assert_eq!(
            grid.tile_surface(TileCoord { x: 10, z: 10 }),
            Some(SurfaceType::Dirt)
        );

        // Dig remaining 3 corners of tile (10, 10) down to rock (10)
        grid.set_vertex_soil(VertexCoord { x: 11, z: 10 }, 10)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 10, z: 11 }, 10)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 11, z: 11 }, 10)
            .unwrap();
        assert_eq!(
            grid.tile_surface(TileCoord { x: 10, z: 10 }),
            Some(SurfaceType::Rock)
        );

        // Raising any 1 corner switches it back to Dirt
        grid.set_vertex_soil(VertexCoord { x: 11, z: 10 }, 11)
            .unwrap();
        assert_eq!(
            grid.tile_surface(TileCoord { x: 10, z: 10 }),
            Some(SurfaceType::Dirt)
        );
    }

    #[test]
    fn affected_chunks_handles_shared_borders_corners_and_interior() {
        let shared = affected_chunks_for_vertex(VertexCoord { x: 32, z: 32 });
        assert_eq!(
            shared,
            vec![
                ChunkCoord { cx: 0, cz: 0 },
                ChunkCoord { cx: 1, cz: 0 },
                ChunkCoord { cx: 0, cz: 1 },
                ChunkCoord { cx: 1, cz: 1 },
            ]
        );
        assert_eq!(
            WorldGrid::affected_chunks_for_vertex(VertexCoord { x: 32, z: 32 }),
            shared
        );

        let x_edge = affected_chunks_for_vertex(VertexCoord { x: 32, z: 10 });
        assert_eq!(
            x_edge,
            vec![ChunkCoord { cx: 0, cz: 0 }, ChunkCoord { cx: 1, cz: 0 }]
        );

        let z_edge = affected_chunks_for_vertex(VertexCoord { x: 10, z: 64 });
        assert_eq!(
            z_edge,
            vec![ChunkCoord { cx: 0, cz: 1 }, ChunkCoord { cx: 0, cz: 2 }]
        );

        let top_left = affected_chunks_for_vertex(VertexCoord { x: 0, z: 0 });
        assert_eq!(top_left, vec![ChunkCoord { cx: 0, cz: 0 }]);

        let bottom_right = affected_chunks_for_vertex(VertexCoord { x: 256, z: 256 });
        assert_eq!(
            bottom_right,
            vec![ChunkCoord {
                cx: (WORLD_CHUNKS - 1) as u8,
                cz: (WORLD_CHUNKS - 1) as u8,
            }]
        );

        let world_edge_border = affected_chunks_for_vertex(VertexCoord { x: 256, z: 32 });
        assert_eq!(
            world_edge_border,
            vec![ChunkCoord { cx: 7, cz: 0 }, ChunkCoord { cx: 7, cz: 1 }]
        );

        assert!(affected_chunks_for_vertex(VertexCoord { x: 257, z: 0 }).is_empty());
    }

    #[test]
    fn world_boundaries_are_safe_in_max_cardinal_slope_and_recompute() {
        let mut grid = WorldGrid::new_flat(20, 10);
        grid.set_vertex_soil(VertexCoord { x: 1, z: 0 }, 24)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 0, z: 1 }, 17)
            .unwrap();
        assert_eq!(
            grid.max_cardinal_slope_at(VertexCoord { x: 0, z: 0 }, 20),
            4
        );

        grid.set_vertex_soil(VertexCoord { x: 255, z: 256 }, 12)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 256, z: 255 }, 20)
            .unwrap();
        assert_eq!(
            grid.max_cardinal_slope_at(VertexCoord { x: 256, z: 256 }, 25),
            13
        );

        // Out-of-bounds vertex does not panic
        assert_eq!(
            grid.max_cardinal_slope_at(VertexCoord { x: 257, z: 257 }, 20),
            0
        );

        // Digging world corners (0,0) and (256,256) and chunk border (32,32) updates exact tiles
        grid.set_vertex_soil(VertexCoord { x: 0, z: 0 }, 19)
            .unwrap();
        assert_eq!(
            grid.tile_surface(TileCoord { x: 0, z: 0 }),
            Some(SurfaceType::Dirt)
        );
        grid.set_vertex_soil(VertexCoord { x: 256, z: 256 }, 19)
            .unwrap();
        assert_eq!(
            grid.tile_surface(TileCoord { x: 255, z: 255 }),
            Some(SurfaceType::Dirt)
        );
        grid.set_vertex_soil(VertexCoord { x: 32, z: 32 }, 19)
            .unwrap();
        for (tx, tz) in [(31, 31), (32, 31), (31, 32), (32, 32)] {
            assert_eq!(
                grid.tile_surface(TileCoord { x: tx, z: tz }),
                Some(SurfaceType::Dirt)
            );
        }
    }

    #[test]
    fn ground_height_m_bounds_and_bilinear_midpoint() {
        let mut grid = WorldGrid::new_flat(10, 0);
        assert_eq!(grid.ground_height_m(256.5, 10.0), None);
        assert_eq!(grid.ground_height_m(-0.1, 10.0), None);
        assert_eq!(grid.ground_height_m(10.0, 256.5), None);
        assert_eq!(grid.ground_height_m(10.0, -0.1), None);
        assert_eq!(grid.ground_height_m(f32::NAN, 10.0), None);

        // Corners of tile (5, 7)
        let h00 = 10;
        let h10 = 14;
        let h01 = 18;
        let h11 = 22;
        grid.set_vertex_soil(VertexCoord { x: 5, z: 7 }, h00)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 6, z: 7 }, h10)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 5, z: 8 }, h01)
            .unwrap();
        grid.set_vertex_soil(VertexCoord { x: 6, z: 8 }, h11)
            .unwrap();

        let expected = (h00 + h10 + h01 + h11) as f32 * 0.25 * HEIGHT_STEP_M;
        let actual = grid
            .ground_height_m(5.5, 7.5)
            .expect("tile center should be in bounds");
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );

        // Upper-right world boundary (256.0, 256.0) is inclusive and valid
        let corner_h = grid
            .ground_height_m(256.0, 256.0)
            .expect("world max corner should be valid");
        assert!((corner_h - 10.0 * HEIGHT_STEP_M).abs() < 1e-6);
    }
}
