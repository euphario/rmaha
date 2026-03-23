//! SQLite cache layer with TTL-based staleness.

use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde_json::Value;

use crate::aha::AhaClient;
use crate::error::AhaError;

pub struct CacheStats {
    pub total_entries: u64,
    pub fresh_entries: u64,
    pub stale_entries: u64,
    pub categories: Vec<(String, u64)>,
    pub db_size_bytes: u64,
}

pub struct Cache {
    conn: Connection,
    pub ttl: u64,
}

impl Cache {
    pub fn open(path: &Path, ttl: u64) -> Result<Self, AhaError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AhaError::Cache(format!("create cache dir: {e}")))?;
        }

        let conn = Connection::open(path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS cache (
                cache_key   TEXT PRIMARY KEY,
                category    TEXT NOT NULL,
                response    TEXT NOT NULL,
                fetched_at  INTEGER NOT NULL,
                ttl_secs    INTEGER NOT NULL
            );",
        )?;

        Ok(Self { conn, ttl })
    }

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    pub fn get(&self, key: &str) -> Result<Option<Value>, AhaError> {
        let mut stmt = self
            .conn
            .prepare("SELECT response, fetched_at, ttl_secs FROM cache WHERE cache_key = ?1")?;

        let result = stmt.query_row([key], |row| {
            let response: String = row.get(0)?;
            let fetched_at: u64 = row.get(1)?;
            let ttl_secs: u64 = row.get(2)?;
            Ok((response, fetched_at, ttl_secs))
        });

        match result {
            Ok((response, fetched_at, ttl_secs)) => {
                if Self::now() - fetched_at < ttl_secs {
                    let value: Value = serde_json::from_str(&response)?;
                    Ok(Some(value))
                } else {
                    Ok(None)
                }
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn put(&self, key: &str, category: &str, response: &Value, ttl: u64) -> Result<(), AhaError> {
        let json = serde_json::to_string(response)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO cache (cache_key, category, response, fetched_at, ttl_secs)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            (key, category, &json, Self::now(), ttl),
        )?;
        Ok(())
    }

    pub fn invalidate_all(&self) -> Result<u64, AhaError> {
        let rows = self.conn.execute("DELETE FROM cache", [])?;
        Ok(rows as u64)
    }

    pub fn invalidate_matching(&self, pattern: &str) -> Result<u64, AhaError> {
        let rows = self.conn.execute(
            "DELETE FROM cache WHERE cache_key LIKE ?1",
            [format!("%{pattern}%")],
        )?;
        Ok(rows as u64)
    }

    pub fn stats(&self, db_path: &Path) -> Result<CacheStats, AhaError> {
        let now = Self::now();

        let total_entries: u64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM cache", [], |r| r.get(0))?;

        let fresh_entries: u64 = self.conn.query_row(
            "SELECT COUNT(*) FROM cache WHERE (?1 - fetched_at) < ttl_secs",
            [now],
            |r| r.get(0),
        )?;

        let stale_entries = total_entries - fresh_entries;

        let mut stmt = self
            .conn
            .prepare("SELECT category, COUNT(*) FROM cache GROUP BY category ORDER BY category")?;
        let categories: Vec<(String, u64)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .filter_map(|r| r.ok())
            .collect();

        let db_size_bytes = std::fs::metadata(db_path).map(|m| m.len()).unwrap_or(0);

        Ok(CacheStats {
            total_entries,
            fresh_entries,
            stale_entries,
            categories,
            db_size_bytes,
        })
    }
}

// ---------------------------------------------------------------------------
// CachedAha
// ---------------------------------------------------------------------------

pub struct CachedAha {
    client: AhaClient,
    cache: Mutex<Cache>,
    db_path: std::path::PathBuf,
}

impl CachedAha {
    pub fn new(client: AhaClient, cache: Cache, db_path: std::path::PathBuf) -> Self {
        Self {
            client,
            cache: Mutex::new(cache),
            db_path,
        }
    }

    fn lock_cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap()
    }

    pub async fn list_products(&self) -> Result<Value, AhaError> {
        let key = "products";
        {
            let cache = self.lock_cache();
            if let Some(cached) = cache.get(key)? {
                return Ok(cached);
            }
        }
        let result = self.client.list_products().await?;
        {
            let cache = self.lock_cache();
            cache.put(key, "product", &result, cache.ttl)?;
        }
        Ok(result)
    }

    pub async fn list_ideas(&self, product: &str, page: u32, per_page: u32) -> Result<Value, AhaError> {
        let key = format!("ideas:{}:{}:{}", product, page, per_page);
        {
            let cache = self.lock_cache();
            if let Some(cached) = cache.get(&key)? {
                return Ok(cached);
            }
        }
        let result = self.client.list_ideas(product, page, per_page).await?;
        {
            let cache = self.lock_cache();
            cache.put(&key, "idea", &result, cache.ttl)?;
        }
        Ok(result)
    }

    pub async fn get_idea(&self, reference: &str) -> Result<Value, AhaError> {
        let key = format!("idea:{}", reference);
        {
            let cache = self.lock_cache();
            if let Some(cached) = cache.get(&key)? {
                return Ok(cached);
            }
        }
        let result = self.client.get_idea(reference).await?;
        {
            let cache = self.lock_cache();
            cache.put(&key, "idea", &result, cache.ttl)?;
        }
        Ok(result)
    }

    pub async fn list_features(&self, product: &str, page: u32, per_page: u32) -> Result<Value, AhaError> {
        let key = format!("features:{}:{}:{}", product, page, per_page);
        {
            let cache = self.lock_cache();
            if let Some(cached) = cache.get(&key)? {
                return Ok(cached);
            }
        }
        let result = self.client.list_features(product, page, per_page).await?;
        {
            let cache = self.lock_cache();
            cache.put(&key, "feature", &result, cache.ttl)?;
        }
        Ok(result)
    }

    pub async fn get_feature(&self, reference: &str) -> Result<Value, AhaError> {
        let key = format!("feature:{}", reference);
        {
            let cache = self.lock_cache();
            if let Some(cached) = cache.get(&key)? {
                return Ok(cached);
            }
        }
        let result = self.client.get_feature(reference).await?;
        {
            let cache = self.lock_cache();
            cache.put(&key, "feature", &result, cache.ttl)?;
        }
        Ok(result)
    }

    pub async fn list_releases(&self, product: &str) -> Result<Value, AhaError> {
        let key = format!("releases:{}", product);
        {
            let cache = self.lock_cache();
            if let Some(cached) = cache.get(&key)? {
                return Ok(cached);
            }
        }
        let result = self.client.list_releases(product).await?;
        {
            let cache = self.lock_cache();
            cache.put(&key, "release", &result, cache.ttl)?;
        }
        Ok(result)
    }

    pub async fn get_release(&self, reference: &str) -> Result<Value, AhaError> {
        let key = format!("release:{}", reference);
        {
            let cache = self.lock_cache();
            if let Some(cached) = cache.get(&key)? {
                return Ok(cached);
            }
        }
        let result = self.client.get_release(reference).await?;
        {
            let cache = self.lock_cache();
            cache.put(&key, "release", &result, cache.ttl)?;
        }
        Ok(result)
    }

    pub async fn search_ideas(&self, product: &str, query: &str, page: u32, per_page: u32) -> Result<Value, AhaError> {
        let key = format!("search_ideas:{}:{}:{}:{}", product, query, page, per_page);
        {
            let cache = self.lock_cache();
            if let Some(cached) = cache.get(&key)? {
                return Ok(cached);
            }
        }
        let result = self.client.search_ideas(product, query, page, per_page).await?;
        {
            let cache = self.lock_cache();
            cache.put(&key, "idea", &result, cache.ttl)?;
        }
        Ok(result)
    }

    pub fn cache_stats(&self) -> Result<CacheStats, AhaError> {
        self.lock_cache().stats(&self.db_path)
    }

    pub fn cache_invalidate(&self, key: Option<&str>) -> Result<String, AhaError> {
        let cache = self.lock_cache();
        match key {
            Some(k) => {
                let count = cache.invalidate_matching(k)?;
                Ok(format!("Invalidated {count} cache entries matching '{k}'."))
            }
            None => {
                let count = cache.invalidate_all()?;
                Ok(format!("Cleared entire cache ({count} entries)."))
            }
        }
    }
}
