use super::super::db::config::ConfigRepository;
use super::super::db::Database;
use super::super::provider_label_for_api_url;
use super::*;
use base64::Engine as _;
use ri_sdk::config::ModelConfig;

pub(crate) async fn restore_active_model_from_session(
    db: &Database,
    active_model: &mut ActiveModelState,
    model_config: &ModelConfig,
    current_session: &Option<Arc<SessionManager>>,
) {
    let configured = ActiveModelState::from_model_config(model_config);
    *active_model = configured.clone();

    if let Some(session) = current_session {
        if let Some(saved_model) = session.get_model().await {
            if let Ok(Some(provider)) =
                resolve_session_provider(db, &saved_model.provider, &saved_model.model_id).await
            {
                active_model.provider = provider.name.clone();
                active_model.model_id = saved_model.model_id.clone();
                active_model.api_url = provider.api_url.clone();
                active_model.api_key = crate::server::credentials::stored_bearer(
                    db,
                    &provider.name,
                    provider.api_key.as_deref(),
                )
                .await
                .ok()
                .flatten();
            } else if saved_model.provider == configured.provider {
                // Preserve the configured local endpoint for sessions created
                // before provider rows became authoritative.
                active_model.model_id = saved_model.model_id.clone();
            }
            // Catalog metadata is optional and scoped to the resolved
            // provider. It must not decide whether credentials are used.
            if let Some(vision) = cached_model_supports_vision_for_provider(
                db,
                &active_model.provider,
                &active_model.model_id,
            )
            .await
            {
                active_model.supports_vision = vision;
            }
        }
    }
}

/// Which model id an empty session should persist.
/// `selected` is the connection's current model; `global_default` is server_config.
pub(crate) fn empty_session_model_to_persist<'a>(
    selected: &'a str,
    global_default: &'a str,
) -> Option<&'a str> {
    let selected = selected.trim();
    if !selected.is_empty() {
        return Some(selected);
    }
    let default = global_default.trim();
    if default.is_empty() {
        None
    } else {
        Some(default)
    }
}

pub(crate) async fn apply_profile_defaults(
    db: &Database,
    session: &Arc<SessionManager>,
    active_model: &mut ActiveModelState,
    active_profile: &ActiveProfileState,
) -> anyhow::Result<()> {
    let _ = active_profile;
    if session.entry_count().await > 0 {
        return Ok(());
    }

    // Global defaults from server_config (not per-profile).
    let cfg = db.load_config().await.unwrap_or_default();
    session
        .append_thinking_level_change(cfg.model.thinking_level.as_str())
        .await?;

    // Keep a live `set_model` selection (e.g. grok) instead of overwriting
    // it with the global default on the first empty-session persist.
    let persist_id =
        empty_session_model_to_persist(&active_model.model_id, &cfg.model.model).map(str::to_owned);
    if let Some(id) = persist_id {
        // Even an unchanged model needs its configured provider and credential:
        // startup model configuration carries only the model ID, not the key.
        let _ = select_configured_model(db, active_model, &id).await;
        persist_active_model(session, active_model).await?;
    }
    Ok(())
}

pub(crate) fn uses_placeholder_local_model(model_id: &str) -> bool {
    model_id.trim().is_empty() || model_id == "local-model"
}

pub(crate) async fn hydrate_active_model_from_provider(
    api_url: &str,
    api_key: Option<&str>,
    active_model: &mut ActiveModelState,
) {
    if !uses_placeholder_local_model(&active_model.model_id) {
        return;
    }

    match fetch_available_models(api_url, api_key, active_model).await {
        Ok(models) => {
            if let Some(first_model) = models.first() {
                active_model.model_id = first_model.id.clone();
                // Hydrate supports_vision from the provider's capability report
                // when the model is auto-discovered (placeholder local model).
                if let Some(ref caps) = first_model.capabilities {
                    active_model.supports_vision = caps.vision;
                }
            }
        }
        Err(err) => {
            log::warn!("Failed to auto-select local model from provider: {err}");
        }
    }
}

pub(crate) async fn resolve_startup_profile(
    _db: &Database,
    _cwd: &Path,
) -> anyhow::Result<ActiveProfileState> {
    Ok(ActiveProfileState::new())
}

pub(crate) async fn persist_active_model(
    session: &Arc<SessionManager>,
    active_model: &ActiveModelState,
) -> anyhow::Result<()> {
    let current = session.get_model().await;
    let already_current = current
        .as_ref()
        .map(|model| {
            model.provider == active_model.provider && model.model_id == active_model.model_id
        })
        .unwrap_or(false);

    if !already_current {
        session
            .append_model_change(active_model.provider.clone(), active_model.model_id.clone())
            .await?;
    }
    Ok(())
}

