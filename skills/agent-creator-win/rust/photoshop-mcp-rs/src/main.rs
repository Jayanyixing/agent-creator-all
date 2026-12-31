//! `photoshop-mcp-rs` — Native Rust Photoshop MCP proxy with visual feedback engine & offline PSD audit.

#[allow(unused_imports)]
#[path = "../../win_fs.rs"]
pub(crate) mod win_fs;

mod camera;
mod config;
mod extendscript;
mod mcp;
mod tools;
mod upstream;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::config::{McpConfig, FULL_VERSION, GIT_SHA};
use crate::mcp::run_mcp_stdio;

fn print_help() {
    eprintln!(
        "photoshop-mcp-rs {FULL_VERSION} (git {GIT_SHA}) — Native Rust Photoshop MCP Server\n\
\n\
USAGE:\n\
  photoshop-mcp-rs [--mcp] [--upstream <script>]     Run JSON-RPC 2.0 MCP stdio server (default)\n\
  photoshop-mcp-rs --version | -V                    Print version with embedded git SHA\n\
  photoshop-mcp-rs --help | -h                       Show this help\n\
\n\
ENVIRONMENT:\n\
  PSMCP_VISUAL=0               Disable visual feedback & run pure single-handshake passthrough\n\
  PHOTOSHOP_MCP_UPSTREAM=PATH  Override upstream entry script (.js/.mjs, .py, or executable)\n\
  PHOTOSHOP_MCP_NODE=PATH      Override Node.js binary used to launch .js/.mjs upstream\n\
  PHOTOSHOP_MCP_PYTHON=PATH    Override Python binary used to launch .py upstream\n\
  PHOTOSHOP_MCP_TIMEOUT=SECS   Upstream request timeout in seconds (default: 120)\n\
  AC_TOOLS_BIN=PATH            Override ac-tools binary for offline photoshop_audit_psd"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();

    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!("photoshop-mcp-rs {FULL_VERSION}");
        return ExitCode::SUCCESS;
    }
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        print_help();
        return ExitCode::SUCCESS;
    }

    let mut upstream: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--mcp" => {}
            "--upstream" => {
                i += 1;
                let Some(p) = args.get(i) else {
                    eprintln!("photoshop-mcp-rs error: missing value for --upstream");
                    return ExitCode::from(2);
                };
                upstream = Some(PathBuf::from(p));
            }
            other if !other.starts_with('-') && upstream.is_none() => {
                upstream = Some(PathBuf::from(other));
            }
            other => {
                eprintln!("photoshop-mcp-rs error: unknown argument '{other}'");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let cfg = McpConfig::resolve(upstream);
    match run_mcp_stdio(cfg) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("photoshop-mcp-rs error: {e}");
            ExitCode::from(1)
        }
    }
}
