//! Pure-Ruby snippet builders for live desktop SketchUp enhanced operations.
//!
//! Injects arguments via Base64-encoded UTF-8 JSON to eliminate escaping issues with
//! CJK characters, quotes, and macOS paths, and emits results behind `JSON_SENTINEL`.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::Value;

pub const JSON_SENTINEL: &str = "__SU_ENH_JSON__";

fn wrap_ruby(args: &Value, body: &str) -> String {
    let raw_json = serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string());
    let b64 = B64.encode(raw_json.as_bytes());
    let b64_lit = serde_json::to_string(&b64).unwrap();
    let sentinel_lit = serde_json::to_string(JSON_SENTINEL).unwrap();
    format!(
        r#"require 'json'
require 'base64'
require 'fileutils'
__p = JSON.parse(Base64.decode64({b64_lit}).force_encoding('UTF-8'))
__m = Sketchup.active_model
raise 'No active SketchUp model (welcome screen?)' unless __m
__utf8 = lambda {{ |s| s.to_s.dup.force_encoding("UTF-8").scrub("?") }}
__nfc = lambda {{ |s| t = __utf8.call(s); t.respond_to?(:unicode_normalize) ? t.unicode_normalize(:nfc) : t }}
__to_mm = lambda {{ |v| (v.to_f * 25.4).round(2) }}
__pt_mm = lambda {{ |pt| [__to_mm.call(pt.x), __to_mm.call(pt.y), __to_mm.call(pt.z)] }}
__bb_mm = lambda {{ |bb| (bb.nil? || bb.empty?) ? nil : {{ "min" => __pt_mm.call(bb.min), "max" => __pt_mm.call(bb.max), "size" => [__to_mm.call(bb.width), __to_mm.call(bb.height), __to_mm.call(bb.depth)] }} }}
__tag_name = lambda {{ |l| (l.nil? || l == __m.layers[0] || l.name == "Layer0") ? "Untagged" : __utf8.call(l.name) }}
__find_tag = lambda {{ |name| s = name.to_s; next nil if s.empty?; x = __m.layers[s]; next x if x; k = __nfc.call(s); __m.layers.find {{ |l| __nfc.call(l.name) == k }} }}
__find_mat = lambda {{ |name| s = name.to_s; next nil if s.empty?; x = __m.materials[s]; next x if x; k = __nfc.call(s); __m.materials.find {{ |mt| __nfc.call(mt.name) == k || __nfc.call(mt.display_name) == k }} }}
__find_page = lambda {{ |name| s = name.to_s; next nil if s.empty?; x = __m.pages[s]; next x if x; k = __nfc.call(s); __m.pages.find {{ |pg| __nfc.call(pg.name) == k }} }}
__active_path = lambda {{ (__m.respond_to?(:active_path) && __m.active_path) ? __m.active_path.map {{ |e| {{ "id" => e.entityID, "name" => __utf8.call(e.name), "type" => e.typename }} }} : [] }}
__cam_info = lambda {{ |c, view|
  vp = (view && view.vpheight > 0) ? (view.vpwidth.to_f / view.vpheight) : 1.5
  aspect = (c.respond_to?(:aspect_ratio) && c.aspect_ratio.to_f > 0) ? c.aspect_ratio.to_f : vp
  fov = nil
  if c.perspective?
    fov = c.fov.to_f
    fov = 2.0 * Math.atan(Math.tan(fov * Math::PI / 360.0) / aspect) * 180.0 / Math::PI if c.respond_to?(:fov_is_height?) && !c.fov_is_height?
  end
  {{ "eye_mm" => __pt_mm.call(c.eye), "target_mm" => __pt_mm.call(c.target), "up" => c.up.to_a.map {{ |v| v.round(5) }}, "perspective" => c.perspective? ? true : false, "fov" => fov ? fov.round(3) : nil, "height_mm" => c.perspective? ? nil : __to_mm.call(c.height), "aspect" => aspect.round(4) }}
}}
__shadow_read = lambda {{
  si = __m.shadow_info
  sd = si["SunDirection"]
  sd_a = sd ? sd.to_a.map {{ |v| v.to_f }} : nil
  elev = nil; az = nil
  if sd_a && sd_a.size == 3
    sz = [[sd_a[2], -1.0].max, 1.0].min
    elev = (Math.asin(sz) * 180.0 / Math::PI).round(3)
    az = ((Math.atan2(sd_a[0], sd_a[1]) * 180.0 / Math::PI) % 360.0).round(3)
  end
  st = si["ShadowTime"]
  local_iso = st.respond_to?(:utc) ? st.utc.strftime("%Y-%m-%dT%H:%M:%S") : st.to_s
  {{ "display" => si["DisplayShadows"] ? true : false, "latitude" => si["Latitude"], "longitude" => si["Longitude"], "north_angle" => si["NorthAngle"], "display_north" => si["DisplayNorth"] ? true : false, "tz_offset" => si["TZOffset"], "daylight_savings" => si["DaylightSavings"] ? true : false, "time_local_iso" => local_iso, "dark" => si["Dark"], "light" => si["Light"], "use_sun_for_all_shading" => si["UseSunForAllShading"] ? true : false, "sun_direction" => sd_a ? sd_a.map {{ |v| v.round(5) }} : nil, "sun_elevation_deg" => elev, "sun_azimuth_deg" => az }}
}}
{body}
puts({sentinel_lit} + JSON.generate(__res))
nil"#
    )
}

// An entity ID can denote a child of several placed instances. Walk up
// only its parent definitions. The camera, inspection and subtree queries
// must agree with the world bounds returned by a root hierarchy search.
fn wrap_spatial_ruby(params: &Value, body: &str) -> String {
    let helpers = r#"
__editing = __m.respond_to?(:active_path) && __m.active_path
__active = __editing && __editing.last
# Children of the open definition already use model coordinates. Rebase
# that frame onto each path through the definition, including other copies.
# Use only the transforms actually accumulated by the walk: a path already
# compensated by SketchUp must not lose its edit transform a second time.
__active_frame = __active && __editing.map(&:transformation).reduce(:*)
__to_local = nil
__contents = lambda do |tr|
  __to_local ||= __active_frame.inverse
  tr * __to_local
end
__contexts = {}
# Equal linear transforms differ only by a world translation. Two extreme
# offsets exactly preserve the union AABB for every descendant, even under
# rotation or reflection. Keep the true instance count separately.
__compact = lambda do |paths, &conservative|
  next paths if paths.size <= 32
  by_axis = paths.group_by { |tr| a = tr.to_a; a[0,12] << a[15] }
  if by_axis.size > 1024
    # Many unrelated orientations: bound each affine matrix coefficient.
    # For a given point each coordinate extremum chooses a minimum or
    # maximum for each of the four columns based on the input signs.
    # All 16 choices still enclose that point after any child transform.
    conservative.call
    columns = paths.map { |tr| a = tr.to_a; a.map { |v| v / a[15].to_f } }.transpose.map(&:minmax)
    next 16.times.map { |n| Geom::Transformation.new(columns.each_with_index.map { |range, i| range[n[i / 4]] }) }
  end
  by_axis.values.flat_map do |group|
    next group if group.size < 3
    origins = Geom::BoundingBox.new
    group.each { |tr| origins.add(tr.origin) }
    first = group.first
    [origins.min, origins.max].map { |p| Geom::Transformation.translation(p - first.origin) * first }
  end
end
__placements = lambda do |e|
  # A direct query for the edited instance selects its current path.
  next [[__active_frame], 1] if __active && e == __active
  parent = e.respond_to?(:parent) && e.parent
  bases, total, conservative = if !parent.respond_to?(:instances) || (__active && parent == __active.definition)
    [[nil], 1]
  else
    __contexts[parent] ||= begin
      paths = []
      count = 0
      approximate = false
      parent.instances.each do |inst|
        trs, n, approx = __placements.call(inst)
        approximate ||= approx
        count += n
        paths.concat(trs)
        paths = __compact.call(paths) { approximate = true } if paths.size >= 4096
      end
      [__compact.call(paths) { approximate = true }, count, approximate]
    end
  end
  next [bases, total, conservative] unless e.respond_to?(:definition)
  local = e.transformation
  [bases.map { |base| base ? base * local : local }, total, conservative]
end
__world_box = lambda do |e, placements|
  raise ArgumentError, "Entity #{e.entityID} has no placed instance" if placements.empty?
  box = e.respond_to?(:definition) ? e.definition.bounds : e.bounds
  next box if box.empty? || placements == [nil]
  world = Geom::BoundingBox.new
  placements.each { |tr| 8.times { |i| world.add(box.corner(i).transform(tr)) } }
  world
end
__frame = lambda do |ids|
  box = Geom::BoundingBox.new
  shared = {}
  found = 0
  conservative = false
  ids.each do |id|
    e = __m.find_entity_by_id(id.to_i)
    raise ArgumentError, "Entity id #{id} not found" unless e
    placements, total, approx = __placements.call(e)
    conservative ||= approx
    eb = __world_box.call(e, placements)
    next if eb.empty?
    8.times { |i| box.add(eb.corner(i)) }
    shared[id] = total if total > 1
    found += 1
  end
  raise ArgumentError, 'Target entities have empty bounds' if box.empty?
  [box, found, shared, conservative]
end
"#;
    wrap_ruby(params, &format!("{helpers}\n{body}"))
}

