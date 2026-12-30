#!/usr/bin/env bash
# Sync agent-creator-mac into each selected local skill directory.
# Written for the bash 3.2 that ships with macOS.
set -euo pipefail
unset CDPATH

skill=agent-creator-mac
legacy_skill=cad-creator-mac
nl='
'
script_dir="$(dirname -- "$0"; printf x)"
script_dir="${script_dir%${nl}x}"
repo="$(cd -- "$script_dir" >/dev/null && pwd -P && printf x)"
repo="${repo%${nl}x}"
src="$repo/skills/$skill"
all_clients="codex claude antigravity gemini hermes"

usage() {
  cat <<'EOF'
用法: ./install.sh [--dry-run] [--client 名称]...

默认更新本机已安装新旧版本的客户端。Hermes 使用当前 HERMES_HOME。
  --client 名称  只处理指定客户端，可重复；未安装时新装。
                 名称: codex, claude, antigravity, gemini, hermes
  --dry-run      只列出将要改动的文件，不写入。

覆盖前把旧版本备份到 ~/.local/state/agent-creator-mac/backups/，
已安装的 mcp/photoshop/node_modules、mcp/autocad/.venv 与编译产物（dist/target）原样保留。旧名称只保留 Photoshop MCP 兼容路径。
EOF
}

skills_root() {
  case "$1" in
    codex) echo "${CODEX_HOME:-$HOME/.codex}/skills" ;;
    claude) echo "$HOME/.claude/skills" ;;
    antigravity) echo "$HOME/.gemini/config/skills" ;;
    gemini) echo "$HOME/.gemini/skills" ;;
    hermes) echo "${HERMES_HOME:-$HOME/.hermes}/skills" ;;
    *) return 1 ;;
  esac
}

dry_run=0
requested=""
while [ $# -gt 0 ]; do
  case "$1" in
    -n|--dry-run) dry_run=1 ;;
    --client)
      shift
      [ $# -gt 0 ] || { usage >&2; exit 2; }
      skills_root "$1" >/dev/null || { echo "未知客户端: $1" >&2; exit 2; }
      case " $requested " in
        *" $1 "*) ;;
        *) requested="$requested $1" ;;
      esac ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
  shift
done

[ -f "$src/SKILL.md" ] || { echo "找不到 $src/SKILL.md" >&2; exit 2; }
command -v rsync >/dev/null || { echo "需要 rsync" >&2; exit 2; }

# Protect runtime dependency directories and compiled bridge/Rust build artifacts.
pending=.migration-pending
excludes=(
  --exclude '/mcp/photoshop/node_modules'
  --exclude '/mcp/autocad/.venv'
  --exclude '/mcp/autocad/bridge/dist'
  --exclude '/mcp/sketchup/target'
  --exclude '/mcp/sketchup/dist'
  --exclude '/rust/*/target'
  --exclude '/rust/*/dist'
  --exclude "$pending"
  --exclude '__pycache__/'
  --exclude '.DS_Store'
)
lock=mcp/photoshop/package-lock.json
autocad_req=mcp/autocad/requirements.txt

