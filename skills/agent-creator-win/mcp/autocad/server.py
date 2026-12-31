# /// script
# requires-python = ">=3.10"
# dependencies = ["mcp>=2,<3", "ezdxf>=1.0", "Pillow", "matplotlib"]
# ///
"""Unified MCP server for CAD work with three composable engines:

1. drawing_*       - ezdxf file engine (timeout-isolated warm worker, read cache,
                     atomic saves, PaperSpace layouts/XREF/audit summary, and
                     high-contrast SVG/PNG visual preview).
2. autocad_*       - Headless AcCoreConsole engine (native macOS AutoCAD for Mac
                     AND Windows support, UTF-8/stderr handling, cwd log isolation,
                     relative XREF/CTB sibling staging, atomic save, and readback
                     verification).
3. autocad_live_*  - Native AutoCAD for Mac Desktop Live Bridge (AcMcpBridge.bundle
                     CRX plugin over a local Unix Domain Socket): inspect & edit
                     currently open drawings, read on-screen user selections,
                     manage open tabs, run undo-grouped AutoLISP commands, and
                     capture visual snapshots without GUI/Accessibility hacks.

Run standalone:  python server.py
"""
import os
import re
import sys
import tempfile
from pathlib import Path

from mcp.server.mcpserver import MCPServer

import accore
import drawings
import live
import render

mcp = MCPServer("autocad")

SENTINEL = "CADMCP|"
DXF_PRECISION = "16"
DWG_HEADERS = {"R14": b"AC1014", "2000": b"AC1015", "2004": b"AC1018", "2007": b"AC1021",
               "2010": b"AC1024", "2013": b"AC1027", "2018": b"AC1032"}
DWG_VERSIONS = set(DWG_HEADERS)

# Platform-safe AutoLISP prelude:
# - Never call (vl-load-com) on macOS (ActiveX/COM is Windows-only and throws a
#   fatal AutoLISP error on AutoCAD for Mac).
# - Avoid vl-string-translate dependency glitches; normalize newlines safely.
PRELUDE_WIN = r"""(vl-load-com)
(setvar "FILEDIA" 0)
(setvar "CMDDIA" 0)
(setq cad-dir "{gdir}/")
(setq cad-in  "{gdir}/{inname}")
(setq cad-out "{gdir}/{outname}")
(setq cad-save {save})
(defun cad-emit (s)
  (setq s (if (= (type s) 'STR) s (vl-princ-to-string s)))
  (setq s (vl-string-translate (strcat (chr 10) (chr 13)) "  " s))
  (princ (strcat (chr 10) "CADMCP|" s (chr 10))))
"""

PRELUDE_MAC = r"""(setvar "FILEDIA" 0)
(setvar "CMDDIA" 0)
(setq cad-dir "{gdir}/")
(setq cad-in  "{gdir}/{inname}")
(setq cad-out "{gdir}/{outname}")
(setq cad-save {save})
(defun cad-emit (s)
  (setq s (if (= (type s) 'STR) s (vl-princ-to-string s)))
  (setq s (vl-string-translate (strcat (chr 10) (chr 13)) "  " s))
  (princ (strcat (chr 10) "CADMCP|" s (chr 10))))
"""

EPILOGUE = r"""
(if cad-save
  (if (= (strcase "{ver}") "DXF")
    (command "_.SAVEAS" "DXF" "{prec}" cad-out)
    (command "_.SAVEAS" "{ver}" cad-out)))
(princ (strcat (chr 10) "CADMCP|__DONE__" (chr 10)))
"""

READBACK_LISP = r"""
(princ (strcat "\n__CAD_INSUNITS=" (itoa (getvar "INSUNITS")) "\n"))
(princ (strcat "\n__CAD_TOTAL=" (itoa (if (setq _ss (ssget "_X")) (sslength _ss) 0)) "\n"))
(princ (strcat "\n__CAD_MODEL=" (itoa (if (setq _ss (ssget "_X" '((410 . "Model")))) (sslength _ss) 0)) "\n"))
(setq _lcnt 0)
(foreach _p (dictsearch (namedobjdict) "ACAD_LAYOUT")
  (if (= (car _p) 3)
    (progn
      (setq _lcnt (1+ _lcnt))
      (princ (strcat "\n__CAD_LAYOUT=" (cdr _p) "\n")))))
(princ (strcat "\n__CAD_LAYOUT_COUNT=" (itoa _lcnt) "\n"))
"""


