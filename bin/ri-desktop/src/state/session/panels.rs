use super::*;

pub(super) fn reduce_panels(state: SessionState, action: &ChatAction) -> SessionState {
    match action {
        ChatAction::ArtifactOpen {
            title,
            content,
            evidence,
            ..
        } => {
            let evidence = resolve_artifact_evidence(content, evidence.as_deref());
            let artifact = ArtifactState {
                title: title.clone(),
                content: content.clone(),
                evidence,
            };
            SessionState {
                last_artifact: Some(artifact.clone()),
                artifact: Some(artifact),
                artifact_focus: true,
                ..state
            }
        }
        ChatAction::ArtifactUpdate {
            content, evidence, ..
        } => {
            let Some(current) = state.artifact else {
                return state;
            };
            let evidence = resolve_artifact_evidence(
                content,
                evidence.as_deref().or(Some(current.evidence.as_slice())),
            );
            let artifact = ArtifactState {
                title: current.title,
                content: content.clone(),
                evidence,
            };
            SessionState {
                last_artifact: Some(artifact.clone()),
                artifact: Some(artifact),
                ..state
            }
        }
        ChatAction::ArtifactClose { .. } => SessionState {
            artifact: None,
            artifact_focus: false,
            browser_panel: None,
            ..state
        },
        ChatAction::ArtifactFocusChanged { focused, .. } => SessionState {
            artifact_focus: state.artifact.is_some() && *focused,
            ..state
        },
        ChatAction::ArtifactVersionHistory { versions, .. } => {
            let index = versions.len() as i64 - 1;
            SessionState {
                artifact_versions: versions.clone(),
                artifact_version_index: index,
                ..state
            }
        }
        ChatAction::ArtifactVersionNavigate { index, .. } => {
            let Some(version) = state.artifact_versions.get(*index as usize) else {
                return state;
            };
            let evidence = resolve_artifact_evidence(
                &version.content,
                state.artifact.as_ref().map(|a| a.evidence.as_slice()),
            );
            SessionState {
                artifact_version_index: *index,
                artifact: Some(ArtifactState {
                    title: version.title.clone(),
                    content: version.content.clone(),
                    evidence,
                }),
                artifact_focus: true,
                ..state
            }
        }
        ChatAction::ArtifactProcessing { notes, .. } => {
            let counter = state.message_id_counter;
            let note_lines = notes
                .iter()
                .enumerate()
                .map(|(i, n)| format!("{}. {n}", i + 1))
                .collect::<Vec<_>>()
                .join("\n");
            let mut messages = state.messages;
            messages.push(Message {
                id: format!("msg-{counter}"),
                role: MessageRole::User,
                content: note_lines,
                entry_type: Some(ri_sdk::message::EntryKind::Annotation),
                annotation_notes: Some(notes.clone()),
                timestamp: now_ms(),
                ..empty_message(String::new(), MessageRole::User, String::new(), 0)
            });
            SessionState {
                messages,
                message_id_counter: counter + 1,
                is_processing: true,
                prompt_send_time: Some(now_ms()),
                ..state
            }
        }
        ChatAction::PdfOpen { path, .. } => {
            let previous = state.last_pdf.as_ref().filter(|p| p.path == *path).cloned();
            let panel = previous.unwrap_or(PdfPanel {
                path: path.clone(),
                fields: Vec::new(),
            });
            SessionState {
                pdf_panel: Some(panel.clone()),
                last_pdf: Some(panel),
                artifact: None,
                artifact_focus: false,
                browser_panel: None,
                ..state
            }
        }
        ChatAction::PdfFieldUpdate { name, value, .. } => {
            let Some(mut panel) = state.pdf_panel else {
                return state;
            };
            if let Some(field) = panel.fields.iter_mut().find(|f| f.name == *name) {
                if field.is_text_field() {
                    field.value = value.clone();
                }
            } else {
                panel.fields.push(PdfField {
                    name: name.clone(),
                    value: value.clone(),
                    field_type: Some("text".into()),
                    rect: None,
                    page: None,
                    page_height: None,
                });
            }
            SessionState {
                last_pdf: Some(panel.clone()),
                pdf_panel: Some(panel),
                ..state
            }
        }
        ChatAction::PdfRefresh { .. } => SessionState {
            pdf_render_key: state.pdf_render_key + 1,
            ..state
        },
        ChatAction::PdfClose { .. } => SessionState {
            pdf_panel: None,
            ..state
        },
        ChatAction::BrowserOpen { url, title, .. } => SessionState {
            // Only one pane is drawn at a time and the browser loses to an open
            // artifact or PDF, so opening it must also take the pane. Otherwise
            // the panel mounts behind the artifact, where it is not drawn: a
            // page the agent was told it could drive, with no window to drive
            // it in and nothing to explain why nothing happened.
            browser_panel: Some(ri_sdk::session::BrowserPanelState {
                url: url.clone(),
                title: title.clone(),
            }),
            artifact: None,
            artifact_focus: false,
            pdf_panel: None,
            ..state
        },
        ChatAction::BrowserNavigate { url, .. } => {
            let Some(mut panel) = state.browser_panel else {
                return state;
            };
            panel.url = url.clone();
            SessionState {
                browser_panel: Some(panel),
                ..state
            }
        }
        ChatAction::BrowserClose { .. } => SessionState {
            browser_panel: None,
            ..state
        },
        ChatAction::FileProcessing { file_name, .. } => SessionState {
            file_processing: Some(super::super::model::FileProcessing {
                file_name: file_name.clone(),
                done: false,
            }),
            ..state
        },
        ChatAction::PanelStateRestored {
            artifact,
            pdf_panel,
            browser_panel,
            ..
        } => SessionState {
            artifact: artifact.clone(),
            last_artifact: artifact.clone().or(state.last_artifact),
            pdf_panel: pdf_panel.clone(),
            last_pdf: pdf_panel.clone().or(state.last_pdf),
            browser_panel: browser_panel.clone(),
            artifact_focus: artifact.is_some(),
            ..state
        },
        _ => state,
    }
}
