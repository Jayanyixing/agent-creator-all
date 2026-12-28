"""Comprehensive regression tests for the native Rust SketchUp headless + desktop dual-engine MCP server."""
import ctypes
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


def _find_sketchup_framework() -> Path | None:
    apps = Path("/Applications")
    if apps.is_dir():
        cands = []
        for entry in apps.iterdir():
            if entry.is_dir() and entry.name.startswith("SketchUp "):
                rest = entry.name[len("SketchUp "):]
                if rest.isdigit():
                    fw = entry / "SketchUp.app/Contents/Frameworks/SketchUpAPI.framework/SketchUpAPI"
                    if fw.is_file():
                        cands.append((int(rest), fw))
        if cands:
            cands.sort(reverse=True)
            return cands[0][1]
    fb = Path("/Library/Frameworks/SketchUpAPI.framework/SketchUpAPI")
    return fb if fb.is_file() else None


SKETCHUP_FW = _find_sketchup_framework()


def _make_synthetic_skp(dest: Path, version: str = "26.0.428", *, include_zip: bool = True, include_thumb: bool = True) -> None:
    hdr = f"\ufeff\u0effSketchUp Model\ufeff{{{version}}}VFF".encode("utf-16-le")
    if not include_zip:
        dest.write_bytes(hdr + b"\x00" * 4096)
        return
    with tempfile.NamedTemporaryFile(suffix=".zip", delete=False) as tf:
        tmp_zip = Path(tf.name)
    try:
        with zipfile.ZipFile(tmp_zip, "w", compression=zipfile.ZIP_STORED) as zf:
            zf.writestr("model.dat", b"SKP_PAYLOAD" * 200)
            if include_thumb:
                zf.writestr("meta/preview_thumbnail.png", b"\x89PNG\r\n\x1a\n" + b"\x00" * 32)
        dest.write_bytes(hdr + tmp_zip.read_bytes())
    finally:
        tmp_zip.unlink(missing_ok=True)


