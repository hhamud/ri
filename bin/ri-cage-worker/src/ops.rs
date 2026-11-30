//! Core file and search operations executed inside `ri-cage-worker`.
//!
//! File reads and writes run directly inside the OS kernel sandbox (macOS
//! Seatbelt or Linux eBPF `ripd`), so the kernel remains the sole security
//! boundary. File discovery and grep use `fff-search` (`FilePicker`) with
//! in-memory path arenas, bigram prefiltering, and mmap caching.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use fff_search::{
    AiGrepConfig, Casing, FFFMode, FilePicker, FilePickerOptions, FuzzySearchOptions, GrepMode,
    GrepSearchOptions, PaginationArgs, QueryParser, SharedFilePicker, SharedFrecency,
};
use globset::{GlobBuilder, GlobMatcher};
use regex::Regex;

use crate::cache::FileContentCache;
use crate::protocol::{
    EditHunk, FindMode, GrepCaseMode, GrepOutputMode, GrepSearchMode, ReadFileSpec, WorkerOp,
    WorkerPresentation, WorkerRequest, WorkerResponse,
};
use crate::search_index::{
    workspace_has_dotgit_ancestor, CacheAlignedSearchIndex, IndexedFileStat, SearchOutcome,
    SearchQuery,
};

const INITIAL_SCAN_WAIT: Duration = Duration::from_secs(10);
const DEFAULT_FIND_LIMIT: usize = 200;
const DEFAULT_GREP_LIMIT: usize = 500;
/// `fff-search` clips `GrepMatch::line_content` at 512 bytes; when a matched
/// line reaches this threshold we fetch the full untruncated line from
/// `FileContentCache` so no content is ever truncated.
const FFF_LINE_CLIP_THRESHOLD: usize = 510;

pub struct WorkerState {
    workspace: PathBuf,
    cache: Arc<FileContentCache>,
    picker: SharedFilePicker,
    frecency: SharedFrecency,
    search_index: Arc<CacheAlignedSearchIndex>,
    /// True when `workspace` has a `.git` ancestor component (e.g., `ri`
    /// session worktrees at `<repo>/.git/ri-worktrees/<id>`), where
    /// `fff-search` 0.11's walker skips all files because its `is_git_file`
    /// check tests the full absolute path.
    use_direct_walker: bool,
    /// Optional A/B switch (`RI_WORKER_GREP_ENGINE=fff`) to force `fff-search`
    /// grep for side-by-side benchmarking against the cache-aligned engine.
    use_fff_grep: bool,
}