def _parse_readback(output: str) -> dict:
    output = output.replace("\r\n", "\n")
    counts = {}
    for marker, key in (
        ("INSUNITS", "insunits"),
        ("TOTAL", "total_entities"),
        ("MODEL", "model_entities"),
        ("LAYOUT_COUNT", "layout_count"),
    ):
        m = re.search(rf"^__CAD_{marker}=([0-9]+)$", output, re.MULTILINE)
        if not m:
            raise accore.ToolError(f"Missing {marker} in AutoCAD readback")
        counts[key] = int(m.group(1))
    layouts = re.findall(r"^__CAD_LAYOUT=([^\r\n]+)$", output, re.MULTILINE)
    expected = counts.pop("layout_count")
    if len(layouts) != expected or "model" not in {x.casefold() for x in layouts}:
        raise accore.ToolError(f"Incomplete AutoCAD layout readback: {layouts!r}")
    counts["layouts"] = layouts
    return counts


def _readback_drawing(accore_bin: str, drawing_path: Path, wdir: Path, timeout: int) -> dict:
    scr = wdir / "verify_readback.scr"
    scr.write_text(READBACK_LISP + "\n_.QUIT\n", encoding="utf-8")
    rc, out, _ = accore.run(
        [accore_bin, "/i", str(drawing_path), "/s", str(scr), "/readonly"],
        timeout=timeout,
        cwd=wdir,
        merge_stderr=not accore.IS_WINDOWS,
    )
    if rc != 0:
        raise accore.ToolError(f"Readback AcCoreConsole exited {rc}: {out[-600:]}")
    return _parse_readback(out)


def _validate_output_extension(output_path: str, dwg_version: str) -> None:
    if not output_path:
        return
    ver = dwg_version.strip().upper()
    suffix = Path(output_path).suffix.lower()
    if ver == "DXF":
        if suffix != ".dxf":
            raise accore.ToolError(
                f"dwg_version='DXF' requires a .dxf output path, got {output_path!r}"
            )
    else:
        if ver not in DWG_VERSIONS:
            raise accore.ToolError(
                f"Unsupported dwg_version {dwg_version!r}; use 'DXF' or one of {sorted(DWG_VERSIONS)}"
            )
        if suffix != ".dwg":
            raise accore.ToolError(
                f"dwg_version={ver!r} writes binary DWG and requires a .dwg output path, got {output_path!r}"
            )


# ===========================================================================
# Engine 1: ezdxf File Engine (drawing_*)
# ===========================================================================

@mcp.tool()
def drawing_run(
    code: str,
    path: str = "",
    save_as: str = "",
    dxfversion: str = "R2010",
    timeout: int = 60,
) -> dict:
    """Create, query, or edit a DXF drawing using Python + ezdxf.

    Runs in an isolated warm worker subprocess with real timeout enforcement
    (runaway code cannot freeze the MCP server) and atomic file saves.

    Pre-bound names inside `code`:
        doc          ezdxf Drawing (opened from `path`, or a new empty one)
        msp          doc.modelspace()
        ezdxf        the module itself
        emit(*args)  collect values; returned in "emitted"

    Args:
        code: Python source, e.g. msp.add_line((0,0),(100,0))
        path: existing .dxf to open. Empty creates a new drawing.
        save_as: .dxf to write atomically. Empty means do not save.
        dxfversion: format for a NEW drawing (R12..R2018; default R2010).
        timeout: max execution seconds before terminating worker (default 60).
    """
    try:
        return drawings.run_isolated(code, path, save_as, dxfversion, timeout=timeout)
    except Exception as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}


@mcp.tool()
def drawing_summary(
    path: str,
    include_layouts: bool = True,
    include_layers_detail: bool = True,
    include_audit: bool = False,
    compute_extents: bool = True,
    timeout: int = 60,
) -> dict:
    """Rich structural overview of a DXF drawing: units, ModelSpace entities,
    PaperSpace layouts & viewports, detailed layer states (color/lineweight/on/
    frozen/locked), blocks, XREFs, proxy entity count, extents, and optional audit.

    Uses a cached read-only document inside the warm worker for fast repeat queries.
    Set `compute_extents=False` on very large DXFs for instant inspection.
    """
    try:
        return drawings.summary_isolated(
            path,
            include_layouts=include_layouts,
            include_layers_detail=include_layers_detail,
            include_audit=include_audit,
            compute_extents=compute_extents,
            timeout=timeout,
        )
    except Exception as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}


