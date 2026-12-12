//! SQLite WAL persistence store for world metadata, modified terrain chunks, and players.

use std::path::Path;

use birdu::{ChunkCoord, CodecError, DirtInventory, Shovel, SkillSet, WORLD_CHUNKS};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned by [`WorldStore`] persistence operations.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Filesystem I/O failure while creating database directories.
    #[error("database I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// SQLite engine error.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// JSON serialization or deserialization error.
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    /// Chunk coordinate or binary codec error.
    #[error("chunk codec error: {0}")]
    Codec(#[from] CodecError),
    /// Database row contained invalid or out-of-range values.
    #[error("corrupt stored data: {0}")]
    CorruptData(String),
}

/// Persisted world generation metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldMeta {
    /// Deterministic terrain generation seed.
    pub seed: u64,
    /// Number of chunks along one side of the square world (`8`).
    pub world_chunks: u8,
}

/// Persistent player record stored across disconnects and server restarts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedPlayer {
    /// Canonical lowercase nickname key (primary key).
    pub nickname_key: String,
    /// Case-preserving display nickname.
    pub display_name: String,
    /// Last authoritative world X coordinate in meters.
    pub x: f32,
    /// Last authoritative ground-anchored Y elevation in meters.
    pub y: f32,
    /// Last authoritative world Z coordinate in meters.
    pub z: f32,
    /// Last facing yaw in radians.
    pub yaw: f32,
    /// Current stamina pool.
    pub stamina: f32,
    /// Character characteristics and skills.
    pub skills: SkillSet,
    /// Carried soil inventory.
    pub dirt: DirtInventory,
    /// Equipped shovel tool.
    pub shovel: Shovel,
}

/// Persistence interface for the authoritative Birdu server.
pub trait WorldStore {
    /// Loads existing world metadata, or initializes the single `world_meta` row with `default_seed`.
    fn load_or_init_world(&mut self, default_seed: u64) -> Result<WorldMeta, StoreError>;

    /// Loads all modified chunk snapshots (`(ChunkCoord, gzip_bytes)`) saved in the database.
    fn load_saved_chunks(&self) -> Result<Vec<(ChunkCoord, Vec<u8>)>, StoreError>;

    /// Atomically persists a batch of modified chunk snapshots inside one transaction.
    fn save_chunks_batch(&mut self, chunks: &[(ChunkCoord, Vec<u8>)]) -> Result<(), StoreError>;

    /// Loads a player record by canonical lowercase `nickname_key`, returning `None` if unseen.
    fn load_player(&self, nickname_key: &str) -> Result<Option<PersistedPlayer>, StoreError>;

    /// Inserts or updates a player record.
    fn save_player(&mut self, player: &PersistedPlayer) -> Result<(), StoreError>;

    /// Flushes and checkpoints buffered WAL writes to the main database file.
    fn flush_all(&mut self) -> Result<(), StoreError>;
}

/// SQLite WAL-backed implementation of [`WorldStore`].
pub struct SqliteWorldStore {
    conn: Connection,
}

impl SqliteWorldStore {
    /// Opens (or creates) a SQLite database at `path`, creating missing parent directories,
    /// enabling `WAL` journal mode with `NORMAL` synchronous writes, and initializing schema tables.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA busy_timeout=5000;",
        )?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS world_meta (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 seed TEXT NOT NULL,
                 world_chunks INTEGER NOT NULL,
                 protocol_version INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS chunks (
                 cx INTEGER NOT NULL,
                 cz INTEGER NOT NULL,
                 gzip_bytes BLOB NOT NULL,
                 updated_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now')),
                 PRIMARY KEY (cx, cz)
             );
             CREATE TABLE IF NOT EXISTS players (
                 nickname_key TEXT PRIMARY KEY,
                 display_name TEXT NOT NULL,
                 x REAL NOT NULL,
                 y REAL NOT NULL,
                 z REAL NOT NULL,
                 yaw REAL NOT NULL,
                 stamina REAL NOT NULL,
                 skills_json TEXT NOT NULL,
                 dirt_count INTEGER NOT NULL,
                 dirt_avg_ql REAL NOT NULL,
                 shovel_ql REAL NOT NULL,
                 updated_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now'))
             );",
        )?;

        Ok(Self { conn })
    }

    #[cfg(test)]
    fn journal_mode(&self) -> Result<String, StoreError> {
        let mode: String = self
            .conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))?;
        Ok(mode)
    }

    #[cfg(test)]
    fn synchronous_mode(&self) -> Result<i64, StoreError> {
        let sync: i64 = self
            .conn
            .query_row("PRAGMA synchronous;", [], |row| row.get(0))?;
        Ok(sync)
    }

    #[cfg(test)]
    fn list_tables(&self) -> Result<Vec<String>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name;")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut names = Vec::new();
        for row in rows {
            names.push(row?);
        }
        Ok(names)
    }
}

