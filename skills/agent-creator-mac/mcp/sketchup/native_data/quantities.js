// Adapted from SketchUp MCP 1.10.0, Copyright (c) 2026 Khuong Doan. MIT, see ../assets/LICENSE.
// src/boqcompare.mjs
function parseCsv(text2) {
  const s = String(text2).replace(/^\ufeff/, "");
  const first = s.slice(0, s.search(/\r|\n|$/));
  const sep = [";", ",", "	"].map((c) => [c, first.split(c).length]).sort((a, b) => b[1] - a[1])[0][0];
  const rows = [];
  let row = [], cell = "", quoted = false;
  for (let i = 0; i < s.length; i++) {
    const ch = s[i];
    if (quoted) {
      if (ch === '"') {
        if (s[i + 1] === '"') {
          cell += '"';
          i++;
        } else quoted = false;
      } else cell += ch;
    } else if (ch === '"' && cell === "") quoted = true;
    else if (ch === sep) {
      row.push(cell);
      cell = "";
    } else if (ch === "\n" || ch === "\r") {
      if (ch === "\r" && s[i + 1] === "\n") i++;
      row.push(cell);
      rows.push(row);
      row = [];
      cell = "";
    } else cell += ch;
  }
  if (cell !== "" || row.length) {
    row.push(cell);
    rows.push(row);
  }
  return { sep, rows };
}
var norm = (s) => String(s ?? "").normalize("NFC").trim().replace(/\s+/g, " ").toLowerCase();
var digitsOf = (cell) => String(cell ?? "").trim().replace(/[\s\u00a0\u202f]/g, "");
function decimalSign(cells, sep, lang) {
  const seen = { ",": 0, ".": 0 };
  for (const c of cells) {
    const s = digitsOf(c).replace(/^[-+]/, "");
    if (!/^\d[\d.,]*$/.test(s)) continue;
    for (const [dec, tho] of [[",", "."], [".", ","]]) {
      const at = s.lastIndexOf(dec);
      if (at < 0 || s.indexOf(dec) !== at || s.lastIndexOf(tho) > at) continue;
      const whole = s.slice(0, at);
      if (s.includes(tho) || s.length - at - 1 !== 3 || /^0+$/.test(whole) || whole.length > 3) seen[dec]++;
    }
  }
  if (!!seen[","] !== !!seen["."]) return seen[","] ? "," : ".";
  return sep === ";" ? "," : sep === "," ? "." : lang === "vi" ? "," : ".";
}
function number(cell, dec) {
  const s = digitsOf(cell);
  if (!s) return null;
  const tho = dec === "," ? "." : ",";
  if (s.includes(tho) && !new RegExp(`^[-+]?\\d{1,3}(\\${tho}\\d{3})+(\\${dec}\\d*)?$`).test(s)) return NaN;
  const t = s.split(tho).join("").replace(dec, ".");
  return /^[-+]?\d*\.?\d+(e[-+]?\d+)?$|^[-+]?\d+\.$/i.test(t) ? Number(t) : NaN;
}
var UNITS = { m2: "m2", "m\xB2": "m2", sqm: "m2", m3: "m3", "m\xB3": "m3", cbm: "m3" };
function readBoq(text2, texts) {
  const { sep, rows } = parseCsv(text2);
  const head = (rows[0] ?? []).map(norm);
  let L = null, lang = null;
  for (const [k, t] of Object.entries(texts)) if (head[0] === norm(t.head[0]) && head[1] === norm(t.head[1])) {
    L = t;
    lang = k;
  }
  if (!L) throw new Error('this file does not start with the header of a takeoff table ("Code, Tag, Category..." or "M\xE3, Tag, H\u1EA1ng m\u1EE5c...")');
  const col = (t) => head.indexOf(norm(t));
  const split = head[3] === norm(L.head[4]) && head[4] === norm(L.total);
  const total = split ? 4 : head[3] === norm(L.head[3]) ? -1 : col(L.total);
  const quantity = total >= 0 ? total : col(L.head[3]), unit = split ? 3 : col(L.head[4]);
  if (quantity < 0 || unit < 0) throw new Error("the columns of the quantity and its unit are missing");
  let measured = head.lastIndexOf(norm(L.head[5]));
  for (let i = head.length - 2; i > quantity; i--) if (head[i] === norm(L.head[5]) && head[i + 1] === norm(L.head[6])) {
    measured = i;
    break;
  }
  const own2 = L.compare.map(norm);
  const extra = own2.every((t, i) => head[quantity + 1 + i] === t) ? own2.length : 0;
  const plain2 = (v) => String(v ?? "").replace(/^'(?=[=+\-@])/, "").trim();
  const rooms = [];
  if (total >= 0) {
    for (let i = total + 1 + extra; i < (measured < 0 ? head.length : measured); i++) if (head[i]) rooms.push([i, plain2(rows[0][i])]);
  }
  const back = (map, v) => {
    for (const t of Object.values(texts)) for (const [k, name] of Object.entries(t[map])) if (norm(name) === norm(v)) return k;
    return null;
  };
  const none = Object.values(texts).map((l) => norm(l.no_room));
  const body = rows.slice(1).filter((r) => plain2(r[1]));
  const dec = decimalSign(body.flatMap((r) => [r[quantity], ...rooms.map(([i]) => r[i])]), sep, lang);
  const out = [], unreadable = [];
  for (const r of body) {
    const tag = plain2(r[1]);
    const read = (i, what) => {
      const v = number(r[i], dec);
      if (Number.isNaN(v)) unreadable.push(`${tag}${what}: "${plain2(r[i]).slice(0, 40)}"`);
      return v;
    };
    const q = read(quantity, "");
    if (q === 0 && measured >= 0 && !plain2(r[measured])) continue;
    const byRoom = {};
    for (const [i, name] of rooms) {
      const v = read(i, ` in ${name}`);
      if (v !== null) {
        const k = none.includes(norm(name)) ? "" : name;
        byRoom[k] = (byRoom[k] ?? 0) + v;
      }
    }
    out.push({
      code: plain2(r[0]) || null,
      tag,
      category: plain2(r[2]) || null,
      quantity: q,
      unit: back("unit", r[unit]) ?? UNITS[norm(r[unit])] ?? null,
      unit_text: plain2(r[unit]) || null,
      measured_as: measured >= 0 ? back("measure", r[measured]) : null,
      by_room: rooms.length ? byRoom : null
    });
  }
  return { rows: out, rooms: rooms.map(([, n]) => n), settings: readSettings(text2), unreadable };
}
function settingsMark(s) {
  return `[${Object.entries(s).filter(([k, v]) => ALWAYS.includes(k) || String(v) !== String(DEFAULTS3[k] ?? "")).map(([k, v]) => `${k}=${encodeURIComponent(v)}`).join(" ")}]`;
}
var ALWAYS = ["surfaces", "min_deduction_m2", "decimals"];
var DEFAULTS3 = { selection_only: "false", include_hidden: "false", thin_ratio: "0.5", max_thickness_mm: "600", measures: "" };
function readSettings(text2) {
  const m = String(text2).match(/\[(surfaces=[^\]\r\n]*)\]/);
  if (!m) return null;
  const out = { ...DEFAULTS3 };
  for (const p of m[1].split(" ")) {
    const i = p.indexOf("=");
    if (i > 0) {
      try {
        out[p.slice(0, i)] = decodeURIComponent(p.slice(i + 1));
      } catch {
        out[p.slice(0, i)] = p.slice(i + 1);
      }
    }
  }
  return out;
}
var settingsChanged = (then, now) => Object.entries(now).filter(([k, v]) => then[k] !== void 0 && String(then[k]) !== String(v)).map(([k]) => `${k}=${then[k] === "" ? "(none)" : then[k]}`);
var round2 = (v, d) => Math.round(v * 10 ** d + Math.sign(v) * 1e-9) / 10 ** d;
function compareBoq(before, after, { noRoom = "" } = {}) {
  const left = new Map(before.map((r, i) => [i, r]));
  const pairs = new Map();
  const take = (key) => {
    const count = (list) => {
      const m = new Map();
      for (const [i, r] of list) {
        const k = key(r);
        if (k) m.set(k, m.has(k) ? null : i);
      }
      return m;
    };
    const a = count([...left]), b = count(after.map((r, i) => [i, r]).filter(([i]) => !pairs.has(i)));
    for (const [k, i] of b) if (i !== null && a.get(k) !== null && a.get(k) !== void 0) {
      pairs.set(i, left.get(a.get(k)));
      left.delete(a.get(k));
    }
  };
  take((r) => String(r.tag).normalize("NFC").trim());
  take((r) => norm(r.tag));
  take((r) => /\d/.test(r.code ?? "") ? norm(r.code) : null);
  const digits = (r) => r.unit === "pcs" ? 0 : 3;
  const val = (v) => Number.isNaN(v) ? null : v;
  const summary = { increased: 0, decreased: 0, added: 0, removed: 0, unchanged: 0 };
  const changes = [];
  const rooms = (b, a, d) => {
    if (!b?.by_room && !a?.by_room) return void 0;
    if (b && !b.by_room || a && !a.by_room) return void 0;
    const all = (r) => Object.fromEntries(Object.entries(r?.by_room ?? {}).map(([k, v]) => [k === "" ? noRoom : k, v]));
    const x = all(b), y = all(a), out = {};
    for (const k of new Set([...Object.keys(x), ...Object.keys(y)])) {
      if (Number.isNaN(x[k])) continue;
      const diff = round2((y[k] ?? 0) - (x[k] ?? 0), d);
      if (diff) out[k] = { before: x[k] ?? 0, after: y[k] ?? 0, difference: diff };
    }
    return Object.keys(out).length ? out : void 0;
  };
  after.forEach((a, i) => {
    const b = pairs.get(i);
    const base = { code: a.code, tag: a.tag, category: a.category ?? void 0, unit: a.unit };
    if (!b) {
      summary.added++;
      changes.push({ ...base, status: "added", before: 0, after: a.quantity, difference: a.quantity, by_room: rooms(null, a, digits(a)) });
      return;
    }
    const was = norm(b.tag) !== norm(a.tag) ? b.tag : void 0;
    if (Number.isNaN(b.quantity)) {
      changes.push({ ...base, status: "unreadable", was_tag: was, before: null, after: a.quantity });
      summary.unreadable = (summary.unreadable ?? 0) + 1;
      return;
    }
    if (b.unit !== a.unit && (b.unit || !b.unit_text)) {
      changes.push({ ...base, status: "unit_changed", was_tag: was, before: b.quantity, before_unit: b.unit, after: a.quantity });
      summary.unit_changed = (summary.unit_changed ?? 0) + 1;
      return;
    }
    const diff = round2((a.quantity ?? 0) - (b.quantity ?? 0), digits(a));
    const moved = rooms(b, a, digits(a));
    if (!diff && !was && !moved) {
      summary.unchanged++;
      return;
    }
    const status = diff > 0 ? "increased" : diff < 0 ? "decreased" : was ? "renamed" : "moved";
    summary[status] = (summary[status] ?? 0) + 1;
    changes.push({ ...base, status, was_tag: was, before: b.quantity, after: a.quantity, difference: diff, percent: b.quantity ? round2(100 * diff / b.quantity, 1) : void 0, by_room: moved });
  });
  for (const b of left.values()) {
    summary.removed++;
    changes.push({ code: b.code, tag: b.tag, category: b.category ?? void 0, unit: b.unit, status: "removed", before: val(b.quantity), after: 0, difference: b.quantity === null || Number.isNaN(b.quantity) ? null : round2(-b.quantity, 3), percent: b.quantity ? -100 : void 0, by_room: rooms(b, null, digits(b)) });
  }
  return { summary, changes };
}

