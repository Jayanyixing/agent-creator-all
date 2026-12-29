"""Exercise the actual local DXF worker with a temporary conversion stub."""
from __future__ import annotations
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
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
        for name in ('gemini', 'CODEX_HOME', 'HERMES_HOME'):
            with self.subTest(profile=name):
                home = self.root / name
                self.env.update(HOME=str(home), CODEX_HOME='', HERMES_HOME='')
                root = home / '.gemini'
                if name != 'gemini':
                    root = home / 'custom'
                    self.env[name] = str(root)
                worker = root / 'skills/agent-creator-mac/mcp/autocad/drawings.py'
                worker.parent.mkdir(parents=True)
                worker.write_text('import json\ninput()\nprint(json.dumps({"ok": True, "path": __file__}))\n')
                response = self.rpc([('drawing_run', dict(code='pass'))], binary=binary)[0]
                result = json.loads(response['content'][0]['text'])
                self.assertEqual(result.get('path'), str(worker), result)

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
    def test_retarget_preserves_multiline_attributes_and_layer_colors(self):
        import ezdxf
        from ezdxf.entities import MText
        src, dest = self.root / 'base.dxf', self.root / 'delivery.dxf'
        for key, version in [('multiline_attributes', 'R2010'), ('layer_true_colors', 'R2000')]:
            with self.subTest(diff=key):
                doc = ezdxf.new('R2018', units=4)
                if key == 'multiline_attributes':
                    doc.blocks.new('ROOM').add_line((0, 0), (300, 0))
                    insert = doc.modelspace().add_blockref('ROOM', (0, 0))
                    attr = insert.add_attrib('NAME', '')
                    attr.set_mtext(MText.new(dxfattribs={'text': r'OFFICE\PAREA: 30 sqm'}))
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
