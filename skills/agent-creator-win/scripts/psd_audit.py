#!/usr/bin/env python3
"""Audit an exhibition-board PSD: must be layered, tidy, and with optional strict structure minimums.

Usage:
    uv run --with psd-tools python "$skill_dir/scripts/psd_audit.py" board.psd [--expected-text labels.txt] [--strict-structure] [--json]

Exit code 0 = no FAIL, 1 = at least one FAIL, 2 = invalid arguments or unreadable input.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import stat
import struct
import sys
import zlib
from collections import Counter
from pathlib import Path

try:
    from psd_tools import PSDImage
except ImportError:  # pragma: no cover
    PSDImage = None  # type: ignore[assignment]


def _is_dir_like(raw: str) -> bool:
    return not raw or raw.endswith(("/", "\\", os.sep, "/.", "/..", "\\.", "\\..")) or raw in (".", "..")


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
        sys.stderr.write(f"{exc}\n")
        return 2
    if bin_path is None:
        return None
    if sys.stdout is sys.__stdout__ and sys.stderr is sys.__stderr__:
        return subprocess.run([str(bin_path), "psd-audit", *argv]).returncode
    proc = subprocess.run([str(bin_path), "psd-audit", *argv], capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.stdout:
        sys.stdout.write(proc.stdout)
    if proc.stderr:
        sys.stderr.write(proc.stderr)
    return proc.returncode

DEFAULT_NAME_RE = re.compile(
    r"^(图层|layer|圖層|形状|shape|rectangle|矩形|ellipse|椭圆|group|组)\s*\d+$"
    r"|(拷贝|copy|副本)(\s*\d+)?$",
    re.IGNORECASE,
)
GENERATIVE_RE = re.compile(r"generative|生成式|firefly|midjourney|stable ?diffusion|dall[- ]?e|\bai\b", re.IGNORECASE)
GENERATIVE_DEFAULT_NAME_RE = re.compile(
    r"^(generative (fill|expand)|生成式(填充|扩展)|生成填充|生成扩展)(\s*\d+)?(\s*(copy|拷贝|副本)(\s*\d+)?)?$",
    re.IGNORECASE,
)
PLACEHOLDER_RE = re.compile(r"lorem ipsum|在此输入|输入文字|your text here|placeholder|标题文字", re.IGNORECASE)

MIN_LAYERS = 8
MIN_GROUPS = 3
MAX_GROUP_DEPTH = 128


def is_layer_clipped(layer) -> bool:
    """Read raw PSD clipping byte so psd-tools Group.clipping compatibility override never hides clipped groups."""
    record = getattr(layer, "_record", None)
    if record is not None and hasattr(record, "clipping"):
        return bool(record.clipping)
    return bool(getattr(layer, "clipping", False))


def walk(container, depth=0, path="", parent_zero_fill_hidden=False, parent_zero_fill_styled=False, parent_clipped_hidden=False):
    # Iterative traversal prevents RecursionError and enforces parity with Rust's MAX_GROUP_DEPTH.
    vis_cache: dict[int, bool] = {}
    stack = [(iter(container), depth, path, parent_zero_fill_hidden, parent_zero_fill_styled, parent_clipped_hidden, None)]
    while stack:
        it, d, prefix, p_zfh, p_zfs, p_ch, active_base = stack[-1]
        try:
            layer = next(it)
        except StopIteration:
            stack.pop()
            continue
        p = f"{prefix}/{layer.name}" if prefix else layer.name
        is_clipped = is_layer_clipped(layer)
        if not is_clipped:
            active_base = layer
            stack[-1] = (it, d, prefix, p_zfh, p_zfs, p_ch, active_base)
        zero_fill = getattr(layer, "fill_opacity", 255) == 0
        styled = zero_fill and has_enabled_style(layer)
        eff_zero_fill_hidden = p_zfh or (zero_fill and not styled)
        eff_zero_fill_styled = p_zfs or styled
        eff_clipped_hidden = p_ch or (is_clipped and clipping_base_unusable(active_base, vis_cache))
        if layer.is_group():
            if d + 1 > MAX_GROUP_DEPTH:
                raise ValueError(f"PSD 图层组嵌套过深（超过 {MAX_GROUP_DEPTH} 层）")
        yield layer, d, p, eff_zero_fill_hidden, eff_zero_fill_styled, eff_clipped_hidden
        if layer.is_group():
            stack.append((iter(layer), d + 1, p, eff_zero_fill_hidden, eff_zero_fill_styled, eff_clipped_hidden, None))


def text_lines(text):
    for line in text.splitlines():
        normalized = " ".join(line.split())
        if normalized:
            yield normalized


def has_zero_opacity(layer):
    while layer is not None:
        if getattr(layer, "opacity", 255) == 0:
            return True
        layer = getattr(layer, "parent", None)
    return False


def group_has_visible_content(group, vis_cache: dict[int, bool] | None = None):
    if vis_cache is None:
        vis_cache = {}
    gid = id(group)
    cached = vis_cache.get(gid)
    if cached is not None:
        return cached
    active_base = None
    for child in group:
        is_clipped = is_layer_clipped(child)
        if not is_clipped:
            active_base = child
        if not getattr(child, "visible", True) or getattr(child, "opacity", 255) == 0:
            continue
        if getattr(child, "fill_opacity", 255) == 0 and not has_enabled_style(child):
            continue
        if is_clipped and clipping_base_unusable(active_base, vis_cache):
            continue
        if child.is_group():
            if group_has_visible_content(child, vis_cache):
                vis_cache[gid] = True
                return True
        elif child.kind in ("pixel", "type", "smartobject"):
            if child.width > 0 and child.height > 0:
                vis_cache[gid] = True
                return True
        else:
            vis_cache[gid] = True
            return True
    vis_cache[gid] = False
    return False


def clipping_base_unusable(base, vis_cache: dict[int, bool] | None = None):
    if base is None:
        return True
    if not getattr(base, "visible", True) or getattr(base, "opacity", 255) == 0:
        return True
    if getattr(base, "fill_opacity", 255) == 0 and not has_enabled_style(base):
        return True
    if base.is_group():
        return not group_has_visible_content(base, vis_cache)
    if base.kind in ("pixel", "type", "smartobject"):
        return base.width <= 0 or base.height <= 0
    return False


def _is_dir_like_path(raw: str) -> bool:
    return not raw or raw.endswith(("/", os.sep, "/.", "/..")) or raw in (".", "..")


def open_regular(path):
    raw = os.fspath(path)
    if isinstance(path, str) and _is_dir_like_path(raw):
        raise OSError(f"Not a regular file: {raw}")
    if not Path(path).is_file():
        raise OSError(f"Not a regular file: {path}")
    # Recheck the descriptor in case the path changed after stat.
    fp = open(path, "rb", opener=lambda p, flags: os.open(p, flags | getattr(os, "O_NONBLOCK", 0)))
    if not stat.S_ISREG(os.fstat(fp.fileno()).st_mode):
        fp.close()
        raise OSError(f"Not a regular file: {path}")
    return fp


def validate_image_data(psd):
    # PSDImage.open inventories layers without decoding the merged preview.
    record = psd._record
    image = record.image_data
    header = record.header
    rows = header.height * header.channels
    expected = rows * ((header.width * header.depth + 7) // 8)
    data = memoryview(image.data)
    compression = int(image.compression)
    if compression == 0:
        if len(data) < expected:
            raise ValueError(f"Truncated Raw Image Data: {len(data)} < {expected}")
    elif compression == 1:
        entry = struct.Struct(">I" if header.version == 2 else ">H")
        table = rows * entry.size
        if len(data) < table:
            raise ValueError("Truncated RLE scanline table")
        row_bytes = (header.width * header.depth + 7) // 8
        pos = table
        for (size,) in entry.iter_unpack(data[:table]):
            end = pos + size
            if end > len(data):
                raise ValueError("Truncated RLE Image Data")
            decoded = 0
            while pos < end:
                control = data[pos]
                pos += 1
                if control == 128:  # PackBits no-op
                    continue
                decoded += control + 1 if control < 128 else 257 - control
                pos += control + 1 if control < 128 else 1
            if pos != end or decoded != row_bytes:
                raise ValueError("Invalid RLE Image Data: incomplete or oversized scanline")
    elif compression in (2, 3):
        decoder = zlib.decompressobj()
        total = 0
        chunk = 65536
        for offset in range(0, len(data), chunk):
            part = data[offset:offset + chunk]
            while part:
                total += len(decoder.decompress(part, chunk))
                if total > expected:
                    raise ValueError("Oversized ZIP Image Data")
                if decoder.eof:
                    break
                part = decoder.unconsumed_tail
            if decoder.eof:
                break
        if not decoder.eof or total != expected:
            raise ValueError(f"Invalid ZIP Image Data: {total} bytes, expected {expected}")
    else:
        raise ValueError(f"Invalid compression: {compression}")


def has_enabled_style(layer):
    """Use the same effect precedence on both old and new psd-tools."""
    from psd_tools.psd.descriptor import Descriptor, Double, Integer, List, UnitFloat

    for tag in (b"lfx2", b"lmfx", b"lfxs"):
        block = layer.tagged_blocks.get_data(tag)
        if isinstance(block, Descriptor):
            break
    else:
        return False
    if not block.get(b"masterFXSwitch"):
        return False
    # Older psd-tools also counts the obsolete single style behind a list.
    replacements = {b"dropShadowMulti": b"DrSh", b"innerShadowMulti": b"IrSh",
                    b"solidFillMulti": b"SoFi", b"gradientFillMulti": b"GrFl",
                    b"frameFXMulti": b"FrFX"}
    overridden = {single for key, single in replacements.items() if isinstance(block.get(key), List)}
    styles = {b"DrSh", b"IrSh", b"OrGl", b"IrGl", b"SoFi", b"GrFl", b"patternFill",
              b"FrFX", b"ebbl", b"ChFX"}
    for key, value in block.items():
        if key in overridden:
            continue
        for item in value if isinstance(value, List) else (value,):
            if isinstance(item, Descriptor) and item.classID in styles and item.get(b"enab"):
                # A transparent gradient stop does not disable its parent effect.
                opacity = item.get(b"Opct")
                if isinstance(opacity, (Double, Integer, UnitFloat)) and opacity == 0:
                    if not isinstance(opacity, UnitFloat) or opacity.unit == b"#Prc":
                        continue
                return True
    return False


class _SampleList:
    """Lazy bounded sample collector that only materializes full `/`-joined paths up to `limit`."""
    __slots__ = ("total", "samples", "limit")

    def __init__(self, limit: int = 10):
        self.total = 0
        self.samples: list[str] = []
        self.limit = limit

    def add(self, path_stack: list[str]) -> None:
        self.total += 1
        if len(self.samples) < self.limit:
            self.samples.append("/".join(path_stack))

    def insert_preorder(self, pos: int, path_stack: list[str]) -> None:
        self.total += 1
        if pos < self.limit:
            self.samples.insert(pos, "/".join(path_stack))
            del self.samples[self.limit:]

    def __bool__(self) -> bool:
        return self.total > 0


def audit(path, expected_text=None, strict_structure=False):
    with open_regular(path) as fp:
        psd = PSDImage.open(fp)
    validate_image_data(psd)
    report = {
        "file": path,
        "audit_scope": "layer_inventory_and_min_container",
        "photoshop_reopen_required": True,
        "size_px": [psd.width, psd.height],
        "color_mode": getattr(psd.color_mode, "name", str(psd.color_mode)),
        "depth": psd.depth,
        "counts": {"layers": 0, "groups": 0, "text": 0, "smart_objects": 0, "adjustments": 0, "masked": 0},
        "top_level": [layer.name for layer in psd],
        "fail": [],
        "warn": [],
    }
    c = report["counts"]
    default_named = _SampleList(15)
    generative = _SampleList(10)
    empty = _SampleList(10)
    placeholders = _SampleList(10)
    generative_default_named = _SampleList(10)
    empty_groups = _SampleList(10)
    independent_layers = 0
    hidden_text = _SampleList(10)
    empty_text = _SampleList(10)
    unreadable_text = _SampleList(10)
    zero_bounds_text = _SampleList(10)
    off_canvas_text = _SampleList(10)
    zero_fill_text = _SampleList(10)
    clipped_text = _SampleList(10)
    styled_text = _SampleList(10)
    available_text = Counter()

    # Iterative traversal using a single borrowed path_stack so deep trees with many
    # long-named layers never allocate O(depth * N) full path strings.
    path_stack: list[str] = []
    vis_cache: dict[int, bool] = {}
    # Each frame: [iterator, depth, p_zfh, p_zfs, p_ch, active_base, is_group_frame, ind_before, empty_pos]
    stack = [[iter(psd), 0, False, False, False, None, False, 0, 0]]
    while stack:
        frame = stack[-1]
        try:
            layer = next(frame[0])
        except StopIteration:
            stack.pop()
            if frame[6]:
                if independent_layers == frame[7]:
                    empty_groups.insert_preorder(frame[8], path_stack)
                path_stack.pop()
            continue

        d, p_zfh, p_zfs, p_ch, active_base = frame[1], frame[2], frame[3], frame[4], frame[5]
        is_clipped = is_layer_clipped(layer)
        if not is_clipped:
            active_base = layer
            frame[5] = active_base
        zero_fill = getattr(layer, "fill_opacity", 255) == 0
        styled = zero_fill and has_enabled_style(layer)
        eff_zero_fill_hidden = p_zfh or (zero_fill and not styled)
        eff_zero_fill_styled = p_zfs or styled
        eff_clipped_hidden = p_ch or (is_clipped and clipping_base_unusable(active_base, vis_cache))

        path_stack.append(layer.name)
        is_grp = layer.is_group()
        if is_grp:
            if d + 1 > MAX_GROUP_DEPTH:
                raise ValueError(f"PSD 图层组嵌套过深（超过 {MAX_GROUP_DEPTH} 层）")
            c["groups"] += 1
        else:
            c["layers"] += 1

        kind = layer.kind
        nonempty = kind not in ("pixel", "type") or (layer.width > 0 and layer.height > 0)
        if kind == "type":
            c["text"] += 1
            try:
                text = layer.text
            except Exception:
                text = None
            nonempty = nonempty and isinstance(text, str) and bool(text.strip())
            if not isinstance(text, str):
                unreadable_text.add(path_stack)
            else:
                lines = list(text_lines(text))
                if PLACEHOLDER_RE.search(text):
                    placeholders.add(path_stack)
                if not lines:
                    empty_text.add(path_stack)
                elif not layer.is_visible() or has_zero_opacity(layer):
                    hidden_text.add(path_stack)
                elif eff_zero_fill_hidden:
                    zero_fill_text.add(path_stack)
                elif eff_clipped_hidden:
                    clipped_text.add(path_stack)
                elif layer.width <= 0 or layer.height <= 0:
                    zero_bounds_text.add(path_stack)
                elif layer.right <= 0 or layer.bottom <= 0 or layer.left >= psd.width or layer.top >= psd.height:
                    off_canvas_text.add(path_stack)
                else:
                    if eff_zero_fill_styled:
                        styled_text.add(path_stack)
                    available_text.update(lines)
        elif kind == "smartobject":
            c["smart_objects"] += 1
        elif not is_grp and kind not in ("pixel", "shape"):
            c["adjustments"] += 1
        if layer.has_mask():
            c["masked"] += 1
        if not is_grp and nonempty:
            independent_layers += 1
        if DEFAULT_NAME_RE.search(layer.name.strip()):
            default_named.add(path_stack)
        if GENERATIVE_DEFAULT_NAME_RE.fullmatch(layer.name.strip()):
            generative_default_named.add(path_stack)
        elif GENERATIVE_RE.search(layer.name):
            generative.add(path_stack)
        if kind == "pixel" and (layer.width <= 0 or layer.height <= 0):
            empty.add(path_stack)

        if is_grp:
            stack.append([
                iter(layer),
                d + 1,
                eff_zero_fill_hidden,
                eff_zero_fill_styled,
                eff_clipped_hidden,
                None,
                True,
                independent_layers,
                len(empty_groups.samples),
            ])
        else:
            path_stack.pop()

    only_background = c["layers"] <= 1 and c["groups"] == 0
    if only_background:
        report["fail"].append("PSD 是拼合的（只有一个图层）：必须交付分层 PSD")
    if independent_layers < 2:
        report["fail"].append("独立图层不足：至少需要两个非空的独立图层")
    meaningful_groups = c["groups"] - empty_groups.total
    if not meaningful_groups:
        report["fail"].append("没有真实图层组：必须按内容组织分组")
    if empty_groups:
        report["warn"].append(f"空图层组 {empty_groups.total} 个，未计入有效分组：{empty_groups.samples}")
    structure_checks = report["fail"] if strict_structure else report["warn"]
    if independent_layers < MIN_LAYERS:
        structure_checks.append(f"图层数量偏少（{independent_layers} < {MIN_LAYERS}），请核对内容分层")
    if meaningful_groups < MIN_GROUPS:
        structure_checks.append(f"图层组数量偏少（{meaningful_groups} < {MIN_GROUPS}），请核对内容分组")
    if c["text"] == 0:
        report["fail"].append("没有可编辑文字图层：文字被栅格化或做成了位图")
    elif not available_text:
        report["fail"].append("没有可用于覆盖核对的可编辑文字：文字为空、无法读取、已隐藏、透明度为零、空边界或在画布外")
    if expected_text is None:
        report["warn"].append("未提供应编辑文字清单，文字覆盖未核对，请在 Photoshop 重开终稿逐项检查")
    elif not expected_text:
        report["fail"].append("应编辑文字清单为空")
    else:
        missing = expected_text - available_text
        if missing:
            details = "，".join(f"{label!r} 缺 {count} 处" for label, count in missing.items())
            report["fail"].append(f"应编辑文字未在可用文字图层中找到：{details}")
    if hidden_text:
        report["warn"].append(f"文字图层或上级组已隐藏或透明度为零 {hidden_text.total} 处：{hidden_text.samples}")
    if zero_fill_text:
        report["warn"].append(f"文字填充为零且无可见效果 {zero_fill_text.total} 处，未计入覆盖核对：{zero_fill_text.samples}")
    if clipped_text:
        report["warn"].append(f"文字图层被裁切到隐藏、零透明度或空底图 {clipped_text.total} 处，未计入覆盖核对：{clipped_text.samples}")
    if styled_text:
        report["warn"].append(f"文字填充为零但含图层效果，请在 Photoshop 核实可见性 {styled_text.total} 处：{styled_text.samples}")
    if zero_bounds_text:
        report["warn"].append(f"空边界文字图层 {zero_bounds_text.total} 处，未计入覆盖核对，待在 Photoshop 复核：{zero_bounds_text.samples}")
    if off_canvas_text:
        report["warn"].append(f"画布外文字图层 {off_canvas_text.total} 处，未计入覆盖核对，待在 Photoshop 复核：{off_canvas_text.samples}")
    if empty_text:
        report["warn"].append(f"空文字图层 {empty_text.total} 处：{empty_text.samples}")
    if unreadable_text:
        report["warn"].append(f"无法读取的文字图层 {unreadable_text.total} 处：{unreadable_text.samples}")
    if generative_default_named:
        report["fail"].append(f"残留生成式软件默认命名图层 {generative_default_named.total} 个，请按内容重命名：{generative_default_named.samples}")
    if generative:
        report["warn"].append(f"图层名称含生成式相关关键词 {generative.total} 个，请核实名称是否恰当：{generative.samples}")
    if placeholders:
        report["fail"].append(f"占位文字 {placeholders.total} 处：{placeholders.samples}")
    if default_named:
        report["warn"].append(f"默认命名图层 {default_named.total} 个，请按内容重命名：{default_named.samples}")
    if empty:
        report["warn"].append(f"空图层 {empty.total} 个，请删除：{empty.samples}")
    if c["smart_objects"] == 0:
        report["warn"].append("没有智能对象：图片建议以智能对象置入")
    if c["adjustments"] == 0 and c["masked"] == 0:
        report["warn"].append("没有调整图层或蒙版：调色/裁切可能是破坏性的")
    if not any(re.search(r"参考线|网格|guide|grid", n, re.IGNORECASE) for n in report["top_level"]):
        report["warn"].append("没有「参考线与网格」组：建议保留排版骨架")
    return report


def main():
    psd_mocked = PSDImage is not None and type(getattr(PSDImage, "open", None)).__module__ == "unittest.mock"
    if not psd_mocked:
        dispatched = _dispatch_ac_tools(sys.argv[1:])
        if dispatched is not None:
            return dispatched
    if PSDImage is None:
        sys.stderr.write("psd-tools is required: pip install -r requirements-psd-audit.txt (or uv run --with psd-tools ...)\n")
        return 2
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("psd")
    ap.add_argument("--json", action="store_true", help="print machine-readable JSON")
    ap.add_argument("--expected-text", metavar="FILE", help="UTF-8 checklist with one entry per line, including repeats")
    ap.add_argument("--strict-structure", action="store_true", help="require at least 3 groups and 8 non-group layers")
    args = ap.parse_args()
    expected_text = None
    if args.expected_text is not None:
        try:
            with open_regular(args.expected_text) as handle:
                expected_text = Counter(text_lines(handle.read().decode("utf-8-sig")))
        except (OSError, UnicodeError) as e:
            sys.stderr.write(f"无法读取应编辑文字清单：{e}\n")
            return 2
    try:
        r = audit(args.psd, expected_text, args.strict_structure)
    except Exception as e:
        sys.stderr.write(f"无法读取 PSD：{e}\n")
        return 2
    if args.json:
        print(json.dumps(r, ensure_ascii=False, indent=2))
    else:
        print(f"文件：{r['file']}")
        print(f"尺寸：{r['size_px'][0]}×{r['size_px'][1]} px  模式：{r['color_mode']}  位深：{r['depth']}")
        print("统计：" + "  ".join(f"{k}={v}" for k, v in r["counts"].items()))
        print("顶层：" + " | ".join(r["top_level"]))
        print(f"范围：{r['audit_scope']}（仅核对图层/文字清单与基础容器完整性，终稿交付前仍须在 Photoshop 重开确认）")
        for m in r["fail"]:
            print(f"FAIL  {m}")
        for m in r["warn"]:
            print(f"WARN  {m}")
        print("结果：" + ("FAIL" if r["fail"] else "PASS"))
    return 1 if r["fail"] else 0


if __name__ == "__main__":
    sys.exit(main())
