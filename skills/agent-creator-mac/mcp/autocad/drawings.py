"""File-level CAD operations via ezdxf with timeout isolation, caching, and atomic saves.

No AutoCAD, no license, no Windows - this is drawing *file* manipulation.
Reads/writes DXF natively. DWG can be converted seamlessly via `autocad_convert`.

Key upgrades over upstream:
  - Warm persistent worker subprocess (`run_isolated` / `summary_isolated`)
    with real timeout enforcement (runaway code can never wedge the MCP server)
    and read-only document caching keyed by path, identity, timestamps and size.
  - Atomic DXF writes (temp file in destination dir + `os.replace`) so a failed
    save never corrupts an existing drawing.
  - Rich `summary()` covering PaperSpace layouts, viewports, layer states
    (color/lineweight/linetype/on/frozen/locked), XREF blocks, proxy entity
    count (`ACAD_PROXY_ENTITY`), human-readable units, and optional `doc.audit()`.

Self-check:  python3 drawings.py
"""
from __future__ import annotations

import atexit
from collections import Counter
import contextlib
import hashlib
import io
import json
import logging
import math
import os
import re
import select
import signal
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from pathlib import Path

import ezdxf

# ezdxf attaches a stdout handler and narrates dictionaries while setting up a
# new document. The MCP server speaks JSON-RPC over stdout, so silence chatter.
logging.getLogger("ezdxf").setLevel(logging.WARNING)

DEFAULT_VERSION = "R2010"  # AC1024 - AutoCAD 2010's native format
VERSIONS = ("R12", "R2000", "R2004", "R2007", "R2010", "R2013", "R2018")

UNIT_NAMES = {
    0: "Unitless",
    1: "Inches",
    2: "Feet",
    3: "Miles",
    4: "Millimeters",
    5: "Centimeters",
    6: "Meters",
    7: "Kilometers",
    8: "Microinches",
    9: "Mils",
    10: "Yards",
    11: "Angstroms",
    12: "Nanometers",
    13: "Microns",
    14: "Decimeters",
    15: "Decameters",
    16: "Hectometers",
    17: "Gigameters",
    18: "Astronomical units",
    19: "Light years",
    20: "Parsecs",
}


class DrawingError(RuntimeError):
    pass


# In-process read-only cache used inside the warm worker subprocess
_RO_CACHE_KEY: tuple | None = None
_RO_CACHE_DOC = None


def _file_sig(path: str) -> tuple:
    p = Path(path).expanduser().resolve()
    st = p.stat()
    return (str(p), st.st_dev, st.st_ino, st.st_ctime_ns, st.st_mtime_ns, st.st_size)


def _open(path: str, dxfversion: str, *, allow_cache: bool = False):
    global _RO_CACHE_KEY, _RO_CACHE_DOC
    if not path:
        version = dxfversion.strip().upper()
        if version not in VERSIONS:
            raise DrawingError(
                f"unsupported dxfversion {dxfversion!r} - use one of: "
                f"{', '.join(VERSIONS)}"
            )
        return ezdxf.new(version, setup=True)
    path = os.path.expanduser(path)
    if not Path(path).is_file():
        raise DrawingError(f"Expected an existing regular file: {path}")
    if path.lower().endswith(".dwg"):
        raise DrawingError(
            "ezdxf cannot read DWG directly. Use `autocad_convert` (DWG -> DXF) "
            "or `autocad_run_lisp` / `autocad_live_*` to work directly with DWG."
        )
    if allow_cache:
        try:
            sig = _file_sig(path)
            if _RO_CACHE_KEY == sig and _RO_CACHE_DOC is not None:
                return _RO_CACHE_DOC
        except OSError:
            pass
    try:
        doc = ezdxf.readfile(path)
    except IOError as e:
        raise DrawingError(f"cannot read {path}: {e}") from e
    except ezdxf.DXFStructureError as e:
        raise DrawingError(f"{path} is not a valid DXF: {e}") from e
    if allow_cache:
        try:
            _RO_CACHE_KEY = _file_sig(path)
            _RO_CACHE_DOC = doc
        except OSError:
            pass
    return doc


