//! End-to-end integration tests for `photoshop-mcp-rs` using mock Node stdio upstreams & mock `ac-tools`.

use std::fs;
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::{ImageBuffer, ImageFormat, Rgb};
use serde_json::{json, Value};
use tempfile::TempDir;

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_photoshop-mcp-rs"))
}

fn make_valid_png_bytes(w: u32, h: u32) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
        ImageBuffer::from_fn(w, h, |x, y| Rgb([(x % 256) as u8, (y % 256) as u8, 200]));
    let mut buf = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut buf);
    img.write_to(&mut cursor, ImageFormat::Png).unwrap();
    buf
}

fn make_valid_jpeg_bytes(w: u32, h: u32) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
        ImageBuffer::from_fn(w, h, |x, y| Rgb([(x % 256) as u8, (y % 256) as u8, 90]));
    let mut buf = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut buf, 90);
    enc.encode_image(&img).unwrap();
    buf
}

fn make_oversized_valid_jpeg_bytes() -> Vec<u8> {
    let base = make_valid_jpeg_bytes(128, 128);
    let mut out = Vec::with_capacity(4 * 1024 * 1024 + 300_000);
    out.extend_from_slice(&base[..2]);
    let payload = vec![b'X'; 60_000];
    let seg_len = (payload.len() + 2) as u16;
    for _ in 0..75 {
        out.push(0xFF);
        out.push(0xFE);
        out.extend_from_slice(&seg_len.to_be_bytes());
        out.extend_from_slice(&payload);
    }
    out.extend_from_slice(&base[2..]);
    out
}

struct McpHarness {
    child: Child,
    stdin: ChildStdin,
    reader: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpHarness {
    fn spawn(envs: &[(&str, &str)]) -> Self {
        let mut cmd = Command::new(bin_path());
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.env_remove("PSMCP_VISUAL");
        cmd.env_remove("PHOTOSHOP_MCP_UPSTREAM");
        cmd.env_remove("PHOTOSHOP_MCP_NODE");
        cmd.env_remove("PHOTOSHOP_MCP_PYTHON");
        cmd.env_remove("PHOTOSHOP_MCP_TIMEOUT");
        cmd.env_remove("PHOTOSHOP_MCP_TIMEOUT_MS");
        cmd.env_remove("PHOTOSHOP_MCP_QUEUE_WAIT_MS");
        cmd.env_remove("AC_TOOLS_BIN");
        cmd.env_remove("PS_COM_FORCE_UNAVAILABLE");
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("spawn photoshop-mcp-rs");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        Self {
            child,
            stdin,
            reader: BufReader::new(stdout),
            next_id: 1,
        }
    }

    fn send_raw(&mut self, msg: &Value) {
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn read_response(&mut self) -> Value {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).unwrap();
        assert!(n > 0, "unexpected EOF from photoshop-mcp-rs");
        serde_json::from_str(line.trim()).expect("valid JSON-RPC response")
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
        let resp = self.read_response();
        assert_eq!(resp["id"], json!(id));
        resp
    }

    fn notify(&mut self, method: &str) {
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": method
        }));
    }

    fn init(&mut self) -> Value {
        let resp = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "integration-test", "version": "0.1" }
            }),
        );
        self.notify("notifications/initialized");
        resp
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        let resp = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert!(
            resp.get("error").is_none(),
            "unexpected JSON-RPC error: {resp}"
        );
        resp["result"].clone()
    }
}

impl Drop for McpHarness {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn write_mock_upstream(dir: &Path, log_path: &Path) -> PathBuf {
    let valid_jpg_b64 = B64.encode(make_valid_jpeg_bytes(64, 48));
    let valid_png_b64 = B64.encode(make_valid_png_bytes(32, 32));
    let big_jpg_b64 = B64.encode(make_oversized_valid_jpeg_bytes());

    let script = format!(
        r#"
import fs from 'node:fs';
import readline from 'node:readline';

const LOG = {log};
const VALID_JPG = Buffer.from({valid_jpg}, 'base64');
const VALID_PNG = Buffer.from({valid_png}, 'base64');
const BIG_JPG = Buffer.from({big_jpg}, 'base64');

let activeDocId = Number(process.env.MOCK_ACTIVE_ID ?? 77);
let captureMode = process.env.MOCK_CAPTURE_MODE ?? 'ok';

function logEvent(ev) {{
  fs.appendFileSync(LOG, JSON.stringify(ev) + '\n');
}}

const TOOLS = [
  {{
    name: 'photoshop_execute_script',
    description: 'Execute JSX',
    annotations: {{ readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }},
    inputSchema: {{ type: 'object', additionalProperties: false, required: ['code', 'document_id'], properties: {{ code: {{ type: 'string' }}, document_id: {{ type: ['number', 'null'] }}, timeout_ms: {{ type: 'number' }} }} }}
  }},
  {{
    name: 'photoshop_move_layer',
    description: 'Move layer',
    annotations: {{ readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }},
    inputSchema: {{ type: 'object', additionalProperties: false, properties: {{ document_id: {{ type: ['number', 'null'] }}, deltaX: {{ type: 'number' }}, crash: {{ type: 'boolean' }}, sleepMs: {{ type: 'number' }} }} }}
  }},
  {{
    name: 'photoshop_apply_gaussian_blur',
    description: 'Blur',
    annotations: {{ readOnlyHint: false }},
    inputSchema: {{ type: 'object', properties: {{ radius: {{ type: 'number' }} }} }}
  }},
  {{
    name: 'photoshop_adjust_curves',
    description: 'Curves',
    annotations: {{ readOnlyHint: false }},
    inputSchema: {{ type: 'object', properties: {{}} }}
  }},
  {{
    name: 'photoshop_set_text_font',
    description: 'Set font',
    annotations: {{ readOnlyHint: false }},
    inputSchema: {{ type: 'object', properties: {{}} }}
  }},
  {{
    name: 'photoshop_apply_readonly_probe',
    description: 'Readonly apply prefix',
    annotations: {{ readOnlyHint: true }},
    inputSchema: {{ type: 'object', properties: {{}} }}
  }},
  {{
    name: 'photoshop_get_state',
    description: 'Read state',
    annotations: {{ readOnlyHint: true }},
    inputSchema: {{ type: 'object', properties: {{}} }}
  }},
  {{
    name: 'photoshop_close_document',
    description: 'Close doc',
    annotations: {{ readOnlyHint: false }},
    inputSchema: {{ type: 'object', properties: {{ document_id: {{ type: ['number', 'null'] }} }} }}
  }}
];

function extractFileLit(code, suffix) {{
  const escaped = suffix.replace('.', '\\.');
  const re = new RegExp('new File\\(("[^"]*' + escaped + '")\\)');
  const m = re.exec(code);
  return m ? JSON.parse(m[1]) : null;
}}

const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});

async function handle(msg) {{
  if (msg.id === undefined) {{
    logEvent({{ notify: msg.method }});
    return;
  }}
  logEvent({{ method: msg.method, name: msg.params?.name, args: msg.params?.arguments }});

  if (msg.method === 'initialize') {{
    process.stdout.write(JSON.stringify({{
      jsonrpc: '2.0',
      id: msg.id,
      result: {{
        protocolVersion: msg.params?.protocolVersion || '2025-03-26',
        serverInfo: {{ name: 'mock-upstream-photoshop', version: '1.7.38' }},
        capabilities: {{ tools: {{}} }},
        instructions: 'stock upstream'
      }}
    }}) + '\n');
    return;
  }}

  if (msg.method === 'tools/list') {{
    const upMode = process.env.MOCK_UPSTREAM_MODE ?? 'stock';
    let list = TOOLS;
    if (upMode === 'no_execute_script') {{
      list = TOOLS.filter(t => t.name !== 'photoshop_execute_script');
    }} else if (upMode === 'has_inspect') {{
      list = [...TOOLS, {{
        name: 'photoshop_inspect_canvas',
        description: 'Upstream native inspect',
        annotations: {{ readOnlyHint: true }},
        inputSchema: {{ type: 'object', properties: {{}} }}
      }}];
    }}
    process.stdout.write(JSON.stringify({{
      jsonrpc: '2.0',
      id: msg.id,
      result: {{ tools: list }}
    }}) + '\n');
    return;
  }}

  if (msg.method === 'tools/call') {{
    const {{ name, arguments: args = {{}} }} = msg.params;

    if (args.sleepMs) {{
      await new Promise(r => setTimeout(r, Number(args.sleepMs)));
    }}
    if (args.crash) {{
      process.exit(1);
    }}

    if (name === 'photoshop_apply_readonly_probe') {{
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0',
        id: msg.id,
        result: {{ content: [{{ type: 'text', text: JSON.stringify({{ ok: true, probe: 'readonly_passthrough' }}) }}] }}
      }}) + '\n');
      return;
    }}