impl WorkerState {
    /// Initialize the worker for `workspace`, starting `fff-search`'s
    /// background scan (when not nested under `.git/`) and eagerly warming
    /// the cache-aligned in-RAM trigram search index.
    pub fn new(workspace: PathBuf, enable_watch: bool) -> Result<Self> {
        let workspace = fs::canonicalize(&workspace).unwrap_or(workspace);
        let picker = SharedFilePicker::default();
        let frecency = SharedFrecency::default();
        let cache = Arc::new(FileContentCache::default());
        let search_index = Arc::new(CacheAlignedSearchIndex::new(workspace.clone()));
        let use_direct_walker = workspace_has_dotgit_ancestor(&workspace);
        let use_fff_grep =
            !use_direct_walker && std::env::var("RI_WORKER_GREP_ENGINE").as_deref() == Ok("fff");

        if !use_direct_walker {
            let make_opts = |watch: bool| FilePickerOptions {
                base_path: workspace.to_string_lossy().into_owned(),
                enable_mmap_cache: use_fff_grep,
                enable_content_indexing: use_fff_grep,
                mode: FFFMode::Ai,
                cache_budget: None,
                watch,
                follow_symlinks: false,
                enable_fs_root_scanning: false,
                enable_home_dir_scanning: false,
                ..FilePickerOptions::default()
            };

            // Inside strict macOS Seatbelt sandboxes, FSEvents watcher setup may be
            // denied. Fall back cleanly to watch=false (we still update the index
            // synchronously on write/edit and on explicit `Sync` after `bash`).
            let init_res = FilePicker::new_with_shared_state(
                picker.clone(),
                frecency.clone(),
                make_opts(enable_watch),
            );
            if let Err(err) = init_res {
                if enable_watch {
                    FilePicker::new_with_shared_state(
                        picker.clone(),
                        frecency.clone(),
                        make_opts(false),
                    )
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "fff-search init failed (watch error: {err}; no-watch error: {e})"
                        )
                    })?;
                } else {
                    bail!("fff-search init failed: {err}");
                }
            }
        }

        // Eagerly pre-warm the cache-aligned trigram + RAM slab index in the
        // background as soon as the file list is ready.
        if !use_fff_grep {
            let bg_picker = picker.clone();
            let bg_cache = Arc::clone(&cache);
            let bg_index = Arc::clone(&search_index);
            let _ = std::thread::Builder::new()
                .name("ri-search-idx-init".to_string())
                .spawn(move || {
                    if !use_direct_walker {
                        let _ = bg_picker.wait_for_scan(INITIAL_SCAN_WAIT);
                    }
                    bg_index.ensure_initialized(&bg_picker, &bg_cache);
                });
        }

        Ok(Self {
            workspace,
            cache,
            picker,
            frecency,
            search_index,
            use_direct_walker,
            use_fff_grep,
        })
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    /// Execute one RPC request and return a response frame (never panics).
    pub fn handle(&self, req: WorkerRequest) -> WorkerResponse {
        let id = req.id;
        match self.dispatch(id, req.op) {
            Ok(resp) => resp,
            Err(err) => WorkerResponse::err(id, format!("{err:#}")),
        }
    }

    fn dispatch(&self, id: u64, op: WorkerOp) -> Result<WorkerResponse> {
        match op {
            WorkerOp::Ping => Ok(WorkerResponse::success(id, "pong")),
            WorkerOp::Read {
                path,
                offset,
                limit,
                files,
            } => self.op_read(id, path, offset, limit, files),
            WorkerOp::Write { path, content } => self.op_write(id, &path, content),
            WorkerOp::Edit {
                path,
                old_string,
                new_string,
                replace_all,
                edits,
            } => self.op_edit(id, &path, old_string, new_string, replace_all, edits),
            WorkerOp::Find {
                query,
                glob,
                regex,
                path,
                paths,
                depth,
                mode,
                include_stats,
                max_results,
            } => self.op_find(
                id,
                FindParams {
                    query,
                    glob,
                    regex,
                    path,
                    paths,
                    depth,
                    mode: mode.unwrap_or_default(),
                    include_stats,
                    max_results,
                },
            ),
            WorkerOp::Grep {
                query,
                patterns,
                path,
                glob,
                mode,
                case_mode,
                context,
                before_context,
                after_context,
                definitions_only,
                output_mode,
                max_results,
            } => self.op_grep(
                id,
                GrepParams {
                    query,
                    patterns,
                    path,
                    glob,
                    mode: mode.unwrap_or_default(),
                    case_mode: case_mode.unwrap_or_default(),
                    before_context: before_context.or(context).unwrap_or(0),
                    after_context: after_context.or(context).unwrap_or(0),
                    definitions_only,
                    output_mode: output_mode.unwrap_or_default(),
                    max_results,
                },
            ),
            WorkerOp::Sync { paths, full } => self.op_sync(id, paths, full),
        }
    }

    fn resolve_path(&self, raw: &str) -> PathBuf {
        let p = Path::new(raw);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.workspace.join(p)
        }
    }

    fn display_rel_path(&self, abs: &Path) -> String {
        abs.strip_prefix(&self.workspace)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| abs.to_string_lossy().into_owned())
    }

    fn op_read(
        &self,
        id: u64,
        path: Option<String>,
        offset: Option<usize>,
        limit: Option<usize>,
        files: Option<Vec<ReadFileSpec>>,
    ) -> Result<WorkerResponse> {
        if let Some(specs) = files {
            if specs.is_empty() {
                bail!("read requires either `path` or a non-empty `files` array");
            }
            let mut combined = String::new();
            for (idx, spec) in specs.iter().enumerate() {
                if idx > 0 {
                    combined.push('\n');
                }
                let abs = self.resolve_path(&spec.path);
                let rel = self.display_rel_path(&abs);
                match self.cache.get_or_load(&abs) {
                    Ok(cached) => {
                        combined.push_str(&format!(
                            "=== {} ({} lines) ===\n",
                            rel,
                            cached.line_count()
                        ));
                        combined.push_str(&cached.format_lines(spec.offset, spec.limit));
                    }
                    Err(err) => {
                        combined.push_str(&format!("=== {} (error) ===\n{}\n", rel, err));
                    }
                }
            }
            return Ok(WorkerResponse::success(id, combined));
        }

        let raw_path = path.context("read requires `path` or `files`")?;
        let abs = self.resolve_path(&raw_path);
        let rel = self.display_rel_path(&abs);
        let cached = self
            .cache
            .get_or_load(&abs)
            .with_context(|| format!("failed to read `{}`", raw_path))?;
        let rendered = cached.format_lines(offset, limit);
        Ok(WorkerResponse::success_with_presentation(
            id,
            rendered,
            WorkerPresentation {
                file_path: Some(rel),
                diff: None,
            },
        ))
    }

    fn op_write(&self, id: u64, raw_path: &str, content: String) -> Result<WorkerResponse> {
        let abs = self.resolve_path(raw_path);
        let rel = self.display_rel_path(&abs);
        let previous = fs::read_to_string(&abs).ok();

        if let Some(parent) = abs.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create parent dirs for `{raw_path}`"))?;
            }
        }

        atomic_write(&abs, content.as_bytes())
            .with_context(|| format!("failed to write `{raw_path}`"))?;

        let line_count = if content.is_empty() {
            0
        } else {
            memchr::memchr_iter(b'\n', content.as_bytes()).count()
                + usize::from(!content.ends_with('\n'))
        };
        let byte_count = content.len();

        let diff = make_unified_diff(&rel, previous.as_deref().unwrap_or(""), &content);

        // Warm RAM cache and immediately update search index + fff path table.
        if let Some(cached) = self.cache.put_after_write(&abs, content) {
            if !self.use_fff_grep && abs.starts_with(&self.workspace) {
                self.search_index.upsert_file(&rel, cached);
            }
        }
        self.notify_fff_modified(&abs);

        let verb = if previous.is_some() {
            "Updated"
        } else {
            "Created"
        };
        let summary = format!("{verb} {rel} ({line_count} lines, {byte_count} bytes)");
        Ok(WorkerResponse::success_with_presentation(
            id,
            summary,
            WorkerPresentation {
                file_path: Some(rel),
                diff: Some(diff),
            },
        ))
    }

    fn op_edit(
        &self,
        id: u64,
        raw_path: &str,
        old_string: Option<String>,
        new_string: Option<String>,
        replace_all: bool,
        edits: Option<Vec<EditHunk>>,
    ) -> Result<WorkerResponse> {
        let abs = self.resolve_path(raw_path);
        let rel = self.display_rel_path(&abs);

        let hunks: Vec<EditHunk> = if let Some(list) = edits {
            if list.is_empty() {
                bail!("edit `edits` list must not be empty");
            }
            list
        } else {
            let old_s = old_string.context("edit requires `old_string` (or `edits` array)")?;
            let new_s = new_string.context("edit requires `new_string` (or `edits` array)")?;
            vec![EditHunk {
                old_string: old_s,
                new_string: new_s,
                replace_all,
            }]
        };

        let cached = self
            .cache
            .get_or_load(&abs)
            .with_context(|| format!("failed to read `{raw_path}` for edit"))?;
        let original = cached.content.as_ref();
        let mut updated = original.to_string();
        let mut total_replacements = 0usize;

        for (idx, hunk) in hunks.iter().enumerate() {
            if hunk.old_string.is_empty() {
                bail!("edit hunk #{} has empty `old_string`", idx + 1);
            }
            if hunk.old_string == hunk.new_string {
                bail!(
                    "edit hunk #{} has identical `old_string` and `new_string`",
                    idx + 1
                );
            }
            let count = updated.matches(&hunk.old_string).count();
            if count == 0 {
                bail!(
                    "edit hunk #{} failed: `old_string` not found in `{rel}`",
                    idx + 1
                );
            }
            if count > 1 && !hunk.replace_all {
                bail!(
                    "edit hunk #{} ambiguous: `old_string` matched {count} times in `{rel}` (provide more surrounding context or set `replace_all: true`)",
                    idx + 1
                );
            }
            if hunk.replace_all {
                updated = updated.replace(&hunk.old_string, &hunk.new_string);
                total_replacements += count;
            } else {
                updated = updated.replacen(&hunk.old_string, &hunk.new_string, 1);
                total_replacements += 1;
            }
        }

        atomic_write(&abs, updated.as_bytes())
            .with_context(|| format!("failed to write edited `{raw_path}`"))?;

        let diff = make_unified_diff(&rel, original, &updated);

        // Warm RAM cache and update search index + fff path table synchronously.
        if let Some(cached) = self.cache.put_after_write(&abs, updated) {
            if !self.use_fff_grep && abs.starts_with(&self.workspace) {
                self.search_index.upsert_file(&rel, cached);
            }
        }
        self.notify_fff_modified(&abs);

        let output = format!(
            "Edited {rel} ({total_replacements} replacement{})\n{diff}",
            if total_replacements == 1 { "" } else { "s" }
        );
        Ok(WorkerResponse::success_with_presentation(
            id,
            output,
            WorkerPresentation {
                file_path: Some(rel),
                diff: Some(diff),
            },
        ))
    }

    fn op_find(&self, id: u64, params: FindParams) -> Result<WorkerResponse> {
        let limit = params.max_results.unwrap_or(DEFAULT_FIND_LIMIT).max(1);
        let has_multi_paths = params.paths.as_ref().is_some_and(|p| !p.is_empty());
        let needs_index_features = has_multi_paths
            || params.depth.is_some()
            || !matches!(params.mode, FindMode::Files)
            || params.include_stats
            || self.use_direct_walker;

        if needs_index_features {
            return self.op_find_from_index(id, &params, limit);
        }

        let normalized_scope = params
            .path
            .as_deref()
            .map(|s| normalize_scope_prefix(&self.workspace, s))
            .filter(|s| !s.is_empty());

        let _ = self.picker.wait_for_scan(INITIAL_SCAN_WAIT);

        let guard = self
            .picker
            .read()
            .map_err(|e| anyhow::anyhow!("fff picker lock failed: {e}"))?;
        let Some(picker) = guard.as_ref() else {
            drop(guard);
            return self.op_find_from_index(id, &params, limit);
        };

        let mut results: Vec<String> = Vec::new();
        let total_indexed = picker.live_file_count();
        if total_indexed == 0 {
            drop(guard);
            return self.op_find_from_index(id, &params, limit);
        }

        let query = params.query;
        let glob = params.glob;
        let regex = params.regex;

        if let Some(regex_pat) = regex.as_deref().filter(|s| !s.is_empty()) {
            let re = Regex::new(regex_pat)
                .with_context(|| format!("invalid regex pattern `{regex_pat}`"))?;
            let glob_matcher = compile_optional_glob(glob.as_deref())?;
            for item in picker.get_files() {
                if item.is_deleted() {
                    continue;
                }
                let rel = item.relative_path(picker);
                if !matches_scope(&rel, normalized_scope.as_deref()) {
                    continue;
                }
                if let Some(gm) = &glob_matcher {
                    if !gm.is_match(&rel) {
                        continue;
                    }
                }
                if re.is_match(&rel) {
                    results.push(rel);
                    if results.len() >= limit {
                        break;
                    }
                }
            }
        } else if let Some(glob_pat) = glob.as_deref().filter(|s| !s.is_empty()) {
            // If query is also provided, run fuzzy search and post-filter by glob.
            if let Some(q) = query.as_deref().filter(|s| !s.trim().is_empty()) {
                let parser = QueryParser::default();
                let parsed = parser.parse(q);
                let glob_matcher = compile_optional_glob(Some(glob_pat))?;
                let sr = picker.fuzzy_search(
                    &parsed,
                    None,
                    FuzzySearchOptions {
                        max_threads: 0,
                        current_file: None,
                        project_path: Some(&self.workspace),
                        combo_boost_score_multiplier: 100,
                        min_combo_count: 3,
                        pagination: PaginationArgs {
                            offset: 0,
                            limit: limit.saturating_mul(8).max(512),
                        },
                    },
                );
                for item in sr.items {
                    let rel = item.relative_path(picker);
                    if !matches_scope(&rel, normalized_scope.as_deref()) {
                        continue;
                    }
                    if let Some(gm) = &glob_matcher {
                        if !gm.is_match(&rel) {
                            continue;
                        }
                    }
                    results.push(rel);
                    if results.len() >= limit {
                        break;
                    }
                }
            } else {
                let sr = picker.glob(
                    glob_pat,
                    FuzzySearchOptions {
                        max_threads: 0,
                        current_file: None,
                        project_path: Some(&self.workspace),
                        combo_boost_score_multiplier: 100,
                        min_combo_count: 3,
                        pagination: PaginationArgs {
                            offset: 0,
                            limit: if normalized_scope.is_some() {
                                limit.saturating_mul(8).max(512)
                            } else {
                                limit
                            },
                        },
                    },
                );
                for item in sr.items {
                    let rel = item.relative_path(picker);
                    if !matches_scope(&rel, normalized_scope.as_deref()) {
                        continue;
                    }
                    results.push(rel);
                    if results.len() >= limit {
                        break;
                    }
                }
            }
        } else if let Some(q) = query.as_deref().filter(|s| !s.trim().is_empty()) {
            let parser = QueryParser::default();
            let parsed = parser.parse(q);
            let sr = picker.fuzzy_search(
                &parsed,
                None,
                FuzzySearchOptions {
                    max_threads: 0,
                    current_file: None,
                    project_path: Some(&self.workspace),
                    combo_boost_score_multiplier: 100,
                    min_combo_count: 3,
                    pagination: PaginationArgs {
                        offset: 0,
                        limit: if normalized_scope.is_some() {
                            limit.saturating_mul(8).max(512)
                        } else {
                            limit
                        },
                    },
                },
            );
            for item in sr.items {
                let rel = item.relative_path(picker);
                if !matches_scope(&rel, normalized_scope.as_deref()) {
                    continue;
                }
                results.push(rel);
                if results.len() >= limit {
                    break;
                }
            }
        } else {
            // No query/glob/regex -> list indexed files (optionally under `path`).
            for item in picker.get_files() {
                if item.is_deleted() {
                    continue;
                }
                let rel = item.relative_path(picker);
                if !matches_scope(&rel, normalized_scope.as_deref()) {
                    continue;
                }
                results.push(rel);
                if results.len() >= limit {
                    break;
                }
            }
        }

        if results.is_empty() {
            return Ok(WorkerResponse::success(
                id,
                format!("No files matched (indexed {total_indexed} files)."),
            ));
        }

        let mut out = results.join("\n");
        if results.len() >= limit {
            out.push_str(&format!(
                "\n\n({} results shown of {} indexed files; narrow query/path or increase max_results)",
                results.len(),
                total_indexed
            ));
        }
        Ok(WorkerResponse::success(id, out))
    }

    fn op_find_from_index(
        &self,
        id: u64,
        params: &FindParams,
        limit: usize,
    ) -> Result<WorkerResponse> {
        if !self.search_index.is_ready() {
            if !self.use_direct_walker {
                let _ = self.picker.wait_for_scan(INITIAL_SCAN_WAIT);
            }
            self.search_index
                .ensure_initialized(&self.picker, &self.cache);
        }

        let all_stats = self.search_index.file_stats_snapshot();
        let total_indexed = all_stats.len();
        let glob_matcher = compile_optional_glob(params.glob.as_deref().filter(|s| !s.is_empty()))?;
        let regex_compiled = match params.regex.as_deref().filter(|s| !s.is_empty()) {
            Some(pat) => {
                Some(Regex::new(pat).with_context(|| format!("invalid regex pattern `{pat}`"))?)
            }
            None => None,
        };
        let trimmed_query = params
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty() && *q != "*" && *q != "**");
        let query_glob = if regex_compiled.is_none() && glob_matcher.is_none() {
            if let Some(q) = trimmed_query {
                if q.contains('*') || q.contains('?') || q.contains('[') {
                    compile_optional_glob(Some(q))?
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        // Resolve single `path` or batch `paths`.
        let scopes: Vec<(String, Option<String>)> = if let Some(ref raw_paths) = params.paths {
            let mut out = Vec::new();
            for raw in raw_paths {
                let norm = normalize_scope_prefix(&self.workspace, raw);
                let label = if norm.is_empty() {
                    ".".to_string()
                } else {
                    norm.clone()
                };
                out.push((label, if norm.is_empty() { None } else { Some(norm) }));
            }
            if out.is_empty() {
                vec![(".".to_string(), None)]
            } else {
                out
            }
        } else if let Some(ref raw) = params.path {
            let norm = normalize_scope_prefix(&self.workspace, raw);
            let label = if norm.is_empty() {
                ".".to_string()
            } else {
                norm.clone()
            };
            vec![(label, if norm.is_empty() { None } else { Some(norm) })]
        } else {
            vec![(".".to_string(), None)]
        };

        // Helper: collect matching `IndexedFileStat`s for one scope.
        let collect_for_scope = |scope: Option<&str>| -> Vec<IndexedFileStat> {
            let mut matched: Vec<IndexedFileStat> = Vec::new();
            if let Some(ref re) = regex_compiled {
                for st in &all_stats {
                    if !matches_scope(&st.rel_path, scope) {
                        continue;
                    }
                    if let Some(ref gm) = glob_matcher {
                        if !gm.is_match(&st.rel_path) {
                            continue;
                        }
                    }
                    if re.is_match(&st.rel_path) {
                        matched.push(st.clone());
                    }
                }
            } else if let Some(ref qg) = query_glob {
                for st in &all_stats {
                    if !matches_scope(&st.rel_path, scope) {
                        continue;
                    }
                    if qg.is_match(&st.rel_path) {
                        matched.push(st.clone());
                    }
                }
            } else if let Some(q) = trimmed_query {
                let q_lower = q.to_ascii_lowercase();
                let mut scored: Vec<(i32, &IndexedFileStat)> = Vec::new();
                for st in &all_stats {
                    if !matches_scope(&st.rel_path, scope) {
                        continue;
                    }
                    if let Some(ref gm) = glob_matcher {
                        if !gm.is_match(&st.rel_path) {
                            continue;
                        }
                    }
                    if let Some(score) = fuzzy_path_score(&st.rel_path, &q_lower) {
                        scored.push((score, st));
                    }
                }
                scored.sort_unstable_by(|a, b| {
                    b.0.cmp(&a.0).then_with(|| a.1.rel_path.cmp(&b.1.rel_path))
                });
                matched.extend(scored.into_iter().map(|(_, st)| st.clone()));
            } else {
                for st in &all_stats {
                    if !matches_scope(&st.rel_path, scope) {
                        continue;
                    }
                    if let Some(ref gm) = glob_matcher {
                        if !gm.is_match(&st.rel_path) {
                            continue;
                        }
                    }
                    matched.push(st.clone());
                }
            }

            // Direct single-file fallback (e.g. `paths: ["target/foo.log"]` or
            // gitignored file queried with `include_stats: true`).
            if matched.is_empty() {
                if let Some(scope_rel) = scope {
                    let abs = self.workspace.join(scope_rel);
                    if abs.is_file() {
                        if let Ok(meta) = fs::metadata(&abs) {
                            let lines = self.cache.get_or_load(&abs).ok().map(|c| c.line_count());
                            matched.push(IndexedFileStat {
                                rel_path: scope_rel.to_string(),
                                lines,
                                bytes: meta.len(),
                            });
                        }
                    }
                }
            }
            matched
        };

        // Mode 1: `stats` — aggregate file count, exact line count, and byte size per directory.
        if matches!(params.mode, FindMode::Stats) {
            let mut buckets: BTreeMap<String, (usize, usize, u64)> = BTreeMap::new();
            let mut grand_files = 0usize;
            let mut grand_lines = 0usize;
            let mut grand_bytes = 0u64;
            let bucket_depth = params.depth.unwrap_or(1).max(1);

            if scopes.len() > 1 {
                for (label, scope) in &scopes {
                    let files = collect_for_scope(scope.as_deref());
                    let f_cnt = files.len();
                    let l_cnt: usize = files.iter().filter_map(|f| f.lines).sum();
                    let b_cnt: u64 = files.iter().map(|f| f.bytes).sum();
                    grand_files += f_cnt;
                    grand_lines += l_cnt;
                    grand_bytes += b_cnt;
                    let entry = buckets.entry(label.clone()).or_insert((0, 0, 0));
                    entry.0 += f_cnt;
                    entry.1 += l_cnt;
                    entry.2 += b_cnt;
                }
            } else {
                let scope = scopes[0].1.as_deref();
                let files = collect_for_scope(scope);
                for f in &files {
                    let key = stats_bucket_key(&f.rel_path, scope, bucket_depth);
                    let l = f.lines.unwrap_or(0);
                    grand_files += 1;
                    grand_lines += l;
                    grand_bytes += f.bytes;
                    let entry = buckets.entry(key).or_insert((0, 0, 0));
                    entry.0 += 1;
                    entry.1 += l;
                    entry.2 += f.bytes;
                }
            }

            if grand_files == 0 {
                return Ok(WorkerResponse::success(
                    id,
                    format!("No files matched (indexed {total_indexed} files)."),
                ));
            }

            let mut rows: Vec<(String, usize, usize, u64)> = buckets
                .into_iter()
                .map(|(k, (f, l, b))| (k, f, l, b))
                .collect();
            rows.sort_unstable_by(|a, b| {
                b.2.cmp(&a.2)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.0.cmp(&b.0))
            });

            let shown = rows.len().min(limit);
            let name_w = rows
                .iter()
                .take(shown)
                .map(|r| r.0.len())
                .max()
                .unwrap_or(12)
                .clamp(12, 48);
            let mut out = String::new();
            for (name, f_cnt, l_cnt, b_cnt) in rows.iter().take(shown) {
                out.push_str(&format!(
                    "{:<width$}  {:>6} files  {:>9} lines  {:>9}\n",
                    name,
                    f_cnt,
                    l_cnt,
                    format_bytes(*b_cnt),
                    width = name_w,
                ));
            }
            if rows.len() > shown {
                out.push_str(&format!(
                    "... ({} more buckets omitted; increase max_results)\n",
                    rows.len() - shown
                ));
            }
            out.push_str(&format!(
                "\nTotal: {} files, {} lines, {}",
                grand_files,
                grand_lines,
                format_bytes(grand_bytes),
            ));
            return Ok(WorkerResponse::success(id, out));
        }

        // Helper: render one scope for `FindMode::Dirs` or `FindMode::Files` (with optional `depth` and `include_stats`).
        let render_scope = |scope: Option<&str>, per_scope_limit: usize| -> Vec<String> {
            let matched = collect_for_scope(scope);

            if matches!(params.mode, FindMode::Dirs) {
                let mut dir_agg: BTreeMap<String, (usize, usize, u64)> = BTreeMap::new();
                for f in &matched {
                    let rel_under = strip_scope_prefix(&f.rel_path, scope);
                    let parts: Vec<&str> = rel_under.split('/').collect();
                    if parts.len() <= 1 {
                        continue;
                    }
                    let max_d = params.depth.unwrap_or(parts.len() - 1).min(parts.len() - 1);
                    let mut prefix = scope.map(|s| format!("{s}/")).unwrap_or_default();
                    for seg in parts.iter().take(max_d) {
                        prefix.push_str(seg);
                        prefix.push('/');
                        let e = dir_agg.entry(prefix.clone()).or_insert((0, 0, 0));
                        e.0 += 1;
                        e.1 += f.lines.unwrap_or(0);
                        e.2 += f.bytes;
                    }
                }
                if dir_agg.is_empty() {
                    // Fallback to direct `read_dir` if this scope is a gitignored directory on disk.
                    if let Some(scope_rel) = scope {
                        let abs = self.workspace.join(scope_rel);
                        if abs.is_dir() {
                            return read_dir_entries(&abs, Some(scope_rel), true, per_scope_limit);
                        }
                    }
                    return Vec::new();
                }
                return dir_agg
                    .into_iter()
                    .take(per_scope_limit)
                    .map(|(dir, (f_cnt, l_cnt, b_cnt))| {
                        if params.include_stats {
                            format!(
                                "{dir}  ({f_cnt} files, {l_cnt} lines, {})",
                                format_bytes(b_cnt)
                            )
                        } else {
                            format!("{dir}  ({f_cnt} files)")
                        }
                    })
                    .collect();
            }

            // `FindMode::Files` with `depth: Some(max_depth)` acts as a fast
            // directory listing (`ls -1` replacement): shows files within
            // `max_depth` AND immediate child directories at `max_depth`!
            if let Some(max_depth) = params.depth {
                let max_d = max_depth.max(1);
                let mut dir_agg: BTreeMap<String, (usize, usize, u64)> = BTreeMap::new();
                let mut direct_files: Vec<IndexedFileStat> = Vec::new();

                for f in &matched {
                    let rel_under = strip_scope_prefix(&f.rel_path, scope);
                    let parts: Vec<&str> = rel_under.split('/').collect();
                    if parts.len() <= max_d {
                        direct_files.push(f.clone());
                    } else if regex_compiled.is_none()
                        && glob_matcher.is_none()
                        && query_glob.is_none()
                        && trimmed_query.is_none()
                    {
                        let mut dir_key = scope.map(|s| format!("{s}/")).unwrap_or_default();
                        for seg in parts.iter().take(max_d) {
                            dir_key.push_str(seg);
                            dir_key.push('/');
                        }
                        let e = dir_agg.entry(dir_key).or_insert((0, 0, 0));
                        e.0 += 1;
                        e.1 += f.lines.unwrap_or(0);
                        e.2 += f.bytes;
                    }
                }

                if dir_agg.is_empty() && direct_files.is_empty() {
                    if let Some(scope_rel) = scope {
                        let abs = self.workspace.join(scope_rel);
                        if abs.is_dir() {
                            return read_dir_entries(&abs, Some(scope_rel), false, per_scope_limit);
                        }
                    }
                    return Vec::new();
                }

                let mut entries: Vec<String> = Vec::new();
                for (dir, (f_cnt, l_cnt, b_cnt)) in dir_agg {
                    if params.include_stats {
                        entries.push(format!(
                            "{dir}  ({f_cnt} files, {l_cnt} lines, {})",
                            format_bytes(b_cnt)
                        ));
                    } else {
                        entries.push(format!("{dir}  ({f_cnt} files)"));
                    }
                    if entries.len() >= per_scope_limit {
                        return entries;
                    }
                }
                for f in direct_files {
                    entries.push(format_file_entry(&f, params.include_stats));
                    if entries.len() >= per_scope_limit {
                        break;
                    }
                }
                return entries;
            }

            if matched.is_empty() {
                if let Some(scope_rel) = scope {
                    let abs = self.workspace.join(scope_rel);
                    if abs.is_dir()
                        && regex_compiled.is_none()
                        && glob_matcher.is_none()
                        && query_glob.is_none()
                        && trimmed_query.is_none()
                    {
                        return read_dir_entries(&abs, Some(scope_rel), false, per_scope_limit);
                    }
                }
                return Vec::new();
            }

            matched
                .iter()
                .take(per_scope_limit)
                .map(|f| format_file_entry(f, params.include_stats))
                .collect()
        };

        if scopes.len() > 1 {
            let mut combined = String::new();
            let mut total_shown = 0usize;
            for (idx, (label, scope)) in scopes.iter().enumerate() {
                let entries = render_scope(scope.as_deref(), limit);
                if idx > 0 {
                    combined.push('\n');
                }
                combined.push_str(&format!("=== {label} ===\n"));
                if entries.is_empty() {
                    combined.push_str("(no matches)\n");
                } else {
                    total_shown += entries.len();
                    for line in &entries {
                        combined.push_str(line);
                        combined.push('\n');
                    }
                }
            }
            if total_shown == 0 {
                return Ok(WorkerResponse::success(
                    id,
                    format!("No files matched (indexed {total_indexed} files)."),
                ));
            }
            if combined.ends_with('\n') {
                combined.pop();
            }
            return Ok(WorkerResponse::success(id, combined));
        }

        let results = render_scope(scopes[0].1.as_deref(), limit);
        if results.is_empty() {
            return Ok(WorkerResponse::success(
                id,
                format!("No files matched (indexed {total_indexed} files)."),
            ));
        }

        let mut out = results.join("\n");
        if results.len() >= limit {
            out.push_str(&format!(
                "\n\n({} results shown of {} indexed files; narrow query/path or increase max_results)",
                results.len(),
                total_indexed
            ));
        }
        Ok(WorkerResponse::success(id, out))
    }

    fn op_grep(&self, id: u64, params: GrepParams) -> Result<WorkerResponse> {
        let limit = params.max_results.unwrap_or(DEFAULT_GREP_LIMIT).max(1);
        let normalized_scope = params
            .path
            .as_deref()
            .map(|s| normalize_scope_prefix(&self.workspace, s))
            .filter(|s| !s.is_empty());
        let glob_matcher = compile_optional_glob(params.glob.as_deref())?;

        // Dedicated 64-byte cache-line-aligned in-RAM trigram + SIMD search engine.
        if self.use_direct_walker
            || (!self.use_fff_grep && !matches!(params.mode, GrepSearchMode::Fuzzy))
        {
            if !self.search_index.is_ready() {
                if !self.use_direct_walker {
                    let _ = self.picker.wait_for_scan(INITIAL_SCAN_WAIT);
                }
                self.search_index
                    .ensure_initialized(&self.picker, &self.cache);
            }
            let search_query = SearchQuery {
                query: params.query.as_deref(),
                patterns: params.patterns.as_deref(),
                scope: normalized_scope.as_deref(),
                glob_raw: params.glob.as_deref(),
                glob_matcher: glob_matcher.as_ref(),
                mode: params.mode,
                case_mode: params.case_mode,
                before_context: params.before_context,
                after_context: params.after_context,
                definitions_only: params.definitions_only,
                output_mode: params.output_mode,
                limit,
            };
            match self.search_index.search(&search_query, &self.cache)? {
                SearchOutcome::Handled(output) => return Ok(WorkerResponse::success(id, output)),
                SearchOutcome::FallbackToFff => {}
            }
        }

        let _ = self.picker.wait_for_scan(INITIAL_SCAN_WAIT);
        let has_post_filter =
            normalized_scope.is_some() || glob_matcher.is_some() || params.definitions_only;

        let casing = match params.case_mode {
            GrepCaseMode::Smart => Casing::Smart,
            GrepCaseMode::Sensitive => Casing::Sensitive,
            GrepCaseMode::Insensitive => Casing::Insensitive,
        };

        let guard = self
            .picker
            .read()
            .map_err(|e| anyhow::anyhow!("fff picker lock failed: {e}"))?;
        let Some(picker) = guard.as_ref() else {
            bail!("fff file picker not initialized");
        };

        let effective_page_limit = if has_post_filter {
            limit.saturating_mul(8).max(2000)
        } else {
            limit
        };

        let grep_result = if let Some(ref patterns) = params.patterns {
            let pat_refs: Vec<&str> = patterns
                .iter()
                .map(|s| s.as_str())
                .filter(|s| !s.is_empty())
                .collect();
            if pat_refs.is_empty() {
                bail!("grep `patterns` must contain at least one non-empty pattern");
            }
            let opts = GrepSearchOptions {
                casing: Some(casing),
                page_limit: effective_page_limit,
                max_matches_per_file: effective_page_limit.max(500),
                mode: GrepMode::PlainText,
                before_context: params.before_context,
                after_context: params.after_context,
                classify_definitions: params.definitions_only,
                ..GrepSearchOptions::default()
            };
            picker.multi_grep(&pat_refs, &[], &opts)
        } else {
            let raw_query = params
                .query
                .as_deref()
                .filter(|s| !s.is_empty())
                .context("grep requires `query` (or `patterns` array)")?;
            let mode = match params.mode {
                GrepSearchMode::Auto => {
                    if looks_like_regex(raw_query) {
                        GrepMode::Regex
                    } else {
                        GrepMode::PlainText
                    }
                }
                GrepSearchMode::Literal => GrepMode::PlainText,
                GrepSearchMode::Regex => GrepMode::Regex,
                GrepSearchMode::Fuzzy => GrepMode::Fuzzy,
            };
            let opts = GrepSearchOptions {
                casing: Some(casing),
                page_limit: effective_page_limit,
                max_matches_per_file: effective_page_limit.max(500),
                mode,
                before_context: params.before_context,
                after_context: params.after_context,
                classify_definitions: params.definitions_only,
                ..GrepSearchOptions::default()
            };
            let parser = QueryParser::new(AiGrepConfig);
            let parsed = parser.parse(raw_query);
            picker.grep(&parsed, &opts)
        };

        // Filter matches according to path scope, glob, and definitions_only.
        let mut kept: Vec<(String, &fff_search::GrepMatch)> = Vec::new();
        for m in &grep_result.matches {
            if params.definitions_only && !m.is_definition {
                continue;
            }
            let Some(file_item) = grep_result.files.get(m.file_index) else {
                continue;
            };
            let rel = file_item.relative_path(picker);
            if !matches_scope(&rel, normalized_scope.as_deref()) {
                continue;
            }
            if let Some(gm) = &glob_matcher {
                if !gm.is_match(&rel) {
                    continue;
                }
            }
            kept.push((rel, m));
            if kept.len() >= limit {
                break;
            }
        }

        if kept.is_empty() {
            let mut msg = format!(
                "No matches found (searched {} of {} files).",
                grep_result.total_files_searched, grep_result.total_files
            );
            if let Some(err) = grep_result.regex_fallback_error {
                msg.push_str(&format!("\nNote: regex fallback: {err}"));
            }
            return Ok(WorkerResponse::success(id, msg));
        }

        let output = match params.output_mode {
            GrepOutputMode::FilesWithMatches => {
                let mut seen = BTreeMap::<String, usize>::new();
                for (rel, _) in &kept {
                    *seen.entry(rel.clone()).or_insert(0) += 1;
                }
                seen.keys().cloned().collect::<Vec<_>>().join("\n")
            }
            GrepOutputMode::Count => {
                let mut counts = BTreeMap::<String, usize>::new();
                for (rel, _) in &kept {
                    *counts.entry(rel.clone()).or_insert(0) += 1;
                }
                counts
                    .into_iter()
                    .map(|(file, c)| format!("{file}:{c}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            GrepOutputMode::Content => {
                let mut out = String::new();
                for (rel, m) in &kept {
                    let abs = self.workspace.join(rel);
                    // Fetch full untruncated line from FileContentCache if fff clipped it.
                    let full_line_owned = if m.line_content.len() >= FFF_LINE_CLIP_THRESHOLD {
                        self.cache
                            .get_or_load(&abs)
                            .ok()
                            .and_then(|c| c.line_text(m.line_number as usize).map(str::to_owned))
                    } else {
                        None
                    };
                    let line_text = full_line_owned.as_deref().unwrap_or(&m.line_content);

                    if !m.context_before.is_empty() {
                        let first_ctx_line =
                            m.line_number.saturating_sub(m.context_before.len() as u64);
                        for (i, ctx) in m.context_before.iter().enumerate() {
                            out.push_str(&format!("{rel}-{}-{ctx}\n", first_ctx_line + i as u64));
                        }
                    }

                    out.push_str(&format!("{rel}:{}:{line_text}\n", m.line_number));

                    if !m.context_after.is_empty() {
                        for (i, ctx) in m.context_after.iter().enumerate() {
                            out.push_str(&format!(
                                "{rel}-{}-{ctx}\n",
                                m.line_number + 1 + i as u64
                            ));
                        }
                    }
                }
                if out.ends_with('\n') {
                    out.pop();
                }
                out
            }
        };

        Ok(WorkerResponse::success(id, output))
    }

    fn op_sync(&self, id: u64, paths: Option<Vec<String>>, full: bool) -> Result<WorkerResponse> {
        if let Some(paths) = paths {
            for raw in paths {
                let abs = self.resolve_path(&raw);
                let rel = self.display_rel_path(&abs);
                self.cache.invalidate(&abs);
                if abs.exists() {
                    if let Ok(mut guard) = self.picker.write() {
                        if let Some(picker) = guard.as_mut() {
                            picker.handle_create_or_modify(&abs);
                        }
                    }
                    if !self.use_fff_grep && abs.starts_with(&self.workspace) {
                        if let Ok(cached) = self.cache.get_or_load(&abs) {
                            self.search_index.upsert_file(&rel, cached);
                        }
                    }
                } else {
                    if let Ok(mut guard) = self.picker.write() {
                        if let Some(picker) = guard.as_mut() {
                            picker.remove_file_by_path(&abs);
                        }
                    }
                    if !self.use_fff_grep && abs.starts_with(&self.workspace) {
                        self.search_index.remove_file(&rel);
                    }
                }
            }
        }
        if full {
            // Note: `FileContentCache` validates `stat` on every read, so we don't
            // even need to clear warm entries; we trigger an async rescan and
            // incrementally diff `CacheAlignedSearchIndex` (stat-checking
            // unchanged files without re-reading or re-indexing them).
            let use_direct = self.use_direct_walker;
            if !use_direct {
                let _ = self.picker.trigger_full_rescan_async(&self.frecency);
            }
            if !self.use_fff_grep {
                let bg_picker = self.picker.clone();
                let bg_cache = Arc::clone(&self.cache);
                let bg_index = Arc::clone(&self.search_index);
                let _ = std::thread::Builder::new()
                    .name("ri-search-idx-sync".to_string())
                    .spawn(move || {
                        if !use_direct {
                            let _ = bg_picker.wait_for_scan(Duration::from_secs(5));
                        }
                        bg_index.sync_from_picker(&bg_picker, &bg_cache);
                    });
            }
        }
        Ok(WorkerResponse::success(id, "synced"))
    }

    fn notify_fff_modified(&self, abs_path: &Path) {
        if self.use_direct_walker {
            return;
        }
        if let Ok(mut guard) = self.picker.write() {
            if let Some(picker) = guard.as_mut() {
                picker.handle_create_or_modify(abs_path);
            }
        }
    }
}

/// Fast path-aware fuzzy scorer used when serving `find` directly from
/// [`CacheAlignedSearchIndex`]'s in-RAM path table (e.g., inside
/// `.git/ri-worktrees/<session-id>`).
fn fuzzy_path_score(rel_path: &str, query_lower: &str) -> Option<i32> {
    if query_lower.is_empty() {
        return Some(0);
    }
    let path_lower = rel_path.to_ascii_lowercase();
    let basename = path_lower.rsplit('/').next().unwrap_or(path_lower.as_str());

    if basename == query_lower {
        return Some(10_000 - rel_path.len() as i32);
    }
    if basename.starts_with(query_lower) {
        return Some(8_000 - rel_path.len() as i32);
    }
    if basename.contains(query_lower) {
        return Some(6_000 - rel_path.len() as i32);
    }
    if path_lower.contains(query_lower) {
        return Some(4_000 - rel_path.len() as i32);
    }

    // Ordered subsequence match with boundary and consecutive bonuses.
    let hay = path_lower.as_bytes();
    let needle = query_lower.as_bytes();
    let mut hi = 0usize;
    let mut score = 1_000i32;
    let mut prev_match: Option<usize> = None;
    let basename_start = path_lower.rfind('/').map_or(0, |i| i + 1);

    for &b in needle {
        let mut found = None;
        while hi < hay.len() {
            if hay[hi] == b {
                found = Some(hi);
                hi += 1;
                break;
            }
            hi += 1;
        }
        let pos = found?;
        if prev_match == Some(pos.saturating_sub(1)) {
            score += 25;
        }
        if pos == 0 || matches!(hay[pos - 1], b'/' | b'_' | b'-' | b'.') {
            score += 20;
        }
        if pos >= basename_start {
            score += 15;
        }
        prev_match = Some(pos);
    }

    Some(score - rel_path.len() as i32)
}

struct FindParams {
    query: Option<String>,
    glob: Option<String>,
    regex: Option<String>,
    path: Option<String>,
    paths: Option<Vec<String>>,
    depth: Option<usize>,
    mode: FindMode,
    include_stats: bool,
    max_results: Option<usize>,
}

fn strip_scope_prefix<'a>(rel: &'a str, scope: Option<&str>) -> &'a str {
    let Some(s) = scope else {
        return rel;
    };
    if let Some(rest) = rel.strip_prefix(s) {
        rest.strip_prefix('/').unwrap_or(rest)
    } else {
        rel
    }
}

