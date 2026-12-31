// Adapted from SketchUp MCP 1.10.0, Copyright (c) 2026 Khuong Doan. MIT, see ../assets/LICENSE.
async function interior_takeoff(args) {
  const {
    selection_only,
    include_hidden,
    by_room,
    measures,
    surfaces,
    rules,
    detail,
    thin_ratio,
    max_thickness_mm,
    language,
    csv_path,
    csv_format,
    overwrite
  } = args;
  const rule = rules ? RULE_SETS[rules] : {};
  const o = {
    real: surfaces === "real",
    minDed: args.min_deduction_m2 ?? rule.min_deduction_m2 ?? 0,
    decimals: args.decimals ?? rule.decimals ?? 2
  };
  const D = o.decimals;
  const csvFile = csv_path ? csv_path : null;
  const earlier = args.compare_with ? {path: args.compare_with, ...readBoq(previousCSV, CSV_TEXT)} : null;
  const areaOverride = Object.values(measures || {}).some((m) => AREA_MEASURES.has(m) || m === "length");
  const r = await call("measure_tags", {
    selection_only,
    include_hidden,
    by_room: true,
    thin_ratio,
    max_thickness_mm,
    exclude_codes: EXCLUDED_CODES,
    min_deduction_m2: o.minDed,
    detail,
    opening_codes: ["DR", "WN"],
    real_codes: areaOverride ? void 0 : Object.entries(TAG_STANDARD).filter(([, c]) => AREA_MEASURES.has(c.measure) || c.measure === "length").map(([k]) => k)
  }) || {};
  const tags = (Array.isArray(r.tags) ? r.tags : []).filter((t) => t.tag !== "Untagged");
  const over = normalizeMeasures(measures, tags.map((t) => t.tag));
  const L = CSV_TEXT[language];
  const rows = tags.map((t) => boqRow(t, over, language, o));
  const byTag = new Map(rows.map((row) => [row.tag, row]));
  const catOf = (tag) => {
    const c = tagCode2(tag).code;
    return c ? TAG_STANDARD[c] : void 0;
  };
  const roomRows = Array.isArray(r.rooms) ? r.rooms.filter((t) => t.tag !== "Untagged") : null;
  let rooms;
  if (by_room) {
    if (!roomRows) {
      throw new SketchUpError("The bridge in SketchUp does not split quantities by room (it is older than this MCP server): run install_sketchup_bridge, then fully quit and reopen SketchUp.");
    }
    const seen = new Set();
    const raw = new Map();
    for (const t of roomRows) {
      const row = byTag.get(t.tag);
      if (!row || !row.measured_as) continue;
      seen.add(t.room || "");
      const v = rawQuantity(t, row.measured_as, catOf(t.tag), o);
      if (typeof v !== "number") continue;
      const m = raw.get(row) || raw.set(row, {}).get(row);
      const room = t.room || L.no_room;
      m[room] = (m[room] || 0) + v;
    }
    for (const [row, m] of raw) {
      row.by_room = row.measured_as === "count" ? m : roundSplit(m, row.quantity, row.measured_as === "volume" ? Math.max(3, D) : D);
    }
    rooms = [...seen].sort((a, b) => a === "" ? 1 : b === "" ? -1 : a.localeCompare(b, void 0, { numeric: true, sensitivity: "base" }));
  }
  const totals = {};
  for (const row of rows) {
    const code = tagCode2(row.tag).code;
    if (!code || !TAG_STANDARD[code] || row.quantity == null) continue;
    const tot = totals[code] || (totals[code] = { category: TAG_STANDARD[code][language], quantity: 0, unit: row.unit, lines: 0 });
    tot.lines += 1;
    if (tot.unit === row.unit) tot.quantity = round3(tot.quantity + row.quantity, 3);
    else tot.unit = "mixed";
  }
  for (const t of Object.values(totals)) if (t.unit === "mixed") delete t.quantity;
  const checks = [];
  if (roomRows && !r.selection_only) {
    const sum = {};
    for (const t of roomRows) {
      const row = byTag.get(t.tag);
      const code = tagCode2(t.tag).code;
      if (!row || !row.measured_as || !t.room) continue;
      const s = sum[t.room] || (sum[t.room] = { fl: 0, cl: 0, wall: 0, reveal: 0, sk: 0 });
      if (AREA_MEASURES.has(row.measured_as)) {
        const ap2 = areaParts(t, row.measured_as, catOf(t.tag), o);
        if (code === "FL" && row.measured_as === "plan_area") s.fl += ap2.main;
        if (code === "CL" && row.measured_as === "plan_area") s.cl += ap2.main;
        if (code === "WL" && row.measured_as === "wall_area") {
          s.wall += ap2.main;
          s.reveal += ap2.extra;
        }
      } else if (code === "SK" && row.measured_as === "length") {
        s.sk += t.length_m || 0;
      }
    }
    const differs = (a, b) => Math.abs(a - b) > Math.max(0.02, 0.01 * Math.max(a, b));
    for (const [room, s] of Object.entries(sum)) {
      if (s.fl > 0.5 && s.cl > 0.5 && Math.abs(s.fl - s.cl) > 0.03 * Math.max(s.fl, s.cl)) {
        checks.push(`${room}: floor ${round3(s.fl, D)} m\xB2, ceiling ${round3(s.cl, D)} m\xB2 - they usually match (a part missing, or drawn twice?).`);
      }
    }
    for (const rec of Array.isArray(r.room_records) ? r.room_records : []) {
      const s = sum[rec.room];
      if (!s) continue;
      const pairs = [
        ["floor finish", rec.floor_area_m2, s.fl, "m\xB2"],
        ["ceiling", rec.ceiling_area_m2, s.cl, "m\xB2"],
        ["wall finish", rec.wall_area_net_m2, s.wall, "m\xB2"],
        ["skirting", rec.skirting_m, s.sk, "m"],
        ...o.real ? [["reveals", rec.reveal_area_m2, s.reveal, "m\xB2"]] : []
      ];
      for (const [what, built, now, unit] of pairs) {
        if (typeof built !== "number" || !differs(built, now)) continue;
        checks.push(`${rec.room}: create_room built ${round3(built, D)} ${unit} of ${what}, the model now measures ${round3(now, D)} ${unit} (edited since, parts hidden, or other objects on these tags).`);
      }
    }
  }
  const warnings = [];
  const untagged = Array.isArray(r.untagged) ? r.untagged : [];
  if (untagged.length) {
    warnings.push(`Geometry in no tagged object, so it is in no BOQ line (${untagged.length}${untagged.length >= 50 ? "+" : ""} place(s)): ` + untagged.slice(0, 15).map((u) => `${u.name || "?"}${u.id ? ` (id ${u.id})` : ""}${u.room ? ` in ${u.room}` : ""}: ${u.faces} faces`).join("; ") + ". Put it in groups/components with a tag (set_tag), or ignore it if it is not part of the work.");
  }
  if (by_room && rooms && rooms.length === 1 && rooms[0] === "") {
    warnings.push(`No rooms found: put each room's objects in a named group without a tag (make_group), or name objects "<code> <room> - <location>".`);
  }
  const hiddenAll = Array.isArray(r.hidden) ? r.hidden : [];
  const hidden = hiddenAll.filter((h) => h.tag !== "Untagged");
  for (const h of hiddenAll.filter((x) => x.tag === "Untagged")) {
    warnings.push(`Hidden groups without a tag (a hidden room or level?), nothing inside them was measured: ${(h.names || []).map((x) => `${x.name} (id ${x.id})`).join(", ") || `${h.objects} group(s)`}. Pass include_hidden=true to include them.`);
  }
  if (hidden.length) {
    warnings.push(`Hidden, so NOT measured: ${hidden.map((h) => `${h.tag} (${h.objects} object(s)${h.hidden_tag ? ", tag or tag folder hidden" : ""})`).join("; ")}. Pass include_hidden=true to include them (e.g. a ceiling hidden only to look at the plan).`);
  }
  const unused = Object.keys(measures || {}).filter((k) => !over.used.has(k));
  if (unused.length) warnings.push(`measures key(s) matching no tag: ${unused.join(", ")} (use a full tag name, "LT-05" or "LT").`);
  if (r.exposure_tests_skipped) {
    warnings.push(`${r.exposure_tests_skipped} vertical side(s) were not tested for being exposed (too many in this model): they are not in the quantities.`);
  }
  for (const d of Array.isArray(r.duplicate_rooms) ? r.duplicate_rooms : []) {
    warnings.push(`${d.groups} room groups are named "${d.room}": their quantities are added together (give them different names to keep them apart).`);
  }
  for (const d of Array.isArray(r.split_rooms) ? r.split_rooms : []) {
    warnings.push(`${d.rooms.length} rooms in different places are named "${d.name}", kept apart as ${d.rooms.map((x) => `"${x.room}" (id ${x.id})`).join(", ")}: give each its own name.`);
  }
  const capped = Array.isArray(r.capped) ? r.capped : [];
  if (capped.includes("walls") || capped.includes("doors")) {
    warnings.push("Very large model: doors and windows standing in walls that are not cut were looked for in the first 5000 wall pieces and 2000 doors and windows only.");
  }
  if (capped.includes("pieces")) warnings.push("detail: only the first 300 pieces of a row are listed (the quantities include all of them).");
  const settings = {
    surfaces,
    min_deduction_m2: o.minDed,
    decimals: D,
    selection_only,
    include_hidden,
    thin_ratio,
    max_thickness_mm,
    measures: Object.entries(measures || {}).map(([k, v]) => `${k}:${v}`).sort().join(", ")
  };
  const software = `${L.software(VERSION)} ${settingsMark(settings)}`;
  let compared = null;
  if (earlier) {
    compared = compareBoq(earlier.rows, rows, { noRoom: L.no_room });
    const s = earlier.settings, differs = s ? settingsChanged(s, settings) : [];
    if (earlier.unreadable.length) warnings.push(`Not a number in the earlier file, so not compared (${earlier.unreadable.length}): ${earlier.unreadable.slice(0, 10).join("; ")}.`);
    if (differs.length) warnings.push(`The earlier takeoff was measured with ${differs.join(", ")}: part of the differences comes from that. Repeat this takeoff with the same settings.`);
    else if (!s) warnings.push("The earlier file does not say how it was measured (it is older than version 1.10): the differences are right only when the same rules and surfaces were used.");
    if (selection_only) warnings.push("Only the selection was measured: lines outside it show up as removed or decreased.");
    if (by_room && !earlier.rooms.length) warnings.push("The earlier file has no rooms (by_room): the differences are per line only.");
  }
  const out = {
    ...compared ? { compared_with: { path: earlier.path, lines: earlier.rows.length, ...compared } } : {},
    rows,
    totals,
    ...rooms ? { rooms: rooms.map((rm) => rm || L.no_room) } : {},
    ...warnings.length ? { warnings } : {},
    ...checks.length ? { checks } : {},
    ...r.exposure_tests_skipped ? { exposure_tests_skipped: r.exposure_tests_skipped } : {},
    ...untagged.length ? { untagged } : {},
    ...hiddenAll.length ? { hidden: hiddenAll } : {},
    excluded: r.excluded && Object.keys(r.excluded).length ? r.excluded : void 0,
    selection_only: r.selection_only === true,
    rules: { surfaces, min_deduction_m2: o.minDed, decimals: D, ...rules ? { set: rules } : {} },
    notes: [
      software,
      "Area rows: gross_m2 - deducted_m2 = main_m2 (+ the small openings that are not deducted), + vertical_m2 or reveals_m2 = quantity. With by_room the rooms are rounded so that they add up to the row. Openings are the holes in a piece and the notches cut into one of its edges; an opening that runs the whole height of a wall ends the piece and is not listed.",
      "Floors: main = surfaces looking up, vertical = risers, platform fronts up to 400 mm and upright boards on the tag. Ceilings: main = undersides, vertical = the drops of stepped ceilings, exposed fascias and upright boards. Wall finishes: main = one side of thin upright pieces, reveals = returns, niche sides, panels turned into openings, heads and sills. A vertical side between the upper and the lower side of a piece (the side of a box bulkhead, the front of a platform) counts as exposed when nothing lies within 50 mm in front of it and the space in front of it is over a floor (it looks into a room).",
      "plan_area_m2, wall_area_m2, sheet_area_m2, side_area_m2 (all vertical faces) are the measures of earlier versions, kept for reference. length: straight runs by their length, runs that turn by the length of their path, boards on a slope along the slope; a board and its cap count once. elevation_area: width x height of each object."
    ]
  };
  if (csvFile) {
    try {
      filesToWrite.csv = boqCsv(rows, language, csv_format, rooms, software, [...warnings, ...checks], compared);
      out.csv = { path: csvFile, rows: rows.length, format: csv_format, by_room: !!rooms };
    } catch (e) {
      out.csv = { path: csvFile, error: e.code === "EEXIST" ? "The file already exists: ask the user before replacing it (overwrite=true), or use another file name." : `${e.code || ""} ${e.message}`.trim() };
    }
  }
  return text(out);
}
async function check_model() {
  const r = await call("check_model", { keep_codes: Object.keys(TAG_STANDARD) }) || {};
  const issues = healthIssues(r);
  return text({
    summary: r.summary,
    issues,
    counts: { warning: issues.filter((i) => i.severity === "warning").length, info: issues.filter((i) => i.severity === "info").length }
  });
}