fn parse_u8_coord(raw: i64, label: &str) -> Result<u8, StoreError> {
    let val = u8::try_from(raw)
        .map_err(|_| StoreError::CorruptData(format!("{label} out of u8 range: {raw}")))?;
    if usize::from(val) >= WORLD_CHUNKS {
        return Err(StoreError::CorruptData(format!(
            "{label} exceeds WORLD_CHUNKS ({WORLD_CHUNKS}): {val}"
        )));
    }
    Ok(val)
}

fn parse_f32_finite(raw: f64, label: &str) -> Result<f32, StoreError> {
    let val = raw as f32;
    if !val.is_finite() {
        return Err(StoreError::CorruptData(format!(
            "non-finite {label}: {raw}"
        )));
    }
    Ok(val)
}

impl WorldStore for SqliteWorldStore {
    fn load_or_init_world(&mut self, default_seed: u64) -> Result<WorldMeta, StoreError> {
        let existing: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT seed, world_chunks FROM world_meta WHERE id = 1;",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        if let Some((seed_str, world_chunks_raw)) = existing {
            let seed = seed_str
                .parse::<u64>()
                .map_err(|e| StoreError::CorruptData(format!("invalid world seed '{seed_str}': {e}")))?;
            let world_chunks = u8::try_from(world_chunks_raw).map_err(|_| {
                StoreError::CorruptData(format!("invalid world_chunks: {world_chunks_raw}"))
            })?;
            return Ok(WorldMeta { seed, world_chunks });
        }

        let world_chunks = WORLD_CHUNKS as u8;
        let protocol_ver = i64::from(birdu_protocol::protocol_version());
        self.conn.execute(
            "INSERT INTO world_meta (id, seed, world_chunks, protocol_version)
             VALUES (1, ?1, ?2, ?3);",
            params![default_seed.to_string(), i64::from(world_chunks), protocol_ver],
        )?;

