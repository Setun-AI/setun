#!/bin/sh
# Install Setun: build from source and put `setun` on PATH.
#
#   curl -fsSL https://raw.githubusercontent.com/Setun-AI/setun/main/install.sh | sh
#
# Environment:
#   SETUN_BIN_DIR   where the binary goes      (default: ~/.local/bin)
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
# macOS kills a binary that was overwritten in place.
cp "$work/setun/target/release/setun" "$bin_dir/setun.new"
chmod 755 "$bin_dir/setun.new"
mv -f "$bin_dir/setun.new" "$bin_dir/setun"

echo "setun install: installed $bin_dir/setun"
case ":$PATH:" in
    *":$bin_dir:"*) ;;
    *) echo "setun install: $bin_dir is not on PATH; add it to your shell profile" ;;
esac
echo "setun install: next, run \`setun codex install\` for Codex, or \`setun harness list\`"
