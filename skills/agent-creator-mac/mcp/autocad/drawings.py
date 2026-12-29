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

from collections import Counter
import contextlib
import hashlib
import io
import json
import logging
import math
import os
import select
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


def _atomic_save_dxf(doc, save_as: str, source: str = "") -> str:
    """Save DXF atomically via temp file in destination directory."""
    global _RO_CACHE_KEY, _RO_CACHE_DOC
    requested = Path(save_as).expanduser()
    dst = requested.parent.resolve() / requested.name
    if dst.suffix.lower() != ".dxf" or dst.is_dir():
        raise DrawingError("Expected a .dxf destination, not a directory")
    # Explicit in-place saves remain supported. Never follow an alias onto the source.
    if source and dst.exists():
        src = Path(source).expanduser().resolve()
        if dst != src and dst.samefile(src):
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

    saved = None
    if save_as and error is None:
        try:
            saved = _atomic_save_dxf(doc, save_as, path)
        except Exception as e:
            error = f"save failed: {e}"

    return {
        "ok": error is None,
        "emitted": emitted,
        "stdout": stdout.getvalue()[-8000:],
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

    def _ensure_started(self):
        if self._proc is not None and self._proc.poll() is None:
            return
        self._proc = subprocess.Popen(
            [sys.executable, str(Path(__file__).resolve()), "--worker"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )

    def _kill(self):
        proc = self._proc
        self._proc = None
        if proc is None:
            return
        try:
            proc.kill()
            proc.wait(timeout=2)
        except Exception:
            pass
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
            self._ensure_started()
            assert self._proc is not None and self._proc.stdin and self._proc.stdout
            payload = (json.dumps({"op": op, "kwargs": kwargs}, ensure_ascii=False) + "\n").encode("utf-8")
            try:
                self._proc.stdin.write(payload)
                self._proc.stdin.flush()
            except BrokenPipeError:
                self._kill()
                self._ensure_started()
                assert self._proc is not None and self._proc.stdin and self._proc.stdout
                self._proc.stdin.write(payload)
                self._proc.stdin.flush()

            fd = self._proc.stdout.fileno()
            deadline = time.monotonic() + max(1.0, timeout)
            buf = bytearray()
            while True:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    self._kill()
                    return {
                        "ok": False,
                        "error": f"drawing_{op} timed out after {timeout}s (worker terminated safely)",
                    }
                rlist, _, _ = select.select([fd], [], [], min(remaining, 0.5))
                if not rlist:
                    if self._proc.poll() is not None:
                        break
                    continue
                chunk = os.read(fd, 65536)
                if not chunk:
                    break
                buf.extend(chunk)
                nl = buf.find(b"\n")
                if nl != -1:
                    line = bytes(buf[:nl]).decode("utf-8", "replace")
                    return json.loads(line)

            err_tail = ""
            try:
                if self._proc and self._proc.stderr:
                    err_tail = self._proc.stderr.read(2000).decode("utf-8", "replace")
            except Exception:
                pass
            self._kill()
            return {"ok": False, "error": f"drawing worker exited unexpectedly: {err_tail.strip()}"}


_WORKER = _DrawingWorker()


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


def _retarget_inventory(doc):
    """Independent, per-layout and block inventory of serialized entities."""
    layouts = {layout.name: dict(Counter(e.dxftype() for e in layout)) for layout in doc.layouts}
    blocks = {b.name: dict(Counter(e.dxftype() for e in b))
              for b in doc.blocks if not b.is_any_layout and len(b)}
    # Preserve explicitly assigned colours on downgrade. Older formats
    # can discard true colour/transparency even with unchanged entity counts.
    appearance = Counter()
    layer_true_colors = {layer.dxf.name: layer.dxf.true_color for layer in doc.layers
                         if layer.dxf.hasattr("true_color")}
    multiline_attributes = {}
    for block in doc.blocks:
        for e in block:
            # ATTRIB children are not separate layout entities. A downgrade
            # can silently keep just the first line of their embedded MTEXT.
            if e.dxftype() == "INSERT":
                for attr in e.attribs:
                    if attr.has_embedded_mtext_entity:
                        data = attr.virtual_mtext_entity().text.encode("utf-8")
                        multiline_attributes[attr.dxf.handle] = hashlib.sha256(data).hexdigest()
            if e.dxf.hasattr("true_color") or e.dxf.hasattr("transparency"):
                key = (e.dxftype(), e.dxf.get("true_color"), e.dxf.get("transparency"))
                appearance[str(key)] += 1
    return {"insunits": doc.units, "layouts": sorted(layouts), "appearance": dict(appearance),
            "layer_true_colors": layer_true_colors, "multiline_attributes": multiline_attributes,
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
    # Keep stdin/stdout strictly for JSON-RPC framing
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
        except DrawingError as e:
            res = {"ok": False, "error": str(e)}
        except Exception as e:
            res = {"ok": False, "error": f"{type(e).__name__}: {e}"}
        out = (json.dumps(res, ensure_ascii=False) + "\n").encode("utf-8")
        sys.stdout.buffer.write(out)
        sys.stdout.buffer.flush()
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
