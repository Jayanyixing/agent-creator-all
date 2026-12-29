use flate2::{Decompress, FlushDecompress, Status};
use indexmap::IndexMap;
use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::OnceLock;

const MIN_LAYERS: usize = 8;
const MIN_GROUPS: usize = 3;

const BIG_KEYS: &[[u8; 4]] = &[
    *b"Alph", *b"FELS", *b"FEid", *b"FMsk", *b"FXid", *b"LMsk", *b"Layr", *b"Lr16", *b"Lr32",
    *b"Mt16", *b"Mt32", *b"Mtrn", *b"PxSD", *b"artd", *b"cinf", *b"extd", *b"extn", *b"lnk2",
    *b"lnk3", *b"lnkE", *b"pths",
];

// MacRoman high-byte table (0x80..=0xFF) matching Python's `macroman` codec.
#[rustfmt::skip]
const MACROMAN_HIGH: [char; 128] = [
    '\u{00C4}', '\u{00C5}', '\u{00C7}', '\u{00C9}', '\u{00D1}', '\u{00D6}', '\u{00DC}', '\u{00E1}',
    '\u{00E0}', '\u{00E2}', '\u{00E4}', '\u{00E3}', '\u{00E5}', '\u{00E7}', '\u{00E9}', '\u{00E8}',
    '\u{00EA}', '\u{00EB}', '\u{00ED}', '\u{00EC}', '\u{00EE}', '\u{00EF}', '\u{00F1}', '\u{00F3}',
    '\u{00F2}', '\u{00F4}', '\u{00F6}', '\u{00F5}', '\u{00FA}', '\u{00F9}', '\u{00FB}', '\u{00FC}',
    '\u{2020}', '\u{00B0}', '\u{00A2}', '\u{00A3}', '\u{00A7}', '\u{2022}', '\u{00B6}', '\u{00DF}',
    '\u{00AE}', '\u{00A9}', '\u{2122}', '\u{00B4}', '\u{00A8}', '\u{2260}', '\u{00C6}', '\u{00D8}',
    '\u{221E}', '\u{00B1}', '\u{2264}', '\u{2265}', '\u{00A5}', '\u{00B5}', '\u{2202}', '\u{2211}',
    '\u{220F}', '\u{03C0}', '\u{222B}', '\u{00AA}', '\u{00BA}', '\u{03A9}', '\u{00E6}', '\u{00F8}',
    '\u{00BF}', '\u{00A1}', '\u{00AC}', '\u{221A}', '\u{0192}', '\u{2248}', '\u{2206}', '\u{00AB}',
    '\u{00BB}', '\u{2026}', '\u{00A0}', '\u{00C0}', '\u{00C3}', '\u{00D5}', '\u{0152}', '\u{0153}',
    '\u{2013}', '\u{2014}', '\u{201C}', '\u{201D}', '\u{2018}', '\u{2019}', '\u{00F7}', '\u{25CA}',
    '\u{00FF}', '\u{0178}', '\u{2044}', '\u{20AC}', '\u{2039}', '\u{203A}', '\u{FB01}', '\u{FB02}',
    '\u{2021}', '\u{00B7}', '\u{201A}', '\u{201E}', '\u{2030}', '\u{00C2}', '\u{00CA}', '\u{00C1}',
    '\u{00CB}', '\u{00C8}', '\u{00CD}', '\u{00CE}', '\u{00CF}', '\u{00CC}', '\u{00D3}', '\u{00D4}',
    '\u{F8FF}', '\u{00D2}', '\u{00DA}', '\u{00DB}', '\u{00D9}', '\u{0131}', '\u{02C6}', '\u{02DC}',
    '\u{00AF}', '\u{02D8}', '\u{02D9}', '\u{02DA}', '\u{00B8}', '\u{02DD}', '\u{02DB}', '\u{02C7}',
];

fn decode_macroman(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b < 0x80 {
            out.push(b as char);
        } else {
            out.push(MACROMAN_HIGH[(b - 0x80) as usize]);
        }
    }
    out
}

fn default_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(图层|layer|圖層|形状|shape|rectangle|矩形|ellipse|椭圆|group|组)\s*\d+$|(拷贝|copy|副本)(\s*\d+)?$",
        )
        .unwrap()
    })
}

fn generative_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)generative|生成式|firefly|midjourney|stable ?diffusion|dall[- ]?e|\bai\b")
            .unwrap()
    })
}

fn generative_default_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(generative (fill|expand)|生成式(填充|扩展)|生成填充|生成扩展)(\s*\d+)?(\s*(copy|拷贝|副本)(\s*\d+)?)?$")
            .unwrap()
    })
}

fn placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)lorem ipsum|在此输入|输入文字|your text here|placeholder|标题文字")
            .unwrap()
    })
}

fn guide_grid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)参考线|网格|guide|grid").unwrap())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayerKind {
    Group,
    Type,
    SmartObject,
    Shape,
    Adjustment,
    Pixel,
}

#[derive(Debug, Clone)]
struct RawLayerRecord {
    top: i32,
    left: i32,
    bottom: i32,
    right: i32,
    opacity: u8,
    clipping: u8,
    zero_fill: bool,
    has_effects: bool,
    visible: bool,
    pixel_data_irrelevant: bool,
    has_mask: bool,
    name: String,
    divider: Option<u32>,
    is_type: bool,
    type_text: Option<String>,
    is_smart_object: bool,
    has_vector: bool,
    has_fill: bool,
    has_adjustment: bool,
}

#[derive(Debug, Clone)]
struct LayerNode {
    name: String,
    kind: LayerKind,
    top: i32,
    left: i32,
    bottom: i32,
    right: i32,
    width: i64,
    height: i64,
    opacity: u8,
    clipping: u8,
    zero_fill: bool,
    has_effects: bool,
    visible: bool,
    has_mask: bool,
    type_text: Option<String>,
    children: Vec<LayerNode>,
}

#[derive(Debug)]
struct ParsedPsd {
    width: u32,
    height: u32,
    depth: u16,
    color_mode: &'static str,
    layers: Vec<LayerNode>,
}

#[derive(Debug, Serialize)]
struct Counts {
    layers: usize,
    groups: usize,
    text: usize,
    smart_objects: usize,
    adjustments: usize,
    masked: usize,
}

const AUDIT_SCOPE: &str = "layer_inventory_and_min_container";

#[derive(Debug, Serialize)]
pub struct AuditReport {
    file: String,
    size_px: [u32; 2],
    color_mode: String,
    depth: u16,
    audit_scope: &'static str,
    photoshop_reopen_required: bool,
    counts: Counts,
    top_level: Vec<String>,
    fail: Vec<String>,
    warn: Vec<String>,
}

fn is_big_key(key: &[u8; 4]) -> bool {
    BIG_KEYS.contains(key)
}

fn color_mode_name(code: u16) -> Result<&'static str, String> {
    match code {
        0 => Ok("BITMAP"),
        1 => Ok("GRAYSCALE"),
        2 => Ok("INDEXED"),
        3 => Ok("RGB"),
        4 => Ok("CMYK"),
        7 => Ok("MULTICHANNEL"),
        8 => Ok("DUOTONE"),
        9 => Ok("LAB"),
        other => Err(format!("Invalid PSD color mode: {other}")),
    }
}

fn read_exact_arr<R: Read, const N: usize>(r: &mut R) -> Result<[u8; N], String> {
    let mut buf = [0u8; N];
    r.read_exact(&mut buf)
        .map_err(|e| format!("Unexpected EOF while reading PSD: {e}"))?;
    Ok(buf)
}

fn read_u16_be<R: Read>(r: &mut R) -> Result<u16, String> {
    Ok(u16::from_be_bytes(read_exact_arr::<R, 2>(r)?))
}

fn read_i16_be<R: Read>(r: &mut R) -> Result<i16, String> {
    Ok(i16::from_be_bytes(read_exact_arr::<R, 2>(r)?))
}

fn read_u32_be<R: Read>(r: &mut R) -> Result<u32, String> {
    Ok(u32::from_be_bytes(read_exact_arr::<R, 4>(r)?))
}

fn read_i32_be<R: Read>(r: &mut R) -> Result<i32, String> {
    Ok(i32::from_be_bytes(read_exact_arr::<R, 4>(r)?))
}

fn read_u64_be<R: Read>(r: &mut R) -> Result<u64, String> {
    Ok(u64::from_be_bytes(read_exact_arr::<R, 8>(r)?))
}

fn read_len_by_version<R: Read>(r: &mut R, version: u16) -> Result<u64, String> {
    if version == 2 {
        read_u64_be(r)
    } else {
        Ok(u64::from(read_u32_be(r)?))
    }
}

fn seek_forward<R: Seek>(r: &mut R, delta: u64, limit: u64) -> Result<u64, String> {
    let cur = r
        .stream_position()
        .map_err(|e| format!("Failed to query stream position: {e}"))?;
    let target = cur
        .checked_add(delta)
        .ok_or_else(|| "PSD section length overflow".to_string())?;
    if target > limit {
        return Err(format!(
            "PSD section truncated (need offset {target}, limit {limit})"
        ));
    }
    r.seek(SeekFrom::Start(target))
        .map_err(|e| format!("Failed to seek in PSD: {e}"))?;
    Ok(target)
}

fn decode_utf16be(bytes: &[u8]) -> Result<String, String> {
    if !bytes.len().is_multiple_of(2) {
        return Err("Odd byte length for UTF-16BE string".to_string());
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_be_bytes(c))
        .collect();
    let s = String::from_utf16_lossy(&units);
    Ok(s.trim_end_matches('\0').to_string())
}

fn read_unicode_string(cur: &mut Cursor<&[u8]>) -> Result<String, String> {
    let char_count = read_u32_be(cur)? as usize;
    let byte_len = char_count
        .checked_mul(2)
        .ok_or_else(|| "Unicode string length overflow".to_string())?;
    let pos = cur.position() as usize;
    let slice = *cur.get_ref();
    let end = pos
        .checked_add(byte_len)
        .ok_or_else(|| "Unicode string range overflow".to_string())?;
    if end > slice.len() {
        return Err("Truncated UTF-16BE string".to_string());
    }
    cur.set_position(end as u64);
    decode_utf16be(&slice[pos..end])
}

fn read_desc_key<'a>(cur: &mut Cursor<&'a [u8]>) -> Result<&'a [u8], String> {
    let raw_len = read_u32_be(cur)? as usize;
    let len = if raw_len == 0 { 4 } else { raw_len };
    let pos = cur.position() as usize;
    let slice = *cur.get_ref();
    let end = pos
        .checked_add(len)
        .ok_or_else(|| "Descriptor key overflow".to_string())?;
    if end > slice.len() {
        return Err("Truncated descriptor key".to_string());
    }
    cur.set_position(end as u64);
    Ok(&slice[pos..end])
}

fn skip_cur(cur: &mut Cursor<&[u8]>, n: usize) -> Result<(), String> {
    let pos = cur.position() as usize;
    let end = pos
        .checked_add(n)
        .ok_or_else(|| "Descriptor skip overflow".to_string())?;
    if end > cur.get_ref().len() {
        return Err("Truncated descriptor payload".to_string());
    }
    cur.set_position(end as u64);
    Ok(())
}

fn descriptor_header<'a>(cur: &mut Cursor<&'a [u8]>) -> Result<(&'a [u8], u32), String> {
    let _name = read_unicode_string(cur)?;
    let class_id = read_desc_key(cur)?;
    let count = read_u32_be(cur)?;
    if count > 100_000 {
        return Err("Unreasonable descriptor item count".to_string());
    }
    Ok((class_id, count))
}