fn stats_bucket_key(rel: &str, scope: Option<&str>, depth: usize) -> String {
    let under = strip_scope_prefix(rel, scope);
    let parts: Vec<&str> = under.split('/').collect();
    if parts.len() <= 1 {
        return match scope {
            Some(s) => format!("{s}/ (files)"),
            None => "(root files)".to_string(),
        };
    }
    let take = depth.min(parts.len() - 1);
    let mut key = scope.map(|s| format!("{s}/")).unwrap_or_default();
    for seg in parts.iter().take(take) {
        key.push_str(seg);
        key.push('/');
    }
    key
}

fn format_file_entry(f: &IndexedFileStat, include_stats: bool) -> String {
    if !include_stats {
        return f.rel_path.clone();
    }
    match f.lines {
        Some(lines) => format!(
            "{}  ({} lines, {})",
            f.rel_path,
            lines,
            format_bytes(f.bytes)
        ),
        None => format!("{}  (binary, {})", f.rel_path, format_bytes(f.bytes)),
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn read_dir_entries(
    abs_dir: &Path,
    scope_prefix: Option<&str>,
    dirs_only: bool,
    limit: usize,
) -> Vec<String> {
    let Ok(rd) = fs::read_dir(abs_dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let is_dir = entry.file_type().is_ok_and(|ft| ft.is_dir());
        if dirs_only && !is_dir {
            continue;
        }
        let mut path = match scope_prefix {
            Some(p) if !p.is_empty() => format!("{p}/{name}"),
            _ => name,
        };
        if is_dir {
            path.push('/');
        }
        entries.push(path);
    }
    entries.sort_unstable();
    entries.truncate(limit);
    entries
}

struct GrepParams {
    query: Option<String>,
    patterns: Option<Vec<String>>,
    path: Option<String>,
    glob: Option<String>,
    mode: GrepSearchMode,
    case_mode: GrepCaseMode,
    before_context: usize,
    after_context: usize,
    definitions_only: bool,
    output_mode: GrepOutputMode,
    max_results: Option<usize>,
}

fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return fs::write(path, bytes);
    };
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(
        ".{file_name}.ri-tmp-{}-{nonce}",
        std::process::id()
    ));

    match fs::write(&tmp_path, bytes) {
        Ok(()) => {
            if let Err(rename_err) = fs::rename(&tmp_path, path) {
                let _ = fs::remove_file(&tmp_path);
                // Fallback for filesystems where rename over target fails.
                fs::write(path, bytes).map_err(|_| rename_err)
            } else {
                Ok(())
            }
        }
        Err(_) => fs::write(path, bytes),
    }
}

