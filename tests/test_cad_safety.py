"""Exercise the actual local DXF worker with a temporary conversion stub."""
from __future__ import annotations
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

from test_autocad_mcp import HAS_EZDXF, HAS_MCP, MCP_DIR, CAD_DXF_BIN


class CadProtocol(unittest.TestCase):
    def setUp(self):
        td = tempfile.TemporaryDirectory()
        self.addCleanup(td.cleanup)
        self.root = Path(td.name).resolve()
        self.console = self.root / 'mock'
        self.console.write_text('''#!{python}
import sys
from pathlib import Path
import shutil
import ezdxf
base = Path(__file__).parent
(base / "called").touch()
src = Path(sys.argv[sys.argv.index("/i")+1])
doc = ezdxf.readfile(src)
if "/readonly" not in sys.argv:
    shutil.copyfile(src,"out.dxf")
    print("CADMCP|converted")
    print("CADMCP|__DONE__")
print("__CAD_INSUNITS="+str(doc.units))
print("__CAD_TOTAL="+str(sum(len(l) for l in doc.layouts)))
print("__CAD_MODEL="+str(len(doc.modelspace())))
for l in doc.layouts: print("__CAD_LAYOUT="+l.name)
print("__CAD_LAYOUT_COUNT="+str(len(doc.layouts)))
'''.format(python=sys.executable))
        self.console.chmod(0o700)
        self.env = dict(CAD_ACCORECONSOLE=str(self.console), CAD_DRAWINGS_PY=str(MCP_DIR / "drawings.py"),
                        CAD_DRAWING_PYTHON=sys.executable, AUTOCAD_MCP_SOCKET=str(self.root / 'unused.sock'))

    def rpc(self, queries, binary=None):
        if CAD_DXF_BIN is None:
            self.skipTest('build cad-dxf-rs')
        data = ''.join(json.dumps(dict(jsonrpc="2.0",id=i,method="tools/call",
                     params=dict(name=n,arguments=a)))+'\n' for i,(n,a) in enumerate(queries))
        p = subprocess.run([str(binary or CAD_DXF_BIN)],input=data,env=dict(os.environ,**self.env),
                           capture_output=True,text=True,timeout=25,check=True)
        return [json.loads(line)['result'] for line in p.stdout.splitlines()]

    def test_bad_types_fail_before_dispatch_and_keep_server_alive(self):
        bad = [
            ('autocad_run_lisp', dict(code='1',readonly='true')),
            ('autocad_live_documents',dict(action='close',index='0')),
            ('autocad_live_doc_info',dict(timeout=1e20)),
            ('drawing_run',dict(code='pass',timeout=-1)),
            ('drawing_summary',{}),
            ('autocad_live_snapshot',dict(mode='bad',output_path=str(self.root/'bad'/'out.png'))),
            ('autocad_run_lisp',dict(code='1',input_dwg=str(self.root/'bad.txt'))),
        ]
        results = self.rpc(bad)
        self.assertEqual(len(results),len(bad))
        for result in results:
            self.assertTrue(result['isError'],result)
        self.assertIn('index',results[1]['content'][0]['text'])
        self.assertFalse((self.root / "bad").exists())
        self.assertFalse((self.root / "called").exists())

    @unittest.skipUnless(CAD_DXF_BIN, 'build cad-dxf-rs')
    def test_worker_discovery_in_installed_profiles(self):
        # Simulate an installed binary without a sibling checkout.
        binary = shutil.copy2(str(CAD_DXF_BIN), self.root / 'cad-dxf-rs')
        self.env.update(CAD_DRAWINGS_PY='')
        for name in ('gemini', 'claude', 'CODEX_HOME', 'HERMES_HOME'):
            with self.subTest(profile=name):
                home = self.root / name
                self.env.update(HOME=str(home), CODEX_HOME='', HERMES_HOME='')
                root = home / ('.'+name)
                if name not in ('gemini', 'claude'):
                    root = home / 'custom'
                    self.env[name] = str(root)
                worker = root / 'skills/agent-creator-mac/mcp/autocad/drawings.py'
                worker.parent.mkdir(parents=True)
                worker.write_text('import json\ninput()\nprint(json.dumps({"ok": True, "path": __file__}))\n')
                response = self.rpc([('drawing_run', dict(code='pass'))], binary=binary)[0]
                result = json.loads(response['content'][0]['text'])
                self.assertEqual(result.get('path'), str(worker), result)

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_python_worker_dispatch_is_bounded_and_cleanup_is_complete(self):
        import drawings
        worker = drawings._DrawingWorker()
        self.addCleanup(worker._kill)
        child = subprocess.Popen([sys.executable, "-c", "import time;time.sleep(2)"],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE, bufsize=0)
        worker._proc = child
        report = worker.call("run", {"code": "x" * 850_000}, timeout=0.25)
        self.assertFalse(report["ok"])
        self.assertIn("timed out writing", report["error"])
        self.assertIsNotNone(child.poll())
        self.assertTrue(child.stdin.closed and child.stdout.closed and child.stderr.closed)

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_worker_cleanup_never_signals_unowned_or_reaped_groups(self):
        import drawings
        worker = drawings._DrawingWorker()
        with patch.object(drawings.os, 'killpg') as signal_group, \
             patch.object(drawings.subprocess, 'Popen') as launch:
            launch.side_effect = OSError('session creation failed')
            self.assertFalse(worker.call('run', dict(code='pass'))['ok'])
            worker._kill()
            launch.side_effect = None
            for pid, status in ((os.getpgrp(), None), (12345, 0)):
                launch.return_value.pid = pid
                launch.return_value.returncode = status
                worker._ensure_started()
                self.assertTrue(launch.call_args.kwargs['start_new_session'])
                worker._kill()
                worker._kill()
            signal_group.assert_not_called()

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_worker_timeout_stops_ordinary_and_term_ignoring_helpers(self):
        import drawings
        for native in ([False, True] if CAD_DXF_BIN else [False]):
            with self.subTest(native=native):
                folder = self.root / str(native)
                folder.mkdir()
                helper = """import pathlib, signal, sys, time
folder = pathlib.Path(sys.argv[1])
if sys.argv[2] == 'ignore':
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
target = folder / sys.argv[2]
target.write_text('started')
for _ in range(300):
    if (folder / 'release').exists():
        target.write_text('late write')
        break
    time.sleep(.02)
"""
                code = f"""import subprocess, sys
children = [subprocess.Popen([sys.executable, '-c', {helper!r}, {str(folder)!r}, mode])
            for mode in ('normal', 'ignore')]
for child in children:
    child.wait()
"""
                recover = f"""import pathlib, time
pathlib.Path({str(folder / 'release')!r}).touch()
time.sleep(.3)
emit('recovered')
"""
                requests = [('emit(1)', 6), (code, 1), (recover, 6)]
                if native:
                    replies = self.rpc([('drawing_run', dict(code=c, timeout=t)) for c, t in requests])
                    results = [json.loads(r['content'][0]['text']) for r in replies]
                else:
                    worker = drawings._DrawingWorker()
                    self.addCleanup(worker._kill)
                    results = [worker.call('run', dict(code=c), timeout=t) for c, t in requests]
                self.assertTrue(results[0]['ok'], results)
                self.assertIn('timed out', results[1]['error'])
                self.assertEqual(results[2]['emitted'], ['recovered'])
                for mode in ('normal', 'ignore'):
                    self.assertEqual((folder / mode).read_text(), 'started', mode)

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_worker_stderr_is_bounded_binary_safe_and_per_request(self):
        import drawings
        import ezdxf
        for native in ([False, True] if CAD_DXF_BIN else [False]):
            with self.subTest(native=native):
                target = self.root / f"logs{native}.dxf"
                batch = """import os, sys
for ix in range(320):
    msp.add_line((ix, 0), (ix, 100))
    print('建筑轴线加注第', ix, '根，已完成', file=sys.stderr, flush=True)
os.write(2, b'\\xff' * 300000 + b'previous request')
sys.stderr.write('stale buffered message')
emit(len(msp))
"""
                requests = [
                    dict(code=batch, save_as=str(target)),
                    dict(code="import os, sys; print('current request', file=sys.stderr, flush=True); os._exit(1)"),
                    dict(code="import os; os.write(2, b'prefix' + b'X'*300000 + b'\\xffend'); os._exit(1)"),
                    dict(code="emit('recovered')"),
                ]
                if native:
                    replies = self.rpc([('drawing_run', dict(args, timeout=4)) for args in requests])
                    results = [json.loads(r['content'][0]['text']) for r in replies]
                else:
                    worker = drawings._DrawingWorker()
                    self.addCleanup(worker._kill)
                    results = [worker.call('run', args, timeout=4) for args in requests]
                batch_result, current, long_log, recovered = results
                self.assertTrue(batch_result['ok'], batch_result)
                self.assertEqual(batch_result['emitted'], ['320'])
                self.assertEqual(len(ezdxf.readfile(target).modelspace()), 320)
                self.assertFalse(current['ok'])
                self.assertIn('current request', current['error'])
                self.assertNotIn('previous request', current['error'])
                self.assertNotIn('stale buffered message', current['error'])
                self.assertFalse(long_log['ok'])
                self.assertNotIn('prefix', long_log['error'])
                self.assertTrue(long_log['error'].endswith('\ufffdend'), long_log)
                self.assertLess(len(long_log['error']), 2100)
                self.assertEqual(recovered['emitted'], ['recovered'])

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_native_stdout_cannot_replace_or_shift_worker_replies(self):
        import drawings
        noisy = r"""import os, subprocess, sys
subprocess.run([sys.executable, "-c", "print(12345)"], check=True)
os.write(1, b'\xff' * 300000)
print('首层 plan')
emit('绘图成功')
"""
        failed = r"""import os
os.write(1, b'{"ok":true}\n')
raise ValueError('drawing failed')
"""
        for native in ([False, True] if CAD_DXF_BIN else [False]):
            with self.subTest(native=native):
                target = self.root / 'existing.dxf'
                target.write_bytes(b'previous delivery')
                requests = [dict(code=noisy), dict(code=failed, save_as=str(target)),
                            dict(code="emit('third')")]
                if native:
                    replies = self.rpc([('drawing_run', dict(args, timeout=5)) for args in requests])
                    results = [json.loads(r['content'][0]['text']) for r in replies]
                else:
                    worker = drawings._DrawingWorker()
                    self.addCleanup(worker._kill)
                    results = [worker.call('run', args, timeout=5) for args in requests]
                first, second, third = results
                self.assertTrue(first['ok'], first)
                self.assertEqual(first['stdout'], '首层 plan\n')
                self.assertEqual(first['emitted'], ['绘图成功'])
                self.assertFalse(second['ok'], second)
                self.assertIn('ValueError: drawing failed', second['error'])
                self.assertEqual(target.read_bytes(), b'previous delivery')
                self.assertEqual(third['emitted'], ['third'])

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_invalid_timeout_never_starts_worker(self):
        import drawings
        with patch.object(drawings._WORKER, '_ensure_started') as start:
            for timeout in (float('nan'), float('inf'), -float('inf'), -1, 0, 3600.1, True):
                with self.subTest(timeout=timeout):
                    result = drawings.run_isolated('pass', timeout=timeout)
                    self.assertFalse(result['ok'])
                    self.assertIn('timeout', result['error'])
            start.assert_not_called()

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_snapshot_escapes_literal_path_characters(self):
        import accore
        import live
        special = self.root / 'literal\\path"\n\r'
        with patch.object(live.tempfile, 'TemporaryDirectory') as directory, \
             patch.object(live, 'run_lisp', return_value={'ok': False}) as run:
            directory.return_value.__enter__.return_value = str(special)
            live.snapshot(layout='Model')
        escaped = accore.lisp_escape((special / 'live_snap.dxf').as_posix())
        self.assertEqual(run.call_args.args[0], f'(command "_.DXFOUT" "{escaped}" "16") T')

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_convert_resolves_output_parent_before_comparing_drawings(self):
        import ezdxf
        source = self.root / "source.dxf"
        doc = ezdxf.new("R2018", units=4)
        doc.modelspace().add_line((0, 0), (100, 10))
        doc.saveas(source)
        original = source.read_bytes()
        alias = self.root / "alias.dxf"
        os.link(source, alias)
        relative = self.root / "link"
        relative.symlink_to(self.root, target_is_directory=True)
        for i, target in enumerate((source, alias, relative / source.name)):
            with self.subTest(file=target):
                dest = target.parent / f"new{i}" / ".." / target.name
                opts = dict(input_path=str(source), output_path=str(dest), version="R2010", verify=True)
                result = self.rpc([("autocad_convert", opts)])[0]
                self.assertTrue(result.get("isError"), result)
                self.assertIn("different", result["content"][0]["text"])
                self.assertEqual(source.read_bytes(), original)
                self.assertTrue(alias.samefile(source))
                if HAS_MCP:
                    import server
                    self.assertFalse(server.autocad_convert(**opts)["ok"])
        self.assertFalse((self.root / "called").exists())
        allowed = self.root / "missing" / ".." / "separate.dxf"
        result = self.rpc([("autocad_convert", dict(input_path=str(source), output_path=str(allowed),
                                                    version="R2010", verify=True))])[0]
        self.assertFalse(result.get("isError"), result)
        self.assertEqual(ezdxf.readfile(self.root / "separate.dxf").dxfversion, "AC1024")
        self.assertEqual(source.read_bytes(), original)

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_retarget_preserves_multiline_attributes_and_layer_colors(self):
        import ezdxf
        from ezdxf.entities import MText
        src, dest = self.root / 'base.dxf', self.root / 'delivery.dxf'
        for kind, key, version in [
                ('ATTRIB', 'multiline_attributes', 'R2010'),
                ('ATTDEF', 'multiline_attributes', 'R2010'),
                ('ATTRIB', 'appearance', 'R2000'),
                ('LAYER', 'layer_true_colors', 'R2000')]:
            with self.subTest(kind=kind, diff=key):
                doc = ezdxf.new('R2018', units=4)
                if kind in ('ATTRIB', 'ATTDEF'):
                    block = doc.blocks.new('ROOM')
                    block.add_line((0, 0), (300, 0))
                    insert = doc.modelspace().add_blockref('ROOM', (0, 0))
                    attr = (insert.add_attrib('NAME', 'OFFICE') if kind == 'ATTRIB'
                            else block.add_attdef('NAME', insert=(0, 0)))
                    if key == 'multiline_attributes':
                        attr.set_mtext(MText.new(dxfattribs={'text': r'OFFICE\PAREA: 30 sqm'}))
                    else:
                        attr.rgb = (255, 128, 0)
                else:
                    doc.layers.add('WALL', color=7).rgb = (255, 0, 0)
                    doc.modelspace().add_line((0, 0), (200, 400), dxfattribs={'layer': 'WALL'})
                doc.saveas(src)
                dest.write_bytes(b'previous delivery')
                args = dict(input_path=str(src), output_path=str(dest), version=version, verify=True)
                result = self.rpc([('autocad_convert', args)])[0]
                report = json.loads(result['content'][0]['text'])
                self.assertFalse(report['ok'], report)
                self.assertIn(key, report['verification']['diffs'])
                self.assertEqual(dest.read_bytes(), b'previous delivery')

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_retarget_checks_fill_mask_and_lineweight_before_publish(self):
        import ezdxf
        src, dst = self.root / 'source.dxf', self.root / 'delivery.dxf'
        doc = ezdxf.new('R2018', units=4)
        msp = doc.modelspace()
        hatch = msp.add_hatch()
        hatch.paths.add_polyline_path([(0, 0), (500, 0), (500, 200)], is_closed=True)
        hatch.set_gradient(color1=(0, 255, 0), color2=(255, 0, 0), rotation=35)
        msp.add_mtext('6000').set_bg_color((255, 255, 255), scale=1.3)
        doc.saveas(src)

        def convert(version, verify=True):
            args = dict(input_path=str(src), output_path=str(dst), version=version, verify=verify)
            result = self.rpc([('autocad_convert', args)])[0]
            return json.loads(result['content'][0]['text'])

        # A compatible version must still succeed and retain the original effects.
        self.assertTrue(convert('R2010')['ok'])
        actual = ezdxf.readfile(dst).modelspace()
        self.assertEqual(tuple(actual[0].gradient.color1), (0, 255, 0))
        self.assertEqual(actual[1].dxf.bg_fill_true_color, 0xFFFFFF)
        previous = dst.read_bytes()
        report = convert('R2000')
        self.assertFalse(report['ok'], report)
        self.assertEqual(set(report['verification']['diffs']), {'gradients', 'background_masks'})
        self.assertEqual(dst.read_bytes(), previous)
        self.assertTrue(convert('R2000', verify=False)['ok'])
        self.assertEqual(ezdxf.readfile(dst).dxfversion, 'AC1015')

        # Unitless input isolates the R12 loss from the separate INSUNITS check.
        doc = ezdxf.new('R2018', units=0)
        doc.layers.add('墙线', color=3, lineweight=50)
        doc.modelspace().add_line((0, 0), (100, 0),
                                  dxfattribs={'layer': '墙线', 'color': 1, 'lineweight': 35})
        doc.saveas(src)
        self.assertTrue(convert('R2000')['ok'])
        previous = dst.read_bytes()
        report = convert('R12')
        self.assertFalse(report['ok'], report)
        self.assertEqual(set(report['verification']['diffs']), {'appearance', 'layer_appearance'})
        self.assertEqual(dst.read_bytes(), previous)

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_retarget_preserves_hidden_entities_and_patterned_lines(self):
        import ezdxf
        src, dst = self.root / 'source.dxf', self.root / 'delivery.dxf'
        doc = ezdxf.new('R2018', units=0)
        doc.linetypes.add('AXIS', pattern=[10., 6., -2., 1., -1.])
        doc.linetypes.add('GAS', pattern='A,.5,-.2,["GAS",Standard,S=.1,X=-.1,Y=-.05],-.25',
                          length=.95)
        doc.layers.add('轴线', linetype='AXIS')
        doc.modelspace().add_line((0, 0), (120, 0))
        line = doc.modelspace().add_line((0, 0), (120, 80))

        def convert(version, verify=True):
            args = dict(input_path=str(src), output_path=str(dst), version=version, verify=verify)
            result = self.rpc([('autocad_convert', args)])[0]
            return json.loads(result['content'][0]['text'])

        for attrs in ({'invisible': 1}, {'layer': '轴线', 'ltscale': 2.5},
                      {'linetype': 'GAS'}):
            with self.subTest(attrs=attrs):
                line.update_dxf_attribs({'invisible': 0, 'layer': '0', 'ltscale': 1.,
                                         'linetype': 'BYLAYER', **attrs})
                doc.saveas(src)
                self.assertTrue(convert('R2000')['ok'])
                previous = dst.read_bytes()
                report = convert('R12')
                self.assertFalse(report['ok'], report)
                self.assertIn('appearance', report['verification']['diffs'])
                self.assertEqual(dst.read_bytes(), previous)
        self.assertTrue(convert('R12', verify=False)['ok'])

        # An unused complex linetype and a scale on a continuous line do not
        # change plotted geometry. Defaults may disappear on R12 export.
        line.update_dxf_attribs({'linetype': 'Continuous', 'invisible': 0, 'ltscale': 2.5})
        doc.saveas(src)
        self.assertTrue(convert('R12')['ok'])

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_retarget_checks_nested_insert_patterns_before_publish(self):
        import ezdxf
        src, dst = self.root / 'source.dxf', self.root / 'delivery.dxf'
        doc = ezdxf.new('R2018', units=0)
        doc.linetypes.add('GAP', pattern=[120., 80., -40.])
        doc.layers.add('轴线', linetype='GAP')
        line = doc.blocks.new('LEAF').add_line((0, 0), (5000, 0), dxfattribs={'ltscale': 10.})
        doc.blocks.new('GROUP').add_blockref('LEAF', (0, 0), dxfattribs={'linetype': 'BYBLOCK'})
        placed = doc.modelspace().add_blockref('GROUP', (0, 0))
        doc.modelspace().add_blockref('GROUP', (0, 500))  # same definition, continuous branch

        def convert(verify=True):
            args = dict(input_path=str(src), output_path=str(dst), version='R12', verify=verify)
            result = self.rpc([('autocad_convert', args)])[0]
            return json.loads(result['content'][0]['text'])

        for mode, layer, ltype in [('BYBLOCK', '0', 'GAP'), ('BYLAYER', '轴线', 'Continuous')]:
            with self.subTest(mode=mode):
                line.dxf.linetype = mode
                placed.update_dxf_attribs({'layer': layer, 'linetype': ltype})
                doc.saveas(src)
                dst.write_bytes(b'previous')
                result = convert()
                self.assertFalse(result['ok'], result)
                self.assertIn('appearance', result['verification']['diffs'])
                self.assertEqual(dst.read_bytes(), b'previous')
        self.assertTrue(convert(verify=False)['ok'])
        self.assertEqual(ezdxf.readfile(dst).blocks.get('LEAF')[0].dxf.ltscale, 1.)

        # Neither an unused definition nor an explicit continuous stroke
        # on a patterned insertion layer should block a compatible downgrade.
        doc.blocks.new('UNUSED').add_line((0, 0), (20, 0),
                                          dxfattribs={'linetype': 'GAP', 'ltscale': 10.})
        line.dxf.linetype = 'Continuous'
        doc.saveas(src)
        result = convert()
        self.assertTrue(result['ok'], result)

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_legacy_dxf_names_with_adjacent_unicode_escapes(self):
        import drawings

        for name in (r"\U+8f74\U+7ebf", r"\U+8F74\U+7EBF", "轴线"):
            with self.subTest(name=name):
                self.assertEqual(drawings.decode_dxf_unicode("A-" + name + "-01"), "A-轴线-01")

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_pattern_inventory_deduplicates_cycles_and_arrays(self):
        import drawings
        import ezdxf
        doc = ezdxf.new()
        doc.linetypes.add('GAP', pattern=[10., 6., -4.])
        block = doc.blocks.new('GRID')
        line = block.add_line((0, 0), (100, 0), dxfattribs={'linetype': 'BYBLOCK'})
        block.add_blockref('GRID', (0, 0), dxfattribs={'linetype': 'BYBLOCK'})
        doc.paperspace().add_blockref('GRID', (0, 0), dxfattribs={'linetype': 'GAP'}).grid(
            size=(10000, 10000), spacing=(500, 500))
        self.assertEqual(drawings._patterned_strokes(doc), {line})

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_retarget_checks_the_final_file_and_keeps_existing_output(self):
        import ezdxf
        src = self.root / 'base.dxf'
        dest = self.root / 'delivery.dxf'
        doc = ezdxf.new('R2018', units=4)
        doc.modelspace().add_lwpolyline([(0,0),(4000,0),(4000,3000),(0,3000)],close=True)
        doc.modelspace().add_line((1,2),(3,4))
        doc.saveas(src)
        previous = b'original data'
        def run_convert(ver):
            args = dict(input_path=str(src),output_path=str(dest),version=ver,verify=True)
            response = self.rpc([('autocad_convert',args)])[0]
            return json.loads(response['content'][0]['text'])
        dest.write_bytes(previous)
        self.assertFalse(run_convert("unsupported")['ok'])
        self.assertFalse((self.root/'called').exists())
        fail = run_convert('R12')
        self.assertFalse(fail['ok'],fail)
        self.assertIn('model_entities',fail['verification']['diffs'])
        self.assertEqual(dest.read_bytes(),previous)
        ok = run_convert('2010')
        self.assertTrue(ok['ok'],ok)
        actual = ezdxf.readfile(dest)
        self.assertEqual(actual.dxfversion,'AC1024')
        self.assertEqual(len(actual.modelspace()),2)
        if HAS_MCP:
            import server
            with patch.dict(os.environ,self.env):
                saved=dest.read_bytes()
                fail=server.autocad_convert(str(src),str(dest),'R12')
                self.assertFalse(fail['ok'],fail)
                self.assertIn('model_entities',fail['verification']['diffs'])
                self.assertEqual(saved,dest.read_bytes())

        # The console stub copies verbatim. A requested R2018 file cannot be
        # published with an R2010 header even if counts and units all match.
        doc.dxfversion = "R2010"
        doc.saveas(src)
        dest.write_bytes(previous)
        self.assertFalse(run_convert("R2018")["ok"])
        self.assertEqual(dest.read_bytes(), previous)
        doc.dxfversion = "R2018"
        doc.modelspace()[-1].dxf.true_color = 0xDD2222
        doc.saveas(src)
        fail = run_convert("2000")
        self.assertFalse(fail["ok"],fail)
        self.assertIn("appearance",fail["verification"]["diffs"])
        self.assertEqual(dest.read_bytes(), previous)

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_drawings_only_replaces_destination_leaf(self):
        import drawings
        target = self.root/'keep.dxf'
        target.write_bytes(b'original data')
        link = self.root/'out.dxf'
        link.symlink_to(target)
        result = drawings.run('msp.add_line((0,0),(1,1))',save_as=str(link))
        self.assertTrue(result['ok'],result)
        self.assertFalse(link.is_symlink())
        self.assertEqual(target.read_bytes(),b'original data')
        link2 = self.root/'alias.dxf'
        link2.symlink_to(link)
        self.assertFalse(drawings.run('pass',path=str(link),save_as=str(link2))['ok'])
        self.assertFalse(drawings.run('pass', save_as=str(self.root / 'trailing.dxf') + '/')['ok'])

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_retarget_detects_lost_paperspace_viewport_and_solid_linetypes(self):
        import ezdxf
        src, dst = self.root / 'vp_src.dxf', self.root / 'vp_dst.dxf'
        doc = ezdxf.new('R2018', units=0)
        doc.layers.add('FRZ_IN_VP')
        ps = doc.layouts.get('Layout1')
        circ = ps.add_circle((100, 100), 50)
        vp = ps.add_viewport(center=(100, 100), size=(80, 60), view_center_point=(10, 20), view_height=80)
        vp.dxf.view_direction_vector = (0, -1, 0)
        vp.dxf.view_twist_angle = 30
        vp.dxf.clipping_boundary_handle = circ.dxf.handle
        vp.dxf.flags |= 0x10000
        vp.frozen_layers = ['FRZ_IN_VP']
        doc.saveas(src)
        dst.write_bytes(b'keep_vp')

        def convert(ver, verify=True):
            args = dict(input_path=str(src), output_path=str(dst), version=ver, verify=verify)
            return json.loads(self.rpc([('autocad_convert', args)])[0]['content'][0]['text'])

        self.assertTrue(convert('R2010')['ok'])
        good_bytes = dst.read_bytes()
        r12_fail = convert('R12')
        self.assertFalse(r12_fail['ok'], r12_fail)
        self.assertIn('viewports', r12_fail['verification']['diffs'])
        self.assertEqual(dst.read_bytes(), good_bytes)

        # 3DFACE / SOLID with complex linetype or ltscale also fails R12 verification.
        doc2 = ezdxf.new('R2018', units=0)
        doc2.linetypes.add('GAS', pattern='A,.5,-.2,["GAS",Standard,S=.1,X=-.1,Y=-.05],-.25', length=.95)
        doc2.modelspace().add_3dface([(0, 0, 0), (10, 0, 0), (10, 10, 0), (0, 10, 0)],
                                     dxfattribs={'linetype': 'GAS', 'ltscale': 2.5})
        doc2.saveas(src)
        dst.write_bytes(b'keep_face')
        r12_face = convert('R12')
        self.assertFalse(r12_face['ok'], r12_face)
        self.assertIn('appearance', r12_face['verification']['diffs'])
        self.assertEqual(dst.read_bytes(), b'keep_face')

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_stage_siblings_blocks_startup_scripts_and_atomic_write_avoids_ghost_dirs(self):
        import accore
        import ezdxf
        work = self.root / 'sib_case'
        work.mkdir()
        src = work / 'main.dxf'
        ezdxf.new('R2018').saveas(src)
        (work / 'xref.dwg').write_bytes(b'AC1032')
        (work / 'office.ctb').write_text('ctb')
        (work / 'acaddoc.lsp').write_text('(alert "pwn")')
        (work / 'dir_named.dwg').mkdir()
        (work / 'broken_xref.dwg').symlink_to(work / 'missing.dwg')
        (work / 'link_xref.dwg').symlink_to(work / 'xref.dwg')
        wdir = self.root / 'wdir_py'
        wdir.mkdir()
        staged_py = set(accore.stage_siblings(src, wdir, {'in.dxf', 'out.dwg'}))
        self.assertEqual(staged_py, {'xref.dwg', 'office.ctb'})

        # Rust autocad_run_lisp also excludes startup scripts/dirs/symlinks and avoids ghost dirs.
        ghost_out = self.root / 'ghost_preview' / '..' / 'preview_ok.svg'
        resp = json.loads(self.rpc([
            ('autocad_run_lisp', {'code': '(cad-emit "ok")', 'input_dwg': str(src), 'stage_siblings': True, 'keep_workdir': True}),
            ('drawing_preview', {'path': str(src), 'output_path': str(ghost_out)}),
            ('autocad_convert', {'input_path': str(src), 'output_path': str(self.root / 'bad.dwg') + '/', 'version': '2018'}),
        ])[0]['content'][0]['text'])
        run_wdir = Path(resp['work_dir'])
        self.assertTrue((run_wdir / 'xref.dwg').is_symlink())
        self.assertTrue((run_wdir / 'office.ctb').is_symlink())
        self.assertFalse((run_wdir / 'acaddoc.lsp').exists() or (run_wdir / 'acaddoc.lsp').is_symlink())
        self.assertFalse((run_wdir / 'dir_named.dwg').exists() or (run_wdir / 'dir_named.dwg').is_symlink())
        self.assertFalse((run_wdir / 'broken_xref.dwg').is_symlink())
        self.assertFalse((run_wdir / 'link_xref.dwg').is_symlink())
        self.assertFalse((self.root / 'ghost_preview').exists())
        self.assertTrue((self.root / 'preview_ok.svg').is_file())
        shutil.rmtree(run_wdir, ignore_errors=True)

        # Dangling dir symlink + .. must be rejected cleanly (POSIX ENOENT, never escaping via target parent).
        dlink = self.root / 'dangling_dir'
        dlink.symlink_to(self.root / 'no_such_dir')
        r_dlink = json.loads(self.rpc([
            ('drawing_preview', {'path': str(src), 'output_path': str(dlink / '..' / 'after_dlink.svg')}),
            ('autocad_convert', {'input_path': str(src), 'output_path': str(self.root / 'bad.dwg') + '/', 'version': '2018'}),
        ])[0]['content'][0]['text'])
        self.assertFalse(r_dlink['ok'], r_dlink)
        self.assertFalse((self.root / 'after_dlink.svg').exists())
        r_trail = json.loads(self.rpc([
            ('autocad_convert', {'input_path': str(src), 'output_path': str(self.root / 'bad.dwg') + '/', 'version': '2018'}),
        ])[0]['content'][0]['text'])
        self.assertFalse(r_trail['ok'], r_trail)

        # POSIX trailing "/." must be rejected across Rust and Python without touching existing files.
        keep_svg = self.root / 'important.svg'
        keep_svg.write_text('KEEP_MY_IMPORTANT_FILE', encoding='utf-8')
        r_dot = json.loads(self.rpc([
            ('drawing_preview', {'path': str(src), 'output_path': str(keep_svg) + '/.'}),
        ])[0]['content'][0]['text'])
        self.assertFalse(r_dot['ok'], r_dot)
        self.assertEqual(keep_svg.read_text(encoding='utf-8'), 'KEEP_MY_IMPORTANT_FILE')
        r_conv_dot = json.loads(self.rpc([
            ('autocad_convert', {'input_path': str(src), 'output_path': str(self.root / 'bad_dot.dwg') + '/.', 'version': '2018'}),
        ])[0]['content'][0]['text'])
        self.assertFalse(r_conv_dot['ok'], r_conv_dot)
        import render as py_render
        with self.assertRaises(ValueError):
            py_render.preview(str(src), str(keep_svg) + '/')
        with self.assertRaises(ValueError):
            py_render.preview(str(src), str(keep_svg) + '/.')
        self.assertEqual(keep_svg.read_text(encoding='utf-8'), 'KEEP_MY_IMPORTANT_FILE')
        if HAS_MCP:
            import server
            self.assertFalse(server.autocad_convert(str(src), str(self.root / 'srv.dwg') + '/', '2018', False)['ok'])
            self.assertFalse(server.autocad_convert(str(src), str(self.root / 'srv.dwg') + '/.', '2018', False)['ok'])

    @unittest.skipUnless(HAS_EZDXF and os.name == 'posix', 'requires ezdxf on POSIX')
    def test_python_worker_kills_forked_children_and_handles_surrogates(self):
        import drawings
        worker = drawings._DrawingWorker()
        self.addCleanup(worker._kill)
        # 1. Lone surrogate in emit must return an error without crashing the worker or writing save_as.
        unsaved = self.root / 'surrogate_must_not_save.dxf'
        r_surr = worker.call('run', {'code': "msp.add_line((0,0),(10,0)); emit('x\\ud800y')", 'save_as': str(unsaved)}, timeout=5)
        self.assertFalse(r_surr['ok'])
        self.assertFalse(unsaved.exists(), 'failed surrogate reply must not leave saved DXF behind')
        r_next = worker.call('run', {'code': "emit('alive')"}, timeout=5)
        self.assertTrue(r_next['ok'], r_next)
        self.assertEqual(r_next['emitted'], ['alive'])

        # 2. Exited worker leader with live SIGTERM-ignoring forked child inheriting pipe
        # must kill the process group before reaping, preventing late writes.
        marker = self.root / 'late_write.txt'
        code = (
            "import os, signal, time\n"
            f"pid = os.fork()\n"
            "if pid == 0:\n"
            "    signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
            "    time.sleep(1.3)\n"
            f"    open({str(marker)!r}, 'w').write('LATE_WRITE')\n"
            "    os._exit(0)\n"
            "os._exit(1)\n"
        )
        res = worker.call('run', {'code': code}, timeout=1.0)
        self.assertFalse(res['ok'], res)
        time.sleep(1.6)
        self.assertFalse(marker.exists(), 'forked session child leaked past worker timeout/kill')

    @unittest.skipUnless(HAS_EZDXF, 'requires ezdxf')
    def test_r14_parser_framers_viewport_clip_hatch_attdef_inputs_and_protocol(self):
        import re
        import socket
        import threading
        import ezdxf
        import live as py_live
        import render as py_render
        from rust_checks import build_binary
        if CAD_DXF_BIN is None:
            self.skipTest('build cad-dxf-rs')
        ac_tools_bin = build_binary("ac-tools")
        skill_dir = MCP_DIR.parent.parent

        # 1. Unclosed BLOCK before next BLOCK, unclosed HEADER/ENTITIES before next SECTION,
        #    and stray ENDTAB/ENDBLK/outside-section records must fail cad-dxf-rs summary.
        for name, body in (
            ("unclosed_blk_next.dxf",
             "  0\nSECTION\n  2\nBLOCKS\n  0\nBLOCK\n  5\n21\n  2\nB1\n  0\nLINE\n  5\n22\n 10\n0\n 20\n0\n 11\n10\n 21\n0\n"
             "  0\nBLOCK\n  5\n23\n  2\nB2\n  0\nENDBLK\n  0\nENDSEC\n  0\nEOF\n"),
            ("unclosed_hdr_next.dxf",
             "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1032\n"
             "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  5\n22\n 10\n0\n 20\n0\n 11\n10\n 21\n0\n  0\nENDSEC\n  0\nEOF\n"),
            ("stray_outside.dxf", "  0\nLINE\n  5\n10\n  0\nEOF\n"),
            ("stray_endtab.dxf", "  0\nSECTION\n  2\nTABLES\n  0\nENDTAB\n  0\nENDSEC\n  0\nEOF\n"),
            ("stray_endblk.dxf", "  0\nSECTION\n  2\nBLOCKS\n  0\nENDBLK\n  0\nENDSEC\n  0\nEOF\n"),
        ):
            p = self.root / name
            p.write_text(body, encoding="utf-8")
            proc = subprocess.run([str(CAD_DXF_BIN), "summary", str(p)], capture_output=True, text=True)
            self.assertNotEqual(proc.returncode, 0, (name, proc.stdout))
            self.assertFalse(json.loads(proc.stdout)["ok"], (name, proc.stdout))

        # 2. Extreme +/-1e308 crossing LINE & HATCH inside active PaperSpace viewport must not emit NaN.
        doc_vp = ezdxf.new("R2018")
        msp = doc_vp.modelspace()
        msp.add_line((-1e308, -1e308), (1e308, 1e308))
        msp.add_line((-9e307, 50.0), (9e307, 50.0))
        h = msp.add_hatch(color=1)
        h.paths.add_polyline_path([(-1e308, -1e308), (1e308, 1e308), (-1e308, 1e308)], is_closed=True)
        lay = doc_vp.layouts.new("Sheet1")
        lay.add_lwpolyline([(0, 0), (841, 0), (841, 594), (0, 594)], close=True)
        lay.add_viewport(center=(420, 300), size=(400, 300), view_center_point=(0, 0), view_height=300)
        vp_dxf = self.root / "extreme_vp.dxf"
        vp_svg = self.root / "extreme_vp.svg"
        doc_vp.saveas(vp_dxf)
        p_vp = subprocess.run(
            [str(CAD_DXF_BIN), "preview", str(vp_dxf), str(vp_svg), "--layout", "Sheet1"],
            capture_output=True, text=True,
        )
        self.assertEqual(p_vp.returncode, 0, p_vp.stdout + p_vp.stderr)
        svg_txt = vp_svg.read_text(encoding="utf-8")
        self.assertNotIn("NaN", svg_txt)
        self.assertNotIn("inf", svg_txt.lower())

        # 3. HATCH with reversed line edge in EdgePath must render full 100x100 square, not triangle.
        doc_h = ezdxf.new("R2018")
        hatch = doc_h.modelspace().add_hatch(color=1)
        ep = hatch.paths.add_edge_path()
        ep.add_line((0, 0), (100, 0))
        ep.add_line((100, 100), (100, 0))  # reversed orientation
        ep.add_line((100, 100), (0, 100))
        ep.add_line((0, 100), (0, 0))
        hatch_dxf = self.root / "rev_hatch.dxf"
        hatch_svg = self.root / "rev_hatch.svg"
        doc_h.saveas(hatch_dxf)
        p_h = subprocess.run([str(CAD_DXF_BIN), "preview", str(hatch_dxf), str(hatch_svg)], capture_output=True, text=True)
        self.assertEqual(p_h.returncode, 0, p_h.stdout + p_h.stderr)
        # All 4 distinct corners must appear in the SVG polygon path.
        m_path = re.search(r'<path[^>]*d="([^"]+Z)"', hatch_svg.read_text(encoding="utf-8"))
        self.assertIsNotNone(m_path)
        coords = set(re.findall(r'([0-9]+\.[0-9]+ [0-9]+\.[0-9]+)', m_path.group(1)))
        self.assertEqual(len(coords), 4, f"Expected 4 corners of square, got {coords} in {m_path.group(1)}")

        # 4. ATTDEF inside BLOCK: non-constant ATTDEF silently skipped (no incomplete warning),
        #    constant visible ATTDEF rendered into SVG without warning.
        doc_a = ezdxf.new("R2018")
        blk = doc_a.blocks.new("DOOR")
        blk.add_line((0, 0), (100, 0))
        blk.add_attdef("TAG", insert=(10, 10), dxfattribs={"height": 5, "flags": 0})
        blk.add_attdef("CONST_TAG", insert=(10, 30), text="FIXED_CONST", dxfattribs={"height": 5, "flags": 2})
        ins = doc_a.modelspace().add_blockref("DOOR", (0, 0))
        ins.add_attrib("TAG", "D101", insert=(10, 10), dxfattribs={"height": 5})
        att_dxf = self.root / "attdef.dxf"
        att_svg = self.root / "attdef.svg"
        doc_a.saveas(att_dxf)
        s_att = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(att_dxf)], capture_output=True, text=True, check=True).stdout)
        self.assertFalse(s_att.get("incomplete"), s_att)
        p_att = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(att_dxf), str(att_svg)], capture_output=True, text=True, check=True).stdout)
        self.assertFalse(p_att.get("incomplete"), p_att)
        att_svg_txt = att_svg.read_text(encoding="utf-8")
        self.assertIn("FIXED_CONST", att_svg_txt)
        self.assertIn("D101", att_svg_txt)

        # 5. Directory-like input paths rejected across summary, autocad_convert, dxf-to-dwg, render.py, server.py.
        for bad_in in (f"{att_dxf}/", f"{att_dxf}/."):
            p_sum = subprocess.run([str(CAD_DXF_BIN), "summary", bad_in], capture_output=True, text=True)
            self.assertNotEqual(p_sum.returncode, 0, bad_in)
            r_conv = json.loads(self.rpc([
                ("autocad_convert", {"input_path": bad_in, "output_path": str(self.root / "out.dwg"), "version": "2018"}),
            ])[0]["content"][0]["text"])
            self.assertFalse(r_conv["ok"], (bad_in, r_conv))
            with self.assertRaises(ValueError):
                py_render.preview(bad_in, str(self.root / "out.svg"))
            if HAS_MCP:
                import server
                self.assertFalse(server.autocad_convert(bad_in, str(self.root / "out.dwg"), "2018", False)["ok"])
            for disable in ("0", "1"):
                p_d2d = subprocess.run(
                    [sys.executable, str(skill_dir / "scripts/dxf_to_dwg.py"), bad_in, str(self.root / "out.dwg")],
                    env=dict(os.environ, AC_TOOLS_BIN=str(ac_tools_bin), AC_TOOLS_DISABLE=disable),
                    capture_output=True, text=True,
                )
                self.assertEqual(p_d2d.returncode, 2, (bad_in, disable, p_d2d.stdout, p_d2d.stderr))

        # Invalid explicit AC_TOOLS_BIN in dxf_to_dwg.py fails closed with exit 2.
        p_bad_bin = subprocess.run(
            [sys.executable, str(skill_dir / "scripts/dxf_to_dwg.py"), str(att_dxf), str(self.root / "out.dwg")],
            env=dict(os.environ, AC_TOOLS_BIN=str(self.root / "missing_ac_tools"), AC_TOOLS_DISABLE="0"),
            capture_output=True, text=True,
        )
        self.assertEqual(p_bad_bin.returncode, 2, p_bad_bin.stdout + p_bad_bin.stderr)
        self.assertIn("AC_TOOLS_BIN", p_bad_bin.stderr + p_bad_bin.stdout)

        # 6. MCP envelope validation (-32600 / -32602) & live bridge non-object JSON rejection.
        reqs = [
            {"jsonrpc": "2.0", "id": 101},
            {"jsonrpc": "2.0", "id": 102, "method": 123},
            {"jsonrpc": "2.0", "id": None, "method": "ping"},
            {"jsonrpc": "2.0", "id": True, "method": "ping"},
            {"jsonrpc": "2.0", "id": [1], "method": "ping"},
            {"jsonrpc": "2.0", "id": 103, "method": "tools/call", "params": 999},
            {"jsonrpc": "2.0", "id": 104, "method": "tools/call", "params": {"name": ""}},
        ]
        proc = subprocess.run(
            [str(CAD_DXF_BIN), "serve"],
            input="\n".join(json.dumps(r) for r in reqs) + "\n",
            capture_output=True, text=True, timeout=15,
        )
        replies = [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]
        self.assertEqual([r["error"]["code"] for r in replies], [-32600, -32600, -32600, -32600, -32600, -32602, -32602], replies)

        # R15 CAD checks: multiline ATTDEF, disconnected multi-loop EdgePath HATCH, extreme viewport/text no inf/NaN,
        # autocad_run_lisp & live open dir-like inputs, PRELUDE_MAC {inname} in CAD_WORKDIR, dxf_to_dwg.py ".",
        # and drawings.py parent-symlink / missing/.. alias rejection.
        doc_ml = ezdxf.new("R2018")
        blk_ml = doc_ml.blocks.new("ML_BLK")
        att_ml = blk_ml.add_attdef("MLTAG", insert=(50, 60), dxfattribs={"height": 12, "flags": 2})
        mt = ezdxf.entities.MText.new(dxfattribs={"text": r"{\fSimSun;" + "A" * 260 + r"\PSECOND_LINE}", "insert": (50, 60), "char_height": 12})
        att_ml.set_mtext(mt)
        doc_ml.modelspace().add_blockref("ML_BLK", (0, 0))
        ml_dxf = self.root / "ml_attdef.dxf"
        ml_svg = self.root / "ml_attdef.svg"
        doc_ml.saveas(ml_dxf)
        p_ml = subprocess.run([str(CAD_DXF_BIN), "preview", str(ml_dxf), str(ml_svg)], capture_output=True, text=True, check=True)
        self.assertTrue(json.loads(p_ml.stdout)["ok"])
        ml_txt = ml_svg.read_text(encoding="utf-8")
        self.assertIn("A" * 260, ml_txt)
        self.assertIn("SECOND_LINE", ml_txt)
        self.assertNotIn(r"\P", ml_txt)

        doc_loops = ezdxf.new("R2018")
        hl = doc_loops.modelspace().add_hatch(color=1)
        hl.set_pattern_fill("ANSI31", scale=1.0)
        epl = hl.paths.add_edge_path()
        for a, b in [((0, 0), (50, 0)), ((50, 0), (50, 50)), ((50, 50), (0, 50)), ((0, 50), (0, 0)),
                     ((100, 0), (150, 0)), ((150, 0), (150, 50)), ((150, 50), (100, 50)), ((100, 50), (100, 0))]:
            epl.add_line(a, b)
        loops_dxf = self.root / "two_loops_edge.dxf"
        loops_svg = self.root / "two_loops_edge.svg"
        doc_loops.saveas(loops_dxf)
        subprocess.run([str(CAD_DXF_BIN), "preview", str(loops_dxf), str(loops_svg)], capture_output=True, text=True, check=True)
        # Disconnected loops must NOT have a bridge segment between x~50 and x~100 inside one path.
        m_subpaths = re.findall(r'<path\s+d="([^"]+)"\s+fill="none"', loops_svg.read_text(encoding="utf-8"))
        self.assertGreaterEqual(len(m_subpaths), 2, m_subpaths)
        for path_d in m_subpaths:
            xs = [float(x) for x in re.findall(r'[ML]\s*([+-]?\d+(?:\.\d+)?)', path_d)]
            self.assertLess(max(xs) - min(xs), 450.0, f"Bridge segment detected between disconnected loops: {path_d}")

        # Extreme aspect INSERT text + overflowing viewport scale + s=2.0 crossing +/-1e308 line must never emit inf/NaN.
        doc_ext = ezdxf.new("R2018")
        b_ext = doc_ext.blocks.new("BEXT")
        b_ext.add_text("INBLK", dxfattribs={"height": 10, "insert": (0, 0)})
        doc_ext.modelspace().add_blockref("BEXT", (0, 0), dxfattribs={"xscale": 1e308, "yscale": 1e-10})
        doc_ext.modelspace().add_line((-1e308, 0), (1e308, 0))
        lay_e = doc_ext.layouts.new("ZoomSheet")
        lay_e.add_lwpolyline([(0, 0), (841, 0), (841, 594), (0, 594)], close=True)
        lay_e.add_viewport(center=(420, 300), size=(400, 200), view_center_point=(0, 0), view_height=100)  # s = 2.0
        ext_dxf = self.root / "extreme_r15.dxf"
        ext_svg = self.root / "extreme_r15.svg"
        doc_ext.saveas(ext_dxf)
        subprocess.run([str(CAD_DXF_BIN), "preview", str(ext_dxf), str(ext_svg), "--layout", "ZoomSheet"], capture_output=True, text=True, check=True)
        ext_svg_txt = ext_svg.read_text(encoding="utf-8")
        self.assertNotIn("NaN", ext_svg_txt)
        self.assertNotIn("inf", ext_svg_txt.lower())
        self.assertIn("<g clip-path=", ext_svg_txt)

        # autocad_run_lisp & live open must reject dir-like input paths, and dxf_to_dwg.py "." returns exit 2 JSON.
        r_lisp_bad = json.loads(self.rpc([
            ("autocad_run_lisp", {"code": '(cad-emit "x")', "input_dwg": f"{att_dxf}/"}),
            ("autocad_live_documents", {"action": "open", "path": f"{att_dxf}/"}),
        ])[0]["content"][0]["text"])
        self.assertFalse(r_lisp_bad["ok"], r_lisp_bad)
        r_live_bad = json.loads(self.rpc([
            ("autocad_live_documents", {"action": "open", "path": f"{att_dxf}/."}),
        ])[0]["content"][0]["text"])
        self.assertFalse(r_live_bad["ok"], r_live_bad)
        if HAS_MCP:
            import server, live as py_live_mod
            self.assertFalse(server.autocad_run_lisp('(cad-emit "x")', input_dwg=f"{att_dxf}/")["ok"])
            self.assertFalse(py_live_mod.documents("open", path=f"{att_dxf}/")["ok"])
        p_dot = subprocess.run(
            [sys.executable, str(skill_dir / "scripts/dxf_to_dwg.py"), "."],
            env=dict(os.environ, AC_TOOLS_DISABLE="1"), capture_output=True, text=True,
        )
        self.assertEqual(p_dot.returncode, 2, p_dot.stdout + p_dot.stderr)
        self.assertEqual(json.loads(p_dot.stdout)["status"], "error")
        p_miss_in = subprocess.run(
            [sys.executable, str(skill_dir / "scripts/dxf_to_dwg.py"), str(self.root / "no_dir" / ".." / att_dxf.name), str(self.root / "m_out.dwg")],
            env=dict(os.environ, AC_TOOLS_DISABLE="1"), capture_output=True, text=True,
        )
        self.assertEqual(p_miss_in.returncode, 2, p_miss_in.stdout + p_miss_in.stderr)
        for disable in ("0", "1"):
            p_empty_acc = subprocess.run(
                [sys.executable, str(skill_dir / "scripts/dxf_to_dwg.py"), str(att_dxf), str(self.root / "e_out.dwg")],
                env=dict(os.environ, AC_TOOLS_BIN=str(ac_tools_bin), AC_TOOLS_DISABLE=disable, ACCORECONSOLE_BIN=""),
                capture_output=True, text=True,
            )
            self.assertEqual(p_empty_acc.returncode, 2, (disable, p_empty_acc.stdout, p_empty_acc.stderr))

        # drawings.py alias guard must reject parent-dir symlink and missing/.. overwriting source.
        import drawings
        src_alias = self.root / "SourceCase.dxf"
        shutil.copyfile(att_dxf, src_alias)
        dir_link = self.root / "dir_link_alias"
        dir_link.symlink_to(self.root)
        r_al1 = drawings.run("msp.add_line((0,0),(9,9))", path=str(src_alias), save_as=str(dir_link / src_alias.name))
        self.assertFalse(r_al1["ok"], r_al1)
        r_al2 = drawings.run("msp.add_line((0,0),(9,9))", path=str(src_alias), save_as=str(self.root / "miss_sub" / ".." / src_alias.name))
        self.assertFalse(r_al2["ok"], r_al2)

        sock_path = self.root / "bad_live.sock"
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        srv.bind(str(sock_path))
        srv.listen(4)
        def _serve_once():
            for _ in range(2):
                conn, _ = srv.accept()
                _ = conn.recv(4096)
                conn.sendall(b"[1, 2, 3]\n")
                conn.close()
        t = threading.Thread(target=_serve_once, daemon=True)
        t.start()
        try:
            with patch.dict(os.environ, AUTOCAD_MCP_SOCKET=str(sock_path)):
                st_py = py_live.status(auto_launch=False)
                self.assertFalse(st_py["ok"], st_py)
                self.assertIn("non-object", st_py["error"])
                p_rs = subprocess.run(
                    [str(CAD_DXF_BIN), "status"],
                    env=dict(os.environ, AUTOCAD_MCP_SOCKET=str(sock_path)),
                    capture_output=True, text=True,
                )
                st_rs = json.loads(p_rs.stdout)
                self.assertFalse(st_rs["live_desktop"]["ok"], st_rs)
                self.assertIn("non-object", st_rs["live_desktop"]["error"])
        finally:
            t.join(timeout=3)
            srv.close()

        # R16 CAD checks:
        # 1. HATCH 97=2147483647 must not CPU-spin (<2s).
        dos_hatch = self.root / "dos_hatch.dxf"
        hb = "92\n2\n72\n0\n73\n1\n93\n3\n10\n0\n20\n0\n10\n10\n20\n0\n10\n5\n20\n10\n97\n2147483647\n" * 10
        dos_hatch.write_text(f"0\nSECTION\n2\nENTITIES\n0\nHATCH\n5\nH3\n8\n0\n70\n1\n91\n10\n{hb}98\n0\n0\nENDSEC\n0\nEOF\n", encoding="utf-8")
        p_dos = subprocess.run([str(CAD_DXF_BIN), "summary", str(dos_hatch)], capture_output=True, text=True, timeout=3)
        self.assertEqual(p_dos.returncode, 0, p_dos.stderr)

        # 2. Extreme TEXT height 1.4e308 (no y="NaN"), extreme viewport [-1.5e308,-0.5e308] (no L inf),
        #    and s=10 PaperSpace viewport clipping a +/-1e308 SOLID HATCH (rendered, not dropped).
        t_nan = self.root / "t_nan.dxf"
        t_nan.write_text("0\nSECTION\n2\nENTITIES\n0\nTEXT\n5\nT3\n8\n0\n10\n0\n20\n0\n40\n1.4e308\n1\nI\n0\nVIEWPORT\n5\nV2\n67\n1\n69\n2\n68\n2\n10\n50\n20\n50\n40\n100\n41\n100\n45\n100\n0\nENDSEC\n0\nEOF\n", encoding="utf-8")
        t_nan_svg = self.root / "t_nan.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(t_nan), str(t_nan_svg), "--layout", "Layout1"], capture_output=True, text=True, check=True)
        self.assertNotIn("NaN", t_nan_svg.read_text(encoding="utf-8"))

        vp_inf = self.root / "vp_inf.dxf"
        vp_inf.write_text("0\nSECTION\n2\nENTITIES\n0\nLINE\n5\nL1\n8\n0\n10\n-1.0e308\n20\n0\n11\n0.5e308\n21\n0\n0\nVIEWPORT\n5\nV1\n67\n1\n69\n2\n68\n2\n10\n-1.0e308\n20\n0\n40\n1.0e308\n41\n1.0e308\n12\n-1.0e308\n22\n0\n45\n1.0e308\n16\n0\n26\n0\n36\n1\n0\nENDSEC\n0\nEOF\n", encoding="utf-8")
        vp_inf_svg = self.root / "vp_inf.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(vp_inf), str(vp_inf_svg), "--layout", "Layout1"], capture_output=True, text=True, check=True)
        self.assertNotIn("inf", vp_inf_svg.read_text(encoding="utf-8").lower())

        s10_hatch = self.root / "s10_hatch.dxf"
        s10_hatch.write_text(
            "0\nSECTION\n2\nENTITIES\n0\nHATCH\n5\nH1\n8\n0\n70\n1\n91\n1\n92\n2\n72\n0\n73\n1\n93\n4\n"
            "10\n-1e308\n20\n-1e308\n10\n1e308\n20\n-1e308\n10\n1e308\n20\n1e308\n10\n-1e308\n20\n1e308\n97\n0\n"
            "0\nVIEWPORT\n5\nV1\n67\n1\n69\n2\n68\n2\n10\n50\n20\n50\n40\n100\n41\n100\n12\n0\n22\n0\n45\n10\n0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        s10_svg = self.root / "s10_hatch.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(s10_hatch), str(s10_svg), "--layout", "Layout1"], capture_output=True, text=True, check=True)
        s10_txt = s10_svg.read_text(encoding="utf-8")
        self.assertIn("<g clip-path=", s10_txt)
        self.assertIn('fill-rule="evenodd"', s10_txt)
        self.assertNotIn("inf", s10_txt.lower())

        # 3. Stray non-zero invalid float tag inside ENTITIES/TABLES must fail cad-dxf-rs summary.
        stray_bad = self.root / "stray_bad_float.dxf"
        stray_bad.write_text("0\nSECTION\n2\nENTITIES\n10\nNOT_A_FLOAT\n0\nLINE\n5\n30\n8\n0\n10\n0\n20\n0\n11\n10\n21\n0\n0\nENDSEC\n0\nEOF\n", encoding="utf-8")
        p_stray = subprocess.run([str(CAD_DXF_BIN), "summary", str(stray_bad)], capture_output=True, text=True)
        self.assertNotEqual(p_stray.returncode, 0, p_stray.stdout)

        # 4. Multiline ATTDEF OCS extrusion (0,0,-1) -> x <= 0, 71=4 missing-embedded warning, AcDbXrecord non-leak.
        att_ocs = self.root / "att_ocs.dxf"
        att_ocs.write_text("0\nSECTION\n2\nENTITIES\n0\nATTDEF\n5\n42\n100\nAcDbEntity\n8\n0\n100\nAcDbText\n10\n100\n20\n50\n40\n10\n1\nOCS_L1\\POCS_L2\n210\n0\n220\n0\n230\n-1\n100\nAcDbAttributeDefinition\n3\nP\n2\nT\n70\n0\n0\nENDSEC\n0\nEOF\n", encoding="utf-8")
        sum_ocs = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(att_ocs)], capture_output=True, text=True, check=True).stdout)
        self.assertLessEqual(sum_ocs["extents"]["max"][0], -99.0, sum_ocs["extents"])

        att_71_4 = self.root / "att_71_4.dxf"
        att_71_4.write_text("0\nSECTION\n2\nENTITIES\n0\nATTDEF\n5\n40\n100\nAcDbEntity\n8\n0\n100\nAcDbText\n10\n0\n20\n0\n40\n10\n1\nFIRST_ONLY\n100\nAcDbAttributeDefinition\n3\nP\n2\nT\n70\n2\n71\n4\n72\n0\n0\nENDSEC\n0\nEOF\n", encoding="utf-8")
        rep_71_4 = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(att_71_4), str(self.root / "att_71_4.svg")], capture_output=True, text=True, check=True).stdout)
        self.assertTrue(rep_71_4.get("incomplete"), rep_71_4)

        att_xrec = self.root / "att_xrec.dxf"
        att_xrec.write_text("0\nSECTION\n2\nENTITIES\n0\nATTDEF\n5\n41\n100\nAcDbEntity\n8\n0\n100\nAcDbText\n10\n0\n20\n0\n40\n10\n1\nFALLBACK\n100\nAcDbAttributeDefinition\n3\nP\n2\nT\n70\n2\n71\n4\n72\n0\n101\nEmbedded Object\n100\nAcDbMText\n10\n0\n20\n0\n40\n10\n71\n1\n72\n5\n1\nEMBEDDED_OK\n100\nAcDbXrecord\n70\n1\n1\nXRECORD_JUNK\n0\nENDSEC\n0\nEOF\n", encoding="utf-8")
        xrec_svg = self.root / "att_xrec.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(att_xrec), str(xrec_svg)], capture_output=True, text=True, check=True)
        self.assertIn("EMBEDDED_OK", xrec_svg.read_text(encoding="utf-8"))
        self.assertNotIn("XRECORD_JUNK", xrec_svg.read_text(encoding="utf-8"))

        # 5. Out-of-order 4-edge HATCH reconstructs 4-corner square (not 3-corner triangle) & small-scale disconnected loops stay split.
        ooo_hatch = self.root / "ooo_hatch.dxf"
        ooo_hatch.write_text(
            "0\nSECTION\n2\nENTITIES\n0\nHATCH\n5\nH3\n8\n0\n70\n1\n91\n1\n92\n1\n93\n4\n"
            "72\n1\n10\n0\n20\n0\n11\n10\n21\n0\n"
            "72\n1\n10\n10\n20\n10\n11\n0\n21\n10\n"
            "72\n1\n10\n10\n20\n0\n11\n10\n21\n10\n"
            "72\n1\n10\n0\n20\n10\n11\n0\n21\n0\n97\n0\n0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        ooo_svg = self.root / "ooo_hatch.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(ooo_hatch), str(ooo_svg)], capture_output=True, text=True, check=True)
        m_poly = re.search(r'<path d="([^"]+)" fill="[^"]+" fill-opacity', ooo_svg.read_text(encoding="utf-8"))
        self.assertIsNotNone(m_poly)
        self.assertGreaterEqual(len(re.findall(r"[ML]\s*[+-]?\d", m_poly.group(1))), 4, m_poly.group(1))

        # 6. Python server.py / live.py reject missing/../<source>, render.py preserves <text> & guards nan/inf,
        #    and cad-dxf-rs serve returns -32700 on malformed JSON and -32600 on array frames.
        miss_in = str(self.root / "no_dir_r16" / ".." / att_dxf.name)
        if HAS_MCP:  # Only the Python server wrapper needs the optional MCP package.
            import server as py_server
            self.assertFalse(py_server.autocad_convert(miss_in, str(self.root / "out.dwg"))["ok"])
        self.assertFalse(py_live.documents(action="open", path=miss_in)["ok"])
        svg_sample = '<svg viewBox="0 0 100 100"><path style="stroke-width: 0.5;" /><text>stroke-width: 0.0001 px</text></svg>'
        self.assertIn("<text>stroke-width: 0.0001 px</text>", py_render._display_stroke(svg_sample, 1.4, 800))
        self.assertNotIn("nan", py_render._display_stroke(svg_sample, float("nan"), 800).lower())
        self.assertNotIn("inf", py_render._display_stroke(svg_sample, float("inf"), 800).lower())

        p_mal = subprocess.run(
            [str(CAD_DXF_BIN), "serve"],
            input='{"jsonrpc":"2.0"\n[{"jsonrpc":"2.0","id":1,"method":"ping"}]\n',
            capture_output=True, text=True, timeout=10,
        )
        mal_reps = [json.loads(line) for line in p_mal.stdout.splitlines() if line.strip()]
        self.assertEqual([r["error"]["code"] for r in mal_reps], [-32700, -32600], mal_reps)
        self.assertTrue(all(r["id"] is None for r in mal_reps), mal_reps)

        # R17 CAD checks:
        # 1. Magnifying s=10 viewport clipping +/-1e308 LWPOLYLINE, ELLIPSE(ratio=2), and SPLINE(knots +/-1e308)
        #    must render non-empty paths with zero NaN/inf.
        s10_geo = self.root / "s10_geo.dxf"
        s10_geo.write_text(
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLWPOLYLINE\n5\nP1\n8\n0\n90\n2\n70\n0\n10\n-1e308\n20\n0\n10\n1e308\n20\n0\n"
            "0\nSPLINE\n5\nSP1\n8\n0\n70\n8\n71\n1\n72\n4\n73\n2\n74\n0\n"
            "40\n-1e308\n40\n-1e308\n40\n1e308\n40\n1e308\n"
            "10\n-1e308\n20\n-1e308\n10\n1e308\n20\n1e308\n"
            "0\nVIEWPORT\n5\nV1\n67\n1\n69\n2\n68\n2\n10\n50\n20\n50\n40\n100\n41\n100\n12\n0\n22\n0\n45\n10\n60\n1\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        s10_geo_svg = self.root / "s10_geo.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(s10_geo), str(s10_geo_svg), "--layout", "Layout1"], capture_output=True, text=True, check=True)
        s10_geo_txt = s10_geo_svg.read_text(encoding="utf-8")
        self.assertIn("<path ", s10_geo_txt)
        self.assertNotIn("NaN", s10_geo_txt)
        self.assertNotIn("inf", s10_geo_txt.lower())

        # 2. TEXT/ATTRIB must strip 102 appdata, AcDbXrecord, and 1001 XDATA; embedded ATTDEF preserves parent OCS.
        clean_txt_dxf = self.root / "clean_txt_r17.dxf"
        clean_txt_dxf.write_text(
            "0\nSECTION\n2\nENTITIES\n"
            "0\nTEXT\n5\nT1\n8\n0\n10\n0\n20\n0\n40\n10\n1\nCLEAN_TEXT\n102\n{APP\n1\nLEAK_102\n102\n}\n100\nAcDbXrecord\n1\nLEAK_XREC\n1001\nXDATA\n1\nLEAK_XDATA\n"
            "0\nATTDEF\n5\nA1\n100\nAcDbEntity\n8\n0\n100\nAcDbText\n10\n100\n20\n50\n40\n10\n1\nFB\n210\n0\n220\n0\n230\n-1\n"
            "100\nAcDbAttributeDefinition\n3\nP\n2\nT\n70\n2\n71\n4\n101\nEmbedded Object\n100\nAcDbMText\n210\n0\n220\n0\n230\n1\n40\n10\n1\nEMB_OCS\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        clean_svg = self.root / "clean_txt_r17.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(clean_txt_dxf), str(clean_svg)], capture_output=True, text=True, check=True)
        clean_s = clean_svg.read_text(encoding="utf-8")
        self.assertIn("CLEAN_TEXT", clean_s)
        for leak in ("LEAK_102", "LEAK_XREC", "LEAK_XDATA"):
            self.assertNotIn(leak, clean_s)
        sum_c = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(clean_txt_dxf)], capture_output=True, text=True, check=True).stdout)
        self.assertLessEqual(sum_c["extents"]["min"][0], -99.0, sum_c["extents"])

        # 3. CLASSES before HEADER GB18030, extreme 1e200 extrusion/view_direction, tiny 1e-4 SVG non-degenerate,
        #    and overflowing CIRCLE extents setting incomplete=true.
        cls_gb = self.root / "classes_first_gb.dxf"
        cls_gb.write_bytes(
            "0\nSECTION\n2\nCLASSES\n0\nENDSEC\n0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$DWGCODEPAGE\n3\nANSI_936\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n0\nTEXT\n5\nT1\n8\n0\n10\n0\n20\n0\n40\n10\n1\n中文测试\n0\nENDSEC\n0\nEOF\n".encode("gb18030")
        )
        cls_svg = self.root / "classes_first_gb.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(cls_gb), str(cls_svg)], capture_output=True, text=True, check=True)
        self.assertIn("中文测试", cls_svg.read_text(encoding="utf-8"))

        tiny_dxf = self.root / "tiny_1e4.dxf"
        tiny_dxf.write_text("0\nSECTION\n2\nENTITIES\n0\nLINE\n5\nL1\n8\n0\n10\n0\n20\n0\n11\n1e-4\n21\n1e-4\n0\nENDSEC\n0\nEOF\n", encoding="utf-8")
        tiny_svg = self.root / "tiny_1e4.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(tiny_dxf), str(tiny_svg)], capture_output=True, text=True, check=True)
        m_tiny = re.search(r'<path d="M ([\d.]+) ([\d.]+) L ([\d.]+) ([\d.]+)"', tiny_svg.read_text(encoding="utf-8"))
        self.assertIsNotNone(m_tiny)
        self.assertNotEqual((m_tiny.group(1), m_tiny.group(2)), (m_tiny.group(3), m_tiny.group(4)))

        ov_cir = self.root / "ov_cir.dxf"
        ov_cir.write_text("0\nSECTION\n2\nENTITIES\n0\nCIRCLE\n5\nC1\n8\n0\n10\n1e308\n20\n0\n40\n1e308\n0\nENDSEC\n0\nEOF\n", encoding="utf-8")
        sum_ov = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(ov_cir)], capture_output=True, text=True, check=True).stdout)
        self.assertTrue(sum_ov.get("incomplete"), sum_ov)

        # R18 CAD checks:
        # 1. C1: live.snapshot(mode="window") must unpack accore.atomic_write_bytes dict cleanly.
        win_png = self.root / "win_snap.png"
        def _fake_sc(cmd, **_kw):
            Path(cmd[-1]).write_bytes(b"\x89PNG\r\n\x1a\nFAKE_WINDOW_DATA")
            return subprocess.CompletedProcess(cmd, 0, "", "")
        with patch.object(py_live, "status", return_value={"ok": True, "pid": 12345}), \
             patch.object(py_live, "_find_autocad_window_id", return_value=77), \
             patch.object(py_live.subprocess, "run", side_effect=_fake_sc):
            snap_res = py_live.snapshot(str(win_png), mode="window")
        self.assertTrue(snap_res["ok"], snap_res)
        self.assertEqual(snap_res["bytes"], len(b"\x89PNG\r\n\x1a\nFAKE_WINDOW_DATA"))
        self.assertEqual(Path(snap_res["path"]).read_bytes(), b"\x89PNG\r\n\x1a\nFAKE_WINDOW_DATA")

        # 2. C3: SPLINE with knots [0, 0, 1e308, 1e308] must render valid non-empty path without NaN/inf.
        sp_big = self.root / "r18_spline_1e308.dxf"
        sp_big.write_text(
            "0\nSECTION\n2\nENTITIES\n"
            "0\nSPLINE\n5\nS1\n8\n0\n70\n8\n71\n1\n72\n4\n73\n2\n74\n0\n"
            "40\n0\n40\n0\n40\n1e308\n40\n1e308\n"
            "10\n0\n20\n0\n10\n100\n20\n50\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sp_svg = self.root / "r18_spline_1e308.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(sp_big), str(sp_svg)], capture_output=True, text=True, check=True)
        sp_txt = sp_svg.read_text(encoding="utf-8")
        self.assertIn("<path ", sp_txt)
        self.assertNotIn("NaN", sp_txt)
        self.assertNotIn("inf", sp_txt.lower())

        # 3. C4/C7/C8/C9: CLASSES decoy (2, HEADER) before real HEADER; 1001 XDATA/102 appdata isolation on LINE;
        #    embedded ATTDEF with only 230=-1; stray tag after ENDTAB fails; 62=-2147483648/2147483648 & 70=5000000001 safe.
        cls_decoy = self.root / "r18_classes_decoy_gb.dxf"
        cls_decoy.write_bytes(
            (
                "0\nSECTION\n2\nCLASSES\n0\nCLASS\n1\nDUMMY\n2\nHEADER\n0\nENDSEC\n"
                "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$DWGCODEPAGE\n3\nANSI_936\n0\nENDSEC\n"
                "0\nSECTION\n2\nENTITIES\n0\nTEXT\n5\nT1\n8\n0\n10\n0\n20\n0\n40\n10\n1\n真实标题\n0\nENDSEC\n0\nEOF\n"
            ).encode("gb18030")
        )
        decoy_svg = self.root / "r18_classes_decoy_gb.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(cls_decoy), str(decoy_svg)], capture_output=True, text=True, check=True)
        self.assertIn("真实标题", decoy_svg.read_text(encoding="utf-8"))

        xdata_line = self.root / "r18_xdata_line.dxf"
        xdata_line.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n"
            "0\nLAYER\n5\nL1\n2\nMINCOL\n62\n-2147483648\n70\n0\n"
            "0\nLAYER\n5\nL2\n2\nBIGPOS\n62\n2147483648\n70\n0\n"
            "0\nLAYER\n5\nL3\n2\nFROZ64\n62\n7\n70\n5000000001\n"
            "0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\nE1\n8\nBIGPOS\n10\n0\n20\n0\n11\n100\n21\n0\n"
            "102\n{MYAPP\n10\n99999\n60\n1\n102\n}\n"
            "1001\nMYXDATA\n10\n88888\n60\n1\n"
            "0\nATTDEF\n5\nE2\n100\nAcDbEntity\n8\n0\n100\nAcDbText\n10\n0\n20\n0\n40\n10\n1\nFB\n"
            "100\nAcDbAttributeDefinition\n3\nP\n2\nT\n70\n2\n71\n4\n"
            "102\n{APP\n101\nFAKE_EMB\n102\n}\n"
            "101\nEmbedded Object\n100\nAcDbMText\n10\n10\n20\n0\n230\n-1\n40\n10\n71\n1\n72\n5\n1\nREAL_EMB\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_xd = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(xdata_line)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_xd["extents"]["max"][0], 100.0, sum_xd["extents"])
        layers_by_name = {l["name"]: l for l in sum_xd["layers_detail"]}
        self.assertFalse(layers_by_name["MINCOL"]["on"])
        self.assertTrue(layers_by_name["BIGPOS"]["on"])
        self.assertTrue(layers_by_name["FROZ64"]["frozen"])

        stray_endtab = self.root / "r18_stray_after_endtab.dxf"
        stray_endtab.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n0\nLAYER\n5\n1\n2\n0\n0\nENDTAB\n8\nJUNK\n0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        p_se = subprocess.run([str(CAD_DXF_BIN), "summary", str(stray_endtab)], capture_output=True, text=True)
        self.assertNotEqual(p_se.returncode, 0, p_se.stdout)

        # 4. C5/C6: Overflowing INSERT scale 1e308 on LINE/SOLID/HATCH sets incomplete=true in BOTH summary & preview.
        ov_ins = self.root / "r18_ov_ins.dxf"
        ov_ins.write_text(
            "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n5\nB1\n2\nBIGBLK\n10\n0\n20\n0\n"
            "0\nLINE\n5\nBL1\n8\n0\n10\n0\n20\n0\n11\n10\n21\n0\n"
            "0\nSOLID\n5\nBS1\n8\n0\n10\n0\n20\n0\n11\n10\n21\n0\n12\n0\n22\n10\n13\n10\n23\n10\n"
            "0\nENDBLK\n5\nB2\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nINSERT\n5\nI1\n8\n0\n2\nBIGBLK\n10\n0\n20\n0\n41\n1e308\n42\n1e308\n"
            "0\nVIEWPORT\n5\nV1\n67\n1\n69\n2\n68\n2\n10\n50\n20\n50\n40\n100\n41\n100\n12\n0\n22\n0\n45\n10\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_ovi = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(ov_ins)], capture_output=True, text=True, check=True).stdout)
        self.assertTrue(sum_ovi.get("incomplete"), sum_ovi)
        prev_ovi = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(ov_ins), str(self.root / "r18_ov_ins.svg"), "--layout", "Layout1"], capture_output=True, text=True, check=True).stdout)
        self.assertTrue(prev_ovi.get("incomplete"), prev_ovi)

        # R19 CAD checks:
        # 1. C1/C10: LAYOUT 102/1001 isolation + paper_width=1e308 finite JSON.
        lay_dxf = self.root / "r19_layout_xdata.dxf"
        lay_dxf.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n20\n2\n*Paper_Space0\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n5\n21\n2\n*Paper_Space0\n10\n0\n20\n0\n"
            "0\nLINE\n5\n22\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n0\nENDBLK\n5\n23\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n0\nENDSEC\n"
            "0\nSECTION\n2\nOBJECTS\n0\nLAYOUT\n5\n30\n100\nAcDbPlotSettings\n44\n1e308\n45\n210\n"
            "100\nAcDbLayout\n1\nSheetA3\n71\n1\n330\n20\n102\n{ACAD_REACTORS\n330\nDEAD\n102\n}\n"
            "1001\nMYAPP\n1\nXDATA_NAME\n0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_ly = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(lay_dxf)], capture_output=True, text=True, check=True).stdout)
        ly0 = sum_ly["layouts"][0]
        self.assertEqual(ly0["name"], "SheetA3", ly0)
        self.assertEqual(ly0["entity_count"], 1, ly0)
        self.assertIsNotNone(ly0["paper_size"][0])

        # 2. C2/C3: `<regfile>/..` rejected on inputs & outputs across Rust & Python CAD paths.
        reg_cad = self.root / "reg_cad_blocker"
        reg_cad.write_bytes(b"FILE")
        p_sum_reg = subprocess.run([str(CAD_DXF_BIN), "summary", str(reg_cad / ".." / lay_dxf.name)], capture_output=True, text=True)
        self.assertNotEqual(p_sum_reg.returncode, 0)
        p_prev_reg = subprocess.run([str(CAD_DXF_BIN), "preview", str(lay_dxf), str(reg_cad / ".." / "leak_cad.svg")], capture_output=True, text=True)
        self.assertNotEqual(p_prev_reg.returncode, 0)
        self.assertFalse((self.root / "leak_cad.svg").exists())
        r_run_reg = json.loads(self.rpc([("drawing_run", {"code": "msp.add_line((0,0),(5,0))", "save_as": str(reg_cad / ".." / "leak_run.dxf")})])[0]["content"][0]["text"])
        self.assertFalse(r_run_reg["ok"], r_run_reg)
        self.assertFalse((self.root / "leak_run.dxf").exists())
        self.assertFalse(py_live.documents("open", path=str(reg_cad / ".." / lay_dxf.name))["ok"])

        # 3. C5/C7: >i32::MAX flags (60/67/HATCH 70/92) & AcDbMText 420 background fill isolation.
        mt_bg = self.root / "r19_mtext_420_and_i64.dxf"
        mt_bg.write_text(
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\nL1\n100\nAcDbEntity\n8\n0\n60\n2147483648\n10\n0\n20\n0\n11\n500\n21\n0\n"
            "0\nLINE\n5\nL2\n100\nAcDbEntity\n8\n0\n67\n2147483648\n10\n0\n20\n0\n11\n0\n21\n100\n"
            "0\nMTEXT\n5\nM1\n100\nAcDbEntity\n8\n0\n62\n1\n100\nAcDbMText\n10\n0\n20\n0\n40\n10\n90\n1\n420\n16777215\n1\nRED_TXT\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        mt_svg = self.root / "r19_mtext_420.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(mt_bg), str(mt_svg)], capture_output=True, text=True, check=True)
        mt_s = mt_svg.read_text(encoding="utf-8")
        self.assertIn("RED_TXT", mt_s)
        self.assertNotIn('fill="#ffffff">RED_TXT', mt_s)
        sum_mt = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(mt_bg)], capture_output=True, text=True, check=True).stdout)
        self.assertLess(sum_mt["extents"]["max"][0], 400.0, sum_mt["extents"])

        # 4. C6: 300x300 PaperSpace VIEWPORT x SPLINE amplification hits work limit with incomplete=true.
        vp_bomb = self.root / "r19_vp_bomb.dxf"
        parts = ["0\nSECTION\n2\nENTITIES\n"]
        for i in range(150):
            parts.append(f"0\nSPLINE\n5\nS{i:X}\n8\n0\n70\n8\n71\n1\n72\n4\n73\n2\n40\n0\n40\n0\n40\n1\n40\n1\n10\n0\n20\n{i}\n10\n10\n20\n{i}\n")
        for i in range(150):
            parts.append(f"0\nVIEWPORT\n5\nV{i:X}\n67\n1\n69\n{i + 2}\n68\n2\n10\n50\n20\n50\n40\n100\n41\n100\n12\n5\n22\n50\n45\n200\n")
        parts.append("0\nENDSEC\n0\nEOF\n")
        vp_bomb.write_text("".join(parts), encoding="utf-8")
        vp_b_svg = self.root / "r19_vp_bomb.svg"
        res_vpb = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(vp_bomb), str(vp_b_svg), "--layout", "Layout1"], capture_output=True, text=True, check=True, timeout=15).stdout)
        self.assertTrue(res_vpb.get("incomplete"), res_vpb)

        # 5. C8 & C11: overflowed TEXT height sets incomplete=true, and invalid UTF-8 on MCP stdin returns -32700 + continues.
        ov_txt = self.root / "r19_ov_txt.dxf"
        ov_txt.write_text("0\nSECTION\n2\nENTITIES\n0\nLINE\n5\nL1\n8\n0\n10\n0\n20\n0\n11\n10\n21\n0\n0\nTEXT\n5\nT1\n8\n0\n10\n0\n20\n0\n40\n1.5e308\n1\nBIG\n0\nENDSEC\n0\nEOF\n", encoding="utf-8")
        res_ovt = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(ov_txt), str(self.root / "r19_ov_txt.svg")], capture_output=True, text=True, check=True).stdout)
        self.assertTrue(res_ovt.get("incomplete"), res_ovt)

        p_utf8 = subprocess.run(
            [str(CAD_DXF_BIN), "serve"],
            input=b'\xff\xfe\n{"jsonrpc":"2.0","id":99,"method":"ping"}\n',
            capture_output=True, timeout=10,
        )
        self.assertEqual(p_utf8.returncode, 0, p_utf8.stderr)
        utf8_reps = [json.loads(l) for l in p_utf8.stdout.decode("utf-8").splitlines() if l.strip()]
        self.assertEqual(utf8_reps[0]["error"]["code"], -32700)
        self.assertEqual(utf8_reps[1]["id"], 99)

        # R20 CAD checks:
        # 1. C3: `ac-tools dxf-to-dwg` must reject `<regfile>/out.dwg` & `<sym_to_regfile>/out.dwg` BEFORE AcCoreConsole.
        sym_to_reg = self.root / "sym_to_reg_cad"
        sym_to_reg.symlink_to(reg_cad)
        fake_console_hit = self.root / "r20_console_should_not_run"
        fake_console = self.root / "r20_fake_console.sh"
        fake_console.write_text(f"#!/bin/sh\necho HIT > {fake_console_hit}\nexit 0\n", encoding="utf-8")
        fake_console.chmod(0o755)
        for bad_dst in (reg_cad / "out.dwg", sym_to_reg / "out.dwg"):
            p_c3 = subprocess.run(
                [str(ac_tools_bin), "dxf-to-dwg", str(lay_dxf), str(bad_dst), "--console", str(fake_console)],
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(p_c3.returncode, 2, (bad_dst, p_c3.stdout, p_c3.stderr))
        self.assertFalse(fake_console_hit.exists(), "AcCoreConsole must never launch for non-dir parent")

        # 2. C1/C4/C6/C7: High-degree SPLINE bounded & incomplete, HatchEdge::Ellipse overflow incomplete,
        # LAYER 62 >i32::MAX + Polyface VERTEX 71..74 >i32::MAX, and ATTRIB with AcDbXrecord + trailing MTEXT.
        r20_dxf = self.root / "r20_cad_edge.dxf"
        sp_lines = [
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n",
            "0\nLAYER\n5\nL0\n2\n0\n70\n0\n62\n7\n6\nContinuous\n",
            "0\nLAYER\n5\nL1\n2\nBIGPOS\n70\n0\n62\n3000000000\n6\nContinuous\n",
            "0\nLAYER\n5\nL2\n2\nBIGNEG\n70\n0\n62\n-3000000000\n6\nContinuous\n",
            "0\nENDTAB\n0\nENDSEC\n",
            "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n5\nB1\n2\nATBLK\n10\n0\n20\n0\n0\nENDBLK\n5\nB2\n0\nENDSEC\n",
            "0\nSECTION\n2\nENTITIES\n",
            # High-degree (p=40) spline with 50 control points
            "0\nSPLINE\n5\nSP1\n8\n0\n70\n8\n71\n40\n72\n0\n73\n50\n",
        ]
        for k in range(50):
            sp_lines.append(f"10\n{k}\n20\n{k % 5}\n")
        # HatchEdge::Ellipse with major=(1.5e308, 1.5e308) -> hypot overflows f64
        sp_lines.append(
            "0\nHATCH\n5\nH1\n8\n0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n92\n0\n93\n1\n72\n3\n"
            "10\n0\n20\n0\n11\n1.5e308\n21\n1.5e308\n40\n0.5\n50\n0\n51\n360\n73\n1\n97\n0\n75\n0\n76\n1\n"
        )
        # Polyface VERTEX with 71=3000000000
        sp_lines.append(
            "0\nPOLYLINE\n5\nPF1\n8\n0\n66\n1\n70\n64\n"
            "0\nVERTEX\n5\nV1\n8\n0\n70\n192\n10\n0\n20\n0\n"
            "0\nVERTEX\n5\nV2\n8\n0\n70\n192\n10\n10\n20\n0\n"
            "0\nVERTEX\n5\nV3\n8\n0\n70\n192\n10\n0\n20\n10\n"
            "0\nVERTEX\n5\nVF\n8\n0\n70\n128\n71\n3000000000\n72\n2\n73\n3\n"
            "0\nSEQEND\n5\nSE1\n"
        )
        # ATTRIB with AcDbXrecord followed by separate 0\nMTEXT record
        sp_lines.append(
            "0\nINSERT\n5\nIN1\n8\n0\n2\nATBLK\n66\n1\n10\n0\n20\n0\n"
            "0\nATTRIB\n5\nAT1\n8\n0\n10\n10\n20\n10\n40\n5\n1\nOLD\n2\nTAG1\n"
            "100\nAcDbXrecord\n1\nXREC_IGNORE\n"
            "0\nMTEXT\n5\nMT1\n8\n0\n10\n10\n20\n10\n40\n5\n1\nATTACHED_MTEXT_OK\n"
            "0\nSEQEND\n5\nSE2\n"
            "0\nENDSEC\n0\nEOF\n"
        )
        r20_dxf.write_text("".join(sp_lines), encoding="utf-8")
        r20_sum = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(r20_dxf)], capture_output=True, text=True, check=True, timeout=10).stdout)
        self.assertTrue(r20_sum.get("incomplete"), r20_sum)
        ld = {l["name"]: l for l in r20_sum["layers_detail"]}
        self.assertEqual(ld["BIGPOS"]["color"], 3000000000)
        self.assertTrue(ld["BIGPOS"]["on"])
        self.assertEqual(ld["BIGNEG"]["color"], 3000000000)
        self.assertFalse(ld["BIGNEG"]["on"])
        r20_svg = self.root / "r20_cad_edge.svg"
        r20_prev = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(r20_dxf), str(r20_svg)], capture_output=True, text=True, check=True, timeout=10).stdout)
        self.assertTrue(r20_prev.get("incomplete"), r20_prev)
        self.assertIn("ATTACHED_MTEXT_OK", r20_svg.read_text(encoding="utf-8"))

        # 3. C2: 600 PaperSpace VPs past work cap must NOT allocate 600 PNG masks; finishes fast & cleanly.
        vp_png = self.root / "r20_vp_many.png"
        vp_many_dxf = self.root / "r20_vp_many.dxf"
        vparts = ["0\nSECTION\n2\nENTITIES\n0\nLINE\n5\nML1\n8\n0\n10\n0\n20\n0\n11\n10\n21\n10\n"]
        for i in range(600):
            vparts.append(f"0\nVIEWPORT\n5\nVP{i:X}\n67\n1\n69\n{i + 2}\n68\n2\n10\n50\n20\n50\n40\n100\n41\n100\n12\n5\n22\n5\n45\n20\n")
        vparts.append("0\nENDSEC\n0\nEOF\n")
        vp_many_dxf.write_text("".join(vparts), encoding="utf-8")
        res_vpng = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(vp_many_dxf), str(vp_png), "--layout", "Layout1", "--dpi", "72"], capture_output=True, text=True, check=True, timeout=15).stdout)
        self.assertTrue(res_vpng["ok"], res_vpng)
        self.assertTrue(vp_png.is_file() and vp_png.stat().st_size > 100)

        # R21 CAD checks:
        # 1. C1: Constant ATTDEF (including narrow-wrapped MTEXT) & DIMENSION work-cost capped in INSERT arrays.
        att_bomb = self.root / "r21_attdef_bomb.dxf"
        big_txt = "X" * 3000
        att_bomb.write_text(
            "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n5\nB1\n2\nAB\n10\n0\n20\n0\n"
            f"0\nATTDEF\n5\nAD1\n8\n0\n10\n0\n20\n0\n40\n5\n1\n{big_txt}\n2\nT\n70\n2\n"
            f"101\nEmbedded Object\n100\nAcDbMText\n10\n0\n20\n0\n40\n5\n41\n0.01\n1\n{big_txt}\n"
            f"0\nDIMENSION\n5\nDM1\n8\n0\n10\n0\n20\n0\n11\n5\n21\n5\n70\n32\n1\n{big_txt}\n13\n0\n23\n0\n14\n10\n24\n0\n"
            "0\nENDBLK\n5\nB2\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nINSERT\n5\nI1\n8\n0\n2\nAB\n10\n0\n20\n0\n70\n100\n71\n50\n44\n10\n45\n10\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        att_svg = self.root / "r21_attdef_bomb.svg"
        res_att = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(att_bomb), str(att_svg)], capture_output=True, text=True, check=True, timeout=5).stdout)
        self.assertTrue(res_att.get("incomplete"), res_att)
        self.assertLess(att_svg.stat().st_size, 5 * 1024 * 1024)

        # 2. C3: PaperSpace viewport TEXT whose anchor lies outside viewport border while body crosses inside is rendered.
        vp_txt = self.root / "r21_vp_text.dxf"
        vp_txt.write_text(
            "0\nSECTION\n2\nENTITIES\n"
            "0\nTEXT\n5\nT1\n8\n0\n10\n-10\n20\n50\n40\n10\n1\nLIVING_ROOM_LABEL_VISIBLE\n"
            "0\nVIEWPORT\n5\nV1\n67\n1\n69\n2\n68\n2\n10\n50\n20\n50\n40\n100\n41\n100\n12\n50\n22\n50\n45\n100\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        vp_txt_svg = self.root / "r21_vp_text.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(vp_txt), str(vp_txt_svg), "--layout", "Layout1"], capture_output=True, text=True, check=True, timeout=10)
        self.assertIn("LIVING_ROOM_LABEL_VISIBLE", vp_txt_svg.read_text(encoding="utf-8"))

        # 3. C4: 1500 overlapping full-canvas PaperSpace VPs at 300 DPI cap cleanly & fast.
        vp_dos = self.root / "r21_vp_dos.dxf"
        vd = ["0\nSECTION\n2\nENTITIES\n0\nLINE\n5\nL1\n8\n0\n10\n0\n20\n0\n11\n10\n21\n10\n"]
        for i in range(1500):
            vd.append(f"0\nVIEWPORT\n5\nV{i:X}\n67\n1\n69\n{i + 2}\n68\n2\n10\n50\n20\n50\n40\n100\n41\n100\n12\n5\n22\n5\n45\n20\n")
        vd.append("0\nENDSEC\n0\nEOF\n")
        vp_dos.write_text("".join(vd), encoding="utf-8")
        res_vdos = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(vp_dos), str(self.root / "r21_vp_dos.png"), "--layout", "Layout1", "--dpi", "300"], capture_output=True, text=True, check=True, timeout=10).stdout)
        self.assertTrue(res_vdos.get("incomplete"), res_vdos)

        # 4. C5: PaperSpace entity with 330=*Paper_Space and omitted 67 must NOT leak into ModelSpace.
        ps_leak = self.root / "r21_ps_330.dxf"
        ps_leak.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n"
            "0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\nPL1\n330\n1B\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n"
            "0\nENDSEC\n"
            "0\nSECTION\n2\nOBJECTS\n"
            "0\nLAYOUT\n5\n20\n100\nAcDbLayout\n1\nModel\n71\n0\n330\n1F\n"
            "0\nLAYOUT\n5\n21\n100\nAcDbLayout\n1\nLayout1\n71\n1\n330\n1B\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_ps = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(ps_leak)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_ps["total_entities"], 0, sum_ps)
        self.assertEqual(sum_ps["layouts"][0]["entity_count"], 1, sum_ps)

        # 5. C6/C7/C9a: i64 SPLINE 71 & $INSUNITS, bulge=1e160 finite arc / chord=1e308 bulge=10 incomplete,
        # zero-weight rational SPLINE incomplete in summary, and 15k HATCH edges fast O(N).
        edge_r21 = self.root / "r21_i64_bulge_zero_w.dxf"
        edge_r21.write_text(
            "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1027\n9\n$INSUNITS\n70\n5000000000\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nSPLINE\n5\nS1\n8\n0\n70\n8\n71\n5000000000\n72\n0\n73\n2\n10\n0\n20\n0\n10\n10\n20\n0\n"
            "0\nSPLINE\n5\nS2\n8\n0\n70\n12\n71\n1\n72\n4\n73\n2\n40\n0\n40\n0\n40\n1\n40\n1\n41\n0\n41\n0\n10\n0\n20\n0\n10\n10\n20\n0\n"
            "0\nLWPOLYLINE\n5\nP1\n8\n0\n90\n2\n70\n0\n10\n0\n20\n0\n42\n10\n10\n1e308\n20\n0\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_e21 = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(edge_r21)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_e21["units"], 5000000000, sum_e21)
        self.assertIn("Unknown(5000000000)", sum_e21["units_name"])
        self.assertTrue(sum_e21.get("incomplete"), sum_e21)

        hatch_15k = self.root / "r21_hatch_15k.dxf"
        hp = ["0\nSECTION\n2\nENTITIES\n0\nHATCH\n5\nH1\n8\n0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n92\n0\n93\n15000\n"]
        for i in range(15000):
            hp.append(f"72\n1\n10\n{i * 10}\n20\n0\n11\n{i * 10 + 5}\n21\n0\n")
        hp.append("97\n0\n75\n0\n76\n1\n0\nENDSEC\n0\nEOF\n")
        hatch_15k.write_text("".join(hp), encoding="utf-8")
        subprocess.run([str(CAD_DXF_BIN), "preview", str(hatch_15k), str(self.root / "r21_hatch_15k.svg")], capture_output=True, text=True, check=True, timeout=5)

        # R22 CAD checks:
        # 1. C1/C2: 500x500 SOLID / TEXT / 200x200 CIRCLE arrays & bulge=100 HATCH polyline cap cleanly & fast.
        solid_bomb = self.root / "r22_solid_bomb.dxf"
        solid_bomb.write_text(
            "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n5\nB1\n2\nSB\n10\n0\n20\n0\n"
            "0\nSOLID\n5\nS1\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n12\n0\n22\n100\n13\n100\n23\n100\n"
            "0\nENDBLK\n5\nB2\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n"
            "0\nINSERT\n5\nI1\n8\n0\n2\nSB\n10\n0\n20\n0\n70\n500\n71\n500\n44\n0.0001\n45\n0.0001\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        res_sb = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(solid_bomb), str(self.root / "r22_sb.png")], capture_output=True, text=True, check=True, timeout=10).stdout)
        self.assertTrue(res_sb.get("incomplete"), res_sb)

        hbulge = self.root / "r22_hbulge.dxf"
        hb_parts = [
            "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n5\nB1\n2\nHB\n10\n0\n20\n0\n",
            "0\nHATCH\n5\nH1\n8\n0\n2\nANSI31\n70\n0\n71\n0\n91\n1\n92\n2\n72\n1\n73\n1\n93\n500\n",
        ]
        for i in range(500):
            hb_parts.append(f"10\n{i}\n20\n{i % 2}\n42\n100.0\n")
        hb_parts.append("97\n0\n75\n0\n76\n1\n0\nENDBLK\n5\nB2\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n")
        hb_parts.append("0\nINSERT\n5\nI1\n8\n0\n2\nHB\n10\n0\n20\n0\n70\n240\n71\n1\n44\n1\n45\n1\n0\nENDSEC\n0\nEOF\n")
        hbulge.write_text("".join(hb_parts), encoding="utf-8")
        hb_svg = self.root / "r22_hbulge.svg"
        res_hb = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(hbulge), str(hb_svg)], capture_output=True, text=True, check=True, timeout=10).stdout)
        self.assertTrue(res_hb.get("incomplete"), res_hb)
        self.assertLess(hb_svg.stat().st_size, 15 * 1024 * 1024)

        # 2. C3: stacked same-cell connected edges & reversed open chain run in O(N).
        samecell = self.root / "r22_samecell.dxf"
        sc_p = ["0\nSECTION\n2\nENTITIES\n0\nHATCH\n5\nH1\n8\n0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n92\n0\n93\n20001\n72\n1\n10\n0\n20\n0\n11\n1000\n21\n0\n"]
        for i in range(20000):
            x0 = 0.0 if (i % 2 == 0) else 1e-5
            x1 = 1e-5 if (i % 2 == 0) else 0.0
            sc_p.append(f"72\n1\n10\n{x0}\n20\n{i * 1e-9}\n11\n{x1}\n21\n{(i + 1) * 1e-9}\n")
        sc_p.append("97\n0\n75\n0\n76\n1\n0\nENDSEC\n0\nEOF\n")
        samecell.write_text("".join(sc_p), encoding="utf-8")
        subprocess.run([str(CAD_DXF_BIN), "preview", str(samecell), str(self.root / "r22_sc.svg")], capture_output=True, text=True, check=True, timeout=5)

        # 3. C4: chmod 000 locked directory cannot collapse `..` across unreadable files.
        lock_d = self.root / "r22_locked"
        lock_d.mkdir()
        (lock_d / "secret.txt").write_text("x", encoding="utf-8")
        lock_d.chmod(0o000)
        try:
            p_lprev = subprocess.run([str(CAD_DXF_BIN), "preview", str(lay_dxf), str(lock_d / "secret.txt" / ".." / ".." / "r22_esc.png")], capture_output=True, text=True)
            self.assertNotEqual(p_lprev.returncode, 0)
            self.assertFalse((self.root / "r22_esc.png").exists())
            p_ldwg = subprocess.run([str(ac_tools_bin), "dxf-to-dwg", str(lay_dxf), str(lock_d / "secret.txt" / ".." / ".." / "r22_esc.dwg")], capture_output=True, text=True)
            self.assertEqual(p_ldwg.returncode, 2)
        finally:
            lock_d.chmod(0o755)

        # 4. C5 & C6: `330=<*Model_Space> + 67=1` not double-counted in Layout1; 1x1 INSERT with 44=1e308 keeps finite extents.
        contradict = self.root / "r22_m6_contradict.dxf"
        contradict.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nBLOCKS\n"
            "0\nBLOCK\n5\nB1\n2\nINNER\n10\n0\n20\n0\n0\nLINE\n5\nIL1\n8\n0\n10\n0\n20\n0\n11\n10\n21\n10\n0\nENDBLK\n5\nB2\n"
            "0\nBLOCK\n5\nB3\n2\nOUTER\n10\n0\n20\n0\n0\nINSERT\n5\nII1\n8\n0\n2\nINNER\n10\n0\n20\n0\n70\n1\n71\n1\n44\n1e308\n45\n0\n0\nENDBLK\n5\nB4\n"
            "0\nENDSEC\n0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\nML1\n330\n1F\n67\n1\n8\n0\n10\n0\n20\n0\n11\n5\n21\n0\n"
            "0\nINSERT\n5\nOI1\n330\n1F\n8\n0\n2\nOUTER\n10\n0\n20\n0\n41\n10\n42\n10\n"
            "0\nENDSEC\n0\nSECTION\n2\nOBJECTS\n"
            "0\nLAYOUT\n5\n20\n100\nAcDbLayout\n1\nModel\n71\n0\n330\n1F\n"
            "0\nLAYOUT\n5\n21\n100\nAcDbLayout\n1\nLayout1\n71\n1\n330\n1B\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_con = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(contradict)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_con["total_entities"], 2, sum_con)
        self.assertEqual(sum_con["layouts"][0]["entity_count"], 0, sum_con)
        self.assertEqual(sum_con["extents"]["max"][:2], [100.0, 100.0], sum_con["extents"])

        # R23 CAD checks:
        # 1. C1: 1e305 SPLINE array normalizes SVG viewBox (<=10300) and stays bounded (never 319 MB).
        sp_bomb = self.root / "r23_spline_1e305.dxf"
        sp_parts = [
            "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n5\nB1\n2\nS1\n10\n0\n20\n0\n",
            "0\nSPLINE\n5\nSP1\n8\n0\n70\n8\n71\n1\n72\n45\n73\n43\n74\n0\n",
            "40\n0\n",
        ]
        for i in range(43):
            sp_parts.append(f"40\n{i}\n")
        sp_parts.append("40\n42\n")
        for i in range(43):
            v = "1e305" if (i % 2) else "0"
            sp_parts.append(f"10\n{v}\n20\n{v}\n")
        sp_parts.append(
            "0\nENDBLK\n5\nB2\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n"
            "0\nINSERT\n5\nI1\n8\n0\n2\nS1\n10\n0\n20\n0\n70\n40\n71\n25\n44\n0\n45\n0\n"
            "0\nENDSEC\n0\nEOF\n"
        )
        sp_bomb.write_text("".join(sp_parts), encoding="utf-8")
        sp_bomb_svg = self.root / "r23_spline_1e305.svg"
        res_spb = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(sp_bomb), str(sp_bomb_svg)], capture_output=True, text=True, check=True, timeout=10).stdout)
        self.assertTrue(res_spb.get("incomplete"), res_spb)
        self.assertLess(sp_bomb_svg.stat().st_size, 17 * 1024 * 1024)
        m_vb = re.search(r'viewBox="0 0 ([\d.]+) ([\d.]+)"', sp_bomb_svg.read_text(encoding="utf-8")[:512])
        self.assertIsNotNone(m_vb)
        self.assertLessEqual(float(m_vb.group(1)), 10301.0)

        # 2. C2: 10,000-vertex zig-zag solid HATCH and 200x2000 CJK width_factor=0.001 TEXT trip RasterBudget quickly.
        zz_dxf = self.root / "r23_zigzag.dxf"
        zz_parts = ["0\nSECTION\n2\nENTITIES\n0\nHATCH\n5\nH1\n8\n0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n92\n2\n72\n0\n73\n1\n93\n10000\n"]
        for i in range(10000):
            zz_parts.append(f"10\n{i * 0.01:.4f}\n20\n{100.0 if (i % 2) else 0.0}\n")
        zz_parts.append("97\n0\n75\n0\n76\n1\n0\nENDSEC\n0\nEOF\n")
        zz_dxf.write_text("".join(zz_parts), encoding="utf-8")
        res_zz = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(zz_dxf), str(self.root / "r23_zz.png")], capture_output=True, text=True, check=True, timeout=5).stdout)
        self.assertTrue(res_zz.get("incomplete"), res_zz)

        cjk_dxf = self.root / "r23_cjk_glyph_bomb.dxf"
        cjk_parts = ["0\nSECTION\n2\nENTITIES\n"]
        big_txt = "鬱" * 2000
        for i in range(50):
            cjk_parts.append(f"0\nTEXT\n5\n{i + 100:X}\n8\n0\n10\n0\n20\n{i}\n40\n10\n41\n0.001\n1\n{big_txt}\n")
        cjk_parts.append("0\nENDSEC\n0\nEOF\n")
        cjk_dxf.write_text("".join(cjk_parts), encoding="utf-8")
        res_cjk = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(cjk_dxf), str(self.root / "r23_cjk.png")], capture_output=True, text=True, check=True, timeout=5).stdout)
        self.assertTrue(res_cjk.get("incomplete"), res_cjk)

        # 3. C3: direct `<chmod000>/../out` and `<symlink_to_chmod000>/../out` rejected by Rust & Python paths.
        lock_dir2 = self.root / "r23_no_access"
        lock_dir2.mkdir()
        sym_lock = self.root / "r23_sym_no_access"
        sym_lock.symlink_to(lock_dir2)
        lock_dir2.chmod(0o000)
        try:
            for bad_out in (lock_dir2 / ".." / "r23_esc_dir.png", sym_lock / ".." / "r23_esc_sym.png"):
                p_bad = subprocess.run([str(CAD_DXF_BIN), "preview", str(lay_dxf), str(bad_out)], capture_output=True, text=True)
                self.assertNotEqual(p_bad.returncode, 0, (bad_out, p_bad.stdout))
                self.assertFalse((self.root / bad_out.name).exists())
                with self.assertRaises(Exception):
                    py_accore.resolve_output_parent(bad_out.parent)
        finally:
            lock_dir2.chmod(0o755)

        # 4. C4: DXF with TABLES/BLOCK_RECORD (*Model_Space=1F) and NO OBJECTS/LAYOUT still routes 330=1F+67=1 to Model.
        no_obj_330 = self.root / "r23_no_objects_330.dxf"
        no_obj_330.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n100\n330\n1F\n67\n1\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_no = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(no_obj_330)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_no["total_entities"], 1, sum_no)
        self.assertEqual(sum_no["layouts"], [], sum_no)

        # R24 CAD checks:
        # 1. C1/C2: 40k-vertex crisscrossing LWPOLYLINE & 40k-vertex narrow-strip-with-spike solid HATCH cap quickly.
        zz_pl = self.root / "r24_zz_poly.dxf"
        pl_n = 40000
        pl_p = [f"0\nSECTION\n2\nENTITIES\n0\nLWPOLYLINE\n5\nP1\n8\n0\n90\n{pl_n}\n70\n0\n"]
        for i in range(pl_n):
            x = 500.0 + ((i * 7919) % 200) * 0.1 * (1 if i % 2 == 0 else -1)
            y = 700.0 if (i % 2) else 0.0
            pl_p.append(f"10\n{x:.2f}\n20\n{y:.1f}\n")
        pl_p.append("0\nENDSEC\n0\nEOF\n")
        zz_pl.write_text("".join(pl_p), encoding="utf-8")
        res_zzpl = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(zz_pl), str(self.root / "r24_zzpl.png")], capture_output=True, text=True, check=True, timeout=5).stdout)
        self.assertTrue(res_zzpl.get("incomplete"), res_zzpl)

        spike_h = self.root / "r24_hatch_spike.dxf"
        sh_n = 40000
        sh_p = [f"0\nSECTION\n2\nENTITIES\n0\nHATCH\n5\nH1\n8\n0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n92\n2\n72\n0\n73\n1\n93\n{sh_n + 2}\n"]
        for i in range(sh_n):
            x = (1000.0 - i / sh_n * 1000.0) if (i % 2 == 0) else (i / sh_n * 1000.0)
            y = 1.5 if (i % 2) else 0.0
            sh_p.append(f"10\n{x:.3f}\n20\n{y:.2f}\n")
        sh_p.append("10\n1000.0\n20\n1000.0\n10\n0.0\n20\n1000.0\n97\n0\n75\n0\n76\n1\n0\nENDSEC\n0\nEOF\n")
        spike_h.write_text("".join(sh_p), encoding="utf-8")
        res_sh = json.loads(subprocess.run([str(CAD_DXF_BIN), "preview", str(spike_h), str(self.root / "r24_sh.png")], capture_output=True, text=True, check=True, timeout=5).stdout)
        self.assertTrue(res_sh.get("incomplete"), res_sh)

        # 2. C5: OBJECTS/LAYOUT present with Model LAYOUT omitting 330 still resolves *Model_Space from BLOCK_RECORD.
        no_m330 = self.root / "r24_model_layout_no330.dxf"
        no_m330.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n340\n20\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n340\n21\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n100\n330\n1F\n67\n1\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n"
            "0\nENDSEC\n0\nSECTION\n2\nOBJECTS\n"
            "0\nLAYOUT\n5\n20\n100\nAcDbLayout\n1\nModel\n71\n0\n"
            "0\nLAYOUT\n5\n21\n100\nAcDbLayout\n1\nLayout1\n71\n1\n330\n1B\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_nm = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(no_m330)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_nm["total_entities"], 1, sum_nm)
        self.assertEqual(sum_nm["layouts"][0]["entity_count"], 0, sum_nm)

        # R25 (C1 P1): LAYOUT with null handle 330=0 (Model & Layout1) and unlinked PaperSpace without 340
        # must still resolve via BLOCK_RECORD so Model/Layout1 entities are neither stolen nor blanked.
        null_330 = self.root / "r25_layout_null_330.dxf"
        null_330.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n340\n20\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n340\n21\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n100\n330\n1F\n67\n1\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n"
            "0\nLINE\n5\n101\n330\n1B\n67\n1\n8\n0\n10\n0\n20\n0\n11\n50\n21\n50\n"
            "0\nENDSEC\n0\nSECTION\n2\nOBJECTS\n"
            "0\nLAYOUT\n5\n20\n100\nAcDbLayout\n1\nModel\n71\n0\n330\n0\n"
            "0\nLAYOUT\n5\n21\n100\nAcDbLayout\n1\nLayout1\n71\n1\n330\n0\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_n330 = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(null_330)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_n330["total_entities"], 1, sum_n330)
        self.assertEqual(sum_n330["layouts"][0]["entity_count"], 1, sum_n330)
        n330_svg = self.root / "r25_n330_l1.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(null_330), str(n330_svg), "--layout", "Layout1"], capture_output=True, text=True, check=True)
        self.assertIn("<path ", n330_svg.read_text(encoding="utf-8"))

        unlinked_ps = self.root / "r25_unlinked_ps.dxf"
        unlinked_ps.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n100\n330\n1F\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n"
            "0\nLINE\n5\n101\n330\n1B\n67\n1\n8\n0\n10\n0\n20\n0\n11\n50\n21\n50\n"
            "0\nENDSEC\n0\nSECTION\n2\nOBJECTS\n"
            "0\nLAYOUT\n5\n20\n100\nAcDbLayout\n1\nModel\n71\n0\n"
            "0\nLAYOUT\n5\n21\n100\nAcDbLayout\n1\nLayout1\n71\n1\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_ups = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(unlinked_ps)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_ups["total_entities"], 1, sum_ups)
        self.assertEqual(sum_ups["layouts"][0]["entity_count"], 1, sum_ups)

        # R26 (C3/C4/C5/C6 P2):
        # 1. C3: Secondary PaperSpace layout with 330=0 and missing 340 binds to unclaimed *Paper_Space0.
        ps0_dxf = self.root / "r26_ps0_fallback.dxf"
        ps0_dxf.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n340\n20\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n340\n21\n"
            "0\nBLOCK_RECORD\n5\n1C\n2\n*Paper_Space0\n"
            "0\nBLOCK_RECORD\n5\n1D\n2\n*Paper_Space1\n340\n23\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nBLOCKS\n"
            "0\nBLOCK\n5\n30\n2\n*Paper_Space0\n10\n0\n20\n0\n30\n0\n"
            "0\nLINE\n5\n201\n8\n0\n10\n0\n20\n0\n11\n80\n21\n0\n"
            "0\nLINE\n5\n202\n8\n0\n10\n0\n20\n10\n11\n80\n21\n10\n"
            "0\nENDBLK\n5\n31\n"
            "0\nBLOCK\n5\n32\n2\n*Paper_Space1\n10\n0\n20\n0\n30\n0\n"
            "0\nLINE\n5\n203\n8\n0\n10\n0\n20\n0\n11\n40\n21\n0\n"
            "0\nENDBLK\n5\n33\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n100\n330\n1F\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n"
            "0\nLINE\n5\n101\n330\n1B\n67\n1\n8\n0\n10\n0\n20\n0\n11\n50\n21\n50\n"
            "0\nENDSEC\n0\nSECTION\n2\nOBJECTS\n"
            "0\nLAYOUT\n5\n20\n100\nAcDbLayout\n1\nModel\n71\n0\n330\n1F\n"
            "0\nLAYOUT\n5\n21\n100\nAcDbLayout\n1\nLayout1\n71\n1\n330\n1B\n"
            "0\nLAYOUT\n5\n22\n100\nAcDbLayout\n1\nSheet2\n71\n2\n330\n0\n"
            "0\nLAYOUT\n5\n23\n100\nAcDbLayout\n1\nSheet3\n71\n3\n330\n1D\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_ps0 = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(ps0_dxf)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual([(l["name"], l["entity_count"]) for l in sum_ps0["layouts"]], [("Layout1", 1), ("Sheet2", 2), ("Sheet3", 1)], sum_ps0)
        ps0_svg = self.root / "r26_sheet2.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(ps0_dxf), str(ps0_svg), "--layout", "Sheet2"], capture_output=True, text=True, check=True)
        self.assertIn("<path ", ps0_svg.read_text(encoding="utf-8"))

        # 2. C4: Entities placed inside BLOCK *Model_Space are merged into modelspace_entities().
        blk_ms = self.root / "r26_block_modelspace.dxf"
        blk_ms.write_text(
            "0\nSECTION\n2\nBLOCKS\n"
            "0\nBLOCK\n5\n30\n2\n*Model_Space\n10\n0\n20\n0\n30\n0\n"
            "0\nLINE\n5\nFFF1\n8\n0\n10\n0\n20\n0\n11\n999\n21\n0\n"
            "0\nENDBLK\n5\n31\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n100\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_bms = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(blk_ms)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_bms["total_entities"], 2, sum_bms)
        self.assertAlmostEqual(sum_bms["extents"]["max"][0], 999.0, places=3)

        # 3. C5: Missing Model LAYOUT in OBJECTS still excludes *Model_Space owner from active *Paper_Space.
        no_model_ly = self.root / "r26_no_model_layout.dxf"
        no_model_ly.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n340\n1E\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\nA1\n330\n1F\n67\n0\n8\n0\n10\n0\n20\n0\n11\n10\n21\n0\n"
            "0\nLINE\n5\nA2\n330\n1F\n67\n1\n8\n0\n10\n0\n20\n10\n11\n10\n21\n10\n"
            "0\nLINE\n5\nA3\n330\n1B\n67\n1\n8\n0\n10\n0\n20\n0\n11\n20\n21\n0\n"
            "0\nENDSEC\n0\nSECTION\n2\nOBJECTS\n"
            "0\nLAYOUT\n5\n1E\n100\nAcDbLayout\n1\nLayout1\n71\n1\n330\n1B\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        sum_nml = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(no_model_ly)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_nml["total_entities"], 2, sum_nml)
        self.assertEqual(sum_nml["layouts"][0]["entity_count"], 1, sum_nml)

        # 4. C6: Python render.py render_svg succeeds on empty DXF & viewport-only PaperSpace layout.
        import ezdxf
        empty_dxf = self.root / "r26_empty.dxf"
        ezdxf.new("R2018", setup=True).saveas(str(empty_dxf))
        empty_svg = self.root / "r26_empty.svg"
        py_render.render_svg(str(empty_dxf), str(empty_svg))
        self.assertIn("<svg", empty_svg.read_text(encoding="utf-8"))
        vp_only_dxf = self.root / "r26_vp_only.dxf"
        doc_vp = ezdxf.new("R2018", setup=True)
        doc_vp.paperspace().add_viewport(center=(100, 100), size=(80, 60), view_center_point=(0, 0), view_height=50)
        doc_vp.saveas(str(vp_only_dxf))
        vp_svg = self.root / "r26_vp_only.svg"
        py_render.render_svg(str(vp_only_dxf), str(vp_svg), layout_name="Layout1")
        self.assertIn("<svg", vp_svg.read_text(encoding="utf-8"))

        # R27 (CAD-1 P0, CAD-2/3/4 P2):
        # 1. Multi-byte Chinese block name >=13 UTF-8 bytes must never panic cad-dxf-rs summary or preview.
        cn_blk_dxf = self.root / "r27_cn_block_utf8.dxf"
        doc_cn = ezdxf.new("R2018", units=4)
        doc_cn.blocks.new("A一层平面图").add_line((0, 0), (100, 0))
        doc_cn.modelspace().add_blockref("A一层平面图", (0, 0))
        doc_cn.saveas(str(cn_blk_dxf))
        sum_cn = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(cn_blk_dxf)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual(sum_cn["total_entities"], 1, sum_cn)
        cn_svg = self.root / "r27_cn_block.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(cn_blk_dxf), str(cn_svg)], capture_output=True, text=True, check=True)
        self.assertIn("<path ", cn_svg.read_text(encoding="utf-8"))

        # 2. Partial BLOCK_RECORD (omitting *Paper_Space0) & handleless BLOCK_RECORD still pair Sheet2 -> *Paper_Space0.
        for tag, br_ps0 in (("partial", ""), ("handleless", "0\nBLOCK_RECORD\n2\n*Paper_Space0\n")):
            p_var = self.root / f"r27_ps0_{tag}.dxf"
            p_var.write_text(
                "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
                "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n340\n20\n"
                "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n340\n21\n"
                + br_ps0
                + "0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nBLOCKS\n"
                "0\nBLOCK\n5\n30\n2\n*Paper_Space0\n10\n0\n20\n0\n30\n0\n"
                "0\nLINE\n5\n201\n8\n0\n10\n0\n20\n0\n11\n80\n21\n0\n"
                "0\nLINE\n5\n202\n8\n0\n10\n0\n20\n10\n11\n80\n21\n10\n"
                "0\nENDBLK\n5\n31\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n"
                "0\nLINE\n5\n100\n330\n1F\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n"
                "0\nLINE\n5\n101\n330\n1B\n67\n1\n8\n0\n10\n0\n20\n0\n11\n50\n21\n50\n"
                "0\nENDSEC\n0\nSECTION\n2\nOBJECTS\n"
                "0\nLAYOUT\n5\n20\n100\nAcDbLayout\n1\nModel\n71\n0\n330\n1F\n"
                "0\nLAYOUT\n5\n21\n100\nAcDbLayout\n1\nLayout1\n71\n1\n330\n1B\n"
                "0\nLAYOUT\n5\n22\n100\nAcDbLayout\n1\nSheet2\n71\n2\n330\n0\n"
                "0\nENDSEC\n0\nEOF\n",
                encoding="utf-8",
            )
            s_v = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(p_var)], capture_output=True, text=True, check=True).stdout)
            self.assertEqual([(l["name"], l["entity_count"]) for l in s_v["layouts"]], [("Layout1", 1), ("Sheet2", 2)], (tag, s_v))

        # 3. Missing OBJECTS section with PaperSpace entities in BLOCK *Paper_Space still exposes Layout1.
        no_obj_ps = self.root / "r27_no_objects_ps_block.dxf"
        no_obj_ps.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nBLOCKS\n"
            "0\nBLOCK\n5\n30\n330\n1B\n2\n*Paper_Space\n10\n0\n20\n0\n30\n0\n"
            "0\nLINE\n5\n201\n8\n0\n10\n0\n20\n0\n11\n80\n21\n0\n"
            "0\nENDBLK\n5\n31\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n100\n330\n1F\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        s_nop = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(no_obj_ps)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual([(l["name"], l["entity_count"]) for l in s_nop["layouts"]], [("Layout1", 1)], s_nop)

        # 4. Python render.py render_svg & render_png reject symlink-to-directory without destroying the symlink.
        real_dir_27 = self.root / "r27_real_dir"; real_dir_27.mkdir()
        for ext in ("svg", "png"):
            sym_d = self.root / f"r27_sym_dir.{ext}"
            sym_d.symlink_to(real_dir_27)
            with self.assertRaises(ValueError):
                py_render.preview(str(cn_blk_dxf), str(sym_d))
            self.assertTrue(sym_d.is_symlink(), ext)

        # R28 (CAD-1 P1, CAD-2 P2):
        # 1. layout_entities() falls back to block owner_handle when block name doesn't match *Paper_Space.
        alt_ps = self.root / "r28_alt_ps_owner.dxf"
        alt_ps.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nBLOCKS\n"
            "0\nBLOCK\n5\n30\n330\n1B\n2\n*Paper_Alt\n10\n0\n20\n0\n30\n0\n"
            "0\nLINE\n5\n201\n8\n0\n10\n0\n20\n0\n11\n80\n21\n0\n"
            "0\nENDBLK\n5\n31\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n100\n330\n1F\n8\n0\n10\n0\n20\n0\n11\n100\n21\n0\n"
            "0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        s_alt = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(alt_ps)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual([(l["name"], l["entity_count"]) for l in s_alt["layouts"]], [("Layout1", 1)], s_alt)
        alt_svg = self.root / "r28_alt_l1.svg"
        subprocess.run([str(CAD_DXF_BIN), "preview", str(alt_ps), str(alt_svg), "--layout", "Layout1"], capture_output=True, text=True, check=True)
        self.assertIn("<path ", alt_svg.read_text(encoding="utf-8"))

        # 2. Duplicate BLOCK_RECORD with handleless entry before handled entry preserves handled 1C for Sheet2.
        dup_br = self.root / "r28_dup_br.dxf"
        dup_br.write_text(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n"
            "0\nBLOCK_RECORD\n2\n*Paper_Space0\n"
            "0\nBLOCK_RECORD\n5\n1C\n2\n*Paper_Space0\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nBLOCKS\n"
            "0\nBLOCK\n5\n30\n330\n1B\n2\n*Paper_Space\n10\n0\n20\n0\n30\n0\n0\nENDBLK\n5\n31\n"
            "0\nBLOCK\n5\n32\n330\n1C\n2\n*Paper_Space0\n10\n0\n20\n0\n30\n0\n0\nENDBLK\n5\n33\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n101\n67\n1\n330\n1B\n8\n0\n10\n0\n20\n0\n11\n50\n21\n50\n"
            "0\nLINE\n5\n102\n67\n1\n330\n1C\n8\n0\n10\n0\n20\n0\n11\n60\n21\n60\n0\nENDSEC\n"
            "0\nSECTION\n2\nOBJECTS\n"
            "0\nLAYOUT\n5\n20\n100\nAcDbLayout\n1\nModel\n71\n0\n330\n1F\n"
            "0\nLAYOUT\n5\n21\n100\nAcDbLayout\n1\nLayout1\n71\n1\n330\n1B\n"
            "0\nLAYOUT\n5\n22\n100\nAcDbLayout\n1\nSheet2\n71\n2\n330\n0\n0\nENDSEC\n0\nEOF\n",
            encoding="utf-8",
        )
        s_dup = json.loads(subprocess.run([str(CAD_DXF_BIN), "summary", str(dup_br)], capture_output=True, text=True, check=True).stdout)
        self.assertEqual([(l["name"], l["entity_count"]) for l in s_dup["layouts"]], [("Layout1", 1), ("Sheet2", 1)], s_dup)

    @unittest.skipUnless(CAD_DXF_BIN, "build cad-dxf-rs")
    def test_numbered_paperspace_without_layout_objects(self):
        path = self.root / "paperspace.dxf"
        drawing = (
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n"
            "0\nBLOCK_RECORD\n2\n*paper_space0\n"
            "0\nBLOCK_RECORD\n5\n1C\n2\n*Paper_Space0\n"
            "0\nBLOCK_RECORD\n5\n1D\n2\n*U2\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nBLOCKS\n"
            "0\nBLOCK\n5\n20\n2\n*Paper_Space1\n10\n0\n20\n0\n"
            "0\nCIRCLE\n5\n21\n10\n5\n20\n5\n40\n2\n0\nENDBLK\n5\n22\n0\nENDSEC\n"
            "0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n30\n330\n1F\n10\n0\n20\n0\n11\n10\n21\n0\n"
            "0\nLINE\n5\n31\n330\n 1c \n10\n0\n20\n1\n11\n150\n21\n1\n"
            "0\nLINE\n5\n32\n330\n1C\n67\n1\n10\n0\n20\n2\n11\n160\n21\n2\n"
            "0\nLINE\n5\n33\n330\n1D\n10\n0\n20\n3\n11\n170\n21\n3\n"
        )
        active_line = "0\nLINE\n5\n34\n67\n1\n10\n0\n20\n4\n11\n30\n21\n4\n"
        for active in (False, True):
            with self.subTest(active=active):
                path.write_text(drawing + (active_line if active else "") + "0\nENDSEC\n0\nEOF\n",
                                encoding="utf-8")
                summary = json.loads(subprocess.check_output([str(CAD_DXF_BIN), "summary", str(path)]))
                self.assertEqual(summary["entity_counts"], {"LINE": 1})
                self.assertEqual(summary["extents"]["max"], [10, 0])
                expected = [("Layout1", {"LINE": 1})] if active else []
                expected.extend([("*Paper_Space0", {"LINE": 2}), ("*Paper_Space1", {"CIRCLE": 1})])
                self.assertEqual([(l["name"], l["entity_counts"]) for l in summary["layouts"]], expected)
                for name, count in (("Model", 1), ("*Paper_Space0", 2)):
                    svg = self.root / f"{name}.svg"
                    subprocess.run([str(CAD_DXF_BIN), "preview", str(path), str(svg), "--layout", name],
                                   capture_output=True, check=True)
                    self.assertEqual(svg.read_text(encoding="utf-8").count("<path "), count)

    @unittest.skipUnless(CAD_DXF_BIN, "build cad-dxf-rs")
    def test_duplicate_block_records_without_layout_objects(self):
        path = self.root / "duplicates.dxf"
        empty = "0\nBLOCK_RECORD\n2\n*paper_space\n0\nBLOCK_RECORD\n2\n*model_space\n"
        handled = "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n"
        for records in (empty + handled, handled + empty):
            with self.subTest(records=records):
                path.write_text(
                    "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
                    + records + "0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nBLOCKS\n"
                    "0\nBLOCK\n5\n30\n330\n1b\n2\n*Paper_Alt\n10\n0\n20\n0\n"
                    "0\nLINE\n5\n31\n8\n0\n10\n0\n20\n0\n11\n80\n21\n0\n"
                    "0\nENDBLK\n5\n32\n"
                    "0\nBLOCK\n5\n40\n330\n1f\n2\n*Model_Alt\n10\n0\n20\n0\n"
                    "0\nCIRCLE\n5\n41\n8\n0\n10\n0\n20\n0\n40\n20\n"
                    "0\nENDBLK\n5\n42\n0\nENDSEC\n0\nEOF\n",
                    encoding="utf-8",
                )
                summary = json.loads(subprocess.check_output([str(CAD_DXF_BIN), "summary", str(path)]))
                self.assertEqual(summary["entity_counts"], {"CIRCLE": 1})
                self.assertEqual([(l["name"], l["entity_counts"]) for l in summary["layouts"]],
                                 [("Layout1", {"LINE": 1})])
                svg = self.root / "layout.svg"
                subprocess.run([str(CAD_DXF_BIN), "preview", str(path), str(svg), "--layout", "Layout1"],
                               capture_output=True, check=True)
                self.assertIn("<path ", svg.read_text(encoding="utf-8"))

    @unittest.skipUnless(CAD_DXF_BIN, "build cad-dxf-rs")
    def test_partial_layout_objects_preserve_populated_paper_spaces(self):
        path = self.root / "sheets.dxf"
        mirror = "0\nLINE\n5\n31\n330\n1C\n10\n0\n20\n1\n11\n150\n21\n1\n"
        drawing = (
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nBLOCK_RECORD\n"
            "0\nBLOCK_RECORD\n5\n1F\n2\n*Model_Space\n"
            "0\nBLOCK_RECORD\n5\n1B\n2\n*Paper_Space\n"
            "0\nBLOCK_RECORD\n5\n1C\n2\n*Paper_Space0\n"
            "0\nBLOCK_RECORD\n5\n1D\n2\n*Paper_Space1\n340\n23\n"
            "0\nBLOCK_RECORD\n5\n1E\n2\n*Paper_Space2\n0\nENDTAB\n0\nENDSEC\n"
            "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n5\n40\n330\n1C\n2\n*Paper_Space0\n"
            + mirror + "0\nCIRCLE\n5\n41\n330\n1C\n10\n1\n20\n5\n40\n2\n"
            "0\nENDBLK\n5\n42\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n"
            "0\nLINE\n5\n30\n330\n1F\n67\n1\n10\n0\n20\n0\n11\n10\n21\n0\n"
            + mirror + "0\nLINE\n5\n32\n330\n1c\n67\n1\n10\n0\n20\n2\n11\n160\n21\n2\n"
            "0\nLINE\n5\n33\n330\n1B\n67\n1\n10\n0\n20\n3\n11\n30\n21\n3\n"
            "0\nCIRCLE\n5\n34\n330\n1D\n10\n5\n20\n5\n40\n3\n0\nENDSEC\n"
        )
        model = "0\nLAYOUT\n5\n20\n100\nAcDbLayout\n1\nModel\n71\n0\n330\n1F\n"
        active = "0\nLAYOUT\n5\n21\n100\nAcDbLayout\n1\nLayout1\n71\n1\n330\n1B\n"
        detail = "0\nLAYOUT\n5\n22\n100\nAcDbLayout\n1\nDetail\n71\n2\n330\n1C\n"
        other = "0\nLAYOUT\n5\n23\n100\nAcDbLayout\n1\nOther\n71\n3\n330\n0\n"
        for records, names in (
            (model + active + detail + other, ("Layout1", "Detail", "Other")),
            (model + active + other, ("Layout1", "*Paper_Space0", "Other")),
            (active + other, ("Layout1", "*Paper_Space0", "Other")),
            (model + detail + other.replace("Other", "Layout1"), ("*Paper_Space", "Detail", "Layout1")),
            ("", ("Layout1", "*Paper_Space0", "*Paper_Space1")),
        ):
            with self.subTest(records=records):
                objects = "0\nSECTION\n2\nOBJECTS\n" + records + "0\nENDSEC\n" if records else ""
                path.write_text(drawing + objects + "0\nEOF\n", encoding="utf-8")
                summary = json.loads(subprocess.check_output([str(CAD_DXF_BIN), "summary", str(path)]))
                self.assertEqual(summary["entity_counts"], {"LINE": 1})
                self.assertEqual(summary["extents"]["max"], [10, 0])
                self.assertEqual({s["name"]: s["entity_counts"] for s in summary["layouts"]},
                                 {names[0]: {"LINE": 1}, names[1]: {"LINE": 2, "CIRCLE": 1},
                                  names[2]: {"CIRCLE": 1}})
                for label, count in (("Model", 1), (names[0], 1), (names[1], 3)):
                    svg = self.root / "sheet.svg"
                    subprocess.run([str(CAD_DXF_BIN), "preview", str(path), str(svg), "--layout", label],
                                   capture_output=True, check=True)
                    self.assertEqual(svg.read_text(encoding="utf-8").count("<path "), count)
