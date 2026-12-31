use std::fs;
use std::io::{BufRead, BufReader, Write};
#[cfg(windows)]
use std::net::TcpListener;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;

use serde_json::{json, Value};
use tempfile::TempDir;

use cad_dxf_rs::accore::{
    autocad_accoreconsole_switches, autocad_convert, autocad_run_lisp, autocad_status,
    RunLispOptions,
};
use cad_dxf_rs::dxf::summary::{cache_stats, summary};
use cad_dxf_rs::live;
use cad_dxf_rs::render::{preview, PreviewOptions};
use cad_dxf_rs::GIT_SHA;

/// Serialize tests that mutate process-wide environment variables (`CAD_ACCORECONSOLE`, `AUTOCAD_MCP_SOCKET`).
fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Build a rich synthetic ASCII DXF exercising all supported entity types, blocks, XREFs,
/// PaperSpace layouts, viewports, bulges, splines, hatches, dimensions, CJK text, and proxy entities.
fn rich_test_dxf() -> String {
    concat!(
        "  0\nSECTION\n  2\nHEADER\n",
        "  9\n$ACADVER\n  1\nAC1024\n",
        "  9\n$INSUNITS\n 70\n4\n",
        "  0\nENDSEC\n",
        // TABLES
        "  0\nSECTION\n  2\nTABLES\n",
        "  0\nTABLE\n  2\nLAYER\n 70\n5\n",
        "  0\nLAYER\n  5\n10\n  2\n0\n 70\n0\n 62\n7\n  6\nContinuous\n370\n-3\n290\n1\n",
        "  0\nLAYER\n  5\n11\n  2\nWALLS\n 70\n0\n 62\n1\n  6\nContinuous\n370\n35\n290\n1\n",
        "  0\nLAYER\n  5\n12\n  2\nOFF_LAYER\n 70\n0\n 62\n-3\n  6\nDASHED\n370\n18\n290\n1\n",
        "  0\nLAYER\n  5\n13\n  2\nFROZEN_LAYER\n 70\n1\n 62\n5\n  6\nContinuous\n370\n25\n290\n1\n",
        "  0\nLAYER\n  5\n14\n  2\nLOCKED_NOPLOT\n 70\n4\n 62\n2\n  6\nCENTER\n370\n13\n290\n0\n",
        "  0\nENDTAB\n",
        "  0\nTABLE\n  2\nBLOCK_RECORD\n 70\n3\n",
        "  0\nBLOCK_RECORD\n  5\n17\n  2\n*Model_Space\n340\n1A\n",
        "  0\nBLOCK_RECORD\n  5\n1B\n  2\n*Paper_Space\n340\n1E\n",
        "  0\nBLOCK_RECORD\n  5\n8A\n  2\n*Paper_Space0\n340\n8D\n",
        "  0\nENDTAB\n",
        "  0\nENDSEC\n",
        // BLOCKS
        "  0\nSECTION\n  2\nBLOCKS\n",
        // Normal block CHAIR
        "  0\nBLOCK\n  5\n20\n  2\nCHAIR\n 70\n0\n 10\n0.0\n 20\n0.0\n 30\n0.0\n",
        "  0\nLWPOLYLINE\n  5\n21\n  8\n0\n 62\n0\n 90\n4\n 70\n1\n",
        " 10\n-10.0\n 20\n-10.0\n 10\n10.0\n 20\n-10.0\n 10\n10.0\n 20\n10.0\n 10\n-10.0\n 20\n10.0\n",
        "  0\nCIRCLE\n  5\n22\n  8\n0\n 62\n0\n 10\n0.0\n 20\n0.0\n 30\n0.0\n 40\n5.0\n",
        "  0\nENDBLK\n  5\n23\n",
        // XREF overlay block GRID_XREF (flags 4|8 = 12)
        "  0\nBLOCK\n  5\n24\n  2\nGRID_XREF\n 70\n12\n  1\n./grid.dwg\n 10\n0.0\n 20\n0.0\n 30\n0.0\n",
        "  0\nENDBLK\n  5\n25\n",
        // Anonymous dimension block *D1
        "  0\nBLOCK\n  5\n26\n  2\n*D1\n 70\n1\n 10\n0.0\n 20\n0.0\n 30\n0.0\n",
        "  0\nLINE\n  5\n27\n  8\n0\n 10\n0.0\n 20\n-20.0\n 30\n0.0\n 11\n200.0\n 21\n-20.0\n 31\n0.0\n",
        "  0\nTEXT\n  5\n28\n  8\n0\n 10\n100.0\n 20\n-15.0\n 30\n0.0\n 40\n8.0\n  1\n200\n 72\n1\n 11\n100.0\n 21\n-15.0\n 31\n0.0\n",
        "  0\nENDBLK\n  5\n29\n",
        // PaperSpace block *Paper_Space0 for A1-PLAN
        "  0\nBLOCK\n  5\n8B\n330\n8A\n  2\n*Paper_Space0\n 70\n0\n 10\n0.0\n 20\n0.0\n 30\n0.0\n",
        "  0\nLWPOLYLINE\n  5\n8E\n330\n8A\n 67\n1\n  8\nWALLS\n 90\n4\n 70\n1\n",
        " 10\n0.0\n 20\n0.0\n 10\n841.0\n 20\n0.0\n 10\n841.0\n 20\n594.0\n 10\n0.0\n 20\n594.0\n",
        "  0\nTEXT\n  5\n8F\n330\n8A\n 67\n1\n  8\n0\n 10\n100.0\n 20\n100.0\n 30\n0.0\n 40\n24.0\n  1\nA1-PLAN TITLE\n",
        "  0\nENDBLK\n  5\n8C\n",
        "  0\nENDSEC\n",
        // ENTITIES
        "  0\nSECTION\n  2\nENTITIES\n",
        // 1. LINE on WALLS
        "  0\nLINE\n  5\n100\n330\n17\n  8\nWALLS\n 10\n0.0\n 20\n0.0\n 30\n0.0\n 11\n200.0\n 21\n0.0\n 31\n0.0\n",
        // 2. Closed LWPOLYLINE with bulge semicircle
        "  0\nLWPOLYLINE\n  5\n101\n330\n17\n  8\nWALLS\n 90\n4\n 70\n1\n",
        " 10\n0.0\n 20\n0.0\n 10\n200.0\n 20\n0.0\n 42\n0.5\n 10\n200.0\n 20\n120.0\n 10\n0.0\n 20\n120.0\n",
        // 3. Classic POLYLINE + VERTEX + SEQEND (must count as 1 POLYLINE)
        "  0\nPOLYLINE\n  5\n102\n330\n17\n  8\n0\n 66\n1\n 70\n0\n",
        "  0\nVERTEX\n  5\n102A\n  8\n0\n 10\n10.0\n 20\n10.0\n 30\n0.0\n",
        "  0\nVERTEX\n  5\n102B\n  8\n0\n 10\n40.0\n 20\n40.0\n 30\n0.0\n",
        "  0\nSEQEND\n  5\n102C\n",
        // 4. CIRCLE
        "  0\nCIRCLE\n  5\n103\n330\n17\n  8\n0\n 62\n4\n 10\n100.0\n 20\n60.0\n 30\n0.0\n 40\n25.0\n",
        // 5. ARC
        "  0\nARC\n  5\n104\n330\n17\n  8\n0\n 62\n2\n 10\n50.0\n 20\n60.0\n 30\n0.0\n 40\n20.0\n 50\n0.0\n 51\n180.0\n",
        // 6. ELLIPSE
        "  0\nELLIPSE\n  5\n105\n330\n17\n  8\n0\n 62\n6\n 10\n150.0\n 20\n60.0\n 30\n0.0\n 11\n20.0\n 21\n0.0\n 31\n0.0\n 40\n0.5\n 41\n0.0\n 42\n6.28318530718\n",
        // 7. SPLINE (cubic)
        "  0\nSPLINE\n  5\n106\n330\n17\n  8\n0\n 70\n8\n 71\n3\n",
        " 40\n0.0\n 40\n0.0\n 40\n0.0\n 40\n0.0\n 40\n1.0\n 40\n1.0\n 40\n1.0\n 40\n1.0\n",
        " 10\n10.0\n 20\n80.0\n 30\n0.0\n 10\n50.0\n 20\n110.0\n 30\n0.0\n 10\n100.0\n 20\n80.0\n 30\n0.0\n 10\n140.0\n 20\n110.0\n 30\n0.0\n",
        // 8. SOLID
        "  0\nSOLID\n  5\n107\n330\n17\n  8\nWALLS\n 10\n5.0\n 20\n5.0\n 11\n25.0\n 21\n5.0\n 12\n5.0\n 22\n20.0\n 13\n25.0\n 23\n20.0\n",
        // 9. HATCH (solid polyline boundary)
        "  0\nHATCH\n  5\n108\n330\n17\n  8\n0\n 62\n3\n  2\nSOLID\n 70\n1\n 91\n1\n 92\n2\n 72\n0\n 73\n1\n 93\n4\n",
        " 10\n160.0\n 20\n10.0\n 10\n190.0\n 20\n10.0\n 10\n190.0\n 20\n35.0\n 10\n160.0\n 20\n35.0\n 97\n0\n",
        // 10. INSERT of CHAIR with scale, rotation, and 2x1 grid
        "  0\nINSERT\n  5\n109\n330\n17\n  8\nWALLS\n  2\nCHAIR\n 10\n80.0\n 20\n30.0\n 30\n0.0\n 41\n1.2\n 42\n1.2\n 50\n30.0\n 70\n2\n 44\n30.0\n",
        // 11. DIMENSION referencing *D1
        "  0\nDIMENSION\n  5\n10A\n330\n17\n  8\n0\n  2\n*D1\n 10\n200.0\n 20\n-20.0\n 11\n100.0\n 21\n-15.0\n 13\n0.0\n 23\n0.0\n 14\n200.0\n 24\n0.0\n",
        // 12. POINT
        "  0\nPOINT\n  5\n10B\n330\n17\n  8\n0\n 10\n100.0\n 20\n100.0\n 30\n0.0\n",
        // 13. TEXT (CJK + %%c)
        "  0\nTEXT\n  5\n10C\n330\n17\n  8\n0\n 10\n60.0\n 20\n90.0\n 30\n0.0\n 40\n12.0\n  1\n一层大厅 %%c1200\n",
        // 14. MTEXT
        "  0\nMTEXT\n  5\n10D\n330\n17\n  8\n0\n 10\n120.0\n 20\n95.0\n 30\n0.0\n 40\n10.0\n 71\n1\n  1\n{\\fSimSun;平面图\\P1:100}\n",
        // 15. ACAD_PROXY_ENTITY
        "  0\nACAD_PROXY_ENTITY\n  5\n10E\n330\n17\n  8\n0\n",
        // 16. Hidden entity on OFF_LAYER (should be counted in summary, skipped in preview)
        "  0\nLINE\n  5\n10F\n330\n17\n  8\nOFF_LAYER\n 10\n0.0\n 20\n0.0\n 11\n50.0\n 21\n50.0\n",
        // PaperSpace Layout1 entities (67=1, 2 viewports -> viewport_count = 1)
        "  0\nVIEWPORT\n  5\n200\n330\n1B\n 67\n1\n  8\n0\n 69\n1\n 10\n210.0\n 20\n148.5\n 40\n420.0\n 41\n297.0\n",
        "  0\nVIEWPORT\n  5\n201\n330\n1B\n 67\n1\n  8\n0\n 69\n2\n 10\n210.0\n 20\n148.5\n 40\n300.0\n 41\n200.0\n",
        "  0\nTEXT\n  5\n202\n330\n1B\n 67\n1\n  8\n0\n 10\n20.0\n 20\n20.0\n 40\n8.0\n  1\nLAYOUT1 NOTE\n",
        "  0\nENDSEC\n",
        // OBJECTS
        "  0\nSECTION\n  2\nOBJECTS\n",
        "  0\nLAYOUT\n  5\n1A\n100\nAcDbPlotSettings\n  1\n\n 44\n420.0\n 45\n297.0\n100\nAcDbLayout\n  1\nModel\n 71\n0\n330\n17\n",
        "  0\nLAYOUT\n  5\n1E\n100\nAcDbPlotSettings\n  1\n\n 44\n420.0\n 45\n297.0\n100\nAcDbLayout\n  1\nLayout1\n 71\n1\n330\n1B\n",
        "  0\nLAYOUT\n  5\n8D\n100\nAcDbPlotSettings\n  1\n\n 44\n841.0\n 45\n594.0\n100\nAcDbLayout\n  1\nA1-PLAN\n 71\n2\n330\n8A\n",
        "  0\nENDSEC\n",
        "  0\nEOF\n",
    )
    .to_string()
}

