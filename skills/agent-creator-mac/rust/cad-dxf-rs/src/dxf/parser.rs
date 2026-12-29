//! Fast native Rust ASCII DXF parser supporting HEADER, TABLES, BLOCKS, ENTITIES, and OBJECTS
//! with strict line-tracked numeric/structural validation and full PaperSpace VIEWPORT parsing.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::dxf::geom::{decode_unicode_escapes, Point2, Point3, Transform2D};
use crate::dxf::model::{
    Block, BlockRecord, CommonEntity, DxfDocument, DxfLoadError, Entity, EntityKind, HatchBoundary,
    HatchEdge, Header, Layer, LayoutObject, LwVertex, MeshTopology, ParseErrorItem, TextData,
    ViewportData,
};

const BINARY_DXF_SENTINEL: &[u8] = b"AutoCAD Binary DXF";
const MAX_PARSE_ERRORS: usize = 64;

/// Parse an ASCII DXF file from disk.
pub fn parse_file(path: &Path) -> Result<DxfDocument, DxfLoadError> {
    if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dwg"))
    {
        return Err(DxfLoadError::simple(
            "ezdxf/cad-dxf-rs cannot read DWG directly. Use `autocad_convert` (DWG -> DXF) \
             or `autocad_run_lisp` / `autocad_live_*` to work directly with DWG.",
        ));
    }
    if !path.is_file() {
        return Err(DxfLoadError::simple(format!(
            "Expected a regular DXF file: {}",
            path.display()
        )));
    }
    let bytes = fs::read(path)
        .map_err(|e| DxfLoadError::simple(format!("cannot read {}: {e}", path.display())))?;
    parse_bytes(&bytes, &path.display().to_string())
}

/// Decode raw DXF bytes to UTF-8 string, respecting legacy `$DWGCODEPAGE` if non-UTF-8.
fn decode_dxf_bytes(bytes: &[u8]) -> Result<std::borrow::Cow<'_, str>, DxfLoadError> {
    if bytes.starts_with(BINARY_DXF_SENTINEL) {
        return Err(DxfLoadError::simple(
            "Binary DXF is not supported directly; convert to ASCII DXF via autocad_convert.",
        ));
    }
    if bytes.starts_with(b"AC10") && bytes.len() >= 6 && bytes[6..bytes.len().min(32)].contains(&0)
    {
        return Err(DxfLoadError::simple(
            "Input appears to be a binary DWG file, not an ASCII DXF. Convert first with autocad_convert.",
        ));
    }

    let raw = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    // Keep the fast borrowed path for LF/CRLF. A bare CR must also separate
    // HEADER tags when sniffing the encoding, before the full DXF is decoded.
    let mut version: &[u8] = b"";
    let mut codepage: &[u8] = b"";
    let mut header = false;
    // Blank values matter. Consume the LF in a CRLF pair as part of the CR.
    let mut remaining = raw;
    let mut next_line = || {
        if remaining.is_empty() {
            return None;
        }
        let idx = remaining
            .iter()
            .position(|b| matches!(b, b'\n' | b'\r'))
            .unwrap_or(remaining.len());
        let line = remaining[..idx].trim_ascii();
        remaining = &remaining[idx..];
        let n = if remaining.starts_with(b"\r\n") {
            2
        } else {
            remaining.len().min(1)
        };
        remaining = &remaining[n..];
        Some(line)
    };
    let mut var: &[u8] = b"";
    let mut prev_was_section = false;
    while let (Some(code), Some(value)) = (next_line(), next_line()) {
        if code == b"0" && value.eq_ignore_ascii_case(b"SECTION") {
            prev_was_section = true;
            continue;
        }
        let was_section = prev_was_section;
        prev_was_section = false;
        if was_section && code == b"2" && value.eq_ignore_ascii_case(b"HEADER") {
            header = true;
        } else if code == b"0"
            && ((header && value.eq_ignore_ascii_case(b"ENDSEC"))
                || value.eq_ignore_ascii_case(b"EOF"))
        {
            break;
        } else if code == b"9" && header {
            var = value;
        } else if header && code == b"1" && var.eq_ignore_ascii_case(b"$ACADVER") {
            version = value;
        } else if header && code == b"3" && var.eq_ignore_ascii_case(b"$DWGCODEPAGE") {
            codepage = value;
        }
    }
    // A pre-2007 ANSI_936 drawing can also be byte-valid UTF-8.
    let cp = String::from_utf8_lossy(codepage).to_ascii_uppercase();
    let ver_upper = String::from_utf8_lossy(version).to_ascii_uppercase();
    let enc = if ver_upper.as_str() >= "AC1021" || raw.len() != bytes.len() {
        encoding_rs::UTF_8
    } else {
        match cp.as_str() {
            "ANSI_936" | "GB2312" | "GBK" | "GB18030" | "CP936" => encoding_rs::GB18030,
            "ANSI_950" | "BIG5" | "CP950" => encoding_rs::BIG5,
            "ANSI_932" | "SHIFT_JIS" | "CP932" => encoding_rs::SHIFT_JIS,
            "ANSI_949" | "CP949" | "EUC_KR" | "EUC-KR" | "KS_C_5601" => encoding_rs::EUC_KR,
            "ANSI_874" | "CP874" | "WINDOWS_874" | "TIS_620" => encoding_rs::WINDOWS_874,
            "" if std::str::from_utf8(raw).is_ok() => encoding_rs::UTF_8,
            _ => encoding_rs::Encoding::for_label(cp.replace("ANSI_", "windows-").as_bytes())
                .unwrap_or(encoding_rs::WINDOWS_1252),
        }
    };
    let (text, invalid) = enc.decode_without_bom_handling(raw);
    if invalid {
        return Err(DxfLoadError::simple(format!(
            "Invalid DXF {} encoding; verify $DWGCODEPAGE",
            enc.name()
        )));
    }
    if text
        .as_bytes()
        .windows(2)
        .any(|w| w[0] == b'\r' && w[1] != b'\n')
    {
        return Ok(std::borrow::Cow::Owned(
            text.replace("\r\n", "\n").replace('\r', "\n"),
        ));
    }
    Ok(text)
}

#[derive(Debug, Clone, Copy)]
struct Tag<'a> {
    code: i32,
    value: &'a str,
    code_line: usize,
    value_line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NumericKind {
    Float,
    Int,
}

/// Official DXF numeric group code ranges (aligned with AutoCAD DXF Reference & `ezdxf.lldxf.types`).
fn numeric_kind(code: i32) -> Option<NumericKind> {
    match code {
        10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059 => Some(NumericKind::Float),
        60..=79
        | 90..=99
        | 160..=179
        | 270..=299
        | 370..=389
        | 400..=409
        | 420..=429
        | 440..=459
        | 1060..=1071 => Some(NumericKind::Int),
        _ => None,
    }
}

fn push_error(errors: &mut Vec<ParseErrorItem>, item: ParseErrorItem) {
    if errors.len() < MAX_PARSE_ERRORS {
        errors.push(item);
    }
}

fn validate_tag(
    tag: Tag<'_>,
    context: &str,
    handle: Option<&str>,
    errors: &mut Vec<ParseErrorItem>,
) {
    let Some(kind) = numeric_kind(tag.code) else {
        return;
    };
    let trimmed = tag.value.trim();
    match kind {
        NumericKind::Float => {
            let valid = trimmed.parse::<f64>().ok().is_some_and(|v| v.is_finite());
            if !valid {
                let handle_desc = handle
                    .filter(|h| !h.is_empty())
                    .map(|h| format!(" (handle #{h})"))
                    .unwrap_or_default();
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: handle.filter(|h| !h.is_empty()).map(String::from),
                        group_code: Some(tag.code),
                        line: tag.value_line,
                        value: trimmed.to_string(),
                        message: format!(
                            "Invalid finite float value {trimmed:?} for group code {} on {context}{handle_desc} at line {}",
                            tag.code, tag.value_line
                        ),
                    },
                );
            }
        }
        NumericKind::Int => {
            if trimmed.parse::<i64>().is_err() {
                let handle_desc = handle
                    .filter(|h| !h.is_empty())
                    .map(|h| format!(" (handle #{h})"))
                    .unwrap_or_default();
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: handle.filter(|h| !h.is_empty()).map(String::from),
                        group_code: Some(tag.code),
                        line: tag.value_line,
                        value: trimmed.to_string(),
                        message: format!(
                            "Invalid integer value {trimmed:?} for group code {} on {context}{handle_desc} at line {}",
                            tag.code, tag.value_line
                        ),
                    },
                );
            }
        }
    }
}

fn extract_record_handle(rec: &[Tag<'_>]) -> Option<String> {
    rec.iter()
        .find(|t| t.code == 5 && !t.value.trim().is_empty())
        .or_else(|| {
            rec.iter()
                .find(|t| t.code == 105 && !t.value.trim().is_empty())
        })
        .map(|t| t.value.trim().to_string())
}

fn validate_record_tags(
    rec: &[Tag<'_>],
    context: &str,
    fallback_handle: Option<&str>,
    errors: &mut Vec<ParseErrorItem>,
) -> Option<String> {
    let handle = extract_record_handle(rec)
        .or_else(|| fallback_handle.filter(|h| !h.is_empty()).map(String::from));
    for &tag in rec {
        validate_tag(tag, context, handle.as_deref(), errors);
    }
    handle
}

fn try_f64(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn try_i64(s: &str) -> Option<i64> {
    s.trim().parse::<i64>().ok()
}

fn try_i32(s: &str) -> Option<i32> {
    let v = try_i64(s)?;
    i32::try_from(v).ok()
}

fn try_flag_bits(s: &str) -> Option<i32> {
    try_i64(s).map(|v| (v & 0x7FFF_FFFF) as i32)
}

fn try_u32(s: &str) -> Option<u32> {
    s.trim().parse::<u32>().ok()
}

/// Strip DXF trailing XDATA (`1001..`), trailing `AcDbXrecord` (`100\nAcDbXrecord..`),
/// and embedded application-defined `102 { ... 102 }` groups so extension/XDATA tags
/// never hijack entity geometry, layer, color, visibility, or text fields.
fn strip_entity_body<'a>(rec: &[Tag<'a>]) -> Vec<Tag<'a>> {
    let mut out = Vec::with_capacity(rec.len());
    let mut app_depth = 0usize;
    for &tag in rec {
        if tag.code == 1001
            || (app_depth == 0
                && tag.code == 100
                && tag.value.trim().eq_ignore_ascii_case("AcDbXrecord"))
        {
            break;
        }
        if tag.code == 102 {
            let vt = tag.value.trim();
            if vt.starts_with('{') {
                app_depth += 1;
            } else if vt.ends_with('}') {
                app_depth = app_depth.saturating_sub(1);
            }
            continue;
        }
        if app_depth == 0 {
            out.push(tag);
        }
    }
    out
}

/// Find the start of an embedded MTEXT section (`101` or `100\nAcDbMText`) on ATTRIB/ATTDEF,
/// ignoring tags inside `102 { ... 102 }` appdata and stopping before `1001` XDATA or `AcDbXrecord`.
fn find_embedded_split(rec: &[Tag<'_>]) -> Option<usize> {
    let mut app_depth = 0usize;
    for (idx, &tag) in rec.iter().enumerate() {
        if tag.code == 1001
            || (app_depth == 0
                && tag.code == 100
                && tag.value.trim().eq_ignore_ascii_case("AcDbXrecord"))
        {
            break;
        }
        if tag.code == 102 {
            let vt = tag.value.trim();
            if vt.starts_with('{') {
                app_depth += 1;
            } else if vt.ends_with('}') {
                app_depth = app_depth.saturating_sub(1);
            }
            continue;
        }
        if app_depth == 0
            && (tag.code == 101
                || (tag.code == 100 && tag.value.trim().eq_ignore_ascii_case("AcDbMText")))
        {
            return Some(idx);
        }
    }
    None
}

struct PairStream<'a> {
    tags: Vec<Tag<'a>>,
    pos: usize,
    last_line: usize,
    is_r12: bool,
}