pub(crate) async fn fetch_available_models(
    api_url: &str,
    api_key: Option<&str>,
    active_model: &ActiveModelState,
) -> anyhow::Result<Vec<ri_sdk::protocol::ModelSummaryData>> {
    let mut builder = ApiClientBuilder::new()
        .with_base_url(api_url.to_string())
        .with_model(active_model.model_id.clone());
    if let Some(api_key) = api_key.filter(|key| !key.is_empty()) {
        builder = builder.with_api_key(api_key.to_string());
    }
    let client = builder.build()?;

    let models = client.list_models().await?;
    Ok(models
        .into_iter()
        .map(|model| {
            let cached = model.into_cached(&provider_label_for_api_url(api_url), 0);
            ri_sdk::protocol::ModelSummaryData {
                id: cached.id,
                provider: cached.provider_name,
                owned_by: cached.owned_by,
                context_window: cached.context_window,
                max_tokens: cached.max_output_tokens,
                capabilities: cached.capabilities,
            }
        })
        .collect())
}

pub(crate) async fn send_session_authenticated_history(
    db: &crate::server::db::Database,
    tx: &mpsc::UnboundedSender<ServerMessage>,
    model_config: &ModelConfig,
    session: &Arc<SessionManager>,
    active_model: &ActiveModelState,
    active_profile: &ActiveProfileState,
) {
    let session_id = session.get_session_id().to_string();
    let context = session.build_session_context().await;
    send_history_entries(
        db,
        tx,
        model_config,
        &session_id,
        context,
        active_model,
        active_profile,
    )
    .await;
}

async fn send_history_entries(
    db: &crate::server::db::Database,
    tx: &mpsc::UnboundedSender<ServerMessage>,
    model_config: &ModelConfig,
    session_id: &str,
    context: ri_sdk::session::SessionContext,
    active_model: &ActiveModelState,
    active_profile: &ActiveProfileState,
) {
    let _ = active_profile;
    let thinking_level = if context.thinking_level.is_empty() {
        model_config.thinking_level.as_str().to_string()
    } else {
        context.thinking_level.clone()
    };
    let _ = tx.send(ServerMessage::authenticated_with_thinking(
        session_id.to_string(),
        &active_model.model_id,
        thinking_level,
        None,
        true,
    ));

    // Build all history entries and send as a single batch for fast loading.
    let mut entries: Vec<HistoryEntry> = Vec::new();

    for (idx, msg) in context.messages.iter().enumerate() {
        let content = msg.content.clone().unwrap_or_default();

        let entry_id = context.entry_ids.get(idx).cloned();

        let tool_calls = msg.tool_calls.as_ref().map(|calls| {
            calls
                .iter()
                .map(|tc| ToolCallInfo {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    arguments: tc.arguments.clone(),
                })
                .collect()
        });

        entries.push(HistoryEntry {
            role: msg.role,
            content,
            tool_calls,
            tool_call_id: msg.tool_call_id.clone(),
            reasoning: msg.reasoning.clone(),
            tool_presentation: msg.tool_presentation.clone(),
            tool_success: msg.tool_success,
            entry_index: Some(idx),
            entry_id,
            created_at: context.timestamps.get(idx).cloned(),
            content_blocks: msg.content_blocks.clone(),
        });
    }

    // Send artifact version history for undo/redo navigation
    if let Ok(versions) = db.get_artifact_versions(session_id).await {
        if !versions.is_empty() {
            let _ = tx.send(ServerMessage::ArtifactVersionHistory { versions });
        }
    }

    let _ = tx.send(ServerMessage::HistoryBatch {
        session_id: Some(session_id.to_string()),
        entries,
    });

    send_empty_task_snapshot(tx, Some(session_id.to_string()));
}

pub(crate) fn send_empty_task_snapshot(
    tx: &mpsc::UnboundedSender<ServerMessage>,
    session_id: Option<String>,
) {
    let _ = tx.send(ServerMessage::task_snapshot(
        ri_sdk::protocol::TaskSnapshotPayload {
            session_id,
            tasks: Vec::new(),
            summary: ri_sdk::protocol::TaskSummaryPayload {
                total: 0,
                pending: 0,
                in_progress: 0,
                completed: 0,
                failed: 0,
            },
        },
    ));
}