# rsync -a copies links themselves. Don't fingerprint external trees through
# a linked parent, or mistake their contents for incoming regular files.
sync_file() {
  local base="$1" rel="$2"
  while [[ "$rel" == */* ]]; do
    base="$base/${rel%%/*}"
    [ ! -L "$base" ] || return 1
    rel="${rel#*/}"
  done
  [ ! -L "$base/$rel" ] && [ -f "$base/$rel" ]
}

sync_checksum() {
  if sync_file "$1" "$2"; then cksum < "$1/$2"; fi
}

# Finder locks and append-only flags prevent rename/unlink even in writable
# directories. Check the destination tree in one pass, without following links.
# A plain 0444 file can still be replaced by its directory owner.
check_update_flags() {
  local locked
  [[ "$OSTYPE" == darwin* ]] || return 0
  locked="$(/usr/bin/find "$@" -flags +uchg,uappnd,schg,sappnd -print -quit)" || return 1
  if [ -n "$locked" ]; then
    echo "文件已锁定或仅允许追加，未覆盖：$locked" >&2
    return 1
  fi
}

# Darwin sys/unistd.h defines _DELETE_OK as 1 << 12 (file and parent ACLs).
# Batch checks via system Perl when present, otherwise retain mode/flag checks.
check_delete_access() {
  [[ "$OSTYPE" == darwin* ]] && [ -x /usr/bin/perl ] || return 0
  local source="$1"
  shift
  /usr/bin/find "$@" ! -type l -exec /usr/bin/perl -MPOSIX -e '
    my $src = shift;
    for (@ARGV) {
      next if POSIX::access($_, 1 << 12);
      if (length($src)) {
        my $path = $src;
        for my $part (split m{/}, $_) {
          $path .= "/$part";
          die "Cannot replace: $_\n" if -l $path;
        }
        next if -d $_ && -d $path;
        # A checksum sync retains equal regular files in place.
        if (-f $_ && -f $path) {
          require File::Compare;
          next if File::Compare::compare($_, $path) == 0;
        }
      }
      die "Cannot replace or remove: $_\n";
    }
  ' -- "$source" {} +
}

# Check the paths rsync will back up and replace. A dry run alone does
# not read the contents of destination-only files or try to remove them.
check_sync_tree() (
  cd -- "$1" >/dev/null || exit 1
  local pattern item protected
  local -a skip
  skip=( -name "$pending" -o -name '.DS_Store' -o -type d -name '__pycache__' )
  for pattern in "${excludes[@]}"; do
    case "$pattern" in
      # Unlike rsync, find -path lets '*' match slashes.
      /rust/\*/*) skip+=( -o -regex "./rust/[^/]*/${pattern##*/}" ) ;;
      /*) skip+=( -o -path ".$pattern" ) ;;
    esac
  done
  if [ "$1" != "$src" ]; then
    check_update_flags . \( "${skip[@]}" \) -prune -o || exit 1
    check_delete_access "$src" . \( "${skip[@]}" \) -prune -o || exit 1
  fi
  find . \( "${skip[@]}" \) -prune -o -print0 |
    while IFS= read -r -d '' item; do
      if [ -L "$item" ]; then
        # openrsync can open the old path before replacing it with a regular
        # file. Links only being backed up or deleted need no readable target.
        sync_file "$src" "${item#./}" || continue
        [ -r "$item" ] && { [ -f "$item" ] || [ -d "$item" ]; } && continue
      elif [ -d "$item" ]; then
        # rsync cannot replace a directory with a file while excluded
        # descendants remain. Leave those entries in place, even on upgrade.
        if [ "$1" != "$src" ] && sync_file "$src" "${item#./}"; then
          if ! protected="$(find "$item" \( "${skip[@]}" \) -prune -print)" || [ -n "$protected" ]; then
            echo "无法将含保留项的目录替换为文件：$1/${item#./}" >&2
            exit 1
          fi
        fi
        [ -r "$item" ] && [ -x "$item" ] && { [ "$1" = "$src" ] || [ -w "$item" ]; } && continue
      elif [ -f "$item" ]; then
        [ -r "$item" ] && continue
      elif [ "$1" != "$src" ] && ! sync_file "$src" "${item#./}"; then
        # Never let a FIFO be installed or opened in place of a regular file.
        continue
      fi
      echo "无法备份或更新：$1/${item#./}" >&2
      exit 1
    done
)

rust_crate_fingerprint() {
  local base="$1/$2"
  sync_file "$1" "$2/Cargo.toml" || return 0
  (
    cd -- "$base" >/dev/null
    if [ "$2" != "rust/photoshop-mcp-rs" ]; then
      sync_checksum "$1" rust/paths.rs
    fi
    if [ "$2" != "rust/ac-tools" ]; then
      sync_checksum "$1" rust/pipe_io.rs
    fi
    if [ "$2" = "rust/ac-tools" ] || [ "$2" = "rust/cad-dxf-rs" ]; then
      sync_checksum "$1" rust/console_io.rs
    fi
    for p in Cargo.toml Cargo.lock build.rs build_and_install.sh src assets native_data; do
      if [ -e "$p" ]; then
        find "$p" \( -name "$pending" -o -name '.DS_Store' -o -type d -name '__pycache__' \) -prune -o -type f -print0
      fi
    done | LC_ALL=C sort -z | while IFS= read -r -d '' f; do
      printf '%s\0' "$f"
      cksum < "$f"
    done
  ) | cksum
}
backup_stamp="$(date +%Y%m%d-%H%M%S)-$$"
raw_backup_base="${XDG_STATE_HOME:-$HOME/.local/state}"
backup_root=""

canonicalize_prefix() {
  local raw="$1" cur="" rest="" part=""
  [ -n "$raw" ] || return 1
  case "$raw" in
    /*) cur="/"; rest="${raw#/}" ;;
    *) cur="$(pwd -P && printf x)" || return 1; cur="${cur%${nl}x}"; rest="$raw" ;;
  esac
  while [ -n "$rest" ]; do
    case "$rest" in
      */*) part="${rest%%/*}"; rest="${rest#*/}" ;;
      *) part="$rest"; rest="" ;;
    esac
    case "$part" in
      ""|".") continue ;;
      "..")
        if [ -L "$cur" ]; then
          [ -d "$cur" ] || return 1
          cur="$(cd -- "$cur" >/dev/null && pwd -P && printf x)" || return 1
          cur="${cur%${nl}x}"
        elif [ -e "$cur" ]; then
          [ -d "$cur" ] || return 1
          cur="$(cd -- "$cur" >/dev/null && pwd -P && printf x)" || return 1
          cur="${cur%${nl}x}"
        fi
        if [ "$cur" != "/" ]; then
          cur="${cur%/*}"
          [ -n "$cur" ] || cur="/"
        fi
        ;;
      *)
        if [ -e "$cur" ] || [ -L "$cur" ]; then
          [ -d "$cur" ] || return 1
          cur="$(cd -- "$cur" >/dev/null && pwd -P && printf x)" || return 1
          cur="${cur%${nl}x}"
        fi
        if [ "$cur" = "/" ]; then cur="/$part"; else cur="$cur/$part"; fi
        if [ -d "$cur" ]; then
          cur="$(cd -- "$cur" >/dev/null && pwd -P && printf x)" || return 1
          cur="${cur%${nl}x}"
        elif [ -L "$cur" ]; then
          # Dangling symlink in skills root directory cannot be traversed safely.
          return 1
        fi
        ;;
    esac
  done
  if [ -L "$cur" ] || { [ -e "$cur" ] && [ ! -d "$cur" ]; }; then
    return 1
  fi
  printf '%sx' "$cur"
}

