#!/usr/bin/env node
// Zero-dependency MCP stdio wrapper for 2ez4gcx/sketchup-mcp (v1.6–v1.10+).
// Preserves all stock SketchUp MCP tools and token auth while adding:
// - Read-only inspection & navigation (get_hierarchy, find_entities, inspect_entity,
//   list_scenes, manage_scene, set_camera, set_visibility, set_shadow_info)
// - Fast batch multi-view capture with JPEG support & full state restoration (capture_views)
// - Advanced material textures/alpha & inner-face clearing (edit_material)
// - Geometry repair, copy/array/mirror, explode, non-interactive CAD import (fix_geometry)
// - macOS SketchUp launcher & port waiter (ensure_sketchup)
// - Enhanced ping (welcome-screen guard), save_model (mkdir + SKP version + header check),
//   screenshot (optional JPEG), undo (sync Sketchup.undo), export_for_render (sun JSON +
//   doublesided_faces + default blender_script=false).
// Set SKETCHUP_MCP_ENHANCED=0 to pass through cleanly to stock upstream sketchup-mcp.

import { spawn, execFile } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { realpathSync } from 'node:fs';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import {
  JSON_SENTINEL,
  buildCaptureViews,
  buildEditMaterial,
  buildExportObjWithOptions,
  buildFindEntities,
  buildFixGeometry,
  buildGetHierarchy,
  buildInspectEntity,
  buildListScenes,
  buildManageScene,
  buildReadShadowSun,
  buildSaveModelVersioned,
  buildSetCamera,
  buildSetShadowInfo,
  buildSetVisibility,
  buildSyncUndo,
} from './ruby_ops.mjs';

const execFileAsync = promisify(execFile);
export const WRAPPER_VERSION = '1.0.0';

function resolveUpstreamPath(argv = process.argv.slice(2), env = process.env) {
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--upstream' && argv[i + 1]) return path.resolve(argv[i + 1]);
    if (!argv[i].startsWith('-')) return path.resolve(argv[i]);
  }
  if (env.SKETCHUP_MCP_UPSTREAM && env.SKETCHUP_MCP_UPSTREAM.trim()) {
    return path.resolve(env.SKETCHUP_MCP_UPSTREAM.trim());
  }
  return path.join(os.homedir(), '.local', 'share', 'sketchup-mcp', 'server', 'index.mjs');
}

export function parseSkpHeaderVersion(buf) {
  if (!buf || buf.length < 32) return null;
  const text = buf.subarray(0, Math.min(buf.length, 256)).toString('utf16le');
  if (!text.includes('SketchUp Model')) return null;
  const m = text.match(/\{([0-9]+\.[0-9]+(?:\.[0-9]+)?)\}/);
  return m ? m[1] : null;
}

async function readSkpHeaderVersion(filePath) {
  try {
    const fh = await fs.open(filePath, 'r');
    try {
      const buf = Buffer.alloc(256);
      const { bytesRead } = await fh.read(buf, 0, 256, 0);
      return parseSkpHeaderVersion(buf.subarray(0, bytesRead));
    } finally {
      await fh.close();
    }
  } catch {
    return null;
  }
}

async function fileExists(p) {
  try {
    await fs.access(p);
    return true;
  } catch {
    return false;
  }
}

async function findSketchUpApp(explicitPath) {
  if (explicitPath && await fileExists(explicitPath)) return explicitPath;
  if (process.platform !== 'darwin') return null;
  try {
    const entries = await fs.readdir('/Applications', { withFileTypes: true });
    const versions = entries
      .filter((e) => e.isDirectory() && /^SketchUp \d{4}$/.test(e.name))
      .map((e) => ({ year: Number(e.name.slice(9)), dir: path.join('/Applications', e.name) }))
      .sort((a, b) => b.year - a.year);
    for (const v of versions) {
      const app = path.join(v.dir, 'SketchUp.app');
      if (await fileExists(app)) return app;
    }
  } catch {
    // ignore
  }
  return null;
}

function parseJsonish(v) {
  if (typeof v !== 'string') return v;
  const s = v.trim();
  if ((s.startsWith('[') && s.endsWith(']')) || (s.startsWith('{') && s.endsWith('}'))) {
    try { return JSON.parse(s); } catch { return v; }
  }
  return v;
}