fn make_unified_diff(rel_path: &str, before: &str, after: &str) -> String {
    let patch = diffy::create_patch(before, after);
    let body = patch.to_string();
    if body.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(body.len() + rel_path.len() * 2 + 24);
    for line in body.lines() {
        if line == "--- original" {
            out.push_str(&format!("--- a/{rel_path}\n"));
        } else if line == "+++ modified" {
            out.push_str(&format!("+++ b/{rel_path}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if out.ends_with('\n') {
        out.pop();
    }
    out
}

fn normalize_scope_prefix(workspace: &Path, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "./" {
        return String::new();
    }
    let p = Path::new(trimmed);
    let rel = if p.is_absolute() {
        p.strip_prefix(workspace)
            .map(|r| r.to_string_lossy().into_owned())
            .unwrap_or_else(|_| trimmed.to_string())
    } else {
        trimmed.trim_start_matches("./").to_string()
    };
    rel.trim_end_matches('/').to_string()
}

fn matches_scope(rel_path: &str, scope: Option<&str>) -> bool {
    let Some(prefix) = scope else {
        return true;
    };
    rel_path == prefix
        || (rel_path.len() > prefix.len()
            && rel_path.starts_with(prefix)
            && rel_path.as_bytes()[prefix.len()] == b'/')
}

fn compile_optional_glob(glob: Option<&str>) -> Result<Option<GlobMatcher>> {
    let Some(pat) = glob.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let effective = if !pat.contains('/') && !pat.starts_with("**/") {
        format!("**/{pat}")
    } else {
        pat.to_string()
    };
    let matcher = GlobBuilder::new(&effective)
        .literal_separator(false)
        .build()
        .with_context(|| format!("invalid glob pattern `{pat}`"))?
        .compile_matcher();
    Ok(Some(matcher))
}

fn looks_like_regex(pattern: &str) -> bool {
    // Only treat as regex when common regex syntax is present.
    pattern.bytes().any(|b| {
        matches!(
            b,
            b'\\'
                | b'^'
                | b'$'
                | b'|'
                | b'['
                | b']'
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b'?'
                | b'{'
                | b'}'
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_workspace() -> (tempfile::TempDir, WorkerState) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("src/main.rs"),
            "pub fn greet(name: &str) -> String {\n    format!(\"hello {name}\")\n}\n\npub struct Config {\n    pub port: u16,\n}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("src/helper.rs"),
            "pub fn compute_sum(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("README.md"),
            "# Demo Project\nHello world\n",
        )
        .unwrap();
        let state = WorkerState::new(dir.path().to_path_buf(), false).unwrap();
        (dir, state)
    }

    #[test]
    fn read_write_edit_and_batch_read_work_without_truncation() {
        let (_dir, state) = setup_workspace();

        // Single ranged read
        let r = state.handle(WorkerRequest {
            id: 1,
            op: WorkerOp::Read {
                path: Some("src/main.rs".into()),
                offset: Some(1),
                limit: Some(3),
                files: None,
            },
        });
        assert!(r.ok, "{r:?}");
        assert!(r.output.contains("1| pub fn greet"));
        assert_eq!(r.output.lines().count(), 3);

        // Batch read
        let batch = state.handle(WorkerRequest {
            id: 2,
            op: WorkerOp::Read {
                path: None,
                offset: None,
                limit: None,
                files: Some(vec![
                    ReadFileSpec {
                        path: "src/main.rs".into(),
                        offset: Some(5),
                        limit: Some(3),
                    },
                    ReadFileSpec {
                        path: "README.md".into(),
                        offset: None,
                        limit: None,
                    },
                ]),
            },
        });
        assert!(batch.ok, "{batch:?}");
        assert!(batch.output.contains("=== src/main.rs"));
        assert!(batch.output.contains("pub struct Config"));
        assert!(batch.output.contains("=== README.md"));

        // Write large file and verify zero truncation on read
        let huge = (0..2500)
            .map(|i| format!("row-{i:04}: {}", "a".repeat(80)))
            .collect::<Vec<_>>()
            .join("\n");
        let w = state.handle(WorkerRequest {
            id: 3,
            op: WorkerOp::Write {
                path: "data/large.txt".into(),
                content: huge.clone(),
            },
        });
        assert!(w.ok, "{w:?}");
        let r_huge = state.handle(WorkerRequest {
            id: 4,
            op: WorkerOp::Read {
                path: Some("data/large.txt".into()),
                offset: None,
                limit: None,
                files: None,
            },
        });
        assert!(r_huge.ok, "{r_huge:?}");
        assert_eq!(r_huge.output.lines().count(), 2500);
        assert!(r_huge.output.contains("row-2499:"));

        // Multi-hunk edit
        let e = state.handle(WorkerRequest {
            id: 5,
            op: WorkerOp::Edit {
                path: "src/main.rs".into(),
                old_string: None,
                new_string: None,
                replace_all: false,
                edits: Some(vec![
                    EditHunk {
                        old_string: "hello {name}".into(),
                        new_string: "hi {name}!".into(),
                        replace_all: false,
                    },
                    EditHunk {
                        old_string: "pub port: u16,".into(),
                        new_string: "pub port: u16,\n    pub host: String,".into(),
                        replace_all: false,
                    },
                ]),
            },
        });
        assert!(e.ok, "{e:?}");
        assert!(e
            .presentation
            .as_ref()
            .and_then(|p| p.diff.as_ref())
            .is_some());
        assert!(e.output.contains("2 replacements"));
    }

    #[test]
    fn fff_find_and_grep_and_multi_grep_work() {
        let (_dir, state) = setup_workspace();

        // Fuzzy find
        let f = state.handle(WorkerRequest {
            id: 10,
            op: WorkerOp::Find {
                query: Some("hlpr".into()),
                glob: None,
                regex: None,
                path: None,
                paths: None,
                depth: None,
                mode: None,
                include_stats: false,
                max_results: Some(10),
            },
        });
        assert!(f.ok, "{f:?}");
        assert!(f.output.contains("src/helper.rs"), "{f:?}");

        // Glob find
        let g = state.handle(WorkerRequest {
            id: 11,
            op: WorkerOp::Find {
                query: None,
                glob: Some("*.rs".into()),
                regex: None,
                path: None,
                paths: None,
                depth: None,
                mode: None,
                include_stats: false,
                max_results: Some(10),
            },
        });
        assert!(g.ok, "{g:?}");
        assert!(g.output.contains("src/main.rs"));
        assert!(g.output.contains("src/helper.rs"));
        assert!(!g.output.contains("README.md"));

        // Literal grep
        let gr = state.handle(WorkerRequest {
            id: 12,
            op: WorkerOp::Grep {
                query: Some("compute_sum".into()),
                patterns: None,
                path: None,
                glob: None,
                mode: None,
                case_mode: None,
                context: Some(1),
                before_context: None,
                after_context: None,
                definitions_only: false,
                output_mode: None,
                max_results: None,
            },
        });
        assert!(gr.ok, "{gr:?}");
        assert!(
            gr.output.contains("src/helper.rs:1:pub fn compute_sum"),
            "{gr:?}"
        );

        // Multi-pattern grep
        let mg = state.handle(WorkerRequest {
            id: 13,
            op: WorkerOp::Grep {
                query: None,
                patterns: Some(vec!["compute_sum".into(), "Config".into()]),
                path: None,
                glob: None,
                mode: None,
                case_mode: None,
                context: None,
                before_context: None,
                after_context: None,
                definitions_only: false,
                output_mode: Some(GrepOutputMode::FilesWithMatches),
                max_results: None,
            },
        });
        assert!(mg.ok, "{mg:?}");
        assert!(mg.output.contains("src/main.rs"), "{mg:?}");
        assert!(mg.output.contains("src/helper.rs"), "{mg:?}");

        // Write a brand-new file and immediately find + grep it without rescan delay
        let w = state.handle(WorkerRequest {
            id: 14,
            op: WorkerOp::Write {
                path: "src/newly_added.rs".into(),
                content: "pub const MAGIC_TOKEN: &str = \"super_fast_fff\";\n".into(),
            },
        });
        assert!(w.ok, "{w:?}");

        let gr_new = state.handle(WorkerRequest {
            id: 15,
            op: WorkerOp::Grep {
                query: Some("super_fast_fff".into()),
                patterns: None,
                path: None,
                glob: None,
                mode: None,
                case_mode: None,
                context: None,
                before_context: None,
                after_context: None,
                definitions_only: false,
                output_mode: None,
                max_results: None,
            },
        });
        assert!(gr_new.ok, "{gr_new:?}");
        assert!(
            gr_new.output.contains("src/newly_added.rs:1:"),
            "{gr_new:?}"
        );
    }

    #[test]
    fn dotgit_ri_worktree_find_grep_write_and_edit() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join(".git/ri-worktrees/session-abcd");
        fs::create_dir_all(wt.join("src")).unwrap();
        fs::create_dir_all(wt.join("target")).unwrap();
        fs::write(wt.join(".git"), "gitdir: ../../worktrees/session-abcd\n").unwrap();
        fs::write(wt.join(".gitignore"), "target/\n").unwrap();
        fs::write(
            wt.join("justfile"),
            "deploy:\n    echo deploy\nsg:\n    echo sg\n",
        )
        .unwrap();
        fs::write(
            wt.join("src/helper.rs"),
            "pub fn compute_sum(a: i32, b: i32) -> i32 { a + b }\n",
        )
        .unwrap();
        fs::write(wt.join("target/junk.rs"), "pub fn ignored_junk() {}\n").unwrap();

        let state = WorkerState::new(wt.clone(), false).unwrap();
        assert!(state.use_direct_walker);

        // Fuzzy find works inside `.git/ri-worktrees/...`
        let f = state.handle(WorkerRequest {
            id: 1,
            op: WorkerOp::Find {
                query: Some("hlpr".into()),
                glob: None,
                regex: None,
                path: None,
                paths: None,
                depth: None,
                mode: None,
                include_stats: false,
                max_results: Some(10),
            },
        });
        assert!(f.ok, "{f:?}");
        assert!(f.output.contains("src/helper.rs"), "{f:?}");
        assert!(!f.output.contains("target/junk.rs"), "{f:?}");

        // Wildcard `"*"` find under scope
        let f_star = state.handle(WorkerRequest {
            id: 2,
            op: WorkerOp::Find {
                query: Some("*".into()),
                glob: None,
                regex: None,
                path: Some("src".into()),
                paths: None,
                depth: None,
                mode: None,
                include_stats: false,
                max_results: Some(10),
            },
        });
        assert!(f_star.ok, "{f_star:?}");
        assert!(f_star.output.contains("src/helper.rs"), "{f_star:?}");
        assert!(!f_star.output.contains("justfile"), "{f_star:?}");

        // Glob find
        let f_glob = state.handle(WorkerRequest {
            id: 3,
            op: WorkerOp::Find {
                query: None,
                glob: Some("*.rs".into()),
                regex: None,
                path: None,
                paths: None,
                depth: None,
                mode: None,
                include_stats: false,
                max_results: Some(10),
            },
        });
        assert!(f_glob.ok, "{f_glob:?}");
        assert!(f_glob.output.contains("src/helper.rs"), "{f_glob:?}");
        assert!(!f_glob.output.contains("justfile"), "{f_glob:?}");

        // Grep scoped to `justfile` and `.` (the exact failing calls from the session!)
        let g1 = state.handle(WorkerRequest {
            id: 4,
            op: WorkerOp::Grep {
                query: Some("sg".into()),
                patterns: None,
                path: Some("justfile".into()),
                glob: None,
                mode: None,
                case_mode: None,
                context: None,
                before_context: None,
                after_context: None,
                definitions_only: false,
                output_mode: None,
                max_results: None,
            },
        });
        assert!(g1.ok, "{g1:?}");
        assert!(g1.output.contains("justfile:3:sg:"), "{g1:?}");

        let g2 = state.handle(WorkerRequest {
            id: 5,
            op: WorkerOp::Grep {
                query: Some("sg".into()),
                patterns: None,
                path: Some(".".into()),
                glob: None,
                mode: None,
                case_mode: None,
                context: None,
                before_context: None,
                after_context: None,
                definitions_only: false,
                output_mode: None,
                max_results: None,
            },
        });
        assert!(g2.ok, "{g2:?}");
        assert!(g2.output.contains("justfile:3:sg:"), "{g2:?}");

        // Write a new file and confirm both `find` and `grep` immediately see it
        let w = state.handle(WorkerRequest {
            id: 6,
            op: WorkerOp::Write {
                path: "src/fresh.rs".into(),
                content: "pub const WORKTREE_MARKER: &str = \"works_in_dotgit\";\n".into(),
            },
        });
        assert!(w.ok, "{w:?}");

        let f_new = state.handle(WorkerRequest {
            id: 7,
            op: WorkerOp::Find {
                query: Some("fresh".into()),
                glob: None,
                regex: None,
                path: None,
                paths: None,
                depth: None,
                mode: None,
                include_stats: false,
                max_results: Some(10),
            },
        });
        assert!(
            f_new.ok && f_new.output.contains("src/fresh.rs"),
            "{f_new:?}"
        );

        let g_new = state.handle(WorkerRequest {
            id: 8,
            op: WorkerOp::Grep {
                query: Some("works_in_dotgit".into()),
                patterns: None,
                path: None,
                glob: None,
                mode: None,
                case_mode: None,
                context: None,
                before_context: None,
                after_context: None,
                definitions_only: false,
                output_mode: None,
                max_results: None,
            },
        });
        assert!(
            g_new.ok && g_new.output.contains("src/fresh.rs:1:"),
            "{g_new:?}"
        );
    }

    #[test]
    fn find_stats_dirs_depth_and_multi_paths_work() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("crate_a/src/sub")).unwrap();
        fs::create_dir_all(root.join("crate_b/src")).unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("README.md"), "# Title\nline 2\nline 3\n").unwrap();
        fs::write(
            root.join("crate_a/src/lib.rs"),
            "fn a1() {}\nfn a2() {}\nfn a3() {}\nfn a4() {}\n",
        )
        .unwrap();
        fs::write(root.join("crate_a/src/sub/deep.rs"), "fn deep() {}\n").unwrap();
        fs::write(root.join("crate_b/src/lib.rs"), "fn b1() {}\nfn b2() {}\n").unwrap();
        fs::write(root.join("docs/guide.md"), "doc line 1\ndoc line 2\n").unwrap();

        let state = WorkerState::new(root.to_path_buf(), false).unwrap();

        // 1. `mode: Stats` aggregates files, exact lines, and bytes per top-level dir
        let st = state.handle(WorkerRequest {
            id: 20,
            op: WorkerOp::Find {
                query: None,
                glob: Some("**/*.rs".into()),
                regex: None,
                path: None,
                paths: None,
                depth: Some(1),
                mode: Some(FindMode::Stats),
                include_stats: false,
                max_results: Some(20),
            },
        });
        assert!(st.ok, "{st:?}");
        assert!(st.output.contains("crate_a/"), "{st:?}");
        assert!(st.output.contains("crate_b/"), "{st:?}");
        assert!(st.output.contains("Total: 3 files, 7 lines"), "{st:?}");

        // 2. `depth: 1` replaces `ls -1` (shows immediate subdirs + direct files)
        let d1 = state.handle(WorkerRequest {
            id: 21,
            op: WorkerOp::Find {
                query: None,
                glob: None,
                regex: None,
                path: Some("crate_a/src".into()),
                paths: None,
                depth: Some(1),
                mode: None,
                include_stats: true,
                max_results: Some(20),
            },
        });
        assert!(d1.ok, "{d1:?}");
        assert!(d1.output.contains("crate_a/src/sub/"), "{d1:?}");
        assert!(
            d1.output.contains("crate_a/src/lib.rs  (4 lines,"),
            "{d1:?}"
        );
        assert!(!d1.output.contains("deep.rs"), "{d1:?}");

        // 3. Batch `paths` lists multiple directories/files in one RPC (replaces `for d in ...; ls` & `wc -l`)
        let multi = state.handle(WorkerRequest {
            id: 22,
            op: WorkerOp::Find {
                query: None,
                glob: None,
                regex: None,
                path: None,
                paths: Some(vec![
                    "crate_b/src".into(),
                    "docs".into(),
                    "README.md".into(),
                ]),
                depth: Some(1),
                mode: None,
                include_stats: true,
                max_results: Some(20),
            },
        });
        assert!(multi.ok, "{multi:?}");
        assert!(multi.output.contains("=== crate_b/src ==="), "{multi:?}");
        assert!(multi.output.contains("=== docs ==="), "{multi:?}");
        assert!(multi.output.contains("README.md  (3 lines,"), "{multi:?}");

        // 4. `mode: Dirs` lists subdirectories with counts
        let dirs = state.handle(WorkerRequest {
            id: 23,
            op: WorkerOp::Find {
                query: None,
                glob: None,
                regex: None,
                path: None,
                paths: None,
                depth: Some(2),
                mode: Some(FindMode::Dirs),
                include_stats: false,
                max_results: Some(20),
            },
        });
        assert!(dirs.ok, "{dirs:?}");
        assert!(dirs.output.contains("crate_a/  (2 files)"), "{dirs:?}");
        assert!(dirs.output.contains("crate_a/src/  (2 files)"), "{dirs:?}");
    }
}
