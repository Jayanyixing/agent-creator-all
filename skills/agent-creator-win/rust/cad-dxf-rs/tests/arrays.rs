use cad_dxf_rs::dxf::summary::summary;
use cad_dxf_rs::render::{preview, PreviewOptions};
use serde_json::{json, Value};
use std::fs;

const LINE: &str = "0\nLINE\n10\n0\n20\n0\n11\n0\n21\n10\n";

fn block(name: &str, contents: &str) -> String {
    format!("0\nBLOCK\n2\n{name}\n10\n0\n20\n0\n{contents}0\nENDBLK\n")
}

fn insert(name: &str, cols: i32, rows: i32) -> String {
    format!("0\nINSERT\n2\n{name}\n10\n0\n20\n0\n70\n{cols}\n71\n{rows}\n44\n100\n45\n20\n")
}

fn check(blocks: &str, contents: &str) -> (Value, Value, String) {
    let td = tempfile::tempdir().unwrap();
    let dxf = td.path().join("test.dxf");
    let svg = td.path().join("test.svg");
    let source = format!("0\nSECTION\n2\nBLOCKS\n{blocks}0\nENDSEC\n0\nSECTION\n2\nENTITIES\n{contents}0\nENDSEC\n0\nEOF\n");
    fs::write(&dxf, &source).unwrap();
    let path = dxf.to_str().unwrap();
    let stats = summary(path, false, false, false, true);
    let result = preview(path, svg.to_str().unwrap(), &PreviewOptions::default());
    assert_eq!(stats["ok"], true, "{stats}");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(fs::read_to_string(dxf).unwrap(), source);
    (stats, result, fs::read_to_string(svg).unwrap())
}

#[test]
fn array_extents_and_svg_pass_the_old_limit_on_each_axis() {
    for (cols, rows) in [(200, 1), (201, 1), (250, 1), (1, 250)] {
        let (stats, result, svg) = check(&block("GRID", LINE), &insert("GRID", cols, rows));
        assert_eq!(
            stats["extents"]["max"],
            json!([100.0 * (cols - 1) as f64, 20.0 * (rows - 1) as f64 + 10.0])
        );
        assert_eq!(svg.matches("<path ").count(), (cols * rows) as usize);
        for v in [stats, result] {
            assert!(
                v.get("incomplete").is_none() && v.get("warnings").is_none(),
                "{v}"
            );
        }
    }
}

fn chain(depth: usize) -> String {
    let mut blocks = block("B1", LINE);
    for n in 2..=depth {
        blocks += &block(&format!("B{n}"), &insert(&format!("B{}", n - 1), 1, 1));
    }
    blocks
}

#[test]
fn seventeen_nested_blocks_keep_both_the_insert_and_reference_line() {
    let top = insert("B17", 1, 1).replace("10\n0\n", "10\n7600\n");
    let (stats, result, svg) = check(&chain(17), &(LINE.to_owned() + &top));
    assert_eq!(stats["extents"]["max"], json!([7600.0, 10.0]));
    assert_eq!(svg.matches("<path ").count(), 2);
    assert!(result.get("incomplete").is_none() && stats.get("incomplete").is_none());
}

fn warns(v: &Value, name: &str, reason: &str) {
    assert_eq!(v["incomplete"], true, "{v}");
    assert!(
        v["warnings"].as_array().unwrap().iter().any(|msg| {
            let msg = msg.as_str().unwrap();
            msg.contains(name) && msg.contains(reason)
        }),
        "{v}"
    );
}

