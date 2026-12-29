// Adapted from SketchUp MCP 1.10.0, Copyright (c) 2026 Khuong Doan. MIT, see ../assets/LICENSE.
// src/pieceguess.mjs
var PIECE_NAMES = {
  chair: { en: "CHAIR", vi: "GHE" },
  armchair: { en: "ARMCHAIR", vi: "GHE_BANH" },
  stool: { en: "STOOL", vi: "DON" },
  bar_stool: { en: "BAR_STOOL", vi: "GHE_BAR" },
  sofa: { en: "SOFA", vi: "SOFA" },
  bed: { en: "BED", vi: "GIUONG" },
  table: { en: "TABLE", vi: "BAN" },
  coffee_table: { en: "COFFEE_TABLE", vi: "BAN_TRA" },
  side_table: { en: "SIDE_TABLE", vi: "BAN_GOC" },
  bar_table: { en: "BAR_TABLE", vi: "BAN_BAR" },
  counter: { en: "COUNTER", vi: "QUAY" },
  cabinet: { en: "CABINET", vi: "TU" },
  tall_cabinet: { en: "TALL_CABINET", vi: "TU_CAO" },
  wall_cabinet: { en: "WALL_CABINET", vi: "TU_TREO" },
  shelf: { en: "SHELF", vi: "KE" },
  pedestal: { en: "PEDESTAL", vi: "HOC_TU" },
  workstation: { en: "WORKSTATION", vi: "BAN_LAM_VIEC" },
  table_top: { en: "TABLE_TOP", vi: "MAT_BAN" },
  desk_item: { en: "DESK_ITEM", vi: "DO_TREN_BAN" },
  panel: { en: "PANEL", vi: "TAM" },
  plant: { en: "PLANT", vi: "CAY" },
  rug: { en: "RUG", vi: "THAM" },
  lamp: { en: "LAMP", vi: "DEN" }
};
var WORDS = [
  ["lamp", ["table lamp", "desk lamp", "floor lamp"], ["\u0111\xE8n b\xE0n", "\u0111\xE8n c\xE2y", "\u0111\xE8n \u0111\u1EE9ng"], ["\u53F0\u706F", "\u843D\u5730\u706F"]],
  ["side_table", ["bedside table", "nightstand", "night stand"], [], ["\u5E8A\u5934\u67DC"]],
  ["cabinet", ["bedside cabinet"], ["t\u1EE7 \u0111\u1EA7u gi\u01B0\u1EDDng", "tab \u0111\u1EA7u gi\u01B0\u1EDDng", "t\xE1p \u0111\u1EA7u gi\u01B0\u1EDDng"], []],
  ["sofa", ["sofa bed", "sofa chair"], ["gh\u1EBF sofa", "gh\u1EBF s\xF4 pha", "gh\u1EBF x\xF4 pha"], ["\u6C99\u53D1\u5E8A"]],
  ["bar_table", ["bar table", "high table"], ["b\xE0n bar"], ["\u5427\u684C"]],
  ["bar_stool", ["bar stool", "barstool", "bar chair", "tabouret bar"], ["gh\u1EBF bar", "gh\u1EBF qu\u1EA7y"], ["\u5427\u6905"]],
  ["armchair", ["armchair", "lounge chair", "fauteuil"], ["gh\u1EBF b\xE0nh", "gh\u1EBF th\u01B0 gi\xE3n"], ["\u6276\u624B\u6905"]],
  ["chair", ["chair", "chairs", "seat", "silla", "chaise", "stuhl"], ["gh\u1EBF"], ["\u6905"]],
  ["sofa", ["sofa", "sofas", "couch", "settee", "loveseat"], [], ["\u6C99\u53D1"]],
  ["stool", ["stool", "stools", "pouf", "ottoman", "tabouret"], ["\u0111\xF4n"], ["\u51F3"]],
  ["coffee_table", ["coffee table", "cocktail table", "tea table"], ["b\xE0n tr\xE0", "b\xE0n sofa"], ["\u8336\u51E0"]],
  ["side_table", ["side table", "end table"], ["b\xE0n g\xF3c"], ["\u8FB9\u51E0"]],
  ["table", ["table", "tables", "desk", "desks", "workstation"], ["b\xE0n"], ["\u684C"]],
  ["bed", ["bed", "beds"], ["gi\u01B0\u1EDDng"], ["\u5E8A"]],
  ["tall_cabinet", ["wardrobe", "closet"], ["t\u1EE7 \xE1o", "t\u1EE7 qu\u1EA7n \xE1o"], ["\u8863\u67DC"]],
  ["shelf", ["shelf", "shelves", "bookcase", "bookshelf", "rack"], ["k\u1EC7"], ["\u4E66\u67B6", "\u67B6\u5B50"]],
  ["cabinet", ["cabinet", "cabinets", "cupboard", "credenza", "sideboard", "locker"], ["t\u1EE7"], ["\u67DC"]],
  ["counter", ["counter", "reception desk"], ["qu\u1EA7y"], ["\u5427\u53F0"]],
  ["plant", ["plant", "plants", "tree", "fern", "monstera", "ficus", "palm", "bamboo", "leaves"], ["c\xE2y", "ch\u1EADu c\xE2y"], ["\u690D\u7269", "\u7EFF\u690D", "\u6811"]],
  ["rug", ["rug", "carpet"], ["th\u1EA3m"], ["\u5730\u6BEF"]],
  ["lamp", ["lamp", "lamps", "floor lamp"], ["\u0111\xE8n"], ["\u706F"]]
];
var plain = (s) => ` ${String(s ?? "").normalize("NFD").replace(/[̀-ͯ]/g, "").replace(/đ/gi, "d").toLowerCase().replace(/([a-z])([0-9])/g, "$1 $2").replace(/[^a-z0-9]+/g, " ").trim()} `;
var accented = (s) => ` ${String(s ?? "").normalize("NFC").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim()} `;
function kindOfName(name) {
  if (!name) return null;
  const a = plain(name), b = accented(name);
  for (const [kind, latin, viet, han] of WORDS) {
    if (latin.some((w) => a.includes(` ${w} `)) || viet.some((w) => b.includes(` ${w} `)) || han.some((w) => b.includes(w))) return kind;
  }
  return null;
}
function shapeFeatures(mesh) {
  const { pts, tris, triFace } = mesh;
  let x0 = Infinity, y0 = Infinity, z0 = Infinity, x1 = -Infinity, y1 = -Infinity, z1 = -Infinity;
  for (const i of tris) {
    const x = pts[i * 3], y = pts[i * 3 + 1], z = pts[i * 3 + 2];
    if (x < x0) x0 = x;
    if (x > x1) x1 = x;
    if (y < y0) y0 = y;
    if (y > y1) y1 = y;
    if (z < z0) z0 = z;
    if (z > z1) z1 = z;
  }
  if (!tris.length || !(x1 > x0) || !(y1 > y0)) return null;
  const w = x1 - x0, d = y1 - y0, h = z1 - z0;
  const cell = Math.max(5, Math.max(w, d) / 72);
  const W = Math.max(1, Math.ceil(w / cell)), D = Math.max(1, Math.ceil(d / cell));
  const top = new Float32Array(W * D).fill(-1);
  let side = 0, area = 0, sloped = 0;
  const put = (x, y, z) => {
    const i = Math.min(W - 1, Math.max(0, Math.floor((x - x0) / cell))), j = Math.min(D - 1, Math.max(0, Math.floor((y - y0) / cell)));
    const k = j * W + i;
    if (z > top[k]) top[k] = z;
  };
  for (let q = 0; q < tris.length; q += 3) {
    const a = tris[q] * 3, b = tris[q + 1] * 3, c = tris[q + 2] * 3;
    const ux = pts[b] - pts[a], uy = pts[b + 1] - pts[a + 1], uz = pts[b + 2] - pts[a + 2], vx = pts[c] - pts[a], vy = pts[c + 1] - pts[a + 1], vz = pts[c + 2] - pts[a + 2];
    const nx = uy * vz - uz * vy, ny = uz * vx - ux * vz, nz = ux * vy - uy * vx, l = Math.hypot(nx, ny, nz);
    if (l < 1e-9) continue;
    const A = l / 2, cz = Math.abs(nz) / l;
    area += A;
    if (cz < 0.2) side += A;
    if (cz > 0.15 && cz < 0.95) sloped += A;
    if (cz < 0.05) continue;
    const n = Math.min(80, Math.max(1, Math.ceil(Math.max(Math.hypot(ux, uy), Math.hypot(vx, vy), Math.hypot(ux - vx, uy - vy)) / cell * 1.5)));
    for (let i = 0; i <= n; i++) for (let j = 0; j <= n - i; j++) {
      const s = i / n, t = j / n;
      put(pts[a] + s * ux + t * vx, pts[a + 1] + s * uy + t * vy, pts[a + 2] + s * uz + t * vz - z0);
    }
  }
  const zs = Array.from(top).filter((z) => z >= 0);
  const share = (lo, hi) => zs.length ? zs.filter((z) => z >= lo && z <= hi).length / zs.length : 0;
  const level = (lo, hi, band = 45) => {
    let best = 0, at = 0;
    for (let z = lo; z <= hi; z += 15) {
      const s = share(z - band, z + band);
      if (s > best + 1e-9) {
        best = s;
        at = z;
      }
    }
    return { share: best, at };
  };
  return { a: Math.max(w, d), b: Math.min(w, d), h, cover: zs.length / (W * D), share, level, side: side / (2 * (w + d) * Math.max(h, 1)), sloped: area ? sloped / area : 0, faces: triFace.length ? triFace[triFace.length - 1] + 1 : 0 };
}
function kindOfShape(f, lift = 0) {
  if (!f) return null;
  const { a, b, h } = f;
  const topShare = f.share(h - 45, h + 1);
  if (h <= 60 && lift >= 600 && lift <= 1150) return a >= 600 && b >= 350 && f.cover > 0.6 ? "table_top" : null;
  if (b <= 60 && h >= 250 && a >= 300) return "panel";
  if (lift > 300) {
    if (b <= 150 && a >= 400 && h >= 250) return "panel";
    if (lift >= 600 && lift <= 1150 && h <= 800 && a <= 1e3) return "desk_item";
    return lift >= 1150 && b >= 200 && b <= 500 && a >= 400 && h >= 250 && f.side >= 0.6 ? "wall_cabinet" : null;
  }
  if (h <= 45) return a >= 900 && b >= 600 && f.cover > 0.6 ? "rug" : null;
  if (f.side >= 0.8 && topShare >= 0.8 && a <= 700 && b >= 250 && b <= 500 && h >= 450 && h <= 760) return "pedestal";
  if (h >= 600 && h <= 1350) {
    const seat = f.level(330, 560, 60), above = f.share(seat.at + 150, h + 1);
    if (seat.share >= 0.3 && above >= 0.03 && above <= 0.62) {
      if (a <= 760) return "chair";
      if (a <= 1200 && b >= 550) return "armchair";
      if (b >= 1250 && a >= 1700 && seat.share >= 0.5) return "bed";
      if (a <= 3600 && b >= 600 && b <= 1250) return "sofa";
    }
    const high = f.level(580, 850, 60);
    if (a <= 620 && f.side < 0.62 && high.share >= 0.35 && (h - high.at < 60 || f.share(high.at + 120, h + 1) <= 0.5)) return h <= 650 ? "stool" : "bar_stool";
  }
  if (h >= 800 && h <= 1500 && a >= 1e3 && b >= 550 && f.level(690, 790, 40).share >= 0.35) return "workstation";
  if (a >= 1800 && a <= 2400 && b >= 800 && b <= 2200 && h >= 250 && h <= 700 && f.level(250, 700, 60).share >= 0.7) return "bed";
  if (f.sloped >= 0.55 && f.faces >= 200 && h >= 200 && a <= 3e3) return "plant";
  if (topShare >= 0.6 && f.side < 0.62) {
    if (a <= 560 && h >= 350 && h <= 520 && b >= 250) return "stool";
    if (h >= 220 && h <= 580) return a <= 650 ? "side_table" : "coffee_table";
    if (h > 580 && h <= 840) return "table";
    if (h > 840 && h <= 1200 && b >= 350) return "bar_table";
  }
  if (h >= 900 && b <= 130 && a >= 500) return "panel";
  if (h >= 1150 && a <= 700 && b <= 700 && f.side < 0.35) return "lamp";
  if (b >= 180 && b <= 1e3 && f.side >= 0.62) {
    if (h >= 1600 && a >= 350) return "tall_cabinet";
    if (h >= 820 && h <= 1250 && a >= 1800 && b >= 450) return "counter";
    if (h >= 350 && h < 1600 && a >= 300) return "cabinet";
  }
  if (h >= 1e3 && b >= 180 && b <= 650 && a >= 500) return "shelf";
  return null;
}
function guessPiece(names, mesh, lift) {
  for (const n of names) {
    if (n.share < 0.4) continue;
    const kind2 = kindOfName(n.name);
    if (kind2) return { kind: kind2, by: "name" };
  }
  const kind = kindOfShape(shapeFeatures(mesh), lift);
  return kind ? { kind, by: "shape" } : null;
}

// src/trimlines.mjs
function cutLine(points, closed, test, { step = 5, snap = null, least = 3 } = {}) {
  const n = points.length, last = closed ? n : n - 1;
  const out = [];
  let run = null, any = false;
  const end = () => {
    if (run && run.length > 1) out.push({ points: run, closed: false });
    run = null;
  };
  for (let i = 0; i < last; i++) {
    const a = points[i], b = points[(i + 1) % n];
    const dx = b[0] - a[0], dy = b[1] - a[1], len = Math.hypot(dx, dy);
    if (len < 1e-6) continue;
    const ux = dx / len, uy = dy / len;
    const at = (u) => [a[0] + u * dx, a[1] + u * dy];
    const hid = (u) => {
      const p = at(u);
      return test(p[0], p[1], ux, uy);
    };
    const m = Math.min(4e3, Math.max(1, Math.ceil(len / step)));
    let state = hid(0.5 / m), from = 0;
    const put = (u0, u1) => {
      if (!run) run = [at(u0)];
      run.push(at(u1));
    };
    for (let q = 1; q <= m; q++) {
      const next = q < m ? hid((q + 0.5) / m) : null;
      if (next === state) continue;
      let u = 1;
      if (next !== null) {
        let lo = (q - 0.5) / m, hi = (q + 0.5) / m;
        for (let k = 0; k < 12 && (hi - lo) * len > 0.05; k++) {
          const mid = (lo + hi) / 2;
          if (hid(mid) === state) lo = mid;
          else hi = mid;
        }
        u = (lo + hi) / 2;
        const exact = snap && snap(a, b, u, 1.5 * step / len);
        if (exact !== null && exact !== void 0 && exact > from && exact < 1) u = exact;
      }
      if (state) {
        any = true;
        end();
      } else put(from, u);
      if (next !== null && !state) end();
      from = u;
      state = next;
    }
  }
  if (!any) {
    end();
    return null;
  }
  end();
  if (closed && out.length > 1) {
    const f = out[0].points, l = out[out.length - 1].points;
    const p = f[0], q = l[l.length - 1];
    if (Math.hypot(p[0] - q[0], p[1] - q[1]) < 1e-6) {
      out[0] = { points: [...l, ...f.slice(1)], closed: false };
      out.pop();
    }
  }
  const length2 = (p) => {
    let s = 0;
    for (let i = 1; i < p.length; i++) s += Math.hypot(p[i][0] - p[i - 1][0], p[i][1] - p[i - 1][1]);
    return s;
  };
  return out.filter((l) => length2(l.points) >= least);
}
function lowestOver(mesh, size = 250) {
  const cells = new Map();
  const key = (i, j) => i * 67108864 + j;
  const { pts, tris } = mesh;
  for (let q = 0; q < tris.length; q += 3) {
    const [a, b, c] = [tris[q] * 3, tris[q + 1] * 3, tris[q + 2] * 3];
    const den = (pts[b + 1] - pts[c + 1]) * (pts[a] - pts[c]) + (pts[c] - pts[b]) * (pts[a + 1] - pts[c + 1]);
    if (Math.abs(den) < 1e-6) continue;
    for (let i = Math.floor(Math.min(pts[a], pts[b], pts[c]) / size); i <= Math.floor(Math.max(pts[a], pts[b], pts[c]) / size); i++) {
      for (let j = Math.floor(Math.min(pts[a + 1], pts[b + 1], pts[c + 1]) / size); j <= Math.floor(Math.max(pts[a + 1], pts[b + 1], pts[c + 1]) / size); j++) {
        const k = key(i, j), l = cells.get(k);
        if (l) l.push(q);
        else cells.set(k, [q]);
      }
    }
  }
  return (x, y) => {
    let z = Infinity;
    for (const q of cells.get(key(Math.floor(x / size), Math.floor(y / size))) ?? []) {
      const [a, b, c] = [tris[q] * 3, tris[q + 1] * 3, tris[q + 2] * 3];
      const den = (pts[b + 1] - pts[c + 1]) * (pts[a] - pts[c]) + (pts[c] - pts[b]) * (pts[a + 1] - pts[c + 1]);
      const l1 = ((pts[b + 1] - pts[c + 1]) * (x - pts[c]) + (pts[c] - pts[b]) * (y - pts[c + 1])) / den;
      const l2 = ((pts[c + 1] - pts[a + 1]) * (x - pts[c]) + (pts[a] - pts[c]) * (y - pts[c + 1])) / den;
      if (l1 < -1e-9 || l2 < -1e-9 || l1 + l2 > 1 + 1e-9) continue;
      z = Math.min(z, l1 * pts[a + 2] + l2 * pts[b + 2] + (1 - l1 - l2) * pts[c + 2]);
    }
    return z;
  };
}

