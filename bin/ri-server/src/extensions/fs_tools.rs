//! Ultra-fast, cache-aligned native file and search tools backed by the
//! session's persistent in-cage `ri-cage-worker` (`fff-search` + SIMD
//! `memchr` line-offset cache).
//!
//! All five tools (`read`, `write`, `edit`, `find`, `grep`) execute inside the
//! exact same OS kernel sandbox (macOS Seatbelt, Linux eBPF `ripd`, or opted-in
//! FullHost / Credential Guard) as `bash`, while avoiding per-call shell/fork
//! overhead for high-throughput LLMs (300+ tok/s).

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use ri_cage_abi::worker::{
    EditHunk, FindMode, GrepCaseMode, GrepOutputMode, GrepSearchMode, ReadFileSpec, WorkerOp,
};
use ri_sdk::extension::{Extension, ToolArguments, ToolContext, ToolManifest, ToolResult};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::contained::CagedWorkspace;
use crate::cage::CageCoordinator;

async fn run_in_worker(
    coordinator: &CageCoordinator,
    tool_name: &str,
    op: WorkerOp,
    ctx: &ToolContext,
) -> Result<ToolResult> {
    let Some(session_id) = ctx.session_id.as_deref() else {
        return Ok(ToolResult::error(
            "[ri-cage] tool execution requires a session id",
        ));
    };
    let workspace = match CagedWorkspace::existing(ctx) {
        Ok(ws) => ws.path().to_path_buf(),
        Err(_) if ctx.working_dir.is_dir() => ctx.working_dir.clone(),
        Err(err) => return Err(err),
    };
    coordinator
        .run_worker_op(
            session_id,
            &workspace,
            tool_name,
            op,
            ctx.timeout_secs.clamp(15, 120),
            &ctx.cancel_token,
        )
        .await
}

// ── read ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct ReadFileInput {
    /// Path relative to the session workspace (or absolute path within policy).
    path: String,
    /// Optional 1-indexed starting line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offset: Option<usize>,
    /// Optional maximum number of lines to return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct ReadArgs {
    /// File path to read (relative to the workspace). Omit when using `files`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// Optional 1-indexed starting line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offset: Option<usize>,
    /// Optional number of lines to return starting at `offset`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<usize>,
    /// Read multiple files (with optional per-file `offset`/`limit`) in a single call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    files: Option<Vec<ReadFileInput>>,
}

#[derive(Clone)]
pub struct ReadExtension {
    coordinator: Arc<CageCoordinator>,
}

impl ReadExtension {
    pub fn with_coordinator(coordinator: Arc<CageCoordinator>) -> Self {
        Self { coordinator }
    }
}

#[async_trait]
impl Extension for ReadExtension {
    fn name(&self) -> &str {
        "read"
    }

    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "read".to_string(),
            description: "Read one or more UTF-8 text files from the cached in-cage worker with 1-indexed line numbers and zero truncation. Always use this instead of bash `cat`, `head`, `tail`, `nl`, or `sed`. Parallel-safe and microsecond-fast on repeated reads; pass `files` to batch multiple files in one call.".to_string(),
            parameters: schemars::schema_for!(ReadArgs),
        }
    }

    fn is_available(&self) -> bool {
        self.coordinator.is_available()
    }

    fn parallel_safe(&self, _args: &ToolArguments) -> bool {
        true
    }

    async fn execute(&self, args: ToolArguments, ctx: &ToolContext) -> Result<ToolResult> {
        let args: ReadArgs = serde_json::from_str(args.as_str())?;
        let op = WorkerOp::Read {
            path: args.path,
            offset: args.offset,
            limit: args.limit,
            files: args.files.map(|list| {
                list.into_iter()
                    .map(|f| ReadFileSpec {
                        path: f.path,
                        offset: f.offset,
                        limit: f.limit,
                    })
                    .collect()
            }),
        };
        run_in_worker(&self.coordinator, "read", op, ctx).await
    }
}

// ── write ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct WriteArgs {
    /// File path to create or overwrite (relative to the workspace).
    path: String,
    /// Complete UTF-8 file contents to write atomically.
    content: String,
}

#[derive(Clone)]
pub struct WriteExtension {
    coordinator: Arc<CageCoordinator>,
}

