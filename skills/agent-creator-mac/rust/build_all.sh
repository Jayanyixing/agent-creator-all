#!/usr/bin/env bash
# Build and install all 4 native macOS Rust binaries for agent-creator-mac:
#   1. sketchup-mcp-rs   (mcp/sketchup)
#   2. ac-tools          (rust/ac-tools)
#   3. cad-dxf-rs        (rust/cad-dxf-rs)
#   4. photoshop-mcp-rs  (rust/photoshop-mcp-rs)
# Written for the bash 3.2 that ships with macOS.
set -euo pipefail
unset CDPATH

export PATH="$HOME/.cargo/bin:$PATH"
nl='
'
script_dir="$(dirname -- "$0"; printf x)"
script_dir="${script_dir%${nl}x}"
rust_dir="$(cd -- "$script_dir" >/dev/null && pwd -P && printf x)"
rust_dir="${rust_dir%${nl}x}"
skill_dir="$(cd -- "$rust_dir/.." >/dev/null && pwd -P && printf x)"
skill_dir="${skill_dir%${nl}x}"

scripts=(
  "$skill_dir/mcp/sketchup/build_and_install.sh"
  "$rust_dir/ac-tools/build_and_install.sh"
  "$rust_dir/cad-dxf-rs/build_and_install.sh"
  "$rust_dir/photoshop-mcp-rs/build_and_install.sh"
)

for s in "${scripts[@]}"; do
  [ -f "$s" ] || { echo "Missing build script: $s" >&2; exit 1; }
  echo "==> Running $s"
  bash -- "$s"
done

echo ""
echo "=== Installed Rust binaries (~/.local/bin) ==="
mkdir -p -- "$HOME/.local/bin"
local_bin="$(cd -- "$HOME/.local/bin" >/dev/null && pwd -P && printf x)"
local_bin="${local_bin%${nl}x}"
bins=(sketchup-mcp-rs ac-tools cad-dxf-rs photoshop-mcp-rs)
for b in "${bins[@]}"; do
  p="$local_bin/$b"
  [ -x "$p" ] || { echo "Expected executable at $p" >&2; exit 1; }
  ver="$("$p" --version)"
  sha="$(shasum -a 256 < "$p" | awk '{print $1}')"
  printf "  %-18s %-30s sha256=%s\n" "$b" "$ver" "$sha"
done
