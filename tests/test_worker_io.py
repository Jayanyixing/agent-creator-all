"""Regression checks with local helper processes only; no desktop actions."""
from __future__ import annotations

import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import unittest

from rust_checks import CARGO, build_binary


@unittest.skipUnless(CARGO, "requires native builds")
class WorkerIoTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name).resolve()
        self.script = self.home / "upstream.py"
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(
            ("SKETCHUP_MCP_", "PHOTOSHOP_MCP_", "PSMCP_", "CAD_DRAWING", "AC_TOOLS_BIN"))}
        guard = socket.socket()
        self.addCleanup(guard.close)
        guard.bind(("127.0.0.1", 0))
        host, port = guard.getsockname()
        self.assertNotIn(port, (0, 9876))
        self.env.update(SKETCHUP_MCP_HOST=host, SKETCHUP_MCP_PORT=str(port),
                        HOME=str(self.home), SKETCHUP_MCP_UPSTREAM=str(self.script),
                        SKETCHUP_MCP_NODE=sys.executable, SKETCHUP_MCP_TIMEOUT="5",
                        PHOTOSHOP_MCP_NODE=sys.executable, PHOTOSHOP_MCP_UPSTREAM=str(self.script),
                        PHOTOSHOP_MCP_TIMEOUT_MS="450",
                        CAD_DRAWINGS_PY=str(self.script), CAD_DRAWING_PYTHON=sys.executable)

    def request(self, binary, name, args):
        msg = dict(jsonrpc="2.0", id=1, method="tools/call", params=dict(name=name, arguments=args))
        p = subprocess.run([build_binary(binary)], env=self.env, cwd=self.home, timeout=12,
                           capture_output=True, text=True, input=json.dumps(msg) + "\n")
        self.assertEqual(p.returncode, 0, p.stderr)
        return json.loads(p.stdout)["result"]

    def test_timeout_also_limits_dispatch_of_large_requests(self):
        # Sleeping before reading makes the first payload fill the pipe.
        # The fake worker exits on its own, so a regression cannot hang CI.
        self.script.write_text("""import json, sys, time
if '--worker' not in sys.argv:
    query = json.loads(sys.stdin.readline())
    assert query['method'] == 'initialize'
    print(json.dumps(dict(jsonrpc='2.0', id=query['id'], result={})), flush=True)
time.sleep(8)
""")
        for binary, name in [("photoshop-mcp-rs", "nonvisual_mock"),
                             ("cad-dxf-rs", "drawing_run"),
                             ("sketchup-mcp-rs", "run_ruby")]:
            with self.subTest(binary=binary):
                args = {"code": "#" + "a" * 850_000}
                if name == "drawing_run":
                    args["timeout"] = 1
                result = self.request(binary, name, args)
                self.assertTrue(result["isError"])
                self.assertIn("timed out writing", result["content"][0]["text"])

    def test_absent_or_wrong_edit_receipt_is_not_success(self):
        self.script.write_text("""import json, sys, os
for line in sys.stdin:
    req = json.loads(line)
    if 'id' not in req: continue
    reply = dict(id=req['id'], jsonrpc='2.0')
    if req['method']=='initialize':
        reply['result']={}
    elif os.environ['RESPONSE'] != 'missing':
        reply['result']=json.loads(os.environ['RESPONSE'])
    print(json.dumps(reply), flush=True)
""")
        for binary in ["photoshop-mcp-rs", "sketchup-mcp-rs"]:
            for response in ["missing", "null", '"success"', '{}', '{"ok":false}']:
                with self.subTest(binary=binary, response=response):
                    self.env["RESPONSE"] = response
                    result = self.request(binary, "nonvisual_mock", {})
                    self.assertTrue(result.get("isError"), result)

    def test_contradictory_offline_audits_cannot_pass(self):
        psd = self.home / "test.psd"
        psd.write_bytes(b"mock")
        tool = self.home / "ac-tools"
        self.env["AC_TOOLS_BIN"] = str(tool)
        for report in [{}, {"fail":"not verified"}, {"fail":[], "error":"invalid"},
                       {"ok":False, "fail":[]}, {"fail":["required layer missing"]}]:
            with self.subTest(report=report):
                tool.write_text("#!/bin/sh\necho '" + json.dumps(report) + "'\n")
                tool.chmod(0o700)
                reply = self.request("photoshop-mcp-rs", "photoshop_audit_psd", {"path":str(psd)})
                self.assertTrue(reply.get("isError"))
                self.assertFalse(reply["structuredContent"]["passed"])


if __name__ == "__main__":
    unittest.main()
