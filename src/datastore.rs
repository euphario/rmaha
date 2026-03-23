//! Normalized local datastore for Aha! ideas with history tracking.
//!
//! Two tables:
//! - `ideas` — always-current state, one row per idea
//! - `idea_history` — changelog, one row per idea per day it changed

use std::path::Path;

use rusqlite::Connection;

use crate::aha::AhaClient;
use crate::error::AhaError;

// ---------------------------------------------------------------------------
// Result types
// ---------------------------------------------------------------------------

pub struct SyncStats {
    pub fetched: u64,
    pub new: u64,
    pub updated: u64,
}

pub struct IdeaRow {
    pub reference: String,
    pub name: String,
    pub status: String,
    pub updated_at: String,
}

pub struct ChangeEntry {
    pub reference: String,
    pub name: String,
    pub status: String,
    pub snapshot_date: String,
}

pub struct HistoryEntry {
    pub snapshot_date: String,
    pub status: String,
    pub name: String,
}

pub struct SyncStatus {
    pub total_ideas: u64,
    pub history_entries: u64,
    pub last_sync: Option<String>,
    pub oldest_history: Option<String>,
}

// ---------------------------------------------------------------------------
// DataStore
// ---------------------------------------------------------------------------

pub struct DataStore {
    conn: Connection,
}

