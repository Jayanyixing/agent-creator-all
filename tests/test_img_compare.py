"""Image-to-render comparison through the native CLI and the dependency-free wrapper."""
from __future__ import annotations

import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib

from rust_checks import CARGO, SKILL, build_binary


WRAPPER = SKILL / "blender-workbench/scripts/compare.py"
CLEAR = (0, 0, 0, 0)
RED = (255, 0, 0, 255)
WHITE = (255, 255, 255, 255)


def png(path, size, pixels, *, depth=8, color_type=6, transparent_gray=None):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    w, h = size
    rows = b"".join(b"\0" + b"".join(bytes(pixels(x, y)) for x in range(w)) for y in range(h))
    alpha = b"" if transparent_gray is None else chunk(b"tRNS", struct.pack(">H", transparent_gray))
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, color_type, 0, 0, 0))
                     + alpha + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


@unittest.skipUnless(CARGO, "requires cargo")
class ImageCompareTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tool = build_binary("ac-tools")

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.out = self.root / "结果"
        self.a, self.b = self.root / "a.png", self.root / "b.png"
        self.spec = self.root / "spec.json"
        png(self.a, (20, 16), lambda x, y: RED if (x, y) == (2, 3) else CLEAR)
        png(self.b, (20, 16), lambda x, y: RED if (x, y) == (5, 7) else CLEAR)

    def invoke(self, *options, expect=0, wrapper=False, a=None, b=None, spec=None):
        cmd = [sys.executable, "-S", str(WRAPPER)] if wrapper else [str(self.tool), "img-compare"]
        args = ["--reference", str(a or self.a), "--candidate", str(b or self.b), "--out", str(self.out)]
        if spec is not None:
            self.spec.write_text(json.dumps(spec), encoding="utf-8")
            args.extend(["--spec", str(self.spec)])
        proc = subprocess.run([*cmd, *args, *options], env=dict(os.environ, AC_TOOLS_BIN=str(self.tool)),
                              capture_output=True, text=True, timeout=12)
        self.assertEqual(proc.returncode, expect, proc)
        if expect:
            self.assertFalse(proc.stdout)
            error = json.loads(proc.stderr)
            self.assertEqual(error["status"], "error")
            return error["error"]
        report = json.loads(proc.stdout)
        self.assertEqual((self.out / "report.json").read_text(), proc.stdout)
        w, h = report["comparison_dimensions_wh"]
        for key, dims in (("overlay", (w, h + 24)), ("side_by_side", (w * 2 + 8, h + 48))):
            data = Path(report["artifacts"][key]).read_bytes()
            self.assertEqual(struct.unpack(">II", data[16:24]), dims)
            self.assertTrue(data.endswith(b"IEND\xaeB\x60\x82"))
        return report

    def test_alignment_and_landmarks_keep_raw_canvas(self):
        spec = {"landmarks": [{"name": "角点", "reference": [2, 3], "candidate": [5, 7]}]}
        first = self.invoke(spec=spec, wrapper=True)
        self.assertEqual(first["raw"]["symmetric_contour_distance_px"], {"mean": 5, "p95": 5})
        self.assertEqual(first["raw"]["centroid_delta_xy"], [3, 4])
        self.assertEqual(first["raw"]["silhouette_iou"], 0)
        self.assertEqual(first["raw"]["reference"]["bbox_xyxy"], [2, 3, 3, 4])
        self.assertEqual(first["landmarks"][0]["distance_px"], 5)
        raw = (self.out / "side_by_side.png").read_bytes()
        second = self.invoke("--align", "bbox", "--overwrite", spec=spec)
        self.assertEqual(first["raw"], second["raw"])
        self.assertEqual(second["alignment"]["candidate_affine_2x3"], [[1, 0, -3], [0, 1, -4]])
        self.assertEqual(second["aligned"]["silhouette_iou"], 1)
        self.assertEqual(second["aligned_landmarks"][0]["distance_px"], 0)
        self.assertEqual((self.out / "side_by_side.png").read_bytes(), raw)

    def test_default_opaque_empty_and_unavailable(self):
        png(self.a, (20, 16), lambda x, y: RED)
        png(self.b, (20, 16), lambda x, y: CLEAR)
        rep = self.invoke("--align=bbox")
        self.assertEqual(rep["status"], "visual_only")
        self.assertIsNone(rep["raw"]["silhouette_iou"])
        self.assertEqual(rep["raw"]["status"], "unavailable_segmentation")
        self.assertIsNone(rep["raw"]["reference"])
        self.assertFalse(rep["alignment"]["applied"])
        self.assertNotIn("aligned", rep)
        explicit = self.invoke("--overwrite", spec={"reference": {"alpha": True}})
        self.assertEqual(explicit["raw"]["status"], "empty_candidate")
        both = self.invoke("--overwrite", a=self.b)
        self.assertEqual(both["raw"]["status"], "empty_both")
        self.assertIsNone(both["raw"]["silhouette_iou"])
        self.assertIsNone(both["raw"]["symmetric_contour_distance_px"]["p95"])

    def test_implicit_alpha_needs_background_but_explicit_selectors_can_fill_canvas(self):
        for alpha in (128, 254, 127):
            background = (255, 255, 255, alpha)
            png(self.a, (20, 16), lambda x, y: RED if x < 5 else background)
            png(self.b, (20, 16), lambda x, y: RED if x >= 15 else background)
            report = self.invoke("--overwrite", "--align=bbox", wrapper=True)
            if alpha == 127:
                self.assertEqual(report["raw"]["silhouette_iou"], 0)
                continue
            self.assertEqual(report["status"], "visual_only")
            self.assertIsNone(report["raw"]["silhouette_iou"])
            self.assertIsNone(report["raw"]["symmetric_contour_distance_px"]["p95"])
            self.assertFalse(report["alignment"]["applied"])

            png(self.root / "full.png", (20, 16), lambda x, y: WHITE)
            for selector in ({"alpha": True}, {"mask": "full.png"},
                             {"hsv": {"lower": [0, 0, 0], "upper": [179, 255, 255]}}):
                explicit = self.invoke("--overwrite", spec={"reference": selector, "candidate": selector})
                self.assertEqual(explicit["raw"]["silhouette_iou"], 1)

    def test_16bit_grayscale_display_and_hsv_preserve_brightness_but_masks_use_raw_labels(self):
        gray = lambda x: 8 if x < 10 else 230
        png(self.a, (20, 16), lambda x, y: (gray(x),), color_type=0)
        png(self.b, (20, 16), lambda x, y: struct.pack(">H", 257 * gray(x)), depth=16, color_type=0)
        bright = {"hsv": {"lower": [0, 0, 200], "upper": [0, 0, 255]}}
        report = self.invoke(spec={"reference": bright, "candidate": bright})
        self.assertEqual(report["raw"]["silhouette_iou"], 1)
        self.assertEqual(report["raw"]["candidate"]["area_px"], 160)
        sheet = (self.out / "side_by_side.png").read_bytes()
        self.invoke("--overwrite", b=self.a)
        self.assertEqual(sheet, (self.out / "side_by_side.png").read_bytes())
        png(self.b, (20, 16), lambda x, y: struct.pack(">H", 127 if x < 10 else 128),
            depth=16, color_type=0)
        report = self.invoke("--overwrite", spec={"reference": bright, "candidate": {"mask": self.b.name}})
        self.assertEqual(report["raw"]["silhouette_iou"], 1)

    def test_gray16_transparency_key_preserves_mask_labels_only(self):
        png(self.a, (20, 16), lambda x, y: CLEAR if x < 10 else RED)
        mask = {"candidate": {"mask": self.b.name}}
        for key in (255, 0):
            # Pillow reads grayscale + tRNS as I;16, even if the label itself is transparent.
            png(self.b, (20, 16), lambda x, y: struct.pack(">H", 0 if x < 10 else 255),
                depth=16, color_type=0, transparent_gray=key)
            self.assertEqual(self.invoke("--overwrite", spec=mask)["raw"]["silhouette_iou"], 1)
        # Used as an image, the key still controls alpha and 255/65535 scales to 1/255.
        dim = {"candidate": {"hsv": {"lower": [0, 0, 0], "upper": [0, 0, 1]}}}
        self.assertEqual(self.invoke("--overwrite", spec=dim)["raw"]["silhouette_iou"], 1)
        # True grayscale + alpha is multi-channel. Its luminance is scaled even as a mask.
        png(self.b, (20, 16), lambda x, y: struct.pack(">HH", 255, 65535) if x < 10 else struct.pack(">HH", 65535, 0),
            depth=16, color_type=4)
        self.assertEqual(self.invoke("--overwrite", spec=mask)["raw"]["silhouette_iou"], 1)
        self.assertEqual(self.invoke("--overwrite", spec=dim)["raw"]["candidate"]["bbox_xyxy"], [0, 0, 10, 16])
        self.assertEqual(self.invoke("--overwrite")["raw"]["candidate"]["bbox_xyxy"], [0, 0, 10, 16])

    def test_hsv_alpha_threshold_external_mask_and_topology(self):
        def ring(x, y):
            return ((1 <= x <= 6 and 1 <= y <= 6 and (x in (1, 6) or y in (1, 6)))
                    or (x, y) in [(7, 7), (10, 8)])

        png(self.a, (20, 16), lambda x, y: RED if ring(x, y) else (255, 0, 0, 127))
        png(self.b, (20, 16), lambda x, y: WHITE)
        png(self.root / "mask.png", (20, 16), lambda x, y: (128, 128, 128, 0) if ring(x, y)
            else (127, 127, 127, 255))
        spec = {"reference": {"hsv": {"lower": [0, 255, 255], "upper": [0, 255, 255]}},
                "candidate": {"mask": "mask.png"},
                "regions": [{"name": "all", "min_component_area": 1},
                            {"name": "edge", "rect": [0, 0, .15, 1], "candidate": {"alpha": True}}]}
        rep = self.invoke(spec=spec)
        left = rep["raw"]["reference"]
        self.assertEqual((rep["raw"]["silhouette_iou"], left["area_px"]), (1, 22))
        self.assertEqual((left["components"], left["enclosed_holes"]), (1, 1))
        self.assertEqual(rep["regions"][0]["raw"]["reference"]["components"], 2)
        sub = rep["regions"][1]["raw"]
        self.assertEqual(sub["reference"]["enclosed_holes"], 0)
        self.assertEqual(sub["candidate"]["area_px"], 48)

    def test_fit_pad_reference_and_original_region_coordinates(self):
        png(self.b, (10, 8), lambda x, y: RED if (x, y) in ((1, 1), (4, 1)) else CLEAR)
        spec = {"regions": [{"name": "part", "rect": [0, 0, .25, 1]}],
                "landmarks": [{"reference": [2, 3], "candidate": [1, 1]}]}
        self.assertIn("--fit", self.invoke(expect=2))
        pad = self.invoke("--fit=pad", spec=spec)
        self.assertEqual(pad["regions"][0]["raw"]["candidate"]["area_px"], 1)
        self.assertEqual(pad["landmarks"][0]["candidate_xy"], [1, 1])
        fit = self.invoke("--fit", "reference", "--overwrite", spec=spec)
        self.assertEqual(fit["raw"]["candidate"]["area_px"], 8)
        self.assertEqual(fit["regions"][0]["raw"]["candidate"]["area_px"], 4)
        self.assertEqual(fit["landmarks"][0]["candidate_xy"], [2.5, 2.5])

    def test_bad_cli_specs_and_images_do_not_publish(self):
        for spec in ([], {"other": 1}, {"reference": {"alpha": False}},
                     {"candidate": {"alpha": True, "mask": "missing.png"}},
                     {"reference": {"hsv": {"lower": [11, 0, 0], "upper": [10, 0, 0]}}},
                     {"candidate": {"hsv": {"lower": [0, False, 0], "upper": [179, 255, 255]}}},
                     {"regions": [{"name": "x", "min_component_area": True}]},
                     {"regions": [{"name": "x", "rect": [0, 0, 0, 1]}]},
                     {"landmarks": [{"reference": [20, 3], "candidate": [5, 7]}]}):
            with self.subTest(spec=spec):
                self.invoke(expect=2, spec=spec)
        self.invoke("--align", "feature", expect=2)
        png(self.root / "tiny.png", (1, 1), lambda x, y: WHITE)
        self.assertIn("dimensions", self.invoke(expect=2, spec={"candidate": {"mask": "tiny.png"}}))
        self.b.write_bytes(self.b.read_bytes()[:-12])
        self.invoke(expect=2)
        self.b.write_bytes(b"corrupt")
        self.invoke(expect=2, wrapper=True)
        self.assertFalse(self.out.exists())

    def test_final_directory_preflight_leaves_mtime_and_ancestors_untouched(self):
        target = self.root / "target"
        target.mkdir()
        link = self.root / "link"
        link.symlink_to(target, target_is_directory=True)
        dangling = self.root / "dangling"
        dangling.symlink_to("missing", target_is_directory=True)
        pipe = self.root / "pipe"
        os.mkfifo(pipe)
        os.utime(target, (1700000000, 1700000000))
        before = target.stat().st_mtime_ns
        ghost = self.root / "ghost"
        for dest in (str(link) + "/", str(link) + "//./", str(dangling) + "/",
                     ghost / "nested" / "..", ghost / "nested" / ".." / "out",
                     self.a / "not-a-folder", pipe):
            with self.subTest(dest=dest):
                self.out = dest
                self.invoke("--overwrite", expect=2)
                self.assertEqual(target.stat().st_mtime_ns, before)
                self.assertEqual(list(target.iterdir()), [])
                self.assertFalse(ghost.exists())
                self.assertFalse((self.root / "missing").exists())
        self.out = ghost / "nested" / "out"
        self.invoke(a=pipe, expect=2)
        self.assertFalse(ghost.exists())
        self.out = target / ".." / "fresh"
        self.invoke()

    def test_canvas_limits_precede_decode_and_use_actual_fit(self):
        def chunk(tag, data):
            return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

        # A valid 2,000,000 x 1 one-bit PNG needs just 250,001 raw bytes.
        # Mismatched sizes also prevent output allocation on an old binary.
        wide = self.root / "wide.png"
        wide.write_bytes(b"\x89PNG\r\n\x1a\n"
                         + chunk(b"IHDR", struct.pack(">IIBBBBB", 2_000_000, 1, 1, 0, 0, 0, 0))
                         + chunk(b"IDAT", zlib.compress(bytes(250_001))) + chunk(b"IEND", b""))
        error = self.invoke(b=wide, expect=2)
        self.assertNotIn("Image dimensions differ", error)
        self.assertFalse(self.out.exists())
        # Width 33,000 fits as input, but not when doubled for a contact sheet.
        png(wide, (33_000, 1), lambda x, y: WHITE)
        self.assertIn("side_by_side.png", self.invoke("--fit", "pad", b=wide, expect=2))
        self.assertFalse(self.out.exists())
        self.assertEqual(self.invoke("--fit", "reference", b=wide)["comparison_dimensions_wh"], [20, 16])

    def test_option_values_with_leading_dashes_and_actual_help(self):
        self.invoke(a="-h", expect=2)
        self.invoke(b="--help", expect=2)
        self.out = "-h"
        self.invoke(expect=2)
        for item in ("--ref", "-h"):
            (self.root / item).write_bytes(self.a.read_bytes())
        cmd = [self.tool, "img-compare"]
        help_text = subprocess.run([*cmd, "--help"], cwd=self.root, capture_output=True, text=True,
                                   timeout=10, check=True)
        self.assertIn("Usage:", help_text.stdout)
        result = subprocess.run([*cmd, "--reference=--ref", "--candidate=-h", "--out=--target"],
                                cwd=self.root, capture_output=True, text=True, timeout=10, check=True)
        report = json.loads(result.stdout)
        self.assertEqual(report["raw"]["silhouette_iou"], 1)
        self.assertEqual(Path(report["artifacts"]["report"]), self.root / "--target/report.json")

    def test_float64_percentile_interpolation(self):
        # Nearest distances are [1, 7] and [1]. The 95th percentile of the
        # three pooled samples is 6.4 with double-precision linear interpolation.
        png(self.b, (20, 16), lambda x, y: RED if y == 3 and x in (3, 9) else CLEAR)
        value = self.invoke()["raw"]["symmetric_contour_distance_px"]["p95"]
        self.assertAlmostEqual(value, 6.4, places=12)

    def test_protect_all_sources_and_output_aliases(self):
        self.invoke()
        keep = self.out / "other.txt"
        keep.write_bytes(b"preserve")
        self.invoke(expect=2)
        alias = self.out / "overlay.png"
        self.invoke("--overwrite", a=alias, expect=2)
        png(alias, (20, 16), lambda x, y: WHITE)
        mask_bytes = alias.read_bytes()
        self.invoke("--overwrite", spec={"regions": [{"name": "x", "reference": {"mask": str(alias)}}]},
                    expect=2)
        self.assertEqual(alias.read_bytes(), mask_bytes)
        report = self.out / "report.json"
        report.write_text("{}", encoding="utf-8")
        self.invoke("--overwrite", "--spec", str(report), expect=2)
        self.assertEqual(report.read_text(), "{}")
        before = self.a.read_bytes()
        for kind in ("symbolic", "hard", "pipe", "directory"):
            with self.subTest(kind=kind):
                alias.unlink()
                if kind == "symbolic":
                    alias.symlink_to(self.a)
                elif kind == "hard":
                    os.link(self.a, alias)
                elif kind == "pipe":
                    os.mkfifo(alias)
                else:
                    alias.mkdir()
                self.invoke("--overwrite", expect=2)
                self.assertEqual(self.a.read_bytes(), before)
        alias.rmdir()
        fifo = self.root / "fifo"
        os.mkfifo(fifo)
        self.invoke("--overwrite", a=fifo, expect=2)
        self.invoke("--overwrite", "--spec", str(fifo), expect=2)
        self.invoke("--overwrite", spec={"candidate": {"mask": "fifo"}}, expect=2)
        self.invoke("--overwrite")
        self.assertEqual(keep.read_bytes(), b"preserve")

    def test_compare_wrapper_fails_closed_on_invalid_explicit_ac_tools_bin(self):
        script = Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/blender-workbench/scripts/compare.py"
        env = dict(os.environ, AC_TOOLS_BIN=str(self.root / "does_not_exist_ac_tools"))
        proc = subprocess.run(
            [sys.executable, "-S", str(script), "--reference", str(self.a), "--candidate", str(self.b), "--out", str(self.root / "out_bad_bin")],
            env=env, capture_output=True, text=True, timeout=10,
        )
        self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
        self.assertIn("AC_TOOLS_BIN", proc.stderr)
        self.assertFalse((self.root / "out_bad_bin").exists())

    def test_rejects_dir_like_input_paths_and_wrapper_ac_tools_bin(self):
        self.spec.write_text("{}", encoding="utf-8")
        for suffix in ("/", "/."):
            with self.subTest(field="reference", suffix=suffix):
                self.invoke(a=f"{self.a}{suffix}", expect=2)
            with self.subTest(field="candidate", suffix=suffix):
                self.invoke(b=f"{self.b}{suffix}", expect=2)
            with self.subTest(field="spec", suffix=suffix):
                proc = subprocess.run(
                    [str(self.tool), "img-compare",
                     "--reference", str(self.a), "--candidate", str(self.b),
                     "--spec", f"{self.spec}{suffix}", "--out", str(self.out)],
                    capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                self.assertFalse(proc.stdout)
                self.assertEqual(json.loads(proc.stderr)["status"], "error")
        script = Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/blender-workbench/scripts/compare.py"
        for bad_bin in ("", "   ", f"{self.tool}/", f"{self.tool}/."):
            with self.subTest(bad_bin=bad_bin):
                env = dict(os.environ, AC_TOOLS_BIN=bad_bin)
                proc = subprocess.run(
                    [sys.executable, "-S", str(script),
                     "--reference", str(self.a), "--candidate", str(self.b),
                     "--out", str(self.root / "out_bad_bin_r15")],
                    env=env, capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                self.assertEqual(json.loads(proc.stderr)["status"], "error")
                self.assertFalse((self.root / "out_bad_bin_r15").exists())

    def test_rejects_duplicate_spec_keys_and_invalid_landmark_schema(self):
        # First create a valid output directory to test overwrite protection against duplicate mask keys.
        self.invoke()
        overlay = self.out / "overlay.png"
        orig_overlay = overlay.read_bytes()
        mask1 = self.root / "mask1.png"
        png(mask1, (20, 16), lambda x, y: WHITE)
        dup_specs = [
            f'{{"reference":{{"mask":{json.dumps(str(overlay))},"mask":{json.dumps(str(mask1))}}},"candidate":{{"alpha":true}}}}',
            f'{{"reference":{{"mask":{json.dumps(str(mask1))}}},"ref\\u0065rence":{{"mask":{json.dumps(str(mask1))}}}}}',
            '{"landmarks":[{"name":"tip","reference":[1,1],"candidate":[1,1],"bogus_key":999}]}',
            '{"landmarks":[{"name":"","reference":[1,1],"candidate":[1,1]}]}',
        ]
        for idx, raw_spec in enumerate(dup_specs):
            with self.subTest(idx=idx):
                sp = self.root / f"bad_spec_{idx}.json"
                sp.write_text(raw_spec, encoding="utf-8")
                proc = subprocess.run(
                    [str(self.tool), "img-compare",
                     "--reference", str(self.a), "--candidate", str(self.b),
                     "--spec", str(sp), "--out", str(self.out), "--overwrite"],
                    capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                self.assertFalse(proc.stdout)
                self.assertEqual(json.loads(proc.stderr)["status"], "error")
        self.assertEqual(overlay.read_bytes(), orig_overlay)

        # R17: Truncated progressive JPEG with a COM segment containing decoy 0xFF 0xD9 after first SOS must fail.
        try:
            from PIL import Image as _PilImg
        except ImportError:
            _PilImg = None
        if _PilImg is not None:
            full_jpg = self.root / "prog_full.jpg"
            im = _PilImg.new("RGB", (32, 32))
            im.putdata([((x * 8) % 256, (y * 8) % 256, 128) for y in range(32) for x in range(32)])
            im.save(full_jpg, format="JPEG", progressive=True, quality=85)
            jb = full_jpg.read_bytes()
            first_sos = jb.find(b"\xff\xda")
            second_sos = jb.find(b"\xff\xda", first_sos + 4) if first_sos >= 0 else -1
            self.assertGreater(second_sos, 0)
            evil_jpg = self.root / "prog_trunc.jpg"
            evil_jpg.write_bytes(jb[:second_sos] + b"\xff\xfe\x00\x04\xff\xd9" + jb[second_sos:second_sos + 10])
            p_ep = subprocess.run(
                [str(self.tool), "img-compare",
                 "--reference", str(full_jpg), "--candidate", str(evil_jpg),
                 "--out", str(self.root / "out_prog_trunc")],
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(p_ep.returncode, 2, p_ep.stdout + p_ep.stderr)
            self.assertEqual(json.loads(p_ep.stderr)["status"], "error")

        # R28 (OUT-5 P2): Truncated PNG missing outer IEND must fail even when eXIf contains an embedded PNG thumbnail with IEND.
        import struct, zlib
        def _png_chunk(tag: bytes, data: bytes) -> bytes:
            return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        def _make_png(w: int, h: int, extra: bytes = b"", iend: bool = True) -> bytes:
            ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
            raw = b"".join(b"\x00" + bytes([255, 0, 0, 255]) * w for _ in range(h))
            out_b = b"\x89PNG\r\n\x1a\n" + _png_chunk(b"IHDR", ihdr) + extra + _png_chunk(b"IDAT", zlib.compress(raw))
            return out_b + (_png_chunk(b"IEND", b"") if iend else b"")
        ref_p = self.root / "r28_ref.png"
        ref_p.write_bytes(_make_png(8, 8))
        exif_c = _png_chunk(b"eXIf", b"Exif\x00\x00" + _make_png(2, 2))
        trunc_exif = self.root / "r28_trunc_exif.png"
        trunc_exif.write_bytes(_make_png(8, 8, extra=exif_c, iend=False) + b"\x00\x00\x00\x20tEXtpartial")
        p_te = subprocess.run(
            [str(self.tool), "img-compare", "--reference", str(ref_p), "--candidate", str(trunc_exif),
             "--out", str(self.root / "r28_out_te")],
            capture_output=True, text=True, timeout=10,
        )
        self.assertEqual(p_te.returncode, 2, p_te.stdout + p_te.stderr)
        self.assertEqual(json.loads(p_te.stderr)["status"], "error")


if __name__ == "__main__":
    unittest.main()