@mcp.tool()
def drawing_preview(
    path: str,
    output_path: str = "",
    layout: str = "Model",
    mono: bool = False,
    dpi: int = 150,
    width_in: float = 16.0,
    height_in: float = 12.0,
    stroke_px: float = 1.4,
) -> dict:
    """Render a DXF drawing (ModelSpace or any named PaperSpace layout) to a
    high-contrast white-paper PNG or SVG preview for visual inspection.

    Automatically remaps dark-screen ACI colors (yellow, cyan, green, light grey)
    for clear legibility on white paper without modifying the source DXF.

    Args:
        path: source .dxf file path.
        output_path: target .png or .svg path (defaults to a temp .png path).
        layout: "Model" (default) or any PaperSpace layout name.
        mono: True for black-and-white monochrome (like monochrome.ctb).
        dpi: raster resolution for .png output (default 150).
        width_in: figure width in inches for .png output.
        height_in: figure height in inches for .png output.
        stroke_px: minimum stroke width in pixels for .svg output.
    """
    try:
        return render.preview(
            path,
            output_path,
            layout=layout,
            mono=mono,
            dpi=dpi,
            width_in=width_in,
            height_in=height_in,
            stroke_px=stroke_px,
        )
    except Exception as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}


# ===========================================================================
# Engine 2: Headless Native AutoCAD Engine (AcCoreConsole - macOS & Windows)
# ===========================================================================

@mcp.tool()
def autocad_status() -> dict:
    """Check availability of BOTH headless AcCoreConsole and live Desktop AutoCAD bridge."""
    st: dict = {
        "platform": sys.platform,
        "python": sys.version.split()[0],
        "headless": {"runs_on": "this machine, as an isolated child process"},
    }
    try:
        bin_path = accore.find_accoreconsole()
        st["accoreconsole"] = bin_path  # backward-compatible top-level key
        st["headless"]["available"] = True
        st["headless"]["accoreconsole"] = bin_path
        st["headless"]["encoding"] = accore.default_encoding()
    except accore.ToolError as e:
        st["accoreconsole"] = None
        st["headless"]["available"] = False
        st["headless"]["error"] = str(e)

    if accore.IS_WINDOWS and st.get("accoreconsole"):
        try:
            _, out, _ = accore.run([
                "powershell.exe", "-NoProfile", "-Command",
                "(Get-ItemProperty 'HKLM:\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion')"
                ".EditionID",
            ])
            st["windows_edition"] = out.strip()
        except Exception:
            pass

    st["live_desktop"] = live.status(auto_launch=False)
    return st


@mcp.tool()
def autocad_accoreconsole_switches() -> dict:
    """Return AcCoreConsole's real /? usage output on this platform."""
    try:
        accore_bin = accore.find_accoreconsole()
    except accore.ToolError as e:
        return {"ok": False, "error": str(e)}
    _, wdir = accore.mkwork()
    try:
        rc, out, err = accore.run(
            [accore_bin, "/?"],
            timeout=30,
            cwd=wdir,
            merge_stderr=not accore.IS_WINDOWS,
            stdin_bytes=b"_.QUIT\n" if not accore.IS_WINDOWS else None,
        )
        return {"ok": True, "exit_code": rc, "help": (out + err)[-6000:]}
    except accore.ToolError as e:
        return {"ok": False, "error": str(e)}
    finally:
        accore.cleanup(wdir)


