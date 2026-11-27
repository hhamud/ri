use super::*;
#[derive(Debug, thiserror::Error)]
pub(super) enum PreviewError {
    #[error("preview returned HTTP {0}")]
    HttpStatus(u16),
    #[error("could not read preview body")]
    ReadBody(#[source] reqwest::Error),
    #[error("could not load preview")]
    Request(#[source] reqwest::Error),
}

impl RiApp {
    pub(super) fn delete_file(&mut self, path: String, cx: &mut Context<Self>) {
        // The confirmation asked for this, so it closes with the answer — and
        // so does the row menu behind it.
        self.dispatch(ChatAction::DismissDeleteFile, cx);
        self.dispatch(ChatAction::SetFileMenu { path: None }, cx);
        if let Some(workspace_id) = self.folder_workspace_id() {
            self.transport.send(ClientMessage::WorkspaceFileAction {
                action: WorkspaceFileActionPayload::DeleteWorkspaceFile {
                    workspace_id,
                    path: path.clone(),
                },
            });
        }
        if self
            .state
            .file_preview
            .as_ref()
            .is_some_and(|preview| preview.path == path)
        {
            self.dispatch(ChatAction::SetFilePreview { preview: None }, cx);
        }
        cx.notify();
    }

    /// Open one row's menu, or close the one that is open.
    pub(super) fn toggle_file_menu(&mut self, path: String, cx: &mut Context<Self>) {
        let next = if self.state.file_menu.as_deref() == Some(path.as_str()) {
            None
        } else {
            Some(path)
        };
        self.dispatch(ChatAction::SetFileMenu { path: next }, cx);
    }

    /// Ask before deleting a file. The row menu's Delete calls this, never
    /// `delete_file`: a deleted file is gone from the workspace for everyone.
    pub(super) fn request_delete_file(&mut self, path: String, cx: &mut Context<Self>) {
        let name = self
            .state
            .workspace_files
            .iter()
            .find(|file| file.path == path)
            .map(|file| file.name.clone())
            .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path.as_str()).to_string());
        self.dispatch(ChatAction::AskDeleteFile { path, name }, cx);
    }

