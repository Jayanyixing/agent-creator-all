"""Conversion failure paths, without an AutoCAD installation."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from rust_checks import AC_MODES, bind_ac_tools

setUpModule = bind_ac_tools

SCRIPTS = Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/scripts"
sys.path.insert(0, str(SCRIPTS))
import dxf_to_dwg as converter

READBACK = """__CAD_INSUNITS=4
__CAD_TOTAL=1
__CAD_MODEL=1
__CAD_LAYOUT=Model
__CAD_LAYOUT=图纸一
__CAD_LAYOUT_COUNT=2
"""


class DeliveryTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.src = self.folder / "project.dxf"
        self.dst = self.folder / "project.dwg"
        self.src.write_bytes(b"DXF source")
        self.dst.write_bytes(b"previous delivery")

    def convert(self, output_readback):
        def console(binary, drawing, script, folder, readonly, timeout):
            if readonly:
                return output_readback
            (folder / "out.dwg").write_bytes(b"AC1032test output")
            return READBACK

        with patch.object(converter, "find_accoreconsole", return_value="stub"), \
             patch.object(converter, "run_console", side_effect=console):
            return converter.dxf_to_dwg(self.src, self.dst)

    def test_invalid_destinations(self):
        hardlink = self.folder / "alias.dwg"
        os.link(self.src, hardlink)
        symlink = self.folder / "link.dwg"
        symlink.symlink_to(self.src)
        directory = self.folder / "dir.dwg"
        directory.mkdir()
        with patch.object(converter, "find_accoreconsole") as lookup:
            for dst in (self.src, hardlink, symlink, directory, self.folder / "bad.pdf"):
                with self.subTest(dst=dst), self.assertRaises((ValueError, IsADirectoryError)):
                    converter.dxf_to_dwg(self.src, dst)
            lookup.assert_not_called()
        self.assertEqual(self.src.read_bytes(), b"DXF source")

    def test_output_must_match_source(self):
        for result in ("", READBACK.replace("__CAD_LAYOUT=图纸一\n", ""),
                       READBACK.replace("INSUNITS=4", "INSUNITS=1"),
                       READBACK.replace("图纸一", "Other"),
                       READBACK.replace("TOTAL=1", "TOTAL=2"),
                       READBACK.replace("MODEL=1", "MODEL=0")):
            with self.subTest(result=result), self.assertRaises(RuntimeError):
                self.convert(result)
            self.assertEqual(self.dst.read_bytes(), b"previous delivery")
        self.assertEqual(self.convert(READBACK)["layouts"], ["Model", "图纸一"])
        self.assertEqual(self.dst.read_bytes(), b"AC1032test output")

    def test_interrupted_staging_preserves_last_delivery(self):
        def interrupted_copy(src, dst):
            Path(dst).write_bytes(b"partial")
            raise OSError("destination volume full")

        with patch.object(converter.shutil, "move", side_effect=interrupted_copy):
            with self.assertRaises(OSError):
                self.convert(READBACK)
        self.assertEqual(self.dst.read_bytes(), b"previous delivery")
        self.assertEqual(set(self.folder.iterdir()), {self.src, self.dst})


# Stands in for AcCoreConsole: SAVEAS writes the path named in the script, every run prints READBACK.
FAKE_CONSOLE = """#!{python}
import json, os, re, sys
from pathlib import Path
if "FAKE_DWG_TRACE" in os.environ:
    work = Path(sys.argv[sys.argv.index("/i") + 1]).parent
    names = sorted(p.name for p in work.iterdir())
    refs = [(work / name).read_text() for name in ("底图.DWG", "ref.dxf", "图纸.ctb", "style.STB")]
    with open(os.environ["FAKE_DWG_TRACE"], "a") as log:
        print(json.dumps(["/readonly" in sys.argv, names, refs]), file=log)
script = Path(sys.argv[sys.argv.index("/s") + 1]).read_text(encoding="utf-8")
target = re.search(r'"_.SAVEAS" "[^"]+" "([^"]+)"', script)
if target:
    payload = os.environ.get("FAKE_DWG_PAYLOAD", "AC1032fake dwg").encode("latin1")
    Path(target[1]).write_bytes(payload)
readback = {readback!r}
if "/readonly" in sys.argv:
    readback = readback.replace("TOTAL=1", "TOTAL=" + os.environ.get("FAKE_DWG_TOTAL", "1"))