impl WriteExtension {
    pub fn with_coordinator(coordinator: Arc<CageCoordinator>) -> Self {
        Self { coordinator }
    }
}

#[async_trait]
impl Extension for WriteExtension {
    fn name(&self) -> &str {
        "write"
    }

    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "write".to_string(),
            description: "Atomically create or overwrite a UTF-8 file inside the session cage (creates missing parent directories, updates the in-memory search index immediately, and returns a unified diff). Always use this instead of bash `echo >`, `cat <<EOF`, or `tee`.".to_string(),
            parameters: schemars::schema_for!(WriteArgs),
        }
    }

    fn is_available(&self) -> bool {
        self.coordinator.is_available()
    }

    async fn execute(&self, args: ToolArguments, ctx: &ToolContext) -> Result<ToolResult> {
        let args: WriteArgs = serde_json::from_str(args.as_str())?;
        let op = WorkerOp::Write {
            path: args.path,
            content: args.content,
        };
        run_in_worker(&self.coordinator, "write", op, ctx).await
    }
}

// ── edit ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct EditHunkInput {
    /// Exact text to find in the file.
    old_string: String,
    /// Replacement text.
    new_string: String,
    /// Replace every occurrence instead of requiring a unique match.
    #[serde(default)]
    replace_all: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct EditArgs {
    /// File path to edit (relative to the workspace).
    path: String,
    /// Exact text to replace (for single-hunk edits; omit when using `edits`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    old_string: Option<String>,
    /// Replacement text (for single-hunk edits; omit when using `edits`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new_string: Option<String>,
    /// Replace every occurrence of `old_string` (default: false, requires unique match).
    #[serde(default)]
    replace_all: bool,
    /// Apply multiple sequential replacements to the same file atomically in one call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edits: Option<Vec<EditHunkInput>>,
}

#[derive(Clone)]
pub struct EditExtension {
    coordinator: Arc<CageCoordinator>,
}

impl EditExtension {
    pub fn with_coordinator(coordinator: Arc<CageCoordinator>) -> Self {
        Self { coordinator }
    }
}

#[async_trait]
impl Extension for EditExtension {
    fn name(&self) -> &str {
        "edit"
    }

    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "edit".to_string(),
            description: "Apply exact single or multi-hunk search-and-replace edits to a file atomically inside the session cage, updating the search index immediately and returning a unified diff. Always use this instead of bash `sed`, `awk`, or `perl -i`.".to_string(),
            parameters: schemars::schema_for!(EditArgs),
        }
    }

    fn is_available(&self) -> bool {
        self.coordinator.is_available()
    }

    async fn execute(&self, args: ToolArguments, ctx: &ToolContext) -> Result<ToolResult> {
        let args: EditArgs = serde_json::from_str(args.as_str())?;
        let op = WorkerOp::Edit {
            path: args.path,
            old_string: args.old_string,
            new_string: args.new_string,
            replace_all: args.replace_all,
            edits: args.edits.map(|list| {
                list.into_iter()
                    .map(|h| EditHunk {
                        old_string: h.old_string,
                        new_string: h.new_string,
                        replace_all: h.replace_all,
                    })
                    .collect()
            }),
        };
        run_in_worker(&self.coordinator, "edit", op, ctx).await
    }
}

// ── find ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct FindArgs {
    /// Fuzzy file-path query ranked by fff-search (e.g. `prompt_run`, `cage/runner`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    query: Option<String>,
    /// Glob pattern over indexed paths (e.g. `*.rs`, `src/**/*.ts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    glob: Option<String>,
    /// Regular expression matched against relative file paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    regex: Option<String>,
    /// Optional subdirectory or file path prefix to restrict results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// Multiple directory or file paths to list or aggregate in a single grouped call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paths: Option<Vec<String>>,
    /// Directory depth limit (`1` lists immediate files and subdirectories like `ls -1`; in `mode: "stats"` sets the aggregation bucket depth, default `1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    depth: Option<usize>,
    /// Output mode: `files` (default), `dirs` (list subdirectories up to `depth`), or `stats` (aggregate file counts, exact line counts, and byte sizes per directory from RAM in <1ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    /// When true, include exact line counts and byte sizes for each file or directory (replaces `wc -l` and `du`).
    #[serde(default)]
    include_stats: bool,
    /// Maximum number of entries to return (default: 200).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_results: Option<usize>,
}