// src/ceiling.mjs
var CEILING_NAMES = {
  downlight: { en: "DOWNLIGHT", vi: "DEN_AM_TRAN" },
  spotlight: { en: "SPOTLIGHT", vi: "DEN_ROI" },
  track_light: { en: "TRACK_LIGHT", vi: "DEN_RAY" },
  pendant: { en: "PENDANT", vi: "DEN_THA" },
  chandelier: { en: "CHANDELIER", vi: "DEN_CHUM" },
  linear_light: { en: "LINEAR_LIGHT", vi: "DEN_THANH" },
  light_strip: { en: "LED_STRIP", vi: "LED_DAY" },
  light_panel: { en: "LIGHT_PANEL", vi: "DEN_PANEL" },
  wall_light: { en: "WALL_LIGHT", vi: "DEN_TUONG" },
  exit_sign: { en: "EXIT_SIGN", vi: "DEN_EXIT" },
  light: { en: "LIGHT", vi: "DEN" },
  diffuser: { en: "AIR_GRILLE", vi: "MIENG_GIO" },
  ac_unit: { en: "AC_UNIT", vi: "DIEU_HOA" },
  fan: { en: "CEILING_FAN", vi: "QUAT_TRAN" },
  exhaust_fan: { en: "EXHAUST_FAN", vi: "QUAT_HUT" },
  sprinkler: { en: "SPRINKLER", vi: "DAU_PHUN" },
  detector: { en: "DETECTOR", vi: "DAU_BAO" },
  speaker: { en: "SPEAKER", vi: "LOA" },
  camera: { en: "CAMERA", vi: "CAMERA" },
  wifi: { en: "WIFI_AP", vi: "WIFI" },
  projector: { en: "PROJECTOR", vi: "MAY_CHIEU" },
  hatch: { en: "ACCESS_PANEL", vi: "NAP_THAM" }
};
var CEILING_LAYERS = {
  light: "E-LITE",
  light_strip: "E-LITE-STRP",
  exit_sign: "F-EXIT",
  diffuser: "M-DIFF",
  ac_unit: "M-EQPM",
  fan: "M-EQPM",
  exhaust_fan: "M-EQPM",
  sprinkler: "F-SPRN-HEAD",
  detector: "F-ALRM",
  speaker: "E-COMM",
  camera: "E-COMM",
  wifi: "E-COMM",
  projector: "E-COMM",
  hatch: "A-CLNG",
  LT: "E-LITE",
  EQ: "A-EQPM",
  loose: "A-CLNG",
  ceiling: "A-CLNG",
  level: "A-ANNO-SYMB"
};
var LIGHTS = new Set(["downlight", "spotlight", "track_light", "pendant", "chandelier", "linear_light", "light_panel", "wall_light", "light"]);
var WORDS2 = [
  ["exit_sign", ["exit", "exit sign", "emergency light"], ["\u0111\xE8n tho\xE1t hi\u1EC3m", "\u0111\xE8n tho\xE1t n\u1EA1n", "\u0111\xE8n s\u1EF1 c\u1ED1", "\u0111\xE8n ch\u1EC9 d\u1EABn"]],
  ["light_strip", ["led strip", "led strips", "strip light", "strip lights", "light strip", "cove light", "cove lighting", "led tape", "led profile"], ["led d\xE2y", "d\xE2y led", "\u0111\xE8n h\u1EAFt", "led h\u1EAFt", "h\u1EAFt tr\u1EA7n", "h\u1EAFt khe"]],
  ["wall_light", ["wall light", "wall lights", "wall lamp", "sconce", "sconces"], ["\u0111\xE8n t\u01B0\u1EDDng", "\u0111\xE8n v\xE1ch", "\u0111\xE8n g\u1EAFn t\u01B0\u1EDDng"]],
  ["track_light", ["track light", "track lights", "tracklight", "track lighting", "rail light", "light track", "magnetic track"], ["\u0111\xE8n ray", "\u0111\xE8n r\u1ECDi ray", "ray nam ch\xE2m", "ray \u0111\xE8n", "thanh ray"]],
  ["downlight", ["downlight", "downlights", "down light", "down lights", "recessed light", "recessed lights"], ["\u0111\xE8n \xE2m tr\u1EA7n", "\u0111\xE8n lon", "\u0111\xE8n m\u1EAFt tr\xE2u", "\u0111\xE8n m\u1EAFt \u1EBFch"]],
  ["spotlight", ["spotlight", "spotlights", "spot light", "spot lights", "spot", "spots"], ["\u0111\xE8n r\u1ECDi", "\u0111\xE8n chi\u1EBFu \u0111i\u1EC3m"]],
  ["chandelier", ["chandelier", "chandeliers"], ["\u0111\xE8n ch\xF9m"]],
  ["pendant", ["pendant", "pendants", "pendant light", "pendant lamp", "hanging lamp", "hanging light", "suspension lamp"], ["\u0111\xE8n th\u1EA3", "\u0111\xE8n treo"]],
  ["light_panel", ["light panel", "panel light", "led panel", "troffer"], ["\u0111\xE8n panel", "\u0111\xE8n t\u1EA5m", "\u0111\xE8n m\xE1ng"]],
  ["linear_light", ["linear light", "linear lights", "tube light", "led tube", "batten light", "fluorescent"], ["\u0111\xE8n tu\xFDp", "\u0111\xE8n thanh", "led thanh", "\u0111\xE8n hu\u1EF3nh quang"]],
  ["fan", ["ceiling fan", "ceiling fans"], ["qu\u1EA1t tr\u1EA7n"]],
  ["exhaust_fan", ["exhaust fan", "extractor fan", "extract fan", "ventilation fan"], ["qu\u1EA1t h\xFAt", "qu\u1EA1t th\xF4ng gi\xF3", "qu\u1EA1t \xE2m tr\u1EA7n"]],
  ["ac_unit", ["air conditioner", "air conditioning", "aircon", "ac unit", "ac cassette", "cassette", "fcu", "fan coil", "fan coil unit"], ["\u0111i\u1EC1u h\xF2a", "\u0111i\u1EC1u ho\xE0", "m\xE1y l\u1EA1nh", "d\xE0n l\u1EA1nh"]],
  ["diffuser", ["diffuser", "diffusers", "air grille", "grille", "grilles", "air outlet", "air vent", "supply air", "return air", "louver", "louvre"], ["mi\u1EC7ng gi\xF3", "c\u1EEDa gi\xF3", "l\u01B0\u1EDBi gi\xF3", "khe gi\xF3", "gi\xF3 h\u1ED3i", "gi\xF3 c\u1EA5p"]],
  ["sprinkler", ["sprinkler", "sprinklers", "splinker", "sprinker", "springkler"], ["\u0111\u1EA7u phun", "\u0111\u1EA7u ch\u1EEFa ch\xE1y"]],
  ["detector", ["smoke detector", "heat detector", "detector", "detectors", "smoke alarm", "fire alarm"], ["\u0111\u1EA7u b\xE1o", "b\xE1o kh\xF3i", "b\xE1o ch\xE1y", "b\xE1o nhi\u1EC7t"]],
  ["speaker", ["speaker", "speakers", "loudspeaker"], ["loa"]],
  ["camera", ["camera", "cameras", "cctv"], []],
  ["wifi", ["wifi", "access point"], []],
  ["projector", ["projector"], ["m\xE1y chi\u1EBFu"]],
  ["hatch", ["access panel", "access hatch", "access door", "inspection hatch"], ["n\u1EAFp th\u0103m", "l\u1ED7 th\u0103m", "c\u1EEDa th\u0103m"]],
  ["light", ["light", "lights", "lamp", "lamps", "luminaire", "luminaires", "lighting"], ["\u0111\xE8n"]]
];
var accented2 = (s) => ` ${String(s ?? "").normalize("NFC").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim()} `;
function ceilingKindOfName(name) {
  if (!name) return null;
  const s = String(name);
  let kind = known.get(s);
  if (kind === void 0) {
    if (known.size > 5e4) known.clear();
    known.set(s, kind = readKind(s));
  }
  return kind;
}
var known = new Map();
var PALE = / light (?=(?:grey|gray|oak|wood|brown|blue|green|beige|walnut|pink|yellow|cream|stone|marble|concrete|fabric|metal|steel|ash|maple|birch|teak|veneer|cherry|pine|cedar|beech|elm|mahogany|rosewood|bamboo|timber|plywood|mdf|laminate|leather|linen|rattan|granite|terrazzo|gold|tan|khaki|olive|red|orange|purple|colou?r|colou?red|finish|weight|duty) )/g;
function readKind(name) {
  const a = words(name).replace(PALE, " "), b = accented2(name);
  for (const [kind, latin, viet] of WORDS2) if (latin.some((w) => a.includes(` ${w} `)) || viet.some((w) => b.includes(` ${w} `))) return kind;
  return /灯/.test(name) ? "light" : null;
}
var nameWords = (name) => words(name).trim().split(" ").filter((w) => w && !/^\d+[a-z]{0,2}$/.test(w) && !/^(lt|eq|cl|co|fn|jn)$/.test(w));
var LAMP_FIRST = new Set(["den", "led", "light", "lights", "lamp", "lamps", "strip", "lighting", "luminaire", "luminaires"]);
var LAMP_LAST = new Set(["light", "lights", "lamp", "lamps", "strip", "strips", "lighting", "luminaire", "luminaires"]);
var NO_LAMP = ["mirror", "mirrors", "guong", "picture", "pictures", "tranh", "headboard"];
var JOIN = new Set([
  "over",
  "above",
  "under",
  "below",
  "beneath",
  "for",
  "with",
  "in",
  "of",
  "at",
  "to",
  "and",
  "near",
  "by",
  "from",
  "tr\xEAn",
  "d\u01B0\u1EDBi",
  "cho",
  "c\xF3",
  "v\xE0",
  "k\xE8m",
  "v\u1EDBi",
  "trong",
  "t\u1EA1i",
  "\u1EDF",
  "tren",
  "duoi",
  "co",
  "va",
  "kem",
  "voi"
]);
function headWords(name) {
  const w = accented2(name).trim().split(" ").filter((x) => x && !/^\d/.test(x));
  while (w.length > 1 && /^(lt|eq|cl|co|fn|jn)$/.test(w[0])) w.shift();
  const i = w.findIndex((x, k) => k > 0 && JOIN.has(x));
  return i < 0 ? w : w.slice(0, i);
}
function lampHead(name) {
  const w = nameWords(name), last = headWords(name).pop() ?? "";
  if (w[0] !== "den" && /^[a-z]+$/.test(last) && !/[^\x00-\x7f]/.test(name)) {
    const kind = kindOfName(last);
    if (kind && kind !== "lamp" && kind !== "plant" || NO_LAMP.includes(last)) return false;
  }
  return LAMP_FIRST.has(w[0]) || LAMP_LAST.has(w[w.length - 1]) && !w.some((x) => ["with", "and", "co", "va", "kem"].includes(x));
}
function saysOf(name) {
  const kind = ceilingKindOfName(name);
  if (kind !== "light" && kind !== "light_strip") return kind;
  const piece = kindOfName(name);
  return (piece && piece !== "lamp" || hasWord(name, NO_LAMP)) && !lampHead(name) ? null : kind;
}
function ceilingKindOfSize([sx, sy, h], code) {
  const a = Math.max(sx, sy), b = Math.min(sx, sy);
  if (code === "EQ") return null;
  if (a <= 260 && b >= 0.7 * a && h <= 260) return "downlight";
  if (b <= 200 && a >= 400 && a >= 4 * b && h <= 250) return "linear_light";
  if (h >= 600 && a <= 1500) return "pendant";
  return code === "LT" ? "light" : null;
}
var ceilingLayer = (kind, code, layers) => layers?.[kind] ?? (LIGHTS.has(kind) ? layers?.light : void 0) ?? layers?.[code] ?? CEILING_LAYERS[kind] ?? (LIGHTS.has(kind) ? CEILING_LAYERS.light : null) ?? CEILING_LAYERS[code] ?? layers?.loose ?? CEILING_LAYERS.loose;
var BOARD_WORDS = ["ceiling", "ceilings", "tran", "beam", "beams", "dam", "bulkhead", "soffit", "cornice", "coving", "phao", "giat cap", "coffer"];
var SLAB_WORDS = ["floor", "floors", "san", "slab", "roof", "mai"];
var isBoard = (name) => !!name && hasWord(bare(name), BOARD_WORDS);
function boardHead(name) {
  const w = headWords(name), t = words(w.join(" "));
  if (/^ceilings?$/.test(w[0]) && kindOfName(w.join(" ")) && (w.length === 2 || /^(height|high|hung|mounted)$/.test(w[1]))) return false;
  return BOARD_WORDS.some((b) => t.startsWith(` ${b} `)) || /^(ceilings?|soffit|bulkhead|coffer)$/.test(w[w.length - 1] ?? "");
}
var TU = /^(tu|ke|ban|ghe|giuong|rem|quay) /;
var furnitureName = (name) => kindOfName(name) ?? (!/[^\x00-\x7f]/.test(name) && / tran /.test(words(name)) && TU.test(headWords(name).join(" ")) ? "cabinet" : null);
function boardName(name) {
  if (boardHead(name) || !furnitureName(name)) return true;
  const w = headWords(name), i = w.findIndex((x) => x === "tr\u1EA7n");
  return i > 0 && !kindOfName(w.slice(0, i).join(" "));
}
var ENGLISH_BOARD = /^(ceilings?|beams?|bulkhead|soffit|cornice|coving|coffer)$/;
function thingHead(name) {
  const w = headWords(name);
  let i = w.length - 1;
  while (i >= 0 && !ENGLISH_BOARD.test(w[i])) i--;
  if (i >= 0 && i < w.length - 1) {
    const rest = w.slice(i + 1).join(" ");
    if (ceilingKindOfName(rest) || hasWord(rest, ["fan", "fans", "vent", "vents", "led", "track", "strip", "spot"])) return true;
  }
  return lampHead(name);
}
var LONG = new Set(["light_strip", "track_light", "linear_light"]);
var DEFAULTS = { z_from: 0, low: 2e3, hang: 1200, z_top: 4500, min_size: 40, max_size: 3200, gap: 60, codes: ["LT", "EQ"] };
function stripWidth({ pts, tris }) {
  let area = 0, x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (let q = 0; q < tris.length; q += 3) {
    const [a, b, c] = [tris[q] * 3, tris[q + 1] * 3, tris[q + 2] * 3];
    area += Math.abs((pts[b] - pts[a]) * (pts[c + 1] - pts[a + 1]) - (pts[b + 1] - pts[a + 1]) * (pts[c] - pts[a])) / 2;
    for (const i of [a, b, c]) {
      x0 = Math.min(x0, pts[i]);
      x1 = Math.max(x1, pts[i]);
      y0 = Math.min(y0, pts[i + 1]);
      y1 = Math.max(y1, pts[i + 1]);
    }
  }
  return area ? area / 4 / (x1 - x0 + y1 - y0) : 0;
}
function apart(boxes, gap) {
  const flat = boxes.map((b) => [b[0], b[1], 0, b[3], b[4], 0]);
  const root = flat.map((_, i) => i);
  const find = (i) => {
    while (root[i] !== i) i = root[i] = root[root[i]];
    return i;
  };
  for (let i = 0; i < flat.length; i++) for (let j = i + 1; j < flat.length; j++) if (near(flat[i], flat[j], gap)) root[find(i)] = find(j);
  return new Set(root.map((_, i) => find(i))).size;
}
function findCeiling(tree, options = {}, widths = null) {
  const given = Object.fromEntries(Object.entries(options).filter(([, v]) => v !== void 0 && v !== null));
  const o = { ...DEFAULTS, ...given };
  o.codes = o.codes.map((c) => String(c).toUpperCase());
  const codes = new Set(o.codes);
  const hidden = !!o.include_hidden;
  fillBounds(tree, hidden);
  const items = [], parts = [], slabs = [], holders = [];
  const skipped = { hidden: 0, architecture: 0, furniture: 0, excluded_name: 0, excluded: [], above: 0, below: 0, small: 0, low: [], large: [], empty: 0 };
  const lowTag = [], ask = [];
  const list = (key, k, name, size) => {
    if (skipped[key].length < 30) skipped[key].push({ id: k.id, name: name || "", size });
    else skipped[`${key}_more`] = (skipped[`${key}_more`] ?? 0) + 1;
  };
  const visible = (d) => d.kids.filter((k) => !k.hid || hidden);
  const has = (text2, p) => /[^\x00-\x7f]/.test(fold(p)) ? fold(text2).includes(fold(p)) : words(p).trim() !== "" && words(text2).includes(words(p).trim());
  const wanted = (pats) => {
    const l = (pats ?? []).filter((p) => fold(p));
    return l.length ? (text2) => l.some((p) => has(text2, p)) : null;
  };
  const wantName = wanted(o.names), wantTag = wanted(o.tags), notName = (o.exclude_names ?? []).filter(Boolean);
  const explicit = !!(wantName || wantTag);
  const zLow = o.z_from + o.low, zHang = o.z_from + o.hang;
  const cap = o.z_from + o.z_top;
  const decks = [];
  if (given.z_top === void 0) {
    (function look(kids, pt, upTag, depth) {
      if (depth > 40) return;
      for (const k of kids) {
        const d = tree.defs[k.def];
        if (!d?.b || k.hid && !hidden) continue;
        const t = mul(pt, k.t), b = boxOf(d.b, t);
        if (b[5] < zLow || b[2] > cap) continue;
        const own2 = k.tag && k.tag !== "Untagged" && k.tag !== "Layer0" ? k.tag : null;
        const name = k.name || (d.group ? "" : d.name);
        const code = tagCode(own2 ?? upTag);
        const floor = code === "FL" || codeOfName(name)?.code === "FL" || code !== "CL" && code !== "CO" && hasWord(bare(name ?? ""), ["floor", "san", "slab"]) && !isBoard(name) && !ceilingKindOfName(name);
        if (floor && b[5] - b[2] <= 600 && b[2] >= zLow && Math.min(b[3] - b[0], b[4] - b[1]) >= 1e3) {
          decks.push(b);
          continue;
        }
        look(d.kids, t, own2 ?? upTag, depth + 1);
      }
    })(tree.roots ?? [], ID, null, 0);
  }
  o.z_roof = cap + 600;
  o.z_deck = decks.length ? Math.max(...decks.map((d) => d[5])) + 1 : o.z_roof;
  const over = (b) => {
    if (b[2] >= cap) return true;
    const x = (b[0] + b[3]) / 2, y = (b[1] + b[4]) / 2, wide = Math.max(b[3] - b[0], b[4] - b[1]) > o.max_size;
    return decks.some((d) => b[2] >= d[5] - 1 && x >= d[0] - 50 && x <= d[3] + 50 && y >= d[1] - 50 && y <= d[4] + 50 && (!wide || b[0] >= d[0] - 500 && b[1] >= d[1] - 500 && b[3] <= d[3] + 500 && b[4] <= d[4] + 500));
  };
  function visit(k, pt, path2, depth, upName, upTag, state) {
    if (k.hid && !hidden) {
      skipped.hidden++;
      return;
    }
    const def = tree.defs[k.def];
    if (!def?.b) {
      skipped.empty++;
      return;
    }
    if (depth > 60) return;
    const t = mul(pt, k.t), box = boxOf(def.b, t);
    const size = [box[3] - box[0], box[4] - box[1], box[5] - box[2]].map(Math.round);
    const [sx, sy, sz] = size;
    const shown = k.name || (def.group ? "" : def.name) || "";
    const own2 = junkName(shown) ? "" : shown;
    const given2 = o.items === "as_given" && depth === 0;
    if (!given2 && box[5] <= zLow) {
      skipped.below++;
      return;
    }
    if (!given2 && over(box)) {
      skipped.above++;
      return;
    }
    const ownTag = k.tag && k.tag !== "Untagged" && k.tag !== "Layer0" ? k.tag : null;
    const tag = ownTag ?? upTag;
    const code = tagCode(ownTag), eff = code ?? tagCode(tag);
    const here = [...path2, shown];
    const kids = visible(def);
    const hangs = box[2] >= zHang;
    const node2 = (kind) => ({ id: k.id, def: k.def, t, path: here, name: own2 || upName || "", named: !!own2, source_name: shown, tag: tag || null, code: eff, box, size, kind });
    const boxes = () => {
      const l = kids.map((c) => tree.defs[c.def]?.b && boxOf(tree.defs[c.def].b, mul(t, c.t))).filter(Boolean);
      if (def.ob) l.push(boxOf(def.ob, t));
      return l;
    };
    const down = (why, next = state) => {
      if (why) holders.push({ id: k.id, name: own2, why, pieces: kids.length });
      if (def.nf && def.ob) {
        const b = boxOf(def.ob, t), w = b[3] - b[0], d = b[4] - b[1];
        if (next.board || !next.quiet && b[2] >= zLow && b[5] - b[2] <= 1200 && Math.min(w, d) >= 900) parts.push({ id: k.id, def: k.def, t, box: b, name: own2 || upName || "", tag });
      }
      skipped.hidden += def.kids.length - kids.length;
      for (const c of kids) visit(c, t, here, depth + 1, own2 || upName, tag, next);
    };
    const take = (kind) => {
      if (kids.length > 1 && apart(boxes(), o.gap) > 1 && (def.group || Math.max(sx, sy) > o.max_size)) {
        if (eff && codes.has(eff)) lowTag.push(k.id);
        for (const c of kids) visit(c, t, here, depth + 1, own2 || upName, tag, { ...state, quiet: false, item: kind });
        return;
      }
      if (Math.max(sx, sy) < o.min_size) {
        skipped.small++;
        return;
      }
      items.push(node2(kind));
    };
    if (notName.length && own2 && notName.some((w) => /[^\x00-\x7f]/.test(fold(w)) ? has(own2, w) : hasWord(own2, [bare(w)]))) {
      skipped.excluded_name++;
      list("excluded", k, own2, size);
      return;
    }
    if (explicit) {
      if (wantName && (wantName(k.name) || !def.group && wantName(def.name)) || wantTag && ownTag && wantTag(ownTag)) {
        take("named");
        return;
      }
    }
    if (given2) {
      items.push(node2("given"));
      return;
    }
    if (state.item) {
      take(state.item);
      return;
    }
    let says = saysOf(own2) ?? (tag && !tagCode(tag) ? saysOf(tag) : null);
    if (own2 && says && isBoard(own2) && !thingHead(own2)) {
      const long = LONG.has(says) && sz <= 300, head = boardHead(own2);
      let strip = false;
      if (long && !(strip = Math.min(sx, sy) <= 200)) {
        const w = widths?.get(k.def);
        if (w === void 0) ask.push({ def: k.def, t });
        strip = w === void 0 || w <= (head ? 100 : 250);
      }
      if (!strip && (head || long)) says = null;
    }
    if (!explicit && eff && codes.has(eff)) {
      const known2 = says ?? saysOf(tag);
      if (box[2] >= (eff === "EQ" && !known2 ? zLow : zHang)) take("tag");
      else if (kids.length && (Math.max(sx, sy) > o.max_size || kids.length > 1 && apart(boxes(), o.gap) > 1)) down(Math.max(sx, sy) > o.max_size ? "large" : "apart", { ...state, quiet: true });
      else if ((eff !== "EQ" || known2) && box[2] > o.z_from + 150) take("tag");
      else skipped.below++;
      return;
    }
    if (code === "CL" || code === "CO") {
      down(null, { board: true, quiet: true });
      return;
    }
    if (code && ["FN", "JN", "SN", "DE"].includes(code) && !codes.has(code)) {
      skipped.furniture++;
      return;
    }
    const word = bare(own2);
    if (code && ARCH_CODES.includes(code)) {
      if (code === "FL" || hasWord(word, SLAB_WORDS)) {
        slabs.push({ id: k.id, def: k.def, t, box, name: own2, tag, whole: true });
        return;
      }
      if (hasWord(word, BOARD_WORDS) && box[2] >= zLow) {
        down(null, { board: true, quiet: true });
        return;
      }
      skipped.architecture++;
      return;
    }
    if (Number.isInteger(o.depth) && !explicit) {
      if (depth < o.depth && kids.length) {
        down(null, state);
        return;
      }
      if (hangs && !boardHead(own2)) items.push(node2("depth"));
      else skipped.below++;
      return;
    }
    if (says && hangs && !explicit && (Math.min(sx, sy) <= 1500 || LONG.has(says) && sz <= 300) && !(says === "light" && hasWord(word, ["ceiling", "tran"]) && Math.max(sx, sy) > 2e3)) {
      take("name");
      return;
    }
    if (state.board) {
      down(null, state);
      return;
    }
    const named = codeOfName(own2);
    if (named?.code === "CL" || own2 && !says && isBoard(own2) && Math.max(sx, sy) >= 600 && boardName(own2) && (box[2] >= zLow || box[2] > o.z_from + 300 && hasWord(word, ["ceiling", "ceilings", "tran"]))) {
      down(null, { board: true, quiet: true });
      return;
    }
    const furniture = own2 && !says && furnitureName(own2);
    if (own2 && sz <= 800 && box[2] >= zLow && Math.max(sx, sy) >= 1500 && !(furniture && Math.max(sx, sy) <= o.max_size) && (named?.code === "FL" || hasWord(word, SLAB_WORDS))) {
      if (!kids.length || !visibleLights(def, 0)) {
        slabs.push({ id: k.id, def: k.def, t, box, name: own2, tag, whole: true });
        return;
      }
    }
    if (furniture && Math.max(sx, sy) <= o.max_size) {
      skipped.furniture++;
      return;
    }
    if (own2 && !says && ["wall", "door", "column", "glass", "curtain", "stair"].includes(wordKind(own2)) && Math.min(sx, sy) <= 600) {
      skipped.architecture++;
      return;
    }
    if (!hangs) {
      if (!kids.length) {
        skipped.below++;
        return;
      }
      down(Math.max(sx, sy) > o.max_size ? "large" : null, Math.min(sx, sy) < 1e3 ? { quiet: true } : state);
      return;
    }
    if (Math.max(sx, sy) > o.max_size) {
      if (kids.length) {
        down("large");
        return;
      }
      if (box[2] >= zLow && sz <= 1200 && Math.min(sx, sy) >= 900) {
        (sz >= 80 && !own2 ? slabs : parts).push({ id: k.id, def: k.def, t, box, name: own2, tag, whole: true });
        return;
      }
      if (!state.quiet) list("large", k, shown, size);
      return;
    }
    if (kids.length > 1 && apart(boxes(), o.gap) > 1) {
      down("apart");
      return;
    }
    if (state.quiet || explicit) {
      if (kids.length) down(null);
      return;
    }
    if (def.nf + def.ne === 0 && !kids.length) {
      skipped.empty++;
      return;
    }
    if (Math.max(sx, sy) < o.min_size || size.slice().sort((p, q) => p - q)[1] < 20) {
      skipped.small++;
      return;
    }
    if (sz <= 60 && Math.min(sx, sy) >= 900) {
      parts.push({ id: k.id, def: k.def, t, box, name: "", tag, whole: true });
      return;
    }
    if (box[2] < zLow) {
      list("low", k, shown, size);
      return;
    }
    items.push(node2("shape"));
  }
  function visibleLights(def, depth) {
    return depth < 6 && def.kids.some((c) => (!c.hid || hidden) && (codes.has(tagCode(c.tag)) || ceilingKindOfName(c.name) || tree.defs[c.def] && visibleLights(tree.defs[c.def], depth + 1)));
  }
  for (const r of tree.roots ?? []) visit(r, ID, [], 0, "", null, {});
  const lies = (i, p, by) => {
    const x = (i.box[0] + i.box[3]) / 2, y = (i.box[1] + i.box[4]) / 2;
    return x > p.box[0] && x < p.box[3] && y > p.box[1] && y < p.box[4] && by(i.box[2] - p.box[5]);
  };
  let found = items.filter((i) => {
    const up = i.kind === "shape" ? slabs.some((p) => lies(i, p, (d) => d >= -5)) || parts.some((p) => lies(i, p, (d) => d >= -5 && d <= 50)) : i.kind !== "given" && i.kind !== "named" && slabs.some((p) => p.box[5] - p.box[2] >= 80 && lies(i, p, (d) => d >= -5 && d <= 50));
    if (up) skipped.above++;
    return !up;
  });
  if (o.within) {
    const [ax, ay, bx, by] = frame(o.within);
    const all = found.length;
    found = found.filter((i) => {
      const x = (i.box[0] + i.box[3]) / 2, y = (i.box[1] + i.box[4]) / 2;
      return x >= ax && x <= bx && y >= ay && y <= by;
    });
    skipped.outside = all - found.length;
  }
  for (const key of ["low", "large", "excluded"]) if (!skipped[key].length) delete skipped[key];
  return { items: found, parts, slabs, skipped, holders: holders.slice(0, 60), building: [], options: o, opened: lowTag, ask };
}
var frame = (w) => [Math.min(w[0], w[2]), Math.min(w[1], w[3]), Math.max(w[0], w[2]), Math.max(w[1], w[3])];
function upsideDown(mesh) {
  const pts = Float64Array.from(mesh.pts);
  for (let i = 2; i < pts.length; i += 3) pts[i] = -pts[i];
  return { ...mesh, pts };
}
function joinMeshes(list, z0, z1) {
  const pts = [], tris = [], triFace = [], edges = [];
  let faces = 0;
  for (const m of list) {
    const base = pts.length / 3;
    for (const v of m.pts) pts.push(v);
    const ok = (i) => m.pts[i * 3 + 2] >= z0 && m.pts[i * 3 + 2] <= z1;
    const slope = (q) => {
      const [a, b, c] = [0, 1, 2].map((i) => {
        const p = m.tris[q + i] * 3;
        return [m.pts[p], m.pts[p + 1], m.pts[p + 2]];
      });
      if (Math.max(a[2], b[2], c[2]) <= z0 || Math.min(a[2], b[2], c[2]) >= z1) return false;
      const u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]], v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
      const n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
      return Math.abs(n[2]) > 0.15 * Math.hypot(...n);
    };
    const sloped = new Set();
    for (let q = 0; q < m.tris.length; q += 3) {
      if (!ok(m.tris[q]) || !ok(m.tris[q + 1]) || !ok(m.tris[q + 2])) {
        if (!slope(q)) continue;
        sloped.add(m.triFace[q / 3]);
      }
      tris.push(base + m.tris[q], base + m.tris[q + 1], base + m.tris[q + 2]);
      triFace.push(faces + m.triFace[q / 3]);
    }
    for (let q = 0; q < m.edges.length; q += 5) {
      if (ok(m.edges[q]) && ok(m.edges[q + 1]) || sloped.has(m.edges[q + 3]) || sloped.has(m.edges[q + 4])) edges.push(base + m.edges[q], base + m.edges[q + 1], m.edges[q + 2], m.edges[q + 3] < 0 ? -1 : faces + m.edges[q + 3], m.edges[q + 4] < 0 ? -1 : faces + m.edges[q + 4]);
    }
    faces += m.faces;
  }
  const map = new Map(), out = [];
  const at = (i) => {
    let n = map.get(i);
    if (n === void 0) {
      n = out.length / 3;
      map.set(i, n);
      out.push(pts[i * 3], pts[i * 3 + 1], pts[i * 3 + 2]);
    }
    return n;
  };
  const T = tris.map(at);
  for (let q = 0; q < edges.length; q += 5) {
    edges[q] = at(edges[q]);
    edges[q + 1] = at(edges[q + 1]);
  }
  return { pts: Float64Array.from(out), tris: Int32Array.from(T), triFace: Int32Array.from(triFace), edges, faces };
}
function regionsOf(mesh, zFrom, blocks, within, cover = null, rooms = false) {
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const i of mesh.tris) {
    const x = mesh.pts[i * 3], y = mesh.pts[i * 3 + 1];
    x0 = Math.min(x0, x);
    x1 = Math.max(x1, x);
    y0 = Math.min(y0, y);
    y1 = Math.max(y1, y);
  }
  if (within) {
    const f = frame(within);
    x0 = Math.max(x0, f[0]);
    y0 = Math.max(y0, f[1]);
    x1 = Math.min(x1, f[2]);
    y1 = Math.min(y1, f[3]);
  }
  if (!(x1 > x0) || !(y1 > y0)) return { levels: [], near: () => false };
  const cell = Math.max(25, Math.sqrt((x1 - x0) * (y1 - y0) / 4e5));
  const W = Math.ceil((x1 - x0) / cell), H = Math.ceil((y1 - y0) / cell);
  const Z = new Float32Array(W * H).fill(Infinity), steep = new Float32Array(W * H);
  for (let q = 0; q < mesh.tris.length; q += 3) {
    const [a, b, c] = [0, 1, 2].map((i) => {
      const p = mesh.tris[q + i] * 3;
      return [mesh.pts[p], mesh.pts[p + 1], mesh.pts[p + 2]];
    });
    const den = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if (Math.abs(den) < 1e-6) continue;
    const gx = ((b[1] - c[1]) * (a[2] - c[2]) + (c[1] - a[1]) * (b[2] - c[2])) / den, gy = ((c[0] - b[0]) * (a[2] - c[2]) + (a[0] - c[0]) * (b[2] - c[2])) / den;
    const rise = Math.min(4, Math.max(Math.abs(gx), Math.abs(gy))) * cell * 1.2;
    const i0 = Math.max(0, Math.floor((Math.min(a[0], b[0], c[0]) - x0) / cell)), i1 = Math.min(W - 1, Math.floor((Math.max(a[0], b[0], c[0]) - x0) / cell));
    const j0 = Math.max(0, Math.floor((Math.min(a[1], b[1], c[1]) - y0) / cell)), j1 = Math.min(H - 1, Math.floor((Math.max(a[1], b[1], c[1]) - y0) / cell));
    for (let j = j0; j <= j1; j++) for (let i = i0; i <= i1; i++) {
      const x = x0 + (i + 0.5) * cell, y = y0 + (j + 0.5) * cell;
      const l1 = ((b[1] - c[1]) * (x - c[0]) + (c[0] - b[0]) * (y - c[1])) / den, l2 = ((c[1] - a[1]) * (x - c[0]) + (a[0] - c[0]) * (y - c[1])) / den;
      if (l1 < -1e-9 || l2 < -1e-9 || l1 + l2 > 1 + 1e-9) continue;
      const z = l1 * a[2] + l2 * b[2] + (1 - l1 - l2) * c[2];
      if (z < Z[j * W + i]) {
        Z[j * W + i] = z;
        steep[j * W + i] = rise;
      }
    }
  }
  if (cover) for (let j = 0; j < H; j++) for (let i = 0; i < W; i++) {
    const k = j * W + i;
    if (Z[k] !== Infinity && cover(x0 + (i + 0.5) * cell, y0 + (j + 0.5) * cell, Z[k])) Z[k] = Infinity;
  }
  const busy = new Uint8Array(W * H);
  for (const { box: b, loops } of blocks) {
    if (loops) {
      for (const l of loops) for (let q = 0; q < l.length; q++) {
        const p = l[q], r = l[(q + 1) % l.length], n = Math.max(1, Math.ceil(2 * Math.hypot(r[0] - p[0], r[1] - p[1]) / cell));
        for (let s = 0; s <= n; s++) {
          const i = Math.floor((p[0] + s / n * (r[0] - p[0]) - x0) / cell), j = Math.floor((p[1] + s / n * (r[1] - p[1]) - y0) / cell);
          if (i >= 0 && j >= 0 && i < W && j < H) busy[j * W + i] = 1;
        }
      }
      continue;
    }
    for (let j = Math.max(0, Math.floor((b[1] - y0) / cell)); j <= Math.min(H - 1, Math.floor((b[4] - y0) / cell)); j++) {
      for (let i = Math.max(0, Math.floor((b[0] - x0) / cell)); i <= Math.min(W - 1, Math.floor((b[3] - x0) / cell)); i++) busy[j * W + i] = 1;
    }
  }
  const mark = new Int32Array(W * H).fill(-1);
  let regions = [];
  for (let s = 0; s < Z.length; s++) {
    if (mark[s] >= 0 || Z[s] === Infinity) continue;
    const id = regions.length, cells = [s];
    const half = (k) => steep[k] > 1 ? steep[k] / 2.4 : 0;
    let lo = Z[s] - half(s), hi = Z[s] + half(s);
    mark[s] = id;
    for (let q = 0; q < cells.length; q++) {
      const k = cells[q], i = k % W, j = (k - i) / W;
      for (const n of [i > 0 ? k - 1 : -1, i < W - 1 ? k + 1 : -1, j > 0 ? k - W : -1, j < H - 1 ? k + W : -1]) {
        if (n < 0 || mark[n] >= 0 || Z[n] === Infinity || Math.abs(Z[n] - Z[k]) > 20 + Math.max(steep[n], steep[k])) continue;
        mark[n] = id;
        lo = Math.min(lo, Z[n] - half(n));
        hi = Math.max(hi, Z[n] + half(n));
        cells.push(n);
      }
    }
    regions.push({ cells, lo, hi });
  }
  if (rooms) regions = regions.filter((r) => {
    const lamp = r.cells.filter((k) => busy[k]).length >= 0.6 * r.cells.length;
    if (lamp) for (const k of r.cells) mark[k] = -1;
    return !lamp;
  });
  const distance = (zero, border) => {
    const far2 = new Float32Array(W * H);
    const step = (k, i, j, di, dj, w) => {
      const a = i + di, b = j + dj;
      if (a < 0 || b < 0 || a >= W || b >= H) return border ? w : Infinity;
      const n = b * W + a;
      return border && mark[n] !== mark[k] ? w : far2[n] + w;
    };
    for (let j = 0; j < H; j++) for (let i = 0; i < W; i++) {
      const k = j * W + i;
      far2[k] = zero(k) ? 0 : Math.min(step(k, i, j, -1, 0, 1), step(k, i, j, 0, -1, 1), step(k, i, j, -1, -1, 1.4), step(k, i, j, 1, -1, 1.4));
    }
    for (let j = H - 1; j >= 0; j--) for (let i = W - 1; i >= 0; i--) {
      const k = j * W + i;
      if (far2[k]) far2[k] = Math.min(far2[k], step(k, i, j, 1, 0, 1), step(k, i, j, 0, 1, 1), step(k, i, j, 1, 1, 1.4), step(k, i, j, -1, 1, 1.4));
    }
    return far2;
  };
  const far = distance((k) => mark[k] < 0 || busy[k], true);
  let own2 = null;
  if (rooms) {
    const open2 = distance((k) => mark[k] < 0, true);
    own2 = distance((k) => mark[k] >= 0 && open2[k] * cell >= 300, false);
    for (let k = 0; k < own2.length; k++) own2[k] = own2[k] * cell <= 450 ? 1 : 0;
    for (const r of regions) r.cells = r.cells.filter((k) => own2[k]);
  }
  const levels = regions.filter((r) => r.cells.length).map(({ cells, lo, hi }) => {
    let best = cells[0];
    for (const k of cells) if (far[k] > far[best]) best = k;
    const i = best % W, j = (best - i) / W;
    const height = Math.round(lo - zFrom);
    return {
      height,
      height_max: hi - lo > 20 ? Math.round(hi - zFrom) : void 0,
      area_m2: Math.round(cells.length * cell * cell / 1e4) / 100,
      at: [Math.round(x0 + (i + 0.5) * cell), Math.round(y0 + (j + 0.5) * cell)],
      room: Math.round(far[best] * cell)
    };
  }).filter((r) => r.area_m2 >= 0.3).sort((a, b) => b.area_m2 - a.area_m2);
  const near2 = (x, y) => {
    const i = Math.max(0, Math.min(W - 1, Math.floor((x - x0) / cell))), j = Math.max(0, Math.min(H - 1, Math.floor((y - y0) / cell)));
    return !own2 || !!own2[j * W + i];
  };
  return { levels, near: near2 };
}
var inLoops = (loops, x, y) => {
  let odd = false;
  for (const l of loops) for (let i = 0, j = l.length - 1; i < l.length; j = i++) if (l[j][1] > y !== l[i][1] > y && x < l[j][0] + (y - l[j][1]) / (l[i][1] - l[j][1]) * (l[i][0] - l[j][0])) odd = !odd;
  return odd;
};
var areaOf = (l) => Math.abs(l.reduce((s, p, i) => {
  const q = l[(i + 1) % l.length];
  return s + p[0] * q[1] - q[0] * p[1];
}, 0)) / 2;
var onLoops = (loops, x, y, d) => loops.some((l) => l.some((p, i) => {
  const q = l[(i + 1) % l.length], dx = q[0] - p[0], dy = q[1] - p[1], u = Math.max(0, Math.min(1, ((x - p[0]) * dx + (y - p[1]) * dy) / (dx * dx + dy * dy || 1e-9)));
  return Math.hypot(x - p[0] - u * dx, y - p[1] - u * dy) <= d;
}));
async function drawCeiling(tree, found, load, geos, { layers, hidden, items }) {
  const o = found.options;
  const notes = [];
  const f = o.within ? frame(o.within) : null;
  const inFrame = (p) => !f || p.box[0] < f[2] && p.box[3] > f[0] && p.box[1] < f[3] && p.box[4] > f[1];
  let parts = found.parts.filter(inFrame), slabs = found.slabs.filter(inFrame);
  if (!parts.length && slabs.length) {
    parts = slabs;
    slabs = [];
    notes.push("No ceiling found: the undersides of the floors or roofs above are drawn instead.");
  }
  if (!parts.length && tree.top?.ob && tree.top.ob[5] > o.z_from + o.low) {
    const def = tree.defs.length;
    tree.defs.push({ ref: 0, name: "", group: true, kids: [], ...tree.top, b: tree.top.ob });
    parts = [{ id: null, def, t: ID, box: tree.top.ob }];
    notes.push("No ceiling found in a group: the faces drawn outside any group above 2 m are taken for it.");
  }
  let unread = 0;
  const read = async (list, top = o.z_roof) => {
    const out = [];
    for (const p of list) {
      if (!await load({ def: p.def, own: !p.whole })) {
        unread++;
        continue;
      }
      out.push(gather(tree, geos, p.def, p.t, hidden, !p.whole));
    }
    return joinMeshes(out, o.z_from + o.low - 1, top);
  };
  const mesh = await read(parts, parts[0]?.id === null ? o.z_deck : o.z_roof), slab = slabs.length ? await read(slabs) : null;
  if (unread) notes.push(`${unread} parts of the ceiling were not read (too many faces: raise max_faces)`);
  if (!mesh.tris.length && !slab?.tris.length) return { entities: [], levels: [], notes: notes.length ? notes : ['No ceiling found (tag it CL-01..., or name it "ceiling").'] };
  const symbolOf = (m) => m?.tris.length ? buildSymbol(upsideDown(m), { detail: "normal", max_lines: 4e3, max_outlines: 1500, res: 2048, min_line: 30 }) : { outlines: [], lines: [] };
  const sym = symbolOf(mesh);
  const bounds = (p) => p.reduce((b, [x, y]) => [Math.min(b[0], x), Math.min(b[1], y), Math.max(b[2], x), Math.max(b[3], y)], [Infinity, Infinity, -Infinity, -Infinity]);
  const low = lowestOver(mesh), r1 = (v) => Math.round(v * 10) / 10;
  const seams = (under) => (x, y, ux, uy) => {
    const a = under(x - uy * 3, y + ux * 3), b = under(x + uy * 3, y - ux * 3);
    return a !== Infinity && b !== Infinity && Math.abs(a - b) <= 1;
  };
  const cut = (list, test, least) => list.flatMap((l) => cutLine(l.points, l.closed, test, { step: 50, least })?.map((c) => ({ ...c, points: c.points.map((p) => p.map(r1)) })) ?? [l]);
  const blocks = items.map((i) => ({ box: i.box, loops: i.loops }));
  const lowSlab = slab?.tris.length ? lowestOver(slab) : null;
  const behind = lowSlab && ((x, y, z) => lowSlab(x, y) < (z ?? low(x, y)) - 1);
  const seam = seams(low);
  const drawn = behind ? [...cut(sym.outlines, (x, y) => behind(x, y), 30), ...cut(sym.lines, (x, y, ux, uy) => behind(x, y) || seam(x, y, ux, uy), 30)] : [...sym.outlines, ...cut(sym.lines, seam, 30)];
  const levels = mesh.tris.length ? regionsOf(mesh, o.z_from, blocks, o.within, behind).levels : [];
  if (lowSlab) {
    const covered = (x, y, z) => {
      const l = low(x, y);
      return l !== Infinity && l <= (z ?? lowSlab(x, y)) + 1;
    };
    const bareRooms = regionsOf(slab, o.z_from, blocks, o.within, covered, true);
    if (bareRooms.levels.length) {
      const s = symbolOf(slab), away = (x, y) => covered(x, y) || !bareRooms.near(x, y), joint = seams(lowSlab);
      drawn.push(...cut(s.outlines, away, 100), ...cut(s.lines, (x, y, ux, uy) => away(x, y) || joint(x, y, ux, uy), 30));
      levels.push(...bareRooms.levels.map((l) => ({ ...l, slab: true })));
      levels.sort((a, b) => b.area_m2 - a.area_m2);
      notes.push(`${bareRooms.levels.length} parts of the plan have no ceiling: the underside of the floor above is drawn there (levels with slab: true; their areas reach over the walls)`);
    }
  }
  const hole = (l, b, i) => {
    if (!(b[0] >= i.box[0] - 40 && b[2] <= i.box[3] + 40 && b[1] >= i.box[1] - 40 && b[3] <= i.box[4] + 40)) return false;
    if (!i.loops?.length) return true;
    const by = (d) => l.points.every((p, k) => {
      const q = l.points[(k + 1) % l.points.length] ?? p;
      return [p, [(p[0] + q[0]) / 2, (p[1] + q[1]) / 2]].every(([x, y]) => inLoops(i.loops, x, y) || onLoops(i.loops, x, y, d));
    });
    if (by(5)) return true;
    const sizes = i.loops.map(areaOf), most = Math.max(...sizes), lamp = Math.max(0, 2 * most - sizes.reduce((s, a) => s + a, 0));
    const round4 = i.loops.reduce((s, q) => s + q.reduce((t, p, k) => t + Math.hypot(q[(k + 1) % q.length][0] - p[0], q[(k + 1) % q.length][1] - p[1]), 0), 0);
    return (lamp >= 0.5 * (i.box[3] - i.box[0]) * (i.box[4] - i.box[1]) || l.closed && areaOf(l.points) <= lamp + 40 * round4) && by(40);
  };
  const entities = drawn.filter((l) => {
    const b = bounds(l.points);
    if (f && (b[0] > f[2] || b[2] < f[0] || b[1] > f[3] || b[3] < f[1])) return false;
    return !items.some((i) => hole(l, b, i));
  }).map((l) => ({ type: "polyline", kind: "ceiling", points: l.points, closed: !!l.closed, layer: layers?.ceiling ?? layers?.CL ?? CEILING_LAYERS.ceiling }));
  if (levels.length > 100) {
    notes.push(`${levels.length - 100} small parts of the ceiling are not in the list of heights`);
    levels.length = 100;
  }
  return { entities, levels, level_layer: layers?.level ?? CEILING_LAYERS.level, parts: parts.length + slabs.length, notes };
}

