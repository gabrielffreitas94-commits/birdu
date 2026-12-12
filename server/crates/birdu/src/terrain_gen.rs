//! Deterministic terrain generation and spawn placement.

use crate::coords::{SurfaceType, TileCoord, VertexCoord};
use crate::grid::WorldGrid;
use crate::{MAX_WALKABLE_SLOPE, WORLD_TILES, WORLD_VERTICES};

const WORLD_CENTER: f32 = WORLD_TILES as f32 * 0.5;
const VALLEY_MIN_TILE: u16 = 112;
const VALLEY_MAX_TILE: u16 = 143;

fn hash_2d(seed: u64, x: i32, z: i32) -> f32 {
    let mut h = seed
        ^ (x as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (z as i64 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 31;
    ((h >> 40) as f32) / ((1u64 << 24) as f32)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn value_noise(seed: u64, x: f32, z: f32) -> f32 {
    let ix = x.floor() as i32;
    let iz = z.floor() as i32;
    let fx = x - ix as f32;
    let fz = z - iz as f32;

    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uz = fz * fz * (3.0 - 2.0 * fz);

    let v00 = hash_2d(seed, ix, iz);
    let v10 = hash_2d(seed, ix + 1, iz);
    let v01 = hash_2d(seed, ix, iz + 1);
    let v11 = hash_2d(seed, ix + 1, iz + 1);

    let top = v00 + (v10 - v00) * ux;
    let bottom = v01 + (v11 - v01) * ux;
    top + (bottom - top) * uz
}

fn fbm(seed: u64, x: f32, z: f32, octaves: u32) -> f32 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut norm = 0.0;

    for i in 0..octaves {
        sum += value_noise(seed.wrapping_add(i as u64 * 101), x * freq, z * freq) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    sum / norm
}

/// Generates a deterministic `256 × 256` tile world from `seed`.
///
/// Produces a gentle central valley around `(128, 128)` with thicker topsoil
/// and outer ridges where bedrock sits `0.5m–1.5m` beneath the surface.
pub fn generate_world(seed: u64) -> WorldGrid {
    let vertex_count = WORLD_VERTICES * WORLD_VERTICES;
    let mut soil = Vec::with_capacity(vertex_count);
    let mut rock = Vec::with_capacity(vertex_count);

    for vz in 0..WORLD_VERTICES {
        for vx in 0..WORLD_VERTICES {
            let x = vx as f32;
            let z = vz as f32;
            let dx = x - WORLD_CENTER;
            let dz = z - WORLD_CENTER;
            let dist = (dx * dx + dz * dz).sqrt();
            let valley_blend = smoothstep(24.0, 72.0, dist);

            let valley_roll = fbm(seed, x * 0.04, z * 0.04, 3) * 14.0;
            let ridge_elevation =
                valley_blend * (25.0 + fbm(seed.wrapping_add(1), x * 0.025, z * 0.025, 4) * 110.0);
            let soil_steps = (50.0 + valley_roll + ridge_elevation).round() as i16;

            let depth_noise = fbm(seed.wrapping_add(2), x * 0.05, z * 0.05, 3);
            let valley_depth = 16.0 + depth_noise * 10.0;
            let ridge_depth = 5.0 + depth_noise * 10.0;
            let depth = valley_depth * (1.0 - valley_blend) + ridge_depth * valley_blend;
            let rock_steps = soil_steps - (depth.round() as i16).max(0);

            soil.push(soil_steps);
            rock.push(rock_steps);
        }
    }

    let tile_count = WORLD_TILES * WORLD_TILES;
    let mut surfaces = Vec::with_capacity(tile_count);
    for tz in 0..WORLD_TILES {
        for tx in 0..WORLD_TILES {
            let i00 = tz * WORLD_VERTICES + tx;
            let i10 = i00 + 1;
            let i01 = (tz + 1) * WORLD_VERTICES + tx;
            let i11 = i01 + 1;

            let all_rock = soil[i00] == rock[i00]
                && soil[i10] == rock[i10]
                && soil[i01] == rock[i01]
                && soil[i11] == rock[i11];
            surfaces.push(if all_rock {
                SurfaceType::Rock
            } else {
                SurfaceType::Grass
            });
        }
    }

    WorldGrid::from_layers(soil, rock, surfaces)
}

fn is_walkable_non_rock_tile(grid: &WorldGrid, tile: TileCoord) -> bool {
    let Some(surface) = grid.tile_surface(tile) else {
        return false;
    };
    if surface == SurfaceType::Rock {
        return false;
    }
    for dz in 0..=1 {
        for dx in 0..=1 {
            let v = VertexCoord {
                x: tile.x + dx,
                z: tile.z + dz,
            };
            let Some(h) = grid.vertex_soil(v) else {
                return false;
            };
            if grid.max_cardinal_slope_at(v, h) > MAX_WALKABLE_SLOPE {
                return false;
            }
        }
    }
    true
}

/// Chooses a safe `(x, y, z)` spawn point inside the central valley (`112..=144`).
pub fn spawn_position(grid: &WorldGrid) -> (f32, f32, f32) {
    let center_tile = WORLD_TILES as i32 / 2;
    let mut candidates: Vec<(i32, TileCoord)> = Vec::new();
    for tz in VALLEY_MIN_TILE..=VALLEY_MAX_TILE {
        for tx in VALLEY_MIN_TILE..=VALLEY_MAX_TILE {
            let dx = tx as i32 - center_tile;
            let dz = tz as i32 - center_tile;
            candidates.push((dx * dx + dz * dz, TileCoord { x: tx, z: tz }));
        }
    }
    candidates.sort_by_key(|&(dist_sq, tile)| (dist_sq, tile.z, tile.x));

    for (_, tile) in candidates {
        if is_walkable_non_rock_tile(grid, tile) {
            let x = tile.x as f32 + 0.5;
            let z = tile.z as f32 + 0.5;
            let y = grid.ground_height_m(x, z).unwrap_or(0.0);
            return (x, y, z);
        }
    }

    let x = center_tile as f32 + 0.5;
    let z = center_tile as f32 + 0.5;
    let y = grid.ground_height_m(x, z).unwrap_or(0.0);
    (x, y, z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::{SurfaceType, TileCoord, VertexCoord};
    use crate::{MAX_WALKABLE_SLOPE, WORLD_TILES, WORLD_VERTICES};

    #[test]
    fn generate_world_is_deterministic_and_preserves_rock_invariant() {
        let world_a = generate_world(42);
        let world_b = generate_world(42);
        let world_other = generate_world(99);

        let mut any_diff = false;
        for z in 0..WORLD_VERTICES as u16 {
            for x in 0..WORLD_VERTICES as u16 {
                let v = VertexCoord { x, z };
                let soil_a = world_a.vertex_soil(v).unwrap();
                let rock_a = world_a.vertex_rock(v).unwrap();
                assert_eq!(soil_a, world_b.vertex_soil(v).unwrap());
                assert_eq!(rock_a, world_b.vertex_rock(v).unwrap());
                assert!(
                    soil_a >= rock_a,
                    "soil ({soil_a}) < rock ({rock_a}) at ({x}, {z})"
                );
                if soil_a != world_other.vertex_soil(v).unwrap() {
                    any_diff = true;
                }
            }
        }
        assert!(any_diff, "different seeds should produce different terrain");

        for z in 0..WORLD_TILES as u16 {
            for x in 0..WORLD_TILES as u16 {
                let t = TileCoord { x, z };
                assert_eq!(world_a.tile_surface(t), world_b.tile_surface(t));
            }
        }
    }

    #[test]
    fn spawn_position_is_in_central_valley_on_non_rock_walkable_terrain() {
        let world = generate_world(42);
        let (sx, sy, sz) = spawn_position(&world);

        assert!(
            (112.0..=144.0).contains(&sx) && (112.0..=144.0).contains(&sz),
            "spawn ({sx}, {sz}) outside central valley 112.0..=144.0"
        );

        let expected_y = world
            .ground_height_m(sx, sz)
            .expect("spawn must be within world bounds");
        assert!(
            (sy - expected_y).abs() < 1e-5,
            "spawn y ({sy}) must match ground_height_m ({expected_y})"
        );

        let tile = TileCoord {
            x: sx.floor() as u16,
            z: sz.floor() as u16,
        };
        let surface = world.tile_surface(tile).expect("spawn tile must exist");
        assert_ne!(surface, SurfaceType::Rock, "spawn tile must not be rock");

        for dz in 0..=1 {
            for dx in 0..=1 {
                let v = VertexCoord {
                    x: tile.x + dx,
                    z: tile.z + dz,
                };
                let h = world.vertex_soil(v).unwrap();
                assert!(
                    world.max_cardinal_slope_at(v, h) <= MAX_WALKABLE_SLOPE,
                    "spawn vertex ({}, {}) slope exceeds MAX_WALKABLE_SLOPE",
                    v.x,
                    v.z
                );
            }
        }
    }

    #[test]
    fn outer_ridges_have_thinner_soil_reachable_within_0_5m_to_1_5m() {
        let world = generate_world(42);
        let mut ridge_depths = Vec::new();
        for z in 0..WORLD_VERTICES as u16 {
            for x in 0..WORLD_VERTICES as u16 {
                let dx = x as f32 - 128.0;
                let dz = z as f32 - 128.0;
                if (dx * dx + dz * dz).sqrt() >= 80.0 {
                    let v = VertexCoord { x, z };
                    let depth = world.vertex_soil(v).unwrap() - world.vertex_rock(v).unwrap();
                    ridge_depths.push(depth);
                }
            }
        }
        let min_depth = *ridge_depths.iter().min().unwrap();
        let max_depth = *ridge_depths.iter().max().unwrap();
        assert!(
            min_depth >= 5 && max_depth <= 15,
            "expected outer ridge soil depth in 5..=15 steps (0.5m..=1.5m), got {min_depth}..={max_depth}"
        );
    }

    #[test]
    fn spawn_position_avoids_rock_tile_at_world_center() {
        let mut grid = WorldGrid::new_flat(20, 10);
        for dz in 0..=1 {
            for dx in 0..=1 {
                grid.set_vertex_soil(
                    VertexCoord {
                        x: 128 + dx,
                        z: 128 + dz,
                    },
                    10,
                )
                .unwrap();
            }
        }
        assert_eq!(
            grid.tile_surface(TileCoord { x: 128, z: 128 }),
            Some(SurfaceType::Rock)
        );
        let (sx, _, sz) = spawn_position(&grid);
        assert!((112.0..=144.0).contains(&sx) && (112.0..=144.0).contains(&sz));
        let chosen_tile = TileCoord {
            x: sx.floor() as u16,
            z: sz.floor() as u16,
        };
        assert_ne!(grid.tile_surface(chosen_tile), Some(SurfaceType::Rock));
    }
}