def _resolve_output_parent(parent: Path) -> Path:
    import stat as _stat

    def _walk(base: Path, target: Path, links: list[int]) -> Path:
        parts = target.parts
        for idx, part in enumerate(parts):
            if idx == 0 and part in ("/", os.sep):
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
                    raise DrawingError(f"Invalid destination parent '{base}': {exc}") from exc
                if _stat.S_ISLNK(st.st_mode):
                    try:
                        mst = os.stat(base)
                    except OSError as exc:
                        raise DrawingError(f"Cannot traverse symlink '{base}': {exc}") from exc
                    if not _stat.S_ISDIR(mst.st_mode):
                        raise DrawingError(f"Not a directory: '{base}'")
                    try:
                        canon = base.resolve(strict=True)
                        os.lstat(canon / "..")
                    except OSError as exc:
                        raise DrawingError(f"Cannot traverse '{base}': {exc}") from exc
                    base = canon.parent
                elif not _stat.S_ISDIR(st.st_mode):
                    raise DrawingError(f"Not a directory: '{base}'")
                else:
                    try:
                        os.lstat(base / "..")
                    except OSError as exc:
                        raise DrawingError(f"Cannot traverse '{base}': {exc}") from exc
                    base = base.parent
                continue
            try:
                st = os.lstat(base)
            except FileNotFoundError:
                st = None
            except OSError as exc:
                raise DrawingError(f"Invalid destination parent '{base}': {exc}") from exc
            if st is not None:
                if _stat.S_ISLNK(st.st_mode):
                    try:
                        mst = os.stat(base)
                    except OSError as exc:
                        raise DrawingError(f"Cannot traverse symlink '{base}': {exc}") from exc
                    if not _stat.S_ISDIR(mst.st_mode):
                        raise DrawingError(f"Not a directory: '{base}'")
                elif not _stat.S_ISDIR(st.st_mode):
                    raise DrawingError(f"Not a directory: '{base}'")
            base = base / part
            try:
                st2 = os.lstat(base)
            except FileNotFoundError:
                continue
            except OSError as exc:
                raise DrawingError(f"Invalid destination parent '{base}': {exc}") from exc
            if _stat.S_ISLNK(st2.st_mode):
                if links[0] <= 0:
                    raise DrawingError(f"Too many symlink levels in '{parent}'")
                try:
                    os.stat(base)
                except OSError as exc:
                    raise DrawingError(f"Cannot traverse symlink '{base}': {exc}") from exc
                links[0] -= 1
                base = _walk(base.parent, Path(os.readlink(base)), links)
            else:
                try:
                    base = base.resolve(strict=True)
                except OSError:
                    pass
        return base

    resolved = _walk(Path.cwd().resolve(), parent.expanduser(), [40])
    try:
        st_final = os.lstat(resolved)
    except FileNotFoundError:
        return resolved
    if _stat.S_ISLNK(st_final.st_mode):
        try:
            mst = os.stat(resolved)
        except OSError as exc:
            raise DrawingError(f"Cannot traverse symlink '{resolved}': {exc}") from exc
        if not _stat.S_ISDIR(mst.st_mode):
            raise DrawingError(f"Not a directory: '{resolved}'")
        return resolved.resolve(strict=True)
    if not _stat.S_ISDIR(st_final.st_mode):
        raise DrawingError(f"Not a directory: '{resolved}'")
    return resolved


def _atomic_save_dxf(doc, save_as: str, source: str = "") -> str:
    """Save DXF atomically via temp file in destination directory."""
    global _RO_CACHE_KEY, _RO_CACHE_DOC
    raw = str(save_as)
    if not raw or raw.endswith(("/", os.sep, "/.", "/..")) or raw in (".", ".."):
        raise DrawingError("Expected a .dxf destination, not a directory")
    requested = Path(save_as).expanduser()
    parent = _resolve_output_parent(requested.parent if str(requested.parent) else Path("."))
    dst = parent / requested.name
    if dst.suffix.lower() != ".dxf" or dst.is_dir():
        raise DrawingError("Expected a .dxf destination, not a directory")
    # Explicit in-place saves remain supported. Never follow an alias onto the source
    # (including leaf symlinks, hardlinks, APFS case, parent dir symlinks, or missing/..).
    if source and dst.exists():
        src = Path(source).expanduser().resolve()
        raw_dst_abs = os.path.abspath(os.path.expanduser(save_as))
        raw_src_abs = os.path.abspath(os.path.expanduser(source))
        has_dotdot = ".." in requested.parts
        if dst.samefile(src) and (dst != src or has_dotdot or raw_dst_abs != raw_src_abs):
            raise DrawingError("Destination aliases the input file")
    dst.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dst.parent, prefix=".cadmcp-") as staging:
        tmp = Path(staging) / dst.name
        doc.saveas(str(tmp))
        os.replace(tmp, dst)
    # Invalidate cache if we just overwrote the cached file
    if _RO_CACHE_KEY and _RO_CACHE_KEY[0] == str(dst):
        _RO_CACHE_KEY = None
        _RO_CACHE_DOC = None
    return str(dst)