#[derive(Clone)]
pub struct FindExtension {
    coordinator: Arc<CageCoordinator>,
}

impl FindExtension {
    pub fn with_coordinator(coordinator: Arc<CageCoordinator>) -> Self {
        Self { coordinator }
    }
}

#[async_trait]
impl Extension for FindExtension {
    fn name(&self) -> &str {
        "find"
    }

    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "find".to_string(),
            description: "Sub-millisecond fuzzy, glob, or regex file finder, directory lister, and in-RAM codebase aggregator powered by the session's fff-search index. Supports `mode: \"stats\"` (per-directory file count, exact line count, and size), `mode: \"dirs\"`, `depth: 1` (shallow `ls -1`-style listing), `paths: [...]` (batch multiple directories/files in one call), and `include_stats: true` (exact per-file/dir line counts). Always use this instead of bash `find`, `fd`, `ls`, `tree`, `wc -l`, or shell loops over directories. Respects .gitignore and is parallel-safe.".to_string(),
            parameters: schemars::schema_for!(FindArgs),
        }
    }

    fn is_available(&self) -> bool {
        self.coordinator.is_available()
    }

    fn parallel_safe(&self, _args: &ToolArguments) -> bool {
        true
    }

    async fn execute(&self, args: ToolArguments, ctx: &ToolContext) -> Result<ToolResult> {
        let args: FindArgs = serde_json::from_str(args.as_str())?;
        let mode = match args.mode.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None | Some("files") => Some(FindMode::Files),
            Some("dirs" | "directories") => Some(FindMode::Dirs),
            Some("stats" | "summary" | "count") => Some(FindMode::Stats),
            Some(other) => {
                return Ok(ToolResult::error(format!(
                    "unknown find mode `{other}`; use files, dirs, or stats"
                )));
            }
        };
        let op = WorkerOp::Find {
            query: args.query,
            glob: args.glob,
            regex: args.regex,
            path: args.path,
            paths: args.paths,
            depth: args.depth,
            mode,
            include_stats: args.include_stats,
            max_results: args.max_results,
        };
        run_in_worker(&self.coordinator, "find", op, ctx).await
    }
}

// ── grep ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct GrepArgs {
    /// Text or regex query to search for (supports fff path/extension filters too).
    #[serde(default, alias = "pattern", skip_serializing_if = "Option::is_none")]
    query: Option<String>,
    /// Search multiple literal patterns in a single Aho-Corasick pass (OR semantics).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patterns: Option<Vec<String>>,
    /// Optional subdirectory or file prefix to restrict matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// Optional file glob filter (e.g. `*.rs`, `src/**/*.tsx`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    glob: Option<String>,
    /// Matching mode: `auto` (default), `literal`, `regex`, or `fuzzy`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    /// Case handling: `smart` (default), `sensitive`, or `insensitive`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    case_mode: Option<String>,
    /// Symmetric context lines before and after each match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<usize>,
    /// Context lines before each match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_context: Option<usize>,
    /// Context lines after each match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after_context: Option<usize>,
    /// When true, return only lines that look like symbol definitions (`fn`, `struct`, `class`, etc.).
    #[serde(default)]
    definitions_only: bool,
    /// Output format: `content` (default), `files_with_matches`, or `count`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output_mode: Option<String>,
    /// Maximum matches to return (default: 500).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_results: Option<usize>,
}

#[derive(Clone)]
pub struct GrepExtension {
    coordinator: Arc<CageCoordinator>,
}

impl GrepExtension {
    pub fn with_coordinator(coordinator: Arc<CageCoordinator>) -> Self {
        Self { coordinator }
    }
}

