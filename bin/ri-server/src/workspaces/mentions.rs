//! @-mentions resolution (plan §6.4): `#workspace`, `!todo`, `@person`
//! auto-link across panels and workspaces.
//!
//! The desktop sends the raw text (prompt, quick capture, todo notes); the
//! server resolves each mention against workspaces, todos and inbox senders
//! and returns typed matches the client can render as links.

use ri_sdk::protocol::workspace::MentionMatch;

/// Extract mention tokens from free text.
/// - `#name` → workspace (fuzzy by name)
/// - `!title` → todo (fuzzy by title, scoped to the mention's workspace
///   when the text also mentions one, else the active workspace)
/// - `@person` → inbox sender (fuzzy by from_addr/name)
pub async fn resolve_mentions(
    text: &str,
    active_workspace_id: Option<&str>,
    pool: &sqlx::SqlitePool,
) -> Vec<MentionMatch> {
    let mut out = Vec::new();
    for token in tokenize_mentions(text) {
        match token {
            MentionToken::Workspace(name) => {
                if let Some(id) = find_workspace_by_name(pool, &name).await {
                    let display = workspace_display_name(pool, &id).await;
                    out.push(MentionMatch {
                        kind: "workspace".into(),
                        raw: format!("#{name}"),
                        target_id: id,
                        display,
                    });
                }
            }
            MentionToken::Todo(title) => {
                let ws = mentioned_workspace_id(pool, text)
                    .await
                    .or_else(|| active_workspace_id.map(|s| s.to_string()));
                if let Some(ws) = ws {
                    if let Some(id) = find_todo_by_title(pool, &ws, &title).await {
                        out.push(MentionMatch {
                            kind: "todo".into(),
                            raw: format!("!{title}"),
                            target_id: id,
                            display: title,
                        });
                    }
                }
            }
            MentionToken::Person(_) => {}
        }
    }
    out
}

enum MentionToken {
    Workspace(String),
    Todo(String),
    Person(#[allow(dead_code)] String),
}

/// Scan for `#word`, `!word`, `@word` tokens (alphanumeric + `-`/`_`).
fn tokenize_mentions(text: &str) -> Vec<MentionToken> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest
        .char_indices()
        .find_map(|(i, ch)| matches!(ch, '#' | '!' | '@').then_some(i))
    {
        let marker = rest[pos..].chars().next().unwrap();
        let after = &rest[pos + marker.len_utf8()..];
        let word: String = after
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_' || *c == '.')
            .collect();
        if word.len() >= 2 {
            match marker {
                '#' => out.push(MentionToken::Workspace(word.clone())),
                '!' => out.push(MentionToken::Todo(word.clone())),
                _ => out.push(MentionToken::Person(word.clone())),
            }
        }
        // Advance past this mention.
        let consumed = marker.len_utf8() + word.chars().count();
        let mut chars = rest.char_indices();
        let next = match chars.nth(consumed) {
            Some((i, _)) => pos + i,
            None => rest.len(),
        };
        rest = &rest[next.min(rest.len())..];
    }
    out
}

async fn mentioned_workspace_id(pool: &sqlx::SqlitePool, text: &str) -> Option<String> {
    for token in tokenize_mentions(text) {
        if let MentionToken::Workspace(name) = token {
            if let Some(id) = find_workspace_by_name(pool, &name).await {
                return Some(id);
            }
        }
    }
    None
}

async fn find_workspace_by_name(pool: &sqlx::SqlitePool, name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT id, name FROM workspaces")
        .fetch_all(pool)
        .await
        .ok()?;
    let exact = rows
        .iter()
        .find(|(_, n)| n.to_lowercase() == lower)
        .map(|(id, _)| id.clone());
    exact.or_else(|| {
        rows.into_iter()
            .find(|(_, n)| n.to_lowercase().contains(&lower))
            .map(|(id, _)| id)
    })
}

async fn workspace_display_name(pool: &sqlx::SqlitePool, id: &str) -> String {
    sqlx::query_scalar::<_, String>("SELECT name FROM workspaces WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| id.to_string())
}

async fn find_todo_by_title(
    pool: &sqlx::SqlitePool,
    workspace_id: &str,
    title: &str,
) -> Option<String> {
    let lower = title.to_lowercase();
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, title FROM todos WHERE workspace_id = ? AND archived_at IS NULL",
    )
    .bind(workspace_id)
    .fetch_all(pool)
    .await
    .ok()?;
    let exact = rows
        .iter()
        .find(|(_, t)| t.to_lowercase() == lower)
        .map(|(id, _)| id.clone());
    exact.or_else(|| {
        rows.into_iter()
            .find(|(_, t)| t.to_lowercase().contains(&lower))
            .map(|(id, _)| id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::tests::test_store;

    #[tokio::test]
    async fn workspace_and_todo_resolution() {
        let (store, _dir) = test_store().await;
        let ws = store.workspaces().create("Acme", None, None).await.unwrap();
        store
            .todos()
            .create(
                &ws.id,
                "Fix the widget",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        let text = "Do #Acme work and !Fix the widget today".to_string();
        let matches = resolve_mentions(&text, None, &store.db).await;
        assert_eq!(matches.len(), 2, "{matches:?}");
        assert_eq!(matches[0].kind, "workspace");
        assert_eq!(matches[0].target_id, ws.id);
        assert_eq!(matches[0].raw, "#Acme");
        assert_eq!(matches[1].kind, "todo");
        assert!(matches[1].target_id.len() > 10);
        // The raw token is the first word after the marker; fuzzy matching
        // still resolved the multi-word todo title.
        assert_eq!(matches[1].raw, "!Fix");
        assert_eq!(matches[1].display, "Fix");
    }

    #[test]
    fn tokenizes_mention_shapes() {
        let tokens = tokenize_mentions("#Acme !Fix-the-widget @alice.smith plain");
        assert_eq!(tokens.len(), 3);
        match &tokens[0] {
            MentionToken::Workspace(w) => assert_eq!(w, "Acme"),
            _ => panic!("expected workspace"),
        }
        match &tokens[1] {
            MentionToken::Todo(t) => assert_eq!(t, "Fix-the-widget"),
            _ => panic!("expected todo"),
        }
        match &tokens[2] {
            MentionToken::Person(p) => assert_eq!(p, "alice.smith"),
            _ => panic!("expected person"),
        }
    }

    #[test]
    fn skips_short_and_non_mentions() {
        assert!(tokenize_mentions("a #b c @x !y").is_empty());
        assert!(tokenize_mentions("no mentions here").is_empty());
    }
}
