"""Windows AutoCAD / ZWCAD Desktop Live COM Bridge for cad-dxf-rs.

Listens on localhost TCP (default ``127.0.0.1:18765``, configurable via
``AUTOCAD_MCP_SOCKET`` or ``--host`` / ``--port``) using newline-delimited
JSON-RPC matching ``cad-dxf-rs/src/live.rs``.

Attaches to a running AutoCAD (``AutoCAD.Application``) or ZWCAD
(``ZWCAD.Application``) instance through ``win32com.client.GetActiveObject``.
If no CAD host is running, every RPC gracefully returns a structured JSON
error ``{"ok": false, "error": "..."}`` without crashing the bridge.

Usage:
    py -3.12 win_com_bridge.py
    py -3.12 win_com_bridge.py --port 18765
    py -3.12 win_com_bridge.py --check
"""
from __future__ import annotations

import argparse
import ctypes
import json
import os
import re
import signal
import socket
import socketserver
import sys
import tempfile
import threading
import time
import uuid
from pathlib import Path
from typing import Any

try:
    import pythoncom  # type: ignore
    import pywintypes  # type: ignore
    import win32com.client  # type: ignore

    _HAS_WIN32COM = True
    _WIN32COM_IMPORT_ERR = ""
except Exception as _imp_err:  # pragma: no cover - platform/env dependent
    pythoncom = None
    pywintypes = None
    win32com = None
    _HAS_WIN32COM = False
    _WIN32COM_IMPORT_ERR = str(_imp_err)

BRIDGE_VERSION = "1.0.0-win-com"
DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 18765
PROG_IDS = ("AutoCAD.Application", "ZWCAD.Application")
COM_BUSY_HRESULTS = {-2147418111, -2147417846}  # RPC_E_CALL_REJECTED, RPC_E_SERVERCALL_RETRYLATER

_GETVAR_RE = re.compile(r'^\s*\(\s*getvar\s+"([^"\\]+)"\s*\)\s*$', re.IGNORECASE)
_COM_LOCK = threading.Lock()


class BridgeError(RuntimeError):
    """Structured error surfaced directly as ``{"ok": false, "error": ...}``."""


def parse_bind_endpoint(raw: str | None) -> tuple[str, int]:
    """Parse ``[tcp://]host:port`` into ``(host, port)``."""
    text = (raw or "").strip()
    if not text:
        return DEFAULT_HOST, DEFAULT_PORT
    if text.lower().startswith("tcp://"):
        text = text[6:]
    if ":" not in text:
        if text.isdigit():
            return DEFAULT_HOST, int(text)
        return text, DEFAULT_PORT
    host_part, port_part = text.rsplit(":", 1)
    host = host_part.strip() or DEFAULT_HOST
    try:
        port = int(port_part.strip())
    except ValueError as exc:
        raise ValueError(f"Invalid TCP port in endpoint '{raw}': {exc}") from exc
    if not (1 <= port <= 65535):
        raise ValueError(f"TCP port out of range (1..65535): {port}")
    return host, port


def _com_call(fn, *args, retries: int = 8, delay: float = 0.12, **kwargs) -> Any:
    """Invoke a COM callable with brief retry on transient RPC_E_CALL_REJECTED."""
    last_exc: Exception | None = None
    for attempt in range(retries):
        try:
            return fn(*args, **kwargs)
        except Exception as exc:
            hresult = getattr(exc, "hresult", None)
            if hresult is None and hasattr(exc, "args") and exc.args:
                if isinstance(exc.args[0], int):
                    hresult = exc.args[0]
            if hresult in COM_BUSY_HRESULTS and attempt + 1 < retries:
                last_exc = exc
                time.sleep(delay * (attempt + 1))
                continue
            raise
    if last_exc is not None:
        raise last_exc
    return None


def _hwnd_to_pid(hwnd: int) -> int:
    """Resolve owning process ID from a Win32 HWND (best-effort)."""
    if not hwnd or os.name != "nt":
        return 0
    try:
        pid = ctypes.c_ulong(0)
        ctypes.windll.user32.GetWindowThreadProcessId(ctypes.c_void_p(int(hwnd)), ctypes.byref(pid))
        return int(pid.value)
    except Exception:
        return 0


