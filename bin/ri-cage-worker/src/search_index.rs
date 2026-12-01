//! Dedicated 64-byte cache-line-aligned in-RAM trigram + SIMD search engine.
//!
//! Complements `fff-search` (which powers fuzzy path discovery in `find`):
//! - Shares zero-copy `Arc<CachedFile>` buffers and SIMD `memchr` line-start
//!   tables directly with [`FileContentCache`] (zero duplicate RAM, zero
//!   per-call `open`/`mmap` syscalls, zero line truncation).
//! - Indexes ASCII-lowercased 3-byte trigrams into a hybrid posting structure:
//!   compact inline sorted `u32` arrays for rare trigrams (<= 24 files) and
//!   64-byte cache-line-aligned `u64` bitsets (`[u64; 8]` per cache line) for
//!   common trigrams, enabling L1/L2-friendly bitwise intersection.
//! - Applies `path` and `glob` scope filters *before* scanning a single file byte.
//! - Runs SIMD `memchr::memmem`, `aho_corasick` (Teddy SIMD), or `regex::bytes`
//!   directly over the in-RAM file slices.
//! - Caches formatted query responses in 16 `#[repr(C, align(64))]` shards
//!   stamped with a cache-line-aligned `AtomicU64` workspace generation epoch
//!   bumped on every `write`, `edit`, or `sync`.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use aho_corasick::{AhoCorasick, AhoCorasickBuilder};
use anyhow::{bail, Context, Result};
use fff_search::SharedFilePicker;
use globset::GlobMatcher;
use ignore::WalkBuilder;
use memchr::memmem;
use parking_lot::{Condvar, Mutex, RwLock};
use rayon::prelude::*;
use regex::bytes::RegexBuilder as BytesRegexBuilder;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::cache::{CachedFile, FileContentCache, StatStamp};
use crate::protocol::{GrepCaseMode, GrepOutputMode, GrepSearchMode};

/// Maximum total text bytes held in the in-RAM search index (256 MiB).
/// Workspaces larger than this mark `overflowed = true` and fall back to
/// `fff-search` so no file is ever silently skipped.
const MAX_INDEXED_TOTAL_BYTES: usize = 256 * 1024 * 1024;
/// Maximum single file size indexed into the trigram table (8 MiB).
const MAX_INDEXED_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Posting lists up to this cardinality stay as compact sorted `Vec<u32>`.
const SMALL_POSTING_THRESHOLD: usize = 24;
/// Candidate count above which SIMD content scanning fans out across `rayon`.
const PARALLEL_SCAN_THRESHOLD: usize = 16;
/// Number of 64-byte cache-line-aligned shards in the query result cache.
const QUERY_CACHE_SHARDS: usize = 16;
/// Max cached query responses per shard (512 total).
const MAX_QUERIES_PER_SHARD: usize = 32;

/// One 64-byte CPU cache line holding 512 file presence bits (`8 * u64`).
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheLineWords(pub [u64; 8]);

/// 64-byte cache-line-aligned bitset for fast SIMD/auto-vectorized intersection.
#[derive(Clone, Debug, Default)]
pub struct AlignedBitset {
    lines: Vec<CacheLineWords>,
    count: usize,
}

impl AlignedBitset {
    #[inline]
    fn ensure_bit(&mut self, bit: usize) {
        let line_idx = bit >> 9; // / 512
        if line_idx >= self.lines.len() {
            self.lines.resize(line_idx + 1, CacheLineWords::default());
        }
    }

