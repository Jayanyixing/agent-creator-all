"""Run the emitted camera Ruby on a cube without touching a desktop model."""
import base64
import math
import shutil
import subprocess
import unittest

import test_native_bridge as bridge
from rust_checks import CARGO, build_binary


RUBY = shutil.which("ruby")
CUBE = r"""
class Numeric
  def mm; self / 25.4; end
end
module Geom
  class Vector3d < Struct.new(:x, :y, :z)
    def length; Math.sqrt(self % self); end
    def normalize!; n = length; self.x /= n; self.y /= n; self.z /= n; self; end
    def normalize; dup.normalize!; end
    def reverse; self.class.new(-x, -y, -z); end
    def %(v); x*v.x + y*v.y + z*v.z; end
    def cross(v); self.class.new(y*v.z-z*v.y, z*v.x-x*v.z, x*v.y-y*v.x); end
    def offset(v,d); self.class.new(x+d*v.x, y+d*v.y, z+d*v.z); end
    def -(v); self.class.new(x-v.x, y-v.y, z-v.z); end
  end
  class BoundingBox
    def initialize; @corners = []; end
    def add(v); @corners << v; end
    def corner(i); @corners.fetch(i); end
    def empty?; @corners.empty?; end
    def center; Vector3d.new(0.0,0.0,0.0); end
    def min; @corners.first; end
    def max; @corners.last; end
    def width; max.x-min.x; end
    def height; max.y-min.y; end
    def depth; max.z-min.z; end
    def diagonal; (max-min).length; end
  end
end
Z_AXIS = Geom::Vector3d.new(0.0,0.0,1.0)
Y_AXIS = Geom::Vector3d.new(0.0,1.0,0.0)
module Sketchup
  class Camera < Struct.new(:eye, :target, :up, :perspective, :height)
    def perspective?; perspective; end
  end
  class Page < Struct.new(:name)
    def valid?; true; end
  end
  class Model
    attr_accessor :camera, :selected_page
    def initialize
      @camera = Camera.new(Y_AXIS, Z_AXIS, Z_AXIS, false, 100.mm)
      @pages = [Page.new("Model"), Page.new("Section")]
      @selected_page = @pages.first
    end
    def active_view; self; end
    def vpheight; 900; end
    def vpwidth; 1600; end
    def invalidate; end
    def pages; self; end
    def [](name); @pages.find { |p| p.name == name }; end
    def find(&block); @pages.find(&block); end
    def layers; []; end
    def shadow_info; {}; end
    def options; {}; end
    def find_entity_by_id(id); self; end
    def bounds
      b = Geom::BoundingBox.new
      [-5000.mm,5000.mm].repeated_permutation(3).each { |v| b.add(Geom::Vector3d.new(*v)) }
      b
    end
    def write_image(opts)
      warn "height=#{camera.height * 25.4}"
      warn "scene=#{selected_page.name}"
      File.binwrite(opts[:filename], Base64.decode64(ARGV.fetch(0)))
      true
    end
  end
  def self.active_model; @model ||= Model.new; end
end
eval(STDIN.read)
warn "height=#{Sketchup.active_model.camera.height * 25.4}"
warn "scene=#{Sketchup.active_model.pages.selected_page.name}"
"""


@unittest.skipUnless(RUBY and CARGO, "requires Ruby and Rust")
class FrameTest(unittest.TestCase):
    def frames(self, requests):
        peer = bridge.NativeBridgeTest()
        peer.binary = build_binary("sketchup-mcp-rs")
        peer.setUp()
        self.addCleanup(peer.doCleanups)
        heights, pages = [], []
        png = base64.b64encode(bridge.png([10, 30, 40])).decode()

        def execute(req):
            self.assertEqual(req["cmd"], "run_ruby")
            proc = subprocess.run([RUBY, "-e", CUBE, png], input=req["params"]["code"],
                                  text=True, capture_output=True, timeout=5)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            heights.extend(float(v[7:]) for v in proc.stderr.splitlines() if v.startswith("height="))
            pages.extend(v[6:] for v in proc.stderr.splitlines() if v.startswith("scene="))
            return bridge.success({"stdout": proc.stdout})

        replies, _ = peer.call(requests, execute)
        for reply in replies:
            self.assertFalse(reply.get("isError"), reply)
        return heights, pages

    def test_mixed_capture_resets_the_scene_before_current_and_entity_shots(self):
        views = ["Section", "current", {"scene": "Section"}, {"entity_ids": [1], "perspective": False}]
        _, pages = self.frames([("capture_views", {"views": views, "format": "png"})])
        self.assertEqual(pages, ["Section", "Model", "Section", "Model", "Model"])

    def test_camera_and_capture_fit_all_eight_corners_and_restore(self):
        # Camera-space vertical span of a 10 m cube for a diagonal view.
        def fitted(slope):
            return 10000 * 1.25 * (2 + 2 * slope) / math.sqrt(2 * (2 + slope * slope))

        specs = [dict(direction=d, perspective=False) for d in ("iso", "top", "front", [1, 1, 1])]
        requests = [("set_camera", dict(s, zoom_to_ids=[1])) for s in specs]
        requests.append(("capture_views", {"views": [dict(s, entity_ids=[1]) for s in specs], "format": "png"}))
        heights, _ = self.frames(requests)
        # Keep the different "iso" presets of set_camera and capture_views.
        common = [12500, 12500, fitted(1)]
        expected = [fitted(.85), *common, fitted(1), *common, 100]
        self.assertEqual(len(heights), len(expected))
        for actual, target in zip(heights, expected):
            self.assertAlmostEqual(actual, target, places=5)
