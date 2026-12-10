# RI task runner (https://github.com/casey/just)
#
# Quick start:
#   just desktop       # Build sandbox worker and launch the native GPUI app
#   just build         # Build standalone ri-server + ri-cage-worker (release)
#   just check         # Run clippy on core crates and type-check ri-desktop
#   just test-all      # Run unit tests across all workspace crates
#   just --list        # Show all available recipes
#
# Optional environment overrides:
#   RI_DESKTOP_CARGO   # Cargo invocation for Rust 1.98+ crates (default: auto)
#   RI_CAGE_SOCKET     # Linux ripd control socket (default: /run/ri-cage/ripd.sock)

# Select the Cargo invocation for crates that need Rust 1.98+ (ri-desktop, ri-cage-ebpf).
#     `gpui-pre-macos` calls `Option::map_or_default`, so a 1.97 rustc rejects the
#     dependency with E0658 before reaching our code.
# Order: RI_DESKTOP_CARGO, then the rustc on PATH when it is new enough, then a
# nightly known to rustup, then a nightly toolchain directory found on disk (rustup's
# CLI is not always installed -- Nix, distro packages, a `PATH`-only toolchain), and
# finally a command that fails with the install hint instead of that E0658.
desktop_cargo := shell('''
    export PATH="$HOME/.cargo/bin:$PATH"
    toolchains="${RUSTUP_HOME:-$HOME/.rustup}/toolchains"

    # True for any nightly rustc, or a stable one of 1.98 or newer.
    new_enough() {
        [ -n "${1:-}" ] || return 1
        ver="$("$1" --version 2>/dev/null | awk '{print $2}')"
        case "$ver" in
            *nightly*) return 0 ;;
        esac
        major="${ver%%.*}"
        rest="${ver#*.}"
        minor="${rest%%.*}"
        case "$major:$minor" in
            ''|*[!0-9:]*|:*|*:) return 1 ;;
        esac
        [ "$major" -gt 1 ] || { [ "$major" -eq 1 ] && [ "$minor" -ge 98 ]; }
    }

    # Print the bin directory of a toolchain that is good enough, looking on PATH
    # first and then in the rustup toolchains directory. Probed by running rustc, so
    # it works without rustup's CLI and without being able to list the directory.
    new_enough_bin() {
        old_ifs="$IFS"
        IFS=:
        for dir in $PATH; do
            if new_enough "$dir/rustc"; then
                IFS="$old_ifs"
                printf '%s' "$dir"
                return 0
            fi
        done
        IFS="$old_ifs"
        for dir in "$toolchains"/nightly*/bin; do
            if new_enough "$dir/rustc"; then
                printf '%s' "$dir"
                return 0
            fi
        done
        return 1
    }

    if [ -n "${RI_DESKTOP_CARGO:-}" ]; then
        printf '%s' "$RI_DESKTOP_CARGO"
    elif new_enough "$(command -v rustc)"; then
        printf 'cargo'
    elif command -v rustup >/dev/null 2>&1 && rustup toolchain list 2>/dev/null | grep -q '^nightly'; then
        printf 'cargo +nightly'
    elif bin="$(new_enough_bin)"; then
        if [ -x "$bin/cargo" ]; then
            printf 'env PATH=%s:$PATH RUSTC=%s %s' "$bin" "$bin/rustc" "$bin/cargo"
        else
            printf 'env PATH=%s:$PATH RUSTC=%s cargo' "$bin" "$bin/rustc"
        fi
    else
        printf "sh -c 'echo \"ri-desktop needs Rust 1.98+ or nightly; install it with: rustup toolchain install nightly\" >&2; exit 1'"
    fi
''')

# Explicit OS sandbox feature flags (default feature in Cargo.toml is `linux-ebpf`).
# macOS builds use Seatbelt (`macos-sandbox`); Linux builds use eBPF LSM (`linux-ebpf`).
server_features := if os() == "macos" {
    "--no-default-features --features ri-server/macos-sandbox"
} else {
    "--no-default-features --features ri-server/linux-ebpf,ri-cage/linux-ebpf"
}

