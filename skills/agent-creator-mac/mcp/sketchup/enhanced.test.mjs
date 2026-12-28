import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { EXTRA_TOOLS, WRAPPER_VERSION, parseSkpHeaderVersion } from './enhanced.mjs';
import { JSON_SENTINEL } from './ruby_ops.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ENTRY = path.join(HERE, 'enhanced.mjs');

async function createMockUpstream(dir) {
  const mockPath = path.join(dir, 'mock-upstream.mjs');
  const script = `
import fs from 'node:fs/promises';
import path from 'node:path';
import readline from 'node:readline';

const SENTINEL = ${JSON.stringify(JSON_SENTINEL)};
const WELCOME_MODE = process.env.MOCK_WELCOME === '1';
const NO_RUBY = process.env.MOCK_NO_RUBY === '1';
const calls = [];

const stockTools = [
  { name: 'ping', description: 'stock ping', inputSchema: { type: 'object', properties: {} } },
  { name: 'model_info', description: 'stock model_info', inputSchema: { type: 'object', properties: {} } },
  { name: 'save_model', description: 'stock save', inputSchema: { type: 'object', properties: { path: { type: 'string' }, overwrite: { type: 'boolean' } } } },
  { name: 'screenshot', description: 'stock shot', inputSchema: { type: 'object', properties: { view: { type: 'string' }, max_size: { type: 'integer' } } } },
  { name: 'undo', description: 'stock undo', inputSchema: { type: 'object', properties: {} } },
  { name: 'export_for_render', description: 'stock export', inputSchema: { type: 'object', properties: { folder: { type: 'string' }, name: { type: 'string' }, blender_script: { type: 'boolean', default: true } } } },
  ...(NO_RUBY ? [] : [{ name: 'run_ruby', description: 'stock ruby', inputSchema: { type: 'object', properties: { code: { type: 'string' }, undo_step: { type: 'boolean' } } } }]),
];

function send(msg) {
  process.stdout.write(JSON.stringify(msg) + '\\n');
}

function makeFakeSkpHeader(ver) {
  return Buffer.concat([
    Buffer.from([0xff, 0xfe, 0xff, 0x0e]),
    Buffer.from('SketchUp Model', 'utf16le'),
    Buffer.from([0xff, 0xfe, 0xff, 0x0a]),
    Buffer.from('{' + ver + '}', 'utf16le'),
    Buffer.from('VFF_TEST_PAYLOAD'),
  ]);
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', async (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: '2025-03-26', serverInfo: { name: 'sketchup', version: '1.10.0' }, capabilities: { tools: {} }, instructions: 'Stock instructions.' } });
    return;
  }
  if (msg.method === 'tools/list') {
    send({ jsonrpc: '2.0', id: msg.id, result: { tools: stockTools } });
    return;
  }
  if (msg.method === 'tools/call') {
    const { name, arguments: args = {} } = msg.params;
    calls.push({ name, args });
    if (name === 'ping') {
      if (WELCOME_MODE) {
        send({ jsonrpc: '2.0', id: msg.id, result: { isError: true, content: [{ type: 'text', text: "NoMethodError: undefined method \`title' for nil:NilClass" }] } });
      } else {
        send({ jsonrpc: '2.0', id: msg.id, result: { content: [{ type: 'text', text: JSON.stringify({ bridge: '1.10.0', model: 'TestModel' }) }] } });
      }
      return;
    }
    if (name === 'save_model') {
      await fs.writeFile(args.path, makeFakeSkpHeader('26.0.428'));
      send({ jsonrpc: '2.0', id: msg.id, result: { content: [{ type: 'text', text: JSON.stringify({ ok: true, path: args.path }) }] } });
      return;
    }
    if (name === 'export_for_render') {
      const obj = path.join(args.folder, (args.name || 'model') + '.obj');
      await fs.mkdir(args.folder, { recursive: true });
      await fs.writeFile(obj, '# mock obj\\n');
      send({
        jsonrpc: '2.0',
        id: msg.id,
        result: {
          content: [{
            type: 'text',
            text: JSON.stringify({
              files: { obj, mtl: obj.replace('.obj', '.mtl'), cameras: obj.replace('.obj', '_cameras.json'), lights: obj.replace('.obj', '_lights.json') },
              blender_script_requested: args.blender_script,
            }),
          }],
        },
      });
      return;
    }
    if (name === 'run_ruby') {
      const m = String(args.code || '').match(/Base64\\.decode64\\("([^"]+)"\\)/);
      const p = m ? JSON.parse(Buffer.from(m[1], 'base64').toString('utf8')) : {};
      let payload = { mock: true, undo_step: args.undo_step, params: p };
      if (args.code.includes('Sketchup.respond_to?(:undo)')) {
        payload = { ok: true, method: 'Sketchup.undo', modified: false };
      } else if (args.code.includes('__res = __shadow_read.call')) {
        payload = { display: true, sun_elevation_deg: 54.2, sun_azimuth_deg: 266.1, time_local_iso: '2026-06-01T14:35:00', undo_step: args.undo_step };
      } else if (args.code.includes('VERSION_#{ver_s')) {
        await fs.mkdir(path.dirname(p.path), { recursive: true });
        await fs.writeFile(p.path, makeFakeSkpHeader('21.0.391'));
        payload = { ok: true, path: p.path, size_bytes: 96, requested_version: p.version };
      } else if (args.code.includes('captures = []')) {
        const caps = [];
        const ext = p.format === 'png' ? 'png' : 'jpg';
        for (let i = 0; i < (p.views || []).length; i++) {
          const fp = path.join(p.output_dir, \`0\${i + 1}_view.\${ext}\`);
          await fs.writeFile(fp, Buffer.from([0xff, 0xd8, 0xff, 0xd9]));
          caps.push({ label: typeof p.views[i] === 'string' ? p.views[i] : (p.views[i].label || 'v'), path: fp, width: 640, height: 360, size_bytes: 4, format: ext });
        }
        payload = { count: caps.length, restored: true, captures: caps };
      }
      send({ jsonrpc: '2.0', id: msg.id, result: { content: [{ type: 'text', text: JSON.stringify({ result: 'nil', stdout: SENTINEL + JSON.stringify(payload) + '\\n' }) }] } });
      return;
    }
    send({ jsonrpc: '2.0', id: msg.id, result: { content: [{ type: 'text', text: JSON.stringify({ passthrough: name, args }) }] } });
  }
});
rl.on('close', () => process.exit(0));
`;
  await fs.writeFile(mockPath, script, 'utf8');
  return mockPath;
}

