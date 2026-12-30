//! High-level headless SketchUp `.skp` engine backed by Trimble `SketchUpAPI.framework`.
//!
//! Provides strictly read-only inspection & container auditing, safe thumbnail extraction,
//! native-accurate scene visibility computation, hierarchy traversal, NFC regex entity search
//! (including 3D section-plane spatial intersection), staged atomic Blender-ready OBJ/MTL/texture
//! export, and readback-verified format version conversion.

use std::collections::{HashMap, HashSet};
use std::ffi::{c_double, c_int, c_long, c_void, CString};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Cursor, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use chrono::{DateTime, Utc};
use regex::{Regex, RegexBuilder};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use unicode_normalization::UnicodeNormalization;
use zip::ZipArchive;

use crate::ffi::{
    su_error_name, su_material_type_name, su_units_name, CacheLoadError, CacheLookup, FileIdentity,
    SUBoundingBox3D, SUCameraRef, SUColor, SUComponentDefinitionRef, SUComponentInstanceRef,
    SUDrawingElementRef, SUEdgeRef, SUEntitiesRef, SUEntityRef, SUFaceRef, SUGroupRef,
    SULayerFolderRef, SULayerRef, SUMaterialRef, SUMeshHelperRef, SUModelRef, SUModelStatistics,
    SUPlane3D, SUPoint3D, SUSceneRef, SUSectionPlaneRef, SUShadowInfoRef, SUTextureRef,
    SUTextureWriterRef, SUTransformation, SUTypedValueRef, SUVector3D, SketchUpApi,
    SuMeshHelperGuard, SuTextureWriterGuard, SuTypedValueGuard, SU_ERROR_NONE,
};
use crate::version::check_expected_version;

const INCH_TO_MM: f64 = 25.4;
const INCH_TO_M: f64 = 0.0254;
const SKP_MAGIC_TEXT: &str = "SketchUp Model";
const MAX_THUMB_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ZIP_SCAN_BYTES: u64 = 512 * 1024 * 1024;
const ZIP_BOMB_RATIO_THRESHOLD_BYTES: u64 = 64 * 1024 * 1024;
const ZIP_BOMB_MAX_RATIO: u64 = 100;

fn nfc(s: &str) -> String {
    s.nfc().collect()
}

fn round_n(v: f64, decimals: i32) -> f64 {
    let f = 10f64.powi(decimals);
    (v * f).round() / f
}

fn pt_mm(p: SUPoint3D) -> Value {
    json!([
        round_n(p.x * INCH_TO_MM, 2),
        round_n(p.y * INCH_TO_MM, 2),
        round_n(p.z * INCH_TO_MM, 2)
    ])
}

fn vec_round(v: SUVector3D, decimals: i32) -> Value {
    json!([
        round_n(v.x, decimals),
        round_n(v.y, decimals),
        round_n(v.z, decimals)
    ])
}

#[path = "../../../rust/paths.rs"]
mod paths;
pub use paths::canonicalize_strict;
pub use paths::resolve_best_effort as normalize_path_best_effort;

/// Compare the files after resolving existing ancestors, including cases
/// where creating a missing directory makes a following ".." traversable.
pub fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    let a = normalize_path_best_effort(a);
    let b = normalize_path_best_effort(b);
    a == b
        || matches!(
            (fs::metadata(&a), fs::metadata(&b)),
            (Ok(ma), Ok(mb)) if ma.dev() == mb.dev() && ma.ino() == mb.ino()
        )
}

/// Validate a single-segment output filename stem (rejects path separators, traversal, and leading/trailing whitespace).
pub fn validate_export_stem(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err("Export 'name' must not be empty".to_string());
    }
    if raw.trim() != raw {
        return Err(format!(
            "Export 'name' must not have leading or trailing whitespace: '{raw}'"
        ));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(format!(
            "Export 'name' must not contain control characters: {raw:?}"
        ));
    }
    if raw.contains('/') || raw.contains('\\') || raw.contains('\0') {
        return Err(format!(
            "Export 'name' must be a single filename without path separators: '{raw}'"
        ));
    }
    if raw == "." || raw == ".." {
        return Err(format!(
            "Export 'name' must not contain relative path traversal ('..'): '{raw}'"
        ));
    }
    let mut comps = Path::new(raw).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(raw.to_string()),
        _ => Err(format!("Invalid export 'name': '{raw}'")),
    }
}

/// Normalize parent directories of an output file path without dereferencing the leaf
/// or creating nonexistent intermediate directories.
fn resolve_output_path(dst: &Path) -> Result<PathBuf, String> {
    let raw = dst.to_string_lossy();
    if raw.is_empty()
        || raw.ends_with('/')
        || raw.ends_with("/.")
        || raw.ends_with("/..")
        || matches!(raw.as_ref(), "." | "..")
    {
        return Err(format!("Output path '{}' is a directory", dst.display()));
    }
    let leaf = dst
        .file_name()
        .ok_or_else(|| format!("Output path '{}' has no filename", dst.display()))?;
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(normalize_file_parent(parent)?.join(leaf))
}

/// Atomically publish bytes to `dst` while refusing to alias `src_guard` and honoring `overwrite`.
fn write_bytes_safe(
    src_guard: Option<&Path>,
    dst: &Path,
    bytes: &[u8],
    overwrite: bool,
) -> Result<PathBuf, String> {
    let resolved_dst = resolve_output_path(dst)?;
    if let Some(src) = src_guard {
        if paths_refer_to_same_file(src, &resolved_dst) {
            return Err(format!(
                "Refusing to overwrite source file '{}' via output path '{}'",
                src.display(),
                dst.display()
            ));
        }
    }
    if let Ok(meta) = fs::symlink_metadata(&resolved_dst) {
        if meta.is_dir() || (meta.is_symlink() && resolved_dst.is_dir()) {
            return Err(format!(
                "Output path '{}' is an existing directory",
                resolved_dst.display()
            ));
        }
        if !overwrite {
            return Err(format!(
                "{} already exists (pass overwrite=true to replace it).",
                resolved_dst.display()
            ));
        }
    }
    let parent = resolved_dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create parent dir '{}': {e}", parent.display()))?;

    let dst = resolved_dst.as_path();
    if !overwrite {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dst)
            .map_err(|e| format!("Failed to create '{}': {e}", dst.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("Failed to write '{}': {e}", dst.display()))?;
        f.sync_all()
            .map_err(|e| format!("Failed to sync '{}': {e}", dst.display()))?;
    } else {
        let tmp_dir = TempDir::new_in(parent).map_err(|e| {
            format!(
                "Failed to create staging dir in '{}': {e}",
                parent.display()
            )
        })?;
        let tmp_file = tmp_dir.path().join("payload.tmp");
        {
            let mut f =
                File::create(&tmp_file).map_err(|e| format!("Failed to create temp file: {e}"))?;
            f.write_all(bytes)
                .map_err(|e| format!("Failed to write temp file: {e}"))?;
            f.sync_all()
                .map_err(|e| format!("Failed to sync temp file: {e}"))?;
        }
        fs::rename(&tmp_file, dst)
            .map_err(|e| format!("Failed to publish '{}': {e}", dst.display()))?;
    }
    Ok(normalize_path_best_effort(dst))
}

/// Validate PNG bytes strictly by checking the 8-byte signature, decoding header & full image
/// frame with CRC verification, and finishing through `IEND`.
pub fn validate_png_bytes(bytes: &[u8]) -> Result<(u32, u32), String> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < PNG_SIG.len() || &bytes[..8] != PNG_SIG {
        return Err("Missing PNG signature".to_string());
    }
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("Invalid PNG header/chunks: {e}"))?;
    let info = reader.info();
    if info.width == 0 || info.height == 0 {
        return Err("PNG has zero width or height".to_string());
    }
    let buf_size = reader.output_buffer_size();
    if buf_size == 0 || buf_size > 128 * 1024 * 1024 {
        return Err(format!("Unsupported PNG decoded buffer size: {buf_size}"));
    }
    let mut buf = vec![0u8; buf_size];
    let frame = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("Corrupt PNG image data: {e}"))?;
    if frame.width == 0 || frame.height == 0 {
        return Err("Decoded PNG frame has zero dimensions".to_string());
    }
    reader
        .finish()
        .map_err(|e| format!("Corrupt or truncated PNG trailing chunks/IEND: {e}"))?;
    // Ensure valid CRC32 on EVERY PNG chunk (including ancillary chunks like tEXt)
    // and no trailing garbage bytes after IEND (matching Python skp_audit.py).
    fn png_crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }
    let mut pos = PNG_SIG.len();
    let mut seen_iend = false;
    let mut seen_idat = false;
    let mut idat_ended = false;
    let mut idat_bytes: Vec<u8> = Vec::new();
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let ctype = &bytes[pos + 4..pos + 8];
        let crc_start = pos
            .checked_add(8)
            .and_then(|v| v.checked_add(len))
            .ok_or_else(|| "Corrupt PNG chunk length".to_string())?;
        let next = crc_start
            .checked_add(4)
            .ok_or_else(|| "Corrupt PNG chunk length".to_string())?;
        if next > bytes.len() {
            return Err("Truncated PNG chunk".to_string());
        }
        let stored_crc = u32::from_be_bytes([
            bytes[crc_start],
            bytes[crc_start + 1],
            bytes[crc_start + 2],
            bytes[crc_start + 3],
        ]);
        let calc_crc = png_crc32(&bytes[pos + 4..crc_start]);
        if stored_crc != calc_crc {
            return Err(format!(
                "CRC mismatch in PNG chunk '{}'",
                String::from_utf8_lossy(ctype)
            ));
        }
        if ctype == b"IDAT" {
            if idat_ended {
                return Err("Non-consecutive PNG IDAT chunks".to_string());
            }
            seen_idat = true;
            idat_bytes.extend_from_slice(&bytes[pos + 8..crc_start]);
        } else if seen_idat {
            idat_ended = true;
        }
        pos = next;
        if ctype == b"IEND" {
            if len != 0 {
                return Err("Non-empty PNG IEND chunk".to_string());
            }
            seen_iend = true;
            break;
        }
    }
    if !seen_iend || pos != bytes.len() {
        return Err("Unexpected trailing bytes after PNG IEND chunk".to_string());
    }
    // Verify bounded IDAT zlib stream inflates to the EXACT expected PNG scanline size
    // (rejects 160 MB IDAT decompression bombs appended after a valid 1x1 frame).
    if idat_bytes.len() < 6 {
        return Err("Truncated PNG IDAT zlib stream".to_string());
    }
    let cmf = idat_bytes[0];
    let flg = idat_bytes[1];
    if (cmf & 0x0F) != 8 || (u16::from(cmf) * 256 + u16::from(flg)) % 31 != 0 {
        return Err("Invalid PNG IDAT zlib header".to_string());
    }
    let zlib_hdr = if (flg & 0x20) != 0 { 6 } else { 2 };
    if idat_bytes.len() < zlib_hdr + 4 {
        return Err("Truncated PNG IDAT zlib stream".to_string());
    }
    let expected_raw: usize = {
        let info = reader.info();
        let samples: usize = match info.color_type {
            png::ColorType::Grayscale | png::ColorType::Indexed => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
        };
        let bpp_bits = samples * (info.bit_depth as usize);
        let w = info.width as usize;
        let h = info.height as usize;
        if info.interlaced {
            const ADAM7: [(usize, usize, usize, usize); 7] = [
                (0, 0, 8, 8),
                (4, 0, 8, 8),
                (0, 4, 4, 8),
                (2, 0, 4, 4),
                (0, 2, 2, 4),
                (1, 0, 2, 2),
                (0, 1, 1, 2),
            ];
            let mut total = 0usize;
            for (x0, y0, dx, dy) in ADAM7 {
                let pw = if w > x0 { (w - x0).div_ceil(dx) } else { 0 };
                let ph = if h > y0 { (h - y0).div_ceil(dy) } else { 0 };
                if pw > 0 && ph > 0 {
                    let row = (pw * bpp_bits).div_ceil(8) + 1;
                    total = total
                        .checked_add(ph.checked_mul(row).ok_or("PNG size overflow")?)
                        .ok_or("PNG size overflow")?;
                }
            }
            total
        } else {
            let row = (w * bpp_bits).div_ceil(8) + 1;
            h.checked_mul(row).ok_or("PNG size overflow")?
        }
    };
    if expected_raw == 0 || expected_raw > 128 * 1024 * 1024 {
        return Err(format!("Unsupported PNG decoded size: {expected_raw}"));
    }
    let deflate_slice = &idat_bytes[zlib_hdr..idat_bytes.len() - 4];
    let stored_adler = u32::from_be_bytes([
        idat_bytes[idat_bytes.len() - 4],
        idat_bytes[idat_bytes.len() - 3],
        idat_bytes[idat_bytes.len() - 2],
        idat_bytes[idat_bytes.len() - 1],
    ]);
    // Wrap the raw DEFLATE payload in a minimal single-entry in-memory ZIP so `zip`'s
    // safe DEFLATE decoder reads AT MOST `expected_raw + 1` bytes (stops bombs immediately).
    fn inflate_raw_deflate_bounded(
        deflate_slice: &[u8],
        expected_raw: usize,
        expected_crc: Option<u32>,
    ) -> Result<Vec<u8>, String> {
        let comp_len = u32::try_from(deflate_slice.len()).map_err(|_| "PNG IDAT too large")?;
        let crc_val = expected_crc.unwrap_or(0);
        let mut mem_zip = Vec::with_capacity(deflate_slice.len() + 128);
        // Local file header (30 + 1 bytes)
        mem_zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        mem_zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
        mem_zip.extend_from_slice(&0u16.to_le_bytes()); // flags
        mem_zip.extend_from_slice(&8u16.to_le_bytes()); // DEFLATE
        mem_zip.extend_from_slice(&0u32.to_le_bytes()); // mod time/date
        mem_zip.extend_from_slice(&crc_val.to_le_bytes());
        mem_zip.extend_from_slice(&comp_len.to_le_bytes());
        mem_zip.extend_from_slice(&(expected_raw as u32).to_le_bytes());
        mem_zip.extend_from_slice(&1u16.to_le_bytes()); // fname len
        mem_zip.extend_from_slice(&0u16.to_le_bytes()); // extra len
        mem_zip.push(b'a');
        mem_zip.extend_from_slice(deflate_slice);
        let cd_offset = mem_zip.len() as u32;
        // Central directory header (46 + 1 bytes)
        mem_zip.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        mem_zip.extend_from_slice(&20u16.to_le_bytes());
        mem_zip.extend_from_slice(&20u16.to_le_bytes());
        mem_zip.extend_from_slice(&0u16.to_le_bytes());
        mem_zip.extend_from_slice(&8u16.to_le_bytes());
        mem_zip.extend_from_slice(&0u32.to_le_bytes());
        mem_zip.extend_from_slice(&crc_val.to_le_bytes());
        mem_zip.extend_from_slice(&comp_len.to_le_bytes());
        mem_zip.extend_from_slice(&(expected_raw as u32).to_le_bytes());
        mem_zip.extend_from_slice(&1u16.to_le_bytes());
        mem_zip.extend_from_slice(&0u16.to_le_bytes());
        mem_zip.extend_from_slice(&0u16.to_le_bytes());
        mem_zip.extend_from_slice(&0u16.to_le_bytes());
        mem_zip.extend_from_slice(&0u16.to_le_bytes());
        mem_zip.extend_from_slice(&0u32.to_le_bytes());
        mem_zip.extend_from_slice(&0u32.to_le_bytes());
        mem_zip.push(b'a');
        let cd_size = (mem_zip.len() as u32) - cd_offset;
        // End of central directory (22 bytes)
        mem_zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        mem_zip.extend_from_slice(&0u16.to_le_bytes());
        mem_zip.extend_from_slice(&0u16.to_le_bytes());
        mem_zip.extend_from_slice(&1u16.to_le_bytes());
        mem_zip.extend_from_slice(&1u16.to_le_bytes());
        mem_zip.extend_from_slice(&cd_size.to_le_bytes());
        mem_zip.extend_from_slice(&cd_offset.to_le_bytes());
        mem_zip.extend_from_slice(&0u16.to_le_bytes());

        let mut za = zip::ZipArchive::new(Cursor::new(mem_zip))
            .map_err(|e| format!("PNG IDAT verify: {e}"))?;
        let mut zf = za
            .by_index(0)
            .map_err(|e| format!("PNG IDAT verify: {e}"))?;
        let mut inflated = Vec::with_capacity(expected_raw.min(1024 * 1024));
        let mut chunk = [0u8; 8192];
        loop {
            let want = (expected_raw + 1 - inflated.len()).min(chunk.len());
            match zf.read(&mut chunk[..want]) {
                Ok(0) => break,
                Ok(n) => {
                    inflated.extend_from_slice(&chunk[..n]);
                    if inflated.len() > expected_raw {
                        return Err(format!(
                            "PNG IDAT decompressed size exceeds expected {expected_raw} bytes"
                        ));
                    }
                }
                Err(e)
                    if expected_crc.is_none()
                        && e.kind() == std::io::ErrorKind::InvalidData
                        && inflated.len() == expected_raw =>
                {
                    // Crc32Reader checked our 0-placeholder CRC only after DEFLATE reached exact EOF.
                    break;
                }
                Err(e) => return Err(format!("Corrupt PNG IDAT deflate stream: {e}")),
            }
        }
        Ok(inflated)
    }

    let inflated = inflate_raw_deflate_bounded(deflate_slice, expected_raw, None)?;
    if inflated.len() != expected_raw {
        return Err(format!(
            "Decoded PNG IDAT byte length {} != expected {expected_raw}",
            inflated.len()
        ));
    }
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in &inflated {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    if ((s2 << 16) | s1) != stored_adler {
        return Err("PNG IDAT Adler-32 checksum mismatch".to_string());
    }
    // RFC 1951: the final byte of a valid DEFLATE stream always contains at least 1 bit
    // of the final block / EOB marker. If removing the final byte still cleanly reaches
    // DEFLATE EOF with identical payload & CRC32, trailing garbage bytes were appended.
    if deflate_slice.len() > 1 {
        let crc = png_crc32(&inflated);
        if let Ok(short_inflated) = inflate_raw_deflate_bounded(
            &deflate_slice[..deflate_slice.len() - 1],
            expected_raw,
            Some(crc),
        ) {
            if short_inflated.len() == expected_raw {
                return Err("Unexpected trailing data in PNG IDAT after zlib stream".to_string());
            }
        }
    }
    Ok((frame.width, frame.height))
}

/// Validate JPEG bytes strictly by checking SOI magic, bounding decoded pixel buffer size
/// before allocation (128 MiB cap), and performing a full entropy/frame decode.
pub fn validate_jpeg_bytes(bytes: &[u8]) -> Result<(u16, u16), String> {
    const MAX_JPEG_DECODED_BYTES: usize = 128 * 1024 * 1024;
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err("Missing JPEG SOI signature".to_string());
    }
    let mut decoder = jpeg_decoder::Decoder::new(Cursor::new(bytes));
    decoder
        .read_info()
        .map_err(|e| format!("Invalid JPEG header/metadata: {e}"))?;
    let info = decoder
        .info()
        .ok_or_else(|| "JPEG missing frame metadata".to_string())?;
    if info.width == 0 || info.height == 0 {
        return Err("JPEG has zero width or height".to_string());
    }
    let bpp = info.pixel_format.pixel_bytes();
    let decoded_bytes = usize::from(info.width)
        .checked_mul(usize::from(info.height))
        .and_then(|px| px.checked_mul(bpp))
        .ok_or_else(|| "JPEG decoded pixel buffer size overflow".to_string())?;
    if decoded_bytes == 0 || decoded_bytes > MAX_JPEG_DECODED_BYTES {
        return Err(format!(
            "Unsupported JPEG decoded buffer size: {}x{} ({decoded_bytes} bytes exceeds {} MiB limit)",
            info.width,
            info.height,
            MAX_JPEG_DECODED_BYTES / (1024 * 1024)
        ));
    }
    let pixels = decoder
        .decode()
        .map_err(|e| format!("Corrupt JPEG image data: {e}"))?;
    if pixels.is_empty() {
        return Err("Decoded JPEG frame is empty".to_string());
    }
    Ok((info.width, info.height))
}

/// Reject empty or POSIX directory-syntax paths (`trailing /`, `/.`, `/..`, `.`, `..`).
pub(crate) fn is_dir_like_path(raw: &str) -> bool {
    raw.is_empty()
        || raw.ends_with('/')
        || raw.ends_with("/.")
        || raw.ends_with("/..")
        || matches!(raw, "." | "..")
}

/// Canonical APFS-equivalent path comparison key (Unicode NFC + full Unicode case-folding).
pub(crate) fn apfs_path_key(path: &Path) -> String {
    use unicode_normalization::UnicodeNormalization;
    normalize_path_best_effort(path)
        .to_string_lossy()
        .nfc()
        .collect::<String>()
        .to_lowercase()
}

/// POSIX-faithful directory target normalization:
/// - `<symlink_dir>/..` and `<symlink_dir>/real_sub/../..` dereference `<symlink_dir>` before `..`
/// - `<regular_file>/..` and `<regular_file>/child` fail with ENOTDIR
/// - `<symlink_dir>/missing/..` and `<symlink_dir>/real_sub/..` preserve `<symlink_dir>`
///   undereferenced as the final leaf so `symlink_metadata` preflight checks catch it.
pub(crate) fn normalize_dir_target(dir: &Path) -> Result<PathBuf, String> {
    use std::path::Component;
    let mut cur = if dir.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir()
            .and_then(fs::canonicalize)
            .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default())
    };
    let mut symlinks_followed = 0usize;
    for comp in dir.components() {
        match comp {
            Component::Prefix(p) => cur.push(p.as_os_str()),
            Component::RootDir => cur.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::Normal(part) => {
                if !cur.as_os_str().is_empty() {
                    match fs::symlink_metadata(&cur) {
                        Ok(lm) => {
                            if lm.file_type().is_symlink() {
                                match fs::metadata(&cur) {
                                    Ok(m) if m.is_dir() => {}
                                    Ok(_) => {
                                        return Err(format!(
                                            "Not a directory: '{}'",
                                            cur.display()
                                        ));
                                    }
                                    Err(e) => {
                                        return Err(format!(
                                            "Cannot traverse symlink '{}': {e}",
                                            cur.display()
                                        ));
                                    }
                                }
                            } else if !lm.is_dir() {
                                return Err(format!("Not a directory: '{}'", cur.display()));
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => {
                            return Err(format!("Cannot traverse '{}': {e}", cur.display()));
                        }
                    }
                }
                cur.push(part);
            }
            Component::ParentDir => match fs::symlink_metadata(&cur) {
                Ok(m) if m.file_type().is_symlink() => {
                    symlinks_followed += 1;
                    if symlinks_followed > 40 {
                        return Err(format!("Too many symlink levels in '{}'", dir.display()));
                    }
                    let canon = fs::canonicalize(&cur)
                        .map_err(|e| format!("Cannot resolve symlink '{}': {e}", cur.display()))?;
                    if !canon.is_dir() {
                        return Err(format!("Not a directory: '{}'", cur.display()));
                    }
                    fs::symlink_metadata(canon.join(".."))
                        .map_err(|e| format!("Cannot traverse '{}': {e}", cur.display()))?;
                    cur = canon;
                    cur.pop();
                }
                Ok(m) if !m.is_dir() => {
                    return Err(format!("Not a directory: '{}'", cur.display()));
                }
                Ok(_) => {
                    fs::symlink_metadata(cur.join(".."))
                        .map_err(|e| format!("Cannot traverse '{}': {e}", cur.display()))?;
                    cur.pop();
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    cur.pop();
                }
                Err(e) => {
                    return Err(format!("Cannot traverse '{}': {e}", cur.display()));
                }
            },
        }
    }
    match (cur.parent(), cur.file_name()) {
        (Some(parent), Some(leaf)) if !parent.as_os_str().is_empty() => {
            Ok(paths::resolve_output_parent(parent)
                .map_err(|e| format!("Invalid output directory '{}': {e}", parent.display()))?
                .join(leaf))
        }
        _ => Ok(normalize_path_best_effort(&cur)),
    }
}

/// Normalize a parent directory path for an output FILE (`<parent>/<leaf>`),
/// rejecting direct dangling symlinks, symlink loops, and non-directory targets.
pub(crate) fn normalize_file_parent(parent: &Path) -> Result<PathBuf, String> {
    let resolved = normalize_dir_target(parent)?;
    match fs::symlink_metadata(&resolved) {
        Ok(m) if m.file_type().is_symlink() => {
            let target_meta = fs::metadata(&resolved).map_err(|e| {
                format!(
                    "Output parent '{}' is a dangling or invalid symlink: {e}",
                    resolved.display()
                )
            })?;
            if !target_meta.is_dir() {
                return Err(format!(
                    "Output parent '{}' is not a directory",
                    resolved.display()
                ));
            }
        }
        Ok(m) if !m.is_dir() => {
            return Err(format!(
                "Output parent '{}' is not a directory",
                resolved.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "Invalid output parent '{}': {e}",
                resolved.display()
            ));
        }
    }
    Ok(resolved)
}

pub(crate) fn ensure_dir_tracking(dir: &Path, created: &mut Vec<PathBuf>) -> Result<(), String> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    let dir_buf = normalize_dir_target(dir)?;
    let dir = dir_buf.as_path();
    if let Ok(meta) = fs::metadata(dir) {
        if meta.is_dir() {
            return Ok(());
        }
        return Err(format!(
            "Target directory '{}' exists and is not a directory",
            dir.display()
        ));
    }
    if fs::symlink_metadata(dir).is_ok() {
        return Err(format!(
            "Target directory '{}' exists as a broken symlink or non-directory",
            dir.display()
        ));
    }
    let mut missing = Vec::new();
    let mut cur = dir;
    while !cur.as_os_str().is_empty() && fs::symlink_metadata(cur).is_err() {
        missing.push(cur.to_path_buf());
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p,
            _ => break,
        }
    }
    for d in missing.into_iter().rev() {
        fs::create_dir(&d)
            .map_err(|e| format!("Failed to create directory '{}': {e}", d.display()))?;
        created.push(d);
    }
    Ok(())
}

