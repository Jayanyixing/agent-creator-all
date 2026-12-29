"""Native PDF regression cases, using only the Python standard library."""
from __future__ import annotations

import base64
import hashlib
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


def stream(content, attrs="", compress=False):
    data = content.encode("ascii") if isinstance(content, str) else content
    if compress:
        data = zlib.compress(data)
        attrs += " /Filter /FlateDecode"
    return f"<< /Length {len(data)} {attrs} >>\nstream\n".encode() + data + b"\nendstream"


def plot(path, content, *, page="", parent="", extras=(), contents="5 0 R", compress=False):
    """A blank first page and a vector second page. Extra objects start at 6."""
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        f"<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 200 200] {parent} >>".encode(),
        b"<< /Type /Page /Parent 2 0 R >>",
        f"<< /Type /Page /Parent 2 0 R /Contents {contents} {page} >>".encode(),
        stream(content, compress=compress), *extras,
    ]
    data = bytearray(b"%PDF-1.6\n%\xe2\xe3\xcf\xd3\n")
    offsets = []
    for i, obj in enumerate(objects, 1):
        offsets.append(len(data))
        data.extend(f"{i} 0 obj\n".encode() + obj + b"\nendobj\n")
    start = len(data)
    data.extend(f"xref\n0 {len(objects)+1}\n0000000000 65535 f \n".encode())
    for offset in offsets:
        data.extend(f"{offset:010d} 00000 n \n".encode())
    data.extend(f"trailer\n<< /Size {len(objects)+1} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n".encode())
    path.write_bytes(data)


