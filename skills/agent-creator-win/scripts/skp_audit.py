#!/usr/bin/env python3
"""Standalone, zero-dependency .skp file integrity & version auditor for macOS workflows.

Checks SketchUp binary header signature, exact build version ({26.0.428}, {20.0.xxx}, etc.),
format family (2021+ versionless ZIP container vs <=2020 legacy binary), ZIP archive integrity,
model.dat presence, embedded materials/textures/styles counts, full PNG thumbnail validation,
and safe atomic thumbnail extraction.

When invoked via CLI and native `sketchup-mcp-rs` is available, delegates to `sketchup-mcp-rs audit`
for full parity (including `--verify-sdk`), while maintaining 100% hardened parity in pure Python
for both CLI fallback and direct `audit_skp()` Python API callers.

Exit codes:
  0  PASS (all checks passed)
  1  FAIL (one or more audit checks failed)
  2  ERROR (bad arguments, unsafe extraction target, or unreadable file)
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import lzma
import os
import re
import stat
import struct
import subprocess
import sys
import tempfile
import zipfile
import zlib
from pathlib import Path

SKP_MAGIC_TEXT = "SketchUp Model"
VERSION_RE = re.compile(r"\{(\d+)\.(\d+)(?:\.(\d+))?\}")
IMAGE_EXTS = {".png", ".jpg", ".jpeg", ".tif", ".tiff", ".bmp", ".webp"}
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
MAX_PNG_DECODED_BYTES = 128 * 1024 * 1024
MAX_THUMB_BYTES = 32 * 1024 * 1024
MAX_ZIP_SCAN_BYTES = 512 * 1024 * 1024
ZIP_BOMB_RATIO_THRESHOLD_BYTES = 64 * 1024 * 1024
ZIP_BOMB_MAX_RATIO = 100
_ZIP_ERRORS = (zipfile.BadZipFile, zlib.error, lzma.LZMAError, EOFError, NotImplementedError, RuntimeError, OSError)

_PNG_COLOR_SAMPLES = {
    0: (1, {1, 2, 4, 8, 16}),   # Grayscale
    2: (3, {8, 16}),            # Truecolor RGB
    3: (1, {1, 2, 4, 8}),       # Indexed-color
    4: (2, {8, 16}),            # Grayscale + Alpha
    6: (4, {8, 16}),            # Truecolor RGBA
}

_ADAM7_PASSES = (
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
)


def major_to_year(major: int) -> int | None:
    if major >= 13:
        return 2000 + major
    if 3 <= major <= 8:
        return major
    return None


def _is_dir_like_path(raw: str) -> bool:
    return not raw or raw.endswith(("/", "\\", os.sep, "/.", "/..", "\\.", "\\..")) or raw in (".", "..")


def _normalize_path_best_effort(path: Path) -> Path:
    """Resolve live symlinks before `..`, reject `<regular_file>/..` & dangling symlinks, and canonicalize existing ancestors."""
    expanded = path.expanduser()
    has_parent_dir = ".." in expanded.parts
    if not has_parent_dir:
        try:
            os.stat(expanded)
            return expanded.resolve(strict=True)
        except OSError:
            pass

    def _walk(base: Path, target: Path, links: list[int]) -> Path:
        parts = target.parts
        for idx, part in enumerate(parts):
            if idx == 0 and (part in ("/", os.sep) or (target.is_absolute() and part == target.anchor)):
                base = Path(part)
                continue
            if part in ("", "."):
                continue
            if part == "..":
                try:
                    st = os.lstat(base)
                except FileNotFoundError:
                    base = base.parent
                    continue
                except OSError as exc:
                    raise ValueError(f"Invalid path '{base}': {exc}") from exc
                if stat.S_ISLNK(st.st_mode):
                    if links[0] <= 0:
                        raise ValueError(f"Too many symlink levels in '{path}'")
                    links[0] -= 1
                    try:
                        os.stat(base)
                        canon = base.resolve(strict=True)
                    except OSError as exc:
                        raise ValueError(f"Cannot resolve symlink '{base}': {exc}") from exc
                    if not canon.is_dir():
                        raise ValueError(f"Not a directory: '{base}'")
                    try:
                        os.lstat(canon / "..")
                    except OSError as exc:
                        raise ValueError(f"Cannot traverse '{base}': {exc}") from exc
                    base = canon.parent
                elif not stat.S_ISDIR(st.st_mode):
                    raise ValueError(f"Not a directory: '{base}'")
                else:
                    try:
                        os.lstat(base / "..")
                    except OSError as exc:
                        raise ValueError(f"Cannot traverse '{base}': {exc}") from exc
                    base = base.parent
                continue
            try:
                bst = os.lstat(base)
            except FileNotFoundError:
                bst = None
            except OSError as exc:
                raise ValueError(f"Invalid path '{base}': {exc}") from exc
            if bst is not None:
                if stat.S_ISLNK(bst.st_mode):
                    try:
                        bmst = os.stat(base)
                    except OSError as exc:
                        raise ValueError(f"Cannot resolve symlink '{base}': {exc}") from exc
                    if not stat.S_ISDIR(bmst.st_mode):
                        raise ValueError(f"Not a directory: '{base}'")
                elif not stat.S_ISDIR(bst.st_mode):
                    raise ValueError(f"Not a directory: '{base}'")
            base = base / part
            try:
                lst = os.lstat(base)
            except FileNotFoundError:
                continue
            except OSError as exc:
                raise ValueError(f"Invalid path '{base}': {exc}") from exc
            if stat.S_ISLNK(lst.st_mode):
                if links[0] <= 0:
                    raise ValueError(f"Too many symlink levels in '{path}'")
                try:
                    os.stat(base)
                except OSError as exc:
                    raise ValueError(f"Cannot resolve symlink '{base}': {exc}") from exc
                links[0] -= 1
                base = _walk(base.parent, Path(os.readlink(base)), links)
                continue
            try:
                os.stat(base)
                base = base.resolve(strict=True)
            except OSError:
                pass
        return base

    try:
        cwd = Path.cwd().resolve(strict=True)
    except OSError:
        cwd = Path.cwd()
    resolved = _walk(cwd, expanded, [40])
    try:
        os.stat(resolved)
        return resolved.resolve(strict=True)
    except OSError:
        return resolved


def _resolve_output_path(raw_dst: Path | str) -> Path:
    raw = os.fspath(raw_dst)
    if _is_dir_like_path(raw):
        raise ValueError(f"Output path is a directory or invalid: '{raw}'")
    expanded = Path(raw).expanduser()
    leaf = expanded.name
    if not leaf or leaf in (".", ".."):
        raise ValueError(f"Output path is a directory or invalid: '{raw}'")
    parent = expanded.parent if str(expanded.parent) else Path(".")
    # Normalize parent ancestors (collapsing missing/.. and symlinks) while keeping
    # the final leaf undereferenced so overwrite checks see symlinks cleanly.
    return _normalize_path_best_effort(parent) / leaf


def _safe_norm_for_alias(p: Path) -> Path:
    """Normalize a path for aliasing comparison without failing on an undereferenced dangling leaf."""
    try:
        return _normalize_path_best_effort(p)
    except (ValueError, OSError):
        parent = p.parent if str(p.parent) else Path(".")
        return _normalize_path_best_effort(parent) / p.name


def paths_refer_to_same_file(a: Path, b: Path) -> bool:
    """Return True if `a` and `b` alias the same file via path, symlink, or hardlink."""
    if _safe_norm_for_alias(a) == _safe_norm_for_alias(b):
        return True
    try:
        sa = os.stat(a)
        sb = os.stat(b)
        if sa.st_dev == sb.st_dev and sa.st_ino == sb.st_ino:
            return True
    except OSError:
        pass
    for src, link in ((a, b), (b, a)):
        try:
            if link.is_symlink():
                target = Path(os.readlink(link))
                resolved = target if target.is_absolute() else (link.parent / target)
                if _safe_norm_for_alias(src) == _safe_norm_for_alias(resolved):
                    return True
        except (ValueError, OSError):
            pass
    return False


def validate_png_bytes(data: bytes) -> tuple[int, int]:
    """Validate real PNG structure: signature, IHDR, CRCs on every chunk, IDAT zlib/scanlines, IEND."""
    if len(data) < 8 or data[:8] != PNG_SIGNATURE:
        raise ValueError("Missing PNG signature")

    pos = 8
    seen_ihdr = False
    seen_plte = False
    seen_idat = False
    idat_ended = False
    seen_iend = False
    width = 0
    height = 0
    bit_depth = 0
    color_type = 0
    interlace = 0
    idat_parts: list[bytes] = []

    while pos < len(data):
        if pos + 12 > len(data):
            raise ValueError("Truncated PNG chunk header")
        length, ctype = struct.unpack(">I4s", data[pos : pos + 8])
        pos += 8
        if pos + length + 4 > len(data):
            raise ValueError(f"Truncated PNG chunk {ctype!r}")
        cdata = data[pos : pos + length]
        pos += length
        (stored_crc,) = struct.unpack(">I", data[pos : pos + 4])
        pos += 4
        calc_crc = zlib.crc32(ctype + cdata) & 0xFFFFFFFF
        if stored_crc != calc_crc:
            raise ValueError(f"CRC mismatch in PNG chunk {ctype!r}")

        if ctype != b"IDAT" and seen_idat:
            idat_ended = True

        if not seen_ihdr:
            if ctype != b"IHDR" or length != 13:
                raise ValueError("First PNG chunk must be 13-byte IHDR")
            width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(">IIBBBBB", cdata)
            if width == 0 or height == 0:
                raise ValueError("PNG has zero width or height")
            if comp != 0 or filt != 0 or interlace not in (0, 1):
                raise ValueError("Invalid PNG IHDR compression/filter/interlace settings")
            spec = _PNG_COLOR_SAMPLES.get(color_type)
            if spec is None or bit_depth not in spec[1]:
                raise ValueError(f"Unsupported PNG color_type={color_type} bit_depth={bit_depth}")
            seen_ihdr = True
        elif ctype == b"IHDR":
            raise ValueError("Duplicate IHDR chunk")
        elif ctype == b"PLTE":
            if seen_plte:
                raise ValueError("Duplicate PLTE chunk")
            if length == 0 or length % 3 != 0 or length > 768:
                raise ValueError("Invalid PNG PLTE chunk length")
            seen_plte = True
        elif ctype == b"IDAT":
            if idat_ended:
                raise ValueError("Non-consecutive PNG IDAT chunks")
            seen_idat = True
            idat_parts.append(cdata)
        elif ctype == b"IEND":
            if length != 0:
                raise ValueError("Non-empty IEND chunk")
            seen_iend = True
            break

    if not seen_ihdr:
        raise ValueError("Missing PNG IHDR chunk")
    if color_type == 3 and not seen_plte:
        raise ValueError("Indexed PNG missing PLTE chunk")
    if not idat_parts:
        raise ValueError("Missing PNG IDAT image data")
    if not seen_iend:
        raise ValueError("Missing PNG IEND chunk")
    if pos != len(data):
        raise ValueError("Unexpected trailing bytes after PNG IEND chunk")

    samples = _PNG_COLOR_SAMPLES[color_type][0]
    bpp_bits = samples * bit_depth

    def _expected_scanlines() -> list[tuple[int, int]]:
        if interlace == 0:
            row_bytes = (width * bpp_bits + 7) // 8
            return [(height, row_bytes)]
        passes: list[tuple[int, int]] = []
        for x0, y0, dx, dy in _ADAM7_PASSES:
            pw = (width - x0 + dx - 1) // dx if width > x0 else 0
            ph = (height - y0 + dy - 1) // dy if height > y0 else 0
            if pw > 0 and ph > 0:
                passes.append((ph, (pw * bpp_bits + 7) // 8))
        return passes

    passes = _expected_scanlines()
    expected_len = sum(rows * (1 + row_bytes) for rows, row_bytes in passes)
    if expected_len <= 0 or expected_len > MAX_PNG_DECODED_BYTES:
        raise ValueError(f"Unsupported PNG decoded size: {expected_len}")

    try:
        decomp_obj = zlib.decompressobj()
        chunks: list[bytes] = []
        total_decomp = 0
        for part in idat_parts:
            if decomp_obj.eof:
                if part:
                    raise ValueError("Unexpected trailing data in PNG IDAT after zlib stream")
                continue
            data_in = part
            while data_in:
                out = decomp_obj.decompress(data_in, expected_len + 1 - total_decomp)
                total_decomp += len(out)
                if total_decomp > expected_len:
                    raise ValueError(f"PNG IDAT decompressed size exceeds expected {expected_len} bytes")
                chunks.append(out)
                if decomp_obj.eof:
                    if decomp_obj.unused_data:
                        raise ValueError("Unexpected trailing data in PNG IDAT after zlib stream")
                    data_in = b""
                else:
                    data_in = decomp_obj.unconsumed_tail
        tail = decomp_obj.flush()
        total_decomp += len(tail)
        if decomp_obj.unused_data:
            raise ValueError("Unexpected trailing data in PNG IDAT after zlib stream")
        if not decomp_obj.eof or total_decomp != expected_len:
            raise ValueError(f"Decoded PNG byte length {total_decomp} != expected {expected_len}")
        decomp = b"".join(chunks) + tail
    except zlib.error as exc:
        raise ValueError(f"Invalid PNG IDAT zlib stream: {exc}") from exc

    offset = 0
    for rows, row_bytes in passes:
        stride = 1 + row_bytes
        for _ in range(rows):
            filt_byte = decomp[offset]
            if filt_byte > 4:
                raise ValueError(f"Invalid PNG scanline filter byte: {filt_byte}")
            offset += stride

    return (width, height)


def _validate_extract_target(src_skp: Path, dst: Path | str, overwrite: bool) -> Path:
    dst_norm = _resolve_output_path(dst)
    if paths_refer_to_same_file(src_skp, dst_norm):
        raise ValueError(
            f"Refusing to overwrite input .skp '{src_skp}' with extracted thumbnail '{dst_norm}'"
        )
    try:
        lmeta = os.lstat(dst_norm)
    except FileNotFoundError:
        return dst_norm
    if stat.S_ISDIR(lmeta.st_mode) or (stat.S_ISLNK(lmeta.st_mode) and dst_norm.is_dir()):
        raise IsADirectoryError(f"Thumbnail target '{dst_norm}' is an existing directory")
    if not overwrite:
        raise FileExistsError(f"{dst_norm} already exists (pass --overwrite / overwrite=True to replace it).")
    return dst_norm


def _write_bytes_safe(src_skp: Path, dst: Path | str, data: bytes, overwrite: bool) -> Path:
    dst = _validate_extract_target(src_skp, dst, overwrite)
    dst.parent.mkdir(parents=True, exist_ok=True)
    if not overwrite:
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
        fd = os.open(str(dst), flags, 0o644)
        try:
            with os.fdopen(fd, "wb") as fh:
                fh.write(data)
                fh.flush()
                os.fsync(fh.fileno())
        except Exception:
            try:
                dst.unlink(missing_ok=True)
            except OSError:
                pass
            raise
    else:
        tmp_path: Path | None = None
        try:
            with tempfile.NamedTemporaryFile(dir=str(dst.parent), prefix=".skp_thumb_", delete=False) as tf:
                tmp_path = Path(tf.name)
                tf.write(data)
                tf.flush()
                os.fsync(tf.fileno())
            os.replace(str(tmp_path), str(dst))
            tmp_path = None
        finally:
            if tmp_path is not None:
                try:
                    tmp_path.unlink(missing_ok=True)
                except OSError:
                    pass
    return _normalize_path_best_effort(dst)


def parse_header(head: bytes) -> dict:
    """Decode SketchUp UTF-16LE header magic and build version."""
    text = head[:256].decode("utf-16-le", errors="ignore")
    has_magic = SKP_MAGIC_TEXT in text
    m = VERSION_RE.search(text)
    if not m:
        return {
            "valid_magic": has_magic,
            "version_raw": None,
            "major": None,
            "minor": None,
            "build": None,
            "release_year": None,
        }
    major = int(m.group(1))
    minor = int(m.group(2))
    build = int(m.group(3)) if m.group(3) is not None else None
    return {
        "valid_magic": has_magic,
        "version_raw": m.group(0).strip("{}"),
        "major": major,
        "minor": minor,
        "build": build,
        "release_year": major_to_year(major),
    }


def _normalize_version_key(raw: str) -> str:
    s = raw.strip().lower()
    for prefix in (
        "version_",
        "version-",
        "version ",
        "sketchup_",
        "sketchup-",
        "sketchup ",
        "su_",
        "su-",
        "su ",
    ):
        if s.startswith(prefix):
            s = s[len(prefix) :].strip()
            break
    if s.startswith("su") and len(s) > 2 and s[2].isdigit():
        s = s[2:]
    if s.startswith("v") and len(s) > 1 and s[1].isdigit():
        s = s[1:]
    return s


def _expected_matches(expected: str, header: dict, format_family: str) -> tuple[bool, str]:
    want = _normalize_version_key(expected)
    major = header.get("major")
    year = header.get("release_year")
    vraw = header.get("version_raw") or "unknown"
    got_year = str(year) if year is not None else "unknown"

    if want in ("latest", "current", "2021+", "versionless", "zip", "2021", "21"):
        ok = format_family == "versionless_zip" and (major is not None and major >= 21)
        return ok, f"expected versionless 2021+ SKP, got {vraw} ({format_family})"
    if not want.isdigit():
        return False, f"unrecognized --expected-version value {expected!r}"
    n = int(want)
    want_year = 2000 + n if 13 <= n <= 99 else n
    if 2022 <= want_year <= 2099:
        ok = format_family == "versionless_zip" and (major is not None and major >= 21) and year == want_year
        return ok, f"expected SketchUp {want_year} (versionless_zip), got {got_year} ({vraw}, {format_family})"
    if (3 <= want_year <= 8) or (2013 <= want_year <= 2020):
        ok = format_family == "legacy_binary" and (major is not None and major < 21) and year == want_year
        return ok, f"expected SketchUp {want_year} (legacy_binary), got {got_year} ({vraw}, {format_family})"
    return False, f"unrecognized --expected-version value {expected!r}"


def find_rust_binary() -> Path | None:
    if os.environ.get("SKP_AUDIT_FORCE_PYTHON") == "1":
        return None
    env_bin = os.environ.get("SKETCHUP_MCP_RS_BIN")
    if env_bin is not None:
        raw = env_bin.strip()
        p = Path(env_bin).expanduser()
        if not raw or _is_dir_like_path(raw) or not (p.is_file() and os.access(p, os.X_OK)):
            raise RuntimeError(f"SKETCHUP_MCP_RS_BIN is not an executable file: {env_bin!r}")
        return p.resolve()
    exe_names = ("sketchup-mcp-rs.exe", "sketchup-mcp-rs") if os.name == "nt" else ("sketchup-mcp-rs",)
    candidates = [
        base / name
        for base in (Path.home() / ".local/bin",
                     Path(__file__).resolve().parents[1] / "mcp/sketchup/dist")
        for name in exe_names
    ]
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand
    return None


def _run_rust_audit(
    rust_bin: Path,
    path: Path,
    *,
    expected_version: str | None = None,
    min_bytes: int = 1024,
    require_thumbnail: bool = False,
    extract_thumbnail: Path | None = None,
    overwrite: bool = False,
    verify_sdk: bool = False,
) -> tuple[int, str, str]:
    cmd = [str(rust_bin), "audit", str(path), "--min-bytes", str(min_bytes)]
    if expected_version is not None:
        cmd.extend(["--expected-version", expected_version])
    if require_thumbnail:
        cmd.append("--require-thumbnail")
    if verify_sdk:
        cmd.append("--verify-sdk")
    if extract_thumbnail is not None:
        cmd.extend(["--extract-thumbnail", str(extract_thumbnail)])
        if overwrite:
            cmd.append("--overwrite")
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", timeout=120)
        return proc.returncode, proc.stdout, proc.stderr
    except OSError as exc:
        msg = f"Failed to execute {rust_bin}: {exc}"
        return 2, json.dumps({"ok": False, "error": msg}, ensure_ascii=False) + "\n", f"{msg}\n"


def audit_skp(
    path: Path | str,
    *,
    expected_version: str | None = None,
    min_bytes: int = 1024,
    require_thumbnail: bool = False,
    extract_thumbnail: Path | str | None = None,
    overwrite: bool = False,
    verify_sdk: bool = False,
) -> dict:
    if isinstance(path, str) and _is_dir_like_path(path):
        raise ValueError(f"Input path is a directory or invalid: '{path}'")
    if min_bytes < 0:
        raise ValueError(f"Invalid --min-bytes: must be non-negative (got {min_bytes})")
    path = Path(path).expanduser()
    if extract_thumbnail is not None:
        extract_thumbnail = _validate_extract_target(path, extract_thumbnail, overwrite)

    if verify_sdk:
        rust_bin = find_rust_binary()
        if rust_bin is None:
            raise RuntimeError("verify_sdk=True requires native sketchup-mcp-rs binary")
        rc, out, err = _run_rust_audit(
            rust_bin,
            path,
            expected_version=expected_version,
            min_bytes=min_bytes,
            require_thumbnail=require_thumbnail,
            extract_thumbnail=extract_thumbnail,
            overwrite=overwrite,
            verify_sdk=True,
        )
        if rc == 2:
            detail = out.strip() or err.strip() or "sketchup-mcp-rs audit failed"
            raise ValueError(detail)
        return json.loads(out)

    if not path.is_file():
        raise ValueError(f"Input path is not a regular file: '{path}'")
    with open(path, "rb", opener=lambda p, f: os.open(p, f | getattr(os, "O_NONBLOCK", 0))) as fh:
        if not stat.S_ISREG(os.fstat(fh.fileno()).st_mode):
            raise ValueError(f"Input path is not a regular file: '{path}'")
        raw = fh.read()
    size = len(raw)
    sha256 = hashlib.sha256(raw).hexdigest()
    header = parse_header(raw[:512])
    header_major = header.get("major")
    header_release_year = header.get("release_year")

    checks: list[dict] = []

    def add(status: str, code: str, message: str) -> None:
        checks.append({"status": status, "code": code, "message": message})

    if size < min_bytes:
        add("FAIL", "file_too_small", f"File size {size} bytes is below minimum {min_bytes} bytes")
    else:
        add("PASS", "file_size", f"{size} bytes ({round(size / 1048576.0, 2)} MB)")

    if not header["valid_magic"]:
        add("FAIL", "invalid_magic", "Missing UTF-16LE 'SketchUp Model' header signature")
    else:
        add("PASS", "magic", f"Valid SketchUp Model header (build {header['version_raw'] or 'unknown'})")

    if header_major is None or header_release_year is None:
        add("FAIL", "invalid_version", "Missing or unparseable SketchUp build version field in header")
    else:
        add(
            "PASS",
            "version",
            f"Parsed SketchUp header version {header['version_raw']} (release {header_release_year})",
        )

    pk_offset = raw.find(b"PK\x03\x04", 0, min(size, 4096))
    has_zip = pk_offset >= 0
    header_expects_zip = header_major is not None and header_major >= 21
    header_expects_legacy = header_major is not None and header_major < 21

    if has_zip and header_expects_legacy:
        format_family = "corrupt_unexpected_zip"
    elif has_zip:
        format_family = "versionless_zip"
    elif header_expects_zip:
        format_family = "corrupt_missing_zip"
    else:
        format_family = "legacy_binary"

    container: dict = {"format_family": format_family}

    if has_zip:
        container["zip_offset"] = pk_offset
        if header_expects_legacy:
            add(
                "FAIL",
                "container_version_mismatch",
                f"SketchUp <=2020 header (major {header_major}) must use legacy_binary container, "
                f"but a ZIP archive was found at offset {pk_offset}",
            )
        try:
            with zipfile.ZipFile(io.BytesIO(raw[pk_offset:])) as zf:
                infolist = zf.infolist()
                scan_budget = min(
                    MAX_ZIP_SCAN_BYTES,
                    max(ZIP_BOMB_RATIO_THRESHOLD_BYTES, size * ZIP_BOMB_MAX_RATIO),
                )
                total_scanned = 0
                bad: str | None = None
                for info in infolist:
                    is_thumb = info.filename in ("meta/preview_thumbnail.png", "meta/model_thumbnail.png")
                    remaining = max(0, scan_budget - total_scanned)
                    entry_cap = min(MAX_THUMB_BYTES, remaining) if is_thumb else remaining
                    try:
                        with zf.open(info, "r") as ef:
                            actual_size = 0
                            actual_crc = 0
                            while True:
                                chunk = ef.read(65536)
                                if not chunk:
                                    break
                                actual_size += len(chunk)
                                actual_crc = zlib.crc32(chunk, actual_crc)
                                if actual_size > entry_cap:
                                    bad = f"{info.filename} (decompressed size exceeds safety limit)"
                                    break
                            if bad is not None:
                                break
                            if actual_size != info.file_size or (actual_crc & 0xFFFFFFFF) != info.CRC:
                                bad = f"{info.filename} (decompressed size {actual_size} != declared {info.file_size} or CRC mismatch)"
                                break
                            total_scanned += actual_size
                    except _ZIP_ERRORS as exc:
                        bad = f"{info.filename} ({exc})"
                        break

                if bad is not None:
                    add("FAIL", "corrupt_zip", f"Corrupt ZIP entry inside SKP container: {bad}")
                else:
                    add("PASS", "zip_integrity", f"ZIP container intact ({len(infolist)} entries)")

                names = [info.filename for info in infolist]
                has_model_dat = "model.dat" in names
                model_dat_size = zf.getinfo("model.dat").file_size if has_model_dat else 0
                container["has_model_dat"] = has_model_dat
                container["model_dat_bytes"] = model_dat_size
                if not has_model_dat or model_dat_size == 0:
                    add("FAIL", "missing_model_dat", "SKP ZIP container lacks a non-empty model.dat")
                else:
                    add("PASS", "model_dat", f"model.dat present ({model_dat_size} bytes)")

                mat_dirs = set()
                tex_count = 0
                style_dirs = set()
                for info in infolist:
                    parts = info.filename.split("/")
                    if len(parts) >= 2 and parts[0] == "materials":
                        mat_dirs.add(parts[1])
                        leaf = parts[-1].lower()
                        ext = Path(leaf).suffix
                        if ext in IMAGE_EXTS and leaf != "thumbnail.jpg":
                            tex_count += 1
                    elif len(parts) >= 2 and parts[0] == "styles":
                        style_dirs.add(parts[1])
                container["materials_embedded"] = len(mat_dirs)
                container["textures_embedded"] = tex_count
                container["styles_embedded"] = len(style_dirs)

                thumb_name = next(
                    (c for c in ("meta/preview_thumbnail.png", "meta/model_thumbnail.png") if c in names),
                    None,
                )
                container["thumbnail_entry"] = thumb_name
                if thumb_name:
                    thumb_bytes: bytes | None = None
                    thumb_err: str | None = None
                    try:
                        with zf.open(thumb_name, "r") as tf:
                            buf = bytearray()
                            while True:
                                chunk = tf.read(min(65536, MAX_THUMB_BYTES + 1 - len(buf)))
                                if not chunk:
                                    break
                                buf.extend(chunk)
                                if len(buf) > MAX_THUMB_BYTES:
                                    thumb_err = (
                                        f"Embedded thumbnail {thumb_name} exceeds "
                                        f"{MAX_THUMB_BYTES // (1024 * 1024)} MiB safety limit"
                                    )
                                    break
                            thumb_bytes = bytes(buf)
                    except _ZIP_ERRORS as exc:
                        thumb_err = f"Embedded thumbnail {thumb_name} could not be read: {exc}"

                    if thumb_err is not None:
                        container["thumbnail_bytes"] = len(thumb_bytes) if thumb_bytes is not None else 0
                        add("FAIL", "corrupt_thumbnail", thumb_err)
                        if extract_thumbnail is not None:
                            raise ValueError(thumb_err)
                    elif not thumb_bytes:
                        container["thumbnail_bytes"] = 0
                        add("FAIL", "corrupt_thumbnail", f"Embedded thumbnail entry {thumb_name} is empty")
                        if extract_thumbnail is not None:
                            raise ValueError(f"Embedded thumbnail '{thumb_name}' is empty")
                    else:
                        container["thumbnail_bytes"] = len(thumb_bytes)
                        try:
                            w, h = validate_png_bytes(thumb_bytes)
                        except ValueError as exc:
                            add(
                                "FAIL",
                                "corrupt_thumbnail",
                                f"Embedded thumbnail {thumb_name} ({len(thumb_bytes)} bytes) failed PNG decode: {exc}",
                            )
                            if extract_thumbnail is not None:
                                raise ValueError(
                                    f"Embedded thumbnail '{thumb_name}' is corrupt PNG: {exc}"
                                ) from exc
                        else:
                            container["thumbnail_dimensions"] = [w, h]
                            if extract_thumbnail is not None:
                                written = _write_bytes_safe(path, extract_thumbnail, thumb_bytes, overwrite)
                                container["thumbnail_extracted_to"] = str(written)
                            add(
                                "PASS",
                                "thumbnail",
                                f"Embedded thumbnail valid PNG ({thumb_name}, {w}x{h}, {len(thumb_bytes)} bytes)",
                            )
                else:
                    if extract_thumbnail is not None:
                        raise ValueError(f"No embedded PNG thumbnail found inside '{path}'")
                    if require_thumbnail:
                        add("FAIL", "missing_thumbnail", "No embedded PNG thumbnail found in SKP container")
                    else:
                        add("WARN", "missing_thumbnail", "No embedded PNG thumbnail found in SKP container")
        except _ZIP_ERRORS as exc:
            add("FAIL", "bad_zip", f"Invalid ZIP archive inside SKP container: {exc}")
            if extract_thumbnail is not None:
                raise ValueError(f"Invalid ZIP archive inside '{path}': {exc}") from exc
    elif header_expects_zip:
        add(
            "FAIL",
            "missing_zip_container",
            f"SketchUp 2021+ header (major {header_major}) requires a ZIP container ('PK\\x03\\x04'), but none was found",
        )
        if require_thumbnail:
            add(
                "FAIL",
                "missing_thumbnail",
                "Cannot read required thumbnail because SKP 2021+ ZIP container is missing",
            )
        if extract_thumbnail is not None:
            raise ValueError(f"No 2021+ ZIP container found in '{path}' (cannot extract PNG thumbnail)")
    else:
        body = raw[128:] if size > 128 else b""
        if not body or all(b == 0 for b in body):
            add("FAIL", "corrupt_empty_body", "Legacy binary SKP body after header is empty or all-zero bytes")
        add(
            "WARN",
            "legacy_unverified_body",
            "Legacy <=2020 binary SKP body integrity cannot be verified by container inspection alone; "
            "pass --verify-sdk to open via SketchUpAPI.framework",
        )
        if require_thumbnail:
            add(
                "FAIL",
                "missing_thumbnail",
                "Thumbnail required, but legacy <=2020 binary SKP does not provide a ZIP PNG thumbnail",
            )
        if extract_thumbnail is not None:
            raise ValueError(f"No 2021+ ZIP container found in '{path}' (cannot extract PNG thumbnail)")

    if expected_version is not None:
        ok, detail = _expected_matches(expected_version, header, format_family)
        add("PASS" if ok else "FAIL", "expected_version", detail)

    fail_count = sum(1 for c in checks if c["status"] == "FAIL")
    warn_count = sum(1 for c in checks if c["status"] == "WARN")
    return {
        "ok": fail_count == 0,
        "verification_scope": "container_only",
        "path": str(_normalize_path_best_effort(path)),
        "size_bytes": size,
        "sha256": sha256,
        "header": header,
        "container": container,
        "summary": {"pass": len(checks) - fail_count - warn_count, "warn": warn_count, "fail": fail_count},
        "checks": checks,
    }


def parse_args(argv: list[str]) -> argparse.Namespace:
    ap = argparse.ArgumentParser(description="Audit a SketchUp .skp file header, version, and container integrity.")
    ap.add_argument("skp", help="Path to .skp file")
    ap.add_argument("--expected-version", help="Required SketchUp version (e.g. 2026, 2021+, latest, current, 2020, 2018, 8)")
    ap.add_argument("--min-bytes", type=int, default=1024, help="Minimum valid file size in bytes (default: 1024)")
    ap.add_argument("--require-thumbnail", action="store_true", help="Fail if no embedded PNG thumbnail is present")
    ap.add_argument("--extract-thumbnail", help="Write embedded PNG thumbnail to this path (refuses overwrite by default)")
    ap.add_argument("--overwrite", action="store_true", help="Allow --extract-thumbnail to replace an existing file (never source .skp)")
    ap.add_argument("--verify-sdk", action="store_true", help="Also verify full model readability via SketchUpAPI.framework")
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    if _is_dir_like_path(args.skp):
        print(json.dumps({"ok": False, "error": f"Input path is a directory or invalid: {args.skp}"}, ensure_ascii=False))
        return 2
    skp_path = Path(args.skp).expanduser()
    if not skp_path.is_file():
        print(json.dumps({"ok": False, "error": f"File not found: {args.skp}"}, ensure_ascii=False))
        return 2
    if args.extract_thumbnail is not None and _is_dir_like_path(args.extract_thumbnail):
        print(json.dumps({"ok": False, "error": f"Output path is a directory or invalid: {args.extract_thumbnail}"}, ensure_ascii=False))
        return 2

    try:
        rust_bin = find_rust_binary()
    except RuntimeError as exc:
        print(json.dumps({"ok": False, "error": str(exc)}, ensure_ascii=False))
        sys.stderr.write(f"{exc}\n")
        return 2
    if rust_bin is not None:
        rc, out, err = _run_rust_audit(
            rust_bin,
            skp_path,
            expected_version=args.expected_version,
            min_bytes=args.min_bytes,
            require_thumbnail=args.require_thumbnail,
            extract_thumbnail=Path(args.extract_thumbnail).expanduser() if args.extract_thumbnail is not None else None,
            overwrite=args.overwrite,
            verify_sdk=args.verify_sdk,
        )
        if out:
            sys.stdout.write(out)
        if err:
            sys.stderr.write(err)
        return rc

    if args.verify_sdk:
        print(
            json.dumps(
                {"ok": False, "error": "--verify-sdk requires native sketchup-mcp-rs binary"},
                ensure_ascii=False,
            )
        )
        return 2

    try:
        report = audit_skp(
            args.skp,
            expected_version=args.expected_version,
            min_bytes=args.min_bytes,
            require_thumbnail=args.require_thumbnail,
            extract_thumbnail=args.extract_thumbnail,
            overwrite=args.overwrite,
            verify_sdk=False,
        )
    except (OSError, ValueError, RuntimeError) as exc:
        print(json.dumps({"ok": False, "error": f"{type(exc).__name__}: {exc}"}, ensure_ascii=False))
        return 2
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