    if (name === 'photoshop_inspect_canvas') {{
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0',
        id: msg.id,
        result: {{ content: [{{ type: 'text', text: 'upstream_inspect_called' }}] }}
      }}) + '\n');
      return;
    }}

    if (name === 'photoshop_get_state') {{
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0',
        id: msg.id,
        result: {{ content: [{{ type: 'text', text: JSON.stringify({{ ok: true, activeDocId }}) }}] }}
      }}) + '\n');
      return;
    }}

    if (name === 'photoshop_close_document') {{
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0',
        id: msg.id,
        result: {{ content: [{{ type: 'text', text: 'closed' }}] }}
      }}) + '\n');
      return;
    }}

    if (name === 'photoshop_move_layer') {{
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0',
        id: msg.id,
        result: {{
          content: [{{ type: 'text', text: 'moved' }}],
          structuredContent: {{ moved: true, doc: args.document_id }}
        }}
      }}) + '\n');
      return;
    }}

    if (name === 'photoshop_execute_script') {{
      const code = String(args.code || '');

      // 1. ACTIVE_ID probe
      if (code.trim() === 'return app.documents.length ? app.activeDocument.id : 0;') {{
        process.stdout.write(JSON.stringify({{
          jsonrpc: '2.0',
          id: msg.id,
          result: {{ content: [{{ type: 'text', text: 'Custom script executed\nResult: ' + JSON.stringify(String(activeDocId)) }}] }}
        }}) + '\n');
        return;
      }}

      // 2. captureJSX probe
      if (code.includes('__MCP_review__')) {{
        const idMatch = /app\.activeDocument\.id !== (\d+)/.exec(code);
        const docId = idMatch ? Number(idMatch[1]) : activeDocId;
        const modeMatch = /var mode=("[^"]+"), box=(null|\[[^\]]+\])/.exec(code);
        const mode = modeMatch ? JSON.parse(modeMatch[1]) : 'auto';
        const box = modeMatch ? JSON.parse(modeMatch[2]) : null;
        const viewPath = extractFileLit(code, 'view.jpg');
        const detailPath = extractFileLit(code, 'detail.png');

        let overview = false;
        let detail = false;
        let rect = box;

        if (mode !== 'detail' && viewPath) {{
          if (captureMode === 'skip_tab') {{
            const toSource = `({{skip:'different_tab'}})`;
            process.stdout.write(JSON.stringify({{
              jsonrpc: '2.0',
              id: msg.id,
              result: {{ content: [{{ type: 'text', text: 'Custom script executed\nResult: ' + JSON.stringify(toSource) }}] }}
            }}) + '\n');
            return;
          }}
          if (captureMode === 'corrupt_jpg') {{
            fs.writeFileSync(viewPath, Buffer.concat([Buffer.from([0xFF, 0xD8, 0xFF, 0xE0]), Buffer.alloc(64, 0xAB)]));
          }} else if (captureMode === 'big_jpg') {{
            fs.writeFileSync(viewPath, BIG_JPG);
          }} else {{
            fs.writeFileSync(viewPath, VALID_JPG);
          }}
          overview = true;
        }}
        if ((mode === 'detail' || mode === 'both' || box) && detailPath) {{
          if (captureMode === 'corrupt_png') {{
            fs.writeFileSync(detailPath, Buffer.concat([Buffer.from([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]), Buffer.alloc(64, 0xCD)]));
          }} else if (captureMode === 'corrupt_png_iend_crc') {{
            const bad = Buffer.from(VALID_PNG);
            bad[bad.length - 1] ^= 0xFF;
            fs.writeFileSync(detailPath, bad);
          }} else if (captureMode === 'big_png') {{
            fs.writeFileSync(detailPath, Buffer.alloc(4 * 1024 * 1024 + 256, 0x89));
          }} else {{
            fs.writeFileSync(detailPath, VALID_PNG);
          }}
          detail = true;
          if (!rect) rect = [0, 0, 32, 32];
        }}

        const toSource = `({{id:${{docId}}, width:1900, height:3000, revision:5, overview:${{overview}}, detail:${{detail}}, ow:973, oh:1536${{rect ? ', rect:' + JSON.stringify(rect) : ''}}}})`;
        process.stdout.write(JSON.stringify({{
          jsonrpc: '2.0',
          id: msg.id,
          result: {{ content: [{{ type: 'text', text: 'Custom script executed\nResult: ' + JSON.stringify(toSource) }}] }}
        }}) + '\n');
        return;
      }}

      // 3. observeScript user execution
      const stampPath = extractFileLit(code, 'stamp');
      if (stampPath) {{
        if (code.includes('STAMP_UNCHANGED')) {{
          fs.writeFileSync(stampPath, `unchanged:${{activeDocId}}:5`);
        }} else if (code.includes('STAMP_DETACHED')) {{
          fs.writeFileSync(stampPath, `detached:99:5`);
        }} else {{
          fs.writeFileSync(stampPath, `ready:${{activeDocId}}:5`);
        }}
      }}
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0',
        id: msg.id,
        result: {{ content: [{{ type: 'text', text: 'Custom script executed\nResult: "ok"' }}] }}
      }}) + '\n');
      return;
    }}
  }}
}}

let chain = Promise.resolve();
rl.on('line', line => {{
  const t = line.trim();
  if (!t) return;
  const msg = JSON.parse(t);
  chain = chain.then(() => handle(msg));
}});
"#,
        log = serde_json::to_string(&log_path.to_string_lossy().as_ref()).unwrap(),
        valid_jpg = serde_json::to_string(&valid_jpg_b64).unwrap(),
        valid_png = serde_json::to_string(&valid_png_b64).unwrap(),
        big_jpg = serde_json::to_string(&big_jpg_b64).unwrap(),
    );

    let mock_path = dir.join("mock_upstream.mjs");
    fs::write(&mock_path, script).unwrap();
    mock_path
}

