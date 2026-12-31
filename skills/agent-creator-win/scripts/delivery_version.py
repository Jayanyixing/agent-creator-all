#!/usr/bin/env python3
"""Bind review scopes to file versions and verify the bytes before delivery."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import stat
import subprocess
import sys
import tempfile
from pathlib import Path


def _find_ac_tools() -> Path | None:
    if os.environ.get("AC_TOOLS_DISABLE") == "1":
        return None
    env_bin = os.environ.get("AC_TOOLS_BIN")
    if env_bin is not None:
        raw = env_bin.strip()
        p = Path(env_bin).expanduser()
        if _is_dir_like_path(raw) or not (p.is_file() and os.access(str(p), os.X_OK)):
            raise RuntimeError(f"AC_TOOLS_BIN is not an executable file: {env_bin!r}")
        return p.resolve()
    exe_names = ("ac-tools.exe", "ac-tools") if os.name == "nt" else ("ac-tools",)
    # All clients share one installation. Prefer it over stale per-client builds.
    for base in (Path.home() / ".local/bin",
                 Path(__file__).resolve().parents[1] / "rust/ac-tools/dist"):
        for name in exe_names:
            candidate = base / name
            if candidate.is_file() and os.access(candidate, os.X_OK):
                return candidate
    return None


def _dispatch_ac_tools(argv: list[str]) -> int | None:
    try:
        bin_path = _find_ac_tools()
    except RuntimeError as exc:
        print(json.dumps({"status": "pending", "reason": str(exc)}, ensure_ascii=False, indent=2))
        sys.stderr.write(f"{exc}\n")
        return 2
    if bin_path is None:
        return None
    if sys.stdout is sys.__stdout__ and sys.stderr is sys.__stderr__:
        return subprocess.run([str(bin_path), "delivery-version", *argv]).returncode
    proc = subprocess.run([str(bin_path), "delivery-version", *argv], capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.stdout:
        sys.stdout.write(proc.stdout)
    if proc.stderr:
        sys.stderr.write(proc.stderr)
    return proc.returncode


def _is_dir_like_path(raw: str) -> bool:
    return not raw or raw.endswith(("/", "\\", os.sep, "/.", "/..", "\\.", "\\..")) or raw in (".", "..")


def _check_strict_parents(path: Path) -> None:
    """Reject `<regular_file>/..` or `<missing_dir>/..` on Windows where Win32 collapses `..`."""
    if ".." not in path.parts:
        return
    cur = Path.cwd() if not path.is_absolute() else Path()
    for part in path.parts:
        if part == ".":
            continue
        if part == "..":
            if not cur.exists():
                raise FileNotFoundError(f"Missing directory before '..': {cur}")
            if not cur.is_dir():
                raise NotADirectoryError(f"Not a directory: {cur}")
            cur = cur.parent
        else:
            cur = cur / part


def open_regular(path):
    raw = os.fspath(path)
    if isinstance(path, str) and _is_dir_like_path(raw):
        raise ValueError(f"Expected a regular file: {raw}")
    path = Path(raw)
    initial = path.stat()
    if not stat.S_ISREG(initial.st_mode):
        raise ValueError(f"Expected a regular file: {path}")
    stream = open(path, "rb", opener=lambda p, flags: os.open(p, flags | getattr(os, "O_NONBLOCK", 0)))
    opened = os.fstat(stream.fileno())
    if not stat.S_ISREG(opened.st_mode) or not os.path.samestat(initial, opened):
        stream.close()
        raise ValueError(f"File changed while opening: {path}")
    return stream


def _is_under_root(resolved: Path, root: Path) -> bool:
    """Case-insensitive-safe containment check (matches Rust fs::canonicalize on macOS APFS)."""
    if resolved.is_relative_to(root):
        return True
    try:
        root_meta = root.stat()
    except OSError:
        return False
    root_id = (root_meta.st_dev, root_meta.st_ino)
    for cand in (resolved, *resolved.parents):
        try:
            meta = cand.stat()
        except OSError:
            continue
        if (meta.st_dev, meta.st_ino) == root_id:
            return True
    return False


def file_version(path, root=None):
    digest = hashlib.sha256()
    with open_regular(path) as stream:
        start = os.fstat(stream.fileno())
        if root is not None:
            resolved = path.resolve(strict=True)
            if not _is_under_root(resolved, root) or not os.path.samestat(start, resolved.stat()):
                raise ValueError(f"Artifact outside root or changed: {path}")
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
        end = path.stat()
        if (not os.path.samestat(start, end) or start.st_size != end.st_size
                or start.st_mtime_ns != end.st_mtime_ns or start.st_ctime_ns != end.st_ctime_ns):
            raise ValueError(f"File changed while hashing: {path}")
    return digest.hexdigest()


def review_name(filename, receipt, parent):
    source = Path(filename)
    cwd = Path.cwd()
    path = cwd / source

    def identity(directory):
        meta = directory.stat()
        return meta.st_dev, meta.st_ino

    live_link = None
    # Resolve through the last "..", following links before stepping up.
    if ".." in source.parts:
        _check_strict_parents(source)
        prefix = next(part for part in (path, *path.parents) if part.name == "..")
        os.stat(prefix)  # enforce strict POSIX kernel check before macOS realpath
        path = prefix.resolve(strict=True) / path.relative_to(prefix)
    elif not source.is_absolute() and not receipt.is_absolute() and ".." not in receipt.parts:
        # A shared named project preserves its internal delivery links.
        # Match leading directory entries by lstat identity so case-insensitive
        # volumes (APFS) recognize both `Proj/` vs `proj/` and identical symlink
        # entries `Entry/` vs `entry/` without equating distinct symlinks.
        r_cur = cwd
        s_cur = cwd
        boundary = None
        for r_part, s_part in zip(receipt.parent.parts, source.parent.parts):
            r_cur = r_cur / r_part
            s_cur = s_cur / s_part
            if r_part == s_part:
                same_step = True
            else:
                try:
                    same_step = os.path.samestat(r_cur.lstat(), s_cur.lstat())
                except OSError:
                    same_step = False
            if not same_step:
                break
            boundary = s_cur
        if boundary is not None:
            for directory in path.parents:
                if directory == boundary:
                    break
                # Walk up to the outermost link so all nested links stay live.
                if directory.is_symlink():
                    live_link = directory

    if path.is_relative_to(parent):
        return path.relative_to(parent).as_posix()

    # Keep the shortest spelling if a link points back to the same directory.
    aliases = {identity(directory): directory for directory in (live_link or path).parents}
    for depth, directory in enumerate((parent, *parent.parents)):
        shared = aliases.get(identity(directory))
        if shared is not None:
            return (Path(*([".."] * depth)) / path.relative_to(shared)).as_posix()
    raise ValueError(f"Cannot locate a shared directory for {filename}")


def record(receipt, reviews):
    if isinstance(receipt, str) and _is_dir_like_path(receipt):
        raise ValueError(f"Invalid receipt path: {receipt}")
    receipt_raw = os.fspath(receipt)
    receipt = Path(receipt)
    _check_strict_parents(receipt)
    files = {}
    parent = receipt.parent.resolve(strict=True)
    identities = set()
    if receipt.exists():
        meta = receipt.stat()
        identities.add((meta.st_dev, meta.st_ino))
    for filename, scope in reviews:
        if isinstance(filename, str) and _is_dir_like_path(filename):
            raise ValueError(f"Invalid artifact path: {filename}")
        name = review_name(filename, receipt, parent)
        path = parent / name
        meta = path.stat()
        identity = (meta.st_dev, meta.st_ino)
        if not scope.strip() or name in files or identity in identities or path.resolve() == receipt.resolve():
            raise ValueError(f"Each distinct artifact needs a review scope: {filename}")
        identities.add(identity)
        files[name] = {"scope": scope, "sha256": file_version(path)}
    document = {"schema_version": 1, "files": files}
    text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    # Publish a complete receipt without replacing a previous review, even on concurrent runs.
    tmp_path = None
    try:
        with tempfile.NamedTemporaryFile(dir=receipt.parent, mode="w", encoding="utf-8", delete=False) as temp:
            tmp_path = Path(temp.name)
            temp.write(text)
            temp.flush()
        try:
            os.link(tmp_path, receipt)
        except FileExistsError:
            raise
        except OSError:
            # exFAT drives and many NAS shares have no hard links. Exclusive creation still never
            # replaces an existing record; an interrupted write leaves invalid JSON that verify rejects.
            with receipt.open("x", encoding="utf-8") as stream:
                stream.write(text)
    finally:
        if tmp_path is not None:
            try:
                tmp_path.unlink(missing_ok=True)
            except OSError:
                pass
    return {"status": "recorded", "receipt": receipt_raw, "files": files}, 0


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"Duplicate version record key: {key}")
        result[key] = value
    return result


def verify(receipt, root=None):
    if isinstance(receipt, str) and _is_dir_like_path(receipt):
        raise ValueError(f"Invalid receipt path: {receipt}")
    receipt = Path(receipt)
    if root is not None:
        if not root or not Path(root).is_dir():
            raise ValueError("Expected a directory for --root")
        root = Path(root).resolve(strict=True)
    with open_regular(receipt) as stream:
        meta = os.fstat(stream.fileno())
        identities = {(meta.st_dev, meta.st_ino)}
        document = json.loads(stream.read().decode("utf-8"), object_pairs_hook=unique_object)
    if (not isinstance(document, dict) or type(document.get("schema_version")) is not int
            or document["schema_version"] != 1 or not isinstance(document.get("files"), dict)
            or not document["files"]):
        raise ValueError("Invalid or empty version record")
    parent = receipt.parent.resolve(strict=True)
    entries = []
    for name, entry in document["files"].items():
        if (not name or _is_dir_like_path(name) or Path(name).is_absolute() or not isinstance(entry, dict)
                or not isinstance(entry.get("scope"), str) or not entry["scope"].strip()
                or not isinstance(entry.get("sha256"), str) or not re.fullmatch("[0-9a-f]{64}", entry["sha256"])):
            raise ValueError(f"Invalid version entry: {name}")
        path = parent / name
        if root is not None and not _is_under_root(path.resolve(), root):
            raise ValueError(f"Artifact outside root: {name}")
        try:
            meta = path.stat()
        except OSError:
            pass  # Report missing or unreadable files individually below.
        else:
            identity = (meta.st_dev, meta.st_ino)
            if identity in identities:
                raise ValueError(f"Duplicate artifact or receipt alias: {name}")
            identities.add(identity)
        entries.append((name, entry, path))
    results = []
    for name, entry, path in entries:
        item = {"file": name, "scope": entry["scope"], "expected_sha256": entry["sha256"]}
        try:
            actual = file_version(path, root)
            item.update(actual_sha256=actual, status="matched" if actual == entry["sha256"] else "changed")
        except FileNotFoundError:
            item["status"] = "missing"
        except (OSError, ValueError) as exc:
            item.update(status="unverified", reason=str(exc))
        results.append(item)
    states = {item["status"] for item in results}
    if "unverified" in states:
        return {"status": "pending", "files": results}, 2
    matched = states == {"matched"}
    return {"status": "matched" if matched else "mismatch", "files": results}, 0 if matched else 1


def main():
    dispatched = _dispatch_ac_tools(sys.argv[1:])
    if dispatched is not None:
        return dispatched
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    create = commands.add_parser("record", help="Record the exact files and scopes being reviewed")
    create.add_argument("receipt", help="New JSON record")
    create.add_argument("--review", nargs=2, metavar=("FILE", "SCOPE"), action="append", required=True)
    check = commands.add_parser("verify", help="Compare current files with an existing record")
    check.add_argument("receipt")
    check.add_argument("--root", help="Only verify artifacts resolved within this project directory")
    args = parser.parse_args()
    try:
        if args.action == "record":
            result, code = record(args.receipt, args.review)
        else:
            result, code = verify(args.receipt, args.root)
    except (OSError, ValueError, RuntimeError) as exc:
        result, code = {"status": "pending", "reason": str(exc)}, 2
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return code


if __name__ == "__main__":
    sys.exit(main())
