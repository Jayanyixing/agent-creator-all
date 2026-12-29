//! Visual feedback camera engine (`camera.mjs` + `frameRenderer` parity) with native Rust image decode & budget enforcement.

use std::fs;
use std::path::Path;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::ImageFormat;
use serde_json::{json, Map, Value};

use crate::extendscript::{is_safe_int, json_safe_int};

pub const ACTIVE_ID: &str = "return app.documents.length ? app.activeDocument.id : 0;";

const MIN_IMAGE_BYTES: usize = 16;
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_RAW_READ_BYTES: usize = 64 * 1024 * 1024;
const RECOMPRESS_JPEG_QUALITY: u8 = 82;

const HISTORY_JS: &str = r#"function revision() {
  try {
    var ref = new ActionReference(), s = stringIDToTypeID;
    ref.putEnumerated(s("historyState"),s("ordinal"),s("targetEnum"));
    return executeActionGet(ref).getInteger(s("ID"));
  } catch (e) { return -1; }
}"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackMode {
    Auto,
    Overview,
    Detail,
    Both,
    Off,
}

impl FeedbackMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Overview => "overview",
            Self::Detail => "detail",
            Self::Both => "both",
            Self::Off => "off",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(Self::Auto),
            "overview" => Some(Self::Overview),
            "detail" => Some(Self::Detail),
            "both" => Some(Self::Both),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualOptions {
    pub feedback: FeedbackMode,
    pub focus_rect: Option<[i64; 4]>,
    pub compare: bool,
}

impl Default for VisualOptions {
    fn default() -> Self {
        Self {
            feedback: FeedbackMode::Auto,
            focus_rect: None,
            compare: false,
        }
    }
}

/// Exact validation parity with `camera.mjs` `validate()`.
pub fn validate_options(args: &Map<String, Value>) -> Result<VisualOptions, String> {
    let feedback = match args.get("feedback") {
        None => FeedbackMode::Auto,
        Some(v) => v
            .as_str()
            .and_then(FeedbackMode::parse)
            .ok_or_else(|| "Invalid feedback mode".to_string())?,
    };

    let focus_rect = match args.get("focus_rect") {
        None => None,
        Some(v) => {
            let err = || {
                "focus_rect must be [x,y,width,height] in canvas px. Width and height must be 1–1536."
                    .to_string()
            };
            let arr = v.as_array().ok_or_else(err)?;
            if arr.len() != 4 {
                return Err(err());
            }
            let mut rect = [0i64; 4];
            for (i, item) in arr.iter().enumerate() {
                let n = json_safe_int(item).ok_or_else(err)?;
                if !(0..=300_000).contains(&n) {
                    return Err(err());
                }
                if i >= 2 && !(1..=1536).contains(&n) {
                    return Err(err());
                }
                rect[i] = n;
            }
            Some(rect)
        }
    };

    let compare = match args.get("compare") {
        None => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| "compare must be a boolean".to_string())?,
    };

    Ok(VisualOptions {
        feedback,
        focus_rect,
        compare,
    })
}

