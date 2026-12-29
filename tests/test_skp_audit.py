"""Unit tests for skills/agent-creator-mac/scripts/skp_audit.py."""
from __future__ import annotations

import io
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile
import zlib

from rust_checks import SKP_NATIVE, bind_sketchup

setUpModule = bind_sketchup

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "skills/agent-creator-mac/scripts/skp_audit.py"
sys.path.insert(0, str(SCRIPT.parent))
import skp_audit  # noqa: E402


def _png_chunk(ctype: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(ctype + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + ctype + data + struct.pack(">I", crc)


def _make_valid_png(width: int = 1, height: int = 1) -> bytes:
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    raw_rows = b"".join(b"\x00" + b"\xff\x00\x00\xff" * width for _ in range(height))
    idat = zlib.compress(raw_rows)
    return (
        b"\x89PNG\r\n\x1a\n"
        + _png_chunk(b"IHDR", ihdr)
        + _png_chunk(b"IDAT", idat)
        + _png_chunk(b"IEND", b"")
    )


def _make_header(version_str: str | None) -> bytes:
    ver_part = f"{{{version_str}}}" if version_str is not None else "{bad}"
    return (
        b"\xff\xfe\xff\x0e"
        + "SketchUp Model".encode("utf-16-le")
        + b"\xff\xfe\xff\x0a"
        + ver_part.encode("utf-16-le")
        + b"VFF\x08\x00\x01\x00\x11\x00\x00\x00\x00\x00"
    )


def _make_v2021_skp(
    path: Path,
    version_str: str = "26.0.428",
    *,
    include_model_dat: bool = True,
    include_thumb: bool = True,
    thumb_bytes: bytes | None = None,
    corrupt_zip: bool = False,
) -> None:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        if include_model_dat:
            zf.writestr("model.dat", b"M" * 2048)
        if include_thumb:
            zf.writestr(
                "meta/preview_thumbnail.png",
                thumb_bytes if thumb_bytes is not None else _make_valid_png(2, 2),
            )
        zf.writestr("materials/Oak/material.xml", "<material/>")
        zf.writestr("materials/Oak/oak_grain.jpg", b"\xff\xd8\xff\xd9" * 10)
        zf.writestr("materials/Oak/thumbnail.jpg", b"\xff\xd8\xff\xd9")
        zf.writestr("styles/Default/style.xml", "<style/>")
    zip_bytes = bytearray(buf.getvalue())
    if corrupt_zip:
        zip_bytes[-30:] = b"CORRUPTED_BYTES_01234567890123"
    path.write_bytes(_make_header(version_str) + bytes(zip_bytes))


class SkpAuditTest(unittest.TestCase):
    def test_valid_versionless_skp_and_thumbnail_extraction(self):
        with tempfile.TemporaryDirectory() as td:
            skp = Path(td) / "sample.skp"
            thumb_out = Path(td) / "thumbs" / "preview.png"
            _make_v2021_skp(skp, "26.0.428")
            report = skp_audit.audit_skp(
                skp,
                expected_version="2021+",
                min_bytes=128,
                require_thumbnail=True,
                extract_thumbnail=thumb_out,
            )
            self.assertTrue(report["ok"], report)
            self.assertEqual(report["verification_scope"], "container_only")
            self.assertEqual(report["header"]["release_year"], 2026)
            self.assertEqual(report["container"]["format_family"], "versionless_zip")
            self.assertEqual(report["container"]["materials_embedded"], 1)
            self.assertEqual(report["container"]["textures_embedded"], 1)
            self.assertEqual(report["container"]["styles_embedded"], 1)
            self.assertEqual(report["container"]["thumbnail_dimensions"], [2, 2])
            self.assertTrue(thumb_out.is_file())
            self.assertEqual(skp_audit.validate_png_bytes(thumb_out.read_bytes()), (2, 2))

            # Versionless aliases all pass on 26.0 ZIP SKP
            for alias in ("2021", "2021+", "versionless", "latest", "current", "2026"):
                rep = skp_audit.audit_skp(skp, expected_version=alias, min_bytes=128)
                self.assertTrue(rep["ok"], f"alias={alias}: {rep}")

    def test_legacy_binary_skp_and_version_mismatch(self):
        with tempfile.TemporaryDirectory() as td:
            skp = Path(td) / "legacy2020.skp"
            skp.write_bytes(_make_header("20.2.172") + b"\x55" * 2048)
            ok_rep = skp_audit.audit_skp(skp, expected_version="2020", min_bytes=512)
            self.assertTrue(ok_rep["ok"], ok_rep)
            self.assertEqual(ok_rep["container"]["format_family"], "legacy_binary")
            self.assertEqual(ok_rep["verification_scope"], "container_only")
            warn_codes = [c["code"] for c in ok_rep["checks"] if c["status"] == "WARN"]
            self.assertIn("legacy_unverified_body", warn_codes)

            # Aliases version_2020 / v2020 also match
            for alias in ("version_2020", "v2020", "su2020"):
                rep = skp_audit.audit_skp(skp, expected_version=alias, min_bytes=512)
                self.assertTrue(rep["ok"], f"alias={alias}: {rep}")

            fail_rep = skp_audit.audit_skp(skp, expected_version="2018", min_bytes=512)
            self.assertFalse(fail_rep["ok"])
            self.assertIn("expected_version", [c["code"] for c in fail_rep["checks"] if c["status"] == "FAIL"])

            # Zero-body legacy SKP fails
            zero_leg = Path(td) / "zero_legacy2020.skp"
            zero_leg.write_bytes(_make_header("20.2.172") + b"\x00" * 2048)
            z_rep = skp_audit.audit_skp(zero_leg, min_bytes=512)
            self.assertFalse(z_rep["ok"])
            self.assertIn("corrupt_empty_body", [c["code"] for c in z_rep["checks"] if c["status"] == "FAIL"])

    def test_p1a_corrupt_header_container_mismatch_and_png_validation(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)

            # 1. Corrupt 2026 zero-body file MUST FAIL even without expected_version
            corrupt_2026 = root / "corrupt_2026.skp"
            corrupt_2026.write_bytes(_make_header("26.0.428") + b"\x00" * 4096)
            rep_2026 = skp_audit.audit_skp(corrupt_2026, min_bytes=128)
            self.assertFalse(rep_2026["ok"], rep_2026)
            self.assertIn("missing_zip_container", [c["code"] for c in rep_2026["checks"] if c["status"] == "FAIL"])

            # 2. Unparseable version field MUST FAIL even without expected_version
            bad_ver = root / "bad_ver.skp"
            bad_ver.write_bytes(_make_header(None) + b"\xaa" * 2048)
            rep_bv = skp_audit.audit_skp(bad_ver, min_bytes=128)
            self.assertFalse(rep_bv["ok"], rep_bv)
            self.assertIn("invalid_version", [c["code"] for c in rep_bv["checks"] if c["status"] == "FAIL"])

            # 3. 2020 header + ZIP body MUST FAIL even without expected_version
            hybrid = root / "hybrid_2020_zip.skp"
            _make_v2021_skp(hybrid, "20.2.172")
            rep_hyb = skp_audit.audit_skp(hybrid, min_bytes=128)
            self.assertFalse(rep_hyb["ok"], rep_hyb)
            self.assertIn("container_version_mismatch", [c["code"] for c in rep_hyb["checks"] if c["status"] == "FAIL"])

            # 4. Corrupt non-empty PNG thumbnail MUST FAIL even without require_thumbnail
            fake_png = b"\x89PNG\r\n\x1a\n" + b"\x00" * 64
            bad_thumb = root / "bad_thumb.skp"
            _make_v2021_skp(bad_thumb, "26.0.428", thumb_bytes=fake_png)
            rep_bt = skp_audit.audit_skp(bad_thumb, min_bytes=128)
            self.assertFalse(rep_bt["ok"], rep_bt)
            self.assertIn("corrupt_thumbnail", [c["code"] for c in rep_bt["checks"] if c["status"] == "FAIL"])

            # 5. PNG with corrupt CRC fails validate_png_bytes
            good_png = bytearray(_make_valid_png(1, 1))
            good_png[-1] ^= 0xFF
            bad_crc = root / "bad_crc.skp"
            _make_v2021_skp(bad_crc, "26.0.428", thumb_bytes=bytes(good_png))
            rep_crc = skp_audit.audit_skp(bad_crc, min_bytes=128)
            self.assertFalse(rep_crc["ok"], rep_crc)
            self.assertIn("corrupt_thumbnail", [c["code"] for c in rep_crc["checks"] if c["status"] == "FAIL"])

    def test_p1a_extract_thumbnail_samefile_symlink_hardlink_and_overwrite_guard(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td).resolve()
            skp = root / "source.skp"
            _make_v2021_skp(skp, "26.0.428")
            orig_bytes = skp.read_bytes()

            sym = root / "sym_alias.png"
            sym.symlink_to(skp)
            hard = root / "hard_alias.png"
            os.link(skp, hard)
            existing = root / "existing.png"
            existing.write_bytes(b"KEEP_EXISTING_THUMB")
            dir_target = root / "dir_target.png"
            dir_target.mkdir()

            # Python API rejects same file, symlink, hardlink (even with overwrite=True), existing without overwrite, and dir
            for target in (skp, sym, hard):
                with self.assertRaises(ValueError, msg=f"API must reject alias {target}"):
                    skp_audit.audit_skp(skp, min_bytes=128, extract_thumbnail=target, overwrite=True)
            with self.assertRaises(FileExistsError):
                skp_audit.audit_skp(skp, min_bytes=128, extract_thumbnail=existing, overwrite=False)
            with self.assertRaises(IsADirectoryError):
                skp_audit.audit_skp(skp, min_bytes=128, extract_thumbnail=dir_target, overwrite=True)
            self.assertEqual(skp.read_bytes(), orig_bytes, "Source .skp must remain byte-identical!")
            self.assertEqual(existing.read_bytes(), b"KEEP_EXISTING_THUMB")

            # CLI tests in BOTH pure-Python mode and default (Rust-delegated when available) mode
            env_py = dict(os.environ, SKP_AUDIT_FORCE_PYTHON="1")
            env_rs = {k: v for k, v in os.environ.items() if k != "SKP_AUDIT_FORCE_PYTHON"}
            for mode_env in ((env_py, env_rs) if SKP_NATIVE else (env_py,)):
                for target in (skp, sym, hard):
                    p = subprocess.run(
                        [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "128", "--extract-thumbnail", str(target), "--overwrite"],
                        env=mode_env, capture_output=True, text=True, timeout=15,
                    )
                    self.assertNotEqual(p.returncode, 0, f"CLI must reject alias {target}: {p.stdout}")
                p_no_ov = subprocess.run(
                    [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "128", "--extract-thumbnail", str(existing)],
                    env=mode_env, capture_output=True, text=True, timeout=15,
                )
                self.assertNotEqual(p_no_ov.returncode, 0, p_no_ov.stdout)
                self.assertEqual(skp.read_bytes(), orig_bytes)
                self.assertEqual(existing.read_bytes(), b"KEEP_EXISTING_THUMB")

            # Explicit overwrite=True succeeds on existing regular file (NOT aliasing source)
            p_ov = subprocess.run(
                [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "128", "--extract-thumbnail", str(existing), "--overwrite"],
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(p_ov.returncode, 0, p_ov.stdout)
            self.assertEqual(skp_audit.validate_png_bytes(existing.read_bytes()), (2, 2))
            self.assertEqual(skp.read_bytes(), orig_bytes)

    def test_missing_model_dat_and_bad_magic_fail(self):
        with tempfile.TemporaryDirectory() as td:
            no_model = Path(td) / "no_model.skp"
            _make_v2021_skp(no_model, include_model_dat=False)
            rep = skp_audit.audit_skp(no_model, min_bytes=64)
            self.assertFalse(rep["ok"])
            self.assertIn("missing_model_dat", [c["code"] for c in rep["checks"] if c["status"] == "FAIL"])

            bogus = Path(td) / "bogus.skp"
            bogus.write_bytes(b"NOT A SKETCHUP FILE" * 200)
            rep_bogus = skp_audit.audit_skp(bogus, min_bytes=64)
            self.assertFalse(rep_bogus["ok"])
            self.assertIn("invalid_magic", [c["code"] for c in rep_bogus["checks"] if c["status"] == "FAIL"])

    def test_cli_exit_codes(self):
        with tempfile.TemporaryDirectory() as td:
            skp = Path(td) / "cli.skp"
            _make_v2021_skp(skp, "26.0.428")
            p_ok = subprocess.run(
                [sys.executable, str(SCRIPT), str(skp), "--expected-version", "2026", "--min-bytes", "64"],
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(p_ok.returncode, 0, p_ok.stdout)
            self.assertTrue(json.loads(p_ok.stdout)["ok"])

            p_fail = subprocess.run(
                [sys.executable, str(SCRIPT), str(skp), "--expected-version", "2018", "--min-bytes", "64"],
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(p_fail.returncode, 1)
            self.assertFalse(json.loads(p_fail.stdout)["ok"])

            # Corrupt 2026 zero-body file MUST exit 1 via CLI too
            corrupt = Path(td) / "corrupt_2026_cli.skp"
            corrupt.write_bytes(_make_header("26.0.428") + b"\x00" * 4096)
            p_corrupt = subprocess.run(
                [sys.executable, str(SCRIPT), str(corrupt), "--min-bytes", "64"],
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(p_corrupt.returncode, 1, p_corrupt.stdout)
            self.assertFalse(json.loads(p_corrupt.stdout)["ok"])

            p_missing = subprocess.run(
                [sys.executable, str(SCRIPT), str(Path(td) / "missing.skp")],
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(p_missing.returncode, 2)

    def test_r14_missing_parent_same_file_trailing_slash_and_invalid_rust_bin(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            skp = root / "victim.skp"
            _make_v2021_skp(skp, "26.0.428")
            orig = skp.read_bytes()
            existing = root / "existing.png"
            existing.write_bytes(b"KEEP_EXISTING")

            # Python fallback AND Rust CLI must reject missing/../victim.skp (even with --overwrite),
            # missing/../existing.png (without --overwrite), and trailing "/" without creating missing/.
            for force_py in ("1", "0"):
                env = dict(os.environ, SKP_AUDIT_FORCE_PYTHON=force_py)
                p_same = subprocess.run(
                    [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64",
                     "--extract-thumbnail", str(root / "missing_a" / ".." / "victim.skp"), "--overwrite"],
                    env=env, capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(p_same.returncode, 2, (force_py, p_same.stdout, p_same.stderr))
                self.assertEqual(skp.read_bytes(), orig)
                self.assertFalse((root / "missing_a").exists())

                p_ex = subprocess.run(
                    [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64",
                     "--extract-thumbnail", str(root / "missing_b" / ".." / "existing.png")],
                    env=env, capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(p_ex.returncode, 2, (force_py, p_ex.stdout, p_ex.stderr))
                self.assertEqual(existing.read_bytes(), b"KEEP_EXISTING")
                self.assertFalse((root / "missing_b").exists())

                p_dir = subprocess.run(
                    [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64",
                     "--extract-thumbnail", f"{root / 'newdir'}/"],
                    env=env, capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(p_dir.returncode, 2, (force_py, p_dir.stdout, p_dir.stderr))
                self.assertFalse((root / "newdir").exists())

            # Direct Python API check too
            with self.assertRaises(ValueError):
                skp_audit.audit_skp(skp, min_bytes=64, extract_thumbnail=str(root / "missing_c" / ".." / "victim.skp"), overwrite=True)
            with self.assertRaises(ValueError):
                skp_audit.audit_skp(skp, min_bytes=64, extract_thumbnail=f"{root / 'newdir2'}/")
            self.assertEqual(skp.read_bytes(), orig)
            self.assertFalse((root / "missing_c").exists())

            # Explicit invalid SKETCHUP_MCP_RS_BIN must fail closed with exit 2.
            bad_env = dict(os.environ, SKETCHUP_MCP_RS_BIN=str(root / "no_such_bin"), SKP_AUDIT_FORCE_PYTHON="0")
            p_bad = subprocess.run(
                [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64"],
                env=bad_env, capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(p_bad.returncode, 2, p_bad.stdout + p_bad.stderr)
            self.assertIn("SKETCHUP_MCP_RS_BIN", p_bad.stdout + p_bad.stderr)

            # R16: audit_skp(fifo) fails immediately, +x bad binary returns exit 2 JSON,
            # --min-bytes -1 returns exit 2 in both modes, and trailing PNG bytes after IEND fail in both modes.
            fifo = root / "skp.fifo"
            os.mkfifo(fifo)
            with self.assertRaises(ValueError):
                skp_audit.audit_skp(fifo, min_bytes=64)

            bad_exec = root / "bad_exec_bin"
            bad_exec.write_bytes(b"\x00\x01\x02\x03not-an-exec")
            bad_exec.chmod(0o755)
            p_exec = subprocess.run(
                [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64"],
                env=dict(os.environ, SKETCHUP_MCP_RS_BIN=str(bad_exec), SKP_AUDIT_FORCE_PYTHON="0"),
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(p_exec.returncode, 2, p_exec.stdout + p_exec.stderr)
            self.assertFalse(json.loads(p_exec.stdout)["ok"])

            trailing_skp = root / "trailing_iend.skp"
            _make_v2021_skp(trailing_skp, "26.0.428", thumb_bytes=_make_valid_png() + b"JUNK")
            for force_py in ("1", "0"):
                env = dict(os.environ, SKP_AUDIT_FORCE_PYTHON=force_py)
                p_neg = subprocess.run(
                    [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "-1"],
                    env=env, capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(p_neg.returncode, 2, (force_py, p_neg.stdout, p_neg.stderr))
                p_tr = subprocess.run(
                    [sys.executable, str(SCRIPT), str(trailing_skp), "--min-bytes", "64", "--require-thumbnail"],
                    env=env, capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(p_tr.returncode, 1, (force_py, p_tr.stdout, p_tr.stderr))
                self.assertFalse(json.loads(p_tr.stdout)["ok"])

            # R17: --extract-thumbnail ~/thumb.png expands ~ in BOTH Rust and Python modes,
            # and a corrupt CRC32 on an ancillary PNG chunk (tEXt) fails in BOTH Rust and Python.
            valid_png = _make_valid_png()
            iend_pos = valid_png.rfind(b"\x00\x00\x00\x00IEND")
            bad_text_chunk = _png_chunk(b"tEXt", b"Key\x00Val")
            bad_text_chunk = bad_text_chunk[:-4] + bytes(b ^ 0xFF for b in bad_text_chunk[-4:])
            bad_crc_skp = root / "bad_text_crc.skp"
            _make_v2021_skp(bad_crc_skp, "26.0.428", thumb_bytes=valid_png[:iend_pos] + bad_text_chunk + valid_png[iend_pos:])
            for force_py in ("1", "0"):
                fake_home = root / f"home_{force_py}"
                fake_cwd = root / f"cwd_{force_py}"
                fake_home.mkdir()
                fake_cwd.mkdir()
                env = dict(os.environ, HOME=str(fake_home), SKP_AUDIT_FORCE_PYTHON=force_py)
                p_tilde = subprocess.run(
                    [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64", "--extract-thumbnail", "~/thumb.png"],
                    cwd=fake_cwd, env=env, capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(p_tilde.returncode, 0, (force_py, p_tilde.stdout, p_tilde.stderr))
                self.assertTrue((fake_home / "thumb.png").is_file(), (force_py, list(fake_cwd.iterdir())))
                self.assertFalse((fake_cwd / "~").exists())

                p_crc = subprocess.run(
                    [sys.executable, str(SCRIPT), str(bad_crc_skp), "--min-bytes", "64", "--require-thumbnail"],
                    env=env, capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(p_crc.returncode, 1, (force_py, p_crc.stdout, p_crc.stderr))
                self.assertFalse(json.loads(p_crc.stdout)["ok"])

                # R18: <regular_file>/../leaked.png must be rejected in BOTH Rust and Python (macOS realpath quirk).
                reg_blocker = root / f"reg_blocker_{force_py}"
                reg_blocker.write_bytes(b"REGULAR_FILE")
                leaked = root / f"leaked_thumb_{force_py}.png"
                p_nondir = subprocess.run(
                    [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64",
                     "--extract-thumbnail", str(reg_blocker / ".." / leaked.name)],
                    env=env, capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(p_nondir.returncode, 2, (force_py, p_nondir.stdout, p_nondir.stderr))
                self.assertFalse(leaked.exists(), (force_py, "regular_file/.. leaked thumbnail!"))
                self.assertEqual(reg_blocker.read_bytes(), b"REGULAR_FILE")

                # R19 (M2 P1): `<dangling_symlink>/..` must never escape to target parent in Rust or Python.
                unrel = root / f"unrelated_{force_py}"
                unrel.mkdir()
                d_sub = root / f"dsub_{force_py}"
                d_sub.mkdir()
                dlink = d_sub / "dang_link"
                dlink.symlink_to(unrel / "missing_sub")
                p_dang = subprocess.run(
                    [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64",
                     "--extract-thumbnail", str(dlink / ".." / "escaped.png")],
                    env=env, capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(p_dang.returncode, 2, (force_py, p_dang.stdout, p_dang.stderr))
                self.assertFalse((unrel / "escaped.png").exists())

            # R19 (M4 P2): Corrupt DEFLATE ZIP returns clean rc=1 JSON (never traceback),
            # 160MB 1x1 PNG IDAT bomb, non-empty IEND, and duplicate PLTE all fail in BOTH Rust & Python.
            bad_deflate_skp = root / "bad_deflate.skp"
            buf = io.BytesIO()
            with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
                zf.writestr("model.dat", b"A" * 2048)
            zbytes = bytearray(buf.getvalue())
            idx_m = zbytes.find(b"model.dat")
            zbytes[idx_m + len(b"model.dat") : idx_m + len(b"model.dat") + 8] = b"\xff\xff\xff\xff\xff\xff\xff\xff"
            bad_deflate_skp.write_bytes(_make_header("26.0.428") + bytes(zbytes))

            # 160MB 1x1 RGBA IDAT bomb
            bomb_idat = zlib.compress(b"\x00\x00\x00\x00\x00" + b"\x00" * (8 * 1024 * 1024))
            bomb_png = (
                b"\x89PNG\r\n\x1a\n"
                + _png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0))
                + _png_chunk(b"IDAT", bomb_idat)
                + _png_chunk(b"IEND", b"")
            )
            bomb_skp = root / "idat_bomb.skp"
            _make_v2021_skp(bomb_skp, "26.0.428", thumb_bytes=bomb_png)

            nonempty_iend = valid_png[:iend_pos] + _png_chunk(b"IEND", b"X")
            iend_skp = root / "nonempty_iend.skp"
            _make_v2021_skp(iend_skp, "26.0.428", thumb_bytes=nonempty_iend)

            dup_plte_png = (
                b"\x89PNG\r\n\x1a\n"
                + _png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 3, 0, 0, 0))
                + _png_chunk(b"PLTE", b"\x00\x00\x00")
                + _png_chunk(b"PLTE", b"\xff\xff\xff")
                + _png_chunk(b"IDAT", zlib.compress(b"\x00\x00"))
                + _png_chunk(b"IEND", b"")
            )
            plte_skp = root / "dup_plte.skp"
            _make_v2021_skp(plte_skp, "26.0.428", thumb_bytes=dup_plte_png)

            for force_py in ("1", "0"):
                env = dict(os.environ, SKP_AUDIT_FORCE_PYTHON=force_py)
                for target_skp in (bad_deflate_skp, bomb_skp, iend_skp, plte_skp):
                    pr_m4 = subprocess.run(
                        [sys.executable, str(SCRIPT), str(target_skp), "--min-bytes", "64", "--require-thumbnail"],
                        env=env, capture_output=True, text=True, timeout=10,
                    )
                    self.assertEqual(pr_m4.returncode, 1, (force_py, target_skp.name, pr_m4.stdout, pr_m4.stderr))
                    self.assertFalse(json.loads(pr_m4.stdout)["ok"], (force_py, target_skp.name))

            # R20 (M4/M5/M8):
            # 1. ZIP thumbnail bomb (>32 MiB zeros) rejected fast with bounded memory in both Rust & Python.
            zip_bomb_skp = root / "zip_thumb_bomb.skp"
            zbuf_b = io.BytesIO()
            with zipfile.ZipFile(zbuf_b, "w", compression=zipfile.ZIP_DEFLATED) as zf:
                zf.writestr("model.dat", b"SKP_MODEL_DATA" * 16)
                zf.writestr("meta/preview_thumbnail.png", b"\x00" * (34 * 1024 * 1024))
            zip_bomb_skp.write_bytes(_make_header("26.0.428") + zbuf_b.getvalue())

            # 2. Corrupt LZMA & truncated BZIP2 entries return clean rc=1 JSON (never raw traceback or false PASS).
            lzma_bad_skp = root / "lzma_bad.skp"
            zbuf_l = io.BytesIO()
            with zipfile.ZipFile(zbuf_l, "w", compression=zipfile.ZIP_LZMA) as zf:
                zf.writestr("model.dat", b"B" * 2048)
            zb_l = bytearray(zbuf_l.getvalue())
            idx_l = zb_l.find(b"model.dat")
            zb_l[idx_l + len(b"model.dat") : idx_l + len(b"model.dat") + 8] = b"\xff\xff\xff\xff\xff\xff\xff\xff"
            lzma_bad_skp.write_bytes(_make_header("26.0.428") + bytes(zb_l))

            bz2_trunc_skp = root / "bz2_trunc.skp"
            zbuf_bz = io.BytesIO()
            with zipfile.ZipFile(zbuf_bz, "w", compression=zipfile.ZIP_BZIP2) as zf:
                zf.writestr("model.dat", b"C" * 4096)
            zb_bz = bytearray(zbuf_bz.getvalue())
            # Inflate declared uncompressed size in local & central header so stream is truncated vs declared size.
            info_bz = zipfile.ZipFile(io.BytesIO(bytes(zb_bz))).getinfo("model.dat")
            old_sz = struct.pack("<I", info_bz.file_size)
            new_sz = struct.pack("<I", info_bz.file_size + 512)
            zb_bz = zb_bz.replace(old_sz, new_sz)
            bz2_trunc_skp.write_bytes(_make_header("26.0.428") + bytes(zb_bz))

            # 3. Non-consecutive IDAT and trailing garbage inside IDAT after zlib EOF rejected in Rust & Python.
            nonconsec_png = (
                b"\x89PNG\r\n\x1a\n"
                + _png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
                + _png_chunk(b"IDAT", zlib.compress(b"\x00\x01\x02\x03")[:4])
                + _png_chunk(b"tEXt", b"k\x00v")
                + _png_chunk(b"IDAT", zlib.compress(b"\x00\x01\x02\x03")[4:])
                + _png_chunk(b"IEND", b"")
            )
            nonconsec_skp = root / "nonconsec_idat.skp"
            _make_v2021_skp(nonconsec_skp, "26.0.428", thumb_bytes=nonconsec_png)

            raw_z = zlib.compress(b"\x00\x01\x02\x03")
            # Insert trailing garbage between raw DEFLATE end-of-block and valid Adler-32 trailer.
            trail_z = raw_z[:-4] + b"\xde\xad\xbe\xef" + raw_z[-4:]
            trail_idat_png = (
                b"\x89PNG\r\n\x1a\n"
                + _png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
                + _png_chunk(b"IDAT", trail_z)
                + _png_chunk(b"IEND", b"")
            )
            trail_skp = root / "trail_idat.skp"
            _make_v2021_skp(trail_skp, "26.0.428", thumb_bytes=trail_idat_png)

            for force_py in ("1", "0"):
                env = dict(os.environ, SKP_AUDIT_FORCE_PYTHON=force_py)
                for target_skp in (zip_bomb_skp, lzma_bad_skp, bz2_trunc_skp, nonconsec_skp, trail_skp):
                    pr_r20 = subprocess.run(
                        [sys.executable, str(SCRIPT), str(target_skp), "--min-bytes", "64", "--require-thumbnail"],
                        env=env, capture_output=True, text=True, timeout=15,
                    )
                    self.assertEqual(pr_r20.returncode, 1, (force_py, target_skp.name, pr_r20.stdout, pr_r20.stderr))
                    self.assertFalse(json.loads(pr_r20.stdout)["ok"], (force_py, target_skp.name))

                # 4. Dangling-leaf `--extract-thumbnail --overwrite` atomically replaces symlink in BOTH Rust & Python.
                dleaf_target = root / f"dleaf_missing_{force_py}.png"
                dleaf = root / f"dleaf_out_{force_py}.png"
                dleaf.symlink_to(dleaf_target)
                pr_ov = subprocess.run(
                    [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64",
                     "--extract-thumbnail", str(dleaf), "--overwrite"],
                    env=env, capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(pr_ov.returncode, 0, (force_py, pr_ov.stdout, pr_ov.stderr))
                self.assertTrue(dleaf.is_file() and not dleaf.is_symlink())
                self.assertFalse(dleaf_target.exists())

                # 5. R23 (M5 P2): empty --expected-version "" must fail (rc=1, expected_version) in BOTH modes.
                pr_empty = subprocess.run(
                    [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64", "--expected-version", ""],
                    env=env, capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(pr_empty.returncode, 1, (force_py, pr_empty.stdout, pr_empty.stderr))
                rep_empty = json.loads(pr_empty.stdout)
                self.assertFalse(rep_empty["ok"], rep_empty)
                self.assertIn("expected_version", [c["code"] for c in rep_empty["checks"] if c["status"] == "FAIL"])

                # 6. R24 (M1 P1): chmod 000 `<no_access>/../out.png` & `<symlink>/../out.png` rejected in BOTH modes.
                no_acc = root / f"r24_noacc_{force_py}"
                no_acc.mkdir()
                sym_no_acc = root / f"r24_sym_noacc_{force_py}"
                sym_no_acc.symlink_to(no_acc)
                no_acc.chmod(0o000)
                try:
                    for bad_thumb in (no_acc / ".." / f"esc_dir_{force_py}.png", sym_no_acc / ".." / f"esc_sym_{force_py}.png"):
                        pr_na = subprocess.run(
                            [sys.executable, str(SCRIPT), str(skp), "--min-bytes", "64", "--extract-thumbnail", str(bad_thumb)],
                            env=env, capture_output=True, text=True, timeout=10,
                        )
                        self.assertEqual(pr_na.returncode, 2, (force_py, bad_thumb, pr_na.stdout, pr_na.stderr))
                        self.assertFalse((root / bad_thumb.name).exists())
                finally:
                    no_acc.chmod(0o755)


if __name__ == "__main__":
    unittest.main()
