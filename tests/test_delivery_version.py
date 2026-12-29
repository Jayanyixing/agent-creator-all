"""Exercise delivery records through their installed CLI with no CAD dependencies."""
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

from rust_checks import AC_MODES, bind_ac_tools

setUpModule = bind_ac_tools

CLI = Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/scripts/delivery_version.py"
sys.path.insert(0, str(CLI.parent))
import delivery_version


class DeliveryVersionTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.folder = self.root / "项目 A"
        self.folder.mkdir()
        self.dwg = self.folder / "平面.dwg"
        self.pdf = self.folder / "平面.pdf"
        self.dwg.write_bytes(b"DWG test bytes")
        self.pdf.write_bytes(b"PDF test bytes")
        self.receipt = self.folder / "复核.json"

    def cli(self, expected, *args):
        result = subprocess.run([sys.executable, str(CLI), *map(str, args)], cwd=self.root,
                                capture_output=True, text=True, timeout=8)
        self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
        return json.loads(result.stdout)

    def record(self):
        return self.cli(0, "record", self.receipt, "--review", self.dwg, "布局 A-01",
                        "--review", self.pdf, "第 2 页，轴网")

    def test_scopes_hashes_relocation_and_changed_files(self):
        self.record()
        saved = json.loads(self.receipt.read_bytes())["files"]
        self.assertEqual(saved[self.pdf.name], {"scope": "第 2 页，轴网",
                                               "sha256": hashlib.sha256(self.pdf.read_bytes()).hexdigest()})
        moved = self.folder.rename(self.root / "moved")
        receipt = moved / self.receipt.name
        self.assertEqual(self.cli(0, "verify", receipt)["status"], "matched")
        (moved / self.pdf.name).write_bytes(b"replotted")
        (moved / self.dwg.name).unlink()
        results = self.cli(1, "verify", receipt)["files"]
        self.assertEqual({r["file"]: r["status"] for r in results},
                         {self.dwg.name: "missing", self.pdf.name: "changed"})
        self.assertEqual(results[1]["scope"], "第 2 页，轴网")

    def test_failure_preserves_existing_receipt_and_inputs(self):
        self.cli(2, "record", self.receipt, "--review", self.pdf, "页 1", "--review", "missing", "布局")
        self.assertFalse(self.receipt.exists())
        self.record()
        original = self.receipt.read_bytes()
        self.cli(2, "record", self.receipt, "--review", self.dwg, "布局 B")
        self.assertEqual(self.receipt.read_bytes(), original)
        self.cli(2, "record", self.pdf, "--review", self.pdf, "页 1")
        self.assertEqual(self.pdf.read_bytes(), b"PDF test bytes")

    def test_duplicate_record_keys_cannot_hide_an_earlier_entry(self):
        self.record()
        raw = self.receipt.read_text()
        # Each variant would match if the parser silently kept the last value.
        for key, previous in (("files", "{}"), (self.pdf.name, "{}"),
                              ("scope", '"wrong"'), ("sha256", '"bad"')):
            marker = json.dumps(key, ensure_ascii=False) + ":"
            self.assertIn(marker, raw)
            first_key = json.dumps(key, ensure_ascii=True)
            self.receipt.write_text(raw.replace(marker, f"{first_key}:{previous},{marker}", 1))
            for disabled in AC_MODES:
                with self.subTest(key=key, disabled=disabled), patch.dict(os.environ, AC_TOOLS_DISABLE=disabled):
                    result = self.cli(2, "verify", self.receipt)
                    self.assertEqual(result["status"], "pending")
                    self.assertIn("Duplicate", result["reason"])

    def test_invalid_record_cannot_match(self):
        for value in [{}, {"schema_version": 1, "files": {}},
                      {"schema_version": 1, "files": {"x.pdf": {"sha256": "bad", "scope": "图纸"}}}]:
            self.receipt.write_text(json.dumps(value))
            self.assertEqual(self.cli(2, "verify", self.receipt)["status"], "pending")

    @unittest.skipUnless(hasattr(os, "mkfifo"), "requires FIFO support")
    def test_receipt_fifo_and_its_alias_are_rejected_before_read(self):
        os.mkfifo(self.receipt)
        link = self.folder / "别名"
        link.symlink_to(self.receipt)
        for path in (self.receipt, link):
            self.assertEqual(self.cli(2, "verify", path)["status"], "pending")

    def test_duplicate_file_identity_rejected_when_recording_and_verifying(self):
        hard_link = self.folder / "重复.pdf"
        os.link(self.pdf, hard_link)
        self.cli(2, "record", self.receipt, "--review", self.pdf, "原件", "--review", hard_link, "别名")
        self.assertFalse(self.receipt.exists())
        self.record()
        doc = json.loads(self.receipt.read_text())
        doc["files"][hard_link.name] = doc["files"][self.pdf.name]
        self.receipt.write_text(json.dumps(doc))
        self.assertEqual(self.cli(2, "verify", self.receipt)["status"], "pending")

    def test_directory_alias_preserves_relative_names_after_move(self):
        alias = self.root / "目录别名"
        alias.symlink_to(self.folder, target_is_directory=True)
        rec = self.cli(0, "record", alias / self.receipt.name, "--review", self.pdf, "图纸")
        self.assertEqual(list(rec["files"]), [self.pdf.name])
        moved = self.folder.rename(self.root / "新目录")
        self.assertEqual(self.cli(0, "verify", moved / self.receipt.name)["status"], "matched")

    def test_directory_link_switch_and_dangling_ancestor(self):
        for disabled in AC_MODES:
            with self.subTest(disabled=disabled), patch.dict(os.environ, AC_TOOLS_DISABLE=disabled):
                project = self.root / ("工程" + disabled)
                first, second = project / "初版", project / "修订"
                first.mkdir(parents=True)
                second.mkdir()
                (first / "plan.pdf").write_bytes(b"first")
                (second / "plan.pdf").write_bytes(b"second")
                link = project / "交付"
                link.symlink_to(first.name, target_is_directory=True)
                receipt = project / "版本.json"
                rec = self.cli(0, "record", receipt, "--review", link / "plan.pdf", "图纸")
                self.assertEqual(list(rec["files"]), ["交付/plan.pdf"])
                self.cli(0, "verify", receipt, "--root", project)
                link.unlink()
                link.symlink_to(second.name, target_is_directory=True)
                changed = self.cli(1, "verify", receipt, "--root", project)
                self.assertEqual(changed["files"][0]["status"], "changed")
                link.unlink()
                link.symlink_to("中转", target_is_directory=True)
                bridge = project / "中转"
                bridge.symlink_to("缺少", target_is_directory=True)
                missing = self.cli(1, "verify", receipt, "--root", project)
                self.assertEqual(missing["files"][0]["status"], "missing")
                bridge.unlink()
                bridge.symlink_to("../外部/缺少", target_is_directory=True)
                denied = self.cli(2, "verify", receipt, "--root", project)
                self.assertIn("outside root", denied["reason"])

    @unittest.skipUnless(Path("/tmp").is_symlink(), "requires /tmp directory alias")
    def test_mixed_tmp_paths_survive_relocation(self):
        for disabled in AC_MODES:
            with self.subTest(disabled=disabled), patch.dict(os.environ, AC_TOOLS_DISABLE=disabled), \
                    tempfile.TemporaryDirectory(dir="/tmp") as folder:
                source = Path(folder) / "项目"
                source.mkdir()
                file = source / "plan.pdf"
                file.write_bytes(b"first")
                rec = self.cli(0, "record", source.resolve() / "版本.json", "--review", file, "图纸")
                self.assertEqual(list(rec["files"]), ["plan.pdf"])
                moved = source.rename(source.parent / "迁移")
                self.cli(0, "verify", moved / "版本.json", "--root", moved)

    def test_verify_root_permits_sibling_paths_but_checks_resolved_targets(self):
        logs = self.root / "记录"
        logs.mkdir()
        receipt = logs / "版本.json"
        self.cli(0, "record", receipt, "--review", self.pdf, "图纸")
        self.assertEqual(self.cli(0, "verify", receipt, "--root", self.folder)["status"], "matched")
        self.assertEqual(self.cli(2, "verify", "--root", logs, receipt)["status"], "pending")
        external = self.root / "原稿.pdf"
        self.pdf.rename(external)
        self.pdf.symlink_to(external)
        self.assertEqual(self.cli(0, "verify", receipt)["status"], "matched")
        denied = self.cli(2, "verify", receipt, f"--root={self.folder}")
        self.assertEqual(denied["status"], "pending")
        self.assertNotIn("actual_sha256", json.dumps(denied))
        self.assertEqual(self.cli(2, "verify", receipt, "--root", self.dwg)["status"], "pending")

    def test_volume_without_hard_links(self):
        # exFAT and many NAS shares refuse os.link; recording must still work and never overwrite.
        reviews = [(str(self.pdf), "第 2 页")]
        with patch.object(delivery_version.os, "link", side_effect=PermissionError("no hard links")):
            result, code = delivery_version.record(self.receipt, reviews)
            self.assertEqual((code, result["status"]), (0, "recorded"))
            original = self.receipt.read_bytes()
            with self.assertRaises(FileExistsError):
                delivery_version.record(self.receipt, [(str(self.dwg), "布局 B")])
        self.assertEqual(self.receipt.read_bytes(), original)
        self.assertEqual(list(self.folder.glob("tmp*")), [])
        self.assertEqual(self.cli(0, "verify", self.receipt)["status"], "matched")

    def test_non_regular_file_and_parallel_multi_file_record(self):
        subdir = self.folder / "目录"
        subdir.mkdir()
        self.assertEqual(
            self.cli(2, "record", self.receipt, "--review", subdir, "目录")["status"],
            "pending",
        )
        self.assertFalse(self.receipt.exists())

        extras = []
        args = ["record", self.receipt]
        for idx in range(6):
            p = self.folder / f"sheet_{idx}.pdf"
            p.write_bytes(f"sheet-{idx}-payload".encode("utf-8") * 1024)
            extras.append(p)
            args.extend(["--review", p, f"第 {idx + 1} 页"])
        rec = self.cli(0, *args)
        self.assertEqual(rec["status"], "recorded")
        self.assertEqual(len(rec["files"]), 6)
        ver = self.cli(0, "verify", self.receipt)
        self.assertEqual(ver["status"], "matched")
        self.assertEqual([item["file"] for item in ver["files"]], [p.name for p in extras])


if __name__ == "__main__":
    unittest.main()
