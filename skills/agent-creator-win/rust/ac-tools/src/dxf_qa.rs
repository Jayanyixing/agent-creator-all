use crate::protected_io::{expand as expand_home, is_dir_like_path, open_read_nonblock};
use encoding_rs::Encoding;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone)]
struct RawTag {
    code: i32,
    value: String,
    code_line: usize,
    value_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum NormVal {
    Float(u64),
    Int(i64),
    Handle(String),
    Str(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NormTag {
    code: i32,
    value: NormVal,
}

#[derive(Debug, Clone)]
struct DxfEntity {
    dxftype: String,
    tags: Vec<RawTag>,
    sub_entities: Vec<DxfEntity>,
}

// Group 102 can close an application record with either "}" or
// "APPID}". Keep this separate from group 1002, which belongs to XDATA.
fn appdata_depth_after(depth: usize, control: &str) -> usize {
    let control = control.trim();
    if control.starts_with('{') {
        depth + 1
    } else if control.ends_with('}') {
        depth.saturating_sub(1)
    } else {
        depth
    }
}

impl DxfEntity {
    /// Iterate regular DXF tags excluding `102 { ... 102 }` appdata groups and `1001+` XDATA.
    fn body_tags(&self) -> Vec<&RawTag> {
        let mut out = Vec::with_capacity(self.tags.len());
        let mut appdata_depth = 0usize;
        for t in &self.tags {
            if t.code == 1001 {
                break;
            }
            if t.code == 102 {
                appdata_depth = appdata_depth_after(appdata_depth, &t.value);
                continue;
            }
            if appdata_depth == 0 {
                out.push(t);
            }
        }
        out
    }

    fn handle_raw(&self) -> Option<&str> {
        let body = self.body_tags();
        body.iter()
            .find(|t| t.code == 5)
            .or_else(|| {
                if self.dxftype == "DIMSTYLE" {
                    body.iter().find(|t| t.code == 105)
                } else {
                    None
                }
            })
            .map(|t| t.value.as_str())
    }

    fn format_invalid_numeric(&self, kind: &str, tag: &RawTag) -> String {
        let ctx = match self.handle_raw() {
            Some(h) if !h.trim().is_empty() => format!("{} (handle {})", self.dxftype, h.trim()),
            _ => self.dxftype.clone(),
        };
        format!(
            "Invalid DXF {kind} value '{}' for group code {} in {ctx} at line {}",
            tag.value.trim(),
            tag.code,
            tag.value_line
        )
    }

    fn str_group(&self, code: i32) -> Option<&str> {
        self.body_tags()
            .into_iter()
            .find(|t| t.code == code)
            .map(|t| t.value.as_str())
    }

    fn f64_group(&self, code: i32) -> Result<Option<f64>, String> {
        let Some(tag) = self.body_tags().into_iter().find(|t| t.code == code) else {
            return Ok(None);
        };
        let v =
            parse_strict_f64(&tag.value).map_err(|()| self.format_invalid_numeric("float", tag))?;
        Ok(Some(v))
    }

    fn i64_group(&self, code: i32) -> Result<Option<i64>, String> {
        let Some(tag) = self.body_tags().into_iter().find(|t| t.code == code) else {
            return Ok(None);
        };
        let v = tag
            .value
            .trim()
            .parse::<i64>()
            .map_err(|_| self.format_invalid_numeric("integer", tag))?;
        Ok(Some(v))
    }

    fn layer(&self) -> &str {
        self.str_group(8).unwrap_or("0")
    }

    fn point(&self, x_code: i32, y_code: i32, z_code: i32) -> Result<[f64; 3], String> {
        let x = self.f64_group(x_code)?.unwrap_or(0.0);
        let y = self.f64_group(y_code)?.unwrap_or(0.0);
        let z = self.f64_group(z_code)?.unwrap_or(0.0);
        Ok([x, y, z])
    }

    fn mtext_raw(&self) -> String {
        let mut s = String::new();
        for t in self.body_tags() {
            if t.code == 3 {
                s.push_str(&t.value);
            }
        }
        if let Some(last) = self.str_group(1) {
            s.push_str(last);
        }
        s
    }

    fn acad_dstyle_overrides(&self) -> Result<HashMap<i32, &RawTag>, String> {
        let mut out = HashMap::new();
        let mut i = 0;
        let tags = &self.tags;
        while i < tags.len() {
            if tags[i].code == 1001 && tags[i].value.eq_ignore_ascii_case("ACAD") {
                i += 1;
                while i < tags.len() && tags[i].code != 1001 {
                    if tags[i].code == 1000 && tags[i].value == "DSTYLE" {
                        i += 1;
                        if i < tags.len() && tags[i].code == 1002 && tags[i].value == "{" {
                            i += 1;
                            let mut depth = 1usize;
                            while i < tags.len() && depth > 0 {
                                if tags[i].code == 1002 {
                                    if tags[i].value == "{" {
                                        depth += 1;
                                        i += 1;
                                        continue;
                                    } else if tags[i].value == "}" {
                                        depth -= 1;
                                        i += 1;
                                        continue;
                                    }
                                }
                                if depth == 1 && i + 1 < tags.len() && tags[i].code == 1070 {
                                    let dimvar_code =
                                        tags[i].value.trim().parse::<i32>().map_err(|_| {
                                            self.format_invalid_numeric("integer", &tags[i])
                                        })?;
                                    out.insert(dimvar_code, &tags[i + 1]);
                                    i += 2;
                                } else {
                                    i += 1;
                                }
                            }
                            continue;
                        }
                    }
                    i += 1;
                }
                continue;
            }
            i += 1;
        }
        Ok(out)
    }

    fn normalized_tags(&self) -> Vec<NormTag> {
        let mut out = Vec::with_capacity(self.tags.len());
        push_normalized_entity_tags(self, &mut out);
        out
    }
}

fn entity_top_level_handle(entity: &DxfEntity, code: i32) -> Option<String> {
    let mut appdata_depth = 0usize;
    for t in &entity.tags {
        if t.code == 1001 {
            break;
        }
        if t.code == 102 {
            appdata_depth = appdata_depth_after(appdata_depth, &t.value);
            continue;
        }
        if appdata_depth == 0 && t.code == code {
            let h = t.value.trim().to_ascii_uppercase();
            if !h.is_empty() {
                return Some(h);
            }
        }
    }
    None
}

fn push_normalized_entity_tags(entity: &DxfEntity, out: &mut Vec<NormTag>) {
    for t in &entity.tags {
        out.push(normalize_tag(t));
    }
    if entity.sub_entities.is_empty() {
        return;
    }
    // Match ezdxf's canonical sub-entity 330 owner handles on POLYLINE/INSERT sequences:
    // ezdxf.new() writes VERTEX/ATTRIB with 330=<layout> and SEQEND with 330=<parent>,
    // whereas ezdxf.read()+saveas() writes VERTEX/ATTRIB with 330=<parent> and SEQEND with 330=<layout>.
    // Only canonicalize when 330 is one of {parent_handle, parent_owner} so real tampering still diffs.
    let parent_handle = entity_top_level_handle(entity, 5);
    let parent_owner = entity_top_level_handle(entity, 330);
    for sub in &entity.sub_entities {
        let mut in_xdata = false;
        let mut appdata_depth = 0usize;
        for t in &sub.tags {
            if t.code == 1001 {
                in_xdata = true;
            } else if !in_xdata && t.code == 102 {
                appdata_depth = appdata_depth_after(appdata_depth, &t.value);
            }
            if !in_xdata && appdata_depth == 0 && t.code == 330 {
                if let (Some(ph), Some(po)) = (&parent_handle, &parent_owner) {
                    let cur = t.value.trim().to_ascii_uppercase();
                    if cur == *ph || cur == *po {
                        let canonical = if sub.dxftype == "SEQEND" {
                            po.clone()
                        } else if sub.dxftype == "VERTEX" || sub.dxftype == "ATTRIB" {
                            ph.clone()
                        } else {
                            cur
                        };
                        out.push(NormTag {
                            code: 330,
                            value: NormVal::Handle(canonical),
                        });
                        continue;
                    }
                }
            }
            out.push(normalize_tag(t));
        }
        for nested in &sub.sub_entities {
            push_normalized_entity_tags(nested, out);
        }
    }
}

fn is_float_group(code: i32) -> bool {
    matches!(
        code,
        10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059
    )
}

fn is_int_group(code: i32) -> bool {
    matches!(
        code,
        60..=79
            | 90..=99
            | 160..=179
            | 270..=299
            | 370..=389
            | 400..=409
            | 420..=429
            | 440..=459
            | 1060..=1071
    )
}

fn parse_strict_f64(raw: &str) -> Result<f64, ()> {
    let v = raw.trim().parse::<f64>().map_err(|_| ())?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(())
    }
}

fn parse_strict_i64(raw: &str) -> Result<i64, ()> {
    raw.trim().parse::<i64>().map_err(|_| ())
}

fn is_handle_group(code: i32) -> bool {
    matches!(code, 5 | 105 | 320..=369 | 390..=399 | 480..=481 | 1005)
}

fn normalize_tag(t: &RawTag) -> NormTag {
    let val = if is_float_group(t.code) {
        if let Ok(f) = t.value.trim().parse::<f64>() {
            let f = if f == 0.0 { 0.0 } else { f };
            NormVal::Float(f.to_bits())
        } else {
            NormVal::Str(t.value.clone())
        }
    } else if is_int_group(t.code) {
        if let Ok(n) = t.value.trim().parse::<i64>() {
            NormVal::Int(n)
        } else {
            NormVal::Str(t.value.clone())
        }
    } else if is_handle_group(t.code) {
        NormVal::Handle(t.value.trim().to_ascii_uppercase())
    } else {
        NormVal::Str(t.value.clone())
    };
    NormTag {
        code: t.code,
        value: val,
    }
}

#[derive(Debug, Clone)]
struct DimStyle {
    dimlfac: f64,
    dimalt: i64,
    dimlunit: i64,
}

impl Default for DimStyle {
    fn default() -> Self {
        Self {
            dimlfac: 1.0,
            dimalt: 0,
            dimlunit: 2,
        }
    }
}

#[derive(Debug, Clone)]
struct DxfBlock {
    name: String,
    block_entity: Option<DxfEntity>,
    entities: Vec<DxfEntity>,
    endblk_entity: Option<DxfEntity>,
}

#[derive(Debug)]
struct DxfDoc {
    acadver: String,
    insunits: i64,
    fingerprint_guid: String,
    dimstyles: HashMap<String, DimStyle>,
    blocks: Vec<DxfBlock>,
}

impl DxfDoc {
    fn modelspace_entities(&self) -> Vec<&DxfEntity> {
        let mut out = Vec::new();
        for blk in &self.blocks {
            if blk.name.eq_ignore_ascii_case("*Model_Space") {
                out.extend(blk.entities.iter());
            }
        }
        out
    }

    fn dimstyle(&self, name: &str) -> Result<DimStyle, String> {
        if let Some(ds) = self.dimstyles.get(&name.to_lowercase()) {
            return Ok(ds.clone());
        }
        if name.eq_ignore_ascii_case("STANDARD") {
            return Ok(DimStyle::default());
        }
        Err(format!("Undefined DIMSTYLE '{name}'"))
    }
}

fn encoding_for_codepage(cp: &str) -> &'static Encoding {
    let key = cp.trim().to_ascii_uppercase();
    match key.as_str() {
        "UTF-8" | "UTF8" => encoding_rs::UTF_8,
        "ANSI_936" | "GBK" | "GB2312" | "GB18030" | "CP936" => encoding_rs::GB18030,
        "ANSI_950" | "BIG5" | "CP950" => encoding_rs::BIG5,
        "ANSI_932" | "SHIFT_JIS" | "SJIS" | "CP932" => encoding_rs::SHIFT_JIS,
        "ANSI_949" | "CP949" | "KS_C_5601" | "EUC_KR" | "EUC-KR" => encoding_rs::EUC_KR,
        "ANSI_874" | "CP874" | "WINDOWS_874" | "TIS_620" => encoding_rs::WINDOWS_874,
        "ANSI_1250" | "CP1250" => encoding_rs::WINDOWS_1250,
        "ANSI_1251" | "CP1251" => encoding_rs::WINDOWS_1251,
        "ANSI_1253" | "CP1253" => encoding_rs::WINDOWS_1253,
        "ANSI_1254" | "CP1254" => encoding_rs::WINDOWS_1254,
        "ANSI_1255" | "CP1255" => encoding_rs::WINDOWS_1255,
        "ANSI_1256" | "CP1256" => encoding_rs::WINDOWS_1256,
        "ANSI_1257" | "CP1257" => encoding_rs::WINDOWS_1257,
        "ANSI_1258" | "CP1258" => encoding_rs::WINDOWS_1258,
        _ => encoding_rs::WINDOWS_1252,
    }
}

/// Lightweight ASCII scan of HEADER to detect `$ACADVER` and `$DWGCODEPAGE`.
fn sniff_dxf_header_encoding(bytes: &[u8]) -> (String, String) {
    let mut acadver = "AC1009".to_string();
    let mut codepage = "ANSI_1252".to_string();

    let mut rest = bytes;
    let mut lines = std::iter::from_fn(|| {
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .iter()
            .position(|&b| b == b'\r' || b == b'\n')
            .unwrap_or(rest.len());
        let line = &rest[..end];
        rest = &rest[end..];
        let n = if rest.starts_with(b"\r\n") {
            2
        } else {
            rest.len().min(1)
        };
        rest = &rest[n..];
        Some(String::from_utf8_lossy(line))
    });

    let mut in_header = false;
    let mut current_var: Option<String> = None;
    let mut pairs_seen = 0usize;

    while let (Some(code_line), Some(val_line)) = (lines.next(), lines.next()) {
        pairs_seen += 1;
        if pairs_seen > 50_000 {
            break;
        }
        let Ok(code) = code_line.trim().parse::<i32>() else {
            break;
        };
        let val = val_line.trim();
        if code == 0 && val.eq_ignore_ascii_case("SECTION") {
            if let (Some(c2), Some(v2)) = (lines.next(), lines.next()) {
                if c2.trim() == "2" && v2.trim().eq_ignore_ascii_case("HEADER") {
                    in_header = true;
                }
            }
            continue;
        }
        if !in_header {
            continue;
        }
        if code == 0 && val.eq_ignore_ascii_case("ENDSEC") {
            break;
        }
        if code == 9 {
            current_var = Some(val.to_string());
        } else if let Some(var) = &current_var {
            if var.eq_ignore_ascii_case("$ACADVER") && code == 1 {
                acadver = val.to_string();
            } else if var.eq_ignore_ascii_case("$DWGCODEPAGE") && code == 3 {
                codepage = val.to_string();
            }
        }
    }

    (acadver, codepage)
}

fn decode_dxf_bytes(bytes: &[u8]) -> Result<String, String> {
    let has_bom = bytes.starts_with(b"\xef\xbb\xbf");
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let (acadver, codepage) = sniff_dxf_header_encoding(bytes);
    let ver_upper = acadver.to_ascii_uppercase();
    let enc = if has_bom || ver_upper.as_str() >= "AC1021" {
        encoding_rs::UTF_8
    } else {
        encoding_for_codepage(&codepage)
    };
    let (text, invalid) = enc.decode_without_bom_handling(bytes);
    if invalid {
        return Err(format!(
            "Invalid DXF {} encoding; verify $DWGCODEPAGE",
            enc.name()
        ));
    }
    Ok(text.into_owned())
}

// Decode only semantic values used by checks. Raw tags remain intact for diff.
fn unescape_unicode(raw: &str) -> String {
    static ESCAPE: OnceLock<Regex> = OnceLock::new();
    let re = ESCAPE.get_or_init(|| Regex::new(r"\\U\+([0-9A-Fa-f]{4})").unwrap());
    re.replace_all(raw, |c: &regex::Captures<'_>| {
        u32::from_str_radix(&c[1], 16)
            .ok()
            .and_then(char::from_u32)
            .map(|ch| ch.to_string())
            .unwrap_or_else(|| c[0].to_owned())
    })
    .into_owned()
}