    #[inline]
    pub fn insert(&mut self, bit: usize) -> bool {
        self.ensure_bit(bit);
        let line_idx = bit >> 9;
        let word_idx = (bit >> 6) & 7;
        let mask = 1u64 << (bit & 63);
        let word = &mut self.lines[line_idx].0[word_idx];
        if (*word & mask) == 0 {
            *word |= mask;
            self.count += 1;
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn remove(&mut self, bit: usize) -> bool {
        let line_idx = bit >> 9;
        if line_idx >= self.lines.len() {
            return false;
        }
        let word_idx = (bit >> 6) & 7;
        let mask = 1u64 << (bit & 63);
        let word = &mut self.lines[line_idx].0[word_idx];
        if (*word & mask) != 0 {
            *word &= !mask;
            self.count -= 1;
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn contains(&self, bit: usize) -> bool {
        let line_idx = bit >> 9;
        if line_idx >= self.lines.len() {
            return false;
        }
        let word_idx = (bit >> 6) & 7;
        let mask = 1u64 << (bit & 63);
        (self.lines[line_idx].0[word_idx] & mask) != 0
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.count
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// In-place cache-line-aligned bitwise AND (`self &= other`).
    /// Returns `true` if any bit remains set.
    #[inline]
    pub fn intersect_with(&mut self, other: &Self) -> bool {
        let min_lines = self.lines.len().min(other.lines.len());
        self.lines.truncate(min_lines);
        let mut total = 0usize;
        for i in 0..min_lines {
            let dst = &mut self.lines[i].0;
            let src = &other.lines[i].0;
            // Fixed 8-word unrolled loop aligns cleanly to a single 64B cache line.
            for w in 0..8 {
                dst[w] &= src[w];
                total += dst[w].count_ones() as usize;
            }
        }
        self.count = total;
        total > 0
    }

    /// Append all set bit indices as `u32` in ascending order.
    pub fn collect_ids(&self, out: &mut Vec<u32>) {
        out.reserve(self.count);
        for (line_idx, line) in self.lines.iter().enumerate() {
            let line_base = (line_idx << 9) as u32;
            for (word_idx, &word_val) in line.0.iter().enumerate() {
                let mut w = word_val;
                if w == 0 {
                    continue;
                }
                let word_base = line_base + ((word_idx << 6) as u32);
                while w != 0 {
                    let tz = w.trailing_zeros();
                    out.push(word_base + tz);
                    w &= w - 1;
                }
            }
        }
    }
}

/// Hybrid trigram posting list: tiny sorted `u32` slice for rare trigrams,
/// promoting automatically to a 64-byte-aligned bitset for common trigrams.
#[derive(Clone, Debug)]
enum PostingList {
    Small(Vec<u32>),
    Bitset(AlignedBitset),
}

impl Default for PostingList {
    fn default() -> Self {
        Self::Small(Vec::new())
    }
}

impl PostingList {
    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Small(v) => v.len(),
            Self::Bitset(b) => b.len(),
        }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    fn contains(&self, file_id: u32) -> bool {
        match self {
            Self::Small(v) => v.binary_search(&file_id).is_ok(),
            Self::Bitset(b) => b.contains(file_id as usize),
        }
    }

    fn insert(&mut self, file_id: u32) {
        match self {
            Self::Small(v) => match v.binary_search(&file_id) {
                Ok(_) => {}
                Err(pos) => {
                    v.insert(pos, file_id);
                    if v.len() > SMALL_POSTING_THRESHOLD {
                        let mut bs = AlignedBitset::default();
                        for &id in v.iter() {
                            bs.insert(id as usize);
                        }
                        *self = Self::Bitset(bs);
                    }
                }
            },
            Self::Bitset(b) => {
                b.insert(file_id as usize);
            }
        }
    }

    fn remove(&mut self, file_id: u32) {
        match self {
            Self::Small(v) => {
                if let Ok(pos) = v.binary_search(&file_id) {
                    v.remove(pos);
                }
            }
            Self::Bitset(b) => {
                b.remove(file_id as usize);
            }
        }
    }
}

/// Generation epoch isolated on its own 64-byte cache line to avoid false sharing.
#[repr(C, align(64))]
pub struct AlignedEpoch {
    value: AtomicU64,
}

impl Default for AlignedEpoch {
    fn default() -> Self {
        Self {
            value: AtomicU64::new(1),
        }
    }
}

impl AlignedEpoch {
    #[inline]
    pub fn load(&self) -> u64 {
        self.value.load(Ordering::Acquire)
    }

    #[inline]
    pub fn bump(&self) -> u64 {
        self.value.fetch_add(1, Ordering::AcqRel) + 1
    }
}

/// Cache key for generation-stamped query responses.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct QueryCacheKey {
    query: Option<String>,
    patterns: Option<Vec<String>>,
    scope: Option<String>,
    glob: Option<String>,
    mode: u8,
    case_mode: u8,
    before_context: usize,
    after_context: usize,
    definitions_only: bool,
    output_mode: u8,
    max_results: usize,
}

#[derive(Default)]
struct QueryCacheInner {
    entries: FxHashMap<QueryCacheKey, (u64, Arc<str>)>,
    order: VecDeque<QueryCacheKey>,
}

/// Each query-cache shard occupies its own 64-byte cache line.
#[repr(C, align(64))]
pub struct QueryCacheShard {
    inner: RwLock<QueryCacheInner>,
}

impl Default for QueryCacheShard {
    fn default() -> Self {
        Self {
            inner: RwLock::new(QueryCacheInner::default()),
        }
    }
}

struct QueryCache {
    shards: Box<[QueryCacheShard; QUERY_CACHE_SHARDS]>,
    enabled: bool,
}

impl QueryCache {
    fn new(enabled: bool) -> Self {
        let shards = std::array::from_fn(|_| QueryCacheShard::default());
        Self {
            shards: Box::new(shards),
            enabled,
        }
    }

    #[inline]
    fn shard_for(&self, key: &QueryCacheKey) -> &QueryCacheShard {
        let mut h = rustc_hash::FxHasher::default();
        key.hash(&mut h);
        let idx = (h.finish() as usize) & (QUERY_CACHE_SHARDS - 1);
        &self.shards[idx]
    }

    fn get(&self, key: &QueryCacheKey, epoch: u64) -> Option<Arc<str>> {
        if !self.enabled {
            return None;
        }
        let shard = self.shard_for(key);
        let guard = shard.inner.read();
        guard
            .entries
            .get(key)
            .filter(|(gen, _)| *gen == epoch)
            .map(|(_, val)| Arc::clone(val))
    }

    fn insert(&self, key: QueryCacheKey, epoch: u64, value: Arc<str>) {
        if !self.enabled {
            return;
        }
        let shard = self.shard_for(&key);
        let mut guard = shard.inner.write();
        if !guard.entries.contains_key(&key) {
            guard.order.push_back(key.clone());
        }
        guard.entries.insert(key, (epoch, value));
        while guard.entries.len() > MAX_QUERIES_PER_SHARD {
            let Some(evict) = guard.order.pop_front() else {
                break;
            };
            guard.entries.remove(&evict);
        }
    }
}

struct IndexedFile {
    rel_path: String,
    cached: Arc<CachedFile>,
    trigrams: Box<[u32]>,
}

#[derive(Default)]
struct IndexInner {
    files: Vec<Option<IndexedFile>>,
    free_ids: Vec<u32>,
    path_to_id: FxHashMap<String, u32>,
    postings: FxHashMap<u32, PostingList>,
    total_bytes: usize,
    live_count: usize,
    overflowed: bool,
}

impl IndexInner {
    fn upsert(&mut self, rel_path: String, cached: Arc<CachedFile>, trigrams: Box<[u32]>) -> bool {
        let new_bytes = cached.content.len();
        if let Some(&existing_id) = self.path_to_id.get(&rel_path) {
            // Update in-place: remove old trigram postings, insert new ones.
            if let Some(old) = self.files[existing_id as usize].take() {
                self.total_bytes = self.total_bytes.saturating_sub(old.cached.content.len());
                for &tg in old.trigrams.iter() {
                    if let Some(list) = self.postings.get_mut(&tg) {
                        list.remove(existing_id);
                        if list.is_empty() {
                            self.postings.remove(&tg);
                        }
                    }
                }
            } else {
                self.live_count += 1;
            }
            for &tg in trigrams.iter() {
                self.postings.entry(tg).or_default().insert(existing_id);
            }
            self.total_bytes = self.total_bytes.saturating_add(new_bytes);
            self.files[existing_id as usize] = Some(IndexedFile {
                rel_path,
                cached,
                trigrams,
            });
            return true;
        }

        if self.total_bytes.saturating_add(new_bytes) > MAX_INDEXED_TOTAL_BYTES {
            self.overflowed = true;
            return false;
        }

        let file_id = if let Some(reused) = self.free_ids.pop() {
            reused
        } else {
            let id = self.files.len() as u32;
            self.files.push(None);
            id
        };

        for &tg in trigrams.iter() {
            self.postings.entry(tg).or_default().insert(file_id);
        }
        self.path_to_id.insert(rel_path.clone(), file_id);
        self.files[file_id as usize] = Some(IndexedFile {
            rel_path,
            cached,
            trigrams,
        });
        self.total_bytes = self.total_bytes.saturating_add(new_bytes);
        self.live_count += 1;
        true
    }

    fn remove(&mut self, rel_path: &str) -> bool {
        let Some(file_id) = self.path_to_id.remove(rel_path) else {
            return false;
        };
        if let Some(old) = self.files[file_id as usize].take() {
            self.total_bytes = self.total_bytes.saturating_sub(old.cached.content.len());
            self.live_count = self.live_count.saturating_sub(1);
            for &tg in old.trigrams.iter() {
                if let Some(list) = self.postings.get_mut(&tg) {
                    list.remove(file_id);
                    if list.is_empty() {
                        self.postings.remove(&tg);
                    }
                }
            }
            self.free_ids.push(file_id);
            true
        } else {
            false
        }
    }

    fn candidates_for_trigrams(&self, trigrams: &[u32]) -> Vec<u32> {
        if trigrams.is_empty() {
            return self.all_live_ids();
        }
        let mut lists: Vec<&PostingList> = Vec::with_capacity(trigrams.len());
        for &tg in trigrams {
            match self.postings.get(&tg) {
                Some(list) if !list.is_empty() => lists.push(list),
                _ => return Vec::new(),
            }
        }
        lists.sort_unstable_by_key(|l| l.len());

        // Fast path: rarest trigram is a small sorted slice (zero bitset allocation).
        if let PostingList::Small(smallest) = lists[0] {
            let rest = &lists[1..];
            let mut out = Vec::with_capacity(smallest.len());
            'outer: for &id in smallest {
                for list in rest {
                    if !list.contains(id) {
                        continue 'outer;
                    }
                }
                out.push(id);
            }
            return out;
        }

        // Cache-line-aligned bitset intersection path.
        let mut acc = match lists[0] {
            PostingList::Bitset(bs) => bs.clone(),
            PostingList::Small(_) => unreachable!(),
        };
        for list in &lists[1..] {
            match list {
                PostingList::Bitset(bs) => {
                    if !acc.intersect_with(bs) {
                        return Vec::new();
                    }
                }
                PostingList::Small(ids) => {
                    let mut out = Vec::with_capacity(ids.len());
                    for &id in ids {
                        if acc.contains(id as usize) {
                            out.push(id);
                        }
                    }
                    return out;
                }
            }
        }
        let mut out = Vec::new();
        acc.collect_ids(&mut out);
        out
    }

    fn all_live_ids(&self) -> Vec<u32> {
        let mut ids = Vec::with_capacity(self.live_count);
        for (idx, slot) in self.files.iter().enumerate() {
            if slot.is_some() {
                ids.push(idx as u32);
            }
        }
        ids
    }
}

/// Search parameters consumed by [`CacheAlignedSearchIndex::search`].
pub struct SearchQuery<'a> {
    pub query: Option<&'a str>,
    pub patterns: Option<&'a [String]>,
    pub scope: Option<&'a str>,
    pub glob_raw: Option<&'a str>,
    pub glob_matcher: Option<&'a GlobMatcher>,
    pub mode: GrepSearchMode,
    pub case_mode: GrepCaseMode,
    pub before_context: usize,
    pub after_context: usize,
    pub definitions_only: bool,
    pub output_mode: GrepOutputMode,
    pub limit: usize,
}

/// Outcome of a search against [`CacheAlignedSearchIndex`].
pub enum SearchOutcome {
    /// Served completely from the in-RAM cache-aligned index.
    Handled(String),
    /// Index cannot serve this query (e.g. `Fuzzy` mode or >256 MiB workspace
    /// overflow); caller should fall back to `fff-search`.
    FallbackToFff,
}

/// Returns `true` when `workspace` itself has a `.git` path component in its
/// ancestor chain (e.g., `ri` session worktrees at `<repo>/.git/ri-worktrees/<id>`).
///
/// `fff-search` 0.11's ripgrep walker checks `is_git_file(abs_path)` across all
/// path components of the absolute path, which skips 100% of files whenever the
/// workspace root lives inside `.git/...`. Detecting this lets us walk files
/// directly with `ignore::WalkBuilder`, filtering `.git` strictly on paths
/// *relative* to the workspace root.
pub fn workspace_has_dotgit_ancestor(workspace: &Path) -> bool {
    workspace.components().any(|c| c.as_os_str() == ".git")
}

/// Parallel `.gitignore`-aware workspace file collector that filters `.git`
/// strictly on relative path components so workspaces inside `.git/ri-worktrees/<id>`
/// index every file normally.
pub fn walk_workspace_files(workspace: &Path) -> Vec<(String, PathBuf)> {
    let is_git_repo = workspace.join(".git").exists();
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4);