def _build_scene_and_section_fixture(skp_path: Path) -> dict:
    """Create a real .skp using SketchUpAPI.framework with:
    - A layer 'DefHiddenTag' whose default scene behavior is Hidden and current visibility is False.
    - A box (6 faces, 12 edges) inside a component placed on 'DefHiddenTag'.
    - A standalone tagged edge group on 'EdgeTag' (10 edges).
    - A horizontal section plane at z = 1200 mm (47.244 in).
    - An unused material 'UnusedMat' (for purge_unused reporting check).
    - Three scenes:
      1. 'KeepDefaultHidden' (use_hidden_layers=True, DefHiddenTag NOT in SUSceneGetLayers) -> hidden
      2. 'ShowInScene'       (use_hidden_layers=True, DefHiddenTag IN SUSceneGetLayers)     -> visible
      3. 'CameraOnly'        (use_hidden_layers=False)                                      -> inherits current (hidden)
    Also returns ground truth from native SUSceneActivate.
    """
    assert SKETCHUP_FW is not None
    lib = ctypes.CDLL(str(SKETCHUP_FW))
    lib.SUInitialize()
    try:
        class SUPoint3D(ctypes.Structure):
            _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double), ("z", ctypes.c_double)]

        class SUVector3D(ctypes.Structure):
            _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double), ("z", ctypes.c_double)]

        class SUPlane3D(ctypes.Structure):
            _fields_ = [("a", ctypes.c_double), ("b", ctypes.c_double), ("c", ctypes.c_double), ("d", ctypes.c_double)]

        model = ctypes.c_void_p(0)
        assert lib.SUModelCreate(ctypes.byref(model)) == 0

        # Add layers
        l_hid = ctypes.c_void_p(0)
        l_edge = ctypes.c_void_p(0)
        assert lib.SULayerCreate(ctypes.byref(l_hid)) == 0
        assert lib.SULayerSetName(l_hid, b"DefHiddenTag") == 0
        assert lib.SULayerCreate(ctypes.byref(l_edge)) == 0
        assert lib.SULayerSetName(l_edge, b"EdgeTag") == 0
        layers_arr = (ctypes.c_void_p * 2)(l_hid.value, l_edge.value)
        assert lib.SUModelAddLayers(model, 2, layers_arr) == 0

        # Re-fetch model layers
        nl = ctypes.c_size_t(0)
        lib.SUModelGetNumLayers(model, ctypes.byref(nl))
        ls = (ctypes.c_void_p * nl.value)()
        gl = ctypes.c_size_t(0)
        lib.SUModelGetLayers(model, nl.value, ls, ctypes.byref(gl))
        l_hid = ctypes.c_void_p(ls[gl.value - 2])
        l_edge = ctypes.c_void_p(ls[gl.value - 1])
        assert lib.SULayerSetSceneBehavior(l_hid, 1, 0) == 0  # Default Hidden
        assert lib.SULayerSetVisibility(l_hid, False) == 0
        assert lib.SULayerSetVisibility(l_edge, True) == 0

        # Unused material
        mat = ctypes.c_void_p(0)
        assert lib.SUMaterialCreate(ctypes.byref(mat)) == 0
        assert lib.SUMaterialSetName(mat, b"UnusedMat") == 0
        mats_arr = (ctypes.c_void_p * 1)(mat.value)
        assert lib.SUModelAddMaterials(model, 1, mats_arr) == 0

        # Create component definition with a 1-face quad (2 triangles) and put instance on DefHiddenTag
        cdef = ctypes.c_void_p(0)
        assert lib.SUComponentDefinitionCreate(ctypes.byref(cdef)) == 0
        assert lib.SUComponentDefinitionSetName(cdef, b"BoxDef") == 0
        cdefs_arr = (ctypes.c_void_p * 1)(cdef.value)
        assert lib.SUModelAddComponentDefinitions(model, 1, cdefs_arr) == 0

        # Re-fetch def from model
        nd = ctypes.c_size_t(0)
        lib.SUModelGetNumComponentDefinitions(model, ctypes.byref(nd))
        defs = (ctypes.c_void_p * nd.value)()
        gd = ctypes.c_size_t(0)
        lib.SUModelGetComponentDefinitions(model, nd.value, defs, ctypes.byref(gd))
        cdef = ctypes.c_void_p(defs[0])
        d_ents = ctypes.c_void_p(0)
        lib.SUComponentDefinitionGetEntities(cdef, ctypes.byref(d_ents))

        quad = (SUPoint3D * 4)(
            SUPoint3D(0.0, 0.0, 0.0),
            SUPoint3D(40.0, 0.0, 0.0),
            SUPoint3D(40.0, 40.0, 0.0),
            SUPoint3D(0.0, 40.0, 0.0),
        )
        face = ctypes.c_void_p(0)
        assert lib.SUFaceCreateSimple(ctypes.byref(face), quad, 4) == 0
        f_arr = (ctypes.c_void_p * 1)(face.value)
        assert lib.SUEntitiesAddFaces(d_ents, 1, f_arr) == 0

        inst = ctypes.c_void_p(0)
        assert lib.SUComponentDefinitionCreateInstance(cdef, ctypes.byref(inst)) == 0
        root_ents = ctypes.c_void_p(0)
        lib.SUModelGetEntities(model, ctypes.byref(root_ents))
        assert lib.SUEntitiesAddInstance(root_ents, inst, None) == 0
        lib.SUComponentInstanceToDrawingElement.restype = ctypes.c_void_p
        lib.SUComponentInstanceToDrawingElement.argtypes = [ctypes.c_void_p]
        inst_de = ctypes.c_void_p(lib.SUComponentInstanceToDrawingElement(inst))
        assert lib.SUDrawingElementSetLayer(inst_de, l_hid) == 0

        # Add 10 standalone edges on EdgeTag
        lib.SUEdgeToDrawingElement.restype = ctypes.c_void_p
        lib.SUEdgeToDrawingElement.argtypes = [ctypes.c_void_p]
        edge_handles = (ctypes.c_void_p * 10)()
        for idx in range(10):
            ed = ctypes.c_void_p(0)
            p0 = SUPoint3D(float(idx * 10), 100.0, 0.0)
            p1 = SUPoint3D(float(idx * 10 + 5), 100.0, 0.0)
            assert lib.SUEdgeCreate(ctypes.byref(ed), ctypes.byref(p0), ctypes.byref(p1)) == 0
            ed_de = ctypes.c_void_p(lib.SUEdgeToDrawingElement(ed))
            assert lib.SUDrawingElementSetLayer(ed_de, l_edge) == 0
            edge_handles[idx] = ed.value
        assert lib.SUEntitiesAddEdges(root_ents, 10, edge_handles) == 0

        # Add a horizontal section plane at z = 1200 mm (47.244094488 in): 0x + 0y - 1z + 47.244094488 = 0
        sp = ctypes.c_void_p(0)
        assert lib.SUSectionPlaneCreate(ctypes.byref(sp)) == 0
        assert lib.SUSectionPlaneSetName(sp, b"Level1Cut") == 0
        pl = SUPlane3D(0.0, 0.0, -1.0, 1200.0 / 25.4)
        assert lib.SUSectionPlaneSetPlane(sp, ctypes.byref(pl)) == 0
        sp_arr = (ctypes.c_void_p * 1)(sp.value)
        assert lib.SUEntitiesAddSectionPlanes(root_ents, 1, sp_arr) == 0

        # Put DefHiddenTag inside a parent LayerFolder so folder-level hiding is also tested
        folder = ctypes.c_void_p(0)
        assert lib.SULayerFolderCreate(ctypes.byref(folder), b"ParentFolder") == 0
        assert lib.SUModelAddLayerFolder(model, folder) == 0
        assert lib.SULayerFolderSetVisibility(folder, True) == 0
        assert lib.SULayerFolderAddLayer(folder, l_hid) == 0

        # Create 4 scenes with real cameras
        s1, s2, s3, s4 = ctypes.c_void_p(0), ctypes.c_void_p(0), ctypes.c_void_p(0), ctypes.c_void_p(0)
        for sc, nm in (
            (s1, b"KeepDefaultHidden"),
            (s2, b"ShowInScene"),
            (s3, b"CameraOnly"),
            (s4, b"ShowTagHideFolder"),
        ):
            assert lib.SUSceneCreate(ctypes.byref(sc)) == 0
            assert lib.SUSceneSetName(sc, nm) == 0
            cam = ctypes.c_void_p(0)
            assert lib.SUCameraCreate(ctypes.byref(cam)) == 0
            eye = SUPoint3D(100.0, -100.0, 100.0)
            tgt = SUPoint3D(20.0, 20.0, 0.0)
            up = SUVector3D(0.0, 0.0, 1.0)
            assert lib.SUCameraSetOrientation(cam, ctypes.byref(eye), ctypes.byref(tgt), ctypes.byref(up)) == 0
            assert lib.SUSceneSetCamera(sc, cam) == 0
            lib.SUCameraRelease(ctypes.byref(cam))
        scs = (ctypes.c_void_p * 4)(s1.value, s2.value, s3.value, s4.value)
        assert lib.SUModelAddScenes(model, 4, scs) == 0

        # Re-fetch scenes from model before configuring flags/layers
        slist = (ctypes.c_void_p * 4)()
        gs = ctypes.c_size_t(0)
        lib.SUModelGetScenes(model, 4, slist, ctypes.byref(gs))
        s1, s2, s3, s4 = [ctypes.c_void_p(slist[i]) for i in range(4)]
        for sc in (s1, s2, s3, s4):
            assert lib.SUSceneSetUseCamera(sc, True) == 0
        assert lib.SUSceneSetUseHiddenLayers(s1, True) == 0
        assert lib.SUSceneSetUseHiddenLayers(s2, True) == 0
        assert lib.SUSceneAddLayer(s2, l_hid) == 0  # toggle default-hidden -> VISIBLE
        assert lib.SUSceneSetUseHiddenLayers(s3, False) == 0  # camera-only -> inherits current (hidden)
        assert lib.SUSceneSetUseHiddenLayers(s4, True) == 0
        assert lib.SUSceneAddLayer(s4, l_hid) == 0  # tag itself visible, BUT...
        assert lib.SUSceneAddLayerFolder(s4, folder) == 0  # ...parent folder hidden in scene!

        # Record ground truth via native SUSceneActivate from starting (tag vis=False, folder vis=True)
        truth = {}
        for name, sc in (
            ("KeepDefaultHidden", s1),
            ("ShowInScene", s2),
            ("CameraOnly", s3),
            ("ShowTagHideFolder", s4),
        ):
            lib.SULayerSetVisibility(l_hid, False)
            lib.SULayerFolderSetVisibility(folder, True)
            lib.SUSceneActivate(sc)
            v = ctypes.c_bool()
            fv = ctypes.c_bool()
            lib.SULayerGetVisibility(l_hid, ctypes.byref(v))
            lib.SULayerFolderGetVisibility(folder, ctypes.byref(fv))
            truth[name] = bool(v.value and fv.value)

        # Reset model current state to DefHiddenTag visible=False, folder visible=True before saving!
        lib.SULayerSetVisibility(l_hid, False)
        lib.SULayerFolderSetVisibility(folder, True)
        assert lib.SUModelSaveToFileWithVersion(model, str(skp_path).encode("utf-8"), 14) == 0
        lib.SUModelRelease(ctypes.byref(model))
        return truth
    finally:
        lib.SUTerminate()


