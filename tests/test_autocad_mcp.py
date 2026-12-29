"""Tests for the bundled 3-engine macOS AutoCAD MCP (Python + native Rust cad-dxf-rs)."""
from __future__ import annotations

import importlib.util
import json
import os
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
import zlib
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

ROOT = Path(__file__).resolve().parents[1]
MCP_DIR = ROOT / "skills" / "agent-creator-mac" / "mcp" / "autocad"
RUST_DIR = ROOT / "skills" / "agent-creator-mac" / "rust" / "cad-dxf-rs"

if str(MCP_DIR) not in sys.path:
    sys.path.insert(0, str(MCP_DIR))

import accore  # noqa: E402

HAS_EZDXF = importlib.util.find_spec("ezdxf") is not None
HAS_MCP = importlib.util.find_spec("mcp") is not None
HAS_PIL = importlib.util.find_spec("PIL") is not None
HAS_MPL = importlib.util.find_spec("matplotlib") is not None


def _find_cad_dxf_rs() -> Optional[Path]:
    candidates = [
        RUST_DIR / "dist" / "cad-dxf-rs",
        RUST_DIR / "target" / "release" / "cad-dxf-rs",
        RUST_DIR / "target" / "debug" / "cad-dxf-rs",
        Path.home() / ".local" / "bin" / "cad-dxf-rs",
    ]
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand
    return None


CAD_DXF_BIN = _find_cad_dxf_rs()
HAS_WORKER_PYTHON = (
    HAS_EZDXF
    or (Path.home() / ".local" / "share" / "autocad-mcp" / ".venv" / "bin" / "python").is_file()
    or (MCP_DIR / ".venv" / "bin" / "python").is_file()
)

EXPECTED_13_TOOLS = sorted([
    "drawing_run",
    "drawing_summary",
    "drawing_preview",
    "autocad_status",
    "autocad_accoreconsole_switches",
    "autocad_run_lisp",
    "autocad_convert",
    "autocad_live_status",
    "autocad_live_documents",
    "autocad_live_doc_info",
    "autocad_live_get_selection",
    "autocad_live_run_lisp",
    "autocad_live_snapshot",
])


def _sample_dxf_text() -> str:
    return (
        "  0\nSECTION\n  2\nHEADER\n"
        "  9\n$ACADVER\n  1\nAC1024\n"
        "  9\n$INSUNITS\n 70\n4\n"
        "  0\nENDSEC\n"
        "  0\nSECTION\n  2\nTABLES\n"
        "  0\nTABLE\n  2\nLAYER\n 70\n2\n"
        "  0\nLAYER\n  5\n10\n  2\n0\n 70\n0\n 62\n7\n  6\nContinuous\n370\n-3\n290\n1\n"
        "  0\nLAYER\n  5\n11\n  2\nWALLS\n 70\n0\n 62\n1\n  6\nContinuous\n370\n35\n290\n1\n"
        "  0\nENDTAB\n"
        "  0\nTABLE\n  2\nBLOCK_RECORD\n 70\n3\n"
        "  0\nBLOCK_RECORD\n  5\n17\n  2\n*Model_Space\n340\n1A\n"
        "  0\nBLOCK_RECORD\n  5\n1B\n  2\n*Paper_Space\n340\n1E\n"
        "  0\nBLOCK_RECORD\n  5\n8A\n  2\n*Paper_Space0\n340\n8D\n"
        "  0\nENDTAB\n"
        "  0\nENDSEC\n"
        "  0\nSECTION\n  2\nBLOCKS\n"
        "  0\nBLOCK\n  5\n20\n  2\nDESK\n 70\n0\n 10\n0.0\n 20\n0.0\n 30\n0.0\n"
        "  0\nLINE\n  5\n21\n  8\n0\n 10\n0.0\n 20\n0.0\n 11\n40.0\n 21\n0.0\n"
        "  0\nENDBLK\n  5\n22\n"
        "  0\nBLOCK\n  5\n24\n  2\nXREF_GRID\n 70\n12\n  1\n./grid.dwg\n 10\n0.0\n 20\n0.0\n 30\n0.0\n"
        "  0\nENDBLK\n  5\n25\n"
        "  0\nBLOCK\n  5\n8B\n330\n8A\n  2\n*Paper_Space0\n 70\n0\n 10\n0.0\n 20\n0.0\n 30\n0.0\n"
        "  0\nTEXT\n  5\n8F\n330\n8A\n 67\n1\n  8\n0\n 10\n20.0\n 20\n20.0\n 40\n12.0\n  1\nTITLE BLOCK\n"
        "  0\nENDBLK\n  5\n8C\n"
        "  0\nENDSEC\n"
        "  0\nSECTION\n  2\nENTITIES\n"
        "  0\nLWPOLYLINE\n  5\n101\n330\n17\n  8\nWALLS\n 90\n4\n 70\n1\n"
        " 10\n0.0\n 20\n0.0\n 10\n500.0\n 20\n0.0\n 42\n0.3\n 10\n500.0\n 20\n300.0\n 10\n0.0\n 20\n300.0\n"
        "  0\nCIRCLE\n  5\n102\n330\n17\n  8\nWALLS\n 10\n250.0\n 20\n150.0\n 40\n50.0\n"
        "  0\nINSERT\n  5\n103\n330\n17\n  8\n0\n  2\nDESK\n 10\n100.0\n 20\n100.0\n"
        "  0\nTEXT\n  5\n104\n330\n17\n  8\n0\n 10\n120.0\n 20\n220.0\n 40\n18.0\n  1\n平面图 %%c500\n"
        "  0\nENDSEC\n"
        "  0\nSECTION\n  2\nOBJECTS\n"
        "  0\nLAYOUT\n  5\n1A\n100\nAcDbPlotSettings\n  1\n\n 44\n420.0\n 45\n297.0\n100\nAcDbLayout\n  1\nModel\n 71\n0\n330\n17\n"
        "  0\nLAYOUT\n  5\n1E\n100\nAcDbPlotSettings\n  1\n\n 44\n420.0\n 45\n297.0\n100\nAcDbLayout\n  1\nLayout1\n 71\n1\n330\n1B\n"
        "  0\nLAYOUT\n  5\n8D\n100\nAcDbPlotSettings\n  1\n\n 44\n841.0\n 45\n594.0\n100\nAcDbLayout\n  1\nA1-PLAN\n 71\n2\n330\n8A\n"
        "  0\nENDSEC\n"
        "  0\nEOF\n"
    )


