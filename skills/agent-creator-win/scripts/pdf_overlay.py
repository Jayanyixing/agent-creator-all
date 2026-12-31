#!/usr/bin/env python3
"""Run the native PDF overlay CLI without loading Python PDF packages."""
import json
import os
from pathlib import Path
import subprocess
import sys


def main(argv):
    try:
        override = os.environ.get("AC_TOOLS_BIN")
        if override is not None:
            raw = override.strip()
            is_dir_like = (not raw or raw.endswith(("/", "\\", os.sep, "/.", "/..", "\\.", "\\..")) or raw in (".", ".."))
            candidates = [] if is_dir_like else [Path(override).expanduser()]
        else:
            exe_names = ("ac-tools.exe", "ac-tools") if os.name == "nt" else ("ac-tools",)
            candidates = [
                base / name
                for base in (Path.home() / ".local/bin",
                             Path(__file__).resolve().parents[1] / "rust/ac-tools/dist")
                for name in exe_names
            ]
        for executable in candidates:
            if executable.is_file() and os.access(executable, os.X_OK):
                return subprocess.run([str(executable.absolute()), "pdf-overlay", *argv]).returncode
        message = (f"AC_TOOLS_BIN is not an executable file: {override!r}" if override is not None
                   else "Install ac-tools or set AC_TOOLS_BIN to the executable path.")
    except (OSError, RuntimeError) as exc:
        message = f"Cannot run ac-tools: {exc}"
    print(json.dumps({"ok": False, "error": message, "review_required": True, "drawing_accepted": False}))
    print(message, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
