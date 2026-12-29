"""The AutoCAD headless engine: AcCoreConsole spawned as an isolated child process.

Supports both macOS (AutoCAD for Mac AcCoreConsole.app) and Windows
(accoreconsole.exe). Each call runs inside an isolated scratch directory with
`cwd=wdir` so AutoCAD's `LogFilePath` never pollutes project directories, and
with process-group isolation on POSIX so timeouts cleanly reap child processes
without ever affecting a running Desktop AutoCAD session.

Config:
    CAD_ACCORECONSOLE / ACCORECONSOLE_BIN
        Full path to AcCoreConsole / accoreconsole.exe (auto-detected if unset).
    CAD_WORKDIR
        Root directory for scratch job directories (default: <system temp>/cadmcp).

Self-check:  python accore.py
"""
import glob
import os
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path

sep = os.sep

ACCORE_ENV = "CAD_ACCORECONSOLE"
ACCORE_ENV_ALT = "ACCORECONSOLE_BIN"
WORKDIR_ENV = "CAD_WORKDIR"

IS_WINDOWS = sys.platform == "win32"
IS_MACOS = sys.platform == "darwin"


class ToolError(RuntimeError):
    pass


def default_encoding() -> str:
    """Native console output encoding of AcCoreConsole on this OS."""
    return "utf-16-le" if IS_WINDOWS else "utf-8"


def lisp_escape(text: str) -> str:
    """Escape a string for embedding inside an AutoLISP double-quoted literal."""
    return text.replace("\\", "\\\\").replace('"', '\\"').replace("\r", "\\r").replace("\n", "\\n")


def run(argv, timeout=180, encoding=None, cwd=None, merge_stderr=False, stdin_bytes=None):
    """Run a child command with clean timeout & process-group cleanup.

    Returns (returncode, stdout_text, stderr_text).
    On macOS, AcCoreConsole writes command echo and (princ) output to stderr;
    passing merge_stderr=True combines stderr into stdout so callers can parse
    a single stream across both Windows and macOS.
    """
    enc = encoding or default_encoding()
    cmd = [str(a) for a in argv]
    if not 0 < timeout <= 3600:
        raise ToolError("Timeout must be positive and at most 3600 seconds")
    popen_kwargs = {
        "cwd": str(cwd) if cwd else None,
        "stdin": subprocess.PIPE if stdin_bytes is not None else subprocess.DEVNULL,
        "stdout": subprocess.PIPE,
        "stderr": subprocess.STDOUT if merge_stderr else subprocess.PIPE,
    }
    if not IS_WINDOWS:
        popen_kwargs["start_new_session"] = True

    try:
        proc = subprocess.Popen(cmd, **popen_kwargs)
    except OSError as e:
        raise ToolError(f"cannot run {cmd[0]}: {e}") from e

    try:
        raw_out, raw_err = proc.communicate(input=stdin_bytes, timeout=timeout)
    except subprocess.TimeoutExpired as e:
        _terminate_process_tree(proc)
        proc.wait()
        for pipe in (proc.stdin, proc.stdout, proc.stderr):
            if pipe:
                pipe.close()
        raise ToolError(f"{cmd[0]} did not finish within {timeout}s") from e

    out_text = (raw_out or b"").decode(enc, "replace")
    err_text = "" if merge_stderr else (raw_err or b"").decode(enc, "replace")
    return proc.returncode, out_text, err_text


def _terminate_process_tree(proc: subprocess.Popen) -> None:
    """Stop the private session before reaping its leader on a timeout."""
    if proc.returncode is not None:
        return
    # Do not poll first. A helper can inherit a pipe and outlive the leader.
    # The unreaped leader pins the pid until after we signal its group.
    if not IS_WINDOWS and proc.pid > 1 and proc.pid != os.getpgrp():
        try:
            os.killpg(proc.pid, signal.SIGKILL)
            return
        except OSError:
            pass
    try:
        proc.kill()
    except OSError:
        pass