def _to_jsonable(val: Any) -> Any:
    """Convert COM variants/tuples into plain JSON-serializable values."""
    if val is None or isinstance(val, (bool, int, float, str)):
        return val
    if isinstance(val, (tuple, list)):
        return [_to_jsonable(v) for v in val]
    return str(val)


def _lisp_escape(text: str) -> str:
    return (
        text.replace("\\", "\\\\")
        .replace('"', '\\"')
        .replace("\r", "\\r")
        .replace("\n", "\\n")
    )


def _lisp_path(path: Path) -> str:
    return _lisp_escape(str(path).replace("\\", "/"))


def _expand_prog_ids(base_ids: tuple[str, ...]) -> list[str]:
    """Return unversioned + newest-first versioned ProgIDs discovered in HKCR."""
    candidates: list[str] = list(base_ids)
    if os.name != "nt":
        return candidates
    try:
        import winreg

        discovered: dict[str, list[tuple[tuple[int, ...], str]]] = {b: [] for b in base_ids}
        with winreg.OpenKey(winreg.HKEY_CLASSES_ROOT, "") as root:
            idx = 0
            while True:
                try:
                    name = winreg.EnumKey(root, idx)
                except OSError:
                    break
                idx += 1
                low = name.lower()
                for base in base_ids:
                    prefix = base.lower() + "."
                    if low.startswith(prefix):
                        suffix = name[len(base) + 1 :]
                        parts = suffix.split(".")
                        if parts and all(p.isdigit() for p in parts):
                            discovered[base].append((tuple(int(p) for p in parts), name))
        for base in base_ids:
            for _ver, pid in sorted(discovered[base], reverse=True):
                if pid not in candidates:
                    candidates.append(pid)
    except Exception:
        pass
    return candidates


def _install_gencache_guard() -> None:
    """Fall back to dynamic COM dispatch when a local win32com gen_py module is corrupted."""
    try:
        import win32com.client.gencache as _gc  # type: ignore

        if getattr(_gc, "_ac_win_guarded", False):
            return
        _orig = _gc.GetClassForCLSID

        def _safe_get_class(clsid: Any) -> Any:
            try:
                return _orig(clsid)
            except (AttributeError, ImportError, KeyError):
                return None

        _gc.GetClassForCLSID = _safe_get_class
        _gc._ac_win_guarded = True
    except Exception:
        pass


def _get_active_dynamic(prog_id: str) -> Any:
    """Attach via late-bound dynamic COM to avoid corrupted win32com.gen_py caches."""
    import win32com.client.dynamic  # type: ignore

    _install_gencache_guard()
    unk = pythoncom.GetActiveObject(prog_id)
    disp = unk.QueryInterface(pythoncom.IID_IDispatch)
    return win32com.client.dynamic.Dispatch(disp)


def get_cad_app() -> tuple[Any, str]:
    """Attach to an active AutoCAD or ZWCAD COM server without launching a new one."""
    if not _HAS_WIN32COM:
        raise BridgeError(
            "pywin32 (win32com.client) is not available in this Python environment "
            f"({_WIN32COM_IMPORT_ERR}). Install pywin32 (`pip install pywin32`)."
        )
    errors: list[str] = []
    for prog_id in _expand_prog_ids(PROG_IDS):
        try:
            app = _com_call(_get_active_dynamic, prog_id, retries=3, delay=0.1)
            if app is not None:
                return app, prog_id
        except Exception as exc:
            errors.append(f"{prog_id}: {exc}")
    raise BridgeError(
        "AutoCAD/ZWCAD is not running (no active COM object found). "
        "Launch AutoCAD Desktop first and open or create a drawing."
    )


def _safe_getvar(doc: Any, name: str, default: Any = None) -> Any:
    try:
        return _to_jsonable(_com_call(doc.GetVariable, name))
    except Exception:
        return default


def _doc_to_dict(doc: Any, is_active: bool, index: int) -> dict[str, Any] | None:
    if doc is None:
        return None
    name = ""
    full_name = ""
    path = ""
    saved = None
    readonly = None
    try:
        name = str(doc.Name)
    except Exception:
        pass
    try:
        full_name = str(doc.FullName)
    except Exception:
        pass
    try:
        path = str(doc.Path)
    except Exception:
        pass
    try:
        saved = bool(doc.Saved)
    except Exception:
        pass
    try:
        readonly = bool(doc.ReadOnly)
    except Exception:
        pass
    return {
        "index": index,
        "title": name,
        "name": name,
        "full_name": full_name,
        "path": full_name or (str(Path(path) / name) if path and name else name),
        "active": is_active,
        "saved": saved,
        "readonly": readonly,
    }