@mcp.tool()
def autocad_run_lisp(
    code: str,
    input_dwg: str = "",
    output_dwg: str = "",
    dwg_version: str = "2018",
    timeout: int = 180,
    keep_workdir: bool = False,
    readonly: bool = False,
    verify: bool = False,
    stage_siblings: bool = True,
) -> dict:
    """Run AutoLISP headlessly in AutoCAD's native AcCoreConsole engine (macOS & Windows).

    Runs in an isolated ASCII scratch directory with `cwd=wdir` (zero `.log`
    pollution in project folders) and symlinks sibling XREFs/CTBs/fonts when
    `stage_siblings=True`. Never opens a GUI or disturbs Desktop AutoCAD.

    Pre-bound inside `code`:
        cad-dir   scratch dir, forward slashes, trailing "/"
        cad-in    path of the opened input drawing
        cad-out   path the result is saved to
        cad-emit  (cad-emit "text") -> appears in returned `emitted` list

    Args:
        code: AutoLISP source (avoid Windows-only COM calls on macOS).
        input_dwg: local .dwg or .dxf to open. Empty starts from a blank R2010 DXF.
        output_dwg: local path to write atomically (.dwg for year, .dxf for "DXF").
        dwg_version: SAVEAS keyword ("2018", "2013", "2010", ..., or "DXF").
        timeout: seconds to allow AcCoreConsole to run.
        keep_workdir: preserve scratch directory for debugging.
        readonly: pass /readonly to AcCoreConsole (safe for inspection-only runs).
        verify: when saving, re-open the saved file with /readonly and verify
                INSUNITS, total/model entity counts, and layouts before replacing.
        stage_siblings: symlink sibling files/folders from input_dwg's directory
                        into the scratch dir so relative XREFs & CTBs resolve.
    """
    try:
        if input_dwg and accore.is_dir_like_path(input_dwg):
            raise accore.ToolError(f"Input path is a directory: {input_dwg}")
        if input_dwg and Path(input_dwg).suffix.lower() not in (".dwg", ".dxf"):
            raise accore.ToolError("Input must be a .dwg or .dxf file")
        if dwg_version.strip().upper() not in DWG_VERSIONS | {"DXF"}:
            raise accore.ToolError("Unsupported drawing version")
        if not 1 <= timeout <= 3600:
            raise accore.ToolError("Invalid timeout")
        if output_dwg and accore.is_dir_like_path(output_dwg):
            raise accore.ToolError(f"Output path is a directory: {output_dwg}")
        _validate_output_extension(output_dwg, dwg_version)
        if readonly and output_dwg:
            raise accore.ToolError("Cannot combine readonly=True with output_dwg")
        accore_bin = accore.find_accoreconsole()
        _, wdir = accore.mkwork()
    except accore.ToolError as e:
        return {"ok": False, "error": str(e)}

    wpath = Path(wdir)
    gdir = accore.lisp_escape(wpath.as_posix())
    try:
        in_name = f"in{Path(input_dwg).suffix.lower()}" if input_dwg else "in.dxf"
        out_name = "out.dxf" if dwg_version.strip().upper() == "DXF" else "out.dwg"
        in_local = wpath / in_name

        staged_siblings: list[str] = []
        if input_dwg:
            try:
                src_path = accore.resolve_strict_input(input_dwg)
            except OSError:
                return {"ok": False, "error": f"Input drawing not found: {input_dwg}"}
            if not src_path.is_file():
                return {"ok": False, "error": f"Input drawing not found: {src_path}"}
            accore.write_file(in_local, src_path.read_bytes())
            if stage_siblings:
                excl = (Path(output_dwg).expanduser(),) if output_dwg else ()
                staged_siblings = accore.stage_siblings(
                    src_path,
                    wpath,
                    reserved_names={in_name.lower(), out_name.lower(), "job.lsp", "job.scr", "verify_readback.scr"},
                    exclude_paths=excl,
                )
        else:
            accore.write_file(in_local, drawings.blank_dxf_bytes("R2010"))

        prelude = PRELUDE_WIN if accore.IS_WINDOWS else PRELUDE_MAC
        lisp_body = (
            prelude.format(
                gdir=gdir,
                inname=in_name,
                outname=out_name,
                save="T" if output_dwg else "nil",
            )
            + code
            + "\n"
            + (READBACK_LISP if (output_dwg and verify) else "")
            + EPILOGUE.format(ver=dwg_version.strip().upper(), prec=DXF_PRECISION)
        )
        # UTF-8 BOM ensures AutoCAD's (load ...) reads CJK strings as UTF-8 on all locales
        accore.write_file(wpath / "job.lsp", b"\xef\xbb\xbf" + lisp_body.encode("utf-8"))
        scr_text = (
            '(setvar "SECURELOAD" 0)\n'
            f'(load "{gdir}/job.lsp")\n'
            "_.QUIT\n"
        )
        accore.write_file(wpath / "job.scr", scr_text.encode("utf-8"))

        argv = [accore_bin, "/i", str(in_local), "/s", str(wpath / "job.scr")]
        if readonly:
            argv.append("/readonly")

        try:
            rc, out, err = accore.run(
                argv,
                timeout=timeout,
                cwd=wpath,
                merge_stderr=not accore.IS_WINDOWS,
            )
        except accore.ToolError as e:
            accore.kill_orphans()
            return {
                "ok": False,
                "exit_code": None,
                "emitted": [],
                "stdout": "",
                "stderr": "",
                "work_dir": wdir,
                "error": (
                    f"{e} - almost always a script waiting for an unanswered command prompt. "
                    "Raise timeout or supply all command arguments."
                ),
            }

        combined = out if not accore.IS_WINDOWS else (out + "\n" + err)
        emitted = [
            m.group(1).strip()
            for m in re.finditer(rf"^{re.escape(SENTINEL)}(.*)$", combined, re.M)
        ]

        result: dict = {
            "ok": rc == 0 and "__DONE__" in emitted,
            "exit_code": rc,
            "emitted": [e for e in emitted if e != "__DONE__"],
            "stdout": out[-8000:],
            "stderr": err[-2000:],
            "work_dir": wdir,
        }
        if staged_siblings:
            result["staged_siblings_count"] = len(staged_siblings)

        if output_dwg and result["ok"]:
            out_local = wpath / out_name
            try:
                if not out_local.is_file() or out_local.stat().st_size == 0:
                    raise accore.ToolError(f"SAVEAS did not produce {out_name}")
                data = accore.read_file(out_local)
                if out_name == "out.dwg":
                    ver_key = dwg_version.strip().upper()
                    expected = DWG_HEADERS[ver_key]
                    expected_str = expected.decode("ascii")
                    actual_str = data[:6].decode("latin-1", errors="replace")
                    result["version_magic"] = actual_str
                    if len(data) < 6 or not data[:6].startswith(b"AC10") or data[:6] != expected:
                        result["requested_version"] = ver_key
                        result["expected_magic"] = expected_str
                        result["actual_magic"] = actual_str
                        raise accore.ToolError(
                            f"Invalid DWG header magic for requested_version='{ver_key}': "
                            f"expected '{expected_str}', got '{actual_str}'"
                        )
                else:
                    try:
                        version = drawings.ezdxf.readfile(str(out_local)).dxfversion
                    except (OSError, ValueError, drawings.ezdxf.DXFError) as e:
                        raise accore.ToolError(f"Cannot validate staged DXF: {e}") from e
                    if version != "AC1032":
                        raise accore.ToolError(f"Expected R2018 DXF (AC1032), got {version}")
                if verify:
                    src_rb = _parse_readback(combined)
                    dst_rb = _readback_drawing(accore_bin, out_local, wpath, timeout=min(timeout, 120))
                    diffs = [
                        k for k in ("insunits", "total_entities", "model_entities")
                        if src_rb[k] != dst_rb[k]
                    ]
                    if set(src_rb["layouts"]) != set(dst_rb["layouts"]):
                        diffs.append("layouts")
                    result["verification"] = {"source": src_rb, "output": dst_rb, "diffs": diffs}
                    if diffs:
                        raise accore.ToolError(
                            f"Readback verification mismatch in {diffs}: source={src_rb}, output={dst_rb}"
                        )
                result["saved"] = accore.atomic_write_bytes(output_dwg, data)
            except (accore.ToolError, OSError) as e:
                result["ok"] = False
                result["saved"] = None
                result["save_error"] = str(e)
                result["error"] = str(e)
        return result
    finally:
        if not keep_workdir:
            accore.cleanup(wdir)