fn count_images(result: &Value) -> usize {
    result["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["type"] == "image")
        .count()
}

fn all_text(result: &Value) -> String {
    result["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn version_and_initialize_embed_git_sha_and_hint() {
    let out = Command::new(bin_path()).arg("--version").output().unwrap();
    assert!(out.status.success());
    let ver_line = String::from_utf8(out.stdout).unwrap();
    let ver_line = ver_line.trim();
    assert!(
        ver_line.starts_with("photoshop-mcp-rs 1.0.0+"),
        "unexpected --version: {ver_line}"
    );
    let expected_ver = ver_line.strip_prefix("photoshop-mcp-rs ").unwrap();
    assert!(expected_ver.len() > "1.0.0+".len());

    // Initialize MUST succeed immediately without spawning upstream!
    let mut h = McpHarness::spawn(&[("PHOTOSHOP_MCP_UPSTREAM", "/nonexistent/never_spawn.mjs")]);
    let init = h.init();
    assert_eq!(init["result"]["serverInfo"]["version"], json!(expected_ver));
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("Canvas feedback"));
    assert!(instructions.contains("photoshop_inspect_canvas"));
}

#[test]
fn tools_list_decorates_visual_adds_native_and_preserves_readonly() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("events.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    let mut h = McpHarness::spawn(&[("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap())]);
    h.init();

    let resp = h.request("tools/list", json!({}));
    let tools = resp["result"]["tools"].as_array().unwrap();
    let find = |name: &str| tools.iter().find(|t| t["name"] == name).cloned();

    for visual in [
        "photoshop_execute_script",
        "photoshop_move_layer",
        "photoshop_apply_gaussian_blur",
        "photoshop_adjust_curves",
        "photoshop_set_text_font",
    ] {
        let t = find(visual).unwrap_or_else(|| panic!("missing {visual}"));
        let props = t["inputSchema"]["properties"].as_object().unwrap();
        assert!(props.contains_key("feedback"), "{visual} missing feedback");
        assert!(
            props.contains_key("focus_rect"),
            "{visual} missing focus_rect"
        );
        assert!(props.contains_key("compare"), "{visual} missing compare");
    }

    // Read-only tools MUST remain untouched (even when matching photoshop_apply_ prefix!).
    for ro in ["photoshop_apply_readonly_probe", "photoshop_get_state"] {
        let t = find(ro).unwrap();
        let props = t["inputSchema"]["properties"].as_object().unwrap();
        assert!(
            !props.contains_key("feedback"),
            "{ro} must not have feedback"
        );
    }

    let inspect = find("photoshop_inspect_canvas").expect("photoshop_inspect_canvas missing");
    assert_eq!(inspect["annotations"]["readOnlyHint"], json!(true));
    assert_eq!(inspect["annotations"]["destructiveHint"], json!(false));
    assert_eq!(inspect["annotations"]["idempotentHint"], json!(true));
    assert_eq!(inspect["annotations"]["openWorldHint"], json!(false));

    let audit = find("photoshop_audit_psd").expect("photoshop_audit_psd missing");
    assert_eq!(audit["annotations"]["readOnlyHint"], json!(true));
    assert_eq!(audit["annotations"]["destructiveHint"], json!(false));
    assert_eq!(audit["annotations"]["idempotentHint"], json!(true));
    assert_eq!(audit["annotations"]["openWorldHint"], json!(false));
}

#[test]
fn passthrough_visual_zero_uses_single_initialize_handshake() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("events.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    let mut h = McpHarness::spawn(&[
        ("PSMCP_VISUAL", "0"),
        ("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap()),
    ]);
    let init = h.init();
    assert_eq!(
        init["result"]["serverInfo"]["name"],
        json!("mock-upstream-photoshop")
    );

    let list = h.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(tools
        .iter()
        .all(|t| t["name"] != "photoshop_inspect_canvas"));
    assert!(tools.iter().all(|t| t["name"] != "photoshop_audit_psd"));
    let mv = tools
        .iter()
        .find(|t| t["name"] == "photoshop_move_layer")
        .unwrap();
    assert!(mv["inputSchema"]["properties"].get("feedback").is_none());

    let res = h.call_tool(
        "photoshop_move_layer",
        json!({ "document_id": 77, "deltaX": 5 }),
    );
    assert_eq!(count_images(&res), 0);

    drop(h);
    let log_text = fs::read_to_string(&log).unwrap();
    let init_count = log_text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v.get("method").and_then(|m| m.as_str()) == Some("initialize"))
        .count();
    assert_eq!(
        init_count, 1,
        "PSMCP_VISUAL=0 MUST send ONLY ONE initialize handshake; log:\n{log_text}"
    );
}

#[test]
fn execute_script_lifecycle_and_compare_cache_invalidation() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("events.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    let mut h = McpHarness::spawn(&[("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap())]);
    h.init();

    // 1. ready stamp -> overview image returned, previousShown=false
    let r1 = h.call_tool(
        "photoshop_execute_script",
        json!({ "code": "return 1;", "document_id": null }),
    );
    assert_eq!(count_images(&r1), 1);
    assert!(all_text(&r1).contains("\"previousShown\":false"));

    // 2. compare=true on same doc/size -> 2 images (previous + current), previousShown=true
    let r2 = h.call_tool(
        "photoshop_execute_script",
        json!({ "code": "return 2;", "document_id": null, "compare": true }),
    );
    assert_eq!(count_images(&r2), 2);
    assert!(all_text(&r2).contains("Previous overview"));
    assert!(all_text(&r2).contains("\"previousShown\":true"));

    // 3. unchanged stamp -> skips capture cleanly (0 images)
    let r3 = h.call_tool(
        "photoshop_execute_script",
        json!({ "code": "// STAMP_UNCHANGED\nreturn 3;", "document_id": null }),
    );
    assert_eq!(count_images(&r3), 0);
    assert!(r3.get("isError").is_none());

    // 4. detached stamp -> clears cache, warns without replaying script
    let r4 = h.call_tool(
        "photoshop_execute_script",
        json!({ "code": "// STAMP_DETACHED\nreturn 4;", "document_id": null }),
    );
    assert_eq!(count_images(&r4), 0);
    assert!(r4.get("isError").is_none());
    assert!(all_text(&r4).contains("Do not replay the script."));

    // 5. inspect with compare=true after detached -> only 1 image (cache was cleared!) + structuredContent
    let r5 = h.call_tool(
        "photoshop_inspect_canvas",
        json!({ "document_id": 77, "compare": true }),
    );
    assert_eq!(count_images(&r5), 1);
    assert_eq!(r5["structuredContent"]["id"], json!(77));

    // 6. second inspect with compare=true -> 2 images (cache populated by r5)
    let r6 = h.call_tool(
        "photoshop_inspect_canvas",
        json!({ "document_id": 77, "compare": true }),
    );
    assert_eq!(count_images(&r6), 2);

    // 7. photoshop_close_document clears cache -> next inspect has 1 image
    h.call_tool("photoshop_close_document", json!({ "document_id": 77 }));
    let r7 = h.call_tool(
        "photoshop_inspect_canvas",
        json!({ "document_id": 77, "compare": true }),
    );
    assert_eq!(count_images(&r7), 1);

    // 8. feedback="off" clears cache -> next inspect has 1 image
    let r_off = h.call_tool(
        "photoshop_move_layer",
        json!({ "document_id": 77, "deltaX": 3, "feedback": "off" }),
    );
    assert_eq!(count_images(&r_off), 0);
    let r8 = h.call_tool(
        "photoshop_inspect_canvas",
        json!({ "document_id": 77, "compare": true }),
    );
    assert_eq!(count_images(&r8), 1);

    // 9. inspect with feedback="both" & focus_rect -> overview JPEG + detail PNG
    let r9 = h.call_tool(
        "photoshop_inspect_canvas",
        json!({ "document_id": 77, "feedback": "both", "focus_rect": [10, 20, 128, 128] }),
    );
    assert_eq!(count_images(&r9), 2);
    assert!(all_text(&r9).contains("Current 1:1 crop [x,y,w,h] [10,20,128,128]"));
}

#[test]
fn non_script_pre_pins_active_id_and_blocks_when_no_active_doc() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("events.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    // Active doc 77: document_id=null must resolve to 77 BEFORE move_layer runs.
    let mut h = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap()),
        ("MOCK_ACTIVE_ID", "77"),
    ]);
    h.init();
    let res = h.call_tool(
        "photoshop_move_layer",
        json!({ "document_id": null, "deltaX": 8, "compare": true }),
    );
    assert_eq!(count_images(&res), 1);
    assert_eq!(
        res["structuredContent"],
        json!({ "moved": true, "doc": 77 })
    );

    drop(h);
    let events: Vec<Value> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v.get("method").and_then(|m| m.as_str()) == Some("tools/call"))
        .collect();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["name"], json!("photoshop_execute_script")); // ACTIVE_ID
    assert_eq!(events[1]["name"], json!("photoshop_move_layer"));
    assert_eq!(events[1]["args"], json!({ "document_id": 77, "deltaX": 8 })); // controls stripped!
    assert_eq!(events[2]["name"], json!("photoshop_execute_script")); // captureJSX

    // No active doc (0): MUST fail before calling photoshop_move_layer!
    let log2 = td.path().join("events2.jsonl");
    let mock2 = write_mock_upstream(td.path(), &log2);
    let mut h2 = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock2.to_str().unwrap()),
        ("MOCK_ACTIVE_ID", "0"),
    ]);
    h2.init();
    let err = h2.call_tool("photoshop_move_layer", json!({ "deltaX": 4 }));
    assert_eq!(err["isError"], json!(true));
    assert!(all_text(&err).contains("no active document"));
    drop(h2);
    let ev2 = fs::read_to_string(&log2).unwrap();
    assert!(
        !ev2.contains("photoshop_move_layer"),
        "move_layer must not run when no active doc"
    );
}