function normalizeArgs(args) {
  if (!args || typeof args !== 'object') return {};
  const out = {};
  for (const [k, v] of Object.entries(args)) {
    out[k] = parseJsonish(v);
  }
  return out;
}

function parseRubyJsonResult(toolResult) {
  const blocks = Array.isArray(toolResult?.content) ? toolResult.content : [];
  const rawText = blocks.filter((b) => b.type === 'text').map((b) => b.text).join('\n');
  if (toolResult?.isError) {
    throw new Error(rawText || 'SketchUp run_ruby failed');
  }
  let parsed = null;
  try {
    parsed = JSON.parse(rawText);
  } catch {
    // rawText might already contain sentinel directly
  }
  const stdout = typeof parsed?.stdout === 'string' ? parsed.stdout : rawText;
  const idx = stdout.lastIndexOf(JSON_SENTINEL);
  if (idx < 0) {
    throw new Error(`Unexpected SketchUp Ruby response (missing JSON payload): ${rawText.slice(0, 300)}`);
  }
  const line = stdout.slice(idx + JSON_SENTINEL.length).split(/\r?\n/, 1)[0];
  return JSON.parse(line);
}

const READ = { readOnlyHint: true, openWorldHint: false };
const EDIT = { readOnlyHint: false, destructiveHint: false, openWorldHint: false };
const EDIT_IDEMPOTENT = { ...EDIT, idempotentHint: true };
const DESTRUCTIVE = { readOnlyHint: false, destructiveHint: true, openWorldHint: false };

