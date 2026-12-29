"""Offline stock-tool contracts and client-side calculations, using only a mock SU socket."""
from __future__ import annotations

import base64
import hashlib
import json
from pathlib import Path
import socketserver
import subprocess
import tempfile
import threading
import unittest

from rust_checks import CARGO, build_binary
from test_native_bridge import Peer, success, text

DATA = Path(__file__).resolve().parents[1] / "skills/agent-creator-mac/mcp/sketchup/native_data"
ROOM = dict(room="bedroom", name="卧室", points=[[0, 0], [4800, 0], [4800, 4200], [0, 4200]])


def response(request):
    cmd = request["cmd"]
    if cmd == "ping":
        return success(dict(model="Demo", sketchup="2026", bridge="1.10.0", run_ruby=True))
    if cmd == "measure_tags":
        return success(dict(tags=[dict(tag="FL-01 Floor", plan_area_m2=12,
                                       up_m2=12, down_m2=12, count=1),
                                  dict(tag="LT-01 Light", count=3)],
                            rooms=[], excluded={}, untagged=[], hidden=[]))
    if cmd == "check_model":
        return success(dict(summary=dict(saved=False, length_unit="mm"), raw_top_faces=4,
                            tags_in_use=["Room", "FL-01 Floor"]))
    if cmd == "check_design":
        return success(dict(objects_checked=7, issues=[dict(check="ceiling_height", value_mm=2000)],
                            kitchen_items=[], hidden=[], not_checked=[]))
    if cmd == "furnish":
        return success(dict(items=[], room=dict(id=52, name="卧室")))
    if cmd == "plan_tree":
        root = {"id": 12, "def": 0, "name": "Desk", "tag": "FN-01 Desk", "hid": False,
                "t": [1,0,0,0,1,0,0,0,1,0,0,0]}
        definition = dict(ref=46, name="Desk", group=False, nf=1, ne=4, k="updated",
                          ob=[0,0,0,1200,600,750], kids=[], m=[0]*10)
        return success(dict(model="Demo", unit="mm", defs=[definition], roots=[root],
                            loose_faces=0, faces=1, tags=["FN-01 Desk"], materials=[]))
    if cmd == "plan_geometry":
        return success(dict(geo={"46":dict(k="updated",p=[0,0,750,1200,0,750,1200,600,750,0,600,750],
                                           t=[0,1,2,0,2,3], f=[2],
                                           e=[0,1,0,0,-1,1,2,0,0,-1,2,3,0,0,-1,3,0,0,0,-1])}))
    return success(request["params"])