/// Only the effect's own enable flag and opacity apply. An individual
/// gradient stop at 0% does not make the whole effect transparent.
fn effect_enabled(cur: &mut Cursor<&[u8]>, kind: &[u8; 4]) -> Result<bool, String> {
    if !matches!(kind, b"Objc" | b"GlbO") {
        skip_or_scan_descriptor_value(cur, kind, 2)?;
        return Ok(false);
    }
    let (class, count) = descriptor_header(cur)?;
    let mut enabled = false;
    let mut transparent = false;
    for _ in 0..count {
        let key = read_desc_key(cur)?;
        let kind = read_exact_arr::<_, 4>(cur)?;
        match (key, &kind) {
            (b"enab", b"bool") => enabled = read_exact_arr::<_, 1>(cur)?[0] != 0,
            (b"Opct", b"UntF") => {
                let unit = read_exact_arr::<_, 4>(cur)?;
                let value = f64::from_be_bytes(read_exact_arr(cur)?);
                transparent = &unit == b"#Prc" && value == 0.;
            }
            (b"Opct", b"doub") => transparent = f64::from_be_bytes(read_exact_arr(cur)?) == 0.,
            (b"Opct", b"long") => transparent = read_i32_be(cur)? == 0,
            _ => {
                skip_or_scan_descriptor_value(cur, &kind, 3)?;
            }
        }
    }
    Ok(enabled
        && !transparent
        && matches!(
            class,
            b"DrSh"
                | b"IrSh"
                | b"OrGl"
                | b"IrGl"
                | b"SoFi"
                | b"GrFl"
                | b"patternFill"
                | b"FrFX"
                | b"ebbl"
                | b"ChFX"
        ))
}

fn enabled_effects(data: &[u8]) -> Result<bool, String> {
    let mut cur = Cursor::new(data);
    skip_cur(&mut cur, 8)?; // DescriptorBlock2 version and data version
    let (_, count) = descriptor_header(&mut cur)?;
    let mut master = false;
    let mut singles = HashSet::new();
    let mut replaced = HashSet::new();
    let mut any_multi = false;
    for _ in 0..count {
        let key = read_desc_key(&mut cur)?;
        let kind = read_exact_arr::<_, 4>(&mut cur)?;
        if key == b"masterFXSwitch" && &kind == b"bool" {
            master = read_exact_arr::<_, 1>(&mut cur)?[0] != 0;
        } else if &kind == b"VlLs" {
            // A list replaces its single counterpart even when empty or
            // entirely disabled, regardless of the serialized key order.
            let single = match key {
                b"dropShadowMulti" => Some(b"DrSh"),
                b"innerShadowMulti" => Some(b"IrSh"),
                b"solidFillMulti" => Some(b"SoFi"),
                b"gradientFillMulti" => Some(b"GrFl"),
                b"frameFXMulti" => Some(b"FrFX"),
                _ => None,
            };
            if let Some(single) = single {
                replaced.insert(single.as_slice());
            }
            let len = read_u32_be(&mut cur)?;
            if len > 100_000 {
                return Err("Unreasonable effect list length".to_string());
            }
            for _ in 0..len {
                let item = read_exact_arr::<_, 4>(&mut cur)?;
                any_multi |= effect_enabled(&mut cur, &item)?;
            }
        } else if effect_enabled(&mut cur, &kind)? {
            singles.insert(key);
        }
    }
    Ok(master && (any_multi || !singles.is_subset(&replaced)))
}

/// Parse a Photoshop Action Descriptor and extract `b"Txt "` string value if present.
fn parse_descriptor_for_txt(
    cur: &mut Cursor<&[u8]>,
    depth: usize,
) -> Result<Option<String>, String> {
    if depth > 64 {
        return Err("Descriptor recursion limit exceeded".to_string());
    }
    let (_, num_items) = descriptor_header(cur)?;
    let mut found_txt: Option<String> = None;
    for _ in 0..num_items {
        let key = read_desc_key(cur)?;
        let os_type = read_exact_arr::<_, 4>(cur)?;
        if key == b"Txt " && &os_type == b"TEXT" {
            let text = read_unicode_string(cur)?;
            found_txt = Some(text);
            // We already extracted top-level Txt; no need to parse huge EngineData after it.
            if depth == 0 {
                return Ok(found_txt);
            }
        } else {
            let nested = skip_or_scan_descriptor_value(cur, &os_type, depth + 1)?;
            if found_txt.is_none() && depth > 0 && nested.is_some() {
                found_txt = nested;
            }
        }
    }
    Ok(found_txt)
}

fn skip_or_scan_descriptor_value(
    cur: &mut Cursor<&[u8]>,
    os_type: &[u8; 4],
    depth: usize,
) -> Result<Option<String>, String> {
    if depth > 64 {
        return Err("Descriptor recursion limit exceeded".to_string());
    }
    match os_type {
        b"TEXT" => {
            let _ = read_unicode_string(cur)?;
        }
        b"Objc" | b"GlbO" => {
            let _ = parse_descriptor_for_txt(cur, depth)?;
        }
        b"VlLs" | b"obj " => {
            let count = read_u32_be(cur)?;
            if count > 100_000 {
                return Err("Unreasonable descriptor list length".to_string());
            }
            for _ in 0..count {
                let item_type = read_exact_arr::<_, 4>(cur)?;
                let _ = skip_or_scan_descriptor_value(cur, &item_type, depth + 1)?;
            }
        }
        b"doub" | b"comp" => skip_cur(cur, 8)?,
        b"UntF" => skip_cur(cur, 12)?,
        b"long" | b"Idnt" | b"indx" => skip_cur(cur, 4)?,
        b"bool" => skip_cur(cur, 1)?,
        b"enum" => {
            let _ = read_desc_key(cur)?;
            let _ = read_desc_key(cur)?;
        }
        b"tdta" | b"alis" | b"Pth " => {
            let len = read_u32_be(cur)? as usize;
            skip_cur(cur, len)?;
        }
        b"type" | b"GlbC" | b"Clss" => {
            let _ = read_unicode_string(cur)?;
            let _ = read_desc_key(cur)?;
        }
        b"prop" => {
            let _ = read_unicode_string(cur)?;
            let _ = read_desc_key(cur)?;
            let _ = read_desc_key(cur)?;
        }
        b"Enmr" => {
            let _ = read_unicode_string(cur)?;
            let _ = read_desc_key(cur)?;
            let _ = read_desc_key(cur)?;
            let _ = read_desc_key(cur)?;
        }
        b"rele" => {
            let _ = read_unicode_string(cur)?;
            let _ = read_desc_key(cur)?;
            skip_cur(cur, 4)?;
        }
        b"name" => {
            let _ = read_unicode_string(cur)?;
            let _ = read_desc_key(cur)?;
            let _ = read_unicode_string(cur)?;
        }
        b"UnFl" => {
            skip_cur(cur, 4)?; // unit
            let count = read_u32_be(cur)? as usize;
            let bytes = count
                .checked_mul(8)
                .ok_or_else(|| "UnFl count overflow".to_string())?;
            skip_cur(cur, bytes)?;
        }
        b"ObAr" => {
            let _item_count = read_u32_be(cur)?;
            let _name = read_unicode_string(cur)?;
            let _class_id = read_desc_key(cur)?;
            let prop_count = read_u32_be(cur)?;
            if prop_count > 100_000 {
                return Err("Unreasonable ObAr property count".to_string());
            }
            for _ in 0..prop_count {
                let _key = read_desc_key(cur)?;
                let item_type = read_exact_arr::<_, 4>(cur)?;
                let _ = skip_or_scan_descriptor_value(cur, &item_type, depth + 1)?;
            }
        }
        _ => {
            return Err(format!("Unsupported descriptor OSType: {os_type:?}"));
        }
    }
    Ok(None)
}

fn parse_tysh_text(data: &[u8]) -> Option<String> {
    let mut cur = Cursor::new(data);
    // version (2) + 6*f64 transform (48) + text_version (2) + descriptor_version (4) = 56 bytes
    let _version = read_u16_be(&mut cur).ok()?;
    skip_cur(&mut cur, 48).ok()?;
    let _text_version = read_u16_be(&mut cur).ok()?;
    let _descriptor_version = read_u32_be(&mut cur).ok()?;
    parse_descriptor_for_txt(&mut cur, 0).ok().flatten()
}

fn is_vector_tag(key: &[u8; 4]) -> bool {
    matches!(key, b"vogk" | b"vmsk" | b"vsms" | b"vstk" | b"vscg")
}

fn is_fill_tag(key: &[u8; 4]) -> bool {
    matches!(key, b"SoCo" | b"GdFl" | b"PtFl")
}

fn is_adjustment_tag(key: &[u8; 4]) -> bool {
    matches!(
        key,
        b"brit"
            | b"CgEd"
            | b"curv"
            | b"expA"
            | b"levl"
            | b"vibA"
            | b"hue2"
            | b"hue "
            | b"blnc"
            | b"blwh"
            | b"phfl"
            | b"mixr"
            | b"clrL"
            | b"nvrt"
            | b"post"
            | b"thrs"
            | b"selc"
            | b"grdm"
    )
}

fn align_up(n: u64, align: u64) -> u64 {
    if align <= 1 {
        return n;
    }
    let rem = n % align;
    if rem == 0 {
        n
    } else {
        n.saturating_add(align - rem)
    }
}