/// Serialize a Rust string as an ExtendScript (ES3)-safe JS string literal,
/// escaping U+2028 (Line Separator) and U+2029 (Paragraph Separator) which are
/// valid in JSON strings but illegal unescaped line terminators in ES3.
fn js_string_literal(s: &str) -> String {
    serde_json::to_string(s)
        .unwrap_or_else(|_| "\"\"".into())
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Wrap user JSX with exact `observeScript` stamp tracker from `camera.mjs`.
pub fn observe_script(code: &str, dir: &Path, automatic: bool) -> String {
    let stamp_path = dir.join("stamp");
    let stamp_lit = js_string_literal(stamp_path.to_string_lossy().as_ref());
    format!(
        "return (function (runUserScript) {{\n    {HISTORY_JS}\n    var first = 0, oldRevision = -1, existing = {{}}, tracked = false;\n    try {{\n      for (var i = 0; i < app.documents.length; i++) existing[app.documents[i].id] = true;\n      if (app.documents.length) {{ first = app.activeDocument.id; oldRevision = revision(); }}\n      tracked = true;\n    }} catch (e) {{}}\n    var answer = runUserScript();\n    try {{\n      var id = app.documents.length ? app.activeDocument.id : 0, rev = id ? revision() : -1;\n      var status = !tracked || !id || (id !== first && existing[id]) ? 'detached' :\n        ({automatic} && id === first && rev >= 0 && rev === oldRevision ? 'unchanged' : 'ready');\n      var rec = new File({stamp_lit});\n      if (rec.open(\"w\")) {{ rec.write(status + \":\" + id + \":\" + rev); rec.close(); }}\n    }} catch (e) {{}}\n    return answer;\n  }})(function () {{\n{code}\n  }});"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StampStatus {
    Detached,
    Unchanged,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub status: StampStatus,
    pub id: i64,
    pub rev: i64,
}

pub fn read_stamp(dir: &Path) -> Result<Stamp, String> {
    let raw = fs::read_to_string(dir.join("stamp"))
        .map_err(|_| "Canvas identity unavailable".to_string())?;
    parse_stamp(&raw)
}

pub fn parse_stamp(raw: &str) -> Result<Stamp, String> {
    let trimmed = raw.trim();
    let mut parts = trimmed.split(':');
    let status_s = parts.next().ok_or("Canvas identity unavailable")?;
    let id_s = parts.next().ok_or("Canvas identity unavailable")?;
    let rev_s = parts.next().ok_or("Canvas identity unavailable")?;
    if parts.next().is_some() {
        return Err("Canvas identity unavailable".into());
    }
    let status = match status_s {
        "detached" => StampStatus::Detached,
        "unchanged" => StampStatus::Unchanged,
        "ready" => StampStatus::Ready,
        _ => return Err("Canvas identity unavailable".into()),
    };
    if id_s.is_empty() || !id_s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Canvas identity unavailable".into());
    }
    let id = id_s
        .parse::<i64>()
        .ok()
        .filter(|n| is_safe_int(*n))
        .ok_or("Canvas identity unavailable")?;

    let rev_digits = rev_s.strip_prefix('-').unwrap_or(rev_s);
    if rev_digits.is_empty() || !rev_digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Canvas identity unavailable".into());
    }
    let rev = rev_s
        .parse::<i64>()
        .ok()
        .filter(|n| is_safe_int(*n))
        .ok_or("Canvas identity unavailable")?;

    Ok(Stamp { status, id, rev })
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureTarget {
    pub id: i64,
    pub rev: i64,
}

/// Build the exact `captureJSX` ExtendScript operating ONLY on a temporary `__MCP_review__` duplicate.
pub fn capture_jsx(
    target: CaptureTarget,
    opts: &VisualOptions,
    dir: &Path,
) -> Result<String, String> {
    if target.id <= 0 || !is_safe_int(target.id) || !is_safe_int(target.rev) {
        return Err("Missing document ID".into());
    }
    let mode_lit = js_string_literal(opts.feedback.as_str());
    let box_lit = match opts.focus_rect {
        Some(r) => serde_json::to_string(&r).unwrap(),
        None => "null".to_string(),
    };
    let detail_lit = js_string_literal(dir.join("detail.png").to_string_lossy().as_ref());
    let view_lit = js_string_literal(dir.join("view.jpg").to_string_lossy().as_ref());
    let id = target.id;
    let rev = target.rev;

    Ok(format!(
        r#"{HISTORY_JS}
    if (!app.documents.length || app.activeDocument.id !== {id}) return {{skip:'different_tab'}};
    var src=app.activeDocument, now=revision();
    if ({rev} >= 0 && now !== {rev}) return {{skip:'newer_edit'}};
    var w=Math.round(src.width.as("px")), h=Math.round(src.height.as("px"));
    if (!isFinite(w) || !isFinite(h) || w<=0 || h<=0) return {{skip:'invalid_canvas'}};
    var mode={mode_lit}, box={box_lit}, b=null;
    var scale=Math.min(1, 1536/Math.max(w,h)), ow=Math.max(1,Math.round(w*scale)), oh=Math.max(1,Math.round(h*scale));
    try {{
      var a=src.activeLayer.bounds;
      b=[Math.floor(a[0].as('px')),Math.floor(a[1].as('px')),Math.ceil(a[2].as('px')),Math.ceil(a[3].as('px'))];
      if (!isFinite(b[0]) || !isFinite(b[1]) || !isFinite(b[2]) || !isFinite(b[3]) || b[2]<=b[0] || b[3]<=b[1] || b[2]<=0 || b[3]<=0 || b[0]>=w || b[1]>=h) b=null;
    }} catch(e) {{}}
    if (!box && (mode==='detail' || mode==='both' || (mode==='auto' && scale<0.8 && b && (b[2]-b[0])*(b[3]-b[1])<w*h*0.32))) {{
      var cx=b?(b[0]+b[2])/2:w/2, cy=b?(b[1]+b[3])/2:h/2;
      var bw=Math.min(w,b?Math.min(1152,Math.max(640,b[2]-b[0]+192)):1024);
      var bh=Math.min(h,b?Math.min(960,Math.max(384,b[3]-b[1]+160)):768);
      box=[Math.max(0,Math.min(w-bw,Math.round(cx-bw/2))), Math.max(0,Math.min(h-bh,Math.round(cy-bh/2))),bw,bh];
    }}
    var out={{id:src.id,width:w,height:h,revision:now,overview:false,detail:false,ow:ow,oh:oh}};
    if (b) {{
      out.layerBounds=b;
      if (b[0]<0 || b[1]<0 || b[2]>w || b[3]>h)
        out.layerOverflowPx=[Math.max(0,-b[0]),Math.max(0,-b[1]),Math.max(0,b[2]-w),Math.max(0,b[3]-h)];
    }}
    if (box) {{
      box[2]=Math.min(w-box[0],box[2]); box[3]=Math.min(h-box[1],box[3]);
      if(box[2]<=0 || box[3]<=0){{out.detailError="outside_canvas";box=null;}}
    }}
    function exportCopy(detail) {{
      var copy=null;
      try {{
        copy=src.duplicate('__MCP_review__',true);
        if (copy.id===src.id) throw new Error('copy_failed');
        if (detail) {{
          copy.crop([UnitValue(box[0],'px'),UnitValue(box[1],'px'),UnitValue(box[0]+box[2],'px'),UnitValue(box[1]+box[3],'px')]);
        }} else if (scale<1) {{
          copy.resizeImage(UnitValue(ow,'px'),UnitValue(oh,'px'),null,ResampleMethod.BICUBIC);
        }}
        if (copy.mode!==DocumentMode.RGB) copy.changeMode(ChangeMode.RGB);
        if (copy.bitsPerChannel!==BitsPerChannelType.EIGHT) copy.bitsPerChannel=BitsPerChannelType.EIGHT;
        if (detail) {{
          var png=new PNGSaveOptions(); png.interlaced=false; png.compression=2;
          copy.saveAs(new File({detail_lit}),png,true,Extension.LOWERCASE);
          out.detail=true;out.rect=box;
        }} else {{
          var jpg=new JPEGSaveOptions(); jpg.quality=9; jpg.embedColorProfile=true;
          copy.saveAs(new File({view_lit}),jpg,true,Extension.LOWERCASE);
          out.overview=true;
        }}
      }} finally {{
        if (copy && copy.id!==src.id) copy.close(SaveOptions.DONOTSAVECHANGES);
      }}
    }}
    if(mode!=='detail') {{try{{exportCopy(false);}}catch(e){{out.overviewError=String(e.message).slice(0,140);}}}}
    if(box && app.documents.length && app.activeDocument.id===src.id) {{
      try{{exportCopy(true);}}catch(e){{out.detailError=String(e.message).slice(0,140);}}
    }}
    return out;"#
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Jpeg,
    Png,
}

impl ImageKind {
    fn mime_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
        }
    }
}

/// Strict JPEG structural walk verifying SOI, segment bounds, SOS scan framing, and EOI (`0xFF 0xD9`).
/// Catches truncated scans even if a lenient decoder would zero-fill missing MCUs.
fn verify_jpeg_structure(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err("Invalid preview data".into());
    }
    let mut pos = 2usize;
    let mut saw_sos = false;

    while pos < bytes.len() {
        // Expect marker prefix 0xFF (skip fill 0xFF bytes).
        if bytes[pos] != 0xFF {
            return Err("Invalid preview data: malformed JPEG marker".into());
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            return Err("Invalid preview data: truncated JPEG marker".into());
        }
        let marker = bytes[pos];
        pos += 1;

        match marker {
            0xD9 => {
                // EOI
                if !saw_sos {
                    return Err("Invalid preview data: JPEG missing scan data".into());
                }
                if pos != bytes.len() {
                    return Err("Invalid preview data: trailing bytes after JPEG EOI".into());
                }
                return Ok(());
            }
            0x01 | 0xD0..=0xD8 => {
                // Standalone markers (TEM, RST0..7, SOI)
            }
            0xDA => {
                // SOS: 2-byte header followed by entropy-coded scan until next unescaped marker.
                if pos + 2 > bytes.len() {
                    return Err("Invalid preview data: truncated JPEG SOS header".into());
                }
                let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
                if seg_len < 2 || pos + seg_len > bytes.len() {
                    return Err("Invalid preview data: truncated JPEG SOS segment".into());
                }
                pos += seg_len;
                saw_sos = true;

                // Scan entropy-coded data for the next real marker.
                let mut found_next = false;
                while pos < bytes.len() {
                    if bytes[pos] != 0xFF {
                        pos += 1;
                        continue;
                    }
                    let marker_start = pos;
                    while pos < bytes.len() && bytes[pos] == 0xFF {
                        pos += 1;
                    }
                    if pos >= bytes.len() {
                        return Err("Invalid preview data: truncated JPEG scan".into());
                    }
                    let next = bytes[pos];
                    if next == 0x00 || (0xD0..=0xD7).contains(&next) {
                        // Byte-stuffed 0xFF or restart marker inside scan data.
                        pos += 1;
                        continue;
                    }
                    // Back up to marker_start so outer loop parses this marker.
                    pos = marker_start;
                    found_next = true;
                    break;
                }
                if !found_next {
                    return Err("Invalid preview data: truncated JPEG (missing EOI)".into());
                }
            }
            _ => {
                if pos + 2 > bytes.len() {
                    return Err("Invalid preview data: truncated JPEG segment length".into());
                }
                let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
                if seg_len < 2 || pos + seg_len > bytes.len() {
                    return Err("Invalid preview data: truncated JPEG segment".into());
                }
                pos += seg_len;
            }
        }
    }

    Err("Invalid preview data: truncated JPEG (missing EOI)".into())
}

/// Standard IEEE 802.3 CRC-32 (polynomial 0xEDB88320) used by PNG chunks.
fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Strict PNG structural & chunk CRC-32 validator.
/// Verifies 8-byte signature, `IHDR` first (13 bytes, non-zero dims), every chunk's bounds and
/// IEEE CRC-32, at least one `IDAT`, 0-length `IEND` as final chunk, and no trailing garbage.
fn verify_png_structure(bytes: &[u8]) -> Result<(), String> {
    const PNG_SIG: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 8 + 12 + 12 || !bytes.starts_with(&PNG_SIG) {
        return Err("Invalid preview data".into());
    }

    let mut pos = 8usize;
    let mut chunk_idx = 0usize;
    let mut saw_idat = false;
    let mut saw_iend = false;

    while pos < bytes.len() {
        if bytes.len() - pos < 12 {
            return Err("Invalid preview data: truncated PNG chunk header".into());
        }
        let chunk_len_u32 =
            u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        if chunk_len_u32 > 0x7FFF_FFFF {
            return Err("Invalid preview data: PNG chunk length overflow".into());
        }
        let chunk_len = chunk_len_u32 as usize;
        let tag = &bytes[pos + 4..pos + 8];
        if !tag.iter().all(|b| b.is_ascii_alphabetic()) {
            return Err("Invalid preview data: malformed PNG chunk type".into());
        }
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(chunk_len)
            .ok_or_else(|| "Invalid preview data: PNG chunk length overflow".to_string())?;
        let crc_end = data_end
            .checked_add(4)
            .ok_or_else(|| "Invalid preview data: PNG chunk length overflow".to_string())?;
        if crc_end > bytes.len() {
            return Err("Invalid preview data: truncated PNG chunk".into());
        }

        let expected_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);
        let actual_crc = crc32_ieee(&bytes[pos + 4..data_end]);
        if actual_crc != expected_crc {
            return Err(format!(
                "Invalid preview data: PNG {} chunk CRC mismatch",
                String::from_utf8_lossy(tag)
            ));
        }

        if chunk_idx == 0 {
            if tag != b"IHDR" || chunk_len != 13 {
                return Err("Invalid preview data: PNG missing valid leading IHDR".into());
            }
            let w = u32::from_be_bytes([
                bytes[data_start],
                bytes[data_start + 1],
                bytes[data_start + 2],
                bytes[data_start + 3],
            ]);
            let h = u32::from_be_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ]);
            if w == 0 || h == 0 {
                return Err("Invalid preview data: empty PNG dimensions".into());
            }
        }

        if tag == b"IDAT" {
            saw_idat = true;
        }
        if tag == b"IEND" {
            if chunk_len != 0 {
                return Err("Invalid preview data: PNG IEND chunk must be empty".into());
            }
            if crc_end != bytes.len() {
                return Err("Invalid preview data: trailing bytes after PNG IEND".into());
            }
            saw_iend = true;
            break;
        }

        pos = crc_end;
        chunk_idx += 1;
    }

    if !saw_idat {
        return Err("Invalid preview data: PNG missing IDAT chunk".into());
    }
    if !saw_iend {
        return Err("Invalid preview data: PNG missing IEND chunk".into());
    }
    Ok(())
}

