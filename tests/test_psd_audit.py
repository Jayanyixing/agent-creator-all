"""Board PSD audit: flattened files and leftover generative layers fail; tidy layered files pass."""
from __future__ import annotations

import io
import json
import os
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from importlib.util import find_spec, module_from_spec, spec_from_file_location
from pathlib import Path
from unittest.mock import patch

from rust_checks import AC_MODES, AC_NATIVE, bind_ac_tools

setUpModule = bind_ac_tools

CLI = Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/scripts/psd_audit.py"


@unittest.skipUnless(find_spec("psd_tools") is not None, "requires requirements-psd-audit.txt")
class PsdAuditTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def build(self, name, groups):
        from PIL import Image
        from psd_tools import PSDImage
        from psd_tools.api.layers import Group, PixelLayer

        psd = PSDImage.new("RGB", (200, 300))
        for group_name, layer_names in groups.items():
            group = Group.new(psd, name=group_name)
            for layer_name in layer_names:
                layer = PixelLayer.frompil(Image.new("RGBA", (20, 20), (200, 40, 40, 255)), group, "x")
                layer.name = layer_name
        path = self.root / name
        psd.save(path, encoding="utf-8")
        return path

    def audit(self, path):
        result = subprocess.run([sys.executable, str(CLI), "--json", str(path)],
                                capture_output=True, text=True,
                                env={**os.environ, "AC_TOOLS_DISABLE": "1"})
        return result.returncode, json.loads(result.stdout)

    def test_real_artboard_and_zero_fill_with_and_without_stroke(self):
        from psd_tools import PSDImage
        from psd_tools.constants import Tag
        from psd_tools.psd.descriptor import Bool, Descriptor, DescriptorBlock, Double, String

        for style, expected_code in ((None, 1), (False, 1), (True, 0)):
            path = self.build("画板.psd", {"内容": ["标题", "图纸"]})
            psd = PSDImage.open(path)
            rect = Descriptor(classID=b"Rct1")
            for side, n in zip((b"Left", b"Top ", b"Rght", b"Btom"), (0, 0, 200, 300)):
                rect[side] = Double(n)
            psd[0].tagged_blocks.set_data(Tag.ARTBOARD_DATA1, items={b"artboardRect":rect}, classID=b"artb")
            tagged = psd[0][0].tagged_blocks
            text = DescriptorBlock(items={b"Txt ":String("主入口")}, classID=b"TxLr")
            tagged.set_data(Tag.TYPE_TOOL_OBJECT_SETTING, text_version=50, text_data=text, right=20, bottom=20)
            tagged.set_data(Tag.BLEND_FILL_OPACITY, 0)
            if style is not None:
                fx = Descriptor(items={b"enab": Bool(style), b"present":Bool(True)}, classID=b"FrFX")
                tagged.set_data(Tag.OBJECT_BASED_EFFECTS_LAYER_INFO,
                                items={b"masterFXSwitch":Bool(True), b"FrFX":fx})
            with path.open("wb") as stream:
                psd._record.write(stream)
            self.assertEqual(PSDImage.open(path)[0].kind, "artboard")
            for disabled in AC_MODES:
                result = subprocess.run(
                    [sys.executable, str(CLI), str(path), "--expected-text", str(self.checklist("主入口")), "--json"],
                    capture_output=True, text=True, env=dict(os.environ, AC_TOOLS_DISABLE=disabled))
                self.assertEqual(result.returncode, expected_code, (style, disabled, result))
                report = json.loads(result.stdout)
                self.assertEqual(report["counts"]["adjustments"], 0)
                self.assertEqual(report["audit_scope"], "layer_inventory_and_min_container")
                self.assertTrue(report["photoshop_reopen_required"])
                self.assertTrue(any("填充为零" in w for w in report["warn"]))

    def test_zero_fill_effect_precedence_and_disabled_styles(self):
        from psd_tools import PSDImage
        from psd_tools.constants import EffectOSType, Tag
        from psd_tools.psd.descriptor import Bool, Descriptor, DescriptorBlock, Double, Integer, List, String, UnitFloat
        from psd_tools.psd.effects_layer import CommonStateInfo, ShadowInfo
        from psd_tools.terminology import Unit

        def style(enabled, kind=b"FrFX", opacity=None):
            items = {b"enab": Bool(enabled), b"present": Bool(True)}
            if opacity is not None:
                items[b"Opct"] = opacity
            return Descriptor(items=items, classID=kind)

        def effects(enabled):
            return {b"masterFXSwitch": Bool(True), b"FrFX": style(enabled)}

        high = Tag.OBJECT_BASED_EFFECTS_LAYER_INFO
        middle = Tag.OBJECT_BASED_EFFECTS_LAYER_INFO_V0
        low = Tag.OBJECT_BASED_EFFECTS_LAYER_INFO_V1
        legacy = {EffectOSType.COMMON_STATE: CommonStateInfo(visible=0),
                  EffectOSType.DROP_SHADOW: ShadowInfo(version=2, enabled=0, opacity=255)}
        transparent = style(True, opacity=UnitFloat(0, Unit.Percent))
        faint = style(True, opacity=UnitFloat(0.5, Unit.Percent))
        gradient = style(True, b"GrFl")
        gradient[b"Grad"] = Descriptor(items={b"Trns": List([
            Descriptor(items={b"Opct": UnitFloat(value, Unit.Percent)}, classID=b"TrnS")
            for value in (0, 100)
        ])}, classID=b"Grdn")
        cases = [
            ([(high, {**effects(True), b"FrFX": transparent})], 1),
            ([(high, {**effects(True), b"FrFX": faint})], 0),
            ([(high, {**effects(True), b"FrFX": style(True, opacity=Double(0))})], 1),
            ([(high, {**effects(True), b"FrFX": style(True, opacity=Integer(0))})], 1),
            ([(middle, {**effects(True), b"frameFXMulti": List([transparent, style(False)])})], 1),
            ([(middle, {**effects(True), b"frameFXMulti": List([transparent, faint])})], 0),
            ([(high, {**effects(True), b"FrFX": transparent, b"DrSh": style(True, b"DrSh", Double(10))})], 0),
            ([(high, {**effects(False), b"GrFl": gradient})], 0),
            ([(high, effects(False)), (middle, effects(True))], 1),
            ([(middle, effects(False)), (high, effects(True))], 0),
            ([(middle, effects(True)), (low, effects(False))], 0),
            ([(middle, {**effects(True), b"frameFXMulti": List([])})], 1),
            ([(middle, {**effects(True), b"frameFXMulti": List([style(False)])})], 1),
            ([(middle, {b"frameFXMulti": List([style(False), style(True)]), **effects(False)})], 0),
            ([(middle, {b"dropShadowMulti": List([style(False, b"DrSh")]),
                        b"DrSh": style(True, b"DrSh"), b"masterFXSwitch": Bool(True)})], 1),
            ([(high, {**effects(True), b"masterFXSwitch": Bool(False)})], 1),
            ([(Tag.EFFECTS_LAYER, legacy)], 1),
        ]
        for blocks, code in cases:
            path = self.build("样式.psd", {"内容": ["标题", "图纸"]})
            psd = PSDImage.open(path)
            tagged = psd[0][0].tagged_blocks
            text = DescriptorBlock(items={b"Txt ": String("主入口")}, classID=b"TxLr")
            tagged.set_data(Tag.TYPE_TOOL_OBJECT_SETTING, text_version=50, text_data=text, right=20, bottom=20)
            tagged.set_data(Tag.BLEND_FILL_OPACITY, 0)
            for tag, items in blocks:
                tagged.set_data(tag, items=items)
            with path.open("wb") as stream:
                psd._record.write(stream)
            for disabled in AC_MODES:
                with self.subTest(blocks=blocks, disabled=disabled):
                    result = subprocess.run(
                        [sys.executable, str(CLI), str(path), "--expected-text", str(self.checklist("主入口")), "--json"],
                        capture_output=True, text=True, env=dict(os.environ, AC_TOOLS_DISABLE=disabled))
                    self.assertEqual(result.returncode, code, result)
                    self.assertEqual(any("主入口" in m for m in json.loads(result.stdout)["fail"]), code == 1)

    def test_parent_group_zero_fill_clipping_mask_bases_and_invalid_ac_tools_bin(self):
        from psd_tools import PSDImage
        from psd_tools.constants import Tag
        from psd_tools.psd.descriptor import Bool, Descriptor, DescriptorBlock, String

        # 1. Parent group with Fill Opacity = 0% (iOpa=0) and NO group effects hides child text;
        #    with an enabled group effect it passes with a styled_text warning.
        for with_fx, expected_code in ((False, 1), (True, 0)):
            with self.subTest(parent_zero_fill_fx=with_fx):
                p = self.build(f"parent_zf_{with_fx}.psd", {"标题区": ["底色", "主标题"]})
                psd = PSDImage.open(p)
                text = DescriptorBlock(items={b"Txt ": String("主标题内容")}, classID=b"TxLr")
                psd[0][1].tagged_blocks.set_data(Tag.TYPE_TOOL_OBJECT_SETTING, text_version=50, text_data=text, right=20, bottom=20)
                psd[0].tagged_blocks.set_data(Tag.BLEND_FILL_OPACITY, 0)
                if with_fx:
                    fx = Descriptor(items={b"enab": Bool(True), b"present": Bool(True)}, classID=b"FrFX")
                    psd[0].tagged_blocks.set_data(
                        Tag.OBJECT_BASED_EFFECTS_LAYER_INFO,
                        items={b"masterFXSwitch": Bool(True), b"FrFX": fx},
                    )
                with p.open("wb") as fh:
                    psd._record.write(fh)
                checklist = self.checklist("主标题内容")
                for disabled in AC_MODES:
                    proc = subprocess.run(
                        [sys.executable, str(CLI), str(p), "--expected-text", str(checklist), "--json"],
                        capture_output=True, text=True, env=dict(os.environ, AC_TOOLS_DISABLE=disabled),
                    )
                    self.assertEqual(proc.returncode, expected_code, (with_fx, disabled, proc.stdout, proc.stderr))
                    rep = json.loads(proc.stdout)
                    self.assertTrue(any("填充为零" in w for w in rep["warn"]), rep["warn"])

        # 2. Text layer with clipping=1 clipped to hidden/zero-opacity/empty base fails;
        #    clipped to visible non-empty base passes.
        for base_mode, expected_code in (("hidden", 1), ("zero_opacity", 1), ("visible", 0)):
            with self.subTest(clipping_base=base_mode):
                p = self.build(f"clip_{base_mode}.psd", {"标题区": ["底图", "裁切文字", "辅助图"]})
                psd = PSDImage.open(p)
                base_layer, text_layer, _extra = list(psd[0])
                text = DescriptorBlock(items={b"Txt ": String("裁切标题")}, classID=b"TxLr")
                text_layer.tagged_blocks.set_data(Tag.TYPE_TOOL_OBJECT_SETTING, text_version=50, text_data=text, right=20, bottom=20)
                text_layer._record.clipping = 1
                if base_mode == "hidden":
                    base_layer._record.flags.visible = False
                elif base_mode == "zero_opacity":
                    base_layer._record.opacity = 0
                with p.open("wb") as fh:
                    psd._record.write(fh)
                checklist = self.checklist("裁切标题")
                for disabled in AC_MODES:
                    proc = subprocess.run(
                        [sys.executable, str(CLI), str(p), "--expected-text", str(checklist), "--json"],
                        capture_output=True, text=True, env=dict(os.environ, AC_TOOLS_DISABLE=disabled),
                    )
                    self.assertEqual(proc.returncode, expected_code, (base_mode, disabled, proc.stdout, proc.stderr))
                    rep = json.loads(proc.stdout)
                    if expected_code == 1:
                        self.assertTrue(any("裁切" in w for w in rep["warn"]), rep["warn"])

        # 3. Explicit invalid AC_TOOLS_BIN fails closed with exit 2.
        valid = self.build("valid_env_check.psd", {"标题区": ["底图", "标题"]})
        bad_env = dict(os.environ, AC_TOOLS_BIN=str(self.root / "missing_ac_tools"), AC_TOOLS_DISABLE="0")
        proc = subprocess.run(
            [sys.executable, str(CLI), str(valid), "--json"],
            capture_output=True, text=True, env=bad_env,
        )
        self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
        self.assertIn("AC_TOOLS_BIN", proc.stderr)

        # 4. Clipped Layer Group (group._record.clipping = 1) over hidden base AND chain
        #    must fail in BOTH Rust and Python (psd-tools Group.clipping returns False under PHOTOSHOP compat).
        from PIL import Image as _PilImage
        from psd_tools.api.layers import Group as _PsdGroup, PixelLayer as _PsdPixel
        p_grp = self.root / "clip_group_chain.psd"
        psd_new = PSDImage.new("RGB", (200, 300))
        outer = _PsdGroup.new(psd_new, name="外框")
        l_base = _PsdPixel.frompil(_PilImage.new("RGBA", (20, 20), (200, 40, 40, 255)), outer, "x")
        l_base.name = "隐藏底图"
        inner = _PsdGroup.new(outer, name="裁切组")
        l_in_bg = _PsdPixel.frompil(_PilImage.new("RGBA", (20, 20), (200, 40, 40, 255)), inner, "x")
        l_in_bg.name = "组内底色"
        l_in_txt = _PsdPixel.frompil(_PilImage.new("RGBA", (20, 20), (200, 40, 40, 255)), inner, "x")
        l_in_txt.name = "组内文字"
        l_chain = _PsdPixel.frompil(_PilImage.new("RGBA", (20, 20), (200, 40, 40, 255)), outer, "x")
        l_chain.name = "链上文字"
        psd_new.save(p_grp, encoding="utf-8")
        psd_g = PSDImage.open(p_grp)
        hidden_base, clipped_grp, chain_text = list(psd_g[0])
        hidden_base._record.flags.visible = False
        clipped_grp._record.clipping = 1
        chain_text._record.clipping = 1
        for target_layer, label in ((clipped_grp[1], "组内字"), (chain_text, "链上字")):
            td = DescriptorBlock(items={b"Txt ": String(label)}, classID=b"TxLr")
            target_layer.tagged_blocks.set_data(Tag.TYPE_TOOL_OBJECT_SETTING, text_version=50, text_data=td, right=20, bottom=20)
        with p_grp.open("wb") as fh:
            psd_g._record.write(fh)
        chk_g = self.checklist("组内字\n链上字\n")
        for disabled in AC_MODES:
            pr = subprocess.run(
                [sys.executable, str(CLI), str(p_grp), "--expected-text", str(chk_g), "--json"],
                capture_output=True, text=True, env=dict(os.environ, AC_TOOLS_DISABLE=disabled),
            )
            self.assertEqual(pr.returncode, 1, (disabled, pr.stdout, pr.stderr))
            rep_g = json.loads(pr.stdout)
            self.assertTrue(any("组内字" in m and "链上字" in m for m in rep_g["fail"]), rep_g["fail"])
            self.assertTrue(any("裁切" in w for w in rep_g["warn"]), rep_g["warn"])

        # 5. Trailing "/" and "/." on --expected-text must exit 2 in both Rust and Python.
        for bad_chk in (f"{chk_g}/", f"{chk_g}/."):
            for disabled in AC_MODES:
                pr = subprocess.run(
                    [sys.executable, str(CLI), str(valid), "--expected-text", bad_chk, "--json"],
                    capture_output=True, text=True, env=dict(os.environ, AC_TOOLS_DISABLE=disabled),
                )
                self.assertEqual(pr.returncode, 2, (bad_chk, disabled, pr.stdout, pr.stderr))

    def test_rle_payload_requires_complete_packbits_rows(self):
        from psd_tools import PSDImage
        path = self.build("合成图.psd", {"内容": ["图纸", "标题"]})
        record = PSDImage.open(path)._record
        prefix = path.read_bytes()[:-len(record.image_data.data)-2]
        row = _encode_packbits_zeros(200)
        # Valid non-text boards return 1. Container errors must return 2
        # even when the declared table size fits the file exactly.
        for first, code in [(row, 1), (b"\x80"+row, 1), (b"", 2),
                            (_encode_packbits_zeros(199), 2),
                            (_encode_packbits_zeros(201), 2), (b"\x7f"+row[1:], 2)]:
            table = struct.pack(">H", len(first)) + struct.pack(">H", len(row)) * 899
            path.write_bytes(prefix + b"\0\1" + table + first + row * 899)
            for disabled in AC_MODES:
                with self.subTest(first=first, disabled=disabled):
                    proc = subprocess.run([sys.executable, str(CLI), str(path), "--json"],
                                          text=True, capture_output=True,
                                          env=dict(os.environ, AC_TOOLS_DISABLE=disabled))
                    self.assertEqual(proc.returncode, code, proc)
                    if code == 2:
                        self.assertIn("RLE", proc.stderr)

    def test_fallback_checks_composite_truncation_and_zip_stream_end(self):
        from psd_tools import PSDImage
        path = self.build("合成图.psd", {"内容": ["图纸", "标题"]})
        psd = PSDImage.open(path)
        raw = psd._record.image_data.data
        self.assertEqual(int(psd._record.image_data.compression), 0)
        prefix = path.read_bytes()[:-len(raw)-2]
        valid = zlib.compress(raw)
        for method, payload, expected in (
            (0, raw[:-1], 2), (1, _build_rle_image_data(1, 3, 200, 300)[2:-1], 2),
            (2, valid[:-1], 2), (3, zlib.compress(b"x"), 2), (2, valid, 1),
        ):
            path.write_bytes(prefix + struct.pack(">H", method) + payload)
            result = subprocess.run([sys.executable, str(CLI), str(path)], text=True, capture_output=True,
                                    env=dict(os.environ, AC_TOOLS_DISABLE="1"))
            self.assertEqual(result.returncode, expected, result)

    def test_flattened_psd_fails(self):
        from PIL import Image
        from psd_tools import PSDImage

        path = self.root / "展板_拼合.psd"
        PSDImage.frompil(Image.new("RGB", (200, 300), "white")).save(path)
        code, report = self.audit(path)
        self.assertEqual(code, 1)
        self.assertTrue(any("拼合" in m for m in report["fail"]))

    def test_generative_and_default_names_are_flagged(self):
        path = self.build("展板_v01.psd", {
            "00 参考线与网格": ["栏网格-12栏", "基线"],
            "01 标题区": ["标题底色", "图层 2"],
            "02 主效果图": ["Generative Fill", "鸟瞰-夜景"],
            "03 分析图": ["区位-卫星底图", "流线-人行-红"],
        })
        code, report = self.audit(path)
        self.assertEqual(code, 1)
        self.assertTrue(any("没有可编辑文字图层" in m for m in report["fail"]))
        self.assertTrue(any("02 主效果图/Generative Fill" in m for m in report["fail"]))
        self.assertTrue(any("01 标题区/图层 2" in m for m in report["warn"]))
        self.assertEqual(report["counts"]["groups"], 4)
        self.assertEqual(report["counts"]["layers"], 8)

    def open_board(self):
        from psd_tools import PSDImage

        path = self.build("文字核对.psd", {
            "参考线与网格": ["栏网格", "基线"],
            "标题区": ["主标题", "副标题", "标题底色"],
            "技术图纸": ["图注", "总平面图", "平面线稿"],
        })
        return path, PSDImage.open(path)

    def run_with_text(self, path, psd, text_by_layer, checklist=None, *, strict_structure=False):
        """Stub text extraction only; exercise real PSD hierarchy and CLI parsing."""
        from psd_tools.api.layers import PixelLayer

        spec = spec_from_file_location("psd_audit", CLI)
        module = module_from_spec(spec)
        spec.loader.exec_module(module)

        original_kind = PixelLayer.kind

        def kind(layer):
            return "type" if layer.name in text_by_layer else original_kind.fget(layer)

        args = [str(CLI), "--json", str(path)]
        if checklist is not None:
            args.extend(["--expected-text", str(checklist)])
        if strict_structure:
            args.append("--strict-structure")
        stdout, stderr = io.StringIO(), io.StringIO()
        with ExitStack() as stack:
            stack.enter_context(patch.object(module.PSDImage, "open", return_value=psd))
            stack.enter_context(patch.object(PixelLayer, "kind", property(kind)))
            stack.enter_context(
                patch.object(PixelLayer, "text", property(lambda layer: text_by_layer[layer.name]), create=True)
            )
            stack.enter_context(patch.object(sys, "argv", args))
            stack.enter_context(redirect_stdout(stdout))
            stack.enter_context(redirect_stderr(stderr))
            code = module.main()
        output = stdout.getvalue()
        return code, json.loads(output) if output else None, stderr.getvalue()

    def checklist(self, text):
        path = self.root / "文字清单.txt"
        path.write_text(text, encoding="utf-8-sig")
        return path

    def test_simplified_structure_and_project_names(self):
        from psd_tools import PSDImage

        path = self.build("简洁展板.psd", {"标题与图纸": ["AI 实训室", "Firefly Garden"]})
        psd = PSDImage.open(path)
        checklist = self.checklist("入口大厅")
        texts = {"AI 实训室": "入口大厅"}
        code, report, _ = self.run_with_text(path, psd, texts, checklist)
        self.assertEqual(code, 0, report)
        self.assertTrue(any("图层组数量偏少" in m for m in report["warn"]))
        self.assertTrue(any("图层数量偏少" in m for m in report["warn"]))
        self.assertTrue(any("AI 实训室" in m and "Firefly Garden" in m for m in report["warn"]))
        code, report, _ = self.run_with_text(path, psd, texts, checklist, strict_structure=True)
        self.assertEqual(code, 1)
        self.assertTrue(any("图层组数量偏少" in m for m in report["fail"]))
        self.assertTrue(any("图层数量偏少" in m for m in report["fail"]))

    def test_structure_failures_even_without_strict_mode(self):
        from psd_tools import PSDImage

        checklist = self.checklist("入口大厅")
        texts = {"标题": "入口大厅"}
        for groups, message in (
            ({"内容": ["标题"]}, "独立图层不足"),
            ({"空组": []}, "没有真实图层组"),
            ({"内容": ["标题", "Generative Fill 2"]}, "残留生成式软件默认命名"),
        ):
            with self.subTest(groups=groups):
                path = self.build("异常展板.psd", groups)
                psd = PSDImage.open(path)
                code, report, _ = self.run_with_text(path, psd, texts, checklist)
                self.assertEqual(code, 1)
                self.assertTrue(any(message in m for m in report["fail"]), report)
        path = self.build("模板预留.psd", {"内容": ["标题", "图纸"], "预留": []})
        code, report, _ = self.run_with_text(path, PSDImage.open(path), texts, checklist)
        self.assertEqual(code, 0, report)
        self.assertTrue(any("空图层组" in m for m in report["warn"]))
        path = self.build("无组展板.psd", {"内容": ["标题", "图纸"]})
        psd = PSDImage.open(path)
        group = psd[0]
        for layer in list(group):
            psd.append(layer)
        psd.remove(group)
        code, report, _ = self.run_with_text(path, psd, texts, checklist)
        self.assertEqual(code, 1)
        self.assertTrue(any("没有真实图层组" in m for m in report["fail"]))

    def test_visible_text_covers_multiline_checklist_and_repeats(self):
        path, psd = self.open_board()
        checklist = self.checklist("入口大厅\n 一层 平面 \n入口大厅\n")
        code, report, _ = self.run_with_text(path, psd, {
            "主标题": "入口大厅\r\n一层   平面",
            "图注": "入口大厅",
        }, checklist)
        self.assertEqual(code, 0)
        self.assertEqual(report["fail"], [])
        self.assertEqual(report["counts"]["text"], 2)

    def test_raster_names_and_missing_repeat_are_not_counted(self):
        path, psd = self.open_board()
        checklist = self.checklist("入口大厅\n入口大厅\n总平面图\n")
        code, report, _ = self.run_with_text(path, psd, {
            "主标题": "入口大厅",
        }, checklist)
        self.assertEqual(code, 1)
        self.assertTrue(any("'入口大厅' 缺 1 处" in m and "'总平面图' 缺 1 处" in m
                            for m in report["fail"]))

    def test_hidden_or_transparent_text_cannot_cover_checklist(self):
        checklist = self.checklist("入口大厅\n一层平面\n")
        for target, attr, value in (
            ("layer", "visible", False),
            ("group", "visible", False),
            ("layer", "opacity", 0),
            ("group", "opacity", 0),
        ):
            with self.subTest(target=target, attr=attr):
                path, psd = self.open_board()
                group = psd[1]
                layer = group[0]
                setattr(layer if target == "layer" else group, attr, value)
                code, report, _ = self.run_with_text(path, psd, {
                    "主标题": "入口大厅",
                    "图注": "一层平面",
                }, checklist)
                self.assertEqual(code, 1)
                self.assertTrue(any("'入口大厅' 缺 1 处" in m for m in report["fail"]))
                self.assertTrue(any("标题区/主标题" in m and "已隐藏或透明度为零" in m
                                    for m in report["warn"]))

    def test_off_canvas_text_cannot_cover_checklist(self):
        path, psd = self.open_board()
        title = psd[1][0]
        title.left = psd.width
        code, report, _ = self.run_with_text(
            path, psd, {"主标题": "入口大厅"}, self.checklist("入口大厅"),
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("画布外文字图层" in m and "主标题" in m for m in report["warn"]))
        self.assertTrue(any("'入口大厅' 缺 1 处" in m for m in report["fail"]))

    def test_empty_text_layer_cannot_cover_checklist(self):
        path, psd = self.open_board()
        code, report, _ = self.run_with_text(
            path, psd, {"主标题": " \n  "}, self.checklist("入口大厅"),
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("没有可用于覆盖核对" in m for m in report["fail"]))
        self.assertTrue(any("空文字图层" in m and "主标题" in m for m in report["warn"]))

    def test_empty_checklist_fails(self):
        path, psd = self.open_board()
        code, report, _ = self.run_with_text(
            path, psd, {"主标题": "入口大厅"}, self.checklist(" \n"),
        )
        self.assertEqual(code, 1)
        self.assertIn("应编辑文字清单为空", report["fail"])

    def test_omitted_checklist_warns_and_missing_file_is_invalid(self):
        path, psd = self.open_board()
        texts = {"主标题": "入口大厅"}
        code, report, _ = self.run_with_text(path, psd, texts)
        self.assertEqual(code, 0)
        self.assertTrue(any("未提供应编辑文字清单" in m for m in report["warn"]))

        code, report, stderr = self.run_with_text(
            path, psd, texts, self.root / "不存在的清单.txt",
        )
        self.assertEqual(code, 2)
        self.assertIsNone(report)
        self.assertIn("无法读取应编辑文字清单", stderr)