def write_file(path, data: bytes) -> int:
    """Write bytes to a path. Creates parent directories."""
    p = Path(path)
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_bytes(data)
    return len(data)


def read_file(path) -> bytes:
    """Read bytes from a path."""
    try:
        return Path(path).read_bytes()
    except OSError as e:
        raise ToolError(f"cannot read {path}: {e}") from e


def is_dir_like_path(dest_path) -> bool:
    raw = os.fspath(dest_path)
    return not raw or raw.endswith(("/", os.sep, "/.", "/..")) or raw in (".", "..")


def resolve_strict_input(path_like) -> Path:
    """Enforce kernel POSIX `os.stat` before `Path.resolve(strict=True)` so macOS never collapses `<regfile>/..`."""
    p = Path(path_like).expanduser()
    os.stat(p)
    return p.resolve(strict=True)


def resolve_output_parent(parent: Path) -> Path:
    """Resolve an output parent dir while rejecting `<regular_file>/..`, dangling symlinks, and symlink loops."""
    import stat as _stat

    def _walk(base: Path, target: Path, links: list[int]) -> Path:
        parts = target.parts
        for idx, part in enumerate(parts):
            if idx == 0 and part in ("/", os.sep):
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
                    raise ToolError(f"Invalid output parent '{base}': {exc}") from exc
                if _stat.S_ISLNK(st.st_mode):
                    try:
                        mst = os.stat(base)
                    except OSError as exc:
                        raise ToolError(f"Cannot traverse symlink '{base}': {exc}") from exc
                    if not _stat.S_ISDIR(mst.st_mode):
                        raise ToolError(f"Not a directory: '{base}'")
                    try:
                        canon = base.resolve(strict=True)
                        os.lstat(canon / "..")
                    except OSError as exc:
                        raise ToolError(f"Cannot traverse '{base}': {exc}") from exc
                    base = canon.parent
                elif not _stat.S_ISDIR(st.st_mode):
                    raise ToolError(f"Not a directory: '{base}'")
                else:
                    try:
                        os.lstat(base / "..")
                    except OSError as exc:
                        raise ToolError(f"Cannot traverse '{base}': {exc}") from exc
                    base = base.parent
                continue
            try:
                st = os.lstat(base)
            except FileNotFoundError:
                st = None
            except OSError as exc:
                raise ToolError(f"Invalid output parent '{base}': {exc}") from exc
            if st is not None:
                if _stat.S_ISLNK(st.st_mode):
                    try:
                        mst = os.stat(base)
                    except OSError as exc:
                        raise ToolError(f"Cannot traverse symlink '{base}': {exc}") from exc
                    if not _stat.S_ISDIR(mst.st_mode):
                        raise ToolError(f"Not a directory: '{base}'")
                elif not _stat.S_ISDIR(st.st_mode):
                    raise ToolError(f"Not a directory: '{base}'")
            base = base / part
            try:
                st2 = os.lstat(base)
            except FileNotFoundError:
                continue
            except OSError as exc:
                raise ToolError(f"Invalid output parent '{base}': {exc}") from exc
            if _stat.S_ISLNK(st2.st_mode):
                if links[0] <= 0:
                    raise ToolError(f"Too many symlink levels in '{parent}'")
                try:
                    os.stat(base)
                except OSError as exc:
                    raise ToolError(f"Cannot traverse symlink '{base}': {exc}") from exc
                links[0] -= 1
                base = _walk(base.parent, Path(os.readlink(base)), links)
            else:
                try:
                    base = base.resolve(strict=True)
                except OSError:
                    pass
        return base

    cwd = Path.cwd().resolve()
    resolved = _walk(cwd, parent.expanduser(), [40])
    try:
        st_final = os.lstat(resolved)
    except FileNotFoundError:
        return resolved
    if _stat.S_ISLNK(st_final.st_mode):
        try:
            mst = os.stat(resolved)
        except OSError as exc:
            raise ToolError(f"Cannot traverse symlink '{resolved}': {exc}") from exc
        if not _stat.S_ISDIR(mst.st_mode):
            raise ToolError(f"Not a directory: '{resolved}'")
        return resolved.resolve(strict=True)
    if not _stat.S_ISDIR(st_final.st_mode):
        raise ToolError(f"Not a directory: '{resolved}'")
    return resolved


