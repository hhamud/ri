use super::super::actions::ChatAction;
use super::super::model::AppState;
use super::StreamingAccumulators;

pub(super) fn detect_artifact_blocks(
    acc: &mut StreamingAccumulators,
    sid: &str,
    content: &str,
    actions: &mut Vec<ChatAction>,
) {
    acc.artifact_block_acc.push_str(content);
    let raw = acc.artifact_block_acc.clone();
    if !acc.artifact_block_in_progress {
        if let Some(idx) = raw.find("```artifact:") {
            let after_tag = &raw[idx + "```artifact:".len()..];
            if let Some(nl) = after_tag.find('\n') {
                acc.artifact_block_in_progress = true;
                acc.artifact_block_title = after_tag[..nl].trim().to_string();
                let body = &after_tag[nl + 1..];
                if let Some(close) = body.find("\n```") {
                    actions.push(ChatAction::ArtifactOpen {
                        session_id: sid.into(),
                        title: acc.artifact_block_title.clone(),
                        content: body[..close].to_string(),
                        evidence: None,
                    });
                    acc.artifact_block_in_progress = false;
                    acc.artifact_block_acc.clear();
                } else {
                    actions.push(ChatAction::ArtifactOpen {
                        session_id: sid.into(),
                        title: acc.artifact_block_title.clone(),
                        content: body.to_string(),
                        evidence: None,
                    });
                }
            }
        }
    } else {
        let marker = format!("```artifact:{}\n", acc.artifact_block_title);
        if let Some(start) = raw.find(&marker) {
            let body = &raw[start + marker.len()..];
            if let Some(close) = body.find("\n```\n") {
                actions.push(ChatAction::ArtifactUpdate {
                    session_id: sid.into(),
                    content: body[..close].to_string(),
                    evidence: None,
                });
                acc.artifact_block_in_progress = false;
                acc.artifact_block_acc.clear();
            } else {
                actions.push(ChatAction::ArtifactUpdate {
                    session_id: sid.into(),
                    content: body.to_string(),
                    evidence: None,
                });
            }
        }
    }
}

pub(super) fn detect_pdf_blocks(
    acc: &mut StreamingAccumulators,
    sid: &str,
    content: &str,
    app_state: &AppState,
    actions: &mut Vec<ChatAction>,
) {
    acc.pdf_fill_acc.push_str(content);
    if acc.pdf_fill_in_progress {
        return;
    }
    let raw = acc.pdf_fill_acc.clone();
    let marker = raw.find("```pdffill:").or_else(|| raw.find("```pdffill\n"));
    if let Some(idx) = marker {
        acc.pdf_fill_in_progress = true;
        let after = &raw[idx..];
        acc.pdf_fill_path = after
            .strip_prefix("```pdffill:")
            .and_then(|s| s.split('\n').next())
            .unwrap_or("")
            .trim()
            .to_string();
        let mut path = acc.pdf_fill_path.clone();
        if path.is_empty()
            && let Some(sess) = app_state.session_states.get(sid)
        {
            path = sess
                .last_pdf
                .as_ref()
                .map(|p| p.path.clone())
                .unwrap_or_default();
        }
        if !path.is_empty() {
            actions.push(ChatAction::PdfOpen {
                session_id: sid.into(),
                path,
            });
        }
    }
}