def blank_dxf_bytes(dxfversion: str = DEFAULT_VERSION) -> bytes:
    """A blank drawing as ASCII DXF bytes."""
    sink = io.StringIO()
    ezdxf.new(dxfversion, setup=True).write(sink)
    return sink.getvalue().encode("utf-8")


def run(code: str, path: str = "", save_as: str = "",
        dxfversion: str = DEFAULT_VERSION) -> dict:
    """Execute Python against a drawing in the current process.

    Pre-bound names:
        doc          ezdxf Drawing (opened from `path`, or new if empty)
        msp          doc.modelspace()
        ezdxf        the module itself
        emit(*args)  collect a result, returned in "emitted"
    """
    # Only use cache when purely reading and code does not save (if user code
    # mutates doc in-memory without save_as, we still want clean isolation, so
    # never share mutable doc across arbitrary exec calls).
    doc = _open(path, dxfversion, allow_cache=False)
    msp = doc.modelspace()
    emitted: list[str] = []

    def emit(*args):
        emitted.append(" ".join(str(a) for a in args))

    scope = {
        "doc": doc,
        "msp": msp,
        "ezdxf": ezdxf,
        "emit": emit,
        "DEFAULT_VERSION": dxfversion,
    }

    stdout = io.StringIO()
    error = None
    try:
        with contextlib.redirect_stdout(stdout):
            exec(compile(code, "<drawing>", "exec"), scope)
    except Exception:
        error = traceback.format_exc(limit=6)

    out_text = stdout.getvalue()[-8000:]
    if error is None:
        # Ensure reply payload is UTF-8 serializable before committing disk writes.
        try:
            json.dumps({"emitted": emitted, "stdout": out_text}, ensure_ascii=False).encode("utf-8")
        except UnicodeEncodeError as exc:
            error = f"UnicodeEncodeError: {exc}"

    saved = None
    if save_as and error is None:
        try:
            saved = _atomic_save_dxf(doc, save_as, path)
        except Exception as e:
            error = f"save failed: {e}"

    return {
        "ok": error is None,
        "emitted": emitted if error is None else [],
        "stdout": out_text if error is None else out_text.encode("utf-8", "replace").decode("utf-8"),
        "error": error,
        "saved": saved,
    }