def atomic_write_bytes(dest_path, data: bytes) -> dict:
    """Write bytes atomically via a temp file on the destination volume."""
    if is_dir_like_path(dest_path):
        raise ToolError(f"Destination is a directory: {dest_path}")
    dst = Path(dest_path).expanduser()
    parent = resolve_output_parent(dst.parent if str(dst.parent) else Path("."))
    dst = parent / dst.name
    if dst.is_dir():
        raise ToolError(f"Destination is a directory: {dst}")
    dst.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dst.parent, prefix=".cadmcp-") as staging:
        tmp = Path(staging) / dst.name
        tmp.write_bytes(data)
        os.replace(tmp, dst)
    return {"path": str(dst), "bytes": len(data)}


_SAFE_SIBLING_EXTS = {
    ".dwg", ".dxf", ".ctb", ".stb", ".shx", ".ttf", ".otf",
    ".pc3", ".pmp", ".png", ".jpg", ".jpeg", ".tif", ".tiff", ".bmp", ".pdf",
}


def stage_siblings(
    src_file: Path,
    wdir: Path,
    reserved_names: set[str],
    exclude_paths: tuple[Path, ...] = (),
) -> list[str]:
    """Symlink safe regular sibling CAD assets into wdir so relative XREFs, CTBs, and fonts resolve.

    Never symlinks startup scripts (.lsp/.fas/.vlx/.scr/.mnl), directories, symlinks,
    hidden dotfiles, reserved scratch names, or aliases of src_file / excluded outputs.
    """
    staged: list[str] = []
    src_resolved = src_file.resolve()
    parent = src_resolved.parent
    if not parent.is_dir():
        return staged
    excluded_ids: set[tuple[int, int]] = set()
    for p in (src_resolved, *exclude_paths):
        try:
            st = Path(p).stat()
            excluded_ids.add((st.st_dev, st.st_ino))
        except OSError:
            pass
    try:
        entries = list(parent.iterdir())
    except OSError:
        return staged
    # Cap sibling links to avoid flooding scratch dirs in huge shared folders
    for entry in entries[:256]:
        name = entry.name
        if name.startswith(".") or name.lower() in reserved_names:
            continue
        if entry.suffix.lower() not in _SAFE_SIBLING_EXTS:
            continue
        try:
            lmeta = entry.lstat()
        except OSError:
            continue
        if not stat.S_ISREG(lmeta.st_mode):
            continue
        if (lmeta.st_dev, lmeta.st_ino) in excluded_ids:
            continue
        dst = wdir / name
        if dst.exists() or dst.is_symlink():
            continue
        try:
            dst.symlink_to(entry)
            staged.append(name)
        except OSError:
            continue
    return staged


def ping() -> bool:
    """Return True if AcCoreConsole is available on this machine."""
    try:
        find_accoreconsole()
        return True
    except ToolError:
        return False


def find_accoreconsole() -> str:
    """Locate AcCoreConsole on macOS or accoreconsole.exe on Windows.

    Order: explicit env override (CAD_ACCORECONSOLE / ACCORECONSOLE_BIN),
    then OS-native discovery (newest AutoCAD release first).
    """
    for env_name in (ACCORE_ENV, ACCORE_ENV_ALT):
        override = os.environ.get(env_name)
        if override:
            p = Path(override)
            if not p.is_file() or not os.access(p, os.X_OK):
                raise ToolError(f"{env_name}={override} is not an executable file")
            return str(p)

    candidates: set[str] = set()
    if IS_MACOS:
        candidates.update(_macos_accoreconsole())
    elif IS_WINDOWS:
        candidates.update(str(p) for p in _registry_accoreconsole())
        candidates.update(str(p) for p in _glob_accoreconsole())

    found = sorted(candidates, reverse=True)
    if not found:
        if IS_MACOS:
            raise ToolError(
                "AcCoreConsole not found under /Applications/Autodesk/AutoCAD *. "
                f"Install AutoCAD for Mac, or set {ACCORE_ENV} to the binary path."
            )
        raise ToolError(
            "accoreconsole.exe not found. It ships with AutoCAD 2013 and newer; "
            f"install AutoCAD, or set {ACCORE_ENV} to the full path."
        )
    return found[0]


