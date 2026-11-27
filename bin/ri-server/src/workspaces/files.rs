//! Workspace files (plan §5.1 "its files", §5.5 document pipeline).
//!
//! Files live as real directories on the server disk
//! (`~/.ri/workspaces/<id>/shared/…`); the `workspace_files` table mirrors
//! metadata and the FTS index carries extracted text for unified search.

use base64::Engine;
use ri_sdk::protocol::workspace::WorkspaceFileData;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum WorkspacePathError {
    #[error("path must be workspace-relative")]
    NotRelative,
    #[error("path contains an unsafe component")]
    UnsafeComponent,
    #[error("path contains a control character")]
    ControlCharacter,
    #[error("path escapes the workspace")]
    OutsideWorkspace,
    #[error("workspace root is unavailable: {0}")]
    Root(#[from] std::io::Error),
}

/// Resolve a workspace-relative path without normalizing unsafe input into a
/// different apparent path. Existing targets and symlink parents are checked
/// against the canonical workspace root; new targets validate their nearest
/// existing parent before appending safe components.
pub fn resolve_workspace_path(root: &Path, relative: &str) -> Result<PathBuf, WorkspacePathError> {
    if relative.is_empty() || relative.contains('\0') {
        return Err(WorkspacePathError::UnsafeComponent);
    }
    if relative.chars().any(|c| c.is_control()) {
        return Err(WorkspacePathError::ControlCharacter);
    }

    let input = Path::new(relative);
    if input.is_absolute() {
        return Err(WorkspacePathError::NotRelative);
    }
    let mut safe = PathBuf::new();
    for component in input.components() {
        match component {
            Component::Normal(part) => safe.push(part),
            Component::CurDir => return Err(WorkspacePathError::UnsafeComponent),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(WorkspacePathError::UnsafeComponent)
            }
        }
    }
    if safe.as_os_str().is_empty() {
        return Err(WorkspacePathError::UnsafeComponent);
    }

    let canonical_root = std::fs::canonicalize(root)?;
    let candidate = canonical_root.join(safe);
    let mut existing = candidate.as_path();
    while !existing.exists() {
        existing = existing
            .parent()
            .ok_or(WorkspacePathError::OutsideWorkspace)?;
    }
    let canonical_existing = std::fs::canonicalize(existing)?;
    if !canonical_existing.starts_with(&canonical_root) {
        return Err(WorkspacePathError::OutsideWorkspace);
    }
    if candidate.exists() && !candidate.is_symlink() {
        let canonical_target = std::fs::canonicalize(&candidate)?;
        if !canonical_target.starts_with(&canonical_root) {
            return Err(WorkspacePathError::OutsideWorkspace);
        }
    }
    Ok(candidate)
}

#[derive(Clone)]
pub struct WorkspaceFileRepository {
    pub(crate) pool: sqlx::SqlitePool,
    pub(crate) base_dir: PathBuf,
}

