//! Workspace-domain protocol types: project workspaces, kanban todos,
//! `context.md`, inbox triage/routing and unified search.
//!
//! These are the wire types for the P2 "Workspaces" feature of the
//! ri-desktop plan (docs/plans/desktop-gpui-redesign.md). The server owns all
//! state; clients (gpui desktop, Electron during transition) are projections.

use serde::{Deserialize, Serialize};

// ── Workspaces ────────────────────────────────────────────────────────────

/// Full workspace record as stored server-side.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceData {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Registered server directory that IS this workspace (Q8a). Empty for
    /// workspaces that predate directory registration. For an SSH workspace
    /// this is the path *on the remote machine*.
    #[serde(default)]
    pub root_dir: String,
    /// The `ssh` command that reaches the machine holding `root_dir`, exactly
    /// as the person typed it (`ssh -p 2222 me@build-box`). Empty for a local
    /// workspace. A non-empty value makes `root_dir` a remote path.
    #[serde(default)]
    pub ssh_command: String,
    /// Weekly digests arrive as inbox items and auto-create todos (§5.5);
    /// per-workspace opt-out.
    #[serde(default = "default_true")]
    pub digests_enabled: bool,
    /// Kanban column names, in board order. Default: Backlog / To do / Doing / Done.
    pub columns: Vec<String>,
    /// Current `context.md` content ("" when the file does not exist yet).
    pub context_md: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
}

/// Lightweight workspace row for list views (sidebar, command palette).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Registered server directory that IS this workspace (Q8a). A remote
    /// path when `ssh_command` is non-empty.
    #[serde(default)]
    pub root_dir: String,
    /// SSH command for a remote workspace; empty for a local one.
    #[serde(default)]
    pub ssh_command: String,
    pub session_count: u64,
    /// Open (not done, not archived) todos on the board.
    pub open_todo_count: u64,
    /// Open todos due today or overdue.
    pub due_todo_count: u64,
    pub updated_at: String,
}

/// A stored version of a workspace's `context.md` (for undoable agent edits).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContextVersion {
    pub id: i64,
    pub workspace_id: String,
    pub content: String,
    pub created_at: String,
}

/// Session row scoped to a workspace (workspace grouping view).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceSession {
    pub session_id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub is_pinned: bool,
    pub is_archived: bool,
}

// ── Todos (kanban) ─────────────────────────────────────────────────────────

/// Link from a todo to a session, file or email.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoLink {
    /// "session" | "file" | "email"
    pub kind: String,
    pub target_id: String,
}

/// A kanban todo. Sub-todos are rendered via `sub_todos` (board shows parents
/// only; the desktop renders the checklist inside the parent card).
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
    /// 1 (urgent) .. 5 (low); 3 is default.
    pub priority: i32,
    pub sort_order: f64,
    /// RFC3339 date (no time) — e.g. "2026-08-20T00:00:00Z".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    /// ri session this todo was created from / drives.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Routed email that proposed this todo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_email_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<TodoLink>>,
    /// Direct sub-todos (one level for the checklist render).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_todos: Option<Vec<TodoData>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

// ── Unified search ─────────────────────────────────────────────────────────

/// One FTS5 hit across workspace content (todos, context.md, files, inbox).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchResult {
    /// "todo" | "context" | "file" | "inbox"
    pub kind: String,
    pub workspace_id: String,
    pub workspace_name: String,
    pub title: String,
    pub snippet: String,
    /// Entity id (todo id, inbox item id, file path, context version marker).
    pub ref_id: String,
    pub updated_at: String,
}

fn default_true() -> bool {
    true
}

/// A resolved @-mention (plan §6.4): `#workspace`, `!todo`, `@person`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MentionMatch {
    /// "workspace" | "todo" | "email"
    pub kind: String,
    /// The raw mention text as written (e.g. "#Acme").
    pub raw: String,
    /// Resolved id (workspace id, todo id, email address).
    pub target_id: String,
    /// Display name for rendering.
    pub display: String,
}

/// A workspace file row (FTS-indexed documents, plan §5.5).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceFileData {
    /// Path relative to the workspace dir (e.g. "shared/invoice.pdf").
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub updated_at: String,
}

/// Workspace file operation that produced a typed failure message.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceFileAction {
    List,
    Upload,
    Delete,
    Restore,
}