fn decode_png_pixels(path: &Path) -> (u32, u32, Vec<u8>) {
    let fh = fs::File::open(path).expect("open png");
    let decoder = png::Decoder::new(fh);
    let mut reader = decoder.read_info().expect("decode png header");
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).expect("decode png frame");
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

#[test]
fn test_dxf_summary_rich_structure_and_cache() {
    let td = TempDir::new().unwrap();
    let dxf_path = td.path().join("rich_plan.dxf");
    fs::write(&dxf_path, rich_test_dxf()).unwrap();

    let (hits0, misses0) = cache_stats();
    let s1 = summary(dxf_path.to_str().unwrap(), true, true, true, true);
    let (hits1, misses1) = cache_stats();
    assert_eq!(s1["ok"], true, "{s1}");
    assert_eq!(s1["dxfversion"], "AC1024");
    assert_eq!(s1["units"], 4);
    assert_eq!(s1["units_name"], "Millimeters");
    assert_eq!(s1["total_entities"], 16);
    assert_eq!(s1["entity_counts"]["LINE"], 2);
    assert_eq!(s1["entity_counts"]["POLYLINE"], 1);
    assert!(s1["entity_counts"].get("VERTEX").is_none());
    assert!(s1["entity_counts"].get("SEQEND").is_none());
    assert_eq!(s1["blocks"], json!(["CHAIR"]));
    assert_eq!(
        s1["xrefs"],
        json!([{"name": "GRID_XREF", "path": "./grid.dwg", "is_overlay": true}])
    );
    assert_eq!(s1["proxy_entity_count"], 1);
    assert!(s1["proxy_warning"]
        .as_str()
        .unwrap()
        .contains("ACAD_PROXY_ENTITY"));

    // Verify layer details
    let ld = s1["layers_detail"].as_array().unwrap();
    let walls = ld.iter().find(|l| l["name"] == "WALLS").unwrap();
    assert_eq!(walls["color"], 1);
    assert_eq!(walls["lineweight_mm"], 0.35);
    assert_eq!(walls["on"], true);
    assert_eq!(walls["frozen"], false);
    assert_eq!(walls["locked"], false);
    assert_eq!(walls["plot"], true);

    let off = ld.iter().find(|l| l["name"] == "OFF_LAYER").unwrap();
    assert_eq!(off["color"], 3);
    assert_eq!(off["on"], false);

    let frozen = ld.iter().find(|l| l["name"] == "FROZEN_LAYER").unwrap();
    assert_eq!(frozen["frozen"], true);

    let locked = ld.iter().find(|l| l["name"] == "LOCKED_NOPLOT").unwrap();
    assert_eq!(locked["locked"], true);
    assert_eq!(locked["plot"], false);

    // Verify PaperSpace layouts
    let layouts = s1["layouts"].as_array().unwrap();
    let l1 = layouts.iter().find(|l| l["name"] == "Layout1").unwrap();
    assert_eq!(l1["entity_count"], 3);
    assert_eq!(l1["viewport_count"], 1);
    assert_eq!(l1["paper_size"], json!([420.0, 297.0]));

    let a1 = layouts.iter().find(|l| l["name"] == "A1-PLAN").unwrap();
    assert_eq!(a1["entity_count"], 2);
    assert_eq!(a1["viewport_count"], 0);
    assert_eq!(a1["paper_size"], json!([841.0, 594.0]));

    // Verify extents min, max, size
    let ext = &s1["extents"];
    assert!(ext["min"].is_array());
    assert!(ext["max"].is_array());
    assert!(ext["size"].is_array());
    assert!(ext["max"][0].as_f64().unwrap() >= 200.0);
    assert!(ext["min"][1].as_f64().unwrap() <= -20.0);

    // Clean audit
    assert_eq!(s1["audit"]["has_errors"], false, "{:?}", s1["audit"]);
    assert_eq!(s1["audit"]["error_count"], 0);

    // Second summary call hits LRU cache!
    assert!(misses1 > misses0);
    let _s2 = summary(dxf_path.to_str().unwrap(), true, true, false, true);
    let (hits2, _) = cache_stats();
    assert!(hits2 > hits1, "expected cache hit on repeat summary");

    // Modify file -> cache invalidates automatically via (canonical_path, mtime_ns, size)
    let modified = rich_test_dxf().replace(
        "  0\nENDSEC\n  0\nSECTION\n  2\nOBJECTS\n",
        "  0\nLINE\n  5\n199\n330\n17\n  8\n0\n 10\n0.0\n 20\n0.0\n 11\n500.0\n 21\n0.0\n  0\nENDSEC\n  0\nSECTION\n  2\nOBJECTS\n",
    );
    fs::write(&dxf_path, modified).unwrap();
    let s3 = summary(dxf_path.to_str().unwrap(), true, false, false, true);
    assert_eq!(s3["total_entities"], 17);
    assert!(s3["extents"]["max"][0].as_f64().unwrap() >= 500.0);
    let _ = hits0;
}

#[test]
fn test_dxf_rejects_dwg_corrupt_and_audits_errors() {
    let td = TempDir::new().unwrap();
    let dwg = td.path().join("plan.dwg");
    fs::write(&dwg, b"AC1032\x00\x00dummy").unwrap();
    let res = summary(dwg.to_str().unwrap(), true, true, false, true);
    assert_eq!(res["ok"], false);
    assert!(res["error"].as_str().unwrap().contains("autocad_convert"));

    let bad = td.path().join("corrupt.dxf");
    fs::write(&bad, "not a dxf file at all!!!").unwrap();
    let res_bad = summary(bad.to_str().unwrap(), true, true, false, true);
    assert_eq!(res_bad["ok"], false);

    // DXF with duplicate handle, undefined layer, negative circle radius, missing block
    let buggy = td.path().join("buggy.dxf");
    fs::write(
        &buggy,
        concat!(
            "  0\nSECTION\n  2\nHEADER\n  9\n$ACADVER\n  1\nAC1024\n  0\nENDSEC\n",
            "  0\nSECTION\n  2\nENTITIES\n",
            "  0\nCIRCLE\n  5\nAA\n  8\nMISSING_LAYER\n 10\n0\n 20\n0\n 40\n-5.0\n",
            "  0\nINSERT\n  5\nAA\n  8\n0\n  2\nNO_SUCH_BLOCK\n 10\n0\n 20\n0\n",
            "  0\nENDSEC\n  0\nEOF\n",
        ),
    )
    .unwrap();
    let s = summary(buggy.to_str().unwrap(), false, false, true, true);
    assert_eq!(s["ok"], true);
    assert_eq!(s["audit"]["has_errors"], true);
    assert!(
        s["audit"]["error_count"].as_u64().unwrap() >= 4,
        "{:?}",
        s["audit"]
    );
}

