// Adapted from SketchUp MCP 1.10.0, Copyright (c) 2026 Khuong Doan. MIT, see ../assets/LICENSE.
function places(list, unit) {
  const items = list || [];
  return items.slice(0, 15).map((x) => `${x.name}${x.id != null ? ` (id ${x.id})` : ""}${unit && x[unit] != null ? `: ${x[unit]} ${unit}` : ""}`).join("; ") + (items.length > 15 ? `; +${items.length - 15} more` : "");
}
var more = (shown, total) => total > shown ? ` (+${total - shown} more)` : "";
var HEALTH_TEXT = {
  raw_top: (r) => `${r.raw_top_faces} face(s) drawn directly at the top level, not in a group: group them and tag the group.`,
  untagged: (x) => `Geometry in ${x.count} group(s)/component(s) without a tag, so it is in no BOQ line: ${places(x.in, "faces")}.`,
  raw_tagged: (x) => `${x.count} raw face(s)/edge(s) carry a tag themselves (raw geometry should stay Untagged; tag its group instead): ${places(x.in, "count")}.`,
  inside_out: (x) => `${x.count} solid(s) are inside out (faces point inwards): ${places(x.items)}. Reverse their faces (Orient Faces).`,
  mixed: (x) => `Faces turned different ways in ${x.in.length} group(s)/component(s) (${x.count} edges between a front and a back face): ${places(x.in, "edges")}. Use Orient Faces so the white front faces point outwards.`,
  duplicates: (x) => `${x.count} object(s) are exact copies stacked on another one (same component, same place) - they double the quantities: ${x.items.map((d) => `${d.name} (id ${d.id}, copy of id ${d.same_as})`).join("; ")}${more(x.items.length, x.count)}.`,
  stray: (x) => `${x.count} loose edge(s) with no face: ${places(x.in, "edges")}.`,
  tiny: (n) => `${n} edge(s) shorter than 1 mm (they can leave holes or missing faces).`,
  unused: (u) => `Unused: ${u.definitions_n} component definition(s), ${u.materials_n} material(s), ${u.tags_n} tag(s)` + (u.tags_standard_n ? ` (${u.tags_standard_n} of them empty standard tags, e.g. from setup_tags, which purge_unused keeps)` : "") + " - purge_unused removes them (one Undo step).",
  textures: (l) => `Large textures (over 2048 x 2048 px) slow the model: ${l.map((t) => `${t.name} ${t.px.join("x")}`).join(", ")}.`,
  heavy: (l) => `Heaviest components (faces x copies): ${l.map((d) => `${d.name} ${d.faces} x ${d.instances}`).join(", ")}.`,
  units: (u) => `Model units are ${u}. The MCP tools work in mm whatever the model units; check that drawings and labels use the units you expect.`,
  hidden: (h) => `${h.objects} hidden object(s)${h.tags.length ? `; hidden tags: ${h.tags.join(", ")}` : ""} - hidden things are easy to forget.`,
  nesting: (d) => `Groups are nested ${d} levels deep: hard to edit and to check.`,
  tag_names: (l, n) => `Tags without a standard code (interior_takeoff gives them no unit): ${l.join(", ")}${more(l.length, n)}.`,
  unknown_codes: (l, n) => `Tags with a code that is not in the standard: ${l.join(", ")}${more(l.length, n)}.`,
  not_saved: () => "The model has never been saved.",
  big_file: (mb) => `The file is ${mb} MB.`
};
function healthIssues(r) {
  const out = [];
  const add = (id, severity, message, extra = {}) => out.push({ id, severity, message, ...extra });
  if (r.raw_top_faces) add("raw_top", "warning", HEALTH_TEXT.raw_top(r));
  if (r.untagged_geometry && r.untagged_geometry.count) add("untagged_geometry", "warning", HEALTH_TEXT.untagged(r.untagged_geometry));
  if (r.duplicates && r.duplicates.count) add("duplicates", "warning", HEALTH_TEXT.duplicates(r.duplicates));
  if (r.inside_out && r.inside_out.count) add("inside_out", "warning", HEALTH_TEXT.inside_out(r.inside_out));
  if (r.raw_tagged && r.raw_tagged.count) add("raw_tagged", "warning", HEALTH_TEXT.raw_tagged(r.raw_tagged));
  if (r.mixed_orientation && r.mixed_orientation.count) add("mixed_orientation", "info", HEALTH_TEXT.mixed(r.mixed_orientation));
  const used = Array.isArray(r.tags_in_use) ? r.tags_in_use : [];
  const standard = (t) => {
    const c = tagCode2(t).code;
    return !!(c && TAG_STANDARD[c]);
  };
  const unknown2 = used.filter((t) => !standard(t) && /^[A-Z]{2,3}(?:[-_ ]?\d{1,3})?(?=[\s\-_.:]|$)/.test(String(t).trim()));
  const noCode = used.filter((t) => !standard(t) && !unknown2.includes(t));
  if (noCode.length) add("tag_names", "info", HEALTH_TEXT.tag_names(noCode.slice(0, 30), noCode.length));
  if (unknown2.length) add("unknown_codes", "info", HEALTH_TEXT.unknown_codes(unknown2.slice(0, 30), unknown2.length));
  if (r.stray_edges && r.stray_edges.count) add("stray_edges", "info", HEALTH_TEXT.stray(r.stray_edges));
  if (r.tiny_edges) add("tiny_edges", "info", HEALTH_TEXT.tiny(r.tiny_edges));
  const u = r.unused || {};
  if (u.definitions_n || u.materials_n || u.tags_n) add("unused", "info", HEALTH_TEXT.unused(u), { names: u });
  if (Array.isArray(r.heavy_textures) && r.heavy_textures.length) add("heavy_textures", "info", HEALTH_TEXT.textures(r.heavy_textures));
  const heavy = (Array.isArray(r.heavy_definitions) ? r.heavy_definitions : []).filter((d) => d.total >= 2e4);
  if (heavy.length) add("heavy_definitions", "info", HEALTH_TEXT.heavy(heavy));
  const s = r.summary || {};
  if (s.length_unit && s.length_unit !== "mm") add("units", "info", HEALTH_TEXT.units(s.length_unit));
  if (r.hidden && (r.hidden.objects || (r.hidden.tags || []).length)) add("hidden", "info", HEALTH_TEXT.hidden(r.hidden));
  if (s.max_nesting > 6) add("nesting", "info", HEALTH_TEXT.nesting(s.max_nesting));
  if (s.saved === false) add("not_saved", "info", HEALTH_TEXT.not_saved());
  if (s.file_mb > 100) add("big_file", "info", HEALTH_TEXT.big_file(s.file_mb));
  return out;
}
var DESIGN_CHECKS = ["ceiling_height", "doors", "clashes", "passages", "door_clearance", "kitchen"];
var DESIGN_LIMITS = {
  min_ceiling_height_mm: 2400,
  min_local_height_mm: 2100,
  min_door_width_mm: 700,
  min_door_height_mm: 1950,
  min_passage_mm: 600,
  min_passage_low_mm: 300,
  ignore_gap_mm: 100,
  clash_tolerance_mm: 10,
  max_wall_thickness_mm: 600,
  kitchen_triangle_mm: [3600, 7900],
  kitchen_leg_mm: [1200, 2700]
};
var SLIDING_WORDS = ["slid", "pocket", "barn door", "tr\u01B0\u1EE3t", "truot", "l\xF9a", "lua", "schiebe", "coulissant", "corredera", "scorrevole", "\u0440\u0430\u0437\u0434\u0432\u0438\u0436", "\u63A8\u62C9", "\u5F15\u304D\u6238"];
var KITCHEN_WORDS = {
  sink: [
    "sink",
    "ch\u1EADu r\u1EEDa",
    "chau rua",
    "b\u1ED3n r\u1EEDa",
    "bon rua",
    "*sp\xFCle",
    "*spuele",
    "\xE9vier",
    "evier",
    "fregadero",
    "lavello",
    "pia",
    "gootsteen",
    "spoelbak",
    "zlew",
    "zlewozmywak",
    "wastafel",
    "\u043C\u043E\u0439\u043A\u0430",
    "\u6C34\u69FD",
    "\u30B7\u30F3\u30AF",
    "\uC2F1\uD06C",
    "\u0E0B\u0E34\u0E07\u0E04\u0E4C"
  ],
  hob: [
    "hob",
    "cooktop",
    "stove",
    "range",
    "cooker",
    "b\u1EBFp t\u1EEB",
    "bep tu",
    "b\u1EBFp ga",
    "bep ga",
    "b\u1EBFp \u0111i\u1EC7n",
    "bep dien",
    "*kochfeld",
    "*herd",
    "plaque de cuisson",
    "cuisini\xE8re",
    "cuisiniere",
    "placa de cocina",
    "vitrocer\xE1mica",
    "piano cottura",
    "fog\xE3o",
    "fogao",
    "kookplaat",
    "fornuis",
    "kuchenka",
    "p\u0142yta indukcyjna",
    "p\u0142yta grzewcza",
    "kompor",
    "\u043F\u043B\u0438\u0442\u0430",
    "\u7076",
    "\u7535\u78C1\u7089",
    "\u30B3\u30F3\u30ED",
    "\uCFE1\uD0D1",
    "\uAC00\uC2A4\uB808\uC778\uC9C0",
    "\uC778\uB355\uC158",
    "\u0E40\u0E15\u0E32"
  ],
  fridge: [
    "fridge",
    "refrigerator",
    "t\u1EE7 l\u1EA1nh",
    "tu lanh",
    "*k\xFChlschrank",
    "*kuehlschrank",
    "r\xE9frig\xE9rateur",
    "refrigerateur",
    "frigo",
    "nevera",
    "frigor\xEDfico",
    "frigorifero",
    "geladeira",
    "koelkast",
    "lod\xF3wka",
    "kulkas",
    "\u0445\u043E\u043B\u043E\u0434\u0438\u043B\u044C\u043D\u0438\u043A",
    "\u51B0\u7BB1",
    "\u51B7\u8535\u5EAB",
    "\uB0C9\uC7A5\uACE0",
    "\u0E15\u0E39\u0E49\u0E40\u0E22\u0E47\u0E19"
  ]
};
var KITCHEN_NOT = {
  hob: [
    "hood",
    "extractor",
    "h\xFAt m\xF9i",
    "hut mui",
    "*haube",
    "dunstabzug",
    "hotte",
    "cappa",
    "campana",
    "afzuigkap",
    "okap",
    "exaustor",
    "coifa",
    "\u0432\u044B\u0442\u044F\u0436\u043A\u0430",
    "\u6CB9\u70DF\u673A",
    "\u30EC\u30F3\u30B8\u30D5\u30FC\u30C9",
    "\uD6C4\uB4DC"
  ]
};
var SUBSTR_SCRIPTS = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\p{Script=Thai}]/u;
var tokens = (s) => s.split(/[^\p{L}\p{M}]+/u).filter(Boolean);
var fold2 = (s) => String(s == null ? "" : s).normalize("NFC").toLowerCase();
function nameHas(name, words2) {
  const s = fold2(name);
  const ts = tokens(s);
  return (words2 || []).some((w0) => {
    let w = fold2(w0).trim();
    const compound = w.startsWith("*");
    if (compound) w = w.slice(1).trim();
    if (!w) return false;
    if (SUBSTR_SCRIPTS.test(w)) return s.includes(w);
    const wt = tokens(w);
    if (!wt.length) return false;
    if (compound && wt.length === 1) return ts.some((t) => t.endsWith(wt[0]));
    for (let i = 0; i + wt.length <= ts.length; i++) if (wt.every((x, k) => ts[i + k] === x)) return true;
    return false;
  });
}
var tagWords = (t) => String(t || "").replace(/^\s*[A-Za-z]{2}-\d+\s*/, "");
function kitchenIssues(items, words2, range, legRange) {
  const out = [];
  const notes = [];
  const byRoom = new Map();
  for (const o of items || []) if (o.room) byRoom.set(o.room, [...byRoom.get(o.room) || [], o]);
  for (const [room, list] of byRoom) {
    const used = new Set();
    const pick2 = (k, prefer) => {
      const ok = (txt) => nameHas(txt, words2[k]) && !nameHas(txt, KITCHEN_NOT[k]);
      let cands = list.filter((x) => !used.has(x.id) && ok(`${x.name} ${x.def}`));
      if (!cands.length) cands = list.filter((x) => !used.has(x.id) && ok(tagWords(x.tag)));
      const o = cands.find((x) => x.code === prefer) || cands[0];
      if (o) used.add(o.id);
      return o;
    };
    const sink = pick2("sink", "SN");
    const hob = pick2("hob", "EQ");
    const fridge = pick2("fridge", "EQ");
    if (!sink || !hob || !fridge) {
      const missing = [["sink", sink], ["hob", hob], ["fridge", fridge]].filter(([, o]) => !o).map(([k]) => k);
      if (hob || missing.length === 1) {
        notes.push(`Kitchen work triangle not checked in ${room}: no ${missing.join(" or ")} found by name or tag (name it, or add your word with kitchen_words).`);
      }
      continue;
    }
    const d = (a, b) => Math.round(Math.hypot(a.x_mm - b.x_mm, a.y_mm - b.y_mm));
    const legs = [d(sink, hob), d(hob, fridge), d(fridge, sink)];
    const sum = legs[0] + legs[1] + legs[2];
    if (sum >= range[0] && sum <= range[1] && legs.every((l) => l >= legRange[0] && l <= legRange[1])) continue;
    out.push({
      check: "kitchen_triangle",
      severity: "info",
      room,
      value_mm: sum,
      limit_mm: range,
      leg_mm: legRange,
      legs_mm: legs,
      objects: [sink, hob, fridge].map((o) => ({ id: o.id, name: o.name, tag: o.tag }))
    });
  }
  return { issues: out, notes };
}
var DESIGN_TEXT = {
  ceiling_height: (i) => `Room ${i.room}: clear ceiling height ${i.value_mm} mm (main ceiling), below ${i.limit_mm} mm.`,
  ceiling_height_local: (i) => `Room ${i.room}: only ${i.value_mm} mm under ${who(i, 0)} (a bulkhead or lowered part), below ${i.limit_mm} mm.`,
  door_width: (i) => `${who(i, 0)}: overall door width ${i.value_mm} mm, below ${i.limit_mm} mm.`,
  door_height: (i) => `${who(i, 0)}: overall door height ${i.value_mm} mm, below ${i.limit_mm} mm.`,
  clash: (i) => `${who(i, 0)} and ${who(i, 1)} overlap by ${i.value_mm} mm${i.severity === "info" ? " (two pieces of furniture: may be intended, e.g. a chair under a table)" : ""}.`,
  passage: (i) => `Only ${i.value_mm} mm between ${who(i, 0)} and ${who(i, 1)} (passage below ${i.limit_mm} mm).`,
  door_clearance: (i) => `${who(i, 1)} stands in the swing zone of ${who(i, 0)}` + (i.severity === "warning" ? ": both sides of the door are blocked." : ": check the side the door opens to."),
  kitchen_triangle: (i) => `Kitchen work triangle${i.room ? ` in ${i.room}` : ""}: ${i.value_mm} mm (sink-hob ${i.legs_mm[0]}, hob-fridge ${i.legs_mm[1]}, fridge-sink ${i.legs_mm[2]}); guideline: total ${i.limit_mm[0]}-${i.limit_mm[1]} mm, each leg ${i.leg_mm[0]}-${i.leg_mm[1]} mm.`
};
function who(i, k) {
  const o = (i.objects || [])[k];
  return o ? `${o.name} (${o.tag}, id ${o.id})` : "?";
}
