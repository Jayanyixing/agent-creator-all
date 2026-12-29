"""Exercise both entry points with a console helper that inherits the pipes."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

from rust_checks import AC_MODES, SKILL, bind_ac_tools
from test_autocad_mcp import accore, CAD_DXF_BIN


setUpModule = bind_ac_tools
CLI = SKILL / "scripts/dxf_to_dwg.py"


@unittest.skipUnless(os.name == "posix", "POSIX console sessions")
class ConsoleTimeoutTest(unittest.TestCase):
    def test_inherited_pipes_share_the_deadline_and_prevent_late_publication(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            console = root / "console"
            source, target = root / "source.dxf", root / "result.dwg"
            source.write_bytes(b"input")
            target.write_bytes(b"previous")
            helper = """import signal, time
from pathlib import Path
signal.signal(signal.SIGTERM, signal.SIG_IGN)
Path('started').touch()
time.sleep(1.6)
Path('late').touch()
"""
            console.write_text(f"""#!{sys.executable} -S
import subprocess, sys
from pathlib import Path
subprocess.Popen([sys.executable, '-S', '-c', {helper!r}], cwd=Path(__file__).parent)
Path('out.dwg').write_bytes(b'AC1032 fake')
print('CADMCP|converted')
print('CADMCP|__DONE__')
# Exit successfully while a helper still owns stdout and stderr.
""")
            console.chmod(0o700)
            env = dict(os.environ, ACCORECONSOLE_BIN=str(console), CAD_ACCORECONSOLE=str(console),
                       TMPDIR=str(root), CAD_WORKDIR=str(root))
            modes = ["cli" + n for n in AC_MODES] + ["python"] + (["rust"] if CAD_DXF_BIN else [])
            for mode in modes:
                with self.subTest(mode=mode):
                    (root / "started").unlink(missing_ok=True)
                    (root / "late").unlink(missing_ok=True)
                    if mode == "python":
                        with self.assertRaisesRegex(accore.ToolError, "did not finish"):
                            accore.run([console], timeout=1, cwd=root)
                    elif mode == "rust":
                        args = dict(input_path=str(source), output_path=str(target), version="2018",
                                    verify=False, timeout=1)
                        req = dict(jsonrpc="2.0", id=1, method="tools/call",
                                   params=dict(name="autocad_convert", arguments=args))
                        proc = subprocess.run([CAD_DXF_BIN], input=json.dumps(req)+"\n", cwd=root, env=env,
                                              capture_output=True, text=True, timeout=12)
                        self.assertTrue(json.loads(proc.stdout)["result"].get("isError"), proc.stdout)
                    else:
                        proc = subprocess.run([sys.executable, "-B", CLI, source, target, "--no-verify",
                                               "--timeout", "1"], cwd=root, env=dict(env, AC_TOOLS_DISABLE=mode[-1]),
                                              capture_output=True, text=True, timeout=12)
                        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
                        self.assertIn("TimeoutExpired", json.loads(proc.stdout)["reason"])
                    self.assertTrue((root / "started").exists())
                    # A leaked helper would write after the one-second deadline.
                    time.sleep(max(0, (root / "started").stat().st_mtime + 1.85 - time.time()))
                    self.assertFalse((root / "late").exists())
                    self.assertEqual(target.read_bytes(), b"previous")
