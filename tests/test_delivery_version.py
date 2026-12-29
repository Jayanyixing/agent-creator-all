"""Exercise delivery records through their installed CLI with no CAD dependencies."""
from __future__ import annotations

import hashlib
import json
import os
import shutil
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

    def cli(self, expected, *args, cwd=None):
        result = subprocess.run([sys.executable, str(CLI), *map(str, args)], cwd=cwd or self.root,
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

    def test_shared_project_alias_keeps_sibling_delivery_in_the_copied_package(self):
        for disabled in AC_MODES:
            with self.subTest(disabled=disabled), patch.dict(os.environ, AC_TOOLS_DISABLE=disabled):
                project = self.root / ("工程" + disabled)
                (project / "记录").mkdir(parents=True)
                for version in ("初版", "修订"):
                    (project / version).mkdir()
                    (project / version / "图纸.pdf").write_bytes(version.encode())
                (project / "交付").symlink_to("初版", target_is_directory=True)
                alias = self.root / ("目录别名" + disabled)
                alias.symlink_to(project.name, target_is_directory=True)
                parent = self.root / ("父目录入口" + disabled)
                parent.symlink_to(".", target_is_directory=True)
                logs = self.root / ("记录入口" + disabled)
                logs.symlink_to(project / "记录", target_is_directory=True)
                other = parent / project.name
                # Mixed physical paths, shell $PWD and aliases must all record the
                # same portable name without resolving the internal delivery link.
                pairs = [(alias / "记录", alias), (Path("记录"), alias), (project / "记录", other),
                         (alias / "记录", other), (logs, alias), (other / "记录", Path("."))]
                names = []
                for i, (records, drawings) in enumerate(pairs):
                    name = f"版本{i}.json"
                    rec = self.cli(0, "record", records / name, "--review", drawings / "交付/图纸.pdf",
                                   "图纸", cwd=alias)
                    self.assertEqual(list(rec["files"]), ["../交付/图纸.pdf"])
                    names.append(Path("记录") / name)
                copy = self.root / ("客户副本" + disabled)
                shutil.copytree(project, copy, symlinks=True)
                for receipt in names:
                    self.cli(0, "verify", copy / receipt, "--root", copy)
                (copy / "交付").unlink()
                (copy / "交付").symlink_to("修订", target_is_directory=True)
                for receipt in names:
                    self.assertEqual(self.cli(1, "verify", copy / receipt)["files"][0]["status"], "changed")
                self.cli(1, "verify", copy / names[0], "--root", copy)
                self.cli(0, "verify", project / names[0], "--root", project)

    def test_project_relative_alias_and_dot_prefixes_are_portable(self):
        (self.folder / "记录").mkdir()
        (self.folder / "交付").mkdir()
        (self.folder / "交付/图纸.pdf").write_bytes(b"original")
        (self.root / "入口").symlink_to(self.folder.name, target_is_directory=True)
        receipts = []
        for disabled in AC_MODES:
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disabled):
                for i, (left, right) in enumerate([("./", ""), ("", "./"), ("././", ".//")]):
                    name = f"核验{disabled}{i}.json"
                    rec = self.cli(0, "record", f"{left}入口/记录/{name}", "--review",
                                   f"{right}入口/交付/图纸.pdf", "一层")
                    self.assertEqual(list(rec["files"]), ["../交付/图纸.pdf"])
                    receipts.append("记录/" + name)
        copy = self.root / "移交"
        shutil.copytree(self.folder, copy)
        (copy / "交付/图纸.pdf").write_bytes(b"changed")
        for name in receipts:
            self.assertEqual(self.cli(1, "verify", copy / name)["files"][0]["status"], "changed")
            self.cli(0, "verify", self.folder / name, "--root", self.folder)

    def test_reentering_a_project_does_not_reach_back_to_the_original(self):
        project = self.root / "Design"
        (project / "logs").mkdir(parents=True)
        (project / "docs").mkdir()
        (project / "docs/plan.pdf").write_bytes(b"first")
        (project / "active").symlink_to("docs")
        (self.root / "Entry").symlink_to("Design")
        (self.root / "Inner").symlink_to("Design/docs")
        cases = [(self.root, "Design/logs", "Entry/active/plan.pdf"),
                 (self.root, "Design/logs", "Design/logs/../../Design/active/plan.pdf"),
                 (project, "logs", "../Design/active/plan.pdf"),
                 (project, "logs", project / "../Design/active/plan.pdf"),
                 (project, "logs", "docs/../../Design/active/plan.pdf"),
                 (self.root, "Design/logs", "Inner/../active/plan.pdf")]
        if (self.root / "design").is_dir():
            cases.append((self.root, "Design/logs", "design/active/plan.pdf"))
            cases.append((self.root.parent, self.root.name + "/Design/logs",
                          self.root.name + "/design/active/plan.pdf"))
        receipts = []
        for disabled in AC_MODES:
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disabled):
                for i, (cwd, logs, file) in enumerate(cases):
                    name = f"record{disabled}{i}.json"
                    record = self.cli(0, "record", Path(logs) / name, "--review", file, "plan", cwd=cwd)
                    self.assertEqual(list(record["files"]), ["../active/plan.pdf"], (logs, file))
                    receipts.append(name)
        copy = self.root / "Copy"
        shutil.copytree(project, copy, symlinks=True)
        (copy / "docs/plan.pdf").write_bytes(b"changed")
        for name in receipts:
            self.cli(1, "verify", copy / "logs" / name)
            self.cli(1, "verify", copy / "logs" / name, "--root", copy)

    def test_relative_delivery_link_to_the_receipt_ancestor_remains_live(self):
        for disabled in AC_MODES:
            with self.subTest(writer=disabled):
                project = Path("工程" + disabled)
                for version in ("初版", "修订"):
                    (self.root / project / version / "记录").mkdir(parents=True)
                    (self.root / project / version / "平面.pdf").write_text(version)
                (self.root / project / "交付").symlink_to("初版", target_is_directory=True)
                receipt = Path("初版/记录/核对.json")
                with patch.dict(os.environ, AC_TOOLS_DISABLE=disabled):
                    rec = self.cli(0, "record", project / receipt, "--review", project / "交付/平面.pdf", "一层")
                    self.assertEqual(list(rec["files"]), ["../../交付/平面.pdf"])
                copy = self.root / ("副本" + disabled)
                shutil.copytree(self.root / project, copy, symlinks=True)
                with patch.dict(os.environ, AC_TOOLS_DISABLE=AC_MODES[0] if disabled == "1" else "1"):
                    self.cli(0, "verify", copy / receipt, "--root", copy)
                    (copy / "交付").unlink()
                    (copy / "交付").symlink_to("修订", target_is_directory=True)
                    self.cli(1, "verify", copy / receipt, "--root", copy)
                    self.cli(0, "verify", project / receipt, "--root", project)

    def test_switching_either_link_after_moving_a_project_is_detected(self):
        for writer in AC_MODES:
            project = Path("工程" + writer)
            for version in ("初版", "新版"):
                folder = self.root / project / version
                (folder / "记录").mkdir(parents=True)
                for series in ("A", "B"):
                    (folder / series).mkdir()
                    (folder / series / "图纸.pdf").write_text(version + series)
                (folder / "图纸").symlink_to("A")
            (self.root / project / "交付").symlink_to("初版")
            rec = Path("初版/记录/版本.json")
            with patch.dict(os.environ, AC_TOOLS_DISABLE=writer):
                res = self.cli(0, "record", project / rec, "--review", project / "交付/图纸/图纸.pdf", "一层")
                self.assertEqual(list(res["files"]), ["../../交付/图纸/图纸.pdf"])
            for link, target in (("交付", "新版"), ("初版/图纸", "B")):
                copy = self.root / ("移交" + writer + target)
                shutil.copytree(self.root / project, copy, symlinks=True)
                with patch.dict(os.environ, AC_TOOLS_DISABLE=AC_MODES[-1] if writer == "0" else AC_MODES[0]):
                    self.cli(0, "verify", copy / rec, "--root", copy)
                    (copy / link).unlink()
                    (copy / link).symlink_to(target)
                    self.cli(1, "verify", copy / rec)
                    self.cli(1, "verify", copy / rec, "--root", copy)

    def test_case_variant_project_root_preserves_internal_delivery_symlink(self):
        # On case-insensitive volumes (APFS), spelling the same physical project
        # root as Proj/ vs proj/ must still preserve internal delivery links.
        probe = self.root / "CaseProbe"
        probe.mkdir()
        if not (self.root / "caseprobe").is_dir():
            self.skipTest("filesystem is case-sensitive")
        for writer in AC_MODES:
            proj_name = f"ProjCase{writer}"
            proj = self.root / proj_name
            for sub in ("乙", "甲"):
                (proj / sub / "平面").mkdir(parents=True)
                (proj / sub / "平面/a.pdf").write_text(f"{sub}-{writer}")
                (proj / sub / "当前").symlink_to("平面")
            (proj / "交付").symlink_to("乙")
            rec = Path(proj_name) / "乙/r.json"
            alt_review = Path(proj_name.lower()) / "交付/当前/a.pdf"
            with patch.dict(os.environ, AC_TOOLS_DISABLE=writer):
                res = self.cli(0, "record", rec, "--review", alt_review, "平面", cwd=self.root)
                self.assertEqual(list(res["files"]), ["../交付/当前/a.pdf"])
            copy = self.root / f"copy_{proj_name}"
            shutil.copytree(proj, copy, symlinks=True)
            with patch.dict(os.environ, AC_TOOLS_DISABLE=AC_MODES[-1] if writer == "0" else AC_MODES[0]):
                self.cli(0, "verify", copy / "乙/r.json", "--root", copy)
                # Verify --root case mismatch (Proj vs proj) must match Rust/Python parity on APFS.
                self.cli(0, "verify", Path(proj_name) / "乙/r.json", "--root", Path(proj_name.lower()), cwd=self.root)
                self.cli(0, "verify", Path(proj_name.lower()) / "乙/r.json", "--root", Path(proj_name), cwd=self.root)
                (copy / "交付").unlink()
                (copy / "交付").symlink_to("甲")
                self.cli(1, "verify", copy / "乙/r.json", "--root", copy)
            # Identical symlink project root spelled with different APFS case also keeps internal link.
            entry_name = f"EntrySym{writer}"
            (self.root / entry_name).symlink_to(proj_name)
            with patch.dict(os.environ, AC_TOOLS_DISABLE=writer):
                res_sym = self.cli(
                    0, "record", Path(entry_name) / "乙/r_sym.json",
                    "--review", Path(entry_name.lower()) / "交付/当前/a.pdf", "平面", cwd=self.root,
                )
                self.assertEqual(list(res_sym["files"]), ["../交付/当前/a.pdf"])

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
                (source / "记录").mkdir()
                alias = source.parent / "项目别名"
                alias.symlink_to(source.name, target_is_directory=True)
                physical = alias.parent.resolve() / alias.name
                for i, (logs, drawings) in enumerate(((alias, physical), (physical, alias))):
                    rec = self.cli(0, "record", logs / f"记录/版本{i}.json",
                                   "--review", drawings / file.name, "图纸")
                    self.assertEqual(list(rec["files"]), ["../plan.pdf"])
                moved = source.rename(source.parent / "迁移")
                self.cli(0, "verify", moved / "版本.json", "--root", moved)
                for i in (0, 1):
                    self.cli(0, "verify", moved / f"记录/版本{i}.json", "--root", moved)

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

    def test_verify_missing_file_with_apfs_case_and_nfd_under_root_and_invalid_ac_tools_bin(self):
        # Missing in-root files whose receipt spells an existing ancestor with different
        # APFS case or NFD/NFC must report status=mismatch (exit 1), not outside-root (exit 2).
        case_root = self.root / "MissingCase"
        sub_dir = case_root / "sub"
        sub_dir.mkdir(parents=True)
        gone = sub_dir / "gone.pdf"
        gone.write_bytes(b"gone-payload")
        rec = case_root / "rec.json"
        if (case_root / "Sub" / "gone.pdf").exists():
            self.cli(0, "record", rec, "--review", case_root / "Sub" / "gone.pdf", "page 1")
            gone.unlink()
            for disable in ("0", "1"):
                with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                    ver = self.cli(1, "verify", rec, "--root", sub_dir)
                    self.assertEqual(ver["status"], "mismatch", ver)
                    self.assertEqual(ver["files"][0]["status"], "missing", ver)

        nfc_dir = self.root / "caf\u00e9"
        nfc_dir.mkdir()
        nfd_file = self.root / "cafe\u0301" / "gone.pdf"
        (nfc_dir / "gone.pdf").write_bytes(b"nfd-payload")
        rec_u = self.root / "rec_u.json"
        if nfd_file.exists():
            self.cli(0, "record", rec_u, "--review", nfd_file, "page 1")
            (nfc_dir / "gone.pdf").unlink()
            for disable in ("0", "1"):
                with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                    ver_u = self.cli(1, "verify", rec_u, "--root", nfc_dir)
                    self.assertEqual(ver_u["status"], "mismatch", ver_u)
                    self.assertEqual(ver_u["files"][0]["status"], "missing", ver_u)

        # Explicit invalid AC_TOOLS_BIN must fail closed with exit 2 instead of falling back.
        bad_env = dict(os.environ, AC_TOOLS_BIN=str(self.root / "no_such_ac_tools"), AC_TOOLS_DISABLE="0")
        proc = subprocess.run(
            [sys.executable, str(CLI), "verify", str(rec)],
            env=bad_env, capture_output=True, text=True,
        )
        self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
        self.assertIn("AC_TOOLS_BIN", proc.stderr + proc.stdout)

        # R15: Trailing "/" and "/." rejected on receipt, --review, verify, and receipt JSON keys.
        art = self.folder / "r15_doc.pdf"
        art.write_bytes(b"r15-doc")
        good_rec = self.folder / "r15_good.json"
        rec_out = self.cli(0, "record", good_rec, "--review", art, "p1")
        sha = rec_out["files"][art.name]["sha256"]
        tampered = self.folder / "r15_tampered.json"
        tampered.write_text(json.dumps({
            "schema_version": 1,
            "files": {f"{art.name}/": {"scope": "p1", "sha256": sha}},
        }), encoding="utf-8")
        for disable in ("0", "1"):
            with patch.dict(os.environ, AC_TOOLS_DISABLE=disable):
                self.cli(2, "record", f"{self.folder / 'r15_dir.json'}/", "--review", art, "p1")
                self.cli(2, "record", f"{self.folder / 'r15_dot.json'}/.", "--review", art, "p1")
                self.cli(2, "record", self.folder / f"r15_badart_{disable}.json", "--review", f"{art}/", "p1")
                self.cli(2, "verify", f"{good_rec}/")
                self.cli(2, "verify", f"{good_rec}/.")
                self.cli(2, "verify", tampered)
        self.assertFalse((self.folder / "r15_dir.json").exists())
        self.assertFalse((self.folder / "r15_dot.json").exists())


if __name__ == "__main__":
    unittest.main()