/// Full Unicode case-folding matching Python's `str.casefold()` for DXF layer comparison.
fn unicode_casefold(s: &str) -> String {
    const OVERRIDES: &[(char, &str)] = &[
        ('\u{b5}', "\u{3bc}"),
        ('\u{df}', "ss"),
        ('\u{149}', "\u{2bc}n"),
        ('\u{17f}', "s"),
        ('\u{1f0}', "j\u{30c}"),
        ('\u{345}', "\u{3b9}"),
        ('\u{390}', "\u{3b9}\u{308}\u{301}"),
        ('\u{3b0}', "\u{3c5}\u{308}\u{301}"),
        ('\u{3c2}', "\u{3c3}"),
        ('\u{3d0}', "\u{3b2}"),
        ('\u{3d1}', "\u{3b8}"),
        ('\u{3d5}', "\u{3c6}"),
        ('\u{3d6}', "\u{3c0}"),
        ('\u{3f0}', "\u{3ba}"),
        ('\u{3f1}', "\u{3c1}"),
        ('\u{3f5}', "\u{3b5}"),
        ('\u{587}', "\u{565}\u{582}"),
        ('\u{1c80}', "\u{432}"),
        ('\u{1c81}', "\u{434}"),
        ('\u{1c82}', "\u{43e}"),
        ('\u{1c83}', "\u{441}"),
        ('\u{1c84}', "\u{442}"),
        ('\u{1c85}', "\u{442}"),
        ('\u{1c86}', "\u{44a}"),
        ('\u{1c87}', "\u{463}"),
        ('\u{1c88}', "\u{a64b}"),
        ('\u{1e96}', "h\u{331}"),
        ('\u{1e97}', "t\u{308}"),
        ('\u{1e98}', "w\u{30a}"),
        ('\u{1e99}', "y\u{30a}"),
        ('\u{1e9a}', "a\u{2be}"),
        ('\u{1e9b}', "\u{1e61}"),
        ('\u{1e9e}', "ss"),
        ('\u{1f50}', "\u{3c5}\u{313}"),
        ('\u{1f52}', "\u{3c5}\u{313}\u{300}"),
        ('\u{1f54}', "\u{3c5}\u{313}\u{301}"),
        ('\u{1f56}', "\u{3c5}\u{313}\u{342}"),
        ('\u{1f80}', "\u{1f00}\u{3b9}"),
        ('\u{1f81}', "\u{1f01}\u{3b9}"),
        ('\u{1f82}', "\u{1f02}\u{3b9}"),
        ('\u{1f83}', "\u{1f03}\u{3b9}"),
        ('\u{1f84}', "\u{1f04}\u{3b9}"),
        ('\u{1f85}', "\u{1f05}\u{3b9}"),
        ('\u{1f86}', "\u{1f06}\u{3b9}"),
        ('\u{1f87}', "\u{1f07}\u{3b9}"),
        ('\u{1f88}', "\u{1f00}\u{3b9}"),
        ('\u{1f89}', "\u{1f01}\u{3b9}"),
        ('\u{1f8a}', "\u{1f02}\u{3b9}"),
        ('\u{1f8b}', "\u{1f03}\u{3b9}"),
        ('\u{1f8c}', "\u{1f04}\u{3b9}"),
        ('\u{1f8d}', "\u{1f05}\u{3b9}"),
        ('\u{1f8e}', "\u{1f06}\u{3b9}"),
        ('\u{1f8f}', "\u{1f07}\u{3b9}"),
        ('\u{1f90}', "\u{1f20}\u{3b9}"),
        ('\u{1f91}', "\u{1f21}\u{3b9}"),
        ('\u{1f92}', "\u{1f22}\u{3b9}"),
        ('\u{1f93}', "\u{1f23}\u{3b9}"),
        ('\u{1f94}', "\u{1f24}\u{3b9}"),
        ('\u{1f95}', "\u{1f25}\u{3b9}"),
        ('\u{1f96}', "\u{1f26}\u{3b9}"),
        ('\u{1f97}', "\u{1f27}\u{3b9}"),
        ('\u{1f98}', "\u{1f20}\u{3b9}"),
        ('\u{1f99}', "\u{1f21}\u{3b9}"),
        ('\u{1f9a}', "\u{1f22}\u{3b9}"),
        ('\u{1f9b}', "\u{1f23}\u{3b9}"),
        ('\u{1f9c}', "\u{1f24}\u{3b9}"),
        ('\u{1f9d}', "\u{1f25}\u{3b9}"),
        ('\u{1f9e}', "\u{1f26}\u{3b9}"),
        ('\u{1f9f}', "\u{1f27}\u{3b9}"),
        ('\u{1fa0}', "\u{1f60}\u{3b9}"),
        ('\u{1fa1}', "\u{1f61}\u{3b9}"),
        ('\u{1fa2}', "\u{1f62}\u{3b9}"),
        ('\u{1fa3}', "\u{1f63}\u{3b9}"),
        ('\u{1fa4}', "\u{1f64}\u{3b9}"),
        ('\u{1fa5}', "\u{1f65}\u{3b9}"),
        ('\u{1fa6}', "\u{1f66}\u{3b9}"),
        ('\u{1fa7}', "\u{1f67}\u{3b9}"),
        ('\u{1fa8}', "\u{1f60}\u{3b9}"),
        ('\u{1fa9}', "\u{1f61}\u{3b9}"),
        ('\u{1faa}', "\u{1f62}\u{3b9}"),
        ('\u{1fab}', "\u{1f63}\u{3b9}"),
        ('\u{1fac}', "\u{1f64}\u{3b9}"),
        ('\u{1fad}', "\u{1f65}\u{3b9}"),
        ('\u{1fae}', "\u{1f66}\u{3b9}"),
        ('\u{1faf}', "\u{1f67}\u{3b9}"),
        ('\u{1fb2}', "\u{1f70}\u{3b9}"),
        ('\u{1fb3}', "\u{3b1}\u{3b9}"),
        ('\u{1fb4}', "\u{3ac}\u{3b9}"),
        ('\u{1fb6}', "\u{3b1}\u{342}"),
        ('\u{1fb7}', "\u{3b1}\u{342}\u{3b9}"),
        ('\u{1fbc}', "\u{3b1}\u{3b9}"),
        ('\u{1fbe}', "\u{3b9}"),
        ('\u{1fc2}', "\u{1f74}\u{3b9}"),
        ('\u{1fc3}', "\u{3b7}\u{3b9}"),
        ('\u{1fc4}', "\u{3ae}\u{3b9}"),
        ('\u{1fc6}', "\u{3b7}\u{342}"),
        ('\u{1fc7}', "\u{3b7}\u{342}\u{3b9}"),
        ('\u{1fcc}', "\u{3b7}\u{3b9}"),
        ('\u{1fd2}', "\u{3b9}\u{308}\u{300}"),
        ('\u{1fd3}', "\u{3b9}\u{308}\u{301}"),
        ('\u{1fd6}', "\u{3b9}\u{342}"),
        ('\u{1fd7}', "\u{3b9}\u{308}\u{342}"),
        ('\u{1fe2}', "\u{3c5}\u{308}\u{300}"),
        ('\u{1fe3}', "\u{3c5}\u{308}\u{301}"),
        ('\u{1fe4}', "\u{3c1}\u{313}"),
        ('\u{1fe6}', "\u{3c5}\u{342}"),
        ('\u{1fe7}', "\u{3c5}\u{308}\u{342}"),
        ('\u{1ff2}', "\u{1f7c}\u{3b9}"),
        ('\u{1ff3}', "\u{3c9}\u{3b9}"),
        ('\u{1ff4}', "\u{3ce}\u{3b9}"),
        ('\u{1ff6}', "\u{3c9}\u{342}"),
        ('\u{1ff7}', "\u{3c9}\u{342}\u{3b9}"),
        ('\u{1ffc}', "\u{3c9}\u{3b9}"),
        ('\u{fb00}', "ff"),
        ('\u{fb01}', "fi"),
        ('\u{fb02}', "fl"),
        ('\u{fb03}', "ffi"),
        ('\u{fb04}', "ffl"),
        ('\u{fb05}', "st"),
        ('\u{fb06}', "st"),
        ('\u{fb13}', "\u{574}\u{576}"),
        ('\u{fb14}', "\u{574}\u{565}"),
        ('\u{fb15}', "\u{574}\u{56b}"),
        ('\u{fb16}', "\u{57e}\u{576}"),
        ('\u{fb17}', "\u{574}\u{56d}"),
    ];
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let cp = ch as u32;
        if (0x13A0..=0x13F5).contains(&cp) {
            out.push(ch);
        } else if (0x13F8..=0x13FD).contains(&cp) {
            if let Some(mapped) = char::from_u32(cp - 8) {
                out.push(mapped);
            }
        } else if (0xAB70..=0xABBF).contains(&cp) {
            if let Some(mapped) = char::from_u32(cp - 0x97D0) {
                out.push(mapped);
            }
        } else if let Ok(idx) = OVERRIDES.binary_search_by_key(&ch, |&(k, _)| k) {
            out.push_str(OVERRIDES[idx].1);
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

fn split_dxf_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            out.push(&text[start..i]);
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            start = i;
        } else if bytes[i] == b'\n' {
            out.push(&text[start..i]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        out.push(&text[start..]);
    }
    out
}

fn parse_tags(text: &str) -> Result<(Vec<RawTag>, bool, usize), String> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let lines = split_dxf_lines(text);
    let total_lines = lines.len();
    if total_lines < 2 {
        return Err("Empty or invalid DXF file".to_string());
    }
    let mut tags = Vec::with_capacity(total_lines / 2);
    let mut saw_eof = false;
    let mut i = 0;
    while i < total_lines {
        let code_line = i + 1;
        let code_str = lines[i].trim();
        let code = code_str.parse::<i32>().map_err(|_| {
            format!(
                "Invalid DXF group code '{}' at line {}",
                code_str, code_line
            )
        })?;
        if i + 1 >= total_lines {
            return Err(format!(
                "Truncated DXF: unpaired group code {} at line {} (missing value line)",
                code, code_line
            ));
        }
        let val = lines[i + 1].to_string();
        let value_line = i + 2;
        let is_eof = code == 0 && val.trim() == "EOF";
        tags.push(RawTag {
            code,
            value: val,
            code_line,
            value_line,
        });
        i += 2;
        if is_eof {
            saw_eof = true;
            break;
        }
    }
    if tags.is_empty() {
        return Err("Empty DXF tag stream".to_string());
    }
    Ok((tags, saw_eof, total_lines))
}