/// Only retire the exact companions that were switched off for this OBJ.
pub(crate) fn disabled_metadata(
    folder: &Path,
    stem: &str,
    cameras: bool,
    lights: bool,
    sun: bool,
) -> Vec<PathBuf> {
    [("cameras", cameras), ("lights", lights), ("sun", sun)]
        .into_iter()
        .filter(|(_, enabled)| !enabled)
        .map(|(key, _)| folder.join(format!("{stem}_{key}.json")))
        .collect()
}

/// Pre-validate and transactionally publish a batch of `(staged_src, final_dst)` files into
/// `dest_root`. Entries in `retire` are backed up without replacement on
/// overwrite and restored with the other destinations on rollback.
///
/// Guarantees:
/// - Pre-checks EVERY destination path and ancestor BEFORE modifying a single byte in `dest_root`.
/// - Always rejects existing directories (or symlinks to directories) even when `overwrite=true`.
/// - When `overwrite=false`, fails cleanly if ANY target already exists, modifying zero files.
/// - When `overwrite=true`, backs up existing targets into a same-volume rollback directory before
///   replacing; if ANY publish step fails, restores every backed-up file and removes newly placed
///   files/directories.
pub fn publish_staged_files_transactionally(
    staged_pairs: &[(PathBuf, PathBuf)],
    retire: &[PathBuf],
    dest_root: &Path,
    src_guard: Option<&Path>,
    overwrite: bool,
) -> Result<(), String> {
    // For a generated bundle only the root was chosen by the caller. Never
    // follow a link in an automatic subdirectory such as room_textures.
    // Explicit JSON/DXF destinations use the multi-path publisher directly.
    for dst in retire.iter().chain(staged_pairs.iter().map(|(_, dst)| dst)) {
        for dir in dst.ancestors().skip(1).take_while(|p| *p != dest_root) {
            if fs::symlink_metadata(dir).is_ok_and(|m| m.is_symlink()) {
                return Err(format!(
                    "Export subdirectory '{}' is a symlink; refusing to redirect output",
                    dir.display()
                ));
            }
        }
    }
    publish_staged_files_with_hook(
        staged_pairs,
        retire,
        dest_root,
        src_guard,
        overwrite,
        |_| Ok(()),
    )
}

pub(crate) fn publish_staged_files_with_hook<F>(
    staged_pairs: &[(PathBuf, PathBuf)],
    retire: &[PathBuf],
    dest_root: &Path,
    src_guard: Option<&Path>,
    overwrite: bool,
    mut before_commit_idx: F,
) -> Result<(), String>
where
    F: FnMut(usize) -> Result<(), String>,
{
    if staged_pairs.is_empty() {
        return Err("No staged files to publish".to_string());
    }

    // Phase 1: Comprehensive pre-flight validation with ZERO writes to dest_root.
    if fs::symlink_metadata(dest_root).is_ok() {
        let is_dir = fs::metadata(dest_root).map(|m| m.is_dir()).unwrap_or(false);
        if !is_dir {
            return Err(format!(
                "Output folder '{}' exists and is not a directory",
                dest_root.display()
            ));
        }
    }

    let norm_root = normalize_path_best_effort(dest_root);
    let mut seen_dsts: HashSet<String> = HashSet::new();
    let mut conflicts: Vec<String> = Vec::new();

    for (src, _) in staged_pairs {
        let src_meta = fs::metadata(src)
            .map_err(|e| format!("Staged file '{}' is missing: {e}", src.display()))?;
        if !src_meta.is_file() {
            return Err(format!(
                "Staged path '{}' is not a regular file",
                src.display()
            ));
        }
    }
    // Removal is a backup without a replacement. Never touch omitted files
    // on create-only exports, or accept non-files as stale metadata.
    let retire = if overwrite { retire } else { &[] };
    let targets = || retire.iter().chain(staged_pairs.iter().map(|(_, dst)| dst));
    for (idx, dst) in targets().enumerate() {
        let norm_key = apfs_path_key(dst);
        if !seen_dsts.insert(norm_key) {
            return Err(format!(
                "Duplicate publish target detected: '{}'",
                dst.display()
            ));
        }
        if let Some(guard) = src_guard {
            if paths_refer_to_same_file(guard, dst) {
                return Err(format!(
                    "Refusing to overwrite input file '{}' via target '{}'",
                    guard.display(),
                    dst.display()
                ));
            }
        }

        // Verify no existing ancestor between dest_root and dst.parent() is a non-directory.
        let mut cur = dst.parent();
        while let Some(anc) = cur {
            if anc.as_os_str().is_empty() || normalize_path_best_effort(anc) == norm_root {
                break;
            }
            if fs::symlink_metadata(anc).is_ok() {
                let is_dir = fs::metadata(anc).map(|m| m.is_dir()).unwrap_or(false);
                if !is_dir {
                    return Err(format!(
                        "Destination parent '{}' exists and is not a directory",
                        anc.display()
                    ));
                }
            }
            cur = anc.parent();
        }

        if let Ok(smeta) = fs::symlink_metadata(dst) {
            if idx < retire.len() && !smeta.is_file() {
                return Err(format!(
                    "Cannot retire non-file metadata '{}'",
                    dst.display()
                ));
            }
            if smeta.is_dir() {
                return Err(format!(
                    "Target path '{}' is an existing directory; refusing to overwrite",
                    dst.display()
                ));
            }
            if smeta.file_type().is_symlink()
                && fs::metadata(dst).map(|m| m.is_dir()).unwrap_or(false)
            {
                return Err(format!(
                    "Target path '{}' is a symlink to a directory; refusing to overwrite",
                    dst.display()
                ));
            }
            if !overwrite {
                conflicts.push(dst.display().to_string());
            }
        }
    }

    if !overwrite && !conflicts.is_empty() {
        return Err(format!(
            "Export aborted (overwrite=false): target file(s) already exist: {}",
            conflicts.join(", ")
        ));
    }

    // Phase 2: Stage copies onto the destination volume + prepare rollback directory.
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let cleanup_dirs = |dirs: &[PathBuf]| {
        for d in dirs.iter().rev() {
            let _ = fs::remove_dir(d);
        }
    };

    if let Err(e) = ensure_dir_tracking(dest_root, &mut created_dirs) {
        cleanup_dirs(&created_dirs);
        return Err(e);
    }

    let tx_dir = match TempDir::new_in(dest_root) {
        Ok(d) => d,
        Err(e) => {
            cleanup_dirs(&created_dirs);
            return Err(format!(
                "Failed to create transaction dir in '{}': {e}",
                dest_root.display()
            ));
        }
    };
    let stage_dir = tx_dir.path().join("stage");
    let backup_dir = tx_dir.path().join("backup");
    if let Err(e) = fs::create_dir_all(&stage_dir).and_then(|()| fs::create_dir_all(&backup_dir)) {
        drop(tx_dir);
        cleanup_dirs(&created_dirs);
        return Err(format!("Failed to initialize transaction subdirs: {e}"));
    }

    // Copy all staged payloads onto the destination volume BEFORE touching any real target.
    for (idx, (src, _)) in staged_pairs.iter().enumerate() {
        let same_vol = stage_dir.join(format!("item_{idx}"));
        if let Err(e) = fs::copy(src, &same_vol) {
            drop(tx_dir);
            cleanup_dirs(&created_dirs);
            return Err(format!(
                "Failed to stage '{}' onto destination volume: {e}",
                src.display()
            ));
        }
    }

    // Ensure all intermediate target subdirectories exist.
    for (_, dst) in staged_pairs {
        if let Some(parent) = dst.parent() {
            if let Err(e) = ensure_dir_tracking(parent, &mut created_dirs) {
                drop(tx_dir);
                cleanup_dirs(&created_dirs);
                return Err(e);
            }
        }
    }

    // Phase 3: Commit with full backup + rollback on any failure.
    let mut moved_backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut placed_new: Vec<PathBuf> = Vec::new();
    let commit = (|| -> Result<(), String> {
        for (idx, dst) in targets().enumerate() {
            before_commit_idx(idx)?;
            if overwrite {
                match fs::symlink_metadata(dst) {
                    Ok(meta) if idx < retire.len() && !meta.is_file() => {
                        return Err(format!("Metadata '{}' is no longer a file", dst.display()));
                    }
                    Ok(_) if dst.is_dir() => {
                        return Err(format!(
                            "Target '{}' became a directory during publish",
                            dst.display()
                        ));
                    }
                    Ok(_) => {
                        let backup = backup_dir.join(format!("bak_{idx}"));
                        fs::rename(dst, &backup)
                            .map_err(|e| format!("Failed to back up '{}': {e}", dst.display()))?;
                        moved_backups.push((backup, dst.clone()));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("Cannot inspect '{}': {e}", dst.display())),
                }
            }
            if idx < retire.len() {
                continue;
            }
            let same_vol = stage_dir.join(format!("item_{}", idx - retire.len()));
            if overwrite {
                fs::rename(&same_vol, dst)
                    .map_err(|e| format!("Failed to publish '{}': {e}", dst.display()))?;
            } else if fs::hard_link(&same_vol, dst).is_err() {
                // Filesystems without hard links: record ownership immediately,
                // so a failed copy/sync cannot leave a partial file behind.
                let mut src = File::open(&same_vol).map_err(|e| e.to_string())?;
                let mut out = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(dst)
                    .map_err(|e| {
                        format!("Cannot create '{}' (overwrite=false): {e}", dst.display())
                    })?;
                placed_new.push(dst.clone());
                std::io::copy(&mut src, &mut out)
                    .and_then(|_| out.sync_all())
                    .map_err(|e| format!("Cannot copy to '{}': {e}", dst.display()))?;
                continue;
            }
            placed_new.push(dst.clone());
        }
        Ok(())
    })();
    if let Err(err) = commit {
        let mut failures = Vec::new();
        for path in placed_new.iter().rev() {
            if let Err(e) = fs::remove_file(path) {
                failures.push(format!("remove '{}': {e}", path.display()));
            }
        }
        for (backup, original) in moved_backups.iter().rev() {
            if let Err(e) = fs::rename(backup, original) {
                failures.push(format!("restore '{}': {e}", original.display()));
            }
        }
        if !failures.is_empty() {
            // Never discard a backup after a failed restore.
            let retained = tx_dir.keep();
            return Err(format!(
                "{err}; rollback incomplete: {}. Transaction retained at '{}'",
                failures.join(", "),
                retained.display()
            ));
        }
        drop(tx_dir);
        cleanup_dirs(&created_dirs);
        return Err(format!("{err} (destination rolled back cleanly)"));
    }
    Ok(())
}

fn publish_file(src: &Path, dst: &Path, overwrite: bool) -> Result<(), String> {
    let resolved_dst = resolve_output_path(dst)?;
    let dst = resolved_dst.as_path();
    if let Ok(meta) = fs::symlink_metadata(dst) {
        if meta.is_dir() || (meta.is_symlink() && dst.is_dir()) {
            return Err(format!(
                "Output path '{}' is an existing directory",
                dst.display()
            ));
        }
        if !overwrite {
            return Err(format!(
                "{} already exists (pass overwrite=true to replace it).",
                dst.display()
            ));
        }
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create dir '{}': {e}", parent.display()))?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // Cross-device fallback: copy to sibling temp file, then move/link into place.
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp_dir = TempDir::new_in(parent)
        .map_err(|e| format!("Failed to create temp dir in '{}': {e}", parent.display()))?;
    let sibling = tmp_dir.path().join("staged.tmp");
    fs::copy(src, &sibling)
        .map_err(|e| format!("Failed to stage copy to '{}': {e}", dst.display()))?;
    if !overwrite {
        if fs::hard_link(&sibling, dst).is_err() {
            if fs::symlink_metadata(dst).is_ok() {
                return Err(format!(
                    "{} already exists (pass overwrite=true to replace it).",
                    dst.display()
                ));
            }
            fs::rename(&sibling, dst)
                .map_err(|e| format!("Failed to publish '{}': {e}", dst.display()))?;
        }
    } else {
        fs::rename(&sibling, dst)
            .map_err(|e| format!("Failed to publish '{}': {e}", dst.display()))?;
    }
    Ok(())
}

fn bbox_is_valid(bb: &SUBoundingBox3D) -> bool {
    bb.min_point.x <= bb.max_point.x
        && bb.min_point.y <= bb.max_point.y
        && bb.min_point.z <= bb.max_point.z
        && bb.min_point.x.is_finite()
        && bb.max_point.x.is_finite()
        && bb.min_point.y.is_finite()
        && bb.max_point.y.is_finite()
        && bb.min_point.z.is_finite()
        && bb.max_point.z.is_finite()
}

fn transform_bbox(bb: &SUBoundingBox3D, tr: &SUTransformation) -> Option<SUBoundingBox3D> {
    if !bbox_is_valid(bb) {
        return None;
    }
    let xs = [bb.min_point.x, bb.max_point.x];
    let ys = [bb.min_point.y, bb.max_point.y];
    let zs = [bb.min_point.z, bb.max_point.z];
    let mut min_p = SUPoint3D {
        x: f64::INFINITY,
        y: f64::INFINITY,
        z: f64::INFINITY,
    };
    let mut max_p = SUPoint3D {
        x: f64::NEG_INFINITY,
        y: f64::NEG_INFINITY,
        z: f64::NEG_INFINITY,
    };
    for &x in &xs {
        for &y in &ys {
            for &z in &zs {
                let tp = tr.transform_point(SUPoint3D { x, y, z });
                min_p.x = min_p.x.min(tp.x);
                min_p.y = min_p.y.min(tp.y);
                min_p.z = min_p.z.min(tp.z);
                max_p.x = max_p.x.max(tp.x);
                max_p.y = max_p.y.max(tp.y);
                max_p.z = max_p.z.max(tp.z);
            }
        }
    }
    Some(SUBoundingBox3D {
        min_point: min_p,
        max_point: max_p,
    })
}

fn bbox_mm_json(bb: &SUBoundingBox3D) -> Value {
    let w = (bb.max_point.x - bb.min_point.x) * INCH_TO_MM;
    let d = (bb.max_point.y - bb.min_point.y) * INCH_TO_MM;
    let h = (bb.max_point.z - bb.min_point.z) * INCH_TO_MM;
    json!({
        "min": pt_mm(bb.min_point),
        "max": pt_mm(bb.max_point),
        "size": [round_n(w, 2), round_n(d, 2), round_n(h, 2)]
    })
}

fn bbox_intersects_mm(bb: &SUBoundingBox3D, box_mm: &[f64; 6]) -> bool {
    let mn = [
        bb.min_point.x * INCH_TO_MM,
        bb.min_point.y * INCH_TO_MM,
        bb.min_point.z * INCH_TO_MM,
    ];
    let mx = [
        bb.max_point.x * INCH_TO_MM,
        bb.max_point.y * INCH_TO_MM,
        bb.max_point.z * INCH_TO_MM,
    ];
    !(mx[0] < box_mm[0]
        || mn[0] > box_mm[3]
        || mx[1] < box_mm[1]
        || mn[1] > box_mm[4]
        || mx[2] < box_mm[2]
        || mn[2] > box_mm[5])
}

/// Exact 3D plane vs AABB intersection test after transforming a local `SUPlane3D` by `parent_tr`.
pub fn plane_intersects_box_mm(
    plane: &SUPlane3D,
    parent_tr: &SUTransformation,
    box_mm: &[f64; 6],
) -> bool {
    let n2 = plane.a * plane.a + plane.b * plane.b + plane.c * plane.c;
    if !n2.is_finite() || n2 < 1e-18 {
        return false;
    }
    let local_p0 = SUPoint3D {
        x: -plane.a * plane.d / n2,
        y: -plane.b * plane.d / n2,
        z: -plane.c * plane.d / n2,
    };
    let wp0 = parent_tr.transform_point(local_p0);
    let wn = parent_tr.transform_normal(SUVector3D {
        x: plane.a,
        y: plane.b,
        z: plane.c,
    });
    let xs = [box_mm[0] / INCH_TO_MM, box_mm[3] / INCH_TO_MM];
    let ys = [box_mm[1] / INCH_TO_MM, box_mm[4] / INCH_TO_MM];
    let zs = [box_mm[2] / INCH_TO_MM, box_mm[5] / INCH_TO_MM];
    let mut min_d = f64::INFINITY;
    let mut max_d = f64::NEG_INFINITY;
    for &x in &xs {
        for &y in &ys {
            for &z in &zs {
                let d = wn.x * (x - wp0.x) + wn.y * (y - wp0.y) + wn.z * (z - wp0.z);
                min_d = min_d.min(d);
                max_d = max_d.max(d);
            }
        }
    }
    min_d <= 1e-5 && max_d >= -1e-5
}

fn compile_nfc_regex(pat: Option<&str>) -> Result<Option<Regex>, String> {
    let Some(raw) = pat else { return Ok(None) };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let normalized = nfc(trimmed);
    RegexBuilder::new(&normalized)
        .case_insensitive(true)
        .build()
        .map(Some)
        .map_err(|e| format!("Invalid regex '{trimmed}': {e}"))
}

// ---- SKP Binary/ZIP Container Audit (strictly read-only) ----

fn major_to_year(major: i64) -> Option<i64> {
    if major >= 13 {
        Some(2000 + major)
    } else if (3..=8).contains(&major) {
        Some(major)
    } else {
        None
    }
}

pub fn parse_skp_header(head: &[u8]) -> Value {
    let limit = head.len().min(256);
    let u16s: Vec<u16> = head[..limit]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&u16s);
    let has_magic = text.contains(SKP_MAGIC_TEXT);
    let re = Regex::new(r"\{(\d+)\.(\d+)(?:\.(\d+))?\}").unwrap();
    if let Some(caps) = re.captures(&text) {
        let major: i64 = caps[1].parse().unwrap_or(0);
        let minor: i64 = caps[2].parse().unwrap_or(0);
        let build: Option<i64> = caps.get(3).and_then(|m| m.as_str().parse().ok());
        let raw = caps[0].trim_matches(|c| c == '{' || c == '}').to_string();
        json!({
            "valid_magic": has_magic,
            "version_raw": raw,
            "major": major,
            "minor": minor,
            "build": build,
            "release_year": major_to_year(major)
        })
    } else {
        json!({
            "valid_magic": has_magic,
            "version_raw": null,
            "major": null,
            "minor": null,
            "build": null,
            "release_year": null
        })
    }
}

pub fn read_skp_header_version(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut buf = [0u8; 256];
    let n = f.read(&mut buf).ok()?;
    parse_skp_header(&buf[..n])
        .get("version_raw")
        .and_then(|v| v.as_str())
        .map(String::from)
}

/// File bytes together with the verified POSIX `FileIdentity` and SHA-256 digest captured
/// atomically (pre-read `fstat` == post-read `fstat` == post-read path `stat`).
pub struct VerifiedFileRead {
    pub identity: FileIdentity,
    pub bytes: Vec<u8>,
    pub sha256: String,
}

/// Verify that pre-read `fstat`, post-read `fstat`, post-read path `stat`, and byte length all agree.
pub fn verify_consistent_file_identity(
    pre_fd: &FileIdentity,
    post_fd: &FileIdentity,
    post_path: &FileIdentity,
    bytes_read: usize,
) -> Result<(), String> {
    if pre_fd != post_fd {
        return Err(format!(
            "File '{}' changed while reading/hashing (fd stat identity changed mid-read)",
            pre_fd.canonical_path.display()
        ));
    }
    if pre_fd != post_path {
        return Err(format!(
            "File '{}' was replaced or modified at path while reading/hashing (path stat identity changed mid-read)",
            pre_fd.canonical_path.display()
        ));
    }
    if bytes_read as u64 != pre_fd.size {
        return Err(format!(
            "File '{}' size changed while reading/hashing (expected {} bytes, read {} bytes)",
            pre_fd.canonical_path.display(),
            pre_fd.size,
            bytes_read
        ));
    }
    Ok(())
}

/// Open a regular file safely without hanging on FIFOs/pipes or accepting trailing `/`.
fn open_regular_nonblock(path: &Path) -> Result<(PathBuf, File, fs::Metadata), String> {
    let raw = path.to_string_lossy();
    if is_dir_like_path(&raw) {
        return Err(format!("Path '{}' is not a regular file", path.display()));
    }
    let canon = paths::canonicalize_strict(path)
        .map_err(|e| format!("Failed to read '{}': {e}", path.display()))?;
    let pre_stat =
        fs::metadata(&canon).map_err(|e| format!("Failed to stat '{}': {e}", path.display()))?;
    if !pre_stat.is_file() {
        return Err(format!("Path '{}' is not a regular file", path.display()));
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK on macOS is 0x0004 (prevents open(2) blocking indefinitely on a FIFO).
        opts.custom_flags(0x0004);
    }
    let file = opts
        .open(&canon)
        .map_err(|e| format!("Failed to read '{}': {e}", path.display()))?;
    let pre_meta = file
        .metadata()
        .map_err(|e| format!("Failed to fstat '{}': {e}", path.display()))?;
    if !pre_meta.is_file() {
        return Err(format!("Path '{}' is not a regular file", path.display()));
    }
    Ok((canon, file, pre_meta))
}

