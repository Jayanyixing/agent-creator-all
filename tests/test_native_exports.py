"""Offline fixtures only. Do not use an installed SketchUp, Node, or a user's home directory."""
from __future__ import annotations

import http.client
import json
import os
from pathlib import Path
import socketserver
import sys
import tempfile
import threading
import time
import unittest
import uuid
import zipfile
from urllib.parse import urlsplit

from rust_checks import CARGO, build_binary
from test_sketchup_mcp import _McpSession

ASSETS = Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/mcp/sketchup/assets"


def _reply(cmd, params, home):
    folder = Path(params["folder"]).resolve()
    if home not in folder.parents:
        raise ValueError("mock export outside test root")
    folder.mkdir(exist_ok=True, parents=True)
    cameras = [dict(name="Hall", eye=[1500, 2500, 1650], target=[0, 0, 1100], fov=40, perspective=True),
               dict(name="Plan", eye=[0, 0, 1270000], target=[0, 0, 0], height_mm=2000, perspective=False)]
    lights = [dict(name="Lamp", tag="LT-01", center=[400, 600, 2200], bottom=2150, plan_size=[600, 80], yaw=90)]
    common = dict(folder=str(folder), cameras=cameras, lights=lights, missing_scenes=["Missing"])
    if cmd == "export_for_render":
        stem = params.get("name", "House")
        if stem in (".", "..") or "/" in stem or "\\" in stem:
            raise ValueError("invalid stem reached the mock")
        if stem == "WrongReceipt":
            stem = "OtherName"
        obj = folder / (stem + ".obj")
        mtl = folder / (stem + ".mtl")
        obj.write_text(f"mtllib {mtl.name}\nv 0 0 0\nv 1 0 0\nv 0 0 -1\nusemtl Clay\nf 1 2 3\n")
        mtl.write_text("newmtl Clay\nKd 0.7 0.5 0.4\n")
        (folder / stem).mkdir(exist_ok=True)
        (folder / stem / "clay.jpg").write_bytes(b"fixture texture")
        return dict(common, name=stem, units="m", up_axis="Y", obj=str(obj), mtl=str(mtl),
                    faces_given_inherited_material=3)
    if cmd != "export_web_walk":
        raise ValueError("unexpected bridge command: " + cmd)
    model = folder / "model"
    (model / "tex").mkdir(parents=True, exist_ok=True)
    (model / "scene.bin").write_bytes(b"demo")
    (model / "scene.gltf").write_text('{"asset":{"version":"2.0"},"buffers":[{"uri":"scene.bin","byteLength":4}]}')
    return dict(common, title="House", gltf=str(model / "scene.gltf"), sun=[.5, -.125, .75], north_angle=14,
                rooms=[dict(name="Phòng khách", min=[1000, -1000, 0], max=[3000, 5000, 2400])],
                stats=dict(triangles_drawn=200001, draw_calls=301, largest_texture_px=4096,
                           texture_bytes=44 * 1048576, bin_bytes=4, min_m=[0, 0, -2], max_m=[1, 1, 2],
                           lightmap=dict(size=params["lightmap_size"]) if params.get("lightmap") else None),
                heavy_components=[dict(component="Chair", triangles=20000, placements=6)])