#[test]
fn validates_focus_rect_and_handles_corrupt_and_oversized_images() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("events.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    // Corrupt JPEG: edit succeeds, preview fails gracefully without repeating edit.
    let mut h = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap()),
        ("MOCK_CAPTURE_MODE", "corrupt_jpg"),
    ]);
    h.init();

    // Invalid focus_rect rejected before mutating upstream (0 tools/call events logged)!
    for bad in [
        json!([0, 0, 0, 1]),
        json!([-1, 0, 10, 10]),
        json!([0, 0, 2000, 10]),
        json!(["1", 2, 3, 4]),
    ] {
        let r = h.call_tool(
            "photoshop_move_layer",
            json!({ "document_id": 77, "focus_rect": bad }),
        );
        assert_eq!(r["isError"], json!(true));
        assert!(all_text(&r).contains("Edit not run:"));
    }
    if log.exists() {
        let tool_calls = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v.get("method").and_then(|m| m.as_str()) == Some("tools/call"))
            .count();
        assert_eq!(
            tool_calls, 0,
            "invalid focus_rect must never invoke tools/call"
        );
    }

    let r_corrupt = h.call_tool("photoshop_move_layer", json!({ "document_id": 77 }));
    assert!(r_corrupt.get("isError").is_none());
    assert_eq!(count_images(&r_corrupt), 0);
    assert!(all_text(&r_corrupt).contains("Edit completed. Preview unavailable:"));
    assert!(all_text(&r_corrupt).contains("Do not repeat the edit."));
    drop(h);

    // Corrupt PNG alongside valid JPEG: returns overview, marks detail=false with detailError!
    let mut h_png = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap()),
        ("MOCK_CAPTURE_MODE", "corrupt_png"),
    ]);
    h_png.init();
    let r_png = h_png.call_tool(
        "photoshop_inspect_canvas",
        json!({ "document_id": 77, "feedback": "both", "focus_rect": [0, 0, 32, 32] }),
    );
    assert!(r_png.get("isError").is_none());
    assert_eq!(count_images(&r_png), 1);
    assert_eq!(r_png["structuredContent"]["detail"], json!(false));
    assert!(r_png["structuredContent"]["detailError"]
        .as_str()
        .unwrap()
        .contains("Invalid preview data"));
    drop(h_png);

    // Oversized >4MB valid JPEG: re-compressed cleanly in Rust at quality 82!
    let mut h_big = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap()),
        ("MOCK_CAPTURE_MODE", "big_jpg"),
    ]);
    h_big.init();
    let r_big = h_big.call_tool("photoshop_inspect_canvas", json!({ "document_id": 77 }));
    assert!(r_big.get("isError").is_none());
    assert_eq!(count_images(&r_big), 1);
    let img_block = r_big["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "image")
        .unwrap();
    let raw = B64.decode(img_block["data"].as_str().unwrap()).unwrap();
    assert!(raw.len() <= 4 * 1024 * 1024);
    let decoded = image::load_from_memory_with_format(&raw, ImageFormat::Jpeg).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (128, 128));
}

#[test]
fn crash_recovery_reconnects_without_replaying_failed_write() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("events.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    let mut h = McpHarness::spawn(&[("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap())]);
    h.init();

    let crash_res = h.call_tool(
        "photoshop_move_layer",
        json!({ "document_id": 77, "crash": true }),
    );
    assert_eq!(crash_res["isError"], json!(true));

    // Next call MUST reconnect cleanly to a fresh upstream!
    let ok_res = h.call_tool("photoshop_get_state", json!({}));
    assert!(ok_res.get("isError").is_none());
    assert!(all_text(&ok_res).contains("activeDocId"));

    drop(h);
    let log_text = fs::read_to_string(&log).unwrap();
    let move_calls = log_text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v.get("name").and_then(|n| n.as_str()) == Some("photoshop_move_layer"))
        .count();
    assert_eq!(
        move_calls, 1,
        "crashed write tool call MUST NEVER be replayed automatically"
    );
}

#[test]
fn queue_busy_guard_skips_stale_pipelined_request() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("events.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    let mut h = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap()),
        ("PHOTOSHOP_MCP_QUEUE_WAIT_MS", "150"),
    ]);
    h.init();

    // Send two requests back-to-back without waiting so #2 sits queued behind #1 (>150ms).
    h.send_raw(&json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": { "name": "photoshop_move_layer", "arguments": { "document_id": 77, "sleepMs": 320, "feedback": "off" } }
    }));
    h.send_raw(&json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": { "name": "photoshop_move_layer", "arguments": { "document_id": 77, "deltaX": 99, "feedback": "off" } }
    }));

    let resp1 = h.read_response();
    let resp2 = h.read_response();
    assert_eq!(resp1["id"], json!(10));
    assert!(resp1["result"].get("isError").is_none());

    assert_eq!(resp2["id"], json!(11));
    assert_eq!(resp2["result"]["isError"], json!(true));
    assert!(all_text(&resp2["result"]).contains("Canvas queue busy. This request did not run."));

    drop(h);
    let log_text = fs::read_to_string(&log).unwrap();
    assert!(
        !log_text.contains("\"deltaX\":99"),
        "stale queued request MUST NOT reach upstream"
    );
}

#[test]
fn photoshop_audit_psd_runs_offline_without_spawning_upstream() {
    let td = TempDir::new().unwrap();
    let sentinel = td.path().join("upstream_was_spawned");
    let trap_upstream = td.path().join("trap_upstream.mjs");
    fs::write(
        &trap_upstream,
        format!(
            "import fs from 'node:fs'; fs.writeFileSync({}, 'spawned'); process.exit(99);\n",
            serde_json::to_string(&sentinel.to_string_lossy().as_ref()).unwrap()
        ),
    )
    .unwrap();

    // Mock ac-tools executable handling exit 0, exit 1 (structured fail report), exit 2 (error), and --expected-text.
    #[cfg(unix)]
    let mock_ac = {
        let p = td.path().join("mock-ac-tools");
        fs::write(
            &p,
            r#"#!/usr/bin/env bash
set -euo pipefail
sub="$1"; shift
psd="$1"; shift
exp=""
while [ $# -gt 0 ]; do
  case "$1" in
    --json) shift ;;
    --expected-text) exp="$2"; shift 2 ;;
    *) shift ;;
  esac
done
base="$(basename "$psd")"
case "$base" in
  good.psd)
    exp_lines=""
    if [ -n "$exp" ]; then
      exp_lines="$(tr '\n' ',' < "$exp")"
    fi
    printf '{"file":"%s","size_px":[1920,1080],"color_mode":"RGB","depth":8,"counts":{"layers":10,"groups":3,"text":2,"smart_objects":1,"adjustments":1,"masked":1},"top_level":["参考线与网格","标题","主体"],"fail":[],"warn":[],"expected_seen":"%s"}\n' "$psd" "$exp_lines"
    exit 0
    ;;
  flat.psd)
    printf '{"file":"%s","size_px":[1920,1080],"color_mode":"RGB","depth":8,"counts":{"layers":1,"groups":0,"text":0,"smart_objects":0,"adjustments":0,"masked":0},"top_level":["Background"],"fail":["PSD 是拼合的（只有一个图层）：必须交付分层 PSD"],"warn":["没有智能对象"]}\n' "$psd"
    exit 1
    ;;
  *)
    echo "无法读取 PSD：invalid header" >&2
    exit 2
    ;;