export const EXTRA_TOOLS = [
  {
    name: 'ensure_sketchup',
    description: 'Check if SketchUp + SU MCP Bridge is online; if not, launch SketchUp on macOS (optionally opening a .skp file directly to bypass the Welcome screen) and wait until the bridge responds.',
    annotations: EDIT_IDEMPOTENT,
    inputSchema: {
      type: 'object',
      properties: {
        path: { type: 'string', description: 'Optional absolute .skp path to open when launching SketchUp' },
        wait_sec: { type: 'integer', minimum: 2, maximum: 120, default: 25, description: 'Max seconds to wait for bridge readiness' },
        app_path: { type: 'string', description: 'Optional path to SketchUp.app (auto-detects latest installed version)' },
      },
    },
  },
  {
    name: 'get_hierarchy',
    description: 'Read-only tree of groups and components (does not dirty model or Undo stack). Use this instead of run_ruby to inspect model structure, floors, or sub-assemblies.',
    annotations: READ,
    inputSchema: {
      type: 'object',
      properties: {
        parent_id: { type: 'integer', description: 'Optional group/component id to inspect inside; omit for top level' },
        max_depth: { type: 'integer', minimum: 1, maximum: 8, default: 2 },
        max_nodes: { type: 'integer', minimum: 1, maximum: 500, default: 200 },
        include_hidden: { type: 'boolean', default: true },
        include_bounds: { type: 'boolean', default: true },
      },
    },
  },
  {
    name: 'find_entities',
    description: 'Read-only recursive search for entities by name, tag, definition, type, hidden state, or 3D bounding box (mm). NFC-normalized for macOS Chinese/accented names.',
    annotations: READ,
    inputSchema: {
      type: 'object',
      properties: {
        name: { type: 'string', description: 'Case-insensitive regex/substring match on entity name' },
        tag: { type: 'string', description: 'Case-insensitive regex/substring match on tag name' },
        definition: { type: 'string', description: 'Case-insensitive regex/substring match on component definition name' },
        type: { type: 'string', enum: ['Group', 'ComponentInstance', 'Face', 'Edge', 'SectionPlane'] },
        hidden: { type: 'boolean' },
        within_bounds_mm: {
          type: 'array', items: { type: 'number' }, minItems: 6, maxItems: 6,
          description: '[min_x, min_y, min_z, max_x, max_y, max_z] in mm',
        },
        max_depth: { type: 'integer', minimum: 1, maximum: 16, default: 4 },
        limit: { type: 'integer', minimum: 1, maximum: 300, default: 100 },
      },
    },
  },
  {
    name: 'inspect_entity',
    description: 'Read-only deep inspection of one entity by id: bounds (local/world mm), origin, scale, manifold/solid volume, child summary, and inner face material coverage (reveals why group materials may be masked by painted faces).',
    annotations: READ,
    inputSchema: {
      type: 'object',
      required: ['entity_id'],
      properties: {
        entity_id: { type: 'integer' },
        children_limit: { type: 'integer', minimum: 0, maximum: 200, default: 50 },
        include_attributes: { type: 'boolean', default: false },
      },
    },
  },
  {
    name: 'list_scenes',
    description: 'Read-only list of SketchUp scenes (pages) with active flag, camera parameters, saved property flags, and hidden tag count. Supports regex filter for large multi-scene architectural models.',
    annotations: READ,
    inputSchema: {
      type: 'object',
      properties: {
        filter: { type: 'string', description: 'Optional case-insensitive regex/substring filter on scene name' },
        include_camera: { type: 'boolean', default: true },
        include_hidden_tags: { type: 'boolean', default: false },
        limit: { type: 'integer', minimum: 1, maximum: 500, default: 200 },
      },
    },
  },
  {
    name: 'manage_scene',
    description: 'Activate (instant, without animation or Undo pollution), create, update, or delete a named SketchUp scene.',
    annotations: DESTRUCTIVE,
    inputSchema: {
      type: 'object',
      required: ['action', 'name'],
      properties: {
        action: { type: 'string', enum: ['activate', 'create', 'update', 'delete'] },
        name: { type: 'string' },
        description: { type: 'string' },
        flags: {
          type: 'object',
          properties: {
            camera: { type: 'boolean' },
            hidden_layers: { type: 'boolean' },
            hidden_objects: { type: 'boolean' },
            shadow_info: { type: 'boolean' },
            style: { type: 'boolean' },
            section_planes: { type: 'boolean' },
            axes: { type: 'boolean' },
          },
        },
      },
    },
  },
  {
    name: 'set_camera',
    description: 'Set an exact camera (eye/target/up/fov/perspective in mm) OR tightly frame specific entities (zoom_to_ids + direction) without dirtying the Undo stack.',
    annotations: EDIT_IDEMPOTENT,
    inputSchema: {
      type: 'object',
      properties: {
        eye: { type: 'array', items: { type: 'number' }, minItems: 3, maxItems: 3, description: '[x,y,z] mm' },
        target: { type: 'array', items: { type: 'number' }, minItems: 3, maxItems: 3, description: '[x,y,z] mm' },
        up: { type: 'array', items: { type: 'number' }, minItems: 3, maxItems: 3 },
        perspective: { type: 'boolean' },
        fov: { type: 'number', minimum: 1, maximum: 120 },
        height_mm: { type: 'number', exclusiveMinimum: 0 },
        zoom_to_ids: { type: 'array', items: { type: 'integer' }, minItems: 1, description: 'Frame these entities tightly instead of eye/target' },
        direction: {
          description: 'Direction name (iso, iso_sw, iso_se, iso_ne, iso_nw, top, front, back, left, right) or [dx,dy,dz] vector',
          oneOf: [{ type: 'string' }, { type: 'array', items: { type: 'number' }, minItems: 3, maxItems: 3 }],
        },
        margin: { type: 'number', minimum: 1.0, maximum: 5.0, default: 1.25 },
      },
    },
  },
  {
    name: 'set_visibility',
    description: 'Show, hide, or solo tags (NFC-safe) and/or hide/show specific entity ids in one Undo step.',
    annotations: EDIT_IDEMPOTENT,
    inputSchema: {
      type: 'object',
      properties: {
        show_tags: { type: 'array', items: { type: 'string' } },
        hide_tags: { type: 'array', items: { type: 'string' } },
        solo_tags: { type: 'array', items: { type: 'string' }, description: 'Show only these tags (+ Untagged) and hide all others' },
        show_ids: { type: 'array', items: { type: 'integer' } },
        hide_ids: { type: 'array', items: { type: 'integer' } },
        unhide_all: { type: 'boolean', default: false },
      },
    },
  },
  {
    name: 'set_shadow_info',
    description: 'Read (when called with no params) or configure SketchUp ShadowInfo (latitude, longitude, north_angle, tz_offset, local solar time_iso, display) and return exact sun elevation & azimuth angles.',
    annotations: EDIT_IDEMPOTENT,
    inputSchema: {
      type: 'object',
      properties: {
        display: { type: 'boolean' },
        latitude: { type: 'number', minimum: -90, maximum: 90 },
        longitude: { type: 'number', minimum: -180, maximum: 180 },
        north_angle: { type: 'number' },
        display_north: { type: 'boolean' },
        tz_offset: { type: 'number', minimum: -12, maximum: 14 },
        time_iso: { type: 'string', description: 'Local solar clock time YYYY-MM-DDTHH:MM(:SS), e.g. 2026-06-21T09:00:00' },
        daylight_savings: { type: 'boolean' },
        dark: { type: 'integer', minimum: 0, maximum: 100 },
        light: { type: 'integer', minimum: 0, maximum: 100 },
        use_sun_for_all_shading: { type: 'boolean' },
      },
    },
  },
  {
    name: 'capture_views',
    description: 'Batch-capture 1 to 8 views (existing scene names, standard views, custom cameras, entity close-ups, per-view tag solos, or sunlight time steps) in ONE call, returning compressed JPEG (default) or PNG images while restoring the user camera, scene, tags, and shadows afterwards.',
    annotations: READ,
    inputSchema: {
      type: 'object',
      required: ['views'],
      properties: {
        views: {
          type: 'array',
          minItems: 1,
          maxItems: 8,
          description: 'Each item is a scene/standard view string (e.g. "iso", "top", "一层平面") or an object {label, scene, view, eye, target, fov, perspective, entity_ids, direction, show_tags, hide_tags, solo_tags, shadow_time_iso, display_shadows}.',
          items: { oneOf: [{ type: 'string' }, { type: 'object' }] },
        },
        format: { type: 'string', enum: ['jpeg', 'png'], default: 'jpeg' },
        max_size: { type: 'integer', minimum: 128, maximum: 4096, default: 960 },
        quality: { type: 'number', minimum: 0.3, maximum: 1.0, default: 0.85 },
        transparent: { type: 'boolean', default: false, description: 'Transparent background (PNG only)' },
        output_dir: { type: 'string', description: 'Optional absolute directory to also save exported images on disk' },
      },
    },
  },
  {
    name: 'edit_material',
    description: 'Create or update a material with color, alpha transparency, image texture path & physical size (mm), and apply to entities with optional inner-face material clearing so group materials are never masked.',
    annotations: EDIT_IDEMPOTENT,
    inputSchema: {
      type: 'object',
      required: ['material'],
      properties: {
        material: { type: 'string' },
        color: { description: '#RRGGBB, color name, or [r,g,b]', oneOf: [{ type: 'string' }, { type: 'array', items: { type: 'integer' }, minItems: 3, maxItems: 3 }] },
        alpha: { type: 'number', minimum: 0, maximum: 1 },
        texture_path: { type: 'string', description: 'Absolute path to texture image file' },
        texture_width_mm: { type: 'number', exclusiveMinimum: 0 },
        texture_height_mm: { type: 'number', exclusiveMinimum: 0 },
        entity_ids: { type: 'array', items: { type: 'integer' } },
        back_too: { type: 'boolean', default: false },
        clear_inner_face_materials: { type: 'boolean', default: false, description: 'Clear per-face materials inside target groups/components' },
        update_existing: { type: 'boolean', default: true },
      },
    },
  },
  {
    name: 'fix_geometry',
    description: 'High-frequency geometry operations in one Undo step: orient_faces (fixes inside-out solids and mixed face orientations reported by check_model), copy (linear/radial array or mirror), explode, or import_file (non-interactive DWG/DXF/OBJ/SKP import with auto-grouping, tagging, locking, and large-coordinate check).',
    annotations: DESTRUCTIVE,
    inputSchema: {
      type: 'object',
      required: ['action'],
      properties: {
        action: { type: 'string', enum: ['orient_faces', 'copy', 'explode', 'import_file'] },
        entity_ids: { type: 'array', items: { type: 'integer' } },
        count: { type: 'integer', minimum: 1, maximum: 100, default: 1 },
        translate: { type: 'array', items: { type: 'number' }, minItems: 2, maxItems: 3 },
        rotate_deg: { type: 'number' },
        axis: { type: 'array', items: { type: 'number' }, minItems: 3, maxItems: 3 },
        pivot: { type: 'array', items: { type: 'number' }, minItems: 2, maxItems: 3 },
        mirror_axis: { type: 'string', enum: ['x', 'y', 'z'] },
        path: { type: 'string', description: 'Absolute file path for import_file' },
        group_name: { type: 'string' },
        tag: { type: 'string' },
        lock: { type: 'boolean', default: true },
        show_summary: { type: 'boolean', default: false },
      },
    },
  },
];

