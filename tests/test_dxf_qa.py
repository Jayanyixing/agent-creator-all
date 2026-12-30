"""CLI regression tests using synthetic drawings; no AutoCAD required."""
from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

try:
    import ezdxf
except ImportError:
    ezdxf = None

from rust_checks import AC_NATIVE, bind_ac_tools

setUpModule = bind_ac_tools

CLI = Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/scripts/dxf_qa.py"


@unittest.skipIf(ezdxf is None, "DXF QA tests require ezdxf")
class DxfQaTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.before = self.root / "样图.dxf"
        self.after = self.root / "改后.dxf"
        self.doc = ezdxf.new("R2013")
        self.doc.units = 4
        self.doc.layers.new("墙线")
        msp = self.doc.modelspace()
        self.wall = msp.add_line((0, 0), (3000, 0), dxfattribs={"layer": "墙线"}).dxf.handle
        self.other = msp.add_line((0, 200), (500, 200)).dxf.handle
        self.dim = msp.add_linear_dim(base=(0, 100), p1=(0, 0), p2=(3000, 0), text="3000").dimension.dxf.handle
        self.outline = msp.add_lwpolyline([(0, 0), (20, 0), (20, 20)], close=True).dxf.handle
        self.block_line = self.doc.blocks.new("窗块").add_line((0, 0), (20, 0)).dxf.handle
        self.doc.saveas(self.before)
        self.rules = {"units": 4, "checks": [
            {"kind": "count", "type": "LINE", "layer": "墙线", "expected": 1},
            {"kind": "length", "handle": self.wall, "expected": 3000, "tolerance": 0.1},
            {"kind": "closed", "handle": self.outline, "expected": True},
            {"kind": "dimension", "handle": self.dim, "expected": 3000, "tolerance": 0.1},
        ]}

    def cli(self, status, *args):
        p = subprocess.run([sys.executable, str(CLI), *map(str, args)], capture_output=True, text=True)
        self.assertEqual(p.returncode, {"passed": 0, "failed": 1, "pending": 2}[status], p.stdout + p.stderr)
        result = json.loads(p.stdout)
        self.assertEqual(result["status"], status)
        return result

    def test_named_appdata_closer_restores_layer_geometry_and_handle_validation(self):
        from ezdxf.entities.appdata import AppData
        from ezdxf.lldxf.tags import Tags

        # Applications may use either 102 "}" or 102 "APPID}". Neither the
        # extension data nor its closing tag replaces the actual LINE fields.
        line = self.doc.entitydb[self.wall]
        for closer in ("}", "PROJECT}"):
            line.appdata = AppData()
            line.appdata.set(Tags.from_tuples([(102, "{PROJECT"), (1, "Title"), (102, closer)]))
            self.doc.saveas(self.before)
            raw = self.before.read_text(encoding="utf-8")
            marker = f"102\n{{PROJECT\n  1\nTitle\n102\n{closer}\n"
            self.assertIn(marker, raw)
            self.after.write_text(raw.replace(marker, marker + "  5\nZZ\n", 1), encoding="utf-8")
            for disable in (("0", "1") if AC_NATIVE else ("1",)):
                with self.subTest(closer=closer, disable=disable), patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                    self.rules["checks"][0]["expected"] = 1
                    rules = self.rules_file()
                    self.cli("passed", "check", self.before, "--rules", rules)
                    self.cli("pending", "check", self.after, "--rules", rules)
                    self.rules["checks"][0]["expected"] = 0
                    result = self.cli("failed", "check", self.before, "--rules", self.rules_file())
                    self.assertEqual(result["findings"][0]["actual"], 1)

    def test_check_only_looks_up_handles_declared_in_the_drawing(self):
        # With no HANDSEED, ezdxf assigns 1 to the first handleless LINE on read.
        head = ("0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1027\n9\n$INSUNITS\n70\n4\n"
                "0\nENDSEC\n0\nSECTION\n2\nENTITIES\n")
        lines = ("0\nLINE\n5\n1\n8\n0\n10\n0\n20\n0\n11\n150\n21\n0\n"
                 "0\nLINE\n5\n 2a \n8\n0\n10\n0\n20\n0\n11\n240\n21\n0\n0\nENDSEC\n0\nEOF\n")
        self.before.write_text(head + lines, encoding="utf-8")
        self.after.write_text(head + lines.replace("5\n1\n", "", 1), encoding="utf-8")
        checks = [{"kind": "count", "type": "LINE", "layer": "0", "expected": 2},
                  {"kind": "length", "handle": "2A", "expected": 240, "tolerance": 0.01}]
        for disable in (("0", "1") if AC_NATIVE else ("1",)):
            with self.subTest(disable=disable), patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.rules = {"units": 4, "checks": list(checks)}
                self.cli("passed", "check", self.after, "--rules", self.rules_file())
                self.rules["checks"].append({"kind": "length", "handle": "1", "expected": 150, "tolerance": 0.01})
                rules = self.rules_file()
                self.cli("passed", "check", self.before, "--rules", rules)
                report = self.cli("failed", "check", self.after, "--rules", rules)
                self.assertEqual(report["findings"][-1]["reason"], "Handle not found in model space")

    def test_handle_preflight_and_layout_owner_normalization(self):
        doc = ezdxf.new("R2013")
        doc.units = 4
        line = doc.modelspace().add_line((0, 0), (100, 0))
        doc.modelspace().add_text("  abC  ")
        doc.saveas(self.before)
        raw = self.before.read_text(encoding="utf-8")
        model = doc.modelspace().block_record_handle
        paper = doc.layout().block_record_handle
        head = f"  0\nLINE\n  5\n{line.dxf.handle}\n"
        self.assertIn(head + f"330\n{model}\n", raw)
        self.assertNotEqual(paper.lower(), paper)
        policy = self.root / "empty.json"
        policy.write_text('{"allow":[]}', encoding="utf-8")
        self.rules = {"units": 4, "checks": [
            {"kind": "count", "type": "LINE", "layer": "0", "expected": 0},
        ]}
        rules = self.rules_file()
        # Without group 67, only the owner handle identifies the paper-space line.
        original = raw.replace(head + f"330\n{model}\n", head + f"330\n{paper}\n")
        self.before.write_text(original, encoding="utf-8")
        for disable in (("0", "1") if AC_NATIVE else ("1",)):
            with self.subTest(disable=disable), patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.after.write_text(original.replace(head, head + "  5\n000\n"), encoding="utf-8")
                self.cli("pending", "check", self.after, "--rules", rules)
                self.cli("pending", "diff", self.after, self.after, "--policy", policy)
                altered = original.replace(head + f"330\n{paper}\n", head + f"330\n {paper.lower()} \n")
                self.after.write_text(altered, encoding="utf-8")
                self.cli("passed", "check", self.after, "--rules", rules)
                self.cli("passed", "diff", self.before, self.after, "--policy", policy)
                self.after.write_text(raw, encoding="utf-8")
                self.cli("failed", "diff", self.before, self.after, "--policy", policy)
                self.after.write_text(original.replace("  abC  ", "ABC"), encoding="utf-8")
                self.cli("failed", "diff", self.before, self.after, "--policy", policy)

    def test_diff_keeps_explicit_owner_before_ezdxf_reassigns_it(self):
        policy = self.root / "empty.json"
        policy.write_text('{"allow":[]}', encoding="utf-8")
        permitted = self.root / "allowed.json"
        permitted.write_text(json.dumps({"allow": [{"handle": self.wall, "operation": "modified"}]}),
                             encoding="utf-8")
        raw = self.before.read_text(encoding="utf-8")
        owner = self.doc.modelspace().block_record_handle
        ordinary_block = self.doc.blocks.get("窗块").block_record_handle
        head = f"  0\nLINE\n  5\n{self.wall}\n"
        prefix = head + f"330\n{owner}\n"
        self.assertIn(prefix, raw)
        for disable in (("0", "1") if AC_NATIVE else ("1",)):
            with self.subTest(disable=disable), patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                for changed in (ordinary_block, "FFFFAB"):
                    self.after.write_text(raw.replace(prefix, head + f"330\n{changed}\n"), encoding="utf-8")
                    report = self.cli("failed", "diff", self.before, self.after, "--policy", policy)
                    self.assertEqual([(f["handle"], f["operation"]) for f in report["findings"]],
                                     [(self.wall, "modified")])
                    if changed == ordinary_block:
                        self.assertEqual(report["findings"][0]["container"], "窗块")
                        audit = self.cli("failed", "check", self.after, "--rules", self.rules_file())
                        self.assertEqual(audit["findings"][0]["actual"], 0)
                self.cli("passed", "diff", self.before, self.after, "--policy", permitted)
                self.after.write_text(raw.replace(prefix, head), encoding="utf-8")
                self.cli("passed", "diff", self.after, self.after, "--policy", policy)

    def test_diff_reports_only_parent_for_abnormal_sequence_owners(self):
        model = self.doc.modelspace()
        poly = model.add_polyline2d([(0, 0), (0, 10), (10, 10)])
        ins = model.add_blockref("窗块", (0, 20))
        attr = ins.add_attrib("NO", "A")
        paper = self.doc.layout().block_record_handle
        # Reactor 330s precede the real owner. Extended data follows the entity.
        poly.vertices[1].set_reactors([paper])
        poly.vertices[1].set_xdata("ACAD", [(1005, paper)])
        self.doc.saveas(self.before)
        raw = self.before.read_text(encoding="utf-8")
        policy = self.root / "empty.json"
        policy.write_text('{"allow":[]}', encoding="utf-8")
        children = [(poly, poly.vertices[1]), (ins, attr), (poly, poly.seqend), (ins, ins.seqend)]
        for disable in (("0", "1") if AC_NATIVE else ("1",)):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                ezdxf.readfile(self.before).saveas(self.after)
                self.cli("passed", "diff", self.before, self.after, "--policy", policy)
                for parent, child in children:
                    with self.subTest(disable=disable, child=child.dxf.handle):
                        prefix = f"  0\n{child.dxftype()}\n  5\n{child.dxf.handle}\n"
                        if child is poly.vertices[1]:
                            prefix += f"102\n{{ACAD_REACTORS\n330\n{paper}\n102\n}}\n"
                        prefix += "330\n"
                        old = prefix + child.dxf.owner + "\n"
                        self.assertIn(old, raw)
                        self.after.write_text(raw.replace(old, prefix + paper + "\n"), encoding="utf-8")
                        report = self.cli("failed", "diff", self.before, self.after, "--policy", policy)
                        self.assertEqual([(f["handle"], f["operation"]) for f in report["findings"]],
                                         [(parent.dxf.handle, "modified")])

    def test_ambiguous_geometry_handles_do_not_depend_on_record_order(self):
        raw = self.before.read_text(encoding="utf-8")
        start = raw.index(f"  0\nLINE\n  5\n{self.wall}\n")
        line = raw[start:raw.index("\n  0\n", start) + 1]
        alias = line.replace(f"  5\n{self.wall}\n", "  5\n  ffa  \n")
        wall = alias.replace("  ffa  ", "FFA")
        other = alias.replace("3000.0", "1500.0")
        self.assertNotEqual(alias, other)
        self.rules["checks"] = [{"kind": "length", "handle": "FFA", "expected": 3000, "tolerance": 0.1}]
        rules = self.rules_file()
        model = self.doc.modelspace().block_record_handle
        paper = self.doc.layout().block_record_handle
        across = alias.replace(f"330\n{model}\n", f"330\n{paper}\n")
        policy = self.root / "forbid.json"
        policy.write_text('{"allow":[]}', encoding="utf-8")
        for disable in (("0", "1") if AC_NATIVE else ("1",)):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                for section in (wall + other, other + wall, wall + across, wall + alias):
                    with self.subTest(disable=disable, section=section):
                        self.after.write_text(raw.replace(line, section), encoding="utf-8")
                        report = self.cli("pending", "check", self.after, "--rules", rules)
                        self.assertIn("Duplicate DXF handle FFA", report["findings"][0]["reason"])
                        self.cli("pending", "diff", self.after, self.after, "--policy", policy)
                self.after.write_text(raw.replace(line, alias), encoding="utf-8")
                self.cli("passed", "check", self.after, "--rules", rules)

    def test_numbered_paper_space_mirror_stays_on_the_original_sheet(self):
        sheet = self.doc.layouts.new("节点详图")
        axis = sheet.add_line((10, 10), (110, 10), dxfattribs={"layer": "轴线"})
        self.doc.saveas(self.before)
        raw = self.before.read_text(encoding="utf-8")
        marker = "  0\nSECTION\n  2\nENTITIES\n"
        start = raw.index(f"  0\nLINE\n  5\n{axis.dxf.handle}\n")
        record = raw[start:raw.index("\n  0\n", start + 1) + 1]
        owner = f"330\n{sheet.block_record_handle}\n"
        self.assertIn(owner, record)
        self.assertIn(" 67\n1\n", record)
        self.assertLess(start, raw.index(marker))
        self.rules["checks"] = [
            {"kind": "count", "type": "LINE", "layer": "轴线", "expected": 1},
            {"kind": "length", "handle": axis.dxf.handle, "expected": 100, "tolerance": 0.01},
        ]
        rules = self.rules_file()
        policy = self.root / "empty.json"
        policy.write_text('{"allow":[]}', encoding="utf-8")
        moved = self.root / "移入模型.dxf"
        entry = record.replace(" 67\n1\n", "").replace(owner, "")
        moved.write_text(raw.replace(record, "").replace(marker, marker + entry), encoding="utf-8")
        loose = self.root / "保留图纸归属.dxf"
        for flagged in (False, True):
            content = record if flagged else record.replace(" 67\n1\n", "")
            original = raw.replace(record, content)
            self.before.write_text(original, encoding="utf-8")
            loose.write_text(raw.replace(record, "").replace(marker, marker + content), encoding="utf-8")
            self.after.write_text(original.replace(marker, marker + content), encoding="utf-8")
            for disable in (("0", "1") if AC_NATIVE else ("1",)):
                with self.subTest(flagged=flagged, disable=disable), patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                    result = self.cli("failed", "check", self.after, "--rules", rules)
                    self.assertEqual(result["findings"][0]["actual"], 0)
                    self.assertEqual(result["findings"][1]["reason"], "Handle not found in model space")
                    self.cli("passed", "diff", self.before, self.after, "--policy", policy)
                    # Removing only the BLOCKS mirror does not move the
                    # entity if ENTITIES still names the very same owner.
                    self.cli("passed", "diff", self.after, loose, "--policy", policy)
                    self.cli("passed", "check", moved, "--rules", rules)
                    report = self.cli("failed", "diff", self.after, moved, "--policy", policy)
                    self.assertEqual([(f["handle"], f["operation"]) for f in report["findings"]],
                                     [(axis.dxf.handle, "modified")])

    def test_mirrored_layout_sequences_only_collapse_same_complete_record(self):
        model, paper = self.doc.modelspace(), self.doc.layout()
        poly = model.add_polyline2d([(0, 0), (10, 20), (200, 200)])
        circle = paper.add_circle((20, 20), 5)
        poly.set_reactors([circle.dxf.handle])
        poly.set_xdata("ACAD", [(1005, circle.dxf.handle)])
        self.doc.saveas(self.before)
        raw = self.before.read_text(encoding="utf-8")
        policy = self.root / "forbid.json"
        policy.write_text('{"allow":[]}', encoding="utf-8")
        self.rules["checks"] = [{"kind": "count", "type": "POLYLINE", "layer": "0", "expected": 1}]
        rules = self.rules_file()
        mirrored = raw
        for space, entity, last in ((model, poly, poly.seqend), (paper, circle, circle)):
            begin = raw.index(f"  0\n{entity.dxftype()}\n  5\n{entity.dxf.handle}\n")
            end = raw.index(f"  0\n{last.dxftype()}\n  5\n{last.dxf.handle}\n", begin)
            chunk = raw[begin:raw.index("\n  0\n", end) + 1]
            marker = f"  0\nENDBLK\n  5\n{space.block_record.endblk.dxf.handle}\n"
            self.assertIn(marker, raw)
            mirrored = mirrored.replace(marker, chunk + marker)
        child = f"  0\nVERTEX\n  5\n{poly.vertices[0].dxf.handle}\n"
        self.assertIn(child, raw)
        conflict = raw.replace(child, child.replace(poly.vertices[0].dxf.handle, self.wall))
        for disable in (("0", "1") if AC_NATIVE else ("1",)):
            with self.subTest(disable=disable), patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.after.write_text(mirrored, encoding="utf-8")
                self.cli("passed", "check", self.after, "--rules", rules)
                self.cli("passed", "diff", self.before, self.after, "--policy", policy)
                changed = mirrored.replace(" 10\n200.0\n", " 10\n201.0\n", 1)
                self.assertNotEqual(mirrored, changed)
                for content in (changed, conflict):
                    self.after.write_text(content, encoding="utf-8")
                    self.cli("pending", "check", self.after, "--rules", rules)
                    self.cli("pending", "diff", self.before, self.after, "--policy", policy)

    def test_handles_are_shared_by_tables_objects_and_geometry(self):
        doc = self.doc
        model = doc.modelspace().block_record_handle
        layer = doc.layers.get("墙线").dxf.handle
        style = doc.dimstyles.get("Standard").dxf.handle
        layout = doc.layout().dxf.handle
        # This application payload is not a set of record definitions.
        doc.rootdict.add_xrecord("project").reset([(5, self.wall), (5, model), (330, layer)])
        doc.saveas(self.before)
        raw = self.before.read_text(encoding="utf-8")
        policy = self.root / "none.json"
        policy.write_text('{"allow":[]}', encoding="utf-8")
        rules = self.rules_file()
        for disable in (("0", "1") if AC_NATIVE else ("1",)):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", self.before, "--rules", rules)
                self.cli("passed", "diff", self.before, self.before, "--policy", policy)
                for kind, old, collision in (("LINE", self.wall, model), ("BLOCK_RECORD", model, self.wall),
                                             ("LAYER", layer, layout), ("LAYOUT", layout, self.block_line),
                                             ("DIMSTYLE", style, self.wall)):
                    with self.subTest(disable=disable, kind=kind):
                        code = 105 if kind == "DIMSTYLE" else 5
                        prefix = f"  0\n{kind}\n{code:3}\n"
                        self.assertIn(prefix + old + "\n", raw)
                        altered = raw.replace(prefix + old + "\n", prefix + f" {collision.lower()} \n")
                        self.after.write_text(altered, encoding="utf-8")
                        result = self.cli("pending", "check", self.after, "--rules", rules)
                        self.assertIn(f"Duplicate DXF handle {collision}", result["findings"][0]["reason"])
                        self.cli("pending", "diff", self.before, self.after, "--policy", policy)

    def test_mirrors_preserve_text_but_allow_equivalent_numbers(self):
        model = self.doc.modelspace()
        label = model.add_text("  M01  ", dxfattribs={"color": 3, "height": 2.5})
        self.doc.saveas(self.before)
        raw = self.before.read_text(encoding="utf-8")
        start = raw.index(f"  0\nTEXT\n  5\n{label.dxf.handle}\n")
        chunk = raw[start:raw.index("\n  0\n", start) + 1]
        marker = f"  0\nENDBLK\n  5\n{model.block_record.endblk.dxf.handle}\n"
        self.assertIn(marker, raw)
        equivalent = chunk.replace(" 40\n2.5\n", "40\n2.5000\n").replace(" 62\n3\n", " 62\n003\n")
        self.assertIn("40\n2.5000\n", equivalent)
        self.assertIn(" 62\n003\n", equivalent)
        policy = self.root / "none.json"
        policy.write_text('{"allow":[]}', encoding="utf-8")
        for disable in (("0", "1") if AC_NATIVE else ("1",)):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                for text, status in (("  M01  ", "passed"), ("M01", "pending")):
                    payload = equivalent.replace("  M01  ", text)
                    self.after.write_text(raw.replace(marker, payload + marker), encoding="utf-8")
                    self.cli(status, "check", self.after, "--rules", self.rules_file())
                    self.cli(status, "diff", self.before, self.after, "--policy", policy)

    def test_rule_pass_and_inputs_unchanged(self):
        content = self.before.read_bytes()
        report = self.cli("passed", "check", self.before, "--rules", self.rules_file())
        self.assertEqual(report["inputs"]["drawing_sha256"], hashlib.sha256(content).hexdigest())
        self.assertEqual(self.before.read_bytes(), content)

    def rules_file(self):
        p = self.root / "rules.json"
        p.write_text(json.dumps(self.rules, ensure_ascii=False), encoding="utf-8")
        return p

    def test_chinese_names_text_and_encoding_controls(self):
        # R2000 with an ANSI_1252 codepage exports Chinese as DXF Unicode escapes.
        for version, encoding, layer, eol, bom in [
                ("R2000", "cp1252", "轴线", b"\n", b""),
                ("R2004", "gbk", "墙图楼平一", b"\r", b""),
                ("R2018", "utf-8", "墙线", b"\r\n", b"\xef\xbb\xbf")]:
            with self.subTest(version=version):
                doc = ezdxf.new(version, units=4)
                doc.encoding = encoding
                doc.layers.add(layer)
                msp = doc.modelspace()
                msp.add_line((0, 0), (10, 10), dxfattribs={"layer": layer})
                text = msp.add_text("主卧")
                mtext = msp.add_mtext(r"图\P楼")
                doc.saveas(self.after)
                raw = bom + self.after.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", eol)
                self.after.write_bytes(raw)
                count = {"kind": "count", "type": "LINE", "layer": layer, "expected": 1}
                self.rules["checks"] = [count,
                    {"kind": "text", "handle": text.dxf.handle, "expected": "主卧"},
                    {"kind": "text", "handle": mtext.dxf.handle, "expected": "图\n楼"}]
                self.cli("passed", "check", self.after, "--rules", self.rules_file())
                count["expected"] = 0
                r = self.cli("failed", "check", self.after, "--rules", self.rules_file())
                self.assertEqual(r["findings"][0]["actual"], 1)
                self.assertEqual(self.after.read_bytes(), raw)

    def test_dimension_override_catches_wrong_display(self):
        self.doc.entitydb[self.dim].dxf.text = "2980"
        self.doc.saveas(self.after)
        result = self.cli("failed", "check", self.after, "--rules", self.rules_file())
        self.assertFalse(result["findings"][-1]["manual_text_consistent"])

    def test_dimension_direction_uses_ocs_but_definition_points_are_wcs(self):
        from ezdxf.math import UCS
        for plane, angle, end, expected in [
                (UCS(origin=(0, 100, 0), ux=(1, 0, 0), uy=(0, 0, 1)), 90, (0, 3000), 3000),
                (UCS(ux=(-1, 0, 0), uy=(0, 1, 0)), 45, (3000, 3000), 4242.64),
                (UCS(), 0, (3000, 200), 3000)]:
            with self.subTest(expected=expected, angle=angle):
                doc = ezdxf.new("R2018", units=4)
                dim = doc.modelspace().add_linear_dim(
                    base=(100, 0), p1=(0, 0), p2=end, angle=angle, text=str(expected))
                dim.render(plane)
                doc.saveas(self.after)
                self.rules["checks"] = [{"kind": "dimension", "handle": dim.dimension.dxf.handle,
                                        "expected": expected, "tolerance": 0.01}]
                self.cli("passed", "check", self.after, "--rules", self.rules_file())
                dim.dimension.dxf.text = "0"
                doc.saveas(self.after)
                report = self.cli("failed", "check", self.after, "--rules", self.rules_file())
                self.assertFalse(report["findings"][-1]["manual_text_consistent"])

    def test_unsupported_dimension_format_is_pending(self):
        self.doc.entitydb[self.dim].dxf.text = "约 <> mm"
        self.doc.saveas(self.after)
        self.cli("pending", "check", self.after, "--rules", self.rules_file())

    def test_wrong_units_and_geometry(self):
        self.doc.units = 6
        self.doc.entitydb[self.wall].dxf.end = (2980, 0)
        self.doc.saveas(self.after)
        f = self.cli("failed", "check", self.after, "--rules", self.rules_file())["findings"]
        self.assertEqual([x["check"] for x in f if x["status"] == "failed"], ["INSUNITS", "length"])

    def test_invalid_rules_not_reported_as_pass(self):
        self.rules["checks"] = []
        self.cli("pending", "check", self.before, "--rules", self.rules_file())

    def test_equal_length_axis_moved_in_plan(self):
        self.rules["checks"].append({"kind": "endpoints", "handle": self.wall,
                                     "expected": [[0, 0], [3000, 0, 0]], "tolerance": 0.1})
        self.cli("passed", "check", self.before, "--rules", self.rules_file())
        self.doc.entitydb[self.wall].translate(300, 0, 0)
        self.doc.saveas(self.after)
        result = self.cli("failed", "check", self.after, "--rules", self.rules_file())
        failed = [f for f in result["findings"] if f["status"] == "failed"]
        self.assertEqual([f["check"] for f in failed], ["endpoints"])
        self.assertEqual(failed[0]["actual"], [[300, 0, 0], [3300, 0, 0]])

    def test_endpoint_order_z_and_invalid_coordinates(self):
        rule = {"kind": "endpoints", "handle": self.wall, "tolerance": 0.1}
        self.rules["checks"] = [rule]
        for points, status in [([[3000, 0], [0, 0]], "failed"),
                               ([[0, 0, 1], [3000, 0]], "failed"),
                               ([[0, 0.05], [3000, 0]], "passed"),
                               ([[False, 0], [3000, 0]], "pending")]:
            with self.subTest(points=points):
                rule["expected"] = points
                self.cli(status, "check", self.before, "--rules", self.rules_file())

    def test_radius_and_text_rules(self):
        msp = self.doc.modelspace()
        arc = msp.add_arc((10, 20), 3500, 15, 60)
        circle = msp.add_circle((5, 5), 10)
        label = msp.add_text("%%p0.000")  # AutoCAD control code, read back as ±
        note = msp.add_mtext(r"入口\P一层")
        self.doc.saveas(self.after)
        self.rules["checks"] = [
            {"kind": "radius", "handle": arc.dxf.handle, "expected": 3500, "tolerance": 0.1},
            {"kind": "radius", "handle": circle.dxf.handle, "expected": 10, "tolerance": 0.1},
            {"kind": "text", "handle": label.dxf.handle, "expected": "±0.000"},
            {"kind": "text", "handle": note.dxf.handle, "expected": "入口\n一层"},
        ]
        self.cli("passed", "check", self.after, "--rules", self.rules_file())
        arc.dxf.radius = 3400
        label.dxf.text = "+0.100"
        self.doc.saveas(self.after)
        report = self.cli("failed", "check", self.after, "--rules", self.rules_file())
        self.assertEqual([f["actual"] for f in report["findings"] if f["status"] == "failed"],
                         [3400, "+0.100"])

    def diff(self, status, *allowed):
        p = self.root / "policy.json"
        p.write_text(json.dumps({"allow": [
            {"handle": h, "operation": op} for h, op in allowed
        ]}), encoding="utf-8")
        return self.cli(status, "diff", self.before, self.after, "--policy", p)

    def test_diff_accepts_only_intended_change(self):
        after = ezdxf.readfile(self.before)
        after.entitydb[self.wall].dxf.end = (3050, 0)
        after.saveas(self.after)
        result = self.diff("passed", (self.wall, "modified"))
        self.assertIn("layer_tables", result["coverage"]["excluded"])
        self.assertEqual([x["handle"] for x in result["findings"]], [self.wall])

    def test_diff_flags_add_remove_and_block_change(self):
        after = ezdxf.readfile(self.before)
        after.modelspace().delete_entity(after.entitydb[self.other])
        new = after.modelspace().add_line((0, 100), (100, 100)).dxf.handle
        after.entitydb[self.block_line].dxf.end = (35, 0)
        after.saveas(self.after)
        result = self.diff("failed", (new, "added"))
        unexpected = {(x["handle"], x["operation"]) for x in result["findings"] if x["status"] == "failed"}
        self.assertEqual(unexpected, {(self.other, "removed"), (self.block_line, "modified")})

    def test_unrelated_export_is_pending(self):
        ezdxf.new("R2013").saveas(self.after)
        self.assertEqual(self.diff("pending")["findings"][0]["check"], "lineage")

    def test_r2018_line_valid_corrupted_x_and_truncated_audit_matrix(self):
        doc = ezdxf.new("R2018")
        doc.units = 4
        handle = doc.modelspace().add_line((0, 0), (3000, 0)).dxf.handle
        valid_path = self.root / "r2018_valid.dxf"
        doc.saveas(valid_path)

        rules_path = self.root / "r2018_rules.json"
        rules_path.write_text(
            json.dumps(
                {
                    "units": 4,
                    "checks": [
                        {"kind": "length", "handle": handle, "expected": 3000, "tolerance": 0.1},
                        {
                            "kind": "endpoints",
                            "handle": handle,
                            "expected": [[0, 0], [3000, 0]],
                            "tolerance": 0.1,
                        },
                    ],
                },
                ensure_ascii=False,
            ),
            encoding="utf-8",
        )

        # Row 1: complete valid R2018 DXF -> PASS (exit 0)
        self.cli("passed", "check", valid_path, "--rules", rules_path)

        lines = valid_path.read_text(encoding="utf-8").splitlines()
        handle_idx = lines.index(handle)
        code10_idx = next(
            i for i in range(handle_idx, min(handle_idx + 30, len(lines))) if lines[i].strip() == "10"
        )
        bad_value_line = code10_idx + 2  # 1-based line number of the corrupted value

        # Row 2: start X corrupted to "bad_x" -> pending (exit 2) citing handle, group code 10, line number
        bad_lines = list(lines)
        bad_lines[code10_idx + 1] = "bad_x"
        bad_path = self.root / "r2018_bad_x.dxf"
        bad_path.write_text("\n".join(bad_lines) + "\n", encoding="utf-8")
        bad_res = self.cli("pending", "check", bad_path, "--rules", rules_path)
        reason = bad_res["findings"][0]["reason"]
        self.assertIn(handle, reason)
        self.assertIn("10", reason)
        self.assertIn("bad_x", reason)
        self.assertIn(str(bad_value_line), reason)

        # Row 3: truncated right after the LINE (missing ENDSEC and EOF) -> pending (exit 2)
        endsec_idx = next(
            i
            for i in range(handle_idx, len(lines) - 1)
            if lines[i].strip() == "0" and lines[i + 1].strip() == "ENDSEC"
        )
        trunc_path = self.root / "r2018_truncated.dxf"
        trunc_path.write_text("\n".join(lines[:endsec_idx]) + "\n", encoding="utf-8")
        trunc_res = self.cli("pending", "check", trunc_path, "--rules", rules_path)
        self.assertIn("ENDSEC", trunc_res["findings"][0]["reason"])