@unittest.skipUnless(CARGO, "requires the native ac-tools build")
class OverlayTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = build_binary("ac-tools")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.ref, self.gen, self.control = [self.root / name for name in ("改前.pdf", "改后.pdf", "controls.json")]
        self.points = [[0, 0], [100, 0], [0, 100]]
        self.controls()
        for p in [self.ref, self.gen]:
            plot(p, "1 w 20 30 m 120 30 l S")

    def controls(self, **kwargs):
        values = dict(reference=self.points, generated=self.points, tolerance_pt=0.1)
        values.update(kwargs)
        self.control.write_text(json.dumps(values))

    def invoke(self, output, *options, pages=(2, 2), wrapper=False):
        cmd = ([sys.executable, "-S", str(SKILL / "scripts/pdf_overlay.py")] if wrapper
               else [str(self.binary), "pdf-overlay"])
        return subprocess.run([*cmd, self.ref, self.gen, self.control, output,
                               "--reference-page", str(pages[0]), "--generated-page", str(pages[1]),
                               *map(str, options)], env=dict(os.environ, AC_TOOLS_BIN=str(self.binary)),
                              capture_output=True, text=True, timeout=20)

    def check(self, name, exit_code, *options, **kwargs):
        output = self.root / name
        result = self.invoke(output, *options, **kwargs)
        self.assertEqual(result.returncode, exit_code, result.stderr + result.stdout)
        self.assertTrue(json.loads(result.stdout)["ok"], result.stderr)
        report = json.loads((output / "differences.json").read_bytes())
        self.assertEqual(report["review_required"], exit_code == 2)
        self.assertEqual(report["drawing_accepted"], exit_code == 0)
        self.assertIn("schema_version", report)
        png = (output / "overlay.png").read_bytes()
        self.assertEqual(png[:8], b"\x89PNG\r\n\x1a\n")
        self.assertEqual(list(struct.unpack(">II", png[16:24])), report["overlay"]["size_px"])
        for key, p in [("reference", self.ref), ("generated", self.gen), ("controls", self.control)]:
            self.assertEqual(report["inputs"][key]["sha256"], hashlib.sha256(p.read_bytes()).hexdigest())
        return report

    def test_page_selection_geometry_changes_and_lineweight_limit(self):
        for name, width, x, differences in [("位置", 1, 25, 1), ("线宽", 4, 20, 0)]:
            with self.subTest(name=name):
                plot(self.gen, f"{width} w {x} 30 m 120 30 l S")
                report = self.check(name, 2)
                self.assertEqual(report["reference_page"], 2)
                self.assertEqual(report["generated_page"], 2)
                self.assertEqual(len(report["geometry"]["missing"]), differences)
                self.assertEqual(len(report["geometry"]["extra"]), differences)
                self.assertEqual(report["width"]["exceeded"], 1 - differences)
                self.assertEqual(report["width"]["max_delta_pt"], width - 1)

    def test_wrapper_no_python_packages_and_no_overwrite(self):
        self.check("同版", 0, wrapper=True)
        out = self.root / "同版"
        before = (out / "differences.json").read_bytes()
        plot(self.gen, "1 w 25 30 m 120 30 l S")
        self.assertNotEqual(self.invoke(out).returncode, 0)
        self.assertEqual((out / "differences.json").read_bytes(), before)
        self.check("同版", 2, "--overwrite", wrapper=True)
        self.assertNotEqual((out / "differences.json").read_bytes(), before)

    def test_least_squares_crop_and_inconsistent_control_residual(self):
        generated = [[10, 10], [60, 10], [110, 10], [10, 60], [60, 60]]
        reference = [[2*x-20, 2*y-20] for x, y in generated]
        self.controls(reference=reference, generated=generated)
        plot(self.gen, "0.5 w 70 25 m 20 25 l S")
        r = self.check("配准", 0, "--crop", 10, 10, 130, 70)
        self.assertEqual(r["overlay"]["view_pt"], [10, 10, 130, 70])
        self.assertAlmostEqual(r["registration"]["scale_x"], 2.0)
        self.assertAlmostEqual(r["registration"]["max_residual_pt"], 0.0)
        reference[-1][1] += 6
        self.controls(reference=reference, generated=generated)
        r = self.check("残差", 2)
        self.assertGreater(r["registration"]["max_residual_pt"], 0.1)
        self.assertIn("residual", str(r["warnings"]))

    def test_nested_compressed_form_and_split_streams(self):
        attrs = "/Subtype /Form /BBox [0 0 100 100]"
        resources = "/Resources << /XObject << /Outline 7 0 R >> >>"
        plot(self.gen, "q 1 0 0 1 10 10 cm", parent=resources,
             contents="[5 0 R 6 0 R]", compress=True, extras=[
                 stream("/Outline Do Q"),
                 stream("/Part Do", attrs+" /Matrix [2 0 0 2 0 0] /Resources << /XObject << /Part 8 0 R >> >>", True),
                 stream("0.5 w 5 10 m 55 10 l S", attrs, True),
             ])
        self.assertEqual(self.check("嵌套图块", 0)["geometry"]["matched"], 1)

    def test_flate_decode_parameters_follow_filter_arrays(self):
        data = zlib.compress(b"1 w 20 30 m 120 30 l S")
        for i, params in enumerate(("[null]", "[<< /Predictor 1 >>]", "[7 0 R]")):
            plot(self.gen, "", contents="6 0 R", extras=[
                stream(data, "/Filter [/FlateDecode] /DecodeParms " + params), b"<< /Predictor 1 >>"])
            self.check(f"压缩参数{i}", 0, "--crop", 0, 0, 1, 1)
        for params in ("[null null]", "[<< /Predictor 12 >>]"):
            plot(self.gen, "", contents="6 0 R", extras=[
                stream(data, "/Filter [/FlateDecode] /DecodeParms " + params)])
            self.assertNotEqual(self.invoke(self.root / "不支持").returncode, 0)
            self.assertFalse((self.root / "不支持").exists())

    def test_ascii85_wrapped_page_and_form_preserve_old_report_on_truncation(self):
        def encoded(data):
            return base64.a85encode(zlib.compress(data), wrapcol=8) + b"~>\n"

        attrs = "/Filter [/ASCII85Decode /FlateDecode] /DecodeParms [null << /Predictor 1 >>]"
        drawing = b"20 30 m 120 30 l S"
        for i, (data, filters) in enumerate(((base64.a85encode(drawing) + b"~>", "/Filter /ASCII85Decode"),
                                              (encoded(drawing), attrs))):
            plot(self.gen, "", contents="6 0 R", extras=[stream(data, filters)])
            self.check(f"纸面{i}", 0, "--crop", 0, 0, 1, 1)
        plot(self.gen, "/F Do", page="/Resources << /XObject << /F 6 0 R >> >>",
             extras=[stream(encoded(drawing), attrs + " /Subtype /Form /BBox [0 0 200 200]")])
        self.check("图块", 0, "--crop", 0, 0, 1, 1)
        out = self.root / "图块"
        before = {f.name: f.read_bytes() for f in out.iterdir()}
        for broken in (encoded(drawing)[:-3], base64.a85encode(zlib.compress(drawing)[:-2]) + b"~>"):
            plot(self.gen, "", contents="6 0 R", extras=[stream(broken, attrs)])
            result = self.invoke(out, "--overwrite")
            self.assertFalse(json.loads(result.stdout)["ok"])
            self.assertEqual({f.name: f.read_bytes() for f in out.iterdir()}, before)

    def test_clip_inside_fill_and_partial_stroke_are_not_lost(self):
        shared = "1 w 20 170 m 130 170 l S "
        plot(self.ref, shared)
        crop = ("--crop", 40, 40, 41, 41)
        for form in (False, True):
            for kind, path in (("fill", "10 10 180 150 re f"),
                               ("stroke", "10 w 10 39 m 180 39 l S"),
                               ("curve", "10 w 10 39 m 40 38 130 38 180 39 c S")):
                if form:
                    plot(self.gen, shared + "/Fx Do", page="/Resources << /XObject << /Fx 6 0 R >> >>",
                         extras=[stream(path, "/Subtype /Form /BBox [40 40 140 120]", True)])
                else:
                    plot(self.gen, shared + "q 40 40 100 80 re W n " + path + " Q")
                report = self.check(f"裁剪{form}{kind}", 2, *crop)
                if kind == "fill":
                    self.assertEqual(len(report["geometry"]["extra"]), 4)
                else:
                    self.assertIn("stroke width", str(report["warnings"]))
        plot(self.ref, shared + "40 40 100 80 re f")
        plot(self.gen, shared + "q 40 40 100 80 re W n 10 10 180 150 re f Q")
        self.check("相同可见边界", 0, *crop)
        plot(self.ref, "10 w 40 40 m 140 40 l S")
        plot(self.gen, "q 40 40 100 80 re W n 10 w 10 40 m 180 40 l S Q")
        self.assertIn("stroke width", str(self.check("半线宽", 2, *crop)["warnings"]))

    def test_large_form_translation_and_page_origin_keep_decimal_precision(self):
        plot(self.ref, "1 w 20 30 m 20 160 l S")
        line = "1 w 10000020 30 m 10000020 160 l S"
        page = "/Resources << /XObject << /F 6 0 R >> >>"
        attrs = "/Type /XObject /Subtype /Form /BBox [10000000 0 10000200 200] /Matrix "
        crop = ("--crop", 15, 25, 25, 35)
        for name, matrix, extras, code in [
            ("容差内", "[1 0 0 1 -10000000.04 0]", [], 0),
            ("直接矩阵", "[1 0 0 1 -10000000.4 0]", [], 2),
            ("间接矩阵", "7 0 R", [b"[1 0 0 1 -10000000.4 0]"], 2),
            ("间接数值", "7 0 R", [b"[1 0 0 1 8 0 R 0]", b"-10000000.4"], 2),
        ]:
            with self.subTest(case=name):
                plot(self.gen, "q /F Do Q", page=page, extras=[stream(line, attrs + matrix), *extras])
                geometry = self.check(name, code, *crop)["geometry"]
                if code:
                    self.assertEqual((len(geometry["missing"]), len(geometry["extra"])), (1, 1))
                    self.assertAlmostEqual(geometry["extra"][0]["start"][0], 19.6)
                else:
                    self.assertEqual(geometry["matched"], 1)
        plot(self.gen, line, page="/MediaBox [10000000.4 0 10000200.4 200]")
        report = self.check("大坐标图纸原点", 2, *crop)
        self.assertAlmostEqual(report["geometry"]["extra"][0]["start"][0], 19.6)

    def test_decimal_precision_and_local_one_to_one_matching(self):
        crop = ("--crop", 0, 0, 1, 1)
        plot(self.gen, "1.1 w 20.1 30 m 120.1 30 l S")
        self.assertEqual(self.check("小数容差", 0, *crop)["geometry"]["matched"], 1)
        plot(self.gen, "1.1001 w 20 30 m 120 30 l S")
        self.assertEqual(self.check("小数超宽", 2, *crop)["width"]["exceeded"], 1)
        plot(self.gen, "1 w 20.1001 30 m 120 30 l S")
        self.assertEqual(len(self.check("小数超限", 2, *crop)["geometry"]["missing"]), 1)
        lines = ["1 w 10 20 m 140 20 l S", "1 w 10 20.09 m 140 20.09 l S"]
        plot(self.gen, "1 w 10 20.01 m 140 20.01 l S 1 w 10 19.92 m 140 19.92 l S")
        for i, order in enumerate((lines, lines[::-1])):
            plot(self.ref, " ".join(order))
            self.assertEqual(self.check(f"邻线{i}", 0, *crop)["geometry"]["matched"], 2)
        plot(self.ref, "1 w 10 20 m 140 20 l S 2 w 10 20.07 m 140 20.07 l S")
        plot(self.gen, "2 w 10 20 m 140 20 l S 1 w 10 20.07 m 140 20.07 l S")
        self.assertEqual(self.check("相邻线宽", 0, *crop)["width"]["compared"], 2)

    def test_large_translated_content_keeps_subpoint_geometry(self):
        for label, delta, code in (("边界", "1", 0), ("超限", "4", 2)):
            plot(self.gen, f"q 1 0 0 1 -10000000 0 cm 10000020.{delta} 30 m 10000120.{delta} 30 l S Q")
            report = self.check(label, code, "--crop", 0, 0, 1, 1)
            geometry = report["geometry"]
            if code:
                self.assertEqual((len(geometry["missing"]), len(geometry["extra"])), (1, 1))
                self.assertAlmostEqual(geometry["extra"][0]["start"][0], 20.4)
            else:
                self.assertEqual(geometry["matched"], 1)

    def test_visible_page_rotation_user_units_and_clip(self):
        plot(self.gen, "0.5 w 85 20 m 85 70 l S",
             page="/UserUnit 2", parent="/Rotate 90 /CropBox [10 10 100 100]")
        r = self.check("旋转", 0)
        self.assertEqual(r["inputs"]["generated"]["width_pt"], 180)
        plot(self.gen, "20 0 100 200 re W n 0 30 m 190 30 l S")
        self.check("裁切", 0)

    def test_curve_fill_closure_duplicate_and_width_tolerance(self):
        commands = ("q 1 0 0 1 1 0 cm 3 w 10 10 20 30 re B* Q "
                    "2 3 m 4 50 54 80 77 80 c S "
                    "10 80 m 20 100 l 35 120 l h f 40 30 10 25 re f* "
                    "2 2 m 30 5 l 20 10 l s 1 1 3 4 re B")
        plot(self.ref, commands)
        plot(self.gen, commands, compress=True)
        self.assertGreater(self.check("曲线", 0)["geometry"]["matched"], 30)
        plot(self.gen, commands+" 1 1 3 4 re S")
        self.assertEqual(len(self.check("重复", 2)["geometry"]["extra"]), 4)
        self.controls(width_tolerance_pt=0.25)
        plot(self.ref, "1 w 0 0 m 10 12 l S")
        plot(self.gen, "1.25 w 10 12 m 0 0 l S")
        self.check("宽度边界", 0)

    def test_blank_pages_images_or_ignored_text_require_review(self):
        self.assertIn("No comparable", str(self.check("空白", 2, pages=(1, 1))["warnings"]))
        plot(self.gen, "20 30 m 120 30 l S BT (old) Tj ET")
        self.assertIn("text", str(self.check("文字", 2)["warnings"]))
        plot(self.gen, "/Im Do", page="/Resources << /XObject << /Im 6 0 R >> >>",
             extras=[stream(b"\x11", "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray")])
        self.assertIn("Image", str(self.check("扫描", 2)["warnings"]))

    def test_invalid_controls_pages_and_crop_do_not_publish(self):
        out = self.root / "invalid"
        for extra in [dict(reference=[]), dict(tolerance_pt=0), dict(tolerance_pt=float("nan")),
                      dict(generated=[[1, 1], [2, 2], [3, 3]]), dict(reference=[[0, 0]]*3),
                      dict(width_tolerance_pt=-1)]:
            self.controls(**extra)
            self.assertNotEqual(self.invoke(out).returncode, 0)
            self.assertFalse(out.exists())
        self.controls()
        for pages in [(0, 2), (2, 3), (2, -1)]:
            self.assertNotEqual(self.invoke(out, pages=pages).returncode, 0)
        for args in [("--crop", 1, 2, 3, 1), ("--crop", 1, 0, 300, 200), ("--crop", 1),
                     ("--reference-page", 1), ("--unexpected",)]:
            self.assertNotEqual(self.invoke(out, *args).returncode, 0)
        self.assertFalse(out.exists())

    def test_damaged_stream_recursive_form_and_missing_xobject_never_pass(self):
        out = self.root / "damaged"
        attrs = "/Subtype /Form /BBox [0 0 80 80]"
        self.gen.write_bytes(b"%PDF-1.7\ntruncated")
        self.assertNotEqual(self.invoke(out).returncode, 0)
        for body, attrs_page, extras in [
            ("20 30 m 120 30 l S (truncated", "", []),
            ("Q", "", []), ("q 1 2 m", "", []),
            ("/Bad Do", "", []),
            ("/Bad Do", "/Resources << /XObject << /Bad 6 0 R >> >>", [stream("/Bad Do", attrs)]),
            ("/Bad Do", "/Resources << /XObject << /Bad 6 0 R >> >>",
             [stream(zlib.compress(b"20 30 m 120 30 l S")[:-4], attrs+" /Filter /FlateDecode")]),
        ]:
            plot(self.gen, body, page=attrs_page, extras=extras)
            self.assertNotEqual(self.invoke(out).returncode, 0)
            self.assertFalse(out.exists())

    def test_link_fifo_directory_and_input_collisions(self):
        before = self.ref.read_bytes()
        self.assertNotEqual(self.invoke(self.ref, "--overwrite").returncode, 0)
        for kind in ["symlink", "hardlink", "fifo", "directory", "same"]:
            out = self.root / kind
            out.mkdir()
            target = out / "overlay.png"
            if kind == "symlink":
                target.symlink_to(self.ref)
            elif kind == "hardlink":
                os.link(self.ref, target)
            elif kind == "fifo":
                os.mkfifo(target)
            elif kind == "directory":
                target.mkdir()
            else:
                target.write_bytes(before)
            original = self.ref
            if kind == "same":
                self.ref = target
            try:
                self.assertNotEqual(self.invoke(out, "--overwrite").returncode, 0)
            finally:
                self.ref = original
            self.assertFalse((out / "differences.json").exists())
            self.assertEqual(self.ref.read_bytes(), before)
        self.control = self.root / "pipe"
        os.mkfifo(self.control)
        self.assertNotEqual(self.invoke(self.root / "fifoInput").returncode, 0)

    def test_inline_images_preserve_both_sides_and_warn(self):
        first = b"20 30 m 120 30 l S "
        last = b" 20 80 m 120 80 l S"
        plot(self.ref, first + last)
        # Fake operators, delimiters and comment markers inside binary pixels.
        pixels = b" EI 1 2 m 3 4 l S BI %\n"
        gray = b"BI /W 1 /H 1 /BPC 8 /CS /G "
        cases = [
            b"BI /W 1 /H 1 /BPC 8 ID \xff EI",
            gray + b"ID \x00 EI",
            gray + b"ID \n EI",
            gray + b"ID \x20 EI",
            gray + b"ID % EI",
            gray + b"/F /Fl ID " + zlib.compress(b"\x00") + b" EI",
            gray + b"/F [/FlateDecode] ID\r\n" + zlib.compress(b"\xff") + b" EI",
            b"BI /W 9 /H 2 /IM true ID \x00\x00\xff\x00 EI",
            b"BI /W 1 /H 1 /CS /RGB /BPC 8 ID \xff\x00\x00 EI",
            b"BI /W %d /H 1 /CS /G /BPC 8 ID " % len(pixels) + pixels + b" EI",
        ]
        for i, image in enumerate(cases):
            with self.subTest(case=i):
                plot(self.gen, first + image + last, compress=i % 2 == 0)
                r = self.check(f"内联{i}", 2, "--crop", 0, 0, 200, 3)
                self.assertIn("Inline image", str(r["warnings"]))
                self.assertEqual(r["geometry"], {"matched": 2, "missing": [], "extra": []})
        plot(self.gen, first + b" ".join(cases) + b" 21 80 m 120 80 l S")
        changes = self.check("末尾差异", 2, "--crop", 0, 0, 200, 3)["geometry"]
        self.assertEqual(changes["matched"], 1)
        self.assertEqual(changes["extra"][0]["start"], [21, 80])
        self.assertEqual(changes["missing"][0]["start"], [20, 80])

    def test_malformed_inline_images_return_json_without_panicking(self):
        for i, content in enumerate([
            b"BI /W 2 /H 1 /BPC 8 ID \xff",
            b"BI /W 1 /H 1 /BPC 8 /F /Fl ID invalid EI",
            b"BI /W 18446744073709551615 /H 2 /BPC 16 ID \xff EI",
            b"BI /W 1 /H 1 /CS /G",
            b"BI /F /Custom ID x EI xyz EI",
        ]):
            with self.subTest(case=i):
                output = self.root / f"malformed{i}"
                plot(self.gen, content)
                result = self.invoke(output)
                self.assertEqual(result.returncode, 2, result.stderr)
                report = json.loads(result.stdout)
                self.assertFalse(report["ok"])
                self.assertFalse(report["drawing_accepted"])
                self.assertFalse(output.exists())

    def test_comments_whitespace_and_opaque_text(self):
        cases = [b"1 w 20 30 m 120 30 l S % end",
                 b"% header\r\n \n\t 1 w 20 % split\r 30 m 120% next\n\n 30 l S",
                 b"1\x00w\x0c20\t30\rm\n120\x0030\x0cl S",
                 b"% BI /W 1 /H 1 /BPC 8 ID \xff EI\n1 w 20 30 m 120 30 l S"]
        for i, content in enumerate(cases):
            plot(self.gen, content)
            report = self.check(f"注释{i}", 0, "--crop", 0, 0, 200, 3)
            self.assertEqual(report["geometry"]["matched"], 1)
        plot(self.gen, br"BT (100% BI \) (nested) ID EI) Tj [(BI) 12 <4549>] TJ ET 20 30 m 120 30 l S")
        report = self.check("字符串", 2, "--crop", 0, 0, 200, 3)
        self.assertIn("text", str(report["warnings"]))
        self.assertNotIn("Inline image", str(report["warnings"]))
        self.assertEqual(report["geometry"]["matched"], 1)

    def test_empty_close_and_repeated_rectangle_closure_preserve_clip(self):
        for i, path in enumerate(["20 0 100 200 re h", "20 0 m 120 0 l 120 200 l 20 200 l 20 0 l h"]):
            plot(self.gen, f"s b b* {path} W n 0 30 m 190 30 l S")
            report = self.check(f"重复闭合{i}", 0, "--crop", 0, 0, 200, 3)
            self.assertEqual(report["geometry"]["matched"], 1)
            self.assertFalse(report["warnings"])

    def test_indirect_subtype_filter_and_numeric_array_members(self):
        # References occur both in the page itself and in the nested form.
        page = "/Resources << /XObject << /Mark 6 0 R >> >> /MediaBox [7 0 R 7 0 R 200 200]"
        for i, filter_name in enumerate(("9 0 R", "[9 0 R]", "11 0 R")):
            attrs = ("/Type /XObject /Subtype 8 0 R /BBox [7 0 R 0 150 150] "
                     "/Matrix [1 0 0 1 10 0 R 0] /Filter " + filter_name)
            plot(self.gen, "/Mark Do", page=page, extras=[
                stream(zlib.compress(b"10 30 m 110 30 l S"), attrs),
                b"0", b"/Form", b"/FlateDecode", b"10", b"[9 0 R]"])
            r = self.check(f"间接引用{i}", 0, "--crop", 0, 0, 200, 3)
            self.assertEqual(r["geometry"]["matched"], 1)

    def test_input_page_and_crop_failure_leave_no_new_parent(self):
        parent = self.root / "new"
        out = parent / "child"
        for pages, flags in [((2, 3), []), ((2, 2), ["--crop", 0, 0, 300, 100])]:
            self.assertFalse(json.loads(self.invoke(out, *flags, pages=pages).stdout)["ok"])
            self.assertFalse(parent.exists())
        self.gen.write_bytes(b"bad PDF")
        self.assertFalse(json.loads(self.invoke(out).stdout)["ok"])
        self.assertFalse(parent.exists())
        self.gen.unlink()
        self.assertFalse(json.loads(self.invoke(out).stdout)["ok"])
        self.assertFalse(parent.exists())

    def test_dash_prefixed_filenames_and_output(self):
        names = ["-reference.pdf", "--generated.pdf", "-h", "--result"]
        for path, name in zip([self.ref, self.gen, self.control], names):
            path.rename(self.root / name)
        result = subprocess.run([str(self.binary), "pdf-overlay", "--reference-page", "2",
                                 "--generated-page", "2", "--crop", "0", "0", "200", "3", "--", *names],
                                cwd=self.root, text=True, capture_output=True, timeout=20)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(json.loads(result.stdout)["ok"])
        self.assertTrue((self.root / names[-1] / "differences.json").is_file())

    def test_f32_midpoint_decimals_are_accepted_without_double_rounding_rejection(self):
        # Decimals near f32 midpoints (where decimal->f32 != decimal->f64->f32)
        # must pass single-rounding validation in both MediaBox and unrelated objects.
        self.controls(tolerance_pt=0.5)
        for label, box, extra in [
            ("mediabox", "[1.0000000596046448 0 201.0000000596046448 200]", []),
            ("unused_scalar", "[0 0 200 200]", [b"16777217.000000001"]),
            ("survey_coord", "[0 0 200 200]", [b"10000000.5000000001"]),
            ("dup_dict_key", "[0 0 200 200]", [b"<< /MediaBox [0 0 1 1] /MediaBox [0.5 0 200 200] >>"]),
        ]:
            with self.subTest(label=label):
                page_extra = f"/MediaBox {box}" if label == "mediabox" else ""
                plot(self.ref, "1 w 20 20 m 120 20 l S", page=page_extra)
                plot(self.gen, "1 w 20 20 m 120 20 l S", page=page_extra, extras=extra)
                self.check(f"out_{label}", 0)

    def test_wrapper_missing_or_explicit_invalid_binary_reports_json(self):
        # An isolated script location also prevents the actual dist binary
        # from being picked up on a machine with a full local installation.
        script = self.root / "skill/scripts/pdf_overlay.py"
        script.parent.mkdir(parents=True)
        script.write_bytes((SKILL / "scripts/pdf_overlay.py").read_bytes())
        env = dict(os.environ, HOME=str(self.root))
        env.pop("AC_TOOLS_BIN", None)
        for mode in ["missing", "explicit"]:
            if mode == "explicit":
                fallback = self.root / ".local/bin/ac-tools"
                fallback.parent.mkdir(parents=True)
                fallback.write_text('#!/bin/sh\n: > "$HOME/used-fallback"\nexit 0\n')
                fallback.chmod(0o700)
                env["AC_TOOLS_BIN"] = str(self.root / "not-installed")
            result = subprocess.run([sys.executable, "-S", str(script)], env=env,
                                    text=True, capture_output=True, timeout=10)
            self.assertEqual(result.returncode, 2, result.stderr)
            value = json.loads(result.stdout)
            self.assertFalse(value["ok"])
            self.assertIn("AC_TOOLS_BIN", value["error"])
            self.assertFalse((self.root / "used-fallback").exists())

    def test_deeply_nested_pdf_objects_fail_cleanly_without_stack_overflow(self):
        cases = [
            ("array_8000", b"[" * 8000 + b"]" * 8000),
            ("dict_5000", b"<< /A " * 5000 + b"0" + b" >>" * 5000),
        ]
        for label, payload in cases:
            with self.subTest(label=label):
                plot(self.gen, "1 w 20 30 m 120 30 l S", page="/Extra 6 0 R", extras=[payload])
                out = self.root / f"out_{label}"
                result = self.invoke(out)
                self.assertEqual(result.returncode, 2, f"rc={result.returncode} stderr={result.stderr}")
                data = json.loads(result.stdout)
                self.assertFalse(data["ok"])
                self.assertTrue(data["review_required"])
                self.assertFalse(out.exists())

        # Forward indirect /Length 2 0 R (object 1 references object 2 with 8000-deep array) must not SIGABRT.
        objs_fwd = [
            b"<< /Length 2 0 R >>\nstream\n0 0 m 100 0 l S\nendstream",
            b"[" * 8000 + b"1" + b"]" * 8000,
            b"<< /Type /Catalog /Pages 4 0 R >>",
            b"<< /Type /Pages /Count 1 /Kids [5 0 R] /MediaBox [0 0 200 200] >>",
            b"<< /Type /Page /Parent 4 0 R /Contents 1 0 R >>",
        ]
        raw_fwd = bytearray(b"%PDF-1.6\n")
        offs = []
        for idx, obj in enumerate(objs_fwd, 1):
            offs.append(len(raw_fwd))
            raw_fwd.extend(f"{idx} 0 obj\n".encode() + obj + b"\nendobj\n")
        sx = len(raw_fwd)
        raw_fwd.extend(f"xref\n0 {len(objs_fwd)+1}\n0000000000 65535 f \n".encode())
        for off in offs:
            raw_fwd.extend(f"{off:010d} 00000 n \n".encode())
        raw_fwd.extend(f"trailer\n<< /Size {len(objs_fwd)+1} /Root 3 0 R >>\nstartxref\n{sx}\n%%EOF\n".encode())
        self.gen.write_bytes(raw_fwd)
        r_fwd = self.invoke(self.root / "out_fwd_len", pages=(2, 1))
        self.assertEqual(r_fwd.returncode, 2, f"rc={r_fwd.returncode} stderr={r_fwd.stderr}")
        self.assertFalse(json.loads(r_fwd.stdout)["ok"])

        # ObjStm with unclosed '(' or '<' before a compressed member holding 8000-deep array must not SIGABRT.
        for label, pad in (("objstm_paren", b"(         "), ("objstm_hex", b"<         ")):
            with self.subTest(label=label):
                body = b"10 10 " + pad + b"[" * 8000 + b"1" + b"]" * 8000
                comp = zlib.compress(body)
                objstm = f"<< /Type /ObjStm /N 1 /First 6 /Filter /FlateDecode /Length {len(comp)} >>\nstream\n".encode() + comp + b"\nendstream"
                plot(self.gen, "1 w 20 30 m 120 30 l S", extras=[objstm])
                r_os = self.invoke(self.root / f"out_{label}")
                self.assertEqual(r_os.returncode, 2, f"rc={r_os.returncode} stderr={r_os.stderr}")
                self.assertFalse(json.loads(r_os.stdout)["ok"])

        # R17: ObjStm index desync (/N 0 + extra pair, % comment, NUL, NBSP) must return rc=2 JSON (never SIGABRT).
        for label, n_val, first_val, idx_bytes in (
            ("n0_extra", 0, 6, b"99 0  "),
            ("pct_comment", 1, 16, b"% 99 0\n10 50016 "),
            ("nul_sep", 1, 16, b"10\x0050002 0 11 0 "),
            ("nbsp_sep", 1, 15, b"10 50002\xc2\xa011 0  "),
        ):
            with self.subTest(label=label):
                body = idx_bytes + b"[" * 20000 + b"1" + b"]" * 20000 + b" 1"
                comp = zlib.compress(body)
                objstm = (
                    f"<< /Type /ObjStm /N {n_val} /First {first_val} /Filter /FlateDecode /Length {len(comp)} >>\n"
                    f"stream\n"
                ).encode() + comp + b"\nendstream"
                plot(self.gen, "1 w 20 30 m 120 30 l S", extras=[objstm])
                r_desync = self.invoke(self.root / f"out_{label}")
                self.assertEqual(r_desync.returncode, 2, f"rc={r_desync.returncode} stderr={r_desync.stderr}")
                self.assertFalse(json.loads(r_desync.stdout)["ok"])

        # R17: Overlapping streams pointing to a shared trailing endstream must be rejected cleanly.
        raw_ov = bytearray(b"%PDF-1.6\n")
        ov_offs = []
        ov_offs.append(len(raw_ov))
        raw_ov.extend(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n")
        ov_offs.append(len(raw_ov))
        raw_ov.extend(b"2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 200 200] >>\nendobj\n")
        ov_offs.append(len(raw_ov))
        raw_ov.extend(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>\nendobj\n")
        for k in range(4, 24):
            ov_offs.append(len(raw_ov))
            raw_ov.extend(f"{k} 0 obj\n<< /Length 20000 >>\nstream\n".encode())
        raw_ov.extend(b"0 0 m 100 0 l S\n" + b" " * 20000 + b"\nendstream\nendobj\n")
        sx_ov = len(raw_ov)
        raw_ov.extend(f"xref\n0 {len(ov_offs)+1}\n0000000000 65535 f \n".encode())
        for off in ov_offs:
            raw_ov.extend(f"{off:010d} 00000 n \n".encode())
        raw_ov.extend(f"trailer\n<< /Size {len(ov_offs)+1} /Root 1 0 R >>\nstartxref\n{sx_ov}\n%%EOF\n".encode())
        self.gen.write_bytes(raw_ov)
        r_ov = self.invoke(self.root / "out_overlap", pages=(2, 1))
        self.assertEqual(r_ov.returncode, 2, f"rc={r_ov.returncode} stderr={r_ov.stderr}")
        self.assertFalse(json.loads(r_ov.stdout)["ok"])

        # R18 (O1): '%' comment smuggling across slot boundary into deep array/stream must return rc=2 JSON.
        raw_smug = bytearray(b"%PDF-1.6\n")
        sm_offs = []
        sm_offs.append(len(raw_smug))
        raw_smug.extend(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n")
        sm_offs.append(len(raw_smug))
        raw_smug.extend(b"2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 200 200] >>\nendobj\n")
        sm_offs.append(len(raw_smug))
        raw_smug.extend(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>\nendobj\n")
        sm_offs.append(len(raw_smug))
        raw_smug.extend(b"4 0 obj\n<< /Length 16 >>\nstream\n0 0 m 10 0 l S\nendstream\nendobj\n")
        sm_offs.append(len(raw_smug))
        raw_smug.extend(b"5 0 obj %")  # no newline before obj 6!
        sm_offs.append(len(raw_smug))
        raw_smug.extend(b"6 0 obj\n" + b"[" * 4000 + b"1" + b"]" * 4000 + b"\nendobj\n")
        sx_sm = len(raw_smug)
        raw_smug.extend(f"xref\n0 {len(sm_offs)+1}\n0000000000 65535 f \n".encode())
        for off in sm_offs:
            raw_smug.extend(f"{off:010d} 00000 n \n".encode())
        raw_smug.extend(f"trailer\n<< /Size {len(sm_offs)+1} /Root 1 0 R >>\nstartxref\n{sx_sm}\n%%EOF\n".encode())
        self.gen.write_bytes(raw_smug)
        r_smug = self.invoke(self.root / "out_smug", pages=(2, 1))
        self.assertEqual(r_smug.returncode, 2, f"rc={r_smug.returncode} stderr={r_smug.stderr}")
        self.assertFalse(json.loads(r_smug.stdout)["ok"])

        # R18 (O2): ObjStm duplicate offsets and duplicate object numbers must return rc=2 JSON cleanly.
        for label, idx_hdr, payload_body in (
            ("dup_offset", b"10 0 11 0 ", b"(hello)"),
            ("dup_objnum", b"10 0 10 4 ", b"123 456"),
            ("empty_slice", b"10 0 11 2 ", b"  (ok)"),
        ):
            with self.subTest(label=label):
                body = idx_hdr + payload_body
                comp = zlib.compress(body)
                objstm = (
                    f"<< /Type /ObjStm /N 2 /First {len(idx_hdr)} /Filter /FlateDecode /Length {len(comp)} >>\n"
                    f"stream\n"
                ).encode() + comp + b"\nendstream"
                plot(self.gen, "1 w 20 30 m 120 30 l S", extras=[objstm])
                r_dup = self.invoke(self.root / f"out_{label}")
                self.assertEqual(r_dup.returncode, 2, f"rc={r_dup.returncode} stderr={r_dup.stderr}")
                self.assertFalse(json.loads(r_dup.stdout)["ok"])

        # R18 (O3): XRef stream with 1-byte rows (/W [1 0 0]) exceeding entry cap must return rc=2 fast.
        xref_rows = 550_000
        comp_xref = zlib.compress(b"\x00" * xref_rows)
        raw_xr = bytearray(b"%PDF-1.6\n")
        xr_off = len(raw_xr)
        raw_xr.extend(
            f"1 0 obj\n<< /Type /XRef /Size {xref_rows} /W [1 0 0] /Filter /FlateDecode /Length {len(comp_xref)} >>\n"
            f"stream\n".encode() + comp_xref + f"\nendstream\nendobj\nstartxref\n{xr_off}\n%%EOF\n".encode()
        )
        self.gen.write_bytes(raw_xr)
        r_xr = self.invoke(self.root / "out_xref_cap", pages=(2, 1))
        self.assertEqual(r_xr.returncode, 2, f"rc={r_xr.returncode} stderr={r_xr.stderr}")
        self.assertFalse(json.loads(r_xr.stdout)["ok"])

        # R19 (O1 P0): 6500-deep /Length indirect stream chain must fail fast with rc=2 JSON (never SIGABRT).
        raw_ch = bytearray(b"%PDF-1.6\n")
        ch_offs = []
        ch_offs.append(len(raw_ch))
        raw_ch.extend(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n")
        ch_offs.append(len(raw_ch))
        raw_ch.extend(b"2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 200 200] >>\nendobj\n")
        ch_offs.append(len(raw_ch))
        raw_ch.extend(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>\nendobj\n")
        chain_len = 6500
        for k in range(4, 4 + chain_len):
            ch_offs.append(len(raw_ch))
            if k < 4 + chain_len - 1:
                raw_ch.extend(f"{k} 0 obj\n<< /Length {k + 1} 0 R >>\nstream\n\nendstream\nendobj\n".encode())
            else:
                raw_ch.extend(f"{k} 0 obj\n<< /Length 0 >>\nstream\n\nendstream\nendobj\n".encode())
        sx_ch = len(raw_ch)
        raw_ch.extend(f"xref\n0 {len(ch_offs)+1}\n0000000000 65535 f \n".encode())
        for off in ch_offs:
            raw_ch.extend(f"{off:010d} 00000 n \n".encode())
        raw_ch.extend(f"trailer\n<< /Size {len(ch_offs)+1} /Root 1 0 R >>\nstartxref\n{sx_ch}\n%%EOF\n".encode())
        self.gen.write_bytes(raw_ch)
        r_ch = self.invoke(self.root / "out_len_chain", pages=(2, 1))
        self.assertEqual(r_ch.returncode, 2, f"rc={r_ch.returncode} stderr={r_ch.stderr}")
        self.assertFalse(json.loads(r_ch.stdout)["ok"])

        # R19 (O3 P2): delivery-version & img-compare reject macOS `<regular_file>/..` on inputs/receipts/root.
        reg = self.root / "reg_blocker.txt"
        reg.write_text("BLOCK", encoding="utf-8")
        art = self.root / "art.txt"
        art.write_text("DATA", encoding="utf-8")
        dv_script = SKILL / "scripts/delivery_version.py"
        for cmd in (
            [str(self.binary), "delivery-version", "record", str(reg / ".." / "rec_bad1.json"), "--review", str(art), "s1"],
            [str(self.binary), "delivery-version", "record", str(self.root / "rec_bad2.json"), "--review", str(reg / ".." / "art.txt"), "s1"],
            [sys.executable, str(dv_script), "record", str(self.root / "rec_bad3.json"), "--review", str(reg / ".." / "art.txt"), "s1"],
            [str(self.binary), "img-compare", "--reference", str(reg / ".." / "art.txt"), "--candidate", str(art), "--out", str(self.root / "ic_bad")],
        ):
            env = dict(os.environ, AC_TOOLS_DISABLE="1") if cmd[0] == sys.executable else dict(os.environ)
            pr = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=10)
            self.assertEqual(pr.returncode, 2, (cmd, pr.stdout, pr.stderr))
        self.assertFalse((self.root / "rec_bad1.json").exists())
        self.assertFalse((self.root / "rec_bad2.json").exists())
        self.assertFalse((self.root / "rec_bad3.json").exists())

    def test_wrapper_rejects_empty_and_dir_like_ac_tools_bin(self):
        script = self.root / "skill/scripts/pdf_overlay.py"
        script.parent.mkdir(parents=True, exist_ok=True)
        script.write_bytes((SKILL / "scripts/pdf_overlay.py").read_bytes())
        fallback = self.root / ".local/bin/ac-tools"
        fallback.parent.mkdir(parents=True, exist_ok=True)
        fallback.write_text('#!/bin/sh\n: > "$HOME/used-fallback"\nexit 0\n')
        fallback.chmod(0o700)
        for bad_bin in ("", "   ", f"{self.binary}/", f"{self.binary}/."):
            with self.subTest(bad_bin=bad_bin):
                env = dict(os.environ, HOME=str(self.root), AC_TOOLS_BIN=bad_bin)
                result = subprocess.run(
                    [sys.executable, "-S", str(script), str(self.ref), str(self.gen),
                     str(self.control), str(self.root / "out_bad")],
                    env=env, text=True, capture_output=True, timeout=10,
                )
                self.assertEqual(result.returncode, 2, result.stderr)
                value = json.loads(result.stdout)
                self.assertFalse(value["ok"])
                self.assertIn("AC_TOOLS_BIN", value["error"])
                self.assertFalse((self.root / "used-fallback").exists())
