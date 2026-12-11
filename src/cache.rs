//! SQLite cache shared by the TUI, `kz sync` and `kz mcp` (WAL, so processes can
//! read and write concurrently).
//!
//! ponytail: no pruning. Add age-based deletion if the file grows past ~100 MB.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::api::work_items::WorkItem;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS responses (
    key TEXT PRIMARY KEY,
    body TEXT NOT NULL,
    hash INTEGER NOT NULL,
    fetched_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS work_items (
    org TEXT NOT NULL,
    id INTEGER NOT NULL,
    rev INTEGER NOT NULL,
    project TEXT NOT NULL,
    title TEXT NOT NULL,
    state TEXT NOT NULL,
    kind TEXT NOT NULL,
    assigned_to TEXT NOT NULL,
    json TEXT NOT NULL,
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (org, id)
);
";

pub struct Cache {
    connection: Mutex<Connection>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cached {
    pub body: String,
    /// FNV-1a of `body`. The version of data that has no ADO revision (PRs, threads, lists).
    pub hash: u64,
    /// Unix seconds.
    pub fetched_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CachedWorkItem {
    pub item: WorkItem,
    pub project: String,
    pub fetched_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub path: PathBuf,
    pub responses: usize,
    pub work_items: usize,
    pub oldest: Option<i64>,
    pub newest: Option<i64>,
}

impl Cache {
    /// `$XDG_CACHE_HOME/kanbanzai/cache.sqlite`, falling back to `~/.cache`.
    pub fn default_path() -> Result<PathBuf> {
        let base = match std::env::var_os("XDG_CACHE_HOME").filter(|value| !value.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => {
                PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".cache")
            }
        };
        Ok(base.join("kanbanzai").join("cache.sqlite"))
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let connection =
            Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(connection)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(connection: Connection) -> Result<Self> {
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.execute_batch(SCHEMA)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn connection(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves SQLite consistent, so keep going.
        self.connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn get(&self, key: &str) -> Result<Option<Cached>> {
        let cached = self
            .connection()
            .query_row(
                "SELECT body, hash, fetched_at FROM responses WHERE key = ?1",
                [key],
                |row| {
                    Ok(Cached {
                        body: row.get(0)?,
                        hash: row.get::<_, i64>(1)? as u64,
                        fetched_at: row.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(cached)
    }

    pub fn put(&self, key: &str, body: &str) -> Result<()> {
        self.connection().execute(
            "INSERT OR REPLACE INTO responses (key, body, hash, fetched_at) VALUES (?1, ?2, ?3, ?4)",
            params![key, body, fnv1a(body.as_bytes()) as i64, now()],
        )?;
        Ok(())
    }

    pub fn upsert_work_items(&self, org: &str, project: &str, items: &[WorkItem]) -> Result<()> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        {
            let mut statement = transaction.prepare(
                "INSERT INTO work_items
                     (org, id, rev, project, title, state, kind, assigned_to, json, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT (org, id) DO UPDATE SET
                     rev = excluded.rev, project = excluded.project, title = excluded.title,
                     state = excluded.state, kind = excluded.kind,
                     assigned_to = excluded.assigned_to, json = excluded.json,
                     fetched_at = excluded.fetched_at
                 WHERE excluded.rev >= work_items.rev",
            )?;
            let now = now();
            for item in items {
                let json = serde_json::to_string(&item.fields)?;
                statement.execute(params![
                    org,
                    item.id,
                    item.rev,
                    project,
                    item.title(),
                    item.state(),
                    item.kind(),
                    item.assigned_to(),
                    json,
                    now
                ])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn work_item(&self, org: &str, id: u32) -> Result<Option<CachedWorkItem>> {
        let connection = self.connection();
        let row = connection
            .query_row(
                "SELECT id, rev, json, project, fetched_at FROM work_items WHERE org = ?1 AND id = ?2",
                params![org, id],
                row_to_work_item,
            )
            .optional()?;
        row.transpose()
    }

    /// Case-insensitive match on title or `#id`, newest fetched first. Empty filters match all.
    pub fn search_work_items(
        &self,
        org: &str,
        project: &str,
        text: &str,
        limit: usize,
    ) -> Result<Vec<CachedWorkItem>> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT id, rev, json, project, fetched_at FROM work_items
             WHERE org = ?1 AND project = ?2
               AND (title LIKE '%' || ?3 || '%' OR CAST(id AS TEXT) = ?3)
             ORDER BY fetched_at DESC, id DESC LIMIT ?4",
        )?;
        let rows =
            statement.query_map(params![org, project, text, limit as i64], row_to_work_item)?;
        rows.map(|row| row?).collect()
    }

    pub fn status(&self, path: PathBuf) -> Result<Status> {
        let connection = self.connection();
        let (responses, oldest, newest) = connection.query_row(
            "SELECT COUNT(*), MIN(fetched_at), MAX(fetched_at) FROM responses",
            [],
            |row| Ok((row.get::<_, i64>(0)? as usize, row.get(1)?, row.get(2)?)),
        )?;
        let work_items = connection.query_row("SELECT COUNT(*) FROM work_items", [], |row| {
            row.get::<_, i64>(0)
        })?;
        Ok(Status {
            path,
            responses,
            work_items: work_items as usize,
            oldest,
            newest,
        })
    }
}

fn row_to_work_item(row: &rusqlite::Row) -> rusqlite::Result<Result<CachedWorkItem>> {
    let id: u32 = row.get(0)?;
    let rev: u32 = row.get(1)?;
    let json: String = row.get(2)?;
    let project: String = row.get(3)?;
    let fetched_at: i64 = row.get(4)?;
    Ok(serde_json::from_str(&json)
        .map(|fields| CachedWorkItem {
            item: WorkItem { id, rev, fields },
            project,
            fetched_at,
        })
        .map_err(Into::into))
}

/// Unix seconds.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}

/// 64-bit FNV-1a. Stable across Rust versions, unlike `DefaultHasher`, so stored
/// hashes stay comparable.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: u32, rev: u32, title: &str) -> WorkItem {
        serde_json::from_value(json!({
            "id": id, "rev": rev,
            "fields": {"System.Title": title, "System.State": "New", "System.WorkItemType": "Task"}
        }))
        .unwrap()
    }

    #[test]
    fn fnv1a_matches_reference_vectors() {
        assert_eq!(fnv1a(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a(b"a"), 0xaf63dc4c8601ec8c);
        assert_eq!(fnv1a(b"foobar"), 0x85944171f73967e8);
    }

    #[test]
    fn response_roundtrip_and_replace() {
        let cache = Cache::in_memory().unwrap();
        assert_eq!(cache.get("k").unwrap(), None);
        cache.put("k", "one").unwrap();
        cache.put("k", "two").unwrap();
        let cached = cache.get("k").unwrap().unwrap();
        assert_eq!(cached.body, "two");
        assert_eq!(cached.hash, fnv1a(b"two"));
        assert!(cached.fetched_at > 0);
    }

    #[test]
    fn work_item_upsert_keeps_newest_rev() {
        let cache = Cache::in_memory().unwrap();
        cache
            .upsert_work_items("org", "P", &[item(1, 5, "new title")])
            .unwrap();
        cache
            .upsert_work_items("org", "P", &[item(1, 3, "old title")])
            .unwrap();
        let cached = cache.work_item("org", 1).unwrap().unwrap();
        assert_eq!(cached.item.rev, 5);
        assert_eq!(cached.item.title(), "new title");
        assert_eq!(cache.work_item("other-org", 1).unwrap(), None);
    }

    #[test]
    fn search_matches_title_or_id_within_project() {
        let cache = Cache::in_memory().unwrap();
        cache
            .upsert_work_items("org", "P", &[item(1, 1, "Fix Login"), item(2, 1, "Docs")])
            .unwrap();
        cache
            .upsert_work_items("org", "Q", &[item(3, 1, "login elsewhere")])
            .unwrap();
        let ids = |text: &str| -> Vec<u32> {
            cache
                .search_work_items("org", "P", text, 10)
                .unwrap()
                .iter()
                .map(|cached| cached.item.id)
                .collect()
        };
        assert_eq!(ids("login"), vec![1]);
        assert_eq!(ids("2"), vec![2]);
        assert_eq!(ids("").len(), 2);
    }

    #[test]
    fn status_counts_entries() {
        let cache = Cache::in_memory().unwrap();
        cache.put("a", "1").unwrap();
        cache
            .upsert_work_items("org", "P", &[item(1, 1, "x")])
            .unwrap();
        let status = cache.status(PathBuf::from(":memory:")).unwrap();
        assert_eq!((status.responses, status.work_items), (1, 1));
        assert!(status.oldest.is_some());
    }

    #[test]
    fn file_cache_is_shared_between_handles() {
        let path =
            std::env::temp_dir().join(format!("kanbanzai-test-{}.sqlite", std::process::id()));
        let first = Cache::open(&path).unwrap();
        let second = Cache::open(&path).unwrap();
        first.put("k", "v").unwrap();
        assert_eq!(second.get("k").unwrap().unwrap().body, "v");
        drop((first, second));
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
}