def _iter_documents(app: Any) -> tuple[list[Any], Any | None]:
    docs_coll = _com_call(lambda: app.Documents)
    count = int(_com_call(lambda: docs_coll.Count) or 0)
    docs = [_com_call(docs_coll.Item, i) for i in range(count)]
    active = None
    if count > 0:
        try:
            active = _com_call(lambda: app.ActiveDocument)
        except Exception:
            active = None
    return docs, active


def _same_doc(a: Any, b: Any) -> bool:
    if a is None or b is None:
        return False
    if a is b:
        return True
    try:
        af = str(a.FullName).strip().lower()
        bf = str(b.FullName).strip().lower()
        if af and bf:
            return os.path.normpath(af) == os.path.normpath(bf)
    except Exception:
        pass
    try:
        return str(a.Name).strip().lower() == str(b.Name).strip().lower()
    except Exception:
        return False


def _find_document(app: Any, req: dict[str, Any]) -> Any | None:
    docs, active = _iter_documents(app)
    if not docs:
        return None
    req_index = req.get("index")
    if isinstance(req_index, int) and req_index >= 0:
        if req_index < len(docs):
            return docs[req_index]
        return None

    req_path = str(req.get("path") or "").strip()
    if req_path:
        norm_target = os.path.normcase(os.path.normpath(os.path.abspath(req_path)))
        for d in docs:
            try:
                fn = str(d.FullName).strip()
                if fn and os.path.normcase(os.path.normpath(os.path.abspath(fn))) == norm_target:
                    return d
            except Exception:
                pass
        return None

    req_title = str(req.get("title") or "").strip().lower()
    if req_title:
        for d in docs:
            try:
                if str(d.Name).strip().lower() == req_title:
                    return d
            except Exception:
                pass
        return None

    return active or docs[0]


_LISP_JSON_HELPERS = r'''
(defun _acmcp_str_esc (s / i n ch out)
  (setq i 1 n (strlen s) out "\"")
  (while (<= i n)
    (setq ch (substr s i 1))
    (cond
      ((= ch "\\") (setq out (strcat out "\\\\")))
      ((= ch "\"") (setq out (strcat out "\\\"")))
      ((= ch "\n") (setq out (strcat out "\\n")))
      ((= ch "\r") (setq out (strcat out "\\r")))
      ((= ch "\t") (setq out (strcat out "\\t")))
      (T (setq out (strcat out ch)))
    )
    (setq i (1+ i))
  )
  (strcat out "\"")
)

(defun _acmcp_is_proper_list (v / cur)
  (setq cur v)
  (while (and cur (= (type cur) 'LIST))
    (setq cur (cdr cur))
  )
  (null cur)
)

(defun _acmcp_json (v / tp out first cur)
  (setq tp (type v))
  (cond
    ((null v) "null")
    ((= v T) "true")
    ((= tp 'INT) (itoa v))
    ((= tp 'REAL) (rtos v 2 12))
    ((= tp 'STR) (_acmcp_str_esc v))
    ((= tp 'LIST)
      (if (_acmcp_is_proper_list v)
        (progn
          (setq out "[" first T cur v)
          (while cur
            (if (not first) (setq out (strcat out ",")))
            (setq out (strcat out (_acmcp_json (car cur)))
                  first nil
                  cur (cdr cur))
          )
          (strcat out "]")
        )
        (strcat "[" (_acmcp_json (car v)) "," (_acmcp_json (cdr v)) "]")
      )
    )
    (T (_acmcp_str_esc (vl-princ-to-string v)))
  )
)
'''


