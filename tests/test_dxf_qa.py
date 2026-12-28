"""CLI regression tests using synthetic drawings; no AutoCAD required."""
from __future__ import annotations

import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

try:
    import ezdxf
except ImportError:
    ezdxf = None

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

    def test_rule_pass_and_inputs_unchanged(self):
        content = self.before.read_bytes()
        report = self.cli("passed", "check", self.before, "--rules", self.rules_file())
        self.assertEqual(report["inputs"]["drawing_sha256"], hashlib.sha256(content).hexdigest())
        self.assertEqual(self.before.read_bytes(), content)

    def rules_file(self):
        p = self.root / "rules.json"
        p.write_text(json.dumps(self.rules, ensure_ascii=False), encoding="utf-8")
        return p

    def test_dimension_override_catches_wrong_display(self):
        self.doc.entitydb[self.dim].dxf.text = "2980"
        self.doc.saveas(self.after)
        result = self.cli("failed", "check", self.after, "--rules", self.rules_file())
        self.assertFalse(result["findings"][-1]["manual_text_consistent"])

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


if __name__ == "__main__":
    unittest.main()
