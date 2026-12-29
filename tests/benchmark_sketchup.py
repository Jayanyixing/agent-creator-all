"""Compare a fresh native process with the legacy proxy using an isolated mock Ruby bridge."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import shutil
import socketserver
import statistics
import subprocess
import tempfile
import threading
import time

from test_native_bridge import Peer
from test_native_processing import response


def measure(binary, legacy, runs):
    with tempfile.TemporaryDirectory() as tmp, socketserver.ThreadingTCPServer(("127.0.0.1", 0), Peer) as server:
        host, port = server.server_address
        if host != "127.0.0.1" or port in (0, 9876):
            raise ValueError("Expected an isolated test endpoint")
        server.calls, server.errors, server.respond = [], [], response
        service = threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True)
        service.start()
        rows = {"direct": [], "proxy": []}
        catalog = None
        try:
            for iteration in range(runs + 1):
                for mode in (("direct", "proxy") if iteration % 2 else ("proxy", "direct")):
                    env = dict(HOME=tmp, TMPDIR=tmp, PATH=tmp, SKETCHUP_MCP_HOST=host,
                               SKETCHUP_MCP_PORT=str(port), SKETCHUP_MCP_TIMEOUT="3")
                    if mode == "proxy":
                        env.update(SKETCHUP_MCP_NODE=shutil.which("node"), SKETCHUP_MCP_UPSTREAM=str(legacy))
                    started = time.perf_counter()
                    with subprocess.Popen([str(binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                          text=True, encoding="utf-8", env=env, cwd=tmp) as proc:
                        def request(method, params, number=None):
                            msg = dict(jsonrpc="2.0", method=method, params=params)
                            if number:
                                msg["id"] = number
                            proc.stdin.write(json.dumps(msg) + "\n")
                            proc.stdin.flush()
                            if number:
                                answer = json.loads(proc.stdout.readline())
                                assert answer["id"] == number, answer
                                return answer["result"]
                        request("initialize", dict(protocolVersion="2025-11-25", capabilities={},
                                                   clientInfo={"name": "offline-benchmark", "version": "1"}), 1)
                        request("notifications/initialized", {})
                        listing = request("tools/list", {}, 2)
                        listed = time.perf_counter()
                        result = request("tools/call", dict(name="ping", arguments={}), 3)
                        done = time.perf_counter()
                        proc.stdin.close()
                        proc.wait(timeout=10)
                    assert proc.returncode == 0 and not result.get("isError"), result
                    if catalog is None:
                        catalog = listing
                    assert listing == catalog and len(listing["tools"]) == 60
                    if iteration:
                        rows[mode].append([(listed - started) * 1000, (done - started) * 1000])
            assert not server.errors and len(server.calls) == 2 * (runs + 1)
        finally:
            server.shutdown()
            service.join(3)
    medians = {k: [statistics.median(values) for values in zip(*pairs)] for k, pairs in rows.items()}
    return {"columns_ms": ["startup_to_tools_list", "startup_to_mock_ping"],
            "runs": runs, "median_ms": medians, "speedup": [p / d for p, d in zip(medians["proxy"], medians["direct"])],
            "raw_ms": rows}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("upstream", type=Path)
    parser.add_argument("--runs", type=int, default=11)
    args = parser.parse_args()
    if args.runs < 1 or not args.upstream.is_file() or not shutil.which("node"):
        parser.error("A positive run count, locally installed reference upstream and Node are required for comparison.")
    print(json.dumps(measure(args.binary.resolve(), args.upstream.resolve(), args.runs), indent=2))