fn find_chunk_handle<'a>(dxftype: &str, chunk: &'a [RawTag]) -> Option<&'a str> {
    let mut appdata_depth = 0usize;
    let mut fallback_105: Option<&str> = None;
    for t in chunk {
        if t.code == 1001 {
            break;
        }
        if t.code == 102 {
            appdata_depth = appdata_depth_after(appdata_depth, &t.value);
            continue;
        }
        if appdata_depth == 0 {
            if t.code == 5 {
                return Some(t.value.as_str());
            }
            if t.code == 105 && dxftype == "DIMSTYLE" && fallback_105.is_none() {
                fallback_105 = Some(t.value.as_str());
            }
        }
    }
    fallback_105
}

fn validate_tag_numeric(t: &RawTag, context: &str) -> Result<(), String> {
    if is_float_group(t.code) {
        parse_strict_f64(&t.value).map_err(|()| {
            format!(
                "Invalid DXF float value '{}' for group code {} in {context} at line {}",
                t.value.trim(),
                t.code,
                t.value_line
            )
        })?;
    } else if is_int_group(t.code) {
        parse_strict_i64(&t.value).map_err(|()| {
            format!(
                "Invalid DXF integer value '{}' for group code {} in {context} at line {}",
                t.value.trim(),
                t.code,
                t.value_line
            )
        })?;
    }
    Ok(())
}

fn validate_section_numeric_tags(sec_name: &str, body: &[RawTag]) -> Result<(), String> {
    if sec_name == "HEADER" {
        let mut cur_var: Option<&str> = None;
        for t in body {
            if t.code == 9 {
                cur_var = Some(t.value.trim());
                continue;
            }
            let ctx = match cur_var {
                Some(v) => format!("HEADER ({v})"),
                None => "HEADER".to_string(),
            };
            validate_tag_numeric(t, &ctx)?;
        }
        return Ok(());
    }

    let mut i = 0;
    while i < body.len() && body[i].code != 0 {
        let ctx = format!("section {sec_name}");
        validate_tag_numeric(&body[i], &ctx)?;
        i += 1;
    }

    while i < body.len() {
        let start = i;
        let dxftype = body[start].value.trim();
        i += 1;
        while i < body.len() && body[i].code != 0 {
            i += 1;
        }
        let chunk = &body[start..i];
        let handle = find_chunk_handle(dxftype, chunk);
        let ctx = match handle {
            Some(h) if !h.trim().is_empty() => format!("{dxftype} (handle {})", h.trim()),
            _ => format!("{dxftype} in section {sec_name}"),
        };
        for t in chunk {
            validate_tag_numeric(t, &ctx)?;
        }
    }
    Ok(())
}

fn split_into_entities(slice: &[RawTag]) -> Result<Vec<DxfEntity>, String> {
    let mut raw_entities: Vec<DxfEntity> = Vec::new();
    let mut cur: Option<DxfEntity> = None;

    for tag in slice {
        if tag.code == 0 {
            if let Some(ent) = cur.take() {
                raw_entities.push(ent);
            }
            cur = Some(DxfEntity {
                dxftype: tag.value.trim().to_string(),
                tags: vec![tag.clone()],
                sub_entities: Vec::new(),
            });
        } else if let Some(ent) = cur.as_mut() {
            ent.tags.push(tag.clone());
        } else if tag.code != 999 {
            return Err(format!(
                "Malformed DXF: unexpected stray tag (group {}) outside record at line {}",
                tag.code, tag.code_line
            ));
        }
    }
    if let Some(ent) = cur {
        raw_entities.push(ent);
    }

    // Group POLYLINE + VERTEX..SEQEND and INSERT(66=1) + ATTRIB..SEQEND identically to ezdxf.
    let mut grouped: Vec<DxfEntity> = Vec::with_capacity(raw_entities.len());
    let mut iter = raw_entities.into_iter().peekable();
    while let Some(mut ent) = iter.next() {
        let expects_sub = ent.dxftype == "POLYLINE"
            || (ent.dxftype == "INSERT" && ent.i64_group(66)?.unwrap_or(0) != 0);
        if expects_sub {
            let allowed_sub = if ent.dxftype == "POLYLINE" {
                "VERTEX"
            } else {
                "ATTRIB"
            };
            let mut closed = false;
            while let Some(next) = iter.peek() {
                if next.dxftype == allowed_sub {
                    ent.sub_entities.push(iter.next().unwrap());
                } else if next.dxftype == "SEQEND" {
                    ent.sub_entities.push(iter.next().unwrap());
                    closed = true;
                    break;
                } else {
                    break;
                }
            }
            if !closed {
                let h_info = ent
                    .handle_raw()
                    .filter(|h| !h.trim().is_empty())
                    .map(|h| format!(" (handle {})", h.trim()))
                    .unwrap_or_default();
                let start_line = ent.tags.first().map(|t| t.code_line).unwrap_or(1);
                return Err(format!(
                    "Truncated or malformed DXF: unclosed {}{} at line {} (missing SEQEND)",
                    ent.dxftype, h_info, start_line
                ));
            }
        }
        grouped.push(ent);
    }
    Ok(grouped)
}

fn regular_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let raw = path.to_string_lossy();
    if is_dir_like_path(&raw) {
        return Err(format!("Expected a regular input file: {}", path.display()));
    }
    let expanded = expand_home(&raw);
    let path = expanded.as_path();
    if !path.is_file() {
        return Err(format!("Expected a regular input file: {}", path.display()));
    }
    let mut file = open_read_nonblock(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err(format!("Expected a regular input file: {}", path.display()));
    }
    let mut data = Vec::new();
    file.read_to_end(&mut data).map_err(|e| e.to_string())?;
    Ok(data)
}