var MEASURES = ["plan_area", "wall_area", "sheet_area", "side_area", "length", "elevation_area", "count", "volume"];
var MEASURE_FIELD = {
  plan_area: "plan_area_m2",
  wall_area: "wall_area_m2",
  sheet_area: "sheet_area_m2",
  side_area: "side_area_m2",
  length: "length_m",
  elevation_area: "elevation_area_m2",
  count: "count",
  volume: "volume_m3"
};
var MEASURE_UNIT = {
  plan_area: "m2",
  wall_area: "m2",
  sheet_area: "m2",
  side_area: "m2",
  elevation_area: "m2",
  length: "m",
  count: "pcs",
  volume: "m3"
};
var AREA_MEASURES = new Set(["plan_area", "wall_area", "sheet_area", "side_area"]);
var CSV_TEXT = {
  en: {
    head: [
      "Code",
      "Tag",
      "Category",
      "Quantity",
      "Unit",
      "Measured as",
      "Workings",
      "Count",
      "Floor/ceiling area (m\xB2)",
      "Wall area, one side (m\xB2)",
      "Sheet area, one side (m\xB2)",
      "Vertical faces (m\xB2)",
      "Length (m)",
      "Width x height (m\xB2)",
      "Volume (m\xB3)",
      "Gross (m\xB2)",
      "Deducted (m\xB2)",
      "Openings",
      "Not deducted (m\xB2)",
      "Vertical parts / reveals (m\xB2)",
      "Items",
      "Warnings"
    ],
    unit: { m2: "m\xB2", m: "m", pcs: "pcs", m3: "m\xB3" },
    total: "Total",
    no_room: "(no room)",
    remark: "Note",
    compare: ["Previous", "Difference", "Change (%)"],
    removed: "No longer in the model.",
    added: "New in the model.",
    was: "Was: ",
    was_unit: "Unit before: ",
    unread: "The earlier quantity could not be read.",
    measure: {
      plan_area: "floor/ceiling area",
      wall_area: "wall area, one side",
      sheet_area: "one side",
      side_area: "vertical faces",
      length: "length",
      elevation_area: "width x height",
      count: "count",
      volume: "volume"
    },
    work: { gross: "gross", openings: "openings", kept: "small openings not deducted", vertical: "vertical parts", reveals: "returns and reveals" },
    software: (v) => `Quantities measured by software from the 3D model (SketchUp MCP ${v}): check them against the drawings.`
  },
  vi: {
    head: [
      "M\xE3",
      "Tag",
      "H\u1EA1ng m\u1EE5c",
      "Kh\u1ED1i l\u01B0\u1EE3ng",
      "\u0110\u01A1n v\u1ECB",
      "C\xE1ch \u0111o",
      "Di\u1EC5n gi\u1EA3i",
      "S\u1ED1 l\u01B0\u1EE3ng",
      "Di\u1EC7n t\xEDch s\xE0n/tr\u1EA7n (m\xB2)",
      "Di\u1EC7n t\xEDch t\u01B0\u1EDDng, m\u1ED9t m\u1EB7t (m\xB2)",
      "Di\u1EC7n t\xEDch t\u1EA5m, m\u1ED9t m\u1EB7t (m\xB2)",
      "T\u1ED5ng m\u1EB7t \u0111\u1EE9ng (m\xB2)",
      "Chi\u1EC1u d\xE0i (m)",
      "R\u1ED9ng x cao (m\xB2)",
      "Th\u1EC3 t\xEDch (m\xB3)",
      "T\u1ED5ng tr\u01B0\u1EDBc khi tr\u1EEB (m\xB2)",
      "\u0110\xE3 tr\u1EEB (m\xB2)",
      "S\u1ED1 \xF4 m\u1EDF",
      "Kh\xF4ng tr\u1EEB (m\xB2)",
      "M\u1EB7t \u0111\u1EE9ng / m\xE1 c\u1EEDa (m\xB2)",
      "Chi ti\u1EBFt",
      "C\u1EA3nh b\xE1o"
    ],
    unit: { m2: "m\xB2", m: "md", pcs: "c\xE1i", m3: "m\xB3" },
    total: "T\u1ED5ng",
    no_room: "(ch\u01B0a c\xF3 ph\xF2ng)",
    remark: "L\u01B0u \xFD",
    compare: ["L\u1EA7n tr\u01B0\u1EDBc", "Ch\xEAnh l\u1EC7ch", "Thay \u0111\u1ED5i (%)"],
    removed: "Kh\xF4ng c\xF2n trong m\xF4 h\xECnh.",
    added: "M\u1EDBi c\xF3 trong m\xF4 h\xECnh.",
    was: "Tr\u01B0\u1EDBc l\xE0: ",
    was_unit: "\u0110\u01A1n v\u1ECB l\u1EA7n tr\u01B0\u1EDBc: ",
    unread: "Kh\xF4ng \u0111\u1ECDc \u0111\u01B0\u1EE3c kh\u1ED1i l\u01B0\u1EE3ng l\u1EA7n tr\u01B0\u1EDBc.",
    measure: {
      plan_area: "di\u1EC7n t\xEDch s\xE0n/tr\u1EA7n",
      wall_area: "di\u1EC7n t\xEDch t\u01B0\u1EDDng m\u1ED9t m\u1EB7t",
      sheet_area: "di\u1EC7n t\xEDch m\u1ED9t m\u1EB7t",
      side_area: "t\u1ED5ng m\u1EB7t \u0111\u1EE9ng",
      length: "chi\u1EC1u d\xE0i",
      elevation_area: "r\u1ED9ng x cao",
      count: "\u0111\u1EBFm",
      volume: "th\u1EC3 t\xEDch"
    },
    work: { gross: "t\u1ED5ng", openings: "\xF4 m\u1EDF", kept: "\xF4 m\u1EDF nh\u1ECF kh\xF4ng tr\u1EEB", vertical: "m\u1EB7t \u0111\u1EE9ng", reveals: "m\xE1 c\u1EEDa, c\u1EA1nh quay" },
    software: (v) => `Kh\u1ED1i l\u01B0\u1EE3ng \u0111o b\u1EB1ng ph\u1EA7n m\u1EC1m t\u1EEB m\xF4 h\xECnh 3D (SketchUp MCP ${v}): c\u1EA7n \u0111\u1ED1i chi\u1EBFu v\u1EDBi b\u1EA3n v\u1EBD.`
  }
};
var round3 = (v, d) => typeof v === "number" && Number.isFinite(v) ? Math.round(v * 10 ** d) / 10 ** d : v;
var BOM = String.fromCharCode(65279);
var RULE_SETS = { vn: { min_deduction_m2: 0.25, decimals: 3 } };
function normalizeMeasures(measures, tagNames = []) {
  const byTag = new Map();
  const byCode = new Map();
  const names = new Set(tagNames.map((n) => String(n).normalize("NFC").trim()));
  for (const [k, v] of Object.entries(measures || {})) {
    const key = String(k).normalize("NFC").trim();
    if (!names.has(key) && /^[A-Za-z]{2,3}(?:[-_ ]?\d{1,3})?$/.test(key)) {
      const tc = tagCode2(key);
      byCode.set(tc.codeNN || tc.code, { key: k, v });
    } else {
      byTag.set(key, { key: k, v });
    }
  }
  return { byTag, byCode, used: new Set() };
}
function boqMeasure(tag, over) {
  const { code, codeNN } = tagCode2(tag);
  const hit = over.byTag.get(String(tag).normalize("NFC").trim()) || codeNN && over.byCode.get(codeNN) || code && over.byCode.get(code);
  if (hit) {
    over.used.add(hit.key);
    return hit.v;
  }
  return code && TAG_STANDARD[code] && TAG_STANDARD[code].measure || null;
}
function areaParts(t, measure, cat, o) {
  const f = (k) => typeof t[k] === "number" ? t[k] : 0;
  let main2;
  let extra = 0;
  let kind = null;
  let which = null;
  let notIncluded = 0;
  if (measure === "plan_area") {
    which = "plan";
    if (o.real && cat && cat.facing && typeof t.up_area_m2 === "number") {
      const up = cat.facing === "up";
      main2 = f(up ? "up_area_m2" : "down_area_m2");
      extra = f(up ? "rise_up_m2" : "rise_down_m2") + f("sides_low_m2") + (up ? 0 : f("sides_tall_m2")) + f("wall_area_m2");
      notIncluded = up ? f("sides_tall_m2") : 0;
      kind = "vertical";
    } else {
      main2 = f("plan_area_m2");
    }
  } else if (measure === "wall_area") {
    which = "wall";
    main2 = f("wall_area_m2");
    if (o.real && cat && cat.reveals && typeof t.reveal_m2 === "number") {
      extra = f("reveal_m2") + Math.max(0, f("sheet_area_m2") - f("wall_area_m2"));
      kind = "reveals";
    }
  } else if (measure === "sheet_area") {
    which = "sheet";
    main2 = f("sheet_area_m2");
  } else {
    main2 = f("side_area_m2");
  }
  const op = which && t.openings && t.openings[which] || { n: 0, area_m2: 0, small_n: 0, small_area_m2: 0 };
  const kept = o.minDed > 0 ? op.small_area_m2 : 0;
  return {
    main: main2,
    extra,
    kind,
    notIncluded,
    gross: main2 + op.area_m2,
    deducted: op.area_m2 - kept,
    openings: op.n,
    kept,
    keptN: o.minDed > 0 ? op.small_n : 0,
    quantity: main2 + kept + extra
  };
}
function rawQuantity(t, measure, cat, o) {
  if (!measure) return null;
  if (AREA_MEASURES.has(measure)) return areaParts(t, measure, cat, o).quantity;
  const v = t[MEASURE_FIELD[measure]];
  return typeof v === "number" ? v : null;
}
function roundSplit(parts, total, d) {
  const k = 10 ** d;
  const list = Object.entries(parts).map(([key, v]) => ({ key, v: v * k, n: Math.floor(v * k + 1e-9) }));
  let rest = Math.round(total * k) - list.reduce((s, e) => s + e.n, 0);
  for (const e of [...list].sort((a, b) => b.v - b.n - (a.v - a.n))) {
    if (rest <= 0) break;
    e.n += 1;
    rest -= 1;
  }
  return Object.fromEntries(list.map((e) => [e.key, e.n / k]));
}
function boqRow(t, overrides, lang, o) {
  const { code, codeNN } = tagCode2(t.tag);
  const cat = code ? TAG_STANDARD[code] : void 0;
  const measure = boqMeasure(t.tag, overrides);
  const D = o.decimals;
  const L = CSV_TEXT[lang];
  const list = (k) => Array.isArray(t[k]) ? t[k] : [];
  const parts = (a) => `${a.length}${a.length >= 10 ? "+" : ""} part(s): ` + a.map((p) => `${[p.name, p.id != null ? `(id ${p.id})` : ""].filter(Boolean).join(" ") || "?"} ${(p.size_mm || []).join(" x ")} mm${p.sides_m2 ? ` [sides ${p.sides_m2.join(" / ")} m\xB2]` : ""}`).join("; ");
  const ap2 = AREA_MEASURES.has(measure) ? areaParts(t, measure, cat, o) : null;
  const warnings = [];
  if (!measure) {
    warnings.push(`No unit: the tag name does not start with a known code (e.g. "FL-01 ..."). Rename the tag, or pass measures {"${t.tag}": "plan_area" | "wall_area" | "length" | "count" | ...}.`);
  }
  if ((measure === "wall_area" || measure === "sheet_area") && list("not_thin").length) {
    warnings.push(`Not thin, so NOT included: ${parts(list("not_thin"))}. Model each wall/partition/cladding as a thin group per straight wall run; side_area_m2 (all vertical faces) is given for reference.`);
  }
  if ((measure === "wall_area" || measure === "sheet_area") && list("wrapped").length) {
    warnings.push(`Measured as a wrapped surface, every upright face once (a casing round a column, walls of a corner drawn as one skin): ${parts(list("wrapped"))}.`);
  }
  if (measure === "wall_area" && list("not_upright").length) {
    warnings.push(ap2 && ap2.kind === "reveals" ? `Thin pieces lying flat (the head or sill of an opening, a wall cap?) are included with the returns and reveals: ${parts(list("not_upright"))}.` : `Thin but lying flat (not a wall), so NOT included: ${parts(list("not_upright"))}.`);
  }
  if ((measure === "wall_area" || measure === "sheet_area") && list("not_straight").length) {
    warnings.push(`Curved or segmented solid, measured approximately as half of its vertical faces: ${parts(list("not_straight"))}. Split it into straight runs for an exact figure.`);
  }
  if (AREA_MEASURES.has(measure) && measure !== "side_area" && list("uneven_sides").length) {
    warnings.push(`The two sides differ (an opening cut in one side only, or a pilaster/niche on one side?), the smaller side was used: ${parts(list("uneven_sides"))}.`);
  }
  if (measure === "plan_area" && ap2 && !ap2.quantity && t.count) {
    warnings.push("No horizontal or sloped faces found: check that these objects are floors/ceilings.");
  }
  if (measure && measure !== "count" && t.overlap_n) {
    warnings.push(`${t.overlap_n} piece(s) lie exactly on another piece of the same category, so they are counted twice (a finish drawn over another one?): ${list("overlaps").map((p) => `${p.name || "?"}${p.id != null ? ` (id ${p.id})` : ""} on ${p.on && p.on.name || "?"}${p.on && p.on.id != null ? ` (id ${p.on.id})` : ""}`).join("; ")}.`);
  }
  if (measure === "wall_area" && t.uncut_n) {
    warnings.push(`${t.uncut_n} door(s)/window(s) stand in a wall that is not cut there, so their opening is NOT deducted: ${list("uncut").map((p) => `${p.name || "?"} (${p.tag}${p.id != null ? `, id ${p.id}` : ""}) in ${p.wall && p.wall.name || "?"}${p.wall && p.wall.id != null ? ` (id ${p.wall.id})` : ""}`).join("; ")}. Cut the opening in the wall finish.`);
  }
  if (ap2 && ap2.notIncluded > 5e-3) {
    warnings.push(`${round3(ap2.notIncluded, D)} m\xB2 of exposed vertical sides taller than 400 mm (the flank of a stair or a platform?) are NOT included: tag them as their own finish if they are finished.`);
  }
  const nested = Object.entries(t.nested_components || {});
  if (AREA_MEASURES.has(measure) && nested.length) {
    const openings = nested.filter(([n]) => n.startsWith("(opening) "));
    const others = nested.filter(([n]) => !n.startsWith("(opening) "));
    if (others.length) {
      warnings.push(`Contains components without a tag of their own, measured as part of this line: ${others.map(([n, c]) => `${n} x${c}`).join(", ")}. Tag them (e.g. DR-01, FN-01) if they are separate items.`);
    }
    if (openings.length) {
      warnings.push(`Untagged doors/windows inside (not measured here, tag them DR/WN to count them): ${openings.map(([n, c]) => `${n.slice(10)} x${c}`).join(", ")}.`);
    }
  }
  if (measure === "volume" && t.not_solid) warnings.push(`${t.not_solid} object(s) are not solid: their volume is missing.`);
  if (measure === "count" && !t.count && t.loose_faces) {
    warnings.push("Only loose faces carry this tag: make each item a group or component so it can be counted.");
  }
  const raw = rawQuantity(t, measure, cat, o);
  const row = {
    code: codeNN || code || null,
    tag: t.tag,
    category: cat ? cat[lang] : null,
    quantity: raw == null ? null : measure === "count" ? raw : round3(raw, measure === "volume" ? Math.max(3, D) : D),
    unit: measure ? MEASURE_UNIT[measure] : null,
    measured_as: measure
  };
  if (ap2) {
    const n = (v) => round3(v, D);
    row.main_m2 = n(ap2.main);
    if (ap2.kind) row[ap2.kind === "vertical" ? "vertical_m2" : "reveals_m2"] = n(ap2.extra);
    row.gross_m2 = n(ap2.gross);
    row.deducted_m2 = n(ap2.deducted);
    row.openings = ap2.openings;
    if (ap2.keptN) {
      row.not_deducted_m2 = n(ap2.kept);
      row.not_deducted = ap2.keptN;
    }
    const w = [];
    if (ap2.openings) w.push(`${L.work.gross} ${n(ap2.gross)} - ${L.work.openings} ${n(ap2.gross - ap2.main)} (${ap2.openings}) = ${n(ap2.main)}`);
    else w.push(String(n(ap2.main)));
    if (ap2.keptN) w.push(`+ ${L.work.kept} ${n(ap2.kept)} (${ap2.keptN})`);
    if (ap2.kind && ap2.extra > 0) w.push(`+ ${L.work[ap2.kind]} ${n(ap2.extra)}`);
    row.workings = w.join(" ");
  }
  Object.assign(row, {
    count: t.count,
    items: t.items,
    plan_area_m2: round3(t.plan_area_m2, D),
    wall_area_m2: round3(t.wall_area_m2, D),
    sheet_area_m2: round3(t.sheet_area_m2, D),
    side_area_m2: round3(t.side_area_m2, D),
    length_m: round3(t.length_m, D),
    elevation_area_m2: round3(t.elevation_area_m2, D),
    volume_m3: round3(t.volume_m3, Math.max(3, D)),
    ...Array.isArray(t.pieces) && t.pieces.length ? { pieces: t.pieces } : {},
    ...warnings.length ? { warnings } : {}
  });
  return row;
}
function boqCsv(rows, lang, format, rooms, footer, remarks = [], compared = null) {
  const L = CSV_TEXT[lang];
  const sep = format === "semicolon" ? ";" : ",";
  const dc = (v) => format === "semicolon" ? String(v).replace(/(\d)\.(\d)/g, "$1,$2") : String(v);
  const num = (v) => v == null ? "" : dc(v);
  const cell = (v) => {
    let s = v == null ? "" : String(v);
    if (/^[=+\-@\t\r]/.test(s)) s = `'${s}`;
    return /["\r\n;,]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  const unit = (r) => cell(r.unit ? L.unit[r.unit] : "");
  const H = L.head;
  const lines = [];
  const change = new Map((compared ? compared.changes : []).filter((c) => c.status !== "removed").map((c) => [c.tag, c]));
  const diff = (r) => {
    if (!compared) return [];
    const c = r.gone ?? change.get(r.tag);
    if (!c) return [num(r.quantity), "0", "0"];
    return [c.status === "added" ? "" : num(c.before), num(c.difference), num(c.percent)];
  };
  const said = (r) => {
    const c = compared && !r.gone ? change.get(r.tag) : null;
    return [
      ...r.warnings || [],
      ...r.gone ? [L.removed] : [],
      ...c && c.status === "added" ? [L.added] : [],
      ...c && c.was_tag ? [`${L.was}${c.was_tag}.`] : [],
      ...c && c.status === "unit_changed" ? [`${L.was_unit}${c.before_unit ? L.unit[c.before_unit] : "-"}.`] : [],
      ...c && c.status === "unreadable" ? [L.unread] : []
    ].join(" ");
  };
  const plus = compared ? L.compare : [];
  const all = compared ? [...rows, ...compared.changes.filter((c) => c.status === "removed").map((c) => ({ code: c.code, tag: c.tag, category: c.category, unit: c.unit, quantity: 0, gone: c }))] : rows;
  if (rooms) {
    lines.push([H[0], H[1], H[2], H[4], L.total, ...plus, ...rooms.map((rm) => rm || L.no_room), H[5], H[6], H[H.length - 1]].map(cell).join(sep));
    for (const r of all) {
      lines.push([
        cell(r.code),
        cell(r.tag),
        cell(r.category),
        unit(r),
        num(r.quantity),
        ...diff(r),
        ...rooms.map((rm) => num(r.by_room ? r.by_room[rm || L.no_room] : null)),
        cell(r.measured_as ? L.measure[r.measured_as] : ""),
        cell(dc(r.workings || "")),
        cell(said(r))
      ].join(sep));
    }
  } else {
    lines.push([...H.slice(0, 5), ...plus, ...H.slice(5)].map(cell).join(sep));
    for (const r of all) {
      lines.push([
        cell(r.code),
        cell(r.tag),
        cell(r.category),
        num(r.quantity),
        unit(r),
        ...diff(r),
        cell(r.measured_as ? L.measure[r.measured_as] : ""),
        cell(dc(r.workings || "")),
        num(r.count),
        num(r.plan_area_m2),
        num(r.wall_area_m2),
        num(r.sheet_area_m2),
        num(r.side_area_m2),
        num(r.length_m),
        num(r.elevation_area_m2),
        num(r.volume_m3),
        num(r.gross_m2),
        num(r.deducted_m2),
        num(r.openings),
        num(r.not_deducted_m2),
        num(r.vertical_m2 ?? r.reveals_m2),
        cell(Object.entries(r.items || {}).map(([n, c]) => `${n} x${c}`).join("; ")),
        cell(said(r))
      ].join(sep));
    }
  }
  const wide = (s) => [cell(s), ...Array((rooms ? rooms.length + 8 : H.length) + plus.length - 1).fill("")].join(sep);
  for (const s of remarks) lines.push(wide(dc(`${L.remark}: ${s}`)));
  if (footer) lines.push(wide(footer));
  return BOM + lines.join("\r\n") + "\r\n";
}