@unittest.skipUnless(CARGO, "requires Rust")
class NativeExportTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = build_binary("sketchup-mcp-rs")

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name).resolve()
        self.calls = []
        self.custom_handler = None
        self.blender = self.home / "fake blender"
        home, calls, test_case = self.home, self.calls, self

        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                req = json.loads(self.rfile.readline())
                calls.append((req["cmd"], req["params"]))
                try:
                    if test_case.custom_handler is not None:
                        result = test_case.custom_handler(req["cmd"], req["params"])
                    else:
                        result = _reply(req["cmd"], req["params"], home)
                    reply = dict(id=req["id"], ok=True, result=result)
                except Exception as exc:
                    reply = dict(id=req["id"], ok=False, error=str(exc))
                self.wfile.write((json.dumps(reply) + "\n").encode())

        server = socketserver.TCPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(server.server_close)
        port = server.server_address[1]
        self.assertNotEqual(port, 9876)
        thread = threading.Thread(target=server.serve_forever, args=(.02,), daemon=True)
        thread.start()
        self.addCleanup(thread.join, 1)
        self.addCleanup(server.shutdown)
        env = dict(HOME=str(home), TMPDIR=str(home), PATH="/usr/bin:/bin", SKETCHUP_MCP_HOST="127.0.0.1",
                   SKETCHUP_MCP_PORT=str(port), SKETCHUP_MCP_NATIVE_BRIDGE="1", SKETCHUP_MCP_TIMEOUT="5",
                   SKETCHUP_MCP_UPSTREAM=str(home / "missing.mjs"), SKETCHUP_MCP_NODE=str(home / "missing-node"),
                   SKETCHUP_MCP_BLENDER=str(self.blender))
        self.env = env
        self.start_session()

    def start_session(self, **overrides):
        self.mcp = _McpSession(self.binary, env=dict(self.env, **overrides), timeout=12)
        self.addCleanup(self.mcp.close)
        self.mcp.request({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
        self.request_id = 1

    def call(self, tool, *, error=False, **args):
        self.request_id += 1
        reply = self.mcp.request({"jsonrpc": "2.0", "id": self.request_id, "method": "tools/call",
                                  "params": {"name": tool, "arguments": args}})
        result = reply["result"]
        self.assertEqual(result.get("isError", False), error, reply)
        text = result["content"][0]["text"]
        return text if error else json.loads(text)

    def test_install_dry_run_update_unchanged(self):
        root = self.home / "Library/Application Support"
        plugins = root / "SketchUp 2026/SketchUp/Plugins"
        plugins.parents[1].mkdir(parents=True)
        (root / "SketchUp 20xx").mkdir()
        dry = self.call("install_sketchup_bridge", versions=["2026", "2023"], dry_run=True)
        self.assertEqual([r["status"] for r in dry["results"]], ["would_install", "skipped"])
        self.assertFalse(plugins.exists())
        reply = self.call("install_sketchup_bridge")
        self.assertEqual([r["status"] for r in reply["results"]], ["installed"])
        with zipfile.ZipFile(reply["rbz_path"]) as zf:
            for name in ("su_mcp.rb", "su_mcp/main.rb"):
                expected = (ASSETS / "bridge" / name).read_bytes()
                self.assertEqual((plugins / name).read_bytes(), expected)
                self.assertEqual(zf.read(name), expected)
            self.assertEqual(zf.read("su_mcp/LICENSE"), (ASSETS / "LICENSE").read_bytes())
        token = plugins / "su_mcp/token_test.txt"
        token.write_text("unchanged")
        self.assertEqual(self.call("install_sketchup_bridge")["results"][0]["status"], "unchanged")
        (plugins / "su_mcp.rb").write_text("old")
        self.assertEqual(self.call("install_sketchup_bridge", dry_run=True)["results"][0]["status"], "would_update")
        self.assertEqual(self.call("install_sketchup_bridge")["results"][0]["status"], "updated")
        self.assertEqual(token.read_text(), "unchanged")
        self.assertEqual(self.calls, [])

    def test_install_rejects_redirected_paths_and_links(self):
        root = self.home / "Library/Application Support"
        plugins = root / "SketchUp 2026/SketchUp/Plugins"
        outside = self.home / "unrelated"
        outside.mkdir()
        plugins.parent.mkdir(parents=True)
        plugins.symlink_to(outside, target_is_directory=True)
        self.assertEqual(self.call("install_sketchup_bridge")["results"][0]["status"], "error")
        self.assertEqual(list(outside.iterdir()), [])
        plugins.unlink()
        plugins.mkdir()
        original = outside / "original"
        original.write_text("keep")
        (plugins / "su_mcp.rb").symlink_to(original)
        self.assertEqual(self.call("install_sketchup_bridge")["results"][0]["status"], "error")
        self.assertEqual(original.read_text(), "keep")
        self.assertFalse((plugins / "su_mcp").exists())
        self.call("install_sketchup_bridge", versions=["../../"], error=True)
        self.assertEqual(self.calls, [])

    def test_whitespace_in_render_directory_must_not_select_a_neighbor(self):
        neighbor = self.home / "校核"
        neighbor.mkdir()
        prior = neighbor / "House.obj"
        prior.write_bytes(b"previous")
        for enhanced in ("0", "1"):
            with self.subTest(enhanced=enhanced):
                self.mcp.close()
                self.start_session(SKETCHUP_MCP_ENHANCED=enhanced)
                folder = self.home / "校核 "
                self.call("export_for_render", folder=str(folder), name="House",
                          overwrite=True, export_sun=False)
                self.assertEqual(prior.read_bytes(), b"previous")
                self.assertTrue((folder / "House.obj").is_file())

    def test_render_bundle_and_disabled_files(self):
        folder = self.home / "效果 图"
        args = dict(folder=str(folder), name="客厅", scenes=["Hall", "Missing"], current_view=True,
                    blender_script=True, export_sun=False)
        result = self.call("export_for_render", **args)
        self.assertEqual(result["cameras"], ["Hall", "Plan"])
        self.assertEqual(result["missing_scenes"], ["Missing"])
        self.assertEqual(result["lights"], 1)
        self.assertEqual(result["faces_given_inherited_material"], 3)
        cmd, raw = self.calls[0]
        self.assertEqual(cmd, "export_for_render")
        self.assertEqual(set(raw), {"folder", "name", "scenes", "current_view", "overwrite"})
        self.assertEqual(raw["scenes"], args["scenes"])
        for key, value in result["files"].items():
            self.assertEqual(Path(value).parent, folder, key)
            self.assertTrue(Path(value).is_file())
        self.assertEqual(json.loads(Path(result["files"]["lights"]).read_text())[0]["yaw"], 90)
        script = Path(result["files"]["blender_script"])
        self.assertNotIn(raw["folder"], script.read_text())
        compile(script.read_text(), str(script), "exec")
        self.call("export_for_render", error=True, **args)
        updated = self.call("export_for_render", overwrite=True, export_cameras=False, export_lights=False, **args)
        self.assertEqual(set(updated["files"]), {"obj", "mtl", "blender_script"})
        self.assertFalse(Path(result["files"]["cameras"]).exists())
        self.assertFalse(Path(result["files"]["lights"]).exists())
        self.assertNotIn("open(CAMERAS", script.read_text())
        self.assertNotIn("open(LIGHTS", script.read_text())
        compile(script.read_text(), str(script), "exec")

    def test_render_rejects_redirected_texture_directory(self):
        other = self.home / "artist"
        other.mkdir()
        texture = other / "clay.jpg"
        texture.write_bytes(b"original")
        for enhanced in ("0", "1"):
            self.mcp.close()
            self.start_session(SKETCHUP_MCP_ENHANCED=enhanced)
            folder = self.home / ("export" + enhanced)
            folder.mkdir()
            (folder / "Studio").symlink_to(other, target_is_directory=True)
            previous = folder / "Studio.obj"
            previous.write_bytes(b"old")
            message = self.call("export_for_render", error=True, folder=str(folder),
                                name="Studio", overwrite=True)
            self.assertIn("symlink", message)
            self.assertEqual(texture.read_bytes(), b"original")
            self.assertEqual(previous.read_bytes(), b"old")
            self.assertEqual(set(folder.iterdir()), {previous, folder / "Studio"})

    def test_failed_sun_read_does_not_reuse_previous_lighting(self):
        self.mcp.close()
        self.start_session(SKETCHUP_MCP_RUN_RUBY="0")
        folder = self.home / "lighting"
        folder.mkdir()
        args = dict(folder=str(folder), name="House", overwrite=True)
        previous = {"House.obj": b"old model", "House_sun.json": b'{"sun_elevation_deg": 45}'}
        for name, content in previous.items():
            (folder / name).write_bytes(content)
        message = self.call("export_for_render", error=True, export_sun=True, **args)
        self.assertIn("House_sun.json", message)
        self.assertIn("export_sun", message)
        self.assertEqual({p.name: p.read_bytes() for p in folder.iterdir()}, previous)
        result = self.call("export_for_render", export_sun=False, **args)
        self.assertFalse((folder / "House_sun.json").exists())
        self.assertNotIn("sun", result["files"])
        # A missing optional sun read is still only a warning in a clean directory.
        result = self.call("export_for_render", export_sun=True, **args)
        self.assertTrue(any("Sun metadata not exported" in note for note in result["notes"]))
        self.assertNotIn("sun", result["files"])

    def test_unenhanced_render_publishes_the_whole_bundle_or_nothing(self):
        self.mcp.close()
        self.start_session(SKETCHUP_MCP_ENHANCED="0")
        folder = self.home / "Render 目录"
        folder.mkdir()
        args = dict(folder=str(folder), name="Studio", blender_script=True)
        conflict = folder / "Studio_lights.json"
        conflict.write_bytes(b"original")
        self.call("export_for_render", error=True, **args)
        self.assertEqual(list(folder.iterdir()), [conflict])
        self.assertEqual(conflict.read_bytes(), b"original")
        self.assertNotEqual(self.calls[0][1]["folder"], str(folder))
        result = self.call("export_for_render", overwrite=True, **args)
        stage = Path(self.calls[-1][1]["folder"])
        self.assertFalse(stage.exists())
        self.assertEqual((folder / "Studio/clay.jpg").read_bytes(), b"fixture texture")
        self.assertEqual(json.loads(conflict.read_text())[0]["tag"], "LT-01")
        for path in result["files"].values():
            self.assertEqual(Path(path).parent, folder)
            self.assertTrue(Path(path).is_file())
        script = Path(result["files"]["blender_script"])
        self.assertEqual(result["run"], f'blender -b -P "{script}"')
        self.assertNotIn(str(stage), script.read_text())
        self.assertIn("os.path.abspath(__file__)", script.read_text())
        compile(script.read_text(), str(script), "exec")

    def test_render_name_and_absolute_directory_checked_before_dispatch(self):
        for enhanced in ("0", "1"):
            with self.subTest(enhanced=enhanced):
                self.mcp.close()
                self.start_session(SKETCHUP_MCP_ENHANCED=enhanced)
                self.calls.clear()
                destination = self.home / "result"
                for name in ("../escape", ".", "..", "bad\\name"):
                    self.call("export_for_render", error=True, name=name, folder=str(destination))
                relative = os.path.relpath(self.home / "relative")
                message = self.call("export_for_render", error=True, folder=relative)
                self.assertIn("absolute", message)
                self.assertFalse((self.home / "relative").exists())
                self.assertEqual(self.calls, [])
                message = self.call("export_for_render", error=True, name="WrongReceipt", folder=str(destination))
                self.assertIn("unexpected OBJ name", message)
                self.assertFalse(destination.exists())
                self.assertEqual([name for name, _ in self.calls], ["export_for_render"])

    def test_web_walk_rejects_linked_and_dangling_folder_before_bridge(self):
        original = self.home / "outside"
        original.mkdir()
        for i, target in enumerate((original, self.home / "missing")):
            link = self.home / f"linked{i}"
            link.symlink_to(target, target_is_directory=True)
            for suffix in ("", "/", "///", "/./"):
                with self.subTest(link=link, suffix=suffix):
                    self.call("export_web_walk", error=True, folder=str(link) + suffix, overwrite=True)
                    self.assertEqual(self.calls, [])
                    self.assertFalse(list(original.iterdir()))
                    self.assertFalse((self.home / "missing").exists())

    def test_viewer_coordinates_preview_and_conflicts(self):
        folder = self.home / "网页"
        args = dict(folder=str(folder), title='Hall <"&>', preview=True)
        out = self.call("export_web_walk", **args)
        self.assertEqual(self.calls, [("export_web_walk", dict(folder=str(folder), instancing=True,
                                                             current_view=False, overwrite=False))])
        self.assertEqual(out["language"], "vi")
        self.assertEqual(out["views"], ["Hall"])
        self.assertEqual(len(out["warnings"]), 6)
        self.assertIn("Hall &lt;&quot;&amp;&gt;", (folder / "index.html").read_text())
        for author in ("Khuong Doan", "three.js authors", "Garrett Johnson"):
            self.assertIn(author, (folder / "LICENSES.txt").read_text())
        cfg = json.loads((folder / "model/walk.json").read_text())
        self.assertEqual(uuid.UUID(cfg["export_id"]).version, 4)
        self.assertEqual(cfg["rooms"][0]["min"], [1, 0, -5])
        self.assertEqual(cfg["rooms"][0]["max"], [3, 2.4, 1])
        self.assertEqual(cfg["lights"][0]["pos"], [.4, 2.15, -.6])
        self.assertEqual(cfg["sun"]["dir"], [.5, .75, .125])
        self.assertEqual(cfg["stops"][0]["pos"], [1.5, 1.65, -2.5])
        url = urlsplit(out["preview_url"])
        self.assertEqual(url.hostname, "127.0.0.1")
        self.assertNotEqual(url.port, 9876)
        secret = self.home / "unrelated"
        secret.write_text("private")
        (folder / "alias").symlink_to(secret)

        def fetch(path, method="GET", headers=None):
            conn = http.client.HTTPConnection(url.hostname, url.port, timeout=3)
            try:
                conn.request(method, path, headers=headers or {})
                r = conn.getresponse()
                return r.status, r.getheader("Content-Type"), r.read()
            finally:
                conn.close()

        self.assertEqual(fetch("/?v=1")[2], (folder / "index.html").read_bytes())
        self.assertEqual(fetch("/model/scene.gltf", "HEAD"), (200, "model/gltf+json", b""))
        self.assertEqual(fetch("/missing")[0], 404)
        self.assertEqual(fetch("/alias")[0], 403)
        self.assertEqual(fetch("/%2e%2e/unrelated")[0], 403)
        self.assertEqual(fetch("/", "POST")[0], 403)
        self.assertEqual(fetch("/", headers={"Host": "wrong.test"})[0], 403)
        self.call("export_web_walk", error=True, **args)
        self.assertEqual(len(self.calls), 1)
        (folder / "model/lightmap.jpg").write_bytes(b"old")
        second = self.call("export_web_walk", overwrite=True, **args)
        self.assertFalse((folder / "model/lightmap.jpg").exists())
        self.assertEqual(second["preview_url"], out["preview_url"])
        self.assertNotEqual(json.loads((folder / "model/walk.json").read_text())["export_id"], cfg["export_id"])
        os.link(secret, folder / "model/tex/t00_link.png")
        self.call("export_web_walk", error=True, overwrite=True, **args)
        self.assertEqual(len(self.calls), 2)
        self.assertEqual(secret.read_text(), "private")
        self.mcp.close()
        with self.assertRaises(OSError):
            fetch("/")

    def test_lighting_modes_and_background_completion(self):
        folder = self.home / "walk"
        opts = dict(folder=str(folder), lightmap_size=1024, bake=True, bake_samples=4, bake_wait=4)
        out = self.call("export_web_walk", **opts)
        self.assertEqual(out["bake"]["state"], "blender_not_found")
        script = Path(out["bake"]["script"])
        body = script.read_text()
        self.assertIn("sc.compositing_node_group", body)
        self.assertNotIn("shutil.rmtree", body)
        compile(body, str(script), "exec")
        self.assertEqual(self.calls[0][1]["lightmap_size"], 1024)
        self.assertTrue(self.calls[0][1]["lightmap"])
        self.assertNotIn("bake", self.calls[0][1])
        self.blender.write_text(f"#!{sys.executable}\n" + """
import json, os, sys, time
from pathlib import Path
assert sys.argv[1:3] == ["-b", "-P"]
assert sys.argv[-3:] == ["--", "--samples", "4"]
mode = Path("mode").read_text()
if mode == "failed":
    print("fixture failed")
    sys.exit(7)
if mode == "wait":
    Path("started").write_text(str(os.getpid()))
    for _ in range(200):
        if Path("finish").exists():
            break
        time.sleep(.025)
    else:
        sys.exit(8)
Path("model/lightmap.jpg").write_bytes(b"map")
Path("model/lightmap.json").write_text(json.dumps({"samples": 4}))
print("WEBWALK_BAKE done")
""")
        self.blender.chmod(0o755)
        mode = folder / "mode"
        opts["overwrite"] = True
        mode.write_text("done")
        baked = self.call("export_web_walk", **opts)["bake"]
        self.assertEqual(baked["state"], "done", baked)
        self.assertEqual(baked["result"]["samples"], 4)
        mode.write_text("failed")
        failed = self.call("export_web_walk", **opts)["bake"]
        self.assertEqual(failed["state"], "failed")
        self.assertEqual(failed["exit_code"], 7)
        self.assertIn("fixture failed", failed["log_tail"])
        mode.write_text("wait")
        opts["bake_wait"] = 0
        self.assertEqual(self.call("export_web_walk", **opts)["bake"]["state"], "running")
        for _ in range(100):
            if (folder / "started").is_file() and (folder / "started").stat().st_size:
                break
            time.sleep(.025)
        first_pid = int((folder / "started").read_text())
        self.call("export_web_walk", folder=str(folder), overwrite=True)
        with self.assertRaises(ProcessLookupError):
            os.kill(first_pid, 0)  # Check that the superseded mock was reaped.
        self.assertEqual(self.call("export_web_walk", **opts)["bake"]["state"], "running")
        self.mcp.close()
        (folder / "finish").touch()
        for _ in range(100):
            if (folder / "model/lightmap.json").exists():
                break
            time.sleep(.025)
        self.assertTrue((folder / "model/lightmap.json").is_file())

    def test_missing_parent_and_trailing_slash_blocked_before_bridge_in_native_and_walk(self):
        # 1. export_png / export_file / unenhanced save_model must resolve missing/../
        #    and reject trailing '/' or '/.' BEFORE touching the bridge.
        existing_png = self.home / "existing.png"
        existing_png.write_bytes(b"KEEP_PNG")
        existing_obj = self.home / "existing.obj"
        existing_obj.write_bytes(b"KEEP_OBJ")
        existing_skp = self.home / "existing.skp"
        existing_skp.write_bytes(b"KEEP_SKP")
        sym_png = self.home / "sym.png"
        sym_png.symlink_to(existing_png)
        hard_png = self.home / "hard.png"
        os.link(existing_png, hard_png)
        dir_png = self.home / "dir.png"
        dir_png.mkdir()

        self.call("export_png", error=True, path=str(self.home / "m1" / ".." / "existing.png"), overwrite=False)
        self.call("export_file", error=True, path=str(self.home / "m2" / ".." / "existing.obj"), overwrite=False)
        self.call("export_png", error=True, path=str(self.home / "m3" / ".." / "sym.png"), overwrite=True)
        self.call("export_png", error=True, path=str(self.home / "m4" / ".." / "hard.png"), overwrite=True)
        self.call("export_png", error=True, path=str(self.home / "m5" / ".." / "dir.png"), overwrite=True)
        self.call("export_png", error=True, path=str(self.home / "new.png") + "/", overwrite=True)
        self.call("export_png", error=True, path=str(existing_png) + "/.", overwrite=True)

        # 2. export_web_walk must block missing/../existing_walk (overwrite=False) and missing/../sym_walk.
        walk_dir = self.home / "existing_walk"
        (walk_dir / "model").mkdir(parents=True)
        (walk_dir / "index.html").write_text("KEEP_HTML")
        (walk_dir / "model/scene.gltf").write_text("KEEP_GLTF")
        real_target = self.home / "real_target"
        real_target.mkdir()
        sym_walk = self.home / "sym_walk"
        sym_walk.symlink_to(real_target)

        self.call("export_web_walk", error=True, folder=str(self.home / "mw1" / ".." / "existing_walk"), overwrite=False)
        self.call("export_web_walk", error=True, folder=str(self.home / "mw2" / ".." / "sym_walk"), overwrite=False)
        self.call("export_web_walk", error=True, folder=str(self.home / "mw3" / ".." / "sym_walk") + "/", overwrite=True)

        # 3. Unenhanced mode save_model must also block missing/../keep.skp before bridge.
        self.start_session(SKETCHUP_MCP_ENHANCED="0")
        self.call("save_model", error=True, path=str(self.home / "ms1" / ".." / "existing.skp"), overwrite=False)

        self.assertEqual(self.calls, [], f"bridge should never be invoked on blocked paths: {self.calls}")
        for leak in ("m1", "m2", "m3", "m4", "m5", "mw1", "mw2", "mw3", "ms1"):
            self.assertFalse((self.home / leak).exists(), f"leaked dir {leak}")
        self.assertEqual(existing_png.read_bytes(), b"KEEP_PNG")
        self.assertEqual(existing_obj.read_bytes(), b"KEEP_OBJ")
        self.assertEqual(existing_skp.read_bytes(), b"KEEP_SKP")
        self.assertEqual((walk_dir / "model/scene.gltf").read_text(), "KEEP_GLTF")
        self.assertEqual(list(real_target.iterdir()), [])

    def test_r14_symlink_inplace_save_and_missing_parent_dir_normalization(self):
        import subprocess
        # 1. Calculations (interior_takeoff / plan_symbols) must reject trailing '/' and
        #    missing/../existing.csv BEFORE dispatching any RPC to the bridge.
        existing_csv = self.home / "existing.csv"
        existing_csv.write_text("tag,area\n", encoding="utf-8")
        self.call("interior_takeoff", error=True, csv_path=str(self.home / "new_takeoff.csv") + "/", overwrite=False)
        self.call("interior_takeoff", error=True, csv_path=str(self.home / "mc1" / ".." / "existing.csv"), overwrite=False)
        self.call("plan_symbols", error=True, json_path=str(self.home / "new_sym.json") + "/", overwrite=False)
        self.assertEqual(self.calls, [], f"calculations preflight must block before bridge: {self.calls}")
        self.assertFalse((self.home / "mc1").exists())
        self.assertEqual(existing_csv.read_text(encoding="utf-8"), "tag,area\n")

        # 2. In-place versioned save_model over a symlinked directory path must succeed
        #    when SketchUp's active_model.path uses the symlink spelling (e.g. /tmp vs /private/tmp).
        real_dir = self.home / "real_models"
        real_dir.mkdir()
        sym_dir = self.home / "sym_models"
        sym_dir.symlink_to(real_dir)
        model_file = real_dir / "live.skp"
        model_file.write_bytes(b"placeholder")
        sym_model = sym_dir / "live.skp"

        ruby_code_seen = []
        def handle_save(cmd, params):
            if cmd == "model_info":
                return {"path": str(sym_model), "title": "live"}
            if cmd == "run_ruby":
                ruby_code_seen.append(params.get("code", ""))
                # Execute the generated Ruby against a minimal Sketchup::Model stub to verify
                # the symlink path check really passes under Ruby.
                stub = (
                    "require 'fileutils'\n"
                    "module Sketchup\n"
                    "  class Model\n"
                    "    VERSION_2020 = 20\n"
                    f"    def path; {str(sym_model)!r}; end\n"
                    "    def save(p = nil, _v = nil)\n"
                    "      dst = p || path\n"
                    "      hdr = (\"SketchUp Model{20.0.373}\").encode('utf-16le').b\n"
                    "      File.binwrite(dst, \"\\xFF\\xFE\\xFF\\x0E\".b + hdr + (\"\\xAB\".b * 2048))\n"
                    "      true\n"
                    "    end\n"
                    "  end\n"
                    "  def self.active_model; @m ||= Model.new; end\n"
                    "end\n"
                )
                proc = subprocess.run(
                    ["/usr/bin/ruby", "-e", stub + "\n" + params["code"]],
                    capture_output=True, text=True, check=True,
                )
                return {"result": proc.stdout, "stdout": proc.stdout}
            return {}

        self.custom_handler = handle_save
        res = self.call("save_model", version="2020", overwrite=True)
        self.assertTrue(res.get("ok"), res)
        self.assertTrue(ruby_code_seen)

        # 3. export_for_render / capture_views with missing/.. folder must normalize cleanly
        #    without os error 17 or creating the intermediate missing dir.
        self.custom_handler = None
        out_res = self.call(
            "export_for_render",
            folder=str(self.home / "new_a" / ".." / "new_b"),
            name="demo",
            overwrite=False,
        )
        self.assertTrue((self.home / "new_b" / "demo.obj").is_file(), out_res)
        self.assertFalse((self.home / "new_a").exists())

        # 4. R15: sketchup-mcp-rs MCP envelope validation, FIFO non-hang + trailing '/',
        #    calculations.rs APFS NFD/non-ASCII case aliasing, whitespace rejection, odd UTF-16LE,
        #    and ruby_ops symlink in-place save when file is absent on disk.
        self.calls.clear()
        self.call("interior_takeoff", error=True, csv_path=str(self.home / "ws.csv") + " ", overwrite=True)
        self.call(
            "plan_symbols",
            error=True,
            json_path=str(self.home / "caf\u00e9_out.out"),
            dxf_path=str(self.home / "cafe\u0301_out.out"),
            overwrite=True,
        )
        self.call(
            "plan_symbols",
            error=True,
            json_path=str(self.home / "caf\u00e9_c.out"),
            dxf_path=str(self.home / "CAF\u00c9_C.OUT"),
            overwrite=True,
        )
        odd_csv = self.home / "odd_utf16.csv"
        odd_csv.write_bytes(b"\xff\xfe" + "a,b\n1,2".encode("utf-16-le")[:-1])
        self.call("interior_takeoff", error=True, compare_with=str(odd_csv))
        self.assertEqual(self.calls, [], f"calculations R15 preflight must block before bridge: {self.calls}")

        # JSON-RPC 2.0 envelope checks in both enhanced=1 and enhanced=0
        for enh in ("1", "0"):
            reqs = [
                {"jsonrpc": "2.0", "id": None, "method": "ping"},
                {"jsonrpc": "2.0", "id": True, "method": "ping"},
                {"jsonrpc": "2.0", "id": 1},
                {"jsonrpc": "2.0", "id": 2, "method": 123},
                {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": "bad"},
                {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": ""}},
            ]
            pr = subprocess.run(
                [str(self.binary), "--mcp"],
                input="\n".join(json.dumps(r) for r in reqs) + "\n",
                env=dict(self.env, SKETCHUP_MCP_ENHANCED=enh),
                capture_output=True, text=True, timeout=10,
            )
            reps = [json.loads(line) for line in pr.stdout.splitlines() if line.strip()]
            self.assertEqual([r["error"]["code"] for r in reps], [-32600, -32600, -32600, -32600, -32602, -32602], (enh, reps))

        # FIFO and trailing '/' on sketchup-mcp-rs audit must fail immediately (never hang).
        fifo = self.home / "test.fifo"
        os.mkfifo(fifo)
        p_fifo = subprocess.run([str(self.binary), "audit", str(fifo)], capture_output=True, text=True, timeout=5)
        self.assertEqual(p_fifo.returncode, 2, p_fifo.stdout + p_fifo.stderr)
        p_slash = subprocess.run([str(self.binary), "audit", f"{model_file}/"], capture_output=True, text=True, timeout=5)
        self.assertEqual(p_slash.returncode, 2, p_slash.stdout + p_slash.stderr)

        # In-place versioned save over symlinked dir when file doesn't yet exist on disk.
        model_file.unlink()
        self.custom_handler = handle_save
        res_absent = self.call("save_model", version="2020", overwrite=True)
        self.assertTrue(res_absent.get("ok"), res_absent)

        # R16: export_web_walk must reject <symlink_dir>/missing/.. and <symlink_dir>/real_sub/..
        victim_walk = self.home / "victim_walk_r16"
        (victim_walk / "real_sub").mkdir(parents=True)
        (victim_walk / "index.html").write_text("VICTIM_ORIG", encoding="utf-8")
        link_walk = self.home / "link_walk_r16"
        link_walk.symlink_to(victim_walk)
        self.calls.clear()
        for bad_folder in (str(link_walk / "missing" / ".."), str(link_walk / "real_sub" / "..")):
            self.call("export_web_walk", error=True, folder=bad_folder, overwrite=True)
        self.assertEqual((victim_walk / "index.html").read_text(encoding="utf-8"), "VICTIM_ORIG")
        self.assertEqual(self.calls, [], f"export_web_walk symlink/.. must block before bridge: {self.calls}")

        # R16: CLI export-obj --folder "" rejected, MCP numeric bounds enforced, malformed/array JSON-RPC handled.
        skp_tmp = self.home / "empty_folder_test.skp"
        skp_tmp.write_bytes(b"not-needed")
        cwd_empty = self.home / "empty_cwd"
        cwd_empty.mkdir()
        p_ef = subprocess.run(
            [str(self.binary), "export-obj", str(skp_tmp), "--folder", ""],
            cwd=cwd_empty, capture_output=True, text=True, timeout=10,
        )
        self.assertNotEqual(p_ef.returncode, 0, p_ef.stdout + p_ef.stderr)
        self.assertEqual(list(cwd_empty.iterdir()), [])

        self.calls.clear()
        self.call("skp_headless_find", error=True, path=str(skp_tmp), max_depth=-1)
        self.call("set_camera", error=True, eye=[0, 0, 1000], target=[0, 0, 0], fov=-10)
        self.assertEqual(self.calls, [], f"set_camera fov=-10 must block before bridge: {self.calls}")

        p_proto = subprocess.run(
            [str(self.binary), "--mcp"],
            input="{broken-json\n[1,2,3]\n",
            env=dict(self.env, SKETCHUP_MCP_ENHANCED="1"),
            capture_output=True, text=True, timeout=10,
        )
        reps_p = [json.loads(line) for line in p_proto.stdout.splitlines() if line.strip()]
        self.assertEqual([r["error"]["code"] for r in reps_p], [-32700, -32600], reps_p)
        self.assertTrue(all(r["id"] is None for r in reps_p), reps_p)

        # R17: POSIX symlink '..' semantics (<symlink_dir>/.. resolves to real_parent, NOT holder),
        # <regular_file>/.. fails ENOTDIR, CLI rejects blank/0/invalid-type, and capture_views validates nested views[].
        sym_root = self.home / "sym_posix_r17"
        real_parent = sym_root / "real_parent"
        real_sub = real_parent / "real_target" / "real_sub"
        holder = sym_root / "holder"
        real_sub.mkdir(parents=True)
        holder.mkdir(parents=True)
        (holder / "regular.txt").write_text("file", encoding="utf-8")
        sym_dir = holder / "symlink_dir"
        sym_dir.symlink_to(real_parent / "real_target")
        self.calls.clear()
        self.call("export_web_walk", error=True, folder=str(holder / "regular.txt" / ".."), overwrite=True)
        self.call("capture_views", error=True, views=[{"entity_ids": [1], "fov": 0, "margin": -1}])
        self.call("capture_views", error=True, views=[{"entity_ids": [1], "direction": [0, 0, 0]}])
        self.assertEqual(self.calls, [], f"R17 invalid preflights must block before bridge: {self.calls}")
        # Verify normalize_dir_target resolves <symlink_dir>/.. and <symlink_dir>/real_sub/../.. to real_parent
        # (and rejects <regular.txt>/..): place an existing file in real_parent to trigger overwrite=false collision!
        (real_parent / "index.html").write_text("REAL_PARENT_GUARD", encoding="utf-8")
        for sym_parent_expr in (str(sym_dir / ".."), str(sym_dir / "real_sub" / ".." / "..")):
            self.call("export_web_walk", error=True, folder=sym_parent_expr, overwrite=False)
        self.assertEqual((real_parent / "index.html").read_text(encoding="utf-8"), "REAL_PARENT_GUARD")
        self.assertFalse((holder / "index.html").exists())
        for bad_cli in (
            ["export-obj", str(skp_tmp), "--folder", "   "],
            ["find", str(skp_tmp), "--limit", "0"],
            ["find", str(skp_tmp), "--type", "InvalidType"],
            ["hierarchy", str(skp_tmp), "--max-depth", "0"],
            ["hierarchy", str(skp_tmp), "--max-nodes", "0"],
            ["tags", str(skp_tmp), "--limit", "0"],
        ):
            p_bc = subprocess.run([str(self.binary), *bad_cli], capture_output=True, text=True, timeout=10)
            self.assertEqual(p_bc.returncode, 2, (bad_cli, p_bc.stdout, p_bc.stderr))
