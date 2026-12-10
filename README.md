# RI

A Rust AI coding agent: sandboxed tool runtime, SQLite session store, native GPUI desktop client.

## Workspace

| Crate | Path | Role |
|---|---|---|
| `ri-sdk` | `crates/ri-sdk` | Domain types, wire protocol, provider API client, config, tool runtime, WebSocket RPC client |
| `ri-session` | `crates/ri-session` | SQLite session tree persistence |
| `ri-engine` | `crates/ri-engine` | Agent loop: LLM streaming, tool execution, context management, compaction |
| `ri-cage-abi` | `crates/ri-cage-abi` | Zero-copy `rkyv` wire ABI for the sandboxed worker pipe |
| `ri-cage` | `crates/ri-cage` | Sandbox policy compiler, macOS Seatbelt runner, Linux eBPF daemon (`ripd`) |
| `ri-cage-worker` | `bin/ri-cage-worker` | Persistent sandboxed file and search worker binary |
| `ri-server` | `bin/ri-server` | Embeddable server library and `ri-server` daemon (Axum/WebSocket, SQLite, tools, subagents) |
| `ri-desktop` | `bin/ri-desktop` | Native GPUI desktop application |

`crates/ri-cage-ebpf` sits outside the default workspace: nightly Rust and `bpf-linker` on Linux.

## Prompts

Agent prompts are Markdown in [`prompts/`](prompts/), compiled in with `include_str!`.
[`prompts/README.md`](prompts/README.md) maps each file to the code that loads it.

## Installation

### Prerequisites

- Rust via [`rustup`](https://rustup.rs/); `ri-desktop` needs 1.98+ or `nightly`.
- [`just`](https://github.com/casey/just), optional: `brew install just` or `cargo install just`.
- macOS: Xcode Command Line Tools (`xcode-select --install`); Seatbelt needs no extra install.
- Linux: BPF LSM kernel (`bpf` in `/sys/kernel/security/lsm`), nightly Rust, `bpf-linker` for `ripd`
  ```bash
  rustup toolchain install nightly --profile minimal --component rust-src,llvm-tools-preview
  cargo install bpf-linker
  ```

### Clone & run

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

## Sandboxing & undo

- Every `bash` command and `ri-cage-worker` runs in an OS sandbox: Seatbelt via `sandbox-exec`, or
  the Linux eBPF LSM daemon `ripd`. Writes and deletions reach the active workspace only, and
  credential stores and the backup directory are denied.
- File and search tools (`read`, `write`, `edit`, `grep`, `find`) run in pooled `ri-cage-worker`
  processes keyed by workspace and policy hash via `moka`, with no network and no `fork` or exec.
  A pooled worker resyncs its search index after `bash` or Undo changes files.
- Every `write`, `edit`, and `bash` mutation (`Created`, `Modified`, `Deleted`) is recorded in
  SQLite per turn and tool step, contents at `~/.ri/backups/undo/` outside the cage:
  - Reflink baselines (zero-copy CoW) on APFS, Btrfs and XFS (`reflink-copy`) fall back to `zstd`;
    text edits are `diffy` patches; 10 MiB per file, 500 MiB LRU cap.
  - No `.git/` dependency: deletions recover outside a repository; the agent cannot reach the store.
  - Undo checks `blake3` before each restore; an outside edit becomes a conflict and is left alone.

## Configuration

`ri-server` keeps its SQLite database at `~/Library/Application Support/ri/ri.db` on macOS or
`$XDG_DATA_HOME/ri/ri.db` on Linux; `--config /path/to/ri.db` points it elsewhere.
Provider API keys, OAuth logins (ChatGPT, SuperGrok), the Serper web search key and server settings
are set in the desktop Settings view; credentials stay server-side and are not returned to clients.
The server binds `127.0.0.1:7360` with auth disabled; set `auth_token` before network exposure.

## Development

`just check` lints every crate with clippy at `-D warnings`, `just test-all` runs unit tests
across the workspace, and `just desktop-check` runs the desktop tests, checks all its targets and
lints them (`just desktop-lint` is the lint alone).

### Code rules

The agent's code guide is [`prompts/system/80-code.md`](prompts/system/80-code.md). Two of its rules
are gates rather than prose, because a lint can hold them:

- No dead code. `just check` and CI pass `-D warnings`, which turns rustc's `dead_code` warning into
  a build failure, so an unused item cannot land.
- No silent lint suppression. `clippy::allow_attributes` rejects `#[allow(..)]` and
  `clippy::allow_attributes_without_reason` rejects a suppression with no `reason = ".."`, so the
  only spelling the gate accepts is `#[expect(lint, reason = "..")]`. An expectation that stops
  being true becomes `unfulfilled_lint_expectations`, which `-D warnings` turns into a failure:
  the suppression expires on its own instead of outliving the code it was written for.

`serde_json::Value` and `serde_json::Map` stay banned by name in [`clippy.toml`](clippy.toml).

### Comments (`ri-coments`)

There are no comments and no doc comments in the Rust sources: the code is
the explanation. `tools/ri-coments` keeps it that way. It works on tokens
(`rustc_lexer`, the lexer rust-analyzer uses), so `//` inside a URL literal,
`*/` inside a raw string and `'a` lifetimes are never mistaken for comments.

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

Escape hatches: none. There is no marker that exempts a file and no environment
variable that silences the hook, because a comment that needs an exemption is a
comment that should have been code. `git commit --no-verify` still skips the
hook for one commit; that is git's switch, not ours, and CI will see the result.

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

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this project by you, as defined in the Apache-2.0 license, shall be dual-licensed as above,
without any additional terms or conditions.

Third-party fonts and icons bundled with the desktop app stay under their own licenses, listed in
[`bin/ri-desktop/assets/licenses/`](bin/ri-desktop/assets/licenses/).
