#!/usr/bin/env python3
"""Zero-Node Windows Adobe Photoshop COM MCP stdio server.

Speaks newline-delimited JSON-RPC 2.0 over stdin/stdout (UTF-8) and executes
ExtendScript against a live Windows Adobe Photoshop session through COM
(`win32com.client.Dispatch("Photoshop.Application").DoJavaScript(...)`).

Designed to work either standalone or as the default zero-Node Windows upstream
for `photoshop-mcp-rs`.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import sys
from typing import Any


SERVER_NAME = "win-ps-com-mcp"
SERVER_VERSION = "1.0.0"
DEFAULT_PROTOCOL_VERSION = "2025-03-26"
JSX_ERR_PREFIX = "__PS_COM_JSX_ERROR__:"

SERVER_INSTRUCTIONS = (
    "Windows native Adobe Photoshop COM MCP server (zero-Node). "
    "Uses win32com.client Photoshop.Application.DoJavaScript to inspect and edit "
    "open Photoshop documents."
)

# ES3-safe JSON serializer embedded into structured helper JSX calls.
JSX_JSON_HELPER = r"""
function __psEsc(s) {
  var out = '"';
  for (var i = 0; i < s.length; i++) {
    var c = s.charCodeAt(i);
    if (c === 34) out += '\\"';
    else if (c === 92) out += '\\\\';
    else if (c === 8) out += '\\b';
    else if (c === 12) out += '\\f';
    else if (c === 10) out += '\\n';
    else if (c === 13) out += '\\r';
    else if (c === 9) out += '\\t';
    else if (c < 32 || c === 8232 || c === 8233) {
      var h = c.toString(16);
      while (h.length < 4) h = '0' + h;
      out += '\\u' + h;
    } else {
      out += s.charAt(i);
    }
  }
  return out + '"';
}
function __psJson(v) {
  if (v === null || typeof v === 'undefined') return 'null';
  var t = typeof v;
  if (t === 'boolean') return v ? 'true' : 'false';
  if (t === 'number') return isFinite(v) ? String(v) : 'null';
  if (t === 'string') return __psEsc(v);
  if (v instanceof Array) {
    var arr = [];
    for (var i = 0; i < v.length; i++) arr.push(__psJson(v[i]));
    return '[' + arr.join(',') + ']';
  }
  var parts = [];
  for (var k in v) {
    if (v.hasOwnProperty(k) && typeof v[k] !== 'function' && typeof v[k] !== 'undefined') {
      parts.push(__psEsc(String(k)) + ':' + __psJson(v[k]));
    }
  }
  return '{' + parts.join(',') + '}';
}
"""

TOOLS: list[dict[str, Any]] = [
    {
        "name": "photoshop_execute_script",
        "description": (
            "Execute an ExtendScript (JSX) snippet in Adobe Photoshop via Windows COM "
            "DoJavaScript. Top-level return statements are supported."
        ),
        "annotations": {
            "readOnlyHint": False,
            "destructiveHint": True,
            "idempotentHint": False,
            "openWorldHint": True,
        },
        "inputSchema": {
            "type": "object",
            "additionalProperties": False,
            "required": ["code"],
            "properties": {
                "code": {
                    "type": "string",
                    "description": "ExtendScript (ES3) code to execute in Photoshop.",
                },
                "document_id": {
                    "type": ["integer", "null"],
                    "description": (
                        "Optional positive document ID to activate before running. "
                        "Pass null or omit to keep the current active document."
                    ),
                },
                "timeout_ms": {
                    "type": "integer",
                    "minimum": 100,
                    "description": "Optional client timeout hint in milliseconds.",
                },
            },
        },
    },
    {
        "name": "photoshop_get_active_document",
        "description": "Return metadata for the currently active Photoshop document.",
        "annotations": {
            "readOnlyHint": True,
            "destructiveHint": False,
            "idempotentHint": True,
            "openWorldHint": False,
        },
        "inputSchema": {
            "type": "object",
            "additionalProperties": False,
            "properties": {},
        },
    },
    {
        "name": "photoshop_list_documents",
        "description": "List all currently open Photoshop documents with IDs and dimensions.",
        "annotations": {
            "readOnlyHint": True,
            "destructiveHint": False,
            "idempotentHint": True,
            "openWorldHint": False,
        },
        "inputSchema": {
            "type": "object",
            "additionalProperties": False,
            "properties": {},
        },
    },
    {
        "name": "photoshop_list_layers",
        "description": "List layers (and nested LayerSet groups) in the active or specified Photoshop document.",
        "annotations": {
            "readOnlyHint": True,
            "destructiveHint": False,
            "idempotentHint": True,
            "openWorldHint": False,
        },
        "inputSchema": {
            "type": "object",
            "additionalProperties": False,
            "properties": {
                "document_id": {
                    "type": ["integer", "null"],
                    "description": "Optional document ID. Defaults to activeDocument.",
                },
                "include_nested": {
                    "type": "boolean",
                    "default": True,
                    "description": "Recursively inspect child layers inside LayerSets.",
                },
                "max_depth": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 32,
                    "default": 8,
                    "description": "Maximum nesting depth when include_nested is true.",
                },
            },
        },
    },
    {
        "name": "photoshop_save_document",
        "description": (
            "Save the active or specified Photoshop document in place, or save to a "
            "target path (.psd, .psb, .png, .jpg, .tif)."
        ),
        "annotations": {
            "readOnlyHint": False,
            "destructiveHint": False,
            "idempotentHint": True,
            "openWorldHint": False,
        },
        "inputSchema": {
            "type": "object",
            "additionalProperties": False,
            "properties": {
                "document_id": {
                    "type": ["integer", "null"],
                    "description": "Optional document ID. Defaults to activeDocument.",
                },
                "path": {
                    "type": "string",
                    "description": "Optional output file path. Omit to save in place.",
                },
                "as_copy": {
                    "type": "boolean",
                    "default": False,
                    "description": "When saving to path, save as a copy without changing the document's path.",
                },
            },
        },
    },
    {
        "name": "photoshop_export_png",
        "description": (
            "Export the active or specified Photoshop document to a PNG file without "
            "mutating the source document (converts a temporary duplicate to 8-bit RGB)."
        ),
        "annotations": {
            "readOnlyHint": False,
            "destructiveHint": False,
            "idempotentHint": True,
            "openWorldHint": False,
        },
        "inputSchema": {
            "type": "object",
            "additionalProperties": False,
            "required": ["path"],
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Destination .png file path.",
                },
                "document_id": {
                    "type": ["integer", "null"],
                    "description": "Optional document ID. Defaults to activeDocument.",
                },
                "compression": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 9,
                    "default": 6,
                    "description": "PNG compression level (0-9, default 6).",
                },
                "interlaced": {
                    "type": "boolean",
                    "default": False,
                    "description": "Enable PNG interlacing (default false).",
                },
                "as_copy": {
                    "type": "boolean",
                    "default": True,
                    "description": "Save PNG as a copy (default true).",
                },
            },
        },
    },
]


class PhotoshopComError(RuntimeError):
    """Structured error raised when Photoshop COM or ExtendScript fails."""

    def __init__(self, code: str, message: str, details: dict[str, Any] | None = None):
        super().__init__(message)
        self.code = code
        self.message = message
        self.details = details or {}

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "ok": False,
            "error_code": self.code,
            "error": self.message,
        }
        if self.details:
            out["details"] = self.details
        return out


def _js_str(value: str) -> str:
    """Serialize a Python string as an ES3-safe JavaScript string literal."""
    return (
        json.dumps(value, ensure_ascii=False)
        .replace("\u2028", "\\u2028")
        .replace("\u2029", "\\u2029")
    )


def _discover_windows_photoshop_installs() -> list[str]:
    """Scan standard Windows Adobe directories for installed Photoshop.exe binaries."""
    found: list[tuple[str, str]] = []
    seen_roots: set[str] = set()
    roots: list[Path] = []

    for env_key in ("PHOTOSHOP_BIN", "PHOTOSHOP_EXE"):
        raw = os.environ.get(env_key, "").strip()
        if raw:
            p = Path(os.path.expanduser(raw))
            if p.is_file():
                found.append(("zzz_" + p.name.lower(), str(p)))

    for env_key in ("ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"):
        raw = os.environ.get(env_key, "").strip()
        if raw:
            adobe = Path(raw) / "Adobe"
            norm = str(adobe).lower()
            if norm not in seen_roots:
                seen_roots.add(norm)
                roots.append(adobe)

    for fallback in (r"C:\Program Files\Adobe", r"C:\Program Files (x86)\Adobe"):
        norm = fallback.lower()
        if norm not in seen_roots:
            seen_roots.add(norm)
            roots.append(Path(fallback))

    for adobe_dir in roots:
        if not adobe_dir.is_dir():
            continue
        try:
            for entry in adobe_dir.iterdir():
                if not entry.is_dir():
                    continue
                if not entry.name.lower().startswith("adobe photoshop"):
                    continue
                exe = entry / "Photoshop.exe"
                if exe.is_file():
                    found.append((entry.name.lower(), str(exe)))
        except OSError:
            continue

    found.sort(key=lambda pair: pair[0], reverse=True)
    return [path for _, path in found]


class PhotoshopComBridge:
    """Lazy Windows COM client for `Photoshop.Application`."""

    def __init__(self) -> None:
        self._com_initialized = False
        self._app: Any = None

    def _reset(self) -> None:
        self._app = None

    def _ensure_app(self) -> Any:
        if os.environ.get("PS_COM_FORCE_UNAVAILABLE", "").strip() == "1":
            raise PhotoshopComError(
                "photoshop_unavailable",
                "Photoshop COM dispatch disabled via PS_COM_FORCE_UNAVAILABLE=1.",
                {"installed_candidates": _discover_windows_photoshop_installs()},
            )

        if sys.platform != "win32":
            raise PhotoshopComError(
                "unsupported_platform",
                f"Windows Photoshop COM backend requires Windows (win32), got '{sys.platform}'.",
            )

        try:
            import pythoncom  # type: ignore[import-not-found]
            import win32com.client  # type: ignore[import-not-found]
        except ImportError as exc:
            raise PhotoshopComError(
                "pywin32_missing",
                (
                    "pywin32 (win32com.client / pythoncom) is not installed in this Python "
                    "environment. Install it with: py -3.12 -m pip install pywin32"
                ),
                {"python": sys.executable, "import_error": str(exc)},
            ) from exc

        if not self._com_initialized:
            pythoncom.CoInitialize()
            self._com_initialized = True

        if self._app is not None:
            return self._app

        prog_id = os.environ.get("PS_COM_PROGID", "").strip() or "Photoshop.Application"
        candidates: list[str] = [prog_id]
        try:
            import winreg

            base = prog_id
            discovered: list[tuple[tuple[int, ...], str]] = []
            with winreg.OpenKey(winreg.HKEY_CLASSES_ROOT, "") as root:
                idx = 0
                while True:
                    try:
                        name = winreg.EnumKey(root, idx)
                    except OSError:
                        break
                    idx += 1
                    if name.lower().startswith(base.lower() + "."):
                        suffix = name[len(base) + 1 :]
                        parts = suffix.split(".")
                        if parts and all(p.isdigit() for p in parts):
                            discovered.append((tuple(int(p) for p in parts), name))
            for _ver, cand in sorted(discovered, reverse=True):
                if cand not in candidates:
                    candidates.append(cand)
        except Exception:
            pass

        import win32com.client.dynamic  # type: ignore[import-not-found]
        try:
            import win32com.client.gencache as _gc  # type: ignore[import-not-found]

            if not getattr(_gc, "_ac_win_guarded", False):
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

        last_exc: Exception | None = None

        # Prefer attaching to an already-running Photoshop instance via late-bound
        # dynamic COM (immune to stale/corrupted win32com.gen_py caches).
        for cand in candidates:
            try:
                unk = pythoncom.GetActiveObject(cand)
                disp = unk.QueryInterface(pythoncom.IID_IDispatch)
                self._app = win32com.client.dynamic.Dispatch(disp)
                return self._app
            except Exception as exc:
                last_exc = exc

        for cand in candidates:
            try:
                self._app = win32com.client.dynamic.Dispatch(cand)
                return self._app
            except Exception as exc:
                last_exc = exc

        installs = _discover_windows_photoshop_installs()
        hint = (
            f"Found installed Photoshop binary at {installs[0]}; launch Photoshop as the same "
            "Windows user/elevation level and retry."
            if installs
            else "Adobe Photoshop was not found in standard Program Files\\Adobe directories."
        )
        raise PhotoshopComError(
            "photoshop_com_dispatch_failed",
            f"Unable to connect to COM ProgID '{prog_id}': {last_exc}. {hint}",
            {"prog_id": prog_id, "installed_candidates": installs},
        )

    def do_javascript(self, code: str, document_id: int | None = None) -> str:
        """Execute ExtendScript via `DoJavaScript`, returning the stringified result."""
        activate_js = ""
        if document_id is not None:
            activate_js = (
                f"var __ps_target_id = {int(document_id)};\n"
                "var __ps_found = false;\n"
                "for (var __ps_i = 0; __ps_i < app.documents.length; __ps_i++) {\n"
                "  if (app.documents[__ps_i].id === __ps_target_id) {\n"
                "    app.activeDocument = app.documents[__ps_i];\n"
                "    __ps_found = true;\n"
                "    break;\n"
                "  }\n"
                "}\n"
                "if (!__ps_found) throw new Error('Document ID ' + __ps_target_id + ' is not open');\n"
            )

        wrapped = (
            "(function() {\n"
            "  var __ps_prev_dialogs = null;\n"
            "  try { __ps_prev_dialogs = app.displayDialogs; app.displayDialogs = DialogModes.NO; } catch (_e) {}\n"
            "  try {\n"
            f"    {activate_js}"
            "    var __ps_res = (function() {\n"
            f"{code}\n"
            "    })();\n"
            "    if (typeof __ps_res === 'undefined') return 'undefined';\n"
            "    if (__ps_res === null) return 'null';\n"
            "    var __ps_t = typeof __ps_res;\n"
            "    if (__ps_t === 'string' || __ps_t === 'number' || __ps_t === 'boolean') return String(__ps_res);\n"
            "    if (typeof __ps_res.toSource === 'function') return __ps_res.toSource();\n"
            "    return String(__ps_res);\n"
            "  } catch (__ps_err) {\n"
            "    var __ps_msg = (__ps_err && __ps_err.message) ? String(__ps_err.message) : String(__ps_err);\n"
            "    if (__ps_err && __ps_err.line) __ps_msg += ' (line ' + __ps_err.line + ')';\n"
            f"    return {_js_str(JSX_ERR_PREFIX)} + __ps_msg;\n"
            "  } finally {\n"
            "    try { if (__ps_prev_dialogs !== null) app.displayDialogs = __ps_prev_dialogs; } catch (_e) {}\n"
            "  }\n"
            "})();"
        )

        # Retry once if a stale COM proxy was disconnected (e.g. Photoshop restarted).
        for attempt in range(2):
            app = self._ensure_app()
            try:
                raw = app.DoJavaScript(wrapped)
                break
            except Exception as exc:
                self._reset()
                if attempt == 0 and self._is_disconnected_com_error(exc):
                    continue
                raise PhotoshopComError(
                    "photoshop_com_call_failed",
                    f"Photoshop DoJavaScript failed: {exc}",
                ) from exc

        result_str = "" if raw is None else str(raw)
        if result_str.startswith(JSX_ERR_PREFIX):
            err_msg = result_str[len(JSX_ERR_PREFIX) :].strip() or "ExtendScript execution error"
            raise PhotoshopComError("extendscript_error", err_msg)
        return result_str

    @staticmethod
    def _is_disconnected_com_error(exc: Exception) -> bool:
        text = str(exc).lower()
        return any(
            needle in text
            for needle in (
                "rpc server is unavailable",
                "disconnected",
                "-2147023174",
                "-2147417848",
                "0x800706ba",
                "0x80010108",
            )
        )

    def close(self) -> None:
        self._app = None
        if self._com_initialized and sys.platform == "win32":
            try:
                import pythoncom  # type: ignore[import-not-found]

                pythoncom.CoUninitialize()
            except Exception:
                pass
            self._com_initialized = False


def _validate_doc_id(args: dict[str, Any]) -> int | None:
    raw = args.get("document_id")
    if raw is None:
        return None
    if isinstance(raw, bool) or not isinstance(raw, int) or raw <= 0:
        raise PhotoshopComError(
            "invalid_argument",
            "'document_id' must be a positive integer or null.",
        )
    return raw


def _validate_unknown_keys(args: dict[str, Any], allowed: set[str], tool_name: str) -> None:
    unknown = sorted(k for k in args.keys() if k not in allowed)
    if unknown:
        raise PhotoshopComError(
            "invalid_argument",
            f"Unknown argument(s) for {tool_name}: {', '.join(unknown)}",
        )


def _tool_ok_json(payload: dict[str, Any]) -> dict[str, Any]:
    return {
        "content": [{"type": "text", "text": json.dumps(payload, ensure_ascii=False, indent=2)}],
        "structuredContent": payload,
    }


def _tool_err(err: PhotoshopComError) -> dict[str, Any]:
    payload = err.to_dict()
    return {
        "isError": True,
        "content": [{"type": "text", "text": json.dumps(payload, ensure_ascii=False, indent=2)}],
        "structuredContent": payload,
    }


def _parse_jsx_json(raw: str, context: str) -> dict[str, Any]:
    try:
        parsed = json.loads(raw)
    except json.JSONDecodeError as exc:
        raise PhotoshopComError(
            "invalid_jsx_json",
            f"{context} returned invalid JSON from Photoshop: {exc}",
            {"raw_excerpt": raw[:300]},
        ) from exc
    if not isinstance(parsed, dict):
        raise PhotoshopComError(
            "invalid_jsx_json",
            f"{context} returned unexpected non-object JSON payload.",
        )
    return parsed


def handle_execute_script(bridge: PhotoshopComBridge, args: dict[str, Any]) -> dict[str, Any]:
    _validate_unknown_keys(args, {"code", "document_id", "timeout_ms"}, "photoshop_execute_script")
    code = args.get("code")
    if not isinstance(code, str) or not code.strip():
        raise PhotoshopComError("invalid_argument", "'code' must be a non-empty string.")
    doc_id = _validate_doc_id(args)
    timeout_ms = args.get("timeout_ms")
    if timeout_ms is not None and (
        isinstance(timeout_ms, bool) or not isinstance(timeout_ms, int) or timeout_ms < 100
    ):
        raise PhotoshopComError("invalid_argument", "'timeout_ms' must be an integer >= 100.")

    result_str = bridge.do_javascript(code, document_id=doc_id)
    # Exact format expected by photoshop-mcp-rs/src/extendscript.rs
    return {
        "content": [{"type": "text", "text": "Custom script executed\nResult: " + result_str}]
    }


def handle_get_active_document(bridge: PhotoshopComBridge, args: dict[str, Any]) -> dict[str, Any]:
    _validate_unknown_keys(args, set(), "photoshop_get_active_document")
    jsx = (
        JSX_JSON_HELPER
        + r"""