    let mut builder = WalkBuilder::new(workspace);
    builder
        .hidden(!is_git_repo)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(true)
        .ignore(true)
        // Do not inherit ignore rules from ancestor directories above `workspace`
        // (prevents a parent repo's `.gitignore` from masking a worktree nested
        // under `.git/ri-worktrees/<id>`).
        .parents(false)
        .require_git(false)
        .follow_links(false)
        .threads(threads)
        .filter_entry(|entry| !(entry.depth() > 0 && entry.file_name() == ".git"));

    let collected = Mutex::new(Vec::<(String, PathBuf)>::new());
    let walker = builder.build_parallel();
    walker.run(|| {
        let collected = &collected;
        let root = workspace.to_path_buf();
        Box::new(move |result| {
            let Ok(entry) = result else {
                return ignore::WalkState::Continue;
            };
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                return ignore::WalkState::Continue;
            }
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(&root) else {
                return ignore::WalkState::Continue;
            };
            if rel.components().any(|c| c.as_os_str() == ".git") {
                return ignore::WalkState::Continue;
            }
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if !rel_str.is_empty() {
                collected.lock().push((rel_str, path.to_path_buf()));
            }
            ignore::WalkState::Continue
        })
    });

    let mut files = collected.into_inner();
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    files
}

/// In-RAM summary of one indexed workspace file (zero syscalls on query).
#[derive(Debug, Clone)]
pub struct IndexedFileStat {
    pub rel_path: String,
    /// Exact line count for indexed UTF-8 text files; `None` for binary/oversized files.
    pub lines: Option<usize>,
    /// File size in bytes.
    pub bytes: u64,
}

/// Dedicated 64-byte cache-line-aligned in-RAM content search engine.
pub struct CacheAlignedSearchIndex {
    workspace: PathBuf,
    dotgit_ancestor: bool,
    inner: RwLock<IndexInner>,
    /// Sorted `(rel_path, size_bytes)` of all discovered non-ignored files in
    /// the workspace (including binary and large files), used to serve `find`
    /// (`files`, `dirs`, `stats`, `include_stats`) in RAM with zero syscalls.
    all_paths: RwLock<Vec<(String, u64)>>,
    epoch: AlignedEpoch,
    query_cache: QueryCache,
    ready: AtomicBool,
    build_lock: Mutex<bool>,
    build_cond: Condvar,
}

impl CacheAlignedSearchIndex {
    pub fn new(workspace: PathBuf) -> Self {
        let query_cache_enabled =
            std::env::var("RI_WORKER_DISABLE_QUERY_CACHE").as_deref() != Ok("1");
        let dotgit_ancestor = workspace_has_dotgit_ancestor(&workspace);
        Self {
            workspace,
            dotgit_ancestor,
            inner: RwLock::new(IndexInner::default()),
            all_paths: RwLock::new(Vec::new()),
            epoch: AlignedEpoch::default(),
            query_cache: QueryCache::new(query_cache_enabled),
            ready: AtomicBool::new(false),
            build_lock: Mutex::new(false),
            build_cond: Condvar::new(),
        }
    }

    #[inline]
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    #[inline]
    pub fn epoch(&self) -> u64 {
        self.epoch.load()
    }

