"""Check emitted desktop Ruby against a nested model without a SketchUp session."""
import base64
import json
import subprocess
import unittest

import test_native_bridge as bridge
from rust_checks import CARGO, build_binary
from test_sketchup_camera import CUBE, RUBY


MODEL = CUBE.split("eval(STDIN.read)")[0] + r"""
require 'matrix'
module Geom
  class Vector3d
    def transform(t); self.class.new(*(t.m * Vector[x,y,z,1]).to_a.first(3)); end
  end
  class Transformation
    attr_reader :m
    def initialize(m=Matrix.identity(4)); @m=m.is_a?(Array) ? Matrix.columns(m.each_slice(4).to_a) : m; end
    def self.translation(v)
      new(Matrix[[1,0,0,v.x],[0,1,0,v.y],[0,0,1,v.z],[0,0,0,1]])
    end
    def *(other); self.class.new(m*other.m); end
    def inverse; self.class.new(m.inverse); end
    def origin; Vector3d.new(0,0,0).transform(self); end
    def to_a; m.transpose.to_a.flatten; end
  end
  class BoundingBox
    def corner(i)
      cuts = @corners.map(&:to_a).transpose.map(&:minmax)
      Vector3d.new(*cuts.each_with_index.map { |pair, j| pair[i[j]] })
    end
    def min; corner(0); end
    def max; corner(7); end
    def center; Vector3d.new(*min.to_a.zip(max.to_a).map { |a,b| (a+b)/2.0 }); end
    def transformed(t)
      out=BoundingBox.new
      return out if empty?
      8.times { |i| out.add(corner(i).transform(t)) }
      out
    end
  end
end
module Sketchup
  class ComponentDefinition
    attr_reader :entities, :instances, :bounds
    def initialize
      @entities, @instances, @bounds = [], [], Geom::BoundingBox.new
    end
    def name; 'unit'; end
    def count_used_instances; instances.size; end
  end
  class Group
    attr_reader :entityID, :parent, :definition, :transformation
    def initialize(id,p,d,t)
      @entityID,@parent,@definition,@transformation=id,p,d,t
      p.entities << self
      d.instances << self
    end
    def name; "unit#{entityID}"; end
    def layer; nil; end
    def typename; 'Group'; end
    def hidden?; false; end
    def volume; 0.0; end
    def bounds; definition.bounds.transformed(transformation); end
  end
  class ComponentInstance; end
  class Face; end
  class Edge; end
  class SectionPlane; end
  class Model
    attr_reader :entities, :active_path, :edit_transform
    def title; 'Building'; end
    def tr(x,y,z); Geom::Transformation.translation(Geom::Vector3d.new(x.mm,y.mm,z.mm)); end
    def install(mode)
      @entities=[]
      floor, unit, leaf = 3.times.map { ComponentDefinition.new }
      leaf.bounds.add(Geom::Vector3d.new(-500.mm,-200.mm,-300.mm))
      leaf.bounds.add(Geom::Vector3d.new(500.mm,200.mm,300.mm))
      root = Group.new(1,self,floor,tr(30000,0,10000))
      child = tr(1000,2000,3000)
      # Rotate 90 degrees, scale nonuniformly, and reflect the Z axis.
      turn = Geom::Transformation.new(Matrix[[0,-2,0,10000.mm],[3,0,0,5000.mm],
                                             [0,0,-1,1000.mm],[0,0,0,1]])
      @parent=Group.new(2,floor,unit,turn)
      if mode == 'single'
        @parent=root
        unit=floor
      elsif mode == 'varied'
        (1...1025).each do |i|
          t=Geom::Transformation.new(Matrix[[1+i*0.001,0,0,30000.mm],[0,1,0,0],
                                           [0,0,1,10000.mm],[0,0,0,1]])
          Group.new(10+i,self,floor,t)
        end
      elsif mode == 'array'
        # 65 * 128 paths in two levels, one leaf ID.
        (1...65).each { |i| Group.new(20+i,self,floor,tr(30000+i*1000,0,10000)) }
        (1...128).each { |i| Group.new(100+i,floor,unit,tr(0,i*1000,0)*turn) }
      elsif mode != 'nested'
        second=Group.new(4,self,floor,tr(60000,0,10000))
        if mode.start_with?('editing')
          local = child
          @active_path=[second,@parent]
          @edit_transform=second.transformation*turn
          child=@edit_transform*child
          if mode == 'editing_compensated'
            @parent.instance_variable_set(:@transformation, second.transformation.inverse)
            local = child
          end
          8.times { |i| unit.bounds.add(leaf.bounds.corner(i).transform(local)) }
        end
      end
      @leaf=Group.new(3,unit,leaf,child)
    end
    def find_entity_by_id(id)
      return @leaf if id == 3
      return @parent if id == 2
      entities.find { |i| i.entityID == id }
    end
    alias old_write write_image
    def write_image(opts)
      warn 'aim=' + JSON.generate(camera.target.to_a.map { |x| (x*25.4).round(2) })
      old_write(opts)
    end
  end
end
Sketchup.active_model.install(ARGV[1])
eval(STDIN.read)
"""