if (!app.documents.length) {
  return __psJson({ ok: true, hasActiveDocument: false, document: null });
}
var d = app.activeDocument;
var fullName = null;
try { fullName = d.fullName.fsName; } catch (e) {}
var activeLayerName = null;
try { activeLayerName = d.activeLayer ? d.activeLayer.name : null; } catch (e) {}
var out = {
  ok: true,
  hasActiveDocument: true,
  document: {
    id: d.id,
    name: d.name,
    fullName: fullName,
    width: Math.round(d.width.as('px')),
    height: Math.round(d.height.as('px')),
    resolution: d.resolution,
    mode: String(d.mode),
    bitsPerChannel: String(d.bitsPerChannel),
    saved: Boolean(d.saved),
    layerCount: d.layers.length,
    activeLayerName: activeLayerName
  }
};
return __psJson(out);
"""
    )
    raw = bridge.do_javascript(jsx)
    return _tool_ok_json(_parse_jsx_json(raw, "photoshop_get_active_document"))


def handle_list_documents(bridge: PhotoshopComBridge, args: dict[str, Any]) -> dict[str, Any]:
    _validate_unknown_keys(args, set(), "photoshop_list_documents")
    jsx = (
        JSX_JSON_HELPER
        + r"""
var activeId = app.documents.length ? app.activeDocument.id : null;
var docs = [];
for (var i = 0; i < app.documents.length; i++) {
  var d = app.documents[i];
  var fullName = null;
  try { fullName = d.fullName.fsName; } catch (e) {}
  docs.push({
    id: d.id,
    name: d.name,
    fullName: fullName,
    width: Math.round(d.width.as('px')),
    height: Math.round(d.height.as('px')),
    resolution: d.resolution,
    mode: String(d.mode),
    saved: Boolean(d.saved),
    active: (activeId !== null && d.id === activeId)
  });
}
return __psJson({ ok: true, count: docs.length, activeDocumentId: activeId, documents: docs });
"""
    )
    raw = bridge.do_javascript(jsx)
    return _tool_ok_json(_parse_jsx_json(raw, "photoshop_list_documents"))


def handle_list_layers(bridge: PhotoshopComBridge, args: dict[str, Any]) -> dict[str, Any]:
    _validate_unknown_keys(
        args, {"document_id", "include_nested", "max_depth"}, "photoshop_list_layers"
    )
    doc_id = _validate_doc_id(args)
    include_nested = args.get("include_nested", True)
    if not isinstance(include_nested, bool):
        raise PhotoshopComError("invalid_argument", "'include_nested' must be a boolean.")
    max_depth = args.get("max_depth", 8)
    if isinstance(max_depth, bool) or not isinstance(max_depth, int) or not (1 <= max_depth <= 32):
        raise PhotoshopComError("invalid_argument", "'max_depth' must be an integer between 1 and 32.")

    jsx = (
        JSX_JSON_HELPER
        + f"var __includeNested = {'true' if include_nested else 'false'};\n"
        + f"var __maxDepth = {max_depth};\n"
        + r"""