fn read_dxf(path: &Path) -> Result<(DxfDoc, String), String> {
    let bytes = regular_bytes(path)?;
    let sha256 = hex::encode(Sha256::digest(&bytes));
    if bytes.starts_with(b"AutoCAD Binary DXF") {
        return Err("Only text DXF is supported".to_string());
    }
    let decoded = decode_dxf_bytes(&bytes)?;
    let (tags, saw_eof, total_lines) = parse_tags(&decoded)?;

    let mut acadver = "AC1009".to_string();
    let mut insunits: i64 = 0;
    let mut fingerprint_guid = String::new();
    let mut dimstyles: HashMap<String, DimStyle> = HashMap::new();
    let mut block_record_names: HashMap<String, String> = HashMap::new();
    let mut blocks: Vec<DxfBlock> = Vec::new();
    let mut block_index_by_upper: HashMap<String, usize> = HashMap::new();
    let mut loose_entities: Vec<DxfEntity> = Vec::new();
    // All record definitions share one handle namespace. Check geometry after
    // resolving layout mirrors so a complete copy counts as one definition.
    let mut record_handles = HashSet::new();

    let mut i = 0;
    let mut saw_section = false;
    while i < tags.len() {
        if tags[i].code == 999 {
            i += 1;
            continue;
        }
        if tags[i].code == 0 && tags[i].value.trim() == "EOF" {
            break;
        }
        if tags[i].code == 0 && tags[i].value.trim() == "ENDSEC" {
            return Err(format!(
                "Malformed DXF: unexpected ENDSEC outside SECTION at line {}",
                tags[i].code_line
            ));
        }
        if tags[i].code != 0 || tags[i].value.trim() != "SECTION" {
            return Err(format!(
                "Malformed DXF: unexpected tag ({}, '{}') outside SECTION at line {}",
                tags[i].code,
                tags[i].value.trim(),
                tags[i].code_line
            ));
        }

        saw_section = true;
        let sec_line = tags[i].code_line;
        if i + 1 >= tags.len() || tags[i + 1].code != 2 || tags[i + 1].value.trim().is_empty() {
            return Err(format!("Malformed DXF SECTION header at line {sec_line}"));
        }
        let sec_name = tags[i + 1].value.trim().to_ascii_uppercase();
        let body_start = i + 2;
        let mut body_end = body_start;
        let mut found_endsec = false;
        while body_end < tags.len() {
            if tags[body_end].code == 0 {
                let marker = tags[body_end].value.trim();
                if marker == "ENDSEC" {
                    found_endsec = true;
                    break;
                }
                if marker == "SECTION" {
                    return Err(format!(
                        "Malformed DXF: unclosed SECTION '{}' (opened at line {}), encountered new SECTION at line {}",
                        sec_name, sec_line, tags[body_end].code_line
                    ));
                }
                if marker == "EOF" {
                    return Err(format!(
                        "Truncated DXF: unclosed SECTION '{}' (opened at line {}), missing ENDSEC before EOF at line {}",
                        sec_name, sec_line, tags[body_end].code_line
                    ));
                }
            }
            body_end += 1;
        }
        if !found_endsec {
            return Err(format!(
                "Truncated DXF: unclosed SECTION '{}' (opened at line {}), missing ENDSEC and EOF (ended at line {})",
                sec_name, sec_line, total_lines
            ));
        }
        let endsec_line = tags[body_end].code_line;
        let body = &tags[body_start..body_end];

        validate_section_numeric_tags(&sec_name, body)?;

        match sec_name.as_str() {
            "HEADER" => {
                let mut cur_var: Option<String> = None;
                for t in body {
                    if t.code == 999 {
                        continue;
                    }
                    if t.code == 0 {
                        return Err(format!(
                            "Malformed DXF: unexpected record '{}' inside HEADER section at line {}",
                            t.value.trim(),
                            t.code_line
                        ));
                    }
                    if t.code == 9 {
                        cur_var = Some(t.value.trim().to_ascii_uppercase());
                    } else if let Some(var) = cur_var.as_deref() {
                        match (var, t.code) {
                            ("$ACADVER", 1) => acadver = t.value.trim().to_string(),
                            ("$INSUNITS", 70) => {
                                insunits = parse_strict_i64(&t.value).map_err(|()| {
                                    format!(
                                        "Invalid DXF integer value '{}' for group code 70 in HEADER ($INSUNITS) at line {}",
                                        t.value.trim(),
                                        t.value_line
                                    )
                                })?;
                            }
                            ("$FINGERPRINTGUID", 2) => {
                                fingerprint_guid = t.value.trim().to_string();
                            }
                            _ => {}
                        }
                    } else {
                        return Err(format!(
                            "Malformed DXF: unexpected stray tag (group {}) before header variable at line {}",
                            t.code, t.code_line
                        ));
                    }
                }
            }
            "TABLES" => {
                let mut j = 0;
                while j < body.len() {
                    if body[j].code == 999 {
                        j += 1;
                        continue;
                    }
                    if body[j].code == 0 && body[j].value.trim() == "ENDTAB" {
                        return Err(format!(
                            "Malformed DXF: unexpected ENDTAB outside TABLE at line {}",
                            body[j].code_line
                        ));
                    }
                    if body[j].code == 0 && body[j].value.trim() == "TABLE" {
                        let table_line = body[j].code_line;
                        let table_name = if j + 1 < body.len() && body[j + 1].code == 2 {
                            body[j + 1].value.trim().to_ascii_uppercase()
                        } else {
                            String::new()
                        };
                        let mut tend = j + 1;
                        let mut found_endtab = false;
                        while tend < body.len() {
                            if body[tend].code == 0 {
                                let m = body[tend].value.trim();
                                if m == "ENDTAB" {
                                    found_endtab = true;
                                    break;
                                }
                                if m == "TABLE" {
                                    return Err(format!(
                                        "Malformed DXF: unclosed TABLE '{}' (opened at line {}), encountered new TABLE at line {}",
                                        table_name, table_line, body[tend].code_line
                                    ));
                                }
                            }
                            tend += 1;
                        }
                        if !found_endtab {
                            return Err(format!(
                                "Truncated DXF: unclosed TABLE '{}' (opened at line {}), missing ENDTAB before ENDSEC at line {}",
                                table_name, table_line, endsec_line
                            ));
                        }
                        if table_name == "DIMSTYLE" {
                            let entries = split_into_entities(&body[j..tend])?;
                            for ent in entries {
                                validate_entity_handles(&ent, &mut record_handles)?;
                                if ent.dxftype == "DIMSTYLE" {
                                    if let Some(name) = ent.str_group(2) {
                                        let ds = DimStyle {
                                            dimlfac: ent.f64_group(144)?.unwrap_or(1.0),
                                            dimalt: ent.i64_group(170)?.unwrap_or(0),
                                            dimlunit: ent.i64_group(277)?.unwrap_or(2),
                                        };
                                        dimstyles.insert(name.to_lowercase(), ds);
                                    }
                                }
                            }
                        } else if table_name == "BLOCK_RECORD" {
                            let entries = split_into_entities(&body[j..tend])?;
                            for ent in entries {
                                validate_entity_handles(&ent, &mut record_handles)?;
                                if ent.dxftype == "BLOCK_RECORD" {
                                    if let (Some(h), Some(name)) =
                                        (ent.handle_raw(), ent.str_group(2))
                                    {
                                        block_record_names.insert(
                                            h.trim().to_ascii_uppercase(),
                                            name.to_string(),
                                        );
                                    }
                                }
                            }
                        } else {
                            let entries = split_into_entities(&body[j..tend])?;
                            for ent in &entries {
                                validate_entity_handles(ent, &mut record_handles)?;
                            }
                        }
                        j = tend + 1;
                    } else if body[j].code == 0 {
                        return Err(format!(
                            "Malformed DXF: unexpected record '{}' outside TABLE in TABLES section at line {}",
                            body[j].value.trim(),
                            body[j].code_line
                        ));
                    } else {
                        return Err(format!(
                            "Malformed DXF: unexpected stray tag (group {}) outside TABLE in TABLES section at line {}",
                            body[j].code, body[j].code_line
                        ));
                    }
                }
            }
            "BLOCKS" => {
                let ents = split_into_entities(body)?;
                let mut cur_block: Option<(DxfBlock, usize)> = None;
                for ent in ents {
                    let ent_line = ent.tags.first().map(|t| t.code_line).unwrap_or(sec_line);
                    if ent.dxftype == "BLOCK" {
                        if let Some((prev, prev_line)) = cur_block {
                            return Err(format!(
                                "Malformed DXF: unclosed BLOCK '{}' (opened at line {}), encountered new BLOCK at line {}",
                                prev.name, prev_line, ent_line
                            ));
                        }
                        let name = ent
                            .str_group(2)
                            .or_else(|| ent.str_group(3))
                            .unwrap_or("")
                            .to_string();
                        cur_block = Some((
                            DxfBlock {
                                name,
                                block_entity: Some(ent),
                                entities: Vec::new(),
                                endblk_entity: None,
                            },
                            ent_line,
                        ));
                    } else if ent.dxftype == "ENDBLK" {
                        let Some((mut blk, _)) = cur_block.take() else {
                            return Err(format!(
                                "Malformed DXF: unexpected ENDBLK without matching BLOCK at line {ent_line}"
                            ));
                        };
                        blk.endblk_entity = Some(ent);
                        let idx = blocks.len();
                        block_index_by_upper.insert(blk.name.to_uppercase(), idx);
                        blocks.push(blk);
                    } else if let Some((blk, _)) = cur_block.as_mut() {
                        blk.entities.push(ent);
                    } else {
                        return Err(format!(
                            "Malformed DXF: unexpected entity '{}' outside BLOCK in BLOCKS section at line {ent_line}",
                            ent.dxftype
                        ));
                    }
                }
                if let Some((prev, prev_line)) = cur_block {
                    return Err(format!(
                        "Truncated DXF: unclosed BLOCK '{}' (opened at line {}), missing ENDBLK before ENDSEC at line {}",
                        prev.name, prev_line, endsec_line
                    ));
                }
            }
            "ENTITIES" => {
                let entities = split_into_entities(body)?;
                for ent in &entities {
                    if matches!(
                        ent.dxftype.as_str(),
                        "BLOCK" | "ENDBLK" | "TABLE" | "ENDTAB"
                    ) {
                        let ln = ent.tags.first().map(|t| t.code_line).unwrap_or(sec_line);
                        return Err(format!(
                            "Malformed DXF: unexpected {} marker inside ENTITIES section at line {ln}",
                            ent.dxftype
                        ));
                    }
                }
                loose_entities.extend(entities);
            }
            "OBJECTS" => {
                let objs = split_into_entities(body)?;
                for ent in &objs {
                    validate_entity_handles(ent, &mut record_handles)?;
                }
            }
            _ => {}
        }

        i = body_end + 1;
    }

    if !saw_section {
        return Err("No DXF SECTION found".to_string());
    }
    if !saw_eof {
        return Err(format!(
            "Truncated DXF: missing required (0, EOF) marker at end of file (line {total_lines})"
        ));
    }

    // Some exporters mirror a layout record in both BLOCKS and ENTITIES.
    // Match at most one complete copy in that same layout. Any other reuse
    // of a geometry handle is ambiguous, including across parent sequences.
    let mut layout_records = HashMap::new();
    for (idx, block) in blocks.iter().enumerate() {
        let name = block.name.to_ascii_uppercase();
        let paper = name
            .strip_prefix("*PAPER_SPACE")
            .is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit()));
        if name == "*MODEL_SPACE" || paper {
            for (pos, ent) in block.entities.iter().enumerate() {
                if let Some(handle) = entity_top_level_handle(ent, 5) {
                    layout_records.insert(handle, (idx, pos));
                }
            }
        }
    }

    // Place ENTITIES into their owning layout block (*Model_Space / *Paper_Space*).
    for ent in loose_entities {
        let is_paperspace = ent.i64_group(67)?.unwrap_or(0) != 0;
        let owner_block = ent
            .str_group(330)
            .and_then(|h| block_record_names.get(&h.trim().to_ascii_uppercase()))
            .cloned()
            .unwrap_or_else(|| {
                if is_paperspace {
                    "*Paper_Space".to_string()
                } else {
                    "*Model_Space".to_string()
                }
            });
        let upper = owner_block.to_uppercase();
        if let Some(&idx) = block_index_by_upper.get(&upper) {
            if !layout_records.is_empty() {
                if let Some((blk, pos)) =
                    entity_top_level_handle(&ent, 5).and_then(|key| layout_records.remove(&key))
                {
                    if idx == blk
                        && blocks[blk].entities[pos].normalized_tags() == ent.normalized_tags()
                    {
                        continue;
                    }
                }
            }
            blocks[idx].entities.push(ent);
        } else {
            let idx = blocks.len();
            block_index_by_upper.insert(upper, idx);
            blocks.push(DxfBlock {
                name: owner_block,
                block_entity: None,
                entities: vec![ent],
                endblk_entity: None,
            });
        }
    }

    for blk in &blocks {
        for ent in blk
            .block_entity
            .iter()
            .chain(blk.entities.iter())
            .chain(blk.endblk_entity.iter())
        {
            validate_entity_handles(ent, &mut record_handles)?;
        }
    }

    Ok((
        DxfDoc {
            acadver,
            insunits,
            fingerprint_guid,
            dimstyles,
            blocks,
        },
        sha256,
    ))
}

fn validate_handle(val: &Value) -> Result<String, String> {
    let s = val
        .as_str()
        .ok_or_else(|| "Expected a hexadecimal DXF entity handle".to_string())?;
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Expected a hexadecimal DXF entity handle".to_string());
    }
    Ok(s.to_ascii_uppercase())
}

fn validate_entity_handles(ent: &DxfEntity, seen: &mut HashSet<String>) -> Result<(), String> {
    // Group 5 is an arrow block name on DIMSTYLE. Its handle uses group 105.
    let code = if ent.dxftype == "DIMSTYLE" { 105 } else { 5 };
    for (i, tag) in ent
        .body_tags()
        .into_iter()
        // An XRECORD can store arbitrary group 5 data in its payload.
        .take_while(|tag| {
            !(ent.dxftype == "XRECORD" && tag.code == 100 && tag.value.trim() == "AcDbXrecord")
        })
        .filter(|tag| tag.code == code)
        .enumerate()
    {
        let handle = validate_handle_str(&tag.value)?;
        if i != 0 || !seen.insert(handle.clone()) {
            return Err(format!(
                "Duplicate DXF handle {handle} at line {}",
                tag.value_line
            ));
        }
    }
    for sub in &ent.sub_entities {
        validate_entity_handles(sub, seen)?;
    }
    Ok(())
}

fn validate_handle_str(s: &str) -> Result<String, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Expected a hexadecimal DXF entity handle".to_string());
    }
    if trimmed.bytes().all(|b| b == b'0') {
        return Err("Invalid handle 0.".to_string());
    }
    Ok(trimmed.to_ascii_uppercase())
}

fn checked_fields<'a>(
    obj: &'a Value,
    required: &[&str],
    optional: &[&str],
) -> Result<&'a Map<String, Value>, String> {
    let Some(map) = obj.as_object() else {
        return Err(format!(
            "Expected fields {required:?}, optional {optional:?}"
        ));
    };
    for &req in required {
        if !map.contains_key(req) {
            return Err(format!(
                "Expected fields {required:?}, optional {optional:?}"
            ));
        }
    }
    for key in map.keys() {
        if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
            return Err(format!(
                "Expected fields {required:?}, optional {optional:?}"
            ));
        }
    }
    Ok(map)
}

fn finite_f64(v: f64) -> Result<f64, String> {
    if !v.is_finite() {
        return Err("Expected a finite number".to_string());
    }
    Ok(v)
}

fn finite_json_number(val: &Value) -> Result<f64, String> {
    let Some(num) = val.as_f64() else {
        return Err("Expected a finite number".to_string());
    };
    finite_f64(num)
}

fn strict_json_int(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

fn endpoint_xyz(val: &Value) -> Result<[f64; 3], String> {
    let arr = val
        .as_array()
        .filter(|a| a.len() == 2 || a.len() == 3)
        .ok_or_else(|| "Expected an endpoint as [x,y] or [x,y,z]".to_string())?;
    let x = finite_json_number(&arr[0])?;
    let y = finite_json_number(&arr[1])?;
    let z = if arr.len() == 3 {
        finite_json_number(&arr[2])?
    } else {
        0.0
    };
    Ok([x, y, z])
}

fn dist3d(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = (a[0] - b[0]).abs();
    let dy = (a[1] - b[1]).abs();
    let dz = (a[2] - b[2]).abs();
    let m = dx.max(dy).max(dz);
    if !m.is_finite() {
        return f64::INFINITY;
    }
    if m == 0.0 {
        return 0.0;
    }
    let sx = dx / m;
    let sy = dy / m;
    let sz = dz / m;
    m * (sx * sx + sy * sy + sz * sz).sqrt()
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize_vec(v: [f64; 3]) -> [f64; 3] {
    let len = dist3d(v, [0.0, 0.0, 0.0]);
    if !len.is_finite() || len == 0.0 {
        [0.0, 0.0, 1.0]
    } else {
        [v[0] / len, v[1] / len, v[2] / len]
    }
}

fn ocs_to_wcs(v: [f64; 3], uz_raw: [f64; 3]) -> [f64; 3] {
    let uz = normalize_vec(uz_raw);
    if (uz[0]).abs() < 1e-12 && (uz[1]).abs() < 1e-12 && (uz[2] - 1.0).abs() < 1e-12 {
        return v;
    }
    let threshold = 1.0 / 64.0;
    let ux = if uz[0].abs() < threshold && uz[1].abs() < threshold {
        normalize_vec(cross([0.0, 1.0, 0.0], uz))
    } else {
        normalize_vec(cross([0.0, 0.0, 1.0], uz))
    };
    let uy = cross(uz, ux);
    [
        ux[0] * v[0] + uy[0] * v[1] + uz[0] * v[2],
        ux[1] * v[0] + uy[1] * v[1] + uz[1] * v[2],
        ux[2] * v[0] + uy[2] * v[1] + uz[2] * v[2],
    ]
}

fn linear_measurement(p1: [f64; 3], p2: [f64; 3], angle_rad: f64, extrusion: [f64; 3]) -> f64 {
    // Groups 13/14 are WCS points. Only the group 50 direction is in OCS.
    let dir = ocs_to_wcs([angle_rad.cos(), angle_rad.sin(), 0.0], extrusion);
    let diff = [p2[0] - p1[0], p2[1] - p1[1], p2[2] - p1[2]];
    let proj = diff[0] * dir[0] + diff[1] * dir[1] + diff[2] * dir[2];
    proj.abs()
}

fn caret_decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '^' {
            if let Some(&next) = chars.peek() {
                if next != '\n' {
                    chars.next();
                    let decoded = ((next as i32) - 64).rem_euclid(126) as u32;
                    if let Some(ch) = char::from_u32(decoded) {
                        out.push(ch);
                        continue;
                    }
                }
            }
        }
        out.push(c);
    }
    out
}