// src/hiddenlines.mjs
function keepDepth(map, zmax) {
  const D = new Uint16Array(map.H.length).fill(65535);
  for (let k = 0; k < D.length; k++) if (map.H[k] > -1e29) D[k] = Math.max(0, Math.min(65534, Math.round(zmax - map.H[k])));
  return { W: map.W, Hh: map.Hh, ox: map.ox, oy: map.oy, cell: map.cell, D };
}
var length = (q) => q.reduce((t, a, i) => i ? t + Math.hypot(a[0] - q[i - 1][0], a[1] - q[i - 1][1]) : 0, 0);
var depthAt = (m, x, y) => {
  if (!m) return 0;
  const i = Math.floor((x - m.ox) / m.cell), j = Math.floor((y - m.oy) / m.cell);
  let best = 65535;
  for (let r = 0; r <= 2 && best === 65535; r++) {
    for (let b = j - r; b <= j + r; b++) for (let a = i - r; a <= i + r; a++) if (a >= 0 && b >= 0 && a < m.W && b < m.Hh && m.D[b * m.W + a] < best) best = m.D[b * m.W + a];
  }
  return best === 65535 ? 0 : best;
};
function trimHidden(symbols, instances, shapes, { tolerance = 6, step = 5 } = {}) {
  const byName = new Map(symbols.map((s) => [s.name, s]));
  const box = (pts) => pts.reduce((b, [x, y]) => [Math.min(b[0], x), Math.min(b[1], y), Math.max(b[2], x), Math.max(b[3], y)], [Infinity, Infinity, -Infinity, -Infinity]);
  const placed2 = instances.map((inst) => {
    const s = byName.get(inst.symbol), shape = shapes.get(inst.symbol);
    const a = inst.rotation * Math.PI / 180, c = Math.cos(a), si = Math.sin(a), [sx, sy] = inst.scale;
    const to = ([x, y]) => [inst.at[0] + c * x * sx - si * y * sy, inst.at[1] + si * x * sx + c * y * sy];
    const back = (x, y) => {
      const u = x - inst.at[0], v = y - inst.at[1];
      return [(c * u + si * v) / sx, (-si * u + c * v) / sy];
    };
    const lines = s.entities.map((e) => e.points.map(to));
    const loops = lines.filter((_, k) => k < s.outlines && s.entities[k].closed);
    const all = box(lines.flat());
    return { inst, s, shape, to, back, lines, loops, box: all, near: inst.depth, far: inst.depth + (shape?.thick ?? 0) };
  });
  const inside = (p, x, y) => {
    let odd = false;
    for (const l of p.loops) for (let i = 0, j = l.length - 1; i < l.length; j = i++) {
      const [ax, ay] = l[j], [bx, by] = l[i];
      if (ay > y !== by > y && x < ax + (y - ay) / (by - ay) * (bx - ax)) odd = !odd;
      if (Math.min(ax, bx) - 1 > x || Math.max(ax, bx) + 1 < x || Math.min(ay, by) - 1 > y || Math.max(ay, by) + 1 < y) continue;
      const dx = bx - ax, dy = by - ay, u = Math.max(0, Math.min(1, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy || 1e-9)));
      if (Math.hypot(x - ax - u * dx, y - ay - u * dy) <= 1) return true;
    }
    return odd;
  };
  const depth = (p, x, y) => {
    const [u, v] = p.back(x, y);
    return p.near + depthAt(p.shape?.map, u, v);
  };
  const outSymbols = new Map(), variants = new Map(), numbers = new Map();
  const outInstances = [], hidden = [];
  const taken = new Set(symbols.map((s) => s.name));
  const copyName = (base) => {
    for (; ; ) {
      const no = (numbers.get(base) ?? 0) + 1, end = `_T${no}`, n = base.slice(0, 31 - end.length) + end;
      numbers.set(base, no);
      if (!taken.has(n)) {
        taken.add(n);
        return n;
      }
    }
  };
  let trimmed = 0;
  for (const p of placed2) {
    const fronts = placed2.filter((q) => q !== p && q.loops.length && !q.shape?.clear && q.near < p.far - tolerance && q.box[0] < p.box[2] + 1 && q.box[2] > p.box[0] - 1 && q.box[1] < p.box[3] + 1 && q.box[3] > p.box[1] - 1);
    let cut = false;
    const kept = p.s.entities.map((e, k) => {
      const pts = p.lines[k];
      const b = box(pts);
      const over = fronts.filter((q) => q.box[0] < b[2] + 1 && q.box[2] > b[0] - 1 && q.box[1] < b[3] + 1 && q.box[3] > b[1] - 1);
      if (!over.length) return [e];
      let by = null;
      const test = (x, y) => {
        let own2 = null;
        for (const q of over) {
          if (x < q.box[0] - 1 || x > q.box[2] + 1 || y < q.box[1] - 1 || y > q.box[3] + 1 || !inside(q, x, y)) continue;
          own2 ??= depth(p, x, y);
          if (depth(q, x, y) < own2 - tolerance) {
            by = q;
            return true;
          }
        }
        return false;
      };
      const snap = (a, c, u, near2) => {
        if (!by) return null;
        const dx = c[0] - a[0], dy = c[1] - a[1];
        const w = near2 + 2 * (by.shape?.map?.cell ?? 2) / Math.hypot(dx, dy);
        let best = null;
        for (let i = 0; i < by.lines.length; i++) {
          const l = by.lines[i], n = l.length;
          for (let j = 0; j < (by.s.entities[i].closed ? n : n - 1); j++) {
            const [px, py] = l[j], [qx, qy] = l[(j + 1) % n];
            const ex = qx - px, ey = qy - py, den = dx * ey - dy * ex;
            if (Math.abs(den) < 1e-9) continue;
            const t = ((px - a[0]) * ey - (py - a[1]) * ex) / den, v2 = ((px - a[0]) * dy - (py - a[1]) * dx) / den;
            if (v2 < -1e-6 || v2 > 1 + 1e-6 || Math.abs(t - u) > w) continue;
            if (best === null || Math.abs(t - u) < Math.abs(best - u)) best = t;
          }
        }
        return best;
      };
      const parts = cutLine(pts, !!e.closed, test, { step, snap });
      if (!parts) return [e];
      cut = true;
      const r1 = (v2) => Math.round(v2 * 10) / 10;
      return parts.map((l) => ({ ...e, closed: false, points: l.points.map(([x, y]) => p.back(x, y).map(r1)) }));
    });
    if (cut && kept.flat().reduce((t, e) => t + length(e.points), 0) < 25) {
      hidden.push({ id: p.inst.id, symbol: p.s.name });
      continue;
    }
    if (!cut) {
      if (!outSymbols.has(p.s.name)) outSymbols.set(p.s.name, { ...p.s, count: 0 });
      outSymbols.get(p.s.name).count++;
      outInstances.push(p.inst);
      continue;
    }
    trimmed++;
    const entities = kept.flat();
    const key = `${p.s.name}|${JSON.stringify(entities.map((e) => e.points))}`;
    let v = variants.get(key);
    if (!v) {
      const [o, l] = [p.s.outlines, p.s.lines];
      const count = (a, b) => kept.slice(a, b).reduce((t, x) => t + x.length, 0);
      v = {
        ...p.s,
        name: copyName(p.s.name),
        of: p.s.name,
        trimmed: true,
        similar: void 0,
        count: 0,
        entities,
        outlines: count(0, o),
        lines: count(o, o + l),
        cuts: count(o + l),
        points: entities.reduce((t, e) => t + e.points.length, 0)
      };
      variants.set(key, v);
      outSymbols.set(v.name, v);
    }
    v.count++;
    const long = entities.reduce((a, e) => length(e.points) > length(a.points) ? e : a);
    outInstances.push({ ...p.inst, symbol: v.name, mid: p.to(long.points[Math.floor(long.points.length / 2)]).map(Math.round) });
  }
  const list = symbols.flatMap((s) => [...outSymbols.values()].filter((x) => x.name === s.name || x.of === s.name));
  return { symbols: list, instances: outInstances, hidden, trimmed };
}

