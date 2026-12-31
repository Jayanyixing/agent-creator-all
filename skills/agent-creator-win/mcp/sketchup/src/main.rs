//! `sketchup-mcp-rs` — Native Cross-Platform Rust SketchUp Headless + Desktop Dual-Engine MCP Server & CLI.

#[path = "../../../rust/win_fs.rs"]
pub(crate) mod win_fs;

mod bridge;
mod calculations;
mod ffi;
mod headless;
mod mcp;
mod native;
mod native_exports;
mod ruby_ops;
mod tags;
mod tools;
mod version;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::ffi::SketchUpApi;
use crate::headless::{
    audit_skp_with_options, headless_export_obj, headless_extract_thumbnail, headless_find,
    headless_hierarchy, headless_info, headless_save_version, headless_scenes,
    headless_tags_materials,
};
use crate::mcp::{run_mcp_stdio, McpConfig, SERVER_VERSION};

fn print_help() {
    eprintln!(
        "sketchup-mcp-rs {SERVER_VERSION} — Rust SketchUp Headless (SketchUpAPI) + Desktop Dual-Engine MCP\n\
\n\
USAGE:\n\
  sketchup-mcp-rs [--mcp]           Run MCP over stdio. Desktop defaults to direct Ruby TCP.\n\
  SKETCHUP_MCP_UPSTREAM=<index.mjs> opts into the Node compatibility proxy. SKETCHUP_MCP_NATIVE_BRIDGE=1 overrides it.\n\
  sketchup-mcp-rs audit <file.skp> [--expected-version V] [--min-bytes N] [--require-thumbnail] [--verify-sdk] [--extract-thumbnail PATH [--overwrite]]\n\
  sketchup-mcp-rs info <file.skp> [--expected-version V] [--require-thumbnail] [--no-verify-sdk] [--bypass-cache]\n\
  sketchup-mcp-rs extract-thumbnail <file.skp> <out.png> [--overwrite]\n\
  sketchup-mcp-rs scenes <file.skp> [--filter REGEX] [--include-hidden-tags]\n\
  sketchup-mcp-rs tags <file.skp> [--filter REGEX] [--include-definitions]\n\
  sketchup-mcp-rs hierarchy <file.skp> [--max-depth N] [--max-nodes N]\n\
  sketchup-mcp-rs find <file.skp> [--name R] [--tag R] [--definition R] [--type T] [--max-depth N] [--limit N] [--max-scan N] [--cursor TOKEN]\n\
  sketchup-mcp-rs export-obj <file.skp> --folder <DIR> [--name N] [--scene S] [--doublesided] [--overwrite]\n\
  sketchup-mcp-rs save-version <in.skp> <out.skp> --version <VER> [--fix-errors] [--orient-faces] [--purge-unused] [--overwrite]\n\
  sketchup-mcp-rs --version | --help"
    );
}

fn next_arg(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("Missing value for {flag}"))
}