class AccoreTest(unittest.TestCase):
    def test_platform_encoding_and_lisp_escape(self):
        expected = "utf-16-le" if sys.platform == "win32" else "utf-8"
        self.assertEqual(accore.default_encoding(), expected)
        self.assertEqual(accore.lisp_escape(r'a\b"c'), r'a\\b\"c')

    def test_atomic_write_and_sibling_staging(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            src = root / "main.dwg"
            src.write_bytes(b"AC1032dummy")
            sib = root / "xref_grid.dwg"
            sib.write_bytes(b"xref")
            ctb = root / "office.ctb"
            ctb.write_text("ctb", encoding="utf-8")

            wdir = root / "work"
            wdir.mkdir()
            staged = accore.stage_siblings(src, wdir, {"in.dwg", "out.dwg", "job.lsp", "job.scr"})
            self.assertIn("xref_grid.dwg", staged)
            self.assertIn("office.ctb", staged)
            self.assertNotIn("main.dwg", staged)
            self.assertTrue((wdir / "xref_grid.dwg").is_symlink())

            dst = root / "out" / "target.bin"
            info = accore.atomic_write_bytes(dst, b"payload-123")
            self.assertEqual(info["bytes"], 11)
            self.assertEqual(dst.read_bytes(), b"payload-123")

    def test_process_timeout_raises_tool_error(self):
        with tempfile.TemporaryDirectory() as td:
            with self.assertRaises(accore.ToolError):
                accore.run([sys.executable, "-c", "import time; time.sleep(20)"], timeout=1, cwd=td)


@unittest.skipUnless(HAS_EZDXF, "ezdxf not installed in this Python")
class DrawingsAndPreviewTest(unittest.TestCase):
    def test_worker_summary_layouts_audit_timeout_and_preview(self):
        import drawings
        import render

        with tempfile.TemporaryDirectory() as td:
            dxf = Path(td) / "sample.dxf"
            r = drawings.run_isolated(
                """
doc.units = ezdxf.units.MM
doc.layers.add("WALLS", color=1, lineweight=35)
msp.add_lwpolyline([(0, 0), (500, 0), (500, 300), (0, 300)], close=True, dxfattribs={"layer": "WALLS"})
msp.add_circle((250, 150), 50, dxfattribs={"layer": "WALLS"})
psp = doc.layouts.new("A1-PLAN")
psp.add_text("TITLE", dxfattribs={"height": 10})
emit("entities", len(list(msp)))
""",
                save_as=str(dxf),
            )
            self.assertTrue(r["ok"], r)
            self.assertEqual(r["emitted"], ["entities 2"])

            s = drawings.summary_isolated(str(dxf), include_audit=True)
            self.assertTrue(s["ok"], s)
            self.assertEqual(s["units_name"], "Millimeters")
            self.assertEqual(s["total_entities"], 2)
            self.assertTrue(any(l["name"] == "A1-PLAN" and l["entity_count"] == 1 for l in s["layouts"]))
            self.assertTrue(any(ld["name"] == "WALLS" and ld["lineweight_mm"] == 0.35 for ld in s["layers_detail"]))
            self.assertEqual(s["audit"]["error_count"], 0)

            # Timeout kills hung worker and respawns cleanly on next call
            t = drawings.run_isolated("import time; time.sleep(10)", timeout=1)
            self.assertFalse(t["ok"])
            self.assertIn("timed out", t["error"])
            ok_after = drawings.run_isolated("emit('back')", timeout=10)
            self.assertTrue(ok_after["ok"])
            self.assertEqual(ok_after["emitted"], ["back"])

            if HAS_PIL:
                svg_path = Path(td) / "model.svg"
                sv = render.preview(dxf, svg_path, layout="Model")
                self.assertTrue(sv["ok"])
                self.assertIn("<svg", svg_path.read_text(encoding="utf-8")[:500])

            if HAS_PIL and HAS_MPL:
                png_path = Path(td) / "a1.png"
                pn = render.preview(dxf, png_path, layout="A1-PLAN", mono=True, dpi=72)
                self.assertTrue(pn["ok"])
                self.assertTrue(png_path.read_bytes().startswith(b"\x89PNG"))


@unittest.skipUnless(HAS_MCP and HAS_EZDXF, "mcp/ezdxf not installed in this Python")
class ServerProtocolAndGuardsTest(unittest.TestCase):
    def test_stdio_registers_all_13_tools(self):
        proc = subprocess.Popen(
            [sys.executable, str(MCP_DIR / "server.py")],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            assert proc.stdin and proc.stdout
            proc.stdin.write(json.dumps({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "unittest", "version": "1.0"},
                },
            }) + "\n")
            proc.stdin.flush()
            init_resp = json.loads(proc.stdout.readline())
            self.assertIn("result", init_resp)

            proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
            proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}) + "\n")
            proc.stdin.flush()
            tools_resp = json.loads(proc.stdout.readline())
            names = sorted(t["name"] for t in tools_resp["result"]["tools"])
            self.assertEqual(names, EXPECTED_13_TOOLS)
        finally:
            proc.terminate()
            proc.wait(timeout=5)
            for stream in (proc.stdin, proc.stdout, proc.stderr):
                if stream is not None:
                    stream.close()

    def test_extension_guard_and_live_app_filter(self):
        import live
        import server

        bad = server.autocad_run_lisp('(cad-emit "x")', output_dwg="/tmp/wrong.dxf", dwg_version="2018")
        self.assertFalse(bad["ok"])
        self.assertIn("requires a .dwg", bad["error"])

        app = live.find_autocad_app()
        if app is not None:
            self.assertNotIn("Plot Style Editor", app)
            self.assertTrue((Path(app) / "Contents" / "MacOS" / "AutoCAD").is_file())


