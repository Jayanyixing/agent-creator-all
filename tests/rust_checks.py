"""Build test executables from this checkout only, never as an import side effect."""
from __future__ import annotations

import functools
import json
import os
from pathlib import Path
import shutil
import subprocess
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
_DEFAULT_SKILL = "skills/agent-creator-win" if os.name == "nt" else "skills/agent-creator-mac"
_SKILL_OVERRIDE = os.environ.get("AGENT_CREATOR_SKILL_DIR")
SKILL = (
    (ROOT / _SKILL_OVERRIDE).resolve()
    if _SKILL_OVERRIDE
    else ROOT / _DEFAULT_SKILL
)
CARGO = shutil.which("cargo")
CRATES = {
    "ac-tools": SKILL / "rust/ac-tools",
    "cad-dxf-rs": SKILL / "rust/cad-dxf-rs",
    "photoshop-mcp-rs": SKILL / "rust/photoshop-mcp-rs",
    "sketchup-mcp-rs": SKILL / "mcp/sketchup",
}
AC_NATIVE = bool(CARGO) and os.environ.get("AC_TOOLS_DISABLE") != "1"
AC_MODES = ("0", "1") if AC_NATIVE else ("1",)
SKP_NATIVE = bool(CARGO) and os.environ.get("SKP_AUDIT_FORCE_PYTHON") != "1"


def cargo(name: str, action: str, *options: str) -> str:
    if not CARGO:
        raise unittest.SkipTest("requires cargo on PATH")
    args = [CARGO, action, "--manifest-path", str(CRATES[name] / "Cargo.toml")]
    if action != "fmt":
        args.append("--locked")
    result = subprocess.run([*args, *options], cwd=ROOT, capture_output=True, text=True, timeout=360)
    if result.returncode:
        raise AssertionError(f"{name} cargo {action} failed\n{result.stdout}\n{result.stderr}")
    return result.stdout


@functools.lru_cache(maxsize=None)
def build_binary(name: str) -> Path:
    # Cargo reports the actual path even with CARGO_TARGET_DIR, a custom target,
    # or a cached build. Do not guess a path or fall back after a build failure.
    output = cargo(name, "build", "--bin", name, "--message-format=json-render-diagnostics")
    for line in output.splitlines():
        event = json.loads(line)
        if (event.get("reason") == "compiler-artifact" and event["target"]["name"] == name
                and event.get("executable")):
            path = Path(event["executable"])
            if path.is_file() and os.access(path, os.X_OK):
                return path
    raise AssertionError(f"cargo did not produce an executable for {name}")


class TestBinary(os.PathLike):
    """Shared path for modules that import a binary before unittest setup runs."""
    __test__ = False

    def __init__(self, name: str):
        self.name = name

    def __fspath__(self):
        return str(build_binary(self.name))

    __str__ = __fspath__


def _bind(**values):
    context = patch.dict(os.environ, values)
    context.start()
    unittest.addModuleCleanup(context.stop)


def bind_ac_tools():
    if AC_NATIVE:
        _bind(AC_TOOLS_BIN=str(build_binary("ac-tools")), AC_TOOLS_DISABLE="0")
    else:
        _bind(AC_TOOLS_DISABLE="1")


def bind_sketchup():
    if SKP_NATIVE:
        _bind(SKETCHUP_MCP_RS_BIN=str(build_binary("sketchup-mcp-rs")), SKP_AUDIT_FORCE_PYTHON="0")
    else:
        _bind(SKP_AUDIT_FORCE_PYTHON="1")