/// Read, decode-verify, budget-check (with graceful Q82 JPEG re-compression for oversized `view.jpg`),
/// and base64-encode a preview frame from the private scratch directory.
pub fn read_and_validate_image(
    dir: &Path,
    filename: &str,
    kind: ImageKind,
) -> Result<Value, String> {
    let path = dir.join(filename);
    let meta =
        fs::metadata(&path).map_err(|e| format!("Preview file '{}' unreadable: {e}", filename))?;
    let size = meta.len() as usize;

    if size < MIN_IMAGE_BYTES {
        return Err("Frame outside byte budget. Request a smaller region.".into());
    }
    match kind {
        ImageKind::Png if size > MAX_IMAGE_BYTES => {
            return Err("Frame outside byte budget. Request a smaller region.".into());
        }
        ImageKind::Jpeg if size > MAX_RAW_READ_BYTES => {
            return Err("Frame outside byte budget. Request a smaller region.".into());
        }
        _ => {}
    }

    let bytes =
        fs::read(&path).map_err(|e| format!("Failed to read preview '{}': {e}", filename))?;
    if bytes.len() < MIN_IMAGE_BYTES {
        return Err("Frame outside byte budget. Request a smaller region.".into());
    }

    let final_bytes = match kind {
        ImageKind::Png => {
            if bytes.len() > MAX_IMAGE_BYTES {
                return Err("Frame outside byte budget. Request a smaller region.".into());
            }
            verify_png_structure(&bytes)?;
            let img = image::load_from_memory_with_format(&bytes, ImageFormat::Png)
                .map_err(|e| format!("Invalid preview data: {e}"))?;
            if img.width() == 0 || img.height() == 0 {
                return Err("Invalid preview data: empty image".into());
            }
            bytes
        }
        ImageKind::Jpeg => {
            verify_jpeg_structure(&bytes)?;
            let img = image::load_from_memory_with_format(&bytes, ImageFormat::Jpeg)
                .map_err(|e| format!("Invalid preview data: {e}"))?;
            if img.width() == 0 || img.height() == 0 {
                return Err("Invalid preview data: empty image".into());
            }
            if bytes.len() > MAX_IMAGE_BYTES {
                let rgb = img.to_rgb8();
                let mut recompressed = Vec::new();
                let mut enc =
                    JpegEncoder::new_with_quality(&mut recompressed, RECOMPRESS_JPEG_QUALITY);
                enc.encode_image(&rgb)
                    .map_err(|e| format!("JPEG re-compression failed: {e}"))?;
                if recompressed.len() < MIN_IMAGE_BYTES || recompressed.len() > MAX_IMAGE_BYTES {
                    return Err("Frame outside byte budget. Request a smaller region.".into());
                }
                verify_jpeg_structure(&recompressed)?;
                recompressed
            } else {
                bytes
            }
        }
    };

    Ok(json!({
        "type": "image",
        "mimeType": kind.mime_type(),
        "data": B64.encode(&final_bytes)
    }))
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub info: Map<String, Value>,
    pub overview: Option<Value>,
    pub detail: Option<Value>,
}