#[test]
fn test_preview_png_svg_mono_paperspace_and_layer_visibility() {
    let td = TempDir::new().unwrap();
    let dxf_path = td.path().join("rich_plan.dxf");
    let orig_bytes = rich_test_dxf().into_bytes();
    fs::write(&dxf_path, &orig_bytes).unwrap();

    // 1. Color PNG ModelSpace
    let png_color = td.path().join("model_color.png");
    let r_color = preview(
        dxf_path.to_str().unwrap(),
        png_color.to_str().unwrap(),
        &PreviewOptions {
            dpi: 72,
            width_in: 8.0,
            height_in: 6.0,
            ..PreviewOptions::default()
        },
    );
    assert_eq!(r_color["ok"], true, "{r_color}");
    assert_eq!(r_color["format"], "png");
    assert_eq!(r_color["layout"], "Model");
    assert_eq!(r_color["mono"], false);
    let (w, h, pixels) = decode_png_pixels(&png_color);
    assert_eq!((w, h), (576, 432));
    let mut non_white = 0usize;
    let mut colored = 0usize;
    for chunk in pixels.as_chunks::<4>().0 {
        if chunk[0] < 250 || chunk[1] < 250 || chunk[2] < 250 {
            non_white += 1;
            if chunk[0] != chunk[1] || chunk[1] != chunk[2] {
                colored += 1;
            }
        }
    }
    assert!(non_white > 1000, "PNG looks blank: non_white={non_white}");
    assert!(
        colored > 100,
        "Color PNG should contain colored pixels: colored={colored}"
    );

    // 2. Monochrome PNG
    let png_mono = td.path().join("model_mono.png");
    let r_mono = preview(
        dxf_path.to_str().unwrap(),
        png_mono.to_str().unwrap(),
        &PreviewOptions {
            mono: true,
            dpi: 72,
            width_in: 8.0,
            height_in: 6.0,
            ..PreviewOptions::default()
        },
    );
    assert_eq!(r_mono["ok"], true, "{r_mono}");
    assert_eq!(r_mono["mono"], true);
    let (_, _, mono_px) = decode_png_pixels(&png_mono);
    let mut mono_non_white = 0usize;
    for chunk in mono_px.as_chunks::<4>().0 {
        assert_eq!(chunk[0], chunk[1], "mono pixel must be greyscale");
        assert_eq!(chunk[1], chunk[2], "mono pixel must be greyscale");
        if chunk[0] < 250 {
            mono_non_white += 1;
        }
    }
    assert!(mono_non_white > 1000);

    // 3. PaperSpace A1-PLAN PNG (case-insensitive lookup)
    let png_a1 = td.path().join("a1.png");
    let r_a1 = preview(
        dxf_path.to_str().unwrap(),
        png_a1.to_str().unwrap(),
        &PreviewOptions {
            layout: "a1-plan".to_string(),
            dpi: 72,
            width_in: 8.0,
            height_in: 6.0,
            ..PreviewOptions::default()
        },
    );
    assert_eq!(r_a1["ok"], true, "{r_a1}");
    assert_eq!(r_a1["layout"], "A1-PLAN");
    let (_, _, a1_px) = decode_png_pixels(&png_a1);
    assert!(a1_px
        .as_chunks::<4>()
        .0
        .iter()
        .any(|c| c[0] < 240 || c[1] < 240));

    // 4. SVG output with stroke_px scaling
    let svg_path = td.path().join("model.svg");
    let r_svg = preview(
        dxf_path.to_str().unwrap(),
        svg_path.to_str().unwrap(),
        &PreviewOptions {
            stroke_px: 1.8,
            ..PreviewOptions::default()
        },
    );
    assert_eq!(r_svg["ok"], true, "{r_svg}");
    assert_eq!(r_svg["format"], "svg");
    let svg_text = fs::read_to_string(&svg_path).unwrap();
    assert!(svg_text.contains("<svg"));
    assert!(svg_text.contains("viewBox="));
    assert!(svg_text.contains("stroke-width:"));
    assert!(svg_text.contains("一层大厅"));

    // 5. Default temp output path + source DXF untouched
    let r_default = preview(
        dxf_path.to_str().unwrap(),
        "",
        &PreviewOptions {
            dpi: 72,
            width_in: 4.0,
            height_in: 3.0,
            ..PreviewOptions::default()
        },
    );
    assert_eq!(r_default["ok"], true, "{r_default}");
    let def_p = PathBuf::from(r_default["path"].as_str().unwrap());
    assert!(def_p.is_file());
    let _ = fs::remove_file(&def_p);
    assert_eq!(fs::read(&dxf_path).unwrap(), orig_bytes);

    // 6. Invalid layout gives helpful error listing layouts
    let r_bad_lay = preview(
        dxf_path.to_str().unwrap(),
        td.path().join("bad.png").to_str().unwrap(),
        &PreviewOptions {
            layout: "NO_SUCH_LAYOUT".to_string(),
            ..PreviewOptions::default()
        },
    );
    assert_eq!(r_bad_lay["ok"], false);
    assert!(r_bad_lay["error"].as_str().unwrap().contains("A1-PLAN"));

    // 7. Off/frozen layer entities must be skipped completely
    let hidden_dxf = td.path().join("hidden_only.dxf");
    fs::write(
        &hidden_dxf,
        concat!(
            "  0\nSECTION\n  2\nTABLES\n  0\nTABLE\n  2\nLAYER\n",
            "  0\nLAYER\n  2\nOFF\n 70\n0\n 62\n-1\n  6\nContinuous\n",
            "  0\nLAYER\n  2\nFRZ\n 70\n1\n 62\n1\n  6\nContinuous\n",
            "  0\nENDTAB\n  0\nENDSEC\n",
            "  0\nSECTION\n  2\nENTITIES\n",
            "  0\nLINE\n  5\n1\n  8\nOFF\n 10\n0\n 20\n0\n 11\n100\n 21\n100\n",
            "  0\nLINE\n  5\n2\n  8\nFRZ\n 10\n0\n 20\n100\n 11\n100\n 21\n0\n",
            "  0\nENDSEC\n  0\nEOF\n",
        ),
    )
    .unwrap();
    let hidden_png = td.path().join("hidden.png");
    let r_hid = preview(
        hidden_dxf.to_str().unwrap(),
        hidden_png.to_str().unwrap(),
        &PreviewOptions {
            dpi: 72,
            width_in: 4.0,
            height_in: 3.0,
            ..PreviewOptions::default()
        },
    );
    assert_eq!(r_hid["ok"], true);
    let (_, _, hid_px) = decode_png_pixels(&hidden_png);
    assert!(
        hid_px
            .as_chunks::<4>()
            .0
            .iter()
            .all(|c| c[0] == 255 && c[1] == 255 && c[2] == 255),
        "Off/frozen layers must render as blank white paper"
    );
}

fn handle_mock_live_request(req: &Value) -> Value {
    let method = req["method"].as_str().unwrap_or("");
    match method {
        "ping" => json!({
            "ok": true,
            "pid": 4242,
            "doc_count": 1,
            "cmdactive": 0,
            "insunits": 4,
            "active_title": "Plan.dwg"
        }),
        "eval_fast" => {
            let code = req["code"].as_str().unwrap_or("");
            if code.contains("CTAB") && code.len() < 40 {
                json!({"ok": true, "result": "Model"})
            } else if code.contains("DWGNAME") && code.len() < 40 {
                json!({"ok": true, "result": "Plan.dwg"})
            } else {
                // _DOC_INFO_LISP mock 18-element array
                json!({
                    "ok": true,
                    "result": [
                        "/tmp/proj/",
                        "Plan.dwg",
                        "Model",
                        1,
                        2,
                        4,
                        [50.0, 50.0, 0.0],
                        120.0,
                        [0.0, 0.0, 0.0],
                        [100.0, 100.0, 0.0],
                        ["Model", "Layout1"],
                        [["0", 7, "Continuous", 0], ["WALL", 1, "Continuous", 0]],
                        [["LINE", 5], ["CIRCLE", 2]],
                        [["LINE", 5], ["CIRCLE", 2]],
                        7,
                        1,
                        ["CHAIR"],
                        [["GRID", "./grid.dwg", true]]
                    ]
                })
            }
        }
        "list_documents" => {
            json!({"ok": true, "documents": [{"title": "Plan.dwg", "active": true}]})
        }
        "get_selection" => {
            json!({"ok": true, "count": 1, "max_entities_seen": req["max_entities"]})
        }
        "run_lisp" => {
            let code = req["code"].as_str().unwrap_or("");
            if let Some(start) = code.find("_.DXFOUT\" \"") {
                let rest = &code[start + 11..];
                if let Some(end) = rest.find('"') {
                    let target = &rest[..end];
                    let _ = fs::write(target, rich_test_dxf());
                }
            }
            json!({
                "ok": true,
                "emitted": ["live-ok"],
                "undo_group_seen": req["undo_group"],
                "cancel_on_timeout_seen": req["cancel_on_timeout"]
            })
        }
        _ => json!({"ok": false, "error": "unexpected method"}),
    }
}

fn assert_mock_live_bridge_flow(td: &TempDir) {
    // 1. status (sends ping + eval_fast CTAB)
    let st = live::status(false);
    assert_eq!(st["ok"], true, "{st}");
    assert_eq!(st["connected"], true);
    assert_eq!(st["units_name"], "Millimeters");
    assert_eq!(st["ctab"], "Model");

    // 2. documents list
    let docs = live::documents("list", "", "", -1, "acadiso.dwt", 5.0);
    assert_eq!(docs["ok"], true);
    assert_eq!(docs["documents"][0]["title"], "Plan.dwg");

    // 3. doc_info
    let info = live::doc_info(5.0);
    assert_eq!(info["ok"], true, "{info}");
    assert_eq!(info["full_path"], "/tmp/proj/Plan.dwg");
    assert_eq!(info["units_name"], "Millimeters");
    assert_eq!(info["total_entities"], 7);
    assert_eq!(info["proxy_entity_count"], 1);
    assert!(info["proxy_warning"].is_string());
    assert_eq!(info["model_entity_counts"]["LINE"], 5);
    assert_eq!(info["xrefs"][0]["is_overlay"], true);

    // 4. get_selection (clamps max_entities to 2000)
    let sel = live::get_selection(9999, 5.0);
    assert_eq!(sel["ok"], true);
    assert_eq!(sel["max_entities_seen"], 2000);

    // 5. run_lisp
    let rl = live::run_lisp("(cad-emit \"live-ok\")", true, false, 5.0);
    assert_eq!(rl["ok"], true);
    assert_eq!(rl["undo_group_seen"], true);
    assert_eq!(rl["cancel_on_timeout_seen"], true);

    // 6. snapshot (dxf_preview -> calls eval_fast CTAB + run_lisp DXFOUT + native Rust PNG render!)
    let snap_out = td.path().join("live_snap.png");
    let snap = live::snapshot(
        snap_out.to_str().unwrap(),
        "dxf_preview",
        false,
        "",
        72,
        10.0,
    );
    assert_eq!(snap["ok"], true, "{snap}");
    assert_eq!(snap["mode"], "dxf_preview");
    assert_eq!(snap["format"], "png");
    let (_, _, px) = decode_png_pixels(&snap_out);
    assert!(px.as_chunks::<4>().0.iter().any(|c| c[0] < 240));
}

#[cfg(unix)]
#[test]
fn test_mock_unix_socket_live_bridge() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let td = TempDir::new().unwrap();
    let sock_path = td.path().join("mock_bridge.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();

    let server_handle = thread::spawn(move || {
        for _ in 0..10 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let req: Value = serde_json::from_str(line.trim()).unwrap();
            let resp = handle_mock_live_request(&req);
            let _ = writeln!(stream, "{resp}");
            let _ = stream.flush();
        }
    });

    std::env::set_var("AUTOCAD_MCP_SOCKET", &sock_path);
    assert_mock_live_bridge_flow(&td);
    std::env::remove_var("AUTOCAD_MCP_SOCKET");
    // Unblock remaining accept loop cleanly if any
    let _ = std::os::unix::net::UnixStream::connect(&sock_path);
    drop(server_handle);
}

#[cfg(windows)]
#[test]
fn test_mock_tcp_live_bridge() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let td = TempDir::new().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    let server_handle = thread::spawn(move || {
        for _ in 0..12 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let req: Value = serde_json::from_str(line.trim()).unwrap();
            let resp = handle_mock_live_request(&req);
            let _ = writeln!(stream, "{resp}");
            let _ = stream.flush();
        }
    });

    // Verify optional tcp:// prefix stripping
    std::env::set_var("AUTOCAD_MCP_SOCKET", format!("tcp://{addr}"));
    assert_eq!(live::socket_path(), addr.to_string());
    assert_mock_live_bridge_flow(&td);

    // Verify bare host:port form as well
    std::env::set_var("AUTOCAD_MCP_SOCKET", addr.to_string());
    let ping = live::status(false);
    assert_eq!(ping["ok"], true, "{ping}");

    std::env::remove_var("AUTOCAD_MCP_SOCKET");
    let _ = std::net::TcpStream::connect(addr);
    drop(server_handle);
}

#[cfg(unix)]
fn write_executable_script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

#[cfg(windows)]
fn write_windows_python_mock(dir: &Path, stem: &str, py_body: &str) -> PathBuf {
    let py_path = dir.join(format!("{stem}.py"));
    fs::write(&py_path, py_body).unwrap();
    let py_exe = cad_dxf_rs::worker::resolve_python().expect("Python interpreter for Windows mock");
    let cmd_path = dir.join(format!("{stem}.cmd"));
    let cmd_body = format!(
        "@echo off\r\n\"{}\" \"{}\" %*\r\n",
        py_exe.display(),
        py_path.display()
    );
    fs::write(&cmd_path, cmd_body).unwrap();
    cmd_path
}