cage_features := if os() == "macos" {
    "--no-default-features --features macos-sandbox"
} else {
    "--no-default-features --features linux-ebpf"
}

# List all available recipes
default:
    @just --list

# ── Build & Run ───────────────────────────────────────────────────────────

# Build the sandbox worker and launch the native GPUI desktop app
desktop *args:
    cargo build --release -p ri-cage-worker
    {{desktop_cargo}} run --release -p ri-desktop -- {{args}}

# Build the standalone server and sandbox worker (release)
build:
    cargo build --release -p ri-server -p ri-cage-worker {{server_features}}

# ── Quality & Tests ───────────────────────────────────────────────────────

# Lint every crate with clippy (-D warnings); desktop uses its own toolchain and target dir
check:
    cargo clippy --locked --no-deps -p ri-sdk -p ri-session -p ri-engine -p ri-cage-abi -p ri-cage-worker -p ri-coments --all-targets -- -D warnings
    cargo clippy --locked --no-deps -p ri-cage {{cage_features}} --all-targets -- -D warnings
    cargo clippy --locked --no-deps -p ri-server {{server_features}} --all-targets -- -D warnings
    CARGO_TARGET_DIR=target/desktop-check {{desktop_cargo}} check --locked -p ri-desktop --all-targets

# Lint ri-desktop in its own target dir, since its rustc differs from the core crates'
desktop-lint:
    CARGO_TARGET_DIR=target/desktop-clippy {{desktop_cargo}} clippy --locked -p ri-desktop --all-targets -- -D warnings

# Run unit tests across all workspace crates
test-all:
    cargo test -p ri-sdk -p ri-session -p ri-engine -p ri-cage-abi -p ri-cage-worker
    cargo test -p ri-cage {{cage_features}} --lib
    cargo test -p ri-server {{server_features}} --lib
    CARGO_TARGET_DIR=target/desktop-check {{desktop_cargo}} test -p ri-desktop --lib

# Run ri-desktop unit tests and type-check all desktop targets
desktop-check:
    CARGO_TARGET_DIR=target/desktop-check {{desktop_cargo}} test -p ri-desktop --lib
    CARGO_TARGET_DIR=target/desktop-check {{desktop_cargo}} check -p ri-desktop --all-targets
    CARGO_TARGET_DIR=target/desktop-clippy {{desktop_cargo}} clippy --locked -p ri-desktop --all-targets -- -D warnings

# Format all workspace Rust crates with rustfmt
fmt:
    cargo fmt --all

# Verify workspace Rust formatting without modifying files
fmt-check:
    cargo fmt --all --check

# Count comments and doc comments by kind, worst files first
coments:
    cargo run --quiet -p ri-coments -- report

# List every file that carries a comment or doc comment
coments-all:
    cargo run --quiet -p ri-coments -- report --all

# Exit non-zero if any comment or doc comment exists anywhere (strict mode)
coments-none:
    cargo run --quiet -p ri-coments -- report --fail

# Fail if the current branch adds comments or doc comments to changed Rust files.
coments-gate base="origin/main":
    cargo run --quiet -p ri-coments -- gate --base {{base}} --verbose

# What the pre-commit hook runs: gate exactly what is staged, against HEAD
coments-gate-staged:
    cargo run --quiet -p ri-coments -- gate --staged --verbose

# Shorthand for the above: `just staged`
alias staged := coments-gate-staged

