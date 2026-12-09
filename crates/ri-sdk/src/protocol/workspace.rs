use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceData {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub root_dir: String,
    #[serde(default)]
    pub ssh_command: String,
    #[serde(default = "default_true")]
    pub digests_enabled: bool,
    pub columns: Vec<String>,
    pub context_md: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub root_dir: String,
    #[serde(default)]
    pub ssh_command: String,
    pub session_count: u64,
    pub open_todo_count: u64,
    pub due_todo_count: u64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContextVersion {
    pub id: i64,
    pub workspace_id: String,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceSession {
    pub session_id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub is_pinned: bool,
    pub is_archived: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoLink {
    pub kind: String,
    pub target_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TodoData {
    pub id: String,
    pub workspace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_todo_id: Option<String>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub column: String,
    pub priority: i32,
    pub sort_order: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_email_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<TodoLink>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_todos: Option<Vec<TodoData>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchResult {
    pub kind: String,
    pub workspace_id: String,
    pub workspace_name: String,
    pub title: String,
    pub snippet: String,
    pub ref_id: String,
    pub updated_at: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MentionMatch {
    pub kind: String,
    pub raw: String,
    pub target_id: String,
    pub display: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceFileData {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceFileAction {
    List,
    Upload,
    Delete,
    Restore,
    Diff,
}

/// The working-tree diff of a workspace or of one of its session worktrees.
///
/// The patch itself travels as one raw unified-diff string (`diff`) exactly as
/// `git diff --no-color --no-ext-diff -U3 HEAD` prints it; clients parse it
/// themselves. Nothing here is a parsed diff.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceDiffData {
    pub workspace_id: String,
    /// False when the resolved directory is not inside a git working tree; the
    /// remaining fields are then empty and `error` stays `None`.
    #[serde(default)]
    pub is_git_repo: bool,
    /// Canonical directory that was diffed: the session worktree's working
    /// directory when a worktree was resolved, otherwise the workspace root.
    #[serde(default)]
    pub root_dir: String,
    /// Current branch, absent for a detached HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Raw unified diff of every tracked change against `HEAD` (staged and
    /// unstaged). Cut at the server's patch cap; see `truncated`.
    #[serde(default)]
    pub diff: String,
    /// `git diff --stat` of the same change set, for a compact summary.
    #[serde(default)]
    pub stat: String,
    /// Untracked paths as `git status --porcelain` reports them.
    #[serde(default)]
    pub untracked: Vec<String>,
    /// True when `diff` was cut at the server-side patch cap.
    #[serde(default)]
    pub truncated: bool,
    /// Why the diff could not be produced, when git itself failed. The
    /// envelope-level failure (unknown workspace, git not runnable) arrives as
    /// `workspace_file_action_failed` instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "args")]
pub enum WorkspaceFileActionPayload {
    #[serde(rename = "list_workspace_files")]
    ListWorkspaceFiles {
        workspace_id: String,
        #[serde(default)]
        path: Option<String>,
    },

    #[serde(rename = "upload_workspace_file")]
    UploadWorkspaceFile {
        workspace_id: String,
        #[serde(default)]
        path: Option<String>,
        name: String,
        data_b64: String,
    },

    #[serde(rename = "delete_workspace_file")]
    DeleteWorkspaceFile { workspace_id: String, path: String },

    #[serde(rename = "restore_workspace_file")]
    RestoreWorkspaceFile { workspace_id: String, path: String },

    /// Read the working-tree diff of a workspace, or of the worktree that one
    /// of its sessions works in when `session_id` names such a session.
    #[serde(rename = "get_workspace_diff")]
    GetWorkspaceDiff {
        workspace_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "args")]
pub enum WorkspaceActionPayload {
    #[serde(rename = "list_workspaces")]
    ListWorkspaces,

    #[serde(rename = "create_workspace")]
    CreateWorkspace {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        columns: Option<Vec<String>>,
    },

    #[serde(rename = "get_workspace")]
    GetWorkspace { workspace_id: String },

    #[serde(rename = "update_workspace")]
    UpdateWorkspace {
        workspace_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        columns: Option<Vec<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        digests_enabled: Option<bool>,
    },

    #[serde(rename = "archive_workspace")]
    ArchiveWorkspace { workspace_id: String },

    #[serde(rename = "delete_workspace")]
    DeleteWorkspace {
        workspace_id: String,
        #[serde(default)]
        confirmed: bool,
    },

    #[serde(rename = "save_context")]
    SaveContext {
        workspace_id: String,
        content: String,
    },

    #[serde(rename = "get_context_versions")]
    GetContextVersions { workspace_id: String },

    #[serde(rename = "restore_context")]
    RestoreContext {
        workspace_id: String,
        version_id: i64,
    },

    #[serde(rename = "list_workspace_sessions")]
    ListWorkspaceSessions { workspace_id: String },

    #[serde(rename = "list_server_directories")]
    ListServerDirectories {
        #[serde(default)]
        path: String,
    },

    #[serde(rename = "connect_ssh")]
    ConnectSsh { command: String },

    #[serde(rename = "list_remote_directories")]
    ListRemoteDirectories {
        command: String,
        #[serde(default)]
        path: String,
    },

    #[serde(rename = "register_ssh_workspace")]
    RegisterSshWorkspace {
        command: String,
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },

    #[serde(rename = "register_workspace")]
    RegisterWorkspace {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },

    #[serde(rename = "repoint_workspace")]
    RepointWorkspace { workspace_id: String, path: String },

    #[serde(rename = "get_agents_md")]
    GetAgentsMd { workspace_id: String },

    #[serde(rename = "save_agents_md")]
    SaveAgentsMd {
        workspace_id: String,
        content: String,
    },

    #[serde(rename = "archive_session")]
    ArchiveSession { session_id: String },

    #[serde(rename = "unarchive_session")]
    UnarchiveSession { session_id: String },

    #[serde(rename = "clone_github_workspace")]
    CloneGithubWorkspace { spec: String },

    #[serde(rename = "push_github_workspace")]
    PushGithubWorkspace { workspace_id: String },

    #[serde(rename = "start_github_login")]
    StartGithubLogin,

    #[serde(rename = "list_github_repos")]
    ListGithubRepos,

    #[serde(rename = "fork_github_workspace")]
    ForkGithubWorkspace { spec: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerDirectoryEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "args")]
pub enum TodoActionPayload {
    #[serde(rename = "create_todo")]
    CreateTodo {
        workspace_id: String,
        title: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        notes: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        column: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        priority: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        due_date: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent_todo_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        links: Option<Vec<TodoLink>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_email_id: Option<String>,
    },

    #[serde(rename = "list_todos")]
    ListTodos { workspace_id: String },

    #[serde(rename = "update_todo")]
    UpdateTodo {
        todo_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        notes: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        column: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        priority: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        due_date: Option<String>,
    },

    #[serde(rename = "move_todo")]
    MoveTodo {
        todo_id: String,
        column: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        sort_order: Option<f64>,
    },

    #[serde(rename = "complete_todo")]
    CompleteTodo { todo_id: String, completed: bool },

    #[serde(rename = "archive_todo")]
    ArchiveTodo { todo_id: String },

    #[serde(rename = "delete_todo")]
    DeleteTodo {
        todo_id: String,
        #[serde(default)]
        confirmed: bool,
    },

    #[serde(rename = "undo_todo")]
    UndoTodo { todo_id: String },
}
