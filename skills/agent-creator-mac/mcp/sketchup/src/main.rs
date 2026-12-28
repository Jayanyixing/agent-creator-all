//! `sketchup-mcp-rs` — Native macOS Rust SketchUp Headless + Desktop Dual-Engine MCP Server & CLI.

mod ffi;
mod headless;
mod mcp;
mod ruby_ops;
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
        "sketchup-mcp-rs {SERVER_VERSION} — Rust SketchUp Headless (SketchUpAPI.framework) + Desktop Dual-Engine MCP\n\
\n\
USAGE:\n\
  sketchup-mcp-rs [--mcp] [--upstream <index.mjs>]     Run unified MCP stdio server (default)\n\
  sketchup-mcp-rs audit <file.skp> [--expected-version V] [--min-bytes N] [--require-thumbnail] [--verify-sdk] [--extract-thumbnail PATH [--overwrite]]\n\
  sketchup-mcp-rs info <file.skp> [--expected-version V] [--require-thumbnail] [--no-verify-sdk]\n\
  sketchup-mcp-rs extract-thumbnail <file.skp> <out.png> [--overwrite]\n\
  sketchup-mcp-rs scenes <file.skp> [--filter REGEX] [--include-hidden-tags]\n\
  sketchup-mcp-rs tags <file.skp> [--filter REGEX] [--include-definitions]\n\
  sketchup-mcp-rs hierarchy <file.skp> [--max-depth N] [--max-nodes N]\n\
  sketchup-mcp-rs find <file.skp> [--name R] [--tag R] [--definition R] [--type T] [--limit N]\n\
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
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--expected-version" => {
                        expected = Some(next_arg(args, &mut i, "--expected-version")?)
                    }
                    "--require-thumbnail" => req_thumb = true,
                    "--verify-sdk" => verify_sdk = true,
                    "--no-verify-sdk" => verify_sdk = false,
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            let r = headless_info(&skp, expected.as_deref(), req_thumb, verify_sdk)?;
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
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--name" => name = Some(next_arg(args, &mut i, "--name")?),
                    "--tag" => tag = Some(next_arg(args, &mut i, "--tag")?),
                    "--definition" => defn = Some(next_arg(args, &mut i, "--definition")?),
                    "--type" => etype = Some(next_arg(args, &mut i, "--type")?),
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
    use crate::ffi::{parse_model_version, SUPlane3D, SUPoint3D, SUTransformation};
    use crate::headless::{
        audit_skp_container, parse_skp_header, paths_refer_to_same_file, plane_intersects_box_mm,
        publish_staged_files_with_hook, validate_export_stem, validate_jpeg_bytes,
        validate_png_bytes,
    };
    use crate::mcp::SERVER_VERSION;
    use crate::tools::{decorate_stock_tools, HEADLESS_TOOL_NAMES};
    use crate::version::check_expected_version;
    use serde_json::json;
    use std::fs;
    use std::io::{Cursor, Write};
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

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
        let err = publish_staged_files_with_hook(&pairs, &dest, None, true, |idx| {
            if idx == 2 {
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
        symlink(&orig, &sym).unwrap();
        fs::hard_link(&orig, &hard).unwrap();
        assert!(paths_refer_to_same_file(&orig, &orig));
        assert!(paths_refer_to_same_file(&orig, &sym));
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
}