deepest_existing_dir() {
  local cur="$1" next=""
  while :; do
    if [ -d "$cur" ]; then
      printf '%sx' "$cur"
      return 0
    fi
    [ "$cur" != "/" ] || break
    case "$cur" in
      */*)
        next="${cur%/*}"
        [ -n "$next" ] || next="/"
        [ "$next" != "$cur" ] || break
        cur="$next"
        ;;
      *) break ;;
    esac
  done
  return 1
}

inode_key() {
  stat -L -f '%d:%i' "$1" 2>/dev/null || return 1
}

normalize_tail() {
  local s="$1" conv=""
  if command -v iconv >/dev/null 2>&1; then
    if conv="$(printf '%sx' "$s" | iconv -f UTF-8-MAC -t UTF-8 2>/dev/null)"; then
      s="${conv%x}"
    fi
  fi
  if conv="$(printf '%sx' "$s" | LC_ALL=en_US.UTF-8 tr '[:upper:]' '[:lower:]' 2>/dev/null)"; then
    printf '%s' "$conv"
  else
    conv="$(printf '%sx' "$s" | LC_ALL=C tr 'A-Z' 'a-z')"
    printf '%s' "$conv"
  fi
}

target_identity_key() {
  local cur="$1" tail="" key="" next="" nt=""
  while :; do
    key="$(inode_key "$cur" || true)"
    if [ -n "$key" ]; then
      nt="$(normalize_tail "$tail")"
      printf '%s|%s' "$key" "$nt"
      return 0
    fi
    [ "$cur" != "/" ] || break
    case "$cur" in
      */*)
        tail="/${cur##*/}${tail}"
        next="${cur%/*}"
        [ -n "$next" ] || next="/"
        [ "$next" != "$cur" ] || break
        cur="$next"
        ;;
      *) break ;;
    esac
  done
  nt="$(normalize_tail "$1")"
  printf 'path|%s' "$nt"
}