def _run_lisp_via_com(
    doc: Any,
    code: str,
    *,
    undo_group: bool = False,
    cancel_on_timeout: bool = True,
    timeout_secs: float = 30.0,
) -> dict[str, Any]:
    """Execute AutoLISP in the active document via temp `.lsp` + JSON result handshake."""
    cmdactive = int(_safe_getvar(doc, "CMDACTIVE", 0) or 0)
    if cmdactive > 0:
        raise BridgeError(
            f"AutoCAD is busy inside an active interactive command (CMDACTIVE={cmdactive}). "
            "Finish or press Esc in AutoCAD first."
        )

    job_id = uuid.uuid4().hex[:12]
    work_dir = Path(tempfile.gettempdir()) / "cadmcp_win_bridge"
    work_dir.mkdir(parents=True, exist_ok=True)
    lsp_path = work_dir / f"job_{job_id}.lsp"
    res_path = work_dir / f"res_{job_id}.json"
    done_path = work_dir / f"done_{job_id}.flag"

    res_lisp = _lisp_path(res_path)
    done_lisp = _lisp_path(done_path)

    undo_begin = '(command "_.UNDO" "_Begin")\n' if undo_group else ""
    undo_end = '(command "_.UNDO" "_End")\n' if undo_group else ""

    wrapper = (
        "(progn\n"
        "  (setq _acmcp_emitted nil _acmcp_err nil _acmcp_val nil)\n"
        "  (defun cad-emit (s)\n"
        "    (setq s (if (= (type s) 'STR) s (vl-princ-to-string s)))\n"
        "    (setq _acmcp_emitted (cons s _acmcp_emitted))\n"
        "    s)\n"
        f"{_LISP_JSON_HELPERS}\n"
        "  (defun _acmcp_user_fn ()\n"
        f"    {undo_begin}"
        f"    {code}\n"
        "  )\n"
        "  (setq _acmcp_catch (vl-catch-all-apply '_acmcp_user_fn nil))\n"
        f"  {undo_end}"
        "  (if (vl-catch-all-error-p _acmcp_catch)\n"
        "    (setq _acmcp_err (vl-catch-all-error-message _acmcp_catch))\n"
        "    (setq _acmcp_val _acmcp_catch)\n"
        "  )\n"
        "  (setq _acmcp_em_json (if _acmcp_emitted (_acmcp_json (reverse _acmcp_emitted)) \"[]\"))\n"
        "  (setq _acmcp_payload\n"
        "    (if _acmcp_err\n"
        "      (strcat \"{\\\"ok\\\":false,\\\"error\\\":\" (_acmcp_str_esc _acmcp_err) \",\\\"emitted\\\":\" _acmcp_em_json \"}\")\n"
        "      (strcat \"{\\\"ok\\\":true,\\\"result\\\":\" (_acmcp_json _acmcp_val) \",\\\"emitted\\\":\" _acmcp_em_json \"}\")\n"
        "    )\n"
        "  )\n"
        f'  (setq _acmcp_fh (open "{res_lisp}" "w"))\n'
        "  (if _acmcp_fh (progn (write-line _acmcp_payload _acmcp_fh) (close _acmcp_fh)))\n"
        f'  (setq _acmcp_df (open "{done_lisp}" "w"))\n'
        "  (if _acmcp_df (progn (write-line \"ok\" _acmcp_df) (close _acmcp_df)))\n"
        "  (princ)\n"
        ")\n"
    )

    try:
        # Write UTF-8 with BOM so AutoCAD loads CJK string literals cleanly.
        lsp_path.write_bytes(b"\xef\xbb\xbf" + wrapper.encode("utf-8"))
        load_cmd = f'(load "{_lisp_path(lsp_path)}")\n'
        _com_call(doc.SendCommand, load_cmd)

        deadline = time.monotonic() + max(0.5, timeout_secs)
        while time.monotonic() < deadline:
            if done_path.is_file() and res_path.is_file():
                raw_text = res_path.read_text(encoding="utf-8", errors="replace").strip()
                if raw_text:
                    try:
                        parsed = json.loads(raw_text)
                        if isinstance(parsed, dict):
                            return parsed
                    except json.JSONDecodeError:
                        # File write may still be flushing; retry briefly.
                        pass
            time.sleep(0.03)

        if cancel_on_timeout:
            try:
                _com_call(doc.SendCommand, "\x03\x03", retries=2, delay=0.05)
            except Exception:
                pass
        return {
            "ok": False,
            "error": f"AutoLISP execution via Windows COM timed out after {timeout_secs:.1f}s.",
        }
    finally:
        for p in (done_path, res_path, lsp_path):
            try:
                if p.exists():
                    p.unlink()
            except OSError:
                pass