    /// Snapshot of all discovered workspace-relative file paths (sorted).
    pub fn all_paths_snapshot(&self) -> Vec<String> {
        self.all_paths
            .read()
            .iter()
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// Snapshot of all discovered workspace files with exact in-RAM line counts
    /// and byte sizes (sorted by relative path, zero syscalls).
    pub fn file_stats_snapshot(&self) -> Vec<IndexedFileStat> {
        let paths = self.all_paths.read();
        let guard = self.inner.read();
        let mut out = Vec::with_capacity(paths.len());
        for (rel, bytes) in paths.iter() {
            let (lines, sz) = guard
                .path_to_id
                .get(rel.as_str())
                .and_then(|&id| guard.files.get(id as usize))
                .and_then(|s| s.as_ref())
                .map(|f| (Some(f.cached.line_count()), f.cached.stamp.size))
                .unwrap_or((None, *bytes));
            out.push(IndexedFileStat {
                rel_path: rel.clone(),
                lines,
                bytes: sz,
            });
        }
        out
    }

    /// Look up cached `(Option<line_count>, size_bytes)` for a single relative
    /// path in O(1) without touching disk.
    pub fn lookup_file_stat(&self, rel: &str) -> Option<(Option<usize>, u64)> {
        {
            let guard = self.inner.read();
            if let Some(&id) = guard.path_to_id.get(rel) {
                if let Some(f) = guard.files.get(id as usize).and_then(|s| s.as_ref()) {
                    return Some((Some(f.cached.line_count()), f.cached.stamp.size));
                }
            }
        }
        let paths = self.all_paths.read();
        paths
            .binary_search_by(|(p, _)| p.as_str().cmp(rel))
            .ok()
            .map(|idx| (None, paths[idx].1))
    }

    /// Ensure the initial full workspace index has been built from `picker`
    /// (or via the direct parallel walker when `workspace` lives under `.git/`).
    /// Multiple concurrent callers safely coalesce onto a single build.
    pub fn ensure_initialized(&self, picker: &SharedFilePicker, cache: &FileContentCache) {
        if self.is_ready() {
            return;
        }
        let mut building = self.build_lock.lock();
        if self.is_ready() {
            return;
        }
        if *building {
            while *building && !self.is_ready() {
                self.build_cond.wait(&mut building);
            }
            return;
        }
        *building = true;
        drop(building);

        self.sync_from_picker(picker, cache);
        self.ready.store(true, Ordering::Release);

        let mut building = self.build_lock.lock();
        *building = false;
        self.build_cond.notify_all();
    }

    /// Incrementally synchronize the in-RAM trigram index against `fff-search`'s
    /// live file list (or directly via [`walk_workspace_files`] when `workspace`
    /// has a `.git` ancestor or `fff-search` yields zero files). Unchanged files
    /// (matching `StatStamp`) are skipped with zero disk reads and zero re-indexing.
    pub fn sync_from_picker(&self, picker: &SharedFilePicker, cache: &FileContentCache) {
        let mut picker_entries: Vec<(String, PathBuf)> = if self.dotgit_ancestor {
            Vec::new()
        } else {
            picker
                .read()
                .ok()
                .and_then(|guard| {
                    guard.as_ref().map(|p| {
                        p.get_files()
                            .iter()
                            .filter(|item| !item.is_deleted())
                            .map(|item| {
                                let rel = item.relative_path(p);
                                let abs = self.workspace.join(&rel);
                                (rel, abs)
                            })
                            .collect()
                    })
                })
                .unwrap_or_default()
        };

        if picker_entries.is_empty() {
            picker_entries = walk_workspace_files(&self.workspace);
        }

        // Snapshot current stamps so we can stat-check & load outside the write lock.
        let existing_stamps: FxHashMap<String, StatStamp> = {
            let guard = self.inner.read();
            let mut map = FxHashMap::with_capacity_and_hasher(guard.live_count, Default::default());
            for f in guard.files.iter().flatten() {
                map.insert(f.rel_path.clone(), f.cached.stamp);
            }
            map
        };

        let live_set: FxHashSet<&str> = picker_entries.iter().map(|(r, _)| r.as_str()).collect();
        let removed_paths: Vec<String> = existing_stamps
            .keys()
            .filter(|rel| !live_set.contains(rel.as_str()))
            .cloned()
            .collect();

        // Parallel stat + load + trigram extraction only for new or stat-changed files.
        enum LoadItem {
            Indexed(String, u64, Arc<CachedFile>, Box<[u32]>),
            TooLarge(String, u64),
            UnchangedOrBinary(String, u64),
            Missing,
        }

        let loaded: Vec<LoadItem> = picker_entries
            .par_iter()
            .map(|(rel, abs)| {
                let Ok(meta) = fs::metadata(abs) else {
                    return LoadItem::Missing;
                };
                if !meta.is_file() {
                    return LoadItem::Missing;
                }
                let size = meta.len();
                if size > MAX_INDEXED_FILE_BYTES {
                    return LoadItem::TooLarge(rel.clone(), size);
                }
                let stamp = StatStamp::from_metadata(&meta);
                if existing_stamps.get(rel) == Some(&stamp) {
                    return LoadItem::UnchangedOrBinary(rel.clone(), size);
                }
                let Ok(cached) = cache.get_or_load(abs) else {
                    // Binary or non-UTF-8 file: keep path + size for `find`, skip trigram index.
                    return LoadItem::UnchangedOrBinary(rel.clone(), size);
                };
                let trigrams = extract_unique_trigrams(cached.content.as_bytes());
                LoadItem::Indexed(rel.clone(), size, cached, trigrams)
            })
            .collect();

        let mut paths: Vec<(String, u64)> = Vec::with_capacity(loaded.len());
        let mut mutated = false;
        {
            let mut guard = self.inner.write();
            for rel in removed_paths {
                if guard.remove(&rel) {
                    mutated = true;
                }
            }
            for item in loaded {
                match item {
                    LoadItem::Indexed(rel, size, cached, trigrams) => {
                        paths.push((rel.clone(), size));
                        if guard.upsert(rel, cached, trigrams) {
                            mutated = true;
                        }
                    }
                    LoadItem::TooLarge(rel, size) => {
                        paths.push((rel, size));
                        guard.overflowed = true;
                    }
                    LoadItem::UnchangedOrBinary(rel, size) => {
                        paths.push((rel, size));
                    }
                    LoadItem::Missing => {}
                }
            }
        }

        paths.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        paths.dedup_by(|a, b| a.0 == b.0);
        *self.all_paths.write() = paths;

        if mutated {
            self.epoch.bump();
        }
    }

    /// Synchronously upsert a single file after `write` or `edit`, reusing the
    /// exact `Arc<CachedFile>` already built by [`FileContentCache`].
    pub fn upsert_file(&self, rel_path: &str, cached: Arc<CachedFile>) {
        let size = cached.stamp.size;
        {
            let mut paths = self.all_paths.write();
            match paths.binary_search_by(|(p, _)| p.as_str().cmp(rel_path)) {
                Ok(pos) => paths[pos].1 = size,
                Err(pos) => paths.insert(pos, (rel_path.to_string(), size)),
            }
        }
        if size > MAX_INDEXED_FILE_BYTES {
            let mut guard = self.inner.write();
            guard.remove(rel_path);
            guard.overflowed = true;
            self.epoch.bump();
            return;
        }
        let trigrams = extract_unique_trigrams(cached.content.as_bytes());
        let mut guard = self.inner.write();
        guard.upsert(rel_path.to_string(), cached, trigrams);
        self.epoch.bump();
    }

    /// Synchronously remove a deleted file from the trigram index.
    pub fn remove_file(&self, rel_path: &str) {
        {
            let mut paths = self.all_paths.write();
            if let Ok(pos) = paths.binary_search_by(|(p, _)| p.as_str().cmp(rel_path)) {
                paths.remove(pos);
            }
        }
        let mut guard = self.inner.write();
        if guard.remove(rel_path) {
            self.epoch.bump();
        }
    }

    /// Execute a content search directly against the cache-aligned in-RAM index.
    pub fn search(&self, q: &SearchQuery<'_>, cache: &FileContentCache) -> Result<SearchOutcome> {
        if matches!(q.mode, GrepSearchMode::Fuzzy) && !self.dotgit_ancestor {
            return Ok(SearchOutcome::FallbackToFff);
        }

        let epoch = self.epoch.load();
        let cache_key = QueryCacheKey {
            query: q.query.map(str::to_string),
            patterns: q.patterns.map(|p| p.to_vec()),
            scope: q.scope.map(str::to_string),
            glob: q.glob_raw.map(str::to_string),
            mode: mode_tag(q.mode),
            case_mode: case_tag(q.case_mode),
            before_context: q.before_context,
            after_context: q.after_context,
            definitions_only: q.definitions_only,
            output_mode: output_tag(q.output_mode),
            max_results: q.limit,
        };

        if let Some(hit) = self.query_cache.get(&cache_key, epoch) {
            return Ok(SearchOutcome::Handled(hit.to_string()));
        }

        // Build matcher + extract required trigrams before taking index read lock.
        enum CompiledMatcher {
            LiteralExact(Vec<u8>),
            Aho(AhoCorasick),
            Regex(regex::bytes::Regex),
        }

        let (matcher, candidate_plan) = if let Some(patterns) = q.patterns {
            let pat_refs: Vec<&str> = patterns
                .iter()
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .collect();
            if pat_refs.is_empty() {
                bail!("grep `patterns` must contain at least one non-empty pattern");
            }
            let ci = is_case_insensitive_multi(&pat_refs, q.case_mode);
            let ac = AhoCorasickBuilder::new()
                .ascii_case_insensitive(ci)
                .build(&pat_refs)
                .context("failed to build multi-pattern SIMD matcher")?;
            let per_pat_trigrams: Option<Vec<Vec<u32>>> = if pat_refs.iter().all(|p| p.len() >= 3) {
                Some(
                    pat_refs
                        .iter()
                        .map(|p| extract_query_trigrams(p.as_bytes()))
                        .collect(),
                )
            } else {
                None
            };
            (
                CompiledMatcher::Aho(ac),
                CandidatePlan::Union(per_pat_trigrams),
            )
        } else {
            let raw = q
                .query
                .filter(|s| !s.is_empty())
                .context("grep requires `query` (or `patterns` array)")?;
            let effective_regex = match q.mode {
                GrepSearchMode::Regex => true,
                GrepSearchMode::Literal | GrepSearchMode::Fuzzy => false,
                GrepSearchMode::Auto => looks_like_regex(raw),
            };
            let ci = if matches!(q.mode, GrepSearchMode::Fuzzy) {
                true
            } else {
                is_case_insensitive_single(raw, q.case_mode)
            };
            if effective_regex {
                let re = BytesRegexBuilder::new(raw)
                    .case_insensitive(ci)
                    .build()
                    .with_context(|| format!("invalid regex pattern `{raw}`"))?;
                let trigrams = extract_regex_literal_trigrams(raw);
                (
                    CompiledMatcher::Regex(re),
                    CandidatePlan::Intersect(trigrams),
                )
            } else if !ci {
                let trigrams = extract_query_trigrams(raw.as_bytes());
                (
                    CompiledMatcher::LiteralExact(raw.as_bytes().to_vec()),
                    CandidatePlan::Intersect(trigrams),
                )
            } else {
                let ac = AhoCorasickBuilder::new()
                    .ascii_case_insensitive(true)
                    .build([raw])
                    .context("failed to build case-insensitive SIMD matcher")?;
                let trigrams = extract_query_trigrams(raw.as_bytes());
                (CompiledMatcher::Aho(ac), CandidatePlan::Intersect(trigrams))
            }
        };

        // Snapshot candidate files under a short read lock (zero disk syscalls!).
        let (mut candidates, mut total_files) = {
            let guard = self.inner.read();
            if guard.overflowed && !self.dotgit_ancestor {
                return Ok(SearchOutcome::FallbackToFff);
            }
            let raw_ids = match candidate_plan {
                CandidatePlan::Intersect(ref tgs) => guard.candidates_for_trigrams(tgs),
                CandidatePlan::Union(Some(ref groups)) => {
                    let mut union_ids: Vec<u32> = Vec::new();
                    for tgs in groups {
                        union_ids.extend(guard.candidates_for_trigrams(tgs));
                    }
                    union_ids.sort_unstable();
                    union_ids.dedup();
                    union_ids
                }
                CandidatePlan::Union(None) => guard.all_live_ids(),
            };

            // Pre-filter by `path` scope and `glob` BEFORE scanning any file bytes!
            let mut filtered: Vec<(String, Arc<CachedFile>)> = Vec::with_capacity(raw_ids.len());
            for id in raw_ids {
                let Some(f) = guard.files.get(id as usize).and_then(|s| s.as_ref()) else {
                    continue;
                };
                if !matches_scope(&f.rel_path, q.scope) {
                    continue;
                }
                if let Some(gm) = q.glob_matcher {
                    if !gm.is_match(&f.rel_path) {
                        continue;
                    }
                }
                filtered.push((f.rel_path.clone(), Arc::clone(&f.cached)));
            }
            filtered.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            (filtered, guard.live_count)
        };

        // Direct single-file fallback: if the caller explicitly scoped `path` to
        // an existing file on disk that isn't in the trigram index (e.g., a
        // gitignored file or one created outside the worker before sync), load
        // and scan it directly via `FileContentCache`.
        if candidates.is_empty() {
            if let Some(scope_rel) = q.scope {
                let already_indexed = self.inner.read().path_to_id.contains_key(scope_rel);
                if !already_indexed && q.glob_matcher.is_none_or(|gm| gm.is_match(scope_rel)) {
                    let abs = self.workspace.join(scope_rel);
                    if abs.is_file() {
                        if let Ok(cached) = cache.get_or_load(&abs) {
                            candidates.push((scope_rel.to_string(), cached));
                            total_files = total_files.max(1);
                        }
                    }
                }
            }
        }

        let files_searched = candidates.len();

        // Scan one candidate file in RAM and collect matching 0-based line numbers.
        let scan_file = |file: &CachedFile, max_for_file: usize| -> Vec<usize> {
            let bytes = file.content.as_bytes();
            let mut matched_lines: Vec<usize> = Vec::new();
            let mut last_line: Option<usize> = None;
            let mut hint = 0usize;

            let mut record_offset = |pos: usize| -> bool {
                let line_idx = file.line_index_for_offset(pos, hint);
                hint = line_idx;
                if last_line == Some(line_idx) {
                    return matched_lines.len() < max_for_file;
                }
                if q.definitions_only {
                    let text = file.line_text_0based(line_idx).unwrap_or("");
                    if !is_definition_line(text) {
                        return true;
                    }
                }
                last_line = Some(line_idx);
                matched_lines.push(line_idx);
                matched_lines.len() < max_for_file
            };

            match &matcher {
                CompiledMatcher::LiteralExact(needle) => {
                    let finder = memmem::Finder::new(needle);
                    for pos in finder.find_iter(bytes) {
                        if !record_offset(pos) {
                            break;
                        }
                    }
                }
                CompiledMatcher::Aho(ac) => {
                    for m in ac.find_iter(bytes) {
                        if !record_offset(m.start()) {
                            break;
                        }
                    }
                }
                CompiledMatcher::Regex(re) => {
                    for m in re.find_iter(bytes) {
                        if !record_offset(m.start()) {
                            break;
                        }
                    }
                }
            }
            matched_lines
        };

        // Run single-threaded for small candidate sets (zero rayon overhead), or
        // parallel across `rayon` when scanning many candidate files.
        let per_file_hits: Vec<(usize, Vec<usize>)> = if candidates.len() >= PARALLEL_SCAN_THRESHOLD
        {
            candidates
                .par_iter()
                .enumerate()
                .filter_map(|(idx, (_, file))| {
                    let lines = scan_file(file, q.limit);
                    if lines.is_empty() {
                        None
                    } else {
                        Some((idx, lines))
                    }
                })
                .collect()
        } else {
            let mut remaining = q.limit;
            let mut hits = Vec::new();
            for (idx, (_, file)) in candidates.iter().enumerate() {
                if remaining == 0 {
                    break;
                }
                let lines = scan_file(file, remaining);
                if !lines.is_empty() {
                    remaining = remaining.saturating_sub(lines.len());
                    hits.push((idx, lines));
                }
            }
            hits
        };

        let output = if per_file_hits.is_empty() {
            format!("No matches found (searched {files_searched} of {total_files} files).")
        } else {
            format_search_hits(&candidates, &per_file_hits, q)
        };

        // Populate query cache only if workspace epoch hasn't moved mid-search.
        if self.epoch.load() == epoch {
            self.query_cache
                .insert(cache_key, epoch, Arc::from(output.as_str()));
        }

        Ok(SearchOutcome::Handled(output))
    }
}

enum CandidatePlan {
    Intersect(Vec<u32>),
    Union(Option<Vec<Vec<u32>>>),
}

fn format_search_hits(
    candidates: &[(String, Arc<CachedFile>)],
    per_file_hits: &[(usize, Vec<usize>)],
    q: &SearchQuery<'_>,
) -> String {
    match q.output_mode {
        GrepOutputMode::FilesWithMatches => {
            let mut out = String::new();
            let mut total_matches = 0usize;
            for &(idx, ref lines) in per_file_hits {
                if total_matches >= q.limit {
                    break;
                }
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&candidates[idx].0);
                total_matches += lines.len();
            }
            out
        }
        GrepOutputMode::Count => {
            let mut counts = BTreeMap::<&str, usize>::new();
            let mut remaining = q.limit;
            for &(idx, ref lines) in per_file_hits {
                if remaining == 0 {
                    break;
                }
                let take = lines.len().min(remaining);
                *counts.entry(candidates[idx].0.as_str()).or_insert(0) += take;
                remaining -= take;
            }
            counts
                .into_iter()
                .map(|(file, c)| format!("{file}:{c}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        GrepOutputMode::Content => {
            use std::fmt::Write;
            let mut out = String::with_capacity(4096);
            let mut emitted = 0usize;
            for &(idx, ref lines) in per_file_hits {
                let (ref rel, ref file) = candidates[idx];
                let total_lines = file.line_count();
                for &line_idx in lines {
                    if emitted >= q.limit {
                        break;
                    }
                    if q.before_context > 0 {
                        let start = line_idx.saturating_sub(q.before_context);
                        for ctx_idx in start..line_idx {
                            let ctx = file.line_text_0based(ctx_idx).unwrap_or("");
                            let _ = writeln!(out, "{rel}-{}-{ctx}", ctx_idx + 1);
                        }
                    }
                    let line_text = file.line_text_0based(line_idx).unwrap_or("");
                    let _ = writeln!(out, "{rel}:{}:{line_text}", line_idx + 1);
                    if q.after_context > 0 {
                        let end = (line_idx + 1 + q.after_context).min(total_lines);
                        for ctx_idx in (line_idx + 1)..end {
                            let ctx = file.line_text_0based(ctx_idx).unwrap_or("");
                            let _ = writeln!(out, "{rel}-{}-{ctx}", ctx_idx + 1);
                        }
                    }
                    emitted += 1;
                }
                if emitted >= q.limit {
                    break;
                }
            }
            if out.ends_with('\n') {
                out.pop();
            }
            out
        }
    }
}

#[inline]
fn pack_trigram(b0: u8, b1: u8, b2: u8) -> u32 {
    ((b0.to_ascii_lowercase() as u32) << 16)
        | ((b1.to_ascii_lowercase() as u32) << 8)
        | (b2.to_ascii_lowercase() as u32)
}

/// Extract the deduplicated set of ASCII-lowercased 3-byte trigrams from a file.
fn extract_unique_trigrams(bytes: &[u8]) -> Box<[u32]> {
    if bytes.len() < 3 {
        return Box::new([]);
    }
    let est = (bytes.len() / 2).clamp(64, 16384);
    let mut set: FxHashSet<u32> = FxHashSet::with_capacity_and_hasher(est, Default::default());
    for win in bytes.windows(3) {
        set.insert(pack_trigram(win[0], win[1], win[2]));
    }
    set.into_iter().collect::<Vec<u32>>().into_boxed_slice()
}

/// Extract unique trigrams from a literal search query.
fn extract_query_trigrams(bytes: &[u8]) -> Vec<u32> {
    if bytes.len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(bytes.len() - 2);
    for win in bytes.windows(3) {
        out.push(pack_trigram(win[0], win[1], win[2]));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Conservatively extract guaranteed literal trigrams from a regex pattern.
/// Returns empty when top-level alternation (`|`) or uncertain quantifiers make
/// no literal substring guaranteed (zero false negatives).
fn extract_regex_literal_trigrams(pattern: &str) -> Vec<u32> {
    let bytes = pattern.as_bytes();
    let mut paren_depth = 0usize;
    let mut in_class = false;
    let mut runs: Vec<Vec<u8>> = Vec::new();
    let mut current: Vec<u8> = Vec::new();

    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_class {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b']' {
                in_class = false;
            }
            i += 1;
            continue;
        }

        if b == b'|' && paren_depth == 0 {
            // Top-level alternation: no single literal run is guaranteed.
            return Vec::new();
        }

        if b == b'\\' {
            if i + 1 >= bytes.len() {
                break;
            }
            let next = bytes[i + 1];
            // Escaped regex punctuation is a literal character; classes (\d, \w, \s, \b, ...) break runs.
            let is_escaped_literal = !next.is_ascii_alphanumeric();
            let optional_after = is_optional_quantifier(bytes, i + 2);
            if paren_depth == 0 && is_escaped_literal && !optional_after {
                current.push(next);
            } else if !current.is_empty() {
                runs.push(std::mem::take(&mut current));
            }
            i += 2;
            continue;
        }

        match b {
            b'[' => {
                if !current.is_empty() {
                    runs.push(std::mem::take(&mut current));
                }
                in_class = true;
            }
            b'(' => {
                if !current.is_empty() {
                    runs.push(std::mem::take(&mut current));
                }
                paren_depth += 1;
            }
            b')' => {
                if !current.is_empty() {
                    runs.push(std::mem::take(&mut current));
                }
                paren_depth = paren_depth.saturating_sub(1);
            }
            b'.' | b'^' | b'$' | b'*' | b'+' | b'?' | b'{' | b'}' | b'|' => {
                if !current.is_empty() {
                    runs.push(std::mem::take(&mut current));
                }
            }
            _ => {
                if paren_depth == 0 {
                    if is_optional_quantifier(bytes, i + 1) {
                        if !current.is_empty() {
                            runs.push(std::mem::take(&mut current));
                        }
                    } else {
                        current.push(b);
                    }
                }
            }
        }
        i += 1;
    }

    if !current.is_empty() {
        runs.push(current);
    }

    let mut trigrams = Vec::new();
    for run in runs {
        if run.len() >= 3 {
            for win in run.windows(3) {
                trigrams.push(pack_trigram(win[0], win[1], win[2]));
            }
        }
    }
    trigrams.sort_unstable();
    trigrams.dedup();
    trigrams
}

#[inline]
fn is_optional_quantifier(bytes: &[u8], pos: usize) -> bool {
    if pos >= bytes.len() {
        return false;
    }
    match bytes[pos] {
        b'?' | b'*' => true,
        b'{' => bytes.get(pos + 1) == Some(&b'0'),
        _ => false,
    }
}

#[inline]
fn is_case_insensitive_single(pattern: &str, mode: GrepCaseMode) -> bool {
    match mode {
        GrepCaseMode::Sensitive => false,
        GrepCaseMode::Insensitive => true,
        GrepCaseMode::Smart => !pattern.bytes().any(|b| b.is_ascii_uppercase()),
    }
}

#[inline]
fn is_case_insensitive_multi(patterns: &[&str], mode: GrepCaseMode) -> bool {
    match mode {
        GrepCaseMode::Sensitive => false,
        GrepCaseMode::Insensitive => true,
        GrepCaseMode::Smart => !patterns
            .iter()
            .any(|p| p.bytes().any(|b| b.is_ascii_uppercase())),
    }
}

#[inline]
fn looks_like_regex(pattern: &str) -> bool {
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

#[inline]
fn matches_scope(rel_path: &str, scope: Option<&str>) -> bool {
    let Some(prefix) = scope else {
        return true;
    };
    rel_path == prefix
        || (rel_path.len() > prefix.len()
            && rel_path.starts_with(prefix)
            && rel_path.as_bytes()[prefix.len()] == b'/')
}

/// Zero-allocation symbol/definition line classifier across common languages.
fn is_definition_line(line: &str) -> bool {
    let mut s = line.trim_start();
    // Strip leading visibility/qualifier prefixes (`pub`, `pub(crate)`, `export`, `async`, `unsafe`, `default`, `abstract`, `static`, `const`, `extern`).
    loop {
        if let Some(rest) = s.strip_prefix("pub(") {
            if let Some(close) = rest.find(')') {
                s = rest[close + 1..].trim_start();
                continue;
            }
        }
        let mut stripped = false;
        for kw in [
            "pub ",
            "export ",
            "default ",
            "async ",
            "unsafe ",
            "abstract ",
            "declare ",
            "inline ",
            "virtual ",
            "override ",
            "private ",
            "protected ",
            "public ",
            "internal ",
            "final ",
            "sealed ",
            "open ",
        ] {
            if let Some(rest) = s.strip_prefix(kw) {
                s = rest.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }

    for def_kw in [
        "fn ",
        "struct ",
        "enum ",
        "trait ",
        "impl ",
        "impl<",
        "type ",
        "const ",
        "static ",
        "mod ",
        "macro_rules!",
        "def ",
        "class ",
        "function ",
        "interface ",
        "func ",
        "fun ",
        "protocol ",
        "record ",
        "namespace ",
        "module ",
    ] {
        if s.starts_with(def_kw) {
            return true;
        }
    }
    false
}

#[inline]
fn mode_tag(m: GrepSearchMode) -> u8 {
    match m {
        GrepSearchMode::Auto => 0,
        GrepSearchMode::Literal => 1,
        GrepSearchMode::Regex => 2,
        GrepSearchMode::Fuzzy => 3,
    }
}

#[inline]
fn case_tag(c: GrepCaseMode) -> u8 {
    match c {
        GrepCaseMode::Smart => 0,
        GrepCaseMode::Sensitive => 1,
        GrepCaseMode::Insensitive => 2,
    }
}

#[inline]
fn output_tag(o: GrepOutputMode) -> u8 {
    match o {
        GrepOutputMode::Content => 0,
        GrepOutputMode::FilesWithMatches => 1,
        GrepOutputMode::Count => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_cached(content: &str, ino: u64) -> Arc<CachedFile> {
        CachedFile::build(
            StatStamp {
                dev: 1,
                ino,
                size: content.len() as u64,
                mtime_sec: 1,
                mtime_nsec: 0,
            },
            content.to_string(),
        )
    }

    #[test]
    fn structs_are_64_byte_cache_line_aligned() {
        assert_eq!(std::mem::align_of::<CacheLineWords>(), 64);
        assert_eq!(std::mem::size_of::<CacheLineWords>(), 64);
        assert_eq!(std::mem::align_of::<AlignedEpoch>(), 64);
        assert_eq!(std::mem::align_of::<QueryCacheShard>(), 64);
    }

    #[test]
    fn aligned_bitset_insert_intersect_and_collect() {
        let mut a = AlignedBitset::default();
        let mut b = AlignedBitset::default();
        for id in [0usize, 7, 63, 64, 511, 512, 1025] {
            a.insert(id);
        }
        for id in [7usize, 64, 512, 999, 1025] {
            b.insert(id);
        }
        assert!(a.intersect_with(&b));
        let mut out = Vec::new();
        a.collect_ids(&mut out);
        assert_eq!(out, vec![7, 64, 512, 1025]);
    }

    #[test]
    fn trigram_search_multi_regex_definitions_and_epoch_invalidation() {
        let cache = FileContentCache::default();
        let idx = CacheAlignedSearchIndex::new(PathBuf::from("/tmp/fake"));
        let long_line = format!(
            "pub fn needle_long() -> &'static str {{ \"{}\" }}\n",
            "x".repeat(2048)
        );
        idx.upsert_file(
            "src/alpha.rs",
            make_cached(
                &format!(
                    "// header\npub struct CageCoordinator {{\n    pub id: u64,\n}}\n{long_line}"
                ),
                1,
            ),
        );
        idx.upsert_file(
            "src/beta.rs",
            make_cached(
                "fn helper() {\n    let _ = CageCoordinator { id: 1 };\n}\n",
                2,
            ),
        );

        // Literal search returns untruncated >2 KiB line
        let res = idx
            .search(
                &SearchQuery {
                    query: Some("needle_long"),
                    patterns: None,
                    scope: None,
                    glob_raw: None,
                    glob_matcher: None,
                    mode: GrepSearchMode::Auto,
                    case_mode: GrepCaseMode::Smart,
                    before_context: 0,
                    after_context: 0,
                    definitions_only: false,
                    output_mode: GrepOutputMode::Content,
                    limit: 100,
                },
                &cache,
            )
            .unwrap();
        let SearchOutcome::Handled(out) = res else {
            panic!("expected Handled");
        };
        assert!(
            out.contains(&"x".repeat(2048)),
            "line should not be truncated"
        );

        // definitions_only filters out usages in beta.rs and keeps struct def in alpha.rs
        let defs = idx
            .search(
                &SearchQuery {
                    query: Some("CageCoordinator"),
                    patterns: None,
                    scope: None,
                    glob_raw: None,
                    glob_matcher: None,
                    mode: GrepSearchMode::Literal,
                    case_mode: GrepCaseMode::Sensitive,
                    before_context: 0,
                    after_context: 0,
                    definitions_only: true,
                    output_mode: GrepOutputMode::Content,
                    limit: 100,
                },
                &cache,
            )
            .unwrap();
        let SearchOutcome::Handled(defs_out) = defs else {
            panic!("expected Handled");
        };
        assert!(defs_out.contains("src/alpha.rs:2:pub struct CageCoordinator"));
        assert!(!defs_out.contains("src/beta.rs"));

        // Regex search with guaranteed literal prefix + alternation fallback
        let re_res = idx
            .search(
                &SearchQuery {
                    query: Some(r"pub struct Cage\w+"),
                    patterns: None,
                    scope: None,
                    glob_raw: None,
                    glob_matcher: None,
                    mode: GrepSearchMode::Regex,
                    case_mode: GrepCaseMode::Sensitive,
                    before_context: 0,
                    after_context: 0,
                    definitions_only: false,
                    output_mode: GrepOutputMode::Content,
                    limit: 100,
                },
                &cache,
            )
            .unwrap();
        let SearchOutcome::Handled(re_out) = re_res else {
            panic!("expected Handled");
        };
        assert!(re_out.contains("src/alpha.rs:2:"));

        // Upsert invalidates cached query via epoch bump immediately
        let prev_epoch = idx.epoch();
        idx.upsert_file(
            "src/gamma.rs",
            make_cached("pub fn needle_long_two() {}\n", 3),
        );
        assert!(idx.epoch() > prev_epoch);
        let res2 = idx
            .search(
                &SearchQuery {
                    query: Some("needle_long"),
                    patterns: None,
                    scope: None,
                    glob_raw: None,
                    glob_matcher: None,
                    mode: GrepSearchMode::Literal,
                    case_mode: GrepCaseMode::Smart,
                    before_context: 0,
                    after_context: 0,
                    definitions_only: false,
                    output_mode: GrepOutputMode::FilesWithMatches,
                    limit: 100,
                },
                &cache,
            )
            .unwrap();
        let SearchOutcome::Handled(out2) = res2 else {
            panic!("expected Handled");
        };
        assert!(out2.contains("src/alpha.rs"));
        assert!(out2.contains("src/gamma.rs"));
    }

    #[test]
    fn walk_and_search_inside_dotgit_ri_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join(".git/ri-worktrees/session-1234");
        fs::create_dir_all(wt.join("src")).unwrap();
        fs::create_dir_all(wt.join("target")).unwrap();
        // Worktree `.git` pointer file (exact layout used by ri session worktrees).
        fs::write(wt.join(".git"), "gitdir: ../../worktrees/session-1234\n").unwrap();
        fs::write(wt.join(".gitignore"), "target/\nignored.txt\n").unwrap();
        fs::write(wt.join("justfile"), "sg:\n    echo sg-recipe\n").unwrap();
        fs::write(wt.join("src/lib.rs"), "pub fn sg_helper() -> u32 { 42 }\n").unwrap();
        fs::write(wt.join("target/build.log"), "sg should be ignored\n").unwrap();
        fs::write(wt.join("ignored.txt"), "sg_ignored_secret\n").unwrap();

        assert!(workspace_has_dotgit_ancestor(&wt));

        let picker = SharedFilePicker::default();
        let cache = FileContentCache::default();
        let idx = CacheAlignedSearchIndex::new(wt.clone());
        idx.ensure_initialized(&picker, &cache);

        let paths = idx.all_paths_snapshot();
        assert!(paths.contains(&"justfile".to_string()), "paths={paths:?}");
        assert!(paths.contains(&"src/lib.rs".to_string()), "paths={paths:?}");
        assert!(paths.contains(&".gitignore".to_string()), "paths={paths:?}");
        assert!(
            !paths
                .iter()
                .any(|p| Path::new(p).components().any(|c| c.as_os_str() == ".git")),
            "paths={paths:?}"
        );
        assert!(!paths.iter().any(|p| p.starts_with("target/")));

        // 2-char query ("sg") scoped to justfile
        let res = idx
            .search(
                &SearchQuery {
                    query: Some("sg"),
                    patterns: None,
                    scope: Some("justfile"),
                    glob_raw: None,
                    glob_matcher: None,
                    mode: GrepSearchMode::Auto,
                    case_mode: GrepCaseMode::Smart,
                    before_context: 0,
                    after_context: 0,
                    definitions_only: false,
                    output_mode: GrepOutputMode::Content,
                    limit: 50,
                },
                &cache,
            )
            .unwrap();
        let SearchOutcome::Handled(out) = res else {
            panic!("expected Handled");
        };
        assert!(out.contains("justfile:1:sg:"), "out={out}");

        // Direct single-file scope fallback works even on a gitignored file
        let ig_res = idx
            .search(
                &SearchQuery {
                    query: Some("sg_ignored_secret"),
                    patterns: None,
                    scope: Some("ignored.txt"),
                    glob_raw: None,
                    glob_matcher: None,
                    mode: GrepSearchMode::Literal,
                    case_mode: GrepCaseMode::Sensitive,
                    before_context: 0,
                    after_context: 0,
                    definitions_only: false,
                    output_mode: GrepOutputMode::Content,
                    limit: 50,
                },
                &cache,
            )
            .unwrap();
        let SearchOutcome::Handled(ig_out) = ig_res else {
            panic!("expected Handled");
        };
        assert!(
            ig_out.contains("ignored.txt:1:sg_ignored_secret"),
            "ig_out={ig_out}"
        );
    }
}