impl<'a> PairStream<'a> {
    fn from_str(
        text: &'a str,
        source_label: &str,
    ) -> Result<(Self, Vec<ParseErrorItem>), DxfLoadError> {
        let mut tags = Vec::with_capacity(text.len() / 16);
        let mut errors = Vec::new();
        let mut lines = text.lines();
        let mut line_no = 0usize;
        let mut saw_eof = false;

        while let Some(code_line_str) = lines.next() {
            line_no += 1;
            let code_line = line_no;
            let trimmed_code = code_line_str.trim();
            if trimmed_code.is_empty() {
                // Skip trailing blank lines at end of file
                if lines.clone().all(|l| l.trim().is_empty()) {
                    break;
                }
                push_error(
                    &mut errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: None,
                        line: code_line,
                        value: String::new(),
                        message: format!("Empty DXF group code at line {code_line}"),
                    },
                );
                return Err(DxfLoadError::from_parse_errors(source_label, errors));
            }
            let Ok(code) = trimmed_code.parse::<i32>() else {
                push_error(
                    &mut errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: None,
                        line: code_line,
                        value: trimmed_code.to_string(),
                        message: format!(
                            "Invalid DXF group code {trimmed_code:?} at line {code_line}"
                        ),
                    },
                );
                return Err(DxfLoadError::from_parse_errors(source_label, errors));
            };
            let Some(val_line_str) = lines.next() else {
                push_error(
                    &mut errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(code),
                        line: code_line,
                        value: String::new(),
                        message: format!(
                            "Truncated DXF: unpaired trailing group code {code} at line {code_line}"
                        ),
                    },
                );
                break;
            };
            line_no += 1;
            let value_line = line_no;
            let val = val_line_str.strip_suffix('\r').unwrap_or(val_line_str);
            tags.push(Tag {
                code,
                value: val,
                code_line,
                value_line,
            });
            if code == 0 && val.trim() == "EOF" {
                saw_eof = true;
                break;
            }
        }

        if tags.is_empty() {
            push_error(
                &mut errors,
                ParseErrorItem {
                    handle: None,
                    group_code: None,
                    line: line_no.max(1),
                    value: String::new(),
                    message: "Empty DXF file".to_string(),
                },
            );
            return Err(DxfLoadError::from_parse_errors(source_label, errors));
        }
        let has_structure = tags
            .iter()
            .any(|t| t.code == 0 && matches!(t.value.trim(), "SECTION" | "EOF"));
        if !has_structure {
            push_error(
                &mut errors,
                ParseErrorItem {
                    handle: None,
                    group_code: None,
                    line: tags[0].code_line,
                    value: tags[0].value.trim().to_string(),
                    message: "Missing SECTION/EOF DXF markers".to_string(),
                },
            );
            return Err(DxfLoadError::from_parse_errors(source_label, errors));
        }
        if !saw_eof {
            let eof_line = line_no.max(1);
            push_error(
                &mut errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: eof_line,
                    value: String::new(),
                    message: format!(
                        "Truncated DXF: missing terminal (0, EOF) marker (file ended at line {eof_line})"
                    ),
                },
            );
        }

        Ok((
            Self {
                tags,
                pos: 0,
                last_line: line_no.max(1),
                is_r12: false,
            },
            errors,
        ))
    }

    fn peek(&self) -> Option<Tag<'a>> {
        self.tags.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<Tag<'a>> {
        let t = self.tags.get(self.pos).copied()?;
        self.pos += 1;
        Some(t)
    }

    fn unread(&mut self) {
        if self.pos > 0 {
            self.pos -= 1;
        }
    }

    /// Collect all tags belonging to the current record (after its `(0, TYPE)` header),
    /// stopping right before the next `(0, ...)` tag.
    fn collect_record(&mut self) -> Vec<Tag<'a>> {
        let mut out = Vec::new();
        while let Some(t) = self.peek() {
            if t.code == 0 {
                break;
            }
            self.pos += 1;
            out.push(t);
        }
        out
    }
}

/// Parse an ASCII DXF from raw bytes with strict coordinate/numeric and truncation validation.
pub fn parse_bytes(bytes: &[u8], source_label: &str) -> Result<DxfDocument, DxfLoadError> {
    let text = decode_dxf_bytes(bytes)?;
    let (mut stream, mut errors) = PairStream::from_str(&text, source_label)?;

    let mut header = Header::default();
    let mut layers: HashMap<String, Layer> = HashMap::new();
    let mut block_records: Vec<BlockRecord> = Vec::new();
    let mut blocks: HashMap<String, Block> = HashMap::new();
    let mut entities: Vec<Entity> = Vec::new();
    let mut layouts: Vec<LayoutObject> = Vec::new();

    while let Some(tag) = stream.next() {
        let vtrim = tag.value.trim();
        if tag.code == 0 && vtrim == "EOF" {
            break;
        }
        if tag.code == 0 && vtrim == "SECTION" {
            let Some(name_tag) = stream.next() else {
                push_error(
                    &mut errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(0),
                        line: tag.value_line,
                        value: "SECTION".to_string(),
                        message: format!(
                            "Truncated SECTION header starting at line {}: missing section name (group code 2)",
                            tag.value_line
                        ),
                    },
                );
                break;
            };
            if name_tag.code != 2 {
                push_error(
                    &mut errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(name_tag.code),
                        line: name_tag.code_line,
                        value: name_tag.value.trim().to_string(),
                        message: format!(
                            "Expected SECTION name (group code 2) after SECTION at line {}, got group code {}",
                            tag.value_line, name_tag.code
                        ),
                    },
                );
                continue;
            }
            let sec_name = name_tag.value.trim().to_ascii_uppercase();
            let sec_line = tag.value_line;
            match sec_name.as_str() {
                "HEADER" => parse_header(&mut stream, sec_line, &mut header, &mut errors),
                "TABLES" => parse_tables(
                    &mut stream,
                    sec_line,
                    &mut layers,
                    &mut block_records,
                    &mut errors,
                ),
                "BLOCKS" => parse_blocks(&mut stream, sec_line, &mut blocks, &mut errors),
                "ENTITIES" => {
                    parse_entities_section(&mut stream, sec_line, &mut entities, &mut errors)
                }
                "OBJECTS" => parse_objects(&mut stream, sec_line, &mut layouts, &mut errors),
                _ => skip_section(&mut stream, &sec_name, sec_line, &mut errors),
            }
        } else if tag.code == 999 {
            // DXF comment lines (group code 999) are permitted before/between sections.
            continue;
        } else {
            let line = if tag.code == 0 {
                tag.value_line
            } else {
                tag.code_line
            };
            push_error(
                &mut errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(tag.code),
                    line,
                    value: vtrim.to_string(),
                    message: format!(
                        "Unexpected record '{vtrim}' (group code {}) outside SECTION at line {line}",
                        tag.code
                    ),
                },
            );
            if tag.code == 0 {
                let _ = stream.collect_record();
            }
        }
    }

    if !errors.is_empty() {
        return Err(DxfLoadError::from_parse_errors(source_label, errors));
    }

    // Ensure layer "0" always exists implicitly if DXF omitted TABLES
    if !layers.values().any(|l| l.name == "0") {
        layers.insert(
            "0".to_string(),
            Layer {
                handle: String::new(),
                name: "0".to_string(),
                raw_color: 7,
                true_color: None,
                linetype: "Continuous".to_string(),
                lineweight: -3,
                flags: 0,
                plot: true,
            },
        );
    }

    Ok(DxfDocument {
        header,
        layers,
        block_records,
        blocks,
        entities,
        layouts,
        parse_warnings: Vec::new(),
    })
}

fn skip_section(
    stream: &mut PairStream<'_>,
    sec_name: &str,
    sec_line: usize,
    errors: &mut Vec<ParseErrorItem>,
) {
    let mut record = sec_name.to_string();
    let mut handle = String::new();
    while let Some(tag) = stream.next() {
        let vt = tag.value.trim();
        if tag.code == 0 {
            if vt == "ENDSEC" {
                return;
            }
            if vt == "SECTION" {
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(0),
                        line: tag.value_line,
                        value: "SECTION".to_string(),
                        message: format!(
                            "Unclosed SECTION {sec_name} (started at line {sec_line}): missing ENDSEC before next SECTION at line {}",
                            tag.value_line
                        ),
                    },
                );
                stream.unread();
                return;
            }
            if vt == "EOF" {
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(0),
                        line: tag.value_line,
                        value: "EOF".to_string(),
                        message: format!(
                            "Unclosed SECTION {sec_name} (started at line {sec_line}): terminated prematurely by EOF at line {}",
                            tag.value_line
                        ),
                    },
                );
                return;
            }
            record = vt.to_string();
            handle.clear();
            continue;
        }
        if tag.code == 5 || tag.code == 105 {
            handle = vt.to_string();
            continue;
        }
        validate_tag(
            tag,
            &record,
            (!handle.is_empty()).then_some(handle.as_str()),
            errors,
        );
    }
    push_error(
        errors,
        ParseErrorItem {
            handle: None,
            group_code: Some(0),
            line: stream.last_line,
            value: String::new(),
            message: format!(
                "Unclosed SECTION {sec_name} (started at line {sec_line}): missing ENDSEC before end of file at line {}",
                stream.last_line
            ),
        },
    );
}