/// Workspace file operations: list the workspace dir, upload a document
/// (extracted + FTS-indexed server-side), delete a file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "args")]
pub enum WorkspaceFileActionPayload {
    #[serde(rename = "list_workspace_files")]
    ListWorkspaceFiles {
        workspace_id: String,
        /// Subdirectory relative to the workspace root ("" = root).
        /// `null` and a missing field both mean the workspace root. The field
        /// is always sent: an omitted Option used to reject the whole message.
        #[serde(default)]
        path: Option<String>,
    },

    #[serde(rename = "upload_workspace_file")]
    UploadWorkspaceFile {
        workspace_id: String,
        /// Relative target dir. `null` means `shared/`. Always sent, so an
        /// older server that requires the field still accepts the upload.
        #[serde(default)]
        path: Option<String>,
        name: String,
        /// Base64-encoded file bytes.
        data_b64: String,
    },

    #[serde(rename = "delete_workspace_file")]
    DeleteWorkspaceFile { workspace_id: String, path: String },

    /// Restore a trashed workspace file (§6.11 reversible deletes).
    #[serde(rename = "restore_workspace_file")]
    RestoreWorkspaceFile { workspace_id: String, path: String },
}

// ── Client action payloads ─────────────────────────────────────────────────

/// Workspace CRUD + context.md lifecycle.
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
        /// Custom columns (defaults to Backlog/To do/Doing/Done when absent).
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
        /// Per-workspace digest opt-out (§5.5).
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

    /// Human or agent edit of context.md. Versioned; size-capped server-side.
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
        /// Absolute path to list. Empty / omitted = server home directory.
        #[serde(default)]
        path: String,
    },

    /// Check an `ssh` command reaches a machine, and learn its home
    /// directory. The reply is `SshConnected`, or `SshOperationFailed`.
    #[serde(rename = "connect_ssh")]
    ConnectSsh { command: String },

    /// List subdirectories of `path` on the machine `command` reaches. An
    /// empty `path` lists the remote home directory. The reply is
    /// `RemoteDirectories`, or `SshOperationFailed`.
    #[serde(rename = "list_remote_directories")]
    ListRemoteDirectories {
        command: String,
        #[serde(default)]
        path: String,
    },

    /// Register a directory on the machine `command` reaches as a workspace.
    #[serde(rename = "register_ssh_workspace")]
    RegisterSshWorkspace {
        command: String,
        /// Absolute path on the remote machine.
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },

    #[serde(rename = "register_workspace")]
    RegisterWorkspace {
        /// Absolute directory path on the server.
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },

    #[serde(rename = "repoint_workspace")]
    RepointWorkspace { workspace_id: String, path: String },

    /// Read `agents.md` at the workspace directory root ("" when missing).
    #[serde(rename = "get_agents_md")]
    GetAgentsMd { workspace_id: String },

    /// Create or overwrite `agents.md` at the workspace directory root.
    #[serde(rename = "save_agents_md")]
    SaveAgentsMd {
        workspace_id: String,
        content: String,
    },

    /// Archive a session (stays visible in its workspace, plan §5.1/§6.12).
    #[serde(rename = "archive_session")]
    ArchiveSession { session_id: String },

    #[serde(rename = "unarchive_session")]
    UnarchiveSession { session_id: String },

    /// Clone a github.com repository and register it as a workspace.
    #[serde(rename = "clone_github_workspace")]
    CloneGithubWorkspace { spec: String },

    /// Publish the workspace through the GitHub Git database API. No force.
    #[serde(rename = "push_github_workspace")]
    PushGithubWorkspace { workspace_id: String },

    /// Start the GitHub device flow so the user can approve ri in the browser.
    #[serde(rename = "start_github_login")]
    StartGithubLogin,

    /// List repositories owned by the approved GitHub account.
    #[serde(rename = "list_github_repos")]
    ListGithubRepos,

    /// Fork `owner/repo` into the authorized account, then clone that fork.
    #[serde(rename = "fork_github_workspace")]
    ForkGithubWorkspace { spec: String },
}

/// One entry in a `list_server_directories` reply (directories only).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerDirectoryEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

/// Kanban todo CRUD — per-workspace.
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
        /// Set for sub-todos.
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

    /// Undo the last mutation on a todo (§6.11 per-entity history).
    #[serde(rename = "undo_todo")]
    UndoTodo { todo_id: String },
}