impl WorkspaceFileRepository {
    /// Resolve the on-disk workspace root, mirroring
    /// `ContextService::path_for`: prefer the registered `root_dir`
    /// (directory = workspace identity) and fall back to the legacy
    /// `base_dir/<id>/` layout only when `root_dir` is empty/missing.
    ///
    /// DB failures are propagated (never silently fall back to a different
    /// managed path): a failed `root_dir` lookup must not redirect file
    /// operations to `base_dir/<id>/`.
    async fn workspace_root_for(&self, workspace_id: &str) -> Result<PathBuf, sqlx::Error> {
        let root_dir: Option<String> =
            sqlx::query_scalar("SELECT root_dir FROM workspaces WHERE id = ?")
                .bind(workspace_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(match root_dir {
            Some(root) if !root.trim().is_empty() => PathBuf::from(root),
            _ => super::workspace_dir(&self.base_dir, workspace_id),
        })
    }

    /// Canonicalized root for `strip_prefix` / trash placement. Falls back
    /// to the raw path when the root is missing (list returns empty; upload
    /// creates the root first so this succeeds there).
    fn canonical_root(raw_root: &Path) -> PathBuf {
        std::fs::canonicalize(raw_root).unwrap_or_else(|_| raw_root.to_path_buf())
    }

    /// Resolve a relative path against an already-resolved root (single DB
    /// lookup per operation — callers must reuse the same `raw_root` for
    /// containment and mutation so the root cannot change in between).
    fn resolve_in_root(root: &Path, relative: &str) -> Option<PathBuf> {
        resolve_workspace_path(root, relative).ok()
    }

    /// List files under a relative dir (default: root). Recursive walk.
    pub async fn list(
        &self,
        workspace_id: &str,
        relative: Option<&str>,
    ) -> Result<Vec<WorkspaceFileData>, sqlx::Error> {
        let raw_root = self.workspace_root_for(workspace_id).await?;
        let canon_root = Self::canonical_root(&raw_root);
        let base = match relative {
            Some(r) => Self::resolve_in_root(&raw_root, r).unwrap_or_default(),
            None => canon_root.clone(),
        };
        let mut files = Vec::new();
        if !base.is_dir() {
            return Ok(files);
        }
        let mut stack = vec![base];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    // The .trash dir is hidden from listings (§6.11).
                    if entry.file_name() == ".trash" {
                        continue;
                    }
                    stack.push(path);
                } else if let Ok(rel) = path.strip_prefix(&canon_root) {
                    let meta = path.metadata().ok();
                    files.push(WorkspaceFileData {
                        path: rel.to_string_lossy().to_string(),
                        name: entry.file_name().to_string_lossy().to_string(),
                        size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                        mime: mime_guess::from_path(&path)
                            .first_or_octet_stream()
                            .to_string(),
                        updated_at: meta
                            .as_ref()
                            .and_then(|m| m.modified().ok())
                            .map(|t| {
                                let d: chrono::DateTime<chrono::Utc> = t.into();
                                d.to_rfc3339()
                            })
                            .unwrap_or_else(|| chrono::Utc::now().to_rfc3339()),
                    });
                }
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    /// Write an uploaded document into the workspace dir, extract text and
    /// index it in FTS. Returns the file metadata.
    pub async fn upload(
        &self,
        workspace_id: &str,
        relative_dir: Option<&str>,
        name: &str,
        data_b64: &str,
    ) -> Result<WorkspaceFileData, WorkspaceFileError> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data_b64)
            .map_err(|e| WorkspaceFileError::Decode(e.to_string()))?;

        let dir_rel = relative_dir.unwrap_or("shared");
        // Ensure the workspace root exists before resolving: a missing
        // managed `base_dir/<id>/` dir (or a removed registered root) must
        // not surface as "escapes the workspace". Traversal/symlink checks
        // still run inside `resolve_workspace_path` on the canonical root.
        // Single DB lookup: `raw_root` is reused for containment and mutation.
        let raw_root = self
            .workspace_root_for(workspace_id)
            .await
            .map_err(WorkspaceFileError::Db)?;
        std::fs::create_dir_all(&raw_root).map_err(WorkspaceFileError::Io)?;
        let dir = resolve_workspace_path(&raw_root, dir_rel).map_err(|_| {
            WorkspaceFileError::Path("target directory escapes the workspace".into())
        })?;
        std::fs::create_dir_all(&dir).map_err(WorkspaceFileError::Io)?;
        let safe_name = sanitize_name(name);
        let target = dir.join(&safe_name);
        std::fs::write(&target, &bytes).map_err(WorkspaceFileError::Io)?;

        // The relative path is the directory we already checked plus the
        // sanitized name. `strip_prefix` against a canonical root fails when
        // the written path and the root disagree (symlink, /var vs
        // /private/var), which used to fail the upload after the bytes were
        // already on disk.
        let rel_str = format!("{dir_rel}/{safe_name}");
        let size = bytes.len() as u64;
        let mime = mime_guess::from_path(&target)
            .first_or_octet_stream()
            .to_string();
        let updated_at = chrono::Utc::now().to_rfc3339();