#[cfg(windows)]
#[test]
fn test_mock_accoreconsole_convert_run_lisp_and_timeout_windows() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let td = TempDir::new().unwrap();

    let mock_bin = write_windows_python_mock(
        td.path(),
        "mock_accore",
        r#"import os, shutil, subprocess, sys, time
args = sys.argv[1:]
if args and args[0] == "/?":
    print("AcCoreConsole mock usage: /i <file> /s <script> [/readonly]")
    sys.exit(0)
in_file = ""
ro = False
i = 0
while i < len(args):
    if args[i] == "/i" and i + 1 < len(args):
        in_file = args[i + 1]
        i += 2
    elif args[i] == "/s" and i + 1 < len(args):
        i += 2
    elif args[i] == "/readonly":
        ro = True
        i += 1
    else:
        i += 1
if os.path.isfile("job.lsp"):
    body = open("job.lsp", "r", encoding="utf-8-sig", errors="replace").read()
    if "__TEST_HANG__" in body:
        subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
        time.sleep(30)
    if "setq cad-save T" in body:
        if 'strcase "DXF"' in body:
            shutil.copyfile(in_file, "out.dxf")
        else:
            open("out.dwg", "wb").write(b"AC1032mockdwgpayload")
print("__CAD_INSUNITS=4")
print("__CAD_TOTAL=12")
print("__CAD_MODEL=12")
print("__CAD_LAYOUT=Model")
print("__CAD_LAYOUT_COUNT=1")
if not ro:
    print("CADMCP|hello-from-mock")
    print("CADMCP|__DONE__")
"#,
    );

    std::env::set_var("CAD_ACCORECONSOLE", &mock_bin);

    // 1. status & switches
    let st = autocad_status();
    assert_eq!(st["headless"]["available"], true, "{st}");
    let sw = autocad_accoreconsole_switches();
    assert_eq!(sw["ok"], true, "{sw}");
    assert!(sw["help"]
        .as_str()
        .unwrap()
        .contains("AcCoreConsole mock usage"));

    // 2. Extension validation & readonly guard
    let bad_ext = autocad_run_lisp(
        "(cad-emit \"x\")",
        &RunLispOptions {
            output_dwg: td.path().join("wrong.dxf").to_string_lossy().into_owned(),
            dwg_version: "2018".to_string(),
            ..RunLispOptions::default()
        },
    );
    assert_eq!(bad_ext["ok"], false);
    assert!(bad_ext["error"]
        .as_str()
        .unwrap()
        .contains("requires a .dwg"));

    let bad_ro = autocad_run_lisp(
        "(cad-emit \"x\")",
        &RunLispOptions {
            output_dwg: td.path().join("ro.dwg").to_string_lossy().into_owned(),
            readonly: true,
            ..RunLispOptions::default()
        },
    );
    assert_eq!(bad_ro["ok"], false);

    // 3. autocad_convert DXF -> DWG with sibling staging + verify=true
    let src_dir = td.path().join("proj");
    fs::create_dir_all(&src_dir).unwrap();
    let src_dxf = src_dir.join("plan.dxf");
    fs::write(&src_dxf, rich_test_dxf()).unwrap();
    fs::write(src_dir.join("office.ctb"), "ctb").unwrap();

    let out_dwg = td.path().join("out_plan.dwg");
    let conv = autocad_convert(
        src_dxf.to_str().unwrap(),
        out_dwg.to_str().unwrap(),
        "2018",
        true,
        20,
    );
    assert_eq!(conv["ok"], true, "{conv}");
    assert_eq!(conv["version_magic"], "AC1032");
    assert_eq!(conv["staged_siblings_count"], 1);
    assert_eq!(conv["verification"]["diffs"], json!([]));
    assert!(out_dwg.is_file());

    // 4. Same-file, hardlink, and existing-directory convert rejected BEFORE AcCoreConsole
    let same = autocad_convert(
        src_dxf.to_str().unwrap(),
        src_dxf.to_str().unwrap(),
        "DXF",
        false,
        10,
    );
    assert_eq!(same["ok"], false);

    let hardlink_dst = td.path().join("hardlink_alias.dxf");
    fs::hard_link(&src_dxf, &hardlink_dst).unwrap();
    let hl_res = autocad_convert(
        src_dxf.to_str().unwrap(),
        hardlink_dst.to_str().unwrap(),
        "DXF",
        false,
        10,
    );
    assert_eq!(hl_res["ok"], false, "{hl_res}");
    assert!(hl_res["error"]
        .as_str()
        .unwrap()
        .contains("different files"));

    let dir_dst = td.path().join("existing_dir.dwg");
    fs::create_dir_all(&dir_dst).unwrap();
    let dir_res = autocad_convert(
        src_dxf.to_str().unwrap(),
        dir_dst.to_str().unwrap(),
        "2018",
        false,
        10,
    );
    assert_eq!(dir_res["ok"], false, "{dir_res}");
    assert!(dir_res["error"]
        .as_str()
        .unwrap()
        .contains("existing directory"));

    // 5. Corrupt non-AC10 DWG output MUST fail BEFORE overwriting pre-existing valid DWG
    let bad_mock = write_windows_python_mock(
        td.path(),
        "mock_bad_magic",
        r#"open("out.dwg", "wb").write(b"NOT_A_DWG_HEADER")
print("CADMCP|converted")
print("CADMCP|__DONE__")
"#,
    );
    let existing_good = td.path().join("existing_valid.dwg");
    let orig_good_bytes = b"AC1032_PREVIOUS_GOOD_DELIVERY";
    fs::write(&existing_good, orig_good_bytes).unwrap();

    std::env::set_var("CAD_ACCORECONSOLE", &bad_mock);
    let bad_conv = autocad_convert(
        src_dxf.to_str().unwrap(),
        existing_good.to_str().unwrap(),
        "2018",
        false,
        20,
    );
    assert_eq!(bad_conv["ok"], false, "{bad_conv}");
    assert!(bad_conv["saved"].is_null());
    assert!(bad_conv["error"]
        .as_str()
        .unwrap()
        .contains("Invalid DWG header magic"));
    assert_eq!(fs::read(&existing_good).unwrap(), orig_good_bytes);

    // 6. Timeout reaps hung child process tree cleanly via Windows Job Object
    std::env::set_var("CAD_ACCORECONSOLE", &mock_bin);
    let hang = autocad_run_lisp(
        ";; __TEST_HANG__",
        &RunLispOptions {
            timeout: 1,
            ..RunLispOptions::default()
        },
    );
    assert_eq!(hang["ok"], false, "{hang}");
    assert!(hang["error"].as_str().unwrap().contains("did not finish"));

    std::env::remove_var("CAD_ACCORECONSOLE");
}

#[cfg(unix)]
#[test]
fn test_mock_accoreconsole_convert_run_lisp_and_timeout_killpg() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let td = TempDir::new().unwrap();

    // Mock AcCoreConsole script supporting /?, normal run, SAVEAS (DWG/DXF), READBACK, and SLEEP hang
    let mock_bin = td.path().join("mock_accore.sh");
    write_executable_script(
        &mock_bin,
        r#"#!/bin/sh
if [ "$1" = "/?" ]; then
  echo "AcCoreConsole mock usage: /i <file> /s <script> [/readonly]"
  exit 0
fi
IN=""
SCR=""
RO=0
while [ $# -gt 0 ]; do
  case "$1" in
    /i) IN="$2"; shift 2 ;;
    /s) SCR="$2"; shift 2 ;;
    /readonly) RO=1; shift ;;
    *) shift ;;
  esac
done
if [ -f "job.lsp" ]; then
  if grep -q "vl-load-com" "job.lsp"; then
    echo "FATAL: vl-load-com forbidden on macOS" >&2
    exit 1
  fi
  if grep -q "__TEST_HANG__" "job.lsp"; then
    sleep 30 &
    sleep 30
  fi
  if grep -q "setq cad-save T" "job.lsp"; then
    if grep -q 'strcase "DXF"' "job.lsp"; then
      cp "$IN" "out.dxf"
    else
      printf "AC1032mockdwgpayload" > "out.dwg"
    fi
  fi
fi
if [ "$RO" -eq 1 ]; then
  echo "__CAD_INSUNITS=4"
  echo "__CAD_TOTAL=12"
  echo "__CAD_MODEL=12"
  echo "__CAD_LAYOUT=Model"
  echo "__CAD_LAYOUT_COUNT=1"
  exit 0
fi
echo "__CAD_INSUNITS=4"
echo "__CAD_TOTAL=12"
echo "__CAD_MODEL=12"
echo "__CAD_LAYOUT=Model"
echo "__CAD_LAYOUT_COUNT=1"
echo "CADMCP|hello-from-mock"
echo "CADMCP|__DONE__"
exit 0
"#,
    );

    std::env::set_var("CAD_ACCORECONSOLE", &mock_bin);

    // 1. status & switches
    let st = autocad_status();
    assert_eq!(st["headless"]["available"], true);
    let sw = autocad_accoreconsole_switches();
    assert_eq!(sw["ok"], true);
    assert!(sw["help"]
        .as_str()
        .unwrap()
        .contains("AcCoreConsole mock usage"));

    // 2. Extension validation & readonly guard
    let bad_ext = autocad_run_lisp(
        "(cad-emit \"x\")",
        &RunLispOptions {
            output_dwg: td.path().join("wrong.dxf").to_string_lossy().into_owned(),
            dwg_version: "2018".to_string(),
            ..RunLispOptions::default()
        },
    );
    assert_eq!(bad_ext["ok"], false);
    assert!(bad_ext["error"]
        .as_str()
        .unwrap()
        .contains("requires a .dwg"));

    let bad_ro = autocad_run_lisp(
        "(cad-emit \"x\")",
        &RunLispOptions {
            output_dwg: td.path().join("ro.dwg").to_string_lossy().into_owned(),
            readonly: true,
            ..RunLispOptions::default()
        },
    );
    assert_eq!(bad_ro["ok"], false);

    // 3. autocad_convert DXF -> DWG with sibling staging + verify=true
    let src_dir = td.path().join("proj");
    fs::create_dir_all(&src_dir).unwrap();
    let src_dxf = src_dir.join("plan.dxf");
    fs::write(&src_dxf, rich_test_dxf()).unwrap();
    fs::write(src_dir.join("office.ctb"), "ctb").unwrap();

    let out_dwg = td.path().join("out_plan.dwg");
    let conv = autocad_convert(
        src_dxf.to_str().unwrap(),
        out_dwg.to_str().unwrap(),
        "2018",
        true,
        20,
    );
    assert_eq!(conv["ok"], true, "{conv}");
    assert_eq!(conv["version_magic"], "AC1032");
    assert_eq!(conv["staged_siblings_count"], 1);
    assert_eq!(conv["verification"]["diffs"], json!([]));
    assert!(out_dwg.is_file());

    // 4. Same-file, symlink, hardlink, and existing-directory convert rejected BEFORE AcCoreConsole
    let same = autocad_convert(
        src_dxf.to_str().unwrap(),
        src_dxf.to_str().unwrap(),
        "DXF",
        false,
        10,
    );
    assert_eq!(same["ok"], false);

    let hardlink_dst = td.path().join("hardlink_alias.dxf");
    fs::hard_link(&src_dxf, &hardlink_dst).unwrap();
    let hl_res = autocad_convert(
        src_dxf.to_str().unwrap(),
        hardlink_dst.to_str().unwrap(),
        "DXF",
        false,
        10,
    );
    assert_eq!(hl_res["ok"], false, "{hl_res}");
    assert!(hl_res["error"]
        .as_str()
        .unwrap()
        .contains("different files"));

    let dir_dst = td.path().join("existing_dir.dwg");
    fs::create_dir_all(&dir_dst).unwrap();
    let dir_res = autocad_convert(
        src_dxf.to_str().unwrap(),
        dir_dst.to_str().unwrap(),
        "2018",
        false,
        10,
    );
    assert_eq!(dir_res["ok"], false, "{dir_res}");
    assert!(dir_res["error"]
        .as_str()
        .unwrap()
        .contains("existing directory"));

    // 5. Corrupt non-AC10 DWG output MUST fail BEFORE overwriting pre-existing valid DWG!
    let bad_mock = td.path().join("mock_bad_magic.sh");
    write_executable_script(
        &bad_mock,
        r#"#!/bin/sh
printf "NOT_A_DWG_HEADER" > "out.dwg"
echo "CADMCP|converted"
echo "CADMCP|__DONE__"
exit 0
"#,
    );
    let existing_good = td.path().join("existing_valid.dwg");
    let orig_good_bytes = b"AC1032_PREVIOUS_GOOD_DELIVERY";
    fs::write(&existing_good, orig_good_bytes).unwrap();

    std::env::set_var("CAD_ACCORECONSOLE", &bad_mock);
    let bad_conv = autocad_convert(
        src_dxf.to_str().unwrap(),
        existing_good.to_str().unwrap(),
        "2018",
        false,
        20,
    );
    assert_eq!(bad_conv["ok"], false, "{bad_conv}");
    assert!(bad_conv["saved"].is_null());
    assert!(bad_conv["error"]
        .as_str()
        .unwrap()
        .contains("Invalid DWG header magic"));
    assert_eq!(
        fs::read(&existing_good).unwrap(),
        orig_good_bytes,
        "Pre-existing valid DWG MUST remain 100% untouched on corrupt non-AC10 output!"
    );

    // Restore normal mock for timeout killpg check
    std::env::set_var("CAD_ACCORECONSOLE", &mock_bin);

    // 6. Timeout reaps hung child process group cleanly
    let hang = autocad_run_lisp(
        ";; __TEST_HANG__",
        &RunLispOptions {
            timeout: 1,
            ..RunLispOptions::default()
        },
    );
    assert_eq!(hang["ok"], false);
    assert!(hang["error"].as_str().unwrap().contains("did not finish"));

    std::env::remove_var("CAD_ACCORECONSOLE");
}