fn special_char(code: char) -> Option<char> {
    match code.to_ascii_lowercase() {
        'c' => Some('Ø'),
        'd' => Some('°'),
        'p' => Some('±'),
        '%' => Some('%'),
        _ => None,
    }
}

fn plain_text(raw: &str) -> String {
    let decoded = caret_decode(raw);
    let cleaned = decoded.replace(['\n', '\r'], "");
    let cleaned = cleaned.trim_end_matches('^');
    let chars: Vec<char> = cleaned.chars().collect();
    let mut out = String::with_capacity(cleaned.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' && i + 2 < chars.len() && chars[i + 1] == '%' {
            let code = chars[i + 2];
            if let Some(letter) = special_char(code) {
                out.push(letter);
                i += 3;
                continue;
            }
            if matches!(code.to_ascii_lowercase(), 'k' | 'o' | 'u') {
                i += 3;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn plain_mtext(raw: &str) -> String {
    // Match ezdxf.tools.text.plain_mtext (MTextParser semantics) exactly.
    let decoded = caret_decode(raw);
    let chars: Vec<char> = decoded.chars().collect();
    let len = chars.len();
    let mut i = 0usize;
    let mut content: Vec<String> = Vec::new();
    let mut paragraph = String::new();

    let peek = |idx: usize| -> Option<char> { chars.get(idx).copied() };

    let parse_float_len = |slice: &[char], relative: bool| -> usize {
        let mut p = 0usize;
        if p < slice.len() && matches!(slice[p], '+' | '-') {
            p += 1;
        }
        let digit_start = p;
        while p < slice.len() && slice[p].is_ascii_digit() {
            p += 1;
        }
        let has_int = p > digit_start;
        let mut has_frac = false;
        if p < slice.len() && slice[p] == '.' {
            p += 1;
            let frac_start = p;
            while p < slice.len() && slice[p].is_ascii_digit() {
                p += 1;
            }
            has_frac = p > frac_start;
        }
        if !has_int && !has_frac {
            return 0;
        }
        if p < slice.len() && matches!(slice[p], 'e' | 'E') {
            let exp_save = p;
            p += 1;
            if p < slice.len() && matches!(slice[p], '+' | '-') {
                p += 1;
            }
            let exp_digits = p;
            while p < slice.len() && slice[p].is_ascii_digit() {
                p += 1;
            }
            if p == exp_digits {
                p = exp_save;
            }
        }
        if relative && p < slice.len() && slice[p] == 'x' {
            p += 1;
        }
        p
    };

    let parse_int_len = |slice: &[char]| -> usize {
        let mut p = 0usize;
        while p < slice.len() && slice[p].is_ascii_digit() {
            p += 1;
        }
        p
    };

    while i < len {
        let mut letter = chars[i];
        let mut escape = false;

        if letter == '\\' {
            if matches!(peek(i + 1), Some('\\' | '{' | '}')) {
                escape = true;
                i += 1;
                letter = chars[i];
            } else {
                i += 1;
                if i >= len {
                    break;
                }
                let cmd = chars[i];
                i += 1;
                match cmd {
                    '~' => paragraph.push(' '),
                    'P' | 'N' => {
                        content.push(std::mem::take(&mut paragraph));
                    }
                    'X' | 'L' | 'l' | 'O' | 'o' | 'K' | 'k' => {}
                    'S' => {
                        // Extract stacking expression until unescaped ';' (or end).
                        let mut expr: Vec<char> = Vec::new();
                        let mut j = i;
                        while j < len {
                            if chars[j] == '\\' && j + 1 < len {
                                expr.push(chars[j]);
                                expr.push(chars[j + 1]);
                                j += 2;
                                continue;
                            }
                            if chars[j] == ';' {
                                j += 1;
                                break;
                            }
                            expr.push(chars[j]);
                            j += 1;
                        }
                        i = j;
                        let mut num = String::new();
                        let mut den = String::new();
                        let mut divider: Option<char> = None;
                        let mut k = 0usize;
                        while k < expr.len() {
                            let mut c = expr[k];
                            let mut esc = false;
                            if c < ' ' {
                                c = ' ';
                            }
                            if c == '\\' && k + 1 < expr.len() {
                                esc = true;
                                k += 1;
                                c = if expr[k] < ' ' { ' ' } else { expr[k] };
                            }
                            k += 1;
                            if divider.is_none() && !esc && matches!(c, '^' | '/' | '#') {
                                divider = Some(c);
                            } else if divider.is_none() {
                                num.push(c);
                            } else {
                                den.push(c);
                            }
                        }
                        paragraph.push_str(&num);
                        if let Some(d) = divider {
                            paragraph.push(d);
                            paragraph.push_str(&den);
                        }
                    }
                    'A' => {
                        if i < len {
                            i += 1;
                        }
                        if peek(i) == Some(';') {
                            i += 1;
                        }
                    }
                    'H' | 'W' | 'T' => {
                        i += parse_float_len(&chars[i..], true);
                        if peek(i) == Some(';') {
                            i += 1;
                        }
                    }
                    'Q' => {
                        i += parse_float_len(&chars[i..], false);
                        if peek(i) == Some(';') {
                            i += 1;
                        }
                    }
                    'C' | 'c' => {
                        i += parse_int_len(&chars[i..]);
                        if peek(i) == Some(';') {
                            i += 1;
                        }
                    }
                    'f' | 'F' | 'p' => {
                        while i < len {
                            let c = chars[i];
                            i += 1;
                            if c == ';' {
                                break;
                            }
                        }
                    }
                    other => {
                        paragraph.push('\\');
                        paragraph.push(other);
                    }
                }
                continue;
            }
        }

        if letter < ' ' {
            i += 1;
            if letter == '\t' {
                paragraph.push_str("    ");
            } else if letter == '\n' {
                content.push(std::mem::take(&mut paragraph));
            } else {
                paragraph.push(' ');
            }
            continue;
        }

        if !escape && letter == '%' && peek(i + 1) == Some('%') {
            if let Some(code) = peek(i + 2) {
                if let Some(special) = special_char(code) {
                    i += 3;
                    paragraph.push(special);
                    continue;
                }
            }
        }

        if !escape && matches!(letter, '{' | '}') {
            i += 1;
            continue;
        }

        i += 1;
        paragraph.push(letter);
    }

    if !paragraph.is_empty() {
        content.push(paragraph);
    }
    content.join("\n")
}

fn dim_num_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[+-]?(?:[0-9]+(?:[.,][0-9]*)?|[.,][0-9]+)$").unwrap())
}

fn linear_dimension(
    doc: &DxfDoc,
    entity: &DxfEntity,
    tolerance: f64,
) -> Result<(f64, bool), String> {
    let dimtype = entity.i64_group(70)?.unwrap_or(0) & 15;
    if dimtype != 0 && dimtype != 1 {
        return Err("Only rotated and aligned model-space DIMENSION supported".to_string());
    }

    let p1 = entity.point(13, 23, 33)?;
    let p2 = entity.point(14, 24, 34)?;
    let measured = if dimtype == 1 {
        finite_f64(dist3d(p1, p2))?
    } else {
        let angle_rad = entity.f64_group(50)?.unwrap_or(0.0).to_radians();
        let extrusion = [
            entity.f64_group(210)?.unwrap_or(0.0),
            entity.f64_group(220)?.unwrap_or(0.0),
            entity.f64_group(230)?.unwrap_or(1.0),
        ];
        finite_f64(linear_measurement(p1, p2, angle_rad, extrusion))?
    };

    let style_name = entity.str_group(3).unwrap_or("STANDARD");
    let mut style = doc.dimstyle(style_name)?;
    let overrides = entity.acad_dstyle_overrides()?;
    if let Some(tag) = overrides.get(&144) {
        style.dimlfac = parse_strict_f64(&tag.value)
            .map_err(|()| entity.format_invalid_numeric("float", tag))?;
    }
    if let Some(tag) = overrides.get(&170) {
        style.dimalt = tag
            .value
            .trim()
            .parse::<i64>()
            .map_err(|_| entity.format_invalid_numeric("integer", tag))?;
    }
    if let Some(tag) = overrides.get(&277) {
        style.dimlunit = tag
            .value
            .trim()
            .parse::<i64>()
            .map_err(|_| entity.format_invalid_numeric("integer", tag))?;
    }

    let factor = finite_f64(style.dimlfac)?;
    if factor <= 0.0 || style.dimalt != 0 || style.dimlunit != 2 {
        return Err(
            "Only ordinary decimal dimensions without alternate units supported".to_string(),
        );
    }

    let text_raw = entity.str_group(1).unwrap_or("");
    if text_raw == " " {
        return Ok((measured, false));
    }
    let trimmed = text_raw.trim();
    if trimmed.is_empty() || trimmed == "<>" {
        return Ok((measured, true));
    }
    if !dim_num_re().is_match(trimmed) {
        return Err(
            "Unsupported dimension text formatting; inspect the exported sheet".to_string(),
        );
    }
    let shown = finite_f64(
        trimmed
            .replace(',', ".")
            .parse::<f64>()
            .map_err(|_| "Expected a finite number".to_string())?,
    )?;
    Ok((measured, (shown - measured * factor).abs() <= tolerance))
}

fn json_f64(v: f64) -> Value {
    let v = if v == 0.0 { 0.0 } else { v };
    serde_json::Number::from_f64(v)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

fn run_rules(doc: &DxfDoc, contract: &Value, findings: &mut Vec<Value>) -> Result<(), String> {
    let c_map = checked_fields(contract, &["units", "checks"], &[])?;
    let units = strict_json_int(&c_map["units"])
        .filter(|&u| u > 0)
        .ok_or_else(|| "Specify explicit positive INSUNITS".to_string())?;

    if doc.insunits != units {
        let mut f = Map::new();
        f.insert("check".to_string(), Value::String("INSUNITS".to_string()));
        f.insert("status".to_string(), Value::String("failed".to_string()));
        f.insert("expected".to_string(), Value::Number(units.into()));
        f.insert("actual".to_string(), Value::Number(doc.insunits.into()));
        findings.push(Value::Object(f));
    }

    let rules = c_map["checks"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| "checks must be a non-empty list".to_string())?;

    let model = doc.modelspace_entities();
    let mut by_handle: HashMap<String, &DxfEntity> = HashMap::with_capacity(model.len());
    for ent in &model {
        if let Some(h) = ent.handle_raw() {
            by_handle.insert(h.trim().to_ascii_uppercase(), *ent);
        }
    }

    for (idx, rule) in rules.iter().enumerate() {
        let rule_num = (idx + 1) as i64;
        let r_map = checked_fields(
            rule,
            &["kind", "expected"],
            &["handle", "type", "layer", "tolerance"],
        )?;
        let kind = r_map["kind"]
            .as_str()
            .ok_or_else(|| "Unsupported check kind".to_string())?;
        let expected_val = &r_map["expected"];

        let mut item = Map::new();
        item.insert("check".to_string(), Value::String(kind.to_string()));
        item.insert("rule".to_string(), Value::Number(rule_num.into()));
        item.insert("expected".to_string(), expected_val.clone());

        if kind == "count" {
            checked_fields(rule, &["kind", "expected", "type", "layer"], &[])?;
            let ty = r_map["type"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "count requires a type, layer and nonnegative integer".to_string()
                })?;
            let layer = r_map["layer"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "count requires a type, layer and nonnegative integer".to_string()
                })?;
            let exp_count = strict_json_int(expected_val)
                .filter(|&n| n >= 0)
                .ok_or_else(|| {
                    "count requires a type, layer and nonnegative integer".to_string()
                })?;

            let ty_upper = ty.to_ascii_uppercase();
            let layer_folded = unicode_casefold(layer);
            let actual = model
                .iter()
                .filter(|e| {
                    e.dxftype == ty_upper
                        && unicode_casefold(&unescape_unicode(e.layer())) == layer_folded
                })
                .count() as i64;
            let ok = actual == exp_count;
            item.insert(
                "status".to_string(),
                Value::String(if ok { "passed" } else { "failed" }.to_string()),
            );
            item.insert("actual".to_string(), Value::Number(actual.into()));
            findings.push(Value::Object(item));
            continue;
        }

        if matches!(
            kind,
            "length" | "dimension" | "closed" | "endpoints" | "radius" | "text"
        ) {
            let exact = matches!(kind, "closed" | "text");
            if exact {
                checked_fields(rule, &["kind", "expected", "handle"], &[])?;
            } else {
                checked_fields(rule, &["kind", "expected", "handle", "tolerance"], &[])?;
            }
            let tol = if exact {
                0.0
            } else {
                let t = finite_json_number(&r_map["tolerance"])?;
                if t <= 0.0 {
                    return Err("tolerance must be positive".to_string());
                }
                t
            };

            let key = validate_handle(&r_map["handle"])?;
            item.insert("handle".to_string(), Value::String(key.clone()));

            // Validate expected BEFORE checking handle existence (matches dxf_qa.py!)
            let mut exp_endpoints: Option<[[f64; 3]; 2]> = None;
            let mut exp_num: f64 = 0.0;
            let mut exp_bool: bool = false;
            let mut exp_str: &str = "";

            match kind {
                "closed" => {
                    exp_bool = expected_val
                        .as_bool()
                        .ok_or_else(|| "closed requires a boolean".to_string())?;
                }
                "text" => {
                    exp_str = expected_val
                        .as_str()
                        .ok_or_else(|| "text requires a string".to_string())?;
                }
                "endpoints" => {
                    let arr = expected_val
                        .as_array()
                        .filter(|a| a.len() == 2)
                        .ok_or_else(|| {
                            "endpoints requires a start point and an end point".to_string()
                        })?;
                    exp_endpoints = Some([endpoint_xyz(&arr[0])?, endpoint_xyz(&arr[1])?]);
                }
                _ => {
                    exp_num = finite_json_number(expected_val)?;
                    if kind == "radius" && exp_num <= 0.0 {
                        return Err("radius requires a positive expected value".to_string());
                    }
                }
            }

            let Some(&entity) = by_handle.get(&key) else {
                item.insert("status".to_string(), Value::String("failed".to_string()));
                item.insert(
                    "reason".to_string(),
                    Value::String("Handle not found in model space".to_string()),
                );
                findings.push(Value::Object(item));
                continue;
            };

            let dtype = entity.dxftype.as_str();
            let (actual_val, ok) = match (kind, dtype) {
                ("length", "LINE") => match (entity.point(10, 20, 30), entity.point(11, 21, 31)) {
                    (Ok(p1), Ok(p2)) => match finite_f64(dist3d(p1, p2)) {
                        Ok(d) => (json_f64(d), (d - exp_num).abs() <= tol),
                        Err(e) => {
                            item.insert("status".to_string(), Value::String("pending".to_string()));
                            item.insert("reason".to_string(), Value::String(e));
                            findings.push(Value::Object(item));
                            continue;
                        }
                    },
                    (Err(e), _) | (_, Err(e)) => {
                        item.insert("status".to_string(), Value::String("pending".to_string()));
                        item.insert("reason".to_string(), Value::String(e));
                        findings.push(Value::Object(item));
                        continue;
                    }
                },
                ("radius", "ARC" | "CIRCLE") => match entity.f64_group(40) {
                    Ok(Some(r)) => match finite_f64(r) {
                        Ok(r) => (json_f64(r), (r - exp_num).abs() <= tol),
                        Err(e) => {
                            item.insert("status".to_string(), Value::String("pending".to_string()));
                            item.insert("reason".to_string(), Value::String(e));
                            findings.push(Value::Object(item));
                            continue;
                        }
                    },
                    Ok(None) => {
                        item.insert("status".to_string(), Value::String("pending".to_string()));
                        item.insert(
                            "reason".to_string(),
                            Value::String("Missing radius".to_string()),
                        );
                        findings.push(Value::Object(item));
                        continue;
                    }
                    Err(e) => {
                        item.insert("status".to_string(), Value::String("pending".to_string()));
                        item.insert("reason".to_string(), Value::String(e));
                        findings.push(Value::Object(item));
                        continue;
                    }
                },
                ("endpoints", "LINE") => {
                    match (entity.point(10, 20, 30), entity.point(11, 21, 31)) {
                        (Ok(p1), Ok(p2)) => {
                            let exp_pts = exp_endpoints.unwrap();
                            let ok = dist3d(p1, exp_pts[0]) <= tol && dist3d(p2, exp_pts[1]) <= tol;
                            let val = Value::Array(vec![
                                Value::Array(vec![
                                    json_f64(p1[0]),
                                    json_f64(p1[1]),
                                    json_f64(p1[2]),
                                ]),
                                Value::Array(vec![
                                    json_f64(p2[0]),
                                    json_f64(p2[1]),
                                    json_f64(p2[2]),
                                ]),
                            ]);
                            (val, ok)
                        }
                        (Err(e), _) | (_, Err(e)) => {
                            item.insert("status".to_string(), Value::String("pending".to_string()));
                            item.insert("reason".to_string(), Value::String(e));
                            findings.push(Value::Object(item));
                            continue;
                        }
                    }
                }
                ("text", "TEXT") => {
                    let actual = plain_text(&unescape_unicode(entity.str_group(1).unwrap_or("")));
                    let ok = actual == exp_str;
                    (Value::String(actual), ok)
                }
                ("text", "MTEXT") => {
                    let actual = plain_mtext(&unescape_unicode(&entity.mtext_raw()));
                    let ok = actual == exp_str;
                    (Value::String(actual), ok)
                }
                ("dimension", "DIMENSION") => match linear_dimension(doc, entity, tol) {
                    Ok((measured, display_ok)) => {
                        item.insert(
                            "manual_text_consistent".to_string(),
                            Value::Bool(display_ok),
                        );
                        let ok = (measured - exp_num).abs() <= tol && display_ok;
                        (json_f64(measured), ok)
                    }
                    Err(e) => {
                        item.insert("status".to_string(), Value::String("pending".to_string()));
                        item.insert("reason".to_string(), Value::String(e));
                        findings.push(Value::Object(item));
                        continue;
                    }
                },
                ("closed", "LWPOLYLINE" | "POLYLINE") => match entity.i64_group(70) {
                    Ok(flags) => {
                        let actual = (flags.unwrap_or(0) & 1) != 0;
                        (Value::Bool(actual), actual == exp_bool)
                    }
                    Err(e) => {
                        item.insert("status".to_string(), Value::String("pending".to_string()));
                        item.insert("reason".to_string(), Value::String(e));
                        findings.push(Value::Object(item));
                        continue;
                    }
                },
                _ => {
                    item.insert("status".to_string(), Value::String("failed".to_string()));
                    item.insert(
                        "reason".to_string(),
                        Value::String(format!("Incompatible entity type: {dtype}")),
                    );
                    findings.push(Value::Object(item));
                    continue;
                }
            };

            item.insert(
                "status".to_string(),
                Value::String(if ok { "passed" } else { "failed" }.to_string()),
            );
            item.insert("actual".to_string(), actual_val);
            findings.push(Value::Object(item));
        } else {
            return Err(format!("Unsupported check kind: {kind}"));
        }
    }

    Ok(())
}

type SnapshotMap = HashMap<String, (String, String, Vec<NormTag>)>;

fn snapshot(doc: &DxfDoc) -> Result<SnapshotMap, String> {
    let mut entities: SnapshotMap = HashMap::new();

    for block in &doc.blocks {
        let iter = block
            .block_entity
            .iter()
            .chain(block.entities.iter())
            .chain(block.endblk_entity.iter());
        for ent in iter {
            let raw_handle = ent
                .handle_raw()
                .ok_or_else(|| "Expected a hexadecimal DXF entity handle".to_string())?;
            let key = validate_handle_str(raw_handle)?;
            if entities.contains_key(&key) {
                return Err("Duplicate DXF handle".to_string());
            }
            let tags = ent.normalized_tags();
            if tags.is_empty() || ent.dxftype == "ACAD_PROXY_ENTITY" {
                return Err(format!("Uncomparable record {key}: {}", ent.dxftype));
            }
            entities.insert(key, (block.name.clone(), ent.dxftype.clone(), tags));
        }
    }

    Ok(entities)
}

fn is_zero_guid(guid: &str) -> bool {
    guid.chars()
        .all(|c| matches!(c, '{' | '}' | '0' | '-' | ' '))
}

fn run_diff(
    before: &DxfDoc,
    after: &DxfDoc,
    policy: &Value,
    findings: &mut Vec<Value>,
) -> Result<(), String> {
    let p_map = checked_fields(policy, &["allow"], &[])?;
    let allowed = p_map["allow"]
        .as_array()
        .ok_or_else(|| "allow must be a list".to_string())?;

    let mut permits: HashSet<(String, String)> = HashSet::new();
    for entry in allowed {
        let e_map = checked_fields(entry, &["handle", "operation"], &[])?;
        let op = e_map["operation"]
            .as_str()
            .filter(|&o| matches!(o, "added" | "removed" | "modified"))
            .ok_or_else(|| "Unknown operation".to_string())?;
        let key = validate_handle(&e_map["handle"])?;
        if !permits.insert((key, op.to_string())) {
            return Err("Duplicate allowed change".to_string());
        }
    }

    let old_guid = &before.fingerprint_guid;
    let new_guid = &after.fingerprint_guid;
    if old_guid.is_empty()
        || new_guid.is_empty()
        || !old_guid.eq_ignore_ascii_case(new_guid)
        || is_zero_guid(old_guid)
        || before.acadver != after.acadver
    {
        let mut f = Map::new();
        f.insert("check".to_string(), Value::String("lineage".to_string()));
        f.insert("status".to_string(), Value::String("pending".to_string()));
        f.insert(
            "reason".to_string(),
            Value::String(
                "Use same-version saved copies from the same source DXF with a matching nonzero fingerprint"
                    .to_string(),
            ),
        );
        findings.push(Value::Object(f));
        return Ok(());
    }

    if before.insunits != after.insunits {
        let mut f = Map::new();
        f.insert("check".to_string(), Value::String("INSUNITS".to_string()));
        f.insert("status".to_string(), Value::String("failed".to_string()));
        f.insert(
            "expected".to_string(),
            Value::Number(before.insunits.into()),
        );
        f.insert("actual".to_string(), Value::Number(after.insunits.into()));
        findings.push(Value::Object(f));
    }

    let a = snapshot(before)?;
    let b = snapshot(after)?;

    let mut all_keys: Vec<String> = a
        .keys()
        .chain(b.keys())
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    all_keys.sort_by_key(|k| u128::from_str_radix(k, 16).unwrap_or(u128::MAX));

    let mut any_scope = false;
    for key in all_keys {
        if let (Some(va), Some(vb)) = (a.get(&key), b.get(&key)) {
            if va == vb {
                continue;
            }
        }
        let operation = if !a.contains_key(&key) {
            "added"
        } else if !b.contains_key(&key) {
            "removed"
        } else {
            "modified"
        };
        let (container, dtype, _) = b.get(&key).or_else(|| a.get(&key)).unwrap();
        let permitted = permits.contains(&(key.clone(), operation.to_string()));

        let mut f = Map::new();
        f.insert("check".to_string(), Value::String("scope".to_string()));
        f.insert("handle".to_string(), Value::String(key));
        f.insert(
            "operation".to_string(),
            Value::String(operation.to_string()),
        );
        f.insert("container".to_string(), Value::String(container.clone()));
        f.insert("type".to_string(), Value::String(dtype.clone()));
        f.insert(
            "status".to_string(),
            Value::String(if permitted { "passed" } else { "failed" }.to_string()),
        );
        findings.push(Value::Object(f));
        any_scope = true;
    }

    if !any_scope {
        let mut f = Map::new();
        f.insert("check".to_string(), Value::String("scope".to_string()));
        f.insert("status".to_string(), Value::String("passed".to_string()));
        f.insert(
            "reason".to_string(),
            Value::String("No covered entity changes".to_string()),
        );
        findings.push(Value::Object(f));
    }

    Ok(())
}

pub fn run(args: &[String]) -> u8 {
    if args.is_empty() {
        eprintln!("usage: ac-tools dxf-qa {{check,diff}} ...");
        return 2;
    }
    if args[0] == "-h" || args[0] == "--help" {
        println!(
            "usage: ac-tools dxf-qa {{check,diff}} ...\n\
             \n\
             Read-only, opt-in checks for editable DXF."
        );
        return 0;
    }

    let mode = args[0].as_str();
    let mut findings: Vec<Value> = Vec::new();
    let mut inputs: IndexMap<String, String> = IndexMap::new();

    match mode {
        "check" => {
            let mut drawing: Option<String> = None;
            let mut rules_path: Option<String> = None;
            let mut i = 1;
            let mut positional_only = false;
            while i < args.len() {
                let a = &args[i];
                if !positional_only {
                    if a == "--" {
                        positional_only = true;
                        i += 1;
                        continue;
                    }
                    if a == "-h" || a == "--help" {
                        println!("usage: ac-tools dxf-qa check drawing --rules RULES");
                        return 0;
                    }
                    if a == "--rules" {
                        if i + 1 >= args.len() {
                            eprintln!(
                                "dxf-qa check: error: argument --rules: expected one argument"
                            );
                            return 2;
                        }
                        rules_path = Some(args[i + 1].clone());
                        i += 2;
                        continue;
                    }
                    if let Some(val) = a.strip_prefix("--rules=") {
                        rules_path = Some(val.to_string());
                        i += 1;
                        continue;
                    }
                    if a.starts_with('-') {
                        eprintln!("dxf-qa check: error: unrecognized arguments: {a}");
                        return 2;
                    }
                }
                if drawing.is_none() {
                    drawing = Some(a.clone());
                } else {
                    eprintln!("dxf-qa check: error: unrecognized arguments: {a}");
                    return 2;
                }
                i += 1;
            }
            let (Some(drawing), Some(rules_path)) = (drawing, rules_path) else {
                eprintln!("dxf-qa check: error: required arguments: drawing --rules RULES");
                return 2;
            };

            let res: Result<(), String> = (|| {
                let (doc, sha) = read_dxf(Path::new(&drawing))?;
                inputs.insert("drawing_sha256".to_string(), sha);
                let rule_bytes = regular_bytes(Path::new(&rules_path))?;
                inputs.insert(
                    "rules_sha256".to_string(),
                    hex::encode(Sha256::digest(&rule_bytes)),
                );
                let crate::delivery_version::UniqueJson(contract) =
                    serde_json::from_slice(&rule_bytes).map_err(|e| e.to_string())?;
                run_rules(&doc, &contract, &mut findings)
            })();

            if let Err(reason) = res {
                let mut f = Map::new();
                f.insert(
                    "check".to_string(),
                    Value::String("input_or_coverage".to_string()),
                );
                f.insert("status".to_string(), Value::String("pending".to_string()));
                f.insert("reason".to_string(), Value::String(reason));
                findings.push(Value::Object(f));
            }
        }
        "diff" => {
            let mut before_path: Option<String> = None;
            let mut after_path: Option<String> = None;
            let mut policy_path: Option<String> = None;
            let mut i = 1;
            let mut positional_only = false;
            while i < args.len() {
                let a = &args[i];
                if !positional_only {
                    if a == "--" {
                        positional_only = true;
                        i += 1;
                        continue;
                    }
                    if a == "-h" || a == "--help" {
                        println!("usage: ac-tools dxf-qa diff before after --policy POLICY");
                        return 0;
                    }
                    if a == "--policy" {
                        if i + 1 >= args.len() {
                            eprintln!(
                                "dxf-qa diff: error: argument --policy: expected one argument"
                            );
                            return 2;
                        }
                        policy_path = Some(args[i + 1].clone());
                        i += 2;
                        continue;
                    }
                    if let Some(val) = a.strip_prefix("--policy=") {
                        policy_path = Some(val.to_string());
                        i += 1;
                        continue;
                    }
                    if a.starts_with('-') {
                        eprintln!("dxf-qa diff: error: unrecognized arguments: {a}");
                        return 2;
                    }
                }
                if before_path.is_none() {
                    before_path = Some(a.clone());
                } else if after_path.is_none() {
                    after_path = Some(a.clone());
                } else {
                    eprintln!("dxf-qa diff: error: unrecognized arguments: {a}");
                    return 2;
                }
                i += 1;
            }
            let (Some(before_path), Some(after_path), Some(policy_path)) =
                (before_path, after_path, policy_path)
            else {
                eprintln!("dxf-qa diff: error: required arguments: before after --policy POLICY");
                return 2;
            };

            let res: Result<(), String> = (|| {
                let (before_doc, sha_b) = read_dxf(Path::new(&before_path))?;
                inputs.insert("before_sha256".to_string(), sha_b);
                let (after_doc, sha_a) = read_dxf(Path::new(&after_path))?;
                inputs.insert("after_sha256".to_string(), sha_a);
                let policy_bytes = regular_bytes(Path::new(&policy_path))?;
                inputs.insert(
                    "policy_sha256".to_string(),
                    hex::encode(Sha256::digest(&policy_bytes)),
                );
                let crate::delivery_version::UniqueJson(policy) =
                    serde_json::from_slice(&policy_bytes).map_err(|e| e.to_string())?;
                run_diff(&before_doc, &after_doc, &policy, &mut findings)
            })();

            if let Err(reason) = res {
                let mut f = Map::new();
                f.insert(
                    "check".to_string(),
                    Value::String("input_or_coverage".to_string()),
                );
                f.insert("status".to_string(), Value::String("pending".to_string()));
                f.insert("reason".to_string(), Value::String(reason));
                findings.push(Value::Object(f));
            }
        }
        other => {
            eprintln!("dxf-qa: error: invalid choice: '{other}' (choose from 'check', 'diff')");
            return 2;
        }
    }

    let mut has_failed = false;
    let mut has_pending = false;
    for f in &findings {
        match f.get("status").and_then(Value::as_str) {
            Some("failed") => has_failed = true,
            Some("pending") => has_pending = true,
            _ => {}
        }
    }
    let (status, code) = if has_failed {
        ("failed", 1)
    } else if has_pending {
        ("pending", 2)
    } else {
        ("passed", 0)
    };

    let mut out = Map::new();
    out.insert("schema_version".to_string(), Value::Number(1.into()));
    out.insert("mode".to_string(), Value::String(mode.to_string()));
    out.insert("status".to_string(), Value::String(status.to_string()));
    out.insert("inputs".to_string(), serde_json::to_value(&inputs).unwrap());
    if mode == "diff" {
        out.insert("coverage".into(), serde_json::json!({
            "included": ["model_entities", "layout_entities", "block_entities", "INSUNITS"],
            "excluded": ["layer_tables", "dimstyle_tables", "layout_settings", "external_references", "extension_objects"]
        }));
    }
    out.insert("findings".to_string(), Value::Array(findings));

    println!(
        "{}",
        serde_json::to_string_pretty(&Value::Object(out)).unwrap()
    );
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn sample_dxf(end_x: f64, dim_text: &str, guid: &str, units: i32, extra_xdata: &str) -> String {
        format!(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1027\n  9\n$INSUNITS\n 70\n{units}\n  9\n$FINGERPRINTGUID\n  2\n{guid}\n  0\nENDSEC\n\
  0\nSECTION\n  2\nTABLES\n\
  0\nTABLE\n  2\nBLOCK_RECORD\n\
  0\nBLOCK_RECORD\n  5\n1F\n  2\n*Model_Space\n\
  0\nBLOCK_RECORD\n  5\n20\n  2\n窗块\n\
  0\nENDTAB\n\
  0\nTABLE\n  2\nDIMSTYLE\n\
  0\nDIMSTYLE\n  2\nSTANDARD\n144\n1.0\n170\n0\n277\n2\n\
  0\nENDTAB\n\
  0\nENDSEC\n\
  0\nSECTION\n  2\nBLOCKS\n\
  0\nBLOCK\n  5\n21\n  2\n*Model_Space\n  0\nENDBLK\n  5\n22\n\
  0\nBLOCK\n  5\n23\n  2\n窗块\n\
  0\nLINE\n  5\nA0\n  8\n0\n 10\n0.0\n 20\n0.0\n 30\n0.0\n 11\n20.0\n 21\n0.0\n 31\n0.0\n\
  0\nENDBLK\n  5\n24\n\
  0\nENDSEC\n\
  0\nSECTION\n  2\nENTITIES\n\
  0\nLINE\n  5\n30\n330\n1F\n  8\n墙线\n 10\n0.0\n 20\n0.0\n 30\n0.0\n 11\n{end_x}\n 21\n0.0\n 31\n0.0\n\
  0\nLWPOLYLINE\n  5\n31\n330\n1F\n  8\n0\n 70\n1\n\
  0\nCIRCLE\n  5\n32\n330\n1F\n  8\n0\n 10\n5.0\n 20\n5.0\n 40\n10.0\n\
  0\nTEXT\n  5\n33\n330\n1F\n  8\n0\n  1\n%%p0.000\n\
  0\nMTEXT\n  5\n34\n330\n1F\n  8\n0\n  1\n{{\\fSimSun;入口}}\\P\\H2.5;\\C1;一层\\~平面\n\
  0\nDIMENSION\n  5\n35\n330\n1F\n  8\n0\n  3\nSTANDARD\n 70\n32\n  1\n{dim_text}\n 13\n0.0\n 23\n0.0\n 33\n0.0\n 14\n3000.0\n 24\n0.0\n 34\n0.0\n 50\n0.0\n{extra_xdata}\
  0\nENDSEC\n  0\nEOF\n"
        )
    }

    #[test]
    fn named_appdata_ends_before_real_handles_and_geometry() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("appdata.dxf");
        let drawing = concat!(
            "0\nSECTION\n2\nENTITIES\n0\nLINE\n102\n{PROJECT\n",
            "5\nignored\n330\nDEAD\n8\nmetadata\n102\n PROJECT} \n",
            "5\nC1\n330\n17\n8\nAXIS\n10\n0\n20\n0\n11\n6000\n21\n0\n0\nENDSEC\n0\nEOF\n",
        );
        fs::write(&path, drawing).unwrap();
        let doc = read_dxf(&path).unwrap().0;
        let model = doc.modelspace_entities();
        let line = model[0];
        assert_eq!(line.layer(), "AXIS");
        assert_eq!(line.handle_raw(), Some("C1"));
        assert_eq!(find_chunk_handle("LINE", &line.tags), Some("C1"));
        assert_eq!(entity_top_level_handle(line, 330).as_deref(), Some("17"));
        assert_eq!(line.f64_group(11).unwrap(), Some(6000.0));
    }

    #[test]
    fn validate_every_record_handle_outside_appdata_and_xdata() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("handles.dxf");
        for (section, records) in [
            ("ENTITIES", "0\nLINE\n5\nA\n5\n0\n"),
            (
                "ENTITIES",
                "0\nPOLYLINE\n5\nA\n0\nVERTEX\n5\nB\n5\nxyz\n0\nSEQEND\n5\nC\n",
            ),
            (
                "TABLES",
                "0\nTABLE\n2\nDIMSTYLE\n0\nDIMSTYLE\n105\nA\n105\n000\n0\nENDTAB\n",
            ),
        ] {
            let text = format!("0\nSECTION\n2\n{section}\n{records}0\nENDSEC\n0\nEOF\n");
            fs::write(&path, text).unwrap();
            let error = read_dxf(&path).unwrap_err();
            assert!(error.contains("handle"), "{error}");
        }

        let valid = concat!(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nDIMSTYLE\n",
            "0\nDIMSTYLE\n105\nAB\n2\nSTANDARD\n5\nArrowName\n0\nENDTAB\n0\nENDSEC\n",
            "0\nSECTION\n2\nENTITIES\n0\nLINE\n5\nF\n102\n{APP\n5\nnote\n102\n}\n",
            "1001\nAPP\n1005\n0\n0\nENDSEC\n0\nEOF\n",
        );
        fs::write(&path, valid).unwrap();
        read_dxf(&path).unwrap();

        // A later ENTITIES section cannot hide a previously defined handle.
        let repeated = valid.replace(
            "0\nEOF\n",
            "0\nSECTION\n2\nENTITIES\n0\nCIRCLE\n5\n f \n0\nENDSEC\n0\nEOF\n",
        );
        fs::write(&path, repeated).unwrap();
        let error = read_dxf(&path).unwrap_err();
        assert!(error.contains("Duplicate DXF handle F"), "{error}");
    }

    #[test]
    fn plain_text_and_mtext_decoding() {
        assert_eq!(plain_text("%%p0.000 %%d %%c"), "±0.000 ° Ø");
        assert_eq!(
            plain_mtext(r"{\fArial;入口}\P\H2.5;\C1;一层\~平面"),
            "入口\n一层 平面"
        );
        assert_eq!(plain_mtext(r"A\S1/2;B"), "A1/2B");
    }

    #[test]
    fn check_all_rule_kinds_and_xdata_override() {
        let dir = TempDir::new().unwrap();
        let p = dir.path().join("plan.dxf");
        fs::write(
            &p,
            sample_dxf(
                3000.0,
                "3000",
                "{11111111-1111-1111-1111-111111111111}",
                4,
                "",
            ),
        )
        .unwrap();
        let (doc, _) = read_dxf(&p).unwrap();

        let contract = json!({
            "units": 4,
            "checks": [
                {"kind": "count", "type": "LINE", "layer": "墙线", "expected": 1},
                {"kind": "length", "handle": "30", "expected": 3000, "tolerance": 0.1},
                {"kind": "endpoints", "handle": "30", "expected": [[0, 0], [3000, 0, 0]], "tolerance": 0.1},
                {"kind": "closed", "handle": "31", "expected": true},
                {"kind": "radius", "handle": "32", "expected": 10, "tolerance": 0.01},
                {"kind": "text", "handle": "33", "expected": "±0.000"},
                {"kind": "text", "handle": "34", "expected": "入口\n一层 平面"},
                {"kind": "dimension", "handle": "35", "expected": 3000, "tolerance": 0.1}
            ]
        });
        let mut findings = Vec::new();
        run_rules(&doc, &contract, &mut findings).unwrap();
        assert!(
            findings.iter().all(|f| f["status"] == "passed"),
            "{findings:?}"
        );

        // XDATA dimlfac override = 2.0 makes shown "6000" consistent for 3000 measured
        let xdata = "1001\nACAD\n1000\nDSTYLE\n1002\n{\n1070\n144\n1040\n2.0\n1002\n}\n";
        fs::write(
            &p,
            sample_dxf(
                3000.0,
                "6000",
                "{11111111-1111-1111-1111-111111111111}",
                4,
                xdata,
            ),
        )
        .unwrap();
        let (doc2, _) = read_dxf(&p).unwrap();
        let mut findings2 = Vec::new();
        run_rules(
            &doc2,
            &json!({"units": 4, "checks": [{"kind": "dimension", "handle": "35", "expected": 3000, "tolerance": 0.1}]}),
            &mut findings2,
        )
        .unwrap();
        assert_eq!(findings2[0]["status"], "passed");
        assert_eq!(findings2[0]["manual_text_consistent"], true);
    }

    #[test]
    fn diff_detects_allowed_and_unexpected_changes_and_rejects_binary() {
        let dir = TempDir::new().unwrap();
        let b = dir.path().join("before.dxf");
        let a = dir.path().join("after.dxf");
        let guid = "{11111111-1111-1111-1111-111111111111}";
        fs::write(&b, sample_dxf(3000.0, "3000", guid, 4, "")).unwrap();
        fs::write(&a, sample_dxf(3050.0, "3000", guid, 4, "")).unwrap();

        let (db, _) = read_dxf(&b).unwrap();
        let (da, _) = read_dxf(&a).unwrap();

        let mut f = Vec::new();
        run_diff(
            &db,
            &da,
            &json!({"allow": [{"handle": "30", "operation": "modified"}]}),
            &mut f,
        )
        .unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0]["status"], "passed");
        assert_eq!(f[0]["handle"], "30");

        let bin = dir.path().join("bin.dxf");
        fs::write(&bin, b"AutoCAD Binary DXF\r\n\x1a\x00").unwrap();
        assert!(read_dxf(&bin).is_err());
    }

    fn r2018_line_dxf(start_x: &str) -> String {
        format!(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1032\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n\
  0\nSECTION\n  2\nENTITIES\n\
  0\nLINE\n  5\n2F\n  8\n0\n 10\n{start_x}\n 20\n0.0\n 30\n0.0\n 11\n3000.0\n 21\n0.0\n 31\n0.0\n\
  0\nENDSEC\n\
  0\nEOF\n"
        )
    }

    #[test]
    fn r2018_line_valid_corrupted_x_and_truncated_audit_matrix() {
        let dir = TempDir::new().unwrap();
        let rules = dir.path().join("rules.json");
        fs::write(
            &rules,
            json!({
                "units": 4,
                "checks": [
                    {"kind": "length", "handle": "2F", "expected": 3000, "tolerance": 0.1},
                    {"kind": "endpoints", "handle": "2F", "expected": [[0, 0], [3000, 0]], "tolerance": 0.1}
                ]
            })
            .to_string(),
        )
        .unwrap();

        // Row 1: complete valid R2018 DXF -> PASS (exit 0)
        let valid_path = dir.path().join("valid.dxf");
        fs::write(&valid_path, r2018_line_dxf("0.0")).unwrap();
        assert_eq!(
            run(&[
                "check".to_string(),
                valid_path.to_string_lossy().to_string(),
                "--rules".to_string(),
                rules.to_string_lossy().to_string(),
            ]),
            0
        );

        // Row 2: start X corrupted to invalid string -> exit 2 (pending) citing handle, code 10, raw value, line number
        let bad_x_content = r2018_line_dxf("bad_x");
        let expected_line = bad_x_content.lines().position(|l| l == "bad_x").unwrap() + 1;
        let bad_x_path = dir.path().join("bad_x.dxf");
        fs::write(&bad_x_path, &bad_x_content).unwrap();
        let err = read_dxf(&bad_x_path).unwrap_err();
        assert!(err.contains("2F"), "missing handle in: {err}");
        assert!(
            err.contains("group code 10"),
            "missing group code in: {err}"
        );
        assert!(err.contains("bad_x"), "missing raw value in: {err}");
        assert!(
            err.contains(&format!("line {expected_line}")),
            "missing line {expected_line} in: {err}"
        );
        assert_eq!(
            run(&[
                "check".to_string(),
                bad_x_path.to_string_lossy().to_string(),
                "--rules".to_string(),
                rules.to_string_lossy().to_string(),
            ]),
            2
        );

        // Also reject NaN and inf in coordinate fields
        for nonfinite in ["NaN", "inf", "-inf"] {
            let p = dir.path().join(format!("{nonfinite}.dxf"));
            fs::write(&p, r2018_line_dxf(nonfinite)).unwrap();
            let e = read_dxf(&p).unwrap_err();
            assert!(e.contains("2F") && e.contains("group code 10"), "{e}");
        }

        // Row 3: truncated right after the LINE (missing ENDSEC and EOF) -> exit 2 (pending)
        let valid_text = r2018_line_dxf("0.0");
        let trunc_idx = valid_text.rfind("  0\nENDSEC").unwrap();
        let trunc_path = dir.path().join("truncated.dxf");
        fs::write(&trunc_path, &valid_text[..trunc_idx]).unwrap();
        let trunc_err = read_dxf(&trunc_path).unwrap_err();
        assert!(
            trunc_err.contains("ENDSEC") && trunc_err.contains("line"),
            "unexpected trunc err: {trunc_err}"
        );
        assert_eq!(
            run(&[
                "check".to_string(),
                trunc_path.to_string_lossy().to_string(),
                "--rules".to_string(),
                rules.to_string_lossy().to_string(),
            ]),
            2
        );
    }

    #[test]
    fn rejects_unpaired_lines_and_broken_section_block_seqend_framing() {
        let dir = TempDir::new().unwrap();

        // Omitted optional Z (30/31) on a valid 2D LINE still parses and passes
        let omitted_z = "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1032\n  9\n$INSUNITS\n 70\n4\n  0\nENDSEC\n\
  0\nSECTION\n  2\nENTITIES\n\
  0\nLINE\n  5\n2F\n  8\n0\n 10\n0.0\n 20\n0.0\n 11\n3000.0\n 21\n0.0\n\
  0\nENDSEC\n  0\nEOF\n";
        let p_z = dir.path().join("omitted_z.dxf");
        fs::write(&p_z, omitted_z).unwrap();
        let (doc_z, _) = read_dxf(&p_z).unwrap();
        assert_eq!(doc_z.modelspace_entities().len(), 1);

        // Unpaired trailing line (group code with missing value)
        let unpaired = "  0\nSECTION\n  2\nHEADER\n  0\nENDSEC\n 10\n";
        let p_unp = dir.path().join("unpaired.dxf");
        fs::write(&p_unp, unpaired).unwrap();
        let e = read_dxf(&p_unp).unwrap_err();
        assert!(e.contains("unpaired") && e.contains("line 7"), "{e}");

        // Missing EOF even when ENDSEC is present
        let no_eof = "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1032\n  0\nENDSEC\n";
        let p_no_eof = dir.path().join("no_eof.dxf");
        fs::write(&p_no_eof, no_eof).unwrap();
        assert!(read_dxf(&p_no_eof).unwrap_err().contains("EOF"));

        // Unclosed SECTION before another SECTION
        let nested_sec =
            "  0\nSECTION\n  2\nHEADER\n  0\nSECTION\n  2\nENTITIES\n  0\nENDSEC\n  0\nEOF\n";
        let p_nsec = dir.path().join("nested_sec.dxf");
        fs::write(&p_nsec, nested_sec).unwrap();
        assert!(read_dxf(&p_nsec).unwrap_err().contains("unclosed SECTION"));

        // Unclosed BLOCK missing ENDBLK
        let unclosed_blk =
            "  0\nSECTION\n  2\nBLOCKS\n  0\nBLOCK\n  5\n21\n  2\nB1\n  0\nENDSEC\n  0\nEOF\n";
        let p_ublk = dir.path().join("unclosed_blk.dxf");
        fs::write(&p_ublk, unclosed_blk).unwrap();
        assert!(read_dxf(&p_ublk).unwrap_err().contains("ENDBLK"));

        // Unclosed POLYLINE missing SEQEND
        let unclosed_poly = "  0\nSECTION\n  2\nENTITIES\n  0\nPOLYLINE\n  5\n40\n 66\n1\n  0\nVERTEX\n  5\n41\n 10\n0.0\n 20\n0.0\n  0\nENDSEC\n  0\nEOF\n";
        let p_upoly = dir.path().join("unclosed_poly.dxf");
        fs::write(&p_upoly, unclosed_poly).unwrap();
        assert!(read_dxf(&p_upoly).unwrap_err().contains("SEQEND"));

        // Unclosed INSERT(66=1) missing SEQEND
        let unclosed_ins = "  0\nSECTION\n  2\nENTITIES\n  0\nINSERT\n  5\n50\n  2\nB1\n 66\n1\n  0\nATTRIB\n  5\n51\n  1\nA\n  0\nENDSEC\n  0\nEOF\n";
        let p_uins = dir.path().join("unclosed_ins.dxf");
        fs::write(&p_uins, unclosed_ins).unwrap();
        assert!(read_dxf(&p_uins).unwrap_err().contains("SEQEND"));

        // Properly closed POLYLINE + INSERT(66=1) with SEQEND pass
        let closed_seq = "  0\nSECTION\n  2\nENTITIES\n\
  0\nPOLYLINE\n  5\n40\n 66\n1\n  0\nVERTEX\n  5\n41\n 10\n0.0\n 20\n0.0\n  0\nSEQEND\n  5\n42\n\
  0\nINSERT\n  5\n50\n  2\nB1\n 66\n1\n  0\nATTRIB\n  5\n51\n  1\nA\n  0\nSEQEND\n  5\n52\n\
  0\nENDSEC\n  0\nEOF\n";
        let p_cseq = dir.path().join("closed_seq.dxf");
        fs::write(&p_cseq, closed_seq).unwrap();
        let (doc_seq, _) = read_dxf(&p_cseq).unwrap();
        assert_eq!(doc_seq.modelspace_entities().len(), 2);

        // R20 (C5 & C8): ANSI_874 codepage maps to WINDOWS_874, and padded 102 braces
        // are skipped by find_chunk_handle so error context reports the real entity handle.
        assert_eq!(encoding_for_codepage("ANSI_874"), encoding_rs::WINDOWS_874);
        let padded_102_bad = "  0\nSECTION\n  2\nENTITIES\n\
  0\nLINE\n102\n {APP\n  5\nDECOY\n102\n }\n  5\nREAL55\n  8\n0\n 10\nBAD_FLOAT\n 20\n0\n 11\n10\n 21\n0\n\
  0\nENDSEC\n  0\nEOF\n";
        let p_pad = dir.path().join("padded_102.dxf");
        fs::write(&p_pad, padded_102_bad).unwrap();
        let err_pad = read_dxf(&p_pad).unwrap_err();
        assert!(
            err_pad.contains("REAL55") && !err_pad.contains("DECOY"),
            "{err_pad}"
        );
    }
}