    pub(super) fn dismiss_delete_file(&mut self, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::DismissDeleteFile, cx);
    }

    /// Copy a file's workspace path, saying so the way every other copy does.
    pub(super) fn copy_file_path(&mut self, path: String, cx: &mut Context<Self>) {
        self.copy_text(path, cx);
    }

    pub(super) fn delete_all_files(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.folder_workspace_id() else {
            self.dispatch(ChatAction::SetFileDeleteAllConfirm { confirm: false }, cx);
            return;
        };
        let paths: Vec<_> = self
            .state
            .workspace_files
            .iter()
            .map(|file| file.path.clone())
            .collect();
        for path in paths {
            self.transport.send(ClientMessage::WorkspaceFileAction {
                action: WorkspaceFileActionPayload::DeleteWorkspaceFile {
                    workspace_id: workspace_id.clone(),
                    path,
                },
            });
        }
        self.dispatch(ChatAction::SetFilePreview { preview: None }, cx);
        self.dispatch(ChatAction::SetFileDeleteAllConfirm { confirm: false }, cx);
    }

    pub(super) fn preview_file(&mut self, path: String, cx: &mut Context<Self>) {
        let name = path.rsplit('/').next().unwrap_or(path.as_str()).to_string();
        let (mime, size) = self
            .state
            .workspace_files
            .iter()
            .find(|f| f.path == path)
            .map(|f| (f.mime.clone(), f.size))
            .unwrap_or_default();
        let workspace_id = self.folder_workspace_id();
        self.dispatch(
            ChatAction::SetFilePreview {
                preview: Some(FilePreview {
                    path: path.clone(),
                    name: name.clone(),
                    mime: mime.clone(),
                    size,
                    body: "Loading...".into(),
                }),
            },
            cx,
        );
        let Some(workspace_id) = workspace_id else {
            return;
        };
        let backend = self.backend.clone();
        let token = self.creds.get().ok().flatten().unwrap_or_default();
        let enc_ws = percent_encoding::utf8_percent_encode(
            &workspace_id,
            percent_encoding::NON_ALPHANUMERIC,
        )
        .to_string();
        let enc_rel = encode_workspace_relative_path(&path);
        let url = format!("{backend}/files/{enc_ws}/{enc_rel}");
        let (tx, rx) = async_channel::bounded(1);
        crate::transport::shared_tokio_handle().spawn(async move {
            let mut req = crate::transport::shared_http_client().get(&url);
            if !token.is_empty() {
                req = req.query(&[("token", token)]);
            }
            let result = match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if !status.is_success() {
                        Err(PreviewError::HttpStatus(status.as_u16()))
                    } else {
                        resp.text().await.map_err(PreviewError::ReadBody)
                    }
                }
                Err(source) => Err(PreviewError::Request(source)),
            };
            let _ = tx.send(result).await;
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.recv().await else {
                return;
            };
            let preview = format_file_preview(result);
            this.update(cx, |app, cx| {
                if !app
                    .state
                    .file_preview
                    .as_ref()
                    .is_some_and(|preview| preview.path == path)
                {
                    return;
                }
                app.dispatch(
                    ChatAction::SetFilePreview {
                        preview: Some(FilePreview {
                            path,
                            name,
                            mime,
                            size,
                            body: preview,
                        }),
                    },
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn view_file(&mut self, path: String, cx: &mut Context<Self>) {
        let result = self
            .workspace_file_url(&path)
            .and_then(|url| open_external(&url));
        let notice = match result {
            Ok(()) => format!("Opened {}", file_name(&path)),
            Err(error) => format!("Could not open file: {error}"),
        };
        self.dispatch(
            ChatAction::SetZedNotice {
                notice: Some(notice),
            },
            cx,
        );
    }

    pub(super) fn download_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(downloads) = dirs::download_dir() else {
            self.dispatch(
                ChatAction::SetZedNotice {
                    notice: Some("Downloads folder is unavailable".into()),
                },
                cx,
            );
            return;
        };
        let url = match self.workspace_file_url(&path) {
            Ok(url) => url,
            Err(error) => {
                self.dispatch(
                    ChatAction::SetZedNotice {
                        notice: Some(format!("Could not download file: {error}")),
                    },
                    cx,
                );
                return;
            }
        };
        let target = unique_download_path(&downloads, file_name(&path));
        let (tx, rx) = async_channel::bounded(1);
        crate::transport::shared_tokio_handle().spawn(async move {
            let result = download_to_path(&url, &target).await;
            let _ = tx.send(result.map(|()| target)).await;
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.recv().await else {
                return;
            };
            this.update(cx, |app, cx| {
                let notice = match result {
                    Ok(path) => format!("Downloaded {}", path.display()),
                    Err(error) => format!("Download failed: {error}"),
                };
                app.dispatch(
                    ChatAction::SetZedNotice {
                        notice: Some(notice),
                    },
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn workspace_file_url(&self, path: &str) -> anyhow::Result<String> {
        let workspace_id = self
            .folder_workspace_id()
            .ok_or_else(|| anyhow::anyhow!("no folder workspace selected"))?;
        let token = self.creds.get().ok().flatten().unwrap_or_default();
        build_workspace_file_url(&self.backend, &workspace_id, path, &token)
    }

    pub(super) fn ingest_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.folder_workspace_id() else {
            self.dispatch(
                ChatAction::SetAttachError {
                    message: Some("Files require a workspace folder".into()),
                },
                cx,
            );
            return;
        };
        self.dispatch(ChatAction::SetFilesUploading { uploading: true }, cx);
        let (tx, rx) = async_channel::bounded(1);
        crate::transport::shared_tokio_handle().spawn_blocking(move || {
            use base64::Engine;
            let mut files = Vec::new();
            collect_files(&paths, &mut files);
            let mut uploaded = Vec::new();
            let mut skipped = Vec::new();
            if files.is_empty() {
                skipped.push("No files to attach".to_string());
            }
            for path in files {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".into());
                match std::fs::metadata(&path).and_then(|meta| {
                    if meta.len() > MAX_UPLOAD_BYTES {
                        Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("larger than {} MB", MAX_UPLOAD_BYTES / 1_048_576),
                        ))
                    } else {
                        std::fs::read(&path)
                    }
                }) {
                    Ok(bytes) => uploaded.push((
                        name,
                        base64::engine::general_purpose::STANDARD.encode(bytes),
                    )),
                    Err(error) => skipped.push(format!("{name}: {error}")),
                }
            }
            let _ = tx.send_blocking((uploaded, skipped));
        });
        cx.spawn(async move |this, cx| {
            let Ok((files, skipped)) = rx.recv().await else {
                return;
            };
            this.update(cx, |app, cx| {
                if files.is_empty() {
                    app.dispatch(ChatAction::SetFilesUploading { uploading: false }, cx);
                    let message = if skipped.is_empty() {
                        "No files to attach".to_string()
                    } else {
                        skipped.join("\n")
                    };
                    app.dispatch(
                        ChatAction::SetAttachError {
                            message: Some(message),
                        },
                        cx,
                    );
                    return;
                }
                for (name, data_b64) in files {
                    app.send_uploaded_file(&workspace_id, name, data_b64, cx);
                }
                app.dispatch(
                    ChatAction::SetAttachError {
                        message: (!skipped.is_empty()).then(|| skipped.join("\n")),
                    },
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn ingest_bytes(&mut self, name: String, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.folder_workspace_id() else {
            self.dispatch(
                ChatAction::SetAttachError {
                    message: Some("Files require a workspace folder".into()),
                },
                cx,
            );
            return;
        };
        self.dispatch(ChatAction::SetFilesUploading { uploading: true }, cx);
        let (tx, rx) = async_channel::bounded(1);
        crate::transport::shared_tokio_handle().spawn_blocking(move || {
            use base64::Engine;
            let _ = tx.send_blocking(base64::engine::general_purpose::STANDARD.encode(bytes));
        });
        cx.spawn(async move |this, cx| {
            let Ok(data_b64) = rx.recv().await else {
                return;
            };
            this.update(cx, |app, cx| {
                app.send_uploaded_file(&workspace_id, name, data_b64, cx);
                app.dispatch(ChatAction::SetAttachError { message: None }, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn send_uploaded_file(
        &mut self,
        workspace_id: &str,
        name: String,
        data_b64: String,
        cx: &mut Context<Self>,
    ) {
        let (safe, stored) = upload_attachment_path(&name);
        self.transport.send(ClientMessage::WorkspaceFileAction {
            action: WorkspaceFileActionPayload::UploadWorkspaceFile {
                workspace_id: workspace_id.to_string(),
                path: None,
                name: safe.clone(),
                data_b64,
            },
        });
        // The server writes `shared/<name>`. A bare filename never resolves.
        self.dispatch(
            ChatAction::AddAttachment {
                name: safe,
                path: stored,
            },
            cx,
        );
    }

    pub(super) fn attach_files(&mut self, cx: &mut Context<Self>) {
        if self.folder_workspace_id().is_none() {
            self.dispatch(
                ChatAction::SetAttachError {
                    message: Some("Files require a workspace folder".into()),
                },
                cx,
            );
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        cx.spawn(async move |this, cx| {
            let outcome = rx.await;
            this.update(cx, |app, cx| match outcome {
                Ok(Ok(Some(paths))) => app.ingest_paths(paths, cx),
                Ok(Ok(None)) => {}
                Ok(Err(error)) => app.dispatch(
                    ChatAction::SetAttachError {
                        message: Some(format!("Could not open the file picker: {error}")),
                    },
                    cx,
                ),
                Err(_) => app.dispatch(
                    ChatAction::SetAttachError {
                        message: Some("Could not open the file picker".into()),
                    },
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn upload_workspace_files(&mut self, cx: &mut Context<Self>) {
        self.attach_files(cx);
    }
}