if (!app.documents.length) {
  throw new Error('No open Photoshop document');
}
var d = app.activeDocument;
var total = 0;
function walk(collection, depth) {
  var out = [];
  for (var i = 0; i < collection.length; i++) {
    var lyr = collection[i];
    total++;
    var bounds = null;
    try {
      var b = lyr.bounds;
      bounds = [
        Math.round(b[0].as('px')),
        Math.round(b[1].as('px')),
        Math.round(b[2].as('px')),
        Math.round(b[3].as('px'))
      ];
    } catch (e) {}
    var kind = null;
    try { kind = lyr.typename === 'ArtLayer' ? String(lyr.kind) : 'LayerSet'; } catch (e) {}
    var item = {
      id: (typeof lyr.id === 'number') ? lyr.id : null,
      name: lyr.name,
      typename: lyr.typename,
      kind: kind,
      visible: Boolean(lyr.visible),
      opacity: (typeof lyr.opacity === 'number') ? lyr.opacity : null,
      blendMode: lyr.blendMode ? String(lyr.blendMode) : null,
      bounds: bounds
    };
    if (__includeNested && lyr.typename === 'LayerSet' && depth < __maxDepth) {
      item.children = walk(lyr.layers, depth + 1);
    }
    out.push(item);
  }
  return out;
}
var layers = walk(d.layers, 1);
return __psJson({
  ok: true,
  documentId: d.id,
  documentName: d.name,
  totalReturned: total,
  layers: layers
});
"""
    )
    raw = bridge.do_javascript(jsx, document_id=doc_id)
    return _tool_ok_json(_parse_jsx_json(raw, "photoshop_list_layers"))


def handle_save_document(bridge: PhotoshopComBridge, args: dict[str, Any]) -> dict[str, Any]:
    _validate_unknown_keys(args, {"document_id", "path", "as_copy"}, "photoshop_save_document")
    doc_id = _validate_doc_id(args)
    as_copy = args.get("as_copy", False)
    if not isinstance(as_copy, bool):
        raise PhotoshopComError("invalid_argument", "'as_copy' must be a boolean.")

    path_raw = args.get("path")
    target_path: Path | None = None
    ext = ""
    if path_raw is not None:
        if not isinstance(path_raw, str) or not path_raw.strip():
            raise PhotoshopComError("invalid_argument", "'path' must be a non-empty string.")
        target_path = Path(os.path.expanduser(path_raw.strip())).resolve()
        target_path.parent.mkdir(parents=True, exist_ok=True)
        ext = target_path.suffix.lower()

    if target_path is None:
        jsx = (
            JSX_JSON_HELPER
            + r"""