pub fn build_get_hierarchy(params: &Value) -> String {
    wrap_spatial_ruby(
        params,
        r#"
max_depth = [[(__p['max_depth'] || 2).to_i, 1].max, 8].min
max_nodes = [[(__p['max_nodes'] || 200).to_i, 1].max, 500].min
inc_hidden = __p['include_hidden'] != false
inc_bounds = __p['include_bounds'] != false
parent_id = __p['parent_id']

pe = parent_id && __m.find_entity_by_id(parent_id.to_i)
root_ents = if parent_id
  raise ArgumentError, "Entity id #{parent_id} not found" unless pe
  raise ArgumentError, "Entity id #{parent_id} (#{pe.typename}) has no children" unless pe.respond_to?(:definition)
  pe.definition.entities
else
  __m.entities
end

count = 0
truncated = false
kids_cache = {}
get_kids = lambda do |ents, defn|
  if defn
    kids_cache[defn] ||= ents.grep(Sketchup::Group) + ents.grep(Sketchup::ComponentInstance)
  else
    ents.grep(Sketchup::Group) + ents.grep(Sketchup::ComponentInstance)
  end
end
walk = lambda do |ents, defn, parents, depth|
  if inc_bounds && __active && defn == __active.definition
    parents = parents.map { |tr| __contents.call(tr) }
  end
  out = []
  get_kids.call(ents, defn).each do |e|
    next if !inc_hidden && (e.hidden? || !e.layer.visible?)
    if depth > max_depth || count >= max_nodes
      truncated = true
      break
    end
    count += 1
    wt = parents.map { |tr| tr * e.transformation } if inc_bounds
    kids = get_kids.call(e.definition.entities, e.definition)
    node = {
      'id' => e.entityID,
      'type' => e.typename,
      'name' => __utf8.call(e.name),
      'tag' => __tag_name.call(e.layer),
      'hidden' => e.hidden? ? true : false,
      'locked' => (e.respond_to?(:locked?) && e.locked?) ? true : false,
      'children_count' => kids.size
    }
    node['definition'] = __utf8.call(e.definition.name) if e.is_a?(Sketchup::ComponentInstance)
    bb = inc_bounds && __bb_mm.call(__world_box.call(e, wt))
    node['bounds_mm'] = bb if bb
    unless kids.empty?
      child_nodes = walk.call(e.definition.entities, e.definition, wt, depth + 1)
      node['children'] = child_nodes unless child_nodes.empty?
    end
    out << node
  end
  out
end

parents, total, conservative = (pe && inc_bounds) ? __placements.call(pe) : [[Geom::Transformation.new], 1]
nodes = walk.call(root_ents, pe && pe.definition, parents, 1)
__res = {
  'model' => __utf8.call(__m.title),
  'parent_id' => parent_id,
  'active_edit_path' => __active_path.call,
  'returned' => count,
  'truncated' => truncated,
  'nodes' => nodes
}
__res['shared_placements'] = {parent_id => total} if total > 1
__res['conservative_bounds'] = true if conservative
"#,
    )
}

pub fn build_find_entities(params: &Value) -> String {
    wrap_spatial_ruby(
        params,
        r#"
name_pat = __p['name'] && !__p['name'].to_s.empty? ? Regexp.new(__nfc.call(__p['name']), Regexp::IGNORECASE) : nil
tag_pat  = __p['tag'] && !__p['tag'].to_s.empty? ? Regexp.new(__nfc.call(__p['tag']), Regexp::IGNORECASE) : nil
def_pat  = __p['definition'] && !__p['definition'].to_s.empty? ? Regexp.new(__nfc.call(__p['definition']), Regexp::IGNORECASE) : nil
want_type = __p['type'] ? __p['type'].to_s : nil
want_hidden = __p.key?('hidden') ? (__p['hidden'] ? true : false) : nil
within = __p['within_bounds_mm']
max_depth = [[(__p['max_depth'] || 4).to_i, 1].max, 16].min
limit = [[(__p['limit'] || 100).to_i, 1].max, 300].min
max_scan = 20_000

items = []
scanned = 0
truncated = false
kids_cache = {}
tag_nfc_cache = {}
def_nfc_cache = {}

get_targets = lambda do |ents, defn|
  if want_type == 'Face'
    ents.grep(Sketchup::Face)
  elsif want_type == 'Edge'
    ents.grep(Sketchup::Edge)
  elsif want_type == 'SectionPlane'
    ents.grep(Sketchup::SectionPlane)
  else
    defn ? (kids_cache[defn] ||= ents.grep(Sketchup::Group) + ents.grep(Sketchup::ComponentInstance)) : (ents.grep(Sketchup::Group) + ents.grep(Sketchup::ComponentInstance) + ents.grep(Sketchup::SectionPlane))
  end
end

get_conts = lambda do |ents, defn|
  if defn
    kids_cache[defn] ||= ents.grep(Sketchup::Group) + ents.grep(Sketchup::ComponentInstance)
  else
    ents.grep(Sketchup::Group) + ents.grep(Sketchup::ComponentInstance)
  end
end

world_bb = lambda do |e, tr|
  bb = Geom::BoundingBox.new
  if e.respond_to?(:definition)
    db = e.definition.bounds
    return nil if db.empty?
    8.times { |i| bb.add(db.corner(i).transform(tr)) }
  elsif e.respond_to?(:bounds)
    eb = e.bounds
    return nil if eb.empty?
    8.times { |i| bb.add(eb.corner(i).transform(tr)) }
  else
    return nil
  end
  bb
end

in_box = lambda do |bb|
  return true unless within.is_a?(Array) && within.size == 6
  return false if bb.nil? || bb.empty?
  mn = __pt_mm.call(bb.min)
  mx = __pt_mm.call(bb.max)
  !(mx[0] < within[0].to_f || mn[0] > within[3].to_f ||
    mx[1] < within[1].to_f || mn[1] > within[4].to_f ||
    mx[2] < within[2].to_f || mn[2] > within[5].to_f)
end

walk = lambda do |ents, defn, tr, path, depth|
  tr = __contents.call(tr) if __active && defn == __active.definition
  targets = get_targets.call(ents, defn)
  targets.each do |e|
    scanned += 1
    if scanned > max_scan
      truncated = true
      throw :stop_search
    end
    ok = true
    ok = false if want_type && e.typename != want_type
    ok = false if ok && !want_hidden.nil? && (e.hidden? != want_hidden)
    is_cont = e.is_a?(Sketchup::Group) || e.is_a?(Sketchup::ComponentInstance)
    if ok && name_pat
      nm = e.respond_to?(:name) ? __nfc.call(e.name) : ''
      ok = false unless nm =~ name_pat
    end
    if ok && tag_pat
      tn = (tag_nfc_cache[e.layer] ||= __nfc.call(__tag_name.call(e.layer)))
      ok = false unless tn =~ tag_pat
    end
    if ok && def_pat
      dn = e.is_a?(Sketchup::ComponentInstance) ? (def_nfc_cache[e.definition] ||= __nfc.call(e.definition.name)) : ''
      ok = false unless dn =~ def_pat
    end
    wt = is_cont ? (tr * e.transformation) : tr
    bb = ok ? world_bb.call(e, is_cont ? wt : tr) : nil
    ok = false if ok && !in_box.call(bb)
    if ok
      nm = e.respond_to?(:name) ? __utf8.call(e.name) : ''
      tn = __tag_name.call(e.layer)
      row = {
        'id' => e.entityID,
        'type' => e.typename,
        'name' => nm,
        'tag' => tn,
        'hidden' => e.hidden? ? true : false,
        'path' => path.join(' / '),
        'bounds_mm' => __bb_mm.call(bb)
      }
      row['definition'] = __utf8.call(e.definition.name) if e.is_a?(Sketchup::ComponentInstance)
      items << row
      if items.size >= limit
        truncated = true
        throw :stop_search
      end
    end
  end
  return if depth >= max_depth
  get_conts.call(ents, defn).each do |e|
    sub = get_conts.call(e.definition.entities, e.definition)
    next if sub.empty? && (want_type.nil? || %w[Group ComponentInstance].include?(want_type))
    nm = __utf8.call(e.name)
    seg = nm.empty? ? (e.is_a?(Sketchup::ComponentInstance) ? __utf8.call(e.definition.name) : "[#{e.typename}##{e.entityID}]") : nm
    walk.call(e.definition.entities, e.definition, tr * e.transformation, path + [seg], depth + 1)
  end
end

catch(:stop_search) { walk.call(__m.entities, nil, Geom::Transformation.new, [], 1) }
__res = {
  'returned' => items.size,
  'scanned' => scanned,
  'truncated' => truncated,
  'active_edit_path' => __active_path.call,
  'items' => items
}
"#,
    )
}

