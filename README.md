# RI

A Rust AI coding agent: sandboxed tool runtime, SQLite session store, native GPUI desktop client.

## Workspace

| Crate | Path | Role |
|---|---|---|
| `ri-sdk` | `crates/ri-sdk` | Shared domain types, wire protocol, provider API client, config, tool runtime, and WebSocket RPC client |
| `ri-session` | `crates/ri-session` | SQLite-backed session tree persistence |
| `ri-engine` | `crates/ri-engine` | Agent loop: LLM streaming, tool execution, context management, and compaction |
| `ri-cage-abi` | `crates/ri-cage-abi` | Zero-copy `rkyv` wire ABI for the sandboxed worker pipe |
| `ri-cage` | `crates/ri-cage` | Sandbox policy compiler, macOS Seatbelt runner, and Linux eBPF daemon (`ripd`) |
| `ri-cage-worker` | `bin/ri-cage-worker` | Persistent sandboxed file and search worker binary |
| `ri-server` | `bin/ri-server` | Embeddable server library and `ri-server` daemon (Axum/WebSocket, SQLite, tools, subagents) |
| `ri-desktop` | `bin/ri-desktop` | Native GPUI desktop application |

`crates/ri-cage-ebpf` is excluded from the default workspace and built with nightly Rust and
`bpf-linker` on Linux.

## Prompts

Every agent prompt lives as Markdown under [`prompts/`](prompts/) and is compiled in with
`include_str!`: the session system prompt and its sections, the subagent role instructions, the
compaction summarizer, the vision describer, and the turn nudges. Edit the `.md` file and rebuild.
[`prompts/README.md`](prompts/README.md) maps each file to the code that loads it.

## Installation

### Prerequisites

- Rust via [`rustup`](https://rustup.rs/). `ri-desktop` needs 1.98+ or `nightly`.
- [`just`](https://github.com/casey/just), optional: `brew install just` or `cargo install just`.
- macOS: Xcode Command Line Tools (`xcode-select --install`). Sandboxing uses Seatbelt and needs
  no extra install.
- Linux: a kernel with BPF LSM enabled (`bpf` in `/sys/kernel/security/lsm`), plus nightly Rust and
  `bpf-linker` to build the eBPF sandbox (`ripd`):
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

- Every agent `bash` command and every `ri-cage-worker` process runs inside an OS sandbox: macOS
  Seatbelt through `sandbox-exec`, or the Linux eBPF LSM daemon `ripd`. Writes and deletions reach
  the active workspace only, and credential stores and the backup directory are denied.
- File and search tools (`read`, `write`, `edit`, `grep`, `find`) run in pooled `ri-cage-worker`
  processes keyed by workspace and policy hash through `moka`, with network disabled and no way to
  `fork` or exec another binary. A pooled worker resyncs its search index after `bash` or Undo
  changes files on disk.
- Every `write`, `edit`, and `bash` mutation (`Created`, `Modified`, `Deleted`) is recorded in
  SQLite per turn and tool step, with contents in a store at `~/.ri/backups/undo/` outside the
  cage:
  - Baselines are zero-copy CoW reflinks on APFS, Btrfs and XFS (`reflink-copy`), falling back to
    `zstd`; text edits are stored as `diffy` reverse and forward patches. Each file is capped at
    10 MiB, and the store is garbage-collected to 500 MiB by LRU.
  - The store does not depend on `.git/` in the workspace, so a deletion stays recoverable in a
    directory that is not a repository, and the sandboxed agent cannot reach the store.
  - Undo checks each file's `blake3` hash before restoring. A file edited outside the session is
    reported as a conflict and left alone.

## Configuration

`ri-server` keeps its SQLite database in `~/Library/Application Support/ri/ri.db` on macOS or
`$XDG_DATA_HOME/ri/ri.db` on Linux. Pass `--config /path/to/ri.db` to point it elsewhere. Undo blobs
live outside the cage in `~/.ri/backups/undo/`, which the sandbox cannot reach and which is
garbage-collected to 500 MiB.

Provider API keys, OAuth logins (ChatGPT, SuperGrok), the Serper web search key and server settings
are set in the desktop Settings view. Credentials stay server-side and are not returned to clients.
The server binds `127.0.0.1:7360` with auth disabled; set `auth_token` in the server config before
exposing it on a network.

## Development

```bash
just check          # Clippy on core crates + desktop check
just test-all       # Unit tests across all workspace crates
just desktop-check  # Desktop unit tests + check
```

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