if (!app.documents.length) {
  throw new Error('No open Photoshop document');
}
var d = app.activeDocument;
d.save();
var fullName = null;
try { fullName = d.fullName.fsName; } catch (e) {}
return __psJson({ ok: true, saved: true, id: d.id, name: d.name, path: fullName, asCopy: false });
"""
        )
    else:
        path_lit = _js_str(str(target_path))
        ext_lit = _js_str(ext)
        copy_lit = "true" if as_copy else "false"
        jsx = (
            JSX_JSON_HELPER
            + f"var __targetPath = {path_lit};\n"
            + f"var __ext = {ext_lit};\n"
            + f"var __asCopy = {copy_lit};\n"
            + r"""
if (!app.documents.length) {
  throw new Error('No open Photoshop document');
}
var d = app.activeDocument;
var outFile = new File(__targetPath);
if (__ext === '.psb') {
  var desc = new ActionDescriptor();
  var psbDesc = new ActionDescriptor();
  psbDesc.putBoolean(stringIDToTypeID('maximizeCompatibility'), true);
  desc.putObject(charIDToTypeID('As  '), charIDToTypeID('Pht8'), psbDesc);
  desc.putPath(charIDToTypeID('In  '), outFile);
  desc.putBoolean(charIDToTypeID('Cpy '), __asCopy);
  desc.putBoolean(charIDToTypeID('LwCs'), true);
  executeAction(charIDToTypeID('save'), desc, DialogModes.NO);
} else if (__ext === '.png') {
  var pngOpts = new PNGSaveOptions();
  pngOpts.compression = 6;
  pngOpts.interlaced = false;
  d.saveAs(outFile, pngOpts, __asCopy, Extension.LOWERCASE);
} else if (__ext === '.jpg' || __ext === '.jpeg') {
  var jpgOpts = new JPEGSaveOptions();
  jpgOpts.quality = 10;
  jpgOpts.embedColorProfile = true;
  d.saveAs(outFile, jpgOpts, __asCopy, Extension.LOWERCASE);
} else if (__ext === '.tif' || __ext === '.tiff') {
  var tifOpts = new TiffSaveOptions();
  tifOpts.layers = true;
  d.saveAs(outFile, tifOpts, __asCopy, Extension.LOWERCASE);
} else {
  var psdOpts = new PhotoshopSaveOptions();
  psdOpts.layers = true;
  psdOpts.embedColorProfile = true;
  psdOpts.alphaChannels = true;
  psdOpts.annotations = true;
  psdOpts.spotColors = true;
  d.saveAs(outFile, psdOpts, __asCopy, Extension.LOWERCASE);
}
return __psJson({ ok: true, saved: true, id: d.id, name: d.name, path: outFile.fsName, asCopy: __asCopy });
"""
        )

    raw = bridge.do_javascript(jsx, document_id=doc_id)
    return _tool_ok_json(_parse_jsx_json(raw, "photoshop_save_document"))


def handle_export_png(bridge: PhotoshopComBridge, args: dict[str, Any]) -> dict[str, Any]:
    _validate_unknown_keys(
        args,
        {"path", "document_id", "compression", "interlaced", "as_copy"},
        "photoshop_export_png",
    )
    path_raw = args.get("path")
    if not isinstance(path_raw, str) or not path_raw.strip():
        raise PhotoshopComError("invalid_argument", "'path' must be a non-empty string.")
    doc_id = _validate_doc_id(args)
    compression = args.get("compression", 6)
    if isinstance(compression, bool) or not isinstance(compression, int) or not (0 <= compression <= 9):
        raise PhotoshopComError("invalid_argument", "'compression' must be an integer between 0 and 9.")
    interlaced = args.get("interlaced", False)
    if not isinstance(interlaced, bool):
        raise PhotoshopComError("invalid_argument", "'interlaced' must be a boolean.")
    as_copy = args.get("as_copy", True)
    if not isinstance(as_copy, bool):
        raise PhotoshopComError("invalid_argument", "'as_copy' must be a boolean.")

    target_path = Path(os.path.expanduser(path_raw.strip())).resolve()
    target_path.parent.mkdir(parents=True, exist_ok=True)

    jsx = (
        JSX_JSON_HELPER
        + f"var __outPath = {_js_str(str(target_path))};\n"
        + f"var __compression = {compression};\n"
        + f"var __interlaced = {'true' if interlaced else 'false'};\n"
        + f"var __asCopy = {'true' if as_copy else 'false'};\n"
        + r"""
