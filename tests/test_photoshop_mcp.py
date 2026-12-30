"""Tests for both the legacy JS visual wrapper and the native Rust `photoshop-mcp-rs` MCP server."""
from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import stat
import sys
import time
import subprocess
import tempfile
import unittest

from rust_checks import CARGO, build_binary

ROOT = Path(__file__).resolve().parents[1]
SKILL = Path("skills/agent-creator-mac")
PS = SKILL / "mcp/photoshop"
NODE = shutil.which("node")

# Real 4x4 PNG and 4x4 JPEG fixtures (no Pillow dependency required on macOS system Python 3.9).
VALID_PNG_B64 = (
    "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAEUlEQVR4nGOoWHACjhiI4wAAB2EeAcWMSPoAAAAASUVORK5CYII="
)
VALID_JPG_B64 = (
    "/9j/4AAQSkZJRgABAQAASABIAAD/4QBMRXhpZgAATU0AKgAAAAgAAYdpAAQAAAABAAAAGgAAAAAAA6ABAAMAAAABAAEAAKAC"
    "AAQAAAABAAAABKADAAQAAAABAAAABAAAAAD/7QA4UGhvdG9zaG9wIDMuMAA4QklNBAQAAAAAAAA4QklNBCUAAAAAABDUHYzZ"
    "jwCyBOmACZjs+EJ+/8AAEQgABAAEAwEiAAIRAQMRAf/EAB8AAAEFAQEBAQEBAAAAAAAAAAABAgMEBQYHCAkKC//EALUQAAIB"
    "AwMCBAMFBQQEAAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYnKCkqNDU2Nzg5OkNE"
    "RUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfI"
    "ycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+v/EAB8BAAMBAQEBAQEBAQEAAAAAAAABAgMEBQYHCAkKC//EALURAAIB"
    "AgQEAwQHBQQEAAECdwABAgMRBAUhMQYSQVEHYXETIjKBCBRCkaGxwQkjM1LwFWJy0QoWJDThJfEXGBkaJicoKSo1Njc4OTpD"
    "REVGR0hJSlNUVVZXWFlaY2RlZmdoaWpzdHV2d3h5eoKDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXG"
    "x8jJytLT1NXW19jZ2uLj5OXm5+jp6vLz9PX29/j5+v/bAEMAAgICAgICAwICAwUDAwMFBgUFBQUGCAYGBgYGCAoICAgICAgK"
    "CgoKCgoKCgwMDAwMDA4ODg4ODw8PDw8PDw8PD//bAEMBAgICBAQEBwQEBxALCQsQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQ"
    "EBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEP/dAAQAAf/aAAwDAQACEQMRAD8A9kooor9sPyM//9k="
)


class _McpSession:
    def __init__(self, binary: Path, extra_env: dict[str, str] | None = None, *, cwd: Path | None = None) -> None:
        env = dict(os.environ)
        for key in (
            "PSMCP_VISUAL",
            "PHOTOSHOP_MCP_UPSTREAM",
            "PHOTOSHOP_MCP_QUEUE_WAIT_MS",
            "PHOTOSHOP_MCP_TIMEOUT",
            "PHOTOSHOP_MCP_TIMEOUT_MS",
            "AC_TOOLS_BIN",
        ):
            env.pop(key, None)
        if extra_env:
            env.update(extra_env)
        self.proc = subprocess.Popen(
            [str(binary)],
            cwd=cwd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        self._next_id = 1

    def __enter__(self) -> _McpSession:
        return self

    def __exit__(self, *_exc: object) -> None:
        try:
            if self.proc.stdin:
                self.proc.stdin.close()
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()
            self.proc.wait(timeout=5)
        finally:
            if self.proc.stdout:
                self.proc.stdout.close()
            if self.proc.stderr:
                self.proc.stderr.close()

    def request(self, method: str, params: dict[str, object] | None = None) -> dict[str, object]:
        req_id = self._next_id
        self._next_id += 1
        msg: dict[str, object] = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            msg["params"] = params
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            stderr = self.proc.stderr.read() if self.proc.stderr else ""
            raise AssertionError(f"Unexpected EOF from photoshop-mcp-rs. stderr={stderr!r}")
        resp = json.loads(line)
        assert resp.get("id") == req_id, f"Mismatched id: {resp}"
        return resp

    def notify(self, method: str, params: dict[str, object] | None = None) -> None:
        msg: dict[str, object] = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def initialize(self) -> dict[str, object]:
        resp = self.request(
            "initialize",
            {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "py-test", "version": "1.0"},
            },
        )
        self.notify("notifications/initialized")
        return resp

    def call_tool(self, name: str, arguments: dict[str, object]) -> dict[str, object]:
        resp = self.request("tools/call", {"name": name, "arguments": arguments})
        assert "error" not in resp, f"Unexpected JSON-RPC error: {resp}"
        return resp["result"]  # type: ignore[return-value]


