#!/usr/bin/env python3
"""Standalone, zero-dependency .skp file integrity & version auditor for macOS workflows.

Checks SketchUp binary header signature, exact build version ({26.0.428}, {20.0.xxx}, etc.),
format family (2021+ versionless ZIP container vs <=2020 legacy binary), ZIP archive integrity,
model.dat presence, embedded materials/textures/styles counts, and optional thumbnail extraction.

Exit codes:
  0  PASS (all checks passed)
  1  FAIL (one or more audit checks failed)
  2  ERROR (bad arguments or unreadable file)
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import re
import sys
import zipfile
from pathlib import Path

SKP_MAGIC_TEXT = "SketchUp Model"
VERSION_RE = re.compile(r"\{(\d+)\.(\d+)(?:\.(\d+))?\}")
IMAGE_EXTS = {".png", ".jpg", ".jpeg", ".tif", ".tiff", ".bmp", ".webp"}


def major_to_year(major: int) -> int | None:
    if major >= 13:
        return 2000 + major
    if 3 <= major <= 8:
        return major
    return None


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


def _expected_matches(expected: str, header: dict, format_family: str) -> tuple[bool, str]:
    want = expected.strip().lower().removeprefix("version_").removeprefix("v")
    major = header.get("major")
    year = header.get("release_year")
    if want in ("2021+", "versionless", "zip"):
        ok = format_family == "versionless_zip" and (major is not None and major >= 21)
        return ok, f"expected versionless 2021+ SKP, got {header.get('version_raw')} ({format_family})"
    if not want.isdigit():
        return False, f"unrecognized --expected-version value {expected!r}"
    n = int(want)
    want_year = 2000 + n if 13 <= n <= 99 else n
    if want_year == 2021 and format_family == "versionless_zip" and major is not None and major >= 21:
        # SketchUp 2021+ uses a single versionless format readable by all SU 2021-2026 builds.
        return True, f"versionless_zip ({header.get('version_raw')}) is natively compatible with SketchUp 2021+"
    ok = year == want_year
    return ok, f"expected SketchUp {want_year}, got {year} ({header.get('version_raw')})"


def audit_skp(
    path: Path,
    *,
    expected_version: str | None = None,
    min_bytes: int = 1024,
    require_thumbnail: bool = False,
    extract_thumbnail: Path | None = None,
) -> dict:
    raw = path.read_bytes()
    size = len(raw)
    sha256 = hashlib.sha256(raw).hexdigest()
    header = parse_header(raw[:512])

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

    pk_offset = raw.find(b"PK\x03\x04", 0, min(size, 4096))
    format_family = "versionless_zip" if pk_offset >= 0 else "legacy_binary"
    container: dict = {"format_family": format_family}

    if format_family == "versionless_zip":
        container["zip_offset"] = pk_offset
        try:
            with zipfile.ZipFile(io.BytesIO(raw[pk_offset:])) as zf:
                bad = zf.testzip()
                if bad is not None:
                    add("FAIL", "corrupt_zip", f"Corrupt ZIP entry inside SKP container: {bad}")
                else:
                    add("PASS", "zip_integrity", f"ZIP container intact ({len(zf.infolist())} entries)")

                names = zf.namelist()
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
                for info in zf.infolist():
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
                    thumb_bytes = zf.read(thumb_name)
                    container["thumbnail_bytes"] = len(thumb_bytes)
                    if extract_thumbnail is not None:
                        extract_thumbnail.parent.mkdir(parents=True, exist_ok=True)
                        extract_thumbnail.write_bytes(thumb_bytes)
                        container["thumbnail_extracted_to"] = str(extract_thumbnail.resolve())
                    add("PASS", "thumbnail", f"Embedded thumbnail found ({thumb_name}, {len(thumb_bytes)} bytes)")
                elif require_thumbnail:
                    add("FAIL", "missing_thumbnail", "No embedded PNG thumbnail found in SKP container")
                else:
                    add("WARN", "missing_thumbnail", "No embedded PNG thumbnail found in SKP container")
        except zipfile.BadZipFile as exc:
            add("FAIL", "bad_zip", f"Invalid ZIP archive inside SKP container: {exc}")
    else:
        if require_thumbnail:
            add("WARN", "legacy_thumbnail", "Thumbnail extraction is only supported on SketchUp 2021+ versionless SKP files")

    if expected_version:
        ok, detail = _expected_matches(expected_version, header, format_family)
        add("PASS" if ok else "FAIL", "expected_version", detail)

    fail_count = sum(1 for c in checks if c["status"] == "FAIL")
    warn_count = sum(1 for c in checks if c["status"] == "WARN")
    return {
        "ok": fail_count == 0,
        "path": str(path.resolve()),
        "size_bytes": size,
        "sha256": sha256,
        "header": header,
        "container": container,
        "summary": {"pass": len(checks) - fail_count - warn_count, "warn": warn_count, "fail": fail_count},
        "checks": checks,
    }


def parse_args(argv: list[str]) -> argparse.Namespace:
    ap = argparse.ArgumentParser(description="Audit a SketchUp .skp file header, version, and container integrity.")
    ap.add_argument("skp", type=Path, help="Path to .skp file")
    ap.add_argument("--expected-version", help="Required SketchUp version (e.g. 2026, 2021+, 2020, 2018, 8)")
    ap.add_argument("--min-bytes", type=int, default=1024, help="Minimum valid file size in bytes (default: 1024)")
    ap.add_argument("--require-thumbnail", action="store_true", help="Fail if no embedded PNG thumbnail is present")
    ap.add_argument("--extract-thumbnail", type=Path, help="Write embedded PNG thumbnail to this path")
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    if not args.skp.is_file():
        print(json.dumps({"ok": False, "error": f"File not found: {args.skp}"}, ensure_ascii=False))
        return 2
    try:
        report = audit_skp(
            args.skp,
            expected_version=args.expected_version,
            min_bytes=args.min_bytes,
            require_thumbnail=args.require_thumbnail,
            extract_thumbnail=args.extract_thumbnail,
        )
    except OSError as exc:
        print(json.dumps({"ok": False, "error": f"{type(exc).__name__}: {exc}"}, ensure_ascii=False))
        return 2
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