def _synthetic_dxf(
    *,
    units: int = 4,
    guid: str = "{11111111-2222-3333-4444-555555555555}",
    wall_end_x: float = 3000.0,
    wall_start_x: float = 0.0,
    dim_text: str = "3000",
    arc_radius: float = 3500.0,
    label_text: str = "%%p0.000",
    block_end_x: float = 20.0,
    include_other: bool = True,
    extra_entity: str = "",
    dim_xdata: str = "",
) -> str:
    other = (
        "  0\nLINE\n  5\n31\n330\n1F\n  8\n0\n 10\n0.0\n 20\n200.0\n 30\n0.0\n 11\n500.0\n 21\n200.0\n 31\n0.0\n"
        if include_other
        else ""
    )
    return (
        f"  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n{units}\n"
        f"  9\n$FINGERPRINTGUID\n  2\n{guid}\n  0\nENDSEC\n"
        "  0\nSECTION\n  2\nTABLES\n"
        "  0\nTABLE\n  2\nBLOCK_RECORD\n"
        "  0\nBLOCK_RECORD\n  5\n1F\n  2\n*Model_Space\n"
        "  0\nBLOCK_RECORD\n  5\n20\n  2\n窗块\n"
        "  0\nENDTAB\n"
        "  0\nTABLE\n  2\nDIMSTYLE\n"
        "  0\nDIMSTYLE\n  2\nSTANDARD\n144\n1.0\n170\n0\n277\n2\n"
        "  0\nENDTAB\n"
        "  0\nENDSEC\n"
        "  0\nSECTION\n  2\nBLOCKS\n"
        "  0\nBLOCK\n  5\n21\n  2\n*Model_Space\n  0\nENDBLK\n  5\n22\n"
        "  0\nBLOCK\n  5\n23\n  2\n窗块\n"
        f"  0\nLINE\n  5\nA0\n  8\n0\n 10\n0.0\n 20\n0.0\n 30\n0.0\n 11\n{block_end_x}\n 21\n0.0\n 31\n0.0\n"
        "  0\nENDBLK\n  5\n24\n"
        "  0\nENDSEC\n"
        "  0\nSECTION\n  2\nENTITIES\n"
        f"  0\nLINE\n  5\n30\n330\n1F\n  8\n墙线\n 10\n{wall_start_x}\n 20\n0.0\n 30\n0.0\n 11\n{wall_end_x}\n 21\n0.0\n 31\n0.0\n"
        f"{other}"
        f"  0\nDIMENSION\n  5\n32\n330\n1F\n  8\n0\n  3\nSTANDARD\n 70\n32\n  1\n{dim_text}\n"
        f" 13\n0.0\n 23\n0.0\n 33\n0.0\n 14\n3000.0\n 24\n0.0\n 34\n0.0\n 50\n0.0\n{dim_xdata}"
        "  0\nLWPOLYLINE\n  5\n33\n330\n1F\n  8\n0\n 70\n1\n"
        f"  0\nARC\n  5\n34\n330\n1F\n  8\n0\n 10\n10.0\n 20\n20.0\n 40\n{arc_radius}\n 50\n15.0\n 51\n60.0\n"
        "  0\nCIRCLE\n  5\n35\n330\n1F\n  8\n0\n 10\n5.0\n 20\n5.0\n 40\n10.0\n"
        f"  0\nTEXT\n  5\n36\n330\n1F\n  8\n0\n  1\n{label_text}\n"
        "  0\nMTEXT\n  5\n37\n330\n1F\n  8\n0\n  1\n{\\fSimSun;入口}\\P\\H2.5;\\C1;一层\n"
        f"{extra_entity}"
        "  0\nENDSEC\n  0\nEOF\n"
    )