#[test]
fn test_mcp_stdio_all_13_tools_and_version_sha() {
    let bin = env!("CARGO_BIN_EXE_cad-dxf-rs");

    // Verify --version embeds git SHA
    let ver_out = Command::new(bin).arg("--version").output().unwrap();
    assert!(ver_out.status.success());
    let ver_str = String::from_utf8_lossy(&ver_out.stdout);
    assert!(
        ver_str.contains(GIT_SHA),
        "--version '{ver_str}' missing git SHA '{GIT_SHA}'"
    );

    let td = TempDir::new().unwrap();
    let dxf_path = td.path().join("mcp_test.dxf");
    fs::write(&dxf_path, rich_test_dxf()).unwrap();
    let out_png = td.path().join("mcp_out.png");

    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    fn send_recv(
        stdin: &mut std::process::ChildStdin,
        reader: &mut BufReader<std::process::ChildStdout>,
        req: Value,
    ) -> Value {
        writeln!(stdin, "{req}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(line.trim()).unwrap()
    }

    // 1. initialize
    let init = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "rust-it", "version": "1.0"}
            }
        }),
    );
    let srv_ver = init["result"]["serverInfo"]["version"].as_str().unwrap();
    assert!(
        srv_ver.contains(GIT_SHA),
        "serverInfo.version '{srv_ver}' missing git SHA '{GIT_SHA}'"
    );

    // Notification (no response expected)
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
    )
    .unwrap();
    stdin.flush().unwrap();

    // 2. tools/list -> all 13 exact tools
    let tl = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        }),
    );
    let mut names: Vec<String> = tl["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    let mut expected = vec![
        "autocad_accoreconsole_switches",
        "autocad_convert",
        "autocad_live_doc_info",
        "autocad_live_documents",
        "autocad_live_get_selection",
        "autocad_live_run_lisp",
        "autocad_live_snapshot",
        "autocad_live_status",
        "autocad_run_lisp",
        "autocad_status",
        "drawing_preview",
        "drawing_run",
        "drawing_summary",
    ]
    .into_iter()
    .map(String::from)
    .collect::<Vec<_>>();
    expected.sort();
    assert_eq!(names, expected);

    // 3. tools/call drawing_summary
    let sum_resp = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "drawing_summary",
                "arguments": {"path": dxf_path.to_str().unwrap(), "include_audit": true}
            }
        }),
    );
    let sum_text = sum_resp["result"]["content"][0]["text"].as_str().unwrap();
    let sum_json: Value = serde_json::from_str(sum_text).unwrap();
    assert_eq!(sum_json["ok"], true);
    assert_eq!(sum_json["total_entities"], 16);

    // 4. tools/call drawing_preview
    let prev_resp = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "drawing_preview",
                "arguments": {
                    "path": dxf_path.to_str().unwrap(),
                    "output_path": out_png.to_str().unwrap(),
                    "dpi": 72
                }
            }
        }),
    );
    let prev_text = prev_resp["result"]["content"][0]["text"].as_str().unwrap();
    let prev_json: Value = serde_json::from_str(prev_text).unwrap();
    assert_eq!(prev_json["ok"], true);
    assert!(out_png.is_file());

    // 5. tools/call drawing_run (lazy worker: create DXF, timeout killpg, and clean respawn!)
    let run_dxf = td.path().join("worker_created.dxf");
    let run_resp = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "drawing_run",
                "arguments": {
                    "code": "doc.units = ezdxf.units.MM\nmsp.add_line((0,0),(120,0))\nemit('ok-worker')",
                    "save_as": run_dxf.to_str().unwrap()
                }
            }
        }),
    );
    let run_json: Value =
        serde_json::from_str(run_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(run_json["ok"], true, "{run_json}");
    assert_eq!(run_json["emitted"], json!(["ok-worker"]));
    assert!(run_dxf.is_file());

    // Timeout enforcement + clean respawn
    let to_resp = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "drawing_run",
                "arguments": {
                    "code": "import time; time.sleep(10)",
                    "timeout": 1
                }
            }
        }),
    );
    let to_json: Value =
        serde_json::from_str(to_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(to_json["ok"], false, "{to_json}");
    assert!(to_json["error"].as_str().unwrap().contains("timed out"));

    let after_resp = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "drawing_run",
                "arguments": {
                    "code": "emit('respawned')",
                    "timeout": 15
                }
            }
        }),
    );
    let after_json: Value =
        serde_json::from_str(after_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(after_json["ok"], true, "{after_json}");
    assert_eq!(after_json["emitted"], json!(["respawned"]));

    drop(stdin);
    let st = child.wait().unwrap();
    assert!(st.success());
}

fn minimal_r2018_line_dxf(width: f64, pad_comment: Option<&str>) -> String {
    let mut s = String::new();
    if let Some(c) = pad_comment {
        s.push_str(&format!("999\n{c}\n"));
    }
    s.push_str(&format!(
        concat!(
            "  0\nSECTION\n  2\nHEADER\n",
            "  9\n$ACADVER\n  1\nAC1032\n",
            "  9\n$INSUNITS\n 70\n4\n",
            "  0\nENDSEC\n",
            "  0\nSECTION\n  2\nTABLES\n",
            "  0\nTABLE\n  2\nLAYER\n 70\n1\n",
            "  0\nLAYER\n  5\n10\n  2\n0\n 70\n0\n 62\n7\n  6\nContinuous\n370\n-3\n290\n1\n",
            "  0\nENDTAB\n",
            "  0\nENDSEC\n",
            "  0\nSECTION\n  2\nENTITIES\n",
            "  0\nLINE\n  5\n2A0\n  8\n0\n",
            " 10\n0.0\n 20\n0.0\n 30\n0.0\n",
            " 11\n{:.1}\n 21\n0.0\n 31\n0.0\n",
            "  0\nENDSEC\n",
            "  0\nEOF\n",
        ),
        width
    ));
    s
}

#[test]
fn test_p1_1_strict_dxf_numeric_and_truncation_validation() {
    let td = TempDir::new().unwrap();

    // Row 1: Complete R2018 DXF with LINE (0,0)->(3000,0) -> ok: true, 0 audit errors
    let valid_path = td.path().join("valid_r2018.dxf");
    let valid_text = minimal_r2018_line_dxf(3000.0, None);
    fs::write(&valid_path, &valid_text).unwrap();
    let s_ok = summary(valid_path.to_str().unwrap(), true, true, true, true);
    assert_eq!(s_ok["ok"], true, "{s_ok}");
    assert_eq!(s_ok["dxfversion"], "AC1032");
    assert_eq!(s_ok["audit"]["error_count"], 0);
    assert_eq!(s_ok["extents"]["size"][0], 3000.0);

    // Row 2: Invalid start X ("bad_x") -> summary AND preview return ok: false citing handle, group 10, line
    let bad_x_text = valid_text.replace(" 10\n0.0\n", " 10\nbad_x\n");
    let bad_x_line = bad_x_text
        .lines()
        .position(|l| l.trim() == "bad_x")
        .unwrap()
        + 1;
    let bad_x_path = td.path().join("bad_x_r2018.dxf");
    fs::write(&bad_x_path, &bad_x_text).unwrap();

    let s_bad = summary(bad_x_path.to_str().unwrap(), true, true, true, true);
    assert_eq!(s_bad["ok"], false, "corrupt start X must fail: {s_bad}");
    let err_msg = s_bad["error"].as_str().unwrap();
    assert!(err_msg.contains("2A0"), "error must cite handle: {err_msg}");
    assert!(
        err_msg.contains("10"),
        "error must cite group code 10: {err_msg}"
    );
    assert!(
        err_msg.contains(&bad_x_line.to_string()),
        "error must cite line {bad_x_line}: {err_msg}"
    );
    let pe = s_bad["parse_errors"].as_array().unwrap();
    assert!(!pe.is_empty());
    assert_eq!(pe[0]["handle"], "2A0");
    assert_eq!(pe[0]["group_code"], 10);
    assert_eq!(pe[0]["line"], bad_x_line);
    assert_eq!(pe[0]["value"], "bad_x");

    let p_bad = preview(
        bad_x_path.to_str().unwrap(),
        td.path().join("bad_x.png").to_str().unwrap(),
        &PreviewOptions::default(),
    );
    assert_eq!(p_bad["ok"], false, "preview on bad_x must fail: {p_bad}");
    assert!(p_bad["parse_errors"].is_array());

    // Row 3: Truncated DXF right after LINE (missing ENDSEC and EOF) -> ok: false for summary & preview
    let trunc_text = valid_text.split("  0\nENDSEC\n  0\nEOF").next().unwrap();
    let trunc_path = td.path().join("truncated_r2018.dxf");
    fs::write(&trunc_path, trunc_text).unwrap();

    let s_trunc = summary(trunc_path.to_str().unwrap(), true, true, true, true);
    assert_eq!(s_trunc["ok"], false, "truncated DXF must fail: {s_trunc}");
    let pe_trunc = s_trunc["parse_errors"].as_array().unwrap();
    assert!(
        pe_trunc
            .iter()
            .any(|e| e["message"].as_str().unwrap_or("").contains("EOF"))
            && pe_trunc
                .iter()
                .any(|e| e["message"].as_str().unwrap_or("").contains("ENDSEC")),
        "expected missing EOF and ENDSEC parse_errors: {pe_trunc:?}"
    );

    let p_trunc = preview(
        trunc_path.to_str().unwrap(),
        td.path().join("trunc.svg").to_str().unwrap(),
        &PreviewOptions::default(),
    );
    assert_eq!(p_trunc["ok"], false, "{p_trunc}");

    // Additional strict checks: NaN float, unpaired trailing tag, unclosed BLOCK, unclosed POLYLINE
    for (name, body) in [
        (
            "nan_coord.dxf",
            valid_text.replace(" 10\n0.0\n", " 10\nNaN\n"),
        ),
        ("unpaired.dxf", format!("{trunc_text} 10\n")),
        (
            "unclosed_block.dxf",
            concat!(
                "  0\nSECTION\n  2\nBLOCKS\n",
                "  0\nBLOCK\n  5\nB1\n  2\nB_OPEN\n 10\n0.0\n 20\n0.0\n",
                "  0\nLINE\n  5\nB2\n  8\n0\n 10\n0.0\n 20\n0.0\n 11\n10.0\n 21\n0.0\n",
                "  0\nENDSEC\n  0\nEOF\n",
            )
            .to_string(),
        ),
        (
            "unclosed_polyline.dxf",
            concat!(
                "  0\nSECTION\n  2\nENTITIES\n",
                "  0\nPOLYLINE\n  5\nP1\n  8\n0\n 66\n1\n 70\n0\n",
                "  0\nVERTEX\n  5\nP2\n  8\n0\n 10\n0.0\n 20\n0.0\n",
                "  0\nENDSEC\n  0\nEOF\n",
            )
            .to_string(),
        ),
    ] {
        let p = td.path().join(name);
        fs::write(&p, body).unwrap();
        let res = summary(p.to_str().unwrap(), false, false, true, true);
        assert_eq!(res["ok"], false, "{name} must fail validation: {res}");
        assert!(
            res["parse_errors"]
                .as_array()
                .is_some_and(|a| !a.is_empty()),
            "{name} must emit structured parse_errors: {res}"
        );
    }
}