print(readback)
"""


class CommandLineTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.src = self.folder / "项目 图纸.dxf"
        self.dst = self.folder / "项目 图纸.dwg"
        self.src.write_bytes(b"DXF source")
        self.dst.write_bytes(b"previous delivery")
        self.console = self.folder / "AcCoreConsole"
        self.console.write_text(FAKE_CONSOLE.format(python=sys.executable, readback=READBACK), encoding="utf-8")
        self.console.chmod(0o755)

    def cli(self, *args, **env):
        result = subprocess.run([sys.executable, str(SCRIPTS / "dxf_to_dwg.py"), *map(str, args)],
                                env={**os.environ, "ACCORECONSOLE_BIN": str(self.console), **env},
                                capture_output=True, text=True)
        return result.returncode, json.loads(result.stdout)

    def test_output_link_does_not_overwrite_its_target(self):
        for fallback in AC_MODES:
            link = self.folder / f"export{fallback}.dwg"
            link.symlink_to(self.dst)
            code, report = self.cli(self.src, link, AC_TOOLS_DISABLE=fallback)
            self.assertEqual(code, 0, report)
            self.assertFalse(link.is_symlink())
            self.assertEqual(link.read_bytes(), b"AC1032fake dwg")
            self.assertEqual(self.dst.read_bytes(), b"previous delivery")

    def test_sibling_drawings_and_plot_styles_visible_only_as_inputs(self):
        refs = ["底图.DWG", "ref.dxf", "图纸.ctb", "style.STB"]
        for name in refs + ["IN.DXF", "OUT.DWG", "save.scr", "verify.scr", "acad.lsp", ".hidden.dwg"]:
            (self.folder / name).write_text(name)
        (self.folder / "folder.dwg").mkdir()
        (self.folder / "linked.dwg").symlink_to(self.folder / refs[0])
        os.mkfifo(self.folder / "pipe.stb")
        os.link(self.src, self.folder / "alias.dxf")
        os.link(self.dst, self.folder / "old.dwg")
        trace = self.folder / "trace"
        for fallback in AC_MODES:
            for verify in (True, False):
                with self.subTest(fallback=fallback, verify=verify):
                    trace.write_text("")
                    args = [] if verify else ["--no-verify"]
                    code, report = self.cli(self.src, self.dst, *args, AC_TOOLS_DISABLE=fallback,
                                            FAKE_DWG_TRACE=str(trace), FAKE_DWG_TOTAL="0")
                    self.assertEqual(code, 1 if verify else 0, report)
                    calls = [json.loads(line) for line in trace.read_text().splitlines()]
                    self.assertEqual([ro for ro, *_ in calls], [False, True] if verify else [False])
                    for ro, names, content in calls:
                        expected = refs + ["in.dxf", "save.scr"] + (["out.dwg", "verify.scr"] if ro else [])
                        self.assertEqual(names, sorted(expected))
                        self.assertEqual(content, refs)
                    self.assertEqual(self.src.read_bytes(), b"DXF source")
                    self.assertEqual(self.dst.read_bytes(), b"previous delivery" if verify else b"AC1032fake dwg")
                    if not verify:
                        self.dst.unlink()
                        os.link(self.folder / "old.dwg", self.dst)
        for name in refs + ["IN.DXF", "OUT.DWG", "save.scr", "verify.scr"]:
            self.assertEqual((self.folder / name).read_text(), name)

    def test_fallback_rejects_wrong_version_before_publish(self):
        code, report = self.cli(self.src, self.dst, "--version", "2000", AC_TOOLS_DISABLE="1")
        self.assertEqual(code, 1, report)
        self.assertEqual(report["expected_magic"], "AC1015")
        self.assertEqual(self.dst.read_bytes(), b"previous delivery")

    def test_timeout_must_be_bounded_before_launch(self):
        for fallback in AC_MODES:
            p = subprocess.run([sys.executable, str(SCRIPTS / "dxf_to_dwg.py"),
                                str(self.src), str(self.dst), "--timeout", str(2**64-1)],
                               env={**os.environ, "AC_TOOLS_DISABLE": fallback,
                                    "ACCORECONSOLE_BIN": str(self.console)},
                               capture_output=True, timeout=5)
            self.assertEqual(p.returncode, 2, p.stderr)
            self.assertEqual(self.dst.read_bytes(), b"previous delivery")

    def test_json_report_and_exit_codes(self):
        code, report = self.cli(self.src, self.dst)
        self.assertEqual((code, report["status"], report["total_entities"]), (0, "ok", 1))
        self.assertEqual(report["source"]["layouts"], ["Model", "图纸一"])
        self.assertEqual(self.dst.read_bytes(), b"AC1032fake dwg")

    def test_entity_count_change_keeps_previous_dwg(self):
        code, report = self.cli(self.src, self.dst, FAKE_DWG_TOTAL="0")
        self.assertEqual((code, report["status"]), (1, "failed"))
        self.assertIn("total_entities", report["reason"])
        self.assertEqual(self.dst.read_bytes(), b"previous delivery")

    def test_input_and_console_problems(self):
        self.assertEqual(self.cli(self.folder / "missing.dxf", self.dst)[0], 2)
        code, report = self.cli(self.src, self.dst, ACCORECONSOLE_BIN=str(self.folder / "none"))
        self.assertEqual((code, report["status"]), (2, "error"))
        self.assertEqual(self.dst.read_bytes(), b"previous delivery")

    def test_cli_rejects_samefile_symlink_hardlink_and_supports_no_verify(self):
        hardlink = self.folder / "alias.dwg"
        os.link(self.src, hardlink)
        symlink = self.folder / "link.dwg"
        symlink.symlink_to(self.src)
        dangling_pdf = self.folder / "dangling.dwg"
        dangling_pdf.symlink_to(self.folder / "missing.pdf")
        directory = self.folder / "dir.dwg"
        directory.mkdir()
        for dst in (self.src, hardlink, symlink, dangling_pdf, directory, self.folder / "bad.pdf"):
            with self.subTest(dst=dst):
                code, report = self.cli(self.src, dst)
                self.assertEqual((code, report["status"]), (2, "error"))
        self.assertEqual(self.src.read_bytes(), b"DXF source")

        code, report = self.cli(self.src, self.dst, "--no-verify")
        self.assertEqual((code, report["status"], report["verified"]), (0, "ok", False))
        self.assertEqual(self.dst.read_bytes(), b"AC1032fake dwg")

    def test_version_mismatch_and_truncated_header_keep_previous_dwg(self):
        # 1. Requested --version 2000 (AC1015), but console writes AC1032 with matching readback!
        code, report = self.cli(
            self.src,
            self.dst,
            "--version",
            "2000",
            FAKE_DWG_PAYLOAD="AC1032fake dwg",
        )
        self.assertEqual((code, report["status"]), (1, "failed"))
        self.assertEqual(report["requested_version"], "2000")
        self.assertEqual(report["expected_magic"], "AC1015")
        self.assertEqual(report["actual_magic"], "AC1032")
        self.assertIn("AC1015", report["reason"])
        self.assertIn("AC1032", report["reason"])
        self.assertEqual(self.dst.read_bytes(), b"previous delivery")

        # 2. Truncated < 6 byte header -> failed (exit 1), existing .dwg untouched!
        code, report = self.cli(
            self.src,
            self.dst,
            "--version",
            "2018",
            FAKE_DWG_PAYLOAD="AC10",
        )
        self.assertEqual((code, report["status"]), (1, "failed"))
        self.assertEqual(report["requested_version"], "2018")
        self.assertEqual(report["expected_magic"], "AC1032")
        self.assertEqual(report["actual_magic"], "AC10")
        self.assertEqual(self.dst.read_bytes(), b"previous delivery")

        # 3. Non-AC10xx 6-byte header -> failed (exit 1), existing .dwg untouched!
        code, report = self.cli(
            self.src,
            self.dst,
            "--version",
            "2018",
            FAKE_DWG_PAYLOAD="NOTDWGpayload",
        )
        self.assertEqual((code, report["status"]), (1, "failed"))
        self.assertEqual(self.dst.read_bytes(), b"previous delivery")

        # 4. Exact matching --version 2000 -> AC1015 succeeds and publishes
        code, report = self.cli(
            self.src,
            self.dst,
            "--version",
            "2000",
            FAKE_DWG_PAYLOAD="AC1015fake 2000 dwg",
        )
        self.assertEqual((code, report["status"], report["version_magic"]), (0, "ok", "AC1015"))
        self.assertEqual(self.dst.read_bytes(), b"AC1015fake 2000 dwg")

    def test_tilde_expansion_and_trailing_slash_rejection(self):
        home = self.folder / "fake_home"
        home.mkdir()
        (home / "in.dxf").write_bytes(self.src.read_bytes())
        for disable in ("0", "1"):
            with self.subTest(disable=disable):
                out_name = f"out_{disable}.dwg"
                code, report = self.cli(
                    "~/in.dxf",
                    f"~/{out_name}",
                    HOME=str(home),
                    AC_TOOLS_DISABLE=disable,
                    FAKE_DWG_PAYLOAD="AC1032tilde ok",
                )
                self.assertEqual((code, report["status"]), (0, "ok"), report)
                self.assertEqual((home / out_name).read_bytes(), b"AC1032tilde ok")

                bad_code, bad_rep = self.cli(
                    self.src,
                    str(self.folder / f"dir_{disable}.dwg") + "/",
                    AC_TOOLS_DISABLE=disable,
                )
                self.assertEqual(bad_code, 2, bad_rep)
                self.assertFalse((self.folder / f"dir_{disable}.dwg").exists())


if __name__ == "__main__":
    unittest.main()