def summary(
    path: str,
    include_layouts: bool = True,
    include_layers_detail: bool = True,
    include_audit: bool = False,
    compute_extents: bool = True,
) -> dict:
    """Structural overview of a DXF drawing including layouts, layers, XREFs, and proxy entities."""
    # Audit can mutate in-memory repairs, so never reuse cached doc when auditing
    doc = _open(path, "", allow_cache=not include_audit)
    msp = doc.modelspace()

    counts: dict[str, int] = {}
    proxy_count = 0
    for e in msp:
        t = e.dxftype()
        counts[t] = counts.get(t, 0) + 1
        if t == "ACAD_PROXY_ENTITY":
            proxy_count += 1

    units_code = int(doc.header.get("$INSUNITS", 0))
    layer_names = sorted(l.dxf.name for l in doc.layers)

    blocks: list[str] = []
    xrefs: list[dict] = []
    for b in doc.blocks:
        if b.name.startswith("*"):
            continue
        is_xref = bool(getattr(b, "is_xref", False) or (b.block.dxf.flags & 4))
        if is_xref:
            xrefs.append({
                "name": b.name,
                "path": getattr(b.block.dxf, "xref_path", "") or "",
                "is_overlay": bool(b.block.dxf.flags & 8),
            })
        else:
            blocks.append(b.name)

    out: dict = {
        "ok": True,
        "file": path,
        "dxfversion": doc.dxfversion,
        "units": units_code,
        "units_name": UNIT_NAMES.get(units_code, f"Unknown({units_code})"),
        "layers": layer_names,
        "entity_counts": dict(sorted(counts.items(), key=lambda kv: -kv[1])),
        "total_entities": sum(counts.values()),
        "blocks": sorted(blocks),
        "xrefs": sorted(xrefs, key=lambda x: x["name"]),
    }

    if include_layers_detail:
        details = []
        for l in sorted(doc.layers, key=lambda x: x.dxf.name):
            lw = getattr(l.dxf, "lineweight", -3)
            details.append({
                "name": l.dxf.name,
                "color": l.color,
                "linetype": l.dxf.linetype,
                "lineweight_mm": round(lw / 100.0, 2) if lw >= 0 else None,
                "on": bool(l.is_on()),
                "frozen": bool(l.is_frozen()),
                "locked": bool(l.is_locked()),
                "plot": bool(getattr(l.dxf, "plot", 1)),
            })
        out["layers_detail"] = details

    if include_layouts:
        layouts_info = []
        for layout in doc.layouts:
            if layout.name.casefold() == "model":
                continue
            l_counts: dict[str, int] = {}
            vp_count = 0
            for e in layout:
                t = e.dxftype()
                l_counts[t] = l_counts.get(t, 0) + 1
                if t == "VIEWPORT":
                    vp_count += 1
                if t == "ACAD_PROXY_ENTITY":
                    proxy_count += 1
            paper_size = None
            try:
                w = float(layout.dxf.paper_width)
                h = float(layout.dxf.paper_height)
                if w > 0 and h > 0:
                    paper_size = [round(w, 1), round(h, 1)]
            except Exception:
                pass
            layouts_info.append({
                "name": layout.name,
                "entity_count": sum(l_counts.values()),
                "viewport_count": max(0, vp_count - 1) if vp_count > 0 else 0,
                "entity_counts": dict(sorted(l_counts.items(), key=lambda kv: -kv[1])),
                "paper_size": paper_size,
            })
        out["layouts"] = layouts_info

    out["proxy_entity_count"] = proxy_count
    if proxy_count > 0:
        out["proxy_warning"] = (
            f"Found {proxy_count} ACAD_PROXY_ENTITY objects (e.g. Tianzheng/custom objects). "
            "ezdxf cannot explode or read their semantic geometry; inspect via AutoCAD."
        )

    if compute_extents:
        try:
            from ezdxf import bbox
            ext = bbox.extents(msp)
            corners = [ext.extmin[0], ext.extmin[1], ext.extmax[0], ext.extmax[1]]
            if ext.has_data and all(math.isfinite(v) for v in corners):
                out["extents"] = {
                    "min": [round(ext.extmin[0], 3), round(ext.extmin[1], 3)],
                    "max": [round(ext.extmax[0], 3), round(ext.extmax[1], 3)],
                }
            else:
                out["extents"] = None
        except Exception as e:
            out["extents"] = None
            out["extents_error"] = f"{type(e).__name__}: {e}"
    else:
        out["extents"] = None

    if include_audit:
        auditor = doc.audit()
        out["audit"] = {
            "has_errors": auditor.has_errors,
            "error_count": len(auditor.errors),
            "fix_count": len(auditor.fixes),
            "error_samples": [str(e) for e in auditor.errors[:10]],
            "fix_samples": [str(f) for f in auditor.fixes[:10]],
        }

    return out


# ---------------------------------------------------------------------------
# Warm isolated worker subprocess for timeout-safe MCP calls
# ---------------------------------------------------------------------------