#[test]
fn excessive_depth_and_cycles_are_visible_in_both_reports() {
    let (stats, result, svg) = check(&chain(65), &(LINE.to_owned() + &insert("B65", 1, 1)));
    assert_eq!(svg.matches("<path ").count(), 1);
    for v in [stats, result] {
        warns(&v, "'B1'", "depth");
        warns(&v, "B65", "depth");
    }
    let blocks = block("A", &insert("B", 1, 1)) + &block("B", "0\nDIMENSION\n2\nA\n10\n0\n20\n0\n");
    let (stats, result, svg) = check(&blocks, &(LINE.to_owned() + &insert("A", 250, 1)));
    assert_eq!(svg.matches("<path ").count(), 1);
    for v in [stats, result] {
        warns(&v, "'A'", "cycle");
        warns(&v, "'B'", "cycle");
        assert_eq!(v["warnings"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn nested_rotated_scaled_arrays_use_parent_axes_and_signed_spacing() {
    let blocks = "0\nBLOCK\n2\nCELL\n10\n2\n20\n3\n0\nLINE\n10\n2\n20\n3\n11\n3\n21\n5\n0\nENDBLK\n".to_owned()
        + &block("GROUP", "0\nINSERT\n2\nCELL\n10\n5\n20\n7\n41\n3\n42\n2\n50\n90\n70\n201\n71\n2\n44\n-10\n45\n-20\n");
    let top = "0\nINSERT\n2\nGROUP\n10\n100\n20\n200\n41\n-2\n42\n3\n50\n90\n70\n2\n71\n2\n44\n100\n45\n-50\n";
    let (stats, result, svg) = check(&blocks, top);
    // Inner cell endpoints (5,7) and (1,10), offsets (+20r,-10c).
    // The parent maps (x,y) to (100-3y, 200-2x) then adds (+50r,+100c).
    assert_eq!(stats["extents"]["min"], json!([70.0, 150.0]));
    assert_eq!(stats["extents"]["max"], json!([6129.0, 298.0]));
    assert_eq!(svg.matches("<path ").count(), 1608);
    assert!(result.get("incomplete").is_none() && stats.get("incomplete").is_none());
    assert!(svg.contains("viewBox=\"0 0 6242.770 331.770\""));
}

#[test]
fn huge_grid_preserves_exact_bounds_and_later_blocks() {
    let blocks = block("LARGE", LINE) + &block("SMALL", LINE) + &block("EMPTY", "");
    let many = i32::MAX;
    let top = insert("EMPTY", many, many) + &insert("LARGE", many, many) + &insert("SMALL", 2, 1);
    let (stats, result, svg) = check(&blocks, &top);
    assert_eq!(
        stats["extents"]["max"],
        json!([214748364600.0, 42949672930.0])
    );
    assert!(stats.get("incomplete").is_none());
    warns(&result, "LARGE", "work limit");
    assert_eq!(result["warnings"].as_array().unwrap().len(), 1);
    assert_eq!(svg.matches("<path ").count(), 2);
}

#[test]
fn nested_arrays_do_not_multiply_extent_work_or_reset_preview_budget() {
    let mut blocks = block(
        "B1",
        &format!("0\nLINE\n60\n1\n10\n0\n20\n0\n11\n0\n21\n1\n{LINE}"),
    );
    for n in 2..=25 {
        blocks += &block(&format!("B{n}"), &insert(&format!("B{}", n - 1), 10, 10));
    }
    let (stats, result, _) = check(&blocks, &insert("B25", 10, 10));
    assert_eq!(stats["extents"]["max"], json!([22500.0, 4510.0]));
    assert!(stats.get("incomplete").is_none());
    warns(&result, "B25", "work limit");
    assert!(result["warnings"].as_array().unwrap().len() <= 50);
}

#[test]
fn attached_attributes_follow_cells_without_reapplying_the_block_scale() {
    let top = insert("LABELS", 201, 1)
        + "41\n2\n66\n1\n0\nATTRIB\n2\nLABEL\n1\nX\n10\n10\n20\n20\n40\n10\n0\nSEQEND\n";
    let (stats, result, svg) = check(&block("LABELS", ""), &top);
    // The rendered width depends on the host font. Compare with the same
    // unscaled label, translated by exactly 200 column spacings.
    let (single, _, _) = check("", "0\nTEXT\n1\nX\n10\n10\n20\n20\n40\n10\n");
    let right = single["extents"]["max"][0].as_f64().unwrap();
    assert!((stats["extents"]["max"][0].as_f64().unwrap() - right - 20000.).abs() < 1e-6);
    assert_eq!(stats["extents"]["max"][1], 30.);
    assert_eq!(stats["extents"]["min"], json!([10., 20.]));
    assert!(result.get("incomplete").is_none() && stats.get("incomplete").is_none());
    assert_eq!(svg.matches("<text ").count(), 201);
}

#[test]
fn rotated_elliptic_cells_keep_exact_extrema_between_curve_samples() {
    let cells = block("RING", "0\nCIRCLE\n10\n0\n20\n0\n40\n10\n");
    let top = insert("RING", 201, 1) + "41\n2\n42\n1\n50\n30\n";
    let (stats, result, svg) = check(&cells, &top);
    // Radii sqrt(325) and sqrt(175), final offset (10000*sqrt(3),10000).
    assert_eq!(stats["extents"]["min"], json!([-18.028, -13.229]));
    assert_eq!(stats["extents"]["max"], json!([17338.536, 10013.229]));
    assert!(result.get("incomplete").is_none());
    assert_eq!(svg.matches("<path ").count(), 201);
}