/// Read an entire regular file while capturing pre-read `fstat`, post-read `fstat`, and post-read
/// path `stat` so concurrent rename-replace or in-place mutation fails immediately.
pub fn read_file_with_verified_identity(path: &Path) -> Result<VerifiedFileRead, String> {
    let (canon, mut file, pre_meta) = open_regular_nonblock(path)?;
    let pre_id = FileIdentity::from_metadata(canon.clone(), &pre_meta);

    let mut bytes = Vec::with_capacity(usize::try_from(pre_id.size).unwrap_or(0));
    file.read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read '{}': {e}", path.display()))?;

    let post_fd_meta = file
        .metadata()
        .map_err(|e| format!("Failed to post-fstat '{}': {e}", path.display()))?;
    let post_fd_id = FileIdentity::from_metadata(canon, &post_fd_meta);
    let post_path_id = FileIdentity::from_path(path)?;

    verify_consistent_file_identity(&pre_id, &post_fd_id, &post_path_id, bytes.len())?;

    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let sha256 = hex::encode(hasher.finalize());

    Ok(VerifiedFileRead {
        identity: pre_id,
        bytes,
        sha256,
    })
}

/// Pure read-only container & header audit for `.skp` files (container-only scope).
/// Cross-validates header major version against ZIP container presence, validates embedded
/// thumbnail PNG decoding, and enforces `require_thumbnail` strictly as FAIL when absent.
pub fn audit_skp_container(
    path: &Path,
    expected_version: Option<&str>,
    min_bytes: usize,
    require_thumbnail: bool,
) -> Result<Value, String> {
    audit_skp_with_options(path, expected_version, min_bytes, require_thumbnail, false)
}

/// Container & header audit for `.skp` files with optional `SketchUpAPI.framework` SDK
/// readability verification (`verify_sdk=true`).
pub fn audit_skp_with_options(
    path: &Path,
    expected_version: Option<&str>,
    min_bytes: usize,
    require_thumbnail: bool,
    verify_sdk: bool,
) -> Result<Value, String> {
    audit_skp_internal(
        path,
        expected_version,
        min_bytes,
        require_thumbnail,
        verify_sdk,
    )
    .map(|(report, _, _)| report)
}

fn audit_skp_internal(
    path: &Path,
    expected_version: Option<&str>,
    min_bytes: usize,
    require_thumbnail: bool,
    verify_sdk: bool,
) -> Result<(Value, FileIdentity, String), String> {
    let vread = read_file_with_verified_identity(path)?;
    let raw = &vread.bytes;
    let size = raw.len();
    let sha256 = vread.sha256.clone();
    let header = parse_skp_header(&raw[..size.min(512)]);
    let header_major = header.get("major").and_then(|v| v.as_i64());
    let header_release_year = header.get("release_year").and_then(|v| v.as_i64());

    let mut checks: Vec<Value> = Vec::new();
    let mut add = |status: &str, code: &str, msg: String| {
        checks.push(json!({ "status": status, "code": code, "message": msg }));
    };

    if size < min_bytes {
        add(
            "FAIL",
            "file_too_small",
            format!("File size {size} bytes is below minimum {min_bytes} bytes"),
        );
    } else {
        add(
            "PASS",
            "file_size",
            format!("{size} bytes ({:.2} MB)", size as f64 / 1_048_576.0),
        );
    }

    if header.get("valid_magic").and_then(|v| v.as_bool()) != Some(true) {
        add(
            "FAIL",
            "invalid_magic",
            "Missing UTF-16LE 'SketchUp Model' header signature".into(),
        );
    } else {
        let vr = header
            .get("version_raw")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        add(
            "PASS",
            "magic",
            format!("Valid SketchUp Model header (build {vr})"),
        );
    }

    if header_major.is_none() || header_release_year.is_none() {
        add(
            "FAIL",
            "invalid_version",
            "Missing or unparseable SketchUp build version field in header".into(),
        );
    } else {
        add(
            "PASS",
            "version",
            format!(
                "Parsed SketchUp header version {} (release {})",
                header
                    .get("version_raw")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown"),
                header_release_year.unwrap_or(0)
            ),
        );
    }

    let search_len = size.min(4096);
    let pk_offset = raw[..search_len]
        .windows(4)
        .position(|w| w == b"PK\x03\x04");
    let header_expects_zip = header_major.is_some_and(|m| m >= 21);
    let header_expects_legacy = header_major.is_some_and(|m| m < 21);
    let format_family = match (pk_offset.is_some(), header_major) {
        (true, Some(m)) if m >= 21 => "versionless_zip",
        (true, Some(_)) => "corrupt_unexpected_zip",
        (true, None) => "versionless_zip",
        (false, Some(m)) if m >= 21 => "corrupt_missing_zip",
        (false, _) => "legacy_binary",
    };

    let mut container = Map::new();
    container.insert("format_family".into(), json!(format_family));

    if let Some(off) = pk_offset {
        container.insert("zip_offset".into(), json!(off));
        if header_expects_legacy {
            add(
                "FAIL",
                "container_version_mismatch",
                format!(
                    "SketchUp <=2020 header (major {}) must use legacy_binary container, but a ZIP archive was found at offset {off}",
                    header_major.unwrap_or(0)
                ),
            );
        }
        match ZipArchive::new(Cursor::new(&raw[off..])) {
            Ok(mut zf) => {
                let entry_count = zf.len();
                let mut bad_entry: Option<String> = None;
                let mut names: Vec<String> = Vec::with_capacity(entry_count);
                let mut model_dat_bytes: u64 = 0;
                let mut has_model_dat = false;
                let mut mat_dirs: HashSet<String> = HashSet::new();
                let mut style_dirs: HashSet<String> = HashSet::new();
                let mut tex_count: usize = 0;
                let image_exts = [".png", ".jpg", ".jpeg", ".tif", ".tiff", ".bmp", ".webp"];

                let max_ratio_bytes = (size as u64)
                    .saturating_mul(ZIP_BOMB_MAX_RATIO)
                    .max(ZIP_BOMB_RATIO_THRESHOLD_BYTES);
                let scan_budget = MAX_ZIP_SCAN_BYTES.min(max_ratio_bytes);
                let mut total_scanned: u64 = 0;

                for i in 0..entry_count {
                    match zf.by_index(i) {
                        Ok(file) => {
                            let name = file.name().to_string();
                            let uncomp = file.size();
                            let is_thumb = name == "meta/preview_thumbnail.png"
                                || name == "meta/model_thumbnail.png";
                            let remaining = scan_budget.saturating_sub(total_scanned);
                            let entry_cap = if is_thumb {
                                MAX_THUMB_BYTES.min(remaining)
                            } else {
                                remaining
                            };
                            if bad_entry.is_none() {
                                let mut sink = std::io::sink();
                                let mut limited = file.take(entry_cap.saturating_add(1));
                                match std::io::copy(&mut limited, &mut sink) {
                                    Err(_) => {
                                        bad_entry = Some(name.clone());
                                    }
                                    Ok(n) if n > entry_cap => {
                                        bad_entry = Some(format!(
                                            "{name} (decompressed size exceeds safety limit)"
                                        ));
                                    }
                                    Ok(n) if n != uncomp => {
                                        bad_entry = Some(format!(
                                            "{name} (decompressed size {n} != declared {uncomp})"
                                        ));
                                    }
                                    Ok(n) => {
                                        total_scanned = total_scanned.saturating_add(n);
                                    }
                                }
                            }
                            if name == "model.dat" {
                                has_model_dat = true;
                                model_dat_bytes = uncomp;
                            }
                            let parts: Vec<&str> = name.split('/').collect();
                            if parts.len() >= 2 && parts[0] == "materials" {
                                mat_dirs.insert(parts[1].to_string());
                                let leaf = parts.last().unwrap_or(&"").to_ascii_lowercase();
                                if leaf != "thumbnail.jpg"
                                    && image_exts.iter().any(|ext| leaf.ends_with(ext))
                                {
                                    tex_count += 1;
                                }
                            } else if parts.len() >= 2 && parts[0] == "styles" {
                                style_dirs.insert(parts[1].to_string());
                            }
                            names.push(name);
                        }
                        Err(e) => {
                            if bad_entry.is_none() {
                                bad_entry = Some(format!("index {i}: {e}"));
                            }
                        }
                    }
                }

                if let Some(bad) = bad_entry {
                    add(
                        "FAIL",
                        "corrupt_zip",
                        format!("Corrupt ZIP entry inside SKP container: {bad}"),
                    );
                } else {
                    add(
                        "PASS",
                        "zip_integrity",
                        format!("ZIP container intact ({entry_count} entries)"),
                    );
                }

                container.insert("has_model_dat".into(), json!(has_model_dat));
                container.insert("model_dat_bytes".into(), json!(model_dat_bytes));
                if !has_model_dat || model_dat_bytes == 0 {
                    add(
                        "FAIL",
                        "missing_model_dat",
                        "SKP ZIP container lacks a non-empty model.dat".into(),
                    );
                } else {
                    add(
                        "PASS",
                        "model_dat",
                        format!("model.dat present ({model_dat_bytes} bytes)"),
                    );
                }

                container.insert("materials_embedded".into(), json!(mat_dirs.len()));
                container.insert("textures_embedded".into(), json!(tex_count));
                container.insert("styles_embedded".into(), json!(style_dirs.len()));

                let thumb_name = ["meta/preview_thumbnail.png", "meta/model_thumbnail.png"]
                    .iter()
                    .find(|c| names.iter().any(|n| n == *c))
                    .copied();
                container.insert("thumbnail_entry".into(), json!(thumb_name));
                if let Some(tn) = thumb_name {
                    let mut thumb_bytes = Vec::new();
                    let thumb_read = zf.by_name(tn).map_err(|e| e.to_string()).and_then(|tf| {
                        tf.take(MAX_THUMB_BYTES + 1)
                            .read_to_end(&mut thumb_bytes)
                            .map_err(|e| e.to_string())
                    });
                    if let Err(e) = thumb_read {
                        container.insert("thumbnail_bytes".into(), json!(thumb_bytes.len()));
                        add(
                            "FAIL",
                            "corrupt_thumbnail",
                            format!("Embedded thumbnail {tn} could not be read: {e}"),
                        );
                    } else if thumb_bytes.len() as u64 > MAX_THUMB_BYTES {
                        container.insert("thumbnail_bytes".into(), json!(thumb_bytes.len()));
                        add(
                            "FAIL",
                            "corrupt_thumbnail",
                            format!(
                                "Embedded thumbnail {tn} exceeds {} MiB safety limit",
                                MAX_THUMB_BYTES / (1024 * 1024)
                            ),
                        );
                    } else {
                        container.insert("thumbnail_bytes".into(), json!(thumb_bytes.len()));
                        if thumb_bytes.is_empty() {
                            add(
                                "FAIL",
                                "corrupt_thumbnail",
                                format!("Embedded thumbnail entry {tn} is empty"),
                            );
                        } else {
                            match validate_png_bytes(&thumb_bytes) {
                                Ok((w, h)) => {
                                    container.insert("thumbnail_dimensions".into(), json!([w, h]));
                                    add(
                                        "PASS",
                                        "thumbnail",
                                        format!(
                                            "Embedded thumbnail valid PNG ({tn}, {w}x{h}, {} bytes)",
                                            thumb_bytes.len()
                                        ),
                                    );
                                }
                                Err(e) => {
                                    add(
                                        "FAIL",
                                        "corrupt_thumbnail",
                                        format!(
                                            "Embedded thumbnail {tn} ({} bytes) failed PNG decode: {e}",
                                            thumb_bytes.len()
                                        ),
                                    );
                                }
                            }
                        }
                    }
                } else if require_thumbnail {
                    add(
                        "FAIL",
                        "missing_thumbnail",
                        "No embedded PNG thumbnail found in SKP container".into(),
                    );
                } else {
                    add(
                        "WARN",
                        "missing_thumbnail",
                        "No embedded PNG thumbnail found in SKP container".into(),
                    );
                }
            }
            Err(e) => {
                add(
                    "FAIL",
                    "bad_zip",
                    format!("Invalid ZIP archive inside SKP container: {e}"),
                );
            }
        }
    } else if header_expects_zip {
        add(
            "FAIL",
            "missing_zip_container",
            format!(
                "SketchUp 2021+ header (major {}) requires a ZIP container ('PK\\x03\\x04'), but none was found",
                header_major.unwrap_or(0)
            ),
        );
        if require_thumbnail {
            add(
                "FAIL",
                "missing_thumbnail",
                "Cannot read required thumbnail because SKP 2021+ ZIP container is missing".into(),
            );
        }
    } else {
        // Legacy <=2020 binary SKP: verify body after header is not empty/all-zeros.
        let body = if size > 128 { &raw[128..] } else { &[] };
        if body.is_empty() || body.iter().all(|&b| b == 0) {
            add(
                "FAIL",
                "corrupt_empty_body",
                "Legacy binary SKP body after header is empty or all-zero bytes".into(),
            );
        }
        if !verify_sdk {
            add(
                "WARN",
                "legacy_unverified_body",
                "Legacy <=2020 binary SKP body integrity cannot be verified by container inspection alone; pass --verify-sdk to open via SketchUpAPI.framework".into(),
            );
        }
        if require_thumbnail {
            add(
                "FAIL",
                "missing_thumbnail",
                "Thumbnail required, but legacy <=2020 binary SKP does not provide a ZIP PNG thumbnail".into(),
            );
        }
    }

    if let Some(exp) = expected_version {
        let (ok, detail) = check_expected_version(exp, &header, format_family);
        add(if ok { "PASS" } else { "FAIL" }, "expected_version", detail);
    }

    if verify_sdk {
        let pre_sdk_id = FileIdentity::from_path(path)?;
        if pre_sdk_id != vread.identity {
            SketchUpApi::invalidate_model_cache_if_loaded();
            return Err(format!(
                "File '{}' changed between audit read and SDK open (stat identity mismatch)",
                path.display()
            ));
        }

        let sdk_res = SketchUpApi::global().and_then(|api| {
            let guard = api.open_model(&vread.identity.canonical_path)?;
            let post_sdk_id = FileIdentity::from_path(path)?;
            if post_sdk_id != vread.identity {
                return Err(format!(
                    "__CHANGED_DURING_SDK__:File '{}' changed while opening via SketchUpAPI.framework",
                    path.display()
                ));
            }
            unsafe {
                let mut v_maj: c_int = 0;
                let mut v_min: c_int = 0;
                let mut v_build: c_int = 0;
                let _ = (api.SUModelGetVersion)(guard.model, &mut v_maj, &mut v_min, &mut v_build);
                let mut stats = SUModelStatistics::default();
                let _ = (api.SUModelGetStatistics)(guard.model, &mut stats);
                Ok((
                    format!("{v_maj}.{v_min}.{v_build}"),
                    stats.entity_counts[1],
                    stats.entity_counts[0],
                ))
            }
        });

        match sdk_res {
            Ok((model_ver, faces, edges)) => {
                container.insert("sdk_verified".into(), json!(true));
                add(
                    "PASS",
                    "sdk_readability",
                    format!(
                        "SketchUpAPI.framework opened model successfully (model {model_ver}, {faces} faces, {edges} edges)"
                    ),
                );
            }
            Err(e) if e.starts_with("__CHANGED_DURING_SDK__:") => {
                SketchUpApi::invalidate_model_cache_if_loaded();
                return Err(e.trim_start_matches("__CHANGED_DURING_SDK__:").to_string());
            }
            Err(e) => {
                container.insert("sdk_verified".into(), json!(false));
                add(
                    "FAIL",
                    "sdk_readability",
                    format!("SketchUpAPI.framework failed to open model: {e}"),
                );
            }
        }
    }

    let fail_count = checks
        .iter()
        .filter(|c| c.get("status").and_then(|s| s.as_str()) == Some("FAIL"))
        .count();
    let warn_count = checks
        .iter()
        .filter(|c| c.get("status").and_then(|s| s.as_str()) == Some("WARN"))
        .count();
    let pass_count = checks.len() - fail_count - warn_count;
    let abs_path = vread.identity.canonical_path.clone();
    let verification_scope = if verify_sdk {
        "container_and_sdk"
    } else {
        "container_only"
    };

    let report = json!({
        "ok": fail_count == 0,
        "verification_scope": verification_scope,
        "path": abs_path.to_string_lossy(),
        "size_bytes": size,
        "sha256": sha256,
        "header": header,
        "container": Value::Object(container),
        "summary": { "pass": pass_count, "warn": warn_count, "fail": fail_count },
        "checks": checks
    });
    Ok((report, vread.identity, sha256))
}

/// Safely extract embedded PNG thumbnail from a 2021+ `.skp` container.
/// Always refuses if `output_path` aliases `path` (including via symlinks/hardlinks),
/// and never modifies existing files unless `overwrite=true`.
pub fn headless_extract_thumbnail(
    path: &Path,
    output_path: &Path,
    overwrite: bool,
) -> Result<Value, String> {
    let resolved_out = resolve_output_path(output_path)?;
    if paths_refer_to_same_file(path, &resolved_out) {
        return Err(format!(
            "Refusing to overwrite input .skp '{}' with extracted thumbnail '{}'",
            path.display(),
            output_path.display()
        ));
    }
    if let Ok(meta) = fs::symlink_metadata(&resolved_out) {
        if meta.is_dir() || (meta.is_symlink() && resolved_out.is_dir()) {
            return Err(format!(
                "Output path '{}' is an existing directory",
                resolved_out.display()
            ));
        }
        if !overwrite {
            return Err(format!(
                "{} already exists (pass overwrite=true to replace it).",
                resolved_out.display()
            ));
        }
    }
    let raw = read_file_with_verified_identity(path)?.bytes;
    let search_len = raw.len().min(4096);
    let pk_offset = raw[..search_len]
        .windows(4)
        .position(|w| w == b"PK\x03\x04")
        .ok_or_else(|| {
            format!(
                "No 2021+ ZIP container found in '{}' (cannot extract PNG thumbnail)",
                path.display()
            )
        })?;

    let mut zf = ZipArchive::new(Cursor::new(&raw[pk_offset..]))
        .map_err(|e| format!("Invalid ZIP container in '{}': {e}", path.display()))?;
    let thumb_entry = ["meta/preview_thumbnail.png", "meta/model_thumbnail.png"]
        .iter()
        .find(|&&name| zf.by_name(name).is_ok())
        .copied()
        .ok_or_else(|| {
            format!(
                "No embedded PNG thumbnail found inside '{}'",
                path.display()
            )
        })?;
    let mut thumb_bytes = Vec::new();
    zf.by_name(thumb_entry)
        .map_err(|e| format!("Failed to open '{thumb_entry}': {e}"))?
        .take(MAX_THUMB_BYTES + 1)
        .read_to_end(&mut thumb_bytes)
        .map_err(|e| format!("Failed to read '{thumb_entry}': {e}"))?;
    if thumb_bytes.len() as u64 > MAX_THUMB_BYTES {
        return Err(format!(
            "Embedded thumbnail '{thumb_entry}' exceeds {} MiB safety limit",
            MAX_THUMB_BYTES / (1024 * 1024)
        ));
    }
    if thumb_bytes.is_empty() {
        return Err(format!("Embedded thumbnail '{thumb_entry}' is empty"));
    }
    let (w, h) = validate_png_bytes(&thumb_bytes)
        .map_err(|e| format!("Embedded thumbnail '{thumb_entry}' is corrupt PNG: {e}"))?;

    let written = write_bytes_safe(Some(path), output_path, &thumb_bytes, overwrite)?;
    Ok(json!({
        "ok": true,
        "engine": "sketchup-mcp-rs/headless",
        "source": normalize_path_best_effort(path).to_string_lossy(),
        "thumbnail_entry": thumb_entry,
        "output_path": written.to_string_lossy(),
        "size_bytes": thumb_bytes.len(),
        "dimensions": [w, h]
    }))
}

// ---- SketchUp C API Shared Readers & Unified Scene Visibility ----

fn read_layer_name(api: &SketchUpApi, layer: SULayerRef, default_layer: SULayerRef) -> String {
    if !layer.is_valid() || layer == default_layer {
        return "Untagged".to_string();
    }
    let display = api.read_su_string(|s| unsafe { (api.SULayerGetDisplayName)(layer, s) });
    if !display.is_empty() {
        return if display == "Layer0" {
            "Untagged".to_string()
        } else {
            display
        };
    }
    let raw = api.read_su_string(|s| unsafe { (api.SULayerGetName)(layer, s) });
    if raw.is_empty() || raw == "Layer0" {
        "Untagged".to_string()
    } else {
        raw
    }
}

fn read_layer_folder_path(api: &SketchUpApi, layer: SULayerRef) -> Option<String> {
    let mut parts = Vec::new();
    let mut folder = SULayerFolderRef::null();
    unsafe {
        if (api.SULayerGetParentLayerFolder)(layer, &mut folder) != SU_ERROR_NONE {
            return None;
        }
    }
    let mut guard = 0;
    while folder.is_valid() && guard < 32 {
        guard += 1;
        let nm = api.read_su_string(|s| unsafe { (api.SULayerFolderGetName)(folder, s) });
        if !nm.is_empty() {
            parts.push(nm);
        }
        let mut parent = SULayerFolderRef::null();
        unsafe {
            if (api.SULayerFolderGetParentLayerFolder)(folder, &mut parent) != SU_ERROR_NONE {
                break;
            }
        }
        folder = parent;
    }
    if parts.is_empty() {
        None
    } else {
        parts.reverse();
        Some(parts.join("/"))
    }
}

fn is_layer_effectively_visible(api: &SketchUpApi, layer: SULayerRef) -> bool {
    if !layer.is_valid() {
        return true;
    }
    let mut vis = true;
    unsafe {
        if (api.SULayerGetVisibility)(layer, &mut vis) == SU_ERROR_NONE && !vis {
            return false;
        }
    }
    let mut folder = SULayerFolderRef::null();
    unsafe {
        if (api.SULayerGetParentLayerFolder)(layer, &mut folder) != SU_ERROR_NONE {
            return true;
        }
    }
    let mut guard = 0;
    while folder.is_valid() && guard < 32 {
        guard += 1;
        let mut fvis = true;
        unsafe {
            if (api.SULayerFolderGetVisibility)(folder, &mut fvis) == SU_ERROR_NONE && !fvis {
                return false;
            }
        }
        let mut parent = SULayerFolderRef::null();
        unsafe {
            if (api.SULayerFolderGetParentLayerFolder)(folder, &mut parent) != SU_ERROR_NONE {
                break;
            }
        }
        folder = parent;
    }
    true
}

fn layer_has_hidden_ancestor_folder(
    api: &SketchUpApi,
    layer: SULayerRef,
    hidden_folders: &HashSet<*mut c_void>,
) -> bool {
    if hidden_folders.is_empty() || !layer.is_valid() {
        return false;
    }
    let mut folder = SULayerFolderRef::null();
    unsafe {
        if (api.SULayerGetParentLayerFolder)(layer, &mut folder) != SU_ERROR_NONE {
            return false;
        }
    }
    let mut guard = 0;
    while folder.is_valid() && guard < 32 {
        guard += 1;
        if hidden_folders.contains(&folder.ptr) {
            return true;
        }
        let mut parent = SULayerFolderRef::null();
        unsafe {
            if (api.SULayerFolderGetParentLayerFolder)(folder, &mut parent) != SU_ERROR_NONE {
                break;
            }
        }
        folder = parent;
    }
    false
}

fn get_model_layers(api: &SketchUpApi, model: SUModelRef) -> Vec<SULayerRef> {
    let mut nl: usize = 0;
    unsafe {
        if (api.SUModelGetNumLayers)(model, &mut nl) != SU_ERROR_NONE || nl == 0 {
            return Vec::new();
        }
        let mut layers = vec![SULayerRef::null(); nl];
        let mut gl: usize = 0;
        if (api.SUModelGetLayers)(model, nl, layers.as_mut_ptr(), &mut gl) != SU_ERROR_NONE {
            return Vec::new();
        }
        layers.truncate(gl);
        layers
    }
}

struct SceneVisibility {
    hidden_layers: HashSet<*mut c_void>,
    hidden_layer_names: Vec<String>,
    use_scene_hidden_objects: bool,
    use_scene_hidden_geometry: bool,
    scene_hidden_entities: HashSet<*mut c_void>,
}

