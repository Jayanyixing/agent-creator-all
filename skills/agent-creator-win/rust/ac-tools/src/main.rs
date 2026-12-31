mod delivery_version;
mod dxf_qa;
mod dxf_to_dwg;
mod img_compare;
mod pdf_overlay;
mod protected_io;
mod psd_audit;

use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const GIT_SHA: &str = env!("AC_TOOLS_GIT_SHA");

fn print_usage() {
    println!(
        "ac-tools {VERSION} ({GIT_SHA})\n\
         \n\
         Usage:\n\
           ac-tools <subcommand> [options]\n\
         \n\
         Subcommands:\n\
           psd-audit         Audit an exhibition-board PSD/PSB without loading pixel data\n\
           delivery-version  Record and verify SHA-256 delivery review receipts\n\
           dxf-to-dwg        Convert DXF to DWG headlessly via AutoCAD AcCoreConsole\n\
           pdf-overlay       Register two PDF pages and report geometry and stroke differences\n\
           img-compare       Compare explicit masks, silhouettes and reference images\n\
           dxf-qa            Run read-only geometry/text/dimension checks and diffs on DXF\n\
         \n\
         Options:\n\
           -V, --version     Print version and git SHA\n\
           -h, --help        Print this help message"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: ac-tools <psd-audit|delivery-version|dxf-to-dwg|dxf-qa|pdf-overlay|img-compare> [args...]");
        return ExitCode::from(2);
    }

    let code = match args[0].as_str() {
        "-V" | "--version" => {
            println!("ac-tools {VERSION} ({GIT_SHA})");
            0
        }
        "-h" | "--help" => {
            print_usage();
            0
        }
        "psd-audit" => psd_audit::run(&args[1..]),
        "delivery-version" => delivery_version::run(&args[1..]),
        "dxf-to-dwg" => dxf_to_dwg::run(&args[1..]),
        "pdf-overlay" => pdf_overlay::run(&args[1..]),
        "img-compare" => img_compare::run(&args[1..]),
        "dxf-qa" => dxf_qa::run(&args[1..]),
        other => {
            eprintln!("ac-tools: unknown subcommand '{other}' (expected psd-audit, delivery-version, dxf-to-dwg, dxf-qa, pdf-overlay, or img-compare)");
            2
        }
    };

    ExitCode::from(code)
}