async function spawnClient(mockPath, extraEnv = {}) {
  const proc = spawn(process.execPath, [ENTRY, '--upstream', mockPath], {
    stdio: ['pipe', 'pipe', 'pipe'],
    env: { ...process.env, ...extraEnv },
  });
  const rl = readline.createInterface({ input: proc.stdout, crlfDelay: Infinity });
  const waiters = new Map();
  let idSeq = 1;
  rl.on('line', (line) => {
    if (!line.trim()) return;
    const msg = JSON.parse(line);
    const w = waiters.get(msg.id);
    if (w) {
      waiters.delete(msg.id);
      w(msg);
    }
  });
  function rpc(method, params) {
    const id = idSeq++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`RPC timeout: ${method}`)), 5000);
      waiters.set(id, (msg) => {
        clearTimeout(timer);
        resolve(msg);
      });
      proc.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
    });
  }
  async function close() {
    proc.stdin.end();
    await new Promise((resolve) => proc.once('exit', resolve));
  }
  return { rpc, close, proc };
}

test('parseSkpHeaderVersion reads UTF-16LE SketchUp version headers', () => {
  const buf = Buffer.concat([
    Buffer.from([0xff, 0xfe, 0xff, 0x0e]),
    Buffer.from('SketchUp Model', 'utf16le'),
    Buffer.from([0xff, 0xfe, 0xff, 0x0a]),
    Buffer.from('{26.0.428}', 'utf16le'),
  ]);
  assert.equal(parseSkpHeaderVersion(buf), '26.0.428');
  assert.equal(parseSkpHeaderVersion(Buffer.from('not a skp file')), null);
});