async function check_design({ checks, limits, kitchen_words, sliding_words, include_hidden }) {
  const lim = { ...DESIGN_LIMITS, ...Object.fromEntries(Object.entries(limits || {}).filter(([, v]) => v != null)) };
  const wanted = checks && checks.length ? checks : DESIGN_CHECKS;
  const r = await call("check_design", {
    checks: wanted,
    limits: lim,
    include_hidden,
    exclude_codes: EXCLUDED_CODES,
    sliding_words: [...SLIDING_WORDS, ...sliding_words || []].map(fold2),
    groups: { furniture: ["FN", "JN", "EQ", "SN"], walls: ["WL", "PA", "GL", "EX"], built_in: ["EQ", "SN"] }
  }) || {};
  const words2 = Object.fromEntries(Object.entries(KITCHEN_WORDS).map(([k, v]) => [k, [...v, ...kitchen_words && kitchen_words[k] || []]]));
  const kitchen = wanted.includes("kitchen") ? kitchenIssues(r.kitchen_items, words2, lim.kitchen_triangle_mm, lim.kitchen_leg_mm) : { issues: [], notes: [] };
  const all = [...Array.isArray(r.issues) ? r.issues : [], ...kitchen.issues];
  const issues = all.map((i) => ({ ...i, message: (DESIGN_TEXT[i.check] || ((x) => `${x.check}: ${x.value_mm} mm`))(i) }));
  const counts = {};
  for (const i of issues) counts[i.check] = (counts[i.check] || 0) + 1;
  const hidden = (Array.isArray(r.hidden) ? r.hidden : []).filter((h) => h.objects);
  const notChecked = [...Array.isArray(r.not_checked) ? r.not_checked : [], ...kitchen.notes];
  return text({
    issues,
    counts,
    objects_checked: r.objects_checked,
    rooms: r.rooms,
    limits: lim,
    ...notChecked.length ? { not_checked: notChecked } : {},
    ...hidden.length ? { hidden_not_checked: hidden } : {},
    ...Array.isArray(r.walls_not_checked) && r.walls_not_checked.length ? { walls_not_checked: r.walls_not_checked } : {},
    notes: ["Limits are reference values; set them to the project's rules (e.g. 900 mm for a comfortable or accessible passage). Objects are compared by their bounding boxes in their own axes, so results for round or L-shaped pieces are approximate." + (notChecked.length ? " not_checked lists checks that could not run: report them, no issue there does not mean compliant." : "") + (Array.isArray(r.walls_not_checked) && r.walls_not_checked.length ? ` walls_not_checked: wall groups thicker than ${lim.max_wall_thickness_mm} mm (several walls in one group) were not used for clashes and passages.` : "")]
  });
}