#[cfg(unix)]
fn set_exact_mtime_ns(path: &Path, mtime_sec: i64, mtime_nsec: i64) {
    use std::ffi::CString;
    let c_path = CString::new(path.to_str().unwrap()).unwrap();
    let times = [
        libc::timespec {
            tv_sec: mtime_sec,
            tv_nsec: mtime_nsec,
        },
        libc::timespec {
            tv_sec: mtime_sec,
            tv_nsec: mtime_nsec,
        },
    ];
    let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0) };
    assert_eq!(rc, 0, "utimensat failed");
}

#[cfg(unix)]
#[test]
fn test_p1_2_cache_invalidation_same_size_same_mtime_rename_and_inplace() {
    use std::os::unix::fs::MetadataExt;

    let td = TempDir::new().unwrap();
    let target = td.path().join("plan_cache.dxf");
    let dxf_3000 = minimal_r2018_line_dxf(3000.0, Some("PAD_0000"));
    let dxf_6000 = minimal_r2018_line_dxf(6000.0, Some("PAD_0000"));
    let dxf_9000 = minimal_r2018_line_dxf(9000.0, Some("PAD_0000"));
    assert_eq!(dxf_3000.len(), dxf_6000.len());
    assert_eq!(dxf_3000.len(), dxf_9000.len());

    fs::write(&target, &dxf_3000).unwrap();
    let orig_meta = fs::metadata(&target).unwrap();
    let orig_mtime_sec = orig_meta.mtime();
    let orig_mtime_nsec = orig_meta.mtime_nsec();

    // Launch ONE persistent cad-dxf-rs MCP process
    let bin = env!("CARGO_BIN_EXE_cad-dxf-rs");
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let mut req_id = 0u64;
    let mut call_summary = |path: &Path| -> Value {
        req_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "tools/call",
            "params": {
                "name": "drawing_summary",
                "arguments": { "path": path.to_str().unwrap() }
            }
        });
        writeln!(stdin, "{req}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let resp: Value = serde_json::from_str(line.trim()).unwrap();
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };

    // 1. Initial query -> 3000.0
    let s1 = call_summary(&target);
    assert_eq!(s1["ok"], true, "{s1}");
    assert_eq!(s1["extents"]["size"][0], 3000.0);

    // 2. Rename-replace with EXACT same byte size and EXACT same mtime (different inode) -> 6000.0
    let staged = td.path().join("staged_6000.dxf");
    fs::write(&staged, &dxf_6000).unwrap();
    set_exact_mtime_ns(&staged, orig_mtime_sec, orig_mtime_nsec);
    fs::rename(&staged, &target).unwrap();
    let meta_after_rename = fs::metadata(&target).unwrap();
    assert_eq!(meta_after_rename.len(), orig_meta.len());
    assert_eq!(meta_after_rename.mtime(), orig_mtime_sec);
    assert_eq!(meta_after_rename.mtime_nsec(), orig_mtime_nsec);
    assert_ne!(meta_after_rename.ino(), orig_meta.ino());

    let s2 = call_summary(&target);
    assert_eq!(s2["ok"], true, "{s2}");
    assert_eq!(
        s2["extents"]["size"][0], 6000.0,
        "stale cache hit after same-size/same-mtime rename-replace!"
    );

    // 3. In-place overwrite (SAME inode, SAME byte size, restored EXACT same mtime) -> 9000.0
    let ino_before_inplace = meta_after_rename.ino();
    fs::write(&target, &dxf_9000).unwrap();
    set_exact_mtime_ns(&target, orig_mtime_sec, orig_mtime_nsec);
    let meta_after_inplace = fs::metadata(&target).unwrap();
    assert_eq!(meta_after_inplace.ino(), ino_before_inplace);
    assert_eq!(meta_after_inplace.len(), orig_meta.len());
    assert_eq!(meta_after_inplace.mtime(), orig_mtime_sec);
    assert_eq!(meta_after_inplace.mtime_nsec(), orig_mtime_nsec);

    let s3 = call_summary(&target);
    assert_eq!(s3["ok"], true, "{s3}");
    assert_eq!(
        s3["extents"]["size"][0], 9000.0,
        "stale cache hit after same-size/same-mtime in-place overwrite!"
    );

    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[cfg(windows)]
#[test]
fn test_p1_2_cache_invalidation_rename_replace_windows() {
    let td = TempDir::new().unwrap();
    let target = td.path().join("plan_cache.dxf");
    let dxf_3000 = minimal_r2018_line_dxf(3000.0, Some("PAD_0000"));
    let dxf_6000 = minimal_r2018_line_dxf(6000.0, Some("PAD_0000"));
    assert_eq!(dxf_3000.len(), dxf_6000.len());
    fs::write(&target, &dxf_3000).unwrap();

    let bin = env!("CARGO_BIN_EXE_cad-dxf-rs");
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let mut req_id = 0u64;
    let mut call_summary = |path: &Path| -> Value {
        req_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "tools/call",
            "params": {
                "name": "drawing_summary",
                "arguments": { "path": path.to_str().unwrap() }
            }
        });
        writeln!(stdin, "{req}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let resp: Value = serde_json::from_str(line.trim()).unwrap();
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };

    let s1 = call_summary(&target);
    assert_eq!(s1["ok"], true, "{s1}");
    assert_eq!(s1["extents"]["size"][0], 3000.0);

    // Rename-replace with same byte size changes NTFS file index -> cache miss -> 6000.0
    let staged = td.path().join("staged_6000.dxf");
    fs::write(&staged, &dxf_6000).unwrap();
    fs::rename(&staged, &target).unwrap();

    let s2 = call_summary(&target);
    assert_eq!(s2["ok"], true, "{s2}");
    assert_eq!(
        s2["extents"]["size"][0], 6000.0,
        "stale cache hit after same-size rename-replace on Windows!"
    );

    drop(stdin);
    assert!(child.wait().unwrap().success());
}

