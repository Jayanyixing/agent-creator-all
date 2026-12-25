"""Tests for the bundled 3-engine macOS AutoCAD MCP (skills/agent-creator-mac/mcp/autocad)."""
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MCP_DIR = ROOT / "skills" / "agent-creator-mac" / "mcp" / "autocad"

if str(MCP_DIR) not in sys.path:
    sys.path.insert(0, str(MCP_DIR))

import accore  # noqa: E402

HAS_EZDXF = importlib.util.find_spec("ezdxf") is not None
HAS_MCP = importlib.util.find_spec("mcp") is not None
HAS_PIL = importlib.util.find_spec("PIL") is not None
HAS_MPL = importlib.util.find_spec("matplotlib") is not None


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
            expected = sorted([
                "drawing_run", "drawing_summary", "drawing_preview",
                "autocad_status", "autocad_accoreconsole_switches", "autocad_run_lisp", "autocad_convert",
                "autocad_live_status", "autocad_live_documents", "autocad_live_doc_info",
                "autocad_live_get_selection", "autocad_live_run_lisp", "autocad_live_snapshot",
            ])
            self.assertEqual(names, expected)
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


if __name__ == "__main__":
    unittest.main()