async function furnish_room(a) {
  const language = a.language || (looksVietnamese([a.name, ...Object.values(a.tags || {})]) ? "vi" : "en");
  let plan;
  try {
    plan = planRoom({ ...a, language });
  } catch (e) {
    throw new Error(e.message);
  }
  const { footprints, materials, material_colors: colors, ...shown } = plan;
  if (a.dry_run) {
    return text({
      dry_run: true,
      ...shown,
      materials,
      next: plan.items.length ? "Show this plan to the user; when they agree call furnish_room again with dry_run=false." : "Nothing could be placed."
    });
  }
  if (!plan.items.length) throw new Error(`Nothing could be placed: ${plan.warnings.join(" ")}`);
  const items = plan.items.map((it) => ({ ...it, tag_style: tagStyle(it.tag, language) }));
  const built = await call("furnish", { items, language, materials, material_colors: colors, room: plan.room_name });
  return text({
    ...shown,
    built: (built.items || []).map((b) => ({ id: b.id, name: b.name, tag: b.tag, bounds_mm: b.bounds_mm })),
    room_group: built.room && { id: built.room.id, name: built.room.name },
    next: 'Take a screenshot (view "top", then "iso") to check the layout, and run check_design.'
  });
}
var LOOK = { east: 0, north: 90, west: 180, south: 270 };
var meshCache = new Map();
var meshBytes = 0;
var MESH_CACHE_BYTES = 256 * 1024 * 1024;
var meshKey = (model, hidden, d) => `${model}|${hidden ? 1 : 0}|${d.ref}:${d.k}`;
function keepMesh(key, g) {
  const m = { p: Float64Array.from(g.p), t: Int32Array.from(g.t), f: Int32Array.from(g.f), e: Int32Array.from(g.e) };
  const bytes = m.p.byteLength + m.t.byteLength + m.f.byteLength + m.e.byteLength;
  if (bytes > MESH_CACHE_BYTES / 4 || meshCache.has(key)) return m;
  meshCache.set(key, { m, bytes });
  meshBytes += bytes;
  for (const [k, v] of meshCache) {
    if (meshBytes <= MESH_CACHE_BYTES) break;
    meshCache.delete(k);
    meshBytes -= v.bytes;
  }
  return m;
}
var cachedModel = null;
async function pieceSymbols(args) {
  const { dxf_path: dxf, json_path: json, overwrite, list_only: listOnly, entity_ids: ids, selection, include_hidden: hidden, preview, guess_names: guess, language, ...opts } = args;
  const elevation = opts.look !== void 0, above = !elevation && !!opts.ceiling;
  if (selection && ids && ids.length) throw new Error("Give entity_ids or selection=true, not both.");
  if (opts.items === "as_given" && !selection && !(ids && ids.length)) throw new Error('items "as_given" needs entity_ids or selection=true.');
  const part = selection || ids && ids.length;
  const all = !listOnly && !part && !opts.names?.length && !opts.tags?.length && !opts.within;
  const marks = all && cachedModel ? [...meshCache.keys()].filter((k) => k.startsWith(`${cachedModel}|${hidden ? 1 : 0}|`)).map((k) => k.slice(k.lastIndexOf("|") + 1)) : [];
  const whole = await call("plan_tree", { entity_ids: ids ?? void 0, selection, include_hidden: hidden, ...all ? { mesh: true, have: marks.length ? marks : void 0 } : {} });
  if (!whole || !Array.isArray(whole.defs)) throw new Error("The SketchUp bridge is older than this server: run install_sketchup_bridge and restart SketchUp.");
  cachedModel = String(whole.model ?? "");
  let tree = whole;
  const scopeNotes = [];
  if (part) {
    const scoped = scopeTree(whole, whole.scope ?? ids ?? []);
    if (!scoped.tree.roots.length) throw new Error(selection ? "No group or component is selected in SketchUp." : `No group or component with id ${(ids ?? []).join(", ")} in the model (ids change when the model is opened again).`);
    if (scoped.missing.length) scopeNotes.push(`not found, or not a group or component: id ${scoped.missing.join(", ")}`);
    tree = scoped.tree;
    tree.loose_faces = 0;
    tree.top = void 0;
  }
  if (opts.building && !part && whole.top === void 0) {
    scopeNotes.push(`The bridge in SketchUp is older than this server: ${whole.loose_faces ? `${whole.loose_faces} faces` : "what is"} drawn outside any group (often walls) is missing from the building. Run install_sketchup_bridge, restart SketchUp and call again.`);
  }
  const lang = language ?? (looksVietnamese([...whole.tags ?? [], ...tree.roots.map((r2) => r2.name)]) ? "vi" : "en");
  const options = { ...opts, include_hidden: hidden, guess, language: lang };
  const withImage = (result, image) => { previewImage = image; return result; };
  const fetchGeo = async (indexes) => {
    const out = {}, miss = [];
    for (const i of indexes) {
      const d = tree.defs[i];
      const hit = d.k && meshCache.get(meshKey(cachedModel, hidden, d));
      if (hit) out[i] = hit.m;
      else miss.push(i);
    }
    if (miss.length) {
      const r2 = await call("plan_geometry", { defs: miss.map((i) => tree.defs[i].ref), include_hidden: hidden });
      for (const i of miss) {
        const d = tree.defs[i], g = r2.geo[String(d.ref)];
        if (g && g.k !== void 0 && d.k !== void 0 && g.k !== d.k) throw new Error("The model was changed in SketchUp while it was being read: call the tool again.");
        out[i] = g && d.k ? keepMesh(meshKey(cachedModel, hidden, d), g) : g;
      }
    }
    return out;
  };
  if (listOnly) {
    const found = above ? await lookUp(tree, fetchGeo, options) : findItems(tree, options);
    const rows = found.items.map((i, n) => ({ no: n + 1, id: i.id, name: i.name || null, source_name: i.source_name || null, tag: i.tag, size: i.size, found_by: i.kind, path: i.path.filter(Boolean).join(" > ") || null }));
    const shot2 = preview && rows.length ? drawPreview({ boxes: found.items.map((i) => [i.box[0], i.box[1], i.box[3], i.box[4]]) }) : null;
    return withImage({
      model: tree.model,
      pieces: rows.length,
      items: rows.slice(0, 150),
      more: rows.length > 150 ? rows.length - 150 : void 0,
      skipped: found.skipped,
      holders: found.holders,
      faces_in_model: tree.faces,
      notes: scopeNotes.length ? scopeNotes : void 0
    }, shot2?.png);
  }
  const r = await planSymbols(tree, fetchGeo, options);
  r.symbols.forEach((s, i) => {
    s.no = i + 1;
  });
  const files = {};
  const full = {
    unit: "mm",
    model: tree.model,
    view: elevation ? { look: opts.look, origin: r.origin, x: "along the wall, to the right as you look at it", y: "height above the floor" } : void 0,
    cut_height: r.cut_height,
    how_to: elevation ? "CAD: one block per symbol (entities relative to base), one insert per instance in the order given (from the back to the front; at = [along the wall, height], rotation in degrees, scale [x, y])." : "CAD: one block per symbol (entities relative to base), one insert per instance (at, rotation in degrees, scale [x, y]: y = -1 is a mirrored piece).",
    symbols: r.symbols,
    instances: r.instances,
    hidden_pieces: r.hidden_pieces,
    building: r.building,
    ceiling: r.ceiling,
    unnamed: r.unnamed
  };
  if (json) {
    filesToWrite.json = JSON.stringify(full);
    files.json = json;
  }
  if (dxf) {
    filesToWrite.dxf = toDxf(r);
    files.dxf = dxf;
  }
  const points = r.symbols.reduce((s, x) => s + x.points, 0);
  const inline = points <= 2500 && r.symbols.length <= 80;
  const inFile = json || dxf ? "in the file" : "pass json_path or dxf_path to get them all";
  const byLayer = {};
  for (const i of r.instances) byLayer[i.layer] = (byLayer[i.layer] ?? 0) + 1;
  const notes = [...scopeNotes, ...r.notes];
  if (r.unnamed.some((u) => u.guess)) notes.push("The names of the pieces without a name are guesses: show them to the user, and pass corrections in labels.");
  if (!r.instances.length && above) notes.push("No light or other thing found on the ceiling: tag them LT-01..., name them, or pass their ids in entity_ids with items=as_given.");
  else if (!r.instances.length) notes.push("No piece found: try list_only=true, another depth or max_size, or name the pieces (names, tags, entity_ids).");
  if (!inline && !json && !dxf) notes.push("The symbols are too large to list here: pass dxf_path or json_path to get them.");
  const b = r.building;
  const shot = preview && (r.instances.length || b?.entities.length || r.ceiling?.entities.length) ? drawPreview(r, elevation ? { fill: opts.trim_hidden === false, ground: true } : {}) : null;
  return withImage({
    model: tree.model,
    pieces: r.instances.length,
    symbols_count: r.symbols.length,
    by_layer: byLayer,
    cut_height: r.cut_height ?? void 0,
    origin: r.origin,
    files: Object.keys(files).length ? files : void 0,
    symbols: r.symbols.slice(0, 80).map(({ entities, ...s }) => inline ? { ...s, entities } : s),
    symbols_more: r.symbols.length > 80 ? `${r.symbols.length - 80} more symbols (the ones with the fewest pieces): ${inFile}` : void 0,
    instances: r.instances.length <= 60 ? r.instances : void 0,
    hidden_pieces: r.hidden_pieces?.slice(0, 40),
    instances_note: r.instances.length > 60 ? `${r.instances.length} inserts: in the file${json || dxf ? "" : " (pass json_path or dxf_path)"}` : void 0,
    building: b ? { cut_at: b.cut_at, lines: b.lines, doors: b.openings.slice(0, 60), doors_more: b.openings.length > 60 ? b.openings.length - 60 : void 0, unread: b.unread } : void 0,
    ceiling: r.ceiling ? { lines: r.ceiling.entities.length, parts: r.ceiling.parts, levels: r.ceiling.levels.slice(0, 40).map(({ room, ...l }) => l), levels_more: r.ceiling.levels.length > 40 ? r.ceiling.levels.length - 40 : void 0 } : void 0,
    unnamed: r.unnamed.length ? r.unnamed.slice(0, 60) : void 0,
    unnamed_more: r.unnamed.length > 60 ? `${r.unnamed.length - 60} more without a name: ${inFile}` : void 0,
    skipped: r.skipped,
    holders: r.holders.length ? r.holders : void 0,
    notes: notes.length ? notes : void 0
  }, shot?.png);
}
