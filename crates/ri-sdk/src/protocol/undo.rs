use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoChangeKind {
    Created,
    Modified,
    Deleted,
}

impl UndoChangeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "created" => Self::Created,
            "deleted" => Self::Deleted,
            _ => Self::Modified,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoFileChangeSummary {
    pub id: i64,
    pub rel_path: String,
    pub kind: UndoChangeKind,
    #[serde(default)]
    pub undone: bool,
    #[serde(default)]
    pub bytes_delta: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoStepSummary {
    pub step_id: i64,
    pub tool: String,
    pub label: String,
    pub created_at: String,
    #[serde(default)]
    pub undone: bool,
    #[serde(default)]
    pub changes: Vec<UndoFileChangeSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoTurnSummary {
    pub turn_id: String,
    pub session_id: String,
    pub workspace: String,
    pub label: String,
    pub created_at: String,
    #[serde(default)]
    pub undone: bool,
    #[serde(default)]
    pub file_count: usize,
    #[serde(default)]
    pub steps: Vec<UndoStepSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoConflict {
    pub rel_path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoActionResult {
    pub ok: bool,
    pub session_id: String,
    pub action: String,
    #[serde(default)]
    pub reverted_files: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<UndoConflict>,
    pub message: String,
}
