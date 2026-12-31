#!/usr/bin/env python3
"""Read-only, opt-in checks for editable DXF. Requires ezdxf."""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import math
import os
import re
import stat
import subprocess
import sys
from pathlib import Path

try:
    import ezdxf
    from ezdxf.lldxf.types import TYPE_TABLE
    from ezdxf.tools.text import plain_mtext, plain_text
    from ezdxf.lldxf.tagwriter import TagCollector
except ImportError:  # pragma: no cover
    ezdxf = None  # type: ignore[assignment]
    TagCollector = None  # type: ignore[assignment]

_DXF_UNICODE_RE = re.compile(r"\\U\+([0-9A-Fa-f]{4})")


def _safe_decode_dxf_unicode(raw: str) -> str:
    """Decode valid DXF \\U+XXXX escapes while leaving lone UTF-16 surrogates literal."""
    def _sub(match: re.Match[str]) -> str:
        cp = int(match.group(1), 16)
        if 0xD800 <= cp <= 0xDFFF:
            return match.group(0)
        return chr(cp)
    return _DXF_UNICODE_RE.sub(_sub, raw)


def _find_ac_tools() -> Path | None:
    if os.environ.get("AC_TOOLS_DISABLE") == "1":
        return None
    env_bin = os.environ.get("AC_TOOLS_BIN")
    if env_bin is not None:
        raw = env_bin.strip()
        p = Path(env_bin).expanduser()
        if _is_dir_like(raw) or not (p.is_file() and os.access(str(p), os.X_OK)):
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
        print(json.dumps({
            "schema_version": 1,
            "status": "pending",
            "findings": [{"check": "input_or_coverage", "status": "pending", "reason": str(exc)}],
        }, ensure_ascii=False, indent=2))
        sys.stderr.write(f"{exc}\n")
        return 2
    if bin_path is None:
        return None
    if sys.stdout is sys.__stdout__ and sys.stderr is sys.__stderr__:
        return subprocess.run([str(bin_path), "dxf-qa", *argv]).returncode
    proc = subprocess.run([str(bin_path), "dxf-qa", *argv], capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.stdout:
        sys.stdout.write(proc.stdout)
    if proc.stderr:
        sys.stderr.write(proc.stderr)
    return proc.returncode


def _is_dir_like(raw: str) -> bool:
    return not raw or raw.endswith(("/", "\\", os.sep, "/.", "/..", "\\.", "\\..")) or raw in (".", "..")


def regular_bytes(path):
    raw = os.fspath(path)
    if isinstance(path, str) and _is_dir_like(raw):
        raise ValueError(f"Expected a regular input file: {raw}")
    path = Path(raw).expanduser()
    if not path.is_file():
        raise ValueError(f"Expected a regular input file: {path}")
    with open(path, "rb", opener=lambda name, flags: os.open(name, flags | getattr(os, "O_NONBLOCK", 0))) as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError(f"Expected a regular input file: {path}")
        return stream.read()


def _validate_dxf_record_handle(raw: str, record: str, line: int) -> None:
    trimmed = raw.strip()
    if not trimmed or not re.fullmatch(r"[0-9A-Fa-f]+", trimmed):
        raise ValueError(f"Expected a hexadecimal DXF entity handle on {record} at line {line}")
    if all(ch == "0" for ch in trimmed):
        raise ValueError(f"Invalid handle 0. ({record} at line {line})")


def validate_pairs(stream, *, handle_updates=None, raw_owners=None, child_owners=None, mirrors=None, sheet_records=None):
    """Preserve raw line/handle diagnostics before ezdxf normalizes numeric tags."""
    record = owner = ""
    in_section = False
    section = ""
    expect_section_name = False
    in_record = False
    in_header_var = False
    in_table_line: int | None = None
    in_block_line: int | None = None
    expect_seqend: tuple[str, str, int] | None = None
    record_start_line = 0
    appdata_depth = 0
    in_payload = False
    record_handle = record_owner = None
    record_name = block_name = ""
    is_paper = False
    seen, spaces, layout_records = set(), {}, {}
    mirror = None
    sheet_ends = {}
    sheet_record = None
    parent_handle = parent_owner = None
    child_index = 0
    has_handleless_entity = False
    line = 0

    def _finish_record():
        nonlocal has_handleless_entity, parent_handle, parent_owner, child_index, block_name, mirror, sheet_record
        if section in ("TABLES", "OBJECTS") and record_handle:
            # Record definitions share the same namespace as geometry.
            if record_handle in seen:
                raise ValueError(f"Duplicate DXF handle {record_handle} at line {record_start_line}")
            seen.add(record_handle)
            if section == "TABLES" and record == "BLOCK_RECORD":
                spaces[record_handle] = record_name
        if not in_record or section not in ("BLOCKS", "ENTITIES"):
            return
        child = record in ("VERTEX", "ATTRIB", "SEQEND")
        if record == "BLOCK":
            block_name = record_name
        elif record == "ENDBLK" and re.fullmatch(r"\*PAPER_SPACE[0-9]+", block_name):
            sheet_ends[block_name] = record_start_line - 1

        # Allow one mirror of a layout record from BLOCKS in ENTITIES.
        # Compare complete sequences, including children, before ezdxf reads them.
        if mirror is None and record_handle is not None:
            if record_handle in seen:
                prior = layout_records.pop(record_handle, None)
                space = spaces.get(record_owner, "*PAPER_SPACE" if is_paper else "*MODEL_SPACE")
                if (mirrors is None or child or section != "ENTITIES" or not prior or prior[0] != space):
                    raise ValueError(f"Duplicate DXF handle {record_handle} at line {record_start_line}")
                mirror = (record_handle, *prior, record_start_line - 1)
            else:
                seen.add(record_handle)
                if (section == "BLOCKS" and not child and record not in ("BLOCK", "ENDBLK")
                        and re.fullmatch(r"\*(MODEL_SPACE|PAPER_SPACE[0-9]*)", block_name)):
                    layout_records[record_handle] = (block_name, record_start_line - 1, line - 2)
        if mirror is not None:
            if expect_seqend is None:
                mirrors.append((*mirror, line - 2))
                mirror = None
            return
        if sheet_records is not None and section == "ENTITIES":
            # ezdxf only places loose records in Model or the active sheet.
            # Keep each numbered sheet's complete parent/children together.
            if not child:
                dest = sheet_ends.get(spaces.get(record_owner))
                if dest is not None:
                    sheet_record = (dest, record_start_line - 1)
            if sheet_record is not None and expect_seqend is None:
                dest, start = sheet_record
                sheet_records.setdefault(dest, []).append((start, line - 2))
                sheet_record = None
        if child:
            if record == "SEQEND" and section == "BLOCKS" and parent_handle in layout_records:
                name, start, _ = layout_records[parent_handle]
                layout_records[parent_handle] = (name, start, line - 2)
            # ezdxf swaps parent and layout handles on resave. Only preserve
            # unexpected top-level 330s, tied to their position in this sequence.
            if (child_owners is not None and parent_handle is not None
                    and record_owner not in (None, parent_handle, parent_owner)):
                child_owners.setdefault(parent_handle, []).append((child_index, record_owner))
            child_index += 1
            if record == "SEQEND":
                parent_handle = parent_owner = None
            return
        if record_handle is None:
            has_handleless_entity = True
        elif raw_owners is not None:
            # Index source handles even on older records that omit group 330.
            raw_owners[record_handle] = (record_owner, section == "ENTITIES")
        if expect_seqend is not None:
            parent_handle, parent_owner, child_index = record_handle, record_owner, 0

    for code_line in stream:
        line += 2
        raw = stream.readline()
        if not raw:
            raise ValueError(f"Unpaired DXF code at line {line - 1}")
        code = int(code_line.strip())
        value = raw.strip()
        if code == 0:
            _finish_record()
            record_handle = record_owner = None
            record_name = ""
            is_paper = False
            appdata_depth = 0
            in_payload = False
            if expect_seqend is not None:
                parent_kind, allowed_sub, start_ln = expect_seqend
                if value == "SEQEND":
                    expect_seqend = None
                elif value != allowed_sub:
                    raise ValueError(
                        f"Truncated or malformed DXF: unclosed {parent_kind} at line {start_ln} "
                        f"(missing SEQEND before {value} at line {line})"
                    )
            record, owner, record_start_line = value, "", line - 1
            expect_section_name = False
            if value == "SECTION":
                if in_section:
                    raise ValueError(f"Missing ENDSEC before line {line}")
                in_section = True
                section = ""
                expect_section_name = True
                in_record = False
                in_header_var = False
            elif value == "ENDSEC":
                if not in_section:
                    raise ValueError(f"Unexpected ENDSEC outside SECTION at line {line}")
                if in_table_line is not None:
                    raise ValueError(f"Unclosed TABLE (started at line {in_table_line}): missing ENDTAB before ENDSEC at line {line}")
                if in_block_line is not None:
                    raise ValueError(f"Unclosed BLOCK (started at line {in_block_line}): missing ENDBLK before ENDSEC at line {line}")
                in_section = False
                section = ""
                in_record = False
                in_header_var = False
            elif value == "EOF":
                if in_table_line is not None:
                    raise ValueError(f"Unclosed TABLE (started at line {in_table_line}): missing ENDTAB before EOF")
                if in_block_line is not None:
                    raise ValueError(f"Unclosed BLOCK (started at line {in_block_line}): missing ENDBLK before EOF")
                if in_section:
                    raise ValueError("Missing ENDSEC before EOF")
                return has_handleless_entity
            elif not in_section:
                raise ValueError(f"Unexpected record {value!r} outside SECTION at line {line}")
            elif section == "HEADER":
                raise ValueError(f"Unexpected record {value!r} inside HEADER section at line {line}")
            elif section == "TABLES" and value == "TABLE":
                if in_table_line is not None:
                    raise ValueError(f"Unclosed TABLE (started at line {in_table_line}): missing ENDTAB before nested TABLE at line {line}")
                in_table_line = record_start_line
                in_record = True
            elif section == "TABLES" and value == "ENDTAB":
                if in_table_line is None:
                    raise ValueError(f"Unexpected ENDTAB outside TABLE at line {line}")
                in_table_line = None
                in_record = False
            elif section == "TABLES" and in_table_line is None:
                raise ValueError(f"Unexpected record {value!r} outside TABLE in TABLES section at line {line}")
            elif section == "BLOCKS" and value == "BLOCK":
                if in_block_line is not None:
                    raise ValueError(f"Unclosed BLOCK (started at line {in_block_line}): missing ENDBLK before nested BLOCK at line {line}")
                in_block_line = record_start_line
                in_record = True
            elif section == "BLOCKS" and value == "ENDBLK":
                if in_block_line is None:
                    raise ValueError(f"Unexpected ENDBLK outside BLOCK at line {line}")
                in_block_line = None
                in_record = True
            elif section == "BLOCKS" and in_block_line is None:
                raise ValueError(f"Unexpected record {value!r} outside BLOCK in BLOCKS section at line {line}")
            elif section == "ENTITIES" and value in ("BLOCK", "ENDBLK", "TABLE", "ENDTAB"):
                raise ValueError(f"Unexpected {value} marker inside ENTITIES section at line {line}")
            else:
                in_record = True
                if section in ("ENTITIES", "BLOCKS") and value == "POLYLINE":
                    expect_seqend = ("POLYLINE", "VERTEX", record_start_line)
        elif not in_section:
            if code != 999:
                raise ValueError(f"Unexpected tag (group {code}) outside SECTION at line {line}")
        elif expect_section_name and code == 2:
            section = value.upper()
            expect_section_name = False
            in_record = False
            in_header_var = False
        elif section == "HEADER":
            if code == 9:
                in_header_var = True
            elif not in_header_var and code != 999:
                raise ValueError(f"Unexpected stray tag (group {code}) before header variable at line {line}")
            else:
                kind = TYPE_TABLE.get(code)
                if kind in (float, int):
                    try:
                        number = kind(value)
                        if kind is float and not math.isfinite(number):
                            raise ValueError
                        if kind is int and not (-(1 << 63) <= number <= (1 << 63) - 1):
                            raise ValueError
                    except ValueError as exc:
                        raise ValueError(f"Invalid HEADER group {code} value {value!r} at line {line}") from exc
        elif section in ("TABLES", "BLOCKS", "ENTITIES", "OBJECTS") and not in_record:
            if code != 999:
                raise ValueError(f"Unexpected stray tag (group {code}) outside record in {section} section at line {line}")
        elif (
            appdata_depth == 0
            and not in_payload
            and in_record
            and section in ("TABLES", "BLOCKS", "ENTITIES", "OBJECTS")
            and code in (330, 105 if record == "DIMSTYLE" else 5)
        ):
            if code != 330:
                _validate_dxf_record_handle(value, record, line)
                owner = value
                if record_handle is not None:
                    raise ValueError(f"Duplicate DXF handle tag on {record} at line {line}")
                record_handle = value.upper()
            elif record_owner is None:
                record_owner = value.upper()
            # ezdxf resolves layout owners during loading, before snapshot() can normalize tags.
            if handle_updates is not None and re.fullmatch(r"[0-9A-Fa-f]+", value):
                canonical = value.upper()
                if canonical != raw.rstrip("\r\n"):
                    handle_updates[line - 1] = canonical
        elif code in (5, 105):
            owner = value
        else:
            if code == 102:
                if value.startswith("{"):
                    appdata_depth += 1
                elif value.endswith("}"):  # Both } and APPID} terminate group 102.
                    appdata_depth = max(0, appdata_depth - 1)
                continue
            # XDATA and AcDbXrecord payloads can contain references or arbitrary data.
            if code == 1001 or (code == 100 and record == "XRECORD" and value == "AcDbXrecord"):
                in_payload = True
            if not appdata_depth and not in_payload:
                if code in (2, 3) and record in ("BLOCK", "BLOCK_RECORD") and not record_name:
                    record_name = value.upper()
            kind = TYPE_TABLE.get(code)
            if kind in (float, int):
                try:
                    number = kind(value)
                    if kind is float and not math.isfinite(number):
                        raise ValueError
                    if kind is int and not (-(1 << 63) <= number <= (1 << 63) - 1):
                        raise ValueError
                except ValueError as exc:
                    raise ValueError(f"Invalid {record} (handle {owner}) group {code} "
                                     f"value {value!r} at line {line}") from exc
                if code == 67 and not appdata_depth and not in_payload:
                    is_paper = number != 0
                if (
                    appdata_depth == 0
                    and not in_payload
                    and section in ("ENTITIES", "BLOCKS")
                    and record == "INSERT"
                    and code == 66
                    and number != 0
                ):
                    expect_seqend = ("INSERT", "ATTRIB", record_start_line)
    raise ValueError("Missing ENDSEC and EOF" if in_section else "Missing EOF")


def _sniff_dxf_header_meta(payload: bytes) -> tuple[str, str]:
    lines = payload.splitlines()
    in_header = False
    cur_var = ""
    acadver = ""
    codepage = ""
    i = 0
    limit = min(len(lines) - 1, 200_000)
    while i < limit:
        code = lines[i].strip().decode("ascii", errors="ignore")
        val = lines[i + 1].strip().decode("ascii", errors="ignore")
        i += 2
        if code == "0" and val.upper() == "SECTION":
            if i < limit:
                c2 = lines[i].strip().decode("ascii", errors="ignore")
                v2 = lines[i + 1].strip().decode("ascii", errors="ignore")
                i += 2
                if c2 == "2" and v2.upper() == "HEADER":
                    in_header = True
            continue
        if not in_header:
            if code == "0" and val.upper() == "EOF":
                break
            continue
        if code == "0" and val.upper() in ("ENDSEC", "EOF"):
            break
        if code == "9":
            cur_var = val.upper()
        elif cur_var == "$ACADVER" and code == "1":
            acadver = val.upper()
        elif cur_var == "$DWGCODEPAGE" and code == "3":
            codepage = val.upper()
    return acadver, codepage


def _same_layout_record(lines, start, end, other, stop):
    """Compare complete records by DXF group type while preserving literal text."""
    if end - start != stop - other:
        return False
    for i, j in zip(range(start, end, 2), range(other, stop, 2)):
        code = int(lines[i])
        if code != int(lines[j]):
            return False
        left, right = lines[i + 1], lines[j + 1]
        if left == right:
            continue
        kind = TYPE_TABLE.get(code)
        if kind in (float, int) and kind(left) == kind(right):
            continue
        if _is_handle_group(code) and left.strip().upper() == right.strip().upper():
            continue
        return False
    return True


def _normalize_for_ezdxf(text: str, handle_updates: dict[int, str], mirrors=(), sheet_records=None) -> str:
    """Apply handle edits by physical line and normalize section and header names."""
    lines = io.StringIO(text, newline=None).readlines()
    for index, canonical in handle_updates.items():
        lines[index] = canonical + "\n"
    for key, space, start, end, other, stop in mirrors:
        if not _same_layout_record(lines, start, end, other, stop):
            raise ValueError(f"Duplicate DXF handle {key} at line {other + 1}")
        # ezdxf routes loose entities to Model or the active paper space.
        # On numbered sheets keep the BLOCKS sequence with its real owner.
        # For Model and the active sheet retain the normal ENTITIES copy.
        if space not in ("*MODEL_SPACE", "*PAPER_SPACE"):
            start, end = other, stop
        lines[start:end] = [""] * (end - start)
    out = list(lines)
    in_header = False
    i = 0
    n = len(lines) - 1
    while i < n:
        c = lines[i].strip()
        v = lines[i + 1].strip()
        if c == "0" and v.upper() == "SECTION" and i + 3 < len(lines):
            c2 = lines[i + 2].strip()
            v2 = lines[i + 3].strip()
            if c2 == "2":
                v2_up = v2.upper()
                if v2_up in ("HEADER", "CLASSES", "TABLES", "BLOCKS", "ENTITIES", "OBJECTS", "THUMBNAILIMAGE"):
                    if v2 != v2_up:
                        eol = lines[i + 3][len(lines[i + 3].rstrip("\r\n")):]
                        out[i + 3] = v2_up + eol
                    in_header = v2_up == "HEADER"
                    i += 4
                    continue
        if in_header:
            if c == "0" and v.upper() == "ENDSEC":
                in_header = False
            elif c == "9" and v.startswith("$") and v != v.upper():
                eol = lines[i + 1][len(lines[i + 1].rstrip("\r\n")):]
                out[i + 1] = v.upper() + eol
        i += 2
    # Rehome loose numbered-sheet records in the in-memory reader input.
    # Preserve physical indices until all handle and mirror checks are done.
    for dest, records in (sheet_records or {}).items():
        parts = []
        for start, end in records:
            parts.extend(out[start:end])
            out[start:end] = [""] * (end - start)
        out[dest] = "".join(parts) + out[dest]
    return "".join(out)


def read_dxf(path, *, require_handles: bool = False, raw_owners=None, child_owners=None):
    # Hash the same bytes the parser receives. Never save a drawing.
    data = regular_bytes(path)
    if data.startswith(b"AutoCAD Binary DXF"):
        raise ValueError("Only text DXF is supported")
    payload = data.removeprefix(b"\xef\xbb\xbf")
    acadver, cp = _sniff_dxf_header_meta(payload)
    if acadver >= "AC1021" or len(payload) != len(data):
        encoding = "utf-8"
    else:
        info = ezdxf.lldxf.validator.dxf_info(io.TextIOWrapper(io.BytesIO(payload), encoding="ascii", errors="ignore"))
        cp_map = {
            "UTF-8": "utf-8", "UTF8": "utf-8",
            "ANSI_874": "cp874", "CP874": "cp874", "WINDOWS_874": "cp874", "TIS_620": "cp874",
            "ANSI_932": "cp932", "SHIFT_JIS": "cp932", "SJIS": "cp932", "CP932": "cp932",
            "ANSI_936": "gb18030", "GBK": "gb18030", "GB2312": "gb18030", "GB18030": "gb18030", "CP936": "gb18030",
            "ANSI_949": "cp949", "CP949": "cp949", "KS_C_5601": "cp949", "EUC_KR": "cp949", "EUC-KR": "cp949",
            "ANSI_950": "big5", "BIG5": "big5", "CP950": "big5",
            "ANSI_1250": "cp1250", "ANSI_1251": "cp1251", "ANSI_1252": "cp1252",
            "ANSI_1253": "cp1253", "ANSI_1254": "cp1254", "ANSI_1255": "cp1255",
            "ANSI_1256": "cp1256", "ANSI_1257": "cp1257", "ANSI_1258": "cp1258",
        }
        encoding = cp_map.get(cp, info.encoding)
        if encoding.lower().replace("-", "_") in ("cp936", "gbk", "gb2312", "gb_2312"):
            encoding = "gb18030"
    text = payload.decode(encoding)
    stream = io.StringIO(text, newline=None)
    handle_updates = {}
    mirrors = []
    sheet_records = {}
    has_handleless = validate_pairs(stream, handle_updates=handle_updates, raw_owners=raw_owners,
                                    child_owners=child_owners, mirrors=mirrors, sheet_records=sheet_records)
    if require_handles and has_handleless:
        raise ValueError("Expected a hexadecimal DXF entity handle")
    normalized = _normalize_for_ezdxf(text, handle_updates, mirrors, sheet_records)
    doc = ezdxf.read(io.StringIO(normalized, newline=None))
    return doc, hashlib.sha256(data).hexdigest()


def handle(value):
    if not isinstance(value, str) or not re.fullmatch(r"[0-9A-Fa-f]+", value):
        raise ValueError("Expected a hexadecimal DXF entity handle")
    return value.upper()


def checked_fields(obj, required, optional=()):
    if not isinstance(obj, dict) or not set(required) <= obj.keys() or obj.keys() - set(required) - set(optional):
        raise ValueError(f"Expected fields {required}, optional {optional}")


def finite(value):
    if type(value) not in (float, int) or not math.isfinite(value):
        raise ValueError("Expected a finite number")
    return value


def _norm3(v):
    x, y, z = float(v[0]), float(v[1]), float(v[2])
    m = max(abs(x), abs(y), abs(z))
    if not math.isfinite(m) or m == 0.0:
        return (0.0, 0.0, 1.0)
    sx, sy, sz = x / m, y / m, z / m
    d = math.sqrt(sx * sx + sy * sy + sz * sz)
    return (sx / d, sy / d, sz / d)


def _ocs_to_wcs_safe(v, extrusion):
    uz = _norm3(extrusion)
    if abs(uz[0]) < 1e-12 and abs(uz[1]) < 1e-12 and abs(uz[2] - 1.0) < 1e-12:
        return (float(v[0]), float(v[1]), float(v[2]))
    threshold = 1.0 / 64.0
    ref = (0.0, 1.0, 0.0) if (abs(uz[0]) < threshold and abs(uz[1]) < threshold) else (0.0, 0.0, 1.0)
    ux = _norm3((
        ref[1] * uz[2] - ref[2] * uz[1],
        ref[2] * uz[0] - ref[0] * uz[2],
        ref[0] * uz[1] - ref[1] * uz[0],
    ))
    uy = (
        uz[1] * ux[2] - uz[2] * ux[1],
        uz[2] * ux[0] - uz[0] * ux[2],
        uz[0] * ux[1] - uz[1] * ux[0],
    )
    return (
        ux[0] * v[0] + uy[0] * v[1] + uz[0] * v[2],
        ux[1] * v[0] + uy[1] * v[1] + uz[1] * v[2],
        ux[2] * v[0] + uy[2] * v[1] + uz[2] * v[2],
    )


def linear_dimension(entity, tolerance):
    # Angular, ordinate, radial and paper-space dimensions are outside this check.
    if entity.dimtype not in (0, 1):
        raise NotImplementedError("Only rotated and aligned model-space DIMENSION supported")
    # Definition points (13/14) are already in WCS. ezdxf 1.4 also
    # transforms them as OCS points in get_measurement() for non-XY planes.
    p1 = tuple(entity.dxf.defpoint2)
    p2 = tuple(entity.dxf.defpoint3)
    if entity.dimtype == 1:
        measured = finite(math.dist(p1, p2))
    else:
        angle = math.radians(entity.dxf.get("angle", 0))
        ext = tuple(entity.dxf.get("extrusion", (0.0, 0.0, 1.0)))
        direction = _ocs_to_wcs_safe((math.cos(angle), math.sin(angle), 0.0), ext)
        diff = (p2[0] - p1[0], p2[1] - p1[1], p2[2] - p1[2])
        measured = finite(abs(diff[0] * direction[0] + diff[1] * direction[1] + diff[2] * direction[2]))
    style = entity.override()
    factor = finite(style.get("dimlfac", 1))
    if factor <= 0 or style.get("dimalt", 0) or style.get("dimlunit", 2) != 2:
        raise NotImplementedError("Only ordinary decimal dimensions without alternate units supported")
    raw = entity.dxf.get("text", "").strip()
    if entity.dxf.get("text", "") == " ":
        return measured, False
    if raw in ("", "<>"):
        # Native measurement placeholder is not a manual value; rendered text
        # and style rounding are intentionally checked in the final PDF, not here.
        return measured, True
    if not re.fullmatch(r"[+-]?(?:[0-9]+(?:[.,][0-9]*)?|[.,][0-9]+)", raw):
        raise NotImplementedError("Unsupported dimension text formatting; inspect the exported sheet")
    shown = finite(float(raw.replace(",", ".")))
    return measured, abs(shown - measured * factor) <= tolerance


def endpoint_xyz(point):
    if not isinstance(point, list) or len(point) not in (2, 3):
        raise ValueError("Expected an endpoint as [x,y] or [x,y,z]")
    coords = [finite(value) for value in point]
    return coords if len(coords) == 3 else coords + [0]


I64_MAX = (1 << 63) - 1


def _reject_surrogates(value):
    stack = [value]
    while stack:
        cur = stack.pop()
        if isinstance(cur, str):
            for ch in cur:
                if 0xD800 <= ord(ch) <= 0xDFFF:
                    raise ValueError("Invalid lone UTF-16 surrogate in JSON")
        elif isinstance(cur, list):
            stack.extend(cur)
        elif isinstance(cur, dict):
            for k, v in cur.items():
                stack.append(k)
                stack.append(v)
    return value


def unique_json_loads(raw_bytes):
    def _hook(pairs):
        obj = {}
        for k, v in pairs:
            if k in obj:
                raise ValueError(f"Duplicate JSON key: {k!r}")
            obj[k] = v
        return obj
    return _reject_surrogates(json.loads(raw_bytes, object_pairs_hook=_hook))


def _declared_spaces(doc, owners):
    """Recover explicit ENTITIES block owners that ezdxf reassigned on read.

    Keep R12 and missing/unknown handles on the normal layout fallback.
    Records in BLOCKS stay in their enclosing block, as in the native reader.
    """
    if not owners:
        return {}
    spaces = {str(block.block_record_handle).upper(): block.name for block in doc.blocks}
    return {key: spaces[owner] for key, (owner, loose) in owners.items() if loose and owner in spaces}


def run_rules(doc, contract, findings, *, owners=None):
    checked_fields(contract, ("units", "checks"))
    if type(contract["units"]) is not int or not (0 < contract["units"] <= I64_MAX):
        raise ValueError("Specify explicit positive INSUNITS")
    if doc.units != contract["units"]:
        findings.append({"check": "INSUNITS", "status": "failed", "expected": contract["units"], "actual": doc.units})
    rules = contract["checks"]
    if not isinstance(rules, list) or not rules:
        raise ValueError("checks must be a non-empty list")
    spaces = _declared_spaces(doc, owners)
    model = [entity for entity in doc.modelspace()
             if spaces.get(str(entity.dxf.handle).upper(), "*Model_Space").upper() == "*MODEL_SPACE"]
    by_handle = {str(entity.dxf.handle).strip().upper(): entity for entity in model if entity.dxf.get("handle")}
    for i, rule in enumerate(rules, 1):
        checked_fields(rule, ("kind", "expected"), ("handle", "type", "layer", "tolerance"))
        kind, expected = rule["kind"], rule["expected"]
        item = {"check": kind, "rule": i, "expected": expected}
        if kind == "count":
            checked_fields(rule, ("kind", "expected", "type", "layer"))
            if not all(isinstance(rule[k], str) and rule[k] for k in ("type", "layer")) or type(expected) is not int or not (0 <= expected <= I64_MAX):
                raise ValueError("count requires a type, layer and nonnegative integer")
            actual = sum(e.dxftype() == rule["type"].upper() and _safe_decode_dxf_unicode(e.dxf.layer).casefold() == rule["layer"].casefold() for e in model)
            ok = actual == expected
        elif kind in ("length", "dimension", "closed", "endpoints", "radius", "text"):
            exact = kind in ("closed", "text")
            checked_fields(rule, ("kind", "expected", "handle") + (() if exact else ("tolerance",)))
            if not exact and finite(rule["tolerance"]) <= 0:
                raise ValueError("tolerance must be positive")
            key = handle(rule["handle"])
            item["handle"] = key
            if kind == "closed":
                if type(expected) is not bool:
                    raise ValueError("closed requires a boolean")
            elif kind == "text":
                if not isinstance(expected, str):
                    raise ValueError("text requires a string")
            elif kind == "endpoints":
                if not isinstance(expected, list) or len(expected) != 2:
                    raise ValueError("endpoints requires a start point and an end point")
                expected = [endpoint_xyz(point) for point in expected]
            else:
                finite(expected)
                if kind == "radius" and expected <= 0:
                    raise ValueError("radius requires a positive expected value")
            # ezdxf allocates handles for anonymous entities. They count as
            # geometry, but only a handle declared in the file can identify it.
            entity = by_handle.get(key) if owners is None or key in owners else None
            if entity is None:
                findings.append(dict(item, status="failed", reason="Handle not found in model space"))
                continue
            dtype = entity.dxftype()
            try:
                if kind == "length" and dtype == "LINE":
                    actual = finite(math.dist(tuple(entity.dxf.start), tuple(entity.dxf.end)))
                elif kind == "radius" and dtype in ("ARC", "CIRCLE"):
                    actual = finite(entity.dxf.radius)
                elif kind == "endpoints" and dtype == "LINE":
                    actual = [[finite(c) for c in p] for p in (entity.dxf.start, entity.dxf.end)]
                elif kind == "text" and dtype in ("TEXT", "MTEXT"):
                    decode = plain_mtext if dtype == "MTEXT" else plain_text
                    actual = decode(_safe_decode_dxf_unicode(entity.text if dtype == "MTEXT" else entity.dxf.text))
                elif kind == "dimension" and dtype == "DIMENSION":
                    actual, display_ok = linear_dimension(entity, rule["tolerance"])
                    item["manual_text_consistent"] = display_ok
                elif kind == "closed" and dtype in ("LWPOLYLINE", "POLYLINE"):
                    actual = bool(entity.closed if dtype == "LWPOLYLINE" else entity.is_closed)
                else:
                    findings.append(dict(item, status="failed", reason=f"Incompatible entity type: {dtype}"))
                    continue
            except (NotImplementedError, ValueError, TypeError, ZeroDivisionError, OverflowError, ezdxf.DXFError) as exc:
                findings.append(dict(item, status="pending", reason=str(exc)))
                continue
            if kind == "endpoints":
                ok = all(math.dist(a, b) <= rule["tolerance"] for a, b in zip(actual, expected))
            elif exact:
                ok = actual == expected
            else:
                ok = abs(actual - expected) <= rule["tolerance"]
            ok = ok and item.get("manual_text_consistent", True)
        else:
            raise ValueError(f"Unsupported check kind: {kind}")
        findings.append(dict(item, status="passed" if ok else "failed", actual=actual))


def _is_handle_group(code):
    return code in (5, 105, 1005) or 320 <= code <= 369 or 390 <= code <= 399 or 480 <= code <= 481


def _norm_diff_tag(tag):
    code = tag.code
    if _is_handle_group(code) and isinstance(tag.value, str):
        return (code, tag.value.strip().upper())
    return tag


def snapshot(doc, owners=None):
    entities = {}
    spaces = _declared_spaces(doc, owners)
    # Layouts are represented by block records, alongside reusable block definitions.
    for block in doc.blocks:
        for entity in (block.block, *block, block.endblk):
            key = handle(str(entity.dxf.handle).strip())
            if key in entities:
                raise ValueError("Duplicate DXF handle")
            # export_dxf (used by dxftags) also emits attached ATTRIB/VERTEX data.
            tags = TagCollector.dxftags(entity, dxfversion=doc.dxfversion)
            if not tags or entity.dxftype() == "ACAD_PROXY_ENTITY":
                raise NotImplementedError(f"Uncomparable record {key}: {entity.dxftype()}")
            entities[key] = (spaces.get(key, block.name), entity.dxftype(), tuple(_norm_diff_tag(t) for t in tags))
    return entities


def run_diff(before, after, policy, findings, *, old_owners=None, new_owners=None,
             old_children=None, new_children=None):
    checked_fields(policy, ("allow",))
    allowed = policy["allow"]
    if not isinstance(allowed, list):
        raise ValueError("allow must be a list")
    permits = set()
    for entry in allowed:
        checked_fields(entry, ("handle", "operation"))
        if entry["operation"] not in ("added", "removed", "modified"):
            raise ValueError("Unknown operation")
        item = (handle(entry["handle"]), entry["operation"])
        if item in permits:
            raise ValueError("Duplicate allowed change")
        permits.add(item)
    old_guid, new_guid = (doc.header.get("$FINGERPRINTGUID", "") for doc in (before, after))
    if (not old_guid or not new_guid or str(old_guid).upper() != str(new_guid).upper()
            or str(old_guid).strip("{}0- ") == "" or before.dxfversion != after.dxfversion):
        findings.append({"check": "lineage", "status": "pending", "reason": "Use same-version saved copies from the same source DXF with a matching nonzero fingerprint"})
        return
    if before.units != after.units:
        findings.append({"check": "INSUNITS", "status": "failed", "expected": before.units, "actual": after.units})
    a, b = snapshot(before, old_owners), snapshot(after, new_owners)
    # Compare source handles when both records specify one. An absent
    # optional owner may legitimately be filled in on the next export.
    owner_changes = {k for k, (old, _) in (old_owners or {}).items()
                     if old is not None and k in (new_owners or {}) and new_owners[k][0] not in (None, old)}
    old_children, new_children = old_children or {}, new_children or {}
    owner_changes.update(k for k in old_children.keys() | new_children.keys()
                         if old_children.get(k) != new_children.get(k))
    for key in sorted(a.keys() | b.keys(), key=lambda x: int(x, 16)):
        if key in a and key in b and a[key] == b[key] and key not in owner_changes:
            continue
        operation = "added" if key not in a else "removed" if key not in b else "modified"
        container, dtype, _ = b[key] if key in b else a[key]
        findings.append({"check": "scope", "handle": key, "operation": operation, "container": container,
                         "type": dtype, "status": "passed" if (key, operation) in permits else "failed"})
    if not any(item["check"] == "scope" for item in findings):
        findings.append({"check": "scope", "status": "passed", "reason": "No covered entity changes"})


def main(argv=None):
    cli_args = list(sys.argv[1:] if argv is None else argv)
    dispatched = _dispatch_ac_tools(cli_args)
    if dispatched is not None:
        return dispatched
    if ezdxf is None:
        sys.stderr.write("ezdxf is required when ac-tools binary is unavailable\n")
        return 2
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="mode", required=True)
    audit = sub.add_parser("check")
    audit.add_argument("drawing")
    audit.add_argument("--rules", required=True)
    diff = sub.add_parser("diff")
    diff.add_argument("before")
    diff.add_argument("after")
    diff.add_argument("--policy", required=True)
    args = parser.parse_args(argv)
    findings, inputs = [], {}
    try:
        if args.mode == "check":
            owners = {}
            doc, inputs["drawing_sha256"] = read_dxf(args.drawing, raw_owners=owners)
            rule_bytes = regular_bytes(args.rules)
            inputs["rules_sha256"] = hashlib.sha256(rule_bytes).hexdigest()
            run_rules(doc, unique_json_loads(rule_bytes), findings, owners=owners)
        else:
            old_owners, new_owners = {}, {}
            old_children, new_children = {}, {}
            before, inputs["before_sha256"] = read_dxf(
                args.before, require_handles=True, raw_owners=old_owners, child_owners=old_children)
            after, inputs["after_sha256"] = read_dxf(
                args.after, require_handles=True, raw_owners=new_owners, child_owners=new_children)
            policy_bytes = regular_bytes(args.policy)
            inputs["policy_sha256"] = hashlib.sha256(policy_bytes).hexdigest()
            run_diff(before, after, unique_json_loads(policy_bytes), findings,
                     old_owners=old_owners, new_owners=new_owners,
                     old_children=old_children, new_children=new_children)
    except (OSError, ValueError, TypeError, AttributeError, KeyError, NotImplementedError, RecursionError, *((ezdxf.DXFError,) if ezdxf is not None else ())) as exc:
        findings.append({"check": "input_or_coverage", "status": "pending", "reason": str(exc)})
    statuses = {item["status"] for item in findings}
    status = "failed" if "failed" in statuses else "pending" if "pending" in statuses else "passed"
    report = {"schema_version": 1, "mode": args.mode, "status": status,
              "inputs": inputs, "findings": findings}
    if args.mode == "diff":
        report["coverage"] = {
            "included": ["model_entities", "layout_entities", "block_entities", "INSUNITS"],
            "excluded": ["layer_tables", "dimstyle_tables", "layout_settings", "external_references", "extension_objects"],
        }
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return {"passed": 0, "failed": 1, "pending": 2}[status]


if __name__ == "__main__":
    sys.exit(main())