def _encode_utf16be_str(text: str) -> bytes:
    raw = text.encode("utf-16-be")
    return struct.pack(">I", len(raw) // 2) + raw


def _build_tysh(text: str) -> bytes:
    parts = [
        struct.pack(">H", 1),
        b"\x00" * 48,
        struct.pack(">H", 50),
        struct.pack(">I", 16),
        _encode_utf16be_str(""),
        struct.pack(">I", 0),
        b"TxLr",
        struct.pack(">I", 1),
        struct.pack(">I", 0),
        b"Txt ",
        b"TEXT",
        _encode_utf16be_str(text + "\x00"),
    ]
    return b"".join(parts)


def _tagged_block(version: int, key: bytes, payload: bytes) -> bytes:
    big_keys = {
        b"Alph", b"FELS", b"FEid", b"FMsk", b"FXid", b"LMsk", b"Layr", b"Lr16",
        b"Lr32", b"Mt16", b"Mt32", b"Mtrn", b"PxSD", b"artd", b"cinf", b"extd",
        b"extn", b"lnk2", b"lnk3", b"lnkE", b"pths",
    }
    length = struct.pack(">Q" if (version == 2 and key in big_keys) else ">I", len(payload))
    pad = b"\x00" if (len(payload) % 2) else b""
    return b"8BIM" + key + length + payload + pad


def _encode_packbits_zeros(row_bytes: int) -> bytes:
    out = bytearray()
    rem = row_bytes
    while rem > 0:
        chunk = min(rem, 128)
        if chunk >= 2:
            out.append(257 - chunk)
            out.append(0)
        else:
            out.append(0)
            out.append(0)
        rem -= chunk
    return bytes(out)


def _build_rle_image_data(version: int, channels: int, width: int, height: int) -> bytes:
    scanline = _encode_packbits_zeros(width)
    num_scanlines = channels * height
    fmt = ">I" if version == 2 else ">H"
    table = struct.pack(fmt, len(scanline)) * num_scanlines
    return struct.pack(">H", 1) + table + (scanline * num_scanlines)


def _build_binary_psd(
    version: int,
    width: int,
    height: int,
    layers: list[dict],
    *,
    image_data: bytes | None = None,
) -> bytes:
    """Build a valid PSD (v1) or PSB (v2) binary with zero external dependencies."""
    header = struct.pack(">4sH6sHIIHH", b"8BPS", version, b"\x00" * 6, 3, height, width, 8, 3)
    color_data = struct.pack(">I", 0)
    img_res = struct.pack(">I", 0)

    if not layers:
        layer_section = struct.pack(">Q" if version == 2 else ">I", 0)
    else:
        layer_info = bytearray(struct.pack(">h", len(layers)))
        total_pixels = 0
        for layer in layers:
            top, left, bottom, right = layer.get("bounds", (0, 0, 20, 20))
            pix_len = layer.get("pixel_bytes", 16)
            total_pixels += pix_len
            layer_info += struct.pack(">iiiiH", top, left, bottom, right, 1)
            layer_info += struct.pack(">hQ" if version == 2 else ">hI", 0, pix_len)
            flags = 0
            if not layer.get("visible", True):
                flags |= 0x02
            if layer.get("pixel_data_irrelevant", False):
                flags |= 0x10
            layer_info += struct.pack(">4s4sBBBB", b"8BIM", b"norm", layer.get("opacity", 255), 0, flags, 0)

            extra = bytearray()
            if layer.get("has_mask", False):
                extra += struct.pack(">I", 20) + b"\x00" * 20
            else:
                extra += struct.pack(">I", 0)
            extra += struct.pack(">I", 0)  # blending ranges
            name = layer["name"]
            ascii_name = bytes(b if b < 128 else ord("?") for b in name.encode("utf-8"))[:255]
            pad = (4 - ((1 + len(ascii_name)) % 4)) % 4
            extra += bytes([len(ascii_name)]) + ascii_name + b"\x00" * pad

            extra += _tagged_block(version, b"luni", _encode_utf16be_str(name))
            if "divider" in layer:
                extra += _tagged_block(version, b"lsct", struct.pack(">I", layer["divider"]))
            if "text" in layer:
                extra += _tagged_block(version, b"TySh", _build_tysh(layer["text"]))
            for tag_key, tag_payload in layer.get("extra_tags", []):
                extra += _tagged_block(version, tag_key, tag_payload)

            layer_info += struct.pack(">I", len(extra)) + extra

        layer_info += b"\x00" * total_pixels
        if len(layer_info) % 2:
            layer_info += b"\x00"

        section_body = (
            struct.pack(">Q" if version == 2 else ">I", len(layer_info))
            + bytes(layer_info)
            + struct.pack(">I", 0)
        )
        layer_section = struct.pack(">Q" if version == 2 else ">I", len(section_body)) + section_body

    composite = _build_rle_image_data(version, 3, width, height) if image_data is None else image_data
    return header + color_data + img_res + layer_section + composite


@unittest.skipUnless(AC_NATIVE, "requires current ac-tools build")
class NativePsdAuditTest(unittest.TestCase):
    """Run real binary PSD (v1) and PSB (v2) audits via ac-tools with zero psd-tools dependency."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def audit(self, path: Path, checklist: Path | None = None, *, strict_structure=False):
        cmd = [sys.executable, str(CLI), "--json", str(path)]
        if checklist is not None:
            cmd.extend(["--expected-text", str(checklist)])
        if strict_structure:
            cmd.append("--strict-structure")
        result = subprocess.run(cmd, capture_output=True, text=True)
        payload = json.loads(result.stdout) if result.stdout.strip() else None
        return result.returncode, payload, result.stderr

    def checklist(self, text: str) -> Path:
        path = self.root / "文字清单.txt"
        path.write_text(text, encoding="utf-8-sig")
        return path

    def board_layers(
        self,
        *,
        title_visible=True,
        title_opacity=255,
        group_visible=True,
        group_opacity=255,
        title_text="入口大厅\r\n一层   平面",
        title_bounds=(0, 0, 20, 20),
    ):
        return [
            {"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)},
            {"name": "栏网格"},
            {"name": "基线"},
            {"name": "参考线与网格", "divider": 1, "bounds": (0, 0, 0, 0)},
            {"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)},
            {
                "name": "主标题",
                "text": title_text,
                "visible": title_visible,
                "opacity": title_opacity,
                "bounds": title_bounds,
            },
            {"name": "副标题", "text": "入口大厅"},
            {"name": "标题底色", "extra_tags": [(b"SoCo", b"\x00" * 8), (b"vmsk", b"\x00" * 8)], "pixel_data_irrelevant": True},
            {"name": "标题区", "divider": 1, "visible": group_visible, "opacity": group_opacity, "bounds": (0, 0, 0, 0)},
            {"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)},
            {"name": "主效果图-置入", "extra_tags": [(b"SoLd", b"\x00" * 8)], "has_mask": True},
            {"name": "曲线调色", "extra_tags": [(b"curv", b"\x00" * 8)]},
            {"name": "平面线稿"},
            {"name": "技术图纸", "divider": 1, "bounds": (0, 0, 0, 0)},
        ]

    @unittest.skipUnless(hasattr(os, "mkfifo"), "requires FIFO support")
    def test_nonregular_psd_and_checklist_do_not_block(self):
        fifo = self.root / "pipe"
        os.mkfifo(fifo)
        for disabled in AC_MODES:
            for args in ([fifo], [self.root / "board", "--expected-text", fifo]):
                result = subprocess.run([sys.executable, str(CLI), *args], capture_output=True,
                                        env=dict(os.environ, AC_TOOLS_DISABLE=disabled), timeout=5)
                self.assertEqual(result.returncode, 2)

    def test_flattened_psd_fails_without_psd_tools(self):
        path = self.root / "展板_拼合.psd"
        path.write_bytes(_build_binary_psd(1, 200, 300, []))
        code, report, _ = self.audit(path)
        self.assertEqual(code, 1)
        self.assertTrue(any("拼合" in m for m in report["fail"]))

    def test_damaged_rle_payload_cannot_pass_a_valid_layer_checklist(self):
        for version in (1, 2):
            with self.subTest(version=version):
                path = self.root / ("board.psd" if version == 1 else "board.psb")
                body = bytearray(_build_rle_image_data(version, 3, 200, 300))
                body[2 + 900 * (4 if version == 2 else 2)] = 127
                path.write_bytes(_build_binary_psd(version, 200, 300, self.board_layers(), image_data=body))
                code, _, message = self.audit(path, self.checklist("入口大厅"))
                self.assertEqual(code, 2)
                self.assertIn("RLE", message)

    def test_simplified_structure_and_project_names(self):
        layers = [
            {"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)},
            {"name": "AI 实训室", "text": "入口大厅"},
            {"name": "Firefly Garden"},
            {"name": "标题与图纸", "divider": 1, "bounds": (0, 0, 0, 0)},
        ]
        path = self.root / "简洁展板.psd"
        path.write_bytes(_build_binary_psd(1, 200, 300, layers))
        checklist = self.checklist("入口大厅")
        code, report, _ = self.audit(path, checklist)
        self.assertEqual(code, 0, report)
        self.assertTrue(any("图层组数量偏少" in m for m in report["warn"]))
        self.assertTrue(any("图层数量偏少" in m for m in report["warn"]))
        self.assertTrue(any("AI 实训室" in m and "Firefly Garden" in m for m in report["warn"]))
        code, report, _ = self.audit(path, checklist, strict_structure=True)
        self.assertEqual(code, 1)
        self.assertTrue(any("图层组数量偏少" in m for m in report["fail"]))
        self.assertTrue(any("图层数量偏少" in m for m in report["fail"]))

        cases = (
            (layers[1:3], "没有真实图层组"),
            ([layers[0], layers[1], layers[3]], "独立图层不足"),
            ([layers[0], layers[3], *layers[1:3]], "没有真实图层组"),
            ([layers[0], layers[1], {"name": "Generative Fill 2"}, layers[3]], "残留生成式软件默认命名"),
        )
        for case, message in cases:
            with self.subTest(message=message):
                path.write_bytes(_build_binary_psd(1, 200, 300, case))
                code, report, _ = self.audit(path, checklist)
                self.assertEqual(code, 1)
                self.assertTrue(any(message in m for m in report["fail"]), report)

    def test_empty_template_group_is_advisory_and_cannot_pad_strict_counts(self):
        layers = self.board_layers()
        # Leave the first group's two layers at root. Keep three group records,
        # but only two with content.
        layers[1:4] = [layers[3], layers[1], layers[2]]
        path = self.root / "预留组.psd"
        path.write_bytes(_build_binary_psd(1, 200, 300, layers))
        checklist = self.checklist("入口大厅")
        code, report, _ = self.audit(path, checklist)
        self.assertEqual(code, 0, report)
        self.assertTrue(any("空图层组" in m for m in report["warn"]))
        code, report, _ = self.audit(path, checklist, strict_structure=True)
        self.assertEqual(code, 1, report)
        self.assertTrue(any("图层组数量偏少" in m for m in report["fail"]))

    def test_valid_psd_and_psb_pass_with_cjk_text_and_repeats(self):
        checklist = self.checklist("入口大厅\n 一层 平面 \n入口大厅\n")
        for ver, filename in ((1, "展板.psd"), (2, "展板.psb")):
            with self.subTest(version=ver):
                path = self.root / filename
                path.write_bytes(_build_binary_psd(ver, 4961, 7016, self.board_layers()))
                code, report, _ = self.audit(path, checklist)
                self.assertEqual(code, 0)
                self.assertEqual(report["fail"], [])
                self.assertEqual(report["warn"], [])
                self.assertEqual(report["audit_scope"], "layer_inventory_and_min_container")
                self.assertTrue(report["photoshop_reopen_required"])
                self.assertEqual(report["counts"]["groups"], 3)
                self.assertEqual(report["counts"]["layers"], 8)
                self.assertEqual(report["counts"]["text"], 2)
                self.assertEqual(report["counts"]["smart_objects"], 1)
                self.assertEqual(report["counts"]["adjustments"], 1)
                self.assertEqual(report["counts"]["masked"], 1)

    def test_hidden_or_zero_opacity_text_cannot_cover_checklist(self):
        checklist = self.checklist("入口大厅\n入口大厅\n一层 平面\n")
        cases = (
            ("layer_hidden", {"title_visible": False}),
            ("group_hidden", {"group_visible": False}),
            ("layer_zero_opacity", {"title_opacity": 0}),
            ("group_zero_opacity", {"group_opacity": 0}),
        )
        for label, kwargs in cases:
            with self.subTest(case=label):
                path = self.root / f"{label}.psd"
                path.write_bytes(_build_binary_psd(1, 200, 300, self.board_layers(**kwargs)))
                code, report, _ = self.audit(path, checklist)
                self.assertEqual(code, 1)
                self.assertTrue(any("'一层 平面' 缺 1 处" in m for m in report["fail"]))
                self.assertTrue(any("标题区/主标题" in m and "已隐藏或透明度为零" in m for m in report["warn"]))

    def test_generative_placeholder_default_empty_and_errors(self):
        layers = self.board_layers(title_text="Lorem Ipsum")
        layers[1] = {"name": "图层 2", "bounds": (0, 0, 0, 0)}
        layers[12] = {"name": "Generative Fill"}
        path = self.root / "bad_board.psd"
        path.write_bytes(_build_binary_psd(1, 200, 300, layers))
        code, report, _ = self.audit(path, self.checklist("入口大厅\n"))
        self.assertEqual(code, 1)
        self.assertTrue(any("占位文字" in m for m in report["fail"]))
        self.assertTrue(any("Generative Fill" in m for m in report["fail"]))
        self.assertTrue(any("默认命名图层" in m and "图层 2" in m for m in report["warn"]))
        self.assertTrue(any("空图层" in m and "图层 2" in m for m in report["warn"]))

        code, report, stderr = self.audit(path, self.root / "missing.txt")
        self.assertEqual(code, 2)
        self.assertIsNone(report)
        self.assertIn("无法读取应编辑文字清单", stderr)

        corrupt = self.root / "corrupt.psd"
        corrupt.write_bytes(b"NOT_A_PSD_HEADER")
        code, report, stderr = self.audit(corrupt)
        self.assertEqual(code, 2)
        self.assertIsNone(report)
        self.assertIn("无法读取 PSD", stderr)

    def test_clbl_blend_clipping_tag_on_pixel_layer_is_not_adjustment(self):
        layers = [
            {"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)},
            {"name": "栏网格"},
            {"name": "基线"},
            {"name": "参考线与网格", "divider": 1, "bounds": (0, 0, 0, 0)},
            {"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)},
            {"name": "主标题", "text": "入口大厅"},
            {"name": "普通像素层", "extra_tags": [(b"clbl", b"\x01\x00\x00\x00")]},
            {"name": "空像素层", "bounds": (0, 0, 0, 0), "extra_tags": [(b"clbl", b"\x01\x00\x00\x00")]},
            {"name": "标题区", "divider": 1, "bounds": (0, 0, 0, 0)},
            {"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)},
            {"name": "平面A"},
            {"name": "平面B"},
            {"name": "平面C"},
            {"name": "技术图纸", "divider": 1, "bounds": (0, 0, 0, 0)},
        ]
        path = self.root / "clbl_pixel.psd"
        path.write_bytes(_build_binary_psd(1, 200, 300, layers))
        code, report, _ = self.audit(path, self.checklist("入口大厅\n"))
        self.assertEqual(code, 0)
        self.assertEqual(report["counts"]["adjustments"], 0)
        self.assertTrue(any("没有调整图层或蒙版" in m for m in report["warn"]))
        self.assertTrue(any("空图层" in m and "标题区/空像素层" in m for m in report["warn"]))

    def test_off_canvas_and_zero_bounds_text_not_counted_and_warned(self):
        checklist = self.checklist("入口大厅\n入口大厅\n一层 平面\n")

        # (a) Required title moved completely outside 200x300 canvas
        for label, bounds in (
            ("right_outside", (10, 200, 40, 280)),
            ("left_outside", (10, -80, 40, 0)),
            ("below_outside", (300, 10, 340, 120)),
            ("above_outside", (-40, 10, 0, 120)),
        ):
            with self.subTest(case=label):
                path = self.root / f"{label}.psd"
                path.write_bytes(_build_binary_psd(1, 200, 300, self.board_layers(title_bounds=bounds)))
                code, report, _ = self.audit(path, checklist)
                self.assertEqual(code, 1)
                self.assertTrue(any("'一层 平面' 缺 1 处" in m for m in report["fail"]))
                self.assertTrue(
                    any(
                        "画布外文字图层" in m and "待在 Photoshop 复核" in m and "标题区/主标题" in m
                        for m in report["warn"]
                    ),
                    report["warn"],
                )

        # (b) Required title with zero bounds (0x0, zero width, zero height)
        for label, bounds in (
            ("zero_0x0", (0, 0, 0, 0)),
            ("zero_width", (10, 50, 40, 50)),
            ("zero_height", (10, 50, 10, 120)),
        ):
            with self.subTest(case=label):
                path = self.root / f"{label}.psd"
                path.write_bytes(_build_binary_psd(1, 200, 300, self.board_layers(title_bounds=bounds)))
                code, report, _ = self.audit(path, checklist)
                self.assertEqual(code, 1)
                self.assertTrue(any("'一层 平面' 缺 1 处" in m for m in report["fail"]))
                self.assertTrue(
                    any(
                        "空边界文字图层" in m and "待在 Photoshop 复核" in m and "标题区/主标题" in m
                        for m in report["warn"]
                    ),
                    report["warn"],
                )

    def test_truncated_after_layer_mask_and_image_data_validation(self):
        checklist = self.checklist("入口大厅\n一层 平面\n入口大厅\n")
        layers = self.board_layers()

        # 1. Truncated right after Layer & Mask Info (0 bytes of Image Data) -> exit code 2!
        trunc_lm = self.root / "trunc_after_lm.psd"
        trunc_lm.write_bytes(_build_binary_psd(1, 20, 30, layers, image_data=b""))
        code, report, stderr = self.audit(trunc_lm, checklist)
        self.assertEqual(code, 2)
        self.assertIsNone(report)
        self.assertIn("Image Data", stderr)

        # 2. Raw (0): exact payload passes; 1 byte short -> exit code 2
        raw_full = struct.pack(">H", 0) + b"\x00" * (3 * 20 * 30)
        p_raw_ok = self.root / "raw_ok.psd"
        p_raw_ok.write_bytes(_build_binary_psd(1, 20, 30, layers, image_data=raw_full))
        code, report, _ = self.audit(p_raw_ok, checklist)
        self.assertEqual(code, 0)
        self.assertEqual(report["audit_scope"], "layer_inventory_and_min_container")
        self.assertTrue(report["photoshop_reopen_required"])

        p_raw_short = self.root / "raw_short.psd"
        p_raw_short.write_bytes(_build_binary_psd(1, 20, 30, layers, image_data=raw_full[:-1]))
        code, report, stderr = self.audit(p_raw_short, checklist)
        self.assertEqual(code, 2)
        self.assertIsNone(report)
        self.assertIn("Truncated Raw Image Data", stderr)

        # 3. RLE (1): truncated payload -> exit code 2
        rle_full = _build_rle_image_data(1, 3, 20, 30)
        p_rle_short = self.root / "rle_short.psd"
        p_rle_short.write_bytes(_build_binary_psd(1, 20, 30, layers, image_data=rle_full[:-1]))
        code, report, stderr = self.audit(p_rle_short, checklist)
        self.assertEqual(code, 2)
        self.assertIsNone(report)
        self.assertIn("Truncated RLE Image Data", stderr)

        # 4. Unknown compression method (> 3) -> exit code 2
        p_bad_comp = self.root / "bad_comp.psd"
        p_bad_comp.write_bytes(_build_binary_psd(1, 20, 30, layers, image_data=struct.pack(">H", 4) + b"\x00" * 32))
        code, report, stderr = self.audit(p_bad_comp, checklist)
        self.assertEqual(code, 2)
        self.assertIsNone(report)

        # 5. Text output explicitly notes audit scope and Photoshop reopen requirement
        text_proc = subprocess.run([sys.executable, str(CLI), str(p_raw_ok), "--expected-text", str(checklist)], capture_output=True, text=True)
        self.assertEqual(text_proc.returncode, 0, text_proc.stdout + text_proc.stderr)
        self.assertIn("layer_inventory_and_min_container", text_proc.stdout)
        self.assertIn("Photoshop", text_proc.stdout)

        # 6. R17: Excessive group nesting (>128) fails cleanly with exit code 2 in both Rust and Python.
        deep_layers = [{"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)} for _ in range(150)]
        deep_layers.extend({"name": f"G{i}", "divider": 1, "bounds": (0, 0, 0, 0)} for i in range(150))
        p_deep = self.root / "deep_150.psd"
        p_deep.write_bytes(_build_binary_psd(1, 20, 30, deep_layers, image_data=raw_full))
        for disable in AC_MODES:
            pr_d = subprocess.run(
                [sys.executable, str(CLI), str(p_deep), "--json"],
                capture_output=True, text=True, env=dict(os.environ, AC_TOOLS_DISABLE=disable), timeout=15,
            )
            self.assertEqual(pr_d.returncode, 2, (disable, pr_d.stdout, pr_d.stderr))
            self.assertIn("嵌套过深", pr_d.stderr)

        # 7. R18 (O4): Deep 100-level long-named group hierarchy with 100 default-named layers & 15 empty groups
        #    must finish fast with bounded memory and identical JSON parity between Rust and Python.
        long_seg = "G" * 180
        deep_ok: list[dict] = []
        for _ in range(100):
            deep_ok.append({"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)})
        for j in range(100):
            deep_ok.append({"name": f"图层 {j + 1}", "bounds": (0, 0, 10, 10)})
        for j in range(15):
            deep_ok.append({"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)})
            deep_ok.append({"name": f"空子组_{j}", "divider": 1, "bounds": (0, 0, 0, 0)})
        for i in range(100):
            deep_ok.append({"name": f"{long_seg}_{i}", "divider": 1, "bounds": (0, 0, 0, 0)})
        p_deep_ok = self.root / "deep_100_long.psd"
        p_deep_ok.write_bytes(_build_binary_psd(1, 20, 30, deep_ok, image_data=raw_full))
        reports = {}
        for disable in AC_MODES:
            pr_l = subprocess.run(
                [sys.executable, str(CLI), str(p_deep_ok), "--json"],
                capture_output=True, text=True, env=dict(os.environ, AC_TOOLS_DISABLE=disable), timeout=15,
            )
            self.assertEqual(pr_l.returncode, 1, (disable, pr_l.stdout, pr_l.stderr))
            rep_l = json.loads(pr_l.stdout)
            self.assertEqual(rep_l["counts"]["groups"], 115)
            self.assertEqual(rep_l["counts"]["layers"], 100)
            self.assertTrue(any("空图层组 15 个" in w for w in rep_l["warn"]), rep_l["warn"])
            self.assertTrue(any("默认命名图层 100 个" in w for w in rep_l["warn"]), rep_l["warn"])
            reports[disable] = rep_l
        if "0" in reports and "1" in reports:
            self.assertEqual(reports["0"], reports["1"])

        # 8. R19 (O2 P1): 36-deep nested empty clipping-base groups must run in O(N) (<2s) in Rust & Python.
        clip_layers: list[dict] = []
        depth = 36
        for _ in range(depth):
            clip_layers.append({"name": "</Layer group>", "divider": 3, "bounds": (0, 0, 0, 0)})
        for i in range(depth):
            clip_layers.append({"name": f"EmptyG_{i}", "divider": 1, "bounds": (0, 0, 0, 0)})
            clip_layers.append({"name": f"Clip_{i}", "bounds": (0, 0, 10, 10), "clipping": 1})
        # Inject clipping=1 byte directly into binary record via tiny helper:
        p_clip = self.root / "clip_exp.psd"
        raw_clip = bytearray(_build_binary_psd(1, 20, 30, clip_layers, image_data=raw_full))
        # Set clipping=1 on every layer whose name starts with Clip_ (located right after 8BIMnorm + opacity)
        raw_clip = raw_clip.replace(b"8BIMnorm\xff\x00\x00\x00", b"8BIMnorm\xff\x01\x00\x00")
        p_clip.write_bytes(raw_clip)
        for disable in AC_MODES:
            pr_c = subprocess.run(
                [sys.executable, str(CLI), str(p_clip), "--json"],
                capture_output=True, text=True, env=dict(os.environ, AC_TOOLS_DISABLE=disable), timeout=5,
            )
            self.assertIn(pr_c.returncode, (0, 1), (disable, pr_c.stdout, pr_c.stderr))

        # 9. R19 (O4 P2): Bare relative AC_TOOLS_BIN="ac-tools" in CWD must execute CWD binary, never hijack PATH.
        bin_dir = self.root / "cwd_bin"
        decoy_dir = self.root / "decoy_path"
        bin_dir.mkdir()
        decoy_dir.mkdir()
        cwd_tool = bin_dir / "ac-tools"
        cwd_tool.write_text("#!/bin/sh\necho '{\"ok\":true,\"from\":\"cwd\"}'\nexit 0\n", encoding="utf-8")
        cwd_tool.chmod(0o755)
        decoy_tool = decoy_dir / "ac-tools"
        decoy_tool.write_text("#!/bin/sh\necho 'HIJACKED'\nexit 99\n", encoding="utf-8")
        decoy_tool.chmod(0o755)
        for script_path in (CLI, CLI.with_name("delivery_version.py"), CLI.with_name("dxf_qa.py"), CLI.with_name("dxf_to_dwg.py")):
            pr_rel = subprocess.run(
                [sys.executable, str(script_path), "--help"],
                cwd=bin_dir,
                env=dict(os.environ, AC_TOOLS_BIN="ac-tools", AC_TOOLS_DISABLE="0", PATH=f"{decoy_dir}:/usr/bin:/bin"),
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(pr_rel.returncode, 0, (script_path.name, pr_rel.stdout, pr_rel.stderr))
            self.assertIn('"from":"cwd"', pr_rel.stdout)


if __name__ == "__main__":
    unittest.main()
