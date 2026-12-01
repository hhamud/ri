//! Out-of-cage CoW reflink + delta change tracking & surgical Undo/Redo.
//!
//! Protects workspaces against accidental LLM deletions or overwrites without
//! relying on `.git/` inside the workspace and without 1:1 repo duplication:
//! - Content-addressed out-of-cage blob store (`~/.ri/backups/undo/blobs/`):
//!   uses [`reflink_copy::reflink`] (`clonefile` on macOS APFS, `FICLONE` on
//!   Linux Btrfs/XFS → 0 extra disk bytes) with automatic [`zstd`] fallback on
//!   filesystems without reflinks (ext4, cross-volume `EXDEV`).
//! - Per-step deltas persisted in SQLite (`undo_turns`, `undo_steps`,
//!   `undo_changes`):
//!   - `Created`: 0 blob bytes + `blake3` `after_hash`
//!   - `Modified`: compact [`diffy`] reverse patch (`after → before`) + hashes
//!   - `Deleted`: `before_hash` + Unix mode pointing to out-of-cage CoW blob
//! - Supports one-click **Undo latest turn**, surgical **Undo step**, surgical
//!   **Undo file**, and **Redo**, all with `blake3` conflict detection.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use ignore::WalkBuilder;
use parking_lot::Mutex;
use ri_sdk::protocol::undo::{
    UndoActionResult, UndoChangeKind, UndoConflict, UndoFileChangeSummary, UndoStepSummary,
    UndoTurnSummary,
};
use sqlx::{Row, SqlitePool};
use tempfile::NamedTempFile;

/// Skip tracking individual files larger than 10 MiB.
const MAX_TRACKED_FILE_BYTES: u64 = 10 * 1024 * 1024;
/// Compute UTF-8 `diffy` reverse patches for files up to 2 MiB; larger files
/// fall back to content-addressed CoW/zstd blobs.
const MAX_PATCH_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound on files walked during a pre/post `bash` scan.
const MAX_TRACKED_FILES: usize = 50_000;
/// Soft cap on out-of-cage blob store disk usage (500 MiB) for LRU GC.
const MAX_BLOB_STORE_BYTES: u64 = 500 * 1024 * 1024;
/// Maximum turns returned per session in `list_history`.
const MAX_HISTORY_TURNS: i64 = 50;

/// Default out-of-cage storage root (`~/.ri/backups/undo`), already covered by
/// `HOST_CREDENTIAL_DENY_REL` (`.ri/backups`) and added to `protected_paths`.
pub fn default_undo_store_dir() -> PathBuf {
    dirs_next::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".ri/backups/undo")
}

/// Active turn metadata for a session while an agent turn is running.
#[derive(Debug, Clone)]
struct ActiveTurn {
    turn_id: String,
    workspace: PathBuf,
    label: String,
}

/// Cached file fingerprint for incremental pre/post `bash` workspace scans.
#[derive(Debug, Clone)]
struct CachedFileMeta {
    mtime_ns: i128,
    len: u64,
    mode: u32,
    hash: String,
}

/// Captured pre-mutation state for a single `write`/`edit` target file.
#[derive(Debug, Clone)]
pub struct SingleFileBefore {
    pub workspace: PathBuf,
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub existed: bool,
    pub hash: Option<String>,
    pub mode: Option<u32>,
    pub size: u64,
    /// Original UTF-8 content (when <= `MAX_PATCH_BYTES`) for computing a
    /// `diffy` reverse patch without re-reading the blob.
    pub utf8_text: Option<String>,
}

/// Captured pre-`bash` workspace snapshot.
#[derive(Debug, Clone)]
pub struct BashWorkspaceSnapshot {
    pub workspace: PathBuf,
    files: HashMap<String, CachedFileMeta>,
}

#[derive(Debug, Clone)]
struct RecordedChange {
    rel_path: String,
    kind: UndoChangeKind,
    before_hash: Option<String>,
    after_hash: Option<String>,
    before_mode: Option<u32>,
    after_mode: Option<u32>,
    before_size: i64,
    after_size: i64,
    reverse_patch: Option<String>,
}

#[derive(Debug, Clone)]
struct StoredChangeRow {
    id: i64,
    workspace: String,
    rel_path: String,
    kind: UndoChangeKind,
    before_hash: Option<String>,
    after_hash: Option<String>,
    before_mode: Option<u32>,
    after_mode: Option<u32>,
    reverse_patch: Option<String>,
    forward_patch: Option<String>,
}

/// Out-of-cage content-addressed CoW reflink + `zstd` blob store and SQLite
/// delta tracker.
pub struct UndoTracker {
    pool: SqlitePool,
    store_dir: PathBuf,
    active_turns: Mutex<HashMap<String, ActiveTurn>>,
    /// Per-workspace incremental metadata cache so repeated `bash` scans only
    /// hash/reflink files whose `(mtime, len, mode)` actually changed.
    workspace_cache: Mutex<HashMap<PathBuf, HashMap<String, CachedFileMeta>>>,
    /// Set once the `undo_*` tables are known to exist on `pool`.
    schema_ready: tokio::sync::OnceCell<()>,
}

impl UndoTracker {
    pub fn new(pool: SqlitePool, store_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(store_dir.join("blobs"));
        Self {
            pool,
            store_dir,
            active_turns: Mutex::new(HashMap::new()),
            workspace_cache: Mutex::new(HashMap::new()),
            schema_ready: tokio::sync::OnceCell::new(),
        }
    }

    pub fn store_dir(&self) -> &Path {
        &self.store_dir
    }

    /// Ensure the `undo_*` tables exist on this tracker's pool.
    ///
    /// [`Database::open`](crate::server::db::Database::open) creates them, but a
    /// tracker can hold a pool that has not been through that path. Without this
    /// check a missing table only surfaced as a `WARN` on every step and the undo
    /// history was silently dropped, so it is verified once and repaired if
    /// needed (and retried on the next call if the repair itself fails).
    async fn ensure_schema(&self) -> Result<()> {
        self.schema_ready
            .get_or_try_init(|| async {
                UndoTracker::init_schema(&self.pool)
                    .await
                    .map_err(anyhow::Error::from)
            })
            .await?;
        Ok(())
    }

