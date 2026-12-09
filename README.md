# RI

A Rust AI coding agent with a sandboxed tool runtime, SQLite session store, and native GPUI desktop client.

## Workspace

| Crate | Path | Role |
|---|---|---|
| `ri-sdk` | `crates/ri-sdk` | Shared domain types, wire protocol, provider API client, config, tool runtime, and WebSocket RPC client |
| `ri-session` | `crates/ri-session` | SQLite-backed session tree persistence |
| `ri-engine` | `crates/ri-engine` | Agent loop — LLM streaming, tool execution, context management, and compaction |
| `ri-cage-abi` | `crates/ri-cage-abi` | Zero-copy `rkyv` wire ABI for the sandboxed worker pipe |
| `ri-cage` | `crates/ri-cage` | Sandbox policy compiler, macOS Seatbelt runner, and Linux eBPF daemon (`ripd`) |
| `ri-cage-worker` | `bin/ri-cage-worker` | Persistent sandboxed file & search worker binary |
| `ri-server` | `bin/ri-server` | Embeddable server library and `ri-server` daemon (Axum/WebSocket, SQLite, tools, subagents) |
| `ri-desktop` | `bin/ri-desktop` | Native GPUI desktop application |

`crates/ri-cage-ebpf` is excluded from the default workspace and built with nightly Rust + `bpf-linker` on Linux.

## Prompts

Every agent prompt (the session system prompt and its sections, the subagent role
instructions, the compaction summarizer, the vision describer, the turn nudges) lives as
Markdown under [`prompts/`](prompts/) and is compiled in with `include_str!`. Edit the
`.md` file, rebuild, and the change ships. [`prompts/README.md`](prompts/README.md) maps
each file to the code that loads it.

## Installation

### Prerequisites