test('enhanced proxy registers extra tools, appends instructions, and enforces undo_step', async () => {
  const tmp = await fs.mkdtemp(path.join(os.tmpdir(), 'su_enh_test_'));
  try {
    const mock = await createMockUpstream(tmp);
    const cli = await spawnClient(mock);
    try {
      const init = await cli.rpc('initialize', { protocolVersion: '2025-03-26', capabilities: {}, clientInfo: { name: 'test', version: '1' } });
      assert.match(init.result.instructions, /Enhanced SketchUp MCP tools/);

      const listed = await cli.rpc('tools/list', {});
      const names = listed.result.tools.map((t) => t.name);
      for (const extra of EXTRA_TOOLS) {
        assert.ok(names.includes(extra.name), `missing tool ${extra.name}`);
      }
      const saveTool = listed.result.tools.find((t) => t.name === 'save_model');
      assert.ok(saveTool.inputSchema.properties.version);

      // Read-only tools must pass undo_step=false
      for (const readCall of [
        ['get_hierarchy', { max_depth: 2 }],
        ['find_entities', { name: '柱' }],
        ['inspect_entity', { entity_id: 42 }],
        ['list_scenes', { filter: '平面' }],
        ['manage_scene', { action: 'activate', name: '总平面' }],
        ['set_camera', { eye: [0, -5000, 1600], target: [0, 0, 1600] }],
        ['set_shadow_info', {}],
      ]) {
        const res = await cli.rpc('tools/call', { name: readCall[0], arguments: readCall[1] });
        assert.notEqual(res.result.isError, true, `${readCall[0]} failed: ${JSON.stringify(res)}`);
        const data = JSON.parse(res.result.content[0].text);
        assert.equal(data.undo_step, false, `${readCall[0]} must use undo_step=false`);
      }

      // Mutating tools must pass undo_step=true
      for (const writeCall of [
        ['set_visibility', { hide_tags: ['CL-01'] }],
        ['set_shadow_info', { display: true, time_iso: '2026-06-21T09:00:00' }],
        ['manage_scene', { action: 'create', name: '新场景' }],
        ['edit_material', { material: 'Glass', alpha: 0.3 }],
        ['fix_geometry', { action: 'orient_faces' }],
      ]) {
        const res = await cli.rpc('tools/call', { name: writeCall[0], arguments: writeCall[1] });
        const data = JSON.parse(res.result.content[0].text);
        assert.equal(data.undo_step, true, `${writeCall[0]} must use undo_step=true`);
      }

      // Batch capture_views returns image blocks + metadata
      const capRes = await cli.rpc('tools/call', { name: 'capture_views', arguments: { views: ['iso', 'top'], format: 'jpeg' } });
      assert.equal(capRes.result.content.length, 3);
      assert.equal(capRes.result.content[0].type, 'image');
      assert.equal(capRes.result.content[0].mimeType, 'image/jpeg');
      assert.equal(capRes.result.content[1].type, 'image');
      const capMeta = JSON.parse(capRes.result.content[2].text);
      assert.equal(capMeta.count, 2);
      assert.equal(capMeta.restored, true);

      // save_model auto-creates nested folder and reads .skp header version
      const skpOut = path.join(tmp, 'nested', 'dir', 'out.skp');
      const saveRes = await cli.rpc('tools/call', { name: 'save_model', arguments: { path: skpOut } });
      const saveData = JSON.parse(saveRes.result.content[0].text);
      assert.equal(saveData.ok, true);
      assert.equal(saveData.skp_header_version, '26.0.428');
      assert.ok(saveData.size_bytes > 0);

      // save_model with explicit legacy version
      const skp2021 = path.join(tmp, 'legacy', 'v2021.skp');
      const save21 = await cli.rpc('tools/call', { name: 'save_model', arguments: { path: skp2021, version: '2021' } });
      const save21Data = JSON.parse(save21.result.content[0].text);
      assert.equal(save21Data.skp_header_version, '21.0.391');

      // export_for_render defaults blender_script=false and writes _sun.json
      const renderDir = path.join(tmp, 'render_out');
      const expRes = await cli.rpc('tools/call', { name: 'export_for_render', arguments: { folder: renderDir, name: 'scene' } });
      const expData = JSON.parse(expRes.result.content[0].text);
      assert.equal(expData.blender_script_requested, false);
      assert.ok(expData.files.sun.endsWith('scene_sun.json'));
      const sunJson = JSON.parse(await fs.readFile(expData.files.sun, 'utf8'));
      assert.equal(sunJson.sun_elevation_deg, 54.2);

      // undo uses synchronous Sketchup.undo
      const undoRes = await cli.rpc('tools/call', { name: 'undo', arguments: {} });
      assert.equal(JSON.parse(undoRes.result.content[0].text).method, 'Sketchup.undo');
    } finally {
      await cli.close();
    }
  } finally {
    await fs.rm(tmp, { recursive: true, force: true });
  }
});

test('welcome screen ping error is converted to clean welcome_screen status', async () => {
  const tmp = await fs.mkdtemp(path.join(os.tmpdir(), 'su_enh_welc_'));
  try {
    const mock = await createMockUpstream(tmp);
    const cli = await spawnClient(mock, { MOCK_WELCOME: '1' });
    try {
      const res = await cli.rpc('tools/call', { name: 'ping', arguments: {} });
      assert.notEqual(res.result.isError, true);
      const data = JSON.parse(res.result.content[0].text);
      assert.equal(data.connected, true);
      assert.equal(data.welcome_screen, true);
      assert.equal(data.enhanced_wrapper, WRAPPER_VERSION);
    } finally {
      await cli.close();
    }
  } finally {
    await fs.rm(tmp, { recursive: true, force: true });
  }
});

test('SKETCHUP_MCP_ENHANCED=0 reverts cleanly to stock upstream tools', async () => {
  const tmp = await fs.mkdtemp(path.join(os.tmpdir(), 'su_enh_off_'));
  try {
    const mock = await createMockUpstream(tmp);
    const cli = await spawnClient(mock, { SKETCHUP_MCP_ENHANCED: '0' });
    try {
      const listed = await cli.rpc('tools/list', {});
      const names = listed.result.tools.map((t) => t.name);
      assert.ok(names.includes('ping'));
      assert.ok(!names.includes('get_hierarchy'));
      assert.ok(!names.includes('capture_views'));
    } finally {
      await cli.close();
    }
  } finally {
    await fs.rm(tmp, { recursive: true, force: true });
  }
});