fn run_cli(args: &[String]) -> i32 {
    let sub = args[0].as_str();
    let res: Result<(serde_json::Value, i32), String> = match sub {
        "audit" => (|| {
            let skp = PathBuf::from(args.get(1).ok_or("Missing <file.skp>")?);
            let mut expected: Option<String> = None;
            let mut min_bytes: usize = 1024;
            let mut req_thumb = false;
            let mut verify_sdk = false;
            let mut ext_thumb: Option<PathBuf> = None;
            let mut overwrite = false;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--expected-version" => {
                        expected = Some(next_arg(args, &mut i, "--expected-version")?)
                    }
                    "--min-bytes" => {
                        min_bytes = next_arg(args, &mut i, "--min-bytes")?
                            .parse()
                            .map_err(|_| "Invalid --min-bytes")?;
                    }
                    "--require-thumbnail" => req_thumb = true,
                    "--verify-sdk" => verify_sdk = true,
                    "--extract-thumbnail" => {
                        ext_thumb = Some(PathBuf::from(next_arg(
                            args,
                            &mut i,
                            "--extract-thumbnail",
                        )?));
                    }
                    "--overwrite" => overwrite = true,
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            let mut r = audit_skp_with_options(
                &skp,
                expected.as_deref(),
                min_bytes,
                req_thumb,
                verify_sdk,
            )?;
            if let Some(ref out_thumb) = ext_thumb {
                let ex = headless_extract_thumbnail(&skp, out_thumb, overwrite)?;
                if let Some(c) = r.get_mut("container").and_then(|v| v.as_object_mut()) {
                    c.insert("thumbnail_extracted_to".into(), ex["output_path"].clone());
                }
            }
            let code = if r.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                0
            } else {
                1
            };
            Ok((r, code))
        })(),
        "info" => (|| {
            let skp = PathBuf::from(args.get(1).ok_or("Missing <file.skp>")?);
            let mut expected: Option<String> = None;
            let mut req_thumb = false;
            let mut verify_sdk = true;
            let mut bypass_cache = false;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--expected-version" => {
                        expected = Some(next_arg(args, &mut i, "--expected-version")?)
                    }
                    "--require-thumbnail" => req_thumb = true,
                    "--verify-sdk" => verify_sdk = true,
                    "--no-verify-sdk" => verify_sdk = false,
                    "--bypass-cache" => bypass_cache = true,
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            let r = headless_info(
                &skp,
                expected.as_deref(),
                req_thumb,
                verify_sdk,
                bypass_cache,
            )?;
            let code = if r.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                0
            } else {
                1
            };
            Ok((r, code))
        })(),
        "extract-thumbnail" => (|| {
            let skp = PathBuf::from(args.get(1).ok_or("Missing <file.skp>")?);
            let out = PathBuf::from(args.get(2).ok_or("Missing <out.png>")?);
            let mut overwrite = false;
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--overwrite" => overwrite = true,
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            Ok((headless_extract_thumbnail(&skp, &out, overwrite)?, 0))
        })(),
        "scenes" => (|| {
            let skp = PathBuf::from(args.get(1).ok_or("Missing <file.skp>")?);
            let mut filter: Option<String> = None;
            let mut inc_tags = false;
            let mut limit = 200usize;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--filter" => filter = Some(next_arg(args, &mut i, "--filter")?),
                    "--include-hidden-tags" => inc_tags = true,
                    "--limit" => {
                        limit = next_arg(args, &mut i, "--limit")?
                            .parse()
                            .map_err(|_| "Invalid --limit")?
                    }
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            Ok((
                headless_scenes(&skp, filter.as_deref(), true, inc_tags, limit)?,
                0,
            ))
        })(),
        "tags" => (|| {
            let skp = PathBuf::from(args.get(1).ok_or("Missing <file.skp>")?);
            let mut filter: Option<String> = None;
            let mut inc_defs = false;
            let mut limit = 200usize;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--filter" => filter = Some(next_arg(args, &mut i, "--filter")?),
                    "--include-definitions" => inc_defs = true,
                    "--limit" => {
                        limit = next_arg(args, &mut i, "--limit")?
                            .parse()
                            .map_err(|_| "Invalid --limit")?
                    }
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            Ok((
                headless_tags_materials(&skp, filter.as_deref(), inc_defs, limit)?,
                0,
            ))
        })(),
        "hierarchy" => (|| {
            let skp = PathBuf::from(args.get(1).ok_or("Missing <file.skp>")?);
            let mut max_depth = 3usize;
            let mut max_nodes = 250usize;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--max-depth" => {
                        max_depth = next_arg(args, &mut i, "--max-depth")?
                            .parse()
                            .map_err(|_| "Invalid --max-depth")?
                    }
                    "--max-nodes" => {
                        max_nodes = next_arg(args, &mut i, "--max-nodes")?
                            .parse()
                            .map_err(|_| "Invalid --max-nodes")?
                    }
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            Ok((
                headless_hierarchy(&skp, max_depth, max_nodes, true, true)?,
                0,
            ))
        })(),
        "find" => (|| {
            let skp = PathBuf::from(args.get(1).ok_or("Missing <file.skp>")?);
            let mut name: Option<String> = None;
            let mut tag: Option<String> = None;
            let mut defn: Option<String> = None;
            let mut etype: Option<String> = None;
            let mut limit = 100usize;
            let mut max_depth = 6usize;
            let mut cursor = None;
            let mut max_scan = headless::MAX_SCAN;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--name" => name = Some(next_arg(args, &mut i, "--name")?),
                    "--tag" => tag = Some(next_arg(args, &mut i, "--tag")?),
                    "--definition" => defn = Some(next_arg(args, &mut i, "--definition")?),
                    "--type" => etype = Some(next_arg(args, &mut i, "--type")?),
                    "--cursor" => cursor = Some(next_arg(args, &mut i, "--cursor")?),
                    "--max-scan" => {
                        max_scan = next_arg(args, &mut i, "--max-scan")?
                            .parse()
                            .map_err(|_| "Invalid --max-scan")?
                    }
                    "--limit" => {
                        limit = next_arg(args, &mut i, "--limit")?
                            .parse()
                            .map_err(|_| "Invalid --limit")?
                    }
                    "--max-depth" => {
                        max_depth = next_arg(args, &mut i, "--max-depth")?
                            .parse()
                            .map_err(|_| "Invalid --max-depth")?
                    }
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            Ok((
                headless_find(
                    &skp,
                    name.as_deref(),
                    tag.as_deref(),
                    defn.as_deref(),
                    etype.as_deref(),
                    None,
                    None,
                    max_depth,
                    limit,
                    max_scan,
                    cursor.as_deref(),
                )?,
                0,
            ))
        })(),
        "export-obj" => (|| {
            let skp = PathBuf::from(args.get(1).ok_or("Missing <file.skp>")?);
            let mut folder: Option<PathBuf> = None;
            let mut name: Option<String> = None;
            let mut scene: Option<String> = None;
            let mut doublesided = false;
            let mut overwrite = false;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--folder" => folder = Some(PathBuf::from(next_arg(args, &mut i, "--folder")?)),
                    "--name" => name = Some(next_arg(args, &mut i, "--name")?),
                    "--scene" => scene = Some(next_arg(args, &mut i, "--scene")?),
                    "--doublesided" => doublesided = true,
                    "--overwrite" => overwrite = true,
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            let out_dir = folder.ok_or("Missing --folder <DIR>")?;
            Ok((
                headless_export_obj(
                    &skp,
                    &out_dir,
                    name.as_deref(),
                    scene.as_deref(),
                    doublesided,
                    true,
                    true,
                    true,
                    overwrite,
                )?,
                0,
            ))
        })(),
        "save-version" => (|| {
            let src = PathBuf::from(args.get(1).ok_or("Missing <in.skp>")?);
            let dst = PathBuf::from(args.get(2).ok_or("Missing <out.skp>")?);
            let mut version: Option<String> = None;
            let mut fix_errors = false;
            let mut orient_faces = false;
            let mut purge_unused = false;
            let mut overwrite = false;
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--version" => version = Some(next_arg(args, &mut i, "--version")?),
                    "--fix-errors" => fix_errors = true,
                    "--orient-faces" => orient_faces = true,
                    "--purge-unused" => purge_unused = true,
                    "--overwrite" => overwrite = true,
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            let ver = version.ok_or("Missing --version <VER>")?;
            Ok((
                headless_save_version(
                    &src,
                    &dst,
                    &ver,
                    fix_errors,
                    orient_faces,
                    purge_unused,
                    overwrite,
                )?,
                0,
            ))
        })(),
        other => Err(format!("Unknown subcommand: {other}")),
    };

    match res {
        Ok((val, code)) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into())
            );
            code
        }
        Err(e) => {
            println!("{}", serde_json::json!({ "ok": false, "error": e }));
            2
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();

    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!("sketchup-mcp-rs {SERVER_VERSION}");
        return ExitCode::SUCCESS;
    }
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        print_help();
        return ExitCode::SUCCESS;
    }

    let exit_code = if let Some(first) = args.first() {
        if matches!(
            first.as_str(),
            "audit"
                | "info"
                | "extract-thumbnail"
                | "scenes"
                | "tags"
                | "hierarchy"
                | "find"
                | "export-obj"
                | "save-version"
        ) {
            run_cli(&args)
        } else {
            let mut upstream: Option<PathBuf> = None;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--mcp" => {}
                    "--upstream" => {
                        i += 1;
                        if let Some(p) = args.get(i) {
                            upstream = Some(PathBuf::from(p));
                        }
                    }
                    other if !other.starts_with('-') && upstream.is_none() => {
                        upstream = Some(PathBuf::from(other));
                    }
                    _ => {}
                }
                i += 1;
            }
            if upstream.is_some()
                && bridge::setting("SKETCHUP_MCP_UPSTREAM").is_none()
                && bridge::setting("SKETCHUP_MCP_NATIVE_BRIDGE").as_deref() != Some("1")
            {
                eprintln!("--upstream requires explicit SKETCHUP_MCP_UPSTREAM for the Node compatibility proxy");
                return ExitCode::from(2);
            }
            let cfg = McpConfig::resolve(upstream);
            match run_mcp_stdio(cfg) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("sketchup-mcp-rs error: {e}");
                    1
                }
            }
        }
    } else {
        let cfg = McpConfig::resolve(None);
        match run_mcp_stdio(cfg) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("sketchup-mcp-rs error: {e}");
                1
            }
        }
    };

    SketchUpApi::terminate_if_loaded();
    ExitCode::from(exit_code as u8)
}

