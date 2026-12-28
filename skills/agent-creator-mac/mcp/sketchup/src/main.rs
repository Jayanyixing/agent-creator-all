//! `sketchup-mcp-rs` — Native macOS Rust SketchUp Headless + Desktop Dual-Engine MCP Server & CLI.

mod ffi;
mod headless;
mod mcp;
mod ruby_ops;
mod tools;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::ffi::SketchUpApi;
use crate::headless::{
    audit_skp_container, headless_export_obj, headless_extract_thumbnail, headless_find,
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
  sketchup-mcp-rs audit <file.skp> [--expected-version V] [--min-bytes N] [--require-thumbnail] [--extract-thumbnail PATH [--overwrite]]\n\
  sketchup-mcp-rs info <file.skp> [--expected-version V] [--require-thumbnail]\n\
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
            let mut r = audit_skp_container(&skp, expected.as_deref(), min_bytes, req_thumb)?;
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
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--expected-version" => {
                        expected = Some(next_arg(args, &mut i, "--expected-version")?)
                    }
                    "--require-thumbnail" => req_thumb = true,
                    other => return Err(format!("Unknown flag: {other}")),
                }
                i += 1;
            }
            let r = headless_info(&skp, expected.as_deref(), req_thumb)?;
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
        validate_export_stem,
    };
    use crate::tools::{decorate_stock_tools, HEADLESS_TOOL_NAMES};
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    #[test]
    fn test_version_enum_mapping() {
        assert_eq!(parse_model_version("8").unwrap(), 5);
        assert_eq!(parse_model_version("2018").unwrap(), 11);
        assert_eq!(parse_model_version("2020").unwrap(), 13);
        assert_eq!(parse_model_version("2021").unwrap(), 14);
        assert_eq!(parse_model_version("current").unwrap(), 14);
        assert!(parse_model_version("9999").is_err());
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