fn parse_layer_record<R: Read + Seek>(
    r: &mut R,
    version: u16,
    layer_info_end: u64,
) -> Result<(RawLayerRecord, u64), String> {
    let top = read_i32_be(r)?;
    let left = read_i32_be(r)?;
    let bottom = read_i32_be(r)?;
    let right = read_i32_be(r)?;
    let num_channels = read_u16_be(r)? as usize;

    let mut total_channel_bytes: u64 = 0;
    for _ in 0..num_channels {
        let _channel_id = read_i16_be(r)?;
        let ch_len = read_len_by_version(r, version)?;
        total_channel_bytes = total_channel_bytes
            .checked_add(ch_len)
            .ok_or_else(|| "Channel length overflow".to_string())?;
    }

    let sig = read_exact_arr::<R, 4>(r)?;
    if &sig != b"8BIM" {
        return Err(format!("Invalid layer blend signature: {sig:?}"));
    }
    let _blend_mode = read_exact_arr::<R, 4>(r)?;
    let opacity = read_exact_arr::<R, 1>(r)?[0];
    let clipping = read_exact_arr::<R, 1>(r)?[0];
    let flags = read_exact_arr::<R, 1>(r)?[0];
    let _filler = read_exact_arr::<R, 1>(r)?[0];

    let visible = (flags & 0x02) == 0;
    let pixel_data_irrelevant = (flags & 0x10) != 0;

    let extra_len = read_u32_be(r)? as u64;
    let cur_pos = r
        .stream_position()
        .map_err(|e| format!("Failed to get position: {e}"))?;
    let extra_end = cur_pos
        .checked_add(extra_len)
        .ok_or_else(|| "Layer extra data length overflow".to_string())?;
    if extra_end > layer_info_end {
        return Err(format!(
            "Layer extra data exceeds layer info section ({extra_end} > {layer_info_end})"
        ));
    }
    if extra_len > 256 * 1024 * 1024 {
        return Err(format!("Layer extra data unreasonably large: {extra_len}"));
    }

    let mut extra = vec![0u8; extra_len as usize];
    r.read_exact(&mut extra)
        .map_err(|e| format!("Failed to read layer extra data: {e}"))?;

    let mut cur = Cursor::new(extra.as_slice());

    // 1. Layer mask data
    let mask_data_len = read_u32_be(&mut cur)? as usize;
    let mut has_mask = mask_data_len > 0;
    skip_cur(&mut cur, mask_data_len)?;

    // 2. Layer blending ranges
    let blending_ranges_len = read_u32_be(&mut cur)? as usize;
    skip_cur(&mut cur, blending_ranges_len)?;

    // 3. Layer name (Pascal string padded to multiple of 4 bytes)
    let name_len = read_exact_arr::<_, 1>(&mut cur)?[0] as usize;
    let name_start = cur.position() as usize;
    let name_end = name_start
        .checked_add(name_len)
        .ok_or_else(|| "Layer name length overflow".to_string())?;
    if name_end > extra.len() {
        return Err("Truncated layer Pascal name".to_string());
    }
    let mut name = decode_macroman(&extra[name_start..name_end]);
    let padded_total = ((1 + name_len) + 3) & !3;
    let pad = padded_total - (1 + name_len);
    cur.set_position(name_end as u64);
    if (cur.position() as usize) + pad <= extra.len() {
        cur.set_position(cur.position() + pad as u64);
    }

    // 4. Additional Layer Information tagged blocks
    let mut lsct_divider: Option<u32> = None;
    let mut lsdk_divider: Option<u32> = None;
    let mut zero_fill = false;
    let mut effects = [None; 3];
    let mut is_type = false;
    let mut type_text: Option<String> = None;
    let mut is_smart_object = false;
    let mut has_vector = false;
    let mut has_fill = false;
    let mut has_adjustment = false;

    while (cur.position() as usize) + 8 <= extra.len() {
        let pos = cur.position() as usize;
        let bsig = &extra[pos..pos + 4];
        if bsig != b"8BIM" && bsig != b"8B64" {
            break;
        }
        let mut key = [0u8; 4];
        key.copy_from_slice(&extra[pos + 4..pos + 8]);
        cur.set_position((pos + 8) as u64);

        let block_len = if version == 2 && is_big_key(&key) {
            if (cur.position() as usize) + 8 > extra.len() {
                break;
            }
            read_u64_be(&mut cur)?
        } else {
            if (cur.position() as usize) + 4 > extra.len() {
                break;
            }
            u64::from(read_u32_be(&mut cur)?)
        };

        let data_start = cur.position() as usize;
        let data_end = data_start
            .checked_add(block_len as usize)
            .ok_or_else(|| "Tagged block length overflow".to_string())?;
        if data_end > extra.len() {
            return Err("Truncated additional layer info block".to_string());
        }
        let payload = &extra[data_start..data_end];

        match &key {
            b"luni" => {
                let mut lcur = Cursor::new(payload);
                if let Ok(unicode_name) = read_unicode_string(&mut lcur) {
                    name = unicode_name;
                }
            }
            b"lsct" => {
                if payload.len() >= 4 {
                    lsct_divider = Some(u32::from_be_bytes([
                        payload[0], payload[1], payload[2], payload[3],
                    ]));
                }
            }
            b"lsdk" => {
                if payload.len() >= 4 {
                    lsdk_divider = Some(u32::from_be_bytes([
                        payload[0], payload[1], payload[2], payload[3],
                    ]));
                }
            }
            b"iOpa" => zero_fill = payload.first() == Some(&0),
            // Match psd-tools' descriptor precedence, independent of file order.
            // A legacy lrFX block alone does not establish visible effects.
            b"lfx2" => effects[0] = Some(payload),
            b"lmfx" => effects[1] = Some(payload),
            b"lfxs" => effects[2] = Some(payload),
            b"TySh" => {
                is_type = true;
                if let Some(txt) = parse_tysh_text(payload) {
                    type_text = Some(txt);
                }
            }
            b"tySh" => {
                is_type = true;
            }
            b"SoLd" | b"SoLE" | b"PlLd" | b"plLd" => {
                is_smart_object = true;
            }
            b"LMsk" | b"lmsk" => {
                has_mask = true;
            }
            k if is_vector_tag(k) => {
                has_vector = true;
            }
            k if is_fill_tag(k) => {
                has_fill = true;
            }
            k if is_adjustment_tag(k) => {
                has_adjustment = true;
            }
            _ => {}
        }

        // Advance past payload; tolerate both unpadded (padding=1 as in psd-tools)
        // and 2-byte/4-byte aligned blocks emitted by Photoshop.
        let mut next_pos = data_end;
        if next_pos < extra.len() {
            let has_sig_at = |p: usize| -> bool {
                p + 4 <= extra.len() && (&extra[p..p + 4] == b"8BIM" || &extra[p..p + 4] == b"8B64")
            };
            if !has_sig_at(next_pos) {
                let even = data_start + align_up(block_len, 2) as usize;
                let quad = data_start + align_up(block_len, 4) as usize;
                if even <= extra.len() && has_sig_at(even) {
                    next_pos = even;
                } else if quad <= extra.len() && has_sig_at(quad) {
                    next_pos = quad;
                }
            }
        }
        cur.set_position(next_pos as u64);
    }

    let divider = lsdk_divider.or(lsct_divider);

    Ok((
        RawLayerRecord {
            top,
            left,
            bottom,
            right,
            opacity,
            clipping,
            zero_fill,
            has_effects: zero_fill
                && effects
                    .into_iter()
                    .flatten()
                    .find_map(|block| enabled_effects(block).ok())
                    .unwrap_or(false),
            visible,
            pixel_data_irrelevant,
            has_mask,
            name,
            divider,
            is_type,
            type_text,
            is_smart_object,
            has_vector,
            has_fill,
            has_adjustment,
        },
        total_channel_bytes,
    ))
}

fn parse_layer_info_body<R: Read + Seek>(
    r: &mut R,
    version: u16,
    layer_info_end: u64,
) -> Result<Vec<RawLayerRecord>, String> {
    let pos = r
        .stream_position()
        .map_err(|e| format!("Failed to get position: {e}"))?;
    if pos == layer_info_end {
        return Ok(Vec::new());
    }
    if pos + 2 > layer_info_end {
        return Err(format!(
            "Truncated layer count in Layer Info section ({} > {layer_info_end})",
            pos + 2
        ));
    }
    let raw_count = read_i16_be(r)?;
    let num_layers = usize::from(raw_count.unsigned_abs());
    let mut records = Vec::with_capacity(num_layers);
    let mut all_channel_bytes: u64 = 0;

    for _ in 0..num_layers {
        let (rec, ch_bytes) = parse_layer_record(r, version, layer_info_end)?;
        all_channel_bytes = all_channel_bytes
            .checked_add(ch_bytes)
            .ok_or_else(|| "Total channel bytes overflow".to_string())?;
        records.push(rec);
    }

    // Validate channel pixel data fits inside Layer Info without reading a single pixel byte!
    let after_records = r
        .stream_position()
        .map_err(|e| format!("Failed to get position: {e}"))?;
    let expected_min_end = after_records
        .checked_add(all_channel_bytes)
        .ok_or_else(|| "Channel image data range overflow".to_string())?;
    if expected_min_end > layer_info_end {
        return Err(format!(
            "Layer channel data truncated ({expected_min_end} > {layer_info_end})"
        ));
    }

    // Jump straight over all channel pixel data to the end of Layer Info!
    r.seek(SeekFrom::Start(layer_info_end))
        .map_err(|e| format!("Failed to seek past channel pixel data: {e}"))?;

    Ok(records)
}

struct PsdHeaderMeta {
    version: u16,
    channels: u16,
    width: u32,
    height: u32,
    depth: u16,
}

// Stream into a fixed buffer. A short read alone cannot prove that zlib consumed
// the end marker and checksum, even when the expected pixel count was reached.
fn validate_zip<R: Read>(r: &mut R, expected: u64) -> Result<(), String> {
    let mut decoder = Decompress::new(true);
    let mut input = [0u8; 32 * 1024];
    let mut output = [0u8; 32 * 1024];
    let (mut start, mut end) = (0, 0);
    loop {
        if start == end {
            end = r.read(&mut input).map_err(|e| e.to_string())?;
            start = 0;
        }
        let (before_in, before_out) = (decoder.total_in(), decoder.total_out());
        let status = decoder
            .decompress(&input[start..end], &mut output, FlushDecompress::None)
            .map_err(|e| format!("Invalid zlib header or ZIP Image Data stream: {e}"))?;
        let used = (decoder.total_in() - before_in) as usize;
        start += used;
        let size = decoder.total_out();
        if size > expected || status == Status::StreamEnd {
            return if size == expected {
                Ok(())
            } else {
                Err(format!(
                    "Invalid ZIP Image Data size: {size} bytes, expected {expected}"
                ))
            };
        }
        if used == 0 && size == before_out {
            return Err("Truncated ZIP Image Data stream".into());
        }
    }
}

// Check each PackBits row independently. Length totals cannot detect a
// corrupted run, and literal bytes may straddle our fixed input buffer.
fn validate_rle_row(
    r: &mut impl Read,
    mut encoded: usize,
    expected: u64,
    buf: &mut [u8],
) -> Result<(), String> {
    let mut decoded = 0u64;
    let mut skip = 0usize;
    while encoded > 0 {
        let n = encoded.min(buf.len());
        r.read_exact(&mut buf[..n])
            .map_err(|e| format!("Truncated RLE Image Data: {e}"))?;
        encoded -= n;
        let mut i = skip.min(n);
        skip -= i;
        while i < n {
            let header = buf[i];
            i += 1;
            let (literal, run) = match header {
                0..=127 => (usize::from(header) + 1, u64::from(header) + 1),
                128 => continue,
                129..=255 => (1, 257 - u64::from(header)),
            };
            decoded += run;
            if decoded > expected {
                return Err("Invalid RLE Image Data: scanline exceeds expected width".into());
            }
            let available = literal.min(n - i);
            i += available;
            skip = literal - available;
        }
    }
    if skip != 0 || decoded != expected {
        return Err(format!("Invalid RLE Image Data: incomplete scanline ({decoded} decoded bytes, expected {expected})"));
    }
    Ok(())
}

fn validate_image_data_section<R: Read + Seek>(
    r: &mut R,
    meta: &PsdHeaderMeta,
    image_data_start: u64,
    file_len: u64,
) -> Result<(), String> {
    let PsdHeaderMeta {
        version,
        channels,
        width,
        height,
        depth,
    } = *meta;
    r.seek(SeekFrom::Start(image_data_start))
        .map_err(|e| format!("Failed to seek to Image Data section: {e}"))?;

    let remaining = file_len
        .checked_sub(image_data_start)
        .ok_or_else(|| "Image Data section offset exceeds file length".to_string())?;
    if remaining < 2 {
        return Err(format!(
            "Missing or truncated PSD Image Data section at offset {image_data_start} (remaining {remaining} bytes, need at least 2-byte compression marker)"
        ));
    }

    let compression = read_u16_be(r)?;
    let payload_len = remaining - 2;

    let row_bits = u64::from(width)
        .checked_mul(u64::from(depth))
        .ok_or_else(|| "Composite row bit-width overflow".to_string())?;
    let row_bytes = row_bits
        .checked_add(7)
        .ok_or_else(|| "Composite row byte-width overflow".to_string())?
        / 8;
    let expected_bytes = u64::from(channels)
        .checked_mul(u64::from(height))
        .and_then(|v| v.checked_mul(row_bytes))
        .ok_or_else(|| "Composite image size overflow".to_string())?;
    match compression {
        // 0 = Raw uncompressed composite image data
        0 => {
            if payload_len < expected_bytes {
                return Err(format!(
                    "Truncated Raw Image Data section: found {payload_len} bytes, expected at least {expected_bytes} bytes ({channels}ch x {width}x{height} @ {depth}-bit)"
                ));
            }
        }
        // 1 = RLE (PackBits) compressed composite image data
        1 => {
            let num_scanlines = u64::from(channels)
                .checked_mul(u64::from(height))
                .ok_or_else(|| "RLE scanline count overflow".to_string())?;
            let entry_bytes: u64 = if version == 2 { 4 } else { 2 };
            let table_bytes = num_scanlines
                .checked_mul(entry_bytes)
                .ok_or_else(|| "RLE scanline table size overflow".to_string())?;
            if payload_len < table_bytes {
                return Err(format!(
                    "Truncated RLE scanline byte-count table in Image Data section: found {payload_len} bytes, need {table_bytes} bytes for {num_scanlines} scanlines"
                ));
            }

            // Read the table in batches. Never allocate from a file-supplied row length.
            let mut table = [0u8; 16384];
            let mut bytes = [0u8; 32768];
            let mut table_pos = image_data_start + 2;
            let mut pixel_pos = table_pos + table_bytes;
            let mut left = table_bytes;
            while left > 0 {
                let n = left.min(table.len() as u64) as usize;
                r.seek(SeekFrom::Start(table_pos))
                    .map_err(|e| e.to_string())?;
                r.read_exact(&mut table[..n])
                    .map_err(|e| format!("Truncated RLE scanline table: {e}"))?;
                table_pos += n as u64;
                left -= n as u64;
                r.seek(SeekFrom::Start(pixel_pos))
                    .map_err(|e| e.to_string())?;
                for item in table[..n].chunks_exact(entry_bytes as usize) {
                    let len = item.iter().fold(0usize, |a, &b| (a << 8) | usize::from(b));
                    if len as u64 > file_len - pixel_pos {
                        return Err(
                            "Truncated RLE Image Data: scanline exceeds remaining file length"
                                .into(),
                        );
                    }
                    validate_rle_row(r, len, row_bytes, &mut bytes)?;
                    pixel_pos += len as u64;
                }
            }
        }
        // 2 = ZIP without prediction, 3 = ZIP with prediction
        2 | 3 => validate_zip(r, expected_bytes)?,
        other => {
            return Err(format!(
                "Invalid PSD Image Data compression method: {other} (expected 0..=3)"
            ));
        }
    }

    Ok(())
}

