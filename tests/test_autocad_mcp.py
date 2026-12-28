"""Tests for the bundled 3-engine macOS AutoCAD MCP (Python + native Rust cad-dxf-rs)."""
from __future__ import annotations

import importlib.util
import json
import os
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from typing import Any, Dict, List, Optional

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


if __name__ == "__main__":
    unittest.main()
