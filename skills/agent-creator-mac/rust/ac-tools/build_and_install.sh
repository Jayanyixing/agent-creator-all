#!/usr/bin/env bash
# Build ac-tools in release mode and install the binary to:
#   1. <crate>/dist/ac-tools
#   2. ~/.local/bin/ac-tools
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"
dir="$(cd "$(dirname "$0")" && pwd -P)"
bin_name="ac-tools"

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo not found. Install Rust via https://rustup.rs first." >&2
  exit 1
fi

echo "Building $bin_name (release)..."
cargo build --release --manifest-path "$dir/Cargo.toml"

built="$dir/target/release/$bin_name"
[ -x "$built" ] || { echo "Expected built binary at $built" >&2; exit 1; }

mkdir -p "$dir/dist" "$HOME/.local/bin"
cp -f "$built" "$dir/dist/$bin_name"
chmod +x "$dir/dist/$bin_name"
cp -f "$built" "$HOME/.local/bin/$bin_name"
chmod +x "$HOME/.local/bin/$bin_name"

echo "Installed:"
echo "  $dir/dist/$bin_name"
echo "  $HOME/.local/bin/$bin_name"
"$HOME/.local/bin/$bin_name" --version