pub fn build_inspect_entity(params: &Value) -> String {
    wrap_spatial_ruby(
        params,
        r#"
id = __p['entity_id'].to_i
e = __m.find_entity_by_id(id)
raise ArgumentError, "Entity id #{id} not found" unless e
child_limit = [[(__p['children_limit'] || 50).to_i, 0].max, 200].min

info = {
  'id' => e.entityID,
  'type' => e.typename,
  'tag' => e.respond_to?(:layer) ? __tag_name.call(e.layer) : nil,
  'hidden' => e.respond_to?(:hidden?) ? (e.hidden? ? true : false) : nil,
  'locked' => e.respond_to?(:locked?) ? (e.locked? ? true : false) : nil,
  'active_edit_path' => __active_path.call
}
info['persistent_id'] = e.persistent_id if e.respond_to?(:persistent_id)
info['name'] = __utf8.call(e.name) if e.respond_to?(:name)
if e.respond_to?(:material)
  info['material'] = e.material ? __utf8.call(e.material.display_name) : nil
end
placements, total, conservative = __placements.call(e)
info['conservative_bounds'] = true if conservative
info['shared_placements'] = {id => total} if total > 1
info['bounds_mm'] = __bb_mm.call(__world_box.call(e, placements)) if e.respond_to?(:bounds)
if e.is_a?(Sketchup::Group) || e.is_a?(Sketchup::ComponentInstance)
  d = e.definition
  info['definition'] = __utf8.call(d.name)
  info['instance_count'] = d.count_used_instances
  info['local_bounds_mm'] = __bb_mm.call(d.bounds)
  transform_info = lambda do |tr, prefix|
    a = tr.to_a
    w = a[15].to_f.abs < 1e-12 ? 1.0 : a[15].to_f
    info[prefix + 'origin_mm'] = __pt_mm.call(tr.origin)
    info[prefix + 'axis_scales'] = [0, 4, 8].map do |i|
      (Math.sqrt(a[i]**2 + a[i+1]**2 + a[i+2]**2) / w.abs).round(4)
    end
  end
  local = e.transformation
  local = __m.edit_transform.inverse * local if __active && e.parent == __active.definition
  transform_info.call(local, 'local_')
  transform_info.call(e == __active ? __m.edit_transform : placements.first, '') if total == 1
  info['manifold'] = e.respond_to?(:manifold?) ? (e.manifold? ? true : false) : nil
  v = e.volume
  info['volume_m3'] = (v * 1.6387064e-05).round(6) if v && v > 0
  ents = d.entities
  faces = ents.grep(Sketchup::Face)
  mat_counts = Hash.new(0)
  unpainted = 0
  faces.each do |f|
    if f.material
      mat_counts[__utf8.call(f.material.display_name)] += 1
    else
      unpainted += 1
    end
  end
  info['counts'] = {
    'total' => ents.size,
    'groups' => ents.grep(Sketchup::Group).size,
    'components' => ents.grep(Sketchup::ComponentInstance).size,
    'faces' => faces.size,
    'edges' => ents.grep(Sketchup::Edge).size
  }
  info['inner_face_materials'] = {
    'unpainted_faces' => unpainted,
    'painted_faces' => faces.size - unpainted,
    'top_materials' => mat_counts.sort_by { |_, c| -c }.first(15).to_h
  }
  kids = ents.select { |x| x.is_a?(Sketchup::Group) || x.is_a?(Sketchup::ComponentInstance) }
  info['children'] = kids.first(child_limit).map do |k|
    h = { 'id' => k.entityID, 'type' => k.typename, 'name' => __utf8.call(k.name), 'tag' => __tag_name.call(k.layer), 'hidden' => k.hidden? ? true : false }
    h['definition'] = __utf8.call(k.definition.name) if k.is_a?(Sketchup::ComponentInstance)
    h
  end
  info['children_truncated'] = kids.size > child_limit
elsif e.is_a?(Sketchup::Face)
  info['area_m2'] = (e.area * 0.00064516).round(6)
  info['normal'] = e.normal.to_a.map { |c| c.round(4) }
  info['back_material'] = e.back_material ? __utf8.call(e.back_material.display_name) : nil
elsif e.is_a?(Sketchup::Edge)
  info['length_mm'] = __to_mm.call(e.length)
  info['start_mm'] = __pt_mm.call(e.start.position)
  info['end_mm'] = __pt_mm.call(e.end.position)
end
if __p['include_attributes'] && e.attribute_dictionaries
  attrs = {}
  e.attribute_dictionaries.each do |dict|
    dhash = {}
    dict.each_pair { |k, v| dhash[__utf8.call(k)] = v.is_a?(String) ? __utf8.call(v) : v.inspect }
    attrs[__utf8.call(dict.name)] = dhash
  end
  info['attributes'] = attrs
end
__res = info
"#,
    )
}

pub fn build_list_scenes(params: &Value) -> String {
    wrap_ruby(
        params,
        r#"
pat = __p['filter'] && !__p['filter'].to_s.empty? ? Regexp.new(__nfc.call(__p['filter']), Regexp::IGNORECASE) : nil
inc_cam = __p['include_camera'] != false
inc_tags = __p['include_hidden_tags'] == true
limit = [[(__p['limit'] || 200).to_i, 1].max, 500].min
sel = __m.pages.selected_page
view = __m.active_view
out = []
matched = 0
__m.pages.each_with_index do |pg, idx|
  nm = __utf8.call(pg.name)
  next if pat && !(__nfc.call(nm) =~ pat)
  matched += 1
  next if out.size >= limit
  h = {
    'index' => idx,
    'name' => nm,
    'active' => pg == sel,
    'description' => __utf8.call(pg.description),
    'use_camera' => pg.use_camera? ? true : false,
    'use_hidden_layers' => pg.use_hidden_layers? ? true : false,
    'use_shadow_info' => pg.use_shadow_info? ? true : false,
    'use_section_planes' => pg.use_section_planes? ? true : false,
    'use_style' => pg.use_style? ? true : false,
    'hidden_tags_count' => pg.layers.size
  }
  h['camera'] = __cam_info.call(pg.camera, view) if inc_cam && pg.camera
  h['hidden_tags'] = pg.layers.map { |l| __utf8.call(l.name) } if inc_tags
  out << h
end
__res = {
  'total' => __m.pages.size,
  'matched' => matched,
  'returned' => out.size,
  'active_scene' => sel ? __utf8.call(sel.name) : nil,
  'scenes' => out
}
"#,
    )
}

pub fn build_manage_scene(params: &Value) -> String {
    wrap_ruby(
        params,
        r#"
action = __p['action'].to_s
name = __p['name'].to_s.strip
raise ArgumentError, 'name is required' if name.empty?
flags = __p['flags'].is_a?(Hash) ? __p['flags'] : {}
apply_flags = lambda do |pg|
  pg.use_camera = flags['camera'] ? true : false if flags.key?('camera')
  pg.use_hidden_layers = flags['hidden_layers'] ? true : false if flags.key?('hidden_layers')
  pg.use_hidden = flags['hidden_objects'] ? true : false if flags.key?('hidden_objects') && pg.respond_to?(:use_hidden=)
  pg.use_shadow_info = flags['shadow_info'] ? true : false if flags.key?('shadow_info')
  pg.use_style = flags['style'] ? true : false if flags.key?('style')
  pg.use_section_planes = flags['section_planes'] ? true : false if flags.key?('section_planes')
  pg.use_axes = flags['axes'] ? true : false if flags.key?('axes')
  pg.description = __p['description'].to_s if __p.key?('description') && !__p['description'].nil?
end

case action
when 'activate'
  pg = __find_page.call(name)
  raise ArgumentError, "Scene '#{name}' not found" unless pg
  popts = __m.options['PageOptions']
  old_t = popts ? popts['ShowTransition'] : nil
  begin
    popts['ShowTransition'] = false if popts
    __m.pages.selected_page = pg
    __m.active_view.invalidate
  ensure
    popts['ShowTransition'] = old_t if popts && !old_t.nil?
  end
  __res = { 'action' => 'activate', 'name' => __utf8.call(pg.name), 'camera' => __cam_info.call(__m.active_view.camera, __m.active_view), 'hidden_tags_count' => pg.layers.size }
when 'create'
  pg = __m.pages.add(__nfc.call(name))
  apply_flags.call(pg)
  pg.update
  __res = { 'action' => 'create', 'name' => __utf8.call(pg.name), 'total_scenes' => __m.pages.size }
when 'update'
  pg = __find_page.call(name)
  raise ArgumentError, "Scene '#{name}' not found" unless pg
  apply_flags.call(pg)
  pg.update
  __res = { 'action' => 'update', 'name' => __utf8.call(pg.name) }
when 'delete'
  pg = __find_page.call(name)
  raise ArgumentError, "Scene '#{name}' not found" unless pg
  __m.pages.erase(pg)
  __res = { 'action' => 'delete', 'name' => name, 'total_scenes' => __m.pages.size }
else
  raise ArgumentError, "Unsupported action '#{action}' (use activate, create, update, delete)"
end
"#,
    )
}