/// Assemble a `Frame` from `captureJSX`'s returned `info` object and exported scratch files.
pub fn assemble_frame(raw_info: Value, target_id: i64, dir: &Path) -> Result<Frame, String> {
    let mut info = match raw_info {
        Value::Object(m) => m,
        _ => return Err("Unverified document".into()),
    };

    if let Some(skip) = info.get("skip").and_then(|v| v.as_str()) {
        if !skip.is_empty() {
            return Err(skip.to_string());
        }
    }

    let returned_id = info.get("id").and_then(json_safe_int);
    if returned_id != Some(target_id) {
        return Err("Unverified document".into());
    }

    let mut overview = None;
    let mut detail = None;

    if info.get("overview").and_then(|v| v.as_bool()) == Some(true) {
        overview = Some(read_and_validate_image(dir, "view.jpg", ImageKind::Jpeg)?);
    }

    if info.get("detail").and_then(|v| v.as_bool()) == Some(true) {
        match read_and_validate_image(dir, "detail.png", ImageKind::Png) {
            Ok(img) => detail = Some(img),
            Err(e) => {
                info.insert("detailError".into(), Value::String(e));
                info.insert("detail".into(), Value::Bool(false));
            }
        }
    }

    if overview.is_none() && detail.is_none() {
        let reason = info
            .get("detailError")
            .and_then(|v| v.as_str())
            .or_else(|| info.get("overviewError").and_then(|v| v.as_str()))
            .unwrap_or("No frame available");
        return Err(reason.to_string());
    }

    Ok(Frame {
        info,
        overview,
        detail,
    })
}

