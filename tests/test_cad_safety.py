"""Exercise the actual local DXF worker with a temporary conversion stub."""
from __future__ import annotations
import json
import os
from pathlib import Path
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

    def rpc(self, queries):
        if CAD_DXF_BIN is None:
            self.skipTest('build cad-dxf-rs')
        data = ''.join(json.dumps(dict(jsonrpc="2.0",id=i,method="tools/call",
                     params=dict(name=n,arguments=a)))+'\n' for i,(n,a) in enumerate(queries))
        p = subprocess.run([str(CAD_DXF_BIN)],input=data,env=dict(os.environ,**self.env),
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
