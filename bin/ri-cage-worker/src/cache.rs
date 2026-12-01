//! Cache-line-aligned, `stat`-validated in-memory file & line-offset cache.
//!
//! Designed for high-frequency `read`/`edit`/`grep` bursts from 300+ tok/s LLMs:
//! - 16 `#[repr(C, align(64))]` shards prevent false sharing and minimize
//!   `RwLock` contention across concurrent worker threads.
//! - Every cache entry is validated against filesystem `stat` metadata
//!   `(dev, ino, mtime_sec, mtime_nsec, size)`, so external edits (e.g. from
//!   `bash` or git) are detected immediately without stale reads.
//! - Contiguous `u32` line-start byte offsets are built once per file version
//!   using SIMD `memchr::memchr_iter(b'\n', ...)`, giving $O(1)$ line-range
//!   slicing and zero-truncation formatting.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use parking_lot::RwLock;

const NUM_SHARDS: usize = 16;
/// Default total memory budget across all shards (128 MiB).
const DEFAULT_MAX_BYTES: usize = 128 * 1024 * 1024;
/// Files larger than this are read directly from disk instead of held in RAM
/// (still returned in full with zero truncation).
const MAX_CACHED_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// Compact, cache-line-aligned filesystem stat fingerprint for O(1) validity checks.
#[repr(C, align(64))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatStamp {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: u32,
}

impl StatStamp {
    pub fn from_metadata(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        let (dev, ino) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(not(unix))]
        let (dev, ino) = (0u64, 0u64);

        let (mtime_sec, mtime_nsec) = match meta.modified() {
            Ok(ts) => match ts.duration_since(UNIX_EPOCH) {
                Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
                Err(e) => {
                    let d = e.duration();
                    (-(d.as_secs() as i64), d.subsec_nanos())
                }
            },
            Err(_) => (0, 0),
        };

        Self {
            dev,
            ino,
            size: meta.len(),
            mtime_sec,
            mtime_nsec,
        }
    }
}

/// Immutable cached representation of a UTF-8 text file with SIMD-indexed line starts.
#[derive(Debug)]
pub struct CachedFile {
    pub stamp: StatStamp,
    pub content: Arc<str>,
    /// Byte offset of the start of each line (`line_starts[i]` is 0-indexed line `i`).
    /// For non-empty content, always begins with `0`. Empty files have `line_starts = []`.
    pub line_starts: Arc<[usize]>,
}

impl CachedFile {
    pub fn build(stamp: StatStamp, content: String) -> Arc<Self> {
        let line_starts = index_line_starts(content.as_bytes());
        Arc::new(Self {
            stamp,
            content: Arc::from(content.into_boxed_str()),
            line_starts: Arc::from(line_starts.into_boxed_slice()),
        })
    }

    /// Total number of logical lines in the file.
    #[inline]
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Return the exact raw line text (without trailing `\n` or `\r\n`) for a
    /// 1-based line number in $O(1)$.
    #[inline]
    pub fn line_text(&self, line_1based: usize) -> Option<&str> {
        if line_1based == 0 || line_1based > self.line_starts.len() {
            return None;
        }
        let idx = line_1based - 1;
        let start = self.line_starts[idx];
        let mut end = if idx + 1 < self.line_starts.len() {
            self.line_starts[idx + 1]
        } else {
            self.content.len()
        };
        let bytes = self.content.as_bytes();
        if end > start && bytes[end - 1] == b'\n' {
            end -= 1;
        }
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        Some(&self.content[start..end])
    }

    /// Return the 0-based line index containing `byte_offset`, accelerating
    /// monotonically increasing search matches with a `hint_0based` cursor.
    #[inline]
    pub fn line_index_for_offset(&self, byte_offset: usize, hint_0based: usize) -> usize {
        let len = self.line_starts.len();
        if len <= 1 {
            return 0;
        }
        if hint_0based < len && self.line_starts[hint_0based] <= byte_offset {
            let next_idx = hint_0based + 1;
            if next_idx >= len || byte_offset < self.line_starts[next_idx] {
                return hint_0based;
            }
            if next_idx + 1 >= len || byte_offset < self.line_starts[next_idx + 1] {
                return next_idx;
            }
            let rel = self.line_starts[next_idx..].partition_point(|&s| s <= byte_offset);
            return next_idx + rel.saturating_sub(1);
        }
        self.line_starts
            .partition_point(|&s| s <= byte_offset)
            .saturating_sub(1)
    }

    /// Return the exact raw line text (without trailing `\n` or `\r\n`) for a
    /// 0-based line index in $O(1)$.
    #[inline]
    pub fn line_text_0based(&self, line_0based: usize) -> Option<&str> {
        self.line_text(line_0based + 1)
    }