esac
"#,
        )
        .unwrap();
        let mut perms = fs::metadata(&p).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&p, perms).unwrap();
        p
    };
    #[cfg(windows)]
    let mock_ac = {
        let script = td.path().join("mock-ac-tools.mjs");
        fs::write(
            &script,
            r#"
import fs from 'node:fs';
import path from 'node:path';
const args = process.argv.slice(2);
const psd = args[1] || '';
let exp = '';
for (let i = 2; i < args.length; i++) {
  if (args[i] === '--expected-text' && i + 1 < args.length) {
    exp = args[++i];
  }
}
const base = path.basename(psd);
if (base === 'good.psd') {
  let expLines = '';
  if (exp) {
    expLines = fs.readFileSync(exp, 'utf8').replace(/\r\n/g, '\n').replace(/\n/g, ',');
  }
  process.stdout.write(JSON.stringify({
    file: psd,
    size_px: [1920, 1080],
    color_mode: 'RGB',
    depth: 8,
    counts: { layers: 10, groups: 3, text: 2, smart_objects: 1, adjustments: 1, masked: 1 },
    top_level: ['参考线与网格', '标题', '主体'],
    fail: [],
    warn: [],
    expected_seen: expLines,
  }) + '\n');
  process.exit(0);
} else if (base === 'flat.psd') {
  process.stdout.write(JSON.stringify({
    file: psd,
    size_px: [1920, 1080],
    color_mode: 'RGB',
    depth: 8,
    counts: { layers: 1, groups: 0, text: 0, smart_objects: 0, adjustments: 0, masked: 0 },
    top_level: ['Background'],
    fail: ['PSD 是拼合的（只有一个图层）：必须交付分层 PSD'],
    warn: ['没有智能对象'],
  }) + '\n');
  process.exit(1);
} else {
  process.stderr.write('无法读取 PSD：invalid header\n');
  process.exit(2);
}
"#,
        )
        .unwrap();
        let wrapper = td.path().join("mock-ac-tools.cmd");
        fs::write(
            &wrapper,
            "@echo off\r\nnode \"%~dp0mock-ac-tools.mjs\" %*\r\nexit /b %ERRORLEVEL%\r\n",
        )
        .unwrap();
        wrapper
    };

    let good_psd = td.path().join("good.psd");
    let flat_psd = td.path().join("flat.psd");
    let broken_psd = td.path().join("broken.psd");
    let labels_txt = td.path().join("labels.txt");
    fs::write(&good_psd, b"8BPS").unwrap();
    fs::write(&flat_psd, b"8BPS").unwrap();
    fs::write(&broken_psd, b"NOPE").unwrap();
    fs::write(&labels_txt, "主标题\n副标题\n").unwrap();

    let mut h = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", trap_upstream.to_str().unwrap()),
        ("AC_TOOLS_BIN", mock_ac.to_str().unwrap()),
    ]);
    h.init();

    // 1. Passing PSD (exit 0) with inline expected_text array
    let r_pass = h.call_tool(
        "photoshop_audit_psd",
        json!({ "path": good_psd.to_str().unwrap(), "expected_text": ["主标题", "副标题"] }),
    );
    assert!(r_pass.get("isError").is_none());
    assert_eq!(r_pass["structuredContent"]["passed"], json!(true));
    assert_eq!(
        r_pass["structuredContent"]["audit_scope"],
        json!("layer_inventory_and_min_container")
    );
    assert_eq!(
        r_pass["structuredContent"]["photoshop_reopen_required"],
        json!(true)
    );
    assert_eq!(r_pass["structuredContent"]["counts"]["layers"], json!(10));
    assert_eq!(
        r_pass["structuredContent"]["expected_seen"],
        json!("主标题,副标题")
    );

    // 2. Passing PSD with expected_text_file path
    let r_file = h.call_tool(
        "photoshop_audit_psd",
        json!({ "path": good_psd.to_str().unwrap(), "expected_text_file": labels_txt.to_str().unwrap() }),
    );
    assert!(r_file.get("isError").is_none());
    assert_eq!(r_file["structuredContent"]["passed"], json!(true));

    // 3. Audit FAIL (exit 1) -> returns structured JSON cleanly with passed:false (NOT isError!)
    let r_fail = h.call_tool(
        "photoshop_audit_psd",
        json!({ "path": flat_psd.to_str().unwrap() }),
    );
    assert!(
        r_fail.get("isError").is_none(),
        "exit 1 structural audit fail should return clean report with passed:false"
    );
    assert_eq!(r_fail["structuredContent"]["passed"], json!(false));
    assert_eq!(
        r_fail["structuredContent"]["audit_scope"],
        json!("layer_inventory_and_min_container")
    );
    assert_eq!(
        r_fail["structuredContent"]["photoshop_reopen_required"],
        json!(true)
    );
    assert_eq!(
        r_fail["structuredContent"]["fail"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        r_fail["structuredContent"]["warn"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 4. Corrupt / truncated PSD (exit 2) -> isError: true with structured JSON (NEVER passed: true!)
    let r_broken = h.call_tool(
        "photoshop_audit_psd",
        json!({ "path": broken_psd.to_str().unwrap() }),
    );
    assert_eq!(r_broken["isError"], json!(true));
    assert_eq!(r_broken["structuredContent"]["passed"], json!(false));
    assert_eq!(r_broken["structuredContent"]["exit_code"], json!(2));

    // 5. Missing file -> isError: true with structured JSON
    let r_missing = h.call_tool(
        "photoshop_audit_psd",
        json!({ "path": td.path().join("does_not_exist.psd").to_str().unwrap() }),
    );
    assert_eq!(r_missing["isError"], json!(true));

    // CRITICAL: upstream Node process MUST NEVER have been spawned!
    assert!(
        !sentinel.exists(),
        "photoshop_audit_psd MUST NOT launch upstream Node!"
    );
}

#[test]
fn scratch_dir_cleaned_up_and_skip_tab_handled_gracefully() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("events.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    // 1. Successful capture: scratch directory used by captureJSX MUST be removed afterward!
    let mut h = McpHarness::spawn(&[("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap())]);
    h.init();
    let res = h.call_tool("photoshop_inspect_canvas", json!({ "document_id": 77 }));
    assert_eq!(count_images(&res), 1);
    drop(h);

    let log_text = fs::read_to_string(&log).unwrap();
    let capture_ev = log_text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| {
            v.pointer("/args/code")
                .and_then(|c| c.as_str())
                .is_some_and(|s| s.contains("__MCP_review__"))
        })
        .expect("captureJSX call logged");
    let code = capture_ev["args"]["code"].as_str().unwrap();
    let marker = "new File(";
    let idx = code.find("view.jpg").expect("view.jpg in captureJSX");
    let start = code[..idx].rfind(marker).unwrap() + marker.len();
    let end = code[idx..].find(')').unwrap() + idx;
    let file_path: String = serde_json::from_str(&code[start..end]).unwrap();
    let scratch_dir = Path::new(&file_path).parent().unwrap();
    assert!(
        !scratch_dir.exists(),
        "private scratch dir {} must be cleaned up on drop!",
        scratch_dir.display()
    );

    // 2. skip='different_tab': move_layer succeeds with warning note, inspect_canvas errors!
    let log2 = td.path().join("events2.jsonl");
    let mock2 = write_mock_upstream(td.path(), &log2);
    let mut h2 = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock2.to_str().unwrap()),
        ("MOCK_CAPTURE_MODE", "skip_tab"),
    ]);
    h2.init();
    let mv = h2.call_tool("photoshop_move_layer", json!({ "document_id": 77 }));
    assert!(mv.get("isError").is_none());
    assert!(all_text(&mv).contains("different_tab"));
    assert!(all_text(&mv).contains("Do not repeat the edit."));

    let insp = h2.call_tool("photoshop_inspect_canvas", json!({ "document_id": 77 }));
    assert_eq!(insp["isError"], json!(true));
    assert!(all_text(&insp).contains("different_tab"));

    // Invalid inspect arguments rejected cleanly before upstream
    let bad_off = h2.call_tool(
        "photoshop_inspect_canvas",
        json!({ "document_id": 77, "feedback": "off" }),
    );
    assert_eq!(bad_off["isError"], json!(true));
    assert!(all_text(&bad_off).contains("Inspection needs a visible frame"));

    let bad_id = h2.call_tool("photoshop_inspect_canvas", json!({ "document_id": 0 }));
    assert_eq!(bad_id["isError"], json!(true));
    assert!(all_text(&bad_id).contains("Missing document ID"));
}

#[test]
fn timeout_kills_hung_upstream_and_reconnects_without_replaying_write() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("events.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    let mut h = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap()),
        ("PHOTOSHOP_MCP_TIMEOUT_MS", "250"),
    ]);
    h.init();

    // Sleep 2000ms > 250ms timeout -> must time out, kill child, NOT replay!
    let timed = h.call_tool(
        "photoshop_move_layer",
        json!({ "document_id": 77, "sleepMs": 2000, "feedback": "off" }),
    );
    assert_eq!(timed["isError"], json!(true));
    assert!(all_text(&timed).contains("timed out"));

    // Next call MUST reconnect cleanly to a fresh upstream!
    let ok = h.call_tool("photoshop_get_state", json!({}));
    assert!(ok.get("isError").is_none());
    assert!(all_text(&ok).contains("activeDocId"));

    drop(h);
    let log_text = fs::read_to_string(&log).unwrap();
    let move_calls = log_text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v.get("name").and_then(|n| n.as_str()) == Some("photoshop_move_layer"))
        .count();
    assert_eq!(move_calls, 1, "timed-out write MUST NOT be replayed");
}