/// Unified effective visibility calculator shared across `skp_headless_scenes`,
/// `skp_headless_export_obj` geometry filtering, and `_cameras.json`.
/// Matches native `SUSceneActivate` semantics:
/// - `SUSceneGetLayers` toggles relative to `SULayerGetSceneBehavior` default_type
///   (`0 = Visible`, `1 = Hidden`).
/// - `SUSceneGetLayerFolders` lists folders hidden by the scene (hiding all descendant layers).
/// - When `SUSceneGetUseHiddenLayers == false` (or `scene_opt == None`), current model
///   layer & folder visibility is preserved.
/// - Hidden objects include nested groups and instances. Hidden geometry applies only
///   to root faces. Each flag independently selects the scene or current model state.
fn compute_scene_visibility(
    api: &SketchUpApi,
    model: SUModelRef,
    default_layer: SULayerRef,
    scene_opt: Option<SUSceneRef>,
) -> SceneVisibility {
    let all_layers = get_model_layers(api, model);
    let mut hidden_layers: HashSet<*mut c_void> = HashSet::new();
    let mut hidden_layer_names: Vec<String> = Vec::new();
    let mut use_scene_hidden_objects = false;
    let mut use_scene_hidden_geometry = false;
    let mut scene_hidden_entities: HashSet<*mut c_void> = HashSet::new();

    unsafe {
        if let Some(sc) = scene_opt {
            let mut use_hl = false;
            let _ = (api.SUSceneGetUseHiddenLayers)(sc, &mut use_hl);
            if use_hl {
                let mut n_sl: usize = 0;
                let _ = (api.SUSceneGetNumLayers)(sc, &mut n_sl);
                let mut toggled_layers: HashSet<*mut c_void> = HashSet::new();
                if n_sl > 0 {
                    let mut sl = vec![SULayerRef::null(); n_sl];
                    let mut gl: usize = 0;
                    if (api.SUSceneGetLayers)(sc, n_sl, sl.as_mut_ptr(), &mut gl) == SU_ERROR_NONE {
                        for l in &sl[..gl] {
                            if l.is_valid() {
                                toggled_layers.insert(l.ptr);
                            }
                        }
                    }
                }

                let mut hidden_folders: HashSet<*mut c_void> = HashSet::new();
                if let (Some(f_num), Some(f_get)) =
                    (api.SUSceneGetNumLayerFolders, api.SUSceneGetLayerFolders)
                {
                    let mut n_sf: usize = 0;
                    if f_num(sc, &mut n_sf) == SU_ERROR_NONE && n_sf > 0 {
                        let mut sf = vec![SULayerFolderRef::null(); n_sf];
                        let mut gf: usize = 0;
                        if f_get(sc, n_sf, sf.as_mut_ptr(), &mut gf) == SU_ERROR_NONE {
                            for f in &sf[..gf] {
                                if f.is_valid() {
                                    hidden_folders.insert(f.ptr);
                                }
                            }
                        }
                    }
                }

                for l in &all_layers {
                    if !l.is_valid() || *l == default_layer {
                        continue;
                    }
                    let mut default_type: c_int = 0; // 0 = Visible, 1 = Hidden
                    let mut new_scene_type: c_int = 0;
                    if let Some(get_beh) = api.SULayerGetSceneBehavior {
                        let _ = get_beh(*l, &mut default_type, &mut new_scene_type);
                    }
                    let default_visible = default_type != 1;
                    let toggled = toggled_layers.contains(&l.ptr);
                    let own_visible = default_visible ^ toggled;
                    let folder_hidden = layer_has_hidden_ancestor_folder(api, *l, &hidden_folders);
                    if !own_visible || folder_hidden {
                        hidden_layers.insert(l.ptr);
                        hidden_layer_names.push(read_layer_name(api, *l, default_layer));
                    }
                }
            } else {
                // Scene does not store layer visibility -> preserve current model visibility.
                for l in &all_layers {
                    if l.is_valid() && *l != default_layer && !is_layer_effectively_visible(api, *l)
                    {
                        hidden_layers.insert(l.ptr);
                        hidden_layer_names.push(read_layer_name(api, *l, default_layer));
                    }
                }
            }

            let _ = (api.SUSceneGetUseHiddenObjects)(sc, &mut use_scene_hidden_objects);
            if let Some(f_hg) = api.SUSceneGetUseHiddenGeometry {
                let _ = f_hg(sc, &mut use_scene_hidden_geometry);
            } else {
                use_scene_hidden_geometry = use_scene_hidden_objects;
            }
            if use_scene_hidden_objects || use_scene_hidden_geometry {
                let mut nhe: usize = 0;
                let _ = (api.SUSceneGetNumHiddenEntities)(sc, &mut nhe);
                if nhe > 0 {
                    let mut es = vec![SUEntityRef::null(); nhe];
                    let mut ge: usize = 0;
                    if (api.SUSceneGetHiddenEntities)(sc, nhe, es.as_mut_ptr(), &mut ge)
                        == SU_ERROR_NONE
                    {
                        for e in &es[..ge] {
                            if e.is_valid() {
                                scene_hidden_entities.insert(e.ptr);
                            }
                        }
                    }
                }
            }
        } else {
            for l in &all_layers {
                if l.is_valid() && *l != default_layer && !is_layer_effectively_visible(api, *l) {
                    hidden_layers.insert(l.ptr);
                    hidden_layer_names.push(read_layer_name(api, *l, default_layer));
                }
            }
        }
    }

    SceneVisibility {
        hidden_layers,
        hidden_layer_names,
        use_scene_hidden_objects,
        use_scene_hidden_geometry,
        scene_hidden_entities,
    }
}

fn read_camera_json(api: &SketchUpApi, cam: SUCameraRef, default_aspect: f64) -> Option<Value> {
    if !cam.is_valid() {
        return None;
    }
    unsafe {
        let mut eye = SUPoint3D::default();
        let mut target = SUPoint3D::default();
        let mut up = SUVector3D::default();
        if (api.SUCameraGetOrientation)(cam, &mut eye, &mut target, &mut up) != SU_ERROR_NONE {
            return None;
        }
        let mut perspective = true;
        let _ = (api.SUCameraGetPerspective)(cam, &mut perspective);
        let mut aspect: c_double = 0.0;
        let _ = (api.SUCameraGetAspectRatio)(cam, &mut aspect);
        let eff_aspect = if aspect > 1e-6 {
            aspect
        } else {
            default_aspect
        };

        let mut is_2d = false;
        let _ = (api.SUCameraGet2D)(cam, &mut is_2d);

        let mut fov_out: Option<f64> = None;
        let mut height_mm_out: Option<f64> = None;
        if perspective {
            let mut fov: c_double = 35.0;
            if (api.SUCameraGetPerspectiveFrustumFOV)(cam, &mut fov) == SU_ERROR_NONE {
                let mut fov_is_h = true;
                let _ = (api.SUCameraGetFOVIsHeight)(cam, &mut fov_is_h);
                if !fov_is_h {
                    fov = 2.0
                        * ((fov * std::f64::consts::PI / 360.0).tan() / eff_aspect).atan()
                        * 180.0
                        / std::f64::consts::PI;
                }
                fov_out = Some(round_n(fov, 3));
            }
        } else {
            let mut h_in: c_double = 0.0;
            if (api.SUCameraGetOrthographicFrustumHeight)(cam, &mut h_in) == SU_ERROR_NONE {
                height_mm_out = Some(round_n(h_in * INCH_TO_MM, 2));
            }
        }

        Some(json!({
            "eye_mm": pt_mm(eye),
            "target_mm": pt_mm(target),
            "up": vec_round(up, 5),
            "perspective": perspective,
            "fov": fov_out,
            "height_mm": height_mm_out,
            "aspect": round_n(eff_aspect, 4),
            "is_2d": is_2d
        }))
    }
}

fn read_shadow_info_json(api: &SketchUpApi, model: SUModelRef) -> Value {
    let mut si = SUShadowInfoRef::null();
    unsafe {
        if (api.SUModelGetShadowInfo)(model, &mut si) != SU_ERROR_NONE || !si.is_valid() {
            return Value::Null;
        }
    }
    read_shadow_info_from_ref(api, si)
}

fn read_scene_or_model_shadow_info_json(
    api: &SketchUpApi,
    model: SUModelRef,
    target_scene: Option<SUSceneRef>,
) -> Value {
    if let Some(sc) = target_scene {
        let mut use_shadow = false;
        unsafe {
            if (api.SUSceneGetUseShadowInfo)(sc, &mut use_shadow) == SU_ERROR_NONE && use_shadow {
                if let Some(get_si) = api.SUSceneGetShadowInfo {
                    let mut si = SUShadowInfoRef::null();
                    if get_si(sc, &mut si) == SU_ERROR_NONE && si.is_valid() {
                        return read_shadow_info_from_ref(api, si);
                    }
                }
            }
        }
    }
    read_shadow_info_json(api, model)
}

