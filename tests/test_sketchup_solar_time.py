"""Exercise the emitted ShadowInfo updates on an isolated desktop peer."""
import base64
import json
import subprocess
import unittest

import test_native_bridge as bridge
from rust_checks import CARGO, build_binary
from test_sketchup_camera import CUBE, RUBY


MODEL = CUBE.split("eval(STDIN.read)")[0] + r"""
class Shadow < Hash
  attr_reader :writes
  def initialize
    @writes = []
    replace('DisplayShadows'=>false, 'ShadowTime'=>Time.utc(2026,3,12,13,55),
            'TZOffset'=>8.0, 'DaylightSavings'=>false)
  end
  def []=(key, value)
    @writes << key
    super
    if key == 'ShadowTime' && ARGV[1] == 'fail' && !@failed
      @failed = true
      raise 'Interrupted time update'
    end
  end
end
class Sketchup::Model
  def shadow_info; @shadow ||= Shadow.new; end
  def shots; @shots ||= []; end
  def state
    s = shadow_info
    [s['DisplayShadows'], s['ShadowTime'].utc.strftime('%FT%T'), s['TZOffset'], s['DaylightSavings']]
  end
  alias save_image write_image
  def write_image(opts)
    shots << state
    save_image(opts)
  end
end
model = Sketchup.active_model
begin
  eval(STDIN.read)
rescue StandardError => e
  puts 'ERROR: ' + e.message
end
puts JSON.generate([model.state, model.shots, model.shadow_info.writes])
"""


@unittest.skipUnless(CARGO and RUBY, "requires Ruby and Rust")
class SolarTimeTest(unittest.TestCase):
    initial = [False, "2026-03-12T13:55:00", 8, False]

    def call(self, requests, failure=False):
        peer = bridge.NativeBridgeTest()
        peer.binary = build_binary("sketchup-mcp-rs")
        peer.setUp()
        self.addCleanup(peer.doCleanups)
        png = base64.b64encode(bridge.png([1, 2, 3])).decode()
        states = []

        def execute(req):
            self.assertEqual(req["cmd"], "run_ruby")
            p = subprocess.run([RUBY, "-e", MODEL, png, "fail" if failure else "ok"],
                               input=req["params"]["code"], text=True, capture_output=True, timeout=5)
            self.assertEqual(p.returncode, 0, p.stderr)
            reply, state = p.stdout.splitlines()
            states.append(json.loads(state))
            if reply.startswith("ERROR:"):
                return {"ok": False, "error": reply}
            return bridge.success({"stdout": reply})

        replies, _ = peer.call(requests, execute)
        return replies, states

    def test_invalid_dates_rejected_before_first_shot_or_setting(self):
        requests = []
        for when in ("2026-02-29T12:00", "2026-13-01T00:00", "2024-02-29T25:00",
                     "2026-06-21T24:00:00", "2026-12-31 10:61",
                     "2026-08-01T12:01:60", "2026-12-22T15:00:bad"):
            requests.append(("capture_views", {"views": ["Section", {"shadow_time_iso": when}], "format": "png"}))
            requests.append(("set_shadow_info", {"display": True, "tz_offset": 2, "time_iso": when}))
        replies, states = self.call(requests)
        for req, reply, state in zip(requests, replies, states):
            with self.subTest(request=req):
                self.assertTrue(reply.get("isError"), reply)
                self.assertIn("time_iso", bridge.text(reply))
                self.assertEqual(state, [self.initial, [], []])

    def test_local_solar_clock_and_explicit_settings(self):
        when = "2024-02-29T15:42:03+05:30"
        views = [{"shadow_time_iso": when}, {"shadow_time_iso": "2024-02-29 09:00", "display_shadows": False},
                 {"shadow_time_iso": "2024-02-29T18:30:45.000Z"}, "current"]
        replies, states = self.call([("capture_views", {"views": views, "format": "png"}),
                                     ("set_shadow_info", {"time_iso": when, "tz_offset": 5.5, "daylight_savings": True}),
                                     ("set_shadow_info", {})])
        for reply in replies:
            self.assertFalse(reply.get("isError"), reply)
        self.assertEqual(states[0][0], self.initial)
        self.assertEqual(states[0][1], [[True, "2024-02-29T15:42:03", 8, False],
                                        [False, "2024-02-29T09:00:00", 8, False],
                                        [True, "2024-02-29T18:30:45", 8, False], self.initial])
        self.assertEqual(states[1][0], [False, "2024-02-29T15:42:03", 5.5, True])
        self.assertEqual(states[2], [self.initial, [], []])

    def test_setter_failure_restores_partial_updates(self):
        when = "2024-02-29T15:42"
        replies, states = self.call([
            ("capture_views", {"views": [{"shadow_time_iso": when}], "format": "png"}),
            ("set_shadow_info", {"display": True, "tz_offset": 1, "time_iso": when}),
        ], failure=True)
        for reply, (state, shots, writes) in zip(replies, states):
            self.assertTrue(reply.get("isError"), reply)
            self.assertIn("Interrupted time update", bridge.text(reply))
            self.assertIn("ShadowTime", writes)
            self.assertFalse(shots)
            self.assertEqual(state, self.initial)
