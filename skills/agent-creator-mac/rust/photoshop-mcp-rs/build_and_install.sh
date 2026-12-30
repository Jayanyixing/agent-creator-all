#!/usr/bin/env bash
# Build photoshop-mcp-rs in release mode and install the binary to:
#   1. <crate>/dist/photoshop-mcp-rs
#   2. ~/.local/bin/photoshop-mcp-rs
set -euo pipefail
unset CDPATH

export PATH="$HOME/.cargo/bin:$PATH"
nl='
'
script_dir="$(dirname -- "$0"; printf x)"
script_dir="${script_dir%${nl}x}"
dir="$(cd -- "$script_dir" >/dev/null && pwd -P && printf x)"
dir="${dir%${nl}x}"
bin_name="photoshop-mcp-rs"

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo not found. Install Rust via https://rustup.rs first." >&2
  exit 1
fi

echo "Building $bin_name (release)..."
target_dir="${CARGO_TARGET_DIR:-$dir/target}"
# Cargo can put the binary under a target triple selected by environment or
# .cargo/config.toml. The usual release/ directory may contain an older build.
events="$(cargo build --release --locked --bin "$bin_name" --target-dir="$target_dir" \
  --manifest-path="$dir/Cargo.toml" --message-format=json-render-diagnostics)"
built=""
while IFS= read -r event; do
  # Cargo build scripts have crate type "bin" but no executable field value.
  [[ "$event" == *'"compiler-artifact"'* && "$event" == *\""$bin_name"\"* ]] || continue
  if [ -x /usr/bin/plutil ]; then
    path="$(/usr/bin/plutil -extract executable raw -expect string -o - - <<< "$event")" || continue
  else
    # Portable fallback for testing the build scripts outside macOS.
    path="$(python3 -c 'import json,sys; print(json.load(sys.stdin).get("executable") or "")' <<< "$event")"
  fi
  [ "${path##*/}" = "$bin_name" ] || continue
  [ -z "$built" ] || { echo "Multiple Cargo outputs for $bin_name" >&2; exit 1; }
  built="$path"
done <<< "$events"
[ -f "$built" ] && [ -x "$built" ] || { echo "Cargo did not produce an executable for $bin_name" >&2; exit 1; }

mkdir -p -- "$dir/dist" "$HOME/.local/bin"
local_bin="$(cd -- "$HOME/.local/bin" >/dev/null && pwd -P && printf x)"
local_bin="${local_bin%${nl}x}"
# Preflight and stage BOTH destinations before publishing either so partial failure never desyncs them.
for dest_dir in "$dir/dist" "$local_bin"; do
  dest="$dest_dir/$bin_name"
  [ ! -d "$dest" ] || { echo "Invalid binary destination: $dest" >&2; exit 1; }
  [ -w "$dest_dir" ] && [ -x "$dest_dir" ] || { echo "Unwritable binary destination dir: $dest_dir" >&2; exit 1; }
  # Finder locks can prevent the second rename after both stages succeed.
  if [[ "$OSTYPE" == darwin* ]]; then
    paths=("$dest_dir/.")
    if [ -e "$dest" ] || [ -L "$dest" ]; then paths+=("$dest"); fi
    locked="$(/usr/bin/find "${paths[@]}" -maxdepth 0 -flags +uchg,uappnd,schg,sappnd -print)"
    [ -z "$locked" ] || { echo "Locked or append-only binary destination: $locked" >&2; exit 1; }
    # Use Darwin _DELETE_OK (sys/unistd.h) when system Perl is available.
    if [ -x /usr/bin/perl ] && [ ! -L "$dest" ] && [ -e "$dest" ] &&
        ! /usr/bin/perl -MPOSIX -e 'exit(!POSIX::access($ARGV[0], 1 << 12))' -- "$dest"; then
      echo "Cannot replace binary destination: $dest" >&2
      exit 1
    fi
  fi
done
tmp_dist=""
tmp_local=""
cleanup_tmp() {
  if [ -n "$tmp_dist" ] && [ -f "$tmp_dist" ]; then unlink "$tmp_dist"; fi
  if [ -n "$tmp_local" ] && [ -f "$tmp_local" ]; then unlink "$tmp_local"; fi
}
trap cleanup_tmp EXIT
stage_binary() {
  local tmp="$1"
  cp -- "$built" "$tmp"
  chmod 755 "$tmp"
  "$tmp" --version >/dev/null
}
tmp_dist="$(mktemp "$dir/dist/.$bin_name.XXXXXXXX")"
stage_binary "$tmp_dist"
tmp_local="$(mktemp "$local_bin/.$bin_name.XXXXXXXX")"
stage_binary "$tmp_local"
mv -f -- "$tmp_dist" "$dir/dist/$bin_name"
tmp_dist=""
mv -f -- "$tmp_local" "$local_bin/$bin_name"
tmp_local=""

echo "Installed:"
echo "  $dir/dist/$bin_name"
echo "  $local_bin/$bin_name"
"$local_bin/$bin_name" --version