fn paperspace_active_viewport_dxf(
    vp_flags: i32,
    view_height: f64,
    clip_handle: Option<&str>,
) -> String {
    let clip_tag = clip_handle
        .map(|h| format!("340\n{h}\n"))
        .unwrap_or_default();
    format!(
        concat!(
            "  0\nSECTION\n  2\nHEADER\n",
            "  9\n$ACADVER\n  1\nAC1032\n",
            "  9\n$INSUNITS\n 70\n4\n",
            "  0\nENDSEC\n",
            "  0\nSECTION\n  2\nTABLES\n",
            "  0\nTABLE\n  2\nLAYER\n 70\n4\n",
            "  0\nLAYER\n  5\n10\n  2\n0\n 70\n0\n 62\n7\n  6\nContinuous\n370\n-3\n290\n1\n",
            "  0\nLAYER\n  5\n11\n  2\nWALLS\n 70\n0\n 62\n1\n  6\nContinuous\n370\n35\n290\n1\n",
            "  0\nLAYER\n  5\n12\n  2\nCIRCLES\n 70\n0\n 62\n5\n  6\nContinuous\n370\n25\n290\n1\n",
            "  0\nLAYER\n  5\n13\n  2\nVP_FROZEN\n 70\n0\n 62\n3\n  6\nContinuous\n370\n35\n290\n1\n",
            "  0\nENDTAB\n",
            "  0\nTABLE\n  2\nBLOCK_RECORD\n 70\n2\n",
            "  0\nBLOCK_RECORD\n  5\n17\n  2\n*Model_Space\n340\n1A\n",
            "  0\nBLOCK_RECORD\n  5\n8A\n  2\n*Paper_Space0\n340\n8D\n",
            "  0\nENDTAB\n",
            "  0\nENDSEC\n",
            "  0\nSECTION\n  2\nBLOCKS\n",
            "  0\nBLOCK\n  5\n8B\n330\n8A\n  2\n*Paper_Space0\n 70\n0\n 10\n0.0\n 20\n0.0\n 30\n0.0\n",
            // A1 outer border (0,0)-(841,594)
            "  0\nLWPOLYLINE\n  5\n8E\n330\n8A\n 67\n1\n  8\n0\n 90\n4\n 70\n1\n",
            " 10\n0.0\n 20\n0.0\n 10\n841.0\n 20\n0.0\n 10\n841.0\n 20\n594.0\n 10\n0.0\n 20\n594.0\n",
            // Overall PaperSpace viewport (id=1 -> MUST NOT project ModelSpace)
            "  0\nVIEWPORT\n  5\n90\n330\n8A\n 67\n1\n  8\n0\n 10\n420.5\n 20\n297.0\n 40\n841.0\n 41\n594.0\n 68\n1\n 69\n1\n 12\n420.5\n 22\n297.0\n 45\n594.0\n",
            // Active ModelSpace viewport centered at (420,300), size 500x300, viewing (1500,1000) h=2000
            "  0\nVIEWPORT\n  5\n91\n330\n8A\n 67\n1\n  8\n0\n",
            " 10\n420.0\n 20\n300.0\n 30\n0.0\n 40\n500.0\n 41\n300.0\n",
            " 68\n2\n 69\n2\n 90\n{flags}\n",
            " 12\n1500.0\n 22\n1000.0\n 16\n0.0\n 26\n0.0\n 36\n1.0\n 17\n0.0\n 27\n0.0\n 37\n0.0\n",
            " 45\n{vh}\n 51\n0.0\n331\n13\n{clip}",
            "  0\nENDBLK\n  5\n8C\n",
            "  0\nENDSEC\n",
            "  0\nSECTION\n  2\nENTITIES\n",
            // Inside-viewport LINE, CIRCLE, TEXT
            "  0\nLINE\n  5\n101\n330\n17\n  8\nWALLS\n 10\n200.0\n 20\n400.0\n 11\n2800.0\n 21\n400.0\n",
            "  0\nCIRCLE\n  5\n102\n330\n17\n  8\nCIRCLES\n 10\n1500.0\n 20\n1000.0\n 40\n400.0\n",
            "  0\nTEXT\n  5\n103\n330\n17\n  8\n0\n 10\n900.0\n 20\n700.0\n 40\n160.0\n  1\nVP PLAN LABEL\n",
            // Viewport-frozen layer LINE (handle 13 = VP_FROZEN -> MUST NOT render inside viewport!)
            "  0\nLINE\n  5\n104\n330\n17\n  8\nVP_FROZEN\n 10\n200.0\n 20\n1500.0\n 11\n2800.0\n 21\n1500.0\n",
            // Crossing out-of-viewport LINE (extends far left and right -> MUST be strictly clipped!)
            "  0\nLINE\n  5\n105\n330\n17\n  8\nWALLS\n 10\n-5000.0\n 20\n1000.0\n 11\n8000.0\n 21\n1000.0\n",
            // Completely outside-viewport LINE
            "  0\nLINE\n  5\n106\n330\n17\n  8\nWALLS\n 10\n10000.0\n 20\n10000.0\n 11\n12000.0\n 21\n10000.0\n",
            "  0\nENDSEC\n",
            "  0\nSECTION\n  2\nOBJECTS\n",
            "  0\nLAYOUT\n  5\n1A\n100\nAcDbPlotSettings\n  1\n\n 44\n420.0\n 45\n297.0\n100\nAcDbLayout\n  1\nModel\n 71\n0\n330\n17\n",
            "  0\nLAYOUT\n  5\n8D\n100\nAcDbPlotSettings\n  1\n\n 44\n841.0\n 45\n594.0\n100\nAcDbLayout\n  1\nA1-VP\n 71\n1\n330\n8A\n",
            "  0\nENDSEC\n",
            "  0\nEOF\n",
        ),
        flags = vp_flags,
        vh = view_height,
        clip = clip_tag
    )
}

#[test]
fn test_p1_3_paperspace_active_viewport_projection_clipping_and_incomplete_warnings() {
    let td = TempDir::new().unwrap();
    let dxf_path = td.path().join("a1_vp.dxf");
    fs::write(&dxf_path, paperspace_active_viewport_dxf(0, 2000.0, None)).unwrap();

    // 1. SVG verification: <clipPath>, <g clip-path=...>, projected paths & text inside, frozen layer absent
    let svg_path = td.path().join("a1_vp.svg");
    let r_svg = preview(
        dxf_path.to_str().unwrap(),
        svg_path.to_str().unwrap(),
        &PreviewOptions {
            layout: "A1-VP".to_string(),
            ..PreviewOptions::default()
        },
    );
    assert_eq!(r_svg["ok"], true, "{r_svg}");
    assert!(r_svg.get("incomplete").is_none(), "{r_svg}");
    let svg_txt = fs::read_to_string(&svg_path).unwrap();
    assert!(
        svg_txt.contains("<clipPath id=\"vp-"),
        "missing <clipPath>: {svg_txt}"
    );
    let g_start = svg_txt
        .find("<g clip-path=\"url(#vp-")
        .expect("missing <g clip-path=...> group");
    let g_end = svg_txt[g_start..]
        .find("</g>")
        .map(|off| g_start + off)
        .expect("unclosed <g>");
    let vp_group = &svg_txt[g_start..g_end];
    assert!(
        vp_group.matches("<path ").count() >= 3,
        "expected projected LINE + CIRCLE + crossing LINE inside clipped group: {vp_group}"
    );
    assert!(
        vp_group.contains("VP PLAN LABEL"),
        "expected projected TEXT inside clipped group: {vp_group}"
    );
    assert!(
        !vp_group.contains("#1a7f37"),
        "VP_FROZEN green layer must not render inside viewport: {vp_group}"
    );

    // 2. PNG verification: ink strictly inside viewport interior, ZERO leaked ink in left/right wings!
    let png_path = td.path().join("a1_vp.png");
    let r_png = preview(
        dxf_path.to_str().unwrap(),
        png_path.to_str().unwrap(),
        &PreviewOptions {
            layout: "A1-VP".to_string(),
            dpi: 72,
            width_in: 12.0,
            height_in: 8.0,
            ..PreviewOptions::default()
        },
    );
    assert_eq!(r_png["ok"], true, "{r_png}");
    let (w, h, pixels) = decode_png_pixels(&png_path);
    let pad_px = ((w.min(h) as f64) * 0.035).clamp(8.0, 96.0);
    let usable_w = (w as f64) - 2.0 * pad_px;
    let usable_h = (h as f64) - 2.0 * pad_px;
    let scale = (usable_w / 841.0).min(usable_h / 594.0);
    let ox = pad_px + 0.5 * (usable_w - 841.0 * scale);
    let oy = pad_px + 0.5 * (usable_h - 594.0 * scale);
    let map = |x: f64, y: f64| -> (i32, i32) {
        (
            (ox + x * scale).round() as i32,
            (oy + (594.0 - y) * scale).round() as i32,
        )
    };
    let (vx0, vy0) = map(170.0, 450.0); // VP top-left
    let (vx1, vy1) = map(670.0, 150.0); // VP bottom-right
    let (bx0, by0) = map(0.0, 594.0);
    let (bx1, by1) = map(841.0, 0.0);

    let pixel_rgb = |x: i32, y: i32| -> (u8, u8, u8) {
        let idx = ((y as u32 * w + x as u32) * 4) as usize;
        (pixels[idx], pixels[idx + 1], pixels[idx + 2])
    };

    let mut interior_ink = 0usize;
    let mut interior_green = 0usize;
    for y in (vy0 + 8)..(vy1 - 8) {
        for x in (vx0 + 8)..(vx1 - 8) {
            let (r, g, b) = pixel_rgb(x, y);
            if r < 245 || g < 245 || b < 245 {
                interior_ink += 1;
                if g > r.saturating_add(30) && g > b.saturating_add(20) {
                    interior_green += 1;
                }
            }
        }
    }
    assert!(
        interior_ink > 500,
        "viewport interior must contain rendered ModelSpace ink, got {interior_ink}"
    );
    assert_eq!(
        interior_green, 0,
        "viewport-frozen green layer leaked {interior_green} pixels"
    );

    let mut outside_leak = 0usize;
    for y in (by0 + 8)..(by1 - 8) {
        for x in (bx0 + 8)..(vx0 - 8) {
            let (r, g, b) = pixel_rgb(x, y);
            if r < 245 || g < 245 || b < 245 {
                outside_leak += 1;
            }
        }
        for x in (vx1 + 8)..(bx1 - 8) {
            let (r, g, b) = pixel_rgb(x, y);
            if r < 245 || g < 245 || b < 245 {
                outside_leak += 1;
            }
        }
    }
    assert_eq!(
        outside_leak, 0,
        "clipped-out ModelSpace line leaked {outside_leak} ink pixels outside viewport!"
    );

    // 3. Unsupported active viewports must emit incomplete: true + descriptive warnings
    for (label, flags, vh, clip) in [
        ("zero_vh.dxf", 0, 0.0, None),
        ("perspective.dxf", 0x1, 2000.0, None),
        ("nonrect.dxf", 0x10000, 2000.0, Some("ABC")),
    ] {
        let p = td.path().join(label);
        fs::write(&p, paperspace_active_viewport_dxf(flags, vh, clip)).unwrap();
        let res = preview(
            p.to_str().unwrap(),
            td.path().join(format!("{label}.svg")).to_str().unwrap(),
            &PreviewOptions {
                layout: "A1-VP".to_string(),
                ..PreviewOptions::default()
            },
        );
        assert_eq!(res["ok"], true, "{label}: {res}");
        assert_eq!(
            res["incomplete"], true,
            "{label} must report incomplete=true: {res}"
        );
        assert!(
            res["warnings"].as_array().is_some_and(|w| !w.is_empty()),
            "{label} must emit descriptive warnings: {res}"
        );
    }
}

#[cfg(unix)]
#[test]
fn test_p1_4_strict_6byte_dwg_version_magic_verification() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let td = TempDir::new().unwrap();
    let src_dxf = td.path().join("in.dxf");
    fs::write(&src_dxf, minimal_r2018_line_dxf(3000.0, None)).unwrap();

    // Case 1: dwg_version="2000" (expects AC1015) while mock writes AC1032 WITH matching readback
    let wrong_ver_mock = td.path().join("mock_ac1032_always.sh");
    write_executable_script(
        &wrong_ver_mock,
        r#"#!/bin/sh
RO=0
while [ $# -gt 0 ]; do
  case "$1" in /readonly) RO=1; shift ;; *) shift ;; esac
done
if [ "$RO" -eq 0 ]; then
  printf "AC1032wrongversionpayload" > "out.dwg"
fi
echo "__CAD_INSUNITS=4"
echo "__CAD_TOTAL=1"
echo "__CAD_MODEL=1"
echo "__CAD_LAYOUT=Model"
echo "__CAD_LAYOUT_COUNT=1"
if [ "$RO" -eq 0 ]; then
  echo "CADMCP|converted"
  echo "CADMCP|__DONE__"
