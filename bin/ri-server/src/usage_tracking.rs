//! Usage tracking — records token consumption and costs.
//!
//! Records live in the `usage_records` table. The store keeps an in-memory
//! mirror for the read path (`get_usage` summarization); writes go to the
//! database. A pre-database `~/.ri/usage.json` is imported once, when the table
//! is still empty, and is not read again afterwards.

use sqlx::SqlitePool;

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub(crate) struct UsageRecord {
    pub model: String,
    #[serde(default)]
    pub provider: String,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    #[serde(default)]
    pub cache_hit_tokens: u32,
    #[serde(default)]
    pub cache_miss_tokens: u32,
    pub timestamp: String,
    pub session_id: String,
}

/// The four token counts every provider reports, kept together so a recording
/// call reads as one measurement rather than seven positional arguments.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TokenCounts {
    pub prompt: u32,
    pub completion: u32,
    pub cache_hit: u32,
    pub cache_miss: u32,
}

/// Cap on the in-memory mirror. Older rows stay in the database and are reloaded
/// on the next start; the mirror only bounds the dispatch read path.
const MEMORY_LIMIT: usize = 10_000;

const INSERT_SQL: &str = "INSERT INTO usage_records
     (model, provider, prompt_tokens, completion_tokens,
      cache_hit_tokens, cache_miss_tokens, timestamp, session_id)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?)";

const SELECT_SQL: &str = "SELECT model, provider, prompt_tokens, completion_tokens,
      cache_hit_tokens, cache_miss_tokens, timestamp, session_id
     FROM usage_records ORDER BY id";

fn trim(records: &mut Vec<UsageRecord>) {
    let len = records.len();
    if len > MEMORY_LIMIT {
        records.drain(0..len - MEMORY_LIMIT);
    }
}

async fn insert_record(pool: &SqlitePool, record: &UsageRecord) -> Result<(), sqlx::Error> {
    sqlx::query(INSERT_SQL)
        .bind(&record.model)
        .bind(&record.provider)
        .bind(record.prompt_tokens as i64)
        .bind(record.completion_tokens as i64)
        .bind(record.cache_hit_tokens as i64)
        .bind(record.cache_miss_tokens as i64)
        .bind(&record.timestamp)
        .bind(&record.session_id)
        .execute(pool)
        .await?;
    Ok(())
}

async fn load_records(pool: &SqlitePool) -> Result<Vec<UsageRecord>, sqlx::Error> {
    type Row = (String, String, i64, i64, i64, i64, String, String);
    let rows = sqlx::query_as::<_, Row>(SELECT_SQL).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                model,
                provider,
                prompt_tokens,
                completion_tokens,
                cache_hit_tokens,
                cache_miss_tokens,
                timestamp,
                session_id,
            )| UsageRecord {
                model,
                provider,
                prompt_tokens: prompt_tokens.max(0) as u32,
                completion_tokens: completion_tokens.max(0) as u32,
                cache_hit_tokens: cache_hit_tokens.max(0) as u32,
                cache_miss_tokens: cache_miss_tokens.max(0) as u32,
                timestamp,
                session_id,
            },
        )
        .collect())
}

/// One-time import of the pre-database `~/.ri/usage.json`. The file is left in
/// place: it is the only copy of that history if the import is ever questioned,
/// and it is never read again once the table has rows.
async fn import_legacy_json(pool: &SqlitePool, path: &std::path::Path) {
    let Ok(data) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(records) = serde_json::from_str::<Vec<UsageRecord>>(&data) else {
        log::warn!("could not parse legacy usage file {}", path.display());
        return;
    };
    if records.is_empty() {
        return;
    }
    let mut imported = 0usize;
    for record in &records {
        match insert_record(pool, record).await {
            Ok(()) => imported += 1,
            Err(error) => {
                log::error!(
                    "failed to import usage records from {}: {error}",
                    path.display()
                );
                return;
            }
        }
    }
    log::info!(
        "imported {imported} usage records from {} into usage_records",
        path.display()
    );
}

/// Location of the pre-database usage file, if a home directory is known.
fn legacy_usage_path() -> Option<std::path::PathBuf> {
    dirs_next::home_dir().map(|home| home.join(".ri").join("usage.json"))
}

#[derive(Clone)]
pub(crate) struct UsageStore {
    records: std::sync::Arc<std::sync::Mutex<Vec<UsageRecord>>>,
    pool: SqlitePool,
}

impl UsageStore {
    /// Load the mirror from the database, importing the legacy JSON file when
    /// the table is still empty.
    pub(crate) async fn new(pool: SqlitePool) -> Self {
        Self::open(pool, legacy_usage_path()).await
    }