check_pending_dir() {
  local pdir="$1" cl="$2" extra=""
  if [ -L "$pdir" ] || { [ -e "$pdir" ] && [ ! -d "$pdir" ]; }; then
    echo "[$cl] 迁移标记异常，未覆盖：$pdir" >&2
    return 1
  fi
  if [ -d "$pdir" ]; then
    if [ ! -r "$pdir" ] || [ ! -x "$pdir" ]; then
      echo "[$cl] 迁移标记目录不可读：$pdir" >&2
      return 1
    fi
    if [ "$dry_run" = 0 ] && [ ! -w "$pdir" ]; then
      echo "[$cl] 迁移标记目录不可写：$pdir" >&2
      return 1
    fi
    if [ -L "$pdir/.DS_Store" ] || { [ -e "$pdir/.DS_Store" ] && [ ! -f "$pdir/.DS_Store" ]; }; then
      echo "[$cl] 迁移标记目录含异常项目，未覆盖：$pdir" >&2
      return 1
    fi
    # The marker and its Finder metadata are removed separately from rsync.
    if [ "$dry_run" = 0 ]; then
      check_update_flags "$pdir" -maxdepth 1 || return 1
      check_delete_access "" "$pdir" -maxdepth 1 || return 1
    fi
    if ! extra="$(find "$pdir" -mindepth 1 -maxdepth 1 ! -name '.DS_Store' -exec printf x {} + 2>/dev/null)"; then
      echo "[$cl] 无法读取迁移标记目录：$pdir" >&2
      return 1
    fi
    if [ -n "$extra" ]; then
      echo "[$cl] 迁移标记目录非空，未覆盖：$pdir" >&2
      return 1
    fi
  fi
  return 0
}

paths_overlap() {
  local a="$1" b="$2" id_a="" id_b="" key_a="" tail_a="" key_b="" tail_b="" cur="" cur_key="" next=""
  case "$a/" in "$b/"*) return 0 ;; esac
  case "$b/" in "$a/"*) return 0 ;; esac
  # Compare deepest existing physical ancestor + normalized tail to catch APFS
  # case and Unicode NFC/NFD overlap even when neither target path exists yet.
  id_a="$(target_identity_key "$a")"; id_a="${id_a%x}"
  id_b="$(target_identity_key "$b")"; id_b="${id_b%x}"
  key_a="${id_a%%|*}"; tail_a="${id_a#*|}"
  key_b="${id_b%%|*}"; tail_b="${id_b#*|}"
  if [ -n "$key_a" ] && [ "$key_a" != "path" ] && [ "$key_a" = "$key_b" ]; then
    case "${tail_a}/" in "${tail_b}/"*) return 0 ;; esac
    case "${tail_b}/" in "${tail_a}/"*) return 0 ;; esac
  fi
  # Compare physical (dev, ino) across existing ancestors when one path exists.
  key_a="$(inode_key "$a" || true)"
  key_b="$(inode_key "$b" || true)"
  if [ -n "$key_b" ]; then
    cur="$a"
    while :; do
      cur_key="$(inode_key "$cur" || true)"
      if [ -n "$cur_key" ] && [ "$cur_key" = "$key_b" ]; then return 0; fi
      [ "$cur" != "/" ] || break
      case "$cur" in
        */*)
          next="${cur%/*}"
          [ -n "$next" ] || next="/"
          [ "$next" != "$cur" ] || break
          cur="$next"
          ;;
        *) break ;;
      esac
    done
  fi
  if [ -n "$key_a" ]; then
    cur="$b"
    while :; do
      cur_key="$(inode_key "$cur" || true)"
      if [ -n "$cur_key" ] && [ "$cur_key" = "$key_a" ]; then return 0; fi
      [ "$cur" != "/" ] || break
      case "$cur" in
        */*)
          next="${cur%/*}"
          [ -n "$next" ] || next="/"
          [ "$next" != "$cur" ] || break
          cur="$next"
          ;;
        *) break ;;
      esac
    done
  fi
  return 1
}