- **Rust** via [`rustup`](https://rustup.rs/) (Rust 1.98+ or `nightly` is required for `ri-desktop`)
- **[`just`](https://github.com/casey/just)** (optional task runner — e.g. `brew install just` or `cargo install just`)
- **macOS**: Xcode Command Line Tools (`xcode-select --install`). Sandboxing uses macOS Seatbelt out of the box.
- **Linux**: Kernel with BPF LSM enabled (`bpf` in `/sys/kernel/security/lsm`), plus nightly Rust and `bpf-linker` to build the eBPF sandbox (`ripd`):
  ```bash
  rustup toolchain install nightly --profile minimal --component rust-src,llvm-tools-preview
  cargo install bpf-linker
  ```

### Clone & Run

```bash
git clone https://github.com/hhamud/ri.git
cd ri

# Run the native desktop app (embeds ri-server and builds ri-cage-worker)
just desktop

# Or build and run the standalone headless server
just build
./target/release/ri-server
```

Without `just`, run `cargo` directly:

```bash
# Desktop app (use +nightly if your stable rustc is < 1.98)
cargo build --release -p ri-cage-worker
cargo run --release -p ri-desktop

# Standalone server (macOS)
cargo build --release -p ri-server -p ri-cage-worker --no-default-features --features ri-server/macos-sandbox
./target/release/ri-server

# Standalone server (Linux eBPF)
cargo build --release -p ri-server -p ri-cage-worker --no-default-features --features ri-server/linux-ebpf,ri-cage/linux-ebpf
./target/release/ri-server
```

## Sandboxing & Undo

- **OS-Enforced Workspace Cage**: Every agent `bash` command and persistent `ri-cage-worker` process runs inside an OS sandbox — **macOS Seatbelt** (`sandbox-exec`) or **Linux eBPF LSM** (`ripd`) — confining file writes and deletions strictly to the active workspace while denying credential stores and backup paths.
- **Hardened Worker Pool**: File and search tools (`read`, `write`, `edit`, `grep`, `find`) run inside pooled `ri-cage-worker` processes (keyed by workspace + policy hash via `moka`) with network disabled and `fork`/`exec` blocked. After `bash` or Undo mutates files on disk, pooled workers automatically resync their search index.
- **Out-of-Cage CoW + Delta Undo**: Every `write`, `edit`, and `bash` mutation (`Created`, `Modified`, `Deleted`) is recorded in SQLite per turn and tool step, backed by a content-addressed store at `~/.ri/backups/undo/` outside the cage:
  - Uses zero-copy **CoW reflinks** on APFS/Btrfs/XFS (`reflink-copy`) with `zstd` fallback for baselines, plus compact `diffy` reverse/forward patches for text edits (10 MiB/file cap, 500 MiB LRU GC).
  - Does **not** depend on `.git/` inside the workspace, so accidental deletions (even `rm -rf` in a non-git folder) remain recoverable and unreachable by the sandboxed agent.
  - Verifies `blake3` hashes before restoring so edits made manually outside the session are never silently overwritten.

## Configuration

- **Database**: `ri-server` stores its SQLite database in `~/Library/Application Support/ri/ri.db` on macOS or `$XDG_DATA_HOME/ri/ri.db` on Linux. Pass `--config /path/to/ri.db` to override.
- **Undo Store**: Out-of-cage CoW/compressed undo blobs live in `~/.ri/backups/undo/` (protected from the sandbox and automatically garbage-collected to 500 MiB).
- **Providers & Auth**: Configure provider API keys, OAuth (ChatGPT / SuperGrok), web search (Serper), and server settings in the desktop **Settings** view. Credentials are stored server-side and never returned to clients.
- **Network & Auth**: The server binds `127.0.0.1:7360` by default with auth disabled. Set `auth_token` in server config before exposing it on a network.

## Development

```bash
just check          # Clippy on core crates + desktop check
just test-all       # Full workspace test suite
just desktop-check  # Desktop unit tests + check
```

### Comments (`ri-coments`)

`tools/ri-coments` counts, gates and strips comments and doc comments. It works
on tokens (`rustc_lexer`, the lexer rust-analyzer uses), so `//` inside a URL
literal, `*/` inside a raw string and `'a` lifetimes are never mistaken for
comments.

```bash
just coments                 # counts by kind, worst files first
just coments-all             # every file that has a comment
just coments-none            # exit 1 if any comment exists anywhere (strict)
just coments-gate            # fail if the branch adds comments (what CI runs)
just staged                  # what the pre-commit hook checks, right now
just coments-strip           # comment-free copies under target/coments (source untouched)
```

### The pre-commit hook

`just hooks-install` sets `core.hooksPath=.githooks` for this clone, after which
every `git commit` runs `.githooks/pre-commit`. It gates **the index**, not the
worktree, so unstaged scratch work cannot trip it and the check matches exactly
what the commit would contain:

```console
$ git commit -m "add session timeout"
FAIL   crates/ri-session/src/lib.rs  40 -> 43 (+3, doc +2, comment +1)
         412:5  doc  /// Timeout after which the session is reaped.
1 file(s) added comments or doc comments. …
```

Escape hatches: a `// coments:allow` line in the file, `RI_SKIP_COMENTS=1`, or
`git commit --no-verify`. The marker takes an optional reason, which the gate
echoes back — `// coments:allow: drops every capability before exec` — so an
exemption explains itself where it is granted; `ri-coments`' own sources carry
one, because the tool is the one thing in the tree that has to be about
comments.

The hook deliberately **fails open** — a missing
`cargo`, an unbuilt workspace or an offline checkout prints a warning and lets
the commit through, because a broken toolchain must never block work; CI still
runs the gate. Merge commits are skipped (their content was reviewed already);
rebase and amend are not.

Doc comments are rustdoc input, doctests and the SAFETY rationale on the unsafe
FFI in `ri-cage`, so nothing here rewrites the tree by default; `coments-gate`
only refuses *new* ones. `just coments-strip` writes an artifact and verifies
every file's non-comment token stream is byte-identical before writing;
`just coments-strip-in-place` is the destructive version, for throwaway
branches.

## License

Dual-licensed under either of

- [Apache License, Version 2.0](LICENSE-APACHE)
- [MIT license](LICENSE-MIT)

at your option. Every crate in this workspace declares `license = "MIT OR Apache-2.0"`.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this project by you, as defined in the Apache-2.0 license, shall be dual-licensed as above,
without any additional terms or conditions.

Third-party fonts and icons bundled with the desktop app stay under their own licenses, listed
in [`bin/ri-desktop/assets/licenses/`](bin/ri-desktop/assets/licenses/).