        // Extract text (PDF/DOCX/OCR) and index into FTS.
        let text = super::documents::extract_text(&target);
        // Capture the image body once, at upload: the client already handed
        // it to us as base64, so this costs no extra read, and every later
        // prompt turn can take the payload straight from here instead of
        // re-reading and re-encoding the file (see `resolve_attachments`).
        // Non-images stay NULL — we never store a base64 copy of documents.
        let stored_b64: Option<&str> = mime.starts_with("image/").then_some(data_b64);
        sqlx::query(
            "INSERT INTO workspace_files (workspace_id, path, name, size, mime, updated_at, data_b64)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(workspace_id, path) DO UPDATE SET
               size = excluded.size, mime = excluded.mime,
               updated_at = excluded.updated_at,
               data_b64 = COALESCE(excluded.data_b64, workspace_files.data_b64)",
        )
        .bind(workspace_id)
        .bind(&rel_str)
        .bind(&safe_name)
        .bind(size as i64)
        .bind(&mime)
        .bind(&updated_at)
        .bind(stored_b64)
        .execute(&self.pool)
        .await
        .map_err(WorkspaceFileError::Db)?;

        let indexed_text = if text.trim().is_empty() {
            format!("{} (no extractable text)", safe_name)
        } else {
            text
        };
        // SQLite rejects NUL in a TEXT column. A text file can contain one,
        // and that used to fail the upload after the file was already saved.
        let indexed_text = indexed_text.replace('\0', "");
        if let Err(error) = (super::SearchRepository {
            pool: self.pool.clone(),
            read_pool: self.pool.clone(),
        })
        .index_file(
            workspace_id,
            &rel_str,
            &safe_name,
            &indexed_text,
            &updated_at,
        )
        .await
        {
            log::warn!("saved {rel_str} but search indexing failed: {error}");
        }