def _run_mcp_session(bin_path: Path, requests: list[dict], *, env: dict) -> list[dict]:
    payload = "\n".join(json.dumps(r) for r in requests) + "\n"
    proc = subprocess.run(
        [str(bin_path)],
        input=payload,
        env=env,
        text=True,
        encoding="utf-8",
        capture_output=True,
        timeout=30,
    )
    if proc.returncode != 0:
        raise AssertionError(f"MCP server exited {proc.returncode}:\nstdout={proc.stdout}\nstderr={proc.stderr}")
    return [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]


@unittest.skipUnless(Path(CARGO).is_file(), "requires Rust cargo toolchain")
class SketchUpRustMCPTest(unittest.TestCase):
    bin_path: Path = ROOT / SU / "target/debug/sketchup-mcp-rs"

    @classmethod
    def setUpClass(cls):
        cls.cargo_env = dict(os.environ, PATH=f"{Path.home() / '.cargo/bin'}:{os.environ.get('PATH', '')}")
        # Always build from the current checkout so tests never bind to a stale global binary.
        proc = subprocess.run(
            [CARGO, "build", "--manifest-path", str(ROOT / SU / "Cargo.toml")],
            env=cls.cargo_env,
            capture_output=True,
            text=True,
            timeout=180,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"cargo build failed:\n{proc.stdout}\n{proc.stderr}")
        if not cls.bin_path.is_file():
            raise RuntimeError(f"Expected built binary at {cls.bin_path}")

    def test_rust_unit_tests_and_fmt(self):
        proc = subprocess.run(
            [CARGO, "test", "--manifest-path", str(ROOT / SU / "Cargo.toml")],
            env=self.cargo_env,
            capture_output=True,
            text=True,
            timeout=120,
        )
        self.assertEqual(proc.returncode, 0, f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}")

        fmt = subprocess.run(
            [CARGO, "fmt", "--manifest-path", str(ROOT / SU / "Cargo.toml"), "--", "--check"],
            env=self.cargo_env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(fmt.returncode, 0, f"cargo fmt --check failed:\n{fmt.stdout}\n{fmt.stderr}")

    def test_p1_thumbnail_extraction_safety_and_audit_hardening(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            skp = root / "测试模型 01.skp"
            _make_synthetic_skp(skp, "26.0.428")
            orig_bytes = skp.read_bytes()

            # 1. Corrupt 2026 header with zero body must FAIL audit even with --expected-version 2026 --require-thumbnail
            corrupt = root / "corrupt_2026.skp"
            _make_synthetic_skp(corrupt, "26.0.428", include_zip=False)
            p_bad = subprocess.run(
                [str(self.bin_path), "audit", str(corrupt), "--expected-version", "2026", "--require-thumbnail"],
                capture_output=True, text=True, encoding="utf-8", timeout=15,
            )
            self.assertEqual(p_bad.returncode, 1, p_bad.stdout)
            bad_rep = json.loads(p_bad.stdout)
            self.assertFalse(bad_rep["ok"])
            fail_codes = {c["code"] for c in bad_rep["checks"] if c["status"] == "FAIL"}
            self.assertIn("missing_zip_container", fail_codes)
            self.assertIn("missing_thumbnail", fail_codes)

            # 2. Extract thumbnail refuses same path, symlink, hardlink, and existing target when overwrite=false
            sym = root / "sym.png"
            sym.symlink_to(skp)
            hard = root / "hard.png"
            os.link(skp, hard)
            existing = root / "existing.png"
            existing.write_bytes(b"KEEP_EXISTING")

            env_headless = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs"))
            env_headless.pop("SKETCHUP_MCP_ENHANCED", None)
            out_ok = root / "thumb_ok.png"

            resps = _run_mcp_session(
                self.bin_path,
                [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
                    {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "skp_headless_extract_thumbnail", "arguments": {"path": str(skp), "output_path": str(skp), "overwrite": True}}},
                    {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "skp_headless_extract_thumbnail", "arguments": {"path": str(skp), "output_path": str(sym), "overwrite": True}}},
                    {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "skp_headless_extract_thumbnail", "arguments": {"path": str(skp), "output_path": str(hard), "overwrite": True}}},
                    {"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "skp_headless_extract_thumbnail", "arguments": {"path": str(skp), "output_path": str(existing), "overwrite": False}}},
                    {"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "skp_headless_extract_thumbnail", "arguments": {"path": str(skp), "output_path": str(out_ok), "overwrite": False}}},
                ],
                env=env_headless,
            )
            by_id = {r["id"]: r for r in resps}
            tools = by_id[2]["result"]["tools"]
            names = [t["name"] for t in tools]
            self.assertIn("skp_headless_extract_thumbnail", names)
            info_tool = next(t for t in tools if t["name"] == "skp_headless_info")
            self.assertNotIn("extract_thumbnail", info_tool["inputSchema"]["properties"])

            for bad_id in (3, 4, 5, 6):
                self.assertTrue(by_id[bad_id]["result"].get("isError"), f"id={bad_id} should fail: {by_id[bad_id]}")
            self.assertEqual(skp.read_bytes(), orig_bytes, "Input .skp must remain byte-identical!")
            self.assertEqual(existing.read_bytes(), b"KEEP_EXISTING", "Existing target must remain untouched when overwrite=false!")

            self.assertFalse(by_id[7]["result"].get("isError", False), by_id[7])
            self.assertTrue(out_ok.is_file() and out_ok.read_bytes().startswith(b"\x89PNG"))

    @unittest.skipUnless(SKETCHUP_FW is not None, "requires SketchUpAPI.framework on macOS")
    def test_p1_p2_real_c_api_scene_visibility_export_overwrite_edges_section_and_save(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            skp = root / "scene_fixture.skp"
            truth = _build_scene_and_section_fixture(skp)
            self.assertEqual(
                truth,
                {
                    "KeepDefaultHidden": False,
                    "ShowInScene": True,
                    "CameraOnly": False,
                    "ShowTagHideFolder": False,
                },
            )

            env_headless = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs"))
            env_headless.pop("SKETCHUP_MCP_ENHANCED", None)

            # 1. Verify skp_headless_info propagates expected_version mismatch as isError=true (and CLI exit code 1)
            p_info_bad = subprocess.run(
                [str(self.bin_path), "info", str(skp), "--expected-version", "2018"],
                capture_output=True, text=True, encoding="utf-8", timeout=30,
            )
            self.assertEqual(p_info_bad.returncode, 1, p_info_bad.stdout)
            self.assertFalse(json.loads(p_info_bad.stdout)["ok"])

            # 2. Verify scene visibility parity in skp_headless_scenes, skp_headless_export_obj, and _cameras.json
            out_dir = root / "exports"
            resps = _run_mcp_session(
                self.bin_path,
                [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "skp_headless_info", "arguments": {"path": str(skp), "expected_version": "2018"}}},
                    {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "skp_headless_scenes", "arguments": {"path": str(skp), "include_hidden_tags": True}}},
                    {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "skp_headless_export_obj", "arguments": {"path": str(skp), "folder": str(out_dir / "s1"), "name": "s1", "scene": "KeepDefaultHidden"}}},
                    {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "skp_headless_export_obj", "arguments": {"path": str(skp), "folder": str(out_dir / "s2"), "name": "s2", "scene": "ShowInScene"}}},
                    {"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "skp_headless_export_obj", "arguments": {"path": str(skp), "folder": str(out_dir / "s3"), "name": "s3", "scene": "CameraOnly"}}},
                    {"jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": {"name": "skp_headless_export_obj", "arguments": {"path": str(skp), "folder": str(out_dir / "s4"), "name": "s4", "scene": "ShowTagHideFolder"}}},
                    {"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "skp_headless_tags_materials", "arguments": {"path": str(skp)}}},
                    {"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {"name": "skp_headless_find", "arguments": {"path": str(skp), "type": "SectionPlane", "within_bounds_mm": [0, 0, 5000, 1000, 1000, 6000]}}},
                    {"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": "skp_headless_find", "arguments": {"path": str(skp), "type": "SectionPlane", "within_bounds_mm": [5000, 5000, 0, 6000, 6000, 2000]}}},
                    {"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "skp_headless_save_version", "arguments": {"path": str(skp), "output_path": str(root / "v2020.skp"), "version": "2020", "purge_unused": True}}},
                ],
                env=env_headless,
            )
            by_id = {r["id"]: r for r in resps}

            # P1-4: MCP skp_headless_info marks isError=true on version mismatch while retaining full JSON
            self.assertTrue(by_id[2]["result"].get("isError"))
            info_err_payload = json.loads(by_id[2]["result"]["content"][0]["text"])
            self.assertFalse(info_err_payload["ok"])
            self.assertFalse(info_err_payload["audit"]["ok"])

            # P1-2: Scene list hidden_tags matches native SUSceneActivate
            sc_data = json.loads(by_id[3]["result"]["content"][0]["text"])
            by_sc = {s["name"]: s for s in sc_data["scenes"]}
            self.assertIn("DefHiddenTag", by_sc["KeepDefaultHidden"]["hidden_tags"])
            self.assertNotIn("DefHiddenTag", by_sc["ShowInScene"]["hidden_tags"])
            self.assertIn("DefHiddenTag", by_sc["CameraOnly"]["hidden_tags"])
            self.assertIn("DefHiddenTag", by_sc["ShowTagHideFolder"]["hidden_tags"])

            # P1-2: Export face counts match native SUSceneActivate (0, 1, 0, 0)
            exp1 = json.loads(by_id[4]["result"]["content"][0]["text"])
            exp2 = json.loads(by_id[5]["result"]["content"][0]["text"])
            exp3 = json.loads(by_id[6]["result"]["content"][0]["text"])
            exp4 = json.loads(by_id[11]["result"]["content"][0]["text"])
            self.assertEqual(exp1["faces_exported"], 0)
            self.assertEqual(exp2["faces_exported"], 1)
            self.assertEqual(exp3["faces_exported"], 0)
            self.assertEqual(exp4["faces_exported"], 0)

            # P1-2: _cameras.json hidden_tags matches too
            cams = json.loads(Path(exp2["files"]["cameras"]).read_text(encoding="utf-8"))
            cams_by_name = {c["name"]: c for c in cams}
            self.assertIn("DefHiddenTag", cams_by_name["KeepDefaultHidden"]["hidden_tags"])
            self.assertNotIn("DefHiddenTag", cams_by_name["ShowInScene"]["hidden_tags"])
            self.assertIn("DefHiddenTag", cams_by_name["CameraOnly"]["hidden_tags"])
            self.assertIn("DefHiddenTag", cams_by_name["ShowTagHideFolder"]["hidden_tags"])

            # P1-3: Companion file conflict protection when overwrite=false + path traversal rejection
            protected_dir = root / "protected_export"
            protected_dir.mkdir()
            sentinels = {
                protected_dir / "demo.mtl": b"KEEP_MTL",
                protected_dir / "demo_cameras.json": b"KEEP_CAMS",
                protected_dir / "demo_lights.json": b"KEEP_LIGHTS",
                protected_dir / "demo_sun.json": b"KEEP_SUN",
            }
            for fp, data in sentinels.items():
                fp.write_bytes(data)
            r_conf = _run_mcp_session(
                self.bin_path,
                [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "skp_headless_export_obj", "arguments": {"path": str(skp), "folder": str(protected_dir), "name": "demo", "overwrite": False}}},
                    {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "skp_headless_export_obj", "arguments": {"path": str(skp), "folder": str(protected_dir), "name": "../escape", "overwrite": True}}},
                ],
                env=env_headless,
            )
            r_by = {r["id"]: r for r in r_conf}
            self.assertTrue(r_by[2]["result"].get("isError"), "Should fail when companion files already exist")
            self.assertFalse((protected_dir / "demo.obj").exists())
            for fp, data in sentinels.items():
                self.assertEqual(fp.read_bytes(), data, f"{fp.name} was modified despite overwrite=false!")
            self.assertTrue(r_by[3]["result"].get("isError"), "Should reject path traversal in name")

            # P2-5: EdgeTag counts all 10 edges
            tm = json.loads(by_id[7]["result"]["content"][0]["text"])
            edge_tag = next(t for t in tm["tags"] if t["name"] == "EdgeTag")
            self.assertEqual(edge_tag["entity_count"], 10)
            self.assertIn("Edge", tm["counted_entity_types"])

            # P2-6: SectionPlane respects within_bounds_mm
            far = json.loads(by_id[8]["result"]["content"][0]["text"])
            hit = json.loads(by_id[9]["result"]["content"][0]["text"])
            self.assertEqual(far["returned"], 0)
            self.assertEqual(hit["returned"], 1)

            # P2-7 + P1-4: save_version verifies 2020 header and explicitly reports skipped purge_unused_materials on API 14.0
            sv = json.loads(by_id[10]["result"]["content"][0]["text"])
            self.assertTrue(sv["ok"])
            self.assertTrue(sv["version_verified"])
            self.assertTrue(sv["skp_header_version"].startswith("20."))
            if sv["api_version"] == "14.0":
                self.assertEqual(sv["operations"]["purge_unused_materials"]["status"], "skipped")
                self.assertTrue(any(s["operation"] == "purge_unused_materials" for s in sv["skipped_operations"]))

    @unittest.skipUnless(NODE, "requires Node.js for mock upstream desktop protocol tests")
    def test_p1_p2_desktop_proxy_protocols_undo_ensure_sun_passthrough_and_recovery(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            state_file = root / "mock_state.json"
            state_file.write_text(json.dumps({"inits": 0, "undo_calls": 0, "runs": 0}), encoding="utf-8")
            blocked_sun = root / "scene_sun.json"
            blocked_sun.mkdir()  # Make target sun JSON path a directory so write fails!

            mock_upstream = root / "mock_upstream.mjs"
            mock_upstream.write_text(
                f"""
import fs from 'node:fs';
import readline from 'node:readline';

const STATE = {json.dumps(str(state_file))};
const MODE = process.env.MOCK_MODE || 'normal';
function bump(key) {{
  const s = JSON.parse(fs.readFileSync(STATE, 'utf8'));
  s[key] = (s[key] || 0) + 1;
  fs.writeFileSync(STATE, JSON.stringify(s));
  return s[key];
}}

const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});
rl.on('line', (line) => {{
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  if (msg.method === 'initialize') {{
    const n = bump('inits');
    if (MODE === 'strict_init' && n > 1) {{
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, error: {{ code: -32600, message: 'Duplicate initialize' }} }}) + '\\n');
      return;
    }}
    process.stdout.write(JSON.stringify({{
      jsonrpc: '2.0', id: msg.id,
      result: {{ protocolVersion: '2025-03-26', serverInfo: {{ name: 'sketchup', version: '1.10.0' }}, capabilities: {{ tools: {{}} }}, instructions: 'stock' }}
    }}) + '\\n');
  }} else if (msg.method === 'tools/list') {{
    process.stdout.write(JSON.stringify({{
      jsonrpc: '2.0', id: msg.id,
      result: {{ tools: [
        {{ name: 'ping', description: 'ping', inputSchema: {{ type: 'object', properties: {{}} }} }},
        {{ name: 'run_ruby', description: 'ruby', inputSchema: {{ type: 'object', properties: {{ code: {{ type: 'string' }} }} }} }},
        {{ name: 'undo', description: 'undo', inputSchema: {{ type: 'object', properties: {{}} }} }},
        {{ name: 'open_model', description: 'open', inputSchema: {{ type: 'object', properties: {{ path: {{ type: 'string' }} }} }} }},
        {{ name: 'model_info', description: 'info', inputSchema: {{ type: 'object', properties: {{}} }} }},
        {{ name: 'export_for_render', description: 'export', inputSchema: {{ type: 'object', properties: {{ folder: {{ type: 'string' }} }} }} }}
      ] }}
    }}) + '\\n');
  }} else if (msg.method === 'tools/call') {{
    const name = msg.params?.name;
    if (MODE === 'crash_once' && name === 'ping') {{
      const run = bump('runs');
      if (run === 1) process.exit(1);
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ connected: true, model: 'Recovered' }}) }}] }} }}) + '\\n');
      return;
    }}
    if (name === 'ping') {{
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ isError: true, content: [{{ type: 'text', text: "undefined method `title' for nil:NilClass" }}] }} }}) + '\\n');
    }} else if (name === 'open_model') {{
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ isError: true, content: [{{ type: 'text', text: 'Failed to open model' }}] }} }}) + '\\n');
    }} else if (name === 'model_info') {{
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ isError: true, content: [{{ type: 'text', text: 'No active model' }}] }} }}) + '\\n');
    }} else if (name === 'run_ruby') {{
      const code = msg.params?.arguments?.code || '';
      if (code.includes('Sketchup.undo')) {{
        // Simulate undo executed inside SketchUp, but missing JSON sentinel receipt!
        process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ stdout: '' }}) }}] }} }}) + '\\n');
      }} else if (code.includes('__shadow_read')) {{
        process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ stdout: '__SU_ENH_JSON__' + JSON.stringify({{ display: true, sun_elevation_deg: 45, sun_azimuth_deg: 180, time_local_iso: '2026-06-21T12:00:00' }}) }}) }}] }} }}) + '\\n');
      }}
    }} else if (name === 'undo') {{
      bump('undo_calls');
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: '{{"ok":true}}' }}] }} }}) + '\\n');
    }} else if (name === 'export_for_render') {{
      const obj = {json.dumps(str(root / "scene.obj"))};
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ ok: true, files: {{ obj }} }}) }}] }} }}) + '\\n');
    }}
  }}
}});
rl.on('close', () => process.exit(0));
""",
                encoding="utf-8",
            )

            base_env = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(mock_upstream), SKETCHUP_MCP_NODE=NODE)
            base_env.pop("SKETCHUP_MCP_ENHANCED", None)

            # A. P1-5 (undo no double call) + P2-1 (ensure_sketchup checks open_model failure) + P2-2 (sun write failure not published)
            resps = _run_mcp_session(
                self.bin_path,
                [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "undo", "arguments": {}}},
                    {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "ensure_sketchup", "arguments": {"path": "/tmp/nonexistent.skp"}}},
                    {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "export_for_render", "arguments": {"folder": str(root)}}},
                ],
                env=base_env,
            )
            by_id = {r["id"]: r for r in resps}
            self.assertTrue(by_id[2]["result"].get("isError"), "Missing undo receipt must surface error")
            self.assertEqual(json.loads(state_file.read_text())["undo_calls"], 0, "Must NEVER double-call upstream undo!")
            self.assertTrue(by_id[3]["result"].get("isError"), "ensure_sketchup must propagate open_model failure")
            efr = json.loads(by_id[4]["result"]["content"][0]["text"])
            self.assertNotIn("sun", efr["files"], "Failed sun JSON write must NOT be published in files.sun")
            self.assertTrue(any("failed to write" in n.lower() for n in efr.get("notes", [])))

            # B. P2-3: Passthrough mode (SKETCHUP_MCP_ENHANCED=0) sends initialize exactly ONCE
            state_file.write_text(json.dumps({"inits": 0, "undo_calls": 0, "runs": 0}), encoding="utf-8")
            pass_env = dict(base_env, SKETCHUP_MCP_ENHANCED="0", MOCK_MODE="strict_init")
            pass_resps = _run_mcp_session(
                self.bin_path,
                [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
                ],
                env=pass_env,
            )
            p_by = {r["id"]: r for r in pass_resps}
            self.assertNotIn("error", p_by[1], f"Passthrough initialize failed: {p_by[1]}")
            self.assertEqual(json.loads(state_file.read_text())["inits"], 1, "Passthrough must send initialize once")
            pass_names = [t["name"] for t in p_by[2]["result"]["tools"]]
            self.assertNotIn("skp_headless_info", pass_names)
            self.assertNotIn("capture_views", pass_names)

            # C. P2-4: Upstream crash mid-session resets connection so next request reconnects cleanly
            state_file.write_text(json.dumps({"inits": 0, "undo_calls": 0, "runs": 0}), encoding="utf-8")
            crash_env = dict(base_env, MOCK_MODE="crash_once")
            crash_resps = _run_mcp_session(
                self.bin_path,
                [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "ping", "arguments": {}}},
                    {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "ping", "arguments": {}}},
                    {"jsonrpc": "2.0", "id": 4, "method": "tools/list", "params": {}},
                ],
                env=crash_env,
            )
            c_by = {r["id"]: r for r in crash_resps}
            self.assertTrue(c_by[2]["result"].get("isError"), "First ping should report crash cleanly")
            self.assertFalse(c_by[3]["result"].get("isError", False), f"Second ping should reconnect cleanly: {c_by[3]}")
            self.assertEqual(json.loads(c_by[3]["result"]["content"][0]["text"])["model"], "Recovered")
            reconnected_names = [t["name"] for t in c_by[4]["result"]["tools"]]
            self.assertIn("capture_views", reconnected_names)
            self.assertIn("skp_headless_info", reconnected_names)

    @unittest.skipUnless(shutil.which("rsync"), "requires rsync")
    def test_p2_install_sh_detects_rust_source_only_changes(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            profile = root / "非默认 目录"
            fake_bin = root / ".local/bin/sketchup-mcp-rs"
            fake_bin.parent.mkdir(parents=True)
            fake_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            fake_bin.chmod(0o755)
            env = dict(os.environ, HOME=str(root), CODEX_HOME=str(profile), XDG_STATE_HOME=str(root / "state"))

            subprocess.run(["bash", str(ROOT / "install.sh"), "--client", "codex"], env=env, check=True, capture_output=True, timeout=30)
            dst_su = profile / SKILL / "mcp/sketchup"
            self.assertTrue((dst_su / "Cargo.toml").is_file())
            self.assertFalse((dst_su / "target").exists())

            # Second identical install: binary exists & fingerprint unchanged -> no rebuild hint
            p_same = subprocess.run(["bash", str(ROOT / "install.sh"), "--client", "codex"], env=env, check=True, capture_output=True, text=True, encoding="utf-8", timeout=30)
            self.assertNotIn("build_and_install.sh", p_same.stdout)

            # Mutate ONLY src/main.rs in installed dir (leaving Cargo.toml identical) -> reinstall MUST trigger rebuild hint!
            (dst_su / "src/main.rs").write_text("// stale\n", encoding="utf-8")
            p_changed = subprocess.run(["bash", str(ROOT / "install.sh"), "--client", "codex"], env=env, check=True, capture_output=True, text=True, encoding="utf-8", timeout=30)
            self.assertIn("build_and_install.sh", p_changed.stdout)


if __name__ == "__main__":
    unittest.main()