def _encode_png_rgb(width: int, height: int, rgb_rows: bytes) -> bytes:
    """Encode packed 24-bit RGB scanlines into a standard PNG using stdlib zlib."""
    import struct
    import zlib

    def _chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    stride = width * 3
    raw = bytearray((stride + 1) * height)
    for y in range(height):
        raw[y * (stride + 1)] = 0  # filter type None
        src = y * stride
        dst = y * (stride + 1) + 1
        raw[dst : dst + stride] = rgb_rows[src : src + stride]
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + _chunk(b"IHDR", ihdr)
        + _chunk(b"IDAT", zlib.compress(bytes(raw), level=6))
        + _chunk(b"IEND", b"")
    )


def _capture_hwnd_png(hwnd: int, out_path: Path) -> dict[str, Any]:
    """Capture a live Windows AutoCAD window via Win32 PrintWindow without stealing focus."""
    if sys.platform != "win32":
        return {"ok": False, "error": "window_snapshot via PrintWindow requires Windows"}
    user32 = ctypes.windll.user32
    gdi32 = ctypes.windll.gdi32
    try:
        user32.SetProcessDPIAware()
    except Exception:
        pass
    if user32.IsIconic(hwnd):
        return {
            "ok": False,
            "error": "AutoCAD window is minimized; restore it or use mode='dxf_preview'.",
        }

    class _RECT(ctypes.Structure):
        _fields_ = [("left", ctypes.c_long), ("top", ctypes.c_long), ("right", ctypes.c_long), ("bottom", ctypes.c_long)]

    class _BITMAPINFOHEADER(ctypes.Structure):
        _fields_ = [
            ("biSize", ctypes.c_uint32),
            ("biWidth", ctypes.c_int32),
            ("biHeight", ctypes.c_int32),
            ("biPlanes", ctypes.c_uint16),
            ("biBitCount", ctypes.c_uint16),
            ("biCompression", ctypes.c_uint32),
            ("biSizeImage", ctypes.c_uint32),
            ("biXPelsPerMeter", ctypes.c_int32),
            ("biYPelsPerMeter", ctypes.c_int32),
            ("biClrUsed", ctypes.c_uint32),
            ("biClrImportant", ctypes.c_uint32),
        ]

    rect = _RECT()
    if not user32.GetWindowRect(hwnd, ctypes.byref(rect)):
        return {"ok": False, "error": f"GetWindowRect failed for HWND {hwnd}"}
    w = int(rect.right - rect.left)
    h = int(rect.bottom - rect.top)
    if w <= 0 or h <= 0 or w > 16384 or h > 16384:
        return {"ok": False, "error": f"Invalid AutoCAD window bounds ({w}x{h}); unminimize AutoCAD."}

    hwnd_dc = user32.GetWindowDC(hwnd)
    if not hwnd_dc:
        return {"ok": False, "error": "GetWindowDC failed"}
    mem_dc = gdi32.CreateCompatibleDC(hwnd_dc)
    bmp = gdi32.CreateCompatibleBitmap(hwnd_dc, w, h)
    old_obj = None
    try:
        if not mem_dc or not bmp:
            return {"ok": False, "error": "Failed to allocate GDI capture bitmap"}
        old_obj = gdi32.SelectObject(mem_dc, bmp)
        # PW_RENDERFULLCONTENT (2) captures DirectX/DWM surfaces even when occluded
        ok_pw = user32.PrintWindow(hwnd, mem_dc, 2)
        if not ok_pw:
            ok_pw = user32.PrintWindow(hwnd, mem_dc, 0)
        if not ok_pw:
            return {"ok": False, "error": "PrintWindow failed; use mode='dxf_preview' instead."}

        bmi = _BITMAPINFOHEADER()
        bmi.biSize = ctypes.sizeof(_BITMAPINFOHEADER)
        bmi.biWidth = w
        bmi.biHeight = -h  # top-down DIB
        bmi.biPlanes = 1
        bmi.biBitCount = 32
        bmi.biCompression = 0  # BI_RGB
        buf = ctypes.create_string_buffer(w * h * 4)
        lines = gdi32.GetDIBits(mem_dc, bmp, 0, h, buf, ctypes.byref(bmi), 0)
        if lines != h:
            return {"ok": False, "error": f"GetDIBits returned {lines}/{h} scanlines"}
        bgra = buf.raw
        # Convert BGRA -> RGB efficiently via slice assignment
        rgb = bytearray(w * h * 3)
        rgb[0::3] = bgra[2::4]
        rgb[1::3] = bgra[1::4]
        rgb[2::3] = bgra[0::4]
        png_bytes = _encode_png_rgb(w, h, bytes(rgb))
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_bytes(png_bytes)
        return {
            "ok": True,
            "hwnd": hwnd,
            "width": w,
            "height": h,
            "path": str(out_path),
            "bytes": len(png_bytes),
        }
    finally:
        if old_obj and mem_dc:
            gdi32.SelectObject(mem_dc, old_obj)
        if bmp:
            gdi32.DeleteObject(bmp)
        if mem_dc:
            gdi32.DeleteDC(mem_dc)
        user32.ReleaseDC(hwnd, hwnd_dc)