@unittest.skipUnless(RUBY and CARGO, "requires Ruby and Rust")
class PlacementTest(unittest.TestCase):
    def query(self, mode, requests):
        peer = bridge.NativeBridgeTest()
        peer.binary = build_binary("sketchup-mcp-rs")
        peer.setUp()
        self.addCleanup(peer.doCleanups)
        png = base64.b64encode(bridge.png([10, 30, 40])).decode()
        shots, captures = [], []

        def execute(req):
            self.assertEqual(req["cmd"], "run_ruby")
            proc = subprocess.run([RUBY, "-e", MODEL, png, mode], input=req["params"]["code"],
                                  text=True, capture_output=True, timeout=5)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            shots.extend(json.loads(v[4:]) for v in proc.stderr.splitlines() if v.startswith("aim="))
            captures.extend(json.loads(proc.stdout.split("__SU_ENH_JSON__")[1]).get("captures", []))
            return bridge.success({"stdout": proc.stdout})

        replies, _ = peer.call(requests, execute)
        return list(map(peer.ok, replies)), shots, captures

    def check(self, mode, center, extent, count=1):
        spec = dict(direction="front", perspective=False)
        pid = 1 if mode == "single" else 2
        requests = [("set_camera", dict(zoom_to_ids=[3], **spec)),
                    ("inspect_entity", {"entity_id": 3}),
                    ("get_hierarchy", {"parent_id": pid}),
                    ("capture_views", {"views": [dict(entity_ids=[3], **spec)], "format": "png"})]
        (cam, inspected, tree, batch), shots, captures = self.query(mode, requests)
        box = cam["target_bounds_mm"]
        self.assertEqual(cam["target_mm"], center)
        self.assertEqual(box["size"], extent)
        self.assertEqual(inspected["bounds_mm"], box)
        child = next(n for n in tree["nodes"] if n["id"] == 3)["bounds_mm"]
        if mode == "array":
            # The selected parent has only 65 placements. Its 127 siblings
            # are other IDs and only enter the global query for the leaf ID.
            self.assertEqual(child["size"], [64800, 3000, 600])
            self.assertEqual(tree["shared_placements"], {"2": 65})
        else:
            self.assertEqual(child, box)
            self.assertEqual(tree.get("shared_placements"), {"2": count} if count > 1 else None)
        for item in [cam, inspected, tree, captures[0], batch["captures"][0]]:
            self.assertEqual(bool(item.get("conservative_bounds")), mode == "varied")
        self.assertEqual(inspected["local_origin_mm"], [1000, 2000, 3000])
        self.assertEqual(inspected["local_axis_scales"], [1, 1, 1])
        self.assertTrue(batch["restored"])
        self.assertEqual(shots, [center])
        for item in [cam, inspected, captures[0], batch["captures"][0]]:
            self.assertEqual(item.get("shared_placements"), {"3": count} if count > 1 else None)
        if count == 1:
            self.assertEqual(inspected["origin_mm"], center)
            self.assertEqual(inspected["axis_scales"], [1, 1, 1] if mode == "single" else [3, 2, 1])
        else:
            self.assertNotIn("origin_mm", inspected)

    def test_single_parent(self):
        self.check("single", [31000, 2000, 13000], [1000, 400, 600])

    def test_nested_rotation_scale_and_reflection(self):
        self.check("nested", [36000, 8000, 8000], [800, 3000, 600])

    def test_shared_parent_uses_union(self):
        self.check("shared", [51000, 8000, 8000], [30800, 3000, 600], 2)

    def test_edit_path_not_applied_twice(self):
        self.check("editing", [66000, 8000, 8000], [800, 3000, 600])

    def test_editing_preserves_both_paths_and_spatial_search(self):
        requests = [
            ("find_entities", dict(name="^unit3$")),
            ("find_entities", dict(name="^unit3$", within_bounds_mm=[65000, 6000, 7500, 67000, 10000, 8500])),
            ("get_hierarchy", dict(max_depth=3)),
            ("get_hierarchy", dict(parent_id=1)),
            ("get_hierarchy", dict(parent_id=4)),
            ("get_hierarchy", dict(parent_id=2)),
            ("find_entities", dict(name="^unit2$")),
            ("inspect_entity", dict(entity_id=2)),
            ("set_camera", dict(zoom_to_ids=[2], direction="front", perspective=False)),
            ("inspect_entity", dict(entity_id=3)),
            ("set_camera", dict(zoom_to_ids=[3], direction="front", perspective=False)),
        ]
        for mode in ("editing", "editing_compensated"):
            with self.subTest(mode=mode):
                replies, _, _ = self.query(mode, requests)
                found, hit, tree, other, current, opened, parents, parent_info, parent_cam, info, cam = replies
                rows = found["items"]
                self.assertEqual([r["path"] for r in rows], ["unit1 / unit2", "unit4 / unit2"])
                self.assertEqual(hit["items"], [rows[1]])
                boxes = [r["bounds_mm"] for r in rows]
                self.assertEqual([b["min"] for b in boxes], [[35600, 6500, 7700], [65600, 6500, 7700]])
                self.assertEqual([b["size"] for b in boxes], [[800, 3000, 600]] * 2)
                self.assertEqual([n["children"][0]["children"][0]["bounds_mm"] for n in tree["nodes"]], boxes)
                for subtree, box in zip([other, current], boxes):
                    self.assertEqual(subtree["nodes"][0]["children"][0]["bounds_mm"], box)
                self.assertEqual([r["bounds_mm"] for r in parents["items"]], boxes)
                self.assertEqual([n["children"][0]["bounds_mm"] for n in tree["nodes"]], boxes)
                self.assertEqual(parent_info["bounds_mm"], boxes[1])
                self.assertEqual(parent_cam["target_bounds_mm"], boxes[1])
                self.assertEqual(opened["nodes"][0]["bounds_mm"], boxes[1])
                self.assertEqual(info["bounds_mm"], boxes[1])
                self.assertEqual(cam["target_bounds_mm"], boxes[1])

    def test_large_repeated_paths(self):
        self.check("array", [68000, 71500, 8000], [64800, 130000, 600], 8320)

    def test_many_different_scales_still_frame_all_corners(self):
        self.check("varied", [39276.8, 8000, 8000], [7353.6, 3000, 600], 1025)
