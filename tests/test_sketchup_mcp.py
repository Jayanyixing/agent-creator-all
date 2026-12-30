"""Comprehensive regression tests for the native Rust SketchUp headless + desktop dual-engine MCP server."""
from __future__ import annotations

import base64
import ctypes
import hashlib
import json
import os
from pathlib import Path
import queue
import runpy
import shutil
import struct
import subprocess
import tempfile
import threading
import time
import unittest
import zipfile
import zlib

from rust_checks import CARGO, build_binary

ROOT = Path(__file__).resolve().parents[1]
SKILL = Path("skills/agent-creator-mac")
NODE = shutil.which("node") or next(
    (
        p
        for p in (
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


def _png_chunk(ctype: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(ctype + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + ctype + data + struct.pack(">I", crc)


def _make_valid_png(width: int = 1, height: int = 1, rgba: bytes = b"\x11\x88\xff\xff") -> bytes:
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    raw_rows = b"".join(b"\x00" + rgba * width for _ in range(height))
    idat = zlib.compress(raw_rows)
    return (
        b"\x89PNG\r\n\x1a\n"
        + _png_chunk(b"IHDR", ihdr)
        + _png_chunk(b"IDAT", idat)
        + _png_chunk(b"IEND", b"")
    )


# Minimal valid 1x1 baseline JPEG (decodable by jpeg-decoder)
VALID_1X1_JPEG = base64.b64decode(
    "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYaHSUfGhsj"
    "HBYWICwgIyYnKSopGR8tMC0oMCUoKSj/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAAAP/EABQQAQAA"
    "AAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AP//Z"
)


def _make_synthetic_skp(
    dest: Path,
    version: str | None = "26.0.428",
    *,
    include_zip: bool = True,
    include_thumb: bool = True,
    thumb_bytes: bytes | None = None,
    fill_byte: bytes = b"\x00",
) -> None:
    ver_tok = f"{{{version}}}" if version is not None else "{not_a_ver}"
    hdr = f"\ufeff\u0effSketchUp Model\ufeff{ver_tok}VFF".encode("utf-16-le")
    if not include_zip:
        dest.write_bytes(hdr + fill_byte * 4096)
        return
    with tempfile.NamedTemporaryFile(suffix=".zip", delete=False) as tf:
        tmp_zip = Path(tf.name)
    try:
        with zipfile.ZipFile(tmp_zip, "w", compression=zipfile.ZIP_STORED) as zf:
            zf.writestr("model.dat", b"SKP_PAYLOAD" * 200)
            if include_thumb:
                zf.writestr(
                    "meta/preview_thumbnail.png",
                    thumb_bytes if thumb_bytes is not None else _make_valid_png(2, 2),
                )
        dest.write_bytes(hdr + tmp_zip.read_bytes())
    finally:
        tmp_zip.unlink(missing_ok=True)


def _build_scene_and_section_fixture(skp_path: Path, *, nesting: int = 0, copies: int = 1) -> dict:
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

        # Optional shared definitions exercise deep or very wide instance trees
        # without creating hundreds of thousands of physical SDK objects.
        for level in range(nesting):
            child = ctypes.c_void_p()
            assert lib.SUComponentDefinitionCreate(ctypes.byref(child)) == 0
            assert lib.SUComponentDefinitionSetName(child, f"Child{level}".encode()) == 0
            assert lib.SUModelAddComponentDefinitions(model, 1, ctypes.byref(child)) == 0
            for _ in range(copies):
                nested = ctypes.c_void_p()
                assert lib.SUComponentDefinitionCreateInstance(child, ctypes.byref(nested)) == 0
                assert lib.SUEntitiesAddInstance(d_ents, nested, None) == 0
            d_ents = ctypes.c_void_p()
            assert lib.SUComponentDefinitionGetEntities(child, ctypes.byref(d_ents)) == 0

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


def _build_visibility_fixture(path: Path) -> dict[str, int]:
    """Three faces, two distinct textures and a rotated LT fixture. Query native scene truth."""
    lib = ctypes.CDLL(str(SKETCHUP_FW))
    ref, pointer, real = ctypes.c_void_p, ctypes.byref, ctypes.c_double

    def call(name, *args):
        code = getattr(lib, name)(*args)
        assert code == 0, (name, code)

    def read(name, *args):
        value = ref()
        call(name, *args, pointer(value))
        return value

    def element(kind, value):
        convert = getattr(lib, f"SU{kind}ToDrawingElement")
        convert.restype = ref
        return ref(convert(value))

    def group(entities):
        item = read("SUGroupCreate")
        call("SUEntitiesAddGroup", entities, item)
        return item, read("SUGroupGetEntities", item)

    def face(entities):
        coords = (real * 12)(0, 0, 0, 40, 0, 0, 40, 5, 0, 0, 5, 0)
        item = ref()
        call("SUFaceCreateSimple", pointer(item), coords, 4)
        call("SUEntitiesAddFaces", entities, 1, pointer(item))
        return item

    lib.SUInitialize()
    model = read("SUModelCreate")
    try:
        root = read("SUModelGetEntities", model)
        top = face(root)
        light, light_entities = group(root)
        panel = face(light_entities)
        _, parent = group(root)
        nested, children = group(parent)
        face(children)
        tag = read("SULayerCreate")
        call("SULayerSetName", tag, b"LT-01")
        call("SUModelAddLayers", model, 1, pointer(tag))
        call("SUDrawingElementSetLayer", element("Group", light), tag)
        transform = (real * 16)(0, 2, 0, 0, -1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
        call("SUGroupSetTransform", light, pointer(transform))

        for i, (item, name) in enumerate([(top, b"Wood A"), (panel, b"wood_a")]):
            image = path.parent / f"color{i}.png"
            image.write_bytes(_make_valid_png(2, 2, bytes([255 * (1 - i), 0, 255 * i, 255])))
            mat = read("SUMaterialCreate")
            call("SUMaterialSetName", mat, name)
            texture = ref()
            call("SUTextureCreateFromFile", pointer(texture), os.fsencode(image), real(1), real(1))
            call("SUMaterialSetTexture", mat, texture)
            call("SUMaterialSetType", mat, 1)
            call("SUModelAddMaterials", model, 1, pointer(mat))
            call("SUFaceSetFrontMaterial", item, mat)

        elements = [element("Face", top), element("Group", light), element("Group", nested)]
        truth = {}
        for name, geometry, objects in [("[1]", True, False), ("Objects", False, True),
                                        ("Both", True, True), ("Show", False, True)]:
            scene = read("SUSceneCreate")
            call("SUSceneSetName", scene, name.encode())
            call("SUModelAddScenes", model, 1, pointer(scene))
            call("SUSceneSetUseHiddenGeometry", scene, geometry)
            call("SUSceneSetUseHiddenObjects", scene, objects)
            for item in elements:
                call("SUSceneSetDrawingElementHidden", scene, item, name != "Show")
                call("SUDrawingElementSetHidden", item, False)
            call("SUSceneActivate", scene)
            visible = 0
            for item in elements:
                hidden = ctypes.c_bool()
                call("SUDrawingElementGetHidden", item, pointer(hidden))
                visible += not hidden.value
            truth[name] = visible
        for item in elements:
            call("SUDrawingElementSetHidden", item, False)
        call("SUModelSaveToFileWithVersion", model, os.fsencode(path), 14)
        call("SUDrawingElementSetHidden", elements[-1], True)
        call("SUModelSaveToFileWithVersion", model, os.fsencode(path.with_name("nested.skp")), 14)
        return truth
    finally:
        lib.SUModelRelease(pointer(model))
        lib.SUTerminate()


class _McpSession:
    """Interactive stdio JSON-RPC MCP client with dedicated stdout/stderr reader threads.

    Continuously drains stdout and stderr in background threads so the child process can
    never deadlock on full OS pipe buffers (e.g. >64KB tools/list responses), while
    supporting both strict request-then-response sequencing and persistent multi-step
    sessions with clean stdin close and bounded subprocess wait.
    """

    def __init__(self, bin_path: Path, *, env: dict, timeout: float = 30.0) -> None:
        self.bin_path = bin_path
        self.timeout = timeout
        self._proc = subprocess.Popen(
            [str(bin_path)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            text=True,
            encoding="utf-8",
            bufsize=1,
        )
        assert self._proc.stdin is not None
        assert self._proc.stdout is not None
        assert self._proc.stderr is not None

        self._stdout_q: queue.Queue[str | None] = queue.Queue()
        self._buffered: list[dict] = []
        self._stderr_chunks: list[str] = []
        self._closed = False

        def _drain_stdout() -> None:
            assert self._proc.stdout is not None
            try:
                for line in self._proc.stdout:
                    self._stdout_q.put(line)
            except ValueError:
                pass
            finally:
                self._stdout_q.put(None)

        def _drain_stderr() -> None:
            assert self._proc.stderr is not None
            try:
                for line in self._proc.stderr:
                    self._stderr_chunks.append(line)
            except ValueError:
                pass

        self._out_thread = threading.Thread(target=_drain_stdout, daemon=True)
        self._err_thread = threading.Thread(target=_drain_stderr, daemon=True)
        self._out_thread.start()
        self._err_thread.start()

    @property
    def stderr_text(self) -> str:
        return "".join(self._stderr_chunks)

    def send(self, msg: dict) -> None:
        assert self._proc.stdin is not None
        self._proc.stdin.write(json.dumps(msg) + "\n")
        self._proc.stdin.flush()

    def recv_response(self, expected_id: object, *, timeout: float | None = None) -> dict:
        for idx, item in enumerate(self._buffered):
            if item.get("id") == expected_id:
                return self._buffered.pop(idx)
        deadline = time.monotonic() + (self.timeout if timeout is None else timeout)
        while True:
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise TimeoutError(
                    f"Timed out waiting for MCP response id={expected_id!r}\nstderr={self.stderr_text}"
                )
            try:
                line = self._stdout_q.get(timeout=rem)
            except queue.Empty as exc:
                raise TimeoutError(
                    f"Timed out waiting for MCP response id={expected_id!r}\nstderr={self.stderr_text}"
                ) from exc
            if line is None:
                rc = self._proc.poll()
                raise AssertionError(
                    f"MCP server closed stdout before responding to id={expected_id!r} (rc={rc})\n"
                    f"stderr={self.stderr_text}"
                )
            stripped = line.strip()
            if not stripped:
                continue
            parsed = json.loads(stripped)
            if parsed.get("id") == expected_id:
                return parsed
            self._buffered.append(parsed)

    def request(self, msg: dict, *, timeout: float | None = None) -> dict | None:
        self.send(msg)
        if "id" not in msg:
            return None
        return self.recv_response(msg["id"], timeout=timeout)

    def close(self, *, check_exit: bool = True, timeout: float = 15.0) -> int:
        if self._closed:
            return self._proc.returncode if self._proc.returncode is not None else 0
        self._closed = True
        try:
            if self._proc.stdin is not None and not self._proc.stdin.closed:
                self._proc.stdin.close()
        except OSError:
            pass
        try:
            rc = self._proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            self._proc.kill()
            self._proc.wait(timeout=5)
            self._out_thread.join(timeout=2)
            self._err_thread.join(timeout=2)
            for pipe in (self._proc.stdout, self._proc.stderr):
                try:
                    if pipe is not None and not pipe.closed:
                        pipe.close()
                except OSError:
                    pass
            raise AssertionError(
                f"MCP server failed to exit within {timeout}s after closing stdin\nstderr={self.stderr_text}"
            )
        self._out_thread.join(timeout=5)
        self._err_thread.join(timeout=5)
        for pipe in (self._proc.stdout, self._proc.stderr):
            try:
                if pipe is not None and not pipe.closed:
                    pipe.close()
            except OSError:
                pass
        if check_exit and rc != 0:
            raise AssertionError(f"MCP server exited {rc}:\nstderr={self.stderr_text}")
        return rc

    def __enter__(self) -> "_McpSession":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close(check_exit=(exc_type is None), timeout=15.0 if exc_type is None else 3.0)


def _run_mcp_session(
    bin_path: Path,
    requests: list[dict],
    *,
    env: dict,
    timeout: float = 30.0,
) -> list[dict]:
    responses: list[dict] = []
    with _McpSession(bin_path, env=env, timeout=timeout) as sess:
        for req in requests:
            resp = sess.request(req, timeout=timeout)
            if resp is not None:
                responses.append(resp)
    return responses


@unittest.skipUnless(CARGO, "requires cargo on PATH")
class SketchUpRustMCPTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.bin_path = build_binary("sketchup-mcp-rs")

    def test_version_matches_server_info(self):
        # P2-E: --version and MCP serverInfo.version embed git short SHA
        ver_proc = subprocess.run(
            [str(self.bin_path), "--version"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=10,
        )
        self.assertEqual(ver_proc.returncode, 0)
        ver_line = ver_proc.stdout.strip()
        self.assertRegex(ver_line, r"^sketchup-mcp-rs \d+\.\d+\.\d+\+[0-9a-f]{7,}$")
        expected_ver = ver_line.split(" ", 1)[1]

        env_headless = dict(os.environ, SKETCHUP_MCP_UPSTREAM="/nonexistent/missing.mjs")
        env_headless.pop("SKETCHUP_MCP_ENHANCED", None)
        init_resps = _run_mcp_session(
            self.bin_path,
            [
                {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": {"name": "ci", "version": "1"},
                    },
                }
            ],
            env=env_headless,
        )
        self.assertEqual(init_resps[0]["result"]["serverInfo"]["version"], expected_ver)

    def test_thumbnail_resolves_a_new_parent_before_checking_the_source(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            source = root / "model.skp"
            _make_synthetic_skp(source, "26.0.428")
            before = source.read_bytes()
            alias = root / "linked.png"
            os.link(source, alias)
            for i, target in enumerate((source, alias)):
                with self.subTest(destination=target):
                    dest = root / f"new{i}" / ".." / target.name
                    result = self._tool_calls(dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs")),
                        ("skp_headless_extract_thumbnail", {"path": str(source), "output_path": str(dest), "overwrite": True}))
                    self.assertTrue(result[0].get("isError"), result)
                    self.assertEqual(source.read_bytes(), before)
                    self.assertTrue(alias.samefile(source))

    def test_thumbnail_output_uses_exact_file_name(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            skp = root / "模型.skp"
            _make_synthetic_skp(skp, "26.0.428")
            old = root / "图.png"
            old.write_bytes(b"existing")
            dest = root / "图.png "
            result = self._tool_calls(dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs")),
                ("skp_headless_extract_thumbnail", {"path": str(skp), "output_path": str(dest), "overwrite": True}))
            self.assertEqual(old.read_bytes(), b"existing")
            self.assertFalse(result[0].get("isError"), result)
            self.assertTrue(dest.read_bytes().startswith(b"\x89PNG"))

    def test_missing_parent_conflicts_never_leak_dirs_and_export_rejects_padded_name(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            skp = root / "model.skp"
            _make_synthetic_skp(skp, "26.0.428")
            existing_png = root / "existing.png"
            existing_png.write_bytes(b"keep-png")
            dir_png = root / "dir.png"
            dir_png.mkdir()
            existing_skp = root / "existing.skp"
            existing_skp.write_bytes(b"keep-skp")
            dir_skp = root / "dir.skp"
            dir_skp.mkdir()
            t_obj = root / "t.obj"
            t_obj.write_bytes(b"keep-obj")

            env = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs"))
            calls = [
                ("skp_headless_extract_thumbnail", {"path": str(skp), "output_path": str(root / "m1" / ".." / "existing.png"), "overwrite": False}),
                ("skp_headless_extract_thumbnail", {"path": str(skp), "output_path": str(root / "m2" / ".." / "dir.png"), "overwrite": True}),
                ("skp_headless_save_version", {"path": str(skp), "output_path": str(root / "m3" / ".." / "existing.skp"), "version": "2020", "overwrite": False}),
                ("skp_headless_save_version", {"path": str(skp), "output_path": str(root / "m4" / ".." / "dir.skp"), "version": "2020", "overwrite": True}),
                ("save_model", {"path": str(root / "m5" / ".." / "existing.skp"), "overwrite": False}),
                ("skp_headless_export_obj", {"path": str(skp), "folder": str(root), "name": " t ", "overwrite": True}),
            ]
            results = self._tool_calls(env, *calls)
            for idx, res in enumerate(results):
                self.assertTrue(res.get("isError"), f"case {idx} must error: {res}")
            for leak in ("m1", "m2", "m3", "m4", "m5"):
                self.assertFalse((root / leak).exists(), f"leaked directory {leak}")
            self.assertEqual(existing_png.read_bytes(), b"keep-png")
            self.assertEqual(existing_skp.read_bytes(), b"keep-skp")
            self.assertEqual(t_obj.read_bytes(), b"keep-obj")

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
            props = next(t for t in tools if t["name"] == "skp_headless_find")["inputSchema"]["properties"]
            self.assertEqual(props["max_scan"]["maximum"], 200_000)
            self.assertEqual(props["cursor"]["type"], "string")
            self.assertEqual(props["max_depth"]["maximum"], 128)
            info_tool = next(t for t in tools if t["name"] == "skp_headless_info")
            self.assertNotIn("extract_thumbnail", info_tool["inputSchema"]["properties"])

            for bad_id in (3, 4, 5, 6):
                self.assertTrue(by_id[bad_id]["result"].get("isError"), f"id={bad_id} should fail: {by_id[bad_id]}")
            self.assertEqual(skp.read_bytes(), orig_bytes, "Input .skp must remain byte-identical!")
            self.assertEqual(existing.read_bytes(), b"KEEP_EXISTING", "Existing target must remain untouched when overwrite=false!")

            self.assertFalse(by_id[7]["result"].get("isError", False), by_id[7])
            self.assertTrue(out_ok.is_file() and out_ok.read_bytes().startswith(b"\x89PNG"))

    def _cli_json(self, *args, status=0):
        proc = subprocess.run([str(self.bin_path), *args], capture_output=True, text=True, timeout=30)
        self.assertEqual(proc.returncode, status, proc.stdout + proc.stderr)
        return json.loads(proc.stdout)

    def _tool_calls(self, env, *calls):
        requests = [{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}]
        requests.extend({"jsonrpc": "2.0", "id": i, "method": "tools/call",
                         "params": {"name": name, "arguments": args}}
                        for i, (name, args) in enumerate(calls, 2))
        return [reply["result"] for reply in _run_mcp_session(self.bin_path, requests, env=env)[1:]]

    def _check_render_json(self, root, env, skp=None):
        tool = "skp_headless_export_obj" if skp else "export_for_render"
        keys = ("cameras", "lights", "sun")
        for case, disabled in (("all", keys), ("cameras", ("cameras",)), ("lights", ("lights",)),
                               ("sun", ("sun",)), ("create", keys), ("protected", keys), ("blocked", keys)):
            with self.subTest(tool=tool, case=case):
                folder = root / ("render_" + case)
                folder.mkdir()
                old = ["villa_notes.json", "villa2_sun.json"]
                if case != "create":
                    old.extend(("villa.obj", "villa.mtl"))
                old.extend("villa_" + key + ".json" for key in keys)
                if case == "blocked":
                    old.remove("villa_sun.json")
                    (folder / "villa_sun.json").mkdir()
                    old.append("villa_sun.json/keep")
                for name in old:
                    (folder / name).write_bytes(b"OLD")

                args = dict(folder=str(folder), name="villa", overwrite=case not in ("create", "protected"))
                args.update({"export_" + key: False for key in disabled})
                if skp:
                    args.update(path=str(skp), scene="Show")
                else:
                    args["blender_script"] = case in ("all", "cameras", "lights")
                reply, = self._tool_calls(env, (tool, args))
                if case in ("protected", "blocked"):
                    self.assertTrue(reply.get("isError"), reply)
                    self.assertEqual({str(p.relative_to(folder)): p.read_bytes()
                                      for p in folder.rglob("*") if p.is_file()}, dict.fromkeys(old, b"OLD"))
                    continue

                self.assertFalse(reply.get("isError"), reply)
                result = json.loads(reply["content"][0]["text"])
                files = result["files"]
                for key in ("obj", "mtl"):
                    self.assertNotEqual(Path(files[key]).read_bytes(), b"OLD")
                for name in ("villa_notes.json", "villa2_sun.json"):
                    self.assertEqual((folder / name).read_bytes(), b"OLD")
                for key in keys:
                    sidecar = folder / ("villa_" + key + ".json")
                    if key in disabled:
                        self.assertNotIn(key, files)
                        if case == "create":
                            self.assertEqual(sidecar.read_bytes(), b"OLD")
                        else:
                            self.assertFalse(sidecar.exists(), sidecar)
                        if key != "sun":
                            self.assertFalse(result.get(key + "_exported" if skp else key))
                    else:
                        self.assertEqual(Path(files[key]), sidecar)
                        json.loads(sidecar.read_text())
                if args.get("blender_script"):
                    # The mock script only reads the JSON inputs, without importing Blender.
                    self.assertEqual(Path(files["blender_script"]).resolve(), folder / "villa_blender.py")
                    data = runpy.run_path(files["blender_script"])
                    for key in ("cameras", "lights"):
                        self.assertEqual(len(data[key]), int(key not in disabled))

    @unittest.skipUnless(SKETCHUP_FW is not None, "requires SketchUpAPI.framework on macOS")
    def test_headless_overwrite_removes_only_disabled_render_json(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            skp = root / "model.skp"
            _build_visibility_fixture(skp)
            env = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs"), SKETCHUP_MCP_ENHANCED="1")
            self._check_render_json(root, env, skp)

    @unittest.skipUnless(SKETCHUP_FW is not None, "requires SketchUpAPI.framework on macOS")
    def test_material_case_scene_flags_rotated_lights_and_literal_names(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            skp = root / "visibility.skp"
            truth = _build_visibility_fixture(skp)
            self.assertEqual(truth, {"[1]": 2, "Objects": 1, "Both": 0, "Show": 3})
            for scene, count in truth.items():
                folder = root / scene
                result = self._cli_json("export-obj", skp, "--folder", folder, "--scene", scene)
                self.assertEqual(result["faces_exported"], count, scene)
                textures = list((folder / "visibility_textures").glob("*.png"))
                self.assertEqual(result["textures_written"], 2)
                self.assertEqual(len({p.name.lower() for p in textures}), 2)
                self.assertEqual(len({p.read_bytes() for p in textures}), 2)
            lights = json.loads((root / "Show/visibility_lights.json").read_text())
            self.assertEqual(lights[0]["plan_size"], [2032, 127])
            self.assertEqual(lights[0]["yaw"], 90)
            nested = root / "nested.skp"
            self.assertEqual(self._cli_json("export-obj", nested, "--folder", root / "raw")["faces_exported"], 2)
            self.assertEqual(self._cli_json("export-obj", nested, "--folder", root / "shown",
                                            "--scene", "Show")["faces_exported"], 3)
            env = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs"), SKETCHUP_MCP_ENHANCED="1")
            args = dict(path=str(skp), folder=str(root / "[1]"), scene="[1]", overwrite=True)
            result, invalid, regex = self._tool_calls(env,
                ("skp_headless_export_obj", args), ("skp_headless_export_obj", dict(args, scene=[1])),
                ("skp_headless_find", dict(path=str(skp), tag="[6789]")))
            payload = json.loads(result["content"][0]["text"])
            self.assertEqual((payload["scene_filter"], payload["faces_exported"]), ("[1]", 2))
            self.assertTrue(invalid.get("isError"))
            self.assertEqual(json.loads(regex["content"][0]["text"])["returned"], 0)
            self.assertEqual((root / "[1]/visibility.obj").read_text().count("\nf "), 4)

    @unittest.skipUnless(SKETCHUP_FW is not None, "requires SketchUpAPI.framework on macOS")
    def test_headless_texture_directory_cannot_redirect_publication(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            model = root / "room.skp"
            _build_visibility_fixture(model)
            target, artist = root / "output", root / "artist"
            target.mkdir()
            artist.mkdir()
            (target / "room_textures").symlink_to(artist, target_is_directory=True)
            (artist / "Wood_A.png").write_bytes(b"original")
            (target / "room.obj").write_bytes(b"old model")
            args = dict(path=str(model), folder=str(target), scene="Show", overwrite=True)
            reply, = self._tool_calls(dict(os.environ), ("skp_headless_export_obj", args))
            self.assertTrue(reply.get("isError"), reply)
            self.assertIn("symlink", reply["content"][0]["text"])
            self.assertEqual((target / "room.obj").read_bytes(), b"old model")
            self.assertFalse((target / "room.mtl").exists())
            self.assertEqual({p.name: p.read_bytes() for p in artist.iterdir()}, {"Wood_A.png": b"original"})

    def test_invalid_bounds_and_directory_links_are_rejected_before_io(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            skp = root / "input.skp"
            _make_synthetic_skp(skp, "26.0.428")
            dest = root / "dest"
            dest.symlink_to(root, target_is_directory=True)
            env = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs"), SKETCHUP_MCP_ENHANCED="1")
            args = dict(path=str(skp), output_path=str(dest), overwrite=True)
            results = self._tool_calls(env,
                ("skp_headless_extract_thumbnail", args),
                ("skp_headless_save_version", dict(args, version="2020")),
                *((tool, dict(path=str(skp), within_bounds_mm=bounds))
                  for tool in ("skp_headless_find", "find_entities")
                  for bounds in ([1, 2], [1, 1, 1, 0, 3, 3], [0, 0, 0, 1, 2, "3"])))
            for idx, reply in enumerate(results):
                self.assertTrue(reply.get("isError"), reply)
                self.assertIn("directory" if idx < 2 else "within_bounds_mm", reply["content"][0]["text"])
            self.assertTrue(dest.is_symlink())

    @unittest.skipUnless(SKETCHUP_FW is not None, "requires SketchUpAPI.framework on macOS")
    def test_find_pages_and_depth_across_mcp_and_cli(self):
        with tempfile.TemporaryDirectory() as temp:
            skp = Path(temp) / "pages.skp"
            _build_scene_and_section_fixture(skp, nesting=2, copies=2)
            for flag, reason in [("--max-nodes", "max_nodes"), ("--max-depth", "max_depth")]:
                tree = self._cli_json("hierarchy", skp, flag, "1")
                self.assertTrue(tree["truncated"])
                self.assertIn(reason, tree["truncation_reasons"])
            self.assertFalse(self._cli_json("hierarchy", skp, "--max-nodes", "7")["truncated"])
            args = ("find", skp, "--type", "Edge")
            whole = self._cli_json(*args)
            self.assertEqual(whole["returned"], 4 * 4 + 10)
            export = self._cli_json("export-obj", skp, "--scene", "ShowInScene", "--folder", Path(temp) / "copies")
            self.assertEqual(export["faces_exported"], 4)  # shared definitions are not cycles
            first = self._cli_json(*args, "--max-scan", "1")
            self.assertEqual(first["returned"], 0)
            self.assertEqual(first["truncation_reasons"], ["max_scan"])
            cursor = first["next_cursor"]
            items = []
            scanned = first["scanned"]
            env = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(Path(temp) / "missing.mjs"))
            with _McpSession(self.bin_path, env=env, timeout=30) as sess:
                sess.request({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
                for i in range(2, 20):
                    res = sess.request({
                        "jsonrpc": "2.0", "id": i, "method": "tools/call",
                        "params": {"name": "skp_headless_find", "arguments": {
                            "path": str(skp), "type": "Edge", "limit": 2, "max_scan": 6, "cursor": cursor,
                        }},
                    })["result"]
                    self.assertFalse(res.get("isError"), res)
                    page = json.loads(res["content"][0]["text"])
                    scanned += page["scanned"]
                    items.extend(page["items"])
                    cursor = page["next_cursor"]
                    if cursor is None:
                        self.assertFalse(page["truncated"])
                        break
                    self.assertIn("limit", page["truncation_reasons"])
            self.assertIsNone(cursor)
            self.assertEqual(scanned, whole["scanned"])
            self.assertEqual(items, whole["items"])
            shallow = self._cli_json(*args, "--max-depth", "1", "--limit", "5")
            self.assertEqual(shallow["truncation_reasons"], ["limit", "max_depth"])
            final = self._cli_json(*args, "--max-depth", "1", "--cursor", shallow["next_cursor"])
            self.assertIsNone(final["next_cursor"])
            self.assertEqual(final["truncation_reasons"], ["max_depth"])
            self.assertTrue(final["truncated"])
            for token in ("bad", shallow["next_cursor"]):
                self.assertIn("cursor", self._cli_json(*args, "--cursor", token, status=2)["error"])
            skp.touch()
            self.assertIn("cursor", self._cli_json(*args, "--cursor", first["next_cursor"], status=2)["error"])

    @unittest.skipUnless(SKETCHUP_FW is not None, "requires SketchUpAPI.framework on macOS")
    def test_find_resume_after_200k_nonmatches(self):
        with tempfile.TemporaryDirectory() as temp:
            skp = Path(temp) / "large.skp"
            _build_scene_and_section_fixture(skp, nesting=16, copies=2)
            args = ("find", skp, "--type", "Edge", "--tag", "^EdgeTag$", "--max-depth", "18")
            first = self._cli_json(*args)
            self.assertEqual(first["scanned"], 200_000)
            self.assertEqual(first["returned"], 0)
            self.assertEqual(first["truncation_reasons"], ["max_scan"])
            second = self._cli_json(*args, "--cursor", first["next_cursor"])
            self.assertEqual(second["returned"], 10)
            self.assertFalse(second["truncated"])
            self.assertEqual(first["scanned"] + second["scanned"], 2**17 - 1 + 4 * 2**16 + 10)

    @unittest.skipUnless(SKETCHUP_FW is not None, "requires SketchUpAPI.framework on macOS")
    def test_deep_obj_and_failed_export_keeps_previous_files(self):
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp) / "out"
            skp = Path(temp) / "deep.skp"
            _build_scene_and_section_fixture(skp, nesting=126)
            find = self._cli_json("find", skp, "--type", "Face", "--max-depth", "128")
            self.assertEqual(find["returned"], 1)
            self.assertFalse(find["truncated"])
            args = ("export-obj", skp, "--scene", "ShowInScene", "--folder", out, "--overwrite")
            self.assertEqual(self._cli_json(*args)["faces_exported"], 1)
            self.assertEqual((out / "deep.obj").read_text().count("\nf "), 2)
            before = {p.name: p.read_bytes() for p in out.iterdir() if p.is_file()}
            _build_scene_and_section_fixture(skp, nesting=128)
            self.assertIn("128", self._cli_json(*args, status=2)["error"])
            self.assertEqual(before, {p.name: p.read_bytes() for p in out.iterdir() if p.is_file()})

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

            # P2-7 + P1-4: save_version verifies 2020 header, warns about legacy Tag Folder loss,
            # and explicitly reports skipped purge_unused_materials on API 14.0
            sv = json.loads(by_id[10]["result"]["content"][0]["text"])
            self.assertTrue(sv["ok"])
            self.assertTrue(sv["version_verified"])
            self.assertTrue(sv["skp_header_version"].startswith("20."))
            self.assertTrue(
                any("ShowTagHideFolder" in w and "2020" in w for w in sv.get("warnings", [])),
                sv,
            )
            if sv["api_version"] == "14.0":
                self.assertEqual(sv["operations"]["purge_unused_materials"]["status"], "skipped")
                self.assertTrue(any(s["operation"] == "purge_unused_materials" for s in sv["skipped_operations"]))

            # P2-A: Headless export_obj with overwrite=true when _sun.json is pre-created as a directory
            # MUST fail and keep pre-existing .obj / .mtl bytes 100% intact!
            tx_dir = root / "tx_overwrite_dir_fail"
            tx_dir.mkdir()
            (tx_dir / "tx.obj").write_bytes(b"ORIGINAL_OBJ_BYTES")
            (tx_dir / "tx.mtl").write_bytes(b"ORIGINAL_MTL_BYTES")
            (tx_dir / "tx_sun.json").mkdir()
            r_tx = _run_mcp_session(
                self.bin_path,
                [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "skp_headless_export_obj", "arguments": {"path": str(skp), "folder": str(tx_dir), "name": "tx", "overwrite": True}}},
                ],
                env=env_headless,
            )
            r_tx_by = {r["id"]: r for r in r_tx}
            self.assertTrue(r_tx_by[2]["result"].get("isError"), "Should fail when _sun.json is a directory")
            self.assertEqual((tx_dir / "tx.obj").read_bytes(), b"ORIGINAL_OBJ_BYTES")
            self.assertEqual((tx_dir / "tx.mtl").read_bytes(), b"ORIGINAL_MTL_BYTES")
            self.assertTrue((tx_dir / "tx_sun.json").is_dir())

            # P2-B: Audit without --expected-version on unparseable version, 2020+ZIP, corrupt PNG, and truncated 4096-byte real 2020 SKP with --verify-sdk
            bad_ver = root / "p2b_bad_ver.skp"
            _make_synthetic_skp(bad_ver, version=None, include_zip=False, fill_byte=b"\x77")
            p_bv = subprocess.run([str(self.bin_path), "audit", str(bad_ver)], capture_output=True, text=True, encoding="utf-8", timeout=15)
            self.assertEqual(p_bv.returncode, 1, p_bv.stdout)
            self.assertIn("invalid_version", {c["code"] for c in json.loads(p_bv.stdout)["checks"] if c["status"] == "FAIL"})

            hybrid_2020 = root / "p2b_hybrid_2020_zip.skp"
            _make_synthetic_skp(hybrid_2020, version="20.2.172", include_zip=True)
            p_hyb = subprocess.run([str(self.bin_path), "audit", str(hybrid_2020)], capture_output=True, text=True, encoding="utf-8", timeout=15)
            self.assertEqual(p_hyb.returncode, 1, p_hyb.stdout)
            self.assertIn("container_version_mismatch", {c["code"] for c in json.loads(p_hyb.stdout)["checks"] if c["status"] == "FAIL"})

            bad_png_skp = root / "p2b_corrupt_png.skp"
            _make_synthetic_skp(bad_png_skp, version="26.0.428", include_zip=True, thumb_bytes=b"\x89PNG\r\n\x1a\n" + b"\x00" * 64)
            p_bp = subprocess.run([str(self.bin_path), "audit", str(bad_png_skp)], capture_output=True, text=True, encoding="utf-8", timeout=15)
            self.assertEqual(p_bp.returncode, 1, p_bp.stdout)
            self.assertIn("corrupt_thumbnail", {c["code"] for c in json.loads(p_bp.stdout)["checks"] if c["status"] == "FAIL"})

            real_2020 = root / "v2020.skp"
            p_ok_sdk = subprocess.run([str(self.bin_path), "audit", str(real_2020), "--verify-sdk"], capture_output=True, text=True, encoding="utf-8", timeout=30)
            self.assertEqual(p_ok_sdk.returncode, 0, p_ok_sdk.stdout)
            ok_sdk_rep = json.loads(p_ok_sdk.stdout)
            self.assertEqual(ok_sdk_rep["verification_scope"], "container_and_sdk")
            self.assertIn("sdk_readability", {c["code"] for c in ok_sdk_rep["checks"] if c["status"] == "PASS"})

            trunc_2020 = root / "trunc_2020.skp"
            trunc_2020.write_bytes(real_2020.read_bytes()[:4096])
            p_tr_c = subprocess.run([str(self.bin_path), "audit", str(trunc_2020)], capture_output=True, text=True, encoding="utf-8", timeout=15)
            tr_c_rep = json.loads(p_tr_c.stdout)
            self.assertEqual(tr_c_rep["verification_scope"], "container_only")
            self.assertIn("legacy_unverified_body", {c["code"] for c in tr_c_rep["checks"] if c["status"] == "WARN"})

            p_tr_sdk = subprocess.run([str(self.bin_path), "audit", str(trunc_2020), "--verify-sdk"], capture_output=True, text=True, encoding="utf-8", timeout=30)
            self.assertEqual(p_tr_sdk.returncode, 1, p_tr_sdk.stdout)
            tr_sdk_rep = json.loads(p_tr_sdk.stdout)
            self.assertFalse(tr_sdk_rep["ok"])
            self.assertEqual(tr_sdk_rep["verification_scope"], "container_and_sdk")
            self.assertIn("sdk_readability", {c["code"] for c in tr_sdk_rep["checks"] if c["status"] == "FAIL"})

            # skp_headless_info (default verify_sdk=true) MUST also fail on truncated 4096-byte 2020 SKP
            r_trunc_info = _run_mcp_session(
                self.bin_path,
                [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "skp_headless_info", "arguments": {"path": str(trunc_2020)}}},
                ],
                env=env_headless,
            )
            self.assertTrue({r["id"]: r for r in r_trunc_info}[2]["result"].get("isError"))

            # P2-D: skp_headless_save_version with "latest", "current", "versionless", "2021+", and "v2020" all pass readback!
            save_alias_reqs = [
                {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
            ]
            aliases = [("latest", "out_latest.skp"), ("current", "out_current.skp"), ("versionless", "out_versionless.skp"), ("2021+", "out_2021p.skp"), ("v2020", "out_v2020.skp")]
            for i, (ver_alias, fname) in enumerate(aliases, start=2):
                save_alias_reqs.append({
                    "jsonrpc": "2.0",
                    "id": i,
                    "method": "tools/call",
                    "params": {"name": "skp_headless_save_version", "arguments": {"path": str(skp), "output_path": str(root / fname), "version": ver_alias}},
                })
            alias_resps = {r["id"]: r for r in _run_mcp_session(self.bin_path, save_alias_reqs, env=env_headless)}
            for i, (ver_alias, fname) in enumerate(aliases, start=2):
                self.assertFalse(alias_resps[i]["result"].get("isError", False), f"alias={ver_alias}: {alias_resps[i]}")
                payload = json.loads(alias_resps[i]["result"]["content"][0]["text"])
                self.assertTrue(payload["ok"] and payload["version_verified"], payload)
                self.assertTrue((root / fname).is_file())
                if ver_alias == "v2020":
                    self.assertTrue(
                        any("ShowTagHideFolder" in w for w in payload.get("warnings", [])),
                        payload,
                    )
                else:
                    self.assertEqual(payload.get("warnings"), [], payload)

    @unittest.skipUnless(NODE, "requires a simulated Node.js desktop upstream")
    def test_upstream_rpc_codes_and_transport_errors(self):
        with tempfile.TemporaryDirectory() as temp:
            stub = Path(temp) / "methods.mjs"
            stub.write_text(r"""
import readline from 'node:readline';
for await (const line of readline.createInterface({input:process.stdin})) {
  const {id, method} = JSON.parse(line);
  if (id === undefined) continue;
  if (method === "exit") process.exit(1);
  const code = method === "bad_params" ? -32602 : -32601;
  const body = method === "initialize" ? {result:{}} : {error:{code, message:"Method not found"}};
  console.log(JSON.stringify({jsonrpc:"2.0", id, ...body}));
}
""", encoding="utf-8")
            methods = ["prompts/list", "resources/list", "resources/templates/list", "bad_params", "exit"]
            requests = [{"jsonrpc":"2.0", "id":1, "method":"initialize",
                         "params":{"protocolVersion":"2025-11-25"}}]
            requests.extend({"jsonrpc":"2.0", "id":i, "method":method} for i, method in enumerate(methods, 2))
            for enhanced in ("0", "1"):
                with self.subTest(enhanced=enhanced):
                    env = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(stub), SKETCHUP_MCP_NODE=NODE,
                               SKETCHUP_MCP_ENHANCED=enhanced)
                    replies = _run_mcp_session(self.bin_path, requests, env=env)
                    errors = [item["error"] for item in replies[1:]]
                    self.assertEqual(errors[:3], [{"code":-32601, "message":"Method not found"}] * 3)
                    self.assertEqual(errors[3]["code"], -32602)
                    self.assertEqual(errors[4]["code"], -32603)

    @unittest.skipUnless(NODE, "requires a simulated Node.js desktop upstream")
    def test_desktop_receipts_and_passthrough_reconnect(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            good = root / "active.skp"
            stale = root / "stale.skp"
            _make_synthetic_skp(good, "26.0.428")
            _make_synthetic_skp(stale, "20.2.172", include_zip=False, fill_byte=b"x")
            stub = root / "desktop.mjs"
            stub.write_text(r"""
import fs from 'node:fs';
import readline from 'node:readline';
const base = process.env.FIXTURE_DIR;
let initialized = false, notified = false;
for await (const line of readline.createInterface({ input: process.stdin })) {
  const {id, method, params} = JSON.parse(line);
  if (method === "notifications/initialized") notified = true;
  if (id === undefined) continue;
  let result = {};
  if (method === "initialize") {
    initialized = true;
    fs.appendFileSync(base + "/handshakes", JSON.stringify(params) + "\n");
    result = {protocolVersion:"2025-03-26", serverInfo:{name:"mock",version:"1"}, capabilities:{tools:{}}};
  } else if (method === "tools/call") {
    const {name, arguments:a} = params;
    let reply = {};
    if (name === "crash") {
      fs.appendFileSync(base + "/calls", "1");
      process.exit(1);
    }
    if (name === "probe") reply = {initialized, notified};
    if (name === "model_info") reply = {path:base + "/active.skp"};
    if (name === "run_ruby") {
      if (a.code === '{"a": 1}') reply = {literal:a.code};
      else {
        const match = a.code.match(/decode64\("([^"]+)"\)/);
        const p = JSON.parse(Buffer.from(match[1], "base64").toString());
        const target = p.path || (base + "/active.skp");
        if (!p.path) fs.copyFileSync(base + "/stale.skp", target);
        reply = {stdout:"__SU_ENH_JSON__" + JSON.stringify({ok:true, path:target})};
      }
    }
    if (name === "save_model") {
      const path = a.path || (base + "/active.skp");
      if (!("path" in a)) fs.writeFileSync(path, fs.readFileSync(path));
      if (path.endsWith("/empty.skp")) fs.writeFileSync(path, "");
      if (path.endsWith("/fresh.skp")) fs.copyFileSync(base + "/active.skp", path);
      reply = {ok:true, path:path.endsWith("/wrong.skp") ? base + "/active.skp" : path};
    }
    if (name === "export_for_render") {
      const files = {obj:a.folder + "/out.obj", mtl:a.folder + "/out.mtl",
                     cameras:a.folder + "/cameras.json", lights:a.folder + "/lights.json"};
      fs.writeFileSync(files.cameras, "[]");
      fs.writeFileSync(files.lights, "[]");
      reply = {files};
    }
    result = {content:[{type:"text",text:JSON.stringify(reply)}]};
  }
  console.log(JSON.stringify({jsonrpc:"2.0",id,result}));
}
""", encoding="utf-8")
            env = dict(os.environ, SKETCHUP_MCP_NODE=NODE, SKETCHUP_MCP_UPSTREAM=str(stub),
                       FIXTURE_DIR=str(root), SKETCHUP_MCP_ENHANCED="1")
            before = good.read_bytes()
            protected = self._tool_calls(env,
                ("save_model", dict(version="2020", overwrite=False)),
                ("save_model", dict(path="", version="20")),
                ("save_model", dict(path=None, version="v2020")),
            )
            for reply in protected:
                self.assertTrue(reply.get("isError"), reply)
                self.assertIn("overwrite=true", reply["content"][0]["text"])
            self.assertEqual(good.read_bytes(), before)
            blank, = self._tool_calls(env, ("save_model", dict(path=" \t ", version="current")))
            self.assertFalse(blank.get("isError"), blank)
            self.assertEqual(json.loads(blank["content"][0]["text"])["path"], str(good))
            unchanged = dict(path=str(stale), overwrite=True)
            calls = [
                ("save_model", unchanged),
                ("save_model", dict(unchanged, version="2020")),
                ("save_model", dict(path=str(root / "empty.skp"))),
                ("save_model", dict(path=str(root / "wrong.skp"))),
                ("save_model", dict(path=str(root / "bad/model.skp"), version="invalid")),
                ("save_model", dict(path="relative.skp", version="2020")),
                ("export_for_render", dict(folder=str(root / "missing"), export_sun=False)),
                ("save_model", dict(path=str(root / "fresh.skp"))),
                ("save_model", dict(version="2020", overwrite=True)),
                ("run_ruby", dict(code='{"a": 1}', undo_step=False)),
            ]
            replies = self._tool_calls(env, *calls)
            for i, reply in enumerate(replies):
                self.assertEqual(reply.get("isError", False), i < 7, (calls[i], reply))
            for idx in [0, 1]:
                self.assertIn("No new write", replies[idx]["content"][0]["text"])
            self.assertFalse((root / "bad").exists())
            self.assertFalse((root / "missing").exists())
            self.assertEqual(good.read_bytes(), stale.read_bytes())
            self.assertEqual(json.loads(replies[7]["content"][0]["text"])["skp_header_version"], "26.0.428")
            self.assertTrue(json.loads(replies[8]["content"][0]["text"])["version_verified"])
            self.assertEqual(json.loads(replies[9]["content"][0]["text"])["literal"], '{"a": 1}')

            env["SKETCHUP_MCP_ENHANCED"] = "0"
            params = {"clientInfo": {"name": "reconnect", "version": "1"}, "protocolVersion": "2025-03-26"}
            replies = _run_mcp_session(self.bin_path, [
                {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": params},
                {"jsonrpc": "2.0", "method": "notifications/initialized"},
                {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "crash", "arguments": {}}},
                {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "probe", "arguments": {}}},
            ], env=env)
            self.assertIn("error", replies[1])
            self.assertEqual(json.loads(replies[2]["result"]["content"][0]["text"]),
                             {"initialized": True, "notified": True})
            handshakes = [json.loads(line) for line in (root / "handshakes").read_text().splitlines()]
            self.assertEqual(handshakes[-2:], [params, params])
            self.assertEqual((root / "calls").read_text(), "1")

    @unittest.skipUnless(NODE, "requires Node.js for mock upstream desktop protocol tests")
    def test_p1_p2_desktop_proxy_protocols_undo_ensure_sun_passthrough_and_recovery(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            state_file = root / "mock_state.json"
            state_file.write_text(json.dumps({"inits": 0, "undo_calls": 0, "runs": 0}), encoding="utf-8")
            blocked_dir = root / "blocked_export"
            blocked_dir.mkdir()
            (blocked_dir / "scene.obj").write_bytes(b"KEEP_OLD_OBJ")
            (blocked_dir / "scene.mtl").write_bytes(b"KEEP_OLD_MTL")
            (blocked_dir / "scene_sun.json").mkdir()  # Target sun JSON path is a directory!

            mock_upstream = root / "mock_upstream.mjs"
            mock_upstream.write_text(
                f"""
import fs from 'node:fs';
import path from 'node:path';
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
        {{ name: 'save_model', description: 'save', inputSchema: {{ type: 'object', properties: {{ path: {{ type: 'string' }} }} }} }},
        {{ name: 'export_for_render', description: 'export', inputSchema: {{ type: 'object', properties: {{ folder: {{ type: 'string' }}, name: {{ type: 'string' }}, overwrite: {{ type: 'boolean' }} }} }} }}
      ] }}
    }}) + '\\n');
  }} else if (msg.method === 'tools/call') {{
    const name = msg.params?.name;
    const args = msg.params?.arguments || {{}};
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
      const code = args.code || '';
      if (code.includes('Sketchup.undo')) {{
        process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ stdout: '' }}) }}] }} }}) + '\\n');
      }} else if (code.includes('__shadow_read') && MODE === 'missing_sun') {{
        const result = {{ isError: true, content: [{{ type: 'text', text: 'Shadow info unavailable' }}] }};
        console.log(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result }}));
      }} else if (code.includes('__shadow_read')) {{
        process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ stdout: '__SU_ENH_JSON__' + JSON.stringify({{ display: true, sun_elevation_deg: 45, sun_azimuth_deg: 180, time_local_iso: '2026-06-21T12:00:00' }}) }}) }}] }} }}) + '\\n');
      }}
    }} else if (name === 'undo') {{
      bump('undo_calls');
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: '{{"ok":true}}' }}] }} }}) + '\\n');
    }} else if (name === 'export_for_render') {{
      const dir = args.folder;
      const stem = args.name || 'scene';
      fs.mkdirSync(dir, {{ recursive: true }});
      const obj = path.join(dir, stem + '.obj');
      const mtl = path.join(dir, stem + '.mtl');
      const cams = path.join(dir, stem + '_cameras.json');
      const lights = path.join(dir, stem + '_lights.json');
      const texDir = path.join(dir, stem + '_textures');
      fs.mkdirSync(texDir, {{ recursive: true }});
      const tex = path.join(texDir, 'wood.png');
      fs.writeFileSync(obj, 'NEW_OBJ');
      fs.writeFileSync(mtl, 'NEW_MTL');
      fs.writeFileSync(cams, '[{{"name":"Scene 1"}}]');
      fs.writeFileSync(lights, '[{{"tag":"LT"}}]');
      fs.writeFileSync(tex, 'TEX');
      // The actual upstream always exports both JSON files and knows none of the enhanced flags.
      const files = {{ obj, mtl, cameras: cams, lights }};
      if (args.blender_script) {{
        files.blender_script = path.join(dir, stem + '_blender.py');
        fs.writeFileSync(files.blender_script, [
          'import json', 'CAMERAS = ' + JSON.stringify(cams), 'LIGHTS = ' + JSON.stringify(lights),
          'with open(CAMERAS, encoding="utf-8") as fh:', '    cameras = json.load(fh)',
          'with open(LIGHTS, encoding="utf-8") as fh:', '    lights = json.load(fh)', ''
        ].join('\\n'));
      }}
      const ok = !['export_cameras', 'export_lights', 'export_sun'].some(key => key in args);
      const text = JSON.stringify({{ ok, files, cameras: ['Scene 1'], lights: 1 }});
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text }}] }} }}) + '\\n');
    }}
  }}
}});
rl.on('close', () => process.exit(0));
""",
                encoding="utf-8",
            )

            base_env = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(mock_upstream), SKETCHUP_MCP_NODE=NODE)
            base_env.pop("SKETCHUP_MCP_ENHANCED", None)

            # A. P1-5 (undo no double call) + P2-1 (ensure_sketchup checks open_model failure) + P1-B (staged export pre-check/rollback)
            resps = _run_mcp_session(
                self.bin_path,
                [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "undo", "arguments": {}}},
                    {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "ensure_sketchup", "arguments": {"path": "/tmp/nonexistent.skp"}}},
                    {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "export_for_render", "arguments": {"folder": str(blocked_dir), "overwrite": True}}},
                    {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "export_for_render", "arguments": {"folder": str(root / "clean_out"), "name": "../escape"}}},
                    {"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "export_for_render", "arguments": {"folder": str(root / "clean_out"), "name": "villa"}}},
                ],
                env=base_env,
            )
            by_id = {r["id"]: r for r in resps}
            self.assertTrue(by_id[2]["result"].get("isError"), "Missing undo receipt must surface error")
            self.assertEqual(json.loads(state_file.read_text())["undo_calls"], 0, "Must NEVER double-call upstream undo!")
            self.assertTrue(by_id[3]["result"].get("isError"), "ensure_sketchup must propagate open_model failure")
            # P1-B: overwrite=true when _sun.json is a directory MUST fail AND keep existing .obj/.mtl intact
            self.assertTrue(by_id[4]["result"].get("isError"), "export_for_render must fail when _sun.json is a directory")
            self.assertEqual((blocked_dir / "scene.obj").read_bytes(), b"KEEP_OLD_OBJ")
            self.assertEqual((blocked_dir / "scene.mtl").read_bytes(), b"KEEP_OLD_MTL")
            # P1-B: path traversal rejected
            self.assertTrue(by_id[5]["result"].get("isError"), "export_for_render must reject path traversal in name")
            # P1-B: clean export succeeds and rewrites reported paths to real_folder
            self.assertFalse(by_id[6]["result"].get("isError", False), by_id[6])
            clean_res = json.loads(by_id[6]["result"]["content"][0]["text"])
            clean_dir = root / "clean_out"
            self.assertEqual(clean_res["files"]["obj"], str(clean_dir / "villa.obj"))
            self.assertEqual(clean_res["files"]["sun"], str(clean_dir / "villa_sun.json"))
            self.assertTrue((clean_dir / "villa.obj").is_file())
            self.assertTrue((clean_dir / "villa_sun.json").is_file())
            self.assertTrue((clean_dir / "villa_textures/wood.png").is_file())

            # P1-B dedicated conflict test: pre-existing .mtl + _cameras.json + _lights.json + _sun.json and NO .obj with overwrite=false
            companion_dir = root / "companion_conflict"
            companion_dir.mkdir()
            sentinels = {
                companion_dir / "scene.mtl": b"PRE_MTL",
                companion_dir / "scene_cameras.json": b"PRE_CAMS",
                companion_dir / "scene_lights.json": b"PRE_LIGHTS",
                companion_dir / "scene_sun.json": b"PRE_SUN",
            }
            for fp, data in sentinels.items():
                fp.write_bytes(data)
            r_comp = _run_mcp_session(
                self.bin_path,
                [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "export_for_render", "arguments": {"folder": str(companion_dir), "name": "scene", "overwrite": False}}},
                ],
                env=base_env,
            )
            self.assertTrue({r["id"]: r for r in r_comp}[2]["result"].get("isError"), "Must fail when companion files exist even without .obj!")
            self.assertFalse((companion_dir / "scene.obj").exists(), ".obj must NOT be created on companion conflict")
            for fp, data in sentinels.items():
                self.assertEqual(fp.read_bytes(), data, f"{fp.name} was modified despite overwrite=false!")

            self._check_render_json(root, base_env)
            # A failed optional read is not an explicit request to remove old metadata.
            sun = clean_dir / "villa_sun.json"
            sun.write_bytes(b"PREVIOUS_SUN")
            # Do not publish a fresh OBJ next to stale lighting metadata.
            obj = clean_dir / "villa.obj"
            obj.write_bytes(b"PREVIOUS_OBJ")
            reply, clean = self._tool_calls(dict(base_env, MOCK_MODE="missing_sun"),
                ("export_for_render", dict(folder=str(clean_dir), name="villa", overwrite=True)),
                ("export_for_render", dict(folder=str(clean_dir), name="fresh", overwrite=True)))
            self.assertTrue(reply.get("isError"), reply)
            self.assertIn("villa_sun.json", reply["content"][0]["text"])
            self.assertEqual(sun.read_bytes(), b"PREVIOUS_SUN")
            self.assertEqual(obj.read_bytes(), b"PREVIOUS_OBJ")
            self.assertFalse(clean.get("isError"), clean)
            bundle = json.loads(clean["content"][0]["text"])
            self.assertNotIn("sun", bundle["files"])
            self.assertTrue(any("Sun metadata not exported" in note for note in bundle["notes"]))
            self.assertTrue((clean_dir / "fresh.obj").is_file())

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

    @unittest.skipUnless(NODE and shutil.which("ruby"), "requires Node.js and Ruby for capture_views & ensure/save_model tests")
    def test_p1c_capture_views_and_p2c_ensure_sketchup_and_save_model(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            valid_png_b64 = base64.b64encode(_make_valid_png(4, 4)).decode("ascii")
            valid_jpg_b64 = base64.b64encode(VALID_1X1_JPEG).decode("ascii")

            # Prepare real synthetic SKP files for save_model & ensure_sketchup path tests
            target_skp = root / "project.skp"
            other_skp = root / "other.skp"
            _make_synthetic_skp(target_skp, "26.0.428")
            _make_synthetic_skp(other_skp, "26.0.428")
            target_sym = root / "project_link.skp"
            target_sym.symlink_to(target_skp)

            skp_26_bytes = target_skp.read_bytes()
            skp_20_path = root / "template_2020.skp"
            _make_synthetic_skp(skp_20_path, "20.2.172", include_zip=False, fill_byte=b"\x42")
            skp_20_bytes = skp_20_path.read_bytes()

            # Fake `open` launcher script in isolated PATH (NEVER launches real SketchUp!)
            fake_bin_dir = root / "fake_bin"
            fake_bin_dir.mkdir()
            launch_marker = root / "launched.flag"
            fake_open = fake_bin_dir / "open"
            fake_open.write_text(
                f"#!/bin/sh\necho launched > {json.dumps(str(launch_marker))}\nexit 0\n",
                encoding="utf-8",
            )
            fake_open.chmod(0o755)
            fake_app = root / "FakeSketchUp.app"
            fake_app.mkdir()

            # Ruby stub that executes the ACTUAL Ruby snippet produced by build_capture_views!
            ruby_harness = root / "ruby_harness.rb"
            ruby_harness.write_text(
                f"""
require 'base64'
require 'fileutils'

module Geom
  class Point3d
    attr_accessor :x, :y, :z
    def initialize(x=0,y=0,z=0); @x=x; @y=y; @z=z; end
    def offset(v, d); self; end
  end
  class Vector3d
    attr_accessor :x, :y, :z
    def initialize(x=0,y=0,z=1); @x=x; @y=y; @z=z; end
    def normalize; self; end
    def to_a; [@x, @y, @z]; end
  end
  class BoundingBox
    def empty?; true; end
    def center; Point3d.new; end
    def diagonal; 10.0; end
  end
end
ORIGIN = Geom::Point3d.new
Y_AXIS = Geom::Vector3d.new(0, 1, 0)
Z_AXIS = Geom::Vector3d.new(0, 0, 1)

module Sketchup
  class Camera
    attr_accessor :eye, :target, :up, :fov, :height, :aspect_ratio
    def initialize(e, t, u); @eye=e; @target=t; @up=u; @persp=true; @fov=35.0; @height=100.0; @aspect_ratio=1.5; end
    def perspective?; @persp; end
    def perspective=(v); @persp = !!v; end
    def is_2d?; false; end
  end
  class FakeView
    attr_accessor :camera
    def initialize; @camera = Camera.new(ORIGIN, Geom::Point3d.new(1,0,0), Z_AXIS); end
    def vpwidth; 800; end
    def vpheight; 600; end
    def invalidate; end
    def zoom_extents; end
    def write_image(opts)
      fp = opts[:filename]
      mode = ENV['CAPTURE_MODE'] || 'ok'
      if mode == 'folder'
        tag = Sketchup.active_model.layers['Fixture']
        raise 'hidden tag during capture' unless tag.visible? && tag.folder.visible? && tag.folder.folder.visible?
      end
      if mode == 'fail_with_stale'
        # Simulate pre-existing stale non-empty file at target while write_image returns false!
        File.binwrite(fp, Base64.decode64({json.dumps(valid_jpg_b64)}))
        return false
      elsif mode == 'corrupt_bytes'
        File.binwrite(fp, 'NOT_A_REAL_JPEG_OR_PNG_FILE')
        return true
      elsif mode == 'ok_png'
        File.binwrite(fp, Base64.decode64({json.dumps(valid_png_b64)}))
        return true
      else
        File.binwrite(fp, Base64.decode64({json.dumps(valid_jpg_b64)}))
        return true
      end
    end
  end
  class FakePages
    attr_accessor :selected_page
    def [](name); nil; end
    def find; nil; end
  end
  class FakeLayer
    attr_accessor :visible, :folder, :name
    def initialize(name, parent=nil, visible=false); @name=name; @folder=parent; @visible=visible; end
    def visible?; @visible; end
    def valid?; true; end
  end
  class FakeLayers
    def initialize
      @layers = [FakeLayer.new('Layer0', nil, true), FakeLayer.new('Fixture', FakeLayer.new('inner', FakeLayer.new('outer')))]
    end
    def each(&block); @layers.each(&block); end
    def [](i); i.is_a?(Integer) ? @layers[i] : @layers.find {{ |l| l.name == i }}; end
    def folders; []; end
  end
  class FakeModel
    VERSION_2020 = 20
    def path; ENV['RUBY_ACTIVE_PATH']; end
    def save(target, version)
      raise 'wrong save target or version' unless target == path && version == VERSION_2020
      FileUtils.cp(ENV.fetch('LEGACY_TEMPLATE'), target)
      true
    end
    def active_view; @v ||= FakeView.new; end
    def pages; @p ||= FakePages.new; end
    def layers; @l ||= FakeLayers.new; end
    def options; {{ 'PageOptions' => {{ 'ShowTransition' => true }} }}; end
    def shadow_info; {{}}; end
    def bounds; Geom::BoundingBox.new; end
  end
  Model = FakeModel
  def self.active_model; @m ||= FakeModel.new; end
end

eval(File.read(ARGV[0]))
if ENV['CAPTURE_MODE'] == 'folder'
  tag = Sketchup.active_model.layers['Fixture']
  raise 'folder state not restored' if tag.visible? || tag.folder.visible? || tag.folder.folder.visible?
end
""",
                encoding="utf-8",
            )

            mock_upstream = root / "mock_p1c_p2c.mjs"
            mock_upstream.write_text(
                f"""
import fs from 'node:fs';
import readline from 'node:readline';
import {{ execFileSync }} from 'node:child_process';

const HARNESS = {json.dumps(str(ruby_harness))};
const LAUNCH_MARKER = {json.dumps(str(launch_marker))};
const SKP26 = Buffer.from({json.dumps(base64.b64encode(skp_26_bytes).decode("ascii"))}, 'base64');
const SKP20 = Buffer.from({json.dumps(base64.b64encode(skp_20_bytes).decode("ascii"))}, 'base64');
const MODE = process.env.TEST_MODE || 'capture';

const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});
rl.on('line', (line) => {{
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  if (msg.method === 'initialize') {{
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
        {{ name: 'open_model', description: 'open', inputSchema: {{ type: 'object', properties: {{ path: {{ type: 'string' }} }} }} }},
        {{ name: 'model_info', description: 'info', inputSchema: {{ type: 'object', properties: {{}} }} }},
        {{ name: 'save_model', description: 'save', inputSchema: {{ type: 'object', properties: {{ path: {{ type: 'string' }} }} }} }}
      ] }}
    }}) + '\\n');
  }} else if (msg.method === 'tools/call') {{
    const name = msg.params?.name;
    const args = msg.params?.arguments || {{}};
    if (name === 'ping') {{
      if (MODE.startsWith('cold_')) {{
        if (!fs.existsSync(LAUNCH_MARKER)) {{
          process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ isError: true, content: [{{ type: 'text', text: 'Cannot connect to SketchUp' }}] }} }}) + '\\n');
        }} else {{
          process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ connected: true, model: 'Loaded' }}) }}] }} }}) + '\\n');
        }}
      }} else if (MODE.startsWith('warm_')) {{
        process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ isError: true, content: [{{ type: 'text', text: "undefined method `title' for nil:NilClass" }}] }} }}) + '\\n');
      }} else {{
        process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ connected: true, model: 'Active' }}) }}] }} }}) + '\\n');
      }}
    }} else if (name === 'open_model') {{
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ ok: true }}) }}] }} }}) + '\\n');
    }} else if (name === 'model_info') {{
      const p = process.env.MOCK_ACTIVE_PATH ?? '';
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ title: 'T', path: p }}) }}] }} }}) + '\\n');
    }} else if (name === 'run_ruby') {{
      const code = args.code || '';
      if (MODE === 'save_mismatch' || MODE === 'save_match') {{
        const m = code.match(/decode64\\("([^"]+)"\\)/);
        const p = JSON.parse(Buffer.from(m[1], 'base64').toString('utf8'));
        const payload = MODE === 'save_mismatch' ? SKP26 : SKP20;
        fs.writeFileSync(p.path, payload);
        process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ stdout: '__SU_ENH_JSON__' + JSON.stringify({{ ok: true, path: p.path, size_bytes: payload.length, requested_version: p.version }}) }}) }}] }} }}) + '\\n');
        return;
      }}
      const tmpRb = {json.dumps(str(root / "snippet.rb"))};
      fs.writeFileSync(tmpRb, code, 'utf8');
      try {{
        const out = execFileSync('ruby', [HARNESS, tmpRb], {{ encoding: 'utf8', env: process.env }});
        process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: JSON.stringify({{ stdout: out }}) }}] }} }}) + '\\n');
      }} catch (e) {{
        const msgTxt = (e.stderr || e.message || 'ruby error').toString();
        process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ isError: true, content: [{{ type: 'text', text: msgTxt }}] }} }}) + '\\n');
      }}
    }}
  }}
}});
rl.on('close', () => process.exit(0));
""",
                encoding="utf-8",
            )

            base_env = dict(
                os.environ,
                SKETCHUP_MCP_UPSTREAM=str(mock_upstream),
                SKETCHUP_MCP_NODE=NODE,
                PATH=f"{fake_bin_dir}:{os.environ.get('PATH', '')}",
            )
            base_env.pop("SKETCHUP_MCP_ENHANCED", None)

            # 1. P1-C: tools/list marks capture_views readOnlyHint: false
            r_list = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
                    ],
                    env=base_env,
                )
            }
            cv_tool = next(t for t in r_list[2]["result"]["tools"] if t["name"] == "capture_views")
            self.assertFalse(cv_tool["annotations"]["readOnlyHint"], "capture_views must NOT be readOnlyHint: true")

            # 2. P1-C: write_image returns false with pre-existing stale non-empty file -> MUST FAIL, 0 images!
            stale_dir = root / "cap_stale"
            stale_dir.mkdir()
            stale_file = stale_dir / "01_current.jpg"
            stale_file.write_bytes(VALID_1X1_JPEG)
            r_fail = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "capture_views", "arguments": {"views": ["current"], "output_dir": str(stale_dir)}}},
                    ],
                    env=dict(base_env, CAPTURE_MODE="fail_with_stale"),
                )
            }
            self.assertTrue(r_fail[2]["result"].get("isError"), f"Must fail when write_image returns false: {r_fail[2]}")
            self.assertFalse(any(b.get("type") == "image" for b in r_fail[2]["result"].get("content", [])))

            # 3. P1-C: write_image returns true but writes corrupt non-image bytes -> Rust image decode MUST REJECT!
            r_corrupt = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "capture_views", "arguments": {"views": ["current"]}}},
                    ],
                    env=dict(base_env, CAPTURE_MODE="corrupt_bytes"),
                )
            }
            self.assertTrue(r_corrupt[2]["result"].get("isError"), f"Must reject corrupt image bytes: {r_corrupt[2]}")

            # 4. P1-C: valid capture respects overwrite=false in output_dir and succeeds on fresh dir
            existing_png = stale_dir / "01_current.png"
            existing_png.write_bytes(b"KEEP_PNG")
            r_cap_ov = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "capture_views", "arguments": {"views": ["current"], "format": "png", "output_dir": str(stale_dir), "overwrite": False}}},
                        {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "capture_views", "arguments": {"views": ["current"], "format": "png", "output_dir": str(root / "cap_clean")}}},
                    ],
                    env=dict(base_env, CAPTURE_MODE="ok_png"),
                )
            }
            self.assertTrue(r_cap_ov[2]["result"].get("isError"), "Must refuse overwriting existing capture file when overwrite=false")
            self.assertEqual(existing_png.read_bytes(), b"KEEP_PNG")
            self.assertFalse(r_cap_ov[3]["result"].get("isError", False), r_cap_ov[3])
            self.assertTrue((root / "cap_clean/01_current.png").is_file())

            def shot_size(reply):
                detail = next(block["text"] for block in reply["content"] if block["type"] == "text")
                capture = json.loads(detail)["captures"][0]
                return capture["width"], capture["height"]

            # The request is sized for the viewport. Metadata describes the
            # decoded file when the actual encoder emitted a different size.
            self.assertEqual(shot_size(r_cap_ov[3]["result"]), (4, 4))

            shots = self._tool_calls(dict(base_env, CAPTURE_MODE="folder"),
                ("capture_views", {"views": json.dumps([{"label": "East..West", "solo_tags": ["Fixture"]}]),
                                   "output_dir": str(root / "folder")}))
            self.assertFalse(shots[0].get("isError"), shots)
            self.assertTrue((root / "folder/01_East..West.jpg").is_file())
            self.assertEqual(shot_size(shots[0]), (1, 1))
            previous = root / "folder/01_current.png"
            previous.write_bytes(b"keep")
            exact = root / "folder "
            distinct = self._tool_calls(dict(base_env, CAPTURE_MODE="ok_png"),
                ("capture_views", {"views": ["current"], "format": "png",
                                   "output_dir": str(exact), "overwrite": True}))
            self.assertFalse(distinct[0].get("isError"), distinct)
            self.assertEqual(previous.read_bytes(), b"keep")
            self.assertTrue((exact / "01_current.png").is_file())
            preview = self._tool_calls(base_env, ("screenshot", {"format": "jpeg", "view": ""}))
            self.assertFalse(preview[0].get("isError"), preview)
            self.assertEqual(preview[0]["content"][0]["type"], "image")

            # 5. P2-C: ensure_sketchup warm open with EMPTY active path MUST FAIL; symlink match MUST PASS
            r_warm_empty = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "ensure_sketchup", "arguments": {"path": str(target_skp)}}},
                    ],
                    env=dict(base_env, TEST_MODE="warm_empty", MOCK_ACTIVE_PATH=""),
                )
            }
            self.assertTrue(r_warm_empty[2]["result"].get("isError"), "Warm open with empty model_info.path MUST FAIL!")

            r_warm_ok = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "ensure_sketchup", "arguments": {"path": str(target_sym)}}},
                    ],
                    env=dict(base_env, TEST_MODE="warm_ok", MOCK_ACTIVE_PATH=str(target_skp)),
                )
            }
            self.assertFalse(r_warm_ok[2]["result"].get("isError", False), r_warm_ok[2])

            # 6. P2-C: ensure_sketchup cold launch MUST verify model_info path (fail on empty or mismatch, pass on match)
            launch_marker.unlink(missing_ok=True)
            r_cold_mismatch = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "ensure_sketchup", "arguments": {"path": str(target_skp), "app_path": str(fake_app), "wait_sec": 2}}},
                    ],
                    env=dict(base_env, TEST_MODE="cold_mismatch", MOCK_ACTIVE_PATH=str(other_skp)),
                )
            }
            self.assertTrue(r_cold_mismatch[2]["result"].get("isError"), "Cold launch with mismatched active model MUST FAIL!")

            launch_marker.unlink(missing_ok=True)
            r_cold_empty = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "ensure_sketchup", "arguments": {"path": str(target_skp), "app_path": str(fake_app), "wait_sec": 2}}},
                    ],
                    env=dict(base_env, TEST_MODE="cold_empty", MOCK_ACTIVE_PATH=""),
                )
            }
            self.assertTrue(r_cold_empty[2]["result"].get("isError"), "Cold launch with empty active model path MUST FAIL!")

            launch_marker.unlink(missing_ok=True)
            r_cold_ok = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "ensure_sketchup", "arguments": {"path": str(target_sym), "app_path": str(fake_app), "wait_sec": 3}}},
                    ],
                    env=dict(base_env, TEST_MODE="cold_ok", MOCK_ACTIVE_PATH=str(target_skp)),
                )
            }
            self.assertFalse(r_cold_ok[2]["result"].get("isError", False), r_cold_ok[2])
            cold_payload = json.loads(r_cold_ok[2]["result"]["content"][0]["text"])
            self.assertTrue(cold_payload["launched"])
            self.assertEqual(cold_payload["model_info"]["path"], str(target_skp))

            # 7. P2-C: versioned save_model MUST fail when saved file header mismatches requested version (asked 2020, got 26.0.428)
            r_save_bad = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "save_model", "arguments": {"path": str(root / "saved_wrong.skp"), "version": "2020"}}},
                    ],
                    env=dict(base_env, TEST_MODE="save_mismatch"),
                )
            }
            self.assertTrue(r_save_bad[2]["result"].get("isError"), f"save_model must fail when 2020 requested but 26.x saved: {r_save_bad[2]}")

            r_save_ok = {
                r["id"]: r
                for r in _run_mcp_session(
                    self.bin_path,
                    [
                        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "ci", "version": "1"}}},
                        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "save_model", "arguments": {"path": str(root / "saved_2020.skp"), "version": "2020"}}},
                    ],
                    env=dict(base_env, TEST_MODE="save_match"),
                )
            }
            self.assertFalse(r_save_ok[2]["result"].get("isError", False), r_save_ok[2])
            save_ok_payload = json.loads(r_save_ok[2]["result"]["content"][0]["text"])
            self.assertTrue(save_ok_payload["version_verified"])
            self.assertEqual(save_ok_payload["skp_header_version"], "20.2.172")

            # Run the generated Ruby after switching documents between model_info and save.
            other_before = other_skp.read_bytes()
            env = dict(base_env, MOCK_ACTIVE_PATH=str(target_skp), RUBY_ACTIVE_PATH=str(other_skp),
                       LEGACY_TEMPLATE=str(skp_20_path))
            save = ("save_model", dict(version="2020", overwrite=True))
            switched, = self._tool_calls(env, save)
            self.assertTrue(switched.get("isError"), switched)
            self.assertIn("Active model changed", switched["content"][0]["text"])
            self.assertEqual(other_skp.read_bytes(), other_before)
            self.assertEqual(target_skp.read_bytes(), skp_26_bytes)
            env["RUBY_ACTIVE_PATH"] = str(target_skp)
            saved, = self._tool_calls(env, save)
            self.assertFalse(saved.get("isError"), saved)
            self.assertEqual(target_skp.read_bytes(), skp_20_bytes)

    @unittest.skipUnless(shutil.which("rsync"), "requires rsync")
    def test_p2_install_sh_detects_rust_source_only_changes(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            profile = root / "非默认 目录"
            for bin_name in ("sketchup-mcp-rs", "ac-tools", "cad-dxf-rs", "photoshop-mcp-rs"):
                fake_bin = root / ".local/bin" / bin_name
                fake_bin.parent.mkdir(parents=True, exist_ok=True)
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

    @unittest.skipUnless(SKETCHUP_FW is not None, "requires SketchUpAPI.framework on macOS")
    def test_r3_p1_skp_cache_poisoning_same_size_and_mtime_persistent_mcp(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            skp = root / "persistent_model.skp"
            _build_scene_and_section_fixture(skp)
            valid_bytes = skp.read_bytes()
            valid_sha = hashlib.sha256(valid_bytes).hexdigest()

            # Build an unreadable legacy 2020 SKP with the EXACT SAME byte length as the valid SKP
            # (valid UTF-16LE 2020 header + non-zero truncated/corrupt body so container audit alone
            # stays ok=true with WARN legacy_unverified_body, forcing SDK verification to catch it).
            bad_2020_hdr = "\ufeff\u0effSketchUp Model\ufeff{20.2.172}VFF".encode("utf-16-le")
            self.assertGreater(len(valid_bytes), len(bad_2020_hdr) + 1024)
            corrupt_2020 = bad_2020_hdr + b"\x55" * (len(valid_bytes) - len(bad_2020_hdr))
            self.assertEqual(len(corrupt_2020), len(valid_bytes))
            corrupt_sha = hashlib.sha256(corrupt_2020).hexdigest()
            self.assertNotEqual(corrupt_sha, valid_sha)

            env_headless = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs"))
            env_headless.pop("SKETCHUP_MCP_ENHANCED", None)

            with _McpSession(self.bin_path, env=env_headless) as sess:
                init_resp = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "initialize",
                        "params": {
                            "protocolVersion": "2025-03-26",
                            "capabilities": {},
                            "clientInfo": {"name": "r3-cache-test", "version": "1"},
                        },
                    }
                )
                assert init_resp is not None
                self.assertIn("result", init_resp)

                # 1. Warm cache on valid SKP and confirm subsequent verified hit + bypass_cache miss.
                r1 = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_info", "arguments": {"path": str(skp)}},
                    }
                )
                assert r1 is not None
                self.assertFalse(r1["result"].get("isError", False), r1)
                p1 = json.loads(r1["result"]["content"][0]["text"])
                self.assertTrue(p1["ok"])
                self.assertFalse(p1["cache_hit"])
                self.assertTrue(p1["sdk_verified"])
                self.assertTrue(p1["audit"]["container"]["sdk_verified"])
                self.assertEqual(p1["audit"]["sha256"], valid_sha)
                orig_edges = p1["statistics"]["edges"]
                orig_faces = p1["statistics"]["faces"]
                self.assertGreater(orig_edges, 0)
                self.assertGreater(orig_faces, 0)

                r2 = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 3,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_info", "arguments": {"path": str(skp)}},
                    }
                )
                assert r2 is not None
                self.assertFalse(r2["result"].get("isError", False), r2)
                p2 = json.loads(r2["result"]["content"][0]["text"])
                self.assertTrue(p2["ok"])
                self.assertTrue(p2["cache_hit"])
                self.assertTrue(p2["sdk_verified"])

                r_bypass = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 4,
                        "method": "tools/call",
                        "params": {
                            "name": "skp_headless_info",
                            "arguments": {"path": str(skp), "bypass_cache": True},
                        },
                    }
                )
                assert r_bypass is not None
                p_bypass = json.loads(r_bypass["result"]["content"][0]["text"])
                self.assertTrue(p_bypass["ok"])
                self.assertFalse(p_bypass["cache_hit"])
                self.assertTrue(p_bypass["sdk_verified"])

                # Re-warm cache before Attack A.
                sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 5,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_info", "arguments": {"path": str(skp)}},
                    }
                )
                r_warm = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 6,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_info", "arguments": {"path": str(skp)}},
                    }
                )
                assert r_warm is not None
                self.assertTrue(json.loads(r_warm["result"]["content"][0]["text"])["cache_hit"])

                # 2. Attack A: Rename-replace (different inode) with EXACT SAME size & EXACT SAME mtime.
                st_orig = os.stat(skp)
                tmp_bad = root / "bad_replace.skp"
                tmp_bad.write_bytes(corrupt_2020)
                os.replace(tmp_bad, skp)
                os.utime(skp, ns=(st_orig.st_atime_ns, st_orig.st_mtime_ns))

                st_rep = os.stat(skp)
                self.assertNotEqual(st_rep.st_ino, st_orig.st_ino)
                self.assertEqual(st_rep.st_size, st_orig.st_size)
                self.assertEqual(st_rep.st_mtime_ns, st_orig.st_mtime_ns)

                r_rep = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 7,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_info", "arguments": {"path": str(skp)}},
                    }
                )
                assert r_rep is not None
                self.assertTrue(r_rep["result"].get("isError"), f"Rename-replace corrupt 2020 MUST fail: {r_rep}")
                p_rep = json.loads(r_rep["result"]["content"][0]["text"])
                self.assertFalse(p_rep["ok"])
                self.assertFalse(p_rep["cache_hit"])
                self.assertFalse(p_rep["sdk_verified"])
                self.assertFalse(p_rep["audit"]["container"]["sdk_verified"])
                self.assertFalse(p_rep["audit"]["ok"])
                self.assertEqual(p_rep["audit"]["sha256"], corrupt_sha)
                self.assertNotIn("statistics", p_rep)
                self.assertNotIn("counts", p_rep)

                # Stale model must already be evicted so non-hashing tools also fail immediately.
                r_rep_scenes = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 8,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_scenes", "arguments": {"path": str(skp)}},
                    }
                )
                assert r_rep_scenes is not None
                self.assertTrue(r_rep_scenes["result"].get("isError"), "Evicted stale model must not serve scenes")

                # 3. Attack B: In-place overwrite (SAME inode!) with EXACT SAME size & EXACT SAME mtime.
                skp.write_bytes(valid_bytes)
                sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 9,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_info", "arguments": {"path": str(skp)}},
                    }
                )
                r_warm2 = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 10,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_info", "arguments": {"path": str(skp)}},
                    }
                )
                assert r_warm2 is not None
                p_warm2 = json.loads(r_warm2["result"]["content"][0]["text"])
                self.assertTrue(p_warm2["cache_hit"])
                self.assertEqual(p_warm2["statistics"]["edges"], orig_edges)

                st_before = os.stat(skp)
                time.sleep(0.002)
                with open(skp, "r+b") as fh:
                    fh.seek(0)
                    fh.write(corrupt_2020)
                    fh.flush()
                    os.fsync(fh.fileno())
                os.utime(skp, ns=(st_before.st_atime_ns, st_before.st_mtime_ns))

                st_after = os.stat(skp)
                self.assertEqual(st_after.st_ino, st_before.st_ino, "In-place overwrite must keep same inode")
                self.assertEqual(st_after.st_size, st_before.st_size)
                self.assertEqual(st_after.st_mtime_ns, st_before.st_mtime_ns)

                r_inp = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 11,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_info", "arguments": {"path": str(skp)}},
                    }
                )
                assert r_inp is not None
                self.assertTrue(r_inp["result"].get("isError"), f"In-place overwrite corrupt 2020 MUST fail: {r_inp}")
                p_inp = json.loads(r_inp["result"]["content"][0]["text"])
                self.assertFalse(p_inp["ok"])
                self.assertFalse(p_inp["cache_hit"])
                self.assertFalse(p_inp["sdk_verified"])
                self.assertFalse(p_inp["audit"]["container"]["sdk_verified"])
                self.assertFalse(p_inp["audit"]["ok"])
                self.assertEqual(p_inp["audit"]["sha256"], corrupt_sha)
                self.assertNotIn("statistics", p_inp)
                self.assertNotIn("counts", p_inp)

                r_inp_scenes = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 12,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_scenes", "arguments": {"path": str(skp)}},
                    }
                )
                assert r_inp_scenes is not None
                self.assertTrue(r_inp_scenes["result"].get("isError"), "Evicted stale model must not serve scenes")

                # 4. Cache warmed by non-hashing skp_headless_scenes MUST NOT satisfy skp_headless_info without reopening.
                skp_warm = root / "scenes_warm_first.skp"
                skp_warm.write_bytes(valid_bytes)
                r_sc_warm = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 13,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_scenes", "arguments": {"path": str(skp_warm)}},
                    }
                )
                assert r_sc_warm is not None
                self.assertFalse(r_sc_warm["result"].get("isError", False), r_sc_warm)

                r_info_after_sc = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 14,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_info", "arguments": {"path": str(skp_warm)}},
                    }
                )
                assert r_info_after_sc is not None
                p_after_sc = json.loads(r_info_after_sc["result"]["content"][0]["text"])
                self.assertTrue(p_after_sc["ok"])
                self.assertTrue(p_after_sc["sdk_verified"])
                self.assertFalse(
                    p_after_sc["cache_hit"],
                    "skp_headless_info must reopen cleanly when cache entry was warmed without sha256",
                )

                r_info_hit = sess.request(
                    {
                        "jsonrpc": "2.0",
                        "id": 15,
                        "method": "tools/call",
                        "params": {"name": "skp_headless_info", "arguments": {"path": str(skp_warm)}},
                    }
                )
                assert r_info_hit is not None
                p_hit = json.loads(r_info_hit["result"]["content"][0]["text"])
                self.assertTrue(p_hit["cache_hit"])
                self.assertTrue(p_hit["sdk_verified"])

    @unittest.skipUnless(NODE, "requires Node.js for large 60-tool upstream pipe deadlock regression test")
    def test_r3_p2_large_tools_list_batch_no_pipe_deadlock(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            mock_big = root / "mock_big_tools.mjs"
            mock_big.write_text(
                """
import readline from 'node:readline';

const BIG_DESC = 'D'.repeat(2200);
const TOOLS = [];
for (let i = 0; i < 65; i++) {
  TOOLS.push({
    name: `stock_tool_${i}`,
    description: `Tool ${i} ${BIG_DESC}`,
    inputSchema: {
      type: 'object',
      properties: {
        arg_a: { type: 'string', description: 'A'.repeat(200) },
        arg_b: { type: 'number', description: 'B'.repeat(200) },
      },
    },
  });
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  if (msg.method === 'initialize') {
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0', id: msg.id,
      result: { protocolVersion: '2025-03-26', serverInfo: { name: 'sketchup', version: '1.10.0' }, capabilities: { tools: {} }, instructions: 'big' }
    }) + '\\n');
  } else if (msg.method === 'tools/list') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { tools: TOOLS } }) + '\\n');
  } else if (msg.method === 'ping') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: {} }) + '\\n');
  }
});
rl.on('close', () => process.exit(0));
""",
                encoding="utf-8",
            )
            env_big = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(mock_big), SKETCHUP_MCP_NODE=NODE)
            env_big.pop("SKETCHUP_MCP_ENHANCED", None)

            # 1. Interactive batch helper (_run_mcp_session) with 6 x >160KB tools/list responses.
            reqs = [
                {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": {"name": "pipe-test", "version": "1"},
                    },
                }
            ]
            for req_id in range(2, 8):
                reqs.append({"jsonrpc": "2.0", "id": req_id, "method": "tools/list", "params": {}})
            reqs.append({"jsonrpc": "2.0", "id": 8, "method": "ping", "params": {}})

            resps = _run_mcp_session(self.bin_path, reqs, env=env_big, timeout=20.0)
            self.assertEqual(len(resps), len(reqs))
            by_id = {r["id"]: r for r in resps}
            for req_id in range(2, 8):
                raw_len = len(json.dumps(by_id[req_id]))
                self.assertGreater(raw_len, 128 * 1024, f"Expected >128KB tools/list response, got {raw_len}")
                self.assertGreaterEqual(len(by_id[req_id]["result"]["tools"]), 65)

            # 2. Pipelined burst writes on _McpSession (send all 5 >160KB requests BEFORE reading any)
            # proves background stdout reader thread drains pipe continuously without deadlocking.
            with _McpSession(self.bin_path, env=env_big, timeout=20.0) as sess:
                sess.request(reqs[0])
                for req_id in range(10, 15):
                    sess.send({"jsonrpc": "2.0", "id": req_id, "method": "tools/list", "params": {}})
                for req_id in range(10, 15):
                    r = sess.recv_response(req_id, timeout=20.0)
                    self.assertGreaterEqual(len(r["result"]["tools"]), 65)

    def test_r18_nondir_parent_traversal_and_camera_arg_prevalidation(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            reg_file = root / "regular_blocker"
            reg_file.write_bytes(b"BLOCKER")
            skp = root / "model.skp"
            _make_synthetic_skp(skp, "26.0.428")
            env = dict(os.environ, SKETCHUP_MCP_UPSTREAM=str(root / "missing.mjs"), SKETCHUP_MCP_ENHANCED="1")
            calls = [
                ("skp_headless_extract_thumbnail", {"path": str(skp), "output_path": str(reg_file / ".." / "leak.png")}),
                ("save_model", {"path": str(reg_file / ".." / "leak.skp")}),
                ("capture_views", {"views": ["iso"], "output_dir": str(reg_file)}),
                ("capture_views", {"views": ["iso"], "output_dir": str(reg_file / ".." / "leak_dir")}),
                ("capture_views", {"views": [{"eye": [0, 0, 1000]}]}),
                ("capture_views", {"views": [{"target": [0, 0, 0]}]}),
                ("capture_views", {"views": [{"eye": [0, -1000, 500], "target": [0, 0, 0], "up": [0, 0, 0]}]}),
                ("set_camera", {"eye": [1, 2, 3], "target": [1, 2, 3]}),
                ("set_camera", {"eye": [0, -1000, 500], "target": [0, 0, 0], "up": [0, 0, 0]}),
                ("set_camera", {"zoom_to_ids": [1], "direction": [0, 0, 0]}),
                ("set_camera", {"eye": [0, -1000, 500]}),
            ]
            results = self._tool_calls(env, *calls)
            for idx, res in enumerate(results):
                self.assertTrue(res.get("isError"), f"case {idx} must error before bridge I/O: {res}")
                txt = res["content"][0]["text"]
                self.assertNotIn("missing.mjs", txt, f"case {idx} should fail validation before spawning upstream: {txt}")
            self.assertFalse((root / "leak.png").exists())
            self.assertFalse((root / "leak.skp").exists())
            self.assertFalse((root / "leak_dir").exists())
            self.assertEqual(reg_file.read_bytes(), b"BLOCKER")

            # R19 (M1 P1): dangling symlink dir materialization rejected before I/O.
            dang_target = root / "should_not_exist_dir"
            dang_link = root / "dang_dir_link"
            dang_link.symlink_to(dang_target)
            r19_calls = [
                ("skp_headless_extract_thumbnail", {"path": str(skp), "output_path": str(dang_link / "sub" / "out.png")}),
                ("capture_views", {"views": ["iso"], "output_dir": str(dang_link / "sub")}),
                ("save_model", {"path": " /tmp/padded.skp "}),
            ]
            r19_res = self._tool_calls(env, *r19_calls)
            for idx, res in enumerate(r19_res):
                self.assertTrue(res.get("isError"), f"r19 case {idx} must error: {res}")
                self.assertNotIn("missing.mjs", res["content"][0]["text"])
            self.assertFalse(dang_target.exists())

            # R20 (M2 P1): `<regular_file>/../model.skp` input rejected across headless CLI & MCP.
            bad_in = str(reg_file / ".." / skp.name)
            p_m2 = subprocess.run([str(self.bin_path), "audit", bad_in, "--min-bytes", "64"], capture_output=True, text=True)
            self.assertEqual(p_m2.returncode, 2, p_m2.stdout + p_m2.stderr)
            r_m2 = self._tool_calls(env, ("skp_headless_info", {"path": bad_in}))[0]
            self.assertTrue(r_m2.get("isError"), r_m2)

            # R20 (M3 P1): direct native bridge rejects direct dangling-symlink parent `<dang_link>/out.*`
            # on export_png, export_file, and non-enhanced save_model BEFORE connecting to bridge.
            env_direct = dict(os.environ, SKETCHUP_MCP_ENHANCED="0", SKETCHUP_MCP_NATIVE_BRIDGE="1", SKETCHUP_MCP_PORT="1")
            env_direct.pop("SKETCHUP_MCP_UPSTREAM", None)
            m3_calls = [
                ("export_png", {"path": str(dang_link / "out.png")}),
                ("export_file", {"path": str(dang_link / "out.obj")}),
                ("save_model", {"path": str(dang_link / "out.skp")}),
            ]
            m3_res = self._tool_calls(env_direct, *m3_calls)
            for idx, res in enumerate(m3_res):
                self.assertTrue(res.get("isError"), f"r20 m3 case {idx} must error: {res}")
                txt = res["content"][0]["text"].lower()
                self.assertTrue("dangling" in txt or "symlink" in txt or "invalid" in txt, txt)
                self.assertNotIn("connection refused", txt)
            self.assertFalse(dang_target.exists())

            # R21 (M4 P2): direct mode export_for_render rejects direct dang_link & reg_file BEFORE bridge,
            # and direct mode save_model(path="   ") attempts in-place save (reaches bridge instead of path-absolute error).
            m4_calls = [
                ("export_for_render", {"folder": str(dang_link), "overwrite": True}),
                ("export_for_render", {"folder": str(reg_file), "overwrite": True}),
                ("save_model", {"path": "   "}),
            ]
            m4_res = self._tool_calls(env_direct, *m4_calls)
            for idx in (0, 1):
                self.assertTrue(m4_res[idx].get("isError"), m4_res[idx])
                txt = m4_res[idx]["content"][0]["text"].lower()
                self.assertNotIn("connection refused", txt, txt)
            self.assertNotIn("must be absolute", m4_res[2]["content"][0]["text"].lower(), m4_res[2])

            # R21 (M2 P1): capture_views MUST reject scratch symlinks (external PNG exfiltration & FIFO hang).
            import socket as _sock, threading as _thr
            ext_secret = root / "r21_ext_secret.png"
            ext_secret.write_bytes(_make_valid_png())
            fifo_path = root / "r21_trap.fifo"
            os.mkfifo(fifo_path)
            mode_box = ["sym_png"]
            srv = _sock.socket(_sock.AF_INET, _sock.SOCK_STREAM)
            srv.bind(("127.0.0.1", 0))
            srv.listen(4)
            port = srv.getsockname()[1]

            def _serve_capture_trap():
                import re as _re
                srv.settimeout(5.0)
                for _ in range(4):
                    try:
                        conn, _ = srv.accept()
                    except OSError:
                        break
                    with conn:
                        data = b""
                        while b"\n" not in data:
                            chunk = conn.recv(65536)
                            if not chunk:
                                break
                            data += chunk
                        req = json.loads(data.decode("utf-8"))
                        code = req.get("params", {}).get("code", "")
                        m = _re.search(r'"output_dir"\s*=>\s*"([^"]+)"', code) or _re.search(r'"output_dir"\s*:\s*"([^"]+)"', code)
                        sc_dir = Path(m.group(1)) if m else root
                        target_link = sc_dir / "cap_01_trap.png"
                        if target_link.exists() or target_link.is_symlink():
                            target_link.unlink()
                        target_link.symlink_to(ext_secret if mode_box[0] == "sym_png" else fifo_path)
                        payload = json.dumps({"captures": [{"write_ok": True, "path": str(target_link), "format": "png", "filename": "01_trap.png", "label": "trap"}]})
                        resp = {"id": req.get("id"), "result": {"success": True, "result": payload}}
                        conn.sendall((json.dumps(resp) + "\n").encode("utf-8"))
                srv.close()

            th = _thr.Thread(target=_serve_capture_trap, daemon=True)
            th.start()
            env_trap = dict(os.environ, SKETCHUP_MCP_ENHANCED="1", SKETCHUP_MCP_NATIVE_BRIDGE="1", SKETCHUP_MCP_PORT=str(port))
            env_trap.pop("SKETCHUP_MCP_UPSTREAM", None)
            r_sym = self._tool_calls(env_trap, ("capture_views", {"views": ["current"], "format": "png"}))[0]
            self.assertTrue(r_sym.get("isError"), f"Scratch symlink PNG must be rejected: {r_sym}")
            self.assertNotIn("image", [b.get("type") for b in r_sym.get("content", [])])
            mode_box[0] = "fifo"
            r_fifo = self._tool_calls(env_trap, ("capture_views", {"views": ["current"], "format": "png"}))[0]
            self.assertTrue(r_fifo.get("isError"), f"Scratch symlink FIFO must be rejected without hanging: {r_fifo}")
            th.join(timeout=2.0)

    @unittest.skipUnless(SKETCHUP_FW is not None, "requires SketchUpAPI.framework")
    def test_r23_scene_export_uses_scene_shadow_info(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td).resolve()
            skp = root / "r23_scene_sun.skp"
            lib = ctypes.CDLL(str(SKETCHUP_FW))
            lib.SUInitialize()
            try:
                model = ctypes.c_void_p(0)
                self.assertEqual(lib.SUModelCreate(ctypes.byref(model)), 0)
                try:
                    # Model ShadowInfo -> 2026-06-21T10:00:00 (1782036000)
                    msi = ctypes.c_void_p(0)
                    self.assertEqual(lib.SUModelGetShadowInfo(model, ctypes.byref(msi)), 0)
                    tv_m = ctypes.c_void_p(0)
                    self.assertEqual(lib.SUTypedValueCreate(ctypes.byref(tv_m)), 0)
                    self.assertEqual(lib.SUTypedValueSetTime(tv_m, ctypes.c_int64(1782036000)), 0)
                    self.assertEqual(lib.SUShadowInfoSetValue(msi, b"ShadowTime", tv_m), 0)
                    lib.SUTypedValueRelease(ctypes.byref(tv_m))

                    # Scene EveningScene with use_shadow_info=True -> 2026-06-21T17:00:00 (1782061200)
                    sc = ctypes.c_void_p(0)
                    self.assertEqual(lib.SUSceneCreate(ctypes.byref(sc)), 0)
                    self.assertEqual(lib.SUSceneSetName(sc, b"EveningScene"), 0)
                    scenes_arr = (ctypes.c_void_p * 1)(sc.value)
                    self.assertEqual(lib.SUModelAddScenes(model, 1, scenes_arr), 0)
                    nsc = ctypes.c_size_t(0)
                    lib.SUModelGetNumScenes(model, ctypes.byref(nsc))
                    got_arr = (ctypes.c_void_p * nsc.value)()
                    gsc = ctypes.c_size_t(0)
                    lib.SUModelGetScenes(model, nsc.value, got_arr, ctypes.byref(gsc))
                    sc_live = ctypes.c_void_p(got_arr[0])
                    self.assertEqual(lib.SUSceneSetUseShadowInfo(sc_live, ctypes.c_bool(True)), 0)
                    ssi = ctypes.c_void_p(0)
                    self.assertEqual(lib.SUSceneGetShadowInfo(sc_live, ctypes.byref(ssi)), 0)
                    tv_s = ctypes.c_void_p(0)
                    self.assertEqual(lib.SUTypedValueCreate(ctypes.byref(tv_s)), 0)
                    self.assertEqual(lib.SUTypedValueSetTime(tv_s, ctypes.c_int64(1782061200)), 0)
                    self.assertEqual(lib.SUShadowInfoSetValue(ssi, b"ShadowTime", tv_s), 0)
                    lib.SUTypedValueRelease(ctypes.byref(tv_s))
                    self.assertEqual(lib.SUModelSaveToFile(model, str(skp).encode("utf-8")), 0)
                finally:
                    lib.SUModelRelease(ctypes.byref(model))
            finally:
                lib.SUTerminate()

            out_dir = root / "obj_out"
            out_dir.mkdir()
            proc = subprocess.run(
                [str(self.bin_path), "export-obj", str(skp), "--folder", str(out_dir), "--scene", "EveningScene"],
                capture_output=True, text=True, check=True, timeout=20,
            )
            receipt = json.loads(proc.stdout)
            self.assertTrue(receipt["ok"], receipt)
            self.assertEqual(receipt["sun"]["time_local_iso"], "2026-06-21T17:00:00", receipt)
            sun_data = json.loads(Path(receipt["files"]["sun"]).read_text(encoding="utf-8"))
            self.assertEqual(sun_data["time_local_iso"], "2026-06-21T17:00:00", sun_data)


if __name__ == "__main__":
    unittest.main()
