#!/usr/bin/env python3
"""Run the native reference-to-render comparison, preserving the original CLI."""

import json
import os
from pathlib import Path
import subprocess
import sys


def main(argv=None):
    explicit = os.environ.get("AC_TOOLS_BIN")
    if explicit is not None:
        raw = explicit.strip()
        is_dir_like = (not raw or raw.endswith(("/", "\\", os.sep, "/.", "/..", "\\.", "\\..")) or raw in (".", ".."))
        tool = Path(explicit).expanduser()
        if is_dir_like or not (tool.is_file() and os.access(tool, os.X_OK)):
            error = f"AC_TOOLS_BIN is not executable: {explicit}"
            print(json.dumps({"status": "error", "error": error}), file=sys.stderr)
            return 2
        candidates = [tool]
    else:
        exe_names = ("ac-tools.exe", "ac-tools") if os.name == "nt" else ("ac-tools",)
        candidates = [
            base / name
            for base in (Path.home() / ".local/bin",
                         Path(__file__).resolve().parents[2] / "rust/ac-tools/dist",
                         Path(__file__).resolve().parents[3] / "rust/ac-tools/dist")
            for name in exe_names
        ]
    for tool in candidates:
        if tool.is_file() and os.access(tool, os.X_OK):
            try:
                return subprocess.run([str(tool.resolve()), "img-compare",
                                       *(sys.argv[1:] if argv is None else argv)]).returncode
            except OSError as exc:
                error = str(exc)
                break
    else:
        error = "ac-tools not found. Build rust/ac-tools or set AC_TOOLS_BIN to its executable."
    print(json.dumps({"status": "error", "error": error}), file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