// src/plansymbols.mjs
var ID = [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0];
var DEG = 180 / Math.PI;
function mul(a, b) {
  const o = new Array(12);
  for (let c = 0; c < 4; c++) {
    const x = b[c * 3], y = b[c * 3 + 1], z = b[c * 3 + 2];
    o[c * 3] = a[0] * x + a[3] * y + a[6] * z + (c === 3 ? a[9] : 0);
    o[c * 3 + 1] = a[1] * x + a[4] * y + a[7] * z + (c === 3 ? a[10] : 0);
    o[c * 3 + 2] = a[2] * x + a[5] * y + a[8] * z + (c === 3 ? a[11] : 0);
  }
  return o;
}
var ap = (t, x, y, z) => [t[0] * x + t[3] * y + t[6] * z + t[9], t[1] * x + t[4] * y + t[7] * z + t[10], t[2] * x + t[5] * y + t[8] * z + t[11]];
function boxOf(b, t) {
  const o = [Infinity, Infinity, Infinity, -Infinity, -Infinity, -Infinity];
  for (let i = 0; i < 8; i++) {
    const p = ap(t, b[i & 1 ? 3 : 0], b[i & 2 ? 4 : 1], b[i & 4 ? 5 : 2]);
    for (let k = 0; k < 3; k++) {
      if (p[k] < o[k]) o[k] = p[k];
      if (p[k] > o[k + 3]) o[k + 3] = p[k];
    }
  }
  return o;
}
var boxJoin = (a, b) => a ? [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.min(a[2], b[2]), Math.max(a[3], b[3]), Math.max(a[4], b[4]), Math.max(a[5], b[5])] : b.slice();
var near = (a, b, g) => a[0] - g <= b[3] && b[0] - g <= a[3] && a[1] - g <= b[4] && b[1] - g <= a[4] && a[2] - g <= b[5] && b[2] - g <= a[5];
function tagCode(name) {
  const m = String(name ?? "").trim().match(/^([A-Za-z]{2,3})(?:[-_ ]?(\d{1,3}))?(?=[\s\-_.:]|$)/);
  return m ? m[1].toUpperCase() : null;
}
var ITEM_CODES = ["FN", "JN", "SN", "EQ", "DE"];
var ARCH_CODES = ["FL", "SK", "WL", "PA", "CL", "CO", "DR", "WN", "GL", "CU", "EX", "RF"];
var SHAPE_WORDS = /^(mesh|object|obj|line|rectangle|circle|box|cylinder|shape|plane|sphere|polygon|arc|curve|solid|extrusion|loft|group|component|nhom|cum|khoi|layer|untitled|new|copy|instance|part|body|element)$/;
var fold = (s) => String(s ?? "").normalize("NFD").replace(/[̀-ͯ]/g, "").replace(/đ/g, "d").replace(/Đ/g, "D").toLowerCase().trim();
function junkName(name, lists) {
  const raw = String(name ?? "").trim();
  if (!raw) return true;
  const s = fold(raw);
  if (lists && (lists.materials.has(s) || lists.tags.has(s))) return true;
  const core = s.replace(/[\s_#\-.()]*\d*$/g, "").replace(/[\s_#\-.]+/g, "");
  if (!core) return true;
  if (SHAPE_WORDS.test(core)) return true;
  if (/^[0-9a-f]{6,}$/.test(s.replace(/[\s_\-#{}]/g, ""))) return true;
  if (!/\s/.test(raw) && raw.length >= 8 && /\d/.test(raw) && /[a-z]/i.test(raw) && !/[aeiouy]{1}[a-z]*[aeiouy]/i.test(raw)) return true;
  return false;
}
var DEFAULTS2 = {
  min_size: 150,
  max_size: 3200,
  z_from: 0,
  z_top: 2200,
  cut_height: 1200,
  gap: 60,
  codes: ITEM_CODES
};
var BUILDING = {
  upright: ["wall", "walls", "tuong", "vach", "partition", "door", "doors", "cua", "window", "windows", "column", "columns", "cot", "curtain wall"],
  flat: ["floor", "floors", "san", "slab", "ceiling", "ceilings", "tran", "beam", "beams", "dam", "roof", "mai"],
  stair: ["stair", "stairs", "staircase", "cau thang"]
};
var words = (text2) => ` ${fold(text2).replace(/[^a-z0-9]+/g, " ").trim()} `;
var hasWord = (text2, list) => {
  const t = words(text2);
  return list.some((w) => t.includes(` ${w} `));
};
var bare = (name) => fold(name).replace(/\bcua (hang|hieu|tiem)\b/g, " ");
function buildingName(text2, sx, sy, sz, thick = 600) {
  if (!text2) return false;
  const name = bare(text2);
  if (hasWord(name, BUILDING.upright) && sz >= 1800 && (Math.min(sx, sy) <= 400 || Math.max(sx, sy) >= 2500)) return true;
  if (hasWord(name, BUILDING.flat) && sz <= thick && Math.max(sx, sy) >= 1500) return true;
  return hasWord(name, BUILDING.stair) && sz >= 1500 && Math.max(sx, sy) >= 1500;
}
function codeOfName(name) {
  const m = String(name ?? "").trim().match(/^([A-Za-z]{2,3})[-_ ]?\d{1,3}(?=[\s\-_.:]|$)(.*)$/);
  return m && ARCH_CODES.includes(m[1].toUpperCase()) ? { code: m[1].toUpperCase(), rest: m[2] } : null;
}
function buildingCode(name, sx, sy, sz, pieces) {
  const c = codeOfName(name);
  if (!c || kindOfName(name)) return null;
  if (["FL", "GL", "CO", "EX", "PA"].includes(c.code)) {
    const what = wordKind(c.rest);
    if ((!what || what === "flat") && (pieces >= 2 || pieces === 1 && sz > 600 && Math.min(sx, sy) >= 1500)) return null;
  }
  return c.code;
}
function buildingTag(own2, tag, name, def, sx, sy, sz, maxSize) {
  if (!tag || kindOfName(name) || !buildingName(tag, sx, sy, sz, Math.max(sx, sy) > maxSize ? 600 : 150)) return false;
  if (sz <= 600) return true;
  return Math.min(sx, sy) <= (own2 ? 400 : 250) || !def.kids.length;
}
var KIND_WORDS = [
  ["glass", ["curtain wall", "curtain walls", "mat dung"]],
  ["curtain", ["curtain", "curtains", "blind", "blinds", "drape", "drapes", "rem", "man cua"]],
  ["glass", ["window", "windows", "cua so"]],
  ["door", ["door", "doors", "cua", "cua di"]],
  ["glass", ["glass", "glazing", "kinh"]],
  ["column", ["column", "columns", "cot"]],
  ["stair", BUILDING.stair],
  ["wall", ["wall", "walls", "tuong", "vach", "partition"]],
  ["flat", BUILDING.flat]
];
function wordKind(text2) {
  if (!text2) return null;
  const t = bare(text2);
  return KIND_WORDS.find(([, list]) => hasWord(t, list))?.[0] ?? null;
}
var CODE_KIND = { DR: "door", WN: "glass", GL: "glass", FL: "flat", CL: "flat", CO: "flat", SK: "wall", WL: "wall", PA: "wall", CU: "curtain", RF: "reference" };
function codeKind(code, text2) {
  const w = wordKind(text2);
  if (code === "GL") return w === "door" ? "door" : "glass";
  if (code === "WL" || code === "PA") return hasWord(bare(text2), ["vach kinh", "glass wall", "glass partition", "glazed partition", "glazed wall"]) ? "glass" : "wall";
  if (code === "CO") return w ?? "flat";
  return CODE_KIND[code] ?? w;
}
function buildingKind(name, tag, code) {
  const c = codeOfName(name);
  const n = c ? codeKind(c.code, c.rest) : wordKind(name);
  if (code === "CU" || code === "DR" || code === "WN") return CODE_KIND[code];
  if (code === "GL") return n === "door" ? "door" : "glass";
  return n ?? (code ? codeKind(code, tag) : wordKind(tag));
}
function wallUnit(name, tag, box) {
  const kind = ceilingKindOfName(name) ?? ceilingKindOfName(tag);
  return kind === "ac_unit" && Math.min(box[3] - box[0], box[4] - box[1]) <= 350 && !hasWord(`${name ?? ""} ${tag ?? ""}`, ["cassette", "am tran", "giau tran", "ap tran", "ceiling", "duct", "ducted", "ong gio", "fcu", "fan coil"]);
}
function matcher(list) {
  const pats = (list ?? []).map((s) => fold(s)).filter(Boolean);
  return (text2) => {
    const t = fold(text2) + " ";
    return pats.some((p) => t.includes(p));
  };
}
function fillBounds(tree, hidden) {
  const mark = new Uint8Array(tree.defs.length);
  (function open2(list) {
    for (const k of list) {
      const d = tree.defs[k.def];
      if (!d || mark[k.def] === 2) continue;
      mark[k.def] = 1;
      d.kids = d.kids.filter((c) => tree.defs[c.def] && mark[c.def] !== 1);
      open2(d.kids);
      mark[k.def] = 2;
    }
  })(tree.roots ?? []);
  const state = new Uint8Array(tree.defs.length);
  const of = (i) => {
    const d = tree.defs[i];
    if (state[i] || d.b !== void 0) return d.b;
    state[i] = 1;
    let b = d.ob ? d.ob.slice() : null;
    for (const k of d.kids) {
      if (k.hid && !hidden) continue;
      const kb = of(k.def);
      if (kb) b = boxJoin(b, boxOf(kb, k.t));
    }
    d.b = b;
    return b;
  };
  tree.defs.forEach((_, i) => of(i));
}
function defSig(tree, i, memo2) {
  if (memo2[i] !== void 0) return memo2[i];
  const d = tree.defs[i];
  memo2[i] = d.group ? `g:${d.nf}:${d.ne}:${(d.m || []).slice(4).map((v) => Math.round(v / 1e3)).join(",")}:${d.kids.map((k) => defSig(tree, k.def, memo2)).sort().join("|")}` : `c:${i}`;
  return memo2[i];
}
function findItems(tree, options = {}) {
  const o = { ...DEFAULTS2, ...Object.fromEntries(Object.entries(options).filter(([, v]) => v !== void 0 && v !== null)) };
  o.codes = o.codes.map((c) => String(c).toUpperCase());
  const codes = new Set(o.codes);
  const userWords = (o.exclude_names ?? []).map((w) => words(w).trim()).filter(Boolean);
  const excluded = (name) => !!name && hasWord(name, userWords);
  const wantName = o.names?.length ? matcher(o.names) : null;
  const wantTag = o.tags?.length ? matcher(o.tags) : null;
  const explicit = !!(wantName || wantTag);
  const zTop = o.z_from + o.z_top;
  fillBounds(tree, !!o.include_hidden);
  const sigs = [];
  const items = [];
  const building = [];
  const skipped = { hidden: 0, architecture: 0, excluded_name: 0, excluded: [], above: 0, below: 0, small: 0, large: [], loose_faces: 0, empty: 0 };
  const holders = [];
  const visible = (def) => def.kids.filter((k) => !k.hid || o.include_hidden);
  const piece = (b) => Math.max(b[3] - b[0], b[4] - b[1]) >= 350 && Math.min(b[3] - b[0], b[4] - b[1]) >= 120 && b[5] - b[2] >= 350;
  function holder(def, t, box) {
    const kids = visible(def).map((k) => ({ k, d: tree.defs[k.def] })).filter((x) => x.d.b);
    if (!kids.length) return false;
    const sx = box[3] - box[0], sy = box[4] - box[1], sz = box[5] - box[2];
    if (sz >= 2e3 && Math.min(sx, sy) >= 1e3) return "room";
    const boxes = kids.map((x) => boxOf(x.d.b, mul(t, x.k.t)));
    const own2 = def.ob ? boxOf(def.ob, t) : null;
    const by = new Map();
    kids.forEach((x, i) => {
      const s = defSig(tree, x.k.def, sigs);
      if (!by.has(s)) by.set(s, []);
      by.get(s).push(i);
    });
    const rep = new Set();
    for (const idx of by.values()) {
      if (idx.length < 2 || !idx.every((i) => piece(boxes[i]))) continue;
      if (idx.every((i) => idx.some((j) => j !== i && near(boxes[i], boxes[j], 5)))) continue;
      idx.forEach((i) => rep.add(i));
    }
    if (rep.size) {
      const rest = boxes.filter((_, i) => !rep.has(i));
      if (own2) rest.push(own2);
      let area = 0, covered = 0;
      for (const i of rep) {
        const b = boxes[i];
        area += (b[3] - b[0]) * (b[4] - b[1]);
        let best = 0;
        for (const r of rest) {
          if (r[2] < b[5] - 50) continue;
          best = Math.max(best, Math.max(0, Math.min(b[3], r[3]) - Math.max(b[0], r[0])) * Math.max(0, Math.min(b[4], r[4]) - Math.max(b[1], r[1])));
        }
        covered += best;
      }
      if (!(area > 0 && covered / area >= 0.5)) return "repeats";
    }
    const all = own2 ? [...boxes, own2] : boxes;
    const root = all.map((_, i) => i);
    const find = (i) => {
      while (root[i] !== i) i = root[i] = root[root[i]];
      return i;
    };
    for (let i = 0; i < all.length; i++) for (let j = i + 1; j < all.length; j++) if (near(all[i], all[j], o.gap)) root[find(i)] = find(j);
    const groups = new Map();
    all.forEach((b, i) => groups.set(find(i), boxJoin(groups.get(find(i)), b)));
    if ([...groups.values()].filter(piece).length >= 2) return "apart";
    return false;
  }
  function visit(k, pt, path2, depth, upName, upTag) {
    if (k.hid && !o.include_hidden) {
      skipped.hidden++;
      return;
    }
    const def = tree.defs[k.def];
    if (!def || !def.b) {
      skipped.empty++;
      return;
    }
    const t = mul(pt, k.t);
    const box = boxOf(def.b, t);
    const own2 = [k.name, def.group ? "" : def.name].find((n) => !junkName(n));
    const tag = k.tag && k.tag !== "Untagged" && k.tag !== "Layer0" ? k.tag : upTag;
    const code = tagCode(k.tag) || null;
    const here = [...path2, k.name || (def.group ? "" : def.name) || ""];
    const node2 = () => {
      const size = [box[3] - box[0], box[4] - box[1], box[5] - box[2]].map((v) => Math.round(v));
      return { id: k.id, def: k.def, t, path: here, name: own2 || upName || "", named: !!own2, source_name: k.name || (def.group ? "" : def.name) || "", tag: tag || null, code: code || tagCode(tag), box, size };
    };
    const down = (why2) => {
      const kids2 = visible(def);
      let loose;
      if (def.nf > 0 && def.ob && !explicit) {
        const lb = boxOf(def.ob, t);
        const lx = lb[3] - lb[0], ly = lb[4] - lb[1], lz = lb[5] - lb[2];
        if (Math.max(lx, ly) <= o.max_size && Math.max(lx, ly) >= o.min_size && lz >= 100 && lb[2] < zTop && lb[5] > o.z_from - 50) {
          items.push({ ...node2(), box: lb, size: [lx, ly, lz].map(Math.round), own_only: true, kind: "loose" });
          loose = "piece";
        } else {
          skipped.loose_faces += def.nf;
          loose = def.nf;
          building.push({ ...node2(), box: lb, own_only: true });
        }
      }
      if (why2) holders.push({ id: k.id, name: own2 || "", why: why2, pieces: kids2.length, loose_faces: loose });
      skipped.hidden += def.kids.length - kids2.length;
      for (const c of kids2) visit(c, t, here, depth + 1, own2 || upName, tag);
    };
    if (explicit) {
      const hit = wantName && (wantName(k.name) || !def.group && wantName(def.name)) || wantTag && wantTag(k.tag);
      if (hit) items.push({ ...node2(), kind: "named" });
      else down();
      return;
    }
    if (o.items === "as_given" && depth === 0) {
      items.push({ ...node2(), kind: "given" });
      return;
    }
    if (code === "EQ" && box[2] >= zTop && !wallUnit(own2, tag, box) && !(Number.isFinite(o.look) && box[5] - box[2] >= Math.min(box[3] - box[0], box[4] - box[1]))) {
      skipped.above++;
      return;
    }
    if (code && codes.has(code)) {
      items.push({ ...node2(), kind: "tag" });
      return;
    }
    if (code && ARCH_CODES.includes(code) && !codes.has(code)) {
      skipped.architecture++;
      building.push(node2());
      return;
    }
    const sx = box[3] - box[0], sy = box[4] - box[1], sz = box[5] - box[2];
    const shown = k.name || (def.group ? "" : def.name);
    const inner = () => visible(def).filter((c) => {
      const b = tree.defs[c.def]?.b;
      return b && piece(boxOf(b, mul(t, c.t)));
    }).length;
    const byCode = !code && codeOfName(shown) && buildingCode(shown, sx, sy, sz, inner());
    const byWord = !code && !byCode && (buildingName(shown, sx, sy, sz) && !(sz <= 600 && inner() > 0) || buildingTag(k.tag === tag, tag, shown, def, sx, sy, sz, o.max_size));
    if (excluded(shown) || byCode || byWord) {
      skipped.excluded_name++;
      if (skipped.excluded.length < 30) skipped.excluded.push({ id: k.id, name: shown || tag, size: [sx, sy, sz].map(Math.round) });
      if (byCode || byWord) building.push({ ...node2(), code: byCode || null });
      return;
    }
    if (box[2] >= zTop) {
      skipped.above++;
      return;
    }
    if (box[5] <= o.z_from - 50 || box[5] <= o.z_from + 1 && sz <= 100) {
      skipped.below++;
      return;
    }
    const kids = visible(def);
    if (Number.isInteger(o.depth)) {
      if (depth < o.depth && kids.length) {
        down();
        return;
      }
      if (Math.max(sx, sy, sz) < o.min_size) {
        skipped.small++;
        return;
      }
      items.push({ ...node2(), kind: "depth" });
      return;
    }
    if (Math.max(sx, sy) < o.min_size) {
      skipped.small++;
      return;
    }
    if ([sx, sy, sz].sort((p, q) => p - q)[1] <= 40) {
      skipped.small++;
      return;
    }
    if (Math.max(sx, sy) > o.max_size) {
      if (kids.length) {
        const parts = kids.map((c) => tree.defs[c.def]?.b && boxOf(tree.defs[c.def].b, mul(t, c.t))).filter(Boolean);
        if (!parts.some(piece) && sz >= 300 && sz <= 3e3 && Math.min(sx, sy) <= 1500) {
          items.push({ ...node2(), kind: "long" });
          return;
        }
        down("large");
        return;
      }
      if (sz >= 300 && sz <= 2400 && Math.min(sx, sy) <= 1500) {
        items.push({ ...node2(), kind: "long" });
        return;
      }
      skipped.large.push({ id: k.id, name: k.name || def.name || "", size: [sx, sy, sz].map(Math.round) });
      building.push(node2());
      return;
    }
    if (!kids.length) {
      if (def.nf + def.ne === 0) {
        skipped.empty++;
        return;
      }
      items.push({ ...node2(), kind: "leaf" });
      return;
    }
    const why = holder(def, t, box);
    if (why) down(why);
    else items.push({ ...node2(), kind: "assembly" });
  }
  for (const r of tree.roots ?? []) visit(r, ID, [], 0, "", null);
  let list = items;
  if (!explicit && o.items !== "as_given" && !Number.isInteger(o.depth)) {
    list = joinParts(tree, floorTiles(list, o, skipped), o);
  }
  if (o.within) {
    const [ax, ay, bx, by] = [Math.min(o.within[0], o.within[2]), Math.min(o.within[1], o.within[3]), Math.max(o.within[0], o.within[2]), Math.max(o.within[1], o.within[3])];
    const n = list.length;
    list = list.filter((i) => {
      const x = (i.box[0] + i.box[3]) / 2, y = (i.box[1] + i.box[4]) / 2;
      return x >= ax && x <= bx && y >= ay && y <= by;
    });
    skipped.outside = n - list.length;
  }
  if (skipped.large.length > 30) skipped.large = [...skipped.large.slice(0, 30), { more: skipped.large.length - 30 }];
  return { items: list, skipped, holders: holders.slice(0, 60), building, options: o };
}
function floorTiles(items, o, skipped) {
  const flat = items.filter((i) => i.kind !== "tag" && i.size[2] <= 40 && Math.abs(i.box[2] - o.z_from) <= 60 && Math.min(i.size[0], i.size[1]) >= 90);
  if (flat.length < 6) return items;
  const root = flat.map((_, i) => i);
  const find = (i) => {
    while (root[i] !== i) i = root[i] = root[root[i]];
    return i;
  };
  for (let i = 0; i < flat.length; i++) for (let j = i + 1; j < flat.length; j++) if (near(flat[i].box, flat[j].box, 8)) root[find(i)] = find(j);
  const count = new Map();
  flat.forEach((_, i) => count.set(find(i), (count.get(find(i)) ?? 0) + 1));
  const out = new Set(flat.filter((_, i) => count.get(find(i)) >= 6));
  if (out.size) skipped.floor_tiles = out.size;
  return items.filter((i) => !out.has(i));
}
function joinParts(tree, items, o) {
  const family = (i) => {
    if (i.kind === "tag" || !i.named || i.own_only) return null;
    const m = fold(i.name).match(/^(.*?[a-z].*?)[\s_#\-.]*\d+$/);
    const stem = m && m[1].replace(/[^a-z0-9]+/g, " ").trim();
    if (stem && kindOfName(i.name) && !/\b(component|part|mesh|object|obj|group|body|chi tiet)$/.test(stem)) return null;
    return stem && stem.replace(/ /g, "").length >= 6 ? `${stem}|${i.path.slice(0, -1).join(">")}` : null;
  };
  const by = new Map();
  items.forEach((it) => {
    const f = family(it);
    if (f) {
      if (!by.has(f)) by.set(f, []);
      by.get(f).push(it);
    }
  });
  const gone = new Set(), made = [];
  const over = (a, b) => {
    const w = Math.min(a[3], b[3]) - Math.max(a[0], b[0]), d = Math.min(a[4], b[4]) - Math.max(a[1], b[1]);
    return w > 0 && d > 0 ? w * d / Math.max(1, Math.min((a[3] - a[0]) * (a[4] - a[1]), (b[3] - b[0]) * (b[4] - b[1]))) : 0;
  };
  for (const list of by.values()) {
    if (list.length < 2 || new Set(list.map((i) => i.def)).size < 2) continue;
    const root = list.map((_, i) => i);
    const find = (i) => {
      while (root[i] !== i) i = root[i] = root[root[i]];
      return i;
    };
    for (let i = 0; i < list.length; i++) for (let j = i + 1; j < list.length; j++) {
      if (near(list[i].box, list[j].box, 5) && over(list[i].box, list[j].box) >= 0.25) root[find(i)] = find(j);
    }
    const sets = new Map();
    list.forEach((it, i) => {
      const r = find(i);
      if (!sets.has(r)) sets.set(r, []);
      sets.get(r).push(it);
    });
    for (const set of sets.values()) {
      if (set.length < 2) continue;
      const box = set.reduce((b, i) => boxJoin(b, i.box), null);
      const size = [box[3] - box[0], box[4] - box[1], box[5] - box[2]].map(Math.round);
      if (Math.max(size[0], size[1]) > o.max_size) continue;
      const def = tree.defs.length;
      tree.defs.push({
        name: "",
        group: true,
        nf: 0,
        ne: 0,
        ob: null,
        b: box,
        m: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        kids: set.map((i) => ({ id: i.id, def: i.def, name: i.source_name, tag: i.tag, mat: null, hid: false, t: i.t }))
      });
      set.forEach((i) => gone.add(i));
      made.push({ ...set[0], def, t: ID.slice(), box, size, name: "", named: false, kind: "parts", parts: set.length, ids: set.map((i) => i.id) });
    }
  }
  return made.length ? [...items.filter((i) => !gone.has(i)), ...made] : items;
}
function scopeTree(tree, ids) {
  const want = new Set(ids.map(Number));
  const roots = [], seen = new Set();
  (function walk(list, pt, depth) {
    if (depth > 60) return;
    for (const k of list) {
      const t = mul(pt, k.t);
      if (want.has(k.id)) {
        roots.push({ ...k, t });
        seen.add(k.id);
        continue;
      }
      const d = tree.defs[k.def];
      if (d) walk(d.kids, t, depth + 1);
    }
  })(tree.roots ?? [], ID, 0);
  const missing = [...want].filter((i) => !seen.has(i));
  return { tree: { ...tree, roots }, missing };
}
function pose(t) {
  const lx = Math.hypot(t[0], t[1], t[2]) || 1, ly = Math.hypot(t[3], t[4], t[5]) || 1, lz = Math.hypot(t[6], t[7], t[8]) || 1;
  const flat = Math.abs(t[2]) < 5e-4 * lx && Math.abs(t[5]) < 5e-4 * ly && Math.hypot(t[6], t[7]) < 5e-4 * lz && t[8] > 0;
  if (!flat) return { o: [t[9], t[10], t[11]], rot: 0, mirror: 1, R: t.slice(0, 9), tilted: true };
  const rot = Math.atan2(t[1], t[0]);
  const mirror = t[0] * t[4] - t[1] * t[3] < 0 ? -1 : 1;
  const c = Math.cos(rot), s = Math.sin(rot);
  const R = [];
  for (let k = 0; k < 3; k++) {
    const x = t[k * 3], y = t[k * 3 + 1];
    R.push(c * x + s * y, mirror * (-s * x + c * y), t[k * 3 + 2]);
  }
  return { o: [t[9], t[10], t[11]], rot, mirror, R, tilted: false };
}
var keyR = (R) => R.map((v) => Math.abs(v) < 5e-4 ? 0 : Math.round(v * 1e3) / 1e3).join(",");
function momMove(m, t) {
  const [n, sx, sy, sz, xx, xy, xz, yy, yz, zz] = m;
  const A = [[t[0], t[3], t[6]], [t[1], t[4], t[7]], [t[2], t[5], t[8]]];
  const b = [t[9], t[10], t[11]];
  const S = [[xx, xy, xz], [xy, yy, yz], [xz, yz, zz]];
  const s1 = [sx, sy, sz];
  const As = A.map((r) => r[0] * s1[0] + r[1] * s1[1] + r[2] * s1[2]);
  const AS = A.map((r) => [0, 1, 2].map((j) => r[0] * S[0][j] + r[1] * S[1][j] + r[2] * S[2][j]));
  const out = [n, As[0] + n * b[0], As[1] + n * b[1], As[2] + n * b[2]];
  for (let i = 0; i < 3; i++) for (let j = i; j < 3; j++) {
    const asat = AS[i][0] * A[j][0] + AS[i][1] * A[j][1] + AS[i][2] * A[j][2];
    out.push(asat + As[i] * b[j] + b[i] * As[j] + n * b[i] * b[j]);
  }
  return out;
}
function subtreeStats(tree, i, memo2, hidden) {
  if (memo2[i]) return memo2[i];
  const d = tree.defs[i];
  const m = (d.m && d.m.length === 10 ? d.m : [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).slice();
  let nf = d.nf, ne = d.ne;
  for (const k of d.kids) {
    if (k.hid && !hidden) continue;
    const s = subtreeStats(tree, k.def, memo2, hidden);
    const mm = momMove(s.m, k.t);
    for (let j = 0; j < 10; j++) m[j] += mm[j];
    nf += s.nf;
    ne += s.ne;
  }
  return memo2[i] = { m, nf, ne };
}
function invariants(st, R) {
  const m = momMove(st.m, [...R, 0, 0, 0]);
  const n = m[0];
  if (!n) return null;
  const mu = [m[1] / n, m[2] / n, m[3] / n];
  const cxx = m[4] / n - mu[0] * mu[0], cxy = m[5] / n - mu[0] * mu[1], cxz = m[6] / n - mu[0] * mu[2];
  const cyy = m[7] / n - mu[1] * mu[1], cyz = m[8] / n - mu[1] * mu[2], czz = m[9] / n - mu[2] * mu[2];
  const tr = cxx + cyy, det = cxx * cyy - cxy * cxy;
  const dd = Math.sqrt(Math.max(0, tr * tr / 4 - det));
  return { n, nf: st.nf, ne: st.ne, v: [Math.sqrt(Math.abs(tr / 2 + dd)), Math.sqrt(Math.abs(tr / 2 - dd)), Math.sqrt(Math.abs(czz)), Math.sqrt(Math.sqrt(cxz * cxz + cyz * cyz))], mu, axis: 0.5 * Math.atan2(2 * cxy, cxx - cyy), round: dd < 0.02 * (tr / 2 + 1e-9) };
}
var sameInv = (a, b) => a && b && a.n === b.n && a.nf === b.nf && a.ne === b.ne && a.v.every((x, i) => Math.abs(x - b.v[i]) <= 0.5 + 2e-3 * Math.max(x, b.v[i]));
function collectDefs(tree, i, hidden, out) {
  if (out.has(i)) return;
  out.add(i);
  for (const k of tree.defs[i].kids) if (!k.hid || hidden) collectDefs(tree, k.def, hidden, out);
}
function gather(tree, geos, defIndex, t, hidden, ownOnly = false) {
  const pts = [], tris = [], triFace = [], edges = [];
  let faces = 0;
  (function walk(i, m) {
    const g = geos[i] ?? geos[String(i)];
    if (g && g.p.length) {
      const base = pts.length / 3;
      for (let q = 0; q < g.p.length; q += 3) {
        const p = ap(m, g.p[q], g.p[q + 1], g.p[q + 2]);
        pts.push(p[0], p[1], p[2]);
      }
      let ti = 0;
      for (let f = 0; f < g.f.length; f++) for (let c = 0; c < g.f[f]; c++, ti += 3) {
        tris.push(base + g.t[ti], base + g.t[ti + 1], base + g.t[ti + 2]);
        triFace.push(faces + f);
      }
      for (let q = 0; q + 4 < g.e.length; q += 5) edges.push(base + g.e[q], base + g.e[q + 1], g.e[q + 2], g.e[q + 3] < 0 ? -1 : faces + g.e[q + 3], g.e[q + 4] < 0 ? -1 : faces + g.e[q + 4]);
      faces += g.f.length;
    }
    if (!ownOnly) {
      for (const k of tree.defs[i].kids) if (!k.hid || hidden) walk(k.def, mul(m, k.t));
    }
  })(defIndex, t);
  return { pts: Float64Array.from(pts), tris: Int32Array.from(tris), triFace: Int32Array.from(triFace), edges, faces };
}
function simplifyOpen(p, tol) {
  if (p.length <= 2) return p;
  const keep = new Uint8Array(p.length);
  keep[0] = keep[p.length - 1] = 1;
  const stack = [[0, p.length - 1]];
  while (stack.length) {
    const [a, b] = stack.pop();
    const ax = p[a][0], ay = p[a][1], dx = p[b][0] - ax, dy = p[b][1] - ay, l = Math.hypot(dx, dy) || 1e-9;
    let worst = -1, wd = tol;
    for (let i = a + 1; i < b; i++) {
      const d = dx || dy ? Math.abs((p[i][0] - ax) * dy - (p[i][1] - ay) * dx) / l : Math.hypot(p[i][0] - ax, p[i][1] - ay);
      if (d > wd) {
        wd = d;
        worst = i;
      }
    }
    if (worst > 0) {
      keep[worst] = 1;
      stack.push([a, worst], [worst, b]);
    }
  }
  return p.filter((_, i) => keep[i]);
}
function simplifyLoop(p, tol) {
  if (p.length <= 3) return p;
  let a = 0, b = 0, far = -1;
  for (let i = 0; i < p.length; i++) {
    const d = (p[i][0] - p[0][0]) ** 2 + (p[i][1] - p[0][1]) ** 2;
    if (d > far) {
      far = d;
      b = i;
    }
  }
  far = -1;
  for (let i = 0; i < p.length; i++) {
    const d = (p[i][0] - p[b][0]) ** 2 + (p[i][1] - p[b][1]) ** 2;
    if (d > far) {
      far = d;
      a = i;
    }
  }
  if (a > b) [a, b] = [b, a];
  const one = simplifyOpen(p.slice(a, b + 1), tol), two = simplifyOpen([...p.slice(b), ...p.slice(0, a + 1)], tol);
  return [...one.slice(0, -1), ...two.slice(0, -1)];
}
function dropCollinear(p, closed, eps) {
  const out = p.filter((q, i) => i === 0 || Math.hypot(q[0] - p[i - 1][0], q[1] - p[i - 1][1]) > 1e-6);
  if (closed && out.length > 1 && Math.hypot(out[0][0] - out[out.length - 1][0], out[0][1] - out[out.length - 1][1]) < 1e-6) out.pop();
  const tol = Math.max(eps, 1e-6);
  return closed ? simplifyLoop(out, tol) : simplifyOpen(out, tol);
}
var loopArea = (p) => {
  let a = 0;
  for (let i = 0; i < p.length; i++) {
    const q = p[(i + 1) % p.length];
    a += p[i][0] * q[1] - q[0] * p[i][1];
  }
  return a / 2;
};
var lineLen = (p, closed) => {
  let l = 0;
  for (let i = 1; i < p.length; i++) l += Math.hypot(p[i][0] - p[i - 1][0], p[i][1] - p[i - 1][1]);
  if (closed && p.length > 1) l += Math.hypot(p[0][0] - p[p.length - 1][0], p[0][1] - p[p.length - 1][1]);
  return l;
};
function joinSegments(segs, snap = 0.5) {
  const lines = new Map();
  for (const s of segs) {
    let dx = s[2] - s[0], dy = s[3] - s[1];
    const l = Math.hypot(dx, dy);
    if (l < snap) continue;
    if (dx < -1e-9 || Math.abs(dx) <= 1e-9 && dy < 0) {
      dx = -dx;
      dy = -dy;
    }
    const ang = Math.round(Math.atan2(dy, dx) * DEG / 0.25);
    const ux = dx / l, uy = dy / l;
    const off = Math.round((s[0] * -uy + s[1] * ux) / snap);
    const key = `${ang}:${off}`;
    if (!lines.has(key)) lines.set(key, []);
    const on = (ln2) => Math.abs(s[0] * -ln2.uy + s[1] * ln2.ux - ln2.d) <= snap && Math.abs(s[2] * -ln2.uy + s[3] * ln2.ux - ln2.d) <= snap;
    let ln = lines.get(key).find(on);
    if (!ln) lines.get(key).push(ln = { ux, uy, d: s[0] * -uy + s[1] * ux, iv: [] });
    const a = s[0] * ln.ux + s[1] * ln.uy, b = s[2] * ln.ux + s[3] * ln.uy;
    ln.iv.push(a < b ? [a, b] : [b, a]);
  }
  const merged = [];
  for (const ln of [...lines.values()].flat()) {
    ln.iv.sort((p, q) => p[0] - q[0]);
    let cur = ln.iv[0].slice();
    const put = () => merged.push([cur[0] * ln.ux - ln.d * ln.uy, cur[0] * ln.uy + ln.d * ln.ux, cur[1] * ln.ux - ln.d * ln.uy, cur[1] * ln.uy + ln.d * ln.ux]);
    for (let i = 1; i < ln.iv.length; i++) {
      if (ln.iv[i][0] <= cur[1] + snap) cur[1] = Math.max(cur[1], ln.iv[i][1]);
      else {
        put();
        cur = ln.iv[i].slice();
      }
    }
    put();
  }
  const id = (x, y) => `${Math.round(x / snap)},${Math.round(y / snap)}`;
  const at = new Map();
  merged.forEach((s, i) => {
    for (const k of [id(s[0], s[1]), id(s[2], s[3])]) {
      if (!at.has(k)) at.set(k, []);
      at.get(k).push(i);
    }
  });
  const used = new Uint8Array(merged.length);
  const out = [];
  const grow = (pts, from) => {
    let k = from;
    for (; ; ) {
      const here = at.get(k);
      if (!here || here.length !== 2) return false;
      const nx = here.find((i) => !used[i]);
      if (nx === void 0) return here.every((i) => used[i]) && k === id(pts[0][0], pts[0][1]);
      used[nx] = 1;
      const s = merged[nx];
      const fwd = id(s[0], s[1]) === k;
      const p = fwd ? [s[2], s[3]] : [s[0], s[1]];
      pts.push(p);
      k = id(p[0], p[1]);
      if (k === id(pts[0][0], pts[0][1])) return true;
    }
  };
  for (let i = 0; i < merged.length; i++) {
    if (used[i]) continue;
    used[i] = 1;
    const s = merged[i];
    const pts = [[s[0], s[1]], [s[2], s[3]]];
    let closed = grow(pts, id(s[2], s[3]));
    if (!closed) {
      pts.reverse();
      closed = grow(pts, id(pts[pts.length - 1][0], pts[pts.length - 1][1]));
    }
    if (closed && pts.length > 3) pts.pop();
    else closed = false;
    out.push({ points: pts, closed });
  }
  return out;
}
function unionOutlines(regions, { snap = 0.75, probe = 1, most = 4e4 } = {}) {
  const loops = [], loose = [];
  const X = [], Y = [], grid = new Map();
  const cellKey = (i, j) => i * 67108864 + j;
  const node2 = (x, y) => {
    const i = Math.floor(x / snap), j = Math.floor(y / snap);
    let best = -1, bd = snap;
    for (let a = i - 1; a <= i + 1; a++) for (let b = j - 1; b <= j + 1; b++) for (const k of grid.get(cellKey(a, b)) ?? []) {
      const d = Math.hypot(X[k] - x, Y[k] - y);
      if (d <= bd) {
        bd = d;
        best = k;
      }
    }
    if (best >= 0) return best;
    X.push(x);
    Y.push(y);
    const key = cellKey(i, j);
    if (!grid.has(key)) grid.set(key, []);
    grid.get(key).push(X.length - 1);
    return X.length - 1;
  };
  const pair = (a, b) => a < b ? a * 67108864 + b : b * 67108864 + a;
  const solid = [];
  let total = 0;
  for (const segs of regions) {
    const seen = new Set(), edges = [], deg = new Map();
    for (const s of segs) {
      const a = node2(s[0], s[1]), b = node2(s[2], s[3]);
      if (a === b || seen.has(pair(a, b))) continue;
      seen.add(pair(a, b));
      edges.push([a, b]);
      deg.set(a, (deg.get(a) ?? 0) + 1);
      deg.set(b, (deg.get(b) ?? 0) + 1);
    }
    if (edges.length < 3 || [...deg.values()].some((n) => n % 2)) {
      loose.push(...segs);
      continue;
    }
    const box = [Infinity, Infinity, -Infinity, -Infinity];
    for (const k of deg.keys()) {
      box[0] = Math.min(box[0], X[k]);
      box[1] = Math.min(box[1], Y[k]);
      box[2] = Math.max(box[2], X[k]);
      box[3] = Math.max(box[3], Y[k]);
    }
    solid.push({ edges, box });
    total += edges.length;
  }
  if (!solid.length) return { loops, loose };
  if (total > most) return { loops, loose: regions.flat() };
  const E = solid.flatMap((r) => r.edges);
  const size = 500, cells = new Map();
  const over = (e, f) => {
    const [a, b] = e;
    for (let i = Math.floor((Math.min(X[a], X[b]) - 1) / size); i <= Math.floor((Math.max(X[a], X[b]) + 1) / size); i++) {
      for (let j = Math.floor((Math.min(Y[a], Y[b]) - 1) / size); j <= Math.floor((Math.max(Y[a], Y[b]) + 1) / size); j++) f(cellKey(i, j));
    }
  };
  E.forEach((e, q) => over(e, (k) => {
    if (!cells.has(k)) cells.set(k, []);
    cells.get(k).push(q);
  }));
  const parts = new Map();
  const mark = new Int32Array(E.length).fill(-1);
  E.forEach((e, q) => {
    const [a, b] = e, dx = X[b] - X[a], dy = Y[b] - Y[a], l = Math.hypot(dx, dy);
    const cuts = [[0, a], [l, b]];
    over(e, (k) => {
      for (const o of cells.get(k)) {
        if (o === q || mark[o] === q) continue;
        mark[o] = q;
        const [c, d] = E[o];
        const side = (n) => ((X[n] - X[a]) * -dy + (Y[n] - Y[a]) * dx) / l;
        const along = (n) => ((X[n] - X[a]) * dx + (Y[n] - Y[a]) * dy) / l;
        const sc = side(c), sd = side(d);
        let touch = false;
        for (const [n, s] of [[c, sc], [d, sd]]) {
          if (Math.abs(s) > snap) continue;
          const t2 = along(n);
          if (t2 > 0 && t2 < l) cuts.push([t2, n]);
          touch = true;
        }
        if (touch || sc * sd > 0) continue;
        const u = sc / (sc - sd), x = X[c] + u * (X[d] - X[c]), y = Y[c] + u * (Y[d] - Y[c]);
        const t = ((x - X[a]) * dx + (y - Y[a]) * dy) / l;
        if (t > 0 && t < l) cuts.push([t, node2(x, y)]);
      }
    });
    cuts.sort((p, r) => p[0] - r[0]);
    for (let i = 1; i < cuts.length; i++) {
      const m = cuts[i - 1][1], n = cuts[i][1];
      if (m !== n) parts.set(pair(m, n), [m, n]);
    }
  });
  const inside = (x, y) => solid.some(({ edges, box }) => {
    if (x < box[0] || x > box[2] || y < box[1] || y > box[3]) return false;
    let odd = false;
    for (const [a, b] of edges) if (Y[a] > y !== Y[b] > y && x < X[a] + (y - Y[a]) / (Y[b] - Y[a]) * (X[b] - X[a])) odd = !odd;
    return odd;
  });
  const next = new Map();
  let count = 0;
  for (const [a, b] of parts.values()) {
    const dx = X[b] - X[a], dy = Y[b] - Y[a], l = Math.hypot(dx, dy);
    const mx = (X[a] + X[b]) / 2, my = (Y[a] + Y[b]) / 2, nx = -dy / l * probe, ny = dx / l * probe;
    const left = inside(mx + nx, my + ny), right = inside(mx - nx, my - ny);
    if (left === right) continue;
    const [from, to] = left ? [a, b] : [b, a];
    if (!next.has(from)) next.set(from, []);
    next.get(from).push({ from, to, used: false });
    count++;
  }
  for (const out of next.values()) for (const first of out) {
    if (first.used) continue;
    const pts = [];
    let e = first, closed = false;
    for (let i = 0; i <= count; i++) {
      e.used = true;
      pts.push([X[e.from], Y[e.from]]);
      const back = Math.atan2(Y[e.from] - Y[e.to], X[e.from] - X[e.to]);
      let best = null, turn = Infinity;
      for (const f of next.get(e.to) ?? []) {
        if (f.used && f !== first) continue;
        let t = back - Math.atan2(Y[f.to] - Y[f.from], X[f.to] - X[f.from]);
        while (t <= 1e-9) t += 2 * Math.PI;
        if (t < turn) {
          turn = t;
          best = f;
        }
      }
      if (best === first) {
        closed = true;
        break;
      }
      if (!best) {
        pts.push([X[e.to], Y[e.to]]);
        break;
      }
      e = best;
    }
    const flat = (i) => {
      const a = pts[(i + pts.length - 1) % pts.length], b = pts[i], c = pts[(i + 1) % pts.length];
      const l = Math.hypot(c[0] - a[0], c[1] - a[1]);
      return l > 0 && Math.abs((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) / l < 0.02;
    };
    if (closed) {
      for (let i = pts.length - 1; i >= 0 && pts.length > 3; i--) if (i < pts.length && flat(i)) pts.splice(i, 1);
    }
    if (closed && pts.length > 2) loops.push(pts);
    else for (let i = 1; i < pts.length; i++) loose.push([...pts[i - 1], ...pts[i]]);
  }
  return { loops, loose };
}
var DETAIL = { outline: { lines: 0, res: 384, seams: false }, normal: { lines: 120, res: 512, seams: false }, fine: { lines: 600, res: 768, seams: true } };
function buildSymbol(mesh, options = {}) {
  const d = DETAIL[options.detail] ?? DETAIL.normal;
  const maxLines = options.max_lines ?? d.lines;
  const { pts, tris, triFace, edges } = mesh;
  const np = pts.length / 3;
  const notes = [];
  let zmin = Infinity, zmax = -Infinity;
  for (let i = 2; i < pts.length; i += 3) {
    if (pts[i] < zmin) zmin = pts[i];
    if (pts[i] > zmax) zmax = pts[i];
  }
  if (!np) return { outlines: [], lines: [], cuts: [], box: [0, 0, 0, 0], z: [0, 0], notes: ["no geometry"] };
  const cutZ = Number.isFinite(options.cutZ) && zmax > options.cutZ + 1 && zmin < options.cutZ - 1 ? options.cutZ : null;
  if (Number.isFinite(options.cutZ) && zmin >= options.cutZ - 1) notes.push("above the cut plane: drawn whole");
  const T = [];
  const cutSegs = [];
  const P = (i) => [pts[i * 3], pts[i * 3 + 1], pts[i * 3 + 2]];
  for (let q = 0; q < tris.length; q += 3) {
    const v = [P(tris[q]), P(tris[q + 1]), P(tris[q + 2])];
    if (cutZ === null || v[0][2] <= cutZ && v[1][2] <= cutZ && v[2][2] <= cutZ) {
      T.push(...v[0], ...v[1], ...v[2]);
      continue;
    }
    if (v[0][2] >= cutZ && v[1][2] >= cutZ && v[2][2] >= cutZ) continue;
    const poly = [], hit = [];
    for (let i = 0; i < 3; i++) {
      const a = v[i], b = v[(i + 1) % 3];
      if (a[2] <= cutZ) poly.push(a);
      if ((a[2] - cutZ) * (b[2] - cutZ) < 0) {
        const u = (cutZ - a[2]) / (b[2] - a[2]);
        const x = [a[0] + u * (b[0] - a[0]), a[1] + u * (b[1] - a[1]), cutZ];
        poly.push(x);
        hit.push(x);
      }
    }
    for (let i = 1; i + 1 < poly.length; i++) T.push(...poly[0], ...poly[i], ...poly[i + 1]);
    if (hit.length === 2) cutSegs.push([hit[0][0], hit[0][1], hit[1][0], hit[1][1]]);
  }
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  const grow = (x, y) => {
    if (x < x0) x0 = x;
    if (x > x1) x1 = x;
    if (y < y0) y0 = y;
    if (y > y1) y1 = y;
  };
  for (let q = 0; q < T.length; q += 3) grow(T[q], T[q + 1]);
  const reach2 = T.length ? Math.max(x1 - x0, y1 - y0, 100) : Infinity;
  const fx0 = x0 - reach2, fy0 = y0 - reach2, fx1 = x1 + reach2, fy1 = y1 + reach2;
  const farOff = (a) => a[0] < fx0 || a[0] > fx1 || a[1] < fy0 || a[1] > fy1;
  let strays = 0;
  const top = cutZ ?? Infinity;
  const E = [];
  for (let q = 0; q < edges.length; q += 5) {
    let a = P(edges[q]), b = P(edges[q + 1]);
    if (a[2] > top && b[2] > top) continue;
    if (a[2] > top || b[2] > top) {
      if (a[2] > top) [a, b] = [b, a];
      const u = (top - a[2]) / (b[2] - a[2]);
      b = [a[0] + u * (b[0] - a[0]), a[1] + u * (b[1] - a[1]), top];
    }
    if (farOff(a) || farOff(b)) {
      strays++;
      continue;
    }
    grow(a[0], a[1]);
    grow(b[0], b[1]);
    E.push(a[0], a[1], a[2], b[0], b[1], b[2], q);
  }
  if (!Number.isFinite(x0)) return { outlines: [], lines: [], cuts: [], box: [0, 0, 0, 0], z: [zmin, zmax], notes: ["nothing below the cut plane"] };
  if (strays) notes.push(`${strays} loose edges far from the piece left out`);
  const ext = Math.max(x1 - x0, y1 - y0, 1);
  const cell = Math.max(Math.min(25, Math.max(1.5, ext / (options.res ?? d.res))), Math.sqrt((x1 - x0 + 1) * (y1 - y0 + 1) / 4e6));
  const pad = 2;
  const W = Math.ceil((x1 - x0) / cell) + 2 * pad + 1, Hh = Math.ceil((y1 - y0) / cell) + 2 * pad + 1;
  const ox = x0 - pad * cell, oy = y0 - pad * cell;
  const H = new Float32Array(W * Hh).fill(-1e30);
  const put = (i, j, z) => {
    if (i >= 0 && j >= 0 && i < W && j < Hh) {
      const k = j * W + i;
      if (z > H[k]) H[k] = z;
    }
  };
  const drawLine = (ax, ay, az, bx, by, bz) => {
    const n = Math.max(1, Math.ceil(Math.hypot(bx - ax, by - ay) / (cell * 0.5)));
    for (let s = 0; s <= n; s++) {
      const u = s / n;
      put(Math.floor((ax + u * (bx - ax) - ox) / cell), Math.floor((ay + u * (by - ay) - oy) / cell), az + u * (bz - az));
    }
  };
  for (let q = 0; q < T.length; q += 9) {
    const ax = T[q], ay = T[q + 1], az = T[q + 2], bx = T[q + 3], by = T[q + 4], bz = T[q + 5], cx = T[q + 6], cy = T[q + 7], cz = T[q + 8];
    const den = (by - cy) * (ax - cx) + (cx - bx) * (ay - cy);
    if (Math.abs(den) > 1e-9) {
      const i0 = Math.max(0, Math.floor((Math.min(ax, bx, cx) - ox) / cell)), i1 = Math.min(W - 1, Math.floor((Math.max(ax, bx, cx) - ox) / cell));
      const j0 = Math.max(0, Math.floor((Math.min(ay, by, cy) - oy) / cell)), j1 = Math.min(Hh - 1, Math.floor((Math.max(ay, by, cy) - oy) / cell));
      for (let j = j0; j <= j1; j++) {
        const y = oy + (j + 0.5) * cell;
        for (let i = i0; i <= i1; i++) {
          const x = ox + (i + 0.5) * cell;
          const l1 = ((by - cy) * (x - cx) + (cx - bx) * (y - cy)) / den, l2 = ((cy - ay) * (x - cx) + (ax - cx) * (y - cy)) / den, l3 = 1 - l1 - l2;
          if (l1 < -1e-9 || l2 < -1e-9 || l3 < -1e-9) continue;
          const z = l1 * az + l2 * bz + l3 * cz, k = j * W + i;
          if (z > H[k]) H[k] = z;
        }
      }
    }
    drawLine(ax, ay, az, bx, by, bz);
    drawLine(bx, by, bz, cx, cy, cz);
    drawLine(cx, cy, cz, ax, ay, az);
  }
  for (let q = 0; q < E.length; q += 7) drawLine(E[q], E[q + 1], E[q + 2], E[q + 3], E[q + 4], E[q + 5]);
  const trace = (mask2) => {
    const C = W + 1;
    const next = new Map();
    const add = (a, b) => {
      const l = next.get(a);
      if (l) l.push(b);
      else next.set(a, [b]);
    };
    for (let j = 0; j < Hh; j++) for (let i = 0; i < W; i++) {
      if (!mask2[j * W + i]) continue;
      if (j === 0 || !mask2[(j - 1) * W + i]) add(j * C + i, j * C + i + 1);
      if (i === W - 1 || !mask2[j * W + i + 1]) add(j * C + i + 1, (j + 1) * C + i + 1);
      if (j === Hh - 1 || !mask2[(j + 1) * W + i]) add((j + 1) * C + i + 1, (j + 1) * C + i);
      if (i === 0 || !mask2[j * W + i - 1]) add((j + 1) * C + i, j * C + i);
    }
    const loops2 = [];
    for (const [start, list] of next) {
      while (list.length) {
        const loop = [start];
        let prev = start, cur = list.pop();
        while (cur !== start) {
          loop.push(cur);
          const outs = next.get(cur);
          if (!outs || !outs.length) break;
          let pick2 = outs.length - 1;
          if (outs.length > 1) {
            const dx = cur % C - prev % C, dy = Math.floor(cur / C) - Math.floor(prev / C);
            pick2 = outs.findIndex((n) => dx * (Math.floor(n / C) - Math.floor(cur / C)) - dy * (n % C - cur % C) > 0);
            if (pick2 < 0) pick2 = outs.length - 1;
          }
          prev = cur;
          cur = outs.splice(pick2, 1)[0];
        }
        loops2.push(loop.map((c) => [ox + c % C * cell, oy + Math.floor(c / C) * cell]));
      }
    }
    return loops2;
  };
  const close = (mask2, r) => {
    const pass = (src, grow2) => {
      const tmp = new Uint8Array(W * Hh), dst = new Uint8Array(W * Hh);
      const want = grow2 ? 1 : 0;
      for (let j = 0; j < Hh; j++) for (let i = 0; i < W; i++) {
        let v = src[j * W + i];
        if (!grow2 && (i - r < 0 || i + r > W - 1)) v = 0;
        if (v !== want) {
          for (let k = Math.max(0, i - r); k <= Math.min(W - 1, i + r); k++) if (src[j * W + k] === want) {
            v = want;
            break;
          }
        }
        tmp[j * W + i] = v;
      }
      for (let j = 0; j < Hh; j++) for (let i = 0; i < W; i++) {
        let v = tmp[j * W + i];
        if (!grow2 && (j - r < 0 || j + r > Hh - 1)) v = 0;
        if (v !== want) {
          for (let k = Math.max(0, j - r); k <= Math.min(Hh - 1, j + r); k++) if (tmp[k * W + i] === want) {
            v = want;
            break;
          }
        }
        dst[j * W + i] = v;
      }
      return dst;
    };
    return pass(pass(mask2, true), false);
  };
  let mask = new Uint8Array(W * Hh);
  for (let k = 0; k < H.length; k++) mask[k] = H[k] > -1e29 ? 1 : 0;
  const minArea = Math.max(9 * cell * cell, (options.min_line ?? 0) ** 2);
  let loops = trace(mask).filter((l) => Math.abs(loopArea(l)) >= minArea);
  let merged = 0;
  const maxLoops = options.max_outlines ?? 24;
  const gaps = options.merge_gap > 0 ? [options.merge_gap] : loops.length > maxLoops ? [60, 150, 300] : [];
  for (const g of gaps) {
    const r = Math.max(1, Math.ceil(g / 2 / cell));
    const m2 = close(mask, Math.min(r, 60));
    const l2 = trace(m2).filter((l) => Math.abs(loopArea(l)) >= minArea);
    if (l2.length < loops.length) {
      loops = l2;
      mask = m2;
      merged = g;
    }
    if (loops.length <= maxLoops) break;
  }
  if (merged) notes.push(`parts closer than ${merged} mm are drawn as one outline`);
  const bucket = new Map();
  const bk = (x, y) => Math.floor((x - ox) / (2 * cell)) * 100003 + Math.floor((y - oy) / (2 * cell));
  const seen = (x, y) => {
    const k = bk(x, y);
    const l = bucket.get(k);
    if (l) l.push(x, y);
    else bucket.set(k, [x, y]);
  };
  for (let q = 0; q < T.length; q += 3) seen(T[q], T[q + 1]);
  for (let q = 0; q < E.length; q += 7) {
    seen(E[q], E[q + 1]);
    seen(E[q + 3], E[q + 4]);
  }
  const snapTo = (p) => {
    let best = null, bd = (1.5 * cell) ** 2;
    for (let dx = -1; dx <= 1; dx++) for (let dy = -1; dy <= 1; dy++) {
      const l = bucket.get(bk(p[0] + dx * 2 * cell, p[1] + dy * 2 * cell));
      if (!l) continue;
      for (let i = 0; i < l.length; i += 2) {
        const dd = (l[i] - p[0]) ** 2 + (l[i + 1] - p[1]) ** 2;
        if (dd < bd) {
          bd = dd;
          best = [l[i], l[i + 1], dd];
        }
      }
    }
    return best;
  };
  const fit = (loop) => {
    const n = loop.length;
    const anchors = [];
    for (let i = 0; i < n; i++) {
      const v = snapTo(loop[i]);
      if (!v) continue;
      const last = anchors[anchors.length - 1];
      if (last && last[1] === v[0] && last[2] === v[1]) {
        if (v[2] < last[3]) {
          last[0] = i;
          last[3] = v[2];
        }
      } else anchors.push([i, v[0], v[1], v[2]]);
    }
    if (anchors.length > 1 && anchors[0][1] === anchors[anchors.length - 1][1] && anchors[0][2] === anchors[anchors.length - 1][2]) anchors.pop();
    if (anchors.length < 2) return simplifyLoop(loop, cell * 1.05);
    const out = [];
    for (let k = 0; k < anchors.length; k++) {
      const A = anchors[k], B = anchors[(k + 1) % anchors.length];
      out.push([A[1], A[2]]);
      const run = [];
      for (let i = (A[0] + 1) % n; i !== B[0]; i = (i + 1) % n) run.push(loop[i]);
      const l = Math.hypot(B[1] - A[1], B[2] - A[2]);
      const off = (q) => l > 1e-9 ? Math.abs((q[0] - A[1]) * (B[2] - A[2]) - (q[1] - A[2]) * (B[1] - A[1])) / l : Math.hypot(q[0] - A[1], q[1] - A[2]);
      if (run.length && !run.every((q) => off(q) <= 1.6 * cell)) out.push(...simplifyOpen([[A[1], A[2]], ...run, [B[1], B[2]]], cell * 2).slice(1, -1));
    }
    return out;
  };
  const r1 = (v) => Math.round(v * 10) / 10;
  let outlines = loops.map((l) => {
    const p = dropCollinear(fit(l).map((q) => [Math.min(x1, Math.max(x0, q[0])), Math.min(y1, Math.max(y0, q[1]))]), true, 0.35 * cell);
    return { points: p.map((q) => [r1(q[0]), r1(q[1])]), closed: true, area: loopArea(p) };
  }).filter((o) => o.points.length >= 3 && Math.abs(o.area) >= minArea);
  outlines.sort((a, b) => Math.abs(b.area) - Math.abs(a.area));
  if (outlines.length > 2 * maxLoops) {
    notes.push(`${outlines.length - 2 * maxLoops} small outlines left out`);
    outlines = outlines.slice(0, 2 * maxLoops);
  }
  let lines = [];
  if (maxLines > 0 && edges.length) {
    const band = new Uint8Array(W * Hh);
    for (let j = 0; j < Hh; j++) for (let i = 0; i < W; i++) {
      const k = j * W + i;
      let edge = false;
      for (let dj = -1; dj <= 1 && !edge; dj++) for (let di = -1; di <= 1; di++) {
        const a = i + di, b = j + dj;
        if (a < 0 || b < 0 || a >= W || b >= Hh || mask[b * W + a] !== mask[k]) {
          edge = true;
          break;
        }
      }
      if (edge) band[k] = 1;
    }
    const want = new Map();
    for (let q = 0; q < edges.length; q += 5) {
      const a = edges[q], b = edges[q + 1];
      if (edges[q + 3] >= 0 || edges[q + 4] >= 0) want.set(a < b ? a * np + b : b * np + a, []);
    }
    for (let q = 0; q < tris.length; q += 3) for (let s = 0; s < 3; s++) {
      const a = tris[q + s], b = tris[q + (s + 1) % 3];
      const l = want.get(a < b ? a * np + b : b * np + a);
      if (l) l.push(triFace[q / 3], tris[q + (s + 2) % 3]);
    }
    const normalOf = (a, b, c) => {
      const ux = b[0] - a[0], uy = b[1] - a[1], uz = b[2] - a[2], vx = c[0] - a[0], vy = c[1] - a[1], vz = c[2] - a[2];
      let n = [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx];
      const l = Math.hypot(...n) || 1;
      n = n.map((x) => x / l);
      return n[2] < 0 ? n.map((x) => -x) : n;
    };
    const segs = [];
    for (let q = 0; q < E.length; q += 7) {
      const ax = E[q], ay = E[q + 1], az = E[q + 2], bx = E[q + 3], by = E[q + 4], bz = E[q + 5], e = E[q + 6];
      const len = Math.hypot(bx - ax, by - ay);
      if (len < cell * 0.5) continue;
      const flags = edges[e + 2];
      if (flags & 4) continue;
      const soft = (flags & 3) !== 0;
      const ia = edges[e], ib = edges[e + 1];
      const adj = want.get(ia < ib ? ia * np + ib : ib * np + ia) ?? [];
      let draw;
      if (adj.length < 4) draw = !soft || adj.length === 2;
      else {
        const A = P(ia), B = P(ib), c1 = P(adj[1]), c2 = P(adj[3]);
        const full = Math.hypot(B[0] - A[0], B[1] - A[1]) || 1e-9;
        const s1 = ((B[0] - A[0]) * (c1[1] - A[1]) - (B[1] - A[1]) * (c1[0] - A[0])) / full;
        const s2 = ((B[0] - A[0]) * (c2[1] - A[1]) - (B[1] - A[1]) * (c2[0] - A[0])) / full;
        const v1 = Math.abs(s1) < 0.05, v2 = Math.abs(s2) < 0.05;
        if (v1 && v2) draw = false;
        else if (v1 || v2 || s1 * s2 > 0) draw = true;
        else if (soft) draw = false;
        else {
          const n1 = normalOf(A, B, c1), n2 = normalOf(A, B, c2);
          const cos = n1[0] * n2[0] + n1[1] * n2[1] + n1[2] * n2[2];
          draw = cos < 0.94 || d.seams;
        }
      }
      if (!draw) continue;
      const n = Math.max(1, Math.ceil(len / cell));
      const tol = 1 + Math.abs(bz - az) / len * cell * 1.5;
      const st = new Uint8Array(n + 1);
      for (let q2 = 0; q2 < n; q2++) {
        const u = (q2 + 0.5) / n;
        const i = Math.floor((ax + u * (bx - ax) - ox) / cell), j = Math.floor((ay + u * (by - ay) - oy) / cell);
        const k = j * W + i;
        if (az + u * (bz - az) + tol >= H[k]) st[q2] = band[k] ? 2 : 1;
      }
      for (let q2 = 0; q2 < n; ) {
        if (st[q2] !== 2) {
          q2++;
          continue;
        }
        let e2 = q2;
        while (e2 < n && st[e2] === 2) e2++;
        if (e2 - q2 >= 6 || q2 === 0 && e2 === n) for (let x = q2; x < e2; x++) st[x] = 0;
        q2 = e2;
      }
      for (let q2 = 0; q2 < n; ) {
        if (!st[q2]) {
          q2++;
          continue;
        }
        let e2 = q2;
        while (e2 < n && st[e2]) e2++;
        let inside = false;
        for (let x = q2; x < e2; x++) if (st[x] === 1) {
          inside = true;
          break;
        }
        if (inside) segs.push([ax + q2 / n * (bx - ax), ay + q2 / n * (by - ay), ax + e2 / n * (bx - ax), ay + e2 / n * (by - ay)]);
        q2 = e2;
      }
    }
    const minLen = options.min_line ?? Math.max(8, 0.012 * ext);
    lines = joinSegments(segs).map((l) => ({ ...l, points: simplifyOpen(l.points, 0.2) })).map((l) => ({ ...l, length: lineLen(l.points, l.closed) })).filter((l) => l.length >= minLen);
    lines.sort((a, b) => b.length - a.length);
    if (merged && lines.length > maxLines) {
      notes.push(`${lines.length} detail lines left out (too many small parts)`);
      lines = [];
    }
    if (lines.length > maxLines) {
      notes.push(`${lines.length - maxLines} short detail lines left out`);
      lines = lines.slice(0, maxLines);
    }
    lines = lines.map((l) => ({ points: l.points.map((p) => [r1(p[0]), r1(p[1])]), closed: l.closed })).filter((l) => l.points.length >= 2);
  }
  let cuts = [];
  if (cutSegs.length) {
    cuts = joinSegments(cutSegs).map((l) => ({ ...l, length: lineLen(l.points, l.closed) })).filter((l) => l.length >= 2 * cell);
    cuts.sort((a, b) => b.length - a.length);
    const cap = Math.max(maxLines, 40);
    if (merged && cuts.length > cap) {
      notes.push(`${cuts.length} cut outlines left out (drawn as one outline)`);
      cuts = [];
    }
    if (cuts.length > cap) {
      notes.push(`${cuts.length - cap} small cut outlines left out`);
      cuts = cuts.slice(0, cap);
    }
    cuts = cuts.map((l) => ({ points: dropCollinear(l.points, l.closed, 0.2).map((p) => [r1(p[0]), r1(p[1])]), closed: l.closed })).filter((l) => l.points.length >= 2).map((l) => l.points.length < 3 ? { ...l, closed: false } : l);
  }
  if (cuts.length) {
    const near2 = (p, l) => {
      const m = l.points.length;
      for (let i = 0; i < (l.closed ? m : m - 1); i++) {
        const a = l.points[i], b = l.points[(i + 1) % m];
        const dx = b[0] - a[0], dy = b[1] - a[1], ll = dx * dx + dy * dy || 1e-9;
        const u = Math.max(0, Math.min(1, ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / ll));
        if (Math.hypot(p[0] - a[0] - u * dx, p[1] - a[1] - u * dy) <= 1) return true;
      }
      return false;
    };
    outlines = outlines.filter((o) => !cuts.some((c) => c.closed && o.points.every((p, i) => {
      const q = o.points[(i + 1) % o.points.length];
      return near2(p, c) && near2([(p[0] + q[0]) / 2, (p[1] + q[1]) / 2], c);
    })));
  }
  return { outlines: outlines.map(({ points }) => ({ points, closed: true })), lines, cuts, box: [x0, y0, x1, y1], z: [zmin, zmax], cut: cutZ, cell, notes, map: options.keep_map ? { W, Hh, ox, oy, cell, H } : void 0 };
}
function matchPose(A, B, ia, ib) {
  const na = A.length / 3, nb = B.length / 3;
  if (!na || na !== nb) return null;
  const size = Math.hypot(ia.v[0], ia.v[1]) || 1;
  const tol = 1.5 + 2e-3 * size;
  const gk = (x, y) => Math.floor(x / (2 * tol)) * 1000003 + Math.floor(y / (2 * tol));
  const gridOf = (S) => {
    const g = new Map();
    for (let i = 0; i < S.length; i += 3) {
      const k = gk(S[i], S[i + 1]);
      const l = g.get(k);
      if (l) l.push(i);
      else g.set(k, [i]);
    }
    return g;
  };
  const has = (g, S, x, y, z) => {
    for (let dx = -1; dx <= 1; dx++) for (let dy = -1; dy <= 1; dy++) {
      const l = g.get(gk(x + dx * 2 * tol, y + dy * 2 * tol));
      if (!l) continue;
      for (const i of l) if (Math.abs(S[i] - x) <= tol && Math.abs(S[i + 1] - y) <= tol && Math.abs(S[i + 2] - z) <= tol) return true;
    }
    return false;
  };
  const gA = gridOf(A), gB = gridOf(B);
  const check = (rot, mirror) => {
    const c = Math.cos(rot), s = Math.sin(rot);
    for (let i = 0; i < A.length; i += 3) {
      const x = A[i] - ia.mu[0], y = mirror * (A[i + 1] - ia.mu[1]);
      if (!has(gB, B, c * x - s * y + ib.mu[0], s * x + c * y + ib.mu[1], A[i + 2] - ia.mu[2] + ib.mu[2])) return false;
    }
    for (let i = 0; i < B.length; i += 3) {
      const u = B[i] - ib.mu[0], v = B[i + 1] - ib.mu[1];
      if (!has(gA, A, c * u + s * v + ia.mu[0], mirror * (-s * u + c * v) + ia.mu[1], B[i + 2] - ib.mu[2] + ia.mu[2])) return false;
    }
    return true;
  };
  const farthest = (S, mu, mirror, many) => {
    let best = 0;
    const r = new Float64Array(S.length / 3);
    for (let i = 0; i < r.length; i++) {
      r[i] = Math.hypot(S[i * 3] - mu[0], S[i * 3 + 1] - mu[1]);
      if (r[i] > best) best = r[i];
    }
    const out = [];
    for (let i = 0; i < r.length && out.length < (many ? 64 : 1); i++) if (r[i] >= best - tol) out.push(Math.atan2(mirror * (S[i * 3 + 1] - mu[1]), S[i * 3] - mu[0]));
    return best > 4 * tol ? out : [];
  };
  for (const mirror of [1, -1]) {
    const cand = [];
    if (!ia.round) {
      const f = ib.axis - mirror * ia.axis;
      cand.push(f, f + Math.PI);
    }
    const fa = farthest(A, ia.mu, mirror, false)[0];
    if (fa !== void 0) for (const fb of farthest(B, ib.mu, 1, true)) cand.push(fb - fa);
    if (!cand.length) cand.push(0);
    const tried = new Set();
    for (const f of cand) {
      const key = Math.round((f % (2 * Math.PI) + 2 * Math.PI) % (2 * Math.PI) * 2e3);
      if (tried.has(key)) continue;
      tried.add(key);
      if (check(f, mirror)) {
        const c = Math.cos(f), s = Math.sin(f);
        const mx = ia.mu[0], my = mirror * ia.mu[1];
        return { rot: f, mirror, d: [ib.mu[0] - (c * mx - s * my), ib.mu[1] - (s * mx + c * my), ib.mu[2] - ia.mu[2]] };
      }
    }
  }
  return null;
}
function asciiName(s, max = 31) {
  const t = String(s ?? "").normalize("NFD").replace(/[̀-ͯ]/g, "").replace(/đ/g, "d").replace(/Đ/g, "D").replace(/[^A-Za-z0-9$\-]+/g, "_").replace(/^_+|_+$/g, "").toUpperCase();
  return t.slice(0, max).replace(/_+$/, "");
}
var LAYERS = { FN: "A-FURN", DE: "A-FURN", JN: "A-FLOR-CASE", SN: "A-FLOR-FIXT", EQ: "A-EQPM", loose: "A-FURN", tall: "A-FLOR-CASE", cut: "A-FURN-CUT" };
var FAMILY = Object.fromEntries(Object.entries({
  seat: ["chair", "armchair", "stool", "bar_stool", "sofa"],
  table: ["table", "coffee_table", "side_table", "bar_table", "workstation", "table_top"],
  storage: ["cabinet", "tall_cabinet", "wall_cabinet", "pedestal", "shelf"],
  bed: ["bed"],
  plant: ["plant"],
  rug: ["rug"],
  lamp: ["lamp"]
}).flatMap(([family, kinds]) => kinds.map((k) => [k, family])));
async function lookUp(tree, fetch, options, geos = {}) {
  const widths = new Map(), hidden = !!options.include_hidden;
  let found = findCeiling(tree, options, widths);
  for (let turn = 0; turn < 5 && found.ask.length; turn++) {
    for (const { def, t } of found.ask) {
      if (widths.has(def)) continue;
      const need = new Set();
      collectDefs(tree, def, hidden, need);
      const miss = [...need].filter((i) => !(i in geos) && tree.defs[i].nf + tree.defs[i].ne > 0);
      if (miss.reduce((s, i) => s + tree.defs[i].nf, 0) > 2e5) {
        widths.set(def, 0);
        continue;
      }
      if (miss.length) Object.assign(geos, await fetch(miss));
      widths.set(def, stripWidth(gather(tree, geos, def, t, hidden)));
    }
    found = findCeiling(tree, options, widths);
  }
  return found;
}
async function planSymbols(tree, fetch, options = {}) {
  const above = !!options.ceiling;
  const geos = {};
  const found = above ? await lookUp(tree, fetch, options, geos) : findItems(tree, options);
  if (above) {
    if (options.building) found.building = findItems(tree, { z_from: options.z_from, cut_height: options.cut_height, include_hidden: options.include_hidden }).building;
  } else if (options.building && (options.names?.length || options.tags?.length)) {
    const ids = new Set(found.items.map((i) => i.id));
    found.building = findItems(tree, { ...options, names: void 0, tags: void 0 }).building.filter((p) => !ids.has(p.id));
  }
  const o = found.options;
  const hidden = !!o.include_hidden;
  const layers = { ...LAYERS, ...options.layers ?? {} };
  const labels = { ...options.labels ?? {} };
  let origin;
  if (Number.isFinite(options.look)) {
    origin = options.origin?.slice(0, 2);
    if (!origin) {
      const { right } = lookAlong(options.look);
      const along = (b) => [0, 1, 2, 3].map((i) => b[i & 1 ? 3 : 0] * right[0] + b[i & 2 ? 4 : 1] * right[1]);
      const left = found.items.length ? Math.min(...found.items.map((i) => Math.min(...along(i.box)))) : 0;
      origin = [Math.round(left * right[0]), Math.round(left * right[1])];
    }
  }
  const view = origin ? lookAlong(options.look, origin, o.z_from) : null;
  const notes = [];
  const cutWorld = options.cut === false || view || above ? null : o.z_from + o.cut_height;
  const stats = [];
  const groups = new Map();
  for (const it of found.items) {
    const ps = pose(view ? mul(view.V, it.t) : it.t);
    const cutLocal = cutWorld !== null && it.box[5] > cutWorld + 1 && it.box[2] < cutWorld - 1 ? Math.round(cutWorld - ps.o[2]) : null;
    const fit = above ? fitting(it, o.codes) : null;
    const key = `${it.def}${it.own_only ? "o" : ""}|${keyR(ps.R)}|${cutLocal ?? ""}|${fit ? `${fit.kind}|${fit.tag}` : ""}`;
    if (!groups.has(key)) groups.set(key, { def: it.def, own: !!it.own_only, R: ps.R, cutLocal, fit, members: [] });
    groups.get(key).members.push({ it, ps, q: null });
  }
  let list = [...groups.values()];
  const ownStats = (d) => ({ m: d.m && d.m.length === 10 ? d.m : [0, 0, 0, 0, 0, 0, 0, 0, 0, 0], nf: d.nf, ne: d.ne });
  for (const g of list) g.inv = invariants(g.own ? ownStats(tree.defs[g.def]) : subtreeStats(tree, g.def, stats, hidden), g.R);
  const maxFaces = options.max_faces ?? 3e6;
  let read = 0;
  const load = async (g) => {
    const need = new Set();
    if (g.own) need.add(g.def);
    else collectDefs(tree, g.def, hidden, need);
    const miss = [...need].filter((i) => !(i in geos) && tree.defs[i].nf + tree.defs[i].ne > 0);
    const faces = miss.reduce((s, i) => s + tree.defs[i].nf, 0);
    if (read + faces > maxFaces) return false;
    read += faces;
    for (let a = 0; a < miss.length; ) {
      let b = a, n = 0;
      while (b < miss.length && (b === a || n + tree.defs[miss[b]].nf <= 4e4)) n += tree.defs[miss[b++]].nf;
      Object.assign(geos, await fetch(miss.slice(a, b)));
      a = b;
    }
    return true;
  };
  const meshOf = (g) => gather(tree, geos, g.def, [...g.R, 0, 0, 0], hidden, g.own);
  if (options.match_geometry !== false) {
    const done = new Uint8Array(list.length);
    const keep = [];
    for (let i = 0; i < list.length; i++) {
      if (done[i]) continue;
      const a = list[i];
      keep.push(a);
      let ma = null;
      for (let j = i + 1; j < list.length; j++) {
        const b = list[j];
        if (done[j] || a.def === b.def && a.own === b.own && !above || !sameInv(a.inv, b.inv) || !sameFitting(a.fit, b.fit)) continue;
        if (a.cutLocal === null !== (b.cutLocal === null)) continue;
        if (!await load(a) || !await load(b)) continue;
        ma = ma ?? meshOf(a);
        const mb = meshOf(b);
        const q = matchPose(ma.pts, mb.pts, a.inv, b.inv);
        if (!q) continue;
        if (a.cutLocal !== null && Math.abs(b.cutLocal - q.d[2] - a.cutLocal) > 2) continue;
        for (const m of b.members) a.members.push({ ...m, q });
        joinFitting(a.fit, b.fit);
        done[j] = 1;
      }
    }
    list = keep;
  }
  const trim = !!view && options.trim_hidden !== false;
  list.sort((a, b) => b.members.length - a.members.length);
  const drawn = [];
  for (const g of list) {
    const first = g.members[0].it;
    let sym;
    const rectangle = (why) => {
      const d = tree.defs[g.def];
      const b = boxOf(g.own ? d.ob : d.b, [...g.R, 0, 0, 0]);
      return { outlines: [{ points: [[b[0], b[1]], [b[3], b[1]], [b[3], b[4]], [b[0], b[4]]], closed: true }], lines: [], cuts: [], box: [b[0], b[1], b[3], b[4]], z: [b[2], b[5]], notes: [why] };
    };
    const whole = await load(g);
    if (whole) {
      try {
        sym = buildSymbol(above ? upsideDown(meshOf(g)) : meshOf(g), { detail: options.detail, max_lines: options.max_lines, cutZ: g.cutLocal ?? void 0, merge_gap: options.merge_gap, keep_map: trim });
        if (sym.map) sym.map = keepDepth(sym.map, sym.z[1]);
      } catch (e) {
        sym = rectangle(`could not be drawn (${e.message}): its bounding rectangle is used`);
      }
    } else sym = rectangle("too many faces to read: drawn as its bounding rectangle (raise max_faces)");
    if (above && whole && sym.cell) sym.z = [-sym.z[1], -sym.z[0]];
    if (!sym.outlines.length && !sym.lines.length && !sym.cuts.length) {
      notes.push(`"${first.name || first.source_name || first.id}" has nothing to draw: left out`);
      continue;
    }
    const cx = Math.round((sym.box[0] + sym.box[2]) / 2), cy = Math.round((sym.box[1] + sym.box[3]) / 2);
    const names = new Map();
    for (const m of g.members) if (m.it.named) names.set(m.it.name, (names.get(m.it.name) ?? 0) + 1);
    const code = first.code && o.codes.includes(first.code) ? first.code : null;
    const given = [...new Set(g.members.flatMap((m) => [m.it.id, ...m.it.ids ?? []]).map((id) => labels[String(id)]).filter(Boolean))];
    const label = [...names.entries()].sort((a, b) => b[1] - a[1])[0]?.[0] ?? (code && first.tag ? first.tag : "");
    drawn.push({
      g,
      first,
      sym,
      cx,
      cy,
      code,
      label: label && !junkName(label) ? label : "",
      given,
      whole,
      borrowed: 0,
      size: [Math.round(sym.box[2] - sym.box[0]), Math.round(sym.box[3] - sym.box[1]), Math.round(sym.z[1] - sym.z[0])]
    });
  }
  const guessOf = (r) => {
    if (r.guess === void 0) {
      const up = pose(r.first.t);
      const kind = above && (ceilingKindOfName(r.first.tag) ?? ceilingKindOfName(r.first.name));
      if (above) r.guess = kind ? { kind, by: "name" } : ceilingKindOfSize(r.size, r.code) ? { kind: ceilingKindOfSize(r.size, r.code), by: "shape" } : null;
      else r.guess = r.whole ? guessPiece(partNames(tree, r.first, hidden), gather(tree, geos, r.g.def, [...up.R, 0, 0, 0], hidden, r.g.own), r.first.box[2] - o.z_from) ?? null : null;
    }
    return r.guess;
  };
  const familyOf = (r) => r.family ??= above ? kindAbove(r) ?? "any" : FAMILY[kindOfName(r.label) ?? guessOf(r)?.kind] ?? "any";
  const kindAbove = (r) => (CEILING_NAMES[r.g.fit.kind] ? r.g.fit.kind : null) ?? ceilingKindOfName(r.label) ?? (r.label && r.code !== "LT" && guessOf(r)?.by === "shape" ? null : guessOf(r)?.kind) ?? null;
  const tolerance = options.similar ?? 5;
  if (tolerance > 0) {
    let joined = 0;
    for (let i = 0; i < drawn.length; i++) {
      const a = drawn[i];
      if (!a) continue;
      for (let j = i + 1; j < drawn.length; j++) {
        const b = drawn[j];
        if (!b || a.code !== b.code || a.label && b.label && fold(a.label) !== fold(b.label) || !sameFitting(a.g.fit, b.g.fit)) continue;
        if (a.given.length && b.given.length && a.given[0] !== b.given[0]) continue;
        if (Math.abs(a.size[2] - b.size[2]) > tolerance || a.sym.cuts.length > 0 !== b.sym.cuts.length > 0) continue;
        const q = sameDrawing(a, b, Math.max(tolerance, 8e-3 * Math.max(a.size[0], a.size[1])), !!view);
        if (!q) continue;
        const [fa, fb] = [familyOf(a), familyOf(b)];
        if (fa !== fb && fa !== "any" && fb !== "any") continue;
        const [na, nb] = [a.g.members.length, b.g.members.length];
        for (const m of b.g.members) a.g.members.push({ ...m, near: { q, of: b } });
        joinFitting(a.g.fit, b.g.fit);
        if (fa === "any") a.family = fb;
        a.similar = (a.similar ?? 0) + nb;
        if (!a.given.length) a.given = b.given;
        if (a.label && !b.label) a.borrowed += nb;
        else if (b.label && !a.label) {
          a.label = b.label;
          a.borrowed = na;
        } else a.borrowed += b.borrowed;
        joined += b.g.members.length;
        drawn[j] = null;
      }
    }
    if (joined) notes.push(`${joined} pieces differ from another one by a few mm (${tolerance} mm, or 0.8% of the size) and share its symbol (similar=0 keeps them apart)`);
  }
  let symbols = [], instances = [], hiddenPieces;
  const unnamed = [], shapes = new Map();
  const vi = options.language === "vi";
  const suffix = view ? `_E${view.key}` : "";
  let serial = 0;
  const rows = drawn.filter(Boolean).sort((a, b) => b.g.members.length - a.g.members.length);
  const unique = (base, taken2) => {
    let n = base;
    for (let k = 2; taken2.has(n); k++) n = `${base.slice(0, 31 - `_${k}`.length)}_${k}`;
    taken2.add(n);
    return n;
  };
  const blockName = (r, text2) => `${asciiName(`${r.code && !fold(text2).startsWith(fold(r.code)) ? `${r.code}_` : ""}${text2}`, 26 - suffix.length) || `${r.code ?? "ITEM"}_${++serial}`}${suffix}`;
  const before = new Set();
  for (const r of rows) {
    const { first, code } = r;
    const size = r.own = view ? sizeOnPlan(tree, first) : r.size;
    r.tall = !above && (size[2] >= 1800 && Math.max(size[0], size[1]) >= 500 || first.kind === "long");
    const by = `${size[0]}X${size[1]}X${size[2]}`;
    r.neutral = asciiName(`${code ?? (r.tall ? "JOIN" : "ITEM")}_${by}`, 26) + suffix;
    r.shown = !r.label && options.guess !== false ? guessOf(r) : null;
    const what = r.shown ? `${code ? `${code}_` : ""}${(above ? CEILING_NAMES : PIECE_NAMES)[r.shown.kind][vi ? "vi" : "en"]}` : code ?? (r.tall ? "JOIN" : "ITEM");
    r.was = unique(r.label ? blockName(r, r.label) : `${asciiName(`${what}_${by}`, 26)}${suffix}`, before);
  }
  for (const k of Object.keys(labels)) {
    const base = trim && !before.has(k) ? k.match(/^(.+)_T\d+$/)?.[1] : null;
    const full = base && (before.has(base) ? base : k.length === 31 ? [...before].find((n) => n.startsWith(base)) : null);
    if (full) {
      labels[full] ??= labels[k];
      delete labels[k];
    }
  }
  for (const r of rows) r.call = r.given[0] ?? labels[r.was];
  const taken = new Set(rows.filter((r) => !r.call).map((r) => r.was));
  const known2 = new Set([...before, ...rows.flatMap((r) => r.g.members.flatMap((m) => [String(m.it.id), ...(m.it.ids ?? []).map(String)]))]);
  const unused = Object.keys(labels).filter((k) => !known2.has(k));
  if (unused.length) notes.push(`labels not used, no piece has this id and no symbol this name: ${unused.slice(0, 10).join(", ")}${unused.length > 10 ? ` and ${unused.length - 10} more` : ""}`);
  for (const r of rows) {
    if (r.given.length > 1) notes.push(`the pieces of ${r.was} are one symbol but got several labels (${r.given.slice(0, 4).join(", ")}): the first one is used`);
  }
  for (const r of rows) {
    const { g, first, sym, cx, cy, code, own: size, tall, neutral } = r;
    const label = r.call || r.label;
    const guess = label ? null : r.shown;
    const name = r.call ? unique(blockName(r, r.call), taken) : r.was;
    if (r.borrowed && !r.call) notes.push(`${r.borrowed} pieces without a name are drawn and named like "${label}" because they look the same (${name})`);
    const shift = (l, layer2) => ({ type: "polyline", points: l.points.map((p) => [Math.round((p[0] - cx) * 10) / 10, Math.round((p[1] - cy) * 10) / 10]), closed: !!l.closed, layer: layer2 });
    const entities = [...sym.outlines.map((l) => shift(l, "0")), ...sym.lines.map((l) => shift(l, "0")), ...sym.cuts.map((l) => shift(l, layers.cut))];
    const kind = above ? kindAbove(r) : void 0;
    const layer = above ? ceilingLayer(kind, code, options.layers) : layers[code] ?? (tall ? layers.tall : layers.loose);
    symbols.push({
      name,
      label: label || null,
      kind: kind ?? void 0,
      guess: label ? void 0 : guess?.kind,
      neutral_name: !label && guess ? neutral : void 0,
      count: g.members.length,
      size,
      base: [0, 0],
      layer,
      tag: first.tag,
      cut_at: g.cutLocal !== null && sym.cut != null ? Math.round(sym.cut - sym.z[0]) : null,
      outlines: sym.outlines.length,
      lines: sym.lines.length,
      cuts: sym.cuts.length,
      points: entities.reduce((n, e) => n + e.points.length, 0),
      similar: r.similar,
      notes: sym.notes.length ? sym.notes : void 0,
      entities
    });
    if (trim) shapes.set(name, { clear: seeThrough(r.label || first.tag), map: sym.map ? { ...sym.map, ox: sym.map.ox - cx, oy: sym.map.oy - cy } : null, thick: r.size[2] });
    for (const m of g.members) {
      const c0 = Math.cos(m.ps.rot), s0 = Math.sin(m.ps.rot);
      let rot = m.ps.rot, mir = m.ps.mirror, off = [0, 0, 0];
      if (m.q) {
        off = m.q.d;
        rot = m.ps.rot + m.ps.mirror * m.q.rot;
        mir = m.ps.mirror * m.q.mirror;
      }
      const own2 = m.near?.of ?? r;
      const c = Math.cos(rot), si = Math.sin(rot);
      const ax = m.ps.o[0] + c0 * off[0] - s0 * m.ps.mirror * off[1] + c * own2.cx - si * mir * own2.cy;
      const ay = m.ps.o[1] + s0 * off[0] + c0 * m.ps.mirror * off[1] + si * own2.cx + c * mir * own2.cy;
      if (m.near) {
        rot += mir * m.near.q.rot;
        mir *= m.near.q.mirror;
      }
      let deg = (rot * DEG % 360 + 360) % 360;
      deg = Math.round(deg * 1e3) / 1e3;
      if (deg === 360) deg = 0;
      const inst = {
        symbol: name,
        at: [Math.round(ax * 10) / 10, Math.round(ay * 10) / 10],
        rotation: deg,
        scale: [1, mir],
        mirror: mir < 0,
        z: view ? Math.round(m.it.box[2]) : Math.round(m.ps.o[2] + off[2] + own2.sym.z[0]),
        layer: !above && layers[m.it.code] && o.codes.includes(m.it.code) ? layers[m.it.code] : layer,
        tag: m.it.tag,
        size,
        id: m.it.id,
        source_name: m.it.source_name,
        path: m.it.path.filter(Boolean).join(" > "),
        found_by: m.it.kind
      };
      if (view) {
        inst.depth = Math.round(view.depth(m.it.box));
        inst.seen = [r.size[0], r.size[1]];
      } else if (m.ps.tilted) inst.tilted = true;
      if (m.it.ids) inst.parts = m.it.ids;
      if (m.near) inst.similar = true;
      instances.push(inst);
      if (above && Math.max(size[0], size[1]) > 1500) m.it.loops = entities.slice(0, sym.outlines.length).filter((e) => e.closed).map((e) => e.points.map(([x, y]) => {
        const w = inst.rotation * Math.PI / 180, v = y * inst.scale[1];
        return [inst.at[0] + Math.cos(w) * x - Math.sin(w) * v, inst.at[1] + Math.sin(w) * x + Math.cos(w) * v];
      }));
    }
    if (!label) unnamed.push({ symbol: name, count: g.members.length, size, guess: guess ? guess.kind : null, guess_by: guess?.by, tag: first.tag, ids: g.members.slice(0, 5).map((m) => m.it.id), path: first.path.filter(Boolean).join(" > ") || null });
  }
  if (view) instances.sort((a, b) => b.depth - a.depth);
  if (trim && instances.length > 1) {
    const t = trimHidden(symbols, instances, shapes);
    ({ symbols, instances } = t);
    for (const u of unnamed) if (!symbols.some((s) => s.name === u.symbol)) u.symbol = symbols.find((s) => s.of === u.symbol)?.name ?? u.symbol;
    if (t.trimmed) notes.push(`${t.trimmed} pieces are partly hidden by others: their blocks (NAME_T1, ...) hold only the lines in sight (trim_hidden=false draws every piece whole)`);
    if (t.hidden.length) {
      hiddenPieces = t.hidden;
      notes.push(`${t.hidden.length} pieces are wholly hidden by others and not drawn (hidden_pieces)`);
    }
  }
  let building;
  let ceiling;
  if (above) {
    ceiling = await drawCeiling(tree, found, load, geos, { layers: options.layers, hidden, items: found.items });
    notes.push(...ceiling.notes);
    delete ceiling.notes;
    if (found.opened.length) notes.push(`${found.opened.length} groups on a light or equipment tag hold several pieces, drawn one by one here; interior_takeoff counts such a group as one: tag the pieces, not the group`);
    if (found.skipped.low) notes.push("skipped.low: things without a name or a tag that hang lower than 2 m (pendant lamps? wall cabinets?). Name them, tag them LT, or pass their ids in entity_ids with items=as_given");
    if (found.skipped.above && found.skipped.above >= found.items.length) notes.push(`${found.skipped.above} things lie above the floor of the next storey, or more than ${o.z_top} mm above z_from = ${o.z_from}: if they belong to this ceiling, give z_top (the height of the storey)`);
  }
  if (options.building && !view) building = await planBuilding(tree, found.building, load, geos, { cutZ: o.z_from + (o.cut_height ?? DEFAULTS2.cut_height), z_from: o.z_from, hidden, layers, within: o.within });
  if (read) notes.push(`${read} faces read`);
  if (tree.loose_faces && !building && !above) notes.push(`${tree.loose_faces} faces lie outside any group or component: they are not pieces`);
  if (!above && found.skipped.above && found.skipped.above >= found.items.length) notes.push(`${found.skipped.above} things start more than ${o.z_top} mm above z_from = ${o.z_from}: if the floor is not at that level, give z_from`);
  return { symbols, instances, hidden_pieces: hiddenPieces, unnamed, building, ceiling, origin, skipped: found.skipped, holders: found.holders, notes, cut_height: cutWorld === null ? null : o.cut_height };
}
function fitting(it, codes) {
  const coded = it.code && codes.includes(it.code);
  const byName = ceilingKindOfName(it.name), byTag = ceilingKindOfName(it.tag);
  return { kind: (byName === "light" ? byTag ?? byName : byName ?? byTag) ?? (coded ? it.code : ""), tag: coded ? it.tag ?? "" : "" };
}
var sameFitting = (a, b) => !a || !b || (a.kind === b.kind || !a.kind || !b.kind) && (a.tag === b.tag || !a.tag || !b.tag);
var joinFitting = (a, b) => {
  if (a && b) {
    a.kind ||= b.kind;
    a.tag ||= b.tag;
  }
};
function seeThrough(name) {
  if (!name) return false;
  const t = ` ${String(name).normalize("NFC").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim()} `;
  return wordKind(name) === "glass" && !kindOfName(name) || / (vách|cabin|buồng) tắm | (vach|buong) tam kinh | cabin tam | tắm đứng /.test(t) || / shower /.test(t) && / (screen|screens|glass|cabin|cubicle|enclosure|door|doors|panel|partition|stall|box) /.test(t);
}
function sizeOnPlan(tree, it) {
  const d = tree.defs[it.def], b = boxOf(it.own_only ? d.ob : d.b, [...pose(it.t).R, 0, 0, 0]);
  return [b[3] - b[0], b[4] - b[1], b[5] - b[2]].map(Math.round);
}
function partNames(tree, it, hidden) {
  const area = (b) => Math.max(1, b[3] - b[0]) * Math.max(1, b[4] - b[1]);
  const all = area(it.box);
  const out = [];
  if (it.source_name) out.push({ name: it.source_name, share: 1 });
  let left = 400;
  (function walk(i, t, depth) {
    for (const k of tree.defs[i].kids) {
      if (k.hid && !hidden || left-- <= 0) continue;
      const d = tree.defs[k.def];
      if (!d?.b) continue;
      const kt = mul(t, k.t);
      const share = Math.min(1, area(boxOf(d.b, kt)) / all);
      for (const n of [k.name, d.group ? "" : d.name]) if (n) out.push({ name: n, share });
      if (depth < 4) walk(k.def, kt, depth + 1);
    }
  })(it.def, it.t, 0);
  return out.sort((a, b) => b.share - a.share);
}
function strokes(lines, cx, cy, step) {
  const pts = [], cells = new Map(), size = 60;
  const cell = (i, j) => i * 67108864 + j;
  const segs = [];
  for (const l of lines) {
    const n = l.points.length;
    for (let i = 0; i < (l.closed ? n : n - 1); i++) {
      const a = l.points[i], b = l.points[(i + 1) % n];
      const ax = a[0] - cx, ay = a[1] - cy, bx = b[0] - cx, by = b[1] - cy;
      const len = Math.hypot(bx - ax, by - ay), m = Math.max(1, Math.ceil(len / step));
      for (let q = 0; q < m; q++) pts.push([ax + (bx - ax) * (q + 0.5) / m, ay + (by - ay) * (q + 0.5) / m]);
      const id = segs.push([ax, ay, bx, by]) - 1;
      const w = Math.max(1, Math.ceil(len / size));
      let last = null;
      for (let q = 0; q <= w; q++) {
        const k = cell(Math.floor((ax + (bx - ax) * q / w) / size), Math.floor((ay + (by - ay) * q / w) / size));
        if (k === last) continue;
        last = k;
        if (!cells.has(k)) cells.set(k, []);
        cells.get(k).push(id);
      }
    }
  }
  const near2 = (x, y, tol) => {
    const i = Math.floor(x / size), j = Math.floor(y / size);
    for (let di = -1; di <= 1; di++) for (let dj = -1; dj <= 1; dj++) for (const id of cells.get(cell(i + di, j + dj)) ?? []) {
      const [ax, ay, bx, by] = segs[id];
      const dx = bx - ax, dy = by - ay, u = Math.max(0, Math.min(1, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy || 1e-9)));
      if (Math.hypot(x - ax - u * dx, y - ay - u * dy) <= tol) return true;
    }
    return false;
  };
  return { pts, near: near2 };
}
function sameDrawing(a, b, tol, upright = false) {
  const [aw, ad] = a.size, [bw, bd] = b.size;
  const turns = [];
  if (Math.abs(aw - bw) <= tol && Math.abs(ad - bd) <= tol) turns.push(...upright ? [0] : [0, 2]);
  if (!upright && Math.abs(aw - bd) <= tol && Math.abs(ad - bw) <= tol) turns.push(1, 3);
  if (!turns.length) return null;
  const step = Math.max(6, Math.max(aw, ad) / 80);
  const own2 = (r) => r.strokes ??= { edge: strokes([...r.sym.outlines, ...r.sym.cuts], r.cx, r.cy, step), inner: strokes(r.sym.lines, r.cx, r.cy, step) };
  const A = own2(a), B = own2(b);
  const lost = (from, to, f, most, t) => {
    let miss = 0;
    for (const p of from.pts) {
      const [x, y] = f(p);
      if (!to.near(x, y, t) && ++miss > most) return true;
    }
    return false;
  };
  const short = (r) => r.sym.notes.some((n) => /short detail lines/.test(n));
  const loose = short(a) && short(b) ? 0.15 : 0.02;
  for (const mirror of [1, -1]) for (const q of turns) {
    const c = [1, 0, -1, 0][q], s = [0, 1, 0, -1][q];
    const fwd = ([x, y]) => [c * x - s * mirror * y, s * x + c * mirror * y];
    const back = ([x, y]) => [c * x + s * y, mirror * (-s * x + c * y)];
    if (lost(A.inner, B.inner, fwd, loose * (A.edge.pts.length + A.inner.pts.length), tol) || lost(B.inner, A.inner, back, loose * (B.edge.pts.length + B.inner.pts.length), tol)) continue;
    if (lost(A.edge, B.edge, fwd, 0.01 * A.edge.pts.length, tol) || lost(B.edge, A.edge, back, 0.01 * B.edge.pts.length, tol)) continue;
    return { rot: q * Math.PI / 2, mirror };
  }
  return null;
}
function lookAlong(angle, origin = [0, 0], floor = 0) {
  const a = angle / DEG;
  const L = [Math.cos(a), Math.sin(a)].map((v) => Math.abs(v) < 1e-12 ? 0 : v);
  const right = [L[1], -L[0]];
  const V = [right[0], 0, -L[0], right[1], 0, -L[1], 0, 1, 0, -(origin[0] * right[0] + origin[1] * right[1]), -floor, 0];
  const deg = (Math.round(angle) % 360 + 360) % 360;
  return {
    V,
    right,
    key: { 0: "E", 90: "N", 180: "W", 270: "S" }[deg] ?? String(deg),
    // how far from the viewer the near side of a box is
    depth: (b) => Math.min(...[0, 1, 2, 3].map((i) => b[i & 1 ? 3 : 0] * L[0] + b[i & 2 ? 4 : 1] * L[1]))
  };
}
function smallestRect(points) {
  const p = points.slice().sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const half = (list) => {
    const out = [];
    for (const q of list) {
      while (out.length > 1) {
        const [a, b] = [out[out.length - 2], out[out.length - 1]];
        if ((b[0] - a[0]) * (q[1] - a[1]) - (b[1] - a[1]) * (q[0] - a[0]) > 1e-6) break;
        out.pop();
      }
      out.push(q);
    }
    return out.slice(0, -1);
  };
  const hull = [...half(p), ...half(p.reverse())];
  let best = null;
  for (let i = 0; i < hull.length; i++) {
    const a = hull[i], b = hull[(i + 1) % hull.length], l = Math.hypot(b[0] - a[0], b[1] - a[1]);
    if (l < 1) continue;
    const ux = (b[0] - a[0]) / l, uy = (b[1] - a[1]) / l;
    let s0 = Infinity, s1 = -Infinity, t0 = Infinity, t1 = -Infinity;
    for (const q of hull) {
      const s2 = q[0] * ux + q[1] * uy, t2 = q[1] * ux - q[0] * uy;
      s0 = Math.min(s0, s2);
      s1 = Math.max(s1, s2);
      t0 = Math.min(t0, t2);
      t1 = Math.max(t1, t2);
    }
    const area = (s1 - s0) * (t1 - t0);
    if (best && area > best.area * (1 - 1e-6)) continue;
    const s = (s0 + s1) / 2, t = (t0 + t1) / 2, along = s1 - s0 >= t1 - t0;
    let rot = Math.round((Math.atan2(uy, ux) * DEG + (along ? 0 : 90)) * 100) / 100;
    rot = (rot % 180 + 180) % 180;
    best = { area, c: [s * ux - t * uy, s * uy + t * ux], w: Math.max(s1 - s0, t1 - t0), d: Math.min(s1 - s0, t1 - t0), rot: Math.round(rot * 100) / 100 };
  }
  return best;
}
async function planBuilding(tree, parts, load, geos, o) {
  const { cutZ, hidden } = o;
  const layers = { wall: "A-WALL", column: "S-COLS", door: "A-DOOR", glass: "A-GLAZ", stair: "A-FLOR-STRS", curtain: "A-FURN", ...Object.fromEntries(Object.entries(o.layers ?? {}).filter(([k]) => ["wall", "column", "door", "glass", "stair", "curtain"].includes(k))) };
  const segs = { wall: [], column: [], door: [], glass: [], stair: [], curtain: [] };
  const cutSolids = { wall: [], column: [] };
  const openings = [];
  let unread = 0;
  const list = parts.slice();
  if (tree.top && tree.top.ob) {
    const def = tree.defs.length;
    tree.defs.push({ ref: 0, name: "", group: true, kids: [], ...tree.top, b: tree.top.ob });
    list.push({ id: null, def, t: ID, name: "", tag: null, code: null, box: tree.top.ob, own_only: true });
  }
  const inside = (b) => !o.within || b[0] <= Math.max(o.within[0], o.within[2]) && b[3] >= Math.min(o.within[0], o.within[2]) && b[1] <= Math.max(o.within[1], o.within[3]) && b[4] >= Math.min(o.within[1], o.within[3]);
  const crosses = (b) => b && b[2] < cutZ - 1 && b[5] > cutZ + 1 && inside(b);
  const section = (def, t, kind) => {
    const m = gather(tree, geos, def, t, hidden, true);
    const into = cutSolids[kind] ? [] : segs[kind];
    if (cutSolids[kind]) cutSolids[kind].push(into);
    for (let q = 0; q < m.tris.length; q += 3) {
      const hit = [];
      for (let i = 0; i < 3; i++) {
        const a = m.tris[q + i] * 3, b = m.tris[q + (i + 1) % 3] * 3;
        const za = m.pts[a + 2] - cutZ - 0.01, zb = m.pts[b + 2] - cutZ - 0.01;
        if (za * zb < 0) {
          const u = za / (za - zb);
          hit.push(m.pts[a] + u * (m.pts[b] - m.pts[a]), m.pts[a + 1] + u * (m.pts[b + 1] - m.pts[a + 1]));
        }
      }
      if (hit.length === 4) into.push(hit);
    }
  };
  const door = (i, t) => {
    const box = boxOf(tree.defs[i].b, t), h = box[5] - box[2];
    if (h < 1700 || h > 4200 || Math.max(box[3] - box[0], box[4] - box[1]) < 300 || Math.hypot(box[3] - box[0], box[4] - box[1]) > 4500) return null;
    const m = gather(tree, geos, i, t, hidden, false);
    const plan = [];
    for (const q of m.tris) plan.push([m.pts[q * 3], m.pts[q * 3 + 1]]);
    const r = smallestRect(plan);
    if (!r || r.w < 450 || r.w > 2600 || r.d > 450) return null;
    return { at: [Math.round(r.c[0] * 10) / 10, Math.round(r.c[1] * 10) / 10], rotation: r.rot, width: Math.round(r.w), thickness: Math.round(r.d), height: Math.round(h) };
  };
  for (const p of list) {
    if (!crosses(p.box)) continue;
    if (!await load({ def: p.def, own: !!p.own_only })) {
      unread++;
      continue;
    }
    (function walk(i, t, name, tag, code, kind, inDoor, depth, own2, id) {
      const d = tree.defs[i];
      if (!d?.b || depth > 40 || !crosses(boxOf(own2 ? d.ob : d.b, t))) return;
      kind = buildingKind(name, tag, code) ?? kind;
      if (kind === "flat" || kind === "reference") kind = depth ? "wall" : null;
      if (!kind) return;
      if (kind === "door" && !inDoor) {
        const f = door(i, t);
        if (f && f.thickness <= 15 && buildingKind(name) !== "door") kind = "glass";
        else if (f) {
          openings.push({ kind: "door", id: id ?? p.id, name: name || null, ...f });
          inDoor = true;
        }
      }
      if (d.nf) section(i, t, kind);
      if (own2) return;
      for (const k of d.kids) {
        if (k.hid && !hidden) continue;
        const kd = tree.defs[k.def];
        const own22 = k.tag && k.tag !== "Untagged" && k.tag !== "Layer0" ? k.tag : null;
        walk(k.def, mul(t, k.t), k.name || (kd?.group ? "" : kd?.name) || "", own22, tagCode(own22), kind, inDoor, depth + 1, false, k.id);
      }
    })(p.def, p.t, (p.named ? p.name : p.source_name) || "", p.tag, p.code, "wall", false, 0, !!p.own_only, p.id);
  }
  const entities = [];
  const r1 = (v) => Math.round(v * 10) / 10;
  for (const [kind, all] of Object.entries(segs)) {
    let whole = [];
    if (cutSolids[kind]) {
      const { loops, loose } = unionOutlines(cutSolids[kind].filter((r) => r.length));
      whole = loops.map((points) => ({ points, closed: true }));
      all.push(...loose);
    }
    for (const l of [...whole, ...all.length ? joinSegments(all) : []]) {
      if (lineLen(l.points, l.closed) < 20) continue;
      const pts = dropCollinear(l.points, l.closed, 0.2).map((q) => [r1(q[0]), r1(q[1])]);
      if (pts.length >= 2) entities.push({ type: "polyline", kind, points: pts, closed: l.closed && pts.length > 2, layer: layers[kind] });
    }
  }
  const doors = [];
  for (const d of openings.sort((a, b) => b.width - a.width)) {
    const a = d.rotation / DEG, c = Math.cos(a), s = Math.sin(a);
    const same = doors.find((e) => {
      const turn = Math.abs(e.rotation - d.rotation), dx = d.at[0] - e.at[0], dy = d.at[1] - e.at[1];
      if (Math.min(turn, 180 - turn) > 5 || Math.abs(-dx * s + dy * c) > 250) return false;
      return (e.width + d.width) / 2 - Math.abs(dx * c + dy * s) >= 0.5 * d.width;
    });
    if (same) {
      same.leaf = d.width;
      same.height = Math.max(same.height, d.height);
      same.thickness = Math.max(same.thickness, d.thickness);
      same.name ??= d.name;
    } else doors.push(d);
  }
  const lines = {};
  for (const e of entities) lines[e.kind] = (lines[e.kind] ?? 0) + 1;
  return { cut_at: cutZ, lines, openings: doors, entities, unread: unread || void 0 };
}
function toDxf(result) {
  const out = [];
  const w = (code, v) => {
    out.push(String(code), String(v));
  };
  const n = (v) => (Math.round(v * 1e3) / 1e3).toString();
  const layerMap = new Map([["0", "0"]]);
  const dxfLayer = (l) => {
    if (!layerMap.has(l)) {
      const a = asciiName(l);
      layerMap.set(l, a && a !== "0" && ![...layerMap.values()].includes(a) ? a : `LAYER_${layerMap.size}`);
    }
    return layerMap.get(l);
  };
  for (const s of result.symbols) for (const e of s.entities) dxfLayer(e.layer);
  for (const i of result.instances) dxfLayer(i.layer);
  const building = [...result.building?.entities ?? [], ...result.ceiling?.entities ?? []];
  for (const e of building) dxfLayer(e.layer);
  const heights = (result.ceiling?.levels ?? []).filter((l) => l.room >= 350);
  if (heights.length) dxfLayer(result.ceiling.level_layer);
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const i of result.instances) {
    const r = Math.hypot(i.size[0], i.size[1]) / 2;
    x0 = Math.min(x0, i.at[0] - r);
    y0 = Math.min(y0, i.at[1] - r);
    x1 = Math.max(x1, i.at[0] + r);
    y1 = Math.max(y1, i.at[1] + r);
  }
  for (const e of building) for (const p of e.points) {
    x0 = Math.min(x0, p[0]);
    y0 = Math.min(y0, p[1]);
    x1 = Math.max(x1, p[0]);
    y1 = Math.max(y1, p[1]);
  }
  if (!Number.isFinite(x0)) x0 = y0 = x1 = y1 = 0;
  w(0, "SECTION");
  w(2, "HEADER");
  w(9, "$ACADVER");
  w(1, "AC1009");
  w(9, "$INSBASE");
  w(10, 0);
  w(20, 0);
  w(30, 0);
  w(9, "$EXTMIN");
  w(10, n(x0));
  w(20, n(y0));
  w(30, 0);
  w(9, "$EXTMAX");
  w(10, n(x1));
  w(20, n(y1));
  w(30, 0);
  w(0, "ENDSEC");
  w(0, "SECTION");
  w(2, "TABLES");
  w(0, "TABLE");
  w(2, "LTYPE");
  w(70, 1);
  w(0, "LTYPE");
  w(2, "CONTINUOUS");
  w(70, 0);
  w(3, "Solid line");
  w(72, 65);
  w(73, 0);
  w(40, 0);
  w(0, "ENDTAB");
  w(0, "TABLE");
  w(2, "LAYER");
  w(70, layerMap.size);
  for (const [l, a] of layerMap) {
    w(0, "LAYER");
    w(2, a);
    w(70, 0);
    w(62, l === "0" ? 7 : /CUT/.test(l) ? 2 : /CASE/.test(l) ? 30 : 8);
    w(6, "CONTINUOUS");
  }
  w(0, "ENDTAB");
  w(0, "ENDSEC");
  const poly = (e) => {
    const layer = dxfLayer(e.layer);
    w(0, "POLYLINE");
    w(8, layer);
    w(66, 1);
    w(10, 0);
    w(20, 0);
    w(30, 0);
    w(70, e.closed ? 1 : 0);
    for (const p of e.points) {
      w(0, "VERTEX");
      w(8, layer);
      w(10, n(p[0]));
      w(20, n(p[1]));
      w(30, 0);
    }
    w(0, "SEQEND");
    w(8, layer);
  };
  w(0, "SECTION");
  w(2, "BLOCKS");
  for (const s of result.symbols) {
    w(0, "BLOCK");
    w(8, "0");
    w(2, s.name);
    w(70, 0);
    w(10, 0);
    w(20, 0);
    w(30, 0);
    w(3, s.name);
    for (const e of s.entities) poly(e);
    w(0, "ENDBLK");
    w(8, "0");
  }
  w(0, "ENDSEC");
  w(0, "SECTION");
  w(2, "ENTITIES");
  for (const e of building) poly(e);
  for (const l of heights) {
    w(0, "TEXT");
    w(8, dxfLayer(result.ceiling.level_layer));
    w(10, n(l.at[0]));
    w(20, n(l.at[1]));
    w(30, 0);
    w(40, 150);
    w(1, `+${l.height}${l.height_max ? `...+${l.height_max}` : ""}`);
    w(72, 1);
    w(11, n(l.at[0]));
    w(21, n(l.at[1]));
    w(31, 0);
    w(73, 2);
  }
  for (const i of result.instances) {
    w(0, "INSERT");
    w(8, dxfLayer(i.layer));
    w(2, i.symbol);
    w(10, n(i.at[0]));
    w(20, n(i.at[1]));
    w(30, 0);
    w(41, i.scale[0]);
    w(42, i.scale[1]);
    w(43, 1);
    w(50, n(i.rotation));
  }
  w(0, "ENDSEC");
  w(0, "EOF");
  return out.join("\r\n") + "\r\n";
}

var DIGITS = {
  // 5 x 7, one number per row
  0: [14, 17, 19, 21, 25, 17, 14],
  1: [4, 12, 4, 4, 4, 4, 14],
  2: [14, 17, 1, 2, 4, 8, 31],
  3: [31, 2, 4, 2, 1, 17, 14],
  4: [2, 6, 10, 18, 31, 2, 2],
  5: [31, 16, 30, 1, 1, 17, 14],
  6: [6, 8, 16, 30, 17, 17, 14],
  7: [31, 1, 2, 4, 8, 8, 8],
  8: [14, 17, 17, 14, 17, 17, 14],
  9: [14, 17, 17, 15, 1, 2, 12]
};
var INK = [25, 25, 25];
var DETAIL2 = [120, 125, 190];
var CUT = [205, 40, 40];
var TAG = [0, 95, 150];
var BUILDING2 = { wall: [150, 150, 150], column: [150, 150, 150], door: [170, 105, 45], glass: [60, 150, 190], stair: [165, 165, 165], ceiling: [140, 140, 150] };
function placed(points, inst) {
  const a = inst.rotation * Math.PI / 180, c = Math.cos(a), s = Math.sin(a), sx = inst.scale[0], sy = inst.scale[1];
  return points.map(([x, y]) => [inst.at[0] + c * x * sx - s * y * sy, inst.at[1] + s * x * sx + c * y * sy]);
}
function drawPreview(result, { max_size: maxSize = 1400, labels = true, fill = false, ground = false } = {}) {
  const shapes = [], tags = [];
  for (const e of [...result.building?.entities ?? [], ...result.ceiling?.entities ?? []]) shapes.push({ pts: e.closed ? [...e.points, e.points[0]] : e.points, ink: BUILDING2[e.kind] ?? BUILDING2.wall });
  (result.boxes ?? []).forEach((b, i) => {
    shapes.push({ pts: [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]], [b[0], b[1]]], ink: INK });
    tags.push([(b[0] + b[2]) / 2, (b[1] + b[3]) / 2, i + 1]);
  });
  const symbols = new Map((result.symbols ?? []).map((s, i) => [s.name, { s, no: s.no ?? i + 1 }]));
  for (const inst of result.instances ?? []) {
    const { s, no } = symbols.get(inst.symbol) ?? {};
    if (!s) continue;
    s.entities.forEach((e, k) => {
      const pts = placed(e.points, inst);
      if (e.closed) pts.push(pts[0]);
      const outline = k < s.outlines;
      shapes.push({ pts, ink: outline ? INK : k < s.outlines + s.lines ? DETAIL2 : CUT, fill: fill && outline && e.closed });
    });
    const mid = inst.mid ?? inst.at;
    if (fill) shapes.push({ pts: [mid], tag: no });
    else tags.push([mid[0], mid[1], no]);
  }
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const p of shapes) for (const [x, y] of p.pts) {
    if (x < x0) x0 = x;
    if (x > x1) x1 = x;
    if (y < y0) y0 = y;
    if (y > y1) y1 = y;
  }
  if (!(x1 >= x0)) return null;
  if (ground) {
    y0 = Math.min(y0, 0);
    shapes.unshift({ pts: [[x0 - 200, 0], [x1 + 200, 0]], ink: [150, 150, 150] });
    x0 -= 200;
    x1 += 200;
  }
  const SS = 2, pad = 14;
  const sc = Math.min((maxSize - 2 * pad) / Math.max(x1 - x0, 1), (maxSize - 2 * pad) / Math.max(y1 - y0, 1));
  // Floating-point multiplication can overshoot the exact fit by one ulp.
  const W = Math.min(maxSize, Math.max(64, Math.ceil((x1 - x0) * sc) + 2 * pad));
  const H = Math.min(maxSize, Math.max(48, Math.ceil((y1 - y0) * sc) + 2 * pad));
  const w = W * SS, h = H * SS;
  const big = new Uint8Array(w * h * 3).fill(255);
  const px = (x, y, c) => {
    if (x >= 0 && y >= 0 && x < w && y < h) {
      const k = (y * w + x) * 3;
      big[k] = c[0];
      big[k + 1] = c[1];
      big[k + 2] = c[2];
    }
  };
  const X = (x) => (pad + (x - x0) * sc) * SS, Y = (y) => (H - pad - (y - y0) * sc) * SS;
  const line = (ax, ay, bx, by, c) => {
    const n = Math.max(1, Math.ceil(Math.max(Math.abs(bx - ax), Math.abs(by - ay))));
    const flat = Math.abs(bx - ax) >= Math.abs(by - ay);
    for (let i = 0; i <= n; i++) {
      const x = Math.round(ax + (bx - ax) * i / n), y = Math.round(ay + (by - ay) * i / n);
      px(x, y, c);
      if (flat) px(x, y + 1, c);
      else px(x + 1, y, c);
    }
  };
  const flood = (pts) => {
    const q = pts.map(([x, y]) => [X(x), Y(y)]);
    let lo = Infinity, hi = -Infinity;
    for (const p of q) {
      lo = Math.min(lo, p[1]);
      hi = Math.max(hi, p[1]);
    }
    for (let y = Math.max(0, Math.ceil(lo)); y <= Math.min(h - 1, Math.floor(hi)); y++) {
      const xs = [];
      for (let i = 0; i + 1 < q.length; i++) {
        const [a, b] = [q[i], q[i + 1]];
        if (a[1] <= y !== b[1] <= y) xs.push(a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]));
      }
      xs.sort((a, b) => a - b);
      for (let i = 0; i + 1 < xs.length; i += 2) for (let x = Math.max(0, Math.ceil(xs[i])); x <= Math.min(w - 1, xs[i + 1]); x++) px(x, y, [255, 255, 255]);
    }
  };
  const u = SS;
  const number4 = (tx, ty, no, used) => {
    const text2 = String(no), tw = (text2.length * 6 - 1) * u, th = 7 * u;
    const ox = Math.round(X(tx) - tw / 2), oy = Math.round(Y(ty) - th / 2);
    if (used?.some((r) => ox < r[2] && ox + tw > r[0] && oy < r[3] && oy + th > r[1])) return;
    used?.push([ox - 2 * u, oy - 2 * u, ox + tw + 2 * u, oy + th + 2 * u]);
    for (let y = oy - u; y < oy + th + u; y++) for (let x = ox - u; x < ox + tw + u; x++) px(x, y, [255, 255, 255]);
    [...text2].forEach((ch, i) => DIGITS[ch]?.forEach((row, r) => {
      for (let c = 0; c < 5; c++) if (row & 16 >> c) for (let a = 0; a < u; a++) for (let b = 0; b < u; b++) px(ox + (i * 6 + c) * u + a, oy + r * u + b, TAG);
    }));
  };
  for (const s of shapes) {
    if (s.tag) {
      if (labels) number4(s.pts[0][0], s.pts[0][1], s.tag);
      continue;
    }
    if (s.fill) flood(s.pts);
    for (let i = 1; i < s.pts.length; i++) line(X(s.pts[i - 1][0]), Y(s.pts[i - 1][1]), X(s.pts[i][0]), Y(s.pts[i][1]), s.ink);
  }
  if (labels) {
    const used = [];
    for (const [x, y, no] of tags) number4(x, y, no, used);
  }
  const out = new Uint8Array(W * H * 3);
  for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) for (let c = 0; c < 3; c++) {
    let sum = 0;
    for (let b = 0; b < SS; b++) for (let a = 0; a < SS; a++) sum += big[((y * SS + b) * w + x * SS + a) * 3 + c];
    out[(y * W + x) * 3 + c] = Math.round(sum / (SS * SS));
  }
  return { png: {pixels:out, width:W, height:H}, width: W, height: H };
}