/// Candidate workspace-relative keys for one spec, most specific first.
///
/// Uploads land in `shared/<name>`, but a chip may carry the bare leaf name,
/// or a path under the old `.uploads/` prefix. The list is ordered so the
/// current layout wins over the legacy ones.
fn attachment_candidate_keys(spec: &ri_sdk::protocol::client::AttachmentSpec) -> Vec<String> {
    let leaf = std::path::Path::new(spec.path.strip_prefix(".uploads/").unwrap_or(&spec.path))
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut keys: Vec<String> = Vec::new();
    for k in [
        spec.path.clone(),
        if leaf.is_empty() {
            String::new()
        } else {
            format!("shared/{leaf}")
        },
        leaf,
    ] {
        if k.is_empty() || keys.iter().any(|existing| existing == &k) {
            continue;
        }
        keys.push(k);
    }
    keys
}

/// Disk fallback for a spec whose bytes are not in `workspace_files`:
/// the first candidate key that exists under the workspace root.
fn attachment_path_on_disk(
    spec: &ri_sdk::protocol::client::AttachmentSpec,
    workspace_dir: &std::path::Path,
) -> Option<std::path::PathBuf> {
    // `shared/<name>` before the bare name, so a stale root-level copy cannot
    // shadow the real upload.
    let mut keys = attachment_candidate_keys(spec);
    keys.sort_by_key(|k| if k.starts_with("shared/") { 0 } else { 1 });
    for key in keys {
        let candidate = workspace_dir.join(&key);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Resolve client-side `AttachmentSpec` refs into engine `Attachment` objects.
///
/// The base64 body was captured by the upload into `workspace_files.data_b64`,
/// so this is a keyed lookup — not a filesystem probe per turn. Each hit
/// yields a ready-to-send `data:` URL behind an `Arc`, which is what lets the
/// prompt builder and the history persister share one copy per turn instead
/// of each re-reading and re-encoding the file.
///
/// Falls back to the file on disk only when the row has no stored body
/// (a non-image, or an upload that predates the column). In that case the
/// bytes are read once and written back to the row, so the next turn is a
/// plain lookup.
///
/// Returns `None` if the spec list is empty, else `Some(vec)`.
pub(crate) async fn resolve_attachments(
    specs: Option<&Vec<ri_sdk::protocol::client::AttachmentSpec>>,
    db: &Database,
    workspace_id: &str,
    workspace_dir: &std::path::Path,
) -> Option<Vec<ri_engine::Attachment>> {
    let specs = specs?;
    if specs.is_empty() {
        return None;
    }
    let result = futures::future::join_all(specs.iter().map(|spec| async move {
        let keys = attachment_candidate_keys(spec);

        // Keyed lookup first: the row carries both the MIME type and (for
        // images) the base64 body captured at upload time.
        let mut hit: Option<(String, String, Option<String>)> = None;
        for key in &keys {
            let row = sqlx::query_as::<_, (String, Option<String>)>(
                "SELECT mime, data_b64 FROM workspace_files
                 WHERE workspace_id = ? AND path = ?",
            )
            .bind(workspace_id)
            .bind(key)
            .fetch_optional(db.read_pool())
            .await
            .ok()
            .flatten();
            if let Some((mime, body)) = row {
                hit = Some((key.clone(), mime, body));
                break;
            }
        }

        // Disk fallback / backfill: resolve the absolute path only when the
        // DB had nothing to give.
        let abs_path = match attachment_path_on_disk(spec, workspace_dir) {
            Some(p) => p,
            None => workspace_dir.join(&keys[0]),
        };

        let (hit_key, mime, mut body) = match hit {
            Some((key, mime, body)) => (Some(key), mime, body),
            None => (None, String::new(), None),
        };
        let mime = if mime.trim().is_empty() {
            mime_guess::from_path(&abs_path)
                .first_or_octet_stream()
                .to_string()
        } else {
            mime
        };

        // A row with no stored body but an image on disk is a pre-column
        // upload: read it once and backfill so this cost is paid once, ever.
        if body.is_none() && mime.starts_with("image/") && abs_path.is_file() {
            match std::fs::read(&abs_path) {
                Ok(bytes) => {
                    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    if let Some(key) = &hit_key {
                        if let Err(error) = sqlx::query(
                            "UPDATE workspace_files SET data_b64 = ?
                             WHERE workspace_id = ? AND path = ?",
                        )
                        .bind(&encoded)
                        .bind(workspace_id)
                        .bind(key)
                        .execute(db.pool())
                        .await
                        {
                            log::warn!("could not backfill image body for {key}: {error}");
                        }
                    }
                    body = Some(encoded);
                }
                Err(error) => log::warn!(
                    "Failed to read image attachment {}: {error}",
                    abs_path.display()
                ),
            }
        }

        let data_url =
            body.map(|b| std::sync::Arc::<str>::from(format!("data:{mime};base64,{b}").as_str()));

        ri_engine::Attachment {
            name: spec.name.clone(),
            path: abs_path,
            mime,
            data_url,
        }
    }))
    .await;
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::provider::ProvidersRepository;
    use crate::server::db::session::SessionRepository;
    use ri_sdk::protocol::client::AttachmentSpec;
    use tempfile::TempDir;

    async fn provider_with_model(db: &Database, name: &str) {
        let provider = ri_sdk::config::ProviderConfig::new(
            name,
            format!("https://{name}.example.test/v1"),
            Some(format!("{name}-test-key")),
        );
        db.upsert_provider(&provider).await.unwrap();
        db.upsert_cached_models(
            name,
            &[ri_sdk::CachedModelInfo {
                provider_name: name.into(),
                id: "selected-model".into(),
                display_name: None,
                owned_by: None,
                context_window: None,
                max_output_tokens: None,
                capabilities: None,
                pricing: None,
                fetched_at: 1,
            }],
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn default_model_resolves_stored_provider_credentials() {
        let dir = TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("test.db")).await.unwrap();
        provider_with_model(&db, "configured").await;
        db.upsert_session("new-session", "New").await.unwrap();
        let session = Arc::new(SessionManager::create(
            Arc::new(db.pool().clone()),
            dir.path(),
            Some("new-session"),
            None,
        ));
        let config = ModelConfig {
            model: "selected-model".into(),
            ..Default::default()
        };
        let mut active = ActiveModelState::from_model_config(&config);
        assert!(active.api_key.is_none());

        apply_profile_defaults(&db, &session, &mut active, &ActiveProfileState::new())
            .await
            .unwrap();

        assert_eq!(active.provider, "configured");
        assert_eq!(active.api_key.as_deref(), Some("configured-test-key"));
        assert_eq!(active.api_url, "https://configured.example.test/v1");
        assert_eq!(session.get_model().await.unwrap().provider, "configured");
    }

    #[tokio::test]
    async fn legacy_generic_session_resolves_stored_provider_credentials() {
        let dir = TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("test.db")).await.unwrap();
        provider_with_model(&db, "configured").await;
        db.upsert_session("legacy-session", "Legacy").await.unwrap();
        let session = Arc::new(SessionManager::create(
            Arc::new(db.pool().clone()),
            dir.path(),
            Some("legacy-session"),
            None,
        ));
        session
            .append_model_change("local-openai-compatible", "selected-model")
            .await
            .unwrap();
        let config = ModelConfig::default();
        let mut active = ActiveModelState::from_model_config(&config);

        restore_active_model_from_session(&db, &mut active, &config, &Some(session)).await;

        assert_eq!(active.provider, "configured");
        assert_eq!(active.api_key.as_deref(), Some("configured-test-key"));
        assert_eq!(active.api_url, "https://configured.example.test/v1");
        // The prompt runner uses this resolver independently of connection state.
        let provider = resolve_session_provider(&db, "local-openai-compatible", "selected-model")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(provider.name, "configured");
        let key = db
            .resolve_provider_credential(
                &provider.name,
                &reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .expect("test HTTP client configuration is valid"),
            )
            .await
            .unwrap();
        assert_eq!(key.as_deref(), Some("configured-test-key"));
    }

    #[tokio::test]
    async fn legacy_provider_resolution_rejects_ambiguous_models() {
        let dir = TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("test.db")).await.unwrap();
        provider_with_model(&db, "first").await;
        provider_with_model(&db, "second").await;
        assert!(matches!(
            resolve_session_provider(&db, "local-openai-compatible", "selected-model").await,
            Err(super::super::providers::ProviderResolutionError::AmbiguousModel { .. })
        ));
        // An explicit provider remains authoritative, including a missing one.
        assert_eq!(
            resolve_session_provider(&db, "second", "selected-model")
                .await
                .unwrap()
                .unwrap()
                .name,
            "second"
        );
        assert!(
            resolve_session_provider(&db, "deleted-provider", "selected-model")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn attachment_path_prefers_shared_over_workspace_root() {
        let workspace = TempDir::new().unwrap();
        std::fs::write(workspace.path().join("photo.png"), b"stale root copy").unwrap();
        std::fs::create_dir(workspace.path().join("shared")).unwrap();
        std::fs::write(workspace.path().join("shared/photo.png"), b"real upload").unwrap();

        let spec = AttachmentSpec {
            name: "photo.png".to_string(),
            path: ".uploads/photo.png".to_string(),
        };

        // A stale root-level copy must not shadow the real `shared/` upload.
        assert_eq!(
            attachment_path_on_disk(&spec, workspace.path()).unwrap(),
            workspace.path().join("shared/photo.png"),
        );
    }

    #[test]
    fn attachment_path_finds_a_shared_upload_by_leaf_name() {
        let workspace = TempDir::new().unwrap();
        std::fs::create_dir(workspace.path().join("shared")).unwrap();
        std::fs::write(workspace.path().join("shared").join("note.txt"), b"hi").unwrap();

        let spec = AttachmentSpec {
            name: "note.txt".to_string(),
            path: "note.txt".to_string(),
        };
        assert_eq!(
            attachment_path_on_disk(&spec, workspace.path()).unwrap(),
            workspace.path().join("shared/note.txt"),
        );
    }

    #[tokio::test]
    async fn resolve_attachments_takes_the_payload_from_the_stored_body() {
        let dir = TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("test.db")).await.unwrap();
        let workspace = TempDir::new().unwrap();
        sqlx::query("INSERT INTO workspaces (id, name) VALUES ('ws', 'ws')")
            .execute(db.pool())
            .await
            .unwrap();
        // The upload wrote both the file and the base64 body; the file is then
        // irrelevant to resolution and is deliberately left absent here.
        sqlx::query(
            "INSERT INTO workspace_files (workspace_id, path, name, size, mime, data_b64)
             VALUES ('ws', 'shared/photo.png', 'photo.png', 3, 'image/png', 'ZmFrZQ==')",
        )
        .execute(db.pool())
        .await
        .unwrap();

        let specs = vec![AttachmentSpec {
            name: "photo.png".to_string(),
            path: ".uploads/photo.png".to_string(),
        }];
        let resolved = resolve_attachments(Some(&specs), &db, "ws", workspace.path())
            .await
            .unwrap();

        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].mime, "image/png");
        assert_eq!(
            resolved[0].data_url.as_deref(),
            Some("data:image/png;base64,ZmFrZQ=="),
        );
    }

    #[tokio::test]
    async fn resolve_attachments_falls_back_to_disk_without_a_stored_body() {
        let dir = TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("test.db")).await.unwrap();
        let workspace = TempDir::new().unwrap();
        std::fs::create_dir(workspace.path().join("shared")).unwrap();
        std::fs::write(workspace.path().join("shared/photo.png"), b"fake").unwrap();
        sqlx::query("INSERT INTO workspaces (id, name) VALUES ('ws', 'ws')")
            .execute(db.pool())
            .await
            .unwrap();
        // Row exists (metadata only) with no body — a pre-column upload.
        sqlx::query(
            "INSERT INTO workspace_files (workspace_id, path, name, size, mime)
             VALUES ('ws', 'shared/photo.png', 'photo.png', 4, 'image/png')",
        )
        .execute(db.pool())
        .await
        .unwrap();

        let specs = vec![AttachmentSpec {
            name: "photo.png".to_string(),
            path: "photo.png".to_string(),
        }];
        let resolved = resolve_attachments(Some(&specs), &db, "ws", workspace.path())
            .await
            .unwrap();

        // Read once from disk as a fallback, but with the body attached...
        assert_eq!(
            resolved[0].data_url.as_deref(),
            Some("data:image/png;base64,ZmFrZQ=="),
        );
        // ...and written back, so the next turn is a plain lookup.
        let stored: Option<String> = sqlx::query_scalar(
            "SELECT data_b64 FROM workspace_files WHERE workspace_id = 'ws' AND path = 'shared/photo.png'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(stored.as_deref(), Some("ZmFrZQ=="));
    }

    #[test]
    fn empty_session_model_to_persist_keeps_live_selection() {
        assert_eq!(
            empty_session_model_to_persist("grok-4.20-0309-non-reasoning", "deepseek-v4-flash"),
            Some("grok-4.20-0309-non-reasoning"),
        );
        assert_eq!(
            empty_session_model_to_persist("deepseek-v4-flash", "deepseek-v4-flash"),
            Some("deepseek-v4-flash"),
        );
        assert_eq!(
            empty_session_model_to_persist("", "deepseek-v4-flash"),
            Some("deepseek-v4-flash"),
        );
        assert_eq!(empty_session_model_to_persist("", ""), None);
        assert_eq!(
            empty_session_model_to_persist("   ", "deepseek-v4-flash"),
            Some("deepseek-v4-flash"),
        );
    }
}
