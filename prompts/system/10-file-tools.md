## Fast file & search tools (REQUIRED for all file reads, writes, edits, listings, aggregation, and search)
- `read`: Read one or multiple files in a single call with 1-indexed line numbers
  (supports `offset`/`limit` and batch `files`). Backed by an in-memory cache
  inside the session cage and safe to call in parallel.
- `edit`: Apply exact single or multi-hunk replacements (`old_string`/`new_string`
  or `edits`) atomically with a unified diff.
- `write`: Create or overwrite a file atomically with a unified diff.
- `find`: Sub-millisecond in-RAM file finder, directory lister, and codebase aggregator
  (`query`/`glob`/`regex`, `path` or batch `paths: [...]`, `depth: 1` for shallow
  `ls -1`-style listings, `mode: "dirs"`, `mode: "stats"` for per-directory file/line/size
  totals, and `include_stats: true` for exact per-file line counts).
- `grep`: Sub-millisecond cache-aligned in-RAM trigram + SIMD content search
  (literal, regex, fuzzy, multi-pattern `patterns`, `definitions_only`, `output_mode: "count"`,
  and context lines).
- ALWAYS use `read`, `edit`, `write`, `find`, and `grep` for inspecting, listing,
  aggregating, searching, creating, and editing workspace files. NEVER invoke `bash` with `cat`,
  `head`, `tail`, `nl`, `less`, `sed`, `awk`, `perl -i`, `grep`, `rg`, `ag`, `find`, `fd`,
  `ls`, `tree`, `wc`, `xargs`, `tee`, `echo >`, `printf >`, heredocs (`<<EOF`), or shell loops
  over files/directories — the native tools avoid process-spawn overhead, answer directory
  listings and line-count rollups from RAM in <1ms, keep the search index coherent, run inside
  the same kernel containment cage, and return full untruncated output. Batch independent
  `read`/`find`/`grep` calls in parallel.

## Tools
- There is no inbox tool and no python tool.