const EXTRA_INSTRUCTIONS = [
  '',
  'Enhanced SketchUp MCP tools (agent-creator-mac):',
  '- Prefer get_hierarchy, find_entities, inspect_entity, list_scenes, manage_scene, set_camera, set_visibility, set_shadow_info, capture_views, edit_material, and fix_geometry over hand-writing run_ruby.',
  '- When calling run_ruby for read-only inspection, ALWAYS pass undo_step=false so the model is not dirtied.',
  '- Use capture_views (JPEG default) for multi-angle or sunlight-sequence verification in a single call.',
  '- Keep existing tag/group schemes on architectural or revision models instead of forcing interior BOQ codes (FL/WL/SK).',
  '- save_model supports optional version (e.g. "2021", "2020", "2018") and creates parent folders automatically.',
  '- export_for_render defaults blender_script=false and writes <name>_sun.json for automatic Blender sky sync.',
].join('\n');

function decorateStockTools(tools) {
  const out = tools.map((t) => {
    if (t.name === 'save_model' && t.inputSchema?.properties) {
      return {
        ...t,
        description: `${t.description} Enhanced: auto-creates parent folder, verifies written size/header, and supports optional SketchUp format version (e.g. "2021", "2020", "2018").`,
        inputSchema: {
          ...t.inputSchema,
          properties: {
            ...t.inputSchema.properties,
            version: { type: 'string', description: 'Optional SKP format version (e.g. "current", "2021", "2020", "2018", "2017", "8")' },
          },
        },
      };
    }
    if (t.name === 'screenshot' && t.inputSchema?.properties) {
      return {
        ...t,
        description: `${t.description} Enhanced: supports format="jpeg" (smaller/faster preview) and quality.`,
        inputSchema: {
          ...t.inputSchema,
          properties: {
            ...t.inputSchema.properties,
            format: { type: 'string', enum: ['png', 'jpeg'], default: 'png' },
            quality: { type: 'number', minimum: 0.3, maximum: 1.0, default: 0.85 },
          },
        },
      };
    }
    if (t.name === 'export_for_render' && t.inputSchema?.properties) {
      return {
        ...t,
        description: `${t.description} Enhanced: defaults blender_script=false (use scripts/blender_render.py), writes <name>_sun.json for sun/shadow sync (export_sun=true), and supports doublesided_faces=true to preserve reversed faces.`,
        inputSchema: {
          ...t.inputSchema,
          properties: {
            ...t.inputSchema.properties,
            blender_script: { ...(t.inputSchema.properties.blender_script || { type: 'boolean' }), default: false },
            export_sun: { type: 'boolean', default: true, description: 'Write <name>_sun.json with SketchUp ShadowInfo & solar elevation/azimuth' },
            doublesided_faces: { type: 'boolean', default: false, description: 'Export both front and back faces to prevent dark/missing reversed faces in Blender' },
          },
        },
      };
    }
    return t;
  });

  const existing = new Set(out.map((t) => t.name));
  const hasRunRuby = existing.has('run_ruby');
  for (const extra of EXTRA_TOOLS) {
    if (existing.has(extra.name)) continue;
    // ensure_sketchup only uses ping; other extra tools rely on run_ruby
    if (extra.name !== 'ensure_sketchup' && !hasRunRuby) continue;
    out.push(extra);
  }
  return out;
}

