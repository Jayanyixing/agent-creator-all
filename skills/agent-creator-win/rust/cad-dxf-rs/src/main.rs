use std::env;
use std::process::ExitCode;

use cad_dxf_rs::accore::autocad_status;
use cad_dxf_rs::dxf::summary::summary;
use cad_dxf_rs::mcp::run_mcp_stdio;
use cad_dxf_rs::render::{preview, PreviewOptions};
use cad_dxf_rs::{GIT_SHA, PKG_VERSION};

fn print_help() {
    println!(
        "cad-dxf-rs {PKG_VERSION} ({GIT_SHA})\n\
         Native Rust AutoCAD & DXF 3-engine MCP server & CLI\n\n\
         USAGE:\n\
         \tcad-dxf-rs                     Run MCP JSON-RPC stdio server (default)\n\
         \tcad-dxf-rs serve               Run MCP JSON-RPC stdio server\n\
         \tcad-dxf-rs --version           Print version with embedded git SHA\n\
         \tcad-dxf-rs status              Inspect headless AcCoreConsole + live Desktop status\n\
         \tcad-dxf-rs summary <dxf> [--no-layouts] [--no-layers-detail] [--audit] [--no-extents]\n\
         \tcad-dxf-rs preview <dxf> [out.png|out.svg] [--mono] [--layout <name>] [--dpi <n>] [--width-in <f>] [--height-in <f>] [--stroke-px <f>]"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();

    if args.is_empty() || args[0] == "serve" {
        return match run_mcp_stdio() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("cad-dxf-rs error: {e}");
                ExitCode::FAILURE
            }
        };
    }

    match args[0].as_str() {
        "--version" | "-V" | "version" => {
            println!("cad-dxf-rs {PKG_VERSION} ({GIT_SHA})");
            ExitCode::SUCCESS
        }
        "--help" | "-h" | "help" => {
            print_help();
            ExitCode::SUCCESS
        }
        "status" => {
            let st = autocad_status();
            println!(
                "{}",
                serde_json::to_string_pretty(&st).unwrap_or_else(|_| "{}".to_string())
            );
            ExitCode::SUCCESS
        }
        "summary" => {
            if args.len() < 2 {
                eprintln!("usage: cad-dxf-rs summary <dxf> [--no-layouts] [--no-layers-detail] [--audit] [--no-extents]");
                return ExitCode::from(2);
            }
            let path = &args[1];
            let mut include_layouts = true;
            let mut include_layers_detail = true;
            let mut include_audit = false;
            let mut compute_extents = true;
            for flag in &args[2..] {
                match flag.as_str() {
                    "--no-layouts" => include_layouts = false,
                    "--no-layers-detail" => include_layers_detail = false,
                    "--audit" => include_audit = true,
                    "--no-extents" => compute_extents = false,
                    other => {
                        eprintln!("unknown summary flag: {other}");
                        return ExitCode::from(2);
                    }
                }
            }
            let res = summary(
                path,
                include_layouts,
                include_layers_detail,
                include_audit,
                compute_extents,
            );
            println!(
                "{}",
                serde_json::to_string_pretty(&res).unwrap_or_else(|_| "{}".to_string())
            );
            if res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        "preview" => {
            let mut positional: Vec<String> = Vec::new();
            let mut opts = PreviewOptions::default();
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--mono" => {
                        opts.mono = true;
                        i += 1;
                    }
                    "--layout" => {
                        let Some(val) = args.get(i + 1) else {
                            eprintln!("--layout requires a value");
                            return ExitCode::from(2);
                        };
                        opts.layout = val.clone();
                        i += 2;
                    }
                    "--dpi" => {
                        let Some(val) = args.get(i + 1).and_then(|s| s.parse::<u32>().ok()) else {
                            eprintln!("--dpi requires an integer");
                            return ExitCode::from(2);
                        };
                        opts.dpi = val;
                        i += 2;
                    }
                    "--width-in" => {
                        let Some(val) = args.get(i + 1).and_then(|s| s.parse::<f64>().ok()) else {
                            eprintln!("--width-in requires a number");
                            return ExitCode::from(2);
                        };
                        opts.width_in = val;
                        i += 2;
                    }
                    "--height-in" => {
                        let Some(val) = args.get(i + 1).and_then(|s| s.parse::<f64>().ok()) else {
                            eprintln!("--height-in requires a number");
                            return ExitCode::from(2);
                        };
                        opts.height_in = val;
                        i += 2;
                    }
                    "--stroke-px" => {
                        let Some(val) = args.get(i + 1).and_then(|s| s.parse::<f64>().ok()) else {
                            eprintln!("--stroke-px requires a number");
                            return ExitCode::from(2);
                        };
                        opts.stroke_px = val;
                        i += 2;
                    }
                    other if other.starts_with("--") => {
                        eprintln!("unknown preview flag: {other}");
                        return ExitCode::from(2);
                    }
                    pos => {
                        positional.push(pos.to_string());
                        i += 1;
                    }
                }
            }
            if positional.is_empty() {
                eprintln!("usage: cad-dxf-rs preview <dxf> [out.png|out.svg] [--mono] [--layout <name>] [--dpi <n>]");
                return ExitCode::from(2);
            }
            let dxf_path = &positional[0];
            let out_path = positional.get(1).map(|s| s.as_str()).unwrap_or("");
            let res = preview(dxf_path, out_path, &opts);
            println!(
                "{}",
                serde_json::to_string_pretty(&res).unwrap_or_else(|_| "{}".to_string())
            );
            if res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        other => {
            eprintln!("Unknown subcommand: {other}");
            print_help();
            ExitCode::from(2)
        }
    }
}