    /// Same, with the legacy import path supplied explicitly. Tests pass `None`
    /// so they never read (or depend on) the developer's home directory.
    pub(crate) async fn open(pool: SqlitePool, legacy: Option<std::path::PathBuf>) -> Self {
        let mut records = match load_records(&pool).await {
            Ok(records) => records,
            Err(error) => {
                log::error!("failed to load usage records: {error}");
                Vec::new()
            }
        };
        if records.is_empty() {
            if let Some(path) = legacy {
                import_legacy_json(&pool, &path).await;
                // Reload so a partial import still leaves the mirror consistent
                // with what the database holds.
                records = load_records(&pool).await.unwrap_or_default();
            }
        }
        trim(&mut records);
        Self {
            records: std::sync::Arc::new(std::sync::Mutex::new(records)),
            pool,
        }
    }

    /// Record one interaction from the engine event that produced it.
    ///
    /// The engine is the only place that knows which provider and model spent
    /// the tokens, and a turn nobody is watching still has to be counted, so
    /// the recording happens where the event is made rather than in the socket
    /// forwarder on the way out.
    pub(crate) async fn record_interaction(
        &self,
        session_id: &str,
        model: &str,
        provider: Option<&str>,
        usage: &ri_sdk::protocol::TokenUsage,
    ) {
        self.record(
            model,
            provider,
            session_id,
            TokenCounts {
                prompt: usage.prompt_tokens,
                completion: usage.completion_tokens,
                cache_hit: usage.cache_hit_tokens,
                cache_miss: usage.cache_miss_tokens,
            },
        )
        .await;
    }

    pub(crate) async fn record(
        &self,
        model: &str,
        provider: Option<&str>,
        session_id: &str,
        tokens: TokenCounts,
    ) {
        let record = UsageRecord {
            model: model.to_string(),
            provider: provider.unwrap_or("unknown").to_string(),
            prompt_tokens: tokens.prompt,
            completion_tokens: tokens.completion,
            cache_hit_tokens: tokens.cache_hit,
            cache_miss_tokens: tokens.cache_miss,
            timestamp: chrono::Utc::now().to_rfc3339(),
            session_id: session_id.to_string(),
        };
        {
            let mut records = self.records.lock().unwrap();
            records.push(record.clone());
            trim(&mut records);
        }
        if let Err(error) = insert_record(&self.pool, &record).await {
            log::error!("failed to persist usage record: {error}");
        }
    }

    /// Get a clone of the mirrored usage records (for WS dispatch to read).
    pub(crate) fn records(&self) -> Vec<UsageRecord> {
        self.records.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::Database;

    #[tokio::test]
    async fn records_persist_in_the_database_and_reload() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("usage.db")).await.unwrap();
        let store = UsageStore::open(db.pool().clone(), None).await;
        store
            .record(
                "gpt-x",
                Some("openai"),
                "s-1",
                TokenCounts {
                    prompt: 10,
                    completion: 5,
                    cache_hit: 1,
                    cache_miss: 2,
                },
            )
            .await;
        assert_eq!(store.records().len(), 1);

        // A fresh store reads the same rows back from the database.
        let reloaded = UsageStore::open(db.pool().clone(), None).await;
        let records = reloaded.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].model, "gpt-x");
        assert_eq!(records[0].provider, "openai");
        assert_eq!(records[0].prompt_tokens, 10);
        assert_eq!(records[0].completion_tokens, 5);
        assert_eq!(records[0].cache_hit_tokens, 1);
        assert_eq!(records[0].cache_miss_tokens, 2);
        assert_eq!(records[0].session_id, "s-1");
    }

    #[tokio::test]
    async fn legacy_json_is_imported_once_into_an_empty_table() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("usage.db")).await.unwrap();
        let legacy = dir.path().join("usage.json");
        std::fs::write(
            &legacy,
            r#"[{"model":"old-model","provider":"legacy","prompt_tokens":3,
                 "completion_tokens":4,"timestamp":"2026-01-01T00:00:00Z",
                 "session_id":"old"}]"#,
        )
        .unwrap();

        let first = UsageStore::open(db.pool().clone(), Some(legacy.clone())).await;
        assert_eq!(first.records().len(), 1);
        assert_eq!(first.records()[0].model, "old-model");

        // A second start does not duplicate the imported rows.
        let second = UsageStore::open(db.pool().clone(), Some(legacy)).await;
        assert_eq!(second.records().len(), 1);
    }
}