class _DrawingWorker:
    """Persistent child Python worker so timeouts kill runaway code cleanly
    without wedging the MCP server, while preserving read-only DXF cache."""

    def __init__(self):
        self._lock = threading.Lock()
        self._proc: subprocess.Popen | None = None
        self._session_owner: int | None = None

    def _ensure_started(self):
        if self._proc is not None and self._proc.poll() is None:
            return
        if self._proc is not None:
            self._kill()
        self._proc = subprocess.Popen(
            [sys.executable, str(Path(__file__).resolve()), "--worker"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
            start_new_session=os.name == "posix",
        )
        self._session_owner = os.getpid()

    def _kill(self):
        proc, self._proc = self._proc, None
        owner, self._session_owner = self._session_owner, None
        if proc is None or (owner is not None and owner != os.getpid()):
            return
        # Signal only our own session, before wait/poll can free the leader's
        # PID for reuse. Helpers which detach from this group are out of scope.
        if proc.returncode is None:
            try:
                if os.name == "posix" and owner is not None and proc.pid > 1 and proc.pid != os.getpgrp():
                    os.killpg(proc.pid, signal.SIGKILL)
                else:
                    proc.kill()
            except OSError:
                with contextlib.suppress(OSError):
                    proc.kill()
            with contextlib.suppress(OSError, subprocess.TimeoutExpired):
                proc.wait(timeout=2)
        for stream in (proc.stdin, proc.stdout, proc.stderr):
            if stream is not None:
                try:
                    stream.close()
                except Exception:
                    pass

    def call(self, op: str, kwargs: dict, timeout: float = 60.0) -> dict:
        if isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or not 0 < timeout <= 3600:
            return {"ok": False, "error": "Invalid worker timeout: expected 0 < seconds <= 3600"}
        with self._lock:
            previous = self._proc
            try:
                self._ensure_started()
            except OSError as exc:
                return {"ok": False, "error": f"Could not start drawing worker: {exc}"}
            assert self._proc is not None and self._proc.stdin and self._proc.stdout and self._proc.stderr
            payload = (json.dumps({"op": op, "kwargs": kwargs}, ensure_ascii=False) + "\n").encode("utf-8")
            deadline = time.monotonic() + timeout
            # Drain raw bytes alongside stdin/stdout under the same lock and
            # deadline. A caller may write binary or newline-free diagnostics.
            err_fd = self._proc.stderr.fileno()
            os.set_blocking(err_fd, False)
            err_fds = [err_fd]
            tail = bytearray()

            def read_log():
                try:
                    chunk = os.read(err_fd, 65536)
                except BlockingIOError:
                    return False
                if not chunk:
                    err_fds.clear()
                    return False
                tail.extend(chunk)
                del tail[:-2000]
                return True

            # A reply can arrive before all logs from that command are read.
            if previous is self._proc:
                while time.monotonic() < deadline and read_log():
                    pass
                tail.clear()

            # Large scripts can fill a stalled worker's pipe before it ever
            # reads the newline. Include dispatch in the same timeout.
            fd = self._proc.stdin.fileno()
            pending = memoryview(payload)
            try:
                os.set_blocking(fd, False)
                while pending:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        raise TimeoutError(f"drawing_{op} timed out writing to worker")
                    readable, writable, _ = select.select(err_fds, [fd], [], remaining)
                    if readable:
                        read_log()
                    if not writable:
                        continue
                    try:
                        sent = os.write(fd, pending)
                    except BlockingIOError:
                        continue
                    if not sent:
                        raise BrokenPipeError("drawing worker closed its input")
                    pending = pending[sent:]
            except OSError as exc:
                self._kill()
                return {"ok": False, "error": f"{exc}. Check output before retrying."}

            fd = self._proc.stdout.fileno()
            buf = bytearray()
            while True:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    self._kill()
                    return {
                        "ok": False,
                        "error": f"drawing_{op} timed out after {timeout}s. Check output before retrying. Detached processes may continue.",
                    }
                rlist, _, _ = select.select([fd, *err_fds], [], [], min(remaining, 0.5))
                if err_fd in rlist:
                    read_log()
                if fd not in rlist:
                    continue
                chunk = os.read(fd, 65536)
                if not chunk:
                    break
                buf.extend(chunk)
                nl = buf.find(b"\n")
                if nl != -1:
                    line = bytes(buf[:nl]).decode("utf-8", "replace")
                    try:
                        parsed = json.loads(line)
                    except json.JSONDecodeError as exc:
                        self._kill()
                        return {"ok": False, "error": f"Malformed worker reply: {exc}"}
                    if not isinstance(parsed, dict):
                        self._kill()
                        return {"ok": False, "error": "Malformed worker reply: expected JSON object"}
                    return parsed

            # Give stderr a short grace window to flush any crash traceback before killing the group.
            drain_until = min(deadline, time.monotonic() + 0.15)
            while err_fds:
                wait = drain_until - time.monotonic()
                if wait <= 0:
                    break
                rlist, _, _ = select.select(err_fds, [], [], wait)
                if not rlist:
                    break
                while read_log():
                    pass
            err_tail = tail.decode("utf-8", "replace")
            self._kill()
            return {"ok": False, "error": f"drawing worker exited unexpectedly: {err_tail.strip()}"}


_WORKER = _DrawingWorker()
atexit.register(_WORKER._kill)


def run_isolated(code: str, path: str = "", save_as: str = "",
                 dxfversion: str = DEFAULT_VERSION, timeout: int = 60) -> dict:
    return _WORKER.call(
        "run",
        {"code": code, "path": path, "save_as": save_as, "dxfversion": dxfversion},
        timeout=timeout,
    )


def summary_isolated(
    path: str,
    include_layouts: bool = True,
    include_layers_detail: bool = True,
    include_audit: bool = False,
    compute_extents: bool = True,
    timeout: int = 60,
) -> dict:
    return _WORKER.call(
        "summary",
        {
            "path": path,
            "include_layouts": include_layouts,
            "include_layers_detail": include_layers_detail,
            "include_audit": include_audit,
            "compute_extents": compute_extents,
        },
        timeout=timeout,
    )


# R12/R2000 can encode adjacent Chinese characters with lowercase hex.
# ezdxf 1.4.2 on Python 3.9 only recognizes uppercase hex when splitting.
_DXF_UNICODE = re.compile(r"\\U\+([0-9A-Fa-f]{4})")


def decode_dxf_unicode(value: str) -> str:
    def decode(match):
        cp = int(match[1], 16)
        return match[0] if 0xD800 <= cp <= 0xDFFF else chr(cp)

    return _DXF_UNICODE.sub(decode, value)


def _patterned_strokes(doc):
    """Find strokes that use a pattern in at least one placed instance."""
    def key(name):
        return decode_dxf_unicode(name).casefold()

    patterns = {key(lt.dxf.name) for lt in doc.linetypes
                if lt.pattern_tags.is_complex_type() or lt.simplified_line_pattern()}
    if not patterns:
        return set()
    layers = {key(layer.dxf.name) for layer in doc.layers if key(layer.dxf.linetype) in patterns}
    # Only two inherited bits affect the result: the effective layer's
    # pattern and the INSERT's own pattern. Visit each definition at most
    # four times, even with cycles, arrays or many instances on many layers.
    pending = [(layout, "0" in layers, False) for layout in doc.layouts]
    seen = set()
    strokes = set()
    while pending:
        space, parent_layer, parent_type = pending.pop()
        for e in space:
            kind = e.dxftype()
            if kind not in {"LINE", "ARC", "CIRCLE", "POLYLINE", "LWPOLYLINE",
                            "ELLIPSE", "SPLINE", "3DFACE", "SOLID", "TRACE",
                            "INSERT", "DIMENSION"}:
                continue
            layer = key(e.dxf.layer)
            by_layer = parent_layer if layer == "0" else layer in layers
            ltype = key(e.dxf.linetype)
            if ltype == "bylayer":
                patterned = by_layer
            elif ltype == "byblock":
                patterned = parent_type
            else:
                patterned = ltype in patterns
            if kind in {"INSERT", "DIMENSION"}:
                name = e.dxf.name if kind == "INSERT" else e.dxf.get("geometry", "")
                child = doc.blocks.get(name)
                state = (child, by_layer, patterned)
                if child is not None and state not in seen:
                    seen.add(state)
                    pending.append(state)
            elif patterned:
                strokes.add(e)
    return strokes


def _retarget_inventory(doc):
    """Independent, per-layout and block inventory of serialized entities."""
    # Pre-2007 DXF may represent the same Chinese name with Unicode escapes.
    layouts = {decode_dxf_unicode(layout.name): dict(Counter(e.dxftype() for e in layout))
               for layout in doc.layouts}
    blocks = {decode_dxf_unicode(b.name): dict(Counter(e.dxftype() for e in b))
              for b in doc.blocks if not b.is_any_layout and len(b)}
    # Compare effective defaults, since an older writer may omit a default
    # tag or assign new handles (R12) without changing the appearance.
    appearance = Counter()
    layer_true_colors = {decode_dxf_unicode(layer.dxf.name): layer.dxf.true_color for layer in doc.layers
                         if layer.dxf.hasattr("true_color")}
    layer_appearance = {decode_dxf_unicode(layer.dxf.name): (
        layer.dxf.color, layer.dxf.lineweight, layer.dxf.plot, layer.transparency
    ) for layer in doc.layers}
    # R12 drops entity linetype scale and cannot define complex linetypes.
    patterned = _patterned_strokes(doc)
    gradients = Counter()
    background_masks = Counter()
    multiline_attributes = {}
    viewports = {}

    def _vp_vec(val, n):
        if val is None:
            return None
        return tuple(round(float(x), 6) for x in tuple(val)[:n])

    for layout in doc.layouts:
        if layout.is_modelspace:
            continue
        vp_counts = Counter()
        for e in layout:
            if e.dxftype() != "VIEWPORT" or e.dxf.get("id", 0) == 1:
                continue
            vh = e.dxf.get("view_height", None)
            vta = e.dxf.get("view_twist_angle", None)
            frz = tuple(sorted(decode_dxf_unicode(n) for n in getattr(e, "frozen_layers", [])))
            sig = (
                _vp_vec(e.dxf.get("view_center_point", None), 2),
                _vp_vec(e.dxf.get("view_target_point", None), 3),
                _vp_vec(e.dxf.get("view_direction_vector", None), 3),
                round(float(vh), 6) if vh is not None else None,
                round(float(vta), 6) if vta is not None else None,
                e.dxf.get("flags", None),
                bool(e.dxf.get("clipping_boundary_handle", None)),
                frz,
            )
            vp_counts[str(sig)] += 1
        if vp_counts:
            viewports[decode_dxf_unicode(layout.name)] = dict(vp_counts)

    def inspect_entity(e):
        # Both attribute definitions and their instances can contain embedded
        # MTEXT. Older formats keep only the single-line fallback.
        if e.dxftype() in ("ATTDEF", "ATTRIB") and e.has_embedded_mtext_entity:
            data = e.virtual_mtext_entity().text.encode("utf-8")
            multiline_attributes[e.dxf.handle] = hashlib.sha256(data).hexdigest()
        attrs = e.dxfattribs()
        pattern_scale = attrs.get("ltscale", 1.0) if e in patterned else None
        style = (attrs.get("color", 256), attrs.get("lineweight", -1),
                 attrs.get("true_color"), attrs.get("transparency"),
                 decode_dxf_unicode(attrs.get("color_name", "")),
                 attrs.get("invisible", 0), pattern_scale)
        if style != (256, -1, None, None, "", 0, None):
            appearance[str((e.dxftype(), *style))] += 1
        # Group 450 value 0 marks an ordinary solid, not a gradient.
        if e.dxftype() == "HATCH" and e.gradient and e.gradient.kind:
            g = e.gradient
            gradients[str((g.name, g.number_of_colors, tuple(g.color1), tuple(g.color2),
                           g.aci1, g.aci2, g.one_color, round(g.rotation, 10),
                           g.centered, g.tint))] += 1
        if e.dxftype() == "MTEXT" and attrs.get("bg_fill"):
            mask = (attrs["bg_fill"], attrs.get("box_fill_scale", 1.5),
                    attrs.get("bg_fill_color"), attrs.get("bg_fill_true_color"),
                    decode_dxf_unicode(attrs.get("bg_fill_color_name", "")),
                    attrs.get("bg_fill_transparency"))
            background_masks[str(mask)] += 1

    for block in doc.blocks:
        for e in block:
            inspect_entity(e)
            # Linked entities are not visited by layout/block iteration.
            if e.dxftype() == "INSERT":
                for attr in e.attribs:
                    inspect_entity(attr)
            elif e.dxftype() == "POLYLINE":
                for vertex in e.vertices:
                    inspect_entity(vertex)
    return {"insunits": doc.units, "layouts": sorted(layouts), "appearance": dict(appearance),
            "layer_true_colors": layer_true_colors, "multiline_attributes": multiline_attributes,
            "layer_appearance": layer_appearance, "gradients": dict(gradients),
            "background_masks": dict(background_masks), "viewports": viewports,
            "total_entities": sum(sum(group.values()) for group in layouts.values()),
            "model_entities": len(doc.modelspace()), "by_layout": layouts, "by_block": blocks}


def _retarget(path: str, save_as: str, version: str, verify: bool):
    """Only write a private staging file. The caller publishes it after validation."""
    if version not in VERSIONS:
        raise DrawingError(f"Unsupported DXF version: {version}")
    doc = _open(path, DEFAULT_VERSION)
    source = _retarget_inventory(doc) if verify else None
    doc.dxfversion = version
    expected_version = doc.dxfversion
    staged = _atomic_save_dxf(doc, save_as, path)
    actual = _open(staged, DEFAULT_VERSION)
    if actual.dxfversion != expected_version:
        raise DrawingError(f"DXF version mismatch: expected {expected_version}, got {actual.dxfversion}")
    if not verify:
        return {"ok": True}
    output = _retarget_inventory(actual)
    diffs = [k for k in source if source[k] != output[k]]
    result = {"ok": not diffs, "verification": {
        "source": source, "output": output, "diffs": diffs}}
    if diffs:
        result["error"] = f"Final {version} DXF readback mismatch: {', '.join(diffs)}"
    return result


def retarget_isolated(path, save_as, version, verify, timeout):
    return _WORKER.call("retarget", dict(path=str(path), save_as=str(save_as),
                                         version=version, verify=verify), timeout=timeout)


def _worker_main() -> int:
    # redirect_stdout captures Python print(), but native libraries and child
    # processes also write to fd 1. Keep the reply pipe private and route their
    # output to the parent's bounded, binary-safe diagnostic stream.
    with os.fdopen(os.dup(1), "wb") as replies:
        os.dup2(2, 1)
        return _serve_worker(replies)


def _serve_worker(replies) -> int:
    for raw_line in sys.stdin.buffer:
        line = raw_line.strip()
        if not line:
            continue
        try:
            req = json.loads(line.decode("utf-8"))
            op = req.get("op")
            kw = req.get("kwargs") or {}
            if op == "run":
                res = run(**kw)
            elif op == "retarget":
                res = _retarget(**kw)
            elif op == "summary":
                res = summary(**kw)
            else:
                res = {"ok": False, "error": f"unknown worker op: {op}"}
            out = (json.dumps(res, ensure_ascii=False) + "\n").encode("utf-8")
        except DrawingError as e:
            out = (json.dumps({"ok": False, "error": str(e)}, ensure_ascii=False) + "\n").encode("utf-8", "replace")
        except Exception as e:
            out = (json.dumps({"ok": False, "error": f"{type(e).__name__}: {e}"}, ensure_ascii=False) + "\n").encode("utf-8", "replace")
        # Publish even an unterminated log before the caller resets its tail.
        with contextlib.suppress(Exception):
            sys.stdout.flush()
            sys.stderr.flush()
        replies.write(out)
        replies.flush()
    return 0


def self_check():
    with tempfile.TemporaryDirectory() as d:
        f = os.path.join(d, "t.dxf")

        r = run_isolated('''
doc.units = ezdxf.units.MM
msp.add_line((0, 0), (100, 0))
msp.add_circle((50, 25), radius=25)
msp.add_lwpolyline([(0, 0), (100, 0), (100, 60), (0, 60)], close=True)
doc.layers.add("WALLS", color=1, lineweight=35)
psp = doc.layouts.new("A1-PLAN")
psp.add_text("TITLE BLOCK", dxfattribs={"height": 5.0})
emit("made", len(list(msp)), "entities")
''', save_as=f)
        assert r["ok"], r["error"]
        assert r["saved"] == str(Path(f).resolve())
        assert r["emitted"] == ["made 3 entities"], r["emitted"]

        s = summary_isolated(f, include_audit=True)
        assert s["ok"] is True
        assert s["units"] == 4 and s["units_name"] == "Millimeters"
        assert s["total_entities"] == 3
        assert any(l["name"] == "A1-PLAN" and l["entity_count"] == 1 for l in s["layouts"]), s["layouts"]
        assert any(ld["name"] == "WALLS" and ld["lineweight_mm"] == 0.35 for ld in s["layers_detail"])
        assert s["audit"]["error_count"] == 0

        # Timeout guard check (must not hang and must respawn cleanly afterwards)
        t_res = run_isolated("import time; time.sleep(10)", timeout=1)
        assert t_res["ok"] is False and "timed out" in t_res["error"], t_res
        after = run_isolated("emit('alive')", timeout=10)
        assert after["ok"] is True and after["emitted"] == ["alive"], after

    print("drawings.py self-check: OK (worker, cache, layouts, layers_detail, audit, atomic save, timeout)")


if __name__ == "__main__":
    if "--worker" in sys.argv:
        raise SystemExit(_worker_main())
    self_check()