fn read_shadow_info_from_ref(api: &SketchUpApi, si: SUShadowInfoRef) -> Value {
    let read_val = |key: &str| -> Option<Value> {
        let ckey = CString::new(key).ok()?;
        let mut tv = SUTypedValueRef::null();
        unsafe {
            if (api.SUTypedValueCreate)(&mut tv) != SU_ERROR_NONE {
                return None;
            }
            let _guard = SuTypedValueGuard { api, tv };
            if (api.SUShadowInfoGetValue)(si, ckey.as_ptr(), &mut tv) != SU_ERROR_NONE {
                return None;
            }
            let mut ttype: c_int = 0;
            if (api.SUTypedValueGetType)(tv, &mut ttype) != SU_ERROR_NONE {
                return None;
            }
            match ttype {
                3 => {
                    let mut v: i32 = 0;
                    if (api.SUTypedValueGetInt32)(tv, &mut v) == SU_ERROR_NONE {
                        Some(json!(v))
                    } else {
                        None
                    }
                }
                5 => {
                    let mut v: c_double = 0.0;
                    if (api.SUTypedValueGetDouble)(tv, &mut v) == SU_ERROR_NONE {
                        Some(json!(v))
                    } else {
                        None
                    }
                }
                6 => {
                    let mut v = false;
                    if (api.SUTypedValueGetBool)(tv, &mut v) == SU_ERROR_NONE {
                        Some(json!(v))
                    } else {
                        None
                    }
                }
                8 => {
                    let mut ts: i64 = 0;
                    if (api.SUTypedValueGetTime)(tv, &mut ts) == SU_ERROR_NONE {
                        let iso = DateTime::<Utc>::from_timestamp(ts, 0)
                            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S").to_string())
                            .unwrap_or_else(|| ts.to_string());
                        Some(json!(iso))
                    } else {
                        None
                    }
                }
                9 => {
                    let s = api.read_su_string(|sr| (api.SUTypedValueGetString)(tv, sr));
                    Some(json!(s))
                }
                10 => {
                    let mut arr = [0.0f64; 3];
                    if (api.SUTypedValueGetVector3d)(tv, arr.as_mut_ptr()) == SU_ERROR_NONE {
                        Some(json!([
                            round_n(arr[0], 5),
                            round_n(arr[1], 5),
                            round_n(arr[2], 5)
                        ]))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
    };

    let sun_dir = read_val("SunDirection");
    let (elev, az) = if let Some(arr) = sun_dir.as_ref().and_then(|v| v.as_array()) {
        if arr.len() == 3 {
            let sx = arr[0].as_f64().unwrap_or(0.0);
            let sy = arr[1].as_f64().unwrap_or(0.0);
            let sz = arr[2].as_f64().unwrap_or(0.0).clamp(-1.0, 1.0);
            let e = round_n(sz.asin().to_degrees(), 3);
            let a = round_n((sx.atan2(sy).to_degrees()).rem_euclid(360.0), 3);
            (Some(e), Some(a))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    json!({
        "display": read_val("DisplayShadows").and_then(|v| v.as_bool()).unwrap_or(false),
        "city": read_val("City"),
        "country": read_val("Country"),
        "latitude": read_val("Latitude"),
        "longitude": read_val("Longitude"),
        "north_angle": read_val("NorthAngle"),
        "display_north": read_val("DisplayNorth").and_then(|v| v.as_bool()).unwrap_or(false),
        "tz_offset": read_val("TZOffset"),
        "daylight_savings": read_val("DaylightSavings").and_then(|v| v.as_bool()).unwrap_or(false),
        "time_local_iso": read_val("ShadowTime"),
        "sunrise_local_iso": read_val("SunRise"),
        "sunset_local_iso": read_val("SunSet"),
        "dark": read_val("Dark"),
        "light": read_val("Light"),
        "use_sun_for_all_shading": read_val("UseSunForAllShading").and_then(|v| v.as_bool()).unwrap_or(false),
        "sun_direction": sun_dir,
        "sun_elevation_deg": elev,
        "sun_azimuth_deg": az
    })
}

fn get_entities_groups(api: &SketchUpApi, ents: SUEntitiesRef) -> Vec<SUGroupRef> {
    let mut n: usize = 0;
    unsafe {
        if (api.SUEntitiesGetNumGroups)(ents, &mut n) != SU_ERROR_NONE || n == 0 {
            return Vec::new();
        }
        let mut vec = vec![SUGroupRef::null(); n];
        let mut got: usize = 0;
        if (api.SUEntitiesGetGroups)(ents, n, vec.as_mut_ptr(), &mut got) != SU_ERROR_NONE {
            return Vec::new();
        }
        vec.truncate(got);
        vec
    }
}

fn get_entities_instances(api: &SketchUpApi, ents: SUEntitiesRef) -> Vec<SUComponentInstanceRef> {
    let mut n: usize = 0;
    unsafe {
        if (api.SUEntitiesGetNumInstances)(ents, &mut n) != SU_ERROR_NONE || n == 0 {
            return Vec::new();
        }
        let mut vec = vec![SUComponentInstanceRef::null(); n];
        let mut got: usize = 0;
        if (api.SUEntitiesGetInstances)(ents, n, vec.as_mut_ptr(), &mut got) != SU_ERROR_NONE {
            return Vec::new();
        }
        vec.truncate(got);
        vec
    }
}

fn get_entities_faces(api: &SketchUpApi, ents: SUEntitiesRef) -> Vec<SUFaceRef> {
    let mut n: usize = 0;
    unsafe {
        if (api.SUEntitiesGetNumFaces)(ents, &mut n) != SU_ERROR_NONE || n == 0 {
            return Vec::new();
        }
        let mut vec = vec![SUFaceRef::null(); n];
        let mut got: usize = 0;
        if (api.SUEntitiesGetFaces)(ents, n, vec.as_mut_ptr(), &mut got) != SU_ERROR_NONE {
            return Vec::new();
        }
        vec.truncate(got);
        vec
    }
}

fn get_entities_edges(api: &SketchUpApi, ents: SUEntitiesRef) -> Vec<SUEdgeRef> {
    let mut n: usize = 0;
    unsafe {
        if (api.SUEntitiesGetNumEdges)(ents, false, &mut n) != SU_ERROR_NONE || n == 0 {
            return Vec::new();
        }
        let mut vec = vec![SUEdgeRef::null(); n];
        let mut got: usize = 0;
        if (api.SUEntitiesGetEdges)(ents, false, n, vec.as_mut_ptr(), &mut got) != SU_ERROR_NONE {
            return Vec::new();
        }
        vec.truncate(got);
        vec
    }
}

fn get_entities_section_planes(api: &SketchUpApi, ents: SUEntitiesRef) -> Vec<SUSectionPlaneRef> {
    let mut n: usize = 0;
    unsafe {
        if (api.SUEntitiesGetNumSectionPlanes)(ents, &mut n) != SU_ERROR_NONE || n == 0 {
            return Vec::new();
        }
        let mut vec = vec![SUSectionPlaneRef::null(); n];
        let mut got: usize = 0;
        if (api.SUEntitiesGetSectionPlanes)(ents, n, vec.as_mut_ptr(), &mut got) != SU_ERROR_NONE {
            return Vec::new();
        }
        vec.truncate(got);
        vec
    }
}

// ---- Tool 1: skp_headless_info (strictly read-only) ----

fn finalize_audit_sdk_check(
    audit: &mut Value,
    verified: bool,
    status: &str,
    message: String,
) -> bool {
    audit["verification_scope"] = json!("container_and_sdk");
    if let Some(c) = audit.get_mut("container").and_then(|v| v.as_object_mut()) {
        c.insert("sdk_verified".into(), json!(verified));
    }
    if let Some(arr) = audit.get_mut("checks").and_then(|v| v.as_array_mut()) {
        arr.retain(|c| c.get("code").and_then(|v| v.as_str()) != Some("legacy_unverified_body"));
        arr.push(json!({
            "status": status,
            "code": "sdk_readability",
            "message": message
        }));
        let fail_count = arr
            .iter()
            .filter(|c| c.get("status").and_then(|s| s.as_str()) == Some("FAIL"))
            .count();
        let warn_count = arr
            .iter()
            .filter(|c| c.get("status").and_then(|s| s.as_str()) == Some("WARN"))
            .count();
        let pass_count = arr.len() - fail_count - warn_count;
        audit["summary"] = json!({ "pass": pass_count, "warn": warn_count, "fail": fail_count });
        audit["ok"] = json!(fail_count == 0);
    }
    audit.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
}

pub fn headless_info(
    path: &Path,
    expected_version: Option<&str>,
    require_thumbnail: bool,
    verify_sdk: bool,
    bypass_cache: bool,
) -> Result<Value, String> {
    let t0 = Instant::now();
    let (mut audit, file_id, sha256) =
        match audit_skp_internal(path, expected_version, 1024, require_thumbnail, false) {
            Ok(v) => v,
            Err(e) => {
                SketchUpApi::invalidate_model_cache_if_loaded();
                return Err(e);
            }
        };
    let pre_sdk_audit_ok = audit.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);

    if !verify_sdk {
        let elapsed_ms = round_n(t0.elapsed().as_secs_f64() * 1000.0, 1);
        return Ok(json!({
            "ok": pre_sdk_audit_ok,
            "verification_scope": "container_only",
            "engine": "sketchup-mcp-rs/headless",
            "elapsed_ms": elapsed_ms,
            "cache_hit": false,
            "sdk_verified": false,
            "audit": audit
        }));
    }

    let api = match SketchUpApi::global() {
        Ok(api) => api,
        Err(sdk_err) => {
            finalize_audit_sdk_check(
                &mut audit,
                false,
                "FAIL",
                format!("SketchUpAPI.framework unavailable: {sdk_err}"),
            );
            return Ok(json!({
                "ok": false,
                "verification_scope": "container_and_sdk",
                "engine": "sketchup-mcp-rs/headless",
                "elapsed_ms": round_n(t0.elapsed().as_secs_f64() * 1000.0, 1),
                "cache_hit": false,
                "sdk_verified": false,
                "sdk_error": sdk_err,
                "audit": audit
            }));
        }
    };

    let force_fresh = bypass_cache || !pre_sdk_audit_ok;
    let lookup = CacheLookup {
        expected_identity: Some(&file_id),
        required_sha256: Some(&sha256),
        force_fresh,
        allow_cache_store: !bypass_cache && pre_sdk_audit_ok,
    };

    match api.with_cached_model_verified(path, lookup, |model, load_status, cache_hit| unsafe {
        let mut v_maj: c_int = 0;
        let mut v_min: c_int = 0;
        let mut v_build: c_int = 0;
        let _ = (api.SUModelGetVersion)(model, &mut v_maj, &mut v_min, &mut v_build);

        let name = api.read_su_string(|s| (api.SUModelGetName)(model, s));
        let title = api.read_su_string(|s| (api.SUModelGetTitle)(model, s));
        let description = api.read_su_string(|s| (api.SUModelGetDescription)(model, s));

        let mut units_code: c_int = 0;
        let _ = (api.SUModelGetUnits)(model, &mut units_code);

        let mut geo_ref = false;
        let _ = (api.SUModelIsGeoReferenced)(model, &mut geo_ref);
        let mut north_corr: c_double = 0.0;
        let _ = (api.SUModelGetNorthCorrection)(model, &mut north_corr);

        let mut stats = SUModelStatistics::default();
        let _ = (api.SUModelGetStatistics)(model, &mut stats);

        let audit_ok = finalize_audit_sdk_check(
            &mut audit,
            true,
            "PASS",
            format!(
                "SketchUpAPI.framework opened model successfully (model {v_maj}.{v_min}.{v_build}, {} faces, {} edges)",
                stats.entity_counts[1],
                stats.entity_counts[0]
            ),
        );

        let mut ents = SUEntitiesRef::null();
        let _ = (api.SUModelGetEntities)(model, &mut ents);
        let mut bb = SUBoundingBox3D::default();
        let bounds_mm = if ents.is_valid()
            && (api.SUEntitiesGetBoundingBox)(ents, &mut bb) == SU_ERROR_NONE
            && bbox_is_valid(&bb)
        {
            bbox_mm_json(&bb)
        } else {
            Value::Null
        };

        let mut n_scenes: usize = 0;
        let mut n_layers: usize = 0;
        let mut n_layer_folders: usize = 0;
        let mut n_mats: usize = 0;
        let mut n_cdefs: usize = 0;
        let mut n_gdefs: usize = 0;
        let mut n_sec: usize = 0;
        let _ = (api.SUModelGetNumScenes)(model, &mut n_scenes);
        let _ = (api.SUModelGetNumLayers)(model, &mut n_layers);
        let _ = (api.SUModelGetNumLayerFolders)(model, &mut n_layer_folders);
        let _ = (api.SUModelGetNumMaterials)(model, &mut n_mats);
        let _ = (api.SUModelGetNumComponentDefinitions)(model, &mut n_cdefs);
        let _ = (api.SUModelGetNumGroupDefinitions)(model, &mut n_gdefs);
        let _ = (api.SUModelGetNumActiveSectionPlanes)(model, &mut n_sec);

        let mut active_scene_ref = SUSceneRef::null();
        let active_scene = if (api.SUModelGetActiveScene)(model, &mut active_scene_ref)
            == SU_ERROR_NONE
            && active_scene_ref.is_valid()
        {
            let nm = api.read_su_string(|s| (api.SUSceneGetName)(active_scene_ref, s));
            if nm.is_empty() {
                None
            } else {
                Some(nm)
            }
        } else {
            None
        };

        let mut cam = SUCameraRef::null();
        let active_camera = if (api.SUModelGetCamera)(model, &mut cam) == SU_ERROR_NONE {
            read_camera_json(api, cam, 1.5).unwrap_or(Value::Null)
        } else {
            Value::Null
        };

        let shadow_info = read_shadow_info_json(api, model);
        let elapsed_ms = round_n(t0.elapsed().as_secs_f64() * 1000.0, 1);

        Ok(json!({
            "ok": audit_ok,
            "verification_scope": "container_and_sdk",
            "engine": "sketchup-mcp-rs/headless",
            "api_version": format!("{}.{}", api.api_major, api.api_minor),
            "framework": api.framework_path.to_string_lossy(),
            "elapsed_ms": elapsed_ms,
            "cache_hit": cache_hit,
            "sdk_verified": true,
            "load_status": if load_status == 1 { "more_recent_version" } else { "success" },
            "model_version": format!("{v_maj}.{v_min}.{v_build}"),
            "name": name,
            "title": title,
            "description": description,
            "units": su_units_name(units_code),
            "geo_referenced": geo_ref,
            "north_correction_deg": round_n(north_corr, 3),
            "bounds_mm": bounds_mm,
            "counts": {
                "scenes": n_scenes,
                "tags": n_layers,
                "tag_folders": n_layer_folders,
                "materials": n_mats,
                "component_definitions": n_cdefs,
                "group_definitions": n_gdefs,
                "active_section_planes": n_sec
            },
            "statistics": {
                "edges": stats.entity_counts[0],
                "faces": stats.entity_counts[1],
                "component_instances": stats.entity_counts[2],
                "groups": stats.entity_counts[3],
                "images": stats.entity_counts[4],
                "component_definitions": stats.entity_counts[5],
                "layers": stats.entity_counts[6],
                "materials": stats.entity_counts[7]
            },
            "active_scene": active_scene,
            "active_camera": active_camera,
            "shadow_info": shadow_info,
            "audit": audit
        }))
    }) {
        Ok(val) => Ok(val),
        Err(CacheLoadError::SdkOpenFailed(sdk_err)) => {
            finalize_audit_sdk_check(
                &mut audit,
                false,
                "FAIL",
                format!("SketchUpAPI.framework failed to open model: {sdk_err}"),
            );
            Ok(json!({
                "ok": false,
                "verification_scope": "container_and_sdk",
                "engine": "sketchup-mcp-rs/headless",
                "api_version": format!("{}.{}", api.api_major, api.api_minor),
                "framework": api.framework_path.to_string_lossy(),
                "elapsed_ms": round_n(t0.elapsed().as_secs_f64() * 1000.0, 1),
                "cache_hit": false,
                "sdk_verified": false,
                "sdk_error": sdk_err,
                "audit": audit
            }))
        }
        Err(other) => Err(other.into_string()),
    }
}

// ---- Tool 2: skp_headless_scenes ----

pub fn headless_scenes(
    path: &Path,
    filter: Option<&str>,
    include_camera: bool,
    include_hidden_tags: bool,
    limit: usize,
) -> Result<Value, String> {
    let t0 = Instant::now();
    let re = compile_nfc_regex(filter)?;
    let api = SketchUpApi::global()?;
    api.with_cached_model(path, |model, _load_status, cache_hit| unsafe {
        let mut default_layer = SULayerRef::null();
        let _ = (api.SUModelGetDefaultLayer)(model, &mut default_layer);

        let mut active_scene_ref = SUSceneRef::null();
        let _ = (api.SUModelGetActiveScene)(model, &mut active_scene_ref);
        let active_name = if active_scene_ref.is_valid() {
            let s = api.read_su_string(|sr| (api.SUSceneGetName)(active_scene_ref, sr));
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        } else {
            None
        };

        let mut n: usize = 0;
        let _ = (api.SUModelGetNumScenes)(model, &mut n);
        let mut scenes = vec![SUSceneRef::null(); n];
        let mut got: usize = 0;
        if n > 0 {
            let _ = (api.SUModelGetScenes)(model, n, scenes.as_mut_ptr(), &mut got);
            scenes.truncate(got);
        }

        let mut out = Vec::new();
        let mut matched: usize = 0;
        if !(1..=500).contains(&limit) {
            return Err("limit must be between 1 and 500".to_string());
        }
        let cap = limit;

        for (idx, sc) in scenes.iter().copied().enumerate() {
            let nm = api.read_su_string(|s| (api.SUSceneGetName)(sc, s));
            if let Some(ref rx) = re {
                if !rx.is_match(&nfc(&nm)) {
                    continue;
                }
            }
            matched += 1;
            if out.len() >= cap {
                continue;
            }
            let desc = api.read_su_string(|s| (api.SUSceneGetDescription)(sc, s));
            let mut use_cam = false;
            let mut use_layers = false;
            let mut use_hidden_obj = false;
            let mut use_shadow = false;
            let mut use_section = false;
            let mut use_style = false;
            let mut use_axes = false;
            let _ = (api.SUSceneGetUseCamera)(sc, &mut use_cam);
            let _ = (api.SUSceneGetUseHiddenLayers)(sc, &mut use_layers);
            let _ = (api.SUSceneGetUseHiddenObjects)(sc, &mut use_hidden_obj);
            let _ = (api.SUSceneGetUseShadowInfo)(sc, &mut use_shadow);
            let _ = (api.SUSceneGetUseSectionPlanes)(sc, &mut use_section);
            let _ = (api.SUSceneGetUseRenderingOptions)(sc, &mut use_style);
            let _ = (api.SUSceneGetUseAxes)(sc, &mut use_axes);

            let vis = compute_scene_visibility(api, model, default_layer, Some(sc));
            let mut nhe: usize = 0;
            let _ = (api.SUSceneGetNumHiddenEntities)(sc, &mut nhe);

            let mut obj = Map::new();
            obj.insert("index".into(), json!(idx));
            obj.insert("name".into(), json!(nm));
            obj.insert("active".into(), json!(sc == active_scene_ref));
            obj.insert("description".into(), json!(desc));
            obj.insert("use_camera".into(), json!(use_cam));
            obj.insert("use_hidden_layers".into(), json!(use_layers));
            obj.insert("use_hidden_objects".into(), json!(use_hidden_obj));
            obj.insert(
                "use_hidden_geometry".into(),
                json!(vis.use_scene_hidden_geometry),
            );
            obj.insert("use_shadow_info".into(), json!(use_shadow));
            obj.insert("use_section_planes".into(), json!(use_section));
            obj.insert("use_style".into(), json!(use_style));
            obj.insert("use_axes".into(), json!(use_axes));
            obj.insert(
                "hidden_tags_count".into(),
                json!(vis.hidden_layer_names.len()),
            );
            obj.insert("hidden_entities_count".into(), json!(nhe));

            if include_camera {
                let mut cam = SUCameraRef::null();
                if (api.SUSceneGetCamera)(sc, &mut cam) == SU_ERROR_NONE {
                    if let Some(cj) = read_camera_json(api, cam, 1.5) {
                        obj.insert("camera".into(), cj);
                    }
                }
            }
            if include_hidden_tags {
                obj.insert("hidden_tags".into(), json!(vis.hidden_layer_names));
            }
            out.push(Value::Object(obj));
        }

        Ok(json!({
            "path": path.to_string_lossy(),
            "elapsed_ms": round_n(t0.elapsed().as_secs_f64() * 1000.0, 1),
            "cache_hit": cache_hit,
            "total": scenes.len(),
            "matched": matched,
            "returned": out.len(),
            "active_scene": active_name,
            "scenes": out
        }))
    })
}

// ---- Tool 3: skp_headless_tags_materials ----

fn count_tag_usage(
    api: &SketchUpApi,
    ents: SUEntitiesRef,
    default_layer: SULayerRef,
    counts: &mut HashMap<*mut c_void, usize>,
    visited_defs: &mut HashSet<*mut c_void>,
) {
    let bump = |elem: SUDrawingElementRef, counts: &mut HashMap<*mut c_void, usize>| {
        let mut l = SULayerRef::null();
        unsafe {
            let _ = (api.SUDrawingElementGetLayer)(elem, &mut l);
        }
        let key = if l.is_valid() {
            l.ptr
        } else {
            default_layer.ptr
        };
        *counts.entry(key).or_insert(0) += 1;
    };

    for g in get_entities_groups(api, ents) {
        bump(unsafe { (api.SUGroupToDrawingElement)(g) }, counts);
        let mut ge = SUEntitiesRef::null();
        unsafe {
            if (api.SUGroupGetEntities)(g, &mut ge) == SU_ERROR_NONE && ge.is_valid() {
                count_tag_usage(api, ge, default_layer, counts, visited_defs);
            }
        }
    }
    for inst in get_entities_instances(api, ents) {
        bump(
            unsafe { (api.SUComponentInstanceToDrawingElement)(inst) },
            counts,
        );
        let mut def = SUComponentDefinitionRef::null();
        unsafe {
            if (api.SUComponentInstanceGetDefinition)(inst, &mut def) == SU_ERROR_NONE
                && def.is_valid()
                && visited_defs.insert(def.ptr)
            {
                let mut de = SUEntitiesRef::null();
                if (api.SUComponentDefinitionGetEntities)(def, &mut de) == SU_ERROR_NONE
                    && de.is_valid()
                {
                    count_tag_usage(api, de, default_layer, counts, visited_defs);
                }
            }
        }
    }
    for f in get_entities_faces(api, ents) {
        bump(unsafe { (api.SUFaceToDrawingElement)(f) }, counts);
    }
    for ed in get_entities_edges(api, ents) {
        bump(unsafe { (api.SUEdgeToDrawingElement)(ed) }, counts);
    }
    for sp in get_entities_section_planes(api, ents) {
        bump(unsafe { (api.SUSectionPlaneToDrawingElement)(sp) }, counts);
    }
}

pub fn headless_tags_materials(
    path: &Path,
    filter: Option<&str>,
    include_definitions: bool,
    limit: usize,
) -> Result<Value, String> {
    let t0 = Instant::now();
    if !(1..=500).contains(&limit) {
        return Err("limit must be between 1 and 500".to_string());
    }
    let re = compile_nfc_regex(filter)?;
    let cap = limit;
    let api = SketchUpApi::global()?;
    api.with_cached_model(path, |model, _load_status, cache_hit| unsafe {
        let mut default_layer = SULayerRef::null();
        let _ = (api.SUModelGetDefaultLayer)(model, &mut default_layer);

        let mut root_ents = SUEntitiesRef::null();
        let _ = (api.SUModelGetEntities)(model, &mut root_ents);
        let mut tag_counts: HashMap<*mut c_void, usize> = HashMap::new();
        let mut visited_defs: HashSet<*mut c_void> = HashSet::new();
        if root_ents.is_valid() {
            count_tag_usage(api, root_ents, default_layer, &mut tag_counts, &mut visited_defs);
        }

        let layers = get_model_layers(api, model);
        let mut tags_out = Vec::new();
        for l in &layers {
            let nm = read_layer_name(api, *l, default_layer);
            if let Some(ref rx) = re {
                if !rx.is_match(&nfc(&nm)) {
                    continue;
                }
            }
            if tags_out.len() >= cap {
                continue;
            }
            let mut own_vis = true;
            let _ = (api.SULayerGetVisibility)(*l, &mut own_vis);
            let eff_vis = is_layer_effectively_visible(api, *l);
            let mut def_type: c_int = 0;
            let mut new_scene_type: c_int = 0;
            if let Some(get_beh) = api.SULayerGetSceneBehavior {
                let _ = get_beh(*l, &mut def_type, &mut new_scene_type);
            }
            let folder = read_layer_folder_path(api, *l);
            let count = tag_counts.get(&l.ptr).copied().unwrap_or(0);
            tags_out.push(json!({
                "name": nm,
                "is_default": *l == default_layer,
                "visible": own_vis,
                "effectively_visible": eff_vis,
                "scene_default_visible": def_type != 1,
                "folder": folder,
                "entity_count": count
            }));
        }

        let mut nm: usize = 0;
        let _ = (api.SUModelGetNumMaterials)(model, &mut nm);
        let mut mats = vec![SUMaterialRef::null(); nm];
        let mut gm: usize = 0;
        if nm > 0 {
            let _ = (api.SUModelGetMaterials)(model, nm, mats.as_mut_ptr(), &mut gm);
            mats.truncate(gm);
        }
        let mut mats_out = Vec::new();
        for m in &mats {
            let name = api.read_su_string(|s| (api.SUMaterialGetName)(*m, s));
            if let Some(ref rx) = re {
                if !rx.is_match(&nfc(&name)) {
                    continue;
                }
            }
            if mats_out.len() >= cap {
                continue;
            }
            let mut color = SUColor::default();
            let has_color = (api.SUMaterialGetColor)(*m, &mut color) == SU_ERROR_NONE;
            let mut opacity: c_double = 1.0;
            let _ = (api.SUMaterialGetOpacity)(*m, &mut opacity);
            let mut use_op = false;
            let _ = (api.SUMaterialGetUseOpacity)(*m, &mut use_op);
            let mut mtype: c_int = 0;
            let _ = (api.SUMaterialGetType)(*m, &mut mtype);

            let mut tex = SUTextureRef::null();
            let tex_info =
                if (api.SUMaterialGetTexture)(*m, &mut tex) == SU_ERROR_NONE && tex.is_valid() {
                    let fname = api.read_su_string(|s| (api.SUTextureGetFileName)(tex, s));
                    let mut w_px: usize = 0;
                    let mut h_px: usize = 0;
                    let mut s_scale: c_double = 0.0;
                    let mut t_scale: c_double = 0.0;
                    let _ = (api.SUTextureGetDimensions)(
                        tex,
                        &mut w_px,
                        &mut h_px,
                        &mut s_scale,
                        &mut t_scale,
                    );
                    let w_mm = if s_scale.abs() > 1e-12 {
                        Some(round_n((1.0 / s_scale) * INCH_TO_MM, 2))
                    } else {
                        None
                    };
                    let h_mm = if t_scale.abs() > 1e-12 {
                        Some(round_n((1.0 / t_scale) * INCH_TO_MM, 2))
                    } else {
                        None
                    };
                    json!({
                        "filename": fname,
                        "pixels": [w_px, h_px],
                        "size_mm": [w_mm, h_mm]
                    })
                } else {
                    Value::Null
                };

            mats_out.push(json!({
                "name": name,
                "type": su_material_type_name(mtype),
                "color": if has_color { json!([color.red, color.green, color.blue]) } else { Value::Null },
                "opacity": round_n(opacity, 3),
                "use_opacity": use_op,
                "texture": tex_info
            }));
        }

        let mut defs_out: Option<Vec<Value>> = None;
        let mut total_defs: usize = 0;
        let _ = (api.SUModelGetNumComponentDefinitions)(model, &mut total_defs);
        if include_definitions {
            let mut defs = vec![SUComponentDefinitionRef::null(); total_defs];
            let mut gd: usize = 0;
            if total_defs > 0 {
                let _ = (api.SUModelGetComponentDefinitions)(
                    model,
                    total_defs,
                    defs.as_mut_ptr(),
                    &mut gd,
                );
                defs.truncate(gd);
            }
            let mut list = Vec::new();
            for d in &defs {
                let name = api.read_su_string(|s| (api.SUComponentDefinitionGetName)(*d, s));
                if let Some(ref rx) = re {
                    if !rx.is_match(&nfc(&name)) {
                        continue;
                    }
                }
                if list.len() >= cap {
                    continue;
                }
                let mut used: usize = 0;
                let mut insts: usize = 0;
                let mut internal = true;
                let mut manifold = false;
                let _ = (api.SUComponentDefinitionGetNumUsedInstances)(*d, &mut used);
                let _ = (api.SUComponentDefinitionGetNumInstances)(*d, &mut insts);
                let _ = (api.SUComponentDefinitionIsInternal)(*d, &mut internal);
                let _ = (api.SUComponentDefinitionIsManifold)(*d, &mut manifold);
                let mut de = SUEntitiesRef::null();
                let mut bb = SUBoundingBox3D::default();
                let bounds_mm = if (api.SUComponentDefinitionGetEntities)(*d, &mut de)
                    == SU_ERROR_NONE
                    && de.is_valid()
                    && (api.SUEntitiesGetBoundingBox)(de, &mut bb) == SU_ERROR_NONE
                    && bbox_is_valid(&bb)
                {
                    bbox_mm_json(&bb)
                } else {
                    Value::Null
                };
                list.push(json!({
                    "name": name,
                    "used_instances": used,
                    "total_instances": insts,
                    "internal": internal,
                    "manifold": manifold,
                    "bounds_mm": bounds_mm
                }));
            }
            defs_out = Some(list);
        }

        let mut res = json!({
            "path": path.to_string_lossy(),
            "elapsed_ms": round_n(t0.elapsed().as_secs_f64() * 1000.0, 1),
            "cache_hit": cache_hit,
            "counting_scope": "root_entities_and_unique_component_definitions",
            "counted_entity_types": ["Group", "ComponentInstance", "Face", "Edge", "SectionPlane"],
            "tags_total": layers.len(),
            "tags_returned": tags_out.len(),
            "tags": tags_out,
            "materials_total": mats.len(),
            "materials_returned": mats_out.len(),
            "materials": mats_out,
            "component_definitions_total": total_defs
        });
        if let Some(dlist) = defs_out {
            res["component_definitions_returned"] = json!(dlist.len());
            res["component_definitions"] = json!(dlist);
        }
        Ok(res)
    })
}

// ---- Tool 4: skp_headless_hierarchy ----

struct HierarchyCtx<'a> {
    api: &'a SketchUpApi,
    default_layer: SULayerRef,
    max_depth: usize,
    max_nodes: usize,
    include_hidden: bool,
    include_bounds: bool,
    count: usize,
    depth_limited: bool,
    node_limited: bool,
}

fn entity_ids(api: &SketchUpApi, ent: SUEntityRef) -> (i32, i64) {
    let mut id: i32 = 0;
    let mut pid: i64 = 0;
    unsafe {
        let _ = (api.SUEntityGetID)(ent, &mut id);
        let _ = (api.SUEntityGetPersistentID)(ent, &mut pid);
    }
    (id, pid)
}

fn walk_hierarchy(
    ctx: &mut HierarchyCtx<'_>,
    ents: SUEntitiesRef,
    parent_tr: &SUTransformation,
    depth: usize,
) -> Vec<Value> {
    let mut out = Vec::new();
    let api = ctx.api;

    for g in get_entities_groups(api, ents) {
        unsafe {
            let de = (api.SUGroupToDrawingElement)(g);
            let mut hidden = false;
            let _ = (api.SUDrawingElementGetHidden)(de, &mut hidden);
            let mut layer = SULayerRef::null();
            let _ = (api.SUDrawingElementGetLayer)(de, &mut layer);
            if !ctx.include_hidden && (hidden || !is_layer_effectively_visible(api, layer)) {
                continue;
            }
            // Probe one eligible child beyond either limit. A hidden-only
            // branch must not flag an otherwise complete visible tree.
            if depth > ctx.max_depth || ctx.count >= ctx.max_nodes {
                ctx.depth_limited |= depth > ctx.max_depth;
                ctx.node_limited |= ctx.count >= ctx.max_nodes;
                return out;
            }
            ctx.count += 1;

            let ent = (api.SUGroupToEntity)(g);
            let (id, pid) = entity_ids(api, ent);
            let name = api.read_su_string(|s| (api.SUGroupGetName)(g, s));
            let tag = read_layer_name(api, layer, ctx.default_layer);
            let ci = (api.SUGroupToComponentInstance)(g);
            let mut locked = false;
            let _ = (api.SUComponentInstanceIsLocked)(ci, &mut locked);

            let mut local_tr = SUTransformation::identity();
            let _ = (api.SUGroupGetTransform)(g, &mut local_tr);
            let world_tr = parent_tr.mul(&local_tr);

            let mut sub_ents = SUEntitiesRef::null();
            let _ = (api.SUGroupGetEntities)(g, &mut sub_ents);
            let (mut ng, mut ni) = (0usize, 0usize);
            if sub_ents.is_valid() {
                let _ = (api.SUEntitiesGetNumGroups)(sub_ents, &mut ng);
                let _ = (api.SUEntitiesGetNumInstances)(sub_ents, &mut ni);
            }
            let children_count = ng + ni;

            let mut node = Map::new();
            node.insert("id".into(), json!(id));
            node.insert("persistent_id".into(), json!(pid));
            node.insert("type".into(), json!("Group"));
            node.insert("name".into(), json!(name));
            node.insert("tag".into(), json!(tag));
            node.insert("hidden".into(), json!(hidden));
            node.insert("locked".into(), json!(locked));
            node.insert("children_count".into(), json!(children_count));

            if ctx.include_bounds && sub_ents.is_valid() {
                let mut lbb = SUBoundingBox3D::default();
                if (api.SUEntitiesGetBoundingBox)(sub_ents, &mut lbb) == SU_ERROR_NONE {
                    if let Some(wbb) = transform_bbox(&lbb, &world_tr) {
                        node.insert("bounds_mm".into(), bbox_mm_json(&wbb));
                    }
                }
            }
            if children_count > 0 && sub_ents.is_valid() {
                let kids = walk_hierarchy(ctx, sub_ents, &world_tr, depth + 1);
                if depth < ctx.max_depth && !kids.is_empty() {
                    node.insert("children".into(), Value::Array(kids));
                }
            }
            out.push(Value::Object(node));
        }
    }

    for inst in get_entities_instances(api, ents) {
        unsafe {
            let de = (api.SUComponentInstanceToDrawingElement)(inst);
            let mut hidden = false;
            let _ = (api.SUDrawingElementGetHidden)(de, &mut hidden);
            let mut layer = SULayerRef::null();
            let _ = (api.SUDrawingElementGetLayer)(de, &mut layer);
            if !ctx.include_hidden && (hidden || !is_layer_effectively_visible(api, layer)) {
                continue;
            }
            // Probe one eligible child beyond either limit. A hidden-only
            // branch must not flag an otherwise complete visible tree.
            if depth > ctx.max_depth || ctx.count >= ctx.max_nodes {
                ctx.depth_limited |= depth > ctx.max_depth;
                ctx.node_limited |= ctx.count >= ctx.max_nodes;
                return out;
            }
            ctx.count += 1;

            let ent = (api.SUComponentInstanceToEntity)(inst);
            let (id, pid) = entity_ids(api, ent);
            let name = api.read_su_string(|s| (api.SUComponentInstanceGetName)(inst, s));
            let tag = read_layer_name(api, layer, ctx.default_layer);
            let mut locked = false;
            let _ = (api.SUComponentInstanceIsLocked)(inst, &mut locked);

            let mut local_tr = SUTransformation::identity();
            let _ = (api.SUComponentInstanceGetTransform)(inst, &mut local_tr);
            let world_tr = parent_tr.mul(&local_tr);

            let mut def = SUComponentDefinitionRef::null();
            let _ = (api.SUComponentInstanceGetDefinition)(inst, &mut def);
            let def_name = if def.is_valid() {
                api.read_su_string(|s| (api.SUComponentDefinitionGetName)(def, s))
            } else {
                String::new()
            };
            let mut sub_ents = SUEntitiesRef::null();
            if def.is_valid() {
                let _ = (api.SUComponentDefinitionGetEntities)(def, &mut sub_ents);
            }
            let (mut ng, mut ni) = (0usize, 0usize);
            if sub_ents.is_valid() {
                let _ = (api.SUEntitiesGetNumGroups)(sub_ents, &mut ng);
                let _ = (api.SUEntitiesGetNumInstances)(sub_ents, &mut ni);
            }
            let children_count = ng + ni;

            let mut node = Map::new();
            node.insert("id".into(), json!(id));
            node.insert("persistent_id".into(), json!(pid));
            node.insert("type".into(), json!("ComponentInstance"));
            node.insert("name".into(), json!(name));
            node.insert("definition".into(), json!(def_name));
            node.insert("tag".into(), json!(tag));
            node.insert("hidden".into(), json!(hidden));
            node.insert("locked".into(), json!(locked));
            node.insert("children_count".into(), json!(children_count));

            if ctx.include_bounds && sub_ents.is_valid() {
                let mut lbb = SUBoundingBox3D::default();
                if (api.SUEntitiesGetBoundingBox)(sub_ents, &mut lbb) == SU_ERROR_NONE {
                    if let Some(wbb) = transform_bbox(&lbb, &world_tr) {
                        node.insert("bounds_mm".into(), bbox_mm_json(&wbb));
                    }
                }
            }
            if children_count > 0 && sub_ents.is_valid() {
                let kids = walk_hierarchy(ctx, sub_ents, &world_tr, depth + 1);
                if depth < ctx.max_depth && !kids.is_empty() {
                    node.insert("children".into(), Value::Array(kids));
                }
            }
            out.push(Value::Object(node));
        }
    }

    out
}

pub fn headless_hierarchy(
    path: &Path,
    max_depth: usize,
    max_nodes: usize,
    include_hidden: bool,
    include_bounds: bool,
) -> Result<Value, String> {
    let t0 = Instant::now();
    let api = SketchUpApi::global()?;
    api.with_cached_model(path, |model, _load_status, cache_hit| {
        let mut default_layer = SULayerRef::null();
        let mut root_ents = SUEntitiesRef::null();
        unsafe {
            let _ = (api.SUModelGetDefaultLayer)(model, &mut default_layer);
            let _ = (api.SUModelGetEntities)(model, &mut root_ents);
        }

        if !(1..=12).contains(&max_depth) {
            return Err("max_depth must be between 1 and 12".to_string());
        }
        if !(1..=1000).contains(&max_nodes) {
            return Err("max_nodes must be between 1 and 1000".to_string());
        }
        let mut ctx = HierarchyCtx {
            api,
            default_layer,
            max_depth,
            max_nodes,
            include_hidden,
            include_bounds,
            count: 0,
            depth_limited: false,
            node_limited: false,
        };

        let nodes = if root_ents.is_valid() {
            walk_hierarchy(&mut ctx, root_ents, &SUTransformation::identity(), 1)
        } else {
            Vec::new()
        };

        let mut reasons = Vec::new();
        if ctx.node_limited {
            reasons.push("max_nodes");
        }
        if ctx.depth_limited {
            reasons.push("max_depth");
        }
        Ok(json!({
            "path": path.to_string_lossy(),
            "elapsed_ms": round_n(t0.elapsed().as_secs_f64() * 1000.0, 1),
            "cache_hit": cache_hit,
            "returned": ctx.count,
            "truncated": !reasons.is_empty(),
            "truncation_reasons": reasons,
            "nodes": nodes
        }))
    })
}

// ---- Tool 5: skp_headless_find ----

pub const MAX_NESTING: usize = 128;
pub const MAX_SCAN: usize = 200_000;

// Store the next DFS position as sibling indices (leaf first). Bind it to the
// same model and query across processes, without storing SDK handles or paths.
fn encode_find_cursor(query: &str, depth_limited: bool, position: &[usize]) -> String {
    let body = hex::encode(json!([depth_limited, position]).to_string());
    let checksum = Sha256::digest(format!("{query}:{body}"));
    format!("{}.{body}", hex::encode(checksum))
}

fn decode_find_cursor(
    query: &str,
    token: &str,
    depth: usize,
) -> Result<(bool, Vec<usize>), String> {
    let invalid = "Invalid cursor or changed model, filters or max_depth. Restart the search.";
    let (_, body) = token
        .split_once('.')
        .filter(|_| token.len() <= 8192)
        .ok_or(invalid)?;
    let (limited, position): (bool, Vec<usize>) =
        serde_json::from_slice(&hex::decode(body).map_err(|_| invalid)?).map_err(|_| invalid)?;
    if position.is_empty()
        || position.len() > depth
        || encode_find_cursor(query, limited, &position) != token
    {
        return Err(invalid.into());
    }
    Ok((limited, position))
}

struct FindCtx<'a> {
    api: &'a SketchUpApi,
    default_layer: SULayerRef,
    name_re: Option<Regex>,
    tag_re: Option<Regex>,
    def_re: Option<Regex>,
    want_type: Option<String>,
    want_hidden: Option<bool>,
    within_mm: Option<[f64; 6]>,
    max_depth: usize,
    limit: usize,
    max_scan: usize,
    scanned: usize,
    resume: Vec<usize>,
    next: Vec<usize>,
    depth_limited: bool,
    items: Vec<Value>,
}

impl FindCtx<'_> {
    // Stop before the first unvisited node, never immediately after a match.
    fn visit(&mut self, index: usize) -> bool {
        if self.items.len() >= self.limit || self.scanned >= self.max_scan {
            self.next.push(index);
            return false;
        }
        self.scanned += 1;
        true
    }

    // Ignore empty branches and leaf kinds outside this search. If the SDK
    // can't count children, conservatively report the incomplete traversal.
    fn check_depth_limit(&mut self, ents: SUEntitiesRef) {
        if self.depth_limited {
            return;
        }
        let api = self.api;
        let mut n = 0;
        unsafe {
            self.depth_limited = (api.SUEntitiesGetNumGroups)(ents, &mut n) != SU_ERROR_NONE
                || n > 0
                || (api.SUEntitiesGetNumInstances)(ents, &mut n) != SU_ERROR_NONE
                || n > 0
                || match self.want_type.as_deref() {
                    Some("Edge") => {
                        (api.SUEntitiesGetNumEdges)(ents, false, &mut n) != SU_ERROR_NONE
                    }
                    Some("Face") => (api.SUEntitiesGetNumFaces)(ents, &mut n) != SU_ERROR_NONE,
                    None | Some("SectionPlane") => {
                        (api.SUEntitiesGetNumSectionPlanes)(ents, &mut n) != SU_ERROR_NONE
                    }
                    _ => false,
                }
                || n > 0;
        }
    }
}

fn find_walk(
    ctx: &mut FindCtx<'_>,
    ents: SUEntitiesRef,
    parent_tr: &SUTransformation,
    path_segs: &mut Vec<String>,
) {
    // Child order is groups, instances, then exactly one selected leaf kind.
    // Reconstruct only the ancestors leading to the cursor, skipping siblings.
    let depth = path_segs.len() + 1;
    let start = ctx.resume.pop().unwrap_or_default();
    let api = ctx.api;
    let match_group = matches!(ctx.want_type.as_deref(), None | Some("Group"));
    let match_inst = matches!(ctx.want_type.as_deref(), None | Some("ComponentInstance"));
    let scan_sections = matches!(ctx.want_type.as_deref(), None | Some("SectionPlane"));
    let scan_faces = ctx.want_type.as_deref() == Some("Face");
    let scan_edges = ctx.want_type.as_deref() == Some("Edge");

    // Groups
    let groups = get_entities_groups(api, ents);
    for (index, g) in groups.iter().enumerate().skip(start) {
        let replay = !ctx.resume.is_empty();
        if !replay && !ctx.visit(index) {
            return;
        }
        unsafe {
            let de = (api.SUGroupToDrawingElement)(*g);
            let ent = (api.SUGroupToEntity)(*g);
            let (id, pid) = entity_ids(api, ent);
            let name = api.read_su_string(|s| (api.SUGroupGetName)(*g, s));
            let mut local_tr = SUTransformation::identity();
            let _ = (api.SUGroupGetTransform)(*g, &mut local_tr);
            let world_tr = parent_tr.mul(&local_tr);
            let mut sub_ents = SUEntitiesRef::null();
            let _ = (api.SUGroupGetEntities)(*g, &mut sub_ents);

            if match_group && !replay {
                let mut hidden = false;
                let _ = (api.SUDrawingElementGetHidden)(de, &mut hidden);
                let mut layer = SULayerRef::null();
                let _ = (api.SUDrawingElementGetLayer)(de, &mut layer);
                let tag = read_layer_name(api, layer, ctx.default_layer);

                let mut ok = ctx.def_re.is_none();
                if ok && ctx.want_hidden.is_some_and(|wh| wh != hidden) {
                    ok = false;
                }
                if ok {
                    if let Some(ref rx) = ctx.name_re {
                        if !rx.is_match(&nfc(&name)) {
                            ok = false;
                        }
                    }
                }
                if ok {
                    if let Some(ref rx) = ctx.tag_re {
                        if !rx.is_match(&nfc(&tag)) {
                            ok = false;
                        }
                    }
                }
                let wbb = if ok && sub_ents.is_valid() {
                    let mut lbb = SUBoundingBox3D::default();
                    if (api.SUEntitiesGetBoundingBox)(sub_ents, &mut lbb) == SU_ERROR_NONE {
                        transform_bbox(&lbb, &world_tr)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if ok {
                    if let Some(ref box_mm) = ctx.within_mm {
                        if !wbb.as_ref().is_some_and(|b| bbox_intersects_mm(b, box_mm)) {
                            ok = false;
                        }
                    }
                }
                if ok {
                    ctx.items.push(json!({
                        "id": id,
                        "persistent_id": pid,
                        "type": "Group",
                        "name": name,
                        "tag": tag,
                        "hidden": hidden,
                        "path": path_segs.join(" / "),
                        "bounds_mm": wbb.as_ref().map(bbox_mm_json)
                    }));
                }
            }

            if depth < ctx.max_depth && sub_ents.is_valid() {
                let seg = if name.is_empty() {
                    format!("[Group#{id}]")
                } else {
                    name
                };
                path_segs.push(seg);
                find_walk(ctx, sub_ents, &world_tr, path_segs);
                path_segs.pop();
                if !ctx.next.is_empty() {
                    ctx.next.push(index);
                    return;
                }
            } else if sub_ents.is_valid() {
                ctx.check_depth_limit(sub_ents);
            }
        }
    }

    // ComponentInstances
    let insts = get_entities_instances(api, ents);
    for (i, inst) in insts
        .iter()
        .enumerate()
        .skip(start.saturating_sub(groups.len()))
    {
        let index = groups.len() + i;
        let replay = !ctx.resume.is_empty();
        if !replay && !ctx.visit(index) {
            return;
        }
        unsafe {
            let de = (api.SUComponentInstanceToDrawingElement)(*inst);
            let ent = (api.SUComponentInstanceToEntity)(*inst);
            let (id, pid) = entity_ids(api, ent);
            let name = api.read_su_string(|s| (api.SUComponentInstanceGetName)(*inst, s));
            let mut def = SUComponentDefinitionRef::null();
            let _ = (api.SUComponentInstanceGetDefinition)(*inst, &mut def);
            let def_name = if def.is_valid() {
                api.read_su_string(|s| (api.SUComponentDefinitionGetName)(def, s))
            } else {
                String::new()
            };
            let mut local_tr = SUTransformation::identity();
            let _ = (api.SUComponentInstanceGetTransform)(*inst, &mut local_tr);
            let world_tr = parent_tr.mul(&local_tr);
            let mut sub_ents = SUEntitiesRef::null();
            if def.is_valid() {
                let _ = (api.SUComponentDefinitionGetEntities)(def, &mut sub_ents);
            }

            if match_inst && !replay {
                let mut hidden = false;
                let _ = (api.SUDrawingElementGetHidden)(de, &mut hidden);
                let mut layer = SULayerRef::null();
                let _ = (api.SUDrawingElementGetLayer)(de, &mut layer);
                let tag = read_layer_name(api, layer, ctx.default_layer);

                let mut ok = true;
                if ctx.want_hidden.is_some_and(|wh| wh != hidden) {
                    ok = false;
                }
                if ok {
                    if let Some(ref rx) = ctx.name_re {
                        if !rx.is_match(&nfc(&name)) {
                            ok = false;
                        }
                    }
                }
                if ok {
                    if let Some(ref rx) = ctx.tag_re {
                        if !rx.is_match(&nfc(&tag)) {
                            ok = false;
                        }
                    }
                }
                if ok {
                    if let Some(ref rx) = ctx.def_re {
                        if !rx.is_match(&nfc(&def_name)) {
                            ok = false;
                        }
                    }
                }
                let wbb = if ok && sub_ents.is_valid() {
                    let mut lbb = SUBoundingBox3D::default();
                    if (api.SUEntitiesGetBoundingBox)(sub_ents, &mut lbb) == SU_ERROR_NONE {
                        transform_bbox(&lbb, &world_tr)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if ok {
                    if let Some(ref box_mm) = ctx.within_mm {
                        if !wbb.as_ref().is_some_and(|b| bbox_intersects_mm(b, box_mm)) {
                            ok = false;
                        }
                    }
                }
                if ok {
                    ctx.items.push(json!({
                        "id": id,
                        "persistent_id": pid,
                        "type": "ComponentInstance",
                        "name": name,
                        "definition": def_name,
                        "tag": tag,
                        "hidden": hidden,
                        "path": path_segs.join(" / "),
                        "bounds_mm": wbb.as_ref().map(bbox_mm_json)
                    }));
                }
            }

            if depth < ctx.max_depth && sub_ents.is_valid() {
                let seg = if !name.is_empty() {
                    name
                } else if !def_name.is_empty() {
                    def_name
                } else {
                    format!("[ComponentInstance#{id}]")
                };
                path_segs.push(seg);
                find_walk(ctx, sub_ents, &world_tr, path_segs);
                path_segs.pop();
                if !ctx.next.is_empty() {
                    ctx.next.push(index);
                    return;
                }
            } else if sub_ents.is_valid() {
                ctx.check_depth_limit(sub_ents);
            }
        }
    }

    let offset = groups.len() + insts.len();
    let skip = start.saturating_sub(offset);
    // SectionPlanes (with exact 3D plane-AABB spatial intersection)
    if scan_sections {
        for (i, sp) in get_entities_section_planes(api, ents)
            .into_iter()
            .enumerate()
            .skip(skip)
        {
            if !ctx.visit(offset + i) {
                return;
            }
            unsafe {
                let de = (api.SUSectionPlaneToDrawingElement)(sp);
                let ent = (api.SUSectionPlaneToEntity)(sp);
                let (id, pid) = entity_ids(api, ent);
                let name = api.read_su_string(|s| (api.SUSectionPlaneGetName)(sp, s));
                let mut active = false;
                let _ = (api.SUSectionPlaneIsActive)(sp, &mut active);
                let mut hidden = false;
                let _ = (api.SUDrawingElementGetHidden)(de, &mut hidden);
                let mut layer = SULayerRef::null();
                let _ = (api.SUDrawingElementGetLayer)(de, &mut layer);
                let tag = read_layer_name(api, layer, ctx.default_layer);

                let mut ok = ctx.def_re.is_none();
                if ok && ctx.want_hidden.is_some_and(|wh| wh != hidden) {
                    ok = false;
                }
                if ok {
                    if let Some(ref rx) = ctx.name_re {
                        if !rx.is_match(&nfc(&name)) {
                            ok = false;
                        }
                    }
                }
                if ok {
                    if let Some(ref rx) = ctx.tag_re {
                        if !rx.is_match(&nfc(&tag)) {
                            ok = false;
                        }
                    }
                }

                let mut plane = SUPlane3D::default();
                let has_plane = (api.SUSectionPlaneGetPlane)(sp, &mut plane) == SU_ERROR_NONE;
                if ok {
                    if let Some(ref box_mm) = ctx.within_mm {
                        if !has_plane || !plane_intersects_box_mm(&plane, parent_tr, box_mm) {
                            ok = false;
                        }
                    }
                }
                if ok {
                    let mut row = json!({
                        "id": id,
                        "persistent_id": pid,
                        "type": "SectionPlane",
                        "name": name,
                        "active": active,
                        "tag": tag,
                        "hidden": hidden,
                        "path": path_segs.join(" / ")
                    });
                    if has_plane {
                        let wn = parent_tr.transform_normal(SUVector3D {
                            x: plane.a,
                            y: plane.b,
                            z: plane.c,
                        });
                        row["plane_normal"] = vec_round(wn, 5);
                    }
                    ctx.items.push(row);
                }
            }
        }
    }

    // Faces (only when explicitly requested)
    if scan_faces {
        for (i, f) in get_entities_faces(api, ents)
            .into_iter()
            .enumerate()
            .skip(skip)
        {
            if !ctx.visit(offset + i) {
                return;
            }
            unsafe {
                let de = (api.SUFaceToDrawingElement)(f);
                let ent = (api.SUFaceToEntity)(f);
                let (id, pid) = entity_ids(api, ent);
                let mut hidden = false;
                let _ = (api.SUDrawingElementGetHidden)(de, &mut hidden);
                let mut layer = SULayerRef::null();
                let _ = (api.SUDrawingElementGetLayer)(de, &mut layer);
                let tag = read_layer_name(api, layer, ctx.default_layer);

                let mut ok = ctx.name_re.is_none() && ctx.def_re.is_none();
                if ok && ctx.want_hidden.is_some_and(|wh| wh != hidden) {
                    ok = false;
                }
                if ok {
                    if let Some(ref rx) = ctx.tag_re {
                        if !rx.is_match(&nfc(&tag)) {
                            ok = false;
                        }
                    }
                }
                let wbb = if ok {
                    let mut lbb = SUBoundingBox3D::default();
                    if (api.SUDrawingElementGetBoundingBox)(de, &mut lbb) == SU_ERROR_NONE {
                        transform_bbox(&lbb, parent_tr)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if ok {
                    if let Some(ref box_mm) = ctx.within_mm {
                        if !wbb.as_ref().is_some_and(|b| bbox_intersects_mm(b, box_mm)) {
                            ok = false;
                        }
                    }
                }
                if ok {
                    ctx.items.push(json!({
                        "id": id,
                        "persistent_id": pid,
                        "type": "Face",
                        "tag": tag,
                        "hidden": hidden,
                        "path": path_segs.join(" / "),
                        "bounds_mm": wbb.as_ref().map(bbox_mm_json)
                    }));
                }
            }
        }
    }

    // Edges (only when explicitly requested)
    if scan_edges {
        for (i, ed) in get_entities_edges(api, ents)
            .into_iter()
            .enumerate()
            .skip(skip)
        {
            if !ctx.visit(offset + i) {
                return;
            }
            unsafe {
                let de = (api.SUEdgeToDrawingElement)(ed);
                let ent = (api.SUEdgeToEntity)(ed);
                let (id, pid) = entity_ids(api, ent);
                let mut hidden = false;
                let _ = (api.SUDrawingElementGetHidden)(de, &mut hidden);
                let mut layer = SULayerRef::null();
                let _ = (api.SUDrawingElementGetLayer)(de, &mut layer);
                let tag = read_layer_name(api, layer, ctx.default_layer);

                let mut ok = ctx.name_re.is_none() && ctx.def_re.is_none();
                if ok && ctx.want_hidden.is_some_and(|wh| wh != hidden) {
                    ok = false;
                }
                if ok {
                    if let Some(ref rx) = ctx.tag_re {
                        if !rx.is_match(&nfc(&tag)) {
                            ok = false;
                        }
                    }
                }
                let wbb = if ok {
                    let mut lbb = SUBoundingBox3D::default();
                    if (api.SUDrawingElementGetBoundingBox)(de, &mut lbb) == SU_ERROR_NONE {
                        transform_bbox(&lbb, parent_tr)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if ok {
                    if let Some(ref box_mm) = ctx.within_mm {
                        if !wbb.as_ref().is_some_and(|b| bbox_intersects_mm(b, box_mm)) {
                            ok = false;
                        }
                    }
                }
                if ok {
                    ctx.items.push(json!({
                        "id": id,
                        "persistent_id": pid,
                        "type": "Edge",
                        "tag": tag,
                        "hidden": hidden,
                        "path": path_segs.join(" / "),
                        "bounds_mm": wbb.as_ref().map(bbox_mm_json)
                    }));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn headless_find(
    path: &Path,
    name: Option<&str>,
    tag: Option<&str>,
    definition: Option<&str>,
    entity_type: Option<&str>,
    hidden: Option<bool>,
    within_bounds_mm: Option<[f64; 6]>,
    max_depth: usize,
    limit: usize,
    max_scan: usize,
    cursor: Option<&str>,
) -> Result<Value, String> {
    let t0 = Instant::now();
    if !(1..=MAX_SCAN).contains(&max_scan) {
        return Err(format!("max_scan must be between 1 and {MAX_SCAN}"));
    }
    if !(1..=MAX_NESTING).contains(&max_depth) {
        return Err(format!("max_depth must be between 1 and {MAX_NESTING}"));
    }
    if !(1..=500).contains(&limit) {
        return Err("limit must be between 1 and 500".to_string());
    }
    if let Some(et) = entity_type {
        if !matches!(
            et,
            "Group" | "ComponentInstance" | "SectionPlane" | "Face" | "Edge"
        ) {
            return Err(format!(
                "Invalid entity type '{et}' (expected Group, ComponentInstance, SectionPlane, Face, or Edge)"
            ));
        }
    }
    let name_re = compile_nfc_regex(name)?;
    let tag_re = compile_nfc_regex(tag)?;
    let def_re = compile_nfc_regex(definition)?;

    let identity = FileIdentity::from_path(path)?;
    let filters = json!([
        name,
        tag,
        definition,
        entity_type,
        hidden,
        within_bounds_mm,
        max_depth
    ]);
    let query = format!("find-v1:{identity:?}:{filters}");
    let (depth_limited, resume) = cursor
        .map(|token| decode_find_cursor(&query, token, max_depth))
        .transpose()?
        .unwrap_or_default();
    let lookup = CacheLookup {
        expected_identity: Some(&identity),
        required_sha256: None,
        force_fresh: false,
        allow_cache_store: true,
    };
    let api = SketchUpApi::global()?;
    api.with_cached_model_verified(path, lookup, |model, _load_status, cache_hit| {
        let mut default_layer = SULayerRef::null();
        let mut root_ents = SUEntitiesRef::null();
        unsafe {
            let _ = (api.SUModelGetDefaultLayer)(model, &mut default_layer);
            let _ = (api.SUModelGetEntities)(model, &mut root_ents);
        }

        let mut ctx = FindCtx {
            api,
            default_layer,
            name_re,
            tag_re,
            def_re,
            want_type: entity_type.map(String::from),
            want_hidden: hidden,
            within_mm: within_bounds_mm,
            max_depth,
            limit: limit.clamp(1, 500),
            max_scan,
            scanned: 0,
            depth_limited,
            resume,
            next: Vec::new(),
            items: Vec::new(),
        };

        if !root_ents.is_valid() {
            return Err("Cannot read model entities".into());
        }
        find_walk(
            &mut ctx,
            root_ents,
            &SUTransformation::identity(),
            &mut Vec::new(),
        );
        let mut reasons = Vec::new();
        let next_cursor = (!ctx.next.is_empty()).then(|| {
            if ctx.items.len() == ctx.limit {
                reasons.push("limit");
            }
            if ctx.scanned == ctx.max_scan {
                reasons.push("max_scan");
            }
            encode_find_cursor(&query, ctx.depth_limited, &ctx.next)
        });
        if ctx.depth_limited {
            reasons.push("max_depth");
        }

        Ok(json!({
            "path": path.to_string_lossy(),
            "elapsed_ms": round_n(t0.elapsed().as_secs_f64() * 1000.0, 1),
            "cache_hit": cache_hit,
            "returned": ctx.items.len(),
            "scanned": ctx.scanned,
            "truncated": !reasons.is_empty(),
            "truncation_reasons": reasons,
            "next_cursor": next_cursor,
            "items": ctx.items
        }))
    })
    .map_err(CacheLoadError::into_string)
}

// ---- Tool 6: skp_headless_export_obj (staged + atomic conflict check) ----

#[derive(Clone)]
struct MatEntry {
    mtl_name: String,
    has_texture: bool,
    s_scale: f64,
    t_scale: f64,
}

fn sanitize_ident(s: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.' {
            out.push(ch);
        } else if ch.is_whitespace() {
            out.push('_');
        } else {
            out.push_str(&format!("u{:x}", ch as u32));
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

// Track only the current instance path. Siblings can share a definition.
fn check_obj_branch(
    ancestors: &[SUEntitiesRef],
    ents: SUEntitiesRef,
    group_label: &str,
) -> Result<(), String> {
    if ancestors.len() > MAX_NESTING {
        return Err(format!(
            "OBJ nesting exceeds {MAX_NESTING} levels at '{group_label}'; export cancelled"
        ));
    }
    if ancestors.contains(&ents) {
        return Err(format!(
            "OBJ traversal cycle at '{group_label}'; export cancelled"
        ));
    }
    Ok(())
}

#[test]
fn obj_rejects_cycles_on_the_active_path() {
    let root = SUEntitiesRef::null();
    let child = SUEntitiesRef {
        ptr: std::ptr::dangling_mut(),
    };
    assert!(check_obj_branch(&[root], child, "child").is_ok());
    assert!(check_obj_branch(&[root, child], root, "loop")
        .unwrap_err()
        .contains("cycle"));
}

struct ObjExportCtx<'a> {
    api: &'a SketchUpApi,
    default_layer: SULayerRef,
    vis: SceneVisibility,
    materials: HashMap<*mut c_void, MatEntry>,
    tex_writer: SUTextureWriterRef,
    doublesided: bool,
    obj_out: BufWriter<File>,
    v_count: usize,
    vt_count: usize,
    vn_count: usize,
    tri_count: usize,
    face_count: usize,
    current_mtl: String,
    current_group: String,
    lights: Vec<Value>,
    ancestors: Vec<SUEntitiesRef>,
}

impl ObjExportCtx<'_> {
    fn is_layer_hidden(&self, layer: SULayerRef) -> bool {
        if !layer.is_valid() || layer == self.default_layer {
            return false;
        }
        self.vis.hidden_layers.contains(&layer.ptr)
    }

    fn is_object_hidden(&self, ent: SUEntityRef, elem_hidden: bool) -> bool {
        if self.vis.use_scene_hidden_objects {
            self.vis.scene_hidden_entities.contains(&ent.ptr)
        } else {
            elem_hidden
        }
    }

    fn is_face_hidden(&self, ent: SUEntityRef, elem_hidden: bool, depth: usize) -> bool {
        if depth == 0 && self.vis.use_scene_hidden_geometry {
            self.vis.scene_hidden_entities.contains(&ent.ptr)
        } else {
            elem_hidden
        }
    }

    fn set_group(&mut self, name: &str) -> Result<(), String> {
        if self.current_group != name {
            writeln!(self.obj_out, "g {name}").map_err(|e| format!("OBJ write error: {e}"))?;
            self.current_group = name.to_string();
        }
        Ok(())
    }

    fn set_mtl(&mut self, mtl: &str) -> Result<(), String> {
        if self.current_mtl != mtl {
            writeln!(self.obj_out, "usemtl {mtl}").map_err(|e| format!("OBJ write error: {e}"))?;
            self.current_mtl = mtl.to_string();
        }
        Ok(())
    }

    fn emit_face(
        &mut self,
        face: SUFaceRef,
        world_tr: &SUTransformation,
        inherited_mat: Option<SUMaterialRef>,
        group_label: &str,
        depth: usize,
    ) -> Result<(), String> {
        let api = self.api;
        unsafe {
            let de = (api.SUFaceToDrawingElement)(face);
            let ent = (api.SUFaceToEntity)(face);
            let mut hidden = false;
            let _ = (api.SUDrawingElementGetHidden)(de, &mut hidden);
            if self.is_face_hidden(ent, hidden, depth) {
                return Ok(());
            }
            let mut layer = SULayerRef::null();
            let _ = (api.SUDrawingElementGetLayer)(de, &mut layer);
            if self.is_layer_hidden(layer) {
                return Ok(());
            }

            let mut front_mat = SUMaterialRef::null();
            let _ = (api.SUFaceGetFrontMaterial)(face, &mut front_mat);
            let has_direct_front = front_mat.is_valid();
            let eff_front = if has_direct_front {
                Some(front_mat)
            } else {
                inherited_mat
            };

            let mut back_mat = SUMaterialRef::null();
            let _ = (api.SUFaceGetBackMaterial)(face, &mut back_mat);
            let has_direct_back = back_mat.is_valid();
            let eff_back = if has_direct_back {
                Some(back_mat)
            } else {
                eff_front
            };

            let mut use_tw = false;
            if has_direct_front {
                let mut affine = true;
                if (api.SUFaceIsFrontMaterialAffine)(face, &mut affine) == SU_ERROR_NONE && !affine
                {
                    use_tw = true;
                }
            }
            if !use_tw && self.doublesided && has_direct_back {
                let mut affine = true;
                if (api.SUFaceIsBackMaterialAffine)(face, &mut affine) == SU_ERROR_NONE && !affine {
                    use_tw = true;
                }
            }

            let mut mesh = SUMeshHelperRef::null();
            let cres = if use_tw {
                let (mut fid, mut bid): (c_long, c_long) = (0, 0);
                let _ = (api.SUTextureWriterLoadFace)(self.tex_writer, face, &mut fid, &mut bid);
                (api.SUMeshHelperCreateWithTextureWriter)(&mut mesh, face, self.tex_writer)
            } else {
                (api.SUMeshHelperCreate)(&mut mesh, face)
            };
            if cres != SU_ERROR_NONE || !mesh.is_valid() {
                return Ok(());
            }
            let _mguard = SuMeshHelperGuard { api, mesh };

            let mut n_tris: usize = 0;
            let mut n_verts: usize = 0;
            if (api.SUMeshHelperGetNumTriangles)(mesh, &mut n_tris) != SU_ERROR_NONE || n_tris == 0
            {
                return Ok(());
            }
            if (api.SUMeshHelperGetNumVertices)(mesh, &mut n_verts) != SU_ERROR_NONE || n_verts == 0
            {
                return Ok(());
            }

            let mut verts = vec![SUPoint3D::default(); n_verts];
            let mut normals = vec![SUVector3D::default(); n_verts];
            let mut stq_front = vec![SUPoint3D::default(); n_verts];
            let mut indices = vec![0usize; n_tris * 3];
            let (mut gv, mut gn, mut gs, mut gi) = (0usize, 0usize, 0usize, 0usize);

            if (api.SUMeshHelperGetVertices)(mesh, n_verts, verts.as_mut_ptr(), &mut gv)
                != SU_ERROR_NONE
                || (api.SUMeshHelperGetVertexIndices)(
                    mesh,
                    n_tris * 3,
                    indices.as_mut_ptr(),
                    &mut gi,
                ) != SU_ERROR_NONE
            {
                return Ok(());
            }
            let has_normals =
                (api.SUMeshHelperGetNormals)(mesh, n_verts, normals.as_mut_ptr(), &mut gn)
                    == SU_ERROR_NONE
                    && gn == gv;
            let has_stq =
                (api.SUMeshHelperGetFrontSTQCoords)(mesh, n_verts, stq_front.as_mut_ptr(), &mut gs)
                    == SU_ERROR_NONE
                    && gs == gv;

            let mirrored = world_tr.det3() < 0.0;
            let front_entry = eff_front.and_then(|m| self.materials.get(&m.ptr)).cloned();
            let front_mtl = front_entry
                .as_ref()
                .map(|e| e.mtl_name.as_str())
                .unwrap_or("DefaultMaterial");
            let (u_mul, v_mul) = if !has_direct_front {
                if let Some(ref me) = front_entry {
                    if me.has_texture {
                        (me.s_scale, me.t_scale)
                    } else {
                        (1.0, 1.0)
                    }
                } else {
                    (1.0, 1.0)
                }
            } else {
                (1.0, 1.0)
            };

            self.set_group(group_label)?;
            self.set_mtl(front_mtl)?;

            let v_base = self.v_count;
            let vn_base = self.vn_count;
            let vt_base = self.vt_count;

            for p in &verts[..gv] {
                let wp = world_tr.transform_point(*p);
                let ox = wp.x * INCH_TO_M;
                let oy = wp.z * INCH_TO_M;
                let oz = -wp.y * INCH_TO_M;
                writeln!(self.obj_out, "v {ox:.6} {oy:.6} {oz:.6}")
                    .map_err(|e| format!("OBJ write error: {e}"))?;
            }
            self.v_count += gv;

            if has_stq {
                for s in &stq_front[..gv] {
                    let q = if s.z.abs() > 1e-12 { s.z } else { 1.0 };
                    let u = (s.x / q) * u_mul;
                    let v = (s.y / q) * v_mul;
                    writeln!(self.obj_out, "vt {u:.6} {v:.6}")
                        .map_err(|e| format!("OBJ write error: {e}"))?;
                }
                self.vt_count += gv;
            }

            if has_normals {
                for n in &normals[..gv] {
                    let wn = world_tr.transform_normal(*n);
                    writeln!(self.obj_out, "vn {:.6} {:.6} {:.6}", wn.x, wn.z, -wn.y)
                        .map_err(|e| format!("OBJ write error: {e}"))?;
                }
                self.vn_count += gv;
            }

            let tri_n = gi / 3;
            for t in 0..tri_n {
                let (i0, i1, i2) = if mirrored {
                    (indices[t * 3], indices[t * 3 + 2], indices[t * 3 + 1])
                } else {
                    (indices[t * 3], indices[t * 3 + 1], indices[t * 3 + 2])
                };
                if i0 >= gv || i1 >= gv || i2 >= gv {
                    continue;
                }
                let (v0, v1, v2) = (v_base + i0 + 1, v_base + i1 + 1, v_base + i2 + 1);
                match (has_stq, has_normals) {
                    (true, true) => {
                        let (t0, t1, t2) = (vt_base + i0 + 1, vt_base + i1 + 1, vt_base + i2 + 1);
                        let (n0, n1, n2) = (vn_base + i0 + 1, vn_base + i1 + 1, vn_base + i2 + 1);
                        writeln!(
                            self.obj_out,
                            "f {v0}/{t0}/{n0} {v1}/{t1}/{n1} {v2}/{t2}/{n2}"
                        )
                    }
                    (true, false) => {
                        let (t0, t1, t2) = (vt_base + i0 + 1, vt_base + i1 + 1, vt_base + i2 + 1);
                        writeln!(self.obj_out, "f {v0}/{t0} {v1}/{t1} {v2}/{t2}")
                    }
                    (false, true) => {
                        let (n0, n1, n2) = (vn_base + i0 + 1, vn_base + i1 + 1, vn_base + i2 + 1);
                        writeln!(self.obj_out, "f {v0}//{n0} {v1}//{n1} {v2}//{n2}")
                    }
                    (false, false) => writeln!(self.obj_out, "f {v0} {v1} {v2}"),
                }
                .map_err(|e| format!("OBJ write error: {e}"))?;
                self.tri_count += 1;
            }

            if self.doublesided {
                let back_entry = eff_back.and_then(|m| self.materials.get(&m.ptr)).cloned();
                let back_mtl = back_entry
                    .as_ref()
                    .map(|e| e.mtl_name.as_str())
                    .unwrap_or("DefaultMaterial");
                self.set_mtl(back_mtl)?;
                let mut stq_back = vec![SUPoint3D::default(); n_verts];
                let mut gsb: usize = 0;
                let has_bstq = (api.SUMeshHelperGetBackSTQCoords)(
                    mesh,
                    n_verts,
                    stq_back.as_mut_ptr(),
                    &mut gsb,
                ) == SU_ERROR_NONE
                    && gsb == gv;
                let (bu_mul, bv_mul) = if !has_direct_back {
                    if let Some(ref me) = back_entry {
                        if me.has_texture {
                            (me.s_scale, me.t_scale)
                        } else {
                            (1.0, 1.0)
                        }
                    } else {
                        (1.0, 1.0)
                    }
                } else {
                    (1.0, 1.0)
                };
                let bvt_base = self.vt_count;
                if has_bstq {
                    for s in &stq_back[..gv] {
                        let q = if s.z.abs() > 1e-12 { s.z } else { 1.0 };
                        writeln!(
                            self.obj_out,
                            "vt {:.6} {:.6}",
                            (s.x / q) * bu_mul,
                            (s.y / q) * bv_mul
                        )
                        .map_err(|e| format!("OBJ write error: {e}"))?;
                    }
                    self.vt_count += gv;
                }
                let bvn_base = self.vn_count;
                if has_normals {
                    for n in &normals[..gv] {
                        let wn = world_tr.transform_normal(*n);
                        writeln!(self.obj_out, "vn {:.6} {:.6} {:.6}", -wn.x, -wn.z, wn.y)
                            .map_err(|e| format!("OBJ write error: {e}"))?;
                    }
                    self.vn_count += gv;
                }
                for t in 0..tri_n {
                    let (i0, i1, i2) = if mirrored {
                        (indices[t * 3], indices[t * 3 + 1], indices[t * 3 + 2])
                    } else {
                        (indices[t * 3], indices[t * 3 + 2], indices[t * 3 + 1])
                    };
                    if i0 >= gv || i1 >= gv || i2 >= gv {
                        continue;
                    }
                    let (v0, v1, v2) = (v_base + i0 + 1, v_base + i1 + 1, v_base + i2 + 1);
                    match (has_bstq, has_normals) {
                        (true, true) => {
                            let (t0, t1, t2) =
                                (bvt_base + i0 + 1, bvt_base + i1 + 1, bvt_base + i2 + 1);
                            let (n0, n1, n2) =
                                (bvn_base + i0 + 1, bvn_base + i1 + 1, bvn_base + i2 + 1);
                            writeln!(
                                self.obj_out,
                                "f {v0}/{t0}/{n0} {v1}/{t1}/{n1} {v2}/{t2}/{n2}"
                            )
                        }
                        (true, false) => {
                            let (t0, t1, t2) =
                                (bvt_base + i0 + 1, bvt_base + i1 + 1, bvt_base + i2 + 1);
                            writeln!(self.obj_out, "f {v0}/{t0} {v1}/{t1} {v2}/{t2}")
                        }
                        (false, true) => {
                            let (n0, n1, n2) =
                                (bvn_base + i0 + 1, bvn_base + i1 + 1, bvn_base + i2 + 1);
                            writeln!(self.obj_out, "f {v0}//{n0} {v1}//{n1} {v2}//{n2}")
                        }
                        (false, false) => writeln!(self.obj_out, "f {v0} {v1} {v2}"),
                    }
                    .map_err(|e| format!("OBJ write error: {e}"))?;
                    self.tri_count += 1;
                }
            }

            self.face_count += 1;
        }
        Ok(())
    }

    fn record_light_if_lt(
        &mut self,
        tag_name: &str,
        sub_ents: SUEntitiesRef,
        world_tr: &SUTransformation,
    ) {
        let up = tag_name.to_ascii_uppercase();
        if !(up == "LT" || up.starts_with("LT_") || up.starts_with("LT-") || up.starts_with("LT "))
        {
            return;
        }
        let mut lbb = SUBoundingBox3D::default();
        unsafe {
            if (self.api.SUEntitiesGetBoundingBox)(sub_ents, &mut lbb) != SU_ERROR_NONE {
                return;
            }
        }
        let Some(wbb) = transform_bbox(&lbb, world_tr) else {
            return;
        };
        let cx = (wbb.min_point.x + wbb.max_point.x) * 0.5 * INCH_TO_MM;
        let cy = (wbb.min_point.y + wbb.max_point.y) * 0.5 * INCH_TO_MM;
        let cz = (wbb.min_point.z + wbb.max_point.z) * 0.5 * INCH_TO_MM;
        // The importer applies yaw. Use transformed local side lengths, not
        // the footprint of the already rotated world-axis bounding box.
        let o = world_tr.transform_point(lbb.min_point);
        let x = world_tr.transform_point(SUPoint3D {
            x: lbb.max_point.x,
            ..lbb.min_point
        });
        let y = world_tr.transform_point(SUPoint3D {
            y: lbb.max_point.y,
            ..lbb.min_point
        });
        let sx = (x.x - o.x).hypot(x.y - o.y) * INCH_TO_MM;
        let sy = (y.x - o.x).hypot(y.y - o.y) * INCH_TO_MM;
        let yaw = (x.y - o.y).atan2(x.x - o.x).to_degrees();
        self.lights.push(json!({
            "tag": tag_name,
            "center": [round_n(cx, 2), round_n(cy, 2), round_n(cz, 2)],
            "plan_size": [round_n(sx, 2), round_n(sy, 2)],
            "yaw": round_n(yaw, 2),
            "bottom": round_n(wbb.min_point.z * INCH_TO_MM, 2),
            "top": round_n(wbb.max_point.z * INCH_TO_MM, 2)
        }));
    }

    fn walk_entities(
        &mut self,
        ents: SUEntitiesRef,
        world_tr: &SUTransformation,
        inherited_mat: Option<SUMaterialRef>,
        group_label: &str,
    ) -> Result<(), String> {
        let depth = self.ancestors.len();
        check_obj_branch(&self.ancestors, ents, group_label)?;
        self.ancestors.push(ents);
        let api = self.api;
        for f in get_entities_faces(api, ents) {
            self.emit_face(f, world_tr, inherited_mat, group_label, depth)?;
        }

        for g in get_entities_groups(api, ents) {
            unsafe {
                let de = (api.SUGroupToDrawingElement)(g);
                let ent = (api.SUGroupToEntity)(g);
                let mut hidden = false;
                let _ = (api.SUDrawingElementGetHidden)(de, &mut hidden);
                if self.is_object_hidden(ent, hidden) {
                    continue;
                }
                let mut layer = SULayerRef::null();
                let _ = (api.SUDrawingElementGetLayer)(de, &mut layer);
                if self.is_layer_hidden(layer) {
                    continue;
                }
                let mut gmat = SUMaterialRef::null();
                let _ = (api.SUDrawingElementGetMaterial)(de, &mut gmat);
                let child_mat = if gmat.is_valid() {
                    Some(gmat)
                } else {
                    inherited_mat
                };
                let mut local_tr = SUTransformation::identity();
                let _ = (api.SUGroupGetTransform)(g, &mut local_tr);
                let child_tr = world_tr.mul(&local_tr);

                let mut sub_ents = SUEntitiesRef::null();
                if (api.SUGroupGetEntities)(g, &mut sub_ents) == SU_ERROR_NONE
                    && sub_ents.is_valid()
                {
                    let tag = read_layer_name(api, layer, self.default_layer);
                    self.record_light_if_lt(&tag, sub_ents, &child_tr);
                    let raw_name = api.read_su_string(|s| (api.SUGroupGetName)(g, s));
                    let lbl = if !raw_name.is_empty() {
                        sanitize_ident(&raw_name, group_label)
                    } else if tag != "Untagged" {
                        sanitize_ident(&tag, group_label)
                    } else {
                        group_label.to_string()
                    };
                    self.walk_entities(sub_ents, &child_tr, child_mat, &lbl)?;
                }
            }
        }

        for inst in get_entities_instances(api, ents) {
            unsafe {
                let de = (api.SUComponentInstanceToDrawingElement)(inst);
                let ent = (api.SUComponentInstanceToEntity)(inst);
                let mut hidden = false;
                let _ = (api.SUDrawingElementGetHidden)(de, &mut hidden);
                if self.is_object_hidden(ent, hidden) {
                    continue;
                }
                let mut layer = SULayerRef::null();
                let _ = (api.SUDrawingElementGetLayer)(de, &mut layer);
                if self.is_layer_hidden(layer) {
                    continue;
                }
                let mut imat = SUMaterialRef::null();
                let _ = (api.SUDrawingElementGetMaterial)(de, &mut imat);
                let child_mat = if imat.is_valid() {
                    Some(imat)
                } else {
                    inherited_mat
                };
                let mut local_tr = SUTransformation::identity();
                let _ = (api.SUComponentInstanceGetTransform)(inst, &mut local_tr);
                let child_tr = world_tr.mul(&local_tr);

                let mut def = SUComponentDefinitionRef::null();
                if (api.SUComponentInstanceGetDefinition)(inst, &mut def) == SU_ERROR_NONE
                    && def.is_valid()
                {
                    let mut sub_ents = SUEntitiesRef::null();
                    if (api.SUComponentDefinitionGetEntities)(def, &mut sub_ents) == SU_ERROR_NONE
                        && sub_ents.is_valid()
                    {
                        let tag = read_layer_name(api, layer, self.default_layer);
                        self.record_light_if_lt(&tag, sub_ents, &child_tr);
                        let raw_name =
                            api.read_su_string(|s| (api.SUComponentInstanceGetName)(inst, s));
                        let def_name =
                            api.read_su_string(|s| (api.SUComponentDefinitionGetName)(def, s));
                        let lbl = if !raw_name.is_empty() {
                            sanitize_ident(&raw_name, group_label)
                        } else if !def_name.is_empty() {
                            sanitize_ident(&def_name, group_label)
                        } else {
                            group_label.to_string()
                        };
                        self.walk_entities(sub_ents, &child_tr, child_mat, &lbl)?;
                    }
                }
            }
        }
        self.ancestors.pop();
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
pub fn headless_export_obj(
    path: &Path,
    folder: &Path,
    name: Option<&str>,
    scene_name: Option<&str>,
    doublesided_faces: bool,
    export_cameras: bool,
    export_sun: bool,
    export_lights: bool,
    overwrite: bool,
) -> Result<Value, String> {
    let t0 = Instant::now();
    if folder.to_string_lossy().trim().is_empty() {
        return Err("Export folder path must not be empty".to_string());
    }
    let folder_buf = normalize_dir_target(folder)?;
    let folder = folder_buf.as_path();
    let raw_stem = match name.filter(|s| !s.is_empty()) {
        Some(n) => n.to_string(),
        None => path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("model")
            .to_string(),
    };
    let stem = validate_export_stem(&raw_stem)?;

    // Fast pre-check on known primary outputs before doing tessellation work when overwrite=false.
    let final_obj = folder.join(format!("{stem}.obj"));
    let final_mtl = folder.join(format!("{stem}.mtl"));
    let tex_dir_name = format!("{stem}_textures");
    let final_tex_dir = folder.join(&tex_dir_name);
    let final_cams = folder.join(format!("{stem}_cameras.json"));
    let final_lights = folder.join(format!("{stem}_lights.json"));
    let final_sun = folder.join(format!("{stem}_sun.json"));

    let mut precheck = vec![&final_obj, &final_mtl];
    if export_cameras {
        precheck.push(&final_cams);
    }
    if export_lights {
        precheck.push(&final_lights);
    }
    if export_sun {
        precheck.push(&final_sun);
    }
    for target in &precheck {
        if paths_refer_to_same_file(path, target) {
            return Err(format!(
                "Refusing to overwrite input .skp '{}' via export target '{}'",
                path.display(),
                target.display()
            ));
        }
        if let Ok(meta) = fs::symlink_metadata(target) {
            if meta.is_dir()
                || (meta.file_type().is_symlink()
                    && fs::metadata(target).map(|m| m.is_dir()).unwrap_or(false))
            {
                return Err(format!(
                    "Export target '{}' is an existing directory; refusing to overwrite",
                    target.display()
                ));
            }
        }
    }
    if !overwrite {
        let existing: Vec<String> = precheck
            .iter()
            .filter(|p| fs::symlink_metadata(p).is_ok())
            .map(|p| p.display().to_string())
            .collect();
        if !existing.is_empty() {
            return Err(format!(
                "Export aborted (overwrite=false): target file(s) already exist: {}",
                existing.join(", ")
            ));
        }
    }

    // Stage ALL generated files in an isolated temporary directory first.
    let staging =
        TempDir::new().map_err(|e| format!("Failed to create export staging dir: {e}"))?;
    let stg_obj = staging.path().join(format!("{stem}.obj"));
    let stg_mtl = staging.path().join(format!("{stem}.mtl"));
    let stg_tex_dir = staging.path().join(&tex_dir_name);

    let api = SketchUpApi::global()?;
    api.with_cached_model(path, |model, _load_status, cache_hit| unsafe {
        let mut default_layer = SULayerRef::null();
        let _ = (api.SUModelGetDefaultLayer)(model, &mut default_layer);

        let mut matched_scene_name: Option<String> = None;
        let mut target_scene_ref: Option<SUSceneRef> = None;

        if let Some(target_scene) = scene_name.map(str::trim).filter(|s| !s.is_empty()) {
            let want_nfc = nfc(target_scene);
            let mut ns: usize = 0;
            let _ = (api.SUModelGetNumScenes)(model, &mut ns);
            let mut scenes = vec![SUSceneRef::null(); ns];
            let mut gs: usize = 0;
            if ns > 0 {
                let _ = (api.SUModelGetScenes)(model, ns, scenes.as_mut_ptr(), &mut gs);
                scenes.truncate(gs);
            }
            let found = scenes.into_iter().find(|sc| {
                let nm = api.read_su_string(|s| (api.SUSceneGetName)(*sc, s));
                nm == target_scene || nfc(&nm) == want_nfc
            });
            let Some(sc) = found else {
                return Err(format!(
                    "Scene '{target_scene}' not found in {}",
                    path.display()
                ));
            };
            matched_scene_name = Some(api.read_su_string(|s| (api.SUSceneGetName)(sc, s)));
            target_scene_ref = Some(sc);
        }

        let vis = compute_scene_visibility(api, model, default_layer, target_scene_ref);

        // Export materials & embedded textures into staging
        let mut nm: usize = 0;
        let _ = (api.SUModelGetNumMaterials)(model, &mut nm);
        let mut mats = vec![SUMaterialRef::null(); nm];
        let mut gm: usize = 0;
        if nm > 0 {
            let _ = (api.SUModelGetMaterials)(model, nm, mats.as_mut_ptr(), &mut gm);
            mats.truncate(gm);
        }

        let mut materials_map: HashMap<*mut c_void, MatEntry> = HashMap::new();
        let mut used_mtl_names: HashSet<String> = HashSet::new();
        // sanitize_ident emits ASCII. Reserve file stems case-insensitively even
        // when staging and publication volumes have different case rules.
        used_mtl_names.insert("defaultmaterial".into());
        let mut staged_textures: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut mtl_buf = String::new();
        mtl_buf.push_str("# Exported by sketchup-mcp-rs (headless SketchUpAPI.framework)\n");
        mtl_buf.push_str("newmtl DefaultMaterial\nKa 0.0000 0.0000 0.0000\nKd 0.8500 0.8500 0.8500\nKs 0.1000 0.1000 0.1000\nd 1.0000\nillum 2\n\n");

        for (idx, m) in mats.iter().copied().enumerate() {
            let raw_name = api.read_su_string(|s| (api.SUMaterialGetName)(m, s));
            let base = sanitize_ident(&raw_name, &format!("Mat_{idx}"));
            let mut mtl_name = base.clone();
            let mut suffix = 1usize;
            while !used_mtl_names.insert(mtl_name.to_ascii_lowercase()) {
                suffix += 1;
                mtl_name = format!("{base}_{suffix}");
            }

            let mut color = SUColor {
                red: 217,
                green: 217,
                blue: 217,
                alpha: 255,
            };
            let _ = (api.SUMaterialGetColor)(m, &mut color);
            let mut opacity: c_double = 1.0;
            let _ = (api.SUMaterialGetOpacity)(m, &mut opacity);
            let mut use_op = false;
            let _ = (api.SUMaterialGetUseOpacity)(m, &mut use_op);
            let d = if use_op { opacity.clamp(0.0, 1.0) } else { 1.0 };

            let mut tex = SUTextureRef::null();
            let mut has_texture = false;
            let mut tex_rel_path: Option<String> = None;
            let mut s_scale = 1.0f64;
            let mut t_scale = 1.0f64;

            if (api.SUMaterialGetTexture)(m, &mut tex) == SU_ERROR_NONE && tex.is_valid() {
                let mut w_px: usize = 0;
                let mut h_px: usize = 0;
                let _ = (api.SUTextureGetDimensions)(
                    tex,
                    &mut w_px,
                    &mut h_px,
                    &mut s_scale,
                    &mut t_scale,
                );
                if s_scale.abs() < 1e-12 {
                    s_scale = 1.0;
                }
                if t_scale.abs() < 1e-12 {
                    t_scale = 1.0;
                }
                let orig_fname = api.read_su_string(|s| (api.SUTextureGetFileName)(tex, s));
                let ext = Path::new(&orig_fname)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .filter(|e| {
                        matches!(
                            e.as_str(),
                            "png" | "jpg" | "jpeg" | "tif" | "tiff" | "bmp" | "webp"
                        )
                    })
                    .unwrap_or_else(|| "png".to_string());
                let safe_tex_name = format!("{mtl_name}.{ext}");
                fs::create_dir_all(&stg_tex_dir)
                    .map_err(|e| format!("Failed to create staged texture dir: {e}"))?;
                let abs_stg_tex = stg_tex_dir.join(&safe_tex_name);
                if let Ok(c_tex) = CString::new(abs_stg_tex.to_string_lossy().as_bytes()) {
                    let r1 = (api.SUTextureWriteOriginalToFile)(tex, c_tex.as_ptr());
                    let ok = r1 == SU_ERROR_NONE
                        || (api.SUTextureWriteToFile)(tex, c_tex.as_ptr()) == SU_ERROR_NONE;
                    if ok && abs_stg_tex.is_file() {
                        has_texture = true;
                        tex_rel_path = Some(format!("{tex_dir_name}/{safe_tex_name}"));
                        staged_textures.push((abs_stg_tex, final_tex_dir.join(&safe_tex_name)));
                    }
                }
            }

            let rgb = [
                color.red as f64 / 255.0,
                color.green as f64 / 255.0,
                color.blue as f64 / 255.0,
            ];
            let kd = if has_texture { [1.0, 1.0, 1.0] } else { rgb };
            mtl_buf.push_str(&format!(
                "newmtl {mtl_name}\nKa 0.0000 0.0000 0.0000\nKd {:.4} {:.4} {:.4}\nKs 0.1000 0.1000 0.1000\nd {:.4}\nillum 2\n",
                kd[0], kd[1], kd[2], d
            ));
            if let Some(ref rel) = tex_rel_path {
                mtl_buf.push_str(&format!("map_Kd {rel}\n"));
            }
            mtl_buf.push('\n');

            materials_map.insert(
                m.ptr,
                MatEntry {
                    mtl_name,
                    has_texture,
                    s_scale,
                    t_scale,
                },
            );
        }

        fs::write(&stg_mtl, &mtl_buf)
            .map_err(|e| format!("Failed to write staged MTL: {e}"))?;

        let mut tw = SUTextureWriterRef::null();
        let _ = (api.SUTextureWriterCreate)(&mut tw);
        let _tw_guard = SuTextureWriterGuard { api, writer: tw };

        let obj_file = File::create(&stg_obj)
            .map_err(|e| format!("Failed to create staged OBJ: {e}"))?;
        let mut obj_out = BufWriter::with_capacity(256 * 1024, obj_file);
        writeln!(
            obj_out,
            "# Exported by sketchup-mcp-rs (headless SketchUpAPI.framework)"
        )
        .map_err(|e| format!("OBJ write error: {e}"))?;
        writeln!(
            obj_out,
            "# Units: meters, Y-up (Blender wm.obj_import compatible)"
        )
        .map_err(|e| format!("OBJ write error: {e}"))?;
        writeln!(obj_out, "mtllib {stem}.mtl").map_err(|e| format!("OBJ write error: {e}"))?;

        let mut ctx = ObjExportCtx {
            api,
            default_layer,
            vis,
            materials: materials_map,
            tex_writer: tw,
            doublesided: doublesided_faces,
            obj_out,
            v_count: 0,
            vt_count: 0,
            vn_count: 0,
            tri_count: 0,
            face_count: 0,
            current_mtl: String::new(),
            current_group: String::new(),
            lights: Vec::new(),
            ancestors: Vec::new(),
        };

        let mut root_ents = SUEntitiesRef::null();
        let _ = (api.SUModelGetEntities)(model, &mut root_ents);
        if !root_ents.is_valid() {
            return Err("Cannot read model entities for OBJ export".into());
        }
        ctx.walk_entities(root_ents, &SUTransformation::identity(), None, "Model")?;
        ctx.obj_out
            .flush()
            .map_err(|e| format!("OBJ flush error: {e}"))?;
        drop(ctx.obj_out);

        let mut staged_pairs: Vec<(PathBuf, PathBuf)> = vec![
            (stg_obj.clone(), final_obj.clone()),
            (stg_mtl, final_mtl.clone()),
        ];
        staged_pairs.extend(staged_textures.iter().cloned());

        let mut cameras_count = 0usize;
        if export_cameras {
            let mut cams = Vec::new();
            let mut ns: usize = 0;
            let _ = (api.SUModelGetNumScenes)(model, &mut ns);
            if ns > 0 {
                let mut scenes = vec![SUSceneRef::null(); ns];
                let mut gs: usize = 0;
                if (api.SUModelGetScenes)(model, ns, scenes.as_mut_ptr(), &mut gs) == SU_ERROR_NONE
                {
                    for sc in &scenes[..gs] {
                        let mut use_cam = true;
                        let _ = (api.SUSceneGetUseCamera)(*sc, &mut use_cam);
                        if !use_cam {
                            continue;
                        }
                        let mut cam = SUCameraRef::null();
                        if (api.SUSceneGetCamera)(*sc, &mut cam) == SU_ERROR_NONE {
                            if let Some(cj) = read_camera_json(api, cam, 1.7778) {
                                let nm = api.read_su_string(|s| (api.SUSceneGetName)(*sc, s));
                                let sc_vis =
                                    compute_scene_visibility(api, model, default_layer, Some(*sc));
                                cams.push(json!({
                                    "name": nm,
                                    "eye": cj["eye_mm"],
                                    "target": cj["target_mm"],
                                    "up": cj["up"],
                                    "perspective": cj["perspective"],
                                    "fov": cj["fov"],
                                    "height_mm": cj["height_mm"],
                                    "aspect": cj["aspect"],
                                    "hidden_tags": sc_vis.hidden_layer_names
                                }));
                            }
                        }
                    }
                }
            }
            if cams.is_empty() {
                let mut cam = SUCameraRef::null();
                if (api.SUModelGetCamera)(model, &mut cam) == SU_ERROR_NONE {
                    if let Some(cj) = read_camera_json(api, cam, 1.7778) {
                        cams.push(json!({
                            "name": "Active View",
                            "eye": cj["eye_mm"],
                            "target": cj["target_mm"],
                            "up": cj["up"],
                            "perspective": cj["perspective"],
                            "fov": cj["fov"],
                            "height_mm": cj["height_mm"],
                            "aspect": cj["aspect"],
                            "hidden_tags": ctx.vis.hidden_layer_names
                        }));
                    }
                }
            }
            cameras_count = cams.len();
            let stg_cams = staging.path().join(format!("{stem}_cameras.json"));
            fs::write(
                &stg_cams,
                serde_json::to_string_pretty(&cams).unwrap_or_else(|_| "[]".into()),
            )
            .map_err(|e| format!("Failed to write staged cameras JSON: {e}"))?;
            staged_pairs.push((stg_cams, final_cams.clone()));
        }

        if export_lights {
            let stg_lights = staging.path().join(format!("{stem}_lights.json"));
            fs::write(
                &stg_lights,
                serde_json::to_string_pretty(&ctx.lights).unwrap_or_else(|_| "[]".into()),
            )
            .map_err(|e| format!("Failed to write staged lights JSON: {e}"))?;
            staged_pairs.push((stg_lights, final_lights.clone()));
        }

        let mut sun_summary = Value::Null;
        if export_sun {
            let sun = read_scene_or_model_shadow_info_json(api, model, target_scene_ref);
            let stg_sun = staging.path().join(format!("{stem}_sun.json"));
            fs::write(
                &stg_sun,
                serde_json::to_string_pretty(&sun).unwrap_or_else(|_| "{}".into()),
            )
            .map_err(|e| format!("Failed to write staged sun JSON: {e}"))?;
            staged_pairs.push((stg_sun, final_sun.clone()));
            sun_summary = json!({
                "display": sun["display"],
                "sun_elevation_deg": sun["sun_elevation_deg"],
                "sun_azimuth_deg": sun["sun_azimuth_deg"],
                "time_local_iso": sun["time_local_iso"]
            });
        }

        // Complete pre-validation + transactional publish (with backup & rollback on overwrite=true)
        let retire = disabled_metadata(folder, &stem, export_cameras, export_lights, export_sun);
        publish_staged_files_transactionally(&staged_pairs, &retire, folder, Some(path), overwrite)?;

        let obj_bytes = fs::metadata(&final_obj).map(|m| m.len()).unwrap_or(0);
        let mut files = Map::new();
        files.insert("obj".into(), json!(final_obj.to_string_lossy()));
        files.insert("mtl".into(), json!(final_mtl.to_string_lossy()));
        if !staged_textures.is_empty() {
            files.insert("textures_dir".into(), json!(final_tex_dir.to_string_lossy()));
        }
        if export_cameras {
            files.insert("cameras".into(), json!(final_cams.to_string_lossy()));
        }
        if export_lights {
            files.insert("lights".into(), json!(final_lights.to_string_lossy()));
        }
        if export_sun {
            files.insert("sun".into(), json!(final_sun.to_string_lossy()));
        }

        Ok(json!({
            "ok": true,
            "engine": "sketchup-mcp-rs/headless",
            "elapsed_ms": round_n(t0.elapsed().as_secs_f64() * 1000.0, 1),
            "cache_hit": cache_hit,
            "source": path.to_string_lossy(),
            "scene_filter": matched_scene_name,
            "doublesided_faces": doublesided_faces,
            "faces_exported": ctx.face_count,
            "triangles_exported": ctx.tri_count,
            "vertices_exported": ctx.v_count,
            "materials_exported": ctx.materials.len(),
            "textures_written": staged_textures.len(),
            "cameras_exported": cameras_count,
            "lights_exported": if export_lights { ctx.lights.len() } else { 0 },
            "obj_size_bytes": obj_bytes,
            "sun": sun_summary,
            "files": Value::Object(files)
        }))
    })
}

// ---- Tool 7: skp_headless_save_version (staged + readback version check + explicit skip report) ----

pub fn headless_save_version(
    path: &Path,
    output_path: &Path,
    version: &str,
    fix_errors: bool,
    orient_faces: bool,
    purge_unused: bool,
    overwrite: bool,
) -> Result<Value, String> {
    let t0 = Instant::now();
    let resolved_out = resolve_output_path(output_path)?;
    if paths_refer_to_same_file(path, &resolved_out) {
        return Err(format!(
            "Refusing to overwrite input .skp '{}' in place; specify a distinct output_path",
            path.display()
        ));
    }
    if let Ok(meta) = fs::symlink_metadata(&resolved_out) {
        if meta.is_dir() || (meta.is_symlink() && resolved_out.is_dir()) {
            return Err(format!(
                "Output path '{}' is an existing directory",
                resolved_out.display()
            ));
        }
        if !overwrite {
            return Err(format!(
                "{} already exists (pass overwrite=true to replace it).",
                resolved_out.display()
            ));
        }
    }
    let ver_spec = crate::version::parse_version_spec(version)?;
    let ver_enum = ver_spec.to_c_enum();

    let api = SketchUpApi::global()?;
    let guard = api.open_model(path)?;
    let model = guard.model;

    let mut purged_layers: usize = 0;
    let mut purged_layer_folders: usize = 0;
    let mut operations = Map::new();
    let mut executed_ops: Vec<&'static str> = Vec::new();
    let mut skipped_ops: Vec<Value> = Vec::new();
    let warnings: Vec<String>;
    let api_ver = format!("{}.{}", api.api_major, api.api_minor);

    unsafe {
        if fix_errors {
            let r = (api.SUModelFixErrors)(model);
            if r != SU_ERROR_NONE {
                return Err(format!("SUModelFixErrors failed ({})", su_error_name(r)));
            }
            operations.insert("fix_errors".into(), json!({ "status": "executed" }));
            executed_ops.push("fix_errors");
        }
        if orient_faces {
            if let Some(f) = api.SUModelOrientFacesConsistently {
                let r = f(model, true);
                if r != SU_ERROR_NONE {
                    return Err(format!(
                        "SUModelOrientFacesConsistently failed ({})",
                        su_error_name(r)
                    ));
                }
                operations.insert("orient_faces".into(), json!({ "status": "executed" }));
                executed_ops.push("orient_faces");
            } else {
                let reason = format!(
                    "SUModelOrientFacesConsistently unavailable in loaded SketchUpAPI {api_ver}"
                );
                operations.insert(
                    "orient_faces".into(),
                    json!({ "status": "skipped", "reason": reason }),
                );
                skipped_ops.push(json!({ "operation": "orient_faces", "reason": reason }));
            }
        }
        if purge_unused {
            if let Some(f) = api.SUModelPurgeUnusedLayers {
                let r = f(model, &mut purged_layers);
                if r == SU_ERROR_NONE {
                    operations.insert(
                        "purge_unused_layers".into(),
                        json!({ "status": "executed", "purged": purged_layers }),
                    );
                    executed_ops.push("purge_unused_layers");
                } else {
                    let reason = format!("SUModelPurgeUnusedLayers returned {}", su_error_name(r));
                    operations.insert(
                        "purge_unused_layers".into(),
                        json!({ "status": "failed", "reason": reason }),
                    );
                    skipped_ops
                        .push(json!({ "operation": "purge_unused_layers", "reason": reason }));
                }
            } else {
                let reason =
                    format!("SUModelPurgeUnusedLayers unavailable in loaded SketchUpAPI {api_ver}");
                operations.insert(
                    "purge_unused_layers".into(),
                    json!({ "status": "skipped", "reason": reason }),
                );
                skipped_ops.push(json!({ "operation": "purge_unused_layers", "reason": reason }));
            }

            if let Some(f) = api.SUModelPurgeEmptyLayerFolders {
                let r = f(model, &mut purged_layer_folders);
                if r == SU_ERROR_NONE {
                    operations.insert(
                        "purge_empty_layer_folders".into(),
                        json!({ "status": "executed", "purged": purged_layer_folders }),
                    );
                    executed_ops.push("purge_empty_layer_folders");
                } else {
                    let reason = format!(
                        "SUModelPurgeEmptyLayerFolders returned {}",
                        su_error_name(r)
                    );
                    operations.insert(
                        "purge_empty_layer_folders".into(),
                        json!({ "status": "failed", "reason": reason }),
                    );
                    skipped_ops.push(
                        json!({ "operation": "purge_empty_layer_folders", "reason": reason }),
                    );
                }
            } else {
                let reason = format!(
                    "SUModelPurgeEmptyLayerFolders unavailable in loaded SketchUpAPI {api_ver}"
                );
                operations.insert(
                    "purge_empty_layer_folders".into(),
                    json!({ "status": "skipped", "reason": reason }),
                );
                skipped_ops
                    .push(json!({ "operation": "purge_empty_layer_folders", "reason": reason }));
            }

            if let Some(f) = api.SUModelPurgeUnusedMaterials {
                let r = f(model);
                if r == SU_ERROR_NONE {
                    operations.insert(
                        "purge_unused_materials".into(),
                        json!({ "status": "executed" }),
                    );
                    executed_ops.push("purge_unused_materials");
                } else {
                    let reason =
                        format!("SUModelPurgeUnusedMaterials returned {}", su_error_name(r));
                    operations.insert(
                        "purge_unused_materials".into(),
                        json!({ "status": "failed", "reason": reason }),
                    );
                    skipped_ops
                        .push(json!({ "operation": "purge_unused_materials", "reason": reason }));
                }
            } else {
                let reason = format!(
                    "SUModelPurgeUnusedMaterials requires SketchUp C API >= 14.2 (loaded: {api_ver}); unused materials were NOT purged"
                );
                operations.insert(
                    "purge_unused_materials".into(),
                    json!({ "status": "skipped", "reason": reason }),
                );
                skipped_ops
                    .push(json!({ "operation": "purge_unused_materials", "reason": reason }));
            }
        }

        // Warn when saving to a pre-2021 legacy format if tag-folder visibility
        // is used by scenes or currently hidden folders (Tag Folders were added in 2021).
        warnings = legacy_tag_folder_warnings(api, model, ver_spec);

        // Write to staging first, verify header & version match, then publish atomically.
        let staging =
            TempDir::new().map_err(|e| format!("Failed to create save staging dir: {e}"))?;
        let staged_skp = staging.path().join("output.skp");
        let staged_str = staged_skp
            .to_str()
            .ok_or_else(|| "Invalid UTF-8 staging path".to_string())?;
        let c_out = CString::new(staged_str).map_err(|_| "Path contains NUL byte".to_string())?;
        let r = (api.SUModelSaveToFileWithVersion)(model, c_out.as_ptr(), ver_enum);
        if r != SU_ERROR_NONE {
            return Err(format!(
                "SUModelSaveToFileWithVersion failed for '{}' ({}: code {})",
                output_path.display(),
                su_error_name(r),
                r
            ));
        }

        let readback = audit_skp_container(&staged_skp, Some(version), 1024, false)?;
        if readback.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return Err(format!(
                "Saved SKP failed readback verification for target version '{version}': {}",
                serde_json::to_string(&readback["checks"]).unwrap_or_default()
            ));
        }

        publish_file(&staged_skp, &resolved_out, overwrite)?;
    }

    api.invalidate_model_cache();
    let size_bytes = fs::metadata(&resolved_out).map(|m| m.len()).unwrap_or(0);
    let header_ver = read_skp_header_version(&resolved_out);

    Ok(json!({
        "ok": true,
        "engine": "sketchup-mcp-rs/headless",
        "api_version": api_ver,
        "elapsed_ms": round_n(t0.elapsed().as_secs_f64() * 1000.0, 1),
        "source": path.to_string_lossy(),
        "output_path": resolved_out.to_string_lossy(),
        "requested_version": version,
        "skp_header_version": header_ver,
        "version_verified": true,
        "size_bytes": size_bytes,
        "actions": executed_ops,
        "operations": Value::Object(operations),
        "skipped_operations": skipped_ops,
        "purged_layers": purged_layers,
        "purged_layer_folders": purged_layer_folders,
        "warnings": warnings
    }))
}

fn legacy_tag_folder_warnings(
    api: &SketchUpApi,
    model: SUModelRef,
    ver_spec: crate::version::SkpVersionSpec,
) -> Vec<String> {
    let crate::version::SkpVersionSpec::LegacyYear { year, .. } = ver_spec else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    unsafe {
        let mut scene_names: Vec<String> = Vec::new();
        if let Some(f_num) = api.SUSceneGetNumLayerFolders {
            let mut n_scenes: usize = 0;
            if (api.SUModelGetNumScenes)(model, &mut n_scenes) == SU_ERROR_NONE && n_scenes > 0 {
                let mut scenes = vec![SUSceneRef::null(); n_scenes];
                let mut got: usize = 0;
                if (api.SUModelGetScenes)(model, n_scenes, scenes.as_mut_ptr(), &mut got)
                    == SU_ERROR_NONE
                {
                    for sc in &scenes[..got] {
                        if !sc.is_valid() {
                            continue;
                        }
                        let mut use_hl = false;
                        let _ = (api.SUSceneGetUseHiddenLayers)(*sc, &mut use_hl);
                        if !use_hl {
                            continue;
                        }
                        let mut n_sf: usize = 0;
                        if f_num(*sc, &mut n_sf) == SU_ERROR_NONE && n_sf > 0 {
                            let name = api.read_su_string(|s| (api.SUSceneGetName)(*sc, s));
                            scene_names.push(if name.is_empty() {
                                "(unnamed)".to_string()
                            } else {
                                name
                            });
                        }
                    }
                }
            }
        }
        if !scene_names.is_empty() {
            warnings.push(format!(
                "SketchUp {year} format does not preserve scene-level hidden tag folders (Tag Folders require SketchUp 2021+); affected scenes ({}): {}. Convert folder hiding to per-tag visibility on a copy and verify each scene.",
                scene_names.len(),
                scene_names.join(", ")
            ));
        }

        let mut hidden_folders: Vec<String> = Vec::new();
        let mut seen_folders: HashSet<*mut c_void> = HashSet::new();
        for layer in get_model_layers(api, model) {
            if !layer.is_valid() {
                continue;
            }
            let mut folder = SULayerFolderRef::null();
            if (api.SULayerGetParentLayerFolder)(layer, &mut folder) != SU_ERROR_NONE {
                continue;
            }
            let mut depth = 0usize;
            while folder.is_valid() && depth < 64 {
                if seen_folders.insert(folder.ptr) {
                    let mut visible = true;
                    if (api.SULayerFolderGetVisibility)(folder, &mut visible) == SU_ERROR_NONE
                        && !visible
                    {
                        let name = api.read_su_string(|s| (api.SULayerFolderGetName)(folder, s));
                        hidden_folders.push(if name.is_empty() {
                            "(unnamed)".to_string()
                        } else {
                            name
                        });
                    }
                }
                let mut parent = SULayerFolderRef::null();
                if (api.SULayerFolderGetParentLayerFolder)(folder, &mut parent) != SU_ERROR_NONE {
                    break;
                }
                folder = parent;
                depth += 1;
            }
        }
        if !hidden_folders.is_empty() {
            warnings.push(format!(
                "SketchUp {year} format does not preserve hidden tag folder visibility (Tag Folders require SketchUp 2021+); hidden folders ({}): {}. Verify tag visibility after reopening.",
                hidden_folders.len(),
                hidden_folders.join(", ")
            ));
        }
    }
    warnings
}