# Phase 1: Preflight and deduplicate all selected clients before modifying any files.
plan_count=0
need_backup=0
seen_root_count=0
for client in ${requested:-$all_clients}; do
  raw_root="$(skills_root "$client")"
  if ! root="$(canonicalize_prefix "$raw_root")"; then
    echo "[$client] 无法解析安装目录（权限不足或路径无效）：$raw_root" >&2
    exit 1
  fi
  root="${root%x}"
  root_key="$(target_identity_key "$root")"
  root_key="${root_key%x}"
  dup=0
  j=0
  while [ "$j" -lt "$seen_root_count" ]; do
    if [ "$root_key" = "${seen_root_keys[$j]}" ]; then
      dup=1
      break
    fi
    j=$((j + 1))
  done
  if [ "$dup" = 1 ]; then
    continue
  fi
  seen_root_keys[$seen_root_count]="$root_key"
  seen_root_count=$((seen_root_count + 1))

  dst="$root/$skill"
  legacy="$root/$legacy_skill"
  previous="$dst"
  # A non-searchable legacy installation hides its manifest. Do not
  # mistake it for a fresh installation and create a second skill.
  if [ -d "$legacy" ] && [ ! -L "$legacy" ] && [ ! -x "$legacy" ]; then
    echo "[$client] 旧技能目录无法访问，未覆盖：$legacy" >&2
    exit 1
  fi
  if [ -f "$legacy/SKILL.md" ]; then
    if [ -e "$dst" ] || [ -L "$dst" ]; then
      echo "[$client] 新旧技能同时存在，未覆盖：$legacy → $dst" >&2
      exit 1
    fi
    previous="$legacy"
  fi
  if [ -L "$previous" ]; then
    if [ "$dry_run" = 0 ] || [ -n "$requested" ]; then
      echo "[$client] 跳过：$previous 是指向 $(readlink "$previous") 的符号链接"
    fi
    continue
  fi
  for target in "$dst" "$previous" "$legacy"; do
    if paths_overlap "$src" "$target"; then
      echo "[$client] 源目录与目标重叠，未覆盖：$target" >&2
      exit 1
    fi
  done
  if [ -e "$previous" ]; then
    if [ -d "$previous" ] && { [ ! -r "$previous" ] || [ ! -x "$previous" ]; }; then
      echo "[$client] 现有安装目录不可读：$previous" >&2
      exit 1
    fi
    expected="${previous##*/}"
    # A moved but not yet synced directory still has the old manifest name.
    if [ "$previous" = "$dst" ] && [ -d "$dst/$pending" ] && [ ! -L "$dst/$pending" ]; then
      expected="$skill|$legacy_skill"
    fi
    if [ ! -f "$previous/SKILL.md" ] || ! grep -Eq "^name:[[:space:]]*($expected)[[:space:]]*$" "$previous/SKILL.md" 2>/dev/null; then
      echo "[$client] 目标不是本技能的安装目录，未覆盖：$previous" >&2
      exit 1
    fi
  elif [ -z "$requested" ]; then
    if [ "$dry_run" = 0 ]; then echo "[$client] 未安装，跳过"; fi
    continue
  fi

  # Verify migration markers & compatibility links in Phase 1 before mutating any client.
  check_pending_dir "$previous/$pending" "$client" || exit 1
  if [ "$previous" = "$dst" ] && [ -d "$dst/$pending" ]; then
    link="$legacy/mcp/photoshop"
    target="../../$skill/mcp/photoshop"
    if [ -L "$legacy" ] || [ -L "$legacy/mcp" ] || { [ -e "$legacy" ] && [ ! -d "$legacy" ]; } || { [ -e "$legacy/mcp" ] && [ ! -d "$legacy/mcp" ]; }; then
      echo "[$client] 兼容目录指向其他位置，未覆盖：$legacy/mcp" >&2
      exit 1
    fi
    if [ -L "$link" ] && [ "$(readlink "$link")" = "$target" ]; then
      :
    elif [ -e "$link" ] || [ -L "$link" ]; then
      echo "[$client] 旧 MCP 路径已有其他内容，未覆盖：$link" >&2
      exit 1
    fi
  fi

  # Fail closed if two distinct planned clients have strictly nested destinations.
  j=0
  while [ "$j" -lt "$plan_count" ]; do
    p_client="${plan_clients[$j]}"
    if paths_overlap "$dst" "${plan_dsts[$j]}" || paths_overlap "$dst" "${plan_legacies[$j]}" || paths_overlap "$legacy" "${plan_dsts[$j]}" || paths_overlap "$legacy" "${plan_legacies[$j]}"; then
      echo "[$client] 与 [$p_client] 的安装目录存在嵌套重叠，未覆盖：$dst" >&2
      exit 1
    fi
    j=$((j + 1))
  done

  if [ "$dry_run" = 0 ]; then
    dst_parent="$(deepest_existing_dir "$dst")" || {
      echo "[$client] 无法访问安装目录：$dst" >&2
      exit 1
    }
    dst_parent="${dst_parent%x}"
    if [ ! -w "$dst_parent" ] || [ ! -x "$dst_parent" ]; then
      echo "[$client] 安装目录不可写：$dst_parent" >&2
      exit 1
    fi
    if [ -d "$previous" ] && ! check_sync_tree "$previous"; then
      echo "[$client] 无法完整检查已有安装，未覆盖：$previous" >&2
      exit 1
    fi
    if [ "$previous" = "$legacy" ]; then
      # An append-only skills root permits new entries but not renaming the old one.
      check_update_flags "$root" -maxdepth 0 || exit 1
      check_delete_access "" "$legacy" -maxdepth 0 || exit 1
      if [ ! -w "$root" ] || [ ! -x "$root" ]; then
        echo "[$client] 迁移所需目录不可写：$root" >&2
        exit 1
      fi
      if [ ! -w "$legacy" ] || [ ! -x "$legacy" ]; then
        echo "[$client] 旧技能目录不可写，无法迁移：$legacy" >&2
        exit 1
      fi
    elif [ "$previous" = "$dst" ] && [ -d "$dst/$pending" ] && [ ! -L "$dst/$pending" ]; then
      if [ ! -w "$root" ] || [ ! -x "$root" ]; then
        echo "[$client] 迁移所需目录不可写：$root" >&2
        exit 1
      fi
      compat_parent="$(deepest_existing_dir "$legacy/mcp/photoshop")" || {
        echo "[$client] 无法访问兼容目录：$legacy/mcp" >&2
        exit 1
      }
      compat_parent="${compat_parent%x}"
      if [ ! -w "$compat_parent" ] || [ ! -x "$compat_parent" ]; then
        echo "[$client] 兼容目录不可写：$compat_parent" >&2
        exit 1
      fi
    fi
  fi

  if [ -d "$previous" ]; then
    need_backup=1
  fi
  plan_clients[$plan_count]="$client"
  plan_dsts[$plan_count]="$dst"
  plan_legacies[$plan_count]="$legacy"
  plan_previous[$plan_count]="$previous"
  plan_count=$((plan_count + 1))