def _write_mock_upstream(dirpath: Path, log_path: Path) -> Path:
    script = f"""
import fs from 'node:fs';
import readline from 'node:readline';

const LOG = {json.dumps(str(log_path))};
const VALID_JPG = Buffer.from({json.dumps(VALID_JPG_B64)}, 'base64');
const VALID_PNG = Buffer.from({json.dumps(VALID_PNG_B64)}, 'base64');
const activeDocId = Number(process.env.MOCK_ACTIVE_ID ?? 77);
const captureMode = process.env.MOCK_CAPTURE_MODE ?? 'ok';

function logEvent(ev) {{
  fs.appendFileSync(LOG, JSON.stringify(ev) + '\\n');
}}

const TOOLS = [
  {{
    name: 'photoshop_execute_script',
    description: 'Execute JSX',
    annotations: {{ readOnlyHint: false }},
    inputSchema: {{ type: 'object', properties: {{ code: {{ type: 'string' }}, document_id: {{ type: ['number', 'null'] }} }} }}
  }},
  {{
    name: 'photoshop_move_layer',
    description: 'Move layer',
    annotations: {{ readOnlyHint: false }},
    inputSchema: {{ type: 'object', properties: {{ document_id: {{ type: ['number', 'null'] }}, deltaX: {{ type: 'number' }}, crash: {{ type: 'boolean' }} }} }}
  }},
  {{
    name: 'photoshop_apply_gaussian_blur',
    description: 'Blur',
    annotations: {{ readOnlyHint: false }},
    inputSchema: {{ type: 'object', properties: {{ radius: {{ type: 'number' }} }} }}
  }},
  {{
    name: 'photoshop_apply_readonly_probe',
    description: 'RO apply',
    annotations: {{ readOnlyHint: true }},
    inputSchema: {{ type: 'object', properties: {{}} }}
  }},
  {{
    name: 'photoshop_get_state',
    description: 'State',
    annotations: {{ readOnlyHint: true }},
    inputSchema: {{ type: 'object', properties: {{}} }}
  }},
  {{
    name: 'photoshop_close_document',
    description: 'Close',
    annotations: {{ readOnlyHint: false }},
    inputSchema: {{ type: 'object', properties: {{ document_id: {{ type: ['number', 'null'] }} }} }}
  }}
];

function extractFileLit(code, suffix) {{
  const escaped = suffix.replace('.', '\\\\.');
  const re = new RegExp('new File\\\\(("[^"]*' + escaped + '")\\\\)');
  const m = re.exec(code);
  return m ? JSON.parse(m[1]) : null;
}}

const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});
rl.on('line', line => {{
  const t = line.trim();
  if (!t) return;
  const msg = JSON.parse(t);
  if (msg.id === undefined) {{
    logEvent({{ notify: msg.method }});
    return;
  }}
  logEvent({{ method: msg.method, name: msg.params?.name, args: msg.params?.arguments }});

  if (msg.method === 'initialize') {{
    process.stdout.write(JSON.stringify({{
      jsonrpc: '2.0', id: msg.id,
      result: {{
        protocolVersion: msg.params?.protocolVersion || '2025-03-26',
        serverInfo: {{ name: 'mock-stock-ps', version: '1.7.38' }},
        capabilities: {{ tools: {{}} }}
      }}
    }}) + '\\n');
    return;
  }}
  if (msg.method === 'tools/list') {{
    const upMode = process.env.MOCK_UPSTREAM_MODE ?? 'stock';
    const list = upMode === 'no_execute_script'
      ? TOOLS.filter(t => t.name !== 'photoshop_execute_script')
      : TOOLS;
    process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ tools: list }} }}) + '\\n');
    return;
  }}
  if (msg.method === 'tools/call') {{
    const {{ name, arguments: args = {{}} }} = msg.params;
    if (args.crash) process.exit(1);
    if (name === 'photoshop_apply_readonly_probe') {{
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0', id: msg.id,
        result: {{ content: [{{ type: 'text', text: JSON.stringify({{ ok: true, readonly: true }}) }}] }}
      }}) + '\\n');
      return;
    }}
    if (name === 'photoshop_get_state') {{
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0', id: msg.id,
        result: {{ content: [{{ type: 'text', text: JSON.stringify({{ ok: true, id: activeDocId }}) }}] }}
      }}) + '\\n');
      return;
    }}
    if (name === 'photoshop_close_document') {{
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0', id: msg.id,
        result: {{ content: [{{ type: 'text', text: 'closed' }}] }}
      }}) + '\\n');
      return;
    }}
    if (name === 'photoshop_move_layer') {{
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0', id: msg.id,
        result: {{
          content: [{{ type: 'text', text: 'moved' }}],
          structuredContent: {{ moved: true, document_id: args.document_id }}
        }}
      }}) + '\\n');
      return;
    }}
    if (name === 'photoshop_execute_script') {{
      const code = String(args.code || '');
      if (code.trim() === 'return app.documents.length ? app.activeDocument.id : 0;') {{
        process.stdout.write(JSON.stringify({{
          jsonrpc: '2.0', id: msg.id,
          result: {{ content: [{{ type: 'text', text: 'Custom script executed\\nResult: ' + JSON.stringify(String(activeDocId)) }}] }}
        }}) + '\\n');
        return;
      }}
      if (code.includes('__MCP_review__')) {{
        const idMatch = /app\\.activeDocument\\.id !== (\\d+)/.exec(code);
        const docId = idMatch ? Number(idMatch[1]) : activeDocId;
        const modeMatch = /var mode=("[^"]+"), box=(null|\\[[^\\]]+\\])/.exec(code);
        const mode = modeMatch ? JSON.parse(modeMatch[1]) : 'auto';
        const box = modeMatch ? JSON.parse(modeMatch[2]) : null;
        const viewPath = extractFileLit(code, 'view.jpg');
        const detailPath = extractFileLit(code, 'detail.png');
        let overview = false;
        let detail = false;
        let rect = box;
        if (mode !== 'detail' && viewPath) {{
          if (captureMode === 'corrupt_jpg') {{
            fs.writeFileSync(viewPath, Buffer.concat([Buffer.from([0xFF, 0xD8, 0xFF, 0xE0]), Buffer.alloc(64, 0xEE)]));
          }} else {{
            fs.writeFileSync(viewPath, VALID_JPG);
          }}
          overview = true;
        }}
        if ((mode === 'detail' || mode === 'both' || box) && detailPath) {{
          if (captureMode === 'corrupt_png_iend_crc') {{
            const bad = Buffer.from(VALID_PNG);
            bad[bad.length - 1] ^= 0xFF;
            fs.writeFileSync(detailPath, bad);
          }} else {{
            fs.writeFileSync(detailPath, VALID_PNG);
          }}
          detail = true;
          if (!rect) rect = [0, 0, 4, 4];
        }}
        const toSource = `({{id:${{docId}}, width:1900, height:3000, revision:9, overview:${{overview}}, detail:${{detail}}, ow:973, oh:1536${{rect ? ', rect:' + JSON.stringify(rect) : ''}}}})`;
        process.stdout.write(JSON.stringify({{
          jsonrpc: '2.0', id: msg.id,
          result: {{ content: [{{ type: 'text', text: 'Custom script executed\\nResult: ' + JSON.stringify(toSource) }}] }}
        }}) + '\\n');
        return;
      }}
      const stampPath = extractFileLit(code, 'stamp');
      if (stampPath) {{
        if (code.includes('UNCHANGED')) fs.writeFileSync(stampPath, `unchanged:${{activeDocId}}:9`);
        else if (code.includes('DETACHED')) fs.writeFileSync(stampPath, `detached:99:9`);
        else fs.writeFileSync(stampPath, `ready:${{activeDocId}}:9`);
      }}
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0', id: msg.id,
        result: {{ content: [{{ type: 'text', text: 'Custom script executed\\nResult: "ok"' }}] }}
      }}) + '\\n');
    }}
  }}
}});
"""
    mock_path = dirpath / "mock_upstream.mjs"
    mock_path.write_text(script, encoding="utf-8")
    return mock_path