def exercise(binary, home, calls, legacy=None, enhanced=True):
    with socketserver.ThreadingTCPServer(("127.0.0.1", 0), Peer) as srv:
        host, port = srv.server_address
        assert port != 9876 and port != 0
        srv.calls, srv.errors, srv.respond = [], [], response
        thread = threading.Thread(target=srv.serve_forever, args=(0.01,), daemon=True)
        thread.start()
        try:
            env = dict(HOME=str(home), TMPDIR=str(home), PATH=str(home),
                       SKETCHUP_MCP_HOST=host, SKETCHUP_MCP_PORT=str(port),
                       SKETCHUP_MCP_ENHANCED="1" if enhanced else "0")
            if legacy:
                env.update(SKETCHUP_MCP_NODE=legacy[0], SKETCHUP_MCP_UPSTREAM=legacy[1])
            req = [{"jsonrpc":"2.0","id":1,"method":"initialize",
                    "params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"fixture","version":"1"},"capabilities":{}}},
                   {"jsonrpc":"2.0","method":"notifications/initialized"},
                   {"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}]
            req.extend({"jsonrpc":"2.0","id":i,"method":"tools/call","params":{"name":n,"arguments":a}}
                       for i,(n,a) in enumerate(calls,3))
            proc = subprocess.run([binary], cwd=home, env=env, text=True, input="".join(json.dumps(x)+"\n" for x in req),
                                  capture_output=True, timeout=30, check=True)
            replies = [json.loads(x) for x in proc.stdout.splitlines()]
            assert not srv.errors and len(replies)==len(calls)+2, (srv.errors,proc.stderr)
            return [item["result"] for item in replies], srv.calls
        finally:
            srv.shutdown()
            thread.join(3)


@unittest.skipUnless(CARGO, "requires Cargo")
class DesktopProcessing(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = build_binary("sketchup-mcp-rs")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root=Path(tmp.name).resolve()

    def test_catalog_and_plain_commands(self):
        raw=json.loads((DATA/"tools.json").read_text())
        (init, stock), trace=exercise(self.binary,self.root,[],enhanced=False)
        self.assertEqual(stock["tools"],raw)
        self.assertEqual(len(raw),40)
        self.assertFalse(trace)
        results,trace=exercise(self.binary,self.root,[
            ("setup_tags",dict(tags=["FL-02 Floor","LT-01 Light"])),
            ("create_room",dict(name="[1]",points=ROOM["points"],floor={"tag":"FL-02 Floor"})),
            ("create_scenes",dict(labels={"elevation":"Wall"})),
            ("insert_furniture",dict(type="sofa_track_arm",options={"fridge":"none"},tag="FN-01")),
            ("purge_unused",dict(keep_standard_tags=False)),
        ])
        names={t["name"]:t for t in results[1]["tools"]}
        self.assertEqual(len(names),60)
        # Golden 80aacb6 + stock 1.10.0 snapshot. Includes schemas, defaults,
        # annotations, descriptions and tool order, ignoring object key order.
        canonical=json.dumps(results[1]["tools"],sort_keys=True,separators=(",",":")).encode()
        self.assertEqual(hashlib.sha256(canonical).hexdigest(),
                         "8f2d636ea00a01400f7ec54f54fd60dbca1cb61324ff37d00e0e5c405e294bca")
        self.assertFalse(names["capture_views"]["annotations"]["readOnlyHint"])
        for result in results[2:]:
            self.assertFalse(result.get("isError"),result)
        tags,room,scenes,chair,purge=[c["params"] for c in trace]
        self.assertEqual(tags["tags"][0]["folder_code"],"FL")
        self.assertEqual(room["name"],"[1]")
        self.assertEqual(room["tag_styles"]["FL-02 Floor"]["color"],tags["tags"][0]["color"])
        self.assertEqual(scenes["labels"]["elev"],"Wall")
        self.assertNotIn("fridge",chair["options"])
        self.assertEqual(purge,dict(purge_only=True,keep_codes=[]))

    def test_calculations(self):
        csv=str(self.root/"takeoff.csv")
        target=str(self.root/"desk.dxf")
        calls=[("check_model",{}),("check_design",{}),("interior_takeoff",dict(csv_path=csv)),
               ("interior_takeoff",dict(compare_with=csv)),("furnish_room",ROOM),
               ("furnish_room",dict(ROOM,dry_run=False)),("plan_symbols",dict(list_only=True,preview=True)),
               ("plan_symbols",dict(dxf_path=target,json_path=str(self.root/"desk.json"),preview=True)),
               ("elevation_symbols",dict(look="north",preview=False))]
        results,trace=exercise(self.binary,self.root,calls)
        out=[]
        for (name,_),r in zip(calls,results[2:]):
            self.assertFalse(r.get("isError"),(name,r))
            out.append(json.loads(text(r)))
        self.assertIn("raw_top",[i["id"] for i in out[0]["issues"]])
        self.assertEqual(out[1]["counts"]["ceiling_height"],1)
        self.assertEqual(len(out[2]["rows"]),2)
        self.assertTrue(Path(csv).read_bytes().startswith(b"\xef\xbb\xbf"))
        self.assertIn("compared_with",out[3])
        self.assertTrue(out[4]["dry_run"])
        self.assertEqual(out[5]["room_group"]["id"],52)
        self.assertEqual(sum(c["cmd"]=="furnish" for c in trace),1)
        self.assertEqual(out[6]["pieces"],1)
        self.assertTrue(base64.b64decode(results[8]["content"][1]["data"]).startswith(b"\x89PNG"))
        self.assertTrue(Path(target).read_bytes().rstrip().endswith(b"EOF"))
        self.assertEqual(out[7]["pieces"],1)
        self.assertIn("symbols",out[8])