done

if [ "$dry_run" = 0 ] && [ "$plan_count" -gt 0 ] && ! check_sync_tree "$src"; then
  echo "无法完整检查源目录，未覆盖：$src" >&2
  exit 1
fi

if [ "$dry_run" = 0 ] && [ "$need_backup" = 1 ]; then
  if ! backup_root="$(canonicalize_prefix "$raw_backup_base/$skill/backups/$backup_stamp")"; then
    echo "无法解析备份目录（权限不足或路径无效）：$raw_backup_base" >&2
    exit 1
  fi
  backup_root="${backup_root%x}"
  backup_parent="$(deepest_existing_dir "$backup_root")" || {
    echo "无法访问备份目录：$backup_root" >&2
    exit 1
  }
  backup_parent="${backup_parent%x}"
  if [ ! -w "$backup_parent" ] || [ ! -x "$backup_parent" ]; then
    echo "备份目录不可写：$backup_parent" >&2
    exit 1
  fi
  if paths_overlap "$backup_root" "$src"; then
    echo "备份目录与源目录或目标目录重叠，未覆盖：$backup_root" >&2
    exit 1
  fi
  i=0
  while [ "$i" -lt "$plan_count" ]; do
    p_client="${plan_clients[$i]}"
    for protected in "${plan_dsts[$i]}" "${plan_previous[$i]}" "${plan_legacies[$i]}"; do
      if paths_overlap "$backup_root" "$protected"; then
        echo "[$p_client] 备份目录与源目录或目标目录重叠，未覆盖：$backup_root" >&2
        exit 1
      fi
    done
    i=$((i + 1))
  done