# Install the git hooks (core.hooksPath=.githooks). Per clone; run once.
hooks-install:
    #!/usr/bin/env bash
    set -euo pipefail
    git config core.hooksPath .githooks
    chmod +x .githooks/*
    echo "✅ pre-commit comment gate installed; bypass with 'git commit --no-verify'"

# Uninstall the git hooks (leaves .githooks in the tree)
hooks-uninstall:
    #!/usr/bin/env bash
    set -euo pipefail
    git config --unset core.hooksPath || true
    echo "✅ core.hooksPath unset; hooks no longer run"

# Write comment-free copies of every Rust file to an artifact directory.
# The source tree is not touched; see coments-strip-in-place for the other thing.
coments-strip out="target/coments":
    cargo run --quiet -p ri-coments -- strip --out {{out}}

# Destructive: blank every comment in the working tree. Throwaway branches only.
coments-strip-in-place:
    cargo run --quiet -p ri-coments -- strip --in-place

# ── OS Sandbox (ri-cage) ──────────────────────────────────────────────────

# Build ri-cage with native OS sandbox support (Linux requires nightly + bpf-linker)
cage-build:
    cargo build -p ri-cage --release {{cage_features}}

# Run ri-cage unit and corpus replay tests (plus eBPF unit tests on Linux)
cage-test:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "$(uname -s)" == "Linux" ]]; then
        {{desktop_cargo}} test --manifest-path crates/ri-cage-ebpf/Cargo.toml --lib
    fi
    cargo test -p ri-cage {{cage_features}} --lib
    cargo test -p ri-cage {{cage_features}} --test fuzz_corpus_replay

# Run OS sandbox integration tests (Seatbelt parity on macOS, BPF LSM on Linux)
cage-integration:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "$(uname -s)" == "Darwin" ]]; then
        cargo test -p ri-cage {{cage_features}} --test macos_parity -- --nocapture
    else
        cargo test -p ri-cage {{cage_features}} --test integration -- --nocapture
    fi

# Run cage E2E tests against a live ripd daemon (Linux only; optional test filter)
cage-e2e *filter:
    #!/usr/bin/env bash
    set -euo pipefail
    SOCK=${RI_CAGE_SOCKET:-/run/ri-cage/ripd.sock}
    if [[ ! -S "$SOCK" ]]; then
        echo "== starting ripd (background) =="
        mkdir -p "$(dirname "$SOCK")"
        (cargo run -p ri-cage {{cage_features}} --bin ripd -- serve >/tmp/ripd-e2e.log 2>&1 &)
        for _ in $(seq 1 50); do [[ -S "$SOCK" ]] && break; sleep 0.2; done
        [[ -S "$SOCK" ]] || { echo "ripd failed to start"; tail -20 /tmp/ripd-e2e.log; exit 1; }
    fi
    cargo test -p ri-server {{server_features}} --test cage_e2e {{filter}} -- --ignored --nocapture

# Check OS sandbox readiness (Seatbelt + worker on macOS, ripd + BPF links on Linux)
verify-cage:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "$(uname -s)" == "Darwin" ]]; then
        [[ -x /usr/bin/sandbox-exec ]] || { echo "❌ /usr/bin/sandbox-exec not found"; exit 1; }
        /usr/bin/sandbox-exec -p '(version 1)(allow default)' /usr/bin/true
        echo "✅ macOS Seatbelt (/usr/bin/sandbox-exec) is operational"
        target_dir="${CARGO_TARGET_DIR:-./target}"
        if [[ -x "$target_dir/release/ri-cage-worker" ]]; then
            echo "✅ release worker binary: $target_dir/release/ri-cage-worker"
        elif [[ -x "$target_dir/debug/ri-cage-worker" ]]; then
            echo "✅ debug worker binary: $target_dir/debug/ri-cage-worker"
        else
            echo "⚠️  ri-cage-worker not built yet (run 'just build' or 'just desktop')"
        fi
    else
        sock=${RI_CAGE_SOCKET:-/run/ri-cage/ripd.sock}
        [[ -S "$sock" ]] || { echo "❌ no control socket at $sock"; exit 1; }
        echo "✅ control socket $sock"
        links=$(ls /sys/fs/bpf/ri-cage/links 2>/dev/null | wc -l)
        echo "✅ $links pinned program links"
        (( links > 0 )) || { echo "❌ no pinned links: enforcement is not attached"; exit 1; }
    fi
