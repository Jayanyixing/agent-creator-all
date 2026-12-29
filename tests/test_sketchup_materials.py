"""Exercise the generated Ruby against a local mock with shared definitions."""
import json
import shutil
import subprocess
import unittest

import test_native_bridge as bridge
from rust_checks import CARGO, build_binary


RUBY = shutil.which("ruby")
MODEL = r"""
module Sketchup
  Material = Struct.new(:display_name, :alpha, :color, :texture)
  Face = Struct.new(:material, :back_material)
  class ComponentDefinition
    attr_reader :instances, :entities
    def initialize
      @instances, @entities = [], []
    end
    def count_used_instances
      instances.sum { |i| i.parent.is_a?(ComponentDefinition) ? i.parent.count_used_instances : 1 }
    end
  end
  class Group
    attr_reader :parent, :definition, :entityID
    attr_accessor :material
    def initialize(parent, definition, id=nil)
      @parent, @definition, @entityID = parent, definition, id
      parent.entities << self
      definition.instances << self
    end
    def make_unique
      return self if definition.instances.size == 1
      original = definition
      original.instances.delete(self)
      @definition = ComponentDefinition.new
      definition.instances << self
      original.entities.each do |x|
        if x.is_a?(Face)
          definition.entities << x.dup
        else
          x.class.new(definition, x.definition).material = x.material
        end
      end
      self
    end
  end
  class ComponentInstance < Group
    def definition=(d)
      definition.instances.delete(self)
      @definition = d
      d.instances << self
    end
  end
  class Model
    attr_reader :materials, :entities
    def initialize
      @entities = []
      @materials = {"red" => Material.new("red", 1.0, [255,0,0]),
                    "stone" => Material.new("stone", 1.0, [128,128,128])}
      outer, inner, bare = 3.times.map { ComponentDefinition.new }
      stone = @materials["stone"]
      outer.entities << Face.new(stone, stone)
      inner.entities << Face.new(stone, stone)
      bare.entities << Face.new
      @child = Group.new(outer, inner, 11)
      Group.new(outer, bare, 12)
      (1..3).each { |id| ComponentInstance.new(self, outer, id) }
      ComponentInstance.new(self, inner, 4)
    end
    def find_entity_by_id(id)
      id == 11 ? @child : entities.find { |e| e.entityID == id }
    end
  end
  def self.active_model
    @model ||= Model.new
  end
end
model = Sketchup.active_model
begin
  eval(STDIN.read)
rescue ArgumentError => e
  puts "error:" + e.message
end
roots = model.entities.map(&:definition)
faces = roots.first(3).flat_map { |d| [d.entities[0], d.entities[1].definition.entities[0]] }
faces << roots[3].entities[0]
puts JSON.generate(
  front: faces.map { |f| f.material&.display_name },
  back: faces.map { |f| f.back_material&.display_name },
  links: [roots[0] == roots[1], roots[0] == roots[2]],
  applied: model.entities.map { |e| e.material&.display_name },
  clean_shared: roots.first(3).map { |d| d.entities[2].definition }.uniq.size == 1,
  alpha: model.materials["stone"].alpha
)
"""


