#!/usr/bin/env bash
# Build photoshop-mcp-rs in release mode and install the binary to:
#   1. <crate>/dist/photoshop-mcp-rs
#   2. ~/.local/bin/photoshop-mcp-rs
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"
dir="$(cd "$(dirname "$0")" && pwd -P)"
bin_name="photoshop-mcp-rs"

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo not found. Install Rust via https://rustup.rs first." >&2
  exit 1
fi

echo "Building $bin_name (release)..."
target_dir="${CARGO_TARGET_DIR:-$dir/target}"
cargo build --release --locked --target-dir "$target_dir" --manifest-path "$dir/Cargo.toml"

built="$target_dir/release/$bin_name"
[ -x "$built" ] || { echo "Expected built binary at $built" >&2; exit 1; }

mkdir -p "$dir/dist" "$HOME/.local/bin"
# Stage next to each destination. Running processes keep their old inode.
publish_binary() (
  set -eu
  dest="$1/$bin_name"
  [ ! -d "$dest" ] || { echo "Invalid binary destination: $dest" >&2; exit 1; }
  tmp="$(mktemp "$1/.$bin_name.XXXXXXXX")"
  trap 'if [ -f "$tmp" ]; then unlink "$tmp"; fi' EXIT
  cp "$built" "$tmp"
  chmod 755 "$tmp"
  "$tmp" --version >/dev/null
  mv -f "$tmp" "$dest"
)
publish_binary "$dir/dist"
publish_binary "$HOME/.local/bin"

echo "Installed:"
echo "  $dir/dist/$bin_name"
echo "  $HOME/.local/bin/$bin_name"
"$HOME/.local/bin/$bin_name" --version
