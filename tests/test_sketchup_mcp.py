"""Tests for the bundled zero-dependency SketchUp MCP enhancement wrapper."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SKILL = Path("skills/agent-creator-mac")
SU = SKILL / "mcp/sketchup"
NODE = shutil.which("node") or next(
    (p for p in ("/Users/yixing/nodejs/bin/node", "/opt/homebrew/bin/node", "/usr/local/bin/node") if Path(p).is_file()),
    None,
)


@unittest.skipUnless(NODE, "requires Node.js")
class SketchUpMCPTest(unittest.TestCase):
    def test_enhanced_wrapper_contract(self):
        proc = subprocess.run(
            [NODE, "--test", str(ROOT / SU / "enhanced.test.mjs")],
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(proc.returncode, 0, f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}")

    @unittest.skipUnless(shutil.which("rsync"), "requires rsync")
    def test_isolated_install_with_cjk_spaces_and_opt_out(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            profile = root / "非默认 目录"
            env = dict(
                os.environ,
                HOME=str(root),
                CODEX_HOME=str(profile),
                XDG_STATE_HOME=str(root / "state"),
            )
            env.pop("SKETCHUP_MCP_ENHANCED", None)
            subprocess.run(
                ["bash", str(ROOT / "install.sh"), "--client", "codex"],
                env=env,
                check=True,
                capture_output=True,
                timeout=30,
            )
            entry = profile / SKILL / "mcp/sketchup/enhanced.mjs"
            self.assertEqual(entry.read_bytes(), (ROOT / SU / "enhanced.mjs").read_bytes())
            self.assertTrue((profile / SKILL / "scripts/skp_audit.py").is_file())

            mock_upstream = root / "mock_stock.mjs"
            mock_upstream.write_text(
                """
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  if (msg.method === 'initialize') {
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0', id: msg.id,
      result: { protocolVersion: '2025-03-26', serverInfo: { name: 'sketchup', version: '1.10.0' }, capabilities: { tools: {} }, instructions: 'stock' }
    }) + '\\n');
  } else if (msg.method === 'tools/list') {
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0', id: msg.id,
      result: { tools: [
        { name: 'ping', description: 'ping', inputSchema: { type: 'object', properties: {} } },
        { name: 'run_ruby', description: 'ruby', inputSchema: { type: 'object', properties: { code: { type: 'string' } } } }
      ] }
    }) + '\\n');
  }
});
rl.on('close', () => process.exit(0));
""",
                encoding="utf-8",
            )

            req_payload = (
                json.dumps({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}})
                + "\n"
                + json.dumps({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})
                + "\n"
            )
            for enabled in (True, False):
                with self.subTest(enabled=enabled):
                    run_env = dict(env, SKETCHUP_MCP_UPSTREAM=str(mock_upstream))
                    if not enabled:
                        run_env["SKETCHUP_MCP_ENHANCED"] = "0"
                    proc = subprocess.run(
                        [NODE, str(entry)],
                        input=req_payload,
                        env=run_env,
                        cwd=root,
                        text=True,
                        capture_output=True,
                        timeout=10,
                    )
                    self.assertEqual(proc.returncode, 0, proc.stderr)
                    lines = [json.loads(l) for l in proc.stdout.splitlines() if l.strip()]
                    tools_resp = next(m for m in lines if m.get("id") == 2)
                    names = [t["name"] for t in tools_resp["result"]["tools"]]
                    self.assertIn("ping", names)
                    self.assertEqual("capture_views" in names, enabled)
                    self.assertEqual("get_hierarchy" in names, enabled)


if __name__ == "__main__":
    unittest.main()
