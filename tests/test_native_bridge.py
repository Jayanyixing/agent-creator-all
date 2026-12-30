"""Black-box tests of the Rust stdio server against an isolated TCP peer."""
from __future__ import annotations

import base64
import json
import os
from pathlib import Path
import re
import socketserver
import struct
import subprocess
import tempfile
import threading
import time
import unittest
import zlib

from rust_checks import CARGO, build_binary


DROP = object()
WAIT = object()


def success(value):
    return {"ok": True, "result": value}


def ruby(value):
    return success({"stdout": "test output\n__SU_ENH_JSON__" + json.dumps(value) + "\n"})


def png(color):
    def chunk(name, payload):
        return (struct.pack(">I", len(payload)) + name + payload
                + struct.pack(">I", zlib.crc32(name + payload)))

    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(b"\0" + bytes(color)))
            + chunk(b"IEND", b""))


class Peer(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(5)
        srv = self.server
        try:
            req = json.loads(self.rfile.readline(16 * 1024 * 1024))
            srv.calls.append(req)
            response = srv.respond(req)
            if response is WAIT:
                srv.finished.wait(8)
            elif response is not DROP:
                data = (response if isinstance(response, bytes) else
                        json.dumps({"id": req["id"], **response}).encode())
                self.wfile.write(data + b"\n")
        except Exception as exc:
            srv.errors.append(exc)


def text(result):
    return next(block["text"] for block in result["content"] if block["type"] == "text")


@unittest.skipUnless(CARGO, "requires the native SketchUp server build")
class NativeBridgeTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = build_binary("sketchup-mcp-rs")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name).resolve()
        self.scratch = self.home / "scratch"
        self.scratch.mkdir()
        self.no_node = self.home / "node"
        self.no_node.write_text('#!/bin/sh\n: > "$HOME/node-used"\nexit 99\n')
        self.no_node.chmod(0o700)

    def call(self, queries, respond, **options):
        self.assertFalse(any(name == "ensure_sketchup" for name, _ in queries))
        with socketserver.ThreadingTCPServer(("127.0.0.1", 0), Peer) as srv:
            host, port = srv.server_address
            self.assertEqual(host, "127.0.0.1")
            self.assertNotIn(port, (0, 9876))
            srv.respond = respond
            srv.calls, srv.errors = [], []
            srv.finished = threading.Event()
            thread = threading.Thread(target=srv.serve_forever, args=(0.01,), daemon=True)
            thread.start()
            try:
                # Always replace the desktop endpoint, token home and executable
                # search path. Never inherit a developer's running SketchUp setup.
                env = {k: v for k, v in os.environ.items() if not k.startswith("SKETCHUP_")}
                env.update(options)
                env.update(HOME=str(self.home), PATH=str(self.home), TMPDIR=str(self.scratch),
                           SKETCHUP_MCP_NODE=str(self.no_node), SKETCHUP_MCP_HOST=host,
                           SKETCHUP_MCP_PORT=str(port))
                requests = [{"jsonrpc": "2.0", "id": i, "method": "tools/call",
                             "params": {"name": name, "arguments": args}}
                            for i, (name, args) in enumerate(queries, 1)]
                data = "".join(json.dumps(item) + "\n" for item in requests)
                proc = subprocess.run([str(self.binary)], input=data, text=True, encoding="utf-8",
                                      cwd=self.home, env=env, capture_output=True, timeout=15)
            finally:
                srv.finished.set()
                srv.shutdown()
                thread.join(3)
        self.assertFalse((self.home / "node-used").exists(), "attempted to launch Node")
        self.assertFalse(srv.errors, srv.errors)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        replies = [json.loads(line) for line in proc.stdout.splitlines()]
        self.assertEqual([r["id"] for r in replies], [r["id"] for r in requests], proc.stderr)
        self.assertEqual([q["id"] for q in srv.calls], list(range(1, len(srv.calls) + 1)))
        return [r["result"] for r in replies], srv.calls

    def ok(self, response):
        self.assertFalse(response.get("isError"), response)
        return json.loads(text(response))

    def error(self, response, pattern):
        self.assertTrue(response.get("isError"), response)
        self.assertRegex(text(response), pattern)

    def test_direct_output_aliases_and_bad_screenshot_are_not_sent(self):
        original = self.home / "existing.png"
        original.write_bytes(b"prior")
        link, hard = self.home / "alias.png", self.home / "linked.png"
        link.symlink_to(original)
        os.link(original, hard)
        bad = [("export_png", dict(path=str(p), overwrite=True)) for p in [link, hard]]
        bad.extend(("screenshot", q) for q in [
            dict(view="bad"), dict(width="large", format="jpeg"), dict(quality=-2, format="jpeg"), dict(format="bmp")
        ])
        results, calls = self.call(bad, lambda req: success({}))
        self.assertFalse(calls)
        self.assertTrue(all(r.get("isError") for r in results))
        self.assertEqual(original.read_bytes(), b"prior")

    def test_nullable_view_and_screenshot_validation(self):
        def image(req):
            Path(req["params"]["path"]).write_bytes(png((50, 45, 100)))
            return success({"width":1, "height":1, "restored":True})
        replies, calls = self.call([("screenshot", dict(view=None))], image)
        self.assertEqual(calls[0]["cmd"], "export_png")
        self.assertNotIn("view", calls[0]["params"])
        self.assertFalse(replies[0].get("isError"), replies)
        self.assertEqual(base64.b64decode(replies[0]["content"][0]["data"]), png((50,45,100)))
        self.assertFalse(Path(calls[0]["params"]["path"]).exists())

    def test_ping_bridge_versions_expiry_and_native_precedence(self):
        upstream = self.home / "old.mjs"
        upstream.write_text("throw Error('must not run')")
        versions = ["1.10.0", "1.10.1", "1.11.0"]
        before = int(time.time() * 1000)
        results, calls = self.call(
            [("ping", {})] * 3,
            lambda q: success({"bridge": versions[q["id"] - 1], "sketchup": "2026"}),
            SKETCHUP_MCP_NATIVE_BRIDGE="1", SKETCHUP_MCP_UPSTREAM=str(upstream),
            SKETCHUP_MCP_TOKEN="temporary-test-token")
        self.assertEqual(len(calls), 3)
        for q, result, v in zip(calls, results, versions):
            self.assertEqual((q["cmd"], q["params"]), ("ping", {}))
            self.assertEqual(q["token"], "temporary-test-token")
            self.assertGreater(q["expires"], before)
            payload = self.ok(result)
            self.assertEqual(payload["bridge"], v)
            self.assertEqual(payload["mcp_server"], "1.10.1")
            self.assertEqual(payload["bundled_bridge"], "1.10.1")
            self.assertIn("sketchup-mcp-rs", payload["engine"])
        self.assertIn("older", self.ok(results[0])["warning"])
        self.assertNotIn("warning", self.ok(results[1]))
        self.assertIn("newer", self.ok(results[2])["note"])

    def test_native_read_write_defaults_and_literal_strings(self):
        name = '["底层","A"]'
        code = '[1,2].map { |x| x * 3 }'
        box = dict(width=600, depth=300, height=450, origin="[1, 2, 3]", name=name, tag=None)
        queries = [("model_info", {}), ("list_components", {}), ("create_box", box),
                   ("select_entities", {"entity_ids": '["12", 14]'}), ("run_ruby", {"code": code}),
                   ("set_view", {}), ("create_box", dict(box, height="450")),
                   ("select_entities", {"entity_ids": [1.25]})]
        results, calls = self.call(queries, lambda q: success(q["params"]))
        self.assertEqual([q["cmd"] for q in calls], [q[0] for q in queries[:6]])
        self.assertEqual(self.ok(results[0]), {})
        self.assertEqual(self.ok(results[1]), {"include_groups": False})
        self.assertEqual(self.ok(results[2]), dict(width=600, depth=300, height=450,
                                                   origin=[1, 2, 3], name=name))
        self.assertEqual(self.ok(results[3]), dict(entity_ids=[12, 14], clear=True))
        self.assertEqual(self.ok(results[4]), dict(code=code, undo_step=True, deferred=False))
        self.assertEqual(self.ok(results[5]), dict(view="iso", zoom_extents=True))
        self.error(results[6], "height")
        self.error(results[7], "entity_ids")

    def test_error_responses_do_not_poison_next_connection(self):
        responses = [{"ok": False, "error": "Unsupported command: old",
                      "backtrace": ["internal.rb:17", "mcp_run_ruby:22"]},
                     {"ok": False, "code": "BAD_TOKEN", "error": "denied"},
                     {"id": -1, **success({"wrong": True})}, {"ok": True},
                     b"not JSON", success({"alive": True})]
        results, calls = self.call([("model_info", {})] * len(responses),
                                   lambda q: responses[q["id"] - 1])
        self.assertEqual(len(calls), len(responses))
        self.error(results[0], "Unsupported command")
        self.assertIn("mcp_run_ruby:22", text(results[0]))
        self.assertNotIn("internal.rb", text(results[0]))
        self.assertIn("install_sketchup_bridge", text(results[0]))
        self.error(results[1], "token")
        self.error(results[2], "ID mismatch")
        self.error(results[3], "Missing result")
        self.error(results[4], "Invalid JSON")
        self.assertTrue(self.ok(results[5])["alive"])

    def test_lost_write_and_timeout_do_not_replay(self):
        box = ("create_box", dict(width=1, depth=2, height=3))
        queries = [box, ("ping", {}), box, ("model_info", {})]
        answers = [DROP, success({"bridge": "1.10.0"}), WAIT, success({"alive": True})]
        results, calls = self.call(queries, lambda q: answers[q["id"] - 1], SKETCHUP_MCP_TIMEOUT="1")
        self.assertEqual([q["cmd"] for q in calls], [q[0] for q in queries])
        self.error(results[0], "MAY HAVE ALREADY RUN")
        self.ok(results[1])
        self.error(results[2], "did not respond")
        self.assertIn("MAY HAVE ALREADY RUN", text(results[2]))
        self.assertTrue(self.ok(results[3])["alive"])

    def test_undo_never_falls_back_after_dispatch(self):
        for reply in [DROP, success({"stdout": "no receipt"}),
                      {"ok": False, "error": "Unknown tool run_ruby"}]:
            with self.subTest(reply=reply):
                results, calls = self.call([("undo", {}), ("model_info", {})],
                                           lambda q: reply if q["cmd"] == "run_ruby" else success({}))
                self.assertEqual([q["cmd"] for q in calls], ["run_ruby", "model_info"])
                self.assertFalse(calls[0]["params"]["undo_step"])
                self.error(results[0], "double-undo")
                self.ok(results[1])
        results, calls = self.call([("undo", {})], lambda q: success({"undone": True}),
                                   SKETCHUP_MCP_RUN_RUBY="0")
        self.assertEqual([q["cmd"] for q in calls], ["undo"])
        self.assertTrue(self.ok(results[0])["undone"])

    def test_enhanced_off_keeps_stock_calls_without_node(self):
        results, calls = self.call([("ping", {}), ("undo", {}), ("capture_views", {"views": ["top"]})],
                                   lambda q: success({"bridge": "1.10.0"}), SKETCHUP_MCP_ENHANCED="0")
        self.assertEqual([q["cmd"] for q in calls], ["ping", "undo"])
        self.assertNotIn("engine", self.ok(results[0]))
        self.ok(results[1])
        self.error(results[2], "Unknown tool")

    def test_save_model_refuses_stale_missing_and_corrupt_receipts(self):
        stale, missing, bad = [self.home / name for name in ["stale.skp", "missing.skp", "bad.skp"]]
        stale.write_bytes(b"existing")

        def save(q):
            if q["cmd"] == "model_info":
                return success({"path": str(stale)})
            path = Path(q["params"].get("path", stale))
            if path == bad:
                path.write_bytes(b"not a SketchUp file" * 12)
            return success({"ok": True, "path": str(path)})

        results, calls = self.call([("save_model", {}), ("save_model", {"path": str(missing)}),
                                    ("save_model", {"path": str(bad)})], save)
        self.assertEqual([q["cmd"] for q in calls], ["model_info"] * 2 + ["save_model"] * 3)
        self.error(results[0], "No new write")
        self.error(results[1], "does not match")
        self.error(results[2], "(?i)SKP|SketchUp|header|readback")
        self.assertEqual(stale.read_bytes(), b"existing")
        self.assertFalse(missing.exists())

    def staged(self, value):
        path = Path(value).resolve(strict=True)
        self.assertEqual(path.parent, self.scratch)
        self.assertEqual(list(path.iterdir()), [])
        return path

    def test_capture_views_publishes_only_complete_verified_sets(self):
        out = self.home / "captures"
        out.mkdir()
        first, last = out / "front.png", out / "top.png"
        last.write_bytes(b"old")
        images = [png((255, 0, 0)), png((0, 0, 255))]
        dirs = []

        def capture(q):
            self.assertEqual(q["cmd"], "run_ruby")
            self.assertFalse(q["params"]["undo_step"])
            payload = re.search(r'Base64\.decode64\("([^"]+)"\)', q["params"]["code"])[1]
            args = json.loads(base64.b64decode(payload))
            folder = self.staged(args["output_dir"])
            dirs.append(folder)
            self.assertEqual(args["views"], ["front", "top"])
            captures = []
            for i, (file, data) in enumerate(zip([first, last], images)):
                path = folder / file.name
                path.write_bytes(b"bad image" if i == 1 and len(dirs) == 2 else data)
                captures.append(dict(filename=file.name, path=str(path), format="png", write_ok=True))
            return ruby({"captures": captures, "restored": True})

        args = dict(output_dir=str(out), views=["front", "top"], format="png")
        for overwrite, pattern in [(False, "exists|overwrite"), (True, "PNG")]:
            results, _ = self.call([("capture_views", dict(args, overwrite=overwrite))], capture)
            self.error(results[0], pattern)
            self.assertFalse(first.exists())
            self.assertEqual(last.read_bytes(), b"old")
        results, _ = self.call([("capture_views", dict(args, overwrite=True))], capture)
        info = self.ok(results[0])
        self.assertTrue(info["restored"])
        self.assertEqual([x["path"] for x in info["captures"]], [str(first), str(last)])
        self.assertEqual([first.read_bytes(), last.read_bytes()], images)
        self.assertEqual([base64.b64decode(b["data"]) for b in results[0]["content"]
                          if b["type"] == "image"], images)
        self.assertFalse(any(p.exists() for p in dirs))

    def test_export_for_render_preserves_sidecars_on_failure_and_rewrites_paths(self):
        out = self.home / "exports"
        out.mkdir()
        obj, mtl = out / "room.obj", out / "room.mtl"
        cameras = out / "room_cameras.json"
        cameras.write_bytes(b"old cameras")
        extra = out / "unrelated"
        extra.write_bytes(b"unchanged")
        dirs = []
        shots = [{"name": "[一层]"}]

        def export(q):
            if q["cmd"] == "run_ruby":
                return ruby({"display": True, "sun_elevation_deg": 32.0})
            self.assertEqual(q["cmd"], "export_for_render")
            folder = self.staged(q["params"]["folder"])
            dirs.append(folder)
            self.assertEqual(q["params"]["scenes"], ["[一层]"])
            self.assertFalse(q["params"]["current_view"])
            self.assertNotIn("export_sun", q["params"])
            (folder / obj.name).write_bytes(b"v 1 2 3\n")
            if len(dirs) != 2:
                (folder / mtl.name).write_bytes(b"newmtl wall\n")
            return success(dict(name="room", folder=str(folder), obj=str(folder / obj.name),
                                mtl=str(folder / mtl.name), cameras=shots, lights=[]))

        args = dict(folder=str(out), name="room", scenes=["[一层]"], blender_script=True)
        for overwrite, pattern in [(False, "exists|overwrite"), (True, "mtl")]:
            results, _ = self.call([("export_for_render", dict(args, overwrite=overwrite))], export)
            self.error(results[0], pattern)
            self.assertFalse(obj.exists() or mtl.exists())
            self.assertEqual(cameras.read_bytes(), b"old cameras")
        results, calls = self.call([("export_for_render", dict(args, overwrite=True))], export)
        info = self.ok(results[0])
        self.assertEqual([q["cmd"] for q in calls], ["export_for_render", "run_ruby"])
        self.assertEqual(set(info["files"]), {"obj", "mtl", "cameras", "lights", "sun", "blender_script"})
        for p in map(Path, info["files"].values()):
            self.assertTrue(p.is_file() and p.parent == out, p)
        self.assertEqual(json.loads(cameras.read_bytes()), shots)
        self.assertEqual(json.loads((out / "room_sun.json").read_bytes())["sun_elevation_deg"], 32)
        self.assertEqual(extra.read_bytes(), b"unchanged")
        self.assertFalse(any(p.exists() for p in dirs))
        for p in dirs:
            self.assertNotIn(str(p), text(results[0]))
            self.assertNotIn(str(p), (out / "room_blender.py").read_text())

    def test_capture_late_target_failure_restores_first_image(self):
        out = self.home / "rollback"
        out.mkdir()
        first = out / "front.png"
        first.write_bytes(b"previous shot")

        def capture(q):
            payload = re.search(r'Base64\.decode64\("([^"]+)"\)', q["params"]["code"])[1]
            folder = self.staged(json.loads(base64.b64decode(payload))["output_dir"])
            shots = []
            # Both images validate in scratch. Only the last destination
            # exceeds NAME_MAX, after the first replacement has committed.
            too_long = "x" * os.pathconf(out, "PC_NAME_MAX") + ".png"
            for index, name in enumerate([first.name, too_long]):
                path = folder / f"image{index}.png"
                path.write_bytes(png((100, 110, 120)))
                shots.append(dict(filename=name, path=str(path), format="png", write_ok=True))
            return ruby(dict(captures=shots, restored=True))

        args = dict(output_dir=str(out), views=["front", "top"], format="png", overwrite=True)
        results, _ = self.call([("capture_views", args)], capture)
        self.error(results[0], "rolled back cleanly")
        self.assertEqual(list(out.iterdir()), [first])
        self.assertEqual(first.read_bytes(), b"previous shot")

    def test_render_late_target_failure_rolls_back_retired_metadata_and_files(self):
        # Use the real filesystem limit to induce a failure at the last
        # destination only. The mock stages a short valid filename tree.
        limit = os.pathconf(self.home, "PC_PATH_MAX")
        out = self.home
        while len(os.fsencode(out)) < limit - 120:
            out /= "d" * max(1, min(150, limit - 121 - len(os.fsencode(out))))
            out.mkdir()
        previous = {"room.obj": b"old obj", "room.mtl": b"old mtl", "room_sun.json": b"old sun"}
        for name, data in previous.items():
            (out / name).write_bytes(data)

        def export(q):
            folder = self.staged(q["params"]["folder"])
            obj, mtl = folder / "room.obj", folder / "room.mtl"
            obj.write_bytes(b"v 1 2 3\n")
            mtl.write_bytes(b"newmtl wall\n")
            (folder / ("z" * 180 + ".png")).write_bytes(png((12, 34, 56)))
            return success(dict(name="room", folder=str(folder), obj=str(obj), mtl=str(mtl),
                                cameras=[], lights=[]))

        args = dict(folder=str(out), name="room", overwrite=True, export_sun=False)
        results, _ = self.call([("export_for_render", args)], export)
        self.error(results[0], "rolled back cleanly")
        self.assertEqual({p.name: p.read_bytes() for p in out.iterdir()}, previous)

    def test_r23_save_model_cleans_orphan_dirs_and_routes_versionless_without_ruby(self):
        # 1. Failed save_model must remove newly created empty parent directories.
        orphan_root = self.home / "r23_orphan_parent"
        orphan_target = orphan_root / "nested" / "model.skp"
        results, _ = self.call(
            [("save_model", {"path": str(orphan_target)})],
            lambda q: {"ok": False, "error": "disk full in SketchUp"},
        )
        self.error(results[0], "disk full")
        self.assertFalse(orphan_root.exists(), "orphan parent dirs must be cleaned up on save_model failure")

        # 2. With SKETCHUP_MCP_RUN_RUBY=0, versionless aliases ("2026"/"latest") route to upstream save_model,
        #    while legacy "2020" fails BEFORE creating parent directories.
        legacy_root = self.home / "r23_legacy_noruby"
        legacy_target = legacy_root / "old.skp"
        v26_target = self.home / "r23_v26_noruby" / "new.skp"

        def write_v26(q):
            if q["cmd"] == "ping":
                return success({"bridge": "1.10.0", "sketchup": "26.0.428", "model": "m"})
            p = Path(q["params"]["path"])
            import io, zipfile
            header = "\ufeffSketchUp Model\ufeff{26.0.428}\ufeff".encode("utf-16-le")
            buf = io.BytesIO()
            with zipfile.ZipFile(buf, "w") as zf:
                zf.writestr("model.dat", b"x" * 256)
            p.write_bytes(header + buf.getvalue())
            return success({"ok": True, "path": str(p)})

        results, calls = self.call(
            [
                ("save_model", {"path": str(legacy_target), "version": "2020"}),
                ("save_model", {"path": str(v26_target), "version": "2026"}),
            ],
            write_v26,
            SKETCHUP_MCP_RUN_RUBY="0",
        )
        self.error(results[0], "run_ruby")
        self.assertFalse(legacy_root.exists())
        saved = self.ok(results[1])
        self.assertTrue(saved["version_verified"])
        self.assertEqual([q["cmd"] for q in calls], ["ping", "save_model"])

        # 3. R26 (M4 P1): VersionlessYear mismatch (e.g. version='2025' on SketchUp 2026) must
        #    reject BEFORE overwriting active/existing .skp or creating orphan subdirs/files, AND
        #    even a lying bridge that passes ping but writes wrong bytes restores existing files
        #    and removes newly created unverified files & dirs.
        active_skp = self.home / "r26_active.skp"
        precious_skp = self.home / "r26_precious.skp"
        orig_active = b"ACTIVE_ORIG_" + b"A" * 2048
        orig_precious = b"PRECIOUS_ORIG_" + b"B" * 2048
        active_skp.write_bytes(orig_active)
        precious_skp.write_bytes(orig_precious)
        new_sub_2025 = self.home / "r26_new_2025" / "nested" / "brand_new.skp"

        def mock_su26(q):
            if q["cmd"] == "ping":
                return success({"bridge": "1.10.0", "sketchup": "26.0.428", "model": "r26_active"})
            if q["cmd"] == "model_info":
                return success({"path": str(active_skp), "title": "r26_active"})
            return write_v26(q)

        res_mism, calls_mism = self.call(
            [
                ("save_model", {"version": "2025"}),
                ("save_model", {"path": str(precious_skp), "version": "2025", "overwrite": True}),
                ("save_model", {"path": str(new_sub_2025), "version": "2025"}),
            ],
            mock_su26,
        )
        for r in res_mism:
            self.error(r, "Cannot save SketchUp 2025")
        self.assertNotIn("save_model", [q["cmd"] for q in calls_mism])
        self.assertEqual(active_skp.read_bytes(), orig_active)
        self.assertEqual(precious_skp.read_bytes(), orig_precious)
        self.assertFalse((self.home / "r26_new_2025").exists())

        # Lying bridge claims SketchUp 25.0.0 in ping, then writes a 26.0.428 file:
        # existing file must be restored byte-for-byte, and new file + parent dirs must be cleaned up.
        lying_new = self.home / "r26_lying_dir" / "nested" / "out.skp"
        def mock_lying(q):
            if q["cmd"] == "ping":
                return success({"bridge": "1.10.0", "sketchup": "25.0.0", "model": "r26_active"})
            return write_v26(q)

        res_lie, _ = self.call(
            [
                ("save_model", {"path": str(precious_skp), "version": "2025", "overwrite": True}),
                ("save_model", {"path": str(lying_new), "version": "2025"}),
            ],
            mock_lying,
        )
        for r in res_lie:
            self.error(r, "failed readback verification")
        self.assertEqual(precious_skp.read_bytes(), orig_precious)
        self.assertFalse((self.home / "r26_lying_dir").exists())

        # 4. R27 (MOD-5 P2): Cached upstream_sketchup_year from an earlier SU 2025 ping must re-probe
        #    live when SketchUp restarts on SU 2026 in the same MCP session.
        su26_after_restart = self.home / "r27_after_restart.skp"
        state = {"year": "25.0.0"}

        def mock_restart(q):
            if q["cmd"] == "ping":
                return success({"bridge": "1.10.0", "sketchup": state["year"], "model": "m"})
            if q["cmd"] == "model_info":
                state["year"] = "26.0.428"
                return {"ok": False, "error": "bridge restarted"}
            return write_v26(q)

        res_rst, _ = self.call(
            [
                ("ping", {}),
                ("model_info", {}),
                ("save_model", {"path": str(su26_after_restart), "version": "2026"}),
            ],
            mock_restart,
        )
        self.ok(res_rst[0])
        self.error(res_rst[1], "bridge restarted")
        saved_rst = self.ok(res_rst[2])
        self.assertTrue(saved_rst["version_verified"])

        # 5. R28 (MOD-2 P1): Reverse restart (26.0.428 -> 25.0.0) in native TCP mode must re-probe ping
        #    and reject save_model(version="2026") BEFORE dispatching save_model or creating dirs.
        rev_out = self.home / "r28_rev_dir" / "out.skp"
        rev_state = {"ver": "26.0.428"}
        rev_cmds = []

        def mock_reverse(q):
            rev_cmds.append((rev_state["ver"], q["cmd"]))
            if q["cmd"] == "ping":
                return success({"bridge": "1.10.0", "sketchup": rev_state["ver"], "model": "m"})
            if q["cmd"] == "model_info":
                rev_state["ver"] = "25.0.0"
                return {"ok": False, "error": "connection reset"}
            return write_v26(q)

        res_rev, _ = self.call(
            [
                ("ping", {}),
                ("model_info", {}),
                ("save_model", {"path": str(rev_out), "version": "2026"}),
            ],
            mock_reverse,
        )
        self.ok(res_rev[0])
        self.error(res_rev[1], "connection reset")
        self.error(res_rev[2], "Cannot save SketchUp 2026")
        self.assertNotIn(("25.0.0", "save_model"), rev_cmds)
        self.assertFalse((self.home / "r28_rev_dir").exists())

    def test_year_specific_save_preserves_changes_during_ping(self):
        for change in ("new", "new_overwrite", "replaced", "in_place", "parent", "ancestor"):
            with self.subTest(change=change):
                directory = self.home / change
                directory.mkdir()
                parent = directory / "missing" if change == "ancestor" else directory
                target = parent / "model.skp"
                args = dict(version="2026", overwrite=change != "new")
                if change != "in_place":
                    args["path"] = str(target)
                if change in ("replaced", "in_place"):
                    target.write_bytes(b"original")

                def respond(q):
                    if q["cmd"] == "model_info":
                        return success({"path": str(target)})
                    if q["cmd"] != "ping":
                        return {"ok": False, "error": "unexpected save"}
                    if change in ("parent", "ancestor"):
                        directory.rename(directory.with_suffix(".old"))
                        directory.mkdir()
                    else:
                        if change == "replaced":
                            target.rename(target.with_suffix(".old"))
                        target.write_bytes(b"other writer")
                    return success({"bridge": "1.10.0", "sketchup": "26.0.428", "model": "m"})

                replies, calls = self.call([("save_model", args)], respond)
                if change in ("parent", "ancestor"):
                    self.assertEqual(list(directory.iterdir()), [])
                else:
                    self.assertTrue(target.exists())
                    self.assertEqual(target.read_bytes(), b"other writer")
                expected = ["model_info", "ping"] if change == "in_place" else ["ping"]
                self.assertEqual([q["cmd"] for q in calls], expected)
                self.error(replies[0], "changed")

    def test_year_specific_save_requires_a_usable_fresh_ping(self):
        target = self.home / "new" / "model.skp"
        initial = success({"bridge": "1.10.0", "sketchup": "26.0.428", "model": "m"})
        for probe in (
            success({}),
            success({"sketchup": " "}),
            success({"sketchup": "unknown"}),
            success({"sketchup": "26.0.428", "welcome_screen": True}),
            {"ok": False, "error": "undefined method 'title' for nil"},
        ):
            with self.subTest(probe=probe):
                replies, calls = self.call(
                    [("ping", {}), ("save_model", {"path": str(target), "version": "v2026"})],
                    lambda q: initial if q["id"] == 1 else probe,
                )
                self.ok(replies[0])
                self.assertEqual([q["cmd"] for q in calls], ["ping", "ping"])
                self.error(replies[1], "Cannot verify running SketchUp version before saving as 2026")
                self.assertFalse(target.parent.exists())

        # Any versionless build is acceptable here, so no year probe is needed.
        for alias in ("current", "2021+"):
            with self.subTest(alias=alias):
                replies, calls = self.call(
                    [("save_model", {"path": str(target), "version": alias})],
                    lambda q: {"ok": False, "error": "save reached"},
                )
                self.assertEqual([q["cmd"] for q in calls], ["save_model"])
                self.error(replies[0], "save reached")
                self.assertFalse(target.parent.exists())

    def test_save_in_place_rechecks_the_active_path_and_disk_after_backup(self):
        from test_sketchup_mcp import _make_synthetic_skp

        # The user can switch between two documents with the same title
        # while we are checking the year or backing up a large model.
        first, other = [self.home / folder / "住宅.skp" for folder in ("甲", "乙")]
        for path in (first, other):
            path.parent.mkdir()
        for version in (None, "2026"):
            for case in ("switch", "synced", "lost_info", "unchanged"):
                with self.subTest(version=version, case=case):
                    first.write_bytes(b"original")
                    other.write_bytes(b"other")
                    args = {} if version is None else {"version": version}
                    active = first

                    def respond(req):
                        nonlocal active
                        if req["cmd"] == "ping":
                            return success({"model": first.stem, "sketchup": "26.0.428"})
                        if req["cmd"] == "model_info":
                            if req["id"] == 1:
                                if case == "switch":
                                    active = other
                                return success({"title": first.stem, "path": str(first)})
                            if case == "synced":
                                first.write_bytes(b"new revision")
                            elif case == "lost_info":
                                return DROP
                            return success({"title": active.stem, "path": str(active)})
                        self.assertEqual(req["cmd"], "save_model")
                        self.assertNotIn("path", req["params"])
                        _make_synthetic_skp(active, "26.0.428")
                        return success({"ok": True, "path": str(active)})

                    replies, calls = self.call([("save_model", args)], respond, SKETCHUP_MCP_RUN_RUBY="0")
                    expected = ["model_info"] + (["ping"] if version else []) + ["model_info"]
                    if case == "unchanged":
                        expected.append("save_model")
                        self.assertEqual(self.ok(replies[0])["path"], str(first))
                    else:
                        self.error(replies[0], "closed" if case == "lost_info" else "changed")
                        self.assertEqual(first.read_bytes(), b"new revision" if case == "synced" else b"original")
                    self.assertEqual(other.read_bytes(), b"other")
                    self.assertEqual([q["cmd"] for q in calls], expected)
                    self.assertEqual(list(self.scratch.iterdir()), [])

    def test_bundled_bridge_pins_in_place_save_when_the_window_switches_after_preflight(self):
        # Run just the shipped method with two fake Model objects. Never load
        # the server, open its listener, or require the SketchUp application.
        source = (Path(__file__).resolve().parents[1] /
                  "skills/agent-creator-mac/mcp/sketchup/assets/bridge/su_mcp/main.rb").read_text()
        start = source.index("    def self.cmd_save_model(")
        method = source[start:source.index("    def self.cmd_open_model(", start)]
        proof = r"""
require 'json'
module TestBridge
  class M
    attr_reader :path, :writes
    def initialize(path)
      @path = path
      @writes = 0
    end
    def save(*args)
      @writes += 1
      @path = args[0] if args[0]
      true
    end
  end
  def self.utf8(s); s; end
  def self.model; @window; end
  def self.at(path, request)
    @window = M.new(path)
    begin
      reply = cmd_save_model(request)
    rescue StandardError => e
      reply = { 'error' => "#{e.class}: #{e.message}" }
    end
    [reply, @window.writes]
  end
"""
        proof += method + """
end
req, first, second = JSON.parse(STDIN.read)
puts JSON.generate([TestBridge.at(second, req), TestBridge.at(first, req),
                    TestBridge.at(first, {}), TestBridge.at(first, {'path' => second})])
"""
        a, b = [self.home / name / "建筑.skp" for name in ("甲", "乙")]
        for p in (a, b):
            p.parent.mkdir()
            p.write_bytes(b"before")

        def respond(q):
            if q["cmd"] == "model_info":
                return success({"path": str(a)})
            self.assertEqual(q["cmd"], "save_model")
            self.assertNotIn("path", q["params"])
            trial = subprocess.run(
                ["/usr/bin/ruby", "-e", proof], input=json.dumps([q["params"], str(a), str(b)]),
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8",
                timeout=8, check=True)
            refused, unchanged, stock, explicit = json.loads(trial.stdout)
            self.assertEqual(refused[1], 0)
            self.assertEqual(unchanged, [{"ok": True, "path": str(a)}, 1])
            self.assertEqual(stock, unchanged)
            self.assertEqual(explicit, [{"ok": True, "path": str(b)}, 1])
            return {"ok": False, "error": refused[0]["error"]}

        results, calls = self.call([("save_model", {"path": " \t "})], respond, SKETCHUP_MCP_RUN_RUBY="0")
        self.error(results[0], "Active model changed before save")
        self.assertEqual([r["cmd"] for r in calls], ["model_info", "model_info", "save_model"])
        self.assertEqual([p.read_bytes() for p in (a, b)], [b"before", b"before"])
        self.assertEqual(list(self.scratch.iterdir()), [])

    def test_save_ambiguous_receipts_keep_written_model_and_recoverable_original(self):
        from test_sketchup_mcp import _make_synthetic_skp

        original = self.home / "original.skp"
        _make_synthetic_skp(original, "25.1.123")
        old = original.read_bytes()
        for label, reply, mode in [
            ("new", DROP, "new"),
            ("overwritten", DROP, "overwrite"),
            ("timeout", WAIT, "active"),
            ("wrong_id", b'{"id":987,"ok":true,"result":{}}', "overwrite"),
            ("malformed", b'{', "overwrite"),
            ("empty", {}, "new"),
            ("missing_payload", {"ok": True}, "new"),
            ("bad_receipt", success({"ok": True}), "overwrite"),
            ("no_status", success({"result": "invalid"}), "overwrite"),
            ("legacy_drop", DROP, "legacy"),
            ("legacy_invalid", success({"stdout": "no receipt"}), "legacy"),
        ]:
            with self.subTest(label=label):
                target = self.home / label / "模型.skp"
                if mode != "new":
                    target.parent.mkdir()
                    target.write_bytes(old)
                legacy = mode == "legacy"
                args = dict(version="2020" if legacy else "2026", overwrite=mode != "new")
                if mode != "active":
                    args["path"] = str(target)
                expected = self.home / "written.skp"
                _make_synthetic_skp(expected, "20.2.172" if legacy else "26.0.428", include_zip=not legacy)

                def respond(q):
                    if q["cmd"] == "model_info":
                        return success({"path": str(target)})
                    if q["cmd"] == "ping":
                        return success({"sketchup": "26.0.428", "model": "model"})
                    target.write_bytes(expected.read_bytes())
                    return reply

                results, calls = self.call([("save_model", args)], respond, SKETCHUP_MCP_TIMEOUT="1")
                commands = ["run_ruby"] if legacy else ["ping", "save_model"]
                if mode == "active":
                    commands = ["model_info", "ping", "model_info", "save_model"]
                self.assertEqual([q["cmd"] for q in calls], commands)
                self.error(results[0], "Save outcome unknown")
                message = text(results[0])
                self.assertIn(str(target), message)
                self.assertEqual(target.read_bytes(), expected.read_bytes())
                if mode == "new":
                    self.assertNotIn("Pre-save backup:", message)
                else:
                    backup = Path(message.split("Pre-save backup: ")[-1])
                    self.assertTrue(backup.is_absolute())
                    self.assertEqual(backup.read_bytes(), old)

    def test_save_bridge_preflight_refusals_do_not_remove_a_concurrent_sync(self):
        for case, msg, legacy in [
            ("busy", "ArgumentError: SketchUp is still running a deferred run_ruby (id 4): "
             "wait until KhuongDoan::SuMcp.deferred_status shows it done or error.", False),
            ("expired", "RuntimeError: Command 'save_model' was not run: it waited in SketchUp "
             "past its time limit (the client had given up)", False),
            ("disabled", "ArgumentError: run_ruby is turned off in SketchUp "
             "(Extensions > SU MCP Bridge > Allow Ruby code (run_ruby))", True),
        ]:
            for existing in (False, True):
                with self.subTest(case=case, existing=existing):
                    target = self.home / f"{case}-{existing}" / "sync.skp"
                    if existing:
                        target.parent.mkdir()
                        target.write_bytes(b"prior")
                    opts = dict(path=str(target), overwrite=existing)
                    if legacy:
                        opts["version"] = "2020"

                    def respond(req):
                        # A sync client published its own file during the wait.
                        synced = target.with_suffix(".new")
                        synced.write_bytes(b"concurrent")
                        synced.replace(target)
                        return {"ok": False, "error": msg}

                    results, calls = self.call([("save_model", opts)], respond)
                    self.assertEqual([q["cmd"] for q in calls], ["run_ruby" if legacy else "save_model"])
                    self.assertTrue(results[0].get("isError"))
                    self.assertIn(msg, text(results[0]))
                    self.assertNotIn("outcome unknown", text(results[0]))
                    self.assertTrue(target.is_file(), case)
                    self.assertEqual(target.read_bytes(), b"concurrent")
                    self.assertEqual(list(self.scratch.iterdir()), [])

    def test_save_bridge_json_failure_retains_both_versions(self):
        from test_sketchup_mcp import _make_synthetic_skp

        for legacy in (False, True):
            for existing in (False, True):
                with self.subTest(legacy=legacy, existing=existing):
                    target = self.home / f"result-{legacy}-{existing}" / "output.skp"
                    if existing:
                        target.parent.mkdir()
                        target.write_bytes(b"previous model")
                    opts = dict(path=str(target), overwrite=existing)
                    if legacy:
                        opts["version"] = "2020"
                    command = "run_ruby" if legacy else "save_model"
                    model = self.home / "source.skp"
                    _make_synthetic_skp(model, "20.2.172" if legacy else "26.0.428", include_zip=not legacy)

                    def respond(req):
                        target.write_bytes(model.read_bytes())
                        return {"ok": False, "error":
                                f"Command '{command}' HAS RUN in SketchUp but its result could not be sent "
                                "(JSON::GeneratorError: bad encoding). Do not run it again; "
                                "call model_info/selection_info to check."}

                    results, calls = self.call([("save_model", opts)], respond)
                    self.assertEqual([q["cmd"] for q in calls], [command])
                    self.error(results[0], "Save outcome unknown")
                    self.assertEqual(target.read_bytes(), model.read_bytes())
                    if existing:
                        backup = Path(text(results[0]).split("Pre-save backup: ")[-1])
                        self.assertEqual(backup.read_bytes(), b"previous model")

    def test_save_preserves_a_redirected_destination(self):
        from test_sketchup_mcp import _make_synthetic_skp

        for reply_ok in (False, True):
            for mode in ("directory", "link", "hardlink"):
                with self.subTest(mode=mode, reply_ok=reply_ok):
                    dest = self.home / f"{mode}-{reply_ok}"
                    dest.mkdir()
                    target = dest / "model.skp"
                    target.write_bytes(b"original")
                    other = self.home / (dest.name + "-other")
                    other.mkdir()
                    external = other / target.name
                    _make_synthetic_skp(external, "26.0.428")
                    independent = external.read_bytes()

                    def respond(q):
                        self.assertEqual(q["cmd"], "save_model")
                        if mode == "directory":
                            dest.rename(self.home / (dest.name + "-moved"))
                            dest.symlink_to(other, target_is_directory=True)
                        else:
                            target.unlink()
                            if mode == "hardlink":
                                os.link(external, target)
                            else:
                                target.symlink_to(external)
                        if reply_ok:
                            return success({"ok": True, "path": str(target)})
                        return {"ok": False, "error": "save failed"}

                    results, calls = self.call([("save_model", dict(path=str(target), overwrite=True))], respond)
                    self.assertEqual(len(calls), 1)
                    self.error(results[0], "Save destination changed")
                    self.assertEqual(external.read_bytes(), independent)
                    self.assertTrue(external.samefile(target))
                    backup = Path(text(results[0]).split("Pre-save backup: ")[-1])
                    self.assertEqual(backup.read_bytes(), b"original")

    def test_save_definite_failure_and_corrupt_completed_save_still_roll_back(self):
        for label in ("bridge", "receipt", "corrupt"):
            for existing in (False, True):
                with self.subTest(label=label, existing=existing):
                    root = self.home / (label + str(existing))
                    target = root / "nested" / "m.skp"
                    if existing:
                        target.parent.mkdir(parents=True)
                        target.write_bytes(b"original")

                    def respond(q):
                        target.write_bytes(b"partial")
                        if label == "bridge":
                            return {"ok": False, "error": "write failed"}
                        return success({"ok": label == "corrupt", "path": str(target)})

                    results, calls = self.call(
                        [("save_model", dict(path=str(target), overwrite=existing))], respond)
                    self.assertEqual([q["cmd"] for q in calls], ["save_model"])
                    self.assertTrue(results[0].get("isError"))
                    self.assertNotIn("outcome unknown", text(results[0]))
                    if existing:
                        self.assertEqual(target.read_bytes(), b"original")
                    else:
                        self.assertFalse(root.exists())
                    self.assertEqual(list(self.scratch.iterdir()), [])

    def test_save_lost_compatibility_proxy_reply_does_not_undo_a_write(self):
        import sys
        # A local stdio substitute for the opt-in upstream process. No Node
        # installation, desktop or external socket is involved.
        self.no_node = Path(sys.executable)
        stub = self.home / "proxy.py"
        stub.write_text("""
import json, sys
from pathlib import Path
for line in sys.stdin:
    req = json.loads(line)
    if 'id' not in req:
        continue
    if req['method'] == 'tools/call':
        target = Path(req['params']['arguments']['path'])
        target.write_bytes(b'new bytes')
        with open('dispatched', 'a') as f:
            f.write('1')
        break
    print(json.dumps({'jsonrpc':'2.0', 'id':req['id'], 'result':{}}), flush=True)
""")
        target = self.home / "model.skp"
        target.write_bytes(b"old bytes")
        results, calls = self.call(
            [("save_model", dict(path=str(target), overwrite=True))], lambda q: success({}),
            SKETCHUP_MCP_UPSTREAM=str(stub))
        self.assertFalse(calls)
        self.assertEqual((self.home / "dispatched").read_text(), "1")
        self.error(results[0], "Save outcome unknown")
        self.assertEqual(target.read_bytes(), b"new bytes")
        backup = Path(text(results[0]).split("Pre-save backup: ")[-1])
        self.assertEqual(backup.read_bytes(), b"old bytes")