fn parse_header(
    stream: &mut PairStream<'_>,
    sec_line: usize,
    header: &mut Header,
    errors: &mut Vec<ParseErrorItem>,
) {
    let mut current_var = String::new();
    let mut extmin = [0.0f64; 3];
    let mut extmax = [0.0f64; 3];
    let mut has_extmin = false;
    let mut has_extmax = false;
    let mut saw_endsec = false;

    while let Some(tag) = stream.next() {
        let vt = tag.value.trim();
        if tag.code == 0 && vt == "ENDSEC" {
            saw_endsec = true;
            break;
        }
        if tag.code == 0 && vt == "SECTION" {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: "SECTION".to_string(),
                    message: format!(
                        "Unclosed HEADER section (started at line {sec_line}): missing ENDSEC before next SECTION at line {}",
                        tag.value_line
                    ),
                },
            );
            stream.unread();
            saw_endsec = true;
            break;
        }
        if tag.code == 0 && vt == "EOF" {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: "EOF".to_string(),
                    message: format!(
                        "Unclosed HEADER section (started at line {sec_line}): missing ENDSEC before EOF at line {}",
                        tag.value_line
                    ),
                },
            );
            saw_endsec = true;
            break;
        }
        if tag.code == 999 {
            continue;
        }
        if tag.code == 0 {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: vt.to_string(),
                    message: format!(
                        "Unexpected record '{vt}' inside HEADER section at line {}",
                        tag.value_line
                    ),
                },
            );
            continue;
        }
        if tag.code == 9 {
            current_var = vt.to_ascii_uppercase();
            continue;
        }
        if current_var.is_empty() {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(tag.code),
                    line: tag.value_line,
                    value: vt.to_string(),
                    message: format!(
                        "Unexpected stray tag (group {}) before header variable at line {}",
                        tag.code, tag.value_line
                    ),
                },
            );
            validate_tag(tag, "HEADER", None, errors);
            continue;
        }

        let ctx = current_var.as_str();
        validate_tag(tag, ctx, None, errors);

        match current_var.as_str() {
            "$ACADVER" if tag.code == 1 => {
                header.acadver = vt.to_string();
                stream.is_r12 = vt.eq_ignore_ascii_case("AC1009");
            }
            "$INSUNITS" if tag.code == 70 => {
                if let Some(v) = try_i64(vt) {
                    header.insunits = v;
                }
            }
            "$DWGCODEPAGE" if tag.code == 3 => header.dwgcodepage = vt.to_string(),
            "$EXTMIN" => match tag.code {
                10 => {
                    if let Some(v) = try_f64(vt) {
                        extmin[0] = v;
                        has_extmin = true;
                    }
                }
                20 => {
                    if let Some(v) = try_f64(vt) {
                        extmin[1] = v;
                    }
                }
                30 => {
                    if let Some(v) = try_f64(vt) {
                        extmin[2] = v;
                    }
                }
                _ => {}
            },
            "$EXTMAX" => match tag.code {
                10 => {
                    if let Some(v) = try_f64(vt) {
                        extmax[0] = v;
                        has_extmax = true;
                    }
                }
                20 => {
                    if let Some(v) = try_f64(vt) {
                        extmax[1] = v;
                    }
                }
                30 => {
                    if let Some(v) = try_f64(vt) {
                        extmax[2] = v;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    if !saw_endsec {
        push_error(
            errors,
            ParseErrorItem {
                handle: None,
                group_code: Some(0),
                line: stream.last_line,
                value: String::new(),
                message: format!(
                    "Unclosed HEADER section (started at line {sec_line}): missing ENDSEC before end of file at line {}",
                    stream.last_line
                ),
            },
        );
    }
    if has_extmin {
        header.extmin = Some(Point3::new(extmin[0], extmin[1], extmin[2]));
    }
    if has_extmax {
        header.extmax = Some(Point3::new(extmax[0], extmax[1], extmax[2]));
    }
}

fn parse_tables(
    stream: &mut PairStream<'_>,
    sec_line: usize,
    layers: &mut HashMap<String, Layer>,
    block_records: &mut Vec<BlockRecord>,
    errors: &mut Vec<ParseErrorItem>,
) {
    let mut in_table: Option<(String, usize)> = None;
    while let Some(tag) = stream.next() {
        let vt = tag.value.trim();
        if tag.code == 0 && vt == "ENDSEC" {
            if let Some((tname, tline)) = in_table.take() {
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(0),
                        line: tag.value_line,
                        value: "ENDSEC".to_string(),
                        message: format!(
                            "Unclosed TABLE {tname} (started at line {tline}): missing ENDTAB before ENDSEC at line {}",
                            tag.value_line
                        ),
                    },
                );
            }
            return;
        }
        if tag.code == 0 && vt == "SECTION" {
            if let Some((tname, tline)) = in_table.take() {
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(0),
                        line: tag.value_line,
                        value: "SECTION".to_string(),
                        message: format!(
                            "Unclosed TABLE {tname} (started at line {tline}): missing ENDTAB before next SECTION at line {}",
                            tag.value_line
                        ),
                    },
                );
            }
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: "SECTION".to_string(),
                    message: format!(
                        "Unclosed TABLES section (started at line {sec_line}): missing ENDSEC before next SECTION at line {}",
                        tag.value_line
                    ),
                },
            );
            stream.unread();
            return;
        }
        if tag.code == 0 && vt == "EOF" {
            if let Some((tname, tline)) = in_table.take() {
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(0),
                        line: tag.value_line,
                        value: "EOF".to_string(),
                        message: format!(
                            "Unclosed TABLE {tname} (started at line {tline}): missing ENDTAB before EOF at line {}",
                            tag.value_line
                        ),
                    },
                );
            }
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: "EOF".to_string(),
                    message: format!(
                        "Unclosed TABLES section (started at line {sec_line}): missing ENDSEC before EOF at line {}",
                        tag.value_line
                    ),
                },
            );
            return;
        }
        if tag.code == 0 && vt == "TABLE" {
            if let Some((prev_name, prev_line)) = in_table.take() {
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(0),
                        line: tag.value_line,
                        value: "TABLE".to_string(),
                        message: format!(
                            "Unclosed TABLE {prev_name} (started at line {prev_line}): missing ENDTAB before next TABLE at line {}",
                            tag.value_line
                        ),
                    },
                );
            }
            let rec = stream.collect_record();
            validate_record_tags(&rec, "TABLE", None, errors);
            let tname = rec
                .iter()
                .find(|t| t.code == 2)
                .map(|t| t.value.trim().to_ascii_uppercase())
                .unwrap_or_default();
            in_table = Some((tname, tag.value_line));
            continue;
        }
        if tag.code == 0 && vt == "ENDTAB" {
            if in_table.is_none() {
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(0),
                        line: tag.value_line,
                        value: "ENDTAB".to_string(),
                        message: format!(
                            "Unexpected ENDTAB outside TABLE at line {}",
                            tag.value_line
                        ),
                    },
                );
            }
            in_table = None;
            continue;
        }
        if tag.code == 0 {
            let rec = stream.collect_record();
            let rec_type = vt.to_ascii_uppercase();
            validate_record_tags(&rec, &rec_type, None, errors);
            if let Some((ref tname, _)) = in_table {
                if tname == "LAYER" && rec_type == "LAYER" {
                    if let Some(layer) = build_layer(&rec) {
                        layers.insert(layer.name.clone(), layer);
                    }
                } else if tname == "BLOCK_RECORD" && rec_type == "BLOCK_RECORD" {
                    if let Some(br) = build_block_record(&rec) {
                        block_records.push(br);
                    }
                }
            } else {
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(0),
                        line: tag.value_line,
                        value: rec_type.clone(),
                        message: format!(
                            "Unexpected record '{rec_type}' outside TABLE in TABLES section at line {}",
                            tag.value_line
                        ),
                    },
                );
            }
        } else if tag.code != 999 {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(tag.code),
                    line: tag.value_line,
                    value: tag.value.trim().to_string(),
                    message: format!(
                        "Unexpected stray tag (group {}) outside record in TABLES section at line {}",
                        tag.code, tag.value_line
                    ),
                },
            );
            validate_record_tags(&[tag], "TABLES", None, errors);
        }
    }
    if let Some((tname, tline)) = in_table.take() {
        push_error(
            errors,
            ParseErrorItem {
                handle: None,
                group_code: Some(0),
                line: stream.last_line,
                value: String::new(),
                message: format!(
                    "Unclosed TABLE {tname} (started at line {tline}): missing ENDTAB before end of file at line {}",
                    stream.last_line
                ),
            },
        );
    }
    push_error(
        errors,
        ParseErrorItem {
            handle: None,
            group_code: Some(0),
            line: stream.last_line,
            value: String::new(),
            message: format!(
                "Unclosed TABLES section (started at line {sec_line}): missing ENDSEC before end of file at line {}",
                stream.last_line
            ),
        },
    );
}

fn build_layer(rec: &[Tag<'_>]) -> Option<Layer> {
    let clean = strip_entity_body(rec);
    let mut handle = String::new();
    let mut name = String::new();
    let mut raw_color = 7;
    let mut true_color = None;
    let mut linetype = "Continuous".to_string();
    let mut lineweight = -3;
    let mut flags = 0;
    let mut plot = true;

    for &tag in &clean {
        let vt = tag.value.trim();
        match tag.code {
            5 => handle = vt.to_string(),
            2 => name = decode_unicode_escapes(vt),
            6 => {
                if !vt.is_empty() {
                    linetype = vt.to_string();
                }
            }
            62 => {
                if let Some(v) = try_i64(vt) {
                    raw_color = v;
                }
            }
            420 => true_color = try_u32(vt),
            70 => {
                if let Some(v) = try_flag_bits(vt) {
                    flags = v;
                }
            }
            290 => {
                if let Some(v) = try_i64(vt) {
                    plot = v != 0;
                }
            }
            370 => {
                if let Some(v) = try_i32(vt) {
                    lineweight = v;
                }
            }
            _ => {}
        }
    }
    if name.is_empty() {
        return None;
    }
    Some(Layer {
        handle,
        name,
        raw_color,
        true_color,
        linetype,
        lineweight,
        flags,
        plot,
    })
}

fn build_block_record(rec: &[Tag<'_>]) -> Option<BlockRecord> {
    let clean = strip_entity_body(rec);
    let mut handle = String::new();
    let mut name = String::new();
    let mut layout_handle = String::new();
    for &tag in &clean {
        let vt = tag.value.trim();
        match tag.code {
            5 => handle = vt.to_string(),
            2 => name = decode_unicode_escapes(vt),
            340 => layout_handle = vt.to_string(),
            _ => {}
        }
    }
    if name.is_empty() {
        return None;
    }
    Some(BlockRecord {
        handle,
        name,
        layout_handle,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeqOutcome {
    Terminated,
    HitBlock(usize),
    HitSection(usize),
    HitEndSec(usize),
    HitEof(usize),
    HitStreamEnd(usize),
}

fn parse_blocks(
    stream: &mut PairStream<'_>,
    sec_line: usize,
    blocks: &mut HashMap<String, Block>,
    errors: &mut Vec<ParseErrorItem>,
) {
    while let Some(tag) = stream.next() {
        let vt = tag.value.trim();
        if tag.code == 0 && vt == "ENDSEC" {
            return;
        }
        if tag.code == 0 && vt == "SECTION" {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: "SECTION".to_string(),
                    message: format!(
                        "Unclosed BLOCKS section (started at line {sec_line}): missing ENDSEC before next SECTION at line {}",
                        tag.value_line
                    ),
                },
            );
            stream.unread();
            return;
        }
        if tag.code == 0 && vt.eq_ignore_ascii_case("ENDBLK") {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: "ENDBLK".to_string(),
                    message: format!("Unexpected ENDBLK outside BLOCK at line {}", tag.value_line),
                },
            );
            let rec = stream.collect_record();
            validate_record_tags(&rec, "ENDBLK", None, errors);
            continue;
        }
        if tag.code == 0 && vt == "EOF" {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: "EOF".to_string(),
                    message: format!(
                        "Unclosed BLOCKS section (started at line {sec_line}): missing ENDSEC before EOF at line {}",
                        tag.value_line
                    ),
                },
            );
            return;
        }
        if tag.code == 0 && vt.eq_ignore_ascii_case("BLOCK") {
            let rec = stream.collect_record();
            let blk_handle = validate_record_tags(&rec, "BLOCK", None, errors);
            let mut block = build_block_header(&rec);
            let outcome = parse_entity_sequence(stream, &mut block.entities, "ENDBLK", errors);
            match outcome {
                SeqOutcome::Terminated => {}
                SeqOutcome::HitBlock(line) => {
                    push_error(
                        errors,
                        ParseErrorItem {
                            handle: blk_handle,
                            group_code: Some(0),
                            line,
                            value: "BLOCK".to_string(),
                            message: format!(
                                "Unclosed BLOCK '{}' (started at line {}): missing ENDBLK before next BLOCK at line {line}",
                                block.name, tag.value_line
                            ),
                        },
                    );
                }
                SeqOutcome::HitSection(line) => {
                    push_error(
                        errors,
                        ParseErrorItem {
                            handle: blk_handle,
                            group_code: Some(0),
                            line,
                            value: "SECTION".to_string(),
                            message: format!(
                                "Unclosed BLOCK '{}' (started at line {}): missing ENDBLK before next SECTION at line {line}",
                                block.name, tag.value_line
                            ),
                        },
                    );
                    push_error(
                        errors,
                        ParseErrorItem {
                            handle: None,
                            group_code: Some(0),
                            line,
                            value: "SECTION".to_string(),
                            message: format!(
                                "Unclosed BLOCKS section (started at line {sec_line}): missing ENDSEC before next SECTION at line {line}"
                            ),
                        },
                    );
                    if !block.name.is_empty() {
                        blocks.insert(block.name.clone(), block);
                    }
                    return;
                }
                SeqOutcome::HitEndSec(line) => {
                    push_error(
                        errors,
                        ParseErrorItem {
                            handle: blk_handle,
                            group_code: Some(0),
                            line,
                            value: "ENDSEC".to_string(),
                            message: format!(
                                "Unclosed BLOCK '{}' (started at line {}): missing ENDBLK before ENDSEC at line {line}",
                                block.name, tag.value_line
                            ),
                        },
                    );
                    if !block.name.is_empty() {
                        blocks.insert(block.name.clone(), block);
                    }
                    return;
                }
                SeqOutcome::HitEof(line) => {
                    push_error(
                        errors,
                        ParseErrorItem {
                            handle: blk_handle,
                            group_code: Some(0),
                            line,
                            value: "EOF".to_string(),
                            message: format!(
                                "Unclosed BLOCK '{}' (started at line {}): missing ENDBLK before EOF at line {line}",
                                block.name, tag.value_line
                            ),
                        },
                    );
                    push_error(
                        errors,
                        ParseErrorItem {
                            handle: None,
                            group_code: Some(0),
                            line,
                            value: "EOF".to_string(),
                            message: format!(
                                "Unclosed BLOCKS section (started at line {sec_line}): missing ENDSEC before EOF at line {line}"
                            ),
                        },
                    );
                    if !block.name.is_empty() {
                        blocks.insert(block.name.clone(), block);
                    }
                    return;
                }
                SeqOutcome::HitStreamEnd(line) => {
                    push_error(
                        errors,
                        ParseErrorItem {
                            handle: blk_handle,
                            group_code: Some(0),
                            line,
                            value: String::new(),
                            message: format!(
                                "Unclosed BLOCK '{}' (started at line {}): missing ENDBLK before end of file at line {line}",
                                block.name, tag.value_line
                            ),
                        },
                    );
                    push_error(
                        errors,
                        ParseErrorItem {
                            handle: None,
                            group_code: Some(0),
                            line,
                            value: String::new(),
                            message: format!(
                                "Unclosed BLOCKS section (started at line {sec_line}): missing ENDSEC before end of file at line {line}"
                            ),
                        },
                    );
                    if !block.name.is_empty() {
                        blocks.insert(block.name.clone(), block);
                    }
                    return;
                }
            }
            if !block.name.is_empty() {
                blocks.insert(block.name.clone(), block);
            }
        } else if tag.code == 0 {
            let rec_type = vt.to_ascii_uppercase();
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: rec_type.clone(),
                    message: format!(
                        "Unexpected record '{rec_type}' outside BLOCK in BLOCKS section at line {}",
                        tag.value_line
                    ),
                },
            );
            let rec = stream.collect_record();
            validate_record_tags(&rec, &rec_type, None, errors);
        } else if tag.code != 999 {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(tag.code),
                    line: tag.value_line,
                    value: tag.value.trim().to_string(),
                    message: format!(
                        "Unexpected stray tag (group {}) outside BLOCK in BLOCKS section at line {}",
                        tag.code, tag.value_line
                    ),
                },
            );
            validate_record_tags(&[tag], "BLOCKS", None, errors);
        }
    }
    push_error(
        errors,
        ParseErrorItem {
            handle: None,
            group_code: Some(0),
            line: stream.last_line,
            value: String::new(),
            message: format!(
                "Unclosed BLOCKS section (started at line {sec_line}): missing ENDSEC before end of file at line {}",
                stream.last_line
            ),
        },
    );
}