/// One previous overview only, keyed by `(id, width, height)`, never persisted or shared across processes.
#[derive(Default)]
pub struct FrameRenderer {
    last: Option<CachedOverview>,
}

struct CachedOverview {
    key: String,
    image: Value,
}

impl FrameRenderer {
    pub fn new() -> Self {
        Self { last: None }
    }

    pub fn clear(&mut self) {
        self.last = None;
    }

    pub fn render(&mut self, frame: &Frame, compare: bool) -> Vec<Value> {
        let mut parts: Vec<Value> = Vec::new();
        let key_part = |field: &str| -> String {
            match frame.info.get(field) {
                Some(v) => json_safe_int(v)
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| v.to_string()),
                None => String::new(),
            }
        };
        let key = format!(
            "{}/{}/{}",
            key_part("id"),
            key_part("width"),
            key_part("height")
        );

        if compare {
            if let (Some(_), Some(prev)) = (&frame.overview, &self.last) {
                if prev.key == key {
                    parts.push(json!({ "type": "text", "text": "Previous overview" }));
                    parts.push(prev.image.clone());
                }
            }
        }

        if let Some(ref ov) = frame.overview {
            self.last = Some(CachedOverview {
                key,
                image: ov.clone(),
            });
        }

        let mut meta = frame.info.clone();
        meta.insert("previousShown".into(), Value::Bool(!parts.is_empty()));
        let meta_json = serde_json::to_string(&Value::Object(meta)).unwrap_or_else(|_| "{}".into());
        parts.push(json!({ "type": "text", "text": format!("Canvas feedback {meta_json}") }));

