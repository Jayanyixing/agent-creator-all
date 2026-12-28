"""Unit tests for skills/agent-creator-mac/scripts/skp_audit.py."""
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "skills/agent-creator-mac/scripts/skp_audit.py"
sys.path.insert(0, str(SCRIPT.parent))
import skp_audit  # noqa: E402


def _make_header(version_str: str) -> bytes:
    return (
        b"\xff\xfe\xff\x0e"
        + "SketchUp Model".encode("utf-16-le")
        + b"\xff\xfe\xff\x0a"
        + f"{{{version_str}}}".encode("utf-16-le")
        + b"VFF\x08\x00\x01\x00\x11\x00\x00\x00\x00\x00"
    )


def _make_v2021_skp(
    path: Path,
    version_str: str = "26.0.428",
    *,
    include_model_dat: bool = True,
    include_thumb: bool = True,
    corrupt_zip: bool = False,
) -> None:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        if include_model_dat:
            zf.writestr("model.dat", b"M" * 2048)
        if include_thumb:
            zf.writestr("meta/preview_thumbnail.png", b"\x89PNG\r\n\x1a\n" + b"\x00" * 64)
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
            self.assertEqual(report["header"]["release_year"], 2026)
            self.assertEqual(report["container"]["format_family"], "versionless_zip")
            self.assertEqual(report["container"]["materials_embedded"], 1)
            self.assertEqual(report["container"]["textures_embedded"], 1)
            self.assertEqual(report["container"]["styles_embedded"], 1)
            self.assertTrue(thumb_out.is_file())
            self.assertTrue(thumb_out.read_bytes().startswith(b"\x89PNG"))

            # 2021 compatibility check passes on 26.0 versionless SKP
            report21 = skp_audit.audit_skp(skp, expected_version="2021", min_bytes=128)
            self.assertTrue(report21["ok"], report21)

    def test_legacy_binary_skp_and_version_mismatch(self):
        with tempfile.TemporaryDirectory() as td:
            skp = Path(td) / "legacy2020.skp"
            skp.write_bytes(_make_header("20.2.172") + b"\x00" * 2048)
            ok_rep = skp_audit.audit_skp(skp, expected_version="2020", min_bytes=512)
            self.assertTrue(ok_rep["ok"], ok_rep)
            self.assertEqual(ok_rep["container"]["format_family"], "legacy_binary")

            fail_rep = skp_audit.audit_skp(skp, expected_version="2018", min_bytes=512)
            self.assertFalse(fail_rep["ok"])
            self.assertIn("expected_version", [c["code"] for c in fail_rep["checks"] if c["status"] == "FAIL"])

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

            p_missing = subprocess.run(
                [sys.executable, str(SCRIPT), str(Path(td) / "missing.skp")],
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(p_missing.returncode, 2)


if __name__ == "__main__":
    unittest.main()