fn build_block_header(rec: &[Tag<'_>]) -> Block {
    let clean = strip_entity_body(rec);
    let mut name = String::new();
    let mut handle = String::new();
    let mut owner_handle = String::new();
    let mut flags = 0;
    let mut xref_path = String::new();
    let mut base = Point3::ZERO;

    for &tag in &clean {
        let vt = tag.value.trim();
        match tag.code {
            1 => xref_path = vt.to_string(),
            2 => name = decode_unicode_escapes(vt),
            3 if name.is_empty() => name = decode_unicode_escapes(vt),
            5 => handle = vt.to_string(),
            330 => owner_handle = vt.to_string(),
            70 => {
                if let Some(v) = try_flag_bits(vt) {
                    flags = v;
                }
            }
            10 => {
                if let Some(v) = try_f64(vt) {
                    base.x = v;
                }
            }
            20 => {
                if let Some(v) = try_f64(vt) {
                    base.y = v;
                }
            }
            30 => {
                if let Some(v) = try_f64(vt) {
                    base.z = v;
                }
            }
            _ => {}
        }
    }
    Block {
        name,
        handle,
        owner_handle,
        flags,
        xref_path,
        base_point: base,
        entities: Vec::new(),
    }
}

fn parse_entities_section(
    stream: &mut PairStream<'_>,
    sec_line: usize,
    entities: &mut Vec<Entity>,
    errors: &mut Vec<ParseErrorItem>,
) {
    match parse_entity_sequence(stream, entities, "ENDSEC", errors) {
        SeqOutcome::Terminated | SeqOutcome::HitEndSec(_) | SeqOutcome::HitBlock(_) => {}
        SeqOutcome::HitSection(line) => {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line,
                    value: "SECTION".to_string(),
                    message: format!(
                        "Unclosed ENTITIES section (started at line {sec_line}): missing ENDSEC before next SECTION at line {line}"
                    ),
                },
            );
        }
        SeqOutcome::HitEof(line) => {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line,
                    value: "EOF".to_string(),
                    message: format!(
                        "Unclosed ENTITIES section (started at line {sec_line}): missing ENDSEC before EOF at line {line}"
                    ),
                },
            );
        }
        SeqOutcome::HitStreamEnd(line) => {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line,
                    value: String::new(),
                    message: format!(
                        "Unclosed ENTITIES section (started at line {sec_line}): missing ENDSEC before end of file at line {line}"
                    ),
                },
            );
        }
    }
}

fn parse_entity_sequence(
    stream: &mut PairStream<'_>,
    out: &mut Vec<Entity>,
    terminator: &str,
    errors: &mut Vec<ParseErrorItem>,
) -> SeqOutcome {
    while let Some(tag) = stream.next() {
        let vt = tag.value.trim();
        if tag.code == 0 && vt.eq_ignore_ascii_case(terminator) {
            if terminator.eq_ignore_ascii_case("ENDBLK") {
                let rec = stream.collect_record();
                validate_record_tags(&rec, "ENDBLK", None, errors);
            }
            return SeqOutcome::Terminated;
        }
        if tag.code == 0
            && terminator.eq_ignore_ascii_case("ENDBLK")
            && vt.eq_ignore_ascii_case("BLOCK")
        {
            stream.unread();
            return SeqOutcome::HitBlock(tag.value_line);
        }
        if tag.code == 0 && vt == "SECTION" {
            stream.unread();
            return SeqOutcome::HitSection(tag.value_line);
        }
        if tag.code == 0 && vt == "ENDSEC" {
            return SeqOutcome::HitEndSec(tag.value_line);
        }
        if tag.code == 0 && vt == "EOF" {
            return SeqOutcome::HitEof(tag.value_line);
        }
        if tag.code != 0 {
            if tag.code != 999 {
                push_error(
                    errors,
                    ParseErrorItem {
                        handle: None,
                        group_code: Some(tag.code),
                        line: tag.value_line,
                        value: tag.value.trim().to_string(),
                        message: format!(
                            "Unexpected stray tag (group {}) outside entity at line {}",
                            tag.code, tag.value_line
                        ),
                    },
                );
                validate_record_tags(&[tag], "ENTITIES", None, errors);
            }
            continue;
        }

        let etype = vt.to_ascii_uppercase();
        let ent_line = tag.value_line;
        let rec = stream.collect_record();
        let ent_handle = validate_record_tags(&rec, &etype, None, errors);
        if terminator.eq_ignore_ascii_case("ENDSEC")
            && matches!(etype.as_str(), "BLOCK" | "ENDBLK" | "TABLE" | "ENDTAB")
        {
            push_error(
                errors,
                ParseErrorItem {
                    handle: ent_handle,
                    group_code: Some(0),
                    line: ent_line,
                    value: etype.clone(),
                    message: format!(
                        "Unexpected {etype} marker inside ENTITIES section at line {ent_line}"
                    ),
                },
            );
            continue;
        }

        match etype.as_str() {
            "POLYLINE" => {
                let mut ent = build_entity(&etype, &rec, stream.is_r12);
                let mut verts: Vec<(Point3, f64)> = Vec::new();
                let mut saw_seqend = false;
                while let Some(stag) = stream.peek() {
                    if stag.code != 0 {
                        stream.next();
                        continue;
                    }
                    let svt = stag.value.trim().to_ascii_uppercase();
                    if svt == "VERTEX" {
                        stream.next();
                        let vrec = stream.collect_record();
                        validate_record_tags(&vrec, "VERTEX", ent_handle.as_deref(), errors);
                        let vclean = strip_entity_body(&vrec);
                        let mut pt = Point3::ZERO;
                        let mut bulge = 0.0;
                        let mut vflags = 0;
                        let mut face = [0; 4];
                        for &vtg in &vclean {
                            match vtg.code {
                                71..=74 => {
                                    if let Some(v) = try_i64(vtg.value) {
                                        face[(vtg.code - 71) as usize] = if v > i64::from(i32::MAX)
                                        {
                                            i32::MAX
                                        } else if v < i64::from(i32::MIN + 1) {
                                            i32::MIN + 1
                                        } else {
                                            v as i32
                                        };
                                    }
                                }
                                10 => {
                                    if let Some(v) = try_f64(vtg.value) {
                                        pt.x = v;
                                    }
                                }
                                20 => {
                                    if let Some(v) = try_f64(vtg.value) {
                                        pt.y = v;
                                    }
                                }
                                30 => {
                                    if let Some(v) = try_f64(vtg.value) {
                                        pt.z = v;
                                    }
                                }
                                42 => {
                                    if let Some(v) = try_f64(vtg.value) {
                                        bulge = v;
                                    }
                                }
                                70 => {
                                    if let Some(v) = try_flag_bits(vtg.value) {
                                        vflags = v;
                                    }
                                }
                                _ => {}
                            }
                        }
                        // Skip polyface mesh face-index pseudo-vertices (128 without 64)
                        if (vflags & 128) == 0 || (vflags & 64) != 0 {
                            verts.push((pt, bulge));
                        } else if let EntityKind::Polyline {
                            mesh: Some(MeshTopology::Polyface(faces)),
                            ..
                        } = &mut ent.kind
                        {
                            faces.push(face);
                        }
                    } else if svt == "SEQEND" {
                        stream.next();
                        let srec = stream.collect_record();
                        validate_record_tags(&srec, "SEQEND", ent_handle.as_deref(), errors);
                        saw_seqend = true;
                        break;
                    } else {
                        break;
                    }
                }
                if !saw_seqend {
                    let line = stream
                        .peek()
                        .map(|t| t.value_line)
                        .unwrap_or(stream.last_line);
                    let handle_desc = ent_handle
                        .as_deref()
                        .map(|h| format!(" (handle #{h})"))
                        .unwrap_or_default();
                    push_error(
                        errors,
                        ParseErrorItem {
                            handle: ent_handle,
                            group_code: Some(0),
                            line,
                            value: String::new(),
                            message: format!(
                                "Unclosed POLYLINE{handle_desc} started at line {ent_line}: missing SEQEND (reached line {line})"
                            ),
                        },
                    );
                }
                if let EntityKind::Polyline {
                    ref mut vertices, ..
                } = ent.kind
                {
                    *vertices = verts;
                }
                out.push(ent);
            }
            "INSERT" => {
                let clean_ins = strip_entity_body(&rec);
                let has_attribs = clean_ins
                    .iter()
                    .any(|t| t.code == 66 && try_i64(t.value).is_some_and(|v| v != 0));
                let mut ent = build_entity(&etype, &rec, stream.is_r12);
                if has_attribs {
                    let mut attribs = Vec::new();
                    let mut saw_seqend = false;
                    while let Some(stag) = stream.peek() {
                        if stag.code != 0 {
                            stream.next();
                            continue;
                        }
                        let svt = stag.value.trim().to_ascii_uppercase();
                        if svt == "ATTRIB" {
                            stream.next();
                            let mut arec = stream.collect_record();
                            // Some writers attach MTEXT as a separate record before SEQEND.
                            if let Some(t) = stream.peek().filter(|t| {
                                t.code == 0 && t.value.trim().eq_ignore_ascii_case("MTEXT")
                            }) {
                                stream.next();
                                let mrec = stream.collect_record();
                                // Insert before any trailing 1001 XDATA or top-level AcDbXrecord on
                                // the ATTRIB so find_embedded_split sees the attached MTEXT record.
                                let mut app_depth = 0usize;
                                let mut ins_pos = arec.len();
                                for (idx, x) in arec.iter().enumerate() {
                                    if x.code == 1001 {
                                        ins_pos = idx;
                                        break;
                                    }
                                    if x.code == 102 {
                                        let vt = x.value.trim();
                                        if vt.starts_with('{') {
                                            app_depth += 1;
                                        } else if vt == "}" {
                                            app_depth = app_depth.saturating_sub(1);
                                        }
                                        continue;
                                    }
                                    if app_depth == 0
                                        && x.code == 100
                                        && x.value.trim().eq_ignore_ascii_case("AcDbXrecord")
                                    {
                                        ins_pos = idx;
                                        break;
                                    }
                                }
                                let mut tail = arec.split_off(ins_pos);
                                arec.push(Tag {
                                    code: 101,
                                    value: "Embedded Object",
                                    ..t
                                });
                                arec.extend(mrec);
                                arec.append(&mut tail);
                            }
                            validate_record_tags(&arec, "ATTRIB", ent_handle.as_deref(), errors);
                            attribs.push(build_entity("ATTRIB", &arec, stream.is_r12));
                        } else if svt == "SEQEND" {
                            stream.next();
                            let srec = stream.collect_record();
                            validate_record_tags(&srec, "SEQEND", ent_handle.as_deref(), errors);
                            saw_seqend = true;
                            break;
                        } else {
                            break;
                        }
                    }
                    if !saw_seqend {
                        let line = stream
                            .peek()
                            .map(|t| t.value_line)
                            .unwrap_or(stream.last_line);
                        let handle_desc = ent_handle
                            .as_deref()
                            .map(|h| format!(" (handle #{h})"))
                            .unwrap_or_default();
                        push_error(
                            errors,
                            ParseErrorItem {
                                handle: ent_handle,
                                group_code: Some(0),
                                line,
                                value: String::new(),
                                message: format!(
                                    "Unclosed INSERT{handle_desc} attribute sequence started at line {ent_line}: missing SEQEND (reached line {line})"
                                ),
                            },
                        );
                    }
                    if let EntityKind::Insert {
                        attribs: ref mut a, ..
                    } = ent.kind
                    {
                        *a = attribs;
                    }
                }
                out.push(ent);
            }
            "SEQEND" | "VERTEX" => {
                // Orphaned sub-entity; skip quietly
            }
            _ => {
                out.push(build_entity(&etype, &rec, stream.is_r12));
            }
        }
    }
    SeqOutcome::HitStreamEnd(stream.last_line)
}

