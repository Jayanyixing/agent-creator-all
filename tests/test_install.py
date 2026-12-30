"""Exercise the installer in an isolated HOME, including old MCP paths."""
from __future__ import annotations

import hashlib
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
OLD = 'cad-creator-mac'
NEW = 'agent-creator-mac'
RUNTIME = Path('mcp/photoshop/node_modules/example/server.js')


@unittest.skipUnless(shutil.which('rsync'), 'installer needs rsync')
class InstallTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name).resolve() / 'Home with spaces'
        self.profile = self.home / '.hermes/profiles/test'
        self.env = dict(os.environ, HOME=str(self.home), HERMES_HOME=str(self.profile),
                        XDG_STATE_HOME=str(self.home / 'state'))
        self.env.pop('CODEX_HOME', None)
        self.codex = self.home / '.codex/skills'
        self.antigravity = self.home / '.gemini/config/skills'

    def seed(self, root, name=OLD):
        skill = root / name
        skill.mkdir(parents=True)
        (skill / 'SKILL.md').write_text(f'---\nname: {name}\n---\n\nlocal {name}', encoding='utf-8')
        runtime = skill / RUNTIME
        runtime.parent.mkdir(parents=True)
        runtime.write_text('installed runtime', encoding='utf-8')
        return skill

    def install(self, *args, code=0, repo=ROOT):
        result = subprocess.run(['bash', str(repo / 'install.sh'), *args], env=self.env,
                                capture_output=True, text=True, timeout=20)
        self.assertEqual(result.returncode, code, result.stdout + result.stderr)
        return result.stdout

    def test_invalid_second_client_leaves_first_unmodified(self):
        first = self.seed(self.codex, NEW)
        problems = ["marker-file", "marker-link", "manifest-fifo", "rust-fifo", "rust-loop"]
        if os.geteuid() != 0:
            problems += ["legacy-inaccessible", "nested-unreadable", "nested-readonly", "unreadable-file",
                         "rust-link", "deep-target", "pycache-file"]
        for case in problems:
            with self.subTest(case=case), tempfile.TemporaryDirectory(dir=self.home) as folder:
                second = self.seed(Path(folder) / "skills", OLD if case == "legacy-inaccessible" else NEW)
                self.env["HERMES_HOME"] = folder
                marker = second / ".migration-pending"
                restricted = None
                if case == "marker-file":
                    marker.write_text("unexpected")
                elif case == "marker-link":
                    marker.symlink_to(second / "SKILL.md")
                elif case == "manifest-fifo":
                    (second / "SKILL.md").unlink()
                    os.mkfifo(second / "SKILL.md")
                elif case.startswith("rust-"):
                    lock = second / "rust/ac-tools/Cargo.lock"
                    lock.parent.mkdir(parents=True)
                    if case == "rust-fifo":
                        os.mkfifo(lock)
                    elif case == "rust-loop":
                        lock.symlink_to(lock)
                    else:
                        restricted = Path(folder) / "private"
                        restricted.write_bytes(b"keep")
                        lock.symlink_to(restricted)
                elif case == "deep-target":
                    restricted = second / "rust/ac-tools/src/nested/target"
                    restricted.mkdir(parents=True)
                elif case == "pycache-file":
                    restricted = second / "__pycache__"
                    restricted.write_bytes(b"keep")
                elif case == "legacy-inaccessible":
                    restricted = second
                elif case == "unreadable-file":
                    restricted = second / "local.txt"
                    restricted.write_bytes(b"keep")
                else:
                    restricted = second / "scripts"
                    restricted.mkdir()
                    (restricted / "local.txt").write_bytes(b"keep")
                if restricted:
                    restricted.chmod(0o555 if case == "nested-readonly" else 0)
                try:
                    self.install("--client", "codex", "--client", "hermes", code=1)
                    self.assertIn("local ", (first / "SKILL.md").read_text())
                    self.assertFalse((self.home / "state").exists())
                    if second.name == OLD:
                        self.assertFalse((second.parent / NEW).exists())
                finally:
                    if restricted:
                        restricted.chmod(0o755)

    @unittest.skipUnless(sys.platform == "darwin", "requires macOS file flags")
    def test_preflights_locked_files_without_blocking_exclusions_or_0444(self):
        first = self.seed(self.codex, NEW)
        second = self.seed(self.profile / "skills", NEW)
        manifest = second / "SKILL.md"
        old = second / "旧说明.md"
        old.write_text("local")
        marker = second / ".migration-pending/.DS_Store"
        marker.parent.mkdir()
        marker.write_bytes(b"metadata")
        args = ("--client", "codex", "--client", "hermes")
        for item, flag in ((manifest, stat.UF_IMMUTABLE), (old, stat.UF_APPEND), (marker, stat.UF_IMMUTABLE)):
            with self.subTest(item=item):
                original = item.stat().st_flags
                try:
                    os.chflags(item, original | flag)
                    self.install(*args, code=1)
                    self.assertTrue(item.stat().st_flags & flag)
                    for skill in (first, second):
                        self.assertIn("local ", (skill / "SKILL.md").read_text())
                    self.assertFalse((self.home / "state").exists())
                finally:
                    os.chflags(item, original)

        manifest.chmod(0o444)
        runtime = second / RUNTIME
        original = runtime.stat().st_flags
        try:
            os.chflags(runtime, original | stat.UF_IMMUTABLE)
            self.install(*args)
            self.assertTrue(runtime.stat().st_flags & stat.UF_IMMUTABLE)
            self.assertEqual(runtime.read_text(), "installed runtime")
            self.assertEqual(manifest.read_bytes(), (ROOT / "skills" / NEW / "SKILL.md").read_bytes())
            self.assertFalse(old.exists())
            self.assertFalse(marker.parent.exists())
        finally:
            os.chflags(runtime, original)

    @unittest.skipUnless(sys.platform == "darwin", "requires macOS ACLs")
    def test_preflights_delete_acl_before_syncing_other_clients(self):
        first = self.seed(self.codex, NEW)
        second = self.seed(self.profile / "skills", NEW)
        manifest = second / "SKILL.md"
        marker = second / ".migration-pending/.DS_Store"
        marker.parent.mkdir()
        marker.write_text("metadata")
        args = ("--client", "codex", "--client", "hermes")
        for item in (manifest, marker):
            with self.subTest(item=item):
                subprocess.run(["chmod", "+a", "everyone deny delete", item], check=True)
                try:
                    self.install(*args, code=1)
                    for skill in (first, second):
                        self.assertIn("local ", (skill / "SKILL.md").read_text())
                    self.assertFalse((self.home / "state").exists())
                finally:
                    subprocess.run(["chmod", "-N", item], check=True)

        # Unrelated ACLs and excluded runtime files must still be allowed.
        runtime = second / RUNTIME
        same = second / "references/client-setup.md"
        same.parent.mkdir()
        shutil.copy2(ROOT / "skills" / NEW / "references/client-setup.md", same)
        finder = second / ".DS_Store"
        finder.write_text("keep")
        keep = (runtime, same, same.parent, finder)
        subprocess.run(["chmod", "+a", "everyone deny delete", *keep], check=True)
        try:
            subprocess.run(["chmod", "+a", "everyone allow read", manifest], check=True)
            self.install(*args)
            self.assertEqual(runtime.read_text(), "installed runtime")
            self.assertEqual(manifest.read_bytes(), (ROOT / "skills" / NEW / "SKILL.md").read_bytes())
        finally:
            subprocess.run(["chmod", "-N", *keep], check=True)

    @unittest.skipUnless(sys.platform == "darwin", "requires macOS file flags")
    def test_append_only_skills_root_blocks_only_legacy_rename(self):
        first = self.seed(self.codex, NEW)
        second = self.seed(self.profile / "skills", OLD)
        root = second.parent
        original = root.stat().st_flags
        args = ("--client", "codex", "--client", "hermes")
        try:
            os.chflags(root, original | stat.UF_APPEND)
            self.install(*args, code=1)
            for skill in (first, second):
                self.assertIn("local ", (skill / "SKILL.md").read_text())
            self.assertFalse((self.home / "state").exists())
            self.assertFalse((second / ".migration-pending").exists())
            self.assertFalse((root / NEW).exists())
        finally:
            os.chflags(root, original)

        # The rename only needs the parent itself, not its other children.
        sibling = root / "unrelated"
        sibling.mkdir()
        original = sibling.stat().st_flags
        try:
            os.chflags(sibling, original | stat.UF_IMMUTABLE)
            self.install("--client", "hermes")
            self.assertTrue((root / NEW / "SKILL.md").is_file())
            self.assertTrue(sibling.stat().st_flags & stat.UF_IMMUTABLE)
        finally:
            os.chflags(sibling, original)

    @unittest.skipUnless(sys.platform == "darwin", "requires macOS file flags")
    def test_fresh_install_in_append_only_skills_root(self):
        self.codex.mkdir(parents=True)
        original = self.codex.stat().st_flags
        try:
            os.chflags(self.codex, original | stat.UF_APPEND)
            self.install("--client", "codex")
            self.assertTrue((self.codex / NEW / "SKILL.md").is_file())
        finally:
            os.chflags(self.codex, original)

    def test_preflights_directory_to_file_with_protected_contents(self):
        first = self.seed(self.codex, NEW)
        for keep in (".DS_Store", "nested/__pycache__/module.pyc", ".migration-pending/note"):
            with self.subTest(keep=keep), tempfile.TemporaryDirectory(dir=self.home) as folder:
                self.env["HERMES_HOME"] = folder
                second = self.seed(Path(folder) / "skills", NEW)
                protected = second / "rust/ac-tools/Cargo.lock" / keep
                protected.parent.mkdir(parents=True)
                protected.write_bytes(b"keep")
                self.install("--client", "codex", "--client", "hermes", code=1)
                self.assertEqual(protected.read_bytes(), b"keep")
                for client in first, second:
                    self.assertIn("local ", (client / "SKILL.md").read_text())
                self.assertFalse((self.home / "state").exists())

    def test_sync_backs_up_and_replaces_unprotected_files_and_directories(self):
        current = self.seed(self.codex, NEW)
        crate = current / "rust/ac-tools"
        (crate / "Cargo.lock").mkdir(parents=True)
        (crate / "Cargo.lock/old").write_bytes(b"old lock")
        (crate / "src").write_bytes(b"old source")
        self.install("--client", "codex")
        source = ROOT / "skills" / NEW / "rust/ac-tools"
        for rel in ("Cargo.lock", "src/main.rs"):
            self.assertEqual((crate / rel).read_bytes(), (source / rel).read_bytes())
        backup, = (self.home / "state").glob(f"{NEW}/backups/*/codex/{NEW}/rust/ac-tools")
        self.assertEqual((backup / "Cargo.lock/old").read_bytes(), b"old lock")
        self.assertEqual((backup / "src").read_bytes(), b"old source")

    def test_rejects_source_fifo_before_sync(self):
        current = self.seed(self.codex, NEW)
        repo = self.home / "repo"
        source = repo / "skills" / NEW
        (source / "rust/ac-tools").mkdir(parents=True)
        shutil.copy2(ROOT / "install.sh", repo / "install.sh")
        shutil.copy2(ROOT / "skills" / NEW / "SKILL.md", source / "SKILL.md")
        os.mkfifo(source / "rust/ac-tools/Cargo.lock")
        self.install("--client", "codex", code=1, repo=repo)
        self.assertIn("local ", (current / "SKILL.md").read_text())
        self.assertFalse((self.home / "state").exists())

    def test_sync_handles_newline_in_rust_source_and_preserves_unrelated_links(self):
        first = self.seed(self.codex, NEW)
        second = self.seed(self.profile / "skills", NEW)
        crate = second / "rust/ac-tools"
        (crate / "src").mkdir(parents=True)
        (crate / "Cargo.toml").write_text("old")
        (crate / "src/test\n.rs").write_text("old source")
        shared = self.home / "shared lock"
        shared.write_text("shared contents")
        (crate / "Cargo.lock").symlink_to(shared)
        (crate / "obsolete").symlink_to(self.home / "missing")
        os.mkfifo(second / RUNTIME.parent / "keep")
        self.install("--client", "codex", "--client", "hermes")
        for skill in (first, second):
            self.assertEqual((skill / "SKILL.md").read_bytes(), (ROOT / "skills" / NEW / "SKILL.md").read_bytes())
        self.assertTrue((second / RUNTIME.parent / "keep").is_fifo())
        self.assertFalse((crate / "Cargo.lock").is_symlink())
        self.assertEqual(shared.read_text(), "shared contents")
        backup, = (self.home / "state").glob(f"{NEW}/backups/*/hermes/{NEW}/rust/ac-tools")
        self.assertEqual((backup / "src/test\n.rs").read_text(), "old source")
        self.assertTrue((backup / "obsolete").is_symlink())

    def test_fingerprints_do_not_follow_linked_directories(self):
        current = self.seed(self.codex, NEW)
        for rel, leaf in (("rust/ac-tools", "src/main.rs"), ("mcp/autocad", "requirements.txt")):
            external = self.home / "external" / rel
            private = external / leaf
            private.parent.mkdir(parents=True)
            (external / "Cargo.toml").write_text("old")
            private.write_text("keep")
            private.chmod(0)
            self.addCleanup(private.chmod, 0o600)
            (current / rel).parent.mkdir(exist_ok=True)
            (current / rel).symlink_to(external)
        self.install("--client", "codex")
        self.assertFalse((current / "rust/ac-tools").is_symlink())
        self.assertFalse((current / "mcp/autocad").is_symlink())

    def test_migrates_old_skill_but_keeps_configured_mcp_path(self):
        old = self.seed(self.codex)
        self.install('--client', 'codex')
        new = self.codex / NEW
        self.assertIn(f'name: {NEW}', (new / 'SKILL.md').read_text())
        ppt = new / 'architecture-ppt-design/SKILL.md'
        self.assertIn('architecture-ppt-design/SKILL.md', (new / 'SKILL.md').read_text())
        self.assertIn('name: architecture-ppt-design', ppt.read_text())
        for relative in ("blender-workbench/scripts/section_probe.py",
                         "blender-reference-scene/scripts/check_dimensions.py",
                         "blender-skills/blender-interchange-qa/scripts/check_export.py"):
            self.assertEqual((new / relative).read_bytes(), (ROOT / "skills" / NEW / relative).read_bytes())
        self.assertFalse((old / 'SKILL.md').exists())
        self.assertEqual((old / RUNTIME).resolve(), new / RUNTIME)
        self.assertEqual((old / RUNTIME).read_text(), 'installed runtime')
        backups = list((self.home / 'state').glob(f'{NEW}/backups/*/codex/{OLD}/SKILL.md'))
        self.assertEqual(len(backups), 1)
        self.assertTrue(backups[0].read_text().endswith(f'local {OLD}'))
        self.install('--client', 'codex')
        self.assertEqual((old / RUNTIME).read_text(), 'installed runtime')

    def test_repairs_interrupted_migration(self):
        old = self.seed(self.codex)
        new = self.codex / NEW
        (old / '.migration-pending').mkdir()
        old.rename(new)  # Simulate interruption directly after the move.
        self.install('--client', 'codex')
        self.assertEqual((old / RUNTIME).resolve(), new / RUNTIME)
        self.assertEqual((old / RUNTIME).read_text(), 'installed runtime')
        self.assertFalse((new / '.migration-pending').exists())

    def test_keeps_shared_node_modules_symlink(self):
        old = self.seed(self.codex)
        modules = old / 'mcp/photoshop/node_modules'
        shared = self.home / 'shared node_modules'
        modules.rename(shared)
        modules.symlink_to(shared, target_is_directory=True)
        self.install('--client', 'codex')
        new_modules = self.codex / NEW / 'mcp/photoshop/node_modules'
        self.assertTrue(new_modules.is_symlink())
        self.assertEqual((old / RUNTIME).read_text(), 'installed runtime')

    def test_refuses_to_overwrite_unknown_directory(self):
        other = self.codex / NEW
        other.mkdir(parents=True)
        (other / 'README.md').write_text('unrelated data', encoding='utf-8')
        self.install('--client', 'codex', code=1)
        self.assertEqual((other / 'README.md').read_text(), 'unrelated data')

    def test_refuses_source_inside_destination(self):
        repo = self.seed(self.codex, NEW)
        checkout_marker = repo / '.git'
        checkout_marker.mkdir()
        shutil.copy2(ROOT / 'install.sh', repo / 'install.sh')
        shutil.copytree(ROOT / 'skills', repo / 'skills')
        self.install('--client', 'codex', code=1, repo=repo)
        self.assertTrue(checkout_marker.is_dir())
        self.assertTrue((repo / 'skills' / NEW / 'SKILL.md').is_file())

    def test_dry_run_lists_migration_without_writing(self):
        old = self.seed(self.antigravity)
        out = self.install('--dry-run')
        self.assertIn(str(old), out)
        self.assertIn(str(self.antigravity / NEW), out)
        self.assertTrue((old / 'SKILL.md').is_file())
        self.assertFalse((self.antigravity / NEW).exists())
        self.assertFalse((self.home / 'state').exists())

    def test_dry_run_preserves_utf8_names_and_escapes_newlines(self):
        self.install('--client', 'codex')
        dst = self.codex / NEW
        names = ('自定义说明.md', 'notes and examples.txt', '文稿\n尾注.md')
        for name in names:
            (dst / name).write_text('local')
        for locale in ('en_US.UTF-8', 'C'):
            with self.subTest(locale=locale):
                self.env['LC_ALL'] = locale
                out = self.install('--dry-run', '--client', 'codex')
                removed = [line for line in out.splitlines() if line.lstrip().startswith('*deleting')]
                self.assertEqual(len(removed), len(names))
                for name in (*names[:2], r'文稿\#012尾注.md'):
                    self.assertTrue(any(line.endswith(name) for line in removed), removed)
        for name in names:
            self.assertEqual((dst / name).read_text(), 'local')
        self.assertFalse((self.home / 'state').exists())

    def test_dry_run_shows_unrelated_dist_and_target(self):
        self.install('--client', 'codex')
        folder = self.codex / NEW / 'example'
        for sub in ('dist','target'):
            (folder/sub).mkdir(parents=True)
            (folder/sub/'extra.txt').write_text('sample')
        out = self.install('--dry-run','--client','codex')
        for sub in ('dist','target'):
            self.assertIn('example/' + sub, out)
            self.assertTrue((folder/sub/'extra.txt').is_file())

    def test_refuses_to_overwrite_if_both_skill_names_already_installed(self):
        old, new = self.seed(self.codex), self.seed(self.codex, NEW)
        self.install('--client', 'codex', code=1)
        self.assertTrue((old / 'SKILL.md').read_text().endswith(f'local {OLD}'))
        self.assertTrue((new / 'SKILL.md').read_text().endswith(f'local {NEW}'))

    def test_fresh_hermes_install_uses_active_profile(self):
        self.install('--client', 'hermes')
        self.assertTrue((self.profile / 'skills' / NEW / 'SKILL.md').is_file())
        self.assertFalse((self.home / '.hermes/skills').exists())

    def test_preserves_autocad_mcp_venv_on_reinstall(self):
        self.install('--client', 'antigravity')
        dst = self.antigravity / NEW
        self.assertTrue((dst / 'mcp/autocad/server.py').is_file())
        self.assertTrue((dst / 'mcp/autocad/bridge/AcMcpBridge.cpp').is_file())
        venv_marker = dst / 'mcp/autocad/.venv/bin/python'
        venv_marker.parent.mkdir(parents=True)
        venv_marker.write_text('preserved venv', encoding='utf-8')
        self.install('--client', 'antigravity')
        self.assertEqual(venv_marker.read_text(encoding='utf-8'), 'preserved venv')

    def test_preserves_all_rust_target_and_dist_and_detects_source_changes(self):
        crates = (
            ('mcp/sketchup', 'sketchup-mcp-rs', 'src/main.rs'),
            ('rust/ac-tools', 'ac-tools', 'src/main.rs'),
            ('rust/cad-dxf-rs', 'cad-dxf-rs', 'src/main.rs'),
            ('rust/photoshop-mcp-rs', 'photoshop-mcp-rs', 'build.rs'),
        )
        local_bin = self.home / '.local/bin'
        local_bin.mkdir(parents=True)
        for _, bin_name, _ in crates:
            fb = local_bin / bin_name
            fb.write_text('#!/bin/sh\nexit 0\n', encoding='utf-8')
            fb.chmod(0o755)

        self.install('--client', 'codex')
        dst = self.codex / NEW

        # Seed local target/ and dist/ artifacts under all 4 crates
        markers = []
        for crate_rel, bin_name, _ in crates:
            self.assertTrue((dst / crate_rel / 'Cargo.toml').is_file())
            self.assertFalse((dst / crate_rel / 'target').exists())
            t_marker = dst / crate_rel / 'target/debug/keep.bin'
            d_marker = dst / crate_rel / f'dist/{bin_name}'
            t_marker.parent.mkdir(parents=True)
            d_marker.parent.mkdir(parents=True)
            t_marker.write_text('keep-target', encoding='utf-8')
            d_marker.write_text('keep-dist', encoding='utf-8')
            markers.extend([t_marker, d_marker])

        # Dry-run should not report target/dist as deletions, and clean reinstall should preserve them & not prompt rebuild
        dry = self.install('--dry-run', '--client', 'codex')
        self.assertNotIn('keep.bin', dry)
        self.assertNotIn('keep-dist', dry)

        out_same = self.install('--client', 'codex')
        self.assertNotIn('build_and_install.sh', out_same)
        self.assertNotIn('rust/build_all.sh', out_same)
        for m in markers:
            self.assertTrue(m.is_file(), f'Artifact was deleted: {m}')

        # Mutate a source/build file in EACH crate -> reinstall MUST prompt that crate's rebuild + build_all.sh
        for crate_rel, _, rel_src in crates:
            target_file = dst / crate_rel / rel_src
            target_file.write_text('// stale source\n', encoding='utf-8')
            out_changed = self.install('--client', 'codex')
            self.assertIn(f'{crate_rel}/build_and_install.sh', out_changed)
            self.assertIn('rust/build_all.sh', out_changed)
            # Re-sync restored clean repo file; next install should be quiet again
            out_clean = self.install('--client', 'codex')
            self.assertNotIn('build_and_install.sh', out_clean)

        # The executable embeds both the Ruby plugin and offline tool definitions.
        for name in ('assets/bridge/su_mcp.rb', 'native_data/tools.json'):
            (dst / 'mcp/sketchup' / name).write_text('old bundled resource')
            out = self.install('--client', 'codex')
            self.assertIn('mcp/sketchup/build_and_install.sh', out)
            self.assertNotIn('rust/ac-tools/build_and_install.sh', out)

        # The child-pipe helper is shared by the three desktop executables.
        (dst / 'rust/pipe_io.rs').write_text('old helper')
        out = self.install('--client', 'codex')
        for crate, _, _ in crates:
            self.assertEqual(f'{crate}/build_and_install.sh' in out, crate != 'rust/ac-tools')

        (dst / 'rust/console_io.rs').write_text('old console helper')
        out = self.install('--client', 'codex')
        for crate, _, _ in crates:
            self.assertEqual(f'{crate}/build_and_install.sh' in out, crate in ('rust/ac-tools', 'rust/cad-dxf-rs'))

        (dst / 'rust/paths.rs').write_text('older path resolver')
        out = self.install('--client', 'codex')
        for crate, _, _ in crates:
            self.assertEqual(f'{crate}/build_and_install.sh' in out, crate != 'rust/photoshop-mcp-rs')

        # Upgrading from an older install that lacks build.rs must succeed under pipefail and prompt rebuild
        (dst / 'mcp/sketchup/build.rs').unlink()
        out_missing_build_rs = self.install('--client', 'codex')
        self.assertIn('mcp/sketchup/build_and_install.sh', out_missing_build_rs)
        self.assertTrue((dst / 'mcp/sketchup/build.rs').is_file())

    def test_build_scripts_publish_from_custom_target_directory(self):
        cargo = self.home / '.cargo/bin/cargo'
        cargo.parent.mkdir(parents=True)
        cargo.write_text("""#!/bin/bash
exec "$TEST_PYTHON" - "$@" <<'STUB'
import json, os, shutil, sys
from pathlib import Path
args = sys.argv[1:]
assert '--locked' in args and '--release' in args
assert '--message-format=json-render-diagnostics' in args
def opt(flag):
    prefix = flag + '='
    for i, a in enumerate(args):
        if a == flag:
            return args[i + 1]
        if a.startswith(prefix):
            return a[len(prefix):]
    raise ValueError(f'{flag!r} is not in list')

crate = Path(opt('--manifest-path')).parent
target = Path(opt('--target-dir'))
assert target == Path(os.environ.get('CARGO_TARGET_DIR', crate / 'target'))
name = args[args.index('--bin') + 1]
mode = os.environ['TEST_OUTPUT']
if mode not in ('default', 'custom'):
    target /= 'aarch64-apple-darwin'
path = target / 'release' / name
print(json.dumps(dict(reason='compiler-artifact', target=dict(name='lib', kind=['lib']), executable=None)))
print(json.dumps(dict(reason='compiler-artifact',
                      target=dict(name='build-script-build', kind=['custom-build'], crate_types=['bin']),
                      executable=None)))
if mode != 'missing':
    path.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(Path.home() / 'new binary', path)
    print(json.dumps(dict(reason='compiler-artifact', target=dict(name=name, kind=['bin']), executable=str(path))))
print(json.dumps(dict(reason='build-finished', success=True)))
STUB
""")
        cargo.chmod(0o755)
        fresh = self.home / "new binary"
        crates = (('mcp/sketchup', 'sketchup-mcp-rs'), ('rust/ac-tools', 'ac-tools'),
                  ('rust/cad-dxf-rs', 'cad-dxf-rs'), ('rust/photoshop-mcp-rs', 'photoshop-mcp-rs'))
        env = dict(self.env, TEST_PYTHON=sys.executable)
        env.pop('CARGO_TARGET_DIR', None)
        for crate, name in crates:
            local = self.home / crate
            stale = local / 'target/release' / name
            stale.parent.mkdir(parents=True)
            stale.write_text("#!/bin/sh\necho stale\n")
            stale.chmod(0o755)
            script = local / 'build_and_install.sh'
            shutil.copyfile(ROOT / 'skills' / NEW / crate / script.name, script)
            outputs = (local / 'dist' / name, self.home / '.local/bin' / name)
            # An explicit target leaves the prior unqualified release binary
            # intact. A successful build without a binary must publish neither.
            for mode in ('default', 'custom', 'target', 'missing'):
                with self.subTest(crate=crate, mode=mode):
                    fresh.write_text(f"#!/bin/sh\necho {mode}\n")
                    fresh.chmod(0o755)
                    run_env = dict(env, TEST_OUTPUT=mode)
                    if mode != 'default':
                        run_env['CARGO_TARGET_DIR'] = str(self.home / 'custom "target"')
                    result = subprocess.run(['bash', str(script)], env=run_env, capture_output=True, timeout=10)
                    if mode == 'missing':
                        self.assertNotEqual(result.returncode, 0)
                    else:
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertNotIn(b'Value at [executable]', result.stderr)
                    expected = 'target' if mode == 'missing' else mode
                    for installed in outputs:
                        self.assertEqual(installed.read_text(), f"#!/bin/sh\necho {expected}\n")

            if sys.platform == "darwin":
                # A locked shared binary must not leave the dist copy at a different version.
                fresh.write_text("#!/bin/sh\necho replacement\n")
                shared = outputs[1]
                original = shared.stat().st_flags
                try:
                    os.chflags(shared, original | stat.UF_IMMUTABLE)
                    result = subprocess.run(["bash", str(script)], env=dict(env, TEST_OUTPUT="default"),
                                            capture_output=True, timeout=10)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertTrue(shared.stat().st_flags & stat.UF_IMMUTABLE)
                    for installed in outputs:
                        self.assertEqual(installed.read_text(), "#!/bin/sh\necho target\n")
                finally:
                    os.chflags(shared, original)
                subprocess.run(["chmod", "+a", "everyone deny delete", shared], check=True)
                try:
                    result = subprocess.run(["bash", str(script)], env=dict(env, TEST_OUTPUT="default"),
                                            capture_output=True, timeout=10)
                    self.assertNotEqual(result.returncode, 0)
                    for installed in outputs:
                        self.assertEqual(installed.read_text(), "#!/bin/sh\necho target\n")
                finally:
                    subprocess.run(["chmod", "-N", shared], check=True)
                subprocess.run(["chmod", "+a", "everyone allow read", shared], check=True)
                shared.chmod(0o444)  # still replaceable by build_all below

        # The aggregate entry point must publish exactly the same artifacts
        # as the four standalone scripts, also with target-specific output.
        all_script = self.home / 'rust/build_all.sh'
        shutil.copyfile(ROOT / 'skills' / NEW / 'rust/build_all.sh', all_script)
        fresh.write_text("#!/bin/sh\necho combined\n")
        local_bin = self.home / '.local/bin'
        with_newline = self.home / 'installed\n'
        local_bin.rename(with_newline)
        local_bin.symlink_to(with_newline, target_is_directory=True)
        result = subprocess.run(['bash', str(all_script)], env=dict(env, TEST_OUTPUT='combined'),
                                check=True, capture_output=True, text=True, timeout=15)
        checksums = [line.split('sha256=')[-1] for line in result.stdout.splitlines() if 'sha256=' in line]
        self.assertEqual(checksums, [hashlib.sha256(fresh.read_bytes()).hexdigest()] * len(crates))
        for crate, name in crates:
            for installed in (self.home / crate / 'dist' / name, self.home / '.local/bin' / name):
                self.assertEqual(installed.read_bytes(), fresh.read_bytes())

    def test_dry_run_is_quiet_for_mtime_but_syncs_same_size_changes(self):
        self.install('--client', 'codex')
        dest = self.codex / NEW
        linked = self.home / '.claude/skills' / NEW
        linked.parent.mkdir(parents=True)
        linked.symlink_to(dest, target_is_directory=True)
        rel = 'rust/cad-dxf-rs/src/mcp.rs'
        src = ROOT / 'skills' / NEW / rel
        dst = dest / rel
        os.utime(dst, (1, 1))
        self.assertEqual(self.install('--dry-run'), '')
        original = src.read_bytes()
        edited = original.replace(b'drawing_preview', b'drawing_PreView', 1)
        self.assertNotEqual(edited, original)
        dst.write_bytes(edited)
        shutil.copystat(src, dst)
        self.assertIn(rel, self.install('--dry-run'))
        self.assertEqual(dst.read_bytes(), edited)
        self.install('--client', 'codex')
        self.assertEqual(dst.read_bytes(), original)
        self.assertEqual(self.install('--dry-run'), '')

    def test_r20_overlap_guard_canonicalizes_missing_skills_dir_under_symlinked_parent(self):
        # Simulate a temporary directory alias where `<repo>/skills` doesn't exist under client root yet.
        with tempfile.TemporaryDirectory() as td:
            real_td = Path(td).resolve()
            alias_parent = real_td / 'alias_parent'
            fake_repo = real_td / 'repo'
            fake_repo.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / 'install.sh', fake_repo / 'install.sh')
            src_skill = fake_repo / 'skills' / 'agent-creator-mac'
            src_skill.mkdir(parents=True, exist_ok=True)
            (src_skill / 'SKILL.md').write_text('---\nname: agent-creator-mac\n---\n', encoding='utf-8')
            # Symlink parent pointing to `fake_repo/skills/agent-creator-mac` where child `skills` does NOT exist yet.
            alias_parent.symlink_to(src_skill)
            env = dict(os.environ, HOME=str(real_td / 'home'), CODEX_HOME=str(alias_parent))
            proc = subprocess.run(
                ['bash', str(fake_repo / 'install.sh'), '--dry-run', '--client', 'codex'],
                env=env, capture_output=True, text=True,
            )
            self.assertNotEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            self.assertIn('源目录与目标重叠', proc.stderr)

    def test_r22_apfs_case_nfd_ghost_dotdot_locked_parent_dash_and_cdpath(self):
        import unicodedata
        with tempfile.TemporaryDirectory() as td:
            real_td = Path(td).resolve()
            # 1. APFS case mismatch + NFD/NFC + nonexistent ghost/.. overlap must be refused without deleting repo!
            for label, dir_name, env_name in [
                ("case", "CodexCase", "codexcase"),
                ("nfd", unicodedata.normalize("NFC", "café_codex"), unicodedata.normalize("NFD", "café_codex")),
                ("ghost", "codex_ghost", "codex_ghost/ghost/.."),
            ]:
                base = real_td / label
                repo_root = base / dir_name / "skills" / "agent-creator-mac"
                inner_src = repo_root / "skills" / "agent-creator-mac"
                inner_src.mkdir(parents=True, exist_ok=True)
                (repo_root / ".git").mkdir(parents=True, exist_ok=True)
                (repo_root / ".git" / "HEAD").write_text("ref: refs/heads/main\n", encoding="utf-8")
                shutil.copy2(ROOT / "install.sh", repo_root / "install.sh")
                (repo_root / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\n", encoding="utf-8")
                (inner_src / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\n", encoding="utf-8")
                env = dict(os.environ, HOME=str(base / "home"), CODEX_HOME=str(base / env_name))
                proc = subprocess.run(
                    ["bash", str(repo_root / "install.sh"), "--client", "codex"],
                    env=env, capture_output=True, text=True,
                )
                self.assertNotEqual(proc.returncode, 0, (label, proc.stdout, proc.stderr))
                self.assertIn("源目录与目标重叠", proc.stderr, (label, proc.stderr))
                self.assertTrue((repo_root / ".git" / "HEAD").is_file(), label)
                self.assertTrue((repo_root / "install.sh").is_file(), label)

            # 2. Locked parent (chmod 000) must fail closed (never rewrite to /sub/skills/...).
            locked = real_td / "locked_parent"
            (locked / "sub").mkdir(parents=True)
            locked.chmod(0o000)
            try:
                env_lock = dict(os.environ, HOME=str(real_td / "h_lock"), CODEX_HOME=str(locked / "sub"))
                p_lock = subprocess.run(
                    ["bash", str(ROOT / "install.sh"), "--dry-run", "--client", "codex"],
                    env=env_lock, capture_output=True, text=True,
                )
                self.assertNotEqual(p_lock.returncode, 0, p_lock.stdout + p_lock.stderr)
                self.assertNotIn("/sub/skills", p_lock.stdout)
            finally:
                locked.chmod(0o755)

            # 3. Leading-dash relative CODEX_HOME and exported CDPATH must not break or inject newlines.
            work_c = real_td / "cwd_test"
            (work_c / "-dash_home").mkdir(parents=True)
            trap_cd = real_td / "cdpath_trap"
            (trap_cd / "rel_codex").mkdir(parents=True)
            env_dash = dict(os.environ, HOME=str(real_td / "h_dash"), CODEX_HOME="-dash_home", CDPATH=str(trap_cd))
            p_dash = subprocess.run(
                ["bash", str(ROOT / "install.sh"), "--dry-run", "--client", "codex"],
                cwd=work_c, env=env_dash, capture_output=True, text=True,
            )
            self.assertEqual(p_dash.returncode, 0, p_dash.stdout + p_dash.stderr)
            self.assertIn("-dash_home/skills/agent-creator-mac", p_dash.stdout)
            self.assertNotIn("cdpath_trap", p_dash.stdout)

            env_cdp = dict(os.environ, HOME=str(real_td / "h_cdp"), CODEX_HOME="rel_codex", CDPATH=str(trap_cd))
            p_cdp = subprocess.run(
                ["bash", str(ROOT / "install.sh"), "--dry-run", "--client", "codex"],
                cwd=work_c, env=env_cdp, capture_output=True, text=True,
            )
            self.assertEqual(p_cdp.returncode, 0, p_cdp.stdout + p_cdp.stderr)
            self.assertNotIn("cdpath_trap", p_cdp.stdout)
            self.assertEqual(len(p_cdp.stdout.strip().splitlines()), 1, p_cdp.stdout)

            # 4. R23 (O1/O2/O3): leading-dash relative script path, duplicate --client backup preservation,
            #    and relative leading-dash HOME/XDG_STATE_HOME upgrade backup.
            dash_parent = real_td / "r23_dash_parent"
            (dash_parent / "skills" / "agent-creator-mac").mkdir(parents=True)
            (dash_parent / "skills" / "agent-creator-mac" / "SKILL.md").write_text(
                "---\nname: agent-creator-mac\n---\nWRONG_PARENT\n", encoding="utf-8"
            )
            (dash_parent / "-dash_repo" / "skills" / "agent-creator-mac").mkdir(parents=True)
            (dash_parent / "-dash_repo" / "skills" / "agent-creator-mac" / "SKILL.md").write_text(
                "---\nname: agent-creator-mac\n---\nRIGHT_DASH_REPO\n", encoding="utf-8"
            )
            shutil.copy2(ROOT / "install.sh", dash_parent / "-dash_repo" / "install.sh")
            (dash_parent / "-dash_home").mkdir(parents=True)
            p_rel_dash = subprocess.run(
                ["bash", "--", "-dash_repo/install.sh", "--client", "claude"],
                cwd=dash_parent,
                env=dict(os.environ, HOME="-dash_home", XDG_STATE_HOME="-dash_state"),
                capture_output=True, text=True,
            )
            self.assertEqual(p_rel_dash.returncode, 0, p_rel_dash.stdout + p_rel_dash.stderr)
            installed_md = dash_parent / "-dash_home" / ".claude" / "skills" / "agent-creator-mac" / "SKILL.md"
            self.assertIn("RIGHT_DASH_REPO", installed_md.read_text(encoding="utf-8"))

            # Upgrade with duplicate --client and relative leading-dash HOME/XDG_STATE_HOME:
            # must deduplicate to 1 client and preserve OLD_V1 in backup!
            installed_md.write_text("---\nname: agent-creator-mac\n---\nOLD_V1_CONTENT\n", encoding="utf-8")
            p_dup = subprocess.run(
                ["bash", "--", "-dash_repo/install.sh", "--client", "claude", "--client", "claude"],
                cwd=dash_parent,
                env=dict(os.environ, HOME="-dash_home", XDG_STATE_HOME="-dash_state"),
                capture_output=True, text=True,
            )
            self.assertEqual(p_dup.returncode, 0, p_dup.stdout + p_dup.stderr)
            self.assertIn("共同步 1 个客户端", p_dup.stdout)
            backups = list((dash_parent / "-dash_state" / "agent-creator-mac" / "backups").glob("*/claude/agent-creator-mac/SKILL.md"))
            self.assertEqual(len(backups), 1, backups)
            self.assertIn("OLD_V1_CONTENT", backups[0].read_text(encoding="utf-8"))

            # Leading-dash relative build_and_install.sh with relative leading-dash HOME must publish into -dash_crate/dist, not $PWD/dist!
            dash_crate = dash_parent / "-dash_crate"
            dash_crate.mkdir()
            shutil.copy2(ROOT / "skills/agent-creator-mac/rust/ac-tools/build_and_install.sh", dash_crate / "build_and_install.sh")
            (dash_crate / "Cargo.toml").write_text("[package]\nname='ac-tools'\nversion='1.0.0'\n", encoding="utf-8")
            stub_bin = dash_parent / "stub_bin"
            stub_bin.mkdir()
            fake_exe = dash_parent / "ac-tools"
            fake_exe.write_text("#!/bin/sh\necho 'ac-tools 1.0.0'\n", encoding="utf-8")
            fake_exe.chmod(0o755)
            stub_cargo = stub_bin / "cargo"
            stub_cargo.write_text(
                f"#!/bin/sh\nprintf '{{\"reason\":\"compiler-artifact\",\"target\":{{\"name\":\"ac-tools\",\"kind\":[\"bin\"]}},\"executable\":\"{fake_exe}\"}}\\n'\n",
                encoding="utf-8",
            )
            stub_cargo.chmod(0o755)
            p_build = subprocess.run(
                ["bash", "--", "-dash_crate/build_and_install.sh"],
                cwd=dash_parent,
                env=dict(os.environ, HOME="-dash_home", PATH=f"{stub_bin}:{os.environ['PATH']}"),
                capture_output=True, text=True,
            )
            self.assertEqual(p_build.returncode, 0, p_build.stdout + p_build.stderr)
            self.assertTrue((dash_crate / "dist" / "ac-tools").is_file())
            self.assertFalse((dash_parent / "dist" / "ac-tools").exists())
            self.assertTrue((dash_parent / "-dash_home" / ".local" / "bin" / "ac-tools").is_file())

            # R24 (O1/O2/O3):
            # 1. APFS case-aliased CODEX_HOME == ~/.CLAUDE must deduplicate to 1 client and keep V1 backup unpoisoned.
            r24_root = real_td / "r24_out"
            r24_home = r24_root / "home"
            r24_state = r24_root / "state"
            claude_skill = r24_home / ".claude" / "skills" / "agent-creator-mac"
            claude_skill.mkdir(parents=True)
            (claude_skill / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD_V1_MARKER\n", encoding="utf-8")
            p_case = subprocess.run(
                ["bash", str(dash_parent / "-dash_repo" / "install.sh")],
                env=dict(os.environ, HOME=str(r24_home), XDG_STATE_HOME=str(r24_state), CODEX_HOME=str(r24_home / ".CLAUDE")),
                capture_output=True, text=True,
            )
            self.assertEqual(p_case.returncode, 0, p_case.stdout + p_case.stderr)
            self.assertIn("共同步 1 个客户端", p_case.stdout)
            case_bks = list((r24_state / "agent-creator-mac" / "backups").glob("*/*/agent-creator-mac/SKILL.md"))
            self.assertEqual(len(case_bks), 1, case_bks)
            self.assertIn("OLD_V1_MARKER", case_bks[0].read_text(encoding="utf-8"))

            # 2. XDG_STATE_HOME overlapping $dst or $src must fail closed without destroying backup or polluting $src.
            p_ov_dst = subprocess.run(
                ["bash", str(dash_parent / "-dash_repo" / "install.sh"), "--client", "claude"],
                env=dict(os.environ, HOME=str(r24_home), XDG_STATE_HOME=str(claude_skill / "state")),
                capture_output=True, text=True,
            )
            self.assertNotEqual(p_ov_dst.returncode, 0, p_ov_dst.stdout + p_ov_dst.stderr)
            self.assertIn("备份目录与源目录或目标目录重叠", p_ov_dst.stderr)

            p_ov_src = subprocess.run(
                ["bash", "../install.sh", "--client", "claude"],
                cwd=dash_parent / "-dash_repo" / "skills",
                env=dict(os.environ, HOME=str(r24_home), XDG_STATE_HOME="."),
                capture_output=True, text=True,
            )
            self.assertNotEqual(p_ov_src.returncode, 0, p_ov_src.stdout + p_ov_src.stderr)
            self.assertFalse((dash_parent / "-dash_repo" / "skills" / "agent-creator-mac" / "backups").exists())

            # 3. Relative leading-dash CARGO_TARGET_DIR passes --target-dir=-dash_target cleanly.
            stub_cargo_arg = stub_bin / "cargo"
            stub_cargo_arg.write_text(
                "#!/bin/sh\n"
                "case \" $* \" in *' --target-dir=-dash_target '*) ;; *) echo 'missing = target-dir' >&2; exit 2 ;; esac\n"
                f"printf '{{\"reason\":\"compiler-artifact\",\"target\":{{\"name\":\"ac-tools\",\"kind\":[\"bin\"]}},\"executable\":\"{fake_exe}\"}}\\n'\n",
                encoding="utf-8",
            )
            stub_cargo_arg.chmod(0o755)
            p_td = subprocess.run(
                ["bash", "--", "-dash_crate/build_and_install.sh"],
                cwd=dash_parent,
                env=dict(os.environ, HOME="-dash_home", CARGO_TARGET_DIR="-dash_target", PATH=f"{stub_bin}:{os.environ['PATH']}"),
                capture_output=True, text=True,
            )
            self.assertEqual(p_td.returncode, 0, p_td.stdout + p_td.stderr)

            # R25 (O1/O2):
            # 1. Legacy migration with nonexistent APFS case-aliased backup_root vs $dst fails closed & preserves node_modules.
            leg_home = real_td / "r25_leg_home"
            leg_mod = leg_home / ".claude" / "skills" / "cad-creator-mac" / "mcp" / "photoshop" / "node_modules" / "pkg"
            leg_mod.mkdir(parents=True)
            (leg_home / ".claude" / "skills" / "cad-creator-mac" / "SKILL.md").write_text("---\nname: cad-creator-mac\n---\nOLD_LEG\n", encoding="utf-8")
            (leg_mod / "index.js").write_text("ok\n", encoding="utf-8")
            p_leg = subprocess.run(
                ["bash", str(dash_parent / "-dash_repo" / "install.sh"), "--client", "claude"],
                env=dict(os.environ, HOME=str(leg_home), XDG_STATE_HOME=str(leg_home / ".CLAUDE" / "skills")),
                capture_output=True, text=True,
            )
            self.assertNotEqual(p_leg.returncode, 0, p_leg.stdout + p_leg.stderr)
            self.assertIn("备份目录与源目录或目标目录重叠", p_leg.stderr)
            self.assertTrue((leg_mod / "index.js").is_file())
            self.assertFalse((leg_home / ".claude" / "skills" / "agent-creator-mac").exists())

            # 2. Multi-client update with XDG_STATE_HOME overlapping client #2 (claude) fails in preflight BEFORE touching client #1 (codex) or #2.
            mc_home = real_td / "r25_mc_home"
            mc_codex = mc_home / ".codex" / "skills" / "agent-creator-mac"
            mc_claude = mc_home / ".claude" / "skills" / "agent-creator-mac"
            for d, tag in ((mc_codex, "CODEX_OLD"), (mc_claude, "CLAUDE_OLD")):
                d.mkdir(parents=True)
                (d / "SKILL.md").write_text(f"---\nname: agent-creator-mac\n---\n{tag}\n", encoding="utf-8")
            p_mc = subprocess.run(
                ["bash", str(dash_parent / "-dash_repo" / "install.sh")],
                env=dict(os.environ, HOME=str(mc_home), XDG_STATE_HOME=str(mc_home / ".claude" / "skills")),
                capture_output=True, text=True,
            )
            self.assertNotEqual(p_mc.returncode, 0, p_mc.stdout + p_mc.stderr)
            self.assertIn("CODEX_OLD", (mc_codex / "SKILL.md").read_text(encoding="utf-8"))
            self.assertFalse((mc_claude / "backups").exists())

            # R26 (O1/O2/O3/O4):
            # 1. Symlink at $XDG_STATE_HOME/agent-creator-mac -> $dst/sub or $src/sub must fail closed in Phase 1.
            for kind in ("dst_sub", "src_sub"):
                w = real_td / f"r26_sym_{kind}"
                r = w / "repo"
                (r / "skills" / "agent-creator-mac" / "sub").mkdir(parents=True)
                shutil.copy2(ROOT / "install.sh", r / "install.sh")
                (r / "skills" / "agent-creator-mac" / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nNEW\n", encoding="utf-8")
                h = w / "home"
                d_sub = h / ".claude" / "skills" / "agent-creator-mac" / "sub"
                d_sub.mkdir(parents=True)
                (h / ".claude" / "skills" / "agent-creator-mac" / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD\n", encoding="utf-8")
                st = w / "state"
                st.mkdir()
                (st / "agent-creator-mac").symlink_to(d_sub if kind == "dst_sub" else (r / "skills" / "agent-creator-mac" / "sub"))
                p = subprocess.run(
                    ["/bin/bash", str(r / "install.sh"), "--client", "claude"],
                    env={**os.environ, "HOME": str(h), "XDG_STATE_HOME": str(st)},
                    capture_output=True, text=True, timeout=10,
                )
                self.assertNotEqual(p.returncode, 0, (kind, p.stdout, p.stderr))
                self.assertIn("备份目录与源目录或目标目录重叠", p.stderr, (kind, p.stderr))
                self.assertFalse((r / "skills" / "agent-creator-mac" / "sub" / "backups").exists(), kind)
                self.assertIn("OLD", (h / ".claude" / "skills" / "agent-creator-mac" / "SKILL.md").read_text(encoding="utf-8"))

            # 2. Path containing an embedded newline must NOT hang install.sh (even with multiple clients).
            nl_home = real_td / "r26_nl" / "dir\nnewline"
            (nl_home / "skills" / "agent-creator-mac").mkdir(parents=True)
            (nl_home / "skills" / "agent-creator-mac" / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD\n", encoding="utf-8")
            env_nl = {k: v for k, v in os.environ.items() if k not in ("CODEX_HOME", "HERMES_HOME", "XDG_STATE_HOME")}
            env_nl.update(HOME=str(real_td / "r26_nl_h"), CODEX_HOME=str(nl_home))
            p_nl = subprocess.run(
                ["/bin/bash", str(ROOT / "install.sh"), "--dry-run", "--client", "codex", "--client", "claude"],
                env=env_nl, capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(p_nl.returncode, 0, p_nl.stdout + p_nl.stderr)

            # 3. Phase 1 preflight rejects non-dir client #2 root, .migration-pending legacy conflict,
            #    non-dir XDG_STATE_HOME, read-only client #2 root, and backup_root overlapping legacy BEFORE touching client #1.
            r26_repo = real_td / "r26_repo"
            (r26_repo / "skills" / "agent-creator-mac").mkdir(parents=True)
            shutil.copy2(ROOT / "install.sh", r26_repo / "install.sh")
            (r26_repo / "skills" / "agent-creator-mac" / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nNEW\n", encoding="utf-8")
            base_clean = {k: v for k, v in os.environ.items() if k not in ("CODEX_HOME", "HERMES_HOME", "XDG_STATE_HOME")}

            # 3a: client #2 skills root is a regular file
            ha = real_td / "r26_pref_a"
            c1a = ha / ".codex" / "skills" / "agent-creator-mac"; c1a.mkdir(parents=True)
            (c1a / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD_C1\n", encoding="utf-8")
            (ha / ".claude").mkdir(parents=True)
            (ha / ".claude" / "skills").write_text("file\n", encoding="utf-8")
            pa = subprocess.run(["/bin/bash", str(r26_repo / "install.sh"), "--client", "codex", "--client", "claude"],
                                env={**base_clean, "HOME": str(ha), "XDG_STATE_HOME": str(real_td / "r26_st_a")},
                                capture_output=True, text=True, timeout=10)
            self.assertNotEqual(pa.returncode, 0)
            self.assertIn("OLD_C1", (c1a / "SKILL.md").read_text(encoding="utf-8"))

            # 3b: client #2 has .migration-pending + conflicting legacy/mcp/photoshop
            hb = real_td / "r26_pref_b"
            c1b = hb / ".codex" / "skills" / "agent-creator-mac"; c1b.mkdir(parents=True)
            (c1b / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD_C1\n", encoding="utf-8")
            c2b = hb / ".claude" / "skills" / "agent-creator-mac"; (c2b / ".migration-pending").mkdir(parents=True)
            (c2b / "SKILL.md").write_text("---\nname: cad-creator-mac\n---\nOLD_C2\n", encoding="utf-8")
            (hb / ".claude" / "skills" / "cad-creator-mac" / "mcp" / "photoshop").mkdir(parents=True)
            pb = subprocess.run(["/bin/bash", str(r26_repo / "install.sh")],
                                env={**base_clean, "HOME": str(hb), "XDG_STATE_HOME": str(real_td / "r26_st_b")},
                                capture_output=True, text=True, timeout=10)
            self.assertNotEqual(pb.returncode, 0)
            self.assertIn("OLD_C1", (c1b / "SKILL.md").read_text(encoding="utf-8"))

            # 3c: fresh client #1 + existing client #2 with XDG_STATE_HOME as regular file
            hc = real_td / "r26_pref_c"
            c2c = hc / ".claude" / "skills" / "agent-creator-mac"; c2c.mkdir(parents=True)
            (c2c / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD_C2\n", encoding="utf-8")
            st_file = real_td / "r26_st_file"; st_file.write_text("not dir\n", encoding="utf-8")
            pc = subprocess.run(["/bin/bash", str(r26_repo / "install.sh"), "--client", "codex", "--client", "claude"],
                                env={**base_clean, "HOME": str(hc), "XDG_STATE_HOME": str(st_file)},
                                capture_output=True, text=True, timeout=10)
            self.assertNotEqual(pc.returncode, 0)
            self.assertFalse((hc / ".codex" / "skills" / "agent-creator-mac").exists())

            # 3d: backup_root inside client #2 legacy path during .migration-pending
            hd = real_td / "r26_pref_d"
            c1d = hd / ".codex" / "skills" / "agent-creator-mac"; c1d.mkdir(parents=True)
            (c1d / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD_C1\n", encoding="utf-8")
            c2d = hd / ".claude" / "skills" / "agent-creator-mac"; (c2d / ".migration-pending").mkdir(parents=True)
            (c2d / "SKILL.md").write_text("---\nname: cad-creator-mac\n---\nOLD_C2\n", encoding="utf-8")
            pd = subprocess.run(["/bin/bash", str(r26_repo / "install.sh")],
                                env={**base_clean, "HOME": str(hd), "XDG_STATE_HOME": str(hd / ".claude" / "skills" / "cad-creator-mac" / "mcp" / "photoshop")},
                                capture_output=True, text=True, timeout=10)
            self.assertNotEqual(pd.returncode, 0)
            self.assertIn("OLD_C1", (c1d / "SKILL.md").read_text(encoding="utf-8"))

            # 3e: read-only (chmod 555) client #2 skills root fails in Phase 1 before touching client #1
            he = real_td / "r26_pref_e"
            c1e = he / ".codex" / "skills" / "agent-creator-mac"; c1e.mkdir(parents=True)
            (c1e / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD_C1\n", encoding="utf-8")
            ro_root = he / ".claude" / "skills"; ro_root.mkdir(parents=True)
            ro_root.chmod(0o555)
            try:
                pe = subprocess.run(["/bin/bash", str(r26_repo / "install.sh"), "--client", "codex", "--client", "claude"],
                                    env={**base_clean, "HOME": str(he), "XDG_STATE_HOME": str(real_td / "r26_st_e")},
                                    capture_output=True, text=True, timeout=10)
                if os.geteuid() != 0:
                    self.assertNotEqual(pe.returncode, 0)
                    self.assertIn("OLD_C1", (c1e / "SKILL.md").read_text(encoding="utf-8"))
            finally:
                ro_root.chmod(0o755)

            # 4. Strictly nested client targets fail closed in BOTH orders without wiping or skipping.
            for order in (["--client", "claude", "--client", "codex"], ["--client", "codex", "--client", "claude"]):
                wn = real_td / ("r26_nest_" + "_".join(order))
                hn = wn / "home"
                cdst = hn / ".claude" / "skills" / "agent-creator-mac"; cdst.mkdir(parents=True)
                (cdst / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD_CLAUDE\n", encoding="utf-8")
                nhome = cdst / "nested_codex"
                ndst = nhome / "skills" / "agent-creator-mac"
                (ndst / "mcp" / "photoshop" / "node_modules" / "pkg").mkdir(parents=True)
                (ndst / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD_CODEX\n", encoding="utf-8")
                (ndst / "mcp" / "photoshop" / "node_modules" / "pkg" / "index.js").write_text("keep\n", encoding="utf-8")
                pn = subprocess.run(
                    ["/bin/bash", str(r26_repo / "install.sh"), *order],
                    env={**base_clean, "HOME": str(hn), "CODEX_HOME": str(nhome), "XDG_STATE_HOME": str(wn / "state")},
                    capture_output=True, text=True, timeout=10,
                )
                self.assertNotEqual(pn.returncode, 0, (order, pn.stdout, pn.stderr))
                self.assertIn("嵌套重叠", pn.stderr, (order, pn.stderr))
                self.assertIn("OLD_CLAUDE", (cdst / "SKILL.md").read_text(encoding="utf-8"))
                self.assertTrue((ndst / "mcp" / "photoshop" / "node_modules" / "pkg" / "index.js").is_file())

            # R27 (OUT-1/2/3/4/5):
            # 1. Read-only $legacy during legacy migration fails in Phase 1 before mutating client #1.
            h_ro_leg = real_td / "r27_ro_leg"
            c1_rl = h_ro_leg / ".codex" / "skills" / "agent-creator-mac"; c1_rl.mkdir(parents=True)
            (c1_rl / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nC1_R27\n", encoding="utf-8")
            c2_rl = h_ro_leg / ".claude" / "skills" / "cad-creator-mac"
            (c2_rl / "mcp" / "photoshop" / "node_modules" / "pkg").mkdir(parents=True)
            (c2_rl / "SKILL.md").write_text("---\nname: cad-creator-mac\n---\nC2_LEG\n", encoding="utf-8")
            c2_rl.chmod(0o555)
            try:
                p_rl = subprocess.run(
                    ["/bin/bash", str(r26_repo / "install.sh"), "--client", "codex", "--client", "claude"],
                    env={**base_clean, "HOME": str(h_ro_leg), "XDG_STATE_HOME": str(real_td / "r27_st_rl")},
                    capture_output=True, text=True, timeout=10,
                )
                if os.geteuid() != 0:
                    self.assertNotEqual(p_rl.returncode, 0)
                    self.assertIn("C1_R27", (c1_rl / "SKILL.md").read_text(encoding="utf-8"))
            finally:
                c2_rl.chmod(0o755)

            # 2. Preexisting file or symlink at $legacy/.migration-pending fails in Phase 1 before mutating client #1.
            for mode in ("file", "symdir"):
                w_m = real_td / f"r27_leg_pend_{mode}"
                h_m = w_m / "home"
                c1_m = h_m / ".codex" / "skills" / "agent-creator-mac"; c1_m.mkdir(parents=True)
                (c1_m / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nC1_R27\n", encoding="utf-8")
                c2_m = h_m / ".claude" / "skills" / "cad-creator-mac"
                (c2_m / "mcp" / "photoshop" / "node_modules" / "pkg").mkdir(parents=True)
                (c2_m / "SKILL.md").write_text("---\nname: cad-creator-mac\n---\nC2_LEG\n", encoding="utf-8")
                if mode == "file":
                    (c2_m / ".migration-pending").write_text("x\n", encoding="utf-8")
                else:
                    dum = w_m / "dummy"; dum.mkdir()
                    (c2_m / ".migration-pending").symlink_to(dum)
                p_m = subprocess.run(
                    ["/bin/bash", str(r26_repo / "install.sh"), "--client", "codex", "--client", "claude"],
                    env={**base_clean, "HOME": str(h_m), "XDG_STATE_HOME": str(w_m / "st")},
                    capture_output=True, text=True, timeout=10,
                )
                self.assertNotEqual(p_m.returncode, 0, (mode, p_m.stdout, p_m.stderr))
                self.assertIn("C1_R27", (c1_m / "SKILL.md").read_text(encoding="utf-8"))

            # 3. Trailing newline on existing directory component (`parent\n/profile`) must be preserved, never redirected.
            w_tnl = real_td / "r27_trail_nl"
            cx_real = w_tnl / "parent\n" / "profile"
            cx_wrong = w_tnl / "parent" / "profile"
            d_tnl = cx_real / "skills" / "agent-creator-mac"; d_tnl.mkdir(parents=True)
            (d_tnl / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nOLD_NL\n", encoding="utf-8")
            p_tnl = subprocess.run(
                ["/bin/bash", str(r26_repo / "install.sh"), "--client", "codex"],
                env={**base_clean, "HOME": str(w_tnl / "home"), "CODEX_HOME": str(cx_real), "XDG_STATE_HOME": str(w_tnl / "st")},
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(p_tnl.returncode, 0, p_tnl.stdout + p_tnl.stderr)
            self.assertIn("NEW", (d_tnl / "SKILL.md").read_text(encoding="utf-8"))
            self.assertFalse(cx_wrong.exists())

            # 4. Non-empty .migration-pending: .DS_Store is cleaned cleanly; unexpected file fails in Phase 1 before client #1.
            h_ds = real_td / "r27_pend_ds"
            c2_ds = h_ds / ".claude" / "skills" / "agent-creator-mac"; (c2_ds / ".migration-pending").mkdir(parents=True)
            (c2_ds / "SKILL.md").write_text("---\nname: cad-creator-mac\n---\nC2_DS\n", encoding="utf-8")
            (c2_ds / ".migration-pending" / ".DS_Store").write_bytes(b"\x00\x00\x00\x01Bud1")
            p_ds = subprocess.run(
                ["/bin/bash", str(r26_repo / "install.sh"), "--client", "claude"],
                env={**base_clean, "HOME": str(h_ds), "XDG_STATE_HOME": str(real_td / "r27_st_ds")},
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(p_ds.returncode, 0, p_ds.stdout + p_ds.stderr)
            self.assertFalse((c2_ds / ".migration-pending").exists())

            h_ne = real_td / "r27_pend_ne"
            c1_ne = h_ne / ".codex" / "skills" / "agent-creator-mac"; c1_ne.mkdir(parents=True)
            (c1_ne / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nC1_R27\n", encoding="utf-8")
            c2_ne = h_ne / ".claude" / "skills" / "agent-creator-mac"; (c2_ne / ".migration-pending").mkdir(parents=True)
            (c2_ne / "SKILL.md").write_text("---\nname: cad-creator-mac\n---\nC2_NE\n", encoding="utf-8")
            (c2_ne / ".migration-pending" / "keep.txt").write_text("user\n", encoding="utf-8")
            p_ne = subprocess.run(
                ["/bin/bash", str(r26_repo / "install.sh"), "--client", "codex", "--client", "claude"],
                env={**base_clean, "HOME": str(h_ne), "XDG_STATE_HOME": str(real_td / "r27_st_ne")},
                capture_output=True, text=True, timeout=10,
            )
            self.assertNotEqual(p_ne.returncode, 0)
            self.assertIn("C1_R27", (c1_ne / "SKILL.md").read_text(encoding="utf-8"))

            # 5. build_and_install.sh must NOT update <crate>/dist/<bin> when ~/.local/bin/<bin> is a directory.
            w_bi = real_td / "r27_bi_preflight"
            bi_crate = w_bi / "crate"; (bi_crate / "dist").mkdir(parents=True)
            shutil.copy2(ROOT / "skills/agent-creator-mac/rust/ac-tools/build_and_install.sh", bi_crate / "build_and_install.sh")
            (bi_crate / "Cargo.toml").write_text("[package]\nname='ac-tools'\nversion='1.0.0'\n", encoding="utf-8")
            (bi_crate / "dist" / "ac-tools").write_text("OLD_DIST", encoding="utf-8")
            bi_exe = w_bi / "ac-tools"; bi_exe.write_text("#!/bin/sh\necho 'ac-tools 1.0.0'\n", encoding="utf-8"); bi_exe.chmod(0o755)
            bi_stub = w_bi / "stub"; bi_stub.mkdir()
            (bi_stub / "cargo").write_text(
                f"#!/bin/sh\nprintf '{{\"reason\":\"compiler-artifact\",\"target\":{{\"name\":\"ac-tools\",\"kind\":[\"bin\"]}},\"executable\":\"{bi_exe}\"}}\\n'\n",
                encoding="utf-8",
            )
            (bi_stub / "cargo").chmod(0o755)
            bi_home = w_bi / "bh"; (bi_home / ".local" / "bin" / "ac-tools").mkdir(parents=True)
            p_bi = subprocess.run(
                ["/bin/bash", str(bi_crate / "build_and_install.sh")],
                env={**os.environ, "HOME": str(bi_home), "PATH": f"{bi_stub}:{os.environ['PATH']}"},
                capture_output=True, text=True, timeout=10,
            )
            self.assertNotEqual(p_bi.returncode, 0)
            self.assertEqual((bi_crate / "dist" / "ac-tools").read_text(encoding="utf-8"), "OLD_DIST")

            # R28 (OUT-1/2/3/4):
            # 1. chmod 333 (.migration-pending unreadable with unexpected file) & FIFO .DS_Store & chmod 333 $dst/$legacy
            #    must ALL fail closed in Phase 1 before mutating client #1.
            if os.geteuid() != 0:
                for kind, cname in (("resumed_333", "agent-creator-mac"), ("legacy_333", "cad-creator-mac")):
                    h_333 = real_td / f"r28_{kind}"
                    c1_3 = h_333 / ".codex" / "skills" / "agent-creator-mac"; c1_3.mkdir(parents=True)
                    (c1_3 / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nC1_R28\n", encoding="utf-8")
                    c2_3 = h_333 / ".claude" / "skills" / cname; mp3 = c2_3 / ".migration-pending"; mp3.mkdir(parents=True)
                    (c2_3 / "SKILL.md").write_text("---\nname: cad-creator-mac\n---\nC2_ORIG\n", encoding="utf-8")
                    (mp3 / "unexpected.txt").write_text("keep\n", encoding="utf-8")
                    mp3.chmod(0o333)
                    try:
                        p3 = subprocess.run(
                            ["/bin/bash", str(r26_repo / "install.sh"), "--client", "codex", "--client", "claude"],
                            env={**base_clean, "HOME": str(h_333), "XDG_STATE_HOME": str(real_td / f"r28_st_{kind}")},
                            capture_output=True, text=True, timeout=10,
                        )
                        self.assertNotEqual(p3.returncode, 0, (kind, p3.stdout, p3.stderr))
                        self.assertIn("C1_R28", (c1_3 / "SKILL.md").read_text(encoding="utf-8"))
                    finally:
                        mp3.chmod(0o755)

                for kind, cname in (("dst_333", "agent-creator-mac"), ("leg_333", "cad-creator-mac")):
                    h_d3 = real_td / f"r28_{kind}"
                    c1_d3 = h_d3 / ".codex" / "skills" / "agent-creator-mac"; c1_d3.mkdir(parents=True)
                    (c1_d3 / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nC1_R28\n", encoding="utf-8")
                    c2_d3 = h_d3 / ".claude" / "skills" / cname; c2_d3.mkdir(parents=True)
                    (c2_d3 / "SKILL.md").write_text(f"---\nname: {cname}\n---\nC2_ORIG\n", encoding="utf-8")
                    c2_d3.chmod(0o333)
                    try:
                        pd3 = subprocess.run(
                            ["/bin/bash", str(r26_repo / "install.sh"), "--client", "codex", "--client", "claude"],
                            env={**base_clean, "HOME": str(h_d3), "XDG_STATE_HOME": str(real_td / f"r28_st_{kind}")},
                            capture_output=True, text=True, timeout=10,
                        )
                        self.assertNotEqual(pd3.returncode, 0, (kind, pd3.stdout, pd3.stderr))
                        self.assertIn("C1_R28", (c1_d3 / "SKILL.md").read_text(encoding="utf-8"))
                    finally:
                        c2_d3.chmod(0o755)

            # FIFO named .DS_Store inside .migration-pending must fail in Phase 1 before client #1.
            h_fifo = real_td / "r28_fifo_ds"
            c1_f = h_fifo / ".codex" / "skills" / "agent-creator-mac"; c1_f.mkdir(parents=True)
            (c1_f / "SKILL.md").write_text("---\nname: agent-creator-mac\n---\nC1_R28\n", encoding="utf-8")
            c2_f = h_fifo / ".claude" / "skills" / "agent-creator-mac"; mp_f = c2_f / ".migration-pending"; mp_f.mkdir(parents=True)
            (c2_f / "SKILL.md").write_text("---\nname: cad-creator-mac\n---\nC2_ORIG\n", encoding="utf-8")
            os.mkfifo(mp_f / ".DS_Store")
            p_fifo = subprocess.run(
                ["/bin/bash", str(r26_repo / "install.sh"), "--client", "codex", "--client", "claude"],
                env={**base_clean, "HOME": str(h_fifo), "XDG_STATE_HOME": str(real_td / "r28_st_fifo")},
                capture_output=True, text=True, timeout=10,
            )
            self.assertNotEqual(p_fifo.returncode, 0)
            self.assertIn("C1_R28", (c1_f / "SKILL.md").read_text(encoding="utf-8"))

            # 2. build_and_install.sh preserves trailing newline on crate dir and symlinked ~/.local/bin.
            w_bnl = real_td / "r28_build_nl"
            c_nl = w_bnl / "ac-tools\n"; c_nl.mkdir(parents=True)
            c_sib = w_bnl / "ac-tools"; c_sib.mkdir(parents=True)
            shutil.copy2(ROOT / "skills/agent-creator-mac/rust/ac-tools/build_and_install.sh", c_nl / "build_and_install.sh")
            (c_nl / "Cargo.toml").write_text("[package]\nname='ac-tools'\nversion='1.0.0'\n", encoding="utf-8")
            mybin_nl = w_bnl / "mybin\n"; mybin_nl.mkdir()
            mybin_sib = w_bnl / "mybin"; mybin_sib.mkdir()
            bh_nl = w_bnl / "bh"; (bh_nl / ".local").mkdir(parents=True)
            (bh_nl / ".local" / "bin").symlink_to(mybin_nl)
            p_bnl = subprocess.run(
                ["/bin/bash", str(c_nl / "build_and_install.sh")],
                env={**os.environ, "HOME": str(bh_nl), "PATH": f"{bi_stub}:{os.environ['PATH']}"},
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(p_bnl.returncode, 0, p_bnl.stdout + p_bnl.stderr)
            self.assertTrue((c_nl / "dist" / "ac-tools").is_file())
            self.assertTrue((mybin_nl / "ac-tools").is_file())
            self.assertFalse((c_sib / "dist").exists())
            self.assertFalse((mybin_sib / "ac-tools").exists())