pub fn build_set_camera(params: &Value) -> String {
    wrap_spatial_ruby(
        params,
        r#"
view = __m.active_view
dir_map = {
  'iso'    => [-1.0, -1.0, 0.85],
  'iso_sw' => [-1.0, -1.0, 0.85],
  'iso_se' => [1.0, -1.0, 0.85],
  'iso_ne' => [1.0, 1.0, 0.85],
  'iso_nw' => [-1.0, 1.0, 0.85],
  'top'    => [0.0, 0.0, 1.0],
  'bottom' => [0.0, 0.0, -1.0],
  'front'  => [0.0, -1.0, 0.0],
  'back'   => [0.0, 1.0, 0.0],
  'left'   => [-1.0, 0.0, 0.0],
  'right'  => [1.0, 0.0, 0.0]
}

if __p['zoom_to_ids'].is_a?(Array) && !__p['zoom_to_ids'].empty?
  bb, found, shared, conservative = __frame.call(__p['zoom_to_ids'])
  dspec = __p['direction'] || 'iso'
  dv = dspec.is_a?(Array) ? dspec.map(&:to_f) : (dir_map[dspec.to_s] || dir_map['iso'])
  vec = Geom::Vector3d.new(dv[0], dv[1], dv[2])
  raise ArgumentError, 'Zero direction vector' if vec.length < 1e-6
  vec.normalize!
  up = (vec.z.abs > 0.98) ? Y_AXIS : Z_AXIS
  persp = __p.key?('perspective') ? (__p['perspective'] ? true : false) : (dspec.to_s.start_with?('iso') || dspec.is_a?(Array))
  fov = (__p['fov'] || 35.0).to_f
  margin = (__p['margin'] || 1.25).to_f
  ctr = bb.center
  radius = [bb.diagonal / 2.0, 50.mm].max
  aspect = view.vpheight > 0 ? (view.vpwidth.to_f / view.vpheight) : 1.5
  if persp
    half_v = (fov * Math::PI / 360.0)
    half_h = Math.atan(Math.tan(half_v) * aspect)
    dist = (radius * margin) / Math.sin([half_v, half_h].min)
    eye = ctr.offset(vec, dist)
    cam = Sketchup::Camera.new(eye, ctr, up)
    cam.perspective = true
    cam.fov = fov
  else
    eye = ctr.offset(vec, [bb.diagonal * 2.0, 1000.mm].max)
    cam = Sketchup::Camera.new(eye, ctr, up)
    cam.perspective = false
    # SketchUp projects the up hint onto the camera plane for oblique views.
    forward = vec.reverse
    r = forward.cross(up).normalize
    u = r.cross(forward).normalize
    ext_u = 0.0; ext_r = 0.0
    8.times do |i|
      v = bb.corner(i) - ctr
      ext_u = [ext_u, (v % u).abs].max
      ext_r = [ext_r, (v % r).abs].max
    end
    cam.height = [2.0 * ext_u, 2.0 * ext_r / aspect, 100.mm].max * margin
  end
  view.camera = cam
  view.invalidate
  __res = __cam_info.call(view.camera, view).merge('framed_entities' => found, 'target_bounds_mm' => __bb_mm.call(bb))
  __res['shared_placements'] = shared unless shared.empty?
  __res['conservative_bounds'] = true if conservative
else
  raise ArgumentError, 'Provide either eye + target ([x,y,z] mm) or zoom_to_ids' unless __p['eye'].is_a?(Array) && __p['target'].is_a?(Array)
  eye = Geom::Point3d.new(__p['eye'][0].to_f.mm, __p['eye'][1].to_f.mm, (__p['eye'][2] || 0).to_f.mm)
  tgt = Geom::Point3d.new(__p['target'][0].to_f.mm, __p['target'][1].to_f.mm, (__p['target'][2] || 0).to_f.mm)
  up_a = __p['up'].is_a?(Array) ? __p['up'] : [0, 0, 1]
  up = Geom::Vector3d.new(up_a[0].to_f, up_a[1].to_f, up_a[2].to_f)
  dir = tgt - eye
  up = (dir.parallel?(Y_AXIS) ? X_AXIS : Y_AXIS) if dir.length > 1e-6 && dir.parallel?(up)
  cam = Sketchup::Camera.new(eye, tgt, up)
  persp = __p.key?('perspective') ? (__p['perspective'] ? true : false) : true
  cam.perspective = persp
  if persp
    cam.fov = (__p['fov'] || 35.0).to_f
  elsif __p['height_mm']
    cam.height = __p['height_mm'].to_f.mm
  end
  view.camera = cam
  view.invalidate
  __res = __cam_info.call(view.camera, view)
end
"#,
    )
}

pub fn build_set_visibility(params: &Value) -> String {
    wrap_ruby(
        params,
        r#"
changed_tags = []
missing_tags = []
changed_ents = 0
missing_ids = []

if __p['solo_tags'].is_a?(Array) && !__p['solo_tags'].empty?
  keep = {}
  keep[__m.layers[0]] = true
  __p['solo_tags'].each do |name|
    t = __find_tag.call(name)
    if t
      keep[t] = true
    else
      missing_tags << name.to_s
    end
  end
  __m.layers.each do |l|
    want = keep[l] ? true : false
    if l.visible? != want
      l.visible = want
      changed_tags << { 'tag' => __tag_name.call(l), 'visible' => want }
    end
    if want && l.respond_to?(:folder)
      f = l.folder
      while f
        f.visible = true if f.respond_to?(:visible=) && !f.visible?
        f = f.respond_to?(:folder) ? f.folder : nil
      end
    end
  end
end

Array(__p['show_tags']).each do |name|
  t = __find_tag.call(name)
  if t
    unless t.visible?
      t.visible = true
      changed_tags << { 'tag' => __tag_name.call(t), 'visible' => true }
    end
    if t.respond_to?(:folder)
      f = t.folder
      while f
        f.visible = true if f.respond_to?(:visible=) && !f.visible?
        f = f.respond_to?(:folder) ? f.folder : nil
      end
    end
  else
    missing_tags << name.to_s
  end
end

Array(__p['hide_tags']).each do |name|
  t = __find_tag.call(name)
  if t
    next if t == __m.layers[0]
    if t.visible?
      t.visible = false
      changed_tags << { 'tag' => __tag_name.call(t), 'visible' => false }
    end
  else
    missing_tags << name.to_s
  end
end

if __p['unhide_all'] == true
  __m.active_entities.each do |e|
    if e.respond_to?(:hidden?) && e.hidden?
      e.hidden = false
      changed_ents += 1
    end
  end
end

Array(__p['show_ids']).each do |id|
  e = __m.find_entity_by_id(id.to_i)
  if e && e.respond_to?(:hidden=)
    if e.hidden?
      e.hidden = false
      changed_ents += 1
    end
  else
    missing_ids << id.to_i
  end
end

Array(__p['hide_ids']).each do |id|
  e = __m.find_entity_by_id(id.to_i)
  if e && e.respond_to?(:hidden=)
    unless e.hidden?
      e.hidden = true
      changed_ents += 1
    end
  else
    missing_ids << id.to_i
  end
end

__m.active_view.invalidate
__res = {
  'changed_tags' => changed_tags,
  'missing_tags' => missing_tags,
  'changed_entities' => changed_ents,
  'missing_ids' => missing_ids
}
"#,
    )
}