@mcp.tool()
def autocad_convert(
    input_path: str,
    output_path: str,
    version: str = "2018",
    verify: bool = True,
    timeout: int = 120,
) -> dict:
    """Verified headless conversion between DXF and native DWG via AcCoreConsole.

    Supports DXF -> DWG (e.g. version="2018"/"2013"/"2010") and DWG -> DXF
    (re-targets older DXF version via ezdxf if version != "2018" and != "DXF").
    Always stages sibling files, verifies units/layouts/entity counts with a
    /readonly readback when `verify=True`, and atomically replaces `output_path`.
    """
    if accore.is_dir_like_path(input_path):
        return {"ok": False, "error": f"Input path is a directory: {input_path}"}
    if accore.is_dir_like_path(output_path):
        return {"ok": False, "error": f"Output path is a directory: {output_path}"}
    try:
        src = accore.resolve_strict_input(input_path)
    except OSError:
        return {"ok": False, "error": f"Input file not found: {input_path}"}
    dst = Path(output_path).expanduser()
    try:
        dst_parent = accore.resolve_output_parent(dst.parent if str(dst.parent) else Path("."))
    except accore.ToolError as exc:
        return {"ok": False, "error": str(exc)}
    dst = dst_parent / dst.name
    if dst.is_dir():
        return {"ok": False, "error": "Output path is an existing directory"}
    if not src.is_file():
        return {"ok": False, "error": f"Input file not found: {src}"}
    if dst.exists() and src.samefile(dst):
        return {"ok": False, "error": "Input and output paths must be different files"}

    dst_ext = dst.suffix.lower()
    if dst_ext == ".dwg":
        ver = version.strip().upper()
        if ver.startswith("R") and ver[1:] in DWG_VERSIONS:
            ver = ver[1:]
        res = autocad_run_lisp(
            code='(cad-emit "converted")',
            input_dwg=str(src),
            output_dwg=str(dst),
            dwg_version=ver,
            timeout=timeout,
            verify=verify,
            stage_siblings=True,
        )
        return res

    if dst_ext == ".dxf":
        ver = version.strip().upper()
        target_dxf_ver = "R2018" if ver == "DXF" else ver if ver.startswith("R") else f"R{ver}"
        if target_dxf_ver not in drawings.VERSIONS:
            return {"ok": False, "error": f"Unsupported DXF version {version!r}"}
        if target_dxf_ver != "R2018":
            with tempfile.TemporaryDirectory(prefix="cadmcp_conv_") as td:
                tmp_dxf = Path(td) / "r2018.dxf"
                res = autocad_run_lisp(
                    code='(cad-emit "converted")',
                    input_dwg=str(src),
                    output_dwg=str(tmp_dxf),
                    dwg_version="DXF",
                    timeout=timeout,
                    verify=verify,
                    stage_siblings=True,
                )
                if not res.get("ok"):
                    return res
                staged = Path(td) / "retargeted.dxf"
                rt = drawings.retarget_isolated(tmp_dxf, staged, target_dxf_ver, verify, timeout)
                if not rt.get("ok"):
                    return rt
                if verify:
                    res["intermediate_verification"] = res.get("verification")
                    res["verification"] = rt["verification"]
                try:
                    res["saved"] = accore.atomic_write_bytes(dst, accore.read_file(staged))
                except (accore.ToolError, OSError) as e:
                    return {"ok": False, "error": str(e)}
                res["saved"]["dxfversion"] = target_dxf_ver
                return res
        return autocad_run_lisp(
            code='(cad-emit "converted")',
            input_dwg=str(src),
            output_dwg=str(dst),
            dwg_version="DXF",
            timeout=timeout,
            verify=verify,
            stage_siblings=True,
        )

    return {"ok": False, "error": f"Unsupported output extension {dst_ext!r}; use .dwg or .dxf"}