def _macos_accoreconsole():
    pattern = (
        "/Applications/Autodesk/AutoCAD */AutoCAD *.app/"
        "Contents/Helpers/AcCoreConsole.app/Contents/MacOS/AcCoreConsole"
    )
    for match in glob.glob(pattern):
        if os.path.isfile(match) and os.access(match, os.X_OK):
            yield match


def _glob_accoreconsole():
    for var in ("ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"):
        root = os.environ.get(var)
        if root and Path(root).is_dir():
            yield from Path(root).glob("Autodesk/AutoCAD */accoreconsole.exe")


def _registry_accoreconsole():
    """HKLM\\SOFTWARE\\Autodesk\\AutoCAD\\<version>\\<product> -> AcadLocation."""
    if not IS_WINDOWS:
        return
    import winreg
    try:
        top = winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Autodesk\AutoCAD")
    except OSError:
        return
    with top:
        for i in range(winreg.QueryInfoKey(top)[0]):
            try:
                with winreg.OpenKey(top, winreg.EnumKey(top, i)) as ver:
                    for j in range(winreg.QueryInfoKey(ver)[0]):
                        with winreg.OpenKey(ver, winreg.EnumKey(ver, j)) as prod:
                            loc, _ = winreg.QueryValueEx(prod, "AcadLocation")
                            p = Path(loc) / "accoreconsole.exe"
                            if p.is_file():
                                yield p
            except OSError:
                continue


def _workroot() -> Path:
    return Path(os.environ.get(WORKDIR_ENV) or tempfile.gettempdir()) / "cadmcp"


def mkwork():
    """Create an isolated pure-ASCII scratch directory for one job."""
    job = uuid.uuid4().hex[:12]
    wdir = _workroot() / job
    wdir.mkdir(parents=True, exist_ok=True)
    return job, str(wdir)


def cleanup(wdir) -> None:
    """Delete a job directory. Refuses to touch anything outside our root."""
    p = Path(wdir).resolve()
    root = _workroot().resolve()
    if p == root or root not in p.parents:
        return
    shutil.rmtree(p, ignore_errors=True)


def kill_orphans() -> None:
    """Windows-only fallback to reap stray accoreconsole.exe processes.

    On macOS/POSIX, `run()` already isolates each job in its own session
    process group and reaps the entire tree cleanly via `os.killpg` without
    touching Desktop AutoCAD or concurrent jobs.
    """
    if not IS_WINDOWS:
        return
    subprocess.run(["taskkill", "/f", "/im", "accoreconsole.exe"],
                   capture_output=True)


def _self_check():
    print("platform:", sys.platform, "default_encoding:", default_encoding())
    print("find_accoreconsole ->", find_accoreconsole())
    assert ping() is True, "AcCoreConsole should be detected on this machine"

    job, wdir = mkwork()
    blob = bytes(range(256)) * 100
    write_file(os.path.join(wdir, "in.dxf"), blob)
    assert read_file(os.path.join(wdir, "in.dxf")) == blob

    # Atomic write round trip
    target = os.path.join(wdir, "atomic.bin")
    atomic_write_bytes(target, blob)
    assert read_file(target) == blob

    # Process-group timeout cleanup check
    try:
        run([sys.executable, "-c", "import time; time.sleep(30)"], timeout=1, cwd=wdir)
        raise AssertionError("expected timeout")
    except ToolError:
        pass

    cleanup(wdir)
    assert not Path(wdir).exists()
    print("accore.py self-check: OK")


if __name__ == "__main__":
    _self_check()