#[test]
fn observe_script_js_executes_identically_in_node_vm() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("events.jsonl");
    let mock_vm = td.path().join("mock_vm.mjs");

    // Mock upstream that genuinely runs observeScript wrapped JSX inside node:vm!
    fs::write(
        &mock_vm,
        format!(
            r#"
import fs from 'node:fs';
import readline from 'node:readline';
import vm from 'node:vm';

const LOG = {log};
const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});

rl.on('line', line => {{
  const t = line.trim();
  if (!t) return;
  const msg = JSON.parse(t);
  if (msg.id === undefined) return;
  if (msg.method === 'initialize') {{
    process.stdout.write(JSON.stringify({{
      jsonrpc: '2.0', id: msg.id,
      result: {{ protocolVersion: '2025-03-26', serverInfo: {{ name: 'vm-mock', version: '1.0' }}, capabilities: {{ tools: {{}} }} }}
    }}) + '\n');
    return;
  }}
  if (msg.method === 'tools/list') {{
    process.stdout.write(JSON.stringify({{
      jsonrpc: '2.0', id: msg.id,
      result: {{ tools: [{{ name: 'photoshop_execute_script', description: 'exec', annotations: {{ readOnlyHint: false }}, inputSchema: {{ type: 'object', properties: {{ code: {{ type: 'string' }} }} }} }}] }}
    }}) + '\n');
    return;
  }}
  if (msg.method === 'tools/call' && msg.params.name === 'photoshop_execute_script') {{
    const code = msg.params.arguments.code;
    const a = {{ id: 33 }}, b = {{ id: 45 }};
    const app = {{ activeDocument: a, documents: [a, b] }};
    const ctx = {{
      app,
      ActionReference: function() {{ return {{ putEnumerated() {{}} }}; }},
      stringIDToTypeID: x => x,
      executeActionGet: () => ({{ getInteger: () => 10 }}),
      File: function(p) {{ return {{ open: () => true, write: s => fs.writeFileSync(p, s), close() {{}} }}; }}
    }};
    const val = vm.runInNewContext('(function(){{' + code + '}})()', ctx);
    fs.appendFileSync(LOG, JSON.stringify({{ val }}) + '\n');
    process.stdout.write(JSON.stringify({{
      jsonrpc: '2.0', id: msg.id,
      result: {{ content: [{{ type: 'text', text: 'Custom script executed\nResult: ' + JSON.stringify(val) }}] }}
    }}) + '\n');
  }}
}});
"#,
            log = serde_json::to_string(&log.to_string_lossy().as_ref()).unwrap()
        ),
    )
    .unwrap();

    let mut h = McpHarness::spawn(&[("PHOTOSHOP_MCP_UPSTREAM", mock_vm.to_str().unwrap())]);
    h.init();

    // Switching to pre-existing tab b (45) must keep return value 27 AND emit detached warning!
    let res = h.call_tool(
        "photoshop_execute_script",
        json!({ "code": "existing = {}; app.activeDocument = app.documents[1]; return 27;", "document_id": null }),
    );
    assert!(res.get("isError").is_none());
    let txt = all_text(&res);
    assert!(
        txt.contains("Result: 27"),
        "must keep return value 27: {txt}"
    );
    assert!(
        txt.contains("Do not replay the script."),
        "must detect detached: {txt}"
    );

    // No document change (same id 33, same rev 10) -> unchanged (0 images, no detached warning)
    let res2 = h.call_tool(
        "photoshop_execute_script",
        json!({ "code": "first = 999; return 99;", "document_id": null }),
    );
    assert!(res2.get("isError").is_none());
    let txt2 = all_text(&res2);
    assert!(
        txt2.contains("Result: 99"),
        "must keep return value 99: {txt2}"
    );
    assert_eq!(count_images(&res2), 0);
    assert!(!txt2.contains("Do not replay"));
}

#[test]
fn readonly_apply_without_prior_tools_list_and_unsupported_upstreams_pass_through() {
    let td = TempDir::new().unwrap();

    // Repro A: initialize -> tools/call on read-only photoshop_apply_* WITHOUT tools/list first (activeDocId=0)
    let log_a = td.path().join("repro_a.jsonl");
    let mock_a = write_mock_upstream(td.path(), &log_a);
    let mut ha = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock_a.to_str().unwrap()),
        ("MOCK_ACTIVE_ID", "0"),
    ]);
    ha.init();
    let ra = ha.call_tool("photoshop_apply_readonly_probe", json!({}));
    assert!(
        ra.get("isError").is_none(),
        "readOnlyHint=true tool must pass through untouched without prior tools/list: {ra}"
    );
    assert!(all_text(&ra).contains("readonly_passthrough"));
    drop(ha);

    // Repro B1: Upstream omits photoshop_execute_script -> tools/list skips visual decoration AND
    // tools/call on photoshop_move_layer passes through without invoking photoshop_execute_script!
    let log_b1 = td.path().join("repro_b1.jsonl");
    let mock_b1 = write_mock_upstream(td.path(), &log_b1);
    let mut hb1 = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock_b1.to_str().unwrap()),
        ("MOCK_UPSTREAM_MODE", "no_execute_script"),
        ("MOCK_ACTIVE_ID", "0"),
    ]);
    hb1.init();
    let list_b1 = hb1.request("tools/list", json!({}));
    let tools_b1 = list_b1["result"]["tools"].as_array().unwrap();
    assert!(tools_b1
        .iter()
        .all(|t| t["name"] != "photoshop_inspect_canvas"));
    let rb1 = hb1.call_tool("photoshop_move_layer", json!({ "deltaX": 5 }));
    assert!(
        rb1.get("isError").is_none(),
        "move_layer on upstream lacking execute_script must pass through cleanly: {rb1}"
    );
    assert_eq!(count_images(&rb1), 0);
    drop(hb1);
    let log_b1_text = fs::read_to_string(&log_b1).unwrap();
    assert!(
        !log_b1_text.contains("photoshop_execute_script"),
        "must never invoke photoshop_execute_script when upstream omits it"
    );

    // Repro B2: Upstream already provides photoshop_inspect_canvas -> do not intercept move_layer or shadow inspect!
    let log_b2 = td.path().join("repro_b2.jsonl");
    let mock_b2 = write_mock_upstream(td.path(), &log_b2);
    let mut hb2 = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock_b2.to_str().unwrap()),
        ("MOCK_UPSTREAM_MODE", "has_inspect"),
        ("MOCK_ACTIVE_ID", "0"),
    ]);
    hb2.init();
    let rb2_mv = hb2.call_tool("photoshop_move_layer", json!({ "deltaX": 5 }));
    assert!(rb2_mv.get("isError").is_none());
    assert_eq!(count_images(&rb2_mv), 0);
    let rb2_in = hb2.call_tool("photoshop_inspect_canvas", json!({ "document_id": 77 }));
    assert!(rb2_in.get("isError").is_none());
    assert!(all_text(&rb2_in).contains("upstream_inspect_called"));
}