if (!app.documents.length) {
  throw new Error('No open Photoshop document');
}
var src = app.activeDocument;
var w = Math.round(src.width.as('px'));
var h = Math.round(src.height.as('px'));
var outFile = new File(__outPath);
var copy = null;
try {
  copy = src.duplicate('__MCP_export_png__', true);
  if (copy.id === src.id) throw new Error('Failed to duplicate document for PNG export');
  if (copy.mode !== DocumentMode.RGB) copy.changeMode(ChangeMode.RGB);
  if (copy.bitsPerChannel !== BitsPerChannelType.EIGHT) copy.bitsPerChannel = BitsPerChannelType.EIGHT;
  var opts = new PNGSaveOptions();
  opts.compression = __compression;
  opts.interlaced = __interlaced;
  copy.saveAs(outFile, opts, __asCopy, Extension.LOWERCASE);
} finally {
  if (copy && copy.id !== src.id) {
    try { copy.close(SaveOptions.DONOTSAVECHANGES); } catch (_e) {}
  }
}
return __psJson({
  ok: true,
  exported: true,
  documentId: src.id,
  documentName: src.name,
  width: w,
  height: h,
  path: outFile.fsName
});
"""
    )
    raw = bridge.do_javascript(jsx, document_id=doc_id)
    payload = _parse_jsx_json(raw, "photoshop_export_png")
    try:
        if target_path.is_file():
            payload["bytes"] = target_path.stat().st_size
    except OSError:
        pass
    return _tool_ok_json(payload)


TOOL_HANDLERS = {
    "photoshop_execute_script": handle_execute_script,
    "photoshop_get_active_document": handle_get_active_document,
    "photoshop_list_documents": handle_list_documents,
    "photoshop_list_layers": handle_list_layers,
    "photoshop_save_document": handle_save_document,
    "photoshop_export_png": handle_export_png,
}


def _write_json_line(obj: dict[str, Any]) -> None:
    data = (json.dumps(obj, ensure_ascii=False, separators=(",", ":")) + "\n").encode("utf-8")
    sys.stdout.buffer.write(data)
    sys.stdout.buffer.flush()


def _jsonrpc_ok(req_id: Any, result: Any) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": req_id, "result": result}


def _jsonrpc_err(req_id: Any, code: int, message: str) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": req_id, "error": {"code": code, "message": message}}


def handle_message(bridge: PhotoshopComBridge, msg: Any) -> dict[str, Any] | None:
    if not isinstance(msg, dict):
        return _jsonrpc_err(None, -32600, "Invalid Request: expected JSON object")

    has_id = "id" in msg
    req_id = msg.get("id")
    method = msg.get("method")

    # Notifications have no id and MUST NOT receive a response.
    if not has_id:
        return None

    if not isinstance(req_id, (str, int)) or isinstance(req_id, bool):
        return _jsonrpc_err(None, -32600, "Invalid Request: id must be a string or number")

    if not isinstance(method, str) or not method:
        return _jsonrpc_err(req_id, -32600, "Invalid Request: missing or non-string method")

    params = msg.get("params")

    if method == "initialize":
        proto = DEFAULT_PROTOCOL_VERSION
        if isinstance(params, dict) and isinstance(params.get("protocolVersion"), str):
            proto = params["protocolVersion"]
        return _jsonrpc_ok(
            req_id,
            {
                "protocolVersion": proto,
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
                "capabilities": {"tools": {}},
                "instructions": SERVER_INSTRUCTIONS,
            },
        )

    if method == "ping":
        return _jsonrpc_ok(req_id, {})

    if method == "tools/list":
        return _jsonrpc_ok(req_id, {"tools": TOOLS})

    if method == "tools/call":
        if not isinstance(params, dict):
            return _jsonrpc_err(req_id, -32602, "Invalid params: tools/call requires object params")
        name = params.get("name")
        if not isinstance(name, str) or not name:
            return _jsonrpc_err(req_id, -32602, "Invalid params: tools/call requires non-empty 'name'")
        raw_args = params.get("arguments")
        if raw_args is None:
            args: dict[str, Any] = {}
        elif isinstance(raw_args, dict):
            args = raw_args
        else:
            return _jsonrpc_ok(
                req_id,
                _tool_err(
                    PhotoshopComError("invalid_argument", "Tool arguments must be a JSON object.")
                ),
            )

        handler = TOOL_HANDLERS.get(name)
        if handler is None:
            return _jsonrpc_ok(
                req_id,
                _tool_err(PhotoshopComError("unknown_tool", f"Unknown tool: '{name}'")),
            )

        try:
            result = handler(bridge, args)
        except PhotoshopComError as err:
            result = _tool_err(err)
        except Exception as exc:
            result = _tool_err(
                PhotoshopComError("internal_error", f"Unhandled error in {name}: {exc}")
            )
        return _jsonrpc_ok(req_id, result)

    return _jsonrpc_err(req_id, -32601, f"Method not found: {method}")


def run_stdio_server() -> int:
    bridge = PhotoshopComBridge()
    try:
        while True:
            raw_line = sys.stdin.buffer.readline()
            if not raw_line:
                break
            try:
                text = raw_line.decode("utf-8").strip()
            except UnicodeDecodeError:
                _write_json_line(_jsonrpc_err(None, -32700, "Parse error: invalid UTF-8"))
                continue
            if not text:
                continue
            try:
                msg = json.loads(text)
            except json.JSONDecodeError:
                _write_json_line(_jsonrpc_err(None, -32700, "Parse error: invalid JSON"))
                continue

            resp = handle_message(bridge, msg)
            if resp is not None:
                _write_json_line(resp)
    finally:
        bridge.close()
    return 0


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if args and args[0] in ("--version", "-V"):
        sys.stdout.write(f"{SERVER_NAME} {SERVER_VERSION}\n")
        return 0
    if args and args[0] in ("--help", "-h"):
        sys.stderr.write(
            f"{SERVER_NAME} {SERVER_VERSION} — Zero-Node Windows Photoshop COM MCP Server\n"
            "USAGE:\n"
            "  py -3.12 win_ps_com_mcp.py             Run JSON-RPC 2.0 MCP stdio server\n"
            "  py -3.12 win_ps_com_mcp.py --version   Print version\n"
        )
        return 0
    return run_stdio_server()


if __name__ == "__main__":
    raise SystemExit(main())