fn parse_common(etype: &str, rec: &[Tag<'_>]) -> CommonEntity {
    let mut common = CommonEntity::new(etype.to_string());
    let mut in_entity_subclass = true;
    let mut app_depth = 0usize;
    for &tag in rec {
        let vt = tag.value.trim();
        if tag.code == 102 {
            if vt.starts_with('{') {
                app_depth += 1;
            } else if vt.ends_with('}') {
                app_depth = app_depth.saturating_sub(1);
            }
            continue;
        }
        if app_depth != 0 {
            continue;
        }
        if tag.code == 100 {
            // Stop parsing generic entity codes once inside a specialized subclass where codes collide
            in_entity_subclass = vt == "AcDbEntity";
        }
        match tag.code {
            5 => common.handle = vt.to_string(),
            330 if common.owner_handle.is_empty() => common.owner_handle = vt.to_string(),
            8 => {
                if !vt.is_empty() {
                    common.layer = decode_unicode_escapes(vt);
                }
            }
            6 if in_entity_subclass || common.linetype.is_none() => {
                common.linetype = Some(vt.to_string());
            }
            60 if in_entity_subclass => {
                if let Some(v) = try_i64(vt) {
                    common.invisible = v != 0;
                }
            }
            62 if in_entity_subclass => {
                if let Some(v) = try_i32(vt) {
                    common.color = v;
                }
            }
            420 if in_entity_subclass => common.true_color = try_u32(vt),
            67 if in_entity_subclass => {
                if let Some(v) = try_i64(vt) {
                    common.paperspace = v != 0;
                }
            }
            370 if in_entity_subclass => {
                if let Some(v) = try_i32(vt) {
                    common.lineweight = Some(v);
                }
            }
            210 => {
                if let Some(v) = try_f64(vt) {
                    common.extrusion.x = v;
                }
            }
            220 => {
                if let Some(v) = try_f64(vt) {
                    common.extrusion.y = v;
                }
            }
            230 => {
                if let Some(v) = try_f64(vt) {
                    common.extrusion.z = v;
                }
            }
            _ => {}
        }
    }
    common
}

fn build_entity(etype: &str, rec: &[Tag<'_>], is_r12: bool) -> Entity {
    // R2018 ATTRIB and ATTDEF store a plain first-line fallback and a separate
    // embedded MTEXT record. Group 1, positioning, colour and alignment codes can repeat.
    let (raw_main, embedded) = if etype == "ATTRIB" || etype == "ATTDEF" {
        match find_embedded_split(rec) {
            Some(i) => (&rec[..i], Some(&rec[i..])),
            None => (rec, None),
        }
    } else {
        (rec, None)
    };
    let clean_rec = strip_entity_body(raw_main);
    let rec = clean_rec.as_slice();
    let mut common = parse_common(etype, rec);
    let kind = match etype {
        "LINE" => {
            let mut s = Point3::ZERO;
            let mut e = Point3::ZERO;
            for &tag in rec {
                match tag.code {
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            s.x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            s.y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            s.z = v;
                        }
                    }
                    11 => {
                        if let Some(v) = try_f64(tag.value) {
                            e.x = v;
                        }
                    }
                    21 => {
                        if let Some(v) = try_f64(tag.value) {
                            e.y = v;
                        }
                    }
                    31 => {
                        if let Some(v) = try_f64(tag.value) {
                            e.z = v;
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Line { start: s, end: e }
        }
        "POINT" => {
            let mut p = Point3::ZERO;
            for &tag in rec {
                match tag.code {
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            p.x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            p.y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            p.z = v;
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Point { location: p }
        }
        "CIRCLE" => {
            let mut center = Point3::ZERO;
            let mut radius = 0.0;
            for &tag in rec {
                match tag.code {
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            center.x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            center.y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            center.z = v;
                        }
                    }
                    40 => {
                        if let Some(v) = try_f64(tag.value) {
                            radius = v;
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Circle { center, radius }
        }
        "ARC" => {
            let mut center = Point3::ZERO;
            let mut radius = 0.0;
            let mut start_deg = 0.0;
            let mut end_deg = 360.0;
            for &tag in rec {
                match tag.code {
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            center.x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            center.y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            center.z = v;
                        }
                    }
                    40 => {
                        if let Some(v) = try_f64(tag.value) {
                            radius = v;
                        }
                    }
                    50 => {
                        if let Some(v) = try_f64(tag.value) {
                            start_deg = v;
                        }
                    }
                    51 => {
                        if let Some(v) = try_f64(tag.value) {
                            end_deg = v;
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Arc {
                center,
                radius,
                start_deg,
                end_deg,
            }
        }
        "LWPOLYLINE" => {
            let mut vertices: Vec<LwVertex> = Vec::new();
            let mut closed = false;
            let mut elevation = 0.0;
            for &tag in rec {
                match tag.code {
                    70 => {
                        if let Some(v) = try_flag_bits(tag.value) {
                            closed = (v & 1) != 0;
                        }
                    }
                    38 => {
                        if let Some(v) = try_f64(tag.value) {
                            elevation = v;
                        }
                    }
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            vertices.push(LwVertex {
                                x: v,
                                y: 0.0,
                                bulge: 0.0,
                            });
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            if let Some(last) = vertices.last_mut() {
                                last.y = v;
                            }
                        }
                    }
                    42 => {
                        if let Some(v) = try_f64(tag.value) {
                            if let Some(last) = vertices.last_mut() {
                                last.bulge = v;
                            }
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::LwPolyline {
                vertices,
                closed,
                elevation,
            }
        }
        "POLYLINE" => {
            let mut flags = 0;
            for &tag in rec {
                if tag.code == 70 {
                    if let Some(v) = try_flag_bits(tag.value) {
                        flags = v;
                    }
                }
            }
            let dim = |code| {
                rec.iter()
                    .find(|t| t.code == code)
                    .and_then(|t| try_i32(t.value))
                    .unwrap_or(0)
                    .max(0) as usize
            };
            let mesh = if flags & 64 != 0 {
                Some(MeshTopology::Polyface(Vec::new()))
            } else if flags & 16 != 0 {
                Some(MeshTopology::Grid {
                    m: dim(71),
                    n: dim(72),
                    closed_n: flags & 32 != 0,
                })
            } else {
                None
            };
            EntityKind::Polyline {
                vertices: Vec::new(),
                closed: (flags & 1) != 0,
                is_3d: (flags & (8 | 16 | 64)) != 0,
                elevation: rec
                    .iter()
                    .find(|t| t.code == 30)
                    .and_then(|t| try_f64(t.value)),
                mesh,
            }
        }
        "ELLIPSE" => {
            let mut center = Point3::ZERO;
            let mut major = Point3::new(1.0, 0.0, 0.0);
            let mut ratio = 1.0;
            let mut start_param = 0.0;
            let mut end_param = std::f64::consts::TAU;
            for &tag in rec {
                match tag.code {
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            center.x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            center.y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            center.z = v;
                        }
                    }
                    11 => {
                        if let Some(v) = try_f64(tag.value) {
                            major.x = v;
                        }
                    }
                    21 => {
                        if let Some(v) = try_f64(tag.value) {
                            major.y = v;
                        }
                    }
                    31 => {
                        if let Some(v) = try_f64(tag.value) {
                            major.z = v;
                        }
                    }
                    40 => {
                        if let Some(v) = try_f64(tag.value) {
                            ratio = v;
                        }
                    }
                    41 => {
                        if let Some(v) = try_f64(tag.value) {
                            start_param = v;
                        }
                    }
                    42 => {
                        if let Some(v) = try_f64(tag.value) {
                            end_param = v;
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Ellipse {
                center,
                major,
                ratio,
                start_param,
                end_param,
            }
        }
        "SPLINE" => {
            let mut degree = 3usize;
            let mut flags = 0;
            let mut knots = Vec::new();
            let mut weights = Vec::new();
            let mut control_points: Vec<Point3> = Vec::new();
            let mut fit_points: Vec<Point3> = Vec::new();
            for &tag in rec {
                match tag.code {
                    70 => {
                        if let Some(v) = try_flag_bits(tag.value) {
                            flags = v;
                        }
                    }
                    71 => {
                        if let Some(v) = try_i64(tag.value) {
                            degree = if v <= 1 {
                                1
                            } else {
                                usize::try_from(v).unwrap_or(usize::MAX)
                            };
                        }
                    }
                    40 => {
                        if let Some(v) = try_f64(tag.value) {
                            knots.push(v);
                        }
                    }
                    41 => {
                        if let Some(v) = try_f64(tag.value) {
                            weights.push(v);
                        }
                    }
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            control_points.push(Point3::new(v, 0.0, 0.0));
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            if let Some(p) = control_points.last_mut() {
                                p.y = v;
                            }
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            if let Some(p) = control_points.last_mut() {
                                p.z = v;
                            }
                        }
                    }
                    11 => {
                        if let Some(v) = try_f64(tag.value) {
                            fit_points.push(Point3::new(v, 0.0, 0.0));
                        }
                    }
                    21 => {
                        if let Some(v) = try_f64(tag.value) {
                            if let Some(p) = fit_points.last_mut() {
                                p.y = v;
                            }
                        }
                    }
                    31 => {
                        if let Some(v) = try_f64(tag.value) {
                            if let Some(p) = fit_points.last_mut() {
                                p.z = v;
                            }
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Spline {
                degree,
                flags,
                knots,
                control_points,
                weights,
                fit_points,
            }
        }
        "SOLID" | "TRACE" | "3DFACE" => {
            let mut p = [Point3::ZERO; 4];
            let mut has3 = false;
            for &tag in rec {
                match tag.code {
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[0].x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[0].y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[0].z = v;
                        }
                    }
                    11 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[1].x = v;
                        }
                    }
                    21 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[1].y = v;
                        }
                    }
                    31 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[1].z = v;
                        }
                    }
                    12 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[2].x = v;
                        }
                    }
                    22 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[2].y = v;
                        }
                    }
                    32 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[2].z = v;
                        }
                    }
                    13 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[3].x = v;
                            has3 = true;
                        }
                    }
                    23 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[3].y = v;
                            has3 = true;
                        }
                    }
                    33 => {
                        if let Some(v) = try_f64(tag.value) {
                            p[3].z = v;
                        }
                    }
                    _ => {}
                }
            }
            let points = if has3 {
                vec![p[0], p[1], p[2], p[3]]
            } else {
                vec![p[0], p[1], p[2]]
            };
            EntityKind::Solid {
                points,
                is_3dface: etype == "3DFACE",
            }
        }
        "HATCH" => parse_hatch(rec),
        "INSERT" => {
            let mut block_name = String::new();
            let mut insert = Point3::ZERO;
            let mut xscale = 1.0;
            let mut yscale = 1.0;
            let mut zscale = 1.0;
            let mut rotation_deg = 0.0;
            let mut col_count = 1;
            let mut row_count = 1;
            let mut col_spacing = 0.0;
            let mut row_spacing = 0.0;
            for &tag in rec {
                match tag.code {
                    2 => block_name = decode_unicode_escapes(tag.value.trim()),
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            insert.x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            insert.y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            insert.z = v;
                        }
                    }
                    41 => {
                        if let Some(v) = try_f64(tag.value) {
                            xscale = v;
                        }
                    }
                    42 => {
                        if let Some(v) = try_f64(tag.value) {
                            yscale = v;
                        }
                    }
                    43 => {
                        if let Some(v) = try_f64(tag.value) {
                            zscale = v;
                        }
                    }
                    50 => {
                        if let Some(v) = try_f64(tag.value) {
                            rotation_deg = v;
                        }
                    }
                    70 => {
                        if let Some(v) = try_i64(tag.value) {
                            col_count = v.clamp(1, i32::MAX as i64) as i32;
                        }
                    }
                    71 => {
                        if let Some(v) = try_i64(tag.value) {
                            row_count = v.clamp(1, i32::MAX as i64) as i32;
                        }
                    }
                    44 => {
                        if let Some(v) = try_f64(tag.value) {
                            col_spacing = v;
                        }
                    }
                    45 => {
                        if let Some(v) = try_f64(tag.value) {
                            row_spacing = v;
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Insert {
                block_name,
                insert,
                xscale,
                yscale,
                zscale,
                rotation_deg,
                col_count,
                row_count,
                col_spacing,
                row_spacing,
                attribs: Vec::new(),
            }
        }
        "DIMENSION" => {
            let mut block_name = String::new();
            let mut insert = Point3::ZERO;
            let mut defpoint = Point3::ZERO;
            let mut text_midpoint = Point3::ZERO;
            let mut defpoint2 = None;
            let mut defpoint3 = None;
            let mut text_override = String::new();
            let mut measurement = None;
            for &tag in rec {
                match tag.code {
                    2 => block_name = decode_unicode_escapes(tag.value.trim()),
                    1 => text_override = tag.value.to_string(),
                    42 => measurement = try_f64(tag.value),
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            defpoint.x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            defpoint.y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            defpoint.z = v;
                        }
                    }
                    11 => {
                        if let Some(v) = try_f64(tag.value) {
                            text_midpoint.x = v;
                        }
                    }
                    21 => {
                        if let Some(v) = try_f64(tag.value) {
                            text_midpoint.y = v;
                        }
                    }
                    31 => {
                        if let Some(v) = try_f64(tag.value) {
                            text_midpoint.z = v;
                        }
                    }
                    12 => insert.x = try_f64(tag.value).unwrap_or_default(),
                    22 => insert.y = try_f64(tag.value).unwrap_or_default(),
                    32 => insert.z = try_f64(tag.value).unwrap_or_default(),
                    13 => {
                        if let Some(v) = try_f64(tag.value) {
                            defpoint2.get_or_insert(Point3::ZERO).x = v;
                        }
                    }
                    23 => {
                        if let Some(v) = try_f64(tag.value) {
                            defpoint2.get_or_insert(Point3::ZERO).y = v;
                        }
                    }
                    33 => {
                        if let Some(v) = try_f64(tag.value) {
                            defpoint2.get_or_insert(Point3::ZERO).z = v;
                        }
                    }
                    14 => {
                        if let Some(v) = try_f64(tag.value) {
                            defpoint3.get_or_insert(Point3::ZERO).x = v;
                        }
                    }
                    24 => {
                        if let Some(v) = try_f64(tag.value) {
                            defpoint3.get_or_insert(Point3::ZERO).y = v;
                        }
                    }
                    34 => {
                        if let Some(v) = try_f64(tag.value) {
                            defpoint3.get_or_insert(Point3::ZERO).z = v;
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Dimension {
                block_name,
                insert,
                defpoint,
                text_midpoint,
                defpoint2,
                defpoint3,
                text_override,
                measurement,
            }
        }
        "TEXT" | "ATTRIB" | "ATTDEF" => {
            let is_attr = etype == "ATTRIB" || etype == "ATTDEF";
            let mut text = String::new();
            let mut chunks = String::new();
            let mut insert = Point3::ZERO;
            let mut align: Option<Point3> = None;
            let mut height = 2.5;
            let mut rotation_deg = 0.0;
            let mut width_factor = 1.0;
            let mut halign = 0;
            let mut valign = 0;
            let mut multiline = false;
            let mut generation_flags = 0;
            let mut attdef_constant = false;
            // R12 ATTRIB/ATTDEF has no subclasses. Without an explicit R12 header,
            // keep reporting ambiguous 71=2 records as incomplete MTEXT.
            let mut text_fields = etype == "TEXT" || is_r12;
            let mut attribute_fields = false;

            for &tag in rec {
                match tag.code {
                    // ATTRIB/ATTDEF reuse 71/72 after the AcDbText subclass for
                    // attribute type and record count, not text placement.
                    100 if is_attr => {
                        let sub = tag.value.trim();
                        text_fields = sub == "AcDbText";
                        attribute_fields =
                            sub == "AcDbAttribute" || sub == "AcDbAttributeDefinition";
                    }
                    3 if etype == "ATTRIB" => chunks.push_str(tag.value),
                    1 => text = tag.value.to_string(),
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            insert.x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            insert.y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            insert.z = v;
                        }
                    }
                    11 => {
                        if let Some(v) = try_f64(tag.value) {
                            align.get_or_insert(Point3::ZERO).x = v;
                        }
                    }
                    21 => {
                        if let Some(v) = try_f64(tag.value) {
                            align.get_or_insert(Point3::ZERO).y = v;
                        }
                    }
                    31 => {
                        if let Some(v) = try_f64(tag.value) {
                            align.get_or_insert(Point3::ZERO).z = v;
                        }
                    }
                    40 => {
                        if let Some(v) = try_f64(tag.value) {
                            height = v;
                        }
                    }
                    41 => {
                        if let Some(v) = try_f64(tag.value) {
                            width_factor = v;
                        }
                    }
                    50 => {
                        if let Some(v) = try_f64(tag.value) {
                            rotation_deg = v;
                        }
                    }
                    70 if is_attr => {
                        if let Some(v) = try_flag_bits(tag.value) {
                            common.invisible |= (v & 1) != 0;
                            if etype == "ATTDEF" {
                                attdef_constant = (v & 2) != 0;
                            }
                        }
                    }
                    71 if text_fields => generation_flags = try_flag_bits(tag.value).unwrap_or(0),
                    71 if is_attr => multiline = matches!(try_i32(tag.value), Some(2 | 4)),
                    72 if !attribute_fields => {
                        if let Some(v) = try_i32(tag.value) {
                            halign = v;
                        }
                    }
                    73 | 74
                        if (etype == "TEXT" && tag.code == 73) || (is_attr && tag.code == 74) =>
                    {
                        if let Some(v) = try_i32(tag.value) {
                            valign = v;
                        }
                    }
                    _ => {}
                }
            }
            if common.invisible && etype == "ATTRIB" {
                EntityKind::Other
            } else if is_attr
                && (embedded.is_some() || multiline || !chunks.is_empty() || text.contains(r"\P"))
            {
                let inner = if let Some((marker, body)) =
                    embedded.and_then(|tags| tags.split_first())
                {
                    // Only the first embedded object belongs to this text; stop before any
                    // subsequent top-level embedded object, trailing AcDbXrecord, or XDATA (1001).
                    let body_stripped = strip_entity_body(body);
                    let end = body_stripped
                        .iter()
                        .position(|t| t.code == 101)
                        .unwrap_or(body_stripped.len());
                    let multiple = body_stripped.get(end).is_some_and(|t| t.code == 101);
                    let body_clean = &body_stripped[..end];
                    let parent_extrusion = common.extrusion;
                    let mut mtext = build_entity("MTEXT", body_clean, is_r12);
                    if body_clean.iter().any(|t| matches!(t.code, 210 | 220 | 230)) {
                        common.extrusion = mtext.common.extrusion;
                    }
                    if let EntityKind::MText {
                        insert: pos,
                        height: h,
                        text: content,
                        attachment,
                        warning: note,
                        ..
                    } = &mut mtext.kind
                    {
                        if !body_clean.iter().any(|t| t.code == 10) {
                            *pos = Transform2D::ocs_to_wcs(insert, parent_extrusion);
                        }
                        if !body_clean.iter().any(|t| t.code == 40) {
                            *h = height;
                        }
                        *note = if marker.code == 101
                            && !marker.value.trim().eq_ignore_ascii_case("Embedded Object")
                        {
                            Some("unknown embedded attribute format")
                        } else if multiple {
                            Some("multiple embedded attribute objects, only the first rendered")
                        } else if !body_clean.iter().any(|t| t.code == 1)
                            || (content.is_empty() && !text.is_empty())
                        {
                            Some("incomplete embedded MTEXT attribute data")
                        } else if !(1..=9).contains(attachment)
                            || body_clean.iter().any(|t| match t.code {
                                72 => !matches!(try_i32(t.value), Some(1 | 5)),
                                75 => try_i32(t.value) != Some(0),
                                _ => false,
                            })
                        {
                            Some("unsupported embedded MTEXT attachment, flow direction or columns")
                        } else {
                            None
                        };
                        if content.is_empty() {
                            *content = text;
                        }
                    }
                    mtext.kind
                } else {
                    let warning = if (multiline && chunks.is_empty() && !text.contains(r"\P"))
                        || !rec.iter().any(|t| t.code == 1)
                    {
                        Some("multiline attribute missing embedded MTEXT or final text segment")
                    } else {
                        None
                    };
                    chunks.push_str(&text);
                    let anchor_ocs = align
                        .filter(|_| halign != 0 || valign != 0)
                        .unwrap_or(insert);
                    let anchor = Transform2D::ocs_to_wcs(anchor_ocs, common.extrusion);
                    let row = match valign {
                        3 => 0,
                        2 => 1,
                        _ => 2,
                    };
                    let col = match halign {
                        1 | 4 => 1,
                        2 => 2,
                        _ => 0,
                    };
                    EntityKind::MText {
                        text: chunks,
                        insert: anchor,
                        x_dir: None,
                        height,
                        ref_width: 0.0,
                        rotation_deg,
                        attachment: 1 + row * 3 + col,
                        width_factor,
                        warning,
                    }
                };
                if etype == "ATTDEF" {
                    EntityKind::AttDef {
                        constant: attdef_constant,
                        content: Box::new(inner),
                    }
                } else {
                    inner
                }
            } else {
                let inner = EntityKind::Text(TextData {
                    text,
                    insert,
                    align,
                    height,
                    rotation_deg,
                    width_factor,
                    generation_flags,
                    halign,
                    valign,
                });
                if etype == "ATTDEF" {
                    EntityKind::AttDef {
                        constant: attdef_constant,
                        content: Box::new(inner),
                    }
                } else {
                    inner
                }
            }
        }
        "MTEXT" => {
            let mut text_chunks = String::new();
            let mut tail_text = String::new();
            let mut insert = Point3::ZERO;
            let mut x_dir: Option<Point3> = None;
            let mut height = 2.5;
            let mut ref_width = 0.0;
            let mut rotation_deg = 0.0;
            let mut attachment = 1;
            for &tag in rec {
                match tag.code {
                    3 => text_chunks.push_str(tag.value),
                    1 => tail_text.push_str(tag.value),
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            insert.x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            insert.y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            insert.z = v;
                        }
                    }
                    11 => {
                        if let Some(v) = try_f64(tag.value) {
                            x_dir.get_or_insert(Point3::ZERO).x = v;
                        }
                    }
                    21 => {
                        if let Some(v) = try_f64(tag.value) {
                            x_dir.get_or_insert(Point3::ZERO).y = v;
                        }
                    }
                    31 => {
                        if let Some(v) = try_f64(tag.value) {
                            x_dir.get_or_insert(Point3::ZERO).z = v;
                        }
                    }
                    40 => {
                        if let Some(v) = try_f64(tag.value) {
                            height = v;
                        }
                    }
                    41 => {
                        if let Some(v) = try_f64(tag.value) {
                            ref_width = v;
                        }
                    }
                    50 => {
                        if let Some(v) = try_f64(tag.value) {
                            rotation_deg = v;
                        }
                    }
                    71 => {
                        if let Some(v) = try_i32(tag.value) {
                            attachment = v;
                        }
                    }
                    _ => {}
                }
            }
            text_chunks.push_str(&tail_text);
            EntityKind::MText {
                text: text_chunks,
                insert,
                x_dir,
                height,
                ref_width,
                rotation_deg,
                attachment,
                width_factor: 1.0,
                warning: None,
            }
        }
        "MULTILEADER" | "MLEADER" => parse_multileader(rec),
        "LEADER" => {
            let mut vertices: Vec<Point3> = Vec::new();
            for &tag in rec {
                match tag.code {
                    10 => {
                        if let Some(v) = try_f64(tag.value) {
                            vertices.push(Point3::new(v, 0.0, 0.0));
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(tag.value) {
                            if let Some(p) = vertices.last_mut() {
                                p.y = v;
                            }
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(tag.value) {
                            if let Some(p) = vertices.last_mut() {
                                p.z = v;
                            }
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Leader { vertices }
        }
        "MLINE" => {
            let mut vertices: Vec<Point3> = Vec::new();
            for &tag in rec {
                match tag.code {
                    11 => {
                        if let Some(v) = try_f64(tag.value) {
                            vertices.push(Point3::new(v, 0.0, 0.0));
                        }
                    }
                    21 => {
                        if let Some(v) = try_f64(tag.value) {
                            if let Some(p) = vertices.last_mut() {
                                p.y = v;
                            }
                        }
                    }
                    31 => {
                        if let Some(v) = try_f64(tag.value) {
                            if let Some(p) = vertices.last_mut() {
                                p.z = v;
                            }
                        }
                    }
                    _ => {}
                }
            }
            EntityKind::Leader { vertices }
        }
        "VIEWPORT" => {
            let mut center = Point3::ZERO;
            let mut width = 0.0;
            let mut height = 0.0;
            let mut id = 2;
            let mut status = 0;
            let mut flags = 0;
            let mut view_center = Point2::new(0.0, 0.0);
            let mut view_target = Point3::ZERO;
            let mut raw_view_dir = Point3::ZERO;
            let mut has_view_dir = false;
            let mut view_height = 1.0;
            let mut view_twist_deg = 0.0;
            let mut frozen_layers: Vec<String> = Vec::new();
            let mut clip_entity_handle: Option<String> = None;

            for &tag in rec {
                let vt = tag.value.trim();
                match tag.code {
                    10 => {
                        if let Some(v) = try_f64(vt) {
                            center.x = v;
                        }
                    }
                    20 => {
                        if let Some(v) = try_f64(vt) {
                            center.y = v;
                        }
                    }
                    30 => {
                        if let Some(v) = try_f64(vt) {
                            center.z = v;
                        }
                    }
                    40 => {
                        if let Some(v) = try_f64(vt) {
                            width = v;
                        }
                    }
                    41 => {
                        if let Some(v) = try_f64(vt) {
                            height = v;
                        }
                    }
                    68 => {
                        if let Some(v) = try_i64(vt) {
                            status = v.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                        }
                    }
                    69 => {
                        if let Some(v) = try_i64(vt) {
                            id = v.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                        }
                    }
                    90 => {
                        if let Some(v) = try_flag_bits(vt) {
                            flags = v;
                        }
                    }
                    12 => {
                        if let Some(v) = try_f64(vt) {
                            view_center.x = v;
                        }
                    }
                    22 => {
                        if let Some(v) = try_f64(vt) {
                            view_center.y = v;
                        }
                    }
                    16 => {
                        if let Some(v) = try_f64(vt) {
                            raw_view_dir.x = v;
                            has_view_dir = true;
                        }
                    }
                    26 => {
                        if let Some(v) = try_f64(vt) {
                            raw_view_dir.y = v;
                            has_view_dir = true;
                        }
                    }
                    36 => {
                        if let Some(v) = try_f64(vt) {
                            raw_view_dir.z = v;
                            has_view_dir = true;
                        }
                    }
                    17 => {
                        if let Some(v) = try_f64(vt) {
                            view_target.x = v;
                        }
                    }
                    27 => {
                        if let Some(v) = try_f64(vt) {
                            view_target.y = v;
                        }
                    }
                    37 => {
                        if let Some(v) = try_f64(vt) {
                            view_target.z = v;
                        }
                    }
                    45 => {
                        if let Some(v) = try_f64(vt) {
                            view_height = v;
                        }
                    }
                    51 => {
                        if let Some(v) = try_f64(vt) {
                            view_twist_deg = v;
                        }
                    }
                    331 | 341 => {
                        if !vt.is_empty() {
                            frozen_layers.push(vt.to_string());
                        }
                    }
                    340 if !vt.is_empty() && vt != "0" => {
                        clip_entity_handle = Some(vt.to_string());
                    }
                    _ => {}
                }
            }
            let view_direction = if has_view_dir {
                raw_view_dir
            } else {
                Point3::new(0.0, 0.0, 1.0)
            };
            EntityKind::Viewport(ViewportData {
                center,
                width,
                height,
                id,
                status,
                flags,
                view_center,
                view_target,
                view_direction,
                view_height,
                view_twist_deg,
                frozen_layers,
                clip_entity_handle,
            })
        }
        _ => EntityKind::Other,
    };

    Entity { common, kind }
}

// Only context geometry is in WCS. Other 10/11 groups include direction
// vectors, block transforms and landing data which must not become vertices.
fn parse_multileader(rec: &[Tag<'_>]) -> EntityKind {
    let mut lines: Vec<Vec<Point3>> = Vec::new();
    let mut text = String::new();
    let mut height = 0.0;
    let mut anchor = None;
    let mut in_context = false;
    let mut in_leader = false;
    let mut in_line = false;
    let mut landing = None;
    for (i, tag) in rec.iter().enumerate() {
        let point = || {
            let coord = |offset: usize| {
                rec.get(i + offset)
                    .filter(|t| t.code == tag.code + 10 * offset as i32)
                    .and_then(|t| try_f64(t.value))
                    .unwrap_or(0.0)
            };
            Point3::new(coord(0), coord(1), coord(2))
        };
        match (tag.code, tag.value.trim()) {
            (300, "CONTEXT_DATA{") => in_context = true,
            (301, "}") => break,
            _ if !in_context => continue,
            (302, "LEADER{") => {
                in_leader = true;
                landing = None;
            }
            (303, "}") => in_leader = false,
            (304, "LEADER_LINE{") if in_leader => {
                lines.push(Vec::new());
                in_line = true;
            }
            (305, "}") if in_line => {
                if let (Some(p), Some(line)) = (landing, lines.last_mut()) {
                    line.push(p);
                }
                in_line = false;
            }
            (10, _) if in_line => {
                if let Some(line) = lines.last_mut() {
                    line.push(point());
                }
            }
            (10, _) if in_leader && landing.is_none() => landing = Some(point()),
            (12, _) if !in_leader => anchor = Some(point()),
            (41, _) if !in_leader => height = try_f64(tag.value).unwrap_or(0.0),
            (304, _) if !in_leader => text = tag.value.to_owned(),
            _ => {}
        }
    }
    EntityKind::MultiLeader {
        lines,
        text,
        anchor,
        height,
    }
}

fn parse_hatch(rec: &[Tag<'_>]) -> EntityKind {
    let mut pattern_name = String::new();
    let mut solid_fill = false;
    let mut pattern_angle = 0.0;
    let mut pattern_scale = 1.0;
    let mut boundaries = Vec::new();

    let mut i = 0usize;
    let n = rec.len();

    while i < n {
        let tag = rec[i];
        match tag.code {
            2 if pattern_name.is_empty() => pattern_name = tag.value.trim().to_string(),
            70 => {
                if let Some(v) = try_i64(tag.value) {
                    solid_fill = v != 0;
                }
            }
            52 => {
                if let Some(v) = try_f64(tag.value) {
                    pattern_angle = v;
                }
            }
            41 => {
                if let Some(v) = try_f64(tag.value) {
                    pattern_scale = v;
                }
            }
            91 => {
                let num_paths = try_i32(tag.value).unwrap_or(0).max(0) as usize;
                i += 1;
                for _ in 0..num_paths {
                    if i >= n {
                        break;
                    }
                    // Advance to group 92 (boundary path type flag)
                    while i < n && rec[i].code != 92 {
                        if rec[i].code == 75 || rec[i].code == 98 {
                            break;
                        }
                        i += 1;
                    }
                    if i >= n || rec[i].code != 92 {
                        break;
                    }
                    let path_flags = try_flag_bits(rec[i].value).unwrap_or(0);
                    i += 1;

                    if (path_flags & 2) != 0 {
                        // Polyline boundary
                        let mut closed = true;
                        let mut expected_verts = 0usize;
                        let mut verts: Vec<LwVertex> = Vec::new();
                        while i < n {
                            let ptg = rec[i];
                            match ptg.code {
                                72 => {
                                    i += 1; // has_bulge
                                }
                                73 => {
                                    if let Some(v) = try_i64(ptg.value) {
                                        closed = v != 0;
                                    }
                                    i += 1;
                                }
                                93 => {
                                    expected_verts =
                                        try_i32(ptg.value).unwrap_or(0).max(0) as usize;
                                    i += 1;
                                }
                                10 => {
                                    if let Some(v) = try_f64(ptg.value) {
                                        verts.push(LwVertex {
                                            x: v,
                                            y: 0.0,
                                            bulge: 0.0,
                                        });
                                    }
                                    i += 1;
                                }
                                20 => {
                                    if let Some(v) = try_f64(ptg.value) {
                                        if let Some(last) = verts.last_mut() {
                                            last.y = v;
                                        }
                                    }
                                    i += 1;
                                }
                                42 => {
                                    if let Some(v) = try_f64(ptg.value) {
                                        if let Some(last) = verts.last_mut() {
                                            last.bulge = v;
                                        }
                                    }
                                    i += 1;
                                }
                                97 => {
                                    // Source boundary objects count; skip count + handles (330)
                                    let skip_objs = (try_i32(ptg.value).unwrap_or(0).max(0)
                                        as usize)
                                        .min(n.saturating_sub(i + 1));
                                    i += 1;
                                    for _ in 0..skip_objs {
                                        if i < n && rec[i].code == 330 {
                                            i += 1;
                                        } else {
                                            break;
                                        }
                                    }
                                    break;
                                }
                                92 | 75 | 76 | 98 => break,
                                _ => {
                                    if expected_verts > 0 && verts.len() >= expected_verts {
                                        break;
                                    }
                                    i += 1;
                                }
                            }
                        }
                        if !verts.is_empty() {
                            boundaries.push(HatchBoundary::Polyline {
                                vertices: verts,
                                closed,
                            });
                        }
                    } else {
                        // Edge boundary
                        let mut num_edges = 0usize;
                        if i < n && rec[i].code == 93 {
                            num_edges = try_i32(rec[i].value).unwrap_or(0).max(0) as usize;
                            i += 1;
                        }
                        let mut edges = Vec::with_capacity(num_edges.min(n - i));
                        for _ in 0..num_edges {
                            if i >= n || rec[i].code != 72 {
                                break;
                            }
                            let et = try_i32(rec[i].value).unwrap_or(0);
                            i += 1;
                            match et {
                                1 => {
                                    let mut sx = 0.0;
                                    let mut sy = 0.0;
                                    let mut ex = 0.0;
                                    let mut ey = 0.0;
                                    while i < n {
                                        match rec[i].code {
                                            10 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    sx = v;
                                                }
                                            }
                                            20 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    sy = v;
                                                }
                                            }
                                            11 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    ex = v;
                                                }
                                            }
                                            21 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    ey = v;
                                                }
                                            }
                                            _ => break,
                                        }
                                        i += 1;
                                    }
                                    edges.push(HatchEdge::Line {
                                        start: Point2::new(sx, sy),
                                        end: Point2::new(ex, ey),
                                    });
                                }
                                2 => {
                                    let mut cx = 0.0;
                                    let mut cy = 0.0;
                                    let mut r = 0.0;
                                    let mut sa = 0.0;
                                    let mut ea = 360.0;
                                    let mut ccw = true;
                                    while i < n {
                                        match rec[i].code {
                                            10 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    cx = v;
                                                }
                                            }
                                            20 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    cy = v;
                                                }
                                            }
                                            40 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    r = v;
                                                }
                                            }
                                            50 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    sa = v;
                                                }
                                            }
                                            51 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    ea = v;
                                                }
                                            }
                                            73 => {
                                                if let Some(v) = try_i32(rec[i].value) {
                                                    ccw = v != 0;
                                                }
                                            }
                                            _ => break,
                                        }
                                        i += 1;
                                    }
                                    edges.push(HatchEdge::Arc {
                                        center: Point2::new(cx, cy),
                                        radius: r,
                                        start_deg: if ccw { sa } else { 360.0 - sa },
                                        end_deg: if ccw { ea } else { 360.0 - ea },
                                        ccw,
                                    });
                                }
                                3 => {
                                    let mut cx = 0.0;
                                    let mut cy = 0.0;
                                    let mut mx = 1.0;
                                    let mut my = 0.0;
                                    let mut ratio = 1.0;
                                    let mut sa = 0.0;
                                    let mut ea = 360.0;
                                    let mut ccw = true;
                                    while i < n {
                                        match rec[i].code {
                                            10 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    cx = v;
                                                }
                                            }
                                            20 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    cy = v;
                                                }
                                            }
                                            11 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    mx = v;
                                                }
                                            }
                                            21 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    my = v;
                                                }
                                            }
                                            40 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    ratio = v;
                                                }
                                            }
                                            50 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    sa = v;
                                                }
                                            }
                                            51 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    ea = v;
                                                }
                                            }
                                            73 => {
                                                if let Some(v) = try_i32(rec[i].value) {
                                                    ccw = v != 0;
                                                }
                                            }
                                            _ => break,
                                        }
                                        i += 1;
                                    }
                                    edges.push(HatchEdge::Ellipse {
                                        center: Point2::new(cx, cy),
                                        major: Point2::new(mx, my),
                                        ratio,
                                        start_deg: if ccw { sa } else { 360.0 - sa },
                                        end_deg: if ccw { ea } else { 360.0 - ea },
                                        ccw,
                                    });
                                }
                                4 => {
                                    let mut degree = 3usize;
                                    let mut knots = Vec::new();
                                    let mut ctrl: Vec<Point2> = Vec::new();
                                    let mut weights = Vec::new();
                                    let mut fits: Vec<Point2> = Vec::new();
                                    while i < n {
                                        match rec[i].code {
                                            94 => {
                                                if let Some(v) = try_i64(rec[i].value) {
                                                    degree = if v <= 1 {
                                                        1
                                                    } else {
                                                        usize::try_from(v).unwrap_or(usize::MAX)
                                                    };
                                                }
                                            }
                                            73 | 74 | 95 | 96 | 97 => {}
                                            40 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    knots.push(v);
                                                }
                                            }
                                            10 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    ctrl.push(Point2::new(v, 0.0));
                                                }
                                            }
                                            20 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    if let Some(p) = ctrl.last_mut() {
                                                        p.y = v;
                                                    }
                                                }
                                            }
                                            42 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    weights.push(v);
                                                }
                                            }
                                            11 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    fits.push(Point2::new(v, 0.0));
                                                }
                                            }
                                            21 => {
                                                if let Some(v) = try_f64(rec[i].value) {
                                                    if let Some(p) = fits.last_mut() {
                                                        p.y = v;
                                                    }
                                                }
                                            }
                                            12 | 22 | 13 | 23 => {}
                                            _ => break,
                                        }
                                        i += 1;
                                    }
                                    edges.push(HatchEdge::Spline {
                                        degree,
                                        knots,
                                        control_points: ctrl,
                                        weights,
                                        fit_points: fits,
                                    });
                                }
                                _ => break,
                            }
                        }
                        if i < n && rec[i].code == 97 {
                            let skip_objs = (try_i32(rec[i].value).unwrap_or(0).max(0) as usize)
                                .min(n.saturating_sub(i + 1));
                            i += 1;
                            for _ in 0..skip_objs {
                                if i < n && rec[i].code == 330 {
                                    i += 1;
                                } else {
                                    break;
                                }
                            }
                        }
                        if !edges.is_empty() {
                            boundaries.push(HatchBoundary::Edges(edges));
                        }
                    }
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }

    EntityKind::Hatch {
        elevation: rec
            .iter()
            .take_while(|t| t.code != 91)
            .find(|t| t.code == 30)
            .and_then(|t| try_f64(t.value))
            .unwrap_or(0.0),
        pattern_name,
        solid_fill,
        pattern_angle,
        pattern_scale,
        boundaries,
    }
}