@unittest.skipUnless(AC_NATIVE, "requires current ac-tools build")
class NativeDxfQaTest(unittest.TestCase):
    """Run DXF QA check and diff via ac-tools with zero ezdxf dependency."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.before = self.root / "样图.dxf"
        self.after = self.root / "改后.dxf"
        self.before.write_text(_synthetic_dxf(), encoding="utf-8")

    def cli(self, status: str, *args):
        p = subprocess.run([sys.executable, str(CLI), *map(str, args)], capture_output=True, text=True)
        self.assertEqual(p.returncode, {"passed": 0, "failed": 1, "pending": 2}[status], p.stdout + p.stderr)
        result = json.loads(p.stdout)
        self.assertEqual(result["status"], status)
        return result

    def write_json(self, name: str, obj: dict) -> Path:
        p = self.root / name
        p.write_text(json.dumps(obj, ensure_ascii=False), encoding="utf-8")
        return p

    def test_native_check_rules_and_dimension_overrides(self):
        rules = {
            "units": 4,
            "checks": [
                {"kind": "count", "type": "LINE", "layer": "墙线", "expected": 1},
                {"kind": "length", "handle": "30", "expected": 3000, "tolerance": 0.1},
                {"kind": "endpoints", "handle": "30", "expected": [[0, 0], [3000, 0, 0]], "tolerance": 0.1},
                {"kind": "closed", "handle": "33", "expected": True},
                {"kind": "radius", "handle": "34", "expected": 3500, "tolerance": 0.1},
                {"kind": "radius", "handle": "35", "expected": 10, "tolerance": 0.1},
                {"kind": "text", "handle": "36", "expected": "±0.000"},
                {"kind": "text", "handle": "37", "expected": "入口\n一层"},
                {"kind": "dimension", "handle": "32", "expected": 3000, "tolerance": 0.1},
            ],
        }
        rules_path = self.write_json("rules.json", rules)
        content = self.before.read_bytes()
        report = self.cli("passed", "check", self.before, "--rules", rules_path)
        self.assertEqual(report["inputs"]["drawing_sha256"], hashlib.sha256(content).hexdigest())

        # Wrong manual dimension text fails
        self.after.write_text(_synthetic_dxf(dim_text="2980"), encoding="utf-8")
        res = self.cli("failed", "check", self.after, "--rules", rules_path)
        self.assertFalse(res["findings"][-1]["manual_text_consistent"])

        # Unsupported dimension text is pending
        self.after.write_text(_synthetic_dxf(dim_text="约 <> mm"), encoding="utf-8")
        self.cli("pending", "check", self.after, "--rules", rules_path)

        # Binary DXF is rejected as pending
        bin_dxf = self.root / "bin.dxf"
        bin_dxf.write_bytes(b"AutoCAD Binary DXF\r\n\x1a\x00")
        self.cli("pending", "check", bin_dxf, "--rules", rules_path)

    def test_native_diff_scope_block_and_lineage(self):
        self.after.write_text(_synthetic_dxf(wall_end_x=3050.0), encoding="utf-8")
        pol = self.write_json("p1.json", {"allow": [{"handle": "30", "operation": "modified"}]})
        res = self.cli("passed", "diff", self.before, self.after, "--policy", pol)
        self.assertEqual([x["handle"] for x in res["findings"]], ["30"])

        # Add + remove + block modification
        added_line = "  0\nLINE\n  5\n99\n330\n1F\n  8\n0\n 10\n0.0\n 20\n100.0\n 30\n0.0\n 11\n100.0\n 21\n100.0\n 31\n0.0\n"
        self.after.write_text(
            _synthetic_dxf(include_other=False, block_end_x=35.0, extra_entity=added_line),
            encoding="utf-8",
        )
        pol2 = self.write_json("p2.json", {"allow": [{"handle": "99", "operation": "added"}]})
        res2 = self.cli("failed", "diff", self.before, self.after, "--policy", pol2)
        unexpected = {(x["handle"], x["operation"]) for x in res2["findings"] if x["status"] == "failed"}
        self.assertEqual(unexpected, {("31", "removed"), ("A0", "modified")})

        # Unrelated GUID is pending
        self.after.write_text(
            _synthetic_dxf(guid="{AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE}"),
            encoding="utf-8",
        )
        res3 = self.cli("pending", "diff", self.before, self.after, "--policy", pol2)
        self.assertEqual(res3["findings"][0]["check"], "lineage")

    def test_native_r2018_audit_matrix_and_structural_errors(self):
        def make_r2018(start_x: str = "0.0") -> str:
            return (
                "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1032\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
                "  0\nSECTION\n  2\nENTITIES\n"
                f"  0\nLINE\n  5\n2F\n  8\n0\n 10\n{start_x}\n 20\n0.0\n 30\n0.0\n 11\n3000.0\n 21\n0.0\n 31\n0.0\n"
                "  0\nENDSEC\n  0\nEOF\n"
            )

        rules_path = self.write_json(
            "r2018_rules.json",
            {
                "units": 4,
                "checks": [
                    {"kind": "length", "handle": "2F", "expected": 3000, "tolerance": 0.1},
                    {"kind": "endpoints", "handle": "2F", "expected": [[0, 0], [3000, 0]], "tolerance": 0.1},
                ],
            },
        )

        # Row 1: complete valid R2018 DXF -> PASS (exit 0)
        valid = self.root / "r2018_valid.dxf"
        valid.write_text(make_r2018("0.0"), encoding="utf-8")
        self.cli("passed", "check", valid, "--rules", rules_path)

        # Row 2: start X corrupted to invalid string -> pending (exit 2) citing handle, code 10, raw value, line number
        bad_x_text = make_r2018("bad_x")
        bad_line_no = bad_x_text.splitlines().index("bad_x") + 1
        bad_x = self.root / "r2018_bad_x.dxf"
        bad_x.write_text(bad_x_text, encoding="utf-8")
        res_bad = self.cli("pending", "check", bad_x, "--rules", rules_path)
        reason = res_bad["findings"][0]["reason"]
        self.assertIn("2F", reason)
        self.assertIn("group code 10", reason)
        self.assertIn("bad_x", reason)
        self.assertIn(f"line {bad_line_no}", reason)

        # Non-finite float (NaN / inf) also rejected as pending
        for nonfinite in ("NaN", "inf", "-inf"):
            p_nf = self.root / f"r2018_{nonfinite}.dxf"
            p_nf.write_text(make_r2018(nonfinite), encoding="utf-8")
            self.cli("pending", "check", p_nf, "--rules", rules_path)

        # Row 3: truncated right after the LINE (missing ENDSEC and EOF) -> pending (exit 2)
        valid_text = make_r2018("0.0")
        trunc_idx = valid_text.rfind("  0\nENDSEC")
        trunc = self.root / "r2018_trunc.dxf"
        trunc.write_text(valid_text[:trunc_idx], encoding="utf-8")
        res_trunc = self.cli("pending", "check", trunc, "--rules", rules_path)
        self.assertIn("ENDSEC", res_trunc["findings"][0]["reason"])
        self.assertIn("line", res_trunc["findings"][0]["reason"])

        # Missing EOF after ENDSEC, unpaired trailing line, unclosed BLOCK, unclosed POLYLINE -> pending (exit 2)
        for name, content in (
            ("missing_eof.dxf", valid_text.replace("  0\nEOF\n", "")),
            ("unpaired.dxf", valid_text.replace("  0\nEOF\n", " 10\n")),
            (
                "unclosed_block.dxf",
                "  0\nSECTION\n  2\nBLOCKS\n  0\nBLOCK\n  5\n21\n  2\nB1\n  0\nENDSEC\n  0\nEOF\n",
            ),
            (
                "unclosed_table.dxf",
                "  0\nSECTION\n  2\nTABLES\n  0\nTABLE\n  2\nLAYER\n  0\nENDSEC\n  0\nEOF\n",
            ),
            (
                "unclosed_polyline.dxf",
                "  0\nSECTION\n  2\nENTITIES\n  0\nPOLYLINE\n  5\n40\n 66\n1\n  0\nVERTEX\n  5\n41\n 10\n0.0\n 20\n0.0\n  0\nENDSEC\n  0\nEOF\n",
            ),
            (
                "unclosed_insert.dxf",
                "  0\nSECTION\n  2\nENTITIES\n  0\nINSERT\n  5\n50\n  2\nB1\n 66\n1\n  0\nATTRIB\n  5\n51\n  1\nA\n  0\nENDSEC\n  0\nEOF\n",
            ),
        ):
            with self.subTest(case=name):
                p = self.root / name
                p.write_text(content, encoding="utf-8")
                self.cli("pending", "check", p, "--rules", rules_path)
                if name in ("unclosed_block.dxf", "unclosed_table.dxf", "unclosed_insert.dxf"):
                    with patch.dict(os.environ, AC_TOOLS_DISABLE="1"):
                        self.cli("pending", "check", p, "--rules", rules_path)

    def test_mtext_escape_parity_and_lowercase_acadver_gb18030(self):
        doc = ezdxf.new("R2018", units=4)
        msp = doc.modelspace()
        m1 = msp.add_mtext(r"Col\NBreak\~NBSP\XBelow")
        m2 = msp.add_mtext(r"Unknown \Zfoo; bar")
        m3 = msp.add_mtext(r"\M+5C7BD\H2.5;3000")
        dxf = self.root / "mtext_parity.dxf"
        doc.saveas(dxf)
        rules = self.root / "mtext_rules.json"
        rules.write_text(json.dumps({
            "units": 4,
            "checks": [
                {"kind": "text", "handle": m1.dxf.handle, "expected": "Col\nBreak NBSPBelow"},
                {"kind": "text", "handle": m2.dxf.handle, "expected": r"Unknown \Zfoo; bar"},
                {"kind": "text", "handle": m3.dxf.handle, "expected": r"\M+5C7BD3000"},
            ],
        }), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", dxf, "--rules", rules)

        # Lowercase $ACADVER = ac1015 with ANSI_936 GB18030 text must decode properly.
        gb_dxf = self.root / "gb_lower.dxf"
        raw = (
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nac1015\n"
            "  9\n$DWGCODEPAGE\n  3\nANSI_936\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n  0\nTEXT\n  5\nAA\n  8\n墙线\n"
            " 10\n0.0\n 20\n0.0\n 40\n100.0\n  1\n一层平面\n  0\nENDSEC\n  0\nEOF\n"
        ).encode("gb18030")
        gb_dxf.write_bytes(raw)
        gb_rules = self.root / "gb_rules.json"
        gb_rules.write_text(json.dumps({
            "units": 4,
            "checks": [{"kind": "text", "handle": "AA", "expected": "一层平面"}],
        }), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", gb_dxf, "--rules", gb_rules)

        # R14 plain_mtext parity (trailing \P, tabs/^I, semicolon-less \C/\H, ^M control char)
        doc2 = ezdxf.new("R2018", units=4)
        msp2 = doc2.modelspace()
        m_trail = msp2.add_mtext(r"Line1\P")
        m_tab = msp2.add_mtext("A\tB")
        m_caret_tab = msp2.add_mtext(r"A^IB")
        m_nosemi = msp2.add_mtext(r"{\C1Red} and {\H2xBig}")
        m_ctrl = msp2.add_mtext(r"Caret ^J ^I ^M ^  end^")
        dxf2 = self.root / "mtext_r14.dxf"
        doc2.saveas(dxf2)
        rules2 = self.root / "mtext_r14_rules.json"
        rules2.write_text(json.dumps({
            "units": 4,
            "checks": [
                {"kind": "text", "handle": m_trail.dxf.handle, "expected": "Line1"},
                {"kind": "text", "handle": m_tab.dxf.handle, "expected": "A    B"},
                {"kind": "text", "handle": m_caret_tab.dxf.handle, "expected": "A    B"},
                {"kind": "text", "handle": m_nosemi.dxf.handle, "expected": "Red and Big"},
                {"kind": "text", "handle": m_ctrl.dxf.handle, "expected": "Caret \n        ^ end^"},
            ],
        }), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", dxf2, "--rules", rules2)

        # Stray ENDBLK/ENDTAB/outside-section/tables/blocks/entities records rejected in Rust & Python.
        for label, bad_text in (
            ("stray_endblk.dxf", "  0\nSECTION\n  2\nBLOCKS\n  0\nENDBLK\n  0\nENDSEC\n  0\nEOF\n"),
            ("stray_endtab.dxf", "  0\nSECTION\n  2\nTABLES\n  0\nENDTAB\n  0\nENDSEC\n  0\nEOF\n"),
            ("outside_section.dxf", "  0\nLINE\n  5\n10\n  0\nEOF\n"),
            ("stray_tag_outside.dxf", "  0\nSECTION\n  2\nHEADER\n  0\nENDSEC\n  8\nJUNK\n  0\nEOF\n"),
            ("stray_in_blocks.dxf", "  0\nSECTION\n  2\nBLOCKS\n  0\nLINE\n  5\n22\n  0\nENDSEC\n  0\nEOF\n"),
            ("stray_in_tables.dxf", "  0\nSECTION\n  2\nTABLES\n  0\nLAYER\n  2\n0\n  0\nENDSEC\n  0\nEOF\n"),
            ("stray_in_entities.dxf", "  0\nSECTION\n  2\nENTITIES\n  0\nENDBLK\n  0\nENDSEC\n  0\nEOF\n"),
        ):
            bad_p = self.root / label
            bad_p.write_text(bad_text, encoding="utf-8")
            for disable in ("0", "1"):
                with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                    self.cli("pending", "check", bad_p, "--rules", gb_rules)

        # Duplicate JSON keys in --rules and --policy must be rejected (pending, exit 2).
        dup_rules = self.root / "dup_rules.json"
        dup_rules.write_text('{"units": 4, "units": 6, "checks": [{"kind": "text", "handle": "AA", "expected": "一层平面"}]}', encoding="utf-8")
        dup_policy = self.root / "dup_policy.json"
        dup_policy.write_text('{"allow": [], "allow": [{"handle": "AA", "operation": "modified"}]}', encoding="utf-8")
        huge_rules = self.root / "huge_units.json"
        huge_rules.write_text('{"units": 999999999999999999999999, "checks": [{"kind": "text", "handle": "AA", "expected": "一层平面"}]}', encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("pending", "check", gb_dxf, "--rules", dup_rules)
                self.cli("pending", "diff", gb_dxf, gb_dxf, "--policy", dup_policy)
                self.cli("pending", "check", gb_dxf, "--rules", huge_rules)

        # Explicit $DWGCODEPAGE=GB18030 and lowercase $dwgcodepage decode in both Rust & Python.
        gb18030_dxf = self.root / "gb18030_cp.dxf"
        gb18030_dxf.write_bytes(raw.replace(b"ANSI_936", b"GB18030"))
        lower_cp_dxf = self.root / "lower_cp.dxf"
        lower_cp_dxf.write_bytes(raw.replace(b"$DWGCODEPAGE", b"$dwgcodepage"))
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", gb18030_dxf, "--rules", gb_rules)
                self.cli("passed", "check", lower_cp_dxf, "--rules", gb_rules)

        # R16: i64 integer tag bounds in DXF AND overflow-safe 1e200 dist3d parity across Rust & Python.
        big_int_dxf = self.root / "big_int_tag.dxf"
        big_int_dxf.write_text(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n30\n  8\n0\n 62\n99999999999999999999\n"
            " 10\n0\n 20\n0\n 11\n10\n 21\n0\n  0\nENDSEC\n  0\nEOF\n",
            encoding="utf-8",
        )
        big_line_dxf = self.root / "big_dist.dxf"
        big_line_dxf.write_text(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n30\n  8\n0\n"
            " 10\n0\n 20\n0\n 11\n1e200\n 21\n0\n  0\nENDSEC\n  0\nEOF\n",
            encoding="utf-8",
        )
        big_line_rules = self.root / "big_dist_rules.json"
        big_line_rules.write_text(json.dumps({
            "units": 4,
            "checks": [{"kind": "endpoints", "handle": "30", "expected": [[0, 0], [0, 0]], "tolerance": 1e201}],
        }), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("pending", "check", big_int_dxf, "--rules", big_line_rules)
                self.cli("passed", "check", big_line_dxf, "--rules", big_line_rules)

        # R17: stray non-numeric tags in HEADER/TABLES/BLOCKS/ENTITIES/OBJECTS rejected in Rust & Python,
        # 1e200 length/dimension & 1e200/0 extrusion never raise ZeroDivisionError, lowercase HEADER & i64 flags match.
        base_r2013 = (
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nTABLES\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nBLOCKS\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n30\n  8\n0\n 10\n0\n 20\n0\n 11\n10\n 21\n0\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nOBJECTS\n  0\nENDSEC\n  0\nEOF\n"
        )
        cnt_rules = self.root / "cnt1.json"
        cnt_rules.write_text(json.dumps({"units": 4, "checks": [{"kind": "count", "type": "LINE", "layer": "0", "expected": 1}]}), encoding="utf-8")
        for sec in ("HEADER", "TABLES", "BLOCKS", "ENTITIES", "OBJECTS"):
            bad_s = self.root / f"stray_{sec}.dxf"
            bad_s.write_text(base_r2013.replace(f"  2\n{sec}\n", f"  2\n{sec}\n  8\nJUNK\n", 1), encoding="utf-8")
            for disable in ("0", "1"):
                with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                    self.cli("pending", "check", bad_s, "--rules", cnt_rules)

        # Lowercase 2\nheader + $insunits + i64 flag 70=3000000001 + 1e200 length/dimension/extrusion parity
        parity_dxf = self.root / "r17_parity.dxf"
        parity_dxf.write_text(
            "  0\nSECTION\n  2\nheader\n  9\n$acadver\n  1\nAC1027\n  9\n$insunits\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n"
            "  0\nLINE\n  5\n30\n  8\n0\n 10\n0\n 20\n0\n 11\n1e200\n 21\n0\n"
            "  0\nLWPOLYLINE\n  5\n31\n100\nAcDbEntity\n  8\n0\n100\nAcDbPolyline\n 90\n3\n 70\n3000000001\n 10\n0\n 20\n0\n 10\n10\n 20\n0\n 10\n10\n 20\n10\n"
            "  0\nDIMENSION\n  5\n35\n100\nAcDbEntity\n  8\n0\n100\nAcDbDimension\n 70\n32\n100\nAcDbAlignedDimension\n 13\n0\n 23\n0\n 33\n0\n 14\n1e200\n 24\n0\n 34\n0\n 50\n0\n 210\n0\n 220\n0\n 230\n1e200\n"
            "  0\nDIMENSION\n  5\n36\n100\nAcDbEntity\n  8\n0\n100\nAcDbDimension\n 70\n32\n100\nAcDbAlignedDimension\n 13\n0\n 23\n0\n 33\n0\n 14\n3000\n 24\n0\n 34\n0\n 50\n0\n 210\n0\n 220\n0\n 230\n0\n"
            "  0\nENDSEC\n  0\nEOF\n",
            encoding="utf-8",
        )
        parity_rules = self.root / "r17_parity.json"
        parity_rules.write_text(json.dumps({
            "units": 4,
            "checks": [
                {"kind": "length", "handle": "30", "expected": 1e200, "tolerance": 1e195},
                {"kind": "closed", "handle": "31", "expected": True},
                {"kind": "dimension", "handle": "35", "expected": 1e200, "tolerance": 1e195},
                {"kind": "dimension", "handle": "36", "expected": 3000.0, "tolerance": 1.0},
            ],
        }), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", parity_dxf, "--rules", parity_rules)

        # R18 (C2): R2018 UTF-8 (no BOM) with lowercase 2\nheader/$acadver AND CLASSES before HEADER
        # must decode as utf-8 in BOTH Rust and Python.
        utf8_cls_dxf = self.root / "r18_utf8_classes_first.dxf"
        utf8_cls_dxf.write_bytes(
            (
                "  0\nSECTION\n  2\nCLASSES\n  0\nENDSEC\n"
                "  0\nSECTION\n  2\nheader\n  9\n$acadver\n  1\nac1032\n  9\n$insunits\n 70\n4\n  0\nENDSEC\n"
                "  0\nSECTION\n  2\nENTITIES\n"
                "  0\nTEXT\n  5\nAA\n  8\n墙线\n 10\n0.0\n 20\n0.0\n 40\n100.0\n  1\n一层平面\n"
                "  0\nENDSEC\n  0\nEOF\n"
            ).encode("utf-8")
        )
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", utf8_cls_dxf, "--rules", gb_rules)

        # R19 (C4 P1 & C9 P2): untrimmed 102 braces must not leak/false-pass, INSERT 66=1 in 102 accepted,
        # 67=2 routed to PaperSpace, and lowercase 2\nentities + ansi_1251 parity across Rust & Python.
        app_leak = self.root / "r19_102_untrimmed.dxf"
        app_leak.write_text(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1032\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n"
            "  0\nLINE\n  5\n30\n102\n {APP\n  8\nWALLS\n 10\n0.0\n 20\n0.0\n 11\n3000.0\n 21\n0.0\n102\n}\n"
            "  8\nWRONG\n 10\n0.0\n 20\n0.0\n 11\n9999.0\n 21\n0.0\n"
            "  0\nINSERT\n  5\n31\n  8\n0\n  2\nB1\n102\n{APP\n 66\n1\n102\n}\n 10\n0\n 20\n0\n"
            "  0\nLINE\n  5\n32\n  8\nWALLS\n 67\n2\n 10\n0\n 20\n0\n 11\n100\n 21\n0\n"
            "  0\nENDSEC\n  0\nEOF\n",
            encoding="utf-8",
        )
        r19_rules = self.root / "r19_rules.json"
        r19_rules.write_text(json.dumps({
            "units": 4,
            "checks": [
                {"kind": "count", "type": "LINE", "layer": "WALLS", "expected": 0},
                {"kind": "length", "handle": "30", "expected": 9999.0, "tolerance": 0.1},
            ],
        }), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", app_leak, "--rules", r19_rules)

        cp1251_dxf = self.root / "r19_lower_ent_1251.dxf"
        cp1251_dxf.write_bytes(
            (
                "  0\nSECTION\n  2\nheader\n  9\n$acadver\n  1\nac1015\n  9\n$dwgcodepage\n  3\nansi_1251\n  9\n$insunits\n 70\n4\n  0\nENDSEC\n"
                "  0\nSECTION\n  2\nentities\n"
                "  0\nTEXT\n  5\nAA\n  8\n0\n 10\n0\n 20\n0\n 40\n10\n  1\nПривет\n"
                "  0\nENDSEC\n  0\nEOF\n"
            ).encode("cp1251")
        )
        r19_1251 = self.root / "r19_1251.json"
        r19_1251.write_text(json.dumps({"units": 4, "checks": [{"kind": "text", "handle": "AA", "expected": "Привет"}]}), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", cp1251_dxf, "--rules", r19_1251)

        # R20 (C5 P2): ANSI_874 (Thai cp874) parity across Rust & Python.
        cp874_dxf = self.root / "r20_thai_874.dxf"
        cp874_dxf.write_bytes(
            (
                "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1015\n  9\n$DWGCODEPAGE\n  3\nANSI_874\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
                "  0\nSECTION\n  2\nENTITIES\n"
                "  0\nTEXT\n  5\nA8\n  8\n0\n 10\n0\n 20\n0\n 40\n10\n  1\nสวัสดี\n"
                "  0\nENDSEC\n  0\nEOF\n"
            ).encode("cp874")
        )
        r20_874 = self.root / "r20_874.json"
        r20_874.write_text(json.dumps({"units": 4, "checks": [{"kind": "text", "handle": "A8", "expected": "สวัสดี"}]}), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", cp874_dxf, "--rules", r20_874)

        # R21 (C9b): TIS_620 alias matches ANSI_874 in BOTH Rust and Python.
        tis_dxf = self.root / "r21_tis_620.dxf"
        tis_dxf.write_bytes(cp874_dxf.read_bytes().replace(b"ANSI_874", b"TIS_620"))
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", tis_dxf, "--rules", r20_874)

        # R21 (C2 P1): ezdxf.new() -> readfile() -> edit ONLY LINE -> saveas() must NOT falsely flag
        # untouched POLYLINE or attributed INSERT due to ezdxf 330 owner handle normalization.
        v1 = self.root / "r21_poly_ins_v1.dxf"
        v2 = self.root / "r21_poly_ins_v2.dxf"
        doc1 = ezdxf.new("R2018")
        msp1 = doc1.modelspace()
        ln = msp1.add_line((0, 0), (1000, 0))
        ln_handle = ln.dxf.handle
        msp1.add_polyline2d([(0, 100), (500, 100), (500, 500)])
        blk = doc1.blocks.new("TAGBLK")
        blk.add_attdef("ID", (0, 0))
        ins = msp1.add_blockref("TAGBLK", (200, 200))
        ins.add_auto_attribs({"ID": "D01"})
        doc1.saveas(v1)
        doc2 = ezdxf.readfile(v1)
        doc2.entitydb[ln_handle].dxf.end = (2000, 0, 0)
        doc2.saveas(v2)
        pol = self.root / "r21_pol.json"
        pol.write_text(json.dumps({"allow": [{"handle": ln_handle, "operation": "modified"}]}), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "diff", v1, v2, "--policy", pol)

        # R22 (C7 P2): Korean CP949 parity across KS_C_5601 and EUC_KR in both Rust & Python.
        r22_kr_rules = self.root / "r22_kr.json"
        r22_kr_rules.write_text(json.dumps({"units": 4, "checks": [{"kind": "text", "handle": "A9", "expected": "한글"}]}), encoding="utf-8")
        for cp_name in ("KS_C_5601", "EUC_KR"):
            kr_dxf = self.root / f"r22_{cp_name}.dxf"
            kr_dxf.write_bytes(
                (
                    f"  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1015\n  9\n$DWGCODEPAGE\n  3\n{cp_name}\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
                    "  0\nSECTION\n  2\nENTITIES\n"
                    "  0\nTEXT\n  5\nA9\n  8\n0\n 10\n0\n 20\n0\n 40\n10\n  1\n한글\n"
                    "  0\nENDSEC\n  0\nEOF\n"
                ).encode("cp949")
            )
            for disable in ("0", "1"):
                with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                    self.cli("passed", "check", kr_dxf, "--rules", r22_kr_rules)

        # R23 (C5 P2): Unicode full case-folding parity (`Straße` vs `STRASSE`) in Rust & Python.
        ss_dxf = self.root / "r23_sharp_s.dxf"
        doc_ss = ezdxf.new("R2018")
        doc_ss.units = 4
        doc_ss.layers.add("Straße")
        doc_ss.modelspace().add_line((0, 0), (100, 0), dxfattribs={"layer": "Straße"})
        doc_ss.saveas(ss_dxf)
        ss_rules = self.root / "r23_sharp_s.json"
        ss_rules.write_text(json.dumps({"units": 4, "checks": [{"kind": "count", "type": "LINE", "layer": "STRASSE", "expected": 1}]}), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "check", ss_dxf, "--rules", ss_rules)

        # R24 (C3 & C4 P2): lone surrogate \U+D800 produces valid JSON (no UnicodeEncodeError) & undefined custom DIMSTYLE is pending in BOTH modes.
        sur_dxf = self.root / "r24_surrogate_and_dimstyle.dxf"
        sur_dxf.write_text(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n"
            "  0\nTEXT\n  5\n100\n  8\n0\n 10\n0\n 20\n0\n 40\n10\n  1\nX\\U+D800Y\n"
            "  0\nDIMENSION\n  5\n201\n  8\n0\n  3\nCUSTOM_MISSING\n 70\n0\n  1\n3000\n 13\n0\n 23\n0\n 33\n0\n 14\n3000\n 24\n0\n 34\n0\n"
            "  0\nENDSEC\n  0\nEOF\n",
            encoding="utf-8",
        )
        sur_rules = self.root / "r24_sur_rules.json"
        sur_rules.write_text(json.dumps({"units": 4, "checks": [{"kind": "text", "handle": "100", "expected": "__NO_MATCH__"}]}), encoding="utf-8")
        dim_rules = self.root / "r24_dim_rules.json"
        dim_rules.write_text(json.dumps({"units": 4, "checks": [{"kind": "dimension", "handle": "201", "expected": 3000, "tolerance": 0.1}]}), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                res_sur = self.cli("failed", "check", sur_dxf, "--rules", sur_rules)
                self.assertEqual(res_sur["findings"][0]["actual"], "X\\U+D800Y", (disable, res_sur))
                self.cli("pending", "check", sur_dxf, "--rules", dim_rules)

        # R25 (C2 & C3 P2): explicit empty DIMSTYLE (`3\n\n`) and lone surrogate in rules.json are BOTH pending (rc=2) with valid JSON.
        empty_ds_dxf = self.root / "r25_empty_dimstyle.dxf"
        empty_ds_dxf.write_text(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nTABLES\n  0\nTABLE\n  2\nDIMSTYLE\n"
            "  0\nDIMSTYLE\n  2\nSTANDARD\n144\n2.0\n170\n0\n277\n2\n  0\nENDTAB\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n"
            "  0\nDIMENSION\n  5\n201\n  8\n0\n  3\n\n 70\n0\n  1\n3000\n 13\n0\n 23\n0\n 33\n0\n 14\n3000\n 24\n0\n 34\n0\n"
            "  0\nENDSEC\n  0\nEOF\n",
            encoding="utf-8",
        )
        sur_json_rules = self.root / "r25_sur_json_rules.json"
        sur_json_rules.write_bytes(b'{"units": 4, "checks": [{"kind": "text", "handle": "100", "expected": "\\ud800"}]}')
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("pending", "check", empty_ds_dxf, "--rules", dim_rules)
                self.cli("pending", "check", sur_dxf, "--rules", sur_json_rules)

        # R26 (C1 & C2 P1):
        # 1. Deeply nested JSON rules (depth 997) must return valid JSON pending (rc=2), never RecursionError rc=1.
        deep_rules = self.root / "r26_deep_rules.json"
        deep_rules.write_bytes(b'{"units": 4, "checks": ' + b"[" * 997 + b"1" + b"]" * 997 + b"}")
        # 2. Lowercase hex handle (`5\n2f`) must pass handle-targeted checks in BOTH Rust & Python.
        lc_dxf = self.root / "r26_lowercase_handle.dxf"
        lc_dxf.write_text(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n"
            "  0\nLINE\n  5\n2f\n100\nAcDbEntity\n  8\n0\n100\nAcDbLine\n 10\n0\n 20\n0\n 11\n1000\n 21\n0\n"
            "  0\nENDSEC\n  0\nEOF\n",
            encoding="utf-8",
        )
        lc_rules = self.root / "r26_lc_rules.json"
        lc_rules.write_text(json.dumps({"units": 4, "checks": [{"kind": "length", "handle": "2f", "expected": 1000, "tolerance": 0.1}]}), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("pending", "check", lc_dxf, "--rules", deep_rules)
                self.cli("passed", "check", lc_dxf, "--rules", lc_rules)

        # R27 (CAD-5 P2): Handle parity: DXF null handle `5\n0\n` is pending (rc=2) in BOTH Rust & Python;
        # whitespace-padded handle `5\n 3c \n` passes check & diff in BOTH Rust & Python.
        null_h_dxf = self.root / "r27_null_handle.dxf"
        null_h_dxf.write_text(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n"
            "  0\nLINE\n  5\n0\n100\nAcDbEntity\n  8\n0\n100\nAcDbLine\n 10\n0\n 20\n0\n 11\n3000\n 21\n0\n"
            "  0\nENDSEC\n  0\nEOF\n",
            encoding="utf-8",
        )
        null_h_rules = self.root / "r27_null_rules.json"
        null_h_rules.write_text(json.dumps({"units": 4, "checks": [{"kind": "length", "handle": "0", "expected": 3000, "tolerance": 0.1}]}), encoding="utf-8")
        pad_h_dxf = self.root / "r27_pad_handle.dxf"
        pad_h_dxf.write_text(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n4\n"
            "  9\n$FINGERPRINTGUID\n  2\n{11111111-1111-1111-1111-111111111111}\n  0\nENDSEC\n"
            "  0\nSECTION\n  2\nENTITIES\n"
            "  0\nLINE\n  5\n 3c \n100\nAcDbEntity\n  8\n0\n100\nAcDbLine\n 10\n0\n 20\n0\n 11\n5000\n 21\n0\n"
            "  0\nENDSEC\n  0\nEOF\n",
            encoding="utf-8",
        )
        pad_h_rules = self.root / "r27_pad_rules.json"
        pad_h_rules.write_text(json.dumps({"units": 4, "checks": [{"kind": "length", "handle": "3C", "expected": 5000, "tolerance": 0.1}]}), encoding="utf-8")
        empty_pol = self.root / "r27_empty_pol.json"
        empty_pol.write_text(json.dumps({"allow": []}), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("pending", "check", null_h_dxf, "--rules", null_h_rules)
                self.cli("passed", "check", pad_h_dxf, "--rules", pad_h_rules)
                self.cli("passed", "diff", pad_h_dxf, pad_h_dxf, "--policy", empty_pol)

        # R28 (CAD-3 & CAD-4 P2): Full Rust/Python handle validation & diff normalization parity.
        r28_hdr = (
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n4\n"
            "  9\n$FINGERPRINTGUID\n  2\n{11111111-1111-1111-1111-111111111111}\n  0\nENDSEC\n"
        )
        r28_cnt = self.root / "r28_cnt.json"
        r28_cnt.write_text(json.dumps({"units": 4, "checks": [{"kind": "count", "type": "LINE", "layer": "0", "expected": 1}]}), encoding="utf-8")
        r28_3c = self.root / "r28_3c.json"
        r28_3c.write_text(json.dumps({"units": 4, "checks": [{"kind": "length", "handle": "3C", "expected": 3000, "tolerance": 0.1}]}), encoding="utf-8")
        for tag, body, rpath in (
            ("pad0", "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n 0 \n100\nAcDbEntity\n  8\n0\n100\nAcDbLine\n 10\n0\n 20\n0\n 11\n3000\n 21\n0\n  0\nENDSEC\n  0\nEOF\n", null_h_rules),
            ("000", "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n000\n100\nAcDbEntity\n  8\n0\n100\nAcDbLine\n 10\n0\n 20\n0\n 11\n3000\n 21\n0\n  0\nENDSEC\n  0\nEOF\n", r28_cnt),
            ("vtx0", "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n3C\n  8\n0\n 10\n0\n 20\n0\n 11\n3000\n 21\n0\n  0\nPOLYLINE\n  5\n40\n  8\n0\n 66\n1\n  0\nVERTEX\n  5\n0\n  8\n0\n 10\n0\n 20\n0\n  0\nSEQEND\n  5\n42\n  0\nENDSEC\n  0\nEOF\n", r28_3c),
            ("lay0", "  0\nSECTION\n  2\nTABLES\n  0\nTABLE\n  2\nLAYER\n  0\nLAYER\n  5\n0\n  2\n0\n 70\n0\n 62\n7\n  6\nContinuous\n  0\nENDTAB\n  0\nENDSEC\n  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n3C\n  8\n0\n 10\n0\n 20\n0\n 11\n3000\n 21\n0\n  0\nENDSEC\n  0\nEOF\n", r28_3c),
            ("xyz", "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\nXYZ\n100\nAcDbEntity\n  8\n0\n100\nAcDbLine\n 10\n0\n 20\n0\n 11\n3000\n 21\n0\n  0\nENDSEC\n  0\nEOF\n", r28_cnt),
        ):
            fp = self.root / f"r28_{tag}.dxf"
            fp.write_text(r28_hdr + body, encoding="utf-8")
            for disable in ("0", "1"):
                with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                    self.cli("pending", "check", fp, "--rules", rpath)

        d_lc = self.root / "r28_diff_lc.dxf"
        d_uc = self.root / "r28_diff_uc.dxf"
        d_sp = self.root / "r28_diff_sp.dxf"
        d_nh = self.root / "r28_diff_nh.dxf"
        d_lc.write_text(r28_hdr + "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n3c\n100\nAcDbEntity\n  8\n0\n100\nAcDbLine\n 10\n0\n 20\n0\n 11\n3000\n 21\n0\n  0\nENDSEC\n  0\nEOF\n", encoding="utf-8")
        d_uc.write_text(r28_hdr + "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n3C\n100\nAcDbEntity\n  8\n0\n100\nAcDbLine\n 10\n0\n 20\n0\n 11\n3000\n 21\n0\n  0\nENDSEC\n  0\nEOF\n", encoding="utf-8")
        d_sp.write_text(r28_hdr + "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n 3C \n100\nAcDbEntity\n  8\n0\n100\nAcDbLine\n 10\n0\n 20\n0\n 11\n3000\n 21\n0\n  0\nENDSEC\n  0\nEOF\n", encoding="utf-8")
        d_nh.write_text(r28_hdr + "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n100\nAcDbEntity\n  8\n0\n100\nAcDbLine\n 10\n0\n 20\n0\n 11\n3000\n 21\n0\n  0\nENDSEC\n  0\nEOF\n", encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("passed", "diff", d_lc, d_uc, "--policy", empty_pol)
                self.cli("passed", "diff", d_sp, d_uc, "--policy", empty_pol)
                self.cli("pending", "diff", d_nh, d_nh, "--policy", empty_pol)

        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli("pending", "check", f"{gb_dxf}/", "--rules", gb_rules)
                self.cli("pending", "check", f"{gb_dxf}/.", "--rules", gb_rules)

        bad_env = dict(os.environ, AC_TOOLS_BIN=str(self.root / "no_such_ac_tools"), AC_TOOLS_DISABLE="0")
        proc = subprocess.run(
            [sys.executable, str(CLI), "check", str(gb_dxf), "--rules", str(gb_rules)],
            env=bad_env, capture_output=True, text=True,
        )
        self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
        self.assertIn("AC_TOOLS_BIN", proc.stderr + proc.stdout)


if __name__ == "__main__":
    unittest.main()