// SketchUp stores the local solar clock in UTC fields. A zone suffix does
// not shift that clock. TZOffset and DaylightSavings are separate settings.
const SHADOW_HELPERS: &str = r#"
__shadow_time = lambda do |value, key|
  next nil if value.nil? || value.to_s.strip.empty?
  invalid = "Invalid #{key}: #{value}. Expected a valid local solar time YYYY-MM-DDTHH:MM(:SS)"
  parts = value.to_s.strip.match(/\A(\d{4})-(\d{2})-(\d{2})[T ](\d{2}):(\d{2})(?::(\d{2})(?:[.,]\d+)?)?(?:\s*(?:[Zz]|[+-](?:[01]\d|2[0-3])(?::?[0-5]\d)?))?\z/)
  raise ArgumentError, invalid unless parts
  y, m, d, hour, minute, second = parts.captures.map(&:to_i)
  begin
    # Time.utc normalizes nonexistent dates like February 29 of a common year
    # and rolls hour 24 into the next day.
    date = Time.utc(y, m, d)
    raise ArgumentError unless date.month == m && date.day == d && hour < 24 && minute < 60 && second < 60
    Time.utc(y, m, d, hour, minute, second)
  rescue ArgumentError, RangeError
    raise ArgumentError, invalid
  end
end
__shadow_restore = lambda do |si|
  snapshot = {}
  si.each { |key, value| snapshot[key] = value }
  lambda do
    snapshot.each do |key, value|
      begin
        si[key] = value unless si[key] == value
      rescue StandardError
        # Derived ShadowInfo fields are read-only. Restore the remaining keys.
        next
      end
    end
  end
end
"#;

pub fn build_set_shadow_info(params: &Value) -> String {
    let body = r#"
time = __shadow_time.call(__p['time_iso'], 'time_iso')
si = __m.shadow_info
restore = __shadow_restore.call(si) unless __p.empty?
begin
  si['DisplayShadows'] = (__p['display'] ? true : false) if __p.key?('display')
  si['Latitude'] = __p['latitude'].to_f if __p.key?('latitude')
  si['Longitude'] = __p['longitude'].to_f if __p.key?('longitude')
  si['NorthAngle'] = __p['north_angle'].to_f if __p.key?('north_angle')
  si['DisplayNorth'] = (__p['display_north'] ? true : false) if __p.key?('display_north')
  si['TZOffset'] = __p['tz_offset'].to_f if __p.key?('tz_offset')
  si['DaylightSavings'] = (__p['daylight_savings'] ? true : false) if __p.key?('daylight_savings')
  si['Dark'] = [[__p['dark'].to_i, 0].max, 100].min if __p.key?('dark')
  si['Light'] = [[__p['light'].to_i, 0].max, 100].min if __p.key?('light')
  si['UseSunForAllShading'] = (__p['use_sun_for_all_shading'] ? true : false) if __p.key?('use_sun_for_all_shading')
  si['ShadowTime'] = time if time
  __m.active_view.invalidate
  __res = __shadow_read.call
rescue StandardError
  restore.call if restore
  raise
end
"#;
    wrap_ruby(params, &[SHADOW_HELPERS, body].concat())
}

