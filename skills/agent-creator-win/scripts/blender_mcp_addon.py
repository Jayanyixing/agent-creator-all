#!/usr/bin/env python3
# /// script
# requires-python = ">=3.10"
# dependencies = ["mcp-for-blender==2.5.2"]
# ///
"""Check or explicitly install the matching macOS live bridge, preserving port 9877."""
import argparse
from importlib import metadata
import json
import os
from pathlib import Path
import re
import shutil
import tempfile

PORT = 9877


def version(source, name="ADDON_PROTOCOL_VERSION"):
    match = re.search(rf"^{name}\s*=\s*(\d+)\s*$", source, re.MULTILINE)
    if not match:
        raise ValueError(f"Missing {name}. Refusing to modify an unknown add-on.")
    return int(match[1])


def bundle():
    dist = metadata.distribution("mcp-for-blender")
    root = Path(dist.locate_file("blender_mcp"))
    expected = version((root / "addon_manager.py").read_text(), "EXPECTED_ADDON_PROTOCOL_VERSION")
    source = (root / "bundled/addon.py").read_text()
    if version(source) != expected:
        raise ValueError("Mismatched server and add-on in Python package")
    for pattern in ("port=9876", "default=9876"):
        if source.count(pattern) != 1:
            raise ValueError("Unexpected port defaults. Inspect the package before upgrading.")
        source = source.replace(pattern, pattern.replace("9876", str(PORT)))
    compile(source, "blender_mcp.py", "exec")
    return dist.version, source


def destination(path):
    """Resolve links in the selected profile and find other profiles using this file."""
    # Reject non-directory intermediate ancestors (e.g. `<profile>/scripts` is a regular file)
    # before `Path.resolve()` / `exists()` swallow ENOTDIR.
    for anc in reversed(path.parents):
        try:
            st = os.stat(anc)
        except FileNotFoundError:
            continue
        except OSError as exc:
            raise ValueError(f"Invalid add-on ancestor '{anc}': {exc}") from exc
        if not os.path.isdir(anc):
            raise ValueError(f"Add-on parent ancestor is not a directory: '{anc}'")
    try:
        resolved = path.resolve()
    except (OSError, RuntimeError) as exc:
        raise ValueError(f"Cannot resolve add-on path '{path}': {exc}") from exc
    profiles = []
    redirected = path.parent.is_symlink()
    if path.parent.parts[-2:] == ("scripts", "addons"):
        profile = path.parents[2]
        redirected = redirected or profile.is_symlink() or (profile / "scripts").is_symlink()
        try:
            siblings = list(profile.parent.iterdir())
        except OSError:
            siblings = []
        for sibling in siblings:
            if re.fullmatch(r"\d+\.\d+", sibling.name):
                candidate = sibling / "scripts/addons" / path.name
                try:
                    if candidate.resolve() == resolved:
                        profiles.append(sibling.name)
                except (OSError, RuntimeError):
                    continue
    return {"resolved_file": str(resolved), "affected_profiles": sorted(profiles),
            "requires_shared_target": redirected or len(profiles) > 1}


def sync(path, source, apply, backups, *, shared_target=None):
    if path.is_symlink():
        raise ValueError("Refusing to replace a symlink")
    target_info = destination(path)
    resolved = Path(target_info["resolved_file"])
    if resolved.exists() and not resolved.is_file():
        raise ValueError(f"Target add-on path is not a regular file: '{resolved}'")
    old = resolved.read_text() if resolved.exists() else None
    before = None if old is None else version(old)
    target = version(source)
    result = {"file": str(path), **target_info, "installed_protocol": before, "target_protocol": target,
              "target_default_port": PORT, "changed": False, "matches": old == source}
    if not apply or result["matches"]:
        return result
    if (target_info["requires_shared_target"] or shared_target is not None) and shared_target != resolved:
        raise ValueError(f"Shared or redirected add-on. Check the affected profiles and specify "
                         f"--shared-target '{resolved}' to update this file.")
    if before is not None:
        if before > target:
            raise ValueError("Refusing to downgrade a newer add-on")
        if "blendermcp_port" not in old or "bl_info" not in old:
            raise ValueError("Unexpected add-on. Check the installation manually.")
        backups.mkdir(parents=True, exist_ok=True)
        backup = Path(tempfile.mkdtemp(dir=backups, prefix="blender-")) / path.name
        shutil.copy2(resolved, backup)
        result["backup"] = str(backup)
    resolved.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=resolved.parent) as folder:
        tmp = Path(folder) / path.name
        tmp.write_text(source)
        if (path.is_symlink() or destination(path) != target_info
                or (resolved.read_text() if resolved.exists() else None) != old):
            raise RuntimeError("The target changed during installation")
        os.replace(tmp, resolved)
    installed = resolved.read_text()
    result.update(installed_protocol=version(installed), matches=installed == source, changed=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True, help="Blender profile, e.g. 5.3")
    parser.add_argument("--apply", action="store_true", help="Back up and replace this profile's add-on")
    parser.add_argument("--shared-target", type=Path, help="For a shared directory, confirm the exact resolved_file from the preview")
    args = parser.parse_args()
    if not re.fullmatch(r"\d+\.\d+", args.version):
        parser.error("expected major.minor Blender version")
    if os.name == "nt":
        appdata = Path(os.environ.get("APPDATA") or (Path.home() / "AppData/Roaming"))
        base = appdata / "Blender Foundation/Blender" / args.version
        state = Path(os.environ.get("XDG_STATE_HOME") or os.environ.get("LOCALAPPDATA") or (Path.home() / "AppData/Local"))
        backup_dir = state / "agent-creator-win/backups"
    else:
        base = Path.home() / "Library/Application Support/Blender" / args.version
        state = Path(os.environ.get("XDG_STATE_HOME") or Path.home() / ".local/state")
        backup_dir = state / "agent-creator-mac/backups"
    if not base.is_dir():
        parser.error("Blender profile not found")
    package, source = bundle()
    try:
        report = sync(base / "scripts/addons/blender_mcp.py", source, args.apply,
                      backup_dir, shared_target=args.shared_target)
    except ValueError as exc:
        parser.error(str(exc))
    print(json.dumps({"server": package, **report}))
    return 0 if report["matches"] else 3


if __name__ == "__main__":
    raise SystemExit(main())
