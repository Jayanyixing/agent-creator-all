"""Include all four Rust projects in normal unittest discovery."""
import shutil
import unittest

from rust_checks import CARGO, cargo


@unittest.skipUnless(CARGO, "requires cargo on PATH")
class RustCrateTest(unittest.TestCase):
    def check_crate(self, name):
        cargo(name, "fmt", "--", "--check")
        if name == "photoshop-mcp-rs" and not shutil.which("node"):
            cargo(name, "test", "--bins")
            self.skipTest("Photoshop unit tests passed, integration tests require Node.js")
        cargo(name, "test")

    def test_ac_tools(self):
        self.check_crate("ac-tools")

    def test_cad_dxf(self):
        self.check_crate("cad-dxf-rs")

    def test_photoshop(self):
        self.check_crate("photoshop-mcp-rs")

    def test_sketchup(self):
        self.check_crate("sketchup-mcp-rs")


if __name__ == "__main__":
    unittest.main()