#[cfg(test)]
mod tests {
    use crate::ffi::{
        cache_entry_matches, parse_model_version, FileIdentity, SUPlane3D, SUPoint3D,
        SUTransformation, SketchUpApi,
    };
    use crate::headless::{
        audit_skp_container, headless_info, headless_scenes, parse_skp_header,
        paths_refer_to_same_file, plane_intersects_box_mm, publish_staged_files_with_hook,
        read_file_with_verified_identity, validate_export_stem, validate_jpeg_bytes,
        validate_png_bytes, verify_consistent_file_identity,
    };
    use crate::mcp::SERVER_VERSION;
    use crate::tools::{decorate_stock_tools, HEADLESS_TOOL_NAMES};
    use crate::version::check_expected_version;
    use serde_json::json;
    #[cfg(unix)]
    use std::ffi::{c_char, c_int, CString};
    use std::fs::{self, OpenOptions};
    use std::io::{Cursor, Seek, SeekFrom, Write};
    #[cfg(unix)]
    use std::os::unix::fs::{symlink, MetadataExt};
    use std::path::Path;
    use std::thread;
    use std::time::Duration;
    use tempfile::TempDir;

    #[cfg(unix)]
    #[repr(C)]
    #[derive(Copy, Clone)]
    struct Timespec {
        tv_sec: i64,
        tv_nsec: i64,
    }

    #[cfg(unix)]
    extern "C" {
        fn utimensat(
            dirfd: c_int,
            path: *const c_char,
            times: *const Timespec,
            flag: c_int,
        ) -> c_int;
    }

    #[cfg(unix)]
    struct SavedTimes {
        atime_sec: i64,
        atime_nsec: i64,
        mtime_sec: i64,
        mtime_nsec: i64,
    }

    #[cfg(unix)]
    fn capture_file_times(path: &Path) -> SavedTimes {
        let meta = fs::metadata(path).unwrap();
        SavedTimes {
            atime_sec: meta.atime(),
            atime_nsec: meta.atime_nsec(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        }
    }

    #[cfg(unix)]
    fn set_exact_atime_mtime(path: &Path, saved: &SavedTimes) {
        const AT_FDCWD: c_int = -2;
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let times = [
            Timespec {
                tv_sec: saved.atime_sec,
                tv_nsec: saved.atime_nsec,
            },
            Timespec {
                tv_sec: saved.mtime_sec,
                tv_nsec: saved.mtime_nsec,
            },
        ];
        let rc = unsafe { utimensat(AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0) };
        assert_eq!(rc, 0, "utimensat failed for {}", path.display());
    }

    #[cfg(windows)]
    struct SavedTimes {
        atime: windows_sys::Win32::Foundation::FILETIME,
        mtime: windows_sys::Win32::Foundation::FILETIME,
    }

    #[cfg(windows)]
    fn capture_file_times(path: &Path) -> SavedTimes {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
        use windows_sys::Win32::Storage::FileSystem::GetFileTime;
        let f = fs::File::open(path).unwrap();
        let mut atime: FILETIME = unsafe { std::mem::zeroed() };
        let mut mtime: FILETIME = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileTime(
                f.as_raw_handle() as HANDLE,
                std::ptr::null_mut(),
                &mut atime,
                &mut mtime,
            )
        };
        assert_ne!(ok, 0, "GetFileTime failed for {}", path.display());
        SavedTimes { atime, mtime }
    }