def handle_request(req: dict[str, Any], bind_label: str) -> dict[str, Any]:
    """Dispatch one JSON-RPC request against AutoCAD/ZWCAD COM."""
    method = str(req.get("method") or "").strip().lower()
    if not method:
        return {"ok": False, "error": "Missing 'method' field"}

    timeout_ms = req.get("timeout_ms", 30000)
    try:
        timeout_secs = max(0.5, min(3600.0, float(timeout_ms) / 1000.0))
    except (TypeError, ValueError):
        timeout_secs = 30.0

    try:
        app, prog_id = get_cad_app()
    except BridgeError as exc:
        return {
            "ok": False,
            "connected": False,
            "socket": bind_label,
            "error": str(exc),
        }

    try:
        if method in ("ping", "status"):
            docs, active = _iter_documents(app)
            hwnd = 0
            try:
                hwnd = int(_com_call(lambda: app.HWND) or 0)
            except Exception:
                hwnd = 0
            acad_pid = _hwnd_to_pid(hwnd) or os.getpid()
            app_name = prog_id
            try:
                app_name = str(_com_call(lambda: app.FullName) or prog_id)
            except Exception:
                pass
            active_idx = 0
            for idx, d in enumerate(docs):
                if _same_doc(d, active):
                    active_idx = idx
                    break
            return {
                "ok": True,
                "bridge_version": BRIDGE_VERSION,
                "backend": "win32com",
                "prog_id": prog_id,
                "exec_path": app_name,
                "pid": acad_pid,
                "socket": bind_label,
                "doc_count": len(docs),
                "cmdactive": int(_safe_getvar(active, "CMDACTIVE", 0) or 0) if active else 0,
                "insunits": int(_safe_getvar(active, "INSUNITS", -1) if active else -1),
                "tilemode": int(_safe_getvar(active, "TILEMODE", -1) if active else -1),
                "cvport": int(_safe_getvar(active, "CVPORT", -1) if active else -1),
                "active_document": _doc_to_dict(active, True, active_idx) if active else None,
            }

        if method in ("list_documents", "list_docs"):
            docs, active = _iter_documents(app)
            out_docs = [
                _doc_to_dict(d, _same_doc(d, active), idx)
                for idx, d in enumerate(docs)
            ]
            return {
                "ok": True,
                "documents": out_docs,
                "doc_count": len(out_docs),
            }

        if method in ("open_document", "open_doc"):
            path = str(req.get("path") or "").strip()
            if not path:
                return {"ok": False, "error": f"{method} requires 'path'"}
            p = Path(path).expanduser()
            if not p.is_file():
                return {"ok": False, "error": f"Drawing file not found: {p}"}
            readonly = bool(req.get("readonly", False))
            doc = _com_call(app.Documents.Open, str(p.resolve()), readonly)
            return {
                "ok": True,
                "active_document": _doc_to_dict(doc, True, 0),
            }

        if method in ("new_document", "new_doc"):
            tpl = str(req.get("template") or "").strip()
            if tpl:
                doc = _com_call(app.Documents.Add, tpl)
            else:
                doc = _com_call(app.Documents.Add)
            return {
                "ok": True,
                "active_document": _doc_to_dict(doc, True, 0),
            }

        if method in ("activate_document", "activate_doc"):
            target = _find_document(app, req)
            if target is None:
                return {"ok": False, "error": "Matching open document not found"}
            _com_call(target.Activate)
            docs, active = _iter_documents(app)
            idx = next((i for i, d in enumerate(docs) if _same_doc(d, active)), 0)
            return {
                "ok": True,
                "active_document": _doc_to_dict(active or target, True, idx),
            }

        if method in ("close_document", "close_doc"):
            target = _find_document(app, req)
            if target is None:
                return {"ok": False, "error": "No matching open document to close"}
            save_changes = bool(req.get("save", False))
            _com_call(target.Close, save_changes)
            return {"ok": True}

        if method == "get_selection":
            _, active = _iter_documents(app)
            if active is None:
                return {"ok": False, "error": "No open document in AutoCAD"}
            raw_limit = req.get("max_entities", 200)
            try:
                limit = max(1, min(2000, int(raw_limit)))
            except (TypeError, ValueError):
                limit = 200
            sel = None
            for attr in ("PickfirstSelectionSet", "ActiveSelectionSet"):
                try:
                    candidate = _com_call(lambda a=attr: getattr(active, a))
                    if candidate is not None and int(candidate.Count) > 0:
                        sel = candidate
                        break
                    if sel is None:
                        sel = candidate
                except Exception:
                    continue
            total = int(sel.Count) if sel is not None else 0
            entities: list[dict[str, Any]] = []
            for i in range(min(total, limit)):
                try:
                    ent = _com_call(sel.Item, i)
                    item: dict[str, Any] = {
                        "handle": str(getattr(ent, "Handle", "")),
                        "object_name": str(getattr(ent, "ObjectName", "")),
                        "layer": str(getattr(ent, "Layer", "")),
                        "color": _to_jsonable(getattr(ent, "Color", None)),
                    }
                    try:
                        min_pt, max_pt = ent.GetBoundingBox()
                        item["bbox"] = {
                            "min": _to_jsonable(min_pt),
                            "max": _to_jsonable(max_pt),
                        }
                    except Exception:
                        pass
                    entities.append(item)
                except Exception as ent_err:
                    entities.append({"index": i, "error": str(ent_err)})
            return {
                "ok": True,
                "count": total,
                "returned": len(entities),
                "truncated": total > limit,
                "entities": entities,
            }

        if method == "send_command":
            target = _find_document(app, req)
            if target is None:
                return {"ok": False, "error": "No open document in AutoCAD"}
            cmd = str(req.get("command") or "")
            if not cmd:
                return {"ok": False, "error": "send_command requires 'command'"}
            if not cmd.endswith("\n"):
                cmd += "\n"
            _com_call(target.SendCommand, cmd)
            return {"ok": True}

        if method == "eval_fast":
            _, active = _iter_documents(app)
            if active is None:
                return {
                    "ok": False,
                    "error": "No open document in AutoCAD. Open or create a drawing first.",
                }
            code = str(req.get("code") or "")
            if not code.strip():
                return {"ok": False, "error": "eval_fast requires 'code'"}
            # Ultra-fast direct COM path for simple (getvar "...") queries
            m = _GETVAR_RE.match(code)
            if m:
                var_name = m.group(1)
                val = _to_jsonable(_com_call(active.GetVariable, var_name))
                return {"ok": True, "result": val, "emitted": []}
            return _run_lisp_via_com(
                active,
                code,
                undo_group=False,
                cancel_on_timeout=True,
                timeout_secs=timeout_secs,
            )

        if method in ("run_lisp", "eval_lisp"):
            _, active = _iter_documents(app)
            if active is None:
                return {
                    "ok": False,
                    "error": "No open document in AutoCAD. Open or create a drawing first.",
                }
            code = str(req.get("code") or "")
            if not code.strip():
                return {"ok": False, "error": f"{method} requires 'code'"}
            undo_group = bool(req.get("undo_group", False))
            cancel_on_timeout = bool(req.get("cancel_on_timeout", True))
            return _run_lisp_via_com(
                active,
                code,
                undo_group=undo_group,
                cancel_on_timeout=cancel_on_timeout,
                timeout_secs=timeout_secs,
            )

        if method == "window_snapshot":
            out_path_raw = str(req.get("output_path") or "").strip()
            if not out_path_raw:
                return {"ok": False, "error": "window_snapshot requires 'output_path'"}
            hwnd = 0
            try:
                hwnd = int(_com_call(lambda: app.HWND) or 0)
            except Exception:
                hwnd = 0
            if not hwnd:
                return {"ok": False, "error": "Could not obtain AutoCAD window handle (HWND)"}
            return _capture_hwnd_png(hwnd, Path(out_path_raw))

        return {"ok": False, "error": f"Unknown method '{method}'"}
    except BridgeError as exc:
        return {"ok": False, "error": str(exc)}
    except Exception as exc:
        return {"ok": False, "error": f"COM call failed for '{method}': {exc}"}