class _McpSession:
    """Minimal stdio JSON-RPC helper for testing cad-dxf-rs."""

    def __init__(self, binary: Path, extra_env: Optional[Dict[str, str]] = None) -> None:
        env = os.environ.copy()
        if extra_env:
            env.update(extra_env)
        self.proc = subprocess.Popen(
            [str(binary)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        self._id = 0

    def request(self, method: str, params: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        assert self.proc.stdin and self.proc.stdout
        self._id += 1
        msg: Dict[str, Any] = {"jsonrpc": "2.0", "id": self._id, "method": method}
        if params is not None:
            msg["params"] = params
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()
        raw = self.proc.stdout.readline()
        if not raw:
            err = self.proc.stderr.read() if self.proc.stderr else ""
            raise AssertionError(f"Empty response from cad-dxf-rs for {method}; stderr={err}")
        return json.loads(raw)

    def notify(self, method: str, params: Optional[Dict[str, Any]] = None) -> None:
        assert self.proc.stdin
        msg: Dict[str, Any] = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def call_tool(self, name: str, arguments: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        resp = self.request("tools/call", {"name": name, "arguments": arguments or {}})
        text = resp["result"]["content"][0]["text"]
        return json.loads(text)

    def close(self) -> None:
        try:
            if self.proc.stdin:
                self.proc.stdin.close()
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.terminate()
            self.proc.wait(timeout=5)
        finally:
            for s in (self.proc.stdout, self.proc.stderr):
                if s is not None:
                    s.close()


@unittest.skipUnless(CAD_DXF_BIN is not None, "cad-dxf-rs binary not built yet")
class CadDxfRsTest(unittest.TestCase):
    def test_cli_version_summary_preview_and_status(self):
        assert CAD_DXF_BIN is not None
        ver = subprocess.run(
            [str(CAD_DXF_BIN), "--version"],
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertIn("cad-dxf-rs", ver.stdout)
        # Should contain embedded short git SHA in parentheses
        self.assertRegex(ver.stdout.strip(), r"\([0-9a-f]{7,}|unknown\)")

        with tempfile.TemporaryDirectory() as td:
            dxf = Path(td) / "plan.dxf"
            dxf.write_text(_sample_dxf_text(), encoding="utf-8")

            s_proc = subprocess.run(
                [str(CAD_DXF_BIN), "summary", str(dxf), "--audit"],
                capture_output=True,
                text=True,
                check=True,
            )
            s_data = json.loads(s_proc.stdout)
            self.assertTrue(s_data["ok"])
            self.assertEqual(s_data["units_name"], "Millimeters")
            self.assertEqual(s_data["total_entities"], 4)
            self.assertEqual(s_data["blocks"], ["DESK"])
            self.assertEqual(s_data["xrefs"][0]["name"], "XREF_GRID")
            self.assertTrue(s_data["xrefs"][0]["is_overlay"])
            self.assertEqual(s_data["audit"]["error_count"], 0)
            self.assertIn("size", s_data["extents"])

            png_out = Path(td) / "cli_model.png"
            p_proc = subprocess.run(
                [str(CAD_DXF_BIN), "preview", str(dxf), str(png_out), "--dpi", "72"],
                capture_output=True,
                text=True,
                check=True,
            )
            p_data = json.loads(p_proc.stdout)
            self.assertTrue(p_data["ok"])
            self.assertTrue(png_out.read_bytes().startswith(b"\x89PNG"))

            svg_out = Path(td) / "cli_model.svg"
            sv_proc = subprocess.run(
                [str(CAD_DXF_BIN), "preview", str(dxf), str(svg_out), "--mono"],
                capture_output=True,
                text=True,
                check=True,
            )
            sv_data = json.loads(sv_proc.stdout)
            self.assertTrue(sv_data["ok"])
            self.assertTrue(sv_data["mono"])
            svg_txt = svg_out.read_text(encoding="utf-8")
            self.assertIn("<svg", svg_txt)
            self.assertIn("stroke-width:", svg_txt)

    def test_mcp_stdio_all_13_tools_mock_live_and_mock_accore(self):
        assert CAD_DXF_BIN is not None
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            dxf = root / "sample.dxf"
            dxf.write_text(_sample_dxf_text(), encoding="utf-8")

            # Set up mock Unix domain socket for live bridge tests (never touches real AutoCAD)
            sock_path = root / "mock_live.sock"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(8)
            srv.settimeout(10.0)
            stop_evt = threading.Event()
            seen_methods: List[str] = []

            def _serve_live() -> None:
                while not stop_evt.is_set():
                    try:
                        conn, _ = srv.accept()
                    except socket.timeout:
                        continue
                    except OSError:
                        break
                    with conn:
                        data = b""
                        while b"\n" not in data:
                            chunk = conn.recv(65536)
                            if not chunk:
                                break
                            data += chunk
                        if not data:
                            continue
                        req = json.loads(data.decode("utf-8").splitlines()[0])
                        method = req.get("method", "")
                        seen_methods.append(method)
                        if method == "ping":
                            resp: Dict[str, Any] = {
                                "ok": True,
                                "pid": 9999,
                                "doc_count": 1,
                                "cmdactive": 0,
                                "insunits": 4,
                            }
                        elif method == "eval_fast":
                            code = req.get("code", "")
                            if "CTAB" in code and len(code) < 40:
                                resp = {"ok": True, "result": "Model"}
                            else:
                                resp = {
                                    "ok": True,
                                    "result": [
                                        "/tmp/",
                                        "Live.dwg",
                                        "Model",
                                        1,
                                        2,
                                        4,
                                        [0, 0, 0],
                                        100,
                                        [0, 0, 0],
                                        [500, 300, 0],
                                        ["Model", "Layout1"],
                                        [["0", 7, "Continuous", 0]],
                                        [["LINE", 3]],
                                        [["LINE", 3]],
                                        3,
                                        0,
                                        [],
                                        [],
                                    ],
                                }
                        elif method == "list_documents":
                            resp = {"ok": True, "documents": [{"title": "Live.dwg", "active": True}]}
                        elif method == "get_selection":
                            resp = {"ok": True, "count": 0, "entities": []}
                        elif method == "run_lisp":
                            code = req.get("code", "")
                            marker = '_.DXFOUT" "'
                            if marker in code:
                                rest = code.split(marker, 1)[1]
                                target = rest.split('"', 1)[0]
                                Path(target).write_text(_sample_dxf_text(), encoding="utf-8")
                            resp = {"ok": True, "emitted": ["ok"]}
                        else:
                            resp = {"ok": False, "error": f"unexpected {method}"}
                        conn.sendall((json.dumps(resp) + "\n").encode("utf-8"))

            t = threading.Thread(target=_serve_live, daemon=True)
            t.start()

            # Mock AcCoreConsole executable
            mock_accore = root / "mock_accore.sh"
            mock_accore.write_text(
                "#!/bin/sh\n"
                'if [ "$1" = "/?" ]; then echo "Mock AcCoreConsole /i /s"; exit 0; fi\n'
                'IN=""\nRO=0\n'
                'while [ $# -gt 0 ]; do case "$1" in /i) IN="$2"; shift 2;; /readonly) RO=1; shift;; *) shift;; esac; done\n'
                'if [ -f job.lsp ] && grep -q "setq cad-save T" job.lsp; then\n'
                '  if grep -q \'strcase "DXF"\' job.lsp; then cp "$IN" out.dxf; else printf "AC1032mock" > out.dwg; fi\n'
                'fi\n'
                'echo "__CAD_INSUNITS=4"\necho "__CAD_TOTAL=4"\necho "__CAD_MODEL=4"\n'
                'echo "__CAD_LAYOUT=Model"\necho "__CAD_LAYOUT_COUNT=1"\n'
                'if [ "$RO" -eq 0 ]; then echo "CADMCP|converted"; echo "CADMCP|__DONE__"; fi\n'
                "exit 0\n",
                encoding="utf-8",
            )
            mock_accore.chmod(mock_accore.stat().st_mode | stat.S_IXUSR)

            sess = _McpSession(
                CAD_DXF_BIN,
                extra_env={
                    "AUTOCAD_MCP_SOCKET": str(sock_path),
                    "CAD_ACCORECONSOLE": str(mock_accore),
                },
            )
            try:
                init = sess.request(
                    "initialize",
                    {
                        "protocolVersion": "2024-11-05",
                        "capabilities": {},
                        "clientInfo": {"name": "py-test", "version": "1.0"},
                    },
                )
                self.assertIn("+", init["result"]["serverInfo"]["version"])
                sess.notify("notifications/initialized")

                tl = sess.request("tools/list", {})
                names = sorted(tool["name"] for tool in tl["result"]["tools"])
                self.assertEqual(names, EXPECTED_13_TOOLS)

                # Engine 1: summary + preview (PNG, SVG, PaperSpace) + DWG reject
                s_res = sess.call_tool("drawing_summary", {"path": str(dxf), "include_audit": True})
                self.assertTrue(s_res["ok"], s_res)
                self.assertEqual(s_res["total_entities"], 4)
                self.assertTrue(any(l["name"] == "A1-PLAN" and l["entity_count"] == 1 for l in s_res["layouts"]))

                bad_dwg = root / "test.dwg"
                bad_dwg.write_bytes(b"AC1032")
                dwg_res = sess.call_tool("drawing_summary", {"path": str(bad_dwg)})
                self.assertFalse(dwg_res["ok"])
                self.assertIn("autocad_convert", dwg_res["error"])

                a1_png = root / "a1.png"
                p_res = sess.call_tool(
                    "drawing_preview",
                    {"path": str(dxf), "output_path": str(a1_png), "layout": "A1-PLAN", "mono": True, "dpi": 72},
                )
                self.assertTrue(p_res["ok"], p_res)
                self.assertTrue(a1_png.read_bytes().startswith(b"\x89PNG"))

                # Engine 2: AcCoreConsole status, switches, extension guard, convert
                st = sess.call_tool("autocad_status")
                self.assertTrue(st["headless"]["available"])
                self.assertTrue(st["live_desktop"]["connected"])

                sw = sess.call_tool("autocad_accoreconsole_switches")
                self.assertTrue(sw["ok"])
                self.assertIn("Mock AcCoreConsole", sw["help"])

                bad_ext = sess.call_tool(
                    "autocad_run_lisp",
                    {"code": '(cad-emit "x")', "output_dwg": str(root / "bad.dxf"), "dwg_version": "2018"},
                )
                self.assertFalse(bad_ext["ok"])
                self.assertIn("requires a .dwg", bad_ext["error"])

                conv_dwg = root / "converted.dwg"
                conv = sess.call_tool(
                    "autocad_convert",
                    {"input_path": str(dxf), "output_path": str(conv_dwg), "version": "2018", "verify": True},
                )
                self.assertTrue(conv["ok"], conv)
                self.assertEqual(conv["version_magic"], "AC1032")

                # Hardlink alias and existing-directory output rejected before AcCoreConsole
                hl_dxf = root / "alias_hardlink.dxf"
                os.link(str(dxf), str(hl_dxf))
                hl_res = sess.call_tool(
                    "autocad_convert",
                    {"input_path": str(dxf), "output_path": str(hl_dxf), "version": "DXF", "verify": False},
                )
                self.assertFalse(hl_res["ok"])
                self.assertIn("different files", hl_res["error"])

                dir_dwg = root / "folder_target.dwg"
                dir_dwg.mkdir()
                dir_res = sess.call_tool(
                    "autocad_convert",
                    {"input_path": str(dxf), "output_path": str(dir_dwg), "version": "2018", "verify": False},
                )
                self.assertFalse(dir_res["ok"])
                self.assertIn("existing directory", dir_res["error"])

                # Engine 3: Live Desktop Bridge over mock Unix socket
                live_docs = sess.call_tool("autocad_live_documents", {"action": "list"})
                self.assertTrue(live_docs["ok"])
                live_info = sess.call_tool("autocad_live_doc_info")
                self.assertTrue(live_info["ok"], live_info)
                self.assertEqual(live_info["full_path"], "/tmp/Live.dwg")
                live_sel = sess.call_tool("autocad_live_get_selection", {"max_entities": 50})
                self.assertTrue(live_sel["ok"])
                live_lisp = sess.call_tool("autocad_live_run_lisp", {"code": '(cad-emit "hi")'})
                self.assertTrue(live_lisp["ok"])
                snap_png = root / "snap.png"
                snap = sess.call_tool(
                    "autocad_live_snapshot",
                    {"output_path": str(snap_png), "mode": "dxf_preview", "dpi": 72},
                )
                self.assertTrue(snap["ok"], snap)
                self.assertEqual(snap["mode"], "dxf_preview")
                self.assertTrue(snap_png.read_bytes().startswith(b"\x89PNG"))

                # Lazy Python worker for drawing_run (if ezdxf venv is present)
                if HAS_WORKER_PYTHON:
                    gen_dxf = root / "gen.dxf"
                    dr = sess.call_tool(
                        "drawing_run",
                        {
                            "code": "doc.units = ezdxf.units.MM\nmsp.add_line((0,0),(80,0))\nemit('ran')",
                            "save_as": str(gen_dxf),
                        },
                    )
                    self.assertTrue(dr["ok"], dr)
                    self.assertEqual(dr["emitted"], ["ran"])
                    gs = sess.call_tool("drawing_summary", {"path": str(gen_dxf)})
                    self.assertTrue(gs["ok"])
                    self.assertEqual(gs["total_entities"], 1)
            finally:
                sess.close()
                stop_evt.set()
                srv.close()
                t.join(timeout=2.0)

    def test_corrupt_dwg_magic_preserves_existing_file(self):
        assert CAD_DXF_BIN is not None
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            dxf = root / "in.dxf"
            dxf.write_text(_sample_dxf_text(), encoding="utf-8")
            good_dwg = root / "existing_valid.dwg"
            orig_bytes = b"AC1032_PREVIOUS_GOOD_DELIVERY"
            good_dwg.write_bytes(orig_bytes)

            bad_mock = root / "bad_accore.sh"
            bad_mock.write_text(
                "#!/bin/sh\n"
                'printf "NOT_A_DWG_HEADER" > out.dwg\n'
                'echo "CADMCP|converted"\n'
                'echo "CADMCP|__DONE__"\n'
                "exit 0\n",
                encoding="utf-8",
            )
            bad_mock.chmod(bad_mock.stat().st_mode | stat.S_IXUSR)

            sess = _McpSession(CAD_DXF_BIN, extra_env={"CAD_ACCORECONSOLE": str(bad_mock)})
            try:
                sess.request("initialize", {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})
                res = sess.call_tool(
                    "autocad_convert",
                    {"input_path": str(dxf), "output_path": str(good_dwg), "version": "2018", "verify": False},
                )
                self.assertFalse(res["ok"], res)
                self.assertIsNone(res.get("saved"))
                self.assertIn("Invalid DWG header magic", res.get("error", ""))
                self.assertEqual(good_dwg.read_bytes(), orig_bytes)
            finally:
                sess.close()

    @staticmethod
    def _minimal_r2018_line_dxf(width: float, pad_comment: Optional[str] = None) -> str:
        prefix = f"999\n{pad_comment}\n" if pad_comment is not None else ""
        return (
            prefix
            + "  0\nSECTION\n  2\nHEADER\n"
            + "  9\n$ACADVER\n  1\nAC1032\n"
            + "  9\n$INSUNITS\n 70\n4\n"
            + "  0\nENDSEC\n"
            + "  0\nSECTION\n  2\nTABLES\n"
            + "  0\nTABLE\n  2\nLAYER\n 70\n1\n"
            + "  0\nLAYER\n  5\n10\n  2\n0\n 70\n0\n 62\n7\n  6\nContinuous\n370\n-3\n290\n1\n"
            + "  0\nENDTAB\n"
            + "  0\nENDSEC\n"
            + "  0\nSECTION\n  2\nENTITIES\n"
            + "  0\nLINE\n  5\n2A0\n  8\n0\n"
            + " 10\n0.0\n 20\n0.0\n 30\n0.0\n"
            + f" 11\n{width:.1f}\n 21\n0.0\n 31\n0.0\n"
            + "  0\nENDSEC\n"
            + "  0\nEOF\n"
        )

    @staticmethod
    def _decode_png_rgba(path: Path) -> Tuple[int, int, bytes]:
        """Minimal stdlib-only PNG decoder for 8-bit RGBA PNGs emitted by tiny-skia."""
        data = path.read_bytes()
        assert data[:8] == b"\x89PNG\r\n\x1a\n"
        pos = 8
        width = height = 0
        idat = bytearray()
        while pos < len(data):
            length, ctype = struct.unpack(">I4s", data[pos : pos + 8])
            chunk = data[pos + 8 : pos + 8 + length]
            pos += 12 + length
            if ctype == b"IHDR":
                width, height, bit_depth, color_type = struct.unpack(">IIBB", chunk[:10])
                assert bit_depth == 8 and color_type == 6, (bit_depth, color_type)
            elif ctype == b"IDAT":
                idat.extend(chunk)
            elif ctype == b"IEND":
                break
        raw = zlib.decompress(bytes(idat))
        stride = width * 4
        out = bytearray(height * stride)
        prev = bytes(stride)
        in_pos = 0
        for y in range(height):
            filt = raw[in_pos]
            in_pos += 1
            row = bytearray(raw[in_pos : in_pos + stride])
            in_pos += stride
            if filt == 1:  # Sub
                for i in range(4, stride):
                    row[i] = (row[i] + row[i - 4]) & 0xFF
            elif filt == 2:  # Up
                for i in range(stride):
                    row[i] = (row[i] + prev[i]) & 0xFF
            elif filt == 3:  # Average
                for i in range(stride):
                    left = row[i - 4] if i >= 4 else 0
                    row[i] = (row[i] + ((left + prev[i]) >> 1)) & 0xFF
            elif filt == 4:  # Paeth
                for i in range(stride):
                    a = row[i - 4] if i >= 4 else 0
                    b = prev[i]
                    c = prev[i - 4] if i >= 4 else 0
                    p = a + b - c
                    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                    pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                    row[i] = (row[i] + pr) & 0xFF
            out[y * stride : (y + 1) * stride] = row
            prev = bytes(row)
        return width, height, bytes(out)

    def test_p1_1_strict_numeric_and_truncation_audit_rows(self):
        assert CAD_DXF_BIN is not None
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            valid_txt = self._minimal_r2018_line_dxf(3000.0)
            valid_dxf = root / "valid_r2018.dxf"
            valid_dxf.write_text(valid_txt, encoding="utf-8")

            bad_x_txt = valid_txt.replace(" 10\n0.0\n", " 10\nbad_x\n")
            bad_x_line = next(
                idx + 1 for idx, ln in enumerate(bad_x_txt.splitlines()) if ln.strip() == "bad_x"
            )
            bad_x_dxf = root / "bad_x.dxf"
            bad_x_dxf.write_text(bad_x_txt, encoding="utf-8")

            trunc_txt = valid_txt.split("  0\nENDSEC\n  0\nEOF")[0]
            trunc_dxf = root / "truncated.dxf"
            trunc_dxf.write_text(trunc_txt, encoding="utf-8")

            sess = _McpSession(CAD_DXF_BIN)
            try:
                sess.request("initialize", {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "p1-1", "version": "1"}})

                # Row 1: complete R2018 DXF -> ok: true, 0 audit errors
                r1 = sess.call_tool("drawing_summary", {"path": str(valid_dxf), "include_audit": True})
                self.assertTrue(r1["ok"], r1)
                self.assertEqual(r1["audit"]["error_count"], 0)
                self.assertEqual(r1["extents"]["size"][0], 3000.0)

                # Row 2: invalid start X -> ok: false citing handle, group 10, line number
                r2 = sess.call_tool("drawing_summary", {"path": str(bad_x_dxf), "include_audit": True})
                self.assertFalse(r2["ok"], r2)
                self.assertIn("2A0", r2["error"])
                self.assertIn("10", r2["error"])
                self.assertIn(str(bad_x_line), r2["error"])
                self.assertEqual(r2["parse_errors"][0]["handle"], "2A0")
                self.assertEqual(r2["parse_errors"][0]["group_code"], 10)
                self.assertEqual(r2["parse_errors"][0]["line"], bad_x_line)

                p2 = sess.call_tool("drawing_preview", {"path": str(bad_x_dxf), "output_path": str(root / "bad.svg")})
                self.assertFalse(p2["ok"], p2)
                self.assertTrue(p2.get("parse_errors"))

                # Row 3: truncated DXF missing ENDSEC/EOF -> ok: false
                r3 = sess.call_tool("drawing_summary", {"path": str(trunc_dxf), "include_audit": True})
                self.assertFalse(r3["ok"], r3)
                msgs = " | ".join(e["message"] for e in r3["parse_errors"])
                self.assertIn("EOF", msgs)
                self.assertIn("ENDSEC", msgs)

                p3 = sess.call_tool("drawing_preview", {"path": str(trunc_dxf), "output_path": str(root / "trunc.png")})
                self.assertFalse(p3["ok"], p3)

                # Also verify exact reported scenario on a genuine ezdxf-generated R2018 DXF
                if HAS_EZDXF:
                    import ezdxf

                    ez_ok = root / "ez_r2018_ok.dxf"
                    doc = ezdxf.new("R2018", setup=True)
                    doc.units = ezdxf.units.MM
                    ln_ent = doc.modelspace().add_line((0, 0), (3000, 0))
                    ln_handle = ln_ent.dxf.handle
                    doc.saveas(str(ez_ok))

                    er1 = sess.call_tool("drawing_summary", {"path": str(ez_ok), "include_audit": True})
                    self.assertTrue(er1["ok"], er1)
                    self.assertEqual(er1["audit"]["error_count"], 0)
                    self.assertEqual(er1["extents"]["size"][0], 3000.0)

                    raw_lines = ez_ok.read_text(encoding="utf-8").splitlines(keepends=True)
                    # Locate LINE entity and corrupt its group 10 start X -> "bad_x"
                    in_line = False
                    corrupt_lines = list(raw_lines)
                    corrupt_line_no = -1
                    trunc_cut_idx = -1
                    i = 0
                    while i + 1 < len(raw_lines):
                        c = raw_lines[i].strip()
                        v = raw_lines[i + 1].strip()
                        if c == "0" and v == "LINE":
                            in_line = True
                        elif in_line and c == "0":
                            trunc_cut_idx = i
                            break
                        elif in_line and c == "10" and corrupt_line_no == -1:
                            corrupt_lines[i + 1] = "bad_x\n"
                            corrupt_line_no = i + 2  # 1-based line number of "bad_x"
                        i += 2
                    self.assertGreater(corrupt_line_no, 0)
                    self.assertGreater(trunc_cut_idx, 0)

                    ez_bad = root / "ez_r2018_bad_x.dxf"
                    ez_bad.write_text("".join(corrupt_lines), encoding="utf-8")
                    er2 = sess.call_tool("drawing_summary", {"path": str(ez_bad), "include_audit": True})
                    self.assertFalse(er2["ok"], er2)
                    self.assertIn(ln_handle, er2["error"])
                    self.assertIn("10", er2["error"])
                    self.assertIn(str(corrupt_line_no), er2["error"])
                    self.assertEqual(er2["parse_errors"][0]["handle"], ln_handle)
                    self.assertEqual(er2["parse_errors"][0]["group_code"], 10)
                    self.assertEqual(er2["parse_errors"][0]["line"], corrupt_line_no)

                    ez_trunc = root / "ez_r2018_trunc.dxf"
                    ez_trunc.write_text("".join(raw_lines[:trunc_cut_idx]), encoding="utf-8")
                    er3 = sess.call_tool("drawing_summary", {"path": str(ez_trunc), "include_audit": True})
                    self.assertFalse(er3["ok"], er3)
                    er3_msgs = " | ".join(e["message"] for e in er3["parse_errors"])
                    self.assertIn("EOF", er3_msgs)
                    self.assertIn("ENDSEC", er3_msgs)
            finally:
                sess.close()

    def test_p1_2_cache_invalidation_same_size_same_mtime_persistent_mcp(self):
        assert CAD_DXF_BIN is not None
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            target = root / "mutable.dxf"
            txt_3000 = self._minimal_r2018_line_dxf(3000.0, pad_comment="PAD000")
            txt_6000 = self._minimal_r2018_line_dxf(6000.0, pad_comment="PAD000")
            txt_9000 = self._minimal_r2018_line_dxf(9000.0, pad_comment="PAD000")
            self.assertEqual(len(txt_3000.encode("utf-8")), len(txt_6000.encode("utf-8")))
            self.assertEqual(len(txt_3000.encode("utf-8")), len(txt_9000.encode("utf-8")))

            target.write_text(txt_3000, encoding="utf-8")
            st0 = os.stat(target)

            sess = _McpSession(CAD_DXF_BIN)
            try:
                sess.request("initialize", {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "p1-2", "version": "1"}})
                s1 = sess.call_tool("drawing_summary", {"path": str(target)})
                self.assertTrue(s1["ok"], s1)
                self.assertEqual(s1["extents"]["size"][0], 3000.0)

                # Case A: rename-replace with EXACT same byte size and EXACT same mtime (different inode)
                tmp_6000 = root / "tmp_6000.dxf"
                tmp_6000.write_text(txt_6000, encoding="utf-8")
                os.utime(tmp_6000, ns=(st0.st_atime_ns, st0.st_mtime_ns))
                os.replace(tmp_6000, target)
                st1 = os.stat(target)
                self.assertEqual(st1.st_size, st0.st_size)
                self.assertEqual(st1.st_mtime_ns, st0.st_mtime_ns)
                self.assertNotEqual(st1.st_ino, st0.st_ino)

                s2 = sess.call_tool("drawing_summary", {"path": str(target)})
                self.assertTrue(s2["ok"], s2)
                self.assertEqual(s2["extents"]["size"][0], 6000.0)

                # Case B: in-place overwrite (same inode, same size) + restored exact same mtime
                target.write_text(txt_9000, encoding="utf-8")
                os.utime(target, ns=(st0.st_atime_ns, st0.st_mtime_ns))
                st2 = os.stat(target)
                self.assertEqual(st2.st_ino, st1.st_ino)
                self.assertEqual(st2.st_size, st0.st_size)
                self.assertEqual(st2.st_mtime_ns, st0.st_mtime_ns)

                s3 = sess.call_tool("drawing_summary", {"path": str(target)})
                self.assertTrue(s3["ok"], s3)
                self.assertEqual(s3["extents"]["size"][0], 9000.0)
            finally:
                sess.close()

    def test_p1_3_paperspace_active_viewport_projection_and_strict_clipping(self):
        assert CAD_DXF_BIN is not None
        vp_dxf_text = (
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1032\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nTABLES\n  0\nTABLE\n  2\nLAYER\n 70\n4\n"
            "  0\nLAYER\n  5\n10\n  2\n0\n 70\n0\n 62\n7\n  6\nContinuous\n370\n-3\n290\n1\n"
            "  0\nLAYER\n  5\n11\n  2\nWALLS\n 70\n0\n 62\n1\n  6\nContinuous\n370\n35\n290\n1\n"
            "  0\nLAYER\n  5\n12\n  2\nCIRCLES\n 70\n0\n 62\n5\n  6\nContinuous\n370\n25\n290\n1\n"
            "  0\nLAYER\n  5\n13\n  2\nVP_FROZEN\n 70\n0\n 62\n3\n  6\nContinuous\n370\n35\n290\n1\n"
            "  0\nENDTAB\n"
            "  0\nTABLE\n  2\nBLOCK_RECORD\n 70\n2\n"
            "  0\nBLOCK_RECORD\n  5\n17\n  2\n*Model_Space\n340\n1A\n"
            "  0\nBLOCK_RECORD\n  5\n8A\n  2\n*Paper_Space0\n340\n8D\n"
            "  0\nENDTAB\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nBLOCKS\n"
            "  0\nBLOCK\n  5\n8B\n330\n8A\n  2\n*Paper_Space0\n 70\n0\n 10\n0.0\n 20\n0.0\n 30\n0.0\n"
            "  0\nLWPOLYLINE\n  5\n8E\n330\n8A\n 67\n1\n  8\n0\n 90\n4\n 70\n1\n"
            " 10\n0.0\n 20\n0.0\n 10\n841.0\n 20\n0.0\n 10\n841.0\n 20\n594.0\n 10\n0.0\n 20\n594.0\n"
            "  0\nVIEWPORT\n  5\n90\n330\n8A\n 67\n1\n  8\n0\n 10\n420.5\n 20\n297.0\n 40\n841.0\n 41\n594.0\n 68\n1\n 69\n1\n 12\n420.5\n 22\n297.0\n 45\n594.0\n"
            "  0\nVIEWPORT\n  5\n91\n330\n8A\n 67\n1\n  8\n0\n 10\n420.0\n 20\n300.0\n 30\n0.0\n 40\n500.0\n 41\n300.0\n"
            " 68\n2\n 69\n2\n 90\n0\n 12\n1500.0\n 22\n1000.0\n 16\n0.0\n 26\n0.0\n 36\n1.0\n 17\n0.0\n 27\n0.0\n 37\n0.0\n 45\n2000.0\n 51\n0.0\n331\n13\n"
            "  0\nENDBLK\n  5\n8C\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n"
            "  0\nLINE\n  5\n101\n330\n17\n  8\nWALLS\n 10\n200.0\n 20\n400.0\n 11\n2800.0\n 21\n400.0\n"
            "  0\nCIRCLE\n  5\n102\n330\n17\n  8\nCIRCLES\n 10\n1500.0\n 20\n1000.0\n 40\n400.0\n"
            "  0\nTEXT\n  5\n103\n330\n17\n  8\n0\n 10\n900.0\n 20\n700.0\n 40\n160.0\n  1\nA1 VP TEXT\n"
            "  0\nLINE\n  5\n104\n330\n17\n  8\nVP_FROZEN\n 10\n200.0\n 20\n1500.0\n 11\n2800.0\n 21\n1500.0\n"
            "  0\nLINE\n  5\n105\n330\n17\n  8\nWALLS\n 10\n-5000.0\n 20\n1000.0\n 11\n8000.0\n 21\n1000.0\n"
            "  0\nLINE\n  5\n106\n330\n17\n  8\nWALLS\n 10\n10000.0\n 20\n10000.0\n 11\n12000.0\n 21\n10000.0\n"
            "  0\nENDSEC\n"
            "  0\nSECTION\n  2\nOBJECTS\n"
            "  0\nLAYOUT\n  5\n1A\n100\nAcDbPlotSettings\n  1\n\n 44\n420.0\n 45\n297.0\n100\nAcDbLayout\n  1\nModel\n 71\n0\n330\n17\n"
            "  0\nLAYOUT\n  5\n8D\n100\nAcDbPlotSettings\n  1\n\n 44\n841.0\n 45\n594.0\n100\nAcDbLayout\n  1\nA1-VP\n 71\n1\n330\n8A\n"
            "  0\nENDSEC\n  0\nEOF\n"
        )
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            dxf = root / "a1_vp.dxf"
            dxf.write_text(vp_dxf_text, encoding="utf-8")
            svg_out = root / "a1_vp.svg"
            png_out = root / "a1_vp.png"

            sess = _McpSession(CAD_DXF_BIN)
            try:
                sess.request("initialize", {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "p1-3", "version": "1"}})
                rs = sess.call_tool("drawing_preview", {"path": str(dxf), "output_path": str(svg_out), "layout": "A1-VP"})
                self.assertTrue(rs["ok"], rs)
                self.assertNotIn("incomplete", rs)

                svg_txt = svg_out.read_text(encoding="utf-8")
                self.assertIn("<clipPath id=\"vp-", svg_txt)
                g_start = svg_txt.index("<g clip-path=\"url(#vp-")
                g_end = svg_txt.index("</g>", g_start)
                vp_group = svg_txt[g_start:g_end]
                self.assertGreaterEqual(vp_group.count("<path "), 3)
                self.assertIn("A1 VP TEXT", vp_group)
                self.assertNotIn("#1a7f37", vp_group)

                rp = sess.call_tool(
                    "drawing_preview",
                    {"path": str(dxf), "output_path": str(png_out), "layout": "A1-VP", "dpi": 72, "width_in": 12.0, "height_in": 8.0},
                )
                self.assertTrue(rp["ok"], rp)

                w, h, rgba = self._decode_png_rgba(png_out)
                pad_px = max(8.0, min(96.0, min(w, h) * 0.035))
                usable_w = w - 2.0 * pad_px
                usable_h = h - 2.0 * pad_px
                scale = min(usable_w / 841.0, usable_h / 594.0)
                ox = pad_px + 0.5 * (usable_w - 841.0 * scale)
                oy = pad_px + 0.5 * (usable_h - 594.0 * scale)

                def _m(x: float, y: float) -> Tuple[int, int]:
                    return int(round(ox + x * scale)), int(round(oy + (594.0 - y) * scale))

                vx0, vy0 = _m(170.0, 450.0)
                vx1, vy1 = _m(670.0, 150.0)
                bx0, by0 = _m(0.0, 594.0)
                bx1, by1 = _m(841.0, 0.0)

                interior_ink = 0
                for y in range(vy0 + 8, vy1 - 8):
                    row_off = y * w * 4
                    for x in range(vx0 + 8, vx1 - 8):
                        i = row_off + x * 4
                        if rgba[i] < 245 or rgba[i + 1] < 245 or rgba[i + 2] < 245:
                            interior_ink += 1
                self.assertGreater(interior_ink, 500, f"expected ModelSpace ink inside VP, got {interior_ink}")

                leaked_ink = 0
                for y in range(by0 + 8, by1 - 8):
                    row_off = y * w * 4
                    for x in list(range(bx0 + 8, vx0 - 8)) + list(range(vx1 + 8, bx1 - 8)):
                        i = row_off + x * 4
                        if rgba[i] < 245 or rgba[i + 1] < 245 or rgba[i + 2] < 245:
                            leaked_ink += 1
                self.assertEqual(leaked_ink, 0, f"clipped ModelSpace line leaked {leaked_ink} px outside viewport")

                # Perspective viewport must report incomplete: true + warnings
                persp_dxf = root / "persp.dxf"
                persp_dxf.write_text(vp_dxf_text.replace(" 90\n0\n", " 90\n1\n"), encoding="utf-8")
                r_persp = sess.call_tool(
                    "drawing_preview",
                    {"path": str(persp_dxf), "output_path": str(root / "persp.svg"), "layout": "A1-VP"},
                )
                self.assertTrue(r_persp["ok"], r_persp)
                self.assertTrue(r_persp.get("incomplete"), r_persp)
                self.assertTrue(r_persp.get("warnings"), r_persp)
            finally:
                sess.close()

            # Cross-check on a genuine ezdxf-generated R2018 A1 PaperSpace DXF against render.py
            if HAS_EZDXF and HAS_PIL and HAS_MPL:
                import ezdxf
                import render as py_render

                ez_dxf = root / "ez_a1_vp.dxf"
                doc = ezdxf.new("R2018", setup=True)
                doc.units = ezdxf.units.MM
                doc.layers.add("WALLS", color=1, lineweight=35)
                doc.layers.add("CIRCLES", color=5, lineweight=25)
                doc.layers.add("VP_FROZEN", color=3, lineweight=35)
                msp = doc.modelspace()
                msp.add_line((200, 400), (2800, 400), dxfattribs={"layer": "WALLS"})
                msp.add_circle((1500, 1000), 400, dxfattribs={"layer": "CIRCLES"})
                msp.add_text("EZ A1 LABEL", dxfattribs={"layer": "0", "height": 160, "insert": (900, 700)})
                msp.add_line((200, 1500), (2800, 1500), dxfattribs={"layer": "VP_FROZEN"})
                msp.add_line((-5000, 1000), (8000, 1000), dxfattribs={"layer": "WALLS"})
                psp = doc.layouts.new("A1")
                psp.page_setup(size=(841, 594), margins=(10, 10, 10, 10), units="mm")
                psp.add_lwpolyline([(0, 0), (841, 0), (841, 594), (0, 594)], close=True, dxfattribs={"layer": "0"})
                vp = psp.add_viewport(
                    center=(420, 300),
                    size=(500, 300),
                    view_center_point=(1500, 1000),
                    view_height=2000,
                    status=2,
                )
                vp.frozen_layers = ["VP_FROZEN"]
                doc.saveas(str(ez_dxf))

                rs_ez_png = root / "rs_ez_a1.png"
                rs_ez_svg = root / "rs_ez_a1.svg"
                py_ez_png = root / "py_ez_a1.png"
                py_ez_svg = root / "py_ez_a1.svg"

                sess_ez = _McpSession(CAD_DXF_BIN)
                try:
                    sess_ez.request("initialize", {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "ez-xc", "version": "1"}})
                    r_ez_s = sess_ez.call_tool("drawing_preview", {"path": str(ez_dxf), "output_path": str(rs_ez_svg), "layout": "A1"})
                    r_ez_p = sess_ez.call_tool("drawing_preview", {"path": str(ez_dxf), "output_path": str(rs_ez_png), "layout": "A1", "dpi": 72, "width_in": 12.0, "height_in": 8.0})
                    self.assertTrue(r_ez_s["ok"], r_ez_s)
                    self.assertTrue(r_ez_p["ok"], r_ez_p)
                finally:
                    sess_ez.close()

                py_res_p = py_render.preview(ez_dxf, py_ez_png, layout="A1", dpi=72, width_in=12, height_in=8)
                py_res_s = py_render.preview(ez_dxf, py_ez_svg, layout="A1")
                self.assertTrue(py_res_p["ok"])
                self.assertTrue(py_res_s["ok"])

                rs_svg_body = rs_ez_svg.read_text(encoding="utf-8")
                py_svg_body = py_ez_svg.read_text(encoding="utf-8")
                self.assertIn("EZ A1 LABEL", rs_svg_body)
                self.assertNotIn("#1a7f37", rs_svg_body)
                self.assertNotIn("#1a7f37", py_svg_body)

                # Verify both PNGs rendered non-empty ink inside viewport
                from PIL import Image
                for label, pth in [("rust", rs_ez_png), ("ezdxf", py_ez_png)]:
                    im = Image.open(pth).convert("RGB")
                    iw, ih = im.size
                    px = im.load()
                    center_ink = sum(
                        1
                        for y in range(ih // 3, 2 * ih // 3)
                        for x in range(iw // 3, 2 * iw // 3)
                        if any(c < 245 for c in px[x, y])
                    )
                    self.assertGreater(center_ink, 400, f"{label} PNG viewport center looks blank ({center_ink})")

    def test_p1_4_dwg_version_mismatch_and_short_header_preserve_existing_file(self):
        assert CAD_DXF_BIN is not None
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            dxf = root / "in.dxf"
            dxf.write_text(self._minimal_r2018_line_dxf(3000.0), encoding="utf-8")
            good_dwg = root / "existing_2000.dwg"
            orig_bytes = b"AC1015_ORIGINAL_2000_DELIVERY"
            good_dwg.write_bytes(orig_bytes)

            # Mock writes AC1032 (2018) WITH matching readback when caller requests 2000 (AC1015)
            mismatch_mock = root / "mock_ac1032.sh"
            mismatch_mock.write_text(
                "#!/bin/sh\n"
                "RO=0\n"
                'while [ $# -gt 0 ]; do case "$1" in /readonly) RO=1; shift;; *) shift;; esac; done\n'
                'if [ "$RO" -eq 0 ]; then printf "AC1032mismatchpayload" > out.dwg; fi\n'
                'echo "__CAD_INSUNITS=4"\necho "__CAD_TOTAL=1"\necho "__CAD_MODEL=1"\n'
                'echo "__CAD_LAYOUT=Model"\necho "__CAD_LAYOUT_COUNT=1"\n'
                'if [ "$RO" -eq 0 ]; then echo "CADMCP|converted"; echo "CADMCP|__DONE__"; fi\n'
                "exit 0\n",
                encoding="utf-8",
            )
            mismatch_mock.chmod(mismatch_mock.stat().st_mode | stat.S_IXUSR)

            sess = _McpSession(CAD_DXF_BIN, extra_env={"CAD_ACCORECONSOLE": str(mismatch_mock)})
            try:
                sess.request("initialize", {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "p1-4", "version": "1"}})
                res = sess.call_tool(
                    "autocad_convert",
                    {"input_path": str(dxf), "output_path": str(good_dwg), "version": "2000", "verify": True},
                )
                self.assertFalse(res["ok"], res)
                self.assertIsNone(res.get("saved"))
                self.assertEqual(res.get("requested_version"), "2000")
                self.assertEqual(res.get("expected_magic"), "AC1015")
                self.assertEqual(res.get("actual_magic"), "AC1032")
                self.assertEqual(good_dwg.read_bytes(), orig_bytes)
            finally:
                sess.close()

            # Mock writes < 6 byte short header ("AC10") -> must fail and preserve existing file
            short_mock = root / "mock_short.sh"
            short_mock.write_text(
                "#!/bin/sh\n"
                'printf "AC10" > out.dwg\n'
                'echo "CADMCP|converted"\n'
                'echo "CADMCP|__DONE__"\n'
                "exit 0\n",
                encoding="utf-8",
            )
            short_mock.chmod(short_mock.stat().st_mode | stat.S_IXUSR)

            sess2 = _McpSession(CAD_DXF_BIN, extra_env={"CAD_ACCORECONSOLE": str(short_mock)})
            try:
                sess2.request("initialize", {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "p1-4b", "version": "1"}})
                res2 = sess2.call_tool(
                    "autocad_convert",
                    {"input_path": str(dxf), "output_path": str(good_dwg), "version": "2018", "verify": False},
                )
                self.assertFalse(res2["ok"], res2)
                self.assertIsNone(res2.get("saved"))
                self.assertEqual(res2.get("requested_version"), "2018")
                self.assertEqual(res2.get("expected_magic"), "AC1032")
                self.assertEqual(res2.get("actual_magic"), "AC10")
                self.assertEqual(good_dwg.read_bytes(), orig_bytes)
            finally:
                sess2.close()


if __name__ == "__main__":
    unittest.main()