        Ok(WorkspaceFileData {
            path: rel_str,
            name: safe_name,
            size,
            mime,
            updated_at,
        })
    }

    /// Delete a file (moves it to `.trash/` — reversible, plan §6.11).
    /// The FTS row is removed so search stops showing it; the metadata row
    /// is kept with a `.trash/` path so restore can find it.
    pub async fn delete(
        &self,
        workspace_id: &str,
        relative: &str,
    ) -> Result<(), WorkspaceFileError> {
        let raw_root = self
            .workspace_root_for(workspace_id)
            .await
            .map_err(WorkspaceFileError::Db)?;
        let canon_root = Self::canonical_root(&raw_root);
        let target = Self::resolve_in_root(&raw_root, relative)
            .ok_or_else(|| WorkspaceFileError::Path("path escapes the workspace".into()))?;
        if target.is_file() {
            let trash = canon_root.join(".trash");
            let stamp = chrono::Utc::now().format("%Y%m%d%H%M%S");
            // Keep the ORIGINAL relative path in the trash name so restore
            // can move the file back exactly: .trash/<relative>.<stamp>
            let dest = trash.join(format!("{relative}.{stamp}"));
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(WorkspaceFileError::Io)?;
            }
            std::fs::rename(&target, &dest).map_err(WorkspaceFileError::Io)?;
            // Keep the metadata row pointing at the trash path.
            sqlx::query("UPDATE workspace_files SET path = ?, updated_at = datetime('now') WHERE workspace_id = ? AND path = ?")
                .bind(dest.strip_prefix(&canon_root).map_err(|e| WorkspaceFileError::Path(e.to_string()))?.to_string_lossy().to_string())
                .bind(workspace_id)
                .bind(relative)
                .execute(&self.pool)
                .await
                .map_err(WorkspaceFileError::Db)?;
        } else {
            sqlx::query("DELETE FROM workspace_files WHERE workspace_id = ? AND path = ?")
                .bind(workspace_id)
                .bind(relative)
                .execute(&self.pool)
                .await
                .map_err(WorkspaceFileError::Db)?;
        }
        sqlx::query("DELETE FROM workspace_fts WHERE kind = 'file' AND ref_id = ?")
            .bind(relative)
            .execute(&self.pool)
            .await
            .map_err(WorkspaceFileError::Db)?;
        Ok(())
    }

    /// Restore a trashed file to its original location (plan §6.11).
    /// `relative` is the ORIGINAL workspace-relative path; the newest
    /// matching `.trash/` entry is moved back and re-indexed.
    pub async fn restore(
        &self,
        workspace_id: &str,
        relative: &str,
    ) -> Result<Option<WorkspaceFileData>, WorkspaceFileError> {
        let raw_root = self
            .workspace_root_for(workspace_id)
            .await
            .map_err(WorkspaceFileError::Db)?;
        let canon_root = Self::canonical_root(&raw_root);
        let trash = canon_root.join(".trash");
        let name = std::path::Path::new(relative)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(relative);
        // Newest matching trash entry wins: exact original-path prefix
        // first, then base-name prefix (so callers can restore by name).
        let mut exact: Vec<(String, std::path::PathBuf)> = Vec::new();
        let mut by_name: Vec<(String, std::path::PathBuf)> = Vec::new();
        let mut stack = vec![trash.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                } else if let Some(rel) = p
                    .strip_prefix(&trash)
                    .ok()
                    .and_then(|rel| rel.to_str())
                    .map(|rel| rel.to_string())
                {
                    if rel.starts_with(&format!("{relative}.")) {
                        exact.push((rel, p));
                    } else if rel
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .starts_with(&format!("{name}."))
                    {
                        by_name.push((rel, p));
                    }
                }
            }
        }
        let mut candidates = if exact.is_empty() { by_name } else { exact };
        candidates.sort_by(|a, b| a.0.cmp(&b.0));
        let Some((trash_rel, trashed)) = candidates.last() else {
            return Ok(None);
        };
        // Derive the original relative path: strip the trailing .<stamp>.
        let original_rel = trash_rel
            .rsplit_once('.')
            .map(|(orig, _stamp)| orig.to_string())
            .unwrap_or_else(|| relative.to_string());
        let dest = Self::resolve_in_root(&raw_root, &original_rel)
            .ok_or_else(|| WorkspaceFileError::Path("path escapes the workspace".into()))?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(WorkspaceFileError::Io)?;
        }
        std::fs::rename(trashed, &dest).map_err(WorkspaceFileError::Io)?;

        let size = dest.metadata().map(|m| m.len()).unwrap_or(0);
        let mime = mime_guess::from_path(&dest)
            .first_or_octet_stream()
            .to_string();
        let updated_at = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO workspace_files (workspace_id, path, name, size, mime, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(workspace_id, path) DO UPDATE SET
               size = excluded.size, mime = excluded.mime, updated_at = excluded.updated_at",
        )
        .bind(workspace_id)
        .bind(&original_rel)
        .bind(name)
        .bind(size as i64)
        .bind(&mime)
        .bind(&updated_at)
        .execute(&self.pool)
        .await
        .map_err(WorkspaceFileError::Db)?;

        let text = super::documents::extract_text(&dest);
        let indexed = if text.trim().is_empty() {
            format!("{name} (no extractable text)")
        } else {
            text
        };
        super::SearchRepository {
            pool: self.pool.clone(),
            read_pool: self.pool.clone(),
        }
        .index_file(workspace_id, &original_rel, name, &indexed, &updated_at)
        .await
        .map_err(WorkspaceFileError::Db)?;

        Ok(Some(WorkspaceFileData {
            path: original_rel,
            name: name.to_string(),
            size,
            mime,
            updated_at,
        }))
    }
}