        Ok(WorldMeta {
            seed: default_seed,
            world_chunks,
        })
    }

    fn load_saved_chunks(&self) -> Result<Vec<(ChunkCoord, Vec<u8>)>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT cx, cz, gzip_bytes FROM chunks ORDER BY cz ASC, cx ASC;")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })?;

        let mut chunks = Vec::new();
        for row in rows {
            let (cx_raw, cz_raw, bytes) = row?;
            let cx = parse_u8_coord(cx_raw, "chunk cx")?;
            let cz = parse_u8_coord(cz_raw, "chunk cz")?;
            chunks.push((ChunkCoord { cx, cz }, bytes));
        }
        Ok(chunks)
    }

    fn save_chunks_batch(&mut self, chunks: &[(ChunkCoord, Vec<u8>)]) -> Result<(), StoreError> {
        if chunks.is_empty() {
            return Ok(());
        }

        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO chunks (cx, cz, gzip_bytes, updated_at)
                 VALUES (?1, ?2, ?3, strftime('%s', 'now'))
                 ON CONFLICT(cx, cz) DO UPDATE SET
                     gzip_bytes = excluded.gzip_bytes,
                     updated_at = excluded.updated_at;",
            )?;

            for (coord, bytes) in chunks {
                if usize::from(coord.cx) >= WORLD_CHUNKS || usize::from(coord.cz) >= WORLD_CHUNKS {
                    return Err(StoreError::Codec(CodecError::InvalidChunkCoord(*coord)));
                }
                stmt.execute(params![
                    i64::from(coord.cx),
                    i64::from(coord.cz),
                    bytes.as_slice()
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn load_player(&self, nickname_key: &str) -> Result<Option<PersistedPlayer>, StoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT nickname_key, display_name, x, y, z, yaw, stamina,
                        skills_json, dirt_count, dirt_avg_ql, shovel_ql
                 FROM players
                 WHERE nickname_key = ?1;",
                params![nickname_key],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, f64>(2)?,
                        row.get::<_, f64>(3)?,
                        row.get::<_, f64>(4)?,
                        row.get::<_, f64>(5)?,
                        row.get::<_, f64>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, i64>(8)?,
                        row.get::<_, f64>(9)?,
                        row.get::<_, f64>(10)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            nickname_key,
            display_name,
            x_raw,
            y_raw,
            z_raw,
            yaw_raw,
            stamina_raw,
            skills_json,
            dirt_count_raw,
            dirt_avg_ql,
            shovel_ql,
        )) = row
        else {
            return Ok(None);
        };

        let skills: SkillSet = serde_json::from_str(&skills_json)?;
        let dirt_count = u32::try_from(dirt_count_raw).map_err(|_| {
            StoreError::CorruptData(format!("invalid dirt_count: {dirt_count_raw}"))
        })?;
        if !dirt_avg_ql.is_finite() || !shovel_ql.is_finite() {
            return Err(StoreError::CorruptData(
                "non-finite dirt_avg_ql or shovel_ql".to_string(),
            ));
        }

        Ok(Some(PersistedPlayer {
            nickname_key,
            display_name,
            x: parse_f32_finite(x_raw, "player x")?,
            y: parse_f32_finite(y_raw, "player y")?,
            z: parse_f32_finite(z_raw, "player z")?,
            yaw: parse_f32_finite(yaw_raw, "player yaw")?,
            stamina: parse_f32_finite(stamina_raw, "player stamina")?,
            skills,
            dirt: DirtInventory {
                count: dirt_count,
                avg_ql: dirt_avg_ql,
            },
            shovel: Shovel::new(shovel_ql),
        }))
    }

    fn save_player(&mut self, player: &PersistedPlayer) -> Result<(), StoreError> {
        let skills_json = serde_json::to_string(&player.skills)?;
        self.conn.execute(
            "INSERT INTO players (
                 nickname_key, display_name, x, y, z, yaw, stamina,
                 skills_json, dirt_count, dirt_avg_ql, shovel_ql, updated_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, strftime('%s', 'now'))
             ON CONFLICT(nickname_key) DO UPDATE SET
                 display_name = excluded.display_name,
                 x = excluded.x,
                 y = excluded.y,
                 z = excluded.z,
                 yaw = excluded.yaw,
                 stamina = excluded.stamina,
                 skills_json = excluded.skills_json,
                 dirt_count = excluded.dirt_count,
                 dirt_avg_ql = excluded.dirt_avg_ql,
                 shovel_ql = excluded.shovel_ql,
                 updated_at = excluded.updated_at;",
            params![
                player.nickname_key,
                player.display_name,
                f64::from(player.x),
                f64::from(player.y),
                f64::from(player.z),
                f64::from(player.yaw),
                f64::from(player.stamina),
                skills_json,
                i64::from(player.dirt.count),
                player.dirt.avg_ql,
                player.shovel.ql,
            ],
        )?;
        Ok(())
    }

    fn flush_all(&mut self) -> Result<(), StoreError> {
        self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use birdu::{
        decode_chunk_gzip, encode_chunk_gzip, generate_world, ChunkCoord, DirtInventory, Shovel,
        SkillId, SkillSet, VertexCoord, WORLD_CHUNKS,
    };

    use super::*;

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "birdu_store_test_{prefix}_{}_{id}",
                std::process::id()
            ));
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn sqlite_store_creates_wal_tables_and_missing_parent_dirs() {
        let temp = TempDirGuard::new("wal_tables");
        let db_path = temp.path.join("nested").join("dir").join("world.sqlite");
        assert!(!db_path.parent().unwrap().exists());

        let store = SqliteWorldStore::open(&db_path).expect("store should open");
        assert!(db_path.exists());

        let journal_mode = store.journal_mode().expect("journal_mode query should succeed");
        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

        let sync_mode = store
            .synchronous_mode()
            .expect("synchronous query should succeed");
        assert_eq!(sync_mode, 1);

        let tables = store.list_tables().expect("list_tables should succeed");
        assert!(tables.contains(&"world_meta".to_string()));
        assert!(tables.contains(&"chunks".to_string()));
        assert!(tables.contains(&"players".to_string()));
    }

    #[test]
    fn world_meta_initializes_once_and_persists_across_reopen() {
        let temp = TempDirGuard::new("world_meta");
        let db_path = temp.path.join("world.sqlite");
        let high_bit_seed = 0xDEAD_BEEF_CAFE_BABEu64;

        {
            let mut store = SqliteWorldStore::open(&db_path).expect("store should open");
            let meta = store
                .load_or_init_world(high_bit_seed)
                .expect("init world should succeed");
            assert_eq!(meta.seed, high_bit_seed);
            assert_eq!(meta.world_chunks, WORLD_CHUNKS as u8);
        }

        {
            let mut store = SqliteWorldStore::open(&db_path).expect("reopen should succeed");
            let meta = store
                .load_or_init_world(12345)
                .expect("load existing world should succeed");
            assert_eq!(meta.seed, high_bit_seed);
            assert_eq!(meta.world_chunks, WORLD_CHUNKS as u8);
        }
    }

    #[test]
    fn chunks_batch_and_player_persist_across_reopen_with_5dp_skills() {
        let temp = TempDirGuard::new("persist_reopen");
        let db_path = temp.path.join("world.sqlite");

        let mut grid = generate_world(42);
        let v1 = VertexCoord { x: 40, z: 70 };
        let v2 = VertexCoord { x: 100, z: 130 };
        let s1 = grid.vertex_soil(v1).unwrap();
        let s2 = grid.vertex_soil(v2).unwrap();
        grid.set_vertex_soil(v1, s1 + 1)
            .expect("set vertex soil in chunk (1,2)");
        grid.set_vertex_soil(v2, s2 + 1)
            .expect("set vertex soil in chunk (3,4)");

        let c1 = ChunkCoord { cx: 1, cz: 2 };
        let c2 = ChunkCoord { cx: 3, cz: 4 };
        let bytes1 = encode_chunk_gzip(&grid, c1).expect("encode c1");
        let bytes2 = encode_chunk_gzip(&grid, c2).expect("encode c2");

        let mut skills = SkillSet::default();
        skills.set_clamped(SkillId::Digging, 12.34567);
        skills.set_clamped(SkillId::BodyStrength, 5.00001);
        skills.set_clamped(SkillId::MindLogic, 7.65432);

        let mut dirt = DirtInventory::default();
        assert!(dirt.add_dirt(3, 14.5, skills.carry_capacity()));

        let player = PersistedPlayer {
            nickname_key: "alice_01".to_string(),
            display_name: "Alice_01".to_string(),
            x: 128.5,
            y: 5.4,
            z: 129.25,
            yaw: 1.25,
            stamina: 88.5,
            skills,
            dirt,
            shovel: Shovel::new(22.5),
        };

        {
            let mut store = SqliteWorldStore::open(&db_path).expect("open store");
            store.load_or_init_world(42).expect("init world");
            store
                .save_chunks_batch(&[(c1, bytes1.clone()), (c2, bytes2.clone())])
                .expect("save chunks batch");
            store.save_player(&player).expect("save player");
            store.flush_all().expect("flush_all");
        }

        {
            let store = SqliteWorldStore::open(&db_path).expect("reopen store");
            let saved_chunks = store.load_saved_chunks().expect("load saved chunks");
            assert_eq!(saved_chunks.len(), 2);
            assert_eq!(saved_chunks[0], (c1, bytes1.clone()));
            assert_eq!(saved_chunks[1], (c2, bytes2.clone()));

            let decoded = decode_chunk_gzip(&saved_chunks[0].1).expect("decode persisted chunk");
            assert_eq!(decoded.cx, 1);
            assert_eq!(decoded.cz, 2);

            let restored = store
                .load_player("alice_01")
                .expect("load player")
                .expect("player should exist");
            assert_eq!(restored, player);
            assert_eq!(
                SkillSet::format_skill(restored.skills.get(SkillId::Digging)),
                "12.34567"
            );
            assert_eq!(
                SkillSet::format_skill(restored.skills.get(SkillId::BodyStrength)),
                "5.00001"
            );

            assert_eq!(store.load_player("nobody").expect("load unknown"), None);
        }
    }

    #[test]
    fn save_chunks_batch_rolls_back_atomically_on_invalid_chunk() {
        let temp = TempDirGuard::new("atomic_batch");
        let db_path = temp.path.join("world.sqlite");

        let mut store = SqliteWorldStore::open(&db_path).expect("open store");
        let c0 = ChunkCoord { cx: 0, cz: 0 };
        let initial_bytes = vec![10, 20, 30, 40];
        store
            .save_chunks_batch(&[(c0, initial_bytes.clone())])
            .expect("initial save should succeed");

        let invalid_chunk = ChunkCoord { cx: 99, cz: 0 };
        let err = store.save_chunks_batch(&[
            (c0, vec![99, 99, 99]),
            (invalid_chunk, vec![1, 2, 3]),
        ]);
        assert!(err.is_err());

        let chunks = store
            .load_saved_chunks()
            .expect("load chunks after rollback");
        assert_eq!(chunks, vec![(c0, initial_bytes)]);
    }
}
