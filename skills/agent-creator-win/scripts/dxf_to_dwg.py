#!/usr/bin/env python3
"""Headless DXF -> DWG converter for macOS via AutoCAD's AcCoreConsole."""

from __future__ import annotations

import argparse
import glob
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
from pathlib import Path


def _find_ac_tools() -> Path | None:
    if os.environ.get("AC_TOOLS_DISABLE") == "1":
        return None
    env_bin = os.environ.get("AC_TOOLS_BIN")
    if env_bin is not None:
        raw = env_bin.strip()
        p = Path(env_bin).expanduser()
        if _is_dir_like(raw) or not (p.is_file() and os.access(str(p), os.X_OK)):
            raise RuntimeError(f"AC_TOOLS_BIN is not an executable file: {env_bin!r}")
        return p.resolve()
    exe_names = ("ac-tools.exe", "ac-tools") if os.name == "nt" else ("ac-tools",)
    # All clients share one installation. Prefer it over stale per-client builds.
    for base in (Path.home() / ".local/bin",
                 Path(__file__).resolve().parents[1] / "rust/ac-tools/dist"):
        for name in exe_names:
            candidate = base / name
            if candidate.is_file() and os.access(candidate, os.X_OK):
                return candidate
    return None


def _dispatch_ac_tools(argv: list[str]) -> int | None:
    try:
        bin_path = _find_ac_tools()
    except RuntimeError as exc:
        print(json.dumps({"status": "error", "reason": str(exc)}, ensure_ascii=False, indent=2))
        sys.stderr.write(f"{exc}\n")
        return 2
    if bin_path is None:
        return None
    if sys.stdout is sys.__stdout__ and sys.stderr is sys.__stderr__:
        return subprocess.run([str(bin_path), "dxf-to-dwg", *argv]).returncode
    proc = subprocess.run([str(bin_path), "dxf-to-dwg", *argv], capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.stdout:
        sys.stdout.write(proc.stdout)
    if proc.stderr:
        sys.stderr.write(proc.stderr)
    return proc.returncode

DWG_HEADERS = {"R14": b"AC1014", "2000": b"AC1015", "2004": b"AC1018", "2007": b"AC1021",
               "2010": b"AC1024", "2013": b"AC1027", "2018": b"AC1032"}
DWG_VERSIONS = set(DWG_HEADERS)


def find_accoreconsole() -> str:
    """Return ACCORECONSOLE_BIN, or the newest AutoCAD for Mac AcCoreConsole binary."""
    env_bin = os.environ.get("ACCORECONSOLE_BIN")
    if env_bin is not None:
        raw = env_bin.strip()
        if _is_dir_like(raw) or not os.access(raw, os.X_OK) or not Path(raw).is_file():
            raise FileNotFoundError(f"ACCORECONSOLE_BIN is not an executable file: {env_bin}")
        return raw
    if os.name == "nt":
        matches: list[str] = []
        for root_env in ("ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"):
            pf = os.environ.get(root_env)
            if pf:
                matches.extend(glob.glob(str(Path(pf) / "Autodesk" / "AutoCAD *" / "accoreconsole.exe")))
        matches = sorted(set(matches), reverse=True)
        if not matches:
            raise FileNotFoundError(
                r"accoreconsole.exe not found under %ProgramFiles%\Autodesk\AutoCAD *; set ACCORECONSOLE_BIN"
            )
        return matches[0]
    pattern = "/Applications/Autodesk/AutoCAD */AutoCAD *.app/Contents/Helpers/AcCoreConsole.app/Contents/MacOS/AcCoreConsole"
    matches = sorted(glob.glob(pattern), reverse=True)
    if not matches:
        raise FileNotFoundError(
            "AcCoreConsole not found under /Applications/Autodesk/AutoCAD */; set ACCORECONSOLE_BIN"
        )
    return matches[0]


def _decode_console_bytes(raw: bytes) -> str:
    if raw.startswith(b"\xff\xfe"):
        return raw[2:].decode("utf-16-le", errors="replace")
    if os.name == "nt" and len(raw) >= 4 and len(raw) % 2 == 0:
        sample = raw[:256]
        odd_zeros = sum(1 for b in sample[1::2] if b == 0)
        even_zeros = sum(1 for b in sample[0::2] if b == 0)
        if odd_zeros * 4 >= len(sample) and even_zeros == 0:
            return raw.decode("utf-16-le", errors="replace").lstrip("\ufeff")
    return raw.decode("utf-8", errors="replace")


def run_console(console: str, drawing: Path, script: Path, workdir: Path, readonly: bool, timeout: int) -> str:
    """Execute AcCoreConsole in an isolated working directory and return stdout."""
    cmd = [console, "/i", str(drawing), "/s", str(script)]
    if readonly:
        cmd.append("/readonly")
    with subprocess.Popen(
        cmd,
        cwd=str(workdir),
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        start_new_session=os.name == "posix",
    ) as proc:
        try:
            raw_output, _ = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            # An exited but unreaped console can still have helpers writing
            # to its inherited pipes. Signal the isolated group before wait.
            if os.name == "posix" and proc.returncode is None and proc.pid > 1 and proc.pid != os.getpgrp():
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except OSError:
                    proc.kill()
            else:
                proc.kill()
            raise
        output = _decode_console_bytes(raw_output or b"")
        if proc.returncode != 0:
            tail = output[-800:] if output else "(no output)"
            raise RuntimeError(f"AcCoreConsole failed (rc={proc.returncode}):\n{tail}")
        return output


# Leading/trailing newlines separate values from the command echoed by AutoCAD.
READBACK = r"""(princ (strcat "\n__CAD_INSUNITS=" (itoa (getvar "INSUNITS")) "\n"))
(princ (strcat "\n__CAD_TOTAL=" (itoa (if (setq _ss (ssget "_X")) (sslength _ss) 0)) "\n"))
(princ (strcat "\n__CAD_MODEL=" (itoa (if (setq _ss (ssget "_X" '((410 . "Model")))) (sslength _ss) 0)) "\n"))
(setq _count 0)
(foreach _p (dictsearch (namedobjdict) "ACAD_LAYOUT") (if (= (car _p) 3) (progn (setq _count (1+ _count)) (princ (strcat "\n__CAD_LAYOUT=" (cdr _p) "\n")))))
(princ (strcat "\n__CAD_LAYOUT_COUNT=" (itoa _count) "\n"))
"""


def readback(output: str) -> dict:
    output = output.replace("\r\n", "\n")
    counts = {}
    for marker, key in (("INSUNITS", "insunits"), ("TOTAL", "total_entities"),
                        ("MODEL", "model_entities"), ("LAYOUT_COUNT", "layout_count")):
        match = re.search(rf"^__CAD_{marker}=([0-9]+)$", output, re.MULTILINE)
        if not match:
            raise RuntimeError(f"Missing {marker} in AutoCAD readback")
        counts[key] = int(match[1])
    layouts = re.findall(r"^__CAD_LAYOUT=([^\r\n]+)$", output, re.MULTILINE)
    names = {name.casefold() for name in layouts}
    if "model" not in names or len(names) != counts.pop("layout_count"):
        raise RuntimeError(f"Incomplete AutoCAD layout readback: {layouts!r}")
    return dict(counts, layouts=layouts)


def _stage_siblings(src: Path, dst: Path, work: Path) -> None:
    """Expose sibling data files for both passes without copying entire projects."""
    excluded = [src.stat()]
    if dst.exists():
        excluded.append(dst.stat())
    for path in src.parent.iterdir():
        if (path.name.startswith(".") or path.name.lower() in {"in.dxf", "out.dwg"}
                or path.suffix.lower() not in {".dwg", ".dxf", ".ctb", ".stb"}):
            continue
        meta = path.lstat()
        if stat.S_ISREG(meta.st_mode) and not any(os.path.samestat(meta, m) for m in excluded):
            target = work / path.name
            if os.name == "nt":
                try:
                    os.link(path, target)
                except OSError:
                    shutil.copy2(path, target)
            else:
                target.symlink_to(path)


class VersionMismatch(RuntimeError):
    def __init__(self, version, expected, actual):
        self.fields = dict(requested_version=version, expected_magic=expected.decode("ascii"),
                           actual_magic=actual.decode("ascii", "replace"))
        super().__init__(f"DWG version mismatch: expected {expected!r}, got {actual!r}")


def _is_dir_like(raw: str) -> bool:
    return not raw or raw.endswith(("/", "\\", os.sep, "/.", "/..", "\\.", "\\..")) or raw in (".", "..")


def _resolve_output_parent(parent: Path) -> Path:
    def _walk(base: Path, target: Path, links: list[int]) -> Path:
        parts = target.parts
        for idx, part in enumerate(parts):
            if idx == 0 and (part in ("/", os.sep) or (target.is_absolute() and part == target.anchor)):
                base = Path(part)
                continue
            if part in ("", "."):
                continue
            if part == "..":
                try:
                    st = os.lstat(base)
                except FileNotFoundError:
                    base = base.parent
                    continue
                except OSError as exc:
                    raise ValueError(f"Invalid output parent '{base}': {exc}") from exc
                if stat.S_ISLNK(st.st_mode):
                    try:
                        mst = os.stat(base)
                    except OSError as exc:
                        raise ValueError(f"Cannot traverse symlink '{base}': {exc}") from exc
                    if not stat.S_ISDIR(mst.st_mode):
                        raise ValueError(f"Not a directory: '{base}'")
                    try:
                        canon = base.resolve(strict=True)
                        os.lstat(canon / "..")
                    except OSError as exc:
                        raise ValueError(f"Cannot traverse '{base}': {exc}") from exc
                    base = canon.parent
                elif not stat.S_ISDIR(st.st_mode):
                    raise ValueError(f"Not a directory: '{base}'")
                else:
                    try:
                        os.lstat(base / "..")
                    except OSError as exc:
                        raise ValueError(f"Cannot traverse '{base}': {exc}") from exc
                    base = base.parent
                continue
            try:
                st = os.lstat(base)
            except FileNotFoundError:
                st = None
            except OSError as exc:
                raise ValueError(f"Invalid output parent '{base}': {exc}") from exc
            if st is not None:
                if stat.S_ISLNK(st.st_mode):
                    try:
                        mst = os.stat(base)
                    except OSError as exc:
                        raise ValueError(f"Cannot traverse symlink '{base}': {exc}") from exc
                    if not stat.S_ISDIR(mst.st_mode):
                        raise ValueError(f"Not a directory: '{base}'")
                elif not stat.S_ISDIR(st.st_mode):
                    raise ValueError(f"Not a directory: '{base}'")
            base = base / part
            try:
                st2 = os.lstat(base)
            except FileNotFoundError:
                continue
            except OSError as exc:
                raise ValueError(f"Invalid output parent '{base}': {exc}") from exc
            if stat.S_ISLNK(st2.st_mode):
                if links[0] <= 0:
                    raise ValueError(f"Too many symlink levels in '{parent}'")
                try:
                    os.stat(base)
                except OSError as exc:
                    raise ValueError(f"Cannot traverse symlink '{base}': {exc}") from exc
                links[0] -= 1
                base = _walk(base.parent, Path(os.readlink(base)), links)
            else:
                try:
                    base = base.resolve(strict=True)
                except OSError:
                    pass
        return base

    resolved = _walk(Path.cwd().resolve(), parent.expanduser(), [40])
    try:
        st_final = os.lstat(resolved)
    except FileNotFoundError:
        return resolved
    if stat.S_ISLNK(st_final.st_mode):
        try:
            mst = os.stat(resolved)
        except OSError as exc:
            raise ValueError(f"Cannot traverse symlink '{resolved}': {exc}") from exc
        if not stat.S_ISDIR(mst.st_mode):
            raise ValueError(f"Not a directory: '{resolved}'")
        return resolved.resolve(strict=True)
    if not stat.S_ISDIR(st_final.st_mode):
        raise ValueError(f"Not a directory: '{resolved}'")
    return resolved


def dxf_to_dwg(src_dxf: Path | str, dst_dwg: Path | str, version: str = "2018", verify: bool = True, timeout: int = 120) -> dict:
    """Convert src_dxf to native DWG atomically using isolated temp staging."""
    if isinstance(src_dxf, str) and _is_dir_like(src_dxf):
        raise IsADirectoryError(src_dxf)
    if isinstance(dst_dwg, str) and _is_dir_like(dst_dwg):
        raise IsADirectoryError(dst_dwg)
    src_dxf = Path(src_dxf)
    dst_dwg = Path(dst_dwg)
    if dst_dwg.suffix.lower() != ".dwg":
        raise ValueError(f"Expected a .dwg output path: {dst_dwg}")
    try:
        src_exp = src_dxf.expanduser()
        os.stat(src_exp)
        src_dxf = src_exp.resolve(strict=True)
    except OSError as exc:
        raise FileNotFoundError(f"Input DXF not found: {src_dxf}") from exc
    dst_dwg = dst_dwg.expanduser()
    dst_parent = _resolve_output_parent(dst_dwg.parent if str(dst_dwg.parent) else Path("."))
    dst_dwg = dst_parent / dst_dwg.name
    if not 1 <= timeout <= 3600:
        raise ValueError("Timeout must be 1 to 3600 seconds")
    if not src_dxf.is_file():
        raise FileNotFoundError(f"Input DXF not found: {src_dxf}")
    if dst_dwg.exists() and src_dxf.samefile(dst_dwg):
        raise ValueError("DXF input and DWG output must be different files")
    if dst_dwg.is_symlink() and not dst_dwg.exists():
        raise ValueError("Output is a dangling symlink")
    if dst_dwg.is_dir():
        raise IsADirectoryError(dst_dwg)
    if version not in DWG_VERSIONS:
        raise ValueError(f"Unsupported DWG version {version!r}; expected one of {sorted(DWG_VERSIONS)}")

    console = find_accoreconsole()
    # Stage pure-ASCII paths inside TemporaryDirectory so CJK/spaces, existing targets,
    # and AcCoreConsole's working-dir *.log files never touch the project directory.
    with tempfile.TemporaryDirectory(prefix="cadmac_d2d_") as tmp:
        tmp_dir = Path(tmp)
        tmp_in = tmp_dir / "in.dxf"
        tmp_out = tmp_dir / "out.dwg"
        save_scr = tmp_dir / "save.scr"
        shutil.copy2(src_dxf, tmp_in)
        _stage_siblings(src_dxf, dst_dwg, tmp_dir)
        output_literal = json.dumps(tmp_out.as_posix(), ensure_ascii=False)
        save_scr.write_text((READBACK if verify else "") + f'(command "_.SAVEAS" "{version}" {output_literal})\n_.QUIT\n', encoding="utf-8")

        conv_out = run_console(console, tmp_in, save_scr, tmp_dir, readonly=False, timeout=timeout)
        if not tmp_out.is_file() or tmp_out.stat().st_size == 0:
            raise RuntimeError(f"SAVEAS did not produce DWG:\n{conv_out[-800:]}")
        with tmp_out.open("rb") as stream:
            magic = stream.read(6)
        if magic != DWG_HEADERS[version]:
            raise VersionMismatch(version, DWG_HEADERS[version], magic)

        summary = {"version_magic": magic.decode("ascii", "replace"), "bytes": tmp_out.stat().st_size}
        if verify:
            v_scr = tmp_dir / "verify.scr"
            source = readback(conv_out)
            v_scr.write_text(READBACK + "_.QUIT\n", encoding="utf-8")
            result = readback(run_console(console, tmp_out, v_scr, tmp_dir, readonly=True, timeout=timeout))
            # A plain SAVEAS keeps the database: units, layouts and entity counts must all survive.
            changed = [key for key in ("insunits", "total_entities", "model_entities") if source[key] != result[key]]
            if set(source["layouts"]) != set(result["layouts"]):
                changed.append("layouts")
            if changed:
                raise RuntimeError(f"DWG readback differs in {changed}: DXF={source!r}, DWG={result!r}")
            summary["source"] = source
            summary.update(result)

        dst_dwg.parent.mkdir(parents=True, exist_ok=True)
        # Stage on the destination volume; a failed cross-volume copy leaves the old DWG intact.
        with tempfile.TemporaryDirectory(dir=dst_dwg.parent, prefix=".cadmac-") as staging:
            staged = Path(staging) / "delivery.dwg"
            shutil.move(str(tmp_out), str(staged))
            os.replace(staged, dst_dwg)

    summary["output"] = str(dst_dwg)
    return summary


def main() -> int:
    dispatched = _dispatch_ac_tools(sys.argv[1:])
    if dispatched is not None:
        return dispatched
    ap = argparse.ArgumentParser(description="Headless DXF to DWG via macOS AutoCAD AcCoreConsole.")
    ap.add_argument("input_dxf")
    ap.add_argument("output_dwg", nargs="?")
    ap.add_argument("--version", default="2018", choices=sorted(DWG_VERSIONS))
    ap.add_argument("--no-verify", action="store_true")
    ap.add_argument("--timeout", type=int, default=120)
    args = ap.parse_args()

    # Exit codes match dxf_qa.py and delivery_version.py: 0 done, 1 conversion or readback failed,
    # 2 input or environment problem. A failure never replaces an existing DWG.
    try:
        if _is_dir_like(args.input_dxf):
            raise IsADirectoryError(args.input_dxf)
        out = args.output_dwg if args.output_dwg is not None else Path(args.input_dxf).with_suffix(".dwg")
        info = dxf_to_dwg(args.input_dxf, out, version=args.version, verify=not args.no_verify, timeout=args.timeout)
        result, code = dict(info, status="ok", verified=not args.no_verify), 0
    except (ValueError, FileNotFoundError, IsADirectoryError) as exc:
        result, code = {"status": "error", "reason": f"{type(exc).__name__}: {exc}"}, 2
    except VersionMismatch as exc:
        result, code = {"status": "failed", "reason": str(exc), **exc.fields}, 1
    except (RuntimeError, OSError, subprocess.TimeoutExpired) as exc:
        result, code = {"status": "failed", "reason": f"{type(exc).__name__}: {exc}"}, 1
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return code


if __name__ == "__main__":
    sys.exit(main())
