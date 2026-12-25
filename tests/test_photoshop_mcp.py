"""The installed Photoshop entry must work without any original Codex home or live app."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SKILL = Path("skills/agent-creator-mac")
PS = SKILL / "mcp/photoshop"
NODE = shutil.which("node")


@unittest.skipUnless(NODE, "requires Node.js")
class PhotoshopMCPTest(unittest.TestCase):
    def test_feedback_contract(self):
        subprocess.run([NODE, "--test", str(ROOT / PS / "feedback.test.mjs")],
                       check=True, capture_output=True, timeout=30)

    @unittest.skipUnless(shutil.which("rsync"), "requires rsync")
    def test_isolated_install_and_opt_out(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            profile = root / "非默认 目录"
            env = dict(os.environ, HOME=str(root), CODEX_HOME=str(profile),
                       XDG_STATE_HOME=str(root / "state"))
            env.pop("PSMCP_VISUAL", None)
            subprocess.run(["bash", str(ROOT / "install.sh"), "--client", "codex"],
                           env=env, check=True, capture_output=True, timeout=30)
            entry = profile / PS / "visual.mjs"
            self.assertEqual(entry.read_bytes(), (ROOT / PS / "visual.mjs").read_bytes())
            self.assertIn("--expected-text", (profile / SKILL / "scripts/psd_audit.py").read_text())
            # Stand in for the locked package. No Photoshop, Apple events or network in CI.
            dist = entry.parent / "node_modules/@alisaitteke/photoshop-mcp/dist"
            for dirname in ["core", "tools", "utils"]:
                (dist / dirname).mkdir(parents=True)
            (dist / "package.json").write_text('{"type":"module"}')
            (dist / "core/server.js").write_text("""
export class PhotoshopMCPServer {
  toolRegistry = new Map([["photoshop_execute_script", {
    name:"photoshop_execute_script", description:"script", inputSchema:{properties:{}}
  }]])
  session = {getConnection:()=>({})}
  server = {_instructions:"stock"}
  constructor(){
    const r=this.toolRegistry
    r.list=()=>[...r.values()]
    r.register=r.set
    r.execute=async()=>({})
  }
  async start(){ console.log(JSON.stringify([...this.toolRegistry.keys()])) }
}
""")
            (dist / "tools/atomic-shared.js").write_text("export function runSnippet() {}")
            (dist / "utils/extendscript-result.js").write_text("export function parseExtendScriptPayload() {}")
            (dist / "index.js").write_text(
                "import {PhotoshopMCPServer} from './core/server.js'; await new PhotoshopMCPServer().start()")
            for enabled in (True, False):
                with self.subTest(enabled=enabled):
                    if not enabled:
                        env["PSMCP_VISUAL"] = "0"
                    data = subprocess.check_output([NODE, str(entry)], env=env, cwd=root,
                                                   text=True, timeout=10)
                    names = json.loads(data)
                    self.assertIn("photoshop_execute_script", names)
                    self.assertEqual("photoshop_inspect_canvas" in names, enabled)