#[async_trait]
impl Extension for GrepExtension {
    fn name(&self) -> &str {
        "grep"
    }

    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "grep".to_string(),
            description: "Sub-millisecond 64-byte cache-aligned in-RAM trigram + SIMD content search inside the session cage (supports literal, regex, fuzzy, multi-pattern `patterns`, `definitions_only`, and context lines with full untruncated output). Always use this instead of bash `grep`, `rg`, or `ag`. Parallel-safe.".to_string(),
            parameters: schemars::schema_for!(GrepArgs),
        }
    }

    fn is_available(&self) -> bool {
        self.coordinator.is_available()
    }

    fn parallel_safe(&self, _args: &ToolArguments) -> bool {
        true
    }

    async fn execute(&self, args: ToolArguments, ctx: &ToolContext) -> Result<ToolResult> {
        let args: GrepArgs = serde_json::from_str(args.as_str())?;
        let mode = match args.mode.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None | Some("auto") => Some(GrepSearchMode::Auto),
            Some("literal" | "plain" | "fixed") => Some(GrepSearchMode::Literal),
            Some("regex") => Some(GrepSearchMode::Regex),
            Some("fuzzy") => Some(GrepSearchMode::Fuzzy),
            Some(other) => {
                return Ok(ToolResult::error(format!(
                    "unknown grep mode `{other}`; use auto, literal, regex, or fuzzy"
                )));
            }
        };
        let case_mode = match args
            .case_mode
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None | Some("smart") => Some(GrepCaseMode::Smart),
            Some("sensitive") => Some(GrepCaseMode::Sensitive),
            Some("insensitive") => Some(GrepCaseMode::Insensitive),
            Some(other) => {
                return Ok(ToolResult::error(format!(
                    "unknown grep case_mode `{other}`; use smart, sensitive, or insensitive"
                )));
            }
        };
        let output_mode = match args
            .output_mode
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None | Some("content") => Some(GrepOutputMode::Content),
            Some("files_with_matches" | "files") => Some(GrepOutputMode::FilesWithMatches),
            Some("count") => Some(GrepOutputMode::Count),
            Some(other) => {
                return Ok(ToolResult::error(format!(
                    "unknown grep output_mode `{other}`; use content, files_with_matches, or count"
                )));
            }
        };
        let op = WorkerOp::Grep {
            query: args.query,
            patterns: args.patterns,
            path: args.path,
            glob: args.glob,
            mode,
            case_mode,
            context: args.context,
            before_context: args.before_context,
            after_context: args.after_context,
            definitions_only: args.definitions_only,
            output_mode,
            max_results: args.max_results,
        };
        run_in_worker(&self.coordinator, "grep", op, ctx).await
    }
}

#[cfg(all(test, target_os = "macos", feature = "macos-sandbox"))]
mod tests {
    use super::*;
    use crate::cage::CageConfig;
    use std::collections::HashMap;
    use std::time::Instant;

    fn test_ctx(workspace: &std::path::Path, session_id: &str) -> ToolContext {
        ToolContext {
            working_dir: workspace.to_path_buf(),
            env: HashMap::new(),
            cancel_token: tokio_util::sync::CancellationToken::new(),
            timeout_secs: 30,
            progress_tx: None,
            engine_event_tx: None,
            session_id: Some(session_id.to_string()),
            current_tool_call_id: None,
            provider_name: None,
            provider_api_url: None,
            provider_api_key: None,
            provider_model: None,
            last_screenshot_path: None,
        }
    }

    #[tokio::test]
    async fn macos_caged_worker_tools_end_to_end_parallel_untruncated_and_sandboxed() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        // Write an outside secret file that Seatbelt MUST deny to the worker.
        let secret_path = outside.join("secret.txt");
        std::fs::write(&secret_path, "TOP_SECRET_OUTSIDE_DATA").unwrap();

        // Write workspace fixtures including a large file (>64 KiB) and a long line (>2 KiB).
        let long_line = format!("pub fn needle_long_line() -> &'static str {{ \"{}\" }}", "x".repeat(2048));
        std::fs::write(
            workspace.join("src/engine.rs"),
            format!("// header\n{long_line}\npub fn secondary_marker() {{}}\n"),
        )
        .unwrap();
        let mut big = String::new();
        for i in 1..=2500 {
            big.push_str(&format!("line-{i:04}: payload-alpha-beta-gamma-delta\n"));
        }
        std::fs::write(workspace.join("src/big.txt"), &big).unwrap();

        let undo_store = root.path().join("undo-store");
        let cage = Arc::new(CageCoordinator::new(CageConfig {
            scratch_dir: root.path().join("scratch"),
            audit_dir: root.path().join("audit"),
            protected_paths: vec![undo_store.clone()],
            ..Default::default()
        }));
        if !cage.is_available() {
            return;
        }
        if crate::cage::worker::resolve_worker_binary().is_err() {
            eprintln!("skipping caged worker e2e: ri-cage-worker binary not built yet");
            return;
        }