@unittest.skipUnless(NODE, "requires Node.js")
class PhotoshopMCPTest(unittest.TestCase):
    def test_feedback_contract(self) -> None:
        subprocess.run(
            [NODE, "--test", str(ROOT / PS / "feedback.test.mjs")],
            check=True,
            capture_output=True,
            timeout=30,
        )

    @unittest.skipUnless(shutil.which("rsync"), "requires rsync")
    def test_isolated_install_and_opt_out(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            profile = root / "非默认 目录"
            env = dict(
                os.environ,
                HOME=str(root),
                CODEX_HOME=str(profile),
                XDG_STATE_HOME=str(root / "state"),
            )
            env.pop("PSMCP_VISUAL", None)
            subprocess.run(
                ["bash", str(ROOT / "install.sh"), "--client", "codex"],
                env=env,
                check=True,
                capture_output=True,
                timeout=30,
            )
            entry = profile / PS / "visual.mjs"
            self.assertEqual(entry.read_bytes(), (ROOT / PS / "visual.mjs").read_bytes())
            self.assertIn("--expected-text", (profile / SKILL / "scripts/psd_audit.py").read_text())
            # Stand in for the locked package. No Photoshop, Apple events or network in CI.
            dist = entry.parent / "node_modules/@alisaitteke/photoshop-mcp/dist"
            for dirname in ["core", "tools", "utils"]:
                (dist / dirname).mkdir(parents=True)
            (dist / "package.json").write_text('{"type":"module"}')
            (dist / "core/server.js").write_text(
                """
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
"""
            )
            (dist / "tools/atomic-shared.js").write_text("export function runSnippet() {}")
            (dist / "utils/extendscript-result.js").write_text(
                "export function parseExtendScriptPayload() {}"
            )
            (dist / "index.js").write_text(
                "import {PhotoshopMCPServer} from './core/server.js'; await new PhotoshopMCPServer().start()"
            )
            for enabled in (True, False):
                with self.subTest(enabled=enabled):
                    if not enabled:
                        env["PSMCP_VISUAL"] = "0"
                    data = subprocess.check_output(
                        [NODE, str(entry)], env=env, cwd=root, text=True, timeout=10
                    )
                    names = json.loads(data)
                    self.assertIn("photoshop_execute_script", names)
                    self.assertEqual("photoshop_inspect_canvas" in names, enabled)


@unittest.skipUnless(CARGO, "requires cargo on PATH")
class PhotoshopRustMCPTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.bin = build_binary("photoshop-mcp-rs")

    def test_client_upstream_discovery(self):
        for key in ("CODEX_HOME", "HERMES_HOME", "gemini"):
            with self.subTest(client=key), tempfile.TemporaryDirectory() as td:
                root = Path(td).resolve()
                binary = shutil.copy2(self.bin, root / self.bin.name)
                env = dict(os.environ, HOME=str(root), PHOTOSHOP_MCP_NODE=sys.executable, PSMCP_VISUAL="0")
                for name in ("PHOTOSHOP_MCP_UPSTREAM", "CODEX_HOME", "HERMES_HOME"):
                    env.pop(name, None)
                profile = root / (".gemini" if key == "gemini" else "用户 目录")
                if key != "gemini":
                    env[key] = str(profile)
                entry = profile / PS / "node_modules/@alisaitteke/photoshop-mcp/dist/index.js"
                entry.parent.mkdir(parents=True)
                entry.write_text("""import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if "id" in msg:
        print(json.dumps({"jsonrpc":"2.0", "id":msg["id"], "result":__file__}), flush=True)
""", encoding="utf-8")
                request = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "ping"})
                out = subprocess.check_output([binary], input=request + "\n", text=True,
                                              cwd=root, env=env, timeout=10)
                self.assertEqual(json.loads(out).get("result"), str(entry), out)

    def test_queued_and_inflight_cancel_and_independent_disk_audit(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            mock = root / "upstream.py"
            mock.write_text("""
import json, sys
from pathlib import Path
for line in sys.stdin:
    msg = json.loads(line)
    method = msg["method"]
    with open("log", "a") as handle:
        print(line.strip(), file=handle)
    if method == "tools/call" and msg["params"]["name"] == "photoshop_get_state":
        Path("started").touch()
        continue
    if method == "notifications/cancelled":
        msg["id"] = msg["params"]["requestId"]
    if "id" in msg:
        print(json.dumps({"jsonrpc":"2.0", "id":msg["id"], "result":{}}), flush=True)
""")
            ac = root / "mock-ac"
            ac.write_text("""#!/bin/sh
[ "$2" = "./-h" ] || exit 2
echo '{"fail":[],"warn":[]}'
""")
            ac.chmod(0o755)
            (root / "-h").write_bytes(b"8BPS")
            env = dict(os.environ, PHOTOSHOP_MCP_UPSTREAM=str(mock), PHOTOSHOP_MCP_NODE=sys.executable,
                       AC_TOOLS_BIN=str(ac), PHOTOSHOP_MCP_TIMEOUT_MS="3000", PSMCP_VISUAL="1")
            with subprocess.Popen([str(self.bin)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  cwd=td, env=env, text=True) as proc:
                def send(method, params, req=None):
                    msg = {"jsonrpc":"2.0", "method":method, "params":params}
                    if req is not None:
                        msg["id"] = req
                    proc.stdin.write(json.dumps(msg) + "\n")
                    proc.stdin.flush()

                send("initialize", {}, 1)
                self.assertEqual(json.loads(proc.stdout.readline())["id"], 1)
                send("notifications/initialized", {})
                send("tools/call", {"name":"photoshop_get_state"}, "running")
                for _ in range(200):
                    if (root / "started").exists():
                        break
                    time.sleep(.01)
                self.assertTrue((root / "started").exists())
                send("tools/call", {"name":"photoshop_delete_layer", "arguments":{"document_id":77}}, 42)
                # A duplicate must not steal the first queued edit's cancellation token.
                send("tools/call", {"name":"photoshop_delete_layer", "arguments":{"document_id":98}}, 42)
                send("notifications/cancelled", {"requestId":42})
                duplicate = json.loads(proc.stdout.readline())
                self.assertEqual(duplicate["id"], 42)
                self.assertEqual(duplicate["error"]["code"], -32600)
                send("tools/call", {"name":"photoshop_audit_psd", "arguments":{"path":"-h"}}, 43)
                reply = json.loads(proc.stdout.readline())
                self.assertEqual(reply["id"], 43)
                self.assertTrue(reply["result"]["structuredContent"]["passed"])
                send("ping", {}, 44)
                self.assertEqual(json.loads(proc.stdout.readline()), {"jsonrpc":"2.0", "id":44, "result":{}})
                send("notifications/cancelled", {"requestId":"running"})
                out, _ = proc.communicate(timeout=5)
                self.assertEqual(out, "")
            events = [json.loads(line) for line in (root / "log").read_text().splitlines()]
            calls = [e for e in events if e["method"] == "tools/call"]
            self.assertEqual([e["params"]["name"] for e in calls], ["photoshop_get_state"])
            cancels = [e["params"]["requestId"] for e in events if e["method"] == "notifications/cancelled"]
            self.assertEqual(cancels, [calls[0]["id"]])

    def test_version_and_instant_initialize_without_upstream(self) -> None:
        ver_out = subprocess.check_output([str(self.bin), "--version"], text=True, timeout=5).strip()
        self.assertRegex(ver_out, r"^photoshop-mcp-rs \d+\.\d+\.\d+\+[0-9a-f]+$")
        expected_ver = ver_out.split(" ", 1)[1]

        with _McpSession(self.bin, {"PHOTOSHOP_MCP_UPSTREAM": "/nonexistent/never.mjs"}) as mcp:
            init = mcp.initialize()["result"]
            self.assertEqual(init["serverInfo"]["version"], expected_ver)
            self.assertIn("Canvas feedback", init["instructions"])
            self.assertIn("photoshop_inspect_canvas", init["instructions"])

    @unittest.skipUnless(NODE, "requires Node.js for mock upstream")
    def test_tools_list_and_passthrough_single_handshake(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            log_vis = root / "visual.jsonl"
            mock_vis = _write_mock_upstream(root, log_vis)

            with _McpSession(self.bin, {"PHOTOSHOP_MCP_UPSTREAM": str(mock_vis)}) as mcp:
                mcp.initialize()
                tools = mcp.request("tools/list", {})["result"]["tools"]
                by_name = {t["name"]: t for t in tools}
                self.assertIn("photoshop_inspect_canvas", by_name)
                self.assertIn("photoshop_audit_psd", by_name)
                for native in ("photoshop_inspect_canvas", "photoshop_audit_psd"):
                    self.assertTrue(by_name[native]["annotations"]["readOnlyHint"])
                    self.assertFalse(by_name[native]["annotations"]["destructiveHint"])
                self.assertIn("layer_inventory_and_min_container", by_name["photoshop_audit_psd"]["description"])
                self.assertIn("reopened", by_name["photoshop_audit_psd"]["description"])
                for vis in (
                    "photoshop_execute_script",
                    "photoshop_move_layer",
                    "photoshop_apply_gaussian_blur",
                ):
                    props = by_name[vis]["inputSchema"]["properties"]
                    self.assertIn("feedback", props)
                    self.assertIn("focus_rect", props)
                    self.assertIn("compare", props)
                for ro in ("photoshop_apply_readonly_probe", "photoshop_get_state"):
                    self.assertNotIn("feedback", by_name[ro]["inputSchema"]["properties"])

            # Pure passthrough PSMCP_VISUAL=0: exactly ONE initialize handshake, no injected tools.
            log_pt = root / "passthrough.jsonl"
            mock_pt = _write_mock_upstream(root, log_pt)
            with _McpSession(
                self.bin,
                {"PSMCP_VISUAL": "0", "PHOTOSHOP_MCP_UPSTREAM": str(mock_pt)},
            ) as mcp:
                init = mcp.initialize()["result"]
                self.assertEqual(init["serverInfo"]["name"], "mock-stock-ps")
                tools = mcp.request("tools/list", {})["result"]["tools"]
                names = {t["name"] for t in tools}
                self.assertNotIn("photoshop_inspect_canvas", names)
                self.assertNotIn("photoshop_audit_psd", names)
                mv = next(t for t in tools if t["name"] == "photoshop_move_layer")
                self.assertNotIn("feedback", mv["inputSchema"]["properties"])

            events = [json.loads(line) for line in log_pt.read_text().splitlines() if line.strip()]
            init_calls = [e for e in events if e.get("method") == "initialize"]
            self.assertEqual(len(init_calls), 1, f"Expected 1 initialize handshake, got {init_calls}")

    @unittest.skipUnless(NODE, "requires Node.js for mock upstream")
    def test_visual_feedback_compare_corrupt_and_crash_recovery(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            log = root / "events.jsonl"
            mock = _write_mock_upstream(root, log)

            with _McpSession(self.bin, {"PHOTOSHOP_MCP_UPSTREAM": str(mock)}) as mcp:
                mcp.initialize()

                # Pre-pin ACTIVE_ID (77) for null document_id and strip control flags.
                r1 = mcp.call_tool(
                    "photoshop_move_layer",
                    {"document_id": None, "deltaX": 8, "compare": True},
                )
                imgs1 = [b for b in r1["content"] if b["type"] == "image"]
                self.assertEqual(len(imgs1), 1)
                self.assertEqual(r1["structuredContent"], {"moved": True, "document_id": 77})

                # Compare=True shows cached previous overview + current overview (2 images).
                r2 = mcp.call_tool("photoshop_inspect_canvas", {"document_id": 77, "compare": True})
                imgs2 = [b for b in r2["content"] if b["type"] == "image"]
                self.assertEqual(len(imgs2), 2)
                self.assertEqual(r2["structuredContent"]["id"], 77)

                # Close invalidates compare cache.
                mcp.call_tool("photoshop_close_document", {"document_id": 77})
                r3 = mcp.call_tool("photoshop_inspect_canvas", {"document_id": 77, "compare": True})
                self.assertEqual(len([b for b in r3["content"] if b["type"] == "image"]), 1)

                # Script unchanged skips capture; detached warns & clears cache.
                r_un = mcp.call_tool(
                    "photoshop_execute_script",
                    {"code": "// UNCHANGED\nreturn 1;", "document_id": None},
                )
                self.assertEqual(len([b for b in r_un["content"] if b["type"] == "image"]), 0)
                r_det = mcp.call_tool(
                    "photoshop_execute_script",
                    {"code": "// DETACHED\nreturn 2;", "document_id": None},
                )
                self.assertFalse(r_det.get("isError", False))
                self.assertIn("Do not replay the script.", "\n".join(b.get("text", "") for b in r_det["content"]))

                # Invalid focus_rect rejected cleanly before mutation.
                r_bad = mcp.call_tool("photoshop_move_layer", {"document_id": 77, "focus_rect": [0, 0, 0, 1]})
                self.assertTrue(r_bad.get("isError"))

                # Crash during write: returns error, NEVER replays write, next call reconnects!
                r_crash = mcp.call_tool("photoshop_move_layer", {"document_id": 77, "crash": True})
                self.assertTrue(r_crash.get("isError"))
                r_recover = mcp.call_tool("photoshop_get_state", {})
                self.assertFalse(r_recover.get("isError", False))

            events = [json.loads(line) for line in log.read_text().splitlines() if line.strip()]
            crashed_moves = [
                e for e in events if e.get("name") == "photoshop_move_layer" and e.get("args", {}).get("crash")
            ]
            self.assertEqual(len(crashed_moves), 1)

            # Corrupt JPEG rejected by real Rust image decode (edit stays succeeded, preview unavailable).
            log_bad = root / "corrupt.jsonl"
            mock_bad = _write_mock_upstream(root, log_bad)
            with _McpSession(
                self.bin,
                {"PHOTOSHOP_MCP_UPSTREAM": str(mock_bad), "MOCK_CAPTURE_MODE": "corrupt_jpg"},
            ) as mcp:
                mcp.initialize()
                r_corrupt = mcp.call_tool("photoshop_move_layer", {"document_id": 77})
                self.assertFalse(r_corrupt.get("isError", False))
                self.assertEqual(len([b for b in r_corrupt["content"] if b["type"] == "image"]), 0)
                txt = "\n".join(b.get("text", "") for b in r_corrupt["content"])
                self.assertIn("Preview unavailable:", txt)

    def test_photoshop_audit_psd_offline_zero_upstream_spawn(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            sentinel = root / "upstream_spawned"
            trap = root / "trap_upstream.mjs"
            trap.write_text(
                f"import fs from 'node:fs'; fs.writeFileSync({json.dumps(str(sentinel))}, '1'); process.exit(99);\n",
                encoding="utf-8",
            )
            mock_ac = root / "mock-ac-tools"
            mock_ac.write_text(
                """#!/usr/bin/env bash
set -euo pipefail
sub="$1"; shift
psd="$1"; shift
case "$(basename "$psd")" in
  pass.psd)
    echo '{"file":"pass.psd","size_px":[1000,1000],"color_mode":"RGB","depth":8,"counts":{"layers":9,"groups":3,"text":1,"smart_objects":1,"adjustments":1,"masked":1},"top_level":["参考线与网格"],"fail":[],"warn":[]}'
    exit 0
    ;;
  fail.psd)
    echo '{"file":"fail.psd","size_px":[1000,1000],"color_mode":"RGB","depth":8,"counts":{"layers":1,"groups":0,"text":0,"smart_objects":0,"adjustments":0,"masked":0},"top_level":["Background"],"fail":["PSD 是拼合的"],"warn":["无智能对象"]}'
    exit 1
    ;;
  *)
    echo "invalid psd" >&2
    exit 2
    ;;
esac
""",
                encoding="utf-8",
            )
            mock_ac.chmod(mock_ac.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)

            pass_psd = root / "pass.psd"
            fail_psd = root / "fail.psd"
            bad_psd = root / "bad.psd"
            pass_psd.write_bytes(b"8BPS")
            fail_psd.write_bytes(b"8BPS")
            bad_psd.write_bytes(b"NOPE")

            with _McpSession(
                self.bin,
                {"PHOTOSHOP_MCP_UPSTREAM": str(trap), "AC_TOOLS_BIN": str(mock_ac)},
                cwd=root,  # The mock reports relative paths.
            ) as mcp:
                mcp.initialize()

                r_pass = mcp.call_tool("photoshop_audit_psd", {"path": str(pass_psd)})
                self.assertFalse(r_pass.get("isError", False))
                self.assertTrue(r_pass["structuredContent"]["passed"])
                self.assertEqual(r_pass["structuredContent"]["audit_scope"], "layer_inventory_and_min_container")
                self.assertTrue(r_pass["structuredContent"]["photoshop_reopen_required"])

                # Exit code 1 returns structured JSON report cleanly with passed=False (not isError).
                r_fail = mcp.call_tool("photoshop_audit_psd", {"path": str(fail_psd)})
                self.assertFalse(r_fail.get("isError", False))
                self.assertFalse(r_fail["structuredContent"]["passed"])
                self.assertEqual(r_fail["structuredContent"]["audit_scope"], "layer_inventory_and_min_container")
                self.assertTrue(r_fail["structuredContent"]["photoshop_reopen_required"])
                self.assertEqual(len(r_fail["structuredContent"]["fail"]), 1)

                # Exit code 2 and missing file return isError=True with structured JSON.
                r_bad = mcp.call_tool("photoshop_audit_psd", {"path": str(bad_psd)})
                self.assertTrue(r_bad.get("isError"))
                self.assertFalse(r_bad["structuredContent"]["passed"])
                r_missing = mcp.call_tool("photoshop_audit_psd", {"path": str(root / "missing.psd")})
                self.assertTrue(r_missing.get("isError"))

            self.assertFalse(sentinel.exists(), "photoshop_audit_psd must never launch upstream Node")

    def test_offline_audit_report_matches_requested_file_and_exit_status(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td).resolve()
            board = root / "board.psd"
            board.write_bytes(b"mock")
            (root / " board.psd").write_bytes(b"mock")
            (root / "link.psd").symlink_to(board.name)
            os.link(board, root / "hard.psd")
            tool = root / "ac-tools"
            tool.write_text('#!/bin/sh\ncat report.json\nexit "$(cat status)"\n')
            tool.chmod(0o700)
            env = {"PHOTOSHOP_MCP_UPSTREAM": str(root / "unused"), "AC_TOOLS_BIN": str(tool)}
            with _McpSession(self.bin, env, cwd=root) as mcp:
                mcp.initialize()

                def audit(status, **fields):
                    (root / "report.json").write_text(json.dumps({"fail": [], **fields}))
                    (root / "status").write_text(str(status))
                    return mcp.call_tool("photoshop_audit_psd", {"path": str(board)})

                self.assertTrue(audit(0)["structuredContent"]["passed"])
                for name in (str(board), board.name, "link.psd", "hard.psd"):
                    reply = audit(0, file=name, passed=True, exit_code=0, ok=True)
                    self.assertTrue(reply["structuredContent"]["passed"], reply)
                for fields in [{"file": " board.psd"}, {"file": "missing.psd"}, {"file": None},
                               {"passed": False}, {"exit_code": 1}, {"ok": "false"}]:
                    with self.subTest(fields=fields):
                        reply = audit(0, **fields)
                        self.assertTrue(reply.get("isError"), reply)
                        self.assertFalse(reply["structuredContent"]["passed"])
                for ok in (True, False):
                    reply = audit(1, fail=["missing label"], exit_code=1, passed=False, ok=ok)
                    self.assertFalse(reply.get("isError", False), reply)
                    self.assertFalse(reply["structuredContent"]["passed"])
                    self.assertEqual(reply["structuredContent"]["fail"], ["missing label"])
                self.assertTrue(audit(1, fail=["missing label"], passed=True).get("isError"))

    def test_photoshop_audit_psd_real_ac_tools_bounds_and_truncation(self) -> None:
        ac_bin = build_binary("ac-tools")

        import sys as _sys
        tests_dir = str(Path(__file__).resolve().parent)
        if tests_dir not in _sys.path:
            _sys.path.insert(0, tests_dir)
        from test_psd_audit import _build_binary_psd, _build_rle_image_data

        def make_layers(title_bounds: tuple[int, int, int, int]) -> list[dict]:
            return [
                {"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)},
                {"name": "栏网格"},
                {"name": "基线"},
                {"name": "参考线与网格", "divider": 1, "bounds": (0, 0, 0, 0)},
                {"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)},
                {"name": "主标题", "text": "展板主标题", "bounds": title_bounds},
                {"name": "副标题", "text": "副标题说明"},
                {"name": "标题底色"},
                {"name": "标题区", "divider": 1, "bounds": (0, 0, 0, 0)},
                {"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)},
                {"name": "总平面图", "extra_tags": [(b"SoLd", b"\x00" * 8)], "has_mask": True},
                {"name": "立面图"},
                {"name": "剖面图"},
                {"name": "技术图纸", "divider": 1, "bounds": (0, 0, 0, 0)},
            ]

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            sentinel = root / "upstream_spawned"
            trap = root / "trap_upstream.mjs"
            trap.write_text(
                f"import fs from 'node:fs'; fs.writeFileSync({json.dumps(str(sentinel))}, '1'); process.exit(99);\n",
                encoding="utf-8",
            )

            valid_psd = root / "valid.psd"
            valid_psd.write_bytes(_build_binary_psd(1, 200, 300, make_layers((10, 10, 40, 150))))

            off_canvas_psd = root / "off_canvas.psd"
            off_canvas_psd.write_bytes(_build_binary_psd(1, 200, 300, make_layers((10, 220, 40, 290))))

            zero_bounds_psd = root / "zero_bounds.psd"
            zero_bounds_psd.write_bytes(_build_binary_psd(1, 200, 300, make_layers((0, 0, 0, 0))))

            trunc_after_lm_psd = root / "trunc_after_lm.psd"
            trunc_after_lm_psd.write_bytes(
                _build_binary_psd(1, 200, 300, make_layers((10, 10, 40, 150)), image_data=b"")
            )

            trunc_rle_psd = root / "trunc_rle.psd"
            rle = _build_rle_image_data(1, 3, 200, 300)
            trunc_rle_psd.write_bytes(
                _build_binary_psd(1, 200, 300, make_layers((10, 10, 40, 150)), image_data=rle[:-1])
            )

            expected = ["展板主标题", "副标题说明"]
            with _McpSession(
                self.bin,
                {"PHOTOSHOP_MCP_UPSTREAM": str(trap), "AC_TOOLS_BIN": str(ac_bin)},
                cwd=root,
            ) as mcp:
                mcp.initialize()

                # 1. Valid layered PSD passes and includes audit scope fields
                r_ok = mcp.call_tool("photoshop_audit_psd", {"path": str(valid_psd), "expected_text": expected})
                self.assertFalse(r_ok.get("isError", False))
                self.assertTrue(r_ok["structuredContent"]["passed"])
                self.assertEqual(r_ok["structuredContent"]["audit_scope"], "layer_inventory_and_min_container")
                self.assertTrue(r_ok["structuredContent"]["photoshop_reopen_required"])

                # Trimming either filename would silently audit a different, passing board.
                (root / "labels.txt").write_text("展板主标题", encoding="utf-8")
                for board, labels in ((" valid.psd", " labels.txt"), ("valid.psd ", "labels.txt ")):
                    shutil.copyfile(off_canvas_psd, root / board)
                    (root / labels).write_text("缺失文字", encoding="utf-8")
                    for args in ({"path": board, "expected_text": expected},
                                 {"path": "valid.psd", "expected_text": labels},
                                 {"path": "valid.psd", "expected_text_file": labels}):
                        with self.subTest(args=args):
                            result = mcp.call_tool("photoshop_audit_psd", args)
                            self.assertFalse(result.get("isError", False))
                            self.assertEqual(result["structuredContent"]["exit_code"], 1)
                for key in ("path", "expected_text", "expected_text_file"):
                    result = mcp.call_tool("photoshop_audit_psd", {"path": "valid.psd", key: " \t "})
                    self.assertTrue(result.get("isError"))
                    self.assertIn("empty", result["structuredContent"]["error"])

                # Removing a decorative layer must not force an otherwise complete board to fail.
                simple = root / "simple.psd"
                layers = make_layers((10, 10, 40, 150))
                del layers[1]
                simple.write_bytes(_build_binary_psd(1, 200, 300, layers))
                request = {"path": str(simple), "expected_text": expected}
                for strict in (None, False, True):
                    opts = {} if strict is None else {"strict_structure": strict}
                    result = mcp.call_tool("photoshop_audit_psd", {**request, **opts})
                    self.assertFalse(result.get("isError", False))
                    self.assertEqual(result["structuredContent"]["passed"], not strict)
                    self.assertEqual(result["structuredContent"]["counts"]["layers"], 7)
                invalid = mcp.call_tool("photoshop_audit_psd", {**request, "strict_structure": "false"})
                self.assertTrue(invalid.get("isError"))

                # 2. Off-canvas required title fails coverage and warns
                r_off = mcp.call_tool("photoshop_audit_psd", {"path": str(off_canvas_psd), "expected_text": expected})
                self.assertFalse(r_off.get("isError", False))
                self.assertFalse(r_off["structuredContent"]["passed"])
                self.assertTrue(any("展板主标题" in m for m in r_off["structuredContent"]["fail"]))
                self.assertTrue(any("画布外文字图层" in m for m in r_off["structuredContent"]["warn"]))

                # 3. Zero-bounds required title fails coverage and warns
                r_zero = mcp.call_tool("photoshop_audit_psd", {"path": str(zero_bounds_psd), "expected_text": expected})
                self.assertFalse(r_zero.get("isError", False))
                self.assertFalse(r_zero["structuredContent"]["passed"])
                self.assertTrue(any("展板主标题" in m for m in r_zero["structuredContent"]["fail"]))
                self.assertTrue(any("空边界文字图层" in m for m in r_zero["structuredContent"]["warn"]))

                # 4. Truncated right after Layer & Mask Info -> isError=True (NEVER passed=True)
                r_trunc = mcp.call_tool("photoshop_audit_psd", {"path": str(trunc_after_lm_psd), "expected_text": expected})
                self.assertTrue(r_trunc.get("isError"))
                self.assertFalse(r_trunc["structuredContent"]["passed"])
                self.assertEqual(r_trunc["structuredContent"]["exit_code"], 2)

                # 5. Truncated RLE Image Data -> isError=True (NEVER passed=True)
                r_rle = mcp.call_tool("photoshop_audit_psd", {"path": str(trunc_rle_psd), "expected_text": expected})
                self.assertTrue(r_rle.get("isError"))
                self.assertFalse(r_rle["structuredContent"]["passed"])
                self.assertEqual(r_rle["structuredContent"]["exit_code"], 2)

            self.assertFalse(sentinel.exists(), "photoshop_audit_psd must never launch upstream Node")

    @unittest.skipUnless(NODE, "requires Node.js for mock upstream")
    def test_readonly_before_tools_list_unsupported_upstream_and_png_iend_crc(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)

            # 1. Read-only photoshop_apply_* called BEFORE tools/list with no active doc must pass through!
            mock_ro = _write_mock_upstream(root, root / "ro.jsonl")
            with _McpSession(
                self.bin,
                {"PHOTOSHOP_MCP_UPSTREAM": str(mock_ro), "MOCK_ACTIVE_ID": "0"},
            ) as mcp:
                mcp.initialize()
                res = mcp.call_tool("photoshop_apply_readonly_probe", {})
                self.assertFalse(res.get("isError", False), f"unexpected error: {res}")
                self.assertIn("readonly", "\n".join(b.get("text", "") for b in res["content"]))

            # 2. Upstream omitting photoshop_execute_script must not intercept visual tool calls!
            log_no_exec = root / "no_exec.jsonl"
            mock_no_exec = _write_mock_upstream(root, log_no_exec)
            with _McpSession(
                self.bin,
                {
                    "PHOTOSHOP_MCP_UPSTREAM": str(mock_no_exec),
                    "MOCK_UPSTREAM_MODE": "no_execute_script",
                    "MOCK_ACTIVE_ID": "0",
                },
            ) as mcp:
                mcp.initialize()
                tools = mcp.request("tools/list", {})["result"]["tools"]
                self.assertNotIn("photoshop_inspect_canvas", {t["name"] for t in tools})
                mv = mcp.call_tool("photoshop_move_layer", {"deltaX": 5})
                self.assertFalse(mv.get("isError", False), f"unexpected error: {mv}")
                self.assertEqual(len([b for b in mv["content"] if b["type"] == "image"]), 0)
            self.assertNotIn("photoshop_execute_script", log_no_exec.read_text())

            # 3. Valid PNG with 1 byte flipped in IEND CRC must be rejected!
            mock_crc = _write_mock_upstream(root, root / "crc.jsonl")
            with _McpSession(
                self.bin,
                {
                    "PHOTOSHOP_MCP_UPSTREAM": str(mock_crc),
                    "MOCK_CAPTURE_MODE": "corrupt_png_iend_crc",
                },
            ) as mcp:
                mcp.initialize()
                insp = mcp.call_tool(
                    "photoshop_inspect_canvas",
                    {"document_id": 77, "feedback": "detail", "focus_rect": [0, 0, 4, 4]},
                )
                self.assertTrue(insp.get("isError"), f"expected IEND CRC rejection, got: {insp}")
                self.assertIn("CRC mismatch", "\n".join(b.get("text", "") for b in insp["content"]))

    def test_upstream_rejects_null_initialize_and_non_array_tool_content(self):
        with tempfile.TemporaryDirectory() as td:
            mock_bad = Path(td) / "mock_bad_schema.mjs"
            mock_bad.write_text(
                """#!/usr/bin/env node
import readline from 'readline';
const mode = process.env.BAD_MODE || 'null_init';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  if (msg.method === 'initialize') {
    if (mode === 'null_init') {
      process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: null }) + '\\n');
    } else {
      process.stdout.write(JSON.stringify({
        jsonrpc: '2.0', id: msg.id,
        result: { protocolVersion: '2025-03-26', serverInfo: { name: 'ps', version: '1' }, capabilities: { tools: {} } }
      }) + '\\n');
    }
  } else if (msg.method === 'tools/list') {
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0', id: msg.id,
      result: { tools: [{ name: 'photoshop_ping', description: 'ping', inputSchema: { type: 'object', properties: {} } }] }
    }) + '\\n');
  } else if (msg.method === 'tools/call') {
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0', id: msg.id,
      result: { content: 'NOT_AN_ARRAY', structuredContent: { ok: true } }
    }) + '\\n');
  }
});
""",
                encoding="utf-8",
            )
            with _McpSession(
                self.bin,
                {"PHOTOSHOP_MCP_UPSTREAM": str(mock_bad), "BAD_MODE": "null_init", "PSMCP_VISUAL": "0"},
            ) as mcp:
                resp = mcp.request(
                    "initialize",
                    {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": {"name": "t", "version": "1"},
                    },
                )
                self.assertIn("error", resp, f"null initialize must error: {resp}")
                self.assertIn("Missing or invalid response to 'initialize'", resp["error"]["message"])
            # Missing or non-string method must return -32600 immediately without spawning upstream.
            spawn_marker = Path(td) / "spawned.txt"
            mock_marker = Path(td) / "mock_marker.mjs"
            mock_marker.write_text(
                f"#!/usr/bin/env node\nimport fs from 'fs'; fs.writeFileSync({str(spawn_marker)!r}, 'spawned');\n",
                encoding="utf-8",
            )
            with _McpSession(
                self.bin,
                {"PHOTOSHOP_MCP_UPSTREAM": str(mock_marker), "PSMCP_VISUAL": "1"},
            ) as mcp:
                for bad_id, raw_req in (
                    (100, {"jsonrpc": "2.0", "id": 100}),
                    (101, {"jsonrpc": "2.0", "id": 101, "method": 12345}),
                    (102, {"jsonrpc": "2.0", "id": 102, "method": ""}),
                ):
                    mcp.proc.stdin.write(json.dumps(raw_req) + "\n")
                    mcp.proc.stdin.flush()
                    reply = json.loads(mcp.proc.stdout.readline())
                    self.assertEqual(reply["id"], bad_id)
                    self.assertEqual(reply["error"]["code"], -32600, reply)
            self.assertFalse(spawn_marker.exists(), "malformed method must not spawn upstream")
            with _McpSession(
                self.bin,
                {"PHOTOSHOP_MCP_UPSTREAM": str(mock_bad), "BAD_MODE": "bad_content", "PSMCP_VISUAL": "1"},
            ) as mcp:
                mcp.initialize()
                call = mcp.call_tool("photoshop_ping", {})
                self.assertTrue(call.get("isError"), f"non-array content must fail: {call}")
                self.assertIn("Invalid tool result content", "\n".join(b.get("text", "") for b in call["content"]))

            # Unknown arguments on photoshop_audit_psd, missing/non-string tools/call name,
            # and null id must be rejected without spawning upstream.
            spawn_marker2 = Path(td) / "spawned2.txt"
            mock_marker2 = Path(td) / "mock_marker2.mjs"
            mock_marker2.write_text(
                f"#!/usr/bin/env node\nimport fs from 'fs'; fs.writeFileSync({str(spawn_marker2)!r}, 'spawned');\n",
                encoding="utf-8",
            )
            fake_psd = Path(td) / "board.psd"
            fake_psd.write_bytes(b"8BPS" + b"\x00" * 32)
            with _McpSession(
                self.bin,
                {"PHOTOSHOP_MCP_UPSTREAM": str(mock_marker2), "PSMCP_VISUAL": "1"},
            ) as mcp:
                mcp.initialize()
                bad_audit = mcp.call_tool("photoshop_audit_psd", {"path": str(fake_psd), "strict": True})
                self.assertTrue(bad_audit.get("isError"), bad_audit)
                self.assertIn("Unknown argument", bad_audit["structuredContent"]["error"])

                for raw_req, expected_code in (
                    ({"jsonrpc": "2.0", "id": None, "method": "ping"}, -32600),
                    ({"jsonrpc": "2.0", "id": True, "method": "ping"}, -32600),
                    ({"jsonrpc": "2.0", "id": [1], "method": "ping"}, -32600),
                    ({"jsonrpc": "2.0", "id": {"a": 1}, "method": "ping"}, -32600),
                    ({"jsonrpc": "2.0", "id": 201, "method": "tools/call", "params": {}}, -32602),
                    ({"jsonrpc": "2.0", "id": 202, "method": "tools/call", "params": {"name": 123, "arguments": {}}}, -32602),
                    ({"jsonrpc": "2.0", "id": 203, "method": "tools/call", "params": "not-obj"}, -32602),
                ):
                    mcp.proc.stdin.write(json.dumps(raw_req) + "\n")
                    mcp.proc.stdin.flush()
                    reply = json.loads(mcp.proc.stdout.readline())
                    self.assertEqual(reply["error"]["code"], expected_code, reply)
            # PSMCP_VISUAL=0 must also validate tools/call params and reject non-string/number id without spawning upstream,
            # and empty AC_TOOLS_BIN="" must fail closed.
            with _McpSession(
                self.bin,
                {"PHOTOSHOP_MCP_UPSTREAM": str(mock_marker2), "PSMCP_VISUAL": "0", "AC_TOOLS_BIN": ""},
            ) as mcp0:
                for raw_req, expected_code in (
                    ({"jsonrpc": "2.0", "id": True, "method": "tools/list"}, -32600),
                    ({"jsonrpc": "2.0", "id": 301, "method": "tools/call"}, -32602),
                    ({"jsonrpc": "2.0", "id": 302, "method": "tools/call", "params": {"name": ""}}, -32602),
                ):
                    mcp0.proc.stdin.write(json.dumps(raw_req) + "\n")
                    mcp0.proc.stdin.flush()
                    reply = json.loads(mcp0.proc.stdout.readline())
                    self.assertEqual(reply["error"]["code"], expected_code, reply)
            with _McpSession(
                self.bin,
                {"PHOTOSHOP_MCP_UPSTREAM": str(mock_marker2), "PSMCP_VISUAL": "1", "AC_TOOLS_BIN": "   "},
            ) as mcp_empty_bin:
                mcp_empty_bin.initialize()
                bad_env_audit = mcp_empty_bin.call_tool("photoshop_audit_psd", {"path": str(fake_psd)})
                self.assertTrue(bad_env_audit.get("isError"), bad_env_audit)
                self.assertIn("AC_TOOLS_BIN", bad_env_audit["structuredContent"]["error"])

            # Back-to-back identical invalid JSON-RPC IDs (false / object), malformed JSON,
            # and non-object JSON frames must always emit protocol-valid id: null responses.
            raw_stream = "\n".join([
                '{"jsonrpc":"2.0","id":false,"method":"ping"}',
                '{"jsonrpc":"2.0","id":false,"method":"ping"}',
                '{"jsonrpc":"2.0","id":{"k":1},"method":"ping"}',
                '{"jsonrpc":"2.0","id":{"k":1},"method":"ping"}',
                '{not-json',
                '[{"jsonrpc":"2.0","id":1,"method":"ping"}]',
            ]) + "\n"
            pr_proto = subprocess.run(
                [str(self.bin)],
                input=raw_stream,
                env={**os.environ, "PHOTOSHOP_MCP_UPSTREAM": str(mock_marker2), "PSMCP_VISUAL": "1"},
                capture_output=True, text=True, timeout=10,
            )
            reps_proto = [json.loads(line) for line in pr_proto.stdout.splitlines() if line.strip()]
            self.assertEqual([r["error"]["code"] for r in reps_proto], [-32600, -32600, -32600, -32600, -32700, -32600], reps_proto)
            self.assertTrue(all(r["id"] is None for r in reps_proto), reps_proto)
            self.assertFalse(spawn_marker2.exists(), "malformed tools/call must not spawn upstream")

            # R28 (OUT-6 P2): PATH shadowed by non-owner-executable (0o601) dummy ac-tools must be skipped via access(X_OK).
            if os.geteuid() != 0:
                ac_bin = build_binary("ac-tools")
                bad_bin = Path(td) / "r28_bad_bin"; bad_bin.mkdir()
                dummy_ac = bad_bin / "ac-tools"
                dummy_ac.write_text("#!/bin/sh\nexit 99\n", encoding="utf-8")
                dummy_ac.chmod(0o601)
                empty_home = Path(td) / "r28_empty_home"; empty_home.mkdir()
                env_xok = {
                    "HOME": str(empty_home),
                    "PATH": f"{bad_bin}:{ac_bin.parent}:/usr/bin:/bin",
                    "PHOTOSHOP_MCP_UPSTREAM": str(mock_marker2),
                }
                with _McpSession(self.bin, env_xok) as mcp_xok:
                    mcp_xok.initialize()
                    r_xok = mcp_xok.call_tool("photoshop_audit_psd", {"path": str(fake_psd)})
                    # fake_psd is invalid PSD -> real ac-tools runs and returns exit_code 2 (NOT Permission denied spawn error!).
                    self.assertNotIn("Permission denied", "\n".join(b.get("text", "") for b in r_xok["content"]))
                    self.assertEqual(r_xok["structuredContent"].get("exit_code"), 2, r_xok)