    /// Format a 1-indexed line range `[offset .. offset + limit)` with line
    /// numbers and **zero truncation**.
    pub fn format_lines(&self, offset: Option<usize>, limit: Option<usize>) -> String {
        let total_lines = self.line_starts.len();
        if total_lines == 0 {
            return String::new();
        }
        let start_1 = offset.unwrap_or(1).max(1);
        if start_1 > total_lines {
            return format!("(offset {start_1} is past end of file; file has {total_lines} lines)");
        }
        let end_1 = match limit {
            Some(0) => return String::new(),
            Some(lim) => start_1
                .saturating_add(lim)
                .saturating_sub(1)
                .min(total_lines),
            None => total_lines,
        };

        let start_byte = self.line_starts[start_1 - 1];
        let end_byte = if end_1 < total_lines {
            self.line_starts[end_1]
        } else {
            self.content.len()
        };
        let slice_bytes = end_byte.saturating_sub(start_byte);
        let line_count = end_1 - start_1 + 1;
        let num_width = digit_count(end_1);
        let mut out = String::with_capacity(slice_bytes + line_count * (num_width + 3));

        for line_no in start_1..=end_1 {
            use std::fmt::Write;
            let text = self.line_text(line_no).unwrap_or("");
            let _ = writeln!(out, "{line_no:>num_width$}| {text}");
        }
        out
    }

    #[inline]
    fn memory_bytes(&self) -> usize {
        self.content.len() + self.line_starts.len() * std::mem::size_of::<usize>()
    }
}

/// Build contiguous line-start byte offsets using SIMD `memchr`.
fn index_line_starts(bytes: &[u8]) -> Vec<usize> {
    if bytes.is_empty() {
        return Vec::new();
    }
    // Heuristic pre-allocation: ~48 bytes per line avoids repeated reallocations.
    let mut starts = Vec::with_capacity((bytes.len() / 48).max(16));
    starts.push(0);
    for pos in memchr::memchr_iter(b'\n', bytes) {
        let next = pos + 1;
        if next < bytes.len() {
            starts.push(next);
        }
    }
    starts
}

#[inline]
fn digit_count(mut n: usize) -> usize {
    let mut d = 1;
    while n >= 10 {
        n /= 10;
        d += 1;
    }
    d
}

#[derive(Default)]
struct ShardInner {
    entries: HashMap<PathBuf, Arc<CachedFile>>,
    order: VecDeque<PathBuf>,
    bytes: usize,
}

/// Each shard occupies its own 64-byte cache line to avoid false sharing
/// across worker threads.
#[repr(C, align(64))]
struct CacheShard {
    inner: RwLock<ShardInner>,
}

impl Default for CacheShard {
    fn default() -> Self {
        Self {
            inner: RwLock::new(ShardInner::default()),
        }
    }
}

/// Sharded, cache-line-aligned, `stat`-validated file content cache.
pub struct FileContentCache {
    shards: Box<[CacheShard; NUM_SHARDS]>,
    max_bytes_per_shard: usize,
}

impl Default for FileContentCache {
    fn default() -> Self {
        Self::with_capacity_bytes(DEFAULT_MAX_BYTES)
    }
}

impl FileContentCache {
    pub fn with_capacity_bytes(max_bytes: usize) -> Self {
        let shards = std::array::from_fn(|_| CacheShard::default());
        Self {
            shards: Box::new(shards),
            max_bytes_per_shard: (max_bytes / NUM_SHARDS).max(256 * 1024),
        }
    }

    #[inline]
    fn shard_for(&self, path: &Path) -> &CacheShard {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        let idx = (h.finish() as usize) & (NUM_SHARDS - 1);
        &self.shards[idx]
    }