const MAX_GROUP_DEPTH: usize = 128;

fn build_layer_tree(records: Vec<RawLayerRecord>) -> Result<Vec<LayerNode>, String> {
    // Match psd-tools PSDImage._unmatched_dividers
    let mut opened: Vec<usize> = Vec::new();
    let mut unmatched: HashSet<usize> = HashSet::new();
    for (idx, rec) in records.iter().enumerate() {
        match rec.divider {
            Some(3) => opened.push(idx),
            Some(1 | 2) => {
                if opened.pop().is_none() {
                    unmatched.insert(idx);
                }
            }
            _ => {}
        }
    }
    for idx in opened {
        unmatched.insert(idx);
    }

    let mut root_layers: Vec<LayerNode> = Vec::new();
    let mut group_stack: Vec<Vec<LayerNode>> = Vec::new();

    for (idx, rec) in records.into_iter().enumerate() {
        let divider = if unmatched.contains(&idx) {
            None
        } else {
            rec.divider.filter(|&d| d != 0)
        };

        match divider {
            Some(3) => {
                if group_stack.len() >= MAX_GROUP_DEPTH {
                    return Err(format!("PSD 图层组嵌套过深（超过 {MAX_GROUP_DEPTH} 层）"));
                }
                group_stack.push(Vec::new());
            }
            Some(1 | 2) => {
                if let Some(children) = group_stack.pop() {
                    let group_node = LayerNode {
                        name: rec.name,
                        kind: LayerKind::Group,
                        top: rec.top,
                        left: rec.left,
                        bottom: rec.bottom,
                        right: rec.right,
                        width: i64::from(rec.right) - i64::from(rec.left),
                        height: i64::from(rec.bottom) - i64::from(rec.top),
                        opacity: rec.opacity,
                        clipping: rec.clipping,
                        zero_fill: rec.zero_fill,
                        has_effects: rec.has_effects,
                        visible: rec.visible,
                        has_mask: rec.has_mask,
                        type_text: None,
                        children,
                    };
                    if let Some(parent_children) = group_stack.last_mut() {
                        parent_children.push(group_node);
                    } else {
                        root_layers.push(group_node);
                    }
                }
            }
            _ => {
                let kind = if rec.is_type {
                    LayerKind::Type
                } else if rec.is_smart_object {
                    LayerKind::SmartObject
                } else if rec.has_adjustment {
                    LayerKind::Adjustment
                } else if rec.has_vector && rec.pixel_data_irrelevant {
                    LayerKind::Shape
                } else if rec.has_fill {
                    LayerKind::Adjustment
                } else {
                    LayerKind::Pixel
                };

                let node = LayerNode {
                    name: rec.name,
                    kind,
                    top: rec.top,
                    left: rec.left,
                    bottom: rec.bottom,
                    right: rec.right,
                    width: i64::from(rec.right) - i64::from(rec.left),
                    height: i64::from(rec.bottom) - i64::from(rec.top),
                    opacity: rec.opacity,
                    clipping: rec.clipping,
                    zero_fill: rec.zero_fill,
                    has_effects: rec.has_effects,
                    visible: rec.visible,
                    has_mask: rec.has_mask,
                    type_text: rec.type_text,
                    children: Vec::new(),
                };
                if let Some(parent_children) = group_stack.last_mut() {
                    parent_children.push(node);
                } else {
                    root_layers.push(node);
                }
            }
        }
    }

    Ok(root_layers)
}

fn open_regular(path: &Path) -> Result<File, String> {
    if !path.is_file() {
        return Err(format!("Not a regular file: {}", path.display()));
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err(format!("Not a regular file: {}", path.display()));
    }
    Ok(file)
}

fn parse_psd(path: &Path) -> Result<ParsedPsd, String> {
    let file = open_regular(path)?;
    let file_len = file.metadata().map_err(|e| e.to_string())?.len();
    if file_len < 26 {
        return Err("File too small to be a valid PSD/PSB header".to_string());
    }
    let mut r = BufReader::new(file);

    // 1. 26-byte File Header
    let sig = read_exact_arr::<_, 4>(&mut r)?;
    if &sig != b"8BPS" {
        return Err(format!("Invalid PSD signature: {sig:?}"));
    }
    let version = read_u16_be(&mut r)?;
    if version != 1 && version != 2 {
        return Err(format!("Unsupported PSD version: {version}"));
    }
    let _reserved = read_exact_arr::<_, 6>(&mut r)?;
    let channels = read_u16_be(&mut r)?;
    if channels == 0 || channels > 56 {
        return Err(format!("Invalid channel count: {channels}"));
    }
    let height = read_u32_be(&mut r)?;
    let width = read_u32_be(&mut r)?;
    if width == 0 || height == 0 {
        return Err(format!("Invalid image dimensions: {width}x{height}"));
    }
    let depth = read_u16_be(&mut r)?;
    if !matches!(depth, 1 | 8 | 16 | 32) {
        return Err(format!("Invalid bit depth: {depth}"));
    }
    let color_mode = color_mode_name(read_u16_be(&mut r)?)?;

    // 2. Color Mode Data Section (4-byte length in both PSD and PSB)
    let color_data_len = u64::from(read_u32_be(&mut r)?);
    seek_forward(&mut r, color_data_len, file_len)?;

    // 3. Image Resources Section (4-byte length in both PSD and PSB)
    let img_res_len = u64::from(read_u32_be(&mut r)?);
    seek_forward(&mut r, img_res_len, file_len)?;

    // 4. Layer and Mask Information Section (4-byte in PSD, 8-byte in PSB)
    let layer_mask_len = read_len_by_version(&mut r, version)?;
    let section_start = r
        .stream_position()
        .map_err(|e| format!("Failed to get position: {e}"))?;
    let section_end = section_start
        .checked_add(layer_mask_len)
        .ok_or_else(|| "Layer and mask section length overflow".to_string())?;
    if section_end > file_len {
        return Err(format!(
            "Layer and mask section truncated ({section_end} > {file_len})"
        ));
    }

    let mut raw_records: Vec<RawLayerRecord> = Vec::new();

    if layer_mask_len > 0 {
        let layer_info_len = read_len_by_version(&mut r, version)?;
        let layer_info_start = r
            .stream_position()
            .map_err(|e| format!("Failed to get position: {e}"))?;
        let layer_info_end = layer_info_start
            .checked_add(layer_info_len)
            .ok_or_else(|| "Layer info length overflow".to_string())?;
        if layer_info_end > section_end {
            return Err(format!(
                "Layer info exceeds section ({layer_info_end} > {section_end})"
            ));
        }

        if layer_info_len > 0 {
            raw_records = parse_layer_info_body(&mut r, version, layer_info_end)?;
        }

        // Global Layer Mask Info (if present and not immediately starting with 8BIM/8B64)
        let cur_pos = r
            .stream_position()
            .map_err(|e| format!("Failed to get position: {e}"))?;
        if cur_pos + 4 <= section_end {
            let peek = read_exact_arr::<_, 4>(&mut r)?;
            if &peek != b"8BIM" && &peek != b"8B64" {
                let global_mask_len = u64::from(u32::from_be_bytes(peek));
                seek_forward(&mut r, global_mask_len, section_end)?;
            } else {
                r.seek(SeekFrom::Start(cur_pos))
                    .map_err(|e| format!("Failed to rewind peek: {e}"))?;
            }
        }

        // Global Additional Layer Information (Lr16 / Lr32 for 16-bit / 32-bit PSDs)
        loop {
            let pos = r
                .stream_position()
                .map_err(|e| format!("Failed to get position: {e}"))?;
            if pos + 8 > section_end {
                break;
            }
            let bsig = read_exact_arr::<_, 4>(&mut r)?;
            if &bsig != b"8BIM" && &bsig != b"8B64" {
                break;
            }
            let key = read_exact_arr::<_, 4>(&mut r)?;
            let block_len = if version == 2 && is_big_key(&key) {
                if pos + 16 > section_end {
                    break;
                }
                read_u64_be(&mut r)?
            } else {
                if pos + 12 > section_end {
                    break;
                }
                u64::from(read_u32_be(&mut r)?)
            };
            let data_start = r
                .stream_position()
                .map_err(|e| format!("Failed to get position: {e}"))?;
            let data_end = data_start
                .checked_add(block_len)
                .ok_or_else(|| "Global tagged block overflow".to_string())?;
            if data_end > section_end {
                return Err("Truncated global tagged block".to_string());
            }

            if matches!(&key, b"Lr16" | b"Lr32") && block_len > 0 {
                // psd-tools prioritizes Lr16/Lr32 over empty LayerInfo
                raw_records = parse_layer_info_body(&mut r, version, data_end)?;
            }

            let next = data_start
                .checked_add(align_up(block_len, 4))
                .unwrap_or(section_end)
                .min(section_end);
            r.seek(SeekFrom::Start(next))
                .map_err(|e| format!("Failed to seek past global tagged block: {e}"))?;
        }
    }

    // 5. Mandatory Image Data Section (immediately after Layer & Mask Info)
    let header_meta = PsdHeaderMeta {
        version,
        channels,
        width,
        height,
        depth,
    };
    validate_image_data_section(&mut r, &header_meta, section_end, file_len)?;

    let layers = build_layer_tree(raw_records)?;

    Ok(ParsedPsd {
        width,
        height,
        depth,
        color_mode,
        layers,
    })
}

/// Match Python's `str.splitlines()` + `" ".join(line.split())`.
fn text_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut chars = text.chars().peekable();
    let mut current = String::new();

    let flush = |buf: &mut String, out: &mut Vec<String>| {
        let normalized: String = buf.split_whitespace().collect::<Vec<_>>().join(" ");
        if !normalized.is_empty() {
            out.push(normalized);
        }
        buf.clear();
    };

    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                flush(&mut current, &mut lines);
            }
            '\n' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{0085}' | '\u{2028}'
            | '\u{2029}' => {
                flush(&mut current, &mut lines);
            }
            other => current.push(other),
        }
    }
    flush(&mut current, &mut lines);
    lines
}