export function createProxy({
  upstreamPath,
  nodePath = process.execPath,
  env = process.env,
  input = process.stdin,
  output = process.stdout,
  stderr = process.stderr,
  enhanced = env.SKETCHUP_MCP_ENHANCED !== '0',
}) {
  const child = spawn(nodePath, [upstreamPath], {
    stdio: ['pipe', 'pipe', 'pipe'],
    env,
  });

  child.stderr.on('data', (chunk) => stderr.write(chunk));

  let nextSynthId = 1;
  const pending = new Map();

  function sendToClient(msg) {
    output.write(`${JSON.stringify(msg)}\n`);
  }

  function callUpstream(method, params) {
    const id = `su_enh_${nextSynthId++}`;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, ...(params !== undefined ? { params } : {}) })}\n`);
    });
  }

  function notifyUpstream(method, params) {
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method, ...(params !== undefined ? { params } : {}) })}\n`);
  }

  async function runRubyJson(code, undoStep = false) {
    const res = await callUpstream('tools/call', {
      name: 'run_ruby',
      arguments: { code, undo_step: undoStep },
    });
    return parseRubyJsonResult(res);
  }

  function okText(data) {
    return { content: [{ type: 'text', text: JSON.stringify(data) }] };
  }

  function errText(msg) {
    return { isError: true, content: [{ type: 'text', text: String(msg) }] };
  }

  async function handleCaptureViews(args) {
    const keepDir = args.output_dir ? path.resolve(args.output_dir) : null;
    const tempDir = keepDir ? null : await fs.mkdtemp(path.join(os.tmpdir(), 'sketchup_mcp_views_'));
    const workDir = keepDir || tempDir;
    try {
      const data = await runRubyJson(buildCaptureViews({ ...args, output_dir: workDir }), false);
      const content = [];
      const metaCaptures = [];
      for (const cap of data.captures || []) {
        const bytes = await fs.readFile(cap.path);
        const mimeType = cap.format === 'png' ? 'image/png' : 'image/jpeg';
        content.push({ type: 'image', data: bytes.toString('base64'), mimeType });
        metaCaptures.push({
          label: cap.label,
          width: cap.width,
          height: cap.height,
          size_bytes: cap.size_bytes,
          format: cap.format,
          ...(keepDir ? { path: cap.path } : {}),
        });
      }
      content.push({
        type: 'text',
        text: JSON.stringify({ count: metaCaptures.length, restored: data.restored === true, captures: metaCaptures }),
      });
      return { content };
    } finally {
      if (tempDir) await fs.rm(tempDir, { recursive: true, force: true }).catch(() => {});
    }
  }

  async function handleToolCall(name, rawArgs = {}) {
    const args = normalizeArgs(rawArgs);
    try {
      if (name === 'ping') {
        const res = await callUpstream('tools/call', { name: 'ping', arguments: args });
        const raw = res?.content?.find((b) => b.type === 'text')?.text || '';
        if (res?.isError && /undefined method [`']title['`].*nil/i.test(raw)) {
          return okText({
            connected: true,
            model: null,
            welcome_screen: true,
            enhanced_wrapper: WRAPPER_VERSION,
            note: 'SketchUp bridge is running on the Welcome screen with no active model. Call open_model or new_model first.',
          });
        }
        if (!res?.isError) {
          try {
            const parsed = JSON.parse(raw);
            return okText({ ...parsed, enhanced_wrapper: WRAPPER_VERSION });
          } catch {
            return res;
          }
        }
        return res;
      }

      if (name === 'ensure_sketchup') {
        const first = await handleToolCall('ping', {});
        const firstText = first?.content?.find((b) => b.type === 'text')?.text || '';
        if (!first?.isError) {
          let parsed = null;
          try { parsed = JSON.parse(firstText); } catch { /* ignore */ }
          if (args.path && (!parsed?.model || parsed?.welcome_screen)) {
            await callUpstream('tools/call', { name: 'open_model', arguments: { path: args.path } });
            const info = await callUpstream('tools/call', { name: 'model_info', arguments: {} });
            return okText({ launched: false, opened: args.path, status: parsed, model_info: JSON.parse(info?.content?.[0]?.text || 'null') });
          }
          return okText({ launched: false, already_running: true, status: parsed || firstText });
        }
        if (process.platform !== 'darwin') {
          return errText('ensure_sketchup auto-launch is only supported on macOS; please open SketchUp manually.');
        }
        const app = await findSketchUpApp(args.app_path);
        if (!app) return errText('Could not locate SketchUp.app under /Applications/SketchUp YYYY.');
        const openArgs = ['-a', app];
        if (args.path) openArgs.push(args.path);
        await execFileAsync('open', openArgs);
        const deadline = Date.now() + Math.min(120, Math.max(2, Number(args.wait_sec ?? 25))) * 1000;
        while (Date.now() < deadline) {
          await new Promise((r) => setTimeout(r, 1000));
          const probe = await handleToolCall('ping', {});
          if (!probe?.isError) {
            const t = probe?.content?.find((b) => b.type === 'text')?.text || '{}';
            let status = t;
            try { status = JSON.parse(t); } catch { /* ignore */ }
            return okText({ launched: true, app, opened: args.path || null, status });
          }
        }
        return errText(`Launched ${app}, but SU MCP Bridge did not respond within ${args.wait_sec ?? 25}s. Check Extensions > SU MCP Bridge > Status (or dismiss the Welcome screen).`);
      }

      if (name === 'get_hierarchy') return okText(await runRubyJson(buildGetHierarchy(args), false));
      if (name === 'find_entities') return okText(await runRubyJson(buildFindEntities(args), false));
      if (name === 'inspect_entity') return okText(await runRubyJson(buildInspectEntity(args), false));
      if (name === 'list_scenes') return okText(await runRubyJson(buildListScenes(args), false));
      if (name === 'manage_scene') {
        const isReadOnly = args.action === 'activate';
        return okText(await runRubyJson(buildManageScene(args), !isReadOnly));
      }
      if (name === 'set_camera') return okText(await runRubyJson(buildSetCamera(args), false));
      if (name === 'set_visibility') return okText(await runRubyJson(buildSetVisibility(args), true));
      if (name === 'set_shadow_info') {
        const hasWriteKeys = Object.keys(args || {}).some((k) => args[k] !== undefined && args[k] !== null);
        return okText(await runRubyJson(buildSetShadowInfo(args), hasWriteKeys));
      }
      if (name === 'capture_views') return await handleCaptureViews(args);
      if (name === 'edit_material') return okText(await runRubyJson(buildEditMaterial(args), true));
      if (name === 'fix_geometry') return okText(await runRubyJson(buildFixGeometry(args), true));

      if (name === 'save_model') {
        const target = args.path ? path.resolve(args.path) : '';
        if (target && !args.overwrite && await fileExists(target)) {
          return errText(`${target} already exists: ask the user before replacing it (overwrite=true), or choose another file name.`);
        }
        if (target) await fs.mkdir(path.dirname(target), { recursive: true });
        if (args.version && args.version !== 'current') {
          const res = await runRubyJson(buildSaveModelVersioned({ path: target, version: args.version }), false);
          const headerVer = await readSkpHeaderVersion(res.path);
          return okText({ ...res, skp_header_version: headerVer });
        }
        const upstreamRes = await callUpstream('tools/call', {
          name: 'save_model',
          arguments: { ...(args.path ? { path: target } : {}), ...(args.overwrite !== undefined ? { overwrite: args.overwrite } : {}) },
        });
        if (upstreamRes?.isError) return upstreamRes;
        const txt = upstreamRes?.content?.find((b) => b.type === 'text')?.text || '{}';
        try {
          const parsed = JSON.parse(txt);
          const savedPath = parsed.path || target;
          if (!parsed.ok || !savedPath || !(await fileExists(savedPath))) {
            return errText(`SketchUp save_model failed (${txt}).`);
          }
          const st = await fs.stat(savedPath);
          const headerVer = await readSkpHeaderVersion(savedPath);
          return okText({ ...parsed, path: savedPath, size_bytes: st.size, skp_header_version: headerVer });
        } catch {
          return upstreamRes;
        }
      }

      if (name === 'screenshot' && String(args.format || 'png').toLowerCase() === 'jpeg') {
        const maxSize = args.width && args.height ? Math.max(args.width, args.height) : (args.width || args.height || args.max_size || 1024);
        return await handleCaptureViews({
          views: [args.view || 'current'],
          format: 'jpeg',
          max_size: maxSize,
          quality: args.quality ?? 0.85,
        });
      }

      if (name === 'undo') {
        try {
          return okText(await runRubyJson(buildSyncUndo(), false));
        } catch {
          return await callUpstream('tools/call', { name: 'undo', arguments: args });
        }
      }

      if (name === 'export_for_render') {
        const { export_sun = true, doublesided_faces = false, blender_script = false, ...rest } = args;
        const res = await callUpstream('tools/call', {
          name: 'export_for_render',
          arguments: { ...rest, blender_script },
        });
        if (res?.isError) return res;
        const txt = res?.content?.find((b) => b.type === 'text')?.text || '{}';
        let parsed;
        try {
          parsed = JSON.parse(txt);
        } catch {
          return res;
        }
        if (doublesided_faces && parsed?.files?.obj) {
          const ds = await runRubyJson(buildExportObjWithOptions({ path: parsed.files.obj, doublesided_faces: true }), false);
          parsed.doublesided_faces = ds.doublesided_faces === true;
          parsed.faces_given_inherited_material = ds.faces_given_inherited_material;
        }
        if (export_sun && parsed?.files?.obj) {
          try {
            const sun = await runRubyJson(buildReadShadowSun(), false);
            const sunPath = parsed.files.obj.replace(/\.obj$/i, '_sun.json');
            await fs.writeFile(sunPath, JSON.stringify(sun, null, 2), 'utf8');
            parsed.files.sun = sunPath;
            parsed.sun = {
              display: sun.display,
              sun_elevation_deg: sun.sun_elevation_deg,
              sun_azimuth_deg: sun.sun_azimuth_deg,
              time_local_iso: sun.time_local_iso,
            };
          } catch (e) {
            parsed.notes = [...(parsed.notes || []), `Sun metadata not exported: ${e.message}`];
          }
        }
        return okText(parsed);
      }

      return await callUpstream('tools/call', { name, arguments: args });
    } catch (e) {
      return errText(e?.message || String(e));
    }
  }

  // Upstream stdout -> resolve pending internal calls or forward server-initiated messages
  const childRl = readline.createInterface({ input: child.stdout, crlfDelay: Infinity });
  childRl.on('line', (line) => {
    if (!line.trim()) return;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    if (msg.id !== undefined && pending.has(msg.id)) {
      const waiter = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) waiter.reject(Object.assign(new Error(msg.error.message || 'Upstream MCP error'), { rpcError: msg.error }));
      else waiter.resolve(msg.result);
    } else {
      sendToClient(msg);
    }
  });

  // Client stdin -> handle or forward to upstream
  const clientRl = readline.createInterface({ input, crlfDelay: Infinity });
  clientRl.on('line', async (line) => {
    if (!line.trim()) return;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    // Notifications (no id) -> forward verbatim
    if (msg.id === undefined) {
      notifyUpstream(msg.method, msg.params);
      return;
    }
    try {
      if (!enhanced) {
        const result = await callUpstream(msg.method, msg.params);
        sendToClient({ jsonrpc: '2.0', id: msg.id, result });
        return;
      }
      if (msg.method === 'initialize') {
        const result = await callUpstream('initialize', msg.params);
        const merged = {
          ...result,
          instructions: typeof result?.instructions === 'string'
            ? result.instructions + EXTRA_INSTRUCTIONS
            : EXTRA_INSTRUCTIONS.trim(),
        };
        sendToClient({ jsonrpc: '2.0', id: msg.id, result: merged });
      } else if (msg.method === 'tools/list') {
        const result = await callUpstream('tools/list', msg.params);
        const tools = Array.isArray(result?.tools) ? decorateStockTools(result.tools) : [];
        sendToClient({ jsonrpc: '2.0', id: msg.id, result: { ...result, tools } });
      } else if (msg.method === 'tools/call') {
        const result = await handleToolCall(msg.params?.name, msg.params?.arguments || {});
        sendToClient({ jsonrpc: '2.0', id: msg.id, result });
      } else {
        const result = await callUpstream(msg.method, msg.params);
        sendToClient({ jsonrpc: '2.0', id: msg.id, result });
      }
    } catch (e) {
      const rpcErr = e?.rpcError || { code: -32603, message: e?.message || String(e) };
      sendToClient({ jsonrpc: '2.0', id: msg.id, error: rpcErr });
    }
  });

  clientRl.on('close', () => {
    child.stdin.end();
  });

  child.on('exit', (code, signal) => {
    for (const [, waiter] of pending) {
      waiter.reject(new Error(`Upstream sketchup-mcp exited (${signal || code})`));
    }
    pending.clear();
    if (input === process.stdin) {
      process.exit(code ?? (signal ? 1 : 0));
    }
  });

  return { child };
}

function isEntrypoint() {
  if (!process.argv[1]) return false;
  try {
    return realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url));
  }
}

if (isEntrypoint()) {
  const upstreamPath = resolveUpstreamPath();
  if (!(await fileExists(upstreamPath))) {
    process.stderr.write(`[sketchup-mcp-enhanced] Upstream server not found: ${upstreamPath}\n`);
    process.stderr.write('Install 2ez4gcx/sketchup-mcp or set SKETCHUP_MCP_UPSTREAM=/abs/path/to/server/index.mjs\n');
    process.exit(1);
  }
  const proxy = createProxy({ upstreamPath });
  for (const sig of ['SIGINT', 'SIGTERM']) {
    process.on(sig, () => {
      proxy.child.kill(sig);
    });
  }
}