    /// Return a `stat`-validated cached file, loading and indexing from disk on
    /// miss or modification. Rejects binary files (containing NUL bytes or
    /// invalid UTF-8) with an `InvalidData` error.
    pub fn get_or_load(&self, path: &Path) -> io::Result<Arc<CachedFile>> {
        let meta = fs::metadata(path)?;
        if meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is a directory", path.display()),
            ));
        }
        let stamp = StatStamp::from_metadata(&meta);
        let shard = self.shard_for(path);

        // Fast path: read-locked stat-stamp match.
        {
            let guard = shard.inner.read();
            if let Some(entry) = guard.entries.get(path) {
                if entry.stamp == stamp {
                    return Ok(Arc::clone(entry));
                }
            }
        }

        // Slow path: read from disk outside the shard lock.
        let bytes = fs::read(path)?;
        let content = decode_text_bytes(bytes, path)?;
        let file = CachedFile::build(stamp, content);

        if stamp.size <= MAX_CACHED_FILE_BYTES {
            self.insert_entry(shard, path.to_path_buf(), Arc::clone(&file));
        }

        Ok(file)
    }

    /// Immediately populate the cache after `write` or `edit` so subsequent
    /// reads hit RAM with zero disk I/O. Returns the newly built `Arc<CachedFile>`
    /// so the search index can share the exact same allocation.
    pub fn put_after_write(&self, path: &Path, content: String) -> Option<Arc<CachedFile>> {
        let Ok(meta) = fs::metadata(path) else {
            self.invalidate(path);
            return None;
        };
        let stamp = StatStamp::from_metadata(&meta);
        let file = CachedFile::build(stamp, content);
        if stamp.size > MAX_CACHED_FILE_BYTES {
            self.invalidate(path);
            return Some(file);
        }
        let shard = self.shard_for(path);
        self.insert_entry(shard, path.to_path_buf(), Arc::clone(&file));
        Some(file)
    }

    /// Share an already-loaded `Arc<CachedFile>` (e.g. loaded by the search
    /// indexer) with the read cache if it fits within the per-file size cap.
    pub fn insert_loaded(&self, path: &Path, file: Arc<CachedFile>) {
        if file.stamp.size <= MAX_CACHED_FILE_BYTES {
            let shard = self.shard_for(path);
            self.insert_entry(shard, path.to_path_buf(), file);
        }
    }

    /// Evict a single path from the cache.
    pub fn invalidate(&self, path: &Path) {
        let shard = self.shard_for(path);
        let mut guard = shard.inner.write();
        if let Some(old) = guard.entries.remove(path) {
            guard.bytes = guard.bytes.saturating_sub(old.memory_bytes());
        }
    }

    /// Clear all cached entries across all shards.
    pub fn clear(&self) {
        for shard in self.shards.iter() {
            let mut guard = shard.inner.write();
            guard.entries.clear();
            guard.order.clear();
            guard.bytes = 0;
        }
    }

    fn insert_entry(&self, shard: &CacheShard, path: PathBuf, file: Arc<CachedFile>) {
        let entry_bytes = file.memory_bytes();
        let mut guard = shard.inner.write();
        if let Some(prev) = guard.entries.insert(path.clone(), file) {
            guard.bytes = guard.bytes.saturating_sub(prev.memory_bytes());
        } else {
            guard.order.push_back(path);
        }
        guard.bytes = guard.bytes.saturating_add(entry_bytes);

        // FIFO eviction when the shard exceeds its memory budget.
        while guard.bytes > self.max_bytes_per_shard {
            let Some(evict_path) = guard.order.pop_front() else {
                break;
            };
            if let Some(removed) = guard.entries.remove(&evict_path) {
                guard.bytes = guard.bytes.saturating_sub(removed.memory_bytes());
            }
        }
    }
}

fn decode_text_bytes(bytes: Vec<u8>, path: &Path) -> io::Result<String> {
    // Reject obvious binary files quickly using SIMD memchr on the first 8 KiB.
    let probe = &bytes[..bytes.len().min(8192)];
    if memchr::memchr(0, probe).is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} appears to be a binary file", path.display()),
        ));
    }
    String::from_utf8(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not valid UTF-8 text", path.display()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_stamp_and_shards_are_cache_line_aligned() {
        assert_eq!(std::mem::align_of::<StatStamp>(), 64);
        assert_eq!(std::mem::align_of::<CacheShard>(), 64);
    }

    #[test]
    fn cache_hits_and_invalidates_on_external_modify() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.txt");
        fs::write(&file, "alpha\nbeta\ngamma\n").unwrap();

        let cache = FileContentCache::default();
        let first = cache.get_or_load(&file).unwrap();
        assert_eq!(first.line_count(), 3);
        assert_eq!(first.line_text(2), Some("beta"));

        // Second read must return the exact same Arc allocation (cache hit).
        let second = cache.get_or_load(&file).unwrap();
        assert!(Arc::ptr_eq(&first, &second));

        // External write changes size -> stat stamp mismatch -> reloads cleanly.
        fs::write(&file, "alpha\nbeta-updated\ngamma\ndelta\n").unwrap();
        let third = cache.get_or_load(&file).unwrap();
        assert!(!Arc::ptr_eq(&first, &third));
        assert_eq!(third.line_count(), 4);
        assert_eq!(third.line_text(2), Some("beta-updated"));
        assert_eq!(third.line_text(4), Some("delta"));
    }

    #[test]
    fn format_lines_preserves_full_content_without_truncation() {
        let big_line = "x".repeat(20_000);
        let content = format!("line1\n{big_line}\nline3\n");
        let stamp = StatStamp {
            dev: 1,
            ino: 2,
            size: content.len() as u64,
            mtime_sec: 0,
            mtime_nsec: 0,
        };
        let cached = CachedFile::build(stamp, content);
        let rendered = cached.format_lines(None, None);
        assert!(rendered.contains(&big_line));
        assert_eq!(rendered.lines().count(), 3);

        let ranged = cached.format_lines(Some(2), Some(1));
        assert_eq!(ranged, format!("2| {big_line}\n"));
    }
}