# ===========================================================================
# Engine 3: Live AutoCAD Desktop Bridge (autocad_live_*)
# ===========================================================================

@mcp.tool()
def autocad_live_status(auto_launch: bool = False) -> dict:
    """Check connection to the live AutoCAD for Mac Desktop bridge (AcMcpBridge.bundle).

    Returns active document path/title, open document count, CTAB, TILEMODE,
    CVPORT, INSUNITS, CMDACTIVE, and PID. Set `auto_launch=True` to launch
    AutoCAD 2027 in the background and wait for the bridge to come online.
    """
    try:
        return live.status(auto_launch=auto_launch)
    except Exception as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}


@mcp.tool()
def autocad_live_documents(
    action: str = "list",
    path: str = "",
    title: str = "",
    index: int = -1,
    template: str = "acadiso.dwt",
) -> dict:
    """Manage open drawing tabs in live AutoCAD Desktop without GUI automation.

    Args:
        action: "list" | "open" | "new" | "activate" | "close".
        path: file path for "open", or selector for "activate"/"close".
        title: document title selector for "activate"/"close".
        index: 0-based open tab index selector for "activate"/"close" (-1 to omit).
        template: template .dwt for action="new" (default "acadiso.dwt").
    """
    try:
        return live.documents(action=action, path=path, title=title, index=index, template=template)
    except Exception as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}


