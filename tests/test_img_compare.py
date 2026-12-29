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


def png(path, size, pixels):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    w, h = size
    rows = b"".join(b"\0" + b"".join(bytes(pixels(x, y)) for x in range(w)) for y in range(h))
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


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


if __name__ == "__main__":
    unittest.main()