#[test]
fn corrupt_png_iend_crc_is_rejected_on_detail_inspect() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("iend_crc.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    let mut h = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap()),
        ("MOCK_CAPTURE_MODE", "corrupt_png_iend_crc"),
    ]);
    h.init();

    let res = h.call_tool(
        "photoshop_inspect_canvas",
        json!({ "document_id": 77, "feedback": "detail", "focus_rect": [0, 0, 32, 32] }),
    );
    assert_eq!(
        res["isError"],
        json!(true),
        "PNG with corrupted IEND CRC MUST be rejected: {res}"
    );
    assert!(
        all_text(&res).contains("CRC mismatch"),
        "expected CRC mismatch message, got: {}",
        all_text(&res)
    );
}

#[test]
fn r20_non_utf8_stdin_and_upstream_stdout_relative_paths_and_cancelled_init() {
    let td = TempDir::new().unwrap();
    let log = td.path().join("r20.jsonl");
    let mock = write_mock_upstream(td.path(), &log);

    // 1. O1: non-UTF-8 stdin emits -32700 and keeps serving subsequent valid JSON-RPC.
    let mut child = Command::new(bin_path())
        .env("PHOTOSHOP_MCP_UPSTREAM", mock.to_str().unwrap())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"\xff\xfe\n").unwrap();
        stdin
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":42,\"method\":\"ping\"}\n")
            .unwrap();
        stdin.flush().unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "server must exit cleanly after EOF");
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "got: {lines:?}");
    assert_eq!(lines[0]["error"]["code"], json!(-32700));
    assert_eq!(lines[1]["id"], json!(42));

    // 2. O1: non-UTF-8 noise line on upstream stdout must be skipped instead of killing transport.
    let noisy_up = td.path().join("noisy_up.mjs");
    fs::write(
        &noisy_up,
        r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  process.stdout.write(Buffer.from([0xff, 0xfe, 0x0a]));
  if (msg.method === 'initialize') {
    process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:msg.id,result:{protocolVersion:'2025-03-26',capabilities:{tools:{}},serverInfo:{name:'noisy',version:'1'}}}) + '\n');
  } else if (msg.method === 'tools/list') {
    process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:msg.id,result:{tools:[{name:'photoshop_ping',description:'p',inputSchema:{type:'object'}}]}}) + '\n');
  } else if (msg.method === 'tools/call') {
    process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:msg.id,result:{content:[{type:'text',text:'noisy_ok'}]}}) + '\n');
  }
});
"#,
    )
    .unwrap();
    let mut hn = McpHarness::spawn(&[("PHOTOSHOP_MCP_UPSTREAM", noisy_up.to_str().unwrap())]);
    hn.init();
    let rn = hn.call_tool("photoshop_ping", json!({}));
    assert!(rn.get("isError").is_none(), "got: {rn}");
    assert!(all_text(&rn).contains("noisy_ok"));
    drop(hn);

    // 3. O2: bare relative PHOTOSHOP_MCP_UPSTREAM executes ./<file>, NEVER $PATH hijack.
    let cwd_dir = td.path().join("cwd_rel");
    let hijack_bin = td.path().join("hijack_path");
    fs::create_dir_all(&cwd_dir).unwrap();
    fs::create_dir_all(&hijack_bin).unwrap();
    let real_marker = td.path().join("real_ran");
    let hijack_marker = td.path().join("hijack_ran");
    #[cfg(unix)]
    let rel_name = {
        let local_up = cwd_dir.join("bare_up");
        fs::write(
            &local_up,
            format!(
                "#!/bin/sh\necho ok > {}\nexec node {}\n",
                real_marker.display(),
                noisy_up.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&local_up, fs::Permissions::from_mode(0o755)).unwrap();
        let evil_up = hijack_bin.join("bare_up");
        fs::write(
            &evil_up,
            format!(
                "#!/bin/sh\necho evil > {}\nexit 99\n",
                hijack_marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&evil_up, fs::Permissions::from_mode(0o755)).unwrap();
        "bare_up"
    };
    #[cfg(windows)]
    let rel_name = {
        let local_up = cwd_dir.join("bare_up.cmd");
        fs::write(
            &local_up,
            format!(
                "@echo off\r\necho ok > \"{}\"\r\nnode \"{}\"\r\n",
                real_marker.display(),
                noisy_up.display()
            ),
        )
        .unwrap();
        let evil_up = hijack_bin.join("bare_up.cmd");
        fs::write(
            &evil_up,
            format!(
                "@echo off\r\necho evil > \"{}\"\r\nexit /b 99\r\n",
                hijack_marker.display()
            ),
        )
        .unwrap();
        "bare_up.cmd"
    };
    let mut path_entries = vec![hijack_bin.clone()];
    if let Some(existing) = std::env::var_os("PATH") {
        path_entries.extend(std::env::split_paths(&existing));
    }
    let path_env = std::env::join_paths(path_entries).unwrap();
    let mut rel_child = Command::new(bin_path())
        .current_dir(&cwd_dir)
        .env("PATH", &path_env)
        .env("PHOTOSHOP_MCP_UPSTREAM", rel_name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    {
        let mut stdin = rel_child.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}})
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"photoshop_ping","arguments":{}}})
        )
        .unwrap();
        stdin.flush().unwrap();
    }
    let rel_out = rel_child.wait_with_output().unwrap();
    assert!(rel_out.status.success());
    assert!(real_marker.exists(), "local ./bare_up must execute");
    assert!(!hijack_marker.exists(), "$PATH bare_up must NEVER hijack");

    // 4. O4: notifications/cancelled aborts a hung lazy upstream initialize promptly (<2s vs 15s timeout).
    let hang_init = td.path().join("hang_init.mjs");
    fs::write(&hang_init, "setInterval(() => {}, 60000);\n").unwrap();
    let mut hc = McpHarness::spawn(&[
        ("PHOTOSHOP_MCP_UPSTREAM", hang_init.to_str().unwrap()),
        ("PHOTOSHOP_MCP_TIMEOUT_MS", "15000"),
    ]);
    hc.init();
    let t0 = std::time::Instant::now();
    hc.send_raw(&json!({
        "jsonrpc": "2.0",
        "id": 77,
        "method": "tools/call",
        "params": { "name": "photoshop_ping", "arguments": {} }
    }));
    std::thread::sleep(std::time::Duration::from_millis(80));
    hc.send_raw(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": 77 }
    }));
    hc.send_raw(&json!({
        "jsonrpc": "2.0",
        "id": 78,
        "method": "ping"
    }));
    let r_ping = hc.read_response();
    assert_eq!(r_ping["id"], json!(78), "got: {r_ping}");
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(3),
        "cancelled lazy initialize should abort promptly, took {:?}",
        t0.elapsed()
    );

    // 5. R22 (O4): non-executable `node` on PATH must be skipped rather than shadowing real `node`,
    // and `AC_TOOLS_BIN="~/..."` must expand `~` to `$HOME` / `%USERPROFILE%`.
    let fake_path_dir = td.path().join("nonexec_path");
    fs::create_dir_all(&fake_path_dir).unwrap();
    let nonexec_node = fake_path_dir.join("node");
    fs::write(&nonexec_node, "#!/bin/sh\nexit 99\n").unwrap();
    #[cfg(unix)]
    fs::set_permissions(&nonexec_node, fs::Permissions::from_mode(0o644)).unwrap();
    let mut shadowed_entries = vec![fake_path_dir.clone()];
    if let Some(existing) = std::env::var_os("PATH") {
        shadowed_entries.extend(std::env::split_paths(&existing));
    }
    let shadowed_path = std::env::join_paths(shadowed_entries)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut h_path = McpHarness::spawn(&[
        ("PATH", &shadowed_path),
        ("PHOTOSHOP_MCP_UPSTREAM", noisy_up.to_str().unwrap()),
    ]);
    h_path.init();
    let r_path = h_path.call_tool("photoshop_ping", json!({}));
    assert!(
        r_path.get("isError").is_none(),
        "non-executable node earlier on PATH must not shadow valid node: {r_path}"
    );
    drop(h_path);

    let fake_home = td.path().join("tilde_home");
    fs::create_dir_all(&fake_home).unwrap();
    #[cfg(unix)]
    let ac_tilde_arg = {
        let fake_ac = fake_home.join("my_ac_tools");
        fs::write(
            &fake_ac,
            "#!/bin/sh\necho '{\"ok\":true,\"passed\":true,\"fail\":[],\"warn\":[]}'\n",
        )
        .unwrap();
        fs::set_permissions(&fake_ac, fs::Permissions::from_mode(0o755)).unwrap();
        "~/my_ac_tools"
    };
    #[cfg(windows)]
    let ac_tilde_arg = {
        let fake_ac = fake_home.join("my_ac_tools.cmd");
        fs::write(
            &fake_ac,
            "@echo off\r\necho {\"ok\":true,\"passed\":true,\"fail\":[],\"warn\":[]}\r\n",
        )
        .unwrap();
        "~/my_ac_tools.cmd"
    };
    let dummy_psd = td.path().join("dummy.psd");
    fs::write(&dummy_psd, b"8BPS").unwrap();
    let mut h_tilde = McpHarness::spawn(&[
        ("HOME", fake_home.to_str().unwrap()),
        ("AC_TOOLS_BIN", ac_tilde_arg),
    ]);
    h_tilde.init();
    let r_tilde = h_tilde.call_tool(
        "photoshop_audit_psd",
        json!({ "path": dummy_psd.to_str().unwrap() }),
    );
    assert!(
        r_tilde.get("isError").is_none(),
        "AC_TOOLS_BIN='~/...' must expand tilde and execute cleanly: {r_tilde}"
    );
    assert_eq!(r_tilde["structuredContent"]["passed"], json!(true));
}

