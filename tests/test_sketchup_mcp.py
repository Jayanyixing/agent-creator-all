"""Tests for the native Rust SketchUp headless + desktop dual-engine MCP server."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SKILL = Path("skills/agent-creator-mac")
SU = SKILL / "mcp/sketchup"
CARGO = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
BIN = next(
    (
        p
        for p in (
            ROOT / SU / "dist/sketchup-mcp-rs",
            Path.home() / ".local/bin/sketchup-mcp-rs",
            ROOT / SU / "target/release/sketchup-mcp-rs",
        )
        if p.is_file()
    ),
    None,
)
NODE = shutil.which("node") or next(
    (
        p
        for p in (
            "/Users/yixing/nodejs/bin/node",
            "/opt/homebrew/bin/node",
            "/usr/local/bin/node",
            "/Applications/ChatGPT.app/Contents/Resources/node",
        )
        if Path(p).is_file()
    ),
    None,
)


def _make_synthetic_skp(dest: Path, version: str = "26.0.428") -> None:
    hdr = f"\ufeff\u0effSketchUp Model\ufeff{{{version}}}VFF".encode("utf-16-le")
    with tempfile.NamedTemporaryFile(suffix=".zip", delete=False) as tf:
        tmp_zip = Path(tf.name)
    try:
        with zipfile.ZipFile(tmp_zip, "w", compression=zipfile.ZIP_STORED) as zf:
            zf.writestr("model.dat", b"SKP_PAYLOAD" * 200)
            zf.writestr("meta/preview_thumbnail.png", b"\x89PNG\r\n\x1a\n" + b"\x00" * 32)
        dest.write_bytes(hdr + tmp_zip.read_bytes())
    finally:
        tmp_zip.unlink(missing_ok=True)


class SketchUpRustMCPTest(unittest.TestCase):
    @unittest.skipUnless(Path(CARGO).is_file(), "requires Rust cargo toolchain")
    def test_rust_unit_tests(self):
        env = dict(os.environ, PATH=f"{Path.home() / '.cargo/bin'}:{os.environ.get('PATH', '')}")
        proc = subprocess.run(
            [CARGO, "test", "--manifest-path", str(ROOT / SU / "Cargo.toml")],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )
        self.assertEqual(proc.returncode, 0, f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}")

    @unittest.skipUnless(BIN, "requires compiled sketchup-mcp-rs binary")
    def test_cli_audit_and_headless_mcp_protocol(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            skp = root / "测试模型 01.skp"
            _make_synthetic_skp(skp, "26.0.428")
            thumb = root / "thumb.png"

            # 1. Native Rust CLI audit
            proc = subprocess.run(
                [str(BIN), "audit", str(skp), "--expected-version", "2021+", "--require-thumbnail", "--extract-thumbnail", str(thumb)],
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            report = json.loads(proc.stdout)
            self.assertTrue(report["ok"])
            self.assertEqual(report["header"]["version_raw"], "26.0.428")
            self.assertTrue(thumb.is_file())

            # 2. MCP tools/list works in headless-only mode even when upstream is absent
            req_payload = (
                json.dumps({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}})
                + "\n"
                + json.dumps({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})
                + "\n"
            )
            env_missing = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs"))
            env_missing.pop("SKETCHUP_MCP_ENHANCED", None)
            p_headless = subprocess.run(
                [str(BIN)],
                input=req_payload,
                env=env_missing,
                text=True,
                capture_output=True,
                timeout=15,
            )
            self.assertEqual(p_headless.returncode, 0, p_headless.stderr)
            lines = [json.loads(l) for l in p_headless.stdout.splitlines() if l.strip()]
            names = [t["name"] for t in next(m for m in lines if m.get("id") == 2)["result"]["tools"]]
            self.assertIn("skp_headless_info", names)
            self.assertIn("skp_headless_export_obj", names)
            self.assertIn("skp_headless_save_version", names)

    @unittest.skipUnless(BIN and NODE and shutil.which("rsync"), "requires sketchup-mcp-rs, node, and rsync")
    def test_isolated_install_and_dual_engine_merge_with_opt_out(self):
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
            dst_su = profile / SKILL / "mcp/sketchup"
            self.assertTrue((dst_su / "Cargo.toml").is_file())
            self.assertTrue((dst_su / "build_and_install.sh").is_file())
            self.assertTrue((dst_su / "src/headless.rs").is_file())
            self.assertFalse((dst_su / "target").exists())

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
                    run_env = dict(env, SKETCHUP_MCP_UPSTREAM=str(mock_upstream), SKETCHUP_MCP_NODE=NODE)
                    if not enabled:
                        run_env["SKETCHUP_MCP_ENHANCED"] = "0"
                    proc = subprocess.run(
                        [str(BIN)],
                        input=req_payload,
                        env=run_env,
                        cwd=root,
                        text=True,
                        capture_output=True,
                        timeout=15,
                    )
                    self.assertEqual(proc.returncode, 0, proc.stderr)
                    lines = [json.loads(l) for l in proc.stdout.splitlines() if l.strip()]
                    names = [t["name"] for t in next(m for m in lines if m.get("id") == 2)["result"]["tools"]]
                    self.assertIn("ping", names)
                    self.assertEqual("skp_headless_info" in names, enabled)
                    self.assertEqual("capture_views" in names, enabled)
                    self.assertEqual("get_hierarchy" in names, enabled)


if __name__ == "__main__":
    unittest.main()