        if let Some(ref ov) = frame.overview {
            parts.push(json!({ "type": "text", "text": "Current overview" }));
            parts.push(ov.clone());
        }
        if let Some(ref det) = frame.detail {
            let rect_json = serde_json::to_string(frame.info.get("rect").unwrap_or(&Value::Null))
                .unwrap_or_else(|_| "null".into());
            parts.push(json!({
                "type": "text",
                "text": format!("Current 1:1 crop [x,y,w,h] {rect_json}")
            }));
            parts.push(det.clone());
        }

        parts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb};
    use tempfile::TempDir;

    fn make_valid_png(w: u32, h: u32) -> Vec<u8> {
        let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
            ImageBuffer::from_fn(w, h, |x, y| Rgb([(x % 256) as u8, (y % 256) as u8, 128]));
        let mut buf = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut buf);
        img.write_to(&mut cursor, ImageFormat::Png).unwrap();
        buf
    }

    fn make_valid_jpeg(w: u32, h: u32, quality: u8) -> Vec<u8> {
        let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
            ImageBuffer::from_fn(w, h, |x, y| Rgb([(x % 256) as u8, (y % 256) as u8, 64]));
        let mut buf = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut buf, quality);
        enc.encode_image(&img).unwrap();
        buf
    }

    #[test]
    fn validates_options_matching_camera_mjs() {
        let empty = Map::new();
        assert_eq!(validate_options(&empty).unwrap(), VisualOptions::default());

        for bad_rect in [
            json!([0, 0, 0, 1]),
            json!([-1, 0, 1, 1]),
            json!([3, 5, 10000, 10000]),
            json!(["1", 2, 3, 4]),
            json!([0, 0, 10, 10.5]),
            json!([300001, 0, 10, 10]),
            json!([0, 0, 10]),
        ] {
            let mut m = Map::new();
            m.insert("focus_rect".into(), bad_rect);
            assert!(validate_options(&m).is_err());
        }

        let mut ok = Map::new();
        ok.insert("feedback".into(), json!("both"));
        ok.insert("focus_rect".into(), json!([10, 20, 1536, 1536]));
        ok.insert("compare".into(), json!(true));
        let v = validate_options(&ok).unwrap();
        assert_eq!(v.feedback, FeedbackMode::Both);
        assert_eq!(v.focus_rect, Some([10, 20, 1536, 1536]));
        assert!(v.compare);

        let mut bad_mode = Map::new();
        bad_mode.insert("feedback".into(), json!("invalid"));
        assert!(validate_options(&bad_mode).is_err());

        let mut bad_cmp = Map::new();
        bad_cmp.insert("compare".into(), json!("true"));
        assert!(validate_options(&bad_cmp).is_err());
    }

    #[test]
    fn parses_stamps_strictly() {
        let s = parse_stamp("ready:42:105\n").unwrap();
        assert_eq!(s.status, StampStatus::Ready);
        assert_eq!(s.id, 42);
        assert_eq!(s.rev, 105);

        let d = parse_stamp("detached:0:-1").unwrap();
        assert_eq!(d.status, StampStatus::Detached);
        assert_eq!(d.id, 0);
        assert_eq!(d.rev, -1);

        assert!(parse_stamp("unknown:1:2").is_err());
        assert!(parse_stamp("ready:-1:2").is_err());
        assert!(parse_stamp("ready:1:2:3").is_err());
        assert!(parse_stamp("").is_err());
    }

    #[test]
    fn accepts_valid_png_and_jpeg_and_rejects_corrupt_or_truncated() {
        let td = TempDir::new().unwrap();

        let png = make_valid_png(32, 24);
        fs::write(td.path().join("ok.png"), &png).unwrap();
        let res = read_and_validate_image(td.path(), "ok.png", ImageKind::Png).unwrap();
        assert_eq!(res["mimeType"], json!("image/png"));

        let jpg = make_valid_jpeg(64, 48, 90);
        fs::write(td.path().join("ok.jpg"), &jpg).unwrap();
        let res = read_and_validate_image(td.path(), "ok.jpg", ImageKind::Jpeg).unwrap();
        assert_eq!(res["mimeType"], json!("image/jpeg"));

        let mut trailing = jpg.clone();
        trailing.extend_from_slice(b"garbage");
        assert!(verify_jpeg_structure(&trailing).is_err());

        // Fake 2-byte JPEG magic + garbage
        let mut fake_jpg = vec![0xFF, 0xD8, 0xFF, 0xE0];
        fake_jpg.extend_from_slice(&[0x12u8; 64]);
        fs::write(td.path().join("fake.jpg"), &fake_jpg).unwrap();
        assert!(read_and_validate_image(td.path(), "fake.jpg", ImageKind::Jpeg).is_err());

        // Truncated real JPEG (missing EOI)
        fs::write(td.path().join("trunc.jpg"), &jpg[..jpg.len() / 2]).unwrap();
        assert!(read_and_validate_image(td.path(), "trunc.jpg", ImageKind::Jpeg).is_err());

        // Fake 8-byte PNG magic + garbage
        let mut fake_png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        fake_png.extend_from_slice(&[0x55u8; 64]);
        fs::write(td.path().join("fake.png"), &fake_png).unwrap();
        assert!(read_and_validate_image(td.path(), "fake.png", ImageKind::Png).is_err());

        // Truncated real PNG
        fs::write(td.path().join("trunc.png"), &png[..png.len() / 2]).unwrap();
        assert!(read_and_validate_image(td.path(), "trunc.png", ImageKind::Png).is_err());

        // Flipped 1 byte in IEND chunk CRC (must be rejected even though pixel IDAT decodes!)
        let mut bad_iend_crc = png.clone();
        let last = bad_iend_crc.len() - 1;
        bad_iend_crc[last] ^= 0xFF;
        fs::write(td.path().join("bad_iend_crc.png"), &bad_iend_crc).unwrap();
        let err =
            read_and_validate_image(td.path(), "bad_iend_crc.png", ImageKind::Png).unwrap_err();
        assert!(err.contains("CRC mismatch"), "unexpected err: {err}");

        // Trailing garbage after IEND
        let mut trailing = png.clone();
        trailing.extend_from_slice(b"junk");
        fs::write(td.path().join("trailing.png"), &trailing).unwrap();
        assert!(read_and_validate_image(td.path(), "trailing.png", ImageKind::Png).is_err());

        // Missing IEND chunk (valid signature + IHDR + IDAT, no IEND)
        fs::write(td.path().join("no_iend.png"), &png[..png.len() - 12]).unwrap();
        assert!(read_and_validate_image(td.path(), "no_iend.png", ImageKind::Png).is_err());

        // Standard IEEE CRC-32 test vector check
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn recompresses_oversized_valid_jpeg_over_4mb() {
        let td = TempDir::new().unwrap();
        let base_jpg = make_valid_jpeg(256, 256, 95);

        // Insert valid JPEG COM (0xFF 0xFE) comment segments right after SOI to exceed 4 MiB cleanly.
        let mut bloated = Vec::with_capacity(MAX_IMAGE_BYTES + 200_000);
        bloated.extend_from_slice(&base_jpg[..2]); // SOI
        let payload_chunk = vec![b'A'; 60_000];
        let seg_len = (payload_chunk.len() + 2) as u16;
        for _ in 0..75 {
            // 75 * 60KB = 4.5 MB
            bloated.push(0xFF);
            bloated.push(0xFE);
            bloated.extend_from_slice(&seg_len.to_be_bytes());
            bloated.extend_from_slice(&payload_chunk);
        }
        bloated.extend_from_slice(&base_jpg[2..]);
        assert!(bloated.len() > MAX_IMAGE_BYTES);

        fs::write(td.path().join("view.jpg"), &bloated).unwrap();
        let res = read_and_validate_image(td.path(), "view.jpg", ImageKind::Jpeg).unwrap();
        let decoded_b64 = B64.decode(res["data"].as_str().unwrap()).unwrap();
        assert!(decoded_b64.len() <= MAX_IMAGE_BYTES);
        let img = image::load_from_memory_with_format(&decoded_b64, ImageFormat::Jpeg).unwrap();
        assert_eq!((img.width(), img.height()), (256, 256));
    }

    #[test]
    fn rejects_oversized_png_over_4mb() {
        let td = TempDir::new().unwrap();
        let oversized = vec![0x89u8; MAX_IMAGE_BYTES + 1024];
        fs::write(td.path().join("detail.png"), &oversized).unwrap();
        let err = read_and_validate_image(td.path(), "detail.png", ImageKind::Png).unwrap_err();
        assert!(err.contains("byte budget"));
    }

    #[test]
    fn capture_jsx_rejects_non_positive_doc_id() {
        let td = TempDir::new().unwrap();
        assert!(capture_jsx(
            CaptureTarget { id: 0, rev: -1 },
            &VisualOptions::default(),
            td.path()
        )
        .is_err());
        assert!(capture_jsx(
            CaptureTarget { id: -5, rev: -1 },
            &VisualOptions::default(),
            td.path()
        )
        .is_err());
    }

    #[test]
    fn jsx_string_literals_escape_es3_line_and_paragraph_separators() {
        let dir = Path::new("/tmp/a\u{2028}b\u{2029}c");
        let obs = observe_script("return 1;", dir, true);
        assert!(!obs.contains('\u{2028}') && !obs.contains('\u{2029}'));
        assert!(obs.contains("\\u2028") && obs.contains("\\u2029"));
        let cap = capture_jsx(
            CaptureTarget { id: 1, rev: 0 },
            &VisualOptions::default(),
            dir,
        )
        .unwrap();
        assert!(!cap.contains('\u{2028}') && !cap.contains('\u{2029}'));
        assert!(cap.contains("\\u2028") && cap.contains("\\u2029"));
    }
}
