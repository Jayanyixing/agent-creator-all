// Adapted from SketchUp MCP 1.10.0, Copyright (c) 2026 Khuong Doan. MIT, see ../assets/LICENSE.
var TAG_STANDARD = {
  FL: { en: "Floor finishes", vi: "S\xE0n", measure: "plan_area", facing: "up", color: "#b5835a" },
  SK: { en: "Skirting", vi: "Len ch\xE2n t\u01B0\u1EDDng", measure: "length", color: "#7a5230" },
  WL: { en: "Wall finishes", vi: "T\u01B0\u1EDDng ho\xE0n thi\u1EC7n", measure: "wall_area", reveals: true, color: "#d9c39a" },
  PA: { en: "Partitions", vi: "V\xE1ch ng\u0103n", measure: "wall_area", color: "#a6a6a6" },
  CL: { en: "Ceilings", vi: "Tr\u1EA7n", measure: "plan_area", facing: "down", color: "#9cc3e6" },
  CO: { en: "Cornices and trims", vi: "Ph\xE0o ch\u1EC9", measure: "length", color: "#5b8fc7" },
  DR: { en: "Doors", vi: "C\u1EEDa \u0111i", measure: "count", color: "#8e5ea2" },
  WN: { en: "Windows", vi: "C\u1EEDa s\u1ED5", measure: "count", color: "#4f86c6" },
  GL: { en: "Glass partitions", vi: "V\xE1ch k\xEDnh", measure: "wall_area", color: "#7fd1d8" },
  JN: { en: "Built-in joinery", vi: "\u0110\u1ED3 g\u1ED7 \u0111\xF3ng t\u1EA1i ch\u1ED7", measure: "count", color: "#d9822b" },
  FN: { en: "Loose furniture", vi: "N\u1ED9i th\u1EA5t r\u1EDDi", measure: "count", color: "#e3a857" },
  LT: { en: "Lighting", vi: "\u0110\xE8n", measure: "count", color: "#f2d43d" },
  SN: { en: "Sanitary ware", vi: "Thi\u1EBFt b\u1ECB v\u1EC7 sinh", measure: "count", color: "#3fb6a8" },
  EQ: { en: "Equipment and appliances", vi: "Thi\u1EBFt b\u1ECB", measure: "count", color: "#7f8c8d" },
  CU: { en: "Curtains and blinds", vi: "R\xE8m", measure: "elevation_area", color: "#c0504d" },
  DE: { en: "Decor and accessories", vi: "Trang tr\xED", measure: "count", color: "#5aa55a" },
  EX: { en: "Existing structure", vi: "K\u1EBFt c\u1EA5u hi\u1EC7n tr\u1EA1ng", measure: "volume", color: "#595959" },
  RF: { en: "Reference (not measured)", vi: "Tham chi\u1EBFu (kh\xF4ng t\xEDnh)", measure: null, color: "#c8c8c8" }
};
var EXCLUDED_CODES = ["RF"];
var VI_CHARS = /[ơưạảấầẩẫậắằẳẵặẹẻẽếềểễệỉịọỏốồổỗộớờởỡợụủứừửữựỳỵỷỹ]/i;
function tagCode2(name) {
  const m = String(name ?? "").replace(/^[ \t\r\n\f\v]+|[ \t\r\n\f\v]+$/g, "").match(/^([A-Za-z]{2,3})(?:[-_ ]?(\d{1,3}))?(?=[ \t\r\n\f\v\-_.:]|$)/);
  if (!m) return {};
  const code = m[1].toUpperCase();
  return m[2] ? { code, num: Number(m[2]), codeNN: `${code}-${m[2].padStart(2, "0")}` } : { code };
}
function shade(hex, n) {
  const f = [0, 0.3, -0.25, 0.5, -0.4, 0.15, -0.12, 0.65][(Math.max(1, n) - 1) % 8];
  return [1, 3, 5].map((i) => {
    const v = parseInt(hex.slice(i, i + 2), 16);
    return Math.round(f >= 0 ? v + (255 - v) * f : v * (1 + f));
  });
}
function tagStyle(name, language) {
  const { code, num } = tagCode2(name);
  const cat = code && TAG_STANDARD[code];
  if (!cat) return void 0;
  const lang = language || (looksVietnamese([name]) ? "vi" : "en");
  return { folder: `${code} ${cat[lang]}`, folder_code: code, color: shade(cat.color, num || 1) };
}
function looksVietnamese(texts) {
  return texts.some((t) => {
    const s = String(t || "").normalize("NFC");
    return VI_CHARS.test(s) || /(^|[\s,.-])(phòng|khách|nhà|đá|đèn)(?=$|[\s,.-])/i.test(s);
  });
}
function roomTagStyles(a, language) {
  const tags = [
    a.floor,
    a.walls,
    a.ceiling,
    a.skirting,
    ...a.openings || [],
    ...Object.values(a.walls && a.walls.by_edge || {})
  ].map((x) => x && x.tag).filter(Boolean);
  return Object.fromEntries(tags.map((t) => [t, tagStyle(t, language)]).filter(([, s]) => s));
}
var SCENE_CODES = {
  plan_hide: ["CL", "CO", "RF"],
  floor_show: ["FL", "SK", "WL", "PA", "GL", "DR", "WN", "EX"],
  ceiling_show: ["CL", "CO", "LT", "EQ", "WL", "PA", "GL", "EX", "DR", "WN"],
  view_hide: ["RF"]
};
