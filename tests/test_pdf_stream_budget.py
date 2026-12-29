"""Structural streams share the same per-document budget as selected page content."""
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
import zlib

from rust_checks import CARGO, build_binary


def compressed(prefix, padding):
    # Generate test data in constant space, without a large decoded fixture.
    z = zlib.compressobj(1)
    chunk = b" " * 65536
    parts = [z.compress(prefix)]
    for _ in range(padding // len(chunk)):
        parts.append(z.compress(chunk))
    parts.extend((z.compress(chunk[:padding % len(chunk)]), z.flush()))
    return b"".join(parts)


def stream(data, attrs):
    return b"<< " + attrs + b" /Length %d /Filter /FlateDecode >>\nstream\n" % len(data) + data + b"\nendstream"


def document(obj_padding=0, xref_padding=0, *, predict=False):
    pdf = bytearray(b"%PDF-1.5\n")
    offsets = {}

    def obj(n, data):
        offsets[n] = len(pdf)
        pdf.extend(b"%d 0 obj\n" % n + data + b"\nendobj\n")

    obj(1, b"<< /Type /Catalog /Pages 2 0 R >>")
    obj(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>")
    page = b"3 0 << /Type /Page /Parent 2 0 R /Contents 4 0 R >>"
    obj(4, stream(zlib.compress(b"1 w 20 30 m 120 30 l S"), b""))
    obj(5, stream(compressed(page, obj_padding), b"/Type /ObjStm /N 1 /First 4"))
    start = len(pdf)
    offsets[6] = start
    entries = [(0, 0, 65535)] + [(2, 5, 0) if i == 3 else (1, offsets[i], 0) for i in range(1, 7)]
    data = b"".join((b"\0" if predict else b"") + struct.pack(">BIH", *e) for e in entries)
    attrs = b"/Type /XRef /Root 1 0 R /Size 7 /W [1 4 2]"
    if predict:
        attrs += b" /DecodeParms << /Predictor 12 /Columns 7 >>"
    obj(6, stream(compressed(data, xref_padding), attrs))
    pdf.extend(b"startxref\n%d\n%%%%EOF\n" % start)
    return pdf


@unittest.skipUnless(CARGO, "requires Cargo")
class StreamBudget(unittest.TestCase):
    def test_incremental_revision_preserves_earlier_compressed_page(self):
        # An older xref may omit /Type. Only the page content is replaced.
        base = document().replace(b"/Type /XRef", b" " * len(b"/Type /XRef"))
        prev = int(base.rsplit(b"startxref", 1)[1].split()[0])
        updated = stream(zlib.compress(b"1 w 25 30 m 120 30 l S"), b"")
        patch = b"4 0 obj\n" + updated + b"\nendobj\n"
        trailer = (b"xref\n4 1\n%010d 00000 n \ntrailer\n<< /Size 7 /Root 1 0 R /Prev %d >>\n"
                   b"startxref\n%d\n%%%%EOF\n") % (len(base), prev, len(base) + len(patch))
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            before, after = root / "before.pdf", root / "after.pdf"
            before.write_bytes(document())
            after.write_bytes(base + patch + trailer)
            pts = [[0, 0], [100, 0], [0, 100]]
            controls = root / "controls.json"
            controls.write_text(json.dumps(dict(reference=pts, generated=pts, tolerance_pt=0.1)))
            proc = subprocess.run([build_binary("ac-tools"), "pdf-overlay", before, after, controls, root / "out"],
                                  capture_output=True, text=True, timeout=10)
            self.assertEqual(proc.returncode, 2, proc.stderr)
            status = json.loads(proc.stdout)
            self.assertTrue(status["ok"], status)
            self.assertEqual((status["missing"], status["extra"]), (1, 1))

    def test_structural_streams(self):
        tool = build_binary("ac-tools")
        mib = 1024 * 1024
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pdf = root / "input.pdf"
            ref = root / "reference.pdf"
            ref.write_bytes(document())
            points = [[0, 0], [100, 0], [0, 100]]
            control = root / "controls.json"
            control.write_text(json.dumps(dict(reference=points, generated=points, tolerance_pt=0.1)))
            for i, (a, b) in enumerate([(0, 0), (96, 0), (0, 96), (33, 32)]):
                with self.subTest(object_mib=a, xref_mib=b):
                    pdf.write_bytes(document(a * mib, b * mib, predict=i == 0))
                    dest = root / str(i)
                    proc = subprocess.run([tool, "pdf-overlay", ref, pdf, control, dest],
                                          timeout=45, text=True, capture_output=True)
                    self.assertEqual(proc.returncode, 0 if i == 0 else 2, proc.stderr + proc.stdout)
                    report = json.loads(proc.stdout)
                    self.assertEqual(report["ok"], i == 0)
                    if i:
                        self.assertIn("limit", report["error"].lower())
                        self.assertFalse(dest.exists())
                    else:
                        self.assertTrue(report["drawing_accepted"])