/// Format a string identically to Python's `repr(s)`.
fn py_str_repr(s: &str) -> String {
    let use_double = s.contains('\'') && !s.contains('"');
    let quote = if use_double { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Format a slice of strings identically to Python's `repr(list_of_str)`.
fn py_list_repr(items: &[String]) -> String {
    let inner: Vec<String> = items.iter().map(|s| py_str_repr(s)).collect();
    format!("[{}]", inner.join(", "))
}

struct SampleList {
    total: usize,
    samples: Vec<String>,
    limit: usize,
}

impl SampleList {
    fn new(limit: usize) -> Self {
        Self {
            total: 0,
            samples: Vec::new(),
            limit,
        }
    }

    fn push_path(&mut self, stack: &[&str]) {
        self.total += 1;
        if self.samples.len() < self.limit {
            self.samples.push(stack.join("/"));
        }
    }

    fn insert_preorder(&mut self, pos: usize, stack: &[&str]) {
        self.total += 1;
        if pos < self.limit {
            self.samples.insert(pos, stack.join("/"));
            self.samples.truncate(self.limit);
        }
    }

    fn is_empty(&self) -> bool {
        self.total == 0
    }
}

struct WalkState {
    canvas_width: i64,
    canvas_height: i64,
    counts: Counts,
    default_named: SampleList,
    generative: SampleList,
    generative_default_named: SampleList,
    empty_groups: SampleList,
    independent_layers: usize,
    empty: SampleList,
    placeholders: SampleList,
    hidden_text: SampleList,
    zero_fill_text: SampleList,
    clipped_text: SampleList,
    styled_text: SampleList,
    zero_bounds_text: SampleList,
    off_canvas_text: SampleList,
    empty_text: SampleList,
    unreadable_text: SampleList,
    available_text: HashMap<String, usize>,
}

fn group_has_visible_content(group: &LayerNode) -> bool {
    let mut active_base: Option<&LayerNode> = None;
    for child in &group.children {
        if child.clipping == 0 {
            active_base = Some(child);
        }
        if !child.visible || child.opacity == 0 || (child.zero_fill && !child.has_effects) {
            continue;
        }
        if child.clipping != 0 && clipping_base_unusable(active_base) {
            continue;
        }
        let has_content = match child.kind {
            LayerKind::Group => group_has_visible_content(child),
            LayerKind::Pixel | LayerKind::Type | LayerKind::SmartObject => {
                child.right > child.left && child.bottom > child.top
            }
            LayerKind::Shape | LayerKind::Adjustment => true,
        };
        if has_content {
            return true;
        }
    }
    false
}

fn clipping_base_unusable(base: Option<&LayerNode>) -> bool {
    let Some(b) = base else {
        return true;
    };
    if !b.visible || b.opacity == 0 || (b.zero_fill && !b.has_effects) {
        return true;
    }
    match b.kind {
        LayerKind::Pixel | LayerKind::Type | LayerKind::SmartObject => {
            b.right <= b.left || b.bottom <= b.top
        }
        LayerKind::Group => !group_has_visible_content(b),
        LayerKind::Shape | LayerKind::Adjustment => false,
    }
}

#[derive(Debug, Clone, Copy)]
struct AncestorState {
    visible: bool,
    zero_opacity: bool,
    zero_fill_hidden: bool,
    zero_fill_styled: bool,
    clipped_hidden: bool,
}

fn walk_layers<'a>(
    nodes: &'a [LayerNode],
    path_stack: &mut Vec<&'a str>,
    anc: AncestorState,
    st: &mut WalkState,
) {
    let def_re = default_name_re();
    let gen_re = generative_re();
    let ph_re = placeholder_re();
    let mut active_base: Option<&LayerNode> = None;

    for node in nodes {
        path_stack.push(node.name.as_str());
        if node.clipping == 0 {
            active_base = Some(node);
        }
        let child_anc = AncestorState {
            visible: anc.visible && node.visible,
            zero_opacity: anc.zero_opacity || node.opacity == 0,
            zero_fill_hidden: anc.zero_fill_hidden || (node.zero_fill && !node.has_effects),
            zero_fill_styled: anc.zero_fill_styled || (node.zero_fill && node.has_effects),
            clipped_hidden: anc.clipped_hidden
                || (node.clipping != 0 && clipping_base_unusable(active_base)),
        };

        if node.kind == LayerKind::Group {
            st.counts.groups += 1;
        } else {
            st.counts.layers += 1;
        }

        match node.kind {
            LayerKind::Type => {
                st.counts.text += 1;
                match &node.type_text {
                    None => st.unreadable_text.push_path(path_stack),
                    Some(text) => {
                        let lines = text_lines(text);
                        if ph_re.is_match(text) {
                            st.placeholders.push_path(path_stack);
                        }
                        if lines.is_empty() {
                            st.empty_text.push_path(path_stack);
                        } else if !child_anc.visible || child_anc.zero_opacity {
                            st.hidden_text.push_path(path_stack);
                        } else if child_anc.zero_fill_hidden {
                            st.zero_fill_text.push_path(path_stack);
                        } else if child_anc.clipped_hidden {
                            st.clipped_text.push_path(path_stack);
                        } else if node.right <= node.left || node.bottom <= node.top {
                            st.zero_bounds_text.push_path(path_stack);
                        } else if i64::from(node.right) <= 0
                            || i64::from(node.bottom) <= 0
                            || i64::from(node.left) >= st.canvas_width
                            || i64::from(node.top) >= st.canvas_height
                        {
                            st.off_canvas_text.push_path(path_stack);
                        } else {
                            if child_anc.zero_fill_styled {
                                st.styled_text.push_path(path_stack);
                            }
                            for line in lines {
                                *st.available_text.entry(line).or_insert(0) += 1;
                            }
                        }
                    }
                }
            }
            LayerKind::SmartObject => {
                st.counts.smart_objects += 1;
            }
            LayerKind::Adjustment => {
                st.counts.adjustments += 1;
            }
            LayerKind::Pixel | LayerKind::Group | LayerKind::Shape => {}
        }

        if node.has_mask {
            st.counts.masked += 1;
        }
        if def_re.is_match(node.name.trim()) {
            st.default_named.push_path(path_stack);
        }
        if generative_default_name_re().is_match(node.name.trim()) {
            st.generative_default_named.push_path(path_stack);
        } else if gen_re.is_match(&node.name) {
            st.generative.push_path(path_stack);
        }
        if node.kind == LayerKind::Pixel && (node.width <= 0 || node.height <= 0) {
            st.empty.push_path(path_stack);
        }

        if node.kind == LayerKind::Group {
            let before = st.independent_layers;
            let saved_empty_pos = st.empty_groups.samples.len();
            walk_layers(&node.children, path_stack, child_anc, st);
            if st.independent_layers == before {
                st.empty_groups.insert_preorder(saved_empty_pos, path_stack);
            }
        } else if match node.kind {
            LayerKind::Pixel => node.width > 0 && node.height > 0,
            LayerKind::Type => {
                node.type_text
                    .as_ref()
                    .is_some_and(|t| !t.trim().is_empty())
                    && node.width > 0
                    && node.height > 0
            }
            _ => true,
        } {
            st.independent_layers += 1;
        }
        path_stack.pop();
    }
}

pub fn audit_psd(
    path_str: &str,
    expected_text: Option<&IndexMap<String, usize>>,
    strict_structure: bool,
) -> Result<AuditReport, String> {
    let psd = parse_psd(Path::new(path_str))?;
    let top_level: Vec<String> = psd.layers.iter().map(|l| l.name.clone()).collect();

    let mut st = WalkState {
        canvas_width: i64::from(psd.width),
        canvas_height: i64::from(psd.height),
        counts: Counts {
            layers: 0,
            groups: 0,
            text: 0,
            smart_objects: 0,
            adjustments: 0,
            masked: 0,
        },
        default_named: SampleList::new(15),
        generative: SampleList::new(10),
        generative_default_named: SampleList::new(10),
        empty_groups: SampleList::new(10),
        independent_layers: 0,
        empty: SampleList::new(10),
        placeholders: SampleList::new(10),
        hidden_text: SampleList::new(10),
        zero_fill_text: SampleList::new(10),
        clipped_text: SampleList::new(10),
        styled_text: SampleList::new(10),
        zero_bounds_text: SampleList::new(10),
        off_canvas_text: SampleList::new(10),
        empty_text: SampleList::new(10),
        unreadable_text: SampleList::new(10),
        available_text: HashMap::new(),
    };

    let mut path_stack = Vec::with_capacity(MAX_GROUP_DEPTH + 1);
    walk_layers(
        &psd.layers,
        &mut path_stack,
        AncestorState {
            visible: true,
            zero_opacity: false,
            zero_fill_hidden: false,
            zero_fill_styled: false,
            clipped_hidden: false,
        },
        &mut st,
    );

    let mut fail = Vec::new();
    let mut warn = Vec::new();

    let c = &st.counts;
    let only_background = c.layers <= 1 && c.groups == 0;
    if only_background {
        fail.push("PSD 是拼合的（只有一个图层）：必须交付分层 PSD".to_string());
    }
    if st.independent_layers < 2 {
        fail.push("独立图层不足：至少需要两个非空的独立图层".to_string());
    }
    let meaningful_groups = c.groups - st.empty_groups.total;
    if meaningful_groups == 0 {
        fail.push("没有真实图层组：必须按内容组织分组".to_string());
    }
    if !st.empty_groups.is_empty() {
        warn.push(format!(
            "空图层组 {} 个，未计入有效分组：{}",
            st.empty_groups.total,
            py_list_repr(&st.empty_groups.samples)
        ));
    }
    let structure_checks = if strict_structure {
        &mut fail
    } else {
        &mut warn
    };
    if st.independent_layers < MIN_LAYERS {
        structure_checks.push(format!(
            "图层数量偏少（{} < {MIN_LAYERS}），请核对内容分层",
            st.independent_layers
        ));
    }
    if meaningful_groups < MIN_GROUPS {
        structure_checks.push(format!(
            "图层组数量偏少（{} < {MIN_GROUPS}），请核对内容分组",
            meaningful_groups
        ));
    }
    if c.text == 0 {
        fail.push("没有可编辑文字图层：文字被栅格化或做成了位图".to_string());
    } else if st.available_text.is_empty() {
        fail.push(
            "没有可用于覆盖核对的可编辑文字：文字为空、无法读取、已隐藏、透明度为零、空边界或在画布外"
                .to_string(),
        );
    }

    match expected_text {
        None => {
            warn.push(
                "未提供应编辑文字清单，文字覆盖未核对，请在 Photoshop 重开终稿逐项检查".to_string(),
            );
        }
        Some(exp) if exp.is_empty() => {
            fail.push("应编辑文字清单为空".to_string());
        }
        Some(exp) => {
            let mut missing_parts = Vec::new();
            for (label, &want) in exp {
                let have = st.available_text.get(label).copied().unwrap_or(0);
                if want > have {
                    missing_parts.push(format!("{} 缺 {} 处", py_str_repr(label), want - have));
                }
            }
            if !missing_parts.is_empty() {
                fail.push(format!(
                    "应编辑文字未在可用文字图层中找到：{}",
                    missing_parts.join("，")
                ));
            }
        }
    }

    if !st.hidden_text.is_empty() {
        warn.push(format!(
            "文字图层或上级组已隐藏或透明度为零 {} 处：{}",
            st.hidden_text.total,
            py_list_repr(&st.hidden_text.samples)
        ));
    }
    if !st.zero_fill_text.is_empty() {
        warn.push(format!(
            "文字填充为零且无可见效果 {} 处，未计入覆盖核对：{}",
            st.zero_fill_text.total,
            py_list_repr(&st.zero_fill_text.samples)
        ));
    }
    if !st.clipped_text.is_empty() {
        warn.push(format!(
            "文字图层被裁切到隐藏、零透明度或空底图 {} 处，未计入覆盖核对：{}",
            st.clipped_text.total,
            py_list_repr(&st.clipped_text.samples)
        ));
    }
    if !st.styled_text.is_empty() {
        warn.push(format!(
            "文字填充为零但含图层效果，请在 Photoshop 核实可见性 {} 处：{}",
            st.styled_text.total,
            py_list_repr(&st.styled_text.samples)
        ));
    }
    if !st.zero_bounds_text.is_empty() {
        warn.push(format!(
            "空边界文字图层 {} 处，未计入覆盖核对，待在 Photoshop 复核：{}",
            st.zero_bounds_text.total,
            py_list_repr(&st.zero_bounds_text.samples)
        ));
    }
    if !st.off_canvas_text.is_empty() {
        warn.push(format!(
            "画布外文字图层 {} 处，未计入覆盖核对，待在 Photoshop 复核：{}",
            st.off_canvas_text.total,
            py_list_repr(&st.off_canvas_text.samples)
        ));
    }
    if !st.empty_text.is_empty() {
        warn.push(format!(
            "空文字图层 {} 处：{}",
            st.empty_text.total,
            py_list_repr(&st.empty_text.samples)
        ));
    }
    if !st.unreadable_text.is_empty() {
        warn.push(format!(
            "无法读取的文字图层 {} 处：{}",
            st.unreadable_text.total,
            py_list_repr(&st.unreadable_text.samples)
        ));
    }
    if !st.generative_default_named.is_empty() {
        fail.push(format!(
            "残留生成式软件默认命名图层 {} 个，请按内容重命名：{}",
            st.generative_default_named.total,
            py_list_repr(&st.generative_default_named.samples)
        ));
    }
    if !st.generative.is_empty() {
        warn.push(format!(
            "图层名称含生成式相关关键词 {} 个，请核实名称是否恰当：{}",
            st.generative.total,
            py_list_repr(&st.generative.samples)
        ));
    }
    if !st.placeholders.is_empty() {
        fail.push(format!(
            "占位文字 {} 处：{}",
            st.placeholders.total,
            py_list_repr(&st.placeholders.samples)
        ));
    }
    if !st.default_named.is_empty() {
        warn.push(format!(
            "默认命名图层 {} 个，请按内容重命名：{}",
            st.default_named.total,
            py_list_repr(&st.default_named.samples)
        ));
    }
    if !st.empty.is_empty() {
        warn.push(format!(
            "空图层 {} 个，请删除：{}",
            st.empty.total,
            py_list_repr(&st.empty.samples)
        ));
    }
    if c.smart_objects == 0 {
        warn.push("没有智能对象：图片建议以智能对象置入".to_string());
    }
    if c.adjustments == 0 && c.masked == 0 {
        warn.push("没有调整图层或蒙版：调色/裁切可能是破坏性的".to_string());
    }
    let guide_re = guide_grid_re();
    if !top_level.iter().any(|n| guide_re.is_match(n)) {
        warn.push("没有「参考线与网格」组：建议保留排版骨架".to_string());
    }

    Ok(AuditReport {
        file: path_str.to_string(),
        size_px: [psd.width, psd.height],
        color_mode: psd.color_mode.to_string(),
        depth: psd.depth,
        audit_scope: AUDIT_SCOPE,
        photoshop_reopen_required: true,
        counts: st.counts,
        top_level,
        fail,
        warn,
    })
}

fn read_expected_text_file(path: &Path) -> Result<IndexMap<String, usize>, String> {
    let mut bytes = Vec::new();
    open_regular(path)?
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8(bytes).map_err(|e| format!("invalid UTF-8: {e}"))?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let mut counter: IndexMap<String, usize> = IndexMap::new();
    for line in text_lines(text) {
        *counter.entry(line).or_insert(0) += 1;
    }
    Ok(counter)
}

pub fn run(args: &[String]) -> u8 {
    let mut psd_path: Option<String> = None;
    let mut json_mode = false;
    let mut strict_structure = false;
    let mut expected_text_path: Option<String> = None;
    let mut i = 0;
    let mut positional_only = false;

    while i < args.len() {
        let arg = &args[i];
        if !positional_only {
            if arg == "--" {
                positional_only = true;
                i += 1;
                continue;
            }
            if arg == "-h" || arg == "--help" {
                println!(
                    "usage: ac-tools psd-audit [-h] [--json] [--expected-text FILE] [--strict-structure] psd\n\
                     \n\
                     Audit an exhibition-board PSD: must be layered, tidy, and with optional strict structure minimums."
                );
                return 0;
            }
            if arg == "--json" {
                json_mode = true;
                i += 1;
                continue;
            }
            if arg == "--strict-structure" {
                strict_structure = true;
                i += 1;
                continue;
            }
            if arg == "--expected-text" {
                if i + 1 >= args.len() {
                    eprintln!("psd-audit: error: argument --expected-text: expected one argument");
                    return 2;
                }
                expected_text_path = Some(args[i + 1].clone());
                i += 2;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--expected-text=") {
                expected_text_path = Some(val.to_string());
                i += 1;
                continue;
            }
            if arg.starts_with('-') {
                eprintln!("psd-audit: error: unrecognized arguments: {arg}");
                return 2;
            }
        }
        if psd_path.is_none() {
            psd_path = Some(arg.clone());
        } else {
            eprintln!("psd-audit: error: unrecognized arguments: {arg}");
            return 2;
        }
        i += 1;
    }

    let Some(psd_path) = psd_path else {
        eprintln!("psd-audit: error: the following arguments are required: psd");
        return 2;
    };

    let expected_text = match expected_text_path {
        Some(p) => match read_expected_text_file(Path::new(&p)) {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("无法读取应编辑文字清单：{e}");
                return 2;
            }
        },
        None => None,
    };

    let report = match audit_psd(&psd_path, expected_text.as_ref(), strict_structure) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("无法读取 PSD：{e}");
            return 2;
        }
    };

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("serialize report")
        );
    } else {
        println!("文件：{}", report.file);
        println!(
            "尺寸：{}×{} px  模式：{}  位深：{}",
            report.size_px[0], report.size_px[1], report.color_mode, report.depth
        );
        println!(
            "统计：layers={}  groups={}  text={}  smart_objects={}  adjustments={}  masked={}",
            report.counts.layers,
            report.counts.groups,
            report.counts.text,
            report.counts.smart_objects,
            report.counts.adjustments,
            report.counts.masked
        );
        println!("顶层：{}", report.top_level.join(" | "));
        println!(
            "范围：{}（仅核对图层/文字清单与基础容器完整性，终稿交付前仍须在 Photoshop 重开确认）",
            report.audit_scope
        );
        for m in &report.fail {
            println!("FAIL  {m}");
        }
        for m in &report.warn {
            println!("WARN  {m}");
        }
        println!(
            "结果：{}",
            if report.fail.is_empty() {
                "PASS"
            } else {
                "FAIL"
            }
        );
    }

    if report.fail.is_empty() {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    struct LayerSpec<'a> {
        name: &'a str,
        top: i32,
        left: i32,
        bottom: i32,
        right: i32,
        opacity: u8,
        visible: bool,
        pixel_data_irrelevant: bool,
        has_mask: bool,
        divider: Option<u32>,
        text: Option<&'a str>,
        extra_tags: Vec<([u8; 4], Vec<u8>)>,
        fake_pixel_bytes: usize,
    }

    impl<'a> LayerSpec<'a> {
        fn pixel(name: &'a str) -> Self {
            Self {
                name,
                top: 0,
                left: 0,
                bottom: 20,
                right: 20,
                opacity: 255,
                visible: true,
                pixel_data_irrelevant: false,
                has_mask: false,
                divider: None,
                text: None,
                extra_tags: Vec::new(),
                fake_pixel_bytes: 16,
            }
        }

        fn group_start() -> Self {
            Self {
                name: "</Layer group>",
                top: 0,
                left: 0,
                bottom: 0,
                right: 0,
                opacity: 255,
                visible: true,
                pixel_data_irrelevant: false,
                has_mask: false,
                divider: Some(3),
                text: None,
                extra_tags: Vec::new(),
                fake_pixel_bytes: 2,
            }
        }

        fn group_end(name: &'a str) -> Self {
            Self {
                name,
                top: 0,
                left: 0,
                bottom: 0,
                right: 0,
                opacity: 255,
                visible: true,
                pixel_data_irrelevant: false,
                has_mask: false,
                divider: Some(1),
                text: None,
                extra_tags: Vec::new(),
                fake_pixel_bytes: 2,
            }
        }

        fn text(name: &'a str, content: &'a str) -> Self {
            let mut s = Self::pixel(name);
            s.text = Some(content);
            s
        }
    }

    fn encode_utf16be(s: &str) -> Vec<u8> {
        let units: Vec<u16> = s.encode_utf16().collect();
        let mut buf = Vec::with_capacity(4 + units.len() * 2);
        buf.extend_from_slice(&(units.len() as u32).to_be_bytes());
        for u in units {
            buf.extend_from_slice(&u.to_be_bytes());
        }
        buf
    }

    fn build_tysh_payload(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&1u16.to_be_bytes()); // version
        out.extend_from_slice(&[0u8; 48]); // 6*f64 transform
        out.extend_from_slice(&50u16.to_be_bytes()); // text_version
        out.extend_from_slice(&16u32.to_be_bytes()); // descriptor_version
        out.extend_from_slice(&encode_utf16be("")); // descriptor name
        out.extend_from_slice(&0u32.to_be_bytes()); // class_id len 0 -> 4 bytes
        out.extend_from_slice(b"TxLr");
        out.extend_from_slice(&1u32.to_be_bytes()); // 1 item
        out.extend_from_slice(&0u32.to_be_bytes()); // key len 0 -> 4 bytes
        out.extend_from_slice(b"Txt ");
        out.extend_from_slice(b"TEXT");
        // Photoshop often appends a NUL terminator in Txt
        let mut with_nul = text.to_string();
        with_nul.push('\0');
        out.extend_from_slice(&encode_utf16be(&with_nul));
        out
    }

    fn write_tagged_block(dst: &mut Vec<u8>, version: u16, key: &[u8; 4], payload: &[u8]) {
        dst.extend_from_slice(b"8BIM");
        dst.extend_from_slice(key);
        if version == 2 && is_big_key(key) {
            dst.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        } else {
            dst.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        }
        dst.extend_from_slice(payload);
        if !payload.len().is_multiple_of(2) {
            dst.push(0);
        }
    }

    fn encode_packbits_zeros(row_bytes: usize) -> Vec<u8> {
        let mut row = Vec::new();
        let mut rem = row_bytes;
        while rem > 0 {
            let chunk = rem.min(128);
            if chunk >= 2 {
                row.push((257 - chunk) as u8);
                row.push(0);
            } else {
                row.push(0);
                row.push(0);
            }
            rem -= chunk;
        }
        row
    }

    fn build_psd_without_image_data(
        version: u16,
        width: u32,
        height: u32,
        layers: &[LayerSpec<'_>],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        // Header (26 bytes)
        out.extend_from_slice(b"8BPS");
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(&[0u8; 6]);
        out.extend_from_slice(&3u16.to_be_bytes()); // RGB channels
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&8u16.to_be_bytes()); // 8-bit depth
        out.extend_from_slice(&3u16.to_be_bytes()); // RGB

        // Color Mode Data (0)
        out.extend_from_slice(&0u32.to_be_bytes());
        // Image Resources (0)
        out.extend_from_slice(&0u32.to_be_bytes());

        // Layer & Mask Info
        if layers.is_empty() {
            if version == 2 {
                out.extend_from_slice(&0u64.to_be_bytes());
            } else {
                out.extend_from_slice(&0u32.to_be_bytes());
            }
        } else {
            let mut layer_info = Vec::new();
            layer_info.extend_from_slice(&(layers.len() as i16).to_be_bytes());

            let mut total_pixels = 0usize;
            for l in layers {
                layer_info.extend_from_slice(&l.top.to_be_bytes());
                layer_info.extend_from_slice(&l.left.to_be_bytes());
                layer_info.extend_from_slice(&l.bottom.to_be_bytes());
                layer_info.extend_from_slice(&l.right.to_be_bytes());
                layer_info.extend_from_slice(&1u16.to_be_bytes()); // 1 channel
                layer_info.extend_from_slice(&0i16.to_be_bytes()); // channel id 0
                if version == 2 {
                    layer_info.extend_from_slice(&(l.fake_pixel_bytes as u64).to_be_bytes());
                } else {
                    layer_info.extend_from_slice(&(l.fake_pixel_bytes as u32).to_be_bytes());
                }
                total_pixels += l.fake_pixel_bytes;

                layer_info.extend_from_slice(b"8BIM");
                layer_info.extend_from_slice(b"norm");
                layer_info.push(l.opacity);
                layer_info.push(0); // clipping
                let mut flags = 0u8;
                if !l.visible {
                    flags |= 0x02;
                }
                if l.pixel_data_irrelevant {
                    flags |= 0x10;
                }
                layer_info.push(flags);
                layer_info.push(0); // filler

                let mut extra = Vec::new();
                if l.has_mask {
                    extra.extend_from_slice(&20u32.to_be_bytes());
                    extra.extend_from_slice(&[0u8; 20]);
                } else {
                    extra.extend_from_slice(&0u32.to_be_bytes());
                }
                extra.extend_from_slice(&0u32.to_be_bytes()); // blending ranges

                // Pascal ASCII fallback name padded to 4 bytes
                let ascii_fallback: Vec<u8> = l
                    .name
                    .bytes()
                    .take(255)
                    .map(|b| if b < 0x80 { b } else { b'?' })
                    .collect();
                extra.push(ascii_fallback.len() as u8);
                extra.extend_from_slice(&ascii_fallback);
                let pad = (4 - ((1 + ascii_fallback.len()) % 4)) % 4;
                extra.extend(std::iter::repeat_n(0u8, pad));

                // luni Unicode name
                write_tagged_block(&mut extra, version, b"luni", &encode_utf16be(l.name));

                // lsct divider
                if let Some(div) = l.divider {
                    write_tagged_block(&mut extra, version, b"lsct", &div.to_be_bytes());
                }

                // TySh text
                if let Some(txt) = l.text {
                    write_tagged_block(&mut extra, version, b"TySh", &build_tysh_payload(txt));
                }

                // extra tags
                for (k, v) in &l.extra_tags {
                    write_tagged_block(&mut extra, version, k, v);
                }

                layer_info.extend_from_slice(&(extra.len() as u32).to_be_bytes());
                layer_info.extend_from_slice(&extra);
            }

            // Channel pixel data (dummy bytes that our parser seeks directly past!)
            layer_info.resize(layer_info.len() + total_pixels, 0);
            if !layer_info.len().is_multiple_of(2) {
                layer_info.push(0);
            }

            let mut section = Vec::new();
            if version == 2 {
                section.extend_from_slice(&(layer_info.len() as u64).to_be_bytes());
            } else {
                section.extend_from_slice(&(layer_info.len() as u32).to_be_bytes());
            }
            section.extend_from_slice(&layer_info);
            section.extend_from_slice(&0u32.to_be_bytes()); // global layer mask info len

            if version == 2 {
                out.extend_from_slice(&(section.len() as u64).to_be_bytes());
            } else {
                out.extend_from_slice(&(section.len() as u32).to_be_bytes());
            }
            out.extend_from_slice(&section);
        }

        out
    }

    fn build_psd_bytes(version: u16, width: u32, height: u32, layers: &[LayerSpec<'_>]) -> Vec<u8> {
        let mut out = build_psd_without_image_data(version, width, height, layers);
        // Valid RLE (1) composite Image Data section for 3-channel 8-bit image
        out.extend_from_slice(&1u16.to_be_bytes());
        let scanline = encode_packbits_zeros(width as usize);
        let num_scanlines = 3usize * (height as usize);
        if version == 2 {
            for _ in 0..num_scanlines {
                out.extend_from_slice(&(scanline.len() as u32).to_be_bytes());
            }
        } else {
            for _ in 0..num_scanlines {
                out.extend_from_slice(&(scanline.len() as u16).to_be_bytes());
            }
        }
        for _ in 0..num_scanlines {
            out.extend_from_slice(&scanline);
        }
        out
    }

    fn write_tmp(dir: &TempDir, name: &str, bytes: &[u8]) -> String {
        let p = dir.path().join(name);
        let mut f = File::create(&p).unwrap();
        f.write_all(bytes).unwrap();
        p.to_string_lossy().to_string()
    }

    #[test]
    fn flattened_psd_fails() {
        let dir = TempDir::new().unwrap();
        let path = write_tmp(&dir, "flat.psd", &build_psd_bytes(1, 200, 300, &[]));
        let r = audit_psd(&path, None, false).unwrap();
        assert_eq!(r.size_px, [200, 300]);
        assert_eq!(r.color_mode, "RGB");
        assert!(r.fail.iter().any(|m| m.contains("拼合")));
    }

    #[test]
    fn valid_psd_and_psb_with_cjk_text_nested_groups_smart_object_adjustment_mask() {
        let dir = TempDir::new().unwrap();

        let mut smart = LayerSpec::pixel("主效果图-置入");
        smart.extra_tags.push((*b"SoLd", vec![0u8; 8]));
        smart.has_mask = true;

        let mut adj = LayerSpec::pixel("色调曲线");
        adj.extra_tags.push((*b"curv", vec![0u8; 8]));

        let mut shape = LayerSpec::pixel("色块边框");
        shape.pixel_data_irrelevant = true;
        shape.extra_tags.push((*b"SoCo", vec![0u8; 8]));
        shape.extra_tags.push((*b"vmsk", vec![0u8; 8]));

        let layers = vec![
            LayerSpec::group_start(),
            LayerSpec::pixel("栏网格-12栏"),
            LayerSpec::pixel("基线"),
            LayerSpec::group_end("00 参考线与网格"),
            LayerSpec::group_start(),
            LayerSpec::text("主标题", "入口大厅\r一层   平面"),
            LayerSpec::text("图注", "入口大厅"),
            shape,
            LayerSpec::group_end("01 标题区"),
            LayerSpec::group_start(),
            // nested subgroup
            LayerSpec::group_start(),
            smart,
            adj,
            LayerSpec::group_end("效果子组"),
            LayerSpec::pixel("基地分析"),
            LayerSpec::group_end("02 主效果图"),
        ];

        let mut expected = IndexMap::new();
        expected.insert("入口大厅".to_string(), 2);
        expected.insert("一层 平面".to_string(), 1);

        for (ver, fname) in [(1u16, "board.psd"), (2u16, "board.psb")] {
            let path = write_tmp(&dir, fname, &build_psd_bytes(ver, 4961, 7016, &layers));
            let r = audit_psd(&path, Some(&expected), false).unwrap();
            assert!(r.fail.is_empty(), "version {ver} failed: {:?}", r.fail);
            assert!(r.warn.is_empty(), "version {ver} warned: {:?}", r.warn);
            assert_eq!(r.counts.groups, 4);
            assert_eq!(r.counts.layers, 8);
            assert_eq!(r.counts.text, 2);
            assert_eq!(r.counts.smart_objects, 1);
            assert_eq!(r.counts.adjustments, 1);
            assert_eq!(r.counts.masked, 1);
            assert_eq!(
                r.top_level,
                vec!["00 参考线与网格", "01 标题区", "02 主效果图"]
            );
        }
    }

    #[test]
    fn flags_zero_opacity_parent_hidden_text_placeholder_ai_and_default_names() {
        let dir = TempDir::new().unwrap();

        let mut hidden_txt = LayerSpec::text("隐藏标题", "不可见文字");
        hidden_txt.visible = false;

        let mut zero_group_end = LayerSpec::group_end("零透明组");
        zero_group_end.opacity = 0;

        let mut empty_pixel = LayerSpec::pixel("图层 2");
        empty_pixel.right = 0;
        empty_pixel.bottom = 0;

        let layers = vec![
            LayerSpec::group_start(),
            LayerSpec::pixel("栏网格"),
            empty_pixel,
            LayerSpec::group_end("00 参考线与网格"),
            LayerSpec::group_start(),
            LayerSpec::text("主标题", "入口大厅"),
            LayerSpec::text("副标题", "Lorem Ipsum"),
            hidden_txt,
            LayerSpec::group_end("01 标题区"),
            LayerSpec::group_start(),
            LayerSpec::text("透明文字", "透明子项"),
            LayerSpec::pixel("Generative Fill"),
            LayerSpec::pixel("背景底图"),
            zero_group_end,
        ];

        let mut expected = IndexMap::new();
        expected.insert("入口大厅".to_string(), 1);
        expected.insert("透明子项".to_string(), 1);

        let path = write_tmp(&dir, "issues.psd", &build_psd_bytes(1, 200, 300, &layers));
        let r = audit_psd(&path, Some(&expected), false).unwrap();

        assert!(r.fail.iter().any(|m| m.contains("'透明子项' 缺 1 处")));
        assert!(r
            .fail
            .iter()
            .any(|m| m.contains("残留生成式软件默认命名图层")
                && m.contains("零透明组/Generative Fill")));
        assert!(r
            .fail
            .iter()
            .any(|m| m.contains("占位文字") && m.contains("01 标题区/副标题")));
        assert!(r.warn.iter().any(|m| m.contains("已隐藏或透明度为零 2 处")
            && m.contains("01 标题区/隐藏标题")
            && m.contains("零透明组/透明文字")));
        assert!(r
            .warn
            .iter()
            .any(|m| m.contains("默认命名图层") && m.contains("00 参考线与网格/图层 2")));
        assert!(r
            .warn
            .iter()
            .any(|m| m.contains("空图层") && m.contains("00 参考线与网格/图层 2")));
    }

    #[test]
    fn corrupt_header_returns_error() {
        let dir = TempDir::new().unwrap();
        let path = write_tmp(&dir, "bad.psd", b"NOTAPSD123456789012345678901234567890");
        assert!(audit_psd(&path, None, false).is_err());
    }

    #[test]
    fn pixel_layer_with_clbl_is_not_counted_as_adjustment() {
        let dir = TempDir::new().unwrap();
        let mut normal_with_clbl = LayerSpec::pixel("主图底片");
        normal_with_clbl
            .extra_tags
            .push((*b"clbl", vec![1, 0, 0, 0]));

        let mut empty_with_clbl = LayerSpec::pixel("空像素层");
        empty_with_clbl.right = 0;
        empty_with_clbl.bottom = 0;
        empty_with_clbl
            .extra_tags
            .push((*b"clbl", vec![1, 0, 0, 0]));

        let layers = vec![
            LayerSpec::group_start(),
            LayerSpec::pixel("栏网格"),
            LayerSpec::pixel("基线"),
            LayerSpec::group_end("参考线与网格"),
            LayerSpec::group_start(),
            LayerSpec::text("主标题", "入口大厅"),
            normal_with_clbl,
            empty_with_clbl,
            LayerSpec::group_end("标题区"),
            LayerSpec::group_start(),
            LayerSpec::pixel("平面A"),
            LayerSpec::pixel("平面B"),
            LayerSpec::pixel("平面C"),
            LayerSpec::group_end("图纸区"),
        ];

        let mut expected = IndexMap::new();
        expected.insert("入口大厅".to_string(), 1);
        let path = write_tmp(&dir, "clbl.psd", &build_psd_bytes(1, 400, 600, &layers));
        let r = audit_psd(&path, Some(&expected), false).unwrap();
        assert!(r.fail.is_empty(), "{:?}", r.fail);
        assert_eq!(r.counts.adjustments, 0);
        assert_eq!(r.counts.masked, 0);
        assert!(r.warn.iter().any(|m| m.contains("没有调整图层或蒙版")));
        assert!(r
            .warn
            .iter()
            .any(|m| m.contains("空图层") && m.contains("标题区/空像素层")));
    }

    #[test]
    fn seeks_past_large_channel_data_and_parses_complex_tysh_and_negative_count() {
        let dir = TempDir::new().unwrap();
        // Build a TySh descriptor where Txt appears AFTER Objc, UntF, enum, and tdta items.
        let mut tysh = Vec::new();
        tysh.extend_from_slice(&1u16.to_be_bytes());
        tysh.extend_from_slice(&[0u8; 48]);
        tysh.extend_from_slice(&50u16.to_be_bytes());
        tysh.extend_from_slice(&16u32.to_be_bytes());
        tysh.extend_from_slice(&encode_utf16be(""));
        tysh.extend_from_slice(&0u32.to_be_bytes());
        tysh.extend_from_slice(b"TxLr");
        tysh.extend_from_slice(&4u32.to_be_bytes()); // 4 items
                                                     // Item 1: UntF
        tysh.extend_from_slice(&0u32.to_be_bytes());
        tysh.extend_from_slice(b"Sz  ");
        tysh.extend_from_slice(b"UntF");
        tysh.extend_from_slice(b"#Pnt");
        tysh.extend_from_slice(&24.0f64.to_be_bytes());
        // Item 2: enum
        tysh.extend_from_slice(&0u32.to_be_bytes());
        tysh.extend_from_slice(b"Ornt");
        tysh.extend_from_slice(b"enum");
        tysh.extend_from_slice(&0u32.to_be_bytes());
        tysh.extend_from_slice(b"Ornt");
        tysh.extend_from_slice(&0u32.to_be_bytes());
        tysh.extend_from_slice(b"Hrzn");
        // Item 3: tdta
        tysh.extend_from_slice(&0u32.to_be_bytes());
        tysh.extend_from_slice(b"EngD");
        tysh.extend_from_slice(b"tdta");
        tysh.extend_from_slice(&8u32.to_be_bytes());
        tysh.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        // Item 4: Txt
        tysh.extend_from_slice(&0u32.to_be_bytes());
        tysh.extend_from_slice(b"Txt ");
        tysh.extend_from_slice(b"TEXT");
        tysh.extend_from_slice(&encode_utf16be("展板总标题\r副标题\0"));

        let mut title = LayerSpec::pixel("主标题");
        title.extra_tags.push((*b"TySh", tysh));
        title.fake_pixel_bytes = 2 * 1024 * 1024; // 2MB fake pixels skipped without reading

        let layers = vec![
            LayerSpec::group_start(),
            LayerSpec::pixel("网格"),
            LayerSpec::pixel("辅助线"),
            LayerSpec::group_end("参考线与网格"),
            LayerSpec::group_start(),
            title,
            LayerSpec::pixel("底图"),
            LayerSpec::pixel("说明框"),
            LayerSpec::group_end("标题区"),
            LayerSpec::group_start(),
            LayerSpec::pixel("总平面"),
            LayerSpec::pixel("立面"),
            LayerSpec::pixel("剖面"),
            LayerSpec::group_end("技术图纸"),
        ];

        // Flip layer_count sign to negative (merged alpha flag) to test unsigned_abs().
        let mut raw = build_psd_bytes(1, 3000, 4000, &layers);
        // Header (26) + color (4) + imgres (4) + section_len (4) + layer_info_len (4) = offset 42
        let neg = -(layers.len() as i16);
        raw[42..44].copy_from_slice(&neg.to_be_bytes());

        let path = write_tmp(&dir, "large_neg.psd", &raw);
        let mut expected = IndexMap::new();
        expected.insert("展板总标题".to_string(), 1);
        expected.insert("副标题".to_string(), 1);

        let start = std::time::Instant::now();
        let r = audit_psd(&path, Some(&expected), false).unwrap();
        assert!(start.elapsed().as_millis() < 50);
        assert!(r.fail.is_empty(), "{:?}", r.fail);
        assert_eq!(r.audit_scope, "layer_inventory_and_min_container");
        assert!(r.photoshop_reopen_required);
        assert_eq!(r.counts.text, 1);
        assert_eq!(r.counts.layers, 8);
        assert_eq!(r.counts.groups, 3);
    }

    #[test]
    fn off_canvas_and_zero_bounds_text_not_counted_and_warned() {
        let dir = TempDir::new().unwrap();
        let make_board = |title_bounds: (i32, i32, i32, i32)| -> Vec<LayerSpec<'static>> {
            let mut title = LayerSpec::text("主标题", "展板总标题");
            title.top = title_bounds.0;
            title.left = title_bounds.1;
            title.bottom = title_bounds.2;
            title.right = title_bounds.3;

            vec![
                LayerSpec::group_start(),
                LayerSpec::pixel("栏网格"),
                LayerSpec::pixel("基线"),
                LayerSpec::group_end("参考线与网格"),
                LayerSpec::group_start(),
                title,
                LayerSpec::text("副标题", "正常副标题"),
                LayerSpec::pixel("底色"),
                LayerSpec::group_end("标题区"),
                LayerSpec::group_start(),
                LayerSpec::pixel("平面A"),
                LayerSpec::pixel("平面B"),
                LayerSpec::pixel("平面C"),
                LayerSpec::group_end("技术图纸"),
            ]
        };

        let mut expected = IndexMap::new();
        expected.insert("展板总标题".to_string(), 1);
        expected.insert("正常副标题".to_string(), 1);

        // (a) Required title moved completely outside 200x300 canvas (all 4 directions)
        for (idx, bounds) in [
            (10, 200, 40, 260),  // right of canvas (left >= 200)
            (10, -80, 40, 0),    // left of canvas (right <= 0)
            (300, 10, 340, 100), // below canvas (top >= 300)
            (-40, 10, 0, 100),   // above canvas (bottom <= 0)
        ]
        .into_iter()
        .enumerate()
        {
            let layers = make_board(bounds);
            let path = write_tmp(
                &dir,
                &format!("off_canvas_{idx}.psd"),
                &build_psd_bytes(1, 200, 300, &layers),
            );
            let r = audit_psd(&path, Some(&expected), false).unwrap();
            assert!(
                r.fail.iter().any(|m| m.contains("'展板总标题' 缺 1 处")),
                "case {idx} bounds={bounds:?}: {:?}",
                r.fail
            );
            assert!(
                r.warn.iter().any(|m| m.contains("画布外文字图层")
                    && m.contains("待在 Photoshop 复核")
                    && m.contains("标题区/主标题")),
                "case {idx} bounds={bounds:?}: {:?}",
                r.warn
            );
        }

        // (b) Required title with zero bounds (0x0, zero width, zero height)
        for (idx, bounds) in [(0, 0, 0, 0), (10, 50, 40, 50), (10, 50, 10, 100)]
            .into_iter()
            .enumerate()
        {
            let layers = make_board(bounds);
            let path = write_tmp(
                &dir,
                &format!("zero_bounds_{idx}.psd"),
                &build_psd_bytes(1, 200, 300, &layers),
            );
            let r = audit_psd(&path, Some(&expected), false).unwrap();
            assert!(
                r.fail.iter().any(|m| m.contains("'展板总标题' 缺 1 处")),
                "zero case {idx} bounds={bounds:?}: {:?}",
                r.fail
            );
            assert!(
                r.warn.iter().any(|m| m.contains("空边界文字图层")
                    && m.contains("待在 Photoshop 复核")
                    && m.contains("标题区/主标题")),
                "zero case {idx} bounds={bounds:?}: {:?}",
                r.warn
            );
        }

        // (c) Partially intersecting canvas still counts as valid visible text
        let partial = make_board((10, -20, 40, 80));
        let path = write_tmp(&dir, "partial.psd", &build_psd_bytes(1, 200, 300, &partial));
        let r = audit_psd(&path, Some(&expected), false).unwrap();
        assert!(r.fail.is_empty(), "{:?}", r.fail);
    }

    #[test]
    fn packbits_tokens_can_cross_buffers_but_not_scanlines() {
        let mut scratch = [0; 2];
        let encoded = [0x80, 2, 1, 2, 3, 0xfe, 7, 0x80];
        validate_rle_row(&mut &encoded[..], encoded.len(), 6, &mut scratch).unwrap();
        for broken in [
            &[2, 1, 2][..],
            &[0xfe],
            &[0x80],
            &[0xff, 7],
            &[0xfd, 7],
            &[],
        ] {
            assert!(validate_rle_row(&mut &broken[..], broken.len(), 3, &mut scratch).is_err());
        }
    }

    #[test]
    fn rejects_truncated_or_invalid_image_data_sections() {
        let dir = TempDir::new().unwrap();
        let layers = vec![
            LayerSpec::group_start(),
            LayerSpec::pixel("栏网格"),
            LayerSpec::pixel("基线"),
            LayerSpec::group_end("参考线与网格"),
            LayerSpec::group_start(),
            LayerSpec::text("主标题", "入口大厅"),
            LayerSpec::pixel("底图"),
            LayerSpec::pixel("说明"),
            LayerSpec::group_end("标题区"),
            LayerSpec::group_start(),
            LayerSpec::pixel("平面A"),
            LayerSpec::pixel("平面B"),
            LayerSpec::pixel("平面C"),
            LayerSpec::group_end("技术图纸"),
        ];

        // 1. Truncated right after Layer & Mask Info (0 bytes of Image Data)
        let trunc_after_lm = build_psd_without_image_data(1, 20, 30, &layers);
        let p_trunc = write_tmp(&dir, "trunc_after_lm.psd", &trunc_after_lm);
        let err = audit_psd(&p_trunc, None, false).unwrap_err();
        assert!(err.contains("Image Data"), "unexpected error: {err}");
        assert_eq!(run(&["--json".to_string(), p_trunc]), 2);

        // 2. Truncated 1-byte compression header
        let mut trunc_1b = trunc_after_lm.clone();
        trunc_1b.push(0);
        let p_1b = write_tmp(&dir, "trunc_1b.psd", &trunc_1b);
        assert!(audit_psd(&p_1b, None, false).is_err());

        // 3. Unknown compression code (4)
        let mut bad_comp = trunc_after_lm.clone();
        bad_comp.extend_from_slice(&4u16.to_be_bytes());
        bad_comp.extend_from_slice(&[0u8; 64]);
        let p_bad_comp = write_tmp(&dir, "bad_comp.psd", &bad_comp);
        assert!(audit_psd(&p_bad_comp, None, false)
            .unwrap_err()
            .contains("compression method"));

        // 4. Raw (0): exact uncompressed bytes pass, 1 byte short fails
        let raw_len = 3 * 20 * 30;
        let mut raw_ok = trunc_after_lm.clone();
        raw_ok.extend_from_slice(&0u16.to_be_bytes());
        raw_ok.resize(raw_ok.len() + raw_len, 0);
        let p_raw_ok = write_tmp(&dir, "raw_ok.psd", &raw_ok);
        let r_raw = audit_psd(&p_raw_ok, None, false).unwrap();
        assert!(r_raw.fail.is_empty(), "{:?}", r_raw.fail);

        let raw_short = &raw_ok[..raw_ok.len() - 1];
        let p_raw_short = write_tmp(&dir, "raw_short.psd", raw_short);
        assert!(audit_psd(&p_raw_short, None, false)
            .unwrap_err()
            .contains("Truncated Raw Image Data"));

        // 5. RLE (1): truncated scanline table & truncated payload fail
        let full_rle = build_psd_bytes(1, 20, 30, &layers);
        let p_rle_short_payload = write_tmp(
            &dir,
            "rle_short_payload.psd",
            &full_rle[..full_rle.len() - 1],
        );
        assert!(audit_psd(&p_rle_short_payload, None, false)
            .unwrap_err()
            .contains("Truncated RLE Image Data"));

        let mut rle_short_tbl = trunc_after_lm.clone();
        rle_short_tbl.extend_from_slice(&1u16.to_be_bytes());
        rle_short_tbl.extend_from_slice(&[0u8; 10]);
        let p_rle_short_tbl = write_tmp(&dir, "rle_short_tbl.psd", &rle_short_tbl);
        assert!(audit_psd(&p_rle_short_tbl, None, false)
            .unwrap_err()
            .contains("Truncated RLE scanline"));

        // 6. ZIP needs a complete zlib stream, checksum and expected sample count.
        for compression in [2u16, 3] {
            let mut zip = trunc_after_lm.clone();
            zip.extend_from_slice(&compression.to_be_bytes());
            let prefix_len = zip.len();
            let mut encoder = flate2::read::ZlibEncoder::new(
                std::io::repeat(0).take(raw_len as u64),
                flate2::Compression::fast(),
            );
            encoder.read_to_end(&mut zip).unwrap();
            let check =
                |bytes: &[u8]| audit_psd(&write_tmp(&dir, "zipped.psd", bytes), None, false);
            assert!(check(&zip).unwrap().fail.is_empty());
            assert!(check(&zip[..zip.len() - 1]).is_err());
            *zip.last_mut().unwrap() ^= 1;
            assert!(check(&zip).is_err());
            for bad in [
                &[0x78, 0x9c, 0xde, 0xad, 0xbe, 0xef][..],
                &[0x78, 0x9c, 3, 0, 0, 0, 0, 1],
            ] {
                zip.truncate(prefix_len);
                zip.extend_from_slice(bad);
                assert!(check(&zip).is_err());
            }
        }

        // 7. Layer & Mask Info truncated mid-section -> error
        let lm_short = &trunc_after_lm[..trunc_after_lm.len() - 4];
        let p_lm_short = write_tmp(&dir, "lm_short.psd", lm_short);
        assert!(audit_psd(&p_lm_short, None, false)
            .unwrap_err()
            .contains("Layer and mask section truncated"));
    }
}
