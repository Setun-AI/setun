#!/bin/sh
# Install Setun: build from source and put `setun` and `setun-codex` on PATH.
#
#   curl -fsSL https://raw.githubusercontent.com/Setun-AI/setun/main/install.sh | sh
#
# Environment:
#   SETUN_BIN_DIR   where the binaries go      (default: ~/.local/bin)
#   SETUN_REF       branch or tag to build     (default: main)
#   SETUN_REPO      repository to clone        (default: https://github.com/Setun-AI/setun)
set -eu

repo=${SETUN_REPO:-https://github.com/Setun-AI/setun}
git_ref=${SETUN_REF:-main}
bin_dir=${SETUN_BIN_DIR:-$HOME/.local/bin}

fail() {
    echo "setun install: $*" >&2
    exit 1
}

case "$(uname -s)" in
    Darwin | Linux) ;;
    *) fail "unsupported system $(uname -s); Setun runs on macOS and Linux" ;;
esac

command -v git >/dev/null 2>&1 || fail "git is required"
command -v cargo >/dev/null 2>&1 || fail "cargo is required (Rust 1.95 or newer): https://rustup.rs"

work=$(mktemp -d "${TMPDIR:-/tmp}/setun-install.XXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM

echo "setun install: cloning $repo ($git_ref)"
git clone --quiet --depth 1 --branch "$git_ref" "$repo" "$work/setun"

echo "setun install: building (this takes a few minutes)"
(cd "$work/setun" && cargo build --release --locked)

mkdir -p "$bin_dir"
# The same binary under two names; as `setun-codex` it is `setun codex`.
# Each is put in place with a rename: macOS kills a binary that was
# overwritten in place.
for name in setun setun-codex; do
    cp "$work/setun/target/release/setun" "$bin_dir/$name.new"
    chmod 755 "$bin_dir/$name.new"
    mv -f "$bin_dir/$name.new" "$bin_dir/$name"
done

echo "setun install: installed $bin_dir/setun and $bin_dir/setun-codex"
case ":$PATH:" in
    *":$bin_dir:"*) ;;
    *) echo "setun install: $bin_dir is not on PATH; add it to your shell profile" ;;
esac
echo "setun install: next, run \`setun-codex install\` for Codex, or \`setun harness list\`"
