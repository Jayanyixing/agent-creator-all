#!/usr/bin/env python3
"""Run the native PDF overlay CLI without loading Python PDF packages."""
import os
from pathlib import Path
import subprocess
import sys


def main(argv):
    override = os.environ.get("AC_TOOLS_BIN")
    candidates = ([Path(override).expanduser()] if override else []) + [
        Path.home() / ".local/bin/ac-tools",
        Path(__file__).resolve().parents[1] / "rust/ac-tools/dist/ac-tools",
    ]
    for executable in candidates:
        if executable.is_file() and os.access(executable, os.X_OK):
            try:
                return subprocess.run([str(executable.absolute()), "pdf-overlay", *argv]).returncode
            except OSError as exc:
                print(f"Cannot run ac-tools: {exc}", file=sys.stderr)
                return 2
    print("Install ac-tools or set AC_TOOLS_BIN to the executable path.", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