@mcp.tool()
def autocad_live_doc_info(timeout: int = 20) -> dict:
    """Inspect the currently open active drawing in AutoCAD Desktop (~30ms, zero undo impact).

    Returns full path, CTAB, TILEMODE, CVPORT, INSUNITS, view center/size,
    extents, all layouts, all layers (color/on/frozen/locked/linetype),
    ModelSpace & current-space entity counts, blocks, XREFs, and proxy entity count.
    """
    try:
        return live.doc_info(timeout=timeout)
    except Exception as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}


@mcp.tool()
def autocad_live_get_selection(max_entities: int = 200, timeout: int = 20) -> dict:
    """Read entities currently selected on screen by the user in AutoCAD Desktop (pickfirst ssget '_I').

    Returns handles, entity types, layers, colors, text contents, block names,
    and key coordinates so the assistant can directly edit what the user selected.
    """
    try:
        return live.get_selection(max_entities=max_entities, timeout=timeout)
    except Exception as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}


@mcp.tool()
def autocad_live_run_lisp(
    code: str,
    undo_group: bool = True,
    fast: bool = False,
    timeout: int = 60,
) -> dict:
    """Execute AutoLISP directly in the currently open AutoCAD Desktop drawing.

    Pre-bound inside `code`: `(cad-emit value)` collects values into `emitted`.
    All Unicode/CJK strings and nested LISP lists return as native JSON types.

    Args:
        code: AutoLISP expressions (multi-line & comments supported).
        undo_group: wrap edits in ONE `_.UNDO _BEGIN ... _END` group so the user
                    can undo the operation with a single Cmd+Z (default True).
                    Ignored in fast mode. For cadmac:run, pass False with fast=False
                    because the batch helper owns its own undo group.
        fast: True runs pure AutoLISP synchronously (~15-50ms, zero echo) for
              read-only queries & entget/entmake/ssget — do NOT call `(command ...)`
              when `fast=True`. False (default) runs in AutoCAD's real command
              fiber supporting full `(command "_.LINE" ...)`, `_.ZOOM`, `_.PLOT`,
              `_.QSAVE`, `_.HATCH`, `_.DIMLINEAR`, etc., without stealing focus.
        timeout: seconds to wait before cancelling a stalled prompt (default 60).
    """
    try:
        return live.run_lisp(code, undo_group=undo_group, fast=fast, timeout=timeout)
    except Exception as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}


@mcp.tool()
def autocad_live_snapshot(
    output_path: str = "",
    mode: str = "dxf_preview",
    mono: bool = False,
    layout: str = "",
    dpi: int = 150,
    timeout: int = 40,
) -> dict:
    """Capture a visual snapshot of the currently open AutoCAD Desktop drawing.

    Args:
        output_path: target .png (or .svg for dxf_preview). Defaults to a temp .png.
        mode:
            - "dxf_preview" (default): lossless temp DXFOUT + high-contrast white-paper
              render via render.py (no Screen Recording permission needed; supports
              Model and PaperSpace layouts without altering the open drawing).
            - "window": captures the live AutoCAD 2027 window directly via macOS
              screencapture (shows exact live zoom, 3D shading, XREFs, and fonts).
        mono: True for black-and-white monochrome (dxf_preview mode).
        layout: layout name to render in dxf_preview mode (defaults to active CTAB).
        dpi: PNG resolution for dxf_preview mode (default 150).
        timeout: max seconds to wait for snapshot export.
    """
    try:
        return live.snapshot(
            output_path=output_path,
            mode=mode,
            mono=mono,
            layout=layout,
            dpi=dpi,
            timeout=timeout,
        )
    except Exception as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}


if __name__ == "__main__":
    mcp.run()