fi

# Phase 2: Execute dry-run diff or backup + sync across all preflighted clients.
synced=0
i=0
while [ "$i" -lt "$plan_count" ]; do
  client="${plan_clients[$i]}"
  dst="${plan_dsts[$i]}"
  legacy="${plan_legacies[$i]}"
  previous="${plan_previous[$i]}"
  i=$((i + 1))

  if [ "$dry_run" = 1 ]; then
    if [ "$previous" != "$dst" ]; then
      echo "[$client] 将迁移 $previous → ${dst}，保留旧 Photoshop MCP 路径"
    elif [ -d "$dst/$pending" ] && [ ! -L "$dst/$pending" ]; then
      echo "[$client] 将完成未结束的迁移：$dst"
    fi
    if [ -d "$previous" ]; then
      # Compare the same contents as the sync, ignoring timestamp-only changes.
      # macOS openrsync can still itemize a time-only change as .f..T....
      # openrsync can escape only some bytes of a UTF-8 name. Keep all high
      # bytes together, still escape newlines, and filter only ASCII prefixes.
      changes="$(LC_ALL=C rsync -rlpgoDn --8-bit-output --checksum --itemize-changes --delete "${excludes[@]}" "$src/" "$previous/" |
        LC_ALL=C sed -E '/^[.][fdLDS][.][.][tT][.]+[[:space:]]/d')"
      if [ -n "$changes" ]; then
        echo "[$client] $previous 与仓库的差异（*deleting 标记将移除的项目）："
        printf '%s\n' "$changes" | LC_ALL=C sed 's/^/  /'
      fi
    else
      echo "[$client] 将新装到 $dst"
    fi
    continue
  fi

  old_lock=""
  old_ac_req=""
  old_fp_sketchup=""
  old_fp_ac_tools=""
  old_fp_cad_dxf=""
  old_fp_photoshop=""
  if [ -d "$previous" ]; then
    backup="$backup_root/$client/$(basename -- "$previous")"
    mkdir -p -- "$backup"
    rsync -a "${excludes[@]}" "$previous/" "$backup/"
    old_lock="$(sync_checksum "$previous" "$lock")"
    old_ac_req="$(sync_checksum "$previous" "$autocad_req")"
    old_fp_sketchup="$(rust_crate_fingerprint "$previous" "mcp/sketchup")"
    old_fp_ac_tools="$(rust_crate_fingerprint "$previous" "rust/ac-tools")"
    old_fp_cad_dxf="$(rust_crate_fingerprint "$previous" "rust/cad-dxf-rs")"
    old_fp_photoshop="$(rust_crate_fingerprint "$previous" "rust/photoshop-mcp-rs")"
  fi
  if [ "$previous" = "$legacy" ]; then
    mkdir -p -- "$legacy/$pending"
    mv -- "$legacy" "$dst"
  fi
  if [ -d "$dst/$pending" ] && [ ! -L "$dst/$pending" ]; then
    # Resume after an interrupted move without registering a duplicate SKILL.md.
    link="$legacy/mcp/photoshop"
    target="../../$skill/mcp/photoshop"
    if [ -L "$legacy" ] || [ -L "$legacy/mcp" ]; then
      echo "[$client] 兼容目录指向其他位置，未覆盖：$legacy/mcp" >&2
      exit 1
    fi
    mkdir -p -- "$legacy/mcp"
    if [ -L "$link" ] && [ "$(readlink "$link")" = "$target" ]; then
      :
    elif [ -e "$link" ] || [ -L "$link" ]; then
      echo "[$client] 旧 MCP 路径已有其他内容，未覆盖：$link" >&2
      exit 1
    else
      ln -s -- "$target" "$link"
    fi
  fi
  mkdir -p -- "$dst"
  rsync -a --checksum --delete "${excludes[@]}" "$src/" "$dst/"
  if [ -d "$dst/$pending" ] && [ ! -L "$dst/$pending" ]; then
    if [ -f "$dst/$pending/.DS_Store" ] && [ ! -L "$dst/$pending/.DS_Store" ]; then
      unlink "$dst/$pending/.DS_Store"
    fi
    rmdir -- "$dst/$pending"
  fi
  echo "[$client] 已同步到 $dst"
  if [ -d "$dst/mcp/photoshop/node_modules" ] && [ "$old_lock" != "$(sync_checksum "$dst" "$lock")" ]; then
    echo "  Photoshop MCP 依赖清单有变化，请在 $dst/mcp/photoshop 运行:"
    echo "  npm ci --omit=dev --omit=optional --ignore-scripts"
  fi
  if [ -d "$dst/mcp/autocad/.venv" ] && [ "$old_ac_req" != "$(sync_checksum "$dst" "$autocad_req")" ]; then
    echo "  AutoCAD MCP 依赖清单有变化，请在 $dst/mcp/autocad 运行:"
    echo "  uv pip install --python .venv/bin/python -r requirements.txt"
  fi
  needs_rust_rebuild=0
  for spec in \
    "mcp/sketchup|sketchup-mcp-rs|$old_fp_sketchup|SketchUp Rust 双引擎 (sketchup-mcp-rs)" \
    "rust/ac-tools|ac-tools|$old_fp_ac_tools|Rust CLI 验收工具集 (ac-tools)" \
    "rust/cad-dxf-rs|cad-dxf-rs|$old_fp_cad_dxf|AutoCAD/DXF Rust MCP (cad-dxf-rs)" \
    "rust/photoshop-mcp-rs|photoshop-mcp-rs|$old_fp_photoshop|Photoshop Rust MCP (photoshop-mcp-rs)"
  do
    IFS='|' read -r crate_rel bin_name old_fp label <<EOF
$spec
EOF
    if [ -f "$dst/$crate_rel/Cargo.toml" ] && { [ ! -x "$HOME/.local/bin/$bin_name" ] || [ "$old_fp" != "$(rust_crate_fingerprint "$dst" "$crate_rel")" ]; }; then
      echo "  ${label} 源码/清单有变化或未编译，请运行:"
      echo "  bash \"$dst/$crate_rel/build_and_install.sh\""
      needs_rust_rebuild=1
    fi
  done
  if [ "$needs_rust_rebuild" = 1 ] && [ -f "$dst/rust/build_all.sh" ]; then
    echo "  或一次性重编全部 4 个 Rust 引擎: bash \"$dst/rust/build_all.sh\""
  fi
  synced=$((synced + 1))
done

if [ "$dry_run" = 0 ]; then
  if [ "$synced" -gt 0 ] && [ -d "$backup_root" ]; then
    echo "旧版本已备份到 $backup_root"
  fi
  if [ "$synced" -gt 0 ]; then
    echo "共同步 $synced 个客户端。请重开各客户端的会话以加载新版技能。"
  else
    echo "没有同步任何客户端。新装请加 --client，例如 ./install.sh --client claude"
  fi
fi