@unittest.skipUnless(RUBY and CARGO, "requires Ruby and Rust")
class MaterialTest(unittest.TestCase):
    def edit(self, model_script=MODEL, **args):
        # Reuse the isolated native peer. It always picks a random port,
        # supplies an empty HOME and checks no real SketchUp endpoint is used.
        peer = bridge.NativeBridgeTest()
        peer.binary = build_binary("sketchup-mcp-rs")
        peer.setUp()
        self.addCleanup(peer.doCleanups)
        states = []

        def execute(req):
            self.assertEqual(req["cmd"], "run_ruby")
            self.assertTrue(req["params"]["undo_step"])
            proc = subprocess.run([RUBY, "-e", model_script], input=req["params"]["code"],
                                  text=True, capture_output=True, timeout=5)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            result, state = proc.stdout.splitlines()
            states.append(json.loads(state))
            if result.startswith("error:"):
                return {"ok": False, "error": result}
            return bridge.success({"stdout": result})

        args.setdefault("material", "red")
        replies, _ = peer.call([("edit_material", args)], execute)
        return replies[0], states[0]

    def test_one_target_leaves_all_other_instances_untouched(self):
        reply, state = self.edit(entity_ids=[1], clear_inner_face_materials=True, back_too=True)
        self.assertFalse(reply.get("isError"), reply)
        self.assertEqual(state["applied"], ["red", None, None, None])
        self.assertEqual(state["front"], [None, None] + ["stone"] * 5)
        self.assertEqual(state["back"], state["front"])
        self.assertTrue(state["clean_shared"])

    def test_assignment_without_clearing_preserves_definitions_and_material(self):
        reply, state = self.edit(entity_ids=[2], material="stone", alpha=.25, update_existing=False)
        self.assertFalse(reply.get("isError"), reply)
        self.assertEqual(state["applied"], [None, "stone", None, None])
        self.assertEqual(state["front"], ["stone"] * 7)
        self.assertEqual(state["links"], [True, True])
        self.assertEqual(state["alpha"], 1)

    def test_subset_copies_painted_branches_only(self):
        reply, state = self.edit(entity_ids=[1, 3], clear_inner_face_materials=True)
        self.assertFalse(reply.get("isError"), reply)
        self.assertEqual(json.loads(bridge.text(reply))["isolated_definitions"], 2)
        self.assertEqual(state["front"], [None, None, "stone", "stone", None, None, "stone"])
        self.assertEqual(state["back"], ["stone"] * 7)
        self.assertEqual(state["links"], [False, True])
        self.assertTrue(state["clean_shared"])

    def test_all_instances_can_remain_shared(self):
        reply, state = self.edit(entity_ids=[1, 2, 3, 4], clear_inner_face_materials=True, back_too=True)
        self.assertEqual(json.loads(bridge.text(reply))["isolated_definitions"], 0)
        self.assertEqual(state["front"], [None] * 7)
        self.assertEqual(state["back"], [None] * 7)
        self.assertEqual(state["links"], [True, True])

    def test_ambiguous_parent_stops_before_changing_material(self):
        reply, state = self.edit(entity_ids=[11], clear_inner_face_materials=True, material="stone", alpha=.25)
        self.assertTrue(reply["isError"])
        self.assertIn("shared parent", bridge.text(reply))
        self.assertEqual(state["alpha"], 1)
        self.assertEqual(state["front"], ["stone"] * 7)

    def test_explicit_global_update_remains_available(self):
        reply, state = self.edit(material="stone", alpha=.25, update_existing=True)
        self.assertFalse(reply.get("isError"), reply)
        self.assertEqual(state["alpha"], .25)
        self.assertEqual(state["links"], [True, True])

    def test_unplaced_library_definition_still_isolates_and_counts_back_only_faces(self):
        # Ruby [].all? is vacuously true; an unplaced definition (instances == [])
        # holding an instance of chair_def must not bypass make_unique.
        unplaced_model = MODEL.replace(
            """      outer, inner, bare = 3.times.map { ComponentDefinition.new }
      stone = @materials["stone"]
      outer.entities << Face.new(stone, stone)
      inner.entities << Face.new(stone, stone)
      bare.entities << Face.new
      @child = Group.new(outer, inner, 11)
      Group.new(outer, bare, 12)
      (1..3).each { |id| ComponentInstance.new(self, outer, id) }
      ComponentInstance.new(self, inner, 4)""",
            """      @chair = ComponentDefinition.new
      @spare_room = ComponentDefinition.new
      stone = @materials["stone"]
      @chair.entities << Face.new(nil, stone)
      @placed = ComponentInstance.new(self, @chair, 103)
      @in_lib = ComponentInstance.new(@spare_room, @chair, 104)
      @spare_ref = @in_lib""",
        ).replace(
            """roots = model.entities.map(&:definition)
faces = roots.first(3).flat_map { |d| [d.entities[0], d.entities[1].definition.entities[0]] }
faces << roots[3].entities[0]
puts JSON.generate(
  front: faces.map { |f| f.material&.display_name },
  back: faces.map { |f| f.back_material&.display_name },
  links: [roots[0] == roots[1], roots[0] == roots[2]],
  applied: model.entities.map { |e| e.material&.display_name },
  clean_shared: roots.first(3).map { |d| d.entities[2].definition }.uniq.size == 1,
  alpha: model.materials["stone"].alpha
)""",
            """placed_face = model.entities[0].definition.entities[0]
lib_face = model.instance_variable_get(:@spare_ref).definition.entities[0]
puts JSON.generate(
  placed_back: placed_face.back_material&.display_name,
  lib_back: lib_face.back_material&.display_name,
  same_def: model.entities[0].definition == model.instance_variable_get(:@spare_ref).definition
)""",
        )
        reply, state = self.edit(
            model_script=unplaced_model,
            entity_ids=[103],
            material="red",
            clear_inner_face_materials=True,
            back_too=True,
        )
        self.assertFalse(reply.get("isError"), reply)
        payload = json.loads(bridge.text(reply))
        self.assertEqual(payload["isolated_definitions"], 1)
        self.assertEqual(payload["cleared_inner_faces"], 1)
        self.assertIsNone(state["placed_back"])
        self.assertEqual(state["lib_back"], "stone")
        self.assertFalse(state["same_def"])