class _BridgeTCPServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self, server_address: tuple[str, int], bind_label: str):
        self.bind_label = bind_label
        super().__init__(server_address, _BridgeRequestHandler)


class _BridgeRequestHandler(socketserver.StreamRequestHandler):
    def handle(self) -> None:
        self.connection.settimeout(30.0)
        try:
            raw = self.rfile.readline(4 * 1024 * 1024)
        except socket.timeout:
            self._send_json({"ok": False, "error": "Timed out reading request line"})
            return
        except OSError:
            return

        if not raw:
            return

        text = raw.decode("utf-8", errors="replace").strip()
        if not text:
            self._send_json({"ok": False, "error": "Empty request"})
            return

        try:
            req = json.loads(text)
        except json.JSONDecodeError as exc:
            self._send_json({"ok": False, "error": f"Malformed JSON request: {exc}"})
            return

        if not isinstance(req, dict):
            self._send_json({"ok": False, "error": "Request must be a JSON object"})
            return

        bind_label = getattr(self.server, "bind_label", f"{DEFAULT_HOST}:{DEFAULT_PORT}")
        with _COM_LOCK:
            if _HAS_WIN32COM and pythoncom is not None:
                pythoncom.CoInitialize()
            try:
                resp = handle_request(req, bind_label)
            finally:
                if _HAS_WIN32COM and pythoncom is not None:
                    pythoncom.CoUninitialize()

        self._send_json(resp)

    def _send_json(self, payload: dict[str, Any]) -> None:
        try:
            encoded = (json.dumps(payload, ensure_ascii=False) + "\n").encode("utf-8")
            self.wfile.write(encoded)
            self.wfile.flush()
        except OSError:
            pass


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Windows AutoCAD/ZWCAD COM localhost JSON-RPC live bridge for cad-dxf-rs."
    )
    parser.add_argument(
        "--socket",
        default=os.environ.get("AUTOCAD_MCP_SOCKET", ""),
        help="TCP bind endpoint ([tcp://]host:port), defaults to AUTOCAD_MCP_SOCKET or 127.0.0.1:18765",
    )
    parser.add_argument("--host", default="", help="Override bind host (default 127.0.0.1)")
    parser.add_argument("--port", type=int, default=0, help="Override bind port (default 18765)")
    parser.add_argument(
        "--check",
        action="store_true",
        help="Run a single ping check against AutoCAD/ZWCAD COM, print JSON, and exit",
    )
    args = parser.parse_args(argv)

    host, port = parse_bind_endpoint(args.socket)
    if args.host:
        host = args.host
    if args.port:
        port = args.port
    bind_label = f"{host}:{port}"

    if args.check:
        if _HAS_WIN32COM and pythoncom is not None:
            pythoncom.CoInitialize()
        try:
            res = handle_request({"method": "ping"}, bind_label)
        finally:
            if _HAS_WIN32COM and pythoncom is not None:
                pythoncom.CoUninitialize()
        print(json.dumps(res, ensure_ascii=False, indent=2))
        return 0 if res.get("ok") else 1

    server = _BridgeTCPServer((host, port), bind_label)

    def _shutdown_handler(_signum, _frame) -> None:
        threading.Thread(target=server.shutdown, daemon=True).start()

    signal.signal(signal.SIGINT, _shutdown_handler)
    if hasattr(signal, "SIGTERM"):
        signal.signal(signal.SIGTERM, _shutdown_handler)

    if sys.stderr is not None:
        try:
            sys.stderr.write(
                json.dumps(
                    {
                        "event": "listening",
                        "bridge_version": BRIDGE_VERSION,
                        "socket": bind_label,
                        "pywin32": _HAS_WIN32COM,
                    }
                )
                + "\n"
            )
            sys.stderr.flush()
        except OSError:
            pass

    try:
        server.serve_forever(poll_interval=0.25)
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