fi
exit 0
"#,
    );

    let dest_dwg = td.path().join("existing.dwg");
    let orig_bytes = b"AC1015_ORIGINAL_GOOD_2000_DWG";
    fs::write(&dest_dwg, orig_bytes).unwrap();

    std::env::set_var("CAD_ACCORECONSOLE", &wrong_ver_mock);
    let res_mismatch = autocad_convert(
        src_dxf.to_str().unwrap(),
        dest_dwg.to_str().unwrap(),
        "2000",
        true,
        20,
    );
    assert_eq!(res_mismatch["ok"], false, "{res_mismatch}");
    assert!(res_mismatch["saved"].is_null());
    assert_eq!(res_mismatch["requested_version"], "2000");
    assert_eq!(res_mismatch["expected_magic"], "AC1015");
    assert_eq!(res_mismatch["actual_magic"], "AC1032");
    assert_eq!(
        fs::read(&dest_dwg).unwrap(),
        orig_bytes,
        "pre-existing DWG must remain byte-identical on version magic mismatch"
    );

    // Case 2: < 6-byte short header ("AC10", only 4 bytes!) -> must fail & preserve pre-existing DWG
    let short_mock = td.path().join("mock_short_magic.sh");
    write_executable_script(
        &short_mock,
        r#"#!/bin/sh
printf "AC10" > "out.dwg"
echo "CADMCP|converted"
echo "CADMCP|__DONE__"
exit 0
"#,
    );
    std::env::set_var("CAD_ACCORECONSOLE", &short_mock);
    let res_short = autocad_convert(
        src_dxf.to_str().unwrap(),
        dest_dwg.to_str().unwrap(),
        "2018",
        false,
        20,
    );
    assert_eq!(res_short["ok"], false, "{res_short}");
    assert!(res_short["saved"].is_null());
    assert_eq!(res_short["requested_version"], "2018");
    assert_eq!(res_short["expected_magic"], "AC1032");
    assert_eq!(res_short["actual_magic"], "AC10");
    assert_eq!(fs::read(&dest_dwg).unwrap(), orig_bytes);

    // Case 3: Matching AC1015 for dwg_version="2000" -> succeeds cleanly
    let ok_2000_mock = td.path().join("mock_ac1015.sh");
    write_executable_script(
        &ok_2000_mock,
        r#"#!/bin/sh
printf "AC1015valid2000payload" > "out.dwg"
echo "CADMCP|converted"
echo "CADMCP|__DONE__"
exit 0
"#,
    );
    std::env::set_var("CAD_ACCORECONSOLE", &ok_2000_mock);
    let res_ok = autocad_convert(
        src_dxf.to_str().unwrap(),
        dest_dwg.to_str().unwrap(),
        "2000",
        false,
        20,
    );
    assert_eq!(res_ok["ok"], true, "{res_ok}");
    assert_eq!(res_ok["version_magic"], "AC1015");
    assert_eq!(fs::read(&dest_dwg).unwrap(), b"AC1015valid2000payload");

    std::env::remove_var("CAD_ACCORECONSOLE");
}

#[cfg(windows)]
#[test]
fn test_p1_4_strict_6byte_dwg_version_magic_verification_windows() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let td = TempDir::new().unwrap();
    let src_dxf = td.path().join("in.dxf");
    fs::write(&src_dxf, minimal_r2018_line_dxf(3000.0, None)).unwrap();

    let wrong_ver_mock = write_windows_python_mock(
        td.path(),
        "mock_ac1032_always",
        r#"import sys
ro = "/readonly" in sys.argv[1:]
if not ro:
    open("out.dwg", "wb").write(b"AC1032wrongversionpayload")
print("__CAD_INSUNITS=4")
print("__CAD_TOTAL=1")
print("__CAD_MODEL=1")
print("__CAD_LAYOUT=Model")
print("__CAD_LAYOUT_COUNT=1")
if not ro:
    print("CADMCP|converted")
    print("CADMCP|__DONE__")
"#,
    );

    let dest_dwg = td.path().join("existing.dwg");
    let orig_bytes = b"AC1015_ORIGINAL_GOOD_2000_DWG";
    fs::write(&dest_dwg, orig_bytes).unwrap();

    std::env::set_var("CAD_ACCORECONSOLE", &wrong_ver_mock);
    let res_mismatch = autocad_convert(
        src_dxf.to_str().unwrap(),
        dest_dwg.to_str().unwrap(),
        "2000",
        true,
        20,
    );
    assert_eq!(res_mismatch["ok"], false, "{res_mismatch}");
    assert!(res_mismatch["saved"].is_null());
    assert_eq!(res_mismatch["requested_version"], "2000");
    assert_eq!(res_mismatch["expected_magic"], "AC1015");
    assert_eq!(res_mismatch["actual_magic"], "AC1032");
    assert_eq!(fs::read(&dest_dwg).unwrap(), orig_bytes);

    let short_mock = write_windows_python_mock(
        td.path(),
        "mock_short_magic",
        r#"open("out.dwg", "wb").write(b"AC10")
print("CADMCP|converted")
print("CADMCP|__DONE__")
"#,
    );
    std::env::set_var("CAD_ACCORECONSOLE", &short_mock);
    let res_short = autocad_convert(
        src_dxf.to_str().unwrap(),
        dest_dwg.to_str().unwrap(),
        "2018",
        false,
        20,
    );
    assert_eq!(res_short["ok"], false, "{res_short}");
    assert!(res_short["saved"].is_null());
    assert_eq!(res_short["requested_version"], "2018");
    assert_eq!(res_short["expected_magic"], "AC1032");
    assert_eq!(res_short["actual_magic"], "AC10");
    assert_eq!(fs::read(&dest_dwg).unwrap(), orig_bytes);

    let ok_2000_mock = write_windows_python_mock(
        td.path(),
        "mock_ac1015",
        r#"open("out.dwg", "wb").write(b"AC1015valid2000payload")
print("CADMCP|converted")
print("CADMCP|__DONE__")
"#,
    );
    std::env::set_var("CAD_ACCORECONSOLE", &ok_2000_mock);
    let res_ok = autocad_convert(
        src_dxf.to_str().unwrap(),
        dest_dwg.to_str().unwrap(),
        "2000",
        false,
        20,
    );
    assert_eq!(res_ok["ok"], true, "{res_ok}");
    assert_eq!(res_ok["version_magic"], "AC1015");
    assert_eq!(fs::read(&dest_dwg).unwrap(), b"AC1015valid2000payload");

    std::env::remove_var("CAD_ACCORECONSOLE");
}

#[test]
fn viewport_projects_array_tail_and_merges_block_and_clip_warnings() {
    let td = TempDir::new().unwrap();
    let dxf = td.path().join("viewport.dxf");
    let svg = td.path().join("viewport.svg");
    // Only the final column of TAIL lies in the viewport. HUGE exceeds the
    // preview budget and must not suppress that final column or the clip warning.
    let source = paperspace_active_viewport_dxf(0x10000,2000.0,None)
        .replace("  2\nBLOCKS\n", "  2\nBLOCKS\n0\nBLOCK\n2\nTAIL\n10\n0\n20\n0\n0\nLINE\n10\n0\n20\n0\n11\n0\n21\n100\n0\nENDBLK\n0\nBLOCK\n2\nHUGE\n10\n0\n20\n0\n0\nPOINT\n10\n0\n20\n0\n0\nENDBLK\n")
        .replace("  2\nENTITIES\n", "  2\nENTITIES\n0\nINSERT\n2\nHUGE\n10\n0\n20\n0\n70\n1000\n71\n1000\n44\n1\n45\n1\n0\nINSERT\n2\nTAIL\n10\n-798500\n20\n1000\n70\n201\n44\n4000\n");
    fs::write(&dxf, source).unwrap();
    let result = preview(
        dxf.to_str().unwrap(),
        svg.to_str().unwrap(),
        &PreviewOptions {
            layout: "A1-VP".into(),
            ..PreviewOptions::default()
        },
    );
    assert_eq!(result["incomplete"], true, "{result}");
    let warnings = result["warnings"].to_string();
    assert!(
        warnings.contains("HUGE") && warnings.contains("non-rectangular"),
        "{warnings}"
    );
    let text = fs::read_to_string(svg).unwrap();
    // Projected (420,300) to (420,315), with 13.615 padding and inverted SVG Y.
    assert!(
        text.contains("M 433.615 307.615 L 433.615 292.615"),
        "{text}"
    );
}

#[test]
fn discovery_distinguishes_empty_lists_from_missing_methods() {
    use cad_dxf_rs::mcp::handle_jsonrpc_message;
    use serde_json::json;

    let request = |method: &str| {
        handle_jsonrpc_message(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":{}}))
            .unwrap()
    };
    assert_eq!(request("prompts/list")["result"], json!({"prompts":[]}));
    assert_eq!(request("resources/list")["result"], json!({"resources":[]}));
    assert_eq!(
        request("resources/templates/list")["error"],
        json!({"code": -32601, "message":"Method not found"})
    );
}

#[test]
fn r20_high_degree_spline_hatch_ellipse_overflow_layer_i64_and_attrib_xrecord_mtext() {
    let td = TempDir::new().unwrap();
    let dxf = td.path().join("r20.dxf");
    let svg = td.path().join("r20.svg");
    let mut s = String::from(
        "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n\
         0\nLAYER\n5\nL0\n2\n0\n70\n0\n62\n7\n6\nContinuous\n\
         0\nLAYER\n5\nL1\n2\nHI\n70\n0\n62\n3000000000\n6\nContinuous\n\
         0\nLAYER\n5\nL2\n2\nLO\n70\n0\n62\n-3000000000\n6\nContinuous\n\
         0\nENDTAB\n0\nENDSEC\n\
         0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n5\nB1\n2\nBK\n10\n0\n20\n0\n0\nENDBLK\n5\nB2\n0\nENDSEC\n\
         0\nSECTION\n2\nENTITIES\n\
         0\nSPLINE\n5\nS1\n8\n0\n70\n8\n71\n45\n72\n0\n73\n60\n",
    );
    for i in 0..60 {
        s.push_str(&format!("10\n{i}\n20\n{}\n", i % 3));
    }
    s.push_str(
        "0\nHATCH\n5\nH1\n8\n0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n92\n0\n93\n1\n72\n3\n\
         10\n0\n20\n0\n11\n1.5e308\n21\n1.5e308\n40\n0.5\n50\n0\n51\n360\n73\n1\n97\n0\n75\n0\n76\n1\n\
         0\nINSERT\n5\nI1\n8\n0\n2\nBK\n66\n1\n10\n0\n20\n0\n\
         0\nATTRIB\n5\nA1\n8\n0\n10\n5\n20\n5\n40\n4\n1\nOLD\n2\nT\n\
         100\nAcDbXrecord\n1\nSKIP\n\
         0\nMTEXT\n5\nM1\n8\n0\n10\n5\n20\n5\n40\n4\n1\nR20_MTEXT_VISIBLE\n\
         0\nSEQEND\n5\nQ1\n\
         0\nENDSEC\n0\nEOF\n",
    );
    fs::write(&dxf, s).unwrap();
    let sum = summary(dxf.to_str().unwrap(), false, true, false, true);
    assert_eq!(sum["incomplete"], json!(true), "{sum}");
    let layers = sum["layers_detail"].as_array().unwrap();
    let hi = layers.iter().find(|l| l["name"] == "HI").unwrap();
    let lo = layers.iter().find(|l| l["name"] == "LO").unwrap();
    assert_eq!(hi["color"], json!(3_000_000_000u64));
    assert_eq!(hi["on"], json!(true));
    assert_eq!(lo["color"], json!(3_000_000_000u64));
    assert_eq!(lo["on"], json!(false));

    let prev = preview(
        dxf.to_str().unwrap(),
        svg.to_str().unwrap(),
        &PreviewOptions::default(),
    );
    assert_eq!(prev["incomplete"], json!(true), "{prev}");
    let svg_text = fs::read_to_string(&svg).unwrap();
    assert!(svg_text.contains("R20_MTEXT_VISIBLE"), "{svg_text}");
}