fn parse_objects(
    stream: &mut PairStream<'_>,
    sec_line: usize,
    layouts: &mut Vec<LayoutObject>,
    errors: &mut Vec<ParseErrorItem>,
) {
    while let Some(tag) = stream.next() {
        let vt = tag.value.trim();
        if tag.code == 0 && vt == "ENDSEC" {
            return;
        }
        if tag.code == 0 && vt == "SECTION" {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: "SECTION".to_string(),
                    message: format!(
                        "Unclosed OBJECTS section (started at line {sec_line}): missing ENDSEC before next SECTION at line {}",
                        tag.value_line
                    ),
                },
            );
            stream.unread();
            return;
        }
        if tag.code == 0 && vt == "EOF" {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(0),
                    line: tag.value_line,
                    value: "EOF".to_string(),
                    message: format!(
                        "Unclosed OBJECTS section (started at line {sec_line}): missing ENDSEC before EOF at line {}",
                        tag.value_line
                    ),
                },
            );
            return;
        }
        if tag.code == 0 {
            let rec = stream.collect_record();
            let obj_type = vt.to_ascii_uppercase();
            validate_record_tags(&rec, &obj_type, None, errors);
            if obj_type == "LAYOUT" {
                if let Some(ly) = build_layout_object(&rec) {
                    layouts.push(ly);
                }
            }
        } else if tag.code != 999 {
            push_error(
                errors,
                ParseErrorItem {
                    handle: None,
                    group_code: Some(tag.code),
                    line: tag.value_line,
                    value: tag.value.trim().to_string(),
                    message: format!(
                        "Unexpected stray tag (group {}) outside object in OBJECTS section at line {}",
                        tag.code, tag.value_line
                    ),
                },
            );
            validate_record_tags(&[tag], "OBJECTS", None, errors);
        }
    }
    push_error(
        errors,
        ParseErrorItem {
            handle: None,
            group_code: Some(0),
            line: stream.last_line,
            value: String::new(),
            message: format!(
                "Unclosed OBJECTS section (started at line {sec_line}): missing ENDSEC before end of file at line {}",
                stream.last_line
            ),
        },
    );
}