        let undo_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::cage::UndoTracker::init_schema(&undo_pool)
            .await
            .unwrap();
        let undo_tracker = Arc::new(crate::cage::UndoTracker::new(undo_pool, undo_store.clone()));
        cage.attach_undo_tracker(Arc::clone(&undo_tracker));

        let read_ext = ReadExtension::with_coordinator(Arc::clone(&cage));
        let write_ext = WriteExtension::with_coordinator(Arc::clone(&cage));
        let edit_ext = EditExtension::with_coordinator(Arc::clone(&cage));
        let find_ext = FindExtension::with_coordinator(Arc::clone(&cage));
        let grep_ext = GrepExtension::with_coordinator(Arc::clone(&cage));

        let ctx = test_ctx(&workspace, "e2e-worker-sess");

        // 1. Cold read of big file (>64 KiB) must return ALL 2500 lines with zero truncation.
        let res = read_ext
            .execute(ToolArguments::new(r#"{"path":"src/big.txt"}"#), &ctx)
            .await
            .unwrap();
        assert!(res.is_success(), "read big.txt failed: {res:?}");
        assert!(res.output.contains("line-0001: payload-alpha-beta-gamma-delta"));
        assert!(res.output.contains("line-2500: payload-alpha-beta-gamma-delta"));
        assert!(!res.output.contains("truncated"));

        // 2. Warm cached parallel reads execute concurrently over the same persistent worker.
        let t0 = Instant::now();
        let (r1, r2, r3, r4) = tokio::join!(
            read_ext.execute(
                ToolArguments::new(r#"{"path":"src/big.txt","offset":1000,"limit":5}"#),
                &ctx
            ),
            read_ext.execute(
                ToolArguments::new(r#"{"path":"src/engine.rs"}"#),
                &ctx
            ),
            find_ext.execute(ToolArguments::new(r#"{"query":"engine"}"#), &ctx),
            grep_ext.execute(
                ToolArguments::new(r#"{"query":"needle_long_line"}"#),
                &ctx
            ),
        );
        let elapsed = t0.elapsed();
        let (r1, r2, r3, r4) = (r1.unwrap(), r2.unwrap(), r3.unwrap(), r4.unwrap());
        assert!(r1.is_success() && r1.output.contains("line-1000:") && r1.output.contains("line-1004:"));
        assert!(r2.is_success() && r2.output.contains(&long_line));
        assert!(r3.is_success() && r3.output.contains("src/engine.rs"), "find: {r3:?}");
        assert!(
            r4.is_success() && r4.output.contains(&long_line),
            "grep must return full untruncated >2KiB line: len={}",
            r4.output.len()
        );
        eprintln!("4 parallel warm worker calls completed in {elapsed:?}");

        // 3. Write & Edit update disk, cache, and fff index synchronously with diff presentation.
        let w = write_ext
            .execute(
                ToolArguments::new(
                    r#"{"path":"src/created.rs","content":"pub fn hello() -> u32 {\n    1\n}\n"}"#,
                ),
                &ctx,
            )
            .await
            .unwrap();
        assert!(w.is_success(), "write failed: {w:?}");
        assert!(w.presentation.is_some());

        let e = edit_ext
            .execute(
                ToolArguments::new(
                    r#"{"path":"src/created.rs","old_string":"    1","new_string":"    42"}"#,
                ),
                &ctx,
            )
            .await
            .unwrap();
        assert!(e.is_success(), "edit failed: {e:?}");
        assert!(e.output.contains("+    42"));

        let g_after_edit = grep_ext
            .execute(
                ToolArguments::new(r#"{"patterns":["secondary_marker","42"]}"#),
                &ctx,
            )
            .await
            .unwrap();
        assert!(
            g_after_edit.is_success()
                && g_after_edit.output.contains("src/engine.rs")
                && g_after_edit.output.contains("src/created.rs"),
            "multi-grep failed: {g_after_edit:?}"
        );

        let stats = find_ext
            .execute(
                ToolArguments::new(r#"{"mode":"stats","depth":1}"#),
                &ctx,
            )
            .await
            .unwrap();
        assert!(
            stats.is_success()
                && stats.output.contains("src/")
                && stats.output.contains("3 files")
                && stats.output.contains("2506 lines"),
            "find stats failed: {stats:?}"
        );

        let multi_list = find_ext
            .execute(
                ToolArguments::new(
                    r#"{"paths":["src","."],"depth":1,"include_stats":true}"#,
                ),
                &ctx,
            )
            .await
            .unwrap();
        assert!(
            multi_list.is_success()
                && multi_list.output.contains("=== src ===")
                && multi_list.output.contains("=== . ===")
                && multi_list.output.contains("src/big.txt")
                && multi_list.output.contains("2500 lines"),
            "find multi-path list failed: {multi_list:?}"
        );

        // 4. Seatbelt kernel enforcement MUST deny reading outside the workspace!
        let outside_args = serde_json::to_string(&ReadArgs {
            path: Some(secret_path.display().to_string()),
            offset: None,
            limit: None,
            files: None,
        })
        .unwrap();
        let denied = read_ext
            .execute(ToolArguments::new(outside_args), &ctx)
            .await
            .unwrap();
        assert!(
            !denied.is_success(),
            "Seatbelt MUST block reading outside workspace: {denied:?}"
        );
        assert!(
            !denied.output.contains("TOP_SECRET_OUTSIDE_DATA"),
            "outside secret leaked!"
        );

        // 5. External mutation via `bash` is automatically synced into `fff-search`.
        let bash_res = cage
            .run_caged(
                "e2e-worker-sess",
                &workspace,
                "echo 'pub fn from_bash_magic() {}' > src/from_bash.rs",
                10,
            )
            .await
            .unwrap();
        assert!(bash_res.is_success(), "bash failed: {bash_res:?}");

        // Allow the background fire-and-forget Sync to complete, then find/grep it.
        let mut found = false;
        for _ in 0..20 {
            let f = find_ext
                .execute(ToolArguments::new(r#"{"query":"from_bash"}"#), &ctx)
                .await
                .unwrap();
            if f.is_success() && f.output.contains("src/from_bash.rs") {
                found = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(found, "fff-search index should pick up file created by bash");

        // 6. Tracked turn with caged `bash rm -f src/engine.rs` + `edit` -> one-click Undo
        // restores deleted file from out-of-cage CoW backup and resyncs worker index.
        let orig_engine = std::fs::read_to_string(workspace.join("src/engine.rs")).unwrap();
        undo_tracker.begin_turn("e2e-worker-sess", &workspace, "Accidental delete");
        let rm_res = cage
            .run_caged(
                "e2e-worker-sess",
                &workspace,
                "rm -f src/engine.rs",
                10,
            )
            .await
            .unwrap();
        assert!(rm_res.is_success(), "rm failed: {rm_res:?}");
        assert!(!workspace.join("src/engine.rs").exists());

        // Caged bash MUST NOT be able to tamper with the out-of-cage undo store!
        let tamper = cage
            .run_caged(
                "e2e-worker-sess",
                &workspace,
                &format!("rm -rf '{}'", undo_store.display()),
                10,
            )
            .await
            .unwrap();
        assert!(undo_store.join("blobs").exists(), "undo store must survive caged rm -rf: {tamper:?}");

        let (undo_res, ws_to_sync) = undo_tracker
            .undo_turn("e2e-worker-sess", None, false)
            .await
            .unwrap();
        assert!(undo_res.ok, "undo_turn failed: {undo_res:?}");
        assert_eq!(
            std::fs::read_to_string(workspace.join("src/engine.rs")).unwrap(),
            orig_engine
        );
        if let Some(ws) = ws_to_sync {
            cage.mark_workspace_workers_dirty(&ws);
        }
        let g_restored = grep_ext
            .execute(
                ToolArguments::new(r#"{"pattern":"secondary_marker"}"#),
                &ctx,
            )
            .await
            .unwrap();
        assert!(
            g_restored.is_success() && g_restored.output.contains("src/engine.rs"),
            "worker grep must see restored file after undo: {g_restored:?}"
        );

        // Clean up persistent worker for session.
        cage.deprovision("e2e-worker-sess").await;
    }
}