pub fn build_capture_views(params: &Value) -> String {
    let body = r#"
require 'securerandom'
views = Array(__p['views'])
raise ArgumentError, 'views must be a non-empty list' if views.empty?
# Validate the entire sequence before moving a camera or switching scenes.
times = views.map do |view_spec|
  __shadow_time.call(view_spec['shadow_time_iso'], 'shadow_time_iso') if view_spec.is_a?(Hash)
end
out_dir = __p['output_dir'].to_s
raise ArgumentError, 'output_dir is required' if out_dir.empty?
FileUtils.mkdir_p(out_dir)

fmt = (__p['format'] || 'jpeg').to_s.downcase
ext = fmt == 'png' ? 'png' : 'jpg'
max_size = [[(__p['max_size'] || 960).to_i, 128].max, 4096].min
quality = [[(__p['quality'] || 0.85).to_f, 0.3].max, 1.0].min
transparent = (__p['transparent'] == true) && ext == 'png'

view = __m.active_view
c0 = view.camera
if c0.respond_to?(:is_2d?) && c0.is_2d?
  raise ArgumentError, 'Active camera is 2D/Match Photo and cannot be restored cleanly; switch to a 3D view first.'
end
snap_cam = Sketchup::Camera.new(c0.eye, c0.target, c0.up)
snap_cam.perspective = c0.perspective?
c0.perspective? ? (snap_cam.fov = c0.fov) : (snap_cam.height = c0.height)
snap_cam.aspect_ratio = c0.aspect_ratio if c0.respond_to?(:aspect_ratio) && snap_cam.respond_to?(:aspect_ratio=)

snap_page = __m.pages.selected_page
popts = __m.options['PageOptions']
old_trans = popts ? popts['ShowTransition'] : nil
snap_layers = {}
__m.layers.each { |l| snap_layers[l] = l.visible? }
snap_folders = {}
walk_folders = lambda do |holder|
  return unless holder.respond_to?(:folders)
  holder.folders.each do |f|
    snap_folders[f] = f.visible? if f.respond_to?(:visible?)
    walk_folders.call(f)
  end
end
walk_folders.call(__m.layers)
restore_shadows = __shadow_restore.call(__m.shadow_info)

std_dirs = {
  'iso'    => [[-1.0, -1.0, 1.0], Z_AXIS, true],
  'iso_sw' => [[-1.0, -1.0, 0.85], Z_AXIS, true],
  'iso_se' => [[1.0, -1.0, 0.85], Z_AXIS, true],
  'iso_ne' => [[1.0, 1.0, 0.85], Z_AXIS, true],
  'iso_nw' => [[-1.0, 1.0, 0.85], Z_AXIS, true],
  'top'    => [[0.0, 0.0, 1.0], Y_AXIS, false],
  'bottom' => [[0.0, 0.0, -1.0], Y_AXIS, false],
  'front'  => [[0.0, -1.0, 0.0], Z_AXIS, false],
  'back'   => [[0.0, 1.0, 0.0], Z_AXIS, false],
  'left'   => [[-1.0, 0.0, 0.0], Z_AXIS, false],
  'right'  => [[1.0, 0.0, 0.0], Z_AXIS, false]
}

reveal_folders = lambda do |tag|
  folder = tag.respond_to?(:folder) ? tag.folder : nil
  while folder
    if folder.respond_to?(:visible=) && !folder.visible?
      snap_folders[folder] = false unless snap_folders.key?(folder)
      folder.visible = true
    end
    folder = folder.respond_to?(:folder) ? folder.folder : nil
  end
end

restore_layers = lambda do
  snap_layers.each { |l, v| l.visible = v if l.valid? && l.visible? != v }
  snap_folders.each { |f, v| f.visible = v if f.valid? && f.respond_to?(:visible=) && f.visible? != v }
end

captures = []
layers_dirty = false
shadows_dirty = false
page_dirty = false
# Scene tabs can change section planes and styles as well as the camera.
# Restore the original tab before each subsequent shot, including "current".
restore_view = lambda do
  if page_dirty && snap_page && snap_page.valid?
    __m.pages.selected_page = snap_page
    page_dirty = false
  end
  restore_layers.call if layers_dirty
  restore_shadows.call if shadows_dirty
  layers_dirty = shadows_dirty = false
  view.camera = snap_cam
end
needs_page_switch = views.any? do |raw|
  s = raw.is_a?(Hash) ? raw : { 'name_or_view' => raw.to_s }
  (!s['scene'].to_s.strip.empty?) || (s['name_or_view'] && !__find_page.call(s['name_or_view'].to_s.strip).nil?)
end
begin
  popts['ShowTransition'] = false if needs_page_switch && popts && old_trans != false
  views.each_with_index do |raw, idx|
    spec = raw.is_a?(Hash) ? raw : { 'name_or_view' => raw.to_s }
    restore_view.call

    shared = {}
    conservative = false
    label = spec['label'].to_s.strip
    scene_name = spec['scene'].to_s.strip
    std_name = spec['view'].to_s.strip

    if spec['name_or_view']
      nv = spec['name_or_view'].to_s.strip
      if __find_page.call(nv)
        scene_name = nv
      elsif std_dirs.key?(nv.downcase)
        std_name = nv.downcase
      elsif nv.downcase == 'current'
        label = 'current' if label.empty?
      else
        raise ArgumentError, "View '#{nv}' is neither a known standard view (#{std_dirs.keys.join(', ')}) nor an existing scene"
      end
    end

    if !scene_name.empty?
      pg = __find_page.call(scene_name)
      raise ArgumentError, "Scene '#{scene_name}' not found" unless pg
      __m.pages.selected_page = pg
      page_dirty = true
      layers_dirty = true
      shadows_dirty = true
      label = __utf8.call(pg.name) if label.empty?
    elsif spec['entity_ids'].is_a?(Array) && !spec['entity_ids'].empty?
      bb, _, shared, conservative = __frame.call(spec['entity_ids'])
      dkey = (spec['direction'] || 'iso').to_s
      dv = spec['direction'].is_a?(Array) ? spec['direction'].map(&:to_f) : (std_dirs[dkey] ? std_dirs[dkey][0] : std_dirs['iso'][0])
      raw_vec = Geom::Vector3d.new(dv[0], dv[1], dv[2])
      raise ArgumentError, 'direction vector must be non-zero' if raw_vec.length <= 1e-9
      vec = raw_vec.normalize
      up = vec.z.abs > 0.98 ? Y_AXIS : Z_AXIS
      persp = spec.key?('perspective') ? (spec['perspective'] ? true : false) : (dkey.start_with?('iso') || spec['direction'].is_a?(Array))
      fov = (spec['fov'] || 35.0).to_f
      raise ArgumentError, "fov must be in [1, 120]" unless fov.finite? && fov >= 1.0 && fov <= 120.0
      margin = (spec['margin'] || 1.25).to_f
      raise ArgumentError, "margin must be in [1.0, 5.0]" unless margin.finite? && margin >= 1.0 && margin <= 5.0
      ctr = bb.center
      aspect = view.vpheight > 0 ? (view.vpwidth.to_f / view.vpheight) : 1.5
      if persp
        radius = [bb.diagonal / 2.0, 50.mm].max
        hv = fov * Math::PI / 360.0
        hh = Math.atan(Math.tan(hv) * aspect)
        cam = Sketchup::Camera.new(ctr.offset(vec, (radius * margin) / Math.sin([hv, hh].min)), ctr, up)
        cam.perspective = true
        cam.fov = fov
      else
        cam = Sketchup::Camera.new(ctr.offset(vec, [bb.diagonal * 2.0, 1000.mm].max), ctr, up)
        cam.perspective = false
        forward = vec.reverse
        r = forward.cross(up).normalize
        u = r.cross(forward).normalize
        eu = 0.0; er = 0.0
        8.times { |i| v = bb.corner(i) - ctr; eu = [eu, (v % u).abs].max; er = [er, (v % r).abs].max }
        cam.height = [2.0 * eu, 2.0 * er / aspect, 100.mm].max * margin
      end
      view.camera = cam
      label = "focus_#{idx + 1}" if label.empty?
    elsif spec['eye'].is_a?(Array) && spec['target'].is_a?(Array)
      eye = Geom::Point3d.new(spec['eye'][0].to_f.mm, spec['eye'][1].to_f.mm, (spec['eye'][2] || 0).to_f.mm)
      tgt = Geom::Point3d.new(spec['target'][0].to_f.mm, spec['target'][1].to_f.mm, (spec['target'][2] || 0).to_f.mm)
      up_a = spec['up'].is_a?(Array) ? spec['up'] : [0, 0, 1]
      up = Geom::Vector3d.new(up_a[0].to_f, up_a[1].to_f, up_a[2].to_f)
      dir = tgt - eye
      up = (dir.parallel?(Y_AXIS) ? X_AXIS : Y_AXIS) if dir.length > 1e-6 && dir.parallel?(up)
      cam = Sketchup::Camera.new(eye, tgt, up)
      persp = spec.key?('perspective') ? (spec['perspective'] ? true : false) : true
      cam.perspective = persp
      persp ? (cam.fov = (spec['fov'] || 35.0).to_f) : (cam.height = spec['height_mm'].to_f.mm if spec['height_mm'])
      view.camera = cam
      label = "cam_#{idx + 1}" if label.empty?
    elsif !std_name.empty?
      cfg = std_dirs[std_name] || raise(ArgumentError, "Unknown view '#{std_name}'")
      bb = __m.bounds
      tgt = bb.empty? ? ORIGIN : bb.center
      dist = bb.empty? ? 1000.mm : [bb.diagonal, 1.mm].max * 2.0
      vec = Geom::Vector3d.new(*cfg[0]).normalize
      cam = Sketchup::Camera.new(tgt.offset(vec, dist), tgt, cfg[1])
      cam.perspective = spec.key?('perspective') ? (spec['perspective'] ? true : false) : cfg[2]
      view.camera = cam
      view.zoom_extents
      label = std_name if label.empty?
    else
      label = "view_#{idx + 1}" if label.empty?
    end

    if spec['solo_tags'].is_a?(Array) && !spec['solo_tags'].empty?
      keep = { __m.layers[0] => true }
      spec['solo_tags'].each { |tn| t = __find_tag.call(tn); keep[t] = true if t }
      layers_dirty = true
      keep.each_key { |tag| reveal_folders.call(tag) }
      __m.layers.each { |l| l.visible = keep[l] ? true : false }
    end
    Array(spec['show_tags']).each do |tn|
      tag = __find_tag.call(tn)
      next unless tag
      layers_dirty = true
      reveal_folders.call(tag)
      tag.visible = true unless tag.visible?
    end
    Array(spec['hide_tags']).each { |tn| t = __find_tag.call(tn); if t && t != __m.layers[0] && t.visible?; t.visible = false; layers_dirty = true; end }

    if spec.key?('display_shadows') || times[idx]
      shadows_dirty = true
      __m.shadow_info['DisplayShadows'] = spec.fetch('display_shadows', true) ? true : false
      __m.shadow_info['ShadowTime'] = times[idx] if times[idx]
    end

    vw = view.vpwidth; vh = view.vpheight
    k = max_size.to_f / [vw, vh, 1].max
    w = [(vw * k).round, 16].max
    h = [(vh * k).round, 16].max
    safe = label.gsub(/[\\\/:*?"<>|\s]+/, '_')[0, 48]
    safe = "view_#{idx + 1}" if safe.empty?
    final_name = format('%02d_%s.%s', idx + 1, safe, ext)
    fp = File.join(out_dir, format('cap_%02d_%s_%s.%s', idx + 1, safe, SecureRandom.hex(6), ext))
    opts = { :filename => fp, :width => w, :height => h, :antialias => true }
    opts[:compression] = quality if ext == 'jpg'
    opts[:transparent] = true if transparent
    ok = view.write_image(opts)
    raise IOError, "SketchUp view.write_image failed (returned #{ok.inspect}) for #{fp}" unless ok == true
    raise IOError, "SketchUp view.write_image did not produce a non-empty file at #{fp}" unless File.exist?(fp) && File.size(fp) > 0
    captures << { 'label' => label, 'path' => fp, 'filename' => final_name, 'write_ok' => true, 'width' => w, 'height' => h, 'size_bytes' => File.size(fp), 'format' => ext }
    captures.last['shared_placements'] = shared unless shared.empty?
    captures.last['conservative_bounds'] = true if conservative
  end
ensure
  begin
    restore_view.call
  ensure
    popts['ShowTransition'] = old_trans if needs_page_switch && popts && !old_trans.nil? && old_trans != false
    view.invalidate
  end
end
__res = { 'count' => captures.size, 'restored' => __m.pages.selected_page == snap_page, 'captures' => captures }
"#;
    wrap_spatial_ruby(params, &[SHADOW_HELPERS, body].concat())
}

pub fn build_edit_material(params: &Value) -> String {
    wrap_ruby(
        params,
        r#"
name = __p['material'].to_s.strip
raise ArgumentError, 'material name is required' if name.empty?
clear_inner = __p['clear_inner_face_materials'] == true
back_too = __p['back_too'] == true
targets = Array(__p['entity_ids']).map do |id|
  __m.find_entity_by_id(id.to_i) || raise(ArgumentError, "Entity id #{id} not found")
end.uniq
container = lambda { |x| x.is_a?(Sketchup::Group) || x.is_a?(Sketchup::ComponentInstance) }

# An entity ID identifies the entity in its definition, not one of the
# paths through a repeated parent. Resolve ambiguous targets before edits.
selected = targets.each_with_object({}) { |e, h| h[e] = true }
covered = {}
all_selected = lambda do |d|
  next covered[d] if covered.key?(d)
  covered[d] = !d.instances.empty? && d.instances.all? do |i|
    selected[i] || (i.parent.is_a?(Sketchup::ComponentDefinition) && all_selected.call(i.parent))
  end
end
if clear_inner
  targets.each do |e|
    parent = e.parent
    if parent.is_a?(Sketchup::ComponentDefinition) && parent.count_used_instances > 1 && !all_selected.call(parent)
      raise ArgumentError, "Entity #{e.entityID} is inside a shared parent. Make the intended parent path unique and re-read its child IDs first."
    end
  end
end
mat = __find_mat.call(name)
created = mat.nil?
mat = __m.materials.add(__nfc.call(name)) if created
update = created || (__p['update_existing'] != false)

if update
  if __p['color'] && !__p['color'].to_s.empty?
    c = __p['color']
    mat.color = c.is_a?(Array) ? Sketchup::Color.new(*c.first(3).map(&:to_i)) : Sketchup::Color.new(c.to_s)
  end
  if __p.key?('alpha') && !__p['alpha'].nil?
    mat.alpha = [[__p['alpha'].to_f, 0.0].max, 1.0].min
  end
  if __p['texture_path'] && !__p['texture_path'].to_s.empty?
    tp = __p['texture_path'].to_s
    raise ArgumentError, "Texture file not found: #{tp}" unless File.exist?(tp)
    mat.texture = tp
    if mat.texture && (__p['texture_width_mm'] || __p['texture_height_mm'])
      tw = __p['texture_width_mm'] ? __p['texture_width_mm'].to_f.mm : mat.texture.width
      th = __p['texture_height_mm'] ? __p['texture_height_mm'].to_f.mm : nil
      th ? (mat.texture.size = [tw, th]) : (mat.texture.size = tw)
    end
  elsif mat.texture && (__p['texture_width_mm'] || __p['texture_height_mm'])
    tw = __p['texture_width_mm'] ? __p['texture_width_mm'].to_f.mm : mat.texture.width
    th = __p['texture_height_mm'] ? __p['texture_height_mm'].to_f.mm : nil
    th ? (mat.texture.size = [tw, th]) : (mat.texture.size = tw)
  end
end

targets.each do |e|
  e.material = mat if e.respond_to?(:material=)
  e.back_material = mat if back_too && e.respond_to?(:back_material=)
end

cleared = 0
isolated = 0
painted = {}
needs_clear = lambda do |d|
  next painted[d] if painted.key?(d)
  painted[d] = d.entities.any? do |x|
    (x.is_a?(Sketchup::Face) && (x.material || (back_too && x.back_material))) ||
      (container.call(x) && needs_clear.call(x.definition))
  end
end

# Copy only painted branches shared with instances outside the selection.
# A parent copy still references the original nested component definitions.
copies = {}
clear_walk = lambda do |instance|
  d = instance.definition
  next unless needs_clear.call(d)
  if copies[d] && instance.respond_to?(:definition=)
    instance.definition = copies[d]
    next
  end
  if !all_selected.call(d)
    instance.make_unique
    raise 'Cannot isolate shared definition' if instance.definition == d
    copies[d] = instance.definition
    d = instance.definition
    isolated += 1
  end
  painted[d] = false
  d.entities.each do |x|
    if x.is_a?(Sketchup::Face)
      cleared_face = false
      if x.material
        x.material = nil
        cleared_face = true
      end
      if back_too && x.back_material
        x.back_material = nil
        cleared_face = true
      end
      cleared += 1 if cleared_face
    elsif container.call(x)
      clear_walk.call(x)
    end
  end
end

targets.each { |e| clear_walk.call(e) if container.call(e) } if clear_inner

__res = {
  'material' => __utf8.call(mat.display_name),
  'created' => created,
  'color' => mat.color.to_a[0, 3],
  'alpha' => mat.alpha.round(3),
  'texture' => mat.texture ? __utf8.call(File.basename(mat.texture.filename.to_s)) : nil,
  'texture_size_mm' => mat.texture ? [__to_mm.call(mat.texture.width), __to_mm.call(mat.texture.height)] : nil,
  'applied_count' => targets.size,
  'isolated_definitions' => isolated,
  'cleared_inner_faces' => cleared
}
"#,
    )
}

pub fn build_fix_geometry(params: &Value) -> String {
    wrap_ruby(
        params,
        r#"
action = __p['action'].to_s
case action
when 'orient_faces'
  ids = Array(__p['entity_ids'])
  targets = if ids.empty?
    out = []
    seen_d = {}
    collect = lambda do |ents|
      ents.each do |e|
        next unless e.is_a?(Sketchup::Group) || e.is_a?(Sketchup::ComponentInstance)
        d = e.definition
        unless seen_d[d]
          seen_d[d] = true
          out << e
        end
        collect.call(d.entities)
      end
    end
    collect.call(__m.entities)
    out
  else
    ids.map { |id| __m.find_entity_by_id(id.to_i) || raise(ArgumentError, "Entity id #{id} not found") }
  end
  fixed_solids = 0
  reversed_faces = 0
  seen_def = {}
  targets.each do |e|
    next unless e.is_a?(Sketchup::Group) || e.is_a?(Sketchup::ComponentInstance)
    d = e.definition
    next if seen_def[d]
    seen_def[d] = true
    faces = d.entities.grep(Sketchup::Face)
    next if faces.empty?
    visited = {}
    faces.sort_by { |f| -f.area }.each do |seed|
      next if visited[seed]
      visited[seed] = true
      q = [seed]
      until q.empty?
        f = q.pop
        f.edges.each do |ed|
          fs = ed.faces
          next unless fs.size == 2
          g = fs[0] == f ? fs[1] : fs[0]
          next if visited[g]
          visited[g] = true
          if ed.reversed_in?(f) == ed.reversed_in?(g)
            g.reverse!
            reversed_faces += 1
          end
          q << g
        end
      end
    end
    if e.respond_to?(:manifold?) && e.manifold?
      vol = 0.0
      faces.each do |f|
        p0 = f.vertices.first.position
        n = f.normal
        vol += (p0.x * n.x + p0.y * n.y + p0.z * n.z) * f.area / 3.0
      end
      if vol < 0
        faces.each(&:reverse!)
        fixed_solids += 1
        reversed_faces += faces.size
      end
    end
  end
  __res = { 'action' => 'orient_faces', 'definitions_checked' => seen_def.size, 'fixed_solids' => fixed_solids, 'reversed_faces' => reversed_faces }

when 'copy'
  ids = Array(__p['entity_ids'])
  raise ArgumentError, 'entity_ids is required for copy' if ids.empty?
  ents = ids.map { |id| __m.find_entity_by_id(id.to_i) || raise(ArgumentError, "Entity id #{id} not found") }
  count = [[(__p['count'] || 1).to_i, 1].max, 100].min
  t_a = __p['translate'].is_a?(Array) ? __p['translate'] : [0, 0, 0]
  rot = (__p['rotate_deg'] || 0).to_f
  ax_a = __p['axis'].is_a?(Array) ? __p['axis'] : [0, 0, 1]
  axis = Geom::Vector3d.new(ax_a[0].to_f, ax_a[1].to_f, ax_a[2].to_f)
  pivot = __p['pivot'].is_a?(Array) ? Geom::Point3d.new(__p['pivot'][0].to_f.mm, __p['pivot'][1].to_f.mm, (__p['pivot'][2] || 0).to_f.mm) : ents.first.bounds.center
  mirror = __p['mirror_axis'] ? __p['mirror_axis'].to_s.downcase : nil
  act = __m.active_entities
  created_ids = []
  (1..count).each do |step|
    tr = Geom::Transformation.new
    if mirror && %w[x y z].include?(mirror)
      sx = mirror == 'x' ? -1.0 : 1.0
      sy = mirror == 'y' ? -1.0 : 1.0
      sz = mirror == 'z' ? -1.0 : 1.0
      tr = Geom::Transformation.scaling(pivot, sx, sy, sz) * tr if step == 1
    end
    if rot != 0
      tr = Geom::Transformation.rotation(pivot, axis, (rot * step).degrees) * tr
    end
    if t_a.any? { |v| v.to_f != 0 }
      tr = Geom::Transformation.translation(Geom::Vector3d.new((t_a[0].to_f * step).mm, (t_a[1].to_f * step).mm, ((t_a[2] || 0).to_f * step).mm)) * tr
    end
    ents.each do |e|
      c = if e.is_a?(Sketchup::ComponentInstance)
        inst = act.add_instance(e.definition, tr * e.transformation)
        inst.layer = e.layer
        inst.material = e.material
        inst.name = e.name unless e.name.empty?
        inst
      elsif e.is_a?(Sketchup::Group)
        g = e.copy
        g.transform!(tr)
        g
      else
        raise ArgumentError, "copy supports Group and ComponentInstance, got #{e.typename}"
      end
      created_ids << c.entityID
    end
  end
  __res = { 'action' => 'copy', 'created_count' => created_ids.size, 'created_ids' => created_ids }

when 'explode'
  ids = Array(__p['entity_ids'])
  raise ArgumentError, 'entity_ids is required for explode' if ids.empty?
  n = 0
  ids.each do |id|
    e = __m.find_entity_by_id(id.to_i)
    raise ArgumentError, "Entity id #{id} not found" unless e
    raise ArgumentError, "Entity id #{id} (#{e.typename}) cannot be exploded" unless e.respond_to?(:explode)
    e.explode
    n += 1
  end
  __res = { 'action' => 'explode', 'exploded_count' => n }

when 'import_file'
  fp = __p['path'].to_s
  raise ArgumentError, "File not found: #{fp}" unless File.exist?(fp)
  before = __m.entities.to_a
  opts = { :show_summary => __p['show_summary'] == true }
  ok = begin
    __m.import(fp, opts)
  rescue TypeError
    __m.import(fp, __p['show_summary'] == true)
  end
  raise IOError, "SketchUp import returned false for #{fp}" unless ok
  added = __m.entities.to_a - before
  grp = nil
  if !added.empty? && (__p['group_name'] || __p['tag'] || __p['lock'] != false)
    grp = if added.size == 1 && (added[0].is_a?(Sketchup::Group) || added[0].is_a?(Sketchup::ComponentInstance))
      added[0]
    else
      __m.entities.add_group(added)
    end
    grp.name = __p['group_name'].to_s if __p['group_name'] && !__p['group_name'].to_s.empty?
    if __p['tag'] && !__p['tag'].to_s.empty?
      t = __find_tag.call(__p['tag']) || __m.layers.add(__nfc.call(__p['tag']))
      grp.layer = t
    end
    grp.locked = true if __p['lock'] != false && grp.respond_to?(:locked=)
  end
  bb = Geom::BoundingBox.new
  (grp ? [grp] : added).each { |x| bb.add(x.bounds) if x.respond_to?(:bounds) && !x.bounds.empty? }
  bmm = __bb_mm.call(bb)
  warn_origin = nil
  if bmm
    max_coord = (bmm['min'] + bmm['max']).map(&:abs).max
    if max_coord > 1_000_000.0
      warn_origin = "Large coordinates detected (max #{max_coord.round} mm > 1 km from origin). SketchUp viewport clipping and Blender rendering can break; record an origin offset and shift near [0,0,0] if permitted."
    end
  end
  __res = {
    'action' => 'import_file',
    'ok' => true,
    'path' => fp,
    'added_count' => added.size,
    'group' => grp ? { 'id' => grp.entityID, 'name' => __utf8.call(grp.name), 'tag' => __tag_name.call(grp.layer), 'locked' => grp.respond_to?(:locked?) ? grp.locked? : false } : nil,
    'bounds_mm' => bmm,
    'origin_warning' => warn_origin
  }
else
  raise ArgumentError, "Unsupported action '#{action}' (use orient_faces, copy, explode, import_file)"
end
"#,
    )
}

pub fn build_save_model_versioned(params: &Value) -> String {
    wrap_ruby(
        params,
        r#"
fp = __p['path'].to_s.strip
ver_s = __p['version'].to_s.strip
if fp.empty?
  expected = __p['expected_path'].to_s
  cur_path = __utf8.call(__m.path)
  same_active = !expected.empty? && !cur_path.empty? && (
    cur_path == expected ||
    (File.exist?(cur_path) && File.exist?(expected) && File.identical?(cur_path, expected)) ||
    (begin
       File.realpath(cur_path) == File.realpath(expected)
     rescue StandardError
       false
     end) ||
    (begin
       File.realpath(File.dirname(cur_path)) == File.realpath(File.dirname(expected)) &&
         File.basename(cur_path).unicode_normalize(:nfc) == File.basename(expected).unicode_normalize(:nfc)
     rescue StandardError
       false
     end) ||
    File.expand_path(cur_path).unicode_normalize(:nfc) == File.expand_path(expected).unicode_normalize(:nfc)
  )
  raise 'Active model changed before save' unless same_active
end
FileUtils.mkdir_p(File.dirname(fp)) unless fp.empty?
ver_low = ver_s.downcase
warnings = []
if !ver_s.empty? && !%w[current latest 2021+ versionless zip].include?(ver_low)
  begin
    norm_y = ver_s.sub(/\A(?:version_|su|v)(?=\d)/i, '').to_i
    if norm_y > 0 && norm_y <= 2020
      scene_hits = []
      if __m.respond_to?(:pages) && __m.pages && __m.pages.respond_to?(:each)
        __m.pages.each do |pg|
          next unless pg.respond_to?(:use_hidden_layers?) && pg.use_hidden_layers?
          next unless pg.respond_to?(:hidden_layer_folders)
          hf = pg.hidden_layer_folders
          scene_hits << __utf8.call(pg.name) if hf && !hf.empty?
        end
      end
      unless scene_hits.empty?
        warnings << "SketchUp #{norm_y} format does not preserve scene-level hidden tag folders (Tag Folders require SketchUp 2021+); affected scenes (#{scene_hits.length}): #{scene_hits.join(', ')}. Convert folder hiding to per-tag visibility on a copy and verify each scene."
      end
      if __m.respond_to?(:layers) && __m.layers && __m.layers.respond_to?(:folders)
        hidden_f = []
        walk_f = lambda do |folders|
          return unless folders && folders.respond_to?(:each)
          folders.each do |fl|
            hidden_f << __utf8.call(fl.name) if fl.respond_to?(:visible?) && !fl.visible?
            walk_f.call(fl.folders) if fl.respond_to?(:folders)
          end
        end
        walk_f.call(__m.layers.folders)
        unless hidden_f.empty?
          warnings << "SketchUp #{norm_y} format does not preserve hidden tag folder visibility (Tag Folders require SketchUp 2021+); hidden folders (#{hidden_f.length}): #{hidden_f.join(', ')}. Verify tag visibility after reopening."
        end
      end
    end
  rescue StandardError
    # Advisory legacy-format check must never block an otherwise valid save.
  end
end
ok = if ver_s.empty? || %w[current latest 2021+ versionless zip].include?(ver_low)
  fp.empty? ? __m.save : __m.save(fp)
else
  norm = ver_s.sub(/\A(?:version_|su|v)(?=\d)/i, '')
  const_name = "VERSION_#{norm}"
  unless Sketchup::Model.const_defined?(const_name)
    avail = Sketchup::Model.constants.grep(/^VERSION_/).map { |c| c.to_s.sub(/^VERSION_/, '') }.sort
    raise ArgumentError, "Unsupported SKP version '#{ver_s}'. Available: #{avail.join(', ')}"
  end
  target = fp.empty? ? __m.path : fp
  raise ArgumentError, 'Unsaved model requires an explicit path when saving to a specific version' if target.to_s.empty?
  __m.save(target, Sketchup::Model.const_get(const_name))
end
actual = __utf8.call(__m.path)
raise IOError, "SketchUp failed to save #{actual}" unless ok && !actual.empty? && File.exist?(actual)
__res = {
  'ok' => true,
  'path' => actual,
  'size_bytes' => File.size(actual),
  'requested_version' => ver_s.empty? ? 'current' : ver_s
}
__res['warnings'] = warnings unless warnings.empty?
"#,
    )
}

pub fn build_sync_undo() -> String {
    wrap_ruby(
        &serde_json::json!({}),
        r#"
used = if Sketchup.respond_to?(:undo)
  Sketchup.undo
  'Sketchup.undo'
else
  Sketchup.send_action('editUndo:')
  'editUndo:'
end
__res = { 'ok' => true, 'method' => used, 'modified' => __m.modified? ? true : false }
"#,
    )
}

pub fn build_read_shadow_sun() -> String {
    wrap_ruby(&serde_json::json!({}), "__res = __shadow_read.call")
}

pub fn build_export_obj_with_options(params: &Value) -> String {
    wrap_ruby(
        params,
        r#"
fp = __p['path'].to_s
raise ArgumentError, 'path is required' if fp.empty?
FileUtils.mkdir_p(File.dirname(fp))
opts = {
  :units => 'm',
  :swap_yz => true,
  :triangulated_faces => true,
  :doublesided_faces => __p['doublesided_faces'] == true,
  :edges => false,
  :texture_maps => true,
  :show_summary => false
}
ok = false
__m.start_operation('MCP: export_for_render (doublesided)', true)
begin
  baked = KhuongDoan::SuMcp.respond_to?(:bake_materials) ? KhuongDoan::SuMcp.bake_materials(__m) : 0
  ok = __m.export(fp, opts)
ensure
  __m.abort_operation
end
raise IOError, "SketchUp failed to export OBJ to #{fp}" unless ok && File.exist?(fp)
__res = { 'ok' => true, 'obj' => fp, 'size_bytes' => File.size(fp), 'faces_given_inherited_material' => baked, 'doublesided_faces' => opts[:doublesided_faces] }
"#,
    )
}