fn build_layout_object(rec: &[Tag<'_>]) -> Option<LayoutObject> {
    let clean = strip_entity_body(rec);
    let mut handle = String::new();
    let mut name = String::new();
    let mut block_record_handle = String::new();
    let mut paper_width = 0.0;
    let mut paper_height = 0.0;
    let mut taborder = 0;
    let mut subclass = "";

    for &tag in &clean {
        let vt = tag.value.trim();
        if tag.code == 100 {
            subclass = vt;
            continue;
        }
        match tag.code {
            5 => handle = vt.to_string(),
            44 if subclass == "AcDbPlotSettings" => {
                if let Some(v) = try_f64(vt) {
                    paper_width = v;
                }
            }
            45 if subclass == "AcDbPlotSettings" => {
                if let Some(v) = try_f64(vt) {
                    paper_height = v;
                }
            }
            1 if subclass == "AcDbLayout" => name = decode_unicode_escapes(vt),
            71 if subclass == "AcDbLayout" => {
                if let Some(v) = try_i32(vt) {
                    taborder = v;
                }
            }
            330 if subclass == "AcDbLayout" && !vt.is_empty() && vt != "0" => {
                block_record_handle = vt.to_string();
            }
            _ => {}
        }
    }
    if name.is_empty() {
        return None;
    }
    Some(LayoutObject {
        handle,
        name,
        block_record_handle,
        paper_width,
        paper_height,
        taborder,
    })
}