impl DataStore {
    pub fn open(path: &Path) -> Result<Self, AhaError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AhaError::Cache(format!("create datastore dir: {e}")))?;
        }

        let conn = Connection::open(path)?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS ideas (
                reference    TEXT PRIMARY KEY,
                data         TEXT NOT NULL,
                first_seen   TEXT NOT NULL,
                last_updated TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS idea_history (
                reference     TEXT NOT NULL,
                snapshot_date TEXT NOT NULL,
                data          TEXT NOT NULL,
                PRIMARY KEY (reference, snapshot_date)
            );

            CREATE INDEX IF NOT EXISTS idx_history_date
                ON idea_history(snapshot_date);",
        )?;

        Ok(Self { conn })
    }

    fn today() -> String {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        format_unix_date(now)
    }

    // -----------------------------------------------------------------------
    // Sync operations
    // -----------------------------------------------------------------------

    /// Full sync: page through all ideas, upsert into ideas + idea_history.
    pub async fn sync_full(
        &self,
        client: &AhaClient,
        product: &str,
    ) -> Result<SyncStats, AhaError> {
        let today = Self::today();
        let mut stats = SyncStats {
            fetched: 0,
            new: 0,
            updated: 0,
        };

        let mut page = 1u32;
        loop {
            tracing::info!(page, "syncing page");
            let data = client.list_ideas(product, page, 200).await?;

            let ideas = match data["ideas"].as_array() {
                Some(arr) if !arr.is_empty() => arr,
                _ => break,
            };

            for idea in ideas {
                let reference = match idea["reference_num"].as_str() {
                    Some(r) => r,
                    None => continue,
                };

                let json = serde_json::to_string(idea)?;
                stats.fetched += 1;

                let existed = self.upsert_idea(reference, &json, &today)?;
                if existed {
                    stats.updated += 1;
                } else {
                    stats.new += 1;
                }

                // Always insert history on full sync
                self.insert_history(reference, &json, &today)?;
            }

            let total_pages = data["pagination"]["total_pages"].as_u64().unwrap_or(1);
            if page as u64 >= total_pages {
                break;
            }
            page += 1;
        }

        Ok(stats)
    }

    /// Incremental sync: fetch ideas updated since last sync date.
    pub async fn sync_incremental(
        &self,
        client: &AhaClient,
        product: &str,
    ) -> Result<SyncStats, AhaError> {
        let today = Self::today();

        // Find last sync date from the most recent history entry
        let since = self.last_sync_date()?.unwrap_or_else(|| today.clone());

        tracing::info!(since = %since, "incremental sync since");

        let mut stats = SyncStats {
            fetched: 0,
            new: 0,
            updated: 0,
        };

        let mut page = 1u32;
        loop {
            let data = client
                .list_ideas_since(product, &since, page, 200)
                .await?;

            let ideas = match data["ideas"].as_array() {
                Some(arr) if !arr.is_empty() => arr,
                _ => break,
            };

            for idea in ideas {
                let reference = match idea["reference_num"].as_str() {
                    Some(r) => r,
                    None => continue,
                };

                let json = serde_json::to_string(idea)?;
                stats.fetched += 1;

                // Check if data actually changed
                let current = self.get_current_data(reference)?;
                let changed = current.as_deref() != Some(&json);

                let existed = self.upsert_idea(reference, &json, &today)?;
                if existed {
                    stats.updated += 1;
                } else {
                    stats.new += 1;
                }

                // Only record history if something actually changed
                if changed {
                    self.insert_history(reference, &json, &today)?;
                }
            }

            let total_pages = data["pagination"]["total_pages"].as_u64().unwrap_or(1);
            if page as u64 >= total_pages {
                break;
            }
            page += 1;
        }

        Ok(stats)
    }

    /// Prune history entries older than N days.
    pub fn prune(&self, days: u32) -> Result<u64, AhaError> {
        let rows = self.conn.execute(
            "DELETE FROM idea_history WHERE snapshot_date < date('now', ?1)",
            [format!("-{days} days")],
        )?;
        Ok(rows as u64)
    }

    // -----------------------------------------------------------------------
    // Query operations (for MCP tools)
    // -----------------------------------------------------------------------

    /// Count ideas grouped by workflow status.
    pub fn count_by_status(&self) -> Result<Vec<(String, u64)>, AhaError> {
        let mut stmt = self.conn.prepare(
            "SELECT json_extract(data, '$.workflow_status.name') as status, COUNT(*)
             FROM ideas
             GROUP BY status
             ORDER BY COUNT(*) DESC",
        )?;

        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0).unwrap_or_else(|_| "Unknown".into()),
                    row.get::<_, u64>(1)?,
                ))
            })?
            .filter_map(|r| r.ok())
            .collect();

        Ok(rows)
    }

    /// List ideas, optionally filtered by status and/or category.
    pub fn query_ideas(
        &self,
        status: Option<&str>,
        category: Option<&str>,
        limit: u32,
    ) -> Result<Vec<IdeaRow>, AhaError> {
        // Build query dynamically based on filters
        let mut sql = String::from(
            "SELECT DISTINCT i.reference,
                    json_extract(i.data, '$.name'),
                    json_extract(i.data, '$.workflow_status.name'),
                    json_extract(i.data, '$.updated_at')
             FROM ideas i",
        );

        if category.is_some() {
            sql.push_str(", json_each(json_extract(i.data, '$.categories')) cat");
        }

        let mut conditions = Vec::new();
        if status.is_some() {
            conditions.push("json_extract(i.data, '$.workflow_status.name') = ?");
        }
        if category.is_some() {
            conditions.push("json_extract(cat.value, '$.name') = ?");
        }

        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }

        sql.push_str(" ORDER BY CAST(json_extract(i.data, '$.votes') AS INTEGER) DESC LIMIT ?");

        let mut stmt = self.conn.prepare(&sql)?;

        // Bind parameters in order
        let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
        if let Some(s) = status {
            params.push(Box::new(s.to_string()));
        }
        if let Some(c) = category {
            params.push(Box::new(c.to_string()));
        }
        params.push(Box::new(limit));

        let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        let rows: Vec<IdeaRow> = stmt
            .query_map(param_refs.as_slice(), row_to_idea)?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    }

    /// Get changelog: ideas that changed since a given date.
    pub fn changelog(
        &self,
        since: &str,
        until: Option<&str>,
    ) -> Result<Vec<ChangeEntry>, AhaError> {
        if let Some(u) = until {
            let mut stmt = self.conn.prepare(
                "SELECT reference, snapshot_date,
                        json_extract(data, '$.name'),
                        json_extract(data, '$.workflow_status.name')
                 FROM idea_history
                 WHERE snapshot_date >= ?1 AND snapshot_date <= ?2
                 ORDER BY snapshot_date DESC, reference",
            )?;
            let rows: Vec<ChangeEntry> = stmt
                .query_map(rusqlite::params![since, u], row_to_change)?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT reference, snapshot_date,
                        json_extract(data, '$.name'),
                        json_extract(data, '$.workflow_status.name')
                 FROM idea_history
                 WHERE snapshot_date >= ?1
                 ORDER BY snapshot_date DESC, reference",
            )?;
            let rows: Vec<ChangeEntry> = stmt
                .query_map([since], row_to_change)?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        }
    }

    /// Get all history entries for a specific idea.
    pub fn idea_history(&self, reference: &str) -> Result<Vec<HistoryEntry>, AhaError> {
        let mut stmt = self.conn.prepare(
            "SELECT snapshot_date,
                    json_extract(data, '$.workflow_status.name'),
                    json_extract(data, '$.name')
             FROM idea_history
             WHERE reference = ?1
             ORDER BY snapshot_date DESC",
        )?;

        let rows = stmt
            .query_map([reference], |row| {
                Ok(HistoryEntry {
                    snapshot_date: row.get(0)?,
                    status: row.get::<_, String>(1).unwrap_or_else(|_| "Unknown".into()),
                    name: row.get::<_, String>(2).unwrap_or_else(|_| "(unknown)".into()),
                })
            })?
            .filter_map(|r| r.ok())
            .collect();

        Ok(rows)
    }

    /// Get sync status info.
    pub fn sync_status(&self) -> Result<SyncStatus, AhaError> {
        let total_ideas: u64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM ideas", [], |r| r.get(0))?;

        let history_entries: u64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM idea_history", [], |r| r.get(0))?;

        let last_sync: Option<String> = self
            .conn
            .query_row(
                "SELECT MAX(last_updated) FROM ideas",
                [],
                |r| r.get(0),
            )
            .ok();

        let oldest_history: Option<String> = self
            .conn
            .query_row(
                "SELECT MIN(snapshot_date) FROM idea_history",
                [],
                |r| r.get(0),
            )
            .ok();

        Ok(SyncStatus {
            total_ideas,
            history_entries,
            last_sync,
            oldest_history,
        })
    }

    /// Run a raw SQL SELECT query against the datastore. Returns formatted text.
    pub fn raw_query(&self, sql: &str) -> Result<String, AhaError> {
        // Safety: only allow SELECT statements
        let trimmed = sql.trim().to_uppercase();
        if !trimmed.starts_with("SELECT") {
            return Err(AhaError::Cache(
                "only SELECT queries are allowed".to_string(),
            ));
        }

        let mut stmt = self.conn.prepare(sql).map_err(|e| {
            AhaError::Cache(format!("SQL error: {e}"))
        })?;

        let col_count = stmt.column_count();
        let col_names: Vec<String> = (0..col_count)
            .map(|i| stmt.column_name(i).unwrap_or("?").to_string())
            .collect();

        let mut rows_out: Vec<Vec<String>> = Vec::new();
        let mut rows_iter = stmt.query([]).map_err(|e| {
            AhaError::Cache(format!("query error: {e}"))
        })?;

        while let Some(row) = rows_iter.next().map_err(|e| {
            AhaError::Cache(format!("row error: {e}"))
        })? {
            let mut vals = Vec::new();
            for i in 0..col_count {
                let val: String = row
                    .get::<_, String>(i)
                    .or_else(|_| row.get::<_, i64>(i).map(|v| v.to_string()))
                    .or_else(|_| row.get::<_, f64>(i).map(|v| v.to_string()))
                    .unwrap_or_else(|_| "NULL".to_string());
                vals.push(val);
            }
            rows_out.push(vals);
        }

        // Format as table
        let mut col_widths: Vec<usize> = col_names.iter().map(|n| n.len()).collect();
        for row in &rows_out {
            for (i, val) in row.iter().enumerate() {
                if i < col_widths.len() {
                    col_widths[i] = col_widths[i].max(val.len().min(60));
                }
            }
        }

        let mut out = String::new();

        // Header
        let header: Vec<String> = col_names
            .iter()
            .enumerate()
            .map(|(i, n)| format!("{:<width$}", n, width = col_widths[i]))
            .collect();
        out.push_str(&header.join("  "));
        out.push('\n');

        let sep: Vec<String> = col_widths.iter().map(|w| "-".repeat(*w)).collect();
        out.push_str(&sep.join("  "));
        out.push('\n');

        // Rows
        for row in &rows_out {
            let formatted: Vec<String> = row
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let w = col_widths.get(i).copied().unwrap_or(20);
                    let truncated = if v.len() > 60 {
                        format!("{}...", &v[..57])
                    } else {
                        v.clone()
                    };
                    format!("{:<width$}", truncated, width = w)
                })
                .collect();
            out.push_str(&formatted.join("  "));
            out.push('\n');
        }

        out.push_str(&format!("\n({} rows)", rows_out.len()));

        Ok(out)
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    /// Upsert an idea. Returns true if the idea already existed.
    fn upsert_idea(&self, reference: &str, json: &str, date: &str) -> Result<bool, AhaError> {
        let exists: bool = self.conn.query_row(
            "SELECT COUNT(*) > 0 FROM ideas WHERE reference = ?1",
            [reference],
            |r| r.get(0),
        )?;

        if exists {
            self.conn.execute(
                "UPDATE ideas SET data = ?1, last_updated = ?2 WHERE reference = ?3",
                rusqlite::params![json, date, reference],
            )?;
        } else {
            self.conn.execute(
                "INSERT INTO ideas (reference, data, first_seen, last_updated) VALUES (?1, ?2, ?3, ?3)",
                rusqlite::params![reference, json, date],
            )?;
        }

        Ok(exists)
    }

    /// Insert a history entry (INSERT OR REPLACE — one per idea per day).
    fn insert_history(&self, reference: &str, json: &str, date: &str) -> Result<(), AhaError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO idea_history (reference, snapshot_date, data) VALUES (?1, ?2, ?3)",
            rusqlite::params![reference, date, json],
        )?;
        Ok(())
    }

    /// Get the current stored JSON for an idea (for change detection).
    fn get_current_data(&self, reference: &str) -> Result<Option<String>, AhaError> {
        let result = self.conn.query_row(
            "SELECT data FROM ideas WHERE reference = ?1",
            [reference],
            |r| r.get::<_, String>(0),
        );

        match result {
            Ok(data) => Ok(Some(data)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Get the most recent sync date from history.
    fn last_sync_date(&self) -> Result<Option<String>, AhaError> {
        let result = self.conn.query_row(
            "SELECT MAX(snapshot_date) FROM idea_history",
            [],
            |r| r.get::<_, Option<String>>(0),
        );

        match result {
            Ok(d) => Ok(d),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

// ---------------------------------------------------------------------------
// Row mappers
// ---------------------------------------------------------------------------

fn row_to_idea(row: &rusqlite::Row) -> rusqlite::Result<IdeaRow> {
    Ok(IdeaRow {
        reference: row.get(0)?,
        name: row.get::<_, String>(1).unwrap_or_else(|_| "(unknown)".into()),
        status: row.get::<_, String>(2).unwrap_or_else(|_| "Unknown".into()),
        updated_at: row.get::<_, String>(3).unwrap_or_else(|_| "".into()),
    })
}

fn row_to_change(row: &rusqlite::Row) -> rusqlite::Result<ChangeEntry> {
    Ok(ChangeEntry {
        reference: row.get(0)?,
        snapshot_date: row.get(1)?,
        name: row.get::<_, String>(2).unwrap_or_else(|_| "(unknown)".into()),
        status: row.get::<_, String>(3).unwrap_or_else(|_| "Unknown".into()),
    })
}

/// Format a Unix timestamp as YYYY-MM-DD.
fn format_unix_date(secs: u64) -> String {
    // Simple date calculation from unix timestamp
    let days = (secs / 86400) as i64;
    let mut y = 1970i64;
    let mut remaining = days;

    loop {
        let days_in_year = if is_leap(y) { 366 } else { 365 };
        if remaining < days_in_year {
            break;
        }
        remaining -= days_in_year;
        y += 1;
    }

    let leap = is_leap(y);
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31, 30, 31, 30, 31, 31, 30, 31, 30, 31,
    ];

    let mut m = 0usize;
    for (i, &md) in month_days.iter().enumerate() {
        if remaining < md {
            m = i;
            break;
        }
        remaining -= md;
    }

    format!("{:04}-{:02}-{:02}", y, m + 1, remaining + 1)
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}
