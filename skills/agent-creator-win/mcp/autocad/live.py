"""Client for the native macOS AutoCAD Desktop Live Bridge (AcMcpBridge.bundle).

Communicates over a same-user Unix Domain Socket (`/tmp/autocad_mcp_bridge_<uid>.sock`)
with zero port conflicts, zero macOS Firewall dialogs, and zero GUI/Accessibility
automation.
"""
from __future__ import annotations

import glob
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path

import accore
import drawings
import render

BUNDLE_INSTALL_PATH = (
    Path.home() / "Library" / "Application Support" / "Autodesk"
    / "ApplicationAddins" / "AcMcpBridge.bundle"
)


class LiveBridgeError(RuntimeError):
    pass


def socket_path() -> str:
    env = os.environ.get("AUTOCAD_MCP_SOCKET")
    if env:
        trimmed = env.strip()
        if sys.platform == "win32":
            return trimmed[6:] if trimmed.startswith("tcp://") else trimmed
        return trimmed
    if sys.platform == "win32":
        return "127.0.0.1:18765"
    return f"/tmp/autocad_mcp_bridge_{os.getuid()}.sock"


def is_autocad_running() -> bool:
    if sys.platform == "win32":
        res = subprocess.run(
            ["tasklist", "/FI", "IMAGENAME eq acad.exe", "/FO", "CSV", "/NH"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        return res.returncode == 0 and "acad.exe" in (res.stdout or "").lower()
    if sys.platform != "darwin":
        return False
    return subprocess.run(
        ["pgrep", "-x", "AutoCAD"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    ).returncode == 0


def find_autocad_app() -> str | None:
    if sys.platform == "win32":
        override = os.environ.get("AUTOCAD_APP", "").strip()
        if override:
            p = Path(override)
            if p.is_file():
                return str(p)
            if (p / "acad.exe").is_file():
                return str(p / "acad.exe")
        for key in ("ACCORECONSOLE_BIN", "CAD_ACCORECONSOLE"):
            ac = os.environ.get(key, "").strip()
            if ac and (Path(ac).parent / "acad.exe").is_file():
                return str(Path(ac).parent / "acad.exe")
        matches = []
        for var in ("ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"):
            root = os.environ.get(var)
            if root:
                matches.extend(glob.glob(str(Path(root) / "Autodesk" / "AutoCAD *" / "acad.exe")))
        matches = sorted(set(matches), reverse=True)
        return matches[0] if matches else None
    if sys.platform != "darwin":
        return None
    override = os.environ.get("AUTOCAD_APP")
    if override and (Path(override) / "Contents" / "MacOS" / "AutoCAD").is_file():
        return override
    matches = sorted(
        (
            p for p in glob.glob("/Applications/Autodesk/AutoCAD */AutoCAD *.app")
            if (Path(p) / "Contents" / "MacOS" / "AutoCAD").is_file()
        ),
        reverse=True,
    )
    return matches[0] if matches else None


def rpc(method: str, params: dict | None = None, timeout: float = 30.0) -> dict:
    """Send one JSON-RPC request to the live AutoCAD Desktop bridge."""
    if not 0 < timeout <= 3600:
        raise ValueError("Invalid live bridge timeout")
    sock_file = socket_path()
    payload = dict(params or {})
    payload["method"] = method
    payload.setdefault("timeout_ms", int(max(500, timeout * 1000)))

    if sys.platform == "win32":
        host, sep, port_str = sock_file.rpartition(":")
        host = host or "127.0.0.1"
        port = int(port_str) if sep and port_str.isdigit() else 18765
        s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        s.settimeout(timeout + 5.0)
        try:
            s.connect((host, port))
        except OSError as e:
            s.close()
            raise LiveBridgeError(
                f"Cannot connect to Windows AutoCAD COM bridge at {host}:{port} ({e}). "
                "Start win_com_bridge.py or use cad-dxf-rs.exe which auto-launches it."
            ) from e
    else:
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.settimeout(timeout + 5.0)
        try:
            s.connect(sock_file)
        except (FileNotFoundError, ConnectionRefusedError, OSError) as e:
            s.close()
            if not BUNDLE_INSTALL_PATH.exists():
                raise LiveBridgeError(
                    f"AcMcpBridge.bundle is not installed at {BUNDLE_INSTALL_PATH}. "
                    "Run bridge/build_and_install.sh and restart AutoCAD."
                ) from e
            if is_autocad_running():
                raise LiveBridgeError(
                    "AutoCAD Desktop is running, but the live bridge socket is not active yet. "
                    "If AutoCAD is still on the Start Page, open or create any drawing (or pass "
                    "auto_launch=True) to trigger AcMcpBridge autoload."
                ) from e
            raise LiveBridgeError(
                "AutoCAD Desktop is not running. Launch AutoCAD (or call "
                "autocad_live_status(auto_launch=True)) to connect."
            ) from e

    try:
        raw = (json.dumps(payload, ensure_ascii=False) + "\n").encode("utf-8")
        s.sendall(raw)
        chunks = bytearray()
        while True:
            part = s.recv(65536)
            if not part:
                break
            chunks.extend(part)
            if b"\n" in part:
                break
    except socket.timeout as e:
        raise LiveBridgeError(
            f"Live bridge RPC '{method}' timed out after {timeout}s."
        ) from e
    finally:
        s.close()

    text = chunks.decode("utf-8", "replace").strip()
    if not text:
        raise LiveBridgeError(f"Empty response from live bridge for '{method}'")
    line = text.splitlines()[0]
    try:
        parsed = json.loads(line)
    except json.JSONDecodeError as e:
        raise LiveBridgeError(f"Malformed JSON from live bridge: {line[:300]}") from e
    if not isinstance(parsed, dict):
        raise LiveBridgeError(f"Malformed non-object JSON from live bridge: {line[:300]}")
    return parsed


def _resolve_template(template: str) -> str:
    """Resolve a bare template name like 'acadiso.dwt' to its installed full path if present."""
    if not template:
        return ""
    p = Path(template).expanduser()
    if p.is_file():
        return str(p.resolve())
    if sys.platform == "darwin" and "/" not in template:
        patterns = [
            str(Path.home() / f"Library/Application Support/Autodesk/AutoCAD */R*/local/@zh_CN@/Template/{template}"),
            str(Path.home() / f"Library/Application Support/Autodesk/AutoCAD */R*/local/@en@/Template/{template}"),
            str(Path.home() / f"Library/Application Support/Autodesk/AutoCAD */R*/local/*/Template/{template}"),
        ]
        for pat in patterns:
            matches = sorted(glob.glob(pat), reverse=True)
            if matches:
                return matches[0]
    return template


def launch_autocad(path: str = "", wait_timeout: float = 35.0) -> dict:
    """Launch AutoCAD for Mac in the background (-g) and wait for the live bridge."""
    app = find_autocad_app()
    if not app:
        raise LiveBridgeError("AutoCAD for Mac application bundle not found under /Applications/Autodesk/.")
    if not BUNDLE_INSTALL_PATH.exists():
        raise LiveBridgeError(
            f"AcMcpBridge.bundle is not installed at {BUNDLE_INSTALL_PATH}. "
            "Run bridge/build_and_install.sh first."
        )

    temp_bootstrap: Path | None = None
    open_target = path
    if not open_target:
        # Opening acadiso.dwt directly starts AutoCAD with a clean metric Drawing1.dwg
        # and triggers AcMcpBridge autoload without temp DXF files or log clutter.
        dwt = _resolve_template("acadiso.dwt")
        if dwt and Path(dwt).is_file():
            open_target = dwt
        else:
            temp_bootstrap = Path(tempfile.gettempdir()) / f"acmcp_bootstrap_{os.getuid()}.dxf"
            temp_bootstrap.write_bytes(drawings.blank_dxf_bytes("R2010"))
            open_target = str(temp_bootstrap)

    subprocess.run(["open", "-g", "-a", app, open_target], check=True)

    deadline = time.monotonic() + wait_timeout
    last_err = ""
    while time.monotonic() < deadline:
        try:
            st = rpc("ping", timeout=8.0)
            if st.get("ok") and st.get("doc_count", 0) >= 1:
                time.sleep(0.5)  # allow startup script / UI init to settle
                if temp_bootstrap is not None:
                    tpl = _resolve_template("acadiso.dwt")
                    new_res = rpc("new_document", {"template": tpl}, timeout=15.0)
                    if new_res.get("ok"):
                        rpc("close_document", {"path": str(temp_bootstrap.resolve())}, timeout=10.0)
                    try:
                        temp_bootstrap.unlink(missing_ok=True)
                    except OSError:
                        pass
                return status(auto_launch=False)
        except LiveBridgeError as e:
            last_err = str(e)
        time.sleep(0.5)

    raise LiveBridgeError(
        f"AutoCAD launched ({app}), but live bridge did not respond within {wait_timeout}s: {last_err}"
    )


def status(auto_launch: bool = False) -> dict:
    """Return live Desktop bridge status, active document, and key system variables."""
    try:
        st = rpc("ping", timeout=5.0)
    except LiveBridgeError as e:
        if auto_launch:
            return launch_autocad()
        return {
            "ok": False,
            "connected": False,
            "autocad_running": is_autocad_running(),
            "bundle_installed": BUNDLE_INSTALL_PATH.exists(),
            "socket": socket_path(),
            "error": str(e),
        }

    st["connected"] = True
    st["bundle_installed"] = BUNDLE_INSTALL_PATH.exists()
    units = st.get("insunits", -1)
    if isinstance(units, int) and units >= 0:
        st["units_name"] = drawings.UNIT_NAMES.get(units, f"Unknown({units})")
    if st.get("doc_count", 0) > 0 and st.get("cmdactive", 0) == 0:
        try:
            r = rpc("eval_fast", {"code": '(getvar "CTAB")'}, timeout=5.0)
            if r.get("ok"):
                st["ctab"] = r.get("result")
        except LiveBridgeError:
            pass
    return st


def _wait_doc_ready(timeout: float = 10.0) -> None:
    """Wait until a newly opened/created document finishes editor & LISP startup."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            r = rpc("eval_fast", {"code": '(getvar "DWGNAME")'}, timeout=3.0)
            if r.get("ok") and r.get("result"):
                time.sleep(0.35)
                return
        except LiveBridgeError:
            pass
        time.sleep(0.2)


def documents(
    action: str = "list",
    path: str = "",
    title: str = "",
    index: int = -1,
    template: str = "acadiso.dwt",
    timeout: float = 30.0,
) -> dict:
    """List, open, create, activate, or close documents in live AutoCAD Desktop."""
    act = action.strip().lower()
    if act == "list":
        return rpc("list_documents", timeout=timeout)
    if act == "open":
        if not path:
            return {"ok": False, "error": "action='open' requires 'path'"}
        if accore.is_dir_like_path(path):
            return {"ok": False, "error": f"Input path is a directory: {path}"}
        try:
            p = accore.resolve_strict_input(path)
        except OSError:
            return {"ok": False, "error": f"Drawing file not found: {path}"}
        if not p.is_file():
            return {"ok": False, "error": f"Drawing file not found: {p}"}
        res = rpc("open_document", {"path": str(p)}, timeout=timeout)
        if res.get("ok"):
            _wait_doc_ready(min(timeout, 15.0))
        return res
    if act == "new":
        res = rpc("new_document", {"template": _resolve_template(template)}, timeout=timeout)
        if res.get("ok"):
            _wait_doc_ready(min(timeout, 15.0))
        return res
    if act == "activate":
        params: dict = {}
        if path:
            params["path"] = str(Path(path).expanduser().resolve())
        if title:
            params["title"] = title
        if index >= 0:
            params["index"] = index
        return rpc("activate_document", params, timeout=timeout)
    if act == "close":
        params = {}
        if path:
            params["path"] = str(Path(path).expanduser().resolve())
        if title:
            params["title"] = title
        if index >= 0:
            params["index"] = index
        return rpc("close_document", params, timeout=timeout)
    return {
        "ok": False,
        "error": f"Unsupported action {action!r}. Use one of: list, open, new, activate, close.",
    }


def run_lisp(code: str, undo_group: bool = True, fast: bool = False, timeout: float = 60.0) -> dict:
    """Execute AutoLISP inside the currently active AutoCAD Desktop document."""
    if fast:
        return rpc("eval_fast", {"code": code}, timeout=timeout)
    return rpc(
        "run_lisp",
        {"code": code, "undo_group": undo_group, "cancel_on_timeout": True},
        timeout=timeout,
    )


_DOC_INFO_LISP = r"""
((lambda (/ lay_list row layouts blocks xrefs m_counts c_counts
            ss i n ed tp proxy_cnt cur_tab)
  (setq cur_tab (getvar "CTAB"))

  ;; Layers: (name color linetype flags_int)
  (setq lay_list nil row (tblnext "LAYER" T))
  (while row
    (setq lay_list (cons (list (cdr (assoc 2 row))
                               (cdr (assoc 62 row))
                               (cdr (assoc 6 row))
                               (cdr (assoc 70 row)))
                         lay_list)
          row (tblnext "LAYER")))
  (setq lay_list (reverse lay_list))

  ;; Layouts
  (setq layouts nil)
  (foreach p (dictsearch (namedobjdict) "ACAD_LAYOUT")
    (if (= (car p) 3) (setq layouts (cons (cdr p) layouts))))
  (setq layouts (reverse layouts))

  ;; Blocks & XREFs
  (setq blocks nil xrefs nil row (tblnext "BLOCK" T))
  (while row
    (setq bn (cdr (assoc 2 row))
          bf (cdr (assoc 70 row))
          xp (cdr (assoc 1 row)))
    (if (and bn (/= (substr bn 1 1) "*"))
      (if (> (logand bf 4) 0)
        (setq xrefs (cons (list bn (if xp xp "") (> (logand bf 8) 0)) xrefs))
        (setq blocks (cons bn blocks))))
    (setq row (tblnext "BLOCK")))
  (setq blocks (reverse blocks) xrefs (reverse xrefs))

  ;; Entity counts helper
  (defun _count_ss (ss / m i n ed tp pair)
    (setq m nil)
    (if ss
      (progn
        (setq i 0 n (sslength ss))
        (while (< i n)
          (setq ed (entget (ssname ss i))
                tp (cdr (assoc 0 ed))
                pair (assoc tp m))
          (if pair
            (setq m (subst (cons tp (1+ (cdr pair))) pair m))
            (setq m (cons (cons tp 1) m)))
          (setq i (1+ i)))))
    m)

  (setq m_counts (_count_ss (ssget "_X" '((410 . "Model"))))
        c_counts (_count_ss (ssget "_X" (list (cons 410 cur_tab))))
        all_ss   (ssget "_X")
        px_ss    (ssget "_X" '((0 . "ACAD_PROXY_ENTITY"))))

  (list
    (getvar "DWGPREFIX")
    (getvar "DWGNAME")
    cur_tab
    (getvar "TILEMODE")
    (getvar "CVPORT")
    (getvar "INSUNITS")
    (getvar "VIEWCTR")
    (getvar "VIEWSIZE")
    (getvar "EXTMIN")
    (getvar "EXTMAX")
    layouts
    lay_list
    m_counts
    c_counts
    (if all_ss (sslength all_ss) 0)
    (if px_ss (sslength px_ss) 0)
    blocks
    xrefs)))
"""


def _pairs_to_dict(pairs) -> dict[str, int]:
    out: dict[str, int] = {}
    if not isinstance(pairs, list):
        return out
    for item in pairs:
        if isinstance(item, list) and len(item) == 2 and isinstance(item[0], str):
            out[item[0]] = int(item[1])
    return dict(sorted(out.items(), key=lambda kv: -kv[1]))


def doc_info(timeout: float = 20.0) -> dict:
    """Inspect the active open drawing in AutoCAD Desktop cleanly via eval_fast."""
    res = rpc("eval_fast", {"code": _DOC_INFO_LISP}, timeout=timeout)
    if not res.get("ok"):
        return res
    r = res.get("result")
    if not isinstance(r, list) or len(r) < 18:
        return {"ok": False, "error": f"Unexpected doc_info payload: {r!r}"}

    (dwgprefix, dwgname, ctab, tilemode, cvport, insunits,
     viewctr, viewsize, extmin, extmax,
     layouts, lay_list, m_counts, c_counts,
     total_entities, proxy_count, blocks, xrefs) = r[:18]

    layers = []
    for item in (lay_list or []):
        if isinstance(item, list) and len(item) >= 4:
            color = int(item[1]) if item[1] is not None else 7
            flags = int(item[3]) if item[3] is not None else 0
            layers.append({
                "name": item[0],
                "color": abs(color),
                "on": color >= 0,
                "linetype": item[2] or "Continuous",
                "frozen": bool(flags & 1),
                "locked": bool(flags & 4),
            })

    xref_list = []
    for x in (xrefs or []):
        if isinstance(x, list) and len(x) >= 3:
            xref_list.append({"name": x[0], "path": x[1], "is_overlay": bool(x[2])})

    units_int = int(insunits) if insunits is not None else 0
    full_path = os.path.join(dwgprefix or "", dwgname or "") if dwgprefix else (dwgname or "")
    out = {
        "ok": True,
        "full_path": full_path,
        "dwgprefix": dwgprefix,
        "dwgname": dwgname,
        "ctab": ctab,
        "tilemode": tilemode,
        "cvport": cvport,
        "insunits": units_int,
        "units_name": drawings.UNIT_NAMES.get(units_int, f"Unknown({units_int})"),
        "view": {"center": viewctr, "size": viewsize},
        "extents": {"min": extmin, "max": extmax},
        "layouts": layouts or [],
        "layers": layers,
        "model_entity_counts": _pairs_to_dict(m_counts),
        "current_space_entity_counts": _pairs_to_dict(c_counts),
        "total_entities": int(total_entities or 0),
        "proxy_entity_count": int(proxy_count or 0),
        "blocks": sorted(blocks or []),
        "xrefs": xref_list,
    }
    if out["proxy_entity_count"] > 0:
        out["proxy_warning"] = (
            f"Drawing contains {out['proxy_entity_count']} ACAD_PROXY_ENTITY objects."
        )
    return out


def get_selection(max_entities: int = 200, timeout: float = 20.0) -> dict:
    """Read entities currently selected on screen in AutoCAD Desktop via native acedSSGetFirst.

    Runs directly in Application Context so it NEVER clears or disturbs the user's
    on-screen grips/selection highlight.
    """
    limit = max(1, min(int(max_entities), 2000))
    return rpc("get_selection", {"max_entities": limit}, timeout=timeout)


def _find_autocad_window_id(pid: int) -> int | None:
    """Locate the main AutoCAD document window CGWindowID on macOS via Swift/CoreGraphics."""
    swift_code = f"""
import CoreGraphics
let opts: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
if let list = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]] {{
    var bestId = 0
    var bestArea = 0.0
    for w in list {{
        guard let ownerPid = w[kCGWindowOwnerPID as String] as? Int, ownerPid == {pid},
              let layer = w[kCGWindowLayer as String] as? Int, layer == 0,
              let bounds = w[kCGWindowBounds as String] as? [String: Any],
              let width = bounds["Width"] as? Double,
              let height = bounds["Height"] as? Double,
              let wid = w[kCGWindowNumber as String] as? Int else {{ continue }}
        let area = width * height
        if area > bestArea && width > 200 && height > 200 {{
            bestArea = area
            bestId = wid
        }}
    }}
    if bestId > 0 {{ print(bestId) }}
}}
"""
    try:
        proc = subprocess.run(
            ["swift", "-"],
            input=swift_code,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=10,
        )
        out = proc.stdout.strip()
        return int(out) if out.isdigit() else None
    except Exception:
        return None


def snapshot(
    output_path: str = "",
    mode: str = "dxf_preview",
    mono: bool = False,
    layout: str = "",
    dpi: int = 150,
    timeout: float = 40.0,
) -> dict:
    """Capture a visual snapshot of the live open drawing in AutoCAD Desktop.

    Modes:
      - "dxf_preview" (default): Exports a temporary DXF snapshot via live DXFOUT
        (never modifies the user's open drawing) and renders a high-contrast
        white-paper PNG/SVG using render.py. Works with zero Screen Recording
        permissions and supports both Model and PaperSpace layouts.
      - "window": Captures the live AutoCAD 2027 macOS window directly via
        `screencapture -x -o -l <windowID>` (shows exact live zoom, 3D shading,
        XREFs, and fonts; requires macOS Screen Recording permission).
    """
    mode_norm = mode.strip().lower()
    out_dir = Path(tempfile.gettempdir()) / "cadmcp_snapshots"
    if not output_path:
        out_path = str(out_dir / f"live_{uuid.uuid4().hex[:8]}.png")
    else:
        raw = os.fspath(output_path)
        if raw.endswith(("/", os.sep, "/.", "/..")) or raw in (".", ".."):
            return {"ok": False, "error": f"Output path is a directory: {output_path}"}
        out_path = str(Path(raw).expanduser().absolute())
    if mode_norm not in ("window", "dxf_preview"):
        return {"ok": False, "error": f"Unsupported snapshot mode {mode!r}"}
    allowed = (".png",) if mode_norm == "window" else (".png", ".svg")
    if Path(out_path).suffix.lower() not in allowed:
        return {"ok": False, "error": f"Expected a snapshot format in {allowed}"}

    if mode_norm == "window":
        st = status(auto_launch=False)
        if not st.get("ok"):
            return st
        pid = int(st.get("pid", 0))
        wid = _find_autocad_window_id(pid)
        if not wid:
            return {
                "ok": False,
                "error": (
                    "Could not find an on-screen AutoCAD window (it may be minimized or hidden). "
                    "Use mode='dxf_preview' for headless rendering or unminimize AutoCAD."
                ),
            }
        with tempfile.TemporaryDirectory(prefix="cadwindow") as td:
            frame = Path(td) / "snapshot.png"
            proc = subprocess.run(
                ["screencapture", "-x", "-o", "-l", str(wid), str(frame)],
                capture_output=True, text=True, timeout=15,
            )
            data = frame.read_bytes() if frame.is_file() else b""
            if proc.returncode or not data.startswith(b"\x89PNG\r\n\x1a\n"):
                return {"ok": False, "error": f"Window capture failed: {proc.stderr.strip()}"}
            saved = accore.atomic_write_bytes(out_path, data)
        return {
            "ok": True,
            "mode": "window",
            "window_id": wid,
            "path": saved["path"],
            "bytes": saved["bytes"],
        }

    if mode_norm == "dxf_preview":
        target_layout = layout
        if not target_layout:
            r_ctab = rpc("eval_fast", {"code": '(getvar "CTAB")'}, timeout=10.0)
            target_layout = r_ctab.get("result") or "Model"

        with tempfile.TemporaryDirectory(prefix="cadmcp_snap_") as td:
            tmp_dxf = Path(td) / "live_snap.dxf"
            esc = accore.lisp_escape(tmp_dxf.as_posix())
            exp = run_lisp(
                f'(command "_.DXFOUT" "{esc}" "16") T',
                undo_group=False,
                fast=False,
                timeout=timeout,
            )
            if not exp.get("ok") or not tmp_dxf.is_file():
                return {
                    "ok": False,
                    "error": f"Live DXFOUT snapshot failed: {exp.get('error') or 'no file produced'}",
                }
            rendered = render.preview(
                tmp_dxf,
                out_path,
                layout=target_layout,
                mono=mono,
                dpi=dpi,
            )
            rendered["mode"] = "dxf_preview"
            return rendered

    return {"ok": False, "error": f"Unsupported snapshot mode {mode!r}. Use 'dxf_preview' or 'window'."}