    #[cfg(windows)]
    fn set_exact_atime_mtime(path: &Path, saved: &SavedTimes) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::SetFileTime;
        let f = OpenOptions::new().write(true).open(path).unwrap();
        let ok = unsafe {
            SetFileTime(
                f.as_raw_handle() as HANDLE,
                std::ptr::null(),
                &saved.atime,
                &saved.mtime,
            )
        };
        assert_ne!(ok, 0, "SetFileTime failed for {}", path.display());
    }

    fn make_valid_1x1_png() -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, 1, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&[255, 0, 0, 255]).unwrap();
        }
        out
    }

    fn make_zip_skp(version: &str, thumb: Option<&[u8]>) -> Vec<u8> {
        let text = format!("\u{feff}SketchUp Model\u{feff}{{{version}}}");
        let mut bytes: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let mut zip_buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut zip_buf);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("model.dat", opts).unwrap();
            zw.write_all(&vec![b'M'; 2048]).unwrap();
            if let Some(tb) = thumb {
                zw.start_file("meta/preview_thumbnail.png", opts).unwrap();
                zw.write_all(tb).unwrap();
            }
            zw.finish().unwrap();
        }
        bytes.extend_from_slice(&zip_buf.into_inner());
        bytes
    }

    #[test]
    fn test_server_version_has_git_sha_stamp() {
        let parts: Vec<&str> = SERVER_VERSION.split('+').collect();
        assert_eq!(parts.len(), 2, "SERVER_VERSION={SERVER_VERSION}");
        assert_eq!(parts[0], env!("CARGO_PKG_VERSION"));
        assert!(!parts[1].is_empty());
    }

    #[test]
    fn test_unified_version_alias_resolution() {
        for (alias, expected_enum) in [
            ("8", 5),
            ("v8", 5),
            ("version_8", 5),
            ("2018", 11),
            ("v2018", 11),
            ("2020", 13),
            ("version_2020", 13),
            ("v2020", 13),
            ("su2020", 13),
            ("2021", 14),
            ("2021+", 14),
            ("versionless", 14),
            ("current", 14),
            ("latest", 14),
            ("2026", 14),
        ] {
            assert_eq!(
                parse_model_version(alias).unwrap(),
                expected_enum,
                "alias={alias}"
            );
        }
        assert!(parse_model_version("9999").is_err());
        assert!(parse_model_version("foo").is_err());

        let hdr_2026 = json!({ "version_raw": "26.0.428", "major": 26, "release_year": 2026 });
        for alias in ["latest", "current", "2021+", "versionless", "2021", "2026"] {
            let (ok, msg) = check_expected_version(alias, &hdr_2026, "versionless_zip");
            assert!(ok, "expected alias={alias} to match 2026 ZIP: {msg}");
        }
        let (ok_2020_on_2026, _) = check_expected_version("2020", &hdr_2026, "versionless_zip");
        assert!(!ok_2020_on_2026);

        let hdr_2020 = json!({ "version_raw": "20.2.172", "major": 20, "release_year": 2020 });
        for alias in ["2020", "version_2020", "v2020", "su2020"] {
            let (ok, msg) = check_expected_version(alias, &hdr_2020, "legacy_binary");
            assert!(ok, "expected alias={alias} to match 2020 legacy: {msg}");
            let (ok_zip, _) = check_expected_version(alias, &hdr_2020, "versionless_zip");
            assert!(!ok_zip, "alias={alias} must reject ZIP container");
        }
    }

    #[test]
    fn test_png_and_jpeg_decode_validation() {
        let valid_png = make_valid_1x1_png();
        assert_eq!(validate_png_bytes(&valid_png).unwrap(), (1, 1));
        assert!(validate_png_bytes(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x00").is_err());
        let mut bad_crc = valid_png.clone();
        let last = bad_crc.len() - 1;
        bad_crc[last] ^= 0xFF;
        assert!(validate_png_bytes(&bad_crc).is_err());
        assert!(validate_png_bytes(&valid_png[..valid_png.len() - 12]).is_err());
        assert!(validate_jpeg_bytes(b"\xFF\xD8\xFF\xE0corrupt").is_err());
        // R22 (M1 P1): 16384x16384 RGB JPEG header bomb (768 MiB decoded) must fail at read_info() before decode!
        let sof0_bomb: &[u8] = &[
            0xFF, 0xD8, // SOI
            0xFF, 0xC0, 0x00, 0x11, // SOF0, length=17
            0x08, // 8-bit precision
            0x40, 0x00, // height = 16384
            0x40, 0x00, // width = 16384
            0x03, // 3 components (RGB/YCbCr)
            0x01, 0x11, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00, 0xFF, 0xD9, // EOI
        ];
        let jb_err = validate_jpeg_bytes(sof0_bomb).unwrap_err();
        assert!(jb_err.contains("128 MiB"), "{jb_err}");
    }

    #[test]
    fn test_audit_hardening_without_expected_version() {
        let td = TempDir::new().unwrap();

        // 1. Unparseable/missing version field fails even without expected_version
        let bad_ver = td.path().join("no_version.skp");
        let text = "\u{feff}SketchUp Model\u{feff}{not_a_version}";
        let mut bytes: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        bytes.extend_from_slice(&vec![0xAB; 2048]);
        fs::write(&bad_ver, &bytes).unwrap();
        let rep1 = audit_skp_container(&bad_ver, None, 1024, false).unwrap();
        assert_eq!(rep1["ok"], json!(false));
        assert_eq!(rep1["verification_scope"], json!("container_only"));
        let codes1: Vec<&str> = rep1["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["status"] == "FAIL")
            .filter_map(|c| c["code"].as_str())
            .collect();
        assert!(codes1.contains(&"invalid_version"), "{codes1:?}");

        // 2. 2020 header + ZIP body fails even without expected_version
        let hybrid = td.path().join("hybrid_2020_zip.skp");
        fs::write(
            &hybrid,
            make_zip_skp("20.2.172", Some(&make_valid_1x1_png())),
        )
        .unwrap();
        let rep2 = audit_skp_container(&hybrid, None, 1024, false).unwrap();
        assert_eq!(rep2["ok"], json!(false));
        let codes2: Vec<&str> = rep2["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["status"] == "FAIL")
            .filter_map(|c| c["code"].as_str())
            .collect();
        assert!(codes2.contains(&"container_version_mismatch"), "{codes2:?}");

        // 3. Corrupt non-empty PNG thumbnail fails even without expected_version or require_thumbnail
        let bad_thumb = td.path().join("bad_thumb.skp");
        let fake_png = [b"\x89PNG\r\n\x1a\n".as_slice(), &[0u8; 64]].concat();
        fs::write(&bad_thumb, make_zip_skp("26.0.428", Some(&fake_png))).unwrap();
        let rep3 = audit_skp_container(&bad_thumb, None, 1024, false).unwrap();
        assert_eq!(rep3["ok"], json!(false));
        let codes3: Vec<&str> = rep3["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["status"] == "FAIL")
            .filter_map(|c| c["code"].as_str())
            .collect();
        assert!(codes3.contains(&"corrupt_thumbnail"), "{codes3:?}");

        // 4. Valid 2026 ZIP with real PNG passes container_only audit
        let good = td.path().join("good_2026.skp");
        fs::write(&good, make_zip_skp("26.0.428", Some(&make_valid_1x1_png()))).unwrap();
        let rep4 = audit_skp_container(&good, None, 1024, true).unwrap();
        assert_eq!(rep4["ok"], json!(true), "{rep4}");
        assert_eq!(rep4["verification_scope"], json!("container_only"));

        // 5. Legacy 2020 binary without --verify-sdk emits explicit WARN
        let leg = td.path().join("legacy_2020.skp");
        let ltxt = "\u{feff}SketchUp Model\u{feff}{20.2.172}";
        let mut lbytes: Vec<u8> = ltxt.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        lbytes.extend_from_slice(&vec![0x55; 2048]);
        fs::write(&leg, &lbytes).unwrap();
        let rep5 = audit_skp_container(&leg, None, 1024, false).unwrap();
        assert_eq!(rep5["ok"], json!(true), "{rep5}");
        let warns5: Vec<&str> = rep5["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["status"] == "WARN")
            .filter_map(|c| c["code"].as_str())
            .collect();
        assert!(warns5.contains(&"legacy_unverified_body"), "{warns5:?}");
    }

    #[test]
    fn test_transactional_publish_rollback_on_mid_publish_failure() {
        let td = TempDir::new().unwrap();
        let stage = td.path().join("stage");
        let dest = td.path().join("dest");
        fs::create_dir_all(&stage).unwrap();
        fs::create_dir_all(&dest).unwrap();

        let s1 = stage.join("a.obj");
        let s2 = stage.join("b.mtl");
        let s3 = stage.join("c_sun.json");
        fs::write(&s1, b"NEW_OBJ").unwrap();
        fs::write(&s2, b"NEW_MTL").unwrap();
        fs::write(&s3, b"NEW_SUN").unwrap();

        let d1 = dest.join("a.obj");
        let d2 = dest.join("b.mtl");
        let d3 = dest.join("c_sun.json");
        fs::write(&d1, b"OLD_OBJ").unwrap();
        // d2 does NOT exist initially (newly placed file should be cleaned up on rollback)
        fs::write(&d3, b"OLD_SUN").unwrap();

        let pairs = vec![(s1, d1.clone()), (s2, d2.clone()), (s3, d3.clone())];
        let retire = ["cameras", "lights", "sun"].map(|k| dest.join(format!("a_{k}.json")));
        for file in &retire {
            fs::write(file, file.file_name().unwrap().as_encoded_bytes()).unwrap();
        }
        let err = publish_staged_files_with_hook(&pairs, &retire, &dest, None, true, |idx| {
            if idx == retire.len() + 2 {
                assert!(retire.iter().all(|file| !file.exists()));
                assert_eq!(fs::read(&d1).unwrap(), b"NEW_OBJ");
                Err("injected failure on 3rd file".to_string())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert!(err.contains("rolled back"), "{err}");
        assert_eq!(fs::read(&d1).unwrap(), b"OLD_OBJ");
        assert!(
            !d2.exists(),
            "newly placed file must be removed on rollback"
        );
        assert_eq!(fs::read(&d3).unwrap(), b"OLD_SUN");
        for file in &retire {
            assert_eq!(
                fs::read(file).unwrap(),
                file.file_name().unwrap().as_encoded_bytes()
            );
        }
    }

    #[test]
    fn rollback_removes_new_destination_tree() {
        let td = TempDir::new().unwrap();
        let source = td.path().join("source");
        fs::write(&source, b"file").unwrap();
        for overwrite in [false, true] {
            let dest = td.path().join("new/output");
            let pairs = vec![
                (source.clone(), dest.join("images/first")),
                (source.clone(), dest.join("second")),
            ];
            let err = publish_staged_files_with_hook(&pairs, &[], &dest, None, overwrite, |idx| {
                if idx == 1 {
                    Err("stop".into())
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
            assert!(err.contains("rolled back"), "{err}");
            assert!(!td.path().join("new").exists());
        }
    }

    #[test]
    fn test_capture_views_tool_not_read_only() {
        let stock = vec![
            json!({ "name": "run_ruby", "description": "ruby", "inputSchema": { "type": "object", "properties": {} } }),
        ];
        let out = decorate_stock_tools(stock);
        let cv = out.iter().find(|t| t["name"] == "capture_views").unwrap();
        assert_eq!(cv["annotations"]["readOnlyHint"], json!(false));
        assert!(cv["inputSchema"]["properties"]["overwrite"].is_object());
    }

    #[test]
    fn test_transformation_math_and_mirroring() {
        let mut t = SUTransformation::identity();
        t.values[12] = 10.0;
        t.values[13] = 20.0;
        t.values[14] = 30.0;
        let p = t.transform_point(SUPoint3D {
            x: 1.0,
            y: 2.0,
            z: 3.0,
        });
        assert!((p.x - 11.0).abs() < 1e-9);
        assert!((p.y - 22.0).abs() < 1e-9);
        assert!((p.z - 33.0).abs() < 1e-9);
        assert!((t.det3() - 1.0).abs() < 1e-9);

        let mut mirror = SUTransformation::identity();
        mirror.values[0] = -1.0;
        assert!(mirror.det3() < 0.0);
    }

    #[test]
    fn test_skp_header_utf16_parsing() {
        let text = "\u{feff}SketchUp Model\u{feff}{26.0.428}";
        let bytes: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let hdr = parse_skp_header(&bytes);
        assert_eq!(hdr["valid_magic"], json!(true));
        assert_eq!(hdr["version_raw"], json!("26.0.428"));
        assert_eq!(hdr["release_year"], json!(2026));
    }

    #[test]
    fn test_corrupt_2026_header_without_zip_fails_audit() {
        let td = TempDir::new().unwrap();
        let p = td.path().join("corrupt_2026.skp");
        let text = "\u{feff}SketchUp Model\u{feff}{26.0.428}";
        let mut bytes: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        bytes.resize(4096, 0);
        fs::write(&p, &bytes).unwrap();
        let report = audit_skp_container(&p, Some("2026"), 1024, true).unwrap();
        assert_eq!(report["ok"], json!(false));
        let codes: Vec<&str> = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["status"] == "FAIL")
            .filter_map(|c| c["code"].as_str())
            .collect();
        assert!(codes.contains(&"missing_zip_container"));
        assert!(codes.contains(&"missing_thumbnail"));
        assert!(codes.contains(&"expected_version"));
    }

    #[test]
    fn test_same_file_detection_symlink_and_hardlink() {
        let td = TempDir::new().unwrap();
        let orig = td.path().join("model.skp");
        let sym = td.path().join("link.png");
        let hard = td.path().join("hard.png");
        let other = td.path().join("other.png");
        fs::write(&orig, b"hello").unwrap();
        #[cfg(unix)]
        {
            symlink(&orig, &sym).unwrap();
            assert!(paths_refer_to_same_file(&orig, &sym));
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_file(&orig, &sym).is_ok() {
                assert!(paths_refer_to_same_file(&orig, &sym));
            }
        }
        fs::hard_link(&orig, &hard).unwrap();
        assert!(paths_refer_to_same_file(&orig, &orig));
        assert!(paths_refer_to_same_file(&orig, &hard));
        assert!(!paths_refer_to_same_file(&orig, &other));
    }

    #[test]
    fn test_validate_export_stem_rejects_traversal() {
        assert_eq!(validate_export_stem("museum_v2").unwrap(), "museum_v2");
        assert!(validate_export_stem("../escape").is_err());
        assert!(validate_export_stem("a/b").is_err());
        assert!(validate_export_stem("a\\b").is_err());
        assert!(validate_export_stem("..").is_err());
        assert!(validate_export_stem("   ").is_err());
    }

    #[test]
    fn test_plane_intersects_box_mm() {
        // Horizontal section plane at z = 1200 mm (47.244094488 in): 0x + 0y - 1z + 47.244094488 = 0
        let plane = SUPlane3D {
            a: 0.0,
            b: 0.0,
            c: -1.0,
            d: 1200.0 / 25.4,
        };
        let id = SUTransformation::identity();
        assert!(plane_intersects_box_mm(
            &plane,
            &id,
            &[5000.0, 5000.0, 0.0, 10000.0, 10000.0, 3000.0]
        ));
        assert!(!plane_intersects_box_mm(
            &plane,
            &id,
            &[0.0, 0.0, 2000.0, 10000.0, 10000.0, 5000.0]
        ));
    }

    #[test]
    fn test_decorate_stock_tools_merges_headless_and_desktop() {
        let stock = vec![
            json!({ "name": "ping", "description": "ping", "inputSchema": { "type": "object", "properties": {} } }),
            json!({ "name": "run_ruby", "description": "ruby", "inputSchema": { "type": "object", "properties": {} } }),
            json!({ "name": "save_model", "description": "save", "inputSchema": { "type": "object", "properties": { "path": { "type": "string" } } } }),
            json!({ "name": "export_for_render", "description": "export", "inputSchema": { "type": "object", "properties": { "blender_script": { "type": "boolean", "default": true } } } }),
        ];
        let out = decorate_stock_tools(stock);
        let names: Vec<&str> = out.iter().filter_map(|t| t["name"].as_str()).collect();
        for h in HEADLESS_TOOL_NAMES {
            assert!(names.contains(h), "missing headless tool {h}");
        }
        assert!(names.contains(&"capture_views"));
        assert!(names.contains(&"get_hierarchy"));
        let info = out
            .iter()
            .find(|t| t["name"] == "skp_headless_info")
            .unwrap();
        assert!(info["inputSchema"]["properties"]
            .get("extract_thumbnail")
            .is_none());
        let efr = out
            .iter()
            .find(|t| t["name"] == "export_for_render")
            .unwrap();
        assert_eq!(
            efr["inputSchema"]["properties"]["blender_script"]["default"],
            json!(false)
        );
        assert!(efr["inputSchema"]["properties"]["export_sun"].is_object());
    }

    #[test]
    fn test_file_identity_and_cache_predicate_invalidation() {
        let td = TempDir::new().unwrap();
        let target = td.path().join("model.skp");
        let payload_a = vec![b'A'; 4096];
        let payload_b = vec![b'B'; 4096];
        fs::write(&target, &payload_a).unwrap();

        let orig_times = capture_file_times(&target);
        let vr1 = read_file_with_verified_identity(&target).unwrap();
        let id1 = vr1.identity.clone();
        let sha1 = vr1.sha256.clone();

        // Exact match with matching sha256 hits cache.
        assert!(cache_entry_matches(
            &id1,
            Some(&sha1),
            &id1,
            Some(&sha1),
            false
        ));
        // force_fresh (e.g. audit.ok=false or bypass_cache=true) NEVER hits cache.
        assert!(!cache_entry_matches(
            &id1,
            Some(&sha1),
            &id1,
            Some(&sha1),
            true
        ));
        // Unhashed cache entry (warmed by non-hashing tool like scenes) NEVER satisfies verified lookup.
        assert!(!cache_entry_matches(&id1, None, &id1, Some(&sha1), false));
        // Different sha256 NEVER hits cache even if FileIdentity is identical.
        assert!(!cache_entry_matches(
            &id1,
            Some(&sha1),
            &id1,
            Some("deadbeef"),
            false
        ));
        // Different dev, ino, or ctime_ns NEVER hits cache even when path, size, and mtime_ns match.
        let mut diff_ino = id1.clone();
        diff_ino.ino = id1.ino.wrapping_add(1);
        assert!(!cache_entry_matches(
            &id1,
            Some(&sha1),
            &diff_ino,
            None,
            false
        ));
        let mut diff_ctime = id1.clone();
        diff_ctime.ctime_ns += 1;
        assert!(!cache_entry_matches(
            &id1,
            Some(&sha1),
            &diff_ctime,
            None,
            false
        ));
        let mut diff_dev = id1.clone();
        diff_dev.dev = id1.dev.wrapping_add(1);
        assert!(!cache_entry_matches(
            &id1,
            Some(&sha1),
            &diff_dev,
            None,
            false
        ));

        // Mid-read consistency helper rejects fd/path/size changes.
        assert!(verify_consistent_file_identity(&id1, &id1, &id1, payload_a.len()).is_ok());
        assert!(verify_consistent_file_identity(&id1, &diff_ctime, &id1, payload_a.len()).is_err());
        assert!(verify_consistent_file_identity(&id1, &id1, &diff_ino, payload_a.len()).is_err());
        assert!(verify_consistent_file_identity(&id1, &id1, &id1, payload_a.len() - 1).is_err());

        // Real OS rename-replace with EXACT same size and restored mtime -> different inode & identity.
        let tmp = td.path().join("replacement.skp");
        fs::write(&tmp, &payload_b).unwrap();
        fs::rename(&tmp, &target).unwrap();
        set_exact_atime_mtime(&target, &orig_times);
        let id2 = FileIdentity::from_path(&target).unwrap();
        assert_eq!(id2.size, id1.size);
        assert_eq!(id2.mtime_ns, id1.mtime_ns);
        assert_ne!(id2.ino, id1.ino);
        assert_ne!(id2, id1);

        // Real OS in-place overwrite (SAME inode) with EXACT same size and restored mtime -> ctime_ns changes.
        let times_before = capture_file_times(&target);
        let id3 = FileIdentity::from_path(&target).unwrap();
        thread::sleep(Duration::from_millis(20));
        {
            let mut f = OpenOptions::new().write(true).open(&target).unwrap();
            f.seek(SeekFrom::Start(0)).unwrap();
            f.write_all(&payload_a).unwrap();
            f.sync_all().unwrap();
        }
        set_exact_atime_mtime(&target, &times_before);
        let id4 = FileIdentity::from_path(&target).unwrap();
        assert_eq!(id4.ino, id3.ino, "in-place overwrite must keep same inode");
        assert_eq!(id4.size, id3.size);
        assert_eq!(id4.mtime_ns, id3.mtime_ns);
        assert_ne!(id4.ctime_ns, id3.ctime_ns);
        assert_ne!(id4, id3);
    }

    #[test]
    fn test_headless_info_cache_poisoning_same_size_and_mtime_sdk() {
        let Ok(api) = SketchUpApi::global() else {
            return;
        };
        api.invalidate_model_cache();

        let td = TempDir::new().unwrap();
        let skp = td.path().join("cache_guard.skp");
        api.create_test_skp_file(&skp, 17, 14).unwrap();
        let valid_bytes = fs::read(&skp).unwrap();
        let orig_times = capture_file_times(&skp);
        let orig_id = FileIdentity::from_path(&skp).unwrap();

        // Build unreadable 2020 SKP with the EXACT SAME byte length as the valid SKP.
        let bad_hdr = "\u{feff}\u{0eff}SketchUp Model\u{feff}{20.2.172}VFF";
        let mut corrupt_2020: Vec<u8> = bad_hdr
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        corrupt_2020.resize(valid_bytes.len(), 0x55);
        assert_eq!(corrupt_2020.len(), valid_bytes.len());

        // 1. Initial verified read populates cache; second read hits verified cache; bypass_cache misses.
        let r1 = headless_info(&skp, None, false, true, false).unwrap();
        assert_eq!(r1["ok"], json!(true));
        assert_eq!(r1["cache_hit"], json!(false));
        assert_eq!(r1["sdk_verified"], json!(true));
        assert_eq!(r1["audit"]["container"]["sdk_verified"], json!(true));
        assert_eq!(r1["statistics"]["edges"], json!(17));
        let valid_sha = r1["audit"]["sha256"].as_str().unwrap().to_string();

        let r2 = headless_info(&skp, None, false, true, false).unwrap();
        assert_eq!(r2["ok"], json!(true));
        assert_eq!(r2["cache_hit"], json!(true));
        assert_eq!(r2["sdk_verified"], json!(true));
        assert_eq!(r2["statistics"]["edges"], json!(17));

        let r_bypass = headless_info(&skp, None, false, true, true).unwrap();
        assert_eq!(r_bypass["ok"], json!(true));
        assert_eq!(r_bypass["cache_hit"], json!(false));
        assert_eq!(r_bypass["sdk_verified"], json!(true));

        // Re-warm cache before attack 1.
        let _ = headless_info(&skp, None, false, true, false).unwrap();
        assert_eq!(
            headless_info(&skp, None, false, true, false).unwrap()["cache_hit"],
            json!(true)
        );

        // 2. Attack A: Rename-replace (different inode) with EXACT SAME byte size & mtime.
        let tmp_bad = td.path().join("bad_replace.skp");
        fs::write(&tmp_bad, &corrupt_2020).unwrap();
        fs::rename(&tmp_bad, &skp).unwrap();
        set_exact_atime_mtime(&skp, &orig_times);
        let rep_id = FileIdentity::from_path(&skp).unwrap();
        assert_eq!(rep_id.size, orig_id.size);
        assert_eq!(rep_id.mtime_ns, orig_id.mtime_ns);
        assert_ne!(rep_id.ino, orig_id.ino);

        let r_bad_rep = headless_info(&skp, None, false, true, false).unwrap();
        assert_eq!(r_bad_rep["ok"], json!(false), "{r_bad_rep}");
        assert_eq!(r_bad_rep["cache_hit"], json!(false), "{r_bad_rep}");
        assert_eq!(r_bad_rep["sdk_verified"], json!(false), "{r_bad_rep}");
        assert_eq!(
            r_bad_rep["audit"]["container"]["sdk_verified"],
            json!(false),
            "{r_bad_rep}"
        );
        assert_eq!(r_bad_rep["audit"]["ok"], json!(false), "{r_bad_rep}");
        assert_ne!(
            r_bad_rep["audit"]["sha256"].as_str().unwrap(),
            valid_sha.as_str()
        );
        assert!(
            r_bad_rep.get("statistics").is_none(),
            "old model statistics must NEVER be returned: {r_bad_rep}"
        );
        // Stale cache entry must have been evicted so subsequent scenes call also fails.
        assert!(headless_scenes(&skp, None, true, false, 200).is_err());

        // 3. Attack B: In-place overwrite (SAME inode) with EXACT SAME byte size & mtime.
        fs::write(&skp, &valid_bytes).unwrap();
        let _ = headless_info(&skp, None, false, true, false).unwrap();
        assert_eq!(
            headless_info(&skp, None, false, true, false).unwrap()["cache_hit"],
            json!(true)
        );
        let valid_times = capture_file_times(&skp);
        let valid_id = FileIdentity::from_path(&skp).unwrap();
        thread::sleep(Duration::from_millis(20));
        {
            let mut f = OpenOptions::new().write(true).open(&skp).unwrap();
            f.seek(SeekFrom::Start(0)).unwrap();
            f.write_all(&corrupt_2020).unwrap();
            f.sync_all().unwrap();
        }
        set_exact_atime_mtime(&skp, &valid_times);
        let inp_id = FileIdentity::from_path(&skp).unwrap();
        assert_eq!(inp_id.ino, valid_id.ino);
        assert_eq!(inp_id.size, valid_id.size);
        assert_eq!(inp_id.mtime_ns, valid_id.mtime_ns);

        let r_bad_inp = headless_info(&skp, None, false, true, false).unwrap();
        assert_eq!(r_bad_inp["ok"], json!(false), "{r_bad_inp}");
        assert_eq!(r_bad_inp["cache_hit"], json!(false), "{r_bad_inp}");
        assert_eq!(r_bad_inp["sdk_verified"], json!(false), "{r_bad_inp}");
        assert_eq!(
            r_bad_inp["audit"]["container"]["sdk_verified"],
            json!(false),
            "{r_bad_inp}"
        );
        assert!(
            r_bad_inp.get("statistics").is_none(),
            "old model statistics must NEVER be returned on in-place overwrite: {r_bad_inp}"
        );
        assert!(headless_scenes(&skp, None, true, false, 200).is_err());

        // 4. Non-hashing cache warmup via headless_scenes MUST NOT satisfy headless_info without reopening.
        fs::write(&skp, &valid_bytes).unwrap();
        api.invalidate_model_cache();
        let sc = headless_scenes(&skp, None, true, false, 200).unwrap();
        assert_eq!(sc["cache_hit"], json!(false));
        let info_after_scenes = headless_info(&skp, None, false, true, false).unwrap();
        assert_eq!(info_after_scenes["ok"], json!(true));
        assert_eq!(info_after_scenes["sdk_verified"], json!(true));
        assert_eq!(
            info_after_scenes["cache_hit"],
            json!(false),
            "entry warmed without sha256 must force verified reopen"
        );
        let info_cached = headless_info(&skp, None, false, true, false).unwrap();
        assert_eq!(info_cached["cache_hit"], json!(true));
        assert_eq!(info_cached["sdk_verified"], json!(true));
    }

    #[test]
    fn test_r23_export_stem_rejects_control_chars_and_tools_gate_run_ruby() {
        for bad in ["bad\nname", "bad\rname", "bad\tname", "bad\x07name"] {
            assert!(
                validate_export_stem(bad).is_err(),
                "must reject control char stem {bad:?}"
            );
        }
        assert!(validate_export_stem("good_model-01").is_ok());

        let stock_no_ruby = vec![
            json!({ "name": "ping", "description": "ping", "inputSchema": { "type": "object", "properties": {} } }),
            json!({ "name": "save_model", "description": "save", "inputSchema": { "type": "object", "properties": { "path": { "type": "string" } } } }),
            json!({ "name": "screenshot", "description": "shot", "inputSchema": { "type": "object", "properties": {} } }),
            json!({ "name": "export_for_render", "description": "export", "inputSchema": { "type": "object", "properties": { "blender_script": { "type": "boolean", "default": true } } } }),
        ];
        let out = decorate_stock_tools(stock_no_ruby);
        let save = out.iter().find(|t| t["name"] == "save_model").unwrap();
        assert!(save["inputSchema"]["properties"].get("version").is_none());
        let shot = out.iter().find(|t| t["name"] == "screenshot").unwrap();
        assert!(shot["inputSchema"]["properties"].get("format").is_none());
        assert!(shot["inputSchema"]["properties"].get("quality").is_none());
        let efr = out
            .iter()
            .find(|t| t["name"] == "export_for_render")
            .unwrap();
        assert!(efr["inputSchema"]["properties"].get("export_sun").is_none());
        assert!(efr["inputSchema"]["properties"]
            .get("doublesided_faces")
            .is_none());
    }
}