/// Keep upload names filesystem-safe (no slashes, no dot-dot).
fn sanitize_name(name: &str) -> String {
    let base = name
        .rsplit('/')
        .next()
        .unwrap_or("file")
        .chars()
        .filter(|c| !c.is_control() && *c != '\\' && *c != ':')
        .take(120)
        .collect::<String>();
    if base.is_empty() || base == "." || base == ".." {
        "file".to_string()
    } else {
        base
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceFileError {
    #[error("base64 decode failed: {0}")]
    Decode(String),
    #[error("path error: {0}")]
    Path(String),
    #[error("io error: {0}")]
    Io(std::io::Error),
    #[error("db error: {0}")]
    Db(sqlx::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::tests::test_store;

    #[tokio::test]
    async fn upload_list_delete_roundtrip() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Files", None, None)
            .await
            .unwrap();
        let repo = WorkspaceFileRepository {
            pool: store.db.clone(),
            base_dir: store.base_dir.clone(),
        };

        let data = "hello world contents".as_bytes();
        let b64 = base64::engine::general_purpose::STANDARD.encode(data);
        let file = repo.upload(&ws.id, None, "note.txt", &b64).await.unwrap();
        assert!(file.path.starts_with("shared/"));
        assert_eq!(file.name, "note.txt");

        let list = repo.list(&ws.id, None).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].path, file.path);

        // Text was indexed for search.
        let hits = store.search().query("hello world", None).await.unwrap();
        assert!(hits
            .iter()
            .any(|h| h.kind == "file" && h.title == "note.txt"));

        repo.delete(&ws.id, &file.path).await.unwrap();
        assert!(repo.list(&ws.id, None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn delete_moves_to_trash_and_restore_returns_it() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Trash", None, None)
            .await
            .unwrap();
        let repo = WorkspaceFileRepository {
            pool: store.db.clone(),
            base_dir: store.base_dir.clone(),
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"precious bytes");
        repo.upload(&ws.id, None, "keep.txt", &b64).await.unwrap();

        // Delete → gone from the listing, present in .trash, not searchable.
        repo.delete(&ws.id, "shared/keep.txt").await.unwrap();
        let list = repo.list(&ws.id, None).await.unwrap();
        assert!(
            !list.iter().any(|f| f.path == "shared/keep.txt"),
            "deleted file must leave the listing"
        );
        assert!(
            store
                .search()
                .query("precious", None)
                .await
                .unwrap()
                .is_empty(),
            "deleted file must leave search"
        );
        let trash = store.base_dir.join(&ws.id).join(".trash");
        assert_eq!(
            std::fs::read_dir(&trash).unwrap().count(),
            1,
            "file must move to .trash"
        );

        // Restore → back in the listing and searchable again.
        let restored = repo
            .restore(&ws.id, "shared/keep.txt")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored.path, "shared/keep.txt");
        let list = repo.list(&ws.id, None).await.unwrap();
        assert!(list.iter().any(|f| f.path == "shared/keep.txt"));
        assert!(
            store
                .search()
                .query("precious", None)
                .await
                .unwrap()
                .iter()
                .any(|h| h.kind == "file"),
            "restored file must be searchable again"
        );
    }

    #[tokio::test]
    async fn upload_rejects_path_escape() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Locked", None, None)
            .await
            .unwrap();
        let repo = WorkspaceFileRepository {
            pool: store.db.clone(),
            base_dir: store.base_dir.clone(),
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"x");
        let err = repo
            .upload(&ws.id, Some("../../etc"), "evil.txt", &b64)
            .await
            .unwrap_err();
        assert!(matches!(err, WorkspaceFileError::Path(_)));
    }

    #[tokio::test]
    async fn upload_keeps_a_text_file_that_contains_a_nul() {
        let (store, _dir) = test_store().await;
        let ws = store.workspaces().create("Nul", None, None).await.unwrap();
        let repo = WorkspaceFileRepository {
            pool: store.db.clone(),
            base_dir: store.base_dir.clone(),
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"hello\0world");
        let file = repo
            .upload(&ws.id, None, "note.txt", &b64)
            .await
            .expect("a NUL in the text must not fail the upload");
        assert_eq!(file.path, "shared/note.txt");
    }

    #[test]
    fn sanitize_names() {
        assert_eq!(sanitize_name("a/b/c.txt"), "c.txt");
        assert_eq!(sanitize_name("../evil"), "evil");
        assert_eq!(sanitize_name(".."), "file");
        assert_eq!(sanitize_name(""), "file");
    }

    #[test]
    fn resolver_rejects_traversal_absolute_and_control_input() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            resolve_workspace_path(root.path(), "../escape"),
            Err(WorkspacePathError::UnsafeComponent)
        ));
        assert!(matches!(
            resolve_workspace_path(root.path(), "/etc/passwd"),
            Err(WorkspacePathError::NotRelative)
        ));
        assert!(matches!(
            resolve_workspace_path(root.path(), "safe\nname"),
            Err(WorkspacePathError::ControlCharacter)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn resolver_rejects_symlink_escape() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();
        assert!(matches!(
            resolve_workspace_path(root.path(), "link/secret.txt"),
            Err(WorkspacePathError::OutsideWorkspace)
        ));
    }

    /// Regression: a missing managed `base_dir/<id>/` dir must not surface
    /// as "target directory escapes the workspace". This is the live
    /// Electron failure: `upload_workspace_file` with a folder workspace,
    /// `path: null` (→ default `shared/`), filename + base64.
    #[tokio::test]
    async fn upload_recreates_missing_managed_dir() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Ephemeral", None, None)
            .await
            .unwrap();
        let repo = WorkspaceFileRepository {
            pool: store.db.clone(),
            base_dir: store.base_dir.clone(),
        };

        // Simulate the live gateway state: managed dir was never seeded or
        // was removed on disk (both folder workspaces list empty).
        let managed = store.base_dir.join(&ws.id);
        if managed.exists() {
            std::fs::remove_dir_all(&managed).unwrap();
        }
        assert!(
            !managed.exists(),
            "precondition: managed workspace dir is missing"
        );

        // Exact Electron envelope shape: path None, filename, base64 bytes.
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"live bytes");
        let file = repo
            .upload(&ws.id, None, "note.txt", &b64)
            .await
            .expect("upload with missing managed dir must succeed, not escape");
        assert_eq!(file.path, "shared/note.txt");
        assert!(managed.join("shared").join("note.txt").is_file());

        let list = repo.list(&ws.id, None).await.unwrap();
        assert!(list.iter().any(|f| f.path == "shared/note.txt"));
    }

    /// Regression: registered folder workspaces must store files under
    /// `root_dir`, not the legacy `base_dir/<id>/` tree. Covers the Electron
    /// `upload_workspace_file` with `path: null` against a registered root.
    #[tokio::test]
    async fn upload_to_registered_root_uses_registered_dir() {
        let (store, dir) = test_store().await;
        let ws_dir = dir.path().join("folder-ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = store
            .workspaces()
            .create_at_path(ws_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        let repo = WorkspaceFileRepository {
            pool: store.db.clone(),
            base_dir: store.base_dir.clone(),
        };

        // Electron's exact op: path null → default `shared/`.
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"registered bytes");
        let file = repo
            .upload(&ws.id, None, "note.txt", &b64)
            .await
            .expect("upload to registered root with path null must succeed");
        assert_eq!(file.path, "shared/note.txt");
        assert!(
            ws_dir.join("shared").join("note.txt").is_file(),
            "file must land under the registered root_dir"
        );

        // Must NOT land under the legacy managed tree.
        let legacy = store.base_dir.join(&ws.id);
        assert!(
            !legacy.join("shared").join("note.txt").exists(),
            "registered upload must not write to base_dir/<id>/"
        );

        // Listing + explicit subdir uploads also resolve under root_dir.
        let list = repo.list(&ws.id, None).await.unwrap();
        assert!(list.iter().any(|f| f.path == "shared/note.txt"));

        let second = repo
            .upload(&ws.id, Some("docs"), "a.txt", &b64)
            .await
            .unwrap();
        assert_eq!(second.path, "docs/a.txt");
        assert!(ws_dir.join("docs").join("a.txt").is_file());
    }

    /// Regression: a `root_dir` lookup failure must propagate instead of
    /// silently falling back to `base_dir/<id>/` (which would redirect file
    /// operations to a different workspace path).
    #[tokio::test]
    async fn root_db_failure_does_not_fallback_to_managed_path() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Fragile", None, None)
            .await
            .unwrap();
        let repo = WorkspaceFileRepository {
            pool: store.db.clone(),
            base_dir: store.base_dir.clone(),
        };
        let managed = store.base_dir.join(&ws.id);
        if managed.exists() {
            std::fs::remove_dir_all(&managed).unwrap();
        }

        // Break the root lookup: subsequent `SELECT root_dir` must fail.
        sqlx::query("DROP TABLE workspaces")
            .execute(&store.db)
            .await
            .unwrap();

        // list (sqlx::Error) must propagate, not return empty via fallback.
        assert!(
            repo.list(&ws.id, None).await.is_err(),
            "list must propagate the root_dir DB failure"
        );

        // upload (WorkspaceFileError::Db) must propagate, not succeed under
        // the managed fallback path.
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"nope");
        let err = repo
            .upload(&ws.id, None, "note.txt", &b64)
            .await
            .unwrap_err();
        assert!(
            matches!(err, WorkspaceFileError::Db(_)),
            "upload must surface Db, got: {err:?}"
        );
        assert!(
            !managed.join("shared").join("note.txt").exists(),
            "failed upload must not write to the managed fallback"
        );
    }
}