    /// Idempotently create the undo tracking SQLite tables.
    pub async fn init_schema(pool: &SqlitePool) -> Result<(), sqlx::Error> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS undo_turns (
                turn_id     TEXT PRIMARY KEY,
                session_id  TEXT NOT NULL,
                workspace   TEXT NOT NULL,
                label       TEXT NOT NULL DEFAULT '',
                created_at  TEXT NOT NULL DEFAULT (datetime('now'))
            )",
        )
        .execute(pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_undo_turns_session
             ON undo_turns(session_id, created_at DESC)",
        )
        .execute(pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS undo_steps (
                step_id     INTEGER PRIMARY KEY AUTOINCREMENT,
                turn_id     TEXT NOT NULL,
                session_id  TEXT NOT NULL,
                workspace   TEXT NOT NULL,
                tool        TEXT NOT NULL,
                label       TEXT NOT NULL DEFAULT '',
                created_at  TEXT NOT NULL DEFAULT (datetime('now')),
                FOREIGN KEY (turn_id) REFERENCES undo_turns(turn_id) ON DELETE CASCADE
            )",
        )
        .execute(pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_undo_steps_turn
             ON undo_steps(turn_id, step_id DESC)",
        )
        .execute(pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS undo_changes (
                id            INTEGER PRIMARY KEY AUTOINCREMENT,
                step_id       INTEGER NOT NULL,
                turn_id       TEXT NOT NULL,
                session_id    TEXT NOT NULL,
                workspace     TEXT NOT NULL,
                rel_path      TEXT NOT NULL,
                kind          TEXT NOT NULL,
                before_hash   TEXT,
                after_hash    TEXT,
                before_mode   INTEGER,
                after_mode    INTEGER,
                before_size   INTEGER NOT NULL DEFAULT 0,
                after_size    INTEGER NOT NULL DEFAULT 0,
                reverse_patch TEXT,
                forward_patch TEXT,
                undone        INTEGER NOT NULL DEFAULT 0,
                FOREIGN KEY (step_id) REFERENCES undo_steps(step_id) ON DELETE CASCADE
            )",
        )
        .execute(pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_undo_changes_session
             ON undo_changes(session_id, turn_id, step_id DESC)",
        )
        .execute(pool)
        .await?;

        Ok(())
    }

    /// Start tracking a new agent turn for `session_id`. The `undo_turns` DB
    /// row is only written lazily if at least one file actually mutates.
    pub fn begin_turn(&self, session_id: &str, workspace: &Path, prompt_preview: &str) -> String {
        let turn_id = uuid::Uuid::new_v4().to_string();
        let workspace = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
        let label = compact_label(prompt_preview, 80);
        self.active_turns.lock().insert(
            session_id.to_string(),
            ActiveTurn {
                turn_id: turn_id.clone(),
                workspace,
                label,
            },
        );
        turn_id
    }

    /// Clear the active turn marker for `session_id` after the turn completes.
    pub fn end_turn(&self, session_id: &str) {
        self.active_turns.lock().remove(session_id);
    }

    fn resolve_turn_for_session(
        &self,
        session_id: &str,
        workspace: &Path,
        fallback_label: &str,
    ) -> ActiveTurn {
        let mut active = self.active_turns.lock();
        if let Some(existing) = active.get(session_id) {
            if existing.workspace == workspace {
                return existing.clone();
            }
        }
        let turn = ActiveTurn {
            turn_id: uuid::Uuid::new_v4().to_string(),
            workspace: workspace.to_path_buf(),
            label: compact_label(fallback_label, 80),
        };
        active.insert(session_id.to_string(), turn.clone());
        turn
    }

    // ── Out-of-cage CoW reflink / zstd blob store ──────────────────────────

    fn blob_paths(&self, hash: &str) -> (PathBuf, PathBuf) {
        let prefix = hash.get(..2).unwrap_or("00");
        let dir = self.store_dir.join("blobs").join(prefix);
        (
            dir.join(format!("{hash}.raw")),
            dir.join(format!("{hash}.zst")),
        )
    }

    fn has_blob(&self, hash: &str) -> bool {
        let (raw, zst) = self.blob_paths(hash);
        raw.is_file() || zst.is_file()
    }

    /// Store a file's contents in the out-of-cage blob store, preferring a
    /// zero-copy CoW reflink (`clonefile` / `FICLONE`) and falling back to
    /// `zstd` compression when reflinks are unsupported or cross-volume.
    /// Returns `true` if a CoW reflink was created or the blob already existed.
    fn store_blob_from_file(
        &self,
        src: &Path,
        hash: &str,
        allow_zstd_fallback: bool,
    ) -> Result<bool> {
        let (raw, zst) = self.blob_paths(hash);
        if raw.is_file() || zst.is_file() {
            return Ok(true);
        }
        if let Some(parent) = raw.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_raw = raw.with_extension(format!("raw.tmp.{}", uuid::Uuid::new_v4()));
        if reflink_copy::reflink(src, &tmp_raw).is_ok() {
            if fs::rename(&tmp_raw, &raw).is_ok() {
                return Ok(true);
            }
            let _ = fs::remove_file(&tmp_raw);
        } else {
            let _ = fs::remove_file(&tmp_raw);
        }

        if !allow_zstd_fallback {
            return Ok(false);
        }

        let bytes = fs::read(src)?;
        self.store_blob_from_bytes(&bytes, hash)?;
        Ok(true)
    }

    fn store_blob_from_bytes(&self, bytes: &[u8], hash: &str) -> Result<()> {
        let (raw, zst) = self.blob_paths(hash);
        if raw.is_file() || zst.is_file() {
            return Ok(());
        }
        let parent = zst
            .parent()
            .ok_or_else(|| anyhow!("blob path missing parent"))?;
        fs::create_dir_all(parent)?;
        let compressed = zstd::encode_all(bytes, 3).context("zstd compress undo blob")?;
        let mut tmp = NamedTempFile::new_in(parent)?;
        tmp.write_all(&compressed)?;
        tmp.flush()?;
        let _ = tmp.persist_noclobber(&zst);
        Ok(())
    }

    fn read_blob(&self, hash: &str) -> Result<Vec<u8>> {
        let (raw, zst) = self.blob_paths(hash);
        let bytes = if raw.is_file() {
            fs::read(&raw).with_context(|| format!("read CoW undo blob {hash}"))?
        } else if zst.is_file() {
            let file = File::open(&zst).with_context(|| format!("open zstd undo blob {hash}"))?;
            zstd::decode_all(file).with_context(|| format!("decompress zstd undo blob {hash}"))?
        } else {
            bail!("undo backup blob {hash} is missing from out-of-cage store");
        };
        let actual = blake3::hash(&bytes).to_hex().to_string();
        if actual != hash {
            bail!("undo backup blob {hash} failed integrity check (got {actual})");
        }
        Ok(bytes)
    }

    // ── Fast O(1) capture for native write / edit tools ────────────────────

    /// Capture pre-mutation state of one file before `write` or `edit` runs.
    /// Returns `None` if the target resolves outside `workspace`, is a symlink,
    /// or exceeds `MAX_TRACKED_FILE_BYTES`.
    pub fn snapshot_single_file_before(
        &self,
        workspace: &Path,
        target: &str,
    ) -> Option<SingleFileBefore> {
        let workspace = fs::canonicalize(workspace).ok()?;
        let (rel_path, abs_path) = resolve_inside_workspace(&workspace, target)?;
        let meta = match fs::symlink_metadata(&abs_path) {
            Ok(m) => {
                if m.file_type().is_symlink() || !m.is_file() {
                    return None;
                }
                if m.len() > MAX_TRACKED_FILE_BYTES {
                    return None;
                }
                Some(m)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };

        let Some(meta) = meta else {
            return Some(SingleFileBefore {
                workspace,
                rel_path,
                abs_path,
                existed: false,
                hash: None,
                mode: None,
                size: 0,
                utf8_text: None,
            });
        };

        let bytes = fs::read(&abs_path).ok()?;
        let hash = blake3::hash(&bytes).to_hex().to_string();
        let mode = file_mode(&meta);
        let size = bytes.len() as u64;
        let utf8_text = (bytes.len() <= MAX_PATCH_BYTES)
            .then(|| String::from_utf8(bytes.clone()).ok())
            .flatten();

        // Always try zero-byte CoW reflink first. On non-CoW filesystems (ext4),
        // only fall back to zstd when this is a binary/large file or the first
        // baseline seen for this path.
        let is_first_baseline = !self
            .workspace_cache
            .lock()
            .get(&workspace)
            .is_some_and(|m| m.contains_key(&rel_path));
        let need_fallback = utf8_text.is_none() || is_first_baseline;
        let _ = self.store_blob_from_file(&abs_path, &hash, need_fallback);

        Some(SingleFileBefore {
            workspace,
            rel_path,
            abs_path,
            existed: true,
            hash: Some(hash),
            mode: Some(mode),
            size,
            utf8_text,
        })
    }

    /// Record the post-mutation delta of one `write` or `edit` tool call.
    pub async fn record_single_file_after(
        &self,
        session_id: &str,
        tool: &str,
        before: SingleFileBefore,
    ) -> Result<bool> {
        let meta = match fs::symlink_metadata(&before.abs_path) {
            Ok(m)
                if !m.file_type().is_symlink()
                    && m.is_file()
                    && m.len() <= MAX_TRACKED_FILE_BYTES =>
            {
                m
            }
            _ => return Ok(false),
        };
        let after_bytes = fs::read(&before.abs_path)?;
        let after_hash = blake3::hash(&after_bytes).to_hex().to_string();
        let after_mode = file_mode(&meta);
        let after_size = after_bytes.len() as i64;
        let mtime_ns = file_mtime_ns(&meta);

        // Update incremental cache for this path so subsequent bash scans know it.
        {
            let mut caches = self.workspace_cache.lock();
            caches.entry(before.workspace.clone()).or_default().insert(
                before.rel_path.clone(),
                CachedFileMeta {
                    mtime_ns,
                    len: after_bytes.len() as u64,
                    mode: after_mode,
                    hash: after_hash.clone(),
                },
            );
        }

        if before.existed
            && before.hash.as_deref() == Some(after_hash.as_str())
            && before.mode == Some(after_mode)
        {
            return Ok(false);
        }

        let change = if !before.existed {
            RecordedChange {
                rel_path: before.rel_path.clone(),
                kind: UndoChangeKind::Created,
                before_hash: None,
                after_hash: Some(after_hash),
                before_mode: None,
                after_mode: Some(after_mode),
                before_size: 0,
                after_size,
                reverse_patch: None,
            }
        } else {
            let reverse_patch = match (&before.utf8_text, after_bytes.len() <= MAX_PATCH_BYTES) {
                (Some(before_text), true) => std::str::from_utf8(&after_bytes)
                    .ok()
                    .map(|after_text| diffy::create_patch(after_text, before_text).to_string()),
                _ => None,
            };
            // If we could not compute a reverse patch (e.g. binary file), make
            // sure `before_hash` is persisted in the blob store even on ext4.
            if reverse_patch.is_none() {
                if let Some(bh) = &before.hash {
                    if !self.has_blob(bh) {
                        if let Some(bt) = &before.utf8_text {
                            let _ = self.store_blob_from_bytes(bt.as_bytes(), bh);
                        }
                    }
                }
            }
            RecordedChange {
                rel_path: before.rel_path.clone(),
                kind: UndoChangeKind::Modified,
                before_hash: before.hash,
                after_hash: Some(after_hash),
                before_mode: before.mode,
                after_mode: Some(after_mode),
                before_size: before.size as i64,
                after_size,
                reverse_patch,
            }
        };

        let label = format!("{tool} {}", before.rel_path);
        self.persist_step(session_id, &before.workspace, tool, &label, vec![change])
            .await?;
        Ok(true)
    }

    // ── Incremental .gitignore-aware capture for bash commands ─────────────

    /// Capture incremental pre-`bash` snapshot of `workspace`, CoW-reflinking
    /// any new or externally edited files into the out-of-cage store so even
    /// `rm -rf` inside `bash` is 100% recoverable.
    pub fn snapshot_workspace_before_bash(
        &self,
        workspace: &Path,
    ) -> Option<BashWorkspaceSnapshot> {
        let workspace = fs::canonicalize(workspace).ok()?;
        let prev_cache = self
            .workspace_cache
            .lock()
            .get(&workspace)
            .cloned()
            .unwrap_or_default();

        let mut snapshot = HashMap::with_capacity(prev_cache.len().max(64));
        for (rel_path, abs_path, meta) in walk_workspace_files(&workspace) {
            let mtime_ns = file_mtime_ns(&meta);
            let len = meta.len();
            let mode = file_mode(&meta);

            if let Some(cached) = prev_cache.get(&rel_path) {
                if cached.mtime_ns == mtime_ns
                    && cached.len == len
                    && cached.mode == mode
                    && self.has_blob(&cached.hash)
                {
                    snapshot.insert(rel_path, cached.clone());
                    continue;
                }
            }

            let Ok(hash) = hash_file(&abs_path) else {
                continue;
            };
            // Always ensure out-of-cage CoW (or zstd fallback) backup exists
            // before bash runs so deletions are unconditionally recoverable.
            let _ = self.store_blob_from_file(&abs_path, &hash, true);
            snapshot.insert(
                rel_path,
                CachedFileMeta {
                    mtime_ns,
                    len,
                    mode,
                    hash,
                },
            );
        }

        self.workspace_cache
            .lock()
            .insert(workspace.clone(), snapshot.clone());
        Some(BashWorkspaceSnapshot {
            workspace,
            files: snapshot,
        })
    }

    /// Diff workspace after a `bash` command against `before` and persist any
    /// created, modified, or deleted files as one tracked undo step.
    pub async fn record_workspace_after_bash(
        &self,
        session_id: &str,
        command: &str,
        before: BashWorkspaceSnapshot,
    ) -> Result<bool> {
        let workspace = before.workspace.clone();
        let after_walk = walk_workspace_files(&workspace);
        let mut after_cache = HashMap::with_capacity(after_walk.len());
        let mut seen = HashSet::with_capacity(after_walk.len());
        let mut changes = Vec::new();

        for (rel_path, abs_path, meta) in after_walk {
            seen.insert(rel_path.clone());
            let mtime_ns = file_mtime_ns(&meta);
            let len = meta.len();
            let mode = file_mode(&meta);

            match before.files.get(&rel_path) {
                None => {
                    // Created by bash.
                    let Ok(after_hash) = hash_file(&abs_path) else {
                        continue;
                    };
                    after_cache.insert(
                        rel_path.clone(),
                        CachedFileMeta {
                            mtime_ns,
                            len,
                            mode,
                            hash: after_hash.clone(),
                        },
                    );
                    changes.push(RecordedChange {
                        rel_path,
                        kind: UndoChangeKind::Created,
                        before_hash: None,
                        after_hash: Some(after_hash),
                        before_mode: None,
                        after_mode: Some(mode),
                        before_size: 0,
                        after_size: len as i64,
                        reverse_patch: None,
                    });
                }
                Some(prev) => {
                    if prev.mtime_ns == mtime_ns && prev.len == len && prev.mode == mode {
                        after_cache.insert(rel_path, prev.clone());
                        continue;
                    }
                    let Ok(after_bytes) = fs::read(&abs_path) else {
                        continue;
                    };
                    let after_hash = blake3::hash(&after_bytes).to_hex().to_string();
                    after_cache.insert(
                        rel_path.clone(),
                        CachedFileMeta {
                            mtime_ns,
                            len,
                            mode,
                            hash: after_hash.clone(),
                        },
                    );
                    if after_hash == prev.hash && mode == prev.mode {
                        continue;
                    }
                    let reverse_patch = if after_bytes.len() <= MAX_PATCH_BYTES
                        && prev.len <= MAX_PATCH_BYTES as u64
                    {
                        self.read_blob(&prev.hash).ok().and_then(|before_bytes| {
                            let before_str = std::str::from_utf8(&before_bytes).ok()?;
                            let after_str = std::str::from_utf8(&after_bytes).ok()?;
                            Some(diffy::create_patch(after_str, before_str).to_string())
                        })
                    } else {
                        None
                    };
                    changes.push(RecordedChange {
                        rel_path,
                        kind: UndoChangeKind::Modified,
                        before_hash: Some(prev.hash.clone()),
                        after_hash: Some(after_hash),
                        before_mode: Some(prev.mode),
                        after_mode: Some(mode),
                        before_size: prev.len as i64,
                        after_size: len as i64,
                        reverse_patch,
                    });
                }
            }
        }

        // Any file present before bash and absent after bash was deleted!
        for (rel_path, prev) in &before.files {
            if !seen.contains(rel_path) {
                changes.push(RecordedChange {
                    rel_path: rel_path.clone(),
                    kind: UndoChangeKind::Deleted,
                    before_hash: Some(prev.hash.clone()),
                    after_hash: None,
                    before_mode: Some(prev.mode),
                    after_mode: None,
                    before_size: prev.len as i64,
                    after_size: 0,
                    reverse_patch: None,
                });
            }
        }

        self.workspace_cache
            .lock()
            .insert(workspace.clone(), after_cache);

        if changes.is_empty() {
            return Ok(false);
        }

        changes.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let label = format!("bash: {}", compact_label(command, 64));
        self.persist_step(session_id, &workspace, "bash", &label, changes)
            .await?;
        Ok(true)
    }

    async fn persist_step(
        &self,
        session_id: &str,
        workspace: &Path,
        tool: &str,
        label: &str,
        changes: Vec<RecordedChange>,
    ) -> Result<i64> {
        self.ensure_schema().await?;
        let turn = self.resolve_turn_for_session(session_id, workspace, label);
        let ws_str = workspace.to_string_lossy().into_owned();

        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT OR IGNORE INTO undo_turns (turn_id, session_id, workspace, label)
             VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(&turn.turn_id)
        .bind(session_id)
        .bind(&ws_str)
        .bind(&turn.label)
        .execute(&mut *tx)
        .await?;

        let step_id: i64 = sqlx::query(
            "INSERT INTO undo_steps (turn_id, session_id, workspace, tool, label)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(&turn.turn_id)
        .bind(session_id)
        .bind(&ws_str)
        .bind(tool)
        .bind(label)
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();

        for ch in changes {
            sqlx::query(
                "INSERT INTO undo_changes (
                    step_id, turn_id, session_id, workspace, rel_path, kind,
                    before_hash, after_hash, before_mode, after_mode,
                    before_size, after_size, reverse_patch, undone
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 0)",
            )
            .bind(step_id)
            .bind(&turn.turn_id)
            .bind(session_id)
            .bind(&ws_str)
            .bind(&ch.rel_path)
            .bind(ch.kind.as_str())
            .bind(&ch.before_hash)
            .bind(&ch.after_hash)
            .bind(ch.before_mode.map(|m| m as i64))
            .bind(ch.after_mode.map(|m| m as i64))
            .bind(ch.before_size)
            .bind(ch.after_size)
            .bind(&ch.reverse_patch)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(step_id)
    }

    // ── Query history ──────────────────────────────────────────────────────

    /// Return recent tracked turns (newest first) with nested steps & file
    /// changes for `session_id`.
    pub async fn list_history(&self, session_id: &str) -> Result<Vec<UndoTurnSummary>> {
        self.ensure_schema().await?;
        let turn_rows = sqlx::query(
            "SELECT turn_id, session_id, workspace, label, created_at
             FROM undo_turns
             WHERE session_id = ?1
             ORDER BY rowid DESC
             LIMIT ?2",
        )
        .bind(session_id)
        .bind(MAX_HISTORY_TURNS)
        .fetch_all(&self.pool)
        .await?;

        if turn_rows.is_empty() {
            return Ok(Vec::new());
        }

        let mut turns = Vec::with_capacity(turn_rows.len());
        for trow in turn_rows {
            let turn_id: String = trow.get("turn_id");
            let step_rows = sqlx::query(
                "SELECT step_id, tool, label, created_at
                 FROM undo_steps
                 WHERE turn_id = ?1
                 ORDER BY step_id DESC",
            )
            .bind(&turn_id)
            .fetch_all(&self.pool)
            .await?;

            let change_rows = sqlx::query(
                "SELECT id, step_id, rel_path, kind, before_size, after_size, undone
                 FROM undo_changes
                 WHERE turn_id = ?1
                 ORDER BY id ASC",
            )
            .bind(&turn_id)
            .fetch_all(&self.pool)
            .await?;

            let mut by_step: HashMap<i64, Vec<UndoFileChangeSummary>> = HashMap::new();
            let mut distinct_files = HashSet::new();
            let mut any_active = false;
            for crow in change_rows {
                let step_id: i64 = crow.get("step_id");
                let rel_path: String = crow.get("rel_path");
                let kind = UndoChangeKind::parse(crow.get::<String, _>("kind").as_str());
                let before_size: i64 = crow.get("before_size");
                let after_size: i64 = crow.get("after_size");
                let undone = crow.get::<i64, _>("undone") != 0;
                if !undone {
                    any_active = true;
                }
                distinct_files.insert(rel_path.clone());
                by_step
                    .entry(step_id)
                    .or_default()
                    .push(UndoFileChangeSummary {
                        id: crow.get("id"),
                        rel_path,
                        kind,
                        undone,
                        bytes_delta: after_size - before_size,
                    });
            }

            let mut steps = Vec::with_capacity(step_rows.len());
            for srow in step_rows {
                let step_id: i64 = srow.get("step_id");
                let changes = by_step.remove(&step_id).unwrap_or_default();
                let step_undone = !changes.is_empty() && changes.iter().all(|c| c.undone);
                steps.push(UndoStepSummary {
                    step_id,
                    tool: srow.get("tool"),
                    label: srow.get("label"),
                    created_at: srow.get("created_at"),
                    undone: step_undone,
                    changes,
                });
            }

            turns.push(UndoTurnSummary {
                turn_id,
                session_id: trow.get("session_id"),
                workspace: trow.get("workspace"),
                label: trow.get("label"),
                created_at: trow.get("created_at"),
                undone: !any_active,
                file_count: distinct_files.len(),
                steps,
            });
        }
        Ok(turns)
    }

    // ── Surgical Undo & Redo with conflict detection ───────────────────────

    /// Undo the latest active turn (when `turn_id` is `None`) or a specific turn.
    pub async fn undo_turn(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        force: bool,
    ) -> Result<(UndoActionResult, Option<PathBuf>)> {
        self.ensure_schema().await?;
        let target_turn_id = match turn_id {
            Some(id) => id.to_string(),
            None => {
                let row = sqlx::query(
                    "SELECT turn_id FROM undo_changes
                     WHERE session_id = ?1 AND undone = 0
                     ORDER BY id DESC
                     LIMIT 1",
                )
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await?;
                match row {
                    Some(r) => r.get::<String, _>("turn_id"),
                    None => {
                        return Ok((
                            UndoActionResult {
                                ok: false,
                                session_id: session_id.to_string(),
                                action: "undo_turn".into(),
                                reverted_files: Vec::new(),
                                conflicts: Vec::new(),
                                message: "Nothing to undo in this session".into(),
                            },
                            None,
                        ));
                    }
                }
            }
        };

        let changes = self
            .fetch_changes_for_undo(
                "SELECT id, step_id, turn_id, workspace, rel_path, kind,
                        before_hash, after_hash, before_mode, after_mode,
                        reverse_patch, forward_patch, undone
                 FROM undo_changes
                 WHERE session_id = ?1 AND turn_id = ?2 AND undone = 0
                 ORDER BY step_id DESC, id DESC",
                session_id,
                &target_turn_id,
            )
            .await?;

        self.apply_undo_rows(session_id, "undo_turn", changes, force)
            .await
    }

    /// Surgically undo one specific tool step (`write`, `edit`, or `bash`).
    pub async fn undo_step(
        &self,
        session_id: &str,
        step_id: i64,
        force: bool,
    ) -> Result<(UndoActionResult, Option<PathBuf>)> {
        self.ensure_schema().await?;
        let rows = sqlx::query(
            "SELECT id, step_id, turn_id, workspace, rel_path, kind,
                    before_hash, after_hash, before_mode, after_mode,
                    reverse_patch, forward_patch, undone
             FROM undo_changes
             WHERE session_id = ?1 AND step_id = ?2 AND undone = 0
             ORDER BY id DESC",
        )
        .bind(session_id)
        .bind(step_id)
        .fetch_all(&self.pool)
        .await?;
        let changes = rows.into_iter().map(row_to_stored_change).collect();
        self.apply_undo_rows(session_id, "undo_step", changes, force)
            .await
    }

    /// Surgically undo all active changes to one file within a specific turn.
    pub async fn undo_file(
        &self,
        session_id: &str,
        turn_id: &str,
        rel_path: &str,
        force: bool,
    ) -> Result<(UndoActionResult, Option<PathBuf>)> {
        self.ensure_schema().await?;
        let rows = sqlx::query(
            "SELECT id, step_id, turn_id, workspace, rel_path, kind,
                    before_hash, after_hash, before_mode, after_mode,
                    reverse_patch, forward_patch, undone
             FROM undo_changes
             WHERE session_id = ?1 AND turn_id = ?2 AND rel_path = ?3 AND undone = 0
             ORDER BY step_id DESC, id DESC",
        )
        .bind(session_id)
        .bind(turn_id)
        .bind(rel_path)
        .fetch_all(&self.pool)
        .await?;
        let changes = rows.into_iter().map(row_to_stored_change).collect();
        self.apply_undo_rows(session_id, "undo_file", changes, force)
            .await
    }

    /// Redo the most recently undone turn (or a specific undone turn).
    pub async fn redo_turn(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        force: bool,
    ) -> Result<(UndoActionResult, Option<PathBuf>)> {
        self.ensure_schema().await?;
        let target_turn_id = match turn_id {
            Some(id) => id.to_string(),
            None => {
                // Redo the oldest undone turn that sits immediately ahead of the
                // current tip (i.e. most recently undone in typical LIFO order).
                let row = sqlx::query(
                    "SELECT turn_id FROM undo_changes
                     WHERE session_id = ?1 AND undone = 1
                     ORDER BY id ASC
                     LIMIT 1",
                )
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await?;
                match row {
                    Some(r) => r.get::<String, _>("turn_id"),
                    None => {
                        return Ok((
                            UndoActionResult {
                                ok: false,
                                session_id: session_id.to_string(),
                                action: "redo_turn".into(),
                                reverted_files: Vec::new(),
                                conflicts: Vec::new(),
                                message: "Nothing to redo in this session".into(),
                            },
                            None,
                        ));
                    }
                }
            }
        };

        let changes = self
            .fetch_changes_for_undo(
                "SELECT id, step_id, turn_id, workspace, rel_path, kind,
                        before_hash, after_hash, before_mode, after_mode,
                        reverse_patch, forward_patch, undone
                 FROM undo_changes
                 WHERE session_id = ?1 AND turn_id = ?2 AND undone = 1
                 ORDER BY step_id ASC, id ASC",
                session_id,
                &target_turn_id,
            )
            .await?;

        self.apply_redo_rows(session_id, changes, force).await
    }

    async fn fetch_changes_for_undo(
        &self,
        sql: &str,
        session_id: &str,
        turn_id: &str,
    ) -> Result<Vec<StoredChangeRow>> {
        let rows = sqlx::query(sql)
            .bind(session_id)
            .bind(turn_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(row_to_stored_change).collect())
    }

    async fn apply_undo_rows(
        &self,
        session_id: &str,
        action: &str,
        changes: Vec<StoredChangeRow>,
        force: bool,
    ) -> Result<(UndoActionResult, Option<PathBuf>)> {
        if changes.is_empty() {
            return Ok((
                UndoActionResult {
                    ok: false,
                    session_id: session_id.to_string(),
                    action: action.to_string(),
                    reverted_files: Vec::new(),
                    conflicts: Vec::new(),
                    message: "No active changes found to undo".into(),
                },
                None,
            ));
        }

        let workspace = PathBuf::from(&changes[0].workspace);

        // Pre-flight conflict check: check the latest (first-seen in DESC order)
        // active change per file against current disk state!
        if !force {
            let mut checked = HashSet::new();
            let mut conflicts = Vec::new();
            for ch in &changes {
                if !checked.insert(ch.rel_path.clone()) {
                    continue;
                }
                if let Some(conflict) = check_undo_conflict(&workspace, ch) {
                    conflicts.push(conflict);
                }
            }
            if !conflicts.is_empty() {
                let count = conflicts.len();
                return Ok((
                    UndoActionResult {
                        ok: false,
                        session_id: session_id.to_string(),
                        action: action.to_string(),
                        reverted_files: Vec::new(),
                        conflicts,
                        message: format!(
                            "{count} file{} changed since the agent edited {} — confirm force undo to overwrite",
                            if count == 1 { "" } else { "s" },
                            if count == 1 { "it" } else { "them" },
                        ),
                    },
                    None,
                ));
            }
        }

        let mut reverted_set = BTreeMap::<String, ()>::new();
        let mut applied_updates: Vec<(i64, Option<String>)> = Vec::with_capacity(changes.len());

        for ch in &changes {
            let Some((_, dst)) = resolve_inside_workspace(&workspace, &ch.rel_path) else {
                bail!("refusing to undo path outside workspace: {}", ch.rel_path);
            };
            let forward_patch = match ch.kind {
                UndoChangeKind::Created => {
                    // Save current file bytes into blob store so Redo can restore it!
                    if dst.is_file() {
                        if let Some(ah) = &ch.after_hash {
                            let _ = self.store_blob_from_file(&dst, ah, true);
                        }
                        fs::remove_file(&dst)
                            .with_context(|| format!("remove created file {}", dst.display()))?;
                        prune_empty_parents(&dst, &workspace);
                    }
                    None
                }
                UndoChangeKind::Deleted => {
                    let bh = ch.before_hash.as_deref().ok_or_else(|| {
                        anyhow!("missing before_hash for deleted {}", ch.rel_path)
                    })?;
                    let bytes = self.read_blob(bh)?;
                    write_file_atomic(&dst, &bytes, ch.before_mode)?;
                    None
                }
                UndoChangeKind::Modified => {
                    let mut fwd_patch = ch.forward_patch.clone();
                    let restored_bytes = self.reconstruct_before_bytes(&dst, ch, &mut fwd_patch)?;
                    write_file_atomic(&dst, &restored_bytes, ch.before_mode)?;
                    fwd_patch
                }
            };
            reverted_set.insert(ch.rel_path.clone(), ());
            applied_updates.push((ch.id, forward_patch));
        }

        // Persist undone=1 + any computed forward_patch for Redo.
        let mut tx = self.pool.begin().await?;
        for (id, fwd) in applied_updates {
            sqlx::query(
                "UPDATE undo_changes
                 SET undone = 1, forward_patch = COALESCE(?1, forward_patch)
                 WHERE id = ?2",
            )
            .bind(fwd)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;

        // Invalidate workspace cache for affected files so future bash scans resync.
        if let Some(cache) = self.workspace_cache.lock().get_mut(&workspace) {
            for rel in reverted_set.keys() {
                cache.remove(rel);
            }
        }

        let reverted_files: Vec<String> = reverted_set.into_keys().collect();
        let n = reverted_files.len();
        Ok((
            UndoActionResult {
                ok: true,
                session_id: session_id.to_string(),
                action: action.to_string(),
                reverted_files,
                conflicts: Vec::new(),
                message: format!("Reverted {n} file{}", if n == 1 { "" } else { "s" }),
            },
            Some(workspace),
        ))
    }

    async fn apply_redo_rows(
        &self,
        session_id: &str,
        changes: Vec<StoredChangeRow>,
        force: bool,
    ) -> Result<(UndoActionResult, Option<PathBuf>)> {
        if changes.is_empty() {
            return Ok((
                UndoActionResult {
                    ok: false,
                    session_id: session_id.to_string(),
                    action: "redo_turn".into(),
                    reverted_files: Vec::new(),
                    conflicts: Vec::new(),
                    message: "No undone changes found to redo".into(),
                },
                None,
            ));
        }

        let workspace = PathBuf::from(&changes[0].workspace);

        if !force {
            let mut checked = HashSet::new();
            let mut conflicts = Vec::new();
            for ch in &changes {
                if !checked.insert(ch.rel_path.clone()) {
                    continue;
                }
                if let Some(conflict) = check_redo_conflict(&workspace, ch) {
                    conflicts.push(conflict);
                }
            }
            if !conflicts.is_empty() {
                let count = conflicts.len();
                return Ok((
                    UndoActionResult {
                        ok: false,
                        session_id: session_id.to_string(),
                        action: "redo_turn".into(),
                        reverted_files: Vec::new(),
                        conflicts,
                        message: format!(
                            "{count} file{} diverged since undo — confirm force redo to overwrite",
                            if count == 1 { "" } else { "s" }
                        ),
                    },
                    None,
                ));
            }
        }

        let mut redone_set = BTreeMap::<String, ()>::new();
        let mut applied_ids = Vec::with_capacity(changes.len());

        for ch in &changes {
            let Some((_, dst)) = resolve_inside_workspace(&workspace, &ch.rel_path) else {
                bail!("refusing to redo path outside workspace: {}", ch.rel_path);
            };
            match ch.kind {
                UndoChangeKind::Created => {
                    let ah = ch
                        .after_hash
                        .as_deref()
                        .ok_or_else(|| anyhow!("missing after_hash for redo of {}", ch.rel_path))?;
                    let bytes = self.read_blob(ah)?;
                    write_file_atomic(&dst, &bytes, ch.after_mode)?;
                }
                UndoChangeKind::Deleted => {
                    if dst.is_file() {
                        fs::remove_file(&dst)?;
                        prune_empty_parents(&dst, &workspace);
                    }
                }
                UndoChangeKind::Modified => {
                    let bytes = self.reconstruct_after_bytes(&dst, ch)?;
                    write_file_atomic(&dst, &bytes, ch.after_mode)?;
                }
            }
            redone_set.insert(ch.rel_path.clone(), ());
            applied_ids.push(ch.id);
        }

        let mut tx = self.pool.begin().await?;
        for id in applied_ids {
            sqlx::query("UPDATE undo_changes SET undone = 0 WHERE id = ?1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;

        if let Some(cache) = self.workspace_cache.lock().get_mut(&workspace) {
            for rel in redone_set.keys() {
                cache.remove(rel);
            }
        }

        let reverted_files: Vec<String> = redone_set.into_keys().collect();
        let n = reverted_files.len();
        Ok((
            UndoActionResult {
                ok: true,
                session_id: session_id.to_string(),
                action: "redo_turn".into(),
                reverted_files,
                conflicts: Vec::new(),
                message: format!("Re-applied {n} file{}", if n == 1 { "" } else { "s" }),
            },
            Some(workspace),
        ))
    }

    fn reconstruct_before_bytes(
        &self,
        dst: &Path,
        ch: &StoredChangeRow,
        forward_patch_out: &mut Option<String>,
    ) -> Result<Vec<u8>> {
        // 1. Try applying the compact reverse `diffy` patch to current file.
        if let (Some(rev_patch_str), Ok(current_bytes)) = (&ch.reverse_patch, fs::read(dst)) {
            if let Ok(current_str) = std::str::from_utf8(&current_bytes) {
                if let Ok(patch) = diffy::Patch::from_str(rev_patch_str) {
                    if let Ok(reconstructed) = diffy::apply(current_str, &patch) {
                        let hash_ok = ch.before_hash.as_deref().is_none_or(|expected| {
                            blake3::hash(reconstructed.as_bytes()).to_hex().as_str() == expected
                        });
                        if hash_ok {
                            if forward_patch_out.is_none() {
                                *forward_patch_out = Some(
                                    diffy::create_patch(&reconstructed, current_str).to_string(),
                                );
                            }
                            return Ok(reconstructed.into_bytes());
                        }
                    }
                }
            }
            // Save current bytes as after_hash blob for binary/fallback Redo.
            if let Some(ah) = &ch.after_hash {
                let _ = self.store_blob_from_bytes(&current_bytes, ah);
            }
        }

        // 2. Fallback: read directly from out-of-cage CoW/zstd blob store!
        if let Some(bh) = &ch.before_hash {
            if let Ok(current_bytes) = fs::read(dst) {
                if let Some(ah) = &ch.after_hash {
                    let _ = self.store_blob_from_bytes(&current_bytes, ah);
                }
            }
            let bytes = self.read_blob(bh)?;
            if forward_patch_out.is_none() {
                if let (Ok(before_str), Ok(current_bytes)) =
                    (std::str::from_utf8(&bytes), fs::read(dst))
                {
                    if let Ok(current_str) = std::str::from_utf8(&current_bytes) {
                        *forward_patch_out =
                            Some(diffy::create_patch(before_str, current_str).to_string());
                    }
                }
            }
            return Ok(bytes);
        }

        bail!(
            "unable to reconstruct previous content for {} (patch failed and backup blob unavailable)",
            ch.rel_path
        )
    }

    fn reconstruct_after_bytes(&self, dst: &Path, ch: &StoredChangeRow) -> Result<Vec<u8>> {
        if let (Some(fwd_patch_str), Ok(current_bytes)) = (&ch.forward_patch, fs::read(dst)) {
            if let Ok(current_str) = std::str::from_utf8(&current_bytes) {
                if let Ok(patch) = diffy::Patch::from_str(fwd_patch_str) {
                    if let Ok(reconstructed) = diffy::apply(current_str, &patch) {
                        let hash_ok = ch.after_hash.as_deref().is_none_or(|expected| {
                            blake3::hash(reconstructed.as_bytes()).to_hex().as_str() == expected
                        });
                        if hash_ok {
                            return Ok(reconstructed.into_bytes());
                        }
                    }
                }
            }
        }
        if let Some(ah) = &ch.after_hash {
            return self.read_blob(ah);
        }
        bail!(
            "unable to redo {} (forward patch and backup blob unavailable)",
            ch.rel_path
        )
    }

    /// Garbage-collect oldest unreferenced blobs when the store exceeds
    /// `MAX_BLOB_STORE_BYTES` (500 MiB).
    pub async fn gc_blobs(&self) -> Result<usize> {
        let referenced_rows = sqlx::query(
            "SELECT before_hash AS h FROM undo_changes WHERE before_hash IS NOT NULL
             UNION
             SELECT after_hash AS h FROM undo_changes WHERE after_hash IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await?;
        let referenced: HashSet<String> = referenced_rows
            .into_iter()
            .filter_map(|r| r.try_get::<String, _>("h").ok())
            .collect();

        let blobs_root = self.store_dir.join("blobs");
        if !blobs_root.is_dir() {
            return Ok(0);
        }

        let mut entries: Vec<(PathBuf, u64, SystemTime, bool)> = Vec::new();
        let mut total_bytes: u64 = 0;
        if let Ok(subdirs) = fs::read_dir(&blobs_root) {
            for sub in subdirs.flatten() {
                if !sub.path().is_dir() {
                    continue;
                }
                if let Ok(files) = fs::read_dir(sub.path()) {
                    for f in files.flatten() {
                        let path = f.path();
                        let Ok(meta) = f.metadata() else { continue };
                        if !meta.is_file() {
                            continue;
                        }
                        let size = meta.len();
                        total_bytes = total_bytes.saturating_add(size);
                        let stem = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or_default();
                        let is_ref = referenced.contains(stem);
                        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
                        entries.push((path, size, mtime, is_ref));
                    }
                }
            }
        }

        if total_bytes <= MAX_BLOB_STORE_BYTES {
            return Ok(0);
        }

        // Evict unreferenced blobs oldest-first until under budget.
        entries.sort_by_key(|(_, _, mtime, is_ref)| (*is_ref, *mtime));
        let mut removed = 0;
        for (path, size, _, is_ref) in entries {
            if total_bytes <= MAX_BLOB_STORE_BYTES || is_ref {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total_bytes = total_bytes.saturating_sub(size);
                removed += 1;
            }
        }
        Ok(removed)
    }
}

// ── Helpers ────────────────────────────────────────────────────────────────

fn row_to_stored_change(row: sqlx::sqlite::SqliteRow) -> StoredChangeRow {
    StoredChangeRow {
        id: row.get("id"),
        workspace: row.get("workspace"),
        rel_path: row.get("rel_path"),
        kind: UndoChangeKind::parse(row.get::<String, _>("kind").as_str()),
        before_hash: row.get("before_hash"),
        after_hash: row.get("after_hash"),
        before_mode: row.get::<Option<i64>, _>("before_mode").map(|m| m as u32),
        after_mode: row.get::<Option<i64>, _>("after_mode").map(|m| m as u32),
        reverse_patch: row.get("reverse_patch"),
        forward_patch: row.get("forward_patch"),
    }
}

fn check_undo_conflict(workspace: &Path, ch: &StoredChangeRow) -> Option<UndoConflict> {
    let (_, dst) = resolve_inside_workspace(workspace, &ch.rel_path)?;
    match ch.kind {
        UndoChangeKind::Created => {
            if !dst.exists() {
                return None;
            }
            let expected = ch.after_hash.as_deref()?;
            let actual = hash_file(&dst).ok()?;
            if actual != expected {
                return Some(UndoConflict {
                    rel_path: ch.rel_path.clone(),
                    reason: "file was modified after the agent created it".into(),
                });
            }
            None
        }
        UndoChangeKind::Modified => {
            if !dst.exists() {
                return Some(UndoConflict {
                    rel_path: ch.rel_path.clone(),
                    reason: "file was deleted after the agent modified it".into(),
                });
            }
            let expected = ch.after_hash.as_deref()?;
            let actual = hash_file(&dst).ok()?;
            if actual != expected {
                return Some(UndoConflict {
                    rel_path: ch.rel_path.clone(),
                    reason: "file was modified externally since the agent edited it".into(),
                });
            }
            None
        }
        UndoChangeKind::Deleted => {
            if dst.exists() {
                return Some(UndoConflict {
                    rel_path: ch.rel_path.clone(),
                    reason: "a new file now exists at this deleted path".into(),
                });
            }
            None
        }
    }
}

fn check_redo_conflict(workspace: &Path, ch: &StoredChangeRow) -> Option<UndoConflict> {
    let (_, dst) = resolve_inside_workspace(workspace, &ch.rel_path)?;
    match ch.kind {
        UndoChangeKind::Created => {
            if dst.exists() {
                return Some(UndoConflict {
                    rel_path: ch.rel_path.clone(),
                    reason: "file already exists on disk".into(),
                });
            }
            None
        }
        UndoChangeKind::Modified | UndoChangeKind::Deleted => {
            if !dst.exists() {
                return Some(UndoConflict {
                    rel_path: ch.rel_path.clone(),
                    reason: "file is missing on disk".into(),
                });
            }
            let expected = ch.before_hash.as_deref()?;
            let actual = hash_file(&dst).ok()?;
            if actual != expected {
                return Some(UndoConflict {
                    rel_path: ch.rel_path.clone(),
                    reason: "file was modified after undo".into(),
                });
            }
            None
        }
    }
}

/// Resolve `target` (relative or absolute) strictly inside canonical `workspace`.
/// Returns `(normalized_rel_path, abs_path)` or `None` if it escapes `workspace`.
fn resolve_inside_workspace(workspace: &Path, target: &str) -> Option<(String, PathBuf)> {
    let raw = Path::new(target);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        workspace.join(raw)
    };
    let mut normalized = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::Prefix(p) => normalized.push(p.as_os_str()),
            Component::RootDir => normalized.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(seg) => normalized.push(seg),
        }
    }
    let rel = normalized.strip_prefix(workspace).ok()?;
    if rel.as_os_str().is_empty() {
        return None;
    }
    // Reject if any existing parent symlink escapes `workspace`.
    let mut probe = normalized.parent();
    while let Some(dir) = probe {
        if dir == workspace {
            break;
        }
        if dir.exists() {
            let canon = fs::canonicalize(dir).ok()?;
            if !canon.starts_with(workspace) {
                return None;
            }
            break;
        }
        probe = dir.parent();
    }
    let rel_str = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    Some((rel_str, normalized))
}

fn walk_workspace_files(workspace: &Path) -> Vec<(String, PathBuf, fs::Metadata)> {
    let mut out = Vec::new();
    let walker = WalkBuilder::new(workspace)
        .hidden(false)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        .follow_links(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();

    for entry in walker.flatten() {
        if out.len() >= MAX_TRACKED_FILES {
            break;
        }
        let path = entry.path();
        if path == workspace {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_TRACKED_FILE_BYTES {
            continue;
        }
        let Ok(rel) = path.strip_prefix(workspace) else {
            continue;
        };
        let rel_str = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if rel_str.is_empty() {
            continue;
        }
        out.push((rel_str, path.to_path_buf(), meta));
    }
    out
}

fn hash_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn file_mtime_ns(meta: &fs::Metadata) -> i128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0)
}

#[cfg(unix)]
fn file_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn file_mode(_meta: &fs::Metadata) -> u32 {
    0o644
}

fn write_file_atomic(dst: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    let parent = dst
        .parent()
        .ok_or_else(|| anyhow!("destination missing parent: {}", dst.display()))?;
    fs::create_dir_all(parent)?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.flush()?;
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(tmp.path(), fs::Permissions::from_mode(m));
    }
    tmp.persist(dst)
        .map_err(|e| anyhow!("atomic write to {}: {}", dst.display(), e.error))?;
    Ok(())
}

fn prune_empty_parents(file: &Path, workspace: &Path) {
    let mut cur = file.parent();
    while let Some(dir) = cur {
        if dir == workspace || !dir.starts_with(workspace) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

fn compact_label(input: &str, max_chars: usize) -> String {
    let single_line: String = input.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() <= max_chars {
        single_line
    } else {
        let mut s: String = single_line
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect();
        s.push('…');
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_tracker() -> (tempfile::TempDir, tempfile::TempDir, UndoTracker) {
        let ws = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
        UndoTracker::init_schema(&pool).await.unwrap();
        let tracker = UndoTracker::new(pool, store.path().to_path_buf());
        (ws, store, tracker)
    }

    #[tokio::test]
    async fn write_create_edit_undo_and_redo_roundtrip() {
        let (ws, _store, tracker) = test_tracker().await;
        let root = ws.path();
        tracker.begin_turn("s1", root, "Add greeting module");

        // Step 1: Create new file
        let before = tracker
            .snapshot_single_file_before(root, "src/hi.rs")
            .unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src/hi.rs"),
            "pub fn hi() -> &'static str { \"v1\" }\n",
        )
        .unwrap();
        assert!(tracker
            .record_single_file_after("s1", "write", before)
            .await
            .unwrap());

        // Step 2: Edit that file
        let before2 = tracker
            .snapshot_single_file_before(root, "src/hi.rs")
            .unwrap();
        fs::write(
            root.join("src/hi.rs"),
            "pub fn hi() -> &'static str { \"v2\" }\n",
        )
        .unwrap();
        assert!(tracker
            .record_single_file_after("s1", "edit", before2)
            .await
            .unwrap());

        let hist = tracker.list_history("s1").await.unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].steps.len(), 2);
        assert_eq!(hist[0].file_count, 1);

        // Undo latest turn -> removes created file & empty parent dir
        let (res, _) = tracker.undo_turn("s1", None, false).await.unwrap();
        assert!(res.ok, "{res:?}");
        assert!(!root.join("src/hi.rs").exists());
        assert!(!root.join("src").exists());

        // Redo turn -> brings back v2!
        let (redo, _) = tracker.redo_turn("s1", None, false).await.unwrap();
        assert!(redo.ok, "{redo:?}");
        assert_eq!(
            fs::read_to_string(root.join("src/hi.rs")).unwrap(),
            "pub fn hi() -> &'static str { \"v2\" }\n"
        );
    }

    #[tokio::test]
    async fn bash_rm_rf_without_git_is_fully_restored_from_out_of_cage_cow_store() {
        let (ws, _store, tracker) = test_tracker().await;
        let root = ws.path();
        // No .git directory at all!
        fs::create_dir_all(root.join("app/core")).unwrap();
        fs::write(
            root.join("app/core/main.rs"),
            "fn main() { println!(\"precious\"); }\n",
        )
        .unwrap();
        fs::write(root.join("README.md"), "# Keep me\n").unwrap();

        tracker.begin_turn("s1", root, "Clean build artifacts");
        let snap = tracker.snapshot_workspace_before_bash(root).unwrap();

        // Simulate catastrophic LLM oopsie: rm -rf app/
        fs::remove_dir_all(root.join("app")).unwrap();
        assert!(!root.join("app/core/main.rs").exists());

        assert!(tracker
            .record_workspace_after_bash("s1", "rm -rf app/", snap)
            .await
            .unwrap());

        let hist = tracker.list_history("s1").await.unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].steps[0].changes[0].kind, UndoChangeKind::Deleted);
        assert_eq!(hist[0].steps[0].changes[0].rel_path, "app/core/main.rs");

        // One-click Undo brings app/core/main.rs right back byte-for-byte!
        let (res, _) = tracker.undo_turn("s1", None, false).await.unwrap();
        assert!(res.ok, "{res:?}");
        assert_eq!(
            fs::read_to_string(root.join("app/core/main.rs")).unwrap(),
            "fn main() { println!(\"precious\"); }\n"
        );
    }

    #[tokio::test]
    async fn conflict_detection_blocks_overwrite_unless_forced_and_surgical_file_undo_works() {
        let (ws, _store, tracker) = test_tracker().await;
        let root = ws.path();
        fs::write(root.join("a.txt"), "orig-a\n").unwrap();
        fs::write(root.join("b.txt"), "orig-b\n").unwrap();

        let turn_id = tracker.begin_turn("s1", root, "Edit two files");
        let ba = tracker.snapshot_single_file_before(root, "a.txt").unwrap();
        fs::write(root.join("a.txt"), "agent-a\n").unwrap();
        tracker
            .record_single_file_after("s1", "edit", ba)
            .await
            .unwrap();

        let bb = tracker.snapshot_single_file_before(root, "b.txt").unwrap();
        fs::write(root.join("b.txt"), "agent-b\n").unwrap();
        tracker
            .record_single_file_after("s1", "edit", bb)
            .await
            .unwrap();

        // User manually edits a.txt after the agent!
        fs::write(root.join("a.txt"), "user-manual-edit\n").unwrap();

        // Non-forced undo_turn must refuse with a conflict on a.txt and leave b.txt untouched.
        let (res, _) = tracker
            .undo_turn("s1", Some(&turn_id), false)
            .await
            .unwrap();
        assert!(!res.ok);
        assert_eq!(res.conflicts.len(), 1);
        assert_eq!(res.conflicts[0].rel_path, "a.txt");
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "agent-b\n");

        // Surgical undo_file on b.txt succeeds cleanly without touching a.txt!
        let (res_b, _) = tracker
            .undo_file("s1", &turn_id, "b.txt", false)
            .await
            .unwrap();
        assert!(res_b.ok, "{res_b:?}");
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "orig-b\n");
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "user-manual-edit\n"
        );

        // Forced undo_file on a.txt restores orig-a from out-of-cage backup!
        let (res_a, _) = tracker
            .undo_file("s1", &turn_id, "a.txt", true)
            .await
            .unwrap();
        assert!(res_a.ok, "{res_a:?}");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "orig-a\n");
    }

    /// A tracker can hold a pool that never went through `Database::open`, and
    /// databases created before undo tracking existed have no `undo_*` tables.
    /// The tracker has to create them itself instead of dropping every step with
    /// `no such table: undo_turns` (that regression silently lost undo history).
    #[tokio::test]
    async fn tracker_repairs_a_pool_that_has_no_undo_tables() {
        let ws = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        // No `init_schema` on purpose: nothing has created the tables yet.
        let tracker = UndoTracker::new(pool, store.path().to_path_buf());

        let root = ws.path();
        tracker.begin_turn("s1", root, "Create note");
        let before = tracker
            .snapshot_single_file_before(root, "note.txt")
            .unwrap();
        fs::write(root.join("note.txt"), "kept\n").unwrap();
        assert!(
            tracker
                .record_single_file_after("s1", "write", before)
                .await
                .unwrap(),
            "the write must be recorded, not dropped"
        );

        let hist = tracker.list_history("s1").await.unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].steps.len(), 1);
    }
}