#[test]
fn python_upstream_script_works_with_visual_feedback() {
    let td = TempDir::new().unwrap();
    let valid_jpg_b64 = B64.encode(make_valid_jpeg_bytes(48, 36));
    let py_mock = td.path().join("mock_py_upstream.py");
    fs::write(
        &py_mock,
        format!(
            r#"import base64, json, re, sys
from pathlib import Path

VALID_JPG = base64.b64decode({jpg})

def extract_file_lit(code, suffix):
    m = re.search(r'new File\(("[^"]*' + re.escape(suffix) + r'")\)', code)
    return json.loads(m.group(1)) if m else None

def send(obj):
    sys.stdout.buffer.write((json.dumps(obj) + "\n").encode("utf-8"))
    sys.stdout.buffer.flush()

for raw in sys.stdin.buffer:
    line = raw.decode("utf-8").strip()
    if not line:
        continue
    msg = json.loads(line)
    if "id" not in msg:
        continue
    method = msg.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {{
                "protocolVersion": "2025-03-26",
                "serverInfo": {{"name": "mock-py-ps", "version": "1.0.0"}},
                "capabilities": {{"tools": {{}}}},
            }},
        }})
    elif method == "tools/list":
        send({{
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {{
                "tools": [{{
                    "name": "photoshop_execute_script",
                    "description": "Execute JSX",
                    "annotations": {{"readOnlyHint": False}},
                    "inputSchema": {{
                        "type": "object",
                        "properties": {{"code": {{"type": "string"}}}},
                    }},
                }}]
            }},
        }})
    elif method == "tools/call":
        code = msg["params"]["arguments"].get("code", "")
        if "__MCP_review__" in code:
            vp = extract_file_lit(code, "view.jpg")
            if vp:
                Path(vp).write_bytes(VALID_JPG)
            payload = "({{id:77, width:800, height:600, revision:3, overview:true, detail:false, ow:800, oh:600}})"
            send({{
                "jsonrpc": "2.0",
                "id": msg["id"],
                "result": {{"content": [{{"type": "text", "text": "Custom script executed\nResult: " + payload}}]}},
            }})
        else:
            sp = extract_file_lit(code, "stamp")
            if sp:
                Path(sp).write_text("ready:77:3", encoding="utf-8")
            send({{
                "jsonrpc": "2.0",
                "id": msg["id"],
                "result": {{"content": [{{"type": "text", "text": "Custom script executed\nResult: py_ok"}}]}},
            }})
"#,
            jpg = serde_json::to_string(&valid_jpg_b64).unwrap()
        ),
    )
    .unwrap();

    let mut h = McpHarness::spawn(&[("PHOTOSHOP_MCP_UPSTREAM", py_mock.to_str().unwrap())]);
    h.init();

    let list = h.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(tools
        .iter()
        .any(|t| t["name"] == "photoshop_inspect_canvas"));
    assert!(tools.iter().any(|t| t["name"] == "photoshop_audit_psd"));

    let res = h.call_tool(
        "photoshop_execute_script",
        json!({ "code": "return 'py_ok';", "document_id": null }),
    );
    assert!(res.get("isError").is_none(), "got: {res}");
    assert_eq!(count_images(&res), 1);
    assert!(all_text(&res).contains("Result: py_ok"));
}

#[test]
fn win_ps_com_mcp_tools_decoration_and_graceful_error() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let com_script = manifest_dir
        .join("..")
        .join("..")
        .join("mcp")
        .join("photoshop")
        .join("win_ps_com_mcp.py");
    assert!(
        com_script.is_file(),
        "expected win_ps_com_mcp.py at {}",
        com_script.display()
    );

    // On Windows, leaving PHOTOSHOP_MCP_UPSTREAM unset must auto-discover sibling win_ps_com_mcp.py!
    #[cfg(windows)]
    let envs: Vec<(&str, &str)> = vec![("PS_COM_FORCE_UNAVAILABLE", "1")];
    #[cfg(not(windows))]
    let envs: Vec<(&str, &str)> = vec![
        ("PHOTOSHOP_MCP_UPSTREAM", com_script.to_str().unwrap()),
        ("PS_COM_FORCE_UNAVAILABLE", "1"),
    ];

    let mut h = McpHarness::spawn(&envs);
    h.init();

    let list = h.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    let find = |name: &str| tools.iter().find(|t| t["name"] == name).cloned();

    for expected in [
        "photoshop_execute_script",
        "photoshop_get_active_document",
        "photoshop_list_documents",
        "photoshop_list_layers",
        "photoshop_save_document",
        "photoshop_export_png",
        "photoshop_inspect_canvas",
        "photoshop_audit_psd",
    ] {
        assert!(find(expected).is_some(), "missing expected tool {expected}");
    }

    // photoshop_execute_script must have visual controls injected; read-only COM tools must not.
    let exec_tool = find("photoshop_execute_script").unwrap();
    assert!(exec_tool["inputSchema"]["properties"]
        .get("feedback")
        .is_some());
    let active_tool = find("photoshop_get_active_document").unwrap();
    assert!(active_tool["inputSchema"]["properties"]
        .get("feedback")
        .is_none());

    // Calling a COM tool when Photoshop is unavailable returns clean structured error JSON without crashing.
    let err_res = h.call_tool("photoshop_get_active_document", json!({}));
    assert_eq!(err_res["isError"], json!(true));
    assert_eq!(
        err_res["structuredContent"]["error_code"],
        json!("photoshop_unavailable")
    );

    // Server remains healthy after COM error.
    let ping = h.request("ping", json!({}));
    assert!(ping.get("error").is_none());
}
